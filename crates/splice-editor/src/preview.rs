//! Preview pipeline: decode -> filter -> composite -> texture.
//!
//! The Bevy side never touches ffmpeg directly. `build_request` turns the
//! playhead into a `PreviewRequest` (one layer per visible video clip, with
//! its resolved filter map and mask); a worker thread decodes the layers,
//! runs the CPU filter passes, composites masked layers and ships back an
//! RGBA buffer that the Bevy system writes into the preview texture.

use std::collections::{BTreeMap, HashMap};
use std::sync::mpsc::{Receiver, Sender};

use splice_core::filter::{FilterInstance, FilterRegistry};
use splice_core::mask::Mask;
use splice_core::project::{Project, TrackKind};
use splice_core::time::Ticks;
use splice_decode::{Frame, FrameStream};

#[derive(Clone)]
pub struct PreviewLayer {
    pub uri: String,
    pub source_secs: f64,
    /// Filter id + resolved parameter map, in chain order.
    pub filters: Vec<(String, BTreeMap<String, f32>)>,
    pub mask: Option<Mask>,
}

pub struct PreviewRequest {
    pub time: Ticks,
    pub width: u32,
    pub height: u32,
    pub layers: Vec<PreviewLayer>,
}

pub struct PreviewResponse {
    pub time: Ticks,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Build the layer stack for `time` from the project (bottom track first).
pub fn build_request(project: &Project, time: Ticks, width: u32, height: u32, reg: &FilterRegistry) -> PreviewRequest {
    let mut layers = Vec::new();
    for track in &project.tracks {
        if track.kind != TrackKind::Video || track.muted {
            continue;
        }
        for clip in &track.clips {
            if !clip.enabled {
                continue;
            }
            let Some(src) = clip.source_at(time) else { continue };
            let Some(media) = project.media(clip.media) else { continue };
            let filters = clip
                .filters
                .iter()
                .filter(|f| f.enabled)
                .filter_map(|f| reg.get(&f.filter).map(|d| (f.filter.clone(), f.resolved(d))))
                .collect();
            layers.push(PreviewLayer {
                uri: media.uri.clone(),
                source_secs: src.as_secs(),
                filters,
                mask: clip.mask.clone(),
            });
        }
    }
    PreviewRequest { time, width, height, layers }
}

/// The blocking worker loop. Owns ffmpeg child processes via `FrameStream`.
pub fn run_worker(rx: Receiver<PreviewRequest>, tx: Sender<PreviewResponse>) {
    let mut decoders: HashMap<String, LayerDecoder> = HashMap::new();
    while let Ok(mut req) = rx.recv() {
        // Drop stale requests: only the newest one matters.
        while let Ok(newer) = rx.try_recv() {
            req = newer;
        }
        let rgba = render(&mut decoders, &req);
        if tx
            .send(PreviewResponse { time: req.time, width: req.width, height: req.height, rgba })
            .is_err()
        {
            break;
        }
    }
}

fn render(decoders: &mut HashMap<String, LayerDecoder>, req: &PreviewRequest) -> Vec<u8> {
    let (w, h) = (req.width, req.height);
    let mut out = vec![0u8; (w * h * 4) as usize];
    for px in out.chunks_exact_mut(4) {
        px[3] = 255;
    }

    for layer in &req.layers {
        let dec = decoders
            .entry(layer.uri.clone())
            .or_insert_with(|| LayerDecoder::new(layer.uri.clone()));
        let Ok(mut frame) = dec.frame_at(layer.source_secs, w, h) else { continue };
        apply_filters(&layer.filters, &mut frame.rgba, w, h, req.time.as_secs() as f32);
        composite(&mut out, &frame.rgba, w, h, layer.mask.as_ref());
    }
    out
}

/// Alpha-composite `src` over `dst` using the mask coverage as alpha.
fn composite(dst: &mut [u8], src: &[u8], w: u32, h: u32, mask: Option<&Mask>) {
    let wf = w as f32;
    let hf = h as f32;
    for y in 0..h {
        let v = (y as f32 + 0.5) / hf;
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let a = match mask {
                Some(m) => m.alpha_at((x as f32 + 0.5) / wf, v),
                None => 1.0,
            };
            if a <= 0.0 {
                continue;
            }
            if a >= 1.0 {
                dst[i..i + 3].copy_from_slice(&src[i..i + 3]);
            } else {
                for c in 0..3 {
                    let s = src[i + c] as f32 * a;
                    let d = dst[i + c] as f32 * (1.0 - a);
                    dst[i + c] = (s + d).clamp(0.0, 255.0) as u8;
                }
            }
            dst[i + 3] = 255;
        }
    }
}

/// Run the CPU reference passes for a layer's filter chain over an RGBA buffer.
/// Neighbourhood filters (gaussian) are skipped here - the GPU path owns them.
fn apply_filters(filters: &[(String, BTreeMap<String, f32>)], rgba: &mut [u8], w: u32, h: u32, time: f32) {
    let aspect = w as f32 / h as f32;
    let wf = w as f32;
    let hf = h as f32;
    for (id, map) in filters {
        if id == splice_filters::GAUSSIAN_ID {
            continue;
        }
        let inst = FilterInstance { id: 0, filter: id.clone(), enabled: true, values: BTreeMap::new() };
        for y in 0..h {
            let v = (y as f32 + 0.5) / hf;
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let rgb = [rgba[i] as f32 / 255.0, rgba[i + 1] as f32 / 255.0, rgba[i + 2] as f32 / 255.0];
                let out = splice_filters::cpu::apply(&inst, rgb, [(x as f32 + 0.5) / wf, v], aspect, time, map);
                rgba[i] = (out[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                rgba[i + 1] = (out[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                rgba[i + 2] = (out[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
        }
    }
}

/// Keeps one ffmpeg stream warm per media URI so playback reads sequentially
/// instead of re-seeking on every frame.
struct LayerDecoder {
    uri: String,
    stream: Option<FrameStream>,
    stream_t0: f64,
    fps: f64,
    next_index: u64,
    size: (u32, u32),
}

impl LayerDecoder {
    fn new(uri: String) -> LayerDecoder {
        LayerDecoder { uri, stream: None, stream_t0: 0.0, fps: 30.0, next_index: 0, size: (0, 0) }
    }

    fn frame_at(&mut self, t: f64, w: u32, h: u32) -> Result<Frame, splice_decode::DecodeError> {
        let path = self.uri.strip_prefix("file://").unwrap_or(&self.uri).to_string();
        if self.stream.is_none() || self.size != (w, h) {
            let info = splice_decode::probe(&path)?;
            self.fps = info.fps.unwrap_or(30.0);
            self.size = (w, h);
            self.stream = None;
        }
        let cur_t = self.stream_t0 + self.next_index as f64 / self.fps;
        let reuse = self.stream.is_some() && (cur_t - t).abs() <= 0.35 && t >= self.stream_t0 - 1e-3;
        if !reuse {
            self.stream = Some(FrameStream::open(&path, t, Some(w), Some(h))?);
            self.stream_t0 = t;
            self.next_index = 0;
        }
        let mut tries = 0;
        loop {
            let cur = self.stream_t0 + self.next_index as f64 / self.fps;
            let stream = self.stream.as_mut().expect("stream opened");
            match stream.next_frame() {
                Ok(Some(frame)) => {
                    self.next_index += 1;
                    if cur + 0.5 / self.fps >= t || tries > 90 {
                        return Ok(frame);
                    }
                }
                Ok(None) => return Err(splice_decode::DecodeError::EmptyFrame),
                Err(e) => {
                    // stream died mid-read: reopen at the requested time once
                    if tries == 0 {
                        self.stream = Some(FrameStream::open(&path, t, Some(w), Some(h))?);
                        self.stream_t0 = t;
                        self.next_index = 0;
                        tries = 1;
                        continue;
                    }
                    return Err(e);
                }
            }
            tries += 1;
        }
    }
}
