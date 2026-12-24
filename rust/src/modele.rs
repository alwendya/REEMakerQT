//! Page de garde à partir d'un PDF modèle adapté par du texte dynamique.
//!
//! Deux façons de rendre un modèle dynamique, combinables :
//! * des balises `{...}` écrites dans le texte (Word, LibreOffice...) :
//!   `{Site}`, `{Référence REE}`, ou n'importe quel libellé qui devient alors
//!   une question posée à l'utilisateur ;
//! * des champs de formulaire PDF, préremplis puis gardés modifiables, ou aplatis.

use crate::canvas::{ajuster, couper, nb, AlignH, AlignV, Canvas, Couleur, Rect};
use crate::largeurs14 as l14;
use crate::pdf::{self, attribut, dict_de, resoudre, Geometrie};
use crate::polices::{JeuPolices, Police};
use crate::script::{cp1252, variables, Cmd, Genre, Images, Peintre, Question, Script, VARIABLES};
use crate::tampon::Contexte;
use anyhow::{anyhow, Result};
use lopdf::content::{Content, Operation};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use std::collections::HashMap;
use std::path::Path;
use unicode_normalization::UnicodeNormalization;

type Mat = [f64; 6];

fn mul(a: Mat, b: Mat) -> Mat {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

const IDENTITE: Mat = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// Valeurs fournies par le foliotage, et leur description pour l'aide.
pub const BALISES: [(&str, &str); 10] = [
    ("Site", "nom du site"),
    ("Bigramme", "bigramme du site"),
    ("NumeroTranche", "numéro de la tranche"),
    ("ReferenceREE", "référence du REE"),
    ("IndiceREE", "indice du REE"),
    ("Cycle", "cycle de la tranche"),
    ("PremierFolio", "numéro du premier folio"),
    ("DernierFolio", "numéro du dernier folio"),
    ("NombreFolios", "nombre de folios"),
    ("DateDuJour", "date de génération"),
];

/// Rang de `{Bigramme}` dans [`BALISES`].
pub const BIGRAMME: usize = 1;

pub(crate) fn cle(nom: &str) -> String {
    nom.nfd().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase()
}

fn balise_auto(nom: &str) -> Option<usize> {
    Some(match cle(nom).as_str() {
        "site" | "nomdusite" | "nomsite" => 0,
        "bigramme" | "bigrammesite" | "bigrammedusite" => BIGRAMME,
        "tranche" | "numerotranche" | "numerodetranche" | "ntranche" => 2,
        "ree" | "referenceree" | "referenceduree" | "refree" => 3,
        "indice" | "indiceree" | "indiceduree" => 4,
        "cycle" => 5,
        "premierfolio" => 6,
        "dernierfolio" => 7,
        "nombrefolios" | "nombredefolios" => 8,
        "datedujour" => 9,
        _ => return None,
    })
}

fn valeur_auto(i: usize, c: &Contexte) -> String {
    match i {
        0 => c.site.clone(),
        BIGRAMME => c.bigramme.clone(),
        2 => c.tranche.clone(),
        3 => c.reference.clone(),
        4 => c.indice.clone(),
        5 => c.cycle.clone(),
        6 => c.premier_folio.clone(),
        7 => c.dernier_folio.clone(),
        8 => c.nombre_folios.clone(),
        _ => chrono::Local::now().format("%d/%m/%Y").to_string(),
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Source {
    Auto(usize),
    Question(usize),
}

#[derive(Clone, Debug, PartialEq)]
struct Balise {
    source: Source,
    align: AlignH,
    largeur: Option<f64>,
    couleur_tranche: bool,
}

/// Un caractère du texte de la page.
#[derive(Clone, Debug)]
struct Glyphe {
    op: usize,
    elem: usize,
    debut: usize,
    fin: usize,
    texte: String,
    /// Direction d'écriture et position dans la page.
    m: Mat,
    avance: f64,
    taille: f64,
    corps: f64,
    /// Équivalent `TJ` de l'avance, pour retirer le caractère sans décaler la suite.
    millieme: f64,
    police: String,
    style: Police,
    mode: i64,
    couleur: Vec<Operation>,
}

#[derive(Clone, Debug)]
enum Piece {
    Fixe(Glyphe),
    Dynamique(Balise, Glyphe),
}

/// Portion de ligne contenant au moins une balise.
#[derive(Clone, Debug)]
struct Segment {
    pieces: Vec<Piece>,
    align: AlignH,
    longueur: f64,
}

#[derive(Clone, Debug)]
struct Champ {
    id: ObjectId,
    rect: Rect,
    rotation: i64,
    genre: GenreChamp,
}

#[derive(Clone, Debug)]
enum GenreChamp {
    /// Champ créé par l'export d'un script : commande d'origine.
    Script(Box<crate::script::Commande>, Option<usize>),
    Texte { source: SourceTexte, da: String, align: AlignH, multi: bool, cases: usize, police: Police },
    Case { question: usize, etat: String },
    /// Emplacement de signature encore vide.
    Signature,
    Ignorer,
}

impl Champ {
    /// Champ que l'utilisateur pourra encore modifier dans le document produit.
    fn gardable(&self) -> bool {
        !matches!(self.genre, GenreChamp::Ignorer | GenreChamp::Script(_, None))
    }
    /// Largeur et hauteur du champ une fois redressé.
    fn taille(&self) -> (f64, f64) {
        if self.rotation % 180 == 0 { (self.rect.l, self.rect.h) } else { (self.rect.h, self.rect.l) }
    }
    fn matrice(&self) -> Mat {
        Geometrie { zone: self.rect, rotation: self.rotation }.matrice()
    }
}

#[derive(Clone, Debug)]
enum SourceTexte {
    Valeur(Source),
    Gabarit(String),
}

#[derive(Clone)]
struct PageModele {
    id: ObjectId,
    ops: Vec<Operation>,
    profondeur: i64,
    segments: Vec<Segment>,
    retires: Vec<(usize, usize, usize, usize, f64)>,
    champs: Vec<Champ>,
}

/// Emplacement d'une question : numéro de page, puis rectangle dans la page vue.
#[derive(Clone, Debug)]
struct Place {
    question: usize,
    page: u32,
    rect: Rect,
}

/// PDF modèle analysé.
#[derive(Clone)]
pub struct Modele {
    doc: Document,
    pages: Vec<PageModele>,
    pub questions: Vec<Question>,
    /// Balises automatiques reconnues (indices de [`BALISES`]).
    pub automatiques: Vec<usize>,
    pub avertissements: Vec<String>,
    /// Emplacements relevés pendant l'analyse, dans l'ordre de lecture du fichier.
    places: Vec<Place>,
    /// Rangs imposés par `ordre=N`, par indice de question.
    ordres: HashMap<usize, u32>,
}

impl Modele {
    pub fn charger(chemin: &Path) -> Result<Modele> {
        Self::analyser(pdf::charger(chemin)?)
    }

    pub fn nombre_pages(&self) -> usize {
        self.pages.len()
    }

    pub fn analyser(doc: Document) -> Result<Modele> {
        let mut m = Modele { doc, pages: Vec::new(), questions: Vec::new(), automatiques: Vec::new(), avertissements: Vec::new(), places: Vec::new(), ordres: HashMap::new() };
        let mut parents = HashMap::new();
        for (n, id) in m.doc.get_pages() {
            let doc = std::mem::take(&mut m.doc);
            let page = m.analyser_page(&doc, id, n, &mut parents);
            m.doc = doc;
            m.pages.push(page?);
        }
        m.ordonner();
        m.automatiques.sort();
        if m.questions.is_empty() && m.automatiques.is_empty() {
            m.avertissements.push("aucun texte dynamique trouvé : la page sera insérée telle quelle".into());
        }
        Ok(m)
    }

    /// Pose les questions dans l'ordre de `ordre=N`, puis de lecture de la page.
    fn ordonner(&mut self) {
        // Sans emplacement (champ issu d'un script), l'ordre du script est gardé.
        let mut rang: Vec<Option<usize>> = vec![None; self.questions.len()];
        for (r, q) in ordre_de_lecture(std::mem::take(&mut self.places)).into_iter().enumerate() {
            rang[q].get_or_insert(r);
        }
        let mut ordre: Vec<usize> = (0..self.questions.len()).collect();
        ordre.sort_by_key(|q| (self.ordres.get(q).copied().unwrap_or(u32::MAX), rang[*q]));
        self.ordres.clear();
        let mut nouveau = vec![0; ordre.len()];
        for (n, q) in ordre.iter().enumerate() {
            nouveau[*q] = n;
        }
        self.questions = ordre.iter().map(|q| self.questions[*q].clone()).collect();
        // Les pages désignent les questions par leur indice.
        let suivre = |s: &mut Source| {
            if let Source::Question(i) = s {
                *i = nouveau[*i];
            }
        };
        for p in &mut self.pages {
            for piece in p.segments.iter_mut().flat_map(|s| &mut s.pieces) {
                if let Piece::Dynamique(b, _) = piece {
                    suivre(&mut b.source);
                }
            }
            for c in &mut p.champs {
                match &mut c.genre {
                    GenreChamp::Script(_, Some(i)) | GenreChamp::Case { question: i, .. } => *i = nouveau[*i],
                    GenreChamp::Texte { source: SourceTexte::Valeur(s), .. } => suivre(s),
                    _ => {}
                }
            }
        }
    }

    /// Valeur désignée par `nom`, relevé à l'emplacement `rect` de la page vue.
    fn source(&mut self, nom: &str, page: u32, rect: Rect) -> Source {
        if let Some(i) = balise_auto(nom) {
            if !self.automatiques.contains(&i) {
                self.automatiques.push(i);
            }
            return Source::Auto(i);
        }
        let k = cle(nom);
        let question = self.questions.iter().position(|q| cle(&q.libelle) == k).unwrap_or_else(|| {
            self.questions.push(Question::simple(nom.trim()));
            self.questions.len() - 1
        });
        self.places.push(Place { question, page, rect });
        Source::Question(question)
    }

    /// Interprète `libellé|option|option=valeur`.
    fn balise(&mut self, texte: &str, page: u32, rect: Rect) -> Balise {
        let mut parts = texte.split('|').map(str::trim);
        let source = self.source(parts.next().unwrap_or_default(), page, rect);
        let mut b = Balise { source: source.clone(), align: AlignH::Gauche, largeur: None, couleur_tranche: false };
        for o in parts {
            let (n, v) = o.split_once('=').map_or((o, ""), |(a, b)| (a, b.trim()));
            let n = cle(n);
            match n.as_str() {
                "centre" | "center" | "milieu" => b.align = AlignH::Milieu,
                "droite" => b.align = AlignH::Droite,
                "gauche" => b.align = AlignH::Gauche,
                "largeur" => b.largeur = v.replace(',', ".").parse().ok().filter(|l| *l > 0.0),
                "couleur" | "tranche" => b.couleur_tranche = true,
                _ => {
                    let Source::Question(i) = source else { continue };
                    let q = &mut self.questions[i];
                    match n.as_str() {
                        "obligatoire" => q.obligatoire = true,
                        "majuscule" | "majuscules" => q.majuscule = true,
                        "minuscule" | "minuscules" => q.minuscule = true,
                        "chiffre" | "chiffres" => q.chiffre = true,
                        "multiligne" | "multi" => q.genre = Genre::Multiligne,
                        "case" => {
                            q.genre = Genre::Case;
                            q.defaut = "non".into();
                        }
                        "max" => q.max = v.parse().ok().filter(|m| *m > 0),
                        "aide" => q.aide = v.into(),
                        "defaut" => q.defaut = v.into(),
                        "ordre" => match v.parse() {
                            Ok(r) => { self.ordres.insert(i, r); }
                            Err(_) => self.avertissements.push(format!("« {o} » : un nombre entier est attendu dans {{{texte}}}")),
                        },
                        _ => self.avertissements.push(format!("option « {o} » inconnue dans {{{texte}}}")),
                    }
                }
            }
        }
        b
    }

    fn analyser_page(&mut self, doc: &Document, id: ObjectId, n: u32, parents: &mut HashMap<ObjectId, usize>) -> Result<PageModele> {
        let contenu = doc.get_page_content(id);
        let ops = Content::decode(&contenu).map_err(|e| anyhow!("page {n} du modèle illisible : {e}"))?.operations;
        let (glyphes, profondeur) = interpreter(doc, id, &ops);
        let mut page = PageModele { id, ops, profondeur, segments: Vec::new(), retires: Vec::new(), champs: Vec::new() };
        let geo = Geometrie::de(doc, id);
        for ligne in lignes(glyphes) {
            self.analyser_ligne(ligne, n, geo, &mut page);
        }
        let annots = attribut(doc, id, b"Annots").and_then(|o| o.as_array().ok()).cloned().unwrap_or_default();
        for a in annots {
            let Ok(aid) = a.as_reference() else { continue };
            let Ok(d) = doc.get_dictionary(aid) else { continue };
            if d.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Widget".as_slice()) {
                let c = self.analyser_champ(doc, aid, d, n, geo, parents);
                page.champs.push(c);
            }
        }
        Ok(page)
    }

    fn analyser_ligne(&mut self, ligne: Vec<Glyphe>, n: u32, geo: Geometrie, page: &mut PageModele) {
        let texte: String = ligne.iter().map(|g| g.texte.as_str()).collect();
        if !texte.contains('{') {
            return;
        }
        // Position en octets de chaque glyphe dans le texte de la ligne.
        let mut pos = Vec::with_capacity(ligne.len() + 1);
        let mut p = 0;
        for g in &ligne {
            pos.push(p);
            p += g.texte.len();
        }
        pos.push(p);
        let mut trouvees: Vec<(usize, usize, Balise)> = Vec::new();
        let mut i = 0;
        while let Some(o) = texte[i..].find('{').map(|x| x + i) {
            let Some(f) = texte[o..].find('}').map(|x| x + o) else {
                let extrait: String = texte[o..].chars().take(30).collect();
                self.avertissements.push(format!("page {n} : « {extrait} » n'est pas refermée sur la même ligne"));
                break;
            };
            let nom = &texte[o + 1..f];
            if let Some(o2) = nom.rfind('{') {
                i = o + 1 + o2;
                continue;
            }
            if !cle(nom.split('|').next().unwrap_or_default()).is_empty() {
                let g = &ligne[pos.partition_point(|p| *p <= o) - 1];
                let b = self.balise(nom, n, geo.vers_vue(cadre(g)));
                trouvees.push((o, f + 1, b));
            }
            i = f + 1;
        }
        if trouvees.is_empty() {
            return;
        }
        let mut pieces = Vec::new();
        let mut k = 0;
        while k < ligne.len() {
            if let Some((_, f, b)) = trouvees.iter().find(|(o, f, _)| pos[k] < *f && pos[k + 1] > *o) {
                pieces.push(Piece::Dynamique(b.clone(), ligne[k].clone()));
                while k < ligne.len() && pos[k] < *f {
                    k += 1;
                }
            } else {
                pieces.push(Piece::Fixe(ligne[k].clone()));
                k += 1;
            }
        }
        let align = trouvees.iter().map(|t| t.2.align).find(|a| *a != AlignH::Gauche).unwrap_or_default();
        // Alignée à gauche, seule la fin de ligne après la première balise bouge.
        let premier = if align == AlignH::Gauche { pieces.iter().position(|p| matches!(p, Piece::Dynamique(..))).unwrap_or(0) } else { 0 };
        let pieces: Vec<Piece> = pieces.drain(premier..).collect();
        let (Piece::Fixe(d) | Piece::Dynamique(_, d)) = &pieces[0];
        let debut = ligne.iter().position(|g| (g.op, g.elem, g.debut) == (d.op, d.elem, d.debut)).unwrap_or(0);
        let fin = ligne.last().expect("ligne non vide");
        let longueur = distance(&ligne[debut], fin) + fin.avance;
        page.retires.extend(ligne[debut..].iter().map(|g| (g.op, g.elem, g.debut, g.fin, g.millieme)));
        page.segments.push(Segment { pieces, align, longueur });
    }

    fn analyser_champ(&mut self, doc: &Document, id: ObjectId, d: &Dictionary, n: u32, geo: Geometrie, parents: &mut HashMap<ObjectId, usize>) -> Champ {
        let herite = |cle: &[u8]| attribut(doc, id, cle);
        let r: Vec<f64> = d.get(b"Rect").ok().and_then(|o| resoudre(doc, o).as_array().ok()).map(|a| a.iter().filter_map(|o| pdf::nombre(doc, o)).collect()).unwrap_or_default();
        let rect = if let [a, b, c, e] = r[..] { Rect::new(a.min(c), b.min(e), (a - c).abs(), (b - e).abs()) } else { Rect::new(0.0, 0.0, 0.0, 0.0) };
        let vue = geo.vers_vue(rect);
        let mk = dict_de(doc, d, b"MK");
        let rotation = mk.and_then(|m| m.get(b"R").ok()).and_then(|o| pdf::nombre(doc, o)).unwrap_or(0.0) as i64;
        let mut champ = Champ { id, rect, rotation: rotation.rem_euclid(360), genre: GenreChamp::Ignorer };
        let ff = herite(b"Ff").and_then(|o| o.as_i64().ok()).unwrap_or(0);
        let ft = herite(b"FT").and_then(|o| o.as_name().ok()).unwrap_or_default();
        let nom = herite(b"TU").map(pdf::texte_pdf).filter(|t| !t.trim().is_empty()).or_else(|| herite(b"T").map(pdf::texte_pdf)).unwrap_or_else(|| "Champ".into());
        // `aide` : seul un libellé distinct du nom technique vaut pour l'utilisateur.
        let parent = d.get(b"Parent").ok().and_then(|o| o.as_reference().ok()).filter(|_| !d.has(b"T"));

        if let Some(cmd) = herite(b"REEMaker").map(pdf::texte_pdf).and_then(|t| Script::depuis_texte(&t).commandes().next().cloned()) {
            if cmd.cmd == Cmd::MultiCheckboxQuestion {
                let k = parent.unwrap_or(id);
                let q = *parents.entry(k).or_insert_with(|| {
                    let q = cmd.question().expect("commande question");
                    self.questions.push(q);
                    self.questions.len() - 1
                });
                champ.genre = GenreChamp::Case { question: q, etat: etat_actif(doc, d).unwrap_or_default().to_lowercase() };
                return champ;
            }
            let q = cmd.question().map(|q| {
                self.questions.push(q);
                self.questions.len() - 1
            });
            for (i, b) in VARIABLES.iter().enumerate() {
                if cmd.lire("texte").is_some_and(|t| t.contains(b)) && !self.automatiques.contains(&i) {
                    self.automatiques.push(i);
                }
            }
            champ.genre = GenreChamp::Script(Box::new(cmd), q);
            return champ;
        }
        match ft {
            b"Tx" | b"Ch" => {
                let v = herite(b"V").or_else(|| herite(b"DV")).filter(|o| o.as_str().is_ok()).map(pdf::texte_pdf).unwrap_or_default();
                let multi = ft == b"Tx" && ff & (1 << 12) != 0;
                let max = herite(b"MaxLen").and_then(|o| o.as_i64().ok()).filter(|m| *m > 0);
                let source = if v.contains('{') && v.contains('}') {
                    let mut reste = v.as_str();
                    while let Some((nom, suite)) = reste.split_once('{').and_then(|(_, r)| r.split_once('}')) {
                        if cle(nom) != "retourligne" {
                            self.balise(nom, n, vue);
                        }
                        reste = suite;
                    }
                    SourceTexte::Gabarit(v)
                } else if ff & 1 != 0 && balise_auto(&nom).is_none() {
                    SourceTexte::Gabarit(v)
                } else {
                    let s = self.source(&nom, n, vue);
                    if let Source::Question(i) = s {
                        let options: Vec<String> = herite(b"Opt").and_then(|o| o.as_array().ok()).map(|a| {
                            a.iter().map(|o| match resoudre(doc, o) { Object::Array(p) => pdf::texte_pdf(p.last().unwrap_or(&Object::Null)), o => pdf::texte_pdf(o) }).collect()
                        }).unwrap_or_default();
                        let q = &mut self.questions[i];
                        q.defaut = v;
                        q.obligatoire |= ff & 2 != 0;
                        q.max = q.max.or(max.map(|m| m as usize));
                        if multi {
                            q.genre = Genre::Multiligne;
                        } else if ft == b"Ch" && !options.is_empty() {
                            q.genre = Genre::Choix(options);
                        }
                    }
                    SourceTexte::Valeur(s)
                };
                let da = herite(b"DA").or_else(|| doc.catalog().ok().and_then(|c| dict_de(doc, c, b"AcroForm")).and_then(|f| f.get(b"DA").ok())).map(pdf::texte_pdf).unwrap_or_default();
                let res = da.split_whitespace().find_map(|t| t.strip_prefix('/')).unwrap_or_default().to_string();
                let base = doc.catalog().ok().and_then(|c| dict_de(doc, c, b"AcroForm")).and_then(|f| dict_de(doc, f, b"DR")).and_then(|r| dict_de(doc, r, b"Font")).and_then(|f| dict_de(doc, f, res.as_bytes())).and_then(|f| f.get(b"BaseFont").ok()?.as_name().ok()).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or(res);
                champ.genre = GenreChamp::Texte {
                    source,
                    da,
                    align: match herite(b"Q").and_then(|o| o.as_i64().ok()) { Some(1) => AlignH::Milieu, Some(2) => AlignH::Droite, _ => AlignH::Gauche },
                    multi,
                    cases: if ff & (1 << 24) != 0 { max.unwrap_or(0) as usize } else { 0 },
                    police: Police::depuis_nom(&base),
                };
            }
            b"Btn" if ff & (1 << 16) == 0 => {
                let etat = etat_actif(doc, d).unwrap_or_else(|| "Oui".into());
                let radio = ff & (1 << 15) != 0;
                let i = match self.source(&nom, n, vue) {
                    Source::Question(i) => i,
                    Source::Auto(_) => return champ,
                };
                let v = herite(b"V").and_then(|o| o.as_name().ok()).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default();
                let q = &mut self.questions[i];
                q.obligatoire |= ff & 2 != 0;
                if radio {
                    if !matches!(q.genre, Genre::Choix(_)) {
                        q.genre = Genre::Choix(Vec::new());
                        q.defaut = if v == "Off" { String::new() } else { v };
                    }
                    if let Genre::Choix(l) = &mut q.genre {
                        if !l.contains(&etat) {
                            l.push(etat.clone());
                        }
                    }
                    champ.genre = GenreChamp::Case { question: i, etat };
                } else {
                    q.genre = Genre::Case;
                    q.defaut = if !v.is_empty() && v != "Off" { "oui" } else { "non" }.into();
                    champ.genre = GenreChamp::Case { question: i, etat: "oui".into() };
                }
            }
            b"Sig" if herite(b"V").is_none() => champ.genre = GenreChamp::Signature,
            _ => {}
        }
        champ
    }

    /// Le modèle a des champs que `garder` laisserait modifiables.
    pub fn a_des_champs(&self) -> bool {
        self.pages.iter().flat_map(|p| &p.champs).any(|c| match &c.genre {
            GenreChamp::Ignorer => false,
            GenreChamp::Script(_, q) => q.is_some(),
            _ => true,
        })
    }

    /// Remplit le modèle et ajoute ses pages aux objets de `dest`. Avec `garder`,
    /// les champs de formulaire restent modifiables ; sinon ils sont aplatis.
    pub fn remplir(&self, dest: &mut Document, ctx: &Contexte, reponses: &[String], images: &Images, garder: bool) -> Result<Vec<ObjectId>> {
        let doc = self.remplir_document(ctx, reponses, images, garder)?;
        pdf::importer_pages(dest, doc)
    }

    pub fn remplir_document(&self, ctx: &Contexte, reponses: &[String], images: &Images, garder: bool) -> Result<Document> {
        let mut doc = self.doc.clone();
        let mut formulaire = Formulaire::default();
        let mut jeu = JeuPolices::nouveau();
        let vars = variables(&self.questions, reponses);
        let valeur = |s: &Source| match s {
            Source::Auto(i) => valeur_auto(*i, ctx),
            Source::Question(i) => reponses.get(*i).cloned().unwrap_or_else(|| self.questions[*i].defaut.clone()),
        };
        for p in &self.pages {
            let geo = Geometrie::de(&doc, p.id);
            let mut avant = Canvas::default();
            let mut apres = Canvas::default();
            for s in &p.segments {
                self.dessiner_segment(&mut doc, &mut jeu, &mut apres, s, geo, ctx, &valeur);
            }
            let mut retirees = Vec::new();
            for c in &p.champs {
                let garde = garder && c.rect.l > 4.0 && c.rect.h > 0.0;
                if !(garde && c.gardable()) {
                    retirees.push(c.id);
                }
                match &c.genre {
                    GenreChamp::Ignorer => {}
                    GenreChamp::Signature => {
                        if garde {
                            formulaire.widgets.push(c.id);
                        }
                    }
                    GenreChamp::Script(cmd, q) => {
                        let mut cmd = (**cmd).clone();
                        let haut = geo.zone.y + geo.zone.h;
                        if cmd.cmd != Cmd::Ligne {
                            // Le champ a pu être déplacé ou redimensionné dans un éditeur PDF.
                            for (k, v) in [("debutx", c.rect.x), ("debuty", haut - c.rect.y - c.rect.h), ("largeur", c.rect.l), ("hauteur", c.rect.h)] {
                                cmd.ecrire(k, Some(nb(v)));
                            }
                        }
                        let rep = q.map(|i| valeur(&Source::Question(i)));
                        let mut peintre = Peintre { doc: &mut doc, jeu: &mut jeu, ctx, variables: &vars, images, cache: HashMap::new(), haut, reperes: false };
                        if let (true, Some(rep)) = (garde, &rep) {
                            // Dessiné aux coordonnées de la page : la zone du champ sert de cadre.
                            let vue = |cv: Canvas, doc: &mut Document, jeu: &JeuPolices, marge: f64| {
                                let r = Rect::new(c.rect.x - marge, c.rect.y - marge, c.rect.l + 2.0 * marge, c.rect.h + 2.0 * marge);
                                (cv.en_apparence(doc, jeu, r, IDENTITE), r)
                            };
                            if cmd.cmd == Cmd::CheckboxQuestion {
                                let [on, off] = ["oui", "non"].map(|v| {
                                    let mut cv = Canvas::default();
                                    peintre.commande(&mut cv, &cmd, Some(v));
                                    vue(cv, peintre.doc, peintre.jeu, cmd.nombre("epaisseur", 1.0) / 2.0)
                                });
                                peintre.doc.get_dictionary_mut(c.id)?.set("Rect", pdf::objet_rect(on.1));
                                formulaire.cocher(peintre.doc, c.id, b"Oui", rep.trim().eq_ignore_ascii_case("oui"), on.0, off.0)?;
                            } else {
                                let t = peintre.substituer(rep).trim().to_string();
                                let (police, max, multi) = (cmd.police(), cmd.nombre("taillepolice", 10.0), cmd.cmd == Cmd::TexteMultiQuestion);
                                let cases = if multi { 0 } else { cmd.entier("split", 0).clamp(0, 500) as usize };
                                let reduit = cases < 2 && !t.is_empty() && ajuster(police, &t, c.rect.l, c.rect.h, max, multi).0 < max - 0.01;
                                let mut cv = Canvas::default();
                                cv.contenu.push_str("/Tx BMC\nq\n");
                                peintre.commande(&mut cv, &cmd, Some(rep));
                                cv.contenu.push_str("Q\nEMC\n");
                                let (forme, _) = vue(cv, peintre.doc, peintre.jeu, 0.0);
                                let style = StyleChamp { taille: if reduit { 0.0 } else { max }, couleur: cmd.couleur("", ctx), cases };
                                formulaire.ecrire(peintre.doc, c.id, &t, &style, forme)?;
                            }
                            continue;
                        }
                        // Les formes passent sous le contenu fixe, les textes dessus.
                        let cv = if cmd.cmd == Cmd::RectangleRemplis { &mut avant } else { &mut apres };
                        peintre.commande(cv, &cmd, rep.as_deref());
                    }
                    GenreChamp::Texte { source, da, align, multi, cases, police } => {
                        let t = match source {
                            SourceTexte::Valeur(s) => valeur(s),
                            SourceTexte::Gabarit(g) => self.gabarit(g, &valeur),
                        };
                        let mut cv = Canvas::default();
                        let (l, h) = if garde { c.taille() } else { orienter(&mut cv, c) };
                        self.fond_champ(&doc, c.id, &mut cv, l, h);
                        if garde {
                            cv.contenu.push_str("/Tx BMC\nq\n");
                        }
                        cv.fond(couleur_da(da));
                        let max = taille_da(da);
                        let taille = dessiner_champ(&mut doc, &mut jeu, &mut cv, *police, max, &t, l, h, *align, *multi, *cases);
                        cv.contenu.push_str("Q\n");
                        if garde {
                            cv.contenu.push_str("EMC\n");
                            let forme = cv.en_apparence(&mut doc, &jeu, Rect::new(0.0, 0.0, l, h), c.matrice());
                            // Un texte déjà réduit pour tenir doit le rester une fois retouché.
                            let taille = if taille < max - 0.01 { 0.0 } else { corps_da(da) };
                            formulaire.ecrire(&mut doc, c.id, &t, &StyleChamp { taille, couleur: couleur_da(da), cases: *cases }, forme)?;
                        } else {
                            apres.ajouter(cv);
                        }
                    }
                    GenreChamp::Case { question, etat } if garde => {
                        let (l, h) = c.taille();
                        let [on, off] = [true, false].map(|coche| {
                            let mut cv = Canvas::default();
                            self.fond_champ(&doc, c.id, &mut cv, l, h);
                            if coche {
                                cv.trait_(Couleur::NOIR, 1.0);
                                cv.croix(Rect::new(0.0, 0.0, l, h));
                            }
                            cv.en_apparence(&mut doc, &jeu, Rect::new(0.0, 0.0, l, h), c.matrice())
                        });
                        let nom = doc.get_dictionary(c.id).ok().and_then(|d| nom_actif(&doc, d)).unwrap_or_else(|| b"Oui".to_vec());
                        let coche = valeur(&Source::Question(*question)).trim().eq_ignore_ascii_case(etat);
                        formulaire.cocher(&mut doc, c.id, &nom, coche, on, off)?;
                    }
                    GenreChamp::Case { question, etat } => {
                        let (l, h) = orienter(&mut apres, c);
                        self.fond_champ(&doc, c.id, &mut apres, l, h);
                        if valeur(&Source::Question(*question)).trim().eq_ignore_ascii_case(etat) {
                            apres.trait_(Couleur::NOIR, 1.0);
                            apres.croix(Rect::new(0.0, 0.0, l, h));
                        }
                        apres.contenu.push_str("Q\n");
                    }
                }
            }
            // Contenu : formes dynamiques, page d'origine isolée, textes dynamiques.
            let mut flux = format!("q\n{}Q\nq\n", avant.contenu).into_bytes();
            let origine = if p.retires.is_empty() { p.ops.clone() } else { retirer(&p.ops, &p.retires) };
            flux.extend(Content { operations: origine }.encode().map_err(|e| anyhow!("{e}"))?);
            flux.extend(format!("\n{}Q\nq\n{}Q\n", "Q\n".repeat(p.profondeur.max(0) as usize), apres.contenu).into_bytes());
            let mut flux = Stream::new(dictionary! {}, flux);
            let _ = flux.compress();
            let contenu = doc.add_object(flux);
            let mut res = attribut(&doc, p.id, b"Resources").and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default();
            for k in [b"Font".as_slice(), b"XObject"] {
                if let Some(d) = dict_de(&doc, &res, k).cloned() {
                    res.set(k, d);
                }
            }
            avant.completer_ressources(&mut res, &jeu);
            apres.completer_ressources(&mut res, &jeu);
            let annots: Vec<Object> = attribut(&doc, p.id, b"Annots").and_then(|o| o.as_array().ok()).cloned().unwrap_or_default().into_iter().filter(|o| !o.as_reference().is_ok_and(|i| retirees.contains(&i))).collect();
            let d = doc.get_dictionary_mut(p.id)?;
            d.set("Contents", contenu);
            d.set("Resources", res);
            if annots.is_empty() {
                d.remove(b"Annots");
            } else {
                d.set("Annots", annots);
            }
        }
        jeu.terminer(&mut doc)?;
        formulaire.terminer(&mut doc)?;
        Ok(doc)
    }

    fn gabarit(&self, g: &str, valeur: &dyn Fn(&Source) -> String) -> String {
        let mut s = String::new();
        let mut reste = g;
        while let Some((avant, (nom, suite))) = reste.split_once('{').and_then(|(a, r)| Some((a, r.split_once('}')?))) {
            s += avant;
            let nom = nom.split('|').next().unwrap_or_default();
            if cle(nom) == "retourligne" {
                s.push('\n');
            } else if let Some(i) = balise_auto(nom) {
                s += &valeur(&Source::Auto(i));
            } else if let Some(i) = self.questions.iter().position(|q| cle(&q.libelle) == cle(nom)) {
                s += &valeur(&Source::Question(i));
            }
            reste = suite;
        }
        s + reste
    }

    fn fond_champ(&self, doc: &Document, id: ObjectId, cv: &mut Canvas, l: f64, h: f64) {
        let Some(mk) = doc.get_dictionary(id).ok().and_then(|d| dict_de(doc, d, b"MK")) else { return };
        let couleur = |k: &[u8]| {
            let v: Vec<f64> = resoudre(doc, mk.get(k).ok()?).as_array().ok()?.iter().filter_map(|o| pdf::nombre(doc, o)).collect();
            couleur_composantes(&v)
        };
        if let Some(c) = couleur(b"BG") {
            cv.fond(c);
            cv.rectangle(Rect::new(0.0, 0.0, l, h), "f");
        }
        if let Some(c) = couleur(b"BC") {
            cv.trait_(c, 1.0);
            cv.rectangle(Rect::new(0.5, 0.5, l - 1.0, h - 1.0), "S");
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dessiner_segment(&self, doc: &mut Document, jeu: &mut JeuPolices, cv: &mut Canvas, s: &Segment, geo: Geometrie, ctx: &Contexte, valeur: &dyn Fn(&Source) -> String) {
        struct Trace {
            lignes: Vec<String>,
            taille: f64,
            large: f64,
            case: Option<bool>,
        }
        let (Piece::Fixe(origine) | Piece::Dynamique(_, origine)) = &s.pieces[0];
        let dir = direction(origine.m);
        let mesurer = |k: f64| -> (Vec<Option<Trace>>, f64) {
            let mut total = 0.0;
            let mut prec: Option<&Glyphe> = None;
            let t = s.pieces.iter().map(|p| match p {
                Piece::Fixe(g) => {
                    // Garde l'espacement d'origine entre deux caractères fixes.
                    if let Some(a) = prec {
                        total += (distance(a, g) - a.avance).max(-g.taille);
                    }
                    prec = Some(g);
                    total += g.avance;
                    None
                }
                Piece::Dynamique(b, g) => {
                    prec = None;
                    let v = valeur(&b.source);
                    let genre = match b.source { Source::Question(i) => self.questions[i].genre.clone(), _ => Genre::Ligne };
                    if genre == Genre::Case {
                        total += g.taille * 0.8;
                        return Some(Trace { lignes: vec![], taille: g.taille, large: g.taille * 0.8, case: Some(v.trim().eq_ignore_ascii_case("oui")) });
                    }
                    let taille = g.taille * k;
                    let (taille, lignes) = match (b.largeur, genre) {
                        (Some(l), Genre::Multiligne) => (taille, couper(g.style, taille, &v, l)),
                        (None, Genre::Multiligne) => (taille, v.lines().map(String::from).collect()),
                        (Some(l), _) => ajuster(g.style, &v, l, f64::MAX, taille, false),
                        _ => (taille, vec![v.replace('\n', " ")]),
                    };
                    let large = lignes.iter().map(|l| g.style.largeur(l, taille)).fold(0.0, f64::max);
                    total += large;
                    Some(Trace { lignes, taille, large, case: None })
                }
            }).collect();
            (t, total)
        };
        // Réduit les valeurs trop longues pour rester dans la page visible.
        let place = {
            let (x, y) = (origine.m[4], origine.m[5]);
            let z = geo.zone;
            let borne = |p: f64, d: f64, min: f64, max: f64| if d > 1e-6 { (max - p) / d } else if d < -1e-6 { (min - p) / d } else { f64::MAX };
            let droite = borne(x, dir.0, z.x + 8.0, z.x + z.l - 8.0).min(borne(y, dir.1, z.y + 8.0, z.y + z.h - 8.0));
            match s.align {
                AlignH::Gauche => droite,
                AlignH::Milieu => 2.0 * (droite - s.longueur / 2.0),
                AlignH::Droite => f64::MAX,
            }
        };
        let (mut traces, mut total) = mesurer(1.0);
        let mut k = 1.0;
        while total > place && k > 0.4 {
            k -= 0.05;
            (traces, total) = mesurer(k);
        }
        let mut curseur = match s.align {
            AlignH::Gauche => 0.0,
            AlignH::Milieu => (s.longueur - total) / 2.0,
            AlignH::Droite => s.longueur - total,
        };
        let mut prec: Option<&Glyphe> = None;
        for (p, t) in s.pieces.iter().zip(traces) {
            let en = |c: f64, bas: f64| -> Mat {
                // `bas` descend perpendiculairement à la ligne d'écriture.
                let (x, y) = (origine.m[4] + dir.0 * c + dir.1 * bas, origine.m[5] + dir.1 * c - dir.0 * bas);
                [dir.0, dir.1, -dir.1, dir.0, x, y]
            };
            match (p, t) {
                (Piece::Fixe(g), _) => {
                    if let Some(a) = prec {
                        curseur += (distance(a, g) - a.avance).max(-g.taille);
                    }
                    prec = Some(g);
                    let pos = en(curseur, 0.0);
                    let m = [g.m[0], g.m[1], g.m[2], g.m[3], pos[4], pos[5]];
                    let ops = g.couleur.iter().cloned().chain([
                        Operation::new("BT", vec![]),
                        Operation::new("Tr", vec![g.mode.into()]),
                        Operation::new("Tf", vec![Object::Name(g.police.clone().into_bytes()), Object::Real(g.corps)]),
                        Operation::new("Tm", m.iter().map(|v| Object::Real(*v)).collect()),
                        Operation::new("Tj", vec![Object::String(self.code(g), StringFormat::Hexadecimal)]),
                        Operation::new("ET", vec![]),
                    ]);
                    ecrire_ops(cv, ops.collect());
                    curseur += g.avance;
                }
                (Piece::Dynamique(b, g), Some(t)) => {
                    prec = None;
                    if b.couleur_tranche {
                        cv.fond(ctx.couleur);
                    } else {
                        ecrire_ops(cv, g.couleur.clone());
                    }
                    if let Some(coche) = t.case {
                        let c = t.large;
                        let m = en(curseur, 0.0);
                        cv.contenu.push_str(&format!("q {} cm\n", m.iter().map(|v| nb(*v)).collect::<Vec<_>>().join(" ")));
                        cv.trait_(Couleur::NOIR, (c * 0.07).max(0.5));
                        let r = Rect::new(c * 0.05, 0.0, c * 0.9, c * 0.9);
                        cv.rectangle(r, "S");
                        if coche {
                            cv.croix(r);
                        }
                        cv.contenu.push_str("Q\n");
                    }
                    for (i, l) in t.lignes.iter().enumerate() {
                        let reste = t.large - g.style.largeur(l, t.taille);
                        let dx = match b.align { AlignH::Gauche => 0.0, AlignH::Milieu => reste / 2.0, AlignH::Droite => reste };
                        cv.contenu.push_str("0 Tr\n");
                        cv.texte_matrice(doc, jeu, g.style, t.taille, en(curseur + dx, i as f64 * g.style.interligne(t.taille)), l);
                    }
                    curseur += t.large;
                }
                _ => {}
            }
        }
    }

    fn code(&self, g: &Glyphe) -> Vec<u8> {
        let page = self.pages.iter().find_map(|p| p.segments.iter().any(|s| s.pieces.iter().any(|x| matches!(x, Piece::Fixe(y) if std::ptr::eq(y, g)))).then_some(p));
        page.and_then(|p| octets_op(&p.ops[g.op], g.elem)).and_then(|o| o.get(g.debut..g.fin)).unwrap_or_default().to_vec()
    }
}

fn ecrire_ops(cv: &mut Canvas, operations: Vec<Operation>) {
    if let Ok(o) = (Content { operations }).encode() {
        // Les chaînes sont écrites en hexadécimal : le flux reste en ASCII.
        cv.contenu.push_str(&String::from_utf8_lossy(&o));
        cv.contenu.push('\n');
    }
}

/// Nom de l'état « coché » d'une case ou d'un bouton radio.
fn etat_actif(doc: &Document, d: &Dictionary) -> Option<String> {
    nom_actif(doc, d).map(|k| String::from_utf8_lossy(&k).into_owned())
}

fn nom_actif(doc: &Document, d: &Dictionary) -> Option<Vec<u8>> {
    let n = resoudre(doc, dict_de(doc, d, b"AP")?.get(b"N").ok()?).as_dict().ok()?;
    n.iter().map(|(k, _)| k).find(|k| k.as_slice() != b"Off").cloned()
}

/// Place l'origine dans le coin du champ, redressé selon sa rotation.
fn orienter(cv: &mut Canvas, c: &Champ) -> (f64, f64) {
    let r = c.rect;
    let (m, l, h) = match c.rotation {
        90 => ([0.0, 1.0, -1.0, 0.0, r.x + r.l, r.y], r.h, r.l),
        180 => ([-1.0, 0.0, 0.0, -1.0, r.x + r.l, r.y + r.h], r.l, r.h),
        270 => ([0.0, -1.0, 1.0, 0.0, r.x, r.y + r.h], r.h, r.l),
        _ => ([1.0, 0.0, 0.0, 1.0, r.x, r.y], r.l, r.h),
    };
    cv.contenu.push_str(&format!("q {} cm\n", m.iter().map(|v| nb(*v)).collect::<Vec<_>>().join(" ")));
    (l, h)
}

#[allow(clippy::too_many_arguments)]
fn dessiner_champ(doc: &mut Document, jeu: &mut JeuPolices, cv: &mut Canvas, p: Police, max: f64, t: &str, l: f64, h: f64, align: AlignH, multi: bool, cases: usize) -> f64 {
    if t.trim().is_empty() {
        return max;
    }
    if cases > 1 {
        let pas = l / cases as f64;
        let taille = max.min(h / p.interligne(1.0));
        for (i, c) in t.chars().take(cases).enumerate() {
            cv.bloc_texte(doc, jeu, p, taille, Rect::new(i as f64 * pas, 0.0, pas, h), AlignH::Milieu, AlignV::Centre, &[c.to_string()]);
        }
        return max;
    }
    let r = Rect::new(2.0, 0.0, l - 4.0, h);
    let (taille, lignes) = ajuster(p, t, r.l, r.h, max, multi);
    cv.bloc_texte(doc, jeu, p, taille, r, align, if multi { AlignV::Haut } else { AlignV::Centre }, &lignes);
    taille
}

/// Taille écrite dans `/DA`, 0 si elle est automatique.
fn corps_da(da: &str) -> f64 {
    let m: Vec<&str> = da.split_whitespace().collect();
    m.iter().position(|t| *t == "Tf").and_then(|i| m.get(i.checked_sub(1)?)?.parse().ok()).unwrap_or(0.0)
}

fn taille_da(da: &str) -> f64 {
    let t = corps_da(da);
    if t > 0.0 { t } else { 12.0 }
}

fn couleur_da(da: &str) -> Couleur {
    let mut pile = Vec::new();
    let mut c = Couleur::NOIR;
    for m in da.split_whitespace() {
        match m.parse::<f64>() {
            Ok(v) => pile.push(v),
            Err(_) => {
                if matches!(m, "g" | "rg" | "k") {
                    c = couleur_composantes(&pile).unwrap_or(c);
                }
                pile.clear();
            }
        }
    }
    c
}

fn couleur_composantes(v: &[f64]) -> Option<Couleur> {
    let o = |x: f64| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
    match v[..] {
        [g] => Some(Couleur(o(g), o(g), o(g))),
        [r, g, b] => Some(Couleur(o(r), o(g), o(b))),
        [c, m, y, k] => Some(Couleur(o((1.0 - c) * (1.0 - k)), o((1.0 - m) * (1.0 - k)), o((1.0 - y) * (1.0 - k)))),
        _ => None,
    }
}

// --- Champs gardés modifiables ---------------------------------------------

struct StyleChamp {
    /// Corps du texte, 0 pour une taille ajustée par le lecteur PDF.
    taille: f64,
    couleur: Couleur,
    /// Nombre de cases, une par caractère, ou 0.
    cases: usize,
}

/// Formulaire du document produit, limité aux champs gardés.
#[derive(Default)]
struct Formulaire {
    widgets: Vec<ObjectId>,
    polices: Dictionary,
    /// Nom de l'état coché, commun à toutes les cases d'un même champ.
    etats: HashMap<ObjectId, Vec<u8>>,
}

/// Objet qui porte le nom et la valeur du champ : le widget ou son parent.
fn porteur(doc: &Document, widget: ObjectId) -> ObjectId {
    let mut id = widget;
    for _ in 0..32 {
        let Ok(d) = doc.get_dictionary(id) else { break };
        match d.get(b"Parent").and_then(Object::as_reference) {
            Ok(p) if !d.has(b"T") && doc.get_dictionary(p).is_ok() => id = p,
            _ => break,
        }
    }
    id
}

fn racine(doc: &Document, widget: ObjectId) -> ObjectId {
    let mut id = widget;
    for _ in 0..32 {
        match doc.get_dictionary(id).and_then(|d| d.get(b"Parent")).and_then(Object::as_reference) {
            Ok(p) if doc.get_dictionary(p).is_ok() => id = p,
            _ => break,
        }
    }
    id
}

impl Formulaire {
    /// Prérempli un champ de texte ou une liste.
    fn ecrire(&mut self, doc: &mut Document, id: ObjectId, t: &str, s: &StyleChamp, forme: ObjectId) -> Result<()> {
        let da = self.apparence_par_defaut(doc, id, s);
        let porteur = porteur(doc, id);
        let ff = attribut(doc, id, b"Ff").and_then(|o| o.as_i64().ok()).unwrap_or(0);
        let max = attribut(doc, id, b"MaxLen").and_then(|o| o.as_i64().ok()).filter(|m| *m > 0);
        let longueur = t.chars().count() as i64;
        let mut valeur = t.replace("\r\n", "\r").replace('\n', "\r");
        // La valeur d'une liste est le code de l'option, pas son libellé.
        if let Some(o) = attribut(doc, id, b"Opt").and_then(|o| o.as_array().ok()) {
            let code = o.iter().find_map(|o| match resoudre(doc, o) {
                Object::Array(p) if p.last().is_some_and(|l| pdf::texte_pdf(resoudre(doc, l)) == t) => p.first().map(|c| pdf::texte_pdf(resoudre(doc, c))),
                _ => None,
            });
            valeur = code.unwrap_or(valeur);
        }
        let d = doc.get_dictionary_mut(porteur)?;
        // Texte enrichi (`RV`), index de liste (`I`) et valeur d'origine (`DV`) ne correspondent plus.
        for k in [b"RV".as_slice(), b"I", b"DV"] {
            d.remove(k);
        }
        let mut ff = ff & !(1 << 25);
        if s.cases > 1 {
            ff |= 1 << 24;
            d.set("MaxLen", s.cases as i64);
            valeur = valeur.chars().take(s.cases).collect();
        } else if let Some(m) = max {
            d.set("MaxLen", m.max(longueur));
        }
        d.set("Ff", ff);
        d.set("V", pdf::chaine(&valeur));
        let d = self.garder(doc, id, porteur)?;
        d.set("DA", Object::string_literal(da));
        d.set("AP", dictionary! { "N" => forme });
        Ok(())
    }

    fn cocher(&mut self, doc: &mut Document, id: ObjectId, nom: &[u8], coche: bool, on: ObjectId, off: ObjectId) -> Result<()> {
        let porteur = porteur(doc, id);
        let radio = attribut(doc, id, b"Ff").and_then(|o| o.as_i64().ok()).unwrap_or(0) & (1 << 15) != 0;
        let nom = if radio { nom.to_vec() } else { self.etats.entry(porteur).or_insert_with(|| nom.to_vec()).clone() };
        let premier = !self.widgets.iter().any(|w| self::porteur(doc, *w) == porteur);
        let d = doc.get_dictionary_mut(porteur)?;
        if coche {
            d.set("V", Object::Name(nom.clone()));
        } else if premier {
            d.set("V", "Off");
        }
        let mut etats = dictionary! { "Off" => off };
        etats.set(nom.clone(), on);
        let d = self.garder(doc, id, porteur)?;
        d.set("AS", Object::Name(if coche { nom } else { b"Off".to_vec() }));
        d.set("AP", dictionary! { "N" => etats });
        Ok(())
    }

    fn garder<'a>(&mut self, doc: &'a mut Document, id: ObjectId, porteur: ObjectId) -> Result<&'a mut Dictionary> {
        self.widgets.push(id);
        // La commande d'origine ne sert qu'au modèle.
        doc.get_dictionary_mut(porteur)?.remove(b"REEMaker");
        let d = doc.get_dictionary_mut(id)?;
        if porteur != id {
            d.remove(b"V");
        }
        Ok(d)
    }

    /// Chaîne `/DA` du champ. Sa police est renommée pour ne pas être confondue
    /// avec celle d'un formulaire déjà présent dans la procédure.
    fn apparence_par_defaut(&mut self, doc: &mut Document, id: ObjectId, s: &StyleChamp) -> String {
        let form = doc.catalog().ok().and_then(|c| dict_de(doc, c, b"AcroForm"));
        let da = attribut(doc, id, b"DA").or_else(|| form.and_then(|f| f.get(b"DA").ok())).map(pdf::texte_pdf).unwrap_or_default();
        let res = da.split_whitespace().find_map(|t| t.strip_prefix('/')).unwrap_or("Helv").to_string();
        let nom = crate::polices::nom_ressource(&format!("{}x", res.chars().filter(char::is_ascii_alphanumeric).collect::<String>()), 0);
        if !self.polices.has(nom.as_bytes()) {
            let police = form.and_then(|f| dict_de(doc, f, b"DR")).and_then(|r| dict_de(doc, r, b"Font")).and_then(|f| f.get(res.as_bytes()).ok()).filter(|o| resoudre(doc, o).as_dict().is_ok()).cloned();
            let police = police.unwrap_or_else(|| dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" }.into());
            let police = if police.as_reference().is_ok() { police } else { doc.add_object(police).into() };
            self.polices.set(nom.clone(), police);
        }
        let Couleur(r, v, b) = s.couleur;
        let [r, v, b] = [r, v, b].map(|c| nb(c as f64 / 255.0));
        format!("/{nom} {} Tf {r} {v} {b} rg", nb(s.taille))
    }

    /// Remplace le formulaire du modèle par celui des seuls champs gardés.
    fn terminer(self, doc: &mut Document) -> Result<()> {
        let mut racines: Vec<ObjectId> = Vec::new();
        let mut branches: Vec<ObjectId> = Vec::new();
        for id in &self.widgets {
            let d = doc.get_dictionary_mut(*id)?;
            d.remove(b"StructParent");
            // Un champ visible doit aussi s'imprimer.
            let f = d.get(b"F").and_then(Object::as_i64).unwrap_or(0);
            if f & 0b10_0010 == 0 {
                d.set("F", f | 4);
            }
            let mut n = *id;
            while let Ok(p) = doc.get_dictionary(n).and_then(|d| d.get(b"Parent")).and_then(Object::as_reference) {
                if branches.contains(&p) || doc.get_dictionary(p).is_err() {
                    break;
                }
                branches.push(p);
                n = p;
            }
            let r = racine(doc, *id);
            if !racines.contains(&r) {
                racines.push(r);
            }
        }
        // Les champs non repris sont détachés de l'arbre.
        for b in &branches {
            let fils = doc.get_dictionary(*b)?.get(b"Kids").ok().and_then(|o| resoudre(doc, o).as_array().ok()).cloned().unwrap_or_default();
            let fils: Vec<Object> = fils.into_iter().filter(|o| o.as_reference().is_ok_and(|i| branches.contains(&i) || self.widgets.contains(&i))).collect();
            doc.get_dictionary_mut(*b)?.set("Kids", fils);
        }
        for r in &racines {
            let d = doc.get_dictionary_mut(*r)?;
            if !d.has(b"T") {
                d.set("T", Object::string_literal(format!("Champ {}", r.0)));
            }
        }
        doc.catalog_mut()?.remove(b"AcroForm");
        if racines.is_empty() {
            return Ok(());
        }
        let mut polices = self.polices;
        polices.set("Helv", dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" });
        let form = doc.add_object(dictionary! {
            "Fields" => racines.into_iter().map(Object::Reference).collect::<Vec<_>>(),
            "DR" => dictionary! { "Font" => polices },
            "DA" => Object::string_literal("/Helv 0 Tf 0 g"),
        });
        doc.catalog_mut()?.set("AcroForm", form);
        Ok(())
    }
}

// --- Lecture du texte d'une page ------------------------------------------

struct PoliceSource {
    deux_octets: bool,
    largeurs: HashMap<u32, f64>,
    defaut: f64,
    codes: HashMap<u32, String>,
    style: Police,
}

impl PoliceSource {
    fn lire(doc: &Document, f: &Dictionary) -> PoliceSource {
        let nom = f.get(b"BaseFont").and_then(Object::as_name).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default();
        let deux = f.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Type0".as_slice());
        let mut s = PoliceSource { deux_octets: deux, largeurs: HashMap::new(), defaut: 1000.0, codes: HashMap::new(), style: Police::depuis_nom(&nom) };
        let num = |o: &Object| pdf::nombre(doc, o).unwrap_or(0.0);
        if deux {
            let desc = f.get(b"DescendantFonts").ok().and_then(|o| resoudre(doc, o).as_array().ok()).and_then(|a| a.first()).and_then(|o| resoudre(doc, o).as_dict().ok());
            if let Some(d) = desc {
                s.defaut = d.get(b"DW").map(num).unwrap_or(1000.0);
                let w = d.get(b"W").ok().and_then(|o| resoudre(doc, o).as_array().ok()).cloned().unwrap_or_default();
                let mut i = 0;
                while i + 1 < w.len() {
                    let c = num(&w[i]) as u32;
                    if let Object::Array(l) = resoudre(doc, &w[i + 1]) {
                        for (k, v) in l.iter().enumerate() {
                            s.largeurs.insert(c + k as u32, num(v));
                        }
                        i += 2;
                    } else if i + 2 < w.len() {
                        let (fin, v) = ((num(&w[i + 1]) as u32).min(c.saturating_add(65535)), num(&w[i + 2]));
                        (c..=fin).for_each(|k| { s.largeurs.insert(k, v); });
                        i += 3;
                    } else {
                        break;
                    }
                }
            }
        } else if let Some(l) = f.get(b"Widths").ok().and_then(|o| resoudre(doc, o).as_array().ok()) {
            let c = f.get(b"FirstChar").map(num).unwrap_or(0.0) as u32;
            s.largeurs = l.iter().enumerate().map(|(i, o)| (c + i as u32, num(o))).collect();
            s.defaut = dict_de(doc, f, b"FontDescriptor").and_then(|d| d.get(b"MissingWidth").ok()).map(num).unwrap_or(0.0);
        } else {
            let n = nom.to_lowercase();
            let table = match (n.contains("times"), s.style.gras) {
                (true, false) => &l14::TIMES,
                (true, true) => &l14::TIMES_GRAS,
                (false, false) => &l14::HELVETICA,
                (false, true) => &l14::HELVETICA_GRAS,
            };
            for (i, v) in table.iter().enumerate() {
                s.largeurs.insert(i as u32 + 32, if n.contains("courier") { 600.0 } else { *v as f64 });
            }
        }
        let codage = f.get_font_encoding(doc).ok();
        let codes: Vec<u32> = if deux { s.largeurs.keys().copied().chain(0..0x500).collect() } else { (0..256).collect() };
        for c in codes {
            let o = if deux { vec![(c >> 8) as u8, c as u8] } else { vec![c as u8] };
            let mut t = codage.as_ref().and_then(|e| Document::decode_text(e, &o).ok()).unwrap_or_default();
            if t.is_empty() && !deux && c >= 32 {
                t = cp1252(c as u8).into();
            }
            t.retain(|c| c != '\0' && c != '\u{fffd}');
            s.codes.insert(c, t);
        }
        s
    }
}

#[derive(Clone)]
struct Etat {
    ctm: Mat,
    couleur: Vec<Operation>,
    police: String,
    corps: f64,
    tc: f64,
    tw: f64,
    tz: f64,
    tl: f64,
    ts: f64,
    mode: i64,
}

fn octets_op(op: &Operation, elem: usize) -> Option<&[u8]> {
    match op.operator.as_str() {
        "TJ" => op.operands.first()?.as_array().ok()?.get(elem)?.as_str().ok(),
        _ => op.operands.last()?.as_str().ok(),
    }
}

/// Parcourt le flux d'une page et rend ses caractères positionnés, ainsi que
/// le nombre de `q` non refermés.
fn interpreter(doc: &Document, page: ObjectId, ops: &[Operation]) -> (Vec<Glyphe>, i64) {
    let mut polices: HashMap<String, PoliceSource> = HashMap::new();
    if let Some(f) = attribut(doc, page, b"Resources").and_then(|o| o.as_dict().ok()).and_then(|r| dict_de(doc, r, b"Font")) {
        for (n, o) in f.iter() {
            if let Ok(d) = resoudre(doc, o).as_dict() {
                polices.insert(String::from_utf8_lossy(n).into_owned(), PoliceSource::lire(doc, d));
            }
        }
    }
    let mut e = Etat { ctm: IDENTITE, couleur: vec![Operation::new("g", vec![0.into()])], police: String::new(), corps: 0.0, tc: 0.0, tw: 0.0, tz: 1.0, tl: 0.0, ts: 0.0, mode: 0 };
    let mut pile = Vec::new();
    let mut tm = IDENTITE;
    let mut tlm = IDENTITE;
    let mut g = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        let n = |k: usize| op.operands.get(k).and_then(|o| o.as_float_f64().ok()).unwrap_or(0.0);
        let mut suivante = |tm: &mut Mat, x: f64, y: f64| {
            tlm = mul([1.0, 0.0, 0.0, 1.0, x, y], tlm);
            *tm = tlm;
        };
        match op.operator.as_str() {
            "q" => pile.push(e.clone()),
            "Q" => {
                if let Some(p) = pile.pop() {
                    e = p;
                }
            }
            "cm" => e.ctm = mul([n(0), n(1), n(2), n(3), n(4), n(5)], e.ctm),
            "BT" => {
                tm = IDENTITE;
                tlm = IDENTITE;
            }
            "Tc" => e.tc = n(0),
            "Tw" => e.tw = n(0),
            "Tz" => e.tz = n(0) / 100.0,
            "TL" => e.tl = n(0),
            "Ts" => e.ts = n(0),
            "Tr" => e.mode = n(0) as i64,
            "Tf" => {
                e.police = op.operands.first().and_then(|o| o.as_name().ok()).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default();
                e.corps = n(1);
            }
            "Td" => suivante(&mut tm, n(0), n(1)),
            "TD" => {
                e.tl = -n(1);
                suivante(&mut tm, n(0), n(1));
            }
            "T*" => suivante(&mut tm, 0.0, -e.tl),
            "Tm" => {
                tlm = [n(0), n(1), n(2), n(3), n(4), n(5)];
                tm = tlm;
            }
            "g" | "rg" | "k" | "cs" => e.couleur = vec![op.clone()],
            "sc" | "scn" => {
                e.couleur.retain(|o| o.operator == "cs");
                e.couleur.push(op.clone());
            }
            "Tj" | "'" | "\"" | "TJ" => {
                if op.operator == "'" || op.operator == "\"" {
                    if op.operator == "\"" {
                        e.tw = n(0);
                        e.tc = n(1);
                    }
                    suivante(&mut tm, 0.0, -e.tl);
                }
                let nb = if op.operator == "TJ" { op.operands.first().and_then(|o| o.as_array().ok()).map_or(0, |a| a.len()) } else { 1 };
                for k in 0..nb {
                    if op.operator == "TJ" {
                        if let Some(v) = op.operands[0].as_array().ok().and_then(|a| a[k].as_float_f64().ok()) {
                            tm = mul([1.0, 0.0, 0.0, 1.0, -v / 1000.0 * e.corps * e.tz, 0.0], tm);
                            continue;
                        }
                    }
                    let (Some(o), Some(p)) = (octets_op(op, k), polices.get(&e.police)) else { continue };
                    let pas = if p.deux_octets { 2 } else { 1 };
                    for d in (0..o.len()).step_by(pas) {
                        let fin = (d + pas).min(o.len());
                        let code = o[d..fin].iter().fold(0u32, |c, b| c << 8 | *b as u32);
                        let w = p.largeurs.get(&code).copied().unwrap_or(p.defaut) / 1000.0;
                        let tx = (w * e.corps + e.tc + if pas == 1 && code == 32 { e.tw } else { 0.0 }) * e.tz;
                        let m = mul(mul([e.tz, 0.0, 0.0, 1.0, 0.0, e.ts], tm), e.ctm);
                        let base = mul(tm, e.ctm);
                        let echelle = base[0].hypot(base[1]);
                        g.push(Glyphe {
                            op: i,
                            elem: k,
                            debut: d,
                            fin,
                            texte: p.codes.get(&code).cloned().unwrap_or_default(),
                            m,
                            avance: tx * echelle,
                            taille: e.corps.abs() * m[2].hypot(m[3]),
                            corps: e.corps,
                            millieme: if e.corps * e.tz != 0.0 { -tx * 1000.0 / (e.corps * e.tz) } else { 0.0 },
                            police: e.police.clone(),
                            style: p.style,
                            mode: e.mode,
                            couleur: e.couleur.clone(),
                        });
                        tm = mul([1.0, 0.0, 0.0, 1.0, tx, 0.0], tm);
                    }
                }
            }
            _ => {}
        }
    }
    (g, pile.len() as i64)
}

fn direction(m: Mat) -> (f64, f64) {
    let n = m[0].hypot(m[1]).max(1e-9);
    (m[0] / n, m[1] / n)
}

/// Distance entre les origines de deux caractères, le long de l'écriture.
fn distance(a: &Glyphe, b: &Glyphe) -> f64 {
    let d = direction(a.m);
    (b.m[4] - a.m[4]) * d.0 + (b.m[5] - a.m[5]) * d.1
}

/// Regroupe les caractères en lignes, coupées aux grands blancs (colonnes).
fn lignes(glyphes: Vec<Glyphe>) -> Vec<Vec<Glyphe>> {
    let mut g: Vec<(i64, f64, f64, Glyphe)> = glyphes
        .into_iter()
        .filter(|g| g.taille > 0.1 && g.m[0].hypot(g.m[1]) > 1e-9)
        .map(|g| {
            let d = direction(g.m);
            (((d.1.atan2(d.0)) * 100.0).round() as i64, -g.m[4] * d.1 + g.m[5] * d.0, g.m[4] * d.0 + g.m[5] * d.1, g)
        })
        .collect();
    g.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)));
    let mut bandes: Vec<Vec<(i64, f64, f64, Glyphe)>> = Vec::new();
    for x in g {
        match bandes.last_mut() {
            Some(b) if b[0].0 == x.0 && (b.last().expect("bande").1 - x.1).abs() < 0.15 * x.3.taille => b.push(x),
            _ => bandes.push(vec![x]),
        }
    }
    let mut sortie = Vec::new();
    for mut b in bandes {
        b.sort_by(|a, b| a.2.total_cmp(&b.2));
        let mut ligne: Vec<Glyphe> = Vec::new();
        for (_, _, _, g) in b {
            if ligne.last().is_some_and(|p| distance(p, &g) - p.avance > 1.2 * p.taille.max(g.taille)) {
                sortie.push(std::mem::take(&mut ligne));
            }
            ligne.push(g);
        }
        sortie.push(ligne);
    }
    sortie
}

/// Rectangle occupé par un caractère, quel que soit le sens d'écriture.
fn cadre(g: &Glyphe) -> Rect {
    let (dx, dy) = direction(g.m);
    let haut = 0.75 * g.taille;
    let (l, h) = (g.avance * dx - haut * dy, g.avance * dy + haut * dx);
    Rect::new(g.m[4] + l.min(0.0), g.m[5] + h.min(0.0), l.abs(), h.abs())
}

/// Questions dans l'ordre où l'œil les rencontre : page après page, rangée
/// après rangée, de gauche à droite.
fn ordre_de_lecture(mut places: Vec<Place>) -> Vec<usize> {
    // Seul le haut d'un champ compte : un champ haut de plusieurs lignes ne doit
    // pas réunir les rangées placées à côté de lui.
    const BANDE: f64 = 12.0;
    let haut = |p: &Place| p.rect.y + p.rect.h;
    let bande = |p: &Place| p.rect.h.clamp(1.0, BANDE);
    places.sort_by(|a, b| a.page.cmp(&b.page).then(haut(b).total_cmp(&haut(a))));
    let mut rangees: Vec<Vec<Place>> = Vec::new();
    for p in places {
        match rangees.last_mut() {
            // Même rangée si les bandes se recouvrent au moins de moitié.
            Some(r) if r[0].page == p.page && {
                let commun = haut(&p) - (haut(&r[0]) - bande(&r[0])).max(haut(&p) - bande(&p));
                commun >= 0.5 * bande(&r[0]).min(bande(&p))
            } => r.push(p),
            _ => rangees.push(vec![p]),
        }
    }
    for r in &mut rangees {
        r.sort_by(|a, b| a.rect.x.total_cmp(&b.rect.x));
    }
    rangees.into_iter().flatten().map(|p| p.question).collect()
}

/// Retire des caractères du flux en gardant leur place, pour que le reste du
/// texte ne bouge pas.
fn retirer(ops: &[Operation], retires: &[(usize, usize, usize, usize, f64)]) -> Vec<Operation> {
    let mut par_op: HashMap<usize, Vec<_>> = HashMap::new();
    for r in retires {
        par_op.entry(r.0).or_default().push((r.1, r.2, r.3, r.4));
    }
    let mut sortie = Vec::with_capacity(ops.len());
    for (i, op) in ops.iter().enumerate() {
        let Some(r) = par_op.get(&i) else {
            sortie.push(op.clone());
            continue;
        };
        if op.operator == "\"" {
            sortie.push(Operation::new("Tw", vec![op.operands[0].clone()]));
            sortie.push(Operation::new("Tc", vec![op.operands[1].clone()]));
        }
        if op.operator == "'" || op.operator == "\"" {
            sortie.push(Operation::new("T*", vec![]));
        }
        let elems = if op.operator == "TJ" { op.operands[0].as_array().cloned().unwrap_or_default() } else { op.operands.last().cloned().into_iter().collect() };
        let mut tj = Vec::new();
        for (k, o) in elems.into_iter().enumerate() {
            let Ok(octets) = o.as_str() else {
                tj.push(o);
                continue;
            };
            let mut ici: Vec<_> = r.iter().filter(|x| x.0 == k).collect();
            ici.sort_by_key(|x| x.1);
            let mut p = 0;
            for (_, d, f, w) in ici {
                if *d > p {
                    tj.push(Object::String(octets[p..*d].to_vec(), StringFormat::Hexadecimal));
                }
                tj.push(Object::Real(*w));
                p = *f;
            }
            if p < octets.len() {
                tj.push(Object::String(octets[p..].to_vec(), StringFormat::Hexadecimal));
            }
        }
        sortie.push(Operation::new("TJ", vec![Object::Array(tj)]));
    }
    sortie
}
