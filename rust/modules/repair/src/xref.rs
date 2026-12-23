//! Lecture stricte de la chaîne xref, pour savoir si elle est fiable.
use crate::filters;
use crate::object::Dict;
use crate::parse::Parser;
use crate::scan::Indirect;
use memchr::memmem;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Entry {
    Free,
    At(usize),
    In(u32),
}

#[derive(Default)]
pub struct Xref {
    pub entries: HashMap<u32, Entry>,
    pub trailer: Dict,
    /// Raison pour laquelle la chaîne ne peut pas être lue.
    pub error: Option<String>,
    /// Entrées qui ne pointent pas sur le bon objet.
    pub wrong: usize,
    pub no_startxref: bool,
}

impl Xref {
    pub fn valid(&self) -> bool {
        self.error.is_none() && self.wrong == 0
    }
}

pub fn read(d: &[u8], objects: &[Indirect]) -> Xref {
    let mut x = Xref::default();
    let tail = d.len().saturating_sub(2048);
    let Some(s) = memmem::rfind(&d[tail..], b"startxref") else {
        x.no_startxref = true;
        x.error = Some("le pointeur final startxref est absent".into());
        return x;
    };
    let mut p = Parser::new(d, tail + s + 9);
    p.skip_ws();
    let Some(first) = p.uint() else {
        x.error = Some("le pointeur startxref est illisible".into());
        return x;
    };
    let mut todo = vec![first as usize];
    let mut seen = HashSet::new();
    let mut top = true;
    while let Some(off) = todo.pop() {
        if !seen.insert(off) {
            continue;
        }
        match section(d, off, objects, &mut x.entries) {
            Some(t) => {
                // Dernier empilé, premier lu : XRefStm passe avant Prev.
                for k in ["Prev", "XRefStm"] {
                    if let Some(o) = t.int(k) {
                        todo.push(usize::try_from(o).unwrap_or(usize::MAX));
                    }
                }
                if top {
                    x.trailer = t;
                    top = false;
                }
            }
            None => {
                x.error = Some(format!("aucune table xref lisible à la position {off}"));
                return x;
            }
        }
    }
    for (n, e) in &x.entries {
        if let Entry::At(o) = e {
            let mut p = Parser::new(d, *o);
            p.skip_ws();
            if p.obj_header().map(|h| h.0) != Some(*n) {
                x.wrong += 1;
            }
        }
    }
    x
}

fn section(d: &[u8], off: usize, objects: &[Indirect], out: &mut HashMap<u32, Entry>) -> Option<Dict> {
    if off >= d.len() {
        return None;
    }
    let mut p = Parser::new(d, off);
    p.skip_ws();
    if p.at(b"xref") {
        p.pos += 4;
        loop {
            p.skip_ws();
            if p.at(b"trailer") {
                p.pos += 7;
                let t = p.value(0)?;
                return t.as_dict().filter(|_| !p.broken).cloned();
            }
            let start = p.uint()?;
            p.skip_ws();
            let count = p.uint()?;
            for i in 0..count {
                p.skip_ws();
                let o = p.uint()?;
                p.skip_ws();
                p.uint()?;
                p.skip_ws();
                let e = if p.at(b"n") {
                    Entry::At(o as usize)
                } else if p.at(b"f") {
                    Entry::Free
                } else {
                    return None;
                };
                p.pos += 1;
                out.entry(u32::try_from(start + i).ok()?).or_insert(e);
            }
        }
    }
    let at = p.pos;
    let k = objects.binary_search_by_key(&at, |o| o.at.0).ok()?;
    let o = &objects[k];
    let t = o.dict().filter(|t| t.is_type("XRef") && !o.broken)?;
    let (data, st) = filters::decode_all(t, o.bytes(d)?, &|x| x.clone())?;
    if st != filters::Inflate::Complete {
        return None;
    }
    let ints = |k: &str| t.get(k)?.as_array().map(|a| a.iter().filter_map(|v| v.as_int()).map(|v| v.max(0) as usize).collect::<Vec<_>>());
    let w = ints("W").filter(|w| w.len() >= 3 && w.iter().all(|v| *v <= 8))?;
    let index = ints("Index").unwrap_or_else(|| vec![0, t.int("Size").unwrap_or(0).max(0) as usize]);
    let mut rows = data.chunks_exact(w.iter().sum::<usize>().max(1));
    for r in index.chunks_exact(2) {
        for i in 0..r[1] {
            let row = rows.next()?;
            let mut q = 0;
            let mut f = |k: usize, def: usize| {
                let v = if w[k] == 0 { def } else { row[q..q + w[k]].iter().fold(0usize, |v, b| v << 8 | *b as usize) };
                q += w[k];
                v
            };
            let (ty, a) = (f(0, 1), f(1, 0));
            let e = match ty {
                1 => Entry::At(a),
                2 => Entry::In(a as u32),
                _ => Entry::Free,
            };
            out.entry(u32::try_from(r[0] + i).ok()?).or_insert(e);
        }
    }
    Some(t.clone())
}
