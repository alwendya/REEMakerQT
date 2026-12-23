//! Renommage de fichiers par lots : règles, aperçu sans accès au disque,
//! renommage qui n'écrase rien, annulation. Voir README.md.

mod actions;
mod dates;
mod exif;
mod journal;
mod list;
mod names;
mod preview;
mod run;
mod sys;
mod template;

use std::sync::atomic::{AtomicBool, Ordering};

pub use actions::{Action, CaseMode, Counter, Step, Target};
pub use dates::LocalDateTime;
pub use journal::{apply, Batch, Journal, Report, Renamed};
pub use list::{Added, FileEntry, FileList, PhotoDate, SortBy};
pub use preview::{needs_photo_dates, preview, Issue, Item, Note, Preview, Severity};
pub use names::{forbidden as name_problem, natural_cmp};
pub use template::{Template, TAGS};

#[derive(Clone, Copy, Debug)]
pub struct Progress {
    pub done: usize,
    /// 0 tant que le total est inconnu.
    pub total: usize,
}

/// Arrêt et avancement d'une opération longue.
#[derive(Clone, Copy, Default)]
pub struct Control<'a> {
    pub cancel: Option<&'a AtomicBool>,
    pub progress: Option<&'a (dyn Fn(Progress) + Sync)>,
}

impl Control<'_> {
    fn cancelled(&self) -> bool {
        self.cancel.is_some_and(|c| c.load(Ordering::Relaxed))
    }

    fn report(&self, done: usize, total: usize) {
        if let Some(progress) = self.progress {
            progress(Progress { done, total });
        }
    }
}

/// L'opération n'a pas eu lieu. Le message est en français, prêt à afficher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}
