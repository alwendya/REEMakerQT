use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Avancement d'une opération longue, en fichiers.
#[derive(Clone, Copy, Debug)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
}

/// Annulation et suivi d'une opération longue. Le rappel peut venir de n'importe quel thread.
#[derive(Clone, Copy, Default)]
pub struct Control<'a> {
    pub cancel: Option<&'a AtomicBool>,
    pub progress: Option<&'a (dyn Fn(Progress) + Sync)>,
}

impl Control<'_> {
    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.is_some_and(|c| c.load(Ordering::Relaxed))
    }

    pub(crate) fn counter(&self, total: usize) -> Counter<'_> {
        Counter {
            control: *self,
            done: AtomicUsize::new(0),
            total,
        }
    }
}

pub(crate) struct Counter<'a> {
    control: Control<'a>,
    done: AtomicUsize,
    total: usize,
}

impl Counter<'_> {
    pub(crate) fn step(&self) {
        let done = self.done.fetch_add(1, Ordering::Relaxed) + 1;
        if let Some(report) = self.control.progress {
            report(Progress {
                done,
                total: self.total,
            });
        }
    }
}
