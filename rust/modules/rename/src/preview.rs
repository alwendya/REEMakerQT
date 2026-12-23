//! Calcul des nouveaux noms et des problèmes, sans accès au disque.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::SystemTime;

use crate::actions::{self, Action, Counter, Step, Target};
use crate::list::{FileEntry, FileList};
use crate::names::{self, key, path_key, utf16_len};
use crate::sys;
use crate::template::{self, Context, Part, When};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    /// Empêche de renommer le lot.
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub severity: Severity,
    pub message: String,
}

/// Un fichier coché de la liste.
#[derive(Clone, Debug)]
pub struct Item {
    /// Position dans `FileList::files`.
    pub index: usize,
    pub path: PathBuf,
    pub old_name: String,
    pub new_name: String,
    pub changed: bool,
    pub issue: Option<Issue>,
}

/// Remarque sur une règle entière.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    /// Position dans la liste des règles.
    pub step: usize,
    pub error: bool,
    pub message: String,
}

#[derive(Clone, Debug, Default)]
pub struct Preview {
    pub items: Vec<Item>,
    pub notes: Vec<Note>,
}

impl Preview {
    /// Nombre de fichiers dont le nom change.
    pub fn changed(&self) -> usize {
        self.items.iter().filter(|i| i.changed).count()
    }

    /// Nombre de fichiers en erreur.
    pub fn errors(&self) -> usize {
        self.items.iter().filter(|i| i.issue.as_ref().is_some_and(|i| i.severity == Severity::Error)).count()
    }

    pub fn can_apply(&self) -> bool {
        self.changed() > 0 && self.errors() == 0 && !self.notes.iter().any(|n| n.error)
    }
}

/// Une règle utilise la date de prise de vue : appeler
/// `FileList::read_photo_dates` avant l'aperçu.
pub fn needs_photo_dates(steps: &[Step]) -> bool {
    steps.iter().filter(|s| s.enabled).any(|s| match &s.action {
        Action::Insert { template, .. } | Action::Format { template, .. } => template::parse(template)
            .is_ok_and(|parts| parts.iter().any(|p| matches!(p, Part::Date(When::Photo, _)))),
        _ => false,
    })
}

/// Règle prête à servir : modèles et expressions déjà analysés.
enum Ready<'a> {
    Template { parts: Vec<Part>, counter: &'a Counter, insert: Option<(usize, bool)> },
    Lines(Vec<&'a str>),
    #[cfg(feature = "regex")]
    Regex(regex_lite::Regex, String),
    Plain(&'a Action),
}

fn prepare(action: &Action) -> Result<Ready<'_>, String> {
    Ok(match action {
        Action::Insert { template, at, from_end, counter } => {
            Ready::Template { parts: template::parse(template)?, counter, insert: Some((*at, *from_end)) }
        }
        Action::Format { template, counter } => {
            Ready::Template { parts: template::parse(template)?, counter, insert: None }
        }
        Action::List { text } => {
            let mut lines: Vec<&str> = text.lines().map(str::trim).collect();
            while lines.last().is_some_and(|l| l.is_empty()) {
                lines.pop();
            }
            Ready::Lines(lines)
        }
        #[cfg(feature = "regex")]
        Action::Regex { pattern, with, case_sensitive } => {
            let regex = regex_lite::RegexBuilder::new(pattern)
                .case_insensitive(!case_sensitive)
                .build()
                .map_err(|e| format!("Expression régulière incorrecte ({e})"))?;
            Ready::Regex(regex, actions::regex_replacement(with))
        }
        other => Ready::Plain(other),
    })
}

/// Calcule les nouveaux noms des fichiers cochés.
pub fn preview(list: &FileList, steps: &[Step]) -> Preview {
    let files: Vec<(usize, &FileEntry)> = list.files.iter().enumerate().filter(|(_, f)| f.selected).collect();
    let mut notes = Vec::new();
    let mut ready = Vec::new();
    for (step, s) in steps.iter().enumerate().filter(|(_, s)| s.enabled) {
        match prepare(&s.action) {
            Ok(r) => {
                if let Ready::Lines(lines) = &r {
                    if !lines.is_empty() && lines.len() != files.len() {
                        let message = format!("Noms dans la liste : {}, fichiers cochés : {}", lines.len(), files.len());
                        notes.push(Note { step, error: false, message });
                    }
                }
                ready.push((s.target, r));
            }
            Err(message) => notes.push(Note { step, error: true, message }),
        }
    }

    let today = sys::local_time(SystemTime::now());
    let mut per_folder: HashMap<String, usize> = HashMap::new();
    let mut folder_keys = Vec::with_capacity(files.len());
    let mut items: Vec<Item> = Vec::with_capacity(files.len());
    for (rank, &(index, file)) in files.iter().enumerate() {
        let folder_key = path_key(file.folder());
        let folder_rank = per_folder.entry(folder_key.clone()).or_default();
        let (new_name, issue) = match new_name(file, rank, *folder_rank, today, &ready) {
            Ok(name) => (name, None),
            Err(message) => (file.name.clone(), Some(Issue { severity: Severity::Error, message })),
        };
        *folder_rank += 1;
        folder_keys.push(folder_key);
        items.push(Item {
            index,
            path: file.path.clone(),
            old_name: file.name.clone(),
            changed: new_name != file.name,
            new_name,
            issue,
        });
    }

    check(&mut items, &folder_keys, list);
    Preview { items, notes }
}

fn new_name(
    file: &FileEntry,
    index: usize,
    folder_index: usize,
    today: Option<crate::LocalDateTime>,
    steps: &[(Target, Ready)],
) -> Result<String, String> {
    let (origin, ext) = names::split(&file.name);
    let (mut stem, mut ext) = (origin.to_string(), ext.map(str::to_string));
    for (target, step) in steps {
        if let Ready::Plain(Action::Extension { extension, append }) = step {
            let new = extension.trim().trim_start_matches('.');
            if *append {
                if !new.is_empty() {
                    stem = join(&stem, ext.as_deref());
                    ext = Some(new.to_string());
                }
            } else {
                ext = (!new.is_empty()).then(|| new.to_string());
            }
            continue;
        }
        let run = |text: &str| {
            let cx = Context {
                file,
                name: &stem,
                origin,
                ext: ext.as_deref().unwrap_or(""),
                index,
                folder_index,
                today,
            };
            transform(step, text, *target, &cx)
        };
        match target {
            Target::Name => stem = run(&stem)?,
            Target::Extension => {
                let new = run(ext.as_deref().unwrap_or(""))?;
                ext = (!new.is_empty()).then_some(new);
            }
            Target::Both => {
                let whole = run(&join(&stem, ext.as_deref()))?;
                let (s, e) = names::split(&whole);
                (stem, ext) = (s.to_string(), e.map(str::to_string));
            }
        }
    }
    Ok(join(&stem, ext.as_deref()))
}

fn join(stem: &str, ext: Option<&str>) -> String {
    match ext {
        Some(ext) => format!("{stem}.{ext}"),
        None => stem.to_string(),
    }
}

fn transform(step: &Ready, text: &str, target: Target, cx: &Context) -> Result<String, String> {
    Ok(match step {
        Ready::Template { parts, counter, insert } => {
            let rendered = template::render(parts, counter, cx)?;
            match insert {
                Some((at, from_end)) => actions::insert(text, &rendered, *at, *from_end),
                None => rendered,
            }
        }
        Ready::Lines(lines) => match lines.get(cx.index) {
            None | Some(&"") => text.to_string(),
            Some(&line) => match names::split(line) {
                // Liste écrite avec les extensions : ne pas les doubler.
                (stem, Some(ext)) if target == Target::Name && key(ext) == key(cx.ext) => stem.to_string(),
                _ => line.to_string(),
            },
        },
        #[cfg(feature = "regex")]
        Ready::Regex(regex, with) => {
            if regex.as_str().is_empty() {
                text.to_string()
            } else {
                regex.replace_all(text, with.as_str()).into_owned()
            }
        }
        Ready::Plain(action) => match action {
            Action::Replace { find, with, all, case_sensitive } => {
                actions::replace(text, find, with, *all, *case_sensitive)
            }
            Action::Delete { from, count, from_end } => actions::delete(text, *from, *count, *from_end),
            Action::Move { from, count, to } => actions::shift(text, *from, *count, *to),
            Action::Case { mode, keep_rest } => actions::case(text, *mode, *keep_rest),
            Action::Cleanup { spaces, underscores, accents, forbidden } => {
                actions::cleanup(text, *spaces, *underscores, *accents, *forbidden)
            }
            _ => text.to_string(),
        },
    })
}

/// Au-delà, beaucoup de programmes Windows n'ouvrent plus le fichier.
const MAX_PATH: usize = 259;

fn check(items: &mut [Item], folder_keys: &[String], list: &FileList) {
    // Noms libérés par le lot, et nombre de fichiers qui veulent chaque nom.
    let mut freed: HashSet<(&str, String)> = HashSet::new();
    let mut wanted: HashMap<(&str, String), usize> = HashMap::new();
    for (item, folder) in items.iter().zip(folder_keys).filter(|(i, _)| i.changed) {
        let (old, new) = (key(&item.old_name), key(&item.new_name));
        if old != new {
            freed.insert((folder, old));
        }
        *wanted.entry((folder, new)).or_default() += 1;
    }
    for (item, folder) in items.iter_mut().zip(folder_keys).filter(|(i, _)| i.changed) {
        let new = key(&item.new_name);
        let same_file = new == key(&item.old_name);
        let present = list.folders.get(folder).is_some_and(|names| names.contains(&new));
        let place = (folder.as_str(), new);
        let folder_len = item.path.parent().map_or(0, |p| utf16_len(&p.to_string_lossy()) + 1);
        let len = folder_len + utf16_len(&item.new_name);
        let error = |message: String| Some(Issue { severity: Severity::Error, message });
        let warning = |message: String| Some(Issue { severity: Severity::Warning, message });

        let (old_ext, new_ext) = (names::split(&item.old_name).1, names::split(&item.new_name).1);
        item.issue = if let Some(message) = names::forbidden(&item.new_name) {
            error(message)
        } else if wanted[&place] > 1 {
            error("Plusieurs fichiers auraient ce nom".into())
        } else if present && !same_file && !freed.contains(&place) {
            error("Un fichier porte déjà ce nom dans le dossier".into())
        } else if len > MAX_PATH && len > folder_len + utf16_len(&item.old_name) {
            error(format!("Chemin trop long ({len} caractères, {MAX_PATH} au plus)"))
        } else if len > MAX_PATH {
            warning(format!("Chemin encore trop long ({len} caractères)"))
        } else if old_ext.map(key) != new_ext.map(key) {
            let show = |e: Option<&str>| e.map_or("aucune".to_string(), |e| format!(".{e}"));
            warning(format!("L'extension change ({} vers {})", show(old_ext), show(new_ext)))
        } else {
            None
        };
    }
}
