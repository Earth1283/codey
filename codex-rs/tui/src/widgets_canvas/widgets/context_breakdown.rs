//! Context Breakdown workflow widget renderer.
//!
//! Renders a color-coded stacked bar of context window categories from `ThreadContextUsage`,
//! linked hover highlighting between bar segments and legend rows, `[↻ Refresh]`, and a
//! two-step `[Compact]` → `[✓ Confirm compact]` / `[× Cancel]` control.

use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Widget;

use crate::status::format_tokens_compact;
use crate::style::StatusTone;
use crate::terminal_palette::StdoutColorLevel;
use crate::terminal_palette::best_color;
use crate::terminal_palette::effective_stdout_color_level;

use super::WidgetRenderer;
use crate::widgets_canvas::renderers::WidgetBodyAction;
use crate::widgets_canvas::renderers::WidgetDataContext;
use crate::widgets_canvas::renderers::WidgetHeaderMeta;
use crate::widgets_canvas::ui::WidgetLocalState;
use crate::widgets_canvas::ui::WidgetPaintCtx;

pub(super) struct ContextBreakdownWidget;

fn category_label(source: &str) -> &'static str {
    match source {
        "instructions" => "Instructions",
        "projectInstructions" => "Project docs",
        "skills" => "Skills",
        "memory" => "Memory",
        "conversation" => "Conversation",
        "toolCalls" => "Tool calls",
        "toolOutput" => "Tool output",
        "toolSchemas" => "Tool schemas",
        "mcpSchemas" => "MCP schemas",
        "compaction" => "Compaction",
        "reasoning" => "Reasoning",
        _ => "Other",
    }
}

fn category_color(source: &str) -> Color {
    let rich = matches!(
        effective_stdout_color_level(),
        StdoutColorLevel::TrueColor | StdoutColorLevel::Ansi256
    );
    if !rich {
        return match source {
            "conversation" => Color::Cyan,
            "toolOutput" | "toolCalls" => Color::Yellow,
            "toolSchemas" | "mcpSchemas" => Color::Magenta,
            "instructions" | "projectInstructions" => Color::Blue,
            "compaction" | "reasoning" => Color::Green,
            _ => Color::Gray,
        };
    }
    let rgb = match source {
        "conversation" => (56, 189, 248),         // sky cyan
        "toolOutput" => (251, 146, 60),           // amber orange
        "toolCalls" => (250, 204, 21),            // warm yellow
        "toolSchemas" => (167, 139, 250),         // soft violet
        "mcpSchemas" => (232, 121, 249),          // orchid magenta
        "instructions" => (96, 165, 250),         // cornflower blue
        "projectInstructions" => (52, 211, 153),  // emerald
        "compaction" => (45, 212, 191),           // teal
        "reasoning" => (244, 114, 182),           // rose
        "skills" => (163, 230, 53),               // lime
        "memory" => (129, 140, 248),              // indigo
        _ => (148, 163, 184),                     // slate
    };
    best_color(rgb)
}

impl WidgetRenderer for ContextBreakdownWidget {
    fn header_meta(
        &self,
        _local: &WidgetLocalState,
        data: &WidgetDataContext,
    ) -> WidgetHeaderMeta {
        let cb = &data.context_breakdown;
        if cb.loading && cb.sources.is_empty() {
            return WidgetHeaderMeta {
                icon: "▦",
                icon_style: crate::style::accent_style(),
                title: "Context",
                badge: Some(("Loading".to_owned(), crate::style::accent_style())),
            };
        }
        let total: i64 = cb
            .sources
            .iter()
            .map(|(_, t)| *t)
            .fold(0, i64::saturating_add);
        let window = cb.context_window.or(data.context_window);
        let badge = match window.filter(|w| *w > 0) {
            Some(win) if total > 0 => {
                let pct = (total as f64 / win as f64 * 100.0).clamp(0.0, 100.0);
                let style = if pct >= 85.0 {
                    crate::style::status_style(StatusTone::Failure)
                } else if pct >= 65.0 {
                    crate::style::status_style(StatusTone::Attention)
                } else {
                    Style::default().dim()
                };
                Some((format!("{pct:.0}%"), style))
            }
            _ => None,
        };
        WidgetHeaderMeta {
            icon: "▦",
            icon_style: crate::style::accent_style(),
            title: "Context",
            badge,
        }
    }

    fn paint_body(&self, ctx: &mut WidgetPaintCtx<'_>, data: &WidgetDataContext) {
        let inner = ctx.inner;
        let bottom = inner.bottom();
        let cb = &data.context_breakdown;

        let footer_y = if inner.height >= 4 {
            Some(bottom - 1)
        } else {
            None
        };
        let content_bottom = footer_y.unwrap_or(bottom);

        if cb.sources.is_empty() {
            let msg = if cb.loading {
                "Reading context breakdown..."
            } else if let Some(err) = &cb.error {
                err.as_str()
            } else {
                "No context breakdown yet"
            };
            ctx.paint_line(
                inner.y,
                Line::from(Span::styled(msg.to_owned(), Style::default().dim())),
            );
            if let Some(fy) = footer_y {
                paint_footer(ctx, inner, fy);
            }
            return;
        }

        let total: i64 = cb
            .sources
            .iter()
            .map(|(_, t)| (*t).max(0))
            .fold(0, i64::saturating_add);
        let window = cb.context_window.or(data.context_window).filter(|w| *w > 0);
        let denom = window.unwrap_or(total.max(1)) as f64;

        let non_zero: Vec<(&str, i64, Color)> = cb
            .sources
            .iter()
            .filter(|(_, tokens)| *tokens > 0)
            .map(|(key, tokens)| (key.as_str(), *tokens, category_color(key)))
            .collect();

        let summary_y = inner.y;
        let bar_y = inner.y + 1;
        let list_start_y = inner.y + 2;
        let available_rows = usize::from(content_bottom.saturating_sub(list_start_y));
        let max_scroll = non_zero.len().saturating_sub(available_rows);
        let offset = ctx.scroll.min(max_scroll);

        // Detect whether pointer is hovering a category legend row first so bar highlights in sync.
        let hovered_row_idx = ctx.hovered_point.and_then(|(hx, hy)| {
            if hx >= inner.x
                && hx < inner.right()
                && hy >= list_start_y
                && hy < content_bottom
            {
                let idx = offset + usize::from(hy - list_start_y);
                (idx < non_zero.len()).then_some(idx)
            } else {
                None
            }
        });

        let segments: Vec<(f64, Color)> = non_zero
            .iter()
            .map(|(_, tokens, color)| (*tokens as f64 / denom, *color))
            .collect();

        let hovered_bar_idx = if bar_y < content_bottom {
            ctx.paint_stacked_bar(
                Rect::new(inner.x, bar_y, inner.width, 1),
                &segments,
                hovered_row_idx,
            )
        } else {
            None
        };

        let active_idx = hovered_bar_idx.or(hovered_row_idx);

        // Summary line reflects hovered segment/row or total window usage.
        if summary_y < content_bottom {
            let line = if let Some(idx) = active_idx
                && let Some((key, tokens, color)) = non_zero.get(idx)
            {
                let pct = (*tokens as f64 / denom * 100.0).clamp(0.0, 100.0);
                Line::from(vec![
                    Span::styled("■ ", Style::default().fg(*color)),
                    Span::styled(category_label(key), Style::default().bold()),
                    Span::styled(
                        format!("  {}  {pct:.1}%", format_tokens_compact(*tokens)),
                        Style::default().dim(),
                    ),
                ])
            } else if let Some(win) = window {
                let pct = (total as f64 / win as f64 * 100.0).clamp(0.0, 100.0);
                Line::from(Span::styled(
                    format!(
                        "~{} / {}  ({pct:.0}%)",
                        format_tokens_compact(total),
                        format_tokens_compact(win)
                    ),
                    Style::default().bold(),
                ))
            } else {
                Line::from(Span::styled(
                    format!("~{} tokens", format_tokens_compact(total)),
                    Style::default().bold(),
                ))
            };
            ctx.paint_line(summary_y, line);
        }

        // Scrollable category legend
        let mut rendered_rows = 0usize;
        for (row_offset, &(key, tokens, color)) in non_zero
            .iter()
            .skip(offset)
            .take(available_rows)
            .enumerate()
        {
            rendered_rows += 1;
            let idx = offset + row_offset;
            let y = list_start_y + row_offset as u16;
            let row_rect = Rect::new(inner.x, y, inner.width, 1);
            let focused = active_idx == Some(idx);
            if focused {
                ctx.buf.set_style(
                    row_rect,
                    crate::style::hover_style(crate::style::shortcut_hud_style()),
                );
            }

            let pct = (tokens as f64 / denom * 100.0).clamp(0.0, 100.0);
            let right_text = format!("  {}  {pct:>4.1}%", format_tokens_compact(tokens));
            let show_right = right_text.len() + 6 <= usize::from(inner.width);
            let left_w = if show_right {
                usize::from(inner.width).saturating_sub(right_text.len())
            } else {
                usize::from(inner.width)
            };

            let left_line = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                Line::from(vec![
                    Span::styled("■ ", Style::default().fg(color)),
                    Span::styled(
                        category_label(key),
                        if focused {
                            Style::default().bold()
                        } else {
                            Style::default()
                        },
                    ),
                ]),
                left_w,
            );
            left_line.render(Rect::new(inner.x, y, left_w as u16, 1), ctx.buf);

            if show_right {
                let rx = inner.right().saturating_sub(right_text.len() as u16);
                Line::from(Span::styled(
                    right_text,
                    if focused {
                        Style::default().bold()
                    } else {
                        Style::default().dim()
                    },
                ))
                .render(Rect::new(rx, y, inner.right().saturating_sub(rx), 1), ctx.buf);
            }
        }

        if !cb.tool_schemas_known {
            let hint_y = list_start_y + rendered_rows as u16;
            if hint_y < content_bottom {
                ctx.paint_line(
                    hint_y,
                    Line::from(Span::styled(
                        "Tool schemas populate after next turn",
                        Style::default().dim(),
                    )),
                );
            }
        }

        if let Some(fy) = footer_y {
            paint_footer(ctx, inner, fy);
        }
    }
}

fn paint_footer(ctx: &mut WidgetPaintCtx<'_>, inner: Rect, fy: u16) {
    if ctx.local.compact_confirm_armed {
        ctx.paint_compact_control(inner.x, fy);
    } else {
        ctx.paint_compact_control(inner.x, fy);
        ctx.paint_chip_right(
            inner.right(),
            fy,
            "↻ Refresh",
            None,
            WidgetBodyAction::RefreshContextBreakdown,
        );
    }
}
