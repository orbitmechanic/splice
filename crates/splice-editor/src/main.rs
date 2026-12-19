//! splice editor shell (Bevy 0.20).
//!
//! Milestone 1: the shell that the rest of the editor will grow into.
//! It shows the project model live:
//!   * a top bar (project, fps, playhead time, transport, export stub),
//!   * a preview stage with a picture-in-picture mask overlay,
//!   * a track timeline with clip blocks,
//!   * an inspector listing the selected clip's filter chain.
//!
//! The demo project is built in code (no media decoding yet). Keys:
//!   Space  play / pause        D  auto-defragment (demo transcript)
//!   F2     screenshot to ./shots/editor.png
//!
//! Everything here is glue over `splice-core`: edits go through `Project::apply`,
//! never by mutating clips directly.

use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use bevy::text::FontSize;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};

mod preview;

use splice_core::asr::{Transcript, Word, WordKind};
use splice_core::defrag::{self, DefragPolicy};
use splice_core::edit::{Edit, EditResult};
use splice_core::export::{ExportSettings, Exporter, NullExporter};
use splice_core::filter::FilterInstance;
use splice_core::mask::Mask;
use splice_core::project::{Clip, MediaRef, Project, TrackKind};
use splice_core::time::Ticks;
use splice_core::Id;

/// Bevy's default window is 1280x720; the layout is designed for it.
const PANEL: Color = Color::srgb(0.10, 0.10, 0.12);
const PANEL_LIGHT: Color = Color::srgb(0.16, 0.16, 0.19);
const ACCENT: Color = Color::srgb(0.43, 0.29, 1.0);
const TEXT: Color = Color::srgb(0.90, 0.90, 0.93);
const TEXT_DIM: Color = Color::srgb(0.60, 0.60, 0.66);
const CLIP_A: Color = Color::srgb(0.25, 0.42, 0.75);
const CLIP_B: Color = Color::srgb(0.62, 0.36, 0.78);
const PLAYHEAD: Color = Color::srgb(1.0, 0.35, 0.45);

/// Resource: the live editor document plus transport state.
#[derive(Resource)]
struct EditorState {
    project: Project,
    playhead: Ticks,
    playing: bool,
    selected: Option<Id>,
    /// Version counter bumped whenever the timeline needs re-spawning.
    timeline_version: u64,
    status: String,
}

impl EditorState {
    fn demo() -> EditorState {
        let mut project = Project::new("splice demo", 1280, 720, 30.0);

        let asset = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/demo-talking-head.mp4");
        let media = project.add_media(MediaRef {
            id: 0,
            uri: format!("file://{asset}"),
            display_name: "demo-talking-head.mp4".into(),
            duration: Some(Ticks::from_secs(30.0)),
            fps: Some(30.0),
            width: Some(960),
            height: Some(540),
        });

        let v1 = project.add_track("V1 - main", TrackKind::Video);
        let v2 = project.add_track("V2 - pip", TrackKind::Video);

        let reg = splice_filters::registry();
        let main_clip = match project
            .apply(Edit::InsertClip {
                track: v1,
                media,
                source_in: Ticks::ZERO,
                source_out: Ticks::from_secs(30.0),
                at: Ticks::ZERO,
                ripple: true,
            })
            .unwrap()
        {
            EditResult::Clip(id) => id,
            _ => unreachable!(),
        };

        // Filter chain on the main clip: color grade + vignette, defaults.
        let mut chain: Vec<FilterInstance> = Vec::new();
        for id in [splice_filters::COLOR_GRADE_ID, splice_filters::VIGNETTE_ID] {
            let d = reg.get(id).expect("builtin filter registered");
            let mut inst = d.default_instance();
            inst.id = project.alloc_id();
            if id == splice_filters::COLOR_GRADE_ID {
                inst.values.insert("contrast".into(), 1.08);
                inst.values.insert("saturation".into(), 1.10);
            }
            chain.push(inst);
        }
        project.apply(Edit::SetFilters { clip: main_clip, filters: chain }).unwrap();

        // Picture-in-picture clip on V2 from 5s to 15s with a corner mask.
        let pip_clip = match project
            .apply(Edit::InsertClip {
                track: v2,
                media,
                source_in: Ticks::from_secs(5.0),
                source_out: Ticks::from_secs(15.0),
                at: Ticks::from_secs(5.0),
                ripple: true,
            })
            .unwrap()
        {
            EditResult::Clip(id) => id,
            _ => unreachable!(),
        };
        project
            .apply(Edit::SetMask { clip: pip_clip, mask: Some(Mask::pip_corner()) })
            .unwrap();

        let seek = std::env::var("SPLICE_SEEK")
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0);
        EditorState {
            project,
            playhead: Ticks::from_secs(seek),
            playing: std::env::var_os("SPLICE_PLAY").is_some(),
            selected: Some(main_clip),
            timeline_version: 0,
            status: "ready - Space to play, D to auto-defragment".into(),
        }
    }

    /// A fixed demo transcript for the talking-head clip: fillers, a repeated
    /// word and two long pauses, so the defragmenter has something to cut.
    fn demo_transcript() -> Transcript {
        let mut t = Transcript::new("en", "demo", true);
        t.audio_duration = Some(Ticks::from_secs(30.0));
        let w = |text: &str, s: f64, e: f64, kind: WordKind| Word {
            text: text.to_string(),
            start: Ticks::from_secs(s),
            end: Ticks::from_secs(e),
            kind,
            confidence: None,
        };
        t.words = vec![
            w("so", 0.20, 0.55, WordKind::Speech),
            w("today", 0.60, 1.10, WordKind::Speech),
            w("um", 1.30, 1.85, WordKind::Filler),
            w("we're", 2.10, 2.45, WordKind::Speech),
            w("going", 2.50, 2.90, WordKind::Speech),
            w("to", 2.95, 3.10, WordKind::Speech),
            w("to", 3.15, 3.40, WordKind::Speech),
            w("build", 3.45, 3.90, WordKind::Speech),
            w("a", 3.95, 4.05, WordKind::Speech),
            w("video", 4.10, 4.70, WordKind::Speech),
            w("editor", 4.75, 5.40, WordKind::Speech),
            w("uh", 8.90, 9.45, WordKind::Filler),
            w("from", 12.30, 12.60, WordKind::Speech),
            w("scratch", 12.65, 13.20, WordKind::Speech),
            w("hmm", 16.00, 16.40, WordKind::Filler),
            w("right", 20.50, 20.90, WordKind::Speech),
            w("here", 20.95, 21.30, WordKind::Speech),
        ];
        t
    }
}

#[derive(Component)]
struct PlayheadNode;

#[derive(Component)]
struct TimeText;

#[derive(Component)]
struct StatusText;

#[derive(Component)]
struct PlayButtonText;

#[derive(Component)]
struct TimelineArea;

#[derive(Component)]
struct InspectorList;

#[derive(Component)]
struct ClipBlock(Id);

#[derive(Component)]
struct FilterRow(Id);

#[derive(Component)]
struct PlayheadTicksText;

/// Channels to the preview worker thread.
#[derive(Resource)]
struct PreviewChannels {
    requests: Sender<preview::PreviewRequest>,
    responses: Mutex<Receiver<preview::PreviewResponse>>,
}

/// The RGBA texture the preview worker writes into.
#[derive(Resource)]
struct PreviewTexture {
    handle: Handle<Image>,
    width: u32,
    height: u32,
}

const PREVIEW_W: u32 = 640;
const PREVIEW_H: u32 = 360;

fn main() {
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "splice - editor".into(),
                resolution: (1280, 720).into(),
                ..default()
            }),
            ..default()
        }))
        .insert_resource(EditorState::demo())
        .add_systems(Startup, (setup, spawn_preview_worker))
        .add_systems(
            Update,
            (
                advance_playhead,
                sync_playhead_ui,
                rebuild_timeline,
                rebuild_inspector,
                keyboard,
                update_play_button,
                update_status,
                preview_request,
                preview_apply,
                capture_session,
            ),
        )
        .run();
}

fn setup(mut commands: Commands, state: Res<EditorState>, mut images: ResMut<Assets<Image>>) {
    commands.spawn(Camera2d);
    let mut pending_preview: Option<Handle<Image>> = None;

    // Root column.
    commands
        .spawn(Node {
            width: percent(100),
            height: percent(100),
            flex_direction: FlexDirection::Column,
            ..default()
        })
        .with_children(|root| {
            // ---- top bar ----
            root.spawn((
                Node {
                    width: percent(100),
                    height: px(44),
                    padding: UiRect::horizontal(px(14)),
                    align_items: AlignItems::Center,
                    column_gap: px(14),
                    ..default()
                },
                BackgroundColor(PANEL_LIGHT),
            ))
            .with_children(|bar| {
                bar.spawn((
                    Text::new("splice"),
                    TextFont { font_size: FontSize::Px(20.0), weight: FontWeight::BOLD, ..default() },
                    TextColor(ACCENT),
                ));
                bar.spawn((
                    Text::new(format!(
                        "{}  |  {}x{} @ {:.0} fps",
                        state.project.name, state.project.width, state.project.height, state.project.fps
                    )),
                    TextFont { font_size: FontSize::Px(13.0), ..default() },
                    TextColor(TEXT_DIM),
                ));
                bar.spawn(Node { flex_grow: 1.0, ..default() });
                bar.spawn((
                    Text::new("00:00.000"),
                    TimeText,
                    TextFont { font_size: FontSize::Px(16.0), ..default() },
                    TextColor(TEXT),
                ));
                bar.spawn((
                    Text::new("> Play"),
                    PlayButtonText,
                    TextFont { font_size: FontSize::Px(14.0), ..default() },
                    TextColor(TEXT),
                    BackgroundColor(PANEL),
                    Node {
                        padding: UiRect { left: px(10), right: px(10), top: px(4), bottom: px(4) },
                        border_radius: BorderRadius::all(px(5)),
                        ..default()
                    },
                ))
                .observe(on_play_click);
                bar.spawn((
                    Text::new(">> Defragment"),
                    TextFont { font_size: FontSize::Px(14.0), ..default() },
                    TextColor(TEXT),
                    BackgroundColor(PANEL),
                    Node {
                        padding: UiRect { left: px(10), right: px(10), top: px(4), bottom: px(4) },
                        border_radius: BorderRadius::all(px(5)),
                        ..default()
                    },
                ))
                .observe(on_defrag_click);
                bar.spawn((
                    Text::new("Export"),
                    TextFont { font_size: FontSize::Px(14.0), ..default() },
                    TextColor(TEXT),
                    BackgroundColor(PANEL),
                    Node {
                        padding: UiRect { left: px(10), right: px(10), top: px(4), bottom: px(4) },
                        border_radius: BorderRadius::all(px(5)),
                        ..default()
                    },
                ))
                .observe(on_export_click);
            });

            // ---- middle row: preview + inspector ----
            root.spawn(Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_direction: FlexDirection::Row,
                column_gap: px(1),
                ..default()
            })
            .with_children(|mid| {
                // preview stage
                mid.spawn((
                    Node {
                        flex_grow: 1.0,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::Center,
                        ..default()
                    },
                    BackgroundColor(Color::srgb(0.03, 0.03, 0.04)),
                ))
                .with_children(|stage| {
                    stage
                        .spawn((
                            Node {
                                width: px(640),
                                height: px(360),
                                border: UiRect::all(px(1)),
                                ..default()
                            },
                            BackgroundColor(Color::srgb(0.12, 0.14, 0.20)),
                            BorderColor::all(Color::srgb(0.30, 0.32, 0.40)),
                        ))
                        .with_children(|frame| {
                            // the decoded preview picture (texture filled by the worker thread)
                            let mut img = Image::new_fill(
                                Extent3d { width: PREVIEW_W, height: PREVIEW_H, depth_or_array_layers: 1 },
                                TextureDimension::D2,
                                &[0, 0, 0, 255],
                                TextureFormat::Rgba8UnormSrgb,
                                RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
                            );
                            img.data = Some(vec![0u8; (PREVIEW_W * PREVIEW_H * 4) as usize]);
                            let handle = images.add(img);
                            pending_preview = Some(handle.clone());

                            frame.spawn((
                                ImageNode::new(handle),
                                Node {
                                    position_type: PositionType::Absolute,
                                    left: px(0),
                                    top: px(0),
                                    width: percent(100),
                                    height: percent(100),
                                    ..default()
                                },
                            ));

                            // PiP mask outline: where the masked layer lands (composited into the picture).
                            let m = Mask::pip_corner();
                            frame.spawn((
                                Node {
                                    position_type: PositionType::Absolute,
                                    left: percent(m.x * 100.0),
                                    top: percent(m.y * 100.0),
                                    width: percent(m.w * 100.0),
                                    height: percent(m.h * 100.0),
                                    border: UiRect::all(px(2)),
                                    border_radius: BorderRadius::all(px(10)),
                                    ..default()
                                },
                                BackgroundColor(Color::NONE),
                                BorderColor::all(ACCENT),
                            ));

                            // playhead readout over the stage
                            frame.spawn((
                                Text::new("00:00.000"),
                                PlayheadTicksText,
                                TextFont { font_size: FontSize::Px(12.0), ..default() },
                                TextColor(TEXT_DIM),
                                Node {
                                    position_type: PositionType::Absolute,
                                    left: px(16),
                                    bottom: px(10),
                                    ..default()
                                },
                            ));
                        });
                });

                // inspector
                mid.spawn((
                    Node {
                        width: px(280),
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(12)),
                        row_gap: px(8),
                        ..default()
                    },
                    BackgroundColor(PANEL),
                ))
                .with_children(|insp| {
                    insp.spawn((
                        Text::new("INSPECTOR"),
                        TextFont { font_size: FontSize::Px(12.0), ..default() },
                        TextColor(TEXT_DIM),
                    ));
                    insp.spawn((
                        Text::new("Filters on selected clip"),
                        TextFont { font_size: FontSize::Px(15.0), ..default() },
                        TextColor(TEXT),
                    ));
                    insp.spawn((
                        Node {
                            flex_direction: FlexDirection::Column,
                            row_gap: px(6),
                            width: percent(100),
                            ..default()
                        },
                        InspectorList,
                    ));
                });
            });

            // ---- timeline ----
            root.spawn((
                Node {
                    width: percent(100),
                    height: px(210),
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::all(px(10)),
                    row_gap: px(6),
                    ..default()
                },
                BackgroundColor(PANEL),
            ))
            .with_children(|tl| {
                tl.spawn((
                    Text::new("TIMELINE"),
                    TextFont { font_size: FontSize::Px(12.0), ..default() },
                    TextColor(TEXT_DIM),
                ));
                tl.spawn((
                    Node {
                        width: percent(100),
                        flex_grow: 1.0,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(4),
                        ..default()
                    },
                    TimelineArea,
                ));
            });

            // ---- status bar ----
            root.spawn((
                Node {
                    width: percent(100),
                    height: px(26),
                    padding: UiRect::horizontal(px(12)),
                    align_items: AlignItems::Center,
                    ..default()
                },
                BackgroundColor(PANEL_LIGHT),
            ))
            .with_children(|bar| {
                bar.spawn((
                    Text::new(""),
                    StatusText,
                    TextFont { font_size: FontSize::Px(12.0), ..default() },
                    TextColor(TEXT_DIM),
                ));
            });
        });
    if let Some(handle) = pending_preview {
        commands.insert_resource(PreviewTexture { handle, width: PREVIEW_W, height: PREVIEW_H });
    }
}

// ---- systems ----

fn advance_playhead(time: Res<Time>, mut state: ResMut<EditorState>) {
    if !state.playing {
        return;
    }
    let dt = time.delta_secs_f64();
    let next = state.playhead + Ticks::from_secs(dt);
    let total = state.project.duration();
    if next >= total {
        state.playhead = total;
        state.playing = false;
    } else {
        state.playhead = next;
    }
}

fn sync_playhead_ui(
    state: Res<EditorState>,
    mut time_text: Query<&mut Text, (With<TimeText>, Without<PlayheadTicksText>)>,
    mut ticks_text: Query<&mut Text, (With<PlayheadTicksText>, Without<TimeText>)>,
    mut playhead: Query<&mut Node, With<PlayheadNode>>,
) {
    let total = state.project.duration().as_secs();
    let now = state.playhead.as_secs();
    let label = format_time(now);
    for mut t in &mut time_text {
        if t.0 != label {
            t.0 = label.clone();
        }
    }
    for mut t in &mut ticks_text {
        if t.0 != label {
            t.0 = label.clone();
        }
    }
    let pct = if total > 0.0 { (now / total * 100.0).clamp(0.0, 100.0) } else { 0.0 };
    for mut n in &mut playhead {
        n.left = percent(pct);
    }
}

fn format_time(secs: f64) -> String {
    let mins = (secs / 60.0).floor() as i64;
    let s = secs - mins as f64 * 60.0;
    format!("{mins:02}:{s:06.3}")
}

fn rebuild_timeline(
    mut commands: Commands,
    state: Res<EditorState>,
    mut area: Query<(Entity, &mut Node), With<TimelineArea>>,
    mut last_version: Local<Option<u64>>,
) {
    if *last_version == Some(state.timeline_version) {
        return;
    }
    *last_version = Some(state.timeline_version);
    let Ok((area_entity, _)) = area.single_mut() else { return };
    commands.entity(area_entity).despawn_related::<Children>();

    let total = state.project.duration().as_secs().max(0.001);
    for track in &state.project.tracks {
        let track_id = track.id;
        commands.entity(area_entity).with_children(|tl| {
            tl.spawn(Node {
                width: percent(100),
                height: px(58),
                flex_direction: FlexDirection::Row,
                column_gap: px(8),
                ..default()
            })
            .with_children(|row| {
                // track label
                row.spawn((
                    Text::new(track.name.clone()),
                    TextFont { font_size: FontSize::Px(12.0), ..default() },
                    TextColor(TEXT_DIM),
                    Node { width: px(96), ..default() },
                ));
                // lane
                row.spawn((
                    Node {
                        flex_grow: 1.0,
                        height: percent(100),
                        position_type: PositionType::Relative,
                        ..default()
                    },
                    BackgroundColor(Color::srgb(0.07, 0.07, 0.09)),
                ))
                .with_children(|lane| {
                    for clip in &track.clips {
                        let start_pct = clip.start.as_secs() / total * 100.0;
                        let width_pct = (clip.duration().as_secs() / total * 100.0).max(1.0);
                        let selected = state.selected == Some(clip.id);
                        lane.spawn((
                            Node {
                                position_type: PositionType::Absolute,
                                left: percent(start_pct),
                                width: percent(width_pct),
                                top: px(6),
                                bottom: px(6),
                                border: UiRect::all(px(if selected { 2 } else { 1 })),
                                border_radius: BorderRadius::all(px(4)),
                                padding: UiRect::all(px(4)),
                                ..default()
                            },
                            BackgroundColor(if track.kind == TrackKind::Video { CLIP_A } else { CLIP_B }),
                            BorderColor::all(if selected { Color::WHITE } else { Color::srgb(0.08, 0.08, 0.1) }),
                            ClipBlock(clip.id),
                        ))
                        .with_children(|block| {
                            block.spawn((
                                Text::new(clip_label(&state.project, clip)),
                                TextFont { font_size: FontSize::Px(11.0), ..default() },
                                TextColor(TEXT),
                            ));
                        })
                        .observe(on_clip_click);
                    }
                });
                let _ = track_id;
            });
        });
    }

    // Global playhead overlay.
    commands.entity(area_entity).with_children(|tl| {
        let pct = if total > 0.0 { (state.playhead.as_secs() / total * 100.0).clamp(0.0, 100.0) } else { 0.0 };
        tl.spawn((
            Node {
                position_type: PositionType::Absolute,
                left: percent(pct),
                top: px(0),
                bottom: px(0),
                width: px(2),
                ..default()
            },
            BackgroundColor(PLAYHEAD),
            PlayheadNode,
        ));
    });
}

fn clip_label(project: &Project, clip: &Clip) -> String {
    let name = project.media(clip.media).map(|m| m.display_name.clone()).unwrap_or_default();
    let mut label = format!("{name}  {:.1}s", clip.duration().as_secs());
    if clip.mask.is_some() {
        label.push_str("  | mask");
    }
    if !clip.filters.is_empty() {
        label.push_str(&format!("  *{}", clip.filters.len()));
    }
    label
}

fn rebuild_inspector(
    mut commands: Commands,
    state: Res<EditorState>,
    mut list: Query<Entity, With<InspectorList>>,
    mut last_version: Local<Option<u64>>,
    mut last_sel: Local<Option<Id>>,
) {
    if *last_version == Some(state.timeline_version) && *last_sel == state.selected {
        return;
    }
    *last_version = Some(state.timeline_version);
    *last_sel = state.selected;
    let Ok(list_entity) = list.single_mut() else { return };
    commands.entity(list_entity).despawn_related::<Children>();

    let Some(clip) = state.selected.and_then(|id| state.project.clip(id)) else {
        commands.entity(list_entity).with_children(|p| {
            p.spawn((
                Text::new("no clip selected"),
                TextFont { font_size: FontSize::Px(13.0), ..default() },
                TextColor(TEXT_DIM),
            ));
        });
        return;
    };

    let reg = splice_filters::registry();
    let filters = clip.filters.clone();
    let mask_text = match &clip.mask {
        Some(m) => format!("mask: {:?} {:.0}% x {:.0}%", m.shape, m.w * 100.0, m.h * 100.0),
        None => "mask: none".to_string(),
    };

    commands.entity(list_entity).with_children(|p| {
        p.spawn((
            Text::new(mask_text),
            TextFont { font_size: FontSize::Px(12.0), ..default() },
            TextColor(TEXT_DIM),
        ));
        if filters.is_empty() {
            p.spawn((
                Text::new("(no filters)"),
                TextFont { font_size: FontSize::Px(12.0), ..default() },
                TextColor(TEXT_DIM),
            ));
        }
        for f in &filters {
            let name = reg.get(&f.filter).map(|d| d.name.clone()).unwrap_or_else(|| f.filter.clone());
            let enabled = f.enabled;
            let fid = f.id;
            p.spawn((
                Node {
                    width: percent(100),
                    padding: UiRect::all(px(6)),
                    align_items: AlignItems::Center,
                    column_gap: px(8),
                    border_radius: BorderRadius::all(px(4)),
                    ..default()
                },
                BackgroundColor(PANEL_LIGHT),
                FilterRow(fid),
            ))
            .with_children(|row| {
                row.spawn((
                    Text::new(if enabled { "[x]" } else { "[ ]" }),
                    TextFont { font_size: FontSize::Px(13.0), ..default() },
                    TextColor(if enabled { ACCENT } else { TEXT_DIM }),
                ));
                row.spawn((
                    Text::new(name),
                    TextFont { font_size: FontSize::Px(13.0), ..default() },
                    TextColor(if enabled { TEXT } else { TEXT_DIM }),
                ));
            })
            .observe(on_filter_toggle);
        }
    });
}

fn update_play_button(state: Res<EditorState>, mut btn: Query<&mut Text, With<PlayButtonText>>) {
    let label = if state.playing { "|| Pause" } else { "> Play" };
    for mut t in &mut btn {
        if t.0 != label {
            t.0 = label.to_string();
        }
    }
}

fn update_status(state: Res<EditorState>, mut q: Query<&mut Text, With<StatusText>>) {
    for mut t in &mut q {
        if t.0 != state.status {
            t.0 = state.status.clone();
        }
    }
}

fn keyboard(
    keys: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<EditorState>,
    mut commands: Commands,
    mut shot_count: Local<u32>,
) {
    if keys.just_pressed(KeyCode::Space) {
        state.playing = !state.playing;
    }
    if keys.just_pressed(KeyCode::KeyD) {
        run_defrag(&mut state);
    }
    if keys.just_pressed(KeyCode::F2) {
        let path = format!("./shots/editor-{}.png", *shot_count);
        *shot_count += 1;
        commands.spawn(Screenshot::primary_window()).observe(save_to_disk(path));
    }
}

fn run_defrag(state: &mut EditorState) {
    let transcript = EditorState::demo_transcript();
    let policy = DefragPolicy::default();
    let cuts = defrag::plan(&transcript, &policy);
    let report = defrag::report(&transcript, &cuts);
    let track = match state.project.tracks.iter().find(|t| t.kind == TrackKind::Video) {
        Some(t) => t.id,
        None => return,
    };
    match defrag::apply_plan_to_track(&mut state.project, track, &cuts) {
        Ok(n) => {
            state.timeline_version += 1;
            state.status = format!("defrag: {n} cuts applied - {}", report.summarize());
        }
        Err(e) => state.status = format!("defrag failed: {e}"),
    }
}

// ---- observers ----

fn on_play_click(_click: On<PointerClick>, mut state: ResMut<EditorState>) {
    state.playing = !state.playing;
}

fn on_defrag_click(_click: On<PointerClick>, mut state: ResMut<EditorState>) {
    run_defrag(&mut state);
}

fn on_export_click(_click: On<PointerClick>, mut state: ResMut<EditorState>) {
    let settings = ExportSettings::new("out.mp4", state.project.width, state.project.height, state.project.fps);
    match NullExporter.export(&state.project, &settings) {
        Ok(r) => state.status = format!("export stub: {} frames -> {} (dry run)", r.frames, r.destination),
        Err(e) => state.status = format!("export stub: {e}"),
    }
}

fn on_filter_toggle(
    click: On<PointerClick>,
    _rows: Query<&FilterRow>,
    mut state: ResMut<EditorState>,
) {
    let Some(clip_id) = state.selected else { return };
    let Some(fid) = _rows.get(click.entity).ok().map(|r| r.0) else { return };
    let Some(clip) = state.project.clip(clip_id) else { return };
    let mut filters = clip.filters.clone();
    if let Some(f) = filters.iter_mut().find(|f| f.id == fid) {
        f.enabled = !f.enabled;
    }
    let _ = state.project.apply(Edit::SetFilters { clip: clip_id, filters });
    state.timeline_version += 1;
}

fn on_clip_click(click: On<PointerClick>, blocks: Query<&ClipBlock>, mut state: ResMut<EditorState>) {
    if let Ok(b) = blocks.get(click.entity) {
        state.selected = Some(b.0);
    }
}

/// Headless capture for CI screenshots: set `SPLICE_CAPTURE=<path.png>`.
/// After ~1.5s (first frame + layout settled) the window is saved and the
/// app exits at ~2.5s. Without the variable this system does nothing.
fn capture_session(
    mut commands: Commands,
    time: Res<Time>,
    mut exit: MessageWriter<AppExit>,
    mut done: Local<bool>,
) {
    let Ok(path) = std::env::var("SPLICE_CAPTURE") else { return };
    if *done {
        return;
    }
    let t = time.elapsed_secs();
    if t > 1.5 {
        *done = true;
        commands.spawn(Screenshot::primary_window()).observe(save_to_disk(path));
    }
}

// ---- preview pipeline ----

fn spawn_preview_worker(mut commands: Commands) {
    let (req_tx, req_rx) = channel::<preview::PreviewRequest>();
    let (res_tx, res_rx) = channel::<preview::PreviewResponse>();
    std::thread::Builder::new()
        .name("splice-preview".into())
        .spawn(move || preview::run_worker(req_rx, res_tx))
        .expect("spawn preview worker");
    commands.insert_resource(PreviewChannels { requests: req_tx, responses: Mutex::new(res_rx) });
}

/// Ask the worker for a frame whenever the playhead or the edit state moves.
fn preview_request(
    state: Res<EditorState>,
    channels: Res<PreviewChannels>,
    mut last: Local<Option<(Ticks, u64)>>,
) {
    let key = (state.playhead, state.timeline_version);
    if *last == Some(key) {
        return;
    }
    *last = Some(key);
    let reg = splice_filters::registry();
    let req = preview::build_request(&state.project, state.playhead, PREVIEW_W, PREVIEW_H, &reg);
    let _ = channels.requests.send(req);
}

/// Copy the newest decoded frame into the preview texture.
fn preview_apply(
    channels: Res<PreviewChannels>,
    tex: Res<PreviewTexture>,
    mut images: ResMut<Assets<Image>>,
) {
    let Ok(rx) = channels.responses.lock() else { return };
    let mut newest: Option<preview::PreviewResponse> = None;
    while let Ok(resp) = rx.try_recv() {
        newest = Some(resp);
    }
    let Some(resp) = newest else { return };
    let Some(mut img) = images.get_mut(&tex.handle) else { return };
    if resp.width != tex.width || resp.height != tex.height {
        return;
    }
    if let Some(data) = img.data.as_mut() {
        if data.len() == resp.rgba.len() {
            data.copy_from_slice(&resp.rgba);
        }
    }
}
