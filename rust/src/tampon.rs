//! Foliotage : tampons, folios annulés et assemblage avec la page de garde.

use crate::canvas::{ajuster, AlignH, AlignV, Canvas, Couleur, Rect};
use crate::pdf::{self, Geometrie};
use crate::polices::{JeuPolices, Police};
use anyhow::{bail, Result};
use lopdf::{dictionary, Document, Object, ObjectId};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Coin {
    HautGauche,
    HautDroite,
    BasGauche,
    BasDroite,
}

impl Coin {
    pub const TOUS: [(Coin, &'static str); 4] = [
        (Coin::HautGauche, "En haut à gauche"),
        (Coin::HautDroite, "En haut à droite"),
        (Coin::BasGauche, "En bas à gauche"),
        (Coin::BasDroite, "En bas à droite"),
    ];
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum StyleTampon {
    Classique,
    Compact,
}

impl StyleTampon {
    pub fn taille(self) -> (f64, f64) {
        match self {
            StyleTampon::Classique => (150.0, 60.0),
            StyleTampon::Compact => (358.0, 16.0),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Tranche {
    pub numero: u8,
    pub cycle: String,
    pub couleur: Couleur,
    pub accent: Couleur,
}

#[derive(Clone, Debug)]
pub struct Foliotage {
    pub site: String,
    pub bigramme: String,
    pub reference: String,
    pub indice: String,
    pub premier_folio: i64,
    /// Pages à folioter (à partir de 1, bornes comprises) ; `None` : toutes.
    pub etendue: Option<(usize, usize)>,
    /// Foliotage partiel : garder aussi les pages non foliotées.
    pub garder_hors_etendue: bool,
    /// Pages annulées (à partir de 1).
    pub annulees: BTreeSet<usize>,
    pub style: StyleTampon,
    pub coin: Coin,
    pub marge_laterale: f64,
    pub marge_verticale: f64,
    pub texte_annule: String,
}

/// Valeurs disponibles pour une page de garde.
#[derive(Clone, Debug, Default)]
pub struct Contexte {
    pub site: String,
    pub bigramme: String,
    pub tranche: String,
    pub reference: String,
    pub indice: String,
    pub cycle: String,
    pub premier_folio: String,
    pub dernier_folio: String,
    pub nombre_folios: String,
    pub couleur: Couleur,
    pub accent: Couleur,
}

/// Dessine une page de garde dans le document et rend les pages créées, qui
/// ne sont pas encore accrochées à l'arbre.
pub type PageDeGarde<'a> = dyn Fn(&mut Document, &Contexte) -> Result<Vec<ObjectId>> + Send + Sync + 'a;

impl Foliotage {
    pub fn bornes(&self, nb_pages: usize) -> Result<(usize, usize)> {
        let (d, f) = self.etendue.unwrap_or((1, nb_pages));
        if d < 1 || f > nb_pages || d > f {
            bail!("l'étendue {d} à {f} n'est pas valide pour un document de {nb_pages} page(s)");
        }
        Ok((d, f))
    }

    pub fn contexte(&self, t: &Tranche, nb_pages: usize) -> Contexte {
        let (d, f) = self.bornes(nb_pages).unwrap_or((1, nb_pages));
        let dernier = self.premier_folio + (f - d) as i64;
        Contexte {
            site: self.site.clone(),
            bigramme: self.bigramme.clone(),
            tranche: t.numero.to_string(),
            reference: self.reference.clone(),
            indice: self.indice.clone(),
            cycle: t.cycle.clone(),
            premier_folio: self.premier_folio.to_string(),
            dernier_folio: dernier.to_string(),
            nombre_folios: (f - d + 1).to_string(),
            couleur: t.couleur,
            accent: t.accent,
        }
    }

    /// Foliote une copie du document pour une tranche. `suivi` reçoit le
    /// nombre de pages traitées et rend `false` pour abandonner.
    pub fn appliquer(&self, base: &Document, t: &Tranche, garde: Option<&PageDeGarde>, suivi: &dyn Fn(usize) -> bool) -> Result<Document> {
        let mut doc = base.clone();
        let pages: Vec<ObjectId> = doc.get_pages().into_values().collect();
        let (debut, fin) = self.bornes(pages.len())?;
        let mut jeu = JeuPolices::nouveau();
        for i in debut..=fin {
            if !suivi(i) {
                bail!("opération abandonnée");
            }
            let page = pages[i - 1];
            let geo = Geometrie::de(&doc, page);
            if self.annulees.contains(&i) {
                self.annuler(&mut doc, &mut jeu, page, geo, t.couleur, i)?;
            }
            self.tamponner(&mut doc, &mut jeu, page, geo, t, self.premier_folio + (i - debut) as i64, i)?;
        }
        jeu.terminer(&mut doc)?;
        if self.etendue.is_some() && !self.garder_hors_etendue {
            pdf::garder_pages(&mut doc, debut, fin);
        }
        if let Some(g) = garde {
            let nouvelles = g(&mut doc, &self.contexte(t, pages.len()))?;
            pdf::accrocher_pages(&mut doc, &nouvelles, true)?;
        }
        Ok(doc)
    }

    fn annuler(&self, doc: &mut Document, jeu: &mut JeuPolices, page: ObjectId, geo: Geometrie, c: Couleur, num: usize) -> Result<()> {
        let (lv, hv) = geo.taille_vue();
        let marge = 60f64.min(lv / 6.0).min(hv / 6.0);
        let (l, h) = (lv - 2.0 * marge, hv - 2.0 * marge);
        let mut cv = Canvas::default();
        cv.trait_(c, 2.0);
        cv.fond(c);
        cv.ligne(2.0, 2.0, 2.0, h);
        cv.ligne(marge / 2.0, h, l, 0.0);
        let (taille, lignes) = ajuster(Police::NORMALE, &self.texte_annule, l, h, 70.0, true);
        cv.bloc_texte(doc, jeu, Police::NORMALE, taille, Rect::new(0.0, 0.0, l, h), AlignH::Milieu, AlignV::Centre, &lignes);
        poser(doc, jeu, page, geo, cv, Rect::new(marge, marge, l, h), &format!("Cancel_p{num}"))
    }

    #[allow(clippy::too_many_arguments)]
    fn tamponner(&self, doc: &mut Document, jeu: &mut JeuPolices, page: ObjectId, geo: Geometrie, t: &Tranche, folio: i64, num: usize) -> Result<()> {
        let (l, h) = self.style.taille();
        let cv = self.dessiner(doc, jeu, t, folio);
        let (lv, hv) = geo.taille_vue();
        let x = match self.coin {
            Coin::HautGauche | Coin::BasGauche => self.marge_laterale,
            _ => lv - l - self.marge_laterale,
        };
        let y = match self.coin {
            Coin::BasGauche | Coin::BasDroite => self.marge_verticale,
            _ => hv - h - self.marge_verticale,
        };
        poser(doc, jeu, page, geo, cv, Rect::new(x, y, l, h), &format!("Tampon_p{num}"))
    }

    fn dessiner(&self, doc: &mut Document, jeu: &mut JeuPolices, t: &Tranche, folio: i64) -> Canvas {
        const E: f64 = 1.0; // épaisseur du trait
        const T: f64 = 8.0; // taille de la police
        let (l, h) = self.style.taille();
        let site = format!("Site de {}", self.site);
        let tranche = format!("Tr. {}", t.numero);
        let indice = format!("Ind. {}", self.indice);
        let folio = format!("Folio {folio}");
        let cycle = format!("Cycle {}", t.cycle);
        let mut cv = Canvas::default();
        cv.trait_(t.couleur, E);
        cv.fond(Couleur::BLANC);
        cv.rectangle(Rect::new(E / 2.0, E / 2.0, l - E, h - E), "B");
        let mut zones: Vec<(&str, f64, f64, f64)> = Vec::new(); // texte, x, y, largeur
        match self.style {
            StyleTampon::Classique => {
                const M: f64 = 4.0;
                cv.ligne(0.0, 20.0, l, 20.0);
                cv.ligne(0.0, 40.0, l, 40.0);
                cv.ligne(100.0, 20.0, 100.0, 40.0);
                cv.ligne(60.0, 0.0, 60.0, 20.0);
                let droite = Police::NORMALE.largeur(&tranche, T);
                zones.push((&folio, M, 7.0, 60.0 - 2.0 * M));
                zones.push((&cycle, 60.0 + M, 7.0, l - 60.0 - 2.0 * M));
                zones.push((&self.reference, M, 27.0, 100.0 - 2.0 * M));
                zones.push((&indice, 100.0 + M, 27.0, l - 100.0 - 2.0 * M));
                zones.push((&site, M, 47.0, l - 3.0 * M - droite));
                zones.push((&tranche, l - M - droite, 47.0, droite + 0.01));
            }
            StyleTampon::Compact => {
                let barres = [0.0, 110.0, 134.0, 214.0, 253.0, 305.0, l];
                for b in &barres[1..6] {
                    cv.ligne(*b, 0.0, *b, h);
                }
                for (i, texte) in [&site, &tranche, &self.reference, &indice, &cycle, &folio].into_iter().enumerate() {
                    zones.push((texte, barres[i] + 2.0, 5.0, barres[i + 1] - barres[i] - 4.0));
                }
            }
        }
        cv.fond(t.couleur);
        for (texte, x, y, large) in zones {
            cv.texte_ajuste(doc, jeu, Police::NORMALE, T, x, y, large, AlignH::Gauche, texte);
        }
        cv
    }
}

/// Pose un dessin sur la page sous forme d'annotation « tampon », imprimable
/// et déplaçable dans un lecteur PDF, comme dans la version Qt.
fn poser(doc: &mut Document, jeu: &JeuPolices, page: ObjectId, geo: Geometrie, cv: Canvas, r: Rect, nom: &str) -> Result<()> {
    let forme = cv.en_formulaire(doc, jeu, r.l, r.h, geo.matrice());
    pdf::ajouter_annotation(
        doc,
        page,
        dictionary! {
            "Type" => "Annot", "Subtype" => "Stamp", "P" => page,
            "Rect" => pdf::objet_rect(geo.vers_page(r)),
            "AP" => dictionary! { "N" => forme },
            "F" => 4,
            "T" => Object::string_literal(nom),
            "NM" => Object::string_literal(nom),
        },
    )
}

/// `REE_ref[A].pdf` + tranche 2 donne `REE_ref[A]_TR2.pdf`.
pub fn nom_tranche(sortie: &Path, tranche: u8) -> PathBuf {
    let base = sortie.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let base = match base.to_lowercase().strip_suffix(".pdf") {
        Some(_) => base[..base.len() - 4].to_string(),
        None => base,
    };
    sortie.with_file_name(format!("{base}_TR{tranche}.pdf"))
}
