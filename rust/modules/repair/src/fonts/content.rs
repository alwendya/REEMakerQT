//! Relevé des codes de caractères réellement affichés, police par police.
use crate::filters;
use crate::object::{Dict, Object};
use crate::parse::{is_delim, is_ws, Parser};
use crate::repair::Doc;
use std::collections::{HashMap, HashSet};

pub enum Token<'a> {
    Value(Object),
    Word(&'a [u8]),
}

/// Suite de valeurs et de mots-clés : contenu de page ou CMap.
pub struct Tokens<'a>(pub Parser<'a>);

impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;
    fn next(&mut self) -> Option<Token<'a>> {
        let p = &mut self.0;
        loop {
            p.skip_ws();
            if p.pos >= p.d.len() {
                return None;
            }
            let start = p.pos;
            if let Some(v) = p.value(0) {
                return Some(Token::Value(v));
            }
            p.pos = p.pos.max(start);
            let n = p.d[p.pos..].iter().take_while(|&&c| !is_ws(c) && !is_delim(c)).count();
            if n > 0 {
                p.pos += n;
                return Some(Token::Word(&p.d[p.pos - n..p.pos]));
            }
            p.pos += 1;
        }
    }
}

#[derive(Default)]
pub struct Usage {
    /// Police → chaînes affichées, bout à bout par opération.
    pub shown: HashMap<u32, HashSet<Vec<u8>>>,
    seen: HashSet<u32>,
}

pub fn stream(doc: &Doc, n: u32, file: &[u8]) -> Option<Vec<u8>> {
    let o = doc.objects.get(&n)?;
    filters::decode_all(o.dict()?, o.bytes(file)?, &|v| doc.resolve(v)).map(|r| r.0)
}

impl Usage {
    pub fn page(&mut self, doc: &Doc, page: u32, file: &[u8]) {
        let Some(p) = doc.dict(page) else { return };
        let res = sub(doc, p, "Resources");
        let mut body = vec![];
        if let Some(c) = p.get("Contents") {
            let parts = match doc.resolve(c) {
                Object::Array(a) => a,
                _ => vec![c.clone()],
            };
            for n in parts.iter().filter_map(|o| o.as_ref()) {
                body.extend(stream(doc, n, file).unwrap_or_default());
                body.push(b'\n');
            }
        }
        self.run(doc, &body, &res, file, 0);
        // Annotations : apparence normale, simple ou par état.
        let Some(Object::Array(annots)) = p.get("Annots").map(|a| doc.resolve(a)) else { return };
        for a in annots {
            let Object::Dict(a) = doc.resolve(&a) else { continue };
            let ap = sub(doc, &a, "AP");
            let Some(normal) = ap.get("N") else { continue };
            let mut refs = vec![normal.clone()];
            if let (Object::Dict(states), false) = (doc.resolve(normal), is_stream(doc, normal)) {
                refs.extend(states.0.into_iter().map(|s| s.1));
            }
            for r in refs.iter().filter_map(|r| r.as_ref()).filter(|r| is_stream(doc, &Object::Ref(*r))) {
                self.form(doc, r, &res, file, 0);
            }
        }
    }

    fn form(&mut self, doc: &Doc, n: u32, outer: &Dict, file: &[u8], depth: usize) {
        if depth > 12 || !self.seen.insert(n) {
            return;
        }
        let (Some(d), Some(body)) = (doc.dict(n), stream(doc, n, file)) else { return };
        let own = sub(doc, d, "Resources");
        self.run(doc, &body, if own.0.is_empty() { outer } else { &own }, file, depth + 1);
    }

    fn run(&mut self, doc: &Doc, body: &[u8], res: &Dict, file: &[u8], depth: usize) {
        let fonts = sub(doc, res, "Font");
        let xobjects = sub(doc, res, "XObject");
        for (_, p) in sub(doc, res, "Pattern").0 {
            if let Some(n) = p.as_ref().filter(|_| is_stream(doc, &p)) {
                self.form(doc, n, res, file, depth);
            }
        }
        for (_, g) in sub(doc, res, "ExtGState").0 {
            if let Object::Dict(g) = doc.resolve(&g) {
                if let Some(n) = sub(doc, &g, "SMask").get("G").and_then(|g| g.as_ref()) {
                    self.form(doc, n, res, file, depth);
                }
            }
        }
        let (mut font, mut invisible) = (None::<u32>, false);
        let mut saved = vec![];
        let mut args: Vec<Object> = vec![];
        let mut tokens = Tokens(Parser::new(body, 0));
        while let Some(t) = tokens.next() {
            let op = match t {
                Token::Value(v) => {
                    args.push(v);
                    continue;
                }
                Token::Word(w) => w,
            };
            match op {
                b"q" => saved.push((font, invisible)),
                b"Q" => (font, invisible) = saved.pop().unwrap_or((font, invisible)),
                b"Tf" => {
                    let name = args.iter().rev().find_map(|a| a.as_name());
                    font = name.and_then(|n| fonts.0.iter().rev().find(|f| f.0 == n)).and_then(|f| f.1.as_ref());
                    if let Some(f) = font {
                        self.char_procs(doc, f, res, file, depth);
                    }
                }
                // Modes 3 et 7 : texte caché, par exemple la couche de reconnaissance d'un scan.
                b"Tr" => invisible = matches!(args.last(), Some(Object::Int(3 | 7))),
                b"Tj" | b"'" | b"\"" | b"TJ" => {
                    if let (Some(f), false) = (font, invisible) {
                        let set = self.shown.entry(f).or_default();
                        match args.last() {
                            Some(Object::Str(s)) => {
                                set.insert(s.clone());
                            }
                            Some(Object::Array(a)) => set.extend(a.iter().filter_map(|o| match o {
                                Object::Str(s) => Some(s.clone()),
                                _ => None,
                            })),
                            _ => {}
                        }
                    }
                }
                b"Do" => {
                    let name = args.last().and_then(|a| a.as_name());
                    let x = name.and_then(|n| xobjects.0.iter().rev().find(|x| x.0 == n)).and_then(|x| x.1.as_ref());
                    if let Some(n) = x.filter(|n| doc.dict(*n).is_some_and(|d| d.name("Subtype") == Some(b"Form"))) {
                        self.form(doc, n, res, file, depth);
                    }
                }
                b"ID" => skip_inline_image(&mut tokens.0),
                _ => {}
            }
            args.clear();
        }
    }

    /// Les lettres d'une police Type 3 sont de petits dessins qui peuvent eux-mêmes contenir du texte.
    fn char_procs(&mut self, doc: &Doc, font: u32, res: &Dict, file: &[u8], depth: usize) {
        let Some(d) = doc.dict(font).filter(|d| d.name("Subtype") == Some(b"Type3")) else { return };
        if self.seen.insert(font) {
            let own = sub(doc, d, "Resources");
            for (_, p) in sub(doc, d, "CharProcs").0 {
                if let Some(body) = p.as_ref().and_then(|n| stream(doc, n, file)).filter(|_| depth < 12) {
                    self.run(doc, &body, if own.0.is_empty() { res } else { &own }, file, depth + 1);
                }
            }
        }
    }
}

fn skip_inline_image(p: &mut Parser) {
    let mut i = p.pos + 1;
    while i + 2 <= p.d.len() {
        let end = i + 2 == p.d.len() || is_ws(p.d[i + 2]);
        let text = p.d[(i + 2).min(p.d.len())..].iter().take(12).all(|c| c.is_ascii_graphic() || is_ws(*c) && *c != 0);
        if p.d[i..].starts_with(b"EI") && is_ws(p.d[i - 1]) && end && text {
            p.pos = i + 2;
            return;
        }
        i += 1;
    }
    p.pos = p.d.len();
}

pub fn is_stream(doc: &Doc, o: &Object) -> bool {
    o.as_ref().and_then(|n| doc.objects.get(&n)).is_some_and(|o| o.data.is_some())
}

/// Sous-dictionnaire, vide s'il manque.
pub fn sub(doc: &Doc, d: &Dict, key: &str) -> Dict {
    match d.get(key).map(|v| doc.resolve(v)) {
        Some(Object::Dict(d)) => d,
        _ => Dict::default(),
    }
}
