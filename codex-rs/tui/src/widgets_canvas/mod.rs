//! Interactive workflow widget canvas for large fullscreen terminals.
//!
//! Provides a hybrid spatial model:
//! - Auto-tiling right-hand docked widget rail on large terminals (`>= 150x36` in `Auto` mode)
//! - Free-form drag-to-float, corner/edge resize, z-order bring-to-front, magnetic snapping,
//!   and snap-back rail drop-zone preview
//! - Declarative widget registry (`registry.rs`) and reusable mouse-native controls (`ui.rs`)
//! - Atomic JSON layout persistence under `$CODEX_HOME/tui-widgets-layout.json`

pub(crate) mod chrome;
pub(crate) mod layout;
pub(crate) mod persistence;
pub(crate) mod registry;
pub(crate) mod renderers;
pub(crate) mod ui;
pub(crate) mod usage_pacing;
pub(crate) mod widgets;

#[cfg(test)]
mod tests;

use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;

use codex_config::types::WidgetsMode;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::MouseButton;
use crossterm::event::MouseEvent;
use crossterm::event::MouseEventKind;
use ratatui::layout::Position;
use ratatui::layout::Rect;
use serde::Deserialize;
use serde::Serialize;

use crate::config_panel::ConfigPreference;
use crate::custom_terminal::Frame;
use crate::tui::PointerShape;

pub(crate) use self::registry::WidgetId;
pub(crate) use self::registry::widget_slash_choices;
pub(crate) use self::registry::widget_usage_help;

use self::chrome::CardChromeLayout;
use self::chrome::CardChromeRender;
use self::chrome::ChromeButton;
use self::chrome::ResizeEdge;
use self::chrome::WidgetHit;
use self::chrome::paint_card_chrome;
use self::chrome::paint_drop_preview;
use self::chrome::paint_rail_divider;
use self::chrome::paint_rail_splitter_highlight;
use self::layout::DockedSlot;
use self::layout::RailAllocation;
use self::layout::RailDropPreview;
use self::layout::RailSplitter;
use self::layout::clamp_floating_rect;
use self::layout::clamp_rail_width;
use self::layout::compute_rail_allocation;
use self::layout::layout_docked_widgets;
use self::layout::rail_drop_preview;
use self::layout::snap_floating_rect;
use self::persistence::PersistedWidgetLayout;
use self::renderers::WidgetBodyAction;
use self::renderers::WidgetBodyTarget;
use self::renderers::WidgetDataContext;
use self::renderers::header_meta;
use self::renderers::paint_widget_body;
use self::ui::SliderKind;
use self::ui::SliderTarget;
use self::ui::WidgetLocalState;

pub(crate) const AUTO_MIN_WIDTH: u16 = 150;
pub(crate) const AUTO_MIN_HEIGHT: u16 = 36;
pub(crate) const EXPLICIT_MIN_WIDTH: u16 = 100;
pub(crate) const EXPLICIT_MIN_HEIGHT: u16 = 24;

pub(crate) const DEFAULT_RAIL_WIDTH: u16 = 44;
pub(crate) const MIN_RAIL_WIDTH: u16 = 30;
pub(crate) const MAX_RAIL_WIDTH: u16 = 76;
pub(crate) const RAIL_GAP: u16 = 1;
pub(crate) const MIN_CHAT_WIDTH_FOR_RAIL: u16 = 64;

const DETACH_DRAG_THRESHOLD: u16 = 3;
const DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(380);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(crate) enum WidgetPlacement {
    Docked { order: usize, weight: u16 },
    Floating { x: u16, y: u16, width: u16, height: u16 },
}

#[derive(Debug, Clone)]
pub(crate) struct WidgetInstance {
    pub(crate) id: WidgetId,
    pub(crate) visible: bool,
    pub(crate) collapsed: bool,
    pub(crate) placement: WidgetPlacement,
    pub(crate) z_index: u32,
    pub(crate) scroll_offset: usize,
    pub(crate) local: WidgetLocalState,
}

impl WidgetInstance {
    fn default_for(id: WidgetId, order: usize) -> Self {
        Self {
            id,
            visible: id.default_visible(),
            collapsed: false,
            placement: WidgetPlacement::Docked {
                order,
                weight: id.default_rail_weight(),
            },
            z_index: order as u32 + 1,
            scroll_offset: 0,
            local: WidgetLocalState::default(),
        }
    }

    pub(crate) fn is_docked(&self) -> bool {
        matches!(self.placement, WidgetPlacement::Docked { .. })
    }

    pub(crate) fn is_floating(&self) -> bool {
        matches!(self.placement, WidgetPlacement::Floating { .. })
    }
}

#[derive(Debug, Clone)]
pub(crate) enum WidgetDrag {
    Move {
        id: WidgetId,
        start_pos: Position,
        grab_offset_x: u16,
        grab_offset_y: u16,
        origin_was_docked: bool,
        detached: bool,
        drop_preview: Option<RailDropPreview>,
    },
    Resize {
        id: WidgetId,
        edge: ResizeEdge,
        start_pos: Position,
        initial_rect: Rect,
    },
    RailDivider {
        start_x: u16,
        initial_width: u16,
        available_width: u16,
    },
    RailSplitter {
        upper: WidgetId,
        lower: WidgetId,
        start_y: u16,
        upper_initial_h: u16,
        lower_initial_h: u16,
        combined_weight: u16,
    },
    Slider {
        id: WidgetId,
        track: Rect,
        kind: SliderKind,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum WidgetEventOutcome {
    Ignored,
    Consumed { needs_redraw: bool },
    Action(WidgetBodyAction),
}

#[derive(Debug, Clone, Default)]
struct PaintedFrameCache {
    rail_allocation: Option<RailAllocation>,
    docked_slots: Vec<DockedSlot>,
    splitters: Vec<RailSplitter>,
    cards: Vec<(WidgetId, CardChromeLayout)>,
    body_targets: Vec<(WidgetId, WidgetBodyTarget)>,
    body_sliders: Vec<(WidgetId, SliderTarget)>,
}

pub(crate) struct WidgetCanvasState {
    mode: WidgetsMode,
    dismissed_auto: bool,
    rail_width: u16,
    widgets: Vec<WidgetInstance>,
    next_z: u32,
    drag: Option<WidgetDrag>,
    hovered_hit: Option<WidgetHit>,
    hovered_point: Option<Position>,
    last_title_click: Option<(WidgetId, Instant)>,
    layout_path: Option<PathBuf>,
    painted: PaintedFrameCache,
}

impl WidgetCanvasState {
    pub(crate) fn new(mode: WidgetsMode, codex_home: Option<&Path>) -> Self {
        let layout_path = codex_home.map(persistence::layout_path);
        let mut state = Self {
            mode,
            dismissed_auto: false,
            rail_width: persistence::default_rail_width(),
            widgets: Self::default_widgets(),
            next_z: 20,
            drag: None,
            hovered_hit: None,
            hovered_point: None,
            last_title_click: None,
            layout_path,
            painted: PaintedFrameCache::default(),
        };
        if let Some(path) = state.layout_path.clone()
            && let Some(persisted) = persistence::load_layout(&path)
        {
            state.apply_persisted(persisted);
        }
        state
    }

    fn default_widgets() -> Vec<WidgetInstance> {
        WidgetId::all()
            .enumerate()
            .map(|(order, id)| WidgetInstance::default_for(id, order))
            .collect()
    }

    fn apply_persisted(&mut self, persisted: PersistedWidgetLayout) {
        self.rail_width = persisted.rail_width.clamp(MIN_RAIL_WIDTH, MAX_RAIL_WIDTH);
        self.dismissed_auto = persisted.dismissed_auto;
        let mut max_z = self.next_z;
        for saved in persisted.widgets {
            if let Some(widget) = self.widgets.iter_mut().find(|w| w.id == saved.id) {
                widget.visible = saved.visible;
                widget.collapsed = saved.collapsed;
                widget.placement = saved.placement;
                widget.z_index = saved.z_index;
                max_z = max_z.max(saved.z_index.saturating_add(1));
            }
        }
        self.next_z = max_z;
    }

    pub(crate) fn save(&self) {
        let Some(path) = &self.layout_path else {
            return;
        };
        let snapshot = PersistedWidgetLayout::from_state(
            self.rail_width,
            self.dismissed_auto,
            &self.widgets,
        );
        if let Err(err) = persistence::save_layout(path, &snapshot) {
            tracing::debug!(error = %err, path = %path.display(), "failed to persist widget layout");
        }
    }

    pub(crate) fn mode(&self) -> WidgetsMode {
        self.mode
    }

    pub(crate) fn set_mode(&mut self, mode: WidgetsMode) {
        self.mode = mode;
        self.disarm_all_compact_confirms();
        if mode != WidgetsMode::Off {
            self.dismissed_auto = false;
            if self.widgets.iter().all(|w| !w.visible) {
                for widget in &mut self.widgets {
                    widget.visible = widget.id.default_visible();
                }
            }
        }
        self.drag = None;
        self.save();
    }

    pub(crate) fn widgets(&self) -> &[WidgetInstance] {
        &self.widgets
    }

    pub(crate) fn is_widget_visible(&self, id: WidgetId) -> bool {
        self.widgets
            .iter()
            .find(|w| w.id == id)
            .is_some_and(|w| w.visible && !w.collapsed)
    }

    pub(crate) fn is_widget_paused(&self, id: WidgetId) -> bool {
        self.widgets
            .iter()
            .find(|w| w.id == id)
            .is_some_and(|w| w.local.paused)
    }

    pub(crate) fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(crate) fn cancel_drag(&mut self) {
        if let Some(WidgetDrag::Slider { id, .. }) = self.drag.take()
            && let Some(widget) = self.widgets.iter_mut().find(|w| w.id == id)
        {
            widget.local.slider_preview = None;
        }
    }

    fn disarm_all_compact_confirms(&mut self) -> bool {
        let mut changed = false;
        for widget in &mut self.widgets {
            if widget.local.compact_confirm_armed {
                widget.local.compact_confirm_armed = false;
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn is_active_for(&self, viewport: Rect) -> bool {
        if self.widgets.iter().all(|w| !w.visible) {
            return false;
        }
        match self.mode {
            WidgetsMode::Off => false,
            WidgetsMode::Auto => {
                !self.dismissed_auto
                    && viewport.width >= AUTO_MIN_WIDTH
                    && viewport.height >= AUTO_MIN_HEIGHT
            }
            WidgetsMode::On => {
                viewport.width >= EXPLICIT_MIN_WIDTH && viewport.height >= EXPLICIT_MIN_HEIGHT
            }
        }
    }

    pub(crate) fn has_visible_docked_widgets(&self) -> bool {
        self.widgets
            .iter()
            .any(|w| w.visible && w.is_docked())
    }

    /// Compute optional right-hand rail allocation out of `available` before painting the conversation.
    /// When `sidebar_open` is true, require enough width for both chat (`64`) and sidebar (`36 + 1`)
    /// so the docked rail yields cleanly on moderately wide screens and coexists on ultrawide ones.
    pub(crate) fn allocate_rail(
        &self,
        viewport: Rect,
        available: Rect,
        sidebar_open: bool,
    ) -> Option<RailAllocation> {
        if !self.is_active_for(viewport) || !self.has_visible_docked_widgets() {
            return None;
        }
        let min_content = if sidebar_open {
            MIN_CHAT_WIDTH_FOR_RAIL + 37
        } else {
            MIN_CHAT_WIDTH_FOR_RAIL
        };
        compute_rail_allocation(available, self.rail_width, min_content)
    }

    pub(crate) fn set_widget_visible(&mut self, id: WidgetId, visible: bool) {
        if let Some(widget) = self.widgets.iter_mut().find(|w| w.id == id) {
            widget.visible = visible;
            if !visible {
                widget.local.compact_confirm_armed = false;
                widget.local.slider_preview = None;
            } else {
                self.dismissed_auto = false;
                if self.mode == WidgetsMode::Off {
                    self.mode = WidgetsMode::On;
                }
                self.bring_to_front(id);
            }
        }
        if self.widgets.iter().all(|w| !w.visible) && self.mode == WidgetsMode::Auto {
            self.dismissed_auto = true;
        }
        self.save();
    }

    pub(crate) fn toggle_widget_visible(&mut self, id: WidgetId) -> bool {
        let next = self
            .widgets
            .iter()
            .find(|w| w.id == id)
            .map_or(true, |w| !w.visible);
        self.set_widget_visible(id, next);
        next
    }

    pub(crate) fn dock_all(&mut self) {
        self.drag = None;
        for (order, id) in WidgetId::all().enumerate() {
            if let Some(widget) = self.widgets.iter_mut().find(|w| w.id == id) {
                widget.collapsed = false;
                widget.placement = WidgetPlacement::Docked {
                    order,
                    weight: id.default_rail_weight(),
                };
            }
        }
        self.save();
    }

    pub(crate) fn reset_layout(&mut self) {
        self.drag = None;
        self.dismissed_auto = false;
        self.rail_width = DEFAULT_RAIL_WIDTH;
        self.widgets = Self::default_widgets();
        self.next_z = 20;
        self.save();
    }

    fn bring_to_front(&mut self, id: WidgetId) {
        self.next_z = self.next_z.saturating_add(1);
        let z = self.next_z;
        if let Some(widget) = self.widgets.iter_mut().find(|w| w.id == id) {
            widget.z_index = z;
        }
    }

    fn dock_widget(&mut self, id: WidgetId, insert_order: Option<usize>) {
        let mut ordered_ids: Vec<WidgetId> = self
            .widgets
            .iter()
            .filter(|w| w.id != id && w.is_docked())
            .map(|w| w.id)
            .collect();
        ordered_ids.sort_by_key(|wid| {
            self.widgets
                .iter()
                .find(|w| w.id == *wid)
                .map_or(usize::MAX, |w| match w.placement {
                    WidgetPlacement::Docked { order, .. } => order,
                    WidgetPlacement::Floating { .. } => usize::MAX,
                })
        });
        let idx = insert_order
            .unwrap_or(ordered_ids.len())
            .min(ordered_ids.len());
        ordered_ids.insert(idx, id);

        for (order, wid) in ordered_ids.into_iter().enumerate() {
            if let Some(widget) = self.widgets.iter_mut().find(|w| w.id == wid) {
                let weight = match widget.placement {
                    WidgetPlacement::Docked { weight, .. } => weight,
                    WidgetPlacement::Floating { .. } => wid.default_rail_weight(),
                };
                widget.placement = WidgetPlacement::Docked { order, weight };
            }
        }
    }

    fn undock_widget(&mut self, id: WidgetId, viewport: Rect, anchor: Option<Rect>) {
        let (default_w, default_h) = id.default_floating_size();
        let rect = anchor.map_or_else(
            || {
                let x = viewport
                    .right()
                    .saturating_sub(default_w.saturating_add(4))
                    .max(viewport.x);
                let y = viewport.y.saturating_add(2);
                Rect::new(x, y, default_w, default_h)
            },
            |src| {
                let w = src.width.max(default_w.min(viewport.width));
                let h = src.height.max(default_h.min(viewport.height));
                Rect::new(src.x.saturating_sub(4), src.y.saturating_add(1), w, h)
            },
        );
        let (min_w, min_h) = id.min_size();
        let collapsed = self
            .widgets
            .iter()
            .find(|w| w.id == id)
            .is_some_and(|w| w.collapsed);
        let clamped = clamp_floating_rect(rect, viewport, min_w, min_h, collapsed);
        if let Some(widget) = self.widgets.iter_mut().find(|w| w.id == id) {
            widget.placement = WidgetPlacement::Floating {
                x: clamped.x,
                y: clamped.y,
                width: clamped.width,
                height: clamped.height,
            };
        }
        self.bring_to_front(id);
    }

    pub(crate) fn clear_painted(&mut self) {
        self.painted = PaintedFrameCache::default();
    }

    /// Paint docked rail widgets, floating widgets (sorted by z-order), and drag snap preview.
    pub(crate) fn paint(
        &mut self,
        frame: &mut Frame<'_>,
        viewport: Rect,
        rail_allocation: Option<RailAllocation>,
        data: &WidgetDataContext,
    ) {
        self.paint_to_buffer(frame.buffer, viewport, rail_allocation, data);
        for (_, card) in &self.painted.cards {
            frame
                .image_placements
                .retain(|image| !card.outer.intersects(image.area));
        }
    }

    pub(crate) fn paint_to_buffer(
        &mut self,
        buf: &mut ratatui::buffer::Buffer,
        viewport: Rect,
        rail_allocation: Option<RailAllocation>,
        data: &WidgetDataContext,
    ) {
        self.painted = PaintedFrameCache {
            rail_allocation,
            ..Default::default()
        };

        if !self.is_active_for(viewport) {
            return;
        }

        let hovered_point = self.hovered_point.map(|p| (p.x, p.y));

        // 1. Paint docked rail if allocated
        if let Some(alloc) = rail_allocation {
            let highlight_divider = matches!(self.drag, Some(WidgetDrag::RailDivider { .. }))
                || self.hovered_hit == Some(WidgetHit::RailDivider);
            paint_rail_divider(alloc.divider_x, alloc.rail, highlight_divider, buf);

            let (slots, splitters) = layout_docked_widgets(alloc.rail, &self.widgets);
            for slot in &slots {
                let Some(widget) = self.widgets.iter().find(|w| w.id == slot.id).cloned() else {
                    continue;
                };
                self.paint_single_card(buf, &widget, slot.rect, false, hovered_point, data);
            }
            for splitter in &splitters {
                let active_splitter = matches!(
                    self.drag,
                    Some(WidgetDrag::RailSplitter { upper, lower, .. })
                        if upper == splitter.upper && lower == splitter.lower
                ) || self.hovered_hit
                    == Some(WidgetHit::RailSplitter {
                        upper: splitter.upper,
                        lower: splitter.lower,
                    });
                if active_splitter {
                    paint_rail_splitter_highlight(*splitter, buf);
                }
            }
            self.painted.docked_slots = slots;
            self.painted.splitters = splitters;
        }

        // 2. Paint floating widgets in ascending z-order
        let mut floating_ids: Vec<(WidgetId, u32)> = self
            .widgets
            .iter()
            .filter(|w| w.visible && w.is_floating())
            .map(|w| (w.id, w.z_index))
            .collect();
        floating_ids.sort_by_key(|(_, z)| *z);

        for (id, _) in floating_ids {
            let Some(widget) = self.widgets.iter().find(|w| w.id == id).cloned() else {
                continue;
            };
            let WidgetPlacement::Floating {
                x,
                y,
                width,
                height,
            } = widget.placement
            else {
                continue;
            };
            let (min_w, min_h) = id.min_size();
            let rect = clamp_floating_rect(
                Rect::new(x, y, width, height),
                viewport,
                min_w,
                min_h,
                widget.collapsed,
            );
            self.paint_single_card(buf, &widget, rect, true, hovered_point, data);
        }

        // 3. Paint snap-to-rail drop preview if currently dragging over the rail zone
        if let Some(WidgetDrag::Move {
            detached: true,
            drop_preview: Some(preview),
            ..
        }) = &self.drag
        {
            paint_drop_preview(preview.rect, buf);
        }
    }

    fn paint_single_card(
        &mut self,
        buf: &mut ratatui::buffer::Buffer,
        widget: &WidgetInstance,
        outer: Rect,
        is_floating: bool,
        hovered_point: Option<(u16, u16)>,
        data: &WidgetDataContext,
    ) {
        if outer.width < 6 || outer.height < 2 {
            return;
        }

        let layout = CardChromeLayout::compute(outer, is_floating, widget.collapsed);
        let meta = header_meta(widget.id, &widget.local, data);
        let active = matches!(
            self.drag,
            Some(WidgetDrag::Move { id, .. })
                | Some(WidgetDrag::Resize { id, .. })
                | Some(WidgetDrag::Slider { id, .. })
                if id == widget.id
        );
        let hovered_title = self.hovered_hit == Some(WidgetHit::TitleBar(widget.id));
        let hovered_button = match self.hovered_hit {
            Some(WidgetHit::CollapseButton(id)) if id == widget.id => Some(ChromeButton::Collapse),
            Some(WidgetHit::DockToggleButton(id)) if id == widget.id => {
                Some(ChromeButton::DockToggle)
            }
            Some(WidgetHit::CloseButton(id)) if id == widget.id => Some(ChromeButton::Close),
            _ => None,
        };
        let hovered_resize = match self.drag {
            Some(WidgetDrag::Resize { id, edge, .. }) if id == widget.id => Some(edge),
            _ => match self.hovered_hit {
                Some(WidgetHit::Resize(id, edge)) if id == widget.id => Some(edge),
                _ => None,
            },
        };

        paint_card_chrome(
            CardChromeRender {
                layout,
                icon: meta.icon,
                icon_style: meta.icon_style,
                title: meta.title,
                badge: meta
                    .badge
                    .as_ref()
                    .map(|(text, style)| (text.as_str(), *style)),
                active,
                hovered_title,
                hovered_button,
                hovered_resize,
            },
            buf,
        );

        if !widget.collapsed && !layout.inner.is_empty() {
            let painted_body = paint_widget_body(
                widget.id,
                layout.inner,
                buf,
                widget.scroll_offset,
                hovered_point,
                &widget.local,
                data,
            );
            for target in painted_body.targets {
                self.painted.body_targets.push((widget.id, target));
            }
            for slider in painted_body.sliders {
                self.painted.body_sliders.push((widget.id, slider));
            }
        }

        self.painted.cards.push((widget.id, layout));
    }

    pub(crate) fn hit_test(&self, point: Position) -> Option<WidgetHit> {
        for (id, card) in self.painted.cards.iter().rev() {
            if card.is_floating
                && let Some(hit) = card.hit_test(*id, point)
            {
                return Some(hit);
            }
        }
        if let Some(alloc) = self.painted.rail_allocation
            && point.x == alloc.divider_x
            && point.y >= alloc.rail.y
            && point.y < alloc.rail.bottom()
        {
            return Some(WidgetHit::RailDivider);
        }
        for splitter in &self.painted.splitters {
            if splitter.area.contains(point) {
                return Some(WidgetHit::RailSplitter {
                    upper: splitter.upper,
                    lower: splitter.lower,
                });
            }
        }
        for (id, card) in self.painted.cards.iter().rev() {
            if !card.is_floating
                && let Some(hit) = card.hit_test(*id, point)
            {
                return Some(hit);
            }
        }
        None
    }

    pub(crate) fn contains_point(&self, point: Position) -> bool {
        self.hit_test(point).is_some()
    }

    fn body_target_at(&self, point: Position) -> Option<&WidgetBodyTarget> {
        let hit_id = match self.hit_test(point)? {
            WidgetHit::Body { id, .. } => id,
            _ => return None,
        };
        self.painted
            .body_targets
            .iter()
            .rev()
            .find(|(id, target)| *id == hit_id && target.area.contains(point))
            .map(|(_, target)| target)
    }

    fn body_slider_at(&self, point: Position) -> Option<(WidgetId, SliderTarget)> {
        let hit_id = match self.hit_test(point)? {
            WidgetHit::Body { id, .. } => id,
            _ => return None,
        };
        self.painted
            .body_sliders
            .iter()
            .rev()
            .find(|(id, slider)| *id == hit_id && slider.area.contains(point))
            .copied()
    }

    /// Observe pointer movement for hover highlights; returns true if hover visual state changed.
    pub(crate) fn observe_pointer(&mut self, point: Option<Position>) -> bool {
        let changed = self.hover_differs(self.hovered_point, point);
        self.hovered_point = point;
        self.hovered_hit = point.and_then(|p| self.hit_test(p));
        changed
    }

    pub(crate) fn hover_differs(&self, prev: Option<Position>, curr: Option<Position>) -> bool {
        let prev_hit = prev.and_then(|p| self.hit_test(p));
        let next_hit = curr.and_then(|p| self.hit_test(p));
        if prev_hit != next_hit {
            return true;
        }
        let prev_body = prev.and_then(|p| self.body_target_at(p)).map(|t| t.area);
        let next_body = curr.and_then(|p| self.body_target_at(p)).map(|t| t.area);
        prev_body != next_body
    }

    /// Compute the OSC 22 pointer shape for the current drag or hover position.
    pub(crate) fn pointer_shape(&self, point: Option<Position>) -> Option<PointerShape> {
        if let Some(drag) = &self.drag {
            return Some(match drag {
                WidgetDrag::Move { .. } | WidgetDrag::Slider { .. } => PointerShape::Grabbing,
                WidgetDrag::Resize {
                    edge: ResizeEdge::Right,
                    ..
                }
                | WidgetDrag::RailDivider { .. } => PointerShape::Resize,
                WidgetDrag::Resize {
                    edge: ResizeEdge::Bottom,
                    ..
                }
                | WidgetDrag::RailSplitter { .. } => PointerShape::ResizeVertical,
                WidgetDrag::Resize {
                    edge: ResizeEdge::BottomRight,
                    ..
                } => PointerShape::ResizeDiagonal,
            });
        }
        let p = point?;
        let hit = self.hit_test(p)?;
        Some(match hit {
            WidgetHit::TitleBar(_) => PointerShape::Grab,
            WidgetHit::CloseButton(_)
            | WidgetHit::CollapseButton(_)
            | WidgetHit::DockToggleButton(_) => PointerShape::Link,
            WidgetHit::Resize(_, ResizeEdge::Right) | WidgetHit::RailDivider => {
                PointerShape::Resize
            }
            WidgetHit::Resize(_, ResizeEdge::Bottom) | WidgetHit::RailSplitter { .. } => {
                PointerShape::ResizeVertical
            }
            WidgetHit::Resize(_, ResizeEdge::BottomRight) => PointerShape::ResizeDiagonal,
            WidgetHit::Body { .. } => {
                if self.body_slider_at(p).is_some() {
                    PointerShape::Grab
                } else if self.body_target_at(p).is_some() {
                    PointerShape::Link
                } else {
                    PointerShape::Default
                }
            }
        })
    }

    pub(crate) fn handle_key_during_drag(&mut self, key: KeyEvent) -> bool {
        if self.drag.is_some() && key.code == KeyCode::Esc {
            self.cancel_drag();
            return true;
        }
        false
    }

    /// Handle a mouse event against the last painted widget geometry.
    pub(crate) fn handle_mouse(
        &mut self,
        mouse: MouseEvent,
        viewport: Rect,
    ) -> WidgetEventOutcome {
        let point = Position::new(mouse.column, mouse.row);

        // 1. Continue or complete an active drag gesture first
        if let Some(drag) = self.drag.clone() {
            match mouse.kind {
                MouseEventKind::Drag(MouseButton::Left) => {
                    let changed = self.apply_drag_motion(drag, point, viewport);
                    return WidgetEventOutcome::Consumed {
                        needs_redraw: changed,
                    };
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    if let Some(action) = self.finish_drag(drag, point, viewport) {
                        return WidgetEventOutcome::Action(action);
                    }
                    return WidgetEventOutcome::Consumed { needs_redraw: true };
                }
                MouseEventKind::Moved => {
                    return WidgetEventOutcome::Consumed {
                        needs_redraw: false,
                    };
                }
                _ => {
                    self.cancel_drag();
                    return WidgetEventOutcome::Consumed { needs_redraw: true };
                }
            }
        }

        if !self.is_active_for(viewport) {
            return WidgetEventOutcome::Ignored;
        }

        // 2. Wheel scrolling inside any widget
        if matches!(
            mouse.kind,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ) {
            if let Some(hit) = self.hit_test(point) {
                let target_id = match hit {
                    WidgetHit::Body { id, .. }
                    | WidgetHit::TitleBar(id)
                    | WidgetHit::CloseButton(id)
                    | WidgetHit::CollapseButton(id)
                    | WidgetHit::DockToggleButton(id)
                    | WidgetHit::Resize(id, _) => Some(id),
                    WidgetHit::RailDivider | WidgetHit::RailSplitter { .. } => None,
                };
                if let Some(id) = target_id
                    && let Some(widget) = self.widgets.iter_mut().find(|w| w.id == id)
                {
                    if mouse.kind == MouseEventKind::ScrollUp {
                        widget.scroll_offset = widget.scroll_offset.saturating_sub(2);
                    } else {
                        widget.scroll_offset = widget.scroll_offset.saturating_add(2);
                    }
                    return WidgetEventOutcome::Consumed { needs_redraw: true };
                }
            }
            return WidgetEventOutcome::Ignored;
        }

        // 3. Left button press starts interactions
        if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
            return WidgetEventOutcome::Ignored;
        }

        let Some(hit) = self.hit_test(point) else {
            // Clicking outside all widgets disarms any pending inline compact confirmation.
            self.disarm_all_compact_confirms();
            return WidgetEventOutcome::Ignored;
        };

        match hit {
            WidgetHit::CloseButton(id) => {
                self.set_widget_visible(id, false);
                WidgetEventOutcome::Consumed { needs_redraw: true }
            }
            WidgetHit::CollapseButton(id) => {
                if let Some(widget) = self.widgets.iter_mut().find(|w| w.id == id) {
                    widget.collapsed = !widget.collapsed;
                    if widget.collapsed {
                        widget.local.compact_confirm_armed = false;
                    }
                }
                self.save();
                WidgetEventOutcome::Consumed { needs_redraw: true }
            }
            WidgetHit::DockToggleButton(id) => {
                let is_floating = self
                    .widgets
                    .iter()
                    .find(|w| w.id == id)
                    .is_some_and(WidgetInstance::is_floating);
                if is_floating {
                    self.dock_widget(id, None);
                } else {
                    let anchor = self
                        .painted
                        .cards
                        .iter()
                        .find(|(wid, _)| *wid == id)
                        .map(|(_, c)| c.outer);
                    self.undock_widget(id, viewport, anchor);
                }
                self.save();
                WidgetEventOutcome::Consumed { needs_redraw: true }
            }
            WidgetHit::TitleBar(id) => {
                self.disarm_all_compact_confirms();
                self.bring_to_front(id);
                let now = Instant::now();
                let is_double_click = self.last_title_click.is_some_and(|(prev, at)| {
                    prev == id && now.duration_since(at) <= DOUBLE_CLICK_WINDOW
                });
                if is_double_click {
                    self.last_title_click = None;
                    let is_floating = self
                        .widgets
                        .iter()
                        .find(|w| w.id == id)
                        .is_some_and(WidgetInstance::is_floating);
                    if is_floating {
                        self.dock_widget(id, None);
                    } else {
                        let anchor = self
                            .painted
                            .cards
                            .iter()
                            .find(|(wid, _)| *wid == id)
                            .map(|(_, c)| c.outer);
                        self.undock_widget(id, viewport, anchor);
                    }
                    self.save();
                    return WidgetEventOutcome::Consumed { needs_redraw: true };
                }
                self.last_title_click = Some((id, now));

                let card = self
                    .painted
                    .cards
                    .iter()
                    .find(|(wid, _)| *wid == id)
                    .map(|(_, c)| *c);
                let Some(card) = card else {
                    return WidgetEventOutcome::Consumed { needs_redraw: true };
                };
                let origin_was_docked = !card.is_floating;
                self.drag = Some(WidgetDrag::Move {
                    id,
                    start_pos: point,
                    grab_offset_x: point.x.saturating_sub(card.outer.x),
                    grab_offset_y: point.y.saturating_sub(card.outer.y),
                    origin_was_docked,
                    detached: !origin_was_docked,
                    drop_preview: None,
                });
                WidgetEventOutcome::Consumed { needs_redraw: true }
            }
            WidgetHit::Resize(id, edge) => {
                self.disarm_all_compact_confirms();
                self.bring_to_front(id);
                let Some(card) = self
                    .painted
                    .cards
                    .iter()
                    .find(|(wid, _)| *wid == id)
                    .map(|(_, c)| c.outer)
                else {
                    return WidgetEventOutcome::Consumed { needs_redraw: true };
                };
                self.drag = Some(WidgetDrag::Resize {
                    id,
                    edge,
                    start_pos: point,
                    initial_rect: card,
                });
                WidgetEventOutcome::Consumed { needs_redraw: true }
            }
            WidgetHit::RailDivider => {
                self.disarm_all_compact_confirms();
                let available_width =
                    self.painted
                        .rail_allocation
                        .map_or(viewport.width, |alloc| {
                            alloc.content.width + RAIL_GAP + alloc.rail.width
                        });
                self.drag = Some(WidgetDrag::RailDivider {
                    start_x: point.x,
                    initial_width: self.rail_width,
                    available_width,
                });
                WidgetEventOutcome::Consumed { needs_redraw: true }
            }
            WidgetHit::RailSplitter { upper, lower } => {
                self.disarm_all_compact_confirms();
                let upper_h = self
                    .painted
                    .docked_slots
                    .iter()
                    .find(|s| s.id == upper)
                    .map_or(6, |s| s.rect.height);
                let lower_h = self
                    .painted
                    .docked_slots
                    .iter()
                    .find(|s| s.id == lower)
                    .map_or(6, |s| s.rect.height);
                let upper_w = self
                    .widgets
                    .iter()
                    .find(|w| w.id == upper)
                    .map_or(20, |w| match w.placement {
                        WidgetPlacement::Docked { weight, .. } => weight,
                        WidgetPlacement::Floating { .. } => 20,
                    });
                let lower_w = self
                    .widgets
                    .iter()
                    .find(|w| w.id == lower)
                    .map_or(20, |w| match w.placement {
                        WidgetPlacement::Docked { weight, .. } => weight,
                        WidgetPlacement::Floating { .. } => 20,
                    });
                self.drag = Some(WidgetDrag::RailSplitter {
                    upper,
                    lower,
                    start_y: point.y,
                    upper_initial_h: upper_h,
                    lower_initial_h: lower_h,
                    combined_weight: upper_w.saturating_add(lower_w).max(2),
                });
                WidgetEventOutcome::Consumed { needs_redraw: true }
            }
            WidgetHit::Body { id, .. } => {
                self.bring_to_front(id);

                // Interactive slider press/drag takes priority over generic body clicks.
                if let Some((slider_id, slider)) = self.body_slider_at(point) {
                    self.disarm_all_compact_confirms();
                    let next_val = slider.kind.value_for_x(slider.area, point.x);
                    if let Some(widget) = self.widgets.iter_mut().find(|w| w.id == slider_id) {
                        widget.local.slider_preview = Some((slider.kind, next_val));
                    }
                    self.drag = Some(WidgetDrag::Slider {
                        id: slider_id,
                        track: slider.area,
                        kind: slider.kind,
                    });
                    return WidgetEventOutcome::Consumed { needs_redraw: true };
                }

                if let Some(action) = self.body_target_at(point).map(|t| t.action.clone()) {
                    return self.handle_body_action(id, action);
                }
                self.disarm_all_compact_confirms();
                WidgetEventOutcome::Consumed { needs_redraw: true }
            }
        }
    }

    fn handle_body_action(
        &mut self,
        id: WidgetId,
        action: WidgetBodyAction,
    ) -> WidgetEventOutcome {
        match action {
            WidgetBodyAction::ArmCompactConfirm => {
                self.disarm_all_compact_confirms();
                if let Some(widget) = self.widgets.iter_mut().find(|w| w.id == id) {
                    widget.local.compact_confirm_armed = true;
                }
                WidgetEventOutcome::Consumed { needs_redraw: true }
            }
            WidgetBodyAction::CancelCompactConfirm => {
                self.disarm_all_compact_confirms();
                WidgetEventOutcome::Consumed { needs_redraw: true }
            }
            WidgetBodyAction::ConfirmCompact => {
                self.disarm_all_compact_confirms();
                WidgetEventOutcome::Action(WidgetBodyAction::ConfirmCompact)
            }
            WidgetBodyAction::ToggleExpandedRow(key) => {
                self.disarm_all_compact_confirms();
                if let Some(widget) = self.widgets.iter_mut().find(|w| w.id == id) {
                    if widget.local.expanded_row_key.as_deref() == Some(key.as_str()) {
                        widget.local.expanded_row_key = None;
                    } else {
                        widget.local.expanded_row_key = Some(key);
                    }
                }
                WidgetEventOutcome::Consumed { needs_redraw: true }
            }
            WidgetBodyAction::TogglePaused => {
                self.disarm_all_compact_confirms();
                if let Some(widget) = self.widgets.iter_mut().find(|w| w.id == id) {
                    widget.local.paused = !widget.local.paused;
                }
                WidgetEventOutcome::Consumed { needs_redraw: true }
            }
            WidgetBodyAction::SelectTab(tab) => {
                self.disarm_all_compact_confirms();
                if let Some(widget) = self.widgets.iter_mut().find(|w| w.id == id) {
                    widget.local.active_tab = tab;
                    widget.scroll_offset = 0;
                }
                WidgetEventOutcome::Consumed { needs_redraw: true }
            }
            other => {
                self.disarm_all_compact_confirms();
                WidgetEventOutcome::Action(other)
            }
        }
    }

    fn apply_drag_motion(&mut self, drag: WidgetDrag, point: Position, viewport: Rect) -> bool {
        match drag {
            WidgetDrag::Move {
                id,
                start_pos,
                grab_offset_x,
                grab_offset_y,
                origin_was_docked,
                mut detached,
                ..
            } => {
                if !detached {
                    let dx = point.x.abs_diff(start_pos.x);
                    let dy = point.y.abs_diff(start_pos.y);
                    if dx.max(dy) < DETACH_DRAG_THRESHOLD {
                        return false;
                    }
                    detached = true;
                    let anchor = self
                        .painted
                        .cards
                        .iter()
                        .find(|(wid, _)| *wid == id)
                        .map(|(_, c)| c.outer);
                    self.undock_widget(id, viewport, anchor);
                }

                let other_rects: Vec<Rect> = self
                    .painted
                    .cards
                    .iter()
                    .filter(|(wid, c)| *wid != id && c.is_floating)
                    .map(|(_, c)| c.outer)
                    .collect();

                let (min_w, min_h) = id.min_size();
                if let Some(widget) = self.widgets.iter_mut().find(|w| w.id == id)
                    && let WidgetPlacement::Floating { width, height, .. } = widget.placement
                {
                    let raw_x = point.x.saturating_sub(grab_offset_x);
                    let raw_y = point.y.saturating_sub(grab_offset_y);
                    let snapped = snap_floating_rect(
                        Rect::new(raw_x, raw_y, width, height),
                        viewport,
                        &other_rects,
                    );
                    let clamped =
                        clamp_floating_rect(snapped, viewport, min_w, min_h, widget.collapsed);
                    widget.placement = WidgetPlacement::Floating {
                        x: clamped.x,
                        y: clamped.y,
                        width: clamped.width,
                        height: clamped.height,
                    };
                }

                let active_rail = self.painted.rail_allocation.map(|a| a.rail);
                let remaining_docked: Vec<DockedSlot> = self
                    .painted
                    .docked_slots
                    .iter()
                    .copied()
                    .filter(|s| s.id != id)
                    .collect();
                let preview = rail_drop_preview(
                    point,
                    viewport,
                    self.rail_width,
                    active_rail,
                    &remaining_docked,
                );
                self.drag = Some(WidgetDrag::Move {
                    id,
                    start_pos,
                    grab_offset_x,
                    grab_offset_y,
                    origin_was_docked,
                    detached,
                    drop_preview: preview,
                });
                true
            }
            WidgetDrag::Resize {
                id,
                edge,
                start_pos,
                initial_rect,
            } => {
                let dx = i32::from(point.x) - i32::from(start_pos.x);
                let dy = i32::from(point.y) - i32::from(start_pos.y);
                let (min_w, min_h) = id.min_size();
                let max_w = viewport.right().saturating_sub(initial_rect.x);
                let max_h = viewport.bottom().saturating_sub(initial_rect.y);

                let new_w = match edge {
                    ResizeEdge::Right | ResizeEdge::BottomRight => {
                        (i32::from(initial_rect.width) + dx)
                            .clamp(i32::from(min_w), i32::from(max_w.max(min_w)))
                            as u16
                    }
                    ResizeEdge::Bottom => initial_rect.width,
                };
                let new_h = match edge {
                    ResizeEdge::Bottom | ResizeEdge::BottomRight => {
                        (i32::from(initial_rect.height) + dy)
                            .clamp(i32::from(min_h), i32::from(max_h.max(min_h)))
                            as u16
                    }
                    ResizeEdge::Right => initial_rect.height,
                };

                if let Some(widget) = self.widgets.iter_mut().find(|w| w.id == id) {
                    widget.placement = WidgetPlacement::Floating {
                        x: initial_rect.x,
                        y: initial_rect.y,
                        width: new_w,
                        height: new_h,
                    };
                }
                true
            }
            WidgetDrag::RailDivider {
                start_x,
                initial_width,
                available_width,
            } => {
                let delta = i32::from(start_x) - i32::from(point.x);
                let candidate = (i32::from(initial_width) + delta).max(0) as u16;
                let next = clamp_rail_width(candidate, available_width);
                if next >= MIN_RAIL_WIDTH && next != self.rail_width {
                    self.rail_width = next;
                    true
                } else {
                    false
                }
            }
            WidgetDrag::RailSplitter {
                upper,
                lower,
                start_y,
                upper_initial_h,
                lower_initial_h,
                combined_weight,
            } => {
                let dy = i32::from(point.y) - i32::from(start_y);
                let total_h = i32::from(upper_initial_h) + i32::from(lower_initial_h);
                if total_h < 8 {
                    return false;
                }
                let next_upper_h = (i32::from(upper_initial_h) + dy).clamp(4, total_h - 4);
                let upper_weight = (((next_upper_h as u32) * u32::from(combined_weight))
                    / (total_h as u32))
                    .clamp(1, u32::from(combined_weight.saturating_sub(1)).max(1))
                    as u16;
                let lower_weight = combined_weight.saturating_sub(upper_weight).max(1);
                for widget in &mut self.widgets {
                    if widget.id == upper
                        && let WidgetPlacement::Docked { order, .. } = widget.placement
                    {
                        widget.placement = WidgetPlacement::Docked {
                            order,
                            weight: upper_weight,
                        };
                    } else if widget.id == lower
                        && let WidgetPlacement::Docked { order, .. } = widget.placement
                    {
                        widget.placement = WidgetPlacement::Docked {
                            order,
                            weight: lower_weight,
                        };
                    }
                }
                true
            }
            WidgetDrag::Slider { id, track, kind } => {
                let next_val = kind.value_for_x(track, point.x);
                if let Some(widget) = self.widgets.iter_mut().find(|w| w.id == id) {
                    let prev = widget.local.slider_preview;
                    widget.local.slider_preview = Some((kind, next_val));
                    return prev != Some((kind, next_val));
                }
                false
            }
        }
    }

    fn finish_drag(
        &mut self,
        drag: WidgetDrag,
        point: Position,
        viewport: Rect,
    ) -> Option<WidgetBodyAction> {
        self.apply_drag_motion(drag.clone(), point, viewport);
        match self.drag.take() {
            Some(WidgetDrag::Move {
                id,
                detached: true,
                drop_preview: Some(preview),
                ..
            }) => {
                self.dock_widget(id, Some(preview.insert_order));
                self.save();
                None
            }
            Some(WidgetDrag::Slider { id, track, kind }) => {
                let committed = kind.value_for_x(track, point.x);
                if let Some(widget) = self.widgets.iter_mut().find(|w| w.id == id) {
                    widget.local.slider_preview = None;
                }
                Some(match kind {
                    SliderKind::MouseScrollSpeed => {
                        WidgetBodyAction::SavePreference(ConfigPreference::MouseScrollSpeed(
                            committed,
                        ))
                    }
                })
            }
            _ => {
                self.save();
                None
            }
        }
    }
}
