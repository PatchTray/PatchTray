use super::*;
use crate::{levels::Direction, library::Plugin, plugin_probe::PluginQuarantineRecord};
use rune::{App, AppSpec, ElementInfo, Env, Key, KeyEvent, Mods, Runtime};

/// The panel's two widths, and the bodies of the smallest window at 150% and at
/// 125%, of a 400 point window, of 600 points at 150%, and of taller ones on
/// both sides of where the faders appear.
const SIZES: [(f32, f32); 8] = [
    (236., 191.),
    (236., 244.),
    (236., 297.),
    (236., 324.),
    (236., 524.),
    (284., 574.),
    (284., 692.),
    (284., 900.),
];

/// The window for a panel of this size, with the rail and the tab's outer half.
fn around(w: f32, h: f32) -> (f32, f32) {
    (RAIL + w + TAB / 2., h)
}
/// The rail and the panel alone, in a window that is as large as they are.
fn stage(s: &State, cx: &mut Cx<State>) -> El {
    cx.press_on_return();
    cx.tab_into_view();
    let (w, h) = cx.window_size();
    let mut both = row().child(rail(s, 1280., h));
    if s.sidebar {
        both = both.child(panel(s, w - RAIL - TAB / 2., h));
    }
    both
}
fn driver(scene: impl Fn(&mut State) + 'static, w: f32, h: f32) -> Runtime<State> {
    let size = around(w, h);
    let app = App::new(AppSpec {
        // The levels go by the clock of the app. Nothing else of what the app does
        // between two frames is part of the panel.
        poll: Some(|s: &mut State, time, tx| {
            s.time = time;
            crate::ui::follow_levels(s, tx)
        }),
        ..AppSpec::new("PatchTray sidebar tests", size, State::default, stage)
    })
    .init(move || {
        let mut s = State::default();
        scene(&mut s);
        s
    });
    let mut rt = app
        .on_key_capture(State::key_first)
        .headless_runtime(size, Env::new(true, 1.));
    rt.frame(0.);
    rt.frame(0.016);
    rt
}
fn live(s: &mut State) {
    s.ready = true;
    s.session.status = Status::Live;
    s.session.running = true;
    s.session.rate = 48_000;
    s.session.buffer = 256;
    s.session.latency = Some(14.7);
    s.session.plugin_latency = 48;
    load(s, 0.047, 0);
    peaks(s, 0.25, 0.15);
}
fn load(s: &mut State, cpu: f64, dropouts: u64) {
    s.levels.ingest(3, &format!(r#"{{"cpu_load":{cpu},"peak_load":0.11,"headroom_us":1200,"xrun_count":{dropouts},"device_xrun_count":-1,"dsp_xrun_count":{dropouts},"callback_count":200,"xrun":false}}"#));
}
fn peaks(s: &mut State, input: f32, output: f32) {
    let channel = |at: u32, peak: f32| {
        let clipped = peak >= 1.;
        format!(r#"{{"channel":{at},"peak":{peak},"rms":0.1,"clipped":{clipped}}}"#)
    };
    s.levels.ingest(
        18,
        &format!(
            r#"{{"generation":1,"inputs":[{}],"outputs":[{},{}]}}"#,
            channel(0, input),
            channel(0, output),
            channel(1, 0.1),
        ),
    );
}
/// Everything that asks for room at once.
fn crowded(s: &mut State) {
    live(s);
    load(s, 0.987, 1234);
    peaks(s, 1.2, 1.1);
    s.session.input_gain = 6.;
    s.session.output_gain = -22.5;
    s.telemetry = true;
    s.faders = Some(true);
    s.files.presets = ["Broadcast", "Sunday service, two vocals and a guitar"]
        .map(String::from)
        .into();
    s.files.current = Some("Broadcast".into());
    s.files.plugins = (0..40)
        .map(|i| Plugin {
            name: format!("Linear phase equalizer {i}"),
            path: format!("C:/Fx/{i}.vst3"),
            vendor: Some("Studio".into()),
        })
        .collect();
    s.files.selected_plugin = Some("C:/Fx/0.vst3".into());
    s.files.quarantine = vec![PluginQuarantineRecord {
        path: "C:/Fx/1.vst3".into(),
        fingerprint: String::new(),
        probe_status: "crashed".into(),
        stage: "load".into(),
        reason: "It closed while loading.".into(),
        updated_at_ms: 0,
        manual: false,
    }];
}

fn find(rt: &Runtime<State>, key: &str) -> Option<ElementInfo> {
    let mut all = rt.elements().into_iter().filter(|e| !e.exiting);
    all.find(|e| e.key.as_deref() == Some(key))
}
#[track_caller]
fn get(rt: &Runtime<State>, key: &str) -> ElementInfo {
    find(rt, key).unwrap_or_else(|| panic!("no {key}"))
}
fn shows(rt: &Runtime<State>, text: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref() == Some(text))
}
/// What assistive technology reads as the value of a control.
fn spoken(rt: &Runtime<State>, key: &str) -> String {
    let tree = rt.accessibility_tree();
    let mut nodes = tree.nodes.iter();
    let node = nodes.find(|(_, node)| node.author_id() == Some(key));
    let value = node.and_then(|(_, node)| node.value());
    value.unwrap_or_default().to_owned()
}
fn change(rt: &mut Runtime<State>, f: impl FnOnce(&mut State)) {
    rt.update(|s, tx| s.comes(tx, f));
    rt.frame(0.016);
    rt.frame(0.016);
}
fn click(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.016);
}
/// Past every transition, and past the time that makes two clicks a pair.
fn settle(rt: &mut Runtime<State>) {
    for _ in 0..8 {
        rt.frame(0.1);
    }
}
fn stroke(rt: &mut Runtime<State>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    rt.frame(0.016);
}
fn focus(rt: &mut Runtime<State>, key: &str) {
    rt.update(|s, tx| s.steady.tab_to(tx, key, true));
    rt.frame(0.016);
    assert_eq!(focused(rt).as_deref(), Some(key));
}
fn focused(rt: &Runtime<State>) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| e.focused)
        .and_then(|e| e.key)
}
fn gains(rt: &Runtime<State>) -> (f64, f64) {
    (rt.state.session.input_gain, rt.state.session.output_gain)
}

#[test]
fn the_faders_are_sliders_for_the_keyboard() {
    for (key, input) in [("fader-in", true), ("fader-out", false)] {
        let mut rt = driver(live, 284., 692.);
        let gain = |rt: &Runtime<State>| {
            let (own, other) = if input {
                gains(rt)
            } else {
                let (i, o) = gains(rt);
                (o, i)
            };
            assert_eq!(other, 0., "{key} moved the other side");
            own
        };
        let slider = get(&rt, key);
        assert_eq!(slider.role, "slider");
        // The status strip has "Master output gain" at the same time.
        let name = slider.label.expect("a name");
        assert!(!name.contains("gain") && name.contains("fader"), "{name}");

        focus(&mut rt, key);
        for (press, value) in [
            (Key::Up, 1.),
            (Key::Right, 2.),
            (Key::Down, 1.),
            (Key::Left, 0.),
            (Key::PageUp, 3.),
            (Key::PageDown, 0.),
            (Key::Home, -60.),
            (Key::Down, -60.),
            (Key::Up, -59.),
        ] {
            stroke(&mut rt, press.clone());
            assert_eq!(gain(&rt), value, "{key} after {press:?}");
            assert_eq!(spoken(&rt, key), format!("{value:+.1} dB"));
        }
        for _ in 0..30 {
            stroke(&mut rt, Key::PageUp);
            // A level rises by 3 dB in a tenth of a second at most.
            rt.frame(0.1);
        }
        assert_eq!(gain(&rt), 12.);
        assert!(shows(&rt, "+12.0 db"));
        assert_eq!(focused(&rt).as_deref(), Some(key));

        let reset = if input { "reset-in" } else { "reset-out" };
        focus(&mut rt, reset);
        stroke(&mut rt, Key::Enter);
        assert_eq!(gain(&rt), 0.);
        // The fader is not what has focus, so this is said.
        let said = rt.state.announcements.last().map(|(text, _)| text.as_str());
        assert!(
            said.is_some_and(|text| text.ends_with("0.0 dB")),
            "{said:?}"
        );
        // There is nothing left to reset, and focus stays all the same.
        assert_eq!(focused(&rt).as_deref(), Some(reset));
        assert!(!get(&rt, reset).label.unwrap().contains("Turn down"));
    }
}

#[test]
fn a_fader_follows_the_pointer_and_never_jumps() {
    let mut rt = driver(live, 284., 692.);
    let [x, y, w, h] = get(&rt, "fader-out").rect;
    // One decibel is this far on the track.
    let step = (h - 10.) / 72.;
    let x = x + w / 2.;

    // A press far from the thumb, at the loud end, is not a request.
    rt.pointer_down(x, y + 2.);
    rt.frame(0.016);
    rt.pointer_up(x, y + 2.);
    rt.frame(0.016);
    assert_eq!(gains(&rt), (0., 0.));
    settle(&mut rt);

    // The pointer goes this many decibels down or up, one after the other, as a
    // hand does.
    let glide = |rt: &mut Runtime<State>, start: i32, end: i32| {
        let mut at = start;
        while at != end {
            at += (end - at).signum();
            rt.pointer_move(x, y + h * 0.5 + at as f32 * step);
            // Slow enough for the level to keep up: 3 dB in a tenth of a second.
            rt.frame(0.034);
        }
    };
    let from = y + h * 0.5;
    rt.pointer_down(x, from);
    glide(&mut rt, 0, 20);
    assert_eq!(gains(&rt), (0., -20.));
    glide(&mut rt, 20, -6);
    assert_eq!(gains(&rt), (0., 6.));
    glide(&mut rt, -6, -40);
    assert_eq!(gains(&rt), (0., 12.));
    glide(&mut rt, -40, -6);
    rt.pointer_up(x, from - 6. * step);
    rt.frame(0.016);
    assert_eq!(gains(&rt), (0., 6.));
    settle(&mut rt);

    // Down goes all the way at once. Up, a jerk only gets so far.
    rt.pointer_down(x, from);
    rt.pointer_move(x, from + 30. * step);
    rt.frame(0.016);
    assert_eq!(gains(&rt), (0., -24.));
    rt.pointer_move(x, from - 400.);
    rt.frame(0.016);
    assert_eq!(gains(&rt), (0., -21.));
    // Still there, or a little to the side: no further.
    rt.pointer_move(x + 2., from - 400.);
    rt.frame(0.016);
    assert_eq!(gains(&rt), (0., -21.));
    // On the way back down it does not rise either, though it is behind.
    rt.pointer_move(x, from - 6. * step);
    rt.frame(0.016);
    assert_eq!(gains(&rt), (0., -21.));
    // Escape would put it back to +6. That is louder, so it stays.
    stroke(&mut rt, Key::Escape);
    rt.pointer_up(x, from);
    rt.frame(0.016);
    assert_eq!(gains(&rt), (0., -21.));
    settle(&mut rt);
    // Where it was before is lower: Escape puts it back.
    rt.pointer_down(x, from);
    glide(&mut rt, 0, -5);
    assert_eq!(gains(&rt), (0., -16.));
    stroke(&mut rt, Key::Escape);
    rt.pointer_up(x, from);
    rt.frame(0.016);
    assert_eq!(gains(&rt), (0., -21.));
    settle(&mut rt);

    change(&mut rt, |s| s.session.output_gain = 6.);
    click(&mut rt, "fader-out");
    assert_eq!(gains(&rt), (0., 6.));
    click(&mut rt, "fader-out");
    assert_eq!(gains(&rt), (0., 0.));

    change(&mut rt, |s| s.gain(true, -9.));
    assert!(shows(&rt, "-9.0 db"));
    click(&mut rt, "reset-in");
    assert_eq!(gains(&rt), (-9., 0.));
    change(&mut rt, |s| s.session.input_gain = 3.);
    click(&mut rt, "reset-in");
    assert_eq!(gains(&rt), (0., 0.));
    assert!(!shows(&rt, "-0.0 db"));
}

#[test]
fn the_clip_lights_are_meters_until_a_side_clips() {
    let mut rt = driver(live, 284., 692.);
    for (key, name, value) in [
        ("meter-in", "Input peak", "-12.0 dB"),
        ("meter-out", "Output peak", "-16.5 dB"),
    ] {
        let meter = get(&rt, key);
        assert_eq!((meter.role, meter.focusable), ("meter", false));
        assert_eq!(meter.label.as_deref(), Some(name));
        assert_eq!(spoken(&rt, key), value);
    }
    assert!(!shows(&rt, "clip"));

    change(&mut rt, |s| peaks(s, 0.25, 1.2));
    assert_eq!(get(&rt, "meter-in").role, "meter");
    for by_keys in [true, false] {
        // It holds once the level is back down, and says so in a word.
        change(&mut rt, |s| {
            peaks(s, 1.1, 1.2);
            peaks(s, 0.25, 0.1);
        });
        for (key, name) in [
            ("meter-in", "Input clipped. Clear overload indicators"),
            ("meter-out", "Output clipped. Clear overload indicators"),
        ] {
            let reset = get(&rt, key);
            assert_eq!((reset.role, reset.focusable), ("button", true));
            assert_eq!(reset.label.as_deref(), Some(name));
            assert!(reset.rect[2] >= 24. && reset.rect[3] >= 24.);
        }
        assert!(shows(&rt, "clip"));
        if by_keys {
            focus(&mut rt, "meter-out");
            stroke(&mut rt, Key::Enter);
        } else {
            click(&mut rt, "meter-out");
        }
        rt.frame(0.016);
        for side in [Direction::Input, Direction::Output] {
            assert!(!rt.state.levels.clipped(side));
        }
        assert_eq!(get(&rt, "meter-out").role, "meter");
        // The button is gone. Focus goes to its section, not to a fader, which
        // Page Up would turn up.
        if by_keys {
            assert_eq!(focused(&rt).as_deref(), Some("toggle-faders"));
        }
        let before = gains(&rt);
        for key in [Key::PageUp, Key::Up, Key::Right] {
            stroke(&mut rt, key);
        }
        assert_eq!(gains(&rt), before, "{by_keys}");
    }

    change(&mut rt, |s| s.session.running = false);
    assert_eq!(spoken(&rt, "meter-in"), "No signal");
}

#[test]
fn the_sections_open_and_close_and_a_choice_wins_over_the_height() {
    let mut rt = driver(live, 284., 692.);
    let open = |rt: &Runtime<State>, key: &str| get(rt, key).expanded;
    assert_eq!(open(&rt, "toggle-telemetry"), Some(false));
    assert_eq!(open(&rt, "toggle-faders"), Some(true));
    assert!(shows(&rt, "4.7%") && shows(&rt, "[ live ]"));
    assert!(find(&rt, "dsp-load").is_none());

    focus(&mut rt, "toggle-telemetry");
    stroke(&mut rt, Key::Enter);
    assert_eq!(open(&rt, "toggle-telemetry"), Some(true));
    assert_eq!(focused(&rt).as_deref(), Some("toggle-telemetry"));
    assert_eq!(get(&rt, "dsp-load").role, "meter");
    assert_eq!(spoken(&rt, "dsp-load"), "4.7%, peak 11.0%");
    // The device's delay and one millisecond of plug-ins. This device cannot
    // report dropouts, which is not the same as none.
    for text in ["1.2 ms", "15.7 ms", "11.0%", "0/—"] {
        assert!(shows(&rt, text), "no {text}");
    }
    change(&mut rt, |s| load(s, 0.2, 3));
    assert!(shows(&rt, "3/—") && shows(&rt, "[ 3 xruns ]"));
    // Nothing is made up while there is no audio.
    change(&mut rt, |s| s.session.running = false);
    assert_eq!(spoken(&rt, "dsp-load"), "No measurement");
    assert!(!shows(&rt, "15.7 ms") && !shows(&rt, "[ 3 xruns ]"));

    focus(&mut rt, "toggle-faders");
    stroke(&mut rt, Key::Enter);
    assert_eq!(rt.state.faders, Some(false));
    assert_eq!(open(&rt, "toggle-faders"), Some(false));
    assert!(find(&rt, "fader-in").is_none() && find(&rt, "meter-in").is_none());
    assert_eq!(focused(&rt).as_deref(), Some("toggle-faders"));

    let mut s = State::default();
    for (h, shown) in [(297., false), (574., false), (692., true), (900., true)] {
        s.faders = None;
        assert_eq!(levels_shown(&s, h), shown, "{h}");
        for choice in [true, false] {
            s.faders = Some(choice);
            // In a very low window they open, but are not in sight.
            assert_eq!(levels_shown(&s, h), choice && h > 500., "{h}");
            let rt = driver(move |s| s.faders = Some(choice), 284., h);
            assert_eq!(find(&rt, "fader-in").is_some(), choice, "{h}");
        }
        let rt = driver(|_| {}, 284., h);
        assert_eq!(find(&rt, "fader-in").is_some(), shown, "{h}");
    }
}

#[test]
fn the_telemetry_head_reads_its_state_and_counts_dropouts_until_told() {
    let name = |rt: &Runtime<State>| get(rt, "toggle-telemetry").label.unwrap();
    let about = |rt: &Runtime<State>| {
        let tree = rt.accessibility_tree();
        let mut nodes = tree.nodes.iter();
        let node = nodes.find(|(_, node)| node.author_id() == Some("toggle-telemetry"));
        let text = node.and_then(|(_, node)| node.description());
        text.unwrap_or_default().to_owned()
    };
    for (w, by_keys) in [(284., true), (284., false), (236., true), (236., false)] {
        let mut rt = driver(live, w, 692.);
        // As the head reads it, and the strip.
        let state = "live";
        assert_eq!(name(&rt), format!("Telemetry, {state}"));
        assert_eq!(about(&rt), "Engine load 5%");
        assert!(find(&rt, "telemetry-xruns").is_none());
        // The load alone does not change the name.
        change(&mut rt, |s| load(s, 0.31, 0));
        assert_eq!(name(&rt), format!("Telemetry, {state}"));
        assert_eq!(about(&rt), "Engine load 31%");

        for (count, text) in [(1, "1 xrun"), (7, "7 xruns"), (4321, "999+ xruns")] {
            change(&mut rt, |s| load(s, 0.05, count));
            assert_eq!(name(&rt), format!("Telemetry, {text}"));
            assert!(shows(&rt, &format!("[ {text} ]")));
        }
        let flag = get(&rt, "telemetry-xruns");
        assert_eq!((flag.role, flag.focusable), ("button", true));
        assert_eq!(flag.label.as_deref(), Some("999+ xruns. Clear the count"));
        assert!(flag.rect[2] >= 24. && flag.rect[3] >= 24.);
        assert_eq!(crate::ui::heard::audit(&rt).len(), 0);
        if by_keys {
            focus(&mut rt, "telemetry-xruns");
            stroke(&mut rt, Key::Enter);
            assert_eq!(focused(&rt).as_deref(), Some("toggle-telemetry"));
        } else {
            click(&mut rt, "telemetry-xruns");
        }
        rt.frame(0.016);
        assert!(!rt.state.telemetry, "the flag opened the section");
        assert_eq!(name(&rt), format!("Telemetry, {state}"));
        assert!(find(&rt, "telemetry-xruns").is_none());
        // The same total again is nothing new, and one more is.
        change(&mut rt, |s| load(s, 0.06, 4321));
        assert_eq!(name(&rt), format!("Telemetry, {state}"));
        change(&mut rt, |s| load(s, 0.06, 4322));
        assert_eq!(name(&rt), "Telemetry, 1 xrun");
        // The engine starts over with a device.
        change(&mut rt, |s| load(s, 0.06, 2));
        assert_eq!(name(&rt), "Telemetry, 2 xruns");
        // The rest of the head opens the section, also beside the flag.
        let [_, y, _, h] = get(&rt, "toggle-telemetry").rect;
        rt.pointer_down(RAIL + w - 14., y + h / 2.);
        rt.pointer_up(RAIL + w - 14., y + h / 2.);
        rt.frame(0.016);
        assert!(rt.state.telemetry);
        change(&mut rt, |s| {
            s.session.running = false;
            s.session.status = Status::Stopped;
        });
        assert_eq!(name(&rt), "Telemetry, stopped");
        assert!(shows(&rt, "[ stopped ]"));
    }
}

#[test]
fn a_heading_is_read_as_it_was_written_and_only_once() {
    let mut rt = driver(live, 284., 692.);
    // A second name for what the control beside it is would be read twice.
    let titled = |rt: &Runtime<State>| {
        let all = crate::ui::heard::heard(rt).into_iter();
        let mut all = all.filter(|h| h.level.is_some()).map(|h| h.name);
        all.any(|name| name == "VST3 plug-ins")
    };
    assert!(!titled(&rt));
    assert_eq!(
        get(&rt, "toggle-library").label.as_deref(),
        Some("VST3 plug-ins")
    );
    change(&mut rt, |s| s.panel(Panel::Routing));
    let mut headings = crate::ui::heard::heard(&rt);
    headings.retain(|h| h.level.is_some());
    let headings: Vec<_> = headings.into_iter().map(|h| h.name).collect();
    // The heads of the sections are controls, which have the name already.
    for title in ["Routing", "Cables"] {
        assert!(headings.contains(&title.to_owned()), "{headings:?}");
    }
    let own = |text: &str| headings.iter().any(|it| it.eq_ignore_ascii_case(text));
    assert!(!own("telemetry") && !own("master i/o"), "{headings:?}");
}

#[test]
fn a_message_does_not_move_what_is_under_the_pointer() {
    // The default window and the smallest one.
    for (h, faders) in [(692., true), (484., false), (484., true)] {
        let mut rt = driver(
            move |s| {
                live(s);
                s.faders = Some(faders);
                s.panel = Panel::Routing;
            },
            284.,
            h,
        );
        let keys = ["toggle-faders", "hide-side", "route-0"];
        let place = |rt: &Runtime<State>| {
            keys.map(|key| {
                let e = get(rt, key);
                assert_eq!(e.visible, e.rect, "{key} at {h}");
                e.rect
            })
        };
        let before = place(&rt);
        let fader = find(&rt, "fader-out").map(|e| e.rect);
        assert_eq!(fader.is_some(), faders);
        // It takes nothing from the height of the panel: see `ui::tests::side`.
        change(&mut rt, |s| s.message = "Saved.".into());
        rt.frame(0.016);
        rt.frame(0.016);
        assert_eq!(place(&rt), before, "{h}");
        assert_eq!(find(&rt, "fader-out").map(|e| e.rect), fader, "{h}");
    }
}

#[test]
fn the_default_window_leaves_a_useful_list_below_the_faders() {
    let rt = driver(
        |s| {
            crowded(s);
            s.telemetry = false;
            s.faders = None;
            s.files.selected_plugin = None;
        },
        284.,
        692.,
    );
    for key in ["toggle-telemetry", "toggle-faders", "fader-in", "reset-out"] {
        let e = get(&rt, key);
        assert_eq!(e.visible, e.rect, "{key}");
    }
    let whole = |i: usize| {
        let row = get(&rt, &format!("plugin-{i}"));
        (row.visible[3] - row.rect[3]).abs() < 0.6
    };
    assert!((0..6).all(whole));
}

#[test]
fn the_rail_holds_every_view_at_every_height() {
    const KEYS: [&str; 6] = ["library", "routing", "presets", "midi", "undo", "redo"];
    for h in [180., 258., 297., 324., 420., 692., 1300.] {
        for sidebar in [true, false] {
            let rt = driver(move |s| s.sidebar = sidebar, 284., h);
            let mut below = 0.;
            for key in KEYS {
                let button = get(&rt, key);
                let [x, y, w, height] = button.rect;
                assert!(w >= 24. && height >= 24., "{key} at {h}: {w} by {height}");
                assert!(y >= below && y + height <= h, "{key} at {h}: {y}");
                assert!((x + w / 2. - RAIL / 2.).abs() < 0.6, "{key} at {h}: {x}");
                assert!(button.label.is_some() && button.help.is_some(), "{key}");
                below = y + height;
            }
        }
    }

    let mut rt = driver(|_| {}, 284., 692.);
    let lit = |rt: &Runtime<State>, key: &str| get(rt, key).fill == ORANGE;
    let click = |rt: &mut Runtime<State>, key: &str| {
        click(rt, key);
        settle(rt);
    };
    assert!(lit(&rt, "library") && !lit(&rt, "routing"));
    click(&mut rt, "routing");
    assert!(lit(&rt, "routing") && !lit(&rt, "library"));
    assert!(find(&rt, "routing-list").is_some());
    click(&mut rt, "routing");
    assert!(!rt.state.sidebar && !lit(&rt, "routing"));
}

/// Checks one view in every state and at every size.
fn named_and_apart(view: Panel) {
    type Scene = fn(&mut State);
    let scenes: [(&str, Scene); 5] = [
        ("stopped", |s| s.ready = true),
        ("live", live),
        ("crowded", crowded),
        ("filtered", |s| {
            crowded(s);
            s.telemetry = false;
            s.files.filter = TextEdit::new("equal");
        }),
        ("connecting", |s| {
            crowded(s);
            let from = s.editor.graph.nodes[0].id.clone();
            s.editor.patching = Some(from);
        }),
    ];
    let mut issues = vec![];
    for (name, scene) in scenes {
        let mut rt = driver(
            move |s| {
                scene(s);
                s.panel = view;
            },
            284.,
            692.,
        );
        for (w, h) in SIZES {
            rt.set_viewport(around(w, h), 1.);
            rt.frame(0.016);
            rt.frame(0.016);
            let at = format!("{name} {view:?} {w}x{h}");
            let audit = crate::ui::heard::audit(&rt);
            issues.extend(audit.iter().map(|issue| format!("{at}: {issue:?}")));
            // What is inside the MIDI view is checked where it is written.
            let all: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|e| !e.exiting && !e.path.contains("midi-panel"))
                .collect();
            let controls: Vec<_> = all
                .iter()
                .filter(|e| e.focusable && e.key.as_deref() != Some("routing-list"))
                .collect();
            for e in &controls {
                let [x, _, width, height] = e.rect;
                if width < 23.9 || height < 23.9 {
                    issues.push(format!("{at}: {:?} is {width} by {height}", e.key));
                }
                let tab = e.key.as_deref() == Some("hide-side");
                let end = w + RAIL + if tab { TAB / 2. } else { 0. };
                if x < -0.1 || x + width > end + 0.1 {
                    issues.push(format!("{at}: {:?} is not in the panel", e.key));
                }
            }
            for (i, a) in controls.iter().enumerate() {
                for b in &controls[i + 1..] {
                    let across = (a.rect[0] + a.rect[2]).min(b.rect[0] + b.rect[2])
                        - a.rect[0].max(b.rect[0]);
                    let down = (a.visible[1] + a.visible[3]).min(b.visible[1] + b.visible[3])
                        - a.visible[1].max(b.visible[1]);
                    if across > 0.6 && down > 0.6 {
                        issues.push(format!("{at}: {:?} covers {:?}", a.key, b.key));
                    }
                }
            }
            for e in all.iter().filter(|e| e.text.is_some() && !e.wrap) {
                let [x, _, width, _] = e.rect;
                if !e.truncate && x + width > w + RAIL + 0.1 {
                    issues.push(format!("{at}: {:?} runs out of the panel", e.text));
                }
            }
        }
    }
    assert!(issues.is_empty(), "{}", issues.join("\n"));
}
#[test]
fn the_library_is_named_and_nothing_overlaps() {
    named_and_apart(Panel::Library);
}
#[test]
fn routing_is_named_and_nothing_overlaps() {
    named_and_apart(Panel::Routing);
}
#[test]
fn presets_are_named_and_nothing_overlaps() {
    named_and_apart(Panel::Presets);
}
#[test]
fn the_midi_view_is_named_and_nothing_overlaps() {
    named_and_apart(Panel::Midi);
}

/// The control with focus is in sight, all of it.
fn focus_in_sight(rt: &mut Runtime<State>) -> Option<String> {
    settle(rt);
    let e = rt.elements().into_iter().find(|e| e.focused)?;
    let hidden = (e.rect[3] - e.visible[3]).abs();
    assert!(hidden < 1., "{:?}: {:?} of {:?}", e.key, e.visible, e.rect);
    e.key
}
/// Goes through a panel that is too low for what it holds, both ways round.
fn walk(view: Panel, expected: &[&str]) {
    let mut rt = driver(
        move |s| {
            crowded(s);
            s.panel = view;
        },
        236.,
        297.,
    );
    let mut seen = vec![];
    for _ in 0..30 {
        stroke(&mut rt, Key::Tab);
        let key = focus_in_sight(&mut rt);
        if key.as_deref() == Some("plugin-0") {
            for _ in 0..4 {
                stroke(&mut rt, Key::Down);
                focus_in_sight(&mut rt);
            }
        }
        seen.extend(key);
    }
    for key in expected {
        assert!(seen.iter().any(|k| k == key), "no {key} in {seen:?}");
    }
    for _ in 0..12 {
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(0.016);
        focus_in_sight(&mut rt);
    }
}
const SECTIONS: [&str; 5] = [
    "toggle-telemetry",
    "telemetry-xruns",
    "toggle-faders",
    "fader-out",
    "reset-out",
];
#[test]
fn the_keyboard_shows_every_control_of_a_low_library() {
    let own = ["hide-side", "field-plugins", "plugin-0", "next-fx", "scan"];
    walk(Panel::Library, &[&SECTIONS[..], &own[..]].concat());
}
#[test]
fn the_keyboard_shows_every_control_of_a_low_routing_view() {
    walk(Panel::Routing, &["hide-side", "route-0", "add-midi"]);
}
#[test]
fn the_keyboard_shows_every_control_of_the_low_midi_view() {
    walk(Panel::Midi, &["midi-learn"]);
}

#[test]
fn the_levels_never_ask_for_another_frame() {
    let mut rt = driver(crowded, 284., 692.);
    for _ in 0..90 {
        rt.frame(0.016);
    }
    assert!(!rt.animating() && rt.next_wake().is_none());
}

// ---- The heads ----

const DASHES: &str = "————";
fn listed(s: &mut State, count: usize) {
    s.files.scan_id += 1;
    s.files.plugins = (0..count)
        .map(|i| Plugin {
            name: format!("Effect {i}"),
            path: format!("C:/Fx/{i}.vst3"),
            vendor: Some("Studio".into()),
        })
        .collect();
}
/// Where the dashes are of which some can be seen. None of them is cut, and the
/// words of the heads are whole beside them.
#[track_caller]
fn dashed(rt: &Runtime<State>, case: &str) -> Vec<f32> {
    let all = rt.elements();
    let mut seen = vec![];
    for e in all.iter().filter(|e| e.text.as_deref() == Some(DASHES)) {
        let ([x, y, w, _], [vx, _, vw, vh]) = (e.rect, e.visible);
        if vw < 0.1 || vh < 0.1 {
            continue;
        }
        assert!((w - 4. * COLUMN).abs() < 0.6, "{case}: {w}");
        assert!(
            (x - vx).abs() < 0.1 && (w - vw).abs() < 0.1,
            "{case}: {vw} of {w}"
        );
        seen.push(y);
    }
    for key in ["telemetry-head", "toggle-faders", "library-head"] {
        let Some(head) = find(rt, key) else { continue };
        let inside = format!("{}/", head.path);
        let words = all.iter().filter(|e| e.path.starts_with(&inside));
        let words = words.filter(|e| e.text.as_deref().is_some_and(|t| t != DASHES));
        let mut words: Vec<_> = words.collect();
        words.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
        for e in &words {
            let whole = (e.rect[2] - e.visible[2]).abs() < 0.1 && !e.text_cut;
            assert!(whole, "{case}: {:?} is cut", e.text);
        }
        for pair in words.windows(2) {
            let end = pair[0].rect[0] + pair[0].rect[2];
            assert!(end <= pair[1].rect[0] + 0.1, "{case}: {:?}", pair[1].text);
        }
    }
    seen
}

/// Part of a dash says nothing, and it changed with every state and count.
#[test]
fn the_dashes_of_a_head_are_whole_or_not_there() {
    fn stopping(s: &mut State) {
        live(s);
        s.session.status = Status::Stopping;
    }
    let states: [(&str, fn(&mut State)); 9] = [
        ("stopped", |_| {}),
        ("live", live),
        ("busy", |s| {
            live(s);
            load(s, 0.999, 0);
        }),
        ("one dropout", |s| {
            live(s);
            load(s, 0.12, 1);
        }),
        ("dropouts", |s| {
            live(s);
            load(s, 0.12, 4321);
        }),
        ("starting", |s| {
            live(s);
            s.session.status = Status::Applying;
        }),
        ("not stopped", stopping),
        ("lost", |s| s.session.status = Status::Lost),
        ("scanning", |s| s.files.scanning = true),
    ];
    // The two widths that the panel has.
    for w in [236., 284.] {
        let mut rt = driver(|_| {}, w, 692.);
        for (name, state) in states {
            for (i, count) in [0, 1, 10, 100, 1000].into_iter().enumerate() {
                change(&mut rt, |s| {
                    *s = State::default();
                    state(s);
                    listed(s, count);
                    s.telemetry = i % 2 == 1;
                });
                dashed(&rt, &format!("{w}: {name}, {count}"));
            }
        }
        for view in [Panel::Routing, Panel::Presets, Panel::Midi] {
            for count in [0, 9, 1000] {
                change(&mut rt, |s| {
                    *s = State::default();
                    s.panel(view);
                    s.files.presets = (0..count).map(|i| format!("Patch {i}")).collect();
                });
                dashed(&rt, &format!("{w}: {view:?}, {count}"));
            }
        }
    }
    // In the default window all three heads have them, whether audio runs or not,
    // and whatever the load is.
    let mut rt = driver(|_| {}, 284., 692.);
    for (name, state) in &states[..3] {
        for count in [1, 10, 99] {
            change(&mut rt, |s| {
                *s = State::default();
                state(s);
                listed(s, count);
            });
            let case = format!("{name}, {count}");
            assert_eq!(dashed(&rt, &case).len(), 3, "{case}");
        }
    }
}

#[test]
fn a_scan_counts_in_the_head_as_in_the_text() {
    let mut rt = driver(
        |s| {
            s.files.scanning = true;
            s.files.found = 37;
        },
        284.,
        692.,
    );
    let count = |rt: &Runtime<State>| {
        let head = format!("{}/", get(rt, "library-head").path);
        let mut all = rt.elements().into_iter();
        let count = all.find(|e| e.path.starts_with(&head) && e.role == "status");
        count
            .and_then(|e| Some((e.text?, e.label?)))
            .expect("a count")
    };
    assert_eq!(count(&rt), ("37".into(), "37 plug-ins".into()));
    assert!(shows(&rt, "37 plugins found so far."));
    change(&mut rt, |s| s.files.found = 1);
    assert!(shows(&rt, "1 plugin found so far."));
    change(&mut rt, |s| {
        s.files.scanning = false;
        s.ready = true;
        listed(s, 1);
    });
    assert_eq!(count(&rt), ("1".into(), "1 plug-in".into()));
}

/// Without its end, `blocked` in a row reads like the command that blocks a plug-in.
#[test]
fn a_blocked_plug_in_says_so_however_long_its_name_is() {
    let names = [
        "Gate",
        "Compressor",
        "Compressor 2",
        "Linear phase equalizer with a long name",
    ];
    for w in [236., 284.] {
        let mut rt = driver(crowded, w, 692.);
        for name in names {
            change(&mut rt, |s| s.files.plugins[1].name = name.into());
            let row = get(&rt, "plugin-1");
            let inside = format!("{}/", row.path);
            let mut all = rt
                .elements()
                .into_iter()
                .filter(|e| e.path.starts_with(&inside));
            let said = all.find(|e| e.text.as_deref().is_some_and(|t| t.ends_with(" · blocked")));
            let said = said.unwrap_or_else(|| panic!("{w}, {name}: it does not say so"));
            let text = said.text.unwrap();
            let needs = columns(&text) as f32 * COLUMN;
            assert!(
                said.visible[2] >= needs - 0.5,
                "{w}: {text} has {} of {needs}",
                said.visible[2]
            );
            let sign = all
                .find(|e| e.text.as_deref() == Some("[ ! ]"))
                .expect("the sign");
            let end = said.rect[0] + said.rect[2];
            assert!(
                end <= sign.rect[0] + 0.1,
                "{w}: {text} ends at {end}, {:?}",
                sign.rect
            );
            // Assistive technology hears all of the name.
            assert_eq!(
                row.accessible_name,
                Some(format!("Review blocked plug-in {name}, blocked"))
            );
        }
    }
}

#[test]
fn the_head_of_the_routing_counts_cards() {
    let mut rt = driver(|s| s.panel(Panel::Routing), 284., 692.);
    let cards = rt.state.editor.graph.nodes.len();
    let names: Vec<_> = rt.elements().into_iter().filter_map(|e| e.label).collect();
    assert!(names.contains(&format!("{cards} cards")), "{names:?}");
    change(&mut rt, |s| s.editor.graph.nodes.truncate(1));
    let names: Vec<_> = rt.elements().into_iter().filter_map(|e| e.label).collect();
    assert!(names.contains(&"1 card".into()), "{names:?}");
}

// ---- The cards of the levels ----

#[test]
fn a_gain_is_in_the_middle_of_its_card() {
    for (w, h) in [(236., 692.), (284., 692.), (284., 900.)] {
        let mut rt = driver(live, w, h);
        let place = |rt: &Runtime<State>| {
            let inside = format!("{}/", get(rt, "reset-out").path);
            let mut all = rt.elements().into_iter();
            all.find(|e| e.path.starts_with(&inside) && e.text.is_some())
                .expect("a gain")
        };
        let [x, _, card, _] = get(&rt, "master-out").rect;
        let middle = place(&rt);
        assert_eq!(middle.text.as_deref(), Some("0.0 db"));
        let [at, _, wide, _] = middle.rect;
        // The box has the width of the figures, so they are in its middle too.
        assert!((wide - 6. * COLUMN).abs() < 0.6, "{w}: {wide}");
        assert!(
            (at + wide / 2. - x - card / 2.).abs() < 1.,
            "{w}: {at} + {wide}"
        );
        // A longer one grows to the left, and stays in the card.
        change(&mut rt, |s| s.session.output_gain = -12.);
        let long = place(&rt);
        let end = long.rect[0] + long.rect[2];
        assert!((end - at - wide).abs() < 0.6, "{w}: {end}");
        assert!(
            long.rect[0] > x + 4. && long.rect == long.visible,
            "{w}: {long:?}"
        );
    }
}

#[test]
fn a_high_window_gives_the_levels_air() {
    for (h, above, inside) in [(692., 0., 7.), (774., 8., 12.), (900., 8., 12.)] {
        let rt = driver(live, 284., h);
        let head = get(&rt, "toggle-faders").rect;
        let card = get(&rt, "master-in").rect;
        assert!(
            card[1] - head[1] - head[3] >= above,
            "{h}: {card:?} under {head:?}"
        );
        let name = format!("{}/", get(&rt, "master-in").path);
        let all = rt
            .elements()
            .into_iter()
            .filter(|e| e.path.starts_with(&name));
        let left = all.map(|e| e.rect[0]).fold(f32::MAX, f32::min);
        assert!(left - card[0] >= inside, "{h}: {left} in {card:?}");
        let level = get(&rt, "reset-in").rect;
        let under = card[1] + card[3] - level[1] - level[3];
        assert!(under >= inside - 0.1, "{h}: {under}");
        // The list below keeps its room, and what is said of the levels holds.
        assert!(levels_shown(&rt.state, h), "{h}");
        assert!(get(&rt, "fader-in").visible[3] >= 88., "{h}");
    }
}

/// Sentences have the line height of the design, 19 at 13 points.
#[test]
fn the_sentences_of_the_sidebar_have_their_line_height() {
    let mut rt = driver(|s| s.ready = false, 284., 900.);
    let check = |rt: &Runtime<State>, words: &str| -> usize {
        let mut all = rt.elements().into_iter();
        let all = all.find(|e| e.text.as_deref().is_some_and(|t| t.starts_with(words)));
        let e = all.unwrap_or_else(|| panic!("no {words}"));
        let lines = e.rect[3] / 19.;
        assert!((lines - lines.round()).abs() < 0.03, "{words} {lines}");
        lines.round() as usize
    };
    assert_eq!(check(&rt, "0 plugins found so far."), 1);
    change(&mut rt, |s| s.panel(Panel::Midi));
    assert_eq!(check(&rt, "No MIDI devices found."), 1);
    // More than one line shows the space between two of them.
    change(&mut rt, |s| {
        // As the engine reports it.
        let limit = r#"{"error_code":"BIND_LIMIT_REACHED","bindings":[]}"#;
        assert!(s.midi.monitor.event(25, limit, std::time::Instant::now()));
    });
    assert!(check(&rt, "The limit of") > 1);
}

/// A line that reports a state, names an empty list or asks something stays. One that
/// only explains what could be done is not in the four panels.
#[test]
fn no_panel_explains_what_could_be_done() {
    let texts = |rt: &Runtime<State>| -> Vec<String> {
        let all = rt.elements().into_iter();
        let inside = all.filter(|e| e.path.contains("sidebar-"));
        inside.filter_map(|e| e.text).collect()
    };
    let mut rt = driver(|s| s.ready = true, 284., 900.);
    for (panel, said) in [
        (Panel::Library, &[][..]),
        (Panel::Presets, &[]),
        (Panel::Routing, &[]),
        (Panel::Midi, &["No MIDI devices found."]),
    ] {
        change(&mut rt, |s| s.panel(panel));
        let mut all = texts(&rt);
        all.retain(|text| text.ends_with('.') || text.contains(". "));
        assert_eq!(all, said, "{panel:?}");
    }
}

/// What a sentence said before is there on demand: the tooltip of the control that it was
/// about, which a screen reader reads as well.
#[test]
fn what_a_sentence_said_is_a_tooltip_of_its_control() {
    let told = |rt: &Runtime<State>, key: &str| {
        let help = get(rt, key).help.unwrap_or_default();
        let heard = crate::ui::heard::hear(rt, key).description;
        // The tooltip has our way to write a plug-in.
        assert_eq!(help, heard.replace("lug-in", "lugin"), "{key}");
        help
    };
    for (w, h) in SIZES {
        let mut rt = driver(
            |s| {
                s.ready = true;
                s.files.plugins = vec![crate::library::voice::fixture()];
            },
            w,
            h,
        );
        change(&mut rt, |s| s.panel(Panel::Library));
        let row = get(&rt, "plugin-0");
        assert!(row
            .help
            .is_some_and(|help| help.ends_with(crate::library::voice::purpose())));
        let heard = crate::ui::heard::hear(&rt, "plugin-0");
        assert_eq!(heard.name, "Insert PatchTray Voice, included · voice tools");
        assert_eq!(heard.description, crate::library::voice::purpose());
        change(&mut rt, |s| s.panel(Panel::Presets));
        assert_eq!(
            told(&rt, "save-patch"),
            "A preset keeps the cables, plugin settings and MIDI controls together."
        );
        change(&mut rt, |s| s.panel(Panel::Midi));
        assert!(told(&rt, "midi-learn").starts_with("Move a knob or press a button"));
    }
    // Whoever has a preset knows, and another effect only has its name.
    let mut rt = driver(
        |s| {
            s.ready = true;
            s.files.presets = vec!["Broadcast".into()];
            s.files.plugins = vec![Plugin {
                name: "Gain".into(),
                path: "C:/Fx/Gain.vst3".into(),
                vendor: None,
            }];
        },
        284.,
        900.,
    );
    change(&mut rt, |s| s.panel(Panel::Library));
    assert_eq!(get(&rt, "plugin-0").help, None);
    change(&mut rt, |s| s.panel(Panel::Presets));
    assert_eq!(get(&rt, "save-patch").help, None);
}
