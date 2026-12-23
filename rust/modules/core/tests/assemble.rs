//! Vérifie ce qui se perd facilement en recomposant un PDF : liens, signets,
//! formulaires, calques, héritage d'attributs, confidentialité des extraits.

use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use pdftk_core::{assemble, save_atomic, OpenOptions, Options, PageRef, Source};

/// Document de trois pages « tag-1 » à « tag-3 », avec un lien de la page 1
/// vers chacune des deux autres, deux signets, un champ par page et un calque
/// masqué en page 1. MediaBox et Rotate sont hérités de l'arbre des pages.
fn sample(tag: &str) -> Source {
    let mut doc = Document::with_version("1.7");
    let tree = doc.new_object_id();
    let pages: Vec<ObjectId> = (0..3).map(|_| doc.new_object_id()).collect();
    let layer = doc.add_object(dictionary! { "Type" => "OCG", "Name" => Object::string_literal("masque") });
    let link = |doc: &mut Document, extra: (&str, Object)| -> Object {
        let mut d = dictionary! { "Type" => "Annot", "Subtype" => "Link", "Rect" => vec![0.into(), 0.into(), 9.into(), 9.into()] };
        d.set(extra.0, extra.1);
        doc.add_object(d).into()
    };
    let to_2 = link(&mut doc, ("Dest", vec![pages[1].into(), "Fit".into()].into()));
    let to_3 = link(
        &mut doc,
        ("A", dictionary! { "S" => "GoTo", "D" => Object::string_literal("page3") }.into()),
    );
    let mut fields = Vec::new();
    for (i, &page) in pages.iter().enumerate() {
        let n = i + 1;
        let field = doc.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "FT" => "Tx", "P" => page,
            "T" => Object::string_literal(format!("champ{n}")),
            "V" => Object::string_literal(format!("SECRET-{tag}-{n}")),
            "Rect" => vec![0.into(), 0.into(), 9.into(), 9.into()],
        });
        fields.push(Object::Reference(field));
        let mut annots = vec![Object::Reference(field)];
        let mut resources = Dictionary::new();
        if i == 0 {
            annots.extend([to_2.clone(), to_3.clone()]);
            resources.set("Properties", dictionary! { "L0" => layer });
        }
        let content = doc.add_object(Stream::new(Dictionary::new(), format!("% {tag}-{n}").into_bytes()));
        doc.objects.insert(
            page,
            dictionary! { "Type" => "Page", "Parent" => tree, "Contents" => content, "Annots" => annots, "Resources" => resources }.into(),
        );
    }
    doc.objects.insert(
        tree,
        dictionary! {
            "Type" => "Pages", "Count" => 3, "Rotate" => 90,
            "Kids" => pages.iter().map(|&p| p.into()).collect::<Vec<Object>>(),
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 300.into()],
        }
        .into(),
    );
    let outlines = doc.new_object_id();
    let (one, two) = (doc.new_object_id(), doc.new_object_id());
    doc.objects.insert(outlines, dictionary! { "First" => one, "Last" => two, "Count" => 2 }.into());
    for (id, title, page) in [(one, "Debut", 0), (two, "Fin", 2)] {
        let mut d = dictionary! { "Title" => Object::string_literal(title), "Parent" => outlines, "Dest" => vec![pages[page].into(), "Fit".into()] };
        if id == one {
            d.set("Next", two);
        }
        doc.objects.insert(id, d.into());
    }
    let root = doc.add_object(dictionary! {
        "Type" => "Catalog", "Pages" => tree, "Outlines" => outlines,
        "AcroForm" => dictionary! { "Fields" => fields },
        "Names" => dictionary! { "Dests" => dictionary! { "Names" => vec![
            Object::string_literal("page3"), vec![pages[2].into(), "Fit".into()].into(),
        ] } },
        "OCProperties" => dictionary! { "OCGs" => vec![layer.into()], "D" => dictionary! { "OFF" => vec![layer.into()] } },
    });
    doc.trailer.set("Root", root);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    Source::from_bytes(format!("{tag}.pdf"), bytes, &OpenOptions::default()).unwrap()
}

/// Profil minimal : seul son en-tête compte ici.
fn profile(space: &[u8; 4]) -> Vec<u8> {
    let mut p = vec![0; 200];
    p[16..20].copy_from_slice(space);
    p[36..40].copy_from_slice(b"acsp");
    p
}

#[test]
fn photo_keeps_its_color_profile() {
    use image::{codecs::jpeg::JpegEncoder, ExtendedColorType, ImageEncoder};
    for (space, expected) in [(b"RGB ", true), (b"CMYK", false)] {
        let mut jpeg = Vec::new();
        let mut encoder = JpegEncoder::new(&mut jpeg);
        encoder.set_icc_profile(profile(space)).unwrap();
        encoder.write_image(&[90; 48], 4, 4, ExtendedColorType::Rgb8).unwrap();
        let source = Source::from_bytes("photo.jpg".into(), jpeg, &OpenOptions::default()).unwrap();
        let doc = build(&[&source], &[PageRef::new(0, 0)]);
        let kept = doc.objects.values().any(|o| {
            o.as_stream().is_ok_and(|s| s.dict.has(b"N") && s.decompressed_content().is_ok_and(|c| c == profile(space)))
        });
        assert_eq!(kept, expected);
    }
}

#[test]
fn animated_image_is_reported() {
    use image::{codecs::gif::GifEncoder, Frame, RgbaImage};
    for count in [1, 2] {
        let mut gif = Vec::new();
        GifEncoder::new(&mut gif).encode_frames((0..count).map(|_| Frame::new(RgbaImage::new(4, 4)))).unwrap();
        let source = Source::from_bytes("a.gif".into(), gif, &OpenOptions::default()).unwrap();
        assert_eq!(source.warnings.len(), count - 1);
    }
}

fn build(sources: &[&Source], pages: &[PageRef]) -> Document {
    let mut out = assemble(sources, pages, &Options::default()).unwrap().doc;
    let mut bytes = Vec::new();
    out.save_modern(&mut bytes).unwrap();
    Document::load_mem(&bytes).unwrap()
}

fn contents(doc: &Document) -> Vec<String> {
    doc.page_iter()
        .map(|p| String::from_utf8(doc.get_page_content(p)).unwrap().trim_matches(['%', ' ', '\n']).to_owned())
        .collect()
}

fn page(doc: &Document, index: usize) -> &Dictionary {
    doc.get_dictionary(doc.page_iter().nth(index).unwrap()).unwrap()
}

fn links(doc: &Document, index: usize) -> Vec<ObjectId> {
    let annots = page(doc, index).get_deref(b"Annots", doc).unwrap().as_array().unwrap();
    annots
        .iter()
        .filter_map(|a| doc.get_dictionary(a.as_reference().unwrap()).unwrap().get(b"Dest").ok())
        .map(|d| d.as_array().unwrap()[0].as_reference().unwrap())
        .collect()
}

fn catalog_dict<'a>(doc: &'a Document, key: &[u8]) -> &'a Dictionary {
    doc.catalog().unwrap().get_deref(key, doc).unwrap().as_dict().unwrap()
}

#[test]
fn reorders_across_files_and_materializes_inherited_attributes() {
    let (a, b) = (sample("a"), sample("b"));
    let turned = PageRef { rotation: 270, ..PageRef::new(1, 1) };
    let doc = build(&[&a, &b], &[PageRef::new(1, 2), PageRef::new(0, 0), turned]);
    assert_eq!(contents(&doc), ["b-3", "a-1", "b-2"]);
    assert_eq!(page(&doc, 0).get(b"Rotate").unwrap().as_i64().unwrap(), 90);
    assert!(!page(&doc, 2).has(b"Rotate"), "90 + 270 = 0");
    assert_eq!(page(&doc, 0).get(b"MediaBox").unwrap().as_array().unwrap().len(), 4);
}

#[test]
fn internal_links_follow_kept_pages_and_drop_the_others() {
    let a = sample("a");
    let doc = build(&[&a], &[PageRef::new(0, 2), PageRef::new(0, 0)]);
    let third = doc.page_iter().next().unwrap();
    assert_eq!(links(&doc, 1), [third], "la destination nommée est résolue, l'autre lien disparaît");
}

#[test]
fn an_extract_carries_nothing_from_excluded_pages() {
    let a = sample("a");
    let mut out = assemble(&[&a], &[PageRef::new(0, 0)], &Options::default()).unwrap().doc;
    let mut bytes = Vec::new();
    out.save_to(&mut bytes).unwrap(); // sans compression, pour pouvoir chercher
    let has = |needle: &str| bytes.windows(needle.len()).any(|w| w == needle.as_bytes());
    assert!(has("SECRET-a-1") && has("a-1"));
    assert!(!has("SECRET-a-2") && !has("SECRET-a-3") && !has("a-2") && !has("a-3"));
}

#[test]
fn bookmarks_are_grouped_by_file_and_filtered() {
    let (a, b) = (sample("a"), sample("b"));
    let doc = build(&[&a, &b], &[PageRef::new(0, 0), PageRef::new(1, 2)]);
    let title = |d: &Dictionary| String::from_utf8(d.get(b"Title").unwrap().as_str().unwrap().to_vec()).unwrap();
    let follow = |d: &Dictionary, key: &[u8]| doc.get_dictionary(d.get(key).unwrap().as_reference().unwrap()).unwrap().clone();
    let first = follow(catalog_dict(&doc, b"Outlines"), b"First");
    let second = follow(&first, b"Next");
    assert_eq!((title(&first), title(&second)), ("a".into(), "b".into()));
    let child = follow(&second, b"First");
    assert_eq!(title(&child), "Fin");
    assert!(!child.has(b"Next"));
}

#[test]
fn homonymous_fields_stay_independent() {
    let (a, b) = (sample("a"), sample("b"));
    let doc = build(&[&a, &b], &[PageRef::new(0, 0), PageRef::new(1, 0)]);
    let fields = catalog_dict(&doc, b"AcroForm").get_deref(b"Fields", &doc).unwrap().as_array().unwrap();
    let names: Vec<_> = fields
        .iter()
        .map(|f| doc.get_dictionary(f.as_reference().unwrap()).unwrap().get(b"T").unwrap().as_str().unwrap().to_vec())
        .collect();
    assert_eq!(names, [b"champ1".to_vec(), b"champ1_2".to_vec()]);
}

#[test]
fn hidden_layers_stay_hidden() {
    let a = sample("a");
    let doc = build(&[&a], &[PageRef::new(0, 0)]);
    let config = catalog_dict(&doc, b"OCProperties").get_deref(b"D", &doc).unwrap().as_dict().unwrap();
    assert_eq!(config.get(b"OFF").unwrap().as_array().unwrap().len(), 1);
}

#[test]
fn the_same_page_can_be_used_twice() {
    let a = sample("a");
    let doc = build(&[&a], &[PageRef::new(0, 0), PageRef::new(0, 0)]);
    assert_eq!(contents(&doc), ["a-1", "a-1"]);
    let fields = catalog_dict(&doc, b"AcroForm").get_deref(b"Fields", &doc).unwrap().as_array().unwrap();
    assert_eq!(fields.len(), 1);
}

#[test]
fn output_can_replace_an_input() {
    let dir = std::env::temp_dir().join(format!("pdftk-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("été à garder.pdf");
    let a = sample("a");
    save_atomic(&mut assemble(&[&a], &[PageRef::new(0, 0), PageRef::new(0, 1)], &Options::default()).unwrap().doc, &path).unwrap();
    let again = Source::open(&path, &OpenOptions::default()).unwrap();
    save_atomic(&mut assemble(&[&again], &[PageRef::new(0, 1)], &Options::default()).unwrap().doc, &path).unwrap();
    assert_eq!(Source::open(&path, &OpenOptions::default()).unwrap().page_count(), 1);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "aucun fichier temporaire oublié");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn lost_pdfa_conformity_is_reported() {
    let warnings = |xmp: &[u8]| {
        let mut doc = build(&[&sample("a")], &[PageRef::new(0, 0)]);
        let metadata = doc.add_object(Stream::new(dictionary! { "Type" => "Metadata", "Subtype" => "XML" }, xmp.to_vec()));
        doc.catalog_mut().unwrap().set("Metadata", metadata);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        let source = Source::from_bytes("a.pdf".into(), bytes, &OpenOptions::default()).unwrap();
        assemble(&[&source], &[PageRef::new(0, 0)], &Options::default()).unwrap().warnings.join(" ")
    };
    let elements = "<pdfaid:part>1</pdfaid:part><pdfaid:conformance>B</pdfaid:conformance>";
    let utf16: Vec<u8> = elements.encode_utf16().flat_map(u16::to_be_bytes).collect();
    assert!(warnings(elements.as_bytes()).contains("PDF/A-1b"));
    assert!(warnings(&utf16).contains("PDF/A-1b"));
    assert!(warnings(b"<x pdfaid:part=\"3\" pdfaid:conformance='U'/>").contains("PDF/A-3u"));
    assert!(warnings(b"<x pdfaid:part='4'/>").contains("PDF/A-4 "));
    assert!(!warnings(b"<x xmlns:pdfaid='http://www.aiim.org/pdfa/ns/id/'/>").contains("PDF/A"));
}
