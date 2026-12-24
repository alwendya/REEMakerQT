//! Options et aide.

use super::{ouvrir, theme, App};
use crate::canvas::Couleur;
use crate::modele::BALISES;
use crate::tampon::{Coin, StyleTampon};
use eframe::egui::{self, RichText, Ui};

fn couleur(ui: &mut Ui, c: &mut Couleur) {
    let mut v = [c.0, c.1, c.2];
    if ui.color_edit_button_srgb(&mut v).changed() {
        *c = Couleur(v[0], v[1], v[2]);
    }
}

impl App {
    pub fn page_options(&mut self, ui: &mut Ui) {
        let mut dossier = false;
        let mut chercher = false;
        theme::deux_colonnes(ui, |g, d| {
            let c = &mut self.cfg;
            theme::carte(g, |ui| {
                ui.set_min_size(ui.available_size());
                theme::titre(ui, "Tampon");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut c.style, StyleTampon::Compact, "Compact (une ligne)");
                    ui.radio_value(&mut c.style, StyleTampon::Classique, "Classique (trois lignes)");
                });
                egui::Grid::new("tampon").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                    ui.label("Emplacement");
                    let actuel = Coin::TOUS.iter().find(|x| x.0 == c.coin).map_or("", |x| x.1);
                    egui::ComboBox::from_id_salt("coin").width(160.0).selected_text(actuel).show_ui(ui, |ui| {
                        for (v, t) in Coin::TOUS {
                            ui.selectable_value(&mut c.coin, v, t);
                        }
                    });
                    ui.end_row();
                    ui.label("Marge latérale (points)");
                    ui.add(egui::DragValue::new(&mut c.marge_laterale).range(0.0..=400.0).max_decimals(1));
                    ui.end_row();
                    ui.label("Marge verticale (points)");
                    ui.add(egui::DragValue::new(&mut c.marge_verticale).range(0.0..=400.0).max_decimals(1));
                    ui.end_row();
                    ui.label("Texte des folios annulés");
                    ui.add(theme::saisie(&mut c.texte_annule).desired_width(200.0));
                    ui.end_row();
                });
                ui.add_space(12.0);
                theme::titre(ui, "Fichiers");
                ui.checkbox(&mut c.ouvrir_apres, "Ouvrir les documents après la génération");
                ui.checkbox(&mut c.reparer, "Contrôler et réparer les PDF abîmés à l'ouverture");
                ui.add_space(6.0);
                theme::aide(ui, &format!("Réglages et modèles : {}", self.dossiers.racine.display()));
                dossier = ui.button("Ouvrir ce dossier").clicked();
                ui.add_space(12.0);
                theme::titre(ui, "Mises à jour");
                ui.checkbox(&mut c.chercher_maj, "Chercher une mise à jour au démarrage");
                ui.checkbox(&mut c.preversions, "Proposer aussi les préversions, encore à l'essai");
                ui.horizontal(|ui| {
                    chercher = ui.button("Chercher maintenant").clicked();
                    ui.label(RichText::new(format!("Version installée : {}", crate::VERSION)).color(theme::GRIS));
                });
            });
            theme::carte(d, |ui| {
                ui.set_min_size(ui.available_size());
                theme::titre(ui, "Couleurs des tranches");
                theme::aide(ui, "La couleur du tampon sert au texte et au cadre. L'accentuation sert de fond dans les pages de garde scriptées.");
                egui::Grid::new("couleurs").num_columns(3).spacing([26.0, 8.0]).show(ui, |ui| {
                    ui.label("");
                    ui.label(RichText::new("Tampon").color(theme::GRIS));
                    ui.label(RichText::new("Accentuation").color(theme::GRIS));
                    ui.end_row();
                    for i in 0..10 {
                        ui.label(format!("Tranche {i}"));
                        couleur(ui, &mut c.couleurs[i]);
                        couleur(ui, &mut c.accents[i]);
                        ui.end_row();
                    }
                });
            });
        });
        if dossier {
            ouvrir(&self.dossiers.racine);
        }
        if chercher {
            self.chercher_maj(ui.ctx());
        }
    }

    pub fn page_aide(&mut self, ui: &mut Ui) {
        theme::carte(ui, |ui| {
            ui.set_min_size(ui.available_size());
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.set_max_width(820.0);
                ui.label(theme::gras(format!("REEMaker {}", crate::VERSION), 20.0));
                ui.label("Assistant de foliotage de procédures d'essai. Portage en Rust de REEMaker 6, licence GPL 3.0.");
                ui.hyperlink_to("Dépôt de la version d'origine", "https://github.com/alwendya/REEMakerQT");
                ui.add_space(14.0);
                theme::titre(ui, "Créer une page de garde dynamique");
                ui.label("Écrivez la page dans Word ou LibreOffice, placez des balises entre accolades aux endroits variables, exportez en PDF, puis ajoutez ce PDF à l'étape « Page de garde ». Le fichier Word du modèle « Page de garde simple » se trouve dans le dossier des modèles et peut servir de base.");
                ui.add_space(6.0);
                ui.label("Balises remplies par le foliotage :");
                egui::Grid::new("balises").num_columns(2).striped(true).spacing([24.0, 5.0]).show(ui, |ui| {
                    for (b, t) in BALISES {
                        ui.monospace(format!("{{{b}}}"));
                        ui.label(t);
                        ui.end_row();
                    }
                });
                ui.add_space(6.0);
                ui.label("Toute autre balise devient une question posée au moment du foliotage. Par exemple {Chargé d'essais} affiche un champ « Chargé d'essais ». Une même balise peut être répétée : la question n'est posée qu'une fois.");
                ui.add_space(6.0);
                ui.label("Des options se placent après une barre verticale, comme {Désignation|obligatoire|max=60} :");
                egui::Grid::new("options").num_columns(2).striped(true).spacing([24.0, 5.0]).show(ui, |ui| {
                    for (o, t) in [
                        ("centre, droite", "garde le texte centré ou aligné à droite sur la place de la balise"),
                        ("couleur", "écrit dans la couleur de la tranche"),
                        ("largeur=200", "largeur maximale en points : le texte est réduit, ou coupé en lignes avec multiligne"),
                        ("multiligne", "accepte plusieurs lignes"),
                        ("case", "case à cocher"),
                        ("obligatoire", "une réponse est exigée"),
                        ("majuscule, minuscule, chiffre", "limite la saisie"),
                        ("max=10", "nombre maximal de caractères"),
                        ("defaut=texte", "réponse proposée"),
                        ("aide=texte", "aide affichée au survol"),
                        ("ordre=1", "pose la question avant les autres, par numéro croissant"),
                    ] {
                        ui.monospace(o);
                        ui.label(t);
                        ui.end_row();
                    }
                });
                ui.add_space(6.0);
                ui.label("Un formulaire PDF convient aussi : les champs nommés comme les balises sont remplis, les autres deviennent des questions. Ils restent modifiables dans le document folioté, sauf si vous décochez « Garder les champs modifiables » à l'étape « Page de garde ». Écrivez chaque balise d'un seul tenant, sur une seule ligne.");
                ui.add_space(6.0);
                ui.label("Les questions suivent la page, de haut en bas puis de gauche à droite. Celles qui portent ordre=1, ordre=2... passent avant les autres.");
                ui.add_space(14.0);
                theme::titre(ui, "Réutiliser une saisie");
                ui.label("À l'étape « Page de garde », « Enregistrer la saisie » garde vos réponses sur ce poste sous le nom « Nom du site - Référence du REE - Indice ». « Catalogue... » permet de les retrouver, de les reprendre ou de les supprimer. Si le modèle a changé entre-temps, REEMaker signale les réponses qu'il n'a pas pu reprendre.");
                ui.add_space(14.0);
                theme::titre(ui, "Mode avancé");
                ui.label("Il ajoute les pages de garde scriptées, compatibles avec vos fichiers .txt, leur éditeur, ainsi que les outils PDF, images et texte. Un script peut être exporté en PDF modèle pour servir dans le mode simplifié.");
                ui.add_space(14.0);
                if ui.button("Ouvrir le dossier des modèles PDF").clicked() {
                    ouvrir(&self.dossiers.modeles_pdf());
                }
            });
        });
    }
}
