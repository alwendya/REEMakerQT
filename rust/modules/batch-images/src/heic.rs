//! Lecture du HEIC, le format des photos d'iPhone.

use crate::source::Page;

/// Ce que l'en-tête indique.
#[cfg_attr(not(feature = "heic"), allow(dead_code))]
pub(crate) struct Header {
    /// Dimensions de l'image redressée.
    pub size: (u32, u32),
    /// Image en HDR (PQ ou HLG).
    pub hdr: bool,
    pub exif: Option<Vec<u8>>,
}

type Result<T> = std::result::Result<T, String>;

/// Convertit une photo HEIC en JPEG redressé, avec son profil de couleurs et sans données EXIF.
pub fn to_jpeg(data: &[u8], quality: u8) -> Result<Vec<u8>> {
    if crate::source::detect(data)? != crate::SourceFormat::Heic {
        return Err("ce n'est pas une photo HEIC".into());
    }
    let mut page = decode(data)?;
    page.exif = None;
    crate::encode::encode(page, image::ImageFormat::Jpeg, quality, [255; 3])
}

#[cfg(not(feature = "heic"))]
pub(crate) fn inspect(_: &[u8]) -> Result<Header> {
    Err("cette version ne sait pas lire le HEIC".into())
}

#[cfg(not(feature = "heic"))]
pub(crate) fn decode(_: &[u8]) -> Result<Page> {
    Err("cette version ne sait pas lire le HEIC".into())
}

#[cfg(feature = "heic")]
pub(crate) use supported::{decode, inspect};

#[cfg(feature = "heic")]
mod supported {
    use super::{Header, Page, Result};
    use heic_decoder::{ColorInfo, HeifError, RgbOptions};
    use image::{DynamicImage, ImageBuffer};

    fn describe(e: HeifError) -> String {
        match e {
            HeifError::Unsupported(_) => "variante de HEIC non prise en charge",
            HeifError::LimitExceeded { .. } => "image trop grande",
            _ => "image illisible ou abîmée",
        }
        .into()
    }

    pub(crate) fn inspect(data: &[u8]) -> Result<Header> {
        let info = heic_decoder::probe(data).map_err(describe)?;
        let side = |v: usize| u32::try_from(v).map_err(|_| "image trop grande".to_string());
        let metadata = heic_decoder::read_metadata(data).map_err(describe)?;
        Ok(Header {
            size: (side(info.width)?, side(info.height)?),
            hdr: metadata
                .color_info
                .is_some_and(|c| matches!(c.transfer_characteristics, 16 | 18)),
            exif: metadata.exif,
        })
    }

    /// L'image sort déjà redressée : la rotation vient du HEIC lui-même, et l'orientation répétée
    /// dans les données EXIF ne doit pas être appliquée une seconde fois.
    pub(crate) fn decode(data: &[u8]) -> Result<Page> {
        let mut decoded = heic_decoder::decode(data).map_err(describe)?;
        let mut options = RgbOptions::default();
        const UNSPECIFIED: u16 = 2;
        if decoded
            .color_info
            .is_none_or(|c| c.matrix_coefficients == UNSPECIFIED)
        {
            // Couleurs non précisées : la norme HEIF prévoit BT.601, le décodeur prendrait BT.709.
            options.color = Some(ColorInfo {
                color_primaries: 1,
                transfer_characteristics: 13,
                matrix_coefficients: 6,
                full_range: decoded.color_info.is_some_and(|c| c.full_range),
            });
        }
        let metadata = std::mem::take(&mut decoded.metadata);
        // Les photos de 10 bits sont ramenées à 8 : en 16 bits, un PNG dépasserait 100 Mo.
        let image = if decoded.alpha.is_some() {
            let i = decoded.to_rgba8_with_options(&options).map_err(describe)?;
            buffer(i.width, i.height, i.data).map(DynamicImage::ImageRgba8)
        } else {
            let i = decoded.to_rgb8_with_options(&options).map_err(describe)?;
            buffer(i.width, i.height, i.data).map(DynamicImage::ImageRgb8)
        };
        Ok(Page {
            image: image.ok_or("image illisible ou abîmée")?,
            dpi: metadata.exif.as_deref().and_then(crate::source::exif_dpi),
            icc: metadata.icc_profile,
            exif: metadata.exif,
        })
    }

    fn buffer<P: image::Pixel<Subpixel = u8>>(
        width: usize,
        height: usize,
        data: Vec<u8>,
    ) -> Option<ImageBuffer<P, Vec<u8>>> {
        ImageBuffer::from_raw(width.try_into().ok()?, height.try_into().ok()?, data)
    }
}
