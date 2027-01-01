//! Activity & Commands workflow widget renderer.

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Widget;

use crate::chatwidget::activity::CommandStatus;
use crate::style::StatusTone;

use super::WidgetRenderer;
use crate::widgets_canvas::renderers::WidgetDataContext;
use crate::widgets_canvas::renderers::WidgetHeaderMeta;
use crate::widgets_canvas::ui::WidgetLocalState;
use crate::widgets_canvas::ui::WidgetPaintCtx;

pub(super) struct ActivityWidget;

impl WidgetRenderer for ActivityWidget {
    fn header_meta(
        &self,
        _local: &WidgetLocalState,
        data: &WidgetDataContext,
    ) -> WidgetHeaderMeta {
        let running = data
            .activity
            .commands
            .iter()
            .filter(|c| c.status == CommandStatus::Running)
            .count();
        let (icon_style, badge) = if data.is_turn_running || running > 0 {
            let label = if !data.status_header.is_empty() {
                data.status_header.to_owned()
            } else {
                "Working".to_owned()
            };
            (
                crate::style::accent_style(),
                Some((label, crate::style::accent_style())),
            )
        } else {
            (
                Style::default().dim(),
                Some(("Idle".to_owned(), Style::default().dim())),
            )
        };
        WidgetHeaderMeta {
            icon: "●",
            icon_style,
            title: "Activity",
            badge,
        }
    }

    fn paint_body(&self, ctx: &mut WidgetPaintCtx<'_>, data: &WidgetDataContext) {
        let inner = ctx.inner;
        let mut y = inner.y;
        let bottom = inner.bottom();

        let footer_y = if inner.height >= 3 {
            Some(bottom - 1)
        } else {
            None
        };
        let list_bottom = footer_y.unwrap_or(bottom);

        let commands = &data.activity.commands;
        if commands.is_empty() {
            let msg = if data.is_turn_running {
                "Waiting for tool commands..."
            } else {
                "No recent commands this turn"
            };
            ctx.paint_line(y, Line::from(Span::styled(msg, Style::default().dim())));
        } else {
            let available_rows = usize::from(list_bottom.saturating_sub(y));
            let max_scroll = commands.len().saturating_sub(available_rows);
            let offset = ctx.scroll.min(max_scroll);

            for entry in commands.iter().skip(offset).take(available_rows) {
                if y >= list_bottom {
                    break;
                }
                let (glyph, glyph_style) = match entry.status {
                    CommandStatus::Running => {
                        let glyph = data.frames.as_ref().map_or("⠋", |frames| {
                            crate::motion::loading_glyph(entry.started_at, data.motion, frames)
                        });
                        (glyph, crate::style::accent_style().bold())
                    }
                    CommandStatus::Exited(0) | CommandStatus::Ended => {
                        ("✓", crate::style::status_style(StatusTone::Success))
                    }
                    CommandStatus::Exited(_) => {
                        ("✗", crate::style::status_style(StatusTone::Failure))
                    }
                    CommandStatus::Stopped => ("■", Style::default().dim()),
                };

                let duration_secs = entry
                    .finished_at
                    .unwrap_or(data.now)
                    .saturating_duration_since(entry.started_at)
                    .as_secs_f64();
                let suffix = match entry.status {
                    CommandStatus::Running => format!("  {duration_secs:.1}s"),
                    CommandStatus::Exited(code) if code != 0 => {
                        format!("  exit {code}  {duration_secs:.1}s")
                    }
                    _ => format!("  {duration_secs:.1}s"),
                };

                let show_suffix = inner.width >= 26 && suffix.len() + 8 < usize::from(inner.width);
                let cmd_max = if show_suffix {
                    usize::from(inner.width).saturating_sub(2 + suffix.len())
                } else {
                    usize::from(inner.width).saturating_sub(2)
                };

                let cmd_line = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                    Line::from(vec![
                        Span::styled(glyph, glyph_style),
                        Span::raw(" "),
                        Span::raw(entry.command.clone()),
                    ]),
                    cmd_max + 2,
                );
                cmd_line.render(Rect::new(inner.x, y, (cmd_max + 2) as u16, 1), ctx.buf);

                if show_suffix {
                    let sx = inner.right().saturating_sub(suffix.len() as u16);
                    Line::from(Span::styled(suffix, Style::default().dim()))
                        .render(Rect::new(sx, y, inner.right().saturating_sub(sx), 1), ctx.buf);
                }
                y += 1;
            }
        }

        if let Some(fy) = footer_y {
            let running = commands
                .iter()
                .filter(|c| c.status == CommandStatus::Running)
                .count();
            let mut parts = Vec::new();
            if data.activity.edits > 0 {
                let noun = if data.activity.edits == 1 {
                    "edit"
                } else {
                    "edits"
                };
                parts.push(format!("{} file {noun}", data.activity.edits));
            }
            if running > 0 {
                parts.push(format!("{running} running"));
            }
            if inner.width >= 42 && !data.activity.edited_files.is_empty() {
                let files: Vec<&str> = data
                    .activity
                    .edited_files
                    .iter()
                    .take(3)
                    .map(String::as_str)
                    .collect();
                parts.push(files.join(", "));
            }
            let summary = if parts.is_empty() {
                "Ready".to_owned()
            } else {
                parts.join("   ")
            };
            ctx.paint_line(fy, Line::from(Span::styled(summary, Style::default().dim())));
        }
    }
}
