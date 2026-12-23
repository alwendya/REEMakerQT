#![cfg_attr(windows, windows_subsystem = "windows")]

use reemaker::{config::Dossiers, ui};

/// Argument interne : relance avec l'affichage de secours.
const SECOURS: &str = "--affichage-secours";

fn signaler(e: &str) {
    rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("REEMaker").set_description(e).show();
}

fn main() {
    // Sans console, une panne de l'interface serait muette. Les tâches de fond
    // rattrapent les leurs et affichent un message.
    std::panic::set_hook(Box::new(|p| {
        if std::thread::current().name() == Some("main") {
            signaler(&format!("REEMaker s'est arrêté à cause d'une erreur interne.\n\n{p}"));
        }
    }));
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let secours = args.first().is_some_and(|a| a == SECOURS);
    let fichiers = args.iter().filter(|a| *a != SECOURS).map(Into::into).collect();
    let Err(e) = Dossiers::trouver().and_then(|d| ui::lancer(d, fichiers, secours)) else { return };
    // Une boucle d'évènements ne se crée qu'une fois : il faut un nouveau processus.
    if cfg!(windows) && !secours {
        if let Ok(exe) = std::env::current_exe() {
            if std::process::Command::new(exe).arg(SECOURS).args(&args).spawn().is_ok() {
                return;
            }
        }
    }
    signaler(&format!("REEMaker ne peut pas démarrer.\n\n{e:#}"));
    std::process::exit(1);
}
