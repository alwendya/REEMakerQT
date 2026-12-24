//! REEMaker : assistant de foliotage de procédure d'essai.
//!
//! Portage en Rust de REEMakerQT (Grégory WENTZEL, GPL-3.0).
//! La bibliothèque contient tout le moteur ; `ui` contient l'interface egui.

pub mod canvas;
pub mod catalogue;
pub mod config;
mod largeurs14;
pub mod maj;
pub mod modele;
pub mod outils;
pub mod ouverture;
pub mod pdf;
pub mod polices;
pub mod rendu;
pub mod script;
pub mod tampon;
pub mod texte;
pub mod ui;
mod zip;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
