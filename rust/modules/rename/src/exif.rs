//! Date de prise de vue d'un JPEG (EXIF, balise DateTimeOriginal).

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use crate::LocalDateTime;

pub fn photo_date(path: &Path) -> Option<LocalDateTime> {
    let mut file = BufReader::new(File::open(path).ok()?);
    let mut head = [0u8; 2];
    file.read_exact(&mut head).ok()?;
    if head != [0xFF, 0xD8] {
        return None;
    }
    loop {
        let mut segment = [0u8; 4];
        file.read_exact(&mut segment).ok()?;
        // Les métadonnées précèdent toujours les données de l'image (DA).
        if segment[0] != 0xFF || segment[1] == 0xDA {
            return None;
        }
        let len = (u16::from_be_bytes([segment[2], segment[3]]) as usize).checked_sub(2)?;
        if segment[1] == 0xE1 {
            let mut data = vec![0; len];
            file.read_exact(&mut data).ok()?;
            if let Some(tiff) = data.strip_prefix(b"Exif\0\0") {
                return from_tiff(tiff);
            }
        } else {
            file.seek(SeekFrom::Current(len as i64)).ok()?;
        }
    }
}

/// Lit la date dans des données EXIF, qui commencent par leur en-tête TIFF.
pub(crate) fn from_tiff(tiff: &[u8]) -> Option<LocalDateTime> {
    let little = match tiff.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |at: usize| {
        let b: [u8; 2] = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if little { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let u32_at = |at: usize| {
        let b: [u8; 4] = tiff.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) } as usize)
    };
    // Valeur (ou position) de la balise `tag` dans le répertoire `ifd`.
    let find = |ifd: usize, tag: u16| {
        let count = u16_at(ifd)? as usize;
        (0..count).map(|i| ifd + 2 + i * 12).find(|&e| u16_at(e) == Some(tag)).and_then(|e| u32_at(e + 8))
    };
    let exif = find(u32_at(4)?, 0x8769)?;
    let at = find(exif, 0x9003)?;
    LocalDateTime::parse(std::str::from_utf8(tiff.get(at..at.checked_add(19)?)?).ok()?)
}
