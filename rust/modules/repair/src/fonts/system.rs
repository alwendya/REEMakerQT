//! Polices installées sur l'ordinateur, utilisées pour remplacer une police irrécupérable.
use super::program::{Outline, Program};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub struct Face {
    path: PathBuf,
    index: u32,
    pub family: String,
    key: String,
    weight: u16,
    pub italic: bool,
}

#[derive(Default)]
pub struct System {
    faces: Option<Vec<Face>>,
    loaded: HashMap<usize, Option<Program>>,
}

impl Face {
    pub fn bold(&self) -> bool {
        self.weight >= 600
    }
}

pub struct Style {
    pub family: String,
    pub bold: bool,
    pub italic: bool,
    pub serif: bool,
    pub mono: bool,
}

const SANS: &[&str] = &["arial", "liberationsans", "arimo", "helvetica", "nimbussans", "dejavusans"];
const SERIF: &[&str] = &["timesnewroman", "liberationserif", "tinos", "nimbusroman", "dejavuserif"];
const MONO: &[&str] = &["couriernew", "liberationmono", "cousine", "nimbusmono", "dejavusansmono"];
/// Couverture large, pour les signes que la police choisie n'a pas.
const WIDE: &[&str] = &["segoeui", "segoeuisymbol", "arialunicode", "dejavusans", "yugothic", "msgothic", "microsoftyahei", "simsun", "malgungothic", "notosanscjk"];

/// « ABCDEF+TimesNewRomanPS-BoldMT » → « timesnewroman ».
pub fn key(name: &str) -> String {
    let n = strip_tag(name);
    let n = n.split([',', '-']).next().unwrap_or(n);
    let mut k: String = n.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect();
    for s in ["mt", "ps", "regular", "italic", "oblique", "bold", "ps", "mt"] {
        if k.len() > s.len() + 2 {
            k = k.strip_suffix(s).unwrap_or(&k).to_string();
        }
    }
    k
}

pub fn strip_tag(n: &str) -> &str {
    let b = n.as_bytes();
    if b.len() > 7 && b[6] == b'+' && b[..6].iter().all(|c| c.is_ascii_uppercase()) { &n[7..] } else { n }
}

impl Style {
    pub fn new(name: &str, flags: i64, weight: i64) -> Style {
        let l = strip_tag(name).to_lowercase();
        let has = |w: &[&str]| w.iter().any(|w| l.contains(w));
        let family = key(name);
        Style {
            bold: weight >= 600 || flags & 1 << 18 != 0 || has(&["bold", "black", "heavy", "demi", "gras"]),
            italic: flags & 64 != 0 || has(&["italic", "oblique", "italique"]),
            serif: flags & 2 != 0 || has(&["times", "serif", "roman", "garamond", "georgia", "cambria", "palatino", "bookman", "century", "minion"]) && !has(&["sans"]),
            mono: flags & 1 != 0 || has(&["courier", "mono", "consolas", "typewriter"]),
            family,
        }
    }

    fn families(&self) -> Vec<&str> {
        let mut f = vec![&self.family[..]];
        match &self.family[..] {
            "calibri" => f.push("carlito"),
            "cambria" => f.push("caladea"),
            _ => {}
        }
        f.extend(if self.mono { MONO } else if self.serif { SERIF } else { SANS });
        f.extend(WIDE);
        f
    }
}

fn folders() -> Vec<PathBuf> {
    let var = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let mut v: Vec<PathBuf> = var("PDF_REPAIR_FONTS").into_iter().collect();
    if cfg!(windows) {
        v.push(var("WINDIR").unwrap_or_else(|| r"C:\Windows".into()).join("Fonts"));
        v.extend(var("LOCALAPPDATA").map(|p| p.join(r"Microsoft\Windows\Fonts")));
    } else {
        v.extend(["/usr/share/fonts", "/usr/local/share/fonts", "/Library/Fonts", "/System/Library/Fonts"].map(PathBuf::from));
        v.extend(var("HOME").map(|p| p.join(".local/share/fonts")));
    }
    v
}

fn list(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
        if matches!(&ext[..], "ttf" | "otf" | "ttc") {
            out.push(p);
        } else if depth < 5 && p.is_dir() {
            list(&p, depth + 1, out);
        }
    }
}

fn be16(d: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(i..i + 2)?.try_into().ok()?))
}
fn be32(d: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(i..i + 4)?.try_into().ok()?))
}

/// Ne lit que les en-têtes : un dossier de polices pèse souvent des centaines de Mo.
fn read_faces(path: &Path, out: &mut Vec<Face>) -> Option<()> {
    let mut f = File::open(path).ok()?;
    let mut at = |o: u64, n: usize| {
        let mut b = vec![];
        f.seek(SeekFrom::Start(o)).ok()?;
        f.by_ref().take(n as u64).read_to_end(&mut b).ok()?;
        Some(b)
    };
    let top = at(0, 12)?;
    let starts: Vec<u32> = if top.starts_with(b"ttcf") {
        let t = at(12, 4 * be32(&top, 8)?.min(64) as usize)?;
        (0..t.len() / 4).filter_map(|i| be32(&t, i * 4)).collect()
    } else {
        vec![0]
    };
    for (index, s) in starts.into_iter().enumerate() {
        let n = be16(&at(s as u64, 12)?, 4)?.min(100) as usize;
        let dir = at(s as u64 + 12, 16 * n)?;
        let mut table = |tag: &[u8]| {
            let r = dir.chunks_exact(16).find(|r| &r[..4] == tag)?;
            at(be32(r, 8)? as u64, be32(r, 12)?.min(1 << 20) as usize)
        };
        let (Some(name), Some(os2)) = (table(b"name"), table(b"OS/2")) else { continue };
        // fsType : incorporation interdite, sous-ensemble interdit ou images seulement.
        let fs = be16(&os2, 8)?;
        if fs & 0xf == 2 || fs & 0x300 != 0 {
            continue;
        }
        let strings = be16(&name, 4)? as usize;
        let read = |id: u16| {
            (0..be16(&name, 2)? as usize).map(|i| 6 + 12 * i).find_map(|r| {
                let (p, lang, i) = (be16(&name, r)?, be16(&name, r + 4)?, be16(&name, r + 6)?);
                if p != 3 || i != id || lang & 0x3ff != 9 {
                    return None;
                }
                let (l, o) = (be16(&name, r + 8)? as usize, be16(&name, r + 10)? as usize);
                let u: Vec<u16> = name.get(strings + o..strings + o + l)?.chunks_exact(2).map(|c| (c[0] as u16) << 8 | c[1] as u16).collect();
                String::from_utf16(&u).ok()
            })
        };
        // Largeur « étroite » ou « large » : la famille doit le dire dans son nom.
        let Some(family) = read(1).or_else(|| read(16)) else { continue };
        let sel = be16(&os2, 62)?;
        let weight = be16(&os2, 4)?.max(if sel & 32 != 0 { 700 } else { 0 });
        out.push(Face { path: path.into(), index: index as u32, key: key(&family), family, weight, italic: sel & 1 != 0 });
    }
    Some(())
}

impl System {
    pub fn face(&self, i: usize) -> &Face {
        &self.faces.as_ref().expect("liste chargée")[i]
    }

    /// Polices candidates, de la plus proche à la plus générale.
    pub fn candidates(&mut self, s: &Style) -> Vec<usize> {
        let faces = self.faces.get_or_insert_with(|| {
            let (mut files, mut out) = (vec![], vec![]);
            folders().iter().for_each(|d| list(d, 0, &mut files));
            files.iter().for_each(|f| {
                read_faces(f, &mut out);
            });
            out
        });
        let want = if s.bold { 700 } else { 400 };
        let mut v = vec![];
        for f in s.families() {
            let best = (0..faces.len()).filter(|&i| faces[i].key == f).min_by_key(|&i| {
                (faces[i].italic != s.italic, (faces[i].weight as i32 - want).abs())
            });
            v.extend(best.filter(|b| !v.contains(b)));
        }
        v
    }

    pub fn program(&mut self, i: usize) -> Option<&Program> {
        let f = &self.faces.as_ref()?[i];
        self.loaded.entry(i).or_insert_with(|| Program::new(std::fs::read(&f.path).ok()?, f.index)).as_ref()
    }

    /// Dessin d'un texte court (une lettre, une ligature), à l'échelle `upem`.
    pub fn draw(&mut self, candidates: &[usize], text: &str, upem: f32) -> Option<(usize, Outline)> {
        candidates.iter().find_map(|&i| {
            let p = self.program(i)?;
            let ligature = match text {
                "ff" => Some('\u{fb00}'), "fi" => Some('\u{fb01}'), "fl" => Some('\u{fb02}'),
                "ffi" => Some('\u{fb03}'), "ffl" => Some('\u{fb04}'), _ => None,
            };
            let whole = ligature.and_then(|c| p.by_char(c)).map(|g| vec![g]);
            let gids = match whole {
                Some(g) => g,
                None => text.chars().map(|c| glyph_for(p, c)).collect::<Option<Vec<_>>>()?,
            };
            let mut out = Outline::default();
            for g in gids {
                let o = p.outline(g)?;
                for c in o.contours {
                    out.contours.push(c.into_iter().map(|(x, y, on)| (x + out.advance, y, on)).collect());
                }
                out.advance += o.advance;
            }
            let k = upem / p.upem();
            Some((i, out.scaled(k, k)))
        })
    }
}

fn glyph_for(p: &Program, c: char) -> Option<u32> {
    p.by_char(c).or_else(|| {
        let twin = match c {
            '\u{a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\t' | '\n' | '\r' => ' ',
            '\u{ad}' | '\u{2010}' | '\u{2011}' => '-',
            '\u{2212}' => '\u{2013}',
            '\u{3bc}' => 'µ',
            '\u{2126}' => 'Ω',
            '\u{394}' => '\u{2206}',
            _ => return None,
        };
        p.by_char(twin)
    })
}
