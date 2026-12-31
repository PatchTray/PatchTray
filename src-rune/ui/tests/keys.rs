//! The rule about keys (`app\steady.rs`) in the whole window, with the keys that somebody
//! presses: none acts on what they did not aim at, and none that they aimed is lost.
use super::presses::{audio, place, real, rest, scene, show, stopped, tap, Stage};
use super::*;
use crate::audio_config::DeviceBackend;
use crate::devices::virtual_cable::fixture::catalog;
use std::sync::Mutex;

pub(super) const WIDE: (f32, f32) = (1280., 768.);
pub(super) fn ctrl(shift: bool) -> Mods {
    Mods {
        cmd: true,
        ctrl: true,
        shift,
        ..Mods::default()
    }
}
pub(super) fn space() -> Key {
    Key::Text(" ".into())
}
pub(super) fn key(rt: &mut Runtime<State>, key: Key) {
    with(rt, key, Mods::default());
}
pub(super) fn with(rt: &mut Runtime<State>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    rt.frame(0.016);
}
pub(super) fn repeat(rt: &mut Runtime<State>, key: Key) {
    rt.repeat_key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    rt.frame(0.016);
}
fn back(rt: &mut Runtime<State>) {
    let shift = Mods {
        shift: true,
        ..Mods::default()
    };
    with(rt, Key::Tab, shift);
}
pub(super) fn on(rt: &Runtime<State>) -> Option<ElementInfo> {
    now(rt).into_iter().find(|e| e.focused)
}
pub(super) fn focused(rt: &Runtime<State>) -> String {
    on(rt).and_then(|e| e.key).unwrap_or_default().to_string()
}
/// Goes to a control as somebody does without a pointer.
#[track_caller]
pub(super) fn walk(rt: &mut Runtime<State>, to: &str) {
    for _ in 0..200 {
        if focused(rt) == to {
            return;
        }
        key(rt, Key::Tab);
    }
    panic!("Tab does not get to {to}");
}
/// The same for the second row of a list. Tab goes to the first, and the arrows go on.
#[track_caller]
fn walk_to_second(rt: &mut Runtime<State>, list: &str) {
    walk(rt, &format!("{list}-0"));
    let to = format!("{list}-1");
    for _ in 0..3 {
        key(rt, Key::Down);
        if focused(rt) == to {
            return;
        }
    }
    panic!("the arrows do not get to {to}");
}
/// A result comes, and is on screen this many frames.
pub(super) fn comes(rt: &mut Runtime<State>, frames: usize, what: impl FnOnce(&mut State)) {
    rt.update(|s, tx| s.comes(tx, what));
    for _ in 0..frames {
        rt.frame(0.016);
    }
}

/// What the person did just before says nothing about the next key. After each of these
/// focus is where it was.
#[derive(Clone, Copy, Debug)]
enum Before {
    Nothing,
    /// To the control before it and back.
    Tab,
    /// Does nothing on a button.
    Left,
}
const BEFORE: [Before; 3] = [Before::Nothing, Before::Tab, Before::Left];
impl Before {
    fn press(self, rt: &mut Runtime<State>) {
        match self {
            Self::Nothing => rest(rt),
            Self::Tab => {
                back(rt);
                key(rt, Key::Tab);
            }
            Self::Left => key(rt, Key::Left),
        }
    }
    /// In a list it is the arrows that go away and back.
    fn press_in_list(self, rt: &mut Runtime<State>) {
        match self {
            Self::Tab => {
                key(rt, Key::Up);
                key(rt, Key::Down);
            }
            Self::Left => {
                key(rt, Key::Down);
                key(rt, Key::Up);
            }
            Self::Nothing => rest(rt),
        }
    }
}

// ---- Exploring ----

/// Every scene in one of a few windows at the same time, in their order.
#[track_caller]
pub(super) fn every_scene(
    act: impl Fn(&mut Runtime<State>, &str, fn(&mut State), &mut Vec<String>) + Sync,
) {
    let wrong = Mutex::new(vec![]);
    std::thread::scope(|threads| {
        for all in crate::scenes::SCENES.chunks(crate::scenes::SCENES.len().div_ceil(4)) {
            let (act, wrong) = (&act, &wrong);
            threads.spawn(move || {
                let mut rt = real(scene("editor"), WIDE);
                let mut own = vec![];
                for (name, stage) in all {
                    act(&mut rt, name, *stage, &mut own);
                }
                wrong.lock().unwrap().extend(own);
            });
        }
    });
    let wrong = wrong.into_inner().unwrap();
    let count = wrong.len();
    assert!(wrong.is_empty(), "{count} are wrong:\n{}", wrong.join("\n"));
}

/// A key for every command that there is.
pub(super) fn every_command() -> Vec<(crate::shortcuts::Command, Key, Mods)> {
    use crate::shortcuts::{resolve, Command};
    let letters = ('a'..='z').chain('0'..='9').chain(",.=+-".chars());
    let mut all: Vec<(Key, Mods)> = letters
        .flat_map(|c| {
            let bare = (Key::Text(c.to_string()), Mods::default());
            let held = [false, true].map(|shift| (Key::Command(c), ctrl(shift)));
            [bare].into_iter().chain(held)
        })
        .collect();
    let arrows = [Key::Left, Key::Right, Key::Up, Key::Down];
    let named = [Key::Delete, Key::PageUp, Key::PageDown];
    let named = named.into_iter().chain(arrows);
    let named = named.chain((1..=12).map(Key::Function));
    all.extend(named.map(|key| (key, Mods::default())));
    let settings = crate::settings::AppSettings::default();
    let mut met: Vec<(Command, Key, Mods)> = vec![];
    for (key, mods) in all {
        let event = KeyEvent {
            key: key.clone(),
            mods,
        };
        let command = resolve(&settings, &event);
        let new = command.filter(|command| met.iter().all(|(other, ..)| other != command));
        met.extend(new.map(|command| (command, key, mods)));
    }
    let known = |command: &Command| met.iter().any(|(other, ..)| other == command);
    let left: Vec<_> = Command::all().filter(|command| !known(command)).collect();
    assert!(left.is_empty(), "no key for {left:?}");
    met
}

// ---- What comes by itself (E1) ----

/// Audio stops by itself while focus is on `[ stop ]`. The key was meant for that, and
/// may not start the audio.
#[test]
fn a_key_for_stop_never_starts_the_audio() {
    let window = || {
        let mut rt = real(scene("editor"), WIDE);
        rt.update(|s, _| {
            s.session.status = Status::Lost;
            s.session.running = false;
            s.picker.scanning = true;
        });
        rest(&mut rt);
        rt
    };
    let stops = |s: &mut State| s.session.status = Status::Stopped;
    for before in BEFORE {
        for frames in 0..4 {
            for press in [Key::Enter, space()] {
                let case = format!("{before:?}, {frames} frames, {press:?}");
                let mut rt = window();
                walk(&mut rt, "run");
                assert!(rt.state.started(), "{case}");
                before.press(&mut rt);
                assert_eq!(focused(&rt), "run", "{case}");
                comes(&mut rt, frames, stops);
                key(&mut rt, press.clone());
                assert!(!rt.state.waiting_to_start(), "{case}");
                rt.frame(0.3);
                key(&mut rt, press.clone());
                assert!(!rt.state.waiting_to_start(), "{case}");
                // By now it has been read.
                rt.frame(0.3);
                key(&mut rt, press);
                assert!(rt.state.waiting_to_start(), "{case}");
            }
        }
    }
    // The shortcut has no name on screen and needs no focus, and the pointer rests there.
    for frames in 0..4 {
        for pointer in [false, true] {
            let case = format!("{frames} frames, the pointer: {pointer}");
            let mut rt = window();
            let at = place(&rt, "run");
            if pointer {
                rt.pointer_move(at.0, at.1);
                rest(&mut rt);
            }
            comes(&mut rt, frames, stops);
            let press = |rt: &mut Runtime<State>| {
                if pointer {
                    tap(rt, at);
                } else {
                    with(rt, Key::Command('p'), ctrl(true));
                }
            };
            press(&mut rt);
            assert!(!rt.state.waiting_to_start(), "{case}");
            rt.frame(0.6);
            press(&mut rt);
            assert!(rt.state.waiting_to_start(), "{case}");
        }
    }
}

/// The other way round: audio comes alive by itself, and a key that was meant to start it
/// does not stop it.
#[test]
fn a_key_for_start_never_stops_the_audio() {
    for frames in 0..4 {
        for press in [Key::Enter, space(), Key::Command('p')] {
            let case = format!("{frames} frames, {press:?}");
            let mut rt = real(scene("editor"), WIDE);
            rt.update(|s, _| audio(s, Status::Stopped));
            rest(&mut rt);
            walk(&mut rt, "run");
            assert!(!rt.state.started(), "{case}");
            comes(&mut rt, frames, |s| audio(s, Status::Live));
            let mods = match press {
                Key::Command(_) => ctrl(true),
                _ => Mods::default(),
            };
            for wait in [0.3, 0.3] {
                with(&mut rt, press.clone(), mods);
                assert!(!stopped(&rt), "{case}");
                rt.frame(wait);
            }
            with(&mut rt, press, mods);
            assert!(stopped(&rt), "{case}");
        }
    }
}

/// The devices come at the first start, and focus goes to the first of them by itself.
#[test]
fn a_key_before_the_first_scan_ends_chooses_no_device() {
    let found = |s: &mut State| {
        s.ready = true;
        s.picker
            .set_catalog(catalog(&["USB", "Headset"], &["Phones"], &[]), None);
    };
    for before in [None, Some(Key::Enter), Some(Key::Left), Some(Key::Tab)] {
        for frames in 0..4 {
            for press in [Key::Enter, space()] {
                let case = format!("{before:?}, {frames} frames, {press:?}");
                let mut rt = real(scene("setup-scanning"), WIDE);
                if let Some(before) = before.clone() {
                    key(&mut rt, before);
                }
                let input = rt.state.picker.input.clone();
                comes(&mut rt, frames, found);
                key(&mut rt, press.clone());
                assert_eq!(rt.state.picker.input, input, "{case}");
                rt.frame(0.6);
                if before == Some(Key::Tab) {
                    continue;
                }
                assert_eq!(focused(&rt), "input-0", "{case}");
                key(&mut rt, press);
                assert_ne!(rt.state.picker.input, input, "{case}");
            }
        }
    }
}

/// A question that nobody asked for has focus on its safe answer. A key that was on its
/// way does not give that either, or nobody would see what was asked.
#[test]
fn a_key_does_not_answer_a_question_that_comes_by_itself() {
    for before in BEFORE {
        for frames in 0..4 {
            let case = format!("{before:?}, {frames} frames");
            let ask = |rt: &mut Runtime<State>| {
                walk(rt, "active-preset");
                before.press(rt);
                comes(rt, frames, |s| s.open_unasked(Dialog::Overwrite));
            };
            for press in [Key::Enter, space()] {
                let mut rt = real(scene("editor"), WIDE);
                ask(&mut rt);
                key(&mut rt, press.clone());
                assert_eq!(rt.state.dialog, Dialog::Overwrite, "{case}, {press:?}");
                rt.frame(0.6);
                key(&mut rt, press.clone());
                assert_eq!(rt.state.dialog, Dialog::None, "{case}, {press:?}");
            }
            // Escape changes nothing, and is never held.
            let mut rt = real(scene("editor"), WIDE);
            ask(&mut rt);
            key(&mut rt, Key::Escape);
            assert_eq!(rt.state.dialog, Dialog::None, "{case}");
            // Nor is Tab, and where that goes was meant.
            let mut rt = real(scene("editor"), WIDE);
            ask(&mut rt);
            rt.frame(0.016);
            rt.state.files.target = "Take".into();
            State::asked_to_write();
            key(&mut rt, Key::Tab);
            key(&mut rt, Key::Enter);
            let asked = State::asked_to_write();
            assert_eq!(
                asked.map(|(name, _)| name).as_deref(),
                Some("Take"),
                "{case}"
            );
        }
    }
}

/// Learning ends without a control, and what it was for has focus again.
#[test]
fn a_key_does_not_go_on_from_a_learn_that_ends_by_itself() {
    for before in [None, Some(Key::Left), Some(Key::Tab)] {
        for frames in 0..4 {
            let case = format!("{before:?}, {frames} frames");
            let mut rt = real(scene("learn-listening"), WIDE);
            assert!(rt.state.learning());
            if let Some(before) = before.clone() {
                key(&mut rt, before);
            }
            comes(&mut rt, frames, |s| {
                assert!(s.on_midi(26, r#"{"token":1,"state":"expired"}"#));
            });
            let was = |rt: &Runtime<State>| (rt.state.learning(), rt.state.dialog);
            let ended = was(&rt);
            key(&mut rt, Key::Enter);
            assert_eq!(was(&rt), ended, "{case}, on {}", focused(&rt));
            assert!(rt.popup_menu().is_none(), "{case}, on {}", focused(&rt));
        }
    }
}

/// The settings of a driver come when it has answered, however soon that is.
#[test]
fn a_key_does_not_press_what_a_driver_brings() {
    use crate::devices::fixture::{caps, pair};
    for before in [Before::Nothing, Before::Left] {
        for frames in 0..4 {
            let case = format!("{before:?}, {frames} frames");
            let mut rt = real(scene("setup"), WIDE);
            change(&mut rt, |s| {
                let mut driver = pair("Studio USB", "Studio USB");
                driver.backend = DeviceBackend::Asio;
                let id = driver.catalog_id.clone();
                s.picker.catalog.descriptors.push(driver);
                s.picker.set_mode(DeviceBackend::Asio);
                s.picker.choose(&id);
                // The first run keeps these settings to itself.
                s.settings.setup.completed = true;
            });
            rest(&mut rt);
            walk(&mut rt, "check-driver");
            // There is no driver to ask here. Without this it would have answered already.
            rt.state.ready = false;
            key(&mut rt, Key::Enter);
            comes(&mut rt, 1, |s| (s.ready, s.picker.probing) = (true, true));
            assert_eq!(focused(&rt), "check-driver", "{case}");
            before.press(&mut rt);
            assert!(!rt.state.advanced, "{case}");
            comes(&mut rt, frames, |s| {
                let device = s.picker.device().unwrap().clone();
                assert!(s.picker.accept(caps(&device)));
            });
            key(&mut rt, Key::Enter);
            assert!(!rt.state.advanced && !rt.state.picker.scanning, "{case}");
            rt.frame(0.6);
            // Any key ends the wait for a control that is not there yet.
            if frames > 0 && matches!(before, Before::Nothing) {
                assert_eq!(focused(&rt), "format", "{case}");
                key(&mut rt, Key::Enter);
                assert!(rt.state.advanced, "{case}");
            }
        }
    }
}

// ---- Loads (E2) ----

pub(super) fn effect(s: &State) -> String {
    let mut nodes = s.editor.graph.nodes.iter();
    let node = nodes.find(|n| n.kind == Kind::Plugin).expect("an effect");
    node.id.clone()
}
/// Another take of the same patch comes, with the same effects in it. The message for
/// that covers the window meanwhile, unless no audio runs.
pub(super) fn load(
    rt: &mut Runtime<State>,
    covered: bool,
    meanwhile: impl FnOnce(&mut Runtime<State>),
) {
    let mut other = rt.state.editor.graph.clone();
    let mut nodes = other.nodes.iter_mut();
    if let Some(node) = nodes.find(|n| n.kind == Kind::Plugin) {
        node.name = "Another take".into();
    }
    if covered {
        change(rt, |s| s.session.replacing = true);
        rest(rt);
        assert!(find(rt, "loading").is_some());
    }
    meanwhile(rt);
    comes(rt, 0, move |s| {
        s.session.replacing = false;
        s.install_document(other, Some("Alternate".into()));
        s.session.committed = Some(s.editor.graph.clone());
    });
}
/// All that a key could change in it.
pub(super) fn patch(s: &State) -> (serde_json::Value, f64, f64) {
    let gains = (s.session.input_gain, s.session.output_gain);
    (s.editor.graph.to_json(), gains.0, gains.1)
}

/// The keyboard is never on a card or a cable of a patch that has just come, and nothing
/// that was on its way changes that patch.
#[test]
fn no_key_changes_a_patch_that_has_just_come() {
    let keys = [
        (Key::Delete, Mods::default()),
        (Key::Backspace, Mods::default()),
        (Key::Command('b'), ctrl(false)),
        (Key::Command('m'), ctrl(true)),
        (Key::Command('x'), ctrl(false)),
        (Key::Command('d'), ctrl(false)),
        (Key::Command('v'), ctrl(false)),
        (Key::Command('z'), ctrl(false)),
        (Key::Left, Mods::default()),
        (Key::Right, Mods::default()),
        (Key::Up, Mods::default()),
        (Key::PageUp, Mods::default()),
        (Key::End, Mods::default()),
        (Key::Enter, Mods::default()),
        (space(), Mods::default()),
    ];
    let mut rt = real(scene("editor"), WIDE);
    for from in ["card", "wire", "master-level", "volume-up"] {
        for covered in [true, false] {
            for (press, mods) in &keys {
                for frames in 0..3 {
                    let case = format!("{from}, covered {covered}, {press:?}, {frames} frames");
                    show(&mut rt, scene("editor"));
                    rt.state.clipboard = Some(rt.state.editor.graph.clone());
                    start(&mut rt, from);
                    load(&mut rt, covered, |_| {});
                    // These two are the same for every patch, if nothing covers them.
                    let level = ["master-level", "volume-up"].contains(&from) && !covered;
                    let before = patch(&rt.state);
                    for _ in 0..frames {
                        rt.frame(0.016);
                    }
                    with(&mut rt, press.clone(), *mods);
                    rt.frame(0.016);
                    let after = patch(&rt.state);
                    assert_eq!(after.0, before.0, "{case}");
                    assert!(level || after == before, "{case}");
                    let stands = on(&rt).map(|e| e.path).unwrap_or_default();
                    assert!(!stands.contains("/board/"), "{case}: {stands}");
                    if covered || !level {
                        assert_eq!(focused(&rt), REST, "{case}");
                    }
                }
            }
        }
    }
}

/// The keyboard is on the effect, on a cable or on a control.
#[track_caller]
pub(super) fn start(rt: &mut Runtime<State>, from: &str) {
    let to = match from {
        "card" => format!("node-{}", effect(&rt.state)),
        "wire" => {
            let link = &rt.state.editor.graph.connections[0];
            State::cable_key(&link.source, &link.target)
        }
        from => from.to_owned(),
    };
    let key = to.clone();
    rt.update(|s, tx| s.steady.tab_to(tx, key, true));
    rt.frame(0.016);
    rt.frame(0.016);
    assert_eq!(focused(rt), to);
}
/// A key that is held while a patch comes goes on to nothing in it.
#[test]
fn a_held_key_changes_nothing_in_a_patch_that_has_come() {
    let mut rt = real(scene("editor"), WIDE);
    for (from, press) in [
        ("master-level", Key::Up),
        ("master-level", Key::PageUp),
        ("volume-up", Key::Enter),
        ("volume-up", space()),
        ("card", Key::Delete),
        ("card", Key::Right),
    ] {
        let case = format!("{from}, {press:?}");
        show(&mut rt, scene("editor"));
        start(&mut rt, from);
        load(&mut rt, true, |rt| key(rt, press.clone()));
        rt.frame(0.016);
        let before = patch(&rt.state);
        for _ in 0..12 {
            rt.frame(0.07);
            repeat(&mut rt, press.clone());
        }
        assert_eq!(patch(&rt.state), before, "{case}");
    }
}

/// The control that a patch was asked for with has focus again when it is there.
#[test]
fn focus_stays_on_the_control_that_asked_for_a_patch() {
    for (stage, from, menu) in [
        ("presets", "preset-1", false),
        ("editor", "active-preset", true),
    ] {
        let mut rt = real(scene(stage), WIDE);
        change(&mut rt, |s| {
            s.editor.dirty = false;
            s.files.presets = ["Alpha", "Broadcast"].map(String::from).to_vec();
        });
        walk(&mut rt, from);
        key(&mut rt, Key::Enter);
        if menu {
            for _ in 0..9 {
                rt.frame(0.016);
                if focused(&rt) == "menu-new" {
                    break;
                }
                key(&mut rt, Key::Down);
            }
            assert_eq!(focused(&rt), "menu-new", "{stage}");
            key(&mut rt, Key::Enter);
        }
        // There is no library here to read it from.
        load(&mut rt, true, |_| {});
        rt.frame(0.016);
        rt.frame(0.016);
        assert_eq!(focused(&rt), from, "{stage}");
        // It is another patch's by now, and the key was for the message.
        assert!(rt.state.steady.key_waits(), "{stage}");
        rt.frame(0.6);
        assert!(!rt.state.steady.key_waits(), "{stage}");
    }
    // Without audio there is nothing to wait for, and nothing covers the window.
    let mut rt = real(scene("presets"), WIDE);
    change(&mut rt, |s| s.editor.dirty = false);
    walk(&mut rt, "new");
    let before = rt.state.editor.revision;
    key(&mut rt, Key::Enter);
    rt.frame(0.016);
    assert!(rt.state.editor.revision > before);
    assert_eq!(focused(&rt), "new");
    assert!(!rt.state.steady.key_waits());
}

// ---- What a row stands for (E3) ----

/// A scan puts another plug-in into a row. Whatever its name has in common with the
/// first, no key and no press that was meant for that adds it.
#[test]
fn a_press_never_adds_another_plugin_than_the_one_that_was_there() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum How {
        Enter,
        Space,
        Pointer,
    }
    for new in ["Gate 2", "Gate-1", "Echo", "Gate 1"] {
        for how in [How::Enter, How::Space, How::Pointer] {
            for before in BEFORE {
                let case = format!("{new}, {how:?}, {before:?}");
                let mut rt = real(scene("coach-add"), WIDE);
                rt.update(|s, _| {
                    let row = s.files.plugins[0].clone();
                    s.files.plugins.push(row);
                    s.files.found = 2;
                    s.files.scan_id += 1;
                    s.files.plugins[1].name = "Gate 1".into();
                    s.files.plugins[1].path = "C:/VST3/Gate 1.vst3".into();
                    s.files.scanning = true;
                });
                rest(&mut rt);
                walk_to_second(&mut rt, "plugin");
                let at = place(&rt, "plugin-1");
                if how == How::Pointer {
                    rt.pointer_move(at.0, at.1);
                    rest(&mut rt);
                }
                before.press_in_list(&mut rt);
                assert_eq!(focused(&rt), "plugin-1", "{case}");
                comes(&mut rt, 1, |s| {
                    s.files.plugins[1].name = new.into();
                    // One has the same name in another folder.
                    s.files.plugins[1].path = format!("D:/VST3/{new}.vst3");
                    s.files.scanning = false;
                    s.files.index = Default::default();
                    s.files.page = 0;
                });
                let count = rt.state.editor.graph.nodes.len();
                let press = |rt: &mut Runtime<State>| match how {
                    How::Enter => key(rt, Key::Enter),
                    How::Space => key(rt, space()),
                    How::Pointer => tap(rt, at),
                };
                press(&mut rt);
                rt.frame(0.1);
                assert_eq!(rt.state.editor.graph.nodes.len(), count, "{case}");
                rt.frame(0.6);
                press(&mut rt);
                rt.frame(0.1);
                assert_eq!(rt.state.editor.graph.nodes.len(), count + 1, "{case}");
            }
        }
    }
}
/// The same with the devices, where a number is all that tells two of them apart.
#[test]
fn a_press_never_chooses_another_device_than_the_one_that_was_there() {
    for pointer in [false, true] {
        for press in [Key::Enter, space()] {
            let case = format!("the pointer: {pointer}, {press:?}");
            let mut rt = real(scene("setup"), WIDE);
            let has = |rt: &mut Runtime<State>, input: &'static str| {
                comes(rt, 1, |s| {
                    s.ready = true;
                    let all = catalog(&["Mic Z", input], &["Phones"], &[]);
                    s.picker.set_catalog(all, None);
                });
            };
            has(&mut rt, "Mic 1");
            rest(&mut rt);
            walk_to_second(&mut rt, "input");
            let at = place(&rt, "input-1");
            if pointer {
                rt.pointer_move(at.0, at.1);
                rest(&mut rt);
            }
            has(&mut rt, "Mic 2");
            let was = rt.state.picker.input.clone();
            let act = |rt: &mut Runtime<State>| {
                if pointer {
                    tap(rt, at);
                } else {
                    key(rt, press.clone());
                }
            };
            act(&mut rt);
            assert_eq!(rt.state.picker.input, was, "{case}");
            rt.frame(0.6);
            act(&mut rt);
            assert_ne!(rt.state.picker.input, was, "{case}");
        }
    }
}

// ---- The first key of all (E4) ----

/// Nothing has focus when the window opens. A key is a key all the same, and the one
/// after it acts at once.
#[test]
fn the_first_keys_in_a_window_are_not_lost() {
    let window = || {
        let mut rt = real(scene("editor"), WIDE);
        change(&mut rt, |s| s.editor.dirty = true);
        rt.update(|_, tx| tx.blur());
        rest(&mut rt);
        assert_eq!(on(&rt).map(|e| e.path), None);
        rt
    };
    for first in [Key::Tab, Key::Function(6)] {
        let mut rt = window();
        key(&mut rt, first.clone());
        let at = focused(&rt);
        assert!(!at.is_empty(), "{first:?}");
        key(&mut rt, Key::Enter);
        rt.frame(0.016);
        let did = rt.state.dialog != Dialog::None || find(&rt, "menu").is_some();
        assert!(did, "{first:?}, then Enter on {at}");
    }
    // A question that a key asks can be answered with the next one.
    let mut rt = window();
    with(&mut rt, Key::Command('n'), ctrl(false));
    assert_eq!(rt.state.dialog, Dialog::Discard);
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.dialog, Dialog::None);
    // Both in one frame, as from somebody who types fast into a window that is slow.
    let mut rt = window();
    for (key, mods) in [
        (Key::Command('n'), ctrl(false)),
        (Key::Enter, Mods::default()),
    ] {
        rt.key(KeyEvent { key, mods });
    }
    rt.frame(0.016);
    rt.frame(0.016);
    assert_eq!(rt.state.dialog, Dialog::None);
}
/// Ctrl+S, a name and Enter, one after the other.
#[test]
fn a_name_that_is_typed_at_once_is_saved_at_once() {
    for nothing in [true, false] {
        let mut rt = real(scene("coach-start"), WIDE);
        if nothing {
            rt.update(|_, tx| tx.blur());
            rest(&mut rt);
        } else {
            walk(&mut rt, "active-preset");
        }
        with(&mut rt, Key::Command('s'), ctrl(false));
        assert_eq!(rt.state.dialog, Dialog::Save);
        for letter in ["A", " ", "B"] {
            key(&mut rt, Key::Text(letter.into()));
        }
        assert_eq!(rt.state.files.name.text, "A B");
        rt.state.message.clear();
        key(&mut rt, Key::Enter);
        // There is no library to write to here, and it says so.
        assert!(!rt.state.message.is_empty(), "focus on nothing: {nothing}");
    }
}
/// More plug-ins than there are on one page of the library.
fn many(s: &mut State) {
    scene("editor")(s);
    s.files.scan_id += 1;
    s.files.plugins = (0..60)
        .map(|i| crate::library::Plugin {
            name: format!("Processor {i:02}"),
            path: format!("C:/VST3/{i}.vst3"),
            vendor: Some("Studio".into()),
        })
        .collect();
}
/// Goes to a control and presses it, unless it is a field.
#[track_caller]
fn go_to(rt: &mut Runtime<State>, to: &'static str, by: Go) {
    match by {
        Go::Pointer => {
            rt.update(|_, tx| tx.scroll_into_view(to));
            rest(rt);
            let at = place(rt, to);
            tap(rt, at);
        }
        Go::Tab => walk(rt, to),
        Go::Back => {
            for _ in 0..40 {
                if focused(rt) != to {
                    back(rt);
                }
            }
            assert_eq!(focused(rt), to);
        }
    }
    if by != Go::Pointer && !to.starts_with("field-") {
        key(rt, Key::Enter);
    }
    rest(rt);
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Go {
    Pointer,
    Tab,
    /// With Shift and Tab. A list that is scrolled takes Tab at what is in sight, so it
    /// does not always come round to the same control.
    Back,
}
/// To go somewhere, and back from there.
const WAYS: [[Go; 2]; 2] = [[Go::Tab, Go::Back], [Go::Pointer; 2]];
/// Focus that comes to a search or leaves it does not turn the page of its list. A new
/// text does, because that is another list.
#[test]
fn a_list_stays_on_its_page_until_its_search_changes() {
    type Page = fn(&State) -> usize;
    let lists: [(Stage, &str, &str, Page); 4] = [
        (many, "next-fx", "field-plugins", |s| s.files.page),
        (
            |s| crate::pages::fixture::open(s, 40),
            "choices-forward",
            "field-pages",
            |s| s.pages.list,
        ),
        (
            |s| {
                crate::pages::fixture::open(s, 40);
                s.dismiss();
                s.inspector = true;
                s.session.running = true;
                s.session.status = crate::app::Status::Live;
                s.refresh_visible_params();
            },
            "next-controls",
            "field-params",
            |s| s.param_page,
        ),
        (
            scene("notices"),
            "credits-next",
            "field-credits",
            |s| match &s.support.notices {
                Some(Ok(book)) => book.page,
                _ => panic!("no notices"),
            },
        ),
    ];
    for (stage, next, field, page) in lists {
        for [there, again] in WAYS {
            let case = format!("{field}, {there:?}");
            let mut rt = real(stage, WIDE);
            go_to(&mut rt, next, there);
            assert_eq!(page(&rt.state), 1, "{case}");
            go_to(&mut rt, field, again);
            assert_eq!(focused(&rt), field, "{case}");
            assert_eq!(page(&rt.state), 1, "{case}: focus came");
            key(&mut rt, Key::Tab);
            assert_ne!(focused(&rt), field, "{case}");
            assert_eq!(page(&rt.state), 1, "{case}: focus left");
            back(&mut rt);
            assert_eq!(focused(&rt), field, "{case}");
            key(&mut rt, Key::Text("o".into()));
            rt.frame(0.016);
            assert_eq!(page(&rt.state), 0, "{case}: a new text");
        }
    }
}
/// The button that clears the search goes away with the text.
#[test]
fn a_search_that_is_cleared_has_focus_and_shows_its_first_page() {
    for [there, again] in WAYS {
        let mut rt = real(many, WIDE);
        go_to(&mut rt, "field-plugins", there);
        key(&mut rt, Key::Text("p".into()));
        go_to(&mut rt, "next-fx", there);
        assert_eq!(rt.state.files.page, 1);
        go_to(&mut rt, "clear-filter", again);
        assert_eq!(rt.state.files.filter.text, "");
        assert_eq!(rt.state.files.page, 0, "{there:?}");
        assert_eq!(focused(&rt), "field-plugins", "{there:?}");
        assert!(find(&rt, "clear-filter").is_none());
    }
}
/// What nobody has asked for has focus, and text goes on into a field all the same.
#[test]
fn text_is_typed_into_a_field_wherever_focus_came_from() {
    let mut rt = real(scene("coach-add"), WIDE);
    rt.update(|s, tx| {
        s.result(None, tx, |_, tx| {
            tx.focus("field-plugins", true);
            true
        });
    });
    rt.frame(0.016);
    rt.frame(0.016);
    assert!(rt.state.steady.key_waits());
    for letter in ["a", " ", "b"] {
        key(&mut rt, Key::Text(letter.into()));
    }
    assert_eq!(rt.state.files.filter.text, "a b");
}
/// Tab brings a card in that is out of view, and the next key is for that card.
#[test]
fn a_card_that_tab_brings_in_takes_the_next_key() {
    for size in [WIDE, (533., 400.)] {
        let mut rt = real(scene("editor"), size);
        change(&mut rt, |s| s.editor.camera.x -= 4000.);
        rest(&mut rt);
        let mut met = 0;
        for _ in 0..200 {
            key(&mut rt, Key::Tab);
            let at = focused(&rt);
            if at.starts_with("node-") {
                let card = at.trim_start_matches("node-").to_owned();
                let x = |rt: &Runtime<State>| rt.state.editor.graph.node(&card).unwrap().x;
                let before = x(&rt);
                key(&mut rt, Key::Right);
                assert_eq!(x(&rt), before + 12., "{at} {size:?}");
                met += 1;
                change(&mut rt, |s| s.editor.camera.x -= 4000.);
                rest(&mut rt);
            }
            if met == 2 {
                break;
            }
        }
        assert_eq!(met, 2, "{size:?}");
    }
}
