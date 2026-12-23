//! Transforme une image en PDF. Un JPEG est repris tel quel, sans perte ni
//! gonflement ; les autres formats sont compressés sans perte. Un TIFF de
//! numérisation donne une page PDF par page TIFF.

use std::io::{Cursor, Write};

use anyhow::{anyhow, bail, ensure, Context, Result};
use flate2::{write::ZlibEncoder, Compression};
use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use lopdf::{dictionary, Dictionary, Document, Object, Stream};
use tiff::decoder::{Decoder, DecodingResult, Limits};
use tiff::{ColorType, TiffError};

const EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "tif", "tiff", "bmp", "gif", "webp"];

/// Extensions des images que cette version sait ajouter à un PDF.
pub fn image_extensions() -> &'static [&'static str] {
    EXTENSIONS
}

/// Vrai pour l'enveloppe commune au HEIC et à l'AVIF.
pub fn is_heif(bytes: &[u8]) -> bool {
    const BRANDS: [&[u8]; 10] = [b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"mif1", b"msf1", b"avif", b"avis"];
    bytes.get(4..8) == Some(b"ftyp") && bytes.get(8..12).is_some_and(|b| BRANDS.contains(&b))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImageLayout {
    /// Page A4, portrait ou paysage selon l'image, image centrée avec marge.
    #[default]
    A4,
    /// Page à la taille de l'image, selon sa résolution (96 ppp si inconnue).
    Native,
}

const A4: (f64, f64) = (595.276, 841.89);
const MARGIN: f64 = 28.35; // 1 cm
const DEFAULT_DPI: f64 = 96.0;
/// Taille maximale d'une page TIFF décompressée.
const MAX_DECODED: usize = 2 << 30;

struct Picture {
    width: u32,
    height: u32,
    dpi: (f64, f64),
    /// Orientation EXIF, 1 à 8.
    orientation: u8,
    stream: Stream,
    alpha: Option<Stream>,
    /// Profil de couleurs d'origine.
    icc: Option<Vec<u8>>,
}

pub fn is_image(bytes: &[u8]) -> bool {
    matches!(
        image::guess_format(bytes),
        Ok(ImageFormat::Jpeg
            | ImageFormat::Png
            | ImageFormat::Tiff
            | ImageFormat::Bmp
            | ImageFormat::Gif
            | ImageFormat::WebP)
    )
}

/// Vrai pour une image animée, dont une page PDF ne montre que le début.
pub fn is_animated(bytes: &[u8]) -> bool {
    let input = || Cursor::new(bytes);
    match image::guess_format(bytes) {
        Ok(ImageFormat::Gif) => GifDecoder::new(input()).is_ok_and(|d| d.into_frames().take(2).count() > 1),
        Ok(ImageFormat::WebP) => WebPDecoder::new(input()).is_ok_and(|d| d.has_animation()),
        Ok(ImageFormat::Png) => PngDecoder::new(input()).is_ok_and(|d| d.is_apng().unwrap_or(false)),
        _ => false,
    }
}

pub fn image_to_pdf(bytes: &[u8], layout: ImageLayout) -> Result<Vec<u8>> {
    let pictures = match image::guess_format(bytes)? {
        ImageFormat::Jpeg => vec![jpeg(bytes)?],
        // Les variantes que le décodeur multipage ignore passent par `image`,
        // qui ne lit que la première page : on refuse plutôt que d'en perdre.
        ImageFormat::Tiff => tiff_pages(bytes)?,
        _ => vec![raster(bytes)?],
    };

    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let mut kids = Vec::new();
    for picture in pictures {
        kids.push(Object::Reference(add_page(&mut doc, pages_id, picture, layout)));
    }
    let count = kids.len() as i64;
    doc.objects.insert(
        pages_id,
        dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => count }.into(),
    );
    let root = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", root);
    let mut out = Vec::new();
    doc.save_to(&mut out)?;
    Ok(out)
}

fn add_page(
    doc: &mut Document,
    parent: lopdf::ObjectId,
    mut picture: Picture,
    layout: ImageLayout,
) -> lopdf::ObjectId {
    let mut size = (
        picture.width as f64 * 72.0 / picture.dpi.0,
        picture.height as f64 * 72.0 / picture.dpi.1,
    );
    if picture.orientation >= 5 {
        size = (size.1, size.0);
    }
    let (page, origin, drawn) = match layout {
        ImageLayout::Native => {
            // Au-delà de 14 400 points, Acrobat refuse la page.
            let k = (14_400.0 / size.0.max(size.1)).min(1.0);
            let s = (size.0 * k, size.1 * k);
            (s, (0.0, 0.0), s)
        }
        ImageLayout::A4 => {
            let page = if size.0 > size.1 { (A4.1, A4.0) } else { A4 };
            let k = ((page.0 - 2.0 * MARGIN) / size.0).min((page.1 - 2.0 * MARGIN) / size.1);
            let d = (size.0 * k, size.1 * k);
            (page, ((page.0 - d.0) / 2.0, (page.1 - d.1) / 2.0), d)
        }
    };

    // Matrice qui place le carré unité de l'image, redressé, dans [0,1]².
    let m: [f64; 6] = match picture.orientation {
        2 => [-1.0, 0.0, 0.0, 1.0, 1.0, 0.0],
        3 => [-1.0, 0.0, 0.0, -1.0, 1.0, 1.0],
        4 => [1.0, 0.0, 0.0, -1.0, 0.0, 1.0],
        5 => [0.0, -1.0, -1.0, 0.0, 1.0, 1.0],
        6 => [0.0, -1.0, 1.0, 0.0, 0.0, 1.0],
        7 => [0.0, 1.0, 1.0, 0.0, 0.0, 0.0],
        8 => [0.0, 1.0, -1.0, 0.0, 1.0, 0.0],
        _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
    };
    let cm = [
        m[0] * drawn.0,
        m[1] * drawn.1,
        m[2] * drawn.0,
        m[3] * drawn.1,
        m[4] * drawn.0 + origin.0,
        m[5] * drawn.1 + origin.1,
    ]
    .map(|v| format!("{v:.4}"))
    .join(" ");

    if let Some(alpha) = picture.alpha.take() {
        let id = doc.add_object(alpha);
        picture.stream.dict.set("SMask", id);
    }
    let space = picture.stream.dict.get(b"ColorSpace").and_then(Object::as_name).unwrap_or_default().to_vec();
    if let Some(profile) = picture.icc.take().filter(|p| profile_fits(p, &space)) {
        let dict = dictionary! { "N" => channels(&String::from_utf8_lossy(&space)) as i64, "Alternate" => Object::Name(space) };
        let mut stream = Stream::new(dict, profile);
        let _ = stream.compress();
        let id = doc.add_object(stream);
        picture.stream.dict.set("ColorSpace", vec!["ICCBased".into(), id.into()]);
    }
    let image = doc.add_object(picture.stream);
    let content = doc.add_object(Stream::new(
        Dictionary::new(),
        format!("q {cm} cm /Im0 Do Q").into_bytes(),
    ));
    doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => parent,
        "MediaBox" => vec![0.into(), 0.into(), Object::Real(page.0), Object::Real(page.1)],
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => image } },
        "Contents" => content,
    })
}

fn image_dict(width: u32, height: u32, space: &str, bits: u8) -> Dictionary {
    dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => width as i64,
        "Height" => height as i64,
        "ColorSpace" => space,
        "BitsPerComponent" => bits as i64,
    }
}

/// Un profil d'un autre type que l'image rendrait la page illisible pour certains lecteurs.
fn profile_fits(profile: &[u8], space: &[u8]) -> bool {
    let kind: &[u8] = match space {
        b"DeviceGray" => b"GRAY",
        b"DeviceRGB" => b"RGB ",
        _ => b"CMYK",
    };
    profile.len() > 128 && &profile[36..40] == b"acsp" && &profile[16..20] == kind
}

fn channels(space: &str) -> usize {
    match space {
        "DeviceGray" => 1,
        "DeviceRGB" => 3,
        _ => 4,
    }
}

/// Compression sans perte avec les prédicteurs PNG, bien plus efficace qu'un
/// Deflate seul sur des images.
fn lossless(width: u32, height: u32, space: &str, bits: u8, data: &[u8]) -> Result<Stream> {
    let colors = channels(space);
    let stride = (width as usize * colors * bits as usize).div_ceil(8);
    ensure!(
        stride > 0 && data.len() >= stride * height as usize,
        "données d'image incomplètes"
    );
    let bpp = (colors * bits as usize / 8).max(1);
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(7));
    let zero = vec![0u8; stride];
    let mut best = Vec::with_capacity(stride);
    let mut candidate = Vec::with_capacity(stride);
    for y in 0..height as usize {
        let row = &data[y * stride..(y + 1) * stride];
        let up = if y == 0 { &zero[..] } else { &data[(y - 1) * stride..y * stride] };
        let mut kind = 0u8;
        best.clear();
        best.extend_from_slice(row);
        if bits == 8 {
            let cost = |line: &[u8]| -> u64 {
                line.iter().map(|&b| (b as i8).unsigned_abs() as u64).sum()
            };
            let mut lowest = cost(&best);
            for filter in [1u8, 2, 4] {
                candidate.clear();
                candidate.extend((0..stride).map(|i| {
                    let left = if i >= bpp { row[i - bpp] } else { 0 };
                    let corner = if i >= bpp { up[i - bpp] } else { 0 };
                    row[i].wrapping_sub(match filter {
                        1 => left,
                        2 => up[i],
                        _ => paeth(left, up[i], corner),
                    })
                }));
                let c = cost(&candidate);
                if c < lowest {
                    lowest = c;
                    kind = filter;
                    std::mem::swap(&mut best, &mut candidate);
                }
            }
        }
        encoder.write_all(&[kind])?;
        encoder.write_all(&best)?;
    }
    let mut dict = image_dict(width, height, space, bits);
    dict.set("Filter", "FlateDecode");
    dict.set(
        "DecodeParms",
        dictionary! {
            "Predictor" => 15,
            "Colors" => colors as i64,
            "BitsPerComponent" => bits as i64,
            "Columns" => width as i64,
        },
    );
    Ok(Stream::new(dict, encoder.finish()?).with_compression(false))
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = a as i16 + b as i16 - c as i16;
    let (pa, pb, pc) = ((p - a as i16).abs(), (p - b as i16).abs(), (p - c as i16).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn jpeg(bytes: &[u8]) -> Result<Picture> {
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Jpeg).into_decoder()?;
    let orientation = decoder.orientation().map(|o| o.to_exif()).unwrap_or(1);
    let icc = decoder.icc_profile().unwrap_or_default();
    let info = JpegInfo::parse(bytes).context("en-tête JPEG illisible")?;
    let space = match info.components {
        1 => "DeviceGray",
        3 => "DeviceRGB",
        4 => "DeviceCMYK",
        n => bail!("JPEG à {n} composantes non pris en charge"),
    };
    let mut dict = image_dict(info.width, info.height, space, 8);
    dict.set("Filter", "DCTDecode");
    // Photoshop enregistre ses JPEG CMJN en valeurs inversées.
    if info.components == 4 && info.adobe {
        dict.set("Decode", [1, 0, 1, 0, 1, 0, 1, 0].map(Object::from).to_vec());
    }
    Ok(Picture {
        width: info.width,
        height: info.height,
        dpi: info.dpi.unwrap_or((DEFAULT_DPI, DEFAULT_DPI)),
        orientation,
        stream: Stream::new(dict, bytes.to_vec()).with_compression(false),
        alpha: None,
        icc,
    })
}

struct JpegInfo {
    width: u32,
    height: u32,
    components: u8,
    adobe: bool,
    dpi: Option<(f64, f64)>,
}

impl JpegInfo {
    fn parse(data: &[u8]) -> Option<Self> {
        let (mut adobe, mut dpi) = (false, None);
        let mut i = 2;
        loop {
            while *data.get(i)? != 0xFF {
                i += 1;
            }
            while *data.get(i)? == 0xFF {
                i += 1;
            }
            let marker = data[i];
            i += 1;
            if matches!(marker, 0x00 | 0x01 | 0xD0..=0xD8) {
                continue;
            }
            let len = u16::from_be_bytes([*data.get(i)?, *data.get(i + 1)?]) as usize;
            let body = data.get(i + 2..i + len)?;
            match marker {
                0xE0 if body.starts_with(b"JFIF\0") && body.len() >= 12 => {
                    let x = u16::from_be_bytes([body[8], body[9]]) as f64;
                    let y = u16::from_be_bytes([body[10], body[11]]) as f64;
                    dpi = match body[7] {
                        1 => sane_dpi(x, y),
                        2 => sane_dpi(x * 2.54, y * 2.54),
                        _ => None,
                    };
                }
                0xEE if body.starts_with(b"Adobe") => adobe = true,
                0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                    let body = body.get(..6)?;
                    return Some(Self {
                        height: u16::from_be_bytes([body[1], body[2]]) as u32,
                        width: u16::from_be_bytes([body[3], body[4]]) as u32,
                        components: body[5],
                        adobe,
                        dpi,
                    });
                }
                _ => {}
            }
            i += len;
        }
    }
}

fn sane_dpi(x: f64, y: f64) -> Option<(f64, f64)> {
    let ok = 10.0..=10_000.0;
    (ok.contains(&x) && ok.contains(&y)).then_some((x, y))
}

/// Résolution inscrite dans un PNG (bloc pHYs, en pixels par mètre).
fn png_dpi(data: &[u8]) -> Option<(f64, f64)> {
    let mut i = 8;
    loop {
        let len = u32::from_be_bytes(data.get(i..i + 4)?.try_into().ok()?) as usize;
        let kind = data.get(i + 4..i + 8)?;
        let body = data.get(i + 8..(i + 8).checked_add(len)?)?;
        match kind {
            b"pHYs" if len == 9 && body[8] == 1 => {
                let px = |b: &[u8]| u32::from_be_bytes(b.try_into().unwrap()) as f64 * 0.0254;
                return sane_dpi(px(&body[..4]), px(&body[4..8]));
            }
            b"IDAT" | b"IEND" => return None,
            _ => {}
        }
        i += 12 + len;
    }
}

fn raster(bytes: &[u8]) -> Result<Picture> {
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation().map(|o| o.to_exif()).unwrap_or(1);
    let icc = decoder.icc_profile().unwrap_or_default();
    let img = DynamicImage::from_decoder(decoder)?;
    let (width, height) = (img.width(), img.height());
    let gray = !img.color().has_color();
    let alpha = if img.color().has_alpha() {
        let a: Vec<u8> = img.to_rgba8().pixels().map(|p| p[3]).collect();
        // Beaucoup de captures ont un canal alpha entièrement opaque.
        if a.iter().any(|&v| v != 255) {
            Some(lossless(width, height, "DeviceGray", 8, &a)?)
        } else {
            None
        }
    } else {
        None
    };
    let stream = if gray {
        lossless(width, height, "DeviceGray", 8, img.to_luma8().as_raw())?
    } else {
        lossless(width, height, "DeviceRGB", 8, img.to_rgb8().as_raw())?
    };
    Ok(Picture {
        width,
        height,
        dpi: png_dpi(bytes)
            .filter(|_| bytes.starts_with(b"\x89PNG"))
            .unwrap_or((DEFAULT_DPI, DEFAULT_DPI)),
        orientation,
        stream,
        alpha,
        icc,
    })
}

fn tiff_pages(bytes: &[u8]) -> Result<Vec<Picture>> {
    // Les limites par défaut refusent un plan A0 en couleur à 300 ppp.
    let mut limits = Limits::default();
    limits.decoding_buffer_size = MAX_DECODED;
    limits.intermediate_buffer_size = MAX_DECODED;
    let mut decoder = Decoder::new(Cursor::new(bytes))?.with_limits(limits);
    let mut pages = Vec::new();
    loop {
        let number = pages.len() + 1;
        pages.push(tiff_page(&mut decoder).with_context(|| format!("page {number} du TIFF"))?);
        if !decoder.more_images() {
            return Ok(pages);
        }
        decoder.next_image()?;
    }
}

fn tiff_page(decoder: &mut Decoder<Cursor<&[u8]>>) -> Result<Picture> {
    use tiff::tags::Tag;
    let (width, height) = decoder.dimensions()?;
    let color = decoder.colortype()?;
    let unit = decoder.find_tag_unsigned::<u16>(Tag::ResolutionUnit)?.unwrap_or(2);
    let scale = if unit == 3 { 2.54 } else { 1.0 };
    let mut resolution = |tag| {
        decoder
            .get_tag_f32(tag)
            .ok()
            .map(|v| v as f64 * scale)
            .filter(|_| unit != 1)
    };
    let dpi = resolution(Tag::XResolution)
        .zip(resolution(Tag::YResolution))
        .and_then(|(x, y)| sane_dpi(x, y))
        .unwrap_or((DEFAULT_DPI, DEFAULT_DPI));
    let orientation = decoder
        .find_tag_unsigned::<u16>(Tag::Orientation)?
        .filter(|o| (1..=8).contains(o))
        .unwrap_or(1) as u8;

    let icc = decoder.find_tag(Tag::IccProfile)?.and_then(|v| v.into_u8_vec().ok());

    let pixels = decoder.read_image().map_err(|e| match e {
        TiffError::LimitsExceeded => anyhow!("image trop grande ({width} x {height} pixels)"),
        e => e.into(),
    })?;
    let data = match pixels {
        DecodingResult::U8(v) => v,
        // 16 bits : l'octet de poids fort suffit à l'écran comme à l'impression.
        DecodingResult::U16(v) => v.into_iter().map(|x| (x >> 8) as u8).collect(),
        _ => bail!("profondeur de couleur non prise en charge ({color:?})"),
    };
    let every = |n: usize, keep: std::ops::Range<usize>| -> Vec<u8> {
        data.chunks_exact(n).flat_map(|p| p[keep.clone()].to_vec()).collect()
    };
    let mut alpha = None;
    let stream = match color {
        ColorType::Gray(1) => lossless(width, height, "DeviceGray", 1, &data)?,
        ColorType::Gray(8 | 16) => lossless(width, height, "DeviceGray", 8, &data)?,
        ColorType::RGB(8 | 16) => lossless(width, height, "DeviceRGB", 8, &data)?,
        ColorType::CMYK(8 | 16) => lossless(width, height, "DeviceCMYK", 8, &data)?,
        ColorType::GrayA(8 | 16) => {
            alpha = Some(lossless(width, height, "DeviceGray", 8, &every(2, 1..2))?);
            lossless(width, height, "DeviceGray", 8, &every(2, 0..1))?
        }
        ColorType::RGBA(8 | 16) => {
            alpha = Some(lossless(width, height, "DeviceGray", 8, &every(4, 3..4))?);
            lossless(width, height, "DeviceRGB", 8, &every(4, 0..3))?
        }
        ColorType::YCbCr(8) => {
            let rgb: Vec<u8> = data
                .chunks_exact(3)
                .flat_map(|p| {
                    let (y, cb, cr) = (p[0] as f32, p[1] as f32 - 128.0, p[2] as f32 - 128.0);
                    [y + 1.402 * cr, y - 0.344_14 * cb - 0.714_14 * cr, y + 1.772 * cb]
                        .map(|v| v.round().clamp(0.0, 255.0) as u8)
                })
                .collect();
            lossless(width, height, "DeviceRGB", 8, &rgb)?
        }
        other => bail!("type de couleur TIFF non pris en charge ({other:?})"),
    };
    Ok(Picture { width, height, dpi, orientation, stream, alpha, icc })
}
