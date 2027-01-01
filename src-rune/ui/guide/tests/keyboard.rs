//! The card and the keyboard: it never lies over what has that, does not come and go while
//! somebody walks through a part of the window, and moves only to get out of the way.
use super::*;

/// The parts of the window that somebody walks through with Tab.
const PARTS: [&str; 7] = [
    "title-bar",
    "commands",
    "sidebar-",
    "board",
    "inspector",
    "notice",
    "status-bar",
];
fn part(path: &str) -> &'static str {
    let mut keys = path.split('/');
    let part = keys.find_map(|key| PARTS.into_iter().find(|part| key.starts_with(part)));
    part.unwrap_or_else(|| panic!("{path} is in no part"))
}

/// Where the keyboard is at one stop of Tab, and what the window has then.
struct Stop {
    key: String,
    path: String,
    /// What can be seen of the control.
    seen: Rect,
    card: Option<Rect>,
    frame: Option<Rect>,
    /// What the card reads. With another line in it, it has another size as well.
    reads: Vec<String>,
}
/// Once round the window with Tab, as each stop is in its first frame.
fn round(rt: &mut Runtime<State>) -> Vec<Stop> {
    let mut stops: Vec<Stop> = Vec::new();
    for _ in 0..150 {
        tab(rt);
        let on = rt.elements().into_iter().find(|e| e.focused);
        let on = on.expect("something has the keyboard");
        if stops.first().is_some_and(|first| first.path == on.path) {
            return stops;
        }
        let card = find(rt, CARD).map(|e| e.rect);
        stops.push(Stop {
            key: on.key.unwrap_or_default(),
            path: on.path,
            seen: on.visible,
            card,
            frame: find(rt, FRAME).map(|e| e.rect),
            reads: card.map_or_else(Vec::new, |_| follows::reads(rt)),
        });
    }
    panic!("Tab does not come round");
}

/// It leaves a part of the window to the keyboard once, and is back when that has left it.
/// On its way from one place to another it always gets out of the way of something.
#[test]
fn the_card_only_moves_to_get_out_of_the_way() {
    let mut faults = vec![];
    let mut left = 0;
    for scene in STEPS {
        for size in SIZES {
            let mut rt = driver(scene, size);
            let stops = round(&mut rt);
            for pair in stops.windows(2) {
                let [was, now] = pair else { unreachable!() };
                let case = format!("{scene} {size:?} {} to {}", was.key, now.key);
                if now.path.contains(CARD) || was.path.contains(CARD) {
                    continue;
                }
                let same = part(&was.path) == part(&now.path);
                left += usize::from(was.card.is_some() && now.card.is_none());
                if same && was.card.is_none() && now.card.is_some() {
                    faults.push(format!("{case}: it comes back"));
                }
                let (Some(a), Some(b)) = (was.card, now.card) else {
                    continue;
                };
                let still = was.frame == now.frame && was.reads == now.reads;
                let had_to = overlaps(a, around(now.seen, AIR));
                let was_in_the_way = overlaps(b, around(was.seen, AIR));
                if a != b && still && !had_to && !was_in_the_way {
                    faults.push(format!("{case}: from {a:?} to {b:?}"));
                }
            }
        }
    }
    assert!(faults.is_empty(), "{}\n{}", faults.len(), faults.join("\n"));
    assert!(left > 2, "it never gives way: {left}");
}

/// A key that goes on without Tab.
fn strike(rt: &mut Runtime<State>, key: Key, shift: bool) {
    let mods = Mods {
        shift,
        ..Mods::default()
    };
    rt.key(KeyEvent { key, mods });
    rt.frame(0.016);
}
/// Not in the first frame after it either: Tab is in `clear`.
#[test]
fn no_key_brings_the_keyboard_under_the_card() {
    let mut met = std::collections::BTreeSet::new();
    for scene in STEPS {
        for size in SIZES {
            let mut rt = driver(scene, size);
            let mut look = |rt: &Runtime<State>, by: &str| {
                let on = rt.elements().into_iter().find(|e| e.focused);
                let on = on.unwrap_or_else(|| panic!("{scene} {size:?} {by}: nothing"));
                met.insert(on.key.unwrap_or_default());
                // A menu that the key has opened lies over all of it.
                let on = clear::under_the_keys(rt).filter(|_| find(rt, "menu").is_none());
                let Some(on) = on else {
                    return;
                };
                let card = find(rt, CARD).map(|card| card.rect);
                assert!(
                    !card.is_some_and(|card| overlaps(card, on.visible)),
                    "{scene} {size:?} {by}: {card:?} is over {:?} at {:?} of {:?}, {:?} {}",
                    on.key,
                    on.visible,
                    on.rect,
                    rt.state.guide.shown.focus,
                    rt.state.nothing_over()
                );
            };
            for _ in 0..9 {
                strike(&mut rt, Key::Function(6), false);
                look(&rt, "F6");
                for key in [Key::Down, Key::End, Key::Right, Key::Home] {
                    let by = format!("{key:?} after F6");
                    strike(&mut rt, key, false);
                    look(&rt, &by);
                    if find(&rt, "menu").is_some() {
                        strike(&mut rt, Key::Escape, false);
                    }
                }
            }
            for _ in 0..70 {
                strike(&mut rt, Key::Tab, true);
                look(&rt, "Shift+Tab");
            }
        }
    }
    assert!(met.len() > 40, "{met:?}");
}

/// The first stop of Tab at which the card has given way to the keyboard.
fn given_way(scene: &str, size: (f32, f32)) -> Runtime<State> {
    let mut rt = driver(scene, size);
    for _ in 0..150 {
        tab(&mut rt);
        if find(&rt, CARD).is_none() {
            assert_eq!(rt.state.guide.shown.away.get(), Away::ForKeys);
            return rt;
        }
    }
    panic!("it never gives way in {scene} {size:?}");
}
/// The card is back as soon as the keyboard has left that part of the window, and with the
/// next step. A dialog or a menu that was over the window changes nothing in that.
#[test]
fn a_card_that_gave_way_comes_back() {
    let place = |rt: &Runtime<State>| {
        let on = rt.elements().into_iter().find(|e| e.focused);
        part(&on.expect("a stop").path)
    };
    for scene in ["coach-compare", "coach-save", "coach-share"] {
        let size = SIZES[7];
        let mut rt = given_way(scene, size);
        let from = place(&rt);
        // The strip has the guide by itself, and that is no part of the way: whoever is
        // there finds it until they go on.
        let mut stops = 0;
        while place(&rt) == from {
            assert!(find(&rt, CARD).is_none(), "{scene}, {stops}");
            assert!(find(&rt, "guide-menu").is_some(), "{scene}, {stops}");
            tab(&mut rt);
            stops += 1;
        }
        assert!(stops > 1, "{scene}");
        while INSTEAD.contains(&focused(&rt).unwrap_or_default().as_str()) {
            tab(&mut rt);
        }
        assert!(find(&rt, CARD).is_some(), "{scene}: it is not back");

        // What was over the window gives the keyboard back, and the card stays away.
        for over in ["a dialog", "a menu"] {
            let mut rt = given_way(scene, size);
            let on = focused(&rt);
            if over == "a menu" {
                strike(&mut rt, Key::ContextMenu, false);
                if find(&rt, "menu").is_none() {
                    continue;
                }
            } else {
                rt.update(|s, _| s.open(Dialog::About));
            }
            settle(&mut rt);
            stroke(&mut rt, Key::Escape);
            assert_eq!(rt.state.dialog, Dialog::None, "{scene} {over}");
            assert_eq!((focused(&rt), find(&rt, CARD).is_some()), (on, false));
        }

        // The next step has a card of its own, unless that would cover the control.
        let mut rt = given_way(scene, size);
        rt.update(|s, _| s.skip_step());
        rt.frame(0.016);
        let shown = rt.state.guide.shown.left.is_none();
        assert!(shown || find(&rt, CARD).is_none(), "{scene}");
        // F1 asks for it, so it comes there and has the keyboard.
        let mut rt = given_way(scene, size);
        stroke(&mut rt, Key::Function(1));
        assert_eq!(focused(&rt).as_deref(), Some(WORDS), "{scene}");
        assert!(whole(&get(&rt, CARD)), "{scene}");
    }
}

/// Whoever has asked for the guide has it, and that is all: what goes wrong much later
/// takes the keyboard nowhere.
#[test]
fn f1_is_over_once_it_has_brought_the_guide() {
    for size in [SIZES[7], SIZES[5], SIZES[1]] {
        for presses in 0..3 {
            for by_pointer in [false, true] {
                let mut rt = driver("coach-add", size);
                let case = format!("{size:?} {presses} {by_pointer}");
                for _ in 0..presses {
                    stroke(&mut rt, Key::Function(1));
                    assert_eq!(focused(&rt).as_deref(), Some(WORDS), "{case}");
                    assert!(!rt.state.guide.shown.asked, "{case}");
                }
                if by_pointer {
                    click(&mut rt, "active-preset");
                    stroke(&mut rt, Key::Escape);
                } else {
                    walk(&mut rt, "active-preset");
                    settle(&mut rt);
                }
                let before = focused(&rt);
                assert_eq!(before.as_deref(), Some("active-preset"), "{case}");
                rt.take_announcements();
                rt.update(|s, _| s.fail("The levels could not be restored."));
                settle(&mut rt);
                assert_eq!(focused(&rt), before, "{case}");
                let told = rt.take_announcements().into_iter();
                let mut told = told.filter(|(text, _)| text.starts_with("Guide, "));
                assert_eq!(told.next(), None, "{case}");
            }
        }
    }
    // Neither does one that nothing could serve at once.
    let mut rt = driver("coach-add", SIZES[7]);
    rt.update(|s, _| s.fail("The levels could not be restored."));
    settle(&mut rt);
    assert!(find(&rt, CARD).is_none());
    stroke(&mut rt, Key::Function(1));
    assert_eq!(focused(&rt).as_deref(), Some(REST));
    walk(&mut rt, "active-preset");
    rt.update(|s, _| s.clear_notice());
    settle(&mut rt);
    assert!(find(&rt, CARD).is_some());
    assert_eq!(focused(&rt).as_deref(), Some("active-preset"));
}
/// Nor does Enter, where that hands it on or takes away what had it.
#[test]
fn enter_brings_the_keyboard_under_no_card() {
    never_under_the_card(false, 30);
}
/// Nor is it there for whoever has pressed something with the pointer and goes on with
/// Tab. Until then they see what they press, and the card stays where it is.
#[test]
fn after_a_press_of_the_pointer_tab_brings_the_keyboard_under_no_card() {
    never_under_the_card(true, 30);
}
fn never_under_the_card(pointer: bool, least: usize) {
    let faults = std::sync::Mutex::new(vec![]);
    let moved = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|threads| {
        for scene in ["coach-add", "coach-compare", "coach-save", "coach-share"] {
            let (faults, moved) = (&faults, &moved);
            threads.spawn(move || {
                for size in [SIZES[1], SIZES[4], SIZES[5], SIZES[7]] {
                    let stops = round(&mut driver(scene, size));
                    for (i, stop) in stops.iter().enumerate() {
                        let mut rt = driver(scene, size);
                        if pointer {
                            // The keyboard is somewhere else, as it is for most people.
                            tab(&mut rt);
                            let mut all = rt.elements().into_iter().filter(|e| !e.exiting);
                            let on = all.find(|e| e.path == stop.path).filter(whole);
                            // A press on the card is for the card.
                            let card = find(&rt, CARD).map(|card| card.rect);
                            let free = |on: &ElementInfo| {
                                card.is_none_or(|card| !overlaps(card, on.visible))
                            };
                            let on = on.filter(free);
                            let Some(on) = on else {
                                continue;
                            };
                            let [x, y, w, h] = on.visible;
                            let at = (x + w / 2., y + h / 2.);
                            rt.pointer_move(at.0, at.1);
                            rt.pointer_down(at.0, at.1);
                            rt.pointer_up(at.0, at.1);
                            rt.frame(0.016);
                            tab(&mut rt);
                        } else {
                            (0..=i).for_each(|_| tab(&mut rt));
                            strike(&mut rt, Key::Enter, false);
                        }
                        for frame in 0..3 {
                            let over = rt.state.dialog != Dialog::None;
                            let on = clear::under_the_keys(&rt).filter(|_| !over);
                            let on = on.filter(|_| find(&rt, "menu").is_none());
                            let card = find(&rt, CARD).map(|card| card.rect);
                            if let (Some(on), Some(card)) = (&on, card) {
                                moved.fetch_add(
                                    usize::from(on.path != stop.path),
                                    std::sync::atomic::Ordering::Relaxed,
                                );
                                if overlaps(card, on.visible) {
                                    let case = format!("{scene} {size:?} {frame} {}", stop.key);
                                    let fault = format!("{case}: {:?}", on.key);
                                    faults.lock().unwrap().push(fault);
                                }
                            }
                            rt.frame(0.016);
                        }
                    }
                }
            });
        }
    });
    let faults = faults.into_inner().unwrap();
    assert!(faults.is_empty(), "{}", faults.join("\n"));
    let moved = moved.into_inner();
    assert!(moved > least, "only {moved}");
}
