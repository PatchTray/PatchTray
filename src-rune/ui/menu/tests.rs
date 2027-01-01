//! The menus as `popup` draws them, in a window with no engine or device.
use super::popup::HEAD;
use super::*;
use crate::ui::heard::{audit, hear, heard};
use crate::ui::{linear, view};
use rune::rune_a11y::{common_filter, A11yTree, Toggled};
use rune::{App, AppSpec, ElementInfo, Env, Key, KeyEvent, Mods, PopupEntry, Runtime};

const SIZES: [(f32, f32); 3] = [(533., 400.), (860., 560.), (1280., 768.)];

fn scaled(scene: &str, (w, h): (f32, f32), scale: f32) -> Runtime<State> {
    let mut scenes = crate::scenes::SCENES.iter();
    let (_, scene) = scenes.find(|(name, _)| *name == scene).expect("a scene");
    let spec = AppSpec {
        poll: Some(State::poll),
        on_key: Some(State::key_down),
        ..AppSpec::new("PatchTray menu tests", (w, h), State::default, view)
    };
    let app = wire(App::new(spec)).init(move || {
        let mut s = State::default();
        scene(&mut s);
        s
    });
    let mut rt = app.headless_runtime((w, h), Env::new(true, scale));
    rt.window_focus(true);
    rt.frame(0.);
    settle(&mut rt);
    rt
}
fn window(scene: &str, w: f32, h: f32) -> Runtime<State> {
    scaled(scene, (w, h), 1.)
}
/// Past every transition, and past the time that makes two clicks a pair.
fn settle(rt: &mut Runtime<State>) {
    for _ in 0..3 {
        rt.frame(0.4);
    }
}
fn find(rt: &Runtime<State>, key: &str) -> Option<ElementInfo> {
    let mut all = rt.elements().into_iter().filter(|e| !e.exiting);
    all.find(|e| e.key.as_deref() == Some(key))
}
#[track_caller]
fn get(rt: &Runtime<State>, key: &str) -> ElementInfo {
    find(rt, key).unwrap_or_else(|| panic!("no '{key}'"))
}
fn is_open(rt: &Runtime<State>) -> bool {
    find(rt, "menu").is_some()
}
fn focused(rt: &Runtime<State>) -> Option<String> {
    let mut all = rt.elements().into_iter();
    all.find(|e| e.focused).and_then(|e| e.key)
}
#[track_caller]
fn at(rt: &Runtime<State>, key: &str) {
    assert_eq!(focused(rt).as_deref(), Some(key));
}
fn focus(rt: &mut Runtime<State>, key: &str) {
    let key = key.to_owned();
    rt.update(move |s, tx| s.steady.tab_to(tx, key, true));
    rt.frame(0.016);
}
fn stroke_with(rt: &mut Runtime<State>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    rt.frame(0.016);
}
fn stroke(rt: &mut Runtime<State>, key: Key) {
    stroke_with(rt, key, Mods::default());
}
fn letter(rt: &mut Runtime<State>, letter: &str) {
    stroke(rt, Key::Text(letter.into()));
}
fn click(rt: &mut Runtime<State>, (x, y): (f32, f32)) {
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.016);
}
fn right_click(rt: &mut Runtime<State>, (x, y): (f32, f32)) {
    rt.pointer_move(x, y);
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(0.016);
}
fn middle([x, y, w, h]: [f32; 4]) -> (f32, f32) {
    (x + w / 2., y + h / 2.)
}
fn card_of(rt: &Runtime<State>, kind: Kind) -> String {
    let mut nodes = rt.state.editor.graph.nodes.iter();
    nodes.find(|n| n.kind == kind).expect("a card").id.clone()
}
/// Opens the menu of an element: with the right button, clear of the controls
/// on a card.
fn open(rt: &mut Runtime<State>, key: &str) {
    let [x, y, w, h] = get(rt, key).rect;
    let place = match key {
        "blank" => (x + w / 2., y + 8.),
        _ if key.starts_with("node-") => (x + w / 2., y + 8.),
        _ => (x + w / 2., y + h / 2.),
    };
    right_click(rt, place);
    assert!(is_open(rt), "{key}");
}
/// Each menu of this file, by the scene and the element it belongs to.
fn each(mut check: impl FnMut(&mut Runtime<State>, &str)) {
    for (w, h) in [(860., 560.), (1280., 768.)] {
        let cards = [Kind::Input, Kind::Plugin, Kind::Output];
        for (scene, what) in [("editor", "board"), ("editor", "library")] {
            let mut rt = window(scene, w, h);
            open(&mut rt, if what == "board" { "blank" } else { "plugin-0" });
            check(&mut rt, what);
        }
        for kind in cards {
            let mut rt = window("editor", w, h);
            let key = format!("node-{}", card_of(&rt, kind));
            open(&mut rt, &key);
            check(&mut rt, &format!("{kind:?}"));
        }
        let mut rt = window("editor", w, h);
        let c = rt.state.editor.graph.connections[0].clone();
        open(&mut rt, &State::cable_key(&c.source, &c.target));
        check(&mut rt, "cable");
    }
}
/// Opens the board's or a card's menu at a point, whatever lies there.
fn put(rt: &mut Runtime<State>, card: Option<Kind>, at: (f32, f32)) {
    let id = card.map(|kind| card_of(rt, kind));
    rt.update(move |s, tx| {
        let menu = match id.and_then(|id| s.editor.graph.node(&id)) {
            Some(n) => node_menu(s, n),
            None => canvas_menu(s),
        };
        tx.popup_menu(menu, at, |_: &mut State, _, _| {});
    });
    rt.frame(0.016);
    rt.frame(0.016);
}
fn ids(menu: &PopupMenu) -> Vec<&str> {
    let ids = menu.entries().iter().map(|entry| match entry {
        PopupEntry::Item(item) => item.id(),
        PopupEntry::Submenu { title, .. } => title,
        _ => "-",
    });
    ids.collect()
}

// ---- What is in them ----

#[test]
fn the_menus_have_the_commands_of_the_old_app_and_their_shortcuts() {
    let mut s = State::default();
    (crate::scenes::SCENES.iter())
        .find(|(name, _)| *name == "editor")
        .unwrap()
        .1(&mut s);
    let kind = |s: &State, kind| {
        let mut nodes = s.editor.graph.nodes.iter();
        node_menu(s, nodes.find(|n| n.kind == kind).unwrap())
    };
    let plugin = kind(&s, Kind::Plugin);
    assert_eq!(
        ids(&plugin).join(" "),
        "menu-head inspect editor pages learn reload - bypass mute - \
         cut copy duplicate - connect rename - block - remove"
    );
    for (id, hint) in [
        ("editor", "Ctrl+Shift+E"),
        ("pages", "Ctrl+E"),
        ("bypass", "Ctrl+B"),
        ("mute", "Ctrl+Shift+M"),
        ("cut", "Ctrl+X"),
        ("copy", "Ctrl+C"),
        ("duplicate", "Ctrl+D"),
        ("connect", "Ctrl+L"),
        ("rename", "F2"),
        ("remove", "Delete"),
    ] {
        let item = plugin.find(id).unwrap();
        assert_eq!(item.badge_text(), Some(hint), "{id}");
        assert_eq!(item.is_destructive(), id == "remove", "{id}");
    }
    assert_eq!(
        ids(&kind(&s, Kind::Input)).join(" "),
        "menu-head inspect connect rename devices - remove"
    );
    assert_eq!(
        ids(&kind(&s, Kind::Output)).join(" "),
        "menu-head inspect rename devices - remove"
    );
    let board = canvas_menu(&s);
    assert_eq!(
        ids(&board).join(" "),
        "menu-head insert Add plug-in paste - input output midi - \
         fit zoom minimap arrange - panic devices - clear"
    );
    assert!(board.find("clear").unwrap().is_destructive());
    assert_eq!(board.find("paste").unwrap().badge_text(), Some("Ctrl+V"));
    assert!(!board.find("paste").unwrap().is_enabled());
    assert_eq!(
        board.find("plugin-0").unwrap().title(),
        "Compressor (Studio)"
    );

    // The user's own shortcuts, and none where there is none.
    let own = shortcuts::bindings(&s.settings, Command::Paste).remove(0);
    let keys = &mut s.settings.keybindings;
    keys.insert("copy".into(), vec![own]);
    keys.insert("paste".into(), Vec::new());
    let copy = kind(&s, Kind::Plugin);
    assert_eq!(copy.find("copy").unwrap().badge_text(), Some("Ctrl+V"));
    let paste = canvas_menu(&s);
    assert_eq!(paste.find("paste").unwrap().badge_text(), None);
}

#[test]
fn what_the_old_menus_had_works_again() {
    // Cutting takes only the card the menu is on.
    let mut rt = window("editor", 1280., 768.);
    let id = card_of(&rt, Kind::Plugin);
    open(&mut rt, &format!("node-{id}"));
    let cut = middle(get(&rt, "menu-cut").rect);
    click(&mut rt, cut);
    settle(&mut rt);
    assert!(rt.state.editor.graph.node(&id).is_none());
    let clip = rt.state.clipboard.as_ref().expect("cut plug-ins");
    assert_eq!(clip.nodes.len(), 1);

    // It can now be pasted, which the menu of the board did not offer before.
    open(&mut rt, "blank");
    let paste = middle(get(&rt, "menu-paste").rect);
    click(&mut rt, paste);
    settle(&mut rt);
    let nodes = &rt.state.editor.graph.nodes;
    assert_eq!(nodes.iter().filter(|n| n.kind == Kind::Plugin).count(), 1);

    // The view.
    rt.update(|s, _| s.editor.zoom(1.3));
    rt.frame(0.016);
    open(&mut rt, "blank");
    let zoom = middle(get(&rt, "menu-zoom").rect);
    click(&mut rt, zoom);
    assert!((rt.state.editor.resolved().zoom - 1.).abs() < 0.001);
    for on in [true, false] {
        open(&mut rt, "blank");
        assert_eq!(rt.state.minimap, !on);
        let minimap = middle(get(&rt, "menu-minimap").rect);
        click(&mut rt, minimap);
        assert_eq!(rt.state.minimap, on);
    }

    // An unsaved patch is asked about first.
    assert!(rt.state.editor.dirty);
    open(&mut rt, "blank");
    let clear = middle(get(&rt, "menu-clear").rect);
    click(&mut rt, clear);
    assert_eq!(rt.state.dialog, Dialog::Discard);

    // A blocked plug-in is reviewed. One that is not can be blocked.
    let mut rt = window("editor", 1280., 768.);
    let id = card_of(&rt, Kind::Plugin);
    let path = rt.state.editor.graph.node(&id).unwrap().path.clone();
    rt.update(move |s, _| {
        s.files.quarantine = vec![crate::plugin_probe::PluginQuarantineRecord {
            path,
            fingerprint: String::new(),
            probe_status: "blocked".into(),
            stage: "load".into(),
            reason: "Blocked by you.".into(),
            updated_at_ms: 0,
            manual: true,
        }];
    });
    rt.frame(0.016);
    open(&mut rt, &format!("node-{id}"));
    let block = get(&rt, "menu-block");
    assert_eq!(block.label.as_deref(), Some("Review blocked plug-ins…"));
    click(&mut rt, middle(block.rect));
    assert_eq!(rt.state.dialog, Dialog::Quarantine);
}

#[test]
fn a_plug_in_from_the_submenu_lands_where_the_menu_was_opened() {
    let mut rt = window("editor", 1280., 768.);
    let [x, y, w, h] = get(&rt, "blank").rect;
    let place = (x + w * 0.3, y + h - 90.);
    right_click(&mut rt, place);
    let branch = middle(get(&rt, "menu-more-2").rect);
    click(&mut rt, branch);
    rt.frame(0.016);
    let row = get(&rt, "menu-plugin-2");
    assert_eq!(row.label.as_deref(), Some("Echo (Studio)"));
    let camera = rt.state.editor.resolved();
    let before = rt.state.editor.graph.nodes.len();
    click(&mut rt, middle(row.rect));
    settle(&mut rt);
    assert!(!is_open(&rt));
    let nodes = &rt.state.editor.graph.nodes;
    assert_eq!(nodes.len(), before + 1, "{}", rt.state.message);
    let added = nodes.last().unwrap();
    assert_eq!(added.name, "Echo");
    // Its card is around the point, as after a drop from the library.
    let mut other = window("editor", 1280., 768.);
    let point = (place.0 - x, place.1 - y);
    other.update(move |s, _| {
        let plugin = s.files.plugins[2].clone();
        s.drop_effect(&plugin, Some(point), None);
    });
    let dropped = other.state.editor.graph.nodes.last().unwrap();
    assert_eq!((added.x, added.y), (dropped.x, dropped.y));
    let (px, py) = camera.project(added.x, added.y);
    assert!((px - point.0).abs() < 260. && (py - point.1).abs() < 200.);
}

// ---- Keys ----

#[test]
fn the_menu_key_and_shift_f10_open_it_at_the_focused_element() {
    let shift = Mods {
        shift: true,
        ..Mods::default()
    };
    for (key, mods) in [
        (Key::ContextMenu, Mods::default()),
        (Key::Function(10), shift),
    ] {
        for (w, h) in [(860., 560.), (1280., 768.)] {
            let mut rt = window("editor", w, h);
            let card = format!("node-{}", card_of(&rt, Kind::Input));
            for (on, first) in [(&card[..], "menu-inspect"), ("plugin-0", "menu-insert")] {
                focus(&mut rt, on);
                at(&rt, on);
                stroke_with(&mut rt, key.clone(), mods);
                assert!(is_open(&rt), "{key:?} on {on}");
                at(&rt, first);
                assert!(get(&rt, first).focus_visible, "{key:?} on {on}");
                // Below the element or above it, from its left edge on.
                let ([x, y, _, eh], [mx, my, _, mh]) = (get(&rt, on).rect, get(&rt, "menu").rect);
                assert!((mx - x).abs() < 1., "{on}: {mx} for {x}");
                let below = (my - (y + eh)).abs() < 1.;
                let lifted = my < y + eh && my + mh <= h - 7.;
                assert!(below || lifted, "{on}: {my} for {y}");
                stroke(&mut rt, Key::Escape);
                assert!(!is_open(&rt));
                at(&rt, on);
                assert!(get(&rt, on).focus_visible);
            }
        }
    }
}

#[test]
fn the_keys_move_through_the_items_and_wrap() {
    let mut rt = window("editor", 1280., 768.);
    let card = format!("node-{}", card_of(&rt, Kind::Plugin));
    focus(&mut rt, &card);
    stroke(&mut rt, Key::ContextMenu);
    at(&rt, "menu-inspect");
    for (key, item) in [
        (Key::Down, "menu-editor"),
        (Key::Down, "menu-pages"),
        (Key::Up, "menu-editor"),
        (Key::Home, "menu-inspect"),
        (Key::Up, "menu-remove"),
        (Key::Down, "menu-inspect"),
        (Key::End, "menu-remove"),
    ] {
        stroke(&mut rt, key.clone());
        assert_eq!(focused(&rt).as_deref(), Some(item), "{key:?}");
    }
    // The first letter, and again for the next item with it.
    letter(&mut rt, "m");
    at(&rt, "menu-learn");
    settle(&mut rt);
    letter(&mut rt, "m");
    at(&rt, "menu-mute");
    settle(&mut rt);
    letter(&mut rt, "m");
    at(&rt, "menu-learn");
    // Nothing starts with it.
    settle(&mut rt);
    letter(&mut rt, "z");
    at(&rt, "menu-learn");
    assert!(is_open(&rt));
}

#[test]
fn a_menu_the_pointer_opened_shows_no_choice_before_a_key_or_the_pointer_does() {
    let mut rt = window("editor", 1280., 768.);
    let card = format!("node-{}", card_of(&rt, Kind::Plugin));
    open(&mut rt, &card);
    let lit = |rt: &Runtime<State>, key: &str| get(rt, key).focus_visible;
    assert!(!lit(&rt, "menu-inspect"));
    // Enter has nothing to choose.
    stroke(&mut rt, Key::Enter);
    assert!(is_open(&rt));
    stroke(&mut rt, Key::Down);
    at(&rt, "menu-inspect");
    assert!(lit(&rt, "menu-inspect"));
}

#[test]
fn enter_and_space_choose_and_focus_returns_to_the_element() {
    for key in [Key::Enter, Key::Text(" ".into())] {
        let mut rt = window("editor", 1280., 768.);
        let id = card_of(&rt, Kind::Plugin);
        let card = format!("node-{id}");
        focus(&mut rt, &card);
        stroke(&mut rt, Key::ContextMenu);
        // Block is the other one, near the end. After it comes the first again.
        for next in ["menu-bypass", "menu-block", "menu-bypass"] {
            letter(&mut rt, "b");
            at(&rt, next);
            settle(&mut rt);
        }
        stroke(&mut rt, key.clone());
        settle(&mut rt);
        assert!(!is_open(&rt));
        assert!(rt.state.editor.graph.node(&id).unwrap().bypassed, "{key:?}");
        at(&rt, &card);
    }
    // A command can put it elsewhere.
    let mut rt = window("editor", 1280., 768.);
    focus(&mut rt, "plugin-0");
    put(&mut rt, None, (600., 200.));
    stroke(&mut rt, Key::Escape);
    at(&rt, "plugin-0");
    open(&mut rt, "blank");
    let find = middle(get(&rt, "menu-insert").rect);
    click(&mut rt, find);
    settle(&mut rt);
    at(&rt, "field-plugins");
}

#[test]
fn escape_and_tab_close_it_and_do_nothing_else() {
    let back = Mods {
        shift: true,
        ..Mods::default()
    };
    for (key, mods) in [
        (Key::Escape, Mods::default()),
        (Key::Tab, Mods::default()),
        (Key::Tab, back),
    ] {
        let mut rt = window("editor", 1280., 768.);
        let id = card_of(&rt, Kind::Plugin);
        let card = format!("node-{id}");
        rt.update(move |s, _| s.select(&id, false));
        rt.frame(0.016);
        focus(&mut rt, &card);
        let chosen = rt.state.editor.selected.clone();
        stroke(&mut rt, Key::ContextMenu);
        stroke_with(&mut rt, key.clone(), mods);
        assert!(!is_open(&rt), "{key:?}");
        at(&rt, &card);
        assert_eq!(rt.state.editor.selected, chosen, "{key:?}");
    }
}

#[test]
fn no_key_reaches_the_window_behind_an_open_menu() {
    let mut rt = window("editor", 1280., 768.);
    let id = card_of(&rt, Kind::Plugin);
    let select = id.clone();
    rt.update(move |s, _| s.select(&select, false));
    rt.frame(0.016);
    focus(&mut rt, &format!("node-{id}"));
    stroke(&mut rt, Key::ContextMenu);
    let (graph, panel) = (rt.state.editor.graph.clone(), rt.state.panel);
    let camera = rt.state.editor.resolved();
    let ctrl = Mods {
        cmd: true,
        ctrl: true,
        ..Mods::default()
    };
    let plain = Mods::default();
    for (key, mods) in [
        (Key::Delete, plain),
        (Key::Backspace, plain),
        (Key::Insert, plain),
        (Key::Left, plain),
        (Key::Right, plain),
        (Key::Function(1), plain),
        (Key::Function(2), plain),
        (Key::Function(6), plain),
        (Key::ContextMenu, plain),
        (Key::Command('d'), ctrl),
        (Key::Command('x'), ctrl),
        (Key::Command('v'), ctrl),
        (Key::Command('b'), ctrl),
        (Key::Command('0'), ctrl),
        (Key::Command('a'), ctrl),
    ] {
        stroke_with(&mut rt, key.clone(), mods);
        rt.frame(0.016);
        assert!(is_open(&rt), "{key:?}");
        at(&rt, "menu-inspect");
        let s = &rt.state;
        assert_eq!(s.dialog, Dialog::None, "{key:?}");
        assert_eq!(s.editor.graph, graph, "{key:?}");
        assert_eq!(s.panel, panel, "{key:?}");
        let now = s.editor.resolved();
        assert_eq!((now.x, now.y, now.zoom), (camera.x, camera.y, camera.zoom));
    }
}

#[test]
fn the_arrows_open_and_close_the_submenu() {
    let mut rt = window("editor", 1280., 768.);
    focus(&mut rt, "plugin-0");
    let show = |rt: &mut Runtime<State>| {
        put(rt, None, (500., 200.));
        letter(rt, "a");
        at(rt, "menu-more-2");
        assert!(find(rt, "menu-sub").is_none());
    };
    show(&mut rt);
    for enter in [Key::Right, Key::Enter, Key::Text(" ".into())] {
        stroke(&mut rt, enter.clone());
        rt.frame(0.016);
        assert!(find(&rt, "menu-sub").is_some(), "{enter:?}");
        at(&rt, "menu-plugin-0");
        stroke(&mut rt, Key::Down);
        at(&rt, "menu-plugin-1");
        stroke(&mut rt, Key::End);
        at(&rt, "menu-plugin-9");
        stroke(&mut rt, Key::Down);
        at(&rt, "menu-plugin-0");
        settle(&mut rt);
        letter(&mut rt, "g");
        at(&rt, "menu-plugin-4");
        for leave in [Key::Left, Key::Escape] {
            stroke(&mut rt, leave.clone());
            assert!(find(&rt, "menu-sub").is_none(), "{leave:?}");
            assert!(is_open(&rt), "{leave:?}");
            at(&rt, "menu-more-2");
            stroke(&mut rt, Key::Right);
            rt.frame(0.016);
            at(&rt, "menu-plugin-0");
        }
        stroke(&mut rt, Key::Left);
    }
    // Tab closes all of it, and a choice does as well.
    stroke(&mut rt, Key::Right);
    rt.frame(0.016);
    stroke(&mut rt, Key::Tab);
    assert!(!is_open(&rt) && find(&rt, "menu-sub").is_none());
    at(&rt, "plugin-0");
}

#[test]
fn the_pointer_opens_the_submenu_by_resting_and_can_cross_other_lines() {
    let mut rt = window("editor", 1280., 768.);
    put(&mut rt, None, (400., 200.));
    let line = |rt: &Runtime<State>, key: &str| middle(get(rt, key).rect);
    let (x, y) = line(&rt, "menu-more-2");
    rt.pointer_move(x, y);
    rt.frame(0.05);
    assert!(find(&rt, "menu-sub").is_none());
    for _ in 0..12 {
        rt.frame(0.03);
    }
    assert!(find(&rt, "menu-sub").is_some());
    // Passing over the next line on the way does not close it.
    let (x, y) = line(&rt, "menu-paste");
    rt.pointer_move(x, y);
    rt.frame(0.1);
    let (x, y) = line(&rt, "menu-plugin-3");
    rt.pointer_move(x, y);
    settle(&mut rt);
    assert!(find(&rt, "menu-sub").is_some());
    at(&rt, "menu-plugin-3");
    // Resting on another line does.
    let (x, y) = line(&rt, "menu-output");
    rt.pointer_move(x, y);
    settle(&mut rt);
    assert!(find(&rt, "menu-sub").is_none());
    assert!(is_open(&rt));
}

#[test]
fn an_unavailable_item_can_be_reached_says_so_and_does_nothing() {
    let mut rt = window("editor", 1280., 768.);
    let id = card_of(&rt, Kind::Input);
    let graph = rt.state.editor.graph.clone();
    focus(&mut rt, &format!("node-{id}"));
    stroke(&mut rt, Key::ContextMenu);
    stroke(&mut rt, Key::End);
    at(&rt, "menu-remove");
    let tree = A11yTree::new(rt.accessibility_tree(), true);
    let node = named(&tree.root(), "menu-remove").expect("an item");
    assert!(node.is_disabled());
    for key in [Key::Enter, Key::Text(" ".into())] {
        stroke(&mut rt, key.clone());
        assert!(is_open(&rt), "{key:?}");
    }
    let line = middle(get(&rt, "menu-remove").rect);
    click(&mut rt, line);
    settle(&mut rt);
    assert!(is_open(&rt));
    assert_eq!(rt.state.editor.graph, graph);
}

// ---- What a screen reader gets ----

fn named<'a>(
    node: &rune::rune_a11y::NodeRef<'a>,
    key: &str,
) -> Option<rune::rune_a11y::NodeRef<'a>> {
    if node.author_id() == Some(key) {
        return Some(*node);
    }
    node.filtered_children(common_filter)
        .find_map(|child| named(&child, key))
}

#[test]
fn a_screen_reader_gets_menus_with_named_items_and_their_states() {
    each(|rt, what| {
        assert_eq!(audit(rt), [""; 0], "{what}");
        let menu = hear(rt, "menu");
        assert_eq!(menu.kind, "Menu", "{what}");
        assert!(!menu.name.is_empty(), "{what}");
        let tree = A11yTree::new(rt.accessibility_tree(), true);
        let root = named(&tree.root(), "menu").unwrap();
        let request = rt.popup_menu().unwrap();
        let mut said = 0;
        for entry in request.entries() {
            let PopupEntry::Item(item) = entry else {
                continue;
            };
            if item.id() == HEAD {
                assert_eq!(menu.name, sentence(item.title()));
                continue;
            }
            said += 1;
            let key = format!("menu-{}", item.id());
            let line = hear(rt, &key);
            let switch = matches!(item.id(), "inspect" | "bypass" | "mute" | "minimap");
            assert_eq!(line.kind, if switch { "CheckBox" } else { "MenuItem" });
            assert_eq!(line.name, item.title(), "{what}");
            assert_eq!(line.shortcut, item.badge_text().unwrap_or_default());
            assert!(line.focusable, "{what} {key}");
            let node = named(&root, &key).expect("in its menu");
            assert_eq!(node.is_disabled(), !item.is_enabled(), "{what} {key}");
            let state = switch.then_some(if item.is_checked() {
                Toggled::True
            } else {
                Toggled::False
            });
            assert_eq!(node.toggled(), state, "{what} {key}");
        }
        assert!(said > 1, "{what}");
        // The first line has the focus, and says so to a window that has it.
        let key = focused(rt).expect("a focus");
        let first = named(&root, &key).expect("a line of the menu");
        assert!(first.is_focused(), "{what}");
        assert_eq!(first.author_id(), Some(&*key), "{what}");
    });
    // A plug-in's card says what it is to the menu.
    let mut rt = window("editor", 1280., 768.);
    let id = card_of(&rt, Kind::Plugin);
    open(&mut rt, &format!("node-{id}"));
    assert_eq!(hear(&rt, "menu").name, "Compressor");
}

#[test]
fn a_screen_reader_gets_the_submenu_inside_the_menu() {
    let mut rt = window("editor", 1280., 768.);
    put(&mut rt, None, (400., 200.));
    letter(&mut rt, "a");
    let state = |rt: &Runtime<State>| {
        let tree = A11yTree::new(rt.accessibility_tree(), true);
        let branch = named(&tree.root(), "menu-more-2").unwrap();
        let sub = named(&tree.root(), "menu").and_then(|m| named(&m, "menu-sub"));
        (branch.data().is_expanded(), sub.is_some())
    };
    assert_eq!(state(&rt), (Some(false), false));
    assert_eq!(hear(&rt, "menu-more-2").kind, "MenuItem");
    stroke(&mut rt, Key::Right);
    rt.frame(0.016);
    assert_eq!(state(&rt), (Some(true), true));
    assert_eq!(audit(&rt), [""; 0]);
    let sub = hear(&rt, "menu-sub");
    assert_eq!((sub.kind, &*sub.name), ("Menu", "Add plug-in"));
    let items = heard(&rt);
    let items = items.iter().filter(|h| h.key.starts_with("menu-plugin-"));
    assert_eq!(items.count(), rt.state.files.plugins.len());
}

// ---- Where it is ----

/// Whole in the window, with nothing on it cut that does not scroll.
#[track_caller]
fn assert_placed(rt: &mut Runtime<State>, key: &str, (w, h): (f32, f32), case: &str) {
    let [x, y, mw, mh] = get(rt, key).rect;
    let fits = x >= 7.9 && y >= 7.9 && x + mw <= w - 7.9 && y + mh <= h - 7.9;
    assert!(fits, "{case}: {key} {:?} in {w} x {h}", [x, y, mw, mh]);
    let path = format!("{}/", get(rt, key).path);
    let mut lines = rt.elements();
    lines.retain(|e| e.path.starts_with(&path));
    for text in lines.iter().filter(|e| e.text.is_some()) {
        assert!(!text.text_cut, "{case}: {:?} is cut", text.text);
    }
    lines.retain(|e| e.role.starts_with("menuitem"));
    assert!(!lines.is_empty(), "{case}");
    let cut = lines.iter().any(|l| l.visible[3] < l.rect[3] - 0.5);
    if cut {
        // It ends within a line, which tells that there are more.
        let shown = lines.iter().map(|l| l.visible[3] / l.rect[3]);
        let part = shown.filter(|part| *part > 0.01 && *part < 0.99).count();
        assert!(part > 0, "{case}: nothing shows that {key} scrolls");
        stroke(rt, Key::Home);
    }
    for mut line in lines {
        let name = line.key.clone().unwrap();
        assert!(line.rect[3] >= 24., "{case}: {name} {:?}", line.rect);
        if cut {
            // One that is scrolled away comes into view with the arrow keys.
            rt.frame(0.4);
            line = get(rt, &name);
            assert!(line.focused, "{case}: {name}, but {:?}", focused(rt));
        }
        let hidden = line.rect[3] - line.visible[3];
        assert!(hidden.abs() < 1., "{case}: {name} hides {hidden}");
        let inside = line.rect[1] >= y && line.rect[1] + line.rect[3] <= y + mh;
        assert!(inside, "{case}: {name} at {:?}", line.rect);
        if cut {
            stroke(rt, Key::Down);
        }
    }
}

/// Each menu from the corners and the middle of each window.
fn from_every_corner(scale: f32, interface: u32) {
    for size in SIZES {
        let mut rt = scaled("editor", size, scale);
        rt.update(move |s, _| {
            s.settings.preferences.ui_scale = interface;
            s.files.plugins[1].name = "Something with quite a long name".into();
        });
        settle(&mut rt);
        assert_eq!(rt.zoom(), interface as f32 / 100.);
        // A larger interface leaves fewer of its own points.
        let (w, h) = rt.viewport();
        for card in [None, Some(Kind::Plugin), Some(Kind::Output)] {
            for (cx, cy) in [(0., 0.), (1., 0.), (0., 1.), (1., 1.), (0.5, 0.5)] {
                let point = (cx * w, cy * h);
                let case = format!("{card:?} at {point:?}");
                put(&mut rt, card, point);
                let [x, y, mw, mh] = get(&rt, "menu").rect;
                assert_placed(&mut rt, "menu", (w, h), &case);
                // At the pointer or, without room beside it, over it.
                let near = |from: f32, len: f32, at: f32, room: f32| {
                    let at = at.min(room - 8.).max(8.);
                    from <= at + 1. && from + len >= at - 1.
                };
                assert!(near(x, mw, point.0, w), "{case}: {x} + {mw}");
                assert!(near(y, mh, point.1, h), "{case}: {y} + {mh}");
                if point.0 + mw + 8. <= w {
                    assert!((x - point.0.max(8.)).abs() < 1., "{case}: {x}");
                }
                if point.1 + mh + 8. <= h {
                    assert!((y - point.1.max(8.)).abs() < 1., "{case}: {y}");
                }
                if card.is_none() {
                    focus(&mut rt, "menu-more-2");
                    stroke(&mut rt, Key::Right);
                    rt.frame(0.016);
                    assert_placed(&mut rt, "menu-sub", (w, h), &case);
                    let [x, _, mw, _] = get(&rt, "menu").rect;
                    let [sx, _, sw, _] = get(&rt, "menu-sub").rect;
                    let beside = sx >= x + mw - 1. || sx + sw <= x + 1.;
                    let room = (w - x - mw).max(x) - 8.;
                    assert!(beside || room < sw, "{case}: {sx} + {sw} on {x} + {mw}");
                    stroke(&mut rt, Key::Escape);
                }
                stroke(&mut rt, Key::Escape);
                assert!(!is_open(&rt), "{case}");
            }
        }
    }
}
#[test]
fn it_is_whole_in_the_window_from_every_corner_at_every_size() {
    from_every_corner(1., 100);
}
#[test]
fn it_is_whole_in_the_window_on_a_display_at_150_percent() {
    from_every_corner(1.5, 100);
}
#[test]
fn it_is_whole_in_the_window_with_an_interface_at_150_percent() {
    from_every_corner(1., 150);
}
// ---- How it goes ----

#[test]
fn a_press_outside_closes_it_and_presses_nothing() {
    let mut rt = window("editor", 1280., 768.);
    let id = card_of(&rt, Kind::Plugin);
    let on = [
        format!("bypass-{id}"),
        format!("node-{id}"),
        "blank".into(),
        "plugin-3".into(),
        "stop".into(),
        "close".into(),
        "add-output".into(),
    ];
    let mut tried = 0;
    for key in on {
        let Some(target) = find(&rt, &key) else {
            continue;
        };
        tried += 1;
        focus(&mut rt, "plugin-0");
        put(&mut rt, None, (560., 60.));
        let menu = get(&rt, "menu").rect;
        let [x, y, w, h] = target.rect;
        // Somewhere on it that the menu leaves free.
        let free = |(px, py): &(f32, f32)| {
            let clear = |v: f32, from: f32, len: f32| v < from - 2. || v > from + len + 2.;
            clear(*px, menu[0], menu[2]) || clear(*py, menu[1], menu[3])
        };
        let spots = [0.5, 0.05, 0.95].into_iter();
        let spots = spots.flat_map(|a| [0.5, 0.05, 0.95].map(|b| (x + w * a, y + h * b)));
        let spot = spots.into_iter().find(free).expect("a free spot");
        let before = (
            rt.state.editor.graph.clone(),
            rt.state.editor.selected.clone(),
            rt.state.running(),
            rt.state.dialog,
        );
        click(&mut rt, spot);
        settle(&mut rt);
        assert!(!is_open(&rt), "{key}");
        let s = &rt.state;
        let after = (
            s.editor.graph.clone(),
            s.editor.selected.clone(),
            s.running(),
            s.dialog,
        );
        assert!(before == after, "{key} was pressed");
        at(&rt, "plugin-0");
        // The same press works once it is gone.
        if key.starts_with("bypass-") {
            click(&mut rt, spot);
            assert!(rt.state.editor.graph.node(&id).unwrap().bypassed);
            click(&mut rt, spot);
            settle(&mut rt);
        }
    }
    assert!(tried >= 4, "{tried}");
}

#[test]
fn a_drag_that_begins_outside_moves_nothing() {
    let mut rt = window("editor", 1280., 768.);
    let id = card_of(&rt, Kind::Output);
    let place = |rt: &Runtime<State>| {
        let n = rt.state.editor.graph.node(&id).unwrap();
        let c = rt.state.editor.resolved();
        (n.x, n.y, c.x, c.y)
    };
    let (x, y) = {
        let [x, y, w, _] = get(&rt, &format!("node-{id}")).rect;
        (x + w / 2., y + 8.)
    };
    let before = place(&rt);
    put(&mut rt, None, (380., 100.));
    rt.pointer_down(x, y);
    rt.frame(0.016);
    for step in 1..6 {
        rt.pointer_move(x + step as f32 * 10., y + 20.);
        rt.frame(0.016);
    }
    rt.pointer_up(x + 50., y + 20.);
    settle(&mut rt);
    assert!(!is_open(&rt));
    assert_eq!(place(&rt), before);
}

#[test]
fn another_menu_replaces_it() {
    let mut rt = window("editor", 1280., 768.);
    open(&mut rt, "blank");
    assert_eq!(hear(&rt, "menu").name, "Canvas controls");
    // One press closes the old one and opens the new one.
    let id = card_of(&rt, Kind::Output);
    let [x, y, w, _] = get(&rt, &format!("node-{id}")).rect;
    right_click(&mut rt, (x + w / 2., y + 8.));
    rt.frame(0.016);
    let name = rt.state.editor.graph.node(&id).unwrap().name.clone();
    assert_eq!(hear(&rt, "menu").name, sentence(&name));
    let menus = heard(&rt).into_iter().filter(|h| h.kind == "Menu");
    assert_eq!(menus.count(), 1);
    // And one that the app opens, with its own focus and no old submenu.
    put(&mut rt, None, (500., 200.));
    letter(&mut rt, "a");
    stroke(&mut rt, Key::Right);
    rt.frame(0.016);
    assert!(find(&rt, "menu-sub").is_some());
    put(&mut rt, Some(Kind::Plugin), (500., 200.));
    assert!(find(&rt, "menu-sub").is_none());
    at(&rt, "menu-inspect");
    stroke(&mut rt, Key::Escape);
    assert!(!is_open(&rt) && rt.state.menu.is_none());
}

#[test]
fn it_goes_with_the_focus_of_the_window_and_under_a_dialog() {
    let start = || {
        let mut rt = window("editor", 1280., 768.);
        focus(&mut rt, "plugin-0");
        put(&mut rt, None, (500., 200.));
        assert!(is_open(&rt));
        rt
    };
    let mut rt = start();
    rt.window_focus(false);
    rt.frame(0.016);
    assert!(!is_open(&rt) && rt.popup_menu().is_none());
    rt.window_focus(true);
    rt.frame(0.016);
    assert!(!is_open(&rt));

    type Cause = fn(&mut State);
    let causes: [(&str, Cause); 2] = [
        ("dialog", |s| s.open(Dialog::Devices)),
        ("replacing", |s| s.session.replacing = true),
    ];
    for (what, cause) in causes {
        let mut rt = start();
        rt.update(move |s, _| cause(s));
        rt.frame(0.016);
        rt.frame(0.016);
        assert!(!is_open(&rt), "{what}");
        assert!(rt.popup_menu().is_none(), "{what} left it waiting");
        assert!(rt.state.menu.is_none(), "{what}");
        // Nor does it come back.
        rt.update(|s, _| {
            s.dismiss();
            s.session.replacing = false;
        });
        settle(&mut rt);
        assert!(!is_open(&rt), "{what}");
        // One asked for while nothing can show it is not kept either.
        if what == "replacing" {
            rt.update(|s, _| s.session.replacing = true);
            rt.frame(0.016);
            put(&mut rt, None, (500., 200.));
            rt.update(|s, _| s.session.replacing = false);
            settle(&mut rt);
            assert!(!is_open(&rt) && rt.popup_menu().is_none());
        }
    }
}

#[test]
fn the_other_menus_of_the_window_pass_the_same_checks() {
    let mut seen = [0; 3];
    for scene in ["editor", "effect", "a list of values"] {
        let listed = scene == "a list of values";
        let mut rt = window(if listed { "editor" } else { scene }, 1280., 768.);
        if listed {
            // A plug-in with a control that has names for its values.
            rt.update(|s, _| {
                crate::pages::fixture::open(s, 10);
                s.dismiss();
                s.session.running = true;
                let id = s.pages.node.clone();
                s.select(&id, false);
                s.inspector = true;
                assert!(s.params.ingest(
                    24,
                    &serde_json::json!({
                        "schema_version": 1, "node_id": id, "plugin_generation": "5",
                        "catalog_revision": 1, "patches": [{ "id": 0,
                            "widgetType": "Dropdown", "discreteOptions": ["Low", "High"] }]
                    })
                    .to_string()
                ));
            });
            settle(&mut rt);
        }
        let mut tried = [0; 3];
        let kinds = ["active-preset", "value-", "knob-"];
        let keys = rt.elements().into_iter().filter(|e| e.focusable);
        let keys: Vec<_> = keys.filter_map(|e| e.key).collect();
        for key in keys {
            let Some(kind) = kinds.iter().position(|kind| key.starts_with(kind)) else {
                continue;
            };
            // A few of each kind, not all of the knobs.
            if tried[kind] == 3 {
                continue;
            }
            tried[kind] += 1;
            for secondary in [false, true] {
                let place = middle(get(&rt, &key).rect);
                if secondary {
                    right_click(&mut rt, place);
                } else {
                    click(&mut rt, place);
                }
                rt.frame(0.016);
                if !is_open(&rt) {
                    continue;
                }
                seen[kind] += 1;
                let case = format!("{key} in {scene}");
                assert_eq!(audit(&rt), [""; 0], "{case}");
                assert_eq!(hear(&rt, "menu").kind, "Menu", "{case}");
                // Some of these number their items.
                let keys = rt.elements().into_iter().filter_map(|e| e.key);
                let mut keys: Vec<_> = keys.filter(|k| k.starts_with("menu")).collect();
                let all = keys.len();
                keys.sort();
                keys.dedup();
                assert_eq!(keys.len(), all, "{case}: {keys:?}");
                assert_placed(&mut rt, "menu", (1280., 768.), &case);
                stroke(&mut rt, Key::Escape);
                assert!(!is_open(&rt), "{case}");
                at(&rt, &key);
            }
            settle(&mut rt);
        }
    }
    assert!(seen.iter().all(|n| *n > 0), "{seen:?}");
}
#[test]
fn a_text_field_has_its_menu_in_the_same_look_in_a_dialog_too() {
    for (scene, field) in [("editor", "field-plugins"), ("save", "field-name")] {
        let mut rt = window(scene, 1280., 768.);
        focus(&mut rt, field);
        let place = middle(get(&rt, field).rect);
        right_click(&mut rt, place);
        rt.frame(0.016);
        assert!(is_open(&rt), "{scene}");
        assert_eq!(audit(&rt), [""; 0], "{scene}");
        let menu = rt.popup_menu().unwrap();
        assert!(menu.entries().len() >= 3, "{scene}: {menu:?}");
        for item in ["cut", "copy", "paste"] {
            let said = hear(&rt, &format!("menu-{item}"));
            assert_eq!(said.kind, "MenuItem", "{scene}");
            assert!(!said.name.is_empty(), "{scene}: {item}");
        }
        stroke(&mut rt, Key::Escape);
        assert!(!is_open(&rt), "{scene}");
        at(&rt, field);
        assert_eq!(rt.state.dialog == Dialog::None, scene == "editor");
    }
}

// ---- What it acts on ----

#[test]
fn it_acts_on_what_it_was_opened_on_after_the_selection_changed() {
    for (w, h) in [(860., 560.), (1280., 768.)] {
        let mut rt = window("editor", w, h);
        let id = card_of(&rt, Kind::Plugin);
        let other = card_of(&rt, Kind::Input);
        open(&mut rt, &format!("node-{id}"));
        let elsewhere = other.clone();
        rt.update(move |s, _| {
            s.editor.clear_selection();
            s.select(&elsewhere, false);
        });
        rt.frame(0.016);
        assert_eq!(rt.state.editor.selected, [other]);
        let mute = middle(get(&rt, "menu-mute").rect);
        click(&mut rt, mute);
        settle(&mut rt);
        let graph = &rt.state.editor.graph;
        assert!(graph.node(&id).unwrap().muted);
        let muted = graph.nodes.iter().filter(|n| n.muted);
        assert_eq!(muted.count(), 1);
        assert_eq!(rt.state.editor.selected, [id.clone()]);

        // One whose card has gone does nothing.
        open(&mut rt, &format!("node-{id}"));
        rt.update(|s, _| s.command(Command::Undo));
        let gone = id.clone();
        rt.update(move |s, _| {
            let mut graph = s.editor.graph.clone();
            graph.remove(&gone);
            s.editor.commit(graph, false);
        });
        rt.frame(0.016);
        let graph = rt.state.editor.graph.clone();
        if is_open(&rt) {
            let remove = middle(get(&rt, "menu-remove").rect);
            click(&mut rt, remove);
            settle(&mut rt);
        }
        assert_eq!(rt.state.editor.graph, graph);
    }
}

#[test]
fn a_scan_that_changes_the_list_does_not_change_what_is_added() {
    let mut rt = window("editor", 1280., 768.);
    open(&mut rt, "blank");
    letter(&mut rt, "a");
    at(&rt, "menu-more-2");
    stroke(&mut rt, Key::Right);
    rt.frame(0.016);
    let before = rt.state.editor.graph.nodes.len();
    rt.update(|s, _| s.files.plugins.reverse());
    rt.frame(0.016);
    let row = get(&rt, "menu-plugin-0");
    assert_eq!(row.label.as_deref(), Some("Compressor (Studio)"));
    click(&mut rt, middle(row.rect));
    settle(&mut rt);
    let nodes = &rt.state.editor.graph.nodes;
    assert_eq!(nodes.len(), before + 1);
    assert_eq!(nodes.last().unwrap().name, "Compressor");
}

// ---- What it costs and how it looks ----

#[test]
fn nothing_is_there_without_a_menu_and_an_open_one_asks_for_no_frames() {
    let mut rt = window("editor", 1280., 768.);
    rt.update(|s, _| s.settings.preferences.native.still_cables = true);
    settle(&mut rt);
    let keys = |rt: &Runtime<State>| {
        let all = rt.elements().into_iter().filter_map(|e| e.key);
        all.filter(|key| key.starts_with("menu")).count()
    };
    assert_eq!(keys(&rt), 0);
    let resting = rt.next_wake();
    put(&mut rt, None, (500., 200.));
    settle(&mut rt);
    assert!(keys(&rt) > 10);
    assert!(!rt.animating());
    assert!(!rt.frame(0.016), "an open menu keeps drawing");
    let open = rt.next_wake();
    assert_eq!(open.is_none(), resting.is_none(), "{open:?} {resting:?}");
    stroke(&mut rt, Key::Escape);
    settle(&mut rt);
    assert_eq!(keys(&rt), 0);
    assert!(rt.state.menu.is_none());
}

fn contrast(a: Color, b: Color) -> f32 {
    let light = |c: Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[test]
fn every_text_of_a_menu_has_enough_contrast_lit_or_not() {
    // Black on the orange of the design, as the oracle for the measure.
    assert!((contrast(Color::BLACK, ORANGE) - 7.15).abs() < 0.1);
    assert_eq!(linear(255), 1.);
    // The line of an open submenu.
    assert!(contrast(MUTED, RAISED) >= 4.5 && contrast(INK, RAISED) >= 4.5);
    let mut worst = [f32::MAX; 3];
    for strong in [false, true] {
        let mut rt = window("editor", 1280., 768.);
        rt.update(move |s, _| s.contrast = strong);
        settle(&mut rt);
        for card in [None, Some(Kind::Plugin), Some(Kind::Output)] {
            put(&mut rt, card, (500., 60.));
            let menu = get(&rt, "menu");
            let edge = menu.border_color.expect("a border");
            assert_eq!(edge == MUTED, strong);
            let lines: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|e| e.role.starts_with("menuitem"))
                .collect();
            let all: Vec<_> = lines.iter().map(|e| e.key.clone().unwrap()).collect();
            for lit in &all {
                focus(&mut rt, lit);
                let texts = rt.elements().into_iter().filter(|e| e.text.is_some());
                for text in texts.filter(|e| e.path.starts_with(&menu.path)) {
                    let ink = text.text_color.expect("a colour");
                    let line = lines.iter().find(|l| {
                        let rest = text.path.strip_prefix(&l.path);
                        rest.is_some_and(|rest| rest.starts_with('/'))
                    });
                    let (floor, kind) = match line {
                        None => (crate::ui::SURFACE, 0),
                        Some(l) if l.key.as_ref() != Some(lit) => (BG, l.disabled as usize),
                        Some(l) if l.disabled => (RAISED, 1),
                        Some(_) => (ORANGE, 2),
                    };
                    let found = contrast(ink, floor);
                    worst[kind] = worst[kind].min(found);
                    assert!(found >= 4.5, "{:?} {found} on {lit}", text.text);
                    if kind == 2 {
                        assert_eq!(ink, Color::BLACK, "{:?}", text.text);
                    }
                }
            }
            stroke(&mut rt, Key::Escape);
        }
    }
    println!(
        "least contrast: text {}, unavailable {}, lit {}",
        worst[0], worst[1], worst[2]
    );
}

#[test]
fn only_the_lit_line_turns_black_when_the_keys_leave_the_pointer() {
    let mut rt = window("editor", 1280., 768.);
    put(&mut rt, Some(Kind::Plugin), (500., 60.));
    let ink = |rt: &Runtime<State>, key: &str| {
        let line = get(rt, key).path;
        let mut texts = rt.elements().into_iter().filter(|e| e.text.is_some());
        texts
            .find(|e| e.path.starts_with(&line))
            .and_then(|e| e.text_color)
            .unwrap()
    };
    let (x, y) = middle(get(&rt, "menu-copy").rect);
    rt.pointer_move(x, y);
    settle(&mut rt);
    at(&rt, "menu-copy");
    assert_eq!(ink(&rt, "menu-copy"), Color::BLACK);
    stroke(&mut rt, Key::Down);
    settle(&mut rt);
    at(&rt, "menu-duplicate");
    assert_eq!(ink(&rt, "menu-duplicate"), Color::BLACK);
    assert_eq!(ink(&rt, "menu-copy"), MUTED, "under the resting pointer");
}

// ---- What takes something away, and lists with little room ----

/// The lines of an open menu that have the ink of a danger, and the last one.
fn red(rt: &Runtime<State>) -> (Vec<String>, String) {
    let request = rt.popup_menu().expect("a menu");
    let items = request.entries().iter().filter_map(|entry| match entry {
        PopupEntry::Item(item) => Some(item),
        _ => None,
    });
    let all: Vec<_> = items.collect();
    let red = all.iter().filter(|item| item.is_destructive());
    let last = all.last().unwrap().id().to_owned();
    (red.map(|item| item.id().to_owned()).collect(), last)
}

#[test]
fn what_takes_something_away_is_red_and_last() {
    each(|rt, what| {
        let (red, last) = red(rt);
        let expected: &[&str] = match what {
            "board" => &["clear"],
            "library" => &["block"],
            "Plugin" => &["block", "remove"],
            _ => &["remove"],
        };
        assert_eq!(red, expected, "{what}");
        assert_eq!(last, *expected.last().unwrap(), "{what}");
        for id in &red {
            let line = get(rt, &format!("menu-{id}"));
            let mut texts = rt.elements().into_iter().filter(|e| e.text.is_some());
            let text = texts.find(|e| e.path.starts_with(&line.path)).unwrap();
            let ink = if line.disabled {
                super::popup::OFF
            } else {
                DANGER
            };
            assert_eq!(text.text_color, Some(ink), "{what} {id}");
        }
        // Each in a group of its own, away from what one means to press.
        let request = rt.popup_menu().unwrap();
        let all = ids_of(request.entries());
        for id in &red {
            let at = all.iter().position(|it| it == id).unwrap();
            assert_eq!(all[at - 1], "-", "{what} {id}");
        }
    });
}
fn ids_of(entries: &[PopupEntry]) -> Vec<String> {
    let ids = entries.iter().map(|entry| match entry {
        PopupEntry::Item(item) => item.id().to_owned(),
        PopupEntry::Submenu { title, .. } => title.clone(),
        _ => "-".into(),
    });
    ids.collect()
}

/// It cannot be undone and changes what can be applied, so it says that first.
#[test]
fn blocking_a_plug_in_asks_and_says_what_it_does() {
    // On a card, while its audio runs and while it does not.
    for running in [true, false] {
        let mut rt = window("editor", 1280., 768.);
        rt.update(move |s, _| s.session.running = running);
        settle(&mut rt);
        let id = card_of(&rt, Kind::Plugin);
        open(&mut rt, &format!("node-{id}"));
        let line = middle(get(&rt, "menu-block").rect);
        click(&mut rt, line);
        settle(&mut rt);
        assert_eq!(rt.state.dialog, Dialog::Block);
        assert_eq!(audit(&rt), [""; 0]);
        let said = question(&rt);
        assert!(
            said.contains("Compressor") && said.contains("unblock"),
            "{said}"
        );
        assert_eq!(
            said.contains("goes on until the next change"),
            running,
            "{said}"
        );
        let refused = if running {
            "cannot be applied"
        } else {
            "cannot start"
        };
        assert!(said.contains(refused), "{said}");
        // The answer that changes nothing has the keyboard.
        at(&rt, "cancel");
        stroke(&mut rt, Key::Enter);
        settle(&mut rt);
        assert_eq!(rt.state.dialog, Dialog::None);
        assert!(rt.state.files.quarantine.is_empty());
    }
}
fn question(rt: &Runtime<State>) -> String {
    let pane = get(rt, "dialog-scroll").path;
    let all = rt.elements().into_iter();
    let mut all = all
        .filter(|e| e.path.starts_with(&pane))
        .filter_map(|e| e.text);
    all.next().expect("a question")
}

/// From the menu of a row, and from its details.
#[test]
fn blocking_a_plug_in_of_the_library_asks_too() {
    for details in [false, true] {
        let mut rt = window("editor", 1280., 768.);
        let path = rt.state.files.plugins[1].path.clone();
        if details {
            let own = path.clone();
            rt.update(move |s, _| s.files.selected_plugin = Some(own));
            settle(&mut rt);
            focus(&mut rt, "block-1");
            stroke(&mut rt, Key::Enter);
        } else {
            open(&mut rt, "plugin-1");
            let line = middle(get(&rt, "menu-block").rect);
            click(&mut rt, line);
        }
        settle(&mut rt);
        assert_eq!(rt.state.dialog, Dialog::Block, "{details}");
        assert_eq!(rt.state.files.target, path);
        assert!(question(&rt).contains(&rt.state.files.plugins[1].name));
        focus(&mut rt, "block-plugin");
        stroke(&mut rt, Key::Enter);
        settle(&mut rt);
        assert_eq!(rt.state.dialog, Dialog::None, "{details}");
    }
}

/// With no room beside its menu a list lies over all of it, and never over a part
/// of its words. The pointer that opened it has a way back.
#[test]
fn a_list_covers_all_of_its_menu_or_none_of_it() {
    let mut over = 0;
    for (w, h) in [(1280., 768.), (533., 400.), (427., 320.), (355., 267.)] {
        let mut rt = window("editor", w, h);
        for (x, y) in [(0.1, 0.1), (0.5, 0.5), (0.9, 0.9)] {
            for by_keys in [true, false] {
                let case = format!("{w}x{h} from {x} by keys: {by_keys}");
                if is_open(&rt) {
                    rt.update(|_, tx| tx.resolve_popup_menu(None));
                    settle(&mut rt);
                }
                put(&mut rt, None, (x * w, y * h));
                focus(&mut rt, "menu-more-2");
                if by_keys {
                    stroke(&mut rt, Key::Right);
                } else {
                    // The menu came up without a press, and the pointer was never
                    // seen on it: it takes no press before it can be read.
                    settle(&mut rt);
                    let line = middle(get(&rt, "menu-more-2").rect);
                    click(&mut rt, line);
                }
                rt.frame(0.016);
                let [l, t, mw, mh] = get(&rt, "menu").rect;
                let [sl, st, sw, sh] = get(&rt, "menu-sub").rect;
                let beside = sl >= l + mw - 1. || sl + sw <= l + 1.;
                let all = sl <= l && st <= t && sl + sw >= l + mw && st + sh >= t + mh;
                assert!(
                    beside || all,
                    "{case}: {:?} on {:?}",
                    [sl, st, sw, sh],
                    [l, t, mw, mh]
                );
                let fits = sl >= 7.9 && st >= 7.9 && sl + sw <= w - 7.9 && st + sh <= h - 7.9;
                assert!(fits, "{case}: {:?}", [sl, st, sw, sh]);
                // To every line of it, once in each window: that takes its time.
                if x == 0.1 && !by_keys {
                    assert_placed(&mut rt, "menu-sub", (w, h), &case);
                }
                assert_eq!(find(&rt, "menu-back").is_some(), !beside, "{case}");
                if beside {
                    continue;
                }
                over += 1;
                assert_eq!(audit(&rt), [""; 0], "{case}");
                let line = middle(get(&rt, "menu-back").rect);
                click(&mut rt, line);
                rt.frame(0.016);
                assert!(find(&rt, "menu-sub").is_none() && is_open(&rt), "{case}");
                at(&rt, "menu-more-2");
                // The pointer that rests on the line does not bring it back.
                let line = middle(get(&rt, "menu-more-2").rect);
                rt.pointer_move(line.0, line.1);
                settle(&mut rt);
                assert!(find(&rt, "menu-sub").is_none(), "{case}");
            }
        }
    }
    assert!(over > 4, "only {over}");
}

/// The pointer rests on a menu that scrolls. What passes under it takes no focus
/// from the arrow keys, and opens nothing. Once it moves, the line under it is lit.
#[test]
fn the_arrow_keys_go_on_under_a_pointer_that_rests() {
    let mut rt = window("editor", 355., 267.);
    put(&mut rt, None, (35., 27.));
    let [x, y, w, h] = get(&rt, "menu").rect;
    let (px, py) = (x + w / 2., y + h * 0.7);
    rt.pointer_move(px, py);
    rt.frame(0.4);
    let path = format!("{}/", get(&rt, "menu").path);
    let mut lines = rt.elements();
    lines.retain(|e| e.path.starts_with(&path) && e.role.starts_with("menuitem"));
    let lines: Vec<_> = lines.into_iter().filter_map(|e| e.key).collect();
    assert!(lines.len() > 8, "{lines:?}");
    stroke(&mut rt, Key::Home);
    for key in &lines {
        rt.frame(0.4);
        rt.frame(0.4);
        at(&rt, key);
        assert!(find(&rt, "menu-sub").is_none(), "{key}");
        stroke(&mut rt, Key::Down);
    }
    for _ in 0..3 {
        stroke(&mut rt, Key::Down);
        rt.frame(0.4);
    }
    let under = |rt: &Runtime<State>| {
        let mut all = lines.iter().filter(|key| {
            let [_, y, _, h] = get(rt, key).rect;
            (y..y + h).contains(&py)
        });
        all.next().expect("a line").clone()
    };
    let key = under(&rt);
    assert_ne!(focused(&rt).as_deref(), Some(key.as_str()));
    rt.pointer_move(px + 1., py);
    rt.frame(0.1);
    at(&rt, &key);
}

#[test]
fn every_line_of_a_long_menu_can_be_reached_with_the_wheel() {
    for (w, h) in [(533., 400.), (427., 320.), (355., 267.)] {
        for card in [None, Some(Kind::Plugin)] {
            let mut rt = window("editor", w, h);
            put(&mut rt, card, (w / 2., h / 2.));
            let last = if card.is_none() {
                "menu-clear"
            } else {
                "menu-remove"
            };
            let shown = |rt: &Runtime<State>, key: &str| {
                let e = get(rt, key);
                e.visible[3] >= e.rect[3] - 0.5
            };
            // The board's own fits at 533x400.
            let fits = card.is_none() && h == 400.;
            assert_eq!(shown(&rt, last), fits, "{w}x{h} {card:?}");
            let (x, y) = middle(get(&rt, "menu").rect);
            rt.pointer_move(x, y);
            for _ in 0..20 {
                rt.wheel(x, y, -60.);
                rt.frame(0.1);
            }
            assert!(shown(&rt, last), "{w}x{h} {card:?}");
            let line = middle(get(&rt, last).rect);
            click(&mut rt, line);
            settle(&mut rt);
            assert!(!is_open(&rt), "{w}x{h} {card:?}");
        }
    }
}

/// A menu is no wider than there is room for, and somebody's names can be longer. Rune
/// shows no tooltip over a menu, so nothing is cut: a long name takes more rows. The
/// lines of a list of plug-ins do the same as those of the menu of the presets.
#[test]
fn a_long_name_is_there_in_full() {
    // With a word that is longer than a row, a script of two columns, and as long as a
    // name can be.
    let names = [
        "Podcasts on the research and development channel 2026 December".to_owned(),
        "Podcasts_on_the_research_and_development_channel_2026_December".to_owned(),
        "研究開発チャンネルのポッドキャスト二〇二六年十二月の録音のための設定".to_owned(),
        "A call with all of the team "
            .repeat(7)
            .trim_end()
            .to_owned(),
    ];
    let told = |rt: &Runtime<State>, key: &str| {
        let line = get(rt, key);
        let inside = format!("{}/", line.path);
        let all = rt.elements().into_iter();
        let all = all.filter(|e| e.path.starts_with(&inside) && e.text.is_some());
        let all: Vec<_> = all.collect();
        for e in &all {
            assert!(!e.text_cut, "{key}: {:?} is cut", e.text);
            let [x, y, w, h] = e.rect;
            let [lx, ly, lw, lh] = line.rect;
            let within = x >= lx && y >= ly - 0.5 && x + w <= lx + lw && y + h <= ly + lh + 0.5;
            assert!(within, "{key}: {:?} at {:?}", e.text, e.rect);
        }
        let texts = all.into_iter().filter_map(|e| e.text);
        (line.rect[3], texts.collect::<Vec<_>>())
    };
    let bare = |text: &str| text.replace(' ', "").to_lowercase();
    // Only a narrow window has "Save to" in the menu. A wide one has a button for it.
    for size in [(355., 267.), (355., 700.), (400., 400.), (1280., 768.)] {
        for name in &names {
            let mut rt = window("coach-save-named", size.0, size.1);
            let own = name.clone();
            rt.update(move |s, tx| {
                s.leave_guide(tx);
                s.files.presets = vec![own.clone(), "Call".into()];
                s.files.current = Some(own.clone());
                s.files.plugins[0].name = own;
            });
            settle(&mut rt);
            focus(&mut rt, "active-preset");
            stroke(&mut rt, Key::Enter);
            settle(&mut rt);
            let case = format!("{name:.12} in {size:?}");
            assert!(is_open(&rt), "{case}");
            assert_placed(&mut rt, "menu", size, &case);
            let mut lines = vec![("menu-preset-0", name.clone())];
            if size.0 < 500. {
                lines.push(("menu-save", format!("save to {name}")));
            }
            for (key, words) in &lines {
                let (tall, texts) = told(&rt, key);
                let all = bare(&texts.concat());
                assert!(all.starts_with(&bare(words)), "{case}: {texts:?}");
                assert!(tall > 30., "{case}: {tall}");
                let voice = hear(&rt, key).name;
                assert!(bare(&voice).contains(&bare(name)), "{case}: {voice}");
            }
            // The other lines are as they were.
            assert_eq!(told(&rt, "menu-preset-1").0, 24., "{case}");
            rt.update(|_, tx| tx.resolve_popup_menu(None));
            settle(&mut rt);
            put(&mut rt, None, (size.0 / 2., size.1 / 2.));
            focus(&mut rt, "menu-more-2");
            stroke(&mut rt, Key::Right);
            rt.frame(0.016);
            let (_, texts) = told(&rt, "menu-plugin-0");
            // Two of the same name say where they are from, after it.
            assert!(
                bare(&texts.concat()).starts_with(&bare(name)),
                "{case}: {texts:?}"
            );
            assert_placed(&mut rt, "menu-sub", size, &case);
            // Neither is what the menu of a card or a cable is about.
            rt.update(|_, tx| tx.resolve_popup_menu(None));
            settle(&mut rt);
            let id = card_of(&rt, Kind::Plugin);
            let (node, own) = (id.clone(), name.clone());
            rt.update(move |s, _| s.editor.graph.node_mut(&node).unwrap().name = own);
            settle(&mut rt);
            let link = &rt.state.editor.graph.connections[0];
            let cable = State::cable_key(&link.source, &link.target);
            for on in [format!("node-{id}"), cable] {
                focus(&mut rt, &on);
                stroke(&mut rt, Key::ContextMenu);
                settle(&mut rt);
                let (tall, texts) = told(&rt, popup::HEAD);
                assert!(
                    bare(&texts.concat()).contains(&bare(name)),
                    "{case}: {texts:?}"
                );
                assert!(tall > 30., "{case}: {tall}");
                assert_placed(&mut rt, "menu", size, &case);
                // And there is room for its lines below that.
                let line = get(&rt, "menu-inspect");
                assert!(
                    (line.visible[3] - line.rect[3]).abs() < 0.5,
                    "{case}: {line:?}"
                );
                stroke(&mut rt, Key::Escape);
                settle(&mut rt);
            }
        }
    }
}

/// Darker, and without the shortcut that does nothing either.
#[test]
fn a_line_that_is_not_available_differs_at_a_glance() {
    let mut rt = window("editor", 1280., 768.);
    put(&mut rt, None, (500., 60.));
    let texts = |rt: &Runtime<State>, key: &str| {
        let line = format!("{}/", get(rt, key).path);
        let all = rt.elements().into_iter();
        let all = all.filter(|e| e.path.starts_with(&line) && e.text.is_some());
        all.map(|e| (e.text.unwrap(), e.text_color.unwrap()))
            .collect::<Vec<_>>()
    };
    let (paste, input) = (texts(&rt, "menu-paste"), texts(&rt, "menu-devices"));
    assert_eq!(paste.len(), 1, "{paste:?}");
    assert!(contrast(input[0].1, BG) >= 7., "{input:?}");
    assert!(contrast(input[0].1, BG) > 1.8 * contrast(paste[0].1, BG));
    let map = texts(&rt, "menu-minimap");
    assert_eq!(map[1].0, "[   ]");
    assert_eq!(texts(&rt, "menu-more-2").last().unwrap().0, "▶");
    // Our own words are drawn as the design writes them.
    assert_eq!(texts(&rt, "menu-more-2")[0].0, "Add plugin");
}

/// Prints how long the longest list takes. Run it by name in a release build.
#[test]
#[ignore = "a measurement"]
fn time_with_five_thousand_plug_ins() {
    let mut rt = window("large", 1280., 768.);
    let time = |rt: &mut Runtime<State>, what: &str, act: &dyn Fn(&mut Runtime<State>)| {
        let start = std::time::Instant::now();
        act(rt);
        println!("{what}: {:.2} ms", start.elapsed().as_secs_f64() * 1000.);
    };
    let redraw = |rt: &mut Runtime<State>| {
        rt.update(|s, _| s.minimap = !s.minimap);
        rt.frame(0.016);
    };
    time(&mut rt, "a frame without a menu", &redraw);
    time(&mut rt, "opening the menu", &|rt| {
        put(rt, None, (500., 200.))
    });
    letter(&mut rt, "a");
    time(&mut rt, "opening the list", &|rt| stroke(rt, Key::Right));
    rt.frame(0.016);
    time(&mut rt, "the next line", &|rt| stroke(rt, Key::Down));
    at(&rt, "menu-plugin-1");
    time(&mut rt, "the last line", &|rt| stroke(rt, Key::End));
    time(&mut rt, "a frame with the list", &redraw);
    time(&mut rt, "closing", &|rt| stroke(rt, Key::Tab));
}
