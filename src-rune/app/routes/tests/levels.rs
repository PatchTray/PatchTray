//! A level rises by at most 3 dB in any 100 ms, whatever makes it rise, and goes
//! down at once. These walk every way by which a level gets to the engine, and
//! look at what it was told (`State::log_levels`).
use super::*;
use rune::{el, App, AppSpec, Cx, El, Env, Key, KeyEvent, Mods, Runtime};
use std::path::Path as File;

const RISE: f64 = 3.;
const SPAN: f64 = 0.1;

type Rig = Runtime<State>;

fn stage(s: &mut State, scene: &str) {
    let scenes = crate::scenes::SCENES.iter();
    let (_, fill) = scenes.clone().find(|(name, _)| *name == scene).unwrap();
    *s = State::default();
    fill(s);
    s.headphones.stand_in = true;
    (s.session.input_gain, s.session.output_gain) = (0., -24.);
    s.rises = Default::default();
    s.log_levels();
}
/// What Rune's host calls while nothing is drawn, for a timer that is due and
/// after something has changed (`Host::new_events_in_turn`, `Host::drain`).
type Wake = fn(&mut Rig) -> bool;
/// Never shown since it started, in the tray after it was shown, and minimized.
const UNSEEN: [(&str, bool, Wake); 3] = [
    ("never shown", false, Rig::hidden_wake),
    ("in the tray", true, Rig::hidden_wake),
    ("minimized", true, Rig::covered_wake),
];
thread_local! {
    /// How `play` and `act` go on. Without it they draw.
    static WAKE: std::cell::Cell<Option<Wake>> = const { std::cell::Cell::new(None) };
}
/// The application where nobody sees it.
fn unseen(shown: bool, wake: Wake) -> Rig {
    let mut rt = if shown {
        rig("monitoring", false)
    } else {
        start("monitoring", false)
    };
    if shown {
        rt.set_live_visible(false);
    }
    WAKE.set(Some(wake));
    play(&mut rt, 0.6);
    rt
}
fn rig(scene: &'static str, view: bool) -> Rig {
    WAKE.set(None);
    let mut rt = start(scene, view);
    rt.window_focus(true);
    play(&mut rt, 0.6);
    rt
}
/// The application without a window, with its own poll, and with its view if a
/// control is to be used.
fn start(scene: &'static str, view: bool) -> Rig {
    let size = (1280., 800.);
    let nothing: fn(&State, &mut Cx<State>) -> El = |_, _| el();
    let view = if view { ui::view } else { nothing };
    let spec = AppSpec {
        poll: Some(State::poll),
        on_key: Some(State::key_down),
        ..AppSpec::new("Levels", size, State::default, view)
    };
    let app = ui::menu::wire(App::new(spec)).init(move || {
        let mut s = State::default();
        stage(&mut s, scene);
        s
    });
    let mut rt = app.headless_runtime(size, Env::new(true, 1.));
    rt.set_wall_time(std::time::UNIX_EPOCH);
    rt
}
/// Time goes by, and nothing is drawn but what the application asks for.
fn play(rt: &mut Rig, seconds: f64) {
    if let Some(wake) = WAKE.get() {
        // Only a timer wakes it, and never within a frame of the last time.
        let end = rt.clock + seconds;
        while let Some(at) = rt.wake_deadline().map(|at| at.max(rt.clock + 1. / 60.)) {
            if at > end {
                break;
            }
            rt.clock = at;
            wake(rt);
        }
        rt.clock = end;
        return;
    }
    let mut left = seconds;
    while left > 1e-9 {
        let wake = rt.next_wake().map_or(left, |wake| wake.as_secs_f64());
        let step = wake.max(0.004).min(left);
        rt.frame(step);
        left -= step;
    }
}
/// Something happens, and is drawn with the next frame.
fn act(rt: &mut Rig, f: impl FnOnce(&mut State)) {
    rt.update(|s, _| f(s));
    turn(rt);
}
fn turn(rt: &mut Rig) {
    if let Some(wake) = WAKE.get() {
        wake(rt);
    } else {
        rt.frame(0.);
    }
}
fn masters(s: &State) -> (f64, f64) {
    (s.session.input_gain, s.session.output_gain)
}

/// The most that each level, and the two that the main sound goes through
/// together, rose by within `SPAN` while it could be heard.
fn steepest(told: &[(f64, [f64; 3], [bool; 3])]) -> [f64; 4] {
    let mut most = [0_f64; 4];
    let all = |levels: [f64; 3]| [levels[0], levels[1], levels[2], levels[0] + levels[1]];
    for (last, (time, high, _)) in told.iter().enumerate() {
        for which in 0..4 {
            let heard = |at: usize| told[at].2[if which == 3 { 0 } else { which }];
            // What it was told once held until it was told something else.
            let before = (0..last).rev().take_while(|at| {
                heard(*at) && (at + 1 == last || time - told[at + 1].0 < SPAN - 1e-6)
            });
            for at in before.filter(|_| heard(last)) {
                most[which] = most[which].max(all(*high)[which] - all(told[at].1)[which]);
            }
        }
    }
    most
}

/// Another route that was used before at these levels.
fn route(s: &mut State, id: &str, levels: (f64, f64)) -> AudioDeviceConfig {
    let mut there = s.session.device.clone().unwrap();
    there.output_endpoint_id = Some(id.into());
    there.last_layout_fingerprint = Some("layout".into());
    let (now, rises) = (masters(s), std::mem::take(&mut s.rises));
    (s.session.input_gain, s.session.output_gain) = levels;
    assert!(s.remember_route(&there));
    (s.session.input_gain, s.session.output_gain) = now;
    s.rises = rises;
    there
}
/// What `submit_as` does before the driver opens another device.
fn begin(s: &mut State, to: &AudioDeviceConfig) -> Option<(f64, f64)> {
    let after = s.prepare_switch(to).unwrap();
    s.session.pending = true;
    s.session.status = Status::Applying;
    after
}
/// What it does once that device plays.
fn arrive(s: &mut State, to: &AudioDeviceConfig, after: Option<(f64, f64)>, insert: bool) {
    s.session.pending = false;
    s.session.restore_level = None;
    s.session.running = true;
    s.session.status = Status::Live;
    if let Some(levels) = after {
        assert!(s.finish_switch(levels, insert));
    }
    s.remember_route(to);
    s.session.device = Some(to.clone());
    s.settings.audio_device = Some(to.clone());
}
/// What it does if the device did not open.
fn refuse(s: &mut State, plays_on: bool) {
    s.session.pending = false;
    s.session.running = plays_on;
    s.session.status = if plays_on {
        Status::Live
    } else {
        Status::Stopped
    };
    s.undo_start_gain();
}
fn report(s: &mut State, status: &str) {
    s.device_state(&json!({ "status": status }));
}
fn mute(s: &mut State) {
    s.set_headphone_level(0., true);
}

/// A way by which a level can change, and where the levels are in the end.
type Way = (&'static str, fn(&mut Rig), [f64; 3]);

/// All of them but the controls, which `every_control` finds by itself. Each one
/// starts at 0 dB in, -24 dB out and with a copy at -24 dB, and has four seconds
/// after it for what goes on by itself.
const WAYS: &[Way] = &[
    // A switch of the route.
    (
        "a switch to a louder route",
        |rt| {
            act(rt, |s| {
                let to = route(s, "loud", (6., -3.));
                let after = begin(s, &to);
                arrive(s, &to, after, false);
            });
        },
        [6., -3., -24.],
    ),
    (
        "a switch to a softer route",
        |rt| {
            act(rt, |s| {
                let to = route(s, "soft", (-20., -42.));
                let after = begin(s, &to);
                arrive(s, &to, after, false);
            });
        },
        [-20., -42., -24.],
    ),
    (
        "a switch that fails while the old route plays",
        |rt| {
            act(rt, |s| {
                let to = route(s, "soft", (-20., -42.));
                begin(s, &to);
                refuse(s, true);
            });
        },
        [0., -24., -24.],
    ),
    (
        "a switch that fails and ends the sound",
        |rt| {
            act(rt, |s| {
                let to = route(s, "soft", (-20., -42.));
                begin(s, &to);
                refuse(s, false);
            });
        },
        [0., -24., -24.],
    ),
    (
        "a switch in the middle of the climb after another",
        |rt| {
            act(rt, |s| {
                let to = route(s, "loud", (6., -3.));
                let after = begin(s, &to);
                arrive(s, &to, after, false);
            });
            play(rt, 0.45);
            act(rt, |s| {
                let to = route(s, "louder", (9., 0.));
                let after = begin(s, &to);
                arrive(s, &to, after, false);
            });
        },
        [9., 0., -24.],
    ),
    (
        "a failed switch in the middle of a climb",
        |rt| {
            act(rt, |s| {
                let to = route(s, "loud", (6., -3.));
                let after = begin(s, &to);
                arrive(s, &to, after, false);
            });
            play(rt, 0.45);
            act(rt, |s| {
                let to = route(s, "soft", (-20., -42.));
                begin(s, &to);
                refuse(s, true);
            });
        },
        [6., -3., -24.],
    ),
    (
        "turned down during a switch to a louder route",
        |rt| {
            act(rt, |s| {
                let to = route(s, "loud", (6., -3.));
                let after = begin(s, &to);
                s.gain(false, -10.);
                arrive(s, &to, after, false);
            });
        },
        [6., -34., -24.],
    ),
    (
        "turned down during a switch that fails",
        |rt| {
            act(rt, |s| {
                let to = route(s, "soft", (-20., -42.));
                begin(s, &to);
                s.gain(false, -5.);
                refuse(s, true);
            });
        },
        [0., -47., -24.],
    ),
    (
        "turned up during a switch",
        |rt| {
            act(rt, |s| {
                let to = route(s, "soft", (-20., -42.));
                let after = begin(s, &to);
                s.gain(false, 30.);
                s.gain(true, 30.);
                arrive(s, &to, after, false);
            });
        },
        [-20., -42., -24.],
    ),
    (
        "turned down in the middle of a climb",
        |rt| {
            act(rt, |s| {
                let to = route(s, "loud", (0., -3.));
                let after = begin(s, &to);
                arrive(s, &to, after, false);
            });
            play(rt, 0.45);
            act(rt, |s| s.gain(false, -60.));
        },
        [0., -60., -24.],
    ),
    // Starting and stopping.
    (
        "the first start of a route, low",
        |rt| {
            act(rt, |s| {
                (s.session.input_gain, s.session.output_gain) = (9., -3.);
                s.rises.told.clear();
                s.log_levels();
                s.session.restore_level = Some(s.levels_set());
                assert!(s.apply_levels(s.initial_levels()));
                refuse(s, true);
            });
        },
        [9., -3., -24.],
    ),
    (
        "audio stops in the middle of a switch",
        |rt| {
            act(rt, |s| {
                let to = route(s, "soft", (-20., -42.));
                begin(s, &to);
                s.session.status = Status::Stopping;
                report(s, "Stopped");
            });
        },
        [0., -24., -24.],
    ),
    (
        "audio stops in the middle of a climb and starts again",
        |rt| {
            act(rt, |s| {
                let to = route(s, "loud", (0., -3.));
                let after = begin(s, &to);
                arrive(s, &to, after, false);
            });
            play(rt, 0.25);
            act(rt, |s| report(s, "Stopped"));
            play(rt, 0.15);
            act(rt, |s| {
                s.session.status = Status::Live;
                s.session.running = true;
                s.log_levels();
            });
        },
        [0., -3., -24.],
    ),
    (
        "audio is stopped in the middle of a climb and starts again",
        |rt| {
            act(rt, |s| {
                let to = route(s, "loud", (0., -3.));
                let after = begin(s, &to);
                arrive(s, &to, after, false);
            });
            play(rt, 0.25);
            act(rt, |s| s.session.status = Status::Stopping);
            play(rt, 0.15);
            // `poll` hears this after it has looked at the levels, and asks for nothing.
            rt.update(|s, _| report(s, "Stopped"));
            play(rt, 0.15);
            act(rt, |s| {
                s.session.status = Status::Live;
                s.session.running = true;
                s.log_levels();
            });
        },
        [0., -3., -24.],
    ),
    (
        "the device goes away and comes back",
        |rt| {
            for status in ["Disconnected", "Running", "Error", "Running"] {
                act(rt, |s| report(s, status));
                play(rt, 0.05);
            }
        },
        [0., -24., -24.],
    ),
    (
        "the levels of the saved route are read again",
        |rt| {
            act(rt, |s| {
                let to = route(s, "loud", (0., -3.));
                s.settings.audio_device = Some(to);
                s.restore_gains();
            });
        },
        [0., -3., -24.],
    ),
    // The copy.
    (
        "mute and unmute",
        |rt| {
            act(rt, mute);
            play(rt, 1.);
            act(rt, mute);
        },
        [0., -24., -24.],
    ),
    (
        "the copy is turned up while it is muted",
        |rt| {
            act(rt, mute);
            for _ in 0..10 {
                act(rt, |s| s.set_headphone_level(2., false));
                play(rt, 0.2);
            }
            act(rt, mute);
        },
        [0., -24., -4.],
    ),
    (
        "the copy is turned down while it is muted",
        |rt| {
            act(rt, mute);
            act(rt, |s| s.set_headphone_level(-20., false));
            act(rt, mute);
        },
        [0., -24., -44.],
    ),
    (
        "the copy is muted and unmuted while it climbs",
        |rt| {
            act(rt, mute);
            act(rt, |s| s.set_headphone_level(20., false));
            for _ in 0..7 {
                act(rt, mute);
                play(rt, 0.13);
            }
        },
        [0., -24., -4.],
    ),
    (
        "the copy stops, set loud, and starts again",
        |rt| {
            act(rt, |s| {
                s.set_headphone_level(20., false);
                s.stop_headphones();
            });
            play(rt, 0.3);
            act(rt, |s| {
                s.headphones.report.status = headphones::Phase::Stopped;
                s.dialog = Dialog::None;
                s.start_headphones();
                assert!(s.headphones.active(), "{}", s.message);
                s.headphones.report.status = headphones::Phase::Running;
                s.log_levels();
            });
        },
        [0., -24., -24.],
    ),
    // What a person does to the patch is no way to a level at all.
    (
        "undo, redo, another patch and every command",
        |rt| {
            for command in crate::shortcuts::Command::all() {
                act(rt, |s| {
                    s.command(command);
                    s.dialog = Dialog::None;
                });
                play(rt, 0.02);
            }
            act(rt, |s| {
                let next = Graph::starter(2, 2);
                s.replace_with(
                    next,
                    Some("Next".into()),
                    super::super::unsaved::Edits::Discard,
                );
            });
        },
        [0., -24., -24.],
    ),
    // Whatever is added later comes through these.
    (
        "any amount at once",
        |rt| {
            act(rt, |s| {
                s.gain(true, 100.);
                s.gain(false, 100.);
                s.set_headphone_level(100., false);
            });
        },
        [12., 12., 0.],
    ),
    (
        "any amount, over and over",
        |rt| {
            for _ in 0..40 {
                act(rt, |s| {
                    s.gain(true, 100.);
                    s.gain(true, -1.);
                    s.apply_levels((12., 12.));
                    s.set_headphone_level(100., false);
                    s.set_headphone_level(-1., false);
                });
                play(rt, 0.011);
            }
            act(rt, |s| {
                s.apply_levels((3., 3.));
                s.set_headphone_level(100., false);
            });
        },
        [3., 3., 0.],
    ),
];

/// What goes up only by hand. The hand does one at a time, a test does not.
fn by_hand(name: &str) -> bool {
    name.starts_with("any amount")
}

#[test]
fn no_way_to_a_level_raises_it_faster_than_that() {
    walk_all(|| rig("monitoring", false));
}
/// Audio starts by itself, a device comes back and a switch fails while the window
/// is in the tray, or before it was ever shown. The levels get to where they are
/// set all the same, and no faster.
#[test]
fn every_way_ends_at_the_same_level_while_nobody_sees_the_window() {
    for (name, shown, wake) in UNSEEN {
        println!("{name}");
        walk_all(|| unseen(shown, wake));
    }
}
/// The rest of a climb does not come at once after the machine has slept, or
/// after a turn that came late: a pause is worth one step, however long it was.
#[test]
fn an_hour_in_the_middle_of_a_climb_is_worth_one_step() {
    const HOUR: f64 = 3600.;
    let seen = ("drawn", None);
    let unseen_ones = UNSEEN.map(|(name, shown, wake)| (name, Some((shown, wake))));
    for (name, how) in std::iter::once(seen).chain(unseen_ones) {
        let mut rt = match how {
            Some((shown, wake)) => unseen(shown, wake),
            None => rig("monitoring", false),
        };
        let sum = |s: &State| s.session.input_gain + s.session.output_gain;
        // The hour goes by while the driver opens the other device. What it
        // answers is heard before the clock is read.
        let to = route(&mut rt.state, "loud", (6., -3.));
        let after = begin(&mut rt.state, &to);
        turn(&mut rt);
        rt.clock += HOUR;
        let low = sum(&rt.state);
        act(&mut rt, |s| {
            arrive(s, &to, after, false);
            assert!(sum(s) <= low, "{name}: {low} to {}", sum(s));
            // A copy that was turned up in silence climbs, too.
            mute(s);
            s.set_headphone_level(20., false);
            mute(s);
        });
        for pause in ["before", "at the start of", "in the middle of"] {
            let (high, copy) = (sum(&rt.state), rt.state.headphones.gain);
            if pause != "before" {
                assert!(
                    high < 3. - RISE && copy < -4. - RISE,
                    "{name}: it is there already"
                );
                rt.clock += HOUR;
            }
            let told = rt.state.rises.told.len();
            // It may be asked more than once by the same clock.
            for _ in 0..3 {
                turn(&mut rt);
            }
            let rose = (sum(&rt.state) - high, rt.state.headphones.gain - copy);
            println!(
                "{name}, {pause} the climb: {rose:?}, {:?}",
                &rt.state.rises.told[told..]
            );
            if pause == "before" {
                // The turn of `act` has taken the first step.
                assert_eq!((rose, high), ((0., 0.), low + RISE), "{name}");
            } else {
                assert_eq!(rose, (RISE, RISE), "{name}, {pause} the climb");
            }
            play(&mut rt, 0.15);
        }
        // And it goes on from there as before.
        play(&mut rt, 3.);
        assert_eq!(
            (masters(&rt.state), rt.state.headphones.gain),
            ((6., -3.), -4.),
            "{name}"
        );
        let rises = steepest(&rt.state.rises.told);
        assert!(
            rises.iter().all(|rise| *rise <= RISE + 1e-6),
            "{name}: {rises:?}"
        );
    }
}
/// The clock of a window is real time, and it goes on while nothing is drawn.
#[test]
fn a_climb_that_nobody_sees_takes_as_long_as_it_has_to() {
    use std::time::{Duration, Instant};
    for (name, shown, wake) in UNSEEN {
        let mut rt = unseen(shown, wake);
        let start = Instant::now();
        // As `Host` sets it when the application starts.
        rt.wall_start = start.checked_sub(Duration::from_secs_f64(rt.clock));
        assert!(rt.wall_start.is_some());
        act(&mut rt, |s| {
            let to = route(s, "loud", (0., -15.));
            let after = begin(s, &to);
            arrive(s, &to, after, false);
        });
        while rt.state.session.output_gain < -15. {
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "{name}: {:?}",
                masters(&rt.state)
            );
            let at = rt.wake_deadline().expect("a timer for the next step");
            let wait = (at - rt.clock).max(1. / 60.);
            std::thread::sleep(Duration::from_secs_f64(wait));
            wake(&mut rt);
        }
        // Three steps, and each one but the first after 100 ms.
        let took = start.elapsed().as_secs_f64();
        println!("{name}: {took:.3} s");
        assert!(took >= 2. * SPAN - 1e-3, "{name}: {took}");
        assert!(steepest(&rt.state.rises.told)[1] <= RISE + 1e-6, "{name}");
    }
}
#[track_caller]
fn walk_all(rig: impl Fn() -> Rig) {
    let mut wrong = vec![];
    for (name, walk, end) in WAYS {
        let mut rt = rig();
        walk(&mut rt);
        play(&mut rt, 4.);
        let told = std::mem::take(&mut rt.state.rises.told);
        let [input, output, copy, both] = steepest(&told);
        let both = if by_hand(name) { 0. } else { both };
        if [input, output, copy, both]
            .iter()
            .any(|rise| *rise > RISE + 1e-6)
        {
            wrong.push(format!(
                "{name}: {input:.1} {output:.1} {copy:.1}, both {both:.1}"
            ));
        }
        let (i, o) = masters(&rt.state);
        let at = [i, o, rt.state.headphones.gain];
        if at != *end {
            wrong.push(format!("{name}: ends at {at:?}, not {end:?}"));
        }
        // It is known by now, and nothing goes on for ever.
        assert_eq!(rt.state.levels_set(), (i, o), "{name}");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The strip of an Insert that was never used here has its normal level already.
/// This is the one way that is not limited, and only once the switch is over.
#[test]
fn only_the_first_start_of_an_insert_goes_to_its_level_at_once() {
    let mut rt = rig("monitoring", false);
    act(&mut rt, |s| {
        let mut insert = s.session.device.clone().unwrap();
        insert.output_endpoint_id = Some("insert".into());
        assert!(!s.confirmed(&insert));
        let after = begin(s, &insert);
        assert_eq!((after, masters(s)), (Some((0., 0.)), (0., -24.)));
        // Not if somebody has turned it down meanwhile.
        s.gain(true, -6.);
        arrive(s, &insert, after, true);
        assert_eq!(masters(s), (-6., 0.));
    });
}

/// Every control that shows or changes a level, found in the window itself: no
/// list has to be kept, and one that is added later is walked, too.
#[test]
fn no_control_that_the_window_has_raises_a_level_faster_than_that() {
    let mut walked = vec![];
    // The first of them has everything but the copy.
    for scene in ["inspect", "monitoring"] {
        let mut rt = rig(scene, true);
        let level = |e: &rune::ElementInfo| {
            let name = e.accessible_name.clone().unwrap_or_default().to_lowercase();
            let about = ["gain", "extra output", "fader", "master"];
            e.focusable && !e.exiting && about.iter().any(|word| name.contains(word))
        };
        let keys: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(level)
            .filter_map(|e| e.key)
            .collect();
        println!("{scene}: {keys:?}");
        for key in keys {
            act(&mut rt, |s| stage(s, scene));
            rt.frame(0.6);
            for round in 0..6 {
                let Some((x, y)) = rt.find(&key) else { break };
                rt.pointer_down(x, y);
                if round % 2 == 0 {
                    rt.pointer_move(x, y - 150.);
                    rt.pointer_up(x, y - 150.);
                } else {
                    rt.pointer_up(x, y);
                    rt.update(|s, tx| s.steady.tab_to(tx, &key, true));
                    for press in [Key::PageUp, Key::Up, Key::Enter] {
                        rt.key(KeyEvent {
                            key: press,
                            mods: Mods::default(),
                        });
                    }
                }
                rt.frame(0.019);
            }
            let rises = steepest(&rt.state.rises.told);
            assert!(
                rises[..3].iter().all(|rise| *rise <= RISE + 1e-6),
                "{scene} {key}: {rises:?}"
            );
            if rises.iter().any(|rise| *rise > 0.) {
                walked.push(key);
            }
        }
    }
    for key in [
        "fader-in",
        "fader-out",
        "master-level",
        "volume-up",
        "gain-value",
        "gain-up",
        "phones-level",
        "phones-up",
    ] {
        assert!(
            walked.iter().any(|k| k == key),
            "{key} raised nothing: {walked:?}"
        );
    }
}

/// The lowest of these is a level that somebody asked for because it was too loud.
#[test]
fn every_level_goes_down_at_once_whatever_the_audio_is_busy_with() {
    let states: [(&str, fn(&mut State)); 7] = [
        ("live", |_| {}),
        ("applying", |s| {
            let to = route(s, "soft", (-3., -30.));
            begin(s, &to);
        }),
        ("climbing", |s| {
            let to = route(s, "loud", (6., 0.));
            let after = begin(s, &to);
            arrive(s, &to, after, false);
        }),
        ("starting low", |s| {
            s.session.restore_level = Some((0., -3.));
            s.session.pending = true;
        }),
        ("stopping", |s| {
            s.session.running = false;
            s.session.status = Status::Stopping;
        }),
        ("lost", |s| report(s, "Disconnected")),
        ("stopped", |s| {
            s.session.running = false;
            s.session.status = Status::Stopped;
        }),
    ];
    for (name, busy) in states {
        let mut rt = rig("monitoring", false);
        act(&mut rt, |s| {
            busy(s);
            let (i, o) = masters(s);
            s.gain(true, -10.);
            s.gain(false, -7.);
            assert_eq!(masters(s), (i - 10., o - 7.), "{name}");
            s.gain(true, -60.);
            s.gain(false, -60.);
            assert_eq!(masters(s), (-60., -60.), "{name}");
            if s.headphones.running() {
                s.set_headphone_level(-60., false);
                assert_eq!(s.headphones.gain, -60., "{name}");
            }
        });
        // Nothing turns it up again by itself.
        play(&mut rt, 2.);
        assert_eq!(masters(&rt.state), (-60., -60.), "{name}, later");
    }
}

/// The parts that the limit is in, and the places that go around them. Whatever
/// else sets a level has to be added here, and to the ways above.
#[test]
fn nothing_else_sends_a_level_to_the_engine() {
    let source = File::new(env!("CARGO_MANIFEST_DIR")).join("src-rune");
    let mut found = std::collections::BTreeMap::new();
    let mut folders = vec![source.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path
                .strip_prefix(&source)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            // The probe of the window has no engine, nor have the scenes.
            let mut other = ["tests", "window_probe.rs", "scenes"].iter();
            if other.any(|part| name.contains(part)) || !name.ends_with(".rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap().replace('\r', "");
            let mut parts = text.split("#[cfg(test)]\nmod ");
            let mut code = parts.next().unwrap().to_owned();
            // A module of tests in the file itself ends with a brace of its own.
            for part in parts {
                let own = part.lines().next().unwrap().ends_with('{');
                let rest = if own {
                    part.split_once("\n}\n").map_or("", |(_, rest)| rest)
                } else {
                    part
                };
                code.push_str(rest);
            }
            for word in [
                "::set_gain(",
                "::SET_GAIN",
                "::SET_HEADPHONE_MONITOR,\n            payload",
                ".input_gain = ",
                ".output_gain = ",
                ".headphones.gain = ",
                ".set_levels(",
                ".send_headphones(",
            ] {
                let times = code.matches(word).count();
                if times > 0 {
                    found.insert(
                        (word.lines().next().unwrap().to_owned(), name.clone()),
                        times,
                    );
                }
            }
        }
    }
    let found: Vec<_> = found
        .iter()
        .map(|((word, file), n)| format!("{word} {file} {n}"))
        .collect();
    let known = [
        // Down for a switch, up in silence, and the first start of an Insert.
        ".input_gain =  app/audio.rs 1",
        ".output_gain =  app/audio.rs 1",
        // Start, stop, a change that `Rises` lets through, and a timeout.
        ".send_headphones( app/headphones.rs 4",
        ".set_levels( app/routes.rs 3",
        "::SET_HEADPHONE_MONITOR, app/headphones.rs 1",
        "::set_gain( app/audio.rs 1",
    ];
    assert_eq!(found, known);
}
