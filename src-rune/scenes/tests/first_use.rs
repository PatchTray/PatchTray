//! What a clean install shows below its only effect. The guide explains the
//! next step. It must never take that step or appear in anyone else's library.
//! The effect has no window, so asking for its editor leads to the inspector.
use super::*;
use crate::{graph::Kind, plugin_probe::PluginQuarantineRecord};

const GUIDE: &str = "library-guide";
const ADD_FOLDER: &str = "add-plugin-folder";

fn change(rt: &mut Runtime<State>, f: impl FnOnce(&mut State)) {
    rt.update(|s, _| f(s));
    rt.frame(0.016);
    rt.frame(0.016);
}
fn settle(rt: &mut Runtime<State>) {
    for _ in 0..40 {
        rt.frame(0.016);
    }
}
fn shown(rt: &Runtime<State>) -> bool {
    rt.find(GUIDE).is_some()
}
fn guide_text(rt: &Runtime<State>) -> String {
    let elements = rt.elements();
    let guide = elements
        .iter()
        .find(|e| e.key.as_deref() == Some(GUIDE))
        .expect("first-use guide");
    let inside = format!("{}/", guide.path);
    let text: Vec<_> = elements
        .iter()
        .filter(|e| e.path.starts_with(&inside))
        .filter_map(|e| e.text.as_deref())
        .collect();
    text.join("\n")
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
fn a_clean_library_explains_its_effect_and_does_nothing_by_itself() {
    let mut rt = driver(first_use, 1280., 800.);
    let before = rt.state.editor.graph.clone();
    settle(&mut rt);
    assert!(shown(&rt));
    let text = guide_text(&rt);
    for part in ["optional", "Start audio", "bypass", "rescan"] {
        assert!(text.contains(part), "no '{part}' in: {text}");
    }
    let row = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("plugin-0"))
        .and_then(|e| e.label);
    assert_eq!(
        row.as_deref(),
        Some("Insert PatchTray Voice, included · voice tools")
    );
    assert_eq!(rt.state.editor.graph, before);
    assert!(rt.state.editor.has_path() && !rt.state.editor.dirty);
    assert!(!rt.state.running() && !rt.state.waiting_to_start());
    assert_eq!(rt.state.dialog, Dialog::None);
}

#[test]
fn the_guide_follows_the_first_effect_and_ends_with_a_saved_patch() {
    // Wide enough for the library and the inspector.
    let mut rt = driver(first_use, 1440., 860.);
    let before = rt.state.editor.graph.clone();
    let first = guide_text(&rt);
    assert!(first.contains("Choose PatchTray Voice above"));

    press(&mut rt, "plugin-0");
    assert_eq!(effects(&rt), 1);
    assert!(rt.state.editor.has_path() && !rt.state.running());
    assert_eq!(rt.state.dialog, Dialog::None);
    let listen = guide_text(&rt);
    assert!(!listen.contains("Voice above") && listen.contains("Start audio"));
    assert_accessible(&rt);

    press(&mut rt, "undo");
    assert_eq!(rt.state.editor.graph, before);
    assert_eq!(guide_text(&rt), first);
    press(&mut rt, "redo");
    assert_eq!(guide_text(&rt), listen);

    change(&mut rt, |s| {
        s.session.running = true;
        s.session.status = Status::Live;
    });
    let compare = guide_text(&rt);
    assert!(!compare.contains("Start audio") && compare.contains("Bypass"));
    assert_accessible(&rt);

    change(&mut rt, |s| s.files.current = Some("Speech".into()));
    assert!(!guide_text(&rt).to_lowercase().contains("bypass"));
    assert!(rt.find(ADD_FOLDER).is_some());
    assert_accessible(&rt);
}

#[test]
fn only_an_unfiltered_library_with_just_the_included_effect_has_a_guide() {
    for &(name, scene) in SCENES {
        let rt = driver(scene, 1280., 800.);
        assert_eq!(shown(&rt), name == "first-use", "{name}");
    }

    let mut rt = driver(first_use, 1280., 800.);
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
fn the_whole_guide_fits_without_scrolling_at_1000_by_650() {
    let fits = |rt: &mut Runtime<State>, state: &str| {
        settle(rt);
        for key in ["plugin-0", GUIDE, ADD_FOLDER] {
            assert!(fully_visible(rt, key), "{key} is cut off: {state}");
        }
        // The button ends above the row that holds rescan.
        let elements = rt.elements();
        let rect = |key| {
            let mut all = elements.iter();
            all.find(|e| e.key.as_deref() == Some(key)).unwrap().rect
        };
        let (folder, rescan) = (rect(ADD_FOLDER), rect("scan"));
        let end = folder[1] + folder[3];
        assert!(end < rescan[1], "{end} reaches {}: {state}", rescan[1]);
    };
    let live = |s: &mut State| {
        s.session.running = true;
        s.session.status = Status::Live;
    };

    let mut rt = driver(first_use, 1000., 650.);
    fits(&mut rt, "stopped");
    change(&mut rt, live);
    fits(&mut rt, "live");
    let text = guide_text(&rt);
    assert!(!text.contains("Start audio") && text.contains("bypass"));

    let mut rt = driver(first_use, 1000., 650.);
    press(&mut rt, "plugin-0");
    // The inspector takes the place of the library at this width.
    change(&mut rt, |s| s.inspector = false);
    fits(&mut rt, "added");
    change(&mut rt, live);
    fits(&mut rt, "added and live");
}

#[test]
fn the_whole_guide_can_be_read_by_keyboard_in_a_small_window() {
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
        let elements = rt.elements();
        let guide = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(GUIDE))
            .unwrap();
        let inside = format!("{}/", guide.path);
        let right = guide.rect[0] + guide.rect[2];
        for e in elements.iter().filter(|e| e.path.starts_with(&inside)) {
            assert!(!e.text_cut, "{w} cuts {:?}", e.text);
            assert!(e.rect[0] + e.rect[2] <= right + 1., "{w} {:?}", e.text);
        }

        // Paging scrolls the text without leaving the effect's row.
        focus(&mut rt, "plugin-0");
        for _ in 0..6 {
            stroke(&mut rt, Key::PageDown, false);
            settle(&mut rt);
        }
        assert_eq!(focused(&rt).as_deref(), Some("plugin-0"));
        assert!(fully_visible(&rt, ADD_FOLDER), "{w}");

        // Tab goes from the list to the button and brings it into view.
        for _ in 0..6 {
            stroke(&mut rt, Key::PageUp, false);
            settle(&mut rt);
        }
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

    // The guide goes away as soon as the scan finds something else.
    change(&mut rt, |s| {
        s.files.scanning = false;
        s.files.plugins.push(Plugin {
            name: "Gain".into(),
            path: "C:/Fx/Gain.vst3".into(),
            vendor: None,
        });
    });
    assert!(!shown(&rt) && rt.find("plugin-1").is_some());
    let key = focused(&rt).expect("focus after the guide closes");
    assert!(!key.starts_with("plugin-"), "Enter would insert {key}");
    stroke(&mut rt, Key::Enter, false);
    assert_eq!(effects(&rt), 0);
}

const WAYS: [&str; 4] = ["button", "shortcut", "menu", "card"];

fn included() -> String {
    crate::library::voice::fixture().path
}
/// A live effect loaded from `path`. Unlike `driver`, the state has a window's
/// handle, so a request that moves focus arrives as it does in the app.
fn live_effect(path: &str, w: f32, h: f32) -> (Runtime<State>, String) {
    let path = path.to_owned();
    let app = App::new(AppSpec {
        on_key: Some(State::key_down),
        ..AppSpec::new(
            "PatchTray UI tests",
            (w, h),
            State::default,
            crate::ui::view,
        )
    });
    let handle = app.handle();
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
            s.handle = Some(handle);
            s
        })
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
        _ => {
            // Select first, because the board moves when the inspector opens.
            change(rt, |s| s.select(id, false));
            settle(rt);
            let mut elements = rt.elements().into_iter();
            let card = elements
                .find(|e| e.key.as_deref() == Some(card.as_str()))
                .unwrap();
            // The title is clear of the knobs.
            let (x, y) = (card.rect[0] + card.rect[2] * 0.5, card.rect[1] + 8.);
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
            assert_eq!(name(&rt, "open-editor").as_deref(), Some("controls"));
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
        assert_eq!(name(&rt, "open-editor").as_deref(), Some("editor"));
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
