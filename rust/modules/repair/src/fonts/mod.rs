//! Polices : repère celles qui affichent des carrés, les répare ou les remplace.
//!
//! Une police n'est touchée que si un caractère réellement affiché n'a pas de dessin utilisable.
//! Le dessin d'origine est gardé chaque fois qu'il existe ; sinon il vient d'une police installée,
//! à condition que le texte soit connu avec certitude. Rien n'est deviné.
mod build;
mod cmap;
mod content;
mod program;
mod system;

use crate::object::{Dict, Object};
use crate::pages::Leaf;
use crate::repair::Doc;
use crate::report::Severity;
use crate::scan::Indirect;
use build::NewFont;
use cmap::{meaningful, CMap};
use content::{is_stream, stream, sub, Usage};
use program::{Outline, Program};
use skrifa::raw::ps::agl;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use system::{key, strip_tag, Style, System};

const MAC: &str = "ÄÅÇÉÑÖÜáàâäãåçéèêëíìîïñóòôöõúùûü†°¢£§•¶ß®©™´¨≠ÆØ∞±≤≥¥µ∂∑∏π∫ªºΩæø¿¡¬√ƒ≈∆«»…\u{a0}ÀÃÕŒœ–—“”‘’÷◊ÿŸ⁄€‹›ﬁﬂ‡·‚„‰ÂÊÁËÈÍÎÏÌÓÔ\u{f8ff}ÒÚÛÙıˆ˜¯˘˙˚¸˝˛ˇ";
const STANDARD: &str = "\0¡¢£⁄¥ƒ§¤'“«‹›ﬁﬂ\0–†‡·\0¶•‚„”»…‰\0¿\0`´ˆ˜¯˘˙¨\0˚¸\0˝˛ˇ—\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0Æ\0ª\0\0\0\0ŁØŒº\0\0\0\0\0æ\0\0\0ı\0\0łøœß\0\0\0\0";
const WIN: &str = "€\0‚ƒ„…†‡ˆ‰Š‹Œ\0Ž\0\0‘’“”•–—˜™š›œ\0žŸ";
/// Polices de symboles présentes sur tout Windows ou intégrées aux lecteurs.
/// Ordre des 258 premiers glyphes des polices TrueType classiques (Arial, Times New Roman...).
const ORDER: &str = "\0\0\0 !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~ÄÅÇÉÑÖÜáàâäãåçéèêëíìîïñóòôöõúùûü†°¢£§•¶ß®©™´¨≠ÆØ∞±≤≥¥µ∂∑∏π∫ªºΩæø¿¡¬√ƒ≈∆«»…\u{a0}ÀÃÕŒœ–—“”‘’÷◊ÿŸ⁄¤‹›ﬁﬂ‡·‚„‰ÂÊÁËÈÍÎÏÌÓÔÒÚÛÙıˆ˜¯˘˙˚¸˝˛ˇŁłŠšŽž¦ÐðÝýÞþ−×¹²³½¼¾₣ĞğİŞşĆćČčđ";
/// Familles que tout lecteur sait afficher sans incorporation.
const STANDARD_FONTS: &[&str] = &["helvetica", "times", "timesroman", "timesnewroman", "courier", "couriernew", "arial"];
const SYMBOLS: &[&str] = &["symbol", "zapfdingbats", "wingdings", "wingdings2", "wingdings3", "webdings", "marlett"];

pub struct Outcome {
    pub severity: Severity,
    pub message: String,
    /// Police encore défectueuse, avec le texte à afficher pour ses pages.
    pub unresolved: Option<(u32, String)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Base {
    BuiltIn,
    Standard,
    Win,
    Mac,
}

fn base_char(b: Base, code: u8) -> Option<char> {
    let high = |t: &str, from: u8| t.chars().nth((code - from) as usize).filter(|c| *c != '\0');
    match b {
        Base::BuiltIn => None,
        Base::Standard if code == b'\'' => Some('’'),
        Base::Standard if code == b'`' => Some('‘'),
        Base::Standard if code >= 0xa0 => high(STANDARD, 0xa0),
        Base::Standard if code >= 0x80 => None,
        Base::Win if (0x80..0xa0).contains(&code) => high(WIN, 0x80),
        Base::Mac if code >= 0x80 => high(MAC, 0x80),
        _ if code < 0x20 || code == 0x7f => None,
        _ => Some(code as char),
    }
}

fn number(o: &Object) -> f32 {
    crate::repair::number(o) as f32
}

struct Font<'a> {
    num: u32,
    dict: Dict,
    /// Dictionnaire qui porte le descripteur : la police, ou sa descendante si elle est composite.
    inner: Dict,
    descriptor: Dict,
    composite: Option<CMap>,
    base: Base,
    names: HashMap<u8, String>,
    to_unicode: CMap,
    has_to_unicode: bool,
    name: String,
    program: Option<Program>,
    /// Le fichier de police existe mais ses octets sont douteux.
    doubt: bool,
    /// Un fichier de police est annoncé.
    embedded: bool,
    cid_to_gid: Option<Vec<u8>>,
    widths: HashMap<u32, f32>,
    default_width: Option<f32>,
    doc: &'a Doc,
}

impl Font<'_> {
    fn flags(&self) -> i64 {
        self.descriptor.int("Flags").unwrap_or(0)
    }
    fn cid(&self, code: u32) -> u32 {
        self.composite.as_ref().map_or(code, |c| c.cid(code))
    }
    fn width(&self, code: u32) -> Option<f32> {
        self.widths.get(&self.cid(code)).copied().or(self.default_width)
    }
    fn base_or_standard(&self) -> Base {
        let nonsymbolic = self.flags() & 32 != 0 && self.flags() & 4 == 0;
        if self.base == Base::BuiltIn && (nonsymbolic || !self.names.is_empty()) { Base::Standard } else { self.base }
    }

    /// Texte du code d'après l'encodage déclaré, sans regarder la police.
    fn encoded(&self, code: u32) -> Option<String> {
        if self.composite.is_some() {
            return None;
        }
        let code = code as u8;
        match self.names.get(&code) {
            Some(n) => Some(agl::name_to_chars(n).collect::<String>()).filter(|t| meaningful(t)),
            None => base_char(self.base_or_standard(), code).map(String::from),
        }
    }
    /// Texte certain du code, ou None.
    fn text(&self, code: u32) -> Option<String> {
        let declared = self.to_unicode.text(code).map(String::from);
        // Un encodage explicite commande le dessin ; ToUnicode ne sert qu'à la copie de texte.
        let explicit = self.names.contains_key(&(code as u8)) || matches!(self.base, Base::Win | Base::Mac);
        if self.composite.is_none() && explicit {
            self.encoded(code).or(declared)
        } else {
            declared.or_else(|| self.encoded(code))
        }
        .or_else(|| {
            let p = self.program.as_ref().filter(|_| !self.doubt)?;
            p.char_of(self.gid(code).filter(|g| *g != 0)?).map(String::from).filter(|t| meaningful(t))
        })
    }

    /// Glyphe qu'un lecteur conforme choisit. None : pas de correspondance.
    fn gid(&self, code: u32) -> Option<u32> {
        let p = self.program.as_ref()?;
        if self.composite.is_some() {
            let cid = self.cid(code);
            return match &self.cid_to_gid {
                Some(m) => m.get(cid as usize * 2..cid as usize * 2 + 2).map(|b| (b[0] as u32) << 8 | b[1] as u32),
                None if p.is_truetype() => Some(cid),
                None => Some(p.by_cid(cid)),
            };
        }
        let c = code as u8;
        if !p.is_truetype() {
            let built = || p.builtin(c).or_else(|| p.is_opentype_cff().then(|| p.cmap(1, 0, code).or(p.cmap(3, 0, 0xf000 + code)))?);
            return match self.names.get(&c) {
                Some(n) => p.by_name(n).or_else(|| agl::name_to_char(n).and_then(|c| p.by_char(c))),
                None if self.base == Base::BuiltIn => built(),
                None => base_char(self.base, c).and_then(|c| p.by_char(c)),
            };
        }
        let named = self.encoded(code).and_then(|t| {
            let mut it = t.chars();
            let ch = it.next().filter(|_| it.next().is_none())?;
            p.cmap(3, 1, ch as u32).or_else(|| p.cmap(1, 0, mac_code(ch)?))
        });
        named
            .or_else(|| self.names.get(&c).and_then(|n| p.by_name(n)))
            .or_else(|| p.cmap(3, 0, 0xf000 + code))
            .or_else(|| p.cmap(3, 0, code))
            .or_else(|| p.cmap(1, 0, code))
            .or_else(|| (self.base == Base::BuiltIn).then(|| p.cmap(3, 1, code))?)
    }

    /// Glyphe d'origine retrouvé par une autre voie, quand la voie normale échoue.
    fn rescue(&self, code: u32) -> Option<u32> {
        let p = self.program.as_ref()?;
        let by_text = self.text(code).and_then(|t| {
            let mut it = t.chars();
            let c = it.next().filter(|_| it.next().is_none())?;
            p.by_char(c)
        });
        if self.composite.is_some() {
            return by_text;
        }
        by_text
            .or_else(|| [0xf100, 0xf200].iter().find_map(|o| p.cmap(3, 0, o + code)))
            .or_else(|| (0..5).find_map(|e| p.cmap(0, e, code).or_else(|| p.cmap(0, e, 0xf000 + code))))
            .or_else(|| {
                // « g12 », « glyph12 » : numéro de glyphe écrit dans le nom.
                let n = self.names.get(&(code as u8))?;
                n.strip_prefix("glyph").or(n.strip_prefix("gid")).or(n.strip_prefix('g'))?.parse().ok()
            })
    }
}

fn mac_code(c: char) -> Option<u32> {
    if (' '..='~').contains(&c) {
        return Some(c as u32);
    }
    MAC.chars().position(|m| m == c).map(|i| i as u32 + 0x80)
}

fn load<'a>(doc: &'a Doc, num: u32, file: &[u8], damaged: &dyn Fn(u32) -> bool) -> Option<Font<'a>> {
    let dict = doc.dict(num)?.clone();
    let subtype = dict.name("Subtype")?;
    let mut inner = dict.clone();
    let mut composite = None;
    if subtype == b"Type0" {
        let Object::Array(a) = doc.resolve(dict.get("DescendantFonts")?) else { return None };
        inner = doc.resolve(a.first()?).as_dict()?.clone();
        let m = match dict.get("Encoding")? {
            Object::Name(n) if matches!(&n[..], b"Identity-H" | b"Identity-V") => CMap::identity(),
            Object::Ref(r) => match doc.resolve(&Object::Ref(*r)) {
                Object::Name(n) if matches!(&n[..], b"Identity-H" | b"Identity-V") => CMap::identity(),
                _ => CMap::parse(&stream(doc, *r, file)?),
            },
            _ => return None,
        };
        composite = Some(m).filter(|m| m.usable());
        composite.as_ref()?;
    } else if !matches!(subtype, b"TrueType" | b"Type1" | b"MMType1") {
        return None;
    }
    let descriptor = sub(doc, &inner, "FontDescriptor");
    let mut base = Base::BuiltIn;
    let mut names = HashMap::new();
    if composite.is_none() {
        let named = |o: Option<&Object>| match o.and_then(|o| o.as_name()) {
            Some(b"WinAnsiEncoding") => Base::Win,
            Some(b"MacRomanEncoding") => Base::Mac,
            Some(b"StandardEncoding") => Base::Standard,
            _ => Base::BuiltIn,
        };
        let e = dict.get("Encoding").map(|e| doc.resolve(e));
        base = named(e.as_ref());
        if let Some(Object::Dict(e)) = &e {
            base = named(e.get("BaseEncoding").map(|b| doc.resolve(b)).as_ref());
            let mut code = 0i64;
            if let Some(Object::Array(a)) = e.get("Differences").map(|a| doc.resolve(a)) {
                for o in a {
                    match doc.resolve(&o) {
                        Object::Int(n) => code = n,
                        Object::Name(n) => {
                            if let Ok(c) = u8::try_from(code) {
                                names.insert(c, String::from_utf8_lossy(&n).into_owned());
                            }
                            code += 1;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    let to_unicode = dict.get("ToUnicode").and_then(|t| t.as_ref()).and_then(|n| stream(doc, n, file));
    let has_to_unicode = to_unicode.is_some();
    let file_ref = ["FontFile2", "FontFile3", "FontFile"].iter().find_map(|k| descriptor.get(k));
    let file_num = file_ref.and_then(|f| f.as_ref());
    let program = file_num.and_then(|n| stream(doc, n, file)).and_then(|d| Program::new(d, 0));
    let cid_to_gid = inner.get("CIDToGIDMap").filter(|m| is_stream(doc, m)).and_then(|m| m.as_ref()).and_then(|n| stream(doc, n, file));

    let mut widths = HashMap::new();
    let default_width;
    if composite.is_some() {
        default_width = Some(inner.get("DW").map_or(1000., |w| number(&doc.resolve(w))));
        if let Some(Object::Array(w)) = inner.get("W").map(|w| doc.resolve(w)) {
            let mut i = 0;
            while i + 1 < w.len() {
                let first = number(&doc.resolve(&w[i])) as u32;
                match doc.resolve(&w[i + 1]) {
                    Object::Array(l) => {
                        widths.extend(l.iter().enumerate().map(|(k, v)| (first.saturating_add(k as u32), number(&doc.resolve(v)))));
                        i += 2;
                    }
                    last => {
                        let v = w.get(i + 2).map_or(0., |v| number(&doc.resolve(v)));
                        widths.extend((first..=(number(&last) as u32).min(first.saturating_add(0xffff))).map(|c| (c, v)));
                        i += 3;
                    }
                }
            }
        }
    } else {
        let first = dict.get("FirstChar").map_or(0., |v| number(&doc.resolve(v))) as u32;
        let list = dict.get("Widths").map(|w| doc.resolve(w));
        if let Some(Object::Array(w)) = &list {
            widths.extend(w.iter().enumerate().map(|(k, v)| (first.saturating_add(k as u32), number(&doc.resolve(v)))));
        }
        default_width = list.and(descriptor.get("MissingWidth")).map(|v| number(&doc.resolve(v)));
    }
    let name = [&inner, &dict].iter().find_map(|d| d.get("BaseFont").map(|n| doc.resolve(n))).and_then(|n| n.as_name().map(|n| String::from_utf8_lossy(n).into_owned()));
    Some(Font {
        num, inner, composite, base, names, has_to_unicode, embedded: file_ref.is_some(),
        doubt: file_num.is_some_and(damaged),
        to_unicode: to_unicode.map(|t| CMap::parse(&t)).unwrap_or_default(),
        name: name.unwrap_or_else(|| "sans nom".into()),
        dict, descriptor, program, cid_to_gid, widths, default_width, doc,
    })
}

fn blank(t: &str) -> bool {
    t.chars().all(|c| c.is_whitespace() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{feff}'))
}

/// Ce qu'il faut écrire à la place d'une police.
struct Plan {
    /// Code → dessin. Un code sans dessin connu est absent.
    glyphs: BTreeMap<u32, Outline>,
    upem: f32,
    /// Famille empruntée et nombre de caractères concernés.
    borrowed: Option<(String, usize)>,
    original: usize,
    unknown: usize,
    /// Texte retrouvé dans la police installée, absent du PDF.
    texts: HashMap<u32, String>,
}

/// Examine puis corrige les polices des pages. `damaged` dit si un flux a perdu des octets.
pub fn fix(doc: &mut Doc, leaves: &[Leaf], file: &[u8], damaged: &dyn Fn(u32) -> bool) -> Vec<Outcome> {
    let mut usage = Usage::default();
    for l in leaves {
        usage.page(doc, l.num, file);
    }
    let mut fonts: Vec<u32> = usage.shown.keys().copied().collect();
    fonts.sort();
    let mut system = System::default();
    let mut out = vec![];
    for n in fonts {
        let Some(font) = load(doc, n, file, damaged) else { continue };
        let codes: BTreeSet<u32> = usage.shown[&n]
            .iter()
            .flat_map(|s| match &font.composite {
                Some(m) => m.codes(s),
                None => s.iter().map(|b| *b as u32).collect(),
            })
            .collect();
        let label = strip_tag(&font.name).to_string();
        let (plan, cause) = match examine(&font, &codes, &mut system) {
            Verdict::Fine => continue,
            Verdict::Hopeless(why) => {
                let message = format!("police « {label} » non réparable, laissée telle quelle : {why}");
                out.push(Outcome { severity: Severity::Lost, unresolved: Some((n, message.clone())), message });
                continue;
            }
            Verdict::Rebuild(p, cause) => (p, cause),
        };
        let mut message = match &plan.borrowed {
            None => format!("police « {label} » réparée avec ses propres dessins ({cause})"),
            Some((f, _)) if plan.original == 0 => format!("police « {label} » remplacée par « {f} » ({cause})"),
            Some((f, k)) => format!("police « {label} » réparée, {k} caractère(s) repris de « {f} » ({cause})"),
        };
        let mut unresolved = None;
        if plan.unknown > 0 {
            message += &format!(" ; {} caractère(s) au sens inconnu restent des carrés", plan.unknown);
            unresolved = Some((n, message.clone()));
        }
        let new = render(&font, &plan);
        apply(doc, n, new);
        let severity = if plan.unknown > 0 { Severity::Lost } else { Severity::Repaired };
        out.push(Outcome { severity, message, unresolved });
    }
    out
}

enum Verdict {
    Fine,
    Hopeless(String),
    Rebuild(Plan, &'static str),
}

fn examine(f: &Font, codes: &BTreeSet<u32>, system: &mut System) -> Verdict {
    if codes.is_empty() {
        return Verdict::Fine;
    }
    let family = key(&f.name);
    let is_blank = |c: u32, t: &Option<String>| match t {
        Some(t) => blank(t),
        None => f.composite.is_none() && matches!(c, 9 | 10 | 13 | 32 | 160),
    };
    let style = Style::new(&f.name, f.flags(), f.descriptor.int("FontWeight").unwrap_or(0));

    if f.program.is_none() {
        let texts: Vec<(u32, Option<String>)> = codes.iter().map(|c| (*c, f.text(*c))).collect();
        let known = texts.iter().filter(|t| t.1.is_some()).count();
        if !f.embedded {
            if SYMBOLS.contains(&&family[..]) {
                return Verdict::Fine;
            }
            // Police simple non incorporée : le lecteur sait la remplacer si l'encodage est parlant.
            if f.composite.is_none() {
                let odd = codes.iter().filter(|c| f.encoded(**c).is_none() && !is_blank(**c, &None)).count();
                let standard = f.name == strip_tag(&f.name) && STANDARD_FONTS.contains(&&family[..]);
                if standard || odd * 2 < codes.len() {
                    return Verdict::Fine;
                }
            }
        }
        let cause = if f.embedded { "fichier de police illisible" } else { "police absente du PDF" };
        // Les codes sont les numéros de glyphes de la police d'origine : elle seule peut les dessiner.
        if f.composite.is_some() && known * 2 < codes.len() {
            if let Some(p) = same_font(f, codes, &style, system) {
                return Verdict::Rebuild(p, cause);
            }
        }
        if known == 0 {
            if !f.embedded && f.composite.is_none() {
                return Verdict::Fine; // l'affichage dépend du poste, rien ne prouve un défaut
            }
            let tail = if f.embedded { "" } else { " ; l'affichage dépend des polices de l'ordinateur" };
            return Verdict::Hopeless(format!("{cause}, et la correspondance entre codes et lettres est perdue{tail}"));
        }
        let mut plan = Plan { glyphs: BTreeMap::new(), upem: 2048., borrowed: None, original: 0, unknown: 0, texts: HashMap::new() };
        let all: Vec<u32> = if f.composite.is_some() { codes.iter().copied().collect() } else { (0..256).collect() };
        borrow(f, &all, codes, &style, system, &mut plan, &is_blank);
        if plan.borrowed.is_none() {
            return Verdict::Hopeless(format!("{cause}, et aucune police installée ne peut la remplacer"));
        }
        return Verdict::Rebuild(plan, cause);
    }

    let p = f.program.as_ref().expect("vérifié");
    // Les CID d'un OpenType CFF ne se vérifient pas simplement : on ne juge pas.
    if f.composite.is_some() && p.is_opentype_cff() {
        return Verdict::Fine;
    }
    if p.missing.is_empty() && !p.has_ink() {
        return Verdict::Fine;
    }
    // Un .notdef dessiné est le carré que voit le lecteur ; certaines polices en contiennent des copies.
    let frame = p.frame();
    let boxed = p.outline(0).is_some_and(|o| !o.contours.is_empty());
    let zero_is_real = f.composite.is_some() && boxed && frame.is_none();
    let direct = |c: u32| {
        let g = f.gid(c).filter(|g| *g != 0 || zero_is_real)?;
        p.outline(g).filter(|o| frame.as_ref().is_none_or(|f| *f != o.contours))
    };
    let mut bad = vec![];
    let mut visible = 0;
    let mut lost_glyphs = false;
    for &c in codes {
        let t = f.text(c);
        let white = is_blank(c, &t);
        visible += !white as usize;
        if direct(c).is_none() {
            let mapped = f.gid(c).is_some_and(|g| g != 0 && p.outline(g).is_none());
            lost_glyphs |= mapped;
            if !white || boxed || mapped {
                bad.push((c, white));
            }
        }
    }
    let ink = bad.iter().filter(|b| !b.1).count();
    let tables = !p.missing.is_empty();
    // Sans carré visible, un caractère isolé sans dessin est sans doute voulu par l'auteur.
    let serious = tables || lost_glyphs || boxed && !bad.is_empty() || ink * 2 >= visible.max(1);
    if !serious && !(f.doubt && ink > 0) {
        return Verdict::Fine;
    }
    let cause = if tables {
        "tables manquantes ou incohérentes"
    } else if lost_glyphs {
        "dessins abîmés"
    } else {
        "correspondance entre codes et dessins incohérente"
    };
    let upem = if p.is_truetype() { p.upem() } else { 2048. };
    let mut plan = Plan { glyphs: BTreeMap::new(), upem, borrowed: None, original: 0, unknown: 0, texts: HashMap::new() };
    let k = upem / p.upem();
    let all: Vec<u32> = if f.composite.is_some() { codes.iter().copied().collect() } else { (0..256).collect() };
    // Police aux octets douteux : autant la remplacer en entier si tout le texte est connu.
    let whole = f.doubt && lost_glyphs && codes.iter().all(|c| f.to_unicode.text(*c).is_some() || f.encoded(*c).is_some() || is_blank(*c, &None));
    if !whole {
        for &c in &all {
            let o = direct(c).or_else(|| f.rescue(c).and_then(|g| p.outline(g)).filter(|o| {
                let empty_ok = f.text(c).is_none_or(|t| blank(&t));
                (empty_ok || !o.contours.is_empty()) && frame.as_ref().is_none_or(|f| *f != o.contours)
            }));
            if let Some(mut o) = o {
                o = o.scaled(k, k);
                if let Some(w) = f.width(c) {
                    o.advance = w * upem / 1000.;
                }
                plan.original += (codes.contains(&c) && !o.contours.is_empty()) as usize;
                plan.glyphs.insert(c, o);
            }
        }
    }
    let rest: Vec<u32> = if whole { all } else { codes.iter().copied().filter(|c| !plan.glyphs.contains_key(c)).collect() };
    let before = plan.original;
    borrow(f, &rest, codes, &style, system, &mut plan, &is_blank);
    let solved = bad.iter().filter(|b| plan.glyphs.contains_key(&b.0)).count();
    if solved == 0 && !tables {
        // Rien à gagner. Un signe isolé manquait peut-être dès l'origine ; au-delà, on le dit.
        return if ink * 2 >= visible.max(1) {
            Verdict::Hopeless(format!("{cause}, et le sens des codes est inconnu ou sans police de remplacement"))
        } else {
            Verdict::Fine
        };
    }
    if before == 0 && plan.borrowed.is_none() {
        return Verdict::Hopeless(format!("{cause}, aucun dessin récupérable"));
    }
    Verdict::Rebuild(plan, cause)
}

/// Complète `plan` pour les codes `wanted` avec les polices installées.
fn borrow(f: &Font, wanted: &[u32], used: &BTreeSet<u32>, style: &Style, system: &mut System, plan: &mut Plan, is_blank: &dyn Fn(u32, &Option<String>) -> bool) {
    let faces = system.candidates(style);
    let mut from: BTreeMap<usize, usize> = BTreeMap::new();
    for &c in wanted {
        let needed = used.contains(&c);
        let text = f.text(c);
        if is_blank(c, &text) {
            let advance = f.width(c).unwrap_or(250.) * plan.upem / 1000.;
            plan.glyphs.insert(c, Outline { contours: vec![], advance });
            continue;
        }
        // Hors des codes affichés, seule la police principale complète le jeu.
        let list = if needed { &faces[..] } else { &faces[..faces.len().min(1)] };
        match text.and_then(|t| system.draw(list, &t, plan.upem)) {
            Some((face, mut o)) => {
                if let Some(w) = f.width(c).map(|w| w * plan.upem / 1000.).filter(|w| *w > 0.) {
                    // Même largeur que l'original, pour garder la mise en page.
                    let r = if o.advance > 0. { w / o.advance } else { 1. };
                    if (r - 1.).abs() > 0.02 {
                        o = o.scaled(r.clamp(0.5, 1.5), 1.);
                    }
                    o.advance = w;
                }
                plan.glyphs.insert(c, o);
                if needed {
                    *from.entry(face).or_default() += 1;
                }
            }
            None => plan.unknown += needed as usize,
        }
    }
    if let Some((face, _)) = from.iter().max_by_key(|x| x.1) {
        plan.borrowed = Some((system.face(*face).family.clone(), from.values().sum()));
    }
}

/// Retrouve le sens des codes d'une police absente, quand ces codes sont ses numéros de glyphes.
///
/// Deux pistes, chacune vérifiée par la largeur inscrite dans le PDF pour chaque caractère : la même
/// police installée, ou l'ordre des glyphes commun aux polices TrueType classiques.
fn same_font(f: &Font, codes: &BTreeSet<u32>, style: &Style, system: &mut System) -> Option<Plan> {
    let clone = |k: &str| {
        matches!((&style.family[..], k), ("arial", "liberationsans") | ("timesnewroman", "liberationserif") | ("couriernew", "liberationmono"))
    };
    let face = *system.candidates(style).iter().find(|i| {
        let k = key(&system.face(**i).family);
        k == style.family || clone(&k)
    })?;
    let exact = key(&system.face(face).family) == style.family;
    if system.face(face).italic != style.italic || system.face(face).bold() != style.bold {
        return None;
    }
    let family = system.face(face).family.clone();
    let p = system.program(face)?;
    let k = 1000. / p.upem();
    let mut plan = Plan { glyphs: BTreeMap::new(), upem: p.upem(), borrowed: None, original: 0, unknown: 0, texts: HashMap::new() };
    let (mut widths, mut by_number) = (BTreeSet::new(), 0);
    for &c in codes {
        let cid = f.cid(c);
        let fits = |g: u32| p.outline(g).filter(|o| f.width(c).is_some_and(|w| (o.advance * k - w).abs() <= 1.5));
        let same = if exact { fits(cid).map(|o| (o, p.char_of(cid))) } else { None };
        by_number += same.is_some() as usize;
        let hit = same.or_else(|| {
            let ch = ORDER.chars().nth(cid as usize).filter(|c| *c != '\0')?;
            Some((fits(p.by_char(ch)?)?, Some(ch)))
        });
        match hit {
            Some((o, ch)) => {
                widths.insert(o.advance as i32);
                plan.texts.extend(ch.map(|t| (c, t.to_string())));
                plan.glyphs.insert(c, o);
            }
            None => plan.unknown += 1,
        }
    }
    // Trop peu de largeurs différentes, ou trop d'écarts, ne prouveraient rien.
    let enough = if by_number == codes.len() { 2 } else { 6 };
    (widths.len() >= enough && plan.glyphs.len() * 10 >= codes.len() * 8).then(|| {
        plan.borrowed = Some((family, plan.glyphs.len()));
        plan
    })
}

struct Rendered {
    font: Vec<u8>,
    dict: Dict,
    inner: Dict,
    descriptor: Dict,
    to_unicode: Option<Vec<u8>>,
    cid_to_gid: Option<Vec<u8>>,
}

fn render(f: &Font, plan: &Plan) -> Rendered {
    let mut style = Style::new(&f.name, f.flags(), f.descriptor.int("FontWeight").unwrap_or(0));
    let shown = plan.borrowed.as_ref().filter(|_| plan.original == 0).map(|b| b.0.clone());
    let clean: String = shown.as_deref().unwrap_or(strip_tag(&f.name)).chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    if clean.is_empty() {
        style.family = "Police".into();
    }
    // Préfixe de sous-ensemble tiré du numéro d'objet.
    let tag: String = (0..6).scan(f.num, |n, _| {
        let c = (b'A' + (*n % 26) as u8) as char;
        *n /= 26;
        Some(c)
    }).collect();
    let suffix = match (&shown, style.bold, style.italic) {
        (None, ..) | (_, false, false) => "",
        (_, true, false) => "-Bold",
        (_, false, true) => "-Italic",
        _ => "-BoldItalic",
    };
    let name = format!("{tag}+{}{suffix}", if clean.is_empty() { "Police" } else { &clean });

    let u = plan.upem;
    // Le carré reste pour les codes au sens inconnu ; sinon .notdef est vide.
    let frame = |a: f32, b: f32, c: f32, d: f32| vec![(a, b, true), (a, d, true), (c, d, true), (c, b, true)];
    let mut notdef = Outline { contours: vec![], advance: u / 2. };
    if plan.unknown > 0 {
        let mut hole = frame(u * 0.09, u * 0.04, u * 0.41, u * 0.66);
        hole.reverse();
        notdef.contours = vec![frame(u * 0.05, 0., u * 0.45, u * 0.7), hole];
    }
    let mut glyphs = vec![notdef];
    let (mut codes, mut chars) = (vec![], vec![]);
    let mut cid_map = vec![0u8; 2];
    let mut texts = vec![];
    for (c, o) in &plan.glyphs {
        let g = glyphs.len() as u16;
        glyphs.push(o.clone());
        let text = f.text(*c).or_else(|| plan.texts.get(c).cloned());
        if f.composite.is_some() {
            let at = f.cid(*c) as usize * 2;
            if cid_map.len() < at + 2 {
                cid_map.resize(at + 2, 0);
            }
            cid_map[at..at + 2].copy_from_slice(&g.to_be_bytes());
            let mut it = text.iter().flat_map(|t| t.chars());
            if let (Some(ch), None) = (it.next(), it.next()) {
                chars.extend(u16::try_from(ch as u32).map(|c| (c, g)));
            }
        } else {
            codes.push((*c as u8, g));
        }
        texts.extend(text.map(|t| (*c, t)));
    }
    let max_advance = glyphs.iter().map(|g| g.advance).fold(0., f32::max);
    let family = name[7..].to_string();
    let advances: Vec<Object> = (0..256).map(|c| Object::Int(plan.glyphs.get(&c).map_or(0, |o| (o.advance * 1000. / u).round() as i64))).collect();
    let font = NewFont { name: &family, upem: u as u16, bold: style.bold, italic: style.italic, glyphs, codes, chars }.write();

    let doc = f.doc;
    let mut d = f.descriptor.clone();
    for k in ["FontFile", "FontFile2", "FontFile3", "CharSet", "CIDSet"] {
        d.remove(k);
    }
    d.set("Type", Object::name_of("FontDescriptor"));
    d.set("FontName", Object::name_of(&name));
    d.set("Flags", Object::Int(f.flags() & !32 | 4));
    let defaults = [("ItalicAngle", if style.italic { -12 } else { 0 }), ("Ascent", 905), ("Descent", -212), ("CapHeight", 716), ("StemV", if style.bold { 140 } else { 80 })];
    for (k, v) in defaults {
        if !d.has(k) {
            d.set(k, Object::Int(v));
        }
    }
    if d.get("FontBBox").map(|b| doc.resolve(b)).and_then(|b| b.as_array().map(|a| a.len())) != Some(4) {
        d.set("FontBBox", Object::Array([-200, -250, (max_advance * 1000. / u) as i64 + 200, 1000].map(Object::Int).to_vec()));
    }

    let mut dict = f.dict.clone();
    let mut inner = f.inner.clone();
    dict.set("BaseFont", Object::name_of(&name));
    let mut cid_to_gid = None;
    if f.composite.is_some() {
        inner.set("Type", Object::name_of("Font"));
        inner.set("Subtype", Object::name_of("CIDFontType2"));
        inner.set("BaseFont", Object::name_of(&name));
        if !inner.has("CIDSystemInfo") {
            let mut s = Dict::default();
            s.set("Registry", Object::Str(b"Adobe".to_vec()));
            s.set("Ordering", Object::Str(b"Identity".to_vec()));
            s.set("Supplement", Object::Int(0));
            inner.set("CIDSystemInfo", Object::Dict(s));
        }
        cid_to_gid = Some(cid_map);
    } else {
        dict.set("Subtype", Object::name_of("TrueType"));
        dict.remove("Encoding");
        if doc.resolve(dict.get("Widths").unwrap_or(&Object::Null)).as_array().is_none() || !dict.has("FirstChar") {
            dict.set("FirstChar", Object::Int(0));
            dict.set("LastChar", Object::Int(255));
            dict.set("Widths", Object::Array(advances));
        }
    }
    let bytes = if f.composite.is_some() { 2 } else { 1 };
    let to_unicode = (!f.has_to_unicode && !texts.is_empty()).then(|| cmap::to_unicode(texts.iter().map(|(c, t)| (*c, &t[..])), bytes));
    Rendered { font, dict, inner, descriptor: d, to_unicode, cid_to_gid }
}

fn apply(doc: &mut Doc, n: u32, mut r: Rendered) {
    let add = |doc: &mut Doc, d: Dict, data: Option<Vec<u8>>| {
        let n = doc.new_num();
        doc.objects.insert(n, Indirect::new(n, Object::Dict(d), data));
        Object::Ref(n)
    };
    let packed = |data: &[u8]| {
        let mut d = Dict::default();
        d.set("Filter", Object::name_of("FlateDecode"));
        (d, crate::filters::deflate(data))
    };
    let (mut d, data) = packed(&r.font);
    d.set("Length1", Object::Int(r.font.len() as i64));
    let file = add(doc, d, Some(data));
    r.descriptor.set("FontFile2", file);
    let descriptor = add(doc, r.descriptor, None);
    if let Some(t) = r.to_unicode {
        let (d, data) = packed(&t);
        let t = add(doc, d, Some(data));
        r.dict.set("ToUnicode", t);
    }
    if let Some(m) = r.cid_to_gid {
        let (d, data) = packed(&m);
        let m = add(doc, d, Some(data));
        r.inner.set("CIDToGIDMap", m);
        r.inner.set("FontDescriptor", descriptor);
        let inner = add(doc, r.inner, None);
        r.dict.set("DescendantFonts", Object::Array(vec![inner]));
    } else {
        r.dict.set("FontDescriptor", descriptor);
    }
    if let Some(o) = doc.objects.get_mut(&n) {
        o.obj = Object::Dict(r.dict);
    }
}
