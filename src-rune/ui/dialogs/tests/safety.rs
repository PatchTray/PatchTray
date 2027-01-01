//! Proofs of the independent reviewer `behd9`. Each test says what should hold.
//! One that fails is a finding in `findings\final-behaviour-dialogs.md`, under
//! the number in front of it. The others show what was checked and found right.
use super::frame::{element, in_every, known, window, View, VIEWS};
use super::*;
use crate::app::headphones::Phase as Copy;
use crate::app::AfterSave;
use crate::shortcuts::{self, Command};
use crate::updates::Step;

fn under(rt: &Runtime<State>, at: (f32, f32)) -> Option<String> {
    device::tests::under(rt, at)
}
fn middle([x, y, w, h]: [f32; 4]) -> (f32, f32) {
    (x + w / 2., y + h / 2.)
}
fn across([x, y, w, h]: [f32; 4]) -> impl Iterator<Item = (f32, f32)> {
    (0..20).map(move |n| (x + w * (n as f32 + 0.5) / 20., y + h / 2.))
}
fn focus(rt: &Runtime<State>) -> Option<String> {
    rt.elements().into_iter().find(|e| e.focused)?.key
}
/// How far it goes past what can be seen, on the side where that is the most. What hangs
/// out of the dialog counts as well, although nothing cuts it off.
fn hidden(rt: &Runtime<State>, e: &rune::ElementInfo) -> f32 {
    let sides = |[x, y, w, h]: [f32; 4]| [-x, -y, x + w, y + h];
    let all = rt.elements();
    let is_dialog = |role: &str| matches!(role, "dialog" | "alertdialog");
    let pane = all.iter().find(|e| !e.exiting && is_dialog(e.role));
    let (pane, seen) = (sides(pane.expect("no dialog").rect), sides(e.visible));
    let past = |side: usize| sides(e.rect)[side] - seen[side].min(pane[side]);
    (0..4).map(past).fold(0., f32::max)
}
/// Opens a scene in the same window, and waits until all of it can be pressed.
fn scene(rt: &mut Runtime<State>, open: fn(&mut State)) {
    ask(rt, open);
    rt.frame(0.6);
    rt.frame(0.6);
}

// ---- Answers that change place ----

/// A plug-in can report an edit at any time, also while its window is closed.
#[test]
fn b1_the_answers_about_quitting_stay_where_they_are() {
    const ANSWERS: [&str; 4] = ["cancel", "keep-tray", "exit", "save-quit"];
    let mut wrong = vec![];
    for view in VIEWS {
        let mut rt = window(view, |_| ());
        scene(&mut rt, |s| {
            s.open(Dialog::Quit);
            s.editor.dirty = false;
        });
        let before = ANSWERS.map(|key| rect(&rt, key));
        rt.update(|s, _| s.editor.touch_plugin());
        rt.frame(0.016);
        assert!(rt.state.editor.dirty);
        for (key, place) in ANSWERS.into_iter().zip(before) {
            let now = rect(&rt, key);
            if now != place {
                wrong.push(format!("{view:?}: {key} went from {place:?} to {now:?}"));
            }
            let points = across(place).filter(|at| under(&rt, *at).as_deref() == Some(key));
            let points = points.count();
            if points < 20 {
                wrong.push(format!(
                    "{view:?}: {points} of 20 points of {key} are its own"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The same, as a click that does the other thing.
#[test]
fn b1_a_click_on_keep_in_tray_does_not_reach_quit() {
    let mut rt = window(VIEWS[0], |_| ());
    scene(&mut rt, |s| {
        s.open(Dialog::Quit);
        s.editor.dirty = false;
    });
    let [x, y, w, h] = rect(&rt, "keep-tray");
    rt.update(|s, _| s.editor.touch_plugin());
    rt.frame(0.016);
    click(&mut rt, (x + w * 0.8, y + h / 2.));
    assert_ne!(rt.state.steady.last(), Some("exit"), "it quits");
}

#[test]
fn b2_a_double_click_on_reset_leaves_the_default_shortcut() {
    let of = |s: &State| shortcuts::bindings(&s.settings, Command::Undo);
    let default = of(&State::default());
    let mut wrong = vec![];
    for view in VIEWS {
        let mut rt = window(view, |_| ());
        scene(&mut rt, |s| {
            open_scene(s, "editor");
            // The person gave Undo another key, and wants the default back.
            let own = shortcuts::bindings(&s.settings, Command::Redo)[..1].to_vec();
            shortcuts::clear(&mut s.settings, Command::Redo);
            s.settings
                .keybindings
                .insert(Command::Undo.id().into(), own);
            s.param_search = TextEdit::new("undo");
            s.open(Dialog::Shortcuts);
            s.param_search = TextEdit::new("undo");
        });
        rt.update(|_, tx| tx.scroll_into_view("shortcut-undo-reset"));
        rt.frame(0.6);
        rt.frame(0.6);
        assert_ne!(of(&rt.state), default, "{view:?}");
        let at = middle(rect(&rt, "shortcut-undo-reset"));
        for clicks in 1..=2 {
            click(&mut rt, at);
            let now = of(&rt.state);
            if now != default {
                let said = &rt.state.message;
                wrong.push(format!("{view:?}, {clicks} clicks: {now:?}, {said}"));
            }
        }
    }
    assert!(wrong.is_empty(), "undo has another shortcut: {wrong:#?}");
}

// ---- The extra output ----

fn copying(s: &mut State) {
    open_scene(s, "monitoring");
    s.headphones.stand_in = true;
}
/// What the engine answers to the last request to stop.
fn stopped(s: &mut State) {
    s.headphones.report = Default::default();
}

#[test]
fn b3_a_double_click_on_stop_copy_leaves_it_stopped() {
    let mut wrong = vec![];
    for view in VIEWS {
        let mut rt = window(view, |_| ());
        scene(&mut rt, copying);
        assert!(rt.state.headphones.running());
        let at = middle(rect(&rt, "phones-stop"));
        click(&mut rt, at);
        assert!(!rt.state.headphones.active());
        // The engine takes some 60 ms to fade out and close the device.
        rt.update(|s, _| stopped(s));
        rt.frame(0.1);
        click(&mut rt, at);
        if rt.state.headphones.active() {
            wrong.push(view);
        }
    }
    assert!(wrong.is_empty(), "the copy plays again in {wrong:?}");
}

#[test]
fn b3_a_copy_that_ended_by_itself_is_not_started_by_the_click_that_was_to_stop_it() {
    let mut rt = window(VIEWS[0], |_| ());
    scene(&mut rt, copying);
    let at = middle(rect(&rt, "phones-stop"));
    // It ends: the main route has changed, or the device has failed.
    rt.update(|s, _| {
        s.stop_headphones();
        stopped(s);
        s.fail("Extra output stopped. The device was removed.");
    });
    rt.frame(0.016);
    click(&mut rt, at);
    assert!(!rt.state.headphones.active(), "it plays again");
}

/// `State::stop` drops `after_save` first, so that shows a stop without an engine.
#[test]
fn b4_a_click_that_was_to_stop_the_copy_never_stops_the_main_audio() {
    let mut wrong = vec![];
    for view in VIEWS {
        let mut rt = window(view, |_| ());
        scene(&mut rt, copying);
        rt.update(|s, _| s.files.after_save = Some(AfterSave::Quit));
        let at = middle(rect(&rt, "phones-stop"));
        // The engine did not answer in time.
        rt.update(|s, _| {
            s.stop_headphones();
            s.headphones.report = Default::default();
            s.headphones.report.status = Copy::Error;
            s.headphones.stop_unconfirmed = true;
            s.fail("The extra output did not respond. Stop main audio to silence all outputs.");
        });
        rt.frame(0.016);
        let name = element(&rt, "phones-stop-main").unwrap().accessible_name;
        assert_eq!(name.as_deref(), Some("Stop main audio"));
        click(&mut rt, at);
        if rt.state.files.after_save.is_none() {
            wrong.push(view);
        }
    }
    assert!(wrong.is_empty(), "all audio stopped in {wrong:?}");
}

#[test]
fn b5_the_warning_about_feedback_is_in_sight_when_a_copy_can_start() {
    let mut wrong = vec![];
    for view in VIEWS {
        let mut rt = window(view, |_| ());
        scene(&mut rt, |s| {
            open_scene(s, "headphones");
            let first = s.headphone_choices()[0].output_endpoint_id.clone();
            s.headphones.selected = first.unwrap();
        });
        let start = element(&rt, "phones-start").unwrap();
        assert!(start.focusable && start.accessible_name.as_deref() == Some("Start copy"));
        let all = rt.elements();
        let text = all.iter().find(|e| {
            e.text
                .as_deref()
                .is_some_and(|t| t.contains("Avoid speakers"))
        });
        let text = text.unwrap();
        if hidden(&rt, text) > 0.6 {
            wrong.push(format!("{view:?}: {:?} of {:?}", text.visible, text.rect));
        }
    }
    assert!(wrong.is_empty(), "in sight: {wrong:#?}");
}

// ---- Learning a control ----

fn listening(s: &mut State) {
    mapped(s);
    let target = s.mapping_rows()[0].binding.clone().unwrap().target;
    let started = s.midi.learn.start(target, &s.editor.graph, &s.midi.params);
    drop(started.unwrap());
    let _ = s
        .midi
        .learn
        .event(26, r#"{"token":1,"state":"capturing_source"}"#);
    s.open(Dialog::Learn);
}
fn moved(s: &mut State, device: &str, note: u32) {
    let heard = serde_json::json!({ "token": 1, "device_identifier": "b",
        "device_name": device, "protocol": "midi1", "channel": 1,
        "message": { "kind": "note", "number": note }, "settled": true });
    let _ = s.midi.learn.event(27, &heard.to_string());
}

#[test]
fn b6_the_control_that_was_found_is_in_sight_with_the_answer_that_takes_it() {
    let mut wrong = vec![];
    for view in VIEWS {
        for (name, device) in [
            ("short", "Keystep 37"),
            ("long", "Launch Control XL MIDI 2"),
        ] {
            let mut rt = window(view, |_| ());
            scene(&mut rt, listening);
            let device = device.to_owned();
            rt.update(move |s, _| moved(s, &device, 33));
            rt.frame(0.6);
            rt.frame(0.6);
            assert!(rt.find("midi-accept").is_some());
            let source = rt.state.midi.learn.candidate().unwrap();
            let all = rt.elements();
            let text = all
                .iter()
                .find(|e| !e.exiting && e.text.as_deref() == Some(source.as_str()));
            let text = text.unwrap_or_else(|| panic!("no {source:?}"));
            if hidden(&rt, text) > 0.6 || text.text_cut {
                let (seen, whole) = (text.visible, text.rect);
                wrong.push(format!("{view:?}, {name} name: {seen:?} of {whole:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "in sight: {wrong:#?}");
}

/// Learning can end with nobody at it, and its dialog goes. A click that was on
/// its way to an answer then lands on what was behind that.
#[test]
fn b7_a_click_on_an_answer_does_nothing_else_once_learning_has_ended() {
    /// All that a click there could change.
    fn all(rt: &Runtime<State>) -> String {
        let s = &rt.state;
        let (mappings, patch) = (s.mapping_rows(), s.editor.graph.to_json());
        let shown = (s.panel, s.inspector, s.editor.camera);
        format!("{} {shown:?} {mappings:?} {patch}", seen(rt))
    }
    in_every(&VIEWS, |view| {
        // The pointer rests on the answer, or the window was not told that it went
        // there: the hand is quick, or it is a finger.
        for rests in [true, false] {
            let mut rt = window(view, |_| ());
            let mut acted = 0;
            for answer in ["midi-cancel", "midi-retry", "midi-accept"] {
                for part in [0.05, 0.25, 0.5, 0.75, 0.95] {
                    let case = format!("{answer} at {part} in {view:?}, rests: {rests}");
                    scene(&mut rt, listening);
                    rt.update(|s, _| moved(s, "Keystep 37", 33));
                    rt.frame(0.6);
                    rt.frame(0.6);
                    let [x, y, w, h] = rect(&rt, answer);
                    let at = (x + w * part, y + h / 2.);
                    let pointer = if rests { at } else { (2., 2.) };
                    rt.pointer_move(pointer.0, pointer.1);
                    rt.frame(0.016);
                    let ends = |s: &mut State| {
                        s.cancel_learn();
                        // The message goes by the clock of the computer.
                        s.notice_expiry = None;
                    };
                    rt.update(move |s, tx| s.comes(tx, ends));
                    rt.frame(0.016);
                    assert_eq!(rt.state.dialog, Dialog::None, "{case}");
                    let (below, before) = (under(&rt, at), all(&rt));
                    click(&mut rt, at);
                    assert_eq!(all(&rt), before, "{case}: it acts on {below:?}");
                    let refused = rt.state.steady.refused();
                    // Nothing stays dead. This press is meant for what is there.
                    rt.frame(0.6);
                    click(&mut rt, at);
                    assert!(!rt.state.steady.refused(), "{case}: {below:?} is dead");
                    let acts = all(&rt) != before;
                    // The floor of the board has no focus, but it can be pressed.
                    let something = acts || below.is_some();
                    assert!(refused || !something, "{case}: {below:?} takes it");
                    acted += usize::from(acts);
                }
            }
            // In the smallest one, only the message about the end lies there.
            let met = acted > 0 || view == VIEWS[6];
            assert!(met, "{view:?}, rests: {rests}: nothing to press was below");
        }
    });
}

/// The setup of a new profile is not lost because a control was learned first.
#[test]
fn b8_a_new_profile_has_its_setup_also_after_learning() {
    let mut rt = window(VIEWS[0], |_| ());
    let mut tabs = |learn: bool| {
        scene(&mut rt, |s| {
            open_scene(s, "effect");
            s.settings.audio_device = None;
            s.settings.setup.completed = false;
            s.open(Dialog::Preferences);
        });
        let at = middle(rect(&rt, "tab-midi"));
        click(&mut rt, at);
        rt.frame(0.6);
        if learn {
            let at = middle(rect(&rt, "midi-start"));
            click(&mut rt, at);
            rt.frame(0.6);
            // That leads back to the page it was started from.
            rt.update(|s, _| s.cancel_learn());
            rt.frame(0.6);
            assert_eq!(rt.state.dialog, Dialog::Learn);
        }
        stroke(&mut rt, Key::Escape);
        rt.frame(0.6);
        assert_eq!(rt.state.dialog, Dialog::None);
        rt.update(|s, _| s.open(Dialog::Devices));
        rt.frame(0.6);
        element(&rt, "settings-tabs").is_some()
    };
    assert!(!tabs(false), "also without learning");
    assert!(!tabs(true), "a page of the settings in place of the setup");
}

// ---- Red answers ----

#[test]
fn b9_the_answer_that_resets_every_shortcut_is_red() {
    let mut rt = window(VIEWS[0], |_| ());
    scene(&mut rt, |s| {
        shortcuts::clear(&mut s.settings, Command::Save);
        s.open(Dialog::Shortcuts);
    });
    let at = middle(rect(&rt, "shortcut-reset-all"));
    click(&mut rt, at);
    rt.frame(0.6);
    let ink = element(&rt, "shortcut-reset-confirm").unwrap();
    let ink = ink.border_color.unwrap();
    assert_eq!((ink.r, ink.g, ink.b), (DANGER.r, DANGER.g, DANGER.b));
}

// ---- Updates ----

/// GitHub can answer within the time of a double click.
#[test]
fn b10_a_double_click_on_check_downloads_nothing() {
    let mut rt = window(VIEWS[0], |_| ());
    scene(&mut rt, |s| {
        s.open(Dialog::Updates);
        s.updates.step = Step::Idle;
    });
    let [x, y, w, h] = rect(&rt, crate::updates::CHECK);
    let at = (x + w * 0.85, y + h / 2.);
    click(&mut rt, at);
    rt.update(|s, _| {
        s.updates.problem = None;
        s.updates.step = Step::Available(crate::updates::fixture::release(
            crate::updates::fixture::SIGNATURE,
        ));
    });
    rt.frame(0.1);
    let below = under(&rt, at);
    click(&mut rt, at);
    // Without a host, a request leaves a note that it cannot run.
    assert!(rt.state.updates.problem.is_none(), "{below:?} was pressed");
}

// ---- Pages ----

/// Focus that a press of the pointer moved is on a slot, where Backspace clears.
#[test]
fn b11_backspace_after_a_press_beside_the_slots_changes_no_page() {
    let mut wrong = vec![];
    let stopped: fn(&mut State) = |s| {
        open_scene(s, "pages");
        s.pages.slot = 0;
    };
    // Only a page that the route does not have yet has a button for that.
    let live: fn(&mut State) = |s| {
        crate::pages::fixture::open(s, 40);
        s.session.running = true;
        s.session.committed = Some(s.editor.graph.clone());
        s.assign_slot(0, 38);
        s.pages.slot = 0;
    };
    for (key, open) in [
        ("page-reset", stopped),
        ("slot-forward", stopped),
        ("page-add", stopped),
        ("pages-apply", live),
    ] {
        let mut rt = window(VIEWS[0], |_| ());
        scene(&mut rt, open);
        let e = element(&rt, key).filter(|e| e.focusable);
        let e = e.unwrap_or_else(|| panic!("no {key}"));
        click(&mut rt, middle(e.rect));
        let on = focus(&rt);
        let before = rt.state.editor.revision;
        stroke(&mut rt, Key::Backspace);
        if rt.state.editor.revision != before {
            wrong.push(format!("{key}: focus on {on:?}, {}", rt.state.message));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// ---- What only an answer may do ----

fn kept(s: &State) -> String {
    format!(
        "{} {:?} {:?} {} {}",
        // As a value, because the shortcuts are in no order.
        serde_json::to_value(&s.settings).unwrap(),
        s.session.status,
        s.session.running,
        s.session.start.is_some(),
        s.files.save_version,
    )
}

/// Every control of the devices but the answers, and every way out of them.
#[test]
fn ok_only_an_answer_of_the_devices_writes_or_starts_anything() {
    let setups: [(&str, fn(&mut State)); 4] = [
        ("setup", |s| open_scene(s, "setup")),
        ("all of the setup", |s| open_scene(s, "setup-details")),
        ("studio", known),
        ("running", |s| {
            open_scene(s, "editor");
            s.open(Dialog::Devices);
        }),
    ];
    const ANSWERS: [&str; 6] = [
        "offline",
        "choose",
        "choose-start",
        "stop-disconnected",
        "replace-disconnected",
        // It is a preference, and says so.
        "reconnect",
    ];
    in_every(&[VIEWS[0], VIEWS[3]], |view| {
        for (name, open) in setups {
            let mut rt = window(view, |_| ());
            scene(&mut rt, open);
            let keys: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|e| e.focusable && e.path.contains("dialog-Devices/"))
                .filter_map(|e| e.key)
                .filter(|key| !ANSWERS.contains(&key.as_str()))
                .collect();
            assert!(keys.len() > 6, "{name}: {keys:?}");
            println!("{name} {view:?}: {keys:?}");
            for key in keys {
                scene(&mut rt, open);
                let before = kept(&rt.state);
                let Some(e) = element(&rt, &key) else {
                    continue;
                };
                let at = middle(e.rect);
                if under(&rt, at).as_ref() != Some(&key) {
                    continue;
                }
                click(&mut rt, at);
                click(&mut rt, at);
                rt.frame(0.6);
                assert_eq!(kept(&rt.state), before, "{key} in {name}, {view:?}");
                // And the way out with what was chosen.
                stroke(&mut rt, Key::Escape);
                assert_eq!(kept(&rt.state), before, "{key} in {name}, then Escape");
            }
        }
    });
}

#[test]
fn ok_the_answers_of_the_setup_write_what_they_say() {
    let mut rt = window(VIEWS[0], |_| ());
    scene(&mut rt, |s| open_scene(s, "setup"));
    let version = rt.state.files.save_version;
    let at = middle(rect(&rt, "offline"));
    click(&mut rt, at);
    let s = &rt.state;
    assert!(s.settings.setup.completed && s.settings.setup.skipped);
    assert!(s.settings.audio_device.is_none() && s.files.save_version == version + 1);
    assert!(!s.running() && s.dialog == Dialog::None);
}

/// Keys that a recording takes, refuses, or leaves alone.
#[test]
fn ok_a_key_that_is_recorded_does_nothing_else() {
    let spec = AppSpec {
        on_key: Some(State::key_down),
        poll: Some(State::poll),
        ..AppSpec::new("behd9", VIEWS[0].0, State::default, crate::ui::view)
    };
    let mut rt = App::new(spec)
        .init(|| {
            let mut s = State::default();
            open_scene(&mut s, "editor");
            s.editor.dirty = false;
            s.open(Dialog::Shortcuts);
            s
        })
        .on_key_capture(State::key_first)
        .headless_runtime(VIEWS[0].0, Env::new(true, 1.));
    read(&mut rt);
    let ctrl = Mods {
        cmd: true,
        ctrl: true,
        ..Mods::default()
    };
    let nodes = rt.state.editor.graph.nodes.len();
    // What it says, and whether it waits for other keys after that.
    let used = ("already uses that shortcut", true);
    for (key, mods, (said, waits)) in [
        (Key::Delete, Mods::default(), used),
        (Key::Backspace, Mods::default(), used),
        (Key::Enter, Mods::default(), ("cannot be used", true)),
        (Key::Up, Mods::default(), used),
        (Key::Command('n'), ctrl, used),
        (Key::Command('s'), ctrl, used),
        (Key::Command('.'), ctrl, used),
        (Key::Command('j'), ctrl, ("Undo is now Ctrl+J.", false)),
        (Key::Tab, Mods::default(), ("Shortcut unchanged.", false)),
        (Key::Escape, Mods::default(), ("Shortcut unchanged.", false)),
    ] {
        rt.update(|s, _| {
            s.settings.keybindings.clear();
            s.recording = Some((Command::Undo, 0));
            s.error = false;
        });
        rt.update(|s, tx| s.steady.tab_to(tx, "shortcut-undo-0", true));
        rt.frame(0.6);
        rt.key(KeyEvent {
            key: key.clone(),
            mods,
        });
        rt.frame(0.6);
        let s = &rt.state;
        assert!(s.message.contains(said), "{key:?}: {}", s.message);
        // Every refusal is an error, and nothing else is one.
        assert_eq!((s.error, s.recording.is_some()), (waits, waits), "{key:?}");
        let own = s.settings.keybindings.get(Command::Undo.id());
        let taken = own.is_some() && s.settings.keybindings.len() == 1;
        let changed = taken || !s.settings.keybindings.is_empty();
        assert_eq!(
            (taken, changed),
            (key == Key::Command('j'), taken),
            "{key:?}"
        );
        assert_eq!(s.dialog, Dialog::Shortcuts, "{key:?}");
        assert_eq!(s.editor.graph.nodes.len(), nodes, "{key:?}");
        assert!(!s.editor.dirty, "{key:?}");
    }
}

// ---- Messages that go by themselves ----

/// The MIDI view with more mappings than it can show.
fn many(s: &mut State) {
    crate::pages::fixture::open(s, 20);
    s.dismiss();
    s.inspector = false;
    s.sidebar = true;
    let node = s.pages.node.clone();
    let record = |id: u32| {
        serde_json::json!({ "id": id.to_string(), "enabled": true,
            "source": { "device_identifier": "a", "protocol": "midi1", "device_name": "A" },
            "match": { "channel": 1, "message": { "kind": "cc", "number": id } },
            "transform": { "mode": "absolute", "pickup": true, "invert": false,
                "min": 0.0, "max": 1.0, "sensitivity": 1.0 },
            "target": { "type": "node_param", "node_id": node, "param_id": id } })
    };
    let mut patch = s.editor.graph.to_json();
    patch["midi_control_bindings"] = (0..20).map(record).collect::<Vec<_>>().into();
    s.editor
        .load(crate::graph::Graph::from_json(&patch).unwrap());
    s.mapping_panel();
}

/// The message about one mapping goes after five seconds, and the pointer can be
/// on its way to the next.
#[test]
fn b12_a_message_that_goes_leaves_the_mappings_under_the_pointer() {
    let mut wrong = vec![];
    for view in [VIEWS[0], VIEWS[1], VIEWS[4]] {
        let mut rt = window(view, |_| ());
        scene(&mut rt, many);
        rt.update(|s, _| s.notice("Mapping for Control 3 disabled."));
        rt.frame(0.6);
        rt.update(|_, tx| tx.scroll_to_bottom_instant("midi-panel"));
        rt.frame(0.6);
        rt.frame(0.6);
        let rows: Vec<_> = rt
            .elements()
            .into_iter()
            .filter_map(|e| Some((e.key?, e.rect)))
            .filter(|(key, _)| key.starts_with("midi-") && *key != "midi-panel")
            .filter(|(key, rect)| under(&rt, middle(*rect)).as_ref() == Some(key))
            .collect();
        assert!(!rows.is_empty(), "{view:?}");
        // What `State::poll` does when the time of the message is over.
        rt.update(|s, _| s.clear_notice());
        rt.frame(0.016);
        rt.frame(0.3);
        for (key, place) in rows {
            let now = under(&rt, middle(place));
            if now.as_ref() != Some(&key) {
                wrong.push(format!("{view:?}: {key} is now {now:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A failure takes its room from the page of a dialog and from nothing else, and
/// all is as it was when it goes. Only where the message covered what the keyboard is
/// on, the page has gone on to that, and stays. The extra output plays on.
#[test]
fn ok_a_message_that_goes_moves_nothing_in_a_dialog() {
    let low = [(1280., 540.), (853., 512.), (700., 480.)].map(|size| (size, 100));
    let views = [&[VIEWS[0]][..], &low, &[VIEWS[3], VIEWS[6]]].concat();
    in_every(&views, |view| {
        let mut rt = window(view, |_| ());
        for dialog in [
            Dialog::Headphones,
            Dialog::Preferences,
            Dialog::Devices,
            Dialog::OtherApps,
            Dialog::Shortcuts,
            Dialog::Learn,
            Dialog::Quit,
            Dialog::Save,
            Dialog::Updates,
        ] {
            scene(&mut rt, copying);
            rt.update(move |s, _| s.open(dialog));
            rt.frame(0.6);
            rt.frame(0.6);
            assert!(rt.state.headphones.running());
            // What is in sight of everything, and which of it has focus.
            let places = |rt: &Runtime<State>, page: bool| -> Vec<_> {
                let all = rt.elements().into_iter();
                all.filter(|e| e.path.contains("/dialog-") && !e.exiting)
                    .filter(|e| page || e.focusable && !e.path.contains("dialog-scroll"))
                    .filter(|e| page || !e.path.contains("dialog-error"))
                    .map(|e| (e.key, e.rect, e.visible, e.focused))
                    .collect()
            };
            let page = |rt: &Runtime<State>| {
                let mut all = rt.elements().into_iter();
                let inner = all.find(|e| e.path.contains("dialog-scroll/"));
                inner.unwrap().scrolled[1]
            };
            let before = [true, false].map(|page| places(&rt, page));
            let started = page(&rt);
            let on = rt.elements().into_iter().find(|e| e.focused).unwrap();
            rt.update(|s, _| s.fail("The preset could not be saved. The disk is full, and the folder cannot be written to either."));
            rt.frame(0.016);
            rt.frame(0.6);
            let at = format!("{dialog:?} in {view:?}");
            let shown = element(&rt, "dialog-error").or(element(&rt, "devices-error"));
            assert!(shown.is_some(), "{at}: it does not say what failed");
            // A question is as high as its text, so it grows with the message.
            if !matches!(dialog, Dialog::Quit | Dialog::Save) {
                assert_eq!(places(&rt, false), before[1], "{at}: beside the page");
            }
            // The page has gone on if the message covered what the ring is around, and
            // for nothing else.
            let ends = element(&rt, "dialog-scroll").map(|e| e.rect[1] + e.rect[3]);
            let covered =
                on.path.contains("dialog-scroll/") && on.rect[1] + on.rect[3] > ends.unwrap() + 0.5;
            let went_on = page(&rt) - started;
            assert_eq!(
                went_on > 0.5,
                covered && on.focus_visible,
                "{at}: it went on by {went_on} with the focus on {:?}, covered {covered}",
                on.key
            );
            rt.update(|s, _| s.clear_notice());
            rt.frame(0.016);
            rt.frame(0.6);
            let now = rt.elements().into_iter().find(|e| e.focused).unwrap();
            assert_eq!(now.key, on.key, "{at}");
            assert!(device::tests::whole(&now), "{at}: {:?}", now.key);
            if went_on > 0.5 {
                assert_eq!(places(&rt, false), before[1], "{at}");
                assert!(page(&rt) <= started + went_on, "{at}");
            } else {
                assert_eq!(places(&rt, true), before[0], "{at}");
            }
        }
    });
}

// ---- The keyboard ----

/// Escape does what the first answer does, and focus starts on that one.
#[test]
fn ok_escape_and_the_first_enter_are_the_answer_that_changes_nothing() {
    let mut rt = asked(|_| (), (1280., 800.), 100);
    for (name, open, answers) in QUESTIONS {
        let mut after = vec![];
        for by in ["click", "escape", "enter"] {
            scene(&mut rt, open);
            match by {
                "click" => {
                    let at = rt.find(answers[0]).unwrap();
                    click(&mut rt, at);
                }
                "escape" => stroke(&mut rt, Key::Escape),
                _ => {
                    // The review starts on the channel that is chosen already.
                    if name == "match channels" {
                        assert_eq!(focus(&rt).as_deref(), Some("channel-0-0"));
                        continue;
                    }
                    assert_eq!(focus(&rt).as_deref(), Some(answers[0]), "{name}");
                    stroke(&mut rt, Key::Enter);
                }
            }
            // Escape forgets to drop the change that was refused. Whatever
            // opens the dialog again does it first.
            rt.update(|s, _| {
                // From the settings of a mapping, No goes back to them.
                if s.dialog == Dialog::Learn && s.midi.confirm.is_none() {
                    s.dialog = Dialog::None;
                }
                if s.dialog == Dialog::None {
                    s.midi.confirm = None;
                }
            });
            after.push(outcome(&rt.state));
        }
        // Escape also closes the page of the license, which keeps it too.
        if name == "deactivate" {
            assert!(rt.state.license.is_pro && !rt.state.account.confirming);
            continue;
        }
        assert!(after.iter().all(|a| *a == after[0]), "{name}: {after:#?}");
    }
}

/// The scenes with a dialog, a few for each window. In one that has shown them
/// all, those of the main window as well, Rune's own check of its tree fails
/// (`topo.rs`, only in debug builds). It passes with twice as many dialogs alone.
type Scene = (&'static str, fn(&mut State));
fn dialogs(few: bool) -> Vec<Vec<Scene>> {
    // Those of the finding, and what can come up in their place.
    const FEW: [&str; 22] = [
        "preferences",
        "account",
        "account-code",
        "setup-error",
        "devices-error",
        "devices-no-match",
        "update-current",
        "channels",
        "headphones",
        "asio-copy",
        "copy-error",
        "copy-unconfirmed",
        "studio",
        "setup",
        "quit",
        "setup-details",
        // Rows that are higher than the others, also below a long message.
        "virtual-cable-setup",
        "virtual-cable-loop",
        "virtual-cable-refused",
        "virtual-cable-copy-refused",
        "other-apps-no-cable",
        "other-apps",
    ];
    let all = crate::scenes::SCENES.iter().copied();
    let all = all.filter(|(name, open)| {
        let mut s = State::default();
        s.shell = Some(crate::shell::fixture::hidden().0);
        open(&mut s);
        s.dialog != Dialog::None && (!few || FEW.contains(name))
    });
    let all: Vec<_> = all.collect();
    assert!(all.len() >= FEW.len());
    all.chunks(24).map(<[_]>::to_vec).collect()
}

/// Tab goes through dialogs of the scenes in the least window. It stays in the
/// dialog, and all of what has focus is in sight.
#[test]
fn b13_whatever_has_focus_is_whole_in_the_least_window() {
    whole_where_tab_goes(true);
}
#[test]
#[ignore = "every dialog, which takes minutes"]
fn b13_whatever_has_focus_is_whole_in_every_dialog() {
    whole_where_tab_goes(false);
}
fn whole_where_tab_goes(few: bool) {
    let wrong = std::sync::Mutex::new(vec![]);
    std::thread::scope(|threads| {
        for scenes in dialogs(few) {
            threads.spawn(|| {
                let found = tab_through(scenes);
                wrong.lock().unwrap().extend(found);
            });
        }
    });
    let wrong = wrong.into_inner().unwrap();
    assert!(wrong.is_empty(), "{wrong:#?}");
}
fn tab_through(scenes: Vec<Scene>) -> Vec<String> {
    let mut wrong = vec![];
    let mut rt = window(VIEWS[6], |_| ());
    for (name, open) in scenes {
        ask(&mut rt, |_| ());
        rt.update(move |s, _| {
            open(s);
            s.settings.preferences.ui_scale = 150;
        });
        rt.frame(0.6);
        rt.frame(0.6);
        if rt.state.dialog == Dialog::None || name == "shortcuts" {
            continue;
        }
        // A control is learned in a bar, which has no sign to close it.
        let [place, way_out] = match rt.state.learning() {
            true => ["learn-bar", "midi-cancel"],
            false => ["dialog-", "dismiss"],
        };
        let mut seen: Vec<String> = vec![];
        // Until focus comes round. The page of the keys has the most stops.
        for _ in 0..500 {
            let on = rt.elements().into_iter().find(|e| e.focused);
            let Some(e) = on else {
                wrong.push(format!("{name}: nothing has focus after {seen:?}"));
                break;
            };
            if !e.path.contains(place) {
                wrong.push(format!("{name}: focus left {place} for {:?}", e.path));
                break;
            }
            let key = e.key.unwrap_or_default().to_string();
            let cut = |axis: usize| e.rect[axis] - e.visible[axis] > 0.6;
            // The text of a dialog is an area that scrolls.
            if key != "dialog-scroll" && (cut(2) || cut(3)) {
                wrong.push(format!("{name}: {key} {:?} of {:?}", e.visible, e.rect));
            }
            if seen.contains(&key) {
                break;
            }
            seen.push(key);
            stroke(&mut rt, Key::Tab);
            rt.frame(0.3);
            rt.frame(0.3);
        }
        println!("TAB {name}: {} {seen:?}", seen.len());
        if !seen.iter().any(|key| key == way_out) {
            wrong.push(format!("{name}: no {way_out} in {seen:?}"));
        }
    }
    wrong
}

/// Every button of the window that opens a dialog gets focus back from it.
#[test]
fn b14_focus_comes_back_to_what_opened_a_dialog() {
    let mut wrong = vec![];
    let mut opened = 0;
    for (name, open) in [
        ("editor", (|s| open_scene(s, "editor")) as fn(&mut State)),
        ("mappings", many),
    ] {
        let mut rt = window(VIEWS[0], |_| ());
        scene(&mut rt, open);
        let keys: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| e.focusable && !e.exiting)
            .filter_map(|e| e.key)
            .filter(|key| !["quit", "close", "minimize", "maximize"].contains(&key.as_str()))
            .collect();
        for key in keys {
            scene(&mut rt, open);
            let to = key.clone();
            rt.update(move |s, tx| s.steady.tab_to(tx, to, true));
            rt.frame(0.016);
            if focus(&rt).as_ref() != Some(&key) {
                continue;
            }
            stroke(&mut rt, Key::Enter);
            rt.frame(0.6);
            let dialog = rt.state.dialog;
            if dialog == Dialog::None {
                continue;
            }
            opened += 1;
            let all = rt.elements();
            let on = all.iter().find(|e| e.focused);
            if !on.is_some_and(|e| e.path.contains("dialog-") && e.visible[3] > 1.) {
                wrong.push(format!(
                    "{name}: {key} opens {dialog:?} without focus in it"
                ));
            }
            stroke(&mut rt, Key::Escape);
            rt.frame(0.6);
            let back = focus(&rt);
            if back.as_ref() != Some(&key) {
                wrong.push(format!(
                    "{name}: {key}, {dialog:?}: then focus is on {back:?}"
                ));
            }
        }
    }
    println!("{opened} opened a dialog");
    assert!(opened > 4 && wrong.is_empty(), "{opened} {wrong:#?}");
}

/// The extra output can be opened from the steps for other apps as well. They and the page
/// that led to them are gone then, so focus goes to what opens it in the window: its
/// button, or the settings where a narrow window has it. What brought up the page of the
/// devices makes no difference.
#[test]
fn b14_focus_comes_back_from_the_extra_output_of_the_steps() {
    let wrong = std::sync::Mutex::new(vec![]);
    in_every(&VIEWS, |view| {
        for way in [&["devices"][..], &["settings", "tab-devices"], &[]] {
            let mut rt = window(view, |_| ());
            scene(&mut rt, |s| open_scene(s, "other-apps-running"));
            rt.update(move |s, _| s.settings.preferences.ui_scale = view.1);
            rt.frame(0.6);
            if !way.is_empty() {
                rt.update(|s, _| s.dismiss());
                rt.frame(0.6);
            }
            let on = way
                .iter()
                .copied()
                .chain((!way.is_empty()).then_some("other-apps"));
            for key in on.chain(["cable-hear"]) {
                rt.update(move |s, tx| s.steady.tab_to(tx, key, true));
                rt.frame(0.6);
                assert_eq!(focus(&rt).as_deref(), Some(key), "{view:?} {way:?}");
                stroke(&mut rt, Key::Enter);
                rt.frame(0.6);
                rt.frame(0.6);
            }
            assert_eq!(rt.state.dialog, Dialog::Headphones, "{view:?} {way:?}");
            stroke(&mut rt, Key::Escape);
            rt.frame(0.6);
            assert_eq!(rt.state.dialog, Dialog::None, "{view:?} {way:?}");
            let to = match element(&rt, "headphones") {
                Some(_) => "headphones",
                None => "settings",
            };
            let back = focus(&rt);
            if back.as_deref() != Some(to) {
                let line = format!("{view:?} {way:?}: focus is on {back:?} and not {to}");
                wrong.lock().unwrap().push(line);
            }
        }
    });
    let wrong = wrong.into_inner().unwrap();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Prints the role, the name and the state of all that takes focus, to be read.
#[test]
#[ignore = "prints what it finds"]
fn roles() {
    let mut rt = window(VIEWS[0], |_| ());
    for (name, open) in crate::scenes::SCENES {
        ask(&mut rt, |_| ());
        rt.update(move |s, _| open(s));
        rt.frame(0.6);
        if rt.state.dialog == Dialog::None {
            continue;
        }
        for (_, node) in &rt.accessibility_tree().nodes {
            if node.author_id().is_some() && node.label().is_some() {
                println!(
                    "ROLE {name}: {:?} {:?} {:?} toggled {:?} selected {:?} off {}",
                    node.author_id().unwrap(),
                    node.role(),
                    node.label().unwrap(),
                    node.toggled(),
                    node.is_selected(),
                    node.is_disabled()
                );
            }
        }
    }
}

/// Where focus is when a dialog has just come up, in the windows of the finding.
#[test]
fn b13_a_dialog_opens_with_its_focus_in_sight() {
    in_sight_at_first(&[VIEWS[2], VIEWS[3], VIEWS[5], VIEWS[6]], true);
}
#[test]
#[ignore = "every dialog in every window, which takes a while"]
fn b13_every_dialog_opens_with_its_focus_in_sight() {
    in_sight_at_first(&VIEWS, false);
}
fn in_sight_at_first(views: &[View], few: bool) {
    let wrong = std::sync::Mutex::new(vec![]);
    let all = dialogs(few);
    in_every(views, |view| {
        for part in &all {
            let mut rt = window(view, |_| ());
            for (name, open) in part.iter().copied() {
                ask(&mut rt, |_| ());
                rt.update(move |s, _| {
                    open(s);
                    s.settings.preferences.ui_scale = view.1;
                });
                rt.frame(0.6);
                rt.frame(0.6);
                let on = rt.elements().into_iter().find(|e| e.focused).unwrap();
                let key = on.key.as_deref().unwrap_or_default();
                // A page that is scrolled by a part of a pixel cuts off one of the screen.
                let pixel = 100. / view.1 as f32;
                if key != "dialog-scroll" && hidden(&rt, &on) > pixel.min(0.7) {
                    let (seen, whole) = (on.visible, on.rect);
                    let line = format!("{view:?} {name}: {seen:.0?} of {whole:.0?} of {key}");
                    wrong.lock().unwrap().push(line);
                }
            }
        }
    });
    let mut wrong = wrong.into_inner().unwrap();
    wrong.sort();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The tabs are one stop for Tab, and it is the tab that is chosen.
#[test]
fn b15_tab_reaches_the_tab_that_is_chosen() {
    let wrong = std::sync::Mutex::new(vec![]);
    in_every(&[VIEWS[0], VIEWS[1], VIEWS[3], VIEWS[6]], |view| {
        let mut rt = window(view, |_| ());
        for (dialog, chosen, ..) in &TABS {
            scene(&mut rt, known);
            let (dialog, by) = (*dialog, chosen.to_string());
            rt.update(move |s, _| {
                s.dismiss();
                s.open(dialog);
            });
            rt.frame(0.6);
            rt.frame(0.6);
            if dialog == Dialog::Shortcuts {
                // Its list is long. The tabs come before it.
                rt.update(|s, tx| s.steady.tab_to(tx, "dismiss", true));
                rt.frame(0.016);
            }
            // Focus starts on the tab in the least window. And Tab comes back
            // into a page that has scrolled at what is in sight there, so a round
            // ends where anything comes up again, not only the first.
            let first = focus(&rt);
            let mut seen = vec![first.clone()];
            let mut stops: Vec<_> = first.into_iter().collect();
            stops.retain(|key| key.starts_with("tab-"));
            for _ in 0..60 {
                stroke(&mut rt, Key::Tab);
                let on = focus(&rt);
                if seen.contains(&on) {
                    break;
                }
                seen.push(on.clone());
                stops.extend(on.filter(|key| key.starts_with("tab-")));
                if dialog == Dialog::Shortcuts && !stops.is_empty() {
                    break;
                }
            }
            if stops != [by.clone()] {
                let line = format!("{view:?} {dialog:?}: {stops:?}, not {by}");
                wrong.lock().unwrap().push(line);
            }
        }
    });
    let mut wrong = wrong.into_inner().unwrap();
    wrong.sort();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A knob that has to be picked up says so in its row for two seconds.
#[test]
fn b16_a_hint_that_comes_and_goes_moves_no_mapping() {
    let mut wrong = vec![];
    for view in [VIEWS[0], VIEWS[1], VIEWS[4]] {
        let mut rt = window(view, |_| ());
        scene(&mut rt, many);
        let rows = |rt: &Runtime<State>| -> Vec<_> {
            let all = rt.elements().into_iter();
            all.filter_map(|e| Some((e.key?, e.rect)))
                .filter(|(key, _)| key.starts_with("midi-enable-"))
                .filter(|(key, rect)| under(rt, middle(*rect)).as_ref() == Some(key))
                .collect()
        };
        let before = rows(&rt);
        assert!(before.len() > 1, "{view:?}: {before:?}");
        rt.update(|s, _| {
            let waits = r#"{"binding_id":"0","pickup_wait_count":2,"controller_norm":0.2,"target_norm":0.5}"#;
            let later = std::time::Instant::now() + std::time::Duration::from_secs(3600);
            s.midi.monitor.event(29, waits, later);
        });
        rt.frame(0.016);
        rt.frame(0.3);
        for (key, place) in before {
            let now = under(&rt, middle(place));
            if now.as_ref() != Some(&key) {
                let to = element(&rt, &key).map(|e| e.rect[1] - place[1]);
                wrong.push(format!("{view:?}: {key} moved by {to:?}, there is {now:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Prints where Tab and Shift+Tab go in the settings.
#[test]
#[ignore = "prints what it finds"]
fn tab_order() {
    in_every(&[VIEWS[0], VIEWS[6]], |view| {
        let mut rt = window(view, |_| ());
        for dialog in [
            Dialog::Preferences,
            Dialog::License,
            Dialog::Updates,
            Dialog::About,
        ] {
            for shift in [false, true] {
                scene(&mut rt, known);
                rt.update(move |s, _| {
                    s.dismiss();
                    s.open(dialog);
                });
                rt.frame(0.6);
                rt.frame(0.6);
                let mut stops = vec![focus(&rt).unwrap_or_default()];
                for _ in 0..30 {
                    rt.key(KeyEvent {
                        key: Key::Tab,
                        mods: Mods {
                            shift,
                            ..Mods::default()
                        },
                    });
                    rt.frame(0.3);
                    rt.frame(0.3);
                    stops.push(focus(&rt).unwrap_or_default());
                }
                println!(
                    "ORDER {view:?} {dialog:?} shift {shift}: {}",
                    stops.join(" ")
                );
            }
        }
    });
}
/// Prints what comes to lie at the places of the answers of the extra output.
#[test]
#[ignore = "prints what it finds"]
fn copy_places() {
    for view in VIEWS {
        let mut rt = window(view, |_| ());
        scene(&mut rt, copying);
        let old = rect(&rt, "phones-stop");
        for state in ["running", "stopping", "stopped", "unknown"] {
            rt.update(move |s, _| match state {
                "stopping" => s.stop_headphones(),
                "stopped" => stopped(s),
                "unknown" => s.headphones.stop_unconfirmed = true,
                _ => {}
            });
            rt.frame(0.016);
            let e = element(&rt, "phones-stop").unwrap();
            let hits = across(old).filter(|at| under(&rt, *at).as_deref() == Some("phones-stop"));
            println!(
                "COPY {view:?} {state}: {:?} {:?} on {} of 20, hint {:?}",
                e.accessible_name,
                e.rect,
                hits.count(),
                rt.state.headphone_hint()
            );
        }
    }
}

/// Unmuting is a way for a level to rise, too. It can be turned up while it is
/// muted, where nobody hears how far.
#[test]
fn b17_a_copy_that_is_turned_up_while_muted_comes_back_no_louder_than_a_rise() {
    let mut rt = window(VIEWS[0], |_| ());
    scene(&mut rt, copying);
    let before = rt.state.headphones.gain;
    rt.update(|s, _| s.set_headphone_level(0., true));
    rt.frame(0.2);
    assert!(rt.state.headphones.muted);
    let up = rt.find("phones-up").unwrap();
    for _ in 0..40 {
        click(&mut rt, up);
        rt.frame(0.3);
    }
    let gain = rt.state.headphones.gain;
    let mute = rt.find("phones-mute").unwrap();
    click(&mut rt, mute);
    assert!(!rt.state.headphones.muted);
    let now = rt.state.headphones.gain;
    assert!(
        now <= before + 3.,
        "it was heard at {before} dB, set to {gain} dB in silence, and is at {now} dB in one step"
    );
}

/// The recording end of a cable gives back what goes to its playback end.
#[test]
fn b18_a_copy_to_the_cable_that_the_input_records_is_warned_about() {
    let mut rt = window(VIEWS[0], |_| ());
    scene(&mut rt, |s| {
        open_scene(s, "headphones");
        let device = s.session.device.as_mut().unwrap();
        device.input_endpoint_id = Some("CABLE Output".into());
        device.output_endpoint_id = Some("Headphones (USB DAC)".into());
    });
    let to = rt.state.headphone_choices().into_iter();
    let ids: Vec<_> = to.filter_map(|d| d.output_endpoint_id.clone()).collect();
    println!("LOOP choices {ids:?} device {:?}", rt.state.session.device);
    rt.update(|s, _| s.headphones.selected = "CABLE Input".into());
    rt.frame(0.3);
    let said: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| e.path.contains("dialog-"))
        .filter_map(|e| e.text)
        .filter(|text| {
            let text = text.to_lowercase();
            text.contains("feed") || text.contains("loop") || text.contains("records")
        })
        .collect();
    println!("LOOP hint {:?} said {said:?}", rt.state.headphone_hint());
    assert!(rt.state.headphone_hint().is_some() || !said.is_empty());
}

/// The dialog, the message, the patch, what is selected and what is kept.
fn seen(rt: &Runtime<State>) -> String {
    let s = &rt.state;
    let on = s.editor.current().map(|node| node.name.clone());
    let (dialog, nodes) = (s.dialog, s.editor.graph.nodes.len());
    let cables = s.editor.graph.connections.len();
    format!(
        "{dialog:?}, {on:?} selected, {nodes} nodes, {cables} cables, {:?} {} {}",
        s.message,
        s.sidebar,
        kept(s)
    )
}

/// The second click of a double click on what closes a dialog comes to the
/// window below it, which nobody has seen there yet.
#[test]
fn b19_a_double_click_on_what_closes_a_dialog_does_nothing_below_it() {
    // One of each kind that did something in one of these windows.
    let some = [
        ("removing", "midi-keep"),
        ("quit", "cancel"),
        ("headphones", "phones-close"),
        ("pages", "pages-done"),
        ("about", "dismiss"),
    ];
    double_clicks_on_ways_out(&[VIEWS[0], VIEWS[3], VIEWS[6]], &some);
}
#[test]
#[ignore = "the full sweep, takes over ten minutes"]
fn b19_a_double_click_on_what_closes_a_dialog_does_nothing_below_it_everywhere() {
    double_clicks_on_ways_out(&VIEWS, &[]);
}
/// Only `some` ways out of these scenes, or every way out of every scene.
fn double_clicks_on_ways_out(views: &[super::frame::View], some: &[(&str, &str)]) {
    const WAYS: [&str; 7] = [
        "dismiss",
        "cancel",
        "cancel-devices",
        "phones-close",
        "pages-done",
        "midi-done",
        "midi-keep",
    ];
    type Scene = (&'static str, fn(&mut State));
    const MORE: [Scene; 2] = [
        ("mapping", |s| {
            mapped(s);
            let key = s.mapping_rows()[0].key.clone();
            s.edit_mapping(key);
        }),
        ("removing", |s| {
            mapped(s);
            let key = s.mapping_rows()[0].key.clone();
            s.remove_mapping(&key);
        }),
    ];
    let wrong = std::sync::Mutex::new(vec![]);
    in_every(views, |view| {
        let mut rt = window(view, |_| ());
        let all = crate::scenes::SCENES.iter().copied();
        for (name, open) in all.chain(MORE) {
            for way in WAYS {
                if !some.is_empty() && !some.contains(&(name, way)) {
                    continue;
                }
                let mut after = vec![];
                for clicks in [1, 2] {
                    ask(&mut rt, |_| ());
                    rt.update(move |s, _| {
                        let scale = s.settings.preferences.ui_scale;
                        open(s);
                        s.settings.preferences.ui_scale = scale;
                    });
                    rt.frame(0.6);
                    rt.frame(0.6);
                    if rt.state.dialog == Dialog::None || rt.find(way).is_none() {
                        break;
                    }
                    let at = middle(rect(&rt, way));
                    if under(&rt, at).as_deref() != Some(way) {
                        break;
                    }
                    click(&mut rt, at);
                    if rt.state.dialog != Dialog::None {
                        break;
                    }
                    let below = under(&rt, at);
                    if clicks == 2 {
                        click(&mut rt, at);
                    }
                    rt.pointer_move(1., 1.);
                    rt.frame(0.6);
                    rt.frame(0.6);
                    // What lies below is drawn, whether it takes the click or not.
                    let maximizes = rt.take_toggle_maximized();
                    after.push((seen(&rt), below, maximizes));
                }
                if let [(once, ..), (twice, below, maximizes)] = &after[..] {
                    if once != twice || *maximizes {
                        let now: String = twice.chars().take(70).collect();
                        let line = format!("{view:?} {name}, {way}: {below:?}, {now}");
                        wrong.lock().unwrap().push(line);
                    }
                }
            }
        }
    });
    let mut wrong = wrong.into_inner().unwrap();
    wrong.sort();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Focus goes from Cancel to the answer that takes the control as soon as one is
/// found, and a key always passes the shield.
#[test]
fn b20_enter_on_cancel_never_takes_a_control_that_came_up_meanwhile() {
    let mut rt = window(VIEWS[0], |_| ());
    scene(&mut rt, |s| {
        listening(s);
        // Nothing is mapped yet, so nothing has to be replaced.
        let mut patch = s.editor.graph.to_json();
        patch["midi_control_bindings"] = serde_json::json!([]);
        let free = crate::graph::Graph::from_json(&patch).unwrap();
        s.editor.load(free);
    });
    rt.update(|s, tx| s.steady.tab_to(tx, "midi-cancel", true));
    rt.frame(0.016);
    assert_eq!(focus(&rt).as_deref(), Some("midi-cancel"));
    let before = rt.state.editor.graph.to_json();
    rt.update(|s, _| moved(s, "Keystep 37", 33));
    rt.frame(0.016);
    let on = focus(&rt);
    stroke(&mut rt, Key::Enter);
    let asks = rt.state.midi.confirm.is_some();
    println!(
        "ENTER on {on:?}, asks {asks}, message {:?}",
        rt.state.message
    );
    assert!(
        before == rt.state.editor.graph.to_json() && !asks,
        "taken with {on:?}"
    );
}

/// A list of choices is one stop for Tab, at the choice that is on.
#[test]
fn b15_tab_reaches_the_choice_that_is_on() {
    let mut rt = window(VIEWS[0], |_| ());
    scene(&mut rt, |s| {
        open_scene(s, "devices");
        let last = s.picker.rows().last().unwrap().catalog_id.clone();
        s.picker.choose(&last);
    });
    let (mut on, mut off) = (vec![], vec![]);
    for (_, node) in &rt.accessibility_tree().nodes {
        if format!("{:?}", node.role()) == "RadioButton" {
            let chosen = format!("{:?}", node.toggled()).contains("True");
            let list = if chosen { &mut on } else { &mut off };
            list.extend(node.author_id().map(str::to_owned));
        }
    }
    // One of the systems, one input and one output, and not the first of each.
    let lists = ["mode-", "input-", "output-"];
    let chosen = lists.map(|list| on.iter().filter(|key| key.starts_with(list)).count());
    assert_eq!((chosen, on.len()), ([1; 3], 3), "{on:?}");
    assert!(off.contains(&"input-0".to_owned()) && off.contains(&"output-0".to_owned()));
    let mut stops = vec![];
    for _ in 0..30 {
        stroke(&mut rt, Key::Tab);
        rt.frame(0.3);
        stops.extend(focus(&rt));
    }
    for key in &on {
        assert!(stops.contains(key), "{key} is on, Tab stops at {stops:?}");
    }
    for key in &off {
        assert!(!stops.contains(key), "{key} is off, Tab stops at {stops:?}");
    }
}

/// In a small window a row of the library can lie below an answer, and a press on
/// that puts the plug-in into the route.
#[test]
fn b19_a_double_click_on_what_closes_a_dialog_leaves_the_patch_alone() {
    type Case = (&'static str, fn(&mut State), &'static str);
    // Each over the view of the sidebar from which a person comes to it.
    const CASES: [Case; 7] = [
        ("save", |s| s.open(Dialog::Save), "cancel"),
        ("rename", |s| s.open(Dialog::Rename), "cancel"),
        ("delete", |s| s.open(Dialog::Delete), "cancel"),
        ("quit", |s| s.open(Dialog::Quit), "cancel"),
        ("devices", |s| s.open(Dialog::Devices), "cancel-devices"),
        (
            "extra output",
            |s| s.open(Dialog::Headphones),
            "phones-close",
        ),
        (
            "remove a mapping",
            |s| {
                many(s);
                let key = s.mapping_rows()[0].key.clone();
                s.remove_mapping(&key);
            },
            "midi-keep",
        ),
    ];
    let wrong = std::sync::Mutex::new(vec![]);
    in_every(&VIEWS, |view| {
        let mut rt = window(view, |_| ());
        for (name, open, close) in CASES {
            let show = |rt: &mut Runtime<State>| {
                ask(rt, |s| {
                    open_scene(s, "editor");
                    s.dismiss();
                    s.sidebar = true;
                });
                rt.update(move |s, _| open(s));
                rt.frame(0.6);
                rt.frame(0.6);
            };
            show(&mut rt);
            let place = rect(&rt, close);
            click(&mut rt, middle(place));
            assert_eq!(rt.state.dialog, Dialog::None, "{name}");
            let below = across(place).filter_map(|at| Some((under(&rt, at)?, at)));
            let below: std::collections::BTreeMap<_, _> = below.collect();
            for (key, at) in below {
                show(&mut rt);
                let before = rt.state.editor.graph.to_json();
                click(&mut rt, at);
                click(&mut rt, at);
                rt.frame(0.1);
                let graph = &rt.state.editor.graph;
                if graph.to_json() != before {
                    let nodes = graph.nodes.len();
                    let line = format!("{view:?} {name}: {key}, {nodes} nodes now");
                    wrong.lock().unwrap().push(line);
                }
            }
        }
    });
    let mut wrong = wrong.into_inner().unwrap();
    wrong.sort();
    assert!(wrong.is_empty(), "the patch has changed: {wrong:#?}");
}

/// Prints how much of a settings page is for its text, with the tabs in or out.
#[test]
#[ignore = "prints what it finds"]
fn settings_room() {
    for view in VIEWS {
        let mut rt = window(view, known);
        for (dialog, ..) in &TABS {
            rt.update(|s, _| s.open(*dialog));
            rt.frame(0.6);
            rt.frame(0.6);
            let whole = rect(&rt, &format!("dialog-{dialog:?}"))[3];
            let all = rt.elements();
            let named = |key: &str| {
                all.iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some(key))
            };
            let room = named("dialog-scroll").map(|e| e.rect[3]);
            let tabs = named("settings-tabs").unwrap();
            let inside = tabs.path.contains("dialog-scroll");
            println!(
                "ROOM {view:?} {dialog:?}: scroll {room:?} of {whole}, part {:?}, tabs {:?} inside {inside}",
                room.map(|room| room / whole),
                tabs.rect
            );
        }
    }
}

/// The sidebar's own way out stands on the edge of the MIDI view.
#[test]
fn ok_the_midi_view_can_be_left_and_all_notes_stopped_in_every_window() {
    let mut wrong = vec![];
    for view in VIEWS {
        let mut rt = window(view, |_| ());
        scene(&mut rt, many);
        for key in ["hide-side", "midi-panic"] {
            let Some(e) = element(&rt, key) else {
                wrong.push(format!("{view:?}: no {key}"));
                continue;
            };
            let hits = across(e.rect).filter(|at| under(&rt, *at).as_deref() == Some(key));
            let hits = hits.count();
            if hits < 20 {
                let at = e.rect;
                wrong.push(format!("{view:?}: {hits} of 20 points of {key} at {at:?}"));
            }
        }
        let tab = rect(&rt, "hide-side");
        let mut beside = 0;
        for e in rt.elements() {
            let Some(key) = e.key.filter(|key| key.starts_with("midi-") && e.focusable) else {
                continue;
            };
            let [x, y, w, h] = e.rect;
            let apart = x + w <= tab[0] || y + h <= tab[1] || y >= tab[1] + tab[3];
            // The list itself goes on below it.
            if e.visible[3] > 0. && key != "midi-panel" {
                beside += 1;
                if !apart {
                    let at = e.rect;
                    wrong.push(format!("{view:?}: {key} {at:?} is under the tab {tab:?}"));
                }
            }
        }
        assert!(beside > 0, "{view:?}");
        let at = middle(tab);
        click(&mut rt, at);
        assert!(!rt.state.sidebar, "{view:?}");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The engine ends the wait for a lost device by itself. The answers change.
#[test]
fn b21_a_click_that_was_to_stop_the_audio_saves_no_route() {
    let mut wrong = vec![];
    for view in VIEWS {
        let mut rt = window(view, |_| ());
        scene(&mut rt, |s| {
            open_scene(s, "devices");
            // Another route than the one that is chosen in the dialog.
            let mut old = s.picker.config().unwrap();
            old.display_name = "The route before".into();
            old.output_endpoint_id = Some("Speakers (Realtek Audio)".into());
            s.settings.audio_device = Some(old);
            s.session.running = true;
            s.session.status = Status::Lost;
        });
        let at = middle(rect(&rt, "stop-disconnected"));
        let saved = |rt: &Runtime<State>| rt.state.settings.audio_device.clone();
        let before = saved(&rt);
        rt.update(|s, _| {
            s.session.running = false;
            s.session.status = Status::Stopped;
        });
        rt.frame(0.016);
        let below = under(&rt, at);
        click(&mut rt, at);
        rt.frame(0.3);
        let now = saved(&rt);
        if now != before {
            let name = now.map(|device| device.display_name);
            wrong.push(format!("{view:?}: {below:?} saved {name:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// No shortcut answers a question or puts another dialog in its place, and a
/// window that is closed over one loses nothing.
#[test]
fn ok_no_shortcut_and_no_closed_window_answers_a_question() {
    let spec = AppSpec {
        on_key: Some(State::key_down),
        ..AppSpec::new("behd9", VIEWS[0].0, State::default, crate::ui::view)
    };
    let mut rt = App::new(spec)
        .init(State::default)
        .on_key_capture(State::key_first)
        .headless_runtime(VIEWS[0].0, Env::new(true, 1.));
    let ctrl = |shift: bool| Mods {
        cmd: true,
        ctrl: true,
        shift,
        ..Mods::default()
    };
    let mut keys = vec![
        (Key::Delete, Mods::default()),
        (Key::Backspace, Mods::default()),
    ];
    for c in "snozyxcvdalfbmek0,p".chars() {
        keys.push((Key::Command(c), ctrl(false)));
        keys.push((Key::Command(c), ctrl(true)));
    }
    for (name, open, _) in QUESTIONS {
        ask(&mut rt, open);
        rt.frame(0.6);
        let dialog = rt.state.dialog;
        let before = outcome(&rt.state);
        let patch = rt.state.editor.graph.to_json();
        for (key, mods) in &keys {
            rt.key(KeyEvent {
                key: key.clone(),
                mods: *mods,
            });
            rt.frame(0.016);
            let s = &rt.state;
            assert_eq!(s.dialog, dialog, "{name}, {key:?} {mods:?}");
            assert_eq!(outcome(s), before, "{name}, {key:?} {mods:?}");
        }
        let dirty = rt.state.editor.dirty;
        rt.update(|s, _| s.close_window(false));
        rt.frame(0.6);
        assert_eq!(rt.state.editor.dirty, dirty, "{name}");
        assert!(rt.state.editor.graph.to_json() == patch, "{name}");
    }
}

/// The pointer rests where the answer of a dialog comes up, and a click is on its
/// way when a key opens it. It is the same when the dialog comes by itself.
#[test]
fn b22_a_dialog_that_a_key_opens_takes_no_click_before_it_can_be_read() {
    type Case = (&'static str, fn(&mut State), Dialog, &'static str);
    const CASES: [Case; 4] = [
        (
            "devices",
            |s| {
                open_scene(s, "devices");
                let mut old = s.picker.config().unwrap();
                old.display_name = "The route before".into();
                s.settings.audio_device = Some(old);
            },
            Dialog::Devices,
            "choose",
        ),
        (
            "extra output",
            |s| {
                open_scene(s, "headphones");
                s.headphones.stand_in = true;
                let to = s.headphone_choices()[0].output_endpoint_id.clone();
                s.settings.preferences.native.headphone_endpoint = to.unwrap();
            },
            Dialog::Headphones,
            "phones-start",
        ),
        (
            "preferences",
            |s| open_scene(s, "preferences"),
            Dialog::Preferences,
            "contrast",
        ),
        (
            "extra output, running",
            copying,
            Dialog::Headphones,
            "phones-stop",
        ),
    ];
    let mut wrong = vec![];
    for (view, own) in [VIEWS[0], VIEWS[1], VIEWS[3]]
        .into_iter()
        .flat_map(|view| [(view, false), (view, true)])
    {
        let mut rt = window(view, |_| ());
        for (name, open, dialog, key) in CASES {
            let state = |s: &State| format!("{} {}", kept(s), s.headphones.active());
            scene(&mut rt, open);
            rt.update(move |s, _| s.open(dialog));
            rt.frame(0.6);
            let at = middle(rect(&rt, key));
            if under(&rt, at).as_deref() != Some(key) {
                continue;
            }
            rt.update(|s, _| s.dismiss());
            rt.pointer_move(at.0, at.1);
            rt.frame(0.6);
            rt.frame(0.6);
            let before = state(&rt.state);
            // As `State::key_down` does for its shortcut.
            let opens = move |s: &mut State| s.open(dialog);
            rt.update(move |s, tx| if own { opens(s) } else { s.comes(tx, opens) });
            rt.frame(0.016);
            let below = under(&rt, at);
            click(&mut rt, at);
            if state(&rt.state) != before {
                let case = format!("{view:?} {name}, own: {own}");
                wrong.push(format!("{case}: {below:?} counts at once"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
