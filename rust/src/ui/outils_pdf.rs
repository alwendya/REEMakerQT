//! Outils PDF : fusion, extraction, conversion en images, réparation.

use super::{nom, ouvrir, theme, tige, App};
use crate::outils::{self, est_image, EntreeFusion, Format, OptionsFusion};
use crate::pdf;
use eframe::egui::{self, Context, Ui};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq)]
enum Outil {
    Fusion,
    Extraction,
    Images,
    Reparation,
}

pub struct Etat {
    outil: Outil,
    entrees: Vec<EntreeFusion>,
    options: OptionsFusion,
    /// Document des trois autres outils, et son nombre de pages.
    source: Option<(PathBuf, usize)>,
    pages: String,
    separees: bool,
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
            separees: false,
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
                move |_| Ok((pdf::charger(&p).map_or(0, |d| d.get_pages().len()), p)),
                |app, _, (n, p)| {
                    if n == 0 && app.outils_pdf.outil != Outil::Reparation {
                        app.informer("Document abîmé", format!("{} ne peut pas être lu. Essayez l'outil « Réparer ».", nom(&p)));
                    }
                    app.outils_pdf.source = Some((p, n));
                    app.outils_pdf.pages.clear();
                },
            );
        }
    }

    pub fn page_outils_pdf(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            for (o, t) in [(Outil::Fusion, "Fusionner"), (Outil::Extraction, "Extraire des pages"), (Outil::Images, "Convertir en images"), (Outil::Reparation, "Réparer")] {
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
        theme::aide(ui, "PDF et images, dans l'ordre de la liste. Pages : laissez vide pour toutes, ou saisissez par exemple 1-3, 7.");
        egui::TopBottomPanel::bottom("bas_fusion").show_separator_line(false).frame(egui::Frame::new()).show_inside(ui, |ui| {
            ui.checkbox(&mut e.options.adapter_a4, "Adapter les images au format A4");
            ui.checkbox(&mut e.options.alleger, "Alléger les images (JPEG 70 %)");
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
            let f = self.choisir_fichiers("Fusion", "Fichiers à fusionner", ("PDF et images", &["pdf", "jpg", "jpeg", "png", "bmp", "tif", "tiff", "webp"]));
            self.ajouter_outils_pdf(ui.ctx(), &f);
        }
        if lancer {
            if let Some(p) = self.enregistrer_sous("FusionSortie", "Document fusionné", "Fusion.pdf", ("Document PDF", "pdf")) {
                let (l, o, p2) = (self.outils_pdf.entrees.clone(), self.outils_pdf.options.clone(), p.clone());
                self.lancer(ui.ctx(), "Fusion", l.len(), move |s| pdf::enregistrer(&mut outils::fusionner(&l, &o, &|i| s.avancer(i))?, &p), move |app, _, ()| app.termine("Documents fusionnés", vec![p2]));
            }
        }
    }

    /// Message de fin avec un bouton pour ouvrir le résultat.
    fn termine(&mut self, titre: &str, f: Vec<PathBuf>) {
        let texte = if f.len() == 1 { nom(&f[0]) } else { format!("{} fichiers enregistrés.", f.len()) };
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
                Some((p, n)) => ui.label(if *n > 0 { format!("{}, {n} page(s)", nom(p)) } else { format!("{}, illisible en l'état", nom(p)) }),
                None => ui.label("Vous pouvez aussi déposer un PDF dans cette fenêtre."),
            };
        });
        ui.add_space(8.0);
        let e = &mut self.outils_pdf;
        let lisible = e.source.as_ref().is_some_and(|s| s.1 > 0);
        if outil != Outil::Reparation {
            ui.horizontal(|ui| {
                ui.label("Pages");
                ui.add(theme::saisie(&mut e.pages).hint_text("toutes, ou par ex. 1-3, 7").desired_width(220.0));
            });
        }
        match outil {
            Outil::Extraction => {
                ui.radio_value(&mut e.separees, false, "Un seul PDF avec toutes ces pages");
                ui.radio_value(&mut e.separees, true, "Un PDF par page");
            }
            Outil::Images => {
                ui.horizontal(|ui| {
                    ui.label("Format");
                    for f in [Format::Jpeg, Format::Png, Format::Tiff] {
                        ui.selectable_value(&mut e.format, f, f.libelle());
                    }
                    ui.label("Résolution");
                    ui.add(egui::DragValue::new(&mut e.dpi).range(30..=600).suffix(" ppp"));
                });
            }
            _ => theme::aide(ui, "Reconstruit la structure interne d'un PDF abîmé à partir de ce qui reste lisible, puis l'enregistre dans un nouveau fichier. L'original n'est pas modifié."),
        }
        ui.add_space(8.0);
        let (t, pret) = match outil {
            Outil::Extraction => ("Extraire...", lisible),
            Outil::Images => ("Convertir...", lisible),
            _ => ("Réparer...", e.source.is_some()),
        };
        if !theme::principal(ui, t, pret).clicked() {
            return;
        }
        let Some((p, n)) = e.source.clone() else { return };
        if outil == Outil::Reparation {
            if let Some(s) = self.enregistrer_sous("ReparationSortie", "PDF réparé", &format!("{} (réparé).pdf", tige(&p)), ("Document PDF", "pdf")) {
                if s == p {
                    return self.erreur("Réparation", &anyhow::anyhow!("choisissez un autre nom que celui du document d'origine"));
                }
                self.lancer(
                    ui.ctx(),
                    "Réparation",
                    0,
                    move |_| {
                        let mut d = outils::reparer(&std::fs::read(&p)?)?;
                        pdf::enregistrer(&mut d, &s)?;
                        Ok(s)
                    },
                    |app, _, s| app.termine("PDF réparé", vec![s]),
                );
            }
            return;
        }
        let pages = match outils::liste_pages(&e.pages, n) {
            Ok(l) => l,
            Err(x) => return self.erreur("Pages", &x),
        };
        let (separees, dpi, format) = (e.separees, e.dpi, e.format);
        let Some(d) = self.choisir_dossier("OutilPdfSortie", "Dossier de sortie") else { return };
        let base = tige(&p);
        let total = pages.len();
        if outil == Outil::Images {
            let cibles: Vec<PathBuf> = pages.iter().map(|i| d.join(format!("{base}_{i:04}.{}", format.extension()))).collect();
            self.confirmer_ecrasement(ui.ctx(), &cibles.clone(), move |app, ctx| {
                app.lancer(ctx, "Conversion en images", total, move |s| outils::pdf_en_images(std::fs::read(&p)?, &pages, dpi as f32, format, &d, &base, &|i| s.avancer(i)), move |app, _, _| app.termine("Images enregistrées", cibles));
            });
        } else {
            let cibles: Vec<PathBuf> = if separees { pages.iter().map(|i| d.join(format!("{base} [{i:05}].pdf"))).collect() } else { vec![d.join(format!("{base} [{:04}-{:04}].pdf", pages[0], pages[total - 1]))] };
            self.confirmer_ecrasement(ui.ctx(), &cibles, move |app, ctx| {
                app.lancer(ctx, "Extraction", total, move |s| outils::extraire(&pdf::charger(&p)?, &pages, separees, &d, &base, &|i| s.avancer(i)), |app, _, f| app.termine("Pages extraites", f));
            });
        }
    }
}
