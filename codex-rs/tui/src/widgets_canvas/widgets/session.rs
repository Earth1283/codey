//! Session & Quick Controls workflow widget renderer.
//!
//! Surfaces live model, reasoning effort, permissions, workspace/goal, and Web Remote status
//! with clickable rows and quick-action chips (including an inline two-step compact confirm).

use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::text::Span;

use crate::style::StatusTone;

use super::WidgetRenderer;
use crate::widgets_canvas::renderers::WidgetBodyAction;
use crate::widgets_canvas::renderers::WidgetDataContext;
use crate::widgets_canvas::renderers::WidgetHeaderMeta;
use crate::widgets_canvas::ui::WidgetLocalState;
use crate::widgets_canvas::ui::WidgetPaintCtx;

pub(super) struct SessionWidget;

impl WidgetRenderer for SessionWidget {
    fn header_meta(
        &self,
        _local: &WidgetLocalState,
        data: &WidgetDataContext,
    ) -> WidgetHeaderMeta {
        let badge = if data.session.is_plan_mode {
            Some(("Plan mode".to_owned(), crate::style::accent_style()))
        } else if !data.session.model.is_empty() {
            Some((data.session.model.clone(), Style::default().dim()))
        } else {
            None
        };
        WidgetHeaderMeta {
            icon: "⚙",
            icon_style: crate::style::accent_style(),
            title: "Session",
            badge,
        }
    }

    fn paint_body(&self, ctx: &mut WidgetPaintCtx<'_>, data: &WidgetDataContext) {
        let inner = ctx.inner;
        let bottom = inner.bottom();
        let footer_y = if inner.height >= 4 {
            Some(bottom - 1)
        } else {
            None
        };
        let content_bottom = footer_y.unwrap_or(bottom);
        let mut y = inner.y;

        // 1. Clickable Model + Effort row
        if y < content_bottom {
            let model_text = if data.session.model.is_empty() {
                "Default".to_owned()
            } else {
                data.session.model.clone()
            };
            let effort_badge = data
                .session
                .reasoning_effort
                .clone()
                .map(|effort| (effort, crate::style::accent_style()));
            ctx.paint_clickable_row(
                y,
                vec![
                    Span::styled("Model   ", Style::default().dim()),
                    Span::styled(model_text, Style::default().bold()),
                ],
                effort_badge,
                WidgetBodyAction::OpenModelPicker,
            );
            y += 1;
        }

        // 2. Clickable Permissions / Sandbox row
        if y < content_bottom {
            let policy = if data.session.sandbox_label.is_empty() {
                data.session.approval_label.clone()
            } else if data.session.approval_label.is_empty() {
                data.session.sandbox_label.clone()
            } else {
                format!(
                    "{}  {}",
                    data.session.sandbox_label, data.session.approval_label
                )
            };
            ctx.paint_clickable_row(
                y,
                vec![
                    Span::styled("Access  ", Style::default().dim()),
                    Span::raw(policy),
                ],
                Some(("Edit".to_owned(), Style::default().dim())),
                WidgetBodyAction::OpenPermissionsPicker,
            );
            y += 1;
        }

        // 3. Web Remote status + inline mouse controls
        if y < content_bottom {
            if let Some(port) = data.session.web_remote_port {
                let status = if data.session.web_remote_clients > 0 {
                    format!(":{port}  {} paired", data.session.web_remote_clients)
                } else {
                    format!(":{port}")
                };
                ctx.paint_line(
                    y,
                    Line::from(vec![
                        Span::styled("Web     ", Style::default().dim()),
                        Span::styled(status, crate::style::status_style(StatusTone::Success)),
                    ]),
                );
                let right = ctx.paint_chip_right(
                    inner.right(),
                    y,
                    "Stop",
                    Some(StatusTone::Failure),
                    WidgetBodyAction::WebRemoteStop,
                );
                ctx.paint_chip_right(right, y, "Pair", None, WidgetBodyAction::WebRemotePair);
            } else {
                ctx.paint_line(
                    y,
                    Line::from(vec![
                        Span::styled("Web     ", Style::default().dim()),
                        Span::styled("Stopped", Style::default().dim()),
                    ]),
                );
                ctx.paint_chip_right(
                    inner.right(),
                    y,
                    "Start",
                    None,
                    WidgetBodyAction::WebRemoteStart,
                );
            }
            y += 1;
        }

        // 4. Optional Workspace directory row
        if y < content_bottom && !data.session.cwd_label.is_empty() {
            ctx.paint_line(
                y,
                Line::from(vec![
                    Span::styled("Dir     ", Style::default().dim()),
                    Span::styled(data.session.cwd_label.clone(), Style::default().dim()),
                ]),
            );
            y += 1;
        }

        // 5. Optional Goal row
        if y < content_bottom
            && let Some((goal_label, active)) = &data.session.goal_summary
        {
            let style = if *active {
                crate::style::accent_style()
            } else {
                Style::default().dim()
            };
            ctx.paint_line(
                y,
                Line::from(vec![
                    Span::styled("Goal    ", Style::default().dim()),
                    Span::styled(goal_label.clone(), style),
                ]),
            );
        }

        // 6. Footer quick action chips (with inline two-step compact confirmation)
        if let Some(fy) = footer_y {
            if ctx.local.compact_confirm_armed {
                ctx.paint_compact_control(inner.x, fy);
            } else {
                let mut x = inner.x;
                if inner.width >= 36 {
                    x = ctx.paint_chip(x, fy, "Model", None, WidgetBodyAction::OpenModelPicker);
                    x = ctx.paint_chip(
                        x,
                        fy,
                        "Perms",
                        None,
                        WidgetBodyAction::OpenPermissionsPicker,
                    );
                }
                x = ctx.paint_chip(x, fy, "Diff", None, WidgetBodyAction::OpenDiff);
                ctx.paint_compact_control(x, fy);
            }
        }
    }
}
