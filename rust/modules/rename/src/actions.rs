//! Les règles de renommage et leur effet sur un texte.

/// Partie du nom sur laquelle porte une règle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Target {
    /// Le nom sans l'extension, qui est ainsi protégée.
    #[default]
    Name,
    Extension,
    Both,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub enabled: bool,
    pub target: Target,
    pub action: Action,
}

impl Step {
    pub fn new(action: Action) -> Self {
        Self { enabled: true, target: Target::Name, action }
    }
}

/// Numérotation, dans l'ordre de la liste.
#[derive(Clone, Debug, PartialEq)]
pub struct Counter {
    pub start: i64,
    pub step: i64,
    /// Nombre minimal de chiffres, complété par des zéros.
    pub digits: u8,
    /// Repart du début dans chaque dossier.
    pub per_folder: bool,
}

impl Default for Counter {
    fn default() -> Self {
        Self { start: 1, step: 1, digits: 3, per_folder: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaseMode {
    Lower,
    Upper,
    /// Majuscule à la première lettre du nom.
    Sentence,
    /// Majuscule à chaque mot.
    Words,
}

impl CaseMode {
    pub const ALL: [CaseMode; 4] = [Self::Lower, Self::Upper, Self::Sentence, Self::Words];

    pub fn label(self) -> &'static str {
        match self {
            Self::Lower => "tout en minuscules",
            Self::Upper => "TOUT EN MAJUSCULES",
            Self::Sentence => "Première lettre en majuscule",
            Self::Words => "Majuscule À Chaque Mot",
        }
    }
}

/// Positions et longueurs en caractères, à partir de 0.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Replace { find: String, with: String, all: bool, case_sensitive: bool },
    /// Insère un modèle ; `from_end` compte la position depuis la fin.
    Insert { template: String, at: usize, from_end: bool, counter: Counter },
    /// Avec `from_end`, supprime `count` caractères en laissant les `from` derniers.
    Delete { from: usize, count: usize, from_end: bool },
    /// `to` se compte une fois les caractères retirés.
    Move { from: usize, count: usize, to: usize },
    /// `keep_rest` laisse les autres lettres telles quelles (sigles).
    Case { mode: CaseMode, keep_rest: bool },
    /// Reconstruit tout le nom.
    Format { template: String, counter: Counter },
    Cleanup {
        /// Espaces en double, au début et à la fin.
        spaces: bool,
        /// Tirets bas changés en espaces.
        underscores: bool,
        /// Lettres accentuées changées en lettres simples.
        accents: bool,
        /// Caractères interdits par Windows remplacés ou retirés.
        forbidden: bool,
    },
    /// Un nouveau nom par ligne, dans l'ordre de la liste. Une ligne vide
    /// laisse le fichier tel quel.
    List { text: String },
    /// Remplace l'extension, ou l'ajoute après l'actuelle. Vide : la retire.
    Extension { extension: String, append: bool },
    #[cfg(feature = "regex")]
    Regex { pattern: String, with: String, case_sensitive: bool },
}

impl Action {
    /// Une règle de chaque sorte, sans effet ou avec un réglage courant.
    pub fn defaults() -> Vec<Action> {
        vec![
            Self::Replace { find: String::new(), with: String::new(), all: true, case_sensitive: false },
            Self::Insert { template: String::new(), at: 0, from_end: false, counter: Counter::default() },
            Self::Delete { from: 0, count: 0, from_end: false },
            Self::Move { from: 0, count: 0, to: 0 },
            Self::Case { mode: CaseMode::Lower, keep_rest: false },
            Self::Format { template: "{nom} - {num}".into(), counter: Counter::default() },
            Self::Cleanup { spaces: true, underscores: false, accents: false, forbidden: true },
            Self::List { text: String::new() },
            Self::Extension { extension: String::new(), append: true },
            #[cfg(feature = "regex")]
            Self::Regex { pattern: String::new(), with: String::new(), case_sensitive: true },
        ]
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Replace { .. } => "Remplacer un texte",
            Self::Insert { .. } => "Insérer un texte",
            Self::Delete { .. } => "Supprimer des caractères",
            Self::Move { .. } => "Déplacer des caractères",
            Self::Case { .. } => "Majuscules et minuscules",
            Self::Format { .. } => "Numéroter ou reconstruire le nom",
            Self::Cleanup { .. } => "Nettoyer",
            Self::List { .. } => "Prendre les noms dans une liste",
            Self::Extension { .. } => "Changer l'extension",
            #[cfg(feature = "regex")]
            Self::Regex { .. } => "Expression régulière",
        }
    }
}

pub fn replace(text: &str, find: &str, with: &str, all: bool, case_sensitive: bool) -> String {
    if find.is_empty() {
        return text.to_string();
    }
    if case_sensitive {
        return text.replacen(find, with, if all { usize::MAX } else { 1 });
    }
    let same = |a: char, b: char| a == b || a.to_lowercase().eq(b.to_lowercase());
    let (chars, find): (Vec<char>, Vec<char>) = (text.chars().collect(), find.chars().collect());
    let mut out = String::with_capacity(text.len());
    let (mut i, mut done) = (0, false);
    while i < chars.len() {
        let hit = !done
            && chars.len() - i >= find.len()
            && chars[i..i + find.len()].iter().zip(&find).all(|(a, b)| same(*a, *b));
        if hit {
            out.push_str(with);
            i += find.len();
            done = !all;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

pub fn insert(text: &str, inserted: &str, at: usize, from_end: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let at = if from_end { chars.len().saturating_sub(at) } else { at.min(chars.len()) };
    chars[..at].iter().copied().chain(inserted.chars()).chain(chars[at..].iter().copied()).collect()
}

pub fn delete(text: &str, from: usize, count: usize, from_end: bool) -> String {
    let len = text.chars().count();
    let (start, end) = if from_end {
        let end = len.saturating_sub(from);
        (end.saturating_sub(count), end)
    } else {
        (from, from.saturating_add(count))
    };
    text.chars().enumerate().filter(|(i, _)| *i < start || *i >= end).map(|(_, c)| c).collect()
}

pub fn shift(text: &str, from: usize, count: usize, to: usize) -> String {
    let taken: String = text.chars().skip(from).take(count).collect();
    insert(&delete(text, from, count, false), &taken, to, false)
}

pub fn case(text: &str, mode: CaseMode, keep_rest: bool) -> String {
    match mode {
        CaseMode::Lower => return text.to_lowercase(),
        CaseMode::Upper => return text.to_uppercase(),
        CaseMode::Sentence | CaseMode::Words => {}
    }
    let mut out = String::with_capacity(text.len());
    // Lettres et chiffres vus depuis le début du mot.
    let mut word = 0;
    let mut capital_done = false;
    for c in text.chars() {
        let starts = match mode {
            CaseMode::Words => word == 0,
            _ => !capital_done,
        };
        if c.is_alphabetic() && starts {
            out.extend(c.to_uppercase());
            capital_done = true;
        } else if keep_rest {
            out.push(c);
        } else {
            out.extend(c.to_lowercase());
        }
        if c.is_alphanumeric() || is_combining(c) {
            word += 1;
        } else if !matches!(c, '\'' | '’') || word == 1 {
            // « l'été » donne « L'Été », mais « aujourd'hui » reste un seul mot.
            word = 0;
        }
    }
    out
}

pub fn cleanup(text: &str, spaces: bool, underscores: bool, accents: bool, forbidden: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '/' | '\\' | '|' | ':' | '<' | '>' if forbidden => out.push('-'),
            '"' if forbidden => out.push('\''),
            '?' | '*' if forbidden => {}
            c if forbidden && (c as u32) < 32 => out.push(' '),
            '_' if underscores => out.push(' '),
            c if accents => match plain(c) {
                Some(text) => out.push_str(text),
                None => out.push(c),
            },
            c => out.push(c),
        }
    }
    if spaces {
        out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    out
}

fn is_combining(c: char) -> bool {
    ('\u{300}'..='\u{36F}').contains(&c)
}

fn plain(c: char) -> Option<&'static str> {
    const TABLE: &[(&str, &str)] = &[
        ("àáâãäåāăą", "a"), ("ÀÁÂÃÄÅĀĂĄ", "A"), ("çćĉċč", "c"), ("ÇĆĈĊČ", "C"), ("ďđð", "d"), ("ĎĐÐ", "D"),
        ("èéêëēĕėęě", "e"), ("ÈÉÊËĒĔĖĘĚ", "E"), ("ĝğġģ", "g"), ("ĜĞĠĢ", "G"), ("ĥħ", "h"), ("ĤĦ", "H"),
        ("ìíîïĩīĭįı", "i"), ("ÌÍÎÏĨĪĬĮİ", "I"), ("ĵ", "j"), ("Ĵ", "J"), ("ķ", "k"), ("Ķ", "K"),
        ("ĺļľŀł", "l"), ("ĹĻĽĿŁ", "L"), ("ñńņň", "n"), ("ÑŃŅŇ", "N"), ("òóôõöøōŏő", "o"), ("ÒÓÔÕÖØŌŎŐ", "O"),
        ("ŕŗř", "r"), ("ŔŖŘ", "R"), ("śŝşšș", "s"), ("ŚŜŞŠȘ", "S"), ("ţťŧț", "t"), ("ŢŤŦȚ", "T"),
        ("ùúûüũūŭůűų", "u"), ("ÙÚÛÜŨŪŬŮŰŲ", "U"), ("ŵ", "w"), ("Ŵ", "W"), ("ýÿŷ", "y"), ("ÝŸŶ", "Y"),
        ("źżž", "z"), ("ŹŻŽ", "Z"), ("æ", "ae"), ("Æ", "AE"), ("œ", "oe"), ("Œ", "OE"), ("ß", "ss"), ("ẞ", "SS"),
        ("þ", "th"), ("Þ", "Th"),
    ];
    if c.is_ascii() {
        return None;
    }
    if is_combining(c) {
        return Some("");
    }
    TABLE.iter().find(|(from, _)| from.contains(c)).map(|(_, to)| *to)
}

/// `$1x` désigne le groupe 1 suivi de « x », et non un groupe nommé « 1x ».
#[cfg(feature = "regex")]
pub fn regex_replacement(with: &str) -> String {
    let mut out = String::new();
    let mut chars = with.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c != '$' {
            continue;
        }
        if chars.peek() == Some(&'$') {
            out.push(chars.next().unwrap());
        } else if chars.peek().is_some_and(char::is_ascii_digit) {
            out.push('{');
            while let Some(d) = chars.next_if(char::is_ascii_digit) {
                out.push(d);
            }
            out.push('}');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces() {
        assert_eq!(replace("Été été", "ÉTÉ", "x", true, false), "x x");
        assert_eq!(replace("Été été", "été", "x", false, false), "x été");
        assert_eq!(replace("Été été", "été", "x", true, true), "Été x");
        assert_eq!(replace("aaa", "aa", "", true, false), "a");
        assert_eq!(replace("a", "", "x", true, false), "a");
    }

    #[test]
    fn moves_characters() {
        assert_eq!(insert("été", "-", 1, false), "é-té");
        assert_eq!(insert("été", "-", 0, true), "été-");
        assert_eq!(insert("été", "-", 99, true), "-été");
        assert_eq!(delete("abcdef", 1, 2, false), "adef");
        assert_eq!(delete("abcdef", 1, 2, true), "abcf");
        assert_eq!(delete("abc", 1, usize::MAX, false), "a");
        assert_eq!(shift("abcdef", 2, 1, 4), "abdecf");
    }

    #[test]
    fn changes_case() {
        assert_eq!(case("l'ÉTÉ d’aujourd'hui_BIS", CaseMode::Words, false), "L'Été D’Aujourd'hui_Bis");
        assert_eq!(case("01 rapport SNCF", CaseMode::Sentence, true), "01 Rapport SNCF");
        assert_eq!(case("01 rapport SNCF", CaseMode::Sentence, false), "01 Rapport sncf");
    }

    #[test]
    fn cleans() {
        assert_eq!(cleanup("  a_b   c: d?\u{a0}", true, true, false, true), "a b c- d");
        assert_eq!(cleanup("Œuvre éte\u{301} Ça", false, false, true, false), "OEuvre ete Ca");
    }

    #[cfg(feature = "regex")]
    #[test]
    fn regex_groups() {
        assert_eq!(regex_replacement("$2_$1x $$1 ${n}"), "${2}_${1}x $$1 ${n}");
    }
}
