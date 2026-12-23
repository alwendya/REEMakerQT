use crate::{Error, Result};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Avancement d'une opération longue.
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
    pub(crate) fn check(&self) -> Result<()> {
        match self.cancel {
            Some(c) if c.load(Ordering::Relaxed) => Err(Error::Cancelled),
            _ => Ok(()),
        }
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
