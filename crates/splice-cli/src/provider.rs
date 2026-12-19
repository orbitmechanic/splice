//! ASR provider selection for the CLI: local-first (whisper.cpp) with an
//! opt-in cloud provider and a JSON file provider for tests.
//!
//! `splice-core` only knows the `AsrProvider` trait; everything that spawns a
//! process or does HTTP lives here, at the edge.

use std::path::Path;
use std::process::Command;

use splice_core::asr::{AsrError, AsrProvider, AsrRequest, Transcript};

/// Reads a transcript from a JSON file previously produced by any provider.
/// Schema: the `Transcript` serialization (`splice-core::asr::Transcript`).
pub struct JsonFileProvider;

impl AsrProvider for JsonFileProvider {
    fn name(&self) -> &str {
        "json-file"
    }

    fn is_local(&self) -> bool {
        true
    }

    fn transcribe(&self, request: &AsrRequest) -> Result<Transcript, AsrError> {
        let path = request.media_uri.strip_prefix("json:").unwrap_or(&request.media_uri);
        let data = std::fs::read_to_string(path).map_err(|e| AsrError {
            provider: self.name().into(),
            message: format!("reading {path}: {e}"),
        })?;
        serde_json::from_str(&data).map_err(|e| AsrError {
            provider: self.name().into(),
            message: format!("parsing {path}: {e}"),
        })
    }
}

/// Local whisper.cpp provider: shells out to `whisper-cli` (or `main`) with
/// word-level JSON output, then parses the `transcription` array.
pub struct WhisperCppProvider {
    /// Path to the whisper.cpp binary.
    pub bin: String,
    /// Path to the ggml model file.
    pub model: String,
}

impl WhisperCppProvider {
    pub fn new(bin: impl Into<String>, model: impl Into<String>) -> Self {
        WhisperCppProvider { bin: bin.into(), model: model.into() }
    }

    /// Locate the binary and model from the environment, if present.
    pub fn from_env() -> Result<Self, AsrError> {
        let bin = std::env::var("SPLICE_WHISPER_BIN").unwrap_or_else(|_| "whisper-cli".into());
        let model = std::env::var("SPLICE_WHISPER_MODEL").map_err(|_| AsrError {
            provider: "whisper.cpp".into(),
            message: "SPLICE_WHISPER_MODEL is not set (path to a ggml model)".into(),
        })?;
        Ok(WhisperCppProvider::new(bin, model))
    }
}

impl AsrProvider for WhisperCppProvider {
    fn name(&self) -> &str {
        "whisper.cpp"
    }

    fn is_local(&self) -> bool {
        true
    }

    fn transcribe(&self, request: &AsrRequest) -> Result<Transcript, AsrError> {
        let src = request.media_uri.strip_prefix("file://").unwrap_or(&request.media_uri);
        let out_base = std::env::temp_dir().join(format!("splice-asr-{}", std::process::id()));
        let out_json = out_base.with_extension("json");
        let mut cmd = Command::new(&self.bin);
        cmd.arg("-m").arg(&self.model)
            .arg("-f").arg(src)
            .arg("-oj").arg("-of").arg(&out_base)
            .arg("-ml").arg("1") // one segment per line -> word-level timing
            .arg("-sow"); // split on word boundaries
        if let Some(lang) = &request.language {
            cmd.arg("-l").arg(lang);
        }
        let out = cmd.output().map_err(|e| AsrError {
            provider: self.name().into(),
            message: format!("spawning {}: {e}", self.bin),
        })?;
        if !out.status.success() {
            return Err(AsrError {
                provider: self.name().into(),
                message: format!("{} failed: {}", self.bin, String::from_utf8_lossy(&out.stderr)),
            });
        }
        let raw = std::fs::read_to_string(&out_json).map_err(|e| AsrError {
            provider: self.name().into(),
            message: format!("reading whisper output {}: {e}", out_json.display()),
        })?;
        let _ = std::fs::remove_file(&out_json);
        parse_whisper_json(&raw).map_err(|e| AsrError { provider: self.name().into(), message: e })
    }
}

/// Parse whisper.cpp `-oj` JSON into a `Transcript`, marking known fillers.
fn parse_whisper_json(raw: &str) -> Result<Transcript, String> {
    let v: serde_json::Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    let mut t = Transcript::new("en", "whisper.cpp", true);
    let segs = v.get("transcription").and_then(|x| x.as_array()).ok_or("missing `transcription` array")?;
    for seg in segs {
        let offs = seg.get("offsets").and_then(|x| x.as_object());
        let start_ms = offs.and_then(|o| o.get("from")).and_then(|x| x.as_i64()).unwrap_or(0);
        let end_ms = offs.and_then(|o| o.get("to")).and_then(|x| x.as_i64()).unwrap_or(start_ms);
        let text = seg.get("text").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
        if text.is_empty() {
            continue;
        }
        let kind = if splice_core::defrag::default_filler_words().iter().any(|f| f == &splice_core::defrag::normalize_token(&text)) {
            splice_core::asr::WordKind::Filler
        } else {
            splice_core::asr::WordKind::Speech
        };
        t.words.push(splice_core::asr::Word {
            text,
            start: splice_core::time::Ticks::from_millis(start_ms),
            end: splice_core::time::Ticks::from_millis(end_ms),
            kind,
            confidence: None,
        });
    }
    if let Some(dur) = v.get("audio_duration").and_then(|x| x.as_f64()) {
        t.audio_duration = Some(splice_core::time::Ticks::from_secs(dur));
    }
    Ok(t)
}

/// Cloud provider: opt-in only, via `SPLICE_ASR_CLOUD=1`. The request is the
/// same JSON as `JsonFileProvider` expects, posted to `SPLICE_ASR_CLOUD_URL`.
/// Kept deliberately minimal; not used unless explicitly selected.
pub struct CloudProvider {
    pub endpoint: String,
}

impl AsrProvider for CloudProvider {
    fn name(&self) -> &str {
        "cloud"
    }

    fn is_local(&self) -> bool {
        false
    }

    fn transcribe(&self, request: &AsrRequest) -> Result<Transcript, AsrError> {
        // Implementation note: uses `curl` to avoid pulling in a TLS stack;
        // swap for reqwest when the editor ships a settings screen.
        let body = serde_json::to_string(request).map_err(|e| AsrError { provider: self.name().into(), message: e.to_string() })?;
        let out = Command::new("curl")
            .args(["-sS", "-m", "120", "-X", "POST", "-H", "Content-Type: application/json", "-d", &body, &self.endpoint])
            .output()
            .map_err(|e| AsrError { provider: self.name().into(), message: format!("spawning curl: {e}") })?;
        if !out.status.success() {
            return Err(AsrError { provider: self.name().into(), message: String::from_utf8_lossy(&out.stderr).into() });
        }
        serde_json::from_slice(&out.stdout).map_err(|e| AsrError { provider: self.name().into(), message: e.to_string() })
    }
}

/// Choose a provider from the request URI prefix:
///   `json:<path>`   -> JsonFileProvider
///   `cloud:<url>`   -> CloudProvider (requires SPLICE_ASR_CLOUD=1)
///   anything else   -> WhisperCppProvider::from_env()
pub fn select(media_uri: &str) -> Result<Box<dyn AsrProvider>, AsrError> {
    if media_uri.starts_with("json:") {
        return Ok(Box::new(JsonFileProvider));
    }
    if let Some(url) = media_uri.strip_prefix("cloud:") {
        if std::env::var("SPLICE_ASR_CLOUD").as_deref() != Ok("1") {
            return Err(AsrError {
                provider: "cloud".into(),
                message: "cloud ASR is opt-in: set SPLICE_ASR_CLOUD=1 to enable".into(),
            });
        }
        return Ok(Box::new(CloudProvider { endpoint: url.to_string() }));
    }
    if !Path::new(media_uri.strip_prefix("file://").unwrap_or(media_uri)).exists() {
        return Err(AsrError { provider: "whisper.cpp".into(), message: format!("no such file: {media_uri}") });
    }
    WhisperCppProvider::from_env().map(|p| Box::new(p) as Box<dyn AsrProvider>)
}

#[cfg(test)]
mod tests {
    use super::*;
    use splice_core::asr::WordKind;

    #[test]
    fn json_provider_reads_transcript() {
        let mut t = Transcript::new("en", "test", true);
        t.words.push(splice_core::asr::Word {
            text: "um".into(),
            start: splice_core::time::Ticks::from_secs(0.0),
            end: splice_core::time::Ticks::from_secs(0.4),
            kind: WordKind::Filler,
            confidence: None,
        });
        let path = std::env::temp_dir().join("splice-cli-test-transcript.json");
        std::fs::write(&path, serde_json::to_string(&t).unwrap()).unwrap();
        let uri = format!("json:{}", path.display());
        let got = JsonFileProvider.transcribe(&AsrRequest { media_uri: uri, language: None, word_timestamps: true }).unwrap();
        assert_eq!(got.words.len(), 1);
        assert_eq!(got.words[0].text, "um");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn cloud_is_opt_in() {
        let prev = std::env::var("SPLICE_ASR_CLOUD").ok();
        unsafe { std::env::remove_var("SPLICE_ASR_CLOUD") };
        let e = match select("cloud:https://example.invalid/asr") {
            Ok(_) => panic!("cloud provider must not be selectable without opt-in"),
            Err(e) => e,
        };
        assert!(e.message.contains("opt-in"));
        if let Some(v) = prev { unsafe { std::env::set_var("SPLICE_ASR_CLOUD", v) } }
    }

    #[test]
    fn parses_whisper_json_offsets() {
        let raw = r#"{"transcription":[{"offsets":{"from":0,"to":300},"text":" so"},{"offsets":{"from":300,"to":600},"text":" um"}]}"#;
        let t = parse_whisper_json(raw).unwrap();
        assert_eq!(t.words.len(), 2);
        assert_eq!(t.words[1].kind, WordKind::Filler);
        assert_eq!(t.words[1].start.as_millis(), 300);
    }
}
