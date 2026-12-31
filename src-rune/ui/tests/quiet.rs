//! Whether a selection opens the inspector, and the ways to it when it does not.
use super::*;
use crate::shortcuts::Command;
use rune::{rune_a11y::Toggled, PopupMenu};
use std::slice::from_ref;

const WIDE_WINDOW: (f32, f32) = (1280., 768.);
/// From one with room for both panels to the smallest there is.
const SIZES: [(f32, f32); 3] = [WIDE_WINDOW, (853., 512.), (355., 267.)];

/// The window as the application runs it: its poll, its keys and its menus.
fn real(scene: &str, quiet: bool, size: (f32, f32)) -> Runtime<State> {
    let mut scenes = crate::scenes::SCENES.iter();
    let stage = scenes.find(|(name, _)| *name == scene).expect("a scene").1;
    let spec = AppSpec {
        poll: Some(State::poll),
        on_key: Some(State::key_down),
        ..AppSpec::new("PatchTray inspector tests", size, State::default, view)
    };
    let app = menu::wire(App::new(spec));
    let handle = app.handle();
    let app = app.init(move || {
        let mut s = State::default();
        s.settings.preferences.native.quiet_selection = quiet;
        stage(&mut s);
        s.handle = Some(handle.into());
        s
    });
    let mut rt = app.headless_runtime(size, Env::new(true, 1.));
    rt.set_wall_time(START);
    rt.window_focus(true);
    rt.frame(0.);
    rest(&mut rt);
    rt
}
/// Past every transition and every wait.
fn rest(rt: &mut Runtime<State>) {
    rt.frame(0.016);
    rt.frame(0.6);
    rt.frame(0.6);
}
fn ctrl(rt: &mut Runtime<State>, letter: char) {
    let mods = Mods {
        cmd: true,
        ctrl: true,
        ..Mods::default()
    };
    rt.key(KeyEvent {
        key: Key::Command(letter),
        mods,
    });
    // The frames of `rest`. A notice goes in real time, which a slow test run can
    // use up, so what the key said is held after the first one.
    rt.frame(0.016);
    rt.state.notice_expiry = None;
    rt.frame(0.6);
    rt.frame(0.6);
}
type Point = (f32, f32);
fn tap(rt: &mut Runtime<State>, (x, y): Point) {
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.016);
}
fn right_tap(rt: &mut Runtime<State>, (x, y): Point) {
    rt.pointer_move(x, y);
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rest(rt);
}
fn middle(rt: &Runtime<State>, key: &str) -> Point {
    let [x, y, w, h] = get(rt, key).visible;
    (x + w / 2., y + h / 2.)
}
/// On the title of a card, clear of what else is on it.
fn title(rt: &Runtime<State>, id: &str) -> Point {
    let [x, y, w, _] = get(rt, &card(id)).visible;
    (x + w * 0.3, y + 8.)
}
fn card(id: &str) -> String {
    format!("node-{id}")
}
fn of_kind(rt: &Runtime<State>, kind: Kind) -> String {
    let mut nodes = rt.state.editor.graph.nodes.iter();
    nodes.find(|n| n.kind == kind).expect("a card").id.clone()
}
fn cables(rt: &Runtime<State>) -> Vec<(String, String)> {
    let links = rt.state.editor.graph.connections.iter();
    links
        .map(|c| (c.source.clone(), c.target.clone()))
        .collect()
}
/// The inspector is there, and so is the word of the state for it.
#[track_caller]
fn open(rt: &Runtime<State>) -> bool {
    let shown = find(rt, "inspector").is_some();
    assert_eq!(shown, rt.state.inspecting());
    shown
}
/// Whether assistive technology finds this switch on or off.
fn toggled(rt: &Runtime<State>, key: &str) -> Option<Toggled> {
    let tree = rt.accessibility_tree();
    let mut nodes = tree.nodes.iter();
    let (_, node) = nodes.find(|(_, node)| node.author_id() == Some(key))?;
    node.toggled()
}
fn choose(rt: &mut Runtime<State>, id: &str) {
    rt.update(|s, _| s.select(id, false));
    rest(rt);
}
/// What lies on the board, and where in the window that is.
fn places(rt: &Runtime<State>) -> Vec<(String, [f32; 4])> {
    let on = ["node-", "cable-", "sidebar-", "zoom-controls"];
    let all = now(rt).into_iter().filter_map(|e| Some((e.key?, e.rect)));
    let all = all.filter(|(key, _)| on.iter().any(|on| key.starts_with(on)));
    all.collect()
}

// ---- What a selection does ----

/// Something that somebody does, with a name for the messages.
type Act = (&'static str, fn(&mut Runtime<State>));
/// All that selects something without asking for the inspector.
const SELECTS: [Act; 12] = [
    ("a click on a card", |rt| {
        let at = title(rt, &of_kind(rt, Kind::Plugin));
        tap(rt, at);
    }),
    ("a click on the input", |rt| {
        let at = title(rt, &of_kind(rt, Kind::Input));
        tap(rt, at);
    }),
    ("Enter on a card", |rt| {
        let key = card(&of_kind(rt, Kind::Plugin));
        focus(rt, &key);
        stroke(rt, Key::Enter);
    }),
    ("an arrow on a card", |rt| {
        let key = card(&of_kind(rt, Kind::Plugin));
        focus(rt, &key);
        stroke(rt, Key::Down);
    }),
    ("a click on a cable", |rt| {
        let (from, to) = cables(rt).remove(0);
        let at = middle(rt, &State::cable_key(&from, &to));
        tap(rt, at);
    }),
    ("a row of the routing list", |rt| {
        change(rt, |s| s.panel(Panel::Routing));
        rest(rt);
        let at = middle(rt, "route-0");
        tap(rt, at);
    }),
    ("a cable in the routing list", |rt| {
        change(rt, |s| s.panel(Panel::Routing));
        rest(rt);
        let (from, to) = cables(rt).remove(0);
        focus(rt, &format!("edit-{}", State::cable_key(&from, &to)));
        stroke(rt, Key::Enter);
    }),
    ("paste", |rt| {
        let key = card(&of_kind(rt, Kind::Plugin));
        focus(rt, &key);
        ctrl(rt, 'c');
        change(rt, State::deselect);
        ctrl(rt, 'v');
    }),
    ("duplicate", |rt| {
        let key = card(&of_kind(rt, Kind::Plugin));
        focus(rt, &key);
        ctrl(rt, 'd');
    }),
    ("an effect from the library", |rt| {
        let at = middle(rt, "plugin-0");
        tap(rt, at);
    }),
    ("undo of a removal", |rt| {
        let id = of_kind(rt, Kind::Plugin);
        let (from, to) = cables(rt).remove(0);
        change(rt, |s| s.connect(&from, &to));
        change(rt, |s| s.select(&id, false));
        change(rt, |s| s.arrange());
        ctrl(rt, 'z');
    }),
    ("another command of its menu", |rt| {
        let at = title(rt, &of_kind(rt, Kind::Plugin));
        right_tap(rt, at);
        let at = middle(rt, "menu-bypass");
        tap(rt, at);
    }),
];

/// Every way with the preference off, and some with it on.
#[test]
fn a_selection_opens_the_inspector_or_only_selects() {
    for (i, way) in SELECTS.into_iter().enumerate() {
        let size = [WIDE_WINDOW, (853., 512.)][i % 2];
        selects(way, true, size);
        if i % 4 == 0 {
            selects(way, false, size);
        }
    }
}
#[test]
#[ignore = "takes a minute: every way in both settings and in two windows"]
fn a_selection_opens_the_inspector_or_only_selects_everywhere() {
    for size in [WIDE_WINDOW, (853., 512.)] {
        for way in SELECTS {
            selects(way, false, size);
            selects(way, true, size);
        }
    }
}
fn selects((what, select): Act, quiet: bool, size: (f32, f32)) {
    let case = format!("{what} at {size:?}, quiet={quiet}");
    let mut rt = real("editor", quiet, size);
    assert!(!open(&rt), "{case}");
    select(&mut rt);
    rest(&mut rt);
    let editor = &rt.state.editor;
    assert!(
        !editor.selected.is_empty() || editor.cable.is_some(),
        "{case}"
    );
    assert_eq!(open(&rt), !quiet, "{case}");
    assert_eq!(rt.state.dialog, Dialog::None, "{case}");
    let issues = rt.a11y_audit();
    assert!(issues.is_empty(), "{case}: {:?}", issues.first());
}

/// The old application only drew another edge around the card.
#[test]
fn without_the_inspector_nothing_moves_under_a_click() {
    for size in SIZES {
        let mut rt = real("editor", true, size);
        for id in [of_kind(&rt, Kind::Input), of_kind(&rt, Kind::Plugin)] {
            // In a small window only one of them is whole.
            if find(&rt, &card(&id)).is_none_or(|e| !whole(&e)) {
                continue;
            }
            let before = places(&rt);
            let at = title(&rt, &id);
            tap(&mut rt, at);
            assert_eq!(rt.state.editor.selected, from_ref(&id), "{size:?}");
            for _ in 0..3 {
                assert_eq!(places(&rt), before, "{size:?}");
                rest(&mut rt);
            }
        }
        let shown = rt.state.editor.selected.len();
        assert!(shown == 1 || size.0 < 400., "{size:?}");
    }
}

/// A name must not promise what a press does not do.
#[test]
fn a_card_says_what_selecting_it_does() {
    for quiet in [false, true] {
        let mut rt = real("editor", quiet, WIDE_WINDOW);
        let name = |rt: &Runtime<State>, key: &str| get(rt, key).label.unwrap_or_default();
        let input = of_kind(&rt, Kind::Input);
        let does = ["Select to inspect Mic 1", "Select Mic 1"][quiet as usize];
        let said = name(&rt, &card(&input));
        assert!(said.starts_with(does), "{said}");
        change(&mut rt, |s| s.panel(Panel::Routing));
        rest(&mut rt);
        let said = name(&rt, "route-0");
        assert!(
            said.starts_with(["Inspect ", "Select "][quiet as usize]),
            "{said}"
        );
        let (from, to) = cables(&rt).remove(0);
        let said = name(&rt, &format!("edit-{}", State::cable_key(&from, &to)));
        assert!(
            said.starts_with(["Configure ", "Select "][quiet as usize]),
            "{said}"
        );
    }
}

// ---- The command ----

#[test]
fn the_command_opens_and_closes_in_both_settings() {
    opens_and_closes(false, WIDE_WINDOW);
    opens_and_closes(true, (355., 267.));
}
#[test]
#[ignore = "takes half a minute: both settings in every kind of window"]
fn the_command_opens_and_closes_everywhere() {
    for size in SIZES {
        opens_and_closes(false, size);
        opens_and_closes(true, size);
    }
}
fn opens_and_closes(quiet: bool, size: (f32, f32)) {
    let case = format!("{size:?}, quiet={quiet}");
    let mut rt = real("editor", quiet, size);
    for kind in [Kind::Input, Kind::Plugin, Kind::Output] {
        let id = of_kind(&rt, kind);
        choose(&mut rt, &id);
        assert_eq!(open(&rt), !quiet, "{case} {kind:?}");
        for now in [quiet, !quiet, quiet, !quiet] {
            ctrl(&mut rt, 'i');
            assert_eq!(open(&rt), now, "{case} {kind:?}");
            assert_eq!(rt.state.editor.selected, from_ref(&id), "{case}");
            assert!(rt.state.message.is_empty(), "{case}");
        }
        change(&mut rt, State::deselect);
    }
    let (from, to) = cables(&rt).remove(0);
    change(&mut rt, |s| s.select_wire(&from, &to));
    for now in [quiet, !quiet] {
        ctrl(&mut rt, 'i');
        assert_eq!(open(&rt), now, "{case}, a cable");
        assert!(rt.state.editor.cable.is_some(), "{case}");
    }
}

#[test]
fn with_nothing_selected_the_command_says_so() {
    for size in SIZES {
        for quiet in [false, true] {
            let mut rt = real("editor", quiet, size);
            ctrl(&mut rt, 'i');
            assert!(!open(&rt) && !rt.state.error, "{size:?}");
            let said = "Select a card or a cable first. The inspector shows its settings.";
            assert_eq!(rt.state.message, said, "{size:?}");
            // It does not lie in wait for the next selection.
            let input = of_kind(&rt, Kind::Input);
            choose(&mut rt, &input);
            assert_eq!(open(&rt), !quiet, "{size:?}");
        }
    }
}

/// Tab goes to a card without selecting it.
#[test]
fn the_command_is_about_what_has_the_keyboard_on_the_board() {
    for quiet in [false, true] {
        let mut rt = real("editor", quiet, WIDE_WINDOW);
        let [input, effect] = [Kind::Input, Kind::Plugin].map(|kind| of_kind(&rt, kind));
        focus(&mut rt, &card(&effect));
        ctrl(&mut rt, 'i');
        assert!(open(&rt) && rt.state.inspects(&effect), "{quiet}");
        assert_eq!(focused(&rt), Some(card(&effect)), "{quiet}");
        // It is open now, for whichever card.
        focus(&mut rt, &card(&input));
        ctrl(&mut rt, 'i');
        assert!(!open(&rt), "{quiet}");
        assert_eq!(rt.state.editor.selected, from_ref(&effect), "{quiet}");
        ctrl(&mut rt, 'i');
        assert!(open(&rt) && rt.state.inspects(&input), "{quiet}");
        ctrl(&mut rt, 'i');

        let (from, to) = cables(&rt).remove(0);
        focus(&mut rt, &State::cable_key(&from, &to));
        ctrl(&mut rt, 'i');
        assert!(open(&rt), "{quiet}");
        assert_eq!(rt.state.editor.cable, Some((from, to)), "{quiet}");
        ctrl(&mut rt, 'i');
        assert!(!open(&rt), "{quiet}");

        // Several stay selected, and from elsewhere it is what is selected.
        change(&mut rt, |s| s.select(&effect, false));
        change(&mut rt, |s| s.select(&input, true));
        change(&mut rt, |s| s.inspector = false);
        for key in [card(&effect), "fit".into(), "field-plugins".into()] {
            focus(&mut rt, &key);
            ctrl(&mut rt, 'i');
            assert!(open(&rt) && rt.state.inspects(&input), "{quiet} {key}");
            assert_eq!(rt.state.editor.selected.len(), 2, "{quiet} {key}");
            ctrl(&mut rt, 'i');
            assert!(!open(&rt), "{quiet} {key}");
        }
    }
}

#[test]
fn a_request_is_told_to_a_screen_reader() {
    let mut rt = real("selected", true, WIDE_WINDOW);
    rt.update(|s, _| {
        s.announcements.clear();
        for said in ["Inspector opened.", "Inspector closed."] {
            s.command(Command::Inspector);
            let last = s.announcements.last().expect("a word about it");
            assert_eq!(last, &(said.to_owned(), rune::LiveRegion::Polite));
        }
    });
}

// ---- While it is open ----

#[test]
fn one_that_was_asked_for_follows_the_selection_until_it_is_closed() {
    follows_until_closed(false);
}
#[test]
#[ignore = "takes half a minute: every way to close it in both windows"]
fn one_that_was_asked_for_follows_the_selection_everywhere() {
    follows_until_closed(true);
}
fn follows_until_closed(all: bool) {
    let ways: [Act; 6] = [
        ("[ × ]", |rt| click(rt, "close-inspector")),
        ("the command", |rt| ctrl(rt, 'i')),
        ("Escape", |rt| stroke(rt, Key::Escape)),
        ("a click on the board", |rt| {
            let [x, y, w, _] = get(rt, "blank").visible;
            tap(rt, (x + w / 2., y + 6.));
        }),
        ("the last card is no longer selected", |rt| {
            let id = rt.state.editor.selected[0].clone();
            change(rt, |s| s.select(&id, true));
        }),
        // As when a controller mutes an effect whose cable is selected.
        ("something else takes the selection", |rt| {
            change(rt, |s| s.editor.clear_selection())
        }),
    ];
    for (at, size) in [WIDE_WINDOW, (853., 512.)].into_iter().enumerate() {
        for (i, (way, close)) in ways.into_iter().enumerate() {
            if !all && i % 2 != at {
                continue;
            }
            let case = format!("{way} at {size:?}");
            let mut rt = real("selected", true, size);
            let [input, effect] = [Kind::Input, Kind::Plugin].map(|kind| of_kind(&rt, kind));
            ctrl(&mut rt, 'i');
            assert!(open(&rt) && rt.state.inspects(&effect), "{case}");
            let (from, to) = cables(&rt).remove(0);
            change(&mut rt, |s| s.select_wire(&from, &to));
            assert!(open(&rt), "{case}");
            choose(&mut rt, &input);
            assert!(open(&rt) && rt.state.inspects(&input), "{case}");
            close(&mut rt);
            rest(&mut rt);
            assert!(!open(&rt), "{case}");
            for id in [&effect, &input] {
                choose(&mut rt, id);
                assert!(!open(&rt), "{case}");
            }
            change(&mut rt, |s| s.select_wire(&from, &to));
            assert!(!open(&rt), "{case}");
        }
    }
}

/// Whatever closes it, Delete then does nothing to the patch.
#[test]
fn the_keyboard_goes_to_a_safe_place_when_it_closes() {
    let [wide, middling, small] = SIZES;
    for (scene, size) in [("effect", wide), ("selected", middling), ("inspect", small)] {
        safe_after_closing(scene, size);
    }
}
#[test]
#[ignore = "takes half a minute: every selection in every kind of window"]
fn the_keyboard_goes_to_a_safe_place_everywhere() {
    for size in SIZES {
        for scene in ["inspect", "effect", "selected"] {
            safe_after_closing(scene, size);
        }
    }
}
fn safe_after_closing(scene: &str, size: (f32, f32)) {
    let ways: [Act; 3] = [
        ("[ × ]", |rt| stroke(rt, Key::Enter)),
        ("the command", |rt| ctrl(rt, 'i')),
        ("Escape", |rt| stroke(rt, Key::Escape)),
    ];
    for (way, close) in ways {
        let case = format!("{way}, {scene} at {size:?}");
        let mut rt = real(scene, false, size);
        if scene == "selected" {
            ctrl(&mut rt, 'i');
        }
        focus(&mut rt, "close-inspector");
        close(&mut rt);
        rest(&mut rt);
        assert!(!open(&rt), "{case}");
        // The smallest board has no room for that button. There it is the empty
        // board itself.
        let safe = if size.0 < 400. { "blank" } else { "fit" };
        assert_eq!(focused(&rt).as_deref(), Some(safe), "{case}");
        let graph = rt.state.editor.graph.clone();
        for key in [Key::Delete, Key::Backspace] {
            stroke(&mut rt, key);
            rest(&mut rt);
        }
        assert!(rt.state.editor.graph == graph, "{case}");
    }
}

/// Where a cable is too small for a handle, the inspector had the focus.
#[test]
fn a_cable_without_a_handle_leaves_the_keyboard_in_a_safe_place() {
    let mut rt = real("editor", true, WIDE_WINDOW);
    change(&mut rt, |s| s.editor.zoom(0.3));
    rest(&mut rt);
    assert!(rt.state.editor.resolved().zoom < State::WIRE_ZOOM);
    let (from, to) = cables(&rt).remove(0);
    change(&mut rt, |s| {
        s.select_wire(&from, &to);
        s.remove();
    });
    rest(&mut rt);
    focus(&mut rt, &card(&from));
    change(&mut rt, |s| s.connect(&from, &to));
    rest(&mut rt);
    assert_eq!(rt.state.editor.cable, Some((from, to)));
    assert!(!open(&rt));
    assert_eq!(focused(&rt).as_deref(), Some("fit"));
}

#[test]
fn the_board_stays_where_it_is_when_the_panel_comes_or_goes_by_request() {
    for own in [false, true] {
        let mut rt = real("selected", true, WIDE_WINDOW);
        let input = of_kind(&rt, Kind::Input);
        choose(&mut rt, &input);
        if own {
            // Somebody's own view, which `[ × ]` does not fit again either.
            change(&mut rt, |s| {
                s.editor.zoom(1.1);
                s.editor.camera.x += 7.;
            });
            rest(&mut rt);
        }
        let before = places(&rt);
        let near = |rt: &Runtime<State>, when: &str| {
            let after = places(rt);
            let mut there = 0;
            for (key, a) in before.iter().filter(|(key, _)| key.starts_with("node-")) {
                // One can be behind the panel.
                let Some((_, b)) = after.iter().find(|(other, _)| other == key) else {
                    continue;
                };
                there += 1;
                let off = (0..4).map(|i| (a[i] - b[i]).abs()).fold(0., f32::max);
                assert!(off < 0.6, "{when}: {key} from {a:?} to {b:?}, own={own}");
            }
            assert!(there > 1, "{when}, own={own}");
        };
        for _ in 0..2 {
            ctrl(&mut rt, 'i');
            assert!(open(&rt));
            near(&rt, "as it opens");
            ctrl(&mut rt, 'i');
            assert!(!open(&rt));
            near(&rt, "as it closes");
        }
    }
}

#[test]
fn the_command_for_the_pages_leaves_the_panels_and_the_board_alone() {
    // At the second width the inspector would take the place of the sidebar.
    // There the command is only on a card that is a little larger than fitted.
    for (size, larger) in [(WIDE_WINDOW, 1.01), ((1000., 600.), 1.2)] {
        for (quiet, shown) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut rt = real("editor", quiet, size);
            let id = of_kind(&rt, Kind::Plugin);
            // A view that somebody has moved. It is not fitted again.
            change(&mut rt, |s| s.editor.zoom(larger));
            if shown {
                let input = of_kind(&rt, Kind::Input);
                change(&mut rt, |s| {
                    s.select(&id, false);
                    s.set_inspector(true);
                });
                rest(&mut rt);
                // For something else, with this card still whole beside it.
                change(&mut rt, |s| s.editor.select(&input, false));
            }
            rest(&mut rt);
            let on = format!("quiet: {quiet}, shown: {shown}, {size:?}");
            // One that is cut off would be brought into view, as by a selection.
            assert!(whole(&get(&rt, &card(&id))), "{on}");
            let before = get(&rt, &card(&id)).rect;
            let at = middle(&rt, &format!("pages-{id}"));
            tap(&mut rt, at);
            rest(&mut rt);
            assert_eq!(rt.state.dialog, Dialog::Pages, "{on}");
            assert_eq!(rt.state.editor.selected, from_ref(&id), "{on}");
            change(&mut rt, |s| s.dismiss());
            rest(&mut rt);
            assert_eq!(open(&rt), shown, "{on}");
            assert_eq!(get(&rt, &card(&id)).rect, before, "{on}");
        }
    }
}

// ---- The menus ----

fn line(menu: &PopupMenu) -> (String, bool, String) {
    let line = menu.find("inspect").expect("a line for the inspector");
    let keys = line.badge_text().unwrap_or_default().to_owned();
    (line.title().to_owned(), line.is_checked(), keys)
}
#[test]
fn the_menu_of_a_card_or_a_cable_has_the_inspector_in_both_settings() {
    has_the_inspector_in_its_menu(true, WIDE_WINDOW);
    has_the_inspector_in_its_menu(false, (853., 512.));
}
#[test]
#[ignore = "takes half a minute: both settings in both windows"]
fn the_menu_of_a_card_or_a_cable_has_the_inspector_everywhere() {
    for size in [WIDE_WINDOW, (853., 512.)] {
        has_the_inspector_in_its_menu(false, size);
        has_the_inspector_in_its_menu(true, size);
    }
}
fn has_the_inspector_in_its_menu(quiet: bool, size: (f32, f32)) {
    let case = format!("{size:?}, quiet={quiet}");
    let mut rt = real("editor", quiet, size);
    let pick = |rt: &mut Runtime<State>, at: Point, on: bool| {
        right_tap(rt, at);
        let menu = rt.popup_menu().expect("a menu");
        let expected = ("Inspector".to_owned(), on, "Ctrl+I".to_owned());
        assert_eq!(line(menu), expected, "{case}");
        let at = middle(rt, "menu-inspect");
        tap(rt, at);
        rest(rt);
        assert!(rt.popup_menu().is_none(), "{case}");
    };
    let [input, effect] = [Kind::Input, Kind::Plugin].map(|kind| of_kind(&rt, kind));
    let at = title(&rt, &effect);
    pick(&mut rt, at, false);
    assert!(open(&rt) && rt.state.inspects(&effect), "{case}");
    assert_eq!(focused(&rt), Some(card(&effect)), "{case}");
    // Of another card it is not on, and goes there.
    if let Some(e) = find(&rt, &card(&input)).filter(whole) {
        let at = (e.rect[0] + e.rect[2] * 0.3, e.rect[1] + 8.);
        pick(&mut rt, at, false);
        assert!(open(&rt) && rt.state.inspects(&input), "{case}");
    }
    let id = rt.state.editor.current().expect("a card").id.clone();
    let at = title(&rt, &id);
    pick(&mut rt, at, true);
    assert!(!open(&rt), "{case}");
    assert_eq!(rt.state.editor.selected, [id], "{case}");

    change(&mut rt, State::deselect);
    rest(&mut rt);
    let (from, to) = cables(&rt).remove(0);
    let key = State::cable_key(&from, &to);
    for on in [false, true] {
        let at = middle(&rt, &key);
        pick(&mut rt, at, on);
        assert_eq!(open(&rt), !on, "{case}, a cable");
        let chosen = Some((from.clone(), to.clone()));
        assert_eq!(rt.state.editor.cable, chosen, "{case}");
    }
    // This leads to the channels of the cable on purpose.
    let at = middle(&rt, &key);
    right_tap(&mut rt, at);
    let at = middle(&rt, "menu-map");
    tap(&mut rt, at);
    rest(&mut rt);
    assert!(open(&rt), "{case}, the channel map");
}

/// With the keyboard inside of it when its menu closes it.
#[test]
fn a_menu_that_closes_the_inspector_leaves_no_focus_behind() {
    let mut rt = real("effect", false, WIDE_WINDOW);
    let id = of_kind(&rt, Kind::Plugin);
    focus(&mut rt, "close-inspector");
    let at = title(&rt, &id);
    right_tap(&mut rt, at);
    let at = middle(&rt, "menu-inspect");
    tap(&mut rt, at);
    rest(&mut rt);
    assert!(!open(&rt));
    assert_eq!(focused(&rt).as_deref(), Some("fit"));
}

// ---- What comes under a pointer that rests ----

#[test]
fn what_a_request_brings_or_uncovers_takes_no_press_meant_for_before() {
    let mut rt = real("selected", true, WIDE_WINDOW);
    ctrl(&mut rt, 'i');
    let inside = get(&rt, "inspector").path + "/";
    let all = now(&rt).into_iter().filter(|e| e.focusable && !e.disabled);
    let all = all.filter(|e| e.path.starts_with(&inside) && whole(e));
    let all = all.map(|e| (e.key.unwrap_or_default(), e.rect));
    let all = all.map(|(key, [x, y, w, h])| (key, (x + w / 2., y + h / 2.)));
    // Every third is enough, and what takes something out of the patch.
    let all: Vec<_> = all
        .enumerate()
        .filter(|(i, (key, _))| i % 3 == 0 || key.contains("remove"))
        .map(|(_, e)| e)
        .collect();
    assert!(all.len() > 3);
    ctrl(&mut rt, 'i');
    // Somebody asks for it with a key, or a result does.
    let cases = [false, true].into_iter();
    for (result, (key, at)) in cases.flat_map(|result| all.iter().map(move |e| (result, e))) {
        let asks = move |rt: &mut Runtime<State>| {
            let asks = |s: &mut State| s.command(Command::Inspector);
            rt.update(|s, tx| if result { s.comes(tx, asks) } else { asks(s) });
            rt.frame(0.016);
        };
        let (key, at) = (format!("{key}, result: {result}"), *at);
        assert!(!open(&rt), "{key}");
        let graph = rt.state.editor.graph.clone();
        rt.pointer_move(at.0, at.1);
        rest(&mut rt);
        asks(&mut rt);
        tap(&mut rt, at);
        assert!(rt.state.steady.refused(), "{key} as it opens");
        assert!(open(&rt) && rt.state.editor.graph == graph, "{key}");
        rest(&mut rt);
        // And what was behind it, when it goes.
        let selected = rt.state.editor.selected.clone();
        asks(&mut rt);
        tap(&mut rt, at);
        assert_eq!(rt.state.editor.selected, selected, "{key} as it closes");
        assert!(rt.state.editor.graph == graph, "{key} as it closes");
        rest(&mut rt);
    }
}

// ---- What sends somebody there ----

#[test]
fn a_message_about_the_inspector_can_be_followed_without_it() {
    const KEEP: &str = "Keep one input and one output. Change the channel in the inspector.";
    let refused = |quiet: bool, unbound: bool| {
        let mut rt = real("empty", quiet, WIDE_WINDOW);
        if unbound {
            let keys = &mut rt.state.settings.keybindings;
            keys.insert(Command::Inspector.id().into(), vec![]);
        }
        let input = of_kind(&rt, Kind::Input);
        focus(&mut rt, &card(&input));
        stroke(&mut rt, Key::Delete);
        rest(&mut rt);
        assert!(rt.state.error && !rt.state.editor.selected.is_empty());
        rt
    };
    assert_eq!(refused(false, false).state.message, KEEP);
    let rt = refused(true, true);
    assert_eq!(rt.state.message, format!("{KEEP} Its menu opens it."));
    let mut rt = refused(true, false);
    assert_eq!(rt.state.message, format!("{KEEP} Ctrl+I opens it."));
    // So it does, for what the message is about.
    ctrl(&mut rt, 'i');
    assert!(open(&rt) && rt.state.inspects(&of_kind(&rt, Kind::Input)));
    // With the panel open, there is nothing to add.
    change(&mut rt, State::remove);
    assert_eq!(rt.state.message, KEEP);

    let connected = |quiet: bool| {
        let mut rt = real("empty", quiet, WIDE_WINDOW);
        let (from, to) = cables(&rt).remove(0);
        change(&mut rt, |s| s.unpatch(&from, &to));
        change(&mut rt, |s| s.connect(&from, &to));
        rt.state.message.clone()
    };
    const DONE: &str = "Cable connected. Check the channel map in the inspector.";
    assert_eq!(connected(false), DONE);
    assert_eq!(connected(true), format!("{DONE} Ctrl+I opens it."));
}

#[test]
fn a_blocked_effect_says_where_it_can_be_unblocked() {
    for quiet in [false, true] {
        let mut rt = real("blocked", quiet, WIDE_WINDOW);
        let id = of_kind(&rt, Kind::Plugin);
        let said = get(&rt, &card(&id)).label.unwrap_or_default();
        let note = ["unblock in inspector", "unblock in its menu"][quiet as usize];
        assert!(said.ends_with(note), "{said}");
        if quiet {
            let at = title(&rt, &id);
            right_tap(&mut rt, at);
            let menu = rt.popup_menu().expect("its menu");
            let block = menu.find("block").expect("a line about that");
            assert_eq!(block.title(), "Review blocked plug-ins…");
        }
    }
}

// ---- The preference ----

const SWITCH: &str = "selection-opens";

#[test]
fn the_preference_says_what_it_does_and_takes_the_panel_along() {
    for size in SIZES {
        let mut rt = real("effect", false, size);
        assert!(open(&rt));
        change(&mut rt, |s| s.open(Dialog::Preferences));
        rest(&mut rt);
        // The keyboard brings it into sight, however small the window is.
        for _ in 0..60 {
            if focused(&rt).as_deref() == Some(SWITCH) {
                break;
            }
            stroke(&mut rt, Key::Tab);
        }
        assert_eq!(focused(&rt).as_deref(), Some(SWITCH), "{size:?}");
        rest(&mut rt);
        let switch = get(&rt, SWITCH);
        assert!(switch.visible[3] >= 24., "{size:?} {:?}", switch.visible);
        let name = "Open the inspector when something is selected";
        for on in [true, false, true] {
            let said = heard::hear(&rt, SWITCH);
            assert_eq!(said.name, name, "{size:?}");
            assert_eq!(said.kind, "CheckBox", "{size:?}");
            let state = [Toggled::False, Toggled::True][on as usize];
            assert_eq!(toggled(&rt, SWITCH), Some(state), "{size:?}");
            let native = &rt.state.settings.preferences.native;
            assert_eq!(native.quiet_selection, !on, "{size:?}");
            stroke(&mut rt, Key::Text(" ".into()));
            rest(&mut rt);
        }
        // Off now. What the selection had opened has gone with the first press.
        assert!(!rt.state.inspecting() && !rt.state.editor.selected.is_empty());
        change(&mut rt, |s| s.dismiss());
        rest(&mut rt);
        let input = of_kind(&rt, Kind::Input);
        choose(&mut rt, &input);
        assert!(!open(&rt), "{size:?}");
    }
}

/// With the user's own keys, or none.
#[test]
fn the_preference_names_the_keys_that_there_are() {
    for (keys, text) in [
        (None, "When this is off, Ctrl+I or its menu opens them."),
        (Some(vec![]), "When this is off, its menu opens them."),
    ] {
        let mut rt = real("preferences", false, WIDE_WINDOW);
        if let Some(keys) = keys {
            let all = &mut rt.state.settings.keybindings;
            all.insert(Command::Inspector.id().into(), keys);
        }
        rt.update(|_, _| {});
        rest(&mut rt);
        let about = get(&rt, SWITCH).description.unwrap_or_default();
        assert!(about.ends_with(text), "{about}");
    }
}

/// The window comes to rest again after the panel has come or gone.
#[test]
fn a_request_draws_no_frame_after_it() {
    let mut rt = real("selected", true, WIDE_WINDOW);
    rt.set_system_reduced_motion(true);
    change(&mut rt, |s| {
        s.session.running = false;
        s.session.status = Status::Stopped;
    });
    for shown in [true, false] {
        ctrl(&mut rt, 'i');
        assert_eq!(open(&rt), shown);
        for _ in 0..8 {
            rt.frame(0.6);
        }
        let soon = rt.next_wake().filter(|wake| wake.as_secs_f64() < 3.);
        assert_eq!(soon, None, "open={shown}");
    }
}
