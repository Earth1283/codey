//! Shared pointer gestures for painted menus.
//!
//! Renderers record the area each target actually occupied, so wrapping and scrolling need no
//! second layout. A click requires the press and release to find the same target, by label as well
//! as position, because results can change under a stationary pointer.

use std::cell::RefCell;

use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::MouseButton;
use crossterm::event::MouseEvent;
use crossterm::event::MouseEventKind;
use ratatui::layout::Position;
use ratatui::layout::Rect;

use crate::key_hint;
use crate::key_hint::KeyBinding;

/// Stands in for the activating key, so a click never suppresses a later physical key.
pub(crate) const POINTER_ACTIVATION: KeyBinding = key_hint::plain(KeyCode::Null);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MenuTarget {
    Row(usize),
    Tab(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MenuHit {
    target: MenuTarget,
    label: String,
    area: Rect,
}

impl MenuHit {
    pub(crate) fn row(index: usize, label: &str, area: Rect) -> Self {
        Self {
            target: MenuTarget::Row(index),
            label: label.to_owned(),
            area,
        }
    }

    pub(crate) fn tab(index: usize, label: &str, area: Rect) -> Self {
        Self {
            target: MenuTarget::Tab(index),
            label: label.to_owned(),
            area,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MenuGesture {
    Ignored,
    Consumed,
    Click(MenuTarget),
    /// Move the selection by one row; negative is up.
    Step(isize),
}

/// How the bottom pane handled a pointer event.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MenuInput {
    Ignored,
    Handled,
    /// The clicked completion is selected; route this key to accept it.
    Accept(KeyEvent),
}

#[derive(Default)]
pub(crate) struct MenuMouse {
    hits: RefCell<Vec<MenuHit>>,
    pressed: Option<(MenuTarget, String)>,
}

impl MenuMouse {
    pub(crate) fn clear(&self) {
        self.hits.borrow_mut().clear();
    }

    pub(crate) fn record(&self, hits: Vec<MenuHit>) {
        self.hits.replace(hits);
    }

    pub(crate) fn target_at(&self, point: Position) -> Option<Rect> {
        self.hits
            .borrow()
            .iter()
            .find(|hit| hit.area.contains(point))
            .map(|hit| hit.area)
    }

    pub(crate) fn gesture(&mut self, event: MouseEvent) -> MenuGesture {
        let point = Position::new(event.column, event.row);
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) if event.modifiers.is_empty() => {
                self.pressed = self.identity_at(point);
                if self.pressed.is_some() {
                    MenuGesture::Consumed
                } else {
                    MenuGesture::Ignored
                }
            }
            MouseEventKind::Down(_) => {
                self.pressed = None;
                MenuGesture::Ignored
            }
            MouseEventKind::Drag(MouseButton::Left) if self.pressed.is_some() => {
                MenuGesture::Consumed
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let Some(pressed) = self.pressed.take() else {
                    return MenuGesture::Ignored;
                };
                if self.identity_at(point).as_ref() == Some(&pressed) {
                    MenuGesture::Click(pressed.0)
                } else {
                    MenuGesture::Consumed
                }
            }
            MouseEventKind::ScrollUp if self.wheel_over_rows(event) => MenuGesture::Step(-1),
            MouseEventKind::ScrollDown if self.wheel_over_rows(event) => MenuGesture::Step(1),
            _ => MenuGesture::Ignored,
        }
    }

    fn identity_at(&self, point: Position) -> Option<(MenuTarget, String)> {
        self.hits
            .borrow()
            .iter()
            .find(|hit| hit.area.contains(point))
            .map(|hit| (hit.target, hit.label.clone()))
    }

    fn wheel_over_rows(&self, event: MouseEvent) -> bool {
        event.modifiers.is_empty()
            && self
                .hits
                .borrow()
                .iter()
                .filter(|hit| matches!(hit.target, MenuTarget::Row(_)))
                .map(|hit| hit.area)
                .reduce(Rect::union)
                .is_some_and(|rows| rows.contains(Position::new(event.column, event.row)))
    }
}

#[cfg(test)]
#[path = "menu_mouse_tests.rs"]
mod tests;
