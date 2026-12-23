//! Vérification et sauvetage du contenu des flux.
use crate::filters::{self, Inflate};
use crate::object::{Dict, Object};
use crate::jpeg::{self, Verdict};
use memchr::memmem;

pub enum Check {
    Ok,
    Fixed { dict: Dict, data: Vec<u8>, /// Rien du contenu d'origine n'est exploitable.
        useless: bool, message: String },
}

pub fn check(d: &Dict, raw: &[u8], cut: bool, is_content: bool, resolve: &dyn Fn(&Object) -> Object) -> Check {
    let chain = filters::chain(d, resolve);
    let cut_msg = |what: &str| if cut { format!("{what} interrompu par la fin du fichier") } else { format!("{what} endommagé") };
    // ASCII85/ASCIIHex éventuels, puis Flate.
    let k = chain.iter().take_while(|(f, _)| matches!(&f[..], b"ASCII85Decode" | b"ASCIIHexDecode")).count();
    let next = chain.get(k).map(|f| &f.0[..]);

    if next == Some(b"FlateDecode") {
        let mut buf = vec![];
        for (i, (f, _)) in chain[..k].iter().enumerate() {
            let src = if i == 0 { raw } else { &buf };
            buf = if f == b"ASCII85Decode" { filters::ascii85(src).0 } else { filters::asciihex(src).0 };
        }
        let src = if k == 0 { raw } else { &buf[..] };
        let (_, st) = filters::inflate(src, false);
        if matches!(st, Inflate::Complete | Inflate::TooBig) {
            return Check::Ok;
        }
        let rebuilt = |mut out: Vec<u8>, useless: bool, message: String| {
            let mut nd = d.clone();
            let rest = &chain[k..];
            let parms = &rest[0].1;
            if k + 1 == chain.len() {
                pad_image(d, parms, &mut out, resolve);
            }
            nd.remove("Filter");
            nd.remove("DecodeParms");
            if rest.len() == 1 {
                nd.set("Filter", Object::name_of("FlateDecode"));
                if !parms.0.is_empty() {
                    nd.set("DecodeParms", Object::Dict(parms.clone()));
                }
            } else {
                nd.set("Filter", Object::Array(rest.iter().map(|f| Object::Name(f.0.clone())).collect()));
                nd.set("DecodeParms", Object::Array(rest.iter().map(|f| Object::Dict(f.1.clone())).collect()));
            }
            Check::Fixed { dict: nd, data: filters::deflate(&out), useless, message }
        };
        let (mut out, st) = filters::inflate(src, true);
        if out.is_empty() {
            let mut nd = d.clone();
            nd.remove("Filter");
            nd.remove("DecodeParms");
            pad_image(d, &chain[k].1, &mut out, resolve);
            if !out.is_empty() {
                return rebuilt(out, true, "image illisible, remplacée par du blanc".into());
            }
            return Check::Fixed { dict: nd, data: vec![], useless: true, message: "flux compressé illisible, contenu perdu".into() };
        }
        if st == Inflate::BadChecksum {
            // En-tête zlib détruit : ce qui a été lu est sans doute du bruit.
            let head = src.iter().position(|&c| c != b'\r' && c != b'\n').map_or(src, |i| &src[i..]);
            let noise = head.len() < 2 || head[0] & 0x0f != 8 || (head[0] as u32 * 256 + head[1] as u32) % 31 != 0;
            return rebuilt(out, noise, "flux décompressé en entier mais somme de contrôle fausse, contenu à vérifier".into());
        }
        let n = out.len();
        if is_content {
            // On coupe après la dernière instruction complète.
            let keep = out.iter().rposition(|&c| c == b'\n' || c == b'\r').map_or(n, |i| i + 1);
            out.truncate(keep);
        }
        return rebuilt(out, false, format!("{}, {n} octets décompressés sauvés", cut_msg("flux compressé")));
    }

    if next == Some(b"DCTDecode") {
        let mut data = raw.to_vec();
        for (f, _) in &chain[..k] {
            data = if f == b"ASCII85Decode" { filters::ascii85(&data).0 } else { filters::asciihex(&data).0 };
        }
        let verdict = jpeg::verify(&data);
        let ended = memmem::rfind(&data, &[0xff, 0xd9]).is_some();
        if verdict == Verdict::Good || (verdict == Verdict::Unknown && ended) {
            return Check::Ok;
        }
        let message = if !data.starts_with(&[0xff, 0xd8]) {
            "début de l'image JPEG endommagé".into()
        } else if !ended {
            data.extend([0xff, 0xd9]);
            cut_msg("image JPEG") + ", le bas peut manquer"
        } else {
            "image JPEG endommagée, une partie peut être décalée ou mal colorée".into()
        };
        let mut nd = d.clone();
        if k > 0 {
            nd.set("Filter", Object::Array(chain[k..].iter().map(|f| Object::Name(f.0.clone())).collect()));
            nd.set("DecodeParms", Object::Array(chain[k..].iter().map(|f| Object::Dict(f.1.clone())).collect()));
        }
        return Check::Fixed { dict: nd, data, useless: false, message };
    }
    if cut {
        return Check::Fixed { dict: d.clone(), data: raw.to_vec(), useless: false, message: cut_msg("flux") };
    }
    Check::Ok
}

/// Complète une image incomplète à la taille attendue, sinon Acrobat peut refuser toute la page.
fn pad_image(d: &Dict, parms: &Dict, out: &mut Vec<u8>, resolve: &dyn Fn(&Object) -> Object) {
    if d.name("Subtype") != Some(b"Image") {
        return;
    }
    let int = |k: &str| d.get(k).map(resolve).and_then(|v| v.as_int()).filter(|v| (1..=100_000).contains(v)).map(|v| v as usize);
    let (Some(w), Some(h)) = (int("Width"), int("Height")) else { return };
    let mask = d.get("ImageMask") == Some(&Object::Bool(true));
    let (n, white) = if mask { (1, 0xff) } else {
        let cs = d.get("ColorSpace").map(resolve);
        let arr = cs.as_ref().and_then(|c| c.as_array());
        let name = arr.and_then(|a| a.first()).or(cs.as_ref()).and_then(|o| o.as_name());
        match name {
            Some(b"DeviceGray" | b"CalGray") => (1, 0xff),
            Some(b"DeviceRGB" | b"CalRGB") => (3, 0xff),
            Some(b"Lab") => (3, 0),
            Some(b"DeviceCMYK") => (4, 0),
            Some(b"Indexed" | b"Separation") => (1, 0),
            Some(b"DeviceN") => match arr.and_then(|a| a.get(1)).map(resolve) {
                Some(Object::Array(a)) => (a.len(), 0),
                _ => return,
            },
            Some(b"ICCBased") => match arr.and_then(|a| a.get(1)).map(resolve).and_then(|o| o.as_dict().and_then(|d| d.int("N"))) {
                Some(4) => (4, 0),
                Some(n @ (1 | 3)) => (n as usize, 0xff),
                _ => return,
            },
            _ => return,
        }
    };
    let bpc = if mask { 1 } else { int("BitsPerComponent").unwrap_or(8) };
    let row = (w * n * bpc).div_ceil(8);
    let png = parms.int("Predictor").unwrap_or(1) >= 10;
    let line = row + png as usize;
    if line * h > filters::MAX_DECODED {
        return;
    }
    while out.len() < line * h {
        let at = out.len() % line;
        out.push(if png && at == 0 { 0 } else { white });
    }
}
