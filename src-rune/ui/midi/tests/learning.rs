//! The bar at the foot of the window: what it holds, what it keeps from being
//! pressed, what it leaves in sight, and where it leads back to.
use super::*;

const BAR: &str = "learn-bar";
const ACCEPT: &str = "midi-accept";
/// The strip at the foot of the window, with its line.
const FOOT: f32 = 31.;

/// What an engine makes of a learn that was started. These tests have none, so
/// it has failed by then.
fn engine_starts(rt: &mut Runtime<State>) {
    change(rt, |s| {
        assert_eq!(s.midi.learn.phase(), Phase::Failed);
        let started = s.midi.learn.retry();
        assert!(matches!(started, Some(mapping::Command::Start { .. })));
        // It numbers its sessions, and passes over what is about an earlier one.
        let heard = (1..99).any(|token| {
            let message = json!({ "token": token, "state": "capturing_source" });
            let reaction = s.midi.learn.event(26, &message.to_string());
            !matches!(reaction, mapping::Reaction::Ignored)
        });
        assert!(heard);
    });
    assert_eq!(rt.state.midi.learn.phase(), Phase::Listening);
    assert!(rt.state.learning());
}

/// The names of a studio, which do not fit on one line.
fn wordy(s: &mut State) {
    long_names(s);
    engine_listens(s);
}

/// The steps of the bar, also with long names.
fn steps() -> Vec<(&'static str, Scene)> {
    let mut steps: Vec<_> = LEARNING.map(|name| (name, state(name))).into();
    steps.push(("listening, wordy", wordy));
    steps.push(("found, wordy", |s| {
        wordy(s);
        turn(s, 33);
    }));
    steps.push(("replacing, wordy", |s| {
        wordy(s);
        turn(s, 21);
        s.accept_learned();
        assert!(s.midi.confirm.is_some());
    }));
    // Something else fails meanwhile.
    steps.push(("found, message", |s| {
        found(s);
        s.fail("The preset could not be saved. The disk is full.");
    }));
    steps
}

/// The plug-in in the inspector, which lists its controls while there is sound.
fn inspected(s: &mut State) {
    let node = s.pages.node.clone();
    s.editor.select(&node, false);
    (s.inspector, s.sidebar) = (true, false);
    s.session.running = true;
}

fn window(rt: &Runtime<State>) -> (f32, f32) {
    rt.state.editor.room.get().window
}

fn in_bar(e: &ElementInfo) -> bool {
    !e.exiting && e.path.contains(BAR)
}

// ---- What it holds ----

/// All of it, or a way to scroll to the rest, with its answers always in sight.
fn holds(rt: &mut Runtime<State>, at: &str) {
    for _ in 0..3 {
        rt.frame(0.016);
    }
    let (w, h) = window(rt);
    let bar = find(rt, BAR);
    assert!(whole(&bar), "{at}: {:?} of {:?}", bar.visible, bar.rect);
    let [x, y, across, down] = bar.rect;
    assert!(x >= 15.9 && x + across <= w - 15.9, "{at}: {:?}", bar.rect);
    assert!((x - (w - x - across)).abs() < 1., "{at}: not in the middle");
    assert!(y + down <= h - FOOT, "{at}: over the strip, {:?}", bar.rect);
    // Something of the patch stays in sight, or the bar is as low as it can be.
    assert!(y >= 95. || down <= 97., "{at}: {:?}", bar.rect);
    // The old one had at least that.
    assert!(across >= (w - 32.1).min(608.), "{at}: {across} wide");

    let all = rt.elements();
    let mut answers = 0;
    for e in all.iter().filter(|e| in_bar(e) && e.focusable) {
        let what = e.key.as_deref().unwrap_or_default();
        assert!(whole(e), "{at}: {what}, {:?} of {:?}", e.visible, e.rect);
        answers += usize::from(what != "learn-text");
    }
    let expected = match (rt.state.midi.learn.phase(), &rt.state.midi.confirm) {
        (Phase::Listening, _) => 1,
        (Phase::Confirming, None) if rt.state.midi.learn.error().is_none() => 3,
        (Phase::Confirming, Some(_)) => 3,
        _ => 2,
    };
    assert_eq!(answers, expected, "{at}");
    // Half a point is the edge of a pixel.
    let cut = |e: &&ElementInfo| {
        in_bar(e) && e.text.is_some() && (0..4).any(|i| (e.rect[i] - e.visible[i]).abs() > 1.)
    };
    let scrolls = rt.state.midi.bar_scrolls;
    if let Some(e) = all.iter().find(cut).filter(|_| !scrolls) {
        panic!("{at}: {:?} is cut, {:?} of {:?}", e.text, e.visible, e.rect);
    }
    if scrolls {
        let text = find(rt, "learn-text");
        assert!(text.focusable, "{at}: no key scrolls it");
        assert!(text.visible[3] >= 15., "{at}: {:?}", text.visible);
    }
}

#[test]
fn the_bar_is_whole_in_a_window_of_any_size() {
    whole_in(&[
        (355.3, 266.7),
        (439., 300.),
        (533., 400.),
        (639., 340.),
        (640., 339.),
        (640., 340.),
        (1280., 768.),
    ]);
}

#[test]
#[ignore = "the same at every size in between, which takes minutes"]
fn the_bar_is_whole_in_a_window_of_any_size_everywhere() {
    let mut sizes = Vec::new();
    for w in (355..=1280).step_by(37) {
        for h in [267., 285., 300., 320., 339., 340., 380., 430., 560., 768.] {
            sizes.push((w as f32, h));
        }
    }
    whole_in(&sizes);
}

fn whole_in(sizes: &[(f32, f32)]) {
    for (name, scene) in steps() {
        let mut rt = driver(scene, 1280., 768.);
        for size in sizes {
            resize(&mut rt, *size, 100);
            holds(&mut rt, &format!("{name} at {size:?}"));
        }
        // As the smallest window has it, on a screen at 150 %.
        resize(&mut rt, (533., 400.), 150);
        holds(&mut rt, &format!("{name} at 150 %"));
    }
}

#[test]
fn every_ring_in_the_bar_is_whole() {
    for (name, scene) in steps() {
        let mut rt = driver(scene, 1280., 768.);
        for (size, scale) in [
            ((1280., 768.), 100),
            ((533., 400.), 100),
            ((533., 400.), 150),
        ] {
            resize(&mut rt, size, scale);
            let at = format!("{name}, {size:?} at {scale} %");
            rings(&mut rt, &at, Some(CANCEL), BAR);
        }
    }
}

/// The target and the control by name, and what became of it.
#[test]
fn the_bar_says_what_is_learned_and_what_was_found() {
    for (name, status, alert) in [
        (
            "listening",
            "Move a MIDI control to use for Control 6 on Amp.",
            None,
        ),
        ("found", "Launch Control XL", None),
        (
            "ended",
            "Stopped listening for a control for",
            Some("timed out"),
        ),
        ("refused", "Could not use this control for", Some("")),
        (
            "replacing",
            "Already mapped. Use this control for",
            Some(""),
        ),
    ] {
        for size in [(1280., 768.), (355.3, 266.7)] {
            let rt = driver(state(name), size.0, size.1);
            let at = format!("{name} at {size:?}");
            let all = rt.elements();
            let role = |role: &str| {
                let mut found = all.iter().filter(|e| in_bar(e) && e.role == role);
                let one = found.next().and_then(|e| e.label.clone());
                assert!(found.next().is_none(), "{at}: two of {role}");
                one
            };
            let says = role("status").unwrap_or_default();
            assert!(says.contains(status), "{at}: {says:?}");
            match (role("alert"), alert) {
                (Some(says), Some(words)) => {
                    assert!(says.contains(words) && !says.is_empty(), "{at}: {says:?}");
                }
                (None, None) => {}
                (said, _) => panic!("{at}: {said:?}"),
            }
            // For the eye as well.
            let drawn: Vec<_> = all.iter().filter(|e| in_bar(e)).collect();
            let drawn = drawn.iter().filter_map(|e| e.text.as_deref());
            let drawn = drawn.collect::<Vec<_>>().join(" ");
            for part in ["Amp", "Control 6"] {
                assert!(drawn.contains(part), "{at}: {drawn}");
            }
            if ["found", "refused", "replacing"].contains(&name) {
                assert!(drawn.contains("Launch Control XL"), "{at}: {drawn}");
            }
        }
    }
}

// ---- What is behind it ----

/// All that a press on the window behind the bar could change.
fn behind(rt: &Runtime<State>) -> String {
    let s = &rt.state;
    let shown = (s.panel, s.menu.is_some(), rt.popup_menu().is_some());
    let view = (s.editor.camera, s.settings.preferences.ui_scale);
    let patch = s.editor.graph.to_json();
    let level = s.params.param(&s.pages.node, 0).map(|p| p.value);
    format!("{} {shown:?} {view:?} {level:?} {patch}", outcome(s))
}

#[test]
fn nothing_beside_the_bar_takes_the_pointer() {
    for (name, scene) in steps() {
        let mut rt = driver(
            move |s| {
                scene(s);
                s.inspector = true;
            },
            1280.,
            768.,
        );
        for size in [(1280., 768.), (533., 400.)] {
            resize(&mut rt, size, 100);
            rt.frame(0.6);
            let before = behind(&rt);
            let [left, top, across, down] = find(&rt, BAR).rect;
            let (columns, lines) = (11, 9);
            for i in 0..columns * lines {
                let x = size.0 * ((i % columns) as f32 + 0.5) / columns as f32;
                let y = size.1 * ((i / columns) as f32 + 0.5) / lines as f32;
                if (left..left + across).contains(&x) && (top..top + down).contains(&y) {
                    continue;
                }
                rt.pointer_move(x, y);
                for _ in 0..2 {
                    rt.pointer_down(x, y);
                    rt.pointer_up(x, y);
                }
                rt.secondary_down(x, y);
                rt.secondary_up(x, y);
                // And a drag.
                rt.pointer_down(x, y);
                rt.pointer_move(x + 9., y - 30.);
                rt.pointer_up(x + 9., y - 30.);
                rt.wheel(x, y, -60.);
                rt.frame(0.2);
                let at = format!("{name}, {size:?} at {x}, {y}");
                assert!(behind(&rt) == before, "{at} did something");
                assert_eq!(focused(&rt), CANCEL, "{at}");
            }
        }
    }
}

#[test]
fn the_keyboard_stays_in_the_bar() {
    for (name, scene) in steps() {
        let mut rt = driver(
            move |s| {
                scene(s);
                s.inspector = true;
            },
            1280.,
            768.,
        );
        for size in [(1280., 768.), (355.3, 266.7)] {
            resize(&mut rt, size, 100);
            for shift in [false, true] {
                for _ in 0..6 {
                    tab(&mut rt, shift);
                    let all = rt.elements();
                    let e = all.iter().find(|e| e.focused).expect("focus");
                    assert!(in_bar(e), "{name} at {size:?}: {}", e.path);
                }
            }
            let free = |e: &&ElementInfo| e.focusable && !e.inert && !e.exiting && !in_bar(e);
            let all = rt.elements();
            let free: Vec<_> = all.iter().filter(free).map(|e| &e.path).collect();
            assert!(free.is_empty(), "{name} at {size:?}: {free:?}");
        }
        // The commands of the window are not there either.
        let before = behind(&rt);
        for key in [rune::Key::Delete, rune::Key::Text("b".into())] {
            stroke(&mut rt, key);
        }
        rt.key(KeyEvent {
            key: rune::Key::Text("a".into()),
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
        });
        rt.frame(0.016);
        assert!(behind(&rt) == before, "{name}: a key did something");
    }
}

// ---- Presses ----

/// What was found comes up by itself, maybe under a hand that is on its way.
#[test]
fn an_answer_that_comes_up_under_the_pointer_takes_no_press() {
    for size in [(1280., 768.), (355.3, 266.7)] {
        let places = {
            let rt = driver(found, size.0, size.1);
            [ACCEPT, RETRY].map(|key| {
                let [x, y, w, h] = find(&rt, key).rect;
                (x + w / 2., y + h / 2.)
            })
        };
        for (i, (x, y)) in places.into_iter().enumerate() {
            let at = format!("{size:?}, answer {i}");
            let mut rt = driver(listen, size.0, size.1);
            rt.frame(1.);
            rt.pointer_move(x, y);
            rt.frame(0.016);
            change(&mut rt, |s| turn(s, 33));
            let before = outcome(&rt.state);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.016);
            assert_eq!(outcome(&rt.state), before, "{at}: at once");
            // It is not dead: the same press counts when there was time to read.
            click(&mut rt, x, y);
            assert_ne!(outcome(&rt.state), before, "{at}: later");
        }
        // The keys are never held back.
        for key in [ACCEPT, RETRY] {
            let mut rt = driver(listen, size.0, size.1);
            change(&mut rt, |s| turn(s, 33));
            let before = outcome(&rt.state);
            for _ in 0..4 {
                if focused(&rt) != key {
                    tab(&mut rt, false);
                }
            }
            assert_eq!(focused(&rt), key, "{size:?}");
            stroke(&mut rt, rune::Key::Enter);
            assert_ne!(outcome(&rt.state), before, "{size:?}, {key}");
        }
    }
}

/// The engine can have too many devices to listen to. The settings then come up
/// by themselves, over a window that had only the bar.
#[test]
fn the_devices_that_come_up_by_themselves_take_no_press_at_once() {
    let too_many = |s: &mut State| {
        s.midi.inputs = (0..20)
            .map(|i| input(&format!("d{i}"), &format!("Controller {i}")))
            .collect();
        let error = json!({ "token": 1, "state": "error", "error_code": "capacity" });
        assert!(s.on_midi(26, &error.to_string()));
    };
    for size in [(1280., 768.), (533., 400.)] {
        let keys = ["midi-source-0", "midi-listen", CANCEL, "dismiss"];
        let places = {
            let mut rt = driver(listen, size.0, size.1);
            change(&mut rt, too_many);
            assert!(!rt.state.learning() && rt.state.dialog == Dialog::Learn);
            keys.map(|key| {
                let [x, y, w, h] = find(&rt, key).rect;
                (x + w / 2., y + h / 2.)
            })
        };
        for (key, (x, y)) in keys.into_iter().zip(places) {
            let at = format!("{key} at {size:?}");
            let mut rt = driver(listen, size.0, size.1);
            rt.frame(1.);
            rt.pointer_move(x, y);
            rt.frame(0.016);
            change(&mut rt, too_many);
            let before = outcome(&rt.state);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.016);
            assert_eq!(outcome(&rt.state), before, "{at}: at once");
            click(&mut rt, x, y);
            assert_ne!(outcome(&rt.state), before, "{at}: later");
        }
    }
    // The bar goes on with the devices that were chosen.
    let mut rt = driver(crowded, 1280., 768.);
    press(&mut rt, "midi-listen");
    engine_starts(&mut rt);
    assert_eq!(focused(&rt), CANCEL);
}

// ---- Where it leads back to ----

type Do = fn(&mut Runtime<State>);

/// Presses a choice of the menu that a right click on this opens.
fn from_menu(rt: &mut Runtime<State>, key: &str) {
    let [x, y, w, _] = find(rt, key).visible;
    rt.frame(0.6);
    rt.secondary_down(x + w / 2., y + 8.);
    rt.secondary_up(x + w / 2., y + 8.);
    rt.frame(0.016);
    assert!(rt.popup_menu().is_some(), "no menu on {key}");
    rt.resolve_popup(Some("learn")).unwrap();
    rt.frame(0.016);
    rt.frame(0.016);
}

/// One that nothing is mapped to yet.
const FREE_KNOB: &str = "-6";

/// The key of what is on the board, and begins and ends like this.
fn on_board(rt: &Runtime<State>, begins: &str, ends: &str) -> Option<String> {
    let mut keys = rt.elements().into_iter().filter_map(|e| e.key);
    keys.find(|key| key.starts_with(begins) && key.ends_with(ends))
}

/// Drags the board until this can be pressed, as a hand would that looks for it.
/// What is in sight stays where it is.
fn bring(rt: &mut Runtime<State>, begins: &str, ends: &str) -> String {
    let seen = |rt: &Runtime<State>| {
        let key = on_board(rt, begins, ends)?;
        let [_, _, w, h] = find(rt, &key).visible;
        (w >= 24. && h >= 24.).then_some(key)
    };
    if let Some(key) = seen(rt) {
        return key;
    }
    let drag = |rt: &mut Runtime<State>, by: [f32; 2]| {
        change(rt, |s| {
            let mut camera = s.editor.resolved();
            (camera.x, camera.y) = (camera.x + by[0], camera.y + by[1]);
            s.editor.camera = camera;
        });
    };
    // The card first: what is on it is only there while some of that is in sight.
    let board = find(rt, "board").rect;
    let camera = rt.state.editor.resolved();
    let card = rt.state.editor.graph.node(&rt.state.pages.node).unwrap();
    let card = [card.x, card.y].map(|at| at * camera.zoom);
    let middle = [board[2] / 2., board[3] / 2.];
    let by = [
        middle[0] - card[0] - camera.x,
        middle[1] - card[1] - camera.y,
    ];
    drag(rt, by);
    let key = on_board(rt, begins, ends).expect("on the board");
    let [x, y, w, h] = find(rt, &key).rect;
    let by = [
        board[0] + middle[0] - x - w / 2.,
        // A card is taken at its head.
        board[1] + middle[1] - y - h.min(40.) / 2.,
    ];
    drag(rt, by);
    seen(rt).expect("in sight")
}

/// What there is of the window, apart from the patch.
fn arranged(s: &State) -> String {
    let panels = (s.inspecting(), s.sidebar, s.panel);
    format!("{:?} {panels:?} {:?}", s.dialog, s.editor.selected)
}

/// A place to start a learn at: the window, what somebody does there, and what
/// has the keyboard then, and again afterwards.
type Way = (&'static str, Scene, Do, Back);
type Back = fn(&Runtime<State>) -> String;

/// Those that begin in the window come first. The others are in the settings.
const FROM_WINDOW: usize = 5;

fn ways() -> [Way; 9] {
    /// The plug-in on the board. It is selected, which has opened the inspector,
    /// unless the preference says otherwise.
    fn board(s: &mut State) {
        mapped(s);
        inspected(s);
        s.inspector = s.selection_opens();
        s.editor.camera.zoom = 1.;
    }
    fn inspector(s: &mut State) {
        board(s);
        s.inspector = true;
    }
    fn go(rt: &mut Runtime<State>, key: &str) {
        show(rt, key);
        press(rt, key);
    }
    fn choose(rt: &mut Runtime<State>) {
        assert!(!rt.state.learning());
        go(rt, "midi-target-4");
    }
    [
        (
            "the inspector's row",
            inspector,
            |rt| go(rt, "learn-4"),
            |_| "learn-4".into(),
        ),
        (
            "the inspector",
            inspector,
            |rt| {
                go(rt, "learn-plugin");
                choose(rt);
            },
            |_| "learn-plugin".into(),
        ),
        (
            "the menu of a knob",
            board,
            |rt| {
                let knob = bring(rt, "knob-", FREE_KNOB);
                from_menu(rt, &knob);
            },
            |rt| on_board(rt, "knob-", FREE_KNOB).unwrap_or_default(),
        ),
        (
            "the menu of a card",
            board,
            |rt| {
                let node = rt.state.pages.node.clone();
                let card = bring(rt, "node-", &node);
                from_menu(rt, &card);
                choose(rt);
            },
            |rt| format!("node-{}", rt.state.pages.node),
        ),
        (
            "the panel",
            mapped,
            |rt| {
                go(rt, LEARN);
                choose(rt);
            },
            |_| LEARN.into(),
        ),
        (
            "the page",
            paged,
            |rt| {
                go(rt, START);
                choose(rt);
            },
            |_| START.into(),
        ),
        (
            "a mapping",
            |s| settings_of(0)(s),
            |rt| go(rt, RELEARN),
            |_| RELEARN.into(),
        ),
        (
            "one more like it",
            |s| settings_of(0)(s),
            |rt| {
                go(rt, MORE_LIKE_IT);
                choose(rt);
            },
            |_| MORE_LIKE_IT.into(),
        ),
        (
            "a mapping, from the page",
            |s| {
                paged(s);
                s.edit_mapping(key_of(s, 0));
            },
            |rt| go(rt, RELEARN),
            |_| RELEARN.into(),
        ),
    ]
}

/// The first four are what somebody does. The others come by themselves, and the
/// bar goes with them or has to be closed.
fn ends() -> [(&'static str, Do); 10] {
    fn expires(rt: &mut Runtime<State>) {
        change(rt, |s| {
            assert!(s.on_midi(26, r#"{"token":1,"state":"expired"}"#));
        });
        assert!(rt.state.learning(), "it says so");
    }
    fn audio_lost(rt: &mut Runtime<State>) {
        change(rt, |s| {
            s.fail("Audio disconnected. Check the devices and reconnect.");
            s.interrupt_learn();
        });
        assert!(rt.state.learning(), "it says so");
    }
    [
        ("used", |rt| {
            change(rt, |s| turn(s, 33));
            press(rt, ACCEPT);
        }),
        ("replacing", |rt| {
            change(rt, |s| turn(s, 21));
            press(rt, ACCEPT);
            // The control is that of the first mapping, which has no conflict with itself.
            if focused(rt) != RELEARN {
                assert_eq!(focused(rt), CANCEL);
                press(rt, "midi-confirm");
            }
        }),
        ("cancelled", |rt| press(rt, CANCEL)),
        ("escaped", |rt| stroke(rt, rune::Key::Escape)),
        ("timed out, then closed", |rt| {
            expires(rt);
            press(rt, CANCEL);
        }),
        ("timed out, then Enter", |rt| {
            expires(rt);
            // Focus has left the control that was there, and nobody asked for that.
            stroke(rt, rune::Key::Enter);
            assert!(rt.state.learning(), "a key on its way is not an answer");
            rt.frame(0.6);
            stroke(rt, rune::Key::Enter);
        }),
        ("the audio device lost, then Escape", |rt| {
            audio_lost(rt);
            stroke(rt, rune::Key::Escape);
        }),
        ("the controller lost, then closed", |rt| {
            change(rt, |s| {
                s.midi.inputs.clear();
                let error = json!({ "token": 1, "state": "error", "error_code": "MIDI-02" });
                assert!(s.on_midi(26, &error.to_string()));
            });
            assert!(rt.state.learning(), "it says so");
            press(rt, CANCEL);
        }),
        ("the audio stopped", |rt| change(rt, State::stop)),
        ("the window left", |rt| {
            for has_keyboard in [false, true] {
                rt.window_focus(has_keyboard);
                rt.frame(0.016);
                rt.frame(0.016);
            }
        }),
    ]
}

/// From one with room for everything to the smallest there is.
const WINDOWS_OF_ALL_KINDS: [(f32, f32); 5] = [
    (1280., 1000.),
    (1280., 768.),
    (860., 560.),
    (533., 400.),
    (355.3, 266.7),
];

/// Everything in the window that starts a learn, with every end. The size of the
/// window and the preference go round, so that each start and each end has all of
/// them.
#[test]
fn learning_leads_back_to_where_it_was_started() {
    leads_back(&ways()[..FROM_WINDOW], once_around);
}

/// The same for what was started in the settings.
#[test]
fn learning_leads_back_to_the_settings_it_was_started_in() {
    leads_back(&ways()[FROM_WINDOW..], once_around);
}

fn once_around(way: usize, end: usize) -> Vec<(usize, bool)> {
    let sizes = WINDOWS_OF_ALL_KINDS.len();
    vec![((way + end) % sizes, (way + end / sizes) % 2 == 1)]
}

#[test]
#[ignore = "the same with every window and preference, which takes minutes"]
fn learning_leads_back_to_where_it_was_started_everywhere() {
    std::thread::scope(|threads| {
        for size in 0..WINDOWS_OF_ALL_KINDS.len() {
            threads.spawn(move || leads_back(&ways(), |_, _| vec![(size, false), (size, true)]));
        }
    });
}

/// `cases` are the windows, and whether a selection leaves the inspector closed.
fn leads_back(ways: &[Way], cases: impl Fn(usize, usize) -> Vec<(usize, bool)>) {
    let mut count = 0;
    for (i, (way, scene, start, back)) in ways.iter().copied().enumerate() {
        for (j, (how, end)) in ends().into_iter().enumerate() {
            for (window, quiet) in cases(i, j) {
                let (w, h) = WINDOWS_OF_ALL_KINDS[window];
                let at = format!("{way}, {how}, in {w} by {h}, quiet: {quiet}");
                let mut rt = driver(
                    move |s| {
                        s.settings.preferences.native.quiet_selection = quiet;
                        scene(s);
                    },
                    w,
                    h,
                );
                rt.window_focus(true);
                rt.frame(0.016);
                let before = arranged(&rt.state);
                start(&mut rt);
                engine_starts(&mut rt);
                assert_eq!(focused(&rt), CANCEL, "{at}");
                assert!(rt.find("settings-tabs").is_none(), "{at}: the settings");
                let view = rt.state.editor.camera;
                end(&mut rt);
                rt.frame(0.3);
                rt.frame(0.3);
                assert!(!rt.state.learning(), "{at}");
                assert!(!rt.state.midi.learn.is_active(), "{at}");
                assert_eq!(arranged(&rt.state), before, "{at}");
                assert_eq!(rt.state.editor.camera, view, "{at}");
                assert_eq!(focused(&rt), back(&rt), "{at}");
                count += 1;
            }
        }
    }
    println!("{count} cases");
}

// ---- The message ----

/// Both have the foot of the window. The bar keeps it, and nothing that failed
/// goes unsaid.
#[test]
fn a_message_waits_for_the_bar() {
    const FAILED: &str = "The preset could not be saved. The disk is full.";
    for size in [(1280., 768.), (533., 400.)] {
        let mut rt = driver(listen, size.0, size.1);
        change(&mut rt, |s| s.fail(FAILED));
        assert!(
            rt.find("notice-text").is_none(),
            "{size:?}: two at one place"
        );
        let said = find(&rt, "learn-message");
        assert!(said.text.unwrap().starts_with("// "), "{size:?}");
        // It is there with the control that is found, and after it was used.
        change(&mut rt, |s| turn(s, 33));
        assert!(rt.find("learn-message").is_some(), "{size:?}");
        press(&mut rt, CANCEL);
        rt.frame(0.3);
        assert!(rt.find(BAR).is_none(), "{size:?}");
        assert!(rt.find("notice-text").is_some(), "{size:?}: it is lost");
        assert_eq!(rt.state.message, FAILED);

        // One that was there before gives way too, and news is not a failure.
        let mut rt = driver(mapped, size.0, size.1);
        change(&mut rt, |s| s.notice("Preset saved."));
        assert!(rt.find("notice-text").is_some(), "{size:?}");
        change(&mut rt, engine_listens);
        rt.frame(0.3);
        assert!(rt.find("notice-text").is_none(), "{size:?}");
        assert!(rt.find("learn-message").is_none(), "{size:?}");

        // The reason why it ended is on the bar once.
        let mut rt = driver(listen, size.0, size.1);
        change(&mut rt, |s| {
            s.fail("Audio disconnected. Check the devices and reconnect.");
            s.interrupt_learn();
        });
        assert!(rt.find("midi-error").is_some(), "{size:?}");
        assert!(rt.find("learn-message").is_none(), "{size:?}: said twice");
    }
}

// ---- The target ----

fn overlaps([x, y, w, h]: [f32; 4], [left, top, across, down]: [f32; 4]) -> bool {
    x < left + across && left < x + w && y < top + down && top < y + h
}

/// Which panels are open: the inspector, and the sidebar.
const PANELS: [(bool, bool); 4] = [(false, false), (false, true), (true, false), (true, true)];
/// A control on the card, and its two commands.
const TARGETS: [&str; 3] = ["knob", "bypass", "mute"];
/// Windows, and how near the patch is in them.
const VIEWS: [((f32, f32), f32); 7] = [
    ((1280., 768.), 1.),
    ((1280., 768.), 0.5),
    ((1280., 768.), 2.),
    ((860., 560.), 1.),
    ((533., 400.), 1.),
    ((355.3, 266.7), 1.),
    ((355.3, 266.7), 0.5),
];
/// As a hand would leave the view: where the target is under the bar, out of sight at
/// the lower left, where the bar begins, or at the right, and where it was fine
/// already.
const PANNED: [(f32, f32); 5] = [
    (0., 0.),
    (0., 400.),
    (-1500., 1500.),
    (600., -300.),
    (0., -600.),
];

/// The target is marked and beside the bar, wherever the view of the patch was.
/// Each view has the knob and one of the commands with one arrangement of the
/// panels. Each window has all of these.
#[test]
fn the_target_on_the_board_is_in_sight() {
    on_the_board(|view, pan| {
        let panels = PANELS[(view + pan + 1) % PANELS.len()];
        let command = TARGETS[1 + (view + pan / 2) % 2];
        vec![(panels, TARGETS[0]), (panels, command)]
    });
}

#[test]
#[ignore = "the same with every target and arrangement of the panels, which takes minutes"]
fn the_target_on_the_board_is_in_sight_everywhere() {
    on_the_board(|_, _| {
        let all = PANELS.into_iter();
        all.flat_map(|panels| TARGETS.map(|target| (panels, target)))
            .collect()
    });
}

/// `cases` says with which panels and targets a view is tried.
fn on_the_board(cases: impl Fn(usize, usize) -> Vec<((bool, bool), &'static str)>) {
    let (mut count, mut cut) = (0, Vec::new());
    for (i, (size, zoom)) in VIEWS.into_iter().enumerate() {
        let plug_in: Scene = |s| {
            mapped(s);
            inspected(s);
        };
        let mut rt = driver(plug_in, size.0, size.1);
        for (j, pan) in PANNED.into_iter().enumerate() {
            for (panels, target) in cases(i, j) {
                // The view that the patch opens with beside these panels.
                change(&mut rt, |s| {
                    (s.inspector, s.sidebar) = panels;
                    s.editor.camera = Default::default();
                });
                change(&mut rt, |s| {
                    let mut camera = s.editor.resolved();
                    camera.scale_at(0., 0., zoom / camera.zoom);
                    (camera.x, camera.y) = (camera.x + pan.0, camera.y + pan.1);
                    s.editor.camera = camera;
                });
                let at = format!(
                    "{target}, {size:?} at a zoom of {zoom}, {pan:?}, \
                     (inspector, sidebar) {panels:?}"
                );
                count += 1;
                if !marked_beside_the_bar(&mut rt, target, &at) {
                    cut.push(at);
                }
            }
        }
    }
    println!(
        "{count} cases, {} without room for all of the target: {cut:#?}",
        cut.len()
    );
}

/// Whether there was room for all of the target.
fn marked_beside_the_bar(rt: &mut Runtime<State>, target: &str, at: &str) -> bool {
    let camera = rt.state.editor.camera;
    let node = rt.state.pages.node.clone();
    let learned = match target {
        "bypass" => mapping::Target::bypass(&node),
        "mute" => mapping::Target::mute(&node),
        _ => mapping::Target::param(&node, 3),
    };
    change(rt, |s| s.learn_target(learned));
    engine_starts(rt);
    rt.frame(0.3);
    let bar = find(rt, BAR).rect;
    let [left, top, across, down] = find(rt, "board").rect;
    let mark = find(rt, "learn-target");
    // What the bar and the panels leave of the board. A target that has no room in
    // that fills it.
    let [x, y, w, h] = mark.visible;
    let covers = |x: f32, w: f32| x < bar[0] + bar[2] && bar[0] < x + w;
    let end = match covers(left, across) {
        true => bar[1].min(top + down),
        false => top + down,
    };
    let least = [mark.rect[2].min(across), mark.rect[3].min(end - top)];
    let seen = if covers(x, w) { (bar[1] - y).min(h) } else { h };
    assert!(
        w >= least[0] - 1. && seen >= least[1] - 1.,
        "{at}: {:?} of {:?}, bar at {bar:?}",
        mark.visible,
        mark.rect
    );
    let fits = mark.rect[2] <= across && mark.rect[3] <= end - top;
    if fits {
        assert!(whole(&mark), "{at}: {:?} of {:?}", mark.visible, mark.rect);
        assert!(!overlaps(mark.rect, bar), "{at}: {:?} {bar:?}", mark.rect);
    }
    // The mark is where the knob or the command is, or around the card where that is
    // too small to have knobs.
    let part = match target {
        "knob" if camera.zoom < crate::graph::MIN_KNOB_ZOOM => Some(format!("node-{node}")),
        "knob" => on_board(rt, &format!("knob-{node}-"), "-3"),
        command => Some(format!("{command}-{node}")),
    };
    let part = find(rt, &part.expect(at)).rect;
    for i in 0..4 {
        let off = (part[i] - mark.rect[i]).abs();
        assert!(off < 1., "{at}: {part:?} {:?}", mark.rect);
    }
    // The view is there again afterwards, and the mark is gone.
    assert_eq!(rt.state.editor.camera, camera, "{at}");
    press(rt, CANCEL);
    assert_eq!(rt.state.editor.camera, camera, "{at}");
    assert!(rt.find("learn-target").is_none(), "{at}");
    fits
}

#[test]
fn the_target_in_the_inspector_is_in_sight() {
    for size in [
        (1280., 768.),
        (1280., 560.),
        (860., 560.),
        (533., 400.),
        (355.3, 266.7),
    ] {
        let mut rt = driver(
            |s| {
                mapped(s);
                inspected(s);
            },
            size.0,
            size.1,
        );
        for id in 0..10 {
            let at = format!("control {id} at {size:?}");
            let row = format!("parameter-{id}");
            let start = format!("learn-{id}");
            show(&mut rt, &start);
            press(&mut rt, &start);
            engine_starts(&mut rt);
            for _ in 0..3 {
                rt.frame(0.1);
            }
            let bar = find(&rt, BAR).rect;
            let e = find(&rt, &row);
            let seen = e.visible;
            // Its name is, at the least, where the window is too low for the rest.
            let least = e.rect[3].min(bar[1] - find(&rt, "inspector-body").rect[1] - 8.);
            let lies = overlaps(e.rect, [bar[0], bar[1], bar[2], 1000.]);
            let free = if lies { bar[1] - seen[1] } else { seen[3] };
            assert!(
                free.min(seen[3]) >= least.min(30.) - 0.6,
                "{at}: {seen:?} of {:?}, bar at {bar:?}",
                e.rect
            );
            press(&mut rt, CANCEL);
            assert_eq!(focused(&rt), start, "{at}");
        }
    }
}

/// Neither the wait nor what was found draws a frame, whether the audio runs, and
/// whether the window has the keyboard. One that loses it stops learning, so the
/// other case is a window that never had it.
#[test]
fn a_learn_that_waits_draws_no_frame() {
    for name in LEARNING {
        for running in [false, true] {
            for has_keyboard in [false, true] {
                let at = format!("{name}, audio runs: {running}, keyboard: {has_keyboard}");
                let scene = state(name);
                let mut rt = driver(
                    move |s| {
                        scene(s);
                        s.session.running = running;
                    },
                    1280.,
                    768.,
                );
                if has_keyboard {
                    rt.window_focus(true);
                }
                // A poll that finds nothing new is no frame. Neither is the end of
                // the time in which a step takes no press.
                for _ in 0..90 {
                    rt.frame(0.1);
                }
                assert!(rt.state.learning(), "{at}");
                assert!(!rt.animating(), "{at}: it moves");
                assert!(rt.next_wake().is_none(), "{at}: {:?}", rt.next_wake());
            }
        }
    }
}

/// While there is a signal the cables and the meters move, as they do without the
/// bar. That adds no frame to theirs.
#[test]
fn a_learn_that_waits_adds_no_frame_to_those_of_a_signal() {
    beside_a_signal(&["listening"], true);
}

#[test]
#[ignore = "the same for every step, also without the keyboard, which takes minutes"]
fn a_learn_that_waits_adds_no_frame_to_those_of_a_signal_everywhere() {
    for has_keyboard in [false, true] {
        let steps = ["listening", "found", "ended", "refused", "taken"];
        beside_a_signal(&steps, has_keyboard);
    }
}

fn beside_a_signal(steps: &[&str], has_keyboard: bool) {
    use crate::ui::tests::motion::{speech, ten_seconds};
    let frames = |step: &str, learns: bool| {
        let name = format!("learn-{step}");
        let mut scenes = crate::scenes::SCENES.iter();
        let scene = scenes.find(|(scene, _)| *scene == name).expect("a scene").1;
        let mut rt = driver(
            move |s| {
                scene(s);
                if !learns {
                    s.midi.learn = Default::default();
                    s.midi.confirm = None;
                    s.dialog = Dialog::None;
                }
            },
            1280.,
            768.,
        );
        rt.set_wall_time(std::time::UNIX_EPOCH);
        if has_keyboard {
            rt.window_focus(true);
        }
        for _ in 0..20 {
            rt.frame(0.4);
        }
        assert_eq!(rt.state.learning(), learns, "{name}");
        ten_seconds(&mut rt, Some(speech), |_| {})
    };
    let without = frames("listening", false);
    // Or this would say nothing.
    assert!(without > 50, "{without} frames, keyboard: {has_keyboard}");
    for step in steps {
        let with = frames(step, true);
        println!("{step}, keyboard: {has_keyboard}: {with} frames, {without} without it");
        assert!(with <= without, "{step}: {with} frames, not {without}");
    }
}
