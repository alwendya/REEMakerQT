use crate::source::key;
use crate::{
    Destination, Error, Existing, Info, OutputFormat, Result, Settings, Source, SourceFormat,
};
use file_rename::{Counter, FileEntry, Template};
use image::ImageFormat;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Ce qui sera fait, fichier par fichier. Rien n'est encore écrit.
#[derive(Clone, Debug)]
pub struct Plan {
    pub items: Vec<Item>,
    pub(crate) settings: Settings,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub source: Source,
    /// Fichiers à écrire : un seul, ou un par page pour un TIFF converti dans un autre format.
    pub outputs: Vec<PathBuf>,
    /// Format de sortie.
    pub format: ImageFormat,
    /// Dimensions de chaque page après traitement.
    pub after: Vec<(u32, u32)>,
    pub status: Status,
    /// Ce que la conversion fait perdre, à montrer à l'utilisateur.
    pub notes: Vec<String>,
    /// L'image produite gardera la position GPS de la photo.
    pub gps: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Ready,
    /// Laissé de côté à cause d'un réglage, avec la raison.
    Skipped(String),
    /// Impossible à traiter, avec la raison.
    Refused(String),
}

impl Item {
    pub fn is_ready(&self) -> bool {
        self.status == Status::Ready
    }

    pub(crate) fn replaces_source(&self) -> bool {
        self.outputs.first() == Some(&self.source.input.path)
    }
}

impl Plan {
    /// Images qui seront traitées.
    pub fn ready(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|i| i.is_ready())
    }
}

/// Prévoit la sortie de chaque fichier. Rapide : seuls les noms déjà pris sont cherchés sur le disque.
pub fn plan(sources: &[Source], settings: &Settings) -> Result<Plan> {
    settings.check()?;
    let mut names = Names {
        originals: sources.iter().map(|s| key(&s.input.path)).collect(),
        taken: HashSet::new(),
        existing: settings.existing,
    };
    let template = match &settings.rename {
        Some(rule) if settings.destination != Destination::ReplaceOriginals => {
            let template = Template::parse(&rule.template).map_err(|e| Error::Settings(e.0))?;
            Some((template, &rule.counter))
        }
        _ => None,
    };
    let mut items: Vec<_> = sources.iter().map(|s| prepare(s, settings)).collect();
    let mut stems = stems(&items, template.as_ref()).into_iter();
    for item in items.iter_mut().filter(|i| i.is_ready()) {
        let stem = stems.next().unwrap_or_else(|| Err("nom illisible".into()));
        match stem.and_then(|stem| assign(item, &stem, settings, &mut names)) {
            Ok(Some(outputs)) => item.outputs = outputs,
            Ok(None) => item.status = Status::Skipped("le fichier de sortie existe déjà".into()),
            Err(reason) => item.status = Status::Refused(reason),
        }
    }
    Ok(Plan {
        items,
        settings: settings.clone(),
    })
}

/// Tout sauf les noms de sortie.
fn prepare(source: &Source, settings: &Settings) -> Item {
    let mut item = Item {
        source: source.clone(),
        outputs: Vec::new(),
        format: ImageFormat::Jpeg,
        after: Vec::new(),
        status: Status::Ready,
        notes: Vec::new(),
        gps: false,
    };
    let info = match &source.info {
        Ok(info) => info,
        Err(reason) => {
            item.status = Status::Refused(reason.clone());
            return item;
        }
    };
    item.format = settings.target_format(info.format);
    item.after = info
        .pages
        .iter()
        .map(|&p| settings.target_size(p))
        .collect();
    item.notes = notes(info, item.format, settings);
    let copied = crate::run::is_untouched(info, item.format, settings)
        || crate::run::may_copy(info, &item, settings);
    item.gps = settings.keep_metadata
        && (info.gps && keeps_exif(item.format) || copied && (info.gps || info.gps_in_copy));
    if let Some(reason) = refusal(&item) {
        item.status = Status::Refused(reason);
    } else if inside_output(source, settings) {
        item.status = Status::Skipped("déjà dans le dossier de sortie".into());
    }
    item
}

/// Nom de chaque image prête, sans extension ni suffixe.
fn stems(
    items: &[Item],
    template: Option<&(Template, &Counter)>,
) -> Vec<std::result::Result<String, String>> {
    let ready = items.iter().filter(|i| i.is_ready());
    let Some((template, counter)) = template else {
        let stem = |i: &Item| {
            i.source
                .input
                .path
                .file_stem()
                .map(|s| s.to_string_lossy().into())
        };
        return ready
            .map(|i| stem(i).ok_or("nom illisible".into()))
            .collect();
    };
    let entries: Vec<_> = ready.map(|i| i.source.entry.as_ref()).collect();
    let known: Vec<_> = entries.iter().copied().flatten().collect();
    let mut named = template.stems(&known, counter).into_iter();
    let unreadable = || Err("nom illisible".to_string());
    let next = |e: &Option<_>| e.and_then(|_: &FileEntry| named.next());
    entries
        .iter()
        .map(next)
        .map(|n| n.unwrap_or_else(unreadable))
        .collect()
}

/// Fichiers à écrire pour une image ; `None` s'ils existent et doivent être laissés.
fn assign(
    item: &Item,
    stem: &str,
    settings: &Settings,
    names: &mut Names,
) -> std::result::Result<Option<Vec<PathBuf>>, String> {
    let source = &item.source;
    let path = &source.input.path;
    let extension = extension(path, item.format);
    let same_extension = path.extension().is_some_and(|e| *e == *extension);
    let replace = settings.destination == Destination::ReplaceOriginals;
    if replace && same_extension {
        names.taken.insert(key(path));
        return Ok(Some(vec![path.clone()]));
    }
    let suffix = if replace { "" } else { &settings.suffix };
    let stem = format!("{stem}{suffix}");
    if settings.rename.is_some()
        && !replace
        && let Some(problem) = file_rename::name_problem(&format!("{stem}.{extension}"))
    {
        return Err(problem);
    }
    let count = if item.format == ImageFormat::Tiff {
        1
    } else {
        item.after.len()
    };
    Ok(names.choose(&folder(source, settings), &stem, &extension, count))
}

fn folder(source: &Source, settings: &Settings) -> PathBuf {
    let parent = source.input.path.parent().unwrap_or(Path::new(""));
    match &settings.destination {
        Destination::Folder(folder) => {
            let root = source.input.root.as_deref();
            let sub = root.and_then(|r| parent.strip_prefix(r).ok());
            sub.filter(|s| !s.as_os_str().is_empty())
                .map_or_else(|| folder.clone(), |s| folder.join(s))
        }
        _ => parent.to_owned(),
    }
}

/// Vrai pour un fichier trouvé en parcourant un dossier qui contient le dossier de sortie :
/// c'est le résultat d'un traitement précédent.
fn inside_output(source: &Source, settings: &Settings) -> bool {
    let (Destination::Folder(output), Some(root)) = (&settings.destination, &source.input.root)
    else {
        return false;
    };
    let full = |p: &Path| std::fs::canonicalize(p).ok();
    let (Some(output), Some(root), Some(path)) =
        (full(output), full(root), full(&source.input.path))
    else {
        return false;
    };
    output != root && output.starts_with(&root) && path.starts_with(&output)
}

fn refusal(item: &Item) -> Option<String> {
    const MAX_PIXELS: u64 = 1 << 29;
    let max_side = match item.format {
        ImageFormat::Jpeg | ImageFormat::Gif => 65_535,
        ImageFormat::WebP => 16_383,
        _ => u32::MAX,
    };
    if item.format == ImageFormat::WebP && !cfg!(feature = "webp") {
        return Some(
            "cette version ne sait pas écrire le WebP ; choisissez un autre format".into(),
        );
    }
    item.after.iter().find_map(|&(w, h)| {
        if w.max(h) > max_side {
            Some(format!(
                "{w} x {h} pixels : ce format s'arrête à {max_side} pixels de côté"
            ))
        } else if u64::from(w) * u64::from(h) > MAX_PIXELS {
            Some(format!("{w} x {h} pixels : c'est trop grand"))
        } else {
            None
        }
    })
}

/// Formats où les données EXIF sont écrites.
pub(crate) fn keeps_exif(format: ImageFormat) -> bool {
    matches!(format, ImageFormat::Jpeg | ImageFormat::Png)
}

fn notes(info: &Info, format: ImageFormat, settings: &Settings) -> Vec<String> {
    let mut notes = Vec::new();
    if crate::run::is_untouched(info, format, settings) {
        return notes;
    }
    if info.animated && !(info.format == SourceFormat::Gif && format == ImageFormat::Gif) {
        notes.push("image animée : seule la première image est gardée".into());
    }
    if info.format == SourceFormat::Heic && settings.format == OutputFormat::Keep {
        notes.push("le HEIC ne peut qu'être lu : écrit en JPEG".into());
    }
    if info.hdr {
        notes.push("photo HDR : luminosité et couleurs approchées".into());
    }
    if info.cmyk {
        notes.push("couleurs d'imprimerie (CMJN) converties en RVB, teintes approchées".into());
    }
    if info.pages.len() > 1 && format != ImageFormat::Tiff {
        notes.push(format!("{} pages : un fichier par page", info.pages.len()));
    }
    notes
}

/// Garde l'extension d'origine si elle convient au format : « .JPG » reste « .JPG ».
fn extension(path: &Path, format: ImageFormat) -> String {
    let (usual, accepted): (_, &[&str]) = match format {
        ImageFormat::Png => ("png", &["png"]),
        ImageFormat::Tiff => ("tif", &["tif", "tiff"]),
        ImageFormat::Bmp => ("bmp", &["bmp"]),
        ImageFormat::Gif => ("gif", &["gif"]),
        ImageFormat::WebP => ("webp", &["webp"]),
        _ => ("jpg", &["jpg", "jpeg", "jpe", "jfif"]),
    };
    path.extension()
        .and_then(|e| e.to_str())
        .filter(|e| accepted.iter().any(|a| e.eq_ignore_ascii_case(a)))
        .unwrap_or(usual)
        .to_owned()
}

struct Names {
    /// Images du lot, que l'on n'écrase pas.
    originals: HashSet<String>,
    /// Noms déjà attribués à une autre image du lot.
    taken: HashSet<String>,
    existing: Existing,
}

impl Names {
    fn choose(
        &mut self,
        folder: &Path,
        stem: &str,
        extension: &str,
        count: usize,
    ) -> Option<Vec<PathBuf>> {
        let digits = count.to_string().len();
        let mut attempt = 0;
        loop {
            let base = match attempt {
                0 => stem.to_owned(),
                n => format!("{stem} ({n})"),
            };
            let paths: Vec<_> = (1..=count)
                .map(|page| match count {
                    1 => folder.join(format!("{base}.{extension}")),
                    _ => folder.join(format!("{base}-p{page:0digits$}.{extension}")),
                })
                .collect();
            let keys: Vec<_> = paths.iter().map(|p| key(p)).collect();
            let reserved = keys
                .iter()
                .any(|k| self.originals.contains(k) || self.taken.contains(k));
            let exists = !reserved && paths.iter().any(|p| p.symlink_metadata().is_ok());
            if exists && self.existing == Existing::Skip {
                return None;
            }
            if !reserved && (!exists || self.existing == Existing::Overwrite) {
                self.taken.extend(keys);
                return Some(paths);
            }
            attempt += 1;
        }
    }
}
