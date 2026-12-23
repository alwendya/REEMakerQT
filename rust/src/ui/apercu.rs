//! Vignettes et aperçus calculés en arrière-plan.

use super::{theme, PILE};
use crate::rendu;
use anyhow::Result;
use eframe::egui::{self, Color32, ColorImage, Context, Rect, Sense, TextureHandle, TextureOptions, Ui};
use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

const LISSE: TextureOptions = TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..TextureOptions::LINEAR };

fn convertir(img: image::RgbaImage) -> ColorImage {
    ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw())
}

/// Images des pages d'un document, demandées à la volée selon l'affichage.
pub struct Vignettes {
    demandes: Sender<usize>,
    recues: Receiver<(usize, ColorImage)>,
    images: HashMap<usize, TextureHandle>,
    attendues: HashSet<usize>,
    pub en_panne: bool,
}

impl Vignettes {
    /// `cote` : taille du grand côté en pixels.
    pub fn new(ctx: &Context, octets: Arc<Vec<u8>>, cote: f32) -> Vignettes {
        let (demandes, rx) = channel::<usize>();
        let (tx, recues) = channel();
        let ctx = ctx.clone();
        let _ = std::thread::Builder::new().stack_size(PILE).spawn(move || {
            // Une page qui fait échouer le moteur ne prive pas des suivantes.
            let mut essais = 0;
            while essais < 20 {
                essais += 1;
                let r = catch_unwind(AssertUnwindSafe(|| {
                    rendu::pages(octets.to_vec(), rx.iter(), |l, h| cote / l.max(h), |i, img| {
                        let ok = tx.send((i, convertir(img))).is_ok();
                        ctx.request_repaint();
                        ok
                    })
                }));
                if matches!(r, Ok(Ok(()))) {
                    break;
                }
            }
            drop(tx);
            ctx.request_repaint();
        });
        Vignettes { demandes, recues, images: HashMap::new(), attendues: HashSet::new(), en_panne: false }
    }

    /// Texture de la page `i` (à partir de 0), ou `None` tant qu'elle se calcule.
    pub fn page(&mut self, ctx: &Context, i: usize) -> Option<&TextureHandle> {
        loop {
            match self.recues.try_recv() {
                Ok((n, img)) => {
                    // Mémoire bornée pour les très gros documents.
                    if self.images.len() > 400 {
                        self.images.clear();
                        self.attendues.clear();
                    }
                    self.images.insert(n, ctx.load_texture(format!("page{n}"), img, LISSE));
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.en_panne = true;
                    break;
                }
            }
        }
        if !self.images.contains_key(&i) && self.attendues.insert(i) {
            let _ = self.demandes.send(i);
        }
        self.images.get(&i)
    }
}

/// Aperçu d'un document généré, recalculé quand ses paramètres changent.
#[derive(Default)]
pub struct Apercu {
    cle: String,
    change: Option<Instant>,
    calcul: Option<Receiver<Result<Vec<ColorImage>, String>>>,
    pub images: Vec<TextureHandle>,
    pub erreur: Option<String>,
    pub page: usize,
}

impl Apercu {
    /// Relance le calcul si `cle` a changé, en laissant passer la frappe.
    pub fn demander(&mut self, ctx: &Context, cle: String, dpi: f32, max: usize, faire: impl FnOnce() -> Box<dyn FnOnce() -> Result<Vec<u8>> + Send>) {
        if self.cle != cle {
            self.cle = cle;
            self.change = Some(Instant::now());
        }
        if let Some(r) = &self.calcul {
            match r.try_recv() {
                Ok(Ok(v)) => {
                    self.images = v.into_iter().enumerate().map(|(i, img)| ctx.load_texture(format!("apercu{i}"), img, LISSE)).collect();
                    self.erreur = None;
                    self.calcul = None;
                }
                Ok(Err(e)) => {
                    self.erreur = Some(e);
                    self.calcul = None;
                }
                Err(TryRecvError::Disconnected) => self.calcul = None,
                Err(TryRecvError::Empty) => return,
            }
        }
        const DELAI: Duration = Duration::from_millis(180);
        let Some(t) = self.change else { return };
        if t.elapsed() < DELAI && !self.images.is_empty() {
            ctx.request_repaint_after(DELAI);
            return;
        }
        self.change = None;
        let travail = faire();
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        let _ = std::thread::Builder::new().stack_size(PILE).spawn(move || {
            let r = catch_unwind(AssertUnwindSafe(|| -> Result<Vec<ColorImage>> {
                let o = travail()?;
                let nb = crate::pdf::charger_memoire(&o, false)?.get_pages().len().min(max);
                let mut v = Vec::new();
                rendu::pages(o, 0..nb, |_, _| dpi / 72.0, |_, img| {
                    v.push(convertir(img));
                    true
                })?;
                Ok(v)
            }));
            let _ = tx.send(match r {
                Ok(r) => r.map_err(|e| format!("{e:#}")),
                Err(_) => Err("aperçu impossible pour ce document".into()),
            });
            ctx.request_repaint();
        });
        self.calcul = Some(rx);
    }

    pub fn oublier(&mut self) {
        *self = Apercu::default();
    }

    /// Affiche l'aperçu au mieux dans l'espace disponible et rend la zone de la
    /// page avec sa réponse à la souris.
    pub fn montrer(&mut self, ui: &mut Ui, sens: Sense) -> Option<egui::Response> {
        if let Some(e) = &self.erreur {
            ui.colored_label(theme::ROUGE, e);
            return None;
        }
        if self.images.is_empty() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Préparation de l'aperçu...");
            });
            return None;
        }
        self.page = self.page.min(self.images.len() - 1);
        if self.images.len() > 1 {
            ui.horizontal(|ui| {
                for i in 0..self.images.len() {
                    ui.selectable_value(&mut self.page, i, format!("Page {}", i + 1));
                }
            });
        }
        Some(image(ui, &self.images[self.page], sens))
    }
}

/// Dessine une page centrée, ajustée à l'espace, avec un bord.
pub fn image(ui: &mut Ui, t: &TextureHandle, sens: Sense) -> egui::Response {
    let place = ui.available_size() - egui::vec2(2.0, 4.0);
    let taille = t.size_vec2();
    let k = (place.x / taille.x).min(place.y / taille.y).clamp(0.02, 1.5);
    let (zone, _) = ui.allocate_exact_size(egui::vec2(place.x.max(10.0), taille.y * k), Sense::hover());
    let r = Rect::from_center_size(zone.center(), taille * k);
    let rep = ui.interact(r, ui.id().with("page"), sens);
    ui.painter().image(t.id(), r, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
    ui.painter().rect_stroke(r, 0, egui::Stroke::new(1.0_f32, Color32::from_gray(170)), egui::StrokeKind::Outside);
    rep
}
