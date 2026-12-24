//! Lecture d'une archive zip courante : fichiers stockés ou compressés par
//! « deflate », sans chiffrement ni zip64. De quoi lire une version publiée.

use anyhow::{bail, ensure, Context, Result};
use std::io::Read;

pub struct Entree<'a> {
    pub nom: String,
    methode: u16,
    chiffre: bool,
    crc: u32,
    taille: usize,
    donnees: &'a [u8],
}

fn nombre(o: &[u8], ou: usize, n: usize) -> Result<usize> {
    let b = ou.checked_add(n).and_then(|fin| o.get(ou..fin)).context("archive zip tronquée")?;
    Ok(b.iter().rev().fold(0, |v, b| v << 8 | *b as usize))
}

fn morceau(o: &[u8], ou: usize, n: usize) -> Result<&[u8]> {
    ou.checked_add(n).and_then(|fin| o.get(ou..fin)).context("archive zip tronquée")
}

/// Liste les fichiers d'après le répertoire central, à la fin de l'archive.
pub fn lister(o: &[u8]) -> Result<Vec<Entree<'_>>> {
    let debut = o.len().saturating_sub(22 + 0xFFFF);
    let fin = debut + o[debut..].windows(4).rposition(|f| f == b"PK\x05\x06").context("ce fichier n'est pas une archive zip")?;
    let mut p = nombre(o, fin + 16, 4)?;
    let mut v = Vec::new();
    for _ in 0..nombre(o, fin + 10, 2)? {
        ensure!(morceau(o, p, 4)? == b"PK\x01\x02", "archive zip abîmée");
        let (n, extra, note) = (nombre(o, p + 28, 2)?, nombre(o, p + 30, 2)?, nombre(o, p + 32, 2)?);
        let local = nombre(o, p + 42, 4)?;
        ensure!(morceau(o, local, 4)? == b"PK\x03\x04", "archive zip abîmée");
        // L'en-tête local a son propre champ « extra », souvent d'une autre longueur.
        let ou = local + 30 + nombre(o, local + 26, 2)? + nombre(o, local + 28, 2)?;
        v.push(Entree {
            nom: String::from_utf8_lossy(morceau(o, p + 46, n)?).replace('\\', "/"),
            methode: nombre(o, p + 10, 2)? as u16,
            chiffre: nombre(o, p + 8, 2)? & 1 != 0,
            crc: nombre(o, p + 16, 4)? as u32,
            taille: nombre(o, p + 24, 4)?,
            donnees: morceau(o, ou, nombre(o, p + 20, 4)?)?,
        });
        p += 46 + n + extra + note;
    }
    Ok(v)
}

impl Entree<'_> {
    pub fn lire(&self, max: usize) -> Result<Vec<u8>> {
        ensure!(!self.chiffre, "{} est protégé par un mot de passe", self.nom);
        ensure!(self.taille <= max, "{} est trop gros", self.nom);
        let mut r = Vec::with_capacity(self.taille);
        match self.methode {
            0 => r.extend_from_slice(self.donnees),
            8 => {
                // Un octet de plus que prévu suffit à voir que la taille annoncée est fausse.
                flate2::read::DeflateDecoder::new(self.donnees).take(self.taille as u64 + 1).read_to_end(&mut r).with_context(|| format!("décompression de {}", self.nom))?;
            }
            m => bail!("{} utilise une compression non prise en charge ({m})", self.nom),
        }
        let mut crc = flate2::Crc::new();
        crc.update(&r);
        ensure!(r.len() == self.taille && crc.sum() == self.crc, "{} est abîmé dans l'archive", self.nom);
        Ok(r)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Write;

    /// Archive d'essai ; un nom terminé par `!` est stocké sans compression.
    pub fn archive(fichiers: &[(&str, &[u8])]) -> Vec<u8> {
        let (mut o, mut central) = (Vec::new(), Vec::new());
        for (nom, contenu) in fichiers {
            let (nom, methode) = nom.strip_suffix('!').map_or((*nom, 8u16), |n| (n, 0));
            let mut c = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
            c.write_all(contenu).unwrap();
            let d = if methode == 0 { contenu.to_vec() } else { c.finish().unwrap() };
            let mut crc = flate2::Crc::new();
            crc.update(contenu);
            let mut e = Vec::new();
            for n in [20, 0, methode, 0, 0] {
                e.extend(n.to_le_bytes());
            }
            for n in [crc.sum(), d.len() as u32, contenu.len() as u32] {
                e.extend(n.to_le_bytes());
            }
            e.extend((nom.len() as u16).to_le_bytes());
            let local = o.len() as u32;
            // Le champ « extra » local n'est pas repris dans le répertoire central.
            o.extend([b"PK\x03\x04", &e[..], &[4, 0], nom.as_bytes(), b"xxxx", &d].concat());
            central.extend([b"PK\x01\x02\x14\x00", &e[..], &[0; 12], &local.to_le_bytes(), nom.as_bytes()].concat());
        }
        let (n, ou) = (fichiers.len() as u16, o.len() as u32);
        o.extend(&central);
        o.extend([b"PK\x05\x06\0\0\0\0", &n.to_le_bytes()[..], &n.to_le_bytes(), &(central.len() as u32).to_le_bytes(), &ou.to_le_bytes(), &[0, 0]].concat());
        o
    }

    #[test]
    fn lecture() {
        let long: Vec<u8> = (0..100_000u32).map(|i| (i % 7) as u8).collect();
        let z = archive(&[("a.txt", &long), ("d/b.txt!", b"bonjour")]);
        let l = lister(&z).unwrap();
        assert_eq!(l.iter().map(|e| e.nom.as_str()).collect::<Vec<_>>(), ["a.txt", "d/b.txt"]);
        assert_eq!(l[0].lire(1 << 20).unwrap(), long);
        assert_eq!(l[1].lire(1 << 20).unwrap(), b"bonjour");
        assert!(l[0].lire(1000).is_err());
        // Aucune troncature ni altération ne fait paniquer.
        for n in 0..z.len() {
            assert!(n + 2 >= z.len() || lister(&z[..n]).is_err());
            let mut a = z.clone();
            a[n] ^= 0xFF;
            if let Ok(l) = lister(&a) {
                l.iter().for_each(|e| drop(e.lire(1 << 20)));
            }
        }
    }
}
