//! Lecture des images : recherche des fichiers, inspection et décodage.

use crate::ifd::{Tiff, has_position};
use crate::{Control, Error, Result};
use file_rename::{FileEntry, LocalDateTime, PhotoDate, SortBy};
use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
use image::metadata::Orientation;
use image::{
    AnimationDecoder, DynamicImage, ExtendedColorType, ImageDecoder, ImageFormat, Limits, Rgb,
    RgbImage,
};
use rayon::prelude::*;
use std::collections::HashSet;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

/// Extensions cherchées dans les dossiers. Le format réel est ensuite lu dans le fichier.
pub const EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "tif", "tiff", "bmp", "gif", "webp", "heic", "heif", "hif",
];

/// Un fichier à traiter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input {
    pub path: PathBuf,
    /// Dossier d'entrée où il a été trouvé ; `None` s'il a été désigné lui-même.
    pub root: Option<PathBuf>,
}

/// Fichiers trouvés par [`collect`].
#[derive(Clone, Debug, Default)]
pub struct Collected {
    pub inputs: Vec<Input>,
    /// Fichiers désignés un par un, mais dont l'extension n'est pas prise en charge.
    pub ignored: Vec<PathBuf>,
    /// Chemins introuvables ou dossiers illisibles, avec la raison.
    pub errors: Vec<(PathBuf, String)>,
}

/// Un fichier inspecté, sans avoir décodé ses pixels.
#[derive(Clone, Debug)]
pub struct Source {
    pub input: Input,
    /// Taille du fichier en octets.
    pub size: u64,
    pub info: std::result::Result<Info, String>,
    /// Nom, dossier et dates, pour les modèles de noms.
    pub(crate) entry: Option<FileEntry>,
}

/// Format d'un fichier d'origine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SourceFormat {
    Jpeg,
    Png,
    Tiff,
    Bmp,
    Gif,
    WebP,
    /// Photos d'iPhone et de certains appareils. En lecture seulement.
    Heic,
}

impl SourceFormat {
    /// Le même format en écriture, s'il existe.
    pub fn writable(self) -> Option<ImageFormat> {
        Some(match self {
            Self::Jpeg => ImageFormat::Jpeg,
            Self::Png => ImageFormat::Png,
            Self::Tiff => ImageFormat::Tiff,
            Self::Bmp => ImageFormat::Bmp,
            Self::Gif => ImageFormat::Gif,
            Self::WebP => ImageFormat::WebP,
            Self::Heic => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Info {
    pub format: SourceFormat,
    /// Dimensions de chaque page, une fois l'image redressée. Une seule page, sauf en TIFF.
    pub pages: Vec<(u32, u32)>,
    pub animated: bool,
    pub(crate) upright: bool,
    pub(crate) cmyk: bool,
    pub(crate) hdr: bool,
    pub(crate) taken: Option<LocalDateTime>,
    /// Position GPS dans les données EXIF, que l'on sait reprendre.
    pub(crate) gps: bool,
    /// Position GPS dans le fichier, sous une forme que seule une copie garde.
    pub(crate) gps_in_copy: bool,
}

/// Page décodée et redressée.
pub(crate) struct Page {
    pub image: DynamicImage,
    pub icc: Option<Vec<u8>>,
    pub exif: Option<Vec<u8>>,
    pub dpi: Option<f64>,
}

pub(crate) fn has_image_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Clé pour comparer deux chemins, même si le fichier n'existe pas encore. La casse est ignorée,
/// comme sous Windows.
pub(crate) fn key(path: &Path) -> String {
    let full = std::fs::canonicalize(path).ok().or_else(|| {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        let parent = std::fs::canonicalize(parent.unwrap_or(Path::new("."))).ok()?;
        Some(parent.join(path.file_name()?))
    });
    full.or_else(|| std::path::absolute(path).ok())
        .as_deref()
        .unwrap_or(path)
        .to_string_lossy()
        .to_lowercase()
}

/// Cherche les images parmi des fichiers et des dossiers, sans doublon et triées par dossier.
pub fn collect(paths: &[PathBuf], recursive: bool) -> Collected {
    let mut found = Collected::default();
    let mut seen = HashSet::new();
    for path in paths {
        if path.is_dir() {
            walk(path, path, recursive, &mut found, &mut seen);
        } else if !path.exists() {
            found
                .errors
                .push((path.clone(), "fichier introuvable".into()));
        } else if !has_image_extension(path) {
            found.ignored.push(path.clone());
        } else if seen.insert(key(path)) {
            found.inputs.push(Input {
                path: path.clone(),
                root: None,
            });
        }
    }
    found
}

fn walk(
    root: &Path,
    folder: &Path,
    recursive: bool,
    found: &mut Collected,
    seen: &mut HashSet<String>,
) {
    let entries =
        match std::fs::read_dir(folder).and_then(Iterator::collect::<std::io::Result<Vec<_>>>) {
            Ok(entries) => entries,
            Err(e) => return found.errors.push((folder.to_owned(), e.to_string())),
        };
    let mut paths: Vec<_> = entries
        .iter()
        // Un lien vers un dossier n'est pas suivi : il pourrait former une boucle.
        .filter_map(|e| Some((e.path(), e.file_type().ok()?.is_dir())))
        .collect();
    paths.sort_by(|(a, a_dir), (b, b_dir)| {
        let names = || file_rename::natural_cmp(&a.to_string_lossy(), &b.to_string_lossy());
        a_dir.cmp(b_dir).then_with(names)
    });
    for (path, is_dir) in paths {
        if is_dir {
            if recursive {
                walk(root, &path, recursive, found, seen);
            }
        } else if has_image_extension(&path) && path.is_file() && seen.insert(key(&path)) {
            found.inputs.push(Input {
                path,
                root: Some(root.to_owned()),
            });
        }
    }
}

/// Lit le format et les dimensions de chaque fichier. Un fichier illisible n'arrête pas les autres.
/// À faire une seule fois : le résultat sert à autant de [`plan`](crate::plan) que nécessaire.
pub fn inspect(inputs: &[Input], control: &Control) -> Result<Vec<Source>> {
    let counter = control.counter(inputs.len());
    inputs
        .par_iter()
        .map(|input| {
            if control.cancelled() {
                return Err(Error::Cancelled);
            }
            let info = inspect_file(&input.path);
            let taken = info.as_ref().ok().and_then(|i| i.taken);
            let entry = FileEntry::read(&input.path).ok().map(|entry| FileEntry {
                photo: taken.map_or(PhotoDate::Missing, PhotoDate::Date),
                ..entry
            });
            let source = Source {
                input: input.clone(),
                size: std::fs::metadata(&input.path).map_or(0, |m| m.len()),
                info,
                entry,
            };
            counter.step();
            Ok(source)
        })
        .collect()
}

/// Trie les fichiers, ce qui fixe l'ordre de la numérotation. Les noms suivent l'ordre de
/// l'Explorateur : 2 avant 10.
pub fn sort(sources: &mut [Source], by: SortBy, descending: bool) {
    sources.sort_by(|a, b| {
        let order = match (&a.entry, &b.entry) {
            (Some(a), Some(b)) => by.compare(a, b),
            (a, b) => b.is_some().cmp(&a.is_some()),
        };
        if descending { order.reverse() } else { order }
    });
}

/// Début de fichier lu à l'inspection.
const HEAD: usize = 256 * 1024;

/// Position GPS d'un TIFF, ou de données XMP. Celle des données EXIF est lue avec elles.
pub(crate) fn mentions_position(data: &[u8]) -> bool {
    has_position(data) || data.windows(11).any(|w| w == b"GPSLatitude")
}

fn inspect_file(path: &Path) -> std::result::Result<Info, String> {
    // Le début d'un JPEG suffit en général : c'est ce qui rend l'inspection d'un dossier rapide.
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut data = Vec::new();
    file.by_ref()
        .take(HEAD as u64)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if image::guess_format(&data).is_ok_and(|f| f == ImageFormat::Jpeg)
        && let Ok(info) = inspect_data(&mut data)
    {
        return Ok(info);
    }
    file.read_to_end(&mut data).map_err(|e| e.to_string())?;
    inspect_data(&mut data)
}

pub(crate) fn detect(data: &[u8]) -> std::result::Result<SourceFormat, String> {
    // HEIC et AVIF partagent la même enveloppe ; la marque qui suit « ftyp » les distingue.
    if data.get(4..8) == Some(b"ftyp") {
        return match data.get(8..12) {
            Some(b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" | b"mif1" | b"msf1") => {
                Ok(SourceFormat::Heic)
            }
            Some(b"avif" | b"avis") => Err("format AVIF, non pris en charge".into()),
            _ => Err("ce n'est pas une image d'un format pris en charge".into()),
        };
    }
    Ok(match image::guess_format(data) {
        Ok(ImageFormat::Jpeg) => SourceFormat::Jpeg,
        Ok(ImageFormat::Png) => SourceFormat::Png,
        Ok(ImageFormat::Tiff) => SourceFormat::Tiff,
        Ok(ImageFormat::Bmp) => SourceFormat::Bmp,
        Ok(ImageFormat::Gif) => SourceFormat::Gif,
        Ok(ImageFormat::WebP) => SourceFormat::WebP,
        _ if data.is_empty() => return Err("fichier vide".into()),
        _ => return Err("ce n'est pas une image d'un format pris en charge".into()),
    })
}

fn inspect_data(data: &mut [u8]) -> std::result::Result<Info, String> {
    let source = detect(data)?;
    let mut info = Info {
        format: source,
        pages: Vec::new(),
        animated: false,
        upright: true,
        cmyk: false,
        hdr: false,
        taken: None,
        gps: false,
        gps_in_copy: mentions_position(&data[..data.len().min(HEAD)]),
    };
    let Some(format) = source.writable() else {
        let header = crate::heic::inspect(data)?;
        info.pages.push(header.size);
        info.hdr = header.hdr;
        info.taken = header.exif.as_deref().and_then(LocalDateTime::from_exif);
        info.gps = header.exif.as_deref().is_some_and(has_position);
        return Ok(info);
    };
    info.animated = match format {
        ImageFormat::Gif => GifDecoder::new(Cursor::new(&*data))
            .is_ok_and(|d| d.into_frames().take(2).filter(|f| f.is_ok()).count() == 2),
        ImageFormat::Png => {
            PngDecoder::new(Cursor::new(&*data)).is_ok_and(|d| d.is_apng().unwrap_or(false))
        }
        ImageFormat::WebP => WebPDecoder::new(Cursor::new(&*data)).is_ok_and(|d| d.has_animation()),
        _ => false,
    };
    for ifd in page_offsets(format, data) {
        let (decoder, meta) = open_page(format, data, ifd)?;
        let (w, h) = decoder.dimensions();
        if w == 0 || h == 0 {
            return Err("image vide".into());
        }
        info.upright &= meta.orientation == Orientation::NoTransforms;
        info.cmyk |= meta.cmyk;
        info.taken = info
            .taken
            .or_else(|| LocalDateTime::from_exif(meta.exif.as_deref()?));
        info.gps |= meta.exif.as_deref().is_some_and(has_position);
        info.pages.push(if swaps_sides(meta.orientation) {
            (h, w)
        } else {
            (w, h)
        });
    }
    Ok(info)
}

fn swaps_sides(o: Orientation) -> bool {
    matches!(
        o,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

/// Adresse de chaque page d'un TIFF, sans les vignettes ; `None` pour l'unique page des autres.
fn page_offsets(format: ImageFormat, data: &[u8]) -> Vec<Option<usize>> {
    const NEW_SUBFILE_TYPE: u16 = 254;
    let Some(tiff) = Tiff::parse(data).filter(|_| format == ImageFormat::Tiff) else {
        return vec![None];
    };
    let all = tiff.chain(data);
    let is_page = |&ifd: &usize| tiff.integer(data, ifd, NEW_SUBFILE_TYPE).unwrap_or(0) & 1 == 0;
    let pages: Vec<_> = all.iter().copied().filter(is_page).map(Some).collect();
    if pages.is_empty() { vec![None] } else { pages }
}

/// Palette d'un TIFF de 8 bits, que le décodeur refuse. L'image est alors déclarée en gris, pour en
/// lire les numéros de couleur.
fn take_palette(tiff: Tiff, data: &mut [u8], ifd: usize) -> Option<Vec<[u8; 3]>> {
    const BITS: u16 = 258;
    const PHOTOMETRIC: u16 = 262;
    const COLOR_MAP: u16 = 320;
    let palette = tiff.integer(data, ifd, PHOTOMETRIC) == Some(3);
    if !palette || tiff.integer(data, ifd, BITS) != Some(8) {
        return None;
    }
    let map = tiff.shorts(data, ifd, COLOR_MAP, 3 * 256)?;
    tiff.set_integer(data, ifd, PHOTOMETRIC, 1);
    let level = |i: usize| (map[i] >> 8) as u8;
    Some(
        (0..256)
            .map(|i| [level(i), level(i + 256), level(i + 512)])
            .collect(),
    )
}

struct Meta {
    palette: Option<Vec<[u8; 3]>>,
    icc: Option<Vec<u8>>,
    exif: Option<Vec<u8>>,
    orientation: Orientation,
    dpi: Option<f64>,
    cmyk: bool,
}

type BoxedDecoder<'a> = Box<dyn ImageDecoder + 'a>;

fn open_page(
    format: ImageFormat,
    data: &mut [u8],
    ifd: Option<usize>,
) -> std::result::Result<(BoxedDecoder<'_>, Meta), String> {
    let tiff = Tiff::parse(data).zip(ifd);
    let palette = tiff.and_then(|(tiff, ifd)| {
        tiff.set_first(data, ifd);
        take_palette(tiff, data, ifd)
    });
    let data = &*data;
    let mut reader = image::ImageReader::with_format(Cursor::new(data), format);
    reader.limits(limits());
    let mut decoder = reader.into_decoder().map_err(describe)?;
    let icc = decoder.icc_profile().ok().flatten();
    let exif = decoder.exif_metadata().ok().flatten();
    let orientation = match tiff {
        Some((tiff, ifd)) => tiff
            .integer(data, ifd, 274)
            .and_then(|v| Orientation::from_exif(v as u8)),
        None => exif.as_deref().and_then(Orientation::from_exif_chunk),
    };
    let dpi = match tiff {
        Some((tiff, ifd)) => tiff.dpi(data, ifd),
        None => stored_dpi(format, data).or_else(|| exif_dpi(exif.as_deref()?)),
    };
    let cmyk = match format {
        ImageFormat::Jpeg => jpeg_components(data) == Some(4),
        _ => matches!(
            decoder.original_color_type(),
            ExtendedColorType::Cmyk8 | ExtendedColorType::Cmyk16
        ),
    };
    let meta = Meta {
        palette,
        icc,
        exif,
        orientation: orientation.unwrap_or(Orientation::NoTransforms),
        dpi: dpi.filter(plausible_dpi),
        cmyk,
    };
    Ok((Box::new(decoder), meta))
}

fn plausible_dpi(dpi: &f64) -> bool {
    (1.0..=65_535.0).contains(dpi)
}

pub(crate) fn exif_dpi(exif: &[u8]) -> Option<f64> {
    let tiff = Tiff::parse(exif)?;
    tiff.dpi(exif, tiff.first(exif)?).filter(plausible_dpi)
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_alloc = Some(4 << 30);
    limits
}

fn describe(e: image::ImageError) -> String {
    match e {
        image::ImageError::Unsupported(_) => "variante de ce format non prise en charge",
        image::ImageError::Limits(_) => "image trop grande",
        _ => "image illisible ou abîmée",
    }
    .into()
}

/// Segments d'un JPEG avant les données : marqueur et contenu.
fn jpeg_segments(data: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut at = 2;
    std::iter::from_fn(move || {
        while data.get(at..at + 2)? == [0xFF, 0xFF] {
            at += 1;
        }
        let &[0xFF, marker, high, low] = data.get(at..at + 4)? else {
            return None;
        };
        let end = at + 2 + usize::from(u16::from_be_bytes([high, low]));
        let body = data.get(at + 4..end)?;
        at = end;
        (marker != 0xDA).then_some((marker, body))
    })
}

fn jpeg_components(data: &[u8]) -> Option<u8> {
    jpeg_segments(data)
        .find(|(m, _)| matches!(m, 0xC0..=0xCF) && !matches!(m, 0xC4 | 0xC8 | 0xCC))
        .and_then(|(_, body)| body.get(5).copied())
}

/// Un JPEG coupé (copie interrompue) se décode quand même, avec le bas de l'image en gris.
pub(crate) fn is_truncated(format: SourceFormat, data: &[u8]) -> bool {
    let last = |marker| data.windows(2).rposition(|w| w == [0xFF, marker]);
    format == SourceFormat::Jpeg && last(0xD9) < last(0xDA)
}

/// Résolution inscrite dans l'en-tête, en points par pouce.
fn stored_dpi(format: ImageFormat, data: &[u8]) -> Option<f64> {
    const PER_METER: f64 = 0.0254;
    match format {
        ImageFormat::Jpeg => {
            let (_, body) =
                jpeg_segments(data).find(|(m, b)| *m == 0xE0 && b.starts_with(b"JFIF\0"))?;
            let density = f64::from(u16::from_be_bytes(body.get(8..10)?.try_into().ok()?));
            match body[7] {
                1 => Some(density),
                2 => Some(density * 2.54),
                _ => None,
            }
        }
        ImageFormat::Png => {
            let mut at = 8;
            loop {
                let len = u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize;
                match data.get(at + 4..at + 8)? {
                    b"pHYs" if *data.get(at + 16)? == 1 => {
                        let v = u32::from_be_bytes(data.get(at + 8..at + 12)?.try_into().ok()?);
                        return Some(f64::from(v) * PER_METER);
                    }
                    b"pHYs" | b"IDAT" => return None,
                    _ => at = at.checked_add(len)?.checked_add(12)?,
                }
            }
        }
        ImageFormat::Bmp => {
            let v = u32::from_le_bytes(data.get(38..42)?.try_into().ok()?);
            Some(f64::from(v) * PER_METER)
        }
        _ => None,
    }
}

/// Décode et redresse chaque page, l'une après l'autre.
pub(crate) fn decode_pages(
    format: SourceFormat,
    data: &mut [u8],
    mut each: impl FnMut(Page) -> std::result::Result<(), String>,
) -> std::result::Result<(), String> {
    let Some(format) = format.writable() else {
        return each(crate::heic::decode(data)?);
    };
    for ifd in page_offsets(format, data) {
        let (decoder, meta) = open_page(format, data, ifd)?;
        let mut image = DynamicImage::from_decoder(decoder).map_err(describe)?;
        if let Some(palette) = &meta.palette {
            let indices = image.to_luma8();
            image = RgbImage::from_fn(image.width(), image.height(), |x, y| {
                Rgb(palette[usize::from(indices[(x, y)][0])])
            })
            .into();
        }
        image.apply_orientation(meta.orientation);
        each(Page {
            image,
            icc: meta.icc,
            exif: meta.exif,
            dpi: meta.dpi,
        })?;
    }
    Ok(())
}
