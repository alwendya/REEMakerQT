//! Interface egui : fenêtre principale, tâches de fond et messages.

mod apercu;
mod editeur;
mod foliotage;
mod images;
mod maj;
mod options;
mod outils_pdf;
mod renommage;
mod texte;
mod theme;

use crate::config::{Config, Dossiers};
use anyhow::{anyhow, Result};
use eframe::egui::{self, Align, Context, Layout, RichText, Ui};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;

/// Le rendu de certains PDF est très récursif.
const PILE: usize = 64 << 20;

#[derive(Clone, Copy, PartialEq)]
enum Onglet {
    Foliotage,
    Editeur,
    OutilsPdf,
    Texte,
    Images,
    Renommage,
    Options,
    APropos,
}

type Suite = Box<dyn FnOnce(&mut App, &Context) + Send>;
type Action = Box<dyn FnOnce(&mut App, &Context)>;

/// Travail exécuté en arrière-plan ; l'interface est bloquée par une fenêtre
/// de progression, mais reste réactive.
struct Tache {
    titre: String,
    total: Arc<AtomicUsize>,
    fait: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    retour: Receiver<Suite>,
}

/// Vu depuis le travail : avancement et demande d'abandon.
pub struct Suivi {
    total: Arc<AtomicUsize>,
    fait: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    ctx: Context,
}

impl Suivi {
    /// Note l'avancement ; rend `false` si l'utilisateur a abandonné.
    pub fn avancer(&self, n: usize) -> bool {
        self.fait.store(n, Ordering::Relaxed);
        self.ctx.request_repaint();
        !self.stop.load(Ordering::Relaxed)
    }

    /// Pour les travaux qui ne connaissent leur total qu'en route.
    pub fn avancer_sur(&self, n: usize, total: usize) {
        self.total.store(total, Ordering::Relaxed);
        self.avancer(n);
    }

    pub fn arret(&self) -> &AtomicBool {
        &self.stop
    }
}

struct Message {
    titre: String,
    texte: String,
    erreur: bool,
    boutons: Vec<(String, Action)>,
}

pub struct App {
    cfg: Config,
    enregistre: Config,
    dossiers: Dossiers,
    onglet: Onglet,
    tache: Option<Tache>,
    messages: Vec<Message>,
    foliotage: foliotage::Etat,
    editeur: editeur::Etat,
    outils_pdf: outils_pdf::Etat,
    texte: texte::Etat,
    images: images::Etat,
    renommage: renommage::Etat,
    maj: maj::Etat,
    fermer: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, dossiers: Dossiers, fichiers: Vec<PathBuf>) -> App {
        theme::appliquer(&cc.egui_ctx);
        let cfg = Config::charger(&dossiers.ini());
        let mut app = App {
            foliotage: foliotage::Etat::new(&cfg),
            enregistre: cfg.clone(),
            cfg,
            onglet: Onglet::Foliotage,
            tache: None,
            messages: Vec::new(),
            editeur: editeur::Etat::default(),
            outils_pdf: outils_pdf::Etat::default(),
            texte: texte::Etat::default(),
            images: images::Etat::default(),
            renommage: renommage::Etat::new(dossiers.racine.join("renommage")),
            maj: maj::Etat::default(),
            fermer: false,
            dossiers,
        };
        app.relire_modeles();
        app.demarrer_maj(&cc.egui_ctx);
        if let Some(p) = fichiers.first() {
            app.ouvrir_procedure(&cc.egui_ctx, p);
        }
        app
    }

    fn images_modeles(&self) -> crate::script::Images {
        crate::script::Images { dossiers: vec![self.dossiers.images(), self.dossiers.racine.clone()] }
    }

    fn sauver_config(&mut self) {
        if self.cfg != self.enregistre {
            if let Err(e) = self.cfg.enregistrer(&self.dossiers.ini()) {
                self.erreur("Réglages non enregistrés", &e);
            }
            self.enregistre = self.cfg.clone();
        }
    }

    // ---- Messages -------------------------------------------------------

    fn erreur(&mut self, titre: &str, e: &anyhow::Error) {
        self.messages.push(Message { titre: titre.into(), texte: format!("{e:#}"), erreur: true, boutons: Vec::new() });
    }

    fn informer(&mut self, titre: &str, texte: impl Into<String>) {
        self.messages.push(Message { titre: titre.into(), texte: texte.into(), erreur: false, boutons: Vec::new() });
    }

    fn confirmer(&mut self, titre: &str, texte: impl Into<String>, oui: &str, action: impl FnOnce(&mut App, &Context) + 'static) {
        self.messages.push(Message {
            titre: titre.into(),
            texte: texte.into(),
            erreur: false,
            boutons: vec![(oui.into(), Box::new(action)), ("Annuler".into(), Box::new(|_, _| {}))],
        });
    }

    /// Demande avant d'écraser des fichiers existants.
    fn confirmer_ecrasement(&mut self, ctx: &Context, cibles: &[PathBuf], action: impl FnOnce(&mut App, &Context) + 'static) {
        let noms: Vec<String> = cibles.iter().filter(|c| c.exists()).map(|c| nom(c)).collect();
        if noms.is_empty() {
            return action(self, ctx);
        }
        let mut t = format!("{} fichier(s) existent déjà et seront remplacés :\n\n{}", noms.len(), noms.iter().take(8).cloned().collect::<Vec<_>>().join("\n"));
        if noms.len() > 8 {
            t += "\n...";
        }
        self.confirmer("Remplacer les fichiers ?", t, "Remplacer", action);
    }

    // ---- Tâches ---------------------------------------------------------

    fn lancer<T: Send + 'static>(&mut self, ctx: &Context, titre: &str, total: usize, travail: impl FnOnce(&Suivi) -> Result<T> + Send + 'static, fin: impl FnOnce(&mut App, &Context, T) + Send + 'static) {
        let (tx, retour) = channel::<Suite>();
        let (fait, stop) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let total = Arc::new(AtomicUsize::new(total));
        let suivi = Suivi { total: total.clone(), fait: fait.clone(), stop: stop.clone(), ctx: ctx.clone() };
        let t = titre.to_string();
        let r = std::thread::Builder::new().stack_size(PILE).spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| travail(&suivi))).unwrap_or_else(|_| Err(anyhow!("erreur interne pendant le traitement")));
            let abandon = suivi.stop.load(Ordering::Relaxed);
            let _ = tx.send(match r {
                Ok(v) => Box::new(move |app, ctx| fin(app, ctx, v)),
                Err(_) if abandon => Box::new(|_, _| {}),
                Err(e) => Box::new(move |app, _| app.erreur(&format!("{t} : échec"), &e)),
            });
            suivi.ctx.request_repaint();
        });
        match r {
            Ok(_) => self.tache = Some(Tache { titre: titre.into(), total, fait, stop, retour }),
            Err(e) => self.erreur(titre, &e.into()),
        }
    }

    fn suivre_tache(&mut self, ctx: &Context) {
        let Some(t) = &self.tache else { return };
        match t.retour.try_recv() {
            Ok(suite) => {
                self.tache = None;
                suite(self, ctx);
            }
            Err(TryRecvError::Disconnected) => {
                self.tache = None;
                self.erreur("Traitement", &anyhow!("le traitement s'est arrêté de façon inattendue"));
            }
            Err(TryRecvError::Empty) => {
                egui::Modal::new("tache".into()).show(ctx, |ui| {
                    ui.set_width(380.0);
                    ui.label(theme::gras(&t.titre, 18.0));
                    ui.add_space(8.0);
                    let (fait, total) = (t.fait.load(Ordering::Relaxed), t.total.load(Ordering::Relaxed));
                    if total > 1 {
                        ui.add(egui::ProgressBar::new(fait as f32 / total as f32).text(format!("{} / {total}", fait.min(total))));
                    } else {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Merci de patienter...");
                        });
                    }
                    ui.add_space(8.0);
                    let arret = t.stop.load(Ordering::Relaxed);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add_enabled(!arret, egui::Button::new(if arret { "Arrêt en cours..." } else { "Abandonner" })).clicked() {
                            t.stop.store(true, Ordering::Relaxed);
                        }
                    });
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
        }
    }

    fn montrer_message(&mut self, ctx: &Context) {
        if self.tache.is_some() {
            return;
        }
        let Some(m) = self.messages.first() else { return };
        let mut choix = None;
        let r = egui::Modal::new(egui::Id::new(("message", &m.titre))).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.label(theme::gras(&m.titre, 18.0).color(if m.erreur { theme::ROUGE } else { theme::BLEU }));
            ui.add_space(8.0);
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| ui.add(egui::Label::new(&m.texte).wrap()));
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if m.boutons.is_empty() && theme::principal(ui, "OK", true).clicked() {
                    choix = Some(usize::MAX);
                }
                for (i, (b, _)) in m.boutons.iter().enumerate() {
                    if if i == 0 { theme::principal(ui, b, true) } else { ui.button(b) }.clicked() {
                        choix = Some(i);
                    }
                }
            });
        });
        let entree = ctx.input(|i| i.key_pressed(egui::Key::Enter));
        if choix.is_none() && (r.should_close() || entree && m.boutons.is_empty()) {
            choix = Some(usize::MAX);
        }
        if let Some(c) = choix {
            let mut m = self.messages.remove(0);
            if c < m.boutons.len() {
                m.boutons.swap_remove(c).1(self, ctx);
            }
        }
    }

    // ---- Fenêtre --------------------------------------------------------

    fn barre(&mut self, ctx: &Context) {
        egui::TopBottomPanel::top("barre").frame(theme::cadre_barre()).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(theme::gras("REEMaker", 20.0).color(egui::Color32::WHITE));
                ui.label(RichText::new("Foliotage de procédures d'essai").color(theme::CLAIR));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !self.cfg.avance {
                        for (o, t) in [(Onglet::APropos, "Aide"), (Onglet::Options, "Options"), (Onglet::Foliotage, "Foliotage")] {
                            if theme::lien_barre(ui, t, self.onglet == o).clicked() {
                                self.onglet = o;
                            }
                        }
                        ui.separator();
                    }
                    let avance = self.cfg.avance;
                    if theme::segment(ui, "Avancé", avance).clicked() {
                        self.cfg.avance = true;
                        self.changer_mode();
                    }
                    if theme::segment(ui, "Simplifié", !avance).clicked() {
                        self.cfg.avance = false;
                        self.changer_mode();
                    }
                    ui.label(RichText::new("Mode").color(theme::CLAIR));
                    self.rappel_maj(ui);
                });
            });
        });
        if self.cfg.avance {
            egui::SidePanel::left("menu").exact_width(170.0).resizable(false).frame(theme::cadre_menu()).show(ctx, |ui| {
                ui.with_layout(Layout::top_down_justified(Align::Min), |ui| {
                    for (o, t) in [
                        (Onglet::Foliotage, "Foliotage"),
                        (Onglet::Editeur, "Éditeur de scripts"),
                        (Onglet::OutilsPdf, "Outils PDF"),
                        (Onglet::Images, "Images"),
                        (Onglet::Renommage, "Renommer"),
                        (Onglet::Texte, "Texte"),
                        (Onglet::Options, "Options"),
                        (Onglet::APropos, "Aide"),
                    ] {
                        if theme::menu(ui, t, self.onglet == o).clicked() {
                            self.onglet = o;
                        }
                    }
                });
            });
        }
    }

    fn changer_mode(&mut self) {
        if !self.cfg.avance && !matches!(self.onglet, Onglet::Foliotage | Onglet::Options | Onglet::APropos) {
            self.onglet = Onglet::Foliotage;
        }
        self.adapter_garde_au_mode();
    }

    fn fichiers_deposes(&mut self, ctx: &Context) {
        let f: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if f.is_empty() || self.tache.is_some() || !self.messages.is_empty() {
            return;
        }
        match self.onglet {
            Onglet::Foliotage => self.ouvrir_procedure(ctx, &f[0]),
            Onglet::OutilsPdf => self.ajouter_outils_pdf(ctx, &f),
            Onglet::Images => self.images.ajouter(&f),
            Onglet::Renommage => self.ajouter_a_renommer(ctx, f),
            Onglet::Texte => match std::fs::read(&f[0]) {
                Ok(o) => self.texte.source = crate::script::decoder(&o),
                Err(e) => self.erreur("Lecture impossible", &e.into()),
            },
            Onglet::Editeur => self.ouvrir_script(ctx, &f[0]),
            _ => {}
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.suivre_tache(ctx);
        self.suivre_maj();
        self.fichiers_deposes(ctx);
        self.barre(ctx);
        egui::CentralPanel::default().frame(theme::cadre_centre()).show(ctx, |ui| match self.onglet {
            Onglet::Foliotage => self.page_foliotage(ui),
            Onglet::Editeur => self.page_editeur(ui),
            Onglet::OutilsPdf => self.page_outils_pdf(ui),
            Onglet::Texte => self.page_texte(ui),
            Onglet::Images => self.page_images(ui),
            Onglet::Renommage => self.page_renommage(ui),
            Onglet::Options => self.page_options(ui),
            Onglet::APropos => self.page_aide(ui),
        });
        self.montrer_message(ctx);
        if ctx.input(|i| i.viewport().close_requested()) {
            self.sauver_config();
            if self.editeur.modifie && !self.fermer {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                let relancer = self.maj.relancer.take();
                self.confirmer("Quitter REEMaker ?", "Le script ouvert dans l'éditeur a été modifié et n'est pas enregistré.", "Quitter sans enregistrer", move |app, ctx| {
                    app.fermer = true;
                    app.maj.relancer = relancer;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                });
            }
        } else if !ctx.input(|i| i.pointer.any_down()) && ctx.memory(|m| m.focused().is_none()) {
            self.sauver_config();
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.relancer_apres_maj();
    }
}

// ---- Fonctions communes -------------------------------------------------

fn nom(p: &Path) -> String {
    p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()
}

fn tige(p: &Path) -> String {
    p.file_stem().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()
}

/// Ouvre un fichier ou un dossier avec le programme associé.
fn ouvrir(p: &Path) {
    #[cfg(windows)]
    let r = std::process::Command::new("rundll32").arg("url.dll,FileProtocolHandler").arg(p).spawn();
    #[cfg(not(windows))]
    let r = std::process::Command::new("xdg-open").arg(p).spawn();
    drop(r);
}

/// Retire d'un nom de fichier les caractères refusés par Windows.
fn nom_valide(t: &str) -> String {
    t.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '-' } else { c }).collect::<String>().trim().trim_end_matches('.').to_string()
}

impl App {
    fn dialogue(&self, usage: &str) -> rfd::FileDialog {
        let d = rfd::FileDialog::new();
        match self.cfg.dossier(usage) {
            Some(p) => d.set_directory(p),
            None => d,
        }
    }

    fn choisir_fichiers(&mut self, usage: &str, titre: &str, filtre: (&str, &[&str])) -> Vec<PathBuf> {
        let v = self.dialogue(usage).set_title(titre).add_filter(filtre.0, filtre.1).pick_files().unwrap_or_default();
        if let Some(p) = v.first() {
            self.cfg.retenir_dossier(usage, p);
        }
        v
    }

    fn choisir_fichier(&mut self, usage: &str, titre: &str, filtre: (&str, &[&str])) -> Option<PathBuf> {
        let p = self.dialogue(usage).set_title(titre).add_filter(filtre.0, filtre.1).pick_file()?;
        self.cfg.retenir_dossier(usage, &p);
        Some(p)
    }

    fn choisir_dossier(&mut self, usage: &str, titre: &str) -> Option<PathBuf> {
        let p = self.dialogue(usage).set_title(titre).pick_folder()?;
        self.cfg.retenir_dossier(usage, &p);
        Some(p)
    }

    /// `rfd` demande lui-même avant d'écraser le fichier choisi.
    fn enregistrer_sous(&mut self, usage: &str, titre: &str, nom: &str, filtre: (&str, &str)) -> Option<PathBuf> {
        let p = self.dialogue(usage).set_title(titre).set_file_name(nom).add_filter(filtre.0, &[filtre.1]).save_file()?;
        let p = if p.extension().is_some_and(|e| e.eq_ignore_ascii_case(filtre.1)) { p } else { PathBuf::from(format!("{}.{}", p.display(), filtre.1)) };
        self.cfg.retenir_dossier(usage, &p);
        Some(p)
    }
}

/// Champ de saisie sous son libellé.
fn champ(ui: &mut Ui, libelle: &str, valeur: &mut String, largeur: f32) -> egui::Response {
    ui.vertical(|ui| {
        ui.label(RichText::new(libelle).color(theme::GRIS));
        ui.add(theme::saisie(valeur).desired_width(largeur))
    })
    .inner
}

/// Ouvre la fenêtre. `secours` dessine avec DirectX 12 ou Vulkan au
/// lieu d'OpenGL.
pub fn lancer(dossiers: Dossiers, fichiers: Vec<PathBuf>, secours: bool) -> Result<()> {
    let icone = eframe::icon_data::from_png_bytes(include_bytes!("../../assets/icone.png")).unwrap_or_default();
    #[allow(unused_mut)]
    let mut o = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1180.0, 780.0]).with_min_inner_size([960.0, 620.0]).with_icon(icone).with_drag_and_drop(true),
        ..Default::default()
    };
    #[cfg(windows)]
    {
        o.renderer = if secours { eframe::Renderer::Wgpu } else { eframe::Renderer::Glow };
    }
    let _ = secours;
    eframe::run_native(&format!("REEMaker {}", crate::VERSION), o, Box::new(|cc| Ok(Box::new(App::new(cc, dossiers, fichiers))))).map_err(|e| anyhow!("{e}"))
}
