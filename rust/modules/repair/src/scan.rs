//! Lecture du fichier sans se fier à la table xref : on retrouve chaque « N G obj » dans les octets.
use crate::object::{Dict, Object};
use crate::parse::{is_ws, Parser};
use memchr::memmem;
use std::collections::HashMap;
use std::ops::Range;

/// Limite d'Acrobat ; au-delà le numéro est lui-même corrompu.
pub const MAX_NUM: u32 = 8_388_607;

#[derive(Debug, Clone)]
pub enum Data {
    Raw(Range<usize>),
    Owned(Vec<u8>),
}

#[derive(Debug, Clone)]
pub struct Indirect {
    pub num: u32,
    pub gen: u16,
    /// Position (objet ou flux conteneur, rang dans le conteneur).
    pub at: (usize, usize),
    pub container: Option<u32>,
    pub obj: Object,
    pub data: Option<Data>,
    pub broken: bool,
    pub no_endobj: bool,
    pub bad_length: bool,
    /// Longueur annoncée par /Length, si elle est lisible.
    pub length: Option<i64>,
    /// Le fichier s'arrête avant la fin du flux.
    pub cut: bool,
}

impl Indirect {
    pub fn new(num: u32, obj: Object, data: Option<Vec<u8>>) -> Self {
        Indirect {
            num, gen: 0, at: (usize::MAX, num as usize), container: None, obj,
            data: data.map(Data::Owned), broken: false, no_endobj: false, bad_length: false, length: None, cut: false,
        }
    }
    pub fn bytes<'a>(&'a self, file: &'a [u8]) -> Option<&'a [u8]> {
        self.data.as_ref().map(|d| match d {
            Data::Raw(r) => &file[r.clone()],
            Data::Owned(v) => &v[..],
        })
    }
    pub fn dict(&self) -> Option<&Dict> {
        self.obj.as_dict()
    }
}

pub struct Scan {
    pub objects: Vec<Indirect>,
    pub trailers: Vec<(usize, Dict)>,
}

/// Remonte de « obj » vers le début de « N G obj ».
fn header_start(d: &[u8], obj: usize) -> Option<usize> {
    let back = |mut i: usize, f: &dyn Fn(u8) -> bool| {
        while i > 0 && f(d[i - 1]) {
            i -= 1;
        }
        i
    };
    let digit = |c: u8| c.is_ascii_digit();
    let g_end = back(obj, &is_ws);
    let g = back(g_end, &digit);
    let n_end = back(g, &is_ws);
    let n = back(n_end, &digit);
    (g < g_end && n_end < g && n < n_end).then_some(n)
}

pub fn scan(d: &[u8]) -> Scan {
    let find_obj = memmem::Finder::new(b"obj");
    // Objets entiers simples, utilisés comme /Length indirect.
    let mut ints: HashMap<u32, i64> = HashMap::new();
    for i in find_obj.find_iter(d) {
        let mut p = Parser::new(d, i + 3);
        p.skip_ws();
        if let Some(v) = p.uint() {
            p.skip_ws();
            if p.at(b"endobj") {
                if let Some((n, _)) = header_start(d, i).and_then(|s| Parser::new(d, s).obj_header()) {
                    ints.insert(n, v.min(i64::MAX as u64) as i64);
                }
            }
        }
    }

    let encrypted = memmem::find(d, b"/Encrypt").is_some();
    let mut objects = vec![];
    let mut covered: Vec<Range<usize>> = vec![];
    let mut pos = 0;
    while let Some(i) = find_obj.find(&d[pos..]).map(|i| i + pos) {
        pos = i + 3;
        if d.get(i + 3).is_some_and(|c| c.is_ascii_alphabetic()) {
            continue;
        }
        let Some(start) = header_start(d, i) else { continue };
        let Some((num, gen)) = Parser::new(d, start).obj_header() else { continue };
        if num == 0 || num > MAX_NUM {
            continue;
        }
        let mut p = Parser::new(d, i + 3);
        let value = p.value(0);
        let mut o = Indirect {
            num, gen, at: (start, 0), container: None, broken: p.broken || value.is_none(),
            obj: value.unwrap_or(Object::Null), data: None, no_endobj: false, bad_length: false, length: None, cut: false,
        };
        p.skip_ws();
        if p.at(b"stream") && o.dict().is_some() {
            p.pos += 6;
            while matches!(d.get(p.pos), Some(b' ' | b'\t')) {
                p.pos += 1;
            }
            if p.at(b"\r\n") {
                p.pos += 2;
            } else if p.at(b"\n") || p.at(b"\r") {
                p.pos += 1;
            }
            let len = match o.dict().and_then(|x| x.get("Length")) {
                Some(Object::Int(n)) => Some(*n),
                Some(Object::Ref(r)) => ints.get(r).copied(),
                _ => None,
            };
            let has_len_ref = o.dict().and_then(|x| x.get("Length")).is_some_and(|l| l.as_ref().is_some());
            let (end, good) = stream_end(d, p.pos, len, encrypted);
            o.length = len;
            let mut no_endstream = false;
            o.bad_length = !good && (len.is_some() || !has_len_ref);
            o.cut = end.is_none();
            let r = p.pos..end.unwrap_or(d.len());
            p.pos = r.end;
            o.data = Some(Data::Raw(r));
            p.skip_ws();
            if p.at(b"endstream") {
                p.pos += 9;
            } else {
                no_endstream = true;
            }
            // Le contenu d'un flux ne doit pas être pris pour des objets.
            pos = p.pos;
            o.no_endobj = no_endstream;
        } else if !o.broken {
            pos = p.pos;
        }
        p.skip_ws();
        if p.at(b"endobj") {
            p.pos += 6;
            pos = pos.max(p.pos);
        } else {
            o.no_endobj = true;
        }
        if pos >= d.len() && o.no_endobj && o.data.is_none() {
            o.broken = true;
        }
        covered.push(start..pos);
        objects.push(o);
    }

    let mut trailers = vec![];
    for i in memmem::find_iter(d, b"trailer") {
        let k = covered.partition_point(|r| r.start <= i);
        if k > 0 && covered[k - 1].contains(&i) {
            continue;
        }
        if let Some(Object::Dict(t)) = Parser::new(d, i + 7).value(0) {
            trailers.push((i, t));
        }
    }
    for o in &objects {
        if let Some(x) = o.dict().filter(|x| x.is_type("XRef")) {
            trailers.push((o.at.0, x.clone()));
        }
    }
    trailers.sort_by_key(|t| t.0);
    Scan { objects, trailers }
}

/// Fin des données du flux (None : jamais trouvée) et validité de la longueur annoncée.
fn stream_end(d: &[u8], start: usize, len: Option<i64>, encrypted: bool) -> (Option<usize>, bool) {
    if let Some(e) = len.and_then(|l| usize::try_from(l).ok()).and_then(|l| start.checked_add(l)).filter(|e| *e <= d.len()) {
        let mut q = e;
        while q < d.len() && is_ws(d[q]) {
            q += 1;
        }
        if d[q..].starts_with(b"endstream") || d[q..].starts_with(b"endobj") {
            return (Some(e), true);
        }
    }
    let es = memmem::find(&d[start..], b"endstream").map(|i| start + i);
    // endstream absent : un « endobj » suivi d'un autre objet marque la fin.
    let window = &d[start..es.unwrap_or(d.len())];
    let eo = memmem::find_iter(window, b"endobj").map(|i| start + i).find(|&i| {
        let mut p = Parser::new(d, i + 6);
        p.skip_ws();
        p.pos >= d.len() || p.at(b"xref") || p.at(b"trailer") || p.at(b"startxref") || p.obj_header().is_some()
    });
    let Some(mut e) = eo.or(es) else { return (None, false) };
    // En AES la taille est un multiple de 16 : l'octet final n'est alors pas une fin de ligne.
    if encrypted && (e - start) % 16 == 0 {
        return (Some(e), false);
    }
    if e > start && d[e - 1] == b'\n' {
        e -= 1;
    }
    if e > start && d[e - 1] == b'\r' {
        e -= 1;
    }
    (Some(e), false)
}
