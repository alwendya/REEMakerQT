//! Modèles de noms avec balises : `{num} - {nom}`.

use std::collections::HashMap;
use std::time::SystemTime;

use crate::actions::Counter;
use crate::list::{FileEntry, PhotoDate};
use crate::names::{self, path_key};
use crate::{sys, Error, LocalDateTime};

/// Balises et leur explication, pour des boutons d'insertion.
pub const TAGS: &[(&str, &str)] = &[
    ("{nom}", "Nom actuel, sans extension"),
    ("{origine}", "Nom de départ, avant toutes les règles"),
    ("{ext}", "Extension, sans le point"),
    ("{num}", "Numéro"),
    ("{dossier}", "Nom du dossier"),
    ("{dossier2}", "Nom du dossier au-dessus"),
    ("{date}", "Date de modification"),
    ("{creation}", "Date de création"),
    ("{photo}", "Date de prise de vue"),
    ("{aujourdhui}", "Date du jour"),
];

const DEFAULT_DATE: &str = "AAAA-MM-JJ";

#[derive(Clone, Copy, PartialEq)]
pub enum When {
    Modified,
    Created,
    Photo,
    Today,
}

pub enum Part {
    Text(String),
    Name,
    Origin,
    Ext,
    Number,
    /// Dossier parent, au-dessus de n niveaux.
    Folder(usize),
    Date(When, String),
}

pub struct Context<'a> {
    pub file: &'a FileEntry,
    pub name: &'a str,
    pub origin: &'a str,
    pub ext: &'a str,
    /// Rang dans la liste, et rang dans son dossier.
    pub index: usize,
    pub folder_index: usize,
    pub today: Option<LocalDateTime>,
}

pub fn parse(template: &str) -> Result<Vec<Part>, String> {
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut rest = template;
    while let Some(c) = rest.chars().next() {
        if rest.starts_with("{{") || rest.starts_with("}}") {
            text.push(c);
            rest = &rest[2..];
        } else if c == '{' {
            let end = rest.find('}').ok_or("Il manque une accolade } à la fin d'une balise")?;
            if !text.is_empty() {
                parts.push(Part::Text(std::mem::take(&mut text)));
            }
            parts.push(tag(&rest[1..end])?);
            rest = &rest[end + 1..];
        } else {
            text.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    if !text.is_empty() {
        parts.push(Part::Text(text));
    }
    Ok(parts)
}

fn tag(tag: &str) -> Result<Part, String> {
    let (name, format) = match tag.split_once(':') {
        Some((name, format)) => (name, Some(format)),
        None => (tag, None),
    };
    let date = |when| Part::Date(when, format.unwrap_or(DEFAULT_DATE).to_string());
    let part = match name.trim().to_lowercase().as_str() {
        "date" => return Ok(date(When::Modified)),
        "creation" | "création" => return Ok(date(When::Created)),
        "photo" => return Ok(date(When::Photo)),
        "aujourdhui" | "aujourd'hui" => return Ok(date(When::Today)),
        "nom" => Part::Name,
        "origine" => Part::Origin,
        "ext" => Part::Ext,
        "num" => Part::Number,
        "dossier" => Part::Folder(1),
        "dossier2" => Part::Folder(2),
        _ => return Err(format!("Balise inconnue : {{{tag}}}")),
    };
    match format {
        Some(_) => Err(format!("Seules les dates acceptent un format : {{{tag}}}")),
        None => Ok(part),
    }
}

pub fn render(parts: &[Part], counter: &Counter, cx: &Context) -> Result<String, String> {
    let mut out = String::new();
    for part in parts {
        match part {
            Part::Text(text) => out.push_str(text),
            Part::Name => out.push_str(cx.name),
            Part::Origin => out.push_str(cx.origin),
            Part::Ext => out.push_str(cx.ext),
            Part::Number => {
                let rank = if counter.per_folder { cx.folder_index } else { cx.index };
                let number = counter.start.saturating_add(counter.step.saturating_mul(rank as i64));
                let sign = if number < 0 { "-" } else { "" };
                let width = counter.digits.min(20) as usize;
                out.push_str(&format!("{sign}{:0width$}", number.unsigned_abs()));
            }
            Part::Folder(level) => {
                let folder = cx.file.path.ancestors().nth(*level).and_then(|p| p.file_name());
                out.push_str(&folder.ok_or("Pas de dossier à ce niveau")?.to_string_lossy());
            }
            Part::Date(when, format) => {
                let date = match when {
                    When::Modified => cx.file.modified.ok_or("Date de modification inconnue")?,
                    When::Created => cx.file.created.ok_or("Date de création inconnue")?,
                    When::Today => cx.today.ok_or("Date du jour inconnue")?,
                    When::Photo => match cx.file.photo {
                        PhotoDate::Date(date) => date,
                        PhotoDate::Missing => return Err("Pas de date de prise de vue dans ce fichier".into()),
                        PhotoDate::NotRead => return Err("Date de prise de vue pas encore lue".into()),
                    },
                };
                out.push_str(&date.format(format));
            }
        }
    }
    Ok(out)
}

/// Modèle de nom à appliquer hors d'une liste de renommage, avec les mêmes règles que
/// `Action::Format`. Sert au module d'images par lots.
pub struct Template(Vec<Part>);

impl Template {
    pub fn parse(template: &str) -> Result<Self, Error> {
        parse(template).map(Self).map_err(Error)
    }

    /// Nouveau nom de chaque fichier, sans extension, ou la raison qui l'empêche. La numérotation
    /// suit l'ordre de `files`.
    pub fn stems(&self, files: &[&FileEntry], counter: &Counter) -> Vec<Result<String, String>> {
        let today = sys::local_time(SystemTime::now());
        let mut per_folder: HashMap<String, usize> = HashMap::new();
        let stem = |(index, file): (usize, &&FileEntry)| {
            let rank = per_folder.entry(path_key(file.folder())).or_default();
            let (name, ext) = names::split(&file.name);
            let folder_index = *rank;
            *rank += 1;
            let cx = Context { file, name, origin: name, ext: ext.unwrap_or(""), index, folder_index, today };
            render(&self.0, counter, &cx)
        };
        files.iter().enumerate().map(stem).collect()
    }
}
