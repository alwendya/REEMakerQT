//! Couleurs, polices et petits composants communs.

use crate::polices::Police;
use eframe::egui::{self, Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Margin, Response, RichText, Stroke, TextStyle, Ui};
use std::sync::Arc;

pub const BLEU: Color32 = Color32::from_rgb(0, 60, 125);
pub const ORANGE: Color32 = Color32::from_rgb(214, 84, 20);
pub const CLAIR: Color32 = Color32::from_rgb(190, 208, 230);
pub const GRIS: Color32 = Color32::from_rgb(90, 98, 110);
pub const ROUGE: Color32 = Color32::from_rgb(185, 28, 28);
pub const VERT: Color32 = Color32::from_rgb(22, 120, 60);
const FOND: Color32 = Color32::from_rgb(243, 245, 248);
const BORD: Color32 = Color32::from_rgb(214, 219, 227);
const RAIL: Color32 = Color32::from_rgb(221, 226, 234);
const DOUX: Color32 = Color32::from_rgb(224, 234, 246);

pub fn appliquer(ctx: &Context) {
    let mut f = FontDefinitions::default();
    let police = |mono, gras| Arc::new(FontData::from_static(Police { mono, gras, italique: false }.donnees()));
    f.font_data.insert("texte".into(), police(false, false));
    f.font_data.insert("mono".into(), police(true, false));
    f.families.entry(FontFamily::Proportional).or_default().insert(0, "texte".into());
    f.families.entry(FontFamily::Monospace).or_default().insert(0, "mono".into());
    f.font_data.insert("gras".into(), police(false, true));
    f.families.insert(FontFamily::Name("gras".into()), vec!["gras".into(), "texte".into()]);
    ctx.set_fonts(f);
    ctx.set_theme(egui::Theme::Light);
    ctx.style_mut_of(egui::Theme::Light, |s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::proportional(20.0)),
            (TextStyle::Body, FontId::proportional(14.5)),
            (TextStyle::Button, FontId::proportional(14.5)),
            (TextStyle::Small, FontId::proportional(12.0)),
            (TextStyle::Monospace, FontId::monospace(13.5)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 7.0);
        s.spacing.button_padding = egui::vec2(11.0, 5.0);
        s.spacing.interact_size.y = 27.0;
        s.spacing.text_edit_width = 220.0;
        s.spacing.window_margin = Margin::same(16);
        s.spacing.menu_margin = Margin::same(8);
        // Par défaut, la poignée prend le fond des boutons : blanche sur blanc, elle ne se voyait qu'au survol.
        s.spacing.scroll = egui::style::ScrollStyle { bar_width: 12.0, handle_min_length: 32.0, foreground_color: true, ..egui::style::ScrollStyle::solid() };
        let v = &mut s.visuals;
        v.panel_fill = FOND;
        v.window_fill = Color32::WHITE;
        v.text_edit_bg_color = Some(Color32::WHITE);
        // Rail des ascenseurs.
        v.extreme_bg_color = RAIL;
        v.selection.bg_fill = Color32::from_rgb(181, 208, 240);
        v.selection.stroke = Stroke::new(1.0_f32, BLEU);
        v.hyperlink_color = BLEU;
        let r = CornerRadius::same(5);
        for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = r;
            w.fg_stroke.color = Color32::from_rgb(28, 34, 43);
        }
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORD);
        v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(188, 196, 208));
        v.widgets.inactive.weak_bg_fill = Color32::WHITE;
        v.widgets.inactive.bg_fill = Color32::WHITE;
        v.widgets.hovered.weak_bg_fill = DOUX;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BLEU);
        v.widgets.active.weak_bg_fill = Color32::from_rgb(200, 218, 240);
    });
}

pub fn cadre_barre() -> Frame {
    Frame::new().fill(BLEU).inner_margin(Margin::symmetric(16, 9))
}

pub fn cadre_menu() -> Frame {
    Frame::new().fill(Color32::WHITE).inner_margin(Margin::symmetric(8, 12))
}

pub fn cadre_centre() -> Frame {
    Frame::new().fill(FOND).inner_margin(Margin::symmetric(18, 14))
}

pub fn gras(t: impl Into<String>, taille: f32) -> RichText {
    RichText::new(t).font(FontId::new(taille, FontFamily::Name("gras".into())))
}

/// Champ d'une ligne, à la hauteur des boutons.
pub fn saisie(t: &mut dyn egui::TextBuffer) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(t).margin(Margin::symmetric(6, 5))
}

/// Découpe l'espace restant en deux moitiés.
pub fn deux_colonnes(ui: &mut Ui, contenu: impl FnOnce(&mut Ui, &mut Ui)) {
    let zone = ui.available_rect_before_wrap();
    let (mut g, mut d) = zone.split_left_right_at_fraction(0.5);
    g.max.x -= 5.0;
    d.min.x += 5.0;
    let mut colonne = |r: egui::Rect| ui.new_child(egui::UiBuilder::new().id_salt(r.min.x.to_bits()).max_rect(r).layout(egui::Layout::top_down(egui::Align::Min)));
    let (mut a, mut b) = (colonne(g), colonne(d));
    b.set_clip_rect(d.intersect(b.clip_rect()));
    contenu(&mut a, &mut b);
    ui.advance_cursor_after_rect(zone);
}

/// Panneau blanc à bord fin.
pub fn carte<R>(ui: &mut Ui, contenu: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new().fill(Color32::WHITE).stroke(Stroke::new(1.0_f32, BORD)).corner_radius(7).inner_margin(Margin::same(14)).show(ui, contenu).inner
}

pub fn titre(ui: &mut Ui, t: &str) {
    ui.label(gras(t, 16.0).color(BLEU));
}

pub fn aide(ui: &mut Ui, t: &str) {
    ui.add(egui::Label::new(RichText::new(t).size(13.0).color(GRIS)).wrap());
}

/// Même taille que `aide` : le passage de l'une à l'autre ne décale pas la page.
pub fn manque(ui: &mut Ui, t: &str) {
    ui.add(egui::Label::new(RichText::new(t).size(13.0).color(ROUGE)).wrap());
}

/// Entoure de rouge les champs ajoutés ensuite dans ce cadre, curseur dedans compris.
pub fn bord_rouge(ui: &mut Ui) {
    let bord = Stroke::new(1.5_f32, ROUGE);
    let v = ui.visuals_mut();
    v.widgets.inactive.bg_stroke = bord;
    v.widgets.hovered.bg_stroke = bord;
    v.selection.stroke = bord;
}

pub fn principal(ui: &mut Ui, t: &str, actif: bool) -> Response {
    if !actif {
        return ui.add_enabled(false, egui::Button::new(t));
    }
    ui.scope(|ui| {
        // La couleur du bouton est imposée : seul le bord réagit au survol.
        ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::new(2.0_f32, Color32::from_rgb(140, 50, 5));
        ui.add(egui::Button::new(gras(t, 14.5).color(Color32::WHITE)).fill(ORANGE))
    })
    .inner
}

pub fn segment(ui: &mut Ui, t: &str, choisi: bool) -> Response {
    let (fond, texte) = if choisi { (Color32::WHITE, BLEU) } else { (Color32::from_rgb(20, 80, 148), Color32::WHITE) };
    ui.add(egui::Button::new(RichText::new(t).color(texte)).fill(fond).stroke(Stroke::new(1.0_f32, CLAIR)))
}

pub fn lien_barre(ui: &mut Ui, t: &str, choisi: bool) -> Response {
    let mut r = RichText::new(t).color(Color32::WHITE);
    if choisi {
        r = r.underline().strong();
    }
    ui.add(egui::Button::new(r).frame(false))
}

pub fn menu(ui: &mut Ui, t: &str, choisi: bool) -> Response {
    let (fond, texte) = if choisi { (DOUX, BLEU) } else { (Color32::TRANSPARENT, Color32::from_rgb(28, 34, 43)) };
    let mut r = RichText::new(t).color(texte);
    if choisi {
        r = r.strong();
    }
    ui.add(egui::Button::new(r).fill(fond).stroke(Stroke::NONE).min_size(egui::vec2(0.0, 34.0)))
}

pub fn couleur(c: crate::canvas::Couleur) -> Color32 {
    Color32::from_rgb(c.0, c.1, c.2)
}
