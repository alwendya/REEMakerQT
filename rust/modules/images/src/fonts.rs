//! Polices de remplacement pour les PDF qui n'embarquent pas les leurs.

use fontdb::{Database, Family, Query, Stretch, Style, Weight};
use hayro::hayro_interpret::font::{FallbackFontQuery, FontData, FontQuery};
use hayro::hayro_interpret::hayro_cmap::CidFamily;
use hayro::hayro_interpret::{FontResolverFn, InterpreterSettings, RenderContent};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

type Loaded = HashMap<fontdb::ID, (FontData, u32)>;

struct SystemFonts {
    db: Database,
    loaded: Mutex<Loaded>,
}

static SYSTEM: LazyLock<SystemFonts> = LazyLock::new(|| {
    let mut db = Database::new();
    db.load_system_fonts();
    SystemFonts {
        db,
        loaded: Mutex::default(),
    }
});

impl SystemFonts {
    fn find(&self, q: &FallbackFontQuery) -> Option<(FontData, u32)> {
        let id = self.by_name(q).or_else(|| self.by_script(q))?;
        let mut loaded = self.loaded.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(font) = loaded.get(&id) {
            return Some(font.clone());
        }
        let font = self.db.with_face_data(id, |data, index| {
            (Arc::new(data.to_vec()) as FontData, index)
        })?;
        loaded.insert(id, font.clone());
        Some(font)
    }

    fn by_name(&self, q: &FallbackFontQuery) -> Option<fontdb::ID> {
        let names = [&q.post_script_name, &q.font_name];
        for name in names.into_iter().flatten() {
            if let Some(face) = self.db.faces().find(|f| f.post_script_name == *name) {
                return Some(face.id);
            }
        }
        // « Arial,Bold » ou « Calibri-Italic » : la famille est avant le séparateur.
        names
            .into_iter()
            .chain([&q.font_family])
            .flatten()
            .find_map(|name| {
                let family = name.split([',', '-']).next().unwrap_or(name);
                self.family(family, q)
            })
    }

    fn by_script(&self, q: &FallbackFontQuery) -> Option<fontdb::ID> {
        let families: &[&str] = match q.character_collection.as_ref()?.family {
            CidFamily::AdobeGB1 => &["Microsoft YaHei", "SimSun", "Noto Sans CJK SC"],
            CidFamily::AdobeCNS1 => &["Microsoft JhengHei", "MingLiU", "Noto Sans CJK TC"],
            CidFamily::AdobeJapan1 => &["Yu Gothic", "MS Gothic", "Noto Sans CJK JP"],
            CidFamily::AdobeKorea1 => &["Malgun Gothic", "Noto Sans CJK KR"],
            _ => return None,
        };
        families.iter().find_map(|f| self.family(f, q))
    }

    fn family(&self, family: &str, q: &FallbackFontQuery) -> Option<fontdb::ID> {
        self.db.query(&Query {
            families: &[Family::Name(family)],
            weight: if q.is_bold {
                Weight::BOLD
            } else {
                Weight::NORMAL
            },
            stretch: Stretch::Normal,
            style: if q.is_italic {
                Style::Italic
            } else {
                Style::Normal
            },
        })
    }
}

pub(crate) fn interpreter_settings(annotations: bool) -> InterpreterSettings {
    let font_resolver: FontResolverFn = Arc::new(|query| match query {
        FontQuery::Standard(s) => Some(s.get_font_data()),
        FontQuery::Fallback(f) => SYSTEM
            .find(f)
            .or_else(|| Some(f.pick_standard_font().get_font_data())),
    });
    InterpreterSettings {
        font_resolver,
        render_content: if annotations {
            RenderContent::all()
        } else {
            RenderContent::PAGE
        },
        ..Default::default()
    }
}
