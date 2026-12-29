//! Assistant de foliotage, commun aux deux modes.

use super::apercu::{self, Apercu, Vignettes};
use super::{champ, nom, nom_valide, ouvrir, theme, tige, App};
use crate::config::{lister, Config};
use crate::modele::Modele;
use crate::outils::{extraire_pages, liste_pages};
use crate::pdf;
use crate::script::{Genre, Images, Question, Script};
use crate::tampon::{nom_tranche, Coin, Contexte, Foliotage, Tranche};
use anyhow::{Context as _, Result};
use eframe::egui::{self, Align, Color32, Context, Layout, RichText, Sense, Stroke, Ui};
use lopdf::{Document, ObjectId};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const DPI: f32 = 170.0;
const ETAPES: [&str; 5] = ["Procédure", "Informations", "Folios annulés", "Page de garde", "Générer"];

struct Ouvert {
    chemin: PathBuf,
    doc: Arc<Document>,
    infos: Vec<(&'static str, String)>,
    nb: usize,
    vignettes: Vignettes,
    grandes: Vignettes,
    /// Dégâts constatés à l'ouverture.
    remarque: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Source {
    Aucune,
    Pdf,
    Script,
}

#[derive(Clone)]
pub enum Contenu {
    Pdf(Arc<Modele>),
    Script(Arc<Script>),
}

impl Contenu {
    fn questions(&self) -> Vec<Question> {
        match self {
            Contenu::Pdf(m) => m.questions.clone(),
            Contenu::Script(s) => s.questions(),
        }
    }
    fn avertissements(&self) -> &[String] {
        match self {
            Contenu::Pdf(m) => &m.avertissements,
            Contenu::Script(s) => &s.avertissements,
        }
    }
    fn demande_bigramme(&self) -> bool {
        match self {
            Contenu::Pdf(m) => m.automatiques.contains(&crate::modele::BIGRAMME),
            Contenu::Script(s) => s.commandes().any(|c| c.cles.iter().any(|k| k.1.contains("{Bigramme}"))),
        }
    }
    fn dessiner(&self, doc: &mut Document, ctx: &Contexte, rep: &[String], images: &Images, garder: bool) -> Result<Vec<ObjectId>> {
        match self {
            Contenu::Pdf(m) => m.remplir(doc, ctx, rep, images, garder),
            Contenu::Script(s) => s.dessiner(doc, ctx, rep, images, false),
        }
    }
    /// Document ne contenant que la page de garde.
    fn seule(&self, ctx: &Contexte, rep: &[String], images: &Images, garder: bool) -> Result<Document> {
        let mut d = pdf::vide();
        let p = self.dessiner(&mut d, ctx, rep, images, garder)?;
        pdf::accrocher_pages(&mut d, &p, false)?;
        Ok(d)
    }
}

pub struct Garde {
    pub source: Source,
    pdfs: Vec<PathBuf>,
    integres: Vec<PathBuf>,
    personnels: Vec<PathBuf>,
    pub(super) choix: Option<PathBuf>,
    pub contenu: Option<Contenu>,
    pub(super) questions: Vec<Question>,
    pub(super) reponses: Vec<String>,
    /// Nom et réponses de la dernière saisie enregistrée ou reprise.
    pub(super) enregistree: Option<(String, Vec<String>)>,
    pub(super) erreur: Option<String>,
    version: u64,
    apercu: Apercu,
}

pub struct Etat {
    etape: usize,
    ouvert: Option<Ouvert>,
    partiel: bool,
    debut: usize,
    fin: usize,
    garder: bool,
    annulees: BTreeSet<usize>,
    saisie_annulees: String,
    page_vue: Option<usize>,
    tranches: [bool; 10],
    /// Place le curseur dans le premier cycle manquant à la prochaine image.
    viser_cycle: bool,
    pub(super) garde: Garde,
    tampon: Apercu,
    dossier: Option<PathBuf>,
    pub(super) nom_sortie: Option<String>,
    pub(super) catalogue: Option<super::catalogue::Vue>,
    resultat: Vec<PathBuf>,
}

impl Etat {
    pub fn new(cfg: &Config) -> Etat {
        Etat {
            etape: 0,
            ouvert: None,
            partiel: false,
            debut: 1,
            fin: 1,
            garder: true,
            annulees: BTreeSet::new(),
            saisie_annulees: String::new(),
            page_vue: None,
            tranches: [false; 10],
            viser_cycle: false,
            garde: Garde {
                source: if cfg.avance && !cfg.garde_script.is_empty() { Source::Script } else if cfg.garde_pdf.is_empty() { Source::Aucune } else { Source::Pdf },
                pdfs: Vec::new(),
                integres: Vec::new(),
                personnels: Vec::new(),
                choix: None,
                contenu: None,
                questions: Vec::new(),
                reponses: Vec::new(),
                enregistree: None,
                erreur: None,
                version: 0,
                apercu: Apercu::default(),
            },
            tampon: Apercu::default(),
            dossier: None,
            nom_sortie: None,
            catalogue: None,
            resultat: Vec::new(),
        }
    }

    fn etendue(&self) -> Option<(usize, usize)> {
        self.partiel.then_some((self.debut, self.fin))
    }
}

impl App {
    // ---- Ouverture ------------------------------------------------------

    pub fn ouvrir_procedure(&mut self, ctx: &Context, p: &Path) {
        let (p, reparer, c) = (std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()), self.cfg.reparer, ctx.clone());
        self.lancer(
            ctx,
            "Ouverture de la procédure",
            0,
            move |_| {
                let octets = std::fs::read(&p).with_context(|| format!("lecture de {}", p.display()))?;
                let taille = octets.len();
                let o = crate::ouverture::ouvrir(octets, reparer)?;
                let infos = pdf::informations(&o.doc, taille);
                let (doc, octets, remarque) = (o.doc, Arc::new(o.octets), o.remarque);
                Ok(Ouvert {
                    chemin: p,
                    nb: doc.get_pages().len(),
                    infos,
                    vignettes: Vignettes::new(&c, octets.clone(), 230.0),
                    grandes: Vignettes::new(&c, octets, 1100.0),
                    doc: Arc::new(doc),
                    remarque,
                })
            },
            |app, _, o| {
                let e = &mut app.foliotage;
                (e.debut, e.fin, e.partiel) = (1, o.nb, false);
                e.annulees.clear();
                e.saisie_annulees.clear();
                e.resultat.clear();
                e.nom_sortie = None;
                e.dossier = o.chemin.parent().map(Path::to_path_buf);
                e.etape = 0;
                e.tampon.oublier();
                e.ouvert = Some(o);
                app.onglet = super::Onglet::Foliotage;
            },
        );
    }

    fn reglages_foliotage(&self) -> Foliotage {
        let (c, e) = (&self.cfg, &self.foliotage);
        Foliotage {
            site: c.site.clone(),
            bigramme: c.bigramme.clone(),
            reference: c.reference.clone(),
            indice: c.indice.clone(),
            premier_folio: c.premier_folio,
            etendue: e.etendue(),
            garder_hors_etendue: e.garder,
            annulees: e.annulees.clone(),
            style: c.style,
            coin: c.coin,
            marge_laterale: c.marge_laterale,
            marge_verticale: c.marge_verticale,
            texte_annule: c.texte_annule.clone(),
        }
    }

    fn tranche(&self, i: usize) -> Tranche {
        Tranche { numero: i as u8, cycle: self.cfg.cycles[i].clone(), couleur: self.cfg.couleurs[i], accent: self.cfg.accents[i] }
    }

    fn tranches_choisies(&self) -> Vec<Tranche> {
        (0..10).filter(|i| self.foliotage.tranches[*i]).map(|i| self.tranche(i)).collect()
    }

    /// Tranches cochées dont le cycle est vide.
    fn cycles_manquants(&self) -> Vec<usize> {
        (0..10).filter(|i| self.foliotage.tranches[*i] && self.cfg.cycles[*i].trim().is_empty()).collect()
    }

    /// Change d'étape, sauf pour avancer au-delà des tranches tant qu'un cycle manque.
    fn aller_etape(&mut self, i: usize) {
        if self.foliotage.etape == 1 && i > 1 && !self.cycles_manquants().is_empty() {
            self.foliotage.viser_cycle = true;
        } else {
            self.foliotage.etape = i;
        }
    }

    /// Ce qui empêche encore de générer, avec l'étape concernée.
    fn manques(&self) -> Vec<(usize, String)> {
        let (c, e) = (&self.cfg, &self.foliotage);
        let mut v = Vec::new();
        if e.ouvert.is_none() {
            v.push((0, "Choisissez la procédure à folioter.".to_string()));
        }
        for (t, n) in [(&c.site, "le nom du site"), (&c.reference, "la référence du REE"), (&c.indice, "l'indice du REE")] {
            if t.trim().is_empty() {
                v.push((1, format!("Renseignez {n}.")));
            }
        }
        let demande = e.garde.source != Source::Aucune && e.garde.contenu.as_ref().is_some_and(Contenu::demande_bigramme);
        if demande && c.bigramme.trim().is_empty() {
            v.push((1, "Renseignez le bigramme du site : la page de garde l'utilise.".into()));
        }
        if !e.tranches.contains(&true) {
            v.push((1, "Cochez au moins une tranche.".into()));
        }
        for i in self.cycles_manquants() {
            v.push((1, format!("Renseignez le cycle de la tranche {i}.")));
        }
        if e.garde.source != Source::Aucune {
            if e.garde.contenu.is_none() {
                v.push((3, "Choisissez une page de garde, ou « Sans page de garde ».".into()));
            }
            for (q, _) in e.garde.questions.iter().zip(&e.garde.reponses).filter(|(q, r)| q.manque(r)) {
                v.push((3, format!("Répondez à « {} ».", q.libelle.trim().trim_end_matches(':').trim())));
            }
        }
        v
    }

    // ---- Page -----------------------------------------------------------

    pub fn page_foliotage(&mut self, ui: &mut Ui) {
        let manques = self.manques();
        ui.horizontal(|ui| {
            for (i, t) in ETAPES.iter().enumerate() {
                let actif = i == self.foliotage.etape;
                let fait = !manques.iter().any(|m| m.0 == i) && self.foliotage.ouvert.is_some() && i < 4;
                let libre = i == 0 || self.foliotage.ouvert.is_some();
                let texte = RichText::new(format!("{}  {t}", i + 1)).size(15.0).color(if actif { Color32::WHITE } else if fait { theme::VERT } else { theme::GRIS });
                let b = egui::Button::new(if actif { texte.strong() } else { texte }).fill(if actif { theme::BLEU } else { Color32::WHITE }).min_size(egui::vec2(0.0, 32.0));
                if ui.add_enabled(libre, b).clicked() {
                    self.aller_etape(i);
                }
            }
        });
        ui.add_space(6.0);
        let (haut, mut bas) = {
            let z = ui.available_rect_before_wrap();
            z.split_top_bottom_at_y(z.max.y - 42.0)
        };
        bas.min.y += 10.0;
        ui.scope_builder(egui::UiBuilder::new().max_rect(bas), |ui| {
            ui.horizontal(|ui| {
                let e = &self.foliotage;
                let mut aller = None;
                if ui.add_enabled(e.etape > 0, egui::Button::new("Précédent")).clicked() {
                    aller = Some(e.etape - 1);
                }
                if let Some(o) = &e.ouvert {
                    ui.label(RichText::new(format!("{}, {} page(s)", nom(&o.chemin), o.nb)).color(theme::GRIS));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if e.etape < 4 && theme::principal(ui, "Suivant", e.ouvert.is_some()).clicked() {
                        aller = Some(e.etape + 1);
                    }
                });
                if let Some(i) = aller {
                    self.aller_etape(i);
                }
            });
        });
        ui.scope_builder(egui::UiBuilder::new().max_rect(haut), |ui| match self.foliotage.etape {
            0 => self.etape_procedure(ui),
            1 => self.etape_informations(ui),
            2 => self.etape_annulation(ui),
            3 => self.etape_garde(ui),
            _ => self.etape_generer(ui, &manques),
        });
        self.fenetre_catalogue(ui.ctx());
    }

    fn etape_procedure(&mut self, ui: &mut Ui) {
        let mut choisir = false;
        let vide = self.foliotage.ouvert.is_none();
        if vide {
            theme::carte(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.3);
                    ui.label(theme::gras("Choisissez la procédure à folioter", 20.0));
                    theme::aide(ui, "Vous pouvez aussi déposer un fichier PDF dans cette fenêtre.");
                    ui.add_space(12.0);
                    choisir = theme::principal(ui, "Ouvrir un PDF...", true).clicked();
                });
            });
        } else if let Some(o) = &mut self.foliotage.ouvert {
            theme::deux_colonnes(ui, |g, d| {
                theme::carte(g, |ui| {
                    ui.set_min_size(ui.available_size());
                    theme::titre(ui, &nom(&o.chemin));
                    ui.add_space(6.0);
                    egui::Grid::new("infos").num_columns(2).spacing([18.0, 7.0]).show(ui, |ui| {
                        for (n, v) in &o.infos {
                            ui.label(RichText::new(*n).color(theme::GRIS));
                            ui.add(egui::Label::new(v).truncate());
                            ui.end_row();
                        }
                    });
                    if let Some(r) = &o.remarque {
                        ui.add_space(6.0);
                        egui::ScrollArea::vertical().id_salt("remarque").max_height(170.0).show(ui, |ui| {
                            ui.add(egui::Label::new(RichText::new(r).color(theme::ORANGE)).wrap());
                        });
                    }
                    ui.add_space(10.0);
                    choisir = ui.button("Choisir un autre PDF...").clicked();
                });
                theme::carte(d, |ui| {
                    ui.set_min_size(ui.available_size());
                    voir_page(ui, &mut o.grandes, 0);
                });
            });
        }
        if choisir {
            if let Some(p) = self.choisir_fichier("Procedure", "Procédure à folioter", ("Document PDF", &["pdf"])) {
                self.ouvrir_procedure(ui.ctx(), &p);
            }
        }
    }

    fn etape_informations(&mut self, ui: &mut Ui) {
        theme::deux_colonnes(ui, |g, d| {
            theme::carte(g, |ui| {
                ui.set_min_size(ui.available_size());
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.saisie_informations(ui));
            });
            theme::carte(d, |ui| {
                ui.set_min_size(ui.available_size());
                theme::titre(ui, "Aperçu du tampon");
                self.apercu_tampon(ui);
            });
        });
    }

    fn saisie_informations(&mut self, ui: &mut Ui) {
        let manquants = self.cycles_manquants();
        let c = &mut self.cfg;
        theme::titre(ui, "Tampon");
        ui.horizontal(|ui| {
            champ(ui, "Nom du site", &mut c.site, 300.0);
            champ(ui, "Bigramme", &mut c.bigramme, 70.0).on_hover_text("Les deux lettres du site, à placer dans une page de garde avec {Bigramme}");
        });
        ui.horizontal(|ui| {
            if champ(ui, "Référence du REE", &mut c.reference, 300.0).changed() {
                self.foliotage.nom_sortie = None;
            }
            if champ(ui, "Indice", &mut c.indice, 70.0).changed() {
                self.foliotage.nom_sortie = None;
            }
        });
        if let Some((i, _)) = c.bigramme.char_indices().nth(2) {
            c.bigramme.truncate(i);
        }
        for t in [&mut c.site, &mut c.bigramme, &mut c.reference, &mut c.indice] {
            if t.chars().any(char::is_lowercase) {
                *t = t.to_uppercase();
            }
        }
        ui.horizontal(|ui| {
            ui.label("Numéro du premier folio");
            ui.add(egui::DragValue::new(&mut c.premier_folio).range(0..=99999));
        });
        ui.add_space(8.0);
        theme::titre(ui, "Pages à folioter");
        let e = &mut self.foliotage;
        let nb = e.ouvert.as_ref().map_or(1, |o| o.nb);
        ui.radio_value(&mut e.partiel, false, format!("Tout le document ({nb} pages)"));
        ui.horizontal(|ui| {
            ui.radio_value(&mut e.partiel, true, "De la page");
            ui.add_enabled(e.partiel, egui::DragValue::new(&mut e.debut).range(1..=nb));
            ui.label("à la page");
            ui.add_enabled(e.partiel, egui::DragValue::new(&mut e.fin).range(1..=nb));
        });
        if e.partiel {
            e.fin = e.fin.max(e.debut);
            ui.indent("hors", |ui| {
                ui.radio_value(&mut e.garder, true, "Garder aussi les pages non foliotées");
                ui.radio_value(&mut e.garder, false, "Ne garder que les pages foliotées");
            });
        }
        ui.add_space(8.0);
        theme::titre(ui, "Tranches et cycles");
        match manquants.as_slice() {
            [] => theme::aide(ui, "Un document est produit pour chaque tranche cochée."),
            [i] => theme::manque(ui, &format!("Renseignez le cycle de la tranche {i}, ou décochez-la.")),
            l => theme::manque(ui, &format!("Renseignez le cycle des tranches {}, ou décochez-les.", l.iter().map(usize::to_string).collect::<Vec<_>>().join(", "))),
        }
        let viser = std::mem::take(&mut e.viser_cycle).then(|| manquants.first().copied()).flatten();
        egui::Grid::new("tranches").num_columns(2).spacing([28.0, 7.0]).show(ui, |ui| {
            for i in 0..10 {
                ui.horizontal(|ui| {
                    pastille(ui, c.couleurs[i]);
                    ui.checkbox(&mut e.tranches[i], format!("Tranche {i}"));
                    if manquants.contains(&i) {
                        theme::bord_rouge(ui);
                    }
                    let r = ui.add_sized([82.0, 27.0], theme::saisie(&mut c.cycles[i]).char_limit(5).hint_text("cycle"));
                    if viser == Some(i) {
                        r.request_focus();
                        r.scroll_to_me(None);
                    }
                    if r.changed() {
                        c.cycles[i] = c.cycles[i].to_uppercase();
                        e.tranches[i] |= !c.cycles[i].is_empty();
                    }
                });
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
        });
    }

    fn apercu_tampon(&mut self, ui: &mut Ui) {
        let Some(o) = &self.foliotage.ouvert else { return };
        let doc = o.doc.clone();
        let mut f = self.reglages_foliotage();
        let page = f.etendue.map_or(1, |e| e.0);
        f.etendue = None;
        f.annulees = if f.annulees.contains(&page) { [1].into() } else { BTreeSet::new() };
        let t = self.tranches_choisies().into_iter().next().unwrap_or_else(|| self.tranche(1));
        self.foliotage.tampon.demander(ui.ctx(), format!("{page}{f:?}{t:?}"), DPI, 1, || {
            Box::new(move || pdf::octets(&mut f.appliquer(&extraire_pages(&doc, &[page])?, &t, None, &|_| true)?))
        });
        // Le tampon agrandi, puis la page entière.
        if let Some(img) = self.foliotage.tampon.images.first() {
            const M: f32 = 6.0;
            let (l, h) = self.cfg.style.taille();
            let page = img.size_vec2() * 72.0 / DPI;
            let (l, h, ml, mv) = (l as f32, h as f32, self.cfg.marge_laterale as f32, self.cfg.marge_verticale as f32);
            let x = if matches!(self.cfg.coin, Coin::HautGauche | Coin::BasGauche) { ml } else { page.x - l - ml };
            let y = if matches!(self.cfg.coin, Coin::HautGauche | Coin::HautDroite) { mv } else { page.y - h - mv };
            let r = egui::Rect::from_min_size(egui::pos2(x - M, y - M), egui::vec2(l + 2.0 * M, h + 2.0 * M));
            let uv = egui::Rect::from_min_max((r.min.to_vec2() / page).to_pos2(), (r.max.to_vec2() / page).to_pos2());
            let k = (ui.available_width() / r.width()).min(2.0);
            ui.vertical_centered(|ui| ui.add(egui::Image::new((img.id(), r.size() * k)).uv(uv)));
            ui.add_space(4.0);
        }
        self.foliotage.tampon.montrer(ui, Sense::hover());
    }

    fn etape_annulation(&mut self, ui: &mut Ui) {
        let e = &mut self.foliotage;
        let Some(o) = &mut e.ouvert else { return };
        let (d, f) = if e.partiel { (e.debut, e.fin) } else { (1, o.nb) };
        ui.horizontal(|ui| {
            ui.label("Cliquez sur les pages à annuler, ou saisissez-les :");
            let r = ui.add(theme::saisie(&mut e.saisie_annulees).hint_text("ex. 3, 5-8").desired_width(180.0));
            let valider = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let mut appliquer = |annuler: bool| match liste_pages(&e.saisie_annulees, o.nb) {
                Ok(l) if !e.saisie_annulees.trim().is_empty() => {
                    for p in l.into_iter().filter(|p| (d..=f).contains(p)) {
                        if annuler { e.annulees.insert(p); } else { e.annulees.remove(&p); }
                    }
                    e.saisie_annulees.clear();
                    None
                }
                Ok(_) => None,
                Err(x) => Some(x),
            };
            let mut erreur = None;
            if ui.button("Annuler ces folios").clicked() || valider {
                erreur = appliquer(true);
            }
            if ui.button("Rétablir").clicked() {
                erreur = appliquer(false);
            }
            if let Some(x) = erreur {
                self.messages.push(super::Message { titre: "Pages à annuler".into(), texte: x.to_string(), erreur: true, boutons: Vec::new() });
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add_enabled(!e.annulees.is_empty(), egui::Button::new("Tout rétablir")).clicked() {
                    e.annulees.clear();
                }
                ui.label(format!("{} folio(s) annulé(s)", e.annulees.range(d..=f).count()));
            });
        });
        ui.add_space(4.0);
        const CASE: egui::Vec2 = egui::vec2(172.0, 214.0);
        theme::carte(ui, |ui| {
            ui.set_min_size(ui.available_size());
            if o.vignettes.en_panne {
                ui.colored_label(theme::ORANGE, "Certaines pages ne peuvent pas être affichées ; elles seront tout de même foliotées.");
            }
            let col = ((ui.available_width() - 16.0) / (CASE.x + 8.0)).floor().max(1.0) as usize;
            let rangs = (f + 1 - d).div_ceil(col);
            egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, CASE.y, rangs, |ui, visibles| {
                for r in visibles {
                    ui.horizontal(|ui| {
                        for p in (d + r * col..d + (r + 1) * col).take_while(|p| *p <= f) {
                            let annule = e.annulees.contains(&p);
                            let (zone, rep) = ui.allocate_exact_size(CASE, Sense::click());
                            let peintre = ui.painter();
                            let fond = if annule { Color32::from_rgb(253, 232, 226) } else if rep.hovered() { Color32::from_rgb(232, 240, 250) } else { Color32::from_rgb(243, 245, 248) };
                            peintre.rect(zone, 5, fond, Stroke::new(if annule { 2.0_f32 } else { 1.0 }, if annule { theme::ORANGE } else { Color32::from_rgb(214, 219, 227) }), egui::StrokeKind::Inside);
                            let cadre = egui::Rect::from_min_max(zone.min + egui::vec2(8.0, 8.0), zone.max - egui::vec2(8.0, 26.0));
                            if let Some(t) = o.vignettes.page(ui.ctx(), p - 1) {
                                let s = t.size_vec2();
                                let r = egui::Rect::from_center_size(cadre.center(), s * (cadre.width() / s.x).min(cadre.height() / s.y));
                                peintre.image(t.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                                if annule {
                                    peintre.line_segment([r.left_top(), r.right_bottom()], Stroke::new(3.0_f32, theme::ORANGE));
                                }
                            }
                            let folio = self.cfg.premier_folio + (p - d) as i64;
                            peintre.text(zone.center_bottom() - egui::vec2(0.0, 13.0), egui::Align2::CENTER_CENTER, format!("Page {p}, folio {folio}{}", if annule { " annulé" } else { "" }), egui::FontId::proportional(12.5), if annule { theme::ORANGE } else { theme::GRIS });
                            if rep.clicked() && !e.annulees.remove(&p) {
                                e.annulees.insert(p);
                            }
                            if rep.secondary_clicked() {
                                e.page_vue = Some(p);
                            }
                            rep.on_hover_text("Clic : annuler ou rétablir. Clic droit : agrandir.");
                        }
                    });
                }
            });
        });
        if let Some(p) = e.page_vue {
            let r = egui::Modal::new("page".into()).show(ui.ctx(), |ui| {
                let s = ui.ctx().content_rect().size() * 0.86;
                ui.set_width((s.y * 0.8).min(s.x));
                ui.set_height(s.y);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Page {p}")).strong());
                    if ui.add_enabled(p > d, egui::Button::new("Précédente")).clicked() {
                        e.page_vue = Some(p - 1);
                    }
                    if ui.add_enabled(p < f, egui::Button::new("Suivante")).clicked() {
                        e.page_vue = Some(p + 1);
                    }
                    let mut a = e.annulees.contains(&p);
                    if ui.checkbox(&mut a, "Folio annulé").changed() {
                        if a { e.annulees.insert(p); } else { e.annulees.remove(&p); }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Fermer").clicked() {
                            e.page_vue = None;
                        }
                    });
                });
                voir_page(ui, &mut o.grandes, p - 1);
            });
            if r.should_close() {
                e.page_vue = None;
            }
        }
    }

    // ---- Page de garde --------------------------------------------------

    /// Relit les listes de modèles, puis charge le dernier utilisé.
    pub fn relire_modeles(&mut self) {
        let g = &mut self.foliotage.garde;
        g.pdfs = lister(&self.dossiers.modeles_pdf(), "pdf");
        g.integres = lister(&self.dossiers.scripts(), "txt");
        g.personnels = lister(&self.dossiers.scripts_utilisateur(), "txt");
        if g.choix.as_ref().is_some_and(|c| c.exists()) {
            return;
        }
        let (liste, dernier): (Vec<_>, _) = match g.source {
            Source::Aucune => return,
            Source::Pdf => (g.pdfs.clone(), self.cfg.garde_pdf.clone()),
            Source::Script => (g.personnels.iter().chain(&g.integres).cloned().collect(), self.cfg.garde_script.clone()),
        };
        // La version Qt notait le chemin complet ou le nom, avec ou sans extension.
        let cle = |t: &str| t.rsplit(['/', '\\']).next().unwrap_or(t).trim_end_matches(".txt").trim_end_matches(".pdf").to_lowercase();
        let voulu = if dernier.is_empty() && g.source == Source::Pdf { "Page de garde simple" } else { &dernier };
        match liste.iter().find(|p| cle(&nom(p)) == cle(voulu)).cloned() {
            Some(p) => self.charger_garde(&p),
            None => self.vider_garde(),
        }
    }

    pub fn adapter_garde_au_mode(&mut self) {
        if !self.cfg.avance && self.foliotage.garde.source == Source::Script {
            self.changer_source(if self.cfg.garde_pdf.is_empty() { Source::Aucune } else { Source::Pdf });
        }
    }

    fn vider_garde(&mut self) {
        let g = &mut self.foliotage.garde;
        (g.choix, g.contenu, g.erreur, g.enregistree) = (None, None, None, None);
        g.questions.clear();
        g.reponses.clear();
        g.apercu.oublier();
        g.version += 1;
    }

    fn changer_source(&mut self, s: Source) {
        self.vider_garde();
        self.foliotage.garde.source = s;
        self.relire_modeles();
    }

    pub fn charger_garde(&mut self, p: &Path) {
        self.vider_garde();
        let est_pdf = self.foliotage.garde.source == Source::Pdf;
        let r = if est_pdf { Modele::charger(p).map(|m| Contenu::Pdf(Arc::new(m))) } else { Script::charger(p).map(|s| Contenu::Script(Arc::new(s))) };
        let g = &mut self.foliotage.garde;
        g.choix = Some(p.to_path_buf());
        match r {
            Ok(c) => {
                g.questions = c.questions();
                g.reponses = g.questions.iter().map(|q| q.defaut.clone()).collect();
                g.contenu = Some(c);
                *if est_pdf { &mut self.cfg.garde_pdf } else { &mut self.cfg.garde_script } = nom(p);
            }
            Err(e) => g.erreur = Some(format!("{e:#}")),
        }
    }

    /// Recharge la page de garde choisie si l'éditeur vient de la modifier.
    pub fn garde_modifiee(&mut self, p: &Path) {
        if self.foliotage.garde.source == Source::Script && self.foliotage.garde.choix.as_deref() == Some(p) {
            self.charger_garde(p);
        }
    }

    fn contexte_garde(&self) -> Contexte {
        let t = self.tranches_choisies().into_iter().next().unwrap_or_else(|| self.tranche(1));
        self.reglages_foliotage().contexte(&t, self.foliotage.ouvert.as_ref().map_or(1, |o| o.nb))
    }

    fn etape_garde(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let mut s = self.foliotage.garde.source;
            ui.radio_value(&mut s, Source::Aucune, "Sans page de garde");
            ui.radio_value(&mut s, Source::Pdf, if self.cfg.avance { "PDF modèle" } else { "Avec une page de garde" });
            if self.cfg.avance {
                ui.radio_value(&mut s, Source::Script, "Page de garde scriptée");
            }
            if s != self.foliotage.garde.source {
                self.changer_source(s);
            }
        });
        ui.add_space(4.0);
        if self.foliotage.garde.source == Source::Aucune {
            theme::carte(ui, |ui| {
                ui.set_min_size(ui.available_size());
                theme::aide(ui, "Le document folioté commencera directement par la procédure.");
            });
            return;
        }
        theme::deux_colonnes(ui, |g, d| {
            theme::carte(g, |ui| {
                ui.set_min_size(ui.available_size());
                self.choix_modele(ui);
                self.barre_catalogue(ui);
                ui.separator();
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.poser_questions(ui));
            });
            theme::carte(d, |ui| {
                ui.set_min_size(ui.available_size());
                let (c, images, garder) = (self.contexte_garde(), self.images_modeles(), self.cfg.champs_modifiables);
                let g = &mut self.foliotage.garde;
                if let Some(contenu) = g.contenu.clone() {
                    let rep = g.reponses.clone();
                    g.apercu.demander(ui.ctx(), format!("{}{rep:?}{c:?}{garder}", g.version), 100.0, 6, || Box::new(move || pdf::octets(&mut contenu.seule(&c, &rep, &images, garder)?)));
                    g.apercu.montrer(ui, Sense::hover());
                }
            });
        });
    }

    fn choix_modele(&mut self, ui: &mut Ui) {
        let g = &self.foliotage.garde;
        let est_pdf = g.source == Source::Pdf;
        let perso = g.choix.as_ref().is_some_and(|c| c.starts_with(self.dossiers.scripts_utilisateur()));
        let mut choisi = None;
        ui.horizontal(|ui| {
            ui.label("Modèle");
            let texte = g.choix.as_ref().map_or("Choisir...".into(), |c| tige(c));
            egui::ComboBox::from_id_salt("modele").width(ui.available_width() - 12.0).height(420.0).selected_text(texte).show_ui(ui, |ui| {
                let mut groupe = |ui: &mut Ui, t: &str, l: &[PathBuf]| {
                    if !t.is_empty() && !l.is_empty() {
                        ui.label(RichText::new(t).small().color(theme::GRIS));
                    }
                    for p in l {
                        if ui.selectable_label(g.choix.as_ref() == Some(p), tige(p)).clicked() {
                            choisi = Some(p.clone());
                        }
                    }
                };
                if est_pdf {
                    groupe(ui, "", &g.pdfs);
                } else {
                    groupe(ui, "Modèles personnels", &g.personnels);
                    groupe(ui, "Dossier PDG_modele", &g.integres);
                }
            });
        });
        if let Some(p) = choisi {
            self.charger_garde(&p);
        }
        ui.horizontal_wrapped(|ui| {
            if est_pdf {
                if ui.button("Ajouter un PDF...").on_hover_text("Copie un PDF dans vos modèles").clicked() {
                    self.importer_modele_pdf(ui.ctx());
                }
                if ui.button("Dossier des modèles").clicked() {
                    ouvrir(&self.dossiers.modeles_pdf());
                }
            } else {
                let a = self.foliotage.garde.contenu.is_some();
                if ui.add_enabled(a, egui::Button::new("Modifier le script")).clicked() {
                    if let Some(p) = self.foliotage.garde.choix.clone() {
                        self.ouvrir_script(ui.ctx(), &p);
                    }
                }
                if ui.add_enabled(a, egui::Button::new("Garder mes réponses...")).on_hover_text("Enregistre un modèle personnel dont les réponses sont préremplies").clicked() {
                    self.garder_reponses();
                }
                if perso && ui.button("Supprimer").clicked() {
                    self.supprimer_modele();
                }
            }
            if ui.button("Actualiser").on_hover_text("Relit les modèles après une modification").clicked() {
                let g = &mut self.foliotage.garde;
                let (rep, questions) = (g.reponses.clone(), g.questions.clone());
                if let Some(p) = g.choix.clone().filter(|p| p.exists()) {
                    self.charger_garde(&p);
                    // Garde les réponses aux questions inchangées.
                    let g = &mut self.foliotage.garde;
                    for (i, q) in g.questions.iter().enumerate() {
                        if let Some(j) = questions.iter().position(|x| x == q) {
                            g.reponses[i] = rep[j].clone();
                        }
                    }
                }
                self.relire_modeles();
            }
        });
    }

    fn importer_modele_pdf(&mut self, ctx: &Context) {
        let Some(p) = self.choisir_fichier("ModelePdf", "PDF à utiliser comme page de garde", ("Document PDF", &["pdf"])) else { return };
        let cible = self.dossiers.modeles_pdf().join(nom(&p));
        if p == cible {
            return self.charger_garde(&cible);
        }
        self.confirmer_ecrasement(ctx, &[cible.clone()], move |app, _| match std::fs::copy(&p, &cible) {
            Ok(_) => {
                app.charger_garde(&cible);
                app.relire_modeles();
            }
            Err(e) => app.erreur("Copie du modèle", &e.into()),
        });
    }

    fn garder_reponses(&mut self) {
        let g = &self.foliotage.garde;
        let (Some(Contenu::Script(s)), Some(c)) = (&g.contenu, &g.choix) else { return };
        let s = s.avec_reponses(&g.reponses);
        let nom = nom(c);
        let Some(p) = rfd::FileDialog::new().set_title("Nouveau modèle personnel").set_directory(self.dossiers.scripts_utilisateur()).set_file_name(nom).add_filter("Script de page de garde", &["txt"]).save_file() else { return };
        match s.enregistrer(&p) {
            Ok(()) => {
                self.charger_garde(&p);
                self.relire_modeles();
            }
            Err(e) => self.erreur("Enregistrement du modèle", &e),
        }
    }

    fn supprimer_modele(&mut self) {
        let Some(p) = self.foliotage.garde.choix.clone() else { return };
        self.confirmer("Supprimer le modèle ?", format!("Le modèle « {} » sera supprimé définitivement.", tige(&p)), "Supprimer", move |app, _| {
            if let Err(e) = std::fs::remove_file(&p) {
                app.erreur("Suppression du modèle", &e.into());
            }
            app.vider_garde();
            app.cfg.garde_script.clear();
            app.relire_modeles();
        });
    }

    fn poser_questions(&mut self, ui: &mut Ui) {
        let g = &mut self.foliotage.garde;
        if let Some(e) = &g.erreur {
            ui.colored_label(theme::ROUGE, format!("Modèle inutilisable : {e}"));
            return;
        }
        let Some(c) = &g.contenu else {
            let vide = if g.source == Source::Pdf { g.pdfs.is_empty() } else { g.personnels.is_empty() && g.integres.is_empty() };
            theme::aide(ui, match (vide, g.source) {
                (false, _) => "Choisissez un modèle dans la liste.",
                (true, Source::Pdf) => "Aucun modèle pour l'instant. Ajoutez un PDF avec le bouton ci-dessus.",
                (true, _) => "Aucun script pour l'instant. Créez-en un dans l'éditeur, ou copiez vos fichiers .txt dans le dossier PDG_utilisateur puis cliquez sur Actualiser.",
            });
            return;
        };
        for a in c.avertissements() {
            ui.colored_label(theme::ORANGE, a);
        }
        if let Contenu::Pdf(m) = c {
            if !m.automatiques.is_empty() {
                let l: Vec<&str> = m.automatiques.iter().map(|i| crate::modele::BALISES[*i].1).collect();
                theme::aide(ui, &format!("Rempli automatiquement : {}.", l.join(", ")));
            }
            if m.a_des_champs() {
                ui.checkbox(&mut self.cfg.champs_modifiables, "Garder les champs modifiables").on_hover_text("Les champs du formulaire restent modifiables dans le document folioté. Sinon, leur contenu est figé.");
            }
        }
        if g.questions.is_empty() {
            theme::aide(ui, "Ce modèle ne pose aucune question.");
        }
        for (i, (q, r)) in g.questions.iter().zip(&mut g.reponses).enumerate() {
            ui.push_id(i, |ui| question(ui, q, r));
        }
    }

    // ---- Génération -----------------------------------------------------

    fn etape_generer(&mut self, ui: &mut Ui, manques: &[(usize, String)]) {
        let tranches = self.tranches_choisies();
        let defaut = nom_valide(&format!("REE_{}[{}]", self.cfg.reference, self.cfg.indice));
        let mut lancer = None;
        theme::deux_colonnes(ui, |g, d| {
            theme::carte(g, |ui| {
                ui.set_min_size(ui.available_size());
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    theme::titre(ui, "Documents à produire");
                    let e = &mut self.foliotage;
                    let mut n = e.nom_sortie.clone().unwrap_or_else(|| defaut.clone());
                    if champ(ui, "Nom de base", &mut n, 340.0).changed() {
                        e.nom_sortie = Some(n.clone());
                    }
                    let mut changer = false;
                    ui.horizontal(|ui| {
                        changer = ui.button("Dossier...").clicked();
                        ui.add(egui::Label::new(e.dossier.as_ref().map_or("aucun".into(), |d| d.display().to_string())).truncate());
                    });
                    ui.add_space(4.0);
                    for t in &tranches {
                        ui.horizontal(|ui| {
                            pastille(ui, t.couleur);
                            ui.label(nom(&nom_tranche(Path::new(&format!("{}.pdf", nom_valide(&n))), t.numero)));
                        });
                    }
                    ui.add_space(8.0);
                    for (etape, m) in manques {
                        ui.horizontal(|ui| {
                            ui.colored_label(theme::ROUGE, m);
                            if ui.link("Corriger").clicked() {
                                e.etape = *etape;
                            }
                        });
                    }
                    ui.add_space(6.0);
                    let pret = manques.is_empty() && e.dossier.is_some() && !nom_valide(&n).is_empty();
                    ui.horizontal(|ui| {
                        if theme::principal(ui, "Générer les documents", pret).clicked() {
                            lancer = Some(false);
                        }
                        if self.cfg.avance && e.garde.source != Source::Aucune && ui.add_enabled(pret, egui::Button::new("Page de garde seule")).clicked() {
                            lancer = Some(true);
                        }
                    });
                    ui.checkbox(&mut self.cfg.ouvrir_apres, "Ouvrir les documents à la fin");
                    if changer {
                        if let Some(p) = self.choisir_dossier("Sortie", "Dossier des documents foliotés") {
                            self.foliotage.dossier = Some(p);
                        }
                    }
                });
            });
            theme::carte(d, |ui| {
                ui.set_min_size(ui.available_size());
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    if self.foliotage.resultat.is_empty() {
                        self.recapitulatif(ui);
                    } else {
                        ui.label(theme::gras("Documents produits", 16.0).color(theme::VERT));
                        for p in &self.foliotage.resultat {
                            ui.horizontal(|ui| {
                                if ui.button("Ouvrir").clicked() {
                                    ouvrir(p);
                                }
                                ui.add(egui::Label::new(nom(p)).truncate());
                            });
                        }
                        if ui.button("Ouvrir le dossier").clicked() {
                            if let Some(d) = self.foliotage.resultat[0].parent() {
                                ouvrir(d);
                            }
                        }
                    }
                });
            });
        });
        if let Some(seule) = lancer {
            self.preparer_generation(ui.ctx(), &nom_valide(self.foliotage.nom_sortie.as_ref().unwrap_or(&defaut)), tranches, seule);
        }
    }

    fn recapitulatif(&self, ui: &mut Ui) {
        let e = &self.foliotage;
        let f = self.reglages_foliotage();
        let nb = e.ouvert.as_ref().map_or(0, |o| o.nb);
        let (d, fin) = f.etendue.unwrap_or((1, nb));
        let dernier = f.premier_folio + (fin.max(d) - d) as i64;
        theme::titre(ui, "Récapitulatif");
        egui::Grid::new("recap").num_columns(2).spacing([18.0, 7.0]).show(ui, |ui| {
            let mut l = |a: &str, b: String| {
                ui.label(RichText::new(a).color(theme::GRIS));
                ui.add(egui::Label::new(b).wrap());
                ui.end_row();
            };
            l("Procédure", e.ouvert.as_ref().map_or("aucune".into(), |o| nom(&o.chemin)));
            l("Site", if f.bigramme.is_empty() { f.site.clone() } else { format!("{} ({})", f.site, f.bigramme) });
            l("Référence", format!("{} indice {}", f.reference, f.indice));
            l("Pages foliotées", format!("{d} à {fin}, folios {} à {dernier}", f.premier_folio));
            l("Folios annulés", match e.annulees.range(d..=fin.max(d)).count() { 0 => "aucun".into(), n => format!("{n}") });
            l("Page de garde", if e.garde.source == Source::Aucune { "sans".into() } else { e.garde.choix.as_ref().map_or("à choisir".into(), |c| tige(c)) });
        });
    }

    fn preparer_generation(&mut self, ctx: &Context, base: &str, tranches: Vec<Tranche>, seule: bool) {
        let Some(dossier) = self.foliotage.dossier.clone() else { return };
        let Some(o) = &self.foliotage.ouvert else { return };
        let (doc, source, nb) = (o.doc.clone(), o.chemin.clone(), o.nb);
        let sortie = dossier.join(format!("{}{base}.pdf", if seule { "PDG_" } else { "" }));
        let cibles: Vec<PathBuf> = tranches.iter().map(|t| nom_tranche(&sortie, t.numero)).collect();
        if cibles.contains(&source) {
            return self.erreur("Génération", &anyhow::anyhow!("le document produit remplacerait la procédure d'origine ; changez le nom ou le dossier"));
        }
        let f = self.reglages_foliotage();
        let garde = if self.foliotage.garde.source == Source::Aucune { None } else { self.foliotage.garde.contenu.clone() };
        let (rep, images, garder) = (self.foliotage.garde.reponses.clone(), self.images_modeles(), self.cfg.champs_modifiables);
        let par_tranche = if seule { 1 } else { f.etendue.map_or(nb, |(d, f)| f + 1 - d) + 1 };
        let debut = f.etendue.map_or(1, |e| e.0);
        let c2 = cibles.clone();
        self.confirmer_ecrasement(ctx, &cibles, move |app, ctx| {
            app.lancer(
                ctx,
                "Génération des documents",
                par_tranche * tranches.len(),
                move |suivi| {
                    for (i, (t, cible)) in tranches.iter().zip(&c2).enumerate() {
                        let g = garde.as_ref().map(|g| |d: &mut Document, c: &Contexte| g.dessiner(d, c, &rep, &images, garder));
                        let mut d = match (&garde, seule) {
                            (Some(g), true) => g.seule(&f.contexte(t, nb), &rep, &images, garder)?,
                            _ => f.appliquer(&doc, t, g.as_ref().map(|g| g as &crate::tampon::PageDeGarde), &|p| suivi.avancer(i * par_tranche + p - debut))?,
                        };
                        pdf::enregistrer(&mut d, cible)?;
                        suivi.avancer((i + 1) * par_tranche);
                    }
                    Ok(c2)
                },
                |app, _, faits| {
                    if app.cfg.ouvrir_apres {
                        faits.iter().take(10).for_each(|p| ouvrir(p));
                    }
                    app.foliotage.resultat = faits;
                },
            );
        });
    }
}

/// Repère de la couleur d'une tranche.
fn pastille(ui: &mut Ui, c: crate::canvas::Couleur) {
    let (z, _) = ui.allocate_exact_size(egui::vec2(5.0, 20.0), Sense::hover());
    ui.painter().rect_filled(z, 2, theme::couleur(c));
}

fn voir_page(ui: &mut Ui, v: &mut Vignettes, i: usize) {
    let ctx = ui.ctx().clone();
    match v.page(&ctx, i).cloned() {
        Some(t) => {
            apercu::image(ui, &t, Sense::hover());
        }
        None if v.en_panne => {
            ui.colored_label(theme::ORANGE, "Cette page ne peut pas être affichée.");
        }
        None => {
            ui.spinner();
        }
    }
}

/// Champ de réponse à une question de page de garde.
fn question(ui: &mut Ui, q: &Question, r: &mut String) {
    let manque = q.manque(r);
    let libelle = q.libelle.trim();
    let rep = match &q.genre {
        Genre::Case => {
            let mut b = r.trim().eq_ignore_ascii_case("oui");
            let x = ui.checkbox(&mut b, libelle);
            *r = if b { "oui" } else { "non" }.into();
            x
        }
        genre => {
            ui.add_space(2.0);
            let t = RichText::new(format!("{libelle}{}", if q.obligatoire { " *" } else { "" }));
            ui.label(if manque { t.color(theme::ROUGE) } else { t.color(theme::GRIS) });
            let large = ui.available_width() - 14.0;
            let x = match genre {
                Genre::Multiligne => ui.add(egui::TextEdit::multiline(r).desired_rows(2).desired_width(large)),
                Genre::Choix(l) => {
                    egui::ComboBox::from_id_salt("choix").width(large).selected_text(r.as_str()).show_ui(ui, |ui| {
                        for c in l {
                            ui.selectable_value(r, c.clone(), c);
                        }
                    })
                    .response
                }
                _ => ui.add(theme::saisie(r).desired_width(large)),
            };
            if x.changed() {
                q.contraindre(r);
            }
            x
        }
    };
    if !q.aide.trim().is_empty() {
        rep.on_hover_text(q.aide.trim());
    }
}
