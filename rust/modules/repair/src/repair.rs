//! Enchaînement : lecture tolérante, reconstruction, vérification des flux, écriture.
use crate::filters::{self, Inflate};
use crate::object::{Dict, Object};
use crate::pages::Tree;
use crate::parse::Parser;
use crate::report::*;
use crate::scan::{self, Data, Indirect};
use crate::streams::{self, Check};
use crate::xref::{self, Entry};
use crate::fonts;
use crate::Error;
use memchr::memmem;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};

pub struct Doc {
    pub objects: BTreeMap<u32, Indirect>,
    next: u32,
}

impl Doc {
    pub fn dict(&self, n: u32) -> Option<&Dict> {
        self.objects.get(&n)?.dict()
    }
    pub fn resolve(&self, o: &Object) -> Object {
        let mut o = o;
        for _ in 0..16 {
            match o {
                Object::Ref(n) => match self.objects.get(n) {
                    Some(x) => o = &x.obj,
                    None => return Object::Null,
                },
                _ => return o.clone(),
            }
        }
        Object::Null
    }
    pub fn new_num(&mut self) -> u32 {
        self.next += 1;
        self.next
    }
    fn find_last(&self, f: impl Fn(&Dict) -> bool) -> Option<u32> {
        self.objects.values().filter(|o| o.dict().is_some_and(&f)).max_by_key(|o| o.at).map(|o| o.num)
    }
}

pub struct Analysis<'a> {
    /// Octets auxquels renvoient les flux non modifiés.
    data: Cow<'a, [u8]>,
    pub report: Report,
    objects: BTreeMap<u32, Indirect>,
    trailer: Dict,
    version: String,
}

/// Clés qui ramènent vers d'autres pages : ignorées pour attribuer un dégât à une page.
fn page_skip(k: &[u8]) -> bool {
    matches!(k, b"Parent" | b"P" | b"Dest" | b"A" | b"AA" | b"StructParent" | b"Popup" | b"IRT" | b"B")
}

pub fn analyze(input: &[u8], fix_fonts: bool) -> Result<Analysis<'_>, Error> {
    let d = input;
    use Severity::*;
    let mut findings: Vec<Finding> = vec![];
    let mut note = |code, severity, message: String| findings.push(Finding { code, severity, message });

    if d.iter().all(|&c| c == 0) {
        return Err(Error::NotAPdf("le fichier est vide ou ne contient que des zéros".into()));
    }
    let mut version = "1.7".to_string();
    match memmem::find(&d[..d.len().min(64 * 1024)], b"%PDF-") {
        Some(i) => {
            let v: String = d[i + 5..].iter().take(3).map(|&c| c as char).collect();
            if matches!(v.as_bytes(), [b'1'..=b'2', b'.', b'0'..=b'9']) {
                version = v;
            } else {
                note(Code::Header, Repaired, "la version du PDF est illisible, 1.7 supposée".into());
            }
            if i > 0 {
                note(Code::Header, Repaired, format!("{i} octets étrangers avant l'en-tête, retirés"));
            }
        }
        None => note(Code::Header, Repaired, "l'en-tête %PDF est absent, recréé".into()),
    }

    let mut data = Cow::Borrowed(d);
    let mut scan = scan::scan(d);
    let mut xr = xref::read(d, &scan.objects);
    let crlf = !xr.valid() && filters::looks_crlf(d);
    if crlf {
        note(Code::TextConversion, Repaired, "le fichier a été transféré en mode texte (LF devenus CRLF) ; conversion annulée".into());
        data = Cow::Owned(filters::undo_crlf(d));
        scan = scan::scan(&data);
        xr = xref::read(&data, &scan.objects);
        for o in &mut scan.objects {
            // La longueur annoncée dit combien de vrais CR ont été retirés à tort.
            let flate = o.dict().is_some_and(|x| x.name("Filter") == Some(b"FlateDecode"));
            let missing = o.length.map_or(0, |l| l - o.bytes(&data).map_or(0, |b| b.len()) as i64);
            if flate && missing > 0 {
                if let Some(v) = o.bytes(&data).and_then(|b| filters::restore_cr(b, missing as usize)) {
                    o.data = Some(Data::Owned(v));
                }
            }
        }
    }
    let d = &data[..];
    if scan.objects.is_empty() {
        return Err(Error::NotAPdf("aucun objet PDF trouvé".into()));
    }
    if xr.no_startxref {
        note(Code::Truncated, Repaired, "la fin du fichier manque (table et pointeur final), le fichier est probablement tronqué".into());
    } else if let Some(e) = &xr.error {
        note(Code::Xref, Repaired, format!("table xref inutilisable : {e} ; reconstruite"));
    } else if xr.wrong > 0 {
        note(Code::Xref, Repaired, format!("table xref fausse : {} position(s) sur {} incorrecte(s) ; reconstruite", xr.wrong, xr.entries.len()));
    }
    let eofs = memmem::find_iter(d, b"%%EOF").count() + xr.no_startxref as usize;
    let linear = scan.objects.iter().take(3).filter_map(|o| o.dict()).find(|x| x.has("Linearized")).cloned();
    if let Some(l) = linear.as_ref().and_then(|x| x.int("L")).filter(|l| *l > d.len() as i64) {
        note(Code::Truncated, Lost, format!("il manque {} octets sur les {l} d'origine", l - d.len() as i64));
    }
    let mut all_pages: Vec<String> = vec![];
    if memmem::find_iter(d, b"\xEF\xBF\xBD").count() > 20 {
        all_pages.push("octets détruits par une conversion en texte".into());
        note(Code::TextConversion, Lost, "le fichier a été converti comme du texte (UTF-8) : les octets remplacés ne sont pas récupérables".into());
    }

    // Fichier enregistré plusieurs fois par ajouts successifs
    let revisions = eofs.saturating_sub(linear.is_some() as usize);
    if revisions > 1 && xr.no_startxref {
        note(Code::Truncated, Lost, "les dernières modifications enregistrées sont probablement perdues, une version antérieure est rendue".into());
        all_pages.push("peut être une version antérieure de la page".into());
    }

    // Trailer
    let mut trailer = Dict::default();
    let sources: Vec<&Dict> = xr.error.is_none().then_some(&xr.trailer).into_iter().chain(scan.trailers.iter().rev().map(|t| &t.1)).collect();
    for k in ["Info", "ID", "Encrypt"] {
        if let Some(v) = sources.iter().find_map(|t| t.get(k)) {
            trailer.set(k, v.clone());
        }
    }
    let encrypted = trailer.has("Encrypt")
        || scan.objects.iter().any(|o| o.dict().is_some_and(|x| x.name("Filter") == Some(b"Standard") && x.has("O") && x.has("U")));
    if encrypted {
        if !trailer.has("Encrypt") || !trailer.has("ID") {
            return Err(Error::Encrypted("les informations de chiffrement du trailer sont perdues".into()));
        }
        if scan.objects.iter().any(|o| o.dict().is_some_and(|x| x.is_type("ObjStm"))) {
            return Err(Error::Encrypted("ses objets sont rangés dans des blocs chiffrés".into()));
        }
        note(Code::Encrypted, Info, "PDF chiffré : la structure est réparée, mais le contenu des flux n'a pas pu être contrôlé".into());
    }

    // Objets, y compris ceux des flux d'objets
    let mut candidates: Vec<Indirect> = vec![];
    let mut containers: HashMap<u32, Option<String>> = HashMap::new();
    {
        let ints: HashMap<u32, &Object> = scan.objects.iter().map(|o| (o.num, &o.obj)).collect();
        let res = |o: &Object| match o {
            Object::Ref(n) => ints.get(n).map(|o| (*o).clone()).unwrap_or(Object::Null),
            _ => o.clone(),
        };
        for o in &scan.objects {
            if let Some(x) = o.dict().filter(|x| x.is_type("ObjStm") && !encrypted) {
                let err = expand(o, x, d, &res, &mut candidates);
                containers.insert(o.num, err);
            }
        }
    }
    let lengths: HashSet<u32> = scan.objects.iter().filter(|o| o.bad_length && !o.cut).map(|o| o.num).collect();
    candidates.extend(scan.objects);
    let trusted = xr.valid();
    let mut objects: BTreeMap<u32, Indirect> = BTreeMap::new();
    let score = |o: &Indirect| {
        let listed = trusted && match xr.entries.get(&o.num) {
            Some(Entry::At(p)) => o.container.is_none() && o.at.0.abs_diff(*p) < 16,
            Some(Entry::In(c)) => o.container == Some(*c),
            _ => false,
        };
        (listed, !(o.broken || o.cut), o.at)
    };
    for o in candidates {
        if trusted && matches!(xr.entries.get(&o.num), None | Some(Entry::Free)) {
            continue;
        }
        match objects.get(&o.num) {
            Some(p) if score(p) > score(&o) => {}
            _ => {
                objects.insert(o.num, o);
            }
        }
    }
    // Objets annoncés dans un conteneur mais introuvables.
    if trusted {
        let lost = xr.entries.iter().filter(|(n, e)| matches!(e, Entry::In(_)) && !objects.contains_key(n)).count();
        if lost > 0 && !encrypted {
            note(Code::ObjectStream, Lost, format!("{lost} objet(s) perdu(s) dans des blocs d'objets endommagés"));
        }
    }
    // Dernière version détruite : l'objet retenu vient d'un enregistrement précédent.
    let mut older: HashSet<u32> = HashSet::new();
    if revisions > 1 && xr.error.is_none() {
        for o in objects.values() {
            if let Some(Entry::At(p)) = xr.entries.get(&o.num) {
                if o.container.is_none() && o.at.0 + 64 < *p {
                    older.insert(o.num);
                }
            }
        }
    }
    let next = objects.keys().next_back().copied().unwrap_or(0);
    let mut doc = Doc { objects, next };

    // Catalogue
    let catalog = sources
        .iter()
        .filter_map(|t| t.get("Root")?.as_ref())
        .find(|r| doc.dict(*r).is_some_and(|c| c.has("Pages") || c.is_type("Catalog")));
    if sources.iter().all(|t| !t.has("Root")) {
        note(Code::Trailer, Repaired, "le trailer manque ou ne désigne plus le catalogue ; reconstruit".into());
    }
    let mut catalog_lost = false;
    let root = catalog.or_else(|| doc.find_last(|c| c.is_type("Catalog"))).unwrap_or_else(|| {
        catalog_lost = true;
        let n = doc.new_num();
        let mut c = Dict::default();
        c.set("Type", Object::name_of("Catalog"));
        // Signets et formulaire se retrouvent par leur forme.
        if let Some(o) = doc.find_last(|x| x.is_type("Outlines")) {
            c.set("Outlines", Object::Ref(o));
        }
        if let Some(o) = doc.find_last(|x| x.has("Fields") && (x.has("DA") || x.has("DR") || x.has("NeedAppearances"))) {
            c.set("AcroForm", Object::Ref(o));
        }
        doc.objects.insert(n, Indirect::new(n, Object::Dict(c), None));
        n
    });
    if catalog_lost {
        note(Code::Catalog, Lost, "le catalogue du document est perdu, un nouveau est créé ; signets, formulaire ou réglages d'affichage peuvent manquer".into());
    }
    trailer.set("Root", Object::Ref(root));
    if !trailer.has("Info") {
        let i = doc.find_last(|x| !x.has("Type") && (x.has("Producer") || x.has("CreationDate")));
        if let Some(i) = i {
            trailer.set("Info", Object::Ref(i));
        }
    }

    // Pages
    let pages_root = doc.dict(root).and_then(|c| c.get("Pages")).and_then(|p| p.as_ref());
    let mut tree = Tree::read(&doc, pages_root);
    let expected = tree.expected.or_else(|| linear.as_ref()?.int("N").filter(|n| *n > 0).map(|n| n as usize));
    let mut page_notes: HashMap<u32, Vec<String>> = HashMap::new();
    let mut adopted = 0;
    if tree.lossy {
        let known: HashSet<u32> = tree.leaves.iter().map(|l| l.num).collect();
        adopted = tree.adopt_orphans(&doc);
        if revisions > 1 {
            for l in tree.leaves.iter().filter(|l| !known.contains(&l.num)) {
                page_notes.entry(l.num).or_default().push("page retrouvée hors de l'arbre, peut être une ancienne version ou une page supprimée".into());
            }
        }
    }
    let mut images: HashSet<u32> = HashSet::new();
    if tree.leaves.is_empty() && !encrypted {
        images = pages_from_images(&mut doc, &mut tree, &HashSet::new());
    } else if tree.lossy && !encrypted {
        // Document numérisé dont des pages ont disparu : leurs images peuvent subsister.
        let used: Vec<Option<(Vec<u8>, u32)>> = tree.leaves.iter().map(|l| sole_image(&doc, l)).collect();
        if used.iter().all(|u| u.is_some()) {
            images = pages_from_images(&mut doc, &mut tree, &used.into_iter().flatten().map(|u| u.1).collect());
        }
    }
    if tree.leaves.is_empty() {
        return Err(Error::NoPages);
    }
    // Attributs obligatoires
    let get = |doc: &Doc, l: &crate::pages::Leaf, k: &str| {
        doc.dict(l.num).and_then(|p| p.get(k)).or(l.inherited.get(k)).map(|v| doc.resolve(v)).filter(|v| *v != Object::Null)
    };
    let common = tree.leaves.iter().find_map(|l| get(&doc, l, "MediaBox"));
    let mut spare: Option<Option<u32>> = None;
    let mut fix = vec![];
    for (i, l) in tree.leaves.iter().enumerate() {
        if get(&doc, l, "MediaBox").and_then(|m| m.as_array().map(|a| a.len())) != Some(4) {
            let v = common.clone().filter(|m| m.as_array().is_some_and(|a| a.len() == 4));
            let how = if v.is_some() { "reprise d'une autre page" } else { "A4 supposé" };
            let a4 = Object::Array([0, 0, 595, 842].map(Object::Int).to_vec());
            fix.push((i, "MediaBox", v.unwrap_or(a4), format!("dimensions perdues, {how}")));
        }
        if get(&doc, l, "Resources").is_none() && tree.lossy {
            let r = *spare.get_or_insert_with(|| lone_resources(&doc));
            match r {
                Some(r) => fix.push((i, "Resources", Object::Ref(r), "polices et images rattachées par déduction".into())),
                None => page_notes.entry(l.num).or_default().push("polices et images de la page introuvables".into()),
            }
        }
    }
    let fixed_attrs = fix.len();
    for (i, k, v, msg) in fix {
        let l = &mut tree.leaves[i];
        l.inherited.set(k, v.clone());
        if let Some(Object::Dict(p)) = doc.objects.get_mut(&l.num).map(|o| &mut o.obj) {
            p.set(k, v);
        }
        page_notes.entry(l.num).or_default().push(msg);
    }
    if !tree.reasons.is_empty() || !images.is_empty() || catalog_lost || fixed_attrs > 0 {
        if !tree.reasons.is_empty() {
            let n = tree.reasons.len();
            let more = if n > 3 { format!(" ; et {} autre(s) anomalie(s)", n - 3) } else { String::new() };
            note(Code::PageTree, Repaired, format!("arbre des pages reconstruit : {}{more}", tree.reasons[..n.min(3)].join(" ; ")));
        }
        let r = tree.rebuild(&mut doc);
        if let Some(Object::Dict(c)) = doc.objects.get_mut(&root).map(|o| &mut o.obj) {
            c.set("Type", Object::name_of("Catalog"));
            c.set("Pages", Object::Ref(r));
        }
    }
    if adopted > 0 {
        note(Code::OrphanPages, Repaired, format!("{adopted} page(s) détachée(s) de l'arbre retrouvée(s) ; vérifier leur ordre et l'absence d'anciennes pages supprimées"));
    }
    if !images.is_empty() {
        note(Code::ImagesAsPages, Lost, format!("{} image(s) sans page, placée(s) chacune sur une nouvelle page ; ordre à vérifier", images.len()));
    }
    let found = tree.leaves.len();
    if let Some(e) = expected.filter(|e| *e < found && adopted > 0) {
        note(Code::OrphanPages, Lost, format!("{} page(s) de plus qu'annoncé : d'anciennes pages supprimées ont pu réapparaître", found - e));
    }
    for l in &tree.leaves {
        if let Some(Object::Dict(p)) = doc.objects.get_mut(&l.num).map(|o| &mut o.obj) {
            p.set("Type", Object::name_of("Page"));
        }
    }
    if let Some(e) = expected.filter(|e| *e > found && images.is_empty()) {
        note(Code::PagesLost, Lost, format!("{} page(s) perdue(s) sur {e}", e - found));
    }

    // Objets atteignables ; les restes d'anciennes versions ne sont pas recopiés.
    let mut live: HashSet<u32> = HashSet::new();
    let mut missing: HashSet<u32> = HashSet::new();
    let mut todo = vec![];
    trailer.0.iter().for_each(|(_, v)| v.for_each_ref(&|_| false, &mut |n| todo.push(n)));
    while let Some(n) = todo.pop() {
        match doc.objects.get(&n) {
            Some(o) => {
                if live.insert(n) {
                    o.obj.for_each_ref(&|k| k == b"Length" && o.data.is_some(), &mut |n| todo.push(n));
                }
            }
            // Une référence vers un objet que la table dit libre est légale et vaut null.
            None => {
                if xr.error.is_some() || matches!(xr.entries.get(&n), Some(Entry::At(_) | Entry::In(_))) {
                    missing.insert(n);
                }
            }
        }
    }

    // Dégâts par objet
    let mut damage: HashMap<u32, String> = missing.iter().map(|n| (*n, format!("objet {n} introuvable"))).collect();
    older.retain(|n| live.contains(n));
    if !older.is_empty() {
        note(Code::ObjectMissing, Lost, format!("{} objet(s) dont la dernière version est détruite, version antérieure reprise : {}", older.len(), list(&older)));
        damage.extend(older.iter().map(|n| (*n, format!("objet {n} repris d'une version antérieure"))));
    }
    let used_containers: HashSet<u32> = live.iter().filter_map(|n| doc.objects[n].container).collect();
    for (n, e) in &containers {
        if let (Some(e), true) = (e, used_containers.contains(n) || !trusted) {
            note(Code::ObjectStream, Lost, format!("bloc d'objets {n} : {e}"));
        }
    }
    // Longueur confiée à un objet qui n'existe pas.
    let lost_length = |o: &&Indirect| {
        o.data.is_some() && o.dict().and_then(|x| x.get("Length")).and_then(Object::as_ref).is_some_and(|r| !doc.objects.contains_key(&r))
    };
    let wrong_len: HashSet<u32> = doc.objects.values().filter(lost_length).map(|o| o.num).chain(lengths).filter(|n| live.contains(n) || used_containers.contains(n)).collect();
    if !wrong_len.is_empty() {
        note(Code::StreamLength, Repaired, format!("{} longueur(s) de flux fausse(s) ou absente(s), recalculée(s)", wrong_len.len()));
    }
    let no_end = live.iter().filter(|n| doc.objects[n].no_endobj && !doc.objects[n].broken && !doc.objects[n].cut && doc.objects[n].at.0 != usize::MAX).count();
    if no_end > 0 {
        note(Code::ObjectSyntax, Repaired, format!("{no_end} objet(s) sans marque de fin, refermé(s)"));
    }
    let broken: HashSet<u32> = live.iter().copied().filter(|n| doc.objects[n].broken).collect();
    if !broken.is_empty() {
        note(Code::ObjectSyntax, Lost, format!("{} objet(s) à la syntaxe abîmée, récupéré(s) en partie : {}", broken.len(), list(&broken)));
        for n in &broken {
            damage.entry(*n).or_insert(format!("objet {n} abîmé"));
        }
    }

    // Contenu des flux
    let mut bad_streams: Vec<(u32, bool)> = vec![];
    if !encrypted {
        let mut contents = HashSet::new();
        for l in &tree.leaves {
            if let Some(c) = doc.dict(l.num).and_then(|p| p.get("Contents")) {
                c.for_each_ref(&|_| false, &mut |n| {
                    contents.insert(n);
                });
                doc.resolve(c).for_each_ref(&|_| false, &mut |n| {
                    contents.insert(n);
                });
            }
        }
        let mut fixes = vec![];
        let (mut flates, mut noise) = (0, 0);
        for n in &live {
            let o = &doc.objects[n];
            let (Some(x), Some(raw)) = (o.dict(), o.bytes(d)) else { continue };
            let content = contents.contains(n) || x.name("Subtype") == Some(b"Form");
            let flate = filters::chain(x, &|v| doc.resolve(v)).iter().any(|f| f.0 == b"FlateDecode");
            flates += flate as usize;
            if let Check::Fixed { dict, data, useless, message } = streams::check(x, raw, o.cut, content, &|v| doc.resolve(v)) {
                noise += (flate && useless) as usize;
                fixes.push((*n, dict, data, useless, message));
            }
        }
        fixes.sort_by_key(|f| f.0);
        if flates >= 3 && noise == flates {
            return Err(Error::Unreadable("tous les contenus compressés sont illisibles (fichier converti en texte, ou chiffré et privé de sa clé)".into()));
        }
        bad_streams = fixes.iter().map(|f| (f.0, f.3)).collect();
        let mut emptied = HashSet::new();
        for (n, dict, data, useless, message) in fixes {
            if useless {
                emptied.insert(n);
            }
            let what = kind(&dict, contents.contains(&n));
            let o = doc.objects.get_mut(&n).unwrap();
            o.obj = Object::Dict(dict);
            o.data = Some(Data::Owned(data));
            damage.insert(n, format!("{what} (objet {n}) : {message}"));
        }
        // Références de contenu mortes ; une page réduite à une seule image est redessinée avec elle.
        for l in &tree.leaves {
            let Some(c) = doc.dict(l.num).and_then(|p| p.get("Contents")).cloned() else { continue };
            let list = match (&c, doc.resolve(&c)) {
                (_, Object::Array(a)) => a,
                _ => vec![c.clone()],
            };
            let alive: Vec<Object> = list.iter().filter(|o| o.as_ref().is_some_and(|n| doc.objects.get(&n).is_some_and(|o| o.data.is_some()))).cloned().collect();
            let dead = alive.iter().all(|o| o.as_ref().is_none_or(|n| emptied.contains(&n)));
            let redraw = if dead { sole_image(&doc, l) } else { None };
            let new = if let Some((name, _)) = redraw {
                let b: Vec<f64> = get(&doc, l, "MediaBox").and_then(|m| m.as_array().map(|a| a.iter().map(number).collect())).unwrap_or_default();
                let b = if b.len() == 4 { b } else { vec![0., 0., 595., 842.] };
                let mut s = format!("q {} 0 0 {} {} {} cm ", b[2] - b[0], b[3] - b[1], b[0], b[1]).into_bytes();
                Object::Name(name).write(&mut s, &|_| None);
                s.extend(b" Do Q\n");
                let n = doc.new_num();
                doc.objects.insert(n, Indirect::new(n, Object::Dict(Dict::default()), Some(s)));
                live.insert(n);
                page_notes.entry(l.num).or_default().push("mise en page perdue, l'image de la page est affichée en plein format".into());
                Some(Object::Ref(n))
            } else if alive.len() == list.len() {
                continue;
            } else {
                (!alive.is_empty()).then_some(Object::Array(alive))
            };
            // Ces références disparaissent : on garde ici la trace du dégât.
            c.for_each_ref(&|_| false, &mut |n| page_notes.entry(l.num).or_default().extend(damage.get(&n).cloned()));
            for o in &list {
                o.for_each_ref(&|_| false, &mut |n| page_notes.entry(l.num).or_default().extend(damage.get(&n).cloned()));
            }
            if let Some(Object::Dict(p)) = doc.objects.get_mut(&l.num).map(|o| &mut o.obj) {
                p.remove("Contents");
                if let Some(v) = new {
                    p.set("Contents", v);
                }
            }
        }
    }

    if !encrypted && fix_fonts {
        let before = reachable(&doc, &trailer);
        for o in fonts::fix(&mut doc, &tree.leaves, d, &|n| damage.contains_key(&n)) {
            note(Code::Font, o.severity, o.message);
            if let Some((n, m)) = o.unresolved {
                damage.insert(n, m);
            }
        }
        // Un fichier de police abîmé puis remplacé n'est plus une perte.
        let after = reachable(&doc, &trailer);
        for n in before.difference(&after) {
            damage.remove(n);
            missing.remove(n);
            bad_streams.retain(|b| b.0 != *n);
        }
        live = after.into_iter().filter(|n| doc.objects.contains_key(n)).collect();
    }
    if !missing.is_empty() {
        note(Code::ObjectMissing, Lost, format!("{} objet(s) référencé(s) mais introuvable(s) : {}", missing.len(), list(&missing)));
    }
    if !bad_streams.is_empty() {
        let gone = bad_streams.iter().filter(|b| b.1).count();
        note(Code::StreamData, Lost, format!("{} flux au contenu endommagé, dont {gone} entièrement perdu(s)", bad_streams.len()));
    }

    if live.iter().any(|n| doc.dict(*n).is_some_and(|x| x.has("ByteRange") && x.has("Contents"))) {
        note(Code::Signature, Info, "le document porte une signature électronique : une réparation la rend invalide".into());
    }

    if encrypted && findings.iter().any(|f| f.severity != Info) {
        findings.push(Finding { code: Code::Encrypted, severity: Lost, message: "document chiffré et abîmé : vérifier les pages à l'œil".into() });
        all_pages.push("contenu chiffré non contrôlé".into());
    }

    // Bilan par page
    let mut pages = vec![];
    for (i, l) in tree.leaves.iter().enumerate() {
        let mut problems = page_notes.remove(&l.num).unwrap_or_default();
        problems.extend(all_pages.iter().cloned());
        if images.contains(&l.num) {
            problems.push("page recréée à partir d'une image".into());
        }
        if !damage.is_empty() {
            let mut seen = HashSet::from([l.num]);
            let mut todo = vec![l.num];
            while let Some(n) = todo.pop() {
                if let Some(m) = damage.get(&n) {
                    problems.push(m.clone());
                }
                if let Some(o) = doc.objects.get(&n) {
                    o.obj.for_each_ref(&page_skip, &mut |m| {
                        let other_page = doc.dict(m).is_some_and(|x| x.is_type("Page") || x.is_type("Pages"));
                        if !other_page && seen.insert(m) {
                            todo.push(m);
                        }
                    });
                }
            }
        }
        problems.sort();
        problems.dedup();
        pages.push(PageReport { page: i + 1, intact: problems.is_empty(), problems });
    }

    let touched = findings.iter().any(|f| f.severity != Info);
    let lost = findings.iter().any(|f| f.severity == Lost) || pages.iter().any(|p| !p.intact) || expected.is_some_and(|e| e > found);
    let status = if lost { Status::Partial } else if touched { Status::Repaired } else { Status::Healthy };
    doc.objects.retain(|n, _| live.contains(n));
    Ok(Analysis {
        data,
        report: Report { status, pages_expected: expected, pages_recovered: found, pages, findings, input_size: input.len(), output_size: None },
        objects: doc.objects,
        trailer,
        version,
    })
}

/// Numéros atteignables depuis le trailer, objets absents compris.
fn reachable(doc: &Doc, trailer: &Dict) -> HashSet<u32> {
    let mut seen = HashSet::new();
    let mut todo = vec![];
    trailer.0.iter().for_each(|(_, v)| v.for_each_ref(&|_| false, &mut |n| todo.push(n)));
    while let Some(n) = todo.pop() {
        if seen.insert(n) {
            if let Some(o) = doc.objects.get(&n) {
                o.obj.for_each_ref(&|k| k == b"Length" && o.data.is_some(), &mut |n| todo.push(n));
            }
        }
    }
    seen
}

fn list(s: &HashSet<u32>) -> String {
    let mut v: Vec<_> = s.iter().copied().collect();
    v.sort();
    let t: Vec<String> = v.iter().take(8).map(|n| n.to_string()).collect();
    t.join(", ") + if v.len() > 8 { "…" } else { "" }
}

fn kind(d: &Dict, content: bool) -> &'static str {
    if content {
        "texte et tracés"
    } else if d.name("Subtype") == Some(b"Image") {
        "image"
    } else if d.has("Length1") || d.name("Subtype").is_some_and(|s| s.ends_with(b"0C") || s == b"OpenType") {
        "police"
    } else {
        "donnée annexe"
    }
}

/// Lit un flux d'objets. Rend la description du dégât éventuel.
fn expand(o: &Indirect, x: &Dict, d: &[u8], res: &dyn Fn(&Object) -> Object, out: &mut Vec<Indirect>) -> Option<String> {
    let Some((data, st)) = o.bytes(d).and_then(|raw| filters::decode_all(x, raw, res)) else {
        return Some("compression non prise en charge, objets perdus".into());
    };
    let n = x.get("N").map(res).and_then(|v| v.as_int()).filter(|n| *n >= 0).unwrap_or(i64::MAX);
    let mut p = Parser::new(&data, 0);
    let mut heads = vec![];
    while (heads.len() as i64) < n {
        p.skip_ws();
        let Some(num) = p.uint() else { break };
        p.skip_ws();
        let Some(off) = p.uint() else { break };
        heads.push((num, off as usize));
    }
    p.skip_ws();
    let first = x.get("First").map(res).and_then(|v| v.as_int()).filter(|f| *f >= 0 && *f as usize <= data.len()).map_or(p.pos, |f| f as usize);
    let mut lost = if n == i64::MAX { 0 } else { n as usize - heads.len() };
    for (i, (num, off)) in heads.into_iter().enumerate() {
        let start = first.saturating_add(off);
        if num == 0 || num > scan::MAX_NUM as u64 || start >= data.len() {
            lost += 1;
            continue;
        }
        let mut p = Parser::new(&data, start);
        match p.value(0) {
            Some(v) => {
                let broken = p.broken || (st == Inflate::Partial && p.pos >= data.len());
                let mut i2 = Indirect::new(num as u32, v, None);
                i2.at = (o.at.0, i + 1);
                i2.container = Some(o.num);
                i2.broken = broken;
                out.push(i2);
            }
            None => lost += 1,
        }
    }
    if st == Inflate::Complete && lost == 0 {
        None
    } else {
        Some(format!("endommagé, {lost} objet(s) perdu(s)"))
    }
}

/// Dictionnaire de ressources isolé, utilisé seulement s'il est unique.
fn lone_resources(doc: &Doc) -> Option<u32> {
    let mut it = doc.objects.values().filter(|o| {
        o.data.is_none() && o.dict().is_some_and(|d| !d.has("Type") && !d.has("Fields") && ["Font", "XObject"].iter().any(|k| d.get(k).is_some_and(|v| matches!(v, Object::Dict(_) | Object::Ref(_)))))
    });
    let first = it.next()?.num;
    it.next().is_none().then_some(first)
}

pub fn number(o: &Object) -> f64 {
    match o {
        Object::Int(i) => *i as f64,
        Object::Real(s) => s.parse().unwrap_or(0.),
        _ => 0.,
    }
}

/// Nom et numéro de l'image si la page n'en contient qu'une et qu'elle a les proportions de la page.
fn sole_image(doc: &Doc, l: &crate::pages::Leaf) -> Option<(Vec<u8>, u32)> {
    let r = doc.resolve(doc.dict(l.num)?.get("Resources").or(l.inherited.get("Resources"))?);
    let xo = doc.resolve(r.as_dict()?.get("XObject")?);
    let [(name, v)] = &xo.as_dict()?.0[..] else { return None };
    let n = v.as_ref()?;
    let img = doc.dict(n).filter(|d| d.name("Subtype") == Some(b"Image"))?;
    let size = |k: &str| img.get(k).map(|v| number(&doc.resolve(v)));
    let m = doc.resolve(doc.dict(l.num)?.get("MediaBox").or(l.inherited.get("MediaBox"))?);
    let b: Vec<f64> = m.as_array()?.iter().map(number).collect();
    let ratio = (b.get(2)? - b[0]) / (b.get(3)? - b[1]) * size("Height")? / size("Width")?;
    // Mêmes proportions que la page : c'est une numérisation, pas une illustration.
    (0.95..1.05).contains(&ratio).then(|| (name.clone(), n))
}

/// Dernier recours, utile pour les documents numérisés : une page par image.
fn pages_from_images(doc: &mut Doc, tree: &mut Tree, used: &HashSet<u32>) -> HashSet<u32> {
    let mut masks = HashSet::new();
    let mut found = vec![];
    for o in doc.objects.values() {
        let Some(d) = o.dict().filter(|d| o.data.is_some() && d.name("Subtype") == Some(b"Image")) else { continue };
        for k in ["SMask", "Mask"] {
            masks.extend(d.get(k).and_then(|m| m.as_ref()));
        }
        let int = |k: &str| d.get(k).map(|v| doc.resolve(v)).and_then(|v| v.as_int()).unwrap_or(0);
        let (w, h) = (int("Width"), int("Height"));
        if w >= 32 && h >= 32 && d.get("ImageMask") != Some(&Object::Bool(true)) {
            found.push((o.at, o.num, w, h));
        }
    }
    found.retain(|f| !masks.contains(&f.1) && !used.contains(&f.1));
    found.sort();
    let mut made = HashSet::new();
    for (_, img, w, h) in &found {
        let hp = (595 * h / w).clamp(1, 14_400);
        let c = doc.new_num();
        doc.objects.insert(c, Indirect::new(c, Object::Dict(Dict::default()), Some(format!("q 595 0 0 {hp} 0 0 cm /Im0 Do Q\n").into_bytes())));
        let dict = |k: &str, v| {
            let mut d = Dict::default();
            d.set(k, v);
            Object::Dict(d)
        };
        let mut p = Dict::default();
        p.set("Type", Object::name_of("Page"));
        p.set("MediaBox", Object::Array([0, 0, 595, hp].map(Object::Int).to_vec()));
        p.set("Contents", Object::Ref(c));
        p.set("Resources", dict("XObject", dict("Im0", Object::Ref(*img))));
        let n = doc.new_num();
        doc.objects.insert(n, Indirect::new(n, Object::Dict(p), None));
        made.insert(n);
        tree.leaves.push(crate::pages::Leaf { num: n, parent: 0, inherited: Dict::default() });
    }
    made
}

pub fn write(a: &Analysis) -> Vec<u8> {
    let d = &a.data[..];
    let mut out = Vec::with_capacity(d.len() + d.len() / 8);
    out.extend(format!("%PDF-{}\n%\u{e2}\u{e3}\n", a.version).bytes());
    let gen_of = |n: u32| a.objects.get(&n).map(|o| o.gen);
    let mut offsets = vec![];
    for (n, o) in &a.objects {
        offsets.push((*n, o.gen, out.len()));
        out.extend(format!("{n} {} obj\n", o.gen).bytes());
        match (o.dict(), o.bytes(d)) {
            (Some(x), Some(data)) => {
                let mut x = x.clone();
                x.set("Length", Object::Int(data.len() as i64));
                Object::Dict(x).write(&mut out, &gen_of);
                out.extend(b"\nstream\n");
                out.extend(data);
                out.extend(b"\nendstream");
            }
            _ => o.obj.write(&mut out, &gen_of),
        }
        out.extend(b"\nendobj\n");
    }
    let start = out.len();
    out.extend(b"xref\n0 1\n0000000000 65535 f \n");
    let mut i = 0;
    while i < offsets.len() {
        let mut j = i + 1;
        while j < offsets.len() && offsets[j].0 == offsets[j - 1].0 + 1 {
            j += 1;
        }
        out.extend(format!("{} {}\n", offsets[i].0, j - i).bytes());
        for (_, g, off) in &offsets[i..j] {
            out.extend(format!("{off:010} {g:05} n \n").bytes());
        }
        i = j;
    }
    let mut t = a.trailer.clone();
    t.set("Size", Object::Int(offsets.last().map_or(1, |o| o.0 as i64 + 1)));
    out.extend(b"trailer\n");
    Object::Dict(t).write(&mut out, &gen_of);
    out.extend(format!("\nstartxref\n{start}\n%%EOF\n").bytes());
    out
}
