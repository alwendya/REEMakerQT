use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Result};

use crate::assemble::{assemble, save_atomic, Options, PageRef};
use crate::{ranges, Source};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SplitMode {
    /// Un fichier par page.
    EachPage,
    /// Un fichier toutes les N pages.
    Every(u32),
    /// Coupe après chacune de ces pages (indices en base 0).
    CutAfter(Vec<u32>),
    /// Un fichier par groupe, groupes séparés par `;` : `1-3;4,6;7-fin`.
    Ranges(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputPart {
    pub file_name: String,
    /// Indices de pages, en base 0.
    pub pages: Vec<u32>,
}

/// Calcule les fichiers qui seront produits, sans rien écrire.
pub fn plan_split(page_count: u32, mode: &SplitMode, prefix: &str) -> Result<Vec<OutputPart>> {
    let all: Vec<u32> = (0..page_count).collect();
    let groups: Vec<Vec<u32>> = match mode {
        SplitMode::EachPage => all.chunks(1).map(<[u32]>::to_vec).collect(),
        SplitMode::Every(n) => {
            ensure!(*n > 0, "le nombre de pages par fichier doit être d'au moins 1");
            all.chunks(*n as usize).map(<[u32]>::to_vec).collect()
        }
        SplitMode::CutAfter(cuts) => all
            .chunk_by(|a, _| !cuts.contains(a))
            .map(<[u32]>::to_vec)
            .collect(),
        SplitMode::Ranges(text) => text
            .split(';')
            .map(|group| ranges::parse(group, page_count))
            .collect::<Result<_>>()?,
    };
    ensure!(!groups.is_empty(), "aucune page à extraire");

    let page_digits = page_count.to_string().len();
    let part_digits = groups.len().to_string().len();
    Ok(groups
        .into_iter()
        .enumerate()
        .map(|(i, pages)| {
            let contiguous = pages.windows(2).all(|w| w[1] == w[0] + 1);
            let label = match (contiguous, pages.len()) {
                (true, 1) => format!("p{:0page_digits$}", pages[0] + 1),
                (true, _) => format!(
                    "p{:0page_digits$}-{:0page_digits$}",
                    pages[0] + 1,
                    pages[pages.len() - 1] + 1
                ),
                (false, _) => "selection".to_owned(),
            };
            OutputPart {
                file_name: format!("{prefix}_{:0part_digits$}_{label}.pdf", i + 1),
                pages,
            }
        })
        .collect())
}

/// Écrit les fichiers prévus par [`plan_split`]. Sans `overwrite`, rien n'est
/// écrit si l'un d'eux existe déjà. `progress` reçoit (faits, total).
pub fn split_to_dir(
    source: &Source,
    parts: &[OutputPart],
    dir: &Path,
    overwrite: bool,
    mut progress: impl FnMut(usize, usize),
) -> Result<(Vec<PathBuf>, Vec<String>)> {
    let paths: Vec<PathBuf> = parts.iter().map(|p| dir.join(&p.file_name)).collect();
    if !overwrite {
        if let Some(existing) = paths.iter().find(|p| p.exists()) {
            bail!("{} existe déjà ; rien n'a été écrit", existing.display());
        }
    }
    std::fs::create_dir_all(dir)?;
    let mut warnings = Vec::new();
    for (i, (part, path)) in parts.iter().zip(&paths).enumerate() {
        let pages: Vec<PageRef> = part.pages.iter().map(|&p| PageRef::new(0, p)).collect();
        let mut out = assemble(&[source], &pages, &Options::default())?;
        save_atomic(&mut out.doc, path)?;
        for w in out.warnings {
            if !warnings.contains(&w) {
                warnings.push(w);
            }
        }
        progress(i + 1, parts.len());
    }
    Ok((paths, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages(mode: SplitMode, count: u32) -> Vec<Vec<u32>> {
        plan_split(count, &mode, "x").unwrap().into_iter().map(|p| p.pages).collect()
    }

    #[test]
    fn groups() {
        assert_eq!(pages(SplitMode::Every(2), 5), [vec![0, 1], vec![2, 3], vec![4]]);
        assert_eq!(pages(SplitMode::CutAfter(vec![0, 2]), 4), [vec![0], vec![1, 2], vec![3]]);
        assert_eq!(pages(SplitMode::CutAfter(vec![3]), 4), [vec![0, 1, 2, 3]]);
        assert_eq!(pages(SplitMode::Ranges("1-2;4,1".into()), 4), [vec![0, 1], vec![3, 0]]);
        assert_eq!(pages(SplitMode::EachPage, 2).len(), 2);
        assert!(plan_split(3, &SplitMode::Every(0), "x").is_err());
    }

    #[test]
    fn names_sort_in_page_order() {
        let parts = plan_split(12, &SplitMode::EachPage, "doc").unwrap();
        assert_eq!(parts[0].file_name, "doc_01_p01.pdf");
        assert_eq!(parts[11].file_name, "doc_12_p12.pdf");
    }
}
