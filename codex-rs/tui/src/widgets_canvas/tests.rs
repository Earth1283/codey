use std::time::Instant;

use chrono::Local;
use codex_config::types::WidgetsMode;
use codex_protocol::ThreadId;
use crossterm::event::KeyModifiers;
use crossterm::event::MouseButton;
use crossterm::event::MouseEvent;
use crossterm::event::MouseEventKind;
use pretty_assertions::assert_eq;
use ratatui::buffer::Buffer;
use ratatui::layout::Position;
use ratatui::layout::Rect;
use tempfile::TempDir;

use crate::chatwidget::activity::ActivitySnapshot;
use crate::chatwidget::activity::CommandActivityEntry;
use crate::chatwidget::activity::CommandStatus;
use crate::chatwidget::activity::McpCallActivityEntry;
use crate::chatwidget::activity::McpCallStatus;
use crate::chatwidget::activity::PlanSnapshot;
use crate::chatwidget::activity::PlanStepSnapshot;
use crate::chatwidget::activity::PlanStepState;
use crate::config_panel::ConfigPreference;
use crate::config_panel::ConfigToggle;
use crate::host_stats::HostResourcesSnapshot;
use crate::motion::MotionMode;
use crate::sidebar_chooser::AgentRow;
use crate::status::RateLimitSnapshotDisplay;
use crate::status::RateLimitWindowDisplay;
use crate::token_usage::TokenUsage;
use crate::token_usage::TokenUsageInfo;
use crate::tui::PointerShape;

use super::AUTO_MIN_HEIGHT;
use super::AUTO_MIN_WIDTH;
use super::WidgetCanvasState;
use super::WidgetEventOutcome;
use super::WidgetId;
use super::WidgetPlacement;
use super::layout::compute_rail_allocation;
use super::layout::layout_docked_widgets;
use super::persistence::layout_path;
use super::registry::WIDGET_SPECS;
use super::renderers::ContextBreakdownSnapshot;
use super::renderers::McpServerHealth;
use super::renderers::McpServerSnapshot;
use super::renderers::SessionWidgetSnapshot;
use super::renderers::SettingsWidgetSnapshot;
use super::renderers::WidgetBodyAction;
use super::renderers::WidgetDataContext;
use super::usage_pacing::LinearPacing;
use super::usage_pacing::UsageDensity;
use super::usage_pacing::UsageWidgetInput;
use super::usage_pacing::paint_usage_widget;
use super::usage_pacing::usage_density;
use super::widget_slash_choices;
use super::widget_usage_help;

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn buffer_text(buf: &Buffer) -> String {
    let mut out = String::new();
    for y in buf.area.y..buf.area.bottom() {
        for x in buf.area.x..buf.area.right() {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn sample_data(now_unix: i64) -> WidgetDataContext {
    let now = Instant::now();
    WidgetDataContext {
        activity: ActivitySnapshot {
            plan: Some(PlanSnapshot {
                explanation: Some("Roll out workflow widgets".to_owned()),
                steps: vec![
                    PlanStepSnapshot {
                        step: "Build geometry solver".to_owned(),
                        status: PlanStepState::Completed,
                    },
                    PlanStepSnapshot {
                        step: "Wire linear pacing meter".to_owned(),
                        status: PlanStepState::InProgress,
                    },
                    PlanStepSnapshot {
                        step: "Verify test suite".to_owned(),
                        status: PlanStepState::Pending,
                    },
                ],
                updated_at: now,
            }),
            commands: vec![
                CommandActivityEntry {
                    id: "c1".to_owned(),
                    command: "cargo test -p codex-tui".to_owned(),
                    status: CommandStatus::Running,
                    started_at: now,
                    finished_at: None,
                },
                CommandActivityEntry {
                    id: "c2".to_owned(),
                    command: "cargo check -p codex-config".to_owned(),
                    status: CommandStatus::Exited(0),
                    started_at: now,
                    finished_at: Some(now),
                },
            ],
            mcp_calls: vec![McpCallActivityEntry {
                id: "m1".to_owned(),
                server: "github".to_owned(),
                tool: "list_prs".to_owned(),
                status: McpCallStatus::Completed,
                started_at: now,
                finished_at: Some(now),
            }],
            edits: 3,
            edited_files: vec!["mod.rs".to_owned(), "usage_pacing.rs".to_owned()],
        },
        is_turn_running: true,
        status_header: "Working".to_owned(),
        token_info: Some(TokenUsageInfo {
            total_token_usage: TokenUsage {
                input_tokens: 84_200,
                cached_input_tokens: 61_000,
                cache_write_input_tokens: 0,
                output_tokens: 19_400,
                reasoning_output_tokens: 8_800,
                total_tokens: 112_400,
                ..Default::default()
            },
            last_token_usage: TokenUsage {
                total_tokens: 112_400,
                ..Default::default()
            },
            model_context_window: Some(200_000),
        }),
        context_window: Some(200_000),
        rate_limits: Some(RateLimitSnapshotDisplay {
            limit_id: "codex".to_owned(),
            limit_name: "Codex".to_owned(),
            normal_model_slug: None,
            captured_at: Local::now(),
            primary: Some(RateLimitWindowDisplay {
                captured_at: Local::now(),
                used_percent: 62.0,
                resets_at_unix: Some(now_unix + 90 * 60), // 1h30m left of 5h -> 70% elapsed? Wait: 3h30m elapsed!
                resets_at: Some("3:20pm".to_owned()),
                window_minutes: Some(300),
            }),
            secondary: Some(RateLimitWindowDisplay {
                captured_at: Local::now(),
                used_percent: 45.0,
                resets_at_unix: Some(now_unix + 5 * 86_400), // 2d of 7d elapsed (~28.6%) -> burning ahead!
                resets_at: Some("Jan 4, 4am".to_owned()),
                window_minutes: Some(7 * 24 * 60),
            }),
            credits: None,
            individual_limit: None,
        }),
        subagents: vec![AgentRow {
            id: ThreadId::new(),
            name: "explorer".to_owned(),
            symbol: "●",
            status: "Running",
            selectable: true,
        }],
        session: SessionWidgetSnapshot {
            model: "gpt-5.4".to_owned(),
            reasoning_effort: Some("high".to_owned()),
            is_plan_mode: false,
            sandbox_label: "workspace-write".to_owned(),
            approval_label: "on-request".to_owned(),
            cwd_label: "codey".to_owned(),
            goal_summary: Some(("Active  4m".to_owned(), true)),
            web_remote_port: Some(9000),
            web_remote_clients: 2,
        },
        settings: SettingsWidgetSnapshot::default(),
        mcp_servers: vec![
            McpServerSnapshot {
                key: "github".to_owned(),
                label: "github".to_owned(),
                state: McpServerHealth::Ready,
                call_count: 1,
            },
            McpServerSnapshot {
                key: "linear".to_owned(),
                label: "linear".to_owned(),
                state: McpServerHealth::Failed("auth token expired".to_owned()),
                call_count: 0,
            },
        ],
        host_resources: HostResourcesSnapshot {
            supported: true,
            cpu_percent: Some(38),
            memory_percent: Some(64),
            memory_used_bytes: Some(20 * 1024 * 1024 * 1024),
            memory_total_bytes: Some(32 * 1024 * 1024 * 1024),
            load_avg: Some((1.42, 1.18, 0.95)),
            cpu_cores: Some(8),
            cpu_history: vec![12, 24, 38, 52, 44, 38],
            memory_history: vec![60, 61, 62, 63, 64, 64],
            sampled_at: Some(now),
        },
        context_breakdown: ContextBreakdownSnapshot {
            loading: false,
            error: None,
            context_window: Some(200_000),
            tool_schemas_known: true,
            sources: vec![
                ("conversation".to_owned(), 64_000),
                ("toolOutput".to_owned(), 28_000),
                ("toolSchemas".to_owned(), 16_000),
                ("instructions".to_owned(), 8_000),
            ],
        },
        motion: MotionMode::Reduced,
        frames: None,
        now,
        now_unix: Some(now_unix),
    }
}

fn paint_canvas(
    state: &mut WidgetCanvasState,
    viewport: Rect,
    sidebar_open: bool,
    data: &WidgetDataContext,
) -> Buffer {
    let mut buf = Buffer::empty(viewport);
    let alloc = state.allocate_rail(viewport, viewport, sidebar_open);
    state.paint_to_buffer(&mut buf, viewport, alloc, data);
    buf
}

#[test]
fn activation_thresholds_respect_mode_and_terminal_size() {
    let auto = WidgetCanvasState::new(WidgetsMode::Auto, None);
    assert!(!auto.is_active_for(Rect::new(0, 0, AUTO_MIN_WIDTH - 1, AUTO_MIN_HEIGHT)));
    assert!(!auto.is_active_for(Rect::new(0, 0, AUTO_MIN_WIDTH, AUTO_MIN_HEIGHT - 1)));
    assert!(auto.is_active_for(Rect::new(0, 0, AUTO_MIN_WIDTH, AUTO_MIN_HEIGHT)));

    let on = WidgetCanvasState::new(WidgetsMode::On, None);
    assert!(on.is_active_for(Rect::new(0, 0, 100, 24)));
    assert!(!on.is_active_for(Rect::new(0, 0, 99, 24)));

    let off = WidgetCanvasState::new(WidgetsMode::Off, None);
    assert!(!off.is_active_for(Rect::new(0, 0, 240, 80)));
}

#[test]
fn rail_allocation_yields_to_sidebar_when_narrow_and_coexists_on_ultrawide() {
    let state = WidgetCanvasState::new(WidgetsMode::Auto, None);

    // At 150 cols: without sidebar, rail fits (150 - 44 - 1 = 105 >= 64).
    let no_sidebar = state.allocate_rail(Rect::new(0, 0, 150, 40), Rect::new(0, 0, 150, 40), false);
    assert!(no_sidebar.is_some());

    // At 130 cols with sidebar open: min content 64 + 37 = 101 -> remaining 28 < MIN_RAIL_WIDTH (30) -> yields.
    assert!(compute_rail_allocation(Rect::new(0, 0, 130, 40), 44, 64 + 37).is_none());

    // At 180 cols with sidebar open: both coexist cleanly!
    let ultrawide = state.allocate_rail(Rect::new(0, 0, 180, 40), Rect::new(0, 0, 180, 40), true);
    assert!(ultrawide.is_some());
}

#[test]
fn docked_widgets_tile_and_render_without_middle_dots() {
    let mut state = WidgetCanvasState::new(WidgetsMode::Auto, None);
    let viewport = Rect::new(0, 0, 160, 44);
    let data = sample_data(1_700_000_000);
    let buf = paint_canvas(&mut state, viewport, false, &data);
    let rendered = buffer_text(&buf);

    assert!(rendered.contains("Plan"));
    assert!(rendered.contains("Activity"));
    assert!(rendered.contains("Usage"));
    assert!(rendered.contains("Subagents"));
    assert!(
        !rendered.contains('·'),
        "widget UI must not contain middle dots:\n{rendered}"
    );
}

#[test]
fn linear_pacing_computes_expected_percentage_and_exhaustion_estimate() {
    let now = 1_700_000_000;
    // 5h window (18000s): 3h 36m elapsed (12960s = 72%), 1h 24m left (5040s), 14% used -> well under pace.
    let under_pace = RateLimitWindowDisplay {
        captured_at: Local::now(),
        used_percent: 14.0,
        resets_at_unix: Some(now + 5_040),
        resets_at: Some("3:20pm".to_owned()),
        window_minutes: Some(300),
    };
    let pacing = LinearPacing::compute(&under_pace, now).expect("pacing");
    assert!((pacing.expected_percent - 72.0).abs() < 0.01);
    assert!((pacing.delta_percent - (-58.0)).abs() < 0.01);
    assert_eq!(pacing.elapsed_label(), "3h 36m of 5h");
    assert!(pacing.time_to_exhaustion_secs.is_none());
    let sentence = pacing.exhaustion_sentence().expect("projection");
    assert!(sentence.contains("finish near 19%"), "got: {sentence}");

    // 5h window: 1h elapsed (3600s = 20%), 4h left (14400s), 50% used -> burning at 50%/h -> runs out in 1h!
    let burning_fast = RateLimitWindowDisplay {
        captured_at: Local::now(),
        used_percent: 50.0,
        resets_at_unix: Some(now + 14_400),
        resets_at: Some("6:00pm".to_owned()),
        window_minutes: Some(300),
    };
    let fast = LinearPacing::compute(&burning_fast, now).expect("fast pacing");
    assert!((fast.expected_percent - 20.0).abs() < 0.01);
    assert!((fast.delta_percent - 30.0).abs() < 0.01);
    assert_eq!(fast.time_to_exhaustion_secs, Some(3_600));
    assert_eq!(
        fast.exhaustion_sentence().as_deref(),
        Some("Your usage is estimated to run out in 1h")
    );

    // 7d window: day 3 of 7 (2d elapsed = 28.57%)
    let weekly = RateLimitWindowDisplay {
        captured_at: Local::now(),
        used_percent: 19.0,
        resets_at_unix: Some(now + 5 * 86_400),
        resets_at: Some("Jan 4, 4am".to_owned()),
        window_minutes: Some(7 * 24 * 60),
    };
    let week_pacing = LinearPacing::compute(&weekly, now).expect("weekly pacing");
    assert_eq!(week_pacing.elapsed_label(), "day 3 of 7");
    assert_eq!(week_pacing.unit_label, "d");
}

#[test]
fn usage_widget_responsive_tiers_show_inline_pace_tick_and_exhaustion_estimate() {
    let now = 1_700_000_000;
    let data = sample_data(now);
    let input = UsageWidgetInput {
        token_info: data.token_info.as_ref(),
        context_window: data.context_window,
        rate_limits: data.rate_limits.as_ref(),
        now_unix: Some(now),
    };

    // Compact
    let compact_rect = Rect::new(0, 0, 32, 5);
    assert_eq!(usage_density(compact_rect), UsageDensity::Compact);
    let mut compact_buf = Buffer::empty(compact_rect);
    paint_usage_widget(compact_rect, &mut compact_buf, &input, false);
    let compact_text = buffer_text(&compact_buf);
    assert!(compact_text.contains('┃'), "expected inline linear pace tick");
    assert!(!compact_text.contains('·'));

    // Expanded (xlarge): shows inline tick, exhaustion sentence, token breakdown, and [↻ Refresh]
    let expanded_rect = Rect::new(0, 0, 56, 20);
    assert_eq!(usage_density(expanded_rect), UsageDensity::Expanded);
    let mut exp_buf = Buffer::empty(expanded_rect);
    let refresh_rect = paint_usage_widget(expanded_rect, &mut exp_buf, &input, false);
    assert!(refresh_rect.is_some());
    let exp_text = buffer_text(&exp_buf);
    assert!(exp_text.contains('┃'), "expected inline pace tick:\n{exp_text}");
    assert!(
        exp_text.contains("Your usage is estimated to run out in"),
        "expected exhaustion estimate on xlarge card:\n{exp_text}"
    );
    assert!(exp_text.contains("Cached"), "expected token breakdown:\n{exp_text}");
    assert!(exp_text.contains("[↻ Refresh]"));
    assert!(!exp_text.contains('·'), "no middle dots:\n{exp_text}");
}

#[test]
fn mouse_drag_detaches_resizes_redocks_and_persists_layout() {
    let tmp = TempDir::new().expect("tempdir");
    let mut state = WidgetCanvasState::new(WidgetsMode::Auto, Some(tmp.path()));
    let viewport = Rect::new(0, 0, 160, 44);
    let data = sample_data(1_700_000_000);
    paint_canvas(&mut state, viewport, false, &data);

    // Find UsageMeter's docked rect
    let alloc = state.allocate_rail(viewport, viewport, false).expect("rail");
    let (slots, _) = layout_docked_widgets(alloc.rail, state.widgets());
    let usage_slot = slots
        .iter()
        .find(|s| s.id == WidgetId::UsageMeter)
        .expect("usage slot")
        .rect;

    // Hover title bar -> Grab cursor
    assert_eq!(
        state.pointer_shape(Some(Position::new(usage_slot.x + 4, usage_slot.y))),
        Some(PointerShape::Grab)
    );

    // Press title bar and drag left onto the canvas -> detaches into Floating!
    let press_x = usage_slot.x + 4;
    let press_y = usage_slot.y;
    assert_eq!(
        state.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), press_x, press_y), viewport),
        WidgetEventOutcome::Consumed { needs_redraw: true }
    );
    assert_eq!(state.pointer_shape(None), Some(PointerShape::Grabbing));

    assert_eq!(
        state.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 40, 10), viewport),
        WidgetEventOutcome::Consumed { needs_redraw: true }
    );
    assert_eq!(
        state.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 40, 10), viewport),
        WidgetEventOutcome::Consumed { needs_redraw: true }
    );

    let floated = state
        .widgets()
        .iter()
        .find(|w| w.id == WidgetId::UsageMeter)
        .unwrap();
    let WidgetPlacement::Floating {
        x,
        y,
        width,
        height,
    } = floated.placement
    else {
        panic!("expected UsageMeter to be floating after drag");
    };

    // Repaint with floating card, then drag its bottom-right resize grip larger!
    paint_canvas(&mut state, viewport, false, &data);
    let corner_x = x + width - 1;
    let corner_y = y + height - 1;
    assert_eq!(
        state.pointer_shape(Some(Position::new(corner_x, corner_y))),
        Some(PointerShape::ResizeDiagonal)
    );
    state.handle_mouse(
        mouse(MouseEventKind::Down(MouseButton::Left), corner_x, corner_y),
        viewport,
    );
    state.handle_mouse(
        mouse(
            MouseEventKind::Drag(MouseButton::Left),
            corner_x + 10,
            corner_y + 5,
        ),
        viewport,
    );
    state.handle_mouse(
        mouse(
            MouseEventKind::Up(MouseButton::Left),
            corner_x + 10,
            corner_y + 5,
        ),
        viewport,
    );

    let resized_placement = state
        .widgets()
        .iter()
        .find(|w| w.id == WidgetId::UsageMeter)
        .unwrap()
        .placement;
    let WidgetPlacement::Floating {
        width: new_w,
        height: new_h,
        ..
    } = resized_placement
    else {
        panic!("expected UsageMeter to stay floating after resize");
    };
    assert_eq!(new_w, width + 10);
    assert_eq!(new_h, height + 5);

    // Reload from JSON persistence and verify exact state survived!
    let persisted_file = layout_path(tmp.path());
    assert!(persisted_file.exists());
    let reloaded = WidgetCanvasState::new(WidgetsMode::Auto, Some(tmp.path()));
    let reloaded_usage = reloaded
        .widgets()
        .iter()
        .find(|w| w.id == WidgetId::UsageMeter)
        .unwrap();
    assert_eq!(reloaded_usage.placement, resized_placement);

    // Drag floating card back over the right rail drop zone -> snaps & re-docks!
    paint_canvas(&mut state, viewport, false, &data);
    let WidgetPlacement::Floating { x: fx, y: fy, .. } = resized_placement else {
        unreachable!()
    };
    state.handle_mouse(
        mouse(MouseEventKind::Down(MouseButton::Left), fx + 4, fy),
        viewport,
    );
    state.handle_mouse(
        mouse(
            MouseEventKind::Drag(MouseButton::Left),
            viewport.right() - 4,
            12,
        ),
        viewport,
    );
    state.handle_mouse(
        mouse(
            MouseEventKind::Up(MouseButton::Left),
            viewport.right() - 4,
            12,
        ),
        viewport,
    );
    let redocked = state
        .widgets()
        .iter()
        .find(|w| w.id == WidgetId::UsageMeter)
        .unwrap();
    assert!(redocked.is_docked(), "expected drag to right rail to re-dock");
}

#[test]
fn clicking_subagent_row_emits_open_subagent_action_and_wheel_scrolls_widget() {
    let mut state = WidgetCanvasState::new(WidgetsMode::Auto, None);
    let viewport = Rect::new(0, 0, 160, 44);
    let data = sample_data(1_700_000_000);
    let expected_agent = data.subagents[0].id;
    paint_canvas(&mut state, viewport, false, &data);

    let alloc = state.allocate_rail(viewport, viewport, false).expect("rail");
    let (slots, _) = layout_docked_widgets(alloc.rail, state.widgets());
    let sub_slot = slots
        .iter()
        .find(|s| s.id == WidgetId::Subagents)
        .expect("subagents slot")
        .rect;

    // Wheel scroll consumes event over widget
    assert_eq!(
        state.handle_mouse(
            mouse(MouseEventKind::ScrollDown, sub_slot.x + 3, sub_slot.y + 1),
            viewport,
        ),
        WidgetEventOutcome::Consumed { needs_redraw: true }
    );

    // Clicking the first body row triggers OpenSubagent
    assert_eq!(
        state.handle_mouse(
            mouse(
                MouseEventKind::Down(MouseButton::Left),
                sub_slot.x + 3,
                sub_slot.y + 1,
            ),
            viewport,
        ),
        WidgetEventOutcome::Action(WidgetBodyAction::OpenSubagent(expected_agent))
    );
}

fn find_text_pos(buf: &Buffer, needle: &str) -> Option<(u16, u16)> {
    for y in buf.area.y..buf.area.bottom() {
        let mut row = String::new();
        for x in buf.area.x..buf.area.right() {
            row.push_str(buf[(x, y)].symbol());
        }
        if let Some(byte_idx) = row.find(needle) {
            let col_offset = row[..byte_idx].chars().count() as u16;
            return Some((buf.area.x + col_offset, y));
        }
    }
    None
}

fn isolate_floating_widget(
    id: WidgetId,
    rect: Rect,
) -> WidgetCanvasState {
    let mut state = WidgetCanvasState::new(WidgetsMode::On, None);
    for w_id in WidgetId::all() {
        state.set_widget_visible(w_id, w_id == id);
    }
    if let Some(widget) = state.widgets.iter_mut().find(|w| w.id == id) {
        widget.placement = WidgetPlacement::Floating {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
        };
    }
    state
}

#[test]
fn registry_invariants_and_default_four_vs_opt_in_five() {
    let mut slugs = std::collections::HashSet::new();
    let mut aliases = std::collections::HashSet::new();
    let default_visible: Vec<WidgetId> = WIDGET_SPECS
        .iter()
        .filter(|s| s.default_visible)
        .map(|s| s.id)
        .collect();
    assert_eq!(
        default_visible,
        vec![
            WidgetId::Plan,
            WidgetId::Activity,
            WidgetId::UsageMeter,
            WidgetId::Subagents,
        ]
    );

    for spec in WIDGET_SPECS {
        assert!(slugs.insert(spec.slug), "duplicate slug {}", spec.slug);
        assert_eq!(WidgetId::parse_arg(spec.slug), Some(spec.id));
        for alias in spec.aliases {
            assert!(aliases.insert(*alias), "duplicate alias {alias}");
            assert_eq!(WidgetId::parse_arg(alias), Some(spec.id));
        }
    }

    let choices = widget_slash_choices();
    assert!(choices.contains(&"add session".to_owned()));
    assert!(choices.contains(&"add settings".to_owned()));
    assert!(choices.contains(&"add mcp".to_owned()));
    assert!(choices.contains(&"add system".to_owned()));
    assert!(choices.contains(&"add context".to_owned()));
    assert!(choices.contains(&"hide settings".to_owned()));

    let usage = widget_usage_help();
    assert!(usage.contains("session"));
    assert!(usage.contains("settings"));
    assert!(usage.contains("mcp"));
    assert!(usage.contains("system"));
    assert!(usage.contains("context"));

    // Restoring mode after hiding all widgets brings back only the 4 defaults.
    let mut state = WidgetCanvasState::new(WidgetsMode::Auto, None);
    for id in WidgetId::all() {
        state.set_widget_visible(id, false);
    }
    state.set_mode(WidgetsMode::On);
    let visible: Vec<WidgetId> = state
        .widgets()
        .iter()
        .filter(|w| w.visible)
        .map(|w| w.id)
        .collect();
    assert_eq!(visible, default_visible);
}

#[test]
fn legacy_four_widget_layout_file_keeps_new_widgets_hidden() {
    let tmp = TempDir::new().expect("tempdir");
    let path = layout_path(tmp.path());
    let legacy_json = r#"{
        "version": 1,
        "rail_width": 46,
        "dismissed_auto": false,
        "widgets": [
            { "id": "plan", "visible": true, "collapsed": false, "placement": { "kind": "docked", "order": 0, "weight": 30 }, "z_index": 1 },
            { "id": "activity", "visible": false, "collapsed": false, "placement": { "kind": "docked", "order": 1, "weight": 26 }, "z_index": 2 },
            { "id": "usage-meter", "visible": true, "collapsed": false, "placement": { "kind": "docked", "order": 2, "weight": 28 }, "z_index": 3 },
            { "id": "subagents", "visible": true, "collapsed": false, "placement": { "kind": "docked", "order": 3, "weight": 16 }, "z_index": 4 }
        ]
    }"#;
    std::fs::write(&path, legacy_json).expect("write legacy layout");

    let state = WidgetCanvasState::new(WidgetsMode::Auto, Some(tmp.path()));
    assert!(!state.is_widget_visible(WidgetId::Activity));
    assert!(state.is_widget_visible(WidgetId::Plan));
    assert!(!state.is_widget_visible(WidgetId::Session));
    assert!(!state.is_widget_visible(WidgetId::Settings));
    assert!(!state.is_widget_visible(WidgetId::Mcp));
    assert!(!state.is_widget_visible(WidgetId::HostResources));
    assert!(!state.is_widget_visible(WidgetId::ContextBreakdown));
}

#[test]
fn session_widget_supports_clicks_and_two_step_compact_confirmation() {
    let viewport = Rect::new(0, 0, 140, 40);
    let mut state = isolate_floating_widget(WidgetId::Session, Rect::new(10, 4, 52, 11));
    let data = sample_data(1_700_000_000);
    let buf = paint_canvas(&mut state, viewport, false, &data);
    let text = buffer_text(&buf);
    assert!(text.contains("gpt-5.4"), "expected model in session widget:\n{text}");
    assert!(text.contains("[Compact]"), "expected Compact chip:\n{text}");

    // Hovering [Compact] reports PointerShape::Link
    let (cx, cy) = find_text_pos(&buf, "[Compact]").expect("compact chip pos");
    assert_eq!(
        state.pointer_shape(Some(Position::new(cx + 1, cy))),
        Some(PointerShape::Link)
    );

    // First click arms confirmation instead of firing ConfirmCompact!
    assert_eq!(
        state.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), cx + 1, cy), viewport),
        WidgetEventOutcome::Consumed { needs_redraw: true }
    );
    let armed_buf = paint_canvas(&mut state, viewport, false, &data);
    let armed_text = buffer_text(&armed_buf);
    assert!(
        armed_text.contains("Confirm compact"),
        "expected inline confirm button:\n{armed_text}"
    );
    assert!(
        armed_text.contains("Cancel"),
        "expected inline cancel button:\n{armed_text}"
    );

    // Clicking Cancel disarms safely
    let (cancel_x, cancel_y) = find_text_pos(&armed_buf, "Cancel").expect("cancel pos");
    assert_eq!(
        state.handle_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), cancel_x, cancel_y),
            viewport
        ),
        WidgetEventOutcome::Consumed { needs_redraw: true }
    );
    let disarmed_buf = paint_canvas(&mut state, viewport, false, &data);
    assert!(buffer_text(&disarmed_buf).contains("[Compact]"));

    // Arm again, then click outside the widget -> auto-disarms!
    let (cx, cy) = find_text_pos(&disarmed_buf, "[Compact]").expect("compact chip pos");
    state.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), cx + 1, cy), viewport);
    paint_canvas(&mut state, viewport, false, &data);
    assert_eq!(
        state.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 1, 1), viewport),
        WidgetEventOutcome::Ignored
    );
    let after_outside = paint_canvas(&mut state, viewport, false, &data);
    assert!(buffer_text(&after_outside).contains("[Compact]"));

    // Arm a third time and click Confirm -> emits ConfirmCompact & disarms!
    let (cx, cy) = find_text_pos(&after_outside, "[Compact]").expect("compact chip pos");
    state.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), cx + 1, cy), viewport);
    let armed_buf = paint_canvas(&mut state, viewport, false, &data);
    let (ok_x, ok_y) = find_text_pos(&armed_buf, "Confirm").expect("confirm pos");
    assert_eq!(
        state.handle_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), ok_x, ok_y),
            viewport
        ),
        WidgetEventOutcome::Action(WidgetBodyAction::ConfirmCompact)
    );
}

#[test]
fn settings_widget_tabs_toggles_theme_cycler_and_draggable_slider() {
    let viewport = Rect::new(0, 0, 140, 40);
    let mut state = isolate_floating_widget(WidgetId::Settings, Rect::new(10, 4, 54, 15));
    let data = sample_data(1_700_000_000);

    // 1. Default Look tab shows theme cycler, live snippet, and Animations toggle switch
    let buf = paint_canvas(&mut state, viewport, false, &data);
    let text = buffer_text(&buf);
    assert!(text.contains("Animations"), "expected Animations toggle:\n{text}");
    assert!(text.contains("━━●"), "expected visual ON toggle switch:\n{text}");

    let (anim_x, anim_y) = find_text_pos(&buf, "Animations").expect("animations row");
    assert_eq!(
        state.handle_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), anim_x, anim_y),
            viewport
        ),
        WidgetEventOutcome::Action(WidgetBodyAction::SavePreference(
            ConfigPreference::Toggle {
                setting: ConfigToggle::Animations,
                enabled: false,
            }
        ))
    );

    let (next_x, next_y) = find_text_pos(&buf, "[▶]").expect("next theme button");
    assert_eq!(
        state.handle_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), next_x + 1, next_y),
            viewport
        ),
        WidgetEventOutcome::Action(WidgetBodyAction::CycleTheme { delta: 1 })
    );

    // 2. Click Input tab -> reveals draggable Scroll slider
    let (tab_x, tab_y) = find_text_pos(&buf, " Input ").expect("Input tab");
    assert_eq!(
        state.handle_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), tab_x + 2, tab_y),
            viewport
        ),
        WidgetEventOutcome::Consumed { needs_redraw: true }
    );
    let input_buf = paint_canvas(&mut state, viewport, false, &data);
    let input_text = buffer_text(&input_buf);
    assert!(input_text.contains("Scroll"), "expected Scroll slider:\n{input_text}");
    assert!(input_text.contains("Copy select"), "expected Copy select pills:\n{input_text}");

    // Locate slider track thumb/track and test OSC 22 Grab -> Grabbing -> commit on Up
    let (thumb_x, thumb_y) = find_text_pos(&input_buf, "●").expect("slider thumb");
    assert_eq!(
        state.pointer_shape(Some(Position::new(thumb_x, thumb_y))),
        Some(PointerShape::Grab)
    );
    assert_eq!(
        state.handle_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), thumb_x, thumb_y),
            viewport
        ),
        WidgetEventOutcome::Consumed { needs_redraw: true }
    );
    assert_eq!(state.pointer_shape(None), Some(PointerShape::Grabbing));

    // Drag right past max end of track and release
    state.handle_mouse(
        mouse(MouseEventKind::Drag(MouseButton::Left), thumb_x + 40, thumb_y),
        viewport,
    );
    let outcome = state.handle_mouse(
        mouse(MouseEventKind::Up(MouseButton::Left), thumb_x + 40, thumb_y),
        viewport,
    );
    assert_eq!(
        outcome,
        WidgetEventOutcome::Action(WidgetBodyAction::SavePreference(
            ConfigPreference::MouseScrollSpeed(3.0)
        ))
    );
}

#[test]
fn mcp_widget_expands_failed_server_inline_on_click() {
    let viewport = Rect::new(0, 0, 140, 40);
    let mut state = isolate_floating_widget(WidgetId::Mcp, Rect::new(10, 4, 48, 12));
    let data = sample_data(1_700_000_000);
    let buf = paint_canvas(&mut state, viewport, false, &data);
    let text = buffer_text(&buf);
    assert!(text.contains("1 failed"), "expected failure badge:\n{text}");
    assert!(!text.contains("auth token expired"));

    // Click the failed "linear" server row -> expands diagnostic error inline
    let (lx, ly) = find_text_pos(&buf, "linear").expect("linear row");
    assert_eq!(
        state.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), lx, ly), viewport),
        WidgetEventOutcome::Consumed { needs_redraw: true }
    );
    let expanded = paint_canvas(&mut state, viewport, false, &data);
    assert!(
        buffer_text(&expanded).contains("auth token expired"),
        "expected inline error diagnostic:\n{}",
        buffer_text(&expanded)
    );
}

#[test]
fn host_resources_widget_renders_sparklines_hover_readout_and_pause() {
    let viewport = Rect::new(0, 0, 140, 40);
    let mut state = isolate_floating_widget(WidgetId::HostResources, Rect::new(10, 4, 48, 13));
    let data = sample_data(1_700_000_000);
    let buf = paint_canvas(&mut state, viewport, false, &data);
    let text = buffer_text(&buf);
    assert!(text.contains("CPU  38%"), "expected CPU readout:\n{text}");
    assert!(text.contains("RAM  64%"), "expected RAM readout:\n{text}");
    assert!(text.contains("1.42"), "expected load average:\n{text}");

    // Clicking [Pause] toggles local paused state
    let (px, py) = find_text_pos(&buf, "[Pause]").expect("pause chip");
    assert_eq!(
        state.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), px + 1, py), viewport),
        WidgetEventOutcome::Consumed { needs_redraw: true }
    );
    assert!(state.is_widget_paused(WidgetId::HostResources));
    let paused_buf = paint_canvas(&mut state, viewport, false, &data);
    assert!(buffer_text(&paused_buf).contains("[Resume]"));
}

#[test]
fn context_breakdown_widget_supports_hover_and_confirmed_compact() {
    let viewport = Rect::new(0, 0, 140, 40);
    let mut state = isolate_floating_widget(WidgetId::ContextBreakdown, Rect::new(10, 4, 52, 13));
    let data = sample_data(1_700_000_000);
    let buf = paint_canvas(&mut state, viewport, false, &data);
    let text = buffer_text(&buf);
    assert!(text.contains("Conversation"), "expected Conversation category:\n{text}");
    assert!(text.contains("Tool output"), "expected Tool output category:\n{text}");
    assert!(text.contains("[Compact]"), "expected Compact chip:\n{text}");

    // Hovering "Tool output" row highlights it in the summary line!
    let (tx, ty) = find_text_pos(&buf, "Tool output").expect("Tool output row");
    state.observe_pointer(Some(Position::new(tx + 1, ty)));
    let hovered_buf = paint_canvas(&mut state, viewport, false, &data);
    let first_body_row: String = (12..60).map(|x| hovered_buf[(x, 5)].symbol()).collect();
    assert!(
        first_body_row.contains("Tool output"),
        "expected hovered category in summary row, got: {first_body_row:?}"
    );

    // Two-step compact confirmation works in Context Breakdown too
    let (cx, cy) = find_text_pos(&hovered_buf, "[Compact]").expect("compact chip");
    assert_eq!(
        state.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), cx + 1, cy), viewport),
        WidgetEventOutcome::Consumed { needs_redraw: true }
    );
    let armed_buf = paint_canvas(&mut state, viewport, false, &data);
    let (ok_x, ok_y) = find_text_pos(&armed_buf, "Confirm").expect("confirm button");
    assert_eq!(
        state.handle_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), ok_x, ok_y),
            viewport
        ),
        WidgetEventOutcome::Action(WidgetBodyAction::ConfirmCompact)
    );
}
