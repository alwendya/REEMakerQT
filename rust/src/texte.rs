//! Travaux sur le texte. Chaque opération est décrite par ses paramètres :
//! l'interface se construit toute seule à partir de [`OPERATIONS`].

use anyhow::{anyhow, bail, Result};
use base64::Engine;
use fancy_regex::Regex as RegexAvancee;
use regex::Regex;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

/// Paramètre demandé à l'utilisateur. Les textes, options, etc. sont lus dans
/// [`Reglages`] dans leur ordre de déclaration.
pub enum Param {
    Nombre(&'static str, usize),
    Texte(&'static str, &'static str),
    Option(&'static str, bool),
    Choix(&'static str, &'static [&'static str]),
}

#[derive(Clone, Default, Debug)]
pub struct Reglages {
    pub nombre: usize,
    pub choix: usize,
    pub textes: Vec<String>,
    pub options: Vec<bool>,
}

pub struct Operation {
    pub groupe: &'static str,
    pub nom: &'static str,
    pub params: &'static [Param],
    pub f: fn(&str, &Reglages) -> Result<String>,
}

impl Operation {
    pub fn reglages(&self) -> Reglages {
        let mut r = Reglages::default();
        for p in self.params {
            match p {
                Param::Nombre(_, n) => r.nombre = *n,
                Param::Texte(_, t) => r.textes.push(t.to_string()),
                Param::Option(_, b) => r.options.push(*b),
                Param::Choix(..) => {}
            }
        }
        r
    }
}

const FINS: &[&str] = &["LF (Unix)", "CRLF (Windows)", "CR (ancien Mac)"];
const CASSE: Param = Param::Option("Respecter la casse", false);

macro_rules! op {
    ($g:expr, $n:expr, [$($p:expr),*], $f:expr) => {
        Operation { groupe: $g, nom: $n, params: &[$($p),*], f: $f }
    };
}

pub static OPERATIONS: &[Operation] = &[
    op!("Casse", "MAJUSCULES", [], |t, _| Ok(t.to_uppercase())),
    op!("Casse", "minuscules", [], |t, _| Ok(t.to_lowercase())),
    op!("Casse", "Inverser la casse", [], |t, _| Ok(t.chars().flat_map(|c| if c.is_uppercase() { c.to_lowercase().collect::<Vec<_>>() } else { c.to_uppercase().collect() }).collect())),
    op!("Casse", "Majuscule à chaque mot", [], |t, _| Ok(Regex::new(MOT)?.replace_all(t, |m: &regex::Captures| initiale(&m[0])).into_owned())),
    op!("Casse", "Majuscule à chaque phrase", [], |t, _| Ok(phrases(t))),
    op!("Casse", "Inverser le texte", [], |t, _| Ok(t.graphemes(true).rev().collect())),
    op!("Casse", "Retirer les accents", [], |t, _| Ok(sans_accents(t))),
    op!("Mise en forme", "Retirer les espaces autour du texte", [], |t, _| Ok(t.trim().into())),
    op!("Mise en forme", "Retirer les espaces autour des lignes", [], |t, _| par_ligne(t, |l| l.trim().into())),
    op!("Mise en forme", "Réduire les espaces multiples", [], |t, _| Ok(serrer(t))),
    op!("Mise en forme", "Normaliser les espaces", [], |t, _| Ok(serrer(t.trim()))),
    op!("Mise en forme", "Tabulations vers espaces", [Param::Nombre("Espaces par tabulation", 4)], |t, r| Ok(t.replace('\t', &" ".repeat(r.nombre)))),
    op!("Mise en forme", "Espaces vers tabulations", [Param::Nombre("Espaces par tabulation", 4)], |t, r| Ok(t.replace(&" ".repeat(r.nombre.max(1)), "\t"))),
    op!("Mise en forme", "Couper les lignes longues", [Param::Nombre("Largeur", 80), Param::Option("Couper les mots trop longs", false)], |t, r| Ok(couper(t, r.nombre.max(1), r.options[0]))),
    op!("Mise en forme", "Ajouter un retrait", [Param::Nombre("Espaces", 4)], |t, r| par_ligne(t, |l| " ".repeat(r.nombre) + l)),
    op!("Mise en forme", "Réduire le retrait", [Param::Nombre("Espaces", 4)], |t, r| par_ligne(t, |l| {
        let n = l.bytes().take(r.nombre).take_while(|b| *b == b' ').count();
        l[n..].into()
    })),
    op!("Mise en forme", "Aligner", [Param::Choix("Alignement", &["Gauche", "Droite", "Centre", "Justifié"]), Param::Nombre("Largeur", 80)], |t, r| par_ligne(t, |l| aligner(l, r.choix, r.nombre))),
    op!("Nettoyage", "Retirer les lignes vides", [], |t, _| Ok(lignes(t).filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join("\n"))),
    op!("Nettoyage", "Retirer les doublons", [Param::Option("Garder la première occurrence", true), CASSE], |t, r| Ok(dedoublonner(t, r.options[0], r.options[1]))),
    op!("Nettoyage", "Retirer les caractères non imprimables", [], |t, _| Ok(t.chars().filter(|c| !matches!(c, '\0'..='\x08' | '\x0B' | '\x0C' | '\x0E'..='\x1F' | '\x7F')).collect())),
    op!("Nettoyage", "Convertir les fins de ligne", [Param::Choix("Fin de ligne", FINS)], |t, r| Ok(lignes(t).collect::<Vec<_>>().join(fin(r.choix)))),
    op!("Nettoyage", "Terminer par une fin de ligne", [Param::Choix("Fin de ligne", FINS)], |t, r| {
        let s = lignes(t).collect::<Vec<_>>().join(fin(r.choix));
        Ok(if s.ends_with(fin(r.choix)) { s } else { s + fin(r.choix) })
    }),
    op!("Lignes", "Découper en lignes", [Param::Texte("Séparateur", ";"), Param::Option("Garder les éléments vides", false), CASSE, Param::Option("Retirer les espaces autour", true), Param::Option("Garder le séparateur", false)], decouper),
    op!("Lignes", "Réunir en une ligne", [Param::Texte("Relier par", "")], |t, r| Ok(lignes(t).collect::<Vec<_>>().join(&r.textes[0]))),
    op!("Lignes", "Trier", [Param::Option("Ordre croissant", true), Param::Option("Retirer les doublons", false), Param::Option("Tri naturel (2 avant 10)", true), CASSE], trier),
    op!("Lignes", "Ajouter à chaque ligne", [Param::Texte("Texte", ""), Param::Choix("Position", &["Au début", "À la fin"]), Param::Option("Garder les lignes vides", true)], |t, r| {
        Ok(filtrer_vides(t, r.options[0]).map(|l| if r.choix == 0 { format!("{}{l}", r.textes[0]) } else { format!("{l}{}", r.textes[0]) }).collect::<Vec<_>>().join("\n"))
    }),
    op!("Lignes", "Retirer des caractères", [Param::Nombre("Nombre de caractères", 1), Param::Choix("Position", &["Au début", "À la fin"]), Param::Option("Garder les lignes vides", true)], |t, r| {
        Ok(filtrer_vides(t, r.options[0]).map(|l| {
            let n = l.chars().count();
            if r.choix == 0 { l.chars().skip(r.nombre).collect::<String>() } else { l.chars().take(n.saturating_sub(r.nombre)).collect() }
        }).collect::<Vec<_>>().join("\n"))
    }),
    op!("Recherche", "Remplacer", [Param::Texte("Rechercher", ""), Param::Texte("Remplacer par", ""), CASSE, Param::Option("Mot entier", false)], |t, r| {
        if r.textes[0].is_empty() {
            bail!("indiquez le texte à rechercher");
        }
        let mut m = regex::escape(&r.textes[0]);
        if r.options[1] {
            m = format!(r"\b{m}\b");
        }
        let re = regex::RegexBuilder::new(&m).case_insensitive(!r.options[0]).build()?;
        Ok(re.replace_all(t, regex::NoExpand(&r.textes[1])).into_owned())
    }),
    op!("Recherche", "Remplacer par expression régulière", [Param::Texte("Expression", ""), Param::Texte(r"Remplacer par (\1, \2 : groupes)", ""), CASSE], |t, r| {
        let re = RegexAvancee::new(&format!("(?m{}){}", if r.options[0] { "" } else { "i" }, r.textes[0])).map_err(|e| anyhow!("expression incorrecte : {e}"))?;
        let par = Regex::new(r"\\(\d)")?.replace_all(&r.textes[1].replace('$', "$$"), "$${$1}").replace(r"\n", "\n").replace(r"\t", "\t");
        Ok(re.try_replacen(t, 0, par.as_str()).map_err(|e| anyhow!("recherche impossible : {e}"))?.into_owned())
    }),
    op!("Extraction", "Adresses e-mail", [], |t, _| extraire(t, r"(?i)[A-Z0-9._%+\-]+@[A-Z0-9.\-]+\.[A-Z]{2,}")),
    op!("Extraction", "Adresses web", [], |t, _| extraire(t, r#"(?i)(?:https?|ftp)://[^\s<>"']+"#)),
    op!("Extraction", "Numéros de téléphone", [], |t, _| extraire(t, r"\+?\d[\d\t ().\-]{6,}\d")),
    op!("Extraction", "Texte sans balises HTML", [], |t, _| Ok(Regex::new("<[^>]+>")?.replace_all(t, "").into_owned())),
    op!("Extraction", "Statistiques", [Param::Nombre("Mots les plus fréquents", 10)], |t, r| Ok(statistiques(t, r.nombre))),
    op!("Encodage", "Vers Base64", [], |t, _| Ok(base64::engine::general_purpose::STANDARD.encode(t))),
    op!("Encodage", "Depuis Base64", [], |t, _| {
        let net: String = t.chars().filter(|c| !c.is_whitespace()).collect();
        let o = base64::engine::general_purpose::STANDARD.decode(net).map_err(|e| anyhow!("ce n'est pas du Base64 : {e}"))?;
        Ok(String::from_utf8_lossy(&o).into_owned())
    }),
    op!("Encodage", "Empreinte MD5", [], |t, _| { use md5::Digest; Ok(hexa(&md5::Md5::digest(t))) }),
    op!("Encodage", "Empreinte SHA-1", [], |t, _| { use sha1::Digest; Ok(hexa(&sha1::Sha1::digest(t))) }),
];

const MOT: &str = r"\p{L}[\p{L}\p{Mn}\p{Nd}_]*";

fn hexa(o: &[u8]) -> String {
    o.iter().map(|b| format!("{b:02x}")).collect()
}

fn lignes(t: &str) -> impl Iterator<Item = String> {
    t.replace("\r\n", "\n").replace('\r', "\n").split('\n').map(String::from).collect::<Vec<_>>().into_iter()
}

fn filtrer_vides(t: &str, garder: bool) -> impl Iterator<Item = String> {
    lignes(t).filter(move |l| garder || !l.is_empty())
}

fn par_ligne(t: &str, f: impl Fn(&str) -> String) -> Result<String> {
    Ok(lignes(t).map(|l| f(&l)).collect::<Vec<_>>().join("\n"))
}

fn fin(i: usize) -> &'static str {
    ["\n", "\r\n", "\r"][i.min(2)]
}

fn initiale(m: &str) -> String {
    let mut c = m.chars();
    c.next().map(|i| i.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn phrases(t: &str) -> String {
    let (mut s, mut debut, mut point) = (String::with_capacity(t.len()), true, false);
    for c in t.chars() {
        if debut && c.is_alphabetic() {
            s.extend(c.to_uppercase());
            debut = false;
        } else {
            s.push(c);
        }
        if matches!(c, '.' | '!' | '?') {
            point = true;
        } else if c.is_whitespace() {
            debut |= std::mem::take(&mut point);
        } else {
            point = false;
        }
    }
    s
}

pub fn sans_accents(t: &str) -> String {
    t.nfd().filter(|c| !unicode_normalization::char::is_combining_mark(*c)).nfc().collect()
}

fn serrer(t: &str) -> String {
    let mut s = String::with_capacity(t.len());
    let mut prec = false;
    for c in t.chars() {
        let espace = c.is_whitespace() && !matches!(c, '\n' | '\r');
        if !espace {
            s.push(c);
        } else if !prec {
            s.push(' ');
        }
        prec = espace;
    }
    s
}

fn couper(t: &str, large: usize, forcer: bool) -> String {
    let mut sortie: Vec<String> = Vec::new();
    for l in lignes(t) {
        if l.chars().count() <= large {
            sortie.push(l);
            continue;
        }
        let mut cour = String::new();
        for mot in l.split_whitespace() {
            let n = mot.chars().count();
            if n > large && forcer {
                if !cour.is_empty() {
                    sortie.push(std::mem::take(&mut cour));
                }
                let c: Vec<char> = mot.chars().collect();
                sortie.extend(c.chunks(large).map(|c| c.iter().collect::<String>()));
            } else if cour.is_empty() {
                cour = mot.into();
            } else if cour.chars().count() + 1 + n <= large {
                cour = format!("{cour} {mot}");
            } else {
                sortie.push(std::mem::replace(&mut cour, mot.into()));
            }
        }
        if !cour.is_empty() {
            sortie.push(cour);
        }
    }
    sortie.join("\n")
}

fn aligner(l: &str, mode: usize, large: usize) -> String {
    let n = l.chars().count();
    if n >= large || mode == 0 {
        return l.into();
    }
    let reste = large - n;
    match mode {
        1 => " ".repeat(reste) + l,
        2 => " ".repeat(reste / 2) + l,
        _ => {
            let mots: Vec<&str> = l.split_whitespace().collect();
            if mots.len() < 2 {
                return l.trim().into();
            }
            let espaces = large - mots.iter().map(|m| m.chars().count()).sum::<usize>();
            let (base, extra) = (espaces / (mots.len() - 1), espaces % (mots.len() - 1));
            let mut s = String::new();
            for (i, m) in mots.iter().enumerate() {
                s += m;
                if i + 1 < mots.len() {
                    s += &" ".repeat(base + usize::from(i < extra));
                }
            }
            s
        }
    }
}

fn dedoublonner(t: &str, premiere: bool, casse: bool) -> String {
    let mut v: Vec<String> = lignes(t).collect();
    if !premiere {
        v.reverse();
    }
    let mut vus = HashSet::new();
    v.retain(|l| vus.insert(if casse { l.clone() } else { l.to_lowercase() }));
    if !premiere {
        v.reverse();
    }
    v.join("\n")
}

fn decouper(t: &str, r: &Reglages) -> Result<String> {
    let sep = r.textes[0].replace(r"\n", "\n").replace(r"\t", "\t");
    let (vides, casse, rogner, garder) = (r.options[0], r.options[1], r.options[2], r.options[3]);
    let mut parts = vec![String::new()];
    if sep.is_empty() {
        parts[0] = t.into();
    } else {
        let re = regex::RegexBuilder::new(&regex::escape(&sep)).case_insensitive(!casse).build()?;
        let mut pos = 0;
        for m in re.find_iter(t) {
            parts.last_mut().expect("partie").push_str(&t[pos..m.start()]);
            parts.push(if garder { m.as_str().into() } else { String::new() });
            pos = m.end();
        }
        parts.last_mut().expect("partie").push_str(&t[pos..]);
    }
    let v: Vec<String> = parts.iter().flat_map(|p| lignes(p)).map(|l| if rogner { l.trim().to_string() } else { l }).filter(|l| vides || !l.is_empty()).collect();
    Ok(v.join("\n"))
}

/// Compare comme un dictionnaire français : les accents ne départagent que
/// des mots identiques. `naturel` compare les nombres par leur valeur.
fn comparer(a: &str, b: &str, naturel: bool, casse: bool) -> Ordering {
    let cle = |t: &str| sans_accents(&t.to_lowercase());
    let (x, y): (Vec<char>, Vec<char>) = (cle(a).chars().collect(), cle(b).chars().collect());
    let (mut i, mut j) = (0, 0);
    let nombre = |v: &[char], i: &mut usize| {
        while *i < v.len() && v[*i] == '0' {
            *i += 1;
        }
        let d = *i;
        while *i < v.len() && v[*i].is_ascii_digit() {
            *i += 1;
        }
        v[d..*i].to_vec()
    };
    let mut o = Ordering::Equal;
    while o == Ordering::Equal && i < x.len() && j < y.len() {
        if naturel && x[i].is_ascii_digit() && y[j].is_ascii_digit() {
            let (n, m) = (nombre(&x, &mut i), nombre(&y, &mut j));
            o = n.len().cmp(&m.len()).then_with(|| n.cmp(&m));
        } else {
            o = x[i].is_alphanumeric().cmp(&y[j].is_alphanumeric()).then(x[i].cmp(&y[j]));
            i += 1;
            j += 1;
        }
    }
    o.then((x.len() - i).cmp(&(y.len() - j))).then_with(|| a.to_lowercase().cmp(&b.to_lowercase())).then_with(|| if casse { b.cmp(a) } else { Ordering::Equal })
}

fn trier(t: &str, r: &Reglages) -> Result<String> {
    let (croissant, unique, naturel, casse) = (r.options[0], r.options[1], r.options[2], r.options[3]);
    let mut v: Vec<String> = lignes(t).collect();
    v.sort_by(|a, b| {
        let o = comparer(a, b, naturel, casse);
        if croissant { o } else { o.reverse() }
    });
    if unique {
        v.dedup_by(|a, b| comparer(a, b, naturel, casse) == Ordering::Equal);
    }
    Ok(v.join("\n"))
}

fn extraire(t: &str, motif: &str) -> Result<String> {
    let mut vus = HashSet::new();
    let v: Vec<&str> = Regex::new(motif)?.find_iter(t).map(|m| m.as_str()).filter(|m| vus.insert(*m)).collect();
    Ok(if v.is_empty() { "Aucun résultat".into() } else { v.join("\n") })
}

fn statistiques(t: &str, nb: usize) -> String {
    let mut freq: HashMap<String, usize> = HashMap::new();
    let mut mots = 0;
    if let Ok(re) = Regex::new(MOT) {
        for m in re.find_iter(t) {
            mots += 1;
            *freq.entry(m.as_str().to_lowercase()).or_default() += 1;
        }
    }
    let mut v: Vec<_> = freq.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let l = if t.is_empty() { 0 } else { lignes(t).count() };
    let mut s = format!("Mots : {mots}\nCaractères : {}\nLignes : {l}\n\nMots les plus fréquents\n", t.graphemes(true).count());
    v.iter().take(nb).for_each(|(m, n)| s += &format!("{m} : {n}\n"));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn essai(nom: &str, t: &str, f: impl Fn(&mut Reglages)) -> String {
        let o = OPERATIONS.iter().find(|o| o.nom == nom).expect(nom);
        let mut r = o.reglages();
        f(&mut r);
        (o.f)(t, &r).unwrap()
    }

    #[test]
    fn operations() {
        assert_eq!(essai("Majuscule à chaque mot", "l'été est là", |_| ()), "L'Été Est Là");
        assert_eq!(essai("Majuscule à chaque phrase", "un. deux ? trois", |_| ()), "Un. Deux ? Trois");
        assert_eq!(essai("Inverser le texte", "ae\u{301}b", |_| ()), "be\u{301}a");
        assert_eq!(essai("Retirer les accents", "Évènement çà", |_| ()), "Evenement ca");
        assert_eq!(essai("Couper les lignes longues", "aaa bbb cccccc", |r| { r.nombre = 4; r.options[0] = true }), "aaa\nbbb\ncccc\ncc");
        assert_eq!(essai("Aligner", "a b c", |r| { r.choix = 3; r.nombre = 8 }), "a   b  c");
        assert_eq!(essai("Retirer les doublons", "a\nb\nA", |r| r.options[0] = false), "b\nA");
        assert_eq!(essai("Trier", "é10\nf\né2\nz", |_| ()), "é2\né10\nf\nz");
        assert_eq!(essai("Découper en lignes", "a; b;;c", |_| ()), "a\nb\nc");
        assert_eq!(essai("Découper en lignes", "a;b", |r| r.options[3] = true), "a\n;b");
        assert_eq!(essai("Remplacer", "Test tester $1", |r| { r.textes = vec!["test".into(), "$1".into()]; r.options[1] = true }), "$1 tester $1");
        assert_eq!(essai("Remplacer par expression régulière", "ab12", |r| r.textes = vec![r"([a-z]+)(\d+)".into(), r"\2-\1$".into()]), "12-ab$");
        assert_eq!(essai("Depuis Base64", &essai("Vers Base64", "œuf", |_| ()), |_| ()), "œuf");
        assert_eq!(essai("Empreinte MD5", "abc", |_| ()), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(essai("Adresses e-mail", "a@b.fr, a@b.fr c@d.com", |_| ()), "a@b.fr\nc@d.com");
        assert_eq!(essai("Retirer des caractères", "éab\nc", |_| ()), "ab\n");
        assert_eq!(essai("Espaces vers tabulations", "        x", |_| ()), "\t\tx");
        assert_eq!(essai("Réduire le retrait", "      x", |_| ()), "  x");
    }

    #[test]
    fn expression_incorrecte() {
        let o = OPERATIONS.iter().find(|o| o.nom.ends_with("régulière")).unwrap();
        let mut r = o.reglages();
        r.textes[0] = "(".into();
        assert!((o.f)("x", &r).is_err());
    }
}
