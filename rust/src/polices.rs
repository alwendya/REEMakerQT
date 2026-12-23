//! Polices Roboto intégrées, mesure de texte et incorporation dans un PDF
//! (Type0 / CIDFontType2, sous-ensemble des seuls glyphes utilisés).

use anyhow::{anyhow, Result};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use std::sync::LazyLock;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use subsetter::GlyphRemapper;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default, Hash)]
pub struct Police {
    pub mono: bool,
    pub gras: bool,
    pub italique: bool,
}

const DONNEES: [(&str, &[u8]); 8] = [
    ("Roboto-Regular", include_bytes!("../assets/police/Roboto-Regular.ttf")),
    ("Roboto-Bold", include_bytes!("../assets/police/Roboto-Bold.ttf")),
    ("Roboto-Italic", include_bytes!("../assets/police/Roboto-Italic.ttf")),
    ("Roboto-BoldItalic", include_bytes!("../assets/police/Roboto-BoldItalic.ttf")),
    ("RobotoMono-Regular", include_bytes!("../assets/police/RobotoMono-Regular.ttf")),
    ("RobotoMono-Bold", include_bytes!("../assets/police/RobotoMono-Bold.ttf")),
    ("RobotoMono-Italic", include_bytes!("../assets/police/RobotoMono-Italic.ttf")),
    ("RobotoMono-BoldItalic", include_bytes!("../assets/police/RobotoMono-BoldItalic.ttf")),
];

impl Police {
    pub const NORMALE: Police = Police { mono: false, gras: false, italique: false };

    fn index(self) -> usize {
        self.gras as usize + 2 * self.italique as usize + 4 * self.mono as usize
    }
    pub fn nom(self) -> &'static str {
        DONNEES[self.index()].0
    }
    pub fn donnees(self) -> &'static [u8] {
        DONNEES[self.index()].1
    }
    /// Déduit le style à partir du nom d'une police PDF quelconque.
    pub fn depuis_nom(nom: &str) -> Police {
        let n = nom.to_lowercase();
        Police {
            mono: n.contains("mono") || n.contains("courier") || n.contains("consol"),
            gras: n.contains("bold") || n.contains("black") || n.contains("heavy") || n.contains("gras"),
            italique: n.contains("italic") || n.contains("oblique"),
        }
    }
    fn face(self) -> &'static ttf_parser::Face<'static> {
        static FACES: OnceLock<Vec<ttf_parser::Face<'static>>> = OnceLock::new();
        &FACES.get_or_init(|| {
            DONNEES.iter().map(|(_, d)| ttf_parser::Face::parse(d, 0).expect("police intégrée")).collect()
        })[self.index()]
    }
    fn em(self) -> f64 {
        self.face().units_per_em() as f64
    }
    /// Glyphe du caractère, ou de son remplaçant lisible s'il est absent de Roboto.
    fn glyphe(self, c: char) -> u16 {
        let f = self.face();
        let c = match c {
            '\t' | '\u{a0}' | '\u{202f}' | '\u{2009}' => ' ',
            '\u{2011}' => '-',
            c => c,
        };
        f.glyph_index(c).or_else(|| f.glyph_index('?')).map_or(0, |g| g.0)
    }
    fn avance(self, gid: u16) -> f64 {
        self.face().glyph_hor_advance(ttf_parser::GlyphId(gid)).unwrap_or(0) as f64 / self.em()
    }
    pub fn largeur(self, texte: &str, taille: f64) -> f64 {
        texte.chars().filter(|c| !c.is_control() || *c == '\t').map(|c| self.avance(self.glyphe(c))).sum::<f64>() * taille
    }
    pub fn ascendante(self, taille: f64) -> f64 {
        self.face().ascender() as f64 / self.em() * taille
    }
    pub fn interligne(self, taille: f64) -> f64 {
        let f = self.face();
        (f.ascender() as f64 - f.descender() as f64 + f.line_gap() as f64) / self.em() * taille
    }
}

struct Utilisee {
    id: ObjectId,
    glyphes: GlyphRemapper,
    unicode: BTreeMap<u16, char>,
}

/// Nom de ressource unique : un PDF modèle peut avoir été produit par REEMaker
/// et contenir déjà des ressources aux noms semblables.
pub fn nom_ressource(prefixe: &str, objet: u32) -> String {
    static LANCEMENT: LazyLock<u128> = LazyLock::new(|| std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_millis()));
    format!("{prefixe}{objet}x{:x}", *LANCEMENT)
}

/// Polices utilisées dans un document. Les objets sont réservés à la première
/// utilisation puis écrits par [`JeuPolices::terminer`].
#[derive(Default)]
pub struct JeuPolices {
    polices: BTreeMap<Police, Utilisee>,
}

impl JeuPolices {
    pub fn nouveau() -> Self {
        Self::default()
    }

    /// Nom de ressource PDF d'une police déjà utilisée.
    pub fn ressource(&self, p: Police) -> String {
        nom_ressource("RMk", self.polices.get(&p).map_or(0, |u| u.id.0))
    }

    pub fn encoder(&mut self, doc: &mut Document, p: Police, texte: &str) -> Vec<u8> {
        let u = self.polices.entry(p).or_insert_with(|| Utilisee {
            id: doc.new_object_id(),
            glyphes: GlyphRemapper::new(),
            unicode: BTreeMap::new(),
        });
        let mut sortie = Vec::with_capacity(texte.len() * 2);
        for c in texte.chars().filter(|c| !c.is_control() || *c == '\t') {
            let g = u.glyphes.remap(p.glyphe(c));
            u.unicode.entry(g).or_insert(if c == '\t' { ' ' } else { c });
            sortie.extend_from_slice(&g.to_be_bytes());
        }
        sortie
    }

    pub fn id(&self, p: Police) -> Option<ObjectId> {
        self.polices.get(&p).map(|u| u.id)
    }

    pub fn terminer(self, doc: &mut Document) -> Result<()> {
        for (p, u) in self.polices {
            let donnees = subsetter::subset(p.donnees(), 0, &u.glyphes).map_err(|e| anyhow!("police {} : {e:?}", p.nom()))?;
            let taille = donnees.len() as i64;
            let mut flux = Stream::new(dictionary! { "Length1" => taille }, donnees);
            let _ = flux.compress();
            let fichier = doc.add_object(flux);
            let f = p.face();
            let k = 1000.0 / p.em();
            let bb = f.global_bounding_box();
            let nom = format!("REEMKR+{}", p.nom());
            let desc = doc.add_object(dictionary! {
                "Type" => "FontDescriptor",
                "FontName" => Object::Name(nom.clone().into_bytes()),
                "Flags" => 4 + (p.mono as i64) + 64 * (p.italique as i64),
                "FontBBox" => vec![
                    ((bb.x_min as f64 * k) as i64).into(), ((bb.y_min as f64 * k) as i64).into(),
                    ((bb.x_max as f64 * k) as i64).into(), ((bb.y_max as f64 * k) as i64).into(),
                ],
                "ItalicAngle" => if p.italique { -12 } else { 0 },
                "Ascent" => (f.ascender() as f64 * k) as i64,
                "Descent" => (f.descender() as f64 * k) as i64,
                "CapHeight" => 711,
                "StemV" => if p.gras { 140 } else { 80 },
                "FontFile2" => fichier,
            });
            let largeurs: Vec<Object> =
                u.glyphes.remapped_gids().map(|g| Object::Real(p.avance(g) * 1000.0)).collect();
            let cid = doc.add_object(dictionary! {
                "Type" => "Font",
                "Subtype" => "CIDFontType2",
                "BaseFont" => Object::Name(nom.clone().into_bytes()),
                "CIDSystemInfo" => dictionary! {
                    "Registry" => Object::string_literal("Adobe"),
                    "Ordering" => Object::string_literal("Identity"),
                    "Supplement" => 0,
                },
                "FontDescriptor" => desc,
                "CIDToGIDMap" => "Identity",
                "DW" => 0,
                "W" => vec![0.into(), Object::Array(largeurs)],
            });
            let mut cmap = String::from(
                "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
            );
            let paires: Vec<_> = u.unicode.iter().collect();
            for bloc in paires.chunks(100) {
                cmap += &format!("{} beginbfchar\n", bloc.len());
                for (g, c) in bloc {
                    let mut b = [0u16; 2];
                    let hexa: String = c.encode_utf16(&mut b).iter().map(|x| format!("{x:04X}")).collect();
                    cmap += &format!("<{g:04X}> <{hexa}>\n");
                }
                cmap += "endbfchar\n";
            }
            cmap += "endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n";
            let tu = doc.add_object(Stream::new(Dictionary::new(), cmap.into_bytes()));
            doc.set_object(
                u.id,
                dictionary! {
                    "Type" => "Font",
                    "Subtype" => "Type0",
                    "BaseFont" => Object::Name(nom.into_bytes()),
                    "Encoding" => "Identity-H",
                    "DescendantFonts" => vec![cid.into()],
                    "ToUnicode" => tu,
                },
            );
        }
        Ok(())
    }
}
