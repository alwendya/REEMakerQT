//! Exécution d'un ensemble de renommages, dans un ordre qui ne bloque personne.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::names::path_key;
use crate::{sys, Control};

pub struct Move {
    pub from: PathBuf,
    pub to: PathBuf,
}

pub struct Outcome {
    /// Où se trouve le fichier à la fin.
    pub current: PathBuf,
    pub error: Option<String>,
}

/// Reçoit chaque renommage avant et après son exécution.
pub trait Log {
    fn before(&mut self, from: &Path, to: &Path) -> io::Result<()>;
    fn after(&mut self, done: bool);
}

/// Les noms de départ sont distincts entre eux, les noms d'arrivée aussi.
pub fn run(moves: &[Move], log: &mut dyn Log, control: &Control) -> Vec<Outcome> {
    let sources: HashMap<String, usize> = moves.iter().enumerate().map(|(i, m)| (path_key(&m.from), i)).collect();
    // `next[i]` occupe la place que veut `i` ; `previous` est l'inverse.
    let next: Vec<Option<usize>> =
        moves.iter().enumerate().map(|(i, m)| sources.get(&path_key(&m.to)).copied().filter(|&j| j != i)).collect();
    let mut previous = vec![None; moves.len()];
    for (i, n) in next.iter().enumerate() {
        if let Some(n) = n {
            previous[*n] = Some(i);
        }
    }

    let mut runner = Runner { moves, log, control, done: 0, outcomes: moves.iter().map(|_| None).collect() };
    // Suites : commencer par celui dont la place est libre, puis remonter.
    let case_only = |i: usize| path_key(&moves[i].from) == path_key(&moves[i].to);
    for end in (0..moves.len()).filter(|&i| next[i].is_none() && !case_only(i)) {
        let mut at = Some(end);
        let mut blocked = false;
        while let Some(i) = at {
            blocked = !runner.single(i, blocked);
            at = previous[i];
        }
    }
    // Il ne reste que des boucles (a vers b, b vers a), dont les changements de
    // casse seule : demandés directement, certains systèmes de fichiers
    // répondent que c'est fait sans rien changer.
    for start in 0..moves.len() {
        if runner.outcomes[start].is_none() {
            let mut cycle = vec![start];
            let mut at = previous[start];
            while let Some(i) = at.filter(|&i| i != start) {
                cycle.push(i);
                at = previous[i];
            }
            runner.cycle(&cycle);
        }
    }
    runner.outcomes.into_iter().flatten().collect()
}

struct Runner<'a> {
    moves: &'a [Move],
    log: &'a mut dyn Log,
    control: &'a Control<'a>,
    done: usize,
    outcomes: Vec<Option<Outcome>>,
}

const STOPPED: &str = "Arrêté avant ce fichier";

impl Runner<'_> {
    fn finish(&mut self, i: usize, current: &Path, error: Option<String>) {
        self.outcomes[i] = Some(Outcome { current: current.to_path_buf(), error });
        self.done += 1;
        self.control.report(self.done, self.moves.len());
    }

    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        self.log.before(from, to).map_err(|e| {
            io::Error::other(format!("Journal d'annulation impossible à écrire, fichier non renommé ({e})"))
        })?;
        let result = sys::rename(from, to);
        self.log.after(result.is_ok());
        result
    }

    /// Renvoie vrai si la place du fichier est désormais libre.
    fn single(&mut self, i: usize, blocked: bool) -> bool {
        let Move { from, to } = &self.moves[i];
        let error = if self.control.cancelled() {
            Some(STOPPED.to_string())
        } else if blocked {
            Some("Le fichier qui porte ce nom n'a pas pu être renommé".into())
        } else {
            match self.rename(from, to) {
                Ok(()) => None,
                Err(e) => Some(sys::explain(&e)),
            }
        };
        let free = error.is_none();
        self.finish(i, if free { to } else { from }, error);
        free
    }

    /// Passe par un nom provisoire. Au premier échec, tout revient en place.
    /// `cycle[k + 1]` veut la place de `cycle[k]`.
    fn cycle(&mut self, cycle: &[usize]) {
        let moves = self.moves;
        if self.control.cancelled() {
            for &i in cycle {
                self.finish(i, &moves[i].from, Some(STOPPED.into()));
            }
            return;
        }
        let first = &moves[cycle[0]];
        let temporary = temporary(&first.from);
        let mut plan: Vec<(&Path, &Path)> = vec![(&first.from, &temporary)];
        plan.extend(cycle[1..].iter().map(|&i| (&*moves[i].from, &*moves[i].to)));
        plan.push((&temporary, &first.to));

        let failure = plan.iter().enumerate().find_map(|(n, (from, to))| self.rename(from, to).err().map(|e| (n, e)));
        let Some((failed, error)) = failure else {
            for &i in cycle {
                self.finish(i, &moves[i].to, None);
            }
            return;
        };
        let message = sys::explain(&error);
        // Position actuelle des fichiers qui n'ont pas pu revenir.
        let mut stuck: Vec<(usize, &Path)> = Vec::new();
        for n in (0..failed).rev() {
            let (from, to) = plan[n];
            if self.rename(to, from).is_err() {
                stuck.push((cycle[n], to));
            }
        }
        for (n, &i) in cycle.iter().enumerate() {
            let place = stuck.iter().find(|(s, _)| *s == i).map(|(_, p)| *p);
            let message = match place {
                Some(place) => format!(
                    "{message}. Le fichier s'appelle maintenant « {} »",
                    place.file_name().unwrap_or_default().to_string_lossy()
                ),
                None if n == failed % cycle.len() => message.clone(),
                None => format!("Échange de noms abandonné, un des fichiers a échoué ({message})"),
            };
            self.finish(i, place.unwrap_or(&moves[i].from), Some(message));
        }
    }
}

/// Nom libre dans le même dossier. S'il est pris entre-temps, le renommage
/// échoue sans rien écraser.
fn temporary(path: &Path) -> PathBuf {
    let id = std::process::id();
    (0..).map(|n| path.with_file_name(format!("~renommage-{id}-{n}.tmp"))).find(|p| !sys::exists(p)).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fait échouer le renommage numéro `fail`.
    struct Failing {
        count: usize,
        fail: usize,
    }

    impl Log for Failing {
        fn before(&mut self, _: &Path, _: &Path) -> io::Result<()> {
            self.count += 1;
            if self.count == self.fail + 1 { Err(io::Error::other("panne")) } else { Ok(()) }
        }
        fn after(&mut self, _: bool) {}
    }

    #[test]
    fn failed_cycle_comes_back() {
        // Quatre renommages pour une boucle de trois : le cinquième cas réussit.
        for fail in 0..5 {
            let dir = tempfile::tempdir().unwrap();
            let p = |n: &str| dir.path().join(n);
            for n in ["a", "b", "c"] {
                std::fs::write(p(n), n).unwrap();
            }
            let moves = [("a", "b"), ("b", "c"), ("c", "a")].map(|(f, t)| Move { from: p(f), to: p(t) });
            let out = run(&moves, &mut Failing { count: 0, fail }, &Control::default());
            for (o, original) in out.iter().zip(["a", "b", "c"]) {
                assert_eq!(o.error.is_some(), fail < 4);
                assert_eq!(std::fs::read_to_string(&o.current).unwrap(), original);
                assert_eq!(o.current == p(original), fail < 4);
            }
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
        }
    }
}
