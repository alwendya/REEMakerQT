//! Allègement d'un PDF : recompression des images et estimation de la taille finale.

mod codec;
mod dedup;
mod estimate;
mod scan;

pub use estimate::{Estimate, EstimateMode};

use crate::{Control, Error, Result};
use codec::{Info, Outcome};
use lopdf::xref::{XrefEntry, XrefType};
use lopdf::{Document, LoadOptions, Object, ObjectId, SaveOptions, Writer};
use rayon::prelude::*;
use scan::Placements;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, BufWriter, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, PoisonError};

/// Mémoire allouée aux images décodées en même temps.
const DECODE_BUDGET: u64 = 1 << 30;

#[derive(Clone, Debug, PartialEq)]
pub struct OptimizeSettings {
    /// Qualité JPEG, de 1 à 100.
    pub quality: u8,
    /// Résolution maximale à l'affichage. `None` : aucune image n'est réduite.
    pub max_dpi: Option<f32>,
    /// Gain minimal, de 0 à 1, pour remplacer une image.
    pub min_gain: f32,
}

impl OptimizeSettings {
    /// Pour l'envoi par courriel et la lecture à l'écran.
    pub fn screen() -> Self {
        Self::new(60, 110.0)
    }

    /// Bon compromis pour les documents de bureau.
    pub fn balanced() -> Self {
        Self::new(75, 150.0)
    }

    /// Pour l'impression.
    pub fn print() -> Self {
        Self::new(85, 300.0)
    }

    fn new(quality: u8, max_dpi: f32) -> Self {
        Self {
            quality,
            max_dpi: Some(max_dpi),
            min_gain: 0.05,
        }
    }

    fn validate(&self) -> Result<()> {
        let error = if !(1..=100).contains(&self.quality) {
            "la qualité doit être entre 1 et 100"
        } else if self.max_dpi.is_some_and(|d| !(10.0..=2400.0).contains(&d)) {
            "la résolution doit être entre 10 et 2400 ppp"
        } else if !(0.0..1.0).contains(&self.min_gain) {
            "le gain minimal doit être entre 0 et 1"
        } else {
            return Ok(());
        };
        Err(Error::Settings(error.into()))
    }
}

impl Default for OptimizeSettings {
    fn default() -> Self {
        Self::balanced()
    }
}

#[derive(Clone, Debug, Default)]
pub struct OpenOptions {
    pub password: Option<String>,
    /// Accepter de produire un fichier sans protection à partir d'un PDF protégé.
    pub allow_unprotected: bool,
    /// Accepter d'invalider une signature électronique.
    pub allow_signed: bool,
    /// Accepter un PDF abîmé, au risque de perdre ce que la lecture n'a pas récupéré.
    pub allow_damaged: bool,
}

/// Ce qui est fait d'une image remplacée.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageAction {
    Jpeg,
    /// Recompression sans perte (dessins, captures, palettes, masques).
    Lossless,
}

/// Pourquoi une image reste telle quelle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeepReason {
    TooSmall,
    /// Noir et blanc déjà compressé en CCITT ou JBIG2.
    Bilevel,
    /// Transparence liée aux valeurs exactes des pixels.
    Transparency,
    /// Déjà au moins aussi compressée que demandé.
    AlreadyCompressed,
    NoGain,
    Unsupported,
    Undecodable,
}

#[derive(Clone, Debug)]
pub struct ImageDetail {
    /// Numéro de l'objet dans le PDF.
    pub object: u32,
    pub width: u32,
    pub height: u32,
    /// Résolution à l'affichage, si elle est connue.
    pub dpi: Option<f64>,
    pub original_size: u64,
    /// Taille après traitement, égale à l'originale si l'image est conservée.
    pub new_size: u64,
    pub new_dimensions: (u32, u32),
    pub result: std::result::Result<ImageAction, KeepReason>,
}

/// Bilan d'une écriture.
#[derive(Clone, Debug)]
pub struct Report {
    pub original_size: u64,
    pub final_size: u64,
    pub images_replaced: usize,
    pub images_total: usize,
    /// Aucun gain : le fichier de sortie est une copie de l'original.
    pub copied_original: bool,
}

/// PDF ouvert pour l'allègement.
///
/// Les images déjà traitées pour une estimation sont réutilisées par
/// [`write`](Self::write) tant que les réglages ne changent pas.
pub struct Optimizer {
    original: Vec<u8>,
    doc: Document,
    /// Taille du document réécrit avec ses images d'origine.
    base_size: u64,
    /// Copies d'images retirées à l'ouverture.
    duplicates: usize,
    images: Vec<ObjectId>,
    masks: HashSet<ObjectId>,
    matte: HashSet<ObjectId>,
    placements: Placements,
    cache: Option<(OptimizeSettings, HashMap<ObjectId, Outcome>)>,
}

impl Optimizer {
    pub fn open(path: impl AsRef<Path>, options: &OpenOptions) -> Result<Self> {
        let path = path.as_ref();
        Self::from_bytes(fs::read(path).map_err(|e| Error::file(path, e))?, options)
    }

    pub fn from_bytes(original: Vec<u8>, options: &OpenOptions) -> Result<Self> {
        let load = LoadOptions {
            password: options.password.clone(),
            ..Default::default()
        };
        let mut doc = guard(|| Document::load_mem_with_options(&original, load))
            .ok_or_else(|| Error::InvalidPdf("structure inattendue".into()))?
            .map_err(|e| match e {
                lopdf::Error::InvalidPassword => Error::Password,
                e => Error::InvalidPdf(e.to_string()),
            })?;
        if doc.is_encrypted() {
            return Err(Error::Password);
        }
        if doc.was_encrypted() && !options.allow_unprotected {
            return Err(Error::WouldRemoveProtection);
        }
        if doc.page_iter().next().is_none() {
            return Err(Error::InvalidPdf("aucune page trouvée".into()));
        }
        if !options.allow_signed && is_signed(&doc) {
            return Err(Error::WouldBreakSignature);
        }

        if !options.allow_damaged && is_damaged(&mut doc) {
            return Err(Error::Damaged);
        }

        doc.prune_objects();
        let duplicates = dedup::merge_images(&mut doc);
        doc.max_id = doc.objects.keys().map(|id| id.0).max().unwrap_or(0);
        compress_plain_streams(&mut doc);
        let placements = guard(|| Placements::scan(&doc))
            .ok_or_else(|| Error::InvalidPdf("contenu de page inattendu".into()))?;

        let mut images = Vec::new();
        let mut masks = HashSet::new();
        let mut matte = HashSet::new();
        for (&id, object) in &doc.objects {
            let Object::Stream(stream) = object else {
                continue;
            };
            if !matches!(
                stream.dict.get(b"Subtype").and_then(Object::as_name),
                Ok(b"Image")
            ) {
                continue;
            }
            images.push(id);
            if let Ok((Some(mask), Object::Stream(s))) = stream
                .dict
                .get(b"SMask")
                .and_then(|mask| doc.dereference(mask))
            {
                masks.insert(mask);
                if s.dict.has(b"Matte") {
                    matte.extend([id, mask]);
                }
            }
        }
        let mut optimizer = Self {
            original,
            doc,
            base_size: 0,
            duplicates,
            images,
            masks,
            matte,
            placements,
            cache: None,
        };
        let mut counter = CountingWriter(0);
        optimizer.save(&mut counter)?;
        optimizer.base_size = counter.0;
        Ok(optimizer)
    }

    pub fn original_size(&self) -> u64 {
        self.original.len() as u64
    }

    /// Nombre d'images différentes, sans les copies.
    pub fn image_count(&self) -> usize {
        self.images.len()
    }

    /// Nombre de copies identiques regroupées, dont les estimations tiennent compte.
    pub fn duplicate_count(&self) -> usize {
        self.duplicates
    }

    /// Écrit le PDF allégé. Si le résultat n'est pas plus petit, copie l'original.
    ///
    /// Le fichier est écrit à côté, relu, puis mis en place : `path` n'est remplacé
    /// qu'après vérification, et peut être le fichier d'entrée.
    pub fn write(
        &mut self,
        settings: &OptimizeSettings,
        path: impl AsRef<Path>,
        control: &Control<'_>,
    ) -> Result<Report> {
        let path = path.as_ref();
        let infos = self.prepare(settings)?;
        let todo: Vec<_> = infos.iter().collect();
        self.process(settings, &todo, control)?;
        control.check()?;

        let (output, images_replaced) = self.assemble()?;
        let copied_original = output.len() >= self.original.len();
        let bytes = if copied_original {
            &self.original
        } else {
            &output
        };
        if !copied_original {
            let pages = guard(|| Document::load_mem(&output))
                .and_then(|r| r.ok())
                .map(|d| d.page_iter().count());
            if pages != Some(self.doc.page_iter().count()) {
                return Err(Error::Verification("nombre de pages différent".into()));
            }
        }
        write_atomically(path, bytes).map_err(|e| Error::file(path, e))?;
        Ok(Report {
            original_size: self.original_size(),
            final_size: bytes.len() as u64,
            images_replaced: if copied_original { 0 } else { images_replaced },
            images_total: self.images.len(),
            copied_original,
        })
    }

    /// Examine les images, et vide le cache si les réglages ont changé.
    fn prepare(
        &mut self,
        settings: &OptimizeSettings,
    ) -> Result<HashMap<ObjectId, std::result::Result<Info, KeepReason>>> {
        settings.validate()?;
        if self.cache.as_ref().is_none_or(|(s, _)| s != settings) {
            self.cache = Some((settings.clone(), HashMap::new()));
        }
        Ok(self
            .images
            .par_iter()
            .filter_map(|&id| {
                let stream = self.stream(id)?;
                let info = codec::inspect(
                    &self.doc,
                    stream,
                    self.masks.contains(&id),
                    self.matte.contains(&id),
                    self.placements.size(id),
                    settings,
                )
                .and_then(|info| {
                    if codec::already_compressed(&self.doc, stream, &info, settings) {
                        Err(KeepReason::AlreadyCompressed)
                    } else {
                        Ok(info)
                    }
                });
                Some((id, info))
            })
            .collect())
    }

    fn stream(&self, id: ObjectId) -> Option<&lopdf::Stream> {
        self.doc.objects.get(&id)?.as_stream().ok()
    }

    fn outcomes(&self) -> Option<&HashMap<ObjectId, Outcome>> {
        self.cache.as_ref().map(|(_, outcomes)| outcomes)
    }

    /// Réencode les images demandées qui ne sont pas déjà dans le cache.
    fn process(
        &mut self,
        settings: &OptimizeSettings,
        images: &[(&ObjectId, &std::result::Result<Info, KeepReason>)],
        control: &Control<'_>,
    ) -> Result<()> {
        let todo: Vec<_> = images
            .iter()
            .filter_map(|(id, info)| Some((**id, info.as_ref().ok()?)))
            .filter(|(id, _)| self.outcomes().is_none_or(|o| !o.contains_key(id)))
            .collect();
        let counter = control.counter(todo.len());
        let budget = Budget::default();
        let done: Vec<_> = todo
            .into_par_iter()
            .map(|(id, info)| {
                control.check()?;
                let _permit = budget.take(info.memory());
                let outcome = self
                    .stream(id)
                    .and_then(|s| guard(|| codec::process(&self.doc, s, info, settings)))
                    .unwrap_or(Outcome::Kept(KeepReason::Undecodable));
                counter.step();
                Ok((id, outcome))
            })
            .collect::<Result<_>>()?;
        if let Some((_, outcomes)) = &mut self.cache {
            outcomes.extend(done);
        }
        Ok(())
    }

    /// Produit le PDF avec les images du cache, puis remet le document dans son état initial.
    fn assemble(&mut self) -> Result<(Vec<u8>, usize)> {
        let mut cache = self.cache.take();
        let mut replaced = 0;
        if let Some((_, outcomes)) = &mut cache {
            replaced = self.swap(outcomes);
        }
        let mut output = Vec::new();
        let saved = self.save(&mut output);
        if let Some((_, outcomes)) = &mut cache {
            self.swap(outcomes);
        }
        self.cache = cache;
        saved.map(|()| (output, replaced))
    }

    fn swap(&mut self, outcomes: &mut HashMap<ObjectId, Outcome>) -> usize {
        let mut count = 0;
        for (id, outcome) in outcomes {
            if let Outcome::Replaced { dict, content, .. } = outcome
                && let Some(Object::Stream(stream)) = self.doc.objects.get_mut(id)
            {
                std::mem::swap(dict, &mut stream.dict);
                std::mem::swap(content, &mut stream.content);
                count += 1;
            }
        }
        count
    }

    fn save(&mut self, target: &mut impl Write) -> Result<()> {
        // Un fichier sans flux d'objets reste ainsi : PDF/A-1 et d'anciens outils l'exigent.
        let modern = matches!(
            self.doc.reference_table.cross_reference_type,
            XrefType::CrossReferenceStream
        );
        let options = SaveOptions::builder()
            .use_object_streams(modern)
            .use_xref_streams(modern)
            .compression_level(9)
            .build();
        self.doc
            .save_with_options(target, options)
            .map_err(|e| Error::Encode(e.to_string()))
    }

    /// Variation de taille du fichier si l'image est remplacée par ce résultat.
    fn delta(&self, id: ObjectId, outcome: &Outcome) -> i64 {
        let (Outcome::Replaced { dict, content, .. }, Some(stream)) = (outcome, self.stream(id))
        else {
            return 0;
        };
        let written = |dict: &lopdf::Dictionary| {
            let mut counter = CountingWriter(0);
            let _ = Writer::write_object(&mut counter, &Object::Dictionary(dict.clone()));
            counter.0 as i64
        };
        content.len() as i64 - stream.content.len() as i64 + written(dict) - written(&stream.dict)
    }
}

/// Isole les bibliothèques de décodage : un fichier piégé ne doit pas fermer l'application.
fn guard<T>(f: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(f)).ok()
}

fn is_signed(doc: &Document) -> bool {
    doc.objects.values().any(|object| {
        let Ok(dict) = object.as_dict() else {
            return false;
        };
        // /ByteRange n'existe que dans un dictionnaire de signature, en général à part,
        // parfois directement dans la valeur du champ.
        let signature = |d: &lopdf::Dictionary| d.has(b"ByteRange") && d.has(b"Contents");
        signature(dict)
            || dict
                .get(b"V")
                .and_then(Object::as_dict)
                .is_ok_and(signature)
    })
}

/// Vrai si la table des objets a dû être reconstruite, ou si un objet annoncé et utilisé
/// n'a pas pu être lu, ou si un flux de longueur inconnue a été lu vide : la lecture l'ignore
/// sans erreur, et il manquerait à la sortie.
fn is_damaged(doc: &mut Document) -> bool {
    doc.xref_recovery.is_some()
        || doc.traverse_objects(|_| {}).into_iter().any(|id| {
            if let Some(Object::Stream(stream)) = doc.objects.get(&id) {
                let length = stream.dict.get(b"Length").and_then(|l| doc.dereference(l));
                return stream.content.is_empty()
                    && !length.is_ok_and(|(_, l)| l.as_float().is_ok_and(|v| v == 0.0));
            }
            !doc.objects.contains_key(&id)
                && doc.reference_table.get(id.0).is_some_and(|entry| {
                    matches!(
                        entry,
                        XrefEntry::Normal { .. } | XrefEntry::Compressed { .. }
                    )
                })
        })
}

/// Compresse les flux enregistrés en clair, hors images et métadonnées XMP.
fn compress_plain_streams(doc: &mut Document) {
    doc.objects.par_iter_mut().for_each(|(_, object)| {
        if let Object::Stream(stream) = object
            && !stream.dict.has(b"Filter")
            && !stream.dict.has(b"F")
            && !stream.dict.has_type(b"Metadata")
            && !matches!(
                stream.dict.get(b"Subtype").and_then(Object::as_name),
                Ok(b"Image")
            )
        {
            // Un échec laisse le flux tel quel.
            let _ = stream.compress();
        }
    });
}

fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut name = path
        .file_name()
        .ok_or(io::ErrorKind::InvalidInput)?
        .to_owned();
    name.push(format!(".{}.tmp", std::process::id()));
    let temporary: PathBuf = path.with_file_name(name);
    let result = (|| {
        let mut file = BufWriter::new(fs::File::create_new(&temporary)?);
        file.write_all(bytes)?;
        file.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

struct CountingWriter(u64);

impl Write for CountingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Limite la mémoire des décodages simultanés.
#[derive(Default)]
struct Budget {
    used: Mutex<u64>,
    freed: Condvar,
}

struct Permit<'a>(&'a Budget, u64);

impl Budget {
    fn take(&self, amount: u64) -> Permit<'_> {
        let amount = amount.min(DECODE_BUDGET);
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        while *used + amount > DECODE_BUDGET {
            used = self
                .freed
                .wait(used)
                .unwrap_or_else(PoisonError::into_inner);
        }
        *used += amount;
        Permit(self, amount)
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *self.0.used.lock().unwrap_or_else(PoisonError::into_inner) -= self.1;
        self.0.freed.notify_all();
    }
}
