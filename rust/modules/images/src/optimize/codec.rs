//! Décodage, réduction et réencodage d'une image de PDF, sans changer son espace de couleur.

use super::{ImageAction, KeepReason, OptimizeSettings};
use crate::jpeg;
use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{PixelType, ResizeOptions, Resizer};
use flate2::{Compression, write::ZlibEncoder};
use hayro_jpeg2000::{ColorSpace as JpxColor, DecodeSettings, DecoderContext};
use jpeg_encoder::ColorType;
use lopdf::{Dictionary, Document, Object, Stream, dictionary};
use std::collections::HashSet;
use std::io::Write;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace as JpegColor;
use zune_jpeg::zune_core::options::DecoderOptions;

const MAX_PIXELS: u64 = 400_000_000;
/// En dessous, le gain possible ne vaut pas une perte de qualité.
const MIN_BYTES: usize = 2048;
/// Une image à peine plus fine que la cible n'est pas rééchantillonnée.
const DPI_TOLERANCE: f64 = 1.2;
/// Une image sans perte avec si peu de couleurs est un dessin ou une capture, pas une photo.
const GRAPHIC_COLORS: usize = 256;
const GRAPHIC_GRAYS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    Jpeg,
    Jpeg2000,
    Raw,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Colors {
    /// Composantes indépendantes ou couleur que JPEG sait coder : 1, 3 ou 4 canaux.
    Continuous(u8),
    /// Palette, Lab, DeviceN : jamais de perte.
    Exact(u8),
    /// Absent : autorisé pour JPEG 2000 seulement.
    Missing,
}

/// Ce qu'on sait d'une image sans la décoder.
#[derive(Clone, Debug)]
pub(crate) struct Info {
    pub kind: Kind,
    pub width: u32,
    pub height: u32,
    /// Dimensions visées après réduction.
    pub target: (u32, u32),
    /// Résolution d'affichage, si elle est connue.
    pub dpi: Option<f64>,
    bits: u8,
    colors: Colors,
    is_mask: bool,
}

impl Info {
    pub(crate) fn resized(&self) -> bool {
        self.target != (self.width, self.height)
    }

    /// Mémoire approximative nécessaire au traitement.
    pub(crate) fn memory(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height) * 8
    }

    pub(crate) fn channels(&self) -> u8 {
        match self.colors {
            Colors::Continuous(n) | Colors::Exact(n) => n,
            Colors::Missing => 0,
        }
    }

    fn lossy(&self) -> bool {
        !self.is_mask && self.bits >= 8 && !matches!(self.colors, Colors::Exact(_))
    }
}

pub(crate) enum Outcome {
    Kept(KeepReason),
    Replaced {
        action: ImageAction,
        dict: Dictionary,
        content: Vec<u8>,
    },
}

fn number(doc: &Document, dict: &Dictionary, key: &[u8]) -> Option<i64> {
    dict.get_deref(key, doc).ok()?.as_i64().ok()
}

fn filters(doc: &Document, dict: &Dictionary) -> Option<Vec<Vec<u8>>> {
    let Ok(filter) = dict.get_deref(b"Filter", doc) else {
        return Some(vec![]);
    };
    match filter {
        Object::Name(n) => Some(vec![n.clone()]),
        Object::Array(a) => a
            .iter()
            .map(|f| Some(doc.dereference(f).ok()?.1.as_name().ok()?.to_vec()))
            .collect(),
        Object::Null => Some(vec![]),
        _ => None,
    }
}

fn colors(doc: &Document, object: Option<&Object>) -> Colors {
    let Some(object) = object.and_then(|o| doc.dereference(o).ok()).map(|(_, o)| o) else {
        return Colors::Missing;
    };
    let array = match object {
        Object::Name(n) => return named(n),
        Object::Array(a) => a,
        _ => return Colors::Exact(0),
    };
    let item = |i: usize| {
        array
            .get(i)
            .and_then(|o| doc.dereference(o).ok())
            .map(|(_, o)| o)
    };
    match item(0).and_then(|o| o.as_name().ok()) {
        Some(b"ICCBased") => {
            let n = item(1)
                .and_then(|o| o.as_stream().ok())
                .and_then(|s| number(doc, &s.dict, b"N"));
            match n {
                Some(n @ (1 | 3 | 4)) => Colors::Continuous(n as u8),
                _ => Colors::Exact(0),
            }
        }
        Some(b"Separation") => Colors::Continuous(1),
        Some(b"Indexed" | b"I") => Colors::Exact(1),
        Some(b"Lab") => Colors::Exact(3),
        Some(b"DeviceN") => {
            let n = item(1).and_then(|o| o.as_array().ok()).map_or(0, Vec::len);
            Colors::Exact(u8::try_from(n).unwrap_or(0))
        }
        Some(name) => named(name),
        None => Colors::Exact(0),
    }
}

fn named(name: &[u8]) -> Colors {
    match name {
        b"DeviceGray" | b"G" | b"CalGray" => Colors::Continuous(1),
        b"DeviceRGB" | b"RGB" | b"CalRGB" => Colors::Continuous(3),
        b"DeviceCMYK" | b"CMYK" => Colors::Continuous(4),
        _ => Colors::Exact(0),
    }
}

/// Examine une image. `display` est sa plus grande taille d'affichage en points.
pub(crate) fn inspect(
    doc: &Document,
    stream: &Stream,
    is_mask: bool,
    matte: bool,
    display: Option<(f64, f64)>,
    settings: &OptimizeSettings,
) -> Result<Info, KeepReason> {
    let dict = &stream.dict;
    if stream.content.len() < MIN_BYTES {
        return Err(KeepReason::TooSmall);
    }
    let filters = filters(doc, dict).ok_or(KeepReason::Unsupported)?;
    let kind = match filters.last().map(Vec::as_slice) {
        Some(b"DCTDecode" | b"DCT") => Kind::Jpeg,
        Some(b"JPXDecode") => Kind::Jpeg2000,
        Some(b"CCITTFaxDecode" | b"CCF" | b"JBIG2Decode") => return Err(KeepReason::Bilevel),
        _ => Kind::Raw,
    };
    let size = |key| {
        number(doc, dict, key)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n > 0)
    };
    let (Some(width), Some(height)) = (size(b"Width"), size(b"Height")) else {
        return Err(KeepReason::Unsupported);
    };
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(KeepReason::Unsupported);
    }
    let stencil = matches!(dict.get_deref(b"ImageMask", doc), Ok(Object::Boolean(true)));
    let bits = match kind {
        _ if stencil => 1,
        Kind::Raw => match number(doc, dict, b"BitsPerComponent") {
            Some(n @ (1 | 2 | 4 | 8 | 16)) => n as u8,
            _ => return Err(KeepReason::Unsupported),
        },
        _ => 8,
    };
    let colors = if stencil {
        Colors::Exact(1)
    } else {
        colors(doc, dict.get(b"ColorSpace").ok())
    };
    // Un masque par couleur compare des valeurs exactes, et /Matte lie l'image à son masque.
    let color_key = matches!(dict.get_deref(b"Mask", doc), Ok(Object::Array(_)));
    if color_key || matte || number(doc, dict, b"SMaskInData").unwrap_or(0) != 0 {
        return Err(KeepReason::Transparency);
    }
    let mut info = Info {
        kind,
        width,
        height,
        target: (width, height),
        dpi: None,
        bits,
        colors,
        is_mask,
    };
    match (kind, colors) {
        (Kind::Raw, Colors::Missing) | (_, Colors::Exact(0)) => {
            return Err(KeepReason::Unsupported);
        }
        (Kind::Jpeg | Kind::Jpeg2000, _) if !info.lossy() => {
            return Err(if is_mask {
                KeepReason::Transparency
            } else {
                KeepReason::Unsupported
            });
        }
        _ => {}
    }

    if let Some((w, h)) = display.filter(|&(w, h)| w > 0.01 && h > 0.01) {
        let dpi = (f64::from(width) / w).min(f64::from(height) / h) * 72.0;
        info.dpi = Some(dpi);
        let resizable = info.lossy() || (is_mask && bits == 8 && colors == Colors::Continuous(1));
        if let Some(max) = settings.max_dpi.map(f64::from)
            && resizable
            && dpi > max * DPI_TOLERANCE
        {
            let scale = |n: u32| ((f64::from(n) * max / dpi).ceil() as u32).max(1);
            info.target = (scale(width), scale(height));
        }
    }
    Ok(info)
}

/// Décode tous les filtres, sauf le dernier si c'est un format d'image.
fn unwrap_filters(doc: &Document, stream: &Stream, kind: Kind, limit: usize) -> Option<Vec<u8>> {
    let mut names = filters(doc, &stream.dict)?;
    if kind != Kind::Raw {
        names.pop();
    }
    if names.is_empty() {
        return Some(stream.content.clone());
    }
    let resolve = |o: &Object| -> Object {
        let Ok((_, Object::Dictionary(d))) = doc.dereference(o) else {
            return Object::Null;
        };
        let mut plain = Dictionary::new();
        for (key, value) in d {
            if let Ok((_, value)) = doc.dereference(value) {
                plain.set(key.clone(), value.clone());
            }
        }
        Object::Dictionary(plain)
    };
    let params = match stream.dict.get_deref(b"DecodeParms", doc) {
        Ok(Object::Array(a)) => a.iter().take(names.len()).map(resolve).collect(),
        Ok(d @ Object::Dictionary(_)) if names.len() == 1 && kind == Kind::Raw => vec![resolve(d)],
        Ok(Object::Dictionary(_)) if kind == Kind::Raw => return None,
        _ => vec![],
    };
    let names: Vec<Object> = names.into_iter().map(Object::Name).collect();
    let mut inner = Stream::new(dictionary! { "Filter" => names }, stream.content.clone());
    if !params.is_empty() {
        inner.dict.set("DecodeParms", params);
    }
    inner.decompressed_content_with_limit(limit).ok()
}

struct Raster {
    width: u32,
    height: u32,
    channels: u8,
    data: Vec<u8>,
}

fn jpeg_decoder(data: &[u8], out: JpegColor) -> Option<JpegDecoder<ZCursor<&[u8]>>> {
    let options = DecoderOptions::default()
        .set_strict_mode(true)
        .set_max_width(usize::from(u16::MAX))
        .set_max_height(usize::from(u16::MAX))
        .jpeg_set_out_colorspace(out);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
    decoder.decode_headers().ok()?;
    Some(decoder)
}

/// Qualité d'un JPEG sur l'échelle habituelle de libjpeg, d'après sa table de luminance.
fn jpeg_quality(data: &[u8]) -> Option<u8> {
    /// Somme de la table de luminance standard (annexe K de la norme).
    const STANDARD_SUM: f64 = 3688.0;
    let mut decoder = jpeg_decoder(data, JpegColor::Luma)?;
    let tables = decoder.raw_output().quantization_tables()?;
    let sum: u32 = tables.first()?.values.iter().map(|&v| u32::from(v)).sum();
    let percent = f64::from(sum) / STANDARD_SUM * 100.0;
    let quality = if percent <= 100.0 {
        (200.0 - percent) / 2.0
    } else {
        5000.0 / percent
    };
    Some(quality.round().clamp(1.0, 100.0) as u8)
}

fn decode_jpeg(doc: &Document, stream: &Stream, info: &Info, data: &[u8]) -> Option<Raster> {
    // /ColorTransform change le sens des composantes : cas rare, laissé tel quel.
    let has_transform = |o: &Object| {
        doc.dereference(o)
            .ok()
            .and_then(|(_, o)| o.as_dict().ok())
            .is_some_and(|d| d.has(b"ColorTransform"))
    };
    let transform = match stream.dict.get_deref(b"DecodeParms", doc) {
        Ok(Object::Array(a)) => a.iter().any(has_transform),
        Ok(other) => has_transform(other),
        Err(_) => false,
    };
    if transform {
        return None;
    }
    let out = match info.colors {
        Colors::Continuous(1) => JpegColor::Luma,
        Colors::Continuous(3) => JpegColor::RGB,
        Colors::Continuous(4) => JpegColor::CMYK,
        _ => return None,
    };
    let mut decoder = jpeg_decoder(data, out)?;
    let source = decoder.input_colorspace()?.num_components();
    let size = (info.width as usize, info.height as usize);
    if source != usize::from(info.channels()) || decoder.dimensions()? != size {
        return None;
    }
    Some(Raster {
        width: info.width,
        height: info.height,
        channels: info.channels(),
        data: decoder.decode().ok()?,
    })
}

fn decode_jpx(info: &Info, data: &[u8]) -> Option<Raster> {
    let image = hayro_jpeg2000::Image::new(data, &DecodeSettings::default()).ok()?;
    let channels = match (image.color_space(), info.colors) {
        (JpxColor::Gray, Colors::Missing | Colors::Continuous(1)) => 1,
        (JpxColor::RGB, Colors::Missing | Colors::Continuous(3)) => 3,
        (JpxColor::Icc { num_channels, .. }, Colors::Continuous(n)) if *num_channels == n => n,
        _ => return None,
    };
    let size = (info.width, info.height);
    if image.has_alpha() || (image.width(), image.height()) != size {
        return None;
    }
    let mut context = DecoderContext::default();
    let decoded = image.decode(&mut context).ok()?;
    if decoded.components().len() != usize::from(channels) {
        return None;
    }
    Some(Raster {
        width: info.width,
        height: info.height,
        channels,
        data: decoded.data_u8().ok()?,
    })
}

fn resize(raster: Raster, (width, height): (u32, u32)) -> Option<Raster> {
    if (raster.width, raster.height) == (width, height) {
        return Some(raster);
    }
    let pixel = match raster.channels {
        1 => PixelType::U8,
        3 => PixelType::U8x3,
        4 => PixelType::U8x4,
        _ => return None,
    };
    let source = ImageRef::new(raster.width, raster.height, &raster.data, pixel).ok()?;
    let mut target = Image::new(width, height, pixel);
    // Sans cela, le quatrième canal (le noir) serait pris pour de la transparence.
    let options = ResizeOptions::new().use_alpha(false);
    Resizer::new().resize(&source, &mut target, &options).ok()?;
    Some(Raster {
        width,
        height,
        channels: raster.channels,
        data: target.into_vec(),
    })
}

fn encode_jpeg(raster: &Raster, quality: u8) -> Option<Vec<u8>> {
    let size = (
        raster.width.try_into().ok()?,
        raster.height.try_into().ok()?,
    );
    let encode = |data: &[u8], color| jpeg::encode(data, size, color, quality, None).ok();
    match raster.channels {
        1 => encode(&raster.data, ColorType::Luma),
        3 => encode(&raster.data, ColorType::Rgb),
        4 => {
            // Le format YCCK d'Adobe est relu inversé : on inverse ici pour retrouver
            // exactement les mêmes valeurs, et garder /Decode tel quel.
            let inverted: Vec<u8> = raster.data.iter().map(|v| 255 - v).collect();
            encode(&inverted, ColorType::CmykAsYcck)
        }
        _ => None,
    }
}

fn zlib(data: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(8));
    encoder.write_all(data).ok()?;
    encoder.finish().ok()
}

/// Filtres PNG choisis ligne par ligne, par la plus petite somme des écarts.
fn png_filter(data: &[u8], row: usize, bpp: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / row + 1);
    let zeros = vec![0; row];
    let mut previous = zeros.as_slice();
    let mut best = vec![0; row];
    let mut candidate = vec![0; row];
    for line in data.chunks_exact(row) {
        let mut best_filter = 0;
        let mut best_score = u64::MAX;
        for filter in 0..=4u8 {
            for i in 0..row {
                let a = if i >= bpp { line[i - bpp] } else { 0 };
                let b = previous[i];
                let c = if i >= bpp { previous[i - bpp] } else { 0 };
                let predicted = match filter {
                    0 => 0,
                    1 => a,
                    2 => b,
                    3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                    _ => paeth(a, b, c),
                };
                candidate[i] = line[i].wrapping_sub(predicted);
            }
            let score = candidate
                .iter()
                .map(|&v| u64::from((v as i8).unsigned_abs()))
                .sum();
            if score < best_score {
                best_score = score;
                best_filter = filter;
                std::mem::swap(&mut best, &mut candidate);
            }
        }
        out.push(best_filter);
        out.extend_from_slice(&best);
        previous = line;
    }
    out
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let distance = |v: u8| (p - i16::from(v)).abs();
    let (da, db, dc) = (distance(a), distance(b), distance(c));
    if da <= db && da <= dc {
        a
    } else if db <= dc {
        b
    } else {
        c
    }
}

/// Compresse des échantillons bruts sans perte et renvoie les données avec leurs paramètres.
fn encode_lossless(
    data: &[u8],
    width: u32,
    channels: u8,
    bits: u8,
) -> Option<(Vec<u8>, Option<Dictionary>)> {
    let pixel_bits = usize::from(channels) * usize::from(bits);
    let row = (width as usize * pixel_bits).div_ceil(8);
    let plain = zlib(data)?;
    let filtered = zlib(&png_filter(data, row, pixel_bits.div_ceil(8)))?;
    if filtered.len() < plain.len() {
        let params = dictionary! {
            "Predictor" => 15,
            "Colors" => i64::from(channels),
            "BitsPerComponent" => i64::from(bits),
            "Columns" => i64::from(width),
        };
        Some((filtered, Some(params)))
    } else {
        Some((plain, None))
    }
}

/// Vrai si l'image a trop peu de couleurs pour être une photo.
fn is_graphic(data: &[u8], channels: u8) -> bool {
    let limit = if channels == 1 {
        GRAPHIC_GRAYS
    } else {
        GRAPHIC_COLORS
    };
    let mut seen = HashSet::with_capacity(limit + 1);
    let mut last: &[u8] = &[];
    for pixel in data.chunks_exact(usize::from(channels)) {
        if pixel != last {
            seen.insert(pixel);
            if seen.len() > limit {
                return false;
            }
            last = pixel;
        }
    }
    true
}

fn replaced(
    stream: &Stream,
    info: &Info,
    raster_bits: u8,
    action: ImageAction,
    filter: &str,
    params: Option<Dictionary>,
    content: Vec<u8>,
) -> Outcome {
    let mut dict = stream.dict.clone();
    for key in [b"DecodeParms".as_slice(), b"DL"] {
        dict.remove(key);
    }
    dict.set("Width", i64::from(info.target.0));
    dict.set("Height", i64::from(info.target.1));
    if !matches!(dict.get(b"ImageMask"), Ok(Object::Boolean(true))) {
        dict.set("BitsPerComponent", i64::from(raster_bits));
    }
    dict.set("Filter", Object::Name(filter.into()));
    if let Some(params) = params {
        dict.set("DecodeParms", params);
    }
    dict.set("Length", content.len() as i64);
    Outcome::Replaced {
        action,
        dict,
        content,
    }
}

/// Vrai si le JPEG est déjà au moins aussi compressé que demandé. Ne décode que l'en-tête.
pub(crate) fn already_compressed(
    doc: &Document,
    stream: &Stream,
    info: &Info,
    settings: &OptimizeSettings,
) -> bool {
    info.kind == Kind::Jpeg
        && !info.resized()
        && unwrap_filters(doc, stream, info.kind, usize::MAX)
            .and_then(|data| jpeg_quality(&data))
            .is_some_and(|q| q <= settings.quality)
}

/// Réencode une image et ne garde le résultat que s'il est nettement plus petit.
pub(crate) fn process(
    doc: &Document,
    stream: &Stream,
    info: &Info,
    settings: &OptimizeSettings,
) -> Outcome {
    let best = match info.kind {
        Kind::Raw => process_raw(doc, stream, info, settings),
        kind => {
            let limit = MAX_PIXELS as usize * 4;
            let Some(data) = unwrap_filters(doc, stream, kind, limit) else {
                return Outcome::Kept(KeepReason::Undecodable);
            };
            let raster = match kind {
                Kind::Jpeg => decode_jpeg(doc, stream, info, &data),
                _ => decode_jpx(info, &data),
            };
            raster.and_then(|r| lossy(stream, info, r, settings.quality))
        }
    };
    let limit = stream.content.len() as f64 * (1.0 - f64::from(settings.min_gain));
    match best {
        None => Outcome::Kept(KeepReason::Undecodable),
        Some(Outcome::Replaced { content, .. }) if content.len() as f64 >= limit => {
            Outcome::Kept(KeepReason::NoGain)
        }
        Some(outcome) => outcome,
    }
}

fn lossy(stream: &Stream, info: &Info, raster: Raster, quality: u8) -> Option<Outcome> {
    let raster = resize(raster, info.target)?;
    let content = encode_jpeg(&raster, quality)?;
    let action = ImageAction::Jpeg;
    let mut outcome = replaced(stream, info, 8, action, "DCTDecode", None, content);
    // Un JPEG 2000 peut porter lui-même son espace de couleur ; un JPEG, non.
    if let Outcome::Replaced { dict, .. } = &mut outcome
        && info.colors == Colors::Missing
    {
        let name = if raster.channels == 1 {
            "DeviceGray"
        } else {
            "DeviceRGB"
        };
        dict.set("ColorSpace", Object::Name(name.into()));
    }
    Some(outcome)
}

fn process_raw(
    doc: &Document,
    stream: &Stream,
    info: &Info,
    settings: &OptimizeSettings,
) -> Option<Outcome> {
    let channels = info.channels();
    let row = (u64::from(info.width) * u64::from(channels) * u64::from(info.bits)).div_ceil(8);
    let expected = usize::try_from(row * u64::from(info.height)).ok()?;
    let mut data = unwrap_filters(doc, stream, Kind::Raw, expected + (1 << 20))?;
    if data.len() < expected {
        return None;
    }
    data.truncate(expected);

    let photo = info.lossy() && {
        if info.bits == 16 {
            data = data.chunks_exact(2).map(|s| s[0]).collect();
        }
        !is_graphic(&data, channels)
    };
    let bits = info.bits.min(8);
    if info.resized() || photo {
        let raster = Raster {
            width: info.width,
            height: info.height,
            channels,
            data,
        };
        if photo {
            return lossy(stream, info, raster, settings.quality);
        }
        data = resize(raster, info.target)?.data;
    }
    let (content, params) = encode_lossless(&data, info.target.0, channels, bits)?;
    let action = ImageAction::Lossless;
    Some(replaced(
        stream,
        info,
        bits,
        action,
        "FlateDecode",
        params,
        content,
    ))
}
