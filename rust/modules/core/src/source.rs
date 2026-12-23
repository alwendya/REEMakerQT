use std::path::Path;

use anyhow::{bail, ensure, Context, Result};
use lopdf::xref::XrefEntry;
use lopdf::{Dictionary, Document, LoadOptions, Object, ObjectId};

use crate::image_page::{self, ImageLayout};

/// Le fichier est chiffré et aucun mot de passe valable n'a été fourni.
/// Récupérable par `error.downcast_ref::<PasswordRequired>()`.
#[derive(Debug, Clone, Copy)]
pub struct PasswordRequired {
    /// Un mot de passe a été fourni, mais il est faux.
    pub wrong: bool,
}

impl std::fmt::Display for PasswordRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.wrong {
            "mot de passe incorrect"
        } else {
            "ce PDF est protégé par un mot de passe"
        })
    }
}

impl std::error::Error for PasswordRequired {}

#[derive(Debug, Clone, Default)]
pub struct OpenOptions {
    pub password: Option<String>,
    pub image_layout: ImageLayout,
}

/// Un document d'entrée. Les images sont converties en PDF dès
/// l'ouverture : la suite du programme ne connaît que des pages PDF.
pub struct Source {
    pub name: String,
    pub(crate) doc: Document,
    pub(crate) pages: Vec<ObjectId>,
    /// Remarques à montrer à l'utilisateur (structure réparée, droits…).
    pub warnings: Vec<String>,
}

impl Source {
    pub fn open(path: &Path, options: &OpenOptions) -> Result<Self> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let bytes = std::fs::read(path).with_context(|| format!("lecture de {}", path.display()))?;
        Self::from_bytes(name, bytes, options)
    }

    /// Le type est reconnu au contenu, car les extensions mentent souvent.
    pub fn from_bytes(name: String, bytes: Vec<u8>, options: &OpenOptions) -> Result<Self> {
        let head = &bytes[..bytes.len().min(1024)];
        let is_pdf = head.windows(5).any(|w| w == b"%PDF-");
        ensure!(is_pdf || !image_page::is_heif(&bytes), "{name} : les photos HEIC ne sont pas prises en charge");
        if !is_pdf && image_page::is_image(&bytes) {
            let animated = image_page::is_animated(&bytes);
            let pdf = image_page::image_to_pdf(&bytes, options.image_layout)
                .with_context(|| format!("image {name}"))?;
            let mut source = Self::from_pdf(name, pdf, None)?;
            if animated {
                source.warnings.push("image animée : seule la première image est reprise".to_owned());
            }
            return Ok(source);
        }
        Self::from_pdf(name, bytes, options.password.as_deref())
    }

    fn from_pdf(name: String, bytes: Vec<u8>, password: Option<&str>) -> Result<Self> {
        let mut warnings = Vec::new();
        let mut loaded = load(&name, &bytes, password)?;
        // La lecture ignore sans erreur ce qu'elle ne comprend pas : des pages sortiraient blanches.
        if !loaded.as_mut().is_ok_and(|doc| is_sound(doc)) {
            warnings.push("fichier abîmé : du contenu peut manquer, comparez le résultat avec l'original".to_owned());
        }
        let doc = loaded.with_context(|| {
            format!("{name} n'est ni un PDF lisible ni une image reconnue ; s'il est abîmé, passez-le d'abord par la réparation")
        })?;
        let pages: Vec<ObjectId> = doc.page_iter().collect();
        if pages.is_empty() || pages.iter().any(|&id| doc.get_dictionary(id).is_err()) {
            bail!("{name} : aucune page lisible ; le fichier est peut-être abîmé, essayez la réparation");
        }
        if doc.encryption_state.is_some() {
            warnings.push(
                "document protégé : le résultat ne sera pas chiffré, vérifiez que vous avez le droit de le réutiliser"
                    .to_owned(),
            );
        }
        Ok(Self {
            name,
            doc,
            pages,
            warnings,
        })
    }

    pub fn page_count(&self) -> u32 {
        self.pages.len() as u32
    }

    pub(crate) fn catalog(&self) -> Option<&Dictionary> {
        self.doc.catalog().ok()
    }

    /// Niveau PDF/A que le document déclare dans ses métadonnées, comme « 2b ». La conformité
    /// elle-même n'est pas vérifiée.
    pub(crate) fn pdfa_level(&self) -> Option<String> {
        let Object::Stream(metadata) = self.get(self.catalog()?, b"Metadata")? else { return None };
        // Sans les zéros, l'UTF-16 se lit ici comme de l'ASCII.
        let xmp: Vec<u8> = metadata.get_plain_content().ok()?.into_iter().filter(|&b| b != 0).collect();
        let xmp = String::from_utf8_lossy(&xmp);
        // Écrit en attribut (part="2") ou en élément (<pdfaid:part>2</pdfaid:part>).
        let value = |name: &str| {
            xmp.split(name).skip(1).find_map(|rest| {
                let rest = rest.trim_start().strip_prefix(['=', '>'])?;
                let value = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '"' || c == '\'');
                let end = value.find(|c: char| !c.is_ascii_alphanumeric())?;
                (1..=2).contains(&end).then(|| value[..end].to_lowercase())
            })
        };
        let part = value("pdfaid:part")?;
        Some(part + &value("pdfaid:conformance").unwrap_or_default())
    }

    /// Suit les références indirectes ; `Null` si l'objet manque.
    pub(crate) fn resolve<'a>(&'a self, obj: &'a Object) -> &'a Object {
        self.doc
            .dereference(obj)
            .map(|(_, o)| o)
            .unwrap_or(&Object::Null)
    }

    pub(crate) fn get<'a>(&'a self, dict: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
        dict.get(key)
            .ok()
            .map(|o| self.resolve(o))
            .filter(|o| !o.is_null())
    }

    pub(crate) fn get_dict<'a>(&'a self, dict: &'a Dictionary, key: &[u8]) -> Option<&'a Dictionary> {
        self.get(dict, key).and_then(|o| o.as_dict().ok())
    }

    pub(crate) fn get_array<'a>(&'a self, dict: &'a Dictionary, key: &[u8]) -> Option<&'a Vec<Object>> {
        self.get(dict, key).and_then(|o| o.as_array().ok())
    }
}

/// L'erreur extérieure demande un mot de passe ; l'erreur intérieure dit que le fichier est illisible.
fn load(name: &str, bytes: &[u8], password: Option<&str>) -> Result<lopdf::Result<Document>> {
    let options = LoadOptions { password: password.map(str::to_owned), ..Default::default() };
    let doc = match Document::load_mem_with_options(bytes, options) {
        Ok(doc) => doc,
        Err(lopdf::Error::InvalidPassword) => bail!(PasswordRequired { wrong: true }),
        Err(e) => return Ok(Err(e)),
    };
    if doc.trailer.has(b"Encrypt") && doc.encryption_state.is_none() {
        bail!(PasswordRequired { wrong: false });
    }
    if let Some(state) = doc.encryption_state.as_ref().filter(|s| s.version() >= 4) {
        // Filtre annoncé mais non trouvé par lopdf (référence indirecte) : le contenu resterait indéchiffrable.
        let known = [state.default_stream_filter(), state.default_string_filter()]
            .into_iter()
            .all(|f| f.is_empty() || f == b"Identity" || state.crypt_filters().contains_key(f));
        ensure!(known, "{name} : ce PDF utilise une forme de protection que cette version ne sait pas lire");
    }
    Ok(Ok(doc))
}

/// Faux si un objet utilisé n'a pas pu être lu : lopdf l'ignore alors sans erreur.
pub fn is_sound(doc: &mut Document) -> bool {
    if doc.xref_recovery.is_some() || doc.page_iter().next().is_none() {
        return false;
    }
    let encrypt = doc.trailer.get(b"Encrypt").and_then(Object::as_reference).ok();
    !doc.traverse_objects(|_| {}).into_iter().any(|id| match doc.objects.get(&id) {
        // Longueur absente ou inutilisable : le flux est lu vide.
        Some(Object::Stream(stream)) => {
            let length = stream.dict.get(b"Length").and_then(|l| doc.dereference(l));
            stream.content.is_empty() && !length.is_ok_and(|(_, l)| l.as_float().is_ok_and(|v| v == 0.0))
        }
        Some(_) => false,
        None => {
            Some(id) != encrypt
                && matches!(
                    doc.reference_table.get(id.0),
                    Some(XrefEntry::Normal { .. } | XrefEntry::Compressed { .. })
                )
        }
    })
}
