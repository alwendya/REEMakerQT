//! Images et PDF : export des pages en PNG ou JPEG, et allègement d'un PDF par
//! recompression de ses images.
//!
//! ```no_run
//! use pdf_images::{Control, EstimateMode, OpenOptions, OptimizeSettings, Optimizer};
//!
//! # fn main() -> pdf_images::Result<()> {
//! let mut opt = Optimizer::open("entree.pdf", &OpenOptions::default())?;
//! let settings = OptimizeSettings::balanced();
//! let e = opt.estimate(&settings, EstimateMode::Sample, &Control::default())?;
//! println!("{} -> environ {} octets", e.original_size, e.estimated_size);
//! opt.write(&settings, "sortie.pdf", &Control::default())?;
//! # Ok(())
//! # }
//! ```

#![forbid(unsafe_code)]

mod control;
mod error;
pub mod export;
mod fonts;
mod jpeg;
pub mod optimize;

pub use control::{Control, Progress};
pub use error::{Error, Result};
pub use export::{ExportOptions, ImageFormat, PageRenderer, PageSelection};
pub use optimize::{
    Estimate, EstimateMode, ImageAction, ImageDetail, KeepReason, OpenOptions, OptimizeSettings,
    Optimizer, Report,
};
