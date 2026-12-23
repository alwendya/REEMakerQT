//! Travaux sur le texte.

use super::{theme, App};
use crate::texte::{Operation, Param, Reglages, OPERATIONS};
use eframe::egui::{self, Ui};

pub struct Etat {
    pub source: String,
    resultat: Result<String, String>,
    choix: usize,
    reglages: Reglages,
}

impl Default for Etat {
    fn default() -> Self {
        Etat { source: String::new(), resultat: Ok(String::new()), choix: 0, reglages: OPERATIONS[0].reglages() }
    }
}

fn parametres(ui: &mut Ui, o: &Operation, r: &mut Reglages) {
    let (mut t, mut b) = (0, 0);
    for p in o.params {
        ui.horizontal(|ui| match p {
            Param::Nombre(n, _) => {
                ui.label(*n);
                ui.add(egui::DragValue::new(&mut r.nombre).range(0..=1000));
            }
            Param::Texte(n, _) => {
                ui.vertical(|ui| {
                    ui.label(*n);
                    ui.add(theme::saisie(&mut r.textes[t]).desired_width(ui.available_width() - 10.0));
                });
                t += 1;
            }
            Param::Option(n, _) => {
                ui.checkbox(&mut r.options[b], *n);
                b += 1;
            }
            Param::Choix(n, l) => {
                ui.label(*n);
                egui::ComboBox::from_id_salt(*n).selected_text(l[r.choix]).show_ui(ui, |ui| {
                    for (i, t) in l.iter().enumerate() {
                        ui.selectable_value(&mut r.choix, i, *t);
                    }
                });
            }
        });
    }
}

impl App {
    pub fn page_texte(&mut self, ui: &mut Ui) {
        let e = &mut self.texte;
        egui::SidePanel::left("operations").exact_width(280.0).resizable(false).show_separator_line(false).frame(egui::Frame::new()).show_inside(ui, |ui| {
            theme::carte(ui, |ui| {
                ui.set_min_size(ui.available_size());
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    let mut groupe = "";
                    for (i, o) in OPERATIONS.iter().enumerate() {
                        if o.groupe != groupe {
                            groupe = o.groupe;
                            ui.add_space(4.0);
                            theme::titre(ui, groupe);
                        }
                        if ui.selectable_label(e.choix == i, o.nom).clicked() && e.choix != i {
                            e.choix = i;
                            e.reglages = o.reglages();
                        }
                    }
                });
            });
        });
        egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin { left: 10, ..Default::default() })).show_inside(ui, |ui| {
            let o = &OPERATIONS[e.choix];
            theme::carte(ui, |ui| {
                ui.set_min_width(ui.available_width());
                theme::titre(ui, o.nom);
                parametres(ui, o, &mut e.reglages);
                ui.horizontal(|ui| {
                    if theme::principal(ui, "Appliquer", true).clicked() {
                        e.resultat = (o.f)(&e.source, &e.reglages).map_err(|x| x.to_string());
                    }
                    let ok = e.resultat.as_ref().is_ok_and(|r| !r.is_empty());
                    if ui.add_enabled(ok, egui::Button::new("Copier le résultat")).clicked() {
                        ui.ctx().copy_text(e.resultat.clone().unwrap_or_default());
                    }
                    if ui.add_enabled(ok, egui::Button::new("Reprendre comme source")).on_hover_text("Pour enchaîner les opérations").clicked() {
                        e.source = std::mem::replace(&mut e.resultat, Ok(String::new())).unwrap_or_default();
                    }
                });
            });
            ui.add_space(4.0);
            theme::deux_colonnes(ui, |g, d| {
                let zone = |ui: &mut Ui, id: &str, titre: &str, t: &mut dyn egui::TextBuffer| {
                    theme::carte(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        theme::titre(ui, titre);
                        egui::ScrollArea::both().id_salt(id).auto_shrink(false).show(ui, |ui| ui.add_sized(ui.available_size(), egui::TextEdit::multiline(t).code_editor().desired_width(f32::INFINITY)));
                    });
                };
                zone(g, "src", "Texte source", &mut e.source);
                match &e.resultat {
                    Ok(r) => zone(d, "res", "Résultat", &mut r.as_str()),
                    Err(x) => theme::carte(d, |ui| {
                        ui.set_min_size(ui.available_size());
                        theme::titre(ui, "Résultat");
                        ui.colored_label(theme::ROUGE, x);
                    }),
                }
            });
        });
    }
}
