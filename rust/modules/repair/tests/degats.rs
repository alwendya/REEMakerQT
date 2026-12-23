//! Chaque dégât est appliqué à des PDF sains ; on contrôle le nombre de pages et l'honnêteté du bilan.
use pdf_repair::{diagnose, repair_bytes, repair_file, Code, Error, Report, Status};
use std::fs;
use std::path::PathBuf;

fn load(n: &str) -> Vec<u8> {
    fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(n)).unwrap()
}
fn find(d: &[u8], pat: &str) -> usize {
    d.windows(pat.len()).position(|w| w == pat.as_bytes()).unwrap_or_else(|| panic!("{pat} absent"))
}
fn rfind(d: &[u8], pat: &str) -> usize {
    d.windows(pat.len()).rposition(|w| w == pat.as_bytes()).unwrap_or_else(|| panic!("{pat} absent"))
}
/// Remplace partout, à longueur égale.
fn swap(d: &mut [u8], from: &str, to: &str) {
    assert_eq!(from.len(), to.len());
    let mut n = 0;
    for i in 0..=d.len() - from.len() {
        if d[i..].starts_with(from.as_bytes()) {
            d[i..i + to.len()].copy_from_slice(to.as_bytes());
            n += 1;
        }
    }
    assert!(n > 0, "{from} absent");
}
/// Efface l'objet qui contient `pat`.
fn erase_object(d: &mut [u8], pat: &str) {
    let i = find(d, pat);
    let s = rfind(&d[..i], " 0 obj");
    let s = d[..s].iter().rposition(|c| *c == b'\n').unwrap() + 1;
    let e = i + find(&d[i..], "endobj") + 6;
    d[s..e].fill(b' ');
}
fn fix(d: &[u8]) -> Report {
    let (out, r) = repair_bytes(d).unwrap();
    assert_eq!(diagnose(&out).unwrap().pages_recovered, r.pages_recovered);
    r
}
const ALL: [(&str, usize); 7] =
    [("texte.pdf", 8), ("objstm.pdf", 8), ("lineaire.pdf", 8), ("chiffre.pdf", 8), ("scan.pdf", 4), ("increment.pdf", 7), ("bureau.pdf", 7)];

#[test]
fn sain_rendu_a_l_identique() {
    for (f, n) in ALL {
        let d = load(f);
        let (out, r) = repair_bytes(&d).unwrap();
        assert_eq!((r.status, r.pages_recovered), (Status::Healthy, n), "{f}");
        assert!(out == d, "{f}");
    }
}

#[test]
fn startxref_faux() {
    for (f, n) in ALL {
        let mut d = load(f);
        let i = rfind(&d, "startxref") + 10;
        d[i] = b'7';
        let r = fix(&d);
        assert_eq!(r.pages_recovered, n, "{f}");
        assert!(r.has(Code::Xref), "{f}");
    }
}

#[test]
fn xref_et_trailer_absents() {
    for f in ["texte.pdf", "lineaire.pdf", "bureau.pdf", "scan.pdf"] {
        let mut d = load(f);
        d.truncate(rfind(&d, "trailer"));
        d.truncate(rfind(&d, "xref"));
        let r = fix(&d);
        assert_eq!(r.pages_recovered, ALL.iter().find(|x| x.0 == f).unwrap().1, "{f}");
    }
}

#[test]
fn trailer_absent() {
    let mut d = load("texte.pdf");
    swap(&mut d, "trailer", "       ");
    let r = fix(&d);
    assert_eq!((r.status, r.pages_recovered), (Status::Repaired, 8));
}

#[test]
fn troncature_annoncee() {
    let d = load("lineaire.pdf");
    let r = fix(&d[..d.len() / 2]);
    assert_eq!((r.status, r.pages_expected), (Status::Partial, Some(8)));
    assert!(r.pages_recovered >= 4 && r.has(Code::PagesLost) && r.has(Code::Truncated));
}

#[test]
fn longueurs_fausses() {
    let mut d = load("texte.pdf");
    // Un 9 devant chaque valeur : longueurs trop grandes de plusieurs milliers d'octets.
    while let Some(i) = d.windows(8).position(|w| w == b"/Length ") {
        d.splice(i..i + 8, *b"/Length\n9");
    }
    let r = fix(&d);
    assert_eq!((r.status, r.pages_recovered), (Status::Repaired, 8));
    assert!(r.has(Code::StreamLength));
}

#[test]
fn arbre_des_pages_perdu() {
    let mut d = load("texte.pdf");
    erase_object(&mut d, "/Kids");
    let r = fix(&d);
    assert_eq!((r.status, r.pages_recovered), (Status::Repaired, 8));
    erase_object(&mut d, "/Catalog");
    let r = fix(&d);
    assert_eq!((r.status, r.pages_recovered), (Status::Partial, 8));
    assert!(r.has(Code::Catalog));
}

#[test]
fn page_perdue_annoncee() {
    let mut d = load("lineaire.pdf");
    erase_object(&mut d, "/Type /Page ");
    let r = fix(&d);
    assert_eq!((r.status, r.pages_recovered, r.pages_expected), (Status::Partial, 7, Some(8)));
}

#[test]
fn transfert_en_mode_texte_annule() {
    for (f, n) in ALL {
        let d: Vec<u8> = load(f).iter().flat_map(|c| if *c == b'\n' { vec![b'\r', b'\n'] } else { vec![*c] }).collect();
        let r = fix(&d);
        assert_eq!(r.pages_recovered, n, "{f}");
        assert!(r.has(Code::TextConversion) && !r.has(Code::StreamData), "{f}: {r}");
    }
}

#[test]
fn irrecuperable_refuse() {
    assert!(matches!(diagnose(&[]), Err(Error::NotAPdf(_))));
    assert!(matches!(diagnose(&[0; 5000]), Err(Error::NotAPdf(_))));
    assert!(matches!(diagnose(b"ceci n'est pas un PDF"), Err(Error::NotAPdf(_))));
    let mangled = String::from_utf8_lossy(&load("bureau.pdf")).into_owned();
    assert!(matches!(diagnose(mangled.as_bytes()), Err(Error::Unreadable(_))));
    let mut d = load("chiffre.pdf");
    swap(&mut d, "trailer", "       ");
    assert!(matches!(diagnose(&d), Err(Error::Encrypted(_))));
}

#[test]
fn original_jamais_modifie() {
    let dir = std::env::temp_dir().join(format!("pdf-repair-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (a, b) = (dir.join("été abîmé.pdf"), dir.join("réparé.pdf"));
    let d = load("texte.pdf");
    let d = &d[..d.len() - 300];
    fs::write(&a, d).unwrap();
    assert!(matches!(repair_file(&a, &a, true), Err(Error::SameFile)));
    repair_file(&a, &b, false).unwrap();
    assert!(matches!(repair_file(&a, &b, false), Err(Error::OutputExists)));
    repair_file(&a, &b, true).unwrap();
    assert!(fs::read(&a).unwrap() == d);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2, "fichier temporaire oublié");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn police_reparee_avec_ses_dessins() {
    // Aucune police installée n'est nécessaire.
    let r = fix(&load("polices/tables_absentes.pdf"));
    assert_eq!(r.status, Status::Repaired, "{r}");
    assert!(r.has(Code::Font) && r.to_string().contains("ses propres dessins"), "{r}");
    let (out, _) = repair_bytes(&load("polices/tables_absentes.pdf")).unwrap();
    assert_eq!(diagnose(&out).unwrap().status, Status::Healthy);
}

#[test]
fn police_remplacee_et_nommee() {
    for f in ["polices/cmap_absent.pdf", "polices/non_incorporee.pdf"] {
        let (out, r) = repair_bytes(&load(f)).unwrap();
        if r.status == Status::Partial {
            assert!(r.to_string().contains("aucune police installée") || r.to_string().contains("sans police de remplacement"), "{f} : {r}");
            continue; // ordinateur sans police compatible
        }
        assert!(r.to_string().contains("remplacée par"), "{f} : {r}");
        assert_eq!(diagnose(&out).unwrap().status, Status::Healthy, "{f}");
    }
}

#[test]
fn police_au_sens_perdu_signalee() {
    let r = diagnose(&load("polices/sens_perdu.pdf")).unwrap();
    assert_eq!(r.status, Status::Partial);
    assert!(!r.pages[0].intact && r.to_string().contains("correspondance entre codes et lettres est perdue"), "{r}");
}

/// Entrées hostiles : ni plantage, ni sortie structurellement fausse.
#[test]
fn robustesse() {
    let rounds: u64 = std::env::var("ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(20);
    let mut s = std::env::var("SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(0x9E37_79B9_7F4A_7C15u64);
    let mut rnd = move |n: usize| {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        (s % n.max(1) as u64) as usize
    };
    let mut nested = b"%PDF-1.4\n1 0 obj\n".to_vec();
    nested.extend(b"[<</A".repeat(200_000));
    let _ = repair_bytes(&nested);
    for i in 0..rounds {
        let fonts = ["polices/cmap_absent.pdf", "polices/tables_absentes.pdf", "polices/non_incorporee.pdf"];
        for f in ALL.iter().map(|x| x.0).chain(fonts) {
            let mut d = load(f);
            for _ in 0..1 + rnd(12) {
                let (p, n) = (rnd(d.len()), rnd(400));
                let e = (p + n).min(d.len());
                match rnd(6) {
                    0 => d[p] = rnd(256) as u8,
                    1 => { d.drain(p..e); }
                    2 => { let c = d[p..e].to_vec(); let q = rnd(d.len()); d.splice(q..q, c); }
                    3 => d[p..e].fill(0),
                    4 => if let Some(k) = d[p..].iter().position(|c| c.is_ascii_digit()) { d[p + k] = b'0' + rnd(10) as u8 },
                    _ => if rnd(8) == 0 { d.truncate(p.max(100)) },
                }
            }
            if let Err(Error::Verification(m)) = repair_bytes(&d) {
                let p = std::env::temp_dir().join(format!("echec-{i}-{}", f.replace('/', "-")));
                fs::write(&p, &d).unwrap();
                panic!("{m} : {}", p.display());
            }
        }
    }
}
