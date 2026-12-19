//! Speech recognition boundary for the defragmenter.
//!
//! The defragmenter does not care *how* words were recognised: it consumes a
//! [`Transcript`] of timed [`Word`]s and plans cuts. Providers implement
//! [`AsrProvider`]; the local (whisper.cpp) provider is the default and a
//! cloud provider is opt-in, chosen at the CLI/editor boundary.
//!
//! Provider selection is deliberately outside this crate so `splice-core`
//! stays free of process spawning, HTTP, and file I/O.

use crate::time::Ticks;
use serde::{Deserialize, Serialize};

/// A recognised token with source-media timing (seconds since clip start).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub text: String,
    pub start: Ticks,
    pub end: Ticks,
    pub kind: WordKind,
    /// 0..1 recogniser confidence when the provider supplies one.
    pub confidence: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WordKind {
    /// Ordinary spoken content.
    Speech,
    /// Disfluency to remove: "um", "uh", "erm", "ah", stutters, repeated words.
    Filler,
    /// Explicit silence/pause marker emitted by some providers.
    Silence,
}

impl Word {
    pub fn is_filler(&self) -> bool {
        matches!(self.kind, WordKind::Filler)
    }

    pub fn duration(&self) -> Ticks {
        (self.end - self.start).max_zero()
    }
}

/// The complete recognition result for one audio stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transcript {
    /// All recognised tokens in time order.
    pub words: Vec<Word>,
    /// BCP-47 language tag the provider detected or was told (e.g. `en`).
    pub language: String,
    /// Identifier of the provider that produced this transcript.
    pub provider: String,
    /// Whether the provider was local (true) or remote (false).
    pub local: bool,
    /// Total duration of the audio stream, if known.
    pub audio_duration: Option<Ticks>,
}

impl Transcript {
    pub fn new(language: &str, provider: &str, local: bool) -> Transcript {
        Transcript {
            words: Vec::new(),
            language: language.to_string(),
            provider: provider.to_string(),
            local,
            audio_duration: None,
        }
    }

    /// Words in strict time order (stable sort keeps same-start tokens in order).
    pub fn sorted(&self) -> Vec<Word> {
        let mut v = self.words.clone();
        v.sort_by_key(|w| (w.start, w.end));
        v
    }

    /// The filler words in the transcript, in time order.
    pub fn fillers(&self) -> Vec<&Word> {
        let mut v: Vec<&Word> = self.words.iter().filter(|w| w.is_filler()).collect();
        v.sort_by_key(|w| w.start);
        v
    }

    /// Plain text of the non-filler words (what survives the defragmenter).
    pub fn clean_text(&self) -> String {
        self.words
            .iter()
            .filter(|w| !w.is_filler())
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// What the recogniser is asked to process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsrRequest {
    /// Local path or URI of the media to transcribe.
    pub media_uri: String,
    /// Optional BCP-47 language hint; `None` = auto-detect.
    pub language: Option<String>,
    /// Ask the provider for word-level timestamps (required by the planner).
    pub word_timestamps: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsrError {
    pub provider: String,
    pub message: String,
}

impl std::fmt::Display for AsrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.provider, self.message)
    }
}

impl std::error::Error for AsrError {}

/// Implemented by local (whisper.cpp) and cloud providers alike.
pub trait AsrProvider: Send + Sync {
    /// Short name for [`Transcript::provider`].
    fn name(&self) -> &str;

    /// Whether the provider runs entirely on this machine.
    fn is_local(&self) -> bool;

    /// Transcribe the requested media into timed words.
    fn transcribe(&self, request: &AsrRequest) -> Result<Transcript, AsrError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(text: &str, s: f64, e: f64, kind: WordKind) -> Word {
        Word {
            text: text.into(),
            start: Ticks::from_secs(s),
            end: Ticks::from_secs(e),
            kind,
            confidence: None,
        }
    }

    #[test]
    fn fillers_are_filtered_from_clean_text() {
        let t = Transcript {
            words: vec![
                w("so", 0.0, 0.2, WordKind::Speech),
                w("um", 0.2, 0.5, WordKind::Filler),
                w("this", 0.5, 0.8, WordKind::Speech),
                w("uh", 0.8, 1.0, WordKind::Filler),
                w("works", 1.0, 1.4, WordKind::Speech),
            ],
            language: "en".into(),
            provider: "test".into(),
            local: true,
            audio_duration: Some(Ticks::from_secs(1.5)),
        };
        assert_eq!(t.clean_text(), "so this works");
        assert_eq!(t.fillers().len(), 2);
    }

    #[test]
    fn sorted_orders_by_start() {
        let t = Transcript {
            words: vec![
                w("b", 1.0, 1.2, WordKind::Speech),
                w("a", 0.0, 0.2, WordKind::Speech),
            ],
            language: "en".into(),
            provider: "test".into(),
            local: true,
            audio_duration: None,
        };
        let s = t.sorted();
        assert_eq!(s[0].text, "a");
        assert_eq!(s[1].text, "b");
    }
}
