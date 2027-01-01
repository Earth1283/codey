//! Context & Usage workflow widget renderer (delegates to `usage_pacing`).

use ratatui::style::Style;

use crate::style::StatusTone;

use super::WidgetRenderer;
use crate::widgets_canvas::renderers::WidgetBodyAction;
use crate::widgets_canvas::renderers::WidgetBodyTarget;
use crate::widgets_canvas::renderers::WidgetDataContext;
use crate::widgets_canvas::renderers::WidgetHeaderMeta;
use crate::widgets_canvas::ui::WidgetLocalState;
use crate::widgets_canvas::ui::WidgetPaintCtx;
use crate::widgets_canvas::usage_pacing::UsageWidgetInput;
use crate::widgets_canvas::usage_pacing::paint_usage_widget;

pub(super) struct UsageWidget;

impl WidgetRenderer for UsageWidget {
    fn header_meta(
        &self,
        _local: &WidgetLocalState,
        data: &WidgetDataContext,
    ) -> WidgetHeaderMeta {
        let badge = data
            .rate_limits
            .as_ref()
            .and_then(|s| s.primary.as_ref())
            .map(|p| {
                let pct = p.used_percent.clamp(0.0, 100.0);
                let style = if pct >= 90.0 {
                    crate::style::status_style(StatusTone::Failure)
                } else if pct >= 70.0 {
                    crate::style::status_style(StatusTone::Attention)
                } else {
                    Style::default().dim()
                };
                (format!("{pct:.0}%"), style)
            });
        WidgetHeaderMeta {
            icon: "◔",
            icon_style: crate::style::accent_style(),
            title: "Usage",
            badge,
        }
    }

    fn paint_body(&self, ctx: &mut WidgetPaintCtx<'_>, data: &WidgetDataContext) {
        let inner = ctx.inner;
        let hovered_refresh = ctx.hovered_point.is_some_and(|(x, y)| {
            y + 1 == inner.bottom() && x >= inner.right().saturating_sub(12)
        });
        let input = UsageWidgetInput {
            token_info: data.token_info.as_ref(),
            context_window: data.context_window,
            rate_limits: data.rate_limits.as_ref(),
            now_unix: data.now_unix,
        };
        if let Some(area) = paint_usage_widget(inner, ctx.buf, &input, hovered_refresh) {
            ctx.targets.push(WidgetBodyTarget {
                area,
                action: WidgetBodyAction::RefreshRateLimits,
            });
        }
    }
}
