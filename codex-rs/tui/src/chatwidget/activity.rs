//! Bounded execution details shared by the chat widget and an open usage meter.
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;

use ratatui::style::Stylize;
use ratatui::text::Line;

#[derive(Clone, Default)]
pub(super) struct Activity(Arc<Mutex<Details>>);

#[derive(Default)]
struct Details {
    plan: Option<String>,
    commands: VecDeque<(String, String, Option<String>)>,
    edits: usize,
}

fn label(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(180).collect()
}

impl Activity {
    fn details(&self) -> std::sync::MutexGuard<'_, Details> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn reset(&self) {
        *self.details() = Details::default();
    }

    pub(super) fn plan(&self, done: usize, total: usize, step: &str) {
        let step = label(step);
        self.details().plan = (total > 0).then(|| format!("{done}/{total}  {step}"));
    }

    pub(super) fn started(&self, id: &str, command: &str) {
        let mut data = self.details();
        data.commands
            .push_front((id.to_owned(), label(command), None));
        data.commands.truncate(5);
    }

    pub(super) fn finished(&self, id: &str, exit: Option<i32>) {
        if let Some((_, _, status)) = self
            .details()
            .commands
            .iter_mut()
            .find(|(key, _, _)| key == id)
        {
            *status = Some(exit.map_or_else(|| "Ended".into(), |code| format!("Exit {code}")));
        }
    }

    pub(super) fn edited(&self, count: usize) {
        self.details().edits += count;
    }

    pub(super) fn stop(&self) {
        for (_, _, status) in &mut self.details().commands {
            status.get_or_insert_with(|| "Stopped".into());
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
        for (_, command, status) in &data.commands {
            let status = status.as_deref().unwrap_or("Running");
            lines.push(Line::from(format!("{status}  {command}")));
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
    use super::Activity;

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
}
