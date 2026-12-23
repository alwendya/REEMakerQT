//! Redimensionnement et conversion d'images par lots.
//!
//! ```no_run
//! use batch_images::*;
//!
//! # fn main() -> Result<()> {
//! let control = Control::default();
//! let found = collect(&["photos".into()], true);
//! let sources = inspect(&found.inputs, &control)?;
//! let settings = Settings {
//!     resize: Resize::LongEdge(1920),
//!     format: OutputFormat::Jpeg,
//!     ..Settings::new(Destination::Folder("sortie".into()))
//! };
//! let plan = plan(&sources, &settings)?;
//! println!("environ {} octets", estimate(&plan, &control)?.estimated_size);
//! let report = run(&plan, &control);
//! println!("{} image(s), {} échec(s)", report.done().count(), report.failed());
//! # Ok(())
//! # }
//! ```

#![deny(unsafe_code)]

mod control;
mod encode;
mod heic;
mod ifd;
mod plan;
mod run;
mod settings;
mod source;

pub use control::{Control, Progress};
pub use file_rename::{Counter, SortBy, TAGS};
pub use heic::to_jpeg as heic_to_jpeg;
pub use image::ImageFormat;
pub use plan::{Item, Plan, Status, plan};
pub use run::{Estimate, FileResult, Outcome, Report, estimate, run};
pub use settings::{Destination, ExactMode, Existing, NameRule, OutputFormat, Resize, Settings};
pub use source::{
    Collected, EXTENSIONS, Info, Input, Source, SourceFormat, collect, inspect, sort,
};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("réglage invalide : {0}")]
    Settings(String),
    #[error("opération annulée")]
    Cancelled,
}
