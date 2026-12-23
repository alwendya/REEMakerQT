//! Rendu des pages en images PNG ou JPEG.

use crate::{Control, Error, Result, fonts, jpeg};
use hayro::hayro_syntax::{DecryptionError, LoadPdfError, Pdf};
use hayro::vello_cpu::color::palette::css::{TRANSPARENT, WHITE};
use hayro::vello_cpu::peniko::ImageAlphaType;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use jpeg_encoder::ColorType;
use rayon::prelude::*;
use std::fs;
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

/// Au-delà, une page demanderait plus de 1,6 Go de mémoire.
const MAX_PIXELS: u64 = 400_000_000;
/// Pixels rendus en même temps, toutes pages confondues.
const PARALLEL_PIXELS: u64 = 200_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFormat {
    /// `transparent` : pas de fond blanc sous la page.
    Png { transparent: bool },
    /// `quality` : de 1 à 100.
    Jpeg { quality: u8 },
}

impl ImageFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png { .. } => "png",
            Self::Jpeg { .. } => "jpg",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExportOptions {
    /// Résolution en points par pouce.
    pub dpi: f32,
    pub format: ImageFormat,
    /// Dessiner aussi les annotations et les champs de formulaire.
    pub annotations: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            dpi: 150.0,
            format: ImageFormat::Png { transparent: false },
            annotations: true,
        }
    }
}

impl ExportOptions {
    fn validate(&self) -> Result<()> {
        if !(1.0..=2400.0).contains(&self.dpi) {
            return Err(Error::Settings(
                "la résolution doit être entre 1 et 2400 ppp".into(),
            ));
        }
        if let ImageFormat::Jpeg { quality } = self.format
            && !(1..=100).contains(&quality)
        {
            return Err(Error::Settings(
                "la qualité doit être entre 1 et 100".into(),
            ));
        }
        Ok(())
    }
}

/// Pages à traiter, numérotées à partir de 1.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PageSelection {
    #[default]
    All,
    /// Intervalles bornes comprises ; une fin absente va jusqu'à la dernière page.
    Ranges(Vec<(usize, Option<usize>)>),
}

impl PageSelection {
    /// Lit une sélection comme `1-3,5,8-`. Une chaîne vide désigne toutes les pages.
    pub fn parse(text: &str) -> Result<Self> {
        if text.trim().is_empty() {
            return Ok(Self::All);
        }
        let invalid = || Error::PageSelection(text.to_owned());
        let number = |s: &str| match s.trim().parse::<usize>() {
            Ok(n) if n > 0 => Ok(n),
            _ => Err(invalid()),
        };
        let mut ranges = Vec::new();
        for part in text.split([',', ';']) {
            let range = match part.split_once('-') {
                None => {
                    let n = number(part)?;
                    (n, Some(n))
                }
                Some((a, b)) => {
                    let start = if a.trim().is_empty() { 1 } else { number(a)? };
                    let end = if b.trim().is_empty() {
                        if a.trim().is_empty() {
                            return Err(invalid());
                        }
                        None
                    } else {
                        Some(number(b)?)
                    };
                    (start, end)
                }
            };
            if range.1.is_some_and(|end| end < range.0) {
                return Err(invalid());
            }
            ranges.push(range);
        }
        Ok(Self::Ranges(ranges))
    }

    /// Numéros de pages choisis, triés et sans doublon.
    pub fn resolve(&self, count: usize) -> Result<Vec<usize>> {
        let Self::Ranges(ranges) = self else {
            return Ok((1..=count).collect());
        };
        let mut pages = std::collections::BTreeSet::new();
        for &(start, end) in ranges {
            let end = end.unwrap_or(count);
            if let Some(page) = [start, end].into_iter().find(|&p| p == 0 || p > count) {
                return Err(Error::PageOutOfRange { page, count });
            }
            pages.extend(start..=end);
        }
        Ok(pages.into_iter().collect())
    }
}

/// PDF ouvert pour le rendu.
pub struct PageRenderer {
    pdf: Pdf,
}

impl PageRenderer {
    pub fn open(path: impl AsRef<Path>, password: Option<&str>) -> Result<Self> {
        let path = path.as_ref();
        Self::from_bytes(fs::read(path).map_err(|e| Error::file(path, e))?, password)
    }

    pub fn from_bytes(data: Vec<u8>, password: Option<&str>) -> Result<Self> {
        let load = AssertUnwindSafe(|| Pdf::new_with_password(data, password.unwrap_or("")));
        match catch_unwind(load) {
            Ok(Ok(pdf)) => Ok(Self { pdf }),
            Ok(Err(LoadPdfError::Decryption(DecryptionError::PasswordProtected))) => {
                Err(Error::Password)
            }
            Ok(Err(e)) => Err(Error::InvalidPdf(e.to_string())),
            Err(_) => Err(Error::InvalidPdf("structure inattendue".into())),
        }
    }

    pub fn page_count(&self) -> usize {
        self.pdf.pages().len()
    }

    /// Taille en pixels de l'image d'une page (numérotée à partir de 1).
    pub fn pixel_size(&self, page: usize, dpi: f32) -> Result<(u32, u32)> {
        let pages = self.pdf.pages();
        let p = page
            .checked_sub(1)
            .and_then(|i| pages.get(i))
            .ok_or(Error::PageOutOfRange {
                page,
                count: pages.len(),
            })?;
        let (w, h) = p.render_dimensions();
        let px = |points: f32| ((f64::from(points) * f64::from(dpi) / 72.0).round() as u64).max(1);
        let (width, height) = (px(w), px(h));
        let side = u64::from(u16::MAX);
        if width > side || height > side || width * height > MAX_PIXELS {
            return Err(Error::PageTooLarge {
                page,
                width,
                height,
            });
        }
        Ok((width as u32, height as u32))
    }

    /// Rend une page (numérotée à partir de 1) et renvoie le fichier image encodé.
    pub fn render(&self, page: usize, options: &ExportOptions) -> Result<Vec<u8>> {
        options.validate()?;
        let (width, height) = self.pixel_size(page, options.dpi)?;
        let draw = AssertUnwindSafe(|| {
            let page = &self.pdf.pages()[page - 1];
            let (w, h) = page.render_dimensions();
            let transparent = options.format == ImageFormat::Png { transparent: true };
            // Le rendu tronque la taille : la petite marge garantit le nombre de pixels voulu.
            let settings = PixmapSettings {
                x_scale: (width as f32 + 0.05) / w,
                y_scale: (height as f32 + 0.05) / h,
                bg_color: if transparent { TRANSPARENT } else { WHITE },
            };
            hayro::render(
                page,
                &RenderCache::new(),
                &fonts::interpreter_settings(options.annotations),
                &RenderSettings::default(),
                &settings,
            )
        });
        let pixmap = catch_unwind(draw).map_err(|_| Error::Render(page))?;
        let (w, h) = (pixmap.width(), pixmap.height());
        let rgba = pixmap.take_rgba8(ImageAlphaType::Alpha);
        match options.format {
            ImageFormat::Png { transparent } => encode_png(rgba, w, h, options.dpi, transparent),
            ImageFormat::Jpeg { quality } => {
                let dpi = options.dpi.round() as u16;
                jpeg::encode(&rgba, (w, h), ColorType::Rgba, quality, Some(dpi))
            }
        }
    }

    /// Exporte les pages choisies sous la forme `prefixe_001.png` et renvoie les fichiers créés.
    ///
    /// Un fichier déjà présent n'est remplacé que si `overwrite` est vrai.
    pub fn export(
        &self,
        selection: &PageSelection,
        options: &ExportOptions,
        dir: impl AsRef<Path>,
        prefix: &str,
        overwrite: bool,
        control: &Control<'_>,
    ) -> Result<Vec<PathBuf>> {
        options.validate()?;
        let dir = dir.as_ref();
        let pages = selection.resolve(self.page_count())?;
        let digits = self.page_count().to_string().len().max(3);
        let mut jobs = Vec::with_capacity(pages.len());
        let mut largest = 1;
        for page in pages {
            let (w, h) = self.pixel_size(page, options.dpi)?;
            largest = largest.max(u64::from(w) * u64::from(h));
            let name = format!("{prefix}_{page:0digits$}.{}", options.format.extension());
            jobs.push((page, dir.join(name)));
        }
        if !overwrite && let Some((_, path)) = jobs.iter().find(|(_, p)| p.exists()) {
            return Err(Error::Exists(path.clone()));
        }
        fs::create_dir_all(dir).map_err(|e| Error::file(dir, e))?;

        let threads = (PARALLEL_PIXELS / largest).clamp(1, rayon::current_num_threads() as u64);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads as usize)
            .build()
            .map_err(|e| Error::Settings(e.to_string()))?;
        let counter = control.counter(jobs.len());
        pool.install(|| {
            jobs.into_par_iter()
                .map(|(page, path)| {
                    control.check()?;
                    let data = self.render(page, options)?;
                    let mut open = fs::OpenOptions::new();
                    open.write(true);
                    if overwrite {
                        open.create(true).truncate(true);
                    } else {
                        open.create_new(true);
                    }
                    open.open(&path)
                        .and_then(|mut f| f.write_all(&data))
                        .map_err(|e| Error::file(&path, e))?;
                    counter.step();
                    Ok(path)
                })
                .collect()
        })
    }
}

fn drop_alpha(rgba: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(rgba.len() / 4 * 3);
    for px in rgba.chunks_exact(4) {
        rgb.extend_from_slice(&px[..3]);
    }
    rgb
}

fn encode_png(rgba: Vec<u8>, w: u16, h: u16, dpi: f32, transparent: bool) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, w.into(), h.into());
    let ppm = (f64::from(dpi) / 0.0254).round() as u32;
    encoder.set_pixel_dims(Some(png::PixelDimensions {
        xppu: ppm,
        yppu: ppm,
        unit: png::Unit::Meter,
    }));
    encoder.set_depth(png::BitDepth::Eight);
    let data = if transparent {
        encoder.set_color(png::ColorType::Rgba);
        rgba
    } else {
        encoder.set_color(png::ColorType::Rgb);
        drop_alpha(&rgba)
    };
    let fail = |e: png::EncodingError| Error::Encode(e.to_string());
    let mut writer = encoder.write_header().map_err(fail)?;
    writer.write_image_data(&data).map_err(fail)?;
    writer.finish().map_err(fail)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_selection() {
        let pages = |s: &str| PageSelection::parse(s).and_then(|p| p.resolve(10));
        assert_eq!(pages("").unwrap().len(), 10);
        assert_eq!(pages("1-3, 5,8-").unwrap(), [1, 2, 3, 5, 8, 9, 10]);
        assert_eq!(pages("-2;2").unwrap(), [1, 2]);
        for bad in ["0", "3-1", "a", "1,,2", "-"] {
            assert!(matches!(pages(bad), Err(Error::PageSelection(_))), "{bad}");
        }
        assert!(matches!(
            pages("9-12"),
            Err(Error::PageOutOfRange { page: 12, .. })
        ));
        assert!(matches!(
            pages("11-"),
            Err(Error::PageOutOfRange { page: 11, .. })
        ));
    }
}
