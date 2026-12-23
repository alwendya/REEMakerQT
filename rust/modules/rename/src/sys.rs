//! Appels au système : renommage qui n'écrase pas, heure locale.

use std::io;
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;
use std::time::SystemTime;

use crate::LocalDateTime;

/// Le fichier existe, que son nom soit accepté ou non par les programmes courants.
pub fn exists(path: &Path) -> bool {
    #[cfg(windows)]
    let path = &verbatim(path);
    std::fs::symlink_metadata(path).is_ok()
}

/// Chemin complet, dont le nom de fichier est gardé tel quel.
pub fn absolute(path: &Path) -> io::Result<std::path::PathBuf> {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => {
            let parent = if parent.as_os_str().is_empty() { Path::new(".") } else { parent };
            Ok(std::path::absolute(parent)?.join(name))
        }
        _ => std::path::absolute(path),
    }
}

/// Forme `\\?\` : pas de limite à 260 caractères, noms pris tels quels.
#[cfg(windows)]
fn verbatim(path: &Path) -> PathBuf {
    let text = path.as_os_str().to_string_lossy();
    if text.starts_with(r"\\?\") || text.starts_with(r"\\.\") {
        path.to_path_buf()
    } else if let Some(share) = text.strip_prefix(r"\\") {
        PathBuf::from(format!(r"\\?\UNC\{share}"))
    } else {
        PathBuf::from(format!(r"\\?\{text}"))
    }
}

/// Renomme sans jamais remplacer un fichier présent. `std::fs::rename`, lui,
/// écrase la destination, y compris sous Windows.
#[cfg(windows)]
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let wide = |p: &Path| verbatim(p).as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let (from, to) = (wide(from), wide(to));
    // SAFETY : deux chaînes terminées par zéro, qui vivent pendant l'appel.
    // Drapeaux à 0 : ni remplacement, ni copie vers un autre volume.
    match unsafe { ffi::MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Hors Windows (développement et tests seulement), la vérification et le
/// renommage sont deux opérations distinctes.
#[cfg(not(windows))]
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    if exists(to) {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    std::fs::rename(from, to)
}

/// Explication en français d'un échec.
pub fn explain(error: &io::Error) -> String {
    if cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33)) {
        return "Fichier ouvert dans un autre programme".into();
    }
    match error.kind() {
        io::ErrorKind::NotFound => "Fichier introuvable".into(),
        io::ErrorKind::AlreadyExists => "Un autre fichier porte déjà ce nom".into(),
        io::ErrorKind::PermissionDenied => "Accès refusé".into(),
        _ => error.to_string(),
    }
}

#[cfg(windows)]
pub fn local_time(time: SystemTime) -> Option<LocalDateTime> {
    const UNIX_EPOCH_TICKS: i128 = 116_444_736_000_000_000;
    let ticks = match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => UNIX_EPOCH_TICKS + (d.as_nanos() / 100) as i128,
        Err(e) => UNIX_EPOCH_TICKS - (e.duration().as_nanos() / 100) as i128,
    };
    let ticks = u64::try_from(ticks).ok()?;
    let file_time = ffi::FileTime { low: ticks as u32, high: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (ffi::SystemTime::default(), ffi::SystemTime::default());
    // SAFETY : structures valides ; un fuseau nul désigne celui du poste.
    let ok = unsafe {
        ffi::FileTimeToSystemTime(&file_time, &mut utc) != 0
            && ffi::SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) != 0
    };
    ok.then_some(LocalDateTime {
        year: local.year,
        month: local.month as u8,
        day: local.day as u8,
        hour: local.hour as u8,
        minute: local.minute as u8,
        second: local.second as u8,
    })
}

/// Hors Windows : heure universelle.
#[cfg(not(windows))]
pub fn local_time(time: SystemTime) -> Option<LocalDateTime> {
    let seconds = match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    };
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    Some(LocalDateTime {
        year: u16::try_from(yoe + era * 400 + i64::from(month <= 2)).ok()?,
        month: month as u8,
        day: (doy - (153 * mp + 2) / 5 + 1) as u8,
        hour: (rest / 3600) as u8,
        minute: (rest / 60 % 60) as u8,
        second: (rest % 60) as u8,
    })
}

#[cfg(windows)]
mod ffi {
    #[repr(C)]
    pub struct FileTime {
        pub low: u32,
        pub high: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    pub struct SystemTime {
        pub year: u16,
        pub month: u16,
        pub day_of_week: u16,
        pub day: u16,
        pub hour: u16,
        pub minute: u16,
        pub second: u16,
        pub milliseconds: u16,
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
        pub fn FileTimeToSystemTime(file: *const FileTime, system: *mut SystemTime) -> i32;
        pub fn SystemTimeToTzSpecificLocalTime(
            zone: *const core::ffi::c_void,
            utc: *const SystemTime,
            local: *mut SystemTime,
        ) -> i32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        assert_eq!(rename(&a, &b).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&a).unwrap() + &std::fs::read_to_string(&b).unwrap(), "ab");
    }

    #[test]
    fn local_time_is_plausible() {
        // 1er mars 2024 à midi, heure universelle ; aucun fuseau ne change le mois.
        let time = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_709_294_400);
        let local = local_time(time).unwrap();
        assert_eq!((local.year, local.month, local.minute % 15, local.second), (2024, 3, 0, 0));
        assert!((1..=2).contains(&local.day));
    }
}
