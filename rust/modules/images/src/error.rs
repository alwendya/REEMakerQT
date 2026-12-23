use std::path::PathBuf;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("{path} : {source}")]
    File {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{} existe déjà", .0.display())]
    Exists(PathBuf),
    #[error("PDF illisible : {0}")]
    InvalidPdf(String),
    #[error("ce PDF demande un mot de passe, ou le mot de passe est faux")]
    Password,
    #[error("ce PDF est protégé ; le fichier allégé perdrait sa protection")]
    WouldRemoveProtection,
    #[error("ce PDF est signé ; l'alléger rendrait la signature invalide")]
    WouldBreakSignature,
    #[error("ce PDF est abîmé ; réparez-le d'abord, sinon du contenu pourrait être perdu")]
    Damaged,
    #[error("sélection de pages « {0} » invalide")]
    PageSelection(String),
    #[error("la page {page} n'existe pas : le document a {count} page(s)")]
    PageOutOfRange { page: usize, count: usize },
    #[error("page {page} : {width} x {height} pixels, c'est trop grand ; baissez la résolution")]
    PageTooLarge {
        page: usize,
        width: u64,
        height: u64,
    },
    #[error("réglage invalide : {0}")]
    Settings(String),
    #[error("échec du rendu de la page {0}")]
    Render(usize),
    #[error("échec de l'encodage : {0}")]
    Encode(String),
    #[error("le fichier produit n'a pas passé la vérification : {0}")]
    Verification(String),
    #[error("opération annulée")]
    Cancelled,
}

impl Error {
    pub(crate) fn file(path: &std::path::Path, source: std::io::Error) -> Self {
        Self::File {
            path: path.to_owned(),
            source,
        }
    }
}
