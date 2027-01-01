//! The menus that the application draws in its window.
//!
//! No state opens a menu: Rune makes the request when something is pressed, and
//! only Rune can. So these scenes lay the window out once, without showing it,
//! press what a person would press there, and go on from the state after that.
use super::*;
use crate::graph::Kind;
use rune::{App, AppSpec, Env, Key, KeyEvent, Mods, Runtime};

type Window = Runtime<State>;

/// The size that `--scene` draws, because a menu stands where its button is.
/// Without one, as in the tests, that is the usual size of the pictures.
fn size() -> (f32, f32) {
    let after = std::env::args().skip_while(|arg| arg != "--size").nth(1);
    let read = |size: String| {
        let (w, h) = size.split_once('x')?;
        Some((w.parse().ok()?, h.parse().ok()?))
    };
    after.and_then(read).unwrap_or((1280., 768.))
}
/// Goes on from the state after `act` in a window that has laid itself out. What
/// only the layout knows is in that state too, as how much of a message fits.
pub(super) fn press(s: &mut State, act: impl FnOnce(&mut Window)) {
    let size = size();
    let spec = AppSpec {
        poll: Some(State::poll),
        on_key: Some(State::key_down),
        ..AppSpec::new("PatchTray scene", size, State::default, crate::ui::view)
    };
    let before = std::mem::take(s);
    let app = crate::ui::menu::wire(App::new(spec)).init(move || before);
    let mut window = app.headless_runtime(size, Env::new(true, 1.));
    window.window_focus(true);
    window.frame(0.);
    window.frame(0.4);
    act(&mut window);
    window.frame(0.016);
    window.frame(0.4);
    *s = std::mem::take(&mut window.state);
}
fn left(window: &mut Window, (x, y): (f32, f32)) {
    window.pointer_move(x, y);
    window.pointer_down(x, y);
    window.pointer_up(x, y);
    window.frame(0.016);
}
fn right(window: &mut Window, (x, y): (f32, f32)) {
    window.pointer_move(x, y);
    window.secondary_down(x, y);
    window.secondary_up(x, y);
    window.frame(0.016);
}
/// The middle of what has this key, near its top: clear of what is on a card.
fn top(window: &Window, key: &str) -> Option<(f32, f32)> {
    let mut all = window.elements().into_iter();
    let [x, y, w, _] = all.find(|e| e.key.as_deref() == Some(key))?.rect;
    Some((x + w / 2., y + 8.))
}

pub(super) fn preset(s: &mut State) {
    editor(s);
    s.files.presets = [
        "Broadcast",
        "Guitar practice",
        "Podcast, two microphones",
        "Sunday service - main hall, two vocals and acoustic guitar",
    ]
    .map(String::from)
    .into();
    press(s, |window| {
        if let Some(at) = window.find("active-preset") {
            left(window, at);
        }
    });
}
/// A window without room for the arrow has the menu at the button itself.
pub(super) fn save(s: &mut State) {
    editor(s);
    press(s, |window| {
        if let Some(at) = window.find("save-menu") {
            left(window, at);
        } else if let Some(at) = window.find("save") {
            right(window, at);
        }
    });
}
pub(super) fn card(s: &mut State) {
    editor(s);
    let key = format!("node-{}", plugin(s));
    press(s, |window| {
        if let Some(at) = top(window, &key) {
            right(window, at);
        }
    });
}
/// The heading has all of the name that the card has no room for.
pub(super) fn card_long(s: &mut State) {
    editor(s);
    let id = plugin(s);
    let mut graph = s.editor.graph.clone();
    if let Some(node) = graph.nodes.iter_mut().find(|n| n.id == id) {
        node.name = "Vocals - main hall, noise gate and compressor for two microphones".into();
    }
    s.editor.load(graph);
    s.sync_graph();
    press(s, |window| {
        if let Some(at) = top(window, &format!("node-{id}")) {
            right(window, at);
        }
    });
}
pub(super) fn canvas(s: &mut State) {
    editor(s);
    press(s, on_canvas);
}
fn on_canvas(window: &mut Window) {
    if let Some(at) = top(window, "blank") {
        right(window, at);
    }
}
/// The menu of the canvas with the plug-ins beside it.
pub(super) fn plugins(s: &mut State) {
    editor(s);
    press(s, |window| {
        on_canvas(window);
        window.frame(0.4);
        if let Some(at) = window.find("menu-more-2") {
            left(window, at);
        }
    });
}
/// Only a window without room for both flags has this menu. In a wider one the
/// scene shows the two flags themselves.
pub(super) fn review(s: &mut State) {
    window::clipped(s);
    press(s, |window| {
        if let Some(at) = window.find("strip-review") {
            left(window, at);
        }
    });
}
/// Only a window without room for the card has this, and none for both of its buttons in
/// the strip either. In a wider one the scene shows the card.
pub(super) fn guide(s: &mut State) {
    guide::add_error(s);
    press(s, |window| {
        if let Some(at) = window.find("guide-menu") {
            left(window, at);
        }
    });
}
/// With the menu key, which also brings the row into a low sidebar.
pub(super) fn library(s: &mut State) {
    editor(s);
    press(s, |window| {
        window.update(|s, tx| s.steady.tab_to(tx, "plugin-0", true));
        window.frame(0.016);
        window.key(KeyEvent {
            key: Key::ContextMenu,
            mods: Mods::default(),
        });
    });
}
/// The sidebar is closed, because a cable that is drawn very small has no menu.
pub(super) fn cable(s: &mut State) {
    editor(s);
    s.sidebar = false;
    let input = s.editor.graph.nodes.iter().find(|n| n.kind == Kind::Input);
    let input = input.unwrap().id.clone();
    let key = State::cable_key(&input, &plugin(s));
    press(s, |window| {
        if let Some(at) = window.find(&key) {
            right(window, at);
        }
    });
}
