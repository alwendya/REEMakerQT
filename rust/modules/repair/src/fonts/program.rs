//! Lecture d'un programme de police (TrueType, OpenType, CFF, Type 1) et de ses dessins.
use skrifa::font::Kind;
use skrifa::raw::ps::agl;
use skrifa::{DrawMemory, Font, GlyphId, PathSink, ScalerFont};
use std::cell::OnceCell;
use std::collections::HashMap;
use std::sync::Arc;

/// Points (x, y, sur la courbe), en courbes quadratiques comme dans une table glyf.
pub type Contours = Vec<Vec<(f32, f32, bool)>>;

#[derive(Clone, Default)]
pub struct Outline {
    pub contours: Contours,
    pub advance: f32,
}

impl Outline {
    pub fn scaled(mut self, sx: f32, sy: f32) -> Outline {
        for p in self.contours.iter_mut().flatten() {
            p.0 *= sx;
            p.1 *= sy;
        }
        self.advance *= sx;
        self
    }
}

#[derive(Default)]
struct Pen(Contours);

impl PathSink for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.push(vec![(x, y, true)]);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        if let Some(c) = self.0.last_mut() {
            c.push((x, y, true));
        }
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        if let Some(c) = self.0.last_mut() {
            c.extend([(cx, cy, false), (x, y, true)]);
        }
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        let Some(c) = self.0.last_mut() else { return };
        let (x0, y0, _) = *c.last().expect("un contour commence par un point");
        // Quatre morceaux : l'écart avec la cubique reste sous l'unité de dessin.
        let at = |t: f32, p: [f32; 4]| {
            let u = 1. - t;
            u * u * u * p[0] + 3. * u * u * t * p[1] + 3. * u * t * t * p[2] + t * t * t * p[3]
        };
        let slope = |t: f32, p: [f32; 4]| {
            let u = 1. - t;
            3. * (u * u * (p[1] - p[0]) + 2. * u * t * (p[2] - p[1]) + t * t * (p[3] - p[2]))
        };
        let (px, py) = ([x0, ax, bx, x], [y0, ay, by, y]);
        for i in 0..4 {
            let (t0, t1) = (i as f32 / 4., (i + 1) as f32 / 4.);
            let ctl = |p| {
                let (a, b) = (at(t0, p) + slope(t0, p) / 8., at(t1, p) - slope(t1, p) / 8.);
                (a + b) / 2.
            };
            c.push((ctl(px), ctl(py), false));
            c.push((at(t1, px), at(t1, py), true));
        }
    }
    fn close(&mut self) {}
}

pub struct Program {
    data: Arc<Vec<u8>>,
    font: Font,
    scaler: ScalerFont,
    /// Glyphes dont les données dépassent la fin de la table.
    cut: Vec<bool>,
    /// Tables obligatoires absentes ou hors du fichier.
    pub missing: Vec<&'static str>,
    chars: OnceCell<HashMap<char, u32>>,
    texts: OnceCell<HashMap<u32, char>>,
}

fn u16_at(d: &[u8], i: usize) -> Option<usize> {
    Some((*d.get(i)? as usize) << 8 | *d.get(i + 1)? as usize)
}
fn u32_at(d: &[u8], i: usize) -> Option<usize> {
    Some(u16_at(d, i)? << 16 | u16_at(d, i + 2)?)
}

/// Table d'une police sfnt simple (pas une collection).
fn table<'a>(d: &'a [u8], tag: &str) -> Option<&'a [u8]> {
    let n = u16_at(d, 4)?;
    let r = (0..n).map(|i| 12 + 16 * i).find(|&r| d.get(r..r + 4) == Some(tag.as_bytes()))?;
    let (o, l) = (u32_at(d, r + 8)?, u32_at(d, r + 12)?);
    d.get(o..o.checked_add(l)?)
}

/// Remet d'accord loca, glyf et head : mauvais format annoncé, fin de table manquante.
/// Rend None si rien n'était à corriger.
fn heal_loca(d: &[u8]) -> Option<(Vec<u8>, Vec<bool>)> {
    let (head, loca, glyf) = (table(d, "head")?, table(d, "loca")?, table(d, "glyf")?);
    let n = u16_at(table(d, "maxp")?, 4)?;
    let format = u16_at(head, 50)?;
    let mut long = format != 0;
    if loca.len() == (n + 1) * if long { 2 } else { 4 } {
        long = !long;
    }
    let read = |i: usize| if long { u32_at(loca, i * 4) } else { Some(u16_at(loca, i * 2)? * 2) };
    let old: Vec<Option<usize>> = (0..=n).map(read).collect();
    let mut new = vec![];
    for o in &old {
        new.push(o.unwrap_or(glyf.len()).min(glyf.len()));
    }
    if format < 2 && long == (format == 1) && old.iter().zip(&new).all(|(a, b)| *a == Some(*b)) {
        return None;
    }
    let mut out = d.to_vec();
    out.resize(out.len().next_multiple_of(4), 0);
    let at = out.len();
    new.iter().for_each(|o| out.extend((*o as u32).to_be_bytes()));
    for r in (0..u16_at(d, 4)?).map(|i| 12 + 16 * i) {
        if out[r..r + 4] == *b"loca" {
            out[r + 8..r + 12].copy_from_slice(&(at as u32).to_be_bytes());
            out[r + 12..r + 16].copy_from_slice(&(new.len() as u32 * 4).to_be_bytes());
        } else if out[r..r + 4] == *b"head" {
            let h = u32_at(d, r + 8)?;
            out[h + 50..h + 52].copy_from_slice(&[0, 1]);
        }
    }
    // Quelques octets de bourrage en moins ne coûtent rien ; au-delà, le dessin est incomplet.
    let cut = old.windows(2).map(|w| w[1].is_none_or(|e| e > glyf.len() + 3)).collect();
    Some((out, cut))
}

impl Program {
    pub fn new(data: Vec<u8>, index: u32) -> Option<Program> {
        let healed = heal_loca(&data);
        let wrong_loca = healed.is_some();
        let (data, cut) = healed.unwrap_or((data, vec![]));
        let data = Arc::new(data);
        let font = Font::new(data.clone() as Arc<dyn AsRef<[u8]> + Send + Sync>, index)?;
        let mut missing = vec![];
        if matches!(font.kind(), Kind::Sfnt(..)) && !data.starts_with(b"ttcf") && table(&data, "CFF ").is_none() {
            missing = ["head", "hhea", "hmtx", "maxp", "loca", "glyf"].into_iter().filter(|t| table(&data, t).is_none()).collect();
        }
        if wrong_loca {
            missing.push("loca");
        }
        if font.num_glyphs() == 0 {
            return None;
        }
        let scaler = ScalerFont::force_unhinted(font.clone(), None);
        Some(Program { data, cut, font, scaler, missing, chars: OnceCell::new(), texts: OnceCell::new() })
    }

    pub fn is_truetype(&self) -> bool {
        matches!(self.font.kind(), Kind::Sfnt(..)) && self.cff().is_none()
    }
    /// OpenType à contours CFF.
    pub fn is_opentype_cff(&self) -> bool {
        matches!(self.font.kind(), Kind::Sfnt(..)) && self.cff().is_some()
    }
    fn cff(&self) -> Option<&skrifa::raw::ps::cff::CffFontRef<'_>> {
        use skrifa::{GlyphSource, GlyphSourceOrder};
        self.font.outline_glyphs_with(GlyphSourceOrder::new(&[GlyphSource::Cff])).cff_font()
    }
    /// Faux pour les polices muettes, comme la couche de texte d'un scan.
    pub fn has_ink(&self) -> bool {
        (0..self.font.num_glyphs().min(400)).any(|g| self.outline(g).is_none_or(|o| !o.contours.is_empty()))
    }
    /// Le glyphe 0 est un cadre, et non un vrai caractère.
    pub fn frame(&self) -> Option<Contours> {
        let c = self.outline(0)?.contours;
        let first = c.first()?;
        let square = first.iter().all(|p| p.2) && first.len() <= 6 && first.windows(2).all(|w| w[0].0 == w[1].0 || w[0].1 == w[1].1);
        square.then_some(c)
    }
    pub fn upem(&self) -> f32 {
        (self.font.units_per_em() as f32).max(1.)
    }

    /// None si le dessin est absent ou abîmé.
    pub fn outline(&self, gid: u32) -> Option<Outline> {
        if gid >= self.font.num_glyphs() || self.cut.get(gid as usize) == Some(&true) || self.zeroed(gid, 0) {
            return None;
        }
        let g = GlyphId::new(gid);
        let mut pen = Pen::default();
        self.scaler.outline(g)?.draw(DrawMemory::Scratch, &mut pen).ok()?;
        let advance = self.font.glyph_metrics().h_advance(g);
        let mut o = Outline { contours: pen.0, advance };
        if self.missing.iter().any(|t| matches!(*t, "hhea" | "hmtx")) {
            // Sans hmtx, le dessin est calé à gauche : on le remet à sa place.
            let left = self.raw(gid).and_then(|g| u16_at(g, 2)).map_or(0, |v| v as u16 as i16);
            o.contours.iter_mut().flatten().for_each(|p| p.0 += left as f32);
        }
        Some(o)
    }

    /// Octets d'un glyphe TrueType. None si une table manque.
    fn raw(&self, gid: u32) -> Option<&[u8]> {
        let (head, loca, glyf) = (table(&self.data, "head")?, table(&self.data, "loca")?, table(&self.data, "glyf")?);
        let gid = gid as usize;
        let at = |i: usize| if u16_at(head, 50)? == 0 { Some(u16_at(loca, i * 2)? * 2) } else { u32_at(loca, i * 4) };
        glyf.get(at(gid)?..at(gid + 1)?)
    }

    /// Glyphe dont une partie des octets, ou un composant, a été remise à zéro.
    fn zeroed(&self, gid: u32, depth: usize) -> bool {
        let Some(g) = self.raw(gid).filter(|g| g.len() > 12) else { return false };
        // Un glyphe sain n'a jamais une telle suite de zéros.
        if g[..2] == [0, 0] || g.split(|b| *b != 0).any(|z| z.len() >= 16) {
            return true;
        }
        if g[0] & 0x80 == 0 || depth > 5 {
            return false;
        }
        let mut i = 10;
        loop {
            let (Some(flags), Some(part)) = (u16_at(g, i), u16_at(g, i + 2)) else { return true };
            if self.zeroed(part as u32, depth + 1) {
                return true;
            }
            i += 4 + if flags & 1 != 0 { 4 } else { 2 };
            i += if flags & 8 != 0 { 2 } else if flags & 0x40 != 0 { 4 } else if flags & 0x80 != 0 { 8 } else { 0 };
            if flags & 0x20 == 0 {
                return false;
            }
        }
    }

    pub fn cmap(&self, platform: u16, encoding: u16, code: u32) -> Option<u32> {
        let map = self.font.charmap();
        let g = map.encodings().filter(|e| e.sfnt_ids() == Some((platform, encoding))).find_map(|e| map.map_code(e, code));
        g.map(|g| g.to_u32()).filter(|g| *g != 0)
    }

    pub fn by_name(&self, name: &str) -> Option<u32> {
        self.font.glyph_by_name(name).map(|g| g.to_u32()).filter(|g| *g != 0)
    }
    pub fn by_cid(&self, cid: u32) -> u32 {
        if self.font.is_cid_keyed() {
            self.font.glyph_by_cid(cid).map_or(0, |g| g.to_u32())
        } else {
            cid
        }
    }
    /// Encodage inscrit dans une police Type 1 ou CFF.
    pub fn builtin(&self, code: u8) -> Option<u32> {
        let g = match self.font.kind() {
            Kind::Type1(t) => t.encoding()?.map(code)?,
            Kind::Cff(c, _) => c.encoding()?.map(code)?,
            Kind::Sfnt(..) => self.cff()?.encoding()?.map(code)?,
        };
        Some(g.to_u32()).filter(|g| *g != 0)
    }

    /// Caractère → glyphe, d'après le cmap Unicode puis les noms des glyphes.
    pub fn by_char(&self, c: char) -> Option<u32> {
        self.chars
            .get_or_init(|| {
                let mut m = HashMap::new();
                for (u, g) in self.font.charmap().unicodes() {
                    if let Some(c) = char::from_u32(u).filter(|_| g.to_u32() != 0) {
                        m.insert(c, g.to_u32());
                    }
                }
                for (g, n) in self.font.glyph_names() {
                    if let Some(c) = agl::name_to_char(n.as_str()).filter(|_| !n.is_synthesized() && g.to_u32() != 0) {
                        m.entry(c).or_insert(g.to_u32());
                    }
                }
                m
            })
            .get(&c)
            .copied()
    }
    /// Glyphe → caractère ; le plus petit code l'emporte.
    pub fn char_of(&self, gid: u32) -> Option<char> {
        self.by_char(' ');
        self.texts
            .get_or_init(|| {
                let mut m: HashMap<u32, char> = HashMap::new();
                for (c, g) in self.chars.get().into_iter().flatten() {
                    let e = m.entry(*g).or_insert(*c);
                    *e = (*e).min(*c);
                }
                m
            })
            .get(&gid)
            .copied()
    }
}
