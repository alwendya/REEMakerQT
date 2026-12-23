use crate::encode::{TiffWriter, encode, gif};
use crate::ifd::{has_position, update_exif};
use crate::plan::keeps_exif;
use crate::source::{Page, decode_pages, is_truncated, mentions_position};
use crate::{
    Control, Error, ExactMode, Existing, Info, Item, OutputFormat, Plan, Resize, Result, Settings,
    SourceFormat, Status,
};
use fast_image_resize as fir;
use image::codecs::gif::{GifDecoder, Repeat};
use image::metadata::LoopCount;
use image::{AnimationDecoder, DynamicImage, Frame, ImageFormat, Rgba, RgbaImage};
use rayon::prelude::*;
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, PoisonError};

/// Résultat d'un fichier.
#[derive(Clone, Debug)]
pub struct FileResult {
    pub source: PathBuf,
    /// Fichiers écrits ; vide si rien ne l'a été.
    pub outputs: Vec<PathBuf>,
    pub original_size: u64,
    /// Taille totale des fichiers écrits.
    pub new_size: u64,
    pub outcome: Outcome,
    pub notes: Vec<String>,
    /// La position GPS de la photo est dans les fichiers écrits.
    pub gps: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Skipped(String),
    Failed(String),
    Cancelled,
}

/// Résultats, dans l'ordre du plan.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub files: Vec<FileResult>,
}

impl Report {
    pub fn done(&self) -> impl Iterator<Item = &FileResult> {
        self.files.iter().filter(|f| f.outcome == Outcome::Done)
    }

    pub fn failed(&self) -> usize {
        let failed = |f: &&FileResult| matches!(f.outcome, Outcome::Failed(_));
        self.files.iter().filter(failed).count()
    }
}

/// Taille prévue de l'ensemble des images prêtes.
#[derive(Clone, Copy, Debug)]
pub struct Estimate {
    pub original_size: u64,
    pub estimated_size: u64,
    /// Fourchette probable ; égale à l'estimation si toutes les images ont été mesurées.
    pub low: u64,
    pub high: u64,
    /// Images réellement traitées en mémoire.
    pub measured: usize,
    pub total: usize,
}

/// Limite la mémoire : les très grandes images passent l'une après l'autre.
struct Budget {
    free: Mutex<u64>,
    changed: Condvar,
}

/// 100 mégapixels, soit moins d'un gigaoctet pour des photos.
const BUDGET: u64 = 100_000_000;

impl Budget {
    fn new() -> Self {
        Self {
            free: Mutex::new(BUDGET),
            changed: Condvar::new(),
        }
    }

    fn run<T>(&self, item: &Item, work: impl FnOnce() -> T) -> T {
        let area = |s: &(u32, u32)| u64::from(s.0) * u64::from(s.1);
        let before = item.source.info.iter().flat_map(|i| &i.pages);
        let cost = before
            .chain(&item.after)
            .map(area)
            .max()
            .unwrap_or(0)
            .min(BUDGET);
        let free = self.free.lock().unwrap_or_else(PoisonError::into_inner);
        *self
            .changed
            .wait_while(free, |free| *free < cost)
            .unwrap_or_else(PoisonError::into_inner) -= cost;
        let result = work();
        *self.free.lock().unwrap_or_else(PoisonError::into_inner) += cost;
        self.changed.notify_all();
        result
    }
}

/// Traite toutes les images prêtes du plan. L'erreur d'un fichier n'arrête pas les autres. Après
/// une annulation, les fichiers déjà terminés restent.
pub fn run(plan: &Plan, control: &Control) -> Report {
    let counter = control.counter(plan.ready().count());
    let budget = Budget::new();
    let files = plan
        .items
        .par_iter()
        .map(|item| {
            let mut result = FileResult {
                source: item.source.input.path.clone(),
                outputs: Vec::new(),
                original_size: item.source.size,
                new_size: 0,
                outcome: Outcome::Done,
                notes: item.notes.clone(),
                gps: false,
            };
            match &item.status {
                Status::Skipped(reason) => result.outcome = Outcome::Skipped(reason.clone()),
                Status::Refused(reason) => result.outcome = Outcome::Failed(reason.clone()),
                Status::Ready if control.cancelled() => result.outcome = Outcome::Cancelled,
                Status::Ready => {
                    let written = budget.run(item, || {
                        guarded(|| {
                            let done = process(item, &plan.settings)?;
                            if done.copied {
                                result.notes.clear();
                            }
                            result.notes.extend(done.notes);
                            result.gps = done.gps;
                            result.new_size = done.files.iter().map(|f| f.len() as u64).sum();
                            write_all(item, &done.files, plan.settings.existing)
                        })
                    });
                    match written {
                        Ok(()) => result.outputs.clone_from(&item.outputs),
                        Err(reason) => {
                            result.new_size = 0;
                            result.outcome = Outcome::Failed(reason);
                        }
                    }
                    counter.step();
                }
            }
            result
        })
        .collect();
    Report { files }
}

/// Une image inattendue peut faire paniquer un décodeur : le reste du lot doit continuer.
fn guarded<T>(
    work: impl FnOnce() -> std::result::Result<T, String>,
) -> std::result::Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err("image illisible ou abîmée".into()))
}

/// Mesure la taille finale en traitant pour de vrai un échantillon d'images, sans rien écrire.
pub fn estimate(plan: &Plan, control: &Control) -> Result<Estimate> {
    const SAMPLE: usize = 24;
    let mut groups: BTreeMap<String, Vec<(&Item, f64)>> = BTreeMap::new();
    for item in plan.ready() {
        let kind = item.source.info.as_ref().map(|i| format!("{:?}", i.format));
        let entry = groups.entry(kind.unwrap_or_default()).or_default();
        entry.push((item, expected_weight(item)));
    }
    let total = groups.values().map(Vec::len).sum::<usize>();
    // Au moins quatre images par format d'origine, puis selon leur nombre.
    let samples: Vec<_> = groups
        .values_mut()
        .map(|items| {
            items.sort_by(|a, b| a.1.total_cmp(&b.1));
            let share = (SAMPLE * items.len()).div_ceil(total);
            let count = share.max(4).min(items.len());
            // Le milieu de chaque tranche, pour couvrir les petites et les grandes images.
            let pick = |i: usize| items[(2 * i + 1) * items.len() / (2 * count)];
            (0..count).map(pick).collect::<Vec<_>>()
        })
        .collect();
    let counter = control.counter(samples.iter().map(Vec::len).sum());
    let budget = Budget::new();
    let (mut size, mut variance, mut measured) = (0.0, 0.0, 0);
    for (items, sample) in groups.values().zip(&samples) {
        let sizes = sample
            .par_iter()
            .map(|(item, weight)| {
                if control.cancelled() {
                    return Err(Error::Cancelled);
                }
                let done = budget.run(item, || guarded(|| process(item, &plan.settings)));
                counter.step();
                // Une image illisible échouera aussi au traitement : elle ne compte pas.
                Ok(done.map_or((*weight, 0.0), |d| {
                    (*weight, d.files.iter().map(|f| f.len() as f64).sum())
                }))
            })
            .collect::<Result<Vec<_>>>()?;
        let n = sizes.len() as f64;
        let weight: f64 = items.iter().map(|i| i.1).sum();
        let sampled: f64 = sizes.iter().map(|s| s.0).sum();
        let ratio = sizes.iter().map(|s| s.1).sum::<f64>() / sampled.max(1.0);
        size += ratio * weight;
        measured += sizes.len();
        if sizes.len() < items.len() {
            let count = items.len() as f64;
            let spread: f64 = sizes.iter().map(|(w, s)| (s - ratio * w).powi(2)).sum();
            variance += count * count * (1.0 - n / count) * spread / (n - 1.0) / n;
        }
    }
    let margin = 2.0 * variance.sqrt();
    Ok(Estimate {
        original_size: plan.ready().map(|i| i.source.size).sum(),
        estimated_size: size.round() as u64,
        low: (size - margin).max(0.0).round() as u64,
        high: (size + margin).round() as u64,
        measured,
        total,
    })
}

/// Grandeur à peu près proportionnelle à la taille finale. Le poids d'origine reflète le détail de
/// l'image, sauf en BMP où seul le nombre de pixels compte.
fn expected_weight(item: &Item) -> f64 {
    let area = |pages: &[(u32, u32)]| -> f64 {
        let one = |p: &(u32, u32)| f64::from(p.0) * f64::from(p.1);
        pages.iter().map(one).sum()
    };
    let Ok(info) = &item.source.info else {
        return 0.0;
    };
    let after = area(&item.after);
    if info.format == SourceFormat::Bmp || item.format == ImageFormat::Bmp {
        after
    } else {
        item.source.size as f64 * after / area(&info.pages)
    }
}

/// Vrai si l'image peut être recopiée telle quelle : même format sans perte, même taille.
pub(crate) fn is_untouched(info: &Info, format: ImageFormat, settings: &Settings) -> bool {
    settings.format == OutputFormat::Keep
        && info.format.writable() == Some(format)
        && settings.keep_metadata
        && info.upright
        && !matches!(format, ImageFormat::Jpeg)
        && (format != ImageFormat::WebP || info.animated)
        && info.pages.iter().all(|&p| settings.target_size(p) == p)
}

/// Vrai si l'original est repris quand le réencodage ne gagne rien.
pub(crate) fn may_copy(info: &Info, item: &Item, settings: &Settings) -> bool {
    info.format.writable() == Some(item.format)
        && info.upright
        && settings.keep_metadata
        && item.after == info.pages
}

/// Place disponible dans un segment JPEG.
const MAX_EXIF: usize = 65_533 - 6;

struct Processed {
    files: Vec<Vec<u8>>,
    notes: Vec<String>,
    /// L'original est repris tel quel : rien de ce que le plan annonçait n'est perdu.
    copied: bool,
    gps: bool,
}

fn process(item: &Item, settings: &Settings) -> std::result::Result<Processed, String> {
    let info = item.source.info.as_ref().map_err(Clone::clone)?;
    let mut data = std::fs::read(&item.source.input.path).map_err(|e| e.to_string())?;
    let mut notes = Vec::new();
    if is_untouched(info, item.format, settings) {
        return Ok(Processed {
            gps: info.gps || mentions_position(&data),
            files: vec![data],
            notes,
            copied: true,
        });
    }
    if is_truncated(info.format, &data) {
        notes.push("fichier incomplet : le bas de l'image peut manquer".into());
    }
    if info.animated && info.format == SourceFormat::Gif && item.format == ImageFormat::Gif {
        let files = vec![animated_gif(&data, item.after[0], settings)?];
        return Ok(Processed {
            files,
            notes,
            copied: false,
            gps: false,
        });
    }

    let mut gps = false;
    let mut files = Vec::new();
    let mut tiff_data = Vec::new();
    let mut tiff = match item.format {
        ImageFormat::Tiff => Some(TiffWriter::new(&mut tiff_data)?),
        _ => None,
    };
    // La lecture d'un TIFF modifie ses octets en mémoire : la copie éventuelle part de ceux d'origine.
    let original = may_copy(info, item, settings).then(|| data.clone());
    let mut sizes = item.after.iter();
    decode_pages(info.format, &mut data, |page| {
        let size = *sizes
            .next()
            .ok_or("le fichier a changé depuis son inspection")?;
        let mut page = transform(page, size, settings)?;
        if item.format == ImageFormat::Jpeg && page.exif.take_if(|e| e.len() > MAX_EXIF).is_some() {
            notes.push("données EXIF trop volumineuses pour un JPEG, non gardées".into());
        }
        gps |= keeps_exif(item.format) && page.exif.as_deref().is_some_and(has_position);
        match &mut tiff {
            Some(tiff) => tiff.add(page)?,
            None => files.push(encode(
                page,
                item.format,
                settings.quality,
                settings.background,
            )?),
        }
        Ok(())
    })?;
    if tiff.is_some() {
        files.push(tiff_data);
    }

    // Réencoder un JPEG déjà léger le dégraderait sans rien gagner.
    let mut copied = false;
    if let Some(original) = original
        && files[0].len() as f64 > original.len() as f64 * 0.95
    {
        notes.push("aucun gain : copie de l'original".into());
        gps = info.gps || mentions_position(&original);
        files = vec![original];
        copied = true;
    }
    Ok(Processed {
        files,
        notes,
        copied,
        gps,
    })
}

fn transform(
    mut page: Page,
    size: (u32, u32),
    settings: &Settings,
) -> std::result::Result<Page, String> {
    page.image = resize(page.image, size, settings)?;
    page.exif = page.exif.filter(|_| settings.keep_metadata);
    if let Some(exif) = &mut page.exif {
        update_exif(exif, size);
    }
    Ok(page)
}

fn resize(
    image: DynamicImage,
    (width, height): (u32, u32),
    settings: &Settings,
) -> std::result::Result<DynamicImage, String> {
    if (image.width(), image.height()) == (width, height) {
        return Ok(image);
    }
    let mode = match settings.resize {
        Resize::Exact { mode, .. } => mode,
        _ => ExactMode::Stretch,
    };
    let mut options = fir::ResizeOptions::new();
    let mut inner = (width, height);
    match mode {
        ExactMode::Stretch => {}
        ExactMode::Crop => options = options.fit_into_destination(None),
        ExactMode::Pad => {
            let (w, h) = (f64::from(image.width()), f64::from(image.height()));
            let scale = (f64::from(width) / w).min(f64::from(height) / h);
            let side = |v: f64, max: u32| ((v * scale).round() as u32).clamp(1, max);
            inner = (side(w, width), side(h, height));
        }
    }
    let mut out = DynamicImage::new(inner.0, inner.1, image.color());
    fir::Resizer::new()
        .resize(&image, &mut out, &options)
        .map_err(|e| format!("échec du redimensionnement ({e})"))?;
    if inner == (width, height) {
        return Ok(out);
    }
    let [r, g, b] = settings.background;
    let (x, y) = ((width - inner.0) / 2, (height - inner.1) / 2);
    let canvas = RgbaImage::from_pixel(width, height, Rgba([r, g, b, 255]));
    let mut canvas = DynamicImage::from(canvas);
    image::imageops::replace(&mut canvas, &out, x.into(), y.into());
    let gray = !out.color().has_color() && r == g && g == b;
    Ok(match (gray, out.color().has_alpha()) {
        (true, false) => canvas.into_luma8().into(),
        (true, true) => canvas.into_luma_alpha8().into(),
        (false, false) => canvas.into_rgb8().into(),
        (false, true) => canvas,
    })
}

fn animated_gif(
    data: &[u8],
    size: (u32, u32),
    settings: &Settings,
) -> std::result::Result<Vec<u8>, String> {
    let unreadable = |_: image::ImageError| "image illisible ou abîmée".to_string();
    let decoder = GifDecoder::new(Cursor::new(data)).map_err(unreadable)?;
    let repeat = match decoder.loop_count() {
        LoopCount::Infinite => Repeat::Infinite,
        LoopCount::Finite(n) => Repeat::Finite(u16::try_from(n.get()).unwrap_or(u16::MAX)),
    };
    let frames = decoder.into_frames().map(|frame| {
        let frame = frame.map_err(unreadable)?;
        let delay = frame.delay();
        let image = resize(frame.into_buffer().into(), size, settings)?;
        Ok(Frame::from_parts(image.into_rgba8(), 0, 0, delay))
    });
    let mut out = Vec::new();
    gif(&mut out, Some(repeat), frames)?;
    Ok(out)
}

fn write_all(
    item: &Item,
    files: &[Vec<u8>],
    existing: Existing,
) -> std::result::Result<(), String> {
    if files.len() != item.outputs.len() {
        return Err("le fichier a changé depuis son inspection".into());
    }
    let replace = item.replaces_source() || existing == Existing::Overwrite;
    for (done, (path, data)) in item.outputs.iter().zip(files).enumerate() {
        let written = if replace {
            write_over(path, data)
        } else {
            write_new(path, data)
        };
        if let Err(e) = written {
            if !replace {
                for path in &item.outputs[..done] {
                    let _ = std::fs::remove_file(path);
                }
            }
            return Err(format!("{} : {e}", path.display()));
        }
    }
    Ok(())
}

fn create_parent(path: &Path) -> std::io::Result<()> {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => std::fs::create_dir_all(parent),
        _ => Ok(()),
    }
}

/// Écrit un fichier qui ne doit pas exister, même s'il est apparu depuis la préparation du plan.
fn write_new(path: &Path, data: &[u8]) -> std::io::Result<()> {
    create_parent(path)?;
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let written = file.write_all(data);
    drop(file);
    if written.is_err() {
        let _ = std::fs::remove_file(path);
    }
    written
}

/// Écrit à côté puis remplace d'un coup : une coupure ne laisse jamais un fichier à moitié écrit.
fn write_over(path: &Path, data: &[u8]) -> std::io::Result<()> {
    create_parent(path)?;
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(format!(".{}.tmp", std::process::id()));
    let temporary = path.with_file_name(name);
    write_new(&temporary, data)?;
    let renamed = std::fs::rename(&temporary, path);
    if renamed.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    renamed
}
