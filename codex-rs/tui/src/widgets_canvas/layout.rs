//! Pure geometry, rail allocation, vertical tiling, snapping, and clamping for workflow widgets.

use ratatui::layout::Position;
use ratatui::layout::Rect;

use super::MIN_CHAT_WIDTH_FOR_RAIL;
use super::MIN_RAIL_WIDTH;
use super::MAX_RAIL_WIDTH;
use super::RAIL_GAP;
use super::WidgetId;
use super::WidgetInstance;
use super::WidgetPlacement;

pub(crate) const SNAP_DISTANCE: u16 = 2;
pub(crate) const COLLAPSED_HEIGHT: u16 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RailAllocation {
    /// Area left for the main conversation (and sidebar if open).
    pub(crate) content: Rect,
    /// X column of the 1-cell draggable vertical divider between content and rail.
    pub(crate) divider_x: u16,
    /// Area owned by the docked widget rail.
    pub(crate) rail: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DockedSlot {
    pub(crate) id: WidgetId,
    pub(crate) rect: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RailSplitter {
    pub(crate) upper: WidgetId,
    pub(crate) lower: WidgetId,
    /// 1-row hit band separating `upper` and `lower` (on the bottom border of `upper` / top border of `lower`).
    pub(crate) area: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RailDropPreview {
    pub(crate) rect: Rect,
    pub(crate) insert_order: usize,
}

/// Clamp requested rail width against the available area while keeping room for the conversation.
pub(crate) fn clamp_rail_width(requested: u16, available_width: u16) -> u16 {
    let max_fit = available_width
        .saturating_sub(MIN_CHAT_WIDTH_FOR_RAIL + RAIL_GAP)
        .min(MAX_RAIL_WIDTH);
    if max_fit < MIN_RAIL_WIDTH {
        return max_fit;
    }
    requested.clamp(MIN_RAIL_WIDTH, max_fit)
}

/// Allocate a right-hand docked rail beside `available`, returning `None` if remaining chat width
/// would fall below `MIN_CHAT_WIDTH_FOR_RAIL` (or `min_content_width` when sidebar is also open).
pub(crate) fn compute_rail_allocation(
    available: Rect,
    rail_width: u16,
    min_content_width: u16,
) -> Option<RailAllocation> {
    let min_content = min_content_width.max(MIN_CHAT_WIDTH_FOR_RAIL);
    let max_rail = available
        .width
        .saturating_sub(min_content.saturating_add(RAIL_GAP))
        .min(MAX_RAIL_WIDTH);
    if max_rail < MIN_RAIL_WIDTH || available.height < 6 {
        return None;
    }
    let rail_w = rail_width.clamp(MIN_RAIL_WIDTH, max_rail);
    let content_w = available.width.saturating_sub(rail_w + RAIL_GAP);
    if content_w < min_content {
        return None;
    }
    let content = Rect::new(available.x, available.y, content_w, available.height);
    let divider_x = content.right();
    let rail = Rect::new(divider_x + RAIL_GAP, available.y, rail_w, available.height);
    Some(RailAllocation {
        content,
        divider_x,
        rail,
    })
}

/// Tile visible docked widgets vertically inside `rail`, honoring collapsed heights and weights.
pub(crate) fn layout_docked_widgets(
    rail: Rect,
    widgets: &[WidgetInstance],
) -> (Vec<DockedSlot>, Vec<RailSplitter>) {
    let mut docked: Vec<&WidgetInstance> = widgets
        .iter()
        .filter(|widget| widget.visible && matches!(widget.placement, WidgetPlacement::Docked { .. }))
        .collect();
    docked.sort_by_key(|widget| match widget.placement {
        WidgetPlacement::Docked { order, .. } => order,
        WidgetPlacement::Floating { .. } => usize::MAX,
    });

    if docked.is_empty() || rail.width < 12 || rail.height < 3 {
        return (Vec::new(), Vec::new());
    }

    let count = docked.len();
    let mut heights = vec![0u16; count];
    let mut remaining = rail.height;

    // Collapsed widgets take a fixed compact height first (up to available space).
    let mut expanded_indices = Vec::new();
    for (idx, widget) in docked.iter().enumerate() {
        if widget.collapsed {
            let h = COLLAPSED_HEIGHT.min(remaining);
            heights[idx] = h;
            remaining = remaining.saturating_sub(h);
        } else {
            expanded_indices.push(idx);
        }
    }

    if !expanded_indices.is_empty() && remaining > 0 {
        let min_each = 4u16.min(remaining / (expanded_indices.len() as u16).max(1));
        for &idx in &expanded_indices {
            heights[idx] = min_each;
            remaining = remaining.saturating_sub(min_each);
        }
        let total_weight: u32 = expanded_indices
            .iter()
            .map(|&idx| match docked[idx].placement {
                WidgetPlacement::Docked { weight, .. } => u32::from(weight.max(1)),
                WidgetPlacement::Floating { .. } => 1,
            })
            .sum::<u32>()
            .max(1);

        let extra_pool = remaining;
        let mut distributed = 0u16;
        for &idx in &expanded_indices {
            let weight = match docked[idx].placement {
                WidgetPlacement::Docked { weight, .. } => u32::from(weight.max(1)),
                WidgetPlacement::Floating { .. } => 1,
            };
            let share = ((u32::from(extra_pool) * weight) / total_weight) as u16;
            heights[idx] = heights[idx].saturating_add(share);
            distributed = distributed.saturating_add(share);
        }
        let mut leftover = extra_pool.saturating_sub(distributed);
        for &idx in &expanded_indices {
            if leftover == 0 {
                break;
            }
            heights[idx] = heights[idx].saturating_add(1);
            leftover -= 1;
        }
    }

    let mut slots = Vec::with_capacity(count);
    let mut splitters = Vec::new();
    let mut cursor_y = rail.y;
    for (idx, widget) in docked.iter().enumerate() {
        let h = heights[idx];
        if h == 0 || cursor_y >= rail.bottom() {
            continue;
        }
        let actual_h = h.min(rail.bottom().saturating_sub(cursor_y));
        let rect = Rect::new(rail.x, cursor_y, rail.width, actual_h);
        slots.push(DockedSlot {
            id: widget.id,
            rect,
        });
        cursor_y = cursor_y.saturating_add(actual_h);
    }

    // Add horizontal splitters between adjacent expanded docked widgets.
    for pair in slots.windows(2) {
        let upper = pair[0];
        let lower = pair[1];
        let upper_collapsed = widgets
            .iter()
            .find(|w| w.id == upper.id)
            .is_some_and(|w| w.collapsed);
        let lower_collapsed = widgets
            .iter()
            .find(|w| w.id == lower.id)
            .is_some_and(|w| w.collapsed);
        if !upper_collapsed && !lower_collapsed && upper.rect.height >= 2 {
            // The bottom border of `upper` acts as the draggable splitter handle.
            let y = upper.rect.bottom().saturating_sub(1);
            splitters.push(RailSplitter {
                upper: upper.id,
                lower: lower.id,
                area: Rect::new(rail.x, y, rail.width, 1),
            });
        }
    }

    (slots, splitters)
}

/// Clamp a floating widget rect so it always stays visible and within min/max bounds inside `viewport`.
pub(crate) fn clamp_floating_rect(
    rect: Rect,
    viewport: Rect,
    min_w: u16,
    min_h: u16,
    collapsed: bool,
) -> Rect {
    if viewport.is_empty() {
        return Rect::default();
    }
    let width = rect.width.clamp(min_w.min(viewport.width), viewport.width);
    let height = if collapsed {
        COLLAPSED_HEIGHT.min(viewport.height)
    } else {
        rect.height
            .clamp(min_h.min(viewport.height), viewport.height)
    };
    let max_x = viewport.right().saturating_sub(width);
    let max_y = viewport.bottom().saturating_sub(height);
    let x = rect.x.clamp(viewport.x, max_x);
    let y = rect.y.clamp(viewport.y, max_y);
    Rect::new(x, y, width, height)
}

/// Apply subtle magnetic snapping to viewport borders and other floating widget edges.
pub(crate) fn snap_floating_rect(mut rect: Rect, viewport: Rect, others: &[Rect]) -> Rect {
    // Snap to viewport edges.
    if rect.x.abs_diff(viewport.x) <= SNAP_DISTANCE {
        rect.x = viewport.x;
    } else if rect.right().abs_diff(viewport.right()) <= SNAP_DISTANCE {
        rect.x = viewport.right().saturating_sub(rect.width);
    }
    if rect.y.abs_diff(viewport.y) <= SNAP_DISTANCE {
        rect.y = viewport.y;
    } else if rect.bottom().abs_diff(viewport.bottom()) <= SNAP_DISTANCE {
        rect.y = viewport.bottom().saturating_sub(rect.height);
    }

    // Snap horizontally/vertically against sibling floating cards.
    for other in others {
        if rect.x.abs_diff(other.right()) <= 1 {
            rect.x = other.right();
        } else if rect.right().abs_diff(other.x) <= 1 {
            rect.x = other.x.saturating_sub(rect.width);
        } else if rect.x.abs_diff(other.x) <= 1 {
            rect.x = other.x;
        }

        if rect.y.abs_diff(other.bottom()) <= 1 {
            rect.y = other.bottom();
        } else if rect.bottom().abs_diff(other.y) <= 1 {
            rect.y = other.y.saturating_sub(rect.height);
        } else if rect.y.abs_diff(other.y) <= 1 {
            rect.y = other.y;
        }
    }

    rect
}

/// Detect whether dragging a floating widget over `cursor` should trigger a snap-to-rail preview.
pub(crate) fn rail_drop_preview(
    cursor: Position,
    viewport: Rect,
    rail_width: u16,
    active_rail: Option<Rect>,
    docked_slots: &[DockedSlot],
) -> Option<RailDropPreview> {
    if viewport.width < MIN_CHAT_WIDTH_FOR_RAIL + MIN_RAIL_WIDTH + RAIL_GAP || viewport.height < 6 {
        return None;
    }
    let zone = active_rail.unwrap_or_else(|| {
        let w = clamp_rail_width(rail_width, viewport.width).min(viewport.width);
        Rect::new(viewport.right().saturating_sub(w), viewport.y, w, viewport.height)
    });
    let trigger_left = zone.x.saturating_sub(4);
    if cursor.x < trigger_left || cursor.y < viewport.y || cursor.y >= viewport.bottom() {
        return None;
    }
    if docked_slots.is_empty() {
        return Some(RailDropPreview {
            rect: zone,
            insert_order: 0,
        });
    }
    let mut insert_order = docked_slots.len();
    for (idx, slot) in docked_slots.iter().enumerate() {
        let mid_y = slot.rect.y + slot.rect.height / 2;
        if cursor.y < mid_y {
            insert_order = idx;
            break;
        }
    }
    let slot_count = docked_slots.len() + 1;
    let slice_h = (zone.height / (slot_count as u16).max(1)).max(4);
    let y = if insert_order == 0 {
        zone.y
    } else if insert_order >= docked_slots.len() {
        zone.bottom().saturating_sub(slice_h)
    } else {
        docked_slots[insert_order]
            .rect
            .y
            .saturating_sub(slice_h / 2)
            .clamp(zone.y, zone.bottom().saturating_sub(slice_h))
    };
    Some(RailDropPreview {
        rect: Rect::new(zone.x, y, zone.width, slice_h.min(zone.bottom().saturating_sub(y))),
        insert_order,
    })
}
