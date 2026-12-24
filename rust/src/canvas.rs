//! Petit peintre PDF : produit un flux de contenu et ses ressources.

use crate::polices::{JeuPolices, Police};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Couleur(pub u8, pub u8, pub u8);

impl Couleur {
    pub const NOIR: Couleur = Couleur(0, 0, 0);
    pub const BLANC: Couleur = Couleur(255, 255, 255);

    pub fn depuis_hexa(t: &str) -> Option<Couleur> {
        let t = t.trim().trim_start_matches('#');
        if t.len() != 6 || !t.is_ascii() {
            return None;
        }
        let v = u32::from_str_radix(t, 16).ok()?;
        Some(Couleur((v >> 16) as u8, (v >> 8) as u8, v as u8))
    }
    pub fn hexa(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.0, self.1, self.2)
    }
    fn composantes(self) -> [f64; 3] {
        [self.0 as f64 / 255.0, self.1 as f64 / 255.0, self.2 as f64 / 255.0]
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub l: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, l: f64, h: f64) -> Self {
        Rect { x, y, l, h }
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum AlignH {
    #[default]
    Gauche,
    Milieu,
    Droite,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum AlignV {
    Haut,
    #[default]
    Centre,
    Bas,
}

/// Nombre au format PDF : quatre décimales au plus, sans zéros inutiles.
pub fn nb(v: f64) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" { "0".into() } else { s.into() }
}

fn hexa(octets: &[u8]) -> String {
    octets.iter().fold(String::with_capacity(octets.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02X}");
        s
    })
}

#[derive(Default)]
pub struct Canvas {
    pub contenu: String,
    polices: BTreeSet<Police>,
    images: BTreeMap<String, ObjectId>,
}

impl Canvas {
    pub fn trait_(&mut self, c: Couleur, epaisseur: f64) {
        let [r, v, b] = c.composantes();
        let _ = writeln!(self.contenu, "{} {} {} RG {} w", nb(r), nb(v), nb(b), nb(epaisseur));
    }
    pub fn fond(&mut self, c: Couleur) {
        let [r, v, b] = c.composantes();
        let _ = writeln!(self.contenu, "{} {} {} rg", nb(r), nb(v), nb(b));
    }
    pub fn ligne(&mut self, x1: f64, y1: f64, x2: f64, y2: f64) {
        let _ = writeln!(self.contenu, "{} {} m {} {} l S", nb(x1), nb(y1), nb(x2), nb(y2));
    }
    /// `mode` : opérateur de peinture PDF (`S`, `f` ou `B`).
    pub fn rectangle(&mut self, r: Rect, mode: &str) {
        let _ = writeln!(self.contenu, "{} {} {} {} re {mode}", nb(r.x), nb(r.y), nb(r.l), nb(r.h));
    }
    pub fn croix(&mut self, r: Rect) {
        self.ligne(r.x, r.y + r.h, r.x + r.l, r.y);
        self.ligne(r.x, r.y, r.x + r.l, r.y + r.h);
    }

    /// Texte sur une ligne, matrice de texte complète (sans la taille).
    pub fn texte_matrice(&mut self, doc: &mut Document, jeu: &mut JeuPolices, p: Police, taille: f64, m: [f64; 6], t: &str) {
        if t.is_empty() {
            return;
        }
        let code = jeu.encoder(doc, p, t);
        self.polices.insert(p);
        let m: Vec<String> = m.iter().map(|v| nb(*v)).collect();
        let _ = writeln!(
            self.contenu,
            "BT /{} {} Tf {} Tm <{}> Tj ET",
            jeu.ressource(p),
            nb(taille),
            m.join(" "),
            hexa(&code)
        );
    }

    pub fn texte(&mut self, doc: &mut Document, jeu: &mut JeuPolices, p: Police, taille: f64, x: f64, y: f64, t: &str) {
        self.texte_matrice(doc, jeu, p, taille, [1.0, 0.0, 0.0, 1.0, x, y], t);
    }

    /// Texte sur une ligne, aligné et réduit si nécessaire pour tenir en largeur.
    #[allow(clippy::too_many_arguments)]
    pub fn texte_ajuste(&mut self, doc: &mut Document, jeu: &mut JeuPolices, p: Police, taille: f64, x: f64, y: f64, l: f64, a: AlignH, t: &str) {
        let brut = p.largeur(t, taille);
        let taille = if brut > l && brut > 0.0 { taille * l / brut } else { taille };
        let reste = l - p.largeur(t, taille);
        let dx = match a {
            AlignH::Gauche => 0.0,
            AlignH::Milieu => reste / 2.0,
            AlignH::Droite => reste,
        };
        self.texte(doc, jeu, p, taille, x + dx, y, t);
    }

    /// Lignes de texte alignées dans un rectangle.
    #[allow(clippy::too_many_arguments)]
    pub fn bloc_texte(&mut self, doc: &mut Document, jeu: &mut JeuPolices, p: Police, taille: f64, r: Rect, ah: AlignH, av: AlignV, lignes: &[String]) {
        let inter = p.interligne(taille);
        let hauteur = inter * lignes.len() as f64;
        let haut = match av {
            AlignV::Haut => r.y + r.h,
            AlignV::Centre => r.y + (r.h + hauteur) / 2.0,
            AlignV::Bas => r.y + hauteur,
        };
        for (i, ligne) in lignes.iter().enumerate() {
            let reste = r.l - p.largeur(ligne, taille);
            let dx = match ah {
                AlignH::Gauche => 0.0,
                AlignH::Milieu => reste / 2.0,
                AlignH::Droite => reste,
            };
            self.texte(doc, jeu, p, taille, r.x + dx, haut - p.ascendante(taille) - inter * i as f64, ligne);
        }
    }

    pub fn image(&mut self, id: ObjectId, r: Rect) {
        let nom = crate::polices::nom_ressource("RMi", id.0);
        let _ = writeln!(self.contenu, "q {} 0 0 {} {} {} cm /{nom} Do Q", nb(r.l), nb(r.h), nb(r.x), nb(r.y));
        self.images.insert(nom, id);
    }

    /// Ajoute les ressources utilisées à un dictionnaire `/Resources`.
    pub fn completer_ressources(&self, res: &mut Dictionary, jeu: &JeuPolices) {
        let mut ajoute = |cle: &str, entrees: Vec<(String, ObjectId)>| {
            if entrees.is_empty() {
                return;
            }
            if !matches!(res.get(cle.as_bytes()), Ok(Object::Dictionary(_))) {
                res.set(cle, Dictionary::new());
            }
            if let Ok(Object::Dictionary(d)) = res.get_mut(cle.as_bytes()) {
                for (n, id) in entrees {
                    d.set(n, id);
                }
            }
        };
        ajoute("Font", self.polices.iter().filter_map(|p| Some((jeu.ressource(*p), jeu.id(*p)?))).collect());
        ajoute("XObject", self.images.iter().map(|(n, i)| (n.clone(), *i)).collect());
    }

    pub fn ressources(&self, jeu: &JeuPolices) -> Dictionary {
        let mut d = Dictionary::new();
        self.completer_ressources(&mut d, jeu);
        d
    }

    /// Ajoute un autre dessin à la suite.
    pub fn ajouter(&mut self, autre: Canvas) {
        self.contenu.push_str(&autre.contenu);
        self.polices.extend(autre.polices);
        self.images.extend(autre.images);
    }

    /// Transforme le dessin en XObject de formulaire.
    pub fn en_formulaire(self, doc: &mut Document, jeu: &JeuPolices, l: f64, h: f64, matrice: [f64; 6]) -> ObjectId {
        self.en_apparence(doc, jeu, Rect::new(0.0, 0.0, l, h), matrice)
    }

    /// Comme [`Self::en_formulaire`], avec un cadre quelconque.
    pub fn en_apparence(self, doc: &mut Document, jeu: &JeuPolices, cadre: Rect, matrice: [f64; 6]) -> ObjectId {
        let res = self.ressources(jeu);
        let mut flux = Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Form",
                "BBox" => crate::pdf::objet_rect(cadre),
                "Matrix" => matrice.iter().map(|v| Object::Real(*v)).collect::<Vec<_>>(),
                "Resources" => res,
            },
            self.contenu.into_bytes(),
        );
        let _ = flux.compress();
        doc.add_object(flux)
    }
}

/// Coupe un texte en lignes tenant dans `l`, au mot puis au caractère.
pub fn couper(p: Police, taille: f64, texte: &str, l: f64) -> Vec<String> {
    let mut lignes = Vec::new();
    for para in texte.replace("\r\n", "\n").split('\n') {
        let mut cour = String::new();
        for mot in para.split(' ') {
            let essai = if cour.is_empty() { mot.to_string() } else { format!("{cour} {mot}") };
            if p.largeur(&essai, taille) <= l + 0.01 {
                cour = essai;
                continue;
            }
            if !cour.is_empty() {
                lignes.push(std::mem::take(&mut cour));
            }
            for c in mot.chars() {
                cour.push(c);
                if p.largeur(&cour, taille) > l + 0.01 && cour.chars().count() > 1 {
                    cour.pop();
                    lignes.push(std::mem::take(&mut cour));
                    cour.push(c);
                }
            }
        }
        lignes.push(cour);
    }
    lignes
}

/// Plus grande taille (au plus `max`) faisant tenir le texte dans la zone, et
/// les lignes obtenues. Sur plusieurs lignes, le texte est coupé au mot.
pub fn ajuster(p: Police, texte: &str, l: f64, h: f64, max: f64, multiligne: bool) -> (f64, Vec<String>) {
    let l = l.max(0.1);
    if !multiligne {
        let ligne = texte.replace("\r\n", " ").replace('\n', " ");
        let large = p.largeur(&ligne, 1.0);
        let mut t = max.min(h / p.interligne(1.0));
        if large > 0.0 {
            t = t.min(l / large);
        }
        return (t.max(0.1), vec![ligne]);
    }
    let mut t = max;
    loop {
        let lignes = couper(p, t, texte, l);
        if t <= 1.0 || p.interligne(t) * lignes.len() as f64 <= h + 0.01 {
            return (t, lignes);
        }
        t -= 0.1;
    }
}

/// Incorpore une image (PNG, JPEG, BMP, TIFF, WEBP). Les JPEG RVB ou gris sont
/// repris tels quels, sans recompression.
pub fn ajouter_image(doc: &mut Document, donnees: &[u8]) -> anyhow::Result<(ObjectId, u32, u32)> {
    use image::GenericImageView;
    let format = image::guess_format(donnees)?;
    let img = image::load_from_memory_with_format(donnees, format)?;
    let (l, h) = img.dimensions();
    let base = |espace: &str| {
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => l as i64, "Height" => h as i64,
            "ColorSpace" => Object::Name(espace.as_bytes().to_vec()), "BitsPerComponent" => 8,
        }
    };
    if format == image::ImageFormat::Jpeg && matches!(composantes_jpeg(donnees), Some(1 | 3)) {
        let espace = if composantes_jpeg(donnees) == Some(1) { "DeviceGray" } else { "DeviceRGB" };
        let mut d = base(espace);
        d.set("Filter", "DCTDecode");
        let id = doc.add_object(Stream::new(d, donnees.to_vec()).with_compression(false));
        return Ok((id, l, h));
    }
    let rgba = img.to_rgba8();
    let mut rgb = Vec::with_capacity((l * h * 3) as usize);
    let mut alpha = Vec::with_capacity((l * h) as usize);
    for px in rgba.pixels() {
        rgb.extend_from_slice(&px.0[..3]);
        alpha.push(px.0[3]);
    }
    let mut d = base("DeviceRGB");
    if alpha.iter().any(|a| *a != 255) {
        let mut m = Stream::new(base("DeviceGray"), alpha);
        let _ = m.compress();
        d.set("SMask", doc.add_object(m));
    }
    let mut s = Stream::new(d, rgb);
    let _ = s.compress();
    Ok((doc.add_object(s), l, h))
}

/// Nombre de composantes déclarées dans l'en-tête SOF d'un JPEG.
fn composantes_jpeg(d: &[u8]) -> Option<u8> {
    let mut i = 2;
    while i + 9 < d.len() {
        if d[i] != 0xFF {
            i += 1;
            continue;
        }
        let m = d[i + 1];
        match m {
            0xFF => i += 1,
            0xC0..=0xCF if !matches!(m, 0xC4 | 0xC8 | 0xCC) => return Some(d[i + 9]),
            0x01 | 0xD0..=0xD9 => i += 2,
            _ => i += 2 + u16::from_be_bytes([d[i + 2], d[i + 3]]) as usize,
        }
    }
    None
}
