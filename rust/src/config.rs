//! Réglages et dossiers de données. Le fichier `REEMAKER.ini` de la version Qt
//! est relu tel quel : les clés sont les mêmes, les clés inconnues sont gardées.

use crate::canvas::Couleur;
use crate::tampon::{Coin, StyleTampon};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// Fichier INI au format de `QSettings`.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Ini {
    entrees: Vec<(String, String, String)>, // section, clé, valeur
}

impl Ini {
    pub fn lire_texte(t: &str) -> Ini {
        let mut ini = Ini::default();
        let mut section = String::new();
        for l in t.trim_start_matches('\u{feff}').lines().map(str::trim) {
            if l.is_empty() || l.starts_with(';') {
                continue;
            }
            if let Some(s) = l.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = s.to_string();
            } else if let Some((c, v)) = l.split_once('=') {
                ini.ecrire(&section, &decoder_cle(c.trim()), &decoder(v.trim()));
            }
        }
        ini
    }

    pub fn en_texte(&self) -> String {
        let mut sections: Vec<&str> = Vec::new();
        for e in &self.entrees {
            if !sections.contains(&e.0.as_str()) {
                sections.push(&e.0);
            }
        }
        let mut t = String::new();
        for s in sections {
            t += &format!("[{s}]\r\n");
            for (_, c, v) in self.entrees.iter().filter(|e| e.0 == s) {
                t += &format!("{}={}\r\n", c.replace('%', "%25").replace(' ', "%20").replace('=', "%3D"), encoder(v));
            }
            t += "\r\n";
        }
        t
    }

    pub fn lire(&self, section: &str, cle: &str) -> Option<&str> {
        self.entrees.iter().find(|e| e.0 == section && e.1 == cle).map(|e| e.2.as_str())
    }

    pub fn ecrire(&mut self, section: &str, cle: &str, valeur: &str) {
        match self.entrees.iter_mut().find(|e| e.0 == section && e.1 == cle) {
            Some(e) => e.2 = valeur.into(),
            None => self.entrees.push((section.into(), cle.into(), valeur.into())),
        }
    }
}

fn decoder_cle(c: &str) -> String {
    let mut octets = Vec::new();
    let b = c.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let hexa = (b[i] == b'%').then(|| c.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        octets.push(hexa.unwrap_or(b[i]));
        i += if hexa.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&octets).into_owned()
}

/// Décode les échappements et les guillemets de `QSettings`.
fn decoder(v: &str) -> String {
    let mut s = String::new();
    let mut it = v.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' => {}
            '\\' => match it.next() {
                Some('x') => {
                    let mut n = 0u32;
                    while let Some(d) = it.peek().and_then(|d| d.to_digit(16)) {
                        n = (n << 4 | d) & 0xFFFF;
                        it.next();
                    }
                    s.push(char::from_u32(n).unwrap_or('\u{fffd}'));
                }
                Some('n') => s.push('\n'),
                Some('r') => s.push('\r'),
                Some('t') => s.push('\t'),
                Some(c) => s.push(c),
                None => {}
            },
            c => s.push(c),
        }
    }
    s
}

fn encoder(v: &str) -> String {
    let mut s = String::new();
    let mut guillemets = v.starts_with([' ', '@']) || v.ends_with(' ');
    let mut apres_hexa = false;
    for c in v.chars() {
        let suite = apres_hexa && c.is_ascii_hexdigit();
        apres_hexa = false;
        match c {
            '\n' => s += "\\n",
            '\r' => s += "\\r",
            '\t' => s += "\\t",
            '"' | '\\' => s.extend(['\\', c]),
            ' '..='~' if !suite => {
                guillemets |= matches!(c, ';' | ',' | '=');
                s.push(c);
            }
            c => {
                let mut b = [0u16; 2];
                for u in c.encode_utf16(&mut b) {
                    s += &format!("\\x{u:x}");
                }
                apres_hexa = true;
            }
        }
    }
    if guillemets { format!("\"{s}\"") } else { s }
}

/// Dossiers de travail. À côté de l'exécutable si c'est possible, comme la
/// version d'origine, sinon dans le profil de l'utilisateur.
#[derive(Clone, Debug)]
pub struct Dossiers {
    pub racine: PathBuf,
}

const MODELES_SCRIPT: [(&str, &[u8]); 4] = [
    ("Page de garde Cruas BPA-BPD.txt", include_bytes!("../assets/PDG_modele/Page de garde Cruas BPA-BPD.txt")),
    ("Page de garde Cruas BPA.txt", include_bytes!("../assets/PDG_modele/Page de garde Cruas BPA.txt")),
    ("page de garde standard BPA-BPD.txt", include_bytes!("../assets/PDG_modele/page de garde standard BPA-BPD.txt")),
    ("page de garde standard BPA.txt", include_bytes!("../assets/PDG_modele/page de garde standard BPA.txt")),
];

const MODELES_PDF: [(&str, &[u8]); 6] = [
    ("Page de garde simple.pdf", include_bytes!("../assets/PDG_pdf/Page de garde simple.pdf")),
    ("Page de garde simple (source Word).docx", include_bytes!("../assets/PDG_pdf/Page de garde simple (source Word).docx")),
    ("Page de garde Cruas BPA-BPD.pdf", include_bytes!("../assets/PDG_pdf/Page de garde Cruas BPA-BPD.pdf")),
    ("Page de garde Cruas BPA.pdf", include_bytes!("../assets/PDG_pdf/Page de garde Cruas BPA.pdf")),
    ("page de garde standard BPA-BPD.pdf", include_bytes!("../assets/PDG_pdf/page de garde standard BPA-BPD.pdf")),
    ("page de garde standard BPA.pdf", include_bytes!("../assets/PDG_pdf/page de garde standard BPA.pdf")),
];

impl Dossiers {
    pub fn trouver() -> Result<Dossiers> {
        let exe = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.to_path_buf()));
        let profil = std::env::var_os("APPDATA").map(PathBuf::from).or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config"))).map(|p| p.join("REEMaker"));
        let mut erreur = None;
        for racine in [exe, profil].into_iter().flatten() {
            let d = Dossiers { racine };
            match d.preparer() {
                Ok(()) => return Ok(d),
                Err(e) => erreur = Some(e),
            }
        }
        Err(erreur.unwrap_or_else(|| anyhow::anyhow!("aucun dossier de données utilisable")))
    }

    pub fn scripts(&self) -> PathBuf {
        self.racine.join("PDG_modele")
    }
    pub fn scripts_utilisateur(&self) -> PathBuf {
        self.racine.join("PDG_utilisateur")
    }
    pub fn modeles_pdf(&self) -> PathBuf {
        self.racine.join("PDG_pdf")
    }
    pub fn images(&self) -> PathBuf {
        self.racine.join("Img_resource")
    }
    pub fn ini(&self) -> PathBuf {
        self.racine.join("REEMAKER.ini")
    }

    /// Crée les dossiers et dépose les modèles livrés quand un dossier manque.
    /// Un modèle supprimé par l'utilisateur n'est donc pas remis à chaque fois.
    pub fn preparer(&self) -> Result<()> {
        std::fs::create_dir_all(&self.racine)?;
        let temoin = self.racine.join(".reemaker_ecriture");
        std::fs::write(&temoin, b"")?;
        let _ = std::fs::remove_file(&temoin);
        let logo: [(&str, &[u8]); 1] = [("logoedf.png", include_bytes!("../assets/images/logoedf.png"))];
        for (d, fichiers) in [
            (self.scripts(), &MODELES_SCRIPT[..]),
            (self.scripts_utilisateur(), &[]),
            (self.modeles_pdf(), &MODELES_PDF[..]),
            (self.images(), &logo[..]),
        ] {
            if d.is_dir() {
                continue;
            }
            std::fs::create_dir_all(&d)?;
            for (n, o) in fichiers {
                std::fs::write(d.join(n), o)?;
            }
        }
        Ok(())
    }
}

/// Fichiers d'une extension donnée, triés par nom.
pub fn lister(dossier: &Path, extension: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dossier)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case(extension)))
        .collect();
    v.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    v
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub avance: bool,
    pub site: String,
    pub reference: String,
    pub indice: String,
    pub premier_folio: i64,
    pub cycles: [String; 10],
    pub couleurs: [Couleur; 10],
    pub accents: [Couleur; 10],
    pub coin: Coin,
    pub style: StyleTampon,
    pub marge_laterale: f64,
    pub marge_verticale: f64,
    pub texte_annule: String,
    pub ouvrir_apres: bool,
    pub reparer: bool,
    pub chercher_maj: bool,
    pub preversions: bool,
    /// Jour de la dernière recherche de mise à jour réussie.
    pub jour_maj: String,
    /// Version de REEMaker au dernier lancement, vide avant la 7.2.0.
    pub version: String,
    /// Dernière page de garde choisie dans chaque mode (nom du fichier).
    pub garde_script: String,
    pub garde_pdf: String,
    ini: Ini,
}

const S: &str = "REGLAGES";
const M: &str = "CLE_MANUEL";

impl Config {
    pub fn charger(chemin: &Path) -> Config {
        let ini = std::fs::read(chemin).map(|o| Ini::lire_texte(&crate::script::decoder(&o))).unwrap_or_default();
        Self::depuis(ini)
    }

    pub fn depuis(ini: Ini) -> Config {
        let t = |c: &str, d: &str| ini.lire(S, c).unwrap_or(d).to_string();
        let b = |c: &str, d: bool| ini.lire(S, c).map_or(d, |v| v.eq_ignore_ascii_case("true") || v == "1");
        let n = |c: &str, d: f64| ini.lire(S, c).and_then(|v| v.replace(',', ".").parse::<f64>().ok()).unwrap_or(d);
        let coul = |c: &str, i: usize, d: Couleur| ini.lire(S, &format!("{c}{i}")).and_then(Couleur::depuis_hexa).unwrap_or(d);
        Config {
            avance: b("ModeAvance", false),
            site: t("TAMPON_NomDuSite", ""),
            reference: t("TAMPON_ReferenceREE", ""),
            indice: t("TAMPON_Indice", ""),
            premier_folio: n("Folio_premier_numero", 3.0) as i64,
            cycles: std::array::from_fn(|i| t(&format!("CycleTranche{i}"), "")),
            couleurs: std::array::from_fn(|i| coul("CouleurTampon", i, Couleur(0, 0, 255))),
            accents: std::array::from_fn(|i| coul("CouleurAccent", i, Couleur(232, 232, 232))),
            coin: Coin::TOUS[(n("EmplacementTampon", 0.0) as usize).min(3)].0,
            style: if b("TAMPONCLASSIQUE", false) { StyleTampon::Classique } else { StyleTampon::Compact },
            marge_laterale: n("MargeLateral", 15.0),
            marge_verticale: n("MargeVertical", 15.0),
            texte_annule: t("FolioAnnule", "Folio annulé"),
            ouvrir_apres: b("OuvrirApres", true),
            reparer: b("Reparer", true),
            chercher_maj: b("ChercherMiseAJour", true),
            preversions: b("Preversions", false),
            jour_maj: t("DerniereRecherche", ""),
            version: t("VersionRust", ""),
            garde_script: t("PDGutilise", ""),
            garde_pdf: t("PDGpdf", ""),
            ini,
        }
    }

    pub fn enregistrer(&mut self, chemin: &Path) -> Result<()> {
        let b = |v: bool| v.to_string();
        let mut e = vec![
            ("ModeAvance".to_string(), b(self.avance)),
            ("TAMPON_NomDuSite".into(), self.site.clone()),
            ("TAMPON_ReferenceREE".into(), self.reference.clone()),
            ("TAMPON_Indice".into(), self.indice.clone()),
            ("Folio_premier_numero".into(), self.premier_folio.to_string()),
            ("EmplacementTampon".into(), Coin::TOUS.iter().position(|c| c.0 == self.coin).unwrap_or(0).to_string()),
            ("TAMPONCLASSIQUE".into(), b(self.style == StyleTampon::Classique)),
            ("MargeLateral".into(), self.marge_laterale.to_string()),
            ("MargeVertical".into(), self.marge_verticale.to_string()),
            ("FolioAnnule".into(), self.texte_annule.clone()),
            ("OuvrirApres".into(), b(self.ouvrir_apres)),
            ("Reparer".into(), b(self.reparer)),
            ("ChercherMiseAJour".into(), b(self.chercher_maj)),
            ("Preversions".into(), b(self.preversions)),
            ("DerniereRecherche".into(), self.jour_maj.clone()),
            ("VersionRust".into(), self.version.clone()),
            ("PDGutilise".into(), self.garde_script.clone()),
            ("PDGpdf".into(), self.garde_pdf.clone()),
        ];
        for i in 0..10 {
            e.push((format!("CycleTranche{i}"), self.cycles[i].clone()));
            e.push((format!("CouleurTampon{i}"), self.couleurs[i].hexa()));
            e.push((format!("CouleurAccent{i}"), self.accents[i].hexa()));
        }
        for (c, v) in e {
            self.ini.ecrire(S, &c, &v);
        }
        std::fs::write(chemin, self.ini.en_texte()).with_context(|| format!("écriture de {}", chemin.display()))
    }

    /// Dernier dossier utilisé pour un usage donné.
    pub fn dossier(&self, usage: &str) -> Option<PathBuf> {
        self.ini.lire(M, &format!("Dossier{usage}")).map(PathBuf::from).filter(|p| p.is_dir())
    }
    pub fn retenir_dossier(&mut self, usage: &str, fichier: &Path) {
        let d = if fichier.is_dir() { Some(fichier) } else { fichier.parent() };
        if let Some(d) = d {
            self.ini.ecrire(M, &format!("Dossier{usage}"), &d.to_string_lossy());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini_qt() {
        let qt = "[REGLAGES]\r\nFolioAnnule=Folio annul\\xe9\r\nTAMPON_NomDuSite=\"A, B; C\"\r\nEmplacementTampon=2\r\nTAMPONCLASSIQUE=true\r\nCouleurTampon3=#ff0000\r\n\r\n[CLE_MANUEL]\r\nAutre%20cl%E9=C:/Temp\r\n";
        let ini = Ini::lire_texte(qt);
        let mut c = Config::depuis(ini);
        assert_eq!(c.texte_annule, "Folio annulé");
        assert_eq!(c.site, "A, B; C");
        assert_eq!(c.coin, Coin::BasGauche);
        assert_eq!(c.style, StyleTampon::Classique);
        assert_eq!(c.couleurs[3], Couleur(255, 0, 0));
        c.reference = "été=\"C:\\x\" abc é1 ".into();
        let p = std::env::temp_dir().join(format!("reemaker_{}.ini", std::process::id()));
        c.enregistrer(&p).unwrap();
        let r = Config::charger(&p);
        std::fs::remove_file(&p).unwrap();
        assert_eq!(r.reference, c.reference);
        assert_eq!(r.texte_annule, c.texte_annule);
        assert_eq!(r.site, c.site);
    }
}
