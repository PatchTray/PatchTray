//! What the second click of a double click may not do, what waits when it comes
//! up by itself, and the screens before the first patch.
use super::frame::{blocked, element, focus, in_every, known, window, View, VIEWS};
use super::*;
use crate::app::{first_run::LENGTH, AfterSave};
use std::time::{Duration, UNIX_EPOCH};

const SOME: [View; 2] = [VIEWS[0], VIEWS[3]];

/// Everything that a press in the settings can change.
fn all_of(s: &State) -> String {
    let p = &s.picker;
    format!(
        "{:?}",
        (
            (s.dialog, &s.message, s.recording.is_some(), s.contrast),
            (&p.backend, &p.input, &p.selected, p.rate, p.buffer),
            (p.reconnect, p.safer_buffer, s.advanced, s.minimap),
            serde_json::to_string(&s.settings).unwrap(),
            (&s.headphones.selected, &s.headphones.source, s.recovering),
            (s.account.confirming, &s.account.note, s.support.copied),
            (s.files.quarantine.len(), s.midi.learn.is_active()),
            (s.files.choosing_folder, s.midi.confirm.is_some()),
        )
    )
}
/// The control that a press at this point reaches.
fn under(rt: &Runtime<State>, at: (f32, f32)) -> Option<String> {
    let key = device::tests::under(rt, at)?;
    let name = element(rt, &key)?.accessible_name;
    Some(format!("{key} {}", name.unwrap_or_default()))
}

// ---- The second click ----

/// Presses everything in the settings twice. The second click may only do
/// something on the same thing as the first.
#[test]
fn a_double_click_in_the_settings_does_one_thing() {
    fn set(s: &mut State) {
        known(s);
        s.settings.audio_device = s.picker.config();
        s.settings.plugin_directories = (0..4).map(|i| format!("C:/Folder {i}")).collect();
        s.files.quarantine = (0..4).map(|i| blocked(format!("C:/{i}.vst3"))).collect();
    }
    in_every(&SOME, |view| {
        let mut rt = window(view, |_| ());
        let mut pressed = 0;
        for dialog in [
            Dialog::Preferences,
            Dialog::Quarantine,
            Dialog::License,
            Dialog::Updates,
            Dialog::About,
        ] {
            let mut done = vec![];
            // Where the list of controls is scrolled to: its top, and its end.
            for end in [false, true] {
                let open = |rt: &mut Runtime<State>| {
                    rt.update(move |s, _| {
                        *s = State::default();
                        set(s);
                        s.shell = Some(crate::shell::fixture::hidden().0);
                        s.settings.preferences.ui_scale = view.1;
                        s.open(dialog);
                    });
                    rt.frame(0.6);
                    if end {
                        rt.update(|_, tx| tx.scroll_to_bottom_instant("dialog-scroll"));
                    }
                    rt.frame(0.6);
                };
                open(&mut rt);
                let within = format!("dialog-{dialog:?}/");
                let all = rt.elements().into_iter();
                let all = all.filter(|e| e.focusable && e.path.contains(&within));
                let points: Vec<_> = all
                    .filter_map(|e| Some((e.key?, e.rect)))
                    .filter(|(key, _)| key != "dialog-scroll" && !key.starts_with("field-"))
                    // Only the window would show what these do.
                    .filter(|(key, _)| key != "quit")
                    .map(|(key, [x, y, w, h])| (key, (x + w * 0.4, y + h / 2.)))
                    .filter(|(key, at)| device::tests::under(&rt, *at).as_ref() == Some(key))
                    .collect();
                for (key, at) in points {
                    if done.contains(&key) {
                        continue;
                    }
                    open(&mut rt);
                    rt.take_url_requests();
                    let first = under(&rt, at);
                    click(&mut rt, at);
                    // The pointer has not moved, but the size of all may have.
                    let by = view.1 as f32 / rt.state.settings.preferences.ui_scale as f32;
                    let at = (at.0 * by, at.1 * by);
                    let (now, before) = (under(&rt, at), all_of(&rt.state));
                    click(&mut rt, at);
                    if now != first {
                        let after = all_of(&rt.state);
                        assert_eq!(after, before, "{key} in {dialog:?}, {view:?}: then {now:?}");
                    }
                    // The browser would have the page twice.
                    let pages = rt.take_url_requests().len();
                    let link = first.is_some_and(|first| first.starts_with("license-buy "));
                    assert_eq!(pages, usize::from(link), "{key}, {view:?}");
                    pressed += 1;
                    done.push(key);
                }
            }
        }
        assert!(pressed > 60, "{pressed}");
    });
}

/// The link to the prices, wherever the page has it. Another press later is another one.
#[test]
fn a_double_click_on_a_link_opens_one_page() {
    in_every(&VIEWS, |view| {
        let mut rt = window(view, |s| s.open(Dialog::License));
        rt.update(|_, tx| tx.scroll_into_view("license-buy"));
        rt.frame(0.6);
        rt.frame(0.6);
        let at = rt.find("license-buy").unwrap();
        let first = under(&rt, at);
        assert!(first.is_some_and(|key| key.starts_with("license-buy ")));
        for _ in 0..2 {
            click(&mut rt, at);
            click(&mut rt, at);
            rt.frame(0.6);
            rt.frame(0.6);
            assert_eq!(rt.take_url_requests().len(), 1, "{view:?}");
        }
    });
}

#[test]
fn a_double_click_on_a_size_chooses_only_that_size() {
    in_every(&SOME, |view| {
        let mut rt = window(view, |_| ());
        for scale in [85, 90, 100, 110, 125, 150] {
            for x in [0.2, 0.8] {
                rt.update(move |s, _| {
                    *s = State::default();
                    s.settings.preferences.ui_scale = view.1;
                    s.open(Dialog::Preferences);
                });
                rt.frame(0.6);
                rt.frame(0.6);
                let [left, top, w, h] = rect(&rt, &format!("scale-{scale}"));
                let zoom = view.1 as f32;
                let at = (left + w * x, top + h / 2.);
                click(&mut rt, at);
                assert_eq!(rt.state.settings.preferences.ui_scale, scale);
                let before = all_of(&rt.state);
                // The pointer has not moved, but everything has another size.
                let by = zoom / scale as f32;
                click(&mut rt, (at.0 * by, at.1 * by));
                assert_eq!(all_of(&rt.state), before, "{scale}% at {x} in {view:?}");
            }
        }
    });
}

#[test]
fn a_double_click_removes_one_folder() {
    fn folders(s: &mut State) {
        s.settings.plugin_directories = (0..5).map(|i| format!("C:/Folder {i}")).collect();
        s.open(Dialog::Quarantine);
    }
    in_every(&SOME, |view| {
        let mut rt = window(view, |_| ());
        for row in 0..5 {
            for y in [0.2, 0.8] {
                ask(&mut rt, folders);
                rt.update(move |_, tx| tx.scroll_into_view(format!("forget-{row}")));
                rt.frame(0.016);
                rt.frame(0.6);
                let [left, top, w, h] = rect(&rt, &format!("forget-{row}"));
                let at = (left + w / 2., top + h * y);
                click(&mut rt, at);
                assert_eq!(
                    rt.state.steady.last(),
                    Some(&*format!("forget C:/Folder {row}"))
                );
                click(&mut rt, at);
                click(&mut rt, at);
                let left = &rt.state.settings.plugin_directories;
                assert_eq!(left.len(), 4, "{row} at {y} in {view:?}: {left:?}");
                assert!(!left.contains(&format!("C:/Folder {row}")));
                assert_eq!(
                    rt.state.dialog,
                    Dialog::Quarantine,
                    "{row} at {y} in {view:?}"
                );
                assert!(!rt.state.files.choosing_folder);
            }
        }
    });
}

#[test]
fn a_blocked_file_is_known_by_its_path() {
    let mut rt = window(VIEWS[0], |s| {
        s.files.quarantine = (0..3).map(|i| blocked(format!("C:/{i}.vst3"))).collect();
        s.open(Dialog::Quarantine);
    });
    rt.frame(0.6);
    let at = rt.find("unblock-1").unwrap();
    click(&mut rt, at);
    assert_eq!(rt.state.steady.last(), Some("unblock C:/1.vst3"));
    // The next file has the row now, whenever the engine has said so.
    rt.update(|s, _| {
        s.files.quarantine.remove(1);
    });
    rt.frame(0.05);
    click(&mut rt, at);
    assert_eq!(rt.state.steady.last(), Some("unblock C:/1.vst3"));
}

/// The button of the first click, wherever the window has it, and a click
/// beside the dialog that it brought up.
#[test]
fn a_double_click_does_not_close_what_the_first_click_opened() {
    in_every(&[VIEWS[0], VIEWS[1]], |view| {
        let mut rt = window(view, |s| open_scene(s, "editor"));
        for key in ["settings", "headphones", "license"] {
            rt.update(|s, _| s.dismiss());
            rt.frame(0.6);
            rt.frame(0.6);
            let Some(at) = rt.find(key) else { continue };
            click(&mut rt, at);
            let opened = rt.state.dialog;
            assert_ne!(opened, Dialog::None, "{key}");
            let before = all_of(&rt.state);
            click(&mut rt, at);
            assert_eq!(all_of(&rt.state), before, "{key} in {view:?}");
            // A moment later it is a click like any other.
            rt.frame(0.6);
            click(&mut rt, (3., view.0 .1 / 2.));
            assert_eq!(rt.state.dialog, Dialog::None, "{key} in {view:?}");
        }
    });
}

/// What is behind a menu hears of no press on it, so the menu says so itself.
#[test]
fn a_double_click_in_a_menu_does_not_reach_the_dialog_that_it_opened() {
    let spec = AppSpec {
        poll: Some(State::poll),
        ..AppSpec::new(
            "PatchTray dialog tests",
            VIEWS[0].0,
            State::default,
            crate::ui::view,
        )
    };
    let app = crate::ui::menu::wire(App::new(spec)).init(|| {
        let mut s = State::default();
        open_scene(&mut s, "editor");
        s
    });
    let mut rt = app.headless_runtime(VIEWS[0].0, Env::new(true, 1.));
    read(&mut rt);
    read(&mut rt);
    let nodes = &rt.state.editor.graph.nodes;
    let input = nodes
        .iter()
        .find(|n| n.kind == crate::graph::Kind::Input)
        .unwrap();
    let [x, y, w, _] = rect(&rt, &format!("node-{}", input.id));
    rt.pointer_move(x + w / 2., y + 8.);
    rt.secondary_down(x + w / 2., y + 8.);
    rt.secondary_up(x + w / 2., y + 8.);
    read(&mut rt);
    let at = rt.find("menu-devices").unwrap();
    rt.pointer_move(at.0, at.1);
    click(&mut rt, at);
    assert_eq!(rt.state.dialog, Dialog::Devices);
    let before = all_of(&rt.state);
    assert!(element(&rt, "shield").is_some());
    click(&mut rt, at);
    assert_eq!(all_of(&rt.state), before);
}

/// The guard is about one place. Two quick presses on two rows are two choices.
#[test]
fn quick_presses_on_two_rows_both_count() {
    let mut rt = window(VIEWS[0], known);
    rt.frame(0.6);
    let at = |rt: &Runtime<State>, key: &str| rt.find(key).unwrap();
    let (first, second) = (at(&rt, "input-0"), at(&rt, "input-2"));
    assert!((first.1 - second.1).abs() > 30. && first.0 == second.0);
    click(&mut rt, first);
    let one = rt.state.picker.input.clone();
    click(&mut rt, second);
    assert_ne!(rt.state.picker.input, one);
    // The same for a tab, while the place of the first press is still held.
    let (keys, about) = (at(&rt, "tab-keyboard"), at(&rt, "tab-about"));
    click(&mut rt, keys);
    click(&mut rt, about);
    assert_eq!(rt.state.dialog, Dialog::About);
}

/// The sign that closes a dialog can come up where a list was pressed, so it is
/// a control like the rows of the list.
#[test]
fn the_sign_that_closes_a_dialog_is_guarded_as_a_row_is() {
    let mut rt = window(VIEWS[0], |s| s.open(Dialog::About));
    rt.frame(0.6);
    let at = rt.find("dismiss").unwrap();
    click(&mut rt, at);
    assert_eq!(rt.state.steady.last(), Some("dismiss"));
    assert_eq!(rt.state.dialog, Dialog::None);
}

#[test]
fn a_shield_takes_the_wheel_and_the_focus_from_nothing() {
    let mut rt = window(VIEWS[3], |s| open_scene(s, "editor"));
    rt.update(|s, _| s.open(Dialog::Preferences));
    rt.frame(0.6);
    rt.frame(0.6);
    let at = rt.find("tab-about").unwrap();
    click(&mut rt, at);
    assert!(element(&rt, "shield").is_some());
    click(&mut rt, at);
    assert_eq!(focus(&rt).0.as_deref(), Some("tab-about"));
    rt.frame(0.6);
    rt.frame(0.016);
    assert!(element(&rt, "shield").is_none(), "it stays");
    // Nothing keeps the window awake once it is gone.
    assert!(rt
        .next_wake()
        .is_none_or(|wake| wake > Duration::from_millis(400)));
}

// ---- What comes up by itself ----

/// `State::stop` drops this first, so it shows a stop without an engine.
fn playing(s: &mut State) {
    open_scene(s, "editor");
    s.files.after_save = Some(AfterSave::Quit);
}

#[test]
fn a_double_click_on_a_question_does_not_stop_the_audio() {
    in_every(&[VIEWS[0], VIEWS[3], VIEWS[6]], |view| {
        let mut rt = window(view, |_| ());
        for answer in ["discard", "save-changes"] {
            for x in [0.1, 0.5, 0.9] {
                ask(&mut rt, |s| s.open(Dialog::Discard));
                read(&mut rt);
                let [left, top, w, h] = rect(&rt, answer);
                let at = (left + w * x, top + h / 2.);
                click(&mut rt, at);
                // The next patch begins to open, as the engine would have it.
                rt.update(|s, _| {
                    s.dismiss();
                    playing(s);
                    s.session.replacing = true;
                });
                rt.frame(0.016);
                click(&mut rt, at);
                click(&mut rt, at);
                assert!(
                    rt.state.files.after_save.is_some(),
                    "{answer} at {x} in {view:?}"
                );
            }
        }
    });
}

#[test]
fn the_loading_screen_stops_the_audio_only_once_it_can_have_been_read() {
    in_every(&SOME, |view| {
        let mut rt = window(view, playing);
        rt.update(|s, _| s.session.replacing = true);
        rt.frame(0.016);
        let [left, top, w, h] = rect(&rt, "cancel-load");
        for (x, y) in [(0.1, 0.2), (0.5, 0.5), (0.9, 0.8), (0.3, 0.6)] {
            click(&mut rt, (left + w * x, top + h * y));
            assert!(rt.state.files.after_save.is_some(), "{x} {y} in {view:?}");
        }
        rt.frame(0.5);
        click(&mut rt, (left + w / 2., top + h / 2.));
        assert!(rt.state.files.after_save.is_none(), "{view:?}");
    });
}

#[test]
fn devices_that_come_up_by_themselves_wait_before_they_take_a_click() {
    let mut rt = window(VIEWS[0], |s| open_scene(s, "editor"));
    rt.update(|s, _| {
        s.settings.audio_device = None;
        s.open_unasked(Dialog::Devices);
    });
    rt.frame(0.016);
    let offline = rt.find("offline").unwrap();
    for at in [offline, (3., 300.), rt.find("dismiss").unwrap()] {
        click(&mut rt, at);
        assert_eq!(rt.state.dialog, Dialog::Devices);
    }
    // A key still does what it says at once.
    stroke(&mut rt, Key::Escape);
    assert_eq!(rt.state.dialog, Dialog::None);
    rt.update(|s, _| s.open_unasked(Dialog::Devices));
    read(&mut rt);
    click(&mut rt, offline);
    assert_eq!(rt.state.dialog, Dialog::None);
    // Asked for, and with no press just before, it takes one at once, unless the
    // pointer rests where the answer comes up.
    rt.pointer_move(3., 300.);
    rt.frame(0.6);
    rt.update(|s, _| {
        s.settings.audio_device = None;
        s.open(Dialog::Devices);
    });
    rt.frame(0.016);
    rt.pointer_move(offline.0, offline.1);
    click(&mut rt, offline);
    assert_eq!(rt.state.dialog, Dialog::None);
}

// ---- Before the first patch ----

/// The start of a window whose engine is still opening. The engine never comes.
fn starting(s: &mut State) {
    let (send, receive) = std::sync::mpsc::channel();
    std::mem::forget(send);
    s.opening = Some(receive);
    s.editor.dirty = true;
}
fn first(s: &mut State) {
    starting(s);
    s.begin_first_run();
}
/// A window whose clock starts at a known time.
fn boot(view: View, setup: fn(&mut State)) -> Runtime<State> {
    let ((w, h), _) = view;
    let mut rt = asked(|_| (), (w, h), 100);
    rt.set_wall_time(UNIX_EPOCH + Duration::from_secs(1_000_000));
    rt.update(move |s, _| setup(s));
    rt.frame(0.);
    rt
}
/// How many times the window is drawn in this many seconds, and how far apart.
fn wakes(rt: &mut Runtime<State>, seconds: f64) -> usize {
    let (mut left, mut count) = (seconds, 0);
    while let Some(wake) = rt.next_wake().map(|wake| wake.as_secs_f64()) {
        if wake > left {
            break;
        }
        rt.frame(wake.max(0.001));
        left -= wake.max(0.001);
        count += 1;
    }
    rt.frame(left);
    count
}

#[test]
fn quitting_waits_until_the_start_up_screen_can_have_been_read() {
    let mut rt = boot(VIEWS[0], starting);
    let at = rt.find("cancel-startup").unwrap();
    click(&mut rt, at);
    assert_eq!(rt.state.dialog, Dialog::None);
    rt.frame(0.6);
    click(&mut rt, at);
    // With unsaved changes, it would ask.
    assert_eq!(rt.state.dialog, Dialog::Quit);
}

#[test]
fn the_start_up_screen_has_a_strip_at_either_end() {
    let rt = boot(VIEWS[0], starting);
    let all = rt.elements();
    let strips = all
        .iter()
        .filter(|e| e.rect[2] == 1280. && e.rect[3] == 32.);
    let tops: Vec<_> = strips.map(|e| e.rect[1]).collect();
    assert_eq!(tops, [0., 736.]);
}

#[test]
fn the_first_start_comes_together_and_ends_by_itself() {
    let mut rt = boot(VIEWS[0], first);
    let lit = |rt: &Runtime<State>| {
        let all = rt.elements();
        let lines = [
            "loading settings…",
            "› no saved settings",
            "› first run",
            "Opening the",
        ];
        lines.map(|line| {
            let line = all
                .iter()
                .find(|e| e.text.as_deref().is_some_and(|text| text.starts_with(line)));
            let line = line.unwrap();
            line.opacity.min(line.layer_opacity) > 0.99
        })
    };
    assert_eq!(lit(&rt), [false; 4]);
    for (step, lines) in [
        (0.7, [true, false, false, false]),
        (0.4, [true, true, false, false]),
        (0.4, [true, true, true, false]),
        (0.4, [true, true, true, true]),
    ] {
        let pictures = wakes(&mut rt, step);
        assert!(pictures >= 20, "{pictures} in {step} seconds");
        assert_eq!(lit(&rt), lines);
        assert!(heard::audit(&rt).is_empty());
    }
    assert!(element(&rt, "first-run").is_some());
    wakes(&mut rt, 0.4);
    assert!(element(&rt, "first-run").is_none(), "it is over");
    // The screen stays until the engine is there, and nothing moves on it.
    assert!(rt.find("cancel-startup").is_some());
    assert_eq!(lit(&rt), [true; 4]);
    let idle = wakes(&mut rt, 2.);
    assert!(idle <= 6, "{idle} frames in two seconds without a picture");
}

/// The engine can be there first. It waits for nothing, and nor does the user.
#[test]
fn any_key_or_press_ends_the_first_start_at_once() {
    fn ready(s: &mut State) {
        s.begin_first_run();
        s.open_unasked(Dialog::Devices);
    }
    for by in ["key", "press", "nothing"] {
        let mut rt = boot(VIEWS[0], ready);
        rt.frame(0.1);
        assert!(element(&rt, "first-run").is_some());
        assert!(element(&rt, "dialog-Devices").is_none());
        match by {
            "key" => stroke(&mut rt, Key::Escape),
            "press" => click(&mut rt, (300., 300.)),
            _ => {
                wakes(&mut rt, LENGTH as f64 + 0.1);
            }
        }
        rt.frame(0.016);
        assert!(element(&rt, "first-run").is_none(), "{by}");
        // The key did nothing else, and the devices are there to be read.
        assert_eq!(rt.state.dialog, Dialog::Devices, "{by}");
        let at = rt.find("offline").unwrap();
        click(&mut rt, at);
        assert_eq!(rt.state.dialog, Dialog::Devices, "{by}");
        rt.frame(0.6);
        click(&mut rt, at);
        assert_eq!(rt.state.dialog, Dialog::None, "{by}");
    }
}

#[test]
fn nothing_of_the_first_start_moves_where_nothing_else_would() {
    let still: [(&str, fn(&mut State), bool); 2] = [
        (
            "cables",
            |s| {
                first(s);
                s.settings.preferences.native.still_cables = true;
            },
            false,
        ),
        ("system", first, true),
    ];
    for (name, setup, reduced) in still {
        let (w, h) = VIEWS[0].0;
        let mut rt = asked(|_| (), (w, h), 100);
        rt.set_system_reduced_motion(reduced);
        rt.set_wall_time(UNIX_EPOCH + Duration::from_secs(1_000_000));
        rt.update(move |s, _| setup(s));
        rt.frame(0.);
        assert!(element(&rt, "first-run").is_none(), "{name}");
        // All of it is there at once.
        let all = rt.elements();
        let line = all
            .iter()
            .find(|e| e.text.as_deref() == Some("› first run"));
        assert_eq!(line.unwrap().opacity, 1., "{name}");
        assert!(wakes(&mut rt, 2.) <= 6, "{name}");
        // And the window that comes after it is not held up.
        rt.update(|s, _| s.opening = None);
        rt.frame(0.016);
        assert!(element(&rt, "patchtray").is_some(), "{name}");
    }
}

/// Windows can turn its animations on at any time, and so can the user. The first
/// start is over by then, and its screen would cover a live window.
#[test]
fn a_first_start_that_was_skipped_never_comes_later() {
    for (name, reduced) in [("system", true), ("cables", false)] {
        // With the engine there at once, and with a screen that waits for it.
        for waits in [false, true] {
            let at = format!("{name}, waits {waits}");
            let mut rt = asked(|_| (), VIEWS[0].0, 100);
            rt.set_system_reduced_motion(reduced);
            rt.set_wall_time(UNIX_EPOCH + Duration::from_secs(1_000_000));
            rt.update(move |s, _| {
                open_scene(s, "editor");
                s.settings.preferences.native.still_cables = !reduced;
                if waits {
                    starting(s);
                }
                s.begin_first_run();
            });
            rt.frame(0.);
            assert!(element(&rt, "first-run").is_none(), "{at}");
            rt.frame(60.);
            rt.set_system_reduced_motion(false);
            rt.update(|s, _| s.settings.preferences.native.still_cables = false);
            for _ in 0..20 {
                rt.frame(0.016);
                assert!(element(&rt, "first-run").is_none(), "{at}: it plays");
                assert_eq!(rt.find("run").is_some(), !waits, "{at}: the audio button");
            }
            rt.update(|s, _| s.opening = None);
            for _ in 0..20 {
                rt.frame(0.016);
                assert!(element(&rt, "first-run").is_none(), "{at}: it plays");
                assert!(rt.find("run").is_some(), "{at}: no audio button");
            }
            // It still is the first start, for what that says elsewhere.
            assert!(rt.state.first_run.here, "{at}");
        }
    }
}

#[test]
fn a_later_start_shows_no_sequence() {
    let rt = boot(VIEWS[0], starting);
    assert!(element(&rt, "first-run").is_none());
    let all = rt.elements();
    assert!(all.iter().all(|e| e.text.as_deref() != Some("› first run")));
}
