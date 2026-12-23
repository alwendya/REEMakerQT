//! Renommage de fichiers par lots, avec aperçu et annulation. Les règles et le
//! renommage sont dans le module `file-rename`, repris de PDF Toolkit.

use super::{nom, theme, App};
use anyhow::anyhow;
use eframe::egui::{self, Align, ComboBox, Context, DragValue, Frame, Layout, RichText, Ui};
use file_rename::{apply, needs_photo_dates, preview, Action, Batch, CaseMode, Control, Counter, FileList, Journal, PhotoDate, Preview, Progress, Report, Severity, SortBy, Step, Target, TAGS};
use std::path::PathBuf;

struct Regle {
    id: u64,
    etape: Step,
}

pub struct Etat {
    liste: FileList,
    sous_dossiers: bool,
    tri: (SortBy, bool),
    problemes_seuls: bool,
    regles: Vec<Regle>,
    prochain: u64,
    /// Règles désactivées par le dernier renommage, à réactiver si on l'annule.
    appliquees: Vec<u64>,
    apercu: Preview,
    /// Pour chaque fichier de la liste, sa place dans l'aperçu.
    places: Vec<Option<usize>>,
    perime: bool,
    journal: Journal,
    dernier: Option<Batch>,
    annulation_ratee: bool,
}

impl Etat {
    pub fn new(dossier: PathBuf) -> Etat {
        let journal = Journal::new(dossier);
        let mut e = Etat {
            liste: FileList::default(),
            sous_dossiers: false,
            tri: (SortBy::Name, false),
            problemes_seuls: false,
            regles: Vec::new(),
            prochain: 0,
            appliquees: Vec::new(),
            apercu: Preview::default(),
            places: Vec::new(),
            perime: false,
            dernier: journal.last(),
            journal,
            annulation_ratee: false,
        };
        e.ajouter_regle(Action::defaults().swap_remove(0));
        e
    }

    fn ajouter_regle(&mut self, a: Action) {
        self.prochain += 1;
        self.regles.push(Regle { id: self.prochain, etape: Step::new(a) });
        self.perime = true;
    }

    fn ligne(&self, i: usize) -> Option<&file_rename::Item> {
        // L'aperçu peut dater d'avant un changement de la liste, pour une image.
        let l = self.apercu.items.get((*self.places.get(i)?)?)?;
        (!self.perime && l.index == i).then_some(l)
    }
}

fn erreur(e: file_rename::Error) -> anyhow::Error {
    anyhow!(e.0)
}

impl App {
    pub fn ajouter_a_renommer(&mut self, ctx: &Context, chemins: Vec<PathBuf>) {
        let e = &self.renommage;
        let (mut liste, sous_dossiers, (tri, inverse)) = (e.liste.clone(), e.sous_dossiers, e.tri);
        self.lancer(
            ctx,
            "Lecture des fichiers",
            0,
            move |s| {
                let suivi = |p: Progress| s.avancer_sur(p.done, p.total);
                let a = liste.add(&chemins, sous_dossiers, &Control { cancel: Some(s.arret()), progress: Some(&suivi) }).map_err(erreur)?;
                liste.sort(tri, inverse);
                Ok((liste, a))
            },
            |app, _, (liste, a)| {
                app.renommage.liste = liste;
                app.renommage.perime = true;
                if !a.errors.is_empty() {
                    app.erreur("Fichiers non ajoutés", &anyhow!(a.errors.join("\n")));
                } else if a.count == 0 {
                    app.informer("Renommer", "Aucun nouveau fichier ajouté.");
                }
            },
        );
    }

    fn actualiser_apercu(&mut self, ctx: &Context) {
        if !self.renommage.perime || self.tache.is_some() {
            return;
        }
        let e = &mut self.renommage;
        let etapes: Vec<Step> = e.regles.iter().map(|r| r.etape.clone()).collect();
        if needs_photo_dates(&etapes) && e.liste.files.iter().any(|f| f.photo == PhotoDate::NotRead) {
            let mut liste = e.liste.clone();
            // Après un abandon, le prochain changement de règle reprend la lecture.
            e.perime = false;
            self.lancer(
                ctx,
                "Lecture des dates de prise de vue",
                0,
                move |s| {
                    let suivi = |p: Progress| s.avancer_sur(p.done, p.total);
                    liste.read_photo_dates(&Control { cancel: Some(s.arret()), progress: Some(&suivi) });
                    if s.arret().load(std::sync::atomic::Ordering::Relaxed) {
                        anyhow::bail!("abandon");
                    }
                    Ok(liste)
                },
                |app, _, liste| {
                    app.renommage.liste = liste;
                    app.renommage.perime = true;
                },
            );
            return;
        }
        e.apercu = preview(&e.liste, &etapes);
        e.places = vec![None; e.liste.files.len()];
        for (n, l) in e.apercu.items.iter().enumerate() {
            e.places[l.index] = Some(n);
        }
        e.perime = false;
    }

    pub fn page_renommage(&mut self, ui: &mut Ui) {
        self.actualiser_apercu(ui.ctx());
        egui::TopBottomPanel::bottom("bas_renommage").show_separator_line(false).frame(Frame::new().inner_margin(egui::Margin { top: 8, ..Default::default() })).show_inside(ui, |ui| self.actions_renommage(ui));
        egui::SidePanel::left("regles").default_width(350.0).width_range(310.0..=480.0).show_separator_line(false).frame(Frame::new().inner_margin(egui::Margin { right: 8, ..Default::default() })).show_inside(ui, |ui| {
            theme::carte(ui, |ui| {
                ui.set_min_size(ui.available_size());
                regles(ui, &mut self.renommage);
            });
        });
        theme::carte(ui, |ui| {
            ui.set_min_size(ui.available_size());
            self.liste_renommage(ui);
        });
    }

    fn liste_renommage(&mut self, ui: &mut Ui) {
        let mut a_ajouter = Vec::new();
        ui.horizontal(|ui| {
            if ui.button("Ajouter des fichiers...").clicked() {
                a_ajouter = self.choisir_fichiers("Renommage", "Fichiers à renommer", ("Tous les fichiers", &["*"]));
            }
            if ui.button("Ajouter un dossier...").clicked() {
                a_ajouter.extend(self.choisir_dossier("Renommage", "Dossier à ajouter"));
            }
            ui.checkbox(&mut self.renommage.sous_dossiers, "avec ses sous-dossiers");
            if ui.add_enabled(!self.renommage.liste.files.is_empty(), egui::Button::new("Vider")).on_hover_text("Vide la liste, sans toucher aux fichiers").clicked() {
                self.renommage.liste = FileList::default();
                self.renommage.perime = true;
            }
        });
        if !a_ajouter.is_empty() {
            self.ajouter_a_renommer(ui.ctx(), a_ajouter);
        }
        let e = &mut self.renommage;
        if e.liste.files.is_empty() {
            theme::aide(ui, "Ajoutez ou déposez ici les fichiers à renommer. Rien ne change sur le disque avant le bouton « Renommer ».");
            return;
        }
        ui.horizontal(|ui| {
            ui.label("Trier par");
            let texte = |t| match t {
                SortBy::Name => "nom",
                SortBy::Modified => "date de modification",
                SortBy::Created => "date de création",
                SortBy::Size => "taille",
                SortBy::Folder => "dossier",
            };
            let avant = e.tri;
            ComboBox::from_id_salt("tri").selected_text(texte(e.tri.0)).width(160.0).show_ui(ui, |ui| {
                for t in [SortBy::Name, SortBy::Modified, SortBy::Created, SortBy::Size, SortBy::Folder] {
                    ui.selectable_value(&mut e.tri.0, t, texte(t));
                }
            });
            ui.checkbox(&mut e.tri.1, "ordre inverse").on_hover_text("La numérotation suit l'ordre de la liste");
            if e.tri != avant {
                e.liste.sort(e.tri.0, e.tri.1);
                e.perime = true;
            }
            ui.checkbox(&mut e.problemes_seuls, "seulement les problèmes");
        });
        let mut tous = e.liste.files.iter().all(|f| f.selected);
        if ui.checkbox(&mut tous, "Tout cocher").changed() {
            e.liste.files.iter_mut().for_each(|f| f.selected = tous);
            e.perime = true;
        }
        let visibles: Vec<usize> = (0..e.liste.files.len()).filter(|&i| !e.problemes_seuls || e.ligne(i).is_some_and(|l| l.issue.is_some())).collect();
        const HAUT: f32 = 27.0;
        let colonnes = |ui: &Ui| {
            let l = ui.available_width() - 40.0;
            [l * 0.37, l * 0.37, l * 0.26 - 20.0]
        };
        let cellule = |ui: &mut Ui, l: f32, t: RichText| {
            ui.allocate_ui_with_layout(egui::vec2(l, HAUT), Layout::left_to_right(Align::Center), |ui| {
                ui.set_min_width(l);
                ui.add(egui::Label::new(t).truncate());
            });
        };
        ui.horizontal(|ui| {
            let c = colonnes(ui);
            ui.add_space(35.0);
            for (l, t) in c.into_iter().zip(["Nom actuel", "Nouveau nom", "Remarque"]) {
                cellule(ui, l, RichText::new(t).color(theme::GRIS));
            }
        });
        let mut bascule = None;
        egui::ScrollArea::vertical().id_salt("a_renommer").auto_shrink(false).show_rows(ui, HAUT, visibles.len(), |ui, v| {
            for n in v {
                let i = visibles[n];
                let f = &e.liste.files[i];
                ui.horizontal(|ui| {
                    let c = colonnes(ui);
                    let mut coche = f.selected;
                    if ui.checkbox(&mut coche, "").changed() {
                        bascule = Some(i);
                    }
                    cellule(ui, c[0], RichText::new(&f.name));
                    if let Some(l) = e.ligne(i) {
                        cellule(ui, c[1], if l.changed { RichText::new(&l.new_name).color(theme::BLEU).strong() } else { RichText::new(&l.new_name).color(theme::GRIS) });
                        if let Some(p) = &l.issue {
                            cellule(ui, c[2], RichText::new(&p.message).color(if p.severity == Severity::Error { theme::ROUGE } else { theme::ORANGE }));
                        }
                    }
                });
            }
        });
        if let Some(i) = bascule {
            e.liste.files[i].selected ^= true;
            e.perime = true;
        }
        if e.perime {
            ui.ctx().request_repaint();
        }
    }

    fn actions_renommage(&mut self, ui: &mut Ui) {
        let (mut renommer, mut annuler, mut oublier) = (false, false, false);
        let e = &self.renommage;
        ui.horizontal(|ui| {
            let (n, problemes) = (e.apercu.changed(), e.apercu.errors());
            let t = if n > 0 { format!("Renommer {n} fichier(s)") } else { "Renommer".into() };
            renommer = theme::principal(ui, &t, !e.perime && e.apercu.can_apply() && n > 0).clicked();
            if problemes > 0 {
                ui.colored_label(theme::ROUGE, format!("{problemes} problème(s) à corriger avant de renommer"));
            } else if e.apercu.notes.iter().any(|n| n.error) {
                ui.colored_label(theme::ROUGE, "Une règle est à corriger avant de renommer");
            } else if n == 0 && !e.liste.files.is_empty() {
                ui.label(RichText::new("Aucun nom ne change avec ces règles.").color(theme::GRIS));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(d) = &e.dernier {
                    let quand = d.when.map(|w| format!(" du {}", w.format("JJ/MM à hh:mm"))).unwrap_or_default();
                    annuler = ui.button(format!("Annuler le renommage{quand} ({} fichier(s))", d.count)).on_hover_text("Remet les anciens noms").clicked();
                    oublier = e.annulation_ratee && ui.button("Oublier ce lot").on_hover_text("Les fichiers gardent leur nom actuel").clicked();
                }
            });
        });
        if renommer {
            let (a, j) = (e.apercu.clone(), e.journal.clone());
            self.executer_renommage(ui.ctx(), "Renommage", false, move |c| apply(&a, &j, c));
        } else if let (true, Some(d)) = (annuler, e.dernier.clone()) {
            let j = e.journal.clone();
            self.executer_renommage(ui.ctx(), "Annulation du renommage", true, move |c| j.undo(&d, c));
        } else if let (true, Some(d)) = (oublier, e.dernier.clone()) {
            let r = e.journal.forget(&d);
            self.renommage.annulation_ratee = false;
            self.renommage.dernier = self.renommage.journal.last();
            if let Err(x) = r {
                self.erreur("Renommer", &erreur(x));
            }
        }
    }

    fn executer_renommage(&mut self, ctx: &Context, titre: &str, annulation: bool, travail: impl FnOnce(&Control) -> Result<Report, file_rename::Error> + Send + 'static) {
        self.lancer(
            ctx,
            titre,
            0,
            move |s| {
                let suivi = |p: Progress| s.avancer_sur(p.done, p.total);
                // L'échec est rendu tel quel : la liste doit être relue dans tous les cas.
                Ok(travail(&Control { cancel: Some(s.arret()), progress: Some(&suivi) }))
            },
            move |app, _, r| {
                let e = &mut app.renommage;
                e.dernier = e.journal.last();
                e.perime = true;
                let r = match r {
                    Ok(r) => r,
                    Err(x) => {
                        // Les dossiers ont pu changer depuis l'aperçu.
                        e.liste.refresh();
                        return app.erreur("Renommer", &erreur(x));
                    }
                };
                e.liste.follow(&r);
                e.annulation_ratee = annulation && r.failed() > 0;
                let mut regles = "";
                if annulation {
                    for id in std::mem::take(&mut e.appliquees) {
                        e.regles.iter_mut().filter(|x| x.id == id).for_each(|x| x.etape.enabled = true);
                    }
                } else {
                    // Sinon l'aperçu les appliquerait une deuxième fois aux nouveaux noms.
                    e.appliquees.clear();
                    if r.renamed() > 0 {
                        for x in e.regles.iter_mut().filter(|x| x.etape.enabled) {
                            x.etape.enabled = false;
                            e.appliquees.push(x.id);
                        }
                        regles = " Les règles sont désactivées pour ne pas s'appliquer deux fois.";
                    }
                }
                let fait = if annulation { "Anciens noms remis" } else { "Fichiers renommés" };
                let mut t = format!("{fait} : {}.{regles}", r.renamed());
                if r.failed() > 0 {
                    let echecs: Vec<String> = r.results.iter().filter_map(|x| Some(format!("{} : {}", nom(&x.from), x.error.as_ref()?))).collect();
                    t += &format!("\n\n{} échec(s) :\n{}", r.failed(), echecs.join("\n"));
                }
                app.informer("Renommer", t);
            },
        );
    }
}

fn regles(ui: &mut Ui, e: &mut Etat) {
    ui.horizontal(|ui| {
        theme::titre(ui, "Règles");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.menu_button("Ajouter une règle", |ui| {
                for a in Action::defaults() {
                    if ui.button(a.label()).clicked() {
                        e.ajouter_regle(a);
                        ui.close();
                    }
                }
            });
        });
    });
    theme::aide(ui, "Appliquées de haut en bas à chaque nom.");
    let nb = e.regles.len();
    let (mut retirer, mut echanger, mut change) = (None, None, false);
    egui::ScrollArea::vertical().id_salt("regles").auto_shrink(false).show(ui, |ui| {
        for (i, r) in e.regles.iter_mut().enumerate() {
            let avant = r.etape.clone();
            ui.push_id(r.id, |ui| {
                theme::carte(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.checkbox(&mut r.etape.enabled, theme::gras(r.etape.action.label(), 14.5));
                    ui.add_enabled_ui(r.etape.enabled, |ui| modifier(ui, &mut r.etape));
                    for n in e.apercu.notes.iter().filter(|n| n.step == i) {
                        ui.add(egui::Label::new(RichText::new(&n.message).color(if n.error { theme::ROUGE } else { theme::ORANGE })).wrap());
                    }
                    ui.horizontal(|ui| {
                        if ui.add_enabled(i > 0, egui::Button::new("Monter")).clicked() {
                            echanger = Some(i - 1);
                        }
                        if ui.add_enabled(i + 1 < nb, egui::Button::new("Descendre")).clicked() {
                            echanger = Some(i);
                        }
                        if ui.button("Retirer").clicked() {
                            retirer = Some(i);
                        }
                    });
                });
            });
            change |= r.etape != avant;
        }
    });
    if let Some(i) = echanger {
        e.regles.swap(i, i + 1);
    }
    if let Some(i) = retirer {
        e.regles.remove(i);
    }
    if change || echanger.is_some() || retirer.is_some() {
        e.perime = true;
        // Les remarques désignent les règles par leur place.
        e.apercu.notes.clear();
        ui.ctx().request_repaint();
    }
}

/// Réglages d'une règle.
fn modifier(ui: &mut Ui, etape: &mut Step) {
    let cible = matches!(etape.action, Action::Replace { .. } | Action::Case { .. } | Action::Regex { .. });
    match &mut etape.action {
        Action::Replace { find, with, all, case_sensitive } => {
            ligne(ui, "Chercher", find);
            ligne(ui, "Mettre", with);
            ui.horizontal(|ui| {
                ui.checkbox(all, "partout");
                ui.checkbox(case_sensitive, "respecter la casse");
            });
        }
        Action::Insert { template, at, from_end, counter } => {
            modele(ui, "Texte", template, counter);
            ui.horizontal(|ui| {
                ui.label("À");
                nombre(ui, at);
                ui.label("caractère(s)");
                cote(ui, from_end, "du début", "de la fin");
            });
        }
        Action::Delete { from, count, from_end } => {
            ui.horizontal(|ui| {
                ui.label("Supprimer");
                nombre(ui, count);
                ui.label("caractère(s)");
            });
            ui.horizontal(|ui| {
                ui.label("en gardant les");
                nombre(ui, from);
                cote(ui, from_end, "premiers", "derniers");
            });
        }
        Action::Move { from, count, to } => {
            ui.horizontal(|ui| {
                ui.label("Prendre");
                nombre(ui, count);
                ui.label("caractère(s) après les");
                nombre(ui, from);
                ui.label("premiers");
            });
            ui.horizontal(|ui| {
                ui.label("et les placer après les");
                nombre(ui, to);
                ui.label("premiers du reste");
            });
        }
        Action::Case { mode, keep_rest } => {
            ComboBox::from_id_salt("casse").selected_text(mode.label()).width(220.0).show_ui(ui, |ui| {
                for m in CaseMode::ALL {
                    ui.selectable_value(mode, m, m.label());
                }
            });
            if matches!(mode, CaseMode::Sentence | CaseMode::Words) {
                ui.checkbox(keep_rest, "laisser les autres lettres (sigles)");
            }
        }
        Action::Format { template, counter } => modele(ui, "Modèle", template, counter),
        Action::Cleanup { spaces, underscores, accents, forbidden } => {
            ui.checkbox(spaces, "Retirer les espaces en trop");
            ui.checkbox(underscores, "Changer les tirets bas en espaces");
            ui.checkbox(accents, "Retirer les accents");
            ui.checkbox(forbidden, "Retirer les caractères interdits par Windows");
        }
        Action::List { text } => {
            theme::aide(ui, "Un nom par ligne, sans extension, dans l'ordre des fichiers.");
            egui::ScrollArea::vertical().id_salt("noms").max_height(160.0).show(ui, |ui| {
                ui.add(egui::TextEdit::multiline(text).desired_rows(5).desired_width(f32::INFINITY));
            });
        }
        Action::Extension { extension, append } => {
            ligne(ui, "Extension", extension);
            ui.checkbox(append, "l'ajouter après l'extension actuelle");
            theme::aide(ui, "Change seulement le nom, pas le format du fichier.");
        }
        Action::Regex { pattern, with, case_sensitive } => {
            ligne(ui, "Chercher", pattern);
            ligne(ui, "Mettre", with);
            ui.checkbox(case_sensitive, "respecter la casse");
            theme::aide(ui, "$1, $2... reprennent les groupes entre parenthèses.");
        }
    }
    if cible {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Dans").color(theme::GRIS));
            for (t, texte) in [(Target::Name, "le nom"), (Target::Extension, "l'extension"), (Target::Both, "les deux")] {
                ui.radio_value(&mut etape.target, t, texte);
            }
        });
    }
}

fn ligne(ui: &mut Ui, libelle: &str, texte: &mut String) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(egui::vec2(66.0, 27.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_width(66.0);
            ui.label(libelle);
        });
        ui.add(theme::saisie(texte).desired_width(f32::INFINITY));
    });
}

/// Champ de modèle, avec ses balises et sa numérotation.
fn modele(ui: &mut Ui, libelle: &str, texte: &mut String, c: &mut Counter) {
    ligne(ui, libelle, texte);
    ui.menu_button("Insérer une balise", |ui| {
        for (balise, sens) in TAGS {
            if ui.button(format!("{sens}   {balise}")).clicked() {
                texte.push_str(balise);
                ui.close();
            }
        }
    });
    if texte.contains("{num") {
        ui.horizontal(|ui| {
            ui.label("Numéros : début");
            ui.add(DragValue::new(&mut c.start));
            ui.label("pas");
            ui.add(DragValue::new(&mut c.step));
            ui.label("chiffres");
            ui.add(DragValue::new(&mut c.digits).range(1..=12));
        });
        ui.checkbox(&mut c.per_folder, "recommencer dans chaque dossier");
    }
}

fn nombre(ui: &mut Ui, v: &mut usize) {
    ui.add(DragValue::new(v).range(0..=255).speed(0.1));
}

fn cote(ui: &mut Ui, fin: &mut bool, debut: &str, la_fin: &str) {
    ComboBox::from_id_salt("cote").selected_text(if *fin { la_fin } else { debut }).width(100.0).show_ui(ui, |ui| {
        ui.selectable_value(fin, false, debut);
        ui.selectable_value(fin, true, la_fin);
    });
}
