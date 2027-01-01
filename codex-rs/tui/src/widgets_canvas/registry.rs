//! Declarative widget registry — the single source of truth for widget metadata,
//! CLI argument parsing, slash-command completions, usage help, defaults, and sizing.
//!
//! Adding a new widget only requires:
//! 1. Adding a variant to `WidgetId` and a `WidgetSpec` entry in `WIDGET_SPECS` below.
//! 2. Creating a renderer module under `widgets_canvas/widgets/` and wiring it in `widgets/mod.rs`.

use serde::Deserialize;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum WidgetId {
    Plan,
    Activity,
    UsageMeter,
    Subagents,
    Session,
    Settings,
    Mcp,
    HostResources,
    ContextBreakdown,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct WidgetSpec {
    pub(crate) id: WidgetId,
    pub(crate) slug: &'static str,
    pub(crate) aliases: &'static [&'static str],
    pub(crate) title: &'static str,
    pub(crate) picker_description: &'static str,
    pub(crate) default_visible: bool,
    pub(crate) min_size: (u16, u16),
    pub(crate) default_floating_size: (u16, u16),
    pub(crate) default_rail_weight: u16,
}

pub(crate) const WIDGET_SPECS: &[WidgetSpec] = &[
    WidgetSpec {
        id: WidgetId::Plan,
        slug: "plan",
        aliases: &["checklist", "tasks"],
        title: "Plan / Checklist",
        picker_description: "Live update_plan steps, progress bar, and active-step spinner",
        default_visible: true,
        min_size: (26, 6),
        default_floating_size: (46, 12),
        default_rail_weight: 30,
    },
    WidgetSpec {
        id: WidgetId::Activity,
        slug: "activity",
        aliases: &["commands", "cmd"],
        title: "Activity & Commands",
        picker_description: "Running and recent commands with exit codes and edited files",
        default_visible: true,
        min_size: (26, 6),
        default_floating_size: (48, 12),
        default_rail_weight: 26,
    },
    WidgetSpec {
        id: WidgetId::UsageMeter,
        slug: "usage",
        aliases: &["meter", "usage-meter"],
        title: "Context & Usage",
        picker_description: "Context gauge, 5h/weekly rate limits, and linear pace markers",
        default_visible: true,
        min_size: (28, 6),
        default_floating_size: (54, 18),
        default_rail_weight: 28,
    },
    WidgetSpec {
        id: WidgetId::Subagents,
        slug: "subagents",
        aliases: &["agents", "agent"],
        title: "Subagents / Tasks",
        picker_description: "Live subagent status list; click any row to focus",
        default_visible: true,
        min_size: (24, 5),
        default_floating_size: (40, 10),
        default_rail_weight: 16,
    },
    WidgetSpec {
        id: WidgetId::Session,
        slug: "session",
        aliases: &["controls", "quick", "env"],
        title: "Session & Controls",
        picker_description: "Model, effort, permissions, /goal, /web remote, and quick actions",
        default_visible: false,
        min_size: (28, 7),
        default_floating_size: (48, 12),
        default_rail_weight: 22,
    },
    WidgetSpec {
        id: WidgetId::Settings,
        slug: "settings",
        aliases: &["prefs", "config", "appearance"],
        title: "Visual Settings",
        picker_description: "Interactive toggles, scroll-speed slider, segmented pills, and theme swatch",
        default_visible: false,
        min_size: (30, 8),
        default_floating_size: (52, 16),
        default_rail_weight: 26,
    },
    WidgetSpec {
        id: WidgetId::Mcp,
        slug: "mcp",
        aliases: &["servers", "tools"],
        title: "MCP & Servers",
        picker_description: "MCP server health, inline diagnostics, and recent MCP tool calls",
        default_visible: false,
        min_size: (26, 6),
        default_floating_size: (48, 13),
        default_rail_weight: 22,
    },
    WidgetSpec {
        id: WidgetId::HostResources,
        slug: "system",
        aliases: &["resources", "host", "cpu", "ram", "sys"],
        title: "Host Resources",
        picker_description: "Live CPU, memory, load average, and hoverable sparklines",
        default_visible: false,
        min_size: (26, 6),
        default_floating_size: (48, 13),
        default_rail_weight: 20,
    },
    WidgetSpec {
        id: WidgetId::ContextBreakdown,
        slug: "context",
        aliases: &["ctx", "breakdown", "tokens"],
        title: "Context Breakdown",
        picker_description: "Color-coded context categories with hover legend and confirmed compact",
        default_visible: false,
        min_size: (28, 7),
        default_floating_size: (52, 15),
        default_rail_weight: 26,
    },
];

impl WidgetId {
    pub(crate) fn spec(self) -> &'static WidgetSpec {
        WIDGET_SPECS
            .iter()
            .find(|spec| spec.id == self)
            .expect("every WidgetId variant must have an entry in WIDGET_SPECS")
    }

    pub(crate) fn all() -> impl Iterator<Item = Self> {
        WIDGET_SPECS.iter().map(|spec| spec.id)
    }

    pub(crate) fn title(self) -> &'static str {
        self.spec().title
    }

    pub(crate) fn slug(self) -> &'static str {
        self.spec().slug
    }

    pub(crate) fn picker_description(self) -> &'static str {
        self.spec().picker_description
    }

    pub(crate) fn default_visible(self) -> bool {
        self.spec().default_visible
    }

    pub(crate) fn min_size(self) -> (u16, u16) {
        self.spec().min_size
    }

    pub(crate) fn default_floating_size(self) -> (u16, u16) {
        self.spec().default_floating_size
    }

    pub(crate) fn default_rail_weight(self) -> u16 {
        self.spec().default_rail_weight
    }

    pub(crate) fn parse_arg(raw: &str) -> Option<Self> {
        let needle = raw.trim().to_ascii_lowercase();
        WIDGET_SPECS.iter().find_map(|spec| {
            let matches = spec.slug == needle
                || spec.aliases.iter().any(|alias| *alias == needle);
            matches.then_some(spec.id)
        })
    }
}

/// Auto-generated tab-completion choices for `/widgets <arg>`.
pub(crate) fn widget_slash_choices() -> Vec<String> {
    let mut choices: Vec<String> = ["auto", "on", "off", "toggle", "dock", "reset"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    for spec in WIDGET_SPECS {
        choices.push(format!("add {}", spec.slug));
    }
    for spec in WIDGET_SPECS {
        choices.push(format!("hide {}", spec.slug));
    }
    choices
}

/// Auto-generated usage line for `/widgets` help output.
pub(crate) fn widget_usage_help() -> String {
    let slugs = WIDGET_SPECS
        .iter()
        .map(|spec| spec.slug)
        .collect::<Vec<_>>()
        .join("|");
    format!(
        "Usage: /widgets [on | off | auto | toggle | dock | reset | add <{slugs}> | hide <name>]"
    )
}
