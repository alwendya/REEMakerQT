//! Rendu des pages PDF en images (moteur hayro, sans programme externe).

use anyhow::{anyhow, Result};
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use image::RgbaImage;

/// Rend les pages demandées (à partir de 0) et passe chaque image à `sortie`,
/// qui rend `false` pour s'arrêter. `echelle` reçoit la taille en points.
pub fn pages(octets: Vec<u8>, liste: impl IntoIterator<Item = usize>, echelle: impl Fn(f32, f32) -> f32, mut sortie: impl FnMut(usize, RgbaImage) -> bool) -> Result<()> {
    let pdf = Pdf::new(octets).map_err(|e| anyhow!("document impossible à afficher : {e:?}"))?;
    let cache = RenderCache::new();
    let reglages = InterpreterSettings::default();
    for i in liste {
        let page = pdf.pages().get(i).ok_or_else(|| anyhow!("page {} absente", i + 1))?;
        let (l, h) = page.render_dimensions();
        // Le moteur est limité à 65535 pixels par côté.
        let k = echelle(l, h).min(20000.0 / l.max(h)).max(1.0 / l.min(h));
        let p = hayro::render(page, &cache, &reglages, &RenderSettings::default(), &PixmapSettings { x_scale: k, y_scale: k, bg_color: WHITE });
        let (w, hh) = (p.width() as u32, p.height() as u32);
        let donnees: Vec<u8> = p.data().iter().flat_map(|c| [c.r, c.g, c.b, c.a]).collect();
        let img = RgbaImage::from_raw(w, hh, donnees).ok_or_else(|| anyhow!("image invalide"))?;
        if !sortie(i, img) {
            break;
        }
    }
    Ok(())
}

pub fn page(octets: Vec<u8>, i: usize, dpi: f32) -> Result<RgbaImage> {
    let mut r = None;
    pages(octets, [i], |_, _| dpi / 72.0, |_, img| {
        r = Some(img);
        true
    })?;
    r.ok_or_else(|| anyhow!("aucune image produite"))
}
