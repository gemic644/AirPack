//! AirPack's archive engine.
//!
//! The engine has no dependency on a UI toolkit. Front ends use it through the functions in
//! [`format`], which dispatch on the detected format.

#![forbid(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

pub mod atomic;
pub mod checksum;
pub mod detect;
pub mod error;
pub mod format;
pub mod job;
pub mod limits;
pub mod model;
pub mod safety;
pub mod sfx;
pub mod size;
pub mod sources;
pub mod time;
pub mod update;
pub mod volumes;

pub use error::{Error, Result};
pub use format::{
    Change, CreateOptions, ExtractOptions, ExtractReport, Method, Selection, Source, TestReport,
    UpdateOptions, UpdateReport,
};
pub use job::JobCtl;
pub use limits::Limits;
pub use model::{ArchiveInfo, Capabilities, Entry, EntryKind, FormatId};
