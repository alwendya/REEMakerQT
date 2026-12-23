//! Tests du moteur. Les PDF produits restent dans `target/essais` pour examen.

use reemaker::canvas::Couleur;
use reemaker::modele::Modele;
use reemaker::script::{Images, Script};
use reemaker::tampon::{Coin, Contexte, Foliotage, StyleTampon, Tranche};
use reemaker::pdf;
use std::path::{Path, PathBuf};

fn donnee(n: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/donnees").join(n)
}

fn sortie(n: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/essais");
    std::fs::create_dir_all(&d).unwrap();
    d.join(n)
}

fn foliotage(style: StyleTampon, coin: Coin) -> Foliotage {
    Foliotage {
        site: "GRAVELINES".into(),
        reference: "D5130-REE-1234".into(),
        indice: "A".into(),
        premier_folio: 3,
        etendue: None,
        garder_hors_etendue: true,
        annulees: [2, 6].into(),
        style,
        coin,
        marge_laterale: 15.0,
        marge_verticale: 15.0,
        texte_annule: "Folio annulé".into(),
    }
}

fn tranche() -> Tranche {
    Tranche { numero: 2, cycle: "2R345".into(), couleur: Couleur(200, 0, 0), accent: Couleur(250, 220, 220) }
}

fn contexte() -> Contexte {
    foliotage(StyleTampon::Classique, Coin::HautDroite).contexte(&tranche(), 8)
}

fn images() -> Images {
    Images { dossiers: vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/images")] }
}

#[test]
fn foliote_toutes_orientations() {
    let base = pdf::charger(&donnee("procedure.pdf")).unwrap();
    for (n, style, coin) in [
        ("classique_hd", StyleTampon::Classique, Coin::HautDroite),
        ("classique_bg", StyleTampon::Classique, Coin::BasGauche),
        ("compact_hg", StyleTampon::Compact, Coin::HautGauche),
        ("compact_bd", StyleTampon::Compact, Coin::BasDroite),
    ] {
        let mut d = foliotage(style, coin).appliquer(&base, &tranche(), None, &|_| true).unwrap();
        assert_eq!(d.get_pages().len(), 8);
        pdf::enregistrer(&mut d, &sortie(&format!("{n}.pdf"))).unwrap();
        pdf::charger(&sortie(&format!("{n}.pdf"))).unwrap();
    }
}

#[test]
fn foliotage_partiel() {
    let base = pdf::charger(&donnee("procedure.pdf")).unwrap();
    let mut f = foliotage(StyleTampon::Classique, Coin::HautDroite);
    f.etendue = Some((3, 5));
    let c = f.contexte(&tranche(), 8);
    assert_eq!((c.premier_folio.as_str(), c.dernier_folio.as_str(), c.nombre_folios.as_str()), ("3", "5", "3"));
    assert_eq!(f.appliquer(&base, &tranche(), None, &|_| true).unwrap().get_pages().len(), 8);
    f.garder_hors_etendue = false;
    let garde = |d: &mut lopdf::Document, c: &Contexte| {
        Script::charger(&modele_script("Page_de_garde_Defaut_v2.1.txt")).unwrap().dessiner(d, c, &[], &images(), false)
    };
    let mut d = f.appliquer(&base, &tranche(), Some(&garde), &|_| true).unwrap();
    assert!(d.get_pages().len() >= 4);
    pdf::enregistrer(&mut d, &sortie("partiel.pdf")).unwrap();
    f.etendue = Some((3, 9));
    assert!(f.appliquer(&base, &tranche(), None, &|_| true).is_err());
}

fn modele_script(n: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/PDG_modele");
    let p = d.join(n);
    if p.exists() { p } else { std::fs::read_dir(d).unwrap().next().unwrap().unwrap().path() }
}

#[test]
fn scripts_d_origine() {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/PDG_modele");
    for e in std::fs::read_dir(d).unwrap() {
        let p = e.unwrap().path();
        let nom = p.file_stem().unwrap().to_string_lossy().into_owned();
        let s = Script::charger(&p).unwrap();
        assert!(s.avertissements.is_empty(), "{nom} : {:?}", s.avertissements);
        assert_eq!(Script::depuis_texte(&s.en_texte()), s, "aller-retour de {nom}");
        let rep: Vec<String> = s.questions().iter().map(|q| match q.genre {
            reemaker::script::Genre::Case => "oui".into(),
            _ => if q.defaut.is_empty() { "Réponse d'essai".into() } else { q.defaut.clone() },
        }).collect();
        let mut doc = pdf::vide();
        let pages = s.dessiner(&mut doc, &contexte(), &rep, &images(), false).unwrap();
        pdf::accrocher_pages(&mut doc, &pages, true).unwrap();
        pdf::enregistrer(&mut doc, &sortie(&format!("script_{nom}.pdf"))).unwrap();

        // Même page de garde, passée par un PDF modèle.
        let mut m = s.exporter_modele(&images()).unwrap();
        let chemin = sortie(&format!("modele_{nom}.pdf"));
        pdf::enregistrer(&mut m, &chemin).unwrap();
        let m = Modele::charger(&chemin).unwrap();
        assert_eq!(m.questions, s.questions(), "questions de {nom}");
        let mut doc = m.remplir_document(&contexte(), &rep, &images()).unwrap();
        assert_eq!(doc.get_pages().len(), pages.len());
        pdf::enregistrer(&mut doc, &sortie(&format!("rempli_{nom}.pdf"))).unwrap();
    }
}

#[test]
fn modeles_a_texte_dynamique() {
    for n in ["reportlab", "type0", "formulaire", "libreoffice"] {
        let m = Modele::charger(&donnee(&format!("modele_{n}.pdf"))).unwrap();
        println!("{n} : {:#?} auto {:?} {:?}", m.questions, m.automatiques, m.avertissements);
        let rep: Vec<String> = m.questions.iter().map(|q| match q.genre {
            reemaker::script::Genre::Case => "oui".to_string(),
            reemaker::script::Genre::Multiligne => "Première ligne assez longue pour être coupée automatiquement par le programme\nSeconde ligne".into(),
            _ => "VALEUR œuvrée".into(),
        }).collect();
        let mut doc = m.remplir_document(&contexte(), &rep, &images()).unwrap();
        pdf::enregistrer(&mut doc, &sortie(&format!("dyn_{n}.pdf"))).unwrap();
        assert!(m.avertissements.is_empty(), "{:?}", m.avertissements);
    }
}

fn ecart(a: &Path, b: &Path) -> f64 {
    let lire = |p: &Path| reemaker::rendu::page(std::fs::read(p).unwrap(), 0, 50.0).unwrap();
    let (a, b) = (lire(a), lire(b));
    assert_eq!(a.dimensions(), b.dimensions());
    a.as_raw().iter().zip(b.as_raw()).map(|(x, y)| x.abs_diff(*y) as f64).sum::<f64>() / a.as_raw().len() as f64
}

/// Un modèle PDF exporté d'un script doit donner la même page que le script.
#[test]
fn modele_identique_au_script() {
    for e in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/PDG_modele")).unwrap() {
        let s = Script::charger(&e.unwrap().path()).unwrap();
        let rep: Vec<String> = s.questions().iter().map(|q| if q.defaut.is_empty() { "Essai é".into() } else { q.defaut.clone() }).collect();
        let (a, b) = (sortie("cmp_a.pdf"), sortie("cmp_b.pdf"));
        let mut d = pdf::vide();
        let p = s.dessiner(&mut d, &contexte(), &rep, &images(), false).unwrap();
        pdf::accrocher_pages(&mut d, &p, true).unwrap();
        pdf::enregistrer(&mut d, &a).unwrap();
        let mut m = s.exporter_modele(&images()).unwrap();
        let m = Modele::analyser(pdf::charger_memoire(&pdf::octets(&mut m).unwrap(), false).unwrap()).unwrap();
        pdf::enregistrer(&mut m.remplir_document(&contexte(), &rep, &images()).unwrap(), &b).unwrap();
        let d = ecart(&a, &b);
        assert!(d < 0.5, "écart {d}");
    }
}

#[test]
fn fusion_extraction_reparation() {
    use reemaker::outils::*;
    let e = |n: &str, p: &str| EntreeFusion { chemin: donnee(n), pages: p.into() };
    let logo = EntreeFusion { chemin: images().dossiers[0].join("logoedf.png"), pages: String::new() };
    let mut d = fusionner(&[e("procedure.pdf", "2-4,4"), logo, e("modele_formulaire.pdf", "")], &OptionsFusion { adapter_a4: true, alleger: false }, &|_| true).unwrap();
    assert_eq!(d.get_pages().len(), 6);
    let f = sortie("fusion.pdf");
    pdf::enregistrer(&mut d, &f).unwrap();
    let d = pdf::charger(&f).unwrap();
    assert!(d.catalog().unwrap().has(b"AcroForm"));
    let dossier = sortie("extraits");
    std::fs::create_dir_all(&dossier).unwrap();
    assert_eq!(extraire(&d, &[1, 5, 6], true, &dossier, "x", &|_| true).unwrap().len(), 3);
    assert_eq!(pdf::charger(&extraire(&d, &[2, 6], false, &dossier, "x", &|_| true).unwrap()[0]).unwrap().get_pages().len(), 2);
    assert_eq!(pdf_en_images(std::fs::read(&f).unwrap(), &[1, 5], 100.0, Format::Jpeg, &dossier, "x", &|_| true).unwrap(), 2);

    // Fichier tronqué : la table des références et la fin sont perdues.
    let o = std::fs::read(donnee("procedure.pdf")).unwrap();
    let coupe = &o[..o.len() - 700];
    let mut r = reparer(coupe).unwrap();
    assert_eq!(r.get_pages().len(), 8);
    pdf::enregistrer(&mut r, &sortie("repare.pdf")).unwrap();
}

#[test]
fn modele_livre() {
    let m = Modele::charger(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/PDG_pdf/Page de garde simple.pdf")).unwrap();
    println!("{:?}", m.questions.iter().map(|q| &q.libelle).collect::<Vec<_>>());
    assert_eq!((m.questions.len(), m.automatiques.len(), m.avertissements.len()), (6, 9, 0), "{:?} {:?} {:?}", m.questions, m.automatiques, m.avertissements);
    let rep: Vec<String> = m.questions.iter().map(|q| if q.genre == reemaker::script::Genre::Case { "oui".into() } else { format!("Réponse : {}", q.libelle) }).collect();
    pdf::enregistrer(&mut m.remplir_document(&contexte(), &rep, &images()).unwrap(), &sortie("simple.pdf")).unwrap();
}

/// Un PDF protégé en modification seulement s'ouvre sans mot de passe.
#[test]
fn document_protege() {
    let base = pdf::charger(&donnee("procedure_chiffree.pdf")).unwrap();
    let mut d = foliotage(StyleTampon::Compact, Coin::HautGauche).appliquer(&base, &tranche(), None, &|_| true).unwrap();
    let f = sortie("dechiffre.pdf");
    pdf::enregistrer(&mut d, &f).unwrap();
    assert!(!pdf::charger(&f).unwrap().is_encrypted());
}

/// Foliote tous les PDF du dossier `REEMAKER_ESSAIS`, s'il est défini.
#[test]
fn documents_reels() {
    let Some(dossier) = std::env::var_os("REEMAKER_ESSAIS") else { return };
    for e in std::fs::read_dir(dossier).unwrap() {
        let p = e.unwrap().path();
        let t = std::time::Instant::now();
        let base = match pdf::charger(&p) {
            Ok(b) => b,
            Err(e) => {
                println!("{} : {e:#}", p.display());
                continue;
            }
        };
        let mut d = foliotage(StyleTampon::Classique, Coin::HautDroite).appliquer(&base, &tranche(), None, &|_| true).unwrap();
        pdf::enregistrer(&mut d, &sortie(&format!("reel_{}", p.file_name().unwrap().to_string_lossy()))).unwrap();
        println!("{} : {} pages en {:?}", p.display(), base.get_pages().len(), t.elapsed());
    }
}
