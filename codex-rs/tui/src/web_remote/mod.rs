//! Self-contained web remote control server for interactive `codey` sessions.
//!
//! Serves an embedded HTML interface on loopback by default and requires pairing
//! before bridging live transcript updates, approvals, plan mode/files,
//! `/goal` controls, and dynamic model/effort settings (including GPT 6.3 Astra
//! `Persistent` mode) over a bidirectional WebSocket at `/ws`.

use std::collections::HashMap;
use std::collections::HashSet;
use std::io;
use std::net::Ipv4Addr;
use std::net::SocketAddrV4;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::RwLock;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use axum::Json;
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::extract::State;
use axum::extract::ws::Message;
use axum::extract::ws::WebSocket;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::StatusCode;
use axum::http::Uri;
use axum::http::header;
use axum::middleware;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::delete;
use axum::routing::get;
use axum::routing::post;
use codex_app_server_protocol::CommandExecutionApprovalDecision;
use codex_app_server_protocol::CommandExecutionApprovalKind;
use codex_app_server_protocol::FileChangeApprovalDecision;
use codex_app_server_protocol::FileUpdateChange;
use codex_app_server_protocol::McpServerElicitationRequest;
use codex_app_server_protocol::NetworkPolicyRuleAction;
use codex_app_server_protocol::RequestId as AppServerRequestId;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ServerRequest;
use codex_app_server_protocol::ThreadGoal as AppThreadGoal;
use codex_app_server_protocol::ThreadGoalStatus as AppThreadGoalStatus;
use codex_app_server_protocol::ThreadItemPayload;
use codex_app_server_protocol::ToolRequestUserInputAnswer;
use codex_app_server_protocol::ToolRequestUserInputQuestion;
use codex_app_server_protocol::ToolRequestUserInputResponse;
use codex_app_server_protocol::TurnPlanUpdatedNotification;
use codex_app_server_protocol::TurnStatus;
use codex_app_server_protocol::UserInput;
use codex_protocol::ThreadId;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::request_permissions::RequestPermissionProfile as CoreRequestPermissionProfile;
use futures::SinkExt;
use futures::StreamExt;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::exec_command::strip_bash_lc_and_escape;
use crate::status::format_tokens_compact;
use crate::token_usage::TokenUsageInfo;

mod checkpoints;
mod host_stats;
mod pairing;
mod previews;
pub(crate) mod response_mode;
mod trusted_browsers;
mod uploads;

use response_mode::ResponseMode;

const DEFAULT_WEB_PORT: u16 = 9000;
pub(crate) const UI_HTML: &str = include_str!("ui.html");
const USAGE_MESSAGE: &str = "Usage: /web [port] [--host 127.0.0.1|0.0.0.0] [--dangerously-use-unauthed] or /web [status|pair|forget|stop]";
const MAX_TRANSCRIPT_ITEMS: usize = 400;
const MAX_SAVED_TRANSCRIPT_ITEMS: usize = 80;
const MAX_SAVED_TRANSCRIPT_BYTES: usize = 256 * 1024;
const MAX_SAVED_ITEM_BYTES: usize = 16 * 1024;
const MAX_TOOL_OUTPUT_BYTES: usize = 16 * 1024;
const MAX_PLAN_FILE_BYTES: usize = 256 * 1024;
const MAX_PLAN_FILES: usize = 15;
const MAX_WALK_FILES: usize = 500;
const DEFAULT_CONTEXT_WINDOW: i64 = 200_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WebRemoteCommand {
    Start(WebRemoteConfig),
    Stop,
    Status,
    Pair,
    Forget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WebRemoteConfig {
    pub(crate) addr: SocketAddrV4,
    pub(crate) allow_unauthenticated: bool,
}

impl Default for WebRemoteCommand {
    fn default() -> Self {
        Self::Start(WebRemoteConfig {
            addr: SocketAddrV4::new(Ipv4Addr::LOCALHOST, DEFAULT_WEB_PORT),
            allow_unauthenticated: false,
        })
    }
}

pub(crate) fn parse_web_command_args(args: &str) -> Result<WebRemoteCommand, String> {
    match args.trim() {
        "stop" | "off" => return Ok(WebRemoteCommand::Stop),
        "status" => return Ok(WebRemoteCommand::Status),
        "pair" => return Ok(WebRemoteCommand::Pair),
        "forget" => return Ok(WebRemoteCommand::Forget),
        _ => {}
    }
    let mut parts = args.split_whitespace();
    let mut host = None;
    let mut port = None;
    let mut allow_unauthenticated = false;
    while let Some(arg) = parts.next() {
        if arg == "--dangerously-use-unauthed" && !allow_unauthenticated {
            allow_unauthenticated = true;
            continue;
        }
        let (option, value) = match arg.split_once('=') {
            Some(pair) => pair,
            None if matches!(arg, "--host" | "--port") => {
                (arg, parts.next().ok_or_else(|| USAGE_MESSAGE.to_string())?)
            }
            None => ("--port", arg),
        };
        match option {
            "--host" if host.is_none() => {
                host = Some(match value {
                    "127.0.0.1" => Ipv4Addr::LOCALHOST,
                    "0.0.0.0" => Ipv4Addr::UNSPECIFIED,
                    _ => return Err(USAGE_MESSAGE.to_string()),
                });
            }
            "--port" if port.is_none() => port = Some(parse_port(value)?),
            _ => return Err(USAGE_MESSAGE.to_string()),
        }
    }
    Ok(WebRemoteCommand::Start(WebRemoteConfig {
        addr: SocketAddrV4::new(
            host.unwrap_or(Ipv4Addr::LOCALHOST),
            port.unwrap_or(DEFAULT_WEB_PORT),
        ),
        allow_unauthenticated,
    }))
}

fn parse_port(raw: &str) -> Result<u16, String> {
    let port = raw
        .parse::<u16>()
        .map_err(|_| format!("Invalid port `{raw}`. {USAGE_MESSAGE}"))?;
    if port == 0 {
        return Err(format!("Port must be between 1 and 65535. {USAGE_MESSAGE}"));
    }
    Ok(port)
}

pub(crate) fn parse_reasoning_effort(raw: &str) -> ReasoningEffort {
    match raw.trim().to_ascii_lowercase().as_str() {
        "none" => ReasoningEffort::None,
        "minimal" => ReasoningEffort::Minimal,
        "low" => ReasoningEffort::Low,
        "medium" => ReasoningEffort::Medium,
        "high" => ReasoningEffort::High,
        "xhigh" | "x-high" | "extra-high" | "extra high" => ReasoningEffort::XHigh,
        "max" => ReasoningEffort::Max,
        "ultra" => ReasoningEffort::Ultra,
        "persistent" => ReasoningEffort::Persistent,
        other => ReasoningEffort::Custom(other.to_string()),
    }
}

pub(crate) fn effort_display_label(effort: &ReasoningEffort) -> String {
    match effort {
        ReasoningEffort::None => "None".to_string(),
        ReasoningEffort::Minimal => "Minimal".to_string(),
        ReasoningEffort::Low => "Low".to_string(),
        ReasoningEffort::Medium => "Medium".to_string(),
        ReasoningEffort::High => "High".to_string(),
        ReasoningEffort::XHigh => "Extra high".to_string(),
        ReasoningEffort::Max => "Max".to_string(),
        ReasoningEffort::Ultra => "Ultra".to_string(),
        ReasoningEffort::Persistent => "Persistent".to_string(),
        ReasoningEffort::Custom(value) => value.clone(),
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum WebClientAction {
    SendMessage {
        text: String,
        #[serde(default)]
        upload_ids: Vec<uuid::Uuid>,
        #[serde(default)]
        upload_request: Option<String>,
    },
    Interrupt,
    ResolveApproval {
        #[serde(rename = "approvalId")]
        approval_id: String,
        #[serde(rename = "optionIndex", default)]
        option_index: usize,
        #[serde(default)]
        decision: Option<String>,
    },
    SetModel {
        model: String,
    },
    SetEffort {
        effort: String,
    },
    SetMode {
        mode: String,
    },
    SetResponseMode {
        thread_id: ThreadId,
        mode: ResponseMode,
    },
    SetResumeAfterReset {
        thread_id: ThreadId,
        enabled: bool,
    },
    SetGoal {
        objective: String,
    },
    GoalAction {
        action: String,
    },
    TogglePersistent,
    UpdatePlan {
        markdown: String,
    },
    ImplementPlan {
        mode: String,
        #[serde(default)]
        markdown: Option<String>,
        #[serde(default)]
        edited: bool,
    },
    NewSession,
    ListSessions,
    OpenSession {
        #[serde(rename = "threadId")]
        thread_id: ThreadId,
    },
    AnswerQuestions {
        id: String,
        answers: HashMap<String, WebQuestionAnswer>,
    },
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub(crate) struct WebQuestionAnswer {
    option: Option<usize>,
    #[serde(default)]
    text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WebEffortOption {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WebModelOption {
    pub id: String,
    pub label: String,
    pub default_effort: String,
    pub efforts: Vec<WebEffortOption>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WebGoalView {
    pub objective: String,
    pub status: String,
    pub usage: String,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WebResponseView {
    pub response_mode: ResponseMode,
    pub response_modes_available: bool,
    #[serde(default)]
    pub response_efforts: HashMap<ResponseMode, WebEffortOption>,
    pub resume_after_reset: bool,
    pub resume_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WebRateLimitView {
    pub label: String,
    pub used_pct: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at_unix: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WebMeterView {
    pub pct: i64,
    pub used: String,
    pub total: String,
    pub input: String,
    pub cached: String,
    pub output: String,
    pub remaining: String,
}

impl Default for WebMeterView {
    fn default() -> Self {
        Self {
            pct: 0,
            used: "0".to_string(),
            total: "200K".to_string(),
            input: "0".to_string(),
            cached: "0".to_string(),
            output: "0".to_string(),
            remaining: "200,000".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct WebDiffLine {
    pub t: String,
    pub n: String,
    pub s: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct WebDiffFile {
    pub path: String,
    pub add: usize,
    pub del: usize,
    pub lines: Vec<WebDiffLine>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WebDiffResponse {
    pub total_add: usize,
    pub total_del: usize,
    pub files: Vec<WebDiffFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct WebToolCallView {
    pub id: String,
    pub verb: String,
    #[serde(rename = "verbTone", skip_serializing_if = "Option::is_none")]
    pub verb_tone: Option<String>,
    pub arg: String,
    pub meta: Vec<String>,
    pub kind: String,
    pub expanded: bool,
    #[serde(rename = "startedAt", skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<Vec<WebDiffLine>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct WebApprovalOption {
    pub index: usize,
    pub label: String,
    pub tone: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WebApprovalView {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions_summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diffs: Option<Vec<WebDiffFile>>,
    pub options: Vec<WebApprovalOption>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct WebPlanFileEntry {
    pub id: String,
    pub title: String,
    pub path: String,
    pub source: String,
    pub editable: bool,
    pub markdown: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WebMetaPayload {
    pub cwd: String,
    pub branch: String,
    pub thread_id: Option<String>,
    pub title: String,
    pub model: String,
    pub effort: String,
    pub models: Vec<WebModelOption>,
    pub mode: String,
    #[serde(flatten)]
    pub response: WebResponseView,
    pub persistent_available: bool,
    pub goal: Option<WebGoalView>,
    pub meter: WebMeterView,
    #[serde(default)]
    pub rate_limits: Vec<WebRateLimitView>,
    pub running: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WebSnapshot {
    server_time: u64,
    cwd: String,
    branch: String,
    thread_id: Option<String>,
    title: String,
    model: String,
    effort: String,
    models: Vec<WebModelOption>,
    mode: String,
    #[serde(flatten)]
    response: WebResponseView,
    persistent_available: bool,
    goal: Option<WebGoalView>,
    meter: WebMeterView,
    rate_limits: Vec<WebRateLimitView>,
    running: bool,
    turn_status: Option<TurnStatus>,
    pending_approval: bool,
    items: Vec<Value>,
    questions: Vec<WebQuestionPrompt>,
}

#[derive(Debug, Clone, Serialize)]
struct WebQuestionPrompt {
    id: String,
    questions: Vec<ToolRequestUserInputQuestion>,
}

struct PendingWebQuestions {
    thread_id: String,
    request_id: AppServerRequestId,
    prompt: WebQuestionPrompt,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WebSessionEntry {
    pub status: &'static str,
    pub id: String,
    pub title: String,
    pub branch: Option<String>,
    pub updated_at: i64,
}

pub(crate) struct WebMetadataSnapshot {
    pub local_workspace: bool,
    pub cwd: PathBuf,
    pub codex_home: PathBuf,
    pub branch: String,
    pub thread_id: Option<String>,
    pub title: String,
    pub model: String,
    pub effort: String,
    pub models: Vec<WebModelOption>,
    pub mode: String,
    pub response: WebResponseView,
    pub persistent_available: bool,
    pub goal: Option<AppThreadGoal>,
    pub token_info: Option<TokenUsageInfo>,
    pub rate_limits: Vec<WebRateLimitView>,
    pub latest_plan_markdown: Option<String>,
    pub running: bool,
}

#[derive(Default)]
pub(crate) struct WebHistory {
    pub items: Vec<Value>,
    pub turn_status: Option<TurnStatus>,
}

#[derive(Debug, Clone)]
pub(crate) enum PendingWebApproval {
    Exec {
        thread_id: ThreadId,
        id: String,
        decisions: Vec<CommandExecutionApprovalDecision>,
        labels: Vec<String>,
    },
    Patch {
        thread_id: ThreadId,
        id: String,
        decisions: Vec<FileChangeApprovalDecision>,
        labels: Vec<String>,
    },
    Permissions {
        thread_id: ThreadId,
        request_id: AppServerRequestId,
        permissions: CoreRequestPermissionProfile,
        labels: Vec<String>,
    },
    McpElicitation {
        thread_id: ThreadId,
        server_name: String,
        request_id: AppServerRequestId,
        labels: Vec<String>,
    },
}

#[derive(Default)]
struct WebRemoteState {
    local_workspace: bool,
    cwd: PathBuf,
    codex_home: PathBuf,
    branch: String,
    thread_id: Option<String>,
    title: String,
    model: String,
    effort: String,
    models: Vec<WebModelOption>,
    mode: String,
    response: WebResponseView,
    persistent_available: bool,
    goal: Option<WebGoalView>,
    meter: WebMeterView,
    rate_limits: Vec<WebRateLimitView>,
    running: bool,
    turn_status: Option<TurnStatus>,
    latest_plan_markdown: Option<String>,
    plan_awaiting_decision: bool,
    plan_context_usage_label: Option<String>,
    items: Vec<Value>,
    pending_approvals: HashMap<String, PendingWebApproval>,
    pending_questions: HashMap<String, PendingWebQuestions>,
    cached_file_changes: HashMap<String, Vec<FileUpdateChange>>,
    next_seq: u64,
}

impl WebRemoteState {
    fn clear_transcript(&mut self) {
        self.items.clear();
        self.pending_approvals.clear();
        self.cached_file_changes.clear();
        self.turn_status = None;
        self.plan_awaiting_decision = false;
        self.plan_context_usage_label = None;
    }

    fn next_id(&mut self, prefix: &str) -> String {
        self.next_seq += 1;
        format!("{prefix}-{}", self.next_seq)
    }

    fn push_item(&mut self, item: Value) {
        self.items.push(item);
        if self.items.len() > MAX_TRANSCRIPT_ITEMS {
            let overflow = self.items.len() - MAX_TRANSCRIPT_ITEMS;
            self.items.drain(0..overflow);
        }
    }

    fn meta_payload(&self) -> WebMetaPayload {
        WebMetaPayload {
            cwd: self.cwd.display().to_string(),
            branch: if self.branch.is_empty() {
                "main".to_string()
            } else {
                self.branch.clone()
            },
            thread_id: self.thread_id.clone(),
            title: if self.title.is_empty() {
                "Current session".to_string()
            } else {
                self.title.clone()
            },
            model: self.model.clone(),
            effort: self.effort.clone(),
            models: self.models.clone(),
            mode: if self.mode.is_empty() {
                "ask".to_string()
            } else {
                self.mode.clone()
            },
            response: self.response.clone(),
            persistent_available: self.persistent_available,
            goal: self.goal.clone(),
            meter: self.meter.clone(),
            rate_limits: self.rate_limits.clone(),
            running: self.running,
        }
    }

    fn snapshot(&self) -> WebSnapshot {
        let meta = self.meta_payload();
        WebSnapshot {
            server_time: now_millis(),
            cwd: meta.cwd,
            branch: meta.branch,
            thread_id: meta.thread_id,
            title: meta.title,
            model: meta.model,
            effort: meta.effort,
            models: meta.models,
            mode: meta.mode,
            response: meta.response,
            persistent_available: meta.persistent_available,
            goal: meta.goal,
            meter: meta.meter,
            rate_limits: meta.rate_limits,
            running: meta.running,
            turn_status: self.turn_status.clone(),
            pending_approval: !self.pending_approvals.is_empty(),
            items: self.items.clone(),
            questions: self
                .pending_questions
                .values()
                .filter(|pending| self.thread_id.as_deref() == Some(pending.thread_id.as_str()))
                .map(|pending| pending.prompt.clone())
                .collect(),
        }
    }
}

struct RunningWebServer {
    config: WebRemoteConfig,
    pairing: Option<Arc<pairing::Pairing>>,
    client_count: Arc<AtomicUsize>,
    shutdown: CancellationToken,
    uploads: Arc<uploads::Uploads>,
}

impl Drop for RunningWebServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

#[derive(Clone)]
struct ServerContext {
    checkpoints: Arc<tokio::sync::Mutex<checkpoints::Store>>,
    port: u16,
    state: Arc<RwLock<WebRemoteState>>,
    events_tx: broadcast::Sender<String>,
    app_event_tx: AppEventSender,
    client_count: Arc<AtomicUsize>,
    pairing: Option<Arc<pairing::Pairing>>,
    shutdown: CancellationToken,
    uploads: Arc<uploads::Uploads>,
    #[cfg(target_os = "linux")]
    cpu: Arc<host_stats::CpuSampler>,
}

pub(crate) struct WebRemoteBridge {
    state: Arc<RwLock<WebRemoteState>>,
    events_tx: broadcast::Sender<String>,
    app_event_tx: AppEventSender,
    running: Option<RunningWebServer>,
    usage_resumes: Mutex<HashMap<ThreadId, (i64, tokio::task::JoinHandle<()>)>>,
    loaded_response_rollouts: Mutex<HashMap<ThreadId, PathBuf>>,
}

impl Drop for WebRemoteBridge {
    fn drop(&mut self) {
        if let Ok(resumes) = self.usage_resumes.get_mut() {
            for (_, task) in resumes.values() {
                task.abort();
            }
        }
    }
}

impl WebRemoteBridge {
    pub(crate) fn new(app_event_tx: AppEventSender) -> Self {
        let (events_tx, _) = broadcast::channel(/*capacity*/ 256);
        Self {
            state: Arc::new(RwLock::new(WebRemoteState::default())),
            events_tx,
            app_event_tx,
            running: None,
            usage_resumes: Mutex::default(),
            loaded_response_rollouts: Mutex::default(),
        }
    }

    pub(crate) fn schedule_usage_resume(
        &self,
        thread_id: ThreadId,
        reset_at: i64,
        retry_delay_secs: i64,
    ) {
        let Ok(mut resumes) = self.usage_resumes.lock() else {
            return;
        };
        if let Some((previous, task)) = resumes.get(&thread_id) {
            if *previous == reset_at && !task.is_finished() {
                return;
            }
            task.abort();
        }
        let tx = self.app_event_tx.clone();
        let task = tokio::spawn(async move {
            if retry_delay_secs > 0 {
                tokio::time::sleep(std::time::Duration::from_secs(retry_delay_secs as u64)).await;
            }
            // Check wall time at least once a minute so system sleep doesn't postpone the reset.
            loop {
                let remaining = reset_at.saturating_sub(chrono::Utc::now().timestamp());
                if remaining <= 0 {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_secs(remaining.min(60) as u64)).await;
            }
            tx.send(AppEvent::WebResumeAfterLimit {
                thread_id,
                reset_at,
            });
        });
        resumes.insert(thread_id, (reset_at, task));
    }

    pub(crate) fn cancel_usage_resume(&self, thread_id: ThreadId) {
        if let Ok(mut resumes) = self.usage_resumes.lock()
            && let Some((_, task)) = resumes.remove(&thread_id)
        {
            task.abort();
        }
    }

    pub(crate) fn running_port(&self) -> Option<u16> {
        self.running_config().map(|config| config.addr.port())
    }

    pub(crate) fn running_config(&self) -> Option<WebRemoteConfig> {
        self.running.as_ref().map(|server| server.config)
    }

    pub(crate) fn client_count(&self) -> usize {
        self.running
            .as_ref()
            .map_or(0, |server| server.client_count.load(Ordering::Relaxed))
    }

    pub(crate) fn start(&mut self, mut config: WebRemoteConfig) -> io::Result<()> {
        let listener = std::net::TcpListener::bind(config.addr)?;
        listener.set_nonblocking(true)?;
        let listener = TcpListener::from_std(listener)?;
        let port = listener.local_addr()?.port();
        config.addr.set_port(port);
        let shutdown = CancellationToken::new();
        let pairing =
            (!config.allow_unauthenticated).then(|| Arc::new(pairing::Pairing::new(port)));
        let client_count = Arc::new(AtomicUsize::new(0));
        let uploads = Arc::new(uploads::Uploads::default());
        let router = build_router(ServerContext {
            checkpoints: Arc::default(),
            port,
            state: Arc::clone(&self.state),
            events_tx: self.events_tx.clone(),
            app_event_tx: self.app_event_tx.clone(),
            client_count: Arc::clone(&client_count),
            pairing: pairing.clone(),
            shutdown: shutdown.clone(),
            uploads: Arc::clone(&uploads),
            #[cfg(target_os = "linux")]
            cpu: Arc::default(),
        });
        let shutdown_for_task = shutdown.clone();
        tokio::spawn(async move {
            let result = axum::serve(listener, router)
                .with_graceful_shutdown(shutdown_for_task.cancelled_owned())
                .await;
            if let Err(err) = result {
                tracing::warn!("web remote server exited with error: {err}");
            }
        });
        self.running = Some(RunningWebServer {
            config,
            pairing,
            client_count,
            shutdown,
            uploads,
        });
        Ok(())
    }

    pub(crate) fn issue_pairing_code(&self) -> Option<(String, u64)> {
        let running = self.running.as_ref()?;
        let pairing = running.pairing.as_ref()?;
        Some((pairing.issue_code(), pairing::PAIRING_LIFETIME.as_secs()))
    }

    pub(crate) fn forget_browsers(&mut self, home: &Path) -> io::Result<u16> {
        let port = self.stop().unwrap_or(DEFAULT_WEB_PORT);
        trusted_browsers::forget(home, port)?;
        Ok(port)
    }

    pub(crate) fn stop(&mut self) -> Option<u16> {
        self.running.take().map(|server| server.config.addr.port())
    }

    fn broadcast(&self, payload: Value) {
        if let Ok(text) = serde_json::to_string(&payload) {
            let _ = self.events_tx.send(text);
        }
    }

    pub(crate) fn publish_context_usage(&self, text: &str) {
        self.broadcast(json!({ "type": "context_usage", "text": text }));
    }

    pub(crate) fn prepare_uploaded_message(
        &self,
        text: String,
        ids: &[uuid::Uuid],
        images_supported: bool,
        local_files_supported: bool,
    ) -> Result<(crate::chatwidget::UserMessage, Vec<String>), &'static str> {
        self.running
            .as_ref()
            .ok_or("The web listener stopped.")?
            .uploads
            .prepare_message(text, ids, images_supported, local_files_supported)
    }

    pub(crate) fn publish_upload_result(&self, request: Option<&str>, error: Option<&str>) {
        self.broadcast(json!({ "type": "upload_result", "request": request, "error": error }));
    }

    pub(crate) fn shows_thread(&self, thread_id: Option<ThreadId>) -> bool {
        let thread_id = thread_id.map(|id| id.to_string());
        self.state
            .read()
            .is_ok_and(|state| state.thread_id == thread_id)
    }

    pub(crate) fn begin_response_mode_restore(&self, thread_id: ThreadId, path: &Path) -> bool {
        let Ok(mut loaded) = self.loaded_response_rollouts.lock() else {
            return false;
        };
        if loaded
            .get(&thread_id)
            .is_some_and(|previous| previous == path)
        {
            return false;
        }
        loaded.insert(thread_id, path.to_path_buf());
        true
    }

    pub(crate) fn sync_metadata(&self, meta: WebMetadataSnapshot) {
        self.sync_session(meta, /*history*/ None);
    }

    pub(crate) fn sync_session(&self, meta: WebMetadataSnapshot, history: Option<WebHistory>) {
        let payload = {
            let Ok(mut state) = self.state.write() else {
                return;
            };
            let switched = state.thread_id != meta.thread_id;
            let has_history = history.is_some();
            if switched {
                state.clear_transcript();
                state.meter = WebMeterView::default();
                state.latest_plan_markdown = None;
            }
            if let Some(mut history) = history {
                // A request can arrive while the listener is starting.
                let pending = state
                    .items
                    .drain(..)
                    .filter(|item| item["type"] == "approval");
                history.items.extend(pending);
                state.items = history.items;
                state.turn_status = history.turn_status;
            }
            state.local_workspace = meta.local_workspace;
            state.cwd = meta.cwd;
            state.codex_home = meta.codex_home;
            state.branch = meta.branch;
            state.thread_id = meta.thread_id;
            if !meta.title.is_empty() {
                state.title = meta.title;
            }
            state.model = meta.model;
            state.effort = meta.effort;
            if !meta.models.is_empty() {
                state.models = meta.models;
            }
            state.mode = meta.mode;
            state.response = meta.response;
            state.persistent_available = meta.persistent_available;
            state.goal = meta.goal.as_ref().map(goal_view_from_protocol);
            if let Some(info) = meta.token_info.as_ref() {
                state.meter = meter_view_from_token_info(info);
            }
            if !meta.rate_limits.is_empty() || switched {
                state.rate_limits = meta.rate_limits;
            }
            if let Some(plan_md) = meta.latest_plan_markdown
                && !plan_md.trim().is_empty()
            {
                state.latest_plan_markdown = Some(plan_md);
            }
            state.running = meta.running;
            if switched || has_history {
                json!({ "type": "snapshot", "snapshot": state.snapshot() })
            } else {
                json!({ "type": "meta_updated", "meta": state.meta_payload() })
            }
        };
        self.broadcast(payload);
    }

    pub(crate) fn record_user_message(&self, text: String, attachments: Vec<String>) {
        let id = {
            let Ok(mut state) = self.state.write() else {
                return;
            };
            let id = state.next_id("user");
            state.push_item(json!({
                "key": id,
                "type": "user",
                "text": text,
                "attachments": attachments,
            }));
            id
        };
        self.broadcast(json!({
            "type": "user_message",
            "id": id,
            "text": text,
            "attachments": attachments,
        }));
    }

    pub(crate) fn record_info(&self, text: String) {
        let id = {
            let Ok(mut state) = self.state.write() else {
                return;
            };
            let id = state.next_id("info");
            state.push_item(json!({
                "key": id,
                "type": "info",
                "text": text,
            }));
            id
        };
        self.broadcast(json!({
            "type": "info",
            "id": id,
            "text": text,
        }));
    }

    pub(crate) fn publish_sessions(&self, sessions: Vec<WebSessionEntry>) {
        self.broadcast(json!({ "type": "session_list", "sessions": sessions }));
    }

    pub(crate) fn finish_navigation(&self, thread_id: Option<ThreadId>, error: Option<&str>) {
        self.broadcast(json!({
            "type": "session_navigation_finished",
            "threadId": thread_id.map(|id| id.to_string()),
            "error": error,
        }));
    }

    pub(crate) fn resolve_questions(
        &self,
        id: &str,
        thread_id: ThreadId,
        answers: &HashMap<String, WebQuestionAnswer>,
    ) -> Option<(AppServerRequestId, ToolRequestUserInputResponse)> {
        let state = self.state.read().ok()?;
        let pending = state.pending_questions.get(id)?;
        if pending.thread_id != thread_id.to_string() {
            return None;
        }
        let answers = pending
            .prompt
            .questions
            .iter()
            .map(|question| {
                let mut values = Vec::new();
                if let Some(answer) = answers.get(&question.id) {
                    if let Some(option) = answer.option
                        && let Some(choice) = question
                            .options
                            .as_ref()
                            .and_then(|options| options.get(option))
                    {
                        values.push(choice.label.clone());
                    }
                    if !answer.text.trim().is_empty()
                        && (question.is_other
                            || question.options.as_ref().is_none_or(Vec::is_empty))
                    {
                        values.push(format!("user_note: {}", answer.text.trim()));
                    }
                }
                (
                    question.id.clone(),
                    ToolRequestUserInputAnswer { answers: values },
                )
            })
            .collect();
        Some((
            pending.request_id.clone(),
            ToolRequestUserInputResponse { answers },
        ))
    }

    pub(crate) fn note_question_request_resolved(
        &self,
        thread_id: &str,
        request_id: &AppServerRequestId,
    ) {
        let Ok(mut state) = self.state.write() else {
            return;
        };
        let id = format!("questions-{thread_id}-{request_id}");
        let removed = state.pending_questions.remove(&id).is_some();
        let visible = state.thread_id.as_deref() == Some(thread_id);
        drop(state);
        if removed && visible {
            self.broadcast(json!({ "type": "questions_resolved", "id": id }));
        }
    }

    pub(crate) fn note_plan_prompt_opened(
        &self,
        markdown: Option<String>,
        context_usage_label: Option<String>,
    ) {
        let final_markdown = {
            let Ok(mut state) = self.state.write() else {
                return;
            };
            if let Some(md) = markdown
                && !md.trim().is_empty()
            {
                state.latest_plan_markdown = Some(md);
            }
            state.plan_awaiting_decision = true;
            state.plan_context_usage_label = context_usage_label.clone();
            let target = state.items.iter_mut().rev().find(|it| it["type"] == "plan");
            if let Some(item) = target {
                item["awaitingDecision"] = json!(true);
                item["contextUsageLabel"] = json!(context_usage_label);
            } else if let Some(md) = state.latest_plan_markdown.clone() {
                let id = state.next_id("plan");
                state.push_item(json!({
                    "key": id,
                    "type": "plan",
                    "markdown": md,
                    "streaming": false,
                    "editing": false,
                    "awaitingDecision": true,
                    "contextUsageLabel": context_usage_label,
                }));
            }
            state.latest_plan_markdown.clone()
        };
        self.broadcast(json!({
            "type": "plan_prompt_opened",
            "markdown": final_markdown,
            "contextUsageLabel": context_usage_label,
        }));
    }

    pub(crate) fn note_plan_updated(&self, markdown: String, clear_prompt: bool) {
        if let Ok(mut state) = self.state.write() {
            state.latest_plan_markdown = Some(markdown.clone());
            if clear_prompt {
                state.plan_awaiting_decision = false;
            }
            if let Some(item) = state.items.iter_mut().rev().find(|it| it["type"] == "plan") {
                item["markdown"] = json!(markdown);
                item["edited"] = json!(true);
                if clear_prompt {
                    item["awaitingDecision"] = json!(false);
                }
            } else {
                let id = state.next_id("plan");
                let awaiting_decision = !clear_prompt && state.plan_awaiting_decision;
                state.push_item(json!({
                    "key": id,
                    "type": "plan",
                    "markdown": markdown,
                    "streaming": false,
                    "editing": false,
                    "edited": true,
                    "awaitingDecision": awaiting_decision,
                }));
            }
        }
        self.broadcast(json!({
            "type": "plan_updated",
            "markdown": markdown,
            "clearPrompt": clear_prompt,
        }));
    }

    pub(crate) fn take_pending_approval(&self, approval_id: &str) -> Option<PendingWebApproval> {
        let Ok(mut state) = self.state.write() else {
            return None;
        };
        state.pending_approvals.remove(approval_id)
    }

    pub(crate) fn mark_approval_resolved(&self, approval_id: &str, decision: &str, label: &str) {
        if let Ok(mut state) = self.state.write() {
            state.pending_approvals.remove(approval_id);
            if let Some(item) = state
                .items
                .iter_mut()
                .find(|it| it["type"] == "approval" && it["id"] == approval_id)
            {
                item["state"] = json!("resolved");
                item["decision"] = json!(decision);
                item["label"] = json!(label);
            }
        }
        self.broadcast(json!({
            "type": "approval_resolved",
            "approvalId": approval_id,
            "decision": decision,
            "label": label,
        }));
    }

    pub(crate) fn observe_server_notification(&self, notification: &ServerNotification) {
        match notification {
            ServerNotification::TurnStarted(_) => {
                if let Ok(mut state) = self.state.write() {
                    state.running = true;
                    state.turn_status = Some(TurnStatus::InProgress);
                }
                self.broadcast(json!({ "type": "turn_started" }));
            }
            ServerNotification::TurnCompleted(n) => {
                if let Ok(mut state) = self.state.write() {
                    state.running = false;
                    state.turn_status = Some(n.turn.status.clone());
                    if let Some(item) = state
                        .items
                        .iter_mut()
                        .rev()
                        .find(|it| it["type"] == "assistant")
                    {
                        item["streaming"] = json!(false);
                    }
                    for item in &mut state.items {
                        if let Some(calls) = item["calls"].as_array_mut() {
                            for call in calls {
                                if let Some(call) = call.as_object_mut()
                                    && call.remove("startedAt").is_some()
                                {
                                    call.insert("verb".to_string(), json!("Stopped"));
                                }
                            }
                        }
                    }
                    if matches!(n.turn.status, TurnStatus::Failed)
                        && let Some(err) = n.turn.error.as_ref()
                    {
                        let id = state.next_id("err");
                        state.push_item(json!({
                            "key": id,
                            "type": "info",
                            "text": err.message,
                        }));
                    }
                }
                self.broadcast(json!({ "type": "turn_completed", "status": n.turn.status }));
            }
            ServerNotification::AgentMessageDelta(n) => {
                let id = format!("asst-{}", n.item_id);
                if let Ok(mut state) = self.state.write() {
                    if let Some(item) = state
                        .items
                        .iter_mut()
                        .find(|it| it["type"] == "assistant" && it["key"] == id)
                    {
                        let prev = item["markdown"].as_str().unwrap_or("");
                        item["markdown"] = json!(format!("{prev}{}", n.delta));
                        item["streaming"] = json!(true);
                    } else {
                        state.push_item(json!({
                            "key": id,
                            "type": "assistant",
                            "markdown": n.delta,
                            "streaming": true,
                        }));
                    }
                }
                self.broadcast(json!({
                    "type": "assistant_delta",
                    "id": id,
                    "delta": n.delta,
                }));
            }
            ServerNotification::ReasoningSummaryTextDelta(n) => {
                let id = format!("think-{}", n.item_id);
                if let Ok(mut state) = self.state.write() {
                    if let Some(item) = state
                        .items
                        .iter_mut()
                        .find(|it| it["type"] == "thinking" && it["key"] == id)
                    {
                        let prev = item["text"].as_str().unwrap_or("");
                        item["text"] = json!(format!("{prev}{}", n.delta));
                    } else {
                        state.push_item(json!({
                            "key": id,
                            "type": "thinking",
                            "duration": "live",
                            "text": n.delta,
                            "expanded": false,
                        }));
                    }
                }
                self.broadcast(json!({
                    "type": "thinking_delta",
                    "id": id,
                    "delta": n.delta,
                }));
            }
            ServerNotification::PlanDelta(n) => {
                let id = format!("plan-{}", n.item_id);
                if let Ok(mut state) = self.state.write() {
                    if let Some(item) = state
                        .items
                        .iter_mut()
                        .find(|it| it["type"] == "plan" && it["streaming"] == true)
                    {
                        let prev = item["markdown"].as_str().unwrap_or("");
                        item["markdown"] = json!(format!("{prev}{}", n.delta));
                    } else {
                        state.push_item(json!({
                            "key": id,
                            "type": "plan",
                            "markdown": n.delta,
                            "streaming": true,
                            "editing": false,
                            "awaitingDecision": false,
                        }));
                    }
                }
                self.broadcast(json!({
                    "type": "plan_delta",
                    "id": id,
                    "delta": n.delta,
                }));
            }
            ServerNotification::TurnPlanUpdated(n) => {
                let plan = turn_plan_item(n);
                if let Ok(mut state) = self.state.write() {
                    // Keep an updated plan with its request, including after a browser reconnect.
                    let start = state
                        .items
                        .iter()
                        .rposition(|it| it["type"] == "user")
                        .unwrap_or(0);
                    if let Some(item) = state.items[start..]
                        .iter_mut()
                        .find(|it| it["type"] == "turn_plan")
                    {
                        *item = plan.clone();
                    } else {
                        state.items.retain(|it| it["type"] != "turn_plan");
                        state.push_item(plan.clone());
                    }
                }
                self.broadcast(json!({
                    "type": "turn_plan_updated",
                    "plan": plan,
                }));
            }
            ServerNotification::ItemStarted(n) => match &n.item.payload {
                ThreadItemPayload::FileChange { id, changes, .. } => {
                    if let Ok(mut state) = self.state.write() {
                        state
                            .cached_file_changes
                            .insert(id.clone(), changes.clone());
                    }
                    for change in changes {
                        self.record_tool_call(
                            "tool_started",
                            WebToolCallView {
                                id: format!("{id}-{}", change.path),
                                verb: "Editing".to_string(),
                                verb_tone: Some("edit".to_string()),
                                arg: change.path.clone(),
                                meta: Vec::new(),
                                kind: "text".to_string(),
                                expanded: false,
                                started_at: Some(
                                    n.started_at_ms.try_into().unwrap_or_else(|_| now_millis()),
                                ),
                                output: None,
                                diff: None,
                            },
                        );
                    }
                }
                ThreadItemPayload::CommandExecution { id, command, .. } => {
                    let call = WebToolCallView {
                        id: id.clone(),
                        verb: "Running".to_string(),
                        verb_tone: Some("bash".to_string()),
                        arg: strip_bash_lc_and_escape(std::slice::from_ref(command)),
                        meta: Vec::new(),
                        kind: "text".to_string(),
                        expanded: false,
                        started_at: Some(
                            n.started_at_ms.try_into().unwrap_or_else(|_| now_millis()),
                        ),
                        output: Some(String::new()),
                        diff: None,
                    };
                    self.record_tool_call("tool_started", call);
                }
                ThreadItemPayload::McpToolCall {
                    id, server, tool, ..
                } => {
                    let call = WebToolCallView {
                        id: id.clone(),
                        verb: "Tool".to_string(),
                        verb_tone: None,
                        arg: format!("{server}/{tool}"),
                        meta: Vec::new(),
                        kind: "text".to_string(),
                        expanded: false,
                        started_at: Some(
                            n.started_at_ms.try_into().unwrap_or_else(|_| now_millis()),
                        ),
                        output: Some(String::new()),
                        diff: None,
                    };
                    self.record_tool_call("tool_started", call);
                }
                _ => {}
            },
            ServerNotification::CommandExecutionOutputDelta(n) => {
                if let Ok(mut state) = self.state.write()
                    && let Some(call) = find_tool_call_mut(&mut state.items, &n.item_id)
                {
                    let prev = call["output"].as_str().unwrap_or("");
                    call["output"] = json!(tool_output_tail(&format!("{prev}{}", n.delta)));
                    drop(state);
                    self.broadcast(json!({ "type": "tool_output_delta", "id": n.item_id, "delta": tool_output_tail(&n.delta) }));
                }
            }
            ServerNotification::ItemCompleted(n) => match &n.item.payload {
                ThreadItemPayload::UserMessage { id, content, .. } => {
                    let text = content
                        .iter()
                        .filter_map(|item| match item {
                            UserInput::Text { text, .. } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    let attachments = image_attachment_names(content);
                    if !text.is_empty() || !attachments.is_empty() {
                        let key = format!("user-{id}");
                        let should_emit = if let Ok(mut state) = self.state.write() {
                            let duplicate = state
                                .items
                                .iter()
                                .rev()
                                .take(4)
                                .any(|it| it["type"] == "user" && it["text"] == text);
                            if !duplicate {
                                state.push_item(json!({
                                    "key": key,
                                    "type": "user",
                                    "text": text,
                                    "attachments": attachments,
                                }));
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if should_emit {
                            self.broadcast(json!({
                                "type": "user_message",
                                "id": key,
                                "text": text,
                                "attachments": attachments,
                            }));
                        }
                    }
                }
                ThreadItemPayload::AgentMessage { id, text, .. } => {
                    let key = format!("asst-{id}");
                    if let Ok(mut state) = self.state.write() {
                        if let Some(item) = state
                            .items
                            .iter_mut()
                            .find(|it| it["type"] == "assistant" && it["key"] == key)
                        {
                            item["markdown"] = json!(text);
                            item["streaming"] = json!(false);
                        } else {
                            state.push_item(json!({
                                "key": key,
                                "type": "assistant",
                                "markdown": text,
                                "streaming": false,
                            }));
                        }
                    }
                    self.broadcast(json!({
                        "type": "assistant_done",
                        "id": key,
                        "markdown": text,
                    }));
                }
                ThreadItemPayload::Plan { id, text } => {
                    let key = format!("plan-{id}");
                    if let Ok(mut state) = self.state.write() {
                        if !text.trim().is_empty() {
                            state.latest_plan_markdown = Some(text.clone());
                        }
                        if let Some(item) = state
                            .items
                            .iter_mut()
                            .find(|it| it["type"] == "plan" && it["streaming"] == true)
                        {
                            item["markdown"] = json!(text);
                            item["streaming"] = json!(false);
                        } else {
                            state.push_item(json!({
                                "key": key,
                                "type": "plan",
                                "markdown": text,
                                "streaming": false,
                                "editing": false,
                                "awaitingDecision": false,
                            }));
                        }
                    }
                    self.broadcast(json!({
                        "type": "plan_completed",
                        "id": key,
                        "markdown": text,
                    }));
                }
                ThreadItemPayload::CommandExecution {
                    id,
                    command,
                    aggregated_output,
                    exit_code,
                    duration_ms,
                    ..
                } => {
                    let mut meta = Vec::new();
                    if let Some(ms) = duration_ms {
                        meta.push(format!("{:.1}s", (*ms as f64) / 1000.0));
                    }
                    if let Some(code) = exit_code {
                        meta.push(format!("exit {code}"));
                    }
                    let call = WebToolCallView {
                        id: id.clone(),
                        verb: "Ran".to_string(),
                        verb_tone: Some("bash".to_string()),
                        arg: strip_bash_lc_and_escape(std::slice::from_ref(command)),
                        meta,
                        kind: "text".to_string(),
                        expanded: false,
                        started_at: None,
                        output: aggregated_output
                            .as_deref()
                            .map(tool_output_tail)
                            .map(ToOwned::to_owned),
                        diff: None,
                    };
                    self.record_tool_call("tool_completed", call);
                }
                ThreadItemPayload::FileChange { id, changes, .. } => {
                    if let Ok(mut state) = self.state.write() {
                        state.cached_file_changes.remove(id);
                    }
                    for change in changes {
                        let parsed = parse_unified_diff_lines(&change.diff);
                        let add = parsed.iter().filter(|l| l.t == "add").count();
                        let del = parsed.iter().filter(|l| l.t == "del").count();
                        let call = WebToolCallView {
                            id: format!("{id}-{}", change.path),
                            verb: "Edited".to_string(),
                            verb_tone: Some("edit".to_string()),
                            arg: change.path.clone(),
                            meta: vec![format!("+{add}"), format!("-{del}")],
                            kind: "diff".to_string(),
                            expanded: false,
                            started_at: None,
                            output: None,
                            diff: Some(parsed),
                        };
                        self.record_tool_call("tool_completed", call);
                    }
                }
                ThreadItemPayload::McpToolCall {
                    id,
                    server,
                    tool,
                    duration_ms,
                    ..
                } => {
                    self.record_tool_call(
                        "tool_completed",
                        WebToolCallView {
                            id: id.clone(),
                            verb: "Tool".to_string(),
                            verb_tone: None,
                            arg: format!("{server}/{tool}"),
                            meta: duration_ms
                                .map(|ms| format!("{:.1}s", (ms as f64) / 1000.0))
                                .into_iter()
                                .collect(),
                            kind: "text".to_string(),
                            expanded: false,
                            started_at: None,
                            output: None,
                            diff: None,
                        },
                    );
                }
                ThreadItemPayload::WebSearch(search) => {
                    self.record_tool_call("tool_completed", web_search_call(search));
                }
                ThreadItemPayload::Reasoning { id, summary, .. } => {
                    let key = format!("think-{id}");
                    let text = summary.join("\n");
                    if !text.trim().is_empty() {
                        if let Ok(mut state) = self.state.write() {
                            if let Some(item) = state
                                .items
                                .iter_mut()
                                .find(|it| it["type"] == "thinking" && it["key"] == key)
                            {
                                item["text"] = json!(text);
                                item["duration"] = json!("done");
                            } else {
                                state.push_item(json!({
                                    "key": key,
                                    "type": "thinking",
                                    "duration": "done",
                                    "text": text,
                                    "expanded": false,
                                }));
                            }
                        }
                        self.broadcast(json!({
                            "type": "thinking_done",
                            "id": key,
                            "duration": "done",
                            "text": text,
                        }));
                    }
                }
                _ => {}
            },
            ServerNotification::ThreadTokenUsageUpdated(n) => {
                let info = crate::chatwidget::token_usage_info_from_app_server_public(
                    n.token_usage.clone(),
                );
                let meter = meter_view_from_token_info(&info);
                let meta = if let Ok(mut state) = self.state.write() {
                    state.meter = meter;
                    state.meta_payload()
                } else {
                    return;
                };
                self.broadcast(json!({ "type": "meta_updated", "meta": meta }));
            }
            ServerNotification::ThreadNameUpdated(n) => {
                let title = n.thread_name.clone().unwrap_or_default();
                let meta = if let Ok(mut state) = self.state.write() {
                    if !title.trim().is_empty() {
                        state.title = title;
                    }
                    state.meta_payload()
                } else {
                    return;
                };
                self.broadcast(json!({ "type": "meta_updated", "meta": meta }));
            }
            ServerNotification::ThreadGoalUpdated(n) => {
                let goal = goal_view_from_protocol(&n.goal);
                if let Ok(mut state) = self.state.write() {
                    state.goal = Some(goal.clone());
                }
                self.broadcast(json!({ "type": "goal_updated", "goal": goal }));
            }
            ServerNotification::ThreadGoalCleared(_) => {
                if let Ok(mut state) = self.state.write() {
                    state.goal = None;
                }
                self.broadcast(json!({ "type": "goal_cleared" }));
            }
            ServerNotification::ServerRequestResolved(n) => {
                let mut resolved_ids = Vec::new();
                if let Ok(state) = self.state.read() {
                    for (id, pending) in &state.pending_approvals {
                        let matched = match pending {
                            PendingWebApproval::Permissions { request_id, .. }
                            | PendingWebApproval::McpElicitation { request_id, .. } => {
                                request_id == &n.request_id
                            }
                            _ => false,
                        };
                        if matched {
                            resolved_ids.push(id.clone());
                        }
                    }
                }
                for id in resolved_ids {
                    self.mark_approval_resolved(&id, "allow", "Resolved in terminal");
                }
            }
            ServerNotification::Error(n) if !n.will_retry => {
                self.record_info(n.error.message.clone());
            }
            _ => {}
        }
    }

    pub(crate) fn observe_server_request(&self, request: &ServerRequest) {
        match request {
            ServerRequest::ToolRequestUserInput { request_id, params } => {
                let id = format!("questions-{}-{request_id}", params.thread_id);
                let prompt = WebQuestionPrompt {
                    id: id.clone(),
                    questions: params.questions.clone(),
                };
                let Ok(mut state) = self.state.write() else {
                    return;
                };
                let visible = state.thread_id.as_deref() == Some(params.thread_id.as_str());
                state.pending_questions.insert(
                    id,
                    PendingWebQuestions {
                        thread_id: params.thread_id.clone(),
                        request_id: request_id.clone(),
                        prompt: prompt.clone(),
                    },
                );
                drop(state);
                if visible {
                    self.broadcast(json!({ "type": "questions_requested", "prompt": prompt }));
                }
            }
            ServerRequest::CommandExecutionRequestApproval { params, .. } => {
                let Ok(thread_id) = ThreadId::from_string(&params.thread_id) else {
                    return;
                };
                let id = params
                    .approval_id
                    .clone()
                    .unwrap_or_else(|| params.item_id.clone());
                let (decisions, options, labels) = build_exec_approval_options(
                    params.available_decisions.as_deref(),
                    params.network_approval_context.is_some(),
                    params
                        .proposed_execpolicy_amendment
                        .as_ref()
                        .map(|a| strip_bash_lc_and_escape(&a.command)),
                    params.proposed_network_policy_amendments.as_deref(),
                    params.additional_permissions.is_some(),
                );
                let title = if params.kind == CommandExecutionApprovalKind::WriteStdin {
                    "Approve terminal input".to_string()
                } else if let Some(net) = params.network_approval_context.as_ref() {
                    format!("Approve network access to {}", net.host)
                } else {
                    "Approve command".to_string()
                };
                let command = params
                    .command
                    .as_deref()
                    .map(|cmd| strip_bash_lc_and_escape(&[cmd.to_string()]));
                let view = WebApprovalView {
                    id: id.clone(),
                    title,
                    command,
                    cwd: params.cwd.as_ref().map(ToString::to_string),
                    reason: params.reason.clone(),
                    permissions_summary: None,
                    diffs: None,
                    options,
                };
                self.insert_approval(
                    id.clone(),
                    PendingWebApproval::Exec {
                        thread_id,
                        id,
                        decisions,
                        labels,
                    },
                    view,
                );
            }
            ServerRequest::FileChangeRequestApproval { params, .. } => {
                let Ok(thread_id) = ThreadId::from_string(&params.thread_id) else {
                    return;
                };
                let id = params.item_id.clone();
                let changes = self
                    .state
                    .read()
                    .ok()
                    .and_then(|state| state.cached_file_changes.get(&id).cloned())
                    .unwrap_or_default();
                let diffs: Vec<WebDiffFile> = changes
                    .iter()
                    .map(|change| {
                        let lines = parse_unified_diff_lines(&change.diff);
                        let add = lines.iter().filter(|l| l.t == "add").count();
                        let del = lines.iter().filter(|l| l.t == "del").count();
                        WebDiffFile {
                            path: change.path.clone(),
                            add,
                            del,
                            lines,
                        }
                    })
                    .collect();
                let (decisions, options, labels) = build_patch_approval_options();
                let view = WebApprovalView {
                    id: id.clone(),
                    title: "Approve file edits".to_string(),
                    command: None,
                    cwd: None,
                    reason: params.reason.clone(),
                    permissions_summary: None,
                    diffs: (!diffs.is_empty()).then_some(diffs),
                    options,
                };
                self.insert_approval(
                    id.clone(),
                    PendingWebApproval::Patch {
                        thread_id,
                        id,
                        decisions,
                        labels,
                    },
                    view,
                );
            }
            ServerRequest::PermissionsRequestApproval { request_id, params } => {
                let Ok(thread_id) = ThreadId::from_string(&params.thread_id) else {
                    return;
                };
                let Ok(permissions) =
                    CoreRequestPermissionProfile::try_from(params.permissions.clone())
                else {
                    return;
                };
                let id = format!("perm-{request_id}");
                let (options, labels) = build_permissions_approval_options();
                let summary = format!("{permissions:#?}");
                let view = WebApprovalView {
                    id: id.clone(),
                    title: "Approve permissions".to_string(),
                    command: None,
                    cwd: Some(params.cwd.to_string()),
                    reason: params.reason.clone(),
                    permissions_summary: Some(summary),
                    diffs: None,
                    options,
                };
                self.insert_approval(
                    id,
                    PendingWebApproval::Permissions {
                        thread_id,
                        request_id: request_id.clone(),
                        permissions,
                        labels,
                    },
                    view,
                );
            }
            ServerRequest::McpServerElicitationRequest { request_id, params } => {
                let Ok(thread_id) = ThreadId::from_string(&params.thread_id) else {
                    return;
                };
                let message = match &params.request {
                    McpServerElicitationRequest::Form { message, .. }
                    | McpServerElicitationRequest::OpenAiForm { message, .. }
                    | McpServerElicitationRequest::OpenAiElicitationForm { message, .. } => {
                        message.clone()
                    }
                    McpServerElicitationRequest::Url { message, url, .. } => {
                        format!("{message}\n{url}")
                    }
                    McpServerElicitationRequest::UserVerification { description, .. } => {
                        description.clone()
                    }
                };
                let id = format!("mcp-{request_id}");
                let (options, labels) = build_mcp_elicitation_options();
                let view = WebApprovalView {
                    id: id.clone(),
                    title: format!("MCP request from {}", params.server_name),
                    command: None,
                    cwd: None,
                    reason: Some(message),
                    permissions_summary: None,
                    diffs: None,
                    options,
                };
                self.insert_approval(
                    id,
                    PendingWebApproval::McpElicitation {
                        thread_id,
                        server_name: params.server_name.clone(),
                        request_id: request_id.clone(),
                        labels,
                    },
                    view,
                );
            }
            _ => {}
        }
    }

    fn insert_approval(&self, id: String, pending: PendingWebApproval, view: WebApprovalView) {
        if let Ok(mut state) = self.state.write() {
            state.pending_approvals.insert(id, pending);
            let key = state.next_id("apr");
            state.push_item(json!({
                "key": key,
                "type": "approval",
                "state": "pending",
                "id": view.id,
                "title": view.title,
                "command": view.command,
                "cwd": view.cwd,
                "reason": view.reason,
                "permissionsSummary": view.permissions_summary,
                "diffs": view.diffs,
                "options": view.options,
            }));
        }
        self.broadcast(json!({
            "type": "approval_requested",
            "approval": view,
        }));
    }

    fn record_tool_call(&self, event_type: &str, call: WebToolCallView) {
        let Ok(call_val) = serde_json::to_value(&call) else {
            return;
        };
        if let Ok(mut state) = self.state.write() {
            if let Some(existing) = find_tool_call_mut(&mut state.items, &call.id) {
                *existing = call_val.clone();
            } else if let Some(last) = state.items.last_mut().filter(|it| it["type"] == "tools")
                && let Some(arr) = last["calls"].as_array_mut()
            {
                arr.push(call_val.clone());
            } else {
                let key = state.next_id("tools");
                state.push_item(json!({
                    "key": key,
                    "type": "tools",
                    "calls": [call_val],
                }));
            }
        }
        self.broadcast(json!({
            "type": event_type,
            "call": call_val,
        }));
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

fn tool_output_tail(text: &str) -> &str {
    &text[text.ceil_char_boundary(text.len().saturating_sub(MAX_TOOL_OUTPUT_BYTES))..]
}

fn image_attachment_names(content: &[UserInput]) -> Vec<String> {
    content
        .iter()
        .filter_map(|item| match item {
            UserInput::Image { .. } => Some("Image".to_string()),
            UserInput::LocalImage { path, .. } => Some(path.file_name().map_or_else(
                || "Image".to_string(),
                |name| name.to_string_lossy().into_owned(),
            )),
            _ => None,
        })
        .collect()
}

fn web_search_call(search: &codex_app_server_protocol::WebSearchItem) -> WebToolCallView {
    use codex_app_server_protocol::WebSearchAction;
    let (verb, arg) = match &search.action {
        Some(WebSearchAction::OpenPage { url }) => {
            ("Opened", url.as_deref().unwrap_or(&search.query))
        }
        Some(WebSearchAction::FindInPage { url, .. }) => {
            ("Searched", url.as_deref().unwrap_or(&search.query))
        }
        _ => ("Searched", search.query.as_str()),
    };
    WebToolCallView {
        id: search.id.clone(),
        verb: verb.to_string(),
        verb_tone: Some("search".to_string()),
        arg: tool_output_tail(arg).to_string(),
        meta: Vec::new(),
        kind: "text".to_string(),
        expanded: false,
        started_at: None,
        output: None,
        diff: None,
    }
}

pub(crate) fn turn_plan_item(notification: &TurnPlanUpdatedNotification) -> Value {
    json!({
        "key": "turn-plan",
        "type": "turn_plan",
        "explanation": notification.explanation,
        "steps": notification.plan,
    })
}

/// Project the newest saved messages onto the same format as the live browser transcript.
pub(crate) fn saved_transcript<'a>(
    newest_first: impl Iterator<Item = &'a ThreadItemPayload>,
) -> Vec<Value> {
    fn excerpt(text: &str) -> std::borrow::Cow<'_, str> {
        if text.len() <= MAX_SAVED_ITEM_BYTES {
            return text.into();
        }
        format!(
            "{}\n\n…",
            &text[..text.floor_char_boundary(MAX_SAVED_ITEM_BYTES)]
        )
        .into()
    }

    let mut items = Vec::new();
    let mut seen = HashSet::new();
    let mut size = 0;
    for payload in newest_first {
        let item = match payload {
            ThreadItemPayload::UserMessage { id, content, .. } => {
                let text = content
                    .iter()
                    .filter_map(|item| match item {
                        UserInput::Text { text, .. } => Some(excerpt(text)),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let attachments = image_attachment_names(content);
                if text.is_empty() && attachments.is_empty() {
                    continue;
                }
                json!({ "key": format!("user-{id}"), "type": "user", "text": excerpt(&text), "attachments": attachments })
            }
            ThreadItemPayload::AgentMessage { id, text, .. } if !text.is_empty() => {
                json!({ "key": format!("asst-{id}"), "type": "assistant", "markdown": excerpt(text) })
            }
            ThreadItemPayload::Plan { id, text } if !text.is_empty() => {
                json!({ "key": format!("plan-{id}"), "type": "assistant", "markdown": excerpt(text) })
            }
            ThreadItemPayload::CommandExecution {
                id,
                command,
                exit_code,
                aggregated_output,
                ..
            } => {
                let key = format!("cmd-{id}");
                json!({ "key": key, "type": "tools", "calls": [{
                    "id": id,
                    "verb": "Ran",
                    "verbTone": "bash",
                    "arg": excerpt(command),
                    "meta": exit_code.map(|code| format!("exit {code}")).into_iter().collect::<Vec<_>>(),
                    "kind": "text",
                    "output": aggregated_output.as_deref().map(tool_output_tail),
                }] })
            }
            ThreadItemPayload::FileChange { id, changes, .. } if !changes.is_empty() => {
                let calls = changes
                    .iter()
                    .take(8)
                    .map(|change| {
                        let diff = (change.diff.len() <= MAX_SAVED_ITEM_BYTES)
                            .then(|| parse_unified_diff_lines(&change.diff));
                        json!({
                            "id": format!("{id}-{}", change.path),
                            "verb": "Edited",
                            "verbTone": "edit",
                            "arg": excerpt(&change.path),
                            "kind": if diff.is_some() { "diff" } else { "text" },
                            "diff": diff,
                        })
                    })
                    .collect::<Vec<_>>();
                json!({ "key": format!("edit-{id}"), "type": "tools", "calls": calls })
            }
            ThreadItemPayload::WebSearch(search) => {
                json!({ "key": format!("search-{}", search.id), "type": "tools", "calls": [web_search_call(search)] })
            }
            _ => continue,
        };
        if !seen.insert(payload.id()) {
            continue;
        }
        size += item.to_string().len();
        if size > MAX_SAVED_TRANSCRIPT_BYTES {
            break;
        }
        items.push(item);
        if items.len() == MAX_SAVED_TRANSCRIPT_ITEMS {
            break;
        }
    }
    let mut grouped: Vec<Value> = Vec::with_capacity(items.len());
    for item in items.into_iter().rev() {
        if item["type"] == "tools"
            && let Some(last) = grouped.last_mut()
            && let Some(calls) = last["calls"].as_array_mut()
        {
            if let Some(additional) = item["calls"].as_array() {
                calls.extend(additional.iter().cloned());
            }
        } else {
            grouped.push(item);
        }
    }
    grouped
}

fn find_tool_call_mut<'a>(items: &'a mut [Value], id: &str) -> Option<&'a mut Value> {
    for item in items.iter_mut().rev() {
        if item["type"] == "tools"
            && let Some(calls) = item["calls"].as_array_mut()
            && let Some(call) = calls.iter_mut().find(|c| c["id"] == id)
        {
            return Some(call);
        }
    }
    None
}

fn goal_view_from_protocol(goal: &AppThreadGoal) -> WebGoalView {
    let status = match goal.status {
        AppThreadGoalStatus::Active => "active",
        AppThreadGoalStatus::Paused => "paused",
        AppThreadGoalStatus::Blocked => "blocked",
        AppThreadGoalStatus::UsageLimited => "usage_limited",
        AppThreadGoalStatus::BudgetLimited => "budget_limited",
        AppThreadGoalStatus::Complete => "complete",
    };
    let usage = if let Some(budget) = goal.token_budget {
        format!(
            "{} / {}",
            format_tokens_compact(goal.tokens_used),
            format_tokens_compact(budget)
        )
    } else {
        crate::goal_display::format_goal_elapsed_seconds(goal.time_used_seconds)
    };
    WebGoalView {
        objective: goal.objective.clone(),
        status: status.to_string(),
        usage,
    }
}

fn meter_view_from_token_info(info: &TokenUsageInfo) -> WebMeterView {
    let window = info
        .model_context_window
        .unwrap_or(DEFAULT_CONTEXT_WINDOW)
        .max(1);
    let last_total = info.last_token_usage.tokens_in_context_window().max(0);
    let pct = ((last_total as f64 / window as f64) * 100.0)
        .clamp(0.0, 100.0)
        .round() as i64;
    let remaining = (window - last_total).max(0);
    WebMeterView {
        pct,
        used: format_tokens_compact(last_total),
        total: format_tokens_compact(window),
        input: format_comma_i64(info.total_token_usage.input_tokens),
        cached: format_comma_i64(info.total_token_usage.cached_input_tokens),
        output: format_comma_i64(info.total_token_usage.output_tokens),
        remaining: format_comma_i64(remaining),
    }
}

fn format_comma_i64(value: i64) -> String {
    codex_protocol::num_format::format_with_separators(value.max(0))
}

fn build_exec_approval_options(
    available: Option<&[CommandExecutionApprovalDecision]>,
    has_network: bool,
    proposed_prefix: Option<String>,
    proposed_network: Option<&[codex_app_server_protocol::NetworkPolicyAmendment]>,
    has_additional_permissions: bool,
) -> (
    Vec<CommandExecutionApprovalDecision>,
    Vec<WebApprovalOption>,
    Vec<String>,
) {
    let decisions: Vec<CommandExecutionApprovalDecision> = if let Some(list) = available
        && !list.is_empty()
    {
        list.to_vec()
    } else {
        let mut fallback = vec![CommandExecutionApprovalDecision::Accept];
        if has_network {
            fallback.push(CommandExecutionApprovalDecision::AcceptForSession);
            if let Some(amendment) = proposed_network.and_then(|list| {
                list.iter()
                    .find(|a| a.action == NetworkPolicyRuleAction::Allow)
            }) {
                fallback.push(
                    CommandExecutionApprovalDecision::ApplyNetworkPolicyAmendment {
                        network_policy_amendment: amendment.clone(),
                    },
                );
            }
        } else if !has_additional_permissions && proposed_prefix.is_some() {
            // Leave amendment out if we don't have the raw struct in fallback mode.
            fallback.push(CommandExecutionApprovalDecision::AcceptForSession);
        }
        fallback.push(CommandExecutionApprovalDecision::Cancel);
        fallback
    };

    let mut options = Vec::new();
    let mut labels = Vec::new();
    for (index, decision) in decisions.iter().enumerate() {
        let (label, tone, shortcut, settled) = match decision {
            CommandExecutionApprovalDecision::Accept => (
                if has_network {
                    "Allow once".to_string()
                } else {
                    "Run command".to_string()
                },
                "primary",
                Some("Y"),
                "Allowed",
            ),
            CommandExecutionApprovalDecision::AcceptForSession => (
                "Allow for session".to_string(),
                "secondary",
                Some("A"),
                "Allowed for session",
            ),
            CommandExecutionApprovalDecision::AcceptWithExecpolicyAmendment {
                execpolicy_amendment,
            } => {
                let prefix = strip_bash_lc_and_escape(&execpolicy_amendment.command);
                (
                    format!("Always allow `{prefix}`"),
                    "secondary",
                    Some("P"),
                    "Allowed with rule",
                )
            }
            CommandExecutionApprovalDecision::ApplyNetworkPolicyAmendment {
                network_policy_amendment,
            } => (
                format!("Allow host {}", network_policy_amendment.host),
                "secondary",
                Some("P"),
                "Allowed host",
            ),
            CommandExecutionApprovalDecision::Decline => {
                ("Decline".to_string(), "danger", Some("N"), "Declined")
            }
            CommandExecutionApprovalDecision::Cancel => {
                ("Cancel turn".to_string(), "danger", Some("N"), "Cancelled")
            }
        };
        options.push(WebApprovalOption {
            index,
            label,
            tone: tone.to_string(),
            shortcut: shortcut.map(ToString::to_string),
        });
        labels.push(settled.to_string());
    }
    (decisions, options, labels)
}

fn build_patch_approval_options() -> (
    Vec<FileChangeApprovalDecision>,
    Vec<WebApprovalOption>,
    Vec<String>,
) {
    let decisions = vec![
        FileChangeApprovalDecision::Accept,
        FileChangeApprovalDecision::AcceptForSession,
        FileChangeApprovalDecision::Cancel,
    ];
    let options = vec![
        WebApprovalOption {
            index: 0,
            label: "Apply edits".to_string(),
            tone: "primary".to_string(),
            shortcut: Some("Y".to_string()),
        },
        WebApprovalOption {
            index: 1,
            label: "Allow these files".to_string(),
            tone: "secondary".to_string(),
            shortcut: Some("A".to_string()),
        },
        WebApprovalOption {
            index: 2,
            label: "Decline".to_string(),
            tone: "danger".to_string(),
            shortcut: Some("N".to_string()),
        },
    ];
    let labels = vec![
        "Applied edits".to_string(),
        "Allowed for session".to_string(),
        "Declined".to_string(),
    ];
    (decisions, options, labels)
}

fn build_permissions_approval_options() -> (Vec<WebApprovalOption>, Vec<String>) {
    let options = vec![
        WebApprovalOption {
            index: 0,
            label: "Grant for this turn".to_string(),
            tone: "primary".to_string(),
            shortcut: Some("Y".to_string()),
        },
        WebApprovalOption {
            index: 1,
            label: "Grant with strict auto review".to_string(),
            tone: "secondary".to_string(),
            shortcut: Some("R".to_string()),
        },
        WebApprovalOption {
            index: 2,
            label: "Grant for session".to_string(),
            tone: "secondary".to_string(),
            shortcut: Some("A".to_string()),
        },
        WebApprovalOption {
            index: 3,
            label: "Deny".to_string(),
            tone: "danger".to_string(),
            shortcut: Some("N".to_string()),
        },
    ];
    let labels = vec![
        "Granted for turn".to_string(),
        "Granted with strict review".to_string(),
        "Granted for session".to_string(),
        "Denied permissions".to_string(),
    ];
    (options, labels)
}

fn build_mcp_elicitation_options() -> (Vec<WebApprovalOption>, Vec<String>) {
    let options = vec![
        WebApprovalOption {
            index: 0,
            label: "Accept".to_string(),
            tone: "primary".to_string(),
            shortcut: Some("Y".to_string()),
        },
        WebApprovalOption {
            index: 1,
            label: "Decline".to_string(),
            tone: "secondary".to_string(),
            shortcut: Some("N".to_string()),
        },
        WebApprovalOption {
            index: 2,
            label: "Cancel".to_string(),
            tone: "danger".to_string(),
            shortcut: None,
        },
    ];
    let labels = vec![
        "Accepted".to_string(),
        "Declined".to_string(),
        "Cancelled".to_string(),
    ];
    (options, labels)
}

/* ---------------------------------------------------------------------------
 * Axum Router & HTTP / WebSocket Handlers
 * ------------------------------------------------------------------------- */

fn build_router(ctx: ServerContext) -> Router {
    Router::new()
        .route("/api/auth", get(|| async { StatusCode::NO_CONTENT }))
        .route("/api/snapshot", get(serve_snapshot))
        .route("/api/previews/{name}", get(previews::serve))
        .route("/api/files", get(serve_files))
        .route("/api/checkpoints", post(checkpoints::handle))
        .route("/api/diff", get(serve_diff))
        .route("/api/host-stats", get(host_stats::read))
        .route(
            "/api/uploads",
            post(uploads::upload).layer(DefaultBodyLimit::max(uploads::MAX_UPLOAD_BYTES)),
        )
        .route("/api/uploads/{id}", delete(uploads::remove))
        .route("/api/plans", get(serve_plans))
        .route("/api/plan-file", post(save_plan_file))
        .route("/ws", get(ws_upgrade))
        .route_layer(middleware::from_fn_with_state(
            ctx.clone(),
            pairing::require_pairing,
        ))
        .route("/", get(serve_ui))
        .route("/index.html", get(serve_ui))
        .route("/health", get(serve_health))
        .route("/api/pair/restore", post(pairing::restore))
        .route(
            "/api/pair",
            post(pairing::pair).layer(DefaultBodyLimit::max(256)),
        )
        .with_state(ctx)
}

async fn serve_ui() -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_FRAME_OPTIONS, "DENY"),
        ],
        UI_HTML
            .replace(
                "/* workspace_motion.css */",
                include_str!("workspace_motion.css"),
            )
            .replace("/* workspace.css */", include_str!("workspace.css"))
            .replace(
                "/* workspace_palette.css */",
                include_str!("workspace_palette.css"),
            )
            .replace("/* workspace.js */", include_str!("workspace.js"))
            .replace(
                "/* workspace_palette.js */",
                include_str!("workspace_palette.js"),
            )
            .replace(
                "/* workspace_tools.js */",
                include_str!("workspace_tools.js"),
            ),
    )
        .into_response()
}

async fn serve_health(State(ctx): State<ServerContext>) -> Json<Value> {
    Json(json!({
        "status": "ok",
        "mode": "live",
        "port": ctx.port,
    }))
}

async fn serve_snapshot(State(ctx): State<ServerContext>) -> Response {
    let Ok(state) = ctx.state.read() else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "state poisoned").into_response();
    };
    Json(state.snapshot()).into_response()
}

async fn serve_files(State(ctx): State<ServerContext>, uri: Uri) -> Json<Vec<String>> {
    let cwd = ctx
        .state
        .read()
        .map(|state| state.cwd.clone())
        .unwrap_or_default();
    let needle = uri
        .query()
        .and_then(|q| {
            q.split('&').find_map(|pair| {
                pair.strip_prefix("q=").map(|val| {
                    urlencoding::decode(val)
                        .map(std::borrow::Cow::into_owned)
                        .unwrap_or_else(|_| val.to_string())
                })
            })
        })
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let files = tokio::task::spawn_blocking(move || walk_workspace_files(&cwd, &needle))
        .await
        .unwrap_or_default();
    Json(files)
}

fn walk_workspace_files(root: &Path, needle: &str) -> Vec<String> {
    if !root.is_dir() {
        return Vec::new();
    }
    let mut results = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut visited = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        if depth > 5 || visited >= MAX_WALK_FILES {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited >= MAX_WALK_FILES {
                break;
            }
            let path = entry.path();
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with('.')
                || matches!(
                    name_str.as_ref(),
                    "target" | "node_modules" | "__pycache__" | "dist" | "build"
                )
            {
                continue;
            }
            if path.is_dir() {
                stack.push((path, depth + 1));
            } else if path.is_file()
                && let Ok(rel) = path.strip_prefix(root)
            {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if needle.is_empty() || rel_str.to_ascii_lowercase().contains(needle) {
                    results.push(rel_str);
                }
            }
        }
    }
    results.sort();
    results.truncate(40);
    results
}

async fn serve_diff(State(ctx): State<ServerContext>, uri: Uri) -> Json<WebDiffResponse> {
    let cwd = ctx
        .state
        .read()
        .map(|state| state.cwd.clone())
        .unwrap_or_default();
    if !cwd.is_dir() {
        return Json(WebDiffResponse::default());
    }
    if uri
        .query()
        .is_some_and(|query| query.split('&').any(|part| part == "accurate=true"))
    {
        return Json(accurate_working_diff(&cwd).await);
    }
    let mut raw = run_git_diff(
        &cwd,
        &["diff", "--no-ext-diff", "--no-textconv", "--unified=3"],
    )
    .await
    .unwrap_or_default();
    if raw.trim().is_empty() {
        raw = run_git_diff(
            &cwd,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--cached",
                "--unified=3",
            ],
        )
        .await
        .unwrap_or_default();
    }
    Json(parse_git_diff(&raw))
}

async fn run_git_diff(cwd: &Path, args: &[&str]) -> Option<String> {
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        tokio::process::Command::new("git")
            .args(["-c", "core.quotePath=false", "-c", "core.fsmonitor=false"])
            .args(args)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .current_dir(cwd)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    (output.status.success() || (args.contains(&"--no-index") && output.status.code() == Some(1)))
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

async fn accurate_working_diff(cwd: &Path) -> WebDiffResponse {
    const DIFF_ARGS: &[&str] = &[
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--diff-algorithm=myers",
        "--minimal",
        "--no-indent-heuristic",
        "--unified=3",
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ];
    let head = run_git_diff(cwd, &["rev-parse", "--verify", "HEAD"]).await;
    let base = match head {
        Some(head) => head,
        None => run_git_diff(cwd, &["hash-object", "-t", "tree", "--stdin"])
            .await
            .unwrap_or_default(),
    };
    let mut args = DIFF_ARGS.to_vec();
    args.extend([base.trim(), "--", "."]);
    let (tracked, untracked) = tokio::join!(
        run_git_diff(cwd, &args),
        run_git_diff(
            cwd,
            &[
                "ls-files",
                "-z",
                "--others",
                "--exclude-standard",
                "--",
                "."
            ]
        ),
    );
    let mut response = parse_git_diff(&tracked.unwrap_or_default());
    let untracked = untracked.unwrap_or_default();
    let untracked: Vec<String> = untracked
        .split_terminator('\0')
        .map(str::to_owned)
        .collect();
    let files = futures::stream::iter(untracked)
        .map(|file| async move {
            let mut args = DIFF_ARGS.to_vec();
            let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
            args.extend(["--no-index", "--", null, file.as_str()]);
            run_git_diff(cwd, &args).await.map(|patch| {
                let mut diff = parse_git_diff(&patch);
                if let [entry] = diff.files.as_mut_slice() {
                    entry.path = file;
                }
                diff
            })
        })
        .buffered(4);
    futures::pin_mut!(files);
    while let Some(file) = files.next().await {
        if let Some(file) = file {
            response.total_add += file.total_add;
            response.total_del += file.total_del;
            response.files.extend(file.files);
        }
    }
    response
}

pub(crate) fn parse_git_diff(raw: &str) -> WebDiffResponse {
    let mut files = Vec::new();
    let mut cur_path: Option<String> = None;
    let mut cur_lines = Vec::new();
    let mut total_add = 0usize;
    let mut total_del = 0usize;

    let flush = |files: &mut Vec<WebDiffFile>,
                 path_opt: &mut Option<String>,
                 lines: &mut Vec<WebDiffLine>| {
        if let Some(path) = path_opt.take()
            && !lines.is_empty()
        {
            let add = lines.iter().filter(|l| l.t == "add").count();
            let del = lines.iter().filter(|l| l.t == "del").count();
            files.push(WebDiffFile {
                path,
                add,
                del,
                lines: std::mem::take(lines),
            });
        } else {
            lines.clear();
        }
    };

    let mut old_ln = 0usize;
    let mut new_ln = 0usize;
    let mut in_hunk = false;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush(&mut files, &mut cur_path, &mut cur_lines);
            let path = rest.rsplit_once(" b/").map(|(_, path)| path.to_string());
            cur_path = path;
            in_hunk = false;
            continue;
        }
        if line.starts_with("@@") {
            let (o, n) = parse_hunk_header(line);
            old_ln = o;
            new_ln = n;
            in_hunk = true;
            cur_lines.push(WebDiffLine {
                t: "hunk".to_string(),
                n: String::new(),
                s: line.to_string(),
            });
            continue;
        }
        if !in_hunk {
            if let Some(path) = line
                .strip_prefix("+++ ")
                .or_else(|| line.strip_prefix("--- "))
                && path != "/dev/null"
            {
                cur_path = Some(git_diff_path(path));
            } else if line.starts_with("Binary files ") {
                cur_lines.push(WebDiffLine {
                    t: "hunk".to_string(),
                    n: String::new(),
                    s: "Binary files differ".to_string(),
                });
            }
            continue;
        }
        if cur_path.is_none() {
            continue;
        }
        if let Some(rest) = line.strip_prefix('+') {
            total_add += 1;
            cur_lines.push(WebDiffLine {
                t: "add".to_string(),
                n: new_ln.to_string(),
                s: rest.to_string(),
            });
            new_ln += 1;
        } else if let Some(rest) = line.strip_prefix('-') {
            total_del += 1;
            cur_lines.push(WebDiffLine {
                t: "del".to_string(),
                n: old_ln.to_string(),
                s: rest.to_string(),
            });
            old_ln += 1;
        } else if let Some(rest) = line.strip_prefix(' ') {
            cur_lines.push(WebDiffLine {
                t: "ctx".to_string(),
                n: new_ln.to_string(),
                s: rest.to_string(),
            });
            old_ln += 1;
            new_ln += 1;
        } else if line == "\\ No newline at end of file" {
            cur_lines.push(WebDiffLine {
                t: "hunk".to_string(),
                n: String::new(),
                s: line.to_string(),
            });
        }
    }
    flush(&mut files, &mut cur_path, &mut cur_lines);
    WebDiffResponse {
        total_add,
        total_del,
        files,
    }
}

fn git_diff_path(path: &str) -> String {
    let path = path.trim_end_matches('\t');
    let path = path
        .strip_prefix('"')
        .and_then(|path| path.strip_suffix('"'))
        .unwrap_or(path);
    path.strip_prefix("a/")
        .or_else(|| path.strip_prefix("b/"))
        .unwrap_or(path)
        .to_string()
}

fn parse_unified_diff_lines(diff: &str) -> Vec<WebDiffLine> {
    let mut out = Vec::new();
    let mut old_ln = 0usize;
    let mut new_ln = 0usize;
    for line in diff.lines() {
        if line.starts_with("@@") {
            let (o, n) = parse_hunk_header(line);
            old_ln = o;
            new_ln = n;
            out.push(WebDiffLine {
                t: "hunk".to_string(),
                n: String::new(),
                s: line.to_string(),
            });
        } else if let Some(rest) = line.strip_prefix('+') {
            out.push(WebDiffLine {
                t: "add".to_string(),
                n: new_ln.to_string(),
                s: rest.to_string(),
            });
            new_ln += 1;
        } else if let Some(rest) = line.strip_prefix('-') {
            out.push(WebDiffLine {
                t: "del".to_string(),
                n: old_ln.to_string(),
                s: rest.to_string(),
            });
            old_ln += 1;
        } else {
            let rest = line.strip_prefix(' ').unwrap_or(line);
            out.push(WebDiffLine {
                t: "ctx".to_string(),
                n: new_ln.to_string(),
                s: rest.to_string(),
            });
            old_ln += 1;
            new_ln += 1;
        }
    }
    out
}

fn parse_hunk_header(line: &str) -> (usize, usize) {
    let mut old_start = 1usize;
    let mut new_start = 1usize;
    for part in line.split_whitespace() {
        if let Some(num) = part.strip_prefix('-') {
            old_start = num
                .split(',')
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(1);
        } else if let Some(num) = part.strip_prefix('+') {
            new_start = num
                .split(',')
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(1);
        }
    }
    (old_start, new_start)
}

async fn serve_plans(State(ctx): State<ServerContext>) -> Json<Value> {
    let (cwd, codex_home, latest_plan) = ctx
        .state
        .read()
        .map(|state| {
            (
                state.cwd.clone(),
                state.codex_home.clone(),
                state.latest_plan_markdown.clone(),
            )
        })
        .unwrap_or_default();
    let plans =
        tokio::task::spawn_blocking(move || discover_plan_files(&cwd, &codex_home, latest_plan))
            .await
            .unwrap_or_default();
    Json(json!({ "plans": plans }))
}

fn discover_plan_files(
    cwd: &Path,
    codex_home: &Path,
    latest_plan: Option<String>,
) -> Vec<WebPlanFileEntry> {
    let mut plans = Vec::new();
    if let Some(markdown) = latest_plan
        && !markdown.trim().is_empty()
    {
        plans.push(WebPlanFileEntry {
            id: "proposed-current".to_string(),
            title: first_heading(&markdown).unwrap_or_else(|| "Proposed plan".to_string()),
            path: "session".to_string(),
            source: "proposed".to_string(),
            editable: true,
            markdown,
        });
    }

    // Approved plan attachments stored under CODEX_HOME/attachments/*/approved-plan.md
    let attachments_dir = codex_home.join("attachments");
    if let Ok(entries) = std::fs::read_dir(&attachments_dir) {
        for entry in entries.flatten() {
            if plans.len() >= MAX_PLAN_FILES {
                break;
            }
            let candidate = entry.path().join("approved-plan.md");
            if candidate.is_file()
                && let Ok(bytes) = std::fs::read(&candidate)
                && bytes.len() <= MAX_PLAN_FILE_BYTES
                && let Ok(markdown) = String::from_utf8(bytes)
            {
                let id = format!("approved-{}", entry.file_name().to_string_lossy());
                plans.push(WebPlanFileEntry {
                    id,
                    title: first_heading(&markdown).unwrap_or_else(|| "Approved plan".to_string()),
                    path: candidate.to_string_lossy().into_owned(),
                    source: "approved".to_string(),
                    editable: false,
                    markdown,
                });
            }
        }
    }

    // Workspace *plan*.md / PLAN.md files strictly inside cwd
    if cwd.is_dir() {
        let mut stack = vec![(cwd.to_path_buf(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            if depth > 4 || plans.len() >= MAX_PLAN_FILES {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                if plans.len() >= MAX_PLAN_FILES {
                    break;
                }
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.')
                    || matches!(name.as_str(), "target" | "node_modules" | "__pycache__")
                {
                    continue;
                }
                if path.is_dir() {
                    stack.push((path, depth + 1));
                } else if path.is_file() {
                    let lower = name.to_ascii_lowercase();
                    if lower.ends_with(".md")
                        && lower.contains("plan")
                        && let Ok(bytes) = std::fs::read(&path)
                        && bytes.len() <= MAX_PLAN_FILE_BYTES
                        && let Ok(markdown) = String::from_utf8(bytes)
                        && let Ok(rel) = path.strip_prefix(cwd)
                    {
                        let rel_str = rel.to_string_lossy().replace('\\', "/");
                        plans.push(WebPlanFileEntry {
                            id: format!("ws-{rel_str}"),
                            title: first_heading(&markdown).unwrap_or_else(|| name.clone()),
                            path: rel_str,
                            source: "workspace".to_string(),
                            editable: true,
                            markdown,
                        });
                    }
                }
            }
        }
    }

    plans
}

fn first_heading(markdown: &str) -> Option<String> {
    markdown.lines().find_map(|line| {
        let trimmed = line.trim();
        trimmed
            .strip_prefix("# ")
            .or_else(|| trimmed.strip_prefix("## "))
            .map(|h| h.trim().to_string())
            .filter(|h| !h.is_empty())
    })
}

#[derive(Deserialize)]
struct SavePlanFileRequest {
    path: String,
    markdown: String,
}

async fn save_plan_file(
    State(ctx): State<ServerContext>,
    Json(req): Json<SavePlanFileRequest>,
) -> Response {
    let cwd = ctx
        .state
        .read()
        .map(|state| state.cwd.clone())
        .unwrap_or_default();
    let rel_path = PathBuf::from(&req.path);
    if rel_path.is_absolute()
        || !req.path.to_ascii_lowercase().ends_with(".md")
        || rel_path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return (StatusCode::BAD_REQUEST, "invalid plan file path").into_response();
    }
    let Ok(canonical_cwd) = std::fs::canonicalize(&cwd) else {
        return (StatusCode::BAD_REQUEST, "workspace unavailable").into_response();
    };
    let target = cwd.join(&rel_path);
    let Ok(canonical_target) = std::fs::canonicalize(&target) else {
        return (StatusCode::BAD_REQUEST, "plan file does not exist").into_response();
    };
    if !canonical_target.starts_with(&canonical_cwd) {
        return (StatusCode::BAD_REQUEST, "path escapes workspace").into_response();
    }
    if req.markdown.len() > MAX_PLAN_FILE_BYTES {
        return (StatusCode::BAD_REQUEST, "plan file too large").into_response();
    }
    match tokio::fs::write(&canonical_target, req.markdown.as_bytes()).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}

async fn ws_upgrade(ws: WebSocketUpgrade, State(ctx): State<ServerContext>) -> Response {
    let shutdown = ctx.shutdown.clone();
    ws.on_upgrade(move |socket| async move {
        tokio::select! {
            biased;
            () = shutdown.cancelled() => {}
            () = handle_ws_client(socket, ctx) => {}
        }
    })
}

struct ClientCountGuard(Arc<AtomicUsize>);
impl Drop for ClientCountGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

async fn handle_ws_client(socket: WebSocket, ctx: ServerContext) {
    ctx.client_count.fetch_add(1, Ordering::Relaxed);
    let _guard = ClientCountGuard(Arc::clone(&ctx.client_count));

    let (mut sender, mut receiver) = socket.split();
    let mut rx = ctx.events_tx.subscribe();

    // Send initial authoritative snapshot immediately on connect.
    let snapshot_text = ctx.state.read().ok().and_then(|state| {
        serde_json::to_string(&json!({ "type": "snapshot", "snapshot": state.snapshot() })).ok()
    });
    if let Some(text) = snapshot_text
        && sender.send(Message::Text(text.into())).await.is_err()
    {
        return;
    }

    loop {
        tokio::select! {
            message = rx.recv() => {
                // A behind client reconnects and receives a fresh snapshot.
                let Ok(message) = message else { break };
                if sender.send(Message::Text(message.into())).await.is_err() {
                    break;
                }
            }
            frame = receiver.next() => match frame {
                Some(Ok(Message::Text(text))) => {
                    if let Ok(action) = serde_json::from_str::<WebClientAction>(&text) {
                        ctx.app_event_tx.send(AppEvent::WebRemoteClientAction(action));
                    }
                }
                None | Some(Err(_) | Ok(Message::Close(_))) => break,
                _ => {}
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use codex_app_server_protocol::ExecPolicyAmendment;
    use pretty_assertions::assert_eq;
    use tokio::sync::mpsc::unbounded_channel;

    #[test]
    fn parse_web_command_args_handles_defaults_ports_and_controls() {
        let loopback = |port| {
            Ok(WebRemoteCommand::Start(WebRemoteConfig {
                addr: SocketAddrV4::new(Ipv4Addr::LOCALHOST, port),
                allow_unauthenticated: false,
            }))
        };
        assert_eq!(parse_web_command_args(""), loopback(9000));
        assert_eq!(parse_web_command_args("8080"), loopback(8080));
        assert_eq!(parse_web_command_args("--port 8123"), loopback(8123));
        assert_eq!(parse_web_command_args("--port=7777"), loopback(7777));
        assert_eq!(
            parse_web_command_args("--host 0.0.0.0 --port=8123"),
            Ok(WebRemoteCommand::Start(WebRemoteConfig {
                addr: SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 8123),
                allow_unauthenticated: false,
            }))
        );
        assert_eq!(
            parse_web_command_args("8123 --dangerously-use-unauthed --host 0.0.0.0"),
            Ok(WebRemoteCommand::Start(WebRemoteConfig {
                addr: SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 8123),
                allow_unauthenticated: true,
            }))
        );
        assert_eq!(
            parse_web_command_args("8123 --host=127.0.0.1"),
            loopback(8123)
        );
        assert_eq!(
            parse_web_command_args("status"),
            Ok(WebRemoteCommand::Status)
        );
        assert_eq!(parse_web_command_args("stop"), Ok(WebRemoteCommand::Stop));
        assert_eq!(parse_web_command_args("off"), Ok(WebRemoteCommand::Stop));
        assert_eq!(parse_web_command_args("pair"), Ok(WebRemoteCommand::Pair));
        assert_eq!(
            parse_web_command_args("forget"),
            Ok(WebRemoteCommand::Forget)
        );
        assert!(parse_web_command_args("0").is_err());
        assert!(parse_web_command_args("abc").is_err());
        assert!(parse_web_command_args("9000 extra").is_err());
        assert!(parse_web_command_args("--host 192.0.2.1").is_err());
        assert!(parse_web_command_args("--host").is_err());
    }

    #[test]
    fn effort_parsing_supports_persistent_and_extended_modes() {
        assert_eq!(
            parse_reasoning_effort("persistent"),
            ReasoningEffort::Persistent
        );
        assert_eq!(
            effort_display_label(&ReasoningEffort::Persistent),
            "Persistent"
        );
        assert_eq!(parse_reasoning_effort("xhigh"), ReasoningEffort::XHigh);
        assert_eq!(effort_display_label(&ReasoningEffort::XHigh), "Extra high");
        assert_eq!(parse_reasoning_effort("max"), ReasoningEffort::Max);
        assert_eq!(effort_display_label(&ReasoningEffort::Max), "Max");
        assert_eq!(parse_reasoning_effort("ultra"), ReasoningEffort::Ultra);
        assert_eq!(effort_display_label(&ReasoningEffort::Ultra), "Ultra");
    }

    #[test]
    fn builds_real_exec_patch_permissions_and_mcp_approval_options() {
        let amendment = ExecPolicyAmendment {
            command: vec!["cargo".into(), "test".into()],
        };
        let (exec_dec, exec_opts, _) = build_exec_approval_options(
            Some(&[
                CommandExecutionApprovalDecision::Accept,
                CommandExecutionApprovalDecision::AcceptWithExecpolicyAmendment {
                    execpolicy_amendment: amendment,
                },
                CommandExecutionApprovalDecision::Cancel,
            ]),
            false,
            None,
            None,
            false,
        );
        assert_eq!(exec_dec.len(), 3);
        assert_eq!(exec_opts[0].label, "Run command");
        assert!(exec_opts[1].label.contains("cargo test"));
        assert_eq!(exec_opts[2].label, "Cancel turn");

        let (patch_dec, patch_opts, _) = build_patch_approval_options();
        assert_eq!(patch_dec.len(), 3);
        assert_eq!(patch_opts[0].label, "Apply edits");

        let (perm_opts, _) = build_permissions_approval_options();
        assert_eq!(perm_opts.len(), 4);
        assert_eq!(perm_opts[1].shortcut.as_deref(), Some("R"));

        let (mcp_opts, _) = build_mcp_elicitation_options();
        assert_eq!(mcp_opts.len(), 3);
    }

    #[test]
    fn parses_git_diff_hunks_and_counts() {
        let sample = "\
diff --git a/src/lib.rs b/src/lib.rs
index 1111111..2222222 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,3 +1,4 @@
 fn a() {}
-let x = 1;
+let x = 2;
+let y = 3;
";
        let parsed = parse_git_diff(sample);
        assert_eq!(parsed.total_add, 2);
        assert_eq!(parsed.total_del, 1);
        assert_eq!(parsed.files.len(), 1);
        assert_eq!(parsed.files[0].path, "src/lib.rs");
    }

    #[tokio::test]
    async fn accurate_diff_includes_index_worktree_and_untracked_files() {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        std::fs::write(dir.join("staged file"), "old\n").unwrap();
        std::fs::write(dir.join("working file"), "old\n").unwrap();
        git(&["add", "."]);
        git(&[
            "-c",
            "user.name=Codey",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "Initial",
        ]);
        std::fs::write(dir.join("staged file"), "new\n").unwrap();
        git(&["add", "staged file"]);
        std::fs::write(dir.join("working file"), "++ changed\n").unwrap();
        std::fs::write(dir.join("new file"), "untracked\n").unwrap();

        let diff = accurate_working_diff(dir).await;
        assert_eq!((diff.total_add, diff.total_del), (3, 2));
        assert!(diff.files.iter().any(|file| file.path == "staged file"));
        assert!(diff.files.iter().any(|file| file.path == "new file"));
        assert!(diff.files.iter().any(|file| {
            file.path == "working file"
                && file
                    .lines
                    .iter()
                    .any(|line| line.t == "add" && line.s == "++ changed")
        }));
    }

    #[test]
    fn discovers_proposed_approved_and_workspace_plans() {
        let ws = tempfile::tempdir().expect("ws tempdir");
        let home = tempfile::tempdir().expect("home tempdir");
        std::fs::write(ws.path().join("PLAN.md"), "# Workspace Plan\n- step 1\n").unwrap();
        let att_dir = home.path().join("attachments").join("abc");
        std::fs::create_dir_all(&att_dir).unwrap();
        std::fs::write(att_dir.join("approved-plan.md"), "# Approved Plan\nDone\n").unwrap();

        let plans = discover_plan_files(
            ws.path(),
            home.path(),
            Some("# Proposed Plan\nDetails".to_string()),
        );
        assert_eq!(plans.len(), 3);
        assert_eq!(plans[0].source, "proposed");
        assert_eq!(plans[1].source, "approved");
        assert_eq!(plans[2].source, "workspace");
    }

    async fn http_request(
        addr: SocketAddrV4,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&str>,
    ) -> (u16, String, String) {
        use tokio::io::AsyncReadExt;
        use tokio::io::AsyncWriteExt;
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
        for (name, value) in headers {
            req.push_str(&format!("{name}: {value}\r\n"));
        }
        if let Some(body) = body {
            req.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            ));
        }
        req.push_str("\r\n");
        req.push_str(body.unwrap_or_default());
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut resp = String::new();
        stream.read_to_string(&mut resp).await.unwrap();
        let (head, body) = resp.split_once("\r\n\r\n").unwrap_or((&resp, ""));
        let status: u16 = head
            .lines()
            .next()
            .unwrap_or("")
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        (status, head.to_string(), body.to_string())
    }

    fn test_metadata(home: &Path, thread_id: &str) -> WebMetadataSnapshot {
        WebMetadataSnapshot {
            local_workspace: true,
            cwd: home.to_path_buf(),
            codex_home: home.to_path_buf(),
            branch: String::new(),
            thread_id: Some(thread_id.to_string()),
            title: String::new(),
            model: String::new(),
            effort: String::new(),
            models: Vec::new(),
            mode: String::new(),
            response: WebResponseView::default(),
            persistent_available: false,
            goal: None,
            token_info: None,
            rate_limits: Vec::new(),
            latest_plan_markdown: None,
            running: false,
        }
    }

    async fn start_on(bridge: &mut WebRemoteBridge, port: u16) -> SocketAddrV4 {
        let config = WebRemoteConfig {
            addr: SocketAddrV4::new(Ipv4Addr::LOCALHOST, port),
            allow_unauthenticated: false,
        };
        // The previous listener releases its port asynchronously.
        for _ in 0..200 {
            if bridge.start(config).is_ok() {
                return bridge.running_config().unwrap().addr;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("web remote could not bind port {port}");
    }

    fn cookie_named<'a>(head: &'a str, prefix: &str) -> Option<&'a str> {
        head.lines()
            .filter_map(|line| line.strip_prefix("set-cookie: "))
            .find(|cookie| cookie.starts_with(prefix))
    }

    #[tokio::test]
    async fn trusted_browser_survives_a_restart_until_forgotten() {
        let home = tempfile::tempdir().unwrap();
        let (tx, _rx) = unbounded_channel();
        let mut bridge = WebRemoteBridge::new(AppEventSender::new(tx));
        bridge.sync_metadata(test_metadata(home.path(), "thread"));
        let addr = start_on(&mut bridge, /*port*/ 0).await;
        let origin = format!("http://{addr}");
        let own_origin = [("Origin", origin.as_str())];
        let restore = "/api/pair/restore";

        let (code, _) = bridge.issue_pairing_code().unwrap();
        let body = json!({"code": code}).to_string();
        let (status, head, _) =
            http_request(addr, "POST", "/api/pair", &own_origin, Some(&body)).await;
        assert_eq!(status, 204);
        assert_eq!(cookie_named(&head, "codey_trust_"), None);

        let (code, _) = bridge.issue_pairing_code().unwrap();
        let body = json!({"code": code, "trust": true}).to_string();
        let (status, head, _) =
            http_request(addr, "POST", "/api/pair", &own_origin, Some(&body)).await;
        assert_eq!(status, 204);
        let session = cookie_named(&head, "codey_web_").unwrap();
        let session = session.split(';').next().unwrap().to_string();
        let trust = cookie_named(&head, "codey_trust_").unwrap();
        assert!(
            trust.contains("; Path=/api/pair/restore; Max-Age=2592000; HttpOnly; SameSite=Strict")
        );
        let trust = trust.split(';').next().unwrap().to_string();

        bridge.stop();
        let addr = start_on(&mut bridge, addr.port()).await;
        let old_session = [("Cookie", session.as_str())];
        let auth = http_request(addr, "GET", "/api/auth", &old_session, None).await;
        assert_eq!(auth.0, 401);
        let foreign = [
            ("Origin", "http://example.invalid"),
            ("Cookie", trust.as_str()),
        ];
        assert_eq!(
            http_request(addr, "POST", restore, &foreign, None).await.0,
            403
        );
        assert_eq!(
            http_request(addr, "POST", restore, &own_origin, None)
                .await
                .0,
            401
        );
        let trusted = [("Origin", origin.as_str()), ("Cookie", trust.as_str())];
        let (status, head, _) = http_request(addr, "POST", restore, &trusted, None).await;
        assert_eq!(status, 204);
        let session = cookie_named(&head, "codey_web_").unwrap();
        let session = [("Cookie", session.split(';').next().unwrap())];
        let auth = http_request(addr, "GET", "/api/auth", &session, None).await;
        assert_eq!(auth.0, 204);

        assert_eq!(bridge.forget_browsers(home.path()).unwrap(), addr.port());
        assert!(bridge.running_config().is_none());
        let addr = start_on(&mut bridge, addr.port()).await;
        assert_eq!(
            http_request(addr, "POST", restore, &trusted, None).await.0,
            401
        );

        bridge.sync_metadata(test_metadata(&home.path().join("missing"), "thread"));
        let (code, _) = bridge.issue_pairing_code().unwrap();
        let body = json!({"code": code, "trust": true}).to_string();
        let (status, head, _) =
            http_request(addr, "POST", "/api/pair", &own_origin, Some(&body)).await;
        assert_eq!(status, 204);
        assert!(head.contains("x-codey-trust: unavailable"));
        assert!(cookie_named(&head, "codey_web_").is_some());
        assert_eq!(cookie_named(&head, "codey_trust_"), None);
    }

    #[test]
    fn snapshots_keep_the_last_turn_status_until_the_session_changes() {
        let home = tempfile::tempdir().unwrap();
        let (tx, _rx) = unbounded_channel();
        let bridge = WebRemoteBridge::new(AppEventSender::new(tx));
        let status = || {
            serde_json::to_value(bridge.state.read().unwrap().snapshot()).unwrap()["turnStatus"]
                .clone()
        };
        bridge.sync_session(
            test_metadata(home.path(), "first"),
            Some(WebHistory {
                items: Vec::new(),
                turn_status: Some(TurnStatus::Interrupted),
            }),
        );
        assert_eq!(status(), "interrupted");
        bridge.sync_metadata(test_metadata(home.path(), "first"));
        assert_eq!(status(), "interrupted");
        bridge.sync_metadata(test_metadata(home.path(), "second"));
        assert_eq!(status(), Value::Null);
    }

    #[tokio::test]
    async fn live_http_and_ws_round_trip_and_plan_traversal_guard() {
        let ws = tempfile::tempdir().expect("ws tempdir");
        std::fs::write(ws.path().join("plan.md"), "# Plan\nInitial").unwrap();
        let (tx, mut rx) = unbounded_channel();
        let mut bridge = WebRemoteBridge::new(AppEventSender::new(tx));
        bridge.sync_metadata(WebMetadataSnapshot {
            local_workspace: true,
            cwd: ws.path().to_path_buf(),
            codex_home: ws.path().to_path_buf(),
            branch: "main".to_string(),
            thread_id: Some("thr-1".to_string()),
            title: "Test thread".to_string(),
            model: "gpt-6.3-astra".to_string(),
            effort: "persistent".to_string(),
            models: Vec::new(),
            mode: "plan".to_string(),
            response: WebResponseView::default(),
            persistent_available: true,
            goal: None,
            token_info: None,
            rate_limits: vec![WebRateLimitView {
                label: "5-hour limit".to_string(),
                used_pct: 22,
                resets_at: Some("3h 12m".to_string()),
                resets_at_unix: Some(1_800_000_000),
            }],
            latest_plan_markdown: Some("# Live Plan\n- check".to_string()),
            running: false,
        });

        bridge
            .start(WebRemoteConfig {
                addr: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0),
                allow_unauthenticated: false,
            })
            .unwrap();
        let addr = bridge.running_config().unwrap().addr;
        let origin = format!("http://{addr}");
        let (code, _) = bridge.issue_pairing_code().unwrap();

        let (status, _, body) = http_request(addr, "GET", "/health", &[], None).await;
        assert_eq!(status, 200);
        let health: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(health["mode"], "live");
        assert_eq!(health["port"], addr.port());

        for path in [
            "/api/auth",
            "/api/previews/test.png",
            "/api/snapshot",
            "/api/plans",
            "/api/files",
            "/api/diff",
        ] {
            assert_eq!(http_request(addr, "GET", path, &[], None).await.0, 401);
        }
        let ws_url = format!("ws://{addr}/ws");
        let unpaired = tokio_tungstenite::connect_async(&ws_url).await.unwrap_err();
        assert!(
            matches!(unpaired, tokio_tungstenite::tungstenite::Error::Http(response) if response.status() == 401)
        );

        let body = json!({"code": code}).to_string();
        let foreign_origin = [("Origin", "http://example.invalid")];
        assert_eq!(
            http_request(addr, "POST", "/api/pair", &foreign_origin, Some(&body))
                .await
                .0,
            403
        );
        let own_origin = [("Origin", origin.as_str())];
        let (status, headers, _) =
            http_request(addr, "POST", "/api/pair", &own_origin, Some(&body)).await;
        assert_eq!(status, 204);
        let cookie = headers
            .lines()
            .find_map(|line| line.strip_prefix("set-cookie: "))
            .unwrap();
        assert!(cookie.contains("; HttpOnly; SameSite=Strict"));
        let cookie = cookie.split(';').next().unwrap();
        let paired = [("Cookie", cookie)];
        let (_, _, html) = http_request(addr, "GET", "/", &[], None).await;
        assert!(html.contains("function openDesk("));
        assert!(html.contains("function checkpoints("));
        let list = json!({"action":"list", "cwd": ws.path()}).to_string();
        let path = "/api/checkpoints";
        assert_eq!(
            http_request(addr, "POST", path, &own_origin, Some(&list))
                .await
                .0,
            401
        );
        let headers = [("Origin", origin.as_str()), ("Cookie", cookie)];
        let (status, _, result) = http_request(addr, "POST", path, &headers, Some(&list)).await;
        assert_eq!(status, 200);
        assert_eq!(
            serde_json::from_str::<Value>(&result).unwrap(),
            json!({"ids":[]})
        );

        assert_eq!(
            http_request(addr, "GET", "/api/auth", &paired, None)
                .await
                .0,
            204
        );
        assert_eq!(
            http_request(addr, "POST", "/api/pair", &own_origin, Some(&body))
                .await
                .0,
            410
        );

        let (status, _, body) = http_request(addr, "GET", "/api/snapshot", &paired, None).await;
        assert_eq!(status, 200);
        let snap: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(snap["model"], "gpt-6.3-astra");
        assert_eq!(snap["effort"], "persistent");
        assert_eq!(snap["rateLimits"][0]["label"], "5-hour limit");
        assert_eq!(snap["rateLimits"][0]["usedPct"], 22);
        assert_eq!(snap["rateLimits"][0]["resetsAt"], "3h 12m");
        assert_eq!(snap["rateLimits"][0]["resetsAtUnix"], 1_800_000_000);

        let (status, _, body) = http_request(addr, "GET", "/api/plans", &paired, None).await;
        assert_eq!(status, 200);
        let plans: Value = serde_json::from_str(&body).unwrap();
        assert!(!plans["plans"].as_array().unwrap().is_empty());

        let (bad_status, _, _) = http_request(
            addr,
            "POST",
            "/api/plan-file",
            &[("Origin", &origin), ("Cookie", cookie)],
            Some(r#"{"path":"../escape.md","markdown":"nope"}"#),
        )
        .await;
        assert_eq!(bad_status, 400);

        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut request = ws_url.into_client_request().unwrap();
        request
            .headers_mut()
            .insert(header::COOKIE, cookie.parse().unwrap());
        request
            .headers_mut()
            .insert(header::ORIGIN, "http://example.invalid".parse().unwrap());
        let wrong_origin = tokio_tungstenite::connect_async(request.clone())
            .await
            .unwrap_err();
        assert!(
            matches!(wrong_origin, tokio_tungstenite::tungstenite::Error::Http(response) if response.status() == 403)
        );
        request
            .headers_mut()
            .insert(header::ORIGIN, origin.parse().unwrap());
        let (mut ws_stream, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        let first = ws_stream.next().await.unwrap().unwrap();
        let first_json: Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
        assert_eq!(first_json["type"], "snapshot");

        ws_stream
            .send(tokio_tungstenite::tungstenite::Message::Text(
                json!({ "type": "send_message", "text": "hello" })
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();

        let event = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            event,
            AppEvent::WebRemoteClientAction(WebClientAction::SendMessage { text, .. }) if text == "hello"
        ));

        assert_eq!(bridge.stop(), Some(addr.port()));
        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), ws_stream.next())
            .await
            .unwrap();
        assert!(matches!(
            frame,
            None | Some(Err(_)) | Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_)))
        ));

        bridge
            .start(WebRemoteConfig {
                addr: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0),
                allow_unauthenticated: true,
            })
            .unwrap();
        let addr = bridge.running_config().unwrap().addr;
        assert!(bridge.issue_pairing_code().is_none());
        assert_eq!(
            http_request(addr, "GET", "/api/auth", &[], None).await.0,
            204
        );
        assert_eq!(
            http_request(addr, "GET", "/api/snapshot", &[], None)
                .await
                .0,
            200
        );
    }
}
