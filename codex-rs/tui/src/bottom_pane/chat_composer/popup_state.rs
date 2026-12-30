//! Popup lifecycle state for the chat composer.
//! Tracks the single active popup plus dismissal/query state used to synchronize it.

use super::slash_argument::ArgumentPopup;
use crate::bottom_pane::command_popup::CommandPopup;
use crate::bottom_pane::file_search_popup::FileSearchPopup;
use crate::bottom_pane::mentions_v2::MentionV2Popup;
use crate::bottom_pane::menu_mouse::MenuHit;
use crate::bottom_pane::menu_mouse::MenuMouse;
use crate::bottom_pane::skill_popup::SkillPopup;
use crate::bottom_pane::textarea::TextArea;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use std::ops::Range;

/// One token occurrence whose autocomplete popup should remain hidden.
pub(super) struct DismissedToken {
    /// Popup query text for the token, excluding its leading sigil.
    query: String,
    /// Exact token text, including its sigil, captured when the popup was dismissed.
    token: String,
    /// Zero-based ordinal among identical token strings in the draft at dismissal time.
    occurrence: usize,
}

impl DismissedToken {
    /// Captures the stable identity of the token at `range`.
    pub(super) fn new(textarea: &TextArea, range: Range<usize>, query: String) -> Self {
        let text = textarea.text();
        let token = text[range.clone()].to_string();
        let occurrence = complete_token_occurrences_before(textarea, &token, range.start);
        Self {
            query,
            token,
            occurrence,
        }
    }

    /// Returns whether `range` identifies the same token occurrence in the current draft.
    ///
    /// Byte offsets may shift under offset-only edits, while the token text and its ordinal keep
    /// later identical occurrences distinct.
    pub(super) fn matches(&self, textarea: &TextArea, range: &Range<usize>, query: &str) -> bool {
        let text = textarea.text();
        if self.query != query || text.get(range.clone()) != Some(self.token.as_str()) {
            return false;
        }
        complete_token_occurrences_before(textarea, &self.token, range.start) == self.occurrence
    }
}

/// Counts complete editable-token occurrences before `before` in a single ordered pass.
///
/// Whitespace and atomic element edges delimit occurrences; bare nested sigils do not. This keeps
/// dismissal identity aligned with the completion resolver without rescanning every element for
/// each match.
fn complete_token_occurrences_before(textarea: &TextArea, token: &str, before: usize) -> usize {
    let text = textarea.text();
    let mut elements_ending_before_matches = textarea.text_element_ranges().peekable();
    let mut elements_starting_after_matches = textarea.text_element_ranges().peekable();
    text[..before]
        .match_indices(token)
        .filter(|(start, _)| {
            let end = start + token.len();
            while elements_ending_before_matches
                .peek()
                .is_some_and(|element| element.end < *start)
            {
                elements_ending_before_matches.next();
            }
            while elements_starting_after_matches
                .peek()
                .is_some_and(|element| element.start < end)
            {
                elements_starting_after_matches.next();
            }
            let ends_at_boundary = text[end..].chars().next().is_none_or(char::is_whitespace)
                || elements_starting_after_matches
                    .peek()
                    .is_some_and(|element| element.start == end);
            let starts_at_boundary = *start == 0
                || text[..*start]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace)
                || elements_ending_before_matches
                    .peek()
                    .is_some_and(|element| element.end == *start);
            starts_at_boundary && ends_at_boundary
        })
        .count()
}

#[derive(Default)]
pub(super) struct PopupState {
    pub(super) refresh_cloud_plugins: bool,
    pub(super) active_plugin_query: Option<char>,
    pub(super) active: ActivePopup,
    pub(super) mouse: MenuMouse,
    pub(super) model_command_description: Option<String>,
    pub(super) daybreak_command_description: Option<&'static str>,
    pub(super) dismissed_command_token: Option<String>,
    pub(super) dismissed_argument_token: Option<String>,
    pub(super) restricted_input_mode: Option<super::RestrictedInputMode>,
    pub(super) dismissed_file_token: Option<DismissedToken>,
    pub(super) current_file_query: Option<String>,
    pub(super) dismissed_mention_token: Option<DismissedToken>,
}

impl PopupState {
    pub(super) fn active(&self) -> bool {
        !matches!(self.active, ActivePopup::None)
    }
}

/// Popup state - at most one can be visible at any time.
#[derive(Default)]
pub(super) enum ActivePopup {
    #[default]
    None,
    Command(CommandPopup),
    Argument(ArgumentPopup),
    File(FileSearchPopup),
    Skill(SkillPopup),
    MentionV2(MentionV2Popup),
}

impl ActivePopup {
    /// Shared suggestion menus render above the draft and retain its status footer.
    pub(super) fn is_above_composer(&self) -> bool {
        !matches!(self, Self::None)
    }

    pub(super) fn paint(&self, area: Rect, buf: &mut Buffer) -> Vec<MenuHit> {
        match self {
            Self::None => Vec::new(),
            Self::Command(popup) => popup.render_ref(area, buf),
            Self::Argument(popup) => popup.render_ref(area, buf),
            Self::File(popup) => popup.render_ref(area, buf),
            Self::Skill(popup) => popup.render_ref(area, buf),
            Self::MentionV2(popup) => popup.render_ref(area, buf),
        }
    }

    pub(super) fn step_selection(&mut self, step: isize) {
        match self {
            Self::None => {}
            Self::Command(popup) => popup.step_selection(step),
            Self::Argument(popup) => popup.step_selection(step),
            Self::File(popup) => popup.step_selection(step),
            Self::Skill(popup) => popup.step_selection(step),
            Self::MentionV2(popup) => popup.step_selection(step),
        }
    }

    pub(super) fn select_tab(&mut self, idx: usize) {
        if let Self::MentionV2(popup) = self {
            popup.select_tab(idx);
        }
    }

    /// Select a clicked row and return the key that accepts it.
    pub(super) fn select_row(&mut self, idx: usize) -> Option<KeyEvent> {
        let (selected, accept) = match self {
            Self::None => return None,
            Self::Command(popup) => (popup.select_row(idx), KeyCode::Enter),
            // Enter submits the literal draft here; Tab inserts the suggestion.
            Self::Argument(popup) => (popup.select_row(idx), KeyCode::Tab),
            Self::File(popup) => (popup.select_row(idx), KeyCode::Enter),
            Self::Skill(popup) => (popup.select_row(idx), KeyCode::Enter),
            Self::MentionV2(popup) => (popup.select_row(idx), KeyCode::Enter),
        };
        selected.then(|| accept.into())
    }

    pub(super) fn required_height(&self, width: u16, footer_total_height: u16) -> u16 {
        match self {
            Self::None => footer_total_height,
            Self::Command(popup) => popup.calculate_required_height(width) + footer_total_height,
            Self::Argument(popup) => popup.calculate_required_height(width) + footer_total_height,
            Self::File(popup) => popup.calculate_required_height() + footer_total_height,
            Self::Skill(popup) => popup.calculate_required_height(width) + footer_total_height,
            Self::MentionV2(popup) => popup.calculate_required_height(width) + footer_total_height,
        }
    }
}

#[cfg(test)]
#[path = "popup_state_tests.rs"]
mod tests;
