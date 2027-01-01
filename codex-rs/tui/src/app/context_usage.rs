use std::time::Duration;

use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::ThreadContextUsageParams;
use codex_app_server_protocol::ThreadContextUsageResponse;
use codex_protocol::num_format::format_with_separators;
use ratatui::style::Stylize;
use ratatui::text::Line;

use super::App;
use crate::app_event::AppEvent;
use crate::app_server_session::AppServerSession;
use crate::backend_id::ThreadKey;
use crate::history_cell::PlainHistoryCell;

impl App {
    pub(super) fn read_context_usage(&mut self, app_server: &mut AppServerSession, from_web: bool) {
        let Some(thread_id) = self.current_displayed_thread_id() else {
            self.show_context_usage(
                from_web,
                Err("Start or resume a session to view context usage.".to_string()),
            );
            return;
        };
        let key = ThreadKey {
            backend_id: app_server.backend_id(),
            thread_id,
        };
        let request = ClientRequest::ThreadContextUsage {
            request_id: app_server.next_request_id(),
            params: ThreadContextUsageParams {
                thread_id: thread_id.to_string(),
            },
        };
        let handle = app_server.request_handle();
        self.chat_widget.event_sender().send_when_ready(async move {
            let result = tokio::time::timeout(
                Duration::from_secs(10),
                handle.request_typed::<ThreadContextUsageResponse>(request),
            )
            .await
            .map_err(|_| "The context usage request timed out.".to_string())
            .and_then(|result| {
                result.map_err(|error| format!("Could not read context usage: {error}"))
            });
            AppEvent::ContextUsageLoaded {
                key,
                from_web,
                result,
            }
        });
    }

    pub(super) fn read_context_usage_for_widget(&mut self, app_server: &mut AppServerSession) {
        let Some(thread_id) = self.current_displayed_thread_id() else {
            self.widget_telemetry.context_loading = false;
            self.widget_telemetry.context_error =
                Some("Start or resume a session to view context breakdown.".to_string());
            return;
        };
        self.widget_telemetry.context_loading = true;
        self.widget_telemetry.context_error = None;
        self.widget_telemetry.context_thread_id = Some(thread_id);
        let key = ThreadKey {
            backend_id: app_server.backend_id(),
            thread_id,
        };
        let request = ClientRequest::ThreadContextUsage {
            request_id: app_server.next_request_id(),
            params: ThreadContextUsageParams {
                thread_id: thread_id.to_string(),
            },
        };
        let handle = app_server.request_handle();
        self.chat_widget.event_sender().send_when_ready(async move {
            let result = tokio::time::timeout(
                Duration::from_secs(10),
                handle.request_typed::<ThreadContextUsageResponse>(request),
            )
            .await
            .map_err(|_| "The context usage request timed out.".to_string())
            .and_then(|result| {
                result.map_err(|error| format!("Could not read context usage: {error}"))
            });
            AppEvent::WidgetContextUsageLoaded { key, result }
        });
    }

    pub(super) fn show_context_usage(
        &mut self,
        from_web: bool,
        result: Result<ThreadContextUsageResponse, String>,
    ) {
        if let Ok(usage) = &result
            && let Some(thread_id) = self.current_displayed_thread_id()
        {
            self.widget_telemetry.record_context_usage(thread_id, usage);
        }
        let text = match result {
            Ok(usage) => format_usage(usage),
            Err(error) if !from_web => {
                self.chat_widget.add_command_feedback(Err(error));
                return;
            }
            Err(error) => error,
        };
        if from_web {
            self.web_remote.publish_context_usage(&text);
        } else {
            let mut lines = text.lines();
            let heading = Line::from(lines.next().unwrap_or_default().to_string()).bold();
            let lines = std::iter::once(heading)
                .chain(lines.map(|line| Line::from(line.to_string())))
                .collect();
            self.chat_widget
                .event_sender()
                .send(AppEvent::InsertHistoryCell(Box::new(
                    PlainHistoryCell::new(lines),
                )));
        }
    }
}

fn format_usage(usage: ThreadContextUsageResponse) -> String {
    let mut sources = usage
        .estimated_tokens_by_source
        .into_iter()
        .collect::<Vec<_>>();
    sources.sort_by_key(|(_, tokens)| std::cmp::Reverse(*tokens));
    let total = sources
        .iter()
        .map(|(_, tokens)| *tokens)
        .fold(0i64, i64::saturating_add);
    let used = format_with_separators(total);
    let heading = match usage.context_window.filter(|window| *window > 0) {
        Some(window) => format!(
            "Context window · ~{used} / {} tokens ({:.0}%)",
            format_with_separators(window),
            100.0 * total as f64 / window as f64
        ),
        None => format!("Context window · ~{used} tokens"),
    };
    let mut lines = vec![heading];
    for (source, tokens) in &sources {
        let label = match source.as_str() {
            "instructions" => "Model and developer instructions",
            "projectInstructions" => "Project instructions",
            "skills" => "Skills",
            "memory" => "Memory",
            "conversation" => "Conversation",
            "toolCalls" => "Tool calls",
            "toolOutput" => "Tool output and hooks",
            "toolSchemas" => "Tool schemas",
            "mcpSchemas" => "MCP tool schemas",
            "compaction" => "Compaction summaries",
            "reasoning" => "Retained reasoning",
            _ => "Other context",
        };
        lines.push(format!(
            "  {label:<33} {:>9}",
            format_with_separators(*tokens)
        ));
    }
    if !usage.tool_schemas_known {
        lines.push("  Tool schemas are added after the next model request.".to_string());
    }
    lines.join("\n")
}
