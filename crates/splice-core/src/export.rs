//! Render/export boundary.
//!
//! An [`Exporter`] turns a `Project` into bytes somewhere: a file on disk, a
//! worker thread, or (later) a browser download through a WASM shim. The
//! editor and CLI only ever talk to this trait, so the web build does not
//! change the editing model.
//!
//! v1 ships [`NullExporter`], which validates a project and reports what it
//! *would* write. It is the stub the real Bevy/ffmpeg exporter will replace.

use crate::project::Project;
use crate::time::Ticks;
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ExportError {
    #[error("empty project: nothing to export")]
    EmptyProject,
    #[error("exporter '{0}' is not available in this build")]
    Unavailable(String),
    #[error("export failed: {0}")]
    Failed(String),
}

/// Where and how to render.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportSettings {
    /// Output path/URI; interpretation is up to the exporter.
    pub destination: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    /// Hint for codecs the exporter should prefer ("h264", "vp9", …).
    pub codec: Option<String>,
    /// Limit to a sub-range of the timeline (None = whole project).
    pub range: Option<(Ticks, Ticks)>,
}

impl ExportSettings {
    pub fn new(destination: impl Into<String>, width: u32, height: u32, fps: f64) -> ExportSettings {
        ExportSettings {
            destination: destination.into(),
            width,
            height,
            fps,
            codec: None,
            range: None,
        }
    }
}

/// What an exporter produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportReport {
    pub destination: String,
    pub frames: u64,
    pub bytes: u64,
    /// True when nothing was actually written (stub exporter).
    pub dry_run: bool,
}

pub trait Exporter: Send + Sync {
    /// Short name for logs and the UI.
    fn name(&self) -> &str;

    /// Whether this exporter can run in the current target (native vs wasm).
    fn is_available(&self) -> bool;

    /// Validate a project and export it.
    fn export(&self, project: &Project, settings: &ExportSettings) -> Result<ExportReport, ExportError>;
}

/// A validating stub: computes the frame count and refuses empty projects but
/// writes nothing. Stands in until the real renderer lands.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullExporter;

impl Exporter for NullExporter {
    fn name(&self) -> &str {
        "null"
    }

    fn is_available(&self) -> bool {
        true
    }

    fn export(&self, project: &Project, settings: &ExportSettings) -> Result<ExportReport, ExportError> {
        if project.tracks.iter().all(|t| t.clips.is_empty()) {
            return Err(ExportError::EmptyProject);
        }
        let (start, end) = settings.range.unwrap_or((Ticks::ZERO, project.duration()));
        let dur = (end - start).max_zero();
        let frames = dur.to_frame(settings.fps).max(0) as u64;
        Ok(ExportReport {
            destination: settings.destination.clone(),
            frames,
            bytes: 0,
            dry_run: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{Edit, EditResult};
    use crate::project::{MediaRef, TrackKind};

    fn tiny_project() -> Project {
        let mut p = Project::new("t", 640, 360, 30.0);
        let m = p.add_media(MediaRef {
            id: 0, uri: "file:///x.mp4".into(), display_name: "x".into(),
            duration: Some(Ticks::from_secs(2.0)), fps: Some(30.0), width: Some(640), height: Some(360),
        });
        let tr = p.add_track("V1", TrackKind::Video);
        p.apply(Edit::InsertClip {
            track: tr, media: m, source_in: Ticks::ZERO, source_out: Ticks::from_secs(2.0),
            at: Ticks::ZERO, ripple: true,
        }).unwrap();
        p
    }

    #[test]
    fn null_exporter_counts_frames() {
        let p = tiny_project();
        let r = NullExporter.export(&p, &ExportSettings::new("out.mp4", 640, 360, 30.0)).unwrap();
        assert_eq!(r.frames, 60);
        assert!(r.dry_run);
        assert_eq!(r.bytes, 0);
    }

    #[test]
    fn empty_project_is_refused() {
        let p = Project::new("empty", 640, 360, 30.0);
        let e = NullExporter.export(&p, &ExportSettings::new("out.mp4", 640, 360, 30.0)).unwrap_err();
        assert_eq!(e, ExportError::EmptyProject);
    }

    #[test]
    fn settings_range_is_respected() {
        let p = tiny_project();
        let mut s = ExportSettings::new("out.mp4", 640, 360, 30.0);
        s.range = Some((Ticks::from_secs(0.5), Ticks::from_secs(1.5)));
        let r = NullExporter.export(&p, &s).unwrap();
        assert_eq!(r.frames, 30);
    }
}
