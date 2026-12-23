use crate::{Error, Result, SourceFormat};
use file_rename::Counter;
use image::ImageFormat;
use std::path::PathBuf;

/// Nouvelle taille des images. Les dimensions sont celles de l'image redressée.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Resize {
    #[default]
    None,
    /// Pourcentage des dimensions d'origine ; agrandit au-delà de 100.
    Percent(f32),
    /// Longueur du plus grand côté, que l'image soit en portrait ou en paysage.
    LongEdge(u32),
    /// Tient dans ce cadre, proportions gardées. Au moins une des deux dimensions.
    Fit {
        width: Option<u32>,
        height: Option<u32>,
    },
    /// Dimensions exactes, même s'il faut agrandir.
    Exact {
        width: u32,
        height: u32,
        mode: ExactMode,
    },
}

/// Que faire quand les proportions demandées ne sont pas celles de l'image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ExactMode {
    /// Couper ce qui dépasse, en gardant le centre.
    #[default]
    Crop,
    /// Ajouter des bandes de la couleur de fond.
    Pad,
    /// Déformer.
    Stretch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum OutputFormat {
    /// Celui de chaque fichier d'origine ; JPEG pour une photo HEIC.
    #[default]
    Keep,
    Jpeg,
    Png,
    Tiff,
    Bmp,
    Gif,
    /// Sans perte si la qualité est 100.
    #[cfg(feature = "webp")]
    Webp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    /// Dans ce dossier, en y reproduisant les sous-dossiers des dossiers d'entrée.
    Folder(PathBuf),
    /// À côté de chaque original.
    SameFolder,
    /// À la place de l'original. Si le format change, le nouveau fichier est écrit à côté et
    /// l'original reste.
    ReplaceOriginals,
}

/// Que faire si un fichier du même nom existe déjà.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Existing {
    /// Écrire sous un nom libre : « photo (1).jpg ».
    #[default]
    Rename,
    /// Ne pas traiter l'image.
    Skip,
    /// Remplacer ce fichier. Une image d'origine du lot n'est jamais remplacée ainsi.
    Overwrite,
}

/// Reconstruit les noms, comme la règle « Numéroter ou reconstruire le nom » de l'onglet Renommer.
#[derive(Clone, Debug, PartialEq)]
pub struct NameRule {
    /// Modèle avec les balises de [`TAGS`](crate::TAGS), par exemple `{nom} - {num}`.
    pub template: String,
    /// La numérotation suit l'ordre des sources données à [`plan`](crate::plan). Les images
    /// refusées ou ignorées d'avance ne prennent pas de numéro.
    pub counter: Counter,
}

impl Default for NameRule {
    fn default() -> Self {
        Self {
            template: "{nom} - {num}".into(),
            counter: Counter::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub resize: Resize,
    /// Laisse `LongEdge` et `Fit` agrandir les images trop petites.
    pub allow_upscale: bool,
    pub format: OutputFormat,
    /// Qualité JPEG et WebP, de 1 à 100.
    pub quality: u8,
    /// Couleur des bandes de `Pad`, et du fond quand le format n'a pas de transparence.
    pub background: [u8; 3],
    /// Garde les données EXIF (date, appareil, position GPS) si le format le permet : JPEG et PNG.
    pub keep_metadata: bool,
    pub destination: Destination,
    /// Nouveau nom, sans extension. `None` garde celui d'origine. Sans effet avec
    /// `ReplaceOriginals`.
    pub rename: Option<NameRule>,
    /// Ajouté au nom, avant l'extension. Sans effet avec `ReplaceOriginals`.
    pub suffix: String,
    pub existing: Existing,
}

impl Settings {
    pub fn new(destination: Destination) -> Self {
        Self {
            resize: Resize::None,
            allow_upscale: false,
            format: OutputFormat::Keep,
            quality: 85,
            background: [255; 3],
            keep_metadata: true,
            destination,
            rename: None,
            suffix: String::new(),
            existing: Existing::Rename,
        }
    }

    pub(crate) fn check(&self) -> Result<()> {
        let bad = |message: &str| Err(Error::Settings(message.into()));
        if !(1..=100).contains(&self.quality) {
            return bad("la qualité va de 1 à 100");
        }
        if self
            .suffix
            .contains(|c: char| c.is_control() || r#"\/:*?"<>|"#.contains(c))
        {
            return bad("le suffixe contient un caractère interdit dans un nom de fichier");
        }
        match self.resize {
            Resize::Percent(p) if !(p.is_finite() && p > 0.0) => {
                bad("le pourcentage doit être supérieur à 0")
            }
            Resize::LongEdge(0)
            | Resize::Fit { width: Some(0), .. }
            | Resize::Fit {
                height: Some(0), ..
            }
            | Resize::Exact { width: 0, .. }
            | Resize::Exact { height: 0, .. } => bad("une dimension ne peut pas être 0"),
            Resize::Fit {
                width: None,
                height: None,
            } => bad("indiquez une largeur ou une hauteur"),
            _ => Ok(()),
        }
    }

    pub(crate) fn target_format(&self, source: SourceFormat) -> ImageFormat {
        match self.format {
            OutputFormat::Keep => source.writable().unwrap_or(ImageFormat::Jpeg),
            OutputFormat::Jpeg => ImageFormat::Jpeg,
            OutputFormat::Png => ImageFormat::Png,
            OutputFormat::Tiff => ImageFormat::Tiff,
            OutputFormat::Bmp => ImageFormat::Bmp,
            OutputFormat::Gif => ImageFormat::Gif,
            #[cfg(feature = "webp")]
            OutputFormat::Webp => ImageFormat::WebP,
        }
    }

    /// Dimensions finales d'une image de `width` x `height` pixels.
    pub(crate) fn target_size(&self, (width, height): (u32, u32)) -> (u32, u32) {
        let (w, h) = (f64::from(width), f64::from(height));
        let scaled = |scale: f64| {
            let side = |v: f64| (v * scale).round().clamp(1.0, f64::from(u32::MAX)) as u32;
            (side(w), side(h))
        };
        let bounded = |scale: f64| {
            scaled(if self.allow_upscale {
                scale
            } else {
                scale.min(1.0)
            })
        };
        match self.resize {
            Resize::None => (width, height),
            Resize::Percent(p) => scaled(f64::from(p) / 100.0),
            Resize::LongEdge(edge) => bounded(f64::from(edge) / w.max(h)),
            Resize::Fit { width, height } => {
                let ratio =
                    |max: Option<u32>, v: f64| max.map_or(f64::INFINITY, |m| f64::from(m) / v);
                bounded(ratio(width, w).min(ratio(height, h)))
            }
            Resize::Exact { width, height, .. } => (width, height),
        }
    }
}
