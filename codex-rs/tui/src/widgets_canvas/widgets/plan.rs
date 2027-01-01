//! Plan / Checklist workflow widget renderer.

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Widget;

use crate::chatwidget::activity::PlanStepState;
use crate::style::StatusTone;

use super::WidgetRenderer;
use crate::widgets_canvas::renderers::WidgetDataContext;
use crate::widgets_canvas::renderers::WidgetHeaderMeta;
use crate::widgets_canvas::ui::WidgetLocalState;
use crate::widgets_canvas::ui::WidgetPaintCtx;
use crate::widgets_canvas::usage_pacing::paint_bar;

pub(super) struct PlanWidget;

impl WidgetRenderer for PlanWidget {
    fn header_meta(
        &self,
        _local: &WidgetLocalState,
        data: &WidgetDataContext,
    ) -> WidgetHeaderMeta {
        let (badge, icon_style) = if let Some(plan) = &data.activity.plan {
            let (done, total) = plan.counts();
            let style = if total > 0 && done == total {
                crate::style::status_style(StatusTone::Success)
            } else {
                crate::style::accent_style()
            };
            (Some((format!("{done}/{total}"), style)), style)
        } else {
            (None, Style::default().dim())
        };
        WidgetHeaderMeta {
            icon: "●",
            icon_style,
            title: "Plan",
            badge,
        }
    }

    fn paint_body(&self, ctx: &mut WidgetPaintCtx<'_>, data: &WidgetDataContext) {
        let inner = ctx.inner;
        let Some(plan) = &data.activity.plan else {
            ctx.paint_line(
                inner.y,
                Line::from(Span::styled("No active plan yet", Style::default().dim())),
            );
            if inner.height >= 2 {
                ctx.paint_line(
                    inner.y + 1,
                    Line::from(Span::styled(
                        "Use /plan or ask Codey to plan",
                        Style::default().dim(),
                    )),
                );
            }
            return;
        };

        let (done, total) = plan.counts();
        let pct = if total > 0 {
            (done as f64 / total as f64) * 100.0
        } else {
            0.0
        };

        let mut y = inner.y;
        let bottom = inner.bottom();

        let pct_label = format!("  {pct:.0}%");
        let bar_w = inner.width.saturating_sub(pct_label.len() as u16).max(6);
        paint_bar(
            Rect::new(inner.x, y, bar_w, 1),
            pct,
            None,
            StatusTone::Success,
            ctx.buf,
        );
        let tail_x = inner.x + bar_w;
        let tail_w = inner.right().saturating_sub(tail_x);
        if tail_w > 0 {
            Line::from(Span::styled(pct_label, Style::default().dim()))
                .render(Rect::new(tail_x, y, tail_w, 1), ctx.buf);
        }
        y += 1;

        if inner.height >= 7
            && y < bottom
            && let Some(explanation) = &plan.explanation
        {
            ctx.paint_line(
                y,
                Line::from(Span::styled(
                    explanation.clone(),
                    Style::default().dim().italic(),
                )),
            );
            y += 1;
        }

        let available_rows = usize::from(bottom.saturating_sub(y));
        if available_rows == 0 {
            return;
        }
        let max_scroll = plan.steps.len().saturating_sub(available_rows);
        let offset = ctx.scroll.min(max_scroll);

        let spinner_glyph = data.frames.as_ref().map_or("▸", |frames| {
            crate::motion::loading_glyph(plan.updated_at, data.motion, frames)
        });

        for step in plan.steps.iter().skip(offset).take(available_rows) {
            if y >= bottom {
                break;
            }
            let (glyph, glyph_style, text_style) = match step.status {
                PlanStepState::Completed => (
                    "✓",
                    crate::style::status_style(StatusTone::Success),
                    Style::default().dim(),
                ),
                PlanStepState::InProgress => (
                    spinner_glyph,
                    crate::style::accent_style().bold(),
                    Style::default().bold(),
                ),
                PlanStepState::Pending => ("○", Style::default().dim(), Style::default()),
            };
            ctx.paint_line(
                y,
                Line::from(vec![
                    Span::styled(glyph, glyph_style),
                    Span::raw(" "),
                    Span::styled(step.step.clone(), text_style),
                ]),
            );
            y += 1;
        }
    }
}
