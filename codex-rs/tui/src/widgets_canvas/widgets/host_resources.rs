//! Host Resources (CPU, RAM, load average, and hoverable sparklines) workflow widget renderer.

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Widget;

use crate::host_stats::format_gib;
use crate::style::StatusTone;

use super::WidgetRenderer;
use crate::widgets_canvas::renderers::WidgetBodyAction;
use crate::widgets_canvas::renderers::WidgetDataContext;
use crate::widgets_canvas::renderers::WidgetHeaderMeta;
use crate::widgets_canvas::ui::WidgetLocalState;
use crate::widgets_canvas::ui::WidgetPaintCtx;
use crate::widgets_canvas::usage_pacing::paint_bar;

pub(super) struct HostResourcesWidget;

fn resource_tone(percent: u8) -> StatusTone {
    if percent >= 90 {
        StatusTone::Failure
    } else if percent >= 75 {
        StatusTone::Attention
    } else {
        StatusTone::Success
    }
}

impl WidgetRenderer for HostResourcesWidget {
    fn header_meta(
        &self,
        local: &WidgetLocalState,
        data: &WidgetDataContext,
    ) -> WidgetHeaderMeta {
        let stats = &data.host_resources;
        if local.paused {
            return WidgetHeaderMeta {
                icon: "▣",
                icon_style: Style::default().dim(),
                title: "Host",
                badge: Some(("Paused".to_owned(), Style::default().dim())),
            };
        }
        let max_pct = stats
            .cpu_percent
            .into_iter()
            .chain(stats.memory_percent)
            .max();
        let tone = max_pct.map(resource_tone);
        let style = tone.map_or_else(
            || Style::default().dim(),
            |t| match t {
                StatusTone::Success => Style::default().dim(),
                _ => crate::style::status_style(t),
            },
        );
        let badge = match (stats.cpu_percent, stats.memory_percent) {
            (Some(c), Some(m)) => Some((format!("CPU {c}%  RAM {m}%"), style)),
            (None, Some(m)) => Some((format!("RAM {m}%"), style)),
            (Some(c), None) => Some((format!("CPU {c}%"), style)),
            (None, None) => None,
        };
        WidgetHeaderMeta {
            icon: "▣",
            icon_style: tone
                .filter(|t| !matches!(t, StatusTone::Success))
                .map_or_else(crate::style::accent_style, crate::style::status_style),
            title: "Host",
            badge,
        }
    }

    fn paint_body(&self, ctx: &mut WidgetPaintCtx<'_>, data: &WidgetDataContext) {
        let inner = ctx.inner;
        let bottom = inner.bottom();
        let stats = &data.host_resources;

        if !stats.supported {
            ctx.paint_line(
                inner.y,
                Line::from(Span::styled(
                    "Host metrics require Linux (/proc)",
                    Style::default().dim(),
                )),
            );
            return;
        }

        let footer_y = if inner.height >= 4 {
            Some(bottom - 1)
        } else {
            None
        };
        let content_bottom = footer_y.unwrap_or(bottom);
        let expanded = content_bottom.saturating_sub(inner.y) >= 7 && inner.width >= 30;
        let mut y = inner.y;

        if expanded {
            // Expanded view: CPU heading + bar + interactive sparkline, RAM heading + bar + sparkline, load avg
            let cpu_pct = stats.cpu_percent;
            let cpu_tone = cpu_pct.map_or(StatusTone::Success, resource_tone);
            let cpu_spark_y = y + 2;
            let hovered_cpu = if cpu_spark_y < content_bottom && !stats.cpu_history.is_empty() {
                ctx.paint_sparkline(
                    Rect::new(inner.x, cpu_spark_y, inner.width, 1),
                    &stats.cpu_history,
                    cpu_tone,
                )
            } else {
                None
            };
            if y < content_bottom {
                let heading = match (cpu_pct, hovered_cpu, stats.cpu_cores) {
                    (_, Some((_, hv)), _) => format!("CPU  {hv}%  (hovered sample)"),
                    (Some(p), None, Some(cores)) => format!("CPU  {p}%  ({cores} cores)"),
                    (Some(p), None, None) => format!("CPU  {p}%"),
                    (None, None, _) => "CPU  sampling...".to_owned(),
                };
                ctx.paint_line(y, Line::from(Span::styled(heading, Style::default().bold())));
                y += 1;
            }
            if y < content_bottom {
                paint_bar(
                    Rect::new(inner.x, y, inner.width, 1),
                    f64::from(cpu_pct.unwrap_or(0)),
                    None,
                    cpu_tone,
                    ctx.buf,
                );
                y += 1;
            }
            if y == cpu_spark_y && y < content_bottom {
                if stats.cpu_history.is_empty() {
                    ctx.paint_line(
                        y,
                        Line::from(Span::styled("Collecting CPU history...", Style::default().dim())),
                    );
                }
                y += 1;
            }
            if y < content_bottom {
                y += 1; // spacer
            }

            let mem_pct = stats.memory_percent;
            let mem_tone = mem_pct.map_or(StatusTone::Success, resource_tone);
            let mem_spark_y = y + 2;
            let hovered_mem = if mem_spark_y < content_bottom && !stats.memory_history.is_empty() {
                ctx.paint_sparkline(
                    Rect::new(inner.x, mem_spark_y, inner.width, 1),
                    &stats.memory_history,
                    mem_tone,
                )
            } else {
                None
            };
            if y < content_bottom {
                let heading = match (
                    mem_pct,
                    hovered_mem,
                    stats.memory_used_bytes,
                    stats.memory_total_bytes,
                ) {
                    (_, Some((_, hv)), _, _) => format!("RAM  {hv}%  (hovered sample)"),
                    (Some(p), None, Some(used), Some(total)) => {
                        format!("RAM  {p}%  ({} / {})", format_gib(used), format_gib(total))
                    }
                    (Some(p), None, _, _) => format!("RAM  {p}%"),
                    (None, None, _, _) => "RAM  sampling...".to_owned(),
                };
                ctx.paint_line(y, Line::from(Span::styled(heading, Style::default().bold())));
                y += 1;
            }
            if y < content_bottom {
                paint_bar(
                    Rect::new(inner.x, y, inner.width, 1),
                    f64::from(mem_pct.unwrap_or(0)),
                    None,
                    mem_tone,
                    ctx.buf,
                );
                y += 1;
            }
            if y == mem_spark_y && y < content_bottom {
                y += 1;
            }
            if y < content_bottom
                && let Some((one, five, fifteen)) = stats.load_avg
            {
                ctx.paint_line(
                    y,
                    Line::from(Span::styled(
                        format!("Load  {one:.2}  {five:.2}  {fifteen:.2}"),
                        Style::default().dim(),
                    )),
                );
            }
        } else {
            // Compact rail view: 1 row CPU, 1 row RAM, 1 row Load
            if y < content_bottom {
                let pct_text = stats
                    .cpu_percent
                    .map_or_else(|| " --".to_owned(), |p| format!(" {p:>3}%"));
                let label = "CPU  ";
                let bar_w = inner
                    .width
                    .saturating_sub((label.len() + pct_text.len()) as u16)
                    .max(6);
                Line::from(Span::styled(label, Style::default().bold()))
                    .render(Rect::new(inner.x, y, label.len() as u16, 1), ctx.buf);
                paint_bar(
                    Rect::new(inner.x + label.len() as u16, y, bar_w, 1),
                    f64::from(stats.cpu_percent.unwrap_or(0)),
                    None,
                    stats.cpu_percent.map_or(StatusTone::Success, resource_tone),
                    ctx.buf,
                );
                let tail_x = inner.x + label.len() as u16 + bar_w;
                let tail_w = inner.right().saturating_sub(tail_x);
                if tail_w > 0 {
                    Line::from(Span::styled(pct_text, Style::default().dim()))
                        .render(Rect::new(tail_x, y, tail_w, 1), ctx.buf);
                }
                y += 1;
            }
            if y < content_bottom {
                let ratio = match (stats.memory_used_bytes, stats.memory_total_bytes) {
                    (Some(u), Some(t)) if inner.width >= 30 => {
                        format!("  {}/{}", format_gib(u), format_gib(t))
                    }
                    _ => String::new(),
                };
                let right_text = stats.memory_percent.map_or_else(
                    || " --".to_owned(),
                    |p| format!(" {p:>3}%{ratio}"),
                );
                let label = "RAM  ";
                let bar_w = inner
                    .width
                    .saturating_sub((label.len() + right_text.len()) as u16)
                    .max(6);
                Line::from(Span::styled(label, Style::default().bold()))
                    .render(Rect::new(inner.x, y, label.len() as u16, 1), ctx.buf);
                paint_bar(
                    Rect::new(inner.x + label.len() as u16, y, bar_w, 1),
                    f64::from(stats.memory_percent.unwrap_or(0)),
                    None,
                    stats
                        .memory_percent
                        .map_or(StatusTone::Success, resource_tone),
                    ctx.buf,
                );
                let tail_x = inner.x + label.len() as u16 + bar_w;
                let tail_w = inner.right().saturating_sub(tail_x);
                if tail_w > 0 {
                    let line = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                        Line::from(Span::styled(right_text, Style::default().dim())),
                        usize::from(tail_w),
                    );
                    line.render(Rect::new(tail_x, y, tail_w, 1), ctx.buf);
                }
                y += 1;
            }
            if y < content_bottom
                && let Some((one, five, fifteen)) = stats.load_avg
            {
                let cores = stats
                    .cpu_cores
                    .map(|c| format!("   {c}c"))
                    .unwrap_or_default();
                ctx.paint_line(
                    y,
                    Line::from(Span::styled(
                        format!("Load  {one:.2}  {five:.2}  {fifteen:.2}{cores}"),
                        Style::default().dim(),
                    )),
                );
            }
        }

        if let Some(fy) = footer_y {
            let pause_label = if ctx.local.paused { "Resume" } else { "Pause" };
            ctx.paint_chip(
                inner.x,
                fy,
                pause_label,
                None,
                WidgetBodyAction::TogglePaused,
            );
            ctx.paint_chip_right(
                inner.right(),
                fy,
                "↻ Refresh",
                None,
                WidgetBodyAction::RefreshHostResources,
            );
        }
    }
}
