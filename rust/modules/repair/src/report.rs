//! Bilan destiné à l'utilisateur (textes) et à l'interface (codes, JSON).
use serde::Serialize;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// À savoir, sans dégât.
    Info,
    /// Anomalie corrigée sans perte connue.
    Repaired,
    /// Du contenu est perdu ou douteux.
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    Header,
    Truncated,
    Xref,
    Trailer,
    Catalog,
    PageTree,
    OrphanPages,
    PagesLost,
    PageAttributes,
    ObjectSyntax,
    ObjectMissing,
    ObjectStream,
    StreamLength,
    StreamData,
    TextConversion,
    ImagesAsPages,
    /// Police réparée, remplacée ou restée inutilisable.
    Font,
    Encrypted,
    Signature,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub code: Code,
    pub severity: Severity,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Aucun dégât : la sortie est une copie exacte.
    Healthy,
    /// Tout ce qui a été vérifié est récupéré.
    Repaired,
    /// Fichier lisible, mais du contenu manque ou est douteux.
    Partial,
}

#[derive(Debug, Clone, Serialize)]
pub struct PageReport {
    /// Numéro dans le fichier réparé, à partir de 1.
    pub page: usize,
    pub intact: bool,
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub status: Status,
    /// Nombre de pages annoncé par l'original, s'il est encore lisible.
    pub pages_expected: Option<usize>,
    pub pages_recovered: usize,
    pub pages: Vec<PageReport>,
    pub findings: Vec<Finding>,
    pub input_size: usize,
    pub output_size: Option<usize>,
}

impl Report {
    pub fn has(&self, code: Code) -> bool {
        self.findings.iter().any(|f| f.code == code)
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "État : {}", match self.status {
            Status::Healthy if self.has(Code::Encrypted) => "structure saine ; contenu chiffré, non contrôlé",
            Status::Healthy => "fichier sain, aucune réparation nécessaire",
            Status::Repaired => "réparé, aucune perte détectée",
            Status::Partial => "réparé partiellement, du contenu est perdu ou douteux",
        })?;
        match self.pages_expected {
            Some(n) => writeln!(f, "Pages : {} récupérée(s) sur {n} annoncée(s)", self.pages_recovered)?,
            None => writeln!(f, "Pages : {} récupérée(s), nombre d'origine inconnu", self.pages_recovered)?,
        }
        for x in &self.findings {
            let tag = match x.severity {
                Severity::Info => "INFO  ",
                Severity::Repaired => "RÉPARÉ",
                Severity::Lost => "PERTE ",
            };
            writeln!(f, "  [{tag}] {}", x.message)?;
        }
        for p in self.pages.iter().filter(|p| !p.intact) {
            writeln!(f, "  Page {} : {}", p.page, p.problems.join(" ; "))?;
        }
        Ok(())
    }
}
