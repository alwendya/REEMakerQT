//! Estimation de la taille finale, à partir de recompressions réelles en mémoire.

use super::codec::{Info, Kind, Outcome};
use super::{ImageDetail, KeepReason, OptimizeSettings, Optimizer};
use crate::{Control, Result};
use lopdf::ObjectId;
use std::collections::HashMap;

/// En dessous de ces seuils, tout est mesuré même en mode échantillon.
const ALWAYS_ALL_IMAGES: usize = 40;
const ALWAYS_ALL_PIXELS: u64 = 100_000_000;
/// Les plus grosses images pèsent trop pour être extrapolées.
const LARGEST: usize = 4;
/// Images ajoutées à chaque tour, tant que la fourchette dépasse `TARGET_MARGIN`.
const BATCH: usize = 24;
const TARGET_MARGIN: f64 = 0.04;
/// Marge minimale annoncée : un petit échantillon se croit trop sûr.
const MIN_MARGIN: f64 = 0.02;
/// Il faut au moins autant de mesures pour qu'une famille d'images ait son propre taux.
const FAMILY_MIN: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EstimateMode {
    /// Recompresse un échantillon, agrandi jusqu'à une marge d'environ 4 %, et extrapole
    /// le reste. Rapide sur les gros documents.
    Sample,
    /// Recompresse toutes les images. L'écriture qui suit réutilise ce travail.
    Full,
}

#[derive(Clone, Debug)]
pub struct Estimate {
    pub original_size: u64,
    pub estimated_size: u64,
    /// Fourchette probable. Réduite à `estimated_size` quand tout a été mesuré.
    pub low: u64,
    pub high: u64,
    pub images_total: usize,
    /// Images dont le sort est connu, sans extrapolation.
    pub images_measured: usize,
    /// Détail des images mesurées.
    pub details: Vec<ImageDetail>,
}

impl Estimate {
    /// Vrai si aucune image n'a été extrapolée.
    pub fn is_exact(&self) -> bool {
        self.images_measured == self.images_total
    }
}

/// Images qui devraient se comporter de la même façon.
type Family = (Kind, u8, bool);

fn family(info: &Info) -> Family {
    (info.kind, info.channels(), info.resized())
}

struct Item<'a> {
    id: ObjectId,
    info: &'a Info,
    size: f64,
}

impl Item<'_> {
    /// Grandeur à laquelle la taille finale est à peu près proportionnelle : les pixels
    /// produits, ou les octets d'un JPEG qui garde ses dimensions.
    fn weight(&self) -> f64 {
        if self.info.kind == Kind::Raw || self.info.resized() {
            f64::from(self.info.target.0) * f64::from(self.info.target.1)
        } else {
            self.size
        }
    }
}

/// Taille totale prévue et son erreur type.
struct Prediction {
    total: f64,
    error: f64,
    measured: usize,
}

impl Optimizer {
    /// Estime la taille du fichier que [`write`](Self::write) produirait.
    pub fn estimate(
        &mut self,
        settings: &OptimizeSettings,
        mode: EstimateMode,
        control: &Control<'_>,
    ) -> Result<Estimate> {
        let infos = self.prepare(settings)?;
        let mut items: Vec<Item<'_>> = infos
            .iter()
            .filter_map(|(&id, info)| {
                Some(Item {
                    id,
                    info: info.as_ref().ok()?,
                    size: self.stream(id)?.content.len() as f64,
                })
            })
            .collect();
        let pixels: u64 = items
            .iter()
            .map(|i| u64::from(i.info.width) * u64::from(i.info.height))
            .sum();
        let small = items.len() <= ALWAYS_ALL_IMAGES || pixels <= ALWAYS_ALL_PIXELS;
        let batch = if small || mode == EstimateMode::Full {
            items.len().max(1)
        } else {
            sampling_order(&mut items);
            BATCH
        };
        let mut end = 0;
        let prediction = loop {
            let start = end;
            end = (start + batch).min(items.len());
            let todo: Vec<_> = items[start..end]
                .iter()
                .filter_map(|i| infos.get_key_value(&i.id))
                .collect();
            self.process(settings, &todo, control)?;
            let prediction = self.predict(&items);
            if end == items.len() || 2.0 * prediction.error <= TARGET_MARGIN * prediction.total {
                break prediction;
            }
        };
        let empty = HashMap::new();
        let outcomes = self.outcomes().unwrap_or(&empty);
        let Prediction {
            total,
            error,
            measured,
        } = prediction;
        let extrapolated = items.len() - measured;

        let original = self.original.len() as f64;
        let margin = if extrapolated == 0 {
            0.0
        } else {
            (2.0 * error).max(total * MIN_MARGIN)
        };
        // Sans gain, l'écriture copie l'original : la taille ne dépasse jamais celle du départ.
        let clamp = |size: f64| size.clamp(0.0, original).round() as u64;
        let details = infos
            .iter()
            .filter_map(|(&id, info)| self.detail(id, info, outcomes.get(&id)))
            .collect::<Vec<_>>();
        Ok(Estimate {
            original_size: self.original_size(),
            estimated_size: clamp(total),
            low: clamp(total - margin),
            high: clamp(total + margin),
            images_total: infos.len(),
            images_measured: infos.len() - extrapolated,
            details: sorted(details),
        })
    }

    fn predict(&self, items: &[Item<'_>]) -> Prediction {
        let mut total = self.base_size as f64;
        let mut measured: Vec<(&Item<'_>, f64)> = Vec::new();
        let mut rest: HashMap<Family, Vec<&Item<'_>>> = HashMap::new();
        for item in items {
            match self.outcomes().and_then(|o| o.get(&item.id)) {
                Some(outcome) => {
                    let delta = self.delta(item.id, outcome) as f64;
                    total += delta;
                    measured.push((item, item.size + delta));
                }
                None => rest.entry(family(item.info)).or_default().push(item),
            }
        }
        let mut variance = 0.0;
        for (key, unknown) in rest {
            let mut like: Vec<_> = measured
                .iter()
                .filter(|(i, _)| family(i.info) == key)
                .collect();
            if like.len() < FAMILY_MIN {
                like = measured.iter().collect();
            }
            let weight: f64 = unknown.iter().map(|i| i.weight()).sum();
            let size: f64 = unknown.iter().map(|i| i.size).sum();
            let (ratio, error, spread) = ratio(&like);
            total += ratio * weight - size;
            // Incertitude sur le taux, plus la dispersion propre aux images non mesurées.
            variance += (error * weight).powi(2) + spread.powi(2) * unknown.len() as f64;
        }
        Prediction {
            total,
            error: variance.sqrt(),
            measured: measured.len(),
        }
    }

    fn detail(
        &self,
        id: ObjectId,
        info: &std::result::Result<Info, KeepReason>,
        outcome: Option<&Outcome>,
    ) -> Option<ImageDetail> {
        let stream = self.stream(id)?;
        let size = |key| {
            let value = stream.dict.get_deref(key, &self.doc).ok()?.as_i64().ok()?;
            u32::try_from(value).ok()
        };
        let original = stream.content.len() as u64;
        let dimensions = (size(b"Width").unwrap_or(0), size(b"Height").unwrap_or(0));
        let (result, new_size, new_dimensions) = match (info, outcome) {
            (Err(reason), _) | (Ok(_), Some(Outcome::Kept(reason))) => {
                (Err(*reason), original, dimensions)
            }
            (
                Ok(info),
                Some(Outcome::Replaced {
                    action, content, ..
                }),
            ) => (Ok(*action), content.len() as u64, info.target),
            (Ok(_), None) => return None,
        };
        Some(ImageDetail {
            object: id.0,
            width: dimensions.0,
            height: dimensions.1,
            dpi: info.as_ref().ok().and_then(|i| i.dpi),
            original_size: original,
            new_size,
            new_dimensions,
            result,
        })
    }
}

fn sorted(mut details: Vec<ImageDetail>) -> Vec<ImageDetail> {
    details.sort_by_key(|d| (std::cmp::Reverse(d.original_size), d.object));
    details
}

/// Range les images dans l'ordre où les mesurer : les plus grosses, puis le reste de sorte
/// que chaque début de liste représente toutes les familles et toutes les tailles.
fn sampling_order(items: &mut [Item<'_>]) {
    items.sort_by(|a, b| b.size.total_cmp(&a.size).then(a.id.cmp(&b.id)));
    let rest = &mut items[LARGEST..];
    let key = |i: &Item<'_>| {
        let (kind, channels, resized) = family(i.info);
        (kind as u8, channels, resized)
    };
    rest.sort_by(|a, b| key(a).cmp(&key(b)).then(b.weight().total_cmp(&a.weight())));
    // Suite de Van der Corput : le rang k passe à la position « bits de k inversés ».
    let bits = rest.len().next_power_of_two().trailing_zeros().max(1);
    let rank: HashMap<ObjectId, usize> = rest
        .iter()
        .enumerate()
        .map(|(k, i)| (i.id, k.reverse_bits() >> (usize::BITS - bits)))
        .collect();
    rest.sort_by_key(|i| rank[&i.id]);
}

/// Taille finale par unité de poids, son erreur type, et l'écart type d'une image seule.
fn ratio(measured: &[&(&Item<'_>, f64)]) -> (f64, f64, f64) {
    let weight: f64 = measured.iter().map(|(i, _)| i.weight()).sum();
    if weight == 0.0 {
        return (0.0, 0.0, 0.0);
    }
    let ratio = measured.iter().map(|(_, new)| new).sum::<f64>() / weight;
    let n = measured.len() as f64;
    let squares: f64 = measured
        .iter()
        .map(|(i, new)| (new - ratio * i.weight()).powi(2))
        .sum();
    let spread = (squares / (n - 1.0).max(1.0)).sqrt();
    (ratio, spread / n.sqrt() / (weight / n), spread)
}
