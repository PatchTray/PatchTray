//! What the card never covers, what takes its place where it has none, and that no key
//! that was on its way to the guide or its offer does anything else.
use super::*;

const LEVELS: &str = "The levels could not be restored.";

/// What is larger than a card, so that there would be no place beside it.
const AREAS: [&str; 1] = ["board"];
/// The control that has the keyboard, but for one that is on the card or an area.
pub(super) fn under_the_keys(rt: &Runtime<State>) -> Option<ElementInfo> {
    let on = rt.elements().into_iter().find(|e| e.focused)?;
    let area = AREAS.contains(&on.key.as_deref().unwrap_or_default());
    (!area && !on.path.contains(CARD)).then_some(on)
}
/// Everything that Tab comes to, once round the window with the guide on it, and what
/// `check` finds wrong there: in the first frame after the key, and when all is at rest.
/// Says how many stops there are.
fn all_that_tab_finds(
    rt: &mut Runtime<State>,
    case: &str,
    mut check: impl FnMut(&Runtime<State>, &str),
) -> usize {
    let mut first = None;
    for stops in 0..150 {
        for wait in [0., 0.4] {
            if wait > 0. {
                settle(rt);
            } else {
                tab(rt);
            }
            let on = rt.elements().into_iter().find(|e| e.focused);
            let on = on.unwrap_or_else(|| panic!("{case}: nothing has the keyboard at {stops}"));
            if wait == 0. && first.as_ref() == Some(&on.path) {
                return stops;
            }
            first.get_or_insert(on.path);
            check(rt, &on.key.unwrap_or_default());
        }
    }
    panic!("{case}: Tab does not come round");
}

/// Neither its target, nor a message with its answer, nor what has the keyboard. Where
/// there is no such place it is not there at all, and the strip says where the guide is.
#[test]
fn the_card_covers_nothing_that_somebody_needs() {
    type Message = fn(&mut State);
    const MESSAGES: [(&str, Message); 3] = [
        ("nothing", State::clear_notice),
        ("a notice", |s| s.notice("Audio is running.")),
        ("an error", |s| s.fail(LEVELS)),
    ];
    let through = |scene: &str, size: (f32, f32)| {
        let mut away = 0;
        for (message, change) in MESSAGES {
            let mut rt = driver(scene, size);
            rt.update(move |s, _| change(s));
            settle(&mut rt);
            let case = format!("{scene} {size:?} {message}");
            let stops = all_that_tab_finds(&mut rt, &case, |rt, key| {
                let case = format!("{case}, on {key}");
                let Some(card) = find(rt, CARD) else {
                    away += 1;
                    // Nothing of it is left on the window, and the strip has it.
                    assert!(find(rt, FRAME).is_none(), "{case}");
                    assert!(
                        !key.starts_with("guide-") || INSTEAD.contains(&key),
                        "{case}"
                    );
                    let there = INSTEAD.iter().filter_map(|key| find(rt, key));
                    let there: Vec<_> = there.filter(whole).filter_map(|e| e.key).collect();
                    let menu = there == ["guide-menu"];
                    assert!(menu || there == INSTEAD[1..], "{case}: {there:?}");
                    return;
                };
                assert!(whole(&card), "{case}");
                if let Some(notice) = find(rt, "notice") {
                    assert!(!overlaps(card.rect, notice.rect), "{case}");
                }
                // Tab scrolls a low window, and the card says so if its target is gone.
                let frame = find(rt, FRAME);
                let all = rt.elements();
                let gone = all.iter().any(|e| e.text.as_deref() == Some(MISSING));
                assert_eq!(frame.is_none(), gone, "{case}");
                assert!(!gone || size.1 < 300., "{case}");
                assert!(
                    !frame.is_some_and(|frame| overlaps(card.rect, frame.rect)),
                    "{case}"
                );
                if let Some(on) = under_the_keys(rt) {
                    assert!(!overlaps(card.rect, on.visible), "{case}: {on:?}");
                }
            });
            assert!(stops > 20, "{case}: only {stops} stops");
            if message == "an error" {
                assert!(whole(&get(&rt, "dismiss-notice")), "{scene} {size:?}");
            }
        }
        away
    };
    let away = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|threads| {
        for scene in STEPS {
            let (away, through) = (&away, &through);
            threads.spawn(move || {
                for size in [SIZES[1], SIZES[4], SIZES[5], SIZES[7]] {
                    let gone = through(scene, size);
                    assert!(gone == 0 || size.0 < 600., "{scene} {size:?}");
                    away.fetch_add(gone, std::sync::atomic::Ordering::Relaxed);
                }
            });
        }
    });
    assert!(away.into_inner() > 0, "the strip never has it alone");
}

/// The offer is taken as it is made: over the message of the start, or over one that says
/// what went wrong with it.
#[test]
fn the_guide_starts_beside_the_message_of_the_start() {
    for size in SIZES {
        for error in [false, true] {
            let mut rt = driver("coach-offer", size);
            if error {
                rt.update(|s, _| s.fail(LEVELS));
                settle(&mut rt);
            }
            click(&mut rt, "guide-run");
            let case = format!("{size:?} {error}");
            assert_eq!(at(&rt), Some(2), "{case}");
            let notice = get(&rt, "notice").rect;
            if let Some(card) = find(&rt, CARD) {
                assert!(!overlaps(card.rect, notice), "{case}");
                let frame = find(&rt, FRAME).unwrap_or_else(|| panic!("{case}: no frame"));
                assert!(!overlaps(card.rect, frame.rect), "{case}");
                // The first effect can be chosen.
                assert!(!overlaps(card.rect, get(&rt, "plugin-0").visible), "{case}");
            } else {
                assert!(size == SIZES[7] || size == SIZES[6], "{case}");
            }
            if error {
                click(&mut rt, "dismiss-notice");
            } else {
                rt.update(|s, _| s.clear_notice());
                settle(&mut rt);
            }
            assert!(find(&rt, "notice").is_none(), "{case}");
            assert!(whole(&get(&rt, CARD)), "{case}: there is room again");
        }
    }
}

/// The smallest window with a message in it and no room for the card.
fn alone() -> Runtime<State> {
    let mut rt = driver("coach-compare", SIZES[7]);
    rt.update(|s, _| s.fail(LEVELS));
    settle(&mut rt);
    rt
}
#[test]
fn without_room_for_the_card_the_strip_has_the_guide() {
    let mut rt = alone();
    let there = |rt: &Runtime<State>| find(rt, CARD).is_some();
    assert!(!there(&rt) && find(&rt, FRAME).is_none());
    assert!(find(&rt, "guide-shade").is_none());
    assert_eq!(instead(&rt), ["guide-menu"]);
    let inside = format!("{}/", get(&rt, "guide-menu").path);
    let mut all = rt.elements().into_iter();
    let text = all.find_map(|e| e.text.filter(|_| e.path.starts_with(&inside)));
    assert_eq!(text.as_deref(), Some("03/05"));
    let name = heard::hear(&rt, "guide-menu").name;
    assert!(name.ends_with("Guide, step 3 of 5: compare"), "{name}");
    let issues_now = issues(&rt);
    assert!(issues_now.is_empty(), "{issues_now:?}");

    // F6 and Tab come round without it, and Tab comes to what the strip has.
    for key in [Key::Function(6), Key::Tab] {
        let mut met = false;
        for _ in 0..60 {
            stroke(&mut rt, key.clone());
            // With the keyboard elsewhere there can be room for it.
            let on = focused(&rt).expect("a stop");
            let own = [WORDS, "guide-exit", "guide-skip"].contains(&&*on);
            assert!(!own || there(&rt), "{key:?} on {on}");
            met |= INSTEAD.contains(&&*on);
        }
        assert!(met || key != Key::Tab);
    }
    // The step is told, and F1 tells it again.
    let mut rt = driver("coach-add", SIZES[7]);
    rt.take_announcements();
    rt.update(|s, _| {
        let voice = s.files.plugins[0].clone();
        s.insert(&voice.path, &voice.name, true);
        s.fail(LEVELS);
    });
    settle(&mut rt);
    assert!(!there(&rt));
    let told = |rt: &mut Runtime<State>| {
        let all = rt.take_announcements().into_iter();
        let mut all = all.filter(|(text, _)| text.starts_with("Guide, step 3 of 5: compare. "));
        all.next().is_some()
    };
    assert_eq!(at(&rt), Some(3));
    assert!(told(&mut rt));
    // The message leaves no row of the library in sight, so its answer comes first.
    let mut rt = driver("coach-add", SIZES[7]);
    rt.update(|s, _| s.fail(LEVELS));
    settle(&mut rt);
    assert!(!there(&rt));
    rt.take_announcements();
    stroke(&mut rt, Key::Function(1));
    assert_eq!(focused(&rt).as_deref(), Some(REST));
    let words = "First choose Dismiss message, in the message below the board. Then choose an \
                 effect in the plug-in library.";
    let all = rt.take_announcements();
    assert!(all.iter().any(|(text, _)| text.contains(words)), "{all:?}");
    let mut rt = alone();
    rt.take_announcements();
    stroke(&mut rt, Key::Function(1));
    assert!(told(&mut rt));
    assert_eq!(focused(&rt).as_deref(), Some(REST));
    // Its answer makes room, and then the card is there with all it has to say.
    click(&mut rt, "dismiss-notice");
    assert!(there(&rt) && find(&rt, FRAME).is_some());
}
/// What the strip has of the guide.
fn instead(rt: &Runtime<State>) -> Vec<String> {
    let there = INSTEAD.iter().filter_map(|key| find(rt, key));
    let there = there.inspect(|e| assert!(whole(e), "{e:?}"));
    there.filter_map(|e| e.key).collect()
}

/// Whatever the strip has to say, somebody can pass the step and leave the guide there
/// while the card is not drawn, with the keys and with a pointer.
#[test]
fn both_ways_on_are_in_the_strip_while_the_card_is_not_drawn() {
    /// A message, and all that the strip has ever to say.
    fn fullest() -> Runtime<State> {
        let mut rt = full("clipped", SIZES[7], false);
        rt.update(|s, _| {
            s.guide.stage = Stage::At(Step::Compare);
            (s.sidebar, s.panel) = (true, Panel::Library);
            s.session.status = Status::Stopping;
            assert!(s.session.stop_unconfirmed() && s.running() && clipped(s));
            assert!(s.updates.has_offer() && !s.insert_warnings.is_empty());
            s.fail(LEVELS);
        });
        settle(&mut rt);
        rt
    }
    /// A window that is as low as one can be, but wide, with a long message.
    fn wide() -> Runtime<State> {
        let mut rt = driver("coach-add", (1000., 267.));
        rt.update(|s, _| s.fail([LEVELS; 8].join(" ")));
        settle(&mut rt);
        rt
    }
    type Window = fn() -> Runtime<State>;
    let windows: [(&str, Window, bool); 3] = [
        ("alone", alone, true),
        ("fullest", fullest, true),
        ("wide", wide, false),
    ];
    let mut cards = 0;
    for (name, window, menu) in windows {
        // There the patch is saved, and the driver of its device has no last step.
        let next = match name {
            "fullest" => Stage::Complete,
            "wide" => Stage::At(Step::Compare),
            _ => Stage::At(Step::Save),
        };
        for (row, button, card, to) in [
            ("menu-skip", "guide-pass", "guide-skip", next),
            ("menu-exit", "guide-leave", "guide-exit", Stage::Away),
        ] {
            for keys in [true, false] {
                let case = format!("{name} {row} {keys}");
                let mut rt = window();
                assert!(find(&rt, CARD).is_none(), "{case}");
                let there = instead(&rt);
                let wanted = if menu { &INSTEAD[..1] } else { &INSTEAD[1..] };
                assert_eq!(there, wanted, "{case}");
                let open = if menu { "guide-menu" } else { button };
                if keys {
                    // Where the keyboard has moved the window there can be room for the
                    // card, which has the same. One of them is always there.
                    let mut on = String::new();
                    for _ in 0..150 {
                        tab(&mut rt);
                        on = focused(&rt).unwrap_or_default();
                        if on == open || on == card {
                            break;
                        }
                        assert!(find(&rt, CARD).is_some() || !instead(&rt).is_empty());
                    }
                    assert!(on == open || on == card, "{case}: {on}");
                    stroke(&mut rt, Key::Enter);
                    if on == card {
                        assert_eq!(rt.state.guide.stage, to, "{case}");
                        cards += 1;
                        continue;
                    }
                } else {
                    click(&mut rt, open);
                }
                if menu {
                    assert!(find(&rt, "menu").is_some(), "{case}");
                    assert_eq!(at(&rt), Some(3), "{case}");
                }
                if menu && keys {
                    let down = usize::from(row == "menu-exit");
                    (0..down).for_each(|_| stroke(&mut rt, Key::Down));
                    assert_eq!(focused(&rt).as_deref(), Some(row), "{case}");
                    stroke(&mut rt, Key::Enter);
                } else if menu {
                    click(&mut rt, row);
                }
                assert_eq!(rt.state.guide.stage, to, "{case}");
                assert!(find(&rt, "menu").is_none(), "{case}");
                if to != Stage::Away {
                    continue;
                }
                // It leaves the keyboard where a press does nothing.
                assert!(rt.state.settings.tutorial.skipped, "{case}");
                assert_eq!(instead(&rt), [""; 0], "{case}");
                if keys {
                    assert_eq!(focused(&rt).as_deref(), Some(REST), "{case}");
                }
            }
        }
    }
    assert!(cards < 4, "the keys never get to the strip");
}

/// A level that was too high, and an Insert that is off.
fn clip(s: &mut State) {
    let peak = serde_json::json!({"channel": 0, "peak": 1.2, "rms": 0.4, "clipped": true});
    let report = serde_json::json!({
        "generation": 1, "inputs": [peak.clone()], "outputs": [peak]
    });
    s.levels.ingest(18, &report.to_string());
}
fn clipped(s: &State) -> bool {
    s.levels.clipped(crate::levels::Direction::Output)
}
fn insert(s: &mut State) {
    s.insert_warnings = vec!["Insert is off".into()];
}
/// In a narrow window a warning takes the place of the offer. The key that somebody has
/// pressed for its answer is not a press on what comes to stand there, however soon it is
/// there. The answer itself still counts while it is on screen.
#[test]
fn a_key_for_the_offer_does_nothing_to_what_takes_its_place() {
    type Change = fn(&mut State);
    let warnings: [(&str, Change); 2] = [("clip", clip), ("insert", insert)];
    let mut gone = 0;
    for (warning, change) in warnings {
        for width in [355.33, 360., 380., 399., 420.] {
            for key in ["guide-run", "guide-dismiss"] {
                for press in [Key::Enter, Key::Text(" ".into())] {
                    for frames in 0..4 {
                        let mut rt = full("clipped", (width, 267.), true);
                        rt.update(|s, _| s.levels.clear_clipped());
                        settle(&mut rt);
                        if find(&rt, key).is_none() {
                            continue;
                        }
                        focus(&mut rt, key);
                        let before = |s: &State| {
                            (
                                s.session.output_gain,
                                s.dialog,
                                s.insert_warnings.len(),
                                clipped(s),
                                s.panel,
                                s.inspector,
                            )
                        };
                        rt.update(move |s, _| change(s));
                        let was = before(&rt.state);
                        for _ in 0..frames {
                            rt.frame(0.016);
                        }
                        stroke(&mut rt, press.clone());
                        let case = format!("{warning} {width} {key} {frames} {press:?}");
                        assert_eq!(before(&rt.state), was, "{case}");
                        if find(&rt, key).is_none() && rt.state.guide.stage == Stage::Offered {
                            gone += 1;
                            assert_eq!(focused(&rt).as_deref(), Some(REST), "{case}");
                            // Tab goes on from there.
                            stroke(&mut rt, Key::Tab);
                            assert_ne!(focused(&rt).as_deref(), Some(REST), "{case}");
                        }
                    }
                }
            }
        }
    }
    assert!(gone > 20, "{gone}");
}

/// Behind a dialog nobody can answer it, so it is told when that closes.
#[test]
fn the_offer_is_told_when_its_answer_can_be_reached() {
    for dialog in [
        Dialog::Preferences,
        Dialog::Devices,
        Dialog::About,
        Dialog::Save,
    ] {
        for size in [SIZES[1], SIZES[7]] {
            let mut rt = driver("coach-start", size);
            rt.update(move |s, _| {
                s.guide = Default::default();
                s.settings.tutorial.guide = mark(true, 0);
                s.settings.setup.completed = true;
                s.open(dialog);
                s.announce_start(Some("Audio is running.".into()));
            });
            settle(&mut rt);
            let case = format!("{dialog:?} {size:?}");
            assert_eq!(rt.state.guide.stage, Stage::Offered, "{case}");
            assert_eq!((rt.state.dialog, told(&mut rt)), (dialog, 0), "{case}");
            rt.update(|s, _| s.dismiss());
            settle(&mut rt);
            assert_eq!(told(&mut rt), 1, "{case}");
            // And only once.
            rt.update(move |s, _| s.open(dialog));
            settle(&mut rt);
            rt.update(|s, _| s.dismiss());
            settle(&mut rt);
            assert_eq!(told(&mut rt), 0, "{case}");
        }
    }
}

/// A menu lies over it as well. Whoever opened one while the first sound was on its way
/// hears of the offer when that is gone, with an answer to it or without.
#[test]
fn the_offer_is_told_when_no_menu_is_over_it() {
    for size in [SIZES[1], SIZES[7]] {
        for how in ["Escape", "a choice", "a press beside it"] {
            let mut rt = driver("coach-start", size);
            rt.update(|s, _| {
                s.guide = Default::default();
                s.settings.tutorial.guide = mark(true, 0);
                s.settings.setup.completed = true;
            });
            settle(&mut rt);
            click(&mut rt, "active-preset");
            assert!(find(&rt, "menu").is_some());
            rt.update(|s, _| s.announce_start(Some("Audio is running.".into())));
            settle(&mut rt);
            let case = format!("{size:?} {how}");
            assert!(find(&rt, "menu").is_some(), "{case}");
            assert_eq!(rt.state.guide.stage, Stage::Offered, "{case}");
            assert_eq!(told(&mut rt), 0, "{case}");
            match how {
                "Escape" => stroke(&mut rt, Key::Escape),
                "a choice" => click(&mut rt, "menu-save-as"),
                _ => {
                    let at = (size.0 - 5., size.1 / 2.);
                    rt.pointer_move(at.0, at.1);
                    rt.pointer_down(at.0, at.1);
                    rt.pointer_up(at.0, at.1);
                    settle(&mut rt);
                }
            }
            assert!(find(&rt, "menu").is_none(), "{case}");
            if how == "a choice" {
                // What was chosen lies over it now.
                assert_eq!(
                    (rt.state.dialog, told(&mut rt)),
                    (Dialog::Save, 0),
                    "{case}"
                );
                stroke(&mut rt, Key::Escape);
            }
            assert_eq!(
                (rt.state.dialog, told(&mut rt)),
                (Dialog::None, 1),
                "{case}"
            );
            // And only once.
            click(&mut rt, "active-preset");
            stroke(&mut rt, Key::Escape);
            assert_eq!(told(&mut rt), 0, "{case}");
        }
    }
}

/// Whatever leaves the strip while it has the keyboard, no other control of the strip has
/// it then. It is where a press does nothing, and Tab goes on from there.
#[test]
fn what_leaves_the_strip_leaves_the_keyboard_to_no_other_control() {
    type Change = fn(&mut Runtime<State>);
    let changes: [(&str, Change); 6] = [
        ("no guide", |rt| rt.update(|s, tx| s.leave_guide(tx))),
        ("nothing to say", |rt| {
            rt.update(|s, _| {
                s.levels.clear_clipped();
                s.insert_warnings.clear();
                s.updates.step = Default::default();
            })
        }),
        ("a warning", |rt| rt.update(|s, _| clip(s))),
        ("the guide", |rt| {
            rt.update(|s, tx| {
                s.leave_guide(tx);
                s.run_guide();
            })
        }),
        ("the least window", |rt| rt.set_viewport(SIZES[7], 1.)),
        ("a wide window", |rt| rt.set_viewport(SIZES[0], 1.)),
    ];
    let gone = std::sync::Mutex::new(std::collections::BTreeSet::new());
    std::thread::scope(|threads| {
        for scene in ["clipped", "coach-offer", "coach-offer-full", "coach-share"] {
            let (gone, changes) = (&gone, &changes);
            threads.spawn(move || {
                for size in [SIZES[1], SIZES[4], SIZES[7]] {
                    let strip = |rt: &Runtime<State>| {
                        let all = rt.elements().into_iter();
                        let all = all.filter(|e| e.focusable && e.path.contains("/status-bar/"));
                        let keys = all.filter_map(|e| e.key).filter(|key| key != REST);
                        keys.collect::<Vec<_>>()
                    };
                    for key in strip(&driver(scene, size)) {
                        for (what, change) in changes {
                            let mut rt = driver(scene, size);
                            focus(&mut rt, &key);
                            change(&mut rt);
                            rt.frame(0.016);
                            rt.frame(0.016);
                            if find(&rt, &key).is_some() {
                                continue;
                            }
                            let case = format!("{scene} {size:?} {key} {what}");
                            assert_eq!(focused(&rt).as_deref(), Some(REST), "{case}");
                            let before = (rt.state.session.output_gain, rt.state.dialog);
                            stroke(&mut rt, Key::Enter);
                            let after = (rt.state.session.output_gain, rt.state.dialog);
                            assert_eq!(before, after, "{case}");
                            gone.lock().unwrap().insert(key.clone());
                        }
                    }
                }
            });
        }
    });
    let gone = gone.into_inner().unwrap();
    let wanted = ["guide-dismiss", "guide-leave", "guide-run", "strip-review"];
    assert!(wanted.iter().all(|key| gone.contains(*key)), "{gone:?}");
}
