//! Analyseur syntaxique tolérant : il rend toujours ce qu'il a pu lire et lève `broken` en cas d'anomalie.
use crate::object::{Dict, Object};

const MAX_DEPTH: usize = 100;

pub fn is_ws(c: u8) -> bool {
    matches!(c, 0 | 9 | 10 | 12 | 13 | 32)
}
pub fn is_delim(c: u8) -> bool {
    matches!(c, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}
fn is_regular(c: u8) -> bool {
    !is_ws(c) && !is_delim(c)
}

pub struct Parser<'a> {
    pub d: &'a [u8],
    pub pos: usize,
    pub broken: bool,
}

impl<'a> Parser<'a> {
    pub fn new(d: &'a [u8], pos: usize) -> Self {
        Parser { d, pos: pos.min(d.len()), broken: false }
    }
    fn peek(&self) -> Option<u8> {
        self.d.get(self.pos).copied()
    }
    pub fn at(&self, s: &[u8]) -> bool {
        self.d[self.pos..].starts_with(s)
    }
    pub fn skip_ws(&mut self) {
        while let Some(c) = self.peek() {
            if is_ws(c) {
                self.pos += 1;
            } else if c == b'%' {
                while self.peek().is_some_and(|c| c != b'\n' && c != b'\r') {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }
    /// Entier non signé, sans avancer en cas d'échec.
    pub fn uint(&mut self) -> Option<u64> {
        let s = self.pos;
        let mut v: u64 = 0;
        while let Some(c @ b'0'..=b'9') = self.peek() {
            v = v.saturating_mul(10).saturating_add((c - b'0') as u64);
            self.pos += 1;
        }
        (self.pos > s).then_some(v)
    }
    /// En-tête « N G obj » à la position courante.
    pub fn obj_header(&mut self) -> Option<(u32, u16)> {
        let s = self.pos;
        let r = (|| {
            let n = self.uint()?;
            self.skip_ws();
            let g = self.uint()?;
            self.skip_ws();
            if !self.at(b"obj") {
                return None;
            }
            self.pos += 3;
            Some((u32::try_from(n).ok()?, u16::try_from(g).ok()?))
        })();
        if r.is_none() {
            self.pos = s;
        }
        r
    }

    /// None : fin des données, mot-clé ou délimiteur fermant (non consommé).
    pub fn value(&mut self, depth: usize) -> Option<Object> {
        self.skip_ws();
        match self.peek()? {
            b'/' => Some(Object::Name(self.name())),
            b'(' => Some(Object::Str(self.string())),
            b'<' if self.at(b"<<") => {
                if depth >= MAX_DEPTH {
                    self.broken = true;
                    return None;
                }
                Some(Object::Dict(self.dict(depth)))
            }
            b'<' => Some(Object::Str(self.hex())),
            b'[' => {
                if depth >= MAX_DEPTH {
                    self.broken = true;
                    return None;
                }
                self.pos += 1;
                let mut a = vec![];
                loop {
                    self.skip_ws();
                    match self.peek() {
                        Some(b']') => {
                            self.pos += 1;
                            break;
                        }
                        None => {
                            self.broken = true;
                            break;
                        }
                        _ => match self.value(depth + 1) {
                            Some(o) => a.push(o),
                            None => {
                                self.broken = true;
                                break;
                            }
                        },
                    }
                }
                Some(Object::Array(a))
            }
            b'0'..=b'9' | b'+' | b'-' | b'.' => self.number(),
            _ => {
                for (k, o) in [(&b"true"[..], Object::Bool(true)), (b"false", Object::Bool(false)), (b"null", Object::Null)] {
                    if self.at(k) && !self.d.get(self.pos + k.len()).is_some_and(|&c| is_regular(c)) {
                        self.pos += k.len();
                        return Some(o);
                    }
                }
                None
            }
        }
    }

    fn number(&mut self) -> Option<Object> {
        let s = self.pos;
        // Un nouvel objet commence ici : la structure en cours n'a pas été refermée.
        if self.obj_header().is_some() {
            self.pos = s;
            self.broken = true;
            return None;
        }
        if let Some(n) = self.uint() {
            let after = self.pos;
            self.skip_ws();
            if self.pos > after && self.uint().is_some_and(|g| g <= 65535) {
                self.skip_ws();
                if self.at(b"R") && !self.d.get(self.pos + 1).is_some_and(|&c| is_regular(c)) {
                    self.pos += 1;
                    return Some(u32::try_from(n).map(Object::Ref).unwrap_or(Object::Null));
                }
            }
            self.pos = s;
        }
        while self.peek().is_some_and(|c| matches!(c, b'0'..=b'9' | b'+' | b'-' | b'.')) {
            self.pos += 1;
        }
        let t = std::str::from_utf8(&self.d[s..self.pos]).unwrap_or("0");
        if let Ok(i) = t.parse::<i64>() {
            return Some(Object::Int(i));
        }
        if t.parse::<f64>().is_ok() {
            return Some(Object::Real(t.to_string()));
        }
        // Nombres mal formés comme « --5 » ou « 12-3 ».
        let neg = t.starts_with('-');
        let core: String = t.trim_start_matches(['-', '+']).chars().take_while(|c| *c != '-' && *c != '+').collect();
        Some(match core.parse::<f64>() {
            Ok(_) => Object::Real(format!("{}{}", if neg { "-" } else { "" }, core)),
            Err(_) => Object::Int(0),
        })
    }

    fn name(&mut self) -> Vec<u8> {
        self.pos += 1;
        let mut n = vec![];
        while let Some(c) = self.peek().filter(|&c| is_regular(c)) {
            self.pos += 1;
            if c == b'#' {
                let h = self.d.get(self.pos..self.pos + 2).and_then(|h| Some(hexval(h[0])? << 4 | hexval(h[1])?));
                if let Some(v) = h {
                    n.push(v);
                    self.pos += 2;
                    continue;
                }
            }
            n.push(c);
        }
        n
    }

    fn hex(&mut self) -> Vec<u8> {
        self.pos += 1;
        let mut digits = vec![];
        loop {
            match self.peek() {
                Some(b'>') => {
                    self.pos += 1;
                    break;
                }
                Some(c) if hexval(c).is_some() => digits.push(hexval(c).unwrap()),
                Some(c) if is_ws(c) => {}
                _ => {
                    self.broken = true;
                    break;
                }
            }
            self.pos += 1;
        }
        digits.chunks(2).map(|c| c[0] << 4 | c.get(1).copied().unwrap_or(0)).collect()
    }

    fn string(&mut self) -> Vec<u8> {
        let start = self.pos + 1;
        let (s, end, closed) = read_string(self.d, start, self.d.len());
        // Une chaîne non fermée avalerait les objets suivants.
        let raw = &self.d[start..end];
        let stop = memchr::memmem::find(raw, b"endobj");
        if closed && stop.is_none() {
            self.pos = end;
            return s;
        }
        self.broken = true;
        let limit = start + stop.unwrap_or(raw.len());
        let cut = self.d[start..limit].iter().position(|&c| c == b'\n' || c == b'\r').map_or(limit, |i| start + i);
        let (s, end, _) = read_string(self.d, start, cut);
        self.pos = end;
        s
    }

    fn dict(&mut self, depth: usize) -> Dict {
        self.pos += 2;
        let mut d = Dict::default();
        loop {
            self.skip_ws();
            let Some(c) = self.peek() else {
                self.broken = true;
                return d;
            };
            if self.at(b">>") {
                self.pos += 2;
                return d;
            }
            if c == b'/' {
                let k = self.name();
                match self.value(depth + 1) {
                    Some(v) => d.0.push((k, v)),
                    None => {
                        if self.at(b">>") {
                            continue;
                        }
                        self.broken = true;
                        if self.peek().is_none_or(is_regular) || depth + 1 >= MAX_DEPTH {
                            return d;
                        }
                        self.pos += 1;
                    }
                }
            } else {
                self.broken = true;
                if self.value(depth + 1).is_none() {
                    if self.peek().is_none_or(is_regular) || depth + 1 >= MAX_DEPTH {
                        return d;
                    }
                    self.pos += 1;
                }
            }
        }
    }
}

fn hexval(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|v| v as u8)
}

/// Rend (contenu, position après la chaîne, chaîne correctement fermée).
fn read_string(d: &[u8], mut i: usize, end: usize) -> (Vec<u8>, usize, bool) {
    let mut out = vec![];
    let mut depth = 1;
    while i < end {
        let c = d[i];
        i += 1;
        match c {
            b'(' => {
                depth += 1;
                out.push(c);
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return (out, i, true);
                }
                out.push(c);
            }
            b'\\' if i < end => {
                let e = d[i];
                i += 1;
                match e {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' => out.push(8),
                    b'f' => out.push(12),
                    b'\r' => {
                        if i < end && d[i] == b'\n' {
                            i += 1
                        }
                    }
                    b'\n' => {}
                    b'0'..=b'7' => {
                        let mut v = (e - b'0') as u32;
                        for _ in 0..2 {
                            if i < end && (b'0'..=b'7').contains(&d[i]) {
                                v = v * 8 + (d[i] - b'0') as u32;
                                i += 1;
                            }
                        }
                        out.push(v as u8);
                    }
                    _ => out.push(e),
                }
            }
            // Une fin de ligne brute vaut \n quelle que soit sa forme.
            b'\r' => {
                if i < end && d[i] == b'\n' {
                    i += 1
                }
                out.push(b'\n');
            }
            _ => out.push(c),
        }
    }
    (out, i, false)
}
