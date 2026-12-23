//! Écriture des images dans chaque format.

use crate::source::Page;
use image::codecs::{bmp::BmpEncoder, gif::GifEncoder};
use image::{DynamicImage, ExtendedColorType, Frame, ImageFormat, RgbaImage};
use jpeg_encoder::{ChromaSubsamplingMethod, ColorType, Encoder, PixelDensity};
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Cursor;
use tiff::encoder::{Compression, Predictor, Rational, TiffEncoder, colortype};
use tiff::tags::{ExtraSamples, ResolutionUnit, Tag};

type Result<T> = std::result::Result<T, String>;

fn failed(e: impl std::fmt::Display) -> String {
    format!("échec de l'écriture de l'image ({e})")
}

/// Encode une page dans un format à une seule image. Le TIFF passe par [`TiffWriter`].
pub(crate) fn encode(
    mut page: Page,
    format: ImageFormat,
    quality: u8,
    background: [u8; 3],
) -> Result<Vec<u8>> {
    page.image = simplify(page.image);
    if !matches!(format, ImageFormat::Jpeg | ImageFormat::Png) {
        to_srgb(&mut page);
    }
    keep_matching_profile(&mut page);
    match format {
        ImageFormat::Jpeg => jpeg(page, quality, background),
        ImageFormat::Png => png(page),
        ImageFormat::Bmp => bmp(page, background),
        ImageFormat::Gif => {
            let mut out = Vec::new();
            gif(&mut out, None, [Ok(Frame::new(page.image.into_rgba8()))])?;
            Ok(out)
        }
        #[cfg(feature = "webp")]
        ImageFormat::WebP => webp(page, quality),
        _ => Err("format de sortie non pris en charge".into()),
    }
}

/// Retire une transparence qui ne sert pas, et ramène les nombres flottants à 16 bits.
fn simplify(image: DynamicImage) -> DynamicImage {
    let opaque = match &image {
        DynamicImage::ImageLumaA8(i) => i.pixels().all(|p| p[1] == u8::MAX),
        DynamicImage::ImageRgba8(i) => i.pixels().all(|p| p[3] == u8::MAX),
        DynamicImage::ImageLumaA16(i) => i.pixels().all(|p| p[1] == u16::MAX),
        DynamicImage::ImageRgba16(i) => i.pixels().all(|p| p[3] == u16::MAX),
        _ => false,
    };
    match image {
        DynamicImage::ImageLumaA8(_) if opaque => image.into_luma8().into(),
        DynamicImage::ImageRgba8(_) if opaque => image.into_rgb8().into(),
        DynamicImage::ImageLumaA16(_) if opaque => image.into_luma16().into(),
        DynamicImage::ImageRgba16(_) if opaque => image.into_rgb16().into(),
        DynamicImage::ImageRgb32F(_) => image.into_rgb16().into(),
        DynamicImage::ImageRgba32F(_) => image.into_rgba16().into(),
        other => other,
    }
}

fn is_gray(image: &DynamicImage) -> bool {
    !image.color().has_color()
}

/// Un profil ne vaut que pour le type de couleurs qu'il décrit : après une conversion de CMJN en
/// RVB, l'ancien profil fausserait l'affichage.
fn keep_matching_profile(page: &mut Page) {
    let space: &[u8] = if is_gray(&page.image) {
        b"GRAY"
    } else {
        b"RGB "
    };
    page.icc = page.icc.take().filter(|icc| icc.get(16..20) == Some(space));
}

/// Pour les formats où l'on n'inscrit pas de profil : sans cela, les photos de téléphone en
/// couleurs étendues (Display P3) paraîtraient ternes.
fn to_srgb(page: &mut Page) {
    use moxcms::{ColorProfile, Layout, TransformOptions};
    let Some(icc) = page.icc.take().filter(|_| !is_gray(&page.image)) else {
        return;
    };
    let Ok(profile) = ColorProfile::new_from_slice(&icc) else {
        return;
    };
    if profile.color_space != moxcms::DataColorSpace::Rgb {
        return;
    }
    let source = page.image.to_rgba8();
    let Ok(transform) = profile.create_transform_8bit(
        Layout::Rgba,
        &ColorProfile::new_srgb(),
        Layout::Rgba,
        TransformOptions::default(),
    ) else {
        return;
    };
    let mut out = RgbaImage::new(source.width(), source.height());
    if transform.transform(&source, &mut out).is_ok() {
        page.image = simplify(out.into());
    }
}

/// Pose l'image sur un fond uni. Sortie en gris ou en RVB, 8 bits.
fn flatten(image: DynamicImage, background: [u8; 3]) -> DynamicImage {
    if !image.color().has_alpha() {
        return if is_gray(&image) {
            image.into_luma8().into()
        } else {
            image.into_rgb8().into()
        };
    }
    let gray = is_gray(&image) && background.iter().all(|c| *c == background[0]);
    let mut rgba = image.into_rgba8();
    for p in rgba.pixels_mut() {
        let alpha = u32::from(p[3]);
        for (c, b) in p.0.iter_mut().zip(background) {
            *c = ((u32::from(*c) * alpha + u32::from(b) * (255 - alpha) + 127) / 255) as u8;
        }
        p[3] = 255;
    }
    let rgba = DynamicImage::from(rgba);
    if gray {
        rgba.into_luma8().into()
    } else {
        rgba.into_rgb8().into()
    }
}

/// JPEG « baseline » à un seul passage, la forme que tous les lecteurs acceptent.
///
/// Avec des tables de Huffman optimisées, `jpeg-encoder` écrit un passage par composante. C'est
/// conforme, mais des lecteurs comme PDF-XChange ne lisent que le premier et affichent l'image en
/// vert : ces tables sont donc réservées aux images en gris.
fn jpeg(page: Page, quality: u8, background: [u8; 3]) -> Result<Vec<u8>> {
    let image = flatten(page.image, background);
    let gray = is_gray(&image);
    let side = |v: u32| u16::try_from(v).map_err(failed);
    let (width, height) = (side(image.width())?, side(image.height())?);
    let mut out = Vec::new();
    let mut encoder = Encoder::new(&mut out, quality);
    if let Some(dpi) = page.dpi {
        encoder.set_density(PixelDensity::dpi(dpi.round() as u16));
    }
    encoder.set_chroma_subsampling_method(ChromaSubsamplingMethod::Average);
    encoder.set_optimized_huffman_tables(gray);
    if let Some(exif) = &page.exif {
        encoder.add_exif_metadata(exif).map_err(failed)?;
    }
    if let Some(icc) = &page.icc {
        encoder.add_icc_profile(icc).map_err(failed)?;
    }
    let color = if gray {
        ColorType::Luma
    } else {
        ColorType::Rgb
    };
    encoder
        .encode(image.as_bytes(), width, height, color)
        .map_err(failed)?;
    number_components(&mut out).ok_or("structure JPEG inattendue")?;
    Ok(out)
}

/// Numérote les composantes à partir de 1, comme l'exige JFIF. Refuse plus d'un passage.
fn number_components(jpeg: &mut [u8]) -> Option<()> {
    let mut at = 2;
    let mut components = 0;
    loop {
        let &[0xFF, marker, high, low] = jpeg.get(at..at + 4)? else {
            return None;
        };
        match marker {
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
                return Some(());
            }
            _ => {}
        }
        at += 2 + usize::from(u16::from_be_bytes([high, low]));
    }
}

const PER_METER: f64 = 0.0254;

fn png(page: Page) -> Result<Vec<u8>> {
    use png::{
        BitDepth, ColorType as Png, Compression, Encoder, Filter, Info, PixelDimensions, Unit,
    };
    let image = page.image;
    let mut info = Info::with_size(image.width(), image.height());
    info.icc_profile = page.icc.map(Cow::Owned);
    info.exif_metadata = page.exif.map(Cow::Owned);
    let mut out = Vec::new();
    let mut encoder = Encoder::with_info(&mut out, info).map_err(failed)?;
    encoder.set_compression(Compression::Balanced);
    encoder.set_pixel_dims(page.dpi.map(|dpi| {
        let value = (dpi / PER_METER).round() as u32;
        PixelDimensions {
            xppu: value,
            yppu: value,
            unit: Unit::Meter,
        }
    }));
    let data: Cow<[u8]> = if let Some(indexed) = Indexed::new(&image) {
        encoder.set_color(Png::Indexed);
        encoder.set_depth(match indexed.bits {
            1 => BitDepth::One,
            2 => BitDepth::Two,
            4 => BitDepth::Four,
            _ => BitDepth::Eight,
        });
        encoder.set_filter(Filter::NoFilter);
        encoder.set_palette(indexed.palette);
        if indexed.alpha.iter().any(|a| *a != 255) {
            encoder.set_trns(indexed.alpha);
        }
        indexed.data.into()
    } else {
        let color = image.color();
        encoder.set_color(match (color.has_color(), color.has_alpha()) {
            (false, false) => Png::Grayscale,
            (false, true) => Png::GrayscaleAlpha,
            (true, false) => Png::Rgb,
            (true, true) => Png::Rgba,
        });
        encoder.set_filter(Filter::Adaptive);
        if color.bytes_per_pixel() / color.channel_count() == 2 {
            encoder.set_depth(BitDepth::Sixteen);
            let swap = |b: &[u8]| u16::from_ne_bytes([b[0], b[1]]).to_be_bytes();
            image.as_bytes().chunks_exact(2).flat_map(swap).collect()
        } else {
            encoder.set_depth(BitDepth::Eight);
            image.as_bytes().into()
        }
    };
    let mut writer = encoder.write_header().map_err(failed)?;
    writer.write_image_data(&data).map_err(failed)?;
    writer.finish().map_err(failed)?;
    Ok(out)
}

/// Image d'au plus 256 couleurs, écrite avec une palette : capture d'écran, dessin, ancien GIF.
/// Sans cela, convertir ou recopier une telle image la ferait grossir.
struct Indexed {
    palette: Vec<u8>,
    alpha: Vec<u8>,
    bits: u32,
    data: Vec<u8>,
}

impl Indexed {
    fn new(image: &DynamicImage) -> Option<Self> {
        let channels = match image {
            DynamicImage::ImageRgb8(_) => 3,
            DynamicImage::ImageRgba8(_) => 4,
            _ => return None,
        };
        let mut known: HashMap<[u8; 4], u8> = HashMap::new();
        let mut last = ([0; 4], None);
        let mut indices = Vec::with_capacity(image.width() as usize * image.height() as usize);
        let (mut palette, mut alpha) = (Vec::new(), Vec::new());
        for pixel in image.as_bytes().chunks_exact(channels) {
            let color = [
                pixel[0],
                pixel[1],
                pixel[2],
                pixel.get(3).copied().unwrap_or(255),
            ];
            let index = match last {
                (c, Some(i)) if c == color => i,
                _ => match known.get(&color) {
                    Some(&i) => i,
                    None => {
                        let i = u8::try_from(known.len()).ok()?;
                        known.insert(color, i);
                        palette.extend_from_slice(&color[..3]);
                        alpha.push(color[3]);
                        i
                    }
                },
            };
            last = (color, Some(index));
            indices.push(index);
        }
        let bits = match known.len() {
            0..=2 => 1,
            3..=4 => 2,
            5..=16 => 4,
            _ => 8,
        };
        let per_byte = 8 / bits as usize;
        let data = indices
            .chunks(image.width() as usize)
            .flat_map(|row| row.chunks(per_byte))
            .map(|group| {
                (0..per_byte).fold(0u8, |byte, i| {
                    let index = group.get(i).copied().unwrap_or(0);
                    byte.checked_shl(bits).unwrap_or(0) | index
                })
            })
            .collect();
        Some(Self {
            palette,
            alpha,
            bits,
            data,
        })
    }
}

fn bmp(page: Page, background: [u8; 3]) -> Result<Vec<u8>> {
    let image = flatten(page.image, background);
    let color = if is_gray(&image) {
        ExtendedColorType::L8
    } else {
        ExtendedColorType::Rgb8
    };
    let mut out = Vec::new();
    BmpEncoder::new(&mut out)
        .encode(image.as_bytes(), image.width(), image.height(), color)
        .map_err(failed)?;
    if let (Some(dpi), Some(field)) = (page.dpi, out.get_mut(38..46)) {
        let value = ((dpi / PER_METER).round() as u32).to_le_bytes();
        field[..4].copy_from_slice(&value);
        field[4..].copy_from_slice(&value);
    }
    Ok(out)
}

/// Écrit un GIF, animé si `repeat` est donné.
pub(crate) fn gif(
    out: &mut Vec<u8>,
    repeat: Option<image::codecs::gif::Repeat>,
    frames: impl IntoIterator<Item = Result<Frame>>,
) -> Result<()> {
    let mut encoder = GifEncoder::new_with_speed(out, 10);
    if let Some(repeat) = repeat {
        encoder.set_repeat(repeat).map_err(failed)?;
    }
    for frame in frames {
        encoder.encode_frame(frame?).map_err(failed)?;
    }
    Ok(())
}

#[cfg(feature = "webp")]
#[allow(unsafe_code)]
fn webp(page: Page, quality: u8) -> Result<Vec<u8>> {
    use libwebp_sys as sys;
    let alpha = page.image.color().has_alpha();
    let image: DynamicImage = if alpha {
        page.image.into_rgba8().into()
    } else {
        page.image.into_rgb8().into()
    };
    let side = |v: u32| i32::try_from(v).map_err(failed);
    let (width, height) = (side(image.width())?, side(image.height())?);
    let stride = width * if alpha { 4 } else { 3 };
    let pixels = image.as_bytes().as_ptr();
    let quality = (quality < 100).then_some(f32::from(quality));
    let mut buffer = std::ptr::null_mut();
    // SAFETY : `pixels` couvre `stride` x `height` octets. libwebp alloue `buffer`, que l'on copie
    // puis libère une fois ; il reste nul en cas d'échec.
    unsafe {
        let out = &mut buffer;
        let len = match (alpha, quality) {
            (false, Some(q)) => sys::WebPEncodeRGB(pixels, width, height, stride, q, out),
            (true, Some(q)) => sys::WebPEncodeRGBA(pixels, width, height, stride, q, out),
            (false, None) => sys::WebPEncodeLosslessRGB(pixels, width, height, stride, out),
            (true, None) => sys::WebPEncodeLosslessRGBA(pixels, width, height, stride, out),
        };
        if len == 0 || buffer.is_null() {
            sys::WebPFree(buffer.cast());
            return Err(failed("libwebp"));
        }
        let data = std::slice::from_raw_parts(buffer, len).to_vec();
        sys::WebPFree(buffer.cast());
        Ok(data)
    }
}

/// TIFF d'une ou plusieurs pages, compressé sans perte en LZW, que tous les logiciels lisent.
pub(crate) struct TiffWriter<'a> {
    encoder: TiffEncoder<Cursor<&'a mut Vec<u8>>>,
}

impl<'a> TiffWriter<'a> {
    pub fn new(out: &'a mut Vec<u8>) -> Result<Self> {
        let encoder = TiffEncoder::new(Cursor::new(out)).map_err(failed)?;
        Ok(Self {
            encoder: encoder
                .with_compression(Compression::Lzw)
                .with_predictor(Predictor::Horizontal),
        })
    }

    pub fn add(&mut self, mut page: Page) -> Result<()> {
        use DynamicImage as D;
        page.image = match simplify(page.image) {
            i @ D::ImageLumaA8(_) => i.into_rgba8().into(),
            i @ D::ImageLumaA16(_) => i.into_rgba16().into(),
            i => i,
        };
        keep_matching_profile(&mut page);
        match &page.image {
            D::ImageLuma8(i) => self.write::<colortype::Gray8>(&page, i),
            D::ImageLuma16(i) => self.write::<colortype::Gray16>(&page, i),
            D::ImageRgb8(i) => self.write::<colortype::RGB8>(&page, i),
            D::ImageRgb16(i) => self.write::<colortype::RGB16>(&page, i),
            D::ImageRgba8(i) => self.write::<colortype::RGBA8>(&page, i),
            D::ImageRgba16(i) => self.write::<colortype::RGBA16>(&page, i),
            _ => Err("type de pixels non pris en charge".into()),
        }
    }

    fn write<C: colortype::ColorType>(&mut self, page: &Page, data: &[C::Inner]) -> Result<()>
    where
        [C::Inner]: tiff::encoder::TiffValue,
    {
        let (width, height) = (page.image.width(), page.image.height());
        let mut image = self.encoder.new_image::<C>(width, height).map_err(failed)?;
        if page.image.color().has_alpha() {
            image
                .encoder()
                .write_tag(
                    Tag::ExtraSamples,
                    &[ExtraSamples::UnassociatedAlpha.to_u16()][..],
                )
                .map_err(failed)?;
        }
        if let Some(dpi) = page.dpi {
            let value = || Rational {
                n: (dpi * 100.0).round() as u32,
                d: 100,
            };
            image.resolution_unit(ResolutionUnit::Inch);
            image.x_resolution(value());
            image.y_resolution(value());
        }
        if let Some(icc) = &page.icc {
            image
                .encoder()
                .write_tag(Tag::IccProfile, icc.as_slice())
                .map_err(failed)?;
        }
        image.write_data(data).map_err(failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    #[test]
    fn wide_gamut_photo_keeps_its_look() {
        let icc = moxcms::ColorProfile::new_display_p3().encode().unwrap();
        let page = || Page {
            image: RgbImage::from_pixel(8, 8, Rgb([200, 100, 50])).into(),
            icc: Some(icc.clone()),
            exif: None,
            dpi: Some(300.0),
        };
        // JPEG et PNG gardent le profil, et donc les valeurs d'origine.
        for format in [ImageFormat::Jpeg, ImageFormat::Png] {
            let bytes = encode(page(), format, 95, [255; 3]).unwrap();
            let mut reader = image::ImageReader::with_format(Cursor::new(&bytes), format)
                .into_decoder()
                .unwrap();
            let kept = image::ImageDecoder::icc_profile(&mut reader).unwrap();
            assert_eq!(kept.as_ref(), Some(&icc), "{format:?}");
        }
        // Sans profil dans le fichier, les couleurs sont converties : le rouge P3 est plus vif.
        let bytes = encode(page(), ImageFormat::Bmp, 95, [255; 3]).unwrap();
        let pixel = image::load_from_memory(&bytes).unwrap().to_rgb8()[(4, 4)];
        assert!(pixel[0] > 208 && pixel[1] < 100, "{pixel:?}");
        assert_eq!(bytes[38..42], 11_811u32.to_le_bytes(), "300 ppp");
    }
}
