//! Lecture des répertoires TIFF, la structure commune aux fichiers TIFF et aux données EXIF.

/// Un champ : numéro, type, nombre de valeurs, et position de la valeur ou de son adresse.
#[derive(Clone, Copy)]
pub(crate) struct Entry {
    pub tag: u16,
    kind: u16,
    count: u64,
    at: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct Tiff {
    little: bool,
    /// BigTIFF : adresses de 64 bits.
    big: bool,
}

impl Tiff {
    pub fn parse(data: &[u8]) -> Option<Self> {
        let little = match data.get(..2)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        let mut tiff = Self { little, big: false };
        tiff.big = match tiff.uint(data, 2, 2)? {
            42 => false,
            43 => true,
            _ => return None,
        };
        Some(tiff)
    }

    fn uint(self, data: &[u8], at: usize, len: usize) -> Option<u64> {
        let bytes = data.get(at..at.checked_add(len)?)?;
        let join = |acc: u64, b: &u8| acc << 8 | u64::from(*b);
        Some(if self.little {
            bytes.iter().rev().fold(0, join)
        } else {
            bytes.iter().fold(0, join)
        })
    }

    fn put(self, data: &mut [u8], at: usize, len: usize, value: u64) {
        let Some(bytes) = data.get_mut(at..at + len) else {
            return;
        };
        for (i, b) in bytes.iter_mut().enumerate() {
            let rank = if self.little { i } else { len - 1 - i };
            *b = (value >> (8 * rank)) as u8;
        }
    }

    fn pointer(self) -> (usize, usize) {
        if self.big { (8, 8) } else { (4, 4) }
    }

    /// Adresse du premier répertoire.
    pub fn first(self, data: &[u8]) -> Option<usize> {
        let (at, len) = self.pointer();
        usize::try_from(self.uint(data, at, len)?).ok()
    }

    /// Fait du répertoire `ifd` le premier du fichier.
    pub fn set_first(self, data: &mut [u8], ifd: usize) {
        let (at, len) = self.pointer();
        self.put(data, at, len, ifd as u64);
    }

    /// Champs d'un répertoire, et position de l'adresse du suivant.
    fn directory(self, data: &[u8], ifd: usize) -> Option<(Vec<Entry>, usize)> {
        let (head, size, field) = if self.big { (8, 20, 8) } else { (2, 12, 4) };
        let count = usize::try_from(self.uint(data, ifd, head)?).ok()?;
        let start = ifd + head;
        let end = start.checked_add(count.checked_mul(size)?)?;
        if end > data.len() {
            return None;
        }
        let entries = (0..count)
            .map(|i| {
                let at = start + i * size;
                Some(Entry {
                    tag: self.uint(data, at, 2)? as u16,
                    kind: self.uint(data, at + 2, 2)? as u16,
                    count: self.uint(data, at + 4, field)?,
                    at: at + 4 + field,
                })
            })
            .collect::<Option<_>>()?;
        Some((entries, end))
    }

    /// Adresses de tous les répertoires chaînés.
    pub fn chain(self, data: &[u8]) -> Vec<usize> {
        let mut found = Vec::new();
        let mut next = self.first(data);
        while let Some(ifd) = next.filter(|&i| i != 0 && !found.contains(&i)) {
            let Some((_, end)) = self.directory(data, ifd) else {
                break;
            };
            found.push(ifd);
            next = self
                .uint(data, end, self.pointer().1)
                .and_then(|v| usize::try_from(v).ok());
        }
        found
    }

    pub fn find(self, data: &[u8], ifd: usize, tag: u16) -> Option<Entry> {
        let (entries, _) = self.directory(data, ifd)?;
        entries.into_iter().find(|e| e.tag == tag)
    }

    /// Valeur entière unique (SHORT, LONG ou adresse de répertoire).
    pub fn integer(self, data: &[u8], ifd: usize, tag: u16) -> Option<u64> {
        let entry = self.find(data, ifd, tag)?;
        self.uint(data, entry.at, entry.width()?)
    }

    fn rational(self, data: &[u8], ifd: usize, tag: u16) -> Option<f64> {
        let entry = self.find(data, ifd, tag).filter(|e| e.kind == 5)?;
        let at = if self.big {
            entry.at
        } else {
            usize::try_from(self.uint(data, entry.at, 4)?).ok()?
        };
        let (n, d) = (self.uint(data, at, 4)?, self.uint(data, at + 4, 4)?);
        (d != 0).then(|| n as f64 / d as f64)
    }

    /// Suite de `count` valeurs de 16 bits, rangées hors du champ.
    pub fn shorts(self, data: &[u8], ifd: usize, tag: u16, count: usize) -> Option<Vec<u16>> {
        let entry = self
            .find(data, ifd, tag)
            .filter(|e| e.kind == 3 && e.count == count as u64)?;
        let at = usize::try_from(self.uint(data, entry.at, self.pointer().1)?).ok()?;
        (0..count)
            .map(|i| Some(self.uint(data, at.checked_add(2 * i)?, 2)? as u16))
            .collect()
    }

    /// Résolution en points par pouce.
    pub fn dpi(self, data: &[u8], ifd: usize) -> Option<f64> {
        let value = self.rational(data, ifd, 282)?;
        match self.integer(data, ifd, 296).unwrap_or(2) {
            2 => Some(value),
            3 => Some(value * 2.54),
            _ => None,
        }
    }

    pub fn set_integer(self, data: &mut [u8], ifd: usize, tag: u16, value: u64) {
        if let Some(entry) = self.find(data, ifd, tag)
            && let Some(width) = entry.width()
        {
            self.put(data, entry.at, width, value);
        }
    }
}

impl Entry {
    fn width(self) -> Option<usize> {
        match (self.kind, self.count) {
            (3, 1) => Some(2),
            (4 | 13, 1) => Some(4),
            (16 | 18, 1) => Some(8),
            _ => None,
        }
    }
}

/// Vrai si un répertoire du fichier donne une latitude et une longitude. Beaucoup d'appareils
/// écrivent un répertoire GPS sans position.
pub(crate) fn has_position(data: &[u8]) -> bool {
    const GPS_IFD: u16 = 0x8825;
    const LATITUDE: u16 = 2;
    const LONGITUDE: u16 = 4;
    let Some(tiff) = Tiff::parse(data) else {
        return false;
    };
    tiff.chain(data).into_iter().any(|ifd| {
        let gps = tiff.integer(data, ifd, GPS_IFD);
        gps.and_then(|v| usize::try_from(v).ok()).is_some_and(|gps| {
            [LATITUDE, LONGITUDE]
                .iter()
                .all(|&tag| tiff.find(data, gps, tag).is_some())
        })
    })
}

/// Accorde des données EXIF à l'image produite : pixels déjà redressés, nouvelles dimensions,
/// et plus de vignette, car l'ancienne ne correspond plus.
pub(crate) fn update_exif(exif: &mut Vec<u8>, (width, height): (u32, u32)) {
    const ORIENTATION: u16 = 274;
    const EXIF_IFD: u16 = 0x8769;
    const THUMBNAIL: u16 = 0x201;
    const THUMBNAIL_LENGTH: u16 = 0x202;
    let Some(tiff) = Tiff::parse(exif) else {
        return;
    };
    let Some(first) = tiff.first(exif) else {
        return;
    };
    let offset = |exif: &[u8], ifd, tag| {
        let value = tiff.integer(exif, ifd, tag)?;
        usize::try_from(value).ok()
    };
    tiff.set_integer(exif, first, ORIENTATION, 1);
    if let Some(ifd) = offset(exif, first, EXIF_IFD) {
        tiff.set_integer(exif, ifd, 0xA002, width.into());
        tiff.set_integer(exif, ifd, 0xA003, height.into());
    }
    let second = tiff.chain(exif).get(1).copied();
    if let Some((_, end)) = tiff.directory(exif, first) {
        tiff.put(exif, end, tiff.pointer().1, 0);
    }
    // La vignette est en général à la fin : autant ne pas garder ses octets.
    if let Some(ifd) = second
        && let Some(start) = offset(exif, ifd, THUMBNAIL)
        && let Some(length) = offset(exif, ifd, THUMBNAIL_LENGTH)
        && start > 8
        && start.checked_add(length) == Some(exif.len())
    {
        exif.truncate(start);
    }
}
