//! What a result may not do (`app\door.rs`): it does its work, and no key and no press acts
//! on something else because of it. Each of these was found in the finished window.
use super::keys::{comes, effect, every_command, focused, key, load, patch, space, walk, with};
use super::keys::{ctrl, on, WIDE};
use super::presses::{
    audio, hover, middle, place, real, rest, right_tap, scene, show, stopped, tap,
};
use super::*;
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
    time::Instant,
};

/// Ctrl+Shift+P.
fn toggle(rt: &mut Runtime<State>) {
    with(rt, Key::Command('p'), ctrl(true));
}
fn pass(rt: &mut Runtime<State>, frames: usize) {
    for _ in 0..frames {
        rt.frame(0.016);
    }
}
/// Past the time in which nothing can have been read.
fn read(rt: &mut Runtime<State>) {
    rt.frame(0.6);
}

// ---- The audio ----

/// A load is cancelled. The audio has stopped, and what was to start it comes back later
/// than anybody waits for the stop. Whoever presses for a stop as the message goes does not
/// start the audio with that, neither with the shortcut nor on the button.
#[test]
fn nothing_starts_the_audio_as_a_cancelled_load_closes() {
    #[derive(Clone, Copy, Debug)]
    enum How {
        Shortcut,
        Enter,
        Pointer,
    }
    for how in [How::Shortcut, How::Enter, How::Pointer] {
        // Before the message goes, in the frame in which it goes, and in the ones after it.
        for frames in [None, Some(0), Some(1), Some(2), Some(12)] {
            let case = format!("{how:?}, {frames:?} frames");
            let mut rt = real(scene("editor"), WIDE);
            walk(&mut rt, "run");
            let run = place(&rt, "run");
            comes(&mut rt, 1, |s| {
                audio(s, Status::Applying);
                // A start would only wait for this here, as no engine is there.
                s.picker.scanning = true;
                s.session.replacing = true;
            });
            rest(&mut rt);
            key(&mut rt, Key::Tab);
            assert_eq!(focused(&rt), "cancel-load", "{case}");
            comes(&mut rt, 1, |s| {
                s.session.status = Status::Stopping;
                s.session.running = false;
                s.session
                    .cancelling
                    .store(true, std::sync::atomic::Ordering::Release);
                s.session.stop_deadline = Some(Instant::now() + Duration::from_secs(20));
            });
            comes(&mut rt, 1, |s| {
                s.session.status = Status::Stopped;
                s.session.stop_deadline = None;
            });
            hover(&mut rt, run);
            let press = |rt: &mut Runtime<State>| match how {
                How::Shortcut => toggle(rt),
                How::Enter => key(rt, Key::Enter),
                How::Pointer => tap(rt, run),
            };
            if frames.is_none() {
                press(&mut rt);
            }
            comes(&mut rt, 0, |s| {
                s.session.pending = false;
                s.session.replacing = false;
            });
            pass(&mut rt, frames.unwrap_or(1));
            if frames.is_some() {
                press(&mut rt);
            }
            assert!(!rt.state.waiting_to_start(), "{case}");
            // It is no key that is dead: by now it has been read.
            read(&mut rt);
            if matches!(how, How::Enter) {
                walk(&mut rt, "run");
            }
            press(&mut rt);
            assert!(rt.state.waiting_to_start(), "{case}, later");
        }
    }
}

/// Every state of the audio that another one can take the place of by itself, and every way
/// to press the button. Where both end the audio, or both start it, the press counts at
/// once. Otherwise it does nothing.
#[test]
fn a_press_for_the_audio_does_what_it_was_meant_for_or_nothing() {
    const LATE: &str = "has stopped, and what was to start it is not back";
    const STATES: [(&str, Status, bool); 7] = [
        (LATE, Status::Stopped, false),
        ("stopped", Status::Stopped, false),
        ("waits to start", Status::Stopped, true),
        ("starts", Status::Applying, false),
        ("runs", Status::Live, false),
        ("is lost", Status::Lost, false),
        ("did not stop", Status::Stopping, false),
    ];
    fn set(s: &mut State, (name, status, waits): (&str, Status, bool)) {
        audio(s, status);
        s.picker.scanning = true;
        s.session.pending = name == LATE;
        if waits {
            s.start_audio();
        }
    }
    let mut acted = 0;
    for from in STATES {
        for to in STATES {
            for how in ["Enter", "Space", "the pointer", "the shortcut"] {
                for frames in [0, 1, 2] {
                    let case = format!("{} -> {}, {how}, {frames} frames", from.0, to.0);
                    let mut rt = real(scene("editor"), WIDE);
                    comes(&mut rt, 1, |s| set(s, from));
                    rest(&mut rt);
                    walk(&mut rt, "run");
                    let at = place(&rt, "run");
                    hover(&mut rt, at);
                    let was = rt.state.started();
                    comes(&mut rt, frames, |s| set(s, to));
                    let now = |rt: &Runtime<State>| {
                        let s = &rt.state;
                        (s.waiting_to_start(), stopped(rt), s.started())
                    };
                    let before = now(&rt);
                    match how {
                        "Enter" => key(&mut rt, Key::Enter),
                        "Space" => key(&mut rt, space()),
                        // It is somewhere else if the button has got another width.
                        "the pointer" => tap(&mut rt, at),
                        _ => toggle(&mut rt),
                    }
                    let acts = now(&rt) != before;
                    // There is nothing left to stop then, and nothing starts yet.
                    if to.0 == LATE {
                        assert!(!rt.state.waiting_to_start(), "{case}");
                        continue;
                    }
                    // The button is grey in the first of them, and still is as the pointer
                    // goes down in the frame of the change.
                    let grey = from.0 == LATE && how == "the pointer" && frames == 0;
                    assert_eq!(acts, was == before.2 && !grey, "{case}");
                    acted += usize::from(acts);
                }
            }
        }
    }
    assert!(acted > 200, "only {acted}");
}

// ---- Another patch ----

/// The window has asked for another patch without audio, so nothing covers it. The one that
/// comes has a node with the same ID, as every copy of a preset has.
fn asked() -> Runtime<State> {
    let mut rt = real(scene("editor"), WIDE);
    comes(&mut rt, 1, |s| {
        audio(s, Status::Stopped);
        s.session.hosted = false;
        s.session.committed = None;
        s.editor.dirty = false;
        s.files.pending = true;
        s.clipboard = Some(only_effects(s));
    });
    rest(&mut rt);
    rt
}
/// What Ctrl+C has with each effect selected.
fn only_effects(s: &State) -> crate::graph::Graph {
    let mut graph = s.editor.graph.clone();
    graph.nodes.retain(|n| n.kind == Kind::Plugin);
    graph.connections.clear();
    graph
}
fn another(s: &mut State) {
    let mut graph = s.editor.graph.clone();
    let id = effect(s);
    graph.node_mut(&id).unwrap().name = "Another take".into();
    s.files.pending = false;
    s.install_document(graph, Some("Alternate".into()));
}
/// What the patch has of it, for a comparison.
fn kept(rt: &Runtime<State>) -> (serde_json::Value, f64, f64) {
    patch(&rt.state)
}

/// A menu that was opened on the patch before goes with it. Nothing in it acts on the new
/// one, and neither does what focus goes back to.
#[test]
fn a_menu_of_the_patch_before_does_nothing_in_the_next() {
    let on = |rt: &Runtime<State>, what: &str| match what {
        "card" => format!("node-{}", effect(&rt.state)),
        "cable" => {
            let link = &rt.state.editor.graph.connections[0];
            State::cable_key(&link.source, &link.target)
        }
        what => what.to_owned(),
    };
    let menus = [
        ("card", "menu-remove"),
        ("card", "menu-bypass"),
        ("card", "menu-mute"),
        ("card", "menu-duplicate"),
        ("cable", "menu-remove"),
        ("plugin-0", "menu-insert"),
        ("blank", "menu-paste"),
        ("blank", "menu-clear"),
        ("blank", "menu-input"),
    ];
    for (what, line) in menus {
        for how in [
            "Enter",
            "the pointer",
            "Escape and Delete",
            "Escape and Right",
        ] {
            for frames in [0, 1, 2] {
                let case = format!("{line} on {what}, {how}, {frames} frames");
                let mut rt = asked();
                let to = on(&rt, what);
                if what == "blank" {
                    let [x, y, _, h] = get(&rt, &to).visible;
                    right_tap(&mut rt, (x + 30., y + h - 60.));
                } else {
                    walk(&mut rt, &to);
                    key(&mut rt, Key::ContextMenu);
                }
                rest(&mut rt);
                for _ in 0..30 {
                    if focused(&rt) == line {
                        break;
                    }
                    key(&mut rt, Key::Down);
                }
                assert_eq!(focused(&rt), line, "{case}");
                let at = place(&rt, line);
                hover(&mut rt, at);
                comes(&mut rt, 0, another);
                let before = kept(&rt);
                pass(&mut rt, frames);
                if frames > 0 {
                    assert!(find(&rt, "menu").is_none(), "{case}: it is still there");
                }
                match how {
                    "Enter" => key(&mut rt, Key::Enter),
                    "the pointer" => tap(&mut rt, at),
                    "Escape and Delete" => {
                        key(&mut rt, Key::Escape);
                        key(&mut rt, Key::Delete);
                    }
                    _ => {
                        key(&mut rt, Key::Escape);
                        key(&mut rt, Key::Right);
                    }
                }
                pass(&mut rt, 2);
                assert_eq!(kept(&rt), before, "{case}");
                assert_eq!(rt.state.dialog, Dialog::None, "{case}");
                // Nor later: focus is not on a card or a cable that nobody has gone to.
                read(&mut rt);
                for press in [Key::Delete, Key::Right] {
                    key(&mut rt, press);
                }
                let stands = super::keys::on(&rt).map(|e| e.path).unwrap_or_default();
                assert_eq!(kept(&rt), before, "{case}, later, on {stands}");
            }
        }
    }
}

/// The pointer rests on a card, and the card of the next patch comes to the same place. The
/// first press was meant for the one before.
#[test]
fn a_pointer_that_rests_on_a_card_does_nothing_to_that_of_the_next_patch() {
    for what in ["bypass", "mute", "remove", "gui", "node", "source"] {
        for frames in [0, 1, 2] {
            let case = format!("{what}, {frames} frames");
            let mut rt = asked();
            let id = effect(&rt.state);
            let to = format!("{what}-{id}");
            let Some(e) = find(&rt, &to) else {
                assert_eq!(what, "gui", "{case}");
                continue;
            };
            let at = match what {
                "node" => (e.visible[0] + 30., e.visible[1] + 8.),
                _ => middle(&e),
            };
            hover(&mut rt, at);
            comes(&mut rt, 0, |s| {
                // Not one word of it is another one.
                let graph = s.editor.graph.clone();
                s.files.pending = false;
                s.install_document(graph, Some("Alternate".into()));
            });
            let before = kept(&rt);
            pass(&mut rt, frames);
            tap(&mut rt, at);
            assert_eq!(kept(&rt), before, "{case}");
            assert!(rt.state.editor.selected.is_empty(), "{case}");
            assert!(rt.state.editor.patching.is_none(), "{case}");
            read(&mut rt);
            tap(&mut rt, at);
            let editor = &rt.state.editor;
            let chosen = !editor.selected.is_empty() || editor.patching.is_some();
            // The window of an effect only opens while the audio runs.
            let acts = kept(&rt) != before || chosen || what == "gui";
            assert!(acts, "{case}, later");
        }
    }
}

/// Every control in sight in the scenes that show a patch, whatever it is for: the pointer
/// rests on it, or the keyboard is there, and the press lands in the patch that has just
/// come. That stays as it was saved. By the next press it has been read.
#[test]
fn no_control_changes_the_patch_that_has_just_come() {
    const SCENES: [&str; 10] = [
        "editor",
        "inspect",
        "routing",
        "effect",
        "cable",
        "cards",
        "midi",
        "mappings",
        "dozen",
        "failed-live",
    ];
    let shown = |rt: &mut Runtime<State>, stage| {
        show(rt, stage);
        comes(rt, 1, |s| {
            audio(s, Status::Stopped);
            s.session.hosted = false;
            s.session.committed = None;
            s.files.pending = true;
        });
        rest(rt);
    };
    let graph = |rt: &Runtime<State>| {
        let editor = &rt.state.editor;
        (editor.graph.to_json(), editor.patching.clone())
    };
    let (met, wrong) = (Mutex::new(HashSet::new()), Mutex::new(vec![]));
    let later = AtomicUsize::new(0);
    std::thread::scope(|threads| {
        for part in 0..5 {
            let (met, wrong, later) = (&met, &wrong, &later);
            threads.spawn(move || {
                let mut rt = real(scene("editor"), WIDE);
                for name in SCENES.iter().skip(part).step_by(5) {
                    let stage = scene(name);
                    shown(&mut rt, stage);
                    let all = now(&rt).into_iter().filter(|e| {
                        let [x, y, w, h] = e.visible;
                        let pick = rune::Pick::new().interactive(true);
                        let hit = || rt.element_at_with(x + w / 2., y + h / 2., pick);
                        let there = w > 3. && h > 3. && !e.disabled && e.focusable;
                        there && hit().is_some_and(|hit| hit.path.as_str() == e.path)
                    });
                    let all: Vec<_> = all.map(|e| (e.path.clone(), middle(&e))).collect();
                    for (path, at) in all {
                        if !met.lock().unwrap().insert(path.clone()) {
                            continue;
                        }
                        for keys in [false, true] {
                            for frames in [0, 1, 2] {
                                shown(&mut rt, stage);
                                if keys {
                                    let to = path.rsplit('/').next().unwrap().to_owned();
                                    rt.update(|s, tx| s.steady.tab_to(tx, to, true));
                                    rest(&mut rt);
                                    if on(&rt).is_none_or(|e| e.path != path) {
                                        break;
                                    }
                                } else {
                                    hover(&mut rt, at);
                                }
                                let press = |rt: &mut Runtime<State>| match keys {
                                    true => key(rt, Key::Enter),
                                    false => tap(rt, at),
                                };
                                comes(&mut rt, frames, |s| {
                                    let graph = s.editor.graph.clone();
                                    s.files.pending = false;
                                    s.install_document(graph, Some("Alternate".into()));
                                });
                                let before = graph(&rt);
                                press(&mut rt);
                                pass(&mut rt, 2);
                                if graph(&rt) != before {
                                    let how = if keys { "Enter" } else { "the pointer" };
                                    let case = format!("{name}: {path}, {how}, {frames} frames");
                                    wrong.lock().unwrap().push(case);
                                }
                                rt.resolve_popup(None).ok();
                                read(&mut rt);
                                press(&mut rt);
                                let acts = usize::from(graph(&rt) != before);
                                later.fetch_add(acts, Ordering::Relaxed);
                                rt.resolve_popup(None).ok();
                                pass(&mut rt, 1);
                            }
                        }
                    }
                }
            });
        }
    });
    let (wrong, met) = (wrong.into_inner().unwrap(), met.into_inner().unwrap().len());
    let later = later.into_inner();
    println!("{met} controls, and {later} presses changed it later");
    assert!(
        wrong.is_empty(),
        "{} are wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    assert!(met > 150 && later > 40, "{met} controls, {later} presses");
}

/// Every command that changes the patch, as another one comes: whatever covers the window
/// and wherever the keyboard is. Paste is one of them.
#[test]
fn no_command_changes_the_patch_that_has_just_come() {
    let all = every_command().into_iter();
    let all: Vec<_> = all.filter(|(it, ..)| it.changes_patch()).collect();
    assert!(all
        .iter()
        .any(|(it, ..)| *it == crate::shortcuts::Command::Paste));
    let what = |rt: &Runtime<State>| {
        let s = &rt.state;
        (
            kept(rt),
            s.dialog,
            s.editor.patching.clone(),
            s.files.current.clone(),
        )
    };
    std::thread::scope(|threads| {
        for covered in [true, false] {
            for from in ["card", "library"] {
                let (all, what) = (&all, &what);
                threads.spawn(move || {
                    let mut later = 0;
                    for (command, press, mods) in all {
                        for frames in [0, 1, 2] {
                            let case = format!("{command:?} from {from}, covered: {covered}");
                            let case = format!("{case}, {frames} frames");
                            let mut rt = real(scene("editor"), WIDE);
                            super::keys::start(&mut rt, from);
                            let copied = only_effects(&rt.state);
                            rt.state.clipboard = Some(copied);
                            load(&mut rt, covered, |_| {});
                            let before = what(&rt);
                            pass(&mut rt, frames);
                            with(&mut rt, press.clone(), *mods);
                            pass(&mut rt, 2);
                            assert_eq!(what(&rt), before, "{case}");
                            // Whoever goes to a card of the new one means that.
                            read(&mut rt);
                            super::keys::start(&mut rt, from);
                            with(&mut rt, press.clone(), *mods);
                            later += usize::from(what(&rt) != before);
                        }
                    }
                    // Most of them need a card that has focus.
                    let least = if from == "card" { 30 } else { 2 };
                    assert!(later > least, "from {from}, covered: {covered}: {later}");
                });
            }
        }
    });
}
/// To stop the audio is the same in every patch, and is never put off. To start it is not:
/// that would play another patch.
#[test]
fn the_shortcut_for_the_audio_as_another_patch_comes() {
    for frames in [0, 1, 2] {
        let mut rt = real(scene("editor"), WIDE);
        comes(&mut rt, 1, |s| audio(s, Status::Live));
        load(&mut rt, true, |_| {});
        pass(&mut rt, frames);
        toggle(&mut rt);
        assert!(stopped(&rt), "{frames} frames");

        let mut rt = asked();
        comes(&mut rt, 1, |s| s.picker.scanning = true);
        rest(&mut rt);
        comes(&mut rt, frames, another);
        toggle(&mut rt);
        assert!(!rt.state.waiting_to_start(), "{frames} frames");
        read(&mut rt);
        toggle(&mut rt);
        assert!(rt.state.waiting_to_start(), "{frames} frames, later");
    }
}

// ---- What was asked for earlier ----

/// Ctrl+D takes its time with a plug-in that is live. Somebody has gone on with Tab when
/// the copy comes. It comes, and nothing else: focus stays, and the next key acts there.
#[test]
fn a_copy_that_comes_late_calls_nobody_back() {
    use crate::shortcuts::Command;
    let done = |s: &mut State| {
        s.session.capturing = false;
        s.session.hosted = false;
        s.command(Command::Duplicate);
    };
    let window = || {
        let mut rt = real(scene("editor"), WIDE);
        // Two effects, so that Ctrl+B has something to do on another card.
        change(&mut rt, |s| {
            let voice = s.files.plugins[0].clone();
            s.insert(&voice.path, &voice.name, true);
        });
        rest(&mut rt);
        let card = format!("node-{}", effect(&rt.state));
        walk(&mut rt, &card);
        key(&mut rt, Key::Enter);
        with(&mut rt, Key::Command('d'), ctrl(false));
        let asked = rt.state.asks_now();
        comes(&mut rt, 1, |s| s.session.capturing = true);
        (rt, asked, card)
    };
    let back = |rt: &mut Runtime<State>, asked, frames| {
        rt.update(|s, tx| s.comes_late(asked, tx, done));
        pass(rt, frames);
    };
    for frames in [0, 1, 2] {
        // To the next card, and Right moves that one.
        for press in [Key::Right, Key::Command('b')] {
            let case = format!("{press:?}, {frames} frames");
            let (mut rt, asked, first) = window();
            for _ in 0..200 {
                key(&mut rt, Key::Tab);
                let at = focused(&rt);
                let acts = press == Key::Right || at.contains("plugin");
                if at.starts_with("node-") && at != first && acts {
                    break;
                }
            }
            let at = focused(&rt);
            assert!(at.starts_with("node-") && at != first, "{case}: {at}");
            let nodes = rt.state.editor.graph.nodes.len();
            back(&mut rt, asked, frames);
            assert_eq!(rt.state.editor.graph.nodes.len(), nodes + 1, "{case}");
            let id = at.trim_start_matches("node-").to_owned();
            let one = |rt: &Runtime<State>, id: &str| {
                let node = rt.state.editor.graph.node(id).unwrap();
                (node.x, node.bypassed)
            };
            let copy = rt.state.editor.graph.nodes.last().unwrap().id.clone();
            let before = (one(&rt, &id), one(&rt, &copy));
            let mods = match press {
                Key::Command(_) => ctrl(false),
                _ => Mods::default(),
            };
            with(&mut rt, press.clone(), mods);
            assert_eq!(focused(&rt), at, "{case}");
            assert_ne!(one(&rt, &id), before.0, "{case}: the key is lost");
            assert_eq!(one(&rt, &copy), before.1, "{case}: it acts on the copy");
        }
        // On a button, and Enter does what that is for.
        let (mut rt, asked, _) = window();
        walk(&mut rt, "active-preset");
        back(&mut rt, asked, frames);
        key(&mut rt, Key::Enter);
        assert!(rt.popup_menu().is_some(), "{frames} frames");
        // Nobody has done anything meanwhile, and focus goes to the copy.
        let (mut rt, asked, first) = window();
        back(&mut rt, asked, 1);
        pass(&mut rt, 2);
        let at = focused(&rt);
        assert!(at.starts_with("node-") && at != first, "{at}");
        // It was not there when the next key was on its way.
        let before = kept(&rt);
        key(&mut rt, Key::Delete);
        assert_eq!(kept(&rt), before);
        read(&mut rt);
        key(&mut rt, Key::Delete);
        assert_ne!(kept(&rt), before);
    }
}
/// The same with Cut. What had focus goes, and the keyboard is not on the next card then.
#[test]
fn what_is_cut_late_leaves_the_keyboard_on_no_card() {
    for tab in [false, true] {
        let mut rt = real(scene("editor"), WIDE);
        let id = effect(&rt.state);
        walk(&mut rt, &format!("node-{id}"));
        key(&mut rt, Key::Enter);
        let asked = rt.state.asks_now();
        // It does nothing here, but somebody has pressed it.
        key(&mut rt, Key::Escape);
        if tab {
            walk(&mut rt, "active-preset");
        }
        let gone = id.clone();
        rt.update(|s, tx| {
            s.comes_late(asked, tx, |s| {
                s.session.hosted = false;
                s.editor.select(&gone, false);
                s.command(crate::shortcuts::Command::Cut);
            })
        });
        pass(&mut rt, 3);
        assert!(rt.state.editor.graph.node(&id).is_none());
        let wanted = if tab { "active-preset" } else { "fit" };
        assert_eq!(focused(&rt), wanted, "{tab}");
    }
}

// ---- What a button stands for ----

/// The cable is listed again with the same name and another endpoint. `[ select ]` was read
/// for the one before.
#[test]
fn select_in_the_steps_is_for_the_endpoint_that_was_there() {
    let ends = |rt: &Runtime<State>| {
        let device = rt.state.picker.device();
        device.and_then(|d| d.output_endpoint_id.clone())
    };
    for how in ["Enter", "Space", "the pointer"] {
        for frames in [0, 1, 2] {
            let case = format!("{how}, {frames} frames");
            let mut rt = real(scene("other-apps"), WIDE);
            walk(&mut rt, "cable-select");
            let at = place(&rt, "cable-select");
            hover(&mut rt, at);
            let (before, name) = (ends(&rt), get(&rt, "cable-select").label);
            comes(&mut rt, frames, |s| {
                for d in &mut s.picker.catalog.descriptors {
                    if d.output_virtual_cable {
                        d.output_endpoint_id = Some("Another endpoint".into());
                        d.catalog_id.push_str("-new");
                    }
                }
                s.picker.catalog.revision += 1;
            });
            let press = |rt: &mut Runtime<State>| match how {
                "Enter" => key(rt, Key::Enter),
                "Space" => key(rt, space()),
                _ => tap(rt, at),
            };
            press(&mut rt);
            assert_eq!(ends(&rt), before, "{case}");
            assert_eq!(get(&rt, "cable-select").label, name, "{case}");
            read(&mut rt);
            press(&mut rt);
            assert_eq!(ends(&rt).as_deref(), Some("Another endpoint"), "{case}");
        }
    }
}

// ---- In one frame ----

/// A result and a press in the same frame, in both orders. The result wins where it has
/// changed what the press is for, and the person where they were first.
#[test]
fn a_result_and_a_press_in_one_frame() {
    // First the message is over, and what lay under its button has its place.
    let mut rt = real(scene("editor"), WIDE);
    comes(&mut rt, 1, |s| audio(s, Status::Live));
    comes(&mut rt, 0, |s| {
        audio(s, Status::Stopped);
        s.picker.scanning = true;
    });
    toggle(&mut rt);
    assert!(!rt.state.waiting_to_start());
    // The other way round the key has been handled before the result is there.
    let mut rt = real(scene("editor"), WIDE);
    comes(&mut rt, 1, |s| {
        audio(s, Status::Stopped);
        s.picker.scanning = true;
    });
    rest(&mut rt);
    let mods = ctrl(true);
    let press = Key::Command('p');
    rt.key(KeyEvent { key: press, mods });
    comes(&mut rt, 1, |s| s.notice("Scan complete."));
    assert!(rt.state.waiting_to_start());
}
