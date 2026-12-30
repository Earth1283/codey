//! Bridges `App` state and user actions with the `/web` remote control server.

use super::App;
use super::AppRunControl;
use super::ThreadBufferedEvent;
use super::session_lifecycle::FreshSessionStart;
use super::thread_events::ThreadEventStore;
use crate::app_event::AppEvent;
use crate::app_server_session::AppServerSession;
use crate::slash_command::SlashCommand;
use crate::tui::Tui;
use crate::web_remote::PendingWebApproval;
use crate::web_remote::WebClientAction;
use crate::web_remote::WebEffortOption;
use crate::web_remote::WebHistory;
use crate::web_remote::WebMetadataSnapshot;
use crate::web_remote::WebModelOption;
use crate::web_remote::WebRateLimitView;
use crate::web_remote::WebRemoteCommand;
use crate::web_remote::WebResponseView;
use crate::web_remote::WebSessionEntry;
use crate::web_remote::effort_display_label;
use crate::web_remote::parse_reasoning_effort;
use crate::web_remote::response_mode::ResponseMode;
use crate::web_remote::response_mode::ResponseSettings;
use crate::web_remote::response_mode::ScheduledResume;
use crate::web_remote::saved_transcript;
use crate::web_remote::turn_plan_item;
use codex_app_server_protocol::AskForApproval;
use codex_app_server_protocol::CommandExecutionApprovalDecision;
use codex_app_server_protocol::FileChangeApprovalDecision;
use codex_app_server_protocol::McpServerElicitationAction;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ThreadGoalStatus;
use codex_app_server_protocol::ThreadItemPayload;
use codex_app_server_protocol::ThreadSettingsUpdateParams;
use codex_app_server_protocol::TurnPlanUpdatedNotification;
use codex_protocol::ThreadId;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::request_permissions::PermissionGrantScope;
use codex_protocol::request_permissions::RequestPermissionsResponse;

/// Rebuild the browser transcript, keeping a plan with the request that produced it.
fn web_history(
    store: &ThreadEventStore,
    saved_plan: Option<TurnPlanUpdatedNotification>,
) -> WebHistory {
    let live = || {
        store.buffer.iter().rev().filter_map(|event| match event {
            ThreadBufferedEvent::Notification(notification) => Some(notification.as_ref()),
            _ => None,
        })
    };
    let newest_first = || {
        let live = live().filter_map(|notification| match notification {
            ServerNotification::ItemCompleted(n) => Some((n.turn_id.as_str(), &n.item.payload)),
            _ => None,
        });
        let saved = store.turns.iter().rev().flat_map(|turn| {
            turn.item_payloads()
                .rev()
                .map(|item| (turn.id.as_str(), item))
        });
        live.chain(saved)
    };
    let mut items = saved_transcript(newest_first().map(|(_, item)| item));
    let plan = live()
        .find_map(|notification| match notification {
            ServerNotification::TurnPlanUpdated(plan) => Some(plan.clone()),
            _ => None,
        })
        .or(saved_plan);
    if let Some(plan) = plan {
        // Goal continuations have no new request, so their earlier plan stays current.
        let current = newest_first()
            .find(|(turn, item)| {
                *turn == plan.turn_id || matches!(item, ThreadItemPayload::UserMessage { .. })
            })
            .is_none_or(|(turn, _)| turn == plan.turn_id);
        let index = if current {
            items.len()
        } else {
            items
                .iter()
                .rposition(|item| item["type"] == "user")
                .unwrap_or(0)
        };
        items.insert(index, turn_plan_item(&plan));
    }
    let turn_status = live()
        .find_map(|notification| match notification {
            ServerNotification::TurnStarted(n) => Some(&n.turn),
            ServerNotification::TurnCompleted(n) => Some(&n.turn),
            _ => None,
        })
        .or(store.turns.last())
        .map(|turn| turn.status.clone());
    WebHistory { items, turn_status }
}

impl App {
    fn web_response_effort(&self, model: &str, mode: ResponseMode) -> Option<ReasoningEffort> {
        let preset = self
            .model_catalog
            .models()
            .iter()
            .find(|preset| preset.model == model)?;
        mode.effort_for(
            &preset.supported_reasoning_efforts,
            &preset.default_reasoning_effort,
        )
    }

    pub(super) fn web_model_change_effort(&self, model: &str) -> Option<ReasoningEffort> {
        let thread_id = self.chat_widget.thread_id()?;
        if self.app_server_target.uses_remote_workspace() || self.chat_widget.is_plan_mode() {
            return None;
        }
        self.web_response_effort(model, self.web_response_settings(thread_id).mode)
    }

    pub(super) async fn apply_web_response_mode(
        &mut self,
        app_server: &mut AppServerSession,
        thread_id: ThreadId,
        mode: ResponseMode,
    ) {
        if self.chat_widget.thread_id() != Some(thread_id)
            || self.app_server_target.uses_remote_workspace()
        {
            return;
        }
        let mut settings = self.web_response_settings(thread_id);
        settings.mode = mode;
        if mode != ResponseMode::LongRun {
            settings.scheduled_resume = None;
        }
        let effort = self.web_response_effort(self.chat_widget.current_model(), mode);
        let plan_mode = self.chat_widget.is_plan_mode();
        let mut params = ThreadSettingsUpdateParams {
            thread_id: thread_id.to_string(),
            codey_response_mode: Some(mode.as_str().to_string()),
            ..Default::default()
        };
        if !plan_mode && let Some(effort) = &effort {
            params.effort = Some(effort.clone());
            params.collaboration_mode =
                Some(self.chat_widget.current_collaboration_mode().with_updates(
                    /*model*/ None,
                    Some(Some(effort.clone())),
                    /*developer_instructions*/ None,
                ));
        }
        if self.send_thread_settings_update(app_server, params).await {
            self.save_web_response_settings(thread_id, &settings);
            if let Some(effort) = effort {
                self.chat_widget.set_reasoning_effort(Some(effort));
            }
            if mode != ResponseMode::LongRun {
                self.web_remote.cancel_usage_resume(thread_id);
            } else if let Some(goal) = self.chat_widget.current_goal() {
                self.reconcile_web_usage_resume(goal);
            }
        }
        self.sync_web_remote_metadata();
    }

    fn web_response_settings(&self, thread_id: ThreadId) -> ResponseSettings {
        ResponseSettings::load(self.config.codex_home.as_path(), thread_id).unwrap_or_default()
    }

    pub(super) async fn restore_web_response_mode(&self) {
        if self.app_server_target.uses_remote_workspace() {
            return;
        }
        let (Some(thread_id), Some(path)) = (
            self.chat_widget.thread_id(),
            self.chat_widget.rollout_path(),
        ) else {
            return;
        };
        if !self
            .web_remote
            .begin_response_mode_restore(thread_id, &path)
        {
            return;
        }
        let home = self.config.codex_home.as_path();
        match ResponseMode::read_rollout(home, path, thread_id).await {
            Ok(Some(mode)) => {
                let current = ResponseSettings::load(home, thread_id);
                if current
                    .as_ref()
                    .is_none_or(|settings| settings.mode != mode)
                {
                    let mut settings = current.unwrap_or_default();
                    settings.mode = mode;
                    self.save_web_response_settings(thread_id, &settings);
                }
            }
            Ok(None) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(%thread_id, %error, "Unable to restore the response mode from the rollout")
            }
        }
    }

    fn save_web_response_settings(&self, thread_id: ThreadId, settings: &ResponseSettings) -> bool {
        if let Err(error) = settings.save(self.config.codex_home.as_path(), thread_id) {
            tracing::warn!(%thread_id, %error, "Unable to save response settings");
            self.web_remote
                .record_info("Could not save conversation settings.".to_string());
            return false;
        }
        true
    }

    pub(super) fn cancel_pending_web_resume(&self, thread_id: ThreadId) {
        self.web_remote.cancel_usage_resume(thread_id);
        let mut settings = self.web_response_settings(thread_id);
        if settings.scheduled_resume.take().is_some() {
            self.save_web_response_settings(thread_id, &settings);
        }
    }

    pub(super) fn persist_web_checklist(
        &self,
        thread_id: ThreadId,
        notification: &ServerNotification,
    ) {
        if self.app_server_target.uses_remote_workspace() {
            return;
        }
        if let ServerNotification::TurnPlanUpdated(plan) = notification {
            let mut settings = self.web_response_settings(thread_id);
            if settings.mode == ResponseMode::LongRun {
                settings.plan = Some(plan.clone());
                self.save_web_response_settings(thread_id, &settings);
            }
        }
    }

    pub(super) fn reconcile_web_usage_resume(
        &self,
        goal: &codex_app_server_protocol::ThreadGoal,
    ) -> bool {
        let Some(thread_id) = self.chat_widget.thread_id() else {
            return false;
        };
        if self.app_server_target.uses_remote_workspace()
            || goal.thread_id != thread_id.to_string()
            || self.chat_widget.has_misalignment_policy_violation()
        {
            return false;
        }
        let mut settings = self.web_response_settings(thread_id);
        if settings.mode != ResponseMode::LongRun || !settings.resume_after_reset {
            return false;
        }
        if goal.status != ThreadGoalStatus::UsageLimited {
            if settings.scheduled_resume.take().is_some() {
                self.save_web_response_settings(thread_id, &settings);
                self.web_remote.cancel_usage_resume(thread_id);
            }
            return false;
        }
        let now = chrono::Utc::now().timestamp();
        let resets_at = self
            .chat_widget
            .primary_rate_limit_snapshot()
            .and_then(|snapshot| {
                [snapshot.primary.as_ref(), snapshot.secondary.as_ref()]
                    .into_iter()
                    .flatten()
                    .filter(|window| window.used_percent >= 100.0)
                    .filter_map(|window| window.resets_at_unix)
                    .filter(|&reset_at| {
                        reset_at > now && Some(reset_at) > settings.last_attempted_reset
                    })
                    .max()
            });
        let pending = settings
            .scheduled_resume
            .as_ref()
            .filter(|pending| pending.matches(goal));
        let reset_at = resets_at
            .into_iter()
            .chain(pending.map(|pending| pending.reset_at))
            .max();
        let Some(reset_at) = reset_at else {
            return false;
        };
        let scheduled = ScheduledResume::new(reset_at, goal);
        if settings.scheduled_resume.as_ref() != Some(&scheduled) {
            settings.scheduled_resume = Some(scheduled);
            if !self.save_web_response_settings(thread_id, &settings) {
                return false;
            }
        }
        self.web_remote
            .schedule_usage_resume(thread_id, reset_at, /*retry_delay_secs*/ 0);
        true
    }

    pub(super) async fn resume_web_goal_after_limit(
        &mut self,
        app_server: &mut AppServerSession,
        thread_id: ThreadId,
        reset_at: i64,
    ) {
        if self.app_server_target.uses_remote_workspace() || app_server.uses_remote_workspace() {
            return;
        }
        let mut settings = self.web_response_settings(thread_id);
        let Some(scheduled) = settings.scheduled_resume.as_ref() else {
            return;
        };
        if settings.mode != ResponseMode::LongRun
            || !settings.resume_after_reset
            || scheduled.reset_at != reset_at
        {
            return;
        }
        self.web_remote.cancel_usage_resume(thread_id);
        if !self.threads.thread_event_channels.contains_key(&thread_id)
            && self.chat_widget.thread_id() != Some(thread_id)
        {
            return;
        }
        if self.reconnect.offline
            || chrono::Utc::now().timestamp() < reset_at
            || self.active_turn_id_for_thread(thread_id).await.is_some()
        {
            self.web_remote
                .schedule_usage_resume(thread_id, reset_at, /*retry_delay_secs*/ 30);
            return;
        }
        if self.current_displayed_thread_id() == Some(thread_id)
            && self.chat_widget.has_misalignment_policy_violation()
        {
            self.cancel_pending_web_resume(thread_id);
            return;
        }
        let current_goal = match app_server.thread_goal_get(thread_id).await {
            Ok(response) => response.goal,
            Err(error) => {
                tracing::warn!(%thread_id, %error, "Could not confirm the goal after the usage reset");
                self.web_remote
                    .schedule_usage_resume(thread_id, reset_at, /*retry_delay_secs*/ 60);
                return;
            }
        };
        let should_resume = current_goal
            .as_ref()
            .is_some_and(|goal| scheduled.matches(goal));
        settings.scheduled_resume = None;
        if should_resume {
            settings.last_attempted_reset = Some(reset_at);
        }
        if !self.save_web_response_settings(thread_id, &settings) {
            return;
        }
        if should_resume
            && let Err(error) = app_server.resume_thread_goal_automatically(thread_id).await
        {
            tracing::warn!(%thread_id, %error, "Could not resume the goal after the usage reset");
            if self.chat_widget.thread_id() == Some(thread_id) {
                self.web_remote.record_info(
                    "Could not resume after the usage reset. Use Resume to try again.".to_string(),
                );
            }
        }
        if self.chat_widget.thread_id() == Some(thread_id) {
            self.sync_web_remote_metadata();
        }
    }

    fn web_remote_metadata(&self) -> WebMetadataSnapshot {
        let cwd = self.chat_widget.session_cwd().to_path_buf();
        let branch = std::fs::read_to_string(cwd.join(".git").join("HEAD"))
            .ok()
            .and_then(|head| {
                let trimmed = head.trim();
                trimmed
                    .strip_prefix("ref: refs/heads/")
                    .map(ToString::to_string)
            })
            .unwrap_or_else(|| "main".to_string());
        let models: Vec<WebModelOption> = self
            .model_catalog
            .models()
            .iter()
            .filter(|preset| preset.show_in_picker)
            .map(|preset| WebModelOption {
                id: preset.model.clone(),
                label: preset.display_name.clone(),
                default_effort: preset.default_reasoning_effort.as_str().to_string(),
                efforts: preset
                    .supported_reasoning_efforts
                    .iter()
                    .map(|choice| WebEffortOption {
                        id: choice.effort.as_str().to_string(),
                        label: effort_display_label(&choice.effort),
                    })
                    .collect(),
            })
            .collect();
        let effort = self
            .chat_widget
            .current_reasoning_effort()
            .map(|e| e.as_str().to_string())
            .unwrap_or_else(|| "medium".to_string());
        let mode = if self.chat_widget.is_plan_mode() {
            "plan"
        } else if matches!(
            self.chat_widget.current_approval_policy(),
            AskForApproval::Never
        ) {
            "auto"
        } else {
            "ask"
        };
        let title = self
            .chat_widget
            .thread_name()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "Current session".to_string());

        let rate_limits = self
            .chat_widget
            .primary_rate_limit_snapshot()
            .map(|snapshot| {
                let mut windows = Vec::new();
                for (window, is_secondary) in [
                    (snapshot.primary.as_ref(), false),
                    (snapshot.secondary.as_ref(), true),
                ] {
                    if let Some(w) = window {
                        let short = crate::chatwidget::limit_label_for_window(
                            w.window_minutes,
                            is_secondary,
                        );
                        let label = match short.as_str() {
                            "5h" => "5-hour limit".to_string(),
                            "daily" => "Daily limit".to_string(),
                            "weekly" => "Weekly limit".to_string(),
                            "monthly" => "Monthly limit".to_string(),
                            "annual" => "Annual limit".to_string(),
                            other => other.to_string(),
                        };
                        windows.push(WebRateLimitView {
                            label,
                            used_pct: w.used_percent.clamp(0.0, 100.0).round() as i64,
                            resets_at: w.resets_at.clone(),
                            resets_at_unix: w.resets_at_unix,
                        });
                    }
                }
                windows
            })
            .unwrap_or_default();

        let response_modes_available = self.chat_widget.thread_id().is_some()
            && !self.app_server_target.uses_remote_workspace();
        let settings = self
            .chat_widget
            .thread_id()
            .filter(|_| response_modes_available)
            .map(|thread_id| self.web_response_settings(thread_id))
            .unwrap_or_default();
        let response_efforts = ResponseMode::ALL
            .into_iter()
            .filter(|_| response_modes_available)
            .filter_map(|mode| {
                let effort = self.web_response_effort(self.chat_widget.current_model(), mode)?;
                Some((
                    mode,
                    WebEffortOption {
                        id: effort.as_str().to_string(),
                        label: effort_display_label(&effort),
                    },
                ))
            })
            .collect();
        WebMetadataSnapshot {
            local_workspace: !self.app_server_target.uses_remote_workspace(),
            cwd,
            codex_home: self.config.codex_home.to_path_buf(),
            branch,
            thread_id: self.chat_widget.thread_id().map(|id| id.to_string()),
            title,
            model: self.chat_widget.current_model().to_string(),
            effort,
            models,
            mode: mode.to_string(),
            response: WebResponseView {
                response_mode: settings.mode,
                response_modes_available,
                response_efforts,
                resume_after_reset: settings.resume_after_reset,
                resume_at: settings
                    .scheduled_resume
                    .map(|scheduled| scheduled.reset_at),
            },
            persistent_available: self.chat_widget.persistent_mode_available(),
            goal: self.chat_widget.current_goal().cloned(),
            token_info: self.chat_widget.token_usage_info().cloned(),
            rate_limits,
            latest_plan_markdown: self
                .chat_widget
                .latest_proposed_plan_markdown()
                .map(ToString::to_string),
            running: self.chat_widget.is_agent_turn_running(),
        }
    }

    pub(super) fn sync_web_remote_metadata(&self) {
        self.web_remote.sync_metadata(self.web_remote_metadata());
    }

    pub(super) async fn sync_web_remote_session(&self, force: bool) {
        let thread_id = self.chat_widget.thread_id();
        self.restore_web_response_mode().await;
        if let Some(goal) = self.chat_widget.current_goal() {
            self.reconcile_web_usage_resume(goal);
        }
        if self.web_remote.running_port().is_none()
            || (!force && self.web_remote.shows_thread(thread_id))
        {
            return;
        }
        let saved_plan = thread_id
            .filter(|_| !self.app_server_target.uses_remote_workspace())
            .and_then(|thread_id| self.web_response_settings(thread_id).plan);
        let history = match thread_id.and_then(|id| self.threads.thread_event_channels.get(&id)) {
            Some(channel) => {
                let store = channel.store.lock().await;
                web_history(&store, saved_plan)
            }
            None => WebHistory {
                items: saved_plan.iter().map(turn_plan_item).collect(),
                turn_status: None,
            },
        };
        self.web_remote
            .sync_session(self.web_remote_metadata(), Some(history));
    }

    pub(super) async fn list_web_remote_sessions(&self, app_server: &mut AppServerSession) {
        let cwd = self.chat_widget.session_cwd().to_path_buf();
        let mut params = crate::latest_session_lookup_params(
            Some(Vec::new()),
            Some(&cwd),
            /*include_non_interactive*/ false,
            crate::LatestSessionLookupMode::StateDbOnly,
        );
        params.limit = Some(25);
        match app_server.discover_threads(params).await {
            Ok(page) => {
                let sessions = page
                    .data
                    .into_iter()
                    .map(|thread| {
                        let label = crate::named_session_lookup::display_label(&thread);
                        let title = if label.is_empty() {
                            "Untitled session"
                        } else {
                            label
                        };
                        use codex_app_server_protocol::ThreadStatus;
                        WebSessionEntry {
                            status: match &thread.status {
                                ThreadStatus::Active { active_flags }
                                    if !active_flags.is_empty() =>
                                {
                                    "approval"
                                }
                                ThreadStatus::Active { .. } => "running",
                                ThreadStatus::SystemError => "error",
                                _ => "idle",
                            },
                            id: thread.id.clone(),
                            title: title.chars().take(120).collect(),
                            branch: thread.git_info.and_then(|git| git.branch),
                            updated_at: thread.updated_at,
                        }
                    })
                    .collect();
                self.web_remote.publish_sessions(sessions);
            }
            Err(error) => tracing::warn!(%error, "failed to list sessions for /web"),
        }
    }

    pub(super) async fn open_web_remote_session(
        &mut self,
        tui: &mut Tui,
        app_server: &mut AppServerSession,
        thread_id: ThreadId,
    ) -> color_eyre::Result<AppRunControl> {
        if self.chat_widget.thread_id() == Some(thread_id) {
            self.web_remote
                .finish_navigation(Some(thread_id), /*error*/ None);
            return Ok(AppRunControl::Continue);
        }
        let target = crate::lookup_session_target_with_app_server(
            crate::resume_picker::SessionPickerAction::Resume,
            app_server,
            &self.config,
            &thread_id.to_string(),
        )
        .await;
        let result = match target {
            Ok(Some(target)) => self.resume_target_session(tui, app_server, target).await,
            Ok(None) => {
                self.web_remote
                    .finish_navigation(Some(thread_id), Some("Saved session not found."));
                return Ok(AppRunControl::Continue);
            }
            Err(error) => {
                tracing::warn!(%error, %thread_id, "failed to find saved session for /web");
                self.web_remote
                    .finish_navigation(Some(thread_id), Some("Could not open the saved session."));
                return Ok(AppRunControl::Continue);
            }
        };
        let opened = result.is_ok() && self.chat_widget.thread_id() == Some(thread_id);
        if opened {
            self.sync_web_remote_session(/*force*/ false).await;
        }
        self.web_remote.finish_navigation(
            Some(thread_id),
            (!opened).then_some("Could not open the saved session."),
        );
        result
    }

    pub(super) async fn new_web_remote_session(
        &mut self,
        tui: &mut Tui,
        app_server: &mut AppServerSession,
    ) {
        let previous = self.chat_widget.thread_id();
        self.start_fresh_session(
            tui,
            app_server,
            FreshSessionStart::NewConversation,
            /*initial_user_message*/ None,
            /*new_thread_name*/ None,
        )
        .await;
        if self.chat_widget.has_misalignment_policy_violation() {
            self.chat_widget.show_misalignment_policy_precaution();
        }
        let opened = self
            .chat_widget
            .thread_id()
            .is_some_and(|id| Some(id) != previous);
        if opened {
            self.sync_web_remote_session(/*force*/ false).await;
        }
        self.web_remote.finish_navigation(
            /*thread_id*/ None,
            (!opened).then_some("Could not start a new session."),
        );
    }

    pub(super) fn handle_web_remote_command(&mut self, cmd: WebRemoteCommand) {
        match cmd {
            WebRemoteCommand::Start(config) => {
                let addr = config.addr;
                if self.web_remote.running_config() != Some(config) {
                    self.sync_web_remote_metadata();
                    if let Err(error) = self.web_remote.start(config) {
                        let change_binding = self.web_remote.running_port() == Some(addr.port());
                        self.chat_widget.add_error_message(format!(
                            "Could not start web remote control on {addr}: {error}{}",
                            if change_binding {
                                ". Run /web stop before changing this listener."
                            } else {
                                ""
                            },
                        ));
                        return;
                    }
                    self.app_event_tx.send(AppEvent::WebRemoteStarted);
                }
                let url = if addr.ip().is_unspecified() {
                    format!(
                        "Network access enabled on {addr}. Open port {} on this host in your browser.",
                        addr.port()
                    )
                } else {
                    format!("Open http://{addr} in your browser.")
                };
                if config.allow_unauthenticated {
                    self.chat_widget.add_info_message(
                        format!("Unauthenticated web remote control listening on {addr}."),
                        Some(url),
                    );
                } else {
                    self.show_web_pairing_code(url);
                }
            }
            WebRemoteCommand::Pair => {
                self.show_web_pairing_code("Enter this code in the browser.".to_string());
            }
            WebRemoteCommand::Forget => {
                match self
                    .web_remote
                    .forget_browsers(self.config.codex_home.as_path())
                {
                    Ok(port) => self.chat_widget.add_info_message(
                        format!(
                            "Forgot trusted browsers for port {port}. The web remote is stopped."
                        ),
                        Some(format!("Run /web {port} to pair again.")),
                    ),
                    Err(error) => self.chat_widget.add_error_message(format!(
                        "Web remote stopped. Could not forget trusted browsers: {error}"
                    )),
                }
            }
            WebRemoteCommand::Stop => {
                if let Some(port) = self.web_remote.stop() {
                    self.chat_widget.add_info_message(
                        format!("Web remote control stopped (port {port})."),
                        /*hint*/ None,
                    );
                } else {
                    self.chat_widget.add_info_message(
                        "Web remote control is not running.".to_string(),
                        Some("Run /web [port] to start it.".to_string()),
                    );
                }
            }
            WebRemoteCommand::Status => {
                if let Some(config) = self.web_remote.running_config() {
                    let addr = config.addr;
                    let clients = self.web_remote.client_count();
                    let label = if clients == 1 { "client" } else { "clients" };
                    let mode = if config.allow_unauthenticated {
                        "unauthenticated"
                    } else {
                        "pairing required"
                    };
                    self.chat_widget.add_info_message(
                        format!(
                            "Web remote control listening on {addr} ({mode}, {clients} {label} connected)."
                        ),
                        Some(if config.allow_unauthenticated {
                            "Run /web stop to close it.".to_string()
                        } else {
                            "Run /web pair for a fresh code, /web stop to close, or /web forget to revoke browser trust.".to_string()
                        }),
                    );
                } else {
                    self.chat_widget.add_info_message(
                        "Web remote control is stopped.".to_string(),
                        Some("Run /web [port] to start it (default port: 9000).".to_string()),
                    );
                }
            }
        }
    }

    fn show_web_pairing_code(&mut self, hint: String) {
        if let Some((code, seconds)) = self.web_remote.issue_pairing_code() {
            self.chat_widget.add_info_message(
                format!("Web pairing code {code} (single use, expires in {seconds}s)."),
                Some(format!("{hint} Run /web pair for a fresh code.")),
            );
        } else if self.web_remote.running_config().is_some() {
            self.chat_widget
                .add_error_message("Pairing is disabled for this listener.".to_string());
        } else {
            self.chat_widget
                .add_error_message("Run /web to start web remote control first.".to_string());
        }
    }

    pub(super) fn handle_web_remote_action(&mut self, action: WebClientAction) {
        match action {
            WebClientAction::SendMessage {
                text,
                upload_ids,
                upload_request,
            } => {
                if !upload_ids.is_empty() {
                    let error = match self.web_remote.prepare_uploaded_message(
                        text,
                        &upload_ids,
                        self.chat_widget.supports_web_images(),
                        !self.app_server_target.uses_remote_workspace(),
                    ) {
                        Ok((message, attachments)) => {
                            let display = message.text.clone();
                            if self.chat_widget.submit_web_attachments(message) {
                                self.web_remote.record_user_message(display, attachments);
                                None
                            } else {
                                Some("Codey could not submit the attachments.")
                            }
                        }
                        Err(message) => Some(message),
                    };
                    self.web_remote
                        .publish_upload_result(upload_request.as_deref(), error);
                    self.sync_web_remote_metadata();
                    return;
                }
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    return;
                }
                if trimmed.split_whitespace().next() == Some("/web") {
                    return;
                }
                if trimmed == "/context" {
                    self.app_event_tx
                        .send(AppEvent::ReadContextUsage { from_web: true });
                    return;
                }
                if !trimmed.starts_with('/') {
                    self.web_remote
                        .record_user_message(text.clone(), Vec::new());
                }
                self.chat_widget.submit_remote_input(text);
                self.sync_web_remote_metadata();
            }
            WebClientAction::Interrupt => {
                self.chat_widget.interrupt_active_turn();
            }
            WebClientAction::AnswerQuestions { id, answers } => {
                if let Some(thread_id) = self.chat_widget.thread_id()
                    && let Some((request_id, response)) =
                        self.web_remote.resolve_questions(&id, thread_id, &answers)
                {
                    self.app_event_tx
                        .user_input_answer(thread_id, request_id, response);
                }
            }
            WebClientAction::ResolveApproval {
                approval_id,
                option_index,
                decision,
            } => {
                self.resolve_web_approval(&approval_id, option_index, decision.as_deref());
            }
            WebClientAction::SetEffort { effort } => {
                let parsed = parse_reasoning_effort(&effort);
                self.app_event_tx
                    .send(AppEvent::UpdateReasoningEffort(Some(parsed)));
                self.sync_web_remote_metadata();
            }
            WebClientAction::SetMode { mode } => {
                match mode.as_str() {
                    "plan" => {
                        self.chat_widget.dispatch_command(SlashCommand::Plan);
                    }
                    "auto" => {
                        if let Some(default_mask) = crate::collaboration_modes::default_mode_mask(
                            self.model_catalog.as_ref(),
                        ) && self.chat_widget.is_plan_mode()
                        {
                            self.chat_widget
                                .set_collaboration_mask_from_user_action(default_mask);
                        }
                        self.app_event_tx
                            .send(AppEvent::UpdateAskForApprovalPolicy(AskForApproval::Never));
                    }
                    _ => {
                        if let Some(default_mask) = crate::collaboration_modes::default_mode_mask(
                            self.model_catalog.as_ref(),
                        ) && self.chat_widget.is_plan_mode()
                        {
                            self.chat_widget
                                .set_collaboration_mask_from_user_action(default_mask);
                        }
                        self.app_event_tx.send(AppEvent::UpdateAskForApprovalPolicy(
                            AskForApproval::OnRequest,
                        ));
                    }
                }
                self.sync_web_remote_metadata();
            }
            WebClientAction::SetResumeAfterReset { thread_id, enabled } => {
                if self.chat_widget.thread_id() != Some(thread_id)
                    || self.app_server_target.uses_remote_workspace()
                {
                    return;
                }
                let mut settings = self.web_response_settings(thread_id);
                if settings.mode == ResponseMode::LongRun {
                    settings.resume_after_reset = enabled;
                    if !enabled {
                        settings.scheduled_resume = None;
                    }
                    if self.save_web_response_settings(thread_id, &settings) {
                        if !enabled {
                            self.web_remote.cancel_usage_resume(thread_id);
                        } else if let Some(goal) = self.chat_widget.current_goal() {
                            self.reconcile_web_usage_resume(goal);
                        }
                    }
                }
                self.sync_web_remote_metadata();
            }
            WebClientAction::SetGoal { objective } => {
                let trimmed = objective.trim();
                if !trimmed.is_empty() {
                    self.chat_widget.dispatch_command_with_args(
                        SlashCommand::Goal,
                        trimmed.to_string(),
                        Vec::new(),
                    );
                }
            }
            WebClientAction::GoalAction { action } => {
                let arg = match action.as_str() {
                    "pause" => "pause",
                    "resume" => "resume",
                    "clear" => "clear",
                    _ => return,
                };
                self.chat_widget.dispatch_command_with_args(
                    SlashCommand::Goal,
                    arg.to_string(),
                    Vec::new(),
                );
            }
            WebClientAction::TogglePersistent => {
                self.chat_widget.dispatch_command(SlashCommand::Persistent);
                self.sync_web_remote_metadata();
            }
            WebClientAction::UpdatePlan { markdown } => {
                self.chat_widget
                    .set_latest_proposed_plan_markdown(markdown.clone());
                self.web_remote
                    .note_plan_updated(markdown, /*clear_prompt*/ false);
            }
            WebClientAction::ImplementPlan {
                mode,
                markdown,
                edited,
            } => {
                if let Some(md) = markdown.clone()
                    && !md.trim().is_empty()
                {
                    self.chat_widget
                        .set_latest_proposed_plan_markdown(md.clone());
                    if edited {
                        self.web_remote.note_plan_updated(md, /*clear_prompt*/ true);
                    }
                }
                self.chat_widget.dismiss_plan_implementation_prompt();
                let plan_text = markdown.filter(|md| !md.trim().is_empty()).or_else(|| {
                    self.chat_widget
                        .latest_proposed_plan_markdown()
                        .map(ToString::to_string)
                });
                match mode.as_str() {
                    "stay" => {
                        self.web_remote
                            .record_info("Staying in Plan mode.".to_string());
                    }
                    "fresh" => {
                        if let Some(plan) = plan_text {
                            self.app_event_tx
                                .send(AppEvent::ImplementPlanInFreshSession { plan });
                        }
                    }
                    _ => {
                        if let Some(default_mask) = crate::collaboration_modes::default_mode_mask(
                            self.model_catalog.as_ref(),
                        ) {
                            let prompt = if edited && let Some(plan) = plan_text.as_deref() {
                                format!("Implement this updated plan:\n\n{plan}")
                            } else {
                                "Implement the plan.".to_string()
                            };
                            self.app_event_tx.send(AppEvent::FollowTranscript);
                            self.app_event_tx.send(AppEvent::SubmitUserMessageWithMode {
                                text: prompt,
                                collaboration_mode: default_mask,
                            });
                        } else {
                            self.web_remote
                                .record_info("Default mode unavailable.".to_string());
                        }
                    }
                }
                self.sync_web_remote_metadata();
            }
            WebClientAction::ListSessions
            | WebClientAction::OpenSession { .. }
            | WebClientAction::NewSession
            | WebClientAction::SetResponseMode { .. }
            | WebClientAction::SetModel { .. } => {}
        }
    }

    fn resolve_web_approval(
        &mut self,
        approval_id: &str,
        option_index: usize,
        legacy_decision: Option<&str>,
    ) {
        let Some(pending) = self.web_remote.take_pending_approval(approval_id) else {
            return;
        };
        match pending {
            PendingWebApproval::Exec {
                thread_id,
                id,
                decisions,
                labels,
                ..
            } => {
                let idx = legacy_decision
                    .and_then(|legacy| match legacy {
                        "allow" => decisions
                            .iter()
                            .position(|d| matches!(d, CommandExecutionApprovalDecision::Accept)),
                        "session" => decisions.iter().position(|d| {
                            matches!(d, CommandExecutionApprovalDecision::AcceptForSession)
                        }),
                        "deny" => decisions.iter().position(|d| {
                            matches!(
                                d,
                                CommandExecutionApprovalDecision::Decline
                                    | CommandExecutionApprovalDecision::Cancel
                            )
                        }),
                        _ => None,
                    })
                    .unwrap_or(option_index);
                let Some(decision) = decisions.get(idx).cloned() else {
                    return;
                };
                let label = labels
                    .get(idx)
                    .cloned()
                    .unwrap_or_else(|| "Resolved".to_string());
                let is_deny = matches!(
                    decision,
                    CommandExecutionApprovalDecision::Decline
                        | CommandExecutionApprovalDecision::Cancel
                );
                self.app_event_tx
                    .exec_approval(thread_id, id.clone(), decision);
                self.chat_widget.dismiss_app_server_request(
                    &super::app_server_requests::ResolvedAppServerRequest::ExecApproval {
                        thread_id: thread_id.to_string(),
                        id,
                    },
                );
                self.web_remote.mark_approval_resolved(
                    approval_id,
                    if is_deny { "deny" } else { "allow" },
                    &label,
                );
            }
            PendingWebApproval::Patch {
                thread_id,
                id,
                decisions,
                labels,
            } => {
                let Some(decision) = decisions.get(option_index).cloned() else {
                    return;
                };
                let label = labels
                    .get(option_index)
                    .cloned()
                    .unwrap_or_else(|| "Resolved".to_string());
                let is_deny = matches!(
                    decision,
                    FileChangeApprovalDecision::Decline | FileChangeApprovalDecision::Cancel
                );
                self.app_event_tx
                    .patch_approval(thread_id, id.clone(), decision);
                self.chat_widget.dismiss_app_server_request(
                    &super::app_server_requests::ResolvedAppServerRequest::FileChangeApproval {
                        thread_id: thread_id.to_string(),
                        id,
                    },
                );
                self.web_remote.mark_approval_resolved(
                    approval_id,
                    if is_deny { "deny" } else { "allow" },
                    &label,
                );
            }
            PendingWebApproval::Permissions {
                thread_id,
                request_id,
                permissions,
                labels,
            } => {
                let (granted, scope, strict_auto_review, is_deny) = match option_index {
                    0 => (permissions, PermissionGrantScope::Turn, false, false),
                    1 => (permissions, PermissionGrantScope::Turn, true, false),
                    2 => (permissions, PermissionGrantScope::Session, false, false),
                    _ => (Default::default(), PermissionGrantScope::Turn, false, true),
                };
                let label = labels
                    .get(option_index)
                    .cloned()
                    .unwrap_or_else(|| "Resolved".to_string());
                self.app_event_tx.request_permissions_response(
                    thread_id,
                    request_id.clone(),
                    RequestPermissionsResponse {
                        permissions: granted,
                        scope,
                        strict_auto_review,
                    },
                );
                self.chat_widget.dismiss_app_server_request(
                    &super::app_server_requests::ResolvedAppServerRequest::PermissionsApproval {
                        thread_id: thread_id.to_string(),
                        request_id,
                    },
                );
                self.web_remote.mark_approval_resolved(
                    approval_id,
                    if is_deny { "deny" } else { "allow" },
                    &label,
                );
            }
            PendingWebApproval::McpElicitation {
                thread_id,
                server_name,
                request_id,
                labels,
            } => {
                let action = match option_index {
                    0 => McpServerElicitationAction::Accept,
                    1 => McpServerElicitationAction::Decline,
                    _ => McpServerElicitationAction::Cancel,
                };
                let label = labels
                    .get(option_index)
                    .cloned()
                    .unwrap_or_else(|| "Resolved".to_string());
                let is_deny = !matches!(action, McpServerElicitationAction::Accept);
                self.app_event_tx.resolve_elicitation(
                    thread_id,
                    server_name.clone(),
                    request_id.clone(),
                    action,
                    /*content*/ None,
                    /*meta*/ None,
                );
                self.chat_widget.dismiss_app_server_request(
                    &super::app_server_requests::ResolvedAppServerRequest::McpElicitation {
                        server_name,
                        request_id,
                    },
                );
                self.web_remote.mark_approval_resolved(
                    approval_id,
                    if is_deny { "deny" } else { "allow" },
                    &label,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::test_turn;
    use codex_app_server_protocol::TurnStatus;
    use codex_app_server_protocol::UserInput;
    use pretty_assertions::assert_eq;

    fn user(id: &str) -> ThreadItemPayload {
        ThreadItemPayload::UserMessage {
            id: id.to_string(),
            client_id: None,
            content: vec![UserInput::Text {
                text: id.to_string(),
                text_elements: Vec::new(),
            }],
        }
    }

    fn reply(id: &str) -> ThreadItemPayload {
        serde_json::from_value(serde_json::json!({
            "type": "agentMessage", "id": id, "text": id,
        }))
        .expect("agent message")
    }

    fn history(plan_turn: &str) -> (Vec<String>, Option<TurnStatus>) {
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        store.turns = vec![
            test_turn(
                "first",
                TurnStatus::Completed,
                vec![user("one"), reply("a")],
            ),
            test_turn(
                "second",
                TurnStatus::Completed,
                vec![user("two"), reply("b")],
            ),
            test_turn("continued", TurnStatus::Interrupted, vec![reply("c")]),
        ];
        let plan = TurnPlanUpdatedNotification {
            thread_id: "thread".to_string(),
            turn_id: plan_turn.to_string(),
            explanation: None,
            plan: Vec::new(),
        };
        let history = web_history(&store, Some(plan));
        let keys = history
            .items
            .iter()
            .map(|item| item["key"].as_str().expect("item key").to_string())
            .collect();
        (keys, history.turn_status)
    }

    #[test]
    fn rebuilt_history_keeps_plans_with_their_request_and_the_last_outcome() {
        let earlier = [
            "user-one",
            "asst-a",
            "turn-plan",
            "user-two",
            "asst-b",
            "asst-c",
        ];
        let current = [
            "user-one",
            "asst-a",
            "user-two",
            "asst-b",
            "asst-c",
            "turn-plan",
        ];
        for (turn, expected) in [
            ("first", earlier),
            ("second", current),
            ("continued", current),
        ] {
            let (keys, status) = history(turn);
            assert_eq!(keys, expected);
            assert_eq!(status, Some(TurnStatus::Interrupted));
        }
    }
}
