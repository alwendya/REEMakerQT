//! Règles de Windows sur les noms de fichiers.

use std::cmp::Ordering;
use std::path::Path;

/// Windows ne distingue pas les majuscules : deux noms de même clé désignent
/// le même fichier.
pub fn key(name: &str) -> String {
    name.chars()
        .map(|c| {
            let mut upper = c.to_uppercase();
            match (upper.next(), upper.next()) {
                (Some(u), None) => u,
                _ => c,
            }
        })
        .collect()
}

pub fn path_key(path: &Path) -> String {
    key(&path.to_string_lossy())
}

/// Nom et extension. L'extension suit le dernier point, comme pour Windows ;
/// un point en première position n'en marque pas.
pub fn split(name: &str) -> (&str, Option<&str>) {
    match name.rfind('.') {
        Some(at) if at > 0 && at + 1 < name.len() => (&name[..at], Some(&name[at + 1..])),
        _ => (name, None),
    }
}

/// Raison pour laquelle Windows refuserait ce nom.
pub fn forbidden(name: &str) -> Option<String> {
    // « .pdf » : il ne reste que l'extension.
    let only_extension = name.starts_with('.') && !name[1..].contains('.');
    if only_extension || split(name).0.trim().is_empty() {
        return Some("Le nom serait vide".into());
    }
    if let Some(c) = name.chars().find(|c| r#"<>:"/\|?*"#.contains(*c)) {
        return Some(format!("Caractère interdit par Windows : « {c} »"));
    }
    if name.chars().any(|c| (c as u32) < 32) {
        return Some("Caractère invisible interdit par Windows".into());
    }
    if name.ends_with([' ', '.']) {
        return Some("Un nom ne peut pas finir par un espace ou un point".into());
    }
    let device = name.split('.').next().unwrap_or(name).trim_end().to_uppercase();
    let numbered = |prefix| {
        device.strip_prefix(prefix).is_some_and(|n: &str| {
            let mut chars = n.chars();
            matches!((chars.next(), chars.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
        })
    };
    if matches!(&*device, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") || numbered("COM") || numbered("LPT") {
        return Some(format!("« {device} » est un nom réservé par Windows"));
    }
    (utf16_len(name) > 255).then(|| "Nom trop long (255 caractères au plus)".into())
}

pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Ordre de l'Explorateur : « page 2 » avant « page 10 ».
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (ka, kb) = (key(a), key(b));
    let (mut x, mut y) = (ka.as_str(), kb.as_str());
    loop {
        let (Some(cx), Some(cy)) = (x.chars().next(), y.chars().next()) else {
            return x.len().cmp(&y.len()).then_with(|| a.cmp(b));
        };
        if cx.is_ascii_digit() && cy.is_ascii_digit() {
            let (nx, rx) = digits(x);
            let (ny, ry) = digits(y);
            let order = nx.len().cmp(&ny.len()).then_with(|| nx.cmp(ny));
            if order.is_ne() {
                return order;
            }
            (x, y) = (rx, ry);
        } else if cx != cy {
            return cx.cmp(&cy);
        } else {
            (x, y) = (&x[cx.len_utf8()..], &y[cy.len_utf8()..]);
        }
    }
}

/// Nombre en tête du texte, sans ses zéros de gauche, et la suite.
fn digits(text: &str) -> (&str, &str) {
    let end = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    (text[..end].trim_start_matches('0'), &text[end..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_what_windows_refuses() {
        for bad in ["", " ", ".pdf", "a:b.pdf", "a?.pdf", "a\tb", "fin.", "fin ", "CON", "con.txt", "Aux .pdf", "COM1.a", "lpt².x"] {
            assert!(forbidden(bad).is_some(), "{bad:?}");
        }
        for good in ["a.pdf", "console.txt", "COM10.pdf", "COM.pdf", ".git.txt", "été à l'œuvre (1).pdf", "a..pdf"] {
            assert_eq!(forbidden(good), None, "{good:?}");
        }
        assert!(forbidden(&"é".repeat(256)).is_some());
        assert_eq!(forbidden(&"é".repeat(255)), None);
    }

    #[test]
    fn natural_order() {
        let mut v = ["p10", "P2", "p1", "p02", "été", "p"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["p", "p1", "P2", "p02", "p10", "été"]);
    }

    #[test]
    fn splits() {
        assert_eq!(split("a.tar.gz"), ("a.tar", Some("gz")));
        assert_eq!(split(".gitignore"), (".gitignore", None));
        assert_eq!(split("a."), ("a.", None));
    }
}
