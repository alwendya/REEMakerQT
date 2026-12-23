//! Outils PDF : fusion, découpage, allègement, conversion en images, réparation.

use super::{nom, ouvrir, theme, tige, App};
use crate::outils::{self, est_image, Decoupe, EntreeFusion, Format, OptionsFusion};
use crate::ouverture;
use eframe::egui::{self, Context, Ui};
use pdf_images::{Control, EstimateMode, OptimizeSettings, Progress};
use pdftk_core::file_size;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq)]
enum Outil {
    Fusion,
    Decoupe,
    Allegement,
    Images,
    Reparation,
}

#[derive(Clone, Copy, PartialEq)]
enum Coupe {
    Extrait,
    ParPage,
    Tous,
    Apres,
    Groupes,
}

pub struct Etat {
    outil: Outil,
    entrees: Vec<EntreeFusion>,
    options: OptionsFusion,
    /// Document des autres outils, son nombre de pages et ses dégâts éventuels.
    source: Option<(PathBuf, usize, Option<String>)>,
    pages: String,
    coupe: Coupe,
    toutes_les: u32,
    apres: String,
    groupes: String,
    allegement: OptimizeSettings,
    dpi: u32,
    format: Format,
}

impl Default for Etat {
    fn default() -> Self {
        Etat {
            outil: Outil::Fusion,
            entrees: Vec::new(),
            options: OptionsFusion { adapter_a4: true, alleger: false },
            source: None,
            pages: String::new(),
            coupe: Coupe::Extrait,
            toutes_les: 10,
            apres: String::new(),
            groupes: String::new(),
            allegement: OptimizeSettings::balanced(),
            dpi: 300,
            format: Format::Jpeg,
        }
    }
}

impl App {
    pub fn ajouter_outils_pdf(&mut self, ctx: &Context, f: &[PathBuf]) {
        let pdf_ = |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
        if self.outils_pdf.outil == Outil::Fusion {
            self.outils_pdf.entrees.extend(f.iter().filter(|p| pdf_(p) || est_image(p)).map(|p| EntreeFusion { chemin: p.clone(), pages: String::new() }));
        } else if let Some(p) = f.iter().find(|p| pdf_(p)).cloned() {
            self.lancer(
                ctx,
                "Lecture du document",
                0,
                // Un document à réparer peut être illisible : ce n'est pas une erreur ici.
                move |_| {
                    let o = ouverture::ouvrir(std::fs::read(&p)?, true);
                    Ok((o.map(|o| (o.doc.get_pages().len(), o.remarque)).map_err(|e| format!("{e:#}")), p))
                },
                |app, _, (o, p)| {
                    let (n, remarque) = o.unwrap_or_else(|e| {
                        if app.outils_pdf.outil != Outil::Reparation {
                            app.informer("Document illisible", format!("{} ne peut pas être ouvert : {e}.", nom(&p)));
                        }
                        (0, None)
                    });
                    app.outils_pdf.source = Some((p, n, remarque));
                    app.outils_pdf.pages.clear();
                },
            );
        }
    }

    pub fn page_outils_pdf(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            for (o, t) in [(Outil::Fusion, "Fusionner"), (Outil::Decoupe, "Découper"), (Outil::Allegement, "Alléger"), (Outil::Images, "Convertir en images"), (Outil::Reparation, "Réparer")] {
                ui.selectable_value(&mut self.outils_pdf.outil, o, egui::RichText::new(t).size(15.5));
            }
        });
        ui.add_space(4.0);
        theme::carte(ui, |ui| {
            ui.set_min_size(ui.available_size());
            if self.outils_pdf.outil == Outil::Fusion {
                self.fusion(ui);
            } else {
                self.un_document(ui);
            }
        });
    }

    fn fusion(&mut self, ui: &mut Ui) {
        let e = &mut self.outils_pdf;
        let (mut ajouter, mut lancer) = (false, false);
        ui.horizontal(|ui| {
            ajouter = ui.button("Ajouter des fichiers...").clicked();
            if ui.add_enabled(!e.entrees.is_empty(), egui::Button::new("Vider la liste")).clicked() {
                e.entrees.clear();
            }
            if ui.add_enabled(e.entrees.len() > 1, egui::Button::new("Trier par nom")).clicked() {
                e.entrees.sort_by_key(|x| nom(&x.chemin).to_lowercase());
            }
        });
        theme::aide(ui, "PDF et images, dans l'ordre de la liste. Pages : laissez vide pour toutes, ou saisissez par exemple 1-3, 7 ou 8-fin. Les liens, signets et formulaires sont conservés.");
        egui::TopBottomPanel::bottom("bas_fusion").show_separator_line(false).frame(egui::Frame::new()).show_inside(ui, |ui| {
            ui.checkbox(&mut e.options.adapter_a4, "Adapter les images au format A4");
            ui.checkbox(&mut e.options.alleger, "Alléger le document obtenu (images à 150 ppp au plus, JPEG 75 %)");
            lancer = theme::principal(ui, "Fusionner...", !e.entrees.is_empty()).clicked();
        });
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let nb = e.entrees.len();
            let (mut retirer, mut echanger) = (None, None);
            egui::Grid::new("fusion").num_columns(5).striped(true).spacing([10.0, 6.0]).show(ui, |ui| {
                for (i, x) in e.entrees.iter_mut().enumerate() {
                    if ui.add_enabled(i > 0, egui::Button::new("Monter")).clicked() {
                        echanger = Some(i - 1);
                    }
                    if ui.add_enabled(i + 1 < nb, egui::Button::new("Descendre")).clicked() {
                        echanger = Some(i);
                    }
                    if ui.button("Retirer").clicked() {
                        retirer = Some(i);
                    }
                    ui.add_enabled_ui(!est_image(&x.chemin), |ui| ui.add_sized([110.0, 27.0], theme::saisie(&mut x.pages).hint_text("toutes")));
                    ui.label(nom(&x.chemin)).on_hover_text(x.chemin.display().to_string());
                    ui.end_row();
                }
            });
            if let Some(i) = echanger {
                e.entrees.swap(i, i + 1);
            }
            if let Some(i) = retirer {
                e.entrees.remove(i);
            }
        });
        if ajouter {
            let f = self.choisir_fichiers("Fusion", "Fichiers à fusionner", ("PDF et images", &["pdf", "jpg", "jpeg", "png", "bmp", "gif", "tif", "tiff", "webp"]));
            self.ajouter_outils_pdf(ui.ctx(), &f);
        }
        if lancer {
            if let Some(p) = self.enregistrer_sous("FusionSortie", "Document fusionné", "Fusion.pdf", ("Document PDF", "pdf")) {
                let (l, o, p2) = (self.outils_pdf.entrees.clone(), self.outils_pdf.options.clone(), p.clone());
                self.lancer(ui.ctx(), "Fusion", l.len(), move |s| outils::fusionner(&l, &o, &p, &|i| s.avancer(i)), move |app, _, r| app.termine("Documents fusionnés", vec![p2], &r));
            }
        }
    }

    /// Message de fin avec un bouton pour ouvrir le résultat.
    fn termine(&mut self, titre: &str, f: Vec<PathBuf>, remarques: &[String]) {
        let mut texte = if f.len() == 1 { nom(&f[0]) } else { format!("{} fichiers enregistrés.", f.len()) };
        for r in remarques {
            texte += &format!("\n\n{r}");
        }
        self.informer(titre, texte);
        if let (Some(m), Some(p)) = (self.messages.last_mut(), f.into_iter().next()) {
            let d = p.parent().map(Path::to_path_buf).unwrap_or_default();
            m.boutons = vec![("Ouvrir".into(), Box::new(move |_, _| ouvrir(&p))), ("Ouvrir le dossier".into(), Box::new(move |_, _| ouvrir(&d))), ("Fermer".into(), Box::new(|_, _| {}))];
        }
    }

    fn un_document(&mut self, ui: &mut Ui) {
        let outil = self.outils_pdf.outil;
        ui.horizontal(|ui| {
            if ui.button("Choisir un PDF...").clicked() {
                if let Some(p) = self.choisir_fichier("OutilPdf", "Document PDF", ("Document PDF", &["pdf"])) {
                    self.ajouter_outils_pdf(ui.ctx(), &[p]);
                }
            }
            match &self.outils_pdf.source {
                Some((p, n, _)) => ui.label(if *n > 0 { format!("{}, {n} page(s)", nom(p)) } else { format!("{}, illisible en l'état", nom(p)) }),
                None => ui.label("Vous pouvez aussi déposer un PDF dans cette fenêtre."),
            };
        });
        if let Some((_, _, Some(r))) = &self.outils_pdf.source {
            ui.add(egui::Label::new(egui::RichText::new(r).color(theme::ORANGE)).wrap());
        }
        ui.add_space(8.0);
        let lisible = self.outils_pdf.source.as_ref().is_some_and(|s| s.1 > 0);
        match outil {
            Outil::Decoupe => self.decoupe(ui, lisible),
            Outil::Allegement => self.allegement(ui, lisible),
            Outil::Images => self.en_images(ui, lisible),
            _ => self.reparation(ui),
        }
    }

    fn champ_pages(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label("Pages");
            ui.add(theme::saisie(&mut self.outils_pdf.pages).hint_text("toutes, ou par ex. 1-3, 7, 9-fin").desired_width(240.0));
        });
    }

    fn decoupe(&mut self, ui: &mut Ui, lisible: bool) {
        let e = &mut self.outils_pdf;
        for (c, t) in [
            (Coupe::Extrait, "Extraire des pages dans un seul PDF"),
            (Coupe::ParPage, "Un PDF par page"),
            (Coupe::Tous, "Un PDF toutes les N pages"),
            (Coupe::Apres, "Couper après certaines pages"),
            (Coupe::Groupes, "Un PDF par groupe de pages"),
        ] {
            ui.radio_value(&mut e.coupe, c, t);
        }
        ui.add_space(6.0);
        match e.coupe {
            Coupe::Extrait | Coupe::ParPage => self.champ_pages(ui),
            Coupe::Tous => {
                ui.horizontal(|ui| {
                    ui.label("Pages par fichier");
                    ui.add(egui::DragValue::new(&mut e.toutes_les).range(1..=9999));
                });
            }
            Coupe::Apres => {
                ui.horizontal(|ui| {
                    ui.label("Couper après les pages");
                    ui.add(theme::saisie(&mut e.apres).hint_text("par ex. 3, 10").desired_width(240.0));
                });
            }
            Coupe::Groupes => {
                ui.horizontal(|ui| {
                    ui.label("Groupes, séparés par des points-virgules");
                    ui.add(theme::saisie(&mut e.groupes).hint_text("par ex. 1-3; 4, 6; 7-fin").desired_width(280.0));
                });
            }
        }
        ui.add_space(8.0);
        if !theme::principal(ui, "Découper...", lisible).clicked() {
            return;
        }
        let e = &self.outils_pdf;
        let Some((p, n, _)) = e.source.clone() else { return };
        let prevu = match e.coupe {
            Coupe::Extrait => outils::liste_pages(&e.pages, n).map(Decoupe::Extrait),
            Coupe::ParPage => outils::liste_pages(&e.pages, n).map(Decoupe::ParPage),
            Coupe::Tous => Ok(Decoupe::Tous(e.toutes_les)),
            Coupe::Apres if e.apres.trim().is_empty() => Err(anyhow::anyhow!("indiquez après quelles pages couper")),
            Coupe::Apres => outils::liste_pages(&e.apres, n).map(Decoupe::Apres),
            Coupe::Groupes => Ok(Decoupe::Groupes(e.groupes.clone())),
        };
        let parties = match prevu.and_then(|d| outils::prevoir_decoupe(&d, n, &tige(&p))) {
            Ok(v) => v,
            Err(x) => return self.erreur("Pages", &x),
        };
        let Some(d) = self.choisir_dossier("OutilPdfSortie", "Dossier de sortie") else { return };
        let cibles: Vec<PathBuf> = parties.iter().map(|x| d.join(&x.file_name)).collect();
        self.confirmer_ecrasement(ui.ctx(), &cibles, move |app, ctx| {
            app.lancer(ctx, "Découpage", parties.len(), move |s| outils::decouper(std::fs::read(&p)?, &parties, &d, &|i| s.avancer(i)), |app, _, (f, r)| app.termine("Document découpé", f, &r));
        });
    }

    fn allegement(&mut self, ui: &mut Ui, lisible: bool) {
        let r = &mut self.outils_pdf.allegement;
        for (x, t) in [
            (OptimizeSettings::screen(), "Écran et courriel : 110 ppp, JPEG 60 %"),
            (OptimizeSettings::balanced(), "Équilibré : 150 ppp, JPEG 75 %"),
            (OptimizeSettings::print(), "Impression : 300 ppp, JPEG 85 %"),
        ] {
            ui.radio_value(r, x, t);
        }
        ui.horizontal(|ui| {
            ui.label("Réglage fin : qualité");
            ui.add(egui::DragValue::new(&mut r.quality).range(1..=100).suffix(" %"));
            let mut reduire = r.max_dpi.is_some();
            if ui.checkbox(&mut reduire, "réduire au-delà de").changed() {
                r.max_dpi = reduire.then_some(150.0);
            }
            if let Some(d) = &mut r.max_dpi {
                ui.add(egui::DragValue::new(d).range(30.0..=1200.0).max_decimals(0).suffix(" ppp"));
            }
        });
        theme::aide(ui, "Recompresse les images du document dans une copie. Le texte et les dessins restent nets, et une image n'est remplacée que si cela réduit sa taille.");
        ui.add_space(8.0);
        let (mut estimer, mut alleger) = (false, false);
        ui.horizontal(|ui| {
            alleger = theme::principal(ui, "Alléger...", lisible).clicked();
            estimer = ui.add_enabled(lisible, egui::Button::new("Estimer la taille")).clicked();
        });
        let Some((p, _, _)) = self.outils_pdf.source.clone() else { return };
        if estimer {
            let r = self.outils_pdf.allegement.clone();
            self.lancer(
                ui.ctx(),
                "Estimation",
                0,
                move |s| {
                    let octets = std::fs::read(&p)?;
                    let avant = octets.len() as u64;
                    let suivi = |p: Progress| s.avancer_sur(p.done, p.total);
                    // L'estimation n'écrit rien : aucun accord n'est nécessaire.
                    let e = outils::preparer_allegement(octets, true)?.estimate(&r, EstimateMode::Sample, &Control { cancel: Some(s.arret()), progress: Some(&suivi) })?;
                    Ok((avant, e))
                },
                |app, _, (avant, e)| {
                    let mut t = format!("Taille actuelle : {}\nTaille prévue : {}", file_size(avant), file_size(e.estimated_size));
                    if e.low != e.high {
                        t += &format!("\nEntre {} et {}", file_size(e.low), file_size(e.high));
                    }
                    if e.estimated_size >= avant {
                        t += "\n\nCe document est déjà léger : ce réglage n'y gagnerait rien.";
                    }
                    app.informer("Estimation", t);
                },
            );
        } else if alleger {
            if let Some(s) = self.enregistrer_sous("AllegementSortie", "PDF allégé", &format!("{} (allégé).pdf", tige(&p)), ("Document PDF", "pdf")) {
                if s == p {
                    return self.erreur("Allègement", &anyhow::anyhow!("choisissez un autre nom que celui du document d'origine"));
                }
                self.alleger(ui.ctx(), p, s, false);
            }
        }
    }

    fn alleger(&mut self, ctx: &Context, p: PathBuf, sortie: PathBuf, accord: bool) {
        let (r, p2, sortie2) = (self.outils_pdf.allegement.clone(), p.clone(), sortie.clone());
        self.lancer(
            ctx,
            "Allègement",
            0,
            move |s| {
                let octets = std::fs::read(&p)?;
                let avant = octets.len() as u64;
                let mut o = match outils::preparer_allegement(octets, accord) {
                    Ok(o) => o,
                    Err(e) => return outils::accord_requis(&e).map(Err).ok_or(e),
                };
                let suivi = |p: Progress| s.avancer_sur(p.done, p.total);
                let b = o.write(&r, &sortie, &Control { cancel: Some(s.arret()), progress: Some(&suivi) })?;
                Ok(Ok((avant, b)))
            },
            move |app, _, r| match r {
                Ok((avant, b)) => {
                    let t = if b.copied_original {
                        "Ce document est déjà léger : la copie est identique à l'original.".to_string()
                    } else {
                        format!("{} au lieu de {}, {} image(s) recompressée(s) sur {}.", file_size(b.final_size), file_size(avant), b.images_replaced, b.images_total)
                    };
                    app.termine("PDF allégé", vec![sortie2], &[t]);
                }
                Err(raison) => app.confirmer("Continuer ?", raison, "Alléger quand même", move |app, ctx| app.alleger(ctx, p2, sortie2, true)),
            },
        );
    }

    fn en_images(&mut self, ui: &mut Ui, lisible: bool) {
        self.champ_pages(ui);
        let e = &mut self.outils_pdf;
        ui.horizontal(|ui| {
            ui.label("Format");
            for f in [Format::Jpeg, Format::Png, Format::Tiff] {
                ui.selectable_value(&mut e.format, f, f.libelle());
            }
            ui.label("Résolution");
            ui.add(egui::DragValue::new(&mut e.dpi).range(30..=600).suffix(" ppp"));
        });
        ui.add_space(8.0);
        if !theme::principal(ui, "Convertir...", lisible).clicked() {
            return;
        }
        let Some((p, n, _)) = e.source.clone() else { return };
        let (dpi, format) = (e.dpi, e.format);
        let pages = match outils::liste_pages(&e.pages, n) {
            Ok(l) => l,
            Err(x) => return self.erreur("Pages", &x),
        };
        let Some(d) = self.choisir_dossier("OutilPdfSortie", "Dossier de sortie") else { return };
        let base = tige(&p);
        let cibles: Vec<PathBuf> = pages.iter().map(|i| d.join(format!("{base}_{i:04}.{}", format.extension()))).collect();
        self.confirmer_ecrasement(ui.ctx(), &cibles.clone(), move |app, ctx| {
            app.lancer(ctx, "Conversion en images", pages.len(), move |s| outils::pdf_en_images(std::fs::read(&p)?, &pages, dpi as f32, format, &d, &base, &|i| s.avancer(i)), move |app, _, _| app.termine("Images enregistrées", cibles, &[]));
        });
    }

    fn reparation(&mut self, ui: &mut Ui) {
        theme::aide(ui, "Reconstruit un PDF abîmé, polices comprises, à partir de ce qui reste lisible, puis l'enregistre dans un nouveau fichier avec un bilan. L'original n'est pas modifié. Les polices manquantes sont reprises de celles de cet ordinateur.");
        ui.add_space(8.0);
        if !theme::principal(ui, "Réparer...", self.outils_pdf.source.is_some()).clicked() {
            return;
        }
        let Some((p, ..)) = self.outils_pdf.source.clone() else { return };
        if let Some(s) = self.enregistrer_sous("ReparationSortie", "PDF réparé", &format!("{} (réparé).pdf", tige(&p)), ("Document PDF", "pdf")) {
            if s == p {
                return self.erreur("Réparation", &anyhow::anyhow!("choisissez un autre nom que celui du document d'origine"));
            }
            self.lancer(ui.ctx(), "Réparation", 0, move |_| Ok((outils::reparer(&p, &s)?, s)), |app, _, (bilan, s)| app.termine("Réparation terminée", vec![s], &[bilan]));
        }
    }
}
