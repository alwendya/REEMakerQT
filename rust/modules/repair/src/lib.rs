//! Réparation de PDF corrompus.
//!
//! L'original n'est jamais ouvert en écriture. Le résultat est relu et contrôlé avant d'être rendu.
//!
//! ```no_run
//! let r = pdf_repair::repair_file("abime.pdf", "repare.pdf", false)?;
//! println!("{r}");
//! # Ok::<(), pdf_repair::Error>(())
//! ```
mod filters;
mod fonts;
mod jpeg;
mod object;
mod pages;
mod parse;
mod repair;
mod report;
mod scan;
mod streams;
mod xref;

pub use report::{Code, Finding, PageReport, Report, Severity, Status};
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::Path;

#[derive(Debug)]
pub enum Error {
    NotAPdf(String),
    /// Ni page ni image exploitable.
    NoPages,
    /// Les pages existent mais tout leur contenu compressé est détruit.
    Unreadable(String),
    /// PDF chiffré que cette version ne sait pas réparer.
    Encrypted(String),
    SameFile,
    OutputExists,
    /// Le résultat n'a pas passé le contrôle final : il n'est pas livré.
    Verification(String),
    Io(std::io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotAPdf(m) => write!(f, "ce fichier n'est pas un PDF exploitable : {m}"),
            Error::NoPages => write!(f, "irrécupérable : aucune page ni image exploitable n'a survécu"),
            Error::Unreadable(m) => write!(f, "irrécupérable : {m}"),
            Error::Encrypted(m) => write!(f, "PDF chiffré non réparable par cette version : {m}"),
            Error::SameFile => write!(f, "la sortie est le fichier d'origine : refusé, l'original n'est jamais modifié"),
            Error::OutputExists => write!(f, "le fichier de sortie existe déjà"),
            Error::Verification(m) => write!(f, "le fichier reconstruit n'a pas passé le contrôle final : {m}"),
            Error::Io(e) => write!(f, "erreur de fichier : {e}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

/// Dit ce qui est abîmé et ce qu'une réparation récupérerait, sans rien produire.
pub fn diagnose(data: &[u8]) -> Result<Report, Error> {
    repair::analyze(data, true).map(|a| a.report)
}

/// Répare en mémoire. Un fichier sain est rendu à l'identique, octet pour octet.
pub fn repair_bytes(data: &[u8]) -> Result<(Vec<u8>, Report), Error> {
    match attempt(data, true) {
        // La correction des polices ne doit jamais empêcher le reste de la réparation.
        Err(Error::Verification(m)) => attempt(data, false).map(|(out, mut report)| {
            let message = format!("correction des polices abandonnée, contrôle final non satisfait : {m}");
            report.findings.push(Finding { code: Code::Font, severity: Severity::Lost, message });
            report.status = Status::Partial;
            (out, report)
        }),
        r => r,
    }
}

/// Comme [`repair_bytes`], sans contrôler ni remplacer les polices : pour ouvrir un fichier abîmé
/// en changeant le moins de choses possible.
pub fn repair_structure(data: &[u8]) -> Result<(Vec<u8>, Report), Error> {
    attempt(data, false)
}

fn attempt(data: &[u8], fonts: bool) -> Result<(Vec<u8>, Report), Error> {
    let a = repair::analyze(data, fonts)?;
    let out = if a.report.status == Status::Healthy { data.to_vec() } else { repair::write(&a) };
    let mut report = a.report;
    if report.status != Status::Healthy {
        let check = diagnose(&out).map_err(|e| Error::Verification(e.to_string()))?;
        let known_bad_font = !fonts || report.findings.iter().any(|f| f.code == Code::Font && f.severity == Severity::Lost);
        let structural = |f: &&Finding| {
            f.severity != Severity::Info
                && !matches!(f.code, Code::StreamData | Code::TextConversion)
                && !(f.code == Code::Font && known_bad_font)
        };
        if let Some(f) = check.findings.iter().find(structural) {
            return Err(Error::Verification(f.message.clone()));
        }
        if check.pages_recovered != report.pages_recovered {
            return Err(Error::Verification("le nombre de pages diffère".into()));
        }
    }
    report.output_size = Some(out.len());
    Ok((out, report))
}

/// Répare `input` vers un nouveau fichier `output`.
///
/// Refuse d'écrire sur l'original, même avec `overwrite`. L'écriture passe par un fichier temporaire
/// voisin : une panne ne laisse pas de sortie incomplète.
pub fn repair_file(input: impl AsRef<Path>, output: impl AsRef<Path>, overwrite: bool) -> Result<Report, Error> {
    let (input, output) = (input.as_ref(), output.as_ref());
    let data = fs::read(input)?;
    if output.exists() {
        if fs::canonicalize(input)? == fs::canonicalize(output)? {
            return Err(Error::SameFile);
        }
        if !overwrite {
            return Err(Error::OutputExists);
        }
    }
    let (out, report) = repair_bytes(&data)?;
    let mut name = output.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    let tmp = output.with_file_name(name);
    let written = (|| {
        let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(&out)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, output)
    })();
    if let Err(e) = written {
        if e.kind() != std::io::ErrorKind::AlreadyExists {
            let _ = fs::remove_file(&tmp);
        }
        return Err(e.into());
    }
    Ok(report)
}
