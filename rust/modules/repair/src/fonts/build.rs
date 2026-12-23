//! Écriture d'une police TrueType neuve, complète et cohérente.
use super::program::Outline;

pub struct NewFont<'a> {
    pub name: &'a str,
    pub upem: u16,
    pub bold: bool,
    pub italic: bool,
    /// Le glyphe 0 est « .notdef ».
    pub glyphs: Vec<Outline>,
    /// Code d'un octet → glyphe (police simple). Vide pour une police composite.
    pub codes: Vec<(u8, u16)>,
    /// Caractère → glyphe (police composite).
    pub chars: Vec<(u16, u16)>,
}

fn w16(o: &mut Vec<u8>, v: i32) {
    o.extend((v as u16).to_be_bytes());
}
fn w32(o: &mut Vec<u8>, v: u32) {
    o.extend(v.to_be_bytes());
}

struct Encoded {
    data: Vec<u8>,
    bbox: [i32; 4],
    points: usize,
    contours: usize,
}

/// Contours arrondis, sans les points sur la courbe que TrueType sait déduire.
fn points(o: &Outline) -> Vec<Vec<(i32, i32, bool)>> {
    let round = |v: f32| v.round().clamp(-16000., 16000.) as i32;
    o.contours
        .iter()
        .filter_map(|c| {
            let mut c = &c[..];
            if c.len() > 1 && c[0].2 && c[c.len() - 1] == c[0] {
                c = &c[..c.len() - 1];
            }
            let n = c.len();
            let implied = |i: usize| {
                let (a, b, p) = (c[(i + n - 1) % n], c[(i + 1) % n], c[i]);
                p.2 && !a.2 && !b.2 && ((a.0 + b.0) / 2. - p.0).abs() < 0.01 && ((a.1 + b.1) / 2. - p.1).abs() < 0.01
            };
            let v: Vec<_> = (0..n).filter(|&i| !implied(i)).map(|i| (round(c[i].0), round(c[i].1), c[i].2)).collect();
            (v.len() > 1).then_some(v)
        })
        .collect()
}

fn glyph(o: &Outline) -> Encoded {
    let cs = points(o);
    let all: Vec<_> = cs.iter().flatten().copied().collect();
    if all.is_empty() || all.len() > 0xffff {
        return Encoded { data: vec![], bbox: [0; 4], points: 0, contours: 0 };
    }
    let xs = || all.iter().map(|p| p.0);
    let ys = || all.iter().map(|p| p.1);
    let bbox = [xs().min().unwrap(), ys().min().unwrap(), xs().max().unwrap(), ys().max().unwrap()];
    let mut d = vec![];
    w16(&mut d, cs.len() as i32);
    bbox.iter().for_each(|v| w16(&mut d, *v));
    let mut end = -1;
    for c in &cs {
        end += c.len() as i32;
        w16(&mut d, end);
    }
    w16(&mut d, 0);
    let (mut fx, mut fy) = (vec![], vec![]);
    let mut prev = (0, 0);
    for p in &all {
        let mut flag = p.2 as u8;
        for (v, short, same, out) in [(p.0 - prev.0, 2u8, 16u8, &mut fx), (p.1 - prev.1, 4, 32, &mut fy)] {
            if v == 0 {
                flag |= same;
            } else if v.abs() < 256 {
                flag |= short | if v > 0 { same } else { 0 };
                out.push(v.unsigned_abs() as u8);
            } else {
                w16(out, v);
            }
        }
        d.push(flag);
        prev = (p.0, p.1);
    }
    d.extend(fx);
    d.extend(fy);
    d.resize(d.len().next_multiple_of(4), 0);
    Encoded { data: d, bbox, points: all.len(), contours: cs.len() }
}

/// Sous-table cmap de format 4. `map` est triée et sans doublon.
fn format4(map: &[(u16, u16)]) -> Vec<u8> {
    let mut seg: Vec<(u16, u16, u16)> = vec![];
    for (c, g) in map.iter().copied().filter(|m| m.0 != 0xffff) {
        match seg.last_mut() {
            Some((s, e, g0)) if *e + 1 == c && *g0 as u32 + (c - *s) as u32 == g as u32 => *e = c,
            _ => seg.push((c, c, g)),
        }
    }
    seg.push((0xffff, 0xffff, 0));
    let n = seg.len() as i32;
    let log = 31 - n.leading_zeros() as i32;
    let mut o = vec![];
    for v in [4, 16 + 8 * n, 0, 2 * n, 2 << log, log, 2 * n - (2 << log)] {
        w16(&mut o, v);
    }
    seg.iter().for_each(|s| w16(&mut o, s.1 as i32));
    w16(&mut o, 0);
    seg.iter().for_each(|s| w16(&mut o, s.0 as i32));
    seg.iter().for_each(|s| w16(&mut o, if s.0 == 0xffff { 1 } else { s.2 as i32 - s.0 as i32 }));
    seg.iter().for_each(|_| w16(&mut o, 0));
    o
}

impl NewFont<'_> {
    pub fn write(&self) -> Vec<u8> {
        let enc: Vec<Encoded> = self.glyphs.iter().map(glyph).collect();
        let n = enc.len() as i32;
        let (mut glyf, mut loca, mut hmtx) = (vec![], vec![], vec![]);
        let mut bb = [0, 0, 0, 0];
        let (mut adv_max, mut lsb_min, mut rsb_min) = (0, 0, 0);
        for (e, o) in enc.iter().zip(&self.glyphs) {
            w32(&mut loca, glyf.len() as u32);
            glyf.extend(&e.data);
            let adv = o.advance.round().clamp(0., 65535.) as i32;
            w16(&mut hmtx, adv);
            w16(&mut hmtx, e.bbox[0]);
            adv_max = adv_max.max(adv);
            if !e.data.is_empty() {
                bb = [bb[0].min(e.bbox[0]), bb[1].min(e.bbox[1]), bb[2].max(e.bbox[2]), bb[3].max(e.bbox[3])];
                lsb_min = lsb_min.min(e.bbox[0]);
                rsb_min = rsb_min.min(adv - e.bbox[2]);
            }
        }
        w32(&mut loca, glyf.len() as u32);
        if glyf.is_empty() {
            glyf.extend([0; 4]);
        }
        let upem = self.upem as i32;
        let (asc, desc) = (bb[3].max(upem * 3 / 4), bb[1].min(-upem / 5));

        let mut head = vec![];
        for v in [1, 0, 1, 0, 0, 0, 0x5F0F, 0x3CF5, 0x0003, upem] {
            w16(&mut head, v);
        }
        // Dates fixes : même entrée, même sortie.
        head.extend([0; 16]);
        bb.iter().for_each(|v| w16(&mut head, *v));
        for v in [self.bold as i32 | (self.italic as i32) << 1, 8, 2, 1, 0] {
            w16(&mut head, v);
        }
        let mut hhea = vec![];
        for v in [1, 0, asc, desc, 0, adv_max, lsb_min, rsb_min, bb[2], 1, 0, 0, 0, 0, 0, 0, 0, n] {
            w16(&mut hhea, v);
        }
        let mut maxp = vec![];
        let most = |f: fn(&Encoded) -> usize| enc.iter().map(f).max().unwrap_or(0) as i32;
        for v in [1, 0, n, most(|e| e.points), most(|e| e.contours), 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0] {
            w16(&mut maxp, v);
        }

        let simple = !self.codes.is_empty();
        let mut subs: Vec<(i32, i32, Vec<u8>)> = vec![];
        if simple {
            let mut six = vec![];
            for v in [6, 10 + 512, 0, 0, 256] {
                w16(&mut six, v);
            }
            for c in 0..=255u8 {
                w16(&mut six, self.codes.iter().find(|m| m.0 == c).map_or(0, |m| m.1 as i32));
            }
            subs.push((1, 0, six));
            let mut m: Vec<_> = self.codes.iter().map(|(c, g)| (0xf000 + *c as u16, *g)).collect();
            m.sort();
            subs.push((3, 0, format4(&m)));
        } else {
            let mut m = self.chars.clone();
            m.sort();
            m.dedup_by_key(|x| x.0);
            subs.push((3, 1, format4(&m)));
        }
        let mut cmap = vec![];
        w16(&mut cmap, 0);
        w16(&mut cmap, subs.len() as i32);
        let mut off = 4 + 8 * subs.len();
        for (p, e, d) in &subs {
            w16(&mut cmap, *p);
            w16(&mut cmap, *e);
            w32(&mut cmap, off as u32);
            off += d.len();
        }
        subs.iter().for_each(|s| cmap.extend(&s.2));

        let mut os2 = vec![];
        let avg = self.glyphs.iter().map(|g| g.advance).sum::<f32>() / n.max(1) as f32;
        for v in [4, avg as i32, if self.bold { 700 } else { 400 }, 5, 0, upem / 2, upem / 2, 0, upem / 7, upem / 2, upem / 2, 0, upem / 3, upem / 20, upem / 4, 0] {
            w16(&mut os2, v);
        }
        os2.extend([0; 10]);
        for v in [if simple { 0 } else { 1 }, 0, 0, 0] {
            w32(&mut os2, v);
        }
        os2.extend(b"NONE");
        let style = (self.italic as i32) | (self.bold as i32) << 5;
        let first = if simple { 0xf000 } else { self.chars.iter().map(|c| c.0).min().unwrap_or(0) as i32 };
        let last = if simple { 0xf0ff } else { self.chars.iter().map(|c| c.0).max().unwrap_or(0) as i32 };
        for v in [if style == 0 { 0x40 } else { style }, first, last, asc, desc, 0, asc, -desc] {
            w16(&mut os2, v);
        }
        w32(&mut os2, if simple { 1 << 31 } else { 1 });
        w32(&mut os2, 0);
        for v in [upem / 2, upem * 7 / 10, 0, 32, 1] {
            w16(&mut os2, v);
        }

        let sub = ["Regular", "Bold", "Italic", "Bold Italic"][self.bold as usize + 2 * self.italic as usize];
        let texts = [(1, self.name), (2, sub), (3, self.name), (4, self.name), (5, "Version 1.0"), (6, self.name)];
        let (mut name, mut pool) = (vec![], vec![]);
        for v in [0, 6, 6 + 12 * 6] {
            w16(&mut name, v);
        }
        for (id, t) in texts {
            let u: Vec<u8> = t.encode_utf16().flat_map(|c| c.to_be_bytes()).collect();
            for v in [3, if simple { 0 } else { 1 }, 0x409, id, u.len() as i32, pool.len() as i32] {
                w16(&mut name, v);
            }
            pool.extend(u);
        }
        name.extend(pool);

        let mut post = vec![];
        w32(&mut post, 0x30000);
        w32(&mut post, if self.italic { (-12i32 << 16) as u32 } else { 0 });
        w16(&mut post, -upem / 10);
        w16(&mut post, upem / 20);
        post.extend([0; 20]);

        let mut out = assemble(&[
            (b"OS/2", os2), (b"cmap", cmap), (b"glyf", glyf), (b"head", head), (b"hhea", hhea), (b"hmtx", hmtx),
            (b"loca", loca), (b"maxp", maxp), (b"name", name), (b"post", post),
        ]);
        let adjust = 0xB1B0_AFBAu32.wrapping_sub(sum(&out));
        let r = (0..10).map(|i| 12 + 16 * i).find(|r| &out[*r..*r + 4] == b"head").expect("table head écrite");
        let at = u32::from_be_bytes(out[r + 8..r + 12].try_into().expect("4 octets")) as usize + 8;
        out[at..at + 4].copy_from_slice(&adjust.to_be_bytes());
        out
    }
}

fn sum(d: &[u8]) -> u32 {
    d.chunks(4).fold(0u32, |s, c| {
        let mut b = [0; 4];
        b[..c.len()].copy_from_slice(c);
        s.wrapping_add(u32::from_be_bytes(b))
    })
}

fn assemble(tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let n = tables.len() as i32;
    let log = 31 - n.leading_zeros() as i32;
    let mut out = vec![];
    w32(&mut out, 0x10000);
    for v in [n, 16 << log, log, 16 * n - (16 << log)] {
        w16(&mut out, v);
    }
    let mut at = 12 + 16 * tables.len();
    for (tag, d) in tables {
        out.extend(*tag);
        w32(&mut out, sum(d));
        w32(&mut out, at as u32);
        w32(&mut out, d.len() as u32);
        at += d.len().next_multiple_of(4);
    }
    for (_, d) in tables {
        out.extend(d);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}
