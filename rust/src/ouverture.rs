//! Ouverture d'un PDF : contrôle, et réparation s'il est abîmé.

use crate::pdf;
use anyhow::{bail, Result};
use lopdf::Document;
use pdf_repair::{Report, Severity, Status};

pub struct Ouverture {
    pub doc: Document,
    /// Le fichier d'origine, ou sa version réparée.
    pub octets: Vec<u8>,
    /// Dégâts constatés, à montrer à l'utilisateur.
    pub remarque: Option<String>,
}

const PERTE: &str = "Du contenu peut manquer : comparez les pages avec l'original.";

/// Ouvre un PDF. La lecture ignore sans erreur ce qu'elle ne comprend pas, et des
/// pages sortiraient blanches : le fichier est donc toujours contrôlé.
/// L'original n'est jamais modifié.
pub fn ouvrir(octets: Vec<u8>, reparer: bool) -> Result<Ouverture> {
    let mut lu = pdf::charger_memoire(&octets, false);
    if lu.as_ref().is_err_and(|e| e.is::<pdf::MotDePasse>()) {
        return lu.map(|doc| Ouverture { doc, octets, remarque: None });
    }
    let complet = lu.as_mut().is_ok_and(pdftk_core::is_sound);
    if !reparer {
        let remarque = (!complet).then(|| format!("Ce document est abîmé. {PERTE}"));
        return lu.map(|doc| Ouverture { doc, octets, remarque });
    }
    match pdf_repair::repair_structure(&octets) {
        Ok((_, r)) if r.status == Status::Healthy && complet => Ok(Ouverture { doc: lu?, octets, remarque: None }),
        Ok((repares, r)) => {
            let pages = lu.as_ref().map_or(0, |d| d.get_pages().len());
            match pdf::charger_memoire(&repares, false) {
                Ok(doc) if doc.get_pages().len() >= pages => Ok(Ouverture { doc, octets: repares, remarque: Some(bilan(&r)) }),
                _ => lu.map(|doc| Ouverture { doc, octets, remarque: Some(format!("Ce document est abîmé et n'a pas pu être réparé. {PERTE}")) }),
            }
        }
        // Un document chiffré, par exemple, ne se répare pas toujours.
        Err(_) if complet => Ok(Ouverture { doc: lu?, octets, remarque: None }),
        Err(e) => match lu {
            Ok(doc) => Ok(Ouverture { doc, octets, remarque: Some(format!("Ce document est abîmé et n'a pas pu être réparé ({e}). {PERTE}")) }),
            Err(_) => bail!("{e}"),
        },
    }
}

/// Résumé d'une réparation, les pertes d'abord.
pub fn bilan(r: &Report) -> String {
    let mut t = match r.status {
        Status::Healthy => return "Aucun dégât trouvé : le document est une copie de l'original.".into(),
        Status::Repaired => "Document abîmé, réparé sans perte connue.".to_string(),
        Status::Partial => format!("Document abîmé, réparé en partie. {PERTE}"),
    };
    let constats = |s: Severity| r.findings.iter().filter(move |f| f.severity == s);
    let tous: Vec<&str> = constats(Severity::Lost).chain(constats(Severity::Repaired)).map(|f| f.message.as_str()).collect();
    for c in tous.iter().take(6) {
        t += &format!("\n- {c}");
    }
    if tous.len() > 6 {
        t += &format!("\n- et {} autre(s) constat(s)", tous.len() - 6);
    }
    t
}
