//! The whole window, as the app draws it: what its parts have to agree on.
use super::*;
use crate::levels::Direction;
use rune::rune_a11y::{Action, ActionData};
use rune::{App, AppSpec, ElementInfo, Env, Key, KeyEvent, Mods, Runtime};
use std::time::{Duration, UNIX_EPOCH};
mod aims;
mod gestures;
mod keys;
pub(super) mod motion;
mod next;
mod parts;
mod presses;
mod quiet;
mod results;
mod safety;
mod side;
mod stack;

const START: std::time::SystemTime = UNIX_EPOCH;

/// One of the inspection scenes in a window, with no engine, device or network.
fn driver(scene: &str, w: f32, h: f32) -> Runtime<State> {
    window(scene, w, h, None)
}
type Poll = fn(&mut State, f64, &mut Tx) -> bool;
fn window(scene: &str, w: f32, h: f32, poll: Option<Poll>) -> Runtime<State> {
    let (_, scene) = crate::scenes::SCENES
        .iter()
        .find(|(name, _)| *name == scene)
        .expect("a scene");
    let app = App::new(AppSpec {
        poll,
        ..AppSpec::new("PatchTray window tests", (w, h), State::default, view)
    })
    .init(move || {
        let mut s = State::default();
        scene(&mut s);
        s
    });
    let mut rt = app
        .on_key_capture(State::key_first)
        .headless_runtime((w, h), Env::new(true, 1.));
    // Otherwise the clock of the computer goes on while that of the test waits.
    rt.set_wall_time(START);
    rt.window_focus(true);
    rt.frame(0.);
    rt.frame(0.016);
    rt
}
fn resize(rt: &mut Runtime<State>, w: f32, h: f32) {
    rt.set_viewport((w, h), 1.);
    rt.frame(0.016);
}
fn change(rt: &mut Runtime<State>, f: impl FnOnce(&mut State)) {
    rt.update(|s, tx| s.comes(tx, f));
    rt.frame(0.016);
}
/// Past every transition, and past the time that makes two clicks a pair.
fn settle(rt: &mut Runtime<State>) {
    rt.frame(0.4);
    rt.frame(0.4);
}
fn now(rt: &Runtime<State>) -> Vec<ElementInfo> {
    let mut all = rt.elements();
    all.retain(|e| !e.exiting);
    all
}
fn find(rt: &Runtime<State>, key: &str) -> Option<ElementInfo> {
    now(rt).into_iter().find(|e| e.key.as_deref() == Some(key))
}
#[track_caller]
fn get(rt: &Runtime<State>, key: &str) -> ElementInfo {
    find(rt, key).unwrap_or_else(|| panic!("no {key}"))
}
fn whole(e: &ElementInfo) -> bool {
    e.rect[2] > 0. && (0..4).all(|i| (e.visible[i] - e.rect[i]).abs() < 0.6)
}
fn stroke(rt: &mut Runtime<State>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    rt.frame(0.016);
}
fn click(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.016);
}
fn focus(rt: &mut Runtime<State>, key: &str) {
    rt.update(|s, tx| s.steady.tab_to(tx, key, true));
    rt.frame(0.016);
    assert_eq!(focused(rt).as_deref(), Some(key));
}
fn focused(rt: &Runtime<State>) -> Option<String> {
    let mut all = rt.elements().into_iter();
    all.find(|e| e.focused).and_then(|e| e.key)
}
fn peaks(s: &mut State, input: f32, output: f32) {
    let side = |peak: f32| {
        let clipped = peak >= 1.;
        format!(r#"[{{"channel":0,"peak":{peak},"rms":0.1,"clipped":{clipped}}}]"#)
    };
    let (input, output) = (side(input), side(output));
    let levels = format!(r#"{{"generation":2,"inputs":{input},"outputs":{output}}}"#);
    s.levels.ingest(18, &levels);
}
fn load(s: &mut State, calls: u64, dropouts: u64) {
    let stats = format!(
        r#"{{"cpu_load":0.047,"peak_load":0.11,"headroom_us":1200,"xrun_count":{dropouts},"device_xrun_count":0,"dsp_xrun_count":{dropouts},"callback_count":{calls},"xrun":false}}"#
    );
    s.levels.ingest(3, &stats);
}

// ---- The master levels ----

/// The most that a level rises within `SPAN` seconds.
const RISE: f64 = 3.;
const SPAN: f64 = 0.1;

/// One of the scenes with levels, and something in the place of the engine that
/// the extra output asks. Without it nothing there would move at all. The levels
/// go by the clock of the app. The rest of what the app does between two frames
/// has timers that go by the clock of the computer.
fn levels_driver(scene: &str) -> Runtime<State> {
    let poll: Poll = |s, time, tx| {
        s.time = time;
        follow_levels(s, tx)
    };
    let mut rt = window(scene, 1280., 800., Some(poll));
    rt.state.headphones.stand_in = true;
    rt
}
/// Every control that can raise a master level or the extra output, or could,
/// and the scene that has it.
const LEVELS: [(&str, &str); 10] = [
    ("editor", "fader-in"),
    ("editor", "fader-out"),
    ("editor", "reset-in"),
    ("editor", "reset-out"),
    ("editor", "master-level"),
    ("editor", "volume-up"),
    ("inspect", "gain-value"),
    ("inspect", "gain-up"),
    ("monitoring", "phones-level"),
    ("monitoring", "phones-up"),
];
fn levels(rt: &Runtime<State>) -> [f64; 3] {
    let s = &rt.state;
    [
        s.session.input_gain,
        s.session.output_gain,
        s.headphones.gain,
    ]
}
/// Sets all of them, and waits until another click would not make a pair.
fn set_levels(rt: &mut Runtime<State>, db: f64) {
    rt.update(|s, _| {
        s.session.input_gain = db;
        s.session.output_gain = db;
        s.headphones.gain = db.min(0.);
    });
    rt.frame(0.6);
}
type Act = fn(&mut Runtime<State>, &str);
/// Tries each of these on every control, from a low level, the lowest and a loud
/// one. `expected` is the most that each one raises anything by. An action that
/// did nothing anywhere would prove nothing, nor would a control that nothing
/// moved.
fn nothing_raises_a_level_by_much(acts: &[(&str, Act)], expected: &[f64]) {
    let mut issues = vec![];
    let mut raised = vec![0.; acts.len()];
    for scene in ["editor", "inspect", "monitoring"] {
        let mut rt = levels_driver(scene);
        for (_, key) in LEVELS.iter().filter(|(at, _)| *at == scene) {
            let mut moved = false;
            // Only a loud level is what a reset moves.
            let loud = key.starts_with("reset").then_some(6.);
            for from in [-24., -60.].into_iter().chain(loud) {
                for (i, (name, act)) in acts.iter().enumerate() {
                    set_levels(&mut rt, from);
                    let before = levels(&rt);
                    act(&mut rt, key);
                    moved |= levels(&rt) != before;
                    let rises = levels(&rt).map(|db| db - from);
                    let rise = rises.into_iter().fold(0., f64::max);
                    raised[i] = rise.max(raised[i]);
                    // A reset only ever goes down.
                    let most = if key.starts_with("reset") { 0. } else { RISE };
                    if rise > most + 1e-6 {
                        issues.push(format!("{name} on {key} at {from}: {rise:+.1} dB"));
                    }
                }
            }
            if !moved {
                issues.push(format!("nothing moved {key}"));
            }
        }
    }
    assert!(issues.is_empty(), "{}", issues.join("\n"));
    assert_eq!(raised, expected);
}

#[test]
fn no_single_move_of_the_pointer_raises_a_level_by_much() {
    let acts: [(&str, Act); 4] = [
        ("a click", |rt, key| click(rt, key)),
        ("a double click", |rt, key| {
            click(rt, key);
            click(rt, key);
        }),
        ("a jerk up", |rt, key| {
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_move(x, y - 500.);
            rt.pointer_up(x, y - 500.);
            rt.frame(0.016);
        }),
        ("the wheel", |rt, key| {
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_move(x, y);
            for dy in [-120., 120.] {
                rt.wheel_event(rune::WheelEvent::new(0., dy).at(x, y));
                rt.frame(0.016);
            }
        }),
    ];
    // The clicks are on a button that raises by one.
    nothing_raises_a_level_by_much(&acts, &[1., 2., 3., 0.]);
}

#[test]
fn no_single_key_raises_a_level_by_much() {
    fn on(rt: &mut Runtime<State>, key: &str, press: Key) {
        rt.update(|s, tx| s.steady.tab_to(tx, key, true));
        stroke(rt, press);
    }
    let acts: [(&str, Act); 8] = [
        ("Up", |rt, key| on(rt, key, Key::Up)),
        ("Right", |rt, key| on(rt, key, Key::Right)),
        ("Page Up", |rt, key| on(rt, key, Key::PageUp)),
        ("End", |rt, key| on(rt, key, Key::End)),
        ("Enter", |rt, key| on(rt, key, Key::Enter)),
        ("Space", |rt, key| on(rt, key, Key::Text(" ".into()))),
        ("+", |rt, key| on(rt, key, Key::Text("+".into()))),
        ("0", |rt, key| on(rt, key, Key::Text("0".into()))),
    ];
    // Enter and Space are on a button that raises by one.
    nothing_raises_a_level_by_much(&acts, &[1., 1., 3., 0., 1., 1., 0., 0.]);
}

#[test]
fn no_single_assistive_action_raises_a_level_by_much() {
    fn ask(rt: &mut Runtime<State>, key: &str, action: Action, value: Option<f64>) {
        rt.accessibility_action(key, action, value.map(ActionData::NumericValue));
        rt.frame(0.016);
    }
    let acts: [(&str, Act); 4] = [
        ("a press", |rt, key| ask(rt, key, Action::Click, None)),
        ("a step", |rt, key| ask(rt, key, Action::Increment, None)),
        ("the highest value", |rt, key| {
            ask(rt, key, Action::SetValue, Some(12.))
        }),
        ("a value of zero", |rt, key| {
            ask(rt, key, Action::SetValue, Some(0.))
        }),
    ];
    nothing_raises_a_level_by_much(&acts, &[1., 1., 3., 3.]);
}

/// What a screen reader asks of a control. The next frame does it.
fn request(rt: &mut Runtime<State>, key: &str, action: Action, value: Option<f64>) {
    rt.accessibility_action(key, action, value.map(ActionData::NumericValue));
}
/// Turns a level up, in one of the ways that its control has.
fn hammer(rt: &mut Runtime<State>, key: &str, way: usize) {
    let (x, y) = rt.find(key).unwrap();
    match way {
        0 => {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
        }
        1 => {
            rt.pointer_down(x, y);
            for i in 1..=6 {
                rt.pointer_move(x, y - 40. * i as f32);
            }
            rt.pointer_up(x, y - 240.);
        }
        2 | 3 => {
            rt.update(|s, tx| s.steady.tab_to(tx, key, true));
            let press = if way == 2 { Key::PageUp } else { Key::Enter };
            rt.key(KeyEvent {
                key: press,
                mods: Mods::default(),
            });
        }
        4 => request(rt, key, Action::SetValue, Some(12.)),
        5 => request(rt, key, Action::Increment, None),
        _ => request(rt, key, Action::Click, None),
    }
}
/// The most that any level rose by within `SPAN`, in what was seen at each time.
fn steepest(seen: &[(f64, [f64; 3])]) -> f64 {
    let mut most: f64 = 0.;
    for (i, (from, low)) in seen.iter().enumerate() {
        // What it was at a time, it was until the next one.
        for (_, high) in seen[i..].iter().take_while(|(t, _)| t - from < SPAN - 1e-4) {
            for side in 0..3 {
                most = most.max(high[side] - low[side]);
            }
        }
    }
    most
}

#[test]
fn no_control_raises_a_level_by_more_than_three_in_a_tenth_of_a_second() {
    println!("control        largest rise in 100 ms, by each way to turn it");
    for scene in ["editor", "inspect", "monitoring"] {
        let mut rt = levels_driver(scene);
        for (_, key) in LEVELS.iter().filter(|(at, _)| *at == scene) {
            let ways: Vec<f64> = (0..7)
                .map(|way| {
                    set_levels(&mut rt, -24.);
                    let mut seen = vec![(0., levels(&rt))];
                    // A little longer than the time that the limit is about.
                    for i in 1..=12 {
                        hammer(&mut rt, key, way);
                        rt.frame(0.012);
                        seen.push((f64::from(i) * 0.012, levels(&rt)));
                    }
                    steepest(&seen)
                })
                .collect();
            println!("{key:<14} {ways:.1?}");
            let most = ways.into_iter().fold(0., f64::max);
            let expected = if key.starts_with("reset") { 0. } else { RISE };
            assert!((most - expected).abs() < 1e-6, "{key}: {most}");
        }
    }
}

#[test]
fn no_sequence_of_actions_raises_a_level_faster_than_that() {
    // Always the same numbers, spread like chance.
    let mut dice = 12_345_u64;
    let mut roll = |sides: usize| {
        dice = dice
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (dice >> 33) as usize % sides
    };
    for scene in ["editor", "inspect", "monitoring"] {
        let mut rt = levels_driver(scene);
        let keys: Vec<_> = LEVELS.iter().filter(|(at, _)| *at == scene).collect();
        let (mut time, mut seen, mut risen) = (0., vec![], 0.);
        for i in 0..120 {
            if i % 40 == 0 {
                set_levels(&mut rt, -24.);
                time += 0.6;
                seen.clear();
            }
            // Several within one frame, on any of the controls.
            for _ in 0..1 + roll(3) {
                let (_, key) = keys[roll(keys.len())];
                match roll(9) {
                    // Down and up again gains nothing either.
                    7 => request(&mut rt, key, Action::SetValue, Some(-30.)),
                    8 => {
                        let (x, y) = rt.find(key).unwrap();
                        rt.pointer_down(x, y);
                        rt.pointer_move(x, y - 300.);
                        rt.key(KeyEvent {
                            key: Key::PageDown,
                            mods: Mods::default(),
                        });
                        rt.pointer_up(x, y + 2.);
                    }
                    way => hammer(&mut rt, key, way),
                }
            }
            let step = [0.001, 0.004, 0.008, 0.016, 0.03][roll(5)];
            rt.frame(step);
            time += step;
            seen.push((time, levels(&rt)));
            let rise = steepest(&seen);
            assert!(rise <= RISE + 1e-6, "{scene}, {i}: {rise}");
            risen = rise.max(risen);
        }
        assert!((risen - RISE).abs() < 1e-6, "{scene}: only {risen}");
    }
}

/// A flick of the hand is as long as it is, however often the mouse reports.
#[test]
fn a_flick_goes_as_far_however_often_the_pointer_reports() {
    for (scene, key) in [
        ("editor", "fader-out"),
        ("editor", "master-level"),
        ("inspect", "gain-value"),
    ] {
        let mut rt = levels_driver(scene);
        for held in [0.02, 0.25] {
            let ends = [1, 7, 15, 60].map(|reports| {
                set_levels(&mut rt, -24.);
                let (x, y) = rt.find(key).unwrap();
                rt.pointer_down(x, y);
                rt.frame(0.001);
                for i in 1..=reports {
                    rt.pointer_move(x, y - 150. * i as f32 / reports as f32);
                    // A fast mouse reports several times for each frame.
                    if reports < 60 || i % 4 == 0 {
                        rt.frame(0.015 / f64::from(reports.min(15)));
                    }
                }
                // Then the hand is still. The app draws when it asked to.
                let mut left = held - 0.015;
                while left > 0. {
                    let wake = rt.next_wake().map_or(left, |wake| wake.as_secs_f64());
                    rt.frame(wake.clamp(0.0005, left));
                    left -= wake.clamp(0.0005, left);
                }
                rt.pointer_up(x, y - 150.);
                rt.frame(0.);
                let level = levels(&rt).into_iter().fold(-60., f64::max);
                // Let go, it stays.
                rt.frame(0.5);
                assert_eq!(levels(&rt).into_iter().fold(-60., f64::max), level);
                level
            });
            let (low, high) = (
                ends.into_iter().fold(f64::MAX, f64::min),
                ends.into_iter().fold(f64::MIN, f64::max),
            );
            assert!(high - low <= RISE, "{key} after {held}: {ends:?}");
            let most = -24. + RISE * (1. + (held / SPAN).floor() + 1.);
            assert!(low > -24. && high <= most, "{key} after {held}: {ends:?}");
        }
    }
}

#[test]
fn a_held_fader_arrives_where_the_pointer_is() {
    // The most points between two reports. A slow mouse is no different.
    for step in [4., 20., 60., 400.] {
        let mut rt = levels_driver("editor");
        // Nothing else asks for frames.
        rt.set_system_reduced_motion(true);
        set_levels(&mut rt, -24.);
        settle(&mut rt);
        assert_eq!(rt.next_wake(), None);
        let (x, y) = rt.find("fader-out").unwrap();
        rt.pointer_down(x, y);
        let mut up = 0.;
        while up < 400. {
            up += step;
            rt.pointer_move(x, y - up);
            if up % 20. == 0. {
                rt.frame(0.001);
            }
        }
        // As a host does it: a frame whenever the app asked for one.
        let (mut time, mut frames) = (0., vec![]);
        while let Some(wake) = rt.next_wake().map(|wake| wake.as_secs_f64()) {
            time += wake;
            rt.frame(wake);
            frames.push(time);
            assert!(frames.len() <= 13, "{step}: {frames:?}");
        }
        assert_eq!(levels(&rt)[1], 12., "{step}: not there after {frames:?}");
        assert!(time <= 1.5, "{step}: {frames:?}");
        // Never faster than the cables, however far it has to go.
        let near = |two: &[f64]| two[1] - two[0] < 0.08;
        assert!(!frames.windows(2).any(near), "{step}: {frames:?}");
        // There it asks for nothing more, held or not.
        rt.frame(0.5);
        assert_eq!(rt.next_wake(), None, "{step}");
        // Down is at once, also while it still was on its way.
        rt.pointer_move(x, y + 200.);
        rt.frame(0.001);
        assert_eq!(levels(&rt)[1], -60., "{step}");
        rt.pointer_up(x, y + 200.);
        rt.frame(0.016);
        assert_eq!(levels(&rt), [-24., -60., -24.]);
    }
}

#[test]
fn turning_down_is_immediate_from_every_control() {
    fn ask(rt: &mut Runtime<State>, key: &str, value: f64) {
        request(rt, key, Action::SetValue, Some(value));
        rt.frame(0.001);
    }
    let sides = [
        ("fader-in", 0),
        ("fader-out", 1),
        ("master-level", 1),
        ("phones-level", 2),
    ];
    for (key, at) in sides {
        let scene = LEVELS.iter().find(|(_, it)| *it == key).unwrap().0;
        let mut rt = levels_driver(scene);
        for down in ["value", "Home", "drag"] {
            set_levels(&mut rt, -10.);
            // Right after it rose as far as it can.
            ask(&mut rt, key, 12.);
            assert_eq!(levels(&rt)[at], -7., "{key}");
            match down {
                "value" => ask(&mut rt, key, -60.),
                "Home" => {
                    focus(&mut rt, key);
                    stroke(&mut rt, Key::Home);
                }
                _ => {
                    let (x, y) = rt.find(key).unwrap();
                    rt.pointer_down(x, y);
                    rt.pointer_move(x, y + 900.);
                    rt.frame(0.001);
                    rt.pointer_up(x, y + 900.);
                    rt.frame(0.001);
                }
            }
            assert_eq!(levels(&rt)[at], -60., "{key}, {down}");
        }
    }
}

/// A drag that is on its way up when it ends another way stops, and what set the
/// level meanwhile is not taken back.
#[test]
fn a_level_on_its_way_stops_with_the_drag() {
    type End = fn(&mut Runtime<State>);
    let ends: [(&str, End); 5] = [
        ("released", |rt| rt.pointer_up(640., 10.)),
        ("another window", |rt| rt.window_focus(false)),
        ("Escape", |rt| stroke(rt, Key::Escape)),
        ("the section closes", |rt| {
            change(rt, |s| {
                s.faders = Some(false);
                s.sidebar = false;
            })
        }),
        ("a dialog", |rt| change(rt, |s| s.open(Dialog::About))),
    ];
    for (name, end) in ends {
        for key in ["fader-out", "master-level"] {
            // The status strip stays when a section of the sidebar closes.
            if (name, key) == ("the section closes", "master-level") {
                continue;
            }
            let mut rt = levels_driver("editor");
            set_levels(&mut rt, -24.);
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_move(x, y - 400.);
            rt.frame(0.016);
            rt.frame(0.11);
            assert_eq!(levels(&rt)[1], -18., "{name} on {key}");
            end(&mut rt);
            rt.frame(0.);
            let after = levels(&rt)[1];
            assert!(after <= -18., "{name} on {key}: {after}");
            for _ in 0..5 {
                rt.frame(0.11);
                assert_eq!(levels(&rt)[1], after, "{name} on {key}");
            }
        }
    }
    // Something else turns it down while the pointer still holds it high up.
    let mut rt = levels_driver("editor");
    set_levels(&mut rt, -24.);
    let (x, y) = rt.find("fader-out").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_move(x, y - 400.);
    rt.frame(0.016);
    rt.update(|s, _| s.session.output_gain = -50.);
    for _ in 0..5 {
        rt.frame(0.11);
        assert_eq!(levels(&rt)[1], -50.);
    }
    // It goes on from there, by as much as the pointer moves.
    let step = {
        let [_, _, _, h] = get(&rt, "fader-out").rect;
        (h - 10.) / 72.
    };
    rt.pointer_move(x, y - 400. - 2. * step);
    rt.frame(0.11);
    assert!(levels(&rt)[1] <= -48., "{:?}", levels(&rt));
    rt.pointer_up(x, y - 400. - 2. * step);
    rt.frame(0.016);
}

#[test]
fn a_reset_turns_a_loud_level_down_to_zero_and_is_off_below() {
    type Reset = fn(&mut Runtime<State>, &str, &str);
    let acts: [(&str, Reset); 5] = [
        ("click", |rt, reset, _| click(rt, reset)),
        ("Enter", |rt, reset, _| {
            focus(rt, reset);
            stroke(rt, Key::Enter);
        }),
        ("Space", |rt, reset, _| {
            focus(rt, reset);
            stroke(rt, Key::Text(" ".into()));
        }),
        ("double click", |rt, _, fader| {
            click(rt, fader);
            click(rt, fader);
        }),
        ("an assistive press", |rt, reset, _| {
            rt.accessibility_action(reset, Action::Click, None);
            rt.frame(0.016);
        }),
    ];
    let mut rt = driver("editor", 1280., 800.);
    for (reset, fader, at) in [("reset-in", "fader-in", 0), ("reset-out", "fader-out", 1)] {
        for (name, act) in &acts {
            for from in [6., 0., -24., -60.] {
                set_levels(&mut rt, from);
                act(&mut rt, reset, fader);
                let mut expected = [from, from];
                expected[at] = from.min(0.);
                assert_eq!(levels(&rt)[..2], expected, "{name} on {reset} from {from}");
            }
        }
        // It says what it does, and that it does nothing.
        for (from, off) in [(6., false), (0., true), (-24., true)] {
            set_levels(&mut rt, from);
            let tree = rt.accessibility_tree();
            let mut nodes = tree.nodes.iter();
            let (_, node) = nodes
                .find(|(_, node)| node.author_id() == Some(reset))
                .expect("a node");
            assert_eq!(node.is_disabled(), off, "{reset} at {from}");
            let label = get(&rt, reset).label.unwrap();
            assert_eq!(label.contains("Turn down to 0 dB"), !off, "{label}");
        }
    }
    // Nothing in the window promises a way up to 0 dB.
    set_levels(&mut rt, -24.);
    let tree = rt.accessibility_json().to_string();
    for promise in ["eturns to 0 dB", "eset to 0 dB", "Turn down to 0 dB"] {
        assert!(!tree.contains(promise), "{promise}");
    }
}

// ---- A message ----

/// What the sidebar's sections look like: which are open, and where they are.
fn sections(rt: &Runtime<State>) -> Vec<(String, Option<bool>, [f32; 4], [f32; 4])> {
    now(rt)
        .into_iter()
        .filter(|e| e.path.contains("sidebar-body"))
        .filter_map(|e| Some((e.key?, e.expanded, e.rect, e.visible)))
        .collect()
}

#[test]
fn a_message_never_opens_closes_or_resizes_a_section() {
    let long = "x".repeat(120);
    let mut rt = driver("editor", 800., 680.);
    let mut seen = 0;
    for (w, h) in [
        (533., 400.),
        (640., 480.),
        (800., 640.),
        (800., 680.),
        (814., 690.),
        (860., 560.),
        (1024., 676.),
        (1280., 695.),
        (1280., 768.),
        (1600., 900.),
    ] {
        resize(&mut rt, w, h);
        for faders in [None, Some(true), Some(false)] {
            for telemetry in [true, false] {
                change(&mut rt, |s| {
                    s.faders = faders;
                    s.telemetry = telemetry;
                    s.message.clear();
                });
                let before = sections(&rt);
                assert!(before.len() > 2);
                seen += before.iter().filter(|(key, ..)| key == "fader-out").count();
                for message in ["Saved.", long.as_str()] {
                    change(&mut rt, |s| s.message = message.into());
                    assert!(find(&rt, "notice").is_some());
                    let at = format!("{w}x{h} {faders:?} {telemetry} {}", message.len());
                    assert_eq!(sections(&rt), before, "{at}");
                    // What the view needs still fits below them.
                    let strip = get(&rt, "status-bar").rect[1];
                    for key in ["hide-side", "field-plugins", "scan", "blocked"] {
                        let e = get(&rt, key);
                        assert!(whole(&e), "{at}: {key} {:?} {:?}", e.rect, e.visible);
                        assert!(e.rect[1] + e.rect[3] <= strip, "{at}: {key}");
                    }
                }
            }
        }
    }
    assert!(seen >= 20, "only {seen} with faders");
}

#[test]
fn a_message_during_a_drag_leaves_the_fader_in_hand() {
    let long = "x".repeat(120);
    for message in ["Saved.", long.as_str()] {
        let mut rt = driver("editor", 800., 680.);
        assert_eq!(rt.state.faders, None, "open by default");
        let [x, y, w, h] = get(&rt, "fader-out").rect;
        let (x, y, step) = (x + w / 2., y + h * 0.3, (h - 10.) / 72.);
        rt.pointer_down(x, y);
        rt.pointer_move(x, y + 11. * step);
        rt.frame(0.016);
        assert_eq!(rt.state.session.output_gain, -11.);
        change(&mut rt, |s| s.message = message.into());
        assert_eq!(rt.state.session.output_gain, -11.);
        // The drag goes on.
        rt.pointer_move(x, y + 20. * step);
        rt.frame(0.016);
        assert_eq!(rt.state.session.output_gain, -20.);
        change(&mut rt, |s| s.message.clear());
        rt.pointer_up(x, y + 20. * step);
        rt.frame(0.016);
        assert_eq!(rt.state.session.output_gain, -20.);
    }
}

#[test]
fn a_drag_that_is_cut_short_never_turns_a_level_up() {
    type End = fn(&mut Runtime<State>);
    let ends: [(&str, End); 4] = [
        ("another window", |rt| rt.window_focus(false)),
        ("Escape", |rt| stroke(rt, Key::Escape)),
        ("the section closes", |rt| {
            change(rt, |s| {
                s.faders = Some(false);
                s.sidebar = false;
            })
        }),
        ("a dialog", |rt| change(rt, |s| s.open(Dialog::About))),
    ];
    for (name, end) in ends {
        for key in ["fader-out", "master-level"] {
            let mut rt = driver("editor", 1280., 768.);
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_move(x, y + 30.);
            rt.frame(0.016);
            let low = rt.state.session.output_gain;
            assert!(low <= -3., "{key}: {low}");
            end(&mut rt);
            rt.frame(0.016);
            let after = rt.state.session.output_gain;
            assert!(after <= low, "{name} on {key}: {low} to {after}");
            rt.pointer_move(x, y - 40.);
            rt.pointer_up(x, y - 40.);
            rt.frame(0.016);
            // At most the one move that was still on its way.
            let after = rt.state.session.output_gain;
            assert!(after <= low + RISE, "{name} on {key}: {low} to {after}");
        }
    }
}

// ---- Levels, dropouts and the overload reset ----

/// The states the sidebar can be in, over the scene with an effect.
const PANES: [(&str, fn(&mut State)); 5] = [
    ("sidebar", |_| {}),
    ("closed", |s| s.sidebar = false),
    ("collapsed", |s| s.faders = Some(false)),
    ("opened", |s| s.faders = Some(true)),
    ("full", |s| {
        s.faders = Some(true);
        s.telemetry = true;
    }),
];
const SIZES: [(f32, f32); 12] = [
    (533., 267.),
    (533., 400.),
    (640., 480.),
    (800., 600.),
    (860., 560.),
    (1024., 640.),
    (1280., 676.),
    (1280., 768.),
    (1319., 800.),
    (1320., 800.),
    (1600., 900.),
    (1920., 1080.),
];
/// Runs through both scenes, every state of the sidebar and every size.
fn everywhere(mut check: impl FnMut(&mut Runtime<State>, &str, f32)) {
    for scene in ["editor", "inspect"] {
        let mut rt = driver(scene, 1280., 768.);
        let first = (rt.state.faders, rt.state.telemetry, rt.state.sidebar);
        for (pane, set) in PANES {
            change(&mut rt, |s| {
                (s.faders, s.telemetry, s.sidebar) = first;
                set(s);
            });
            for (w, h) in SIZES {
                resize(&mut rt, w, h);
                check(&mut rt, &format!("{scene}, {pane}, {w}x{h}"), w);
            }
        }
    }
}
fn meters(rt: &Runtime<State>) -> Vec<String> {
    now(rt)
        .into_iter()
        .filter(|e| e.role == "meter" && whole(e))
        .filter_map(|e| e.key)
        .collect()
}

#[test]
fn the_levels_and_the_dropouts_are_always_in_sight_while_audio_runs() {
    let mut issues = vec![];
    everywhere(|rt, at, _| {
        for dropouts in [0, 3, 1500] {
            change(rt, |s| {
                s.levels.clear_dropouts();
                load(s, 0, 0);
                load(s, 0, dropouts);
            });
            let shown = meters(rt);
            for key in ["meter-in", "meter-out"] {
                let count = shown.iter().filter(|it| *it == key).count();
                if count != 1 {
                    issues.push(format!("{at}, {dropouts}: {count} of {key}"));
                }
            }
            let flags: Vec<_> = ["xruns", "telemetry-xruns"]
                .into_iter()
                .filter_map(|key| find(rt, key))
                .filter(whole)
                .collect();
            if flags.is_empty() != (dropouts == 0) {
                issues.push(format!("{at}, {dropouts}: {} xrun flags", flags.len()));
            }
            // Two controls never have the same name.
            if flags.len() == 2 && flags[0].label == flags[1].label {
                issues.push(format!("{at}: two are named {:?}", flags[0].label));
            }
        }
    });
    assert!(issues.is_empty(), "{}", issues.join("\n"));
}

#[test]
fn exactly_one_overload_reset_is_in_sight_in_every_state() {
    let mut issues = vec![];
    let mut seen = 0;
    everywhere(|rt, at, _| {
        // A message, or another side, changes nothing about where the reset is.
        for (message, input, output) in [("", 1.2, 1.2), ("Saved.", 1.2, 0.1), ("Saved.", 0.1, 1.2)]
        {
            change(rt, |s| {
                s.message = message.into();
                s.levels.clear_clipped();
                peaks(s, 0.1, 0.1);
                peaks(s, input, output);
            });
            seen += 1;
            let all = now(rt);
            let resets: Vec<_> = all
                .iter()
                .filter(|e| e.role == "button")
                .filter(|e| e.label.as_ref().is_some_and(|it| it.contains("clipped")))
                .collect();
            let names = |side: &str| {
                let has = |e: &&&ElementInfo| {
                    let name = e.label.as_deref().unwrap_or_default();
                    name.to_lowercase().contains(side)
                };
                resets.iter().filter(has).count()
            };
            let at = format!("{at}, {message:?}, {input}/{output}");
            let expected = |peak: f32| usize::from(peak >= 1.);
            if names("input") != expected(input) || names("output") != expected(output) {
                let names: Vec<_> = resets.iter().map(|e| e.label.clone()).collect();
                issues.push(format!("{at}: {names:?}"));
            }
            for e in &resets {
                if !whole(e) {
                    issues.push(format!("{at}: {:?} of {:?}", e.visible, e.rect));
                }
            }
            let mut keys: Vec<_> = all.iter().filter_map(|e| e.key.clone()).collect();
            keys.retain(|key| key.starts_with("meter-"));
            keys.sort();
            let count = keys.len();
            keys.dedup();
            if keys.len() != count {
                issues.push(format!("{at}: a key is there twice"));
            }
        }
        change(rt, |s| s.message.clear());
    });
    assert_eq!(seen, 2 * PANES.len() * SIZES.len() * 3);
    assert!(issues.is_empty(), "{}", issues.join("\n"));
}

#[test]
fn a_cleared_overload_leaves_no_focus_on_a_level() {
    for by_keys in [true, false] {
        for sidebar in [true, false] {
            let mut rt = driver("editor", 1280., 768.);
            change(&mut rt, |s| {
                s.sidebar = sidebar;
                s.session.output_gain = -24.;
                peaks(s, 0.2, 1.2);
            });
            if by_keys {
                focus(&mut rt, "meter-out");
                stroke(&mut rt, Key::Enter);
                // The strip itself does nothing, whatever is pressed next.
                let next = if sidebar { "toggle-faders" } else { REST };
                assert_eq!(focused(&rt).as_deref(), Some(next));
            } else {
                click(&mut rt, "meter-out");
            }
            assert!(!rt.state.levels.clipped(Direction::Output));
            for key in [Key::PageUp, Key::Up, Key::End] {
                stroke(&mut rt, key);
            }
            assert_eq!(rt.state.session.output_gain, -24., "{by_keys} {sidebar}");
        }
    }
}

// ---- Frames ----

/// How often the window draws in two seconds, as a host drives it: at every
/// wake it asked for, and whenever the engine reports.
fn frames(rt: &mut Runtime<State>, report: Option<f64>) -> usize {
    let (mut t, mut count, mut reports) = (0., 0, 0);
    loop {
        let wake = rt.next_wake().map(|wake| t + wake.as_secs_f64());
        let due = report.map(|each| each * f64::from(reports + 1));
        let next = match (wake, due) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => return count,
        };
        if next > 2. {
            return count;
        }
        if due.is_some_and(|due| next >= due - 1e-9) {
            reports += 1;
            rt.update(|s, _| load(s, 300 + reports as u64, 0));
        }
        rt.frame((next - t).max(0.));
        t = next;
        count += 1;
    }
}

#[test]
fn the_dashes_cost_no_frames_of_their_own() {
    // Fifteen reports a second, as from the engine.
    const REPORTS: f64 = 1. / 15.;
    let mut rt = driver("editor", 1280., 768.);
    settle(&mut rt);
    assert_eq!(frames(&mut rt, None), 25);
    settle(&mut rt);
    let with = frames(&mut rt, Some(REPORTS));
    assert!((29..=31).contains(&with), "{with}");
}

#[test]
fn the_dashes_go_by_the_clock_and_not_by_the_frames() {
    for step in [16, 40, 80] {
        let mut rt = driver("editor", 1280., 768.);
        rt.set_wall_time(START + Duration::from_secs(60));
        // The wake it asked for belongs to the time before.
        rt.update(|s, _| load(s, 300, 0));
        rt.frame(0.);
        for i in 1..=20 {
            rt.update(|s, _| load(s, 300 + i, 0));
            rt.frame(step as f64 / 1000.);
            let way = (i * step) as f32 / 600. * 10. % 10.;
            assert!(
                (MARCH.get() - way).abs() < 0.02,
                "{step}: {} {way}",
                MARCH.get()
            );
        }
    }
}

#[test]
fn nothing_draws_while_no_dash_can_move() {
    type Still = fn(&mut Runtime<State>);
    let still: [(&str, Still); 9] = [
        ("stopped", |rt| {
            change(rt, |s| {
                s.session.running = false;
                s.session.status = Status::Stopped;
            })
        }),
        ("a dialog", |rt| change(rt, |s| s.open(Dialog::About))),
        ("another window", |rt| rt.window_focus(false)),
        ("less motion", |rt| rt.set_system_reduced_motion(true)),
        ("every source muted", |rt| {
            change(rt, |s| {
                s.editor.graph.nodes.iter_mut().for_each(|n| n.muted = true);
                // It is heard until the engine has it.
                s.session.committed = Some(s.editor.graph.clone());
            })
        }),
        ("the only effect selected", |rt| {
            change(rt, |s| {
                let nodes = &s.editor.graph.nodes;
                let id = nodes.iter().find(|n| n.kind == Kind::Plugin);
                let id = id.unwrap().id.clone();
                s.select(&id, false);
            })
        }),
        ("no cables", |rt| {
            change(rt, |s| s.editor.graph.connections.clear())
        }),
        ("another patch loads", |rt| {
            change(rt, |s| s.session.replacing = true)
        }),
        ("the only cable selected", |rt| {
            change(rt, |s| {
                s.editor.graph.connections.truncate(1);
                let link = &s.editor.graph.connections[0];
                let (a, b) = (link.source.clone(), link.target.clone());
                s.select_wire(&a, &b);
            })
        }),
    ];
    for (name, set) in still {
        let mut rt = driver("editor", 1280., 768.);
        settle(&mut rt);
        assert!(rt.next_wake().is_some(), "the scene moves");
        set(&mut rt);
        settle(&mut rt);
        assert_eq!(frames(&mut rt, None), 0, "{name}");
        assert!(!rt.animating(), "{name}");
        assert_eq!(MARCH.get(), 0., "{name}");
    }
    // One source that is not muted, or one cable that is not selected, is enough.
    let mut rt = driver("editor", 1280., 768.);
    change(&mut rt, |s| {
        // The effect: what only a muted input feeds has nothing to send either.
        let mut nodes = s.editor.graph.nodes.iter_mut();
        nodes.find(|n| n.kind == Kind::Plugin).unwrap().muted = true;
        s.session.committed = Some(s.editor.graph.clone());
    });
    settle(&mut rt);
    let count = frames(&mut rt, None);
    assert!((24..=25).contains(&count), "{count}");
}

// ---- Small windows and names ----

/// The smallest windows with a large interface: their size and the scale.
const SCALED: [(f32, f32, f64); 6] = [
    (533., 400., 100.),
    (533., 400., 125.),
    (640., 480., 150.),
    (700., 480., 150.),
    (533., 400., 150.),
    (910., 512., 200.),
];
#[test]
fn the_way_out_of_a_large_interface_is_always_in_the_window() {
    for (w, h, scale) in SCALED {
        for scene in ["editor", "inspect"] {
            let mut rt = driver(scene, w, h);
            change(&mut rt, |s| s.settings.preferences.ui_scale = scale as _);
            let mut keys = vec!["run", "settings", "minimize", "maximize", "close"];
            if scene == "inspect" {
                keys.push("close-inspector");
            }
            for key in keys {
                let e = get(&rt, key);
                let [x, y, width, height] = e.rect;
                let at = format!("{key} in {scene} at {w}x{h}, {scale}%: {:?}", e.rect);
                assert!(whole(&e), "{at}, in sight {:?}", e.visible);
                assert!(x >= 0. && y >= 0. && x + width <= w + 0.1, "{at}");
                assert!(width >= 24. && height >= 24., "{at}");
            }
            // The panel still works.
            if scene == "inspect" {
                click(&mut rt, "close-inspector");
                assert!(!rt.state.inspector);
            }
        }
    }
}

#[test]
fn every_command_of_the_shell_is_named_by_the_word_it_shows() {
    let mut issues = vec![];
    let mut seen = std::collections::BTreeSet::new();
    let mut check = |rt: &Runtime<State>, at: &str| {
        let all = now(rt);
        let said = heard::heard(rt);
        let shell = |e: &&ElementInfo| {
            let parts = ["title-bar", "status-bar", "sidebar-", "notice", "commands"];
            e.focusable && parts.iter().any(|part| e.path.contains(part))
        };
        for e in all.iter().filter(shell) {
            // What Windows says, which is not always what `.label` was given.
            let own = said.iter().find(|h| Some(&h.key) == e.key.as_ref());
            let name = own.map(|h| h.name.to_lowercase()).unwrap_or_default();
            let inside = format!("{}/", e.path);
            for word in all
                .iter()
                .filter(|t| t.path.starts_with(&inside))
                .filter_map(|t| t.text.as_deref())
            {
                let Some(word) = word.strip_prefix("[ ").and_then(|w| w.strip_suffix(" ]")) else {
                    continue;
                };
                // A sign without a letter, like the dock's `[ + ]`, is no word to say.
                if !word.chars().any(char::is_alphabetic) {
                    continue;
                }
                seen.insert(word.to_owned());
                let bare = word.trim_start_matches("+ ").to_lowercase();
                if !name.contains(&bare) {
                    issues.push(format!("{at}: [ {word} ] is named {name:?}"));
                }
            }
        }
    };
    for (w, h) in [
        (360., 400.),
        (533., 400.),
        (853., 512.),
        (1280., 768.),
        (1920., 1080.),
    ] {
        let mut rt = driver("editor", w, h);
        change(&mut rt, |s| {
            s.insert_warnings = vec!["Insert is off".into()];
            s.toggle_update_checks();
            let release = crate::updates::fixture::release(crate::updates::fixture::SIGNATURE);
            s.updates.step = crate::updates::Step::Available(release);
        });
        for panel in [Panel::Library, Panel::Routing, Panel::Presets] {
            change(&mut rt, |s| s.panel(panel));
            check(&rt, &format!("{panel:?} at {w}"));
        }
        change(&mut rt, |s| s.files.scanning = true);
        change(&mut rt, |s| s.panel(Panel::Library));
        check(&rt, &format!("scanning at {w}"));
        for status in [
            Status::Stopped,
            Status::Applying,
            Status::Stopping,
            Status::Lost,
        ] {
            change(&mut rt, |s| {
                s.session.running = false;
                s.session.status = status;
            });
            check(&rt, &format!("{w}"));
        }
        change(&mut rt, |s| {
            s.session.status = Status::Stopped;
            s.settings.audio_device = None;
        });
        check(&rt, &format!("no device at {w}"));
    }
    assert!(issues.is_empty(), "{}", issues.join("\n"));
    for word in [
        "settings", "del", "scan", "to tray", "guide", "save", "stop",
    ] {
        assert!(seen.contains(word), "never saw {word}: {seen:?}");
    }
}

#[test]
fn f6_goes_to_the_view_and_not_to_the_sections_above_it() {
    let mut rt = driver("editor", 1280., 768.);
    focus(&mut rt, "save");
    let mut stops = vec![];
    for _ in 0..8 {
        stroke(&mut rt, Key::Function(6));
        stops.extend(focused(&rt));
    }
    assert!(stops.iter().any(|key| key == "hide-side"), "{stops:?}");
    assert!(
        !stops.iter().any(|key| key == "toggle-telemetry"),
        "{stops:?}"
    );
}

#[test]
fn the_keyboard_sees_the_names_of_the_rail_too() {
    let mut rt = driver("editor", 1280., 768.);
    for (key, name) in [("library", "plug-ins"), ("undo", "undo"), ("midi", "midi")] {
        focus(&mut rt, key);
        settle(&mut rt);
        let mut tips = heard::heard(&rt);
        tips.retain(|h| h.kind == "ToolTip");
        let tips: Vec<_> = tips.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(tips, [drawn(name)], "{key}");
        // The control has that name itself. It is not described by it as well.
        let control = heard::hear(&rt, key);
        assert!(
            control.name.eq_ignore_ascii_case(name),
            "{key}: {control:?}"
        );
        assert_eq!(control.description, "", "{key}");
    }
}

/// From linear light to sRGB, which is what is painted.
fn encoded(c: f32) -> f32 {
    if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1. / 2.4) - 0.055
    }
}
/// A tint on a surface. Rune blends the two in sRGB.
fn over(tint: Color, surface: Color) -> Color {
    let mix = |top: f32, below: f32| {
        let c = encoded(top) * tint.a + encoded(below) * (1. - tint.a);
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    Color {
        r: mix(tint.r, surface.r),
        g: mix(tint.g, surface.g),
        b: mix(tint.b, surface.b),
        a: 1.,
    }
}
/// A frame of this colour on or around a control, as it is painted.
fn ring(rt: &Runtime<State>, ink: Color, e: &ElementInfo) -> Option<[f32; 4]> {
    let ink = [ink.r, ink.g, ink.b].map(encoded);
    let end = |rect: [f32; 4], i: usize| rect[i] + rect[i + 2];
    let mut frames = rt.instances().iter().filter(|it| {
        (0..3).all(|i| (it.border[i] - ink[i]).abs() < 0.004)
            && it.params[0] >= 1.
            && (0..2).all(|i| {
                (it.rect[i] - e.rect[i]).abs() < 5. && (end(it.rect, i) - end(e.rect, i)).abs() < 5.
            })
    });
    frames.next().map(|it| it.rect)
}
/// What clips a control: everything around it that clips, and the window.
fn clip_of(all: &[ElementInfo], key: &str) -> [f32; 4] {
    let mut at = all.iter().position(|e| e.key.as_deref() == Some(key));
    let mut clip = [0., 0., 1280., 768.];
    while let Some(e) = at.and_then(|i| all[i].parent).map(|i| (i, &all[i])) {
        let (i, e) = e;
        if e.clips || e.scroll_axes != [false; 2] {
            clip[0] = f32::max(clip[0], e.rect[0]);
            clip[1] = f32::max(clip[1], e.rect[1]);
            clip[2] = f32::min(clip[2], e.rect[0] + e.rect[2]);
            clip[3] = f32::min(clip[3], e.rect[1] + e.rect[3]);
        }
        at = Some(i);
    }
    clip
}
#[test]
fn the_ring_of_every_control_of_the_shell_is_whole() {
    let (mut issues, mut seen) = (vec![], 0);
    for (strong, panel) in [
        (false, Panel::Library),
        (true, Panel::Library),
        (true, Panel::Routing),
        (false, Panel::Presets),
    ] {
        let mut rt = driver("editor", 1280., 768.);
        change(&mut rt, |s| {
            s.contrast = strong;
            s.panel(panel);
            s.files.presets = vec!["Broadcast".into(), "Podcast".into()];
            s.session.input_gain = 3.;
            load(s, 0, 3);
            peaks(s, 0.2, 1.2);
        });
        let ink = if strong { Color::WHITE } else { ORANGE };
        let parts = ["title-bar", "status-bar", "sidebar-", "commands"];
        let keys: Vec<_> = now(&rt)
            .into_iter()
            .filter(|e| e.focusable && !e.disabled)
            .filter(|e| parts.iter().any(|part| e.path.contains(part)))
            .filter(|e| !["routing-list", "field-plugins"].contains(&e.key.as_deref().unwrap()))
            .filter_map(|e| e.key)
            .collect();
        assert!(keys.len() > 20, "{keys:?}");
        for key in keys {
            rt.update(|s, tx| s.steady.tab_to(tx, key.as_str(), true));
            rt.frame(0.2);
            let all = rt.elements();
            let e = all.iter().find(|e| e.focused).expect("focus").clone();
            assert_eq!(e.key.as_ref(), Some(&key));
            if !whole(&e) {
                // A row that is scrolled out. Tab would bring it into view.
                continue;
            }
            seen += 1;
            let Some(rect) = ring(&rt, ink, &e) else {
                issues.push(format!("{strong} {key}: no ring"));
                continue;
            };
            let clip = clip_of(&all, &key);
            let cut = rect[0] < clip[0] - 0.6
                || rect[1] < clip[1] - 0.6
                || rect[0] + rect[2] > clip[2] + 0.6
                || rect[1] + rect[3] > clip[3] + 0.6;
            if cut {
                issues.push(format!("{strong} {key}: {rect:?} in {clip:?}"));
            }
        }
    }
    assert!(seen > 100, "only {seen} rings");
    assert!(issues.is_empty(), "{}", issues.join("\n"));
}

#[test]
fn a_control_without_brackets_has_a_frame_with_strong_borders() {
    let mut rt = driver("editor", 1280., 768.);
    change(&mut rt, |s| s.session.output_gain = 6.);
    let edge =
        |rt: &Runtime<State>, key: &str| get(rt, key).border_color.unwrap_or(Color::TRANSPARENT);
    assert_eq!(edge(&rt, "devices").a, 0.);
    assert_eq!(edge(&rt, "reset-out"), LINE);
    change(&mut rt, |s| s.contrast = true);
    assert_eq!(edge(&rt, "devices"), MUTED);
    assert_eq!(edge(&rt, "reset-out"), MUTED);
    // Under the pointer it has one anyway.
    change(&mut rt, |s| s.contrast = false);
    let (x, y) = rt.find("devices").unwrap();
    let e = get(&rt, "devices");
    assert!(ring(&rt, EDGE, &e).is_none());
    rt.pointer_move(x, y);
    settle(&mut rt);
    assert!(ring(&rt, EDGE, &e).is_some());
}

/// The relative luminance rule of WCAG, for opaque colours.
fn contrast(a: Color, b: Color) -> f32 {
    let light = |c: Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}
#[test]
fn edges_and_red_text_have_enough_contrast() {
    for surface in [BG, SURFACE, PANEL] {
        assert!(contrast(EDGE, surface) >= 3.);
    }
    for surface in [BG, SURFACE, PANEL, RAISED] {
        for ink in [INK, MUTED, DIM, DANGER, ORANGE] {
            assert!(contrast(ink, surface) >= 4.5);
        }
    }
    // The overload reset of the faders, which is on `BG`.
    assert!(contrast(DANGER, over(DANGER.alpha(0.16), BG)) >= 4.5);
    // Under the pointer and pressed too, as it is drawn.
    let mut rt = driver("editor", 1280., 768.);
    change(&mut rt, |s| s.panel(Panel::Presets));
    settle(&mut rt);
    for key in ["delete-current", "save", "run", "save-patch"] {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
        let read = |rt: &Runtime<State>| {
            let e = get(rt, key);
            let inside = format!("{}/", e.path);
            let all = now(rt);
            let word = all.iter().find(|t| t.path.starts_with(&inside)).unwrap();
            // The panels are the lightest surface that has one of these.
            (
                word.text_color.unwrap(),
                over(e.effective_fill.unwrap(), PANEL),
            )
        };
        rt.pointer_move(x, y);
        settle(&mut rt);
        let (ink, hover) = read(&rt);
        assert!(contrast(ink, hover) >= 4.5, "{key} under the pointer");
        rt.pointer_down(x, y);
        settle(&mut rt);
        let (ink, pressed) = read(&rt);
        assert_ne!(hover, pressed, "{key}");
        assert!(contrast(ink, pressed) >= 4.5, "{key} pressed");
        rt.pointer_up(900., 600.);
        rt.frame(0.016);
    }
}

/// Lowercase is only how a title, a state or a choice is drawn.
#[test]
fn lowercase_text_is_read_as_it_was_written() {
    fn all(_: &State, _: &mut Cx<State>) -> El {
        col()
            .child(plate("Signal Flow"))
            .child(flag("ASIO", INK))
            .child(flag("not loaded", INK))
            .child(chip("on", "MIDI Learn", true, |_| {}))
            .child(chip("off", "VST3 Only", false, |_| {}))
            .child(button("button", "Save As", |_| {}))
            .child(button("lowercase", "start audio", |_| {}))
    }
    let spec = AppSpec::new("PatchTray text tests", (400., 300.), State::default, all);
    let mut rt = App::new(spec)
        .on_key_capture(State::key_first)
        .headless_runtime((400., 300.), Env::new(true, 1.));
    rt.frame(0.);
    rt.frame(0.016);
    assert_eq!(
        heard::names(&rt),
        [
            "Signal Flow",
            "ASIO",
            "Not loaded",
            "MIDI Learn",
            "VST3 Only",
            "Save As",
            "Start audio",
        ]
    );
}
