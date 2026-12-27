//! When a wait that a result started ends (`app\steady.rs`): once the result is on screen,
//! with the next press that counts or the next key that takes the keyboard to another
//! control. What comes before that still waits, and no wait for keys is for the pointer.
use super::keys::{ctrl, effect, every_command, focused, key, on, space, walk, with, WIDE};
use super::presses::{audio, place, real, rest, scene, tap, Point};
use super::{keys::comes, *};
use crate::shortcuts::Command;

fn pass(rt: &mut Runtime<State>, frames: usize) {
    for _ in 0..frames {
        rt.frame(0.016);
    }
}
fn shift_tab(rt: &mut Runtime<State>) {
    let shift = Mods {
        shift: true,
        ..Mods::default()
    };
    with(rt, Key::Tab, shift);
}
fn does(rt: &mut Runtime<State>, command: Command) {
    let mut all = every_command().into_iter();
    let (_, key, mods) = all.find(|(is, ..)| *is == command).expect("its keys");
    with(rt, key, mods);
}
fn clock(rt: &mut Runtime<State>) -> f64 {
    let mut at = 0.;
    rt.update(|_, tx| at = tx.clock());
    at
}

// ---- Another patch ----

/// A saved patch without audio. Somebody has asked for another one and is on the control for
/// that, which is being read. What starts the audio only waits for a scan here.
fn asked() -> Runtime<State> {
    let mut rt = real(scene("editor"), WIDE);
    change(&mut rt, |s| {
        audio(s, Status::Stopped);
        s.session.hosted = false;
        s.session.committed = None;
        s.editor.dirty = false;
        s.files.pending = true;
        s.picker.scanning = true;
        // As Ctrl+C has it with an effect selected.
        let mut copied = s.editor.graph.clone();
        copied.nodes.retain(|n| n.kind == Kind::Plugin);
        copied.connections.clear();
        s.clipboard = Some(copied);
    });
    walk(&mut rt, "active-preset");
    let at = place(&rt, "active-preset");
    rt.pointer_move(at.0, at.1);
    rest(&mut rt);
    rt
}
/// The effect in the other one has another name, and with `moved` another place.
fn another(s: &mut State, moved: bool) {
    let id = effect(s);
    let mut graph = s.editor.graph.clone();
    let node = graph.node_mut(&id).unwrap();
    node.name = "Another take".into();
    if moved {
        node.x += 48.;
    }
    s.files.pending = false;
    s.install_document(graph, Some("Alternate".into()));
    s.notice("Loaded Alternate.");
}
fn title(rt: &Runtime<State>) -> Point {
    let card = format!("node-{}", effect(&rt.state));
    let [x, y, w, _] = get(rt, &card).visible;
    (x + w * 0.34, y + 12.)
}
/// All that the commands below can change.
fn status(rt: &Runtime<State>) -> (serde_json::Value, bool) {
    let editor = &rt.state.editor;
    (editor.graph.to_json(), rt.state.waiting_to_start())
}
/// Results that have nothing to do with any of this go on coming.
fn goes_on(rt: &mut Runtime<State>) {
    comes(rt, 0, |s| s.files.found += 1);
}
const EDITS: [Command; 5] = [
    Command::NudgeRight,
    Command::Bypass,
    Command::Mute,
    Command::Delete,
    Command::ToggleAudio,
];

/// Somebody sees the new patch and clicks a card in it. The next key is for that card, and a
/// command for this patch.
#[test]
fn a_click_on_a_card_of_the_new_patch_is_followed_at_once() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum How {
        Asked,
        ByItself,
        /// The card is somewhere else in it.
        Moved,
        /// Other results come before and after the click.
        Busy,
    }
    std::thread::scope(|threads| {
        for how in [How::Asked, How::ByItself, How::Moved, How::Busy] {
            threads.spawn(move || {
                for command in EDITS {
                    for pause in [0.016, 0.14, 0.25, 0.4] {
                        let case = format!("{how:?}, {command:?}, {pause} s");
                        let mut rt = asked();
                        let since = rt.state.asks_now().filter(|_| how != How::ByItself);
                        rt.update(|s, tx| {
                            s.comes_late(since, tx, |s| another(s, how == How::Moved));
                        });
                        rt.frame(0.016);
                        let began = clock(&mut rt);
                        rt.frame(pause);
                        let at = title(&rt);
                        rt.pointer_move(at.0, at.1);
                        rt.frame(0.016);
                        if how == How::Busy {
                            goes_on(&mut rt);
                        }
                        tap(&mut rt, at);
                        let id = effect(&rt.state);
                        assert_eq!(focused(&rt), format!("node-{id}"), "{case}");
                        assert_eq!(rt.state.editor.selected, [id], "{case}");
                        if how == How::Busy {
                            goes_on(&mut rt);
                        }
                        let before = status(&rt);
                        assert!(clock(&mut rt) < began + 0.5, "{case}");
                        does(&mut rt, command);
                        assert_ne!(status(&rt), before, "{case}");
                    }
                }
            });
        }
    });
}
/// A slow frame can have the click and the key in it.
#[test]
fn a_click_and_a_key_in_one_frame_are_for_the_same_card() {
    let mut rt = asked();
    comes(&mut rt, 3, |s| another(s, false));
    let (x, y) = title(&rt);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    let id = effect(&rt.state);
    does(&mut rt, Command::Delete);
    assert!(rt.state.editor.graph.node(&id).is_none());
}
/// The same for who goes there with the keyboard, from the last control before the board or
/// from the first after it.
#[test]
fn a_key_that_goes_to_a_card_of_the_new_patch_is_followed_at_once() {
    let step = |rt: &mut Runtime<State>, back: bool| {
        if back {
            shift_tab(rt);
        } else {
            key(rt, Key::Tab);
        }
    };
    for back in [false, true] {
        // The way out of the board, the other way round.
        let mut rt = asked();
        let card = format!("node-{}", effect(&rt.state));
        walk(&mut rt, &card);
        while on(&rt).is_some_and(|e| e.path.contains("/board/")) {
            step(&mut rt, !back);
        }
        let from = focused(&rt);
        for command in EDITS {
            let case = format!("{command:?}, from {from}");
            let mut rt = asked();
            walk(&mut rt, &from);
            rest(&mut rt);
            comes(&mut rt, 1, |s| another(s, false));
            let began = clock(&mut rt);
            rt.frame(0.016);
            let card = format!("node-{}", effect(&rt.state));
            while focused(&rt) != card {
                step(&mut rt, back);
                assert!(clock(&mut rt) < began + 0.5, "{case}");
            }
            let before = status(&rt);
            assert!(clock(&mut rt) < began + 0.5, "{case}");
            does(&mut rt, command);
            assert_ne!(status(&rt), before, "{case}");
        }
    }
}
/// A result has selected two effects, and a command would be for both. Somebody who has
/// gone to one of them since has seen that.
#[test]
fn what_a_result_has_selected_takes_a_key_after_the_next_step() {
    for steps in [false, true] {
        let mut rt = asked();
        let card = format!("node-{}", effect(&rt.state));
        walk(&mut rt, &card);
        rest(&mut rt);
        let all = rt.state.editor.graph.nodes.iter().map(|n| n.id.clone());
        let all: Vec<_> = all.collect();
        comes(&mut rt, 2, |s| s.editor.selected = all);
        assert_eq!(focused(&rt), card);
        if steps {
            key(&mut rt, Key::Tab);
            shift_tab(&mut rt);
            assert_eq!(focused(&rt), card);
        }
        let before = status(&rt);
        does(&mut rt, Command::NudgeRight);
        assert_eq!(status(&rt) != before, steps, "steps: {steps}");
    }
}

// ---- The audio ----

/// The stop has been asked for, and somebody is elsewhere until it completes.
fn stops(from: &str) -> Runtime<State> {
    let mut rt = real(scene("editor"), WIDE);
    change(&mut rt, |s| {
        audio(s, Status::Stopping);
        s.session.stop_deadline = Some(std::time::Instant::now() + Duration::from_secs(600));
        s.picker.scanning = true;
        s.editor.dirty = false;
    });
    rest(&mut rt);
    walk(&mut rt, from);
    let at = place(&rt, "active-preset");
    rt.pointer_move(at.0, at.1);
    rest(&mut rt);
    assert_eq!(get(&rt, "run").label.as_deref(), Some("Stopping…"));
    rt
}
fn stopped(s: &mut State) {
    s.session.status = Status::Stopped;
    s.session.stop_deadline = None;
    s.session.pending = false;
    s.session.running = false;
    s.notice("Audio stopped.");
}
/// How somebody goes to the button and presses it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Goes {
    Click,
    /// Other results come in the frame of the click.
    BusyClick,
    TabEnter,
    TabSpace,
    /// Both keys come in one frame.
    TabEnterAtOnce,
    TabShortcut,
    BackShortcut,
    F6Shortcut,
    /// Another button, and then the shortcut.
    ClickShortcut,
    Reader,
}

/// Somebody sees `[ start audio ]`, goes to it and presses it, or goes anywhere and uses
/// the shortcut. That starts it.
#[test]
fn who_goes_to_the_button_for_the_audio_starts_it_at_once() {
    use Goes::*;
    for goes in [
        Click,
        BusyClick,
        TabEnter,
        TabSpace,
        TabEnterAtOnce,
        TabShortcut,
        BackShortcut,
        F6Shortcut,
        ClickShortcut,
        Reader,
    ] {
        for (result, pause) in [(true, 0.016), (true, 0.25), (true, 0.4), (false, 0.25)] {
            let case = format!("{goes:?}, result: {result}, {pause} s");
            let mut rt = stops("headphones");
            if result {
                comes(&mut rt, 0, stopped);
            } else {
                rt.update(|s, _| stopped(s));
            }
            rt.frame(0.016);
            rt.frame(pause);
            assert_eq!(get(&rt, "run").label.as_deref(), Some("Start audio"));
            let (x, y) = place(&rt, "run");
            match goes {
                Click | BusyClick => {
                    rt.pointer_move(x, y);
                    rt.frame(0.016);
                    if goes == BusyClick {
                        goes_on(&mut rt);
                    }
                    tap(&mut rt, (x, y));
                    assert!(!rt.state.steady.refused(), "{case}");
                }
                Reader => {
                    rt.accessibility_action("run", Action::Click, None);
                }
                ClickShortcut => {
                    let at = place(&rt, "zoom-in");
                    rt.pointer_move(at.0, at.1);
                    rt.frame(0.016);
                    tap(&mut rt, at);
                    does(&mut rt, Command::ToggleAudio);
                }
                TabEnterAtOnce => {
                    for key in [Key::Tab, Key::Enter] {
                        let mods = Mods::default();
                        rt.key(KeyEvent { key, mods });
                    }
                }
                _ => {
                    let from = focused(&rt);
                    match goes {
                        BackShortcut => shift_tab(&mut rt),
                        F6Shortcut => key(&mut rt, Key::Function(6)),
                        _ => key(&mut rt, Key::Tab),
                    }
                    assert_ne!(focused(&rt), from, "{case}");
                    match goes {
                        TabEnter => {
                            assert_eq!(focused(&rt), "run");
                            key(&mut rt, Key::Enter);
                        }
                        TabSpace => key(&mut rt, space()),
                        _ => does(&mut rt, Command::ToggleAudio),
                    }
                }
            }
            rt.frame(0.016);
            assert!(rt.state.waiting_to_start(), "{case}");
        }
    }
}
/// The arrows go from row to row in a list, and count where they do.
#[test]
fn an_arrow_that_moves_focus_is_followed_at_once() {
    for (from, press, goes) in [
        ("plugin-0", Key::Down, true),
        ("headphones", Key::Left, false),
    ] {
        let mut rt = stops(from);
        comes(&mut rt, 2, stopped);
        key(&mut rt, press.clone());
        assert_eq!(focused(&rt) != from, goes, "{press:?}");
        does(&mut rt, Command::ToggleAudio);
        assert_eq!(rt.state.waiting_to_start(), goes, "{press:?}");
    }
}

/// The pointer has rested on the button while that turned round. The shield refuses it, as
/// it does for whatever comes up under a pointer, and a press that is refused ends nothing.
#[test]
fn a_pointer_that_rests_on_the_button_starts_nothing() {
    for frames in [0, 1, 2, 12] {
        for result in [true, false] {
            let case = format!("{frames} frames, result: {result}");
            let mut rt = stops("headphones");
            let at = place(&rt, "run");
            rt.pointer_move(at.0, at.1);
            rest(&mut rt);
            if result {
                comes(&mut rt, frames, stopped);
            } else {
                rt.update(|s, _| stopped(s));
                pass(&mut rt, frames);
            }
            tap(&mut rt, at);
            assert!(!rt.state.waiting_to_start(), "{case}");
            if frames > 0 {
                assert!(rt.state.steady.refused(), "{case}");
            }
            does(&mut rt, Command::ToggleAudio);
            assert_eq!(rt.state.waiting_to_start(), !result, "{case}, the shortcut");
            if result {
                rt.frame(0.6);
                tap(&mut rt, at);
                assert!(rt.state.waiting_to_start(), "{case}, later");
            }
        }
    }
}

// ---- What still waits ----

/// What somebody does before the key that acts. None of it goes anywhere.
#[derive(Clone, Copy, Debug, PartialEq)]
enum First {
    Nothing,
    /// Into the field that has the keyboard.
    Letter,
    CtrlC,
    /// Goes to nothing from there.
    Left,
    /// It does nothing itself, as the button has just become another one.
    HeldEnter,
}
/// A key that was on its way when a result came does nothing, also after another key that
/// takes the keyboard nowhere.
#[test]
fn a_key_that_was_on_its_way_waits_whatever_else_was_pressed() {
    use First::*;
    for command in [Command::ToggleAudio, Command::Paste] {
        for first in [Nothing, Letter, CtrlC, Left, HeldEnter] {
            for frames in 0..3 {
                let case = format!("{command:?}, {first:?}, {frames} frames");
                let audio = command == Command::ToggleAudio;
                let from = match first {
                    Letter => "field-plugins",
                    HeldEnter => "run",
                    _ => "headphones",
                };
                let mut rt = if audio { stops(from) } else { asked() };
                if !audio {
                    walk(&mut rt, from);
                    rest(&mut rt);
                }
                if audio {
                    comes(&mut rt, frames, stopped);
                } else {
                    comes(&mut rt, frames, |s| another(s, false));
                }
                match first {
                    Nothing => {}
                    Letter => key(&mut rt, Key::Text("a".into())),
                    CtrlC => with(&mut rt, Key::Command('c'), ctrl(false)),
                    Left => key(&mut rt, Key::Left),
                    HeldEnter => key(&mut rt, Key::Enter),
                }
                assert_eq!(focused(&rt), from, "{case}");
                if first == Letter {
                    assert_eq!(rt.state.files.filter.text, "a", "{case}");
                    if !audio {
                        // There the keys paste into the field.
                        continue;
                    }
                }
                let before = status(&rt);
                does(&mut rt, command);
                assert_eq!(status(&rt), before, "{case}");
                // It is not lost for good.
                rt.frame(0.6);
                does(&mut rt, command);
                assert_ne!(status(&rt), before, "{case}, later");
            }
        }
    }
}
/// Nobody has seen a result in the frame that draws it. Whoever goes somewhere in that one
/// has done it before, and the next one who does has seen it.
#[test]
fn what_is_done_in_the_frame_of_a_result_ends_no_wait_for_it() {
    for click in [false, true] {
        let mut rt = stops("headphones");
        let at = place(&rt, "zoom-in");
        rt.pointer_move(at.0, at.1);
        rest(&mut rt);
        let step = |rt: &mut Runtime<State>| {
            if click {
                tap(rt, at);
                assert!(!rt.state.steady.refused());
            } else {
                key(rt, Key::Tab);
            }
        };
        comes(&mut rt, 0, stopped);
        step(&mut rt);
        does(&mut rt, Command::ToggleAudio);
        assert!(!rt.state.waiting_to_start(), "click: {click}");
        step(&mut rt);
        does(&mut rt, Command::ToggleAudio);
        assert!(rt.state.waiting_to_start(), "click: {click}");
    }
}
