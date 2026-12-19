//! `ffprobe` wrapper: width, height, fps, duration.

use std::process::Command;

use crate::DecodeError;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MediaInfo {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub duration_secs: Option<f64>,
    pub has_video: bool,
    pub has_audio: bool,
}

impl MediaInfo {
    /// Target frame size, clamping to the source if no explicit size is asked.
    pub fn frame_size(&self, want_w: Option<u32>, want_h: Option<u32>) -> (u32, u32) {
        let w = want_w.or(self.width).unwrap_or(640);
        let h = want_h.or(self.height).unwrap_or(360);
        (w.max(2) & !1, h.max(2) & !1)
    }
}

/// Run ffprobe on `path`.
pub fn probe(path: &str) -> Result<MediaInfo, DecodeError> {
    let out = Command::new("ffprobe")
        .args([
            "-v", "error",
            "-select_streams", "v:0",
            "-show_entries", "stream=width,height,r_frame_rate,codec_type:format=duration",
            "-of", "default=nw=1",
            path,
        ])
        .output()
        .map_err(|e| DecodeError::Probe(e.to_string()))?;
    if !out.status.success() {
        return Err(DecodeError::Probe(String::from_utf8_lossy(&out.stderr).into_owned()));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut info = MediaInfo { has_video: true, ..Default::default() };
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "width" => info.width = v.trim().parse().ok(),
            "height" => info.height = v.trim().parse().ok(),
            "r_frame_rate" => {
                if let Some((n, d)) = v.trim().split_once('/') {
                    let (n, d): (f64, f64) = (n.parse().unwrap_or(0.0), d.parse().unwrap_or(0.0));
                    if d > 0.0 {
                        info.fps = Some(n / d);
                    }
                }
            }
            "duration" => info.duration_secs = v.trim().parse().ok(),
            _ => {}
        }
    }
    if info.width.is_none() {
        info.has_video = false;
    }
    // audio stream presence: a second, cheap probe
    if let Ok(a) = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "a:0", "-show_entries", "stream=codec_type", "-of", "csv=p=0", path])
        .output()
    {
        info.has_audio = !String::from_utf8_lossy(&a.stdout).trim().is_empty();
    }
    Ok(info)
}
