//! CMap : découpage des chaînes en codes, code → CID, code → texte.
use super::content::{Token, Tokens};
use crate::object::Object;
use crate::parse::Parser;
use std::collections::HashMap;

#[derive(Default, Debug)]
pub struct CMap {
    /// (nombre d'octets, premier, dernier)
    spaces: Vec<(usize, u32, u32)>,
    cid: HashMap<u32, u32>,
    text: HashMap<u32, String>,
    identity: bool,
}

const MAX_RANGE: u32 = 0xffff;

fn num(b: &[u8]) -> u32 {
    b.iter().take(4).fold(0, |v, c| v << 8 | *c as u32)
}
fn utf16(b: &[u8]) -> Option<String> {
    if b.len() == 1 {
        return char::from_u32(b[0] as u32).map(String::from);
    }
    let u: Vec<u16> = b.chunks_exact(2).map(|c| (c[0] as u16) << 8 | c[1] as u16).collect();
    String::from_utf16(&u).ok()
}

impl CMap {
    pub fn identity() -> CMap {
        CMap { spaces: vec![(2, 0, 0xffff)], identity: true, ..CMap::default() }
    }

    pub fn parse(d: &[u8]) -> CMap {
        let mut m = CMap::default();
        let mut args: Vec<Object> = vec![];
        for t in Tokens(Parser::new(d, 0)) {
            let op = match t {
                Token::Value(v) => {
                    args.push(v);
                    continue;
                }
                Token::Word(w) => w,
            };
            let s = |i: usize| match args.get(i) {
                Some(Object::Str(s)) => Some(&s[..]),
                _ => None,
            };
            let step = match op {
                b"endcidchar" | b"endbfchar" | b"endcodespacerange" => 2,
                b"endcidrange" | b"endbfrange" => 3,
                _ => {
                    args.clear();
                    continue;
                }
            };
            for i in (0..args.len() / step * step).step_by(step) {
                let Some(a) = s(i) else { continue };
                match op {
                    b"endcodespacerange" => {
                        if let Some(b) = s(i + 1) {
                            m.spaces.push((a.len().clamp(1, 4), num(a), num(b)));
                        }
                    }
                    b"endcidchar" => {
                        if let Some(c) = args[i + 1].as_int() {
                            m.cid.insert(num(a), c as u32);
                        }
                    }
                    b"endcidrange" => {
                        if let (Some(b), Some(c)) = (s(i + 1), args[i + 2].as_int()) {
                            for k in 0..=num(b).saturating_sub(num(a)).min(MAX_RANGE) {
                                m.cid.insert(num(a) + k, (c as u32).wrapping_add(k));
                            }
                        }
                    }
                    b"endbfchar" => {
                        if let Some(t) = s(i + 1).and_then(utf16) {
                            m.text.insert(num(a), t);
                        }
                    }
                    _ => {
                        let Some(b) = s(i + 1) else { continue };
                        for k in 0..=num(b).saturating_sub(num(a)).min(MAX_RANGE) {
                            let t = match &args[i + 2] {
                                Object::Array(l) => match l.get(k as usize) {
                                    Some(Object::Str(s)) => utf16(s),
                                    _ => break,
                                },
                                Object::Str(s) => utf16(s).and_then(|t| {
                                    let mut c: Vec<char> = t.chars().collect();
                                    let last = c.pop()?;
                                    c.push(char::from_u32(last as u32 + k)?);
                                    Some(c.into_iter().collect())
                                }),
                                _ => break,
                            };
                            if let Some(t) = t {
                                m.text.insert(num(a) + k, t);
                            }
                        }
                    }
                }
            }
            args.clear();
        }
        m
    }

    /// Vrai si le CMap permet de lire des codes et d'en tirer des CID.
    pub fn usable(&self) -> bool {
        !self.spaces.is_empty() && (self.identity || !self.cid.is_empty())
    }

    pub fn codes(&self, s: &[u8]) -> Vec<u32> {
        let mut out = vec![];
        let mut i = 0;
        while i < s.len() {
            let hit = (1..=4usize.min(s.len() - i)).find(|&n| {
                let v = num(&s[i..i + n]);
                self.spaces.iter().any(|(l, a, b)| {
                    // Chaque octet doit être dans l'intervalle de son rang.
                    *l == n && (0..n).all(|k| {
                        let f = |x: &u32| x >> (8 * k) & 255;
                        (f(a)..=f(b)).contains(&f(&v))
                    })
                })
            });
            let n = hit.unwrap_or_else(|| self.spaces.iter().map(|s| s.0).min().unwrap_or(1)).min(s.len() - i);
            if hit.is_some() {
                out.push(num(&s[i..i + n]));
            }
            i += n;
        }
        out
    }

    pub fn cid(&self, code: u32) -> u32 {
        if self.identity { code } else { self.cid.get(&code).copied().unwrap_or(0) }
    }

    /// Texte du code, sauf s'il ne veut rien dire (nul, remplacement, usage privé).
    pub fn text(&self, code: u32) -> Option<&str> {
        self.text.get(&code).map(|s| &s[..]).filter(|t| meaningful(t))
    }
}

pub fn meaningful(t: &str) -> bool {
    !t.is_empty()
        && t.chars().all(|c| {
            !(c.is_control() && !c.is_whitespace())
                && !matches!(c as u32, 0xfffd | 0xfffe | 0xffff | 0xe000..=0xf8ff | 0xf0000..)
        })
}

/// Écrit un ToUnicode. `bytes` : longueur d'un code.
pub fn to_unicode<'a>(map: impl Iterator<Item = (u32, &'a str)>, bytes: usize) -> Vec<u8> {
    let w = bytes * 2;
    let lines: Vec<String> = map
        .map(|(c, t)| format!("<{c:0w$X}> <{}>\n", t.encode_utf16().map(|u| format!("{u:04X}")).collect::<String>()))
        .collect();
    let mut s = String::from("/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo <</Registry (Adobe) /Ordering (UCS) /Supplement 0>> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n");
    s += &format!("1 begincodespacerange\n<{}> <{}>\nendcodespacerange\n", "0".repeat(w), "F".repeat(w));
    for c in lines.chunks(100) {
        s += &format!("{} beginbfchar\n{}endbfchar\n", c.len(), c.concat());
    }
    s += "endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n";
    s.into_bytes()
}
