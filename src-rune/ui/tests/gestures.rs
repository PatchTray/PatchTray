//! What is decided as a frame or a press begins holds until that ends (`app\steady.rs`). In
//! one frame the button for the audio acts only on what it read when that began, and a press
//! that was refused does nothing until it is let go.
use super::presses::{audio, place, real, rest, scene, Point};
use super::*;

/// A result does this, and no frame has shown it yet.
fn comes(rt: &mut Runtime<State>, what: impl FnOnce(&mut State)) {
    rt.update(|s, tx| s.comes(tx, what));
}
fn pass(rt: &mut Runtime<State>, frames: usize) {
    for _ in 0..frames {
        rt.frame(0.016);
    }
}
fn stroke(rt: &mut Runtime<State>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
}
fn ctrl(shift: bool) -> Mods {
    Mods {
        cmd: true,
        ctrl: true,
        shift,
        ..Mods::default()
    }
}

// ---- The button for the audio ----

const SIZES: [(f32, f32); 2] = [(1280., 768.), (355., 267.)];
/// What starts the audio or ends it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    Enter,
    Space,
    /// Enter is still down.
    Repeat,
    Reader,
    Pointer,
    /// Ctrl+Shift+P, which is not the button.
    Shortcut,
}
const BUTTON: [Way; 5] = [
    Way::Enter,
    Way::Space,
    Way::Repeat,
    Way::Reader,
    Way::Pointer,
];
impl Way {
    /// No frame goes by.
    fn press(self, rt: &mut Runtime<State>) {
        match self {
            Self::Enter => stroke(rt, Key::Enter, Mods::default()),
            Self::Space => stroke(rt, Key::Text(" ".into()), Mods::default()),
            Self::Repeat => rt.repeat_key(KeyEvent {
                key: Key::Enter,
                mods: Mods::default(),
            }),
            Self::Reader => {
                rt.accessibility_action("run", Action::Click, None);
            }
            Self::Pointer => {
                let (x, y) = place(rt, "run");
                rt.pointer_move(x, y);
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
            }
            Self::Shortcut => stroke(rt, Key::Command('p'), ctrl(true)),
        }
    }
}
/// The audio is off, and nothing opens a device: a start waits for the end of a scan. With
/// `asked` it waits already, and the button takes that back. The keyboard is on it.
fn at_rest(rt: &mut Runtime<State>, asked: bool) {
    rt.pointer_move(1., 1.);
    rt.update(|s, _| {
        audio(s, Status::Stopped);
        s.picker.scanning = true;
        if asked {
            s.start_audio();
        }
    });
    rest(rt);
    for _ in 0..200 {
        let on = now(rt).into_iter().find(|e| e.focused);
        if on.and_then(|e| e.key).as_deref() == Some("run") {
            break;
        }
        stroke(rt, Key::Tab, Mods::default());
        rt.frame(0.016);
    }
    rest(rt);
    let reads = if asked { "Cancel" } else { "Start audio" };
    assert_eq!(get(rt, "run").label.as_deref(), Some(reads));
    assert_eq!(rt.state.waiting_to_start(), asked);
}
/// Both directions in these windows, at the same time.
fn both_ways(check: impl Fn(&mut Runtime<State>, bool, &str) + Sync) {
    std::thread::scope(|threads| {
        for (size, asked) in SIZES.map(|size| [(size, true), (size, false)]).concat() {
            let check = &check;
            threads.spawn(move || {
                let mut rt = real(scene("editor"), size);
                check(&mut rt, asked, &format!("asked: {asked}, {size:?}"));
            });
        }
    });
}

/// Nobody can read the button anew within a frame. Two presses in one do what the first
/// does, whatever each of them comes by. The second would undo it.
#[test]
fn two_presses_in_one_frame_turn_the_audio_round_once() {
    both_ways(|rt, asked, case| {
        for first in [Way::Shortcut].into_iter().chain(BUTTON) {
            if first == Way::Repeat {
                continue;
            }
            for second in BUTTON {
                at_rest(rt, asked);
                first.press(rt);
                second.press(rt);
                for _ in 0..3 {
                    rt.frame(0.016);
                    let waits = rt.state.waiting_to_start();
                    assert_eq!(waits, !asked, "{first:?}, {second:?}, {case}");
                }
            }
        }
        // In the next frame it reads the other thing, and does that.
        for way in [Way::Enter, Way::Space, Way::Reader] {
            at_rest(rt, asked);
            way.press(rt);
            rt.frame(0.016);
            assert_eq!(rt.state.waiting_to_start(), !asked, "{way:?}, {case}");
            way.press(rt);
            rt.frame(0.016);
            assert_eq!(rt.state.waiting_to_start(), asked, "{way:?}, {case}");
        }
    });
}

/// The same for a press right after the menu of the tray, or after a result. The window can
/// have been drawn between them for another reason.
#[test]
fn a_press_in_the_frame_of_the_tray_does_not_undo_what_that_did() {
    both_ways(|rt, asked, case| {
        for (result, drawn) in [(false, false), (false, true), (true, false), (true, true)] {
            for way in [Way::Enter, Way::Space, Way::Reader, Way::Pointer] {
                at_rest(rt, asked);
                if way == Way::Pointer {
                    let (x, y) = place(rt, "run");
                    rt.pointer_move(x, y);
                    rest(rt);
                }
                let turn = |s: &mut State| {
                    if asked {
                        s.stop_audio();
                    } else {
                        s.start_audio();
                    }
                };
                if result {
                    comes(rt, turn);
                } else {
                    rt.update(|s, _| turn(s));
                }
                if drawn {
                    rt.state.notice("Scan complete.");
                    rt.state.notice_expiry = Some(std::time::Instant::now());
                }
                way.press(rt);
                pass(rt, 3);
                let case = format!("{way:?}, result: {result}, drawn: {drawn}, {case}");
                assert_eq!(rt.state.waiting_to_start(), !asked, "{case}");
            }
        }
    });
}

/// The key for the audio has no name on screen. It turns round what there is each time it is
/// pressed, and so also what the button did in the same frame.
#[test]
fn the_key_for_the_audio_turns_it_round_each_time() {
    both_ways(|rt, asked, case| {
        for first in [Way::Shortcut].into_iter().chain(BUTTON) {
            if first == Way::Repeat {
                continue;
            }
            at_rest(rt, asked);
            first.press(rt);
            Way::Shortcut.press(rt);
            pass(rt, 3);
            assert_eq!(rt.state.waiting_to_start(), asked, "{first:?}, {case}");
        }
    });
}

// ---- A press until its end ----

/// The part of a card that a press can drag.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Title,
    /// A cable comes out of it.
    Jack,
}
/// A saved patch without audio, and another one is being read.
fn reads_another() -> Runtime<State> {
    let mut rt = real(scene("editor"), SIZES[0]);
    rt.update(|s, _| {
        s.session.status = Status::Stopped;
        s.session.running = false;
        s.session.hosted = false;
        s.session.committed = None;
        s.editor.dirty = false;
        s.files.pending = true;
    });
    rest(&mut rt);
    rt
}
fn effect(s: &State) -> String {
    let mut nodes = s.editor.graph.nodes.iter();
    let node = nodes.find(|n| n.kind == Kind::Plugin).expect("an effect");
    node.id.clone()
}
fn part(rt: &Runtime<State>, part: Part) -> Point {
    let id = effect(&rt.state);
    match part {
        Part::Title => {
            let [x, y, w, _] = get(rt, &format!("node-{id}")).visible;
            (x + 0.3 * w, y + 10.)
        }
        Part::Jack => place(rt, &format!("source-{id}")),
    }
}
fn zoom_in(rt: &mut Runtime<State>) {
    for _ in 0..4 {
        stroke(rt, Key::Command('='), ctrl(false));
        rt.frame(0.016);
    }
}
/// The other take of the patch is there: the same effect in the same place.
fn patch_comes(rt: &mut Runtime<State>) {
    comes(rt, |s| {
        let graph = s.editor.graph.clone();
        s.files.pending = false;
        s.install_document(graph, Some("Alternate".into()));
        s.notice("Loaded Alternate.");
    });
}
/// The button of the pointer is down there. It goes on and lets go. Says whether a cable was
/// in the hand meanwhile.
fn drag_on(rt: &mut Runtime<State>, (x, y): Point) -> bool {
    let mut cable = false;
    for part in [0.2, 0.5, 1.] {
        rt.pointer_move(x + 70. * part, y + 30. * part);
        rt.frame(0.016);
        cable |= rt.state.editor.patching.is_some();
    }
    rt.pointer_up(x + 70., y + 30.);
    pass(rt, 2);
    cable
}
/// All that a drag could have done to the patch that is there.
fn untouched(rt: &Runtime<State>, before: &serde_json::Value) -> bool {
    let editor = &rt.state.editor;
    editor.graph.to_json() == *before && !editor.dirty && editor.patching.is_none()
}

/// A press comes too early on what has just been uncovered. Whatever comes while the button
/// is still down, nothing of the press acts, and nothing in a patch that comes meanwhile.
#[test]
fn a_refused_press_drags_nothing_in_the_patch_that_comes_before_it_ends() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum How {
        /// The settings closed over it, and the pointer was there.
        Hover,
        /// Nobody saw the pointer coming.
        Finger,
        /// A menu closed over it.
        Menu,
        /// The keyboard brought it there.
        Zoom,
        /// Nothing did, and the press counts.
        Rests,
    }
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Then {
        Nothing,
        Repaint,
        Patch,
    }
    for what in [Part::Title, Part::Jack] {
        for how in [How::Hover, How::Finger, How::Menu, How::Zoom, How::Rests] {
            for then in [Then::Nothing, Then::Repaint, Then::Patch] {
                let case = format!("{what:?}, {how:?}, {then:?}");
                let mut rt = reads_another();
                let mut at = part(&rt, what);
                match how {
                    How::Zoom => {
                        let mut other = reads_another();
                        zoom_in(&mut other);
                        rest(&mut other);
                        at = part(&other, what);
                    }
                    How::Menu => {
                        rt.pointer_move(at.0, at.1);
                        let card = format!("node-{}", effect(&rt.state));
                        rt.update(move |_, tx| tx.focus(card, true));
                        rt.frame(0.016);
                        stroke(&mut rt, Key::ContextMenu, Mods::default());
                    }
                    How::Hover | How::Finger => {
                        stroke(&mut rt, Key::Command(','), ctrl(false));
                        rt.frame(0.016);
                        assert_eq!(rt.state.dialog, Dialog::Preferences, "{case}");
                    }
                    How::Rests => {}
                }
                if how != How::Finger {
                    rt.pointer_move(at.0, at.1);
                }
                rest(&mut rt);
                match how {
                    How::Zoom => zoom_in(&mut rt),
                    How::Rests => {}
                    _ => stroke(&mut rt, Key::Escape, Mods::default()),
                }
                pass(&mut rt, 2);
                assert_eq!(rt.state.dialog, Dialog::None, "{case}");

                rt.pointer_down(at.0, at.1);
                rt.frame(0.016);
                match then {
                    Then::Nothing => {}
                    Then::Repaint => comes(&mut rt, |s| s.files.found += 1),
                    Then::Patch => patch_comes(&mut rt),
                }
                if how == How::Rests && then == Then::Patch {
                    // It counted for the patch that was there: see below.
                    continue;
                }
                let before = rt.state.editor.graph.to_json();
                let cable = drag_on(&mut rt, at);
                let counts = how == How::Rests;
                assert_eq!(cable, counts && what == Part::Jack, "{case}");
                let moved = counts && what == Part::Title;
                assert_eq!(!untouched(&rt, &before), moved, "{case}");
            }
        }
    }
}

/// A drag of something in a patch ends with that, also in the frame in which the next one
/// comes. A level belongs to no patch, and the hand stays on it.
#[test]
fn a_drag_goes_on_to_nothing_in_the_next_patch() {
    for what in [Part::Title, Part::Jack] {
        // The patch comes before the first move, or in the middle.
        for started in [false, true] {
            for frames in 0..3 {
                let case = format!("{what:?}, started: {started}, {frames} frames");
                let mut rt = reads_another();
                let (x, y) = part(&rt, what);
                rt.pointer_move(x, y);
                rest(&mut rt);
                rt.pointer_down(x, y);
                rt.frame(0.016);
                if started {
                    rt.pointer_move(x + 20., y);
                    rt.frame(0.016);
                    let cable = rt.state.editor.patching.is_some();
                    assert_eq!(cable, what == Part::Jack, "{case}");
                }
                patch_comes(&mut rt);
                pass(&mut rt, frames);
                let before = rt.state.editor.graph.to_json();
                assert!(!drag_on(&mut rt, (x, y)), "{case}");
                assert!(untouched(&rt, &before), "{case}");
                // The next one is for this patch.
                rest(&mut rt);
                let at = part(&rt, what);
                rt.pointer_move(at.0, at.1);
                rest(&mut rt);
                rt.pointer_down(at.0, at.1);
                rt.frame(0.016);
                let cable = drag_on(&mut rt, at);
                assert!(cable || !untouched(&rt, &before), "{case}");
            }
        }
    }
    let mut rt = reads_another();
    let (x, y) = place(&rt, "master-level");
    rt.pointer_move(x, y);
    rest(&mut rt);
    rt.pointer_down(x, y);
    rt.frame(0.016);
    patch_comes(&mut rt);
    let before = rt.state.session.output_gain;
    drag_on(&mut rt, (x, y));
    assert!(rt.state.session.output_gain < before);
}
