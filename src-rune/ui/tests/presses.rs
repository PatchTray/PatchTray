//! The rule about presses (`app\steady.rs`) on the controls of this window: what
//! comes under a pointer waits, and nothing that a person means is lost.
use super::*;
use crate::app::AfterSave;
use std::{collections::BTreeMap, time::Instant};

pub(super) type Stage = fn(&mut State);
/// The window as the application runs it: its poll, its keys and its menus.
pub(super) fn real(stage: Stage, size: (f32, f32)) -> Runtime<State> {
    let spec = AppSpec {
        poll: Some(State::poll),
        on_key: Some(State::key_down),
        ..AppSpec::new("PatchTray press tests", size, State::default, view)
    };
    let app = menu::wire(App::new(spec)).init(move || {
        let mut s = State::default();
        stage(&mut s);
        s
    });
    let mut rt = app.headless_runtime(size, Env::new(true, 1.));
    rt.set_wall_time(START);
    rt.window_focus(true);
    rt.frame(0.);
    rest(&mut rt);
    rt
}
/// A result does this. What `update` alone does is the person's own.
pub(super) fn result(rt: &mut Runtime<State>, what: impl FnOnce(&mut State)) {
    rt.update(|s, tx| s.comes(tx, what));
}
/// Who brings something under the pointer. It takes no press before it can be read,
/// whoever that was.
#[derive(Clone, Copy, Debug, PartialEq)]
enum By {
    /// Somebody, with a key.
    Person,
    Result,
}
const BOTH: [By; 2] = [By::Person, By::Result];
fn does(rt: &mut Runtime<State>, by: By, what: impl FnOnce(&mut State)) {
    match by {
        By::Person => rt.update(|s, _| what(s)),
        By::Result => result(rt, what),
    }
}
/// Past every transition and every wait.
pub(super) fn rest(rt: &mut Runtime<State>) {
    rt.frame(0.016);
    rt.frame(0.6);
    rt.frame(0.6);
}
pub(super) fn scene(name: &str) -> Stage {
    let mut all = crate::scenes::SCENES.iter();
    all.find(|(n, _)| *n == name).expect("a scene").1
}
/// Shows another scene in the same window. The pointer is in no one's way.
pub(super) fn show(rt: &mut Runtime<State>, stage: Stage) {
    rt.pointer_move(1., 1.);
    rt.update(|s, tx| {
        *s = State::default();
        stage(s);
        tx.blur();
    });
    rest(rt);
}
pub(super) type Point = (f32, f32);
pub(super) fn tap(rt: &mut Runtime<State>, (x, y): Point) {
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.016);
}
pub(super) fn right_tap(rt: &mut Runtime<State>, (x, y): Point) {
    rt.pointer_move(x, y);
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(0.016);
}
/// The pointer comes to this point and stays there.
pub(super) fn hover(rt: &mut Runtime<State>, (x, y): Point) {
    rt.pointer_move(x, y);
    rest(rt);
}
pub(super) fn middle(e: &ElementInfo) -> Point {
    let [x, y, w, h] = e.visible;
    (x + w / 2., y + h / 2.)
}
#[track_caller]
pub(super) fn place(rt: &Runtime<State>, key: &str) -> Point {
    middle(&get(rt, key))
}
pub(super) fn nodes(rt: &Runtime<State>) -> usize {
    rt.state.editor.graph.nodes.len()
}
fn effect(rt: &Runtime<State>) -> String {
    let mut nodes = rt.state.editor.graph.nodes.iter();
    let effect = nodes.find(|n| n.kind == Kind::Plugin);
    effect.expect("an effect").id.clone()
}
/// The key of the control that a press at this point reaches.
fn under(rt: &Runtime<State>, (x, y): Point) -> Option<String> {
    let mut all = now(rt).into_iter().rev();
    let hit = all.find(|e| {
        let [left, top, w, h] = e.visible;
        e.focusable && x >= left && y >= top && x < left + w && y < top + h
    });
    hit?.key
}

// ---- Every control ----

/// The rule goes through the finished window and takes hits by their path. If the
/// two ever stop agreeing, or a `memo` holds a control that nobody can see from
/// outside, this names the control.
#[test]
fn the_rule_knows_every_control_of_the_window() {
    // In a few windows at the same time, because each scene takes a while to build.
    std::thread::scope(|threads| {
        // In their order. With every fourth one, a menu, the start, `rename-node` and `quit`
        // follow each other, and that trips a check that Rune has for itself in debug builds.
        for all in crate::scenes::SCENES.chunks(crate::scenes::SCENES.len().div_ceil(4)) {
            threads.spawn(move || {
                let mut rt = real(scene("editor"), (1280., 768.));
                for (name, stage) in all {
                    rt.update(|s, _| {
                        *s = State::default();
                        stage(s);
                    });
                    rt.frame(0.016);
                    known(&rt, name);
                }
            });
        }
    });
}
/// How many controls there are in this window. The rule knows each of them, and
/// takes no two for one.
#[track_caller]
fn known(rt: &Runtime<State>, at: &str) -> usize {
    let mut all = BTreeMap::new();
    for e in now(rt) {
        // What scrolls has focus for the keyboard, and takes no press. The same goes for
        // the step where the first run waits for the devices.
        let waits = e.key.as_deref() == Some("input-choices") && e.role == "radiogroup";
        if !e.focusable || e.disabled || waits || ["group", "document"].contains(&e.role) {
            continue;
        }
        let on = rt.state.steady.control(&e.path);
        let on = on.unwrap_or_else(|| panic!("{at}: nothing guards {}", e.path));
        if let Some(other) = all.insert(on, e.path.clone()) {
            panic!("{at}: {} is taken for {other}", e.path);
        }
    }
    all.len()
}

/// Four scenes in one window, one state in place of the other. The menu that the first
/// has brought from another window leaves something behind that Rune does not expect. No
/// way to it is known that somebody could go in the app.
#[test]
#[ignore = "shows an assertion of Rune in debug builds that fails (topo.rs, cache_commit.rs)"]
fn states_that_replace_each_other_trip_an_assertion_of_rune() {
    let mut rt = real(scene("editor"), (1280., 768.));
    for name in ["menu-plugins", "boot", "rename-node", "quit"] {
        let stage = scene(name);
        rt.update(move |s, _| {
            *s = State::default();
            stage(s);
        });
        rt.frame(0.016);
    }
}

/// The menus, which are windows of their own over the main one.
#[test]
fn the_rule_knows_every_line_of_a_menu() {
    for size in [(1280., 768.), (533., 400.)] {
        let mut rt = real(scene("editor"), size);
        for key in ["blank", "node-device-output-1", "plugin-0"] {
            show(&mut rt, scene("editor"));
            let Some(e) = find(&rt, key).filter(|e| e.visible[3] > 10.) else {
                continue;
            };
            let before = known(&rt, key);
            let [x, y, w, _] = e.visible;
            right_tap(&mut rt, (x + w / 2., y + 8.));
            rt.frame(0.016);
            let lines = |rt: &Runtime<State>| {
                let line = |e: &ElementInfo| e.role == "menuitem" && !e.disabled;
                now(rt).iter().filter(|e| line(e)).count()
            };
            let more = lines(&rt);
            assert!(more > 0, "{key} {size:?}");
            assert!(known(&rt, key) >= more.min(before), "{key} {size:?}");
            if key == "blank" {
                // Its list of effects, which a `memo` holds.
                stroke(&mut rt, Key::Text("a".into()));
                stroke(&mut rt, Key::Right);
                rt.frame(0.016);
                assert!(find(&rt, "menu-sub").is_some());
                assert!(lines(&rt) > more, "{size:?}");
                known(&rt, "the list of effects");
            }
        }
    }
}

/// Presses each control of a window once, as a person does who waits in between.
#[test]
fn a_press_that_comes_alone_always_counts() {
    let scenes = [
        ("editor", (1280., 768.), 0),
        ("editor", (1280., 768.), 1),
        ("inspect", (853., 512.), 0),
        ("quit", (533., 400.), 0),
    ];
    std::thread::scope(|threads| {
        for (name, size, part) in scenes {
            threads.spawn(move || {
                let stage = match name {
                    "quit" => |s: &mut State| s.open(Dialog::Quit),
                    name => scene(name),
                };
                let mut rt = real(stage, size);
                let all = now(&rt).into_iter().filter(|e| e.focusable && !e.disabled);
                let all = all.filter(|e| e.visible[2] > 3. && e.visible[3] > 3.);
                let all: Vec<_> = all.map(|e| (e.key.clone(), middle(&e))).collect();
                assert!(all.len() > 3, "{name}");
                for (key, at) in all.into_iter().skip(part).step_by(2) {
                    rt.pointer_move(1., 1.);
                    rt.update(|s, _| {
                        *s = State::default();
                        stage(s);
                    });
                    rt.frame(0.016);
                    rt.frame(0.6);
                    tap(&mut rt, at);
                    assert!(!rt.state.steady.refused(), "{name}: {key:?}");
                }
            });
        }
    });
}

// ---- What has to go on as before ----

#[test]
fn two_quick_presses_on_plus_or_minus_count_twice() {
    for (key, by) in [("gain-down", -2.), ("gain-up", 2.)] {
        let mut rt = real(scene("inspect"), (1280., 768.));
        set_levels(&mut rt, -24.);
        let before = levels(&rt);
        let at = place(&rt, key);
        tap(&mut rt, at);
        tap(&mut rt, at);
        rest(&mut rt);
        let after = levels(&rt);
        let change: f64 = after.iter().zip(before).map(|(a, b)| a - b).sum();
        assert_eq!(change, by, "{key}");
    }
}

#[test]
fn a_double_click_still_resets_a_fader_and_a_knob() {
    let mut rt = real(scene("editor"), (1280., 768.));
    set_levels(&mut rt, 6.);
    let at = place(&rt, "fader-out");
    tap(&mut rt, at);
    tap(&mut rt, at);
    assert_eq!(levels(&rt)[1], 0.);

    let mut rt = real(scene("effect"), (1280., 768.));
    let knob = |e: &ElementInfo| {
        let key = e.key.as_deref().unwrap_or_default();
        key.starts_with("knob-") && e.role == "slider" && whole(e) && !e.disabled
    };
    let e = now(&rt).into_iter().find(knob).expect("a knob");
    let key = e.key.clone().unwrap();
    let value = |rt: &Runtime<State>| -> Vec<_> {
        let s = &rt.state;
        let all = s
            .editor
            .graph
            .nodes
            .iter()
            .filter(|n| n.kind == Kind::Plugin);
        let all = all.flat_map(|n| {
            let ids = s.param_ids(&n.id).to_vec();
            ids.into_iter().map(|id| (n.id.clone(), id))
        });
        let all = all.filter_map(|(node, id)| s.params.param(&node, id));
        all.map(|p| (p.value, p.default)).collect()
    };
    let first = value(&rt);
    // Turned with a drag, which begins right after a press on the same knob.
    let (x, y) = middle(&e);
    tap(&mut rt, (x, y));
    rt.frame(0.6);
    rt.pointer_down(x, y);
    rt.pointer_move(x, y - 40.);
    rt.frame(0.016);
    rt.pointer_up(x, y - 40.);
    rt.frame(0.016);
    let turned = value(&rt);
    assert_ne!(turned, first, "{key}");
    rest(&mut rt);
    tap(&mut rt, (x, y));
    tap(&mut rt, (x, y));
    let i = first.iter().zip(&turned).position(|(a, b)| a != b).unwrap();
    let (now, default) = value(&rt)[i];
    assert!((now - default).abs() < 1e-6, "{key}: {now}, not {default}");
}

#[test]
fn a_double_click_still_selects_a_word_in_a_field() {
    let mut rt = real(scene("editor"), (1280., 768.));
    rt.update(|s, _| s.files.filter = TextEdit::new("reverb"));
    rest(&mut rt);
    let [x, y, _, h] = get(&rt, "field-plugins").rect;
    tap(&mut rt, (x + 24., y + h / 2.));
    tap(&mut rt, (x + 24., y + h / 2.));
    assert_eq!(rt.state.files.filter.selected(), "reverb");
    assert_eq!(focused(&rt).as_deref(), Some("field-plugins"));
}

#[test]
fn a_double_click_still_opens_the_editor_of_a_card() {
    for size in [(1280., 768.), (1600., 900.), (853., 512.)] {
        let mut rt = real(scene("editor"), size);
        let id = effect(&rt);
        rt.update(|s, _| {
            s.session.running = false;
            s.session.status = Status::Stopped;
        });
        rest(&mut rt);
        let before = rt.state.message.clone();
        let [x, y, ..] = get(&rt, &format!("node-{id}")).visible;
        let at = (x + 30., y + 12.);
        tap(&mut rt, at);
        assert_eq!(rt.state.message, before, "one click opens nothing");
        tap(&mut rt, at);
        rt.frame(0.016);
        // Without audio it says why it cannot, and that is how one sees it.
        assert_ne!(rt.state.message, before, "{size:?}");
    }
}

#[test]
fn a_card_can_be_dragged_right_after_a_press() {
    let mut rt = real(scene("editor"), (1280., 768.));
    let drag = |rt: &mut Runtime<State>, id: &str, (x, y): Point| {
        let at = |s: &State| s.editor.graph.node(id).map(|n| (n.x, n.y)).unwrap();
        let before = at(&rt.state);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.frame(0.016);
        for step in 1..=4 {
            rt.pointer_move(x, y + 10. * step as f32);
            rt.frame(0.016);
        }
        rt.pointer_up(x, y + 40.);
        rt.frame(0.016);
        assert_ne!(at(&rt.state), before, "{id}");
    };
    // On the floor, and at once on a card.
    let id = effect(&rt);
    let [x, y, ..] = get(&rt, &format!("node-{id}")).visible;
    let floor = get(&rt, "blank").visible;
    tap(&mut rt, (floor[0] + 30., floor[1] + floor[3] - 60.));
    drag(&mut rt, &id, (x + 30., y + 12.));
    // On the output, and at once on the effect.
    rest(&mut rt);
    let [ox, oy, ..] = get(&rt, "node-device-output-1").visible;
    tap(&mut rt, (ox + 30., oy + 12.));
    let [x, y, ..] = get(&rt, &format!("node-{id}")).visible;
    drag(&mut rt, &id, (x + 30., y + 12.));
}

// ---- What a second press may not do ----

/// The first click adds the effect, and the sound is live. The second is the rest
/// of a double click. Somebody who wants two of them waits a moment. The same goes for
/// the button that adds one without cables.
#[test]
fn a_double_click_in_the_library_adds_one_effect() {
    let mut rt = real(scene("editor"), (1280., 768.));
    let before = nodes(&rt);
    let at = place(&rt, "plugin-0");
    tap(&mut rt, at);
    rt.frame(0.1);
    tap(&mut rt, at);
    rest(&mut rt);
    assert_eq!(nodes(&rt), before + 1);
    tap(&mut rt, at);
    rest(&mut rt);
    assert_eq!(nodes(&rt), before + 2);

    let at = place(&rt, "details-0");
    tap(&mut rt, at);
    rest(&mut rt);
    let at = place(&rt, "unwired-0");
    tap(&mut rt, at);
    rt.frame(0.1);
    tap(&mut rt, at);
    rest(&mut rt);
    assert_eq!(nodes(&rt), before + 3);
}

/// Every way to close a dialog, and a second press where the first one was. What
/// is under the dialog is a library whose rows put effects into the patch.
#[test]
fn nothing_under_a_dialog_takes_the_press_that_follows_its_end() {
    type Way = (&'static str, fn(&mut Runtime<State>, Point));
    fn close(rt: &mut Runtime<State>, key: &str) {
        let at = place(rt, key);
        tap(rt, at);
    }
    // The pointer is at the place of the later press in all of them, except with
    // the two buttons, which are somewhere else.
    let ways: [Way; 6] = [
        ("Escape", |rt, at| {
            hover(rt, at);
            stroke(rt, Key::Escape);
        }),
        ("by itself", |rt, at| {
            hover(rt, at);
            rt.update(|s, _| s.dismiss());
            rt.frame(0.016);
        }),
        ("a result", |rt, at| {
            hover(rt, at);
            result(rt, |s| s.dismiss());
            rt.frame(0.016);
        }),
        ("outside", |rt, at| tap(rt, at)),
        ("cancel", |rt, _| close(rt, "cancel")),
        ("cross", |rt, _| close(rt, "dismiss")),
    ];
    let check = |size: Point, (name, way): Way| {
        let mut rt = real(scene("editor"), size);
        let row = place(&rt, "plugin-0");
        rt.update(|s, _| s.open(Dialog::Save));
        rest(&mut rt);
        // In the small window the dialog lies over the row.
        let [x, y, w, h] = get(&rt, "dialog-Save").visible;
        let over = row.0 >= x && row.0 < x + w && row.1 >= y && row.1 < y + h;
        let inside = name == "outside" && over;
        let button = match name {
            "cancel" => find(&rt, "cancel"),
            "cross" => find(&rt, "dismiss"),
            _ => None,
        };
        if inside || matches!(name, "cancel" | "cross") && button.is_none() {
            return;
        }
        let at = button.map_or(row, |e| middle(&e));
        let before = nodes(&rt);
        way(&mut rt, at);
        assert_eq!(rt.state.dialog, Dialog::None, "{name} {size:?}");
        let (selected, filter) = (rt.state.editor.selected.clone(), focused(&rt));
        rt.frame(0.1);
        tap(&mut rt, at);
        rt.frame(0.016);
        let s = &rt.state;
        assert_eq!(nodes(&rt), before, "{name} {size:?}");
        assert_eq!(s.editor.selected, selected, "{name} {size:?}");
        assert_eq!(focused(&rt), filter, "{name} {size:?}");
        // And the first press after that time is a press like any other.
        rest(&mut rt);
        if at == row {
            tap(&mut rt, row);
            rest(&mut rt);
            assert_eq!(nodes(&rt), before + 1, "{name} {size:?}");
        }
    };
    std::thread::scope(|threads| {
        for size in [(1280., 768.), (640., 480.)] {
            for way in ways {
                threads.spawn(move || check(size, way));
            }
        }
    });
}

/// Windows itself maximizes the window for a double click on its title, and asks no
/// control. So the title is covered there as soon as the dialog over it is gone.
#[test]
fn a_double_click_that_closes_a_dialog_is_none_on_the_title() {
    let title = |rt: &Runtime<State>, (x, y): Point| {
        let hit = rt.core().window_drag_hit_at(x, y);
        format!("{hit:?}").contains("double_click: true")
    };
    for size in [(1280., 768.), (533., 400.)] {
        let mut rt = real(scene("editor"), size);
        let line = (0..size.0 as usize).step_by(8).map(|x| (x as f32, 22.));
        let at = line
            .into_iter()
            .find(|at| title(&rt, *at))
            .expect("a title");
        rt.update(|s, _| s.open(Dialog::Save));
        rest(&mut rt);
        assert!(!title(&rt, at), "it is behind the dialog");
        rt.pointer_move(at.0, at.1);
        rt.pointer_down(at.0, at.1);
        rt.pointer_up(at.0, at.1);
        // In the very frame that draws the window without it.
        rt.frame(0.);
        assert_eq!(rt.state.dialog, Dialog::None, "{size:?}");
        assert!(!title(&rt, at), "{size:?}");
        rt.frame(0.3);
        assert!(!title(&rt, at), "{size:?}");
        rest(&mut rt);
        assert!(title(&rt, at), "{size:?}");
    }
}

/// The pointer goes beside a dialog, where nothing tells the window about it. Then
/// keys close that and open the preferences, with a switch where the pointer rests.
/// Or they come by themselves.
#[test]
fn a_dialog_that_a_key_opens_waits_wherever_the_pointer_went_before() {
    let sizes = [(1280., 768.), (860., 560.)];
    for (size, by) in sizes.into_iter().flat_map(|size| BOTH.map(|by| (size, by))) {
        let mut rt = real(scene("editor"), size);
        rt.update(|s, _| s.open(Dialog::Preferences));
        rest(&mut rt);
        let at = place(&rt, "contrast");
        rt.update(|s, _| s.dismiss());
        rest(&mut rt);
        rt.pointer_move(1., 1.);
        rt.update(|s, _| s.open(Dialog::Save));
        rest(&mut rt);
        hover(&mut rt, at);
        rt.update(|s, _| s.dismiss());
        rest(&mut rt);
        let before = rt.state.contrast;
        does(&mut rt, by, |s| s.open(Dialog::Preferences));
        rt.frame(0.016);
        rt.frame(0.2);
        for (counts, wait) in [(false, 0.6), (true, 0.)] {
            assert_eq!(under(&rt, at).as_deref(), Some("contrast"), "{size:?}");
            rt.pointer_down(at.0, at.1);
            rt.pointer_up(at.0, at.1);
            rt.frame(0.016);
            assert_eq!(rt.state.contrast != before, counts, "{size:?} {by:?}");
            rt.frame(wait);
        }
    }
}

/// A dialog that is gone by itself, and a click on its way to one of its answers.
/// The window was never told that the pointer moved there: the finger is quick.
#[test]
fn a_click_that_was_meant_for_a_dialog_that_ended_does_nothing() {
    let check = |size, by| {
        let mut rt = real(scene("editor"), size);
        let mut below: BTreeMap<_, _> = now(&rt)
            .into_iter()
            .filter(|e| e.focusable && !e.disabled && whole(e))
            .filter_map(|e| Some((e.key.clone()?, middle(&e))))
            .collect();
        below.retain(|key, at| under(&rt, *at).as_ref() == Some(key));
        assert!(below.len() > 10);
        for (key, (x, y)) in below.into_iter().step_by(3) {
            rt.update(|s, _| s.open(Dialog::Learn));
            rt.frame(0.6);
            does(&mut rt, by, |s| s.dismiss());
            rt.frame(0.016);
            let before = (nodes(&rt), rt.state.dialog, rt.state.panel);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.016);
            let s = &rt.state;
            assert_eq!((nodes(&rt), s.dialog, s.panel), before, "{key}");
            assert!(s.steady.refused(), "{key} {size:?} {by:?}");
        }
    };
    std::thread::scope(|threads| {
        for size in [(1280., 768.), (533., 400.)] {
            for by in BOTH {
                threads.spawn(move || check(size, by));
            }
        }
    });
}

/// The strip of a message comes and goes under a pointer that rests. It moves the
/// board, and its own button comes up.
#[test]
fn what_a_message_brings_or_uncovers_waits() {
    BOTH.into_iter().for_each(a_message_comes);
}
fn a_message_comes(by: By) {
    let mut rt = real(scene("editor"), (1280., 768.));
    rt.update(|s, _| s.fail("Could not save settings. Access is denied."));
    rest(&mut rt);
    let at = place(&rt, "dismiss-notice");
    rt.update(|s, _| s.clear_notice());
    hover(&mut rt, at);
    let quiet = under(&rt, at);
    assert_ne!(quiet.as_deref(), Some("dismiss-notice"));
    does(&mut rt, by, |s| {
        s.fail("Could not save settings. Access is denied.")
    });
    rt.frame(0.016);
    assert_eq!(under(&rt, at).as_deref(), Some("dismiss-notice"));
    tap(&mut rt, at);
    assert!(rt.state.error, "nobody has read it yet");
    rest(&mut rt);
    tap(&mut rt, at);
    assert!(!rt.state.error);
    // The second press of that pair is for nothing that came back.
    let selected = rt.state.editor.selected.clone();
    tap(&mut rt, at);
    assert!(rt.state.steady.refused() || under(&rt, at).is_none());
    assert_eq!(rt.state.editor.selected, selected);
}

/// `[ remove ]` and the level come up with the inspector, and what it covered
/// comes back when it goes.
#[test]
fn the_inspector_takes_no_press_as_it_opens_and_gives_none_as_it_closes() {
    std::thread::scope(|threads| {
        for (part, by) in (0..3).flat_map(|part| BOTH.map(|by| (part, by))) {
            threads.spawn(move || inspector_opens_and_closes(part, by));
        }
    });
}
/// With every third of its controls, from this one on.
fn inspector_opens_and_closes(part: usize, by: By) {
    let mut rt = real(scene("editor"), (1280., 768.));
    let id = effect(&rt);
    let open = |rt: &mut Runtime<State>| {
        let id = id.clone();
        does(rt, by, move |s| s.select(&id, false));
    };
    open(&mut rt);
    rest(&mut rt);
    let inside = get(&rt, "inspector").visible;
    let all = now(&rt).into_iter().filter(|e| e.focusable && !e.disabled);
    let all = all.filter(|e| e.path.contains("/inspector/") && whole(e));
    let all: Vec<_> = all.map(|e| (e.key.clone(), middle(&e))).collect();
    assert!(all.len() > 3, "{inside:?}");
    for (key, at) in all.into_iter().skip(part).step_by(3) {
        rt.update(|s, _| s.editor.clear_selection());
        rt.update(|s, _| s.inspector = false);
        hover(&mut rt, at);
        // A key opens it, or a result.
        open(&mut rt);
        rt.frame(0.016);
        let graph = rt.state.editor.graph.to_json();
        tap(&mut rt, at);
        assert!(rt.state.steady.refused(), "{key:?} as it opens, {by:?}");
        assert!(rt.state.inspector, "{key:?}");
        assert!(rt.state.editor.graph.to_json() == graph, "{key:?}");
    }
    // `[ × ]`, and then whatever was behind it.
    rest(&mut rt);
    let cross = place(&rt, "close-inspector");
    tap(&mut rt, cross);
    assert!(!rt.state.inspector);
    let camera = rt.state.editor.camera;
    let (selected, dialog) = (rt.state.editor.selected.clone(), rt.state.dialog);
    tap(&mut rt, cross);
    rest(&mut rt);
    assert_eq!(rt.state.editor.selected, selected);
    assert!(rt.state.dialog == dialog && rt.state.editor.camera == camera);
}

/// A scan finds a plug-in, and every row below it goes down by one.
#[test]
fn a_row_that_comes_under_the_pointer_waits() {
    BOTH.into_iter().for_each(a_row_comes);
}
fn a_row_comes(by: By) {
    let mut rt = real(scene("editor"), (1280., 768.));
    let before = nodes(&rt);
    let at = place(&rt, "plugin-1");
    hover(&mut rt, at);
    does(&mut rt, by, |s| {
        let first = s.files.plugins[1].clone();
        s.files.plugins.insert(
            1,
            crate::library::Plugin {
                name: "Another".into(),
                ..first
            },
        );
        s.files.scan_id += 1;
    });
    rt.frame(0.016);
    tap(&mut rt, at);
    assert_eq!(nodes(&rt), before, "it was another row a moment ago");
    rest(&mut rt);
    tap(&mut rt, at);
    rest(&mut rt);
    assert_eq!(nodes(&rt), before + 1);
}

/// Undo with the keyboard brings a card back under the pointer, or takes it away
/// over a cable. So does a result.
#[test]
fn a_card_that_comes_or_goes_takes_no_press_on_its_way() {
    for by in BOTH {
        let mut rt = real(scene("editor"), (1280., 768.));
        let id = effect(&rt);
        let e = get(&rt, &format!("node-{id}"));
        let at = (e.visible[0] + 30., e.visible[1] + 12.);
        let gone = id.clone();
        rt.update(move |s, _| {
            s.editor.select(&gone, false);
            s.command(crate::shortcuts::Command::Delete);
        });
        hover(&mut rt, at);
        assert!(rt.state.editor.graph.node(&id).is_none());
        if by == By::Person {
            let mods = Mods {
                cmd: true,
                ctrl: true,
                ..Mods::default()
            };
            let key = Key::Command('z');
            rt.key(KeyEvent { key, mods });
        } else {
            result(&mut rt, |s| s.command(crate::shortcuts::Command::Undo));
        }
        rt.frame(0.016);
        let selected = rt.state.editor.selected.clone();
        assert_eq!(under(&rt, at), Some(format!("node-{id}")));
        tap(&mut rt, at);
        assert_eq!(rt.state.editor.selected, selected, "{by:?}");
        assert!(rt.state.steady.refused(), "{by:?}");
    }
}

/// In the smallest window a menu has no room beside its place, and covers it.
#[test]
fn the_second_click_after_a_right_click_chooses_nothing_from_the_menu() {
    let mut rt = real(scene("editor"), (355., 267.));
    let mut met = std::collections::BTreeSet::new();
    for (i, j) in (0..8).flat_map(|i| (0..5).map(move |j| (i, j))) {
        let at = (60. + 34. * i as f32, 55. + 38. * j as f32);
        show(&mut rt, |s| {
            scene("editor")(s);
            s.sidebar = false;
        });
        right_tap(&mut rt, at);
        if find(&rt, "menu").is_none() {
            continue;
        }
        let before = (rt.state.editor.graph.to_json(), rt.state.dialog);
        rt.frame(0.1);
        let entry = under(&rt, at).filter(|key| key.starts_with("menu-"));
        tap(&mut rt, at);
        assert!(
            rt.state.steady.refused() || entry.is_none(),
            "{entry:?} at {at:?}"
        );
        rest(&mut rt);
        let after = (rt.state.editor.graph.to_json(), rt.state.dialog);
        assert!(after == before, "{entry:?} at {at:?}");
        met.extend(entry);
    }
    assert!(met.len() > 1, "a menu never covered its place: {met:?}");
}

/// The list of channels is another one after it is reset.
#[test]
fn a_double_click_on_reset_channel_map_keeps_the_cable() {
    let stage: Stage = |s| {
        scene("editor")(s);
        let cable = s.editor.graph.connections[0].clone();
        s.select_wire(&cable.source, &cable.target);
    };
    for size in [(1280., 768.), (533., 400.)] {
        let mut rt = real(stage, size);
        rt.update(|_, tx| tx.scroll_into_view("default-map"));
        rest(&mut rt);
        let cables = |rt: &Runtime<State>| rt.state.editor.graph.connections.len();
        let (at, before) = (place(&rt, "default-map"), cables(&rt));
        tap(&mut rt, at);
        rt.frame(0.12);
        let below = under(&rt, at);
        tap(&mut rt, at);
        println!("RESET {size:?}: then {below:?}");
        assert_eq!(cables(&rt), before, "{size:?}");
        let same = below.as_deref() == Some("default-map");
        assert!(
            same || below.is_none() || rt.state.steady.refused(),
            "{size:?}"
        );
    }
}

/// A menu opens over the button that it belongs to in a small window, and what is
/// under it comes back when a line is chosen.
#[test]
fn a_menu_takes_no_second_press_and_gives_none() {
    for size in [(1280., 768.), (533., 400.), (355., 267.)] {
        let mut rt = real(scene("editor"), size);
        let Some(key) = ["active-preset", "blank"]
            .into_iter()
            .find(|key| find(&rt, key).is_some_and(|e| e.visible[2] > 20. && e.visible[3] > 20.))
        else {
            panic!("nothing to open at {size:?}");
        };
        let open = if key == "blank" { right_tap } else { tap };
        let at = place(&rt, key);
        open(&mut rt, at);
        assert!(find(&rt, "menu").is_some(), "{key} {size:?}");
        let before = (nodes(&rt), rt.state.dialog, rt.state.message.clone());
        rt.frame(0.1);
        tap(&mut rt, at);
        assert!(rt.state.steady.refused(), "{key} {size:?}");
        rt.frame(0.016);
        let after = (nodes(&rt), rt.state.dialog, rt.state.message.clone());
        assert_eq!(after, before, "{key} {size:?}");
        // The line under a pointer that came to it is chosen by the first press.
        rest(&mut rt);
        if find(&rt, "menu").is_none() {
            open(&mut rt, at);
            rest(&mut rt);
        }
        let line = now(&rt).into_iter().find(|e| {
            let key = e.key.as_deref().unwrap_or_default();
            key.starts_with("menu-") && e.focusable && !e.disabled && whole(e)
        });
        let line = line.expect("a line");
        let at = middle(&line);
        tap(&mut rt, at);
        rt.frame(0.016);
        assert!(!rt.state.steady.refused(), "{:?} {size:?}", line.key);
        let (dialog, graph) = (rt.state.dialog, rt.state.editor.graph.to_json());
        rt.frame(0.1);
        let below = under(&rt, at);
        tap(&mut rt, at);
        let held = below.is_none() || rt.state.steady.refused();
        assert!(held, "{:?} gives a press to {below:?}, {size:?}", line.key);
        rt.frame(0.016);
        assert_eq!(rt.state.dialog, dialog, "{size:?}");
        assert!(rt.state.editor.graph.to_json() == graph, "{size:?}");
    }
}

/// The row of a shortcut grows when it waits for keys, and the button that was
/// pressed goes on to say that it cancels.
#[test]
fn a_double_click_on_a_shortcut_waits_for_its_keys() {
    for size in [(1280., 768.), (860., 560.), (533., 400.)] {
        let mut rt = real(scene("shortcuts"), size);
        let all = now(&rt).into_iter();
        let keys = all.filter(|e| {
            let key = e.key.as_deref().unwrap_or_default();
            e.role == "button" && key.starts_with("shortcut-") && key.ends_with("-0") && whole(e)
        });
        let at = middle(&keys.into_iter().next().expect("a shortcut"));
        tap(&mut rt, at);
        let first = rt.state.recording;
        assert!(first.is_some(), "{size:?}");
        rt.frame(0.1);
        tap(&mut rt, at);
        assert_eq!(rt.state.recording, first, "{size:?}");
        // Later it is what cancels.
        rest(&mut rt);
        let now = first.map(|(command, slot)| format!("shortcut-{}-{slot}", command.id()));
        let at = place(&rt, &now.unwrap());
        tap(&mut rt, at);
        assert_eq!(rt.state.recording, None, "{size:?}");
    }
}

/// The slot that has focus afterwards is scrolled into sight. With the buttons at the
/// top of a small dialog, that brings a slot under the pointer.
#[test]
fn a_double_click_beside_the_slots_selects_no_other_slot() {
    let mut met = 0;
    for size in [(1280., 768.), (533., 400.), (355., 267.)] {
        for key in ["slot-forward", "slot-clear"] {
            let mut rt = real(scene("pages"), size);
            rt.update(|_, tx| tx.scroll_to_bottom_instant("dialog-scroll"));
            rest(&mut rt);
            rt.update(|_, tx| tx.scroll_into_view(key));
            rest(&mut rt);
            let e = get(&rt, key);
            assert!(!e.disabled && e.visible[3] > 10., "{key} {size:?}");
            let at = middle(&e);
            tap(&mut rt, at);
            let (slot, graph) = (rt.state.pages.slot, rt.state.editor.graph.to_json());
            rt.frame(0.1);
            let below = under(&rt, at);
            tap(&mut rt, at);
            if below.as_deref() != Some(key) {
                assert_eq!(rt.state.pages.slot, slot, "{key} {size:?}: {below:?}");
                assert!(rt.state.editor.graph.to_json() == graph, "{key} {size:?}");
                met += usize::from(below.is_some_and(|key| key.starts_with("page-slot-")));
            }
        }
    }
    assert!(met > 0, "no slot ever came under the pointer");
}

/// `[ start ]` becomes `[ stop ]` in the same place while a press is on its way.
#[test]
fn a_button_that_changes_its_action_waits() {
    BOTH.into_iter().for_each(an_action_changes);
}
fn an_action_changes(by: By) {
    let mut rt = real(scene("editor"), (1280., 768.));
    let e = now(&rt).into_iter().find(|e| {
        let name = e.label.as_deref().unwrap_or_default().to_lowercase();
        e.role == "button" && name.starts_with("stop")
    });
    let e = e.expect("a way to stop");
    let at = middle(&e);
    hover(&mut rt, at);
    let shown = |rt: &Runtime<State>| get(rt, e.key.as_deref().unwrap()).label;
    let before = shown(&rt);
    does(&mut rt, by, |s| {
        s.session.running = false;
        s.session.status = Status::Stopped;
    });
    rt.frame(0.016);
    assert_ne!(shown(&rt), before);
    tap(&mut rt, at);
    assert!(rt.state.steady.refused());
}

/// The audio in each state in which the button of the header stops it, or would if
/// it did not wait for that already, and what it reads then.
const STOPS: [(&str, Stage); 5] = [
    ("Stop audio", |s| audio(s, Status::Live)),
    ("Cancel", |s| audio(s, Status::Applying)),
    ("Stop audio", |s| audio(s, Status::Lost)),
    ("Retry stop", |s| audio(s, Status::Stopping)),
    ("Stopping…", |s| {
        audio(s, Status::Stopping);
        s.session.stop_deadline = Some(Instant::now() + Duration::from_secs(60));
    }),
];
/// Nothing of this comes from a press. A stop drops what was to follow a save, and
/// so tells of itself without an engine.
pub(super) fn audio(s: &mut State, status: Status) {
    // Drops a start that still waits.
    s.stop();
    s.session.status = status;
    s.session.running = matches!(status, Status::Live | Status::Applying);
    s.session.pending = status == Status::Applying;
    s.session.stop_deadline = None;
    s.files.after_save = Some(AfterSave::Quit);
}
pub(super) fn stopped(rt: &Runtime<State>) -> bool {
    rt.state.files.after_save.is_none()
}
/// How a press can be on its way while a button gets other words.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    /// The pointer rests there.
    Rests,
    /// Nobody saw the finger coming.
    Finger,
    /// The button of the pointer is down already.
    Down,
    /// It is the second one of a double click.
    Second,
}
const WAYS: [Way; 4] = [Way::Rests, Way::Finger, Way::Down, Way::Second];

/// Shows `from`, then `to` with no press for it, and presses `wait` later, all on
/// the control `key`.
fn press_across(
    rt: &mut Runtime<State>,
    key: &str,
    [from, to]: [(&str, Stage); 2],
    by: By,
    way: Way,
    wait: f64,
) {
    let named = |rt: &Runtime<State>, name: &str| {
        assert_eq!(get(rt, key).label.as_deref(), Some(name), "{way:?}");
    };
    rt.pointer_move(1., 1.);
    rt.update(|s, _| from.1(s));
    rest(rt);
    named(rt, from.0);
    let at = place(rt, key);
    if way != Way::Finger {
        hover(rt, at);
    }
    if way == Way::Second {
        tap(rt, at);
    }
    if way == Way::Down {
        rt.pointer_down(at.0, at.1);
        rt.frame(0.016);
    }
    does(rt, by, to.1);
    rt.frame(0.016);
    rt.frame(0.016);
    named(rt, to.0);
    if wait > 0. {
        rt.frame(wait);
    }
    if way != Way::Down {
        rt.pointer_down(at.0, at.1);
    }
    rt.pointer_up(at.0, at.1);
    rt.frame(0.016);
}
const SIZES: [(f32, f32); 4] = [(1280., 768.), (355., 267.), (853., 512.), (533., 400.)];
/// Runs `check` in windows of these sizes at the same time.
fn in_windows(sizes: &[(f32, f32)], check: impl Fn((f32, f32)) + Sync) {
    std::thread::scope(|threads| {
        for &size in sizes {
            let check = &check;
            threads.spawn(move || check(size));
        }
    });
}

/// `[ cancel ]` becomes `[ stop audio ]` when the audio comes alive, and that one
/// becomes `[ cancel ]` with the next change. Each of them stops it, at once.
#[test]
fn what_stops_the_audio_takes_a_press_whatever_it_reads_by_now() {
    in_windows(&SIZES, |size| {
        let mut rt = real(scene("editor"), size);
        for (i, from) in STOPS.into_iter().enumerate() {
            // The last one only waits. It takes no press, and so no first one.
            let waits = i + 1 == STOPS.len();
            for (j, to) in STOPS[..STOPS.len() - 1].iter().enumerate() {
                for (way, by) in WAYS.into_iter().flat_map(|way| BOTH.map(|by| (way, by))) {
                    if i == j || waits && way == Way::Down {
                        continue;
                    }
                    press_across(&mut rt, "run", [from, *to], by, way, 0.);
                    let (from, to) = (from.0, to.0);
                    assert!(stopped(&rt), "{from} to {to}, {way:?}, {by:?}, {size:?}");
                }
            }
        }
    });
}

/// The button that starts the audio stays another one. A press that was meant to
/// stop never starts, and one that was meant to start stops nothing that came alive
/// by itself.
#[test]
fn a_press_to_stop_never_starts_and_one_to_start_never_stops() {
    // Without a scan the start would go on to the device at once.
    let start: (&str, Stage) = ("Start audio", |s| {
        audio(s, Status::Stopped);
        s.picker.scanning = true;
    });
    in_windows(&SIZES[..2], |size| {
        let mut rt = real(scene("editor"), size);
        for stop in STOPS {
            let waits = stop.0 == "Stopping…";
            for (way, by) in WAYS.into_iter().flat_map(|way| BOTH.map(|by| (way, by))) {
                for (wait, counts) in [(0., false), (0.2, false), (0.7, true)] {
                    // However long the button stays down, it was meant for the other.
                    let counts = counts && way != Way::Down;
                    let at = format!("{}, {way:?}, {by:?}, {wait} s, {size:?}", stop.0);
                    press_across(&mut rt, "run", [stop, start], by, way, wait);
                    assert_eq!(rt.state.waiting_to_start(), counts, "to start: {at}");
                    if !waits {
                        press_across(&mut rt, "run", [start, stop], by, way, wait);
                        assert_eq!(stopped(&rt), counts, "to stop: {at}");
                    }
                }
            }
        }
        // The second press of a double click does not take the start back either.
        rt.pointer_move(1., 1.);
        rt.update(|s, _| start.1(s));
        rest(&mut rt);
        let at = place(&rt, "run");
        tap(&mut rt, at);
        assert_eq!(get(&rt, "run").label.as_deref(), Some("Cancel"));
        tap(&mut rt, at);
        assert!(rt.state.waiting_to_start(), "{size:?}");
        rt.frame(0.6);
        tap(&mut rt, at);
        assert!(!rt.state.waiting_to_start(), "{size:?}");
    });
}

/// The audio can change between two frames. Until the button is drawn again it reads
/// as before, and does that or nothing: one that reads stop never starts the audio,
/// and one that reads start never stops it or takes a start back.
#[test]
fn the_button_does_what_it_reads_before_it_is_drawn_again() {
    let start: (&str, Stage) = ("Start audio", |s| {
        audio(s, Status::Stopped);
        // Without a scan the start would go on to the device at once.
        s.picker.scanning = true;
    });
    let waits: (&str, Stage) = ("Cancel", |s| {
        audio(s, Status::Stopped);
        s.picker.scanning = true;
        s.start_audio();
    });
    // The last one of the first takes no press at all.
    let stops = [&STOPS[..STOPS.len() - 1], &[waits]].concat();
    const BY: [(&str, By); 8] = [
        ("a pointer", By::Person),
        ("a pointer", By::Result),
        ("a finger", By::Person),
        ("a finger", By::Result),
        ("Enter", By::Person),
        ("Enter", By::Result),
        ("a screen reader", By::Person),
        ("a screen reader", By::Result),
    ];
    in_windows(&SIZES, |size| {
        let mut rt = real(scene("editor"), size);
        let mut press = |from: (&str, Stage), to: (&str, Stage), (by, who): (&str, By), drawn| {
            rt.pointer_move(1., 1.);
            rt.update(|s, tx| {
                from.1(s);
                s.steady.tab_to(tx, "run", true);
            });
            rest(&mut rt);
            assert_eq!(get(&rt, "run").label.as_deref(), Some(from.0));
            let (x, y) = place(&rt, "run");
            if by == "a pointer" {
                hover(&mut rt, (x, y));
            }
            // No frame between them.
            does(&mut rt, who, to.1);
            if drawn {
                // A message is over in the next frame, which draws the window before that
                // handles the press.
                rt.state.notice("Scan complete.");
                rt.state.notice_expiry = Some(Instant::now());
            }
            match by {
                "Enter" => rt.key(KeyEvent {
                    key: Key::Enter,
                    mods: Mods::default(),
                }),
                "a screen reader" => {
                    rt.accessibility_action("run", Action::Click, None);
                }
                _ => {
                    rt.pointer_down(x, y);
                    rt.pointer_up(x, y);
                }
            }
            rt.frame(0.016);
            rt.frame(0.6);
            (
                rt.state.waiting_to_start(),
                stopped(&rt),
                rt.state.started(),
            )
        };
        for (by, drawn) in BY.into_iter().flat_map(|by| [(by, false), (by, true)]) {
            for (i, stop) in stops.iter().enumerate() {
                let at = format!("{} by {by:?}, {size:?}, drawn: {drawn}", stop.0);
                let (.., started) = press(*stop, start, by, drawn);
                assert!(!started, "it reads {at}, and it started");
                let (waiting, stopped, started) = press(start, *stop, by, drawn);
                assert!(started && !stopped, "it reads start, and it stopped {at}");
                // The last one is the start that waits.
                assert_eq!(waiting, i + 1 == stops.len(), "{at}");
            }
            // And it still does what it reads.
            assert!(
                press(start, start, by, drawn).0,
                "{by:?}, {size:?}: it does not start"
            );
            for stop in &stops[..STOPS.len() - 1] {
                let done = press(*stop, *stop, by, drawn).1;
                assert!(done, "{} by {by:?}, {size:?}: it does not stop", stop.0);
            }
            assert!(
                !press(waits, waits, by, drawn).0,
                "{by:?}, {size:?}: it starts"
            );
        }
    });
}

/// With its device lost the audio cannot be started. The inspector says what happens
/// instead, and the button there does nothing: a stop would end the recovery.
#[test]
fn the_inspector_starts_nothing_while_the_device_is_lost() {
    const KEY: &str = "start-from-node";
    let lost: Stage = |s| {
        scene("effect")(s);
        audio(s, Status::Lost);
    };
    in_windows(&SIZES, |size| {
        let mut rt = real(lost, size);
        for looks in [true, false] {
            show(&mut rt, lost);
            rt.update(|s, tx| {
                s.session.device.as_mut().unwrap().auto_reconnect = looks;
                tx.scroll_into_view(KEY);
            });
            rest(&mut rt);
            let at = format!("{size:?}, looks for it {looks}");
            // The reason is in sight beside it, and read out with it.
            // It is drawn as `plugin`.
            let words = get(&rt, "start-needs").text.unwrap();
            let words = words.replace("plugin", "plug-in");
            let reason = if looks {
                "Audio disconnected. The plug-in and its controls load when the device is back."
            } else {
                crate::app::RECONNECT_OFF
            };
            assert_eq!(words, reason, "{at}");
            let tree = rt.accessibility_tree();
            let mut nodes = tree.nodes.iter().map(|(_, node)| node);
            let node = nodes.find(|node| node.author_id() == Some(KEY)).unwrap();
            assert!(node.is_disabled(), "{at}");
            assert_eq!(node.description(), Some(reason), "{at}");
            for by in ["a press", "Enter", "a screen reader"] {
                let point = place(&rt, KEY);
                match by {
                    "a press" => tap(&mut rt, point),
                    "Enter" => {
                        rt.update(|s, tx| s.steady.tab_to(tx, KEY, true));
                        rt.frame(0.016);
                        stroke(&mut rt, Key::Enter);
                    }
                    _ => {
                        rt.accessibility_action(KEY, Action::Click, None);
                        rt.frame(0.016);
                    }
                }
                rt.frame(0.6);
                assert!(!stopped(&rt), "{at}, {by}: it stopped");
                assert_eq!(rt.state.session.status, Status::Lost, "{at}, {by}");
                assert!(!rt.state.waiting_to_start(), "{at}, {by}: it started");
            }
        }
        // Once it is stopped, the same button starts it.
        rt.update(|s, tx| {
            audio(s, Status::Stopped);
            s.picker.scanning = true;
            tx.scroll_into_view(KEY);
        });
        rest(&mut rt);
        let at = place(&rt, KEY);
        tap(&mut rt, at);
        assert!(rt.state.waiting_to_start(), "{size:?}");
    });
}

/// The button reads the same while the start waits for the driver. Whatever presses
/// it again, that start goes on. What takes it back is `[ cancel ]` in the header.
#[test]
fn what_starts_the_audio_from_the_inspector_starts_it_once() {
    let waits: Stage = |s| {
        scene("effect")(s);
        audio(s, Status::Stopped);
        s.picker.scanning = true;
    };
    const KEY: &str = "start-from-node";
    in_windows(&SIZES, |size| {
        let mut rt = real(waits, size);
        for again in ["soon", "later", "by Enter", "by a screen reader"] {
            show(&mut rt, waits);
            rt.update(|_, tx| tx.scroll_into_view(KEY));
            rest(&mut rt);
            let at = place(&rt, KEY);
            tap(&mut rt, at);
            assert!(rt.state.waiting_to_start(), "{size:?}: the first press");
            rt.frame(if again == "later" { 0.8 } else { 0.1 });
            match again {
                "by Enter" => {
                    rt.update(|s, tx| s.steady.tab_to(tx, KEY, true));
                    rt.frame(0.016);
                    stroke(&mut rt, Key::Enter);
                }
                "by a screen reader" => {
                    rt.accessibility_action(KEY, Action::Click, None);
                    rt.frame(0.016);
                }
                _ => tap(&mut rt, at),
            }
            let s = &rt.state;
            assert!(s.waiting_to_start(), "{again}, {size:?}: {}", s.message);
        }
        // It can be taken back in the header, and then started again from here.
        let cancel = place(&rt, "run");
        rt.frame(0.8);
        tap(&mut rt, cancel);
        assert!(!rt.state.waiting_to_start(), "{size:?}");
        rest(&mut rt);
        let at = place(&rt, KEY);
        tap(&mut rt, at);
        assert!(rt.state.waiting_to_start(), "{size:?}: after a cancel");
    });
}

/// This one starts the audio too, once the file is unblocked, and reads the same
/// until then.
#[test]
fn a_double_click_on_unblock_and_retry_asks_once() {
    const KEY: &str = "retry-blocked";
    in_windows(&SIZES, |size| {
        // Without the message of a failed start, which lies over a small window.
        let mut rt = real(scene("blocked-live"), size);
        let id = effect(&rt);
        rt.update(|s, tx| {
            audio(s, Status::Stopped);
            s.select(&id, false);
            tx.scroll_into_view(KEY);
        });
        rest(&mut rt);
        let at = place(&rt, KEY);
        for refused in [false, true] {
            assert_eq!(under(&rt, at).as_deref(), Some(KEY), "{size:?}");
            tap(&mut rt, at);
            assert_eq!(rt.state.steady.refused(), refused, "{size:?}");
            rt.frame(0.1);
        }
    });
}

/// The same button over a patch that opens, when the driver never said that the
/// audio stopped: it reads as before then, and tries again.
#[test]
fn a_stop_can_be_tried_again_at_once_while_a_patch_opens() {
    in_windows(&SIZES, |size| {
        let mut rt = real(scene("opening-patch"), size);
        let stopping = ("Stopping audio…", STOPS[4].1);
        let again = ("Cancel and stop audio", STOPS[3].1);
        for (way, by) in [Way::Rests, Way::Finger, Way::Second]
            .into_iter()
            .flat_map(|way| BOTH.map(|by| (way, by)))
        {
            press_across(&mut rt, "cancel-load", [stopping, again], by, way, 0.);
            assert!(stopped(&rt), "{way:?}, {by:?}, {size:?}");
        }
    });
}

/// The window comes to rest again after each of these waits.
#[test]
fn a_wait_asks_for_no_frame_after_it() {
    BOTH.into_iter().for_each(a_wait_ends);
}
fn a_wait_ends(by: By) {
    let mut rt = real(scene("editor"), (1280., 768.));
    rt.set_system_reduced_motion(true);
    rt.update(|s, _| {
        s.session.running = false;
        s.session.status = Status::Stopped;
        // A message goes by the time of day, and what is left of its wait here.
        s.notice_expiry = None;
    });
    rt.frame(6.);
    rest(&mut rt);
    let at = place(&rt, "plugin-0");
    hover(&mut rt, at);
    rt.update(|s, _| s.open(Dialog::Save));
    rt.frame(0.016);
    does(&mut rt, by, |s| s.dismiss());
    rt.frame(0.016);
    rt.frame(0.016);
    assert!(rt.state.steady.shielded(1280., 768.).is_some());
    for _ in 0..4 {
        rt.frame(0.3);
    }
    assert_eq!(rt.state.steady.shielded(1280., 768.), None);
    assert_eq!(frames(&mut rt), 0, "next {:?}", rt.next_wake());
}
/// How often a host would draw within three seconds.
fn frames(rt: &mut Runtime<State>) -> usize {
    let (mut time, mut count) = (0., 0);
    while let Some(wake) = rt.next_wake().map(|wake| wake.as_secs_f64()) {
        time += wake.max(0.001);
        if time > 3. {
            break;
        }
        rt.frame(wake);
        count += 1;
    }
    count
}

/// All that can bring up a dialog or a question, with a click on its way to what comes to
/// lie there. It does nothing before it can be read, whoever opened that and by what. Only
/// a pointer that has gone there since then does not wait, but for a question it does.
#[test]
fn whatever_opens_a_dialog_no_click_counts_before_it_can_be_read() {
    type Way = (&'static str, fn(&mut Runtime<State>, bool));
    /// Opens the menu for it, and goes to its line with the keys.
    fn line(rt: &mut Runtime<State>, asks: bool) -> &'static str {
        if asks {
            let at = place(rt, "active-preset");
            tap(rt, at);
        } else {
            let e = get(rt, "status-bar").visible;
            right_tap(rt, (e[0] + 3., e[1] + e[3] / 2.));
        }
        rest(rt);
        ["menu-settings", "menu-new"][usize::from(asks)]
    }
    const RESTS: [Way; 5] = [
        ("a shortcut", |rt, asks| {
            let key = Key::Command(if asks { 'n' } else { ',' });
            let mods = Mods {
                cmd: true,
                ctrl: true,
                ..Mods::default()
            };
            rt.key(KeyEvent { key, mods });
        }),
        ("a line with the keys", |rt, asks| {
            let line = line(rt, asks);
            stroke(rt, Key::Down);
            for _ in 0..12 {
                if focused(rt).as_deref() != Some(line) {
                    stroke(rt, Key::Up);
                }
            }
            assert_eq!(focused(rt).as_deref(), Some(line));
        }),
        ("a screen reader", |rt, asks| {
            let line = line(rt, asks);
            rt.accessibility_action(line, Action::Click, None);
        }),
        ("somebody", |rt, asks| rt.update(|s, _| opens(s, asks))),
        ("a result", |rt, asks| result(rt, |s| opens(s, asks))),
    ];
    // The pointer has been elsewhere for it.
    const GOES: [Way; 2] = [
        ("a press", |rt, asks| {
            let at = if asks {
                let line = line(rt, asks);
                place(rt, line)
            } else {
                place(rt, "settings")
            };
            tap(rt, at);
        }),
        ("a line", |rt, asks| {
            let line = line(rt, asks);
            let at = place(rt, line);
            tap(rt, at);
        }),
    ];
    fn opens(s: &mut State, asks: bool) {
        if asks {
            s.request_document_here(None);
        } else {
            s.open(Dialog::Preferences);
        }
    }
    let stage: Stage = |s| {
        scene("editor")(s);
        s.editor.dirty = true;
    };
    let check = |size, asks: bool| {
        let mut rt = real(stage, size);
        rt.update(move |s, _| opens(s, asks));
        rest(&mut rt);
        let (dialog, key) = [
            (Dialog::Preferences, "contrast"),
            (Dialog::Discard, "discard"),
        ][usize::from(asks)];
        assert_eq!(rt.state.dialog, dialog);
        let at = place(&rt, key);
        let mut wrong = vec![];
        for (goes, (way, brings)) in RESTS
            .map(|way| (false, way))
            .into_iter()
            .chain(GOES.map(|way| (true, way)))
        {
            for finger in [false, true] {
                for wait in [0., 0.45, 0.7] {
                    show(&mut rt, stage);
                    if !finger && !goes {
                        hover(&mut rt, at);
                    }
                    brings(&mut rt, asks);
                    if way == "a line with the keys" {
                        if !finger {
                            hover(&mut rt, at);
                        }
                        rest(&mut rt);
                        stroke(&mut rt, Key::Enter);
                    }
                    rt.frame(0.016);
                    if goes && !finger {
                        rt.pointer_move(at.0, at.1);
                    }
                    if wait > 0. {
                        rt.frame(wait);
                    }
                    let case = format!("{dialog:?} by {way}, finger: {finger}, {wait} s, {size:?}");
                    assert_eq!(rt.state.dialog, dialog, "{case}");
                    assert_eq!(under(&rt, at).as_deref(), Some(key), "{case}");
                    let before = rt.state.contrast;
                    rt.pointer_down(at.0, at.1);
                    rt.pointer_up(at.0, at.1);
                    rt.frame(0.016);
                    let s = &rt.state;
                    let counts = s.dialog != dialog || s.contrast != before;
                    if counts != (wait > 0.5 || goes && !asks) {
                        wrong.push(case);
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    };
    std::thread::scope(|threads| {
        for size in [(1280., 768.), (853., 512.)] {
            for asks in [false, true] {
                threads.spawn(move || check(size, asks));
            }
        }
    });
}
