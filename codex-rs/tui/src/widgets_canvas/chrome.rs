//! Shared card chrome, borders, title bar buttons, resize grips, and hit-testing for widgets.

use ratatui::buffer::Buffer;
use ratatui::layout::Position;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Clear;
use ratatui::widgets::Widget;

use super::WidgetId;
use super::layout::RailSplitter;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChromeButton {
    Collapse,
    DockToggle,
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResizeEdge {
    Right,
    Bottom,
    BottomRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WidgetHit {
    CloseButton(WidgetId),
    CollapseButton(WidgetId),
    DockToggleButton(WidgetId),
    TitleBar(WidgetId),
    Resize(WidgetId, ResizeEdge),
    Body {
        id: WidgetId,
        local_col: u16,
        local_row: u16,
    },
    RailDivider,
    RailSplitter {
        upper: WidgetId,
        lower: WidgetId,
    },
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct CardChromeLayout {
    pub(crate) outer: Rect,
    pub(crate) inner: Rect,
    pub(crate) collapse_btn: Option<Rect>,
    pub(crate) dock_btn: Option<Rect>,
    pub(crate) close_btn: Option<Rect>,
    pub(crate) title_bar: Rect,
    pub(crate) is_floating: bool,
    pub(crate) collapsed: bool,
}

impl CardChromeLayout {
    pub(crate) fn compute(outer: Rect, is_floating: bool, collapsed: bool) -> Self {
        let inner = if outer.width >= 4 && outer.height >= 3 && !collapsed {
            Rect::new(
                outer.x + 2,
                outer.y + 1,
                outer.width.saturating_sub(4),
                outer.height.saturating_sub(2),
            )
        } else {
            Rect::default()
        };

        let title_bar = Rect::new(outer.x, outer.y, outer.width, outer.height.min(1));
        let (collapse_btn, dock_btn, close_btn) = if outer.width >= 16 && outer.height >= 1 {
            // Right-aligned single-cell buttons inside top border: " ▾ ↗ × ─╮"
            let close_x = outer.right().saturating_sub(3);
            let dock_x = outer.right().saturating_sub(5);
            let collapse_x = outer.right().saturating_sub(7);
            (
                Some(Rect::new(collapse_x, outer.y, 1, 1)),
                Some(Rect::new(dock_x, outer.y, 1, 1)),
                Some(Rect::new(close_x, outer.y, 1, 1)),
            )
        } else {
            (None, None, None)
        };

        Self {
            outer,
            inner,
            collapse_btn,
            dock_btn,
            close_btn,
            title_bar,
            is_floating,
            collapsed,
        }
    }

    pub(crate) fn hit_test(&self, id: WidgetId, point: Position) -> Option<WidgetHit> {
        if !self.outer.contains(point) {
            return None;
        }
        if self.close_btn.is_some_and(|r| r.contains(point)) {
            return Some(WidgetHit::CloseButton(id));
        }
        if self.dock_btn.is_some_and(|r| r.contains(point)) {
            return Some(WidgetHit::DockToggleButton(id));
        }
        if self.collapse_btn.is_some_and(|r| r.contains(point)) {
            return Some(WidgetHit::CollapseButton(id));
        }
        if self.title_bar.contains(point) {
            return Some(WidgetHit::TitleBar(id));
        }
        if self.is_floating {
            let on_right = point.x + 1 == self.outer.right();
            let on_bottom = point.y + 1 == self.outer.bottom();
            let near_corner = point.x + 2 >= self.outer.right() && point.y + 1 == self.outer.bottom();
            if (on_right && on_bottom) || (near_corner && !self.collapsed) {
                return Some(WidgetHit::Resize(id, ResizeEdge::BottomRight));
            }
            if on_right {
                return Some(WidgetHit::Resize(id, ResizeEdge::Right));
            }
            if on_bottom && !self.collapsed {
                return Some(WidgetHit::Resize(id, ResizeEdge::Bottom));
            }
        }
        if self.inner.contains(point) {
            return Some(WidgetHit::Body {
                id,
                local_col: point.x - self.inner.x,
                local_row: point.y - self.inner.y,
            });
        }
        // Clicking any other border cell inside the card still claims the press.
        Some(WidgetHit::Body {
            id,
            local_col: 0,
            local_row: 0,
        })
    }
}

pub(crate) struct CardChromeRender<'a> {
    pub(crate) layout: CardChromeLayout,
    pub(crate) icon: &'a str,
    pub(crate) icon_style: Style,
    pub(crate) title: &'a str,
    pub(crate) badge: Option<(&'a str, Style)>,
    pub(crate) active: bool,
    pub(crate) hovered_title: bool,
    pub(crate) hovered_button: Option<ChromeButton>,
    pub(crate) hovered_resize: Option<ResizeEdge>,
}

pub(crate) fn paint_card_chrome(spec: CardChromeRender<'_>, buf: &mut Buffer) {
    let outer = spec.layout.outer.intersection(buf.area);
    if outer.width < 4 || outer.height < 2 {
        return;
    }

    Clear.render(outer, buf);
    let surface = crate::style::shortcut_hud_style();
    buf.set_style(outer, surface);

    let border_style = if spec.active || spec.hovered_title || spec.hovered_resize.is_some() {
        crate::style::accent_style()
    } else {
        Style::default().dim()
    };

    let left = outer.x;
    let right = outer.right() - 1;
    let top = outer.y;
    let bottom = outer.bottom() - 1;

    // Corners
    buf[(left, top)].set_symbol("╭").set_style(border_style);
    buf[(right, top)].set_symbol("╮").set_style(border_style);
    buf[(left, bottom)].set_symbol("╰").set_style(border_style);
    let br_glyph = if spec.layout.is_floating && !spec.layout.collapsed {
        "◢"
    } else {
        "╯"
    };
    let br_style = if matches!(spec.hovered_resize, Some(ResizeEdge::BottomRight)) {
        crate::style::accent_style().bold()
    } else if spec.layout.is_floating && !spec.layout.collapsed {
        if spec.active {
            crate::style::accent_style()
        } else {
            Style::default().dim()
        }
    } else {
        border_style
    };
    buf[(right, bottom)].set_symbol(br_glyph).set_style(br_style);

    // Top and bottom horizontal rules
    let bottom_style = if matches!(spec.hovered_resize, Some(ResizeEdge::Bottom)) {
        crate::style::accent_style().bold()
    } else {
        border_style
    };
    for x in (left + 1)..right {
        buf[(x, top)].set_symbol("─").set_style(border_style);
        buf[(x, bottom)].set_symbol("─").set_style(bottom_style);
    }

    // Left and right vertical rules
    let right_style = if matches!(spec.hovered_resize, Some(ResizeEdge::Right)) {
        crate::style::accent_style().bold()
    } else {
        border_style
    };
    for y in (top + 1)..bottom {
        buf[(left, y)].set_symbol("│").set_style(border_style);
        buf[(right, y)].set_symbol("│").set_style(right_style);
    }

    // Title label: "╭─ ● Title  badge ─── ▾ ↗ × ─╮"
    let buttons_left = spec
        .layout
        .collapse_btn
        .map_or(right, |r| r.x.saturating_sub(1));
    let title_x = left.saturating_add(2);
    let max_title_w = buttons_left.saturating_sub(title_x + 1);
    if max_title_w >= 4 {
        let mut spans = vec![
            Span::raw(" "),
            Span::styled(spec.icon.to_owned(), spec.icon_style),
            Span::raw(" "),
            Span::styled(
                spec.title.to_owned(),
                if spec.active || spec.hovered_title {
                    Style::default().bold()
                } else {
                    Style::default().bold()
                },
            ),
        ];
        if let Some((badge, style)) = spec.badge {
            spans.push(Span::raw("  "));
            spans.push(Span::styled(badge.to_owned(), style));
        }
        spans.push(Span::raw(" "));
        let line = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
            Line::from(spans),
            usize::from(max_title_w),
        );
        let title_area = Rect::new(title_x, top, max_title_w, 1);
        line.render(title_area, buf);
    }

    // Chrome buttons
    let paint_btn = |rect: Option<Rect>, glyph: &str, button: ChromeButton, buf: &mut Buffer| {
        let Some(r) = rect else { return };
        if !buf.area.contains((r.x, r.y).into()) {
            return;
        }
        // Give 1 cell breathing space to left of button.
        if r.x > left + 1 {
            buf[(r.x - 1, r.y)].set_symbol(" ").set_style(surface);
        }
        let style = if spec.hovered_button == Some(button) {
            if button == ChromeButton::Close {
                crate::style::status_style(crate::style::StatusTone::Failure)
            } else {
                crate::style::accent_style().bold()
            }
        } else {
            Style::default().dim()
        };
        buf[(r.x, r.y)].set_symbol(glyph).set_style(style);
        if r.x + 1 < right {
            buf[(r.x + 1, r.y)].set_symbol(" ").set_style(surface);
        }
    };

    paint_btn(
        spec.layout.collapse_btn,
        if spec.layout.collapsed { "▸" } else { "▾" },
        ChromeButton::Collapse,
        buf,
    );
    paint_btn(
        spec.layout.dock_btn,
        if spec.layout.is_floating { "⊞" } else { "↗" },
        ChromeButton::DockToggle,
        buf,
    );
    paint_btn(spec.layout.close_btn, "×", ChromeButton::Close, buf);

    // Subtle collapsed summary line inside the 3-row card
    if spec.layout.collapsed && outer.height >= 3 && outer.width >= 6 {
        if let Some((badge, style)) = spec.badge {
            let line = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                Line::from(Span::styled(badge.to_owned(), style)),
                usize::from(outer.width.saturating_sub(4)),
            );
            line.render(Rect::new(left + 2, top + 1, outer.width.saturating_sub(4), 1), buf);
        }
    }
}

pub(crate) fn paint_rail_divider(x: u16, area: Rect, highlighted: bool, buf: &mut Buffer) {
    if x >= buf.area.right() {
        return;
    }
    let style = if highlighted {
        crate::style::accent_style()
    } else {
        Style::default().dim()
    };
    for y in area.y..area.bottom().min(buf.area.bottom()) {
        buf[(x, y)].set_symbol("│").set_style(style);
    }
}

pub(crate) fn paint_rail_splitter_highlight(splitter: RailSplitter, buf: &mut Buffer) {
    let area = splitter.area.intersection(buf.area);
    if area.is_empty() {
        return;
    }
    let style = crate::style::accent_style().bold();
    for x in area.x..area.right() {
        buf[(x, area.y)].set_symbol("━").set_style(style);
    }
}

pub(crate) fn paint_drop_preview(area: Rect, buf: &mut Buffer) {
    let rect = area.intersection(buf.area);
    if rect.width < 6 || rect.height < 3 {
        return;
    }
    Clear.render(rect, buf);
    buf.set_style(rect, crate::style::shortcut_hud_style());
    let style = crate::style::accent_style();
    let left = rect.x;
    let right = rect.right() - 1;
    let top = rect.y;
    let bottom = rect.bottom() - 1;

    buf[(left, top)].set_symbol("╭").set_style(style);
    buf[(right, top)].set_symbol("╮").set_style(style);
    buf[(left, bottom)].set_symbol("╰").set_style(style);
    buf[(right, bottom)].set_symbol("╯").set_style(style);
    for x in (left + 1)..right {
        buf[(x, top)].set_symbol("╌").set_style(style);
        buf[(x, bottom)].set_symbol("╌").set_style(style);
    }
    for y in (top + 1)..bottom {
        buf[(left, y)].set_symbol("┆").set_style(style);
        buf[(right, y)].set_symbol("┆").set_style(style);
    }
    let label = "Drop to dock";
    if rect.width as usize >= label.len() + 4 {
        let mid_y = top + rect.height / 2;
        let start_x = left + (rect.width.saturating_sub(label.len() as u16)) / 2;
        Line::from(Span::styled(label, style.bold()))
            .render(Rect::new(start_x, mid_y, label.len() as u16, 1), buf);
    }
}
