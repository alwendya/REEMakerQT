//! Pages de garde scriptées (fichiers `.txt`), compatibles avec REEMaker 5 et 6.

use crate::canvas::{ajouter_image, ajuster, AlignH, AlignV, Canvas, Couleur, Rect};
use crate::pdf;
use crate::polices::{JeuPolices, Police};
use crate::tampon::Contexte;
use anyhow::{Context as _, Result};
use lopdf::{dictionary, Document, Object, ObjectId, Stream};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const PAGE: (f64, f64) = (595.0, 842.0);
const JAUNE: Couleur = Couleur(238, 232, 170);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cmd {
    Ligne,
    RectangleVide,
    RectangleGrille,
    RectangleRemplis,
    Texte,
    TexteMulti,
    TexteQuestion,
    TexteMultiQuestion,
    Checkbox,
    CheckboxQuestion,
    MultiCheckboxQuestion,
    Image,
    PageSuivante,
}

impl Cmd {
    pub const TOUTES: [(Cmd, &'static str, &'static str); 13] = [
        (Cmd::Ligne, "DESSINELIGNE", "Ligne"),
        (Cmd::RectangleVide, "DESSINERECTANGLEVIDE", "Rectangle vide"),
        (Cmd::RectangleGrille, "DESSINERECTANGLEGRILLE", "Grille"),
        (Cmd::RectangleRemplis, "DESSINERECTANGLEREMPLIS", "Rectangle rempli"),
        (Cmd::Texte, "DESSINETEXTE", "Texte"),
        (Cmd::TexteMulti, "DESSINETEXTEMULTILIGNE", "Texte multiligne"),
        (Cmd::TexteQuestion, "DESSINETEXTEQUESTION", "Question texte"),
        (Cmd::TexteMultiQuestion, "DESSINETEXTEMULTILIGNEQUESTION", "Question multiligne"),
        (Cmd::Checkbox, "DESSINECHECKBOX", "Case cochée"),
        (Cmd::CheckboxQuestion, "DESSINECHECKBOXQUESTION", "Question case à cocher"),
        (Cmd::MultiCheckboxQuestion, "DESSINEMULTICHECKBOXQUESTION", "Question oui / non"),
        (Cmd::Image, "INSEREIMAGE", "Image"),
        (Cmd::PageSuivante, "PAGESUIVANTE", "Page suivante"),
    ];
    pub fn nom(self) -> &'static str {
        Self::TOUTES[self as usize].1
    }
    pub fn libelle(self) -> &'static str {
        Self::TOUTES[self as usize].2
    }
    fn depuis(t: &str) -> Option<Cmd> {
        Self::TOUTES.iter().find(|c| c.1 == t).map(|c| c.0)
    }
    pub fn est_question(self) -> bool {
        matches!(self, Cmd::TexteQuestion | Cmd::TexteMultiQuestion | Cmd::CheckboxQuestion | Cmd::MultiCheckboxQuestion)
    }
    pub fn est_texte(self) -> bool {
        matches!(self, Cmd::Texte | Cmd::TexteMulti | Cmd::TexteQuestion | Cmd::TexteMultiQuestion)
    }
    fn multiligne(self) -> bool {
        matches!(self, Cmd::TexteMulti | Cmd::TexteMultiQuestion)
    }

    /// Commande prête à être modifiée dans l'éditeur.
    pub fn modele(self) -> Commande {
        let v: &[(&str, &str)] = match self {
            Cmd::Ligne => &[("debutx", "50"), ("debuty", "50"), ("finx", "150"), ("finy", "50")],
            Cmd::RectangleGrille => &[("debutx", "50"), ("debuty", "50"), ("largeur", "150"), ("hauteur", "40"), ("nombrecolonne", "3"), ("nombreligne", "2")],
            Cmd::RectangleRemplis => &[("debutx", "50"), ("debuty", "50"), ("largeur", "100"), ("hauteur", "20"), ("remplisrouge", "-2"), ("remplisvert", "-2"), ("remplisbleu", "-2")],
            Cmd::Texte | Cmd::TexteMulti => &[("debutx", "50"), ("debuty", "50"), ("largeur", "150"), ("hauteur", "20"), ("texte", "Texte")],
            Cmd::TexteQuestion | Cmd::TexteMultiQuestion => &[("debutx", "50"), ("debuty", "50"), ("largeur", "150"), ("hauteur", "20"), ("question", "Nouvelle question"), ("aidequestion", ""), ("defautquestion", "")],
            Cmd::CheckboxQuestion => &[("debutx", "50"), ("debuty", "50"), ("largeur", "14"), ("hauteur", "14"), ("question", "Nouvelle question"), ("aidequestion", ""), ("defautquestion", "non")],
            Cmd::MultiCheckboxQuestion => &[("debutx1", "50"), ("debuty1", "50"), ("debutx2", "100"), ("debuty2", "50"), ("largeur", "14"), ("hauteur", "14"), ("question", "Nouvelle question"), ("aidequestion", ""), ("defautquestion", "non")],
            Cmd::Image => &[("debutx", "50"), ("debuty", "50"), ("largeur", "50"), ("hauteur", "70"), ("chemin", "logoedf.png")],
            Cmd::PageSuivante => &[],
            _ => &[("debutx", "50"), ("debuty", "50"), ("largeur", "100"), ("hauteur", "20")],
        };
        Commande { cmd: self, cles: v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() }
    }
}

const CLES_TEXTE: [&str; 6] = ["texte", "question", "aidequestion", "defautquestion", "chemin", "nomvariable"];
pub const DRAPEAUX: [&str; 8] = ["gras", "italic", "grasitalic", "monospace", "obligatoire", "majuscule", "minuscule", "chiffre"];

#[derive(Clone, PartialEq, Debug)]
pub struct Commande {
    pub cmd: Cmd,
    /// Clés dans l'ordre du fichier. Les textes sont sans guillemets et gardent
    /// `{RetourLigne}` et les autres variables telles quelles.
    pub cles: Vec<(String, String)>,
}

impl Commande {
    pub fn lire(&self, cle: &str) -> Option<&str> {
        self.cles.iter().find(|c| c.0 == cle).map(|c| c.1.as_str())
    }
    pub fn ecrire(&mut self, cle: &str, valeur: Option<String>) {
        match (self.cles.iter().position(|c| c.0 == cle), valeur) {
            (Some(i), Some(v)) => self.cles[i].1 = v,
            (Some(i), None) => drop(self.cles.remove(i)),
            (None, Some(v)) => self.cles.push((cle.into(), v)),
            (None, None) => {}
        }
    }
    pub fn drapeau(&self, cle: &str) -> bool {
        self.lire(cle).is_some()
    }
    pub fn nombre(&self, cle: &str, defaut: f64) -> f64 {
        self.lire(cle).map_or(defaut, |v| v.trim().replace(',', ".").parse().unwrap_or(0.0))
    }
    pub fn entier(&self, cle: &str, defaut: i64) -> i64 {
        self.nombre(cle, defaut as f64) as i64
    }
    pub fn police(&self) -> Police {
        let les_deux = self.drapeau("grasitalic");
        // Comme dans la version Qt, « gras » l'emporte sur « italic ».
        let gras = self.drapeau("gras");
        Police { mono: self.drapeau("monospace"), gras: gras || les_deux && !self.drapeau("italic"), italique: !gras && (self.drapeau("italic") || les_deux) }
    }
    pub fn alignements(&self) -> (AlignH, AlignV) {
        if self.entier("split", 0) > 1 {
            return (AlignH::Milieu, AlignV::Centre);
        }
        (
            match self.entier("alignlargeur", 0) { 1 => AlignH::Milieu, 2 => AlignH::Droite, _ => AlignH::Gauche },
            match self.entier("alignhauteur", 1) { 0 => AlignV::Haut, 2 => AlignV::Bas, _ => AlignV::Centre },
        )
    }
    /// Couleur `rouge`/`vert`/`bleu`, avec `-1` : tranche et `-2` : accentuation.
    pub fn couleur(&self, prefixe: &str, ctx: &Contexte) -> Couleur {
        let c = |cle: &str, f: fn(Couleur) -> u8| match self.entier(&format!("{prefixe}{cle}"), 0) {
            -1 => f(ctx.couleur),
            -2 => f(ctx.accent),
            v => v.clamp(0, 255) as u8,
        };
        Couleur(c("rouge", |c| c.0), c("vert", |c| c.1), c("bleu", |c| c.2))
    }
    fn couleur_dynamique(&self) -> bool {
        ["rouge", "vert", "bleu", "remplisrouge", "remplisvert", "remplisbleu"].iter().any(|c| self.entier(c, 0) < 0)
    }

    pub fn question(&self) -> Option<Question> {
        if !self.cmd.est_question() {
            return None;
        }
        let texte = |c: &str| self.lire(c).unwrap_or_default().replace("{RetourLigne}", "\n");
        let case = matches!(self.cmd, Cmd::CheckboxQuestion | Cmd::MultiCheckboxQuestion);
        Some(Question {
            libelle: texte("question"),
            aide: texte("aidequestion"),
            defaut: if case { if texte("defautquestion").trim().eq_ignore_ascii_case("oui") { "oui" } else { "non" }.into() } else { texte("defautquestion") },
            genre: if case { Genre::Case } else if self.cmd == Cmd::TexteMultiQuestion { Genre::Multiligne } else { Genre::Ligne },
            obligatoire: self.drapeau("obligatoire"),
            majuscule: self.drapeau("majuscule"),
            minuscule: self.drapeau("minuscule"),
            chiffre: self.drapeau("chiffre"),
            max: self.lire("max").and_then(|v| v.trim().parse().ok()).filter(|m| *m > 0),
            variable: texte("nomvariable"),
        })
    }

    pub fn en_texte(&self) -> String {
        let mut s = format!("{}\r\n", self.cmd.nom());
        for (c, v) in &self.cles {
            if DRAPEAUX.contains(&c.as_str()) {
                s += &format!("--{c}\r\n");
            } else if CLES_TEXTE.contains(&c.as_str()) {
                s += &format!("--{c}=\"{}\"\r\n", v.replace("\r\n", "\n").replace('\n', "{RetourLigne}"));
            } else {
                s += &format!("--{c}={v}\r\n");
            }
        }
        s
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Genre {
    Ligne,
    Multiligne,
    Case,
    Choix(Vec<String>),
}

/// Champ à renseigner avant de générer une page de garde.
#[derive(Clone, PartialEq, Debug)]
pub struct Question {
    pub libelle: String,
    pub aide: String,
    pub defaut: String,
    pub genre: Genre,
    pub obligatoire: bool,
    pub majuscule: bool,
    pub minuscule: bool,
    pub chiffre: bool,
    pub max: Option<usize>,
    pub variable: String,
}

impl Question {
    pub fn simple(libelle: &str) -> Question {
        Question { libelle: libelle.into(), aide: String::new(), defaut: String::new(), genre: Genre::Ligne, obligatoire: false, majuscule: false, minuscule: false, chiffre: false, max: None, variable: String::new() }
    }
    /// Applique les contraintes de saisie (casse, chiffres, longueur).
    pub fn contraindre(&self, t: &mut String) {
        if matches!(self.genre, Genre::Case | Genre::Choix(_)) {
            return;
        }
        if self.chiffre {
            t.retain(|c| c.is_ascii_digit() || c == '\n');
        }
        if self.majuscule {
            *t = t.to_uppercase();
        } else if self.minuscule {
            *t = t.to_lowercase();
        }
        if let Some(m) = self.max {
            if t.chars().count() > m {
                *t = t.chars().take(m).collect();
            }
        }
    }
    pub fn manque(&self, reponse: &str) -> bool {
        self.obligatoire && self.genre != Genre::Case && reponse.trim().is_empty()
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Element {
    Commande(Commande),
    Commentaire(String),
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Script {
    pub elements: Vec<Element>,
    /// Lignes non comprises, avec leur numéro.
    pub avertissements: Vec<String>,
}

/// Décode un fichier texte en UTF-8, ou en Windows-1252 à défaut.
pub fn decoder(octets: &[u8]) -> String {
    let octets = octets.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(octets);
    match std::str::from_utf8(octets) {
        Ok(t) => t.to_string(),
        Err(_) => octets.iter().map(|b| cp1252(*b)).collect(),
    }
}

pub fn cp1252(b: u8) -> char {
    const HAUT: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    if (0x80..0xA0).contains(&b) { HAUT[b as usize - 0x80] } else { b as char }
}

impl Script {
    pub fn charger(chemin: &Path) -> Result<Script> {
        let o = std::fs::read(chemin).with_context(|| format!("lecture de {}", chemin.display()))?;
        Ok(Self::depuis_texte(&decoder(&o)))
    }

    pub fn depuis_texte(texte: &str) -> Script {
        let mut s = Script::default();
        let mut courante: Option<usize> = None;
        for (n, brute) in texte.lines().enumerate() {
            let l = brute.trim().trim_start_matches('\u{feff}').trim_start();
            if l.is_empty() {
                continue;
            }
            if let Some(c) = l.strip_prefix("::") {
                // Les lignes de commentaire qui se suivent forment un seul bloc.
                let c = c.strip_prefix(' ').unwrap_or(c);
                if let Some(Element::Commentaire(prec)) = s.elements.last_mut() {
                    prec.push('\n');
                    prec.push_str(c);
                } else {
                    s.elements.push(Element::Commentaire(c.into()));
                }
            } else if let Some(arg) = l.strip_prefix("--") {
                let Some(Element::Commande(cmd)) = courante.and_then(|i| s.elements.get_mut(i)) else {
                    s.avertissements.push(format!("ligne {} : argument sans commande ({l})", n + 1));
                    continue;
                };
                let (cle, val) = arg.split_once('=').unwrap_or((arg, "true"));
                let cle = cle.trim().to_lowercase();
                let val = if CLES_TEXTE.contains(&cle.as_str()) {
                    let v = val.strip_prefix('"').unwrap_or(val);
                    v.strip_suffix('"').unwrap_or(v)
                } else {
                    val.trim()
                };
                cmd.cles.push((cle, val.to_string()));
            } else if let Some(c) = Cmd::depuis(l) {
                courante = Some(s.elements.len());
                s.elements.push(Element::Commande(Commande { cmd: c, cles: Vec::new() }));
            } else {
                courante = None;
                s.avertissements.push(format!("ligne {} : commande inconnue ({l})", n + 1));
            }
        }
        s
    }

    pub fn en_texte(&self) -> String {
        let mut t = String::from("\u{feff}");
        for e in &self.elements {
            match e {
                Element::Commande(c) => t += &c.en_texte(),
                Element::Commentaire(c) => c.split('\n').for_each(|l| t += &format!(":: {l}\r\n")),
            }
        }
        t
    }

    pub fn enregistrer(&self, chemin: &Path) -> Result<()> {
        std::fs::write(chemin, self.en_texte()).with_context(|| format!("écriture de {}", chemin.display()))
    }

    pub fn commandes(&self) -> impl Iterator<Item = &Commande> {
        self.elements.iter().filter_map(|e| if let Element::Commande(c) = e { Some(c) } else { None })
    }

    pub fn questions(&self) -> Vec<Question> {
        self.commandes().filter_map(Commande::question).collect()
    }

    /// Copie du script dont les valeurs par défaut sont les réponses données.
    pub fn avec_reponses(&self, reponses: &[String]) -> Script {
        let mut s = self.clone();
        let mut r = reponses.iter();
        for e in &mut s.elements {
            if let Element::Commande(c) = e {
                if c.cmd.est_question() {
                    if let Some(v) = r.next() {
                        c.ecrire("defautquestion", Some(v.replace("\r\n", "\n").replace('\n', "{RetourLigne}")));
                    }
                }
            }
        }
        s
    }

    /// Dessine la page de garde dans `doc`. `reponses` suit l'ordre de
    /// [`Script::questions`]. `grille` affiche les repères de l'éditeur.
    pub fn dessiner(&self, doc: &mut Document, ctx: &Contexte, reponses: &[String], images: &Images, grille: bool) -> Result<Vec<ObjectId>> {
        let mut jeu = JeuPolices::nouveau();
        let questions = self.questions();
        let variables = variables(&questions, reponses);
        let mut p = Peintre { doc, jeu: &mut jeu, ctx, variables: &variables, images, cache: HashMap::new(), haut: PAGE.1, reperes: grille };
        let mut feuilles = vec![Canvas::default()];
        let mut r = reponses.iter();
        if grille {
            p.grille(&mut feuilles[0]);
        }
        for c in self.commandes() {
            let rep = if c.cmd.est_question() { r.next().map(String::as_str) } else { None };
            if c.cmd == Cmd::PageSuivante {
                feuilles.push(Canvas::default());
                if grille {
                    p.grille(feuilles.last_mut().expect("feuille"));
                }
            } else {
                p.commande(feuilles.last_mut().expect("feuille"), c, rep);
            }
        }
        let ids = feuilles.into_iter().map(|cv| creer_page(doc, &jeu, cv, Vec::new())).collect();
        jeu.terminer(doc)?;
        Ok(ids)
    }

    /// Convertit le script en PDF modèle : les parties fixes deviennent le
    /// fond de page, les parties variables deviennent des champs de formulaire.
    pub fn exporter_modele(&self, images: &Images) -> Result<Document> {
        let mut doc = pdf::vide();
        let mut jeu = JeuPolices::nouveau();
        let ctx = Contexte { couleur: Couleur(0, 0, 255), accent: Couleur(232, 232, 232), ..Default::default() };
        let vars = HashMap::new();
        let mut feuilles: Vec<(Canvas, Vec<&Commande>)> = vec![Default::default()];
        let mut p = Peintre { doc: &mut doc, jeu: &mut jeu, ctx: &ctx, variables: &vars, images, cache: HashMap::new(), haut: PAGE.1, reperes: false };
        for c in self.commandes() {
            let (cv, champs) = feuilles.last_mut().expect("feuille");
            if c.cmd == Cmd::PageSuivante {
                feuilles.push(Default::default());
            } else if c.cmd.est_question() || c.couleur_dynamique() || c.lire("texte").is_some_and(|t| dynamique(t)) {
                champs.push(c);
            } else {
                p.commande(cv, c, None);
            }
        }
        let mut pages = Vec::new();
        let mut tous = Vec::new();
        for (cv, commandes) in feuilles {
            let mut annots = Vec::new();
            for c in commandes {
                exporter_champ(&mut doc, c, &mut tous, &mut annots);
            }
            pages.push(creer_page(&mut doc, &jeu, cv, annots));
        }
        jeu.terminer(&mut doc)?;
        let police = |doc: &mut Document, n: &str| doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => n, "Encoding" => "WinAnsiEncoding" });
        let (helv, gras, cour) = (police(&mut doc, "Helvetica"), police(&mut doc, "Helvetica-Bold"), police(&mut doc, "Courier"));
        doc.catalog_mut()?.set(
            "AcroForm",
            dictionary! {
                "Fields" => tous, "NeedAppearances" => true,
                "DR" => dictionary! { "Font" => dictionary! { "Helv" => helv, "HeBo" => gras, "Cour" => cour } },
                "DA" => Object::string_literal("/Helv 0 Tf 0 g"),
            },
        );
        pdf::accrocher_pages(&mut doc, &pages, false)?;
        Ok(doc)
    }
}

/// Variables du foliotage, dans l'ordre de `modele::BALISES`.
pub const VARIABLES: [&str; 5] = ["{Site}", "{Bigramme}", "{NumeroTranche}", "{ReferenceREE}", "{IndiceREE}"];

fn dynamique(t: &str) -> bool {
    t.contains("%%") || VARIABLES.iter().any(|v| t.contains(v))
}

/// Écrit un champ de formulaire. La commande d'origine est gardée dans la clé
/// privée `/REEMaker` : elle seule porte tous les réglages de dessin.
fn exporter_champ(doc: &mut Document, c: &Commande, champs: &mut Vec<Object>, annots: &mut Vec<Object>) {
    let n = champs.len() + 1;
    let zone = |x: &str, y: &str| {
        let h = c.nombre("hauteur", 20.0);
        Rect::new(c.nombre(x, 0.0), PAGE.1 - c.nombre(y, 0.0) - h, c.nombre("largeur", 100.0), h)
    };
    let q = c.question();
    let nom = q.as_ref().map(|q| q.libelle.trim().trim_end_matches(':').trim().replace('.', " ")).filter(|l| !l.is_empty()).unwrap_or_else(|| "Fixe".into());
    let mut d = dictionary! {
        "Type" => "Annot", "Subtype" => "Widget", "F" => 4,
        "T" => pdf::chaine(&format!("{nom} #{n}")),
        "TU" => pdf::chaine(&nom),
        "REEMaker" => pdf::chaine(&c.en_texte()),
    };
    if c.cmd == Cmd::MultiCheckboxQuestion {
        // Un bouton radio par case, réunis sous un même champ.
        let parent = doc.new_object_id();
        let mut fils = Vec::new();
        for (etat, x, y) in [("Oui", "debutx1", "debuty1"), ("Non", "debutx2", "debuty2")] {
            let z = zone(x, y);
            let vide = |doc: &mut Document| {
                doc.add_object(Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), Object::Real(z.l), Object::Real(z.h)] }, Vec::new()))
            };
            let (a, b) = (vide(doc), vide(doc));
            let id = doc.add_object(dictionary! {
                "Type" => "Annot", "Subtype" => "Widget", "F" => 4, "Parent" => parent,
                "Rect" => pdf::objet_rect(z), "AS" => "Off",
                "MK" => dictionary! { "CA" => Object::string_literal("8"), "BC" => vec![0.into(), 0.into(), 0.into()] },
                "AP" => dictionary! { "N" => dictionary! { etat => a, "Off" => b } },
            });
            fils.push(Object::Reference(id));
        }
        annots.extend(fils.iter().cloned());
        d.remove(b"Type");
        d.remove(b"Subtype");
        d.remove(b"F");
        d.set("FT", "Btn");
        d.set("Ff", (1i64 << 15) + (1 << 14));
        d.set("Kids", fils);
        doc.set_object(parent, d);
        champs.push(parent.into());
        return;
    }
    let ligne = c.cmd == Cmd::Ligne;
    let z = if ligne {
        let (x1, y1, x2, y2) = (c.nombre("debutx", 0.0), c.nombre("debuty", 0.0), c.nombre("finx", 0.0), c.nombre("finy", 0.0));
        Rect::new(x1.min(x2), PAGE.1 - y1.max(y2), (x1 - x2).abs().max(1.0), (y1 - y2).abs().max(1.0))
    } else {
        zone("debutx", "debuty")
    };
    d.set("Rect", pdf::objet_rect(z));
    if c.cmd == Cmd::CheckboxQuestion {
        d.set("FT", "Btn");
        d.set("MK", dictionary! { "CA" => Object::string_literal("8"), "BC" => vec![0.into(), 0.into(), 0.into()] });
        d.set("AS", "Off");
    } else {
        d.set("FT", "Tx");
        let mut ff = 0i64;
        if q.is_none() {
            ff |= 1;
        }
        if q.as_ref().is_some_and(|q| q.obligatoire) {
            ff |= 2;
        }
        if c.cmd.multiligne() {
            ff |= 1 << 12;
        }
        d.set("Ff", ff);
        d.set("Q", c.entier("alignlargeur", 0));
        let p = c.police();
        d.set("DA", Object::string_literal(format!("/{} {} Tf 0 g", if p.mono { "Cour" } else if p.gras { "HeBo" } else { "Helv" }, c.nombre("taillepolice", 10.0))));
        let v = q.map(|q| q.defaut).or_else(|| c.lire("texte").map(|t| t.replace("{RetourLigne}", "\n"))).unwrap_or_default();
        if !v.is_empty() {
            d.set("V", pdf::chaine(&v));
        }
    }
    let id = doc.add_object(d);
    champs.push(id.into());
    annots.push(id.into());
}

fn creer_page(doc: &mut Document, jeu: &JeuPolices, cv: Canvas, annots: Vec<Object>) -> ObjectId {
    let res = cv.ressources(jeu);
    let mut flux = Stream::new(dictionary! {}, cv.contenu.into_bytes());
    let _ = flux.compress();
    let contenu = doc.add_object(flux);
    let mut d = dictionary! {
        "Type" => "Page",
        "MediaBox" => vec![0.into(), 0.into(), (PAGE.0 as i64).into(), (PAGE.1 as i64).into()],
        "Resources" => res, "Contents" => contenu,
    };
    if !annots.is_empty() {
        d.set("Annots", annots);
    }
    doc.add_object(d)
}

pub fn variables(questions: &[Question], reponses: &[String]) -> HashMap<String, String> {
    questions.iter().zip(reponses).filter(|(q, _)| !q.variable.is_empty()).map(|(q, r)| (q.variable.to_lowercase(), r.clone())).collect()
}

/// Dossiers où chercher les images des pages de garde.
#[derive(Clone, Default, Debug)]
pub struct Images {
    pub dossiers: Vec<PathBuf>,
}

impl Images {
    fn lire(&self, chemin: &str) -> Option<Vec<u8>> {
        let rel = chemin.replace('\\', "/");
        let nom = rel.rsplit('/').next().unwrap_or(&rel).to_string();
        for d in &self.dossiers {
            // Les modèles d'origine visent « ../Img_resource/x » depuis Img_resource.
            for c in [d.join(&rel), d.join(&nom)] {
                if let Ok(o) = std::fs::read(c) {
                    return Some(o);
                }
            }
        }
        (nom.eq_ignore_ascii_case("logoedf.png")).then(|| include_bytes!("../assets/images/logoedf.png").to_vec())
    }
}

/// Exécute les commandes de dessin d'un script.
pub struct Peintre<'a> {
    pub doc: &'a mut Document,
    pub jeu: &'a mut JeuPolices,
    pub ctx: &'a Contexte,
    pub variables: &'a HashMap<String, String>,
    pub images: &'a Images,
    pub cache: HashMap<String, Option<ObjectId>>,
    /// Ordonnée du haut de la page.
    pub haut: f64,
    pub reperes: bool,
}

impl Peintre<'_> {
    pub fn substituer(&self, t: &str) -> String {
        let c = self.ctx;
        let mut t = t
            .replace("{RetourLigne}", "\n")
            .replace("{Site}", &c.site)
            .replace("{Bigramme}", &c.bigramme)
            .replace("{NumeroTranche}", &c.tranche)
            .replace("{ReferenceREE}", &c.reference)
            .replace("{IndiceREE}", &c.indice);
        for (n, v) in self.variables {
            t = t.replace(&format!("%%{n}%%"), v);
        }
        t
    }

    pub fn commande(&mut self, cv: &mut Canvas, c: &Commande, reponse: Option<&str>) {
        let couleur = c.couleur("", self.ctx);
        let epaisseur = c.nombre("epaisseur", 1.0);
        let (l, h) = (c.nombre("largeur", 100.0), c.nombre("hauteur", 20.0));
        let haut = self.haut;
        let zone = |x: &str, y: &str| Rect::new(c.nombre(x, 0.0), haut - c.nombre(y, 0.0) - h, l, h);
        let r = zone("debutx", "debuty");
        let coche = |d: &str| d.trim().eq_ignore_ascii_case("oui");
        let defaut = c.lire("defautquestion").unwrap_or_default();
        let repere = |cv: &mut Canvas, actif: bool, r: Rect| {
            if actif {
                cv.fond(JAUNE);
                cv.rectangle(r, "f");
            }
        };
        match c.cmd {
            Cmd::Ligne => {
                cv.trait_(couleur, epaisseur);
                cv.ligne(r.x, haut - c.nombre("debuty", 0.0), c.nombre("finx", 0.0), haut - c.nombre("finy", 0.0));
            }
            Cmd::RectangleVide => {
                cv.trait_(couleur, epaisseur);
                cv.rectangle(r, "S");
            }
            Cmd::RectangleGrille => {
                cv.trait_(couleur, epaisseur);
                cv.rectangle(r, "S");
                let (nc, nl) = (c.entier("nombrecolonne", 0).clamp(0, 500), c.entier("nombreligne", 0).clamp(0, 500));
                for i in 1..nc {
                    let x = r.x + l * i as f64 / nc as f64;
                    cv.ligne(x, r.y, x, r.y + h);
                }
                for i in 1..nl {
                    let y = r.y + h * i as f64 / nl as f64;
                    cv.ligne(r.x, y, r.x + l, y);
                }
            }
            Cmd::RectangleRemplis => {
                cv.trait_(couleur, epaisseur);
                cv.fond(c.couleur("remplis", self.ctx));
                cv.rectangle(r, "B");
            }
            Cmd::Texte | Cmd::TexteMulti | Cmd::TexteQuestion | Cmd::TexteMultiQuestion => {
                let question = c.cmd.est_question();
                let texte = self.substituer(if question { reponse.unwrap_or(defaut) } else { c.lire("texte").unwrap_or_default() });
                let texte = if question { texte.trim() } else { &texte };
                self.texte(cv, c, texte, r, couleur, self.reperes && question);
            }
            Cmd::Checkbox => {
                cv.trait_(couleur, epaisseur);
                cv.croix(r);
                cv.rectangle(r, "S");
            }
            Cmd::CheckboxQuestion => {
                repere(cv, self.reperes, r);
                cv.trait_(couleur, epaisseur);
                if coche(reponse.unwrap_or(defaut)) {
                    cv.croix(r);
                }
                cv.rectangle(r, "S");
            }
            Cmd::MultiCheckboxQuestion => {
                let (a, b) = (zone("debutx1", "debuty1"), zone("debutx2", "debuty2"));
                repere(cv, self.reperes, a);
                repere(cv, self.reperes, b);
                cv.trait_(couleur, epaisseur);
                cv.rectangle(a, "S");
                cv.rectangle(b, "S");
                cv.croix(if coche(reponse.unwrap_or(defaut)) { a } else { b });
            }
            Cmd::Image => {
                let chemin = c.lire("chemin").unwrap_or_default().to_string();
                let id = match self.cache.get(&chemin) {
                    Some(id) => *id,
                    None => {
                        let id = self.images.lire(&chemin).and_then(|o| ajouter_image(self.doc, &o).ok()).map(|i| i.0);
                        self.cache.insert(chemin, id);
                        id
                    }
                };
                if let Some(id) = id {
                    cv.image(id, r);
                }
            }
            Cmd::PageSuivante => {}
        }
    }

    fn texte(&mut self, cv: &mut Canvas, c: &Commande, texte: &str, r: Rect, couleur: Couleur, repere: bool) {
        let p = c.police();
        let (ah, av) = c.alignements();
        let max = c.nombre("taillepolice", 10.0);
        let split = c.entier("split", 0).min(500);
        if repere {
            cv.fond(JAUNE);
            cv.rectangle(r, "f");
        }
        cv.fond(couleur);
        if split > 1 && !c.cmd.multiligne() {
            let pas = r.l / split as f64;
            // Même corps pour toutes les cases, limité par le caractère le plus large.
            let taille = texte.chars().take(split as usize).map(|ch| ajuster(p, &ch.to_string(), pas, r.h, max, false).0).fold(max.min(r.h / p.interligne(1.0)), f64::min);
            for (i, ch) in texte.chars().take(split as usize).enumerate() {
                cv.bloc_texte(self.doc, self.jeu, p, taille, Rect::new(r.x + pas * i as f64, r.y, pas, r.h), ah, av, &[ch.to_string()]);
            }
            return;
        }
        if texte.trim().is_empty() {
            return;
        }
        let (taille, lignes) = ajuster(p, texte, r.l, r.h, max, c.cmd.multiligne());
        cv.bloc_texte(self.doc, self.jeu, p, taille, r, ah, av, &lignes);
    }

    fn grille(&mut self, cv: &mut Canvas) {
        for (pas, gris, e) in [(10, 217, 0.2), (100, 178, 0.5)] {
            cv.trait_(Couleur(gris, gris, gris), e);
            for x in (0..=PAGE.0 as i32).step_by(pas) {
                cv.ligne(x as f64, 0.0, x as f64, PAGE.1);
            }
            for y in (0..=PAGE.1 as i32).step_by(pas) {
                cv.ligne(0.0, PAGE.1 - y as f64, PAGE.0, PAGE.1 - y as f64);
            }
        }
        cv.fond(Couleur(140, 140, 140));
        for x in (0..=500).step_by(100) {
            cv.texte(self.doc, self.jeu, Police::NORMALE, 5.0, x as f64 + 2.0, PAGE.1 - 7.0, &x.to_string());
        }
        for y in (100..=800).step_by(100) {
            cv.texte(self.doc, self.jeu, Police::NORMALE, 5.0, 2.0, PAGE.1 - y as f64 - 7.0, &y.to_string());
        }
    }
}
