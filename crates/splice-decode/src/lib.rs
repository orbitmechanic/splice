//! Media decoding for the preview.
//!
//! `splice-core` knows nothing about video codecs. This crate is the edge:
//! it shells out to `ffmpeg`, which decodes to raw `rgba8` frames on stdout.
//! The reader is a pull-based iterator (`Decoder::frame_at` / `next_frame`),
//! so the Bevy side can hold one decoder per visible clip and ask for the
//! frame under the playhead, or stream sequentially during playback.
//!
//! Two access patterns:
//!   * [`Decoder::frame_at`] — seek to a time (accurate), decode one frame.
//!   * [`Decoder::open_stream`] + [`FrameStream::next_frame`] — sequential
//!     playback from a time, letting ffmpeg keep its decoder warm.
//!
//! Frame pixel format is always `rgba8`, size = the source's native size
//! unless `scale` is given (e.g. a small thumbnail for the timeline).

pub mod probe;

use std::io::{BufReader, Read};
use std::process::{Child, ChildStdout, Command, Stdio};

pub use probe::{probe, MediaInfo};

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("ffmpeg not found: {0}")]
    FfmpegMissing(String),
    #[error("ffprobe failed: {0}")]
    Probe(String),
    #[error("ffmpeg failed: {0}")]
    Ffmpeg(String),
    #[error("short read: wanted {wanted} bytes, got {got}")]
    ShortRead { wanted: usize, got: usize },
    #[error("empty frame")]
    EmptyFrame,
}

/// A decoded RGBA frame.
#[derive(Debug, Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes, top-left origin, RGBA8 straight alpha.
    pub rgba: Vec<u8>,
}

impl Frame {
    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }
}

/// One ffmpeg invocation that writes raw rgba8 frames to stdout.
pub struct FrameStream {
    child: Child,
    pub width: u32,
    pub height: u32,
    /// sequential index of the next frame this stream will yield
    pub index: u64,
    stdout: BufReader<ChildStdout>,
}

impl FrameStream {
    /// Spawn ffmpeg to decode from `start_secs` (accurate seek before input),
    /// scaling to `width`x`height` if given.
    pub fn open(uri: &str, start_secs: f64, width: Option<u32>, height: Option<u32>) -> Result<FrameStream, DecodeError> {
        let path = uri.strip_prefix("file://").unwrap_or(uri);
        let (w, h) = probe(path)?.frame_size(width, height);
        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
        if start_secs > 0.0 {
            cmd.args(["-ss", &format!("{start_secs:.3}")]);
        }
        cmd.args(["-i", path, "-an", "-sn"]);
        cmd.args(["-vf", &format!("scale={w}:{h}:flags=fast_bilinear")]);
        cmd.args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"]);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| DecodeError::FfmpegMissing(e.to_string()))?;
        let stdout = child.stdout.take().ok_or_else(|| DecodeError::Ffmpeg("no stdout".into()))?;
        Ok(FrameStream {
            child,
            width: w,
            height: h,
            index: 0,
            stdout: BufReader::with_capacity(w as usize * h as usize * 4, stdout),
        })
    }

    pub fn frame_bytes(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }

    /// Read the next frame, or `None` at end of stream.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, DecodeError> {
        let n = self.frame_bytes();
        let mut buf = vec![0u8; n];
        let mut got = 0usize;
        while got < n {
            let r = self.stdout.read(&mut buf[got..]).map_err(|e| DecodeError::Ffmpeg(e.to_string()))?;
            if r == 0 {
                if got == 0 {
                    return Ok(None);
                }
                return Err(DecodeError::ShortRead { wanted: n, got });
            }
            got += r;
        }
        self.index += 1;
        Ok(Some(Frame { width: self.width, height: self.height, rgba: buf }))
    }
}

impl Drop for FrameStream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One-shot: decode the single frame at `time_secs` from `uri`.
pub fn frame_at(uri: &str, time_secs: f64, width: Option<u32>, height: Option<u32>) -> Result<Frame, DecodeError> {
    let mut s = FrameStream::open(uri, time_secs, width, height)?;
    s.next_frame()?.ok_or(DecodeError::EmptyFrame)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo() -> String {
        format!("{}/../../assets/demo-talking-head.mp4", env!("CARGO_MANIFEST_DIR"))
    }

    #[test]
    fn probe_reports_size_and_duration() {
        let info = probe(&demo()).expect("probe demo clip");
        assert_eq!(info.width, Some(960));
        assert_eq!(info.height, Some(540));
        assert!((info.duration_secs.unwrap_or(0.0) - 30.0).abs() < 0.5);
        assert!((info.fps.unwrap_or(0.0) - 30.0).abs() < 0.1);
    }

    #[test]
    fn frame_at_returns_requested_size() {
        let f = frame_at(&demo(), 1.0, Some(160), Some(90)).unwrap();
        assert_eq!((f.width, f.height), (160, 90));
        assert_eq!(f.rgba.len(), 160 * 90 * 4);
        // not all zero / not all identical: it's a real picture
        assert!(f.rgba.iter().any(|&b| b != f.rgba[0]));
    }

    #[test]
    fn different_times_give_different_frames() {
        let a = frame_at(&demo(), 0.5, Some(160), Some(90)).unwrap();
        let b = frame_at(&demo(), 2.5, Some(160), Some(90)).unwrap();
        assert_ne!(a.rgba, b.rgba);
    }

    #[test]
    fn stream_yields_sequential_frames() {
        let mut s = FrameStream::open(&demo(), 0.0, Some(64), Some(36)).unwrap();
        let mut frames = Vec::new();
        while let Some(f) = s.next_frame().unwrap() {
            frames.push(f);
            if frames.len() == 5 {
                break;
            }
        }
        assert_eq!(frames.len(), 5);
        // consecutive frames differ (the test pattern animates)
        assert_ne!(frames[0].rgba, frames[1].rgba);
    }

    #[test]
    fn missing_file_is_an_error() {
        assert!(probe("/nonexistent/nope.mp4").is_err());
    }
}
