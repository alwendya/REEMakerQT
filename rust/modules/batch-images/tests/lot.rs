use batch_images::*;
use image::{DynamicImage, GenericImageView, Rgb, RgbImage, Rgba, RgbaImage};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use tempfile::TempDir;

/// Moitié haute rouge, moitié basse bleue, avec un léger dégradé.
fn sample(width: u32, height: u32) -> RgbImage {
    RgbImage::from_fn(width, height, |x, y| {
        let shade = (x * 40 / width) as u8;
        if y < height / 2 {
            Rgb([220, shade, shade])
        } else {
            Rgb([shade, shade, 220])
        }
    })
}

fn save(folder: &TempDir, name: &str, image: impl Into<DynamicImage>) -> PathBuf {
    let path = folder.path().join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.into().save(&path).unwrap();
    path
}

fn prepare(paths: &[PathBuf], settings: &Settings) -> Plan {
    let found = collect(paths, true);
    let sources = inspect(&found.inputs, &Control::default()).unwrap();
    plan(&sources, settings).unwrap()
}

fn process(paths: &[PathBuf], settings: &Settings) -> Report {
    run(&prepare(paths, settings), &Control::default())
}

fn to(folder: &TempDir) -> Settings {
    Settings::new(Destination::Folder(folder.path().to_owned()))
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn scans(jpeg: &[u8]) -> usize {
    jpeg.windows(2).filter(|w| *w == [0xFF, 0xDA]).count()
}

/// Ajoute à un JPEG des données EXIF : orientation, et une seconde page fictive (vignette).
fn with_exif(jpeg: &[u8], orientation: u8) -> Vec<u8> {
    let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".to_vec();
    exif.extend([orientation, 0, 0, 0, 0, 0, 26, 0, 0, 0, 0, 0, 0]);
    let mut out = jpeg[..2].to_vec();
    out.extend([0xFF, 0xE1]);
    out.extend((exif.len() as u16 + 2).to_be_bytes());
    out.extend(exif);
    out.extend(&jpeg[2..]);
    out
}

#[test]
fn sizes() {
    let (input, output) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let wide = save(&input, "a.png", sample(400, 200));
    let exact = |mode| Resize::Exact {
        width: 100,
        height: 100,
        mode,
    };
    let fit = |width, height| Resize::Fit { width, height };
    for (resize, upscale, expected) in [
        (Resize::None, false, (400, 200)),
        (Resize::Percent(50.0), false, (200, 100)),
        (Resize::Percent(200.0), false, (800, 400)),
        (Resize::LongEdge(100), false, (100, 50)),
        (Resize::LongEdge(1000), false, (400, 200)),
        (Resize::LongEdge(1000), true, (1000, 500)),
        (fit(Some(100), Some(100)), false, (100, 50)),
        (fit(None, Some(20)), false, (40, 20)),
        (exact(ExactMode::Crop), false, (100, 100)),
        (exact(ExactMode::Pad), false, (100, 100)),
        (exact(ExactMode::Stretch), false, (100, 100)),
    ] {
        let settings = Settings {
            resize,
            allow_upscale: upscale,
            ..to(&output)
        };
        let plan = prepare(std::slice::from_ref(&wide), &settings);
        assert_eq!(plan.items[0].after, [expected], "{resize:?}");
        let report = run(&plan, &Control::default());
        let written = image::open(&report.files[0].outputs[0]).unwrap();
        assert_eq!(written.dimensions(), expected, "{resize:?}");
        let white = written.to_rgb8()[(50.min(expected.0 - 1), 2)] == Rgb([255; 3]);
        assert_eq!(white, resize == exact(ExactMode::Pad), "{resize:?}");
    }
}

#[test]
fn every_conversion_keeps_colors() {
    let (input, output) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let sources: Vec<_> = ["a.png", "b.jpg", "c.tif", "d.bmp", "e.gif", "f.webp"]
        .iter()
        .map(|n| save(&input, n, sample(120, 80)))
        .collect();
    let mut formats = vec![
        OutputFormat::Keep,
        OutputFormat::Jpeg,
        OutputFormat::Png,
        OutputFormat::Tiff,
        OutputFormat::Bmp,
        OutputFormat::Gif,
    ];
    #[cfg(feature = "webp")]
    formats.push(OutputFormat::Webp);
    let mut checked = 0;
    for format in formats {
        let settings = Settings {
            resize: Resize::Percent(50.0),
            format,
            ..to(&output)
        };
        for file in process(&sources, &settings).files {
            if cfg!(not(feature = "webp")) && file.outcome != Outcome::Done {
                assert!(file.source.ends_with("f.webp") && format == OutputFormat::Keep);
                continue;
            }
            assert_eq!(file.outcome, Outcome::Done, "{format:?} {file:?}");
            let bytes = std::fs::read(&file.outputs[0]).unwrap();
            let written = image::load_from_memory(&bytes).unwrap().to_rgb8();
            assert_eq!(written.dimensions(), (60, 40));
            let (top, bottom) = (written[(30, 8)], written[(30, 32)]);
            assert!(top[0] > 190 && top[2] < 60, "{format:?} {file:?} {top:?}");
            assert!(bottom[2] > 190 && bottom[0] < 60, "{format:?} {file:?}");
            if file.outputs[0].extension().unwrap() == "jpg" {
                assert_eq!(scans(&bytes), 1);
            }
            checked += 1;
        }
    }
    assert!(checked >= 35);
}

#[test]
fn originals_are_never_overwritten_by_default() {
    let input = TempDir::new().unwrap();
    let jpg = save(&input, "photo.jpg", sample(200, 100));
    let png = save(&input, "photo.png", sample(200, 100));
    let before = (std::fs::read(&jpg).unwrap(), std::fs::read(&png).unwrap());
    let settings = Settings {
        resize: Resize::Percent(50.0),
        format: OutputFormat::Jpeg,
        // Même « remplacer » ne vise que les anciens résultats, pas les images du lot.
        existing: Existing::Overwrite,
        ..Settings::new(Destination::SameFolder)
    };
    let report = process(&[jpg.clone(), png.clone()], &settings);
    assert_eq!(report.done().count(), 2);
    assert_eq!(std::fs::read(&jpg).unwrap(), before.0);
    assert_eq!(std::fs::read(&png).unwrap(), before.1);
    assert_eq!(
        names(input.path()),
        ["photo (1).jpg", "photo (2).jpg", "photo.jpg", "photo.png"]
    );
}

#[test]
fn replacing_originals_is_explicit() {
    let input = TempDir::new().unwrap();
    let jpg = save(&input, "a.JPG", sample(200, 100));
    let png = save(&input, "b.png", sample(200, 100));
    let settings = Settings {
        resize: Resize::Percent(50.0),
        format: OutputFormat::Jpeg,
        ..Settings::new(Destination::ReplaceOriginals)
    };
    process(&[jpg.clone(), png.clone()], &settings);
    assert_eq!(names(input.path()), ["a.JPG", "b.jpg", "b.png"]);
    assert_eq!(image::image_dimensions(jpg).unwrap(), (100, 50));
    assert_eq!(image::image_dimensions(png).unwrap(), (200, 100));
}

#[test]
fn existing_files() {
    let (input, output) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let source = [save(&input, "a.png", sample(20, 10))];
    let with = |existing| Settings {
        existing,
        ..to(&output)
    };
    process(&source, &with(Existing::Rename));
    process(&source, &with(Existing::Rename));
    assert_eq!(names(output.path()), ["a (1).png", "a.png"]);
    let report = process(&source, &with(Existing::Skip));
    assert!(matches!(report.files[0].outcome, Outcome::Skipped(_)));
    process(&source, &with(Existing::Overwrite));
    assert_eq!(names(output.path()).len(), 2);

    // Un fichier apparu entre la préparation et l'écriture n'est pas écrasé.
    let plan = prepare(&source, &with(Existing::Rename));
    let late = &plan.items[0].outputs[0];
    std::fs::write(late, "autre").unwrap();
    let report = run(&plan, &Control::default());
    assert!(matches!(report.files[0].outcome, Outcome::Failed(_)));
    assert_eq!(std::fs::read(late).unwrap(), b"autre");
}

#[test]
fn folders_keep_their_structure() {
    let input = TempDir::new().unwrap();
    save(&input, "x/a.png", sample(20, 10));
    save(&input, "x/y/a.png", sample(20, 10));
    std::fs::write(input.path().join("x/notes.txt"), "texte").unwrap();
    let root = input.path().join("x");
    let settings = Settings::new(Destination::Folder(root.join("sortie")));
    let report = process(std::slice::from_ref(&root), &settings);
    assert_eq!(report.done().count(), 2);
    assert!(root.join("sortie/y/a.png").exists());
    // Au second passage, les résultats du premier ne sont pas repris.
    let report = process(&[root], &settings);
    assert_eq!((report.done().count(), report.files.len()), (2, 4));
}

#[test]
fn exif_orientation_is_applied_once() {
    let (input, output) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let path = save(&input, "a.jpg", sample(200, 100));
    let rotated = with_exif(&std::fs::read(&path).unwrap(), 6);
    std::fs::write(&path, rotated).unwrap();
    let plan = prepare(&[path], &to(&output));
    assert_eq!(plan.items[0].after, [(100, 200)]);
    let report = run(&plan, &Control::default());
    let bytes = std::fs::read(&report.files[0].outputs[0]).unwrap();
    let written = image::load_from_memory(&bytes).unwrap().to_rgb8();
    assert_eq!(written.dimensions(), (100, 200));
    // Tournée d'un quart de tour à droite : le haut rouge passe à droite.
    assert!(written[(80, 100)][0] > 190 && written[(20, 100)][2] > 190);
    let at = bytes.windows(6).position(|w| w == b"Exif\0\0").unwrap() + 6;
    assert_eq!(bytes[at + 18..at + 20], [0, 1], "orientation remise à 1");
    assert_eq!(bytes[at + 22..at + 26], [0; 4], "plus de vignette");
}

#[test]
fn metadata_can_be_removed() {
    let (input, output) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let path = save(&input, "a.jpg", sample(200, 100));
    let tagged = with_exif(&std::fs::read(&path).unwrap(), 1);
    std::fs::write(&path, tagged).unwrap();
    let settings = Settings {
        keep_metadata: false,
        ..to(&output)
    };
    let report = process(&[path], &settings);
    let bytes = std::fs::read(&report.files[0].outputs[0]).unwrap();
    assert!(!bytes.windows(4).any(|w| w == b"Exif"));
}

#[test]
fn transparency() {
    let (input, output) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let half = RgbaImage::from_fn(40, 40, |x, _| {
        Rgba([255, 0, 0, if x < 20 { 0 } else { 255 }])
    });
    let path = save(&input, "a.png", half);
    let with = |format| Settings {
        format,
        background: [0, 255, 0],
        ..to(&output)
    };
    let report = process(std::slice::from_ref(&path), &with(OutputFormat::Jpeg));
    let jpeg = image::open(&report.files[0].outputs[0]).unwrap().to_rgb8();
    assert!(jpeg[(5, 5)][1] > 240 && jpeg[(35, 5)][0] > 240);
    let report = process(&[path], &with(OutputFormat::Tiff));
    let tiff = image::open(&report.files[0].outputs[0]).unwrap().to_rgba8();
    assert_eq!((tiff[(5, 5)][3], tiff[(35, 5)][3]), (0, 255));
}

#[test]
fn multipage_tiff() {
    let (input, output) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let path = input.path().join("scan.tif");
    let mut encoder =
        tiff::encoder::TiffEncoder::new(std::fs::File::create(&path).unwrap()).unwrap();
    for shade in [10u8, 120, 230] {
        let data = vec![shade; 60 * 40];
        encoder
            .write_image::<tiff::encoder::colortype::Gray8>(60, 40, &data)
            .unwrap();
    }
    drop(encoder);
    let with = |format| Settings {
        resize: Resize::Percent(50.0),
        format,
        ..to(&output)
    };
    let report = process(std::slice::from_ref(&path), &with(OutputFormat::Png));
    assert_eq!(
        names(output.path()),
        ["scan-p1.png", "scan-p2.png", "scan-p3.png"]
    );
    let shades = |paths: &[PathBuf]| -> Vec<u8> {
        let shade = |p| image::open(p).unwrap().to_luma8()[(3, 3)][0];
        paths.iter().map(shade).collect()
    };
    assert_eq!(shades(&report.files[0].outputs), [10, 120, 230]);

    let report = process(&[path], &with(OutputFormat::Keep));
    let again = prepare(&report.files[0].outputs, &with(OutputFormat::Png));
    assert_eq!(
        again.items[0].source.info.as_ref().unwrap().pages,
        [(30, 20); 3]
    );
    let report = run(&again, &Control::default());
    assert_eq!(shades(&report.files[0].outputs), [10, 120, 230]);
}

#[test]
fn one_bad_file_does_not_stop_the_batch() {
    let (input, output) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let good = save(&input, "a.png", sample(20, 10));
    let cut = save(&input, "coupe.png", sample(300, 300));
    let bytes = std::fs::read(&cut).unwrap();
    std::fs::write(&cut, &bytes[..bytes.len() / 2]).unwrap();
    let text = input.path().join("faux.jpg");
    std::fs::write(&text, "pas une image").unwrap();
    let settings = Settings {
        format: OutputFormat::Jpeg,
        ..to(&output)
    };
    let report = process(&[text, cut, good], &settings);
    assert_eq!((report.done().count(), report.failed()), (1, 2));
    assert_eq!(names(output.path()), ["a.jpg"]);
}

#[test]
fn cancelling_and_estimating_write_nothing() {
    let (input, output) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let path = save(&input, "a.png", sample(200, 100));
    let settings = Settings {
        format: OutputFormat::Jpeg,
        ..to(&output)
    };
    let plan = prepare(&[path], &settings);
    let e = estimate(&plan, &Control::default()).unwrap();
    let cancel = AtomicBool::new(true);
    let control = Control {
        cancel: Some(&cancel),
        progress: None,
    };
    assert_eq!(run(&plan, &control).files[0].outcome, Outcome::Cancelled);
    assert!(names(output.path()).is_empty());
    let report = run(&plan, &Control::default());
    assert_eq!(e.estimated_size, report.files[0].new_size);
    assert_eq!((e.low, e.high), (e.estimated_size, e.estimated_size));
}

#[test]
fn invalid_settings() {
    let output = TempDir::new().unwrap();
    for settings in [
        Settings {
            quality: 0,
            ..to(&output)
        },
        Settings {
            resize: Resize::LongEdge(0),
            ..to(&output)
        },
        Settings {
            suffix: "../x".into(),
            ..to(&output)
        },
    ] {
        assert!(matches!(plan(&[], &settings), Err(Error::Settings(_))));
    }
}

#[test]
fn palette_tiff() {
    use tiff::{encoder::TiffEncoder, encoder::colortype::Gray8, tags::Tag};
    let (input, output) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let path = input.path().join("palette.tif");
    let mut encoder = TiffEncoder::new(std::fs::File::create(&path).unwrap()).unwrap();
    let mut image = encoder.new_image::<Gray8>(20, 10).unwrap();
    // La couleur 7 est un vert ; toutes les autres sont noires.
    let mut map = vec![0u16; 768];
    map[256 + 7] = 0xFFFF;
    image.encoder().write_tag(Tag::ColorMap, &map[..]).unwrap();
    image
        .encoder()
        .write_tag(Tag::PhotometricInterpretation, 3u16)
        .unwrap();
    image.write_data(&[7; 200]).unwrap();
    drop(encoder);
    let settings = Settings {
        format: OutputFormat::Png,
        ..to(&output)
    };
    let report = process(&[path], &settings);
    let written = image::open(&report.files[0].outputs[0]).unwrap().to_rgb8();
    assert_eq!(written[(4, 4)], Rgb([0, 255, 0]));
}

/// Photo de 200 x 100 pixels, rouge en haut et bleue en bas, tournée d'un quart de tour à droite.
/// La rotation y figure deux fois, comme sur un iPhone : dans le HEIC et dans les données EXIF.
#[cfg(feature = "heic")]
#[test]
fn heic_is_upright_and_becomes_a_jpeg() {
    let (input, output) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let path = input.path().join("IMG_0001.HEIC");
    std::fs::write(&path, include_bytes!("fixtures/tournee.heic")).unwrap();
    // Les iPhone produisent parfois un HEIC nommé .jpg : seul le contenu compte.
    let renamed = input.path().join("IMG_0002.jpg");
    std::fs::copy(&path, &renamed).unwrap();
    let before = std::fs::read(&path).unwrap();

    let settings = Settings::new(Destination::ReplaceOriginals);
    let plan = prepare(&[path.clone(), renamed.clone()], &settings);
    assert_eq!(
        plan.items[0].source.info.as_ref().unwrap().format,
        SourceFormat::Heic
    );
    assert_eq!(plan.items[0].after, [(100, 200)]);
    let report = run(&plan, &Control::default());
    assert_eq!(report.done().count(), 2);
    assert_eq!(std::fs::read(&path).unwrap(), before, "l'original reste");
    assert_eq!(report.files[0].outputs, [input.path().join("IMG_0001.jpg")]);

    let bytes = std::fs::read(&report.files[0].outputs[0]).unwrap();
    assert_eq!(scans(&bytes), 1);
    let written = image::load_from_memory(&bytes).unwrap().to_rgb8();
    assert_eq!(written.dimensions(), (100, 200));
    assert!(written[(80, 100)][0] > 190 && written[(20, 100)][2] > 190);
    // Un nouveau traitement ne la tourne pas une seconde fois.
    let again = prepare(&report.files[0].outputs, &to(&output));
    assert_eq!(again.items[0].after, [(100, 200)]);
}

fn output_names(plan: &Plan) -> Vec<String> {
    let name = |i: &Item| {
        i.outputs[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    };
    plan.ready().map(name).collect()
}

fn named(folder: &TempDir, template: &str, counter: Counter) -> Settings {
    Settings {
        format: OutputFormat::Jpeg,
        rename: Some(NameRule {
            template: template.into(),
            counter,
        }),
        ..to(folder)
    }
}

#[test]
fn numbering_and_rebuilt_names() {
    let (input, output) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    for name in ["x/photo 10.png", "x/photo 2.png", "x/y/a.png"] {
        save(&input, name, sample(20, 10));
    }
    std::fs::write(input.path().join("x/photo 5.png"), "abîmée").unwrap();
    let root = [input.path().join("x")];
    let names =
        |template: &str, counter| output_names(&prepare(&root, &named(&output, template, counter)));
    // Ordre de l'Explorateur, et pas de numéro perdu pour l'image illisible.
    assert_eq!(
        names("{nom} - {num}", Counter::default()),
        ["photo 2 - 001.jpg", "photo 10 - 002.jpg", "a - 003.jpg"]
    );
    let counter = Counter {
        start: 10,
        step: 5,
        digits: 1,
        per_folder: true,
    };
    assert_eq!(
        names("{dossier}{num}{ext}", counter),
        ["x10png.jpg", "x15png.jpg", "y10png.jpg"]
    );
    // Sans {num}, les noms identiques restent distincts dans chaque dossier.
    assert_eq!(
        names("été", Counter::default()),
        ["été.jpg", "été (1).jpg", "été.jpg"]
    );

    let settings = Settings {
        suffix: "-web".into(),
        ..named(&output, "vue {num}", Counter::default())
    };
    let plan = prepare(&root, &settings);
    let report = run(&plan, &Control::default());
    let written: Vec<_> = report.done().flat_map(|f| f.outputs.clone()).collect();
    assert_eq!(output_names(&plan)[0], "vue 001-web.jpg");
    assert!(written.len() == 3 && written.iter().all(|p| p.exists()));
}

#[test]
fn name_rule_problems() {
    let (input, output) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let paths = [save(&input, "a.png", sample(20, 10))];
    let with = |template| named(&output, template, Counter::default());
    let found = collect(&paths, false);
    let sources = inspect(&found.inputs, &Control::default()).unwrap();
    for bad in ["{inconnu}", "{num"] {
        assert!(matches!(
            plan(&sources, &with(bad)),
            Err(Error::Settings(_))
        ));
    }
    for bad in ["", "a:b", "CON", "{photo}", "../a"] {
        let plan = plan(&sources, &with(bad)).unwrap();
        assert!(matches!(plan.items[0].status, Status::Refused(_)), "{bad}");
    }
    // Le remplacement des originaux garde leur nom.
    let settings = Settings {
        format: OutputFormat::Keep,
        destination: Destination::ReplaceOriginals,
        ..with("b")
    };
    assert_eq!(output_names(&plan(&sources, &settings).unwrap()), ["a.png"]);
}

#[test]
fn date_taken_in_names_and_sorting() {
    let (input, output) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let path = save(&input, "b.jpg", sample(20, 10));
    let big = save(&input, "a.png", sample(400, 300));
    // EXIF minimal : le sous-répertoire EXIF contient DateTimeOriginal.
    let mut exif =
        b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x87\x69\0\x04\0\0\0\x01\0\0\0\x1a\0\0\0\0".to_vec();
    exif.extend(b"\0\x01\x90\x03\0\x02\0\0\0\x14\0\0\0\x2c\0\0\0\0");
    exif.extend(b"2024:07:14 21:05:09\0");
    let jpeg = std::fs::read(&path).unwrap();
    let mut tagged = vec![0xFF, 0xD8, 0xFF, 0xE1];
    tagged.extend((exif.len() as u16 + 2).to_be_bytes());
    tagged.extend(&exif);
    tagged.extend(&jpeg[2..]);
    std::fs::write(&path, tagged).unwrap();

    let found = collect(&[path, big], false);
    let mut sources = inspect(&found.inputs, &Control::default()).unwrap();
    let settings = named(
        &output,
        "{photo:AAAA-MM-JJ hh-mm} {num}",
        Counter::default(),
    );
    let first = plan(&sources, &settings).unwrap();
    assert_eq!(output_names(&first), ["2024-07-14 21-05 001.jpg"]);
    assert!(matches!(&first.items[1].status, Status::Refused(r) if r.contains("prise de vue")));

    let settings = named(&output, "{num}{nom}", Counter::default());
    assert_eq!(
        output_names(&plan(&sources, &settings).unwrap()),
        ["001b.jpg", "002a.jpg"]
    );
    sort(&mut sources, SortBy::Name, false);
    assert_eq!(
        output_names(&plan(&sources, &settings).unwrap()),
        ["001a.jpg", "002b.jpg"]
    );
    sort(&mut sources, SortBy::Size, false);
    assert_eq!(
        output_names(&plan(&sources, &settings).unwrap()),
        ["001b.jpg", "002a.jpg"]
    );
}

/// Insère dans un JPEG des données EXIF dont le répertoire GPS contient ces champs.
fn with_gps(jpeg: &[u8], tags: &[u16]) -> Vec<u8> {
    let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x88\x25\0\x04\0\0\0\x01\0\0\0\x1a\0\0\0\0".to_vec();
    exif.extend((tags.len() as u16).to_be_bytes());
    for tag in tags {
        exif.extend(tag.to_be_bytes());
        // Trois fractions, toutes lues au début du bloc : seule leur présence compte ici.
        exif.extend([0, 5, 0, 0, 0, 3, 0, 0, 0, 0]);
    }
    exif.extend([0; 4]);
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
    out.extend((exif.len() as u16 + 2).to_be_bytes());
    out.extend(exif);
    out.extend(&jpeg[2..]);
    out
}

#[test]
fn kept_position_is_reported() {
    let (input, output) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let located = save(&input, "ici.jpg", sample(200, 100));
    let empty = save(&input, "vide.jpg", sample(200, 100));
    let jpeg = std::fs::read(&located).unwrap();
    std::fs::write(&located, with_gps(&jpeg, &[1, 2, 3, 4])).unwrap();
    std::fs::write(&empty, with_gps(&jpeg, &[0])).unwrap();
    let paths = [located, empty];

    // Annonce du plan, compte rendu, et contenu réel du fichier écrit doivent s'accorder.
    let check = |settings: Settings, expected: bool| {
        let plan = prepare(&paths, &settings);
        assert_eq!([plan.items[0].gps, plan.items[1].gps], [expected, false]);
        let report = run(&plan, &Control::default());
        assert_eq!([report.files[0].gps, report.files[1].gps], [expected, false]);
        let written = prepare(&report.files[0].outputs, &to(&output));
        assert_eq!(written.items[0].gps, expected);
    };
    let small = Settings {
        resize: Resize::LongEdge(50),
        ..to(&output)
    };
    check(small.clone(), true);
    check(to(&output), true);
    check(Settings { format: OutputFormat::Png, ..small.clone() }, true);
    check(Settings { format: OutputFormat::Bmp, ..small.clone() }, false);
    check(Settings { keep_metadata: false, ..small }, false);
}

/// « Aucun gain » doit rendre l'original, pas les octets modifiés pendant la lecture des pages.
#[test]
fn tiff_kept_as_is_is_the_original() {
    use tiff::encoder::{TiffEncoder, colortype::Gray8};
    use tiff::tags::Tag;
    let (input, output) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    // Du bruit : le réencodage ne peut pas être plus léger.
    let noise = |n: u32| {
        let mut seed = n + 1;
        let mut next = || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as u8
        };
        (0..4096).map(|_| next()).collect::<Vec<_>>()
    };
    let pages = input.path().join("pages.tif");
    let mut encoder = TiffEncoder::new(std::fs::File::create(&pages).unwrap()).unwrap();
    for n in 0..3 {
        encoder.write_image::<Gray8>(64, 64, &noise(n)).unwrap();
    }
    let palette = input.path().join("palette.tif");
    let mut encoder = TiffEncoder::new(std::fs::File::create(&palette).unwrap()).unwrap();
    let mut image = encoder.new_image::<Gray8>(64, 64).unwrap();
    image.encoder().write_tag(Tag::PhotometricInterpretation, 3u16).unwrap();
    image.encoder().write_tag(Tag::ColorMap, &(0..768u16).map(|i| i * 85).collect::<Vec<_>>()[..]).unwrap();
    image.write_data(&noise(9)).unwrap();

    let before = [&pages, &palette].map(|p| std::fs::read(p).unwrap());
    let mut settings = to(&output);
    settings.format = OutputFormat::Tiff;
    for destination in [settings.destination.clone(), Destination::ReplaceOriginals] {
        let folder = if destination == Destination::ReplaceOriginals { input.path() } else { output.path() };
        settings.destination = destination;
        let report = process(&[pages.clone(), palette.clone()], &settings);
        assert_eq!(report.done().count(), 2);
        for (name, before) in ["pages.tif", "palette.tif"].iter().zip(&before) {
            assert!(std::fs::read(folder.join(name)).unwrap() == *before, "{name}");
        }
    }
}
