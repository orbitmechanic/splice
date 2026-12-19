# splice

A Rust/Bevy non-linear video editor: timeline editing, picture-in-picture masks,
a filter plug-in architecture, and an **auto-defragmenter** that removes filler
words ("um", "ah") and dead air from talking-head footage.

Status: **milestone 1 — core model, filter plug-ins, Bevy editor shell, headless CLI.**

## Architecture

```
crates/
  splice-core     headless editing model (no I/O, no renderer)
    time.rs       Ticks (microseconds), Span
    project.rs    Project / Track / Clip / MediaRef
    edit.rs       Edit operations: insert (ripple/overwrite), split, delete range,
                  move, trim, mask, filters — the only way to mutate a Project
    mask.rs       Picture-in-picture masks (rect / rounded rect / ellipse, feather, rotation)
    filter.rs     Filter plug-in ABI: FilterDescriptor, FilterInstance, FilterRegistry
    asr.rs        AsrProvider trait + Transcript/Word (local whisper.cpp or cloud, opt-in)
    defrag.rs     Defragmenter planner: transcript + policy -> cuts -> ripple deletes
    export.rs     Exporter trait + NullExporter (validating stub; web export slots in here)
  splice-filters  built-in filter plug-ins (WGSL shaders + CPU reference passes)
    src/shaders/  color_grade, vignette, gaussian, film_grain, duotone (authored by DeepSeek)
    src/cpu.rs    CPU mirrors of every shader (headless/export path)
  splice-decode   ffmpeg/ffprobe wrapper: probe + pull RGBA frames (FrameStream, frame_at)
  splice-editor   Bevy 0.20 editor shell (top bar, preview stage, timeline, inspector)
  splice-cli      headless CLI: filters | plan | defrag | project
```

### Filter plug-in architecture

A filter is a `FilterDescriptor` (id, display name, ordered `ParamSpec`s,
WGSL source) registered in a `FilterRegistry`. A clip holds `FilterInstance`s
(descriptor id + parameter values). Two consumers read the same instance:

* the **GPU path** (Bevy) compiles the descriptor's WGSL, and
* the **CPU path** (`splice_filters::cpu`) mirrors it for headless export/tests.

`cargo test` runs naga over every WGSL module so a bad shader fails CI.

The WGSL was authored by DeepSeek (`deepseek-flash`) from
`docs/ai/2026-12-19-filter-shaders.prompt.md`; the full reply is checked in at
`docs/ai/2026-12-19-filter-shaders.reply.md`.

### Defragmenter

`defrag::plan(transcript, policy) -> Vec<Cut>` is pure. `Cut`s are disjoint
source-time ranges (filler words, repeated words, pauses longer than
`max_pause_secs`). `defrag::apply_plan_to_track` turns each cut into a ripple
`Edit::DeleteRange`, which closes the hole — that is the "defragment".

`AsrProvider` is the recognition boundary: the local provider (whisper.cpp) is
the default; a cloud provider is opt-in at the CLI/editor edge. `splice-core`
contains no process spawning or HTTP.

### Preview pipeline

`splice-editor/src/preview.rs` turns the playhead into a layer stack (bottom
track first: clip source time, resolved filter map, mask), a worker thread
decodes each layer through `splice-decode` (ffmpeg, one warm `FrameStream` per
media URI), runs the CPU filter passes, alpha-composites masked layers with
`Mask::alpha_at`, and ships an RGBA buffer that Bevy copies into the 640x360
preview texture (`ImageNode`). A demo clip at `assets/demo-talking-head.mp4`
(960x540, 30 s, H.264 test pattern) is what the shell opens.

Preview env vars (for headless checks): `SPLICE_SEEK=<secs>` start the playhead
at a time; `SPLICE_PLAY=1` start playing; `SPLICE_CAPTURE=<png>` save a frame
after ~1.5 s and exit.

### Web export

`Exporter` is the render boundary. v1 ships `NullExporter` (validates a project,
counts frames, writes nothing). The Bevy/ffmpeg exporter and the WASM/web
exporter both implement this trait, so nothing in `splice-core` changes.

## Run

```sh
cargo run -p splice-editor                       # the Bevy editor shell (demo project)
SPLICE_CAPTURE=$PWD/shots/shell.png cargo run -p splice-editor   # save one frame and exit

cargo run -p splice-cli -- filters               # list filter plug-ins
cargo run -p splice-cli -- plan fixtures/demo-transcript.json   # print the defrag plan
cargo run -p splice-cli -- defrag json:fixtures/demo-transcript.json   # plan + apply + report
cargo test                                       # 62 tests
```

Editor keys: `Space` play/pause, `D` auto-defragment the demo transcript,
`F2` screenshot to `./shots/`. Mouse: click a clip to select, click a filter row to toggle.

`defrag` accepts `json:<transcript.json>`, `cloud:<url>` (opt-in with
`SPLICE_ASR_CLOUD=1`), or a media path via local whisper.cpp
(`SPLICE_WHISPER_MODEL`, optional `SPLICE_WHISPER_BIN`).

## License

MIT
