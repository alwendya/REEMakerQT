//! Décodage tolérant des filtres nécessaires à la vérification et au sauvetage des flux.
use crate::object::{Dict, Object};
use crate::parse::is_ws;
use flate2::{Decompress, FlushDecompress, Status};
use std::io::Write;

/// Garde-fou contre les bombes de décompression.
pub const MAX_DECODED: usize = 1 << 30;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Inflate {
    Complete,
    /// Tout a été lu mais la somme de contrôle ne correspond pas.
    BadChecksum,
    Partial,
    TooBig,
}

/// Décompresse autant que possible. Sans `keep`, vérifie seulement.
pub fn inflate(data: &[u8], keep: bool) -> (Vec<u8>, Inflate) {
    if data.iter().all(|&c| is_ws(c)) {
        return (vec![], Inflate::Complete);
    }
    let lead = data.iter().take(2).take_while(|&&c| c == b'\r' || c == b'\n').count();
    let data = &data[lead..];
    let zlib = data.len() >= 2 && data[0] & 0x0f == 8 && (data[0] as u32 * 256 + data[1] as u32) % 31 == 0;
    if zlib {
        return raw_inflate(&data[2..], keep, true);
    }
    // En-tête zlib abîmé : on essaie juste après, puis dès le début.
    let a = raw_inflate(data.get(2..).unwrap_or(&[]), true, true);
    let b = raw_inflate(data, true, false);
    let (out, _) = if a.1 == Inflate::Complete || a.0.len() >= b.0.len() { a } else { b };
    let st = if out.is_empty() { Inflate::Partial } else { Inflate::BadChecksum };
    (out, st)
}

fn raw_inflate(data: &[u8], keep: bool, checksum: bool) -> (Vec<u8>, Inflate) {
    let mut z = Decompress::new(false);
    let mut buf = vec![0u8; 64 * 1024];
    let mut out = vec![];
    let (mut a, mut b) = (1u32, 0u32);
    loop {
        let (i0, o0) = (z.total_in() as usize, z.total_out());
        let r = z.decompress(&data[i0..], &mut buf, FlushDecompress::None);
        let n = (z.total_out() - o0) as usize;
        for chunk in buf[..n].chunks(5552) {
            for &c in chunk {
                a += c as u32;
                b += a;
            }
            a %= 65521;
            b %= 65521;
        }
        if keep {
            out.extend_from_slice(&buf[..n]);
        }
        if z.total_out() as usize > MAX_DECODED {
            return (out, Inflate::TooBig);
        }
        match r {
            Ok(Status::StreamEnd) => {
                let tail = &data[z.total_in() as usize..];
                let ok = !checksum || tail.len() < 4 || tail[..4] == (b << 16 | a).to_be_bytes();
                return (out, if ok { Inflate::Complete } else { Inflate::BadChecksum });
            }
            Ok(_) if n > 0 || z.total_in() as usize > i0 => {}
            _ => return (out, Inflate::Partial),
        }
    }
}

pub fn deflate(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).expect("écriture en mémoire");
    e.finish().expect("écriture en mémoire")
}

pub fn ascii85(data: &[u8]) -> (Vec<u8>, bool) {
    let mut out = vec![];
    let mut g: Vec<u32> = vec![];
    let data = data.strip_prefix(b"<~").unwrap_or(data);
    let mut ended = false;
    for &c in data {
        match c {
            b'~' => {
                ended = true;
                break;
            }
            b'z' if g.is_empty() => out.extend([0; 4]),
            b'!'..=b'u' => {
                g.push((c - b'!') as u32);
                if g.len() == 5 {
                    out.extend(g.iter().fold(0u32, |v, d| v.wrapping_mul(85).wrapping_add(*d)).to_be_bytes());
                    g.clear();
                }
            }
            c if is_ws(c) => {}
            _ => break,
        }
    }
    if g.len() > 1 {
        let n = g.len();
        g.resize(5, 84);
        let v = g.iter().fold(0u32, |v, d| v.wrapping_mul(85).wrapping_add(*d));
        out.extend(&v.to_be_bytes()[..n - 1]);
    }
    (out, ended)
}

pub fn asciihex(data: &[u8]) -> (Vec<u8>, bool) {
    let end = data.iter().position(|&c| c == b'>');
    let h: Vec<u8> =
        data[..end.unwrap_or(data.len())].iter().filter_map(|&c| (c as char).to_digit(16).map(|v| v as u8)).collect();
    (h.chunks(2).map(|c| c[0] << 4 | c.get(1).copied().unwrap_or(0)).collect(), end.is_some())
}

/// Liste des filtres (nom, paramètres). `resolve` suit les références.
pub fn chain(d: &Dict, resolve: &dyn Fn(&Object) -> Object) -> Vec<(Vec<u8>, Dict)> {
    let list = |k: &str| match d.get(k).map(resolve) {
        Some(Object::Array(a)) => a.iter().map(resolve).collect(),
        Some(Object::Null) | None => vec![],
        Some(o) => vec![o],
    };
    let parms = list("DecodeParms");
    list("Filter")
        .iter()
        .enumerate()
        .filter_map(|(i, f)| {
            let n: &[u8] = match f.as_name()? {
                b"Fl" => b"FlateDecode",
                b"A85" => b"ASCII85Decode",
                b"AHx" => b"ASCIIHexDecode",
                b"DCT" => b"DCTDecode",
                n => n,
            };
            Some((n.to_vec(), parms.get(i).and_then(Object::as_dict).cloned().unwrap_or_default()))
        })
        .collect()
}

/// Retire le CR ajouté devant chaque LF par un transfert en mode texte.
pub fn undo_crlf(d: &[u8]) -> Vec<u8> {
    d.iter().enumerate().filter(|(i, c)| !(**c == b'\r' && d.get(i + 1) == Some(&b'\n'))).map(|(_, c)| *c).collect()
}

/// Vrai si aucun LF n'est seul. Un fichier binaire intact en contient toujours.
pub fn looks_crlf(d: &[u8]) -> bool {
    let mut n = 0;
    memchr::memchr_iter(b'\n', d).all(|i| {
        n += 1;
        i > 0 && d[i - 1] == b'\r'
    }) && n >= 20
}

/// La conversion inverse a pu retirer un vrai CR : on le remet là où la somme de contrôle redevient juste.
pub fn restore_cr(d: &[u8], missing: usize) -> Option<Vec<u8>> {
    let lf: Vec<usize> = memchr::memchr_iter(b'\n', d).collect();
    if missing != 1 || lf.len() * d.len() > 400_000_000 {
        return None;
    }
    lf.into_iter().find_map(|i| {
        let mut t = d.to_vec();
        t.insert(i, b'\r');
        (inflate(&t, false).1 == Inflate::Complete).then_some(t)
    })
}

/// Annule un prédicteur PNG (flux xref et flux d'objets).
pub fn unpredict(data: Vec<u8>, p: &Dict) -> Vec<u8> {
    if p.int("Predictor").unwrap_or(1) < 10 {
        return data;
    }
    let g = |k, def| p.int(k).unwrap_or(def).clamp(1, 1 << 20) as usize;
    let bits = g("Colors", 1).min(64) * g("BitsPerComponent", 8).min(32);
    let bpp = bits.div_ceil(8);
    let row = (bits * g("Columns", 1)).div_ceil(8);
    let mut prev = vec![0u8; row];
    let mut out = Vec::with_capacity(data.len());
    for line in data.chunks(row + 1) {
        let mut cur = line[1..].to_vec();
        cur.resize(row, 0);
        for i in 0..row {
            let l = if i >= bpp { cur[i - bpp] } else { 0 };
            let (u, ul) = (prev[i], if i >= bpp { prev[i - bpp] } else { 0 });
            let add = match line[0] {
                1 => l,
                2 => u,
                3 => ((l as u16 + u as u16) / 2) as u8,
                4 => {
                    let p = l as i32 + u as i32 - ul as i32;
                    let (a, b, c) = ((p - l as i32).abs(), (p - u as i32).abs(), (p - ul as i32).abs());
                    if a <= b && a <= c { l } else if b <= c { u } else { ul }
                }
                _ => 0,
            };
            cur[i] = cur[i].wrapping_add(add);
        }
        out.extend(&cur[..line.len() - 1]);
        prev = cur;
    }
    out
}

/// Décodage complet pour les flux de structure. None si un filtre n'est pas géré.
pub fn decode_all(d: &Dict, raw: &[u8], resolve: &dyn Fn(&Object) -> Object) -> Option<(Vec<u8>, Inflate)> {
    let mut data = raw.to_vec();
    let mut st = Inflate::Complete;
    for (f, p) in chain(d, resolve) {
        match &f[..] {
            b"FlateDecode" => {
                let r = inflate(&data, true);
                if r.1 != Inflate::Complete {
                    st = r.1;
                }
                data = unpredict(r.0, &p);
            }
            b"ASCII85Decode" => data = ascii85(&data).0,
            b"ASCIIHexDecode" => data = asciihex(&data).0,
            _ => return None,
        }
    }
    Some((data, st))
}
