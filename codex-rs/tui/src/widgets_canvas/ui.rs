//! Reusable mouse-native UI primitives for workflow widgets:
//! clickable chips, two-step compact confirmation buttons, tab bars, visual toggle switches,
//! segmented pills, interactive draggable sliders, sparklines, and hover-linked stacked bars.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Widget;
use unicode_width::UnicodeWidthStr;

use crate::color::blend;
use crate::color::is_light;
use crate::style::StatusTone;
use crate::terminal_palette::StdoutColorLevel;
use crate::terminal_palette::best_color;
use crate::terminal_palette::default_bg;
use crate::terminal_palette::effective_stdout_color_level;

use super::renderers::WidgetBodyAction;
use super::renderers::WidgetBodyTarget;

/// Ephemeral per-widget UI state (not persisted across restarts).
#[derive(Debug, Clone, Default)]
pub(crate) struct WidgetLocalState {
    pub(crate) compact_confirm_armed: bool,
    pub(crate) expanded_row_key: Option<String>,
    pub(crate) paused: bool,
    pub(crate) active_tab: usize,
    pub(crate) slider_preview: Option<(SliderKind, f64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SliderKind {
    MouseScrollSpeed,
}

impl SliderKind {
    pub(crate) fn bounds(self) -> (f64, f64, f64) {
        match self {
            Self::MouseScrollSpeed => (0.5, 3.0, 0.25),
        }
    }

    pub(crate) fn snap(self, raw: f64) -> f64 {
        let (min, max, step) = self.bounds();
        let clamped = raw.clamp(min, max);
        let steps = ((clamped - min) / step).round();
        let snapped = min + steps * step;
        // Avoid floating point noise like 1.5000000000000002.
        ((snapped * 100.0).round() / 100.0).clamp(min, max)
    }

    pub(crate) fn value_for_x(self, track: Rect, col: u16) -> f64 {
        let (min, max, _) = self.bounds();
        if track.width <= 1 {
            return min;
        }
        let offset = col
            .saturating_sub(track.x)
            .min(track.width.saturating_sub(1));
        let ratio = offset as f64 / (track.width.saturating_sub(1)) as f64;
        self.snap(min + ratio * (max - min))
    }

    pub(crate) fn ratio(self, value: f64) -> f64 {
        let (min, max, _) = self.bounds();
        ((value - min) / (max - min)).clamp(0.0, 1.0)
    }

    pub(crate) fn format_value(self, value: f64) -> String {
        match self {
            Self::MouseScrollSpeed => {
                let rounded = (value * 100.0).round() / 100.0;
                if (rounded.fract()).abs() < 0.005 {
                    format!("{rounded:.0}×")
                } else if ((rounded * 10.0).fract()).abs() < 0.05 {
                    format!("{rounded:.1}×")
                } else {
                    format!("{rounded:.2}×")
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SliderTarget {
    pub(crate) area: Rect,
    pub(crate) kind: SliderKind,
    pub(crate) current: f64,
}

pub(crate) struct WidgetPaintCtx<'a> {
    pub(crate) inner: Rect,
    pub(crate) buf: &'a mut Buffer,
    pub(crate) scroll: usize,
    pub(crate) hovered_point: Option<(u16, u16)>,
    pub(crate) local: &'a WidgetLocalState,
    pub(crate) targets: Vec<WidgetBodyTarget>,
    pub(crate) sliders: Vec<SliderTarget>,
}

impl<'a> WidgetPaintCtx<'a> {
    pub(crate) fn new(
        inner: Rect,
        buf: &'a mut Buffer,
        scroll: usize,
        hovered_point: Option<(u16, u16)>,
        local: &'a WidgetLocalState,
    ) -> Self {
        Self {
            inner,
            buf,
            scroll,
            hovered_point,
            local,
            targets: Vec::new(),
            sliders: Vec::new(),
        }
    }

    pub(crate) fn is_hovered(&self, rect: Rect) -> bool {
        self.hovered_point.is_some_and(|(x, y)| {
            x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom()
        })
    }

    pub(crate) fn paint_line(&mut self, y: u16, line: Line<'static>) {
        if y < self.inner.y || y >= self.inner.bottom() || self.inner.width == 0 {
            return;
        }
        let truncated = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
            line,
            usize::from(self.inner.width),
        );
        truncated.render(Rect::new(self.inner.x, y, self.inner.width, 1), self.buf);
    }

    /// Paint a clickable `[Label]` chip starting at `x` and return the next available x coordinate.
    pub(crate) fn paint_chip(
        &mut self,
        x: u16,
        y: u16,
        label: &str,
        tone: Option<StatusTone>,
        action: WidgetBodyAction,
    ) -> u16 {
        if y < self.inner.y || y >= self.inner.bottom() || x >= self.inner.right() {
            return x;
        }
        let text = format!("[{label}]");
        let w = (text.width() as u16).min(self.inner.right().saturating_sub(x));
        if w < 3 {
            return x;
        }
        let rect = Rect::new(x, y, w, 1);
        let hovered = self.is_hovered(rect);
        let style = if hovered {
            match tone {
                Some(t) => crate::style::status_style(t).bold().reversed(),
                None => crate::style::accent_style().bold(),
            }
        } else {
            match tone {
                Some(t) => crate::style::status_style(t),
                None => Style::default().dim(),
            }
        };
        let line = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
            Line::from(Span::styled(text, style)),
            usize::from(w),
        );
        line.render(rect, self.buf);
        self.targets.push(WidgetBodyTarget { area: rect, action });
        x.saturating_add(w).saturating_add(1)
    }

    /// Paint a right-aligned `[Label]` chip ending at `right` and return the new left boundary.
    pub(crate) fn paint_chip_right(
        &mut self,
        right: u16,
        y: u16,
        label: &str,
        tone: Option<StatusTone>,
        action: WidgetBodyAction,
    ) -> u16 {
        let text = format!("[{label}]");
        let needed = text.width() as u16;
        if right.saturating_sub(self.inner.x) < needed {
            return right;
        }
        let x = right.saturating_sub(needed);
        self.paint_chip(x, y, label, tone, action);
        x.saturating_sub(1)
    }

    /// Paint `[Compact]` or — when armed — inline `[✓ Confirm compact]` + `[× Cancel]`.
    pub(crate) fn paint_compact_control(&mut self, x: u16, y: u16) -> u16 {
        if self.local.compact_confirm_armed {
            let remaining = self.inner.right().saturating_sub(x);
            let confirm_label = if remaining >= 28 {
                "✓ Confirm compact"
            } else {
                "✓ Confirm"
            };
            let next_x = self.paint_chip(
                x,
                y,
                confirm_label,
                Some(StatusTone::Attention),
                WidgetBodyAction::ConfirmCompact,
            );
            let cancel_label = if self.inner.right().saturating_sub(next_x) >= 10 {
                "× Cancel"
            } else {
                "×"
            };
            self.paint_chip(
                next_x,
                y,
                cancel_label,
                None,
                WidgetBodyAction::CancelCompactConfirm,
            )
        } else {
            self.paint_chip(x, y, "Compact", None, WidgetBodyAction::ArmCompactConfirm)
        }
    }

    /// Paint a horizontal row of clickable tab pills; returns true if rendered.
    pub(crate) fn paint_tabs(&mut self, y: u16, labels: &[&str], active: usize) -> bool {
        if y < self.inner.y || y >= self.inner.bottom() || labels.is_empty() {
            return false;
        }
        let mut x = self.inner.x;
        for (idx, label) in labels.iter().enumerate() {
            let text = format!(" {label} ");
            let w = (text.width() as u16).min(self.inner.right().saturating_sub(x));
            if w < 3 {
                break;
            }
            let rect = Rect::new(x, y, w, 1);
            let hovered = self.is_hovered(rect);
            let is_active = idx == active;
            let style = if is_active {
                crate::style::accent_style().bold().reversed()
            } else if hovered {
                crate::style::hover_style(crate::style::shortcut_hud_style()).bold()
            } else {
                Style::default().dim()
            };
            Line::from(Span::styled(text, style)).render(rect, self.buf);
            self.targets.push(WidgetBodyTarget {
                area: rect,
                action: WidgetBodyAction::SelectTab(idx),
            });
            x = x.saturating_add(w).saturating_add(1);
        }
        true
    }

    /// Paint a full-width hoverable row with left spans and optional right-aligned badge.
    pub(crate) fn paint_clickable_row(
        &mut self,
        y: u16,
        left_spans: Vec<Span<'static>>,
        right_badge: Option<(String, Style)>,
        action: WidgetBodyAction,
    ) {
        if y < self.inner.y || y >= self.inner.bottom() || self.inner.width == 0 {
            return;
        }
        let row_rect = Rect::new(self.inner.x, y, self.inner.width, 1);
        let hovered = self.is_hovered(row_rect);
        if hovered {
            self.buf
                .set_style(row_rect, crate::style::hover_style(crate::style::shortcut_hud_style()));
        }

        let badge_w = right_badge
            .as_ref()
            .map_or(0u16, |(text, _)| (text.width() as u16).saturating_add(2));
        let show_badge = badge_w > 0 && badge_w + 6 <= self.inner.width;
        let left_w = if show_badge {
            self.inner.width.saturating_sub(badge_w)
        } else {
            self.inner.width
        };

        let left_line = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
            Line::from(left_spans),
            usize::from(left_w),
        );
        left_line.render(Rect::new(self.inner.x, y, left_w, 1), self.buf);

        if show_badge && let Some((text, style)) = right_badge {
            let text_w = text.width() as u16;
            let sx = self.inner.right().saturating_sub(text_w);
            let final_style = if hovered { style.bold() } else { style };
            Line::from(Span::styled(text, final_style))
                .render(Rect::new(sx, y, text_w, 1), self.buf);
        }

        self.targets.push(WidgetBodyTarget {
            area: row_rect,
            action,
        });
    }

    /// Paint a visual toggle switch row (`Label` on left, `[━━●] On` or `[●━━] Off` on right).
    pub(crate) fn paint_toggle_row(
        &mut self,
        y: u16,
        label: &str,
        enabled: bool,
        action: WidgetBodyAction,
    ) {
        if y < self.inner.y || y >= self.inner.bottom() || self.inner.width < 10 {
            return;
        }
        let row_rect = Rect::new(self.inner.x, y, self.inner.width, 1);
        let hovered = self.is_hovered(row_rect);
        if hovered {
            self.buf
                .set_style(row_rect, crate::style::hover_style(crate::style::shortcut_hud_style()));
        }

        let show_word = self.inner.width >= 26;
        let (switch_glyph, switch_style, word) = if enabled {
            (
                "━━●",
                crate::style::status_style(StatusTone::Success).bold(),
                " On",
            )
        } else {
            ("●━━", Style::default().dim(), " Off")
        };
        let right_w: u16 = if show_word { 9 } else { 5 };
        let label_w = self.inner.width.saturating_sub(right_w.saturating_add(1));

        let label_style = if hovered {
            Style::default().bold()
        } else if enabled {
            Style::default()
        } else {
            Style::default().dim()
        };
        let left_line = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
            Line::from(Span::styled(label.to_owned(), label_style)),
            usize::from(label_w),
        );
        left_line.render(Rect::new(self.inner.x, y, label_w, 1), self.buf);

        let bracket_style = if hovered {
            crate::style::accent_style()
        } else {
            Style::default().dim()
        };
        let mut right_spans = vec![
            Span::styled("[", bracket_style),
            Span::styled(switch_glyph, switch_style),
            Span::styled("]", bracket_style),
        ];
        if show_word {
            right_spans.push(Span::styled(
                word,
                if enabled {
                    crate::style::status_style(StatusTone::Success)
                } else {
                    Style::default().dim()
                },
            ));
        }
        let sx = self.inner.right().saturating_sub(right_w);
        Line::from(right_spans).render(Rect::new(sx, y, right_w, 1), self.buf);

        self.targets.push(WidgetBodyTarget {
            area: row_rect,
            action,
        });
    }

    /// Paint a visual segmented control row (`Label` on left, clickable `[A][B][C]` pills on right).
    pub(crate) fn paint_segmented_row(
        &mut self,
        y: u16,
        label: &str,
        options: &[(&str, bool, WidgetBodyAction)],
    ) {
        if y < self.inner.y || y >= self.inner.bottom() || options.is_empty() {
            return;
        }
        let total_pills_w: u16 = options
            .iter()
            .map(|(text, _, _)| (text.width() as u16).saturating_add(2))
            .sum::<u16>()
            .saturating_add(options.len().saturating_sub(1) as u16);

        let label_w = self.inner.width.saturating_sub(total_pills_w.saturating_add(1));
        if label_w >= 4 {
            let line = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                Line::from(Span::raw(label.to_owned())),
                usize::from(label_w),
            );
            line.render(Rect::new(self.inner.x, y, label_w, 1), self.buf);
        }

        let mut x = self.inner.right().saturating_sub(total_pills_w).max(self.inner.x);
        for (text, active, action) in options {
            let pill_text = format!(" {text} ");
            let w = (pill_text.width() as u16).min(self.inner.right().saturating_sub(x));
            if w < 2 {
                break;
            }
            let rect = Rect::new(x, y, w, 1);
            let hovered = self.is_hovered(rect);
            let style = if *active {
                crate::style::accent_style().bold().reversed()
            } else if hovered {
                crate::style::hover_style(crate::style::shortcut_hud_style()).bold()
            } else {
                Style::default().dim()
            };
            Line::from(Span::styled(pill_text, style)).render(rect, self.buf);
            self.targets.push(WidgetBodyTarget {
                area: rect,
                action: action.clone(),
            });
            x = x.saturating_add(w).saturating_add(1);
        }
    }

    /// Paint a visual draggable/clickable slider row (`Label   [-] ━━━●───── [+]  1.5×`).
    pub(crate) fn paint_slider_row(
        &mut self,
        y: u16,
        label: &str,
        value: f64,
        kind: SliderKind,
        dec_action: WidgetBodyAction,
        inc_action: WidgetBodyAction,
    ) {
        if y < self.inner.y || y >= self.inner.bottom() || self.inner.width < 18 {
            return;
        }
        let val_str = kind.format_value(value);
        let val_w = (val_str.width() as u16).max(4);
        let label_w = (label.width() as u16)
            .min(self.inner.width.saturating_sub(val_w + 13))
            .max(5);

        let label_line = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
            Line::from(Span::raw(label.to_owned())),
            usize::from(label_w),
        );
        label_line.render(Rect::new(self.inner.x, y, label_w, 1), self.buf);

        let mut x = self.inner.x + label_w + 1;
        // [-] stepper button
        let dec_rect = Rect::new(x, y, 3, 1);
        let dec_hover = self.is_hovered(dec_rect);
        Line::from(Span::styled(
            "[-]",
            if dec_hover {
                crate::style::accent_style().bold()
            } else {
                Style::default().dim()
            },
        ))
        .render(dec_rect, self.buf);
        self.targets.push(WidgetBodyTarget {
            area: dec_rect,
            action: dec_action,
        });
        x += 4;

        let inc_x = self.inner.right().saturating_sub(val_w + 4);
        let track_w = inc_x.saturating_sub(x + 1);
        if track_w >= 4 {
            let track_rect = Rect::new(x, y, track_w, 1);
            let hovered = self.is_hovered(track_rect);
            let ratio = kind.ratio(value);
            let thumb_col = ((ratio * (track_w.saturating_sub(1)) as f64).round() as u16)
                .min(track_w.saturating_sub(1));
            for i in 0..track_w {
                let cx = track_rect.x + i;
                if i == thumb_col {
                    self.buf[(cx, y)]
                        .set_symbol("●")
                        .set_style(if hovered {
                            crate::style::accent_style().bold()
                        } else {
                            crate::style::accent_style()
                        });
                } else if i < thumb_col {
                    self.buf[(cx, y)]
                        .set_symbol("━")
                        .set_style(crate::style::accent_style());
                } else {
                    self.buf[(cx, y)]
                        .set_symbol("─")
                        .set_style(Style::default().dim());
                }
            }
            self.sliders.push(SliderTarget {
                area: track_rect,
                kind,
                current: value,
            });
        }

        // [+] stepper button
        if inc_x + 3 <= self.inner.right() {
            let inc_rect = Rect::new(inc_x, y, 3, 1);
            let inc_hover = self.is_hovered(inc_rect);
            Line::from(Span::styled(
                "[+]",
                if inc_hover {
                    crate::style::accent_style().bold()
                } else {
                    Style::default().dim()
                },
            ))
            .render(inc_rect, self.buf);
            self.targets.push(WidgetBodyTarget {
                area: inc_rect,
                action: inc_action,
            });
        }

        // Numeric readout
        let val_x = self.inner.right().saturating_sub(val_w);
        Line::from(Span::styled(val_str, Style::default().bold()))
            .render(Rect::new(val_x, y, val_w, 1), self.buf);
    }

    /// Paint a block sparkline (`▁▂▃▄▅▆▇█`) of 0..=100 values and return hovered `(index, value)`.
    pub(crate) fn paint_sparkline(
        &mut self,
        area: Rect,
        samples: &[u8],
        tone: StatusTone,
    ) -> Option<(usize, u8)> {
        const BLOCKS: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
        let area = area.intersection(self.buf.area);
        if area.width == 0 || area.height == 0 || samples.is_empty() {
            return None;
        }
        let width = usize::from(area.width);
        let start = samples.len().saturating_sub(width);
        let visible = &samples[start..];
        let pad = width.saturating_sub(visible.len());

        let base_style = match tone {
            StatusTone::Success => crate::style::accent_style(),
            StatusTone::Attention => crate::style::status_style(StatusTone::Attention),
            StatusTone::Failure => crate::style::status_style(StatusTone::Failure),
        };

        let mut hovered_sample = None;
        for (i, &val) in visible.iter().enumerate() {
            let x = area.x + (pad + i) as u16;
            let idx = ((f64::from(val.min(100)) / 100.0) * 7.0).round() as usize;
            let glyph = BLOCKS[idx.min(7)];
            let is_col_hovered = self
                .hovered_point
                .is_some_and(|(hx, hy)| hx == x && hy >= area.y && hy < area.bottom());
            let style = if is_col_hovered {
                hovered_sample = Some((start + i, val));
                base_style.bold().reversed()
            } else {
                base_style
            };
            self.buf[(x, area.y)].set_symbol(glyph).set_style(style);
        }
        hovered_sample
    }

    /// Paint a proportional multi-segment stacked bar over a subtle track.
    /// Returns the index of the hovered segment (if pointer is inside `area`).
    pub(crate) fn paint_stacked_bar(
        &mut self,
        area: Rect,
        segments: &[(f64, Color)],
        highlighted: Option<usize>,
    ) -> Option<usize> {
        let area = area.intersection(self.buf.area);
        if area.width == 0 || area.height == 0 {
            return None;
        }
        let width = usize::from(area.width);
        let rich_color = matches!(
            effective_stdout_color_level(),
            StdoutColorLevel::TrueColor | StdoutColorLevel::Ansi256
        );
        let track_bg = default_bg().map(|bg| {
            let target = if is_light(bg) { (0, 0, 0) } else { (255, 255, 255) };
            best_color(blend(target, bg, 0.14))
        });

        // Allocate integer columns per segment so non-zero categories remain visible when possible.
        let mut col_owner: Vec<Option<usize>> = vec![None; width];
        let mut cursor = 0usize;
        for (idx, &(fraction, _)) in segments.iter().enumerate() {
            if fraction <= 0.0 || cursor >= width {
                continue;
            }
            let raw_cols = (fraction.clamp(0.0, 1.0) * width as f64).round() as usize;
            let cols = raw_cols.max(1).min(width.saturating_sub(cursor));
            for slot in &mut col_owner[cursor..cursor + cols] {
                *slot = Some(idx);
            }
            cursor += cols;
        }

        let hovered_seg = self.hovered_point.and_then(|(hx, hy)| {
            if hy == area.y && hx >= area.x && hx < area.right() {
                col_owner[usize::from(hx - area.x)]
            } else {
                None
            }
        });
        let focus = hovered_seg.or(highlighted);

        for (i, owner) in col_owner.into_iter().enumerate() {
            let x = area.x + i as u16;
            if let Some(seg_idx) = owner {
                let color = segments[seg_idx].1;
                let is_focused = focus == Some(seg_idx);
                let dimmed = focus.is_some() && !is_focused;
                if rich_color && track_bg.is_some() {
                    if is_focused {
                        self.buf[(x, area.y)]
                            .set_symbol("▀")
                            .set_style(Style::default().fg(Color::White).bg(color).bold());
                    } else if dimmed {
                        self.buf[(x, area.y)]
                            .set_symbol("▒")
                            .set_style(Style::default().fg(color).dim());
                    } else {
                        self.buf[(x, area.y)]
                            .set_symbol(" ")
                            .set_style(Style::default().bg(color));
                    }
                } else {
                    let sym = if is_focused {
                        "▓"
                    } else if dimmed {
                        "▒"
                    } else {
                        "█"
                    };
                    self.buf[(x, area.y)]
                        .set_symbol(sym)
                        .set_style(Style::default().fg(color));
                }
            } else if rich_color && let Some(bg) = track_bg {
                self.buf[(x, area.y)]
                    .set_symbol(" ")
                    .set_style(Style::default().bg(bg));
            } else {
                self.buf[(x, area.y)]
                    .set_symbol("░")
                    .set_style(Style::default().dim());
            }
        }

        hovered_seg
    }
}
