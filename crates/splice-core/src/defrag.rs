//! The auto-defragmenter: plan cuts that remove filler words ("um", "ah", …)
//! and dead air from a transcript, then apply those cuts to a track.
//!
//! The planner is pure: `plan(transcript, policy) -> Vec<Cut>`. A [`Cut`] is a
//! source-media range to remove. Applying a plan is a sequence of ripple
//! [`Edit::DeleteRange`] operations on the timeline (the ripple closes the
//! hole, which is what "defragment" means here).

use crate::asr::{Transcript, Word, WordKind};
use crate::edit::{Edit, EditError};
use crate::project::Project;
use crate::time::{Span, Ticks};
use crate::Id;
use serde::{Deserialize, Serialize};

/// Why a range was marked for removal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CutKind {
    /// A filler word ("um", "uh", "erm", "ah").
    Filler,
    /// A pause longer than the policy allows.
    DeadAir,
    /// A repeated word / stutter ("the the").
    Repetition,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cut {
    pub kind: CutKind,
    /// Source-media range to remove (half-open).
    pub span: Span,
    /// Human-readable reason ("um", "pause 0.82s").
    pub reason: String,
}

/// Tunables for the planner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DefragPolicy {
    /// Remove filler words ("um", "uh", …).
    pub remove_fillers: bool,
    /// Remove repeated adjacent words ("the the").
    pub remove_repetitions: bool,
    /// Remove silences longer than `max_pause`.
    pub remove_dead_air: bool,
    /// Longest silence that is left alone, in seconds.
    pub max_pause_secs: f64,
    /// Silence kept around each cut edge (breathing room), seconds.
    pub padding_secs: f64,
    /// A filler shorter than this is left alone (avoid over-cutting "ah" in a word).
    pub min_filler_secs: f64,
    /// Never cut a range shorter than this.
    pub min_cut_secs: f64,
    /// Words to treat as fillers (lower-cased, punctuation stripped).
    pub filler_words: Vec<String>,
}

impl Default for DefragPolicy {
    fn default() -> Self {
        DefragPolicy {
            remove_fillers: true,
            remove_repetitions: true,
            remove_dead_air: true,
            max_pause_secs: 0.35,
            padding_secs: 0.06,
            min_filler_secs: 0.08,
            min_cut_secs: 0.10,
            filler_words: default_filler_words(),
        }
    }
}

pub fn default_filler_words() -> Vec<String> {
    [
        "um", "uh", "erm", "ah", "eh", "hmm", "mmm", "er", "ahh", "umm", "uhh", "like",
        "you know", "i mean", "sort of", "kind of",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// Normalize a recognised token for filler matching: lowercase, strip
/// punctuation and whitespace.
pub fn normalize_token(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace() || *c == '\'')
        .collect::<String>()
        .trim()
        .to_lowercase()
}

/// Whether a word is a filler under the policy.
pub fn is_filler_word(word: &Word, policy: &DefragPolicy) -> bool {
    if word.kind == WordKind::Filler {
        return true;
    }
    let n = normalize_token(&word.text);
    !n.is_empty() && policy.filler_words.iter().any(|f| *f == n)
}

/// Merge overlapping or touching [start, end) ranges (sorted output).
fn merge_ranges(mut ranges: Vec<Span>, gap: Ticks) -> Vec<Span> {
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut out: Vec<Span> = Vec::new();
    for r in ranges {
        if r.end <= r.start {
            continue;
        }
        match out.last_mut() {
            Some(last) if r.start <= last.end + gap => {
                if r.end > last.end {
                    last.end = r.end;
                }
            }
            _ => out.push(r),
        }
    }
    out
}

/// Plan the cuts for a transcript. The returned cuts are sorted, disjoint,
/// and clamped to the transcript's time range.
pub fn plan(transcript: &Transcript, policy: &DefragPolicy) -> Vec<Cut> {
    let words = transcript.sorted();
    let total = transcript
        .audio_duration
        .or_else(|| words.iter().map(|w| w.end).max())
        .unwrap_or(Ticks::ZERO);
    let mut cuts: Vec<Cut> = Vec::new();

    // 1. Fillers
    if policy.remove_fillers {
        for w in &words {
            if w.kind == WordKind::Silence {
                continue;
            }
            if is_filler_word(w, policy) && w.duration().as_secs() >= policy.min_filler_secs {
                cuts.push(Cut {
                    kind: CutKind::Filler,
                    span: Span::new(w.start, w.end),
                    reason: format!("filler \"{}\"", normalize_token(&w.text)),
                });
            }
        }
    }

    // 2. Repetitions: adjacent identical non-filler words ("the the")
    if policy.remove_repetitions {
        let speech: Vec<&Word> = words.iter().filter(|w| !is_filler_word(w, policy) && w.kind != WordKind::Silence).collect();
        for pair in speech.windows(2) {
            let a = normalize_token(&pair[0].text);
            let b = normalize_token(&pair[1].text);
            if !a.is_empty() && a == b {
                // remove the second occurrence
                cuts.push(Cut {
                    kind: CutKind::Repetition,
                    span: Span::new(pair[1].start, pair[1].end),
                    reason: format!("repeated \"{b}\""),
                });
            }
        }
    }

    // 3. Dead air: gaps between consecutive words longer than max_pause
    if policy.remove_dead_air && !words.is_empty() {
        let pad = Ticks::from_secs(policy.padding_secs.max(0.0));
        // leading silence
        let first = words[0].start;
        if first.as_secs() > policy.max_pause_secs {
            let end = (first - pad).max_zero();
            if end > Ticks::ZERO {
                cuts.push(Cut {
                    kind: CutKind::DeadAir,
                    span: Span::new(Ticks::ZERO, end),
                    reason: format!("leading pause {:.2}s", first.as_secs()),
                });
            }
        }
        for pair in words.windows(2) {
            let gap = pair[1].start - pair[0].end;
            if gap.as_secs() > policy.max_pause_secs {
                let start = pair[0].end + pad;
                let end = (pair[1].start - pad).max(start);
                if end > start {
                    cuts.push(Cut {
                        kind: CutKind::DeadAir,
                        span: Span::new(start, end),
                        reason: format!("pause {:.2}s", gap.as_secs()),
                    });
                }
            }
        }
        // trailing silence
        let last_end = words.iter().map(|w| w.end).max().unwrap_or(Ticks::ZERO);
        if total > last_end && (total - last_end).as_secs() > policy.max_pause_secs {
            let start = last_end + pad;
            if total > start {
                cuts.push(Cut {
                    kind: CutKind::DeadAir,
                    span: Span::new(start, total),
                    reason: format!("trailing pause {:.2}s", (total - last_end).as_secs()),
                });
            }
        }
    }

    // Merge overlaps (computed on spans first), then re-attach a reason.
    let merged = merge_ranges(cuts.iter().map(|c| c.span).collect(), Ticks::ZERO);
    let min_cut = Ticks::from_secs(policy.min_cut_secs.max(0.0));
    merged
        .into_iter()
        .filter(|s| s.duration() >= min_cut)
        .map(|s| {
            let kind = cuts
                .iter()
                .find(|c| c.span.overlaps(&s))
                .map(|c| c.kind)
                .unwrap_or(CutKind::DeadAir);
            let reason = cuts
                .iter()
                .find(|c| c.span.overlaps(&s))
                .map(|c| c.reason.clone())
                .unwrap_or_default();
            Cut { kind, span: s, reason }
        })
        .collect()
}

/// What a plan did, for reporting / UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct DefragReport {
    pub cuts: Vec<Cut>,
    pub removed: Ticks,
    pub original_duration: Ticks,
    pub new_duration: Ticks,
    pub filler_count: usize,
    pub dead_air_count: usize,
    pub repetition_count: usize,
}

impl DefragReport {
    pub fn summarize(&self) -> String {
        format!(
            "{} cuts ({} fillers, {} pauses, {} repeats): {} -> {} (removed {})",
            self.cuts.len(),
            self.filler_count,
            self.dead_air_count,
            self.repetition_count,
            self.original_duration,
            self.new_duration,
            self.removed
        )
    }
}

/// Apply a plan to a track by ripple-deleting each cut range.
///
/// Cuts are expressed in source-media time; a track's clips carry the mapping
/// `timeline = clip.start + (source - clip.source_in)`. The planner works on
/// one source, so the caller passes the source-time offsets to translate.
/// Here we assume the simple, common case: one clip on the track starting at 0
/// with `source_in == 0`. For mixed timelines use [`apply_plan_to_clip`].
pub fn apply_plan_to_track(
    project: &mut Project,
    track: Id,
    cuts: &[Cut],
) -> Result<usize, EditError> {
    let mut applied = 0;
    // Work from the end backwards so earlier timeline positions stay valid.
    let mut sorted = cuts.to_vec();
    sorted.sort_by_key(|c| std::cmp::Reverse(c.span.end));
    for c in &sorted {
        let timeline_range = source_to_timeline(project, track, c.span);
        if let Some(range) = timeline_range {
            project.apply(Edit::DeleteRange { track, range, ripple: true })?;
            applied += 1;
        }
    }
    Ok(applied)
}

/// Map a source-media range onto timeline time for the first clip on the track
/// that covers it.
fn source_to_timeline(project: &Project, track: Id, span: Span) -> Option<Span> {
    let tr = project.track(track)?;
    tr.clips.iter().find_map(|c| {
        let src = Span::new(c.source_in, c.source_out);
        if src.contains(span.start) && span.end <= c.source_out {
            let start = c.start + (span.start - c.source_in);
            let end = c.start + (span.end - c.source_in);
            Some(Span::new(start, end))
        } else {
            None
        }
    })
}

/// Build the report for a plan before applying it.
pub fn report(transcript: &Transcript, cuts: &[Cut]) -> DefragReport {
    let original = transcript
        .audio_duration
        .or_else(|| transcript.words.iter().map(|w| w.end).max())
        .unwrap_or(Ticks::ZERO);
    let removed: Ticks = cuts.iter().map(|c| c.span.duration()).sum();
    DefragReport {
        cuts: cuts.to_vec(),
        removed,
        original_duration: original,
        new_duration: (original - removed).max_zero(),
        filler_count: cuts.iter().filter(|c| c.kind == CutKind::Filler).count(),
        dead_air_count: cuts.iter().filter(|c| c.kind == CutKind::DeadAir).count(),
        repetition_count: cuts.iter().filter(|c| c.kind == CutKind::Repetition).count(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::WordKind;

    fn w(text: &str, s: f64, e: f64, kind: WordKind) -> Word {
        Word { text: text.into(), start: Ticks::from_secs(s), end: Ticks::from_secs(e), kind, confidence: None }
    }

    fn transcript(words: Vec<Word>, total: f64) -> Transcript {
        Transcript {
            words,
            language: "en".into(),
            provider: "test".into(),
            local: true,
            audio_duration: Some(Ticks::from_secs(total)),
        }
    }

    #[test]
    fn filler_words_are_cut() {
        let t = transcript(vec![
            w("so", 0.0, 0.2, WordKind::Speech),
            w("um", 0.2, 0.6, WordKind::Filler),
            w("this", 0.6, 0.9, WordKind::Speech),
        ], 0.9);
        let cuts = plan(&t, &DefragPolicy::default());
        let f: Vec<_> = cuts.iter().filter(|c| c.kind == CutKind::Filler).collect();
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].span, Span::new(Ticks::from_secs(0.2), Ticks::from_secs(0.6)));
    }

    #[test]
    fn filler_detected_by_text_even_if_provider_says_speech() {
        let t = transcript(vec![
            w("Um,", 0.0, 0.3, WordKind::Speech),
            w("hello", 0.4, 0.8, WordKind::Speech),
        ], 0.8);
        let cuts = plan(&t, &DefragPolicy::default());
        assert!(cuts.iter().any(|c| c.kind == CutKind::Filler && c.reason.contains("um")));
    }

    #[test]
    fn short_fillers_are_kept() {
        let t = transcript(vec![w("ah", 0.0, 0.02, WordKind::Filler)], 0.5);
        let cuts = plan(&t, &DefragPolicy::default());
        assert!(!cuts.iter().any(|c| c.kind == CutKind::Filler));
    }

    #[test]
    fn long_pause_is_cut_with_padding() {
        let t = transcript(vec![
            w("one", 0.0, 0.3, WordKind::Speech),
            w("two", 1.2, 1.5, WordKind::Speech),
        ], 1.5);
        let cuts = plan(&t, &DefragPolicy::default());
        let pause = cuts.iter().find(|c| c.kind == CutKind::DeadAir).unwrap();
        assert!(pause.span.start >= Ticks::from_secs(0.3));
        assert!(pause.span.end <= Ticks::from_secs(1.2));
        assert!(pause.span.duration() > Ticks::from_secs(0.5));
    }

    #[test]
    fn short_pause_is_kept() {
        let t = transcript(vec![
            w("one", 0.0, 0.3, WordKind::Speech),
            w("two", 0.45, 0.7, WordKind::Speech),
        ], 0.7);
        let cuts = plan(&t, &DefragPolicy::default());
        assert!(!cuts.iter().any(|c| c.kind == CutKind::DeadAir));
    }

    #[test]
    fn repeated_word_is_cut() {
        let t = transcript(vec![
            w("the", 0.0, 0.2, WordKind::Speech),
            w("the", 0.2, 0.4, WordKind::Speech),
            w("cat", 0.4, 0.6, WordKind::Speech),
        ], 0.6);
        let cuts = plan(&t, &DefragPolicy::default());
        assert!(cuts.iter().any(|c| c.kind == CutKind::Repetition && c.reason.contains("the")));
    }

    #[test]
    fn merged_cuts_never_overlap() {
        let t = transcript(vec![
            w("one", 0.0, 0.3, WordKind::Speech),
            w("um", 0.32, 0.7, WordKind::Filler),
            w("two", 1.5, 1.7, WordKind::Speech),
        ], 1.7);
        let cuts = plan(&t, &DefragPolicy::default());
        for pair in cuts.windows(2) {
            assert!(pair[0].span.end <= pair[1].span.start);
        }
    }

    #[test]
    fn report_counts_add_up() {
        let t = transcript(vec![
            w("hello", 0.0, 0.3, WordKind::Speech),
            w("uh", 0.3, 0.6, WordKind::Filler),
            w("world", 1.4, 1.7, WordKind::Speech),
        ], 1.7);
        let cuts = plan(&t, &DefragPolicy::default());
        let r = report(&t, &cuts);
        assert_eq!(r.filler_count, 1);
        assert_eq!(r.dead_air_count, 1);
        assert!(r.removed > Ticks::ZERO);
        assert_eq!(r.new_duration, r.original_duration - r.removed);
    }

    #[test]
    fn apply_plan_to_track_shortens_timeline() {
        use crate::edit::EditResult;
        use crate::project::{MediaRef, TrackKind};

        let mut p = Project::new("t", 1920, 1080, 30.0);
        let m = p.add_media(MediaRef {
            id: 0, uri: "file:///x.mp4".into(), display_name: "x".into(),
            duration: Some(Ticks::from_secs(1.7)), fps: Some(30.0), width: Some(1920), height: Some(1080),
        });
        let tr = p.add_track("V1", TrackKind::Video);
        p.apply(Edit::InsertClip {
            track: tr, media: m, source_in: Ticks::ZERO, source_out: Ticks::from_secs(1.7),
            at: Ticks::ZERO, ripple: true,
        }).unwrap();
        let t = transcript(vec![
            w("hello", 0.0, 0.3, WordKind::Speech),
            w("uh", 0.3, 0.6, WordKind::Filler),
            w("world", 1.4, 1.7, WordKind::Speech),
        ], 1.7);
        let cuts = plan(&t, &DefragPolicy::default());
        let n = apply_plan_to_track(&mut p, tr, &cuts).unwrap();
        assert_eq!(n, cuts.len());
        let dur = p.duration();
        assert!(dur < Ticks::from_secs(1.7), "timeline should shrink, got {dur:?}");
        assert!(!p.track(tr).unwrap().clips.is_empty());
    }

    #[test]
    fn policy_can_disable_fillers() {
        let t = transcript(vec![w("um", 0.0, 0.4, WordKind::Filler)], 0.4);
        let mut p = DefragPolicy::default();
        p.remove_fillers = false;
        p.remove_dead_air = false;
        let cuts = plan(&t, &p);
        assert!(cuts.is_empty());
    }
}
