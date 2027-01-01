//! Atomic JSON persistence for workflow widget layouts under `$CODEX_HOME/tui-widgets-layout.json`.

use std::fs;
use std::path::Path;
use std::path::PathBuf;

use serde::Deserialize;
use serde::Serialize;

use super::DEFAULT_RAIL_WIDTH;
use super::WidgetId;
use super::WidgetInstance;
use super::WidgetPlacement;

pub(crate) const LAYOUT_FILE_NAME: &str = "tui-widgets-layout.json";
const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct PersistedWidgetLayout {
    pub(crate) version: u32,
    pub(crate) rail_width: u16,
    #[serde(default)]
    pub(crate) dismissed_auto: bool,
    pub(crate) widgets: Vec<PersistedWidget>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct PersistedWidget {
    pub(crate) id: WidgetId,
    pub(crate) visible: bool,
    #[serde(default)]
    pub(crate) collapsed: bool,
    pub(crate) placement: WidgetPlacement,
    #[serde(default)]
    pub(crate) z_index: u32,
}

impl PersistedWidgetLayout {
    pub(crate) fn from_state(
        rail_width: u16,
        dismissed_auto: bool,
        widgets: &[WidgetInstance],
    ) -> Self {
        Self {
            version: SCHEMA_VERSION,
            rail_width,
            dismissed_auto,
            widgets: widgets
                .iter()
                .map(|widget| PersistedWidget {
                    id: widget.id,
                    visible: widget.visible,
                    collapsed: widget.collapsed,
                    placement: widget.placement,
                    z_index: widget.z_index,
                })
                .collect(),
        }
    }
}

pub(crate) fn layout_path(codex_home: &Path) -> PathBuf {
    codex_home.join(LAYOUT_FILE_NAME)
}

pub(crate) fn load_layout(path: &Path) -> Option<PersistedWidgetLayout> {
    let raw = fs::read_to_string(path).ok()?;
    let parsed: PersistedWidgetLayout = serde_json::from_str(&raw).ok()?;
    if parsed.version != SCHEMA_VERSION {
        return None;
    }
    Some(PersistedWidgetLayout {
        rail_width: parsed.rail_width.clamp(28, 84),
        ..parsed
    })
}

pub(crate) fn save_layout(path: &Path, layout: &PersistedWidgetLayout) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(layout)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    fs::write(&tmp, json)?;
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

pub(crate) fn default_rail_width() -> u16 {
    DEFAULT_RAIL_WIDTH
}
