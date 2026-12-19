//! `splice-core` — the headless editing model shared by the Bevy editor,
//! the CLI defragmenter, and (later) the WASM/web export.
//!
//! Everything here is deterministic and free of renderer or I/O dependencies
//! so the same edit graph runs natively and in the browser.

pub mod asr;
pub mod defrag;
pub mod edit;
pub mod export;
pub mod filter;
pub mod mask;
pub mod project;
pub mod time;

pub use asr::{AsrProvider, Transcript, Word, WordKind};
pub use defrag::{Cut, CutKind, DefragPolicy, DefragReport};
pub use edit::{Edit, EditError};
pub use export::{ExportError, Exporter};
pub use filter::{FilterDescriptor, FilterInstance, FilterRegistry, FilterValueMap, ParamSpec};
pub use mask::{Mask, MaskShape};
pub use project::{Clip, MediaRef, Project, Track, TrackKind};
pub use time::{Ticks, TICKS_PER_SECOND};

/// A stable, opaque identifier for clips, tracks, and filter instances.
pub type Id = u64;
