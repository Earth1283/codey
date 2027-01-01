//! Visual Settings workflow widget renderer.
//!
//! Leverages Codey's mouse reporting (hover, click, drag) with tactile controls:
//! clickable category tabs, visual toggle switches, segmented pill selectors,
//! a draggable scroll-speed slider, and a live syntax-highlighted theme swatch.

use codex_config::types::CopyOnSelect;
use codex_config::types::NotificationCondition;
use codex_config::types::RightClickPaste;
use codex_config::types::SessionPickerViewMode;
use codex_config::types::WidgetsMode;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Widget;

use crate::config_panel::ConfigPreference;
use crate::config_panel::ConfigToggle;

use super::WidgetRenderer;
use crate::widgets_canvas::renderers::WidgetBodyAction;
use crate::widgets_canvas::renderers::WidgetDataContext;
use crate::widgets_canvas::renderers::WidgetHeaderMeta;
use crate::widgets_canvas::ui::SliderKind;
use crate::widgets_canvas::ui::WidgetLocalState;
use crate::widgets_canvas::ui::WidgetPaintCtx;

const TAB_LABELS: [&str; 3] = ["Look", "Input", "Alerts"];
const THEME_PREVIEW_SNIPPET: &str = "fn greet(n: &str) -> String { format!(\"hi {n}\") }";

pub(super) struct SettingsWidget;

impl WidgetRenderer for SettingsWidget {
    fn header_meta(
        &self,
        local: &WidgetLocalState,
        _data: &WidgetDataContext,
    ) -> WidgetHeaderMeta {
        let tab = TAB_LABELS[local.active_tab % TAB_LABELS.len()];
        WidgetHeaderMeta {
            icon: "≡",
            icon_style: crate::style::accent_style(),
            title: "Settings",
            badge: Some((tab.to_owned(), Style::default().dim())),
        }
    }

    fn paint_body(&self, ctx: &mut WidgetPaintCtx<'_>, data: &WidgetDataContext) {
        let inner = ctx.inner;
        let bottom = inner.bottom();
        if inner.height < 3 {
            return;
        }

        let active_tab = ctx.local.active_tab % TAB_LABELS.len();
        let mut y = inner.y;

        // Category pill tabs
        ctx.paint_tabs(y, &TAB_LABELS, active_tab);
        y += 1;
        if inner.height >= 7 && y < bottom {
            y += 1; // subtle breathing row below tabs
        }

        // Reserve bottom row for footer chip(s)
        let footer_y = if bottom.saturating_sub(y) >= 2 {
            Some(bottom - 1)
        } else {
            None
        };
        let content_bottom = footer_y.unwrap_or(bottom);

        match active_tab {
            0 => paint_look_tab(ctx, data, y, content_bottom),
            1 => paint_input_tab(ctx, data, y, content_bottom),
            _ => paint_alerts_tab(ctx, data, y, content_bottom),
        }

        if let Some(fy) = footer_y {
            let mut x = inner.x;
            if active_tab == 0 {
                x = ctx.paint_chip(x, fy, "Theme...", None, WidgetBodyAction::OpenThemePicker);
            } else if active_tab == 2 {
                x = ctx.paint_chip(
                    x,
                    fy,
                    "Test notify",
                    None,
                    WidgetBodyAction::TestNotification,
                );
            }
            ctx.paint_chip_right(
                inner.right(),
                fy,
                if x > inner.x && inner.width < 36 {
                    "/settings"
                } else {
                    "Full /settings"
                },
                None,
                WidgetBodyAction::OpenFullSettings,
            );
        }
    }
}

fn paint_look_tab(
    ctx: &mut WidgetPaintCtx<'_>,
    data: &WidgetDataContext,
    mut y: u16,
    bottom: u16,
) {
    let settings = &data.settings;
    let inner = ctx.inner;

    // 1. Live theme cycler row: "Theme  [◀] Name [▶]"
    if y < bottom {
        let label = "Theme  ";
        Line::from(Span::styled(label, Style::default().dim()))
            .render(Rect::new(inner.x, y, label.len() as u16, 1), ctx.buf);
        let right = ctx.paint_chip_right(
            inner.right(),
            y,
            "▶",
            None,
            WidgetBodyAction::CycleTheme { delta: 1 },
        );
        let prev_x = inner.x + label.len() as u16;
        let name_start = ctx.paint_chip(
            prev_x,
            y,
            "◀",
            None,
            WidgetBodyAction::CycleTheme { delta: -1 },
        );
        let name_w = right.saturating_sub(name_start);
        if name_w >= 3 {
            let name_rect = Rect::new(name_start, y, name_w, 1);
            let hovered = ctx.is_hovered(name_rect);
            let line = crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                Line::from(Span::styled(
                    settings.theme_name.clone(),
                    if hovered {
                        crate::style::accent_style().bold()
                    } else {
                        Style::default().bold()
                    },
                )),
                usize::from(name_w),
            );
            line.render(name_rect, ctx.buf);
            ctx.targets.push(crate::widgets_canvas::renderers::WidgetBodyTarget {
                area: name_rect,
                action: WidgetBodyAction::OpenThemePicker,
            });
        }
        y += 1;
    }

    // 2. Live syntax-highlighted code swatch (shows current theme in real time!)
    if y < bottom && bottom.saturating_sub(y) >= 4 {
        let mut highlighted =
            crate::render::highlight::highlight_code_to_lines(THEME_PREVIEW_SNIPPET, "rs");
        let preview = highlighted
            .pop()
            .unwrap_or_else(|| Line::from(THEME_PREVIEW_SNIPPET));
        ctx.paint_line(y, preview);
        y += 1;
    }

    // 3. Visual toggle switches
    if y < bottom {
        ctx.paint_toggle_row(
            y,
            "Animations",
            settings.animations,
            WidgetBodyAction::SavePreference(ConfigPreference::Toggle {
                setting: ConfigToggle::Animations,
                enabled: !settings.animations,
            }),
        );
        y += 1;
    }
    if y < bottom {
        ctx.paint_toggle_row(
            y,
            "Collapse turns",
            settings.collapse_turn_details,
            WidgetBodyAction::SavePreference(ConfigPreference::Toggle {
                setting: ConfigToggle::CollapseTurnDetails,
                enabled: !settings.collapse_turn_details,
            }),
        );
        y += 1;
    }
    if y < bottom {
        ctx.paint_toggle_row(
            y,
            "Status colors",
            settings.status_line_colors,
            WidgetBodyAction::SavePreference(ConfigPreference::Toggle {
                setting: ConfigToggle::StatusLineColors,
                enabled: !settings.status_line_colors,
            }),
        );
        y += 1;
    }
    if y < bottom {
        ctx.paint_toggle_row(
            y,
            "Composer stars",
            settings.composer_stars,
            WidgetBodyAction::SavePreference(ConfigPreference::Toggle {
                setting: ConfigToggle::ComposerStars,
                enabled: !settings.composer_stars,
            }),
        );
        y += 1;
    }

    // 4. Widgets mode segmented pill
    if y < bottom {
        ctx.paint_segmented_row(
            y,
            "Widgets",
            &[
                (
                    "Auto",
                    settings.widgets_mode == WidgetsMode::Auto,
                    WidgetBodyAction::SetWidgetsMode(WidgetsMode::Auto),
                ),
                (
                    "On",
                    settings.widgets_mode == WidgetsMode::On,
                    WidgetBodyAction::SetWidgetsMode(WidgetsMode::On),
                ),
                (
                    "Off",
                    settings.widgets_mode == WidgetsMode::Off,
                    WidgetBodyAction::SetWidgetsMode(WidgetsMode::Off),
                ),
            ],
        );
    }
}

fn paint_input_tab(
    ctx: &mut WidgetPaintCtx<'_>,
    data: &WidgetDataContext,
    mut y: u16,
    bottom: u16,
) {
    let settings = &data.settings;

    // 1. Draggable + clickable Scroll Speed slider
    if y < bottom {
        let current = ctx
            .local
            .slider_preview
            .filter(|(kind, _)| *kind == SliderKind::MouseScrollSpeed)
            .map_or(settings.mouse_scroll_speed, |(_, val)| val);
        let (_, _, step) = SliderKind::MouseScrollSpeed.bounds();
        let dec_val = SliderKind::MouseScrollSpeed.snap(current - step);
        let inc_val = SliderKind::MouseScrollSpeed.snap(current + step);
        ctx.paint_slider_row(
            y,
            "Scroll",
            current,
            SliderKind::MouseScrollSpeed,
            WidgetBodyAction::SavePreference(ConfigPreference::MouseScrollSpeed(dec_val)),
            WidgetBodyAction::SavePreference(ConfigPreference::MouseScrollSpeed(inc_val)),
        );
        y += 1;
    }

    // 2. Copy-on-select segmented pill
    if y < bottom {
        ctx.paint_segmented_row(
            y,
            "Copy select",
            &[
                (
                    "Auto",
                    settings.copy_on_select == CopyOnSelect::Auto,
                    WidgetBodyAction::SavePreference(ConfigPreference::CopyOnSelect(
                        CopyOnSelect::Auto,
                    )),
                ),
                (
                    "Always",
                    settings.copy_on_select == CopyOnSelect::Always,
                    WidgetBodyAction::SavePreference(ConfigPreference::CopyOnSelect(
                        CopyOnSelect::Always,
                    )),
                ),
                (
                    "Never",
                    settings.copy_on_select == CopyOnSelect::Never,
                    WidgetBodyAction::SavePreference(ConfigPreference::CopyOnSelect(
                        CopyOnSelect::Never,
                    )),
                ),
            ],
        );
        y += 1;
    }

    // 3. Right-click paste segmented pill
    if y < bottom {
        ctx.paint_segmented_row(
            y,
            "Right-click",
            &[
                (
                    "Auto",
                    settings.right_click_paste == RightClickPaste::Auto,
                    WidgetBodyAction::SavePreference(ConfigPreference::RightClickPaste(
                        RightClickPaste::Auto,
                    )),
                ),
                (
                    "On",
                    settings.right_click_paste == RightClickPaste::On,
                    WidgetBodyAction::SavePreference(ConfigPreference::RightClickPaste(
                        RightClickPaste::On,
                    )),
                ),
                (
                    "Off",
                    settings.right_click_paste == RightClickPaste::Off,
                    WidgetBodyAction::SavePreference(ConfigPreference::RightClickPaste(
                        RightClickPaste::Off,
                    )),
                ),
            ],
        );
        y += 1;
    }

    // 4. Session list layout segmented pill
    if y < bottom {
        ctx.paint_segmented_row(
            y,
            "Sessions",
            &[
                (
                    "Comfy",
                    settings.session_picker_view == SessionPickerViewMode::Comfortable,
                    WidgetBodyAction::SavePreference(ConfigPreference::SessionPickerLayout(
                        SessionPickerViewMode::Comfortable,
                    )),
                ),
                (
                    "Dense",
                    settings.session_picker_view == SessionPickerViewMode::Dense,
                    WidgetBodyAction::SavePreference(ConfigPreference::SessionPickerLayout(
                        SessionPickerViewMode::Dense,
                    )),
                ),
            ],
        );
        y += 1;
    }

    // 5. Input toggle switches
    if y < bottom {
        ctx.paint_toggle_row(
            y,
            "Start in Vim",
            settings.start_in_vim_mode,
            WidgetBodyAction::SavePreference(ConfigPreference::Toggle {
                setting: ConfigToggle::StartInVimMode,
                enabled: !settings.start_in_vim_mode,
            }),
        );
        y += 1;
    }
    if y < bottom {
        ctx.paint_toggle_row(
            y,
            "Paste detect",
            settings.paste_detection,
            WidgetBodyAction::SavePreference(ConfigPreference::Toggle {
                setting: ConfigToggle::PasteDetection,
                enabled: !settings.paste_detection,
            }),
        );
    }
}

fn paint_alerts_tab(
    ctx: &mut WidgetPaintCtx<'_>,
    data: &WidgetDataContext,
    mut y: u16,
    bottom: u16,
) {
    let settings = &data.settings;

    if y < bottom {
        ctx.paint_toggle_row(
            y,
            "Notifications",
            settings.notifications,
            WidgetBodyAction::SavePreference(ConfigPreference::Toggle {
                setting: ConfigToggle::Notifications,
                enabled: !settings.notifications,
            }),
        );
        y += 1;
    }
    if y < bottom {
        ctx.paint_segmented_row(
            y,
            "Notify when",
            &[
                (
                    "Away",
                    settings.notification_condition == NotificationCondition::Unfocused,
                    WidgetBodyAction::SavePreference(ConfigPreference::NotificationCondition(
                        NotificationCondition::Unfocused,
                    )),
                ),
                (
                    "Always",
                    settings.notification_condition == NotificationCondition::Always,
                    WidgetBodyAction::SavePreference(ConfigPreference::NotificationCondition(
                        NotificationCondition::Always,
                    )),
                ),
            ],
        );
        y += 1;
    }
    if y < bottom {
        ctx.paint_toggle_row(
            y,
            "Auto recaps",
            settings.auto_recap,
            WidgetBodyAction::SavePreference(ConfigPreference::Toggle {
                setting: ConfigToggle::AutomaticRecaps,
                enabled: !settings.auto_recap,
            }),
        );
        y += 1;
    }
    if y < bottom {
        ctx.paint_toggle_row(
            y,
            "Startup tips",
            settings.show_tooltips,
            WidgetBodyAction::SavePreference(ConfigPreference::Toggle {
                setting: ConfigToggle::Tips,
                enabled: !settings.show_tooltips,
            }),
        );
    }
}
