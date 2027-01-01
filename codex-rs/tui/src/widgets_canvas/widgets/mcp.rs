//! MCP & Servers workflow widget renderer.
//!
//! Displays live MCP server health (persisted across startup rounds), click-to-expand inline
//! diagnostics or per-server tool calls, recent MCP tool activity, and `/mcp` action chips.

use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::text::Span;

use crate::chatwidget::activity::McpCallStatus;
use crate::style::StatusTone;

use super::WidgetRenderer;
use crate::widgets_canvas::renderers::McpServerHealth;
use crate::widgets_canvas::renderers::WidgetBodyAction;
use crate::widgets_canvas::renderers::WidgetDataContext;
use crate::widgets_canvas::renderers::WidgetHeaderMeta;
use crate::widgets_canvas::ui::WidgetLocalState;
use crate::widgets_canvas::ui::WidgetPaintCtx;

pub(super) struct McpWidget;

impl WidgetRenderer for McpWidget {
    fn header_meta(
        &self,
        _local: &WidgetLocalState,
        data: &WidgetDataContext,
    ) -> WidgetHeaderMeta {
        let total = data.mcp_servers.len();
        let failed = data
            .mcp_servers
            .iter()
            .filter(|s| matches!(s.state, McpServerHealth::Failed(_)))
            .count();
        let starting = data
            .mcp_servers
            .iter()
            .filter(|s| matches!(s.state, McpServerHealth::Starting))
            .count();
        let ready = data
            .mcp_servers
            .iter()
            .filter(|s| matches!(s.state, McpServerHealth::Ready))
            .count();

        let (icon_style, badge) = if failed > 0 {
            let style = crate::style::status_style(StatusTone::Failure);
            (style, Some((format!("{failed} failed"), style)))
        } else if starting > 0 {
            let style = crate::style::accent_style();
            (style, Some((format!("{starting} starting"), style)))
        } else if total > 0 {
            let style = crate::style::status_style(StatusTone::Success);
            (style, Some((format!("{ready}/{total} ready"), style)))
        } else {
            (
                Style::default().dim(),
                Some(("0".to_owned(), Style::default().dim())),
            )
        };

        WidgetHeaderMeta {
            icon: "⬡",
            icon_style,
            title: "MCP",
            badge,
        }
    }

    fn paint_body(&self, ctx: &mut WidgetPaintCtx<'_>, data: &WidgetDataContext) {
        let inner = ctx.inner;
        let bottom = inner.bottom();
        let footer_y = if inner.height >= 3 {
            Some(bottom - 1)
        } else {
            None
        };
        let list_bottom = footer_y.unwrap_or(bottom);
        let available_rows = usize::from(list_bottom.saturating_sub(inner.y));

        enum RenderRow {
            Server {
                key: String,
                label: String,
                glyph: &'static str,
                glyph_style: Style,
                badge: String,
                expanded: bool,
            },
            Detail {
                text: String,
                style: Style,
            },
            SectionHeading(&'static str),
            Call {
                glyph: &'static str,
                glyph_style: Style,
                label: String,
                duration: String,
            },
        }

        let mut rows: Vec<RenderRow> = Vec::new();
        let expanded_key = ctx.local.expanded_row_key.as_deref();

        for server in &data.mcp_servers {
            let (glyph, glyph_style, status_word) = match &server.state {
                McpServerHealth::Ready => (
                    "✓",
                    crate::style::status_style(StatusTone::Success),
                    "Ready",
                ),
                McpServerHealth::Starting => {
                    let g = data.frames.as_ref().map_or("⠋", |frames| {
                        crate::motion::loading_glyph(data.now, data.motion, frames)
                    });
                    (g, crate::style::accent_style().bold(), "Booting")
                }
                McpServerHealth::Failed(_) => (
                    "✗",
                    crate::style::status_style(StatusTone::Failure),
                    "Failed",
                ),
                McpServerHealth::Cancelled => ("■", Style::default().dim(), "Cancelled"),
            };
            let is_expanded = expanded_key == Some(server.key.as_str());
            let badge = if server.call_count > 0 {
                let noun = if server.call_count == 1 {
                    "call"
                } else {
                    "calls"
                };
                format!("{} {noun}", server.call_count)
            } else {
                status_word.to_owned()
            };
            rows.push(RenderRow::Server {
                key: server.key.clone(),
                label: server.label.clone(),
                glyph,
                glyph_style,
                badge,
                expanded: is_expanded,
            });
            if is_expanded {
                match &server.state {
                    McpServerHealth::Failed(err) => {
                        rows.push(RenderRow::Detail {
                            text: format!("  {err}"),
                            style: crate::style::status_style(StatusTone::Failure),
                        });
                    }
                    McpServerHealth::Ready => {
                        let matching: Vec<_> = data
                            .activity
                            .mcp_calls
                            .iter()
                            .filter(|c| c.server == server.label || c.server == server.key)
                            .take(3)
                            .collect();
                        if matching.is_empty() {
                            rows.push(RenderRow::Detail {
                                text: "  Connected  no calls this turn".to_owned(),
                                style: Style::default().dim(),
                            });
                        } else {
                            for call in matching {
                                let secs = call
                                    .finished_at
                                    .unwrap_or(data.now)
                                    .saturating_duration_since(call.started_at)
                                    .as_secs_f64();
                                rows.push(RenderRow::Detail {
                                    text: format!("  {}  {secs:.1}s", call.tool),
                                    style: Style::default().dim(),
                                });
                            }
                        }
                    }
                    McpServerHealth::Starting => {
                        rows.push(RenderRow::Detail {
                            text: "  Initializing MCP transport...".to_owned(),
                            style: Style::default().dim(),
                        });
                    }
                    McpServerHealth::Cancelled => {
                        rows.push(RenderRow::Detail {
                            text: "  Startup interrupted before ready".to_owned(),
                            style: Style::default().dim(),
                        });
                    }
                }
            }
        }

        if !data.activity.mcp_calls.is_empty() {
            if !rows.is_empty() {
                rows.push(RenderRow::SectionHeading("Recent calls"));
            }
            for call in data.activity.mcp_calls.iter().take(8) {
                let (glyph, glyph_style) = match call.status {
                    McpCallStatus::Running => {
                        let g = data.frames.as_ref().map_or("⠋", |frames| {
                            crate::motion::loading_glyph(call.started_at, data.motion, frames)
                        });
                        (g, crate::style::accent_style().bold())
                    }
                    McpCallStatus::Completed => {
                        ("✓", crate::style::status_style(StatusTone::Success))
                    }
                    McpCallStatus::Failed => {
                        ("✗", crate::style::status_style(StatusTone::Failure))
                    }
                };
                let secs = call
                    .finished_at
                    .unwrap_or(data.now)
                    .saturating_duration_since(call.started_at)
                    .as_secs_f64();
                rows.push(RenderRow::Call {
                    glyph,
                    glyph_style,
                    label: format!("{} / {}", call.server, call.tool),
                    duration: format!("{secs:.1}s"),
                });
            }
        }

        if rows.is_empty() {
            ctx.paint_line(
                inner.y,
                Line::from(Span::styled(
                    "No MCP servers active yet",
                    Style::default().dim(),
                )),
            );
            if available_rows >= 2 {
                ctx.paint_line(
                    inner.y + 1,
                    Line::from(Span::styled(
                        "Click [Inspect /mcp] to query configured servers",
                        Style::default().dim(),
                    )),
                );
            }
        } else {
            let max_scroll = rows.len().saturating_sub(available_rows);
            let offset = ctx.scroll.min(max_scroll);
            for (idx, row) in rows.into_iter().skip(offset).take(available_rows).enumerate() {
                let y = inner.y + idx as u16;
                match row {
                    RenderRow::Server {
                        key,
                        label,
                        glyph,
                        glyph_style,
                        badge,
                        expanded,
                    } => {
                        let chevron = if expanded { "▾ " } else { "▸ " };
                        ctx.paint_clickable_row(
                            y,
                            vec![
                                Span::styled(chevron, Style::default().dim()),
                                Span::styled(glyph, glyph_style),
                                Span::raw(" "),
                                Span::raw(label),
                            ],
                            Some((badge, Style::default().dim())),
                            WidgetBodyAction::ToggleExpandedRow(key),
                        );
                    }
                    RenderRow::Detail { text, style } => {
                        ctx.paint_line(y, Line::from(Span::styled(text, style)));
                    }
                    RenderRow::SectionHeading(heading) => {
                        ctx.paint_line(
                            y,
                            Line::from(Span::styled(heading, Style::default().dim().bold())),
                        );
                    }
                    RenderRow::Call {
                        glyph,
                        glyph_style,
                        label,
                        duration,
                    } => {
                        ctx.paint_line(
                            y,
                            Line::from(vec![
                                Span::styled(glyph, glyph_style),
                                Span::raw(" "),
                                Span::raw(label),
                                Span::styled(format!("  {duration}"), Style::default().dim()),
                            ]),
                        );
                    }
                }
            }
        }

        if let Some(fy) = footer_y {
            let x = ctx.paint_chip(
                inner.x,
                fy,
                "Inspect /mcp",
                None,
                WidgetBodyAction::OpenMcp { verbose: false },
            );
            ctx.paint_chip(
                x,
                fy,
                "Verbose",
                None,
                WidgetBodyAction::OpenMcp { verbose: true },
            );
        }
    }
}
