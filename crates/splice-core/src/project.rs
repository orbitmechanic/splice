//! The document model: a project owns media references, tracks, and their clips.
//!
//! A `Project` is a plain serializable document. All mutations go through
//! `edit` operations so the editor UI and the CLI produce identical results.

use crate::filter::FilterInstance;
use crate::mask::Mask;
use crate::time::{Span, Ticks};
use crate::Id;
use serde::{Deserialize, Serialize};

/// A reference to source media on disk (or, later, a browser file handle).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaRef {
    pub id: Id,
    /// Opaque URI: `file:///…` natively, `opfs://…` in the web build.
    pub uri: String,
    pub display_name: String,
    /// Seconds, if known at import time.
    pub duration: Option<Ticks>,
    pub fps: Option<f64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackKind {
    Video,
    Audio,
}

/// A track holds clips laid out on the timeline in presentation order.
/// Clips on a track never overlap: inserting over a range splits or trims.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub id: Id,
    pub name: String,
    pub kind: TrackKind,
    pub clips: Vec<Clip>,
    pub muted: bool,
    pub locked: bool,
}

/// A clip is a window into a `MediaRef`, placed at `start` on its track.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Clip {
    pub id: Id,
    pub media: Id,
    /// Timeline position of the clip's first frame.
    pub start: Ticks,
    /// In-point within the source media.
    pub source_in: Ticks,
    /// Out-point within the source media (exclusive). `source_out > source_in`.
    pub source_out: Ticks,
    /// Optional picture-in-picture mask applied when this clip is composited.
    pub mask: Option<Mask>,
    /// Ordered filter chain (index 0 renders first).
    pub filters: Vec<FilterInstance>,
    pub enabled: bool,
}

impl Clip {
    pub fn duration(&self) -> Ticks {
        (self.source_out - self.source_in).max_zero()
    }

    pub fn end(&self) -> Ticks {
        self.start + self.duration()
    }

    pub fn span(&self) -> Span {
        Span::new(self.start, self.end())
    }

    /// The source-media time under a timeline time, if `t` is inside the clip.
    pub fn source_at(&self, t: Ticks) -> Option<Ticks> {
        if t < self.start || t >= self.end() {
            return None;
        }
        Some(self.source_in + (t - self.start))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    pub fps: f64,
    pub width: u32,
    pub height: u32,
    pub sample_rate: u32,
    pub media: Vec<MediaRef>,
    pub tracks: Vec<Track>,
    pub next_id: Id,
}

impl Project {
    pub fn new(name: impl Into<String>, width: u32, height: u32, fps: f64) -> Project {
        Project {
            name: name.into(),
            fps,
            width,
            height,
            sample_rate: 48_000,
            media: Vec::new(),
            tracks: Vec::new(),
            next_id: 1,
        }
    }

    pub fn alloc_id(&mut self) -> Id {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn add_media(&mut self, mut media: MediaRef) -> Id {
        if media.id == 0 {
            media.id = self.alloc_id();
        }
        let id = media.id;
        self.media.push(media);
        id
    }

    pub fn media(&self, id: Id) -> Option<&MediaRef> {
        self.media.iter().find(|m| m.id == id)
    }

    pub fn add_track(&mut self, name: impl Into<String>, kind: TrackKind) -> Id {
        let id = self.alloc_id();
        self.tracks.push(Track {
            id,
            name: name.into(),
            kind,
            clips: Vec::new(),
            muted: false,
            locked: false,
        });
        id
    }

    pub fn track(&self, id: Id) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }

    pub fn track_mut(&mut self, id: Id) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|t| t.id == id)
    }

    pub fn clip(&self, id: Id) -> Option<&Clip> {
        self.tracks.iter().flat_map(|t| t.clips.iter()).find(|c| c.id == id)
    }

    pub fn clip_mut(&mut self, id: Id) -> Option<&mut Clip> {
        self.tracks.iter_mut().flat_map(|t| t.clips.iter_mut()).find(|c| c.id == id)
    }

    /// Timeline duration: the end of the last clip on any track.
    pub fn duration(&self) -> Ticks {
        self.tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .map(|c| c.end())
            .max()
            .unwrap_or(Ticks::ZERO)
    }

    /// Every video clip active at timeline time `t`, ordered bottom track first.
    pub fn video_at(&self, t: Ticks) -> impl Iterator<Item = &Clip> {
        self.tracks
            .iter()
            .filter(|tr| tr.kind == TrackKind::Video && !tr.muted)
            .flat_map(move |tr| tr.clips.iter().filter(move |c| c.enabled && c.span().contains(t)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(id: Id, start: Ticks, dur: Ticks) -> Clip {
        Clip {
            id,
            media: 1,
            start,
            source_in: Ticks::ZERO,
            source_out: dur,
            mask: None,
            filters: vec![],
            enabled: true,
        }
    }

    #[test]
    fn clip_source_mapping() {
        let c = Clip {
            id: 2,
            media: 1,
            start: Ticks::from_secs(10.0),
            source_in: Ticks::from_secs(5.0),
            source_out: Ticks::from_secs(7.0),
            mask: None,
            filters: vec![],
            enabled: true,
        };
        assert_eq!(c.duration(), Ticks::from_secs(2.0));
        assert_eq!(c.end(), Ticks::from_secs(12.0));
        assert_eq!(c.source_at(Ticks::from_secs(10.5)), Some(Ticks::from_secs(5.5)));
        assert_eq!(c.source_at(Ticks::from_secs(12.0)), None);
        assert_eq!(c.source_at(Ticks::from_secs(9.9)), None);
    }

    #[test]
    fn project_duration_is_max_clip_end() {
        let mut p = Project::new("t", 1920, 1080, 30.0);
        let tr = p.add_track("V1", TrackKind::Video);
        p.track_mut(tr).unwrap().clips.push(clip(100, Ticks::from_secs(1.0), Ticks::from_secs(2.0)));
        p.track_mut(tr).unwrap().clips.push(clip(101, Ticks::from_secs(4.0), Ticks::from_secs(1.5)));
        assert_eq!(p.duration(), Ticks::from_secs(5.5));
    }

    #[test]
    fn alloc_ids_are_unique() {
        let mut p = Project::new("t", 640, 360, 30.0);
        let a = p.alloc_id();
        let b = p.alloc_id();
        assert_ne!(a, b);
    }
}
