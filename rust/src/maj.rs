//! Mise à jour depuis les releases GitHub.
//!
//! Le dépôt porte aussi la version Qt : seules les releases dont le tag commence
//! par `0-rust-` sont regardées. Ce préfixe les classe après les tags Qt, dont la
//! version Qt lit le premier pour ses propres mises à jour.

use crate::zip;
use anyhow::{anyhow, bail, ensure, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

const PREFIXE: &str = "0-rust-";
const ZIP: &str = "REEMaker.zip";
const EXE: &str = "REEMaker.exe";
const LICENCES: &str = "LICENCES-TIERS.txt";
/// Nom sans numéro de version : chaque mise à jour écrase le précédent.
pub const GUIDE: &str = "REEMaker - Mode d'emploi.pdf";
const TAILLE_MAX: usize = 300 << 20;

/// `REEMAKER_ESSAI_RELEASES`, lue à la compilation, sert à essayer la mise à jour
/// sur un serveur local. L'exécutable publié ne connaît que GitHub.
const RELEASES: &str = match option_env!("REEMAKER_ESSAI_RELEASES") {
    Some(u) => u,
    None => "https://api.github.com/repos/alwendya/REEMakerQT/releases?per_page=100",
};

pub type Version = [u64; 3];

/// Lit `7.2.0` ; toute autre forme est refusée.
pub fn version(t: &str) -> Option<Version> {
    let v: Vec<u64> = t.split('.').map(|n| n.parse().ok()).collect::<Option<_>>()?;
    v.try_into().ok()
}

#[derive(Clone, Debug, PartialEq)]
struct Fichier {
    url: String,
    sha256: String,
    taille: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MiseAJour {
    pub version: String,
    pub preversion: bool,
    pub notes: String,
    pub page: String,
    /// `REEMaker.zip`, ou `REEMaker.exe` seul.
    programme: Fichier,
    zip: bool,
    licences: Option<Fichier>,
}

impl MiseAJour {
    /// Taille du téléchargement en Mo, au moins 1.
    pub fn mo(&self) -> usize {
        self.programme.taille.div_ceil(1 << 20).max(1)
    }
}

/// Cherche une version plus récente que celle-ci.
pub fn chercher(preversions: bool) -> Result<Option<MiseAJour>> {
    let o = reseau::lire(RELEASES, 8 << 20, &mut |_| true).context("GitHub ne répond pas")?;
    choisir(&o, crate::VERSION, preversions)
}

pub enum Recherche {
    AJour,
    Trouvee(MiseAJour),
    /// Rien d'autre qu'une préversion, alors que l'option ne les accepte pas.
    PreversionIgnoree(MiseAJour),
}

/// Comme `chercher`, mais signale aussi la préversion que l'option écarte.
pub fn chercher_tout(preversions: bool) -> Result<Recherche> {
    let o = reseau::lire(RELEASES, 8 << 20, &mut |_| true).context("GitHub ne répond pas")?;
    trier(&o, crate::VERSION, preversions)
}

fn trier(json: &[u8], actuelle: &str, preversions: bool) -> Result<Recherche> {
    if let Some(m) = choisir(json, actuelle, preversions)? {
        return Ok(Recherche::Trouvee(m));
    }
    Ok(choisir(json, actuelle, true)?.map_or(Recherche::AJour, Recherche::PreversionIgnoree))
}

/// Garde la release Rust la plus récente, si elle dépasse `actuelle`.
fn choisir(json: &[u8], actuelle: &str, preversions: bool) -> Result<Option<MiseAJour>> {
    let v: Value = serde_json::from_slice(json).context("réponse de GitHub illisible")?;
    let Some(liste) = v.as_array() else {
        bail!("réponse inattendue de GitHub : {}", v["message"].as_str().unwrap_or("format inconnu"));
    };
    let actuelle = version(actuelle).context("version actuelle illisible")?;
    let vrai = |r: &Value, c: &str| r[c].as_bool().unwrap_or(false);
    Ok(liste
        .iter()
        .filter(|r| !vrai(r, "draft") && (preversions || !vrai(r, "prerelease")))
        .filter_map(|r| {
            let nom = r["tag_name"].as_str()?.strip_prefix(PREFIXE)?;
            let n = version(nom).filter(|n| *n > actuelle)?;
            let (zip, programme) = match fichier(r, ZIP) {
                Some(f) => (true, f),
                None => (false, fichier(r, EXE)?),
            };
            let m = MiseAJour {
                version: nom.into(),
                preversion: vrai(r, "prerelease"),
                notes: r["body"].as_str().unwrap_or("").trim().into(),
                page: r["html_url"].as_str()?.into(),
                programme,
                zip,
                licences: fichier(r, LICENCES),
            };
            Some((n, m))
        })
        .max_by_key(|(n, _)| *n)
        .map(|(_, m)| m))
}

/// Un fichier dont GitHub ne donne pas l'empreinte est ignoré : il serait invérifiable.
fn fichier(release: &Value, nom: &str) -> Option<Fichier> {
    let a = release["assets"].as_array()?.iter().find(|a| a["name"] == nom && a["state"] == "uploaded")?;
    let sha256 = a["digest"].as_str()?.strip_prefix("sha256:")?.to_ascii_lowercase();
    let taille = usize::try_from(a["size"].as_u64()?).ok().filter(|t| *t <= TAILLE_MAX)?;
    Some(Fichier { url: a["browser_download_url"].as_str()?.into(), sha256, taille })
}

fn telecharger(f: &Fichier, suivi: &mut dyn FnMut(usize) -> bool) -> Result<Vec<u8>> {
    let o = reseau::lire(&f.url, f.taille, suivi)?;
    ensure!(o.len() == f.taille, "téléchargement incomplet : {} octets sur {}", o.len(), f.taille);
    let h: String = Sha256::digest(&o).iter().map(|b| format!("{b:02x}")).collect();
    ensure!(h == f.sha256, "le fichier reçu ne correspond pas à l'empreinte SHA-256 publiée, il a été rejeté");
    Ok(o)
}

/// Sort un fichier du zip, à la racine ou dans un dossier. Les fichiers annexes
/// que macOS ajoute dans `__MACOSX` ne comptent pas.
fn extraire(archive: &[u8], nom: &str) -> Result<Vec<u8>> {
    let l = zip::lister(archive)?;
    let mut l = l.iter().filter(|e| !e.nom.starts_with("__MACOSX/") && e.nom.rsplit('/').next().is_some_and(|n| n.eq_ignore_ascii_case(nom)));
    match (l.next(), l.next()) {
        (Some(e), None) => e.lire(TAILLE_MAX),
        (None, _) => bail!("{nom} manque dans le zip publié"),
        _ => bail!("le zip publié contient plusieurs {nom}"),
    }
}

#[derive(Debug)]
pub struct Installation {
    /// L'ancienne version, qui continue de tourner jusqu'au redémarrage.
    pub ancien: PathBuf,
    /// Le mode d'emploi publié n'a pas pu être écrit, sans doute parce que l'actuel est ouvert.
    pub guide_bloque: bool,
}

/// Télécharge, contrôle et met en place la nouvelle version. `suivi` reçoit les octets lus et rend `false`
/// pour abandonner.
pub fn installer(m: &MiseAJour, exe: &Path, suivi: &mut dyn FnMut(usize) -> bool) -> Result<Installation> {
    let recu = telecharger(&m.programme, suivi)?;
    let sorti = if m.zip { Some(extraire(&recu, EXE)?) } else { None };
    let o = sorti.as_ref().unwrap_or(&recu);
    ensure!(o.starts_with(b"MZ"), "le fichier publié n'est pas un programme Windows");
    let ancien = remplacer(exe, o)?;
    // Le texte des licences accompagne l'exe, mais son absence ne gêne pas la mise à jour.
    let licences = if m.zip { extraire(&recu, LICENCES).ok() } else { None };
    if let Some(o) = licences.or_else(|| telecharger(m.licences.as_ref()?, &mut |_| true).ok()) {
        let _ = std::fs::write(exe.with_file_name(LICENCES), o);
    }
    let guide = if m.zip { extraire(&recu, GUIDE).ok() } else { None };
    let guide_bloque = guide.is_some_and(|o| poser(&exe.with_file_name(GUIDE), &o).is_err());
    Ok(Installation { ancien, guide_bloque })
}

/// Écrit à côté puis renomme : une écriture interrompue ne laisse pas de fichier abîmé.
fn poser(p: &Path, octets: &[u8]) -> std::io::Result<()> {
    let t = p.with_extension("maj-nouveau");
    let r = std::fs::write(&t, octets).and_then(|()| renommer(&t, p));
    if r.is_err() {
        let _ = std::fs::remove_file(&t);
    }
    r
}

/// `REEMaker.exe` et `suffixe` donnent `REEMaker.suffixe.exe` : le fichier reste
/// reconnaissable comme programme, par l'utilisateur comme par un antivirus.
fn voisin(exe: &Path, suffixe: &str) -> PathBuf {
    let mut n = exe.file_stem().unwrap_or_default().to_owned();
    n.push(format!(".{suffixe}.exe"));
    exe.with_file_name(n)
}

const NOUVEAU: &str = "maj-nouveau";
const ANCIEN: &str = "maj-ancien";

/// Un antivirus peut retenir un instant un fichier qui vient d'être écrit.
fn renommer(de: &Path, vers: &Path) -> std::io::Result<()> {
    let mut r = std::fs::rename(de, vers);
    for _ in 0..15 {
        if r.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
        r = std::fs::rename(de, vers);
    }
    r
}

/// Windows interdit d'écraser un exe ouvert, mais permet de le renommer.
fn remplacer(exe: &Path, octets: &[u8]) -> Result<PathBuf> {
    let nouveau = voisin(exe, NOUVEAU);
    let ecrit = std::fs::File::create(&nouveau).and_then(|mut f| {
        std::io::Write::write_all(&mut f, octets)?;
        f.sync_all()
    });
    let r = ecrit.with_context(|| format!("écriture de {}", nouveau.display())).and_then(|()| {
        // Un antivirus peut retirer ou vider le fichier sans que l'écriture échoue.
        // Mieux vaut le voir avant de toucher à l'exe en place.
        std::thread::sleep(PAUSE);
        ensure!(intact(&nouveau, octets), "le nouvel exe a été bloqué ou retiré juste après son écriture");
        // Un ancien exe encore ouvert ailleurs ne s'efface pas : on prend un autre nom.
        let ancien = (0..20)
            .map(|i| voisin(exe, &format!("{ANCIEN}{i}")))
            .find(|a| !a.exists() || std::fs::remove_file(a).is_ok())
            .context("trop d'anciennes versions encore ouvertes")?;
        renommer(exe, &ancien).with_context(|| format!("mise de côté de {}", exe.display()))?;
        let pose = renommer(&nouveau, exe).map_err(|e| e.to_string()).and_then(|()| {
            std::thread::sleep(PAUSE);
            if intact(exe, octets) { Ok(()) } else { Err("le nouvel exe a été bloqué ou retiré".into()) }
        });
        if let Err(e) = pose {
            retablir(exe, &ancien)?;
            bail!("mise en place de la nouvelle version : {e}");
        }
        Ok(ancien)
    });
    if r.is_err() {
        let _ = std::fs::remove_file(&nouveau);
    }
    r
}

/// Laisse à un antivirus le temps de réagir à un nouveau fichier.
const PAUSE: Duration = Duration::from_millis(1000);

fn intact(p: &Path, octets: &[u8]) -> bool {
    std::fs::read(p).is_ok_and(|o| o == octets)
}

/// Remet l'ancienne version à sa place.
pub fn retablir(exe: &Path, ancien: &Path) -> Result<()> {
    let _ = std::fs::remove_file(exe);
    renommer(ancien, exe).map_err(|e| anyhow!("l'ancienne version n'a pas pu être remise ({e}). Elle se trouve dans {} : renommez ce fichier en {}", ancien.display(), nom(exe)))
}

fn nom(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Dit si l'exe peut être remplacé, sans toucher à rien d'autre.
pub fn remplacable(exe: &Path) -> bool {
    let t = exe.with_file_name(".reemaker_maj");
    let ok = std::fs::write(&t, b"").is_ok();
    let _ = std::fs::remove_file(&t);
    ok
}

/// Efface les restes d'une mise à jour. Juste après un redémarrage, l'ancienne
/// version peut mettre quelques secondes à se fermer.
pub fn nettoyer(exe: &Path) {
    for essai in 0..20 {
        let mut reste = false;
        for a in (0..20).map(|i| voisin(exe, &format!("{ANCIEN}{i}"))).filter(|a| a.exists()) {
            reste |= std::fs::remove_file(a).is_err();
        }
        if !reste {
            return;
        }
        if essai < 19 {
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

/// WinINet suit les réglages de proxy et les certificats de Windows, comme le navigateur.
#[cfg(windows)]
mod reseau {
    use super::*;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Networking::WinInet::*;

    struct Poignee(*mut c_void);
    impl Drop for Poignee {
        fn drop(&mut self) {
            unsafe { InternetCloseHandle(self.0) };
        }
    }

    fn large(t: &str) -> Vec<u16> {
        t.encode_utf16().chain([0]).collect()
    }

    fn erreur(quoi: &str) -> anyhow::Error {
        let e = std::io::Error::last_os_error();
        match e.raw_os_error().unwrap_or(0) as u32 {
            ERROR_INTERNET_NAME_NOT_RESOLVED | ERROR_INTERNET_CANNOT_CONNECT | ERROR_INTERNET_DISCONNECTED => anyhow!("{quoi} : pas d'accès au serveur"),
            ERROR_INTERNET_TIMEOUT => anyhow!("{quoi} : délai dépassé"),
            n => anyhow!("{quoi} : erreur Windows {n}"),
        }
    }

    pub fn lire(url: &str, max: usize, suivi: &mut dyn FnMut(usize) -> bool) -> Result<Vec<u8>> {
        let agent = large(&format!("REEMaker/{}", crate::VERSION));
        let url = large(url);
        let entetes = large("Accept: application/vnd.github+json, application/octet-stream\r\n");
        // Sûr : les chaînes finissent par zéro et vivent plus longtemps que les appels,
        // chaque poignée est contrôlée puis fermée une seule fois.
        unsafe {
            let s = InternetOpenW(agent.as_ptr(), INTERNET_OPEN_TYPE_PRECONFIG, null(), null(), 0);
            ensure!(!s.is_null(), erreur("connexion"));
            let s = Poignee(s);
            let delai: u32 = 20_000;
            for o in [INTERNET_OPTION_CONNECT_TIMEOUT, INTERNET_OPTION_SEND_TIMEOUT, INTERNET_OPTION_RECEIVE_TIMEOUT] {
                InternetSetOptionW(s.0, o, (&raw const delai).cast(), 4);
            }
            let options = INTERNET_FLAG_RELOAD | INTERNET_FLAG_NO_CACHE_WRITE | INTERNET_FLAG_NO_COOKIES | INTERNET_FLAG_NO_UI;
            let r = InternetOpenUrlW(s.0, url.as_ptr(), entetes.as_ptr(), u32::MAX, options, 0);
            ensure!(!r.is_null(), erreur("connexion"));
            let r = Poignee(r);
            let (mut code, mut n) = (0u32, 4u32);
            let ok = HttpQueryInfoW(r.0, HTTP_QUERY_STATUS_CODE | HTTP_QUERY_FLAG_NUMBER, (&raw mut code).cast(), &mut n, null_mut());
            ensure!(ok != 0, erreur("réponse"));
            verifier_code(code)?;
            let mut o = Vec::new();
            let mut bloc = vec![0u8; 256 << 10];
            loop {
                let mut n = 0u32;
                ensure!(InternetReadFile(r.0, bloc.as_mut_ptr().cast(), bloc.len() as u32, &mut n) != 0, erreur("lecture"));
                if n == 0 {
                    return Ok(o);
                }
                o.extend_from_slice(&bloc[..n as usize]);
                ensure!(o.len() <= max, "réponse plus longue que prévu");
                ensure!(suivi(o.len()), "abandon");
            }
        }
    }
}

/// Linux ne sert qu'au développement : `curl` suffit.
#[cfg(not(windows))]
mod reseau {
    use super::*;
    use std::io::Read;

    pub fn lire(url: &str, max: usize, suivi: &mut dyn FnMut(usize) -> bool) -> Result<Vec<u8>> {
        let mut p = std::process::Command::new("curl")
            .args(["-sSL", "--connect-timeout", "20", "-w", "%{stderr}%{http_code}", "--", url])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .context("curl")?;
        let (mut o, mut bloc) = (Vec::new(), vec![0u8; 256 << 10]);
        let mut sortie = p.stdout.take().context("curl")?;
        loop {
            let n = sortie.read(&mut bloc)?;
            if n == 0 {
                break;
            }
            o.extend_from_slice(&bloc[..n]);
            if o.len() > max || !suivi(o.len()) {
                let _ = p.kill();
                let _ = p.wait();
                bail!(if o.len() > max { "réponse plus longue que prévu" } else { "abandon" });
            }
        }
        let e = String::from_utf8_lossy(&p.wait_with_output()?.stderr).into_owned();
        verifier_code(e.trim().parse().map_err(|_| anyhow!("{}", e.trim()))?)?;
        Ok(o)
    }
}

fn verifier_code(code: u32) -> Result<()> {
    match code {
        200 => Ok(()),
        403 | 429 => bail!("accès refusé par le serveur ou trop de demandes (code {code}), réessayez plus tard"),
        407 => bail!("le proxy du réseau demande une identification (code 407)"),
        c => bail!("le serveur a répondu par le code {c}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn release(tag: &str, pre: bool, exe: &str, url: &str, octets: &[u8]) -> Value {
        let h: String = Sha256::digest(octets).iter().map(|b| format!("{b:02x}")).collect();
        serde_json::json!({
            "tag_name": tag, "prerelease": pre, "draft": false, "body": "Notes", "html_url": "https://exemple/page",
            "assets": [{ "name": exe, "state": "uploaded", "size": octets.len(), "digest": format!("sha256:{h}"), "browser_download_url": url }],
        })
    }

    fn trouver(l: &[Value], pre: bool) -> Option<String> {
        choisir(&serde_json::to_vec(l).unwrap(), "7.2.0", pre).unwrap().map(|m| m.version)
    }

    #[test]
    fn choix_de_la_release() {
        let r = |t: &str, pre: bool| release(t, pre, EXE, "u", b"MZ");
        // Les versions Qt, plus anciennes ou égales, et les tags inconnus sont ignorés.
        assert_eq!(trouver(&[r("8-release.0.0.0", false), r("9.0.0", false), r("0-rust-7.2.0", false), r("0-rust-7.1.9", false), r("0-rust-9.0.0-essai", false)], true), None);
        // Comparaison par nombres, quel que soit l'ordre de la liste.
        assert_eq!(trouver(&[r("0-rust-7.9.0", false), r("0-rust-7.10.0", false), r("0-rust-7.3.0", false)], false).as_deref(), Some("7.10.0"));
        // Préversions seulement sur demande.
        let l = [r("0-rust-8.0.0", true), r("0-rust-7.3.0", false)];
        assert_eq!(trouver(&l, false).as_deref(), Some("7.3.0"));
        assert_eq!(trouver(&l, true).as_deref(), Some("8.0.0"));
        // Une préversion écartée est signalée, sauf si une version définitive est à proposer.
        let tri = |l: &[Value], pre: bool| match trier(&serde_json::to_vec(l).unwrap(), "7.2.0", pre).unwrap() {
            Recherche::AJour => "à jour".into(),
            Recherche::Trouvee(m) => m.version,
            Recherche::PreversionIgnoree(m) => format!("ignorée {}", m.version),
        };
        assert_eq!(tri(&l, false), "7.3.0");
        assert_eq!(tri(&l[..1], false), "ignorée 8.0.0");
        assert_eq!(tri(&l[..1], true), "8.0.0");
        assert_eq!(tri(&[r("0-rust-7.1.0", true)], false), "à jour");
        // Sans exe, sans empreinte ou en brouillon : rien à installer.
        let mut sans = r("0-rust-8.0.0", false);
        sans["assets"][0]["digest"] = Value::Null;
        let mut brouillon = r("0-rust-8.0.0", false);
        brouillon["draft"] = true.into();
        assert_eq!(trouver(&[sans, brouillon, release("0-rust-8.0.0", false, "REEMaker.Update.7z", "u", b"MZ")], true), None);
        assert!(choisir(br#"{"message":"API rate limit exceeded"}"#, "7.2.0", false).unwrap_err().to_string().contains("rate limit"));
    }

    /// Serveur HTTP minimal : `/redirige` renvoie vers `/exe`.
    fn serveur(octets: Vec<u8>) -> String {
        let s = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", s.local_addr().unwrap());
        std::thread::spawn(move || {
            for c in s.incoming() {
                let mut c = c.unwrap();
                let mut b = [0u8; 4096];
                let n = c.read(&mut b).unwrap_or(0);
                let chemin = String::from_utf8_lossy(&b[..n]).split(' ').nth(1).unwrap_or("").to_string();
                let (tete, corps): (&str, &[u8]) = match chemin.as_str() {
                    "/exe" => ("200 OK", &octets),
                    "/redirige" => ("302 Found\r\nLocation: /exe", b""),
                    _ => ("404 Not Found", b"non"),
                };
                let _ = write!(c, "HTTP/1.1 {tete}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", corps.len());
                let _ = c.write_all(corps);
            }
        });
        base
    }

    #[test]
    fn telechargement_et_remplacement() {
        let neuf: Vec<u8> = b"MZ".iter().copied().chain((0..3_000_000u32).map(|i| (i % 251) as u8)).collect();
        let base = serveur(neuf.clone());
        let d = std::env::temp_dir().join(format!("reemaker_maj_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let exe = d.join("Mon REEMaker.exe");
        std::fs::write(&exe, b"ancien").unwrap();
        let maj = |url: &str, octets: &[u8]| {
            let l = [release("0-rust-7.3.0", false, EXE, &format!("{base}{url}"), octets)];
            choisir(&serde_json::to_vec(&l).unwrap(), "7.2.0", false).unwrap().unwrap()
        };
        let noms = || {
            let mut v: Vec<_> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            v.sort();
            v
        };
        // Fichier altéré, incomplet, trop long, absent, ou abandon : l'exe en place ne bouge pas.
        let mut altere = neuf.clone();
        altere[100] ^= 1;
        for (m, attendu) in [(maj("/exe", &altere), "SHA-256"), (maj("/exe", &[neuf.clone(), vec![0]].concat()), "incomplet"), (maj("/exe", &neuf[..9]), "plus longue"), (maj("/rien", &neuf), "404")] {
            let e = format!("{:#}", installer(&m, &exe, &mut |_| true).unwrap_err());
            assert!(e.contains(attendu), "{e}");
        }
        assert!(installer(&maj("/exe", &neuf), &exe, &mut |_| false).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"ancien");
        assert_eq!(noms(), ["Mon REEMaker.exe"]);

        let mut lu = 0;
        installer(&maj("/redirige", &neuf), &exe, &mut |n| {
            lu = n;
            true
        })
        .unwrap();
        assert_eq!(lu, neuf.len());
        assert_eq!(std::fs::read(&exe).unwrap(), neuf);
        assert_eq!(noms(), ["Mon REEMaker.exe", "Mon REEMaker.maj-ancien0.exe"]);
        nettoyer(&exe);
        assert_eq!(noms(), ["Mon REEMaker.exe"]);
        assert!(remplacable(&exe) && !remplacable(&d.join("absent").join("a.exe")));
        assert_eq!(noms(), ["Mon REEMaker.exe"]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn mise_a_jour_par_zip() {
        use crate::zip::tests::archive;
        let essai = |cas: &str, z: Vec<u8>| {
            let d = std::env::temp_dir().join(format!("reemaker_zip_{}_{cas}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            let exe = d.join("REEMaker.exe");
            std::fs::write(&exe, b"ancien").unwrap();
            let mut r = release("0-rust-7.5.0", false, ZIP, &format!("{}/exe", serveur(z.clone())), &z);
            // Le zip passe avant un exe seul.
            r["assets"].as_array_mut().unwrap().insert(0, release("x", false, EXE, "http://127.0.0.1:1/", b"MZ")["assets"][0].clone());
            let m = choisir(&serde_json::to_vec(&[r]).unwrap(), "7.4.1", false).unwrap().unwrap();
            let fait = installer(&m, &exe, &mut |_| true).map_err(|e| format!("{e:#}"));
            let licences = std::fs::read(d.join(LICENCES)).ok();
            let retour = fait.map(|i| {
                let neuf = std::fs::read(&exe).unwrap();
                retablir(&exe, &i.ancien).unwrap();
                assert!(!i.guide_bloque);
                neuf
            });
            assert_eq!(std::fs::read(&exe).unwrap(), b"ancien");
            assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1 + licences.is_some() as usize);
            std::fs::remove_dir_all(&d).unwrap();
            retour.map(|n| (n, licences))
        };
        // Zip fait par macOS, puis zip d'un dossier avec les licences.
        assert_eq!(essai("mac", archive(&[("REEMaker.exe", b"MZ neuf"), ("__MACOSX/._REEMaker.exe", b"x"), ("__MACOSX/REEMaker.exe", b"x")])).unwrap(), (b"MZ neuf".to_vec(), None));
        assert_eq!(essai("dossier", archive(&[("R/REEMaker.exe!", b"MZ"), ("R/LICENCES-TIERS.txt", b"L")])).unwrap(), (b"MZ".to_vec(), Some(b"L".to_vec())));
        for (cas, z, attendu) in [
            ("vide", archive(&[("autre.exe", b"MZ")]), "manque"),
            ("double", archive(&[("a/REEMaker.exe", b"MZ"), ("b/REEMaker.exe", b"MZ")]), "plusieurs"),
            ("faux", archive(&[("REEMaker.exe", b"<html>")]), "programme Windows"),
            ("html", b"<html>acces refuse</html>".to_vec(), "archive zip"),
        ] {
            let e = essai(cas, z).unwrap_err();
            assert!(e.contains(attendu), "{e}");
        }
    }

    #[test]
    fn mode_d_emploi_remplace() {
        let d = std::env::temp_dir().join(format!("reemaker_guide_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let exe = d.join("REEMaker.exe");
        let guide = d.join(GUIDE);
        let essai = |z: Vec<u8>| {
            std::fs::write(&exe, b"ancien").unwrap();
            let r = release("0-rust-7.7.0", false, ZIP, &format!("{}/exe", serveur(z.clone())), &z);
            let m = choisir(&serde_json::to_vec(&[r]).unwrap(), "7.6.0", false).unwrap().unwrap();
            installer(&m, &exe, &mut |_| true).unwrap().guide_bloque
        };
        let z = |g: &[u8]| crate::zip::tests::archive(&[("REEMaker.exe", b"MZ"), (GUIDE, g)]);
        // Absent, il est créé ; présent, il est écrasé ; manquant dans le zip, l'actuel reste.
        assert!(!essai(z(b"%PDF un")));
        assert_eq!(std::fs::read(&guide).unwrap(), b"%PDF un");
        assert!(!essai(z(b"%PDF deux")));
        assert_eq!(std::fs::read(&guide).unwrap(), b"%PDF deux");
        assert!(!essai(crate::zip::tests::archive(&[("REEMaker.exe", b"MZ")])));
        assert_eq!(std::fs::read(&guide).unwrap(), b"%PDF deux");
        assert_eq!(std::fs::read_dir(&d).unwrap().filter(|e| e.as_ref().unwrap().path().extension().is_some_and(|x| x == "pdf")).count(), 1);
        // Impossible à remplacer : l'exe est quand même à jour, et c'est signalé sans rien laisser traîner.
        std::fs::remove_file(&guide).unwrap();
        std::fs::create_dir(&guide).unwrap();
        assert!(essai(z(b"%PDF trois")));
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ");
        assert!(!d.join("REEMaker - Mode d'emploi.maj-nouveau").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Interroge le vrai dépôt : `cargo test depot_reel -- --ignored`.
    #[test]
    #[ignore]
    fn depot_reel() {
        let o = reseau::lire(RELEASES, 8 << 20, &mut |_| true).unwrap();
        let m = choisir(&o, "7.0.0", true).unwrap().unwrap();
        println!("{} {}", m.version, m.programme.url);
        let o = telecharger(&m.programme, &mut |_| true).unwrap();
        let exe = if m.zip { extraire(&o, EXE).unwrap() } else { o };
        assert!(exe.starts_with(b"MZ"));
    }
}
