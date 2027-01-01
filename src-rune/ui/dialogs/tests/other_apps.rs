//! `system // send to other apps`: the steps in every state of a cable, the way in and
//! out, what the one button does, and that the eye gets no sentence.
use super::super::device::tests::{
    faults, focused, in_reach, numbered, press_at, show, under, whole, ROOM,
};
use super::super::other_apps::ABOUT;
use super::*;
use crate::audio_config::DeviceBackend;
use crate::devices::{
    fixture::pair,
    virtual_cable::fixture::{catalog, PLAYS, RECORDS},
    WindowsPair,
};
use rune::ElementInfo;

const OPENS: &str = "other-apps";
const SELECT: &str = "cable-select";
const RESCAN: &str = "cable-rescan";
const DONE: &str = "cable-done";
const BROWSE: &str = "cable-page";
const HEAR: &str = "cable-hear";
const MIC: &str = "USB microphone";
const PHONES: &str = "Headphones (USB DAC)";
const VIEWS: [(u32, (f32, f32)); 6] = [
    (100, (1280., 768.)),
    (100, (860., 560.)),
    (100, (640., 480.)),
    (100, (533., 400.)),
    (150, (860., 560.)),
    (150, (533., 400.)),
];
const SCENES: [&str; 6] = [
    "other-apps-no-cable",
    "other-apps",
    "other-apps-chosen",
    "other-apps-running",
    "other-apps-heard",
    "other-apps-end-missing",
];

fn find(rt: &Runtime<State>, key: &str) -> Option<ElementInfo> {
    let mut all = rt.elements().into_iter();
    all.find(|e| e.key.as_deref() == Some(key) && !e.exiting)
}
fn rest(rt: &mut Runtime<State>) {
    rt.frame(0.6);
    rt.frame(0.6);
}
fn enter(rt: &mut Runtime<State>, key: &str) {
    rt.update(|s, tx| s.steady.tab_to(tx, key, true));
    rt.frame(0.016);
    assert_eq!(focused(rt).as_deref(), Some(key));
    stroke(rt, Key::Enter);
    rt.frame(0.016);
}
/// Clicks the control, wherever the page has to go for it.
fn press(rt: &mut Runtime<State>, key: &str) -> (f32, f32) {
    let to = key.to_owned();
    rt.update(move |_, tx| tx.scroll_into_view(to));
    rest(rt);
    let at = in_reach(rt, &[key])
        .pop()
        .unwrap_or_else(|| panic!("no {key}"));
    press_at(rt, at.1);
    at.1
}
fn ends(rt: &Runtime<State>) -> [Option<String>; 2] {
    let picker = &rt.state.picker;
    let output = picker.device().and_then(|d| d.output_endpoint_id.clone());
    [picker.input.clone(), output]
}
/// All that a step draws, and whether it is dimmed.
fn step(rt: &Runtime<State>, number: u8) -> (Vec<String>, bool) {
    let step = find(rt, &format!("step-{number}")).unwrap();
    let inside = format!("{}/", step.path);
    let all = rt.elements().into_iter();
    let texts = all.filter(|e| e.path.starts_with(&inside) && e.opacity > 0.);
    (texts.filter_map(|e| e.text).collect(), step.opacity < 1.)
}

// ---- The steps ----

#[test]
fn each_state_has_its_steps_and_no_sentence() {
    type Steps = [(&'static [&'static str], bool); 4];
    // The last one is there from the first look on, and can be done once the cable has
    // what is played.
    const FAINT: (&[&str], bool) = (
        &["04. hear yourself", "Extra output", "[ off ]", "[ open ]"],
        true,
    );
    let states: [(&str, Steps); 6] = [
        (
            "other-apps-no-cable",
            [
                (
                    &[
                        "01. virtual cable",
                        "VB-CABLE by VB-Audio",
                        "[ www.vb-cable.com ↗ ]",
                        "· donationware",
                        "Restart Windows after installing",
                        "[ not found ]",
                        "[ rescan ]",
                    ],
                    false,
                ),
                (&["02. patchtray output", "–"], true),
                (&["03. in the other app", "Microphone", "–"], true),
                FAINT,
            ],
        ),
        (
            "other-apps",
            [
                (
                    &["01. virtual cable", "VB-Audio Virtual Cable", "[ found ]"],
                    false,
                ),
                (&["02. patchtray output", PLAYS, "[ select ]"], false),
                (&["03. in the other app", "Microphone", RECORDS], false),
                FAINT,
            ],
        ),
        (
            "other-apps-chosen",
            [
                (
                    &["01. virtual cable", "VB-Audio Virtual Cable", "[ found ]"],
                    false,
                ),
                (&["02. patchtray output", PLAYS, "[ selected ]"], false),
                (&["03. in the other app", "Microphone", RECORDS], false),
                FAINT,
            ],
        ),
        (
            "other-apps-running",
            [
                (
                    &["01. virtual cable", "VB-Audio Virtual Cable", "[ found ]"],
                    false,
                ),
                (&["02. patchtray output", PLAYS, "[ active ]"], false),
                (&["03. in the other app", "Microphone", RECORDS], false),
                (
                    &["04. hear yourself", "Extra output", "[ off ]", "[ open ]"],
                    false,
                ),
            ],
        ),
        (
            "other-apps-heard",
            [
                (
                    &["01. virtual cable", "VB-Audio Virtual Cable", "[ found ]"],
                    false,
                ),
                (&["02. patchtray output", PLAYS, "[ active ]"], false),
                (&["03. in the other app", "Microphone", RECORDS], false),
                (
                    &[
                        "04. hear yourself",
                        "Extra output",
                        PHONES,
                        "[ on ]",
                        "[ open ]",
                    ],
                    false,
                ),
            ],
        ),
        (
            "other-apps-end-missing",
            [
                (
                    &[
                        "01. virtual cable",
                        "VB-Audio Virtual Cable",
                        "[ recording end missing ]",
                        "[ rescan ]",
                    ],
                    false,
                ),
                (&["02. patchtray output", PLAYS], true),
                (&["03. in the other app", "Microphone", "–"], true),
                FAINT,
            ],
        ),
    ];
    for (scene, steps) in states {
        for view in VIEWS {
            let mut rt = show(scene, |_| {}, view);
            rest(&mut rt);
            let case = format!("{scene} {view:?}");
            for (at, (texts, dim)) in steps.iter().enumerate() {
                let (drawn, faint) = step(&rt, at as u8 + 1);
                // A narrow window has no room for the arrow and the dot.
                let narrow = view.1 .0 * 100. / view.0 as f32 <= 440.;
                let drawn: Vec<_> = drawn
                    .iter()
                    .map(|text| match &**text {
                        "[ www.vb-cable.com ]" if narrow => "[ www.vb-cable.com ↗ ]",
                        "donationware" if narrow => "· donationware",
                        text => text,
                    })
                    .collect();
                assert_eq!(drawn, *texts, "{case}");
                assert_eq!(faint, *dim, "{case}: step {}", at + 1);
            }
            assert_eq!(numbered(&rt).len(), 4, "{case}");
            // Of all that it draws, a sentence would end with this.
            let pane = format!("{}/", find(&rt, "dialog-OtherApps").unwrap().path);
            let all = rt.elements().into_iter();
            let mut texts = all.filter(|e| e.path.starts_with(&pane) && e.opacity > 0.);
            let said = texts.find(|e| e.text.as_ref().is_some_and(|t| t.ends_with('.')));
            assert!(said.is_none(), "{case}: {said:?}");
            let faults = faults(&rt);
            assert!(faults.is_empty(), "{case}\n{}", faults.join("\n"));
        }
    }
}

/// The others: the playback end is missing, nothing but the cable records, and the copy
/// goes there already.
#[test]
fn the_less_usual_states_are_flags_as_well() {
    let silent = |s: &mut State| {
        s.picker.catalog = catalog(&[MIC, RECORDS], &[PHONES], &[[RECORDS, ""]]);
    };
    let rt = show("other-apps", silent, ROOM);
    let (first, _) = step(&rt, 1);
    assert_eq!(first[2..], ["[ playback end missing ]", "[ rescan ]"]);
    assert_eq!(step(&rt, 2).0[1..], ["–"]);
    let (third, dim) = step(&rt, 3);
    assert!(third.contains(&RECORDS.to_owned()) && dim);

    let deaf = |s: &mut State| {
        s.picker.catalog = catalog(&[RECORDS], &[PHONES, PLAYS], &[[RECORDS, PLAYS]]);
        s.picker.input = None;
        s.picker.selected = None;
    };
    let rt = show("other-apps", deaf, ROOM);
    assert_eq!(step(&rt, 1).0[2..], ["[ found ]"]);
    let (second, dim) = step(&rt, 2);
    assert_eq!(second[1..], [PLAYS, "[ no input ]"]);
    assert!(dim && find(&rt, SELECT).is_none());

    let rt = show("virtual-cable-copied", State::open_other_apps, ROOM);
    let (second, dim) = step(&rt, 2);
    assert_eq!(second[1..], [PLAYS, "[ on extra output ]", "[ open ]"]);
    assert!(!dim && find(&rt, SELECT).is_none());
    // The headphones are the main output then, and play all the time.
    let (last, dim) = step(&rt, 4);
    assert_eq!(last[1..], ["Main output", PHONES, "[ on ]"]);
    assert!(!dim);

    // A copy that is muted is on, and there is nothing to hear.
    let muted = |s: &mut State| s.headphones.muted = true;
    let rt = show("other-apps-heard", muted, ROOM);
    assert_eq!(step(&rt, 4).0[3..], ["[ muted ]", "[ open ]"]);
}

/// While the extra output is what goes to the cable, the others hear nothing of one that
/// is muted. The step for that says so and leads to it.
#[test]
fn a_muted_copy_into_the_cable_is_said_where_it_goes() {
    for view in VIEWS {
        for muted in [false, true] {
            let copied = move |s: &mut State| {
                s.headphones.muted = muted;
                s.open_other_apps();
            };
            let mut rt = show("virtual-cable-copied", copied, view);
            rest(&mut rt);
            let case = format!("{view:?} {muted}");
            let word = if muted {
                "[ muted ]"
            } else {
                "[ on extra output ]"
            };
            assert_eq!(step(&rt, 2).0[1..], [PLAYS, word, "[ open ]"], "{case}");
            assert_eq!(step(&rt, 4).0[1..], ["Main output", PHONES, "[ on ]"]);
            let faults = faults(&rt);
            assert!(faults.is_empty(), "{case}\n{}", faults.join("\n"));
            press(&mut rt, HEAR);
            rest(&mut rt);
            assert_eq!(rt.state.dialog, Dialog::Headphones, "{case}");
        }
    }
    // The rule about a draft holds here as well.
    let draft = |s: &mut State| {
        s.picker.rate = Some(96000);
        s.open_other_apps();
    };
    let mut rt = show("virtual-cable-copied", draft, ROOM);
    assert_eq!(heard::hear(&rt, HEAR).description, "Apply changes first");
    press(&mut rt, HEAR);
    assert_eq!(rt.state.dialog, Dialog::OtherApps);
}

/// There is one way to the extra output, and it stands where it is without the other end of
/// the cable as well. That end is of the step that names it, and of no other.
#[test]
fn the_way_to_the_extra_output_stays_where_it_is_without_the_other_end() {
    type Change = fn(&mut State);
    let states: [(&str, &str, u8, Change); 5] = [
        ("chosen", "other-apps-chosen", 4, |_| {}),
        ("running", "other-apps-running", 4, |_| {}),
        ("heard", "other-apps-heard", 4, |_| {}),
        ("a copy", "virtual-cable-copied", 2, State::open_other_apps),
        ("a muted copy", "virtual-cable-copied", 2, |s| {
            s.headphones.muted = true;
            s.open_other_apps();
        }),
    ];
    for view in VIEWS {
        for (name, scene, place, change) in states {
            let opens = |rt: &Runtime<State>| {
                let all = rt.elements().into_iter();
                let all = all.filter(|e| e.key.as_deref() == Some(HEAR) && !e.exiting);
                let all = all.map(|e| (e.path.contains(&format!("step-{place}")), e.help));
                all.collect::<Vec<_>>()
            };
            let mut rt = show(scene, change, view);
            rest(&mut rt);
            let case = format!("{name} {view:?}");
            let before = opens(&rt);
            assert!(matches!(before[..], [(true, _)]), "{case}: {before:?}");
            let steps = [2, 4].map(|at| step(&rt, at));
            rt.update(|s, _| {
                s.picker.catalog = catalog(&[MIC], &[PHONES, PLAYS], &[["", PLAYS]]);
            });
            rest(&mut rt);
            assert_eq!(step(&rt, 1).0[2], "[ recording end missing ]", "{case}");
            assert_eq!(opens(&rt), before, "{case}");
            assert_eq!([2, 4].map(|at| step(&rt, at)), steps, "{case}");
            press(&mut rt, HEAR);
            let leads = before[0].1.is_none();
            let to = if leads {
                Dialog::Headphones
            } else {
                Dialog::OtherApps
            };
            assert_eq!(rt.state.dialog, to, "{case}");
        }
    }
}

/// A cable can have two playback ends, and there can be two cables. The steps are about
/// the one that is chosen, and the button chooses the one that its step names.
#[test]
fn the_steps_name_the_end_that_is_chosen() {
    const WIDE: &str = "CABLE In 16ch (VB-Audio Virtual Cable)";
    const OTHER: [&str; 2] = ["CABLE-B Output (Cable B)", "CABLE-B Input (Cable B)"];
    let ends_of = |rt: &Runtime<State>| {
        let [second, third] = [2, 3].map(|n| step(rt, n).0);
        (second[1].clone(), second[2..].to_vec(), third[2].clone())
    };
    let all = |s: &mut State| {
        let ends = [[RECORDS, PLAYS], [RECORDS, WIDE], OTHER];
        s.picker.catalog = catalog(
            &[MIC, RECORDS, OTHER[0]],
            &[PHONES, PLAYS, WIDE, OTHER[1]],
            &ends,
        );
    };
    for (output, records) in [(PLAYS, RECORDS), (WIDE, RECORDS), (OTHER[1], OTHER[0])] {
        for running in [false, true] {
            let chosen = move |s: &mut State| {
                all(s);
                s.choose_device(&pair(MIC, output).catalog_id);
                if running {
                    s.session.device.as_mut().unwrap().output_endpoint_id = Some(output.into());
                }
            };
            let scene = if running {
                "other-apps-running"
            } else {
                "other-apps-chosen"
            };
            let rt = show(scene, chosen, ROOM);
            let word = if running {
                "[ active ]"
            } else {
                "[ selected ]"
            };
            let wanted = (output.to_owned(), vec![word.to_owned()], records.to_owned());
            assert_eq!(ends_of(&rt), wanted, "{scene}");
        }
    }
    let none = move |s: &mut State| {
        all(s);
        s.choose_device(&pair(MIC, PHONES).catalog_id);
    };
    let mut rt = show("other-apps", none, ROOM);
    let (named, ..) = ends_of(&rt);
    press(&mut rt, SELECT);
    assert_eq!(ends(&rt)[1].as_ref(), Some(&named));
    assert_eq!(ends_of(&rt).0, named);
}

/// The button leads to another dialog, and what is chosen and not applied yet would be
/// lost with that. It is always there, and says what it waits for.
#[test]
fn the_extra_output_opens_only_where_no_draft_is_lost() {
    for keys in [false, true] {
        for view in VIEWS {
            let mut rt = show("other-apps-running", |_| {}, view);
            rt.update(|_, tx| tx.scroll_into_view(HEAR));
            rest(&mut rt);
            assert_eq!(heard::hear(&rt, HEAR).name, "Open extra output");
            let saved = rt.state.settings.audio_device.clone();
            if keys {
                enter(&mut rt, HEAR);
            } else {
                press(&mut rt, HEAR);
            }
            rest(&mut rt);
            assert_eq!(rt.state.dialog, Dialog::Headphones, "{view:?}");
            stroke(&mut rt, Key::Escape);
            rest(&mut rt);
            assert_eq!(rt.state.dialog, Dialog::None, "{view:?}");
            assert!(rt.state.running() && rt.state.settings.audio_device == saved);
            // The page of the devices has what runs, as whenever it opens.
            assert_eq!(ends(&rt), [MIC, PLAYS].map(|id| Some(id.into())));
        }
    }
    type Change = fn(&mut State);
    fn instead(s: &mut State, scene: &str) {
        *s = State::default();
        open_scene(s, scene);
    }
    const APPLY: &str = "Apply changes first";
    const START: &str = "Start audio first";
    let changes: [(&str, &str, Change); 10] = [
        ("another input", APPLY, |s| {
            s.choose_device(&pair("Line in (USB Audio)", PLAYS).catalog_id)
        }),
        ("another rate", APPLY, |s| s.picker.rate = Some(96000)),
        ("another buffer", APPLY, |s| s.picker.buffer = Some(64)),
        ("reconnects", APPLY, |s| {
            s.picker.reconnect = !s.picker.reconnect
        }),
        ("stopped", START, State::main_ends),
        ("saved for later", APPLY, |s| {
            let device = s.settings.audio_device.as_mut().unwrap();
            device.output_endpoint_id = Some(PHONES.into());
        }),
        ("chosen", START, |s| instead(s, "other-apps-chosen")),
        ("not chosen", "Select the cable first", |s| {
            instead(s, "other-apps")
        }),
        ("no cable", "Find a cable first", |s| {
            instead(s, "other-apps-no-cable")
        }),
        ("half a cable", "Find a cable first", |s| {
            instead(s, "other-apps-end-missing")
        }),
    ];
    for (name, waits, change) in changes {
        let mut rt = show("other-apps-running", change, ROOM);
        let (last, dim) = step(&rt, 4);
        assert_eq!(last[1..], ["Extra output", "[ off ]", "[ open ]"], "{name}");
        assert!(dim, "{name}");
        let names = heard::names(&rt);
        let said = names.iter().any(|n| n == "Extra output, not available yet");
        assert!(said, "{name}: {names:?}");
        assert_eq!(
            find(&rt, HEAR).unwrap().help.as_deref(),
            Some(waits),
            "{name}"
        );
        assert_eq!(heard::hear(&rt, HEAR).description, waits, "{name}");
        press(&mut rt, HEAR);
        enter(&mut rt, HEAR);
        assert_eq!(rt.state.dialog, Dialog::OtherApps, "{name}");
    }
    // The format that came of an automatic one is no draft.
    let settled = |s: &mut State| {
        s.session.device.as_mut().unwrap().sample_rate_hz = Some(48000);
    };
    let mut rt = show("other-apps-running", settled, ROOM);
    press(&mut rt, HEAR);
    assert_eq!(rt.state.dialog, Dialog::Headphones);
}

/// By the pointer and by the keys. Nothing opens here: a window without a screen only
/// notes what it would have opened.
#[test]
fn the_address_opens_in_the_browser_or_says_where_to_go() {
    const SITE: &str = "https://www.vb-cable.com";
    let mut plain = show("other-apps", |_| {}, ROOM);
    rest(&mut plain);
    assert!(find(&plain, BROWSE).is_none(), "there is a cable");
    for view in VIEWS {
        let mut rt = show("other-apps-no-cable", |_| {}, view);
        rest(&mut rt);
        let link = find(&rt, BROWSE).unwrap();
        assert_eq!(link.role, "link");
        let name = "Open www.vb-cable.com in your browser";
        assert_eq!(heard::hear(&rt, BROWSE).name, name);
        // The word is on its line, in the smallest window without the dot.
        let mut all = rt.elements().into_iter();
        let price = all.find(|e| {
            e.text
                .as_deref()
                .is_some_and(|t| t.contains("donationware"))
        });
        let [x, y, _, high] = price.expect("the price").rect;
        let [left, top, across, down] = link.rect;
        assert!(x >= left + across && y >= top, "{view:?}");
        assert!(y + high <= top + down, "{view:?}");
        // A double click is one press here, or the browser would have the page twice.
        let at = press(&mut rt, BROWSE);
        press_at(&mut rt, at);
        rest(&mut rt);
        assert_eq!(rt.take_url_requests(), [SITE], "{view:?}");
        // And so is a key that is held.
        enter(&mut rt, BROWSE);
        for _ in 0..3 {
            rt.repeat_key(KeyEvent {
                key: Key::Enter,
                mods: Mods::default(),
            });
            rt.frame(0.03);
        }
        rest(&mut rt);
        assert_eq!(rt.take_url_requests(), [SITE], "{view:?}");
        assert_eq!(rt.state.dialog, Dialog::OtherApps, "{view:?}");
        assert!(!rt.state.error, "{view:?}");

        // A device that is gone has a message as well, and this one is newer.
        rt.update(|s, tx| {
            s.picker.error = Some("Device not found.".into());
            s.browser_failed(SITE, tx);
        });
        rest(&mut rt);
        let error = find(&rt, "dialog-error-text").unwrap();
        let words = format!("Your browser did not open. Visit {SITE} instead.");
        assert_eq!(error.text, Some(words), "{view:?}");
        // What the audit takes for a decoration is the `//` of the address.
        let mut faults = faults(&rt);
        faults.retain(|fault| !(fault.contains(SITE) && fault.contains("has decoration")));
        assert!(faults.is_empty(), "{view:?}\n{}", faults.join("\n"));
    }
}

#[test]
fn a_screen_reader_hears_the_steps_and_what_they_are_for() {
    for scene in SCENES {
        let rt = show(scene, |_| {}, ROOM);
        let all = heard::heard(&rt);
        let dialog = all.iter().find(|node| node.key == "dialog-OtherApps");
        let dialog = dialog.unwrap();
        assert_eq!(
            (dialog.kind, &*dialog.name),
            ("Window", "Send to other apps")
        );
        assert_eq!(dialog.description, ABOUT, "{scene}");
        let titles = all.iter().filter(|node| node.level == Some(2));
        let titles: Vec<_> = titles.map(|node| &*node.name).collect();
        let steps = [
            "Virtual cable",
            "PatchTray output",
            "In the other app",
            "Hear yourself",
        ];
        assert_eq!(titles, steps, "{scene}");
    }
    // The state is told when it changes, and a step that has to wait says so.
    let rt = show("other-apps-end-missing", |_| {}, ROOM);
    let names = heard::names(&rt);
    let says = |words: &str| names.iter().any(|name| name == words);
    assert!(says("Recording end missing"), "{names:?}");
    assert!(says(&format!("{PLAYS}, not available yet")), "{names:?}");
    assert!(says("Not available yet"), "{names:?}");
    let rt = show("other-apps-no-cable", |_| {}, ROOM);
    let names = heard::names(&rt);
    let says = |words: &str| names.iter().any(|name| name == words);
    assert!(says("Donationware"), "{names:?}");
    assert!(says("Restart Windows after installing"), "{names:?}");
}

/// Everything can be read in the least window, by the keys that scroll the steps, and
/// all buttons are reached with Tab.
#[test]
fn all_of_the_steps_can_be_reached_in_every_window() {
    for scene in SCENES {
        for view in VIEWS {
            let case = format!("{scene} {view:?}");
            let mut rt = show(scene, |_| {}, view);
            rest(&mut rt);
            assert_eq!(focused(&rt).as_deref(), Some("dialog-scroll"), "{case}");
            assert!(whole(&find(&rt, DONE).unwrap()), "{case}");
            assert!(whole(&find(&rt, "dismiss").unwrap()), "{case}");
            stroke(&mut rt, Key::End);
            rest(&mut rt);
            let last = rt
                .elements()
                .into_iter()
                .rfind(|e| e.path.contains("/step-4") && e.text.is_some() && e.opacity > 0.);
            let last = last.unwrap();
            assert!(
                whole(&last),
                "{case}: {:?} of {:?}",
                last.visible,
                last.rect
            );
            let mut seen = vec![];
            for _ in 0..8 {
                stroke(&mut rt, Key::Tab);
                rest(&mut rt);
                let on = rt.elements().into_iter().find(|e| e.focused).unwrap();
                let key = on.key.clone().unwrap();
                assert!(key == "dialog-scroll" || whole(&on), "{case}: {key}");
                seen.push(key);
            }
            for key in [BROWSE, SELECT, RESCAN, HEAR, DONE, "dismiss"] {
                let there = find(&rt, key).is_some();
                assert_eq!(seen.iter().any(|on| on == key), there, "{case}: {seen:?}");
            }
        }
    }
}

/// Windows lets somebody call an end what they like.
#[test]
fn long_names_fit_the_steps() {
    const LONG: &str = "The microphone that everybody in the weekly call hears me with";
    const TIGHT: &str = "Loopback_Capture_Endpoint_0123456789_0123456789_0123456789_0123456789";
    for name in [LONG, TIGHT, "通話用の仮想ケーブル入力"] {
        for scene in ["other-apps", "other-apps-chosen"] {
            for view in VIEWS {
                let renamed = move |s: &mut State| {
                    for row in &mut s.picker.catalog.descriptors {
                        if row.input_virtual_cable {
                            row.input_endpoint_name = Some(name.into());
                        }
                        if row.output_virtual_cable {
                            row.output_endpoint_name = Some(name.into());
                        }
                    }
                };
                let rt = show(scene, renamed, view);
                let faults = faults(&rt);
                let case = format!("{name} {scene} {view:?}");
                assert!(faults.is_empty(), "{case}\n{}", faults.join("\n"));
                let all = rt.elements().into_iter();
                let mut names = all.filter(|e| e.text.as_deref() == Some(name));
                assert!(names.all(|e| !e.text_cut), "{case}");
                assert_eq!(step(&rt, 1).0[1], name, "without another name for it");
            }
        }
    }
}

// ---- In and out ----

/// By the button, by the keys and by every way to close a dialog. The page is as it
/// was, and focus is on the button.
#[test]
fn every_way_out_leads_back_to_the_button_with_the_draft_as_it_was() {
    for view in VIEWS {
        for (scene, title) in [
            ("virtual-cable-setup", "Setup"),
            ("virtual-cable-input", "Audio devices"),
            ("setup", "Setup"),
        ] {
            for out in ["Escape", DONE, "dismiss"] {
                let case = format!("{scene} {view:?} {out}");
                let mut rt = show(scene, |_| {}, view);
                rest(&mut rt);
                let before = ends(&rt);
                enter(&mut rt, OPENS);
                rest(&mut rt);
                assert_eq!(rt.state.dialog, Dialog::OtherApps, "{case}");
                if out == "Escape" {
                    stroke(&mut rt, Key::Escape);
                } else {
                    enter(&mut rt, out);
                }
                rest(&mut rt);
                assert_eq!(rt.state.dialog, Dialog::Devices, "{case}");
                let pane = find(&rt, "dialog-Devices").unwrap();
                assert_eq!(pane.label.as_deref(), Some(title), "{case}");
                let on = rt.elements().into_iter().find(|e| e.focused).unwrap();
                assert_eq!(on.key.as_deref(), Some(OPENS), "{case}");
                assert!(whole(&on) && on.focus_visible, "{case}: {:?}", on.visible);
                assert_eq!(ends(&rt), before, "{case}");
                assert!(
                    !rt.state.started() && rt.state.settings.audio_device.is_none()
                        || scene == "virtual-cable-input",
                    "{case}"
                );
                // It is only told once: the next look at the page starts as ever.
                rt.update(|s, _| s.dismiss());
                rest(&mut rt);
                rt.update(|s, _| s.open(Dialog::Devices));
                rest(&mut rt);
                assert_ne!(focused(&rt).as_deref(), Some(OPENS), "{case}");
            }
        }
    }
}
/// What somebody looked for is still in both fields, and the lists show it.
#[test]
fn what_was_typed_is_there_after_the_steps() {
    let long = |s: &mut State| {
        let inputs = [
            MIC, RECORDS, "Line 1", "Line 2", "Line 3", "Line 4", "Line 5",
        ];
        let outputs = [PHONES, PLAYS, "Out 1", "Out 2", "Out 3", "Out 4", "Out 5"];
        s.picker.catalog = catalog(&inputs, &outputs, &[[RECORDS, PLAYS]]);
        s.picker.choose(&pair(MIC, PHONES).catalog_id);
        s.input_search = TextEdit::new("line");
        s.output_search = TextEdit::new("out");
    };
    for view in [ROOM, VIEWS[5]] {
        for out in ["Escape", DONE] {
            let mut rt = show("virtual-cable-setup", long, view);
            rest(&mut rt);
            let rows = |rt: &Runtime<State>| -> Vec<_> {
                let all = rt.elements().into_iter().filter(|e| e.role == "radio");
                all.filter_map(|e| e.label).collect()
            };
            let before = rows(&rt);
            assert!(before.iter().any(|name| name == "Line 3"), "{before:?}");
            enter(&mut rt, OPENS);
            rest(&mut rt);
            if out == "Escape" {
                stroke(&mut rt, Key::Escape);
            } else {
                enter(&mut rt, out);
            }
            rest(&mut rt);
            let s = &rt.state;
            assert_eq!(s.dialog, Dialog::Devices);
            assert_eq!(
                (&*s.input_search.text, &*s.output_search.text),
                ("line", "out")
            );
            assert_eq!(rows(&rt), before, "{view:?} {out}");
            // Whoever closes the page and opens it again starts with whole lists.
            rt.update(|s, _| s.dismiss());
            rest(&mut rt);
            rt.update(|s, _| s.open(Dialog::Devices));
            rest(&mut rt);
            assert_eq!(rt.state.input_search.text, "");
        }
    }
}
/// The setup can be a page of the settings for somebody who came by its tab.
#[test]
fn the_page_of_the_settings_comes_back_as_that() {
    let mut rt = show("preferences", |_| {}, ROOM);
    press(&mut rt, "tab-devices");
    rest(&mut rt);
    let tabs = |rt: &Runtime<State>| find(rt, "settings-tabs").is_some();
    assert!(rt.state.dialog == Dialog::Devices && tabs(&rt));
    enter(&mut rt, OPENS);
    rest(&mut rt);
    assert!(rt.state.dialog == Dialog::OtherApps && !tabs(&rt));
    stroke(&mut rt, Key::Escape);
    rest(&mut rt);
    assert!(rt.state.dialog == Dialog::Devices && tabs(&rt));
}

/// The dialogs come up over each other, and a double click is one press.
#[test]
fn a_double_click_on_the_way_in_or_out_does_nothing_else() {
    for view in VIEWS {
        for scene in ["virtual-cable-setup", "virtual-cable-input"] {
            let case = format!("{scene} {view:?}");
            let mut rt = show(scene, |_| {}, view);
            let before = ends(&rt);
            let at = press(&mut rt, OPENS);
            assert_eq!(rt.state.dialog, Dialog::OtherApps, "{case}");
            press_at(&mut rt, at);
            let on = (rt.state.dialog, ends(&rt));
            assert_eq!(on, (Dialog::OtherApps, before.clone()), "{case}");
            rest(&mut rt);
            for out in [DONE, "dismiss"] {
                rt.update(|s, _| {
                    if s.dialog == Dialog::Devices {
                        s.open_other_apps();
                    }
                });
                let at = press(&mut rt, out);
                assert_eq!(rt.state.dialog, Dialog::Devices, "{case} {out}");
                let below = under(&rt, at);
                press_at(&mut rt, at);
                let on = (rt.state.dialog, ends(&rt));
                assert_eq!(on, (Dialog::Devices, before.clone()), "{case} {below:?}");
                assert!(!rt.state.started());
                rest(&mut rt);
            }
        }
    }
}

// ---- What the buttons do ----

/// By the pointer and by the keys, in every window. It fills in the draft and starts
/// nothing, and the devices have it as their output then.
#[test]
fn one_press_selects_the_cable_and_starts_nothing() {
    for view in VIEWS {
        for keys in [false, true] {
            let case = format!("{view:?}, keys {keys}");
            let mut rt = show("other-apps", |_| {}, view);
            rest(&mut rt);
            rt.take_announcements();
            let told = heard::hear(&rt, SELECT);
            assert_eq!(told.name, format!("Select {PLAYS}"));
            let help = format!("Select {PLAYS} as the output. This does not start audio.");
            assert_eq!(told.description, help);
            assert_eq!(find(&rt, SELECT).unwrap().help, Some(help));
            if keys {
                enter(&mut rt, SELECT);
                rest(&mut rt);
                assert_eq!(focused(&rt).as_deref(), Some(DONE), "{case}");
                assert!(whole(&find(&rt, DONE).unwrap()), "{case}");
            } else {
                let at = press(&mut rt, SELECT);
                press_at(&mut rt, at);
                assert_eq!(rt.state.dialog, Dialog::OtherApps, "{case}: a double click");
            }
            assert_eq!(ends(&rt), [MIC, PLAYS].map(|id| Some(id.into())), "{case}");
            assert_eq!(step(&rt, 2).0[2..], ["[ selected ]"], "{case}");
            assert!(find(&rt, SELECT).is_none(), "{case}");
            // What comes next is in the other program: the name to choose there is in
            // sight, and is said.
            let next = find(&rt, "step-3").unwrap();
            let name = format!("{}/", next.path);
            let mut all = rt.elements().into_iter();
            let name =
                all.find(|e| e.path.starts_with(&name) && e.text.as_deref() == Some(RECORDS));
            assert!(whole(&next) && whole(&name.unwrap()), "{case}: {next:?}");
            let told = rt.take_announcements();
            let words = format!("In the other app, choose {RECORDS} as the microphone.");
            let count = told.iter().filter(|(text, _)| *text == words).count();
            assert_eq!(count, 1, "{case}: {told:?}");
            let s = &rt.state;
            assert!(!s.started() && s.settings.audio_device.is_none(), "{case}");
            stroke(&mut rt, Key::Escape);
            rest(&mut rt);
            let row = heard::hear(&rt, "output-2");
            assert!(row.name.starts_with(PLAYS), "{case}");
            let chosen = rt.state.setup_chosen.clone();
            assert!(chosen.iter().all(Option::is_some), "{case}: {chosen:?}");
        }
    }
}

/// The route cannot have the recording end as its input. Where that is the chosen one,
/// the help says which input it takes instead, and it takes that one.
#[test]
fn it_never_leaves_the_cable_as_the_input() {
    type Change = fn(&mut State);
    let cases: [(&str, Change); 4] = [
        ("virtual-cable-input", |_| {}),
        ("virtual-cable-input", |s| s.picker.defaults = None),
        ("virtual-cable-input", |s| {
            s.picker.defaults = Some(WindowsPair {
                input: RECORDS.into(),
                output: PHONES.into(),
            });
        }),
        ("virtual-cable-loop", |_| {}),
    ];
    for (at, (scene, change)) in cases.into_iter().enumerate() {
        for view in [VIEWS[0], VIEWS[5]] {
            let case = format!("{scene} {at} {view:?}");
            let mut rt = show(scene, change, view);
            rest(&mut rt);
            assert_eq!(rt.state.picker.input.as_deref(), Some(RECORDS), "{case}");
            enter(&mut rt, OPENS);
            rest(&mut rt);
            assert_eq!(
                heard::hear(&rt, SELECT).description,
                format!(
                    "Select {PLAYS} as the output and {MIC} as the input. This does not start audio."
                ),
                "{case}"
            );
            enter(&mut rt, SELECT);
            rest(&mut rt);
            assert_eq!(ends(&rt), [MIC, PLAYS].map(|id| Some(id.into())), "{case}");
            assert!(!rt.state.started(), "{case}");
        }
    }
}

/// The steps are there without a cable, so a scan is what brings one. It ends in the
/// same dialog, and the step says what it has found.
#[test]
fn a_scan_that_finds_a_cable_goes_on_with_the_next_step() {
    for view in [VIEWS[0], VIEWS[5]] {
        let mut rt = show("other-apps-no-cable", |_| {}, view);
        rest(&mut rt);
        assert!(!heard::hear(&rt, RESCAN).name.is_empty());
        rt.update(|s, tx| s.steady.tab_to(tx, RESCAN, true));
        rt.frame(0.016);
        rt.update(|s, _| s.picker.scanning = true);
        rest(&mut rt);
        assert_eq!(step(&rt, 1).0[5], "[ scanning… ]", "{view:?}");
        assert_eq!(focused(&rt).as_deref(), Some(RESCAN), "{view:?}");
        rt.update(|s, _| {
            s.picker.scanning = false;
            s.picker.catalog = catalog(&[MIC, RECORDS], &[PHONES, PLAYS], &[[RECORDS, PLAYS]]);
            s.choose_device(&pair(MIC, PHONES).catalog_id);
        });
        rest(&mut rt);
        assert_eq!(rt.state.dialog, Dialog::OtherApps, "{view:?}");
        assert_eq!(step(&rt, 1).0[2..], ["[ found ]"], "{view:?}");
        assert!(find(&rt, SELECT).is_some() && find(&rt, RESCAN).is_none());
        assert_eq!(focused(&rt).as_deref(), Some(DONE), "{view:?}");
    }
}

/// A scan ends by itself, and what it brings can come up under a pointer that rests. A
/// press right after that was meant for what was there before.
#[test]
fn what_a_scan_brings_or_takes_gets_no_press_at_once() {
    fn finds(rt: &mut Runtime<State>, cable: bool) {
        let brings = move |s: &mut State| {
            let revision = s.picker.catalog.revision;
            s.picker.catalog = if cable {
                catalog(&[MIC, RECORDS], &[PHONES, PLAYS], &[[RECORDS, PLAYS]])
            } else {
                catalog(&[MIC], &[PHONES], &[])
            };
            s.picker.catalog.revision = revision;
            s.choose_device(&pair(MIC, PHONES).catalog_id);
        };
        rt.update(move |s, tx| s.comes(tx, brings));
        rt.frame(0.016);
    }
    let shown = |view| {
        let mut rt = show("other-apps-no-cable", |_| {}, view);
        rest(&mut rt);
        rt
    };
    let mut came = 0;
    for view in VIEWS {
        let case = format!("{view:?}");
        // Where the button comes up, in a window that is the same until then.
        let mut twin = shown(view);
        finds(&mut twin, true);
        let Some((_, at)) = in_reach(&twin, &[SELECT]).pop() else {
            continue;
        };
        came += 1;
        let mut rt = shown(view);
        rt.pointer_move(at.0, at.1);
        rest(&mut rt);
        finds(&mut rt, true);
        let before = ends(&rt);
        assert_eq!(under(&rt, at).as_deref(), Some(SELECT), "{case}");
        press_at(&mut rt, at);
        assert_eq!(ends(&rt), before, "{case}: a press right after it came");
        rt.frame(0.7);
        rt.frame(0.1);
        press_at(&mut rt, at);
        let output = ends(&rt)[1].clone();
        assert_eq!(
            output.as_deref(),
            Some(PLAYS),
            "{case}: a press that was meant"
        );

        // It goes the same way, and what has its place then takes none either.
        let mut rt = shown(view);
        finds(&mut rt, true);
        rt.pointer_move(at.0, at.1);
        rest(&mut rt);
        finds(&mut rt, false);
        assert!(find(&rt, SELECT).is_none(), "{case}");
        let before = (ends(&rt), rt.state.dialog, rt.state.picker.scanning);
        press_at(&mut rt, at);
        let after = (ends(&rt), rt.state.dialog, rt.state.picker.scanning);
        assert_eq!(after, before, "{case}: a press right after it went");
    }
    assert!(came >= 3, "the button came up in sight only {came} times");
}

/// Other audio systems do not have the way in, whatever is in them.
#[test]
fn only_windows_audio_has_the_button() {
    for tab in [false, true] {
        for backend in crate::devices::MODES {
            let change = move |s: &mut State| {
                s.settings.setup.completed = tab;
                s.picker.set_mode(backend);
            };
            let rt = show("virtual-cable-setup", change, ROOM);
            let there = find(&rt, OPENS).is_some();
            assert_eq!(there, backend == DeviceBackend::WasapiShared, "{backend:?}");
        }
    }
}
