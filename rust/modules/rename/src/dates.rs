//! Dates en heure locale et leur mise en forme.

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LocalDateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

const MONTHS: [&str; 12] = [
    "janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre",
    "décembre",
];

impl LocalDateTime {
    /// Remplace `AAAA AA MMMM MM JJ hh mm ss` ; le reste est recopié.
    pub fn format(&self, mask: &str) -> String {
        let mut out = String::new();
        let mut rest = mask;
        while let Some(first) = rest.chars().next() {
            let tokens: [(&str, String); 8] = [
                ("AAAA", format!("{:04}", self.year)),
                ("AA", format!("{:02}", self.year % 100)),
                ("MMMM", MONTHS[(self.month as usize).clamp(1, 12) - 1].to_string()),
                ("MM", format!("{:02}", self.month)),
                ("JJ", format!("{:02}", self.day)),
                ("hh", format!("{:02}", self.hour)),
                ("mm", format!("{:02}", self.minute)),
                ("ss", format!("{:02}", self.second)),
            ];
            match tokens.iter().find(|(token, _)| rest.starts_with(token)) {
                Some((token, value)) => {
                    out.push_str(value);
                    rest = &rest[token.len()..];
                }
                None => {
                    out.push(first);
                    rest = &rest[first.len_utf8()..];
                }
            }
        }
        out
    }

    /// Date de prise de vue de données EXIF, qui commencent par leur en-tête TIFF.
    pub fn from_exif(data: &[u8]) -> Option<Self> {
        crate::exif::from_tiff(data)
    }

    /// Texte `AAAA:MM:JJ hh:mm:ss`, comme dans les données EXIF.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split([':', ' ']).map(|p| p.trim().parse::<u16>().ok());
        let mut next = || parts.next().flatten();
        let (year, month, day) = (next()?, next()?, next()?);
        let (hour, minute, second) = (next()?, next()?, next()?);
        let valid = year > 0 && (1..=12).contains(&month) && (1..=31).contains(&day);
        (valid && hour < 24 && minute < 60 && second < 61).then_some(Self {
            year,
            month: month as u8,
            day: day as u8,
            hour: hour as u8,
            minute: minute as u8,
            second: second as u8,
        })
    }

    pub(crate) fn exif_text(&self) -> String {
        self.format("AAAA:MM:JJ hh:mm:ss")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        let d = LocalDateTime::parse("2026:12:05 09:07:03").unwrap();
        assert_eq!(d.format("AAAA-MM-JJ"), "2026-12-05");
        assert_eq!(d.format("JJ MMMM AA hhhmm ss"), "05 décembre 26 09h07 03");
        assert_eq!(LocalDateTime::parse(&d.exif_text()), Some(d));
        assert_eq!(LocalDateTime::parse("0000:00:00 00:00:00"), None);
        assert_eq!(LocalDateTime::parse("    :  :     :  :  "), None);
    }
}
