//! La liste des fichiers à renommer et les noms présents dans leurs dossiers.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs::Metadata;
use std::path::{Path, PathBuf};

use crate::names::{key, natural_cmp, path_key};
use crate::{exif, sys, Control, Error, LocalDateTime, Report};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhotoDate {
    NotRead,
    Missing,
    Date(LocalDateTime),
}

#[derive(Clone, Debug)]
pub struct FileEntry {
    /// Chemin complet.
    pub path: PathBuf,
    pub name: String,
    /// Décoché, le fichier garde son nom et ne compte pas dans la numérotation.
    pub selected: bool,
    pub size: u64,
    pub modified: Option<LocalDateTime>,
    pub created: Option<LocalDateTime>,
    pub photo: PhotoDate,
}

impl FileEntry {
    /// Lit les informations d'un fichier, sauf la date de prise de vue.
    pub fn read(path: &Path) -> std::io::Result<Self> {
        let path = sys::absolute(path)?;
        let meta = std::fs::metadata(&path)?;
        Self::new(path, &meta).ok_or_else(|| std::io::Error::other("nom illisible"))
    }

    /// Rien si le nom n'est pas de l'Unicode valide.
    fn new(path: PathBuf, meta: &Metadata) -> Option<Self> {
        Some(Self {
            name: path.file_name()?.to_str()?.to_string(),
            selected: true,
            size: meta.len(),
            modified: meta.modified().ok().and_then(sys::local_time),
            created: meta.created().ok().and_then(sys::local_time),
            photo: PhotoDate::NotRead,
            path,
        })
    }

    pub fn folder(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new(""))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortBy {
    Name,
    Folder,
    Modified,
    Created,
    Size,
}

impl SortBy {
    /// À égalité, noms dans l'ordre de l'Explorateur.
    pub fn compare(self, a: &FileEntry, b: &FileEntry) -> Ordering {
        let names = || natural_cmp(&a.name, &b.name);
        let folders = || natural_cmp(&a.folder().to_string_lossy(), &b.folder().to_string_lossy());
        match self {
            Self::Name => names().then_with(folders),
            Self::Folder => folders().then_with(names),
            Self::Modified => a.modified.cmp(&b.modified).then_with(names),
            Self::Created => a.created.cmp(&b.created).then_with(names),
            Self::Size => a.size.cmp(&b.size).then_with(names),
        }
    }
}

/// Résultat d'un ajout.
#[derive(Clone, Debug, Default)]
pub struct Added {
    pub count: usize,
    /// Fichiers ou dossiers qui n'ont pas pu être lus.
    pub errors: Vec<String>,
}

/// Clés des noms présents, par clé de dossier.
pub(crate) type Folders = HashMap<String, HashSet<String>>;

#[derive(Clone, Debug, Default)]
pub struct FileList {
    pub files: Vec<FileEntry>,
    pub(crate) folders: Folders,
}

impl FileList {
    /// Ajoute des fichiers, ou ceux que contiennent des dossiers. Un fichier
    /// déjà dans la liste n'est pas ajouté deux fois. Les fichiers cachés et
    /// système des dossiers sont ignorés.
    pub fn add(&mut self, paths: &[PathBuf], recursive: bool, control: &Control) -> Result<Added, Error> {
        let mut added = Added::default();
        let mut known: HashSet<String> = self.files.iter().map(|f| path_key(&f.path)).collect();
        let mut new = Vec::new();
        for path in paths {
            let loaded = sys::absolute(path).and_then(|p| Ok((std::fs::metadata(&p)?, p)));
            match loaded {
                Ok((meta, path)) if meta.is_dir() => {
                    scan(&path, recursive, control, &mut known, &mut new, &mut added)?;
                }
                Ok((meta, path)) => push(path, &meta, &mut known, &mut new, &mut added),
                Err(e) => added.errors.push(format!("{} : {}", path.display(), sys::explain(&e))),
            }
        }
        added.count = new.len();
        self.files.append(&mut new);
        self.refresh();
        Ok(added)
    }

    /// Relit les noms présents dans les dossiers de la liste.
    pub fn refresh(&mut self) {
        self.folders = read_folders(self.files.iter().map(FileEntry::folder));
    }

    /// Lit la date de prise de vue des photos qui ne l'ont pas encore été.
    /// Un arrêt demandé laisse le reste à lire.
    pub fn read_photo_dates(&mut self, control: &Control) {
        let total = self.files.len();
        for (done, file) in self.files.iter_mut().enumerate() {
            if control.cancelled() {
                return;
            }
            if file.photo == PhotoDate::NotRead {
                file.photo = exif::photo_date(&file.path).map_or(PhotoDate::Missing, PhotoDate::Date);
            }
            control.report(done + 1, total);
        }
    }

    /// Tri stable, noms à égalité dans l'ordre de l'Explorateur.
    pub fn sort(&mut self, by: SortBy, descending: bool) {
        self.files.sort_by(|a, b| {
            let order = by.compare(a, b);
            if descending { order.reverse() } else { order }
        });
    }

    /// Reprend les nouveaux noms après un renommage ou une annulation.
    pub fn follow(&mut self, report: &Report) {
        let moved: HashMap<String, &PathBuf> = report
            .results
            .iter()
            .filter(|r| r.current != r.from)
            .map(|r| (path_key(&r.from), &r.current))
            .collect();
        for file in &mut self.files {
            if let Some(path) = moved.get(&path_key(&file.path)) {
                file.name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                file.path = path.to_path_buf();
            }
        }
        self.refresh();
    }
}

pub(crate) fn read_folders<'a>(folders: impl Iterator<Item = &'a Path>) -> Folders {
    let mut out = Folders::new();
    let mut last = None;
    for folder in folders {
        // Les fichiers d'un même dossier se suivent presque toujours.
        if last == Some(folder) {
            continue;
        }
        last = Some(folder);
        out.entry(path_key(folder)).or_insert_with(|| {
            // Dossier illisible : le renommage refusera de toute façon d'écraser.
            let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
            entries.map(|e| key(&e.file_name().to_string_lossy())).collect()
        });
    }
    out
}

fn scan(
    folder: &Path,
    recursive: bool,
    control: &Control,
    known: &mut HashSet<String>,
    new: &mut Vec<FileEntry>,
    added: &mut Added,
) -> Result<(), Error> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) => {
            added.errors.push(format!("{} : {}", folder.display(), sys::explain(&e)));
            return Ok(());
        }
    };
    let mut found: Vec<_> = entries.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e)).collect();
    found.sort_by(|a, b| natural_cmp(&a.0, &b.0));
    let mut folders = Vec::new();
    for (_, entry) in found {
        if control.cancelled() {
            return Err(Error("Arrêté".into()));
        }
        // Ces informations ne suivent pas les liens : pas de boucle possible.
        let Ok(meta) = entry.metadata() else { continue };
        if hidden(&meta) {
            continue;
        }
        if meta.is_dir() {
            folders.push(entry.path());
        } else if meta.is_file() {
            push(entry.path(), &meta, known, new, added);
            control.report(new.len(), 0);
        }
    }
    if recursive {
        for folder in folders {
            scan(&folder, true, control, known, new, added)?;
        }
    }
    Ok(())
}

fn push(path: PathBuf, meta: &Metadata, known: &mut HashSet<String>, new: &mut Vec<FileEntry>, added: &mut Added) {
    let shown = path.display().to_string();
    let Some(entry) = FileEntry::new(path, meta) else {
        added.errors.push(format!("{shown} : nom illisible"));
        return;
    };
    if known.insert(path_key(&entry.path)) {
        new.push(entry);
    }
}

#[cfg(windows)]
fn hidden(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 2;
    const SYSTEM: u32 = 4;
    meta.file_attributes() & (HIDDEN | SYSTEM) != 0
}

#[cfg(not(windows))]
fn hidden(_: &Metadata) -> bool {
    false
}
