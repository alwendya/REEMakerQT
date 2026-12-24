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
        site: "SITE D'ESSAI".into(),
        bigramme: "SE".into(),
        reference: "REF-1234".into(),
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
        Script::charger(&donnee("script.txt")).unwrap().dessiner(d, c, &[], &images(), false)
    };
    let mut d = f.appliquer(&base, &tranche(), Some(&garde), &|_| true).unwrap();
    assert!(d.get_pages().len() >= 4);
    pdf::enregistrer(&mut d, &sortie("partiel.pdf")).unwrap();
    f.etendue = Some((3, 9));
    assert!(f.appliquer(&base, &tranche(), None, &|_| true).is_err());
}

#[test]
fn script_et_modele_exporte() {
    for p in [donnee("script.txt")] {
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
        let mut doc = m.remplir_document(&contexte(), &rep, &images(), true).unwrap();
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
        let mut doc = m.remplir_document(&contexte(), &rep, &images(), true).unwrap();
        pdf::enregistrer(&mut doc, &sortie(&format!("dyn_{n}.pdf"))).unwrap();
        assert!(m.avertissements.is_empty(), "{:?}", m.avertissements);
    }
}

/// Formulaire d'une page : (valeur, x, y, largeur, hauteur) dans la page vue,
/// écrit dans l'ordre donné par `ordre`.
fn formulaire(champs: &[(&str, f64, f64, f64, f64)], ordre: &[usize], rotation: i64) -> Modele {
    use lopdf::{dictionary, Object, Stream};
    let mut d = lopdf::Document::with_version("1.7");
    let police = d.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let parent = d.new_object_id();
    let geo = pdf::Geometrie { zone: reemaker::canvas::Rect::new(0.0, 0.0, 600.0, 600.0), rotation };
    let annots: Vec<Object> = ordre.iter().map(|i| {
        let (v, x, y, l, h) = champs[*i];
        let vue = reemaker::canvas::Rect::new(x, y, l, h);
        assert_eq!(geo.vers_vue(geo.vers_page(vue)), vue);
        let mut c = dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "FT" => "Tx", "DA" => Object::string_literal("/Helv 9 Tf 0 g"),
            "T" => Object::string_literal(format!("champ{i}")), "Rect" => pdf::objet_rect(geo.vers_page(vue)),
            "MK" => dictionary! { "R" => rotation },
        };
        if v == "case" {
            c.set("FT", "Btn");
            c.set("T", Object::string_literal("Accord"));
        } else {
            c.set("V", lopdf::text_string(v));
        }
        d.add_object(c).into()
    }).collect();
    // Une balise écrite dans le texte de la page, en haut à droite.
    let texte = if rotation == 0 { "BT /F 10 Tf 400 562 Td ({Texte}) Tj ET" } else { "" };
    let contenu = d.add_object(Stream::new(dictionary! {}, texte.into()));
    let page = d.add_object(dictionary! {
        "Type" => "Page", "Parent" => parent, "MediaBox" => vec![0.into(), 0.into(), 600.into(), 600.into()], "Rotate" => rotation,
        "Resources" => dictionary! { "Font" => dictionary! { "F" => police } }, "Contents" => contenu, "Annots" => annots.clone(),
    });
    d.set_object(parent, dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 });
    let form = d.add_object(dictionary! { "Fields" => annots, "DR" => dictionary! { "Font" => dictionary! { "Helv" => police } } });
    let racine = d.add_object(dictionary! { "Type" => "Catalog", "Pages" => parent, "AcroForm" => form });
    d.trailer.set("Root", racine);
    Modele::analyser(d).unwrap()
}

#[test]
fn questions_dans_l_ordre_de_la_page() {
    let libelles = |m: &Modele| m.questions.iter().map(|q| q.libelle.clone()).collect::<Vec<_>>();
    let champs = [
        ("{Titre|aide=x}", 100.0, 560.0, 100.0, 14.0),
        ("{Gamme|obligatoire}{Type}{ReferenceREE}", 100.0, 530.0, 200.0, 18.0),
        ("{Version}", 400.0, 533.0, 60.0, 14.0), // même rangée, un peu décalé
        ("{Dossier}", 60.0, 512.0, 80.0, 12.0),
        ("{Description}", 200.0, 497.0, 300.0, 28.0), // sur deux rangées
        ("{Commande}", 55.0, 498.0, 80.0, 12.0),
        ("case", 60.0, 470.0, 12.0, 12.0),
        ("{Remarques}{Titre}", 60.0, 300.0, 200.0, 100.0),
    ];
    let attendu = ["Titre", "Texte", "Gamme", "Type", "Version", "Dossier", "Description", "Commande", "Accord", "Remarques"];
    let (range, melange) = ([0, 1, 2, 3, 4, 5, 6, 7], [7, 3, 5, 6, 4, 2, 0, 1]);
    let m = formulaire(&champs, &melange, 0);
    assert_eq!(libelles(&m), attendu);
    assert!(m.avertissements.is_empty(), "{:?}", m.avertissements);
    assert!(m.questions[2].obligatoire && !m.questions[3].obligatoire);
    for r in [90, 180, 270] {
        let sans_texte: Vec<_> = attendu.iter().filter(|l| **l != "Texte").collect();
        assert_eq!(libelles(&formulaire(&champs, &melange, r)).iter().collect::<Vec<_>>(), sans_texte, "rotation {r}");
    }

    // Chaque réponse reste dans son champ, quel que soit l'ordre du fichier.
    let remplir = |m: &Modele, n: &str| {
        let rep: Vec<String> = m.questions.iter().map(|q| if q.libelle == "Accord" { "oui".into() } else { q.libelle.to_uppercase() }).collect();
        let f = sortie(n);
        pdf::enregistrer(&mut m.remplir_document(&contexte(), &rep, &images(), true).unwrap(), &f).unwrap();
        f
    };
    let (a, b) = (remplir(&formulaire(&champs, &range, 0), "ordre_range.pdf"), remplir(&m, "ordre_melange.pdf"));
    assert_eq!(ecart(&a, &b), 0.0);

    // `ordre=N` passe devant, le reste suit la page.
    let mut impose = champs;
    impose[7].0 = "{Remarques|ordre=1}";
    impose[2].0 = "{Version|ordre=2}";
    let m = formulaire(&impose, &melange, 0);
    assert_eq!(libelles(&m), ["Remarques", "Version", "Titre", "Texte", "Gamme", "Type", "Dossier", "Description", "Commande", "Accord"]);
    assert_eq!(ecart(&remplir(&m, "ordre_impose.pdf"), &remplir(&formulaire(&impose, &range, 0), "ordre_impose2.pdf")), 0.0);
    impose[0].0 = "{Titre|ordre=premier}";
    assert_eq!(formulaire(&impose, &range, 0).avertissements.len(), 1);
}

/// `{Bigramme}` est rempli par le foliotage dans un PDF, un script et un script exporté.
#[test]
fn bigramme_du_site() {
    use reemaker::modele::BIGRAMME;
    let m = formulaire(&[("{Bigramme}-{Titre}", 100.0, 530.0, 200.0, 18.0), ("{Bigramme du site}", 100.0, 500.0, 200.0, 18.0)], &[0, 1], 90);
    assert_eq!((m.questions.len(), m.automatiques.as_slice()), (1, &[BIGRAMME][..]));
    let d = m.remplir_document(&contexte(), &["x".into()], &images(), true).unwrap();
    let c = champs(&d);
    assert_eq!((c["champ0"].1.as_str(), c["champ1"].1.as_str()), ("SE-x", "SE"));

    let script = |t: &str| {
        let mut c = reemaker::script::Cmd::Texte.modele();
        c.ecrire("texte", Some(t.into()));
        let mut s = Script::default();
        s.elements.push(reemaker::script::Element::Commande(c));
        s
    };
    let dessiner = |s: &Script, n: &str| {
        let mut d = pdf::vide();
        let p = s.dessiner(&mut d, &contexte(), &[], &images(), false).unwrap();
        pdf::accrocher_pages(&mut d, &p, true).unwrap();
        pdf::enregistrer(&mut d, &sortie(n)).unwrap();
        sortie(n)
    };
    let s = script("Site {Bigramme}");
    let (a, b) = (dessiner(&s, "bigramme_a.pdf"), dessiner(&script("Site SE"), "bigramme_b.pdf"));
    assert_eq!(ecart(&a, &b), 0.0);
    let m = Modele::analyser(pdf::charger_memoire(&pdf::octets(&mut s.exporter_modele(&images()).unwrap()).unwrap(), false).unwrap()).unwrap();
    assert_eq!(m.automatiques, [BIGRAMME]);
    let e = sortie("bigramme_c.pdf");
    pdf::enregistrer(&mut m.remplir_document(&contexte(), &[], &images(), false).unwrap(), &e).unwrap();
    assert!(ecart(&a, &e) < 0.05);
}

fn ecart(a: &Path, b: &Path) -> f64 {
    let lire = |p: &Path| reemaker::rendu::page(std::fs::read(p).unwrap(), 0, 50.0).unwrap();
    let (a, b) = (lire(a), lire(b));
    assert_eq!(a.dimensions(), b.dimensions());
    a.as_raw().iter().zip(b.as_raw()).map(|(x, y)| x.abs_diff(*y) as f64).sum::<f64>() / a.as_raw().len() as f64
}

/// Valeurs des champs du document, par nom complet : (type, valeur, widgets).
fn champs(d: &lopdf::Document) -> std::collections::BTreeMap<String, (String, String, usize)> {
    fn suivre(d: &lopdf::Document, id: lopdf::ObjectId, prefixe: &str, ft: &str, s: &mut std::collections::BTreeMap<String, (String, String, usize)>) {
        let c = d.get_dictionary(id).unwrap();
        let ft = c.get(b"FT").and_then(|o| o.as_name()).map_or(ft.to_string(), |n| String::from_utf8_lossy(n).into_owned());
        let nom = c.get(b"T").map_or(prefixe.to_string(), |t| if prefixe.is_empty() { pdf::texte_pdf(t) } else { format!("{prefixe}.{}", pdf::texte_pdf(t)) });
        if let Ok(v) = c.get(b"V") {
            let v = v.as_name().map_or_else(|_| pdf::texte_pdf(v), |n| String::from_utf8_lossy(n).into_owned());
            let nouveau = s.insert(nom.clone(), (ft.clone(), v, 0)).is_none();
            assert!(nouveau, "champ {nom} en double");
        }
        for k in c.get(b"Kids").and_then(|k| k.as_array()).cloned().unwrap_or_default() {
            suivre(d, k.as_reference().unwrap(), &nom, &ft, s);
        }
        if c.has(b"Rect") {
            if let Some(e) = s.get_mut(&nom) { e.2 += 1 }
            assert!(!c.has(b"REEMaker"));
            assert_eq!(c.get(b"F").unwrap().as_i64().unwrap() & 4, 4);
            // Le widget est bien posé sur une page.
            assert!(d.get_pages().values().any(|p| pdf::attribut(d, *p, b"Annots").and_then(|a| a.as_array().ok()).is_some_and(|a| a.contains(&id.into()))), "{nom} hors page");
        }
    }
    let mut s = Default::default();
    if let Some(f) = pdf::dict_de(d, d.catalog().unwrap(), b"AcroForm") {
        let polices = pdf::dict_de(d, pdf::dict_de(d, f, b"DR").unwrap(), b"Font").unwrap();
        for o in d.objects.values().filter_map(|o| o.as_dict().ok()).filter(|o| o.has(b"DA") && o.has(b"Rect")) {
            let da = pdf::texte_pdf(o.get(b"DA").unwrap());
            assert!(polices.has(da[1..].split(' ').next().unwrap().as_bytes()), "police absente : {da}");
        }
        for r in f.get(b"Fields").unwrap().as_array().unwrap() {
            suivre(d, r.as_reference().unwrap(), "", "", &mut s);
        }
    }
    s
}

/// Les champs de la page de garde restent modifiables dans le document folioté,
/// même si la procédure a son propre formulaire avec les mêmes noms.
#[test]
fn champs_gardes_dans_le_document() {
    use lopdf::{dictionary, Object};
    let entrees = [
        ("{Titre|obligatoire}{Type}", 100.0, 530.0, 200.0, 18.0),
        ("{Vide}", 100.0, 500.0, 200.0, 18.0),
        ("{ReferenceREE}", 100.0, 470.0, 200.0, 18.0),
        ("case", 60.0, 440.0, 12.0, 12.0),
    ];
    for rotation in [0, 90, 180, 270] {
        let m = formulaire(&entrees, &[0, 1, 2, 3], rotation);
        assert!(m.a_des_champs());
        let rep: Vec<String> = m.questions.iter().map(|q| match q.libelle.as_str() { "Titre" => "Évaluation ", "Type" => "(b)", "Accord" => "oui", _ => "" }.into()).collect();
        // Procédure munie d'un champ « champ0 », avec sa propre police et un XFA.
        let mut base = pdf::charger(&donnee("procedure.pdf")).unwrap();
        let page = *base.get_pages().get(&1).unwrap();
        let police = base.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Courier" });
        let c = base.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "FT" => "Tx", "F" => 4, "T" => Object::string_literal("champ0"), "V" => Object::string_literal("procédure"),
            "Rect" => vec![50.into(), 50.into(), 150.into(), 70.into()], "DA" => Object::string_literal("/Helv 9 Tf 0 g"),
        });
        base.get_dictionary_mut(page).unwrap().set("Annots", vec![c.into()]);
        base.catalog_mut().unwrap().set("AcroForm", dictionary! { "Fields" => vec![c.into()], "XFA" => Object::string_literal("x"), "DR" => dictionary! { "Font" => dictionary! { "Helv" => police } } });

        let f = foliotage(StyleTampon::Compact, Coin::HautDroite);
        let produire = |garder: bool| {
            let garde = |d: &mut lopdf::Document, c: &Contexte| m.remplir(d, c, &rep, &images(), garder);
            let p = sortie(&format!("champs_{rotation}_{garder}.pdf"));
            pdf::enregistrer(&mut f.appliquer(&base, &tranche(), Some(&garde), &|_| true).unwrap(), &p).unwrap();
            p
        };
        let (garde, fige) = (produire(true), produire(false));
        let d = pdf::charger(&garde).unwrap();
        assert_eq!(d.get_pages().len(), 9);
        let c = champs(&d);
        let v = |n: &str| (c[n].0.as_str(), c[n].1.as_str(), c[n].2);
        assert_eq!(c.len(), 5, "{c:?}");
        assert_eq!(c["champ0"].0, "Tx");
        assert_eq!(v("champ0 (page de garde)"), ("Tx", "Évaluation (b)", 1));
        assert_eq!(v("champ1"), ("Tx", "", 1));
        assert_eq!(v("champ2"), ("Tx", "REF-1234", 1));
        assert_eq!(v("Accord"), ("Btn", "Oui", 1));
        assert!(!pdf::dict_de(&d, d.catalog().unwrap(), b"AcroForm").unwrap().has(b"XFA"));
        // Figé : il ne reste que le champ de la procédure. L'aspect est le même.
        assert_eq!(champs(&pdf::charger(&fige).unwrap()).len(), 1);
        let e = ecart(&garde, &fige);
        assert!(e < 0.05, "rotation {rotation} : écart {e}");
    }
}

/// Champs hiérarchiques, boutons radio, listes, signature vide et bouton d'action.
#[test]
fn champs_de_tous_genres() {
    use lopdf::{dictionary, Object};
    let mut d = pdf::vide();
    let t = Object::string_literal;
    let zone = |y: i64, x: i64, l: i64| -> Object { vec![x.into(), y.into(), (x + l).into(), (y + 20).into()].into() };
    let (groupe, radio) = (d.new_object_id(), d.new_object_id());
    let nom = d.add_object(dictionary! { "Subtype" => "Widget", "Parent" => groupe, "T" => t("nom"), "FT" => "Tx", "TU" => t("Nom"), "MaxLen" => 5, "DV" => t("x"), "RV" => t("x"), "Rect" => zone(700, 50, 60), "DA" => t("/Inconnue 0 Tf 0 g") });
    let bouton = d.add_object(dictionary! { "Subtype" => "Widget", "Parent" => groupe, "T" => t("envoi"), "FT" => "Btn", "Ff" => 1 << 16, "Rect" => zone(700, 300, 60) });
    d.set_object(groupe, dictionary! { "T" => t("garde"), "Kids" => vec![nom.into(), bouton.into()] });
    let vide = d.add_object(lopdf::Stream::new(dictionary! { "Subtype" => "Form", "BBox" => zone(0, 0, 20) }, vec![]));
    let choix: Vec<Object> = ["Neuf", "Usé"].iter().enumerate().map(|(i, n)| {
        let mut n1 = dictionary! { "Off" => vide };
        n1.set(n.as_bytes(), vide);
        d.add_object(dictionary! { "Subtype" => "Widget", "Parent" => radio, "Rect" => zone(660, 50 + 40 * i as i64, 20), "AS" => "Off", "AP" => dictionary! { "N" => n1 } }).into()
    }).collect();
    d.set_object(radio, dictionary! { "T" => t("Etat"), "FT" => "Btn", "Ff" => 1 << 15, "Kids" => choix.clone() });
    let opt: Vec<Object> = vec![vec![t("1"), t("Rouge")].into(), vec![t("2"), t("Vert")].into()];
    let liste = d.add_object(dictionary! { "Subtype" => "Widget", "T" => t("Couleur"), "FT" => "Ch", "Ff" => 1 << 17, "Opt" => opt, "Rect" => zone(620, 50, 80), "DA" => t("/Helv 10 Tf 0 g") });
    let sig = d.add_object(dictionary! { "Subtype" => "Widget", "T" => t("Visa"), "FT" => "Sig", "Rect" => zone(580, 50, 80) });
    let peigne = d.add_object(dictionary! { "Subtype" => "Widget", "T" => t("Code"), "FT" => "Tx", "Ff" => 1 << 24, "MaxLen" => 4, "Rect" => zone(540, 50, 80), "DA" => t("/Helv 10 Tf 0 g") });
    let mut annots = vec![nom.into(), bouton.into(), liste.into(), sig.into(), peigne.into()];
    annots.extend(choix);
    let page = d.add_object(dictionary! { "Type" => "Page", "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()], "Annots" => annots });
    pdf::accrocher_pages(&mut d, &[page], true).unwrap();
    d.catalog_mut().unwrap().set("AcroForm", dictionary! { "Fields" => vec![groupe.into(), radio.into(), liste.into(), sig.into(), peigne.into()] });
    let m = Modele::analyser(d).unwrap();
    let rep: Vec<String> = m.questions.iter().map(|q| match q.libelle.as_str() { "Nom" => "Un nom vraiment très long", "Etat" => "Usé", "Couleur" => "Vert", _ => "ABCDEF" }.into()).collect();
    let f = sortie("genres.pdf");
    pdf::enregistrer(&mut m.remplir_document(&contexte(), &rep, &images(), true).unwrap(), &f).unwrap();
    let d = pdf::charger(&f).unwrap();
    let c = champs(&d);
    assert_eq!(c["garde.nom"], ("Tx".into(), "Un nom vraiment très long".into(), 1));
    assert_eq!(c["Etat"], ("Btn".into(), "Usé".into(), 2));
    assert_eq!(c["Couleur"], ("Ch".into(), "2".into(), 1));
    assert_eq!(c["Code"], ("Tx".into(), "ABCD".into(), 1));
    let objet = |n: &str| d.objects.values().filter_map(|o| o.as_dict().ok()).find(|o| o.get(b"T").is_ok_and(|t| pdf::texte_pdf(t) == n));
    let nom = objet("nom").unwrap();
    assert!(!nom.has(b"DV") && !nom.has(b"RV"));
    assert_eq!(nom.get(b"MaxLen").unwrap().as_i64().unwrap(), 25);
    assert!(pdf::texte_pdf(nom.get(b"DA").unwrap()).contains(" 0 Tf"));
    assert!(objet("Visa").is_some() && objet("envoi").is_none());
}

/// Un modèle PDF exporté d'un script doit donner la même page que le script.
#[test]
fn modele_identique_au_script() {
    let s = Script::charger(&donnee("script.txt")).unwrap();
    for garder in [false, true] {
        let rep: Vec<String> = s.questions().iter().map(|q| if q.defaut.is_empty() { "Essai é".into() } else { q.defaut.clone() }).collect();
        let (a, b) = (sortie("cmp_a.pdf"), sortie("cmp_b.pdf"));
        let mut d = pdf::vide();
        let p = s.dessiner(&mut d, &contexte(), &rep, &images(), false).unwrap();
        pdf::accrocher_pages(&mut d, &p, true).unwrap();
        pdf::enregistrer(&mut d, &a).unwrap();
        let mut m = s.exporter_modele(&images()).unwrap();
        let m = Modele::analyser(pdf::charger_memoire(&pdf::octets(&mut m).unwrap(), false).unwrap()).unwrap();
        pdf::enregistrer(&mut m.remplir_document(&contexte(), &rep, &images(), garder).unwrap(), &b).unwrap();
        let d = ecart(&a, &b);
        assert!(d < 0.5, "écart {d}");
    }
}

#[test]
fn fusion_et_decoupe() {
    use reemaker::outils::*;
    let e = |n: &str, p: &str| EntreeFusion { chemin: donnee(n), pages: p.into() };
    let logo = EntreeFusion { chemin: images().dossiers[0].join("logoedf.png"), pages: String::new() };
    let entrees = [e("procedure.pdf", "2-4,4"), logo, e("modele_formulaire.pdf", "")];
    let f = sortie("fusion.pdf");
    for alleger in [true, false] {
        fusionner(&entrees, &OptionsFusion { adapter_a4: true, alleger }, &f, &|_| true).unwrap();
        let d = pdf::charger(&f).unwrap();
        assert_eq!(d.get_pages().len(), 6);
        assert!(d.catalog().unwrap().has(b"AcroForm"));
    }
    let dossier = sortie("extraits");
    std::fs::create_dir_all(&dossier).unwrap();
    let couper = |d: Decoupe| {
        let parties = prevoir_decoupe(&d, 6, "x").unwrap();
        let (f, _) = decouper(std::fs::read(&f).unwrap(), &parties, &dossier, &|_| true).unwrap();
        f.iter().map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), pdf::charger(p).unwrap().get_pages().len())).collect::<Vec<_>>()
    };
    let noms = |v: &[(&str, usize)]| v.iter().map(|(n, p)| (n.to_string(), *p)).collect::<Vec<_>>();
    assert_eq!(couper(Decoupe::ParPage(vec![1, 6])), noms(&[("x [00001].pdf", 1), ("x [00006].pdf", 1)]));
    assert_eq!(couper(Decoupe::Extrait(vec![2, 6])), noms(&[("x [0002-0006].pdf", 2)]));
    assert_eq!(couper(Decoupe::Tous(4)), noms(&[("x_1_p1-4.pdf", 4), ("x_2_p5-6.pdf", 2)]));
    assert_eq!(couper(Decoupe::Apres(vec![1])), noms(&[("x_1_p1.pdf", 1), ("x_2_p2-6.pdf", 5)]));
    assert_eq!(couper(Decoupe::Groupes("1-2; 4,6;".into())), noms(&[("x_1_p1-2.pdf", 2), ("x_2_selection.pdf", 2)]));
    for format in [Format::Jpeg, Format::Tiff] {
        assert_eq!(pdf_en_images(std::fs::read(&f).unwrap(), &[1, 5], 100.0, format, &dossier, "x", &|_| true).unwrap(), 2);
        assert_eq!(image::image_dimensions(dossier.join(format!("x_0005.{}", format.extension()))).unwrap(), (827, 1169));
    }
}

/// Une procédure abîmée est foliotée comme l'originale, et le dégât est annoncé.
#[test]
fn ouverture_de_pdf_abimes() {
    use reemaker::ouverture::ouvrir;
    let sain = std::fs::read(donnee("procedure.pdf")).unwrap();
    let folioter = |doc: &lopdf::Document, n: &str| {
        let f = sortie(n);
        pdf::enregistrer(&mut foliotage(StyleTampon::Compact, Coin::HautDroite).appliquer(doc, &tranche(), None, &|_| true).unwrap(), &f).unwrap();
        f
    };
    let o = ouvrir(sain.clone(), true).unwrap();
    assert!(o.remarque.is_none() && o.octets == sain);
    let reference = folioter(&o.doc, "abime_reference.pdf");
    let remplacer = |de: &[u8], par: &[u8]| {
        let (mut v, mut i, mut n) = (Vec::new(), 0, 0);
        while i < sain.len() {
            if sain[i..].starts_with(de) { v.extend(par); i += de.len(); n += 1 } else { v.push(sain[i]); i += 1 }
        }
        assert!(n > 0);
        v
    };
    for (nom, abime) in [
        ("flux", remplacer(b"endstream", b"")),
        ("arbre", remplacer(b"/Kids", b"/Kixs")),
        ("tronque", sain[..sain.len() - 700].to_vec()),
        ("entete", sain[9..].to_vec()),
    ] {
        let o = ouvrir(abime, true).unwrap_or_else(|e| panic!("{nom} : {e:#}"));
        assert!(o.remarque.is_some(), "{nom} : dégât non signalé");
        assert_eq!(o.doc.get_pages().len(), 8, "{nom}");
        let d = ecart(&reference, &folioter(&o.doc, &format!("abime_{nom}.pdf")));
        assert!(d < 0.1, "{nom} : écart {d}");
    }
    assert!(ouvrir(b"pas un PDF".to_vec(), true).is_err());
    // Sans réparation, le dégât est tout de même annoncé.
    assert!(ouvrir(remplacer(b"endstream", b""), false).unwrap().remarque.is_some());
    // Un PDF protégé en modification seulement s'ouvre sans remarque.
    assert!(ouvrir(std::fs::read(donnee("procedure_chiffree.pdf")).unwrap(), true).unwrap().remarque.is_none());
}

fn photo(cote: u32) -> image::DynamicImage {
    image::RgbImage::from_fn(cote, cote, |x, y| image::Rgb([(x * 7 ^ y * 3) as u8, (x * y / 40) as u8, (x + y) as u8])).into()
}

#[test]
fn allegement() {
    use pdf_images::{Control, EstimateMode, OptimizeSettings};
    use reemaker::outils::*;
    let (p, lourd, leger) = (sortie("photo.png"), sortie("lourd.pdf"), sortie("leger.pdf"));
    photo(1800).save(&p).unwrap();
    fusionner(&[EntreeFusion { chemin: p, pages: String::new() }], &OptionsFusion { adapter_a4: true, alleger: false }, &lourd, &|_| true).unwrap();
    let octets = std::fs::read(&lourd).unwrap();
    let r = OptimizeSettings::balanced();
    let mut o = preparer_allegement(octets.clone(), false).unwrap();
    let prevu = o.estimate(&r, EstimateMode::Sample, &Control::default()).unwrap().estimated_size;
    let b = o.write(&r, &leger, &Control::default()).unwrap();
    assert!(b.final_size < octets.len() as u64 / 2 && prevu.abs_diff(b.final_size) < b.final_size / 10, "{prevu} {b:?}");
    assert_eq!(pdf::charger(&leger).unwrap().get_pages().len(), 1);
    // Un document protégé demande un accord.
    let protege = std::fs::read(donnee("procedure_chiffree.pdf")).unwrap();
    assert!(accord_requis(&preparer_allegement(protege.clone(), false).err().unwrap()).is_some());
    assert!(preparer_allegement(protege, true).is_ok());
}

#[test]
fn images_par_lot() {
    use batch_images::{collect, inspect, plan, run, Control};
    use reemaker::outils::*;
    let dossier = sortie("lot");
    let _ = std::fs::remove_dir_all(&dossier);
    std::fs::create_dir_all(&dossier).unwrap();
    let source = sortie("lot_source.png");
    photo(300).save(&source).unwrap();
    let mut t = Traitement { taille: Taille::Pixels { largeur: 100, hauteur: 80, proportions: true }, format: Some(Format::Webp), poids: Poids::Qualite(60), prefixe: "a{b}".into(), suffixe: "_z".into(), numeros: Some((7, 2)), ..Default::default() };
    assert!(!t.retouche());
    let c = Control::default();
    let sources = inspect(&collect(&[source.clone()], false).inputs, &c).unwrap();
    let r = run(&plan(&sources, &t.reglages_lot(&dossier)).unwrap(), &c);
    assert_eq!((r.done().count(), r.failed()), (1, 0), "{r:?}");
    let f = dossier.join("a{b}07_z.webp");
    assert_eq!(f.file_name().unwrap().to_string_lossy(), t.nom(&source, 0));
    assert_eq!(image::image_dimensions(&f).unwrap(), (80, 80));
    t.rotation = 90.0;
    assert!(t.retouche());
}

#[test]
fn modele_livre() {
    let m = Modele::charger(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/PDG_pdf/Page de garde simple.pdf")).unwrap();
    println!("{:?}", m.questions.iter().map(|q| &q.libelle).collect::<Vec<_>>());
    assert_eq!((m.questions.len(), m.automatiques.len(), m.avertissements.len()), (6, 9, 0), "{:?} {:?} {:?}", m.questions, m.automatiques, m.avertissements);
    let rep: Vec<String> = m.questions.iter().map(|q| if q.genre == reemaker::script::Genre::Case { "oui".into() } else { format!("Réponse : {}", q.libelle) }).collect();
    pdf::enregistrer(&mut m.remplir_document(&contexte(), &rep, &images(), true).unwrap(), &sortie("simple.pdf")).unwrap();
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
