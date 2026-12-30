use super::*;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::bottom_pane::BottomPaneView;
use crate::bottom_pane::ListSelectionView;
use crate::bottom_pane::SelectionTab;
use crate::bottom_pane::SelectionViewParams;
use crate::bottom_pane::list_selection_view::SelectionItem;
use crate::render::renderable::Renderable;
use crossterm::event::KeyModifiers;
use crossterm::event::MouseButton::Left;
use crossterm::event::MouseEventKind::Down;
use crossterm::event::MouseEventKind::Drag;
use crossterm::event::MouseEventKind::ScrollDown;
use crossterm::event::MouseEventKind::ScrollUp;
use crossterm::event::MouseEventKind::Up;
use pretty_assertions::assert_eq;
use ratatui::buffer::Buffer;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::mpsc::unbounded_channel;

const WIDTH: u16 = 48;

fn at(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn item(name: &str) -> SelectionItem {
    let model = name.to_owned();
    SelectionItem {
        name: name.to_owned(),
        actions: vec![Box::new(move |tx| {
            tx.send(AppEvent::UpdateModel(model.clone()))
        })],
        dismiss_on_select: true,
        ..Default::default()
    }
}

fn list(params: SelectionViewParams) -> (ListSelectionView, UnboundedReceiver<AppEvent>) {
    let (tx, rx) = unbounded_channel();
    let view = ListSelectionView::new(
        params,
        AppEventSender::new(tx),
        crate::keymap::RuntimeKeymap::default_list(),
    );
    (view, rx)
}

fn find(view: &ListSelectionView, text: &str) -> (u16, u16) {
    let area = Rect::new(
        /*x*/ 0,
        /*y*/ 0,
        WIDTH,
        view.desired_height(WIDTH),
    );
    let mut buf = Buffer::empty(area);
    view.render(area, &mut buf);
    (0..area.height)
        .find_map(|y| {
            let line = (0..area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>();
            line.find(text).map(|x| (x as u16, y))
        })
        .expect("text is painted")
}

fn accepted(rx: &mut UnboundedReceiver<AppEvent>) -> Vec<String> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|event| match event {
            AppEvent::UpdateModel(model) => Some(model),
            _ => None,
        })
        .collect()
}

#[test]
fn release_must_find_the_pressed_target_with_the_same_label() {
    let row = |label: &str| MenuHit::row(/*index*/ 0, label, Rect::new(0, 0, 10, 1));
    let mut mouse = MenuMouse::default();
    for (released_over, expected) in [
        (vec![row("a")], MenuGesture::Click(MenuTarget::Row(0))),
        (vec![row("b")], MenuGesture::Consumed),
        (Vec::new(), MenuGesture::Consumed),
    ] {
        mouse.record(vec![row("a")]);
        assert_eq!(mouse.gesture(at(Down(Left), 1, 0)), MenuGesture::Consumed);
        mouse.record(released_over);
        assert_eq!(mouse.gesture(at(Up(Left), 1, 0)), expected);
        assert_eq!(mouse.gesture(at(Up(Left), 1, 0)), MenuGesture::Ignored);
    }
}

#[test]
fn click_accepts_the_wrapped_row_under_the_pointer() {
    let mut wrapped = item("first");
    wrapped.description = Some("a description long enough to wrap across several lines".into());
    let (mut view, mut rx) = list(SelectionViewParams {
        items: vec![wrapped, item("second"), item("third")],
        ..Default::default()
    });
    let (x, y) = find(&view, "second");
    assert!(view.handle_mouse(at(Down(Left), x, y)));
    assert!(!view.is_complete());
    assert!(view.handle_mouse(at(Up(Left), x, y)));
    assert!(view.is_complete());
    assert_eq!(accepted(&mut rx), ["second"]);
}

#[test]
fn dragging_off_a_row_and_clicking_a_disabled_row_do_nothing() {
    let mut disabled = item("disabled");
    disabled.is_disabled = true;
    let (mut view, mut rx) = list(SelectionViewParams {
        items: vec![item("first"), item("second"), disabled],
        ..Default::default()
    });
    let (x, y) = find(&view, "second");
    let (_, first_y) = find(&view, "first");
    for event in [
        at(Down(Left), x, y),
        at(Drag(Left), x, first_y),
        at(Up(Left), x, first_y),
    ] {
        assert!(view.handle_mouse(event));
    }
    let (x, y) = find(&view, "disabled");
    assert_eq!(view.mouse_target_at(Position::new(x, y)), None);
    assert!(!view.handle_mouse(at(Down(Left), x, y)));
    assert!(!view.handle_mouse(at(Up(Left), x, y)));
    assert!(!view.is_complete());
    assert_eq!(view.selected_index(), Some(0));
    assert_eq!(accepted(&mut rx), Vec::<String>::new());
}

#[test]
fn sensitive_rows_are_selected_but_not_accepted() {
    let mut sensitive = item("sensitive");
    sensitive.require_explicit_confirmation = true;
    let (mut view, mut rx) = list(SelectionViewParams {
        items: vec![item("first"), sensitive],
        ..Default::default()
    });
    let (x, y) = find(&view, "sensitive");
    view.handle_mouse(at(Down(Left), x, y));
    view.handle_mouse(at(Up(Left), x, y));
    assert_eq!(view.selected_index(), Some(1));
    assert!(!view.is_complete());
    assert_eq!(accepted(&mut rx), Vec::<String>::new());
}

#[test]
fn wheel_steps_over_the_rows_without_wrapping() {
    let (mut view, _rx) = list(SelectionViewParams {
        items: vec![item("first"), item("second")],
        ..Default::default()
    });
    let (x, y) = find(&view, "first");
    let mut visited = Vec::new();
    for kind in [ScrollDown, ScrollDown, ScrollUp, ScrollUp] {
        assert!(view.handle_mouse(at(kind, x, y)));
        visited.push(view.selected_index());
    }
    assert_eq!(visited, [Some(1), Some(1), Some(0), Some(0)]);
    assert!(!view.handle_mouse(at(ScrollDown, x, /*row*/ 100)));
}

#[test]
fn clicking_a_tab_shows_its_rows() {
    let tab = |id: &str, name: &str| SelectionTab {
        id: id.to_owned(),
        label: id.to_owned(),
        header: Box::new(()),
        items: vec![item(name)],
    };
    let (mut view, _rx) = list(SelectionViewParams {
        tabs: vec![tab("Alpha", "one"), tab("Beta", "two")],
        initial_tab_id: Some("Alpha".into()),
        ..Default::default()
    });
    let (x, y) = find(&view, "Beta");
    view.handle_mouse(at(Down(Left), x, y));
    view.handle_mouse(at(Up(Left), x, y));
    assert_eq!(BottomPaneView::active_tab_id(&view), Some("Beta"));
    find(&view, "two");
}
