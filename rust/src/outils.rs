//! Outils : fusion, réparation, découpage, allègement, conversion en images et
//! traitement d'images par lot. Le gros du travail est fait par les modules
//! repris de PDF Toolkit.

use crate::canvas::Couleur;
use crate::ouverture;
use crate::pdf::{self, attribut};
use crate::polices::Police;
use ab_glyph::{point, Font, FontRef, PxScale, ScaleFont};
use anyhow::{anyhow, bail, Context, Result};
use image::codecs::{jpeg::JpegEncoder, png::PngEncoder};
use image::{DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder, ImageReader, Rgba, RgbaImage};
use lopdf::{Dictionary, Document, Object, ObjectId};
use pdf_images::{Control, ExportOptions, OptimizeSettings, Optimizer, PageRenderer};
use pdftk_core::{ranges, ImageLayout, OpenOptions, Options, OutputPart, PageRef, Source, SplitMode};
use std::collections::{BTreeMap, HashSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};

pub const EXTENSIONS_IMAGE: [&str; 8] = ["jpg", "jpeg", "png", "bmp", "gif", "tif", "tiff", "webp"];

pub fn est_image(p: &Path) -> bool {
    p.extension().is_some_and(|e| EXTENSIONS_IMAGE.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

/// Lit une liste de pages comme `1-3, 5, 8-fin` ou `paires` ; vide : toutes. Les
/// pages sont rendues à partir de 1, dans l'ordre demandé.
pub fn liste_pages(t: &str, nb: usize) -> Result<Vec<usize>> {
    let t: Vec<&str> = t.split([',', ';']).map(str::trim).filter(|p| !p.is_empty()).collect();
    if t.is_empty() {
        return Ok((1..=nb).collect());
    }
    Ok(ranges::parse(&t.join(","), nb as u32)?.into_iter().map(|p| p as usize + 1).collect())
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
    /// Place les images sur des pages A4 ; sinon la page prend leur taille.
    pub adapter_a4: bool,
    /// Recompresse les images du document obtenu.
    pub alleger: bool,
}

/// Ouvre un PDF pour en reprendre des pages, réparé au besoin.
fn source(nom: &str, octets: Vec<u8>, image_layout: ImageLayout) -> Result<Source> {
    let mut remarque = None;
    let pdf_ = octets[..octets.len().min(1024)].windows(5).any(|w| w == b"%PDF-");
    let octets = if pdf_ || !est_image(Path::new(nom)) {
        let o = ouverture::ouvrir(octets, true)?;
        remarque = o.remarque;
        o.octets
    } else {
        octets
    };
    let mut s = Source::from_bytes(nom.into(), octets, &OpenOptions { password: None, image_layout })?;
    if let Some(r) = remarque {
        s.warnings = vec![r];
    }
    Ok(s)
}

fn ajouter_remarques(tous: &mut Vec<String>, nouvelles: impl IntoIterator<Item = String>) {
    for r in nouvelles {
        if !tous.contains(&r) {
            tous.push(r);
        }
    }
}

/// Réunit des PDF et des images dans `sortie`, en gardant liens, signets et
/// formulaires. Rend ce qui n'a pas pu être conservé.
pub fn fusionner(entrees: &[EntreeFusion], o: &OptionsFusion, sortie: &Path, suivi: &dyn Fn(usize) -> bool) -> Result<Vec<String>> {
    if entrees.is_empty() {
        bail!("ajoutez au moins un document");
    }
    let image_layout = if o.adapter_a4 { ImageLayout::A4 } else { ImageLayout::Native };
    let (mut sources, mut pages, mut remarques) = (Vec::new(), Vec::new(), Vec::new());
    for (i, e) in entrees.iter().enumerate() {
        if !suivi(i) {
            bail!("opération abandonnée");
        }
        let nom = e.chemin.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let s = std::fs::read(&e.chemin).map_err(Into::into).and_then(|v| source(&nom, v, image_layout)).with_context(|| nom.clone())?;
        let l = liste_pages(&e.pages, s.page_count() as usize).with_context(|| nom.clone())?;
        pages.extend(l.iter().map(|p| PageRef::new(i, *p as u32 - 1)));
        ajouter_remarques(&mut remarques, s.warnings.iter().map(|r| format!("{nom} : {r}")));
        sources.push(s);
    }
    let mut r = pdftk_core::assemble(&sources.iter().collect::<Vec<_>>(), &pages, &Options::default())?;
    ajouter_remarques(&mut remarques, r.warnings);
    if !suivi(entrees.len()) {
        bail!("opération abandonnée");
    }
    if o.alleger {
        preparer_allegement(pdf::octets(&mut r.doc)?, true)?.write(&OptimizeSettings::balanced(), sortie, &Control::default())?;
    } else {
        pdftk_core::save_atomic(&mut r.doc, sortie)?;
    }
    Ok(remarques)
}

/// Pourquoi l'allègement d'un document demande un accord.
pub fn accord_requis(e: &anyhow::Error) -> Option<&'static str> {
    match e.downcast_ref::<pdf_images::Error>()? {
        pdf_images::Error::WouldBreakSignature => Some("Ce document porte une signature électronique, que l'allègement rendra invalide dans la copie."),
        pdf_images::Error::WouldRemoveProtection => Some("Ce document est protégé. La copie allégée ne le sera plus."),
        _ => None,
    }
}

/// Ouvre un PDF pour l'alléger, réparé au besoin. `accord` : continuer même si
/// la copie perd sa signature ou sa protection.
pub fn preparer_allegement(octets: Vec<u8>, accord: bool) -> Result<Optimizer> {
    let octets = ouverture::ouvrir(octets, true)?.octets;
    Ok(Optimizer::from_bytes(octets, &pdf_images::OpenOptions { password: None, allow_unprotected: accord, allow_signed: accord, allow_damaged: true })?)
}

/// Ouvre une image et la redresse selon son orientation EXIF.
pub fn ouvrir_image(octets: &[u8]) -> Result<DynamicImage> {
    let mut lecteur = ImageReader::new(Cursor::new(octets)).with_guessed_format()?;
    lecteur.no_limits();
    let mut dec = lecteur.into_decoder().map_err(|e| anyhow!("image illisible : {e}"))?;
    let sens = dec.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(dec).map_err(|e| anyhow!("image illisible : {e}"))?;
    img.apply_orientation(sens);
    Ok(img)
}

/// Répare un PDF, polices comprises, vers un nouveau fichier. Rend le bilan.
pub fn reparer(source: &Path, sortie: &Path) -> Result<String> {
    Ok(ouverture::bilan(&pdf_repair::repair_file(source, sortie, true)?))
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Format {
    Jpeg,
    Png,
    Tiff,
    Bmp,
    Gif,
    Webp,
}

impl Format {
    pub const TOUS: [Format; 6] = [Format::Jpeg, Format::Png, Format::Tiff, Format::Bmp, Format::Gif, Format::Webp];
    pub fn extension(self) -> &'static str {
        match self {
            Format::Jpeg => "jpg",
            Format::Png => "png",
            Format::Tiff => "tif",
            Format::Bmp => "bmp",
            Format::Gif => "gif",
            Format::Webp => "webp",
        }
    }
    pub fn libelle(self) -> &'static str {
        match self {
            Format::Jpeg => "JPEG",
            Format::Png => "PNG",
            Format::Tiff => "TIFF",
            Format::Bmp => "BMP",
            Format::Gif => "GIF",
            Format::Webp => "WebP",
        }
    }
    pub fn depuis(p: &Path) -> Option<Format> {
        Some(match p.extension()?.to_string_lossy().to_lowercase().as_str() {
            "jpg" | "jpeg" => Format::Jpeg,
            "png" => Format::Png,
            "tif" | "tiff" => Format::Tiff,
            "bmp" => Format::Bmp,
            "gif" => Format::Gif,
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
        Format::Tiff | Format::Bmp | Format::Gif | Format::Webp => {
            let i = match f {
                Format::Webp | Format::Gif => DynamicImage::ImageRgba8(img.to_rgba8()),
                _ => DynamicImage::ImageRgb8(aplatir(img).to_rgb8()),
            };
            let g = match f { Format::Tiff => image::ImageFormat::Tiff, Format::Bmp => image::ImageFormat::Bmp, Format::Gif => image::ImageFormat::Gif, _ => image::ImageFormat::WebP };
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
    let octets = ouverture::ouvrir(octets, true)?.octets;
    let rendu = PageRenderer::from_bytes(octets, None)?;
    let format = if f == Format::Jpeg { pdf_images::ImageFormat::Jpeg { quality: 90 } } else { pdf_images::ImageFormat::Png { transparent: false } };
    let o = ExportOptions { dpi, format, annotations: true };
    for (n, p) in pages.iter().enumerate() {
        if !suivi(n) {
            bail!("opération abandonnée après {n} page(s)");
        }
        let mut image = rendu.render(*p, &o)?;
        if !matches!(f, Format::Jpeg | Format::Png) {
            image = encoder(&image::load_from_memory(&image)?, f, 90)?;
        }
        let chemin = dossier.join(format!("{nom}_{p:04}.{}", f.extension()));
        std::fs::write(&chemin, image).with_context(|| chemin.display().to_string())?;
    }
    Ok(pages.len())
}

/// Façon de découper un PDF. Les pages sont numérotées à partir de 1.
#[derive(Clone, PartialEq, Debug)]
pub enum Decoupe {
    /// Un seul PDF avec ces pages.
    Extrait(Vec<usize>),
    /// Un PDF pour chacune de ces pages.
    ParPage(Vec<usize>),
    /// Un PDF toutes les N pages.
    Tous(u32),
    /// Coupe après ces pages.
    Apres(Vec<usize>),
    /// Un PDF par groupe : `1-3; 4,6; 7-fin`.
    Groupes(String),
}

/// Fichiers que produira un découpage d'un document de `nb` pages.
pub fn prevoir_decoupe(d: &Decoupe, nb: usize, nom: &str) -> Result<Vec<OutputPart>> {
    let indices = |l: &[usize]| l.iter().map(|p| *p as u32 - 1).collect::<Vec<u32>>();
    let mode = match d {
        Decoupe::Extrait(l) => {
            let (Some(a), Some(b)) = (l.first(), l.last()) else { bail!("aucune page à extraire") };
            return Ok(vec![OutputPart { file_name: format!("{nom} [{a:04}-{b:04}].pdf"), pages: indices(l) }]);
        }
        Decoupe::ParPage(l) => return Ok(l.iter().map(|p| OutputPart { file_name: format!("{nom} [{p:05}].pdf"), pages: indices(&[*p]) }).collect()),
        Decoupe::Tous(n) => SplitMode::Every(*n),
        Decoupe::Apres(l) => SplitMode::CutAfter(indices(l)),
        Decoupe::Groupes(t) => SplitMode::Ranges(t.split(';').map(str::trim).filter(|g| !g.is_empty()).collect::<Vec<_>>().join(";")),
    };
    pdftk_core::plan_split(nb as u32, &mode, nom)
}

/// Écrit les fichiers prévus. Rend leurs chemins et les remarques.
pub fn decouper(octets: Vec<u8>, parties: &[OutputPart], dossier: &Path, suivi: &dyn Fn(usize) -> bool) -> Result<(Vec<PathBuf>, Vec<String>)> {
    let s = source("document.pdf", octets, ImageLayout::A4)?;
    let (mut fichiers, mut remarques) = (Vec::new(), s.warnings.clone());
    for (i, p) in parties.iter().enumerate() {
        if !suivi(i) {
            bail!("opération abandonnée après {i} fichier(s)");
        }
        let (f, r) = pdftk_core::split_to_dir(&s, std::slice::from_ref(p), dossier, true, |_, _| {})?;
        fichiers.extend(f);
        ajouter_remarques(&mut remarques, r);
    }
    Ok((fichiers, remarques))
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
    /// Garde la date, l'appareil et la position des photos.
    pub garder_exif: bool,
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
            garder_exif: true,
        }
    }
}

impl Traitement {
    /// Vrai si l'image est retouchée, et pas seulement convertie ou redimensionnée.
    /// Une retouche ne garde ni les données EXIF, ni le profil de couleurs, ni les
    /// pages suivantes d'un TIFF.
    pub fn retouche(&self) -> bool {
        let poids = matches!(self.poids, Poids::Maximum(_)) && matches!(self.format, None | Some(Format::Jpeg));
        poids || self.rotation.rem_euclid(360.0) != 0.0 || self.miroir_horizontal || self.miroir_vertical || self.filigrane.is_some()
    }

    /// Les mêmes réglages pour le module de conversion par lot, sans les retouches.
    pub fn reglages_lot(&self, dossier: &Path) -> batch_images::Settings {
        use batch_images::{Counter, Destination, ExactMode, Existing, NameRule, OutputFormat, Resize, Settings};
        let litteral = |t: &str| t.replace('{', "{{").replace('}', "}}");
        let (debut, chiffres) = self.numeros.unwrap_or((1, 3));
        let nommer = self.numeros.is_some() || !self.prefixe.is_empty();
        Settings {
            resize: match self.taille {
                Taille::Inchangee => Resize::None,
                Taille::Pourcent(p) => Resize::Percent(p),
                Taille::Pixels { largeur, hauteur, proportions: true } => Resize::Fit { width: Some(largeur), height: Some(hauteur) },
                Taille::Pixels { largeur, hauteur, proportions: false } => Resize::Exact { width: largeur, height: hauteur, mode: ExactMode::Stretch },
            },
            allow_upscale: true,
            format: match self.format {
                None => OutputFormat::Keep,
                Some(Format::Jpeg) => OutputFormat::Jpeg,
                Some(Format::Png) => OutputFormat::Png,
                Some(Format::Tiff) => OutputFormat::Tiff,
                Some(Format::Bmp) => OutputFormat::Bmp,
                Some(Format::Gif) => OutputFormat::Gif,
                Some(Format::Webp) => OutputFormat::Webp,
            },
            quality: if let Poids::Qualite(q) = self.poids { q } else { 90 },
            keep_metadata: self.garder_exif,
            rename: nommer.then(|| NameRule {
                template: litteral(&self.prefixe) + if self.numeros.is_some() { "{num}" } else { "{nom}" },
                counter: Counter { start: debut as i64, step: 1, digits: chiffres as u8, per_folder: false },
            }),
            suffix: self.suffixe.clone(),
            existing: Existing::Overwrite,
            ..Settings::new(Destination::Folder(dossier.into()))
        }
    }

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
        let img = ouvrir_image(&std::fs::read(source)?)?;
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

/// Retire d'un nom de fichier les caractères refusés par Windows.
pub fn nom_valide(t: &str) -> String {
    t.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '-' } else { c }).collect::<String>().trim().trim_end_matches('.').to_string()
}
