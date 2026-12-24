//! Opérations de base sur les documents PDF (chargement, géométrie, pages).

use crate::canvas::Rect;
use anyhow::{anyhow, bail, Context, Result};
use lopdf::{dictionary, Dictionary, Document, LoadOptions, Object, ObjectId};
use std::collections::HashSet;
use std::path::Path;

/// Le document ne s'ouvre qu'avec un mot de passe.
#[derive(Debug)]
pub struct MotDePasse;

impl std::fmt::Display for MotDePasse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("le document est protégé par un mot de passe")
    }
}

impl std::error::Error for MotDePasse {}

pub fn charger(chemin: &Path) -> Result<Document> {
    let octets = std::fs::read(chemin).with_context(|| format!("lecture de {}", chemin.display()))?;
    charger_memoire(&octets, false)
}

/// Charge un PDF. Avec `reconstruire`, la table des références est refaite en
/// parcourant tout le fichier ; sinon elle ne l'est que si elle est illisible.
pub fn charger_memoire(octets: &[u8], reconstruire: bool) -> Result<Document> {
    let options = LoadOptions { force_reconstruct: reconstruire, ..LoadOptions::default() };
    let mut doc = Document::load_mem_with_options(octets, options).map_err(|e| match e {
        lopdf::Error::InvalidPassword => anyhow!(MotDePasse),
        e => anyhow!("PDF illisible : {e}"),
    })?;
    if doc.is_encrypted() {
        bail!(MotDePasse);
    }
    doc.encryption_state = None;
    if doc.get_pages().is_empty() {
        if !reconstruire {
            return charger_memoire(octets, true);
        }
        bail!("aucune page lisible dans le document");
    }
    Ok(doc)
}

pub fn enregistrer(doc: &mut Document, chemin: &Path) -> Result<()> {
    std::fs::write(chemin, octets(doc)?).with_context(|| format!("écriture de {}", chemin.display()))
}

pub fn octets(doc: &mut Document) -> Result<Vec<u8>> {
    doc.prune_objects();
    doc.max_id = doc.objects.keys().map(|k| k.0).max().unwrap_or(0);
    let mut v = Vec::new();
    doc.save_to(&mut v).map_err(|e| anyhow!("génération du PDF : {e}"))?;
    Ok(v)
}

/// Document vide avec une racine de pages sans enfant.
pub fn vide() -> Document {
    let mut doc = Document::with_version("1.7");
    let pages = doc.add_object(dictionary! { "Type" => "Pages", "Kids" => Vec::<Object>::new(), "Count" => 0 });
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc
}

/// Suit les références jusqu'à la valeur.
pub fn resoudre<'a>(doc: &'a Document, o: &'a Object) -> &'a Object {
    doc.dereference(o).map(|(_, o)| o).unwrap_or(o)
}

pub fn dict_de<'a>(doc: &'a Document, d: &'a Dictionary, cle: &[u8]) -> Option<&'a Dictionary> {
    match resoudre(doc, d.get(cle).ok()?) {
        Object::Dictionary(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}

pub fn nombre(doc: &Document, o: &Object) -> Option<f64> {
    resoudre(doc, o).as_float_f64().ok()
}

/// Attribut de page, éventuellement hérité de l'arbre des pages.
pub fn attribut<'a>(doc: &'a Document, page: ObjectId, cle: &[u8]) -> Option<&'a Object> {
    let mut id = page;
    for _ in 0..64 {
        let d = doc.get_dictionary(id).ok()?;
        if let Ok(o) = d.get(cle) {
            return Some(resoudre(doc, o));
        }
        id = d.get(b"Parent").ok()?.as_reference().ok()?;
    }
    None
}

fn boite(doc: &Document, page: ObjectId, cle: &[u8]) -> Option<[f64; 4]> {
    let a = attribut(doc, page, cle)?.as_array().ok()?;
    let v: Vec<f64> = a.iter().filter_map(|o| nombre(doc, o)).collect();
    let [x1, y1, x2, y2] = v[..] else { return None };
    let b = [x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2)];
    (b[2] - b[0] > 1.0 && b[3] - b[1] > 1.0).then_some(b)
}

/// Zone visible d'une page et sa rotation d'affichage (0, 90, 180, 270).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometrie {
    pub zone: Rect,
    pub rotation: i64,
}

impl Geometrie {
    pub fn de(doc: &Document, page: ObjectId) -> Geometrie {
        let m = boite(doc, page, b"MediaBox").unwrap_or([0.0, 0.0, 595.0, 842.0]);
        let c = boite(doc, page, b"CropBox").unwrap_or(m);
        let z = [c[0].max(m[0]), c[1].max(m[1]), c[2].min(m[2]), c[3].min(m[3])];
        let z = if z[2] - z[0] > 1.0 && z[3] - z[1] > 1.0 { z } else { m };
        let r = attribut(doc, page, b"Rotate").and_then(|o| o.as_float_f64().ok()).unwrap_or(0.0) as i64;
        Geometrie { zone: Rect::new(z[0], z[1], z[2] - z[0], z[3] - z[1]), rotation: r.rem_euclid(360) / 90 * 90 }
    }

    /// Largeur et hauteur telles que vues à l'écran.
    pub fn taille_vue(&self) -> (f64, f64) {
        if self.rotation % 180 == 0 { (self.zone.l, self.zone.h) } else { (self.zone.h, self.zone.l) }
    }

    /// Convertit un rectangle exprimé dans la page vue (origine en bas à
    /// gauche) vers les coordonnées du PDF.
    pub fn vers_page(&self, r: Rect) -> Rect {
        let z = self.zone;
        match self.rotation {
            90 => Rect::new(z.x + z.l - r.y - r.h, z.y + r.x, r.h, r.l),
            180 => Rect::new(z.x + z.l - r.x - r.l, z.y + z.h - r.y - r.h, r.l, r.h),
            270 => Rect::new(z.x + r.y, z.y + z.h - r.x - r.l, r.h, r.l),
            _ => Rect::new(z.x + r.x, z.y + r.y, r.l, r.h),
        }
    }

    /// Inverse de [`Self::vers_page`].
    pub fn vers_vue(&self, r: Rect) -> Rect {
        let z = self.zone;
        match self.rotation {
            90 => Rect::new(r.y - z.y, z.x + z.l - r.x - r.l, r.h, r.l),
            180 => Rect::new(z.x + z.l - r.x - r.l, z.y + z.h - r.y - r.h, r.l, r.h),
            270 => Rect::new(z.y + z.h - r.y - r.h, r.x - z.x, r.h, r.l),
            _ => Rect::new(r.x - z.x, r.y - z.y, r.l, r.h),
        }
    }

    /// Matrice qui redresse un formulaire pour qu'il se lise droit.
    pub fn matrice(&self) -> [f64; 6] {
        match self.rotation {
            90 => [0.0, 1.0, -1.0, 0.0, 0.0, 0.0],
            180 => [-1.0, 0.0, 0.0, -1.0, 0.0, 0.0],
            270 => [0.0, -1.0, 1.0, 0.0, 0.0, 0.0],
            _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        }
    }
}

pub fn objet_rect(r: Rect) -> Object {
    Object::Array([r.x, r.y, r.x + r.l, r.y + r.h].iter().map(|v| Object::Real(*v)).collect())
}

/// Ajoute une annotation à la page, que `/Annots` soit direct, indirect ou absent.
pub fn ajouter_annotation(doc: &mut Document, page: ObjectId, annotation: Dictionary) -> Result<()> {
    let id = doc.add_object(annotation);
    let mut liste = match doc.get_dictionary(page)?.get(b"Annots") {
        Ok(o) => resoudre(doc, o).as_array().cloned().unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    liste.push(id.into());
    doc.get_dictionary_mut(page)?.set("Annots", liste);
    Ok(())
}

/// Ajoute au document des pages déjà présentes parmi ses objets, en tête ou en
/// fin. L'arbre existant n'est pas modifié : il devient un enfant de la racine.
pub fn accrocher_pages(doc: &mut Document, pages: &[ObjectId], en_tete: bool) -> Result<()> {
    if pages.is_empty() {
        return Ok(());
    }
    let ancienne = doc.catalog()?.get(b"Pages")?.as_reference()?;
    let nb = doc.get_pages().len();
    let racine = doc.new_object_id();
    let groupe = doc.add_object(dictionary! {
        "Type" => "Pages", "Parent" => racine, "Count" => pages.len() as i64,
        "Kids" => pages.iter().map(|p| Object::Reference(*p)).collect::<Vec<_>>(),
    });
    for p in pages {
        doc.get_dictionary_mut(*p)?.set("Parent", groupe);
    }
    let mut enfants: Vec<Object> = vec![groupe.into()];
    if nb > 0 {
        doc.get_dictionary_mut(ancienne)?.set("Parent", racine);
        enfants.insert(if en_tete { 1 } else { 0 }, ancienne.into());
    }
    doc.set_object(
        racine,
        dictionary! { "Type" => "Pages", "Kids" => enfants, "Count" => (nb + pages.len()) as i64 },
    );
    doc.catalog_mut()?.set("Pages", racine);
    Ok(())
}

/// Copie toutes les pages de `src` parmi les objets de `dest` sans les
/// accrocher ; rend leurs identifiants dans l'ordre.
pub fn importer_pages(dest: &mut Document, mut src: Document) -> Result<Vec<ObjectId>> {
    src.renumber_objects_with(dest.max_id + 1);
    let pages: Vec<ObjectId> = src.get_pages().into_values().collect();
    for p in &pages {
        let herites: Vec<(&str, Object)> = ["Resources", "MediaBox", "CropBox", "Rotate"]
            .into_iter()
            .filter_map(|c| Some((c, attribut(&src, *p, c.as_bytes())?.clone())))
            .collect();
        let d = src.get_dictionary_mut(*p)?;
        for (c, o) in herites {
            d.set(c, o);
        }
        d.remove(b"Parent");
    }
    let formulaire = src.catalog().ok().and_then(|c| dict_de(&src, c, b"AcroForm")).cloned();
    dest.max_id = dest.max_id.max(src.max_id);
    dest.objects.extend(src.objects);
    if let Some(f) = formulaire {
        fusionner_formulaire(dest, f);
    }
    Ok(pages)
}

/// Ajoute les champs de `f`, dont les objets sont déjà dans `dest`, au formulaire de `dest`.
fn fusionner_formulaire(dest: &mut Document, f: Dictionary) {
    let mut actuel = dest.catalog().ok().and_then(|c| dict_de(dest, c, b"AcroForm")).cloned().unwrap_or_default();
    let champs = |d: &Dictionary| {
        d.get(b"Fields").ok().and_then(|o| resoudre(dest, o).as_array().ok()).cloned().unwrap_or_default()
    };
    let nom = |o: &Object| resoudre(dest, o).as_dict().ok().and_then(|d| d.get(b"T").ok()).map(|t| texte_pdf(resoudre(dest, t)));
    let mut liste = champs(&actuel);
    let nouveaux = champs(&f);
    if nouveaux.is_empty() {
        return;
    }
    // Deux champs de même nom partageraient leur valeur : les nouveaux sont renommés.
    let mut pris: HashSet<String> = liste.iter().filter_map(nom).collect();
    let anciens = pris.clone();
    pris.extend(nouveaux.iter().filter_map(nom));
    let mut renommes = Vec::new();
    for o in &nouveaux {
        let (Ok(id), Some(n)) = (o.as_reference(), nom(o)) else { continue };
        if anciens.contains(&n) {
            let libre = (1..).map(|i| if i == 1 { format!("{n} (page de garde)") } else { format!("{n} (page de garde {i})") }).find(|n| !pris.contains(n)).unwrap_or_default();
            pris.insert(libre.clone());
            renommes.push((id, libre));
        }
    }
    let sous = |d: &Dictionary, k: &[u8]| dict_de(dest, d, k).cloned().unwrap_or_default();
    let mut dr = sous(&actuel, b"DR");
    let mut polices = sous(&dr, b"Font");
    for (k, v) in sous(&sous(&f, b"DR"), b"Font").iter() {
        if !polices.has(k) {
            polices.set(k.clone(), v.clone());
        }
    }
    dr.set("Font", polices);
    actuel.set("DR", dr);
    if let (false, Ok(da)) = (actuel.has(b"DA"), f.get(b"DA")) {
        actuel.set("DA", da.clone());
    }
    // Un formulaire XFA masquerait les champs ajoutés.
    actuel.remove(b"XFA");
    liste.extend(nouveaux);
    actuel.set("Fields", liste);
    for (id, n) in renommes {
        if let Ok(d) = dest.get_dictionary_mut(id) {
            d.set("T", chaine(&n));
        }
    }
    if let Ok(c) = dest.catalog_mut() {
        c.set("AcroForm", actuel);
    }
}

/// Ne garde que les pages `debut..=fin` (numérotées à partir de 1).
pub fn garder_pages(doc: &mut Document, debut: usize, fin: usize) {
    let nb = doc.get_pages().len();
    let retirees: Vec<u32> = (1..=nb).filter(|p| *p < debut || *p > fin).map(|p| p as u32).collect();
    if !retirees.is_empty() {
        doc.delete_pages(&retirees);
    }
}

pub fn texte_pdf(o: &Object) -> String {
    lopdf::decode_text_string(o).unwrap_or_else(|_| String::from_utf8_lossy(o.as_str().unwrap_or_default()).into_owned())
}

/// Chaîne PDF : ASCII tel quel, sinon UTF-16 avec marque d'ordre.
pub fn chaine(t: &str) -> Object {
    if t.is_ascii() {
        return Object::string_literal(t);
    }
    let mut v = vec![0xFE, 0xFF];
    v.extend(t.encode_utf16().flat_map(u16::to_be_bytes));
    Object::String(v, lopdf::StringFormat::Hexadecimal)
}

/// Informations affichées à l'ouverture d'une procédure.
pub fn informations(doc: &Document, taille: usize) -> Vec<(&'static str, String)> {
    let mut v = vec![("Pages", doc.get_pages().len().to_string())];
    let info = doc.trailer.get(b"Info").ok().map(|o| resoudre(doc, o)).and_then(|o| o.as_dict().ok());
    for (cle, nom) in [("Title", "Titre"), ("Author", "Auteur"), ("Creator", "Créateur"), ("Producer", "Producteur"), ("CreationDate", "Date de création"), ("ModDate", "Date de modification")] {
        let Some(t) = info.and_then(|i| i.get(cle.as_bytes()).ok()).map(|o| texte_pdf(resoudre(doc, o))) else { continue };
        let t = if cle.ends_with("Date") { date_lisible(&t) } else { t };
        if !t.trim().is_empty() {
            v.push((nom, t.trim().to_string()));
        }
    }
    if let Some(p) = doc.get_pages().values().next() {
        let g = Geometrie::de(doc, *p);
        let (l, h) = g.taille_vue();
        let mm = |p: f64| (p * 25.4 / 72.0).round();
        v.push(("Taille de page", format!("{} x {} mm{}", mm(l), mm(h), if (mm(l) - 210.0).abs() < 3.0 && (mm(h) - 297.0).abs() < 3.0 { " (A4)" } else { "" })));
        if g.rotation != 0 {
            v.push(("Rotation", format!("{}°", g.rotation)));
        }
    }
    let form = doc.catalog().ok().is_some_and(|c| c.has(b"AcroForm"));
    v.push(("Formulaire", if form { "oui" } else { "non" }.into()));
    v.push(("Taille du fichier", if taille > 1_048_576 { format!("{:.1} Mo", taille as f64 / 1_048_576.0) } else { format!("{} Ko", taille.div_ceil(1024)) }));
    v.push(("Version PDF", doc.version.clone()));
    v
}

fn date_lisible(t: &str) -> String {
    let c: String = t.trim_start_matches("D:").chars().take_while(|c| c.is_ascii_digit()).collect();
    if c.len() < 8 {
        return t.to_string();
    }
    let mut s = format!("{}/{}/{}", &c[6..8], &c[4..6], &c[0..4]);
    if c.len() >= 12 {
        s += &format!(" {}:{}", &c[8..10], &c[10..12]);
    }
    s
}
