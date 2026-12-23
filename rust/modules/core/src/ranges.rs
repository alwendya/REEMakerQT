//! Syntaxe des plages de pages : `1-3,5,8-fin`, `fin-1` (ordre inverse),
//! `paires`, `impaires`, `tout`. Les numéros commencent à 1 à l'écrit, et à 0
//! dans les valeurs renvoyées.

use anyhow::{bail, ensure, Result};

fn endpoint(text: &str, count: u32) -> Result<u32> {
    let text = text.trim();
    if matches!(text.to_lowercase().as_str(), "fin" | "end" | "z") {
        return Ok(count);
    }
    let Ok(n) = text.parse::<u32>() else {
        bail!("« {text} » n'est pas un numéro de page");
    };
    ensure!(
        (1..=count).contains(&n),
        "la page {n} n'existe pas : le document a {count} page(s)"
    );
    Ok(n)
}

/// Développe une expression en indices de pages (base 0), dans l'ordre écrit.
pub fn parse(expr: &str, count: u32) -> Result<Vec<u32>> {
    ensure!(count > 0, "le document ne contient aucune page");
    let mut pages = Vec::new();
    for item in expr.split(',').map(str::trim) {
        match item.to_lowercase().as_str() {
            "" => bail!("plage vide dans « {expr} »"),
            "tout" | "all" => pages.extend(0..count),
            "impaires" | "odd" => pages.extend((0..count).step_by(2)),
            "paires" | "even" => pages.extend((1..count).step_by(2)),
            _ => match item.split_once('-') {
                None => pages.push(endpoint(item, count)? - 1),
                Some((a, b)) => {
                    let a = if a.trim().is_empty() { 1 } else { endpoint(a, count)? };
                    let b = if b.trim().is_empty() { count } else { endpoint(b, count)? };
                    if a <= b {
                        pages.extend(a - 1..b);
                    } else {
                        pages.extend((b - 1..a).rev());
                    }
                }
            },
        }
    }
    Ok(pages)
}

/// Écrit des indices (base 0) sous la forme la plus courte : `1-3,5`.
pub fn format(pages: &[u32]) -> String {
    let mut out = Vec::new();
    let mut i = 0;
    while i < pages.len() {
        let start = i;
        while i + 1 < pages.len() && pages[i + 1] == pages[i] + 1 {
            i += 1;
        }
        out.push(if start == i {
            (pages[i] + 1).to_string()
        } else {
            format!("{}-{}", pages[start] + 1, pages[i] + 1)
        });
        i += 1;
    }
    out.join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_form() {
        assert_eq!(parse("1-3, 5", 9).unwrap(), [0, 1, 2, 4]);
        assert_eq!(parse("8-fin", 9).unwrap(), [7, 8]);
        assert_eq!(parse("8-", 9).unwrap(), [7, 8]);
        assert_eq!(parse("-2", 9).unwrap(), [0, 1]);
        assert_eq!(parse("fin-7", 9).unwrap(), [8, 7, 6]);
        assert_eq!(parse("paires", 5).unwrap(), [1, 3]);
        assert_eq!(parse("impaires", 5).unwrap(), [0, 2, 4]);
        assert_eq!(parse("tout,1", 2).unwrap(), [0, 1, 0]);
    }

    #[test]
    fn rejects_bad_input() {
        for bad in ["", "0", "10", "1,,2", "a", "1-10", "1-2-3"] {
            assert!(parse(bad, 9).is_err(), "{bad}");
        }
    }

    #[test]
    fn formats_compactly() {
        assert_eq!(format(&[0, 1, 2, 4]), "1-3,5");
        assert_eq!(format(&[2, 1]), "3,2");
        assert_eq!(format(&[]), "");
    }
}
