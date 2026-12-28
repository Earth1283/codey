//! Bridges `App` state and user actions with the `/web` remote control server.

use super::App;
use super::AppRunControl;
use super::ThreadBufferedEvent;
use super::session_lifecycle::FreshSessionStart;
use crate::app_event::AppEvent;
use crate::app_server_session::AppServerSession;
use crate::slash_command::SlashCommand;
use crate::tui::Tui;
use crate::web_remote::PendingWebApproval;
use crate::web_remote::WebClientAction;
use crate::web_remote::WebEffortOption;
use crate::web_remote::WebMetadataSnapshot;
use crate::web_remote::WebModelOption;
use crate::web_remote::WebRateLimitView;
use crate::web_remote::WebRemoteCommand;
use crate::web_remote::WebSessionEntry;
use crate::web_remote::effort_display_label;
use crate::web_remote::parse_reasoning_effort;
use crate::web_remote::saved_transcript;
use crate::web_remote::turn_plan_item;
use codex_app_server_protocol::AskForApproval;
use codex_app_server_protocol::CommandExecutionApprovalDecision;
use codex_app_server_protocol::FileChangeApprovalDecision;
use codex_app_server_protocol::McpServerElicitationAction;
use codex_app_server_protocol::ServerNotification;
use codex_protocol::ThreadId;
use codex_protocol::request_permissions::PermissionGrantScope;
use codex_protocol::request_permissions::RequestPermissionsResponse;

impl App {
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

        WebMetadataSnapshot {
            cwd,
            codex_home: self.config.codex_home.to_path_buf(),
            branch,
            thread_id: self.chat_widget.thread_id().map(|id| id.to_string()),
            title,
            model: self.chat_widget.current_model().to_string(),
            effort,
            models,
            mode: mode.to_string(),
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
        if self.web_remote.running_port().is_none()
            || (!force && self.web_remote.shows_thread(thread_id))
        {
            return;
        }
        let history = match thread_id.and_then(|id| self.threads.thread_event_channels.get(&id)) {
            Some(channel) => {
                let store = channel.store.lock().await;
                let live = store.buffer.iter().rev().filter_map(|event| {
                    let ThreadBufferedEvent::Notification(notification) = event else {
                        return None;
                    };
                    match notification.as_ref() {
                        ServerNotification::ItemCompleted(item) => Some(&item.item.payload),
                        _ => None,
                    }
                });
                let saved = store
                    .turns
                    .iter()
                    .rev()
                    .flat_map(|turn| turn.item_payloads().rev());
                let mut items = saved_transcript(live.chain(saved));
                if let Some(plan) = store.buffer.iter().rev().find_map(|event| {
                    let ThreadBufferedEvent::Notification(notification) = event else {
                        return None;
                    };
                    match notification.as_ref() {
                        ServerNotification::TurnPlanUpdated(plan) => Some(plan),
                        _ => None,
                    }
                }) {
                    items.push(turn_plan_item(plan));
                }
                items
            }
            None => Vec::new(),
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
                        WebSessionEntry {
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
                    self.sync_web_remote_metadata();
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
                            "Run /web pair for a fresh code or /web stop to close it.".to_string()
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
            WebClientAction::SetModel { model } => {
                self.app_event_tx.send(AppEvent::UpdateModel(model));
                self.sync_web_remote_metadata();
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
            | WebClientAction::NewSession => {}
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
                        id: id.clone(),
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
                        id: id.clone(),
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
