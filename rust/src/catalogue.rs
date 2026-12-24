//! Catalogue des saisies de page de garde. Chaque saisie est un fichier JSON
//! local, nommé « Site - Référence - Indice.json ».

use crate::modele::cle;
use crate::outils::nom_valide;
use crate::script::{Genre, Question};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const FORMAT_DATE: &str = "%Y-%m-%dT%H:%M:%S";
/// Laisse de la place au dossier dans les 260 caractères d'un chemin Windows.
const NOM_MAX: usize = 120;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fiche {
    pub site: String,
    pub bigramme: String,
    pub reference: String,
    pub indice: String,
    /// Page de garde scriptée, sinon PDF modèle.
    pub script: bool,
    /// Nom du fichier modèle.
    pub modele: String,
    pub date: String,
    /// Libellé de chaque question et sa réponse, dans l'ordre du modèle.
    pub reponses: Vec<(String, String)>,
}

impl Fiche {
    pub fn nom(&self) -> String {
        format!("{} - {} - {}", self.site.trim(), self.reference.trim(), self.indice.trim())
    }

    pub fn dater(&mut self) {
        self.date = chrono::Local::now().format(FORMAT_DATE).to_string();
    }

    pub fn date_lisible(&self) -> String {
        chrono::NaiveDateTime::parse_from_str(&self.date, FORMAT_DATE).map_or_else(|_| self.date.clone(), |d| d.format("%d/%m/%Y à %H:%M").to_string())
    }

    fn en_json(&self) -> Value {
        json!({
            "site": self.site,
            "bigramme": self.bigramme,
            "reference": self.reference,
            "indice": self.indice,
            "type": if self.script { "script" } else { "pdf" },
            "modele": self.modele,
            "date": self.date,
            "reponses": self.reponses.iter().map(|(q, r)| json!({ "question": q, "reponse": r })).collect::<Vec<_>>(),
        })
    }

    fn lire(chemin: &Path) -> Option<Fiche> {
        let v: Value = serde_json::from_str(&crate::script::decoder(&std::fs::read(chemin).ok()?)).ok()?;
        let t = |v: &Value, c: &str| v[c].as_str().unwrap_or_default().to_string();
        let reponses = v["reponses"].as_array()?.iter().map(|r| (t(r, "question"), t(r, "reponse"))).collect();
        Some(Fiche {
            site: t(&v, "site"),
            bigramme: t(&v, "bigramme"),
            reference: t(&v, "reference"),
            indice: t(&v, "indice"),
            script: v["type"] == "script",
            modele: t(&v, "modele"),
            date: t(&v, "date"),
            reponses,
        })
    }

    /// Vrai si tous les mots cherchés figurent dans la fiche.
    pub fn contient(&self, recherche: &str) -> bool {
        let mut tout = format!("{}\n{}\n{}", self.nom(), self.bigramme, self.modele);
        self.reponses.iter().for_each(|r| tout += &format!("\n{}", r.1));
        let tout = tout.to_lowercase();
        recherche.to_lowercase().split_whitespace().all(|m| tout.contains(m))
    }

    /// Réponses adaptées aux questions d'un modèle, qui a pu changer depuis :
    /// les questions sont retrouvées par leur libellé.
    pub fn reprendre(&self, questions: &[Question]) -> Reprise {
        let mut choix: Vec<Option<usize>> = vec![None; questions.len()];
        let mut prises = vec![false; self.reponses.len()];
        // Les libellés identiques d'abord, puis ceux qui diffèrent par les accents ou la ponctuation.
        for exact in [true, false] {
            for (q, c) in questions.iter().zip(&mut choix).filter(|(_, c)| c.is_none()) {
                let voulu = cle(&q.libelle);
                let trouve = self.reponses.iter().enumerate().position(|(j, (l, _))| !prises[j] && if exact { l.trim() == q.libelle.trim() } else { !voulu.is_empty() && cle(l) == voulu });
                if let Some(j) = trouve {
                    prises[j] = true;
                    *c = Some(j);
                }
            }
        }
        let mut r = Reprise::default();
        for (q, c) in questions.iter().zip(choix) {
            let Some(j) = c else {
                r.nouvelles.push(q.libelle.trim().to_string());
                r.reponses.push(q.defaut.clone());
                continue;
            };
            let ancienne = &self.reponses[j].1;
            let mut t = ancienne.clone();
            q.contraindre(&mut t);
            if q.genre == Genre::Ligne {
                t = t.replace(['\r', '\n'], " ");
            }
            let admise = match &q.genre {
                Genre::Case => ["oui", "non", ""].contains(&t.trim().to_lowercase().as_str()),
                Genre::Choix(l) => t.is_empty() || t == q.defaut || l.contains(&t),
                _ => true,
            };
            if !admise {
                t = q.defaut.clone();
            }
            // Une réponse coupée ou refusée est signalée ; la casse seule ne compte pas.
            prises[j] = admise && a_plat(&t) == a_plat(ancienne);
            r.reponses.push(t);
        }
        r.perdues = self.reponses.iter().zip(prises).filter(|((_, v), p)| !p && !["", "non"].contains(&v.trim())).map(|(r, _)| r.clone()).collect();
        r
    }
}

fn a_plat(t: &str) -> String {
    t.replace(['\r', '\n'], " ").to_lowercase()
}

#[derive(Debug, Default, PartialEq)]
pub struct Reprise {
    /// Une réponse par question du modèle.
    pub reponses: Vec<String>,
    /// Questions absentes de la fiche, laissées à leur réponse par défaut.
    pub nouvelles: Vec<String>,
    /// Réponses de la fiche qui n'ont pas pu être reprises telles quelles.
    pub perdues: Vec<(String, String)>,
}

/// Fiches lisibles, de la plus récente à la plus ancienne, et nombre de
/// fichiers illisibles.
pub fn lister(dossier: &Path) -> (Vec<(PathBuf, Fiche)>, usize) {
    let fichiers = crate::config::lister(dossier, "json");
    let nb = fichiers.len();
    let mut v: Vec<_> = fichiers.into_iter().filter_map(|p| Fiche::lire(&p).map(|f| (p, f))).collect();
    v.sort_by(|a, b| b.1.date.cmp(&a.1.date));
    let illisibles = nb - v.len();
    (v, illisibles)
}

/// Fiche la plus récente qui porte le même nom.
pub fn homonyme(dossier: &Path, nom: &str) -> Option<PathBuf> {
    lister(dossier).0.into_iter().find(|(_, f)| f.nom() == nom).map(|(p, _)| p)
}

/// Écrit une fiche à la place de `remplacer`, ou dans un nouveau fichier,
/// numéroté si le nom est déjà pris.
pub fn enregistrer(dossier: &Path, f: &Fiche, remplacer: Option<&Path>) -> Result<PathBuf> {
    std::fs::create_dir_all(dossier).with_context(|| format!("création de {}", dossier.display()))?;
    let cible = match remplacer {
        Some(p) => p.to_path_buf(),
        None => reserver(dossier, &f.nom())?,
    };
    // Écrit à côté puis renomme : une coupure ne laisse jamais une fiche tronquée.
    let temporaire = cible.with_extension("json.tmp");
    let texte = serde_json::to_string_pretty(&f.en_json())?;
    let r = std::fs::write(&temporaire, texte).and_then(|_| std::fs::rename(&temporaire, &cible));
    if r.is_err() {
        let _ = std::fs::remove_file(&temporaire);
        if remplacer.is_none() {
            let _ = std::fs::remove_file(&cible);
        }
    }
    r.with_context(|| format!("écriture de {}", cible.display()))?;
    Ok(cible)
}

/// Crée un fichier vide au premier nom libre.
fn reserver(dossier: &Path, nom: &str) -> Result<PathBuf> {
    let base: String = nom_valide(nom).chars().take(NOM_MAX).collect();
    let mut n = 1;
    loop {
        let p = dossier.join(if n == 1 { format!("{base}.json") } else { format!("{base} ({n}).json") });
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(_) => return Ok(p),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e).with_context(|| format!("création de {}", p.display())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fiche() -> Fiche {
        let r = |q: &str, r: &str| (q.to_string(), r.to_string());
        Fiche {
            site: "SITE D'ESSAI".into(),
            bigramme: "SE".into(),
            reference: "REF/12:3".into(),
            indice: "A".into(),
            script: false,
            modele: "Modèle.pdf".into(),
            date: "2026-01-02T03:04:05".into(),
            reponses: vec![r("Titre", "Évaluation \"x\"\nsuite"), r("Accord", "oui"), r("Date", "1"), r("Date", "2"), r("Ancienne", "perdue"), r("Vide", "")],
        }
    }

    #[test]
    fn ecriture_et_doublons() {
        let d = std::env::temp_dir().join(format!("reemaker_catalogue_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(lister(&d), (vec![], 0));
        let f = fiche();
        let a = enregistrer(&d, &f, None).unwrap();
        assert_eq!(a.file_name().unwrap().to_str().unwrap(), "SITE D'ESSAI - REF-12-3 - A.json");
        assert_eq!(Fiche::lire(&a).unwrap(), f);
        // Même nom : à la place, ou à côté.
        assert_eq!(homonyme(&d, &f.nom()), Some(a.clone()));
        let mut g = Fiche { date: "2026-01-03T00:00:00".into(), ..f.clone() };
        let b = enregistrer(&d, &g, None).unwrap();
        assert_eq!(b.file_name().unwrap().to_str().unwrap(), "SITE D'ESSAI - REF-12-3 - A (2).json");
        assert_eq!(homonyme(&d, &f.nom()), Some(b.clone()));
        g.bigramme = "ZZ".into();
        assert_eq!(enregistrer(&d, &g, Some(&b)).unwrap(), b);
        // Un autre REE dont le nom de fichier serait le même n'est pas un homonyme.
        let h = Fiche { reference: "REF-12-3".into(), date: String::new(), ..f.clone() };
        assert_eq!(homonyme(&d, &h.nom()), None);
        let c = enregistrer(&d, &h, None).unwrap();
        std::fs::write(d.join("abime.json"), "{").unwrap();
        assert_eq!(lister(&d), (vec![(b, g), (a, f), (c, h)], 1));
        let long = Fiche { reference: "é".repeat(400), ..fiche() };
        enregistrer(&d, &long, None).unwrap();
        assert!(std::fs::read_dir(&d).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with("tmp")));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn reprise_dans_un_modele_modifie() {
        let q = |l: &str, genre: Genre| Question { genre, defaut: "défaut".into(), ..Question::simple(l) };
        let f = fiche();
        let r = f.reprendre(&[q("Date", Genre::Ligne), q("Nouvelle", Genre::Ligne), q("titre :", Genre::Multiligne), q("Accord", Genre::Case), q("Date", Genre::Ligne), q("Vide", Genre::Ligne)]);
        assert_eq!(r.reponses, ["1", "défaut", "Évaluation \"x\"\nsuite", "oui", "2", ""]);
        assert_eq!(r.nouvelles, ["Nouvelle"]);
        assert_eq!(r.perdues, [("Ancienne".to_string(), "perdue".to_string())]);
        // Réponses qui ne conviennent plus : refusées ou coupées, et signalées.
        let mut titre = q("Titre", Genre::Multiligne);
        titre.max = Some(10);
        let r = f.reprendre(&[titre, q("Accord", Genre::Choix(vec!["Vert".into()])), q("Ancienne", Genre::Case)]);
        assert_eq!(r.reponses, ["Évaluation", "défaut", "défaut"]);
        assert_eq!(r.perdues.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(), ["Titre", "Accord", "Date", "Date", "Ancienne"]);
        // La casse imposée n'est pas une perte.
        let mut a = q("Ancienne", Genre::Ligne);
        a.majuscule = true;
        let r = f.reprendre(&[a]);
        assert_eq!(r.reponses, ["PERDUE"]);
        assert!(!r.perdues.iter().any(|p| p.0 == "Ancienne"));
    }

    #[test]
    fn recherche() {
        let f = fiche();
        assert!(f.contient("") && f.contient("ref/12 évalu") && !f.contient("ref absent"));
        assert_eq!(f.date_lisible(), "02/01/2026 à 03:04");
    }
}
