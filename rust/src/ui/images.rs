//! Traitement d'images par lot.

use super::{nom, ouvrir, theme, App};
use crate::canvas::Couleur;
use crate::outils::{est_image, Format, Poids, Taille, Traitement, EXTENSIONS_IMAGE};
use eframe::egui::{self, RichText, Ui};
use std::path::PathBuf;

#[derive(Default)]
pub struct Etat {
    fichiers: Vec<PathBuf>,
    t: Traitement,
    filigrane: Filigrane,
    numeroter: bool,
    dossier: Option<PathBuf>,
}

struct Filigrane {
    actif: bool,
    texte: String,
    taille: f32,
    couleur: Couleur,
    position: (u8, u8),
}

impl Default for Filigrane {
    fn default() -> Self {
        Filigrane { actif: false, texte: String::new(), taille: 36.0, couleur: Couleur::BLANC, position: (2, 2) }
    }
}

impl Etat {
    pub fn ajouter(&mut self, f: &[PathBuf]) {
        for p in f.iter().filter(|p| est_image(p)) {
            if !self.fichiers.contains(p) {
                self.fichiers.push(p.clone());
            }
        }
    }
}

impl App {
    pub fn page_images(&mut self, ui: &mut Ui) {
        let (mut ajouter, mut dossier, mut lancer) = (false, false, false);
        theme::deux_colonnes(ui, |g, d| {
            let e = &mut self.images;
            theme::carte(g, |ui| {
                ui.set_min_size(ui.available_size());
                theme::titre(ui, "Images à traiter");
                ui.horizontal(|ui| {
                    ajouter = ui.button("Ajouter...").clicked();
                    if ui.add_enabled(!e.fichiers.is_empty(), egui::Button::new("Vider")).clicked() {
                        e.fichiers.clear();
                    }
                    ui.label(format!("{} image(s)", e.fichiers.len()));
                });
                if e.fichiers.is_empty() {
                    theme::aide(ui, "Vous pouvez aussi déposer des images dans cette fenêtre.");
                }
                let mut retirer = None;
                egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, 27.0, e.fichiers.len(), |ui, v| {
                    for i in v {
                        ui.horizontal(|ui| {
                            if ui.button("Retirer").clicked() {
                                retirer = Some(i);
                            }
                            ui.add(egui::Label::new(format!("{}  >  {}", nom(&e.fichiers[i]), e.t.nom(&e.fichiers[i], i))).truncate());
                        });
                    }
                });
                if let Some(i) = retirer {
                    e.fichiers.remove(i);
                }
            });
            theme::carte(d, |ui| {
                ui.set_min_size(ui.available_size());
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    reglages(ui, e);
                    ui.add_space(8.0);
                    theme::titre(ui, "Enregistrement");
                    ui.horizontal(|ui| {
                        dossier = ui.button("Dossier...").clicked();
                        ui.add(egui::Label::new(e.dossier.as_ref().map_or("à choisir".into(), |d| d.display().to_string())).truncate());
                    });
                    lancer = theme::principal(ui, "Traiter les images", !e.fichiers.is_empty() && e.dossier.is_some()).clicked();
                });
            });
        });
        if ajouter {
            let f = self.choisir_fichiers("Images", "Images à traiter", ("Images", &EXTENSIONS_IMAGE));
            self.images.ajouter(&f);
        }
        if dossier {
            if let Some(p) = self.choisir_dossier("ImagesSortie", "Dossier des images traitées") {
                self.images.dossier = Some(p);
            }
        }
        if lancer {
            self.traiter_images(ui.ctx());
        }
    }

    fn traiter_images(&mut self, ctx: &egui::Context) {
        let e = &self.images;
        let (t, f, Some(d)) = (e.t.clone(), e.fichiers.clone(), e.dossier.clone()) else { return };
        let cibles: Vec<PathBuf> = f.iter().enumerate().map(|(i, p)| d.join(t.nom(p, i))).collect();
        let uniques: std::collections::HashSet<String> = cibles.iter().map(|c| c.to_string_lossy().to_lowercase()).collect();
        if uniques.len() < cibles.len() {
            return self.erreur("Traitement des images", &anyhow::anyhow!("plusieurs images porteraient le même nom ; activez la numérotation"));
        }
        self.confirmer_ecrasement(ctx, &cibles, move |app, ctx| {
            let d2 = d.clone();
            app.lancer(
                ctx,
                "Traitement des images",
                f.len(),
                move |s| {
                    let mut echecs = Vec::new();
                    for (i, p) in f.iter().enumerate() {
                        if !s.avancer(i) {
                            anyhow::bail!("abandon");
                        }
                        if let Err(e) = t.traiter(p, &d, i) {
                            echecs.push(format!("{} : {e:#}", nom(p)));
                        }
                    }
                    Ok((f.len(), echecs))
                },
                move |app, _, (n, echecs)| {
                    let ok = n - echecs.len();
                    let bilan = if echecs.is_empty() { format!("{ok} image(s) enregistrée(s).") } else { format!("{ok} image(s) enregistrée(s), {} en échec :\n\n{}", echecs.len(), echecs.join("\n")) };
                    app.informer("Images traitées", bilan);
                    if let Some(m) = app.messages.last_mut() {
                        m.boutons = vec![("Ouvrir le dossier".into(), Box::new(move |_, _| ouvrir(&d2))), ("Fermer".into(), Box::new(|_, _| {}))];
                    }
                },
            );
        });
    }
}

fn reglages(ui: &mut Ui, e: &mut Etat) {
    let t = &mut e.t;
    theme::titre(ui, "Orientation");
    ui.horizontal(|ui| {
        ui.label("Rotation");
        for a in [0.0, 90.0, 180.0, 270.0] {
            ui.selectable_value(&mut t.rotation, a, format!("{a}°"));
        }
        ui.add(egui::DragValue::new(&mut t.rotation).range(-360.0..=360.0).suffix("°")).on_hover_text("Angle libre, dans le sens horaire");
    });
    ui.horizontal(|ui| {
        ui.checkbox(&mut t.miroir_horizontal, "Miroir horizontal");
        ui.checkbox(&mut t.miroir_vertical, "Miroir vertical");
    });
    ui.add_space(8.0);
    theme::titre(ui, "Taille");
    ui.horizontal(|ui| {
        if ui.radio(t.taille == Taille::Inchangee, "Inchangée").clicked() {
            t.taille = Taille::Inchangee;
        }
        if ui.radio(matches!(t.taille, Taille::Pourcent(_)), "Pourcentage").clicked() {
            t.taille = Taille::Pourcent(50.0);
        }
        if ui.radio(matches!(t.taille, Taille::Pixels { .. }), "Pixels").clicked() {
            t.taille = Taille::Pixels { largeur: 1920, hauteur: 1080, proportions: true };
        }
    });
    match &mut t.taille {
        Taille::Inchangee => {}
        Taille::Pourcent(p) => {
            ui.add(egui::DragValue::new(p).range(1.0..=1000.0).suffix(" %"));
        }
        Taille::Pixels { largeur, hauteur, proportions } => {
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(largeur).range(1..=20000));
                ui.label("x");
                ui.add(egui::DragValue::new(hauteur).range(1..=20000));
                ui.checkbox(proportions, "Garder les proportions");
            });
        }
    }
    ui.add_space(8.0);
    theme::titre(ui, "Filigrane");
    let f = &mut e.filigrane;
    ui.checkbox(&mut f.actif, "Écrire un texte sur les images");
    if f.actif {
        ui.horizontal(|ui| {
            ui.add(theme::saisie(&mut f.texte).hint_text("Texte").desired_width(200.0));
            ui.add(egui::DragValue::new(&mut f.taille).range(4.0..=1000.0).suffix(" px"));
            let mut c = [f.couleur.0, f.couleur.1, f.couleur.2];
            if ui.color_edit_button_srgb(&mut c).changed() {
                f.couleur = Couleur(c[0], c[1], c[2]);
            }
        });
        egui::ComboBox::from_id_salt("position").width(170.0).selected_text(place(f.position)).show_ui(ui, |ui| {
            for l in 0..3 {
                for c in 0..3 {
                    ui.selectable_value(&mut f.position, (c, l), place((c, l)));
                }
            }
        });
    }
    t.filigrane = (f.actif && !f.texte.is_empty()).then(|| (f.texte.clone(), f.taille, f.couleur, f.position));
    ui.add_space(8.0);
    theme::titre(ui, "Nom et format");
    ui.horizontal(|ui| {
        ui.label("Format");
        egui::ComboBox::from_id_salt("format").width(170.0).selected_text(t.format.map_or("Celui de l'image", |f| f.libelle())).show_ui(ui, |ui| {
            ui.selectable_value(&mut t.format, None, "Celui de l'image");
            for f in Format::TOUS {
                ui.selectable_value(&mut t.format, Some(f), f.libelle());
            }
        });
    });
    if matches!(t.format, None | Some(Format::Jpeg)) {
        ui.horizontal(|ui| {
            ui.label("JPEG");
            if ui.radio(matches!(t.poids, Poids::Qualite(_)), "Qualité").clicked() {
                t.poids = Poids::Qualite(90);
            }
            if ui.radio(matches!(t.poids, Poids::Maximum(_)), "Taille maximale").clicked() {
                t.poids = Poids::Maximum(500);
            }
            match &mut t.poids {
                Poids::Qualite(q) => ui.add(egui::DragValue::new(q).range(10..=100).suffix(" %")),
                Poids::Maximum(k) => ui.add(egui::DragValue::new(k).range(5..=100_000).suffix(" Ko")),
            };
        });
    }
    ui.checkbox(&mut e.numeroter, "Remplacer le nom par un numéro");
    if e.numeroter {
        let (debut, chiffres) = t.numeros.get_or_insert((1, 3));
        ui.horizontal(|ui| {
            ui.label("À partir de");
            ui.add(egui::DragValue::new(debut).range(0..=1_000_000));
            ui.label("sur");
            ui.add(egui::DragValue::new(chiffres).range(1..=8));
            ui.label("chiffres");
        });
    } else {
        t.numeros = None;
    }
    ui.horizontal(|ui| {
        ui.label(RichText::new("Avant le nom").color(theme::GRIS));
        ui.add(theme::saisie(&mut t.prefixe).desired_width(110.0));
        ui.label(RichText::new("Après le nom").color(theme::GRIS));
        ui.add(theme::saisie(&mut t.suffixe).desired_width(110.0));
    });
    for s in [&mut t.prefixe, &mut t.suffixe] {
        s.retain(|c| !r#"<>:"/\|?*"#.contains(c));
    }
}

fn place((c, l): (u8, u8)) -> &'static str {
    [["En haut à gauche", "En haut au milieu", "En haut à droite"], ["Au milieu à gauche", "Au centre", "Au milieu à droite"], ["En bas à gauche", "En bas au milieu", "En bas à droite"]][l as usize][c as usize]
}
