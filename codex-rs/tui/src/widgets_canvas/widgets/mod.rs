//! Per-widget renderer modules and central `WidgetRenderer` trait dispatch.

mod activity;
mod context_breakdown;
mod host_resources;
mod mcp;
mod plan;
mod session;
mod settings;
mod subagents;
mod usage;

use super::WidgetId;
use super::renderers::WidgetDataContext;
use super::renderers::WidgetHeaderMeta;
use super::ui::WidgetLocalState;
use super::ui::WidgetPaintCtx;

pub(crate) trait WidgetRenderer: Sync {
    fn header_meta(
        &self,
        local: &WidgetLocalState,
        data: &WidgetDataContext,
    ) -> WidgetHeaderMeta;

    fn paint_body(&self, ctx: &mut WidgetPaintCtx<'_>, data: &WidgetDataContext);
}

static PLAN: plan::PlanWidget = plan::PlanWidget;
static ACTIVITY: activity::ActivityWidget = activity::ActivityWidget;
static USAGE: usage::UsageWidget = usage::UsageWidget;
static SUBAGENTS: subagents::SubagentsWidget = subagents::SubagentsWidget;
static SESSION: session::SessionWidget = session::SessionWidget;
static SETTINGS: settings::SettingsWidget = settings::SettingsWidget;
static MCP: mcp::McpWidget = mcp::McpWidget;
static HOST_RESOURCES: host_resources::HostResourcesWidget = host_resources::HostResourcesWidget;
static CONTEXT_BREAKDOWN: context_breakdown::ContextBreakdownWidget =
    context_breakdown::ContextBreakdownWidget;

pub(crate) fn renderer_for(id: WidgetId) -> &'static dyn WidgetRenderer {
    match id {
        WidgetId::Plan => &PLAN,
        WidgetId::Activity => &ACTIVITY,
        WidgetId::UsageMeter => &USAGE,
        WidgetId::Subagents => &SUBAGENTS,
        WidgetId::Session => &SESSION,
        WidgetId::Settings => &SETTINGS,
        WidgetId::Mcp => &MCP,
        WidgetId::HostResources => &HOST_RESOURCES,
        WidgetId::ContextBreakdown => &CONTEXT_BREAKDOWN,
    }
}
