//! What a clean install shows below its only effect: the way to a folder with others. It
//! must never take a step by itself or appear in anyone else's library.
//! The effect has no window, so asking for its editor leads to the inspector.
use super::*;
use crate::{graph::Kind, plugin_probe::PluginQuarantineRecord};
use std::slice::from_ref;

const ADD_FOLDER: &str = "add-plugin-folder";

fn change(rt: &mut Runtime<State>, f: impl FnOnce(&mut State)) {
    rt.update(|s, tx| s.comes(tx, f));
    rt.frame(0.016);
    rt.frame(0.016);
}
fn settle(rt: &mut Runtime<State>) {
    for _ in 0..40 {
        rt.frame(0.016);
    }
}
fn shown(rt: &Runtime<State>) -> bool {
    rt.find(ADD_FOLDER).is_some()
}
/// All that the list of effects shows.
fn listed(rt: &Runtime<State>) -> Vec<String> {
    let all = rt.elements().into_iter();
    let inside = all.filter(|e| e.path.contains("/plugin-list") || e.path.contains("/plugin-help"));
    inside.filter_map(|e| e.text).collect()
}
fn fully_visible(rt: &Runtime<State>, key: &str) -> bool {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .is_some_and(|e| (0..4).all(|i| (e.visible[i] - e.rect[i]).abs() < 1.))
}
fn effects(rt: &Runtime<State>) -> usize {
    let nodes = &rt.state.editor.graph.nodes;
    nodes.iter().filter(|n| n.kind == Kind::Plugin).count()
}
#[track_caller]
fn assert_accessible(rt: &Runtime<State>) {
    let issues = rt.a11y_audit();
    assert!(issues.is_empty(), "{:?}", issues.first());
}

#[test]
fn a_clean_library_has_its_effect_and_a_way_to_others_without_a_sentence() {
    let mut rt = driver(first_use, 1280., 800.);
    let before = rt.state.editor.graph.clone();
    settle(&mut rt);
    let row = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("plugin-0"))
        .and_then(|e| e.label);
    assert_eq!(
        row.as_deref(),
        Some("Insert PatchTray Voice, included · voice tools")
    );
    let texts = listed(&rt);
    assert!(texts.iter().any(|text| text == "[ + add folder ]"));
    assert!(!texts.iter().any(|text| text.contains(". ")), "{texts:?}");
    assert_eq!(rt.state.editor.graph, before);
    assert!(rt.state.editor.has_path() && !rt.state.editor.dirty);
    assert!(!rt.state.running() && !rt.state.waiting_to_start());
    assert_eq!(rt.state.dialog, Dialog::None);

    // The same without any effect, where the list says that it has none.
    let rt = driver(empty, 1280., 800.);
    assert_eq!(listed(&rt), ["No VST3 plugins found", "[ + add folder ]"]);
}

#[test]
fn nothing_below_the_effect_changes_with_what_was_done() {
    // Wide enough for the library and the inspector.
    let mut rt = driver(first_use, 1440., 860.);
    let first = listed(&rt);
    let before = rt.state.editor.graph.clone();
    press(&mut rt, "plugin-0");
    assert_eq!(effects(&rt), 1);
    assert!(rt.state.editor.has_path() && !rt.state.running());
    // Nothing asks or explains anything because of it.
    assert_eq!(rt.state.dialog, Dialog::None);
    assert_eq!(listed(&rt), first);
    assert_accessible(&rt);
    press(&mut rt, "undo");
    assert_eq!(rt.state.editor.graph, before);
    press(&mut rt, "redo");
    assert_eq!(effects(&rt), 1);
    assert_eq!(listed(&rt), first);
    change(&mut rt, |s| {
        s.session.running = true;
        s.session.status = Status::Live;
    });
    assert_eq!(listed(&rt), first);
    change(&mut rt, |s| s.files.current = Some("Speech".into()));
    assert_eq!(listed(&rt), first);
    assert_accessible(&rt);
}

/// Every scene: it is in nobody else's library, unless that has no effect at all and says
/// so. The quick guide has the one of a newcomer, and so does its menu, but for the scenes
/// with an interface, a board or a search of their own.
#[test]
fn only_an_unfiltered_library_with_just_the_included_effect_has_it() {
    let new = |name: &str| {
        let guide = name.strip_prefix("coach-");
        let own = [
            "share-asio",
            "save-insert",
            "offer-full",
            "add-search",
            "add-below",
            "add-page",
        ];
        let newcomer = ["first-use", "menu-guide"].contains(&name);
        newcomer || guide.is_some_and(|rest| !own.contains(&rest))
    };
    std::thread::scope(|threads| {
        for scenes in SCENES.chunks(24) {
            threads.spawn(move || {
                for &(name, scene) in scenes {
                    let rt = driver(scene, 1280., 800.);
                    let none = rt.state.files.plugins.is_empty();
                    assert_eq!(shown(&rt) && !none, new(name), "{name}");
                }
            });
        }
    });

    let mut rt = driver(first_use, 1280., 800.);
    assert!(shown(&rt));
    change(&mut rt, |s| s.files.filter = rune::TextEdit::new("voice"));
    assert!(!shown(&rt) && rt.find("plugin-0").is_some());
    change(&mut rt, |s| s.files.filter = rune::TextEdit::new(""));
    assert!(shown(&rt));

    change(&mut rt, |s| {
        s.files.quarantine = vec![PluginQuarantineRecord {
            path: s.files.plugins[0].path.clone(),
            fingerprint: String::new(),
            probe_status: "crashed".into(),
            stage: "load".into(),
            reason: "It closed while loading.".into(),
            updated_at_ms: 0,
            manual: false,
        }];
    });
    assert!(!shown(&rt) && rt.find("plugin-0").is_some());
    change(&mut rt, |s| s.files.quarantine.clear());
    assert!(shown(&rt));

    // A different file can have the same name and vendor folder.
    let mut other = rt.state.files.plugins[0].clone();
    other.path = "D:/VST3/PatchTray Voice.vst3".into();
    change(&mut rt, |s| s.files.plugins = vec![other]);
    assert!(!shown(&rt) && rt.find("plugin-0").is_some());
}

#[test]
fn it_is_in_sight_without_scrolling_at_1000_by_650() {
    let fits = |rt: &mut Runtime<State>, state: &str| {
        settle(rt);
        for key in ["plugin-0", ADD_FOLDER] {
            assert!(fully_visible(rt, key), "{key} is cut off: {state}");
        }
        // The button ends above the foot, which holds the folders.
        let elements = rt.elements();
        let rect = |key| {
            let mut all = elements.iter();
            all.find(|e| e.key.as_deref() == Some(key)).unwrap().rect
        };
        let (folder, foot) = (rect(ADD_FOLDER), rect("folders"));
        let end = folder[1] + folder[3];
        assert!(end < foot[1], "{end} reaches {}: {state}", foot[1]);
    };
    let live = |s: &mut State| {
        s.session.running = true;
        s.session.status = Status::Live;
    };

    let mut rt = driver(first_use, 1000., 650.);
    fits(&mut rt, "stopped");
    change(&mut rt, live);
    fits(&mut rt, "live");

    let mut rt = driver(first_use, 1000., 650.);
    press(&mut rt, "plugin-0");
    // The inspector takes the place of the library at this width.
    change(&mut rt, |s| s.inspector = false);
    fits(&mut rt, "added");
    change(&mut rt, live);
    fits(&mut rt, "added and live");
}

#[test]
fn the_keyboard_comes_to_it_in_a_small_window() {
    let large: fn(&mut State) = |s| {
        first_use(s);
        s.settings.preferences.ui_scale = 150;
    };
    let windows = [
        (first_use as fn(&mut State), 800., 500.),
        (large, 860., 560.),
    ];
    for (scene, w, h) in windows {
        let mut rt = driver(scene, w, h);
        settle(&mut rt);
        assert_accessible(&rt);
        assert!(fully_visible(&rt, "plugin-0"), "{w}");
        // Tab goes from the list to the button and brings it into view.
        focus(&mut rt, "plugin-0");
        stroke(&mut rt, Key::Tab, false);
        settle(&mut rt);
        assert_eq!(focused(&rt).as_deref(), Some(ADD_FOLDER), "{w}");
        assert!(fully_visible(&rt, ADD_FOLDER), "{w}");
        stroke(&mut rt, Key::Enter, false);
        assert_eq!(effects(&rt), 0);
        assert!(!rt.state.running());
    }
}

#[test]
fn adding_a_folder_keeps_focus_and_never_leaves_it_on_an_insert_row() {
    let mut rt = driver(first_use, 1280., 800.);
    focus(&mut rt, ADD_FOLDER);
    change(&mut rt, |s| s.files.choosing_folder = true);
    assert_eq!(focused(&rt).as_deref(), Some(ADD_FOLDER));
    change(&mut rt, |s| {
        s.files.choosing_folder = false;
        s.files.scanning = true;
    });
    assert_eq!(focused(&rt).as_deref(), Some(ADD_FOLDER));

    // It goes away as soon as the scan finds something else.
    change(&mut rt, |s| {
        s.files.scanning = false;
        s.files.plugins.push(Plugin {
            name: "Gain".into(),
            path: "C:/Fx/Gain.vst3".into(),
            vendor: None,
        });
    });
    assert!(!shown(&rt) && rt.find("plugin-1").is_some());
    let key = focused(&rt).expect("focus after it has gone");
    assert!(!key.starts_with("plugin-"), "Enter would insert {key}");
    stroke(&mut rt, Key::Enter, false);
    assert_eq!(effects(&rt), 0);
}

const WAYS: [&str; 5] = ["button", "shortcut", "menu", "gui", "card"];

fn included() -> String {
    crate::library::voice::fixture().path
}
/// A live effect loaded from `path`. Unlike `driver`, the state has a window's
/// handle, so a request that moves focus arrives as it does in the app.
fn live_effect(path: &str, w: f32, h: f32) -> (Runtime<State>, String) {
    let path = path.to_owned();
    let app = App::new(AppSpec {
        poll: Some(State::poll),
        on_key: Some(State::key_down),
        ..AppSpec::new(
            "PatchTray UI tests",
            (w, h),
            State::default,
            crate::ui::view,
        )
    });
    let mut rt = app
        .init(move || {
            let mut s = State::default();
            first_use(&mut s);
            let mut graph = s.editor.graph.clone();
            let id = graph.insert_plugin(&path, "PatchTray Voice", None).unwrap();
            s.editor.load(graph);
            s.sync_graph();
            crate::pages::fixture::compressor(&mut s, &id);
            s.session.running = true;
            s.session.status = Status::Live;
            s.session.committed = Some(s.editor.graph.clone());
            s
        })
        .on_key_capture(State::key_first)
        .headless_runtime((w, h), Env::new(true, 1.));
    rt.frame(0.);
    let id = effect_id(&rt);
    (rt, id)
}
fn name(rt: &Runtime<State>, key: &str) -> Option<String> {
    let mut elements = rt.elements().into_iter();
    elements.find(|e| e.key.as_deref() == Some(key))?.label
}
fn node_menu(rt: &mut Runtime<State>, id: &str) -> String {
    focus(rt, &format!("node-{id}"));
    stroke(rt, Key::ContextMenu, false);
    let menu = rt.popup_menu().expect("the card's menu");
    menu.find("editor").unwrap().title.clone()
}
fn ask_for_editor(rt: &mut Runtime<State>, id: &str, way: &str) {
    let card = format!("node-{id}");
    match way {
        "button" => {
            change(rt, |s| s.select(id, false));
            focus(rt, "open-editor");
            stroke(rt, Key::Enter, false);
        }
        "shortcut" => {
            focus(rt, &card);
            let mods = Mods {
                shift: true,
                cmd: true,
                ctrl: true,
                ..Mods::default()
            };
            let key = Key::Command('e');
            rt.key(KeyEvent { key, mods });
        }
        "menu" => {
            node_menu(rt, id);
            rt.resolve_popup(Some("editor")).unwrap();
        }
        "gui" => {
            // A fitted card in a small window is too small for its commands.
            change(rt, |s| {
                let fitted = s.editor.resolved().zoom;
                s.editor.zoom(1. / fitted);
            });
            focus(rt, &format!("gui-{id}"));
            stroke(rt, Key::Enter, false);
        }
        _ => {
            // Select first, because the board moves when the inspector opens.
            change(rt, |s| s.select(id, false));
            settle(rt);
            let mut elements = rt.elements().into_iter();
            let card = elements
                .find(|e| e.key.as_deref() == Some(card.as_str()))
                .unwrap();
            // The title is clear of the knobs and of the commands.
            let (x, y) = (card.rect[0] + card.rect[2] * 0.3, card.rect[1] + 8.);
            for _ in 0..2 {
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.016);
            }
        }
    }
    settle(rt);
}

#[test]
fn every_way_to_open_the_included_editor_reaches_its_controls() {
    for (w, h) in [(1280., 800.), (800., 500.)] {
        for way in WAYS {
            let (mut rt, id) = live_effect(&included(), w, h);
            let graph = rt.state.editor.graph.clone();
            ask_for_editor(&mut rt, &id, way);
            let first = format!("value-{}", rt.state.param_ids(&id)[0]);
            assert_eq!(focused(&rt), Some(first.clone()), "{way} at {w}");
            assert!(fully_visible(&rt, &first), "{way} at {w}");
            assert!(rt.state.inspector && rt.state.message.is_empty(), "{way}");
            assert_eq!(rt.state.dialog, Dialog::None);
            assert_eq!(rt.state.editor.graph, graph);
            let said = name(&rt, "open-editor").unwrap_or_default();
            assert!(said.starts_with("GUI: show the controls of "), "{said}");
            assert_accessible(&rt);
        }
    }

    let (mut rt, id) = live_effect(&included().to_ascii_uppercase(), 1280., 800.);
    assert_eq!(node_menu(&mut rt, &id), "Show controls");

    // An edit that is not live yet holds the controls. It is not an error.
    let (mut rt, id) = live_effect(&included(), 1280., 800.);
    change(&mut rt, |s| s.session.changed = true);
    ask_for_editor(&mut rt, &id, "shortcut");
    let key = focused(&rt).unwrap();
    assert!(key.starts_with("value-") && !rt.state.error, "{key}");

    // A search that hides every control is the thing to change.
    change(&mut rt, |s| s.param_search = rune::TextEdit::new("zzz"));
    ask_for_editor(&mut rt, &id, "button");
    assert_eq!(focused(&rt).as_deref(), Some("field-params"));
}

#[test]
fn a_stopped_included_effect_says_how_to_get_its_controls() {
    for way in WAYS {
        let (mut rt, id) = live_effect(&included(), 1280., 800.);
        change(&mut rt, |s| {
            s.session.running = false;
            s.session.status = Status::Stopped;
        });
        ask_for_editor(&mut rt, &id, way);
        assert_eq!(focused(&rt).as_deref(), Some("open-editor"), "{way}");
        assert!(rt.state.inspector && !rt.state.error, "{way}");
        assert!(rt.state.message.contains("once audio is running"), "{way}");
        assert!(rt.find("start-from-node").is_some());
        assert_accessible(&rt);

        // A second press must not reach the start button.
        stroke(&mut rt, Key::Enter, false);
        assert!(!rt.state.running() && !rt.state.waiting_to_start());
        assert_eq!(rt.state.dialog, Dialog::None);
    }
}

#[test]
fn a_same_named_effect_keeps_its_editor_and_both_keep_reload() {
    const OTHER: &str = "D:/VST3/PatchTray Voice.vst3";
    let (mut rt, id) = live_effect(OTHER, 1280., 800.);
    assert_eq!(node_menu(&mut rt, &id), "Plug-in editor…");
    rt.resolve_popup(None).unwrap();
    // There is no engine here, so a real editor request ends without a message.
    for way in WAYS {
        ask_for_editor(&mut rt, &id, way);
        let key = focused(&rt).unwrap_or_default();
        assert!(!key.starts_with("value-"), "{way} moved to {key}");
        assert!(rt.state.message.is_empty(), "{way}");
        let said = name(&rt, "open-editor").unwrap_or_default();
        assert!(said.starts_with("GUI: open the window of "), "{said}");
    }

    for path in [included(), OTHER.to_owned()] {
        let (mut rt, id) = live_effect(&path, 1280., 800.);
        change(&mut rt, |s| s.select(&id, false));
        focus(&mut rt, "reload-plugin");
        stroke(&mut rt, Key::Enter, false);
        settle(&mut rt);
        assert_eq!(focused(&rt).as_deref(), Some("reload-plugin"));
        assert!(rt.state.message.is_empty());

        change(&mut rt, |s| {
            s.session.running = false;
            s.session.status = Status::Stopped;
            s.plugin_window(&id, true);
        });
        assert!(rt.state.error && rt.state.message.contains("Start audio"));
        change(&mut rt, |s| {
            s.clear_notice();
            s.plugin_window(&id, false);
        });
        assert_eq!(rt.state.error, path == OTHER, "{path}");
    }
}

/// The two ends of every cable, in the order the routing list shows them.
fn cables(rt: &Runtime<State>) -> Vec<(String, String)> {
    let links = rt.state.editor.graph.connections.iter();
    links
        .map(|c| (c.source.clone(), c.target.clone()))
        .collect()
}
fn cable_key((from, to): &(String, String)) -> String {
    State::cable_key(from, to)
}

#[test]
fn review_delete_immediately_after_inserting_voice() {
    let mut outcomes = vec![];
    for (w, key) in [
        (1280., true),
        (1280., false),
        (860., true),
        (860., false),
        (1440., true),
        (1440., false),
    ] {
        let mut rt = driver(first_use, w, 800.);
        if key {
            focus(&mut rt, "plugin-0");
            stroke(&mut rt, Key::Enter, false);
        } else {
            press(&mut rt, "plugin-0");
        }
        settle(&mut rt);
        let id = effect_id(&rt);
        let foc = focused(&rt);
        let sel = rt.state.editor.selected.clone();
        assert!(rt.state.editor.has_path());
        assert_accessible(&rt);
        stroke(&mut rt, Key::Delete, false);
        settle(&mut rt);
        let still = rt.state.editor.graph.node(&id).is_some();
        let path = rt.state.editor.has_path();
        // The library stays in a wide window, and so does focus. Elsewhere the
        // inspector has it. Nobody went to the card, so Delete does nothing.
        let wide = w >= 1200.;
        let expected = if wide { "plugin-0" } else { "close-inspector" };
        assert_eq!(foc.as_deref(), Some(expected), "{w}, via Enter={key}");
        assert_eq!(sel, from_ref(&id), "{w}, via Enter={key}");
        assert!(still, "{w}, via Enter={key}");
        // Another Delete finds nothing to remove.
        let graph = rt.state.editor.graph.clone();
        stroke(&mut rt, Key::Delete, false);
        settle(&mut rt);
        assert_eq!(rt.state.editor.graph, graph, "{w}, via Enter={key}");
        outcomes.push((w, key, foc, sel, still, path));
    }
    assert!(
        outcomes.iter().all(|x| x.5),
        "(width, via Enter, focus, selected, effect remains, still routed) {outcomes:?}"
    );

    // The routing list gives way to the inspector too. Delete removes what
    // somebody went to on the board, and nothing before that.
    for (w, h) in [(1199., 800.), (860., 560.)] {
        // Inspect the effect.
        let mut rt = driver(routing, w, h);
        let id = effect_id(&rt);
        let mut nodes = rt.state.editor.graph.nodes.iter();
        let row = nodes.position(|n| n.id == id).unwrap();
        focus(&mut rt, &format!("route-{row}"));
        stroke(&mut rt, Key::Enter, false);
        settle(&mut rt);
        assert!(rt.find("routing-list").is_none(), "{w}");
        assert_eq!(focused(&rt).as_deref(), Some("close-inspector"), "{w}");
        stroke(&mut rt, Key::Delete, false);
        settle(&mut rt);
        assert!(rt.state.editor.graph.node(&id).is_some(), "{w}");
        focus(&mut rt, &format!("node-{id}"));
        stroke(&mut rt, Key::Delete, false);
        settle(&mut rt);
        assert!(rt.state.editor.graph.node(&id).is_none(), "{w}");
        assert!(rt.state.editor.has_path(), "{w}");

        // Configure the last cable, then disconnect it on the board.
        let mut rt = driver(routing, w, h);
        let all = cables(&rt);
        let [first, last] = all.as_slice() else {
            panic!("two cables, not {all:?}");
        };
        let key = cable_key(last);
        focus(&mut rt, &format!("edit-{key}"));
        stroke(&mut rt, Key::Enter, false);
        settle(&mut rt);
        assert_eq!(rt.state.editor.cable.as_ref(), Some(last), "{w}");
        assert_eq!(focused(&rt).as_deref(), Some("close-inspector"), "{w}");
        assert_accessible(&rt);
        stroke(&mut rt, Key::Delete, false);
        settle(&mut rt);
        assert_eq!(cables(&rt), all, "{w}");
        focus(&mut rt, &key);
        for _ in 0..2 {
            stroke(&mut rt, Key::Delete, false);
            settle(&mut rt);
            assert_eq!(cables(&rt), from_ref(first), "{w}");
            assert_eq!(focused(&rt).as_deref(), Some("fit"), "{w}");
        }

        // Connect it again from the list.
        let row = |rt: &Runtime<State>, id: &str| {
            let mut nodes = rt.state.editor.graph.nodes.iter();
            nodes.position(|n| n.id == id).unwrap()
        };
        let (from, to) = (row(&rt, &last.0), row(&rt, &last.1));
        focus(&mut rt, &format!("start-{from}"));
        stroke(&mut rt, Key::Enter, false);
        focus(&mut rt, &format!("route-{to}"));
        stroke(&mut rt, Key::Enter, false);
        settle(&mut rt);
        assert_eq!(cables(&rt), all, "{w}");
        assert_eq!(focused(&rt).as_deref(), Some("close-inspector"), "{w}");

        // The inspector's own button goes with it. A second Enter is harmless.
        focus(&mut rt, "disconnect");
        for _ in 0..2 {
            stroke(&mut rt, Key::Enter, false);
            settle(&mut rt);
            assert_eq!(cables(&rt), from_ref(first), "{w}");
            assert_eq!(focused(&rt).as_deref(), Some("fit"), "{w}");
        }
    }
}
#[test]
fn leaving_a_sidebar_panel_never_aims_delete_at_a_cable() {
    // Hide the library next to the effect it inserted. The effect still looks
    // selected, and its cables stay.
    for by_keys in [true, false] {
        let mut rt = driver(first_use, 1440., 800.);
        press(&mut rt, "plugin-0");
        settle(&mut rt);
        let id = effect_id(&rt);
        let graph = rt.state.editor.graph.clone();
        if by_keys {
            focus(&mut rt, "hide-side");
            stroke(&mut rt, Key::Enter, false);
        } else {
            press(&mut rt, "hide-side");
        }
        settle(&mut rt);
        assert!(!rt.state.sidebar && rt.state.inspector);
        assert_eq!(rt.state.editor.selected, [id]);
        assert_eq!(focused(&rt).as_deref(), Some("library"), "{by_keys}");
        assert_accessible(&rt);
        stroke(&mut rt, Key::Delete, false);
        settle(&mut rt);
        assert_eq!(rt.state.editor.graph, graph, "keys={by_keys}");
    }

    for (w, h) in [(1280., 800.), (860., 560.), (1440., 860.)] {
        for (panel, button) in [
            (Panel::Library, "library"),
            (Panel::Routing, "routing"),
            (Panel::Presets, "presets"),
        ] {
            let mut rt = driver(editor, w, h);
            change(&mut rt, |s| s.panel(panel));
            let all = cables(&rt);
            focus(&mut rt, "hide-side");
            stroke(&mut rt, Key::Enter, false);
            assert!(!rt.state.sidebar, "{w} {button}");
            assert_eq!(focused(&rt).as_deref(), Some(button), "{w}");
            stroke(&mut rt, Key::Delete, false);
            assert_eq!(cables(&rt), all, "{w} {button}");
        }

        // Another panel takes the place of the one with the button.
        for by_keys in [true, false] {
            let mut rt = driver(routing, w, h);
            let all = cables(&rt);
            if by_keys {
                focus(&mut rt, "add-midi");
                stroke(&mut rt, Key::Enter, false);
            } else {
                press(&mut rt, "add-midi");
            }
            settle(&mut rt);
            assert_eq!(rt.state.panel, Panel::Midi, "{w}");
            assert_eq!(focused(&rt).as_deref(), Some("midi"), "{w} {by_keys}");
            stroke(&mut rt, Key::Delete, false);
            assert_eq!(cables(&rt), all, "{w} {by_keys}");
        }

        // So does a shortcut that opens one. The search still gets its focus.
        let mut rt = driver(editor, w, h);
        let all = cables(&rt);
        focus(&mut rt, "plugin-0");
        stroke(&mut rt, Key::Command('o'), true);
        settle(&mut rt);
        assert_eq!(rt.state.panel, Panel::Presets, "{w}");
        assert_eq!(focused(&rt).as_deref(), Some("presets"), "{w}");
        stroke(&mut rt, Key::Delete, false);
        assert_eq!(cables(&rt), all, "{w}");
        focus(&mut rt, "hide-side");
        stroke(&mut rt, Key::Command('f'), true);
        settle(&mut rt);
        assert_eq!(rt.state.panel, Panel::Library, "{w}");
        assert_eq!(focused(&rt).as_deref(), Some("field-plugins"), "{w}");
    }
}

#[test]
fn delete_after_an_edit_on_the_board_removes_what_the_edit_selected() {
    use crate::shortcuts::Command;
    for (w, h) in [(1280., 800.), (1440., 860.), (860., 560.)] {
        // A copy leaves the original alone, and so does Delete after it.
        for paste in [false, true] {
            let mut rt = driver(editor, w, h);
            let id = effect_id(&rt);
            let all = cables(&rt);
            let at = card_title(&rt, &id);
            click(&mut rt, at);
            settle(&mut rt);
            assert_eq!(focused(&rt), Some(format!("node-{id}")), "{w}");
            if paste {
                change(&mut rt, |s| s.command(Command::Copy));
                change(&mut rt, |s| s.command(Command::Paste));
            } else {
                stroke(&mut rt, Key::Command('d'), true);
            }
            settle(&mut rt);
            assert_eq!(effects(&rt), 2, "{w}: {}", rt.state.message);
            let copy = rt.state.editor.current().unwrap().id.clone();
            assert_ne!(copy, id);
            assert_eq!(rt.state.editor.selected, from_ref(&copy), "{w}");
            assert_eq!(focused(&rt), Some(format!("node-{copy}")), "{w} {paste}");
            for _ in 0..2 {
                stroke(&mut rt, Key::Delete, false);
                settle(&mut rt);
                assert!(rt.state.editor.graph.node(&copy).is_none(), "{w} {paste}");
                assert!(rt.state.editor.graph.node(&id).is_some(), "{w} {paste}");
                assert_eq!(cables(&rt), all, "{w} {paste}");
            }
        }

        // A new input, asked for while the effect has focus.
        let mut rt = driver(editor, w, h);
        change(&mut rt, |s| s.license.is_pro = true);
        let id = effect_id(&rt);
        let before = rt.state.editor.graph.nodes.len();
        focus(&mut rt, &format!("node-{id}"));
        change(&mut rt, |s| s.command(Command::Input));
        settle(&mut rt);
        let nodes = rt.state.editor.graph.nodes.len();
        assert_eq!(nodes, before + 1, "{w}: {}", rt.state.message);
        let input = rt.state.editor.current().unwrap().id.clone();
        assert_eq!(focused(&rt), Some(format!("node-{input}")), "{w}");
        stroke(&mut rt, Key::Delete, false);
        settle(&mut rt);
        assert!(rt.state.editor.graph.node(&input).is_none(), "{w}");
        assert!(rt.state.editor.graph.node(&id).is_some(), "{w}");

        // A click on the last card of a new cable selects the cable, not it.
        let mut rt = driver(editor, w, h);
        let id = effect_id(&rt);
        let count = rt.state.editor.graph.nodes.len();
        let all = cables(&rt);
        let link = all.iter().find(|(from, _)| *from == id).unwrap().clone();
        change(&mut rt, |s| s.unpatch(&link.0, &link.1));
        let rest = cables(&rt);
        assert_eq!(rest.len() + 1, all.len(), "{w}");
        change(&mut rt, |s| s.wire(&id));
        let at = card_title(&rt, &link.1);
        click(&mut rt, at);
        settle(&mut rt);
        assert_eq!(rt.state.editor.cable.as_ref(), Some(&link), "{w}");
        assert_eq!(focused(&rt), Some(cable_key(&link)), "{w}");
        for _ in 0..2 {
            stroke(&mut rt, Key::Delete, false);
            settle(&mut rt);
            assert_eq!(cables(&rt), rest, "{w}");
            assert_eq!(rt.state.editor.graph.nodes.len(), count, "{w}");
        }
    }
}
#[test]
fn a_menu_on_the_board_aims_delete_at_what_it_was_opened_on() {
    for (w, h) in [(1280., 800.), (1440., 860.), (860., 560.)] {
        // The original has focus. The menu belongs to its copy.
        for item in ["inspect", "rename"] {
            let mut rt = driver(editor, w, h);
            let id = effect_id(&rt);
            let all = cables(&rt);
            focus(&mut rt, &format!("node-{id}"));
            stroke(&mut rt, Key::Command('d'), true);
            settle(&mut rt);
            let copy = rt.state.editor.current().unwrap().id.clone();
            assert_ne!(copy, id, "{w}: {}", rt.state.message);
            let at = card_title(&rt, &id);
            click(&mut rt, at);
            settle(&mut rt);
            assert_eq!(focused(&rt), Some(format!("node-{id}")), "{w}");
            let at = card_title(&rt, &copy);
            pick(&mut rt, at, item);
            if item == "rename" {
                assert_eq!(rt.state.dialog, Dialog::Rename, "{w}");
                stroke(&mut rt, Key::Escape, false);
                settle(&mut rt);
            }
            assert_eq!(rt.state.dialog, Dialog::None, "{w}");
            assert_eq!(rt.state.editor.selected, from_ref(&copy), "{w} {item}");
            assert_eq!(focused(&rt), Some(format!("node-{copy}")), "{w} {item}");
            for _ in 0..2 {
                stroke(&mut rt, Key::Delete, false);
                settle(&mut rt);
                assert!(rt.state.editor.graph.node(&copy).is_none(), "{w} {item}");
                assert!(rt.state.editor.graph.node(&id).is_some(), "{w} {item}");
                assert_eq!(cables(&rt), all, "{w} {item}");
            }
        }

        // An effect has focus. The menu belongs to one of its cables.
        let mut rt = driver(editor, w, h);
        let id = effect_id(&rt);
        let count = rt.state.editor.graph.nodes.len();
        let [first, last] = <[_; 2]>::try_from(cables(&rt)).expect("two cables");
        focus(&mut rt, &format!("node-{id}"));
        let at = rt.find(&cable_key(&last)).unwrap();
        pick(&mut rt, at, "map");
        assert_eq!(rt.state.editor.cable.as_ref(), Some(&last), "{w}");
        assert_eq!(focused(&rt), Some(cable_key(&last)), "{w}");
        for _ in 0..2 {
            stroke(&mut rt, Key::Delete, false);
            settle(&mut rt);
            assert_eq!(cables(&rt), from_ref(&first), "{w}");
            assert_eq!(rt.state.editor.graph.nodes.len(), count, "{w}");
        }

        // The library has focus. The menu belongs to the empty board, and its
        // MIDI panel takes the library's place.
        let mut rt = driver(editor, w, h);
        let graph = rt.state.editor.graph.clone();
        focus(&mut rt, "plugin-0");
        let [x, y, width, _] = rect(&rt, "blank");
        pick(&mut rt, (x + width * 0.5, y + 12.), "midi");
        assert_eq!(rt.state.panel, Panel::Midi, "{w}");
        assert_eq!(focused(&rt).as_deref(), Some("midi"), "{w}");
        stroke(&mut rt, Key::Delete, false);
        settle(&mut rt);
        assert_eq!(rt.state.editor.graph, graph, "{w}");
    }
}
#[test]
fn a_cable_that_loses_its_handle_does_not_aim_delete_at_a_card() {
    for menu in [true, false] {
        let mut rt = driver(editor, 1440., 860.);
        for i in 1..4 {
            change(&mut rt, |s| {
                let plugin = s.files.plugins[i].clone();
                s.insert(&plugin.path, &plugin.name, true);
            });
        }
        assert_eq!(effects(&rt), 4, "{}", rt.state.message);
        change(&mut rt, |s| {
            s.editor.clear_selection();
            s.inspector = false;
        });
        settle(&mut rt);
        let card = format!("node-{}", effect_id(&rt));
        focus(&mut rt, &card);
        let graph = rt.state.editor.graph.clone();
        let link = cables(&rt).remove(0);
        let key = cable_key(&link);
        let at = rt.find(&key).expect("a handle while there is room");
        if menu {
            pick(&mut rt, at, "map");
        } else {
            click(&mut rt, at);
            settle(&mut rt);
        }
        assert_eq!(rt.state.editor.cable.as_ref(), Some(&link), "{menu}");
        // The inspector no longer shrinks the patch. Zooming out still does.
        assert_eq!(focused(&rt), Some(key.clone()), "{menu}");
        change(&mut rt, |s| {
            while s.editor.resolved().zoom >= State::WIRE_ZOOM {
                s.editor.zoom(1. / 1.18);
            }
        });
        settle(&mut rt);
        assert!(rt.find(&key).is_none(), "{menu}");
        assert_eq!(focused(&rt).as_deref(), Some("close-inspector"), "{menu}");
        stroke(&mut rt, Key::Delete, false);
        settle(&mut rt);
        assert_eq!(rt.state.editor.graph, graph, "{menu}");
    }
}
/// Right-clicks there and picks from the menu. Only the pick may move focus.
fn pick(rt: &mut Runtime<State>, (x, y): (f32, f32), item: &str) {
    let before = focused(rt);
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(0.016);
    assert_eq!(focused(rt), before, "{item}");
    rt.resolve_popup(Some(item)).unwrap();
    settle(rt);
}
fn rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
    let mut elements = rt.elements().into_iter();
    let found = elements.find(|e| e.key.as_deref() == Some(key));
    found.unwrap_or_else(|| panic!("no '{key}'")).rect
}
fn card(rt: &Runtime<State>, id: &str) -> [f32; 4] {
    rect(rt, &format!("node-{id}"))
}
/// Where to click a card's title, clear of the knobs and of the commands.
fn card_title(rt: &Runtime<State>, id: &str) -> (f32, f32) {
    let [x, y, w, _] = card(rt, id);
    (x + w * 0.3, y + 8.)
}
fn click(rt: &mut Runtime<State>, (x, y): (f32, f32)) {
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.016);
}
/// Time passes only in `frame`, so a slow test run cannot end a double-click.
fn unselected_effect(path: &str, w: f32, h: f32) -> (Runtime<State>, String) {
    let (mut rt, id) = live_effect(path, w, h);
    rt.set_wall_time(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000));
    assert!(rt.state.editor.selected.is_empty() && !rt.state.inspector);
    (rt, id)
}
const SPOT: &str = "second-press";
/// Pans until this card begins at `x`. A click on a card that is whole in view
/// moves nothing, so what is about a card that moves starts from one that is not.
fn pan_to(rt: &mut Runtime<State>, id: &str, x: f32) {
    let by = x - card(rt, id)[0];
    change(rt, |s| {
        s.editor.camera = s.editor.resolved();
        s.editor.camera.x += by;
    });
    assert!((card(rt, id)[0] - x).abs() < 0.5);
}
/// The same until the place for a click on its title is just inside the left
/// edge of the board. The click brings the card in, and the place is empty.
fn half_out(rt: &mut Runtime<State>, id: &str) -> (f32, f32) {
    let edge = rect(rt, "board")[0];
    let ahead = card_title(rt, id).0 - card(rt, id)[0];
    pan_to(rt, id, edge + 6. - ahead);
    card_title(rt, id)
}

#[test]
fn review_unselected_card_double_press() {
    // The inspector takes the library's place, or the canvas's right side. In
    // the smaller windows it opens under the pointer.
    for (w, h, scale) in [
        (1280., 800., 100),
        (1440., 860., 100),
        (860., 560., 100),
        (800., 500., 100),
        (1280., 800., 150),
    ] {
        // A frame can also come between the second press and its release.
        for (live, slow) in [(true, false), (true, true), (false, false)] {
            let case = format!("{w}x{h} at {scale}%, live={live}, slow={slow}");
            let (mut rt, id) = unselected_effect(&included(), w, h);
            change(&mut rt, |s| {
                s.settings.preferences.ui_scale = scale;
                if !live {
                    s.session.running = false;
                    s.session.status = Status::Stopped;
                }
            });
            let graph = rt.state.editor.graph.clone();
            let (x, y) = card_title(&rt, &id);

            // The first click selects at once and leaves focus on the card.
            click(&mut rt, (x, y));
            let after = card_title(&rt, &id);
            assert_eq!(rt.state.editor.selected, from_ref(&id), "{case}");
            assert!(rt.state.inspector && rt.state.message.is_empty(), "{case}");
            assert!(rt.find("inspector").is_some(), "{case}");
            assert_eq!(focused(&rt), Some(format!("node-{id}")), "{case}");
            assert_accessible(&rt);

            rt.pointer_down(x, y);
            if slow {
                rt.frame(0.016);
            }
            rt.pointer_up(x, y);
            rt.frame(0.016);
            // A notice goes in real time, which a slow test run can use up.
            rt.state.notice_expiry = None;
            settle(&mut rt);
            let first = if live {
                format!("value-{}", rt.state.param_ids(&id)[0])
            } else {
                "open-editor".into()
            };
            assert_eq!(
                focused(&rt),
                Some(first),
                "{case}: click {x} {y}, title moved to {after:?}, selected={:?}",
                rt.state.editor.selected
            );
            assert_eq!(rt.state.editor.selected, [id], "{case}");
            assert!(rt.state.inspector && !rt.state.error, "{case}");
            assert_eq!(rt.state.message.is_empty(), live, "{case}");
            assert_eq!(rt.state.dialog, Dialog::None, "{case}");
            assert_eq!(rt.state.editor.graph, graph, "{case}");
            assert_accessible(&rt);
        }
    }
}

/// With the preference that a selection leaves the inspector closed. The controls
/// of the included effect are only there, so every way to them opens it.
#[test]
fn the_ways_to_the_included_editor_open_the_inspector_that_a_selection_does_not() {
    let quiet = |path: &str, w, h| {
        let (mut rt, id) = unselected_effect(path, w, h);
        change(&mut rt, |s| {
            s.settings.preferences.native.quiet_selection = true
        });
        (rt, id)
    };
    for (w, h) in [(1280., 800.), (800., 500.)] {
        // The button is in the inspector itself.
        for way in WAYS.into_iter().filter(|way| *way != "button") {
            let (mut rt, id) = quiet(&included(), w, h);
            change(&mut rt, |s| s.select(&id, false));
            assert!(!rt.state.inspecting(), "{way} at {w}");
            ask_for_editor(&mut rt, &id, way);
            let first = format!("value-{}", rt.state.param_ids(&id)[0]);
            assert_eq!(focused(&rt), Some(first.clone()), "{way} at {w}");
            assert!(fully_visible(&rt, &first), "{way} at {w}");
            assert!(rt.state.inspecting(), "{way} at {w}");
            assert!(rt.state.message.is_empty(), "{way} at {w}");
        }

        // The first click of two only selects, and the card stays under the second.
        let (mut rt, id) = quiet(&included(), w, h);
        let (at, before) = (card_title(&rt, &id), card(&rt, &id));
        click(&mut rt, at);
        assert_eq!(rt.state.editor.selected, from_ref(&id), "{w}");
        assert!(!rt.state.inspecting() && rt.find(SPOT).is_none(), "{w}");
        assert_eq!(card(&rt, &id), before, "{w}");
        click(&mut rt, at);
        settle(&mut rt);
        assert!(rt.state.inspecting(), "{w}");
        let first = format!("value-{}", rt.state.param_ids(&id)[0]);
        assert_eq!(focused(&rt), Some(first), "{w}");

        // An effect with its own window has no need of the inspector.
        let (mut rt, id) = quiet("D:/VST3/Other.vst3", w, h);
        let at = card_title(&rt, &id);
        for _ in 0..3 {
            click(&mut rt, at);
        }
        settle(&mut rt);
        assert_eq!(rt.state.editor.selected, from_ref(&id), "{w}");
        assert!(!rt.state.inspecting(), "{w}");
        assert_eq!(focused(&rt), Some(format!("node-{id}")), "{w}");
    }
}

#[test]
fn a_double_click_on_any_card_never_reaches_what_replaced_it() {
    const OTHER: &str = "D:/VST3/PatchTray Voice.vst3";
    for (w, h) in [(1280., 800.), (860., 560.)] {
        let (mut rt, id) = unselected_effect(OTHER, w, h);
        let input = rt.state.editor.graph.nodes[0].id.clone();
        let graph = rt.state.editor.graph.clone();
        // An effect with its own window, then a card with nothing to open.
        for id in [id, input] {
            change(&mut rt, |s| {
                s.editor.clear_selection();
                s.inspector = false;
            });
            let at = card_title(&rt, &id);
            // A third click is still part of the gesture.
            for _ in 0..3 {
                click(&mut rt, at);
            }
            settle(&mut rt);
            assert_eq!(rt.state.editor.selected, from_ref(&id), "{w}");
            assert!(rt.state.inspector && rt.state.message.is_empty(), "{w}");
            assert_eq!(focused(&rt), Some(format!("node-{id}")), "{w}");
            assert_eq!(rt.state.editor.graph, graph, "{w}");
        }
    }
}

#[test]
fn only_a_second_click_in_time_opens_the_controls() {
    // Later, the same place is the empty canvas that is drawn there.
    let (mut rt, id) = unselected_effect(&included(), 1440., 860.);
    let at = half_out(&mut rt, &id);
    click(&mut rt, at);
    assert!(rt.find(SPOT).is_some());
    settle(&mut rt);
    assert!(rt.find(SPOT).is_none());
    assert_eq!(focused(&rt), Some(format!("node-{id}")));
    // Nobody has touched the pointer since the canvas came up under it again.
    settle(&mut rt);
    click(&mut rt, at);
    settle(&mut rt);
    assert!(rt.state.editor.selected.is_empty() && !rt.state.inspector);

    // A press on something else ends the pair.
    let (mut rt, id) = unselected_effect(&included(), 1440., 860.);
    let at = half_out(&mut rt, &id);
    click(&mut rt, at);
    assert!(rt.find(SPOT).is_some());
    press(&mut rt, "zoom-in");
    assert_eq!(rt.state.editor.selected, [id]);
    assert!(rt.find(SPOT).is_none());

    // The second click has as long as the first. It may end after the time for
    // two clicks, and move a little, but a press held for longer is no click.
    for (frames, step, opens) in [(10, 0., true), (10, 3., true), (30, 0., false)] {
        let (mut rt, id) = unselected_effect(&included(), 1440., 860.);
        let (x, y) = half_out(&mut rt, &id);
        click(&mut rt, (x, y));
        for _ in 0..20 {
            rt.frame(0.02);
        }
        assert!(rt.find(SPOT).is_some());
        rt.pointer_down(x + step, y);
        for _ in 0..frames {
            rt.frame(0.02);
        }
        rt.pointer_up(x + 2. * step, y);
        settle(&mut rt);
        let key = if opens {
            format!("value-{}", rt.state.param_ids(&id)[0])
        } else {
            format!("node-{id}")
        };
        assert_eq!(focused(&rt), Some(key), "{frames} {step}");
        assert_eq!(rt.state.editor.selected, [id], "{frames} {step}");
        assert!(rt.state.inspector && rt.find(SPOT).is_none());
    }

    // Keys press a card without a pointer, so there is no place to keep.
    let (mut rt, id) = unselected_effect(&included(), 1280., 800.);
    focus(&mut rt, &format!("node-{id}"));
    stroke(&mut rt, Key::Enter, false);
    assert_eq!(rt.state.editor.selected, from_ref(&id));
    assert!(rt.state.inspector && rt.find(SPOT).is_none());
    assert_eq!(focused(&rt), Some(format!("node-{id}")));
}

#[test]
fn a_drag_or_right_click_after_a_click_is_still_on_that_card() {
    // The input card moves but stays under the pointer. The effect moves away
    // from it, or the inspector covers it.
    for (w, h, input) in [
        (1440., 860., true),
        (1280., 800., false),
        (860., 560., false),
    ] {
        let clicked = || {
            let (mut rt, effect) = unselected_effect(&included(), w, h);
            let (id, at) = if input {
                let id = rt.state.editor.graph.nodes[0].id.clone();
                let edge = rect(&rt, "board")[0];
                pan_to(&mut rt, &id, edge - 10.);
                let [x, y, w, h] = card(&rt, &id);
                (id, (x + w * 0.2, y + h * 0.5))
            } else {
                if w > 900. {
                    pan_to(&mut rt, &effect, w - 340.);
                }
                let at = card_title(&rt, &effect);
                (effect, at)
            };
            let before = card(&rt, &id);
            click(&mut rt, at);
            assert_ne!(card(&rt, &id), before, "{w}");
            assert!(rt.find(SPOT).is_some(), "{w}");
            (rt, id, at)
        };
        if input {
            let (mut rt, id, (x, y)) = clicked();
            settle(&mut rt);
            let [left, top, w, h] = card(&rt, &id);
            assert!(left < x && x < left + w && top < y && y < top + h);
        }

        // The card follows the pointer, also when it rests for longer than a
        // double-click takes. Escape puts the card back.
        for (rests, escape) in [(false, false), (true, false), (true, true)] {
            let case = format!("{w}x{h}, rests={rests}, escape={escape}");
            let (mut rt, id, (x, y)) = clicked();
            let graph = rt.state.editor.graph.clone();
            let zoom = rt.state.editor.resolved().zoom;
            let place = |rt: &Runtime<State>| {
                let n = rt.state.editor.graph.node(&id).unwrap();
                (n.x, n.y)
            };
            let start = place(&rt);
            let moved = |rt: &Runtime<State>, dx: f32, dy: f32| {
                let (nx, ny) = place(rt);
                let off = (nx - start.0 - dx / zoom, ny - start.1 - dy / zoom);
                assert!(off.0.abs() < 0.5 && off.1.abs() < 0.5, "{case}: {off:?}");
            };
            rt.pointer_down(x, y);
            for (dx, dy) in [(0., 0.), (30., 20.), (60., 40.)] {
                rt.pointer_move(x + dx, y + dy);
                rt.frame(0.016);
                if rests {
                    settle(&mut rt);
                }
                moved(&rt, dx, dy);
            }
            if escape {
                stroke(&mut rt, Key::Escape, false);
            }
            rt.pointer_up(x + 60., y + 40.);
            settle(&mut rt);
            if escape {
                assert_eq!(rt.state.editor.graph, graph, "{case}");
            } else {
                moved(&rt, 60., 40.);
            }
            assert_eq!(rt.state.editor.can_undo(), !escape, "{case}");
            // It is no click, so it does not open the controls.
            assert_eq!(focused(&rt), Some(format!("node-{id}")), "{case}");
            assert_eq!(rt.state.editor.selected, from_ref(&id), "{case}");
            assert!(rt.state.inspector && rt.find(SPOT).is_none(), "{case}");
        }

        let (mut rt, _, (x, y)) = clicked();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(0.016);
        let menu = rt.popup_menu().expect("the card's menu");
        assert!(menu.find("inspect").is_some(), "{w}");
    }
}

#[test]
fn a_card_that_stays_under_the_pointer_keeps_its_own_presses() {
    // The library stays in a wide window, and a chosen zoom does not refit.
    let ready = || {
        let (mut rt, id) = unselected_effect(&included(), 1440., 860.);
        change(&mut rt, |s| s.editor.camera = s.editor.resolved());
        let at = card_title(&rt, &id);
        click(&mut rt, at);
        assert_eq!(card_title(&rt, &id), at);
        assert!(rt.state.inspector && rt.find(SPOT).is_none());
        (rt, id, at)
    };
    let (mut rt, id, at) = ready();
    click(&mut rt, at);
    settle(&mut rt);
    let first = format!("value-{}", rt.state.param_ids(&id)[0]);
    assert_eq!(focused(&rt), Some(first));

    // A drag right after the click still moves the card.
    let (mut rt, id, (x, y)) = ready();
    let start = rt.state.editor.graph.node(&id).unwrap().x;
    rt.pointer_down(x, y);
    rt.pointer_move(x + 60., y);
    rt.pointer_up(x + 60., y);
    settle(&mut rt);
    assert!(rt.state.editor.graph.node(&id).unwrap().x > start);
    assert_eq!(focused(&rt), Some(format!("node-{id}")));
}
#[test]
fn review_second_enter_on_routing() {
    for (w, h) in [(1280., 800.), (860., 560.), (1440., 860.)] {
        // Every scene gives its effect a new id, so its cables have new names.
        let scene = || {
            let rt = driver(routing, w, h);
            let [first, last] = <[_; 2]>::try_from(cables(&rt)).expect("two cables");
            (rt, first, last)
        };
        // A row is named by its cable, so the next one cannot inherit focus.
        let button = |cable: &(String, String)| format!("disconnect-{}", cable_key(cable));
        let (mut rt, first, last) = scene();
        focus(&mut rt, &button(&first));
        let n = rt.state.editor.graph.connections.len();
        stroke(&mut rt, Key::Enter, false);
        settle(&mut rt);
        let foc = focused(&rt);
        let n1 = rt.state.editor.graph.connections.len();
        assert_eq!(cables(&rt), from_ref(&last), "{w}");
        assert_eq!(foc.as_deref(), Some("routing-list"), "{w}");
        assert_accessible(&rt);
        stroke(&mut rt, Key::Enter, false);
        settle(&mut rt);
        let n2 = rt.state.editor.graph.connections.len();
        assert_eq!(n1, n2, "initially {n}, focus after first press={foc:?}");
        stroke(&mut rt, Key::Delete, false);
        assert_eq!(cables(&rt), from_ref(&last), "{w}");
        // Keys have no double-click. The next row works at once.
        focus(&mut rt, &button(&last));
        stroke(&mut rt, Key::Enter, false);
        assert!(cables(&rt).is_empty(), "{w}");

        // The next row also moves up under the pointer. Every click of one
        // gesture belongs to the cable that was there first.
        let (mut rt, first, last) = scene();
        let at = rt.find(&button(&first)).unwrap();
        for _ in 0..3 {
            click(&mut rt, at);
            assert_eq!(cables(&rt), from_ref(&last), "{w}");
        }
        let now = rt.find(&button(&last)).unwrap();
        assert!((now.0 - at.0).abs() < 2. && (now.1 - at.1).abs() < 2.);
        settle(&mut rt);
        click(&mut rt, at);
        assert!(cables(&rt).is_empty(), "{w}");

        // Two quick clicks on different rows are two requests.
        let (mut rt, first, last) = scene();
        let (above, below) = (rt.find(&button(&first)), rt.find(&button(&last)));
        click(&mut rt, below.unwrap());
        click(&mut rt, above.unwrap());
        assert!(cables(&rt).is_empty(), "{w}");
    }
}
