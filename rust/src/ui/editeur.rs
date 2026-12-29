//! Éditeur de pages de garde scriptées.

use super::apercu::Apercu;
use super::{nom, theme, App};
use crate::canvas::Couleur;
use crate::pdf;
use crate::script::{Cmd, Commande, Element, Script, PAGE};
use crate::tampon::Contexte;
use eframe::egui::{self, Align, Color32, Context, Layout, Rect, RichText, Sense, Stroke, Ui};
use std::path::{Path, PathBuf};

pub struct Etat {
    script: Script,
    chemin: Option<PathBuf>,
    pub modifie: bool,
    choisi: Option<usize>,
    annuler: Vec<Script>,
    refaire: Vec<Script>,
    /// État avant la modification en cours, pour l'annulation.
    reference: Script,
    grille: bool,
    aimanter: bool,
    ajout: Cmd,
    apercu: Apercu,
    /// Déplacement en cours à la souris, en points.
    glisse: Option<egui::Vec2>,
    defiler: bool,
}

impl Default for Etat {
    fn default() -> Self {
        Etat {
            script: Script::default(),
            chemin: None,
            modifie: false,
            choisi: None,
            annuler: Vec::new(),
            refaire: Vec::new(),
            reference: Script::default(),
            grille: true,
            aimanter: true,
            ajout: Cmd::Texte,
            apercu: Apercu::default(),
            glisse: None,
            defiler: false,
        }
    }
}

impl Etat {
    fn remplacer(&mut self, s: Script, chemin: Option<PathBuf>) {
        *self = Etat { reference: s.clone(), script: s, chemin, grille: self.grille, aimanter: self.aimanter, ..Etat::default() };
    }

    /// Mémorise l'état précédent dès qu'une modification est terminée.
    fn historiser(&mut self, ui: &Ui) {
        if self.script != self.reference && !ui.input(|i| i.pointer.any_down()) {
            self.annuler.push(std::mem::replace(&mut self.reference, self.script.clone()));
            if self.annuler.len() > 200 {
                self.annuler.remove(0);
            }
            self.refaire.clear();
            self.modifie = true;
        }
    }

    fn revenir(&mut self, arriere: bool) {
        let (de, vers) = if arriere { (&mut self.annuler, &mut self.refaire) } else { (&mut self.refaire, &mut self.annuler) };
        if let Some(s) = de.pop() {
            vers.push(std::mem::replace(&mut self.script, s));
            self.reference = self.script.clone();
            self.choisi = self.choisi.filter(|c| *c < self.script.elements.len());
            self.modifie = true;
        }
    }

    fn commande(&mut self) -> Option<&mut Commande> {
        match self.script.elements.get_mut(self.choisi?) {
            Some(Element::Commande(c)) => Some(c),
            _ => None,
        }
    }

    /// Page (à partir de 0) sur laquelle se trouve un élément.
    fn page_de(&self, i: usize) -> usize {
        self.script.elements[..i].iter().filter(|e| matches!(e, Element::Commande(c) if c.cmd == Cmd::PageSuivante)).count()
    }
}

fn zones(c: &Commande) -> Vec<Rect> {
    let n = |k: &str| c.nombre(k, 0.0) as f32;
    let (l, h) = (c.nombre("largeur", 100.0) as f32, c.nombre("hauteur", 20.0) as f32);
    let z = |x: &str, y: &str| Rect::from_min_size(egui::pos2(n(x), n(y)), egui::vec2(l, h));
    match c.cmd {
        Cmd::PageSuivante => vec![],
        Cmd::Ligne => vec![Rect::from_two_pos(egui::pos2(n("debutx"), n("debuty")), egui::pos2(n("finx"), n("finy"))).expand(2.0)],
        Cmd::MultiCheckboxQuestion => vec![z("debutx1", "debuty1"), z("debutx2", "debuty2")],
        _ => vec![z("debutx", "debuty")],
    }
}

fn deplacer(c: &mut Commande, d: egui::Vec2) {
    for (k, v) in [("debutx", d.x), ("debutx1", d.x), ("debutx2", d.x), ("finx", d.x), ("debuty", d.y), ("debuty1", d.y), ("debuty2", d.y), ("finy", d.y)] {
        if c.lire(k).is_some() {
            let n = c.nombre(k, 0.0) + v as f64;
            c.ecrire(k, Some(crate::canvas::nb(n)));
        }
    }
}

fn resume(e: &Element) -> String {
    match e {
        Element::Commentaire(c) => format!(":: {}", c.lines().map(|l| l.trim_matches(|c: char| !c.is_alphanumeric())).find(|l| !l.is_empty()).unwrap_or_default()),
        Element::Commande(c) => {
            let t = ["texte", "question", "chemin"].iter().find_map(|k| c.lire(k)).unwrap_or_default().replace("{RetourLigne}", " ");
            if t.is_empty() { c.cmd.libelle().into() } else { format!("{} : {t}", c.cmd.libelle()) }
        }
    }
}

impl App {
    pub fn ouvrir_script(&mut self, _: &Context, p: &Path) {
        self.onglet = super::Onglet::Editeur;
        let p = p.to_path_buf();
        self.si_enregistre(move |app| match Script::charger(&p) {
            Ok(s) => {
                if !s.avertissements.is_empty() {
                    app.informer("Lignes ignorées", format!("Certaines lignes de {} ne sont pas comprises et seront perdues à l'enregistrement :\n\n{}", nom(&p), s.avertissements.join("\n")));
                }
                app.editeur.remplacer(s, Some(p));
            }
            Err(e) => app.erreur("Ouverture du script", &e),
        });
    }

    /// Exécute l'action, après confirmation si le script est modifié.
    fn si_enregistre(&mut self, action: impl FnOnce(&mut App) + 'static) {
        if self.editeur.modifie {
            self.confirmer("Abandonner les modifications ?", "Le script en cours n'est pas enregistré.", "Abandonner", move |app, _| action(app));
        } else {
            action(self);
        }
    }

    fn enregistrer_script(&mut self, sous: bool) {
        let commun = self.editeur.chemin.as_ref().is_some_and(|c| c.starts_with(self.dossiers.scripts()));
        let p = match &self.editeur.chemin {
            // Un modèle de PDG_modele s'enregistre dans les modèles personnels.
            Some(p) if !sous && !commun => p.clone(),
            c => {
                let n = c.as_ref().map_or("Ma page de garde.txt".into(), |c| nom(c));
                let Some(p) = rfd::FileDialog::new().set_title("Enregistrer le script").set_directory(self.dossiers.scripts_utilisateur()).set_file_name(n).add_filter("Script de page de garde", &["txt"]).save_file() else { return };
                if p.extension().is_some() { p } else { p.with_extension("txt") }
            }
        };
        match self.editeur.script.enregistrer(&p) {
            Ok(()) => {
                self.editeur.modifie = false;
                self.editeur.chemin = Some(p.clone());
                self.relire_modeles();
                self.garde_modifiee(&p);
            }
            Err(e) => self.erreur("Enregistrement du script", &e),
        }
    }

    fn exporter_en_pdf(&mut self) {
        let n = self.editeur.chemin.as_ref().map_or("Page de garde".into(), |c| super::tige(c));
        let Some(p) = rfd::FileDialog::new().set_title("Exporter en PDF modèle").set_directory(self.dossiers.modeles_pdf()).set_file_name(format!("{n}.pdf")).add_filter("Document PDF", &["pdf"]).save_file() else { return };
        let r = self.editeur.script.exporter_modele(&self.images_modeles()).and_then(|mut d| pdf::enregistrer(&mut d, &p));
        match r {
            Ok(()) => {
                self.relire_modeles();
                self.informer("Modèle exporté", format!("« {} » peut être choisi comme page de garde dans les deux modes. Ses champs restent modifiables dans un éditeur de formulaires PDF.", nom(&p)));
            }
            Err(e) => self.erreur("Export du modèle", &e),
        }
    }

    pub fn page_editeur(&mut self, ui: &mut Ui) {
        if self.messages.is_empty() && ui.memory(|m| m.focused().is_none()) {
            let (z, y, s, sup) = ui.input_mut(|i| {
                let c = egui::Modifiers::COMMAND;
                (i.consume_key(c, egui::Key::Z), i.consume_key(c, egui::Key::Y), i.consume_key(c, egui::Key::S), i.key_pressed(egui::Key::Delete))
            });
            if z || y {
                self.editeur.revenir(z);
            }
            if s {
                self.enregistrer_script(false);
            }
            if let (true, Some(i)) = (sup, self.editeur.choisi) {
                self.editeur.script.elements.remove(i);
                self.editeur.choisi = None;
            }
        }
        ui.horizontal(|ui| {
            if ui.button("Nouveau").clicked() {
                self.si_enregistre(|app| app.editeur.remplacer(Script::default(), None));
            }
            ui.menu_button("Ouvrir", |ui| {
                ui.set_min_width(260.0);
                let mut choisi = None;
                for (t, d) in [("Modèles personnels", self.dossiers.scripts_utilisateur()), ("Dossier PDG_modele", self.dossiers.scripts())] {
                    let l = crate::config::lister(&d, "txt");
                    if !l.is_empty() {
                        ui.label(RichText::new(t).small().color(theme::GRIS));
                    }
                    for p in l {
                        if ui.button(super::tige(&p)).clicked() {
                            choisi = Some(p);
                        }
                    }
                }
                ui.separator();
                if ui.button("Autre fichier...").clicked() {
                    choisi = self.choisir_fichier("Script", "Ouvrir un script", ("Script de page de garde", &["txt"]));
                }
                if let Some(p) = choisi {
                    ui.close();
                    self.ouvrir_script(ui.ctx(), &p);
                }
            });
            if ui.button("Enregistrer").clicked() {
                self.enregistrer_script(false);
            }
            if ui.button("Enregistrer sous...").clicked() {
                self.enregistrer_script(true);
            }
            if ui.button("Exporter en PDF modèle...").clicked() {
                self.exporter_en_pdf();
            }
            let e = &mut self.editeur;
            if ui.add_enabled(!e.annuler.is_empty(), egui::Button::new("Annuler")).on_hover_text("Ctrl+Z").clicked() {
                e.revenir(true);
            }
            if ui.add_enabled(!e.refaire.is_empty(), egui::Button::new("Rétablir")).on_hover_text("Ctrl+Y").clicked() {
                e.revenir(false);
            }
            let titre = format!("{}{}", if e.modifie { "Modifié : " } else { "" }, e.chemin.as_ref().map_or("Nouveau script".into(), |c| nom(c)));
            ui.add(egui::Label::new(RichText::new(titre).color(theme::GRIS)).truncate());
        });
        let large = ui.available_width();
        egui::SidePanel::left("elements").exact_width(large * 0.24).resizable(false).show_separator_line(false).frame(egui::Frame::new()).show_inside(ui, |ui| theme::carte(ui, |ui| self.liste_elements(ui)));
        egui::SidePanel::right("proprietes").exact_width(large * 0.3).resizable(false).show_separator_line(false).frame(egui::Frame::new()).show_inside(ui, |ui| {
            theme::carte(ui, |ui| {
                ui.set_min_size(ui.available_size());
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.proprietes(ui));
            })
        });
        egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 0))).show_inside(ui, |ui| theme::carte(ui, |ui| {
            ui.set_min_size(ui.available_size());
            self.apercu_script(ui);
        }));
        self.editeur.historiser(ui);
    }

    fn liste_elements(&mut self, ui: &mut Ui) {
        ui.set_min_size(ui.available_size());
        let e = &mut self.editeur;
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("ajout").width(ui.available_width() - 90.0).height(420.0).selected_text(e.ajout.libelle()).show_ui(ui, |ui| {
                for (c, _, t) in Cmd::TOUTES {
                    ui.selectable_value(&mut e.ajout, c, t);
                }
            });
            if ui.button("Ajouter").clicked() {
                let i = e.choisi.map_or(e.script.elements.len(), |c| c + 1);
                e.script.elements.insert(i, Element::Commande(e.ajout.modele()));
                e.choisi = Some(i);
                e.defiler = true;
            }
        });
        let nb = e.script.elements.len();
        ui.horizontal_wrapped(|ui| {
            let c = e.choisi;
            let mut bouton = |t: &str, ok: bool| ui.add_enabled(ok, egui::Button::new(t).small()).clicked();
            if bouton("Monter", c.is_some_and(|c| c > 0)) {
                if let Some(c) = c {
                    e.script.elements.swap(c, c - 1);
                    e.choisi = Some(c - 1);
                }
            }
            if bouton("Descendre", c.is_some_and(|c| c + 1 < nb)) {
                if let Some(c) = c {
                    e.script.elements.swap(c, c + 1);
                    e.choisi = Some(c + 1);
                }
            }
            if bouton("Dupliquer", c.is_some()) {
                if let Some(c) = c {
                    let mut x = e.script.elements[c].clone();
                    if let Element::Commande(x) = &mut x {
                        deplacer(x, egui::vec2(10.0, 10.0));
                    }
                    e.script.elements.insert(c + 1, x);
                    e.choisi = Some(c + 1);
                }
            }
            if bouton("Supprimer", c.is_some()) {
                if let Some(c) = c {
                    e.script.elements.remove(c);
                    e.choisi = None;
                }
            }
        });
        ui.separator();
        if nb == 0 {
            theme::aide(ui, "Ouvrez un modèle, ou ajoutez un premier élément.");
        }
        let hauteur = 24.0;
        let mut zone = egui::ScrollArea::vertical().auto_shrink(false);
        if std::mem::take(&mut e.defiler) {
            if let Some(c) = e.choisi {
                zone = zone.vertical_scroll_offset((c as f32 * (hauteur + ui.spacing().item_spacing.y) - 120.0).max(0.0));
            }
        }
        zone.show_rows(ui, hauteur, nb, |ui, visibles| {
            for i in visibles {
                let el = &e.script.elements[i];
                let mut t = RichText::new(resume(el));
                if matches!(el, Element::Commentaire(_)) {
                    t = t.color(theme::GRIS).italics();
                } else if matches!(el, Element::Commande(c) if c.cmd.est_question()) {
                    t = t.color(theme::BLEU);
                }
                let b = egui::Button::selectable(e.choisi == Some(i), t).truncate().min_size(egui::vec2(ui.available_width(), hauteur));
                if ui.add(b).clicked() {
                    e.choisi = Some(i);
                    e.apercu.page = e.page_de(i);
                }
            }
        });
    }

    fn apercu_script(&mut self, ui: &mut Ui) {
        let images = self.images_modeles();
        let c = &self.cfg;
        let ou = |t: &str, d: &str| if t.is_empty() { d.to_string() } else { t.to_string() };
        let ctx = Contexte {
            site: ou(&c.site, "SITE"),
            bigramme: ou(&c.bigramme, "XX"),
            tranche: "1".into(),
            reference: ou(&c.reference, "REFERENCE"),
            indice: ou(&c.indice, "A"),
            cycle: ou(&c.cycles[1], "1R001"),
            premier_folio: "3".into(),
            dernier_folio: "42".into(),
            nombre_folios: "40".into(),
            couleur: c.couleurs[1],
            accent: c.accents[1],
        };
        let e = &mut self.editeur;
        ui.horizontal(|ui| {
            ui.checkbox(&mut e.grille, "Repères");
            ui.checkbox(&mut e.aimanter, "Aligner sur 5 points").on_hover_text("Lors d'un déplacement à la souris");
        });
        let (script, grille) = (e.script.clone(), e.grille);
        e.apercu.demander(ui.ctx(), format!("{grille}{ctx:?}{:?}", e.script.elements), 100.0, 20, || {
            Box::new(move || {
                let mut d = pdf::vide();
                let rep: Vec<String> = script.questions().into_iter().map(|q| q.defaut).collect();
                let p = script.dessiner(&mut d, &ctx, &rep, &images, grille)?;
                pdf::accrocher_pages(&mut d, &p, false)?;
                pdf::octets(&mut d)
            })
        });
        let Some(rep) = e.apercu.montrer(ui, Sense::click_and_drag()) else { return };
        let k = rep.rect.width() / PAGE.0 as f32;
        let page = e.apercu.page;
        let vers = |p: egui::Pos2| ((p - rep.rect.min) / k).to_pos2();
        let trouver = |e: &Etat, p: egui::Pos2| {
            // Le plus petit élément sous le curseur, le plus récent à égalité.
            let mut n = 0;
            let mut mieux: Option<(f32, usize)> = None;
            for (i, el) in e.script.elements.iter().enumerate() {
                let Element::Commande(c) = el else { continue };
                if c.cmd == Cmd::PageSuivante {
                    n += 1;
                } else if n == page {
                    for z in zones(c) {
                        if z.contains(p) && mieux.is_none_or(|m| z.area() <= m.0) {
                            mieux = Some((z.area(), i));
                        }
                    }
                }
            }
            mieux.map(|m| m.1)
        };
        if let Some(p) = rep.interact_pointer_pos().map(vers) {
            if rep.clicked() {
                e.choisi = trouver(e, p);
                e.defiler = e.choisi.is_some();
            }
            if rep.drag_started() {
                let depart = ui.input(|i| i.pointer.press_origin()).map_or(p, vers);
                let sur_choisi = e.commande().is_some_and(|c| zones(c).iter().any(|z| z.contains(depart)));
                if !sur_choisi {
                    e.choisi = trouver(e, depart);
                    e.defiler = e.choisi.is_some();
                }
                e.glisse = e.choisi.map(|_| egui::Vec2::ZERO);
            }
            if let Some(g) = &mut e.glisse {
                *g += rep.drag_delta() / k;
            }
        }
        let aimanter = e.aimanter;
        let mut d = e.glisse.unwrap_or_default();
        let fini = rep.drag_stopped();
        if let Some(i) = e.choisi.filter(|i| e.page_de(*i) == page) {
            if let Some(Element::Commande(c)) = e.script.elements.get_mut(i) {
                if let (true, Some(z)) = (aimanter && d != egui::Vec2::ZERO, zones(c).first()) {
                    let base = if c.cmd == Cmd::Ligne { z.min + egui::vec2(2.0, 2.0) } else { z.min };
                    let but = base + d;
                    d = egui::pos2((but.x / 5.0).round() * 5.0, (but.y / 5.0).round() * 5.0) - base;
                }
                if fini {
                    deplacer(c, d.round());
                    d = egui::Vec2::ZERO;
                }
                for z in zones(c) {
                    let r = Rect::from_min_max(rep.rect.min + (z.min + d).to_vec2() * k, rep.rect.min + (z.max + d).to_vec2() * k);
                    ui.painter().rect(r.expand(1.0), 0, Color32::from_rgba_unmultiplied(214, 84, 20, 25), Stroke::new(1.5_f32, theme::ORANGE), egui::StrokeKind::Outside);
                }
            }
        }
        if fini {
            e.glisse = None;
        }
        if let Some(p) = rep.hover_pos().map(vers) {
            ui.painter().text(rep.rect.left_bottom() + egui::vec2(4.0, -4.0), egui::Align2::LEFT_BOTTOM, format!("x {:.0}  y {:.0}", p.x, p.y), egui::FontId::proportional(12.0), theme::ORANGE);
        }
    }

    fn proprietes(&mut self, ui: &mut Ui) {
        let dossier_images = self.dossiers.images();
        let mut importer = false;
        let couleurs = (self.cfg.couleurs[1], self.cfg.accents[1]);
        let e = &mut self.editeur;
        let Some(i) = e.choisi else {
            theme::titre(ui, "Propriétés");
            theme::aide(ui, "Cliquez sur un élément de la page ou de la liste. Faites-le glisser dans la page pour le déplacer.");
            return;
        };
        let c = match e.script.elements.get_mut(i) {
            Some(Element::Commentaire(t)) => {
                theme::titre(ui, "Commentaire");
                ui.add(egui::TextEdit::multiline(t).desired_width(f32::INFINITY));
                return;
            }
            Some(Element::Commande(c)) => c,
            None => return,
        };
        theme::titre(ui, c.cmd.libelle());
        if c.cmd == Cmd::PageSuivante {
            theme::aide(ui, "Les éléments suivants sont dessinés sur une nouvelle page.");
            return;
        }
        let texte = |ui: &mut Ui, c: &mut Commande, cle: &str, libelle: &str, lignes: usize, aide: &str| {
            ui.label(RichText::new(libelle).color(theme::GRIS));
            let mut v = c.lire(cle).unwrap_or_default().replace("{RetourLigne}", "\n");
            let t = if lignes > 1 { egui::TextEdit::multiline(&mut v).desired_rows(lignes) } else { theme::saisie(&mut v) };
            if ui.add(t.desired_width(ui.available_width() - 10.0).hint_text(aide)).changed() {
                c.ecrire(cle, if v.is_empty() && cle == "nomvariable" { None } else { Some(v.replace('\n', "{RetourLigne}")) });
            }
        };
        if c.cmd.est_question() {
            texte(ui, c, "question", "Question", 1, "");
            texte(ui, c, "aidequestion", "Aide affichée au survol", 1, "");
            if matches!(c.cmd, Cmd::CheckboxQuestion | Cmd::MultiCheckboxQuestion) {
                let mut b = c.lire("defautquestion").is_some_and(|v| v.trim().eq_ignore_ascii_case("oui"));
                if ui.checkbox(&mut b, "Oui par défaut").changed() {
                    c.ecrire("defautquestion", Some(if b { "oui" } else { "non" }.into()));
                }
            } else {
                texte(ui, c, "defautquestion", "Réponse par défaut", if c.cmd == Cmd::TexteMultiQuestion { 3 } else { 1 }, "");
                ui.horizontal_wrapped(|ui| {
                    for (k, t) in [("obligatoire", "Obligatoire"), ("majuscule", "Majuscules"), ("minuscule", "Minuscules"), ("chiffre", "Chiffres")] {
                        drapeau(ui, c, k, t);
                    }
                });
                optionnel(ui, c, "max", "Longueur maximale", 10.0, 1.0..=500.0);
            }
            texte(ui, c, "nomvariable", "Nom de variable", 1, "réutilisable avec %%nom%%");
        } else if c.cmd.est_texte() {
            texte(ui, c, "texte", "Texte", if c.cmd == Cmd::TexteMulti { 4 } else { 2 }, "");
            theme::aide(ui, "Variables : {Site}, {Bigramme}, {NumeroTranche}, {ReferenceREE}, {IndiceREE} et %%nom%%.");
        }
        if c.cmd == Cmd::Image {
            ui.label(RichText::new("Image").color(theme::GRIS));
            let actuel = c.lire("chemin").unwrap_or_default().rsplit(['/', '\\']).next().unwrap_or_default().to_string();
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("img").width(170.0).selected_text(&actuel).show_ui(ui, |ui| {
                    for x in crate::outils::EXTENSIONS_IMAGE {
                        for p in crate::config::lister(&dossier_images, x) {
                            let n = nom(&p);
                            if ui.selectable_label(n == actuel, &n).clicked() {
                                c.ecrire("chemin", Some(n));
                            }
                        }
                    }
                });
                importer = ui.button("Ajouter...").clicked();
            });
        }
        ui.add_space(6.0);
        theme::titre(ui, "Position");
        egui::Grid::new("pos").num_columns(4).spacing([8.0, 6.0]).show(ui, |ui| {
            let l: &[[(&str, &str); 2]] = match c.cmd {
                Cmd::Ligne => &[[("debutx", "X début"), ("debuty", "Y début")], [("finx", "X fin"), ("finy", "Y fin")]],
                Cmd::MultiCheckboxQuestion => &[[("debutx1", "X oui"), ("debuty1", "Y oui")], [("debutx2", "X non"), ("debuty2", "Y non")], [("largeur", "Largeur"), ("hauteur", "Hauteur")]],
                Cmd::RectangleGrille => &[[("debutx", "X"), ("debuty", "Y")], [("largeur", "Largeur"), ("hauteur", "Hauteur")], [("nombrecolonne", "Colonnes"), ("nombreligne", "Lignes")]],
                _ => &[[("debutx", "X"), ("debuty", "Y")], [("largeur", "Largeur"), ("hauteur", "Hauteur")]],
            };
            for rang in l {
                for (k, t) in rang {
                    ui.label(*t);
                    let defaut = match *k { "largeur" => 100.0, "hauteur" => 20.0, _ => 0.0 };
                    nombre(ui, c, k, defaut, 0.0..=2000.0);
                }
                ui.end_row();
            }
        });
        if c.cmd == Cmd::Image {
            if importer {
                self.importer_image(i);
            }
            return;
        }
        ui.add_space(6.0);
        theme::titre(ui, "Aspect");
        if c.cmd.est_texte() {
            ui.horizontal(|ui| {
                ui.label("Taille");
                nombre(ui, c, "taillepolice", 10.0, 1.0..=200.0);
                drapeau(ui, c, "monospace", "Chasse fixe");
            });
            let (g, it) = { let p = c.police(); (p.gras, p.italique) };
            let gi = c.drapeau("grasitalic");
            let (mut g2, mut i2) = (g || gi, it || gi);
            ui.horizontal(|ui| {
                if ui.checkbox(&mut g2, "Gras").changed() | ui.checkbox(&mut i2, "Italique").changed() {
                    for k in ["gras", "italic", "grasitalic"] {
                        c.ecrire(k, None);
                    }
                    let k = match (g2, i2) { (true, true) => "grasitalic", (true, false) => "gras", (false, true) => "italic", _ => "" };
                    if !k.is_empty() {
                        c.ecrire(k, Some("true".into()));
                    }
                }
            });
            ui.horizontal(|ui| {
                choix(ui, c, "alignlargeur", 0, &["Gauche", "Centre", "Droite"]);
                choix(ui, c, "alignhauteur", 1, &["Haut", "Milieu", "Bas"]);
            });
            if matches!(c.cmd, Cmd::Texte | Cmd::TexteQuestion) {
                optionnel(ui, c, "split", "Répartir dans des cases", 10.0, 2.0..=100.0);
            }
        } else {
            ui.horizontal(|ui| {
                ui.label("Épaisseur du trait");
                nombre(ui, c, "epaisseur", 1.0, 0.0..=50.0);
            });
        }
        couleur(ui, c, "", if c.cmd.est_texte() { "Couleur" } else { "Trait" }, couleurs);
        if c.cmd == Cmd::RectangleRemplis {
            couleur(ui, c, "remplis", "Fond", couleurs);
        }
        let reste: Vec<&(String, String)> = c.cles.iter().filter(|(k, _)| !CONNUES.contains(&k.as_str())).collect();
        if !reste.is_empty() {
            ui.add_space(6.0);
            theme::aide(ui, &format!("Arguments non reconnus, conservés : {}", reste.iter().map(|(k, v)| format!("--{k}={v}")).collect::<Vec<_>>().join(", ")));
        }
    }

    fn importer_image(&mut self, i: usize) {
        let Some(p) = self.choisir_fichier("ImagePdg", "Image de la page de garde", ("Images", &crate::outils::EXTENSIONS_IMAGE)) else { return };
        let cible = self.dossiers.images().join(nom(&p));
        if !cible.exists() {
            if let Err(e) = std::fs::copy(&p, &cible) {
                return self.erreur("Copie de l'image", &e.into());
            }
        } else if p != cible && std::fs::read(&p).ok() != std::fs::read(&cible).ok() {
            return self.erreur("Copie de l'image", &anyhow::anyhow!("une autre image nommée {} existe déjà ; renommez le fichier", nom(&p)));
        }
        if let Some(Element::Commande(c)) = self.editeur.script.elements.get_mut(i) {
            c.ecrire("chemin", Some(nom(&cible)));
        }
    }
}

const CONNUES: [&str; 38] = [
    "debutx", "debuty", "finx", "finy", "debutx1", "debuty1", "debutx2", "debuty2", "largeur", "hauteur", "nombrecolonne", "nombreligne", "texte", "question", "aidequestion", "defautquestion", "nomvariable", "chemin", "max", "split", "obligatoire", "majuscule", "minuscule", "chiffre", "gras", "italic", "grasitalic", "monospace", "taillepolice", "alignlargeur", "alignhauteur", "epaisseur", "rouge", "vert", "bleu", "remplisrouge", "remplisvert", "remplisbleu",
];

fn nombre(ui: &mut Ui, c: &mut Commande, cle: &str, defaut: f64, bornes: std::ops::RangeInclusive<f64>) {
    let mut v = c.nombre(cle, defaut);
    if ui.add(egui::DragValue::new(&mut v).range(bornes).max_decimals(2).speed(0.5)).changed() {
        c.ecrire(cle, Some(crate::canvas::nb(v)));
    }
}

fn drapeau(ui: &mut Ui, c: &mut Commande, cle: &str, t: &str) {
    let mut b = c.drapeau(cle);
    if ui.checkbox(&mut b, t).changed() {
        c.ecrire(cle, b.then(|| "true".into()));
    }
}

fn optionnel(ui: &mut Ui, c: &mut Commande, cle: &str, t: &str, defaut: f64, bornes: std::ops::RangeInclusive<f64>) {
    ui.horizontal(|ui| {
        let mut b = c.nombre(cle, 0.0) > 0.0;
        if ui.checkbox(&mut b, t).changed() {
            c.ecrire(cle, b.then(|| defaut.to_string()));
        }
        if b {
            nombre(ui, c, cle, defaut, bornes);
        }
    });
}

fn choix(ui: &mut Ui, c: &mut Commande, cle: &str, defaut: i64, l: &[&str]) {
    let i = c.entier(cle, defaut).clamp(0, l.len() as i64 - 1) as usize;
    egui::ComboBox::from_id_salt(cle).width(90.0).selected_text(l[i]).show_ui(ui, |ui| {
        for (j, t) in l.iter().enumerate() {
            if ui.selectable_label(i == j, *t).clicked() {
                c.ecrire(cle, Some(j.to_string()));
            }
        }
    });
}

fn couleur(ui: &mut Ui, c: &mut Commande, prefixe: &str, libelle: &str, (tranche, accent): (Couleur, Couleur)) {
    let cles = ["rouge", "vert", "bleu"].map(|k| format!("{prefixe}{k}"));
    let v = [0, 1, 2].map(|i| c.entier(&cles[i], 0));
    let mode = if v == [-1; 3] { 1 } else if v == [-2; 3] { 2 } else { 0 };
    let mut poser = |v: [i64; 3]| (0..3).for_each(|i| c.ecrire(&cles[i], Some(v[i].to_string())));
    ui.horizontal(|ui| {
        ui.label(libelle);
        let noms = ["Fixe", "Tranche", "Accentuation"];
        egui::ComboBox::from_id_salt(format!("c{prefixe}")).width(110.0).selected_text(noms[mode]).show_ui(ui, |ui| {
            for (i, n) in noms.iter().enumerate() {
                if ui.selectable_label(mode == i, *n).clicked() {
                    poser([[0; 3], [-1; 3], [-2; 3]][i]);
                }
            }
        });
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| match mode {
            0 => {
                let mut rgb = v.map(|x| x.clamp(0, 255) as u8);
                if ui.color_edit_button_srgb(&mut rgb).changed() {
                    poser(rgb.map(i64::from));
                }
            }
            m => {
                let (z, _) = ui.allocate_exact_size(egui::vec2(28.0, 18.0), Sense::hover());
                ui.painter().rect_filled(z, 3, theme::couleur(if m == 1 { tranche } else { accent }));
            }
        });
    });
}
