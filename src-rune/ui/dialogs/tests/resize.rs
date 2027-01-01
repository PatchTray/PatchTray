//! Where the keyboard is when a dialog changes by itself: in a window whose edge is
//! dragged, and when the copy ends that the extra output is about.
use super::frame::{element, focus, in_every, window, View};
use super::*;
use crate::app::headphones::Phase;

type Size = (f32, f32);

// ---- The edge of the window ----

/// Each of the settings, and what opens from them.
const SETTINGS: [&str; 12] = [
    "devices",
    "studio",
    "preferences",
    "shortcuts",
    "midi-page",
    "mapping",
    "learn-picker",
    "blocked-files",
    "account",
    "updates",
    "about",
    "notices",
];
/// Where the layout of the settings changes: the tabs go from the side to a row
/// above, also in a window so low that they are in the page then. They go into the
/// page with the height alone, and the two lists of devices from side by side to
/// one below the other. The last is the least window.
const STEPS: [[Size; 2]; 6] = [
    [(1000., 700.), (800., 700.)],
    [(1000., 290.), (800., 290.)],
    [(1000., 700.), (1000., 290.)],
    [(800., 700.), (800., 290.)],
    [(800., 700.), (500., 700.)],
    [(500., 400.), (355., 267.)],
];

fn drag(rt: &mut Runtime<State>, to: Size) {
    rt.set_viewport(to, 1.);
    rt.frame(0.016);
    rt.frame(0.016);
}
fn settings(name: &'static str, size: Size) -> Runtime<State> {
    let mut rt = window((size, 100), |_| ());
    rt.update(move |s, _| {
        open_scene(s, name);
        s.settings.setup.completed = true;
        s.headphones.stand_in = true;
    });
    rt.frame(0.6);
    rt.frame(0.6);
    rt
}
/// Every control of the dialog, and whether it is in the part that scrolls.
fn controls(rt: &Runtime<State>) -> Vec<(String, bool)> {
    let all = rt.elements().into_iter();
    let all = all.filter(|e| e.focusable && e.path.contains("/dialog-"));
    all.filter_map(|e| Some((e.key?, e.path.contains("/dialog-scroll/"))))
        .collect()
}
fn keyboard_on(rt: &mut Runtime<State>, key: &str) -> bool {
    let on = key.to_owned();
    rt.update(move |s, tx| {
        tx.scroll_into_view(on.clone());
        s.steady.tab_to(tx, on, true);
    });
    rt.frame(0.3);
    rt.frame(0.3);
    focus(rt) == (Some(key.to_owned()), true)
}
/// All of it, or as much as the page has room for. A line may lie on its edge.
fn in_sight(rt: &Runtime<State>, key: &str) -> bool {
    let on = element(rt, key).unwrap();
    let page = element(rt, "dialog-scroll").map_or(f32::MAX, |page| page.rect[3]);
    on.visible[3] >= on.rect[3].min(page) - 1.5
}
fn offset(rt: &Runtime<State>) -> f32 {
    let all = rt.elements();
    let inner = all.iter().find(|e| e.path.contains("dialog-scroll/"));
    inner.unwrap().scrolled[1]
}
/// Goes there and back with the keyboard on the controls, and of those in the page
/// on one of `every`. Says what went wrong, and how many there were.
fn there_and_back(name: &'static str, [from, to]: [Size; 2], every: usize) -> (Vec<String>, usize) {
    let mut rt = settings(name, from);
    let (mut wrong, mut count) = (vec![], 0);
    let all = controls(&rt).into_iter().enumerate();
    for (n, (key, paged)) in all {
        if (paged && n % every != 0) || !keyboard_on(&mut rt, &key) {
            continue;
        }
        count += 1;
        let shown = in_sight(&rt, &key);
        rt.take_announcements();
        for size in [to, from] {
            drag(&mut rt, size);
            let (on, said) = (focus(&rt), rt.take_announcements());
            let at = format!("{name}, {key} in {size:?}");
            if on != (Some(key.clone()), true) {
                wrong.push(format!("{at}: focus is on {on:?}"));
                keyboard_on(&mut rt, &key);
            } else if shown && !in_sight(&rt, &key) {
                let on = element(&rt, &key).unwrap();
                wrong.push(format!("{at}: {:?} of {:?}", on.visible, on.rect));
            }
            if !said.is_empty() {
                wrong.push(format!("{at}: said {said:?}"));
            }
        }
    }
    (wrong, count)
}
fn all_keep_focus(names: &[&'static str], steps: &[[Size; 2]], every: usize) {
    let cases = names
        .iter()
        .flat_map(|name| steps.iter().map(|s| (*name, *s)));
    let cases: Vec<_> = cases.collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let wrong = std::sync::Mutex::new(vec![]);
    std::thread::scope(|threads| {
        for _ in 0..8 {
            threads.spawn(|| loop {
                let n = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some((name, step)) = cases.get(n) else {
                    return;
                };
                let (found, count) = there_and_back(name, *step, every);
                assert!(count > 7, "{name}: {count} controls");
                wrong.lock().unwrap().extend(found);
            });
        }
    });
    let wrong = wrong.into_inner().unwrap();
    assert!(wrong.is_empty(), "{}\n{}", wrong.len(), wrong.join("\n"));
}

/// The tabs, the answers and what is in the page, in each of the settings.
#[test]
fn focus_stays_where_it_is_when_the_tabs_change_place() {
    let names = SETTINGS.map(|name| name).to_vec();
    let of: Vec<_> = names.into_iter().filter(|name| *name != "studio").collect();
    all_keep_focus(&of, &STEPS[..1], 6);
}
#[test]
fn focus_stays_where_it_is_when_the_tabs_go_into_the_page() {
    let names = ["devices", "preferences", "about", "notices", "midi-page"];
    all_keep_focus(&names, &STEPS[1..4], 6);
}
#[test]
#[ignore = "about three minutes: every control in every step"]
fn focus_stays_where_it_is_in_every_window() {
    let names: Vec<_> = SETTINGS
        .into_iter()
        .chain(["headphones", "monitoring"])
        .collect();
    all_keep_focus(&names, &STEPS, 1);
}

/// Another of the settings can open by itself while a tab has focus. The tab that
/// is chosen then has it, as when that is pressed.
#[test]
fn focus_goes_to_the_chosen_tab_when_another_of_the_settings_opens() {
    for size in [(1000., 700.), (800., 700.), (1000., 290.), (800., 290.)] {
        let mut rt = settings("preferences", size);
        for (dialog, chosen, ..) in &TABS {
            for from in ["tab-devices", "tab-midi", "tab-about"] {
                let other = match dialog {
                    Dialog::Preferences => Dialog::About,
                    _ => Dialog::Preferences,
                };
                rt.update(|s, _| s.open(other));
                rt.frame(0.6);
                assert!(keyboard_on(&mut rt, from));
                rt.update(|s, _| {
                    s.dismiss();
                    s.open(*dialog);
                });
                rt.frame(0.016);
                let at = format!("{dialog:?} from {from} in {size:?}");
                let on = (Some(chosen.to_string()), true);
                assert_eq!(focus(&rt), on, "{at}");
                rt.frame(0.6);
                rt.frame(0.6);
                assert_eq!(focus(&rt), on, "{at}");
                assert!(in_sight(&rt, chosen), "{at}");
            }
        }
    }
}

/// The steps are where the layout changes, or the tests above would show nothing.
#[test]
fn the_tabs_change_place_where_the_tests_say_so() {
    let mut rt = settings("preferences", STEPS[0][0]);
    let mut place = |size| {
        drag(&mut rt, size);
        let [x, y, ..] = rect(&rt, "tab-devices");
        let [next_x, next_y, ..] = rect(&rt, "tab-preferences");
        let paged = element(&rt, "tab-devices").unwrap();
        assert!((x == next_x) != (y == next_y), "{size:?}");
        (x == next_x, paged.path.contains("/dialog-scroll/"))
    };
    let (side, above, within) = ((true, false), (false, false), (false, true));
    let is = [
        [side, above],
        [side, within],
        [side, side],
        [above, within],
        [above, above],
        [above, within],
    ];
    for (step, is) in STEPS.iter().zip(is) {
        assert_eq!(step.map(&mut place), is, "{step:?}");
    }
}

/// Who has scrolled on to read stays there, and so does who uses a pointer. Then
/// the window is at rest.
#[test]
fn the_page_stays_where_somebody_has_scrolled_it() {
    let threads = [
        ("preferences", true),
        ("preferences", false),
        ("about", true),
        ("about", false),
    ];
    std::thread::scope(|scope| {
        for (name, ring) in threads {
            scope.spawn(move || {
                let mut rt = settings(name, (1000., 420.));
                let all = controls(&rt).into_iter();
                let first = all.filter(|(_, paged)| *paged).map(|(key, _)| key).next();
                let first = first.unwrap();
                rt.update(move |s, tx| s.steady.tab_to(tx, first, ring));
                rt.frame(0.3);
                let on = focus(&rt);
                let [x, y, w, h] = rect(&rt, "dialog-scroll");
                for _ in 0..3 {
                    rt.wheel(x + w - 6., y + h / 2., -60.);
                    for _ in 0..8 {
                        rt.frame(0.016);
                    }
                }
                let at = offset(&rt);
                assert!(at.abs() > 100., "{name}: {at}");
                for size in [(800., 420.), (1000., 420.), (800., 420.)] {
                    drag(&mut rt, size);
                    assert_eq!(offset(&rt), at, "{name} {ring} in {size:?}");
                    assert_eq!(focus(&rt), on, "{name} {ring} in {size:?}");
                }
                rt.frame(0.6);
                rt.frame(0.6);
                assert!(!rt.animating(), "{name} {ring}");
                assert_eq!(rt.next_wake(), None, "{name} {ring}");
            });
        }
    });
}

// ---- The end of a copy ----

const COPIES: [View; 3] = [
    ((1280., 768.), 100),
    ((533., 400.), 100),
    ((533., 400.), 150),
];
/// What is above the answers while a copy runs.
const LEVEL: [&str; 4] = ["phones-down", "phones-level", "phones-up", "phones-mute"];

/// A way for a copy to end: what the state has then, where the keyboard goes from
/// the level, what is said at once, and what the state of the copy says.
type End = (
    &'static str,
    fn(&mut State),
    &'static str,
    &'static str,
    &'static str,
);
const ENDS: [End; 7] = [
    (
        "failed",
        |s| s.copy_says("Error", "The device is in use."),
        "phones-0",
        "Extra output stopped. The device is in use.",
        "Extra output error",
    ),
    (
        "disconnected",
        |s| s.copy_says("Disconnected", "It was disconnected."),
        "refresh-phones",
        "Extra output stopped. It was disconnected.",
        "Extra output disconnected",
    ),
    (
        "not listed",
        |s| {
            s.picker.catalog.descriptors.clear();
            s.copy_says("Error", "It is in use.");
        },
        "refresh-phones",
        "Extra output stopped. It is in use.",
        "Extra output error",
    ),
    (
        "stopped",
        |s| s.copy_says("Stopped", ""),
        "phones-0",
        "",
        "Extra output off",
    ),
    (
        "with the main audio",
        |s| s.main_ends(),
        "phones-0",
        "",
        "Extra output off",
    ),
    (
        "stopping",
        |s| s.stop_headphones(),
        "phones-stop",
        "",
        "Extra output stopping…",
    ),
    (
        "without an answer",
        |s| {
            s.headphones.report.status = Phase::Error;
            s.headphones.stop_unconfirmed = true;
            s.fail("It did not respond.");
        },
        "phones-stop",
        "It did not respond.",
        "Extra output error",
    ),
];

fn copying(rt: &mut Runtime<State>) {
    rt.update(|s, _| {
        let scale = s.settings.preferences.ui_scale;
        *s = State::default();
        open_scene(s, "monitoring");
        s.settings.preferences.ui_scale = scale;
        s.settings.setup.completed = true;
        s.headphones.stand_in = true;
        s.headphones.report.xruns = 3;
    });
    rt.frame(0.6);
    rt.frame(0.6);
    assert!(rt.state.headphones.running());
}
/// What a press can change here. A copy that has not answered can be asked to stop
/// again, and that is all that Enter does then.
fn known(s: &State) -> String {
    let h = &s.headphones;
    let starts = h.running() || h.report.status == Phase::Starting;
    let copy = (starts, &h.selected, &h.report.message);
    let set = (h.gain, h.muted, h.safe, &h.source);
    let rest = (s.dialog, &s.message, s.session.running);
    format!("{copy:?} {set:?} {rest:?}")
}
/// What the state of the copy says by itself when it changes.
fn live(rt: &Runtime<State>) -> Option<String> {
    let tree = rt.accessibility_tree();
    let mut nodes = tree.nodes.iter().filter(|(_, node)| node.live().is_some());
    let named = |label: &&str| label.starts_with("Extra output") && !label.contains('.');
    nodes.find_map(|(_, node)| node.label().filter(named).map(str::to_owned))
}

/// The keyboard is on the level, and the next key can come at any time.
#[test]
fn a_copy_that_ends_takes_no_key_to_the_way_out() {
    in_every(&COPIES, |view| {
        let mut rt = window(view, |_| ());
        for (how, end, to, said, _) in ENDS {
            for key in LEVEL {
                copying(&mut rt);
                assert!(keyboard_on(&mut rt, key));
                rt.take_announcements();
                rt.update(move |s, _| end(s));
                rt.frame(0.016);
                let at = format!("{how}, {key} in {view:?}");
                let on = (Some(to.to_owned()), true);
                assert_eq!(focus(&rt), on, "{at}");
                let told = rt.take_announcements();
                let told: Vec<_> = told.iter().map(|(text, _)| text.as_str()).collect();
                assert_eq!(told.concat(), said, "{at}");
                let before = known(&rt.state);
                for press in [Key::Enter, Key::Text(" ".into())] {
                    stroke(&mut rt, press);
                    assert_eq!(known(&rt.state), before, "{at}");
                    assert_eq!(focus(&rt), on, "{at}");
                }
                rt.frame(0.6);
                rt.frame(0.6);
                let e = element(&rt, to).unwrap();
                assert!(
                    in_sight(&rt, to),
                    "{at}: {:?} of {:?} in {:?}",
                    e.visible,
                    e.rect,
                    element(&rt, "dialog-scroll").map(|e| e.rect)
                );
            }
        }
    });
}

/// Also where nothing is announced, the state of the copy says that it has ended.
#[test]
fn the_state_of_a_copy_says_that_it_has_ended() {
    let mut rt = window(COPIES[0], |_| ());
    for (how, end, .., state) in ENDS {
        copying(&mut rt);
        assert_eq!(live(&rt).as_deref(), Some("Extra output on"), "{how}");
        rt.update(move |s, _| end(s));
        rt.frame(0.016);
        assert_eq!(live(&rt).as_deref(), Some(state), "{how}");
    }
}

/// Focus that is somewhere else stays there, unless what has it goes as well.
#[test]
fn a_copy_that_ends_moves_no_other_focus() {
    in_every(&COPIES[1..], |view| {
        let mut rt = window(view, |_| ());
        copying(&mut rt);
        let others: Vec<_> = controls(&rt).into_iter().map(|(key, _)| key).collect();
        let others = others.iter().filter(|key| !LEVEL.contains(&key.as_str()));
        for (how, end, ..) in ENDS {
            for key in others.clone() {
                copying(&mut rt);
                if !keyboard_on(&mut rt, key) {
                    continue;
                }
                rt.update(move |s, _| end(s));
                rt.frame(0.016);
                rt.frame(0.6);
                // Without an answer there is no list, and nothing to refresh.
                let gone = element(&rt, key).is_none();
                assert_eq!(gone, how == "without an answer" && key == "refresh-phones");
                let to = if gone { "phones-stop" } else { key };
                let at = format!("{how}, {key} in {view:?}");
                assert_eq!(focus(&rt), (Some(to.to_owned()), true), "{at}");
            }
        }
    });
}

/// Who uses a pointer gets no ring with it, and the next key does nothing either.
#[test]
fn a_copy_that_ends_brings_no_ring_to_a_pointer() {
    in_every(&COPIES, |view| {
        let mut rt = window(view, |_| ());
        for (how, end, to, ..) in ENDS {
            for key in LEVEL {
                copying(&mut rt);
                rt.update(move |s, tx| s.steady.tab_to(tx, key, false));
                rt.frame(0.3);
                rt.update(move |s, _| end(s));
                rt.frame(0.016);
                let at = format!("{how}, {key} in {view:?}");
                assert_eq!(focus(&rt), (Some(to.to_owned()), false), "{at}");
                let before = known(&rt.state);
                stroke(&mut rt, Key::Enter);
                assert_eq!(known(&rt.state), before, "{at}");
            }
        }
    });
}

/// The next device takes the place and the key of one that is listed no more.
#[test]
fn enter_never_chooses_the_device_that_takes_the_place_of_another() {
    in_every(&COPIES, |view| {
        let mut rt = window(view, |_| ());
        // With others after it, and alone.
        for others in [true, false] {
            copying(&mut rt);
            rt.update(move |s, _| {
                let chosen = Some(s.headphones.selected.clone());
                let all = &mut s.picker.catalog.descriptors;
                all.retain(|d| others || d.output_endpoint_id == chosen);
                s.copy_says("Error", "The device is in use.");
            });
            rt.frame(0.6);
            rt.frame(0.6);
            assert!(keyboard_on(&mut rt, "phones-0"));
            rt.update(|s, _| {
                let chosen = Some(s.headphones.selected.clone());
                let all = &mut s.picker.catalog.descriptors;
                all.retain(|d| d.output_endpoint_id != chosen);
            });
            rt.frame(0.016);
            assert_eq!(element(&rt, "phones-0").is_some(), others, "{view:?}");
            let on = (Some("refresh-phones".to_owned()), true);
            assert_eq!(focus(&rt), on, "{view:?} {others}");
            let before = known(&rt.state);
            stroke(&mut rt, Key::Enter);
            assert_eq!(known(&rt.state), before, "{view:?} {others}");
            rt.frame(0.6);
            assert!(in_sight(&rt, "refresh-phones"), "{view:?} {others}");
        }
    });
}

/// It is chosen already, so why the copy ended is still there to be read.
#[test]
fn the_chosen_device_keeps_the_message_and_another_one_clears_it() {
    let mut rt = window(COPIES[0], |_| ());
    copying(&mut rt);
    rt.update(|s, _| s.copy_says("Error", "The device is in use."));
    rt.frame(0.6);
    rt.frame(0.6);
    let says = |rt: &Runtime<State>| {
        let all = rt.elements();
        let mut found = all.iter().filter_map(|e| e.text.as_deref());
        found.any(|text| text.contains("The device is in use."))
    };
    for (key, stays) in [("phones-0", true), ("phones-1", false)] {
        let at = rt.find(key).unwrap();
        click(&mut rt, at);
        rt.frame(0.6);
        assert_eq!(says(&rt), stays, "{key}");
    }
}
