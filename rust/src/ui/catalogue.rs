//! Catalogue des saisies de page de garde : enregistrement et reprise.

use super::foliotage::Source;
use super::{nom, ouvrir, theme, App, Message};
use crate::catalogue::{self, Fiche};
use crate::config::lister;
use eframe::egui::{self, Align, Context, Layout, RichText, Ui};
use std::path::{Path, PathBuf};

/// Fenêtre du catalogue.
pub struct Vue {
    fiches: Vec<(PathBuf, Fiche)>,
    illisibles: usize,
    recherche: String,
    reprendre_infos: bool,
    reprendre_modele: bool,
}

enum Geste {
    Fermer,
    Reprendre(Fiche),
    Supprimer(PathBuf, String),
}

impl App {
    /// Saisie en cours, si elle peut porter un nom complet.
    fn fiche_en_cours(&self) -> Option<Fiche> {
        let (c, g) = (&self.cfg, &self.foliotage.garde);
        if g.contenu.is_none() || [&c.site, &c.reference, &c.indice].iter().any(|t| t.trim().is_empty()) {
            return None;
        }
        Some(Fiche {
            site: c.site.trim().into(),
            bigramme: c.bigramme.trim().into(),
            reference: c.reference.trim().into(),
            indice: c.indice.trim().into(),
            script: g.source == Source::Script,
            modele: g.choix.as_ref().map(|p| nom(p)).unwrap_or_default(),
            date: String::new(),
            reponses: g.questions.iter().zip(&g.reponses).map(|(q, r)| (q.libelle.trim().to_string(), r.clone())).collect(),
        })
    }

    pub(super) fn barre_catalogue(&mut self, ui: &mut Ui) {
        let fiche = self.fiche_en_cours();
        let sans_modele = self.foliotage.garde.contenu.is_none();
        ui.horizontal_wrapped(|ui| {
            let b = ui.add_enabled(fiche.is_some(), egui::Button::new("Enregistrer la saisie"));
            let b = b.on_disabled_hover_text(if sans_modele { "Choisissez d'abord un modèle." } else { "Renseignez d'abord le nom du site, la référence et l'indice à l'étape « Informations »." });
            let b = match &fiche {
                Some(f) => b.on_hover_text(format!("Garde ces réponses dans le catalogue sous le nom « {} »", f.nom())),
                None => b,
            };
            if ui.button("Catalogue...").on_hover_text("Reprendre une saisie enregistrée").clicked() {
                let (fiches, illisibles) = catalogue::lister(&self.dossiers.catalogue());
                self.foliotage.catalogue = Some(Vue { fiches, illisibles, recherche: String::new(), reprendre_infos: false, reprendre_modele: true });
            }
            if let Some(f) = fiche {
                if self.foliotage.garde.enregistree.as_ref().is_some_and(|(n, r)| *n == f.nom() && *r == self.foliotage.garde.reponses) {
                    ui.label(RichText::new("Saisie enregistrée").color(theme::VERT));
                }
                if b.clicked() {
                    self.enregistrer_saisie(f);
                }
            }
        });
    }

    fn enregistrer_saisie(&mut self, f: Fiche) {
        let Some(ancienne) = catalogue::homonyme(&self.dossiers.catalogue(), &f.nom()) else {
            return self.ecrire_fiche(f, None);
        };
        let copie = f.clone();
        self.messages.push(Message {
            titre: "Saisie déjà enregistrée".into(),
            texte: format!("Le catalogue contient déjà « {} ». Vous pouvez la remplacer, ou garder les deux : la date les distingue.", f.nom()),
            erreur: false,
            boutons: vec![
                ("Remplacer".into(), Box::new(move |app, _| app.ecrire_fiche(f, Some(&ancienne)))),
                ("Garder les deux".into(), Box::new(move |app, _| app.ecrire_fiche(copie, None))),
                ("Annuler".into(), Box::new(|_, _| {})),
            ],
        });
    }

    fn ecrire_fiche(&mut self, mut f: Fiche, remplacer: Option<&Path>) {
        f.dater();
        match catalogue::enregistrer(&self.dossiers.catalogue(), &f, remplacer) {
            Ok(_) => self.foliotage.garde.enregistree = Some((f.nom(), f.reponses.into_iter().map(|r| r.1).collect())),
            Err(e) => self.erreur("Saisie non enregistrée", &e),
        }
    }

    pub(super) fn fenetre_catalogue(&mut self, ctx: &Context) {
        // Une seule fenêtre à la fois : un message ne peut pas passer derrière le catalogue.
        if !self.messages.is_empty() {
            return;
        }
        let Some(mut v) = self.foliotage.catalogue.take() else { return };
        let mut geste = None;
        let r = egui::Modal::new("catalogue".into()).show(ctx, |ui| {
            let s = ctx.content_rect().size();
            ui.set_width((s.x * 0.8).min(760.0));
            ui.horizontal(|ui| {
                ui.label(theme::gras("Catalogue des saisies", 18.0).color(theme::BLEU));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Fermer").clicked() {
                        geste = Some(Geste::Fermer);
                    }
                    if ui.add_enabled(self.dossiers.catalogue().is_dir(), egui::Button::new("Ouvrir le dossier")).clicked() {
                        ouvrir(&self.dossiers.catalogue());
                    }
                });
            });
            ui.add(theme::saisie(&mut v.recherche).hint_text("Rechercher un site, une référence, un modèle, une réponse...").desired_width(f32::INFINITY));
            ui.checkbox(&mut v.reprendre_modele, "Reprendre aussi le modèle de page de garde").on_hover_text("Sinon, les réponses sont reportées dans le modèle choisi en ce moment.");
            ui.checkbox(&mut v.reprendre_infos, "Reprendre aussi le site, le bigramme, la référence et l'indice").on_hover_text("Sinon, l'étape « Informations » ne change pas.");
            if v.illisibles > 0 {
                ui.colored_label(theme::ORANGE, format!("{} fichier(s) du dossier Catalogue ne sont pas lisibles.", v.illisibles));
            }
            ui.separator();
            let hauteur = (s.y * 0.5).max(200.0);
            egui::ScrollArea::vertical().auto_shrink(false).max_height(hauteur).show(ui, |ui| {
                let mut vide = true;
                for (i, (p, f)) in v.fiches.iter().enumerate().filter(|(_, (_, f))| f.contient(&v.recherche)) {
                    vide = false;
                    ui.push_id(i, |ui| {
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button("Supprimer").clicked() {
                                    geste = Some(Geste::Supprimer(p.clone(), f.nom()));
                                }
                                if ui.button("Reprendre").clicked() {
                                    geste = Some(Geste::Reprendre(f.clone()));
                                }
                                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.add(egui::Label::new(RichText::new(f.nom()).strong()).truncate());
                                    ui.add(egui::Label::new(RichText::new(format!("{}, modèle « {} »", f.date_lisible(), super::tige(Path::new(&f.modele)))).size(12.5).color(theme::GRIS)).truncate());
                                });
                            });
                        });
                        ui.separator();
                    });
                }
                if vide {
                    theme::aide(ui, if v.fiches.is_empty() { "Aucune saisie pour l'instant. Remplissez la page de garde puis cliquez sur « Enregistrer la saisie »." } else { "Aucune saisie ne correspond à cette recherche." });
                }
            });
        });
        if r.should_close() {
            geste = geste.or(Some(Geste::Fermer));
        }
        let (infos, modele) = (v.reprendre_infos, v.reprendre_modele);
        if !matches!(geste, Some(Geste::Fermer)) {
            self.foliotage.catalogue = Some(v);
        }
        match geste {
            Some(Geste::Reprendre(f)) => {
                // Une saisie en cours, ni enregistrée ni reprise, ne disparaît pas sans accord.
                let g = &self.foliotage.garde;
                let connue = g.reponses.iter().zip(&g.questions).all(|(r, q)| *r == q.defaut || q.defaut.is_empty() && r == "non");
                if connue || g.enregistree.as_ref().is_some_and(|e| e.1 == g.reponses) {
                    self.reprendre_fiche(&f, infos, modele);
                } else {
                    self.confirmer("Remplacer la saisie en cours ?", "Les réponses actuelles de la page de garde ne sont pas enregistrées dans le catalogue.", "Remplacer", move |app, _| app.reprendre_fiche(&f, infos, modele));
                }
            }
            Some(Geste::Supprimer(p, n)) => self.confirmer("Supprimer la saisie ?", format!("« {n} » sera supprimée définitivement du catalogue."), "Supprimer", move |app, _| {
                if let Err(e) = std::fs::remove_file(&p) {
                    app.erreur("Suppression de la saisie", &e.into());
                }
                if let Some(v) = &mut app.foliotage.catalogue {
                    (v.fiches, v.illisibles) = catalogue::lister(&app.dossiers.catalogue());
                }
                app.foliotage.garde.enregistree = None;
            }),
            _ => {}
        }
    }

    /// Fichier du modèle d'une fiche, s'il existe encore et sert dans ce mode.
    fn modele_de(&self, f: &Fiche) -> Option<PathBuf> {
        let d = &self.dossiers;
        let l = match (f.script, self.cfg.avance) {
            (false, _) => lister(&d.modeles_pdf(), "pdf"),
            (true, true) => [lister(&d.scripts_utilisateur(), "txt"), lister(&d.scripts(), "txt")].concat(),
            (true, false) => return None,
        };
        l.into_iter().find(|p| nom(p).to_lowercase() == f.modele.to_lowercase())
    }

    fn reprendre_fiche(&mut self, f: &Fiche, infos: bool, modele: bool) {
        let mut notes = Vec::new();
        if modele {
            match self.modele_de(f) {
                Some(p) => {
                    self.foliotage.garde.source = if f.script { Source::Script } else { Source::Pdf };
                    self.charger_garde(&p);
                }
                None => notes.push(if f.script && !self.cfg.avance {
                    format!("Le modèle « {} » est un script, réservé au mode avancé. Le modèle choisi a été gardé.", f.modele)
                } else {
                    format!("Le modèle « {} » n'existe plus dans vos dossiers. Le modèle choisi a été gardé.", f.modele)
                }),
            }
        }
        if self.foliotage.garde.contenu.is_none() {
            let raison = match &self.foliotage.garde.erreur {
                Some(e) => format!("Le modèle « {} » est inutilisable : {e}", f.modele),
                None => format!("Le modèle « {} » n'est pas disponible et aucun autre n'est choisi. Choisissez un modèle, puis recommencez.", f.modele),
            };
            self.foliotage.catalogue = None;
            return self.informer("Saisie non reprise", raison);
        }
        if infos {
            let c = &mut self.cfg;
            (c.site, c.reference, c.indice) = (f.site.clone(), f.reference.clone(), f.indice.clone());
            if !f.bigramme.is_empty() {
                c.bigramme = f.bigramme.clone();
            }
            self.foliotage.nom_sortie = None;
        }
        let g = &mut self.foliotage.garde;
        let r = f.reprendre(&g.questions);
        if !r.perdues.is_empty() {
            let l: Vec<String> = r.perdues.iter().map(|(q, v)| format!("- {q} : {v}")).collect();
            notes.push(format!("Ces réponses n'ont pas été reprises en entier, car la question a disparu du modèle ou n'accepte plus cette réponse :\n{}", l.join("\n")));
        }
        if !r.nouvelles.is_empty() {
            notes.push(format!("Ces questions n'étaient pas dans la saisie enregistrée :\n- {}", r.nouvelles.join("\n- ")));
        }
        g.reponses = r.reponses;
        // Une reprise incomplète compte comme une saisie nouvelle.
        g.enregistree = notes.is_empty().then(|| (f.nom(), g.reponses.clone()));
        self.foliotage.catalogue = None;
        if !notes.is_empty() {
            self.informer("Saisie reprise en partie", notes.join("\n\n"));
        }
    }
}
