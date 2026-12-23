//! Assemblage de pages venues de plusieurs PDF dans un document neuf.
//!
//! Seuls les objets atteignables depuis les pages retenues sont copiés : un
//! extrait ne transporte ni le contenu ni les champs des pages écartées.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufWriter, Write};
use std::path::Path;

use anyhow::{ensure, Context, Result};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, StringFormat};

use crate::Source;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRef {
    /// Position de la source dans la liste passée à [`assemble`].
    pub source: usize,
    /// Indice de page, en base 0.
    pub page: u32,
    /// Rotation ajoutée, en degrés (multiple de 90, sens horaire).
    pub rotation: i32,
}

impl PageRef {
    pub fn new(source: usize, page: u32) -> Self {
        Self { source, page, rotation: 0 }
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    /// Reprendre les signets, regroupés sous le nom de chaque fichier quand il
    /// y en a plusieurs.
    pub bookmarks: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { bookmarks: true }
    }
}

pub struct Assembled {
    pub doc: Document,
    /// Ce qui n'a pas pu être conservé, à montrer à l'utilisateur.
    pub warnings: Vec<String>,
}

pub fn assemble(sources: &[&Source], pages: &[PageRef], options: &Options) -> Result<Assembled> {
    ensure!(!pages.is_empty(), "aucune page sélectionnée");
    let mut out = Document::with_version("1.7");
    let tree = out.new_object_id();
    let page_ids: Vec<ObjectId> = pages.iter().map(|_| out.new_object_id()).collect();

    // Ordre de première apparition des sources dans le résultat.
    let mut order: Vec<usize> = Vec::new();
    for p in pages {
        ensure!(p.source < sources.len(), "source inconnue");
        ensure!(
            p.page < sources[p.source].page_count(),
            "{} n'a pas de page {}",
            sources[p.source].name,
            p.page + 1
        );
        if !order.contains(&p.source) {
            order.push(p.source);
        }
    }

    let mut warnings = Vec::new();
    let mut form = Form::default();
    let mut layers = Layers::default();
    let mut outline: Vec<Bookmark> = Vec::new();

    for &index in &order {
        let source = sources[index];
        let slots: Vec<(usize, &PageRef)> =
            pages.iter().enumerate().filter(|(_, p)| p.source == index).collect();
        let mut import = Importer::new(source, &mut out, &slots, &page_ids);
        for &(slot, page) in &slots {
            import.page(page, page_ids[slot], tree)?;
        }
        import.drain();
        form.collect(&mut import);
        layers.collect(&mut import);
        import.drain();

        if options.bookmarks {
            let children = import.bookmarks();
            if order.len() > 1 {
                outline.push(Bookmark {
                    title: text_string(source.name.rsplit_once('.').map_or(&*source.name, |s| s.0)),
                    dest: Some(vec![Object::Reference(page_ids[slots[0].0]), "Fit".into()]),
                    children,
                });
            } else {
                outline = children;
            }
        }
        let prefix = if sources.len() > 1 { format!("{} : ", source.name) } else { String::new() };
        warnings.extend(import.warnings().into_iter().map(|w| format!("{prefix}{w}")));
    }

    out.objects.insert(
        tree,
        dictionary! {
            "Type" => "Pages",
            "Count" => page_ids.len() as i64,
            "Kids" => page_ids.iter().map(|&id| Object::Reference(id)).collect::<Vec<_>>(),
        }
        .into(),
    );
    let mut catalog = dictionary! { "Type" => "Catalog", "Pages" => tree };
    if let Some(form) = form.finish(&mut out) {
        catalog.set("AcroForm", form);
    }
    if let Some(properties) = layers.finish() {
        catalog.set("OCProperties", properties);
    }
    if !outline.is_empty() {
        let root = write_outline(&mut out, outline);
        catalog.set("Outlines", root);
        catalog.set("PageMode", "UseOutlines");
    }
    let root = out.add_object(catalog);
    out.trailer.set("Root", root);

    let mut info = Dictionary::new();
    if let [only] = order[..] {
        let source = sources[only];
        if let Some(old) = source.get_dict(&source.doc.trailer, b"Info") {
            for key in ["Title", "Author", "Subject", "Keywords", "Creator", "CreationDate"] {
                if let Some(value @ Object::String(..)) = source.get(old, key.as_bytes()) {
                    info.set(key, value.clone());
                }
            }
        }
    }
    info.set("Producer", Object::string_literal("REEMaker"));
    let info = out.add_object(info);
    out.trailer.set("Info", info);
    out.prune_objects();

    Ok(Assembled { doc: out, warnings })
}

/// Écrit dans un fichier voisin puis renomme : une panne ne laisse jamais un
/// PDF tronqué, et la sortie peut remplacer l'un des fichiers d'entrée.
pub fn save_atomic(doc: &mut Document, path: &Path) -> Result<()> {
    let name = path.file_name().context("nom de fichier de sortie manquant")?;
    let mut temp_name = std::ffi::OsString::from(format!(".~{}-", std::process::id()));
    temp_name.push(name);
    let temp = path.with_file_name(temp_name);
    let mut write = || -> Result<()> {
        let mut file = BufWriter::new(std::fs::File::create(&temp)?);
        doc.save_modern(&mut file)?;
        file.flush()?;
        file.get_ref().sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)?;
        Ok(())
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        e.context(format!(
            "impossible d'écrire {} (le fichier est peut-être ouvert dans un autre logiciel)",
            path.display()
        ))
    })
}

/// Chaîne de texte PDF : ASCII si possible, sinon UTF-16.
fn text_string(text: &str) -> Object {
    if text.is_ascii() {
        return Object::string_literal(text);
    }
    let mut bytes = vec![0xFE, 0xFF];
    bytes.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
    Object::String(bytes, StringFormat::Hexadecimal)
}

struct Importer<'a> {
    source: &'a Source,
    out: &'a mut Document,
    /// Ancien identifiant vers nouveau, pour les objets partagés.
    map: HashMap<ObjectId, ObjectId>,
    /// Toutes les pages de la source ; `None` si la page n'est pas retenue.
    pages: HashMap<ObjectId, Option<ObjectId>>,
    /// Annotations des pages de la source : jamais copiées par simple renvoi.
    annotations: HashSet<ObjectId>,
    /// Champs de formulaire à garder : ceux des pages retenues, et leurs parents.
    fields: HashSet<ObjectId>,
    queue: VecDeque<(ObjectId, ObjectId)>,
    named_dests: HashMap<Vec<u8>, &'a Object>,
    signatures: usize,
}

const DEPTH_LIMIT: usize = 64;

impl<'a> Importer<'a> {
    fn new(
        source: &'a Source,
        out: &'a mut Document,
        slots: &[(usize, &PageRef)],
        page_ids: &[ObjectId],
    ) -> Self {
        let mut pages: HashMap<_, _> = source.pages.iter().map(|&id| (id, None)).collect();
        for &(slot, page) in slots {
            // Une page reprise plusieurs fois : les liens visent la première.
            pages
                .get_mut(&source.pages[page.page as usize])
                .unwrap()
                .get_or_insert(page_ids[slot]);
        }
        let mut import = Self {
            source,
            out,
            map: HashMap::new(),
            pages,
            annotations: HashSet::new(),
            fields: HashSet::new(),
            queue: VecDeque::new(),
            named_dests: HashMap::new(),
            signatures: 0,
        };
        import.index_annotations();
        import.index_named_dests();
        import
    }

    fn page_annotations(&self, page: ObjectId) -> &'a [Object] {
        let source = self.source;
        source
            .doc
            .get_dictionary(page)
            .ok()
            .and_then(|d| source.get_array(d, b"Annots"))
            .map_or(&[], |a| a)
    }

    fn index_annotations(&mut self) {
        for &page in &self.source.pages {
            let kept = self.pages[&page].is_some();
            for annotation in self.page_annotations(page) {
                let Ok(id) = annotation.as_reference() else { continue };
                self.annotations.insert(id);
                if !kept {
                    continue;
                }
                let mut node = Some(id);
                while let Some(id) = node {
                    if !self.fields.insert(id) {
                        break;
                    }
                    node = self
                        .source
                        .doc
                        .get_dictionary(id)
                        .ok()
                        .and_then(|d| d.get(b"Parent").ok())
                        .and_then(|p| p.as_reference().ok());
                }
            }
        }
    }

    fn index_named_dests(&mut self) {
        let source = self.source;
        let Some(catalog) = source.catalog() else { return };
        if let Some(dests) = source.get_dict(catalog, b"Dests") {
            for (name, dest) in dests.iter() {
                self.named_dests.insert(name.clone(), dest);
            }
        }
        let root = source.get_dict(catalog, b"Names").and_then(|n| source.get_dict(n, b"Dests"));
        let mut stack: Vec<(&Dictionary, usize)> = root.map(|r| (r, 0)).into_iter().collect();
        while let Some((node, depth)) = stack.pop() {
            for pair in source.get_array(node, b"Names").map_or(&[][..], |a| a).chunks_exact(2) {
                if let Object::String(name, _) = source.resolve(&pair[0]) {
                    self.named_dests.insert(name.clone(), &pair[1]);
                }
            }
            if depth < DEPTH_LIMIT {
                for kid in source.get_array(node, b"Kids").map_or(&[][..], |a| a) {
                    if let Ok(kid) = source.resolve(kid).as_dict() {
                        stack.push((kid, depth + 1));
                    }
                }
            }
        }
    }

    /// Traduit une destination, nommée ou explicite, vers le document produit.
    /// `None` si elle vise une page absente du résultat.
    fn destination(&mut self, dest: &'a Object) -> Option<Vec<Object>> {
        let source = self.source;
        let mut dest = source.resolve(dest);
        for _ in 0..4 {
            dest = match dest {
                Object::String(name, _) | Object::Name(name) => {
                    source.resolve(self.named_dests.get(name).copied()?)
                }
                Object::Dictionary(d) => source.get(d, b"D")?,
                _ => break,
            };
        }
        let parts = dest.as_array().ok()?;
        let page = match parts.first()? {
            Object::Reference(id) => *id,
            // Forme fautive mais répandue : le numéro de page.
            Object::Integer(n) => *source.pages.get(usize::try_from(*n).ok()?)?,
            _ => return None,
        };
        let page = (*self.pages.get(&page)?)?;
        let mut out = vec![Object::Reference(page)];
        out.extend(parts[1..].iter().map(|o| source.resolve(o).clone()));
        Some(out)
    }

    /// Destination portée par un lien ou un signet, directement ou par une
    /// action GoTo. `Some(None)` : lien interne vers une page écartée.
    #[allow(clippy::option_option)]
    fn internal_target(&mut self, dict: &'a Dictionary) -> Option<Option<Vec<Object>>> {
        if let Some(dest) = self.source.get(dict, b"Dest") {
            return Some(self.destination(dest));
        }
        let action = self.source.get_dict(dict, b"A")?;
        if !matches!(self.source.get(action, b"S"), Some(Object::Name(n)) if n == b"GoTo") {
            return None;
        }
        let dest = self.source.get(action, b"D");
        Some(dest.and_then(|d| self.destination(d)))
    }

    fn page(&mut self, page: &PageRef, new_id: ObjectId, tree: ObjectId) -> Result<()> {
        let source = self.source;
        let old_id = source.pages[page.page as usize];
        let old = source.doc.get_dictionary(old_id)?;
        let mut new = dictionary! { "Type" => "Page", "Parent" => tree };

        for (key, value) in old.iter() {
            // Renvois vers des structures globales qui ne sont pas reprises.
            const SKIPPED: &[&[u8]] = &[
                b"Type", b"Parent", b"Annots", b"StructParents", b"Tabs", b"B", b"PieceInfo", b"Thumb",
            ];
            if !SKIPPED.contains(&key.as_slice()) {
                new.set(key.clone(), self.convert(value));
            }
        }
        for key in [&b"Resources"[..], b"MediaBox", b"CropBox", b"Rotate"] {
            if !new.has(key) {
                if let Some(value) = self.inherited(old, key) {
                    new.set(key, self.convert(value));
                }
            }
        }
        if !new.has(b"MediaBox") {
            new.set("MediaBox", [0, 0, 612, 792].map(Object::from).to_vec());
        }
        if !new.has(b"Resources") {
            new.set("Resources", Dictionary::new());
        }
        let rotation = self
            .inherited(old, b"Rotate")
            .and_then(|r| source.resolve(r).as_float().ok())
            .unwrap_or(0.0) as i32;
        new.remove(b"Rotate");
        match (rotation + page.rotation).rem_euclid(360) / 90 * 90 {
            0 => {}
            angle => new.set("Rotate", angle as i64),
        }

        let first_use = self.pages[&old_id] == Some(new_id);
        let mut annotations = Vec::new();
        for annotation in self.page_annotations(old_id) {
            let Ok(dict) = source.resolve(annotation).as_dict() else { continue };
            let old_ref = annotation.as_reference().ok();
            if let Some(copy) = self.annotation(dict, new_id, first_use) {
                // Première occurrence : identité conservée, pour que champs et
                // fenêtres de commentaire s'y rattachent.
                let id = match old_ref {
                    Some(id) if first_use => self.new_id(id),
                    _ => self.out.new_object_id(),
                };
                self.out.objects.insert(id, copy.into());
                annotations.push(Object::Reference(id));
            }
        }
        if !annotations.is_empty() {
            new.set("Annots", annotations);
        }
        self.out.objects.insert(new_id, new.into());
        Ok(())
    }

    fn inherited(&self, page: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
        let mut node = page;
        for _ in 0..DEPTH_LIMIT {
            if self.source.get(node, key).is_some() {
                return node.get(key).ok();
            }
            node = self.source.get_dict(node, b"Parent")?;
        }
        None
    }

    fn field_attribute(&self, field: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
        self.inherited(field, key).map(|o| self.source.resolve(o))
    }

    fn annotation(&mut self, dict: &'a Dictionary, page: ObjectId, first_use: bool) -> Option<Dictionary> {
        let is = |key: &[u8], name: &[u8]| matches!(self.source.get(dict, key), Some(Object::Name(n)) if n == name);
        let widget = is(b"Subtype", b"Widget");
        let link = is(b"Subtype", b"Link");
        let signature = widget
            && matches!(self.field_attribute(dict, b"FT"), Some(Object::Name(n)) if n == b"Sig");

        // Un champ signé n'est plus valable dans un document recomposé. On garde
        // son apparence en simple tampon plutôt qu'une signature « invalide ».
        // Même traitement pour les champs d'une page reprise en double.
        let flatten = signature || (widget && !first_use);
        if signature && first_use && self.field_attribute(dict, b"V").is_some() {
            self.signatures += 1;
        }
        if flatten && !dict.has(b"AP") {
            return None;
        }

        let target = if link { self.internal_target(dict) } else { None };
        let mut new = Dictionary::new();
        for (key, value) in dict.iter() {
            let field_key = [
                &b"FT"[..], b"V", b"DV", b"T", b"TU", b"TM", b"Ff", b"Parent", b"Kids", b"Lock", b"SV", b"MK",
                b"AA", b"A", b"DA", b"Q", b"MaxLen", b"Opt",
            ]
            .contains(&key.as_slice());
            if key == b"P" || key == b"StructParent" || (flatten && field_key) {
                continue;
            }
            if target.is_some() && (key == b"Dest" || key == b"A") {
                continue;
            }
            let value = if key == b"Kids" { self.convert_kids(value) } else { self.convert(value) };
            new.set(key.clone(), value);
        }
        if let Some(target) = target {
            new.set("Dest", target?);
        }
        if flatten {
            new.set("Subtype", "Stamp");
        }
        new.set("P", page);
        Some(new)
    }

    fn new_id(&mut self, old: ObjectId) -> ObjectId {
        *self.map.entry(old).or_insert_with(|| self.out.new_object_id())
    }

    fn convert(&mut self, obj: &Object) -> Object {
        match obj {
            Object::Reference(id) => self.convert_ref(*id),
            Object::Array(items) => Object::Array(items.iter().map(|o| self.convert(o)).collect()),
            Object::Dictionary(dict) => Object::Dictionary(self.convert_dict(dict)),
            Object::Stream(stream) => {
                let mut copy = stream.clone();
                copy.dict = self.convert_dict(&stream.dict);
                Object::Stream(copy)
            }
            other => other.clone(),
        }
    }

    fn convert_dict(&mut self, dict: &Dictionary) -> Dictionary {
        let mut new = Dictionary::new();
        for (key, value) in dict.iter() {
            if key == b"StructParent" || key == b"StructParents" {
                continue;
            }
            new.set(key.clone(), self.convert(value));
        }
        new
    }

    fn convert_ref(&mut self, id: ObjectId) -> Object {
        if let Some(page) = self.pages.get(&id) {
            return page.map_or(Object::Null, Object::Reference);
        }
        if let Some(&new) = self.map.get(&id) {
            return Object::Reference(new);
        }
        let Ok(target) = self.source.doc.get_object(id) else {
            return Object::Null;
        };
        // Ces objets ramèneraient tout le document source.
        if let Ok(dict) = target.as_dict() {
            if [&b"Catalog"[..], b"Pages", b"StructTreeRoot", b"StructElem"]
                .iter()
                .any(|t| dict.has_type(t))
            {
                return Object::Null;
            }
        }
        if self.annotations.contains(&id) {
            // Écrite par `page` si sa page est retenue, absente sinon.
            return if self.fields.contains(&id) {
                Object::Reference(self.new_id(id))
            } else {
                Object::Null
            };
        }
        let new = self.new_id(id);
        self.queue.push_back((id, new));
        Object::Reference(new)
    }

    /// Enfants d'un champ, limités à ceux des pages retenues.
    fn convert_kids(&mut self, kids: &Object) -> Object {
        let kids = match self.source.resolve(kids) {
            Object::Array(kids) => kids.clone(),
            other => return self.convert(other),
        };
        let mut kept = Vec::new();
        for kid in &kids {
            if kid.as_reference().map_or(true, |id| self.fields.contains(&id)) {
                kept.push(self.convert(kid));
            }
        }
        Object::Array(kept)
    }

    fn drain(&mut self) {
        while let Some((old, new)) = self.queue.pop_front() {
            let source = self.source;
            let Ok(object) = source.doc.get_object(old) else { continue };
            let copy = match object {
                Object::Dictionary(dict) if self.fields.contains(&old) => {
                    let mut copy = self.convert_dict_without_kids(dict);
                    if let Ok(kids) = dict.get(b"Kids") {
                        copy.set("Kids", self.convert_kids(kids));
                    }
                    copy.into()
                }
                other => self.convert(other),
            };
            self.out.objects.insert(new, copy);
        }
    }

    fn convert_dict_without_kids(&mut self, dict: &Dictionary) -> Dictionary {
        let mut dict = dict.clone();
        dict.remove(b"Kids");
        self.convert_dict(&dict)
    }

    fn bookmarks(&mut self) -> Vec<Bookmark> {
        let source = self.source;
        let first = source
            .catalog()
            .and_then(|c| source.get_dict(c, b"Outlines"))
            .and_then(|o| o.get(b"First").ok());
        let mut seen = HashSet::new();
        first.map_or_else(Vec::new, |f| self.bookmark_list(f, &mut seen, 0))
    }

    fn bookmark_list(&mut self, first: &'a Object, seen: &mut HashSet<ObjectId>, depth: usize) -> Vec<Bookmark> {
        let source = self.source;
        let mut list = Vec::new();
        let mut next = Some(first);
        while let Some(link) = next {
            let Ok(id) = link.as_reference() else { break };
            if !seen.insert(id) || depth > DEPTH_LIMIT {
                break;
            }
            let Ok(item) = source.doc.get_dictionary(id) else { break };
            let children = match item.get(b"First") {
                Ok(child) => self.bookmark_list(child, seen, depth + 1),
                Err(_) => Vec::new(),
            };
            let dest = self.internal_target(item).flatten();
            if dest.is_some() || !children.is_empty() {
                list.push(Bookmark {
                    title: source.get(item, b"Title").cloned().unwrap_or_else(|| text_string("")),
                    dest,
                    children,
                });
            }
            next = item.get(b"Next").ok();
        }
        list
    }

    fn warnings(&self) -> Vec<String> {
        let mut list = Vec::new();
        let Some(catalog) = self.source.catalog() else { return list };
        if self.signatures > 0 {
            list.push(format!(
                "{} signature(s) électronique(s) conservée(s) en image seulement : la valeur juridique reste dans l'original",
                self.signatures
            ));
        }
        if let Some(level) = self.source.pdfa_level() {
            list.push(format!("conformité PDF/A-{level} perdue : gardez l'original pour l'archivage"));
        }
        if catalog.has(b"StructTreeRoot") {
            list.push("balisage d'accessibilité non repris".to_owned());
        }
        if self.source.get_dict(catalog, b"Names").is_some_and(|n| n.has(b"EmbeddedFiles")) {
            list.push("pièces jointes du PDF non reprises".to_owned());
        }
        if self.source.get_dict(catalog, b"AcroForm").is_some_and(|f| f.has(b"XFA")) {
            list.push("formulaire XFA : seule la version classique du formulaire est reprise".to_owned());
        }
        list
    }
}

struct Bookmark {
    title: Object,
    dest: Option<Vec<Object>>,
    children: Vec<Bookmark>,
}

fn write_outline(out: &mut Document, items: Vec<Bookmark>) -> ObjectId {
    let root = out.new_object_id();
    let (first, last, count) = write_bookmarks(out, items, root);
    out.objects.insert(
        root,
        dictionary! { "Type" => "Outlines", "First" => first, "Last" => last, "Count" => count }.into(),
    );
    root
}

/// `items` ne doit pas être vide. Les branches sont repliées, d'où les
/// décomptes négatifs exigés par la norme.
fn write_bookmarks(out: &mut Document, items: Vec<Bookmark>, parent: ObjectId) -> (ObjectId, ObjectId, i64) {
    let ids: Vec<ObjectId> = items.iter().map(|_| out.new_object_id()).collect();
    for (i, item) in items.into_iter().enumerate() {
        let mut dict = dictionary! { "Title" => item.title, "Parent" => parent };
        if let Some(dest) = item.dest {
            dict.set("Dest", dest);
        }
        if i > 0 {
            dict.set("Prev", ids[i - 1]);
        }
        if let Some(&next) = ids.get(i + 1) {
            dict.set("Next", next);
        }
        if !item.children.is_empty() {
            let (first, last, count) = write_bookmarks(out, item.children, ids[i]);
            dict.set("First", first);
            dict.set("Last", last);
            dict.set("Count", -count);
        }
        out.objects.insert(ids[i], dict.into());
    }
    (ids[0], ids[ids.len() - 1], ids.len() as i64)
}

/// Formulaire réuni de toutes les sources.
#[derive(Default)]
struct Form {
    fields: Vec<Object>,
    names: HashSet<Vec<u8>>,
    resources: Dictionary,
    need_appearances: bool,
    sources: usize,
}

impl Form {
    fn collect(&mut self, import: &mut Importer) {
        let source = import.source;
        let Some(form) = source.catalog().and_then(|c| source.get_dict(c, b"AcroForm")) else {
            return;
        };
        self.sources += 1;
        let appearance = source.get(form, b"DA").cloned();
        let quadding = source.get(form, b"Q").cloned();

        for field in source.get_array(form, b"Fields").map_or(&[][..], |a| a) {
            let Ok(old) = field.as_reference() else { continue };
            // Seuls les champs présents sur une page retenue ont été copiés.
            if !import.fields.contains(&old) {
                continue;
            }
            let Object::Reference(id) = import.convert_ref(old) else { continue };
            import.drain();
            let Some(Object::Dictionary(dict)) = import.out.objects.get_mut(&id) else { continue };
            // Champ de signature, dont les zones sont devenues de simples tampons.
            if matches!(dict.get(b"Subtype"), Ok(Object::Name(n)) if n == b"Stamp")
                || matches!(dict.get(b"FT"), Ok(Object::Name(n)) if n == b"Sig")
            {
                continue;
            }
            // Deux champs racine de même nom partageraient leur valeur.
            if let Ok(Object::String(name, format)) = dict.get(b"T") {
                if !self.names.insert(name.clone()) {
                    let (mut renamed, format) = (name.clone(), format.clone());
                    let suffix = format!("_{}", self.sources);
                    if renamed.starts_with(&[0xFE, 0xFF]) {
                        renamed.extend(suffix.encode_utf16().flat_map(u16::to_be_bytes));
                    } else {
                        renamed.extend(suffix.bytes());
                    }
                    self.names.insert(renamed.clone());
                    dict.set("T", Object::String(renamed, format));
                }
            }
            for (key, default) in [("DA", &appearance), ("Q", &quadding)] {
                if let (false, Some(value)) = (dict.has(key.as_bytes()), default) {
                    dict.set(key, value.clone());
                }
            }
            self.fields.push(Object::Reference(id));
        }

        if let Some(resources) = source.get_dict(form, b"DR") {
            for (category, value) in resources.iter() {
                let Ok(entries) = source.resolve(value).as_dict() else { continue };
                if !self.resources.has(category) {
                    self.resources.set(category.clone(), Dictionary::new());
                }
                for (name, entry) in entries.iter() {
                    let known = self.resources.get(category).and_then(Object::as_dict).is_ok_and(|d| d.has(name));
                    if !known {
                        let entry = import.convert(entry);
                        if let Ok(target) = self.resources.get_mut(category).and_then(Object::as_dict_mut) {
                            target.set(name.clone(), entry);
                        }
                    }
                }
            }
        }
        self.need_appearances |= matches!(source.get(form, b"NeedAppearances"), Some(Object::Boolean(true)));
    }

    fn finish(self, out: &mut Document) -> Option<ObjectId> {
        if self.fields.is_empty() {
            return None;
        }
        let mut form = dictionary! { "Fields" => self.fields, "DR" => self.resources };
        if self.need_appearances {
            form.set("NeedAppearances", true);
        }
        Some(out.add_object(form))
    }
}

/// Calques : sans leur configuration, un calque masqué réapparaîtrait.
#[derive(Default)]
struct Layers {
    all: Vec<Object>,
    off: Vec<Object>,
    order: Vec<Object>,
}

impl Layers {
    fn collect(&mut self, import: &mut Importer) {
        let source = import.source;
        let Some(properties) = source.catalog().and_then(|c| source.get_dict(c, b"OCProperties")) else {
            return;
        };
        let empty = Dictionary::new();
        let config = source.get_dict(properties, b"D").unwrap_or(&empty);
        let ids = |dict: &Dictionary, key: &[u8]| -> Vec<ObjectId> {
            source
                .get_array(dict, key)
                .map_or(&[][..], |a| a)
                .iter()
                .filter_map(|o| o.as_reference().ok())
                .collect()
        };
        let base_off = matches!(source.get(config, b"BaseState"), Some(Object::Name(n)) if n == b"OFF");
        let (on, off) = (ids(config, b"ON"), ids(config, b"OFF"));
        for group in ids(properties, b"OCGs") {
            let Some(&id) = import.map.get(&group) else { continue };
            self.all.push(id.into());
            self.order.push(id.into());
            if off.contains(&group) || (base_off && !on.contains(&group)) {
                self.off.push(id.into());
            }
        }
    }

    fn finish(self) -> Option<Dictionary> {
        if self.all.is_empty() {
            return None;
        }
        Some(dictionary! {
            "OCGs" => self.all,
            "D" => dictionary! { "Order" => self.order, "OFF" => self.off },
        })
    }
}
