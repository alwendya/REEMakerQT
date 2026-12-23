use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};
use pdf_images::{
    Control, Error, EstimateMode, ExportOptions, ImageFormat, KeepReason, OpenOptions,
    OptimizeSettings, Optimizer, PageRenderer, PageSelection,
};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

const SIDE: u32 = 600;

/// Dégradé avec un léger bruit : compressible en JPEG, et avec beaucoup de couleurs.
fn photo(channels: usize) -> Vec<u8> {
    let mut noise = 7u32;
    let mut data = Vec::new();
    for y in 0..SIDE {
        for x in 0..SIDE {
            for c in 0..channels as u32 {
                noise = noise.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                data.push(((x * (c + 1) + y * 2) / 12 + (noise >> 28)) as u8);
            }
        }
    }
    data
}

fn image(colors: impl Into<Object>, data: Vec<u8>) -> Stream {
    let dict = dictionary! {
        "Type" => "XObject", "Subtype" => "Image",
        "Width" => i64::from(SIDE), "Height" => i64::from(SIDE),
        "BitsPerComponent" => 8, "ColorSpace" => colors,
    };
    let mut stream = Stream::new(dict, data);
    stream.compress().unwrap();
    stream
}

/// PDF d'une page de 144 points de côté, entièrement couverte par l'image.
fn pdf(build: impl FnOnce(&mut Document) -> ObjectId) -> Vec<u8> {
    let mut doc = Document::with_version("1.4");
    let image = build(&mut doc);
    let content = doc.add_object(Stream::new(
        Dictionary::new(),
        b"q 144 0 0 144 0 0 cm /I Do Q".to_vec(),
    ));
    let pages = doc.new_object_id();
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => content,
        "MediaBox" => vec![0.into(), 0.into(), 144.into(), 144.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "I" => image } },
    });
    doc.set_object(
        pages,
        dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 },
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    bytes
}

fn output(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

/// Allège le PDF, vérifie que l'estimation est juste, et renvoie ses images.
fn compress(name: &str, input: Vec<u8>) -> Vec<Stream> {
    let mut optimizer = Optimizer::from_bytes(input, &OpenOptions::default()).unwrap();
    let settings = OptimizeSettings::balanced();
    let control = Control::default();
    let estimate = optimizer
        .estimate(&settings, EstimateMode::Sample, &control)
        .unwrap();
    let path = output(name);
    let report = optimizer.write(&settings, &path, &control).unwrap();
    assert!(estimate.is_exact());
    assert!(estimate.estimated_size.abs_diff(report.final_size) <= 8);
    assert_eq!(std::fs::metadata(&path).unwrap().len(), report.final_size);
    let doc = Document::load(&path).unwrap();
    doc.objects
        .into_values()
        .filter_map(|o| match o {
            Object::Stream(s) if s.dict.has(b"Width") => Some(s),
            _ => None,
        })
        .collect()
}

#[test]
fn keeps_color_space_and_reduces_resolution() {
    for (name, channels) in [("DeviceGray", 1), ("DeviceRGB", 3), ("DeviceCMYK", 4)] {
        let input = pdf(|doc| doc.add_object(image(name, photo(channels))));
        let images = compress(&format!("{name}.pdf"), input);
        let dict = &images[0].dict;
        assert_eq!(
            dict.get(b"ColorSpace").unwrap().as_name().unwrap(),
            name.as_bytes()
        );
        assert_eq!(
            dict.get(b"Filter").unwrap().as_name().unwrap(),
            b"DCTDecode"
        );
        assert_eq!(dict.get(b"Width").unwrap().as_i64().unwrap(), 300);
    }
}

#[test]
fn soft_mask_stays_lossless() {
    let input = pdf(|doc| {
        let mask = doc.add_object(image("DeviceGray", photo(1)));
        let mut picture = image("DeviceRGB", photo(3));
        picture.dict.set("SMask", mask);
        doc.add_object(picture)
    });
    let images = compress("masque.pdf", input);
    let (with, mask): (Vec<_>, Vec<_>) = images.iter().partition(|s| s.dict.has(b"SMask"));
    assert_eq!(
        with[0].dict.get(b"Filter").unwrap().as_name().unwrap(),
        b"DCTDecode"
    );
    assert_eq!(
        mask[0].dict.get(b"Filter").unwrap().as_name().unwrap(),
        b"FlateDecode"
    );
}

#[test]
fn color_key_mask_is_untouched_and_original_copied() {
    let input = pdf(|doc| {
        let mut picture = image("DeviceGray", photo(1));
        picture.dict.set("Mask", vec![0.into(), 3.into()]);
        doc.add_object(picture)
    });
    let mut optimizer = Optimizer::from_bytes(input, &OpenOptions::default()).unwrap();
    let settings = OptimizeSettings::screen();
    let estimate = optimizer
        .estimate(&settings, EstimateMode::Full, &Control::default())
        .unwrap();
    assert_eq!(estimate.details[0].result, Err(KeepReason::Transparency));
}

#[test]
fn stream_without_length_is_refused() {
    let mut input = pdf(|doc| doc.add_object(image("DeviceRGB", photo(3))));
    let at = input.windows(8).position(|w| w == b"/Length ").unwrap();
    input[at..at + 8].copy_from_slice(b"/Longue ");
    let result = Optimizer::from_bytes(input, &OpenOptions::default());
    assert!(matches!(result, Err(Error::Damaged)));
}

#[test]
fn lost_object_is_refused() {
    let mut input = pdf(|doc| doc.add_object(image("DeviceRGB", photo(3))));
    // Abîme l'en-tête du flux de contenu, comme un fichier mal transféré.
    let at = input
        .windows(8)
        .rposition(|w| w == b"endobj\n3")
        .map(|i| i + 7);
    let at = at.unwrap_or_else(|| input.windows(7).position(|w| w == b"2 0 obj").unwrap());
    input[at..at + 7].copy_from_slice(b"garbage");
    let result = Optimizer::from_bytes(input, &OpenOptions::default());
    assert!(matches!(result, Err(Error::Damaged | Error::InvalidPdf(_))));
}

#[test]
fn cancel_leaves_no_file() {
    let input = pdf(|doc| doc.add_object(image("DeviceRGB", photo(3))));
    let mut optimizer = Optimizer::from_bytes(input, &OpenOptions::default()).unwrap();
    let cancel = AtomicBool::new(true);
    let control = Control {
        cancel: Some(&cancel),
        progress: None,
    };
    let path = output("annule.pdf");
    let result = optimizer.write(&OptimizeSettings::default(), &path, &control);
    assert!(matches!(result, Err(Error::Cancelled)));
    assert!(!path.exists());
}

#[test]
fn exports_requested_size() {
    let input = pdf(|doc| doc.add_object(image("DeviceRGB", photo(3))));
    let renderer = PageRenderer::from_bytes(input, None).unwrap();
    let options = ExportOptions {
        dpi: 100.0,
        ..Default::default()
    };
    let png = renderer.render(1, &options).unwrap();
    assert_eq!(png[16..24], [0, 0, 0, 200, 0, 0, 0, 200]);
    let jpeg = ExportOptions {
        format: ImageFormat::Jpeg { quality: 80 },
        ..options
    };
    assert!(
        renderer
            .render(1, &jpeg)
            .unwrap()
            .starts_with(&[0xFF, 0xD8])
    );

    let dir = output("export");
    let control = Control::default();
    let run = |force| renderer.export(&PageSelection::All, &jpeg, &dir, "p", force, &control);
    let files = run(true).unwrap();
    assert_eq!(files, [dir.join("p_001.jpg")]);
    assert!(matches!(run(false), Err(Error::Exists(_))));
}

/// PDF d'une page qui dessine trois images, chacune avec son propre masque.
fn three_images(change: impl Fn(usize, &mut Document, &mut Stream)) -> Vec<u8> {
    let mut doc = Document::with_version("1.4");
    let mut names = Dictionary::new();
    let mut content = String::new();
    for i in 0..3 {
        let mask = doc.add_object(image("DeviceGray", photo(1)));
        let mut picture = image("DeviceRGB", photo(3));
        picture.dict.set("SMask", mask);
        change(i, &mut doc, &mut picture);
        names.set(format!("I{i}"), doc.add_object(picture));
        content += &format!("q 40 0 0 40 {} 0 cm /I{i} Do Q\n", i * 45);
    }
    let content = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
    let pages = doc.new_object_id();
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => content,
        "MediaBox" => vec![0.into(), 0.into(), 144.into(), 144.into()],
        "Resources" => dictionary! { "XObject" => names },
    });
    doc.set_object(
        pages,
        dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 },
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    bytes
}

fn duplicates(input: Vec<u8>) -> usize {
    Optimizer::from_bytes(input, &OpenOptions::default())
        .unwrap()
        .duplicate_count()
}

#[test]
fn identical_images_are_merged() {
    // Deux copies de l'image et deux copies du masque disparaissent.
    let input = three_images(|_, _, _| {});
    assert_eq!(duplicates(input.clone()), 4);
    assert_eq!(compress("copies.pdf", input).len(), 2);
}

#[test]
fn images_with_any_difference_are_not_merged() {
    // Masque différent pour la dernière image : son masque et elle restent à part.
    let input = three_images(|i, doc, picture| {
        if i == 2 {
            let mut data = photo(1);
            data[0] ^= 1;
            let mask = doc.add_object(image("DeviceGray", data));
            picture.dict.set("SMask", mask);
        }
    });
    assert_eq!(duplicates(input), 2);
    let input = three_images(|i, _, picture| {
        picture.dict.set("Interpolate", i == 2);
    });
    assert_eq!(duplicates(input), 3);
    // Calques distincts, même s'ils ont le même contenu.
    let input = three_images(|_, doc, picture| {
        let layer = doc.add_object(dictionary! { "Type" => "OCG" });
        picture.dict.set("OC", layer);
    });
    assert_eq!(duplicates(input), 2);
}

/// Couleurs moyennes d'un PNG RVB rendu par l'export.
fn average(pdf: Vec<u8>) -> [f64; 3] {
    let options = ExportOptions {
        dpi: 72.0,
        ..Default::default()
    };
    let png = PageRenderer::from_bytes(pdf, None)
        .and_then(|r| r.render(1, &options))
        .unwrap();
    let mut reader = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .unwrap();
    let mut data = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut data).unwrap();
    let count = data.len() as f64 / 3.0;
    let sum = |c| {
        data.iter()
            .skip(c)
            .step_by(3)
            .map(|&v| f64::from(v))
            .sum::<f64>()
    };
    [0, 1, 2].map(|c| sum(c) / count)
}

#[test]
fn colors_survive_compression() {
    for (name, color) in [
        ("DeviceRGB", vec![200, 40, 90]),
        ("DeviceCMYK", vec![30, 180, 60, 20]),
        ("DeviceGray", vec![120]),
    ] {
        let mut data = photo(color.len());
        for (i, value) in data.iter_mut().enumerate() {
            *value = color[i % color.len()] + *value / 8;
        }
        let input = pdf(|doc| doc.add_object(image(name, data)));
        let before = average(input.clone());
        let file = format!("couleur-{name}.pdf");
        compress(&file, input);
        let after = average(std::fs::read(output(&file)).unwrap());
        for (b, a) in before.iter().zip(after) {
            assert!((b - a).abs() < 2.0, "{name} : {before:?} -> {after:?}");
        }
    }
}
