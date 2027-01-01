//! What stays in sight when something fails while a dialog is open. The message
//! takes its room from the page of the dialog, and stays until it is dismissed.
use super::frame::{element, focus, in_every, window, View};
use super::*;
use crate::app::steady::PAGES;
use device::tests::{under, whole};
use rune::rune_a11y::Action;

/// Low windows. The last one has 355x267 points.
const LOW: [View; 5] = [
    ((1280., 540.), 100),
    ((853., 512.), 100),
    ((700., 480.), 100),
    ((533., 400.), 100),
    ((533., 400.), 150),
];
const SHORT: &str = "Something went wrong.";
/// Three lines at 533, and more than the message shows at once at 355.
const LONG: &str = "The preset could not be saved. The disk is full, and the folder cannot be written to either. Choose another folder, or make some room on the disk, and then save the preset once more.";

fn opened(name: &'static str, view: View) -> Runtime<State> {
    let mut rt = window(view, |_| ());
    rt.update(move |s, _| {
        open_scene(s, name);
        s.settings.preferences.ui_scale = view.1;
        s.headphones.stand_in = true;
    });
    rt.frame(0.6);
    rt.frame(0.6);
    rt
}
fn fail(rt: &mut Runtime<State>, words: &'static str) {
    rt.update(move |s, _| s.fail(words));
    rt.frame(0.016);
}
fn dismiss(rt: &mut Runtime<State>) {
    rt.update(|s, _| s.clear_notice());
    rt.frame(0.016);
}
fn middle([x, y, w, h]: [f32; 4]) -> (f32, f32) {
    (x + w / 2., y + h / 2.)
}

/// The level and the mute of a running copy are what one reaches for then. They
/// stay where they are, and a press there does what it did before.
#[test]
fn a_failure_leaves_the_level_of_the_copy_where_it_is() {
    const ROW: [&str; 4] = ["phones-down", "phones-level", "phones-up", "phones-mute"];
    in_every(&LOW, |view| {
        let mut rt = opened("monitoring", view);
        assert_eq!(focus(&rt).0.as_deref(), Some("phones-level"));
        // Between the same lines as the answers below them.
        let [ends, answers] = [
            ("phones-down", "phones-mute"),
            ("phones-close", "phones-start"),
        ]
        .map(|(first, last)| {
            let [first, last] = [first, last].map(|key| rect(&rt, key));
            (first[0], last[0] + last[2])
        });
        assert!(
            ends.0 >= answers.0 && ends.1 == answers.1,
            "{view:?}: {ends:?} {answers:?}"
        );
        let gap =
            rect(&rt, "phones-mute")[0] - rect(&rt, "phones-up")[0] - rect(&rt, "phones-up")[2];
        assert!(gap >= 4., "{view:?}: {gap} before the mute");
        for on in [
            "phones-level",
            "phones-mute",
            "refresh-phones",
            "phones-stop",
        ] {
            for words in [SHORT, LONG] {
                let at = format!("{view:?}, the keyboard on {on}, {} letters", words.len());
                rt.update(move |s, tx| s.steady.tab_to(tx, on, true));
                rt.frame(0.6);
                let row = |rt: &Runtime<State>| {
                    ROW.map(|key| {
                        let e = element(rt, key).unwrap_or_else(|| panic!("no {key}, {at}"));
                        assert!(whole(&e), "{at}: {key} {:?} of {:?}", e.visible, e.rect);
                        e.rect
                    })
                };
                let before = row(&rt);
                fail(&mut rt, words);
                assert_eq!(row(&rt), before, "{at}");
                let message = element(&rt, "dialog-error").unwrap();
                assert!(whole(&message), "{at}: {:?}", message.visible);
                let end = message.rect[1] + message.rect[3];
                assert!(end < before[0][1] - 6., "{at}: it ends at {end}");
                assert_eq!(focus(&rt).0.as_deref(), Some(on), "{at}");
                // At once, and when the message has been there for a while.
                for wait in [0., 0.7] {
                    rt.frame(wait);
                    let (gain, muted) = (rt.state.headphones.gain, rt.state.headphones.muted);
                    click(&mut rt, middle(before[0]));
                    assert_eq!(rt.state.headphones.gain, gain - 1., "{at}");
                    click(&mut rt, middle(before[3]));
                    assert_ne!(rt.state.headphones.muted, muted, "{at}");
                    assert_eq!(rt.state.dialog, Dialog::Headphones, "{at}");
                }
                dismiss(&mut rt);
                assert_eq!(row(&rt), before, "{at}");
            }
        }
    });
}

/// Every dialog that a failure can come up in.
const SCENES: [&str; 21] = [
    "devices",
    "studio",
    "headphones",
    "asio-copy",
    "monitoring",
    "channels",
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
    "pages",
    "save",
    "rename",
    "quit",
    "start",
];
fn page_of(rt: &Runtime<State>) -> Option<&'static str> {
    PAGES.into_iter().find(|page| element(rt, page).is_some())
}
/// Everything in the page of the dialog that can have focus.
fn in_page(rt: &Runtime<State>) -> Vec<rune::ElementInfo> {
    let page = page_of(rt).map(|page| format!("{page}/"));
    let all = rt.elements().into_iter();
    all.filter(|e| e.focusable && !e.exiting && e.key.is_some())
        .filter(|e| page.as_ref().is_some_and(|page| e.path.contains(page)))
        .collect()
}
/// How far the page of the dialog is scrolled.
fn offset(rt: &Runtime<State>) -> f32 {
    let page = page_of(rt).map(|page| format!("{page}/"));
    let mut all = rt.elements().into_iter().filter(|e| !e.exiting);
    let inner = all.find(|e| page.as_ref().is_some_and(|page| e.path.contains(page)));
    inner.map_or(0., |e| e.scrolled[1])
}
/// The page at this place with the focus on `key`, and no hand near it.
fn put(rt: &mut Runtime<State>, to: f32, key: &str, ring: bool) {
    rt.pointer_move(1., 1.);
    let (page, on) = (page_of(rt).unwrap(), key.to_owned());
    rt.update(move |s, tx| {
        s.clear_notice();
        tx.scroll_to_y(page, to);
        s.steady.tab_to(tx, on, ring);
    });
    rt.frame(0.016);
    rt.frame(0.6);
    if (offset(rt) - to).abs() > 0.5 {
        rt.update(move |_, tx| tx.scroll_to_y(page, to));
        rt.frame(0.016);
        rt.frame(0.6);
    }
    assert_eq!(focus(rt).0.as_deref(), Some(key));
}
/// The places of the page to begin at: its top, its middle and its end.
fn places(rt: &mut Runtime<State>) -> Vec<f32> {
    let Some(page) = page_of(rt) else {
        return vec![];
    };
    rt.update(move |_, tx| tx.scroll_to_bottom_instant(page));
    rt.frame(0.016);
    rt.frame(0.6);
    let end = offset(rt);
    if end < 1. {
        return vec![0.];
    }
    vec![0., (end / 2.).round(), end]
}
/// The lowest controls that are whole in sight, which a message covers first. The
/// ring always shows around a text field: the keyboard writes there.
fn lowest(rt: &Runtime<State>, count: usize) -> Vec<String> {
    let mut all = in_page(rt);
    all.retain(|e| whole(e) && !["textbox", "searchbox"].contains(&&*e.role));
    all.sort_by(|a, b| b.rect[1].total_cmp(&a.rect[1]));
    all.into_iter().filter_map(|e| e.key).take(count).collect()
}

/// In every dialog, what the keyboard is on stays in sight. Tab goes through the
/// dialog, and something fails at every stop. The page moves for nothing else.
#[test]
fn a_failure_leaves_what_has_focus_in_sight() {
    let found = std::sync::Mutex::new((vec![], [0; 2]));
    let half = |view, scenes: &[&'static str]| {
        let (mut wrong, mut stops) = (vec![], [0; 2]);
        for name in scenes {
            let mut rt = opened(name, view);
            for stop in 0..16 {
                let Some(on) = rt.elements().into_iter().find(|e| e.focused) else {
                    wrong.push(format!("{name} {view:?} {stop}: nothing has focus"));
                    break;
                };
                let key = on.key.clone().unwrap_or_default();
                if whole(&on) && key != "dialog-scroll" {
                    let words = [SHORT, LONG][stop % 2];
                    let before = offset(&rt);
                    fail(&mut rt, words);
                    rt.frame(0.016);
                    let now = rt.elements().into_iter().find(|e| e.focused);
                    let same = now.as_ref().filter(|e| e.key == on.key);
                    let page = element(&rt, page_of(&rt).unwrap()).unwrap().rect;
                    // What is higher than the page fills it, as the text of a notice.
                    let fills = |e: &rune::ElementInfo| e.visible[3] > page[3] - 21.;
                    let inside = PAGES
                        .iter()
                        .any(|page| on.path.contains(&format!("/{page}/")));
                    let covered = inside && on.rect[1] + on.rect[3] > page[1] + page[3] + 0.5;
                    // Without the ring, as where a dialog begins, a pointer is in use.
                    let goes = covered && on.focus_visible;
                    let moved = (offset(&rt) - before).abs() > 0.5;
                    let right = if on.focus_visible {
                        same.is_some_and(|e| whole(e) || fills(e)) && (goes || !moved)
                    } else {
                        same.is_some() && !moved
                    };
                    if !right {
                        let now = now.map(|e| (e.key, e.rect, e.visible));
                        wrong.push(format!(
                            "{name} {view:?} {stop} {key}, covered {covered}, moved {moved}: {now:?}, page {page:?}"
                        ));
                    }
                    stops[usize::from(goes)] += 1;
                    dismiss(&mut rt);
                }
                stroke(&mut rt, Key::Tab);
                rt.frame(0.3);
            }
        }
        let mut found = found.lock().unwrap();
        found.0.append(&mut wrong);
        for (all, mine) in found.1.iter_mut().zip(stops) {
            *all += mine;
        }
    };
    in_every(&[LOW[0], LOW[3], LOW[4]], |view| {
        let (one, other) = SCENES.split_at(SCENES.len() / 2);
        std::thread::scope(|threads| {
            threads.spawn(|| half(view, one));
            half(view, other);
        });
    });
    let (wrong, stops) = found.into_inner().unwrap();
    assert!(wrong.is_empty(), "{} of {stops:?}: {wrong:#?}", wrong.len());
    // Not covered, and covered.
    assert!(stops[0] > 500 && stops[1] > 150, "{stops:?}");
}

/// Without the ring a pointer is in use. It has the wheel, and nothing in the page
/// moves under it, also if the message covers what it pressed last.
#[test]
fn a_failure_moves_nothing_for_a_pointer() {
    let counted = std::sync::Mutex::new([0; 2]);
    in_every(&LOW, |view| {
        for name in ["preferences", "devices", "about"] {
            let mut rt = opened(name, view);
            let up = |rt: &mut Runtime<State>| {
                rt.update(|_, tx| tx.scroll_to_y("dialog-scroll", 0.));
                rt.frame(0.3);
            };
            up(&mut rt);
            let keys = lowest(&rt, usize::MAX);
            let everything = |rt: &Runtime<State>| -> Vec<_> {
                in_page(rt).into_iter().map(|e| (e.key, e.rect)).collect()
            };
            for (key, words) in keys.iter().flat_map(|key| [(key, SHORT), (key, LONG)]) {
                let at = format!("{name} {view:?} {key}, {} letters", words.len());
                up(&mut rt);
                let on = key.clone();
                rt.update(move |s, tx| s.steady.tab_to(tx, on, false));
                rt.frame(0.016);
                let (before, all) = (rect(&rt, key), everything(&rt));
                fail(&mut rt, words);
                for wait in [0.016, 0.6] {
                    rt.frame(wait);
                    assert_eq!(focus(&rt), (Some(key.clone()), false), "{at}");
                    assert_eq!(everything(&rt), all, "{at}");
                }
                // Only what the message reaches says anything here.
                let top = rect(&rt, "dialog-error")[1];
                if before[1] + before[3] > top {
                    let covered = middle(before).1 > top - 1.;
                    counted.lock().unwrap()[usize::from(covered)] += 1;
                }
                dismiss(&mut rt);
            }
        }
    });
    let counted = counted.into_inner().unwrap();
    assert!(counted.iter().all(|n| *n >= 5), "{counted:?}");
}

/// Somebody who has scrolled on to read something else stays there.
#[test]
fn a_failure_scrolls_no_page_back_to_a_focus_that_was_out_of_sight() {
    in_every(&LOW, |view| {
        for name in ["preferences", "about", "devices"] {
            let mut rt = opened(name, view);
            let page = |rt: &Runtime<State>| element(rt, "dialog-scroll").unwrap();
            stroke(&mut rt, Key::Tab);
            rt.update(|_, tx| tx.scroll_to_bottom_instant("dialog-scroll"));
            rt.frame(0.6);
            let on = rt.elements().into_iter().find(|e| e.focused).unwrap();
            if on.visible[3] > 0. {
                continue;
            }
            let top = |rt: &Runtime<State>| {
                let mut all = rt.elements().into_iter();
                let inner = all.find(|e| e.path.contains("dialog-scroll/")).unwrap();
                inner.scrolled[1]
            };
            let before = (top(&rt), page(&rt).rect[1]);
            assert!(before.0 > 0., "{name} {view:?}");
            for words in [SHORT, LONG] {
                fail(&mut rt, words);
                rt.frame(0.3);
                assert_eq!((top(&rt), page(&rt).rect[1]), before, "{name} {view:?}");
            }
        }
    });
}

/// The same with the focus below what is in sight, or cut by the end of the page: only
/// what was whole comes back, also when a longer message takes the place of one.
#[test]
fn a_failure_scrolls_no_page_on_to_a_focus_that_was_scrolled_away() {
    let counted = std::sync::Mutex::new([0; 2]);
    in_every(&LOW, |view| {
        for name in ["preferences", "shortcuts", "devices"] {
            let mut rt = opened(name, view);
            let end = *places(&mut rt).last().unwrap();
            let keys = lowest(&rt, 2);
            let [x, y, w, h] = rect(&rt, "dialog-scroll");
            for (key, by) in keys
                .iter()
                .flat_map(|key| [10., 25., 60., 200.].map(|by| (key, by)))
            {
                put(&mut rt, end, key, true);
                fail(&mut rt, SHORT);
                rt.frame(0.6);
                let at = format!("{name} {view:?} on {key}, {by} up");
                assert!(whole(&element(&rt, key).unwrap()), "{at}");
                rt.wheel(x + w / 2., y + h / 3., by);
                rt.frame(0.016);
                rt.frame(0.6);
                for words in ["", LONG, SHORT, LONG] {
                    let before = (offset(&rt), whole(&element(&rt, key).unwrap()));
                    rt.update(move |s, _| match words {
                        "" => s.clear_notice(),
                        words => s.fail(words),
                    });
                    rt.frame(0.016);
                    rt.frame(0.016);
                    rt.frame(0.6);
                    let now = (offset(&rt), whole(&element(&rt, key).unwrap()));
                    let at = format!("{at}: {} letters, {before:?} {now:?}", words.len());
                    assert!(before.1 == now.1 || !before.1 && words != LONG, "{at}");
                    // Where there is less to scroll the page can only come back.
                    let stays = if words == LONG {
                        !before.1
                    } else {
                        now.0 > before.0
                    };
                    assert!(!stays || now.0 == before.0, "{at}");
                    counted.lock().unwrap()[usize::from(before.1)] += 1;
                }
            }
        }
    });
    let counted = counted.into_inner().unwrap();
    assert!(counted.iter().all(|n| *n >= 100), "{counted:?}");
}

/// How a press can come after the page has gone on by itself.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Comes {
    /// The pointer has been resting there.
    Rests,
    /// It was on its way.
    Arrives,
    /// Nobody saw the finger coming.
    Finger,
    /// The wheel turns the page there, down and back.
    Wheel,
}
/// What a press can change here without an engine, and what has focus.
fn told(rt: &Runtime<State>) -> [String; 2] {
    let s = &rt.state;
    let copy = &s.headphones;
    let copy = (copy.gain, copy.muted, &copy.selected, copy.safe);
    let rest = (&s.picker.selected, s.minimap, s.contrast, s.recording);
    let on = focus(rt).0;
    [
        format!("{} {copy:?} {rest:?} {on:?}", outcome(s)),
        serde_json::to_string(&s.settings).unwrap(),
    ]
}
#[track_caller]
fn same(rt: &Runtime<State>, before: &[String; 2], at: &str) {
    let now = told(rt);
    assert_eq!(now[0], before[0], "{at}");
    assert!(now[1] == before[1], "{at}: the settings changed");
}
/// The pointer comes to this point and rests there. The window hears of it with the
/// next frame.
fn hover(rt: &mut Runtime<State>, (x, y): (f32, f32)) {
    rt.pointer_move(x, y);
    rt.frame(0.016);
    rt.frame(0.6);
}
fn turn(rt: &mut Runtime<State>, (x, y): (f32, f32)) {
    // Up and back down.
    for by in [12., -12.] {
        rt.wheel(x, y, by);
        rt.frame(0.016);
    }
}
/// Every control of the page, beside each of them, and the edge of the page.
fn points(rt: &Runtime<State>) -> Vec<(f32, f32)> {
    let [x, y, w, h] = element(rt, page_of(rt).unwrap()).unwrap().rect;
    let seen = in_page(rt).into_iter().map(|e| e.visible);
    seen.filter(|[_, _, w, h]| *w >= 4. && *h >= 4.)
        .flat_map(|at| [middle(at), (at[0] + at[2] / 2., at[1] - 5.)])
        .chain([(x + 3., y + h / 2.), (x + w / 2., y + 3.)])
        .filter(|at| at.1 > y + 1. && at.1 < y + h - 1.)
        .collect()
}
/// Lets something fail with the keyboard on each of the `count` lowest controls of
/// the page. Where the page goes on, presses all over it, one way after another.
/// Returns how often it went on, and how many presses it took nothing from.
fn press_what_came(name: &'static str, view: View, count: usize) -> [usize; 2] {
    const WAYS: [Comes; 4] = [Comes::Rests, Comes::Arrives, Comes::Finger, Comes::Wheel];
    // A press is heard in the next frame, so the last one comes shortly before the end.
    const WAITS: [f64; 3] = [0., 0.2, 0.4];
    let mut rt = opened(name, view);
    let (mut turn_of, mut counted) = (0, [0; 2]);
    for from in places(&mut rt) {
        let page = page_of(&rt).unwrap();
        rt.update(move |_, tx| tx.scroll_to_y(page, from));
        rt.frame(0.6);
        for (key, words) in lowest(&rt, count)
            .iter()
            .flat_map(|key| [(key, SHORT), (key, LONG)])
        {
            put(&mut rt, from, key, true);
            fail(&mut rt, words);
            rt.frame(0.016);
            if (offset(&rt) - from).abs() < 0.5 {
                continue;
            }
            counted[0] += 1;
            for point in points(&rt) {
                let (way, wait) = (WAYS[turn_of % 4], WAITS[turn_of / 4 % 3]);
                turn_of += 1;
                let at = format!(
                    "{name} {view:?} from {from}, on {key}, {} letters: {way:?} at {point:?} after {wait} s",
                    words.len()
                );
                put(&mut rt, from, key, true);
                if way == Comes::Rests {
                    hover(&mut rt, point);
                }
                fail(&mut rt, words);
                rt.frame(0.016);
                assert!((offset(&rt) - from).abs() > 0.5, "{at}: it stayed");
                match way {
                    Comes::Arrives => rt.pointer_move(point.0, point.1),
                    Comes::Wheel => turn(&mut rt, point),
                    Comes::Rests | Comes::Finger => {}
                }
                if wait > 0. {
                    rt.frame(wait);
                }
                let before = told(&rt);
                click(&mut rt, point);
                let on = under(&rt, point);
                assert!(rt.state.steady.refused(), "{at}: a press on {on:?}");
                same(&rt, &before, &format!("{at}: a press on {on:?}"));
                counted[1] += 1;
            }
        }
    }
    counted
}

/// Where the page goes on by itself, no press in it counts until that can have been
/// read, wherever the pointer was and whether it is one.
#[test]
fn nothing_that_a_failure_brings_takes_a_press_at_once() {
    let counted = std::sync::Mutex::new([0; 2]);
    in_every(&[LOW[0], LOW[3], LOW[4]], |view| {
        for name in ["preferences", "devices", "about"] {
            let mine = press_what_came(name, view, 2);
            let mut all = counted.lock().unwrap();
            *all = [all[0] + mine[0], all[1] + mine[1]];
        }
    });
    let [went_on, presses] = counted.into_inner().unwrap();
    assert!(went_on >= 12 && presses >= 200, "{went_on} {presses}");
}

/// The same in every dialog and every window.
#[test]
#[ignore = "takes minutes: the same in every dialog and window"]
fn nothing_that_a_failure_brings_takes_a_press_at_once_everywhere() {
    let views = [super::frame::VIEWS.as_slice(), &LOW].concat();
    let cases: Vec<_> = SCENES
        .into_iter()
        .flat_map(|name| views.iter().map(move |view| (name, *view)))
        .collect();
    let (next, counted) = (std::sync::Mutex::new(0), std::sync::Mutex::new([0; 2]));
    std::thread::scope(|threads| {
        for _ in 0..8 {
            threads.spawn(|| loop {
                let mut now = next.lock().unwrap();
                let Some(&(name, view)) = cases.get(*now) else {
                    return;
                };
                *now += 1;
                drop(now);
                let mine = press_what_came(name, view, 5);
                let mut all = counted.lock().unwrap();
                *all = [all[0] + mine[0], all[1] + mine[1]];
            });
        }
    });
    let [went_on, presses] = counted.into_inner().unwrap();
    println!("the page went on {went_on} times, and took nothing from {presses} presses");
    assert!(went_on >= 100 && presses >= 1500, "{went_on} {presses}");
}

/// The wait ends by itself, it is for the page only, and the keyboard and a screen
/// reader have none.
#[test]
fn what_a_failure_brings_waits_no_longer_than_that_and_for_a_press_only() {
    in_every(&[LOW[0], LOW[3], LOW[4]], |view| {
        // The last one of these switches, which work without anything outside of the
        // window. The failure covers it at the end of what is in sight.
        const SWITCHES: [&str; 5] = [
            "contrast",
            "minimap",
            "selection-opens",
            "graphics",
            "follow-device-rate",
        ];
        let low = |rt: &Runtime<State>| {
            let all = in_page(rt).into_iter();
            let switches = all.filter(|e| SWITCHES.contains(&e.key.as_deref().unwrap()));
            let ends = switches.map(|e| (e.rect[1] + e.rect[3], e.key.unwrap()));
            ends.max_by(|a, b| a.0.total_cmp(&b.0)).unwrap()
        };
        let key = &low(&opened("preferences", view)).1;
        let brought = |rt: &mut Runtime<State>| -> (f32, f32) {
            let page = rect(rt, "dialog-scroll");
            let from = (offset(rt) + low(rt).0 + 8. - page[1] - page[3]).max(0.);
            put(rt, from, key, true);
            fail(rt, LONG);
            rt.frame(0.016);
            assert!(offset(rt) > from + 0.5, "{view:?} {key}: the page stayed");
            middle(rect(rt, key))
        };
        // After the wait the same press counts.
        for wait in [0., 0.6] {
            let mut rt = opened("preferences", view);
            let at = brought(&mut rt);
            rt.frame(wait);
            let before = told(&rt);
            click(&mut rt, at);
            assert_eq!(rt.state.steady.refused(), wait == 0., "{view:?}");
            if wait == 0. {
                same(&rt, &before, &format!("{view:?}"));
            } else {
                assert_ne!(told(&rt), before, "{view:?}, {wait} s");
            }
        }
        // At once by the keyboard and a screen reader.
        for heard in [false, true] {
            let mut rt = opened("preferences", view);
            brought(&mut rt);
            let before = told(&rt);
            if heard {
                rt.accessibility_action(key, Action::Click, None);
                rt.frame(0.016);
            } else {
                stroke(&mut rt, Key::Enter);
            }
            assert_ne!(told(&rt), before, "{view:?}, heard {heard}");
        }
        // Beside the page everything takes a press at once.
        let mut rt = opened("preferences", view);
        brought(&mut rt);
        let all = rt.elements().into_iter();
        let beside: Vec<_> = all
            .filter(|e| e.focusable && !e.exiting && e.path.contains("/dialog-"))
            .filter(|e| !e.path.contains("dialog-scroll") && whole(e))
            .filter_map(|e| Some((e.key?, middle(e.visible))))
            .collect();
        assert!(beside.len() >= 2, "{view:?}: {beside:?}");
        for (key, at) in beside {
            let mut rt = opened("preferences", view);
            brought(&mut rt);
            click(&mut rt, at);
            assert!(!rt.state.steady.refused(), "{view:?} {key}");
        }
    });
}

/// Nothing moves by itself while a hand is at work, or for a pointer. Then only the
/// message covers something, and a press reaches what it was meant for.
#[test]
fn a_page_goes_on_for_the_keyboard_while_the_hand_rests() {
    type Hand = fn(&mut Runtime<State>, (f32, f32));
    // What the hand does, how long before the failure, and whether the page goes on.
    const HANDS: [(&str, Hand, &[(f64, bool)]); 5] = [
        ("is nowhere", |_, _| (), &[(0., true)]),
        (
            "moves the pointer",
            |rt, (x, y)| {
                rt.pointer_move(x + 9., y + 9.);
                rt.frame(0.016);
                rt.pointer_move(x, y);
            },
            &[(0., false), (0.2, false), (0.44, false), (0.6, true)],
        ),
        (
            "turns the wheel",
            |rt, at| {
                rt.pointer_move(at.0, at.1);
                rt.frame(0.6);
                turn(rt, at);
            },
            &[
                (0., false),
                (0.05, false),
                (0.2, false),
                (0.44, false),
                (0.6, true),
            ],
        ),
        (
            "turns the wheel where nobody knows of a pointer",
            turn,
            &[(0., false), (0.2, false), (0.44, false), (0.6, true)],
        ),
        (
            "presses",
            |rt, (x, y)| {
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
            },
            &[(0., false), (0.2, false), (0.44, false), (0.6, true)],
        ),
    ];
    // The page of the devices nearly fits into the first of `LOW`.
    in_every(&[((1280., 500.), 100), LOW[3], LOW[4]], |view| {
        for name in ["preferences", "devices"] {
            let mut rt = opened(name, view);
            let mut found = None;
            'found: for from in places(&mut rt).into_iter().rev() {
                rt.update(move |_, tx| tx.scroll_to_y("dialog-scroll", from));
                rt.frame(0.6);
                for key in lowest(&rt, 3) {
                    put(&mut rt, from, &key, true);
                    fail(&mut rt, LONG);
                    rt.frame(0.016);
                    // Somewhere the wheel has room both ways.
                    if offset(&rt) > from + 0.5 && from > 12. {
                        found = Some((from, key));
                        break 'found;
                    }
                }
            }
            let Some((from, key)) = found else {
                panic!("{name} {view:?}: the page never went on");
            };
            put(&mut rt, from, &key, true);
            // The edge of the page has nothing to press.
            let [x, y, _, h] = rect(&rt, "dialog-scroll");
            let point = (x + 3., y + h / 2.);
            // A button that stays down took the ring away as it went down.
            let on = middle(rect(&rt, &key));
            for wait in [0., 0.6, 2.] {
                put(&mut rt, from, &key, true);
                rt.pointer_down(on.0, on.1);
                rt.frame(0.016);
                rt.frame(wait);
                assert_eq!(focus(&rt), (Some(key.clone()), false));
                fail(&mut rt, LONG);
                rt.frame(0.016);
                rt.frame(0.6);
                assert_eq!(offset(&rt), from, "{name} {view:?} on {key}: held {wait} s");
                // Let go of beside the dialog, so that nothing was pressed.
                rt.pointer_move(1., 1.);
                rt.pointer_up(1., 1.);
                rt.frame(0.016);
            }
            for (hand, does, cases) in HANDS {
                for (wait, goes_on) in cases {
                    for ring in [true, false] {
                        let at =
                            format!("{name} {view:?} on {key}, ring {ring}: it {hand}, {wait} s");
                        put(&mut rt, from, &key, ring);
                        does(&mut rt, point);
                        // A press takes the ring away.
                        let on = key.clone();
                        rt.update(move |s, tx| s.steady.tab_to(tx, on, ring));
                        rt.frame(0.016);
                        if *wait > 0. {
                            rt.frame(*wait);
                        }
                        assert_eq!(offset(&rt), from, "{at}: before the failure");
                        assert_eq!(focus(&rt), (Some(key.clone()), ring), "{at}");
                        fail(&mut rt, LONG);
                        rt.frame(0.016);
                        rt.frame(0.6);
                        let went = offset(&rt) > from + 0.5;
                        assert_eq!(went, *goes_on && ring, "{at}: {}", offset(&rt));
                    }
                }
            }
        }
    });
}

/// A message can come while the wheel turns. Every step of it goes where it would
/// have gone without one.
#[test]
fn a_failure_never_works_against_the_wheel() {
    const STEPS: usize = 10;
    in_every(&LOW, |view| {
        for (name, down) in [
            ("preferences", false),
            ("preferences", true),
            ("shortcuts", false),
            ("shortcuts", true),
            ("devices", false),
        ] {
            let mut rt = opened(name, view);
            let all = places(&mut rt);
            let from = if down { all[0] } else { all[all.len() - 1] };
            rt.update(move |_, tx| tx.scroll_to_y("dialog-scroll", from));
            rt.frame(0.6);
            // At the end of the shortcuts there can be only keys in sight that nobody sets.
            let above = || in_page(&rt).pop().and_then(|e| e.key);
            let key = lowest(&rt, 1).pop().or_else(above).expect("a control");
            let [x, y, w, h] = rect(&rt, "dialog-scroll");
            let mut steps = |comes: Option<usize>| -> Vec<f32> {
                put(&mut rt, from, &key, true);
                let step = |step| {
                    if comes == Some(step) {
                        rt.update(|s, _| s.fail(LONG));
                    }
                    rt.wheel(x + w / 2., y + h / 3., if down { -20. } else { 20. });
                    rt.frame(0.016);
                    offset(&rt)
                };
                (0..STEPS).map(step).collect()
            };
            let alone = steps(None);
            for comes in 0..STEPS {
                assert_eq!(steps(Some(comes)), alone, "{name} {view:?}, at {comes}");
            }
        }
    });
}

/// A message goes by itself as well. If the page is at its end, it comes back down
/// with that, and what comes there takes no press at once either.
#[test]
fn nothing_that_a_message_brings_as_it_goes_takes_a_press_at_once() {
    let fell = std::sync::atomic::AtomicUsize::new(0);
    in_every(&LOW, |view| {
        for name in ["preferences", "devices", "about"] {
            for (rests, wait) in [(true, 0.), (false, 0.), (false, 0.4), (false, 0.6)] {
                let mut rt = opened(name, view);
                fail(&mut rt, LONG);
                rt.update(|_, tx| tx.scroll_to_bottom_instant("dialog-scroll"));
                rt.frame(0.6);
                rt.frame(0.6);
                let [x, y, w, h] = rect(&rt, "dialog-scroll");
                let point = (x + w / 2., y + h / 2.);
                if rests {
                    hover(&mut rt, point);
                }
                let before = offset(&rt);
                rt.update(|s, _| s.clear_notice());
                rt.frame(0.016);
                if (offset(&rt) - before).abs() < 0.5 {
                    continue;
                }
                rt.frame(0.016);
                rt.frame(wait);
                click(&mut rt, point);
                let at = format!("{name} {view:?}, rests {rests}, {wait} s");
                assert_eq!(rt.state.steady.refused(), wait < 0.5, "{at}");
                fell.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
    });
    let fell = fell.into_inner();
    assert!(fell >= 20, "{fell}");
}

/// The page goes on at once, also when a longer message takes the place of one,
/// and then nothing moves and no frame is asked for.
#[test]
fn a_failure_leaves_the_window_at_rest() {
    in_every(&[LOW[0], LOW[4]], |view| {
        for name in ["about", "pages"] {
            let mut rt = opened(name, view);
            for _ in 0..5 {
                stroke(&mut rt, Key::Tab);
                rt.frame(0.3);
            }
            for words in [SHORT, LONG] {
                fail(&mut rt, words);
                rt.frame(0.6);
                rt.frame(0.6);
                let at = format!("{name} {view:?}, {} letters", words.len());
                assert!(!rt.animating(), "{at}");
                assert_eq!(rt.next_wake(), None, "{at}");
                let on = rt.elements().into_iter().find(|e| e.focused).unwrap();
                assert!(whole(&on), "{at}: {:?} {:?}", on.key, on.visible);
            }
        }
    });
}
