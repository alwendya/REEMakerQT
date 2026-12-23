//! Contrôle d'un JPEG : on parcourt tous les blocs Huffman sans décoder l'image.
//! Une altération décale presque toujours la lecture et se voit au plus tard à la fin.

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Verdict {
    Good,
    Bad,
    /// Variante non contrôlée (progressif, arithmétique, 12 bits).
    Unknown,
}

struct Comp {
    id: u8,
    h: usize,
    v: usize,
}

/// Table directe : 16 bits → (longueur << 8 | symbole), 0 si code invalide.
type Table = Vec<u16>;

pub fn verify(d: &[u8]) -> Verdict {
    walk(d).unwrap_or(Verdict::Bad)
}

fn walk(d: &[u8]) -> Option<Verdict> {
    if !d.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut p = 2;
    let mut tables: [Option<Table>; 8] = Default::default();
    let mut comps: Vec<Comp> = vec![];
    let (mut w, mut h, mut dri, mut scanned) = (0usize, 0usize, 0usize, 0usize);
    loop {
        if p >= d.len() && scanned >= comps.len() && scanned > 0 {
            return Some(Verdict::Good); // EOI absent mais tout est là
        }
        if *d.get(p)? != 0xff {
            return None;
        }
        while *d.get(p)? == 0xff {
            p += 1;
        }
        let m = d[p];
        p += 1;
        match m {
            0xd9 => return (scanned > 0 && scanned >= comps.len()).then_some(Verdict::Good),
            0x01 | 0xd0..=0xd7 => continue,
            _ => {}
        }
        let len = u16::from_be_bytes([*d.get(p)?, *d.get(p + 1)?]) as usize;
        let s = d.get(p + 2..p.checked_add(len)?)?;
        p += len;
        match m {
            0xc0 | 0xc1 => {
                if *s.first()? != 8 {
                    return Some(Verdict::Unknown);
                }
                h = u16::from_be_bytes([*s.get(1)?, *s.get(2)?]) as usize;
                w = u16::from_be_bytes([*s.get(3)?, *s.get(4)?]) as usize;
                if h == 0 {
                    return Some(Verdict::Unknown);
                }
                comps = s.get(6..6 + 3 * *s.get(5)? as usize)?.chunks(3)
                    .map(|c| Comp { id: c[0], h: (c[1] >> 4) as usize, v: (c[1] & 15) as usize }).collect();
                if w == 0 || comps.is_empty() || comps.iter().any(|c| !(1..=4).contains(&c.h) || !(1..=4).contains(&c.v)) {
                    return None;
                }
            }
            0xc2 | 0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => return Some(Verdict::Unknown),
            0xc4 => {
                let mut s = s;
                while !s.is_empty() {
                    let slot = ((s[0] >> 4 & 1) * 4 + (s[0] & 3)) as usize;
                    let counts = s.get(1..17)?;
                    let n: usize = counts.iter().map(|&c| c as usize).sum();
                    let mut sym = s.get(17..17 + n)?.iter();
                    let mut t = vec![0u16; 65536];
                    let mut at = 0usize;
                    for (i, &c) in counts.iter().enumerate() {
                        let span = 1usize << (15 - i);
                        for _ in 0..c {
                            t.get_mut(at..at + span)?.fill(((i as u16 + 1) << 8) | *sym.next()? as u16);
                            at += span;
                        }
                    }
                    tables[slot] = Some(t);
                    s = &s[17 + n..];
                }
            }
            0xdd => dri = u16::from_be_bytes([*s.first()?, *s.get(1)?]) as usize,
            0xda => {
                let n = *s.first()? as usize;
                let mut plan = vec![];
                for c in s.get(1..1 + 2 * n)?.chunks(2) {
                    let comp = comps.iter().find(|x| x.id == c[0])?;
                    plan.push((comp, tables[(c[1] >> 4 & 3) as usize].as_ref()?, tables[4 + (c[1] & 3) as usize].as_ref()?));
                }
                let hm = comps.iter().map(|c| c.h).max()?;
                let vm = comps.iter().map(|c| c.v).max()?;
                let mcus = if n == 1 {
                    let c = plan[0].0;
                    (w * c.h).div_ceil(hm).div_ceil(8) * (h * c.v).div_ceil(vm).div_ceil(8)
                } else {
                    w.div_ceil(8 * hm) * h.div_ceil(8 * vm)
                };
                let mut r = Bits { d, p, acc: 0, n: 0, over: 0 };
                for i in 0..mcus {
                    if dri > 0 && i > 0 && i % dri == 0 {
                        r.finish()?;
                        if *d.get(r.p)? != 0xff || !(0xd0..=0xd7).contains(d.get(r.p + 1)?) {
                            return None;
                        }
                        r = Bits { d, p: r.p + 2, acc: 0, n: 0, over: 0 };
                    }
                    for (c, dc, ac) in &plan {
                        for _ in 0..if n == 1 { 1 } else { c.h * c.v } {
                            r.block(dc, ac)?;
                        }
                    }
                    if r.over > 8 {
                        return None;
                    }
                }
                r.finish()?;
                p = r.p;
                scanned += n;
            }
            _ => {}
        }
    }
}

struct Bits<'a> {
    d: &'a [u8],
    p: usize,
    acc: u64,
    n: u32,
    /// Octets inventés après la fin des données.
    over: u32,
}

impl Bits<'_> {
    fn fill(&mut self) {
        while self.n <= 48 {
            let b = match (self.d.get(self.p), self.d.get(self.p + 1)) {
                (Some(0xff), Some(0)) => {
                    self.p += 2;
                    0xff
                }
                (Some(0xff), _) | (None, _) => {
                    self.over += 1;
                    0
                }
                (Some(&b), _) => {
                    self.p += 1;
                    b
                }
            };
            self.acc = self.acc << 8 | b as u64;
            self.n += 8;
        }
    }
    fn symbol(&mut self, t: &Table) -> Option<u8> {
        if self.n < 32 {
            self.fill();
        }
        let e = t[(self.acc >> (self.n - 16) & 0xffff) as usize];
        self.n -= (e >> 8) as u32;
        (e != 0).then_some(e as u8)
    }
    fn block(&mut self, dc: &Table, ac: &Table) -> Option<()> {
        let s = self.symbol(dc)?;
        if s > 11 {
            return None;
        }
        self.n -= s as u32;
        let mut k = 1;
        while k < 64 {
            let rs = self.symbol(ac)?;
            let (r, s) = ((rs >> 4) as usize, (rs & 15) as u32);
            if s == 0 {
                if r < 15 {
                    break;
                }
                k += 16;
                continue;
            }
            k += r;
            if k > 63 {
                return None;
            }
            self.n -= s;
            k += 1;
        }
        Some(())
    }
    /// Vérifie que les données s'arrêtent avec le dernier bloc, puis se place sur le marqueur suivant.
    fn finish(&mut self) -> Option<()> {
        let bytes = self.n / 8;
        if self.over > bytes {
            return None; // plus de bits lus que disponibles
        }
        let unread = (bytes - self.over) as usize;
        let mut extra = 0;
        while self.p < self.d.len() {
            if self.d[self.p] == 0xff && self.d.get(self.p + 1).is_some_and(|&b| b != 0) {
                break;
            }
            self.p += 1;
            extra += 1;
        }
        (unread + extra <= 4).then_some(())
    }
}
