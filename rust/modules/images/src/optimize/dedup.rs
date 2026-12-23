//! Regroupement des images enregistrées plusieurs fois à l'identique.

use lopdf::{Dictionary, Document, Object, ObjectId, Stream, Writer};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

const MAX_DEPTH: usize = 16;

/// Entrées d'image dont on compare le contenu à travers les références. Les autres
/// références, comme un calque (/OC), ne sont égales que si elles visent le même objet.
const BY_VALUE: [&[u8]; 11] = [
    b"BitsPerComponent",
    b"ColorSpace",
    b"Decode",
    b"DecodeParms",
    b"Filter",
    b"Height",
    b"ImageMask",
    b"Length",
    b"Mask",
    b"SMask",
    b"Width",
];

/// Remplace chaque copie par une seule image et renvoie le nombre de copies retirées.
///
/// Deux images sont regroupées si leurs données, leurs attributs, leur espace de couleur et
/// leurs masques sont identiques octet pour octet.
pub(crate) fn merge_images(doc: &mut Document) -> usize {
    let mut buckets: HashMap<(usize, u64), Vec<ObjectId>> = HashMap::new();
    for (&id, object) in &doc.objects {
        if let Object::Stream(stream) = object
            && is_image(&stream.dict)
        {
            let mut hasher = DefaultHasher::new();
            stream.content.hash(&mut hasher);
            let key = (stream.content.len(), hasher.finish());
            buckets.entry(key).or_default().push(id);
        }
    }

    let mut replacements: HashMap<ObjectId, ObjectId> = HashMap::new();
    for ids in buckets.into_values().filter(|ids| ids.len() > 1) {
        let mut kept: Vec<(ObjectId, &Stream, Vec<u8>)> = Vec::new();
        for id in ids {
            let Some(Object::Stream(stream)) = doc.objects.get(&id) else {
                continue;
            };
            let mut attributes = Vec::new();
            if describe_dict(doc, &stream.dict, 0, &mut attributes).is_none() {
                continue;
            }
            let same = kept
                .iter()
                .find(|(_, s, a)| *a == attributes && s.content == stream.content);
            match same {
                Some((original, ..)) => {
                    replacements.insert(id, *original);
                }
                None => kept.push((id, stream, attributes)),
            }
        }
    }
    if replacements.is_empty() {
        return 0;
    }
    doc.traverse_objects(|object| {
        if let Object::Reference(id) = object
            && let Some(original) = replacements.get(id)
        {
            *id = *original;
        }
    });
    doc.prune_objects();
    replacements.len()
}

fn is_image(dict: &Dictionary) -> bool {
    matches!(dict.get(b"Subtype").and_then(Object::as_name), Ok(b"Image"))
}

/// Écrit une forme comparable du dictionnaire. `None` si elle est trop profonde.
fn describe_dict(doc: &Document, dict: &Dictionary, depth: usize, out: &mut Vec<u8>) -> Option<()> {
    let image = is_image(dict);
    let mut entries: Vec<_> = dict.iter().collect();
    entries.sort_by_key(|(key, _)| *key);
    out.extend(entries.len().to_le_bytes());
    for (key, value) in entries {
        out.extend(key.len().to_le_bytes());
        out.extend(key);
        if image && !BY_VALUE.contains(&key.as_slice()) {
            Writer::write_object(out, value).ok()?;
        } else {
            describe(doc, value, depth + 1, out)?;
        }
    }
    Some(())
}

fn describe(doc: &Document, object: &Object, depth: usize, out: &mut Vec<u8>) -> Option<()> {
    if depth > MAX_DEPTH {
        return None;
    }
    let (_, object) = doc.dereference(object).ok()?;
    match object {
        Object::Array(items) => {
            out.push(b'[');
            out.extend(items.len().to_le_bytes());
            items
                .iter()
                .try_for_each(|item| describe(doc, item, depth + 1, out))
        }
        Object::Dictionary(dict) => {
            out.push(b'<');
            describe_dict(doc, dict, depth, out)
        }
        Object::Stream(stream) => {
            out.push(b's');
            describe_dict(doc, &stream.dict, depth, out)?;
            out.extend(stream.content.len().to_le_bytes());
            out.extend(&stream.content);
            Some(())
        }
        simple => {
            out.push(b' ');
            Writer::write_object(out, simple).ok()
        }
    }
}
