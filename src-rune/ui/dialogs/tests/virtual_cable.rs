//! A virtual cable in the dialogs: how each end is marked, which one cannot be chosen
//! and who says why, and that no page has a sentence about it. The scenes
//! `virtual-cable-*` set up what most of them show. The steps for other apps are in
//! `other_apps.rs`.
use super::super::device::tests::{faults, focused, press_at, show, whole, ROOM};
use super::*;
use crate::app::{headphones::Phase, Status};
use crate::devices::{
    fixture::pair,
    virtual_cable::fixture::{catalog, PLAYS, RECORDS},
};
use rune::ElementInfo;

/// What a screen reader and the help of a row say of the ends, each with the name that
/// Windows gives to the other one.
const HEARD: &str = "Other programs hear this as CABLE Output.";
const CARRIES: &str = "Carries the sound that is sent to CABLE Input.";
const PHONES: &str = "Headphones (USB DAC)";
const VIEWS: [(u32, (f32, f32)); 6] = [
    (100, (1280., 768.)),
    (100, (860., 560.)),
    (100, (640., 480.)),
    (100, (533., 400.)),
    (150, (860., 560.)),
    (150, (533., 400.)),
];

fn find(rt: &Runtime<State>, key: &str) -> Option<ElementInfo> {
    let mut all = rt.elements().into_iter();
    all.find(|e| e.key.as_deref() == Some(key) && !e.exiting)
}
/// The words in a row but its name, as the eye gets them: its flags, and the line that
/// an output has while other programs can record it.
fn marks(rt: &Runtime<State>, key: &str) -> Vec<String> {
    let path = format!("{}/", find(rt, key).unwrap().path);
    let all = rt.elements().into_iter();
    let texts = all.filter(|e| e.path.starts_with(&path) && e.opacity > 0.);
    let texts = texts.filter_map(|e| e.text);
    texts
        .skip(1)
        .map(|text| text.replace(['[', ']'], "").trim().to_owned())
        .collect()
}
/// What a row is called, what a screen reader says about it, and whether it can be
/// chosen. The help says the same, and the eye gets no sentence.
#[track_caller]
fn row(rt: &Runtime<State>, key: &str) -> (String, String, bool) {
    let told = heard::hear(rt, key);
    assert_eq!(told.kind, "RadioButton");
    assert!(told.focusable, "{key} can be reached to read it");
    let marks = marks(rt, key);
    let sentence = marks.iter().find(|text| text.ends_with('.'));
    assert!(sentence.is_none(), "{key} shows {sentence:?}");
    let help = find(rt, key).unwrap().help.unwrap();
    let free = !is_disabled(rt, key);
    if told.description.is_empty() || told.description == told.name {
        return (told.name, String::new(), free);
    }
    assert!(help.ends_with(&told.description), "{key}: {help}");
    (told.name, told.description, free)
}
/// The reason above the answers, once a row that cannot be chosen was pressed.
fn reason(rt: &Runtime<State>) -> Option<String> {
    let strip = find(rt, "device-refused")?;
    let path = format!("{}/", strip.path);
    let mut all = rt.elements().into_iter();
    let words = all.find(|e| {
        e.path.starts_with(&path) && e.text.as_ref().is_some_and(|text| text.ends_with('.'))
    });
    let words = words.expect("the reason");
    assert!(whole(&strip), "{:?} of {:?}", strip.visible, strip.rect);
    words.text
}
fn is_disabled(rt: &Runtime<State>, key: &str) -> bool {
    let nodes = &rt.accessibility_tree().nodes;
    let node = nodes
        .iter()
        .find(|(_, node)| node.author_id() == Some(key))
        .unwrap_or_else(|| panic!("no {key}"));
    node.1.is_disabled()
}
fn enter(rt: &mut Runtime<State>, key: &str) {
    rt.update(|s, tx| s.steady.tab_to(tx, key, true));
    rt.frame(0.016);
    assert_eq!(focused(rt).as_deref(), Some(key));
    stroke(rt, Key::Enter);
    rt.frame(0.016);
}
fn choice(rt: &Runtime<State>) -> [Option<String>; 3] {
    let s = &rt.state;
    let extra = Some(s.headphones.selected.clone());
    [s.picker.input.clone(), s.picker.selected.clone(), extra]
}
/// Clicks the row and presses Enter on it. Nothing is chosen by that, and each time
/// the dialog says why, in the words that the row has for a screen reader.
#[track_caller]
fn takes_no_press(rt: &mut Runtime<State>, key: &str) {
    let before = choice(rt);
    let why = row(rt, key).1;
    assert_eq!(reason(rt), None, "nobody has pressed it");
    rt.frame(0.6);
    let [x, y, w, h] = find(rt, key).unwrap().rect;
    press_at(rt, (x + w * 0.4, y + h / 2.));
    assert_eq!(choice(rt), before, "a click on {key}");
    assert_eq!(reason(rt).as_ref(), Some(&why), "a click on {key}");
    rt.frame(0.6);
    rt.update(|s, _| s.forget_refusal());
    enter(rt, key);
    assert_eq!(choice(rt), before, "Enter on {key}");
    assert_eq!(reason(rt).as_ref(), Some(&why), "Enter on {key}");
}
fn called(name: &str, flag: &str) -> String {
    format!("{name}, {flag}")
}

#[test]
fn each_end_has_a_flag_and_a_sentence_only_for_who_asks() {
    let rt = show("virtual-cable-setup", |_| {}, ROOM);
    // The names are those of Windows, and only the ends have more than that.
    let (input, output) = (called(RECORDS, "cable"), called(PLAYS, "other apps"));
    assert_eq!(row(&rt, "input-2"), (input, CARRIES.into(), true));
    assert_eq!(row(&rt, "output-2"), (output.clone(), HEARD.into(), true));
    assert_eq!(marks(&rt, "input-2"), ["cable", "standby"]);
    assert_eq!(marks(&rt, "output-2"), ["other apps", "standby"]);
    for key in ["input-0", "input-1", "output-0", "output-1"] {
        let (_, words, free) = row(&rt, key);
        assert!(words.is_empty() && free, "{key}: {words}");
    }
    let rt = show("virtual-cable-copy", |_| {}, ROOM);
    assert_eq!(row(&rt, "phones-1"), (output, HEARD.into(), true));
    assert!(row(&rt, "phones-0").1.is_empty());
}

/// What to pick in the other program shows on the output that they hear, and only
/// while that is the chosen one. In every window, and in the list of the extra output.
#[test]
fn the_chosen_output_names_what_other_apps_record() {
    const LINE: &str = "other apps record CABLE Output";
    let has = |rt: &Runtime<State>, key: &str| marks(rt, key).iter().any(|text| text == LINE);
    for view in VIEWS {
        for (scene, key, shows) in [
            ("virtual-cable-setup", "output-2", false),
            ("virtual-cable-output", "output-2", true),
            ("virtual-cable-output", "input-2", false),
            ("virtual-cable-input", "output-2", false),
            ("virtual-cable-alone", "output-2", false),
            ("virtual-cable-copy", "phones-1", true),
            // Blocked, whatever it was chosen for once.
            ("virtual-cable-copy-refused", "phones-1", false),
        ] {
            let rt = show(scene, |_| {}, view);
            assert_eq!(has(&rt, key), shows, "{scene} {key} {view:?}");
        }
        let mut rt = show("virtual-cable-output", |_| {}, view);
        enter(&mut rt, "output-0");
        assert!(!has(&rt, "output-2"), "{view:?}");
        enter(&mut rt, "output-2");
        assert!(has(&rt, "output-2"), "{view:?}");
        rt.update(|_, tx| tx.scroll_into_view("output-2"));
        rt.frame(0.016);
        rt.frame(1.);
        let all = rt.elements();
        let line = all.iter().find(|e| {
            e.text.as_deref() == Some(LINE) && e.opacity > 0. && e.path.contains("output-2")
        });
        let line = line.unwrap();
        assert!(whole(line) && !line.text_cut, "{view:?}: {:?}", line.rect);
    }
}

/// The names are those that Windows gives now, however long somebody has made them. A
/// device that only has the name of an end is not marked.
#[test]
fn a_renamed_end_keeps_its_mark_and_a_namesake_gets_none() {
    let renamed = |s: &mut State| {
        for row in &mut s.picker.catalog.descriptors {
            if row.input_virtual_cable {
                row.input_endpoint_name = Some("Voix pour l’appel".into());
            }
            if row.output_virtual_cable {
                row.output_endpoint_name = Some("Ligne (VB-Audio Virtual Cable)".into());
            } else {
                row.output_endpoint_name = Some(PLAYS.into());
            }
        }
    };
    let rt = show("virtual-cable-output", renamed, ROOM);
    let (name, words, _) = row(&rt, "output-2");
    assert_eq!(name, "Ligne (VB-Audio Virtual Cable), other apps");
    assert_eq!(words, "Other programs hear this as Voix pour l’appel.");
    let line = "other apps record Voix pour l’appel";
    assert!(marks(&rt, "output-2").contains(&line.to_owned()));
    let (name, words, _) = row(&rt, "output-1");
    assert!(name.contains(PLAYS) && words.is_empty(), "{name}: {words}");
    assert!(!name.ends_with("apps"), "{name}");
    let rt = show("virtual-cable-setup", renamed, ROOM);
    let (_, words, _) = row(&rt, "input-2");
    assert_eq!(words, "Carries the sound that is sent to Ligne.");
}

/// Somebody has disabled the other end, or Windows did not show it. Its name is not
/// known then, and nobody can promise that another program hears anything.
#[test]
fn an_end_without_the_other_one_makes_no_promise_anywhere() {
    const UNHEARD: &str =
        "The recording end of this virtual cable was not found. Other programs may not hear it.";
    for view in VIEWS {
        let mut rt = show("virtual-cable-alone", |_| {}, view);
        rt.frame(0.6);
        let name = called(PLAYS, "cable");
        assert_eq!(row(&rt, "output-2"), (name, UNHEARD.into(), true));
        assert_eq!(marks(&rt, "output-2").len(), 2, "{view:?}");
        let all = rt.elements().into_iter().filter_map(|e| e.text);
        let all: Vec<_> = all.chain(heard::names(&rt)).collect();
        for words in ["CABLE Output", "hear this as", "other apps record"] {
            let found = all.iter().find(|text| text.contains(words));
            assert!(found.is_none(), "{view:?}: {found:?}");
        }
    }
    // The same where the route is named, and among the extra outputs.
    let saved = |s: &mut State| {
        s.settings.audio_device = s.picker.config();
        s.dismiss();
    };
    let rt = show("virtual-cable-alone", saved, ROOM);
    assert_eq!(heard::hear(&rt, "devices").description, UNHEARD);
    let alone = |s: &mut State| {
        s.picker.catalog = catalog(&["USB microphone"], &[PHONES, PLAYS], &[["", PLAYS]]);
    };
    let rt = show("virtual-cable-copy", alone, ROOM);
    let name = called(PLAYS, "cable");
    assert_eq!(row(&rt, "phones-0"), (name, UNHEARD.into(), true));
    // And the recording end without the playback one.
    let silent = |s: &mut State| {
        s.picker.catalog = catalog(&["USB microphone", RECORDS], &[PHONES], &[[RECORDS, ""]]);
    };
    let rt = show("virtual-cable-setup", silent, ROOM);
    let words = "The playback end of this virtual cable was not found. It may stay silent.";
    let name = called(RECORDS, "cable");
    assert_eq!(row(&rt, "input-1"), (name, words.into(), true));
}

#[test]
fn the_recording_end_cannot_be_chosen_while_the_output_plays_into_it() {
    let mut rt = show("virtual-cable-output", |_| {}, ROOM);
    let (name, words, free) = row(&rt, "input-2");
    assert_eq!(name, called(RECORDS, "cable"));
    assert_eq!(marks(&rt, "input-2"), ["cable", "unavailable"]);
    assert!(!free);
    assert_eq!(
        words,
        "Carries what your output sends to it, so it would howl. Choose another output first."
    );
    takes_no_press(&mut rt, "input-2");
    // As it says: another output, and it can be chosen.
    enter(&mut rt, "output-0");
    assert_eq!(reason(&rt), None);
    assert_eq!(row(&rt, "input-2").1, CARRIES);
    enter(&mut rt, "input-2");
    assert_eq!(rt.state.picker.input.as_deref(), Some(RECORDS));
}

#[test]
fn the_playback_end_cannot_be_chosen_while_the_input_records_it() {
    let mut rt = show("virtual-cable-input", |_| {}, ROOM);
    let (name, words, free) = row(&rt, "output-2");
    assert_eq!(name, called(PLAYS, "other apps"));
    assert_eq!(marks(&rt, "output-2"), ["other apps", "unavailable"]);
    assert!(!free);
    assert_eq!(
        words,
        "Your input carries what is sent here, so it would howl. Choose another input first."
    );
    takes_no_press(&mut rt, "output-2");
    enter(&mut rt, "input-0");
    assert_eq!(reason(&rt), None);
    assert_eq!(row(&rt, "output-2").1, HEARD);
    enter(&mut rt, "output-2");
    let device = rt.state.picker.device().unwrap();
    assert_eq!(device.output_endpoint_id.as_deref(), Some(PLAYS));
}

#[test]
fn the_extra_output_follows_the_same_rule_in_both_orders() {
    // The input was there first.
    let mut rt = show("virtual-cable-copy-loop", |_| {}, ROOM);
    let (_, words, free) = row(&rt, "phones-1");
    assert!(!free);
    assert_eq!(
        words,
        "Your main input carries what is sent here, so it would howl. Choose another main input first."
    );
    takes_no_press(&mut rt, "phones-1");
    // The copy was.
    let mut rt = show("virtual-cable-copied", |_| {}, ROOM);
    let (_, words, free) = row(&rt, "input-2");
    assert!(!free);
    assert_eq!(
        words,
        "Carries what your extra output sends to it, so it would howl. Stop the extra output first."
    );
    takes_no_press(&mut rt, "input-2");
}

/// Remembered from before, it is still the chosen one, and cannot start.
#[test]
fn a_remembered_extra_output_that_would_howl_says_so_where_it_starts() {
    let rt = show(
        "virtual-cable-copy-loop",
        |s| s.headphones.selected = PLAYS.into(),
        ROOM,
    );
    assert!(!row(&rt, "phones-1").2);
    let note = find(&rt, "phones-note").unwrap();
    assert_eq!(
        note.text.as_deref(),
        Some(
            "Your main input would bring this back and howl. Choose another input or extra output."
        )
    );
    assert!(is_disabled(&rt, "phones-start"));
}

#[test]
fn a_blocked_row_keeps_its_place_and_every_other_row_as_well() {
    let places = |rt: &Runtime<State>| -> Vec<_> {
        let all = rt.elements().into_iter();
        all.filter(|e| e.role == "radio")
            .filter_map(|e| Some((e.key?, e.rect.map(|v| (v * 50.).round()))))
            .collect()
    };
    for view in VIEWS {
        let mut rt = show("virtual-cable-setup", |_| {}, view);
        rt.frame(0.6);
        let before = places(&rt);
        for (input, output) in [
            ("USB microphone", PLAYS),
            (RECORDS, PHONES),
            ("USB microphone", PHONES),
        ] {
            rt.update(move |s, _| s.choose_device(&pair(input, output).catalog_id));
            rt.frame(0.05);
            let chosen = rt.state.picker.device().is_some();
            assert!(chosen, "{input} {output}");
            assert_eq!(places(&rt), before, "{view:?}: {input} {output}");
        }
    }
}

/// The reason takes its room from the page, and the rows stay under the pointer. It
/// goes with the next choice.
#[test]
fn the_reason_moves_no_row_when_it_comes_or_goes() {
    let places = |rt: &Runtime<State>| -> Vec<_> {
        let all = rt.elements().into_iter();
        all.filter(|e| e.role == "radio")
            .filter_map(|e| Some((e.key?, e.rect.map(|v| (v * 50.).round()))))
            .collect()
    };
    for (scene, key, other) in [
        ("virtual-cable-output", "input-2", "input-1"),
        ("virtual-cable-input", "output-2", "output-1"),
        ("virtual-cable-copied", "input-2", "input-1"),
        ("virtual-cable-copy-loop", "phones-1", "phones-0"),
    ] {
        for view in VIEWS {
            let case = format!("{scene} {view:?}");
            let mut rt = show(scene, |_| {}, view);
            // It opens at the chosen device, and that comes first.
            rt.frame(0.6);
            // As the arrow keys bring it into sight.
            rt.update(move |s, tx| s.steady.tab_to(tx, key, true));
            rt.frame(0.016);
            rt.frame(1.);
            rt.frame(1.);
            let before = places(&rt);
            let row = find(&rt, key).unwrap();
            let [x, y, w, h] = row.visible;
            let at = (x + w * 0.4, y + h / 2.);
            let on = super::super::device::tests::under(&rt, at);
            assert_eq!(
                on.as_deref(),
                Some(key),
                "{case}: {:?} {:?}",
                row.rect,
                row.visible
            );
            press_at(&mut rt, at);
            rt.frame(0.6);
            let why = reason(&rt);
            assert!(
                why.as_ref().is_some_and(|why| why.contains("howl")),
                "{case}: {why:?} {:?} {}",
                rt.state.refusal(),
                rt.state.steady.refused()
            );
            assert_eq!(places(&rt), before, "{case}: it came");
            let faults = faults(&rt);
            assert!(faults.is_empty(), "{case}\n{}", faults.join("\n"));
            // By the pointer, wherever the other row is in sight.
            let to = find(&rt, other).unwrap();
            if whole(&to) {
                let [x, y, w, h] = to.rect;
                press_at(&mut rt, (x + w * 0.4, y + h / 2.));
                assert_eq!(places(&rt), before, "{case}: it went");
            } else {
                rt.update(|s, _| s.forget_refusal());
                rt.frame(0.05);
            }
            assert_eq!(reason(&rt), None, "{case}");
        }
    }
}

/// Whatever goes wrong after the press is newer than the reason, takes its place and is
/// told. The reason does not come back when that goes.
#[test]
fn a_failure_takes_the_place_of_the_reason() {
    const FAILED: &str = "The driver did not respond. Reconnect the device and scan again.";
    type Fails = (&'static str, fn(&mut State), &'static str);
    let devices: [Fails; 4] = [
        ("a check", |s| s.check_failed(FAILED), FAILED),
        ("another failure", |s| s.fail(FAILED), FAILED),
        // The words of the catalog, which no function of the app hands on.
        (
            "the picker",
            |s| {
                s.picker.caps = None;
                s.picker.error = Some(FAILED.into());
            },
            FAILED,
        ),
        (
            "a lost device",
            |s| s.session.status = Status::Lost,
            "Audio disconnected. Check the devices and reconnect.",
        ),
    ];
    let copy: [Fails; 2] = [
        ("another failure", |s| s.fail(FAILED), FAILED),
        // As the engine reports it: a failure, and what the copy says itself.
        (
            "the copy",
            |s| {
                let report = &mut s.headphones.report;
                report.status = Phase::Error;
                report.message = "The headphones stopped.".into();
                s.fail("Extra output stopped. The headphones stopped.");
            },
            "The headphones stopped.",
        ),
    ];
    let cases = [
        ("virtual-cable-refused", &devices[..]),
        ("virtual-cable-copy-refused", &copy[..]),
    ];
    for (scene, fails) in cases {
        for &(what, fail, words) in fails {
            for view in [ROOM, VIEWS[5]] {
                let case = format!("{scene} {what} {view:?}");
                let mut rt = show(scene, |_| {}, view);
                rt.frame(0.6);
                assert!(reason(&rt).unwrap().contains("howl"), "{case}");
                let mut said = vec![];
                rt.update(|s, _| {
                    s.announcements.clear();
                    fail(s);
                    said.extend(s.announcements.iter().map(|(text, _)| text.clone()));
                });
                rt.frame(0.6);
                rt.frame(0.6);
                assert_eq!(reason(&rt), None, "{case}");
                let page = rt
                    .elements()
                    .into_iter()
                    .filter(|e| e.path.contains("dialog-") && e.opacity > 0. && e.visible[3] > 0.);
                let mut shown = page.filter_map(|e| e.text);
                assert!(shown.any(|text| text.contains(words)), "{case}");
                // By an announcement, or because it comes up as a live region.
                let said = said.iter().any(|text| text.contains(words));
                let mut all = rt.elements().into_iter();
                let live = all
                    .any(|e| e.role == "status" && e.text.is_some_and(|text| text.contains(words)));
                assert!(said || live, "{case}");
                let faults = faults(&rt);
                assert!(faults.is_empty(), "{case}\n{}", faults.join("\n"));

                rt.update(|s, _| {
                    s.clear_notice();
                    s.picker.error = None;
                    s.headphones.report = Default::default();
                    if s.session.status == Status::Lost {
                        s.session.status = Status::Stopped;
                    }
                });
                rt.frame(0.6);
                assert_eq!(reason(&rt), None, "{case}: it came back");
            }
        }
    }
}

/// What had gone wrong before the press is behind the reason, and is there again with
/// the next choice. The same words once more are something new.
#[test]
fn the_reason_covers_only_what_was_there_before_it() {
    const FAILED: &str = "The driver did not respond. Reconnect the device and scan again.";
    let failed = |rt: &Runtime<State>| find(rt, "devices-error").is_some();
    let earlier = |s: &mut State| {
        s.forget_refusal();
        s.picker.error = Some(FAILED.into());
    };
    let mut rt = show("virtual-cable-refused", earlier, ROOM);
    rt.frame(0.6);
    assert!(failed(&rt) && reason(&rt).is_none());
    rt.update(|s, _| s.refuse(true, RECORDS));
    rt.frame(0.6);
    assert!(!failed(&rt) && reason(&rt).unwrap().contains("howl"));
    rt.update(|s, _| s.forget_refusal());
    rt.frame(0.6);
    assert!(failed(&rt) && reason(&rt).is_none());

    rt.update(|s, _| s.refuse(true, RECORDS));
    rt.frame(0.6);
    assert!(reason(&rt).is_some());
    rt.update(|s, _| s.check_failed(FAILED));
    rt.frame(0.6);
    assert!(failed(&rt) && reason(&rt).is_none());
}

#[test]
fn every_scene_with_a_virtual_cable_is_accessible_and_stays_in_its_dialog() {
    let scenes = crate::scenes::SCENES.iter().map(|(name, _)| *name);
    let scenes: Vec<_> = scenes
        .filter(|name| name.starts_with("virtual-cable-") || name.starts_with("other-apps"))
        .collect();
    assert_eq!(scenes.len(), 18);
    std::thread::scope(|threads| {
        for view in VIEWS {
            let scenes = &scenes;
            threads.spawn(move || {
                for scene in scenes {
                    let mut rt = show(scene, |_| {}, view);
                    rt.frame(0.6);
                    let faults = faults(&rt);
                    assert!(faults.is_empty(), "{scene} {view:?}\n{}", faults.join("\n"));
                }
            });
        }
    });
}

#[test]
fn the_loop_at_a_start_is_explained_with_the_devices_below_it() {
    let mut rt = show("virtual-cable-loop", |_| {}, ROOM);
    let all = rt.elements();
    let words = crate::controls::messages::VIRTUAL_CABLE_LOOP;
    let said = all.iter().find(|e| e.text.as_deref() == Some(words));
    assert!(whole(said.expect("the reason")));
    assert!(!row(&rt, "output-2").2);
    assert!(!rt.state.started());
    // The steps have the way out of it, and say what went wrong as well.
    enter(&mut rt, "other-apps");
    rt.frame(0.6);
    assert_eq!(rt.state.dialog, Dialog::OtherApps);
    let all = rt.elements();
    let said = all.iter().find(|e| e.text.as_deref() == Some(words));
    assert!(whole(said.expect("the reason")));
    enter(&mut rt, "cable-select");
    let device = rt.state.picker.device().unwrap();
    assert_eq!(device.output_endpoint_id.as_deref(), Some(PLAYS));
    assert_ne!(device.input_endpoint_id.as_deref(), Some(RECORDS));
    assert!(rt.state.picker.error.is_none() && !rt.state.started());
}

/// The strip, the question before the audio starts, and the question about the
/// channels all name a route.
#[test]
fn a_route_to_the_cable_says_so_wherever_it_is_named() {
    let sends = |s: &mut State| {
        s.send_to_virtual_cable();
        s.settings.audio_device = s.picker.config();
        s.dismiss();
    };
    let rt = show("virtual-cable-setup", sends, ROOM);
    let told = heard::hear(&rt, "devices");
    assert_eq!(told.name, format!("Devices: USB microphone → {PLAYS}"));
    assert_eq!(told.description, HEARD);
    let tooltip = find(&rt, "devices").unwrap().help.unwrap();
    assert_eq!(tooltip, format!("USB microphone → {PLAYS}. {HEARD}"));

    let asks = |s: &mut State| {
        s.send_to_virtual_cable();
        s.set_device(true);
        assert_eq!(s.dialog, Dialog::Start);
    };
    for view in VIEWS {
        let rt = show("virtual-cable-setup", asks, view);
        let purpose = find(&rt, "route-purpose").unwrap();
        assert_eq!(purpose.text.as_deref(), Some(HEARD));
        assert!(heard::audit(&rt).is_empty());
    }
}

// ---- What the pages do not say ----

/// Every scene. No page has a sentence about a cable: only the flags, one line on the
/// output that others hear, and the button in the head of the outputs. That is there
/// whenever the devices are those of Windows Audio, whatever their state, and nowhere
/// else. The reasons are the exception, once somebody has asked for one.
#[test]
fn no_page_explains_a_cable_and_the_button_is_always_there() {
    let with = std::sync::Mutex::new(vec![]);
    let check = |name: &'static str| {
        let rt = show(name, |_| {}, ROOM);
        let s = &rt.state;
        let windows = s.picker.backend == crate::audio_config::DeviceBackend::WasapiShared;
        let expected = s.dialog == Dialog::Devices && windows;
        let button = find(&rt, "other-apps");
        assert_eq!(button.is_some(), expected, "{name}");
        if let Some(button) = button {
            assert!(whole(&button), "{name}: {:?}", button.visible);
            assert!(!is_disabled(&rt, "other-apps"), "{name}");
            let told = heard::hear(&rt, "other-apps");
            assert_eq!((told.kind, &*told.name), ("Button", "Send to other apps"));
            with.lock().unwrap().push(name);
        }
        // Without a cable nobody hears or finds anything of its ends or of a loop
        // either, in no dialog and by no other way.
        let about = ["virtual-cable-", "other-apps"];
        if !about.iter().any(|with| name.starts_with(with)) {
            let shown = rt.elements().into_iter().flat_map(|e| {
                let help = e.help.unwrap_or_default();
                [e.text.unwrap_or_default(), help]
            });
            let heard = heard::heard(&rt).into_iter();
            let heard = heard.flat_map(|told| [told.name, told.description]);
            let all: Vec<_> = shown.chain(heard).collect();
            for words in [
                "howl",
                "Let other programs",
                "hear this as",
                "Carries the sound",
            ] {
                let found = all.iter().find(|text| text.contains(words));
                assert!(found.is_none(), "{name}: {found:?}");
            }
        }
        // The steps have a test of their own, and these say what was asked for.
        let asked = matches!(s.dialog, Dialog::Start | Dialog::OtherApps);
        if asked || name.ends_with("refused") {
            return;
        }
        let all = rt.elements().into_iter().filter(|e| e.opacity > 0.);
        let all: Vec<_> = all.filter_map(|e| e.text).collect();
        for words in [
            "Let other programs",
            "Discord",
            "virtual cable",
            "hear this as",
            "Carries",
            "howl",
            "Windows defaults selected",
        ] {
            // The extra output is where somebody has asked, and so is the message about a
            // route that cannot start.
            let known = |text: &&String| {
                s.dialog != Dialog::Headphones && s.picker.error.as_ref() != Some(*text)
            };
            let found = all.iter().filter(known).find(|text| text.contains(words));
            assert!(found.is_none(), "{name}: {found:?}");
        }
    };
    let scenes: Vec<_> = crate::scenes::SCENES
        .iter()
        .map(|(name, _)| *name)
        .collect();
    std::thread::scope(|threads| {
        for scenes in scenes.chunks(24) {
            let check = &check;
            threads.spawn(move || scenes.iter().for_each(|name| check(name)));
        }
    });
    let with = with.into_inner().unwrap();
    for name in [
        "setup",
        "setup-scanning",
        "setup-empty",
        "setup-error",
        "devices",
        "devices-scanning",
        "devices-empty",
        "devices-error",
        "studio",
        "virtual-cable-setup",
        "virtual-cable-output",
        "virtual-cable-alone",
        "virtual-cable-copied",
    ] {
        assert!(with.contains(&name), "{name} is not among {with:?}");
    }
    for name in ["setup-asio", "devices-asio", "editor", "headphones"] {
        assert!(scenes.contains(&name), "{name}");
        assert!(!with.contains(&name), "{name}");
    }
}
