//! Bounded execution details shared by the chat widget, usage meter, and workflow widgets.
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Instant;

use codex_protocol::plan_tool::StepStatus;
use codex_protocol::plan_tool::UpdatePlanArgs;
use ratatui::style::Stylize;
use ratatui::text::Line;

const METER_MAX_COMMANDS: usize = 5;
const WIDGET_MAX_COMMANDS: usize = 20;
const WIDGET_MAX_EDITED_FILES: usize = 12;
const WIDGET_MAX_MCP_CALLS: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum McpCallStatus {
    Running,
    Completed,
    Failed,
}

#[derive(Clone, Debug)]
pub(crate) struct McpCallActivityEntry {
    pub(crate) id: String,
    pub(crate) server: String,
    pub(crate) tool: String,
    pub(crate) status: McpCallStatus,
    pub(crate) started_at: Instant,
    pub(crate) finished_at: Option<Instant>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CommandStatus {
    Running,
    Exited(i32),
    Ended,
    Stopped,
}

#[derive(Clone, Debug)]
pub(crate) struct CommandActivityEntry {
    pub(crate) id: String,
    pub(crate) command: String,
    pub(crate) status: CommandStatus,
    pub(crate) started_at: Instant,
    pub(crate) finished_at: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlanStepState {
    Pending,
    InProgress,
    Completed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlanStepSnapshot {
    pub(crate) step: String,
    pub(crate) status: PlanStepState,
}

#[derive(Clone, Debug)]
pub(crate) struct PlanSnapshot {
    pub(crate) explanation: Option<String>,
    pub(crate) steps: Vec<PlanStepSnapshot>,
    pub(crate) updated_at: Instant,
}

impl PlanSnapshot {
    pub(crate) fn counts(&self) -> (usize, usize) {
        let total = self.steps.len();
        let completed = self
            .steps
            .iter()
            .filter(|step| step.status == PlanStepState::Completed)
            .count();
        (completed, total)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ActivitySnapshot {
    pub(crate) plan: Option<PlanSnapshot>,
    pub(crate) commands: Vec<CommandActivityEntry>,
    pub(crate) mcp_calls: Vec<McpCallActivityEntry>,
    pub(crate) edits: usize,
    pub(crate) edited_files: Vec<String>,
}

#[derive(Clone, Default)]
pub(super) struct Activity(Arc<Mutex<Details>>);

#[derive(Default)]
struct Details {
    plan: Option<String>,
    plan_snapshot: Option<PlanSnapshot>,
    commands: VecDeque<CommandActivityEntry>,
    mcp_calls: VecDeque<McpCallActivityEntry>,
    edits: usize,
    edited_files: VecDeque<String>,
}

fn label(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(180).collect()
}

fn short_path_label(path: &str) -> String {
    let cleaned = label(path);
    Path::new(&cleaned)
        .file_name()
        .and_then(|name| name.to_str())
        .map(ToOwned::to_owned)
        .unwrap_or(cleaned)
}

impl Activity {
    fn details(&self) -> std::sync::MutexGuard<'_, Details> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn reset(&self) {
        let mut data = self.details();
        data.plan = None;
        data.commands.clear();
        data.edits = 0;
        data.edited_files.clear();
    }

    pub(super) fn plan(&self, done: usize, total: usize, step: &str) {
        let step = label(step);
        self.details().plan = (total > 0).then(|| format!("{done}/{total}  {step}"));
    }

    pub(super) fn set_plan(&self, update: &UpdatePlanArgs) {
        let steps = update
            .plan
            .iter()
            .map(|item| PlanStepSnapshot {
                step: label(&item.step),
                status: match item.status {
                    StepStatus::Pending => PlanStepState::Pending,
                    StepStatus::InProgress => PlanStepState::InProgress,
                    StepStatus::Completed => PlanStepState::Completed,
                },
            })
            .collect::<Vec<_>>();
        self.details().plan_snapshot = if steps.is_empty() {
            None
        } else {
            Some(PlanSnapshot {
                explanation: update
                    .explanation
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(label),
                steps,
                updated_at: Instant::now(),
            })
        };
    }

    pub(super) fn started(&self, id: &str, command: &str) {
        let mut data = self.details();
        data.commands.push_front(CommandActivityEntry {
            id: id.to_owned(),
            command: label(command),
            status: CommandStatus::Running,
            started_at: Instant::now(),
            finished_at: None,
        });
        data.commands.truncate(WIDGET_MAX_COMMANDS);
    }

    pub(super) fn finished(&self, id: &str, exit: Option<i32>) {
        if let Some(entry) = self
            .details()
            .commands
            .iter_mut()
            .find(|entry| entry.id == id)
        {
            entry.status = exit.map_or(CommandStatus::Ended, CommandStatus::Exited);
            entry.finished_at = Some(Instant::now());
        }
    }

    pub(super) fn edited_paths<'a>(&self, paths: impl IntoIterator<Item = &'a str>) {
        let mut data = self.details();
        let mut added = 0usize;
        for path in paths {
            added += 1;
            let short = short_path_label(path);
            if let Some(pos) = data.edited_files.iter().position(|existing| existing == &short) {
                data.edited_files.remove(pos);
            }
            data.edited_files.push_front(short);
            data.edited_files.truncate(WIDGET_MAX_EDITED_FILES);
        }
        data.edits += added;
    }

    pub(super) fn mcp_call_started(&self, id: &str, server: &str, tool: &str) {
        let mut data = self.details();
        if let Some(existing) = data.mcp_calls.iter_mut().find(|entry| entry.id == id) {
            existing.status = McpCallStatus::Running;
            return;
        }
        data.mcp_calls.push_front(McpCallActivityEntry {
            id: id.to_owned(),
            server: label(server),
            tool: label(tool),
            status: McpCallStatus::Running,
            started_at: Instant::now(),
            finished_at: None,
        });
        data.mcp_calls.truncate(WIDGET_MAX_MCP_CALLS);
    }

    pub(super) fn mcp_call_finished(&self, id: &str, server: &str, tool: &str, failed: bool) {
        let mut data = self.details();
        let status = if failed {
            McpCallStatus::Failed
        } else {
            McpCallStatus::Completed
        };
        let now = Instant::now();
        if let Some(entry) = data.mcp_calls.iter_mut().find(|entry| entry.id == id) {
            entry.status = status;
            entry.finished_at = Some(now);
        } else {
            data.mcp_calls.push_front(McpCallActivityEntry {
                id: id.to_owned(),
                server: label(server),
                tool: label(tool),
                status,
                started_at: now,
                finished_at: Some(now),
            });
            data.mcp_calls.truncate(WIDGET_MAX_MCP_CALLS);
        }
    }

    pub(super) fn stop(&self) {
        let now = Instant::now();
        let mut data = self.details();
        for entry in &mut data.commands {
            if entry.status == CommandStatus::Running {
                entry.status = CommandStatus::Stopped;
                entry.finished_at.get_or_insert(now);
            }
        }
        for entry in &mut data.mcp_calls {
            if entry.status == McpCallStatus::Running {
                entry.status = McpCallStatus::Failed;
                entry.finished_at.get_or_insert(now);
            }
        }
    }

    pub(crate) fn snapshot(&self) -> ActivitySnapshot {
        let data = self.details();
        ActivitySnapshot {
            plan: data.plan_snapshot.clone(),
            commands: data.commands.iter().cloned().collect(),
            mcp_calls: data.mcp_calls.iter().cloned().collect(),
            edits: data.edits,
            edited_files: data.edited_files.iter().cloned().collect(),
        }
    }

    pub(super) fn lines(&self, width: u16) -> Vec<Line<'static>> {
        let data = self.details();
        let mut lines = Vec::new();
        if let Some(plan) = &data.plan {
            lines.push(Line::from(plan.clone()));
        }
        if data.edits > 0 {
            lines.push(Line::from(format!("File edits  {}", data.edits)));
        }
        for entry in data.commands.iter().take(METER_MAX_COMMANDS) {
            let status = match entry.status {
                CommandStatus::Running => "Running".to_owned(),
                CommandStatus::Exited(code) => format!("Exit {code}"),
                CommandStatus::Ended => "Ended".to_owned(),
                CommandStatus::Stopped => "Stopped".to_owned(),
            };
            lines.push(Line::from(format!("{status}  {}", entry.command)));
        }
        if !lines.is_empty() {
            lines.insert(0, Line::from("Turn activity".bold()));
        }
        lines
            .into_iter()
            .map(|line| {
                crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                    line,
                    usize::from(width),
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use codex_protocol::plan_tool::PlanItemArg;
    use codex_protocol::plan_tool::StepStatus;
    use codex_protocol::plan_tool::UpdatePlanArgs;

    use super::Activity;
    use super::CommandStatus;
    use super::PlanStepState;

    #[test]
    fn open_meter_tracks_exit_and_reset() {
        let activity = Activity::default();
        let meter = activity.clone();
        activity.started("id", "cargo test");
        assert_eq!(meter.lines(80)[1].to_string(), "Running  cargo test");
        assert_eq!(meter.lines(4)[1].to_string(), "Run…");
        activity.finished("id", Some(1));
        assert_eq!(meter.lines(80)[1].to_string(), "Exit 1  cargo test");
        activity.reset();
        assert!(meter.lines(80).is_empty());
    }

    #[test]
    fn snapshot_tracks_plan_commands_and_edited_files() {
        let activity = Activity::default();
        activity.set_plan(&UpdatePlanArgs {
            explanation: Some("Ship widget deck".to_owned()),
            plan: vec![
                PlanItemArg {
                    step: "Build layout".to_owned(),
                    status: StepStatus::Completed,
                },
                PlanItemArg {
                    step: "Wire mouse input".to_owned(),
                    status: StepStatus::InProgress,
                },
            ],
        });
        activity.started("cmd-1", "cargo test -p codex-tui");
        activity.edited_paths(["src/app.rs", "src/widgets_canvas/mod.rs"]);
        let snap = activity.snapshot();
        let plan = snap.plan.expect("plan snapshot");
        assert_eq!(plan.explanation.as_deref(), Some("Ship widget deck"));
        assert_eq!(plan.counts(), (1, 2));
        assert_eq!(plan.steps[0].status, PlanStepState::Completed);
        assert_eq!(plan.steps[1].status, PlanStepState::InProgress);
        assert_eq!(snap.commands.len(), 1);
        assert_eq!(snap.commands[0].status, CommandStatus::Running);
        assert_eq!(snap.edits, 2);
        assert_eq!(snap.edited_files, vec!["mod.rs", "app.rs"]);

        // Turn reset clears transient commands/edits while retaining the latest plan snapshot.
        activity.reset();
        let after = activity.snapshot();
        assert!(after.plan.is_some());
        assert!(after.commands.is_empty());
        assert_eq!(after.edits, 0);
    }
}
