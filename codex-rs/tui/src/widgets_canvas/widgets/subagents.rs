//! Subagents / Tasks workflow widget renderer.

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Widget;

use crate::style::StatusTone;

use super::WidgetRenderer;
use crate::widgets_canvas::renderers::WidgetBodyAction;
use crate::widgets_canvas::renderers::WidgetBodyTarget;
use crate::widgets_canvas::renderers::WidgetDataContext;
use crate::widgets_canvas::renderers::WidgetHeaderMeta;
use crate::widgets_canvas::ui::WidgetLocalState;
use crate::widgets_canvas::ui::WidgetPaintCtx;

pub(super) struct SubagentsWidget;

impl WidgetRenderer for SubagentsWidget {
    fn header_meta(
        &self,
        _local: &WidgetLocalState,
        data: &WidgetDataContext,
    ) -> WidgetHeaderMeta {
        let count = data.subagents.len();
        let active = data
            .subagents
            .iter()
            .filter(|row| row.status.eq_ignore_ascii_case("running"))
            .count();
        let badge = (count > 0).then(|| {
            if active > 0 {
                (
                    format!("{active}/{count} active"),
                    crate::style::accent_style(),
                )
            } else {
                (format!("{count}"), Style::default().dim())
            }
        });
        WidgetHeaderMeta {
            icon: "◈",
            icon_style: if active > 0 {
                crate::style::accent_style()
            } else {
                Style::default().dim()
            },
            title: "Subagents",
            badge,
        }
    }

    fn paint_body(&self, ctx: &mut WidgetPaintCtx<'_>, data: &WidgetDataContext) {
        let inner = ctx.inner;
        if data.subagents.is_empty() {
            ctx.paint_line(
                inner.y,
                Line::from(Span::styled("No subagents spawned", Style::default().dim())),
            );
            return;
        }

        let available_rows = usize::from(inner.height);
        let max_scroll = data.subagents.len().saturating_sub(available_rows);
        let offset = ctx.scroll.min(max_scroll);

        for (idx, row) in data
            .subagents
            .iter()
            .skip(offset)
            .take(available_rows)
            .enumerate()
        {
            let y = inner.y + idx as u16;
            let row_rect = Rect::new(inner.x, y, inner.width, 1);
            let is_hovered = row.selectable && ctx.is_hovered(row_rect);
            if is_hovered {
                ctx.buf.set_style(
                    row_rect,
                    crate::style::hover_style(crate::style::shortcut_hud_style()),
                );
            }

            let symbol_style = if row.status.eq_ignore_ascii_case("running") {
                crate::style::accent_style().bold()
            } else if row.status.eq_ignore_ascii_case("done")
                || row.status.eq_ignore_ascii_case("completed")
            {
                crate::style::status_style(StatusTone::Success)
            } else if row.status.eq_ignore_ascii_case("failed")
                || row.status.eq_ignore_ascii_case("error")
            {
                crate::style::status_style(StatusTone::Failure)
            } else {
                Style::default().dim()
            };

            let status_label = format!("  {}", row.status);
            let show_status =
                inner.width >= 22 && status_label.len() + 6 < usize::from(inner.width);
            let name_max = if show_status {
                usize::from(inner.width).saturating_sub(status_label.len())
            } else {
                usize::from(inner.width)
            };

            let line = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                Line::from(vec![
                    Span::styled(row.symbol, symbol_style),
                    Span::raw(" "),
                    Span::styled(
                        row.name.clone(),
                        if is_hovered {
                            Style::default().bold()
                        } else if row.selectable {
                            Style::default()
                        } else {
                            Style::default().dim()
                        },
                    ),
                ]),
                name_max,
            );
            line.render(Rect::new(inner.x, y, name_max as u16, 1), ctx.buf);

            if show_status {
                let sx = inner.right().saturating_sub(status_label.len() as u16);
                Line::from(Span::styled(status_label, Style::default().dim()))
                    .render(Rect::new(sx, y, inner.right().saturating_sub(sx), 1), ctx.buf);
            }

            if row.selectable {
                ctx.targets.push(WidgetBodyTarget {
                    area: row_rect,
                    action: WidgetBodyAction::OpenSubagent(row.id),
                });
            }
        }
    }
}
