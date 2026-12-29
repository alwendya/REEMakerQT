//! Mise à jour : recherche discrète au démarrage, proposition, redémarrage.

use super::{ouvrir, theme, App, Message};
use crate::maj::{self, MiseAJour, Recherche};
use anyhow::{anyhow, Result};
use eframe::egui::{Context, Ui, ViewportCommand};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};

#[derive(Default)]
pub struct Etat {
    /// Relevé au lancement : après la mise à jour, l'exe en cours a changé de nom.
    exe: Option<PathBuf>,
    recherche: Option<Receiver<Result<Option<MiseAJour>>>>,
    disponible: Option<MiseAJour>,
    installee: bool,
    /// Le mode d'emploi, sans doute ouvert, n'a pas pu être remplacé.
    guide_bloque: bool,
    /// Ancienne version mise de côté, à remettre si la nouvelle ne démarre pas.
    ancien: Option<PathBuf>,
    /// Exe à lancer une fois la fenêtre fermée.
    pub relancer: Option<PathBuf>,
}

const BLOCAGE: &str = "Si un logiciel de sécurité ou le réseau de l'entreprise bloque ce fichier, REEMaker ne peut pas passer outre : demandez au service informatique d'autoriser REEMaker.";

/// Notes de version sans les marques Markdown les plus courantes.
fn notes(t: &str) -> String {
    let t: String = t.lines().map(|l| l.trim_start_matches('#').trim_end().replace("**", "").replace('`', "") + "\n").collect();
    let t = t.trim();
    match t.char_indices().nth(1500) {
        Some((i, _)) => format!("{}...", &t[..i]),
        None => t.into(),
    }
}

fn aujourdhui() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

impl App {
    /// Une recherche par jour suffit : GitHub limite les demandes par adresse, et
    /// tout un site peut partager la même.
    pub fn demarrer_maj(&mut self, ctx: &Context) {
        if !self.cfg.version.is_empty() && self.cfg.version != crate::VERSION {
            self.informer("Mise à jour effectuée", format!("REEMaker est passé de la version {} à la version {}.", self.cfg.version, crate::VERSION));
        }
        self.cfg.version = crate::VERSION.into();
        self.maj.exe = std::env::current_exe().ok();
        let (exe, chercher, preversions) = (self.maj.exe.clone(), self.cfg.chercher_maj && self.cfg.jour_maj != aujourdhui(), self.cfg.preversions);
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if chercher {
                let _ = tx.send(maj::chercher(preversions));
                ctx.request_repaint();
            }
            if let Some(e) = exe {
                maj::nettoyer(&e);
            }
        });
        self.maj.recherche = chercher.then_some(rx);
    }

    /// Au démarrage, un échec reste muet : REEMaker sert aussi sans réseau.
    pub fn suivre_maj(&mut self) {
        let Some(r) = self.maj.recherche.as_ref().and_then(|r| r.try_recv().ok()) else { return };
        self.maj.recherche = None;
        let Ok(r) = r else { return };
        self.cfg.jour_maj = aujourdhui();
        if let Some(m) = r {
            if !self.maj.installee {
                self.proposer_maj(m);
            }
        }
    }

    /// Recherche demandée depuis les options : le résultat est toujours affiché.
    pub fn chercher_maj(&mut self, ctx: &Context) {
        if self.maj.installee {
            return self.proposer_redemarrage();
        }
        self.maj.recherche = None;
        let p = self.cfg.preversions;
        self.lancer(ctx, "Recherche d'une mise à jour", 1, move |_| maj::chercher_tout(p), |app, _, r| match r {
            Recherche::Trouvee(m) => app.proposer_maj(m),
            Recherche::PreversionIgnoree(m) => {
                app.maj.disponible = None;
                app.signaler_preversion(m);
            }
            Recherche::AJour => {
                app.maj.disponible = None;
                app.informer("REEMaker est à jour", format!("La version {} est la plus récente.", crate::VERSION));
            }
        });
    }

    fn signaler_preversion(&mut self, m: MiseAJour) {
        self.messages.push(Message {
            titre: "Une préversion est disponible".into(),
            texte: format!(
                "La préversion {} est disponible. Vous utilisez la version {}.\n\nREEMaker ne la propose pas, car l'option « Proposer aussi les préversions, encore à l'essai » est décochée. Cochez-la dans les options, ou activez-la ici.",
                m.version,
                crate::VERSION
            ),
            erreur: false,
            boutons: vec![
                (
                    "Accepter les préversions".into(),
                    Box::new(move |app, _| {
                        app.cfg.preversions = true;
                        app.proposer_maj(m);
                    }),
                ),
                ("Plus tard".into(), Box::new(|_, _| {})),
            ],
        });
    }

    fn proposer_maj(&mut self, m: MiseAJour) {
        self.maj.disponible = Some(m.clone());
        let exe = self.maj.exe.clone().filter(|e| maj::remplacable(e));
        let mut texte = format!("La version {}{} est disponible. Vous utilisez la version {}.", m.version, if m.preversion { " (préversion)" } else { "" }, crate::VERSION);
        if exe.is_none() {
            texte += "\n\nREEMaker n'a pas le droit d'écrire dans son dossier : téléchargez la nouvelle version depuis la page de la version, puis remplacez l'exe.";
        }
        if !m.notes.is_empty() {
            texte += &format!("\n\n{}", notes(&m.notes));
        }
        let page = m.page.clone();
        let mut boutons: Vec<(String, super::Action)> = Vec::new();
        if let Some(exe) = exe {
            boutons.push(("Installer".into(), Box::new(move |app, ctx| app.installer_maj(ctx, m, exe))));
        }
        boutons.push(("Voir la page".into(), Box::new(move |_, _| ouvrir(Path::new(&page)))));
        boutons.push(("Plus tard".into(), Box::new(|_, _| {})));
        self.messages.push(Message { titre: "Mise à jour disponible".into(), texte, erreur: false, boutons });
    }

    fn installer_maj(&mut self, ctx: &Context, m: MiseAJour, exe: PathBuf) {
        let titre = format!("Téléchargement de la version {} (Mo)", m.version);
        self.lancer(ctx, &titre, m.mo(), move |s| {
            // Si l'ancienne version n'a pas pu être remise, l'erreur dit où la trouver.
            maj::installer(&m, &exe, &mut |n| s.avancer(n >> 20)).map_err(|e| if exe.exists() { anyhow!("{e:#}.\n\nLa version actuelle reste en place. {BLOCAGE}") } else { anyhow!("{e:#}.\n\n{BLOCAGE}") })
        }, |app, _, i| {
            app.maj.ancien = Some(i.ancien);
            app.maj.guide_bloque = i.guide_bloque;
            app.maj.disponible = None;
            app.maj.installee = true;
            app.proposer_redemarrage();
        });
    }

    fn proposer_redemarrage(&mut self) {
        let mut texte = String::from("La nouvelle version servira au prochain démarrage de REEMaker. Redémarrer maintenant efface la saisie en cours, mais garde vos réglages.");
        if self.maj.guide_bloque {
            texte += &format!("\n\nLe fichier « {} » n'a pas pu être remplacé, sans doute parce qu'il est ouvert : c'est encore l'ancien. Le nouveau se trouve dans le zip, sur la page de la version.", maj::GUIDE);
        }
        self.messages.push(Message {
            titre: "Mise à jour installée".into(),
            texte,
            erreur: false,
            boutons: vec![
                (
                    "Redémarrer".into(),
                    Box::new(|app, ctx| {
                        app.maj.relancer = app.maj.exe.clone();
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }),
                ),
                ("Plus tard".into(), Box::new(|_, _| {})),
            ],
        });
    }

    /// Bouton de la barre, tant qu'une mise à jour attend.
    pub fn rappel_maj(&mut self, ui: &mut Ui) {
        if self.maj.installee {
            if theme::lien_barre(ui, "Redémarrer pour mettre à jour", false).clicked() {
                self.proposer_redemarrage();
            }
        } else if let Some(m) = self.maj.disponible.clone() {
            if theme::lien_barre(ui, &format!("Mise à jour {}", m.version), false).clicked() {
                self.proposer_maj(m);
            }
        }
    }

    /// Si Windows refuse de lancer la nouvelle version, l'ancienne est remise.
    pub fn relancer_apres_maj(&mut self) {
        let Some(exe) = self.maj.relancer.take() else { return };
        let Err(e) = std::process::Command::new(&exe).spawn() else { return };
        let suite = match self.maj.ancien.as_ref().map(|a| maj::retablir(&exe, a)) {
            Some(Ok(())) => "L'ancienne version a été remise : relancez REEMaker.".into(),
            Some(Err(e)) => format!("{e:#}."),
            None => "Relancez REEMaker.".into(),
        };
        rfd::MessageDialog::new().set_title("REEMaker").set_description(format!("La nouvelle version n'a pas pu démarrer : {e}.\n\n{suite}\n\n{BLOCAGE}")).show();
    }
}
