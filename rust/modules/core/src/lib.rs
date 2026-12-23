//! Cœur de PDF Toolkit : fusion et découpage, sans aucune dépendance à
//! l'interface.

mod assemble;
mod image_page;
pub mod ranges;
mod source;
mod split;

pub use assemble::{assemble, save_atomic, Assembled, Options, PageRef};
pub use image_page::{image_extensions, ImageLayout};
pub use source::{is_sound, OpenOptions, PasswordRequired, Source};
pub use split::{plan_split, split_to_dir, OutputPart, SplitMode};

/// Taille de fichier telle que l'Explorateur Windows la présente : 1 Ko vaut
/// 1024 octets, et les Ko sont arrondis vers le haut comme dans sa liste.
pub fn file_size(bytes: u64) -> String {
    let digits = bytes.div_ceil(1024).to_string();
    let mut kb = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            kb.push('\u{a0}');
        }
        kb.push(c);
    }
    if bytes < 1024 * 1024 {
        return format!("{kb} Ko");
    }
    let mb = format!("{:.2}", bytes as f64 / (1024.0 * 1024.0)).replace('.', ",");
    format!("{mb} Mo ({kb} Ko)")
}

#[cfg(test)]
mod tests {
    #[test]
    fn sizes_match_windows_explorer() {
        assert_eq!(super::file_size(462_909), "453 Ko");
        assert_eq!(super::file_size(1025), "2 Ko");
        assert_eq!(super::file_size(1_662_721), "1,59 Mo (1\u{a0}624 Ko)");
    }
}
