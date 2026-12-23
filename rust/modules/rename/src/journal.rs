//! Lancement d'un lot, journal sur disque et annulation.
//!
//! Un journal par lot. Chaque renommage y est écrit avant d'être fait, puis
//! son résultat. L'annulation ajoute ses propres renommages au même journal :
//! relu du début à la fin, il dit toujours où est chaque fichier et comment il
//! s'appelait. Un journal dont tous les fichiers ont repris leur nom est
//! supprimé.

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::list::read_folders;
use crate::names::{key, path_key};
use crate::run::{run, Log, Move, Outcome};
use crate::{sys, Control, Error, LocalDateTime, Preview};

const HEADER: &str = "file-rename 1";
/// Lots gardés pour l'annulation.
const KEPT: usize = 50;

#[derive(Clone, Debug)]
pub struct Renamed {
    pub from: PathBuf,
    /// Nom voulu.
    pub to: PathBuf,
    /// Où est le fichier maintenant : `to` en cas de succès, sinon presque
    /// toujours `from`.
    pub current: PathBuf,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub results: Vec<Renamed>,
}

impl Report {
    pub fn renamed(&self) -> usize {
        self.results.len() - self.failed()
    }

    pub fn failed(&self) -> usize {
        self.results.iter().filter(|r| r.error.is_some()).count()
    }

    fn new(moves: Vec<Move>, outcomes: Vec<Outcome>) -> Self {
        let results = moves.into_iter().zip(outcomes);
        Self {
            results: results
                .map(|(m, o)| Renamed { from: m.from, to: m.to, current: o.current, error: o.error })
                .collect(),
        }
    }
}

/// Un lot qui peut être annulé.
#[derive(Clone, Debug)]
pub struct Batch {
    path: PathBuf,
    /// Nombre de fichiers qui reprendraient leur ancien nom.
    pub count: usize,
    pub when: Option<LocalDateTime>,
}

/// Dossier des journaux.
#[derive(Clone, Debug)]
pub struct Journal {
    folder: PathBuf,
}

impl Journal {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self { folder: folder.into() }
    }

    /// Le lot le plus récent qui reste à annuler. Lit le disque : à appeler
    /// au démarrage et après chaque opération, pas à chaque image.
    pub fn last(&self) -> Option<Batch> {
        self.files().into_iter().rev().find_map(|path| {
            let (when, moves) = replay(&path).ok()?;
            (!moves.is_empty()).then_some(Batch { path, count: moves.len(), when })
        })
    }

    /// Remet les anciens noms, sans rien écraser. Les fichiers qui échouent
    /// restent dans le lot : l'annulation peut être relancée.
    pub fn undo(&self, batch: &Batch, control: &Control) -> Result<Report, Error> {
        let (_, moves) = replay(&batch.path).map_err(|e| journal_error("lire", &e))?;
        let file = reopen(&batch.path).map_err(|e| journal_error("écrire", &e))?;
        let outcomes = run(&moves, &mut Writer { file, broken: false }, control);
        remove_if_done(&batch.path);
        Ok(Report::new(moves, outcomes))
    }

    /// Abandonne un lot : ses fichiers gardent leur nom actuel.
    pub fn forget(&self, batch: &Batch) -> Result<(), Error> {
        std::fs::remove_file(&batch.path).map_err(|e| journal_error("supprimer", &e))
    }

    /// Journaux, du plus ancien au plus récent.
    fn files(&self) -> Vec<PathBuf> {
        let entries = std::fs::read_dir(&self.folder).into_iter().flatten().flatten();
        let mut files: Vec<PathBuf> =
            entries.map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "journal")).collect();
        files.sort();
        files
    }

    fn create(&self) -> io::Result<(PathBuf, File)> {
        std::fs::create_dir_all(&self.folder)?;
        let files = self.files();
        for old in files.iter().take((files.len() + 1).saturating_sub(KEPT)) {
            let _ = std::fs::remove_file(old);
        }
        let now = SystemTime::now();
        let mut millis = now.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
        // Le nouveau lot passe toujours après les autres, même si l'horloge a reculé.
        let latest = files.last().and_then(|p| p.file_stem()?.to_str()?.parse::<u128>().ok());
        millis = millis.max(latest.map_or(0, |l| l + 1));
        loop {
            let path = self.folder.join(format!("{millis:015}.journal"));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    let when = sys::local_time(now).map_or(String::new(), |d| d.exif_text());
                    file.write_all(format!("{HEADER}\n{when}\n").as_bytes())?;
                    return Ok((path, file));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => millis += 1,
                Err(e) => return Err(e),
            }
        }
    }
}

/// Renomme les fichiers d'un aperçu sans erreur. Une réponse `Err` garantit
/// qu'aucun fichier n'a été renommé.
pub fn apply(preview: &Preview, journal: &Journal, control: &Control) -> Result<Report, Error> {
    if !preview.can_apply() {
        return Err(Error("L'aperçu contient des erreurs, ou aucun nom ne change".into()));
    }
    let moves: Vec<Move> = preview
        .items
        .iter()
        .filter(|i| i.changed)
        .map(|i| Move { from: i.path.clone(), to: i.path.with_file_name(&i.new_name) })
        .collect();
    recheck(&moves)?;
    let (path, file) = journal.create().map_err(|e| journal_error("créer", &e))?;
    let outcomes = run(&moves, &mut Writer { file, broken: false }, control);
    remove_if_done(&path);
    Ok(Report::new(moves, outcomes))
}

/// Les dossiers ont pu changer depuis l'aperçu.
fn recheck(moves: &[Move]) -> Result<(), Error> {
    let parent = |p: &Path| p.parent().map(path_key).unwrap_or_default();
    let name = |p: &Path| key(&p.file_name().unwrap_or_default().to_string_lossy());
    let folders = read_folders(moves.iter().filter_map(|m| m.from.parent()));
    let sources: HashSet<String> = moves.iter().map(|m| path_key(&m.from)).collect();
    let mut targets = HashSet::new();
    let mut problems = Vec::new();
    for m in moves {
        let names = &folders[&parent(&m.from)];
        let show = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if !names.contains(&name(&m.from)) {
            problems.push(format!("« {} » est introuvable", show(&m.from)));
        } else if !targets.insert(path_key(&m.to)) {
            problems.push(format!("plusieurs fichiers s'appelleraient « {} »", show(&m.to)));
        } else if names.contains(&name(&m.to)) && !sources.contains(&path_key(&m.to)) {
            problems.push(format!("« {} » existe maintenant", show(&m.to)));
        }
    }
    if problems.is_empty() {
        return Ok(());
    }
    let more = problems.len().saturating_sub(3);
    problems.truncate(3);
    let more = if more > 0 { format!(", et {more} autres problèmes") } else { String::new() };
    Err(Error(format!("Le dossier a changé, aucun fichier n'a été renommé : {}{more}", problems.join(", "))))
}

fn journal_error(verb: &str, e: &io::Error) -> Error {
    Error(format!("Impossible de {verb} le journal d'annulation, aucun fichier n'a été renommé : {}", sys::explain(e)))
}

fn remove_if_done(path: &Path) {
    if replay(path).is_ok_and(|(_, moves)| moves.is_empty()) {
        let _ = std::fs::remove_file(path);
    }
}

/// Ouvre un journal pour le compléter. Si un plantage a coupé la dernière
/// ligne, son résultat est d'abord fixé d'après le disque : l'annulation va
/// déplacer les fichiers, il ne serait plus possible de le retrouver ensuite.
fn reopen(path: &Path) -> io::Result<File> {
    let text = String::from_utf8_lossy(&std::fs::read(path)?).into_owned();
    let mut file = OpenOptions::new().append(true).open(path)?;
    let line = text.rsplit('\n').next().unwrap_or("");
    if !line.is_empty() {
        let mut fields = line.split('\t');
        let end = match (fields.next(), fields.next(), fields.next()) {
            (Some(from), Some(to), Some("")) if happened(&decode(from), &decode(to)) => "ok\n",
            (Some(_), Some(_), Some("")) => "non\n",
            _ => "\n",
        };
        file.write_all(end.as_bytes())?;
    }
    Ok(file)
}

fn happened(from: &Path, to: &Path) -> bool {
    sys::exists(to) && (path_key(from) == path_key(to) || !sys::exists(from))
}

struct Writer {
    file: File,
    /// Une écriture a échoué : ne plus rien renommer.
    broken: bool,
}

impl Log for Writer {
    fn before(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        if self.broken {
            return Err(io::Error::other("écriture impossible"));
        }
        // Écrit d'un bloc et sans tampon : la ligne survit à un plantage.
        let result = self.file.write_all(format!("{}\t{}\t", encode(from), encode(to)).as_bytes());
        self.broken = result.is_err();
        result
    }

    fn after(&mut self, done: bool) {
        self.broken |= self.file.write_all(if done { b"ok\n" } else { b"non\n" }).is_err();
    }
}

/// Renommages qui remettraient les noms de départ.
fn replay(path: &Path) -> io::Result<(Option<LocalDateTime>, Vec<Move>)> {
    let text = String::from_utf8_lossy(&std::fs::read(path)?).into_owned();
    let mut lines = text.split('\n');
    if lines.next() != Some(HEADER) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let when = lines.next().and_then(LocalDateTime::parse);
    // (nom de départ, nom actuel), et position par nom actuel.
    let mut files: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut by_current: HashMap<String, usize> = HashMap::new();
    for line in lines {
        let mut fields = line.split('\t');
        let (Some(from), Some(to), result) = (fields.next(), fields.next(), fields.next()) else { continue };
        // Une ligne sans tabulation finale a été coupée avant le renommage.
        let Some(result) = result else { continue };
        let (from, to) = (decode(from), decode(to));
        let done = match result {
            "ok" => true,
            "non" => false,
            _ => happened(&from, &to),
        };
        if !done {
            continue;
        }
        let i = by_current.remove(&path_key(&from)).unwrap_or_else(|| {
            files.push((from.clone(), from));
            files.len() - 1
        });
        by_current.insert(path_key(&to), i);
        files[i].1 = to;
    }
    let moves = files.into_iter().filter(|(original, current)| original != current);
    Ok((when, moves.map(|(original, current)| Move { from: current, to: original }).collect()))
}

/// Un chemin sur une ligne, sans tabulation.
fn encode(path: &Path) -> String {
    path.to_string_lossy().replace('%', "%25").replace('\t', "%09").replace('\n', "%0A").replace('\r', "%0D")
}

fn decode(text: &str) -> PathBuf {
    text.replace("%0D", "\r").replace("%0A", "\n").replace("%09", "\t").replace("%25", "%").into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_paths() {
        for path in ["C:\\a\\100 %.pdf", "%09\t%\n%250D", "é%0A"] {
            assert_eq!(decode(&encode(Path::new(path))), Path::new(path));
        }
    }

    /// Plantage entre l'écriture de la ligne et celle du résultat.
    #[test]
    fn interrupted_batch_can_be_undone() {
        let dir = tempfile::tempdir().unwrap();
        let p = |n: &str| dir.path().join(n);
        for name in ["b", "c", "e"] {
            std::fs::write(p(name), name).unwrap();
        }
        let line = |a: &str, b: &str, r: &str| format!("{}\t{}{r}", encode(&p(a)), encode(&p(b)));
        let journals = Journal::new(p("journaux"));
        std::fs::create_dir(p("journaux")).unwrap();
        let cases = [
            // « c vers d » n'a pas eu lieu.
            (vec![line("a", "b", "\tok"), line("c", "d", "\t")], vec![("b", "a")]),
            // « x vers e » a eu lieu.
            (vec![line("x", "e", "\t")], vec![("e", "x")]),
            // Ligne coupée.
            (vec![line("a", "b", "\tok"), line("c", "d", "")], vec![("b", "a")]),
        ];
        for (n, (lines, expected)) in cases.into_iter().enumerate() {
            let file = p("journaux").join(format!("{n}.journal"));
            std::fs::write(&file, format!("{HEADER}\n2026:12:22 10:00:00\n{}", lines.join("\n"))).unwrap();
            let (_, moves) = replay(&file).unwrap();
            let moves: Vec<_> = moves.into_iter().map(|m| (m.from, m.to)).collect();
            assert_eq!(moves, expected.iter().map(|(a, b)| (p(a), p(b))).collect::<Vec<_>>());
            let batch = journals.last().unwrap();
            assert_eq!(batch.count, expected.len());
            // L'annulation complète le journal coupé, puis le supprime.
            let report = journals.undo(&batch, &Control::default()).unwrap();
            assert_eq!(report.failed(), 0, "{report:?}");
            assert!(journals.last().is_none() && !file.exists());
            for (current, original) in expected {
                std::fs::rename(p(original), p(current)).unwrap();
            }
        }
    }
}
