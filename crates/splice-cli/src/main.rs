//! `splice-cli` — the headless path through the editor's core.
//!
//! Subcommands:
//!   splice-cli filters                     list registered filter plug-ins
//!   splice-cli plan <transcript> [opts]    print the defragmenter plan (JSON)
//!   splice-cli defrag <media-uri> [opts]   transcribe -> plan -> apply -> report
//!   splice-cli project <file.json>         inspect a saved project
//!
//! `defrag` accepts a `json:<path>` transcript file, `cloud:<url>` (opt-in via
//! SPLICE_ASR_CLOUD=1), or a media path handled by local whisper.cpp
//! (SPLICE_WHISPER_MODEL, optional SPLICE_WHISPER_BIN).

mod provider;

use anyhow::{Context, Result};
use std::path::PathBuf;

use splice_core::asr::{AsrProvider, AsrRequest};
use splice_core::defrag::{self, DefragPolicy};
use splice_core::edit::Edit;
use splice_core::project::{MediaRef, Project, TrackKind};
use splice_core::time::Ticks;

const USAGE: &str = "\
splice-cli — headless splice tools

USAGE:
    splice-cli filters
    splice-cli plan <transcript.json> [--max-pause S] [--pad S] [--no-fillers] [--no-pauses] [--no-repeats] [--json]
    splice-cli defrag <media-uri> [--max-pause S] [--pad S] [--no-fillers] [--no-pauses] [--no-repeats]
    splice-cli project <project.json>

TRANSCRIPT URIS:
    json:<path>     read a Transcript JSON file
    cloud:<url>     opt-in cloud ASR (set SPLICE_ASR_CLOUD=1)
    <path>          local whisper.cpp (SPLICE_WHISPER_MODEL, optional SPLICE_WHISPER_BIN)
";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        print!("{USAGE}");
        return Ok(());
    }
    match args[0].as_str() {
        "filters" => cmd_filters(),
        "plan" => cmd_plan(&args[1..]),
        "defrag" => cmd_defrag(&args[1..]),
        "project" => cmd_project(&args[1..]),
        other => {
            eprintln!("unknown subcommand: {other}\n");
            print!("{USAGE}");
            std::process::exit(2);
        }
    }
}

fn cmd_filters() -> Result<()> {
    let reg = splice_filters::registry();
    println!("{:<28} {:<16} {}", "id", "name", "params");
    for d in reg.iter() {
        let names: Vec<String> = d.params.iter().map(|p| p.name.clone()).collect();
        println!("{:<28} {:<16} {}", d.id, d.name, names.join(", "));
    }
    Ok(())
}

/// Parse policy flags shared by `plan` and `defrag`.
fn parse_policy(args: &[String]) -> (DefragPolicy, bool) {
    let mut pol = DefragPolicy::default();
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--max-pause" => {
                if let Some(v) = args.get(i + 1) {
                    pol.max_pause_secs = v.parse().unwrap_or(pol.max_pause_secs);
                    i += 1;
                }
            }
            "--pad" => {
                if let Some(v) = args.get(i + 1) {
                    pol.padding_secs = v.parse().unwrap_or(pol.padding_secs);
                    i += 1;
                }
            }
            "--no-fillers" => pol.remove_fillers = false,
            "--no-pauses" => pol.remove_dead_air = false,
            "--no-repeats" => pol.remove_repetitions = false,
            "--json" => json = true,
            _ => {}
        }
        i += 1;
    }
    (pol, json)
}

fn cmd_plan(args: &[String]) -> Result<()> {
    let (policy, json) = parse_policy(args);
    let uri = args
        .iter()
        .find(|a| a.starts_with("json:") || a.ends_with(".json"))
        .context("usage: splice-cli plan <transcript.json>")?;
    let provider = provider::select(uri).map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let transcript = provider
        .transcribe(&AsrRequest { media_uri: uri.clone(), language: None, word_timestamps: true })
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let cuts = defrag::plan(&transcript, &policy);
    let report = defrag::report(&transcript, &cuts);
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", report.summarize());
        for c in &report.cuts {
            println!("  {:?}  [{:.3}s → {:.3}s]  {}", c.kind, c.span.start.as_secs(), c.span.end.as_secs(), c.reason);
        }
    }
    Ok(())
}

/// The first argument that is not a flag and not the value of a flag.
fn first_positional(args: &[String]) -> Option<&String> {
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "--max-pause" | "--pad" => i += 2,
            "--no-fillers" | "--no-pauses" | "--no-repeats" | "--json" => i += 1,
            _ if a.starts_with("--") => i += 1,
            _ => return Some(a),
        }
    }
    None
}

fn cmd_defrag(args: &[String]) -> Result<()> {
    let (policy, _json) = parse_policy(args);
    let uri = first_positional(args).context("usage: splice-cli defrag <media-uri>")?;

    let provider = provider::select(uri).map_err(|e| anyhow::anyhow!(e.to_string()))?;
    eprintln!("transcribing via {} (local={})…", provider.name(), provider.is_local());
    let transcript = provider
        .transcribe(&AsrRequest { media_uri: uri.clone(), language: None, word_timestamps: true })
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let total = transcript
        .audio_duration
        .or_else(|| transcript.words.iter().map(|w| w.end).max())
        .unwrap_or(Ticks::ZERO);

    // Build the one-clip project the planner applies to.
    let mut project = Project::new("defrag", 1920, 1080, 30.0);
    let media = project.add_media(MediaRef {
        id: 0,
        uri: uri.clone(),
        display_name: uri.rsplit('/').next().unwrap_or(uri).to_string(),
        duration: Some(total),
        fps: Some(30.0),
        width: Some(1920),
        height: Some(1080),
    });
    let track = project.add_track("V1", TrackKind::Video);
    project.apply(Edit::InsertClip {
        track,
        media,
        source_in: Ticks::ZERO,
        source_out: total,
        at: Ticks::ZERO,
        ripple: true,
    })?;

    let cuts = defrag::plan(&transcript, &policy);
    let report = defrag::report(&transcript, &cuts);
    let applied = defrag::apply_plan_to_track(&mut project, track, &cuts)?;

    println!("{}", report.summarize());
    println!("applied {applied} cuts; timeline {} → {}", report.original_duration, project.duration());
    for c in &report.cuts {
        println!(
            "  {:?}  [{:.3}s → {:.3}s]  {}",
            c.kind,
            c.span.start.as_secs(),
            c.span.end.as_secs(),
            c.reason
        );
    }
    println!("remaining clips:");
    for c in &project.track(track).expect("track").clips {
        println!(
            "  clip {}  [{:.3}s → {:.3}s]  source {:.3}s..{:.3}s",
            c.id,
            c.start.as_secs(),
            c.end().as_secs(),
            c.source_in.as_secs(),
            c.source_out.as_secs()
        );
    }
    Ok(())
}

fn cmd_project(args: &[String]) -> Result<()> {
    let path = args.first().context("usage: splice-cli project <project.json>")?;
    let raw = std::fs::read_to_string(PathBuf::from(path)).with_context(|| format!("reading {path}"))?;
    let p: Project = serde_json::from_str(&raw)?;
    println!("project: {} ({}×{} @ {:.3} fps)", p.name, p.width, p.height, p.fps);
    println!("duration: {}", p.duration());
    for t in &p.tracks {
        println!("track {} [{}] {}", t.name, match t.kind { TrackKind::Video => "video", TrackKind::Audio => "audio" }, if t.muted { "(muted)" } else { "" });
        for c in &t.clips {
            println!("  clip {}  {}  span {}..{}  source {}..{}", c.id, if c.enabled { "on" } else { "off" }, c.start, c.end(), c.source_in, c.source_out);
            if c.mask.is_some() {
                println!("    mask: {:?}", c.mask.as_ref().unwrap().shape);
            }
            for f in &c.filters {
                println!("    filter {} {} ({} params)", f.filter, if f.enabled { "enabled" } else { "disabled" }, f.values.len());
            }
        }
    }
    Ok(())
}
