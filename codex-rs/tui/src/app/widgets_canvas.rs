//! App-level integration for the workflow widget canvas: mouse routing, live data snapshots,
//! async widget telemetry (host resources & context breakdown), OSC 22 pointer shapes,
//! and `/widgets` command & picker handling.

use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use codex_app_server_protocol::ThreadContextUsageResponse;
use codex_config::types::WidgetsMode;
use codex_protocol::ThreadId;
use ratatui::layout::Position;
use ratatui::layout::Rect;

use super::*;
use crate::bottom_pane::SelectionItem;
use crate::bottom_pane::SelectionViewParams;
use crate::config_panel::ConfigToggle;
use crate::host_stats::CpuSampler;
use crate::host_stats::HostStatsHistory;
use crate::host_stats::HostStatsSample;
use crate::legacy_core::config::edit::ConfigEdit;
use crate::legacy_core::config::edit::ConfigEditsBuilder;
use crate::motion::MotionMode;
use crate::sidebar_chooser::AgentRow;
use crate::slash_command::SlashCommand;
use crate::tui::PointerShape;
use crate::web_remote::WebRemoteCommand;
use crate::widgets_canvas::WidgetEventOutcome;
use crate::widgets_canvas::WidgetId;
use crate::widgets_canvas::renderers::ContextBreakdownSnapshot;
use crate::widgets_canvas::renderers::SessionWidgetSnapshot;
use crate::widgets_canvas::renderers::SettingsWidgetSnapshot;
use crate::widgets_canvas::renderers::WidgetBodyAction;
use crate::widgets_canvas::renderers::WidgetDataContext;
use crate::widgets_canvas::widget_usage_help;

const WIDGETS_PICKER_VIEW_ID: &str = "widgets-picker";
const HOST_STATS_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Cohesive App-owned telemetry cache for opt-in workflow widgets (Host Resources & Context Breakdown).
#[derive(Default)]
pub(super) struct WidgetTelemetryState {
    cpu_sampler: Arc<CpuSampler>,
    host_history: HostStatsHistory,
    host_poll_in_flight: bool,
    last_host_poll: Option<Instant>,
    pub(super) context_thread_id: Option<ThreadId>,
    pub(super) context_loading: bool,
    pub(super) context_error: Option<String>,
    context_stale: bool,
    context_snapshot: ContextBreakdownSnapshot,
}

impl WidgetTelemetryState {
    pub(super) fn record_host_sample(&mut self, sample: HostStatsSample) {
        self.host_poll_in_flight = false;
        self.host_history.push(sample, Instant::now());
    }

    pub(super) fn record_context_usage(
        &mut self,
        thread_id: ThreadId,
        usage: &ThreadContextUsageResponse,
    ) {
        let mut sources: Vec<(String, i64)> = usage
            .estimated_tokens_by_source
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        sources.sort_by_key(|(_, tokens)| std::cmp::Reverse(*tokens));
        self.context_thread_id = Some(thread_id);
        self.context_loading = false;
        self.context_error = None;
        self.context_stale = false;
        self.context_snapshot = ContextBreakdownSnapshot {
            loading: false,
            error: None,
            context_window: usage.context_window,
            tool_schemas_known: usage.tool_schemas_known,
            sources,
        };
    }

    pub(super) fn mark_context_stale(&mut self) {
        self.context_stale = true;
    }
}

impl App {
    pub(super) fn maybe_refresh_widget_telemetry(&mut self, frames: &crate::tui::FrameRequester) {
        // 1. Host Resources polling (~2s interval, only while visible and unpaused)
        if self.widget_canvas.is_widget_visible(WidgetId::HostResources)
            && !self.widget_canvas.is_widget_paused(WidgetId::HostResources)
            && cfg!(target_os = "linux")
        {
            let now = Instant::now();
            let due = self
                .widget_telemetry
                .last_host_poll
                .is_none_or(|at| now.duration_since(at) >= HOST_STATS_POLL_INTERVAL);
            if due && !self.widget_telemetry.host_poll_in_flight {
                self.spawn_host_stats_poll();
            }
            frames.schedule_frame_in(HOST_STATS_POLL_INTERVAL);
        }

        // 2. Context Breakdown silent auto-fetch when visible & missing/stale/thread-switched
        if self
            .widget_canvas
            .is_widget_visible(WidgetId::ContextBreakdown)
            && !self.widget_telemetry.context_loading
            && let Some(thread_id) = self.current_displayed_thread_id()
        {
            let needs_fetch = self.widget_telemetry.context_thread_id != Some(thread_id)
                || self.widget_telemetry.context_stale
                || (self.widget_telemetry.context_snapshot.sources.is_empty()
                    && self.widget_telemetry.context_error.is_none());
            if needs_fetch {
                self.widget_telemetry.context_loading = true;
                self.widget_telemetry.context_stale = false;
                self.widget_telemetry.context_thread_id = Some(thread_id);
                self.app_event_tx.send(AppEvent::ReadContextUsageForWidget);
            }
        }
    }

    fn spawn_host_stats_poll(&mut self) {
        self.widget_telemetry.host_poll_in_flight = true;
        self.widget_telemetry.last_host_poll = Some(Instant::now());
        let sampler = Arc::clone(&self.widget_telemetry.cpu_sampler);
        let tx = self.app_event_tx.clone();
        tokio::spawn(async move {
            let sample = crate::host_stats::read_host_stats_async(&sampler).await;
            tx.send(AppEvent::HostStatsUpdated(sample));
        });
    }

    pub(super) fn widget_data_context(
        &self,
        frames: &crate::tui::FrameRequester,
    ) -> WidgetDataContext {
        let subagents = self.collect_widget_subagent_rows();
        let motion = MotionMode::from_animations_enabled(self.local_settings.tui.animations);

        let effort_label = self
            .chat_widget
            .current_reasoning_effort()
            .map(|effort| crate::web_remote::effort_display_label(&effort));

        let goal_summary = self.chat_widget.current_goal().map(|goal| {
            let active = matches!(
                goal.status,
                codex_app_server_protocol::ThreadGoalStatus::Active
            );
            let status_label = match goal.status {
                codex_app_server_protocol::ThreadGoalStatus::Active => "Active",
                codex_app_server_protocol::ThreadGoalStatus::Paused => "Paused",
                codex_app_server_protocol::ThreadGoalStatus::Blocked => "Blocked",
                codex_app_server_protocol::ThreadGoalStatus::UsageLimited => "Usage limit",
                codex_app_server_protocol::ThreadGoalStatus::BudgetLimited => "Budget limit",
                codex_app_server_protocol::ThreadGoalStatus::Complete => "Complete",
            };
            let usage = if let Some(budget) = goal.token_budget {
                format!(
                    "{status_label}  {} / {}",
                    crate::status::format_tokens_compact(goal.tokens_used),
                    crate::status::format_tokens_compact(budget)
                )
            } else {
                format!(
                    "{status_label}  {}",
                    crate::goal_display::format_goal_elapsed_seconds(goal.time_used_seconds)
                )
            };
            (usage, active)
        });

        let session = SessionWidgetSnapshot {
            model: self.chat_widget.current_model().to_owned(),
            reasoning_effort: effort_label,
            is_plan_mode: self.chat_widget.is_plan_mode(),
            sandbox_label: self.chat_widget.sandbox_policy_label(),
            approval_label: self.chat_widget.approval_policy_label(),
            cwd_label: self.chat_widget.session_cwd_display(),
            goal_summary,
            web_remote_port: self.web_remote.running_port(),
            web_remote_clients: self.web_remote.client_count(),
        };

        let tui_cfg = &self.local_settings.tui;
        let theme_name = tui_cfg
            .theme
            .clone()
            .unwrap_or_else(crate::render::highlight::configured_theme_name);
        let settings = SettingsWidgetSnapshot {
            theme_name,
            animations: ConfigToggle::Animations.enabled(tui_cfg),
            collapse_turn_details: ConfigToggle::CollapseTurnDetails.enabled(tui_cfg),
            status_line_colors: ConfigToggle::StatusLineColors.enabled(tui_cfg),
            composer_stars: ConfigToggle::ComposerStars.enabled(tui_cfg),
            widgets_mode: self.widget_canvas.mode(),
            mouse_scroll_speed: tui_cfg.mouse_scroll_speed.unwrap_or(1.0),
            copy_on_select: tui_cfg.copy_on_select,
            right_click_paste: tui_cfg.right_click_paste,
            session_picker_view: tui_cfg.session_picker_view.unwrap_or_default(),
            start_in_vim_mode: ConfigToggle::StartInVimMode.enabled(tui_cfg),
            paste_detection: ConfigToggle::PasteDetection.enabled(tui_cfg),
            notifications: ConfigToggle::Notifications.enabled(tui_cfg),
            notification_condition: tui_cfg.notification_settings.condition,
            auto_recap: ConfigToggle::AutomaticRecaps.enabled(tui_cfg),
            show_tooltips: ConfigToggle::Tips.enabled(tui_cfg),
        };

        let displayed = self.current_displayed_thread_id();
        let mut context_breakdown = if self.widget_telemetry.context_thread_id == displayed {
            self.widget_telemetry.context_snapshot.clone()
        } else {
            ContextBreakdownSnapshot::default()
        };
        context_breakdown.loading = self.widget_telemetry.context_loading;
        context_breakdown.error = self.widget_telemetry.context_error.clone();

        WidgetDataContext {
            activity: self.chat_widget.activity_snapshot(),
            is_turn_running: self.chat_widget.is_agent_turn_running(),
            status_header: self.chat_widget.current_status_header().to_owned(),
            token_info: self.chat_widget.token_usage_info().cloned(),
            context_window: self.chat_widget.effective_context_window(),
            rate_limits: self.chat_widget.primary_rate_limit_snapshot().cloned(),
            subagents,
            session,
            settings,
            mcp_servers: self.chat_widget.mcp_server_snapshots(),
            host_resources: self.widget_telemetry.host_history.snapshot(),
            context_breakdown,
            motion,
            frames: Some(frames.clone()),
            now: Instant::now(),
            now_unix: None,
        }
    }

    fn collect_widget_subagent_rows(&self) -> Vec<AgentRow> {
        if let Some(pane) = self.sidebar()
            && !pane.agents.rows.is_empty()
        {
            return pane.agents.rows.clone();
        }
        let nav = self
            .threads
            .agents
            .get(self.thread_views.current().task_root);
        let root_id = self
            .thread_views
            .current()
            .task_root
            .map(|key| key.thread_id)
            .or_else(|| self.current_displayed_thread_id());

        nav.visible_threads()
            .into_iter()
            .filter(|(id, _)| Some(*id) != root_id)
            .map(|(id, entry)| {
                let name = entry
                    .agent_path
                    .as_deref()
                    .map(|path| path.strip_prefix("/root/").unwrap_or(path).to_owned())
                    .unwrap_or_else(|| {
                        if entry.agent_nickname.is_none() && entry.agent_role.is_none() {
                            id.to_string()
                        } else {
                            format_agent_picker_item_name(
                                entry.agent_nickname.as_deref(),
                                entry.agent_role.as_deref(),
                                /*is_primary*/ false,
                            )
                        }
                    });
                let (symbol, status) = if entry.is_closed {
                    ("✓", "Done")
                } else if entry.is_running {
                    ("●", "Running")
                } else {
                    ("○", "Idle")
                };
                AgentRow {
                    id,
                    name,
                    symbol,
                    status,
                    selectable: !entry.is_closed,
                }
            })
            .collect()
    }

    pub(super) fn widget_hover_pointer_shape(
        &self,
        tui: &tui::Tui,
        point: Option<Position>,
    ) -> Option<PointerShape> {
        if !tui.is_owned_screen()
            || self.overlay.is_some()
            || self.chat_widget.centered_dialog().is_some()
            || self.pane_resize.is_some()
            || self.divider_drag.is_some()
            || self.sidebar().is_some_and(|pane| pane.close.is_some())
        {
            return None;
        }
        if let Some(p) = point
            && self.menu_target_at(p).is_some()
        {
            return None;
        }
        self.widget_canvas.pointer_shape(point)
    }

    pub(super) async fn handle_widget_canvas_event(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        event: &TuiEvent,
    ) -> Result<bool> {
        if !tui.is_owned_screen() || self.overlay.is_some() {
            if self.widget_canvas.is_dragging() {
                self.widget_canvas.cancel_drag();
            }
            return Ok(false);
        }

        let viewport: Rect = tui.terminal.last_known_screen_size.into();

        // Active drag takes precedence until release or cancellation.
        if self.widget_canvas.is_dragging() {
            match event {
                TuiEvent::Mouse(mouse) => {
                    match self.widget_canvas.handle_mouse(*mouse, viewport) {
                        WidgetEventOutcome::Consumed { needs_redraw } => {
                            self.refresh_link_hover(tui)?;
                            if needs_redraw {
                                tui.frame_requester().schedule_frame();
                            }
                            return Ok(true);
                        }
                        WidgetEventOutcome::Action(action) => {
                            self.dispatch_widget_body_action(tui, app_server, action)
                                .await;
                            self.refresh_link_hover(tui)?;
                            tui.frame_requester().schedule_frame();
                            return Ok(true);
                        }
                        WidgetEventOutcome::Ignored => return Ok(false),
                    }
                }
                TuiEvent::Key(key) if self.widget_canvas.handle_key_during_drag(*key) => {
                    self.refresh_link_hover(tui)?;
                    tui.frame_requester().schedule_frame();
                    return Ok(true);
                }
                TuiEvent::Draw | TuiEvent::FocusGained => return Ok(false),
                TuiEvent::FocusLost | TuiEvent::Resize(_) | TuiEvent::Resume => {
                    self.widget_canvas.cancel_drag();
                    self.refresh_link_hover(tui)?;
                    tui.frame_requester().schedule_frame();
                    return Ok(false);
                }
                _ => {
                    self.widget_canvas.cancel_drag();
                    self.refresh_link_hover(tui)?;
                    tui.frame_requester().schedule_frame();
                    return Ok(false);
                }
            }
        }

        let TuiEvent::Mouse(mouse) = event else {
            return Ok(false);
        };

        // Modals, shortcut HUD, pane resize, divider drag, sidebar close confirm, and open menus stay on top.
        if self.chat_widget.centered_dialog().is_some()
            || self.pane_resize.is_some()
            || self.divider_drag.is_some()
            || tui.shortcut_hud_contains(*mouse)
            || self.sidebar().is_some_and(|pane| pane.close.is_some())
            || self
                .menu_target_at(Position::new(mouse.column, mouse.row))
                .is_some()
        {
            return Ok(false);
        }

        match self.widget_canvas.handle_mouse(*mouse, viewport) {
            WidgetEventOutcome::Ignored => Ok(false),
            WidgetEventOutcome::Consumed { needs_redraw } => {
                self.cancel_pending_key_chord();
                self.refresh_link_hover(tui)?;
                if needs_redraw {
                    tui.frame_requester().schedule_frame();
                }
                Ok(true)
            }
            WidgetEventOutcome::Action(action) => {
                self.cancel_pending_key_chord();
                self.dispatch_widget_body_action(tui, app_server, action)
                    .await;
                self.refresh_link_hover(tui)?;
                tui.frame_requester().schedule_frame();
                Ok(true)
            }
        }
    }

    async fn dispatch_widget_body_action(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        action: WidgetBodyAction,
    ) {
        match action {
            WidgetBodyAction::OpenSubagent(agent_id) => {
                if let Some(source) = self.current_displayed_thread_id() {
                    self.app_event_tx.send(AppEvent::OpenSidebarAgent {
                        backend: self.selected_backend_id(),
                        source,
                        agent: agent_id,
                    });
                } else if let Err(err) =
                    Box::pin(self.select_agent_thread(tui, app_server, agent_id)).await
                {
                    self.chat_widget.add_error_message(err.to_string());
                }
            }
            WidgetBodyAction::RefreshRateLimits => {
                self.refresh_rate_limits(app_server, RateLimitRefreshOrigin::Periodic);
            }
            WidgetBodyAction::OpenModelPicker => {
                self.chat_widget.dispatch_command(SlashCommand::Model);
            }
            WidgetBodyAction::OpenPermissionsPicker => {
                self.chat_widget.dispatch_command(SlashCommand::Permissions);
            }
            WidgetBodyAction::OpenDiff => {
                self.chat_widget.dispatch_command(SlashCommand::Diff);
            }
            WidgetBodyAction::ConfirmCompact => {
                self.chat_widget.dispatch_command(SlashCommand::Compact);
            }
            WidgetBodyAction::WebRemoteStart => {
                self.handle_web_remote_command(WebRemoteCommand::default());
            }
            WidgetBodyAction::WebRemotePair => {
                self.handle_web_remote_command(WebRemoteCommand::Pair);
            }
            WidgetBodyAction::WebRemoteStop => {
                self.handle_web_remote_command(WebRemoteCommand::Stop);
            }
            WidgetBodyAction::OpenMcp { verbose } => {
                let detail = if verbose {
                    codex_app_server_protocol::McpServerStatusDetail::Full
                } else {
                    codex_app_server_protocol::McpServerStatusDetail::ToolsAndAuthOnly
                };
                self.chat_widget.add_mcp_output(detail);
            }
            WidgetBodyAction::RefreshHostResources => {
                if cfg!(target_os = "linux") && !self.widget_telemetry.host_poll_in_flight {
                    self.spawn_host_stats_poll();
                }
            }
            WidgetBodyAction::RefreshContextBreakdown => {
                self.read_context_usage_for_widget(app_server);
            }
            WidgetBodyAction::SavePreference(preference) => {
                self.save_config_preference(tui, preference).await;
            }
            WidgetBodyAction::SetWidgetsMode(mode) => {
                self.apply_widgets_mode(mode);
            }
            WidgetBodyAction::CycleTheme { delta } => {
                self.cycle_syntax_theme(delta);
            }
            WidgetBodyAction::OpenThemePicker => {
                self.chat_widget.dispatch_command(SlashCommand::Theme);
            }
            WidgetBodyAction::OpenFullSettings => {
                self.chat_widget.dispatch_command(SlashCommand::Config);
            }
            WidgetBodyAction::TestNotification => {
                self.schedule_config_notification_test();
            }
            // Local-only actions are consumed inside WidgetCanvasState::handle_mouse.
            WidgetBodyAction::ArmCompactConfirm
            | WidgetBodyAction::CancelCompactConfirm
            | WidgetBodyAction::ToggleExpandedRow(_)
            | WidgetBodyAction::TogglePaused
            | WidgetBodyAction::SelectTab(_) => {}
        }
    }

    fn cycle_syntax_theme(&mut self, delta: i8) {
        let themes =
            crate::render::highlight::list_available_themes(Some(&self.local_settings.codex_home));
        if themes.is_empty() {
            return;
        }
        let current = self
            .local_settings
            .tui
            .theme
            .clone()
            .unwrap_or_else(crate::render::highlight::configured_theme_name);
        let idx = themes
            .iter()
            .position(|entry| entry.name == current)
            .unwrap_or(0);
        let len = themes.len();
        let next_idx = if delta >= 0 {
            (idx + 1) % len
        } else {
            (idx + len - 1) % len
        };
        let name = themes[next_idx].name.clone();
        self.app_event_tx.send(AppEvent::SyntaxThemeSelected { name });
    }

    pub(super) fn handle_widgets_command(&mut self, tui: &mut tui::Tui, args: Option<String>) {
        let trimmed = args.as_deref().map(str::trim).unwrap_or("");
        if trimmed.is_empty() {
            self.open_widgets_picker();
            tui.frame_requester().schedule_frame();
            return;
        }

        let mut parts = trimmed.split_whitespace();
        let first = parts.next().unwrap_or("").to_ascii_lowercase();
        let second = parts.next();

        match first.as_str() {
            "on" | "enable" | "show" if second.is_none() => {
                self.apply_widgets_mode(WidgetsMode::On);
            }
            "off" | "disable" | "hide" if second.is_none() => {
                self.apply_widgets_mode(WidgetsMode::Off);
            }
            "auto" => {
                self.apply_widgets_mode(WidgetsMode::Auto);
            }
            "toggle" if second.is_none() => {
                let next = match self.widget_canvas.mode() {
                    WidgetsMode::Off => WidgetsMode::On,
                    WidgetsMode::Auto | WidgetsMode::On => WidgetsMode::Off,
                };
                self.apply_widgets_mode(next);
            }
            "dock" | "tile" => {
                self.widget_canvas.dock_all();
                self.chat_widget
                    .add_info_message("Docked all workflow widgets to the side rail.".into(), None);
            }
            "reset" => {
                self.widget_canvas.reset_layout();
                self.apply_widgets_mode(WidgetsMode::Auto);
            }
            "add" | "show" => {
                if let Some(id) = second.and_then(WidgetId::parse_arg) {
                    self.widget_canvas.set_widget_visible(id, true);
                    self.chat_widget
                        .add_info_message(format!("Shown {} widget.", id.title()), None);
                } else {
                    self.report_widgets_usage();
                }
            }
            "hide" | "remove" => {
                if let Some(id) = second.and_then(WidgetId::parse_arg) {
                    self.widget_canvas.set_widget_visible(id, false);
                    self.chat_widget
                        .add_info_message(format!("Hidden {} widget.", id.title()), None);
                } else {
                    self.report_widgets_usage();
                }
            }
            "toggle" => {
                if let Some(id) = second.and_then(WidgetId::parse_arg) {
                    let visible = self.widget_canvas.toggle_widget_visible(id);
                    let verb = if visible { "Shown" } else { "Hidden" };
                    self.chat_widget
                        .add_info_message(format!("{verb} {} widget.", id.title()), None);
                } else {
                    self.report_widgets_usage();
                }
            }
            other => {
                if let Some(id) = WidgetId::parse_arg(other) {
                    let visible = self.widget_canvas.toggle_widget_visible(id);
                    let verb = if visible { "Shown" } else { "Hidden" };
                    self.chat_widget
                        .add_info_message(format!("{verb} {} widget.", id.title()), None);
                } else {
                    self.report_widgets_usage();
                }
            }
        }
        tui.frame_requester().schedule_frame();
    }

    fn apply_widgets_mode(&mut self, mode: WidgetsMode) {
        self.widget_canvas.set_mode(mode);
        self.local_settings.tui.widgets = mode;
        let mode_str = match mode {
            WidgetsMode::Auto => "auto",
            WidgetsMode::On => "on",
            WidgetsMode::Off => "off",
        };
        let path = self.local_settings.user_config_path.to_path_buf();
        tokio::spawn(async move {
            if let Err(err) = ConfigEditsBuilder::for_config_path(path.as_path())
                .with_edits([ConfigEdit::SetPath {
                    segments: vec!["tui".into(), "widgets".into()],
                    value: mode_str.into(),
                }])
                .apply()
                .await
            {
                tracing::warn!(error = %err, "could not persist tui.widgets setting");
            }
        });
        let message = match mode {
            WidgetsMode::Auto => "Workflow widgets set to auto (shown on terminals >= 150x36).",
            WidgetsMode::On => "Workflow widgets enabled.",
            WidgetsMode::Off => "Workflow widgets hidden.",
        };
        self.chat_widget.add_info_message(message.into(), None);
    }

    fn report_widgets_usage(&mut self) {
        self.chat_widget
            .add_info_message(widget_usage_help(), None);
    }

    fn open_widgets_picker(&mut self) {
        let mode = self.widget_canvas.mode();
        let mut items = Vec::new();

        for (candidate, name, desc) in [
            (
                WidgetsMode::Auto,
                "Auto (large terminals)",
                "Show automatically on terminals >= 150x36",
            ),
            (
                WidgetsMode::On,
                "Always on",
                "Show whenever terminal is at least 100x24",
            ),
            (WidgetsMode::Off, "Off", "Hide all workflow widgets"),
        ] {
            let arg = match candidate {
                WidgetsMode::Auto => "auto",
                WidgetsMode::On => "on",
                WidgetsMode::Off => "off",
            };
            items.push(SelectionItem {
                name: name.to_owned(),
                description: Some(desc.to_owned()),
                is_current: mode == candidate,
                actions: vec![Box::new(move |tx| {
                    tx.send(AppEvent::WidgetsCommand(Some(arg.to_owned())));
                })],
                dismiss_on_select: true,
                ..Default::default()
            });
        }

        for widget in self.widget_canvas.widgets() {
            let id = widget.id;
            let state_label = if !widget.visible {
                "Hidden"
            } else if widget.is_floating() {
                "Floating"
            } else {
                "Docked"
            };
            let prefix = if widget.visible { "[x] " } else { "[ ] " };
            let arg = format!("toggle {}", id.slug());
            items.push(SelectionItem {
                name: format!("{prefix}{}", id.title()),
                description: Some(format!("{state_label}  {}", id.picker_description())),
                actions: vec![Box::new(move |tx| {
                    tx.send(AppEvent::WidgetsCommand(Some(arg.clone())));
                })],
                dismiss_on_select: true,
                ..Default::default()
            });
        }

        items.push(SelectionItem {
            name: "Dock all to side rail".to_owned(),
            description: Some("Return floating widgets into the tiled right rail".to_owned()),
            actions: vec![Box::new(|tx| {
                tx.send(AppEvent::WidgetsCommand(Some("dock".to_owned())));
            })],
            dismiss_on_select: true,
            ..Default::default()
        });
        items.push(SelectionItem {
            name: "Reset default layout".to_owned(),
            description: Some("Restore default rail width, default 4 widgets, and auto mode".to_owned()),
            actions: vec![Box::new(|tx| {
                tx.send(AppEvent::WidgetsCommand(Some("reset".to_owned())));
            })],
            dismiss_on_select: true,
            ..Default::default()
        });

        let params = SelectionViewParams {
            view_id: Some(WIDGETS_PICKER_VIEW_ID),
            title: Some("Workflow widgets".to_owned()),
            subtitle: Some(
                "Drag title bars to float or re-dock, drag bottom-right corner to resize"
                    .to_owned(),
            ),
            items,
            ..SelectionViewParams::picker()
        };
        self.chat_widget.show_selection_view(params);
    }
}
