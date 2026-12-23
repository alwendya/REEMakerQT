//! Outils : fusion, réparation, extraction, conversion en images et
//! traitement d'images par lot.

use crate::canvas::{ajouter_image, Canvas, Couleur, Rect};
use crate::pdf::{self, attribut};
use crate::polices::{JeuPolices, Police};
use ab_glyph::{point, Font, FontRef, PxScale, ScaleFont};
use anyhow::{anyhow, bail, Context, Result};
use image::codecs::{jpeg::JpegEncoder, png::PngEncoder};
use image::{DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder, ImageReader, Rgba, RgbaImage};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use std::collections::{BTreeMap, HashSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};

pub const EXTENSIONS_IMAGE: [&str; 7] = ["jpg", "jpeg", "png", "bmp", "tif", "tiff", "webp"];

pub fn est_image(p: &Path) -> bool {
    p.extension().is_some_and(|e| EXTENSIONS_IMAGE.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

/// Lit une liste de pages comme `1-3, 5, 8-` ; vide : toutes. Les pages sont
/// rendues à partir de 1, dans l'ordre demandé.
pub fn liste_pages(t: &str, nb: usize) -> Result<Vec<usize>> {
    if t.trim().is_empty() {
        return Ok((1..=nb).collect());
    }
    let mut v = Vec::new();
    for p in t.split([',', ';']).map(str::trim).filter(|p| !p.is_empty()) {
        let lire = |s: &str, d: usize| -> Result<usize> {
            let s = s.trim();
            let n = if s.is_empty() { d } else { s.parse().map_err(|_| anyhow!("« {p} » n'est pas une page"))? };
            if n < 1 || n > nb {
                bail!("la page {n} n'existe pas (le document en compte {nb})");
            }
            Ok(n)
        };
        match p.split_once('-') {
            Some((a, b)) => {
                let (a, b) = (lire(a, 1)?, lire(b, nb)?);
                if a <= b { v.extend(a..=b) } else { v.extend((b..=a).rev()) }
            }
            None => v.push(lire(p, 0)?),
        }
    }
    Ok(v)
}

/// Nouveau document avec les pages demandées (à partir de 1), sans les objets
/// des autres pages.
pub fn extraire_pages(src: &Document, liste: &[usize]) -> Result<Document> {
    let toutes = src.get_pages();
    let pages: Vec<ObjectId> = liste.iter().map(|n| toutes.get(&(*n as u32)).copied().ok_or_else(|| anyhow!("page {n} absente"))).collect::<Result<_>>()?;
    let gardees: HashSet<ObjectId> = pages.iter().copied().collect();
    let autres: HashSet<ObjectId> = toutes.values().copied().filter(|p| !gardees.contains(p)).collect();
    let mut dest = pdf::vide();
    dest.version = src.version.clone();
    let decalage = dest.max_id;
    let id = |o: ObjectId| (o.0 + decalage, o.1);
    dest.max_id += src.max_id;
    let mut vus: HashSet<ObjectId> = gardees.clone();
    let mut pile: Vec<ObjectId> = Vec::new();
    // Remplace les liens vers une page absente et note les objets à copier.
    fn copier(o: &Object, id: &dyn Fn(ObjectId) -> ObjectId, exclu: &dyn Fn(&ObjectId) -> bool, suite: &mut Vec<ObjectId>) -> Object {
        let dict = |d: &Dictionary, suite: &mut Vec<ObjectId>| {
            let mut n = Dictionary::new();
            for (k, v) in d.iter() {
                n.set(k.clone(), copier(v, id, exclu, suite));
            }
            n
        };
        match o {
            Object::Reference(r) if exclu(r) => Object::Null,
            Object::Reference(r) => {
                suite.push(*r);
                Object::Reference(id(*r))
            }
            Object::Array(a) => Object::Array(a.iter().map(|v| copier(v, id, exclu, suite)).collect()),
            Object::Dictionary(d) => Object::Dictionary(dict(d, suite)),
            Object::Stream(s) => {
                let mut n = s.clone();
                n.dict = dict(&s.dict, suite);
                Object::Stream(n)
            }
            o => o.clone(),
        }
    }
    let exclu = |r: &ObjectId| autres.contains(r) || src.get_dictionary(*r).is_ok_and(|d| d.get(b"Type").and_then(Object::as_name).is_ok_and(|t| t == b"Pages"));
    for p in &gardees {
        let mut d = src.get_dictionary(*p)?.clone();
        d.remove(b"Parent");
        for c in ["Resources", "MediaBox", "CropBox", "Rotate"] {
            if !d.has(c.as_bytes()) {
                if let Some(o) = attribut(src, *p, c.as_bytes()) {
                    d.set(c, o.clone());
                }
            }
        }
        let n = copier(&Object::Dictionary(d), &id, &exclu, &mut pile);
        dest.objects.insert(id(*p), n);
    }
    while let Some(r) = pile.pop() {
        if vus.insert(r) {
            if let Some(o) = src.objects.get(&r) {
                let n = copier(o, &id, &exclu, &mut pile);
                dest.objects.insert(id(r), n);
            }
        }
    }
    // Une page demandée plusieurs fois a besoin d'un objet par occurrence.
    let mut placees = HashSet::new();
    let mut finales = Vec::new();
    for p in &pages {
        let i = id(*p);
        finales.push(if placees.insert(i) { i } else { let d = dest.get_dictionary(i)?.clone(); dest.add_object(d) });
    }
    if let Some(f) = src.catalog().ok().and_then(|c| pdf::dict_de(src, c, b"AcroForm")) {
        let mut champs = Vec::new();
        if let Some(a) = f.get(b"Fields").ok().and_then(|o| pdf::resoudre(src, o).as_array().ok()) {
            champs.extend(a.iter().filter(|o| o.as_reference().is_ok_and(|r| vus.contains(&r))).map(|o| copier(o, &id, &exclu, &mut pile)));
        }
        if !champs.is_empty() {
            let mut n = Dictionary::new();
            for (k, v) in f.iter().filter(|(k, _)| matches!(k.as_slice(), b"DR" | b"DA" | b"NeedAppearances" | b"Q")) {
                n.set(k.clone(), copier(v, &id, &exclu, &mut pile));
            }
            while let Some(r) = pile.pop() {
                if vus.insert(r) {
                    if let Some(o) = src.objects.get(&r) {
                        let c = copier(o, &id, &exclu, &mut pile);
                        dest.objects.insert(id(r), c);
                    }
                }
            }
            n.set("Fields", champs);
            dest.catalog_mut()?.set("AcroForm", n);
        }
    }
    pdf::accrocher_pages(&mut dest, &finales, false)?;
    Ok(dest)
}

#[derive(Clone, Debug)]
pub struct EntreeFusion {
    pub chemin: PathBuf,
    /// Pages à prendre, voir [`liste_pages`].
    pub pages: String,
}

#[derive(Clone, Debug)]
pub struct OptionsFusion {
    /// Agrandit ou réduit les images aux dimensions d'une page A4.
    pub adapter_a4: bool,
    /// Recompresse les images ajoutées en JPEG (qualité 70).
    pub alleger: bool,
}

pub fn fusionner(entrees: &[EntreeFusion], o: &OptionsFusion, suivi: &dyn Fn(usize) -> bool) -> Result<Document> {
    if entrees.is_empty() {
        bail!("ajoutez au moins un document");
    }
    let mut dest = pdf::vide();
    let mut toutes = Vec::new();
    for (i, e) in entrees.iter().enumerate() {
        if !suivi(i) {
            bail!("opération abandonnée");
        }
        let nom = e.chemin.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if est_image(&e.chemin) {
            toutes.push(page_image(&mut dest, &std::fs::read(&e.chemin).with_context(|| nom.clone())?, o).with_context(|| nom)?);
        } else {
            let src = pdf::charger(&e.chemin).with_context(|| nom.clone())?;
            let l = liste_pages(&e.pages, src.get_pages().len()).with_context(|| nom.clone())?;
            let src = extraire_pages(&src, &l).with_context(|| nom)?;
            toutes.extend(pdf::importer_pages(&mut dest, src)?);
        }
    }
    pdf::accrocher_pages(&mut dest, &toutes, false)?;
    Ok(dest)
}

/// Ouvre une image et la redresse selon son orientation EXIF.
pub fn ouvrir_image(octets: &[u8]) -> Result<(DynamicImage, bool)> {
    let mut lecteur = ImageReader::new(Cursor::new(octets)).with_guessed_format()?;
    lecteur.no_limits();
    let mut dec = lecteur.into_decoder().map_err(|e| anyhow!("image illisible : {e}"))?;
    let sens = dec.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(dec).map_err(|e| anyhow!("image illisible : {e}"))?;
    img.apply_orientation(sens);
    Ok((img, sens != image::metadata::Orientation::NoTransforms))
}

fn page_image(doc: &mut Document, octets: &[u8], o: &OptionsFusion) -> Result<ObjectId> {
    let (img, redressee) = ouvrir_image(octets)?;
    let donnees = if o.alleger || redressee {
        encoder(&aplatir(&img), Format::Jpeg, if o.alleger { 70 } else { 92 })?
    } else {
        octets.to_vec()
    };
    let (id, l, h) = ajouter_image(doc, &donnees)?;
    let (mut l, mut h) = (l as f64, h as f64);
    let (al, ah) = if h > l { (595.0, 842.0) } else { (842.0, 595.0) };
    let k = if o.adapter_a4 { (al / l).min(ah / h) } else { (14400.0 / l.max(h)).min(1.0) };
    (l, h) = (l * k, h * k);
    let mut cv = Canvas::default();
    cv.image(id, Rect::new(0.0, 0.0, l, h));
    let res = cv.ressources(&JeuPolices::nouveau());
    let contenu = doc.add_object(Stream::new(dictionary! {}, cv.contenu.into_bytes()));
    Ok(doc.add_object(dictionary! {
        "Type" => "Page", "Resources" => res, "Contents" => contenu,
        "MediaBox" => vec![0.into(), 0.into(), Object::Real(l), Object::Real(h)],
    }))
}

/// Reconstruit un PDF abîmé : la table des références est refaite à partir des
/// objets présents, les objets inutiles sont retirés et les flux compressés.
pub fn reparer(octets: &[u8]) -> Result<Document> {
    let mut doc = pdf::charger_memoire(octets, true).or_else(|_| pdf::charger_memoire(octets, false))?;
    let pages: Vec<ObjectId> = doc.get_pages().into_values().filter(|p| doc.get_dictionary(*p).is_ok()).collect();
    if pages.is_empty() {
        bail!("aucune page n'a pu être récupérée");
    }
    doc.compress();
    Ok(doc)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Format {
    Jpeg,
    Png,
    Tiff,
    Bmp,
    Webp,
}

impl Format {
    pub const TOUS: [Format; 5] = [Format::Jpeg, Format::Png, Format::Tiff, Format::Bmp, Format::Webp];
    pub fn extension(self) -> &'static str {
        match self {
            Format::Jpeg => "jpg",
            Format::Png => "png",
            Format::Tiff => "tif",
            Format::Bmp => "bmp",
            Format::Webp => "webp",
        }
    }
    pub fn libelle(self) -> &'static str {
        match self {
            Format::Jpeg => "JPEG",
            Format::Png => "PNG",
            Format::Tiff => "TIFF",
            Format::Bmp => "BMP",
            Format::Webp => "WebP (sans perte)",
        }
    }
    pub fn depuis(p: &Path) -> Option<Format> {
        Some(match p.extension()?.to_string_lossy().to_lowercase().as_str() {
            "jpg" | "jpeg" => Format::Jpeg,
            "png" => Format::Png,
            "tif" | "tiff" => Format::Tiff,
            "bmp" => Format::Bmp,
            "webp" => Format::Webp,
            _ => return None,
        })
    }
}

/// Pose l'image sur un fond blanc (les JPEG n'ont pas de transparence).
fn aplatir(img: &DynamicImage) -> DynamicImage {
    if !img.color().has_alpha() {
        return img.clone();
    }
    let mut fond = RgbaImage::from_pixel(img.width(), img.height(), Rgba([255; 4]));
    image::imageops::overlay(&mut fond, &img.to_rgba8(), 0, 0);
    DynamicImage::ImageRgba8(fond)
}

pub fn encoder(img: &DynamicImage, f: Format, qualite: u8) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    match f {
        Format::Jpeg => {
            let rgb = aplatir(img).to_rgb8();
            JpegEncoder::new_with_quality(&mut v, qualite.clamp(1, 100)).write_image(&rgb, rgb.width(), rgb.height(), ExtendedColorType::Rgb8)?;
        }
        Format::Png => {
            let i = if img.color().has_alpha() { DynamicImage::ImageRgba8(img.to_rgba8()) } else { DynamicImage::ImageRgb8(img.to_rgb8()) };
            i.write_with_encoder(PngEncoder::new(&mut v))?;
        }
        Format::Tiff | Format::Bmp | Format::Webp => {
            let i = match f {
                Format::Webp => DynamicImage::ImageRgba8(img.to_rgba8()),
                _ => DynamicImage::ImageRgb8(aplatir(img).to_rgb8()),
            };
            let g = match f { Format::Tiff => image::ImageFormat::Tiff, Format::Bmp => image::ImageFormat::Bmp, _ => image::ImageFormat::WebP };
            i.write_to(&mut Cursor::new(&mut v), g)?;
        }
    }
    Ok(v)
}

/// Meilleure qualité JPEG tenant dans `max` octets. Si même la plus basse ne
/// suffit pas, l'image est réduite progressivement.
fn jpeg_limite(img: &DynamicImage, max: usize) -> Result<Vec<u8>> {
    let mut img = aplatir(img);
    loop {
        let (mut bas, mut haut, mut mieux) = (10u8, 95u8, None);
        while bas <= haut {
            let q = (bas + haut) / 2;
            let v = encoder(&img, Format::Jpeg, q)?;
            if v.len() <= max {
                mieux = Some(v);
                bas = q + 1;
            } else {
                haut = q - 1;
            }
        }
        if let Some(v) = mieux {
            return Ok(v);
        }
        if img.width().min(img.height()) < 32 {
            bail!("la taille demandée est trop petite pour cette image");
        }
        img = img.resize((img.width() * 4 / 5).max(1), (img.height() * 4 / 5).max(1), image::imageops::FilterType::Triangle);
    }
}

/// Convertit des pages (à partir de 1) en images `nom_0001.jpg`...
#[allow(clippy::too_many_arguments)]
pub fn pdf_en_images(octets: Vec<u8>, pages: &[usize], dpi: f32, f: Format, dossier: &Path, nom: &str, suivi: &dyn Fn(usize) -> bool) -> Result<usize> {
    let mut n = 0;
    let mut erreur = None;
    crate::rendu::pages(octets, pages.iter().map(|p| p - 1), |_, _| dpi / 72.0, |i, img| {
        let chemin = dossier.join(format!("{nom}_{:04}.{}", i + 1, f.extension()));
        if let Err(e) = encoder(&DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(img).to_rgb8()), f, 90).and_then(|o| std::fs::write(&chemin, o).with_context(|| chemin.display().to_string())) {
            erreur = Some(e);
            return false;
        }
        n += 1;
        suivi(n)
    })?;
    match erreur {
        Some(e) => Err(e),
        None if n < pages.len() => bail!("opération abandonnée après {n} page(s)"),
        None => Ok(n),
    }
}

/// Extrait des pages dans un seul PDF, `nom [0001-0005].pdf`, ou dans un PDF
/// par page, `nom [00001].pdf`. Rend les fichiers écrits.
pub fn extraire(doc: &Document, pages: &[usize], separees: bool, dossier: &Path, nom: &str, suivi: &dyn Fn(usize) -> bool) -> Result<Vec<PathBuf>> {
    let (Some(a), Some(b)) = (pages.first(), pages.last()) else { bail!("aucune page à extraire") };
    if !separees {
        let chemin = dossier.join(format!("{nom} [{a:04}-{b:04}].pdf"));
        pdf::enregistrer(&mut extraire_pages(doc, pages)?, &chemin)?;
        return Ok(vec![chemin]);
    }
    let mut v = Vec::new();
    for (i, p) in pages.iter().enumerate() {
        if !suivi(i) {
            bail!("opération abandonnée après {i} page(s)");
        }
        let chemin = dossier.join(format!("{nom} [{p:05}].pdf"));
        pdf::enregistrer(&mut extraire_pages(doc, &[*p])?, &chemin)?;
        v.push(chemin);
    }
    Ok(v)
}

#[derive(Clone, PartialEq, Debug)]
pub enum Taille {
    Inchangee,
    Pourcent(f32),
    Pixels { largeur: u32, hauteur: u32, proportions: bool },
}

#[derive(Clone, PartialEq, Debug)]
pub enum Poids {
    Qualite(u8),
    /// Taille maximale du fichier, en kilo-octets.
    Maximum(u32),
}

/// Traitement appliqué à un lot d'images.
#[derive(Clone, Debug)]
pub struct Traitement {
    /// Rotation dans le sens des aiguilles d'une montre, en degrés.
    pub rotation: f32,
    pub miroir_horizontal: bool,
    pub miroir_vertical: bool,
    pub taille: Taille,
    /// Texte, taille de police, couleur et position (colonne et ligne, 0 à 2).
    pub filigrane: Option<(String, f32, Couleur, (u8, u8))>,
    /// `None` : garder le format de chaque image.
    pub format: Option<Format>,
    pub poids: Poids,
    pub prefixe: String,
    pub suffixe: String,
    /// Premier numéro et nombre de chiffres ; `None` : garder le nom d'origine.
    pub numeros: Option<(usize, usize)>,
}

impl Default for Traitement {
    fn default() -> Self {
        Traitement {
            rotation: 0.0,
            miroir_horizontal: false,
            miroir_vertical: false,
            taille: Taille::Inchangee,
            filigrane: None,
            format: None,
            poids: Poids::Qualite(90),
            prefixe: String::new(),
            suffixe: String::new(),
            numeros: None,
        }
    }
}

impl Traitement {
    pub fn appliquer(&self, mut img: DynamicImage) -> DynamicImage {
        let r = self.rotation.rem_euclid(360.0);
        if r != 0.0 {
            img = if r == 90.0 { img.rotate90() } else if r == 180.0 { img.rotate180() } else if r == 270.0 { img.rotate270() } else { DynamicImage::ImageRgba8(tourner(&img.to_rgba8(), r)) };
        }
        if self.miroir_horizontal {
            img = img.fliph();
        }
        if self.miroir_vertical {
            img = img.flipv();
        }
        let filtre = image::imageops::FilterType::Lanczos3;
        match self.taille {
            Taille::Inchangee => {}
            Taille::Pourcent(p) => {
                let k = |v: u32| ((v as f32 * p / 100.0).round() as u32).clamp(1, 30000);
                img = img.resize_exact(k(img.width()), k(img.height()), filtre);
            }
            Taille::Pixels { largeur, hauteur, proportions } => {
                let (l, h) = (largeur.clamp(1, 30000), hauteur.clamp(1, 30000));
                img = if proportions { img.resize(l, h, filtre) } else { img.resize_exact(l, h, filtre) };
            }
        }
        if let Some((texte, taille, couleur, position)) = &self.filigrane {
            let mut i = img.to_rgba8();
            ecrire(&mut i, texte, *taille, *couleur, *position);
            img = DynamicImage::ImageRgba8(i);
        }
        img
    }

    pub fn nom(&self, source: &Path, rang: usize) -> String {
        let f = self.format.or_else(|| Format::depuis(source)).unwrap_or(Format::Jpeg);
        let base = match self.numeros {
            Some((debut, chiffres)) => format!("{:0chiffres$}", debut + rang),
            None => source.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
        };
        format!("{}{base}{}.{}", self.prefixe, self.suffixe, f.extension())
    }

    /// Traite un fichier et rend le chemin écrit.
    pub fn traiter(&self, source: &Path, dossier: &Path, rang: usize) -> Result<PathBuf> {
        let (img, _) = ouvrir_image(&std::fs::read(source)?)?;
        let img = self.appliquer(img);
        let chemin = dossier.join(self.nom(source, rang));
        let f = Format::depuis(&chemin).unwrap_or(Format::Jpeg);
        let octets = match (f, &self.poids) {
            (Format::Jpeg, Poids::Maximum(ko)) => jpeg_limite(&img, *ko as usize * 1024)?,
            (_, Poids::Qualite(q)) => encoder(&img, f, *q)?,
            _ => encoder(&img, f, 90)?,
        };
        std::fs::write(&chemin, octets).with_context(|| format!("écriture de {}", chemin.display()))?;
        Ok(chemin)
    }
}

/// Rotation libre (sens horaire) avec interpolation ; les coins sont transparents.
fn tourner(src: &RgbaImage, degres: f32) -> RgbaImage {
    let (s, c) = degres.to_radians().sin_cos();
    let (l, h) = (src.width() as f32, src.height() as f32);
    let (nl, nh) = ((l * c.abs() + h * s.abs()).ceil().max(1.0), (l * s.abs() + h * c.abs()).ceil().max(1.0));
    let lire = |x: i64, y: i64| -> [f32; 4] {
        if x < 0 || y < 0 || x >= src.width() as i64 || y >= src.height() as i64 {
            return [0.0; 4];
        }
        let p = src.get_pixel(x as u32, y as u32).0;
        let a = p[3] as f32 / 255.0;
        [p[0] as f32 * a, p[1] as f32 * a, p[2] as f32 * a, a]
    };
    RgbaImage::from_fn(nl as u32, nh as u32, |x, y| {
        let (dx, dy) = (x as f32 + 0.5 - nl / 2.0, y as f32 + 0.5 - nh / 2.0);
        let (sx, sy) = (dx * c + dy * s + l / 2.0 - 0.5, -dx * s + dy * c + h / 2.0 - 0.5);
        let (x0, y0) = (sx.floor(), sy.floor());
        let (fx, fy) = (sx - x0, sy - y0);
        let mut t = [0.0f32; 4];
        for (ox, oy, k) in [(0, 0, (1.0 - fx) * (1.0 - fy)), (1, 0, fx * (1.0 - fy)), (0, 1, (1.0 - fx) * fy), (1, 1, fx * fy)] {
            let p = lire(x0 as i64 + ox, y0 as i64 + oy);
            (0..4).for_each(|i| t[i] += p[i] * k);
        }
        let a = t[3].max(1e-6);
        Rgba([(t[0] / a).min(255.0) as u8, (t[1] / a).min(255.0) as u8, (t[2] / a).min(255.0) as u8, (t[3] * 255.0).round() as u8])
    })
}

/// Écrit un texte ombré dans l'image, aux positions 0 à 2 en colonne et ligne.
fn ecrire(img: &mut RgbaImage, texte: &str, taille: f32, couleur: Couleur, (col, lig): (u8, u8)) {
    const BORD: f32 = 6.0;
    let Ok(police) = FontRef::try_from_slice(Police { mono: false, gras: true, italique: false }.donnees()) else { return };
    let f = police.as_scaled(PxScale::from(taille.max(1.0)));
    let large: f32 = texte.chars().map(|c| f.h_advance(f.glyph_id(c))).sum();
    let place = |i: u8, total: f32, objet: f32| match i {
        0 => BORD,
        1 => (total - objet) / 2.0,
        _ => total - objet - BORD,
    };
    let x0 = place(col, img.width() as f32, large);
    let y0 = place(lig, img.height() as f32, f.height()) + f.ascent();
    let mut poser = |d: f32, c: Couleur, opacite: f32| {
        let mut x = x0;
        for ch in texte.chars() {
            let g = f.glyph_id(ch);
            if let Some(o) = police.outline_glyph(g.with_scale_and_position(PxScale::from(taille.max(1.0)), point(x + d, y0 + d))) {
                let b = o.px_bounds();
                o.draw(|px, py, v| {
                    let (px, py) = (px as f32 + b.min.x, py as f32 + b.min.y);
                    if px >= 0.0 && py >= 0.0 && px < img.width() as f32 && py < img.height() as f32 {
                        let p = img.get_pixel_mut(px as u32, py as u32);
                        let k = (v * opacite).clamp(0.0, 1.0);
                        for (i, n) in [c.0, c.1, c.2].into_iter().enumerate() {
                            p.0[i] = (p.0[i] as f32 * (1.0 - k) + n as f32 * k).round() as u8;
                        }
                        p.0[3] = p.0[3].max((k * 255.0) as u8);
                    }
                });
            }
            x += f.h_advance(g);
        }
    };
    poser((taille / 24.0).max(1.0), Couleur::NOIR, 0.6);
    poser(0.0, couleur, 0.85);
}

/// Tailles des pages en points, pour présenter un document.
pub fn tailles(doc: &Document) -> BTreeMap<u32, (f64, f64)> {
    doc.get_pages().into_iter().map(|(n, p)| (n, pdf::Geometrie::de(doc, p).taille_vue())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listes_de_pages() {
        assert_eq!(liste_pages("", 3).unwrap(), [1, 2, 3]);
        assert_eq!(liste_pages("1-3, 5;8-", 9).unwrap(), [1, 2, 3, 5, 8, 9]);
        assert_eq!(liste_pages("3-1", 3).unwrap(), [3, 2, 1]);
        assert!(liste_pages("4", 3).is_err());
        assert!(liste_pages("a", 3).is_err());
        assert!(liste_pages("0", 3).is_err());
    }

    #[test]
    fn traitement_image() {
        let mut i = RgbaImage::from_pixel(200, 100, Rgba([255, 255, 255, 255]));
        i.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
        let img = DynamicImage::ImageRgba8(i);
        let t = Traitement { rotation: 90.0, ..Default::default() };
        let r = t.appliquer(img.clone());
        assert_eq!((r.width(), r.height()), (100, 200));
        assert_eq!(r.to_rgba8().get_pixel(99, 0).0, [255, 0, 0, 255]);
        // La rotation libre tourne dans le même sens.
        let r = tourner(&img.to_rgba8(), 89.999);
        assert!(r.get_pixel(r.width() - 1, 0).0[1] < 200 || r.get_pixel(r.width() - 2, 1).0[1] < 200);
        let t = Traitement { taille: Taille::Pixels { largeur: 50, hauteur: 50, proportions: true }, filigrane: Some(("Été".into(), 20.0, Couleur(255, 0, 0), (2, 2))), ..Default::default() };
        let r = t.appliquer(img.clone());
        assert_eq!((r.width(), r.height()), (50, 25));
        assert!(r.to_rgba8().pixels().any(|p| p.0[0] > 150 && p.0[1] < 100));
        assert!(jpeg_limite(&DynamicImage::ImageRgba8(RgbaImage::from_fn(300, 300, |x, y| Rgba([(x * y) as u8, (x ^ y) as u8, x as u8, 255]))), 9000).unwrap().len() <= 9000);
        assert_eq!(Traitement { numeros: Some((5, 3)), prefixe: "A".into(), format: Some(Format::Png), ..Default::default() }.nom(Path::new("x.jpg"), 2), "A007.png");
    }
}
