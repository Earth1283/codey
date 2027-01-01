//! Linear rate-limit pacing math and responsive Context & Usage widget renderer.
//!
//! Renders a solid-track progress bar with an inline colored vertical tick (`┃`) marking
//! expected linear consumption (`elapsed / window`), scaling smoothly from compact rail gauges
//! up to large cards with exhaustion estimates ("Your usage is estimated to run out in ...")
//! and session token breakdowns. Uses zero middle dots.

use chrono::Utc;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Widget;

use crate::color::blend;
use crate::color::is_light;
use crate::status::RateLimitSnapshotDisplay;
use crate::status::RateLimitWindowDisplay;
use crate::status::format_tokens_compact;
use crate::style::StatusTone;
use crate::terminal_palette::StdoutColorLevel;
use crate::terminal_palette::best_color;
use crate::terminal_palette::default_bg;
use crate::terminal_palette::effective_stdout_color_level;
use crate::token_usage::TokenUsageInfo;

/// Computed linear pacing metrics for one rate-limit window (e.g. 5h session or 7d weekly).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LinearPacing {
    pub(crate) used_percent: f64,
    /// Expected percentage consumed at uniform linear usage right now (`elapsed / window * 100`).
    pub(crate) expected_percent: f64,
    /// `used_percent - expected_percent` (`+` ahead of linear pace, `-` under pace / headroom).
    pub(crate) delta_percent: f64,
    pub(crate) elapsed_secs: i64,
    pub(crate) remaining_secs: i64,
    pub(crate) window_secs: i64,
    /// Sustainable allowance per hour (for <=24h windows) or per day (for >24h windows).
    pub(crate) sustainable_pct_per_unit: f64,
    pub(crate) unit_label: &'static str,
    /// Projected total usage percentage at window reset at the current average burn rate.
    pub(crate) projected_end_percent: Option<f64>,
    /// Seconds until 100% consumption if current average burn rate will exhaust the window early.
    pub(crate) time_to_exhaustion_secs: Option<i64>,
}

impl LinearPacing {
    pub(crate) fn compute(window: &RateLimitWindowDisplay, now_unix: i64) -> Option<Self> {
        let window_minutes = window.window_minutes.filter(|&mins| mins > 0)?;
        let resets_at_unix = window.resets_at_unix?;
        let window_secs = window_minutes.saturating_mul(60);
        if window_secs <= 0 {
            return None;
        }
        let remaining_secs = resets_at_unix.saturating_sub(now_unix).clamp(0, window_secs);
        let elapsed_secs = window_secs.saturating_sub(remaining_secs);
        let used_percent = window.used_percent.clamp(0.0, 100.0);
        let expected_percent = (elapsed_secs as f64 / window_secs as f64) * 100.0;
        let delta_percent = used_percent - expected_percent;

        let remaining_pct = (100.0 - used_percent).max(0.0);
        let (unit_secs, unit_label) = if window_secs > 24 * 3600 {
            (86_400.0, "d")
        } else {
            (3_600.0, "h")
        };
        let sustainable_pct_per_unit = if remaining_secs > 0 {
            remaining_pct / (remaining_secs as f64 / unit_secs)
        } else {
            0.0
        };

        // Require at least 2 minutes of elapsed window and >0.5% usage before extrapolating burn rate.
        let (projected_end_percent, time_to_exhaustion_secs) =
            if elapsed_secs >= 120 && used_percent >= 0.5 && remaining_secs > 0 {
                let burn_pct_per_sec = used_percent / (elapsed_secs as f64);
                let projected = burn_pct_per_sec * (window_secs as f64);
                let exhaustion = if remaining_pct <= 0.0 {
                    Some(0)
                } else {
                    let secs_left = (remaining_pct / burn_pct_per_sec).round() as i64;
                    (secs_left < remaining_secs).then_some(secs_left.max(0))
                };
                (Some(projected), exhaustion)
            } else {
                (None, None)
            };

        Some(Self {
            used_percent,
            expected_percent,
            delta_percent,
            elapsed_secs,
            remaining_secs,
            window_secs,
            sustainable_pct_per_unit,
            unit_label,
            projected_end_percent,
            time_to_exhaustion_secs,
        })
    }

    pub(crate) fn elapsed_label(&self) -> String {
        if self.window_secs >= 2 * 86_400 {
            let total_days = (self.window_secs / 86_400).max(1);
            let current_day = (self.elapsed_secs / 86_400 + 1).clamp(1, total_days);
            format!("day {current_day} of {total_days}")
        } else {
            format!(
                "{} of {}",
                format_duration_compact(self.elapsed_secs),
                format_duration_compact(self.window_secs)
            )
        }
    }

    pub(crate) fn exhaustion_sentence(&self) -> Option<String> {
        if self.used_percent >= 100.0 {
            return Some("Usage limit reached for this window".to_owned());
        }
        if let Some(secs) = self.time_to_exhaustion_secs {
            return Some(format!(
                "Your usage is estimated to run out in {}",
                format_duration_compact(secs)
            ));
        }
        self.projected_end_percent.map(|projected| {
            format!(
                "At this pace, you'll finish near {:.0}% before reset",
                projected.clamp(0.0, 100.0)
            )
        })
    }

    pub(crate) fn pace_tone(&self) -> StatusTone {
        if self.used_percent >= 90.0 || self.delta_percent > 20.0 {
            StatusTone::Failure
        } else if self.delta_percent > 5.0 {
            StatusTone::Attention
        } else {
            StatusTone::Success
        }
    }
}

pub(crate) fn format_duration_compact(total_secs: i64) -> String {
    let secs = total_secs.max(0);
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    if days > 0 {
        if hours > 0 {
            format!("{days}d {hours}h")
        } else {
            format!("{days}d")
        }
    } else if hours > 0 {
        if mins > 0 {
            format!("{hours}h {mins}m")
        } else {
            format!("{hours}h")
        }
    } else if mins > 0 {
        format!("{mins}m")
    } else {
        "<1m".to_owned()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UsageDensity {
    Compact,
    Medium,
    Expanded,
}

pub(crate) fn usage_density(inner: Rect) -> UsageDensity {
    if inner.height >= 15 && inner.width >= 44 {
        UsageDensity::Expanded
    } else if inner.height >= 9 && inner.width >= 34 {
        UsageDensity::Medium
    } else {
        UsageDensity::Compact
    }
}

pub(crate) struct UsageWidgetInput<'a> {
    pub(crate) token_info: Option<&'a TokenUsageInfo>,
    pub(crate) context_window: Option<i64>,
    pub(crate) rate_limits: Option<&'a RateLimitSnapshotDisplay>,
    pub(crate) now_unix: Option<i64>,
}

/// Paint the responsive Context & Usage widget and return the clickable `[↻ Refresh]` rect if shown.
pub(crate) fn paint_usage_widget(
    inner: Rect,
    buf: &mut Buffer,
    input: &UsageWidgetInput<'_>,
    hovered_refresh: bool,
) -> Option<Rect> {
    if inner.width < 14 || inner.height < 2 {
        return None;
    }
    let now_unix = input.now_unix.unwrap_or_else(|| Utc::now().timestamp());
    let density = usage_density(inner);
    let mut y = inner.y;
    let bottom = inner.bottom();

    // 1. Context Window Gauge
    let (ctx_used, ctx_window) = context_tokens(input.token_info, input.context_window);
    let ctx_pct = match (ctx_used, ctx_window) {
        (Some(used), Some(win)) if win > 0 => Some((used as f64 / win as f64 * 100.0).clamp(0.0, 100.0)),
        _ => None,
    };

    match density {
        UsageDensity::Compact => {
            if y < bottom {
                let pct_text = ctx_pct.map_or_else(|| "--".to_owned(), |p| format!("{p:.0}%"));
                let ratio_text = match (ctx_used, ctx_window) {
                    (Some(u), Some(w)) => {
                        format!(" {}/{}", format_tokens_compact(u), format_tokens_compact(w))
                    }
                    _ => String::new(),
                };
                let right_text = format!(" {pct_text}{ratio_text}");
                let label = "Ctx  ";
                let bar_w = inner
                    .width
                    .saturating_sub((label.len() + right_text.len()) as u16)
                    .max(6);
                Line::from(Span::styled(label, Style::default().bold()))
                    .render(Rect::new(inner.x, y, label.len() as u16, 1), buf);
                paint_bar(
                    Rect::new(inner.x + label.len() as u16, y, bar_w, 1),
                    ctx_pct.unwrap_or(0.0),
                    None,
                    context_tone(ctx_pct.unwrap_or(0.0)),
                    buf,
                );
                let tail_x = inner.x + label.len() as u16 + bar_w;
                let tail_w = inner.right().saturating_sub(tail_x);
                if tail_w > 0 {
                    let tail = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                        Line::from(Span::styled(right_text, Style::default().dim())),
                        usize::from(tail_w),
                    );
                    tail.render(Rect::new(tail_x, y, tail_w, 1), buf);
                }
                y += 1;
            }
        }
        UsageDensity::Medium | UsageDensity::Expanded => {
            if y < bottom {
                let summary = match (ctx_used, ctx_window, ctx_pct) {
                    (Some(u), Some(w), Some(p)) => format!(
                        "Context  {p:.0}%  ({} / {})",
                        format_tokens_compact(u),
                        format_tokens_compact(w)
                    ),
                    (Some(u), None, _) => format!("Context  {} tokens", format_tokens_compact(u)),
                    _ => "Context  waiting for usage".to_owned(),
                };
                let line = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                    Line::from(Span::styled(summary, Style::default().bold())),
                    usize::from(inner.width),
                );
                line.render(Rect::new(inner.x, y, inner.width, 1), buf);
                y += 1;
            }
            if y < bottom {
                paint_bar(
                    Rect::new(inner.x, y, inner.width, 1),
                    ctx_pct.unwrap_or(0.0),
                    None,
                    context_tone(ctx_pct.unwrap_or(0.0)),
                    buf,
                );
                y += 1;
            }
            if density == UsageDensity::Expanded && y < bottom {
                if let Some(info) = input.token_info {
                    let total = &info.total_token_usage;
                    let cached_pct = if total.input_tokens > 0 {
                        (total.cached_input_tokens as f64 / total.input_tokens as f64 * 100.0)
                            .clamp(0.0, 100.0)
                    } else {
                        0.0
                    };
                    let breakdown = format!(
                        "In {}  Cached {} ({cached_pct:.0}%)  Out {}  Reason {}",
                        format_tokens_compact(total.input_tokens),
                        format_tokens_compact(total.cached_input_tokens),
                        format_tokens_compact(total.output_tokens),
                        format_tokens_compact(total.reasoning_output_tokens),
                    );
                    let line = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                        Line::from(Span::styled(breakdown, Style::default().dim())),
                        usize::from(inner.width),
                    );
                    line.render(Rect::new(inner.x, y, inner.width, 1), buf);
                    y += 1;
                }
            }
            if y < bottom {
                y += 1; // clean blank breathing row
            }
        }
    }

    // Reserve the last row for [↻ Refresh] on Medium/Expanded when space allows.
    let refresh_rect = if matches!(density, UsageDensity::Medium | UsageDensity::Expanded)
        && bottom.saturating_sub(y) >= 2
    {
        let label = "[↻ Refresh]";
        let w = (label.chars().count() as u16).min(inner.width);
        let rect = Rect::new(inner.right().saturating_sub(w), bottom - 1, w, 1);
        let style = if hovered_refresh {
            crate::style::accent_style().bold()
        } else {
            Style::default().dim()
        };
        Line::from(Span::styled(label, style)).render(rect, buf);
        Some(rect)
    } else {
        None
    };

    let content_bottom = refresh_rect.map_or(bottom, |r| r.y);

    // 2. Rate-limit windows (Primary / 5h session, Secondary / Weekly)
    let mut windows: Vec<(&str, &RateLimitWindowDisplay)> = Vec::new();
    if let Some(snapshot) = input.rate_limits {
        if let Some(primary) = snapshot.primary.as_ref() {
            windows.push((window_heading(primary, false), primary));
        }
        if let Some(secondary) = snapshot.secondary.as_ref() {
            windows.push((window_heading(secondary, true), secondary));
        }
    }

    if windows.is_empty() {
        if y < content_bottom {
            let line = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                Line::from(Span::styled("Rate limits unavailable", Style::default().dim())),
                usize::from(inner.width),
            );
            line.render(Rect::new(inner.x, y, inner.width, 1), buf);
        }
        return refresh_rect;
    }

    for (idx, (heading, window)) in windows.iter().enumerate() {
        if y >= content_bottom {
            break;
        }
        let pacing = LinearPacing::compute(window, now_unix);
        let tone = pacing
            .as_ref()
            .map_or_else(|| context_tone(window.used_percent), LinearPacing::pace_tone);
        let expected_pct = pacing.as_ref().map(|p| p.expected_percent);

        match density {
            UsageDensity::Compact => {
                let short_label = short_window_label(window, idx > 0);
                let pct_part = format!(" {:.0}%", window.used_percent);
                let extra = pacing
                    .as_ref()
                    .map(|p| format!("  {}", format_duration_compact(p.remaining_secs)))
                    .unwrap_or_default();
                let right_text = format!("{pct_part}{extra}");
                let bar_w = inner
                    .width
                    .saturating_sub((short_label.len() + right_text.len()) as u16)
                    .max(6);
                Line::from(Span::styled(short_label, Style::default().bold()))
                    .render(Rect::new(inner.x, y, short_label.len() as u16, 1), buf);
                paint_bar(
                    Rect::new(inner.x + short_label.len() as u16, y, bar_w, 1),
                    window.used_percent,
                    expected_pct,
                    tone,
                    buf,
                );
                let tail_x = inner.x + short_label.len() as u16 + bar_w;
                let tail_w = inner.right().saturating_sub(tail_x);
                if tail_w > 0 {
                    let tail = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                        Line::from(Span::styled(right_text, Style::default().dim())),
                        usize::from(tail_w),
                    );
                    tail.render(Rect::new(tail_x, y, tail_w, 1), buf);
                }
                y += 1;
            }
            UsageDensity::Medium | UsageDensity::Expanded => {
                // Heading row
                let heading_line = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                    Line::from(Span::styled((*heading).to_owned(), Style::default().bold())),
                    usize::from(inner.width),
                );
                heading_line.render(Rect::new(inner.x, y, inner.width, 1), buf);
                y += 1;
                if y >= content_bottom {
                    break;
                }

                // Bar + "14% used" right beside it (clean Claude-Code-inspired layout)
                let used_text = format!("  {:.0}% used", window.used_percent);
                let bar_w = inner
                    .width
                    .saturating_sub(used_text.len() as u16)
                    .max(8);
                paint_bar(
                    Rect::new(inner.x, y, bar_w, 1),
                    window.used_percent,
                    expected_pct,
                    tone,
                    buf,
                );
                let tail_x = inner.x + bar_w;
                let tail_w = inner.right().saturating_sub(tail_x);
                if tail_w > 0 {
                    Line::from(Span::raw(used_text)).render(Rect::new(tail_x, y, tail_w, 1), buf);
                }
                y += 1;
                if y >= content_bottom {
                    break;
                }

                // Subtitle: "Resets 3:20pm   3h 36m of 5h   pace 72% (-58%)" (no middle dots)
                let mut parts = Vec::new();
                if let Some(resets) = window.resets_at.as_deref() {
                    parts.push(format!("Resets {resets}"));
                }
                if let Some(p) = &pacing {
                    parts.push(p.elapsed_label());
                    let sign = if p.delta_percent >= 0.0 { "+" } else { "" };
                    parts.push(format!(
                        "pace {:.0}% ({sign}{:.0}%)",
                        p.expected_percent, p.delta_percent
                    ));
                }
                let subtitle = parts.join("   ");
                let sub_line = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                    Line::from(Span::styled(subtitle, Style::default().dim())),
                    usize::from(inner.width),
                );
                sub_line.render(Rect::new(inner.x, y, inner.width, 1), buf);
                y += 1;

                // Expanded / xlarge exhaustion estimate + sustainable burn rate
                if density == UsageDensity::Expanded
                    && y < content_bottom
                    && let Some(p) = &pacing
                {
                    if let Some(sentence) = p.exhaustion_sentence() {
                        let style = if p.time_to_exhaustion_secs.is_some() || p.used_percent >= 90.0
                        {
                            crate::style::status_style(p.pace_tone())
                        } else {
                            Style::default().dim()
                        };
                        let est_line =
                            crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                                Line::from(Span::styled(sentence, style)),
                                usize::from(inner.width),
                            );
                        est_line.render(Rect::new(inner.x, y, inner.width, 1), buf);
                        y += 1;
                    }
                    if y < content_bottom && p.remaining_secs > 0 && p.used_percent < 100.0 {
                        let safe = format!(
                            "Safe remaining rate: {:.1}%/{}   {} left",
                            p.sustainable_pct_per_unit,
                            p.unit_label,
                            format_duration_compact(p.remaining_secs)
                        );
                        let safe_line =
                            crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                                Line::from(Span::styled(safe, Style::default().dim())),
                                usize::from(inner.width),
                            );
                        safe_line.render(Rect::new(inner.x, y, inner.width, 1), buf);
                        y += 1;
                    }
                }

                // Spacer before next meter
                if idx + 1 < windows.len() && y < content_bottom {
                    y += 1;
                }
            }
        }
    }

    refresh_rect
}

fn context_tokens(
    token_info: Option<&TokenUsageInfo>,
    context_window: Option<i64>,
) -> (Option<i64>, Option<i64>) {
    let used = token_info.map(|info| {
        let last = &info.last_token_usage;
        if last.total_tokens > 0 {
            last.total_tokens
        } else {
            info.total_token_usage.total_tokens
        }
    });
    let window = token_info
        .and_then(|info| info.model_context_window)
        .or(context_window);
    (used, window)
}

fn context_tone(percent: f64) -> StatusTone {
    if percent >= 85.0 {
        StatusTone::Failure
    } else if percent >= 65.0 {
        StatusTone::Attention
    } else {
        StatusTone::Success
    }
}

fn window_heading(window: &RateLimitWindowDisplay, is_secondary: bool) -> &'static str {
    match window.window_minutes {
        Some(mins) if mins >= 7 * 24 * 60 => "Current week",
        Some(mins) if mins >= 24 * 60 => "Daily limit",
        Some(300) => "Current session (5h)",
        Some(_) => "Session limit",
        None if is_secondary => "Weekly limit",
        None => "Current session",
    }
}

fn short_window_label(window: &RateLimitWindowDisplay, is_secondary: bool) -> &'static str {
    match window.window_minutes {
        Some(mins) if mins >= 7 * 24 * 60 => "7d   ",
        Some(mins) if mins >= 24 * 60 => "24h  ",
        Some(300) => "5h   ",
        Some(_) => "Win  ",
        None if is_secondary => "7d   ",
        None => "5h   ",
    }
}

/// Paint a solid-track progress bar with an optional distinct colored vertical tick (`┃`)
/// showing where linear usage should be at the current point in the window.
pub(crate) fn paint_bar(
    area: Rect,
    used_percent: f64,
    expected_percent: Option<f64>,
    tone: StatusTone,
    buf: &mut Buffer,
) {
    let area = area.intersection(buf.area);
    if area.width == 0 || area.height == 0 {
        return;
    }
    let width = usize::from(area.width);
    let used_clamped = used_percent.clamp(0.0, 100.0);
    let filled_cols = ((used_clamped / 100.0) * width as f64).round() as usize;
    let filled_cols = filled_cols.min(width);

    let marker_col = expected_percent.map(|expected| {
        let clamped = expected.clamp(0.0, 100.0);
        let col = ((clamped / 100.0) * (width.saturating_sub(1)) as f64).round() as usize;
        col.min(width.saturating_sub(1))
    });

    let rich_color = matches!(
        effective_stdout_color_level(),
        StdoutColorLevel::TrueColor | StdoutColorLevel::Ansi256
    );

    let track_bg = default_bg().map(|bg| {
        let target = if is_light(bg) { (0, 0, 0) } else { (255, 255, 255) };
        best_color(blend(target, bg, 0.14))
    });

    let fill_color = match tone {
        StatusTone::Success => {
            if rich_color {
                best_color(if default_bg().is_some_and(is_light) {
                    (28, 100, 200)
                } else {
                    (218, 226, 236)
                })
            } else {
                Color::White
            }
        }
        StatusTone::Attention => Color::Yellow,
        StatusTone::Failure => Color::Red,
    };

    // High-contrast distinct marker color for the linear pace line ("how much you should have used").
    let marker_color = match tone {
        StatusTone::Success => {
            if rich_color {
                best_color((56, 189, 248)) // vivid sky cyan
            } else {
                Color::Cyan
            }
        }
        StatusTone::Attention => {
            if rich_color {
                best_color((251, 146, 60)) // vivid orange
            } else {
                Color::Magenta
            }
        }
        StatusTone::Failure => {
            if rich_color {
                best_color((250, 204, 21)) // vivid gold over red fill
            } else {
                Color::Yellow
            }
        }
    };

    for i in 0..width {
        let x = area.x + i as u16;
        let is_filled = i < filled_cols;
        let is_marker = marker_col == Some(i);

        if is_marker {
            let mut style = Style::default().fg(marker_color).bold();
            if is_filled {
                style = style.bg(fill_color);
            } else if let Some(bg) = track_bg {
                style = style.bg(bg);
            }
            buf[(x, area.y)].set_symbol("┃").set_style(style);
        } else if is_filled {
            if rich_color && track_bg.is_some() {
                buf[(x, area.y)]
                    .set_symbol(" ")
                    .set_style(Style::default().bg(fill_color));
            } else {
                buf[(x, area.y)]
                    .set_symbol("█")
                    .set_style(Style::default().fg(fill_color));
            }
        } else if rich_color && let Some(bg) = track_bg {
            buf[(x, area.y)]
                .set_symbol(" ")
                .set_style(Style::default().bg(bg));
        } else {
            buf[(x, area.y)]
                .set_symbol("░")
                .set_style(Style::default().dim());
        }
    }
}
