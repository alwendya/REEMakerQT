//! Modèle d'objets PDF et sérialisation.

#[derive(Debug, Clone, PartialEq)]
pub enum Object {
    Null,
    Bool(bool),
    Int(i64),
    /// Texte d'origine du réel, pour ne perdre aucune précision.
    Real(String),
    Str(Vec<u8>),
    Name(Vec<u8>),
    Array(Vec<Object>),
    Dict(Dict),
    Ref(u32),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Dict(pub Vec<(Vec<u8>, Object)>);

impl Dict {
    /// En cas de clé en double, la dernière l'emporte.
    pub fn get(&self, key: &str) -> Option<&Object> {
        self.0.iter().rev().find(|(k, _)| k == key.as_bytes()).map(|(_, v)| v)
    }
    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }
    pub fn set(&mut self, key: &str, value: Object) {
        self.remove(key);
        self.0.push((key.as_bytes().to_vec(), value));
    }
    pub fn remove(&mut self, key: &str) {
        self.0.retain(|(k, _)| k != key.as_bytes());
    }
    pub fn name(&self, key: &str) -> Option<&[u8]> {
        self.get(key).and_then(Object::as_name)
    }
    pub fn int(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(Object::as_int)
    }
    pub fn is_type(&self, t: &str) -> bool {
        self.name("Type") == Some(t.as_bytes())
    }
}

impl Object {
    pub fn name_of(s: &str) -> Object {
        Object::Name(s.as_bytes().to_vec())
    }
    pub fn as_name(&self) -> Option<&[u8]> {
        if let Object::Name(n) = self { Some(n) } else { None }
    }
    pub fn as_int(&self) -> Option<i64> {
        if let Object::Int(n) = self { Some(*n) } else { None }
    }
    pub fn as_ref(&self) -> Option<u32> {
        if let Object::Ref(n) = self { Some(*n) } else { None }
    }
    pub fn as_dict(&self) -> Option<&Dict> {
        if let Object::Dict(d) = self { Some(d) } else { None }
    }
    pub fn as_array(&self) -> Option<&[Object]> {
        if let Object::Array(a) = self { Some(a) } else { None }
    }

    /// Appelle `f` pour chaque référence. `skip` permet d'ignorer des clés de dictionnaire.
    pub fn for_each_ref(&self, skip: &dyn Fn(&[u8]) -> bool, f: &mut dyn FnMut(u32)) {
        match self {
            Object::Ref(n) => f(*n),
            Object::Array(a) => a.iter().for_each(|o| o.for_each_ref(skip, f)),
            Object::Dict(d) => {
                for (k, v) in &d.0 {
                    if !skip(k) {
                        v.for_each_ref(skip, f)
                    }
                }
            }
            _ => {}
        }
    }

    /// `gen_of` donne la génération d'un objet existant, ou None : la référence devient alors `null`.
    pub fn write(&self, out: &mut Vec<u8>, gen_of: &dyn Fn(u32) -> Option<u16>) {
        match self {
            Object::Null => out.extend(b"null"),
            Object::Bool(b) => out.extend(if *b { &b"true"[..] } else { b"false" }),
            Object::Int(n) => out.extend(n.to_string().bytes()),
            Object::Real(s) => out.extend(s.bytes()),
            Object::Str(s) => {
                out.push(b'(');
                for &c in s {
                    match c {
                        b'(' | b')' | b'\\' => out.extend([b'\\', c]),
                        b'\r' => out.extend(b"\\r"),
                        b'\n' => out.extend(b"\\n"),
                        _ => out.push(c),
                    }
                }
                out.push(b')');
            }
            Object::Name(n) => write_name(n, out),
            Object::Array(a) => {
                out.push(b'[');
                for (i, o) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(b' ');
                    }
                    o.write(out, gen_of);
                }
                out.push(b']');
            }
            Object::Dict(d) => {
                out.extend(b"<<");
                for (k, v) in &d.0 {
                    write_name(k, out);
                    out.push(b' ');
                    v.write(out, gen_of);
                    out.push(b'\n');
                }
                out.extend(b">>");
            }
            Object::Ref(n) => match gen_of(*n) {
                Some(g) => out.extend(format!("{n} {g} R").bytes()),
                None => out.extend(b"null"),
            },
        }
    }
}

fn write_name(n: &[u8], out: &mut Vec<u8>) {
    out.push(b'/');
    for &c in n {
        if c <= b' ' || c >= 0x7f || c == b'#' || crate::parse::is_delim(c) {
            out.extend(format!("#{c:02X}").bytes());
        } else {
            out.push(c);
        }
    }
}
