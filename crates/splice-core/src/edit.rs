//! Edit operations: the only sanctioned way to mutate a [`Project`].
//!
//! Every operation is pure Rust over the document (no I/O), so the editor UI,
//! the CLI defragmenter, and the future web build all produce identical
//! timelines. The core invariant maintained here is that clips on a track
//! never overlap and are sorted by `start`.

use crate::project::{Clip, Project, TrackKind};
use crate::time::{Span, Ticks};
use crate::Id;
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum EditError {
    #[error("unknown track id {0}")]
    UnknownTrack(Id),
    #[error("unknown clip id {0}")]
    UnknownClip(Id),
    #[error("track {0} is locked")]
    TrackLocked(Id),
    #[error("invalid range: start {start:?} >= end {end:?}")]
    InvalidRange { start: Ticks, end: Ticks },
    #[error("no clip at timeline time {0} on track {1}")]
    NoClipAt(Ticks, Id),
}

/// An operation against a project. Kept as data so it can be logged, replayed,
/// or sent over the wire to a worker.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    /// Place a clip from `media` covering `[source_in, source_out)` at timeline
    /// position `at`. With `ripple` true, existing clips at or after `at` are
    /// pushed right. With `ripple` false, overlapping clips are trimmed or split
    /// around the new clip (overwrite semantics).
    InsertClip {
        track: Id,
        media: Id,
        source_in: Ticks,
        source_out: Ticks,
        at: Ticks,
        ripple: bool,
    },
    /// Split the clip under `at` into two clips; returns the new right-hand id.
    Split { track: Id, at: Ticks },
    /// Remove the range from the clip(s) on a track. `ripple` closes the gap.
    DeleteRange { track: Id, range: Span, ripple: bool },
    /// Remove a single clip; `ripple` closes the gap.
    DeleteClip { clip: Id, ripple: bool },
    /// Move a clip to a new timeline position (trimming overlaps on the target).
    MoveClip { clip: Id, to: Ticks },
    /// Change a clip's source window (trim head/tail). The clip's timeline
    /// `start` stays put; its duration follows the new source range.
    TrimSource { clip: Id, source_in: Ticks, source_out: Ticks },
    /// Shift a clip's timeline start (clamping against neighbours on its track).
    SetClipStart { clip: Id, start: Ticks },
    /// Replace a clip's mask.
    SetMask { clip: Id, mask: Option<crate::mask::Mask> },
    /// Replace a clip's filter chain.
    SetFilters { clip: Id, filters: Vec<crate::filter::FilterInstance> },
    /// Mute/unmute a track.
    SetTrackMuted { track: Id, muted: bool },
}

/// Outcome of an edit that allocates ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditResult {
    None,
    Clip(Id),
}

fn check_span(span: Span) -> Result<(), EditError> {
    if span.end <= span.start {
        return Err(EditError::InvalidRange { start: span.start, end: span.end });
    }
    Ok(())
}

/// Index of the clip whose span contains `t`.
fn clip_index_at(clips: &[Clip], t: Ticks) -> Option<usize> {
    clips.iter().position(|c| c.span().contains(t))
}

/// Remove `[from, to)` from every clip in `clips` and insert `new_clip`
/// in its place, keeping the list sorted and non-overlapping.
fn overwrite_into(clips: &mut Vec<Clip>, new_clip: Clip, next_id: &mut Id) {
    let cut = new_clip.span();
    let mut out = Vec::with_capacity(clips.len() + 1);
    for c in clips.drain(..) {
        let orig = c.clone();
        let s = orig.span();
        if !s.overlaps(&cut) {
            out.push(orig);
            continue;
        }
        if orig.start < cut.start {
            // left remnant keeps the original id
            let mut left = orig.clone();
            left.source_out = orig.source_in + (cut.start - orig.start);
            out.push(left);
        }
        if orig.end() > cut.end {
            // right remnant gets a fresh id
            let mut right = orig.clone();
            right.id = *next_id;
            *next_id += 1;
            right.source_in = orig.source_in + (cut.end - orig.start);
            right.start = cut.end;
            out.push(right);
        }
    }
    out.push(new_clip);
    out.sort_by_key(|c| c.start);
    *clips = out;
}

/// Remove `[from, to)` from every clip, leaving holes (no ripple).
fn carve_out(clips: &mut Vec<Clip>, from: Ticks, to: Ticks, next_id: &mut Id) {
    let span = Span::new(from, to);
    let mut out = Vec::with_capacity(clips.len());
    for c in clips.drain(..) {
        let orig = c;
        if !orig.span().overlaps(&span) {
            out.push(orig);
            continue;
        }
        if orig.start < from {
            let mut left = orig.clone();
            left.source_out = orig.source_in + (from - orig.start);
            out.push(left);
        }
        if orig.end() > to {
            let mut right = orig.clone();
            right.id = *next_id;
            *next_id += 1;
            right.source_in = orig.source_in + (to - orig.start);
            right.start = to;
            out.push(right);
        }
    }
    out.sort_by_key(|c| c.start);
    *clips = out;
}

impl Project {
    /// Apply an edit and return its result.
    pub fn apply(&mut self, edit: Edit) -> Result<EditResult, EditError> {
        match edit {
            Edit::InsertClip { track, media, source_in, source_out, at, ripple } => {
                self.ensure_track(track)?;
                if source_out <= source_in {
                    return Err(EditError::InvalidRange { start: source_in, end: source_out });
                }
                let id = self.alloc_id();
                let clip = Clip {
                    id,
                    media,
                    start: at,
                    source_in,
                    source_out,
                    mask: None,
                    filters: Vec::new(),
                    enabled: true,
                };
                let dur = clip.duration();
                let mut next_id = self.next_id;
                {
                    let tr = self.track_mut(track).expect("checked");
                    if ripple {
                        // Ripple insert: split any clip straddling `at`, slide
                        // everything at/after `at` right by `dur`, then place.
                        let mut out = Vec::with_capacity(tr.clips.len() + 2);
                        for orig in tr.clips.drain(..) {
                            if orig.start < at && orig.end() > at {
                                let mut left = orig.clone();
                                left.source_out = orig.source_in + (at - orig.start);
                                let mut right = orig.clone();
                                right.id = next_id;
                                next_id += 1;
                                right.source_in = orig.source_in + (at - orig.start);
                                right.start = at + dur;
                                out.push(left);
                                out.push(right);
                            } else if orig.start >= at {
                                let mut c = orig;
                                c.start += dur;
                                out.push(c);
                            } else {
                                out.push(orig);
                            }
                        }
                        out.push(clip);
                        out.sort_by_key(|c| c.start);
                        tr.clips = out;
                    } else {
                        overwrite_into(&mut tr.clips, clip, &mut next_id);
                    }
                    debug_assert!(tr.clips.windows(2).all(|w| w[0].end() <= w[1].start));
                }
                self.next_id = next_id;
                Ok(EditResult::Clip(id))
            }
            Edit::Split { track, at } => {
                self.ensure_track(track)?;
                let next_id = self.alloc_id();
                let tr = self.track_mut(track).expect("checked");
                let idx = clip_index_at(&tr.clips, at).ok_or(EditError::NoClipAt(at, track))?;
                let c = &tr.clips[idx];
                let offset = at - c.start;
                let mut left = c.clone();
                let mut right = c.clone();
                right.id = next_id;
                right.start = at;
                right.source_in = c.source_in + offset;
                left.source_out = c.source_in + offset;
                tr.clips[idx] = left;
                tr.clips.insert(idx + 1, right);
                Ok(EditResult::Clip(next_id))
            }
            Edit::DeleteRange { track, range, ripple } => {
                self.ensure_track(track)?;
                check_span(range)?;
                let mut next_id = self.next_id;
                let mut moved: Vec<Ticks> = Vec::new();
                let tr = self.track_mut(track).expect("checked");
                carve_out(&mut tr.clips, range.start, range.end, &mut next_id);
                if ripple {
                    let gap = range.duration();
                    for c in tr.clips.iter_mut() {
                        if c.start >= range.end {
                            c.start = c.start - gap;
                            moved.push(c.start);
                        }
                    }
                }
                self.next_id = next_id;
                Ok(EditResult::None)
            }
            Edit::DeleteClip { clip, ripple } => {
                let track = self.track_of_clip(clip).ok_or(EditError::UnknownClip(clip))?;
                self.ensure_track(track)?;
                let (span, dur) = {
                    let tr = self.track(track).expect("track");
                    let c = tr.clips.iter().find(|c| c.id == clip).expect("clip in track");
                    (c.span(), c.duration())
                };
                let tr = self.track_mut(track).expect("track");
                tr.clips.retain(|c| c.id != clip);
                if ripple {
                    for c in tr.clips.iter_mut() {
                        if c.start >= span.end {
                            c.start = c.start - dur;
                        }
                    }
                }
                Ok(EditResult::None)
            }
            Edit::MoveClip { clip, to } => {
                let track = self.track_of_clip(clip).ok_or(EditError::UnknownClip(clip))?;
                self.ensure_track(track)?;
                let mut next_id = self.next_id;
                let tr = self.track_mut(track).expect("track");
                let idx = tr.clips.iter().position(|c| c.id == clip).unwrap();
                let mut c = tr.clips.remove(idx);
                c.start = to;
                overwrite_into(&mut tr.clips, c, &mut next_id);
                self.next_id = next_id;
                Ok(EditResult::None)
            }
            Edit::TrimSource { clip, source_in, source_out } => {
                if source_out <= source_in {
                    return Err(EditError::InvalidRange { start: source_in, end: source_out });
                }
                let c = self.clip_mut(clip).ok_or(EditError::UnknownClip(clip))?;
                c.source_in = source_in;
                c.source_out = source_out;
                Ok(EditResult::None)
            }
            Edit::SetClipStart { clip, start } => {
                let track = self.track_of_clip(clip).ok_or(EditError::UnknownClip(clip))?;
                self.ensure_track(track)?;
                let tr = self.track_mut(track).expect("track");
                let idx = tr.clips.iter().position(|c| c.id == clip).unwrap();
                let lo = if idx > 0 { tr.clips[idx - 1].end() } else { Ticks::ZERO };
                let hi = if idx + 1 < tr.clips.len() { tr.clips[idx + 1].start } else { Ticks(i64::MAX / 2) };
                let dur = tr.clips[idx].duration();
                let s = start.max(lo).min(hi - dur);
                tr.clips[idx].start = s.max(lo);
                Ok(EditResult::None)
            }
            Edit::SetMask { clip, mask } => {
                let c = self.clip_mut(clip).ok_or(EditError::UnknownClip(clip))?;
                c.mask = mask;
                Ok(EditResult::None)
            }
            Edit::SetFilters { clip, filters } => {
                let c = self.clip_mut(clip).ok_or(EditError::UnknownClip(clip))?;
                c.filters = filters;
                Ok(EditResult::None)
            }
            Edit::SetTrackMuted { track, muted } => {
                let tr = self.track_mut(track).ok_or(EditError::UnknownTrack(track))?;
                tr.muted = muted;
                Ok(EditResult::None)
            }
        }
    }

    fn ensure_track(&self, track: Id) -> Result<(), EditError> {
        match self.track(track) {
            Some(t) if t.locked => Err(EditError::TrackLocked(track)),
            Some(_) => Ok(()),
            None => Err(EditError::UnknownTrack(track)),
        }
    }

    pub fn track_of_clip(&self, clip: Id) -> Option<Id> {
        self.tracks.iter().find(|t| t.clips.iter().any(|c| c.id == clip)).map(|t| t.id)
    }

    pub fn kind_of_track(&self, track: Id) -> Option<TrackKind> {
        self.track(track).map(|t| t.kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{MediaRef, TrackKind};

    fn project_with_clip(len: f64) -> (Project, Id, Id) {
        let mut p = Project::new("t", 1920, 1080, 30.0);
        let m = p.add_media(MediaRef {
            id: 0,
            uri: "file:///x.mp4".into(),
            display_name: "x".into(),
            duration: Some(Ticks::from_secs(len)),
            fps: Some(30.0),
            width: Some(1920),
            height: Some(1080),
        });
        let t = p.add_track("V1", TrackKind::Video);
        let c = match p
            .apply(Edit::InsertClip {
                track: t,
                media: m,
                source_in: Ticks::ZERO,
                source_out: Ticks::from_secs(len),
                at: Ticks::ZERO,
                ripple: true,
            })
            .unwrap()
        {
            EditResult::Clip(id) => id,
            _ => panic!("expected clip id"),
        };
        (p, t, c)
    }

    fn assert_invariants(p: &Project) {
        for tr in &p.tracks {
            let mut last_end = Ticks::ZERO;
            for c in &tr.clips {
                assert!(c.start >= last_end, "overlap: clip {} starts {:?} before {:?}", c.id, c.start, last_end);
                assert!(c.source_out > c.source_in, "empty source window on clip {}", c.id);
                last_end = c.end();
            }
        }
    }

    #[test]
    fn insert_and_duration() {
        let (p, _, _) = project_with_clip(4.0);
        assert_eq!(p.duration(), Ticks::from_secs(4.0));
        assert_invariants(&p);
    }

    #[test]
    fn insert_ripple_splits_straddled_clip_and_pushes_the_rest() {
        let (mut p, t, c) = project_with_clip(4.0);
        let m = p.media[0].id;
        p.apply(Edit::InsertClip {
            track: t, media: m, source_in: Ticks::ZERO, source_out: Ticks::from_secs(1.0),
            at: Ticks::from_secs(1.0), ripple: true,
        }).unwrap();
        let tr = p.track(t).unwrap();
        // [0,1) left remnant, [1,2) inserted, [2,5) right remnant shifted by 1s
        assert_eq!(tr.clips.len(), 3);
        assert_eq!(tr.clips[0].start, Ticks::ZERO);
        assert_eq!(tr.clips[0].end(), Ticks::from_secs(1.0));
        assert_eq!(tr.clips[0].id, c); // left remnant keeps the original id
        assert_eq!(tr.clips[1].start, Ticks::from_secs(1.0));
        assert_eq!(tr.clips[2].start, Ticks::from_secs(2.0));
        assert_eq!(tr.clips[2].end(), Ticks::from_secs(5.0));
        assert_invariants(&p);
    }

    #[test]
    fn insert_ripple_pushes_clips_at_or_after_at() {
        let (mut p, t, _) = project_with_clip(4.0);
        let m = p.media[0].id;
        let c2 = match p.apply(Edit::InsertClip {
            track: t, media: m, source_in: Ticks::ZERO, source_out: Ticks::from_secs(2.0),
            at: Ticks::from_secs(4.0), ripple: true,
        }).unwrap() { EditResult::Clip(id) => id, _ => unreachable!() };
        p.apply(Edit::InsertClip {
            track: t, media: m, source_in: Ticks::ZERO, source_out: Ticks::from_secs(1.0),
            at: Ticks::from_secs(4.0), ripple: true,
        }).unwrap();
        let tr = p.track(t).unwrap();
        assert_eq!(tr.clips.len(), 3);
        assert_eq!(tr.clips.iter().find(|x| x.id == c2).unwrap().start, Ticks::from_secs(5.0));
        assert_invariants(&p);
    }

    #[test]
    fn insert_overwrite_splits_overlapped_clip() {
        let (mut p, t, _) = project_with_clip(4.0);
        let m = p.media[0].id;
        p.apply(Edit::InsertClip {
            track: t, media: m, source_in: Ticks::ZERO, source_out: Ticks::from_secs(1.0),
            at: Ticks::from_secs(1.0), ripple: false,
        }).unwrap();
        let tr = p.track(t).unwrap();
        assert_eq!(tr.clips.len(), 3);
        assert_eq!(tr.clips[0].start, Ticks::ZERO);
        assert_eq!(tr.clips[0].end(), Ticks::from_secs(1.0));
        assert_eq!(tr.clips[1].start, Ticks::from_secs(1.0));
        assert_eq!(tr.clips[2].start, Ticks::from_secs(2.0));
        assert_eq!(tr.clips[2].source_in, Ticks::from_secs(2.0));
        assert_invariants(&p);
    }

    #[test]
    fn delete_range_ripple_closes_gap() {
        let (mut p, t, _) = project_with_clip(4.0);
        p.apply(Edit::DeleteRange {
            track: t,
            range: Span::new(Ticks::from_secs(1.0), Ticks::from_secs(2.0)),
            ripple: true,
        }).unwrap();
        let tr = p.track(t).unwrap();
        assert_eq!(tr.clips.len(), 2);
        assert_eq!(tr.clips[0].end(), Ticks::from_secs(1.0));
        assert_eq!(tr.clips[1].start, Ticks::from_secs(1.0));
        assert_eq!(p.duration(), Ticks::from_secs(3.0));
        assert_invariants(&p);
    }

    #[test]
    fn delete_range_without_ripple_leaves_hole() {
        let (mut p, t, _) = project_with_clip(4.0);
        p.apply(Edit::DeleteRange {
            track: t,
            range: Span::new(Ticks::from_secs(1.0), Ticks::from_secs(2.0)),
            ripple: false,
        }).unwrap();
        let tr = p.track(t).unwrap();
        assert_eq!(tr.clips[0].end(), Ticks::from_secs(1.0));
        assert_eq!(tr.clips[1].start, Ticks::from_secs(2.0));
        assert_eq!(p.duration(), Ticks::from_secs(4.0));
        assert_invariants(&p);
    }

    #[test]
    fn delete_range_spanning_multiple_clips() {
        let (mut p, t, _) = project_with_clip(4.0);
        let m = p.media[0].id;
        p.apply(Edit::InsertClip {
            track: t, media: m, source_in: Ticks::ZERO, source_out: Ticks::from_secs(2.0),
            at: Ticks::from_secs(4.0), ripple: true,
        }).unwrap();
        p.apply(Edit::DeleteRange {
            track: t,
            range: Span::new(Ticks::from_secs(3.0), Ticks::from_secs(5.0)),
            ripple: true,
        }).unwrap();
        let tr = p.track(t).unwrap();
        assert_eq!(tr.clips.len(), 2);
        assert_eq!(tr.clips[0].end(), Ticks::from_secs(3.0));
        assert_eq!(tr.clips[1].start, Ticks::from_secs(3.0));
        assert_eq!(p.duration(), Ticks::from_secs(4.0));
        assert_invariants(&p);
    }

    #[test]
    fn split_returns_two_clips_with_continuous_source() {
        let (mut p, t, _) = project_with_clip(4.0);
        let r = p.apply(Edit::Split { track: t, at: Ticks::from_secs(1.5) }).unwrap();
        let tr = p.track(t).unwrap();
        assert_eq!(tr.clips.len(), 2);
        assert_eq!(tr.clips[0].end(), Ticks::from_secs(1.5));
        assert_eq!(tr.clips[1].start, Ticks::from_secs(1.5));
        assert_eq!(tr.clips[1].source_in, Ticks::from_secs(1.5));
        assert_eq!(tr.clips[0].source_out, Ticks::from_secs(1.5));
        let right = match r { EditResult::Clip(id) => id, other => panic!("{other:?}") };
        assert_eq!(tr.clips[1].id, right);
        assert_invariants(&p);
    }

    #[test]
    fn split_at_clip_boundary_is_an_error() {
        let (mut p, t, _) = project_with_clip(4.0);
        let e = p.apply(Edit::Split { track: t, at: Ticks::from_secs(4.0) }).unwrap_err();
        assert_eq!(e, EditError::NoClipAt(Ticks::from_secs(4.0), t));
    }

    #[test]
    fn move_clip_trims_overlap() {
        let (mut p, t, _) = project_with_clip(4.0);
        let m = p.media[0].id;
        let c2 = match p.apply(Edit::InsertClip {
            track: t, media: m, source_in: Ticks::ZERO, source_out: Ticks::from_secs(2.0),
            at: Ticks::from_secs(6.0), ripple: true,
        }).unwrap() { EditResult::Clip(id) => id, _ => unreachable!() };
        // move c2 back to 2.0 -> overlaps [0,4) clip
        p.apply(Edit::MoveClip { clip: c2, to: Ticks::from_secs(2.0) }).unwrap();
        assert_invariants(&p);
        let tr = p.track(t).unwrap();
        assert_eq!(tr.clips.iter().find(|c| c.id == c2).unwrap().start, Ticks::from_secs(2.0));
    }

    #[test]
    fn nothing_ever_overlaps_after_random_edits() {
        let (mut p, t, _) = project_with_clip(10.0);
        let m = p.media[0].id;
        for (at, len, ripple) in [(2.0, 1.0, true), (3.5, 0.5, false), (7.0, 2.0, true), (0.25, 0.1, false)] {
            p.apply(Edit::InsertClip {
                track: t, media: m, source_in: Ticks::ZERO, source_out: Ticks::from_secs(len),
                at: Ticks::from_secs(at), ripple,
            }).unwrap();
            assert_invariants(&p);
        }
    }

    #[test]
    fn unknown_track_is_error() {
        let (mut p, _, _) = project_with_clip(1.0);
        let e = p.apply(Edit::Split { track: 999, at: Ticks::from_secs(1.0) }).unwrap_err();
        assert_eq!(e, EditError::UnknownTrack(999));
    }

    #[test]
    fn trim_source_rejects_inverted_range() {
        let (mut p, _, c) = project_with_clip(4.0);
        let e = p.apply(Edit::TrimSource { clip: c, source_in: Ticks::from_secs(3.0), source_out: Ticks::from_secs(1.0) }).unwrap_err();
        assert!(matches!(e, EditError::InvalidRange { .. }));
    }
}
