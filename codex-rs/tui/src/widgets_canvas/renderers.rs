//! Shared snapshot types, body actions, and renderer dispatch for workflow widgets.

use std::time::Instant;

use codex_config::types::CopyOnSelect;
use codex_config::types::NotificationCondition;
use codex_config::types::RightClickPaste;
use codex_config::types::SessionPickerViewMode;
use codex_config::types::WidgetsMode;
use codex_protocol::ThreadId;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

use crate::chatwidget::activity::ActivitySnapshot;
use crate::config_panel::ConfigPreference;
use crate::host_stats::HostResourcesSnapshot;
use crate::motion::MotionMode;
use crate::sidebar_chooser::AgentRow;
use crate::status::RateLimitSnapshotDisplay;
use crate::token_usage::TokenUsageInfo;
use crate::tui::FrameRequester;

use super::WidgetId;
use super::ui::SliderTarget;
use super::ui::WidgetLocalState;
use super::ui::WidgetPaintCtx;
use super::widgets::renderer_for;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum WidgetBodyAction {
    // Local UI-only actions handled directly by WidgetCanvasState
    ArmCompactConfirm,
    CancelCompactConfirm,
    ToggleExpandedRow(String),
    TogglePaused,
    SelectTab(usize),

    // App-level actions dispatched to App
    OpenSubagent(ThreadId),
    RefreshRateLimits,
    OpenModelPicker,
    OpenPermissionsPicker,
    OpenDiff,
    ConfirmCompact,
    WebRemoteStart,
    WebRemotePair,
    WebRemoteStop,
    OpenMcp { verbose: bool },
    RefreshHostResources,
    RefreshContextBreakdown,
    SavePreference(ConfigPreference),
    SetWidgetsMode(WidgetsMode),
    CycleTheme { delta: i8 },
    OpenThemePicker,
    OpenFullSettings,
    TestNotification,
}

#[derive(Debug, Clone)]
pub(crate) struct WidgetBodyTarget {
    pub(crate) area: Rect,
    pub(crate) action: WidgetBodyAction,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SessionWidgetSnapshot {
    pub(crate) model: String,
    pub(crate) reasoning_effort: Option<String>,
    pub(crate) is_plan_mode: bool,
    pub(crate) sandbox_label: String,
    pub(crate) approval_label: String,
    pub(crate) cwd_label: String,
    pub(crate) goal_summary: Option<(String, bool)>,
    pub(crate) web_remote_port: Option<u16>,
    pub(crate) web_remote_clients: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct SettingsWidgetSnapshot {
    pub(crate) theme_name: String,
    pub(crate) animations: bool,
    pub(crate) collapse_turn_details: bool,
    pub(crate) status_line_colors: bool,
    pub(crate) composer_stars: bool,
    pub(crate) widgets_mode: WidgetsMode,
    pub(crate) mouse_scroll_speed: f64,
    pub(crate) copy_on_select: CopyOnSelect,
    pub(crate) right_click_paste: RightClickPaste,
    pub(crate) session_picker_view: SessionPickerViewMode,
    pub(crate) start_in_vim_mode: bool,
    pub(crate) paste_detection: bool,
    pub(crate) notifications: bool,
    pub(crate) notification_condition: NotificationCondition,
    pub(crate) auto_recap: bool,
    pub(crate) show_tooltips: bool,
}

impl Default for SettingsWidgetSnapshot {
    fn default() -> Self {
        Self {
            theme_name: "Automatic".to_owned(),
            animations: true,
            collapse_turn_details: true,
            status_line_colors: true,
            composer_stars: true,
            widgets_mode: WidgetsMode::Auto,
            mouse_scroll_speed: 1.0,
            copy_on_select: CopyOnSelect::Auto,
            right_click_paste: RightClickPaste::Auto,
            session_picker_view: SessionPickerViewMode::Comfortable,
            start_in_vim_mode: false,
            paste_detection: true,
            notifications: true,
            notification_condition: NotificationCondition::Unfocused,
            auto_recap: true,
            show_tooltips: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum McpServerHealth {
    Ready,
    Starting,
    Failed(String),
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct McpServerSnapshot {
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) state: McpServerHealth,
    pub(crate) call_count: usize,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ContextBreakdownSnapshot {
    pub(crate) loading: bool,
    pub(crate) error: Option<String>,
    pub(crate) context_window: Option<i64>,
    pub(crate) tool_schemas_known: bool,
    /// `(source_key, estimated_tokens)` sorted descending by token count.
    pub(crate) sources: Vec<(String, i64)>,
}

pub(crate) struct WidgetDataContext {
    pub(crate) activity: ActivitySnapshot,
    pub(crate) is_turn_running: bool,
    pub(crate) status_header: String,
    pub(crate) token_info: Option<TokenUsageInfo>,
    pub(crate) context_window: Option<i64>,
    pub(crate) rate_limits: Option<RateLimitSnapshotDisplay>,
    pub(crate) subagents: Vec<AgentRow>,
    pub(crate) session: SessionWidgetSnapshot,
    pub(crate) settings: SettingsWidgetSnapshot,
    pub(crate) mcp_servers: Vec<McpServerSnapshot>,
    pub(crate) host_resources: HostResourcesSnapshot,
    pub(crate) context_breakdown: ContextBreakdownSnapshot,
    pub(crate) motion: MotionMode,
    pub(crate) frames: Option<FrameRequester>,
    pub(crate) now: Instant,
    pub(crate) now_unix: Option<i64>,
}

pub(crate) struct WidgetHeaderMeta {
    pub(crate) icon: &'static str,
    pub(crate) icon_style: Style,
    pub(crate) title: &'static str,
    pub(crate) badge: Option<(String, Style)>,
}

pub(crate) struct PaintedWidgetBody {
    pub(crate) targets: Vec<WidgetBodyTarget>,
    pub(crate) sliders: Vec<SliderTarget>,
}

pub(crate) fn header_meta(
    id: WidgetId,
    local: &WidgetLocalState,
    data: &WidgetDataContext,
) -> WidgetHeaderMeta {
    renderer_for(id).header_meta(local, data)
}

pub(crate) fn paint_widget_body(
    id: WidgetId,
    inner: Rect,
    buf: &mut Buffer,
    scroll: usize,
    hovered_point: Option<(u16, u16)>,
    local: &WidgetLocalState,
    data: &WidgetDataContext,
) -> PaintedWidgetBody {
    if inner.is_empty() {
        return PaintedWidgetBody {
            targets: Vec::new(),
            sliders: Vec::new(),
        };
    }
    let mut ctx = WidgetPaintCtx::new(inner, buf, scroll, hovered_point, local);
    renderer_for(id).paint_body(&mut ctx, data);
    PaintedWidgetBody {
        targets: ctx.targets,
        sliders: ctx.sliders,
    }
}
