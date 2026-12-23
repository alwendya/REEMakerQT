//! Écriture de JPEG lisibles par tous les lecteurs.

use crate::{Error, Result};
use jpeg_encoder::{ChromaSubsamplingMethod, ColorType, Encoder, PixelDensity};

/// Encode en JPEG « baseline » à un seul passage, la forme que tous les lecteurs acceptent.
///
/// Avec des tables de Huffman optimisées, `jpeg-encoder` écrit un passage par composante.
/// C'est conforme, mais des lecteurs comme PDF-XChange ne lisent que le premier et affichent
/// l'image en vert : ces tables sont donc réservées aux images en gris.
pub(crate) fn encode(
    data: &[u8],
    (width, height): (u16, u16),
    color: ColorType,
    quality: u8,
    dpi: Option<u16>,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = Encoder::new(&mut out, quality);
    if let Some(dpi) = dpi {
        encoder.set_density(PixelDensity::dpi(dpi));
    }
    encoder.set_chroma_subsampling_method(ChromaSubsamplingMethod::Average);
    encoder.set_optimized_huffman_tables(color == ColorType::Luma);
    encoder
        .encode(data, width, height, color)
        .map_err(|e| Error::Encode(e.to_string()))?;
    normalize(out).ok_or_else(|| Error::Encode("structure JPEG inattendue".into()))
}

/// Numérote les composantes à partir de 1, comme l'exige JFIF, et retire l'en-tête JFIF des
/// images à quatre composantes, qu'il ne prévoit pas. Refuse plus d'un passage.
fn normalize(mut jpeg: Vec<u8>) -> Option<Vec<u8>> {
    let mut at = 2;
    let mut components = 0;
    let mut jfif = None;
    loop {
        let &[0xFF, marker, high, low] = jpeg.get(at..at + 4)? else {
            return None;
        };
        let end = at + 2 + usize::from(u16::from_be_bytes([high, low]));
        match marker {
            0xE0 => jfif = Some(at..end),
            0xC0 => {
                components = *jpeg.get(at + 9)?;
                for i in 0..usize::from(components) {
                    *jpeg.get_mut(at + 10 + 3 * i)? += 1;
                }
            }
            0xDA => {
                if components == 0 || *jpeg.get(at + 4)? != components {
                    return None;
                }
                for i in 0..usize::from(components) {
                    *jpeg.get_mut(at + 5 + 2 * i)? += 1;
                }
                break;
            }
            _ => {}
        }
        at = end;
    }
    if components == 4 {
        jpeg.drain(jfif?);
    }
    Some(jpeg)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nombre de composantes de chaque passage. Dans les données, FF est suivi de 00.
    fn scans(jpeg: &[u8]) -> Vec<u8> {
        jpeg.windows(5)
            .filter(|w| w[..2] == [0xFF, 0xDA])
            .map(|w| w[4])
            .collect()
    }

    #[test]
    fn single_scan_for_every_color_and_quality() {
        let data: Vec<u8> = (0..64 * 64 * 4).map(|i| (i * 7 % 251) as u8).collect();
        for quality in [30, 75, 90, 100] {
            for (color, channels) in [
                (ColorType::Luma, 1),
                (ColorType::Rgb, 3),
                (ColorType::Rgba, 3),
                (ColorType::CmykAsYcck, 4),
            ] {
                let jpeg = encode(&data, (61, 47), color, quality, None).unwrap();
                assert_eq!(scans(&jpeg), [channels], "{color:?} {quality}");
            }
        }
    }
}
