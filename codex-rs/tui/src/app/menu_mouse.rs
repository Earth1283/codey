//! Give the visible menu first claim on pointer input, ahead of the transcript around it.

use super::*;
use crate::bottom_pane::MenuInput;
use crossterm::event::MouseEvent;
use ratatui::layout::Position;

impl App {
    pub(super) fn handle_menu_mouse(
        &mut self,
        tui: &mut tui::Tui,
        mouse: MouseEvent,
    ) -> Result<MenuInput> {
        let offline_view = self.reconnect.offline
            && self.chat_widget.has_active_view()
            && !self
                .chat_widget
                .active_view_accepts_input_when_disconnected();
        if !tui.is_owned_screen()
            || self.overlay.is_some()
            || !self.menu_is_exposed()
            || self.chat_widget.fork_in_progress
            || offline_view
            || tui.shortcut_hud_contains(mouse)
        {
            return Ok(MenuInput::Ignored);
        }
        // Results may have changed since the press; compare the release with current rows.
        if mouse.kind == MouseEventKind::Up(MouseButton::Left) {
            self.refresh_owned_transcript(tui)?;
        }
        Ok(self.chat_widget.handle_menu_mouse(mouse))
    }

    pub(super) fn menu_target_at(&self, point: Position) -> Option<Rect> {
        self.menu_is_exposed()
            .then(|| self.chat_widget.menu_target_at(point))
            .flatten()
    }

    fn menu_is_exposed(&self) -> bool {
        !self.chat_widget.no_modal_or_popup_active()
            && !self.conversation_frame.panel_covers_transcript()
            && (self.chat_widget.has_active_view() || !self.workspace_center_owns_input())
    }
}
