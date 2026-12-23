//! Recherche de la taille à laquelle chaque image est affichée.

use lopdf::content::Content;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};

const MAX_CONTENT: usize = 256 * 1024 * 1024;
const MAX_DEPTH: usize = 16;
/// Garde-fou contre les formulaires imbriqués qui se multiplient.
const MAX_FORMS: usize = 20_000;

type Matrix = [f64; 6];
const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn concat(m: &Matrix, n: &Matrix) -> Matrix {
    [
        m[0] * n[0] + m[1] * n[2],
        m[0] * n[1] + m[1] * n[3],
        m[2] * n[0] + m[3] * n[2],
        m[2] * n[1] + m[3] * n[3],
        m[4] * n[0] + m[5] * n[2] + n[4],
        m[4] * n[1] + m[5] * n[3] + n[5],
    ]
}

fn matrix(operands: &[Object]) -> Option<Matrix> {
    let mut m = IDENTITY;
    if operands.len() != 6 {
        return None;
    }
    for (slot, value) in m.iter_mut().zip(operands) {
        *slot = value.as_float_f64().ok()?;
    }
    Some(m)
}

/// Plus grande taille d'affichage connue des images, en points.
#[derive(Default)]
pub(crate) struct Placements {
    sizes: HashMap<ObjectId, (f64, f64)>,
    /// Images affichées à une taille qu'on ne sait pas calculer.
    unknown: HashSet<ObjectId>,
    forms: HashSet<ObjectId>,
    form_count: usize,
}

impl Placements {
    pub(crate) fn scan(doc: &Document) -> Self {
        let pages: Vec<ObjectId> = doc.page_iter().collect();
        let mut all = pages
            .par_iter()
            .map(|&page| {
                let mut found = Self::default();
                found.page(doc, page);
                found
            })
            .reduce(Self::default, Self::merge);

        // Motifs, polices Type 3, apparences d'annotations, masques de groupe : l'échelle
        // dépend du contexte, donc la résolution de leurs images n'est pas touchée.
        for (id, object) in &doc.objects {
            let dict = match object {
                Object::Stream(s) if !all.forms.contains(id) => &s.dict,
                Object::Dictionary(d) if d.has_type(b"Font") => d,
                _ => continue,
            };
            if let Some(resources) = sub_dict(doc, dict, b"Resources") {
                all.unknown.extend(images_in(doc, resources));
            }
        }
        all
    }

    /// Taille d'affichage maximale, ou `None` si elle n'est pas sûre.
    pub(crate) fn size(&self, id: ObjectId) -> Option<(f64, f64)> {
        if self.unknown.contains(&id) {
            return None;
        }
        self.sizes.get(&id).copied()
    }

    fn merge(mut self, other: Self) -> Self {
        for (id, size) in other.sizes {
            self.add(id, size);
        }
        self.unknown.extend(other.unknown);
        self.forms.extend(other.forms);
        self
    }

    fn add(&mut self, id: ObjectId, (w, h): (f64, f64)) {
        let size = self.sizes.entry(id).or_insert((0.0, 0.0));
        size.0 = size.0.max(w);
        size.1 = size.1.max(h);
    }

    fn page(&mut self, doc: &Document, page: ObjectId) {
        let Ok(dict) = doc.get_dictionary(page) else {
            return;
        };
        let Some(resources) = inherited_resources(doc, dict) else {
            return;
        };
        let unit = dict
            .get(b"UserUnit")
            .and_then(Object::as_float_f64)
            .unwrap_or(1.0);
        match doc.get_page_content_with_limit(page, MAX_CONTENT) {
            Ok(content) => {
                let ctm = [unit, 0.0, 0.0, unit, 0.0, 0.0];
                self.content(doc, &content, resources, ctm, 0);
            }
            Err(_) => self.unknown.extend(images_in(doc, resources)),
        }
    }

    fn content(
        &mut self,
        doc: &Document,
        data: &[u8],
        resources: &Dictionary,
        mut ctm: Matrix,
        depth: usize,
    ) {
        let Ok(content) = Content::decode_strict(data) else {
            self.unknown.extend(images_in(doc, resources));
            return;
        };
        let xobjects = sub_dict(doc, resources, b"XObject");
        let mut stack = Vec::new();
        for op in &content.operations {
            match op.operator.as_str() {
                "q" => stack.push(ctm),
                "Q" => ctm = stack.pop().unwrap_or(ctm),
                "cm" => {
                    if let Some(m) = matrix(&op.operands) {
                        ctm = concat(&m, &ctm);
                    }
                }
                "Do" => {
                    let target = op
                        .operands
                        .first()
                        .and_then(|name| name.as_name().ok())
                        .and_then(|name| xobjects?.get(name).ok())
                        .and_then(|object| doc.dereference(object).ok());
                    if let Some((Some(id), Object::Stream(stream))) = target {
                        self.draw(doc, id, stream, resources, ctm, depth);
                    }
                }
                _ => {}
            }
        }
    }

    fn draw(
        &mut self,
        doc: &Document,
        id: ObjectId,
        stream: &Stream,
        parent: &Dictionary,
        ctm: Matrix,
        depth: usize,
    ) {
        match stream.dict.get(b"Subtype").and_then(Object::as_name) {
            Ok(b"Image") => {
                let size = (ctm[0].hypot(ctm[1]), ctm[2].hypot(ctm[3]));
                self.add(id, size);
                if let Ok(mask) = stream.dict.get(b"SMask").and_then(Object::as_reference) {
                    self.add(mask, size);
                }
            }
            Ok(b"Form") => {
                let resources = sub_dict(doc, &stream.dict, b"Resources").unwrap_or(parent);
                self.form_count += 1;
                let data = stream.decompressed_content_with_limit(MAX_CONTENT);
                let (Ok(data), true) = (data, depth < MAX_DEPTH && self.form_count < MAX_FORMS)
                else {
                    // Le formulaire reste hors de `forms` : ses images seront inconnues.
                    self.unknown.extend(images_in(doc, resources));
                    return;
                };
                self.forms.insert(id);
                let own = stream
                    .dict
                    .get_deref(b"Matrix", doc)
                    .and_then(Object::as_array)
                    .ok()
                    .and_then(|m| matrix(m))
                    .unwrap_or(IDENTITY);
                self.content(doc, &data, resources, concat(&own, &ctm), depth + 1);
            }
            _ => {}
        }
    }
}

fn sub_dict<'a>(doc: &'a Document, dict: &'a Dictionary, key: &[u8]) -> Option<&'a Dictionary> {
    dict.get_deref(key, doc).ok()?.as_dict().ok()
}

fn inherited_resources<'a>(doc: &'a Document, page: &'a Dictionary) -> Option<&'a Dictionary> {
    let mut node = page;
    for _ in 0..64 {
        if let Some(resources) = sub_dict(doc, node, b"Resources") {
            return Some(resources);
        }
        node = sub_dict(doc, node, b"Parent")?;
    }
    None
}

/// Images atteignables depuis des ressources, à travers les formulaires et les masques.
fn images_in(doc: &Document, resources: &Dictionary) -> HashSet<ObjectId> {
    let mut images = HashSet::new();
    let mut seen = HashSet::new();
    let mut todo = vec![resources];
    while let Some(resources) = todo.pop() {
        let Some(xobjects) = sub_dict(doc, resources, b"XObject") else {
            continue;
        };
        for (_, object) in xobjects {
            let Ok((Some(id), Object::Stream(stream))) = doc.dereference(object) else {
                continue;
            };
            if !seen.insert(id) {
                continue;
            }
            match stream.dict.get(b"Subtype").and_then(Object::as_name) {
                Ok(b"Image") => {
                    images.insert(id);
                    if let Ok(mask) = stream.dict.get(b"SMask").and_then(Object::as_reference) {
                        images.insert(mask);
                    }
                }
                Ok(b"Form") => todo.extend(sub_dict(doc, &stream.dict, b"Resources")),
                _ => {}
            }
        }
    }
    images
}
