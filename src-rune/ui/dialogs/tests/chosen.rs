//! `in: usb microphone  out: headphones` above the answers of the first run: it is there
//! where the two lists are not in sight together, and each half leads to its list.
use super::super::device::tests::{faults, focused, in_reach, press_at, show, whole};
use super::*;
use rune::ElementInfo;

const LINE: &str = "chosen-route";
const HALVES: [&str; 2] = ["chosen-input", "chosen-output"];
const VIEWS: [(u32, (f32, f32)); 8] = [
    (100, (1280., 768.)),
    (100, (860., 560.)),
    (100, (640., 480.)),
    (100, (533., 400.)),
    (150, (1280., 768.)),
    (150, (860., 560.)),
    (150, (640., 700.)),
    (150, (533., 400.)),
];
/// 355 by 267 points.
const LEAST: (u32, (f32, f32)) = VIEWS[7];

fn find(rt: &Runtime<State>, key: &str) -> Option<ElementInfo> {
    let mut all = rt.elements().into_iter();
    all.find(|e| e.key.as_deref() == Some(key) && !e.exiting)
}
fn rest(rt: &mut Runtime<State>) {
    rt.frame(0.6);
    rt.frame(0.6);
}
fn reads(rt: &Runtime<State>, key: &str) -> String {
    let inside = format!("{}/", find(rt, key).unwrap().path);
    let all = rt.elements().into_iter();
    let texts = all.filter(|e| e.path.starts_with(&inside));
    let texts: Vec<_> = texts.filter_map(|e| e.text).collect();
    texts.join(" ").to_lowercase()
}
fn chosen(rt: &Runtime<State>) -> [Option<String>; 2] {
    let picker = &rt.state.picker;
    let output = picker.device().and_then(|d| d.output_endpoint_id.clone());
    [picker.input.clone(), output]
}

#[test]
fn it_is_there_where_the_lists_are_not_in_sight_together() {
    let mut seen = [0; 2];
    for scene in ["setup", "welcome", "studio", "virtual-cable-setup"] {
        for open in [false, true] {
            for view in VIEWS {
                let mut rt = show(scene, move |s| s.show_details(open), view);
                rest(&mut rt);
                let case = format!("{scene} {view:?}, details {open}");
                let lists = ["input-choices", "output-choices"].map(|key| find(&rt, key));
                let [Some(input), Some(output)] = lists else {
                    panic!("{case}: no lists");
                };
                let beside = input.rect[1] == output.rect[1];
                let there = find(&rt, LINE);
                seen[usize::from(there.is_some())] += 1;
                let Some(there) = there else {
                    // Nothing has to be scrolled for the other half of the route.
                    assert!(beside || whole(&input) && whole(&output), "{case}");
                    continue;
                };
                assert!(!beside && whole(&there), "{case}: {:?}", there.rect);
                // It is at the end of the page, right above the answers.
                let start = find(&rt, "choose-start").unwrap();
                assert!(there.rect[1] + there.rect[3] <= start.rect[1], "{case}");
                let page = find(&rt, "dialog-scroll").unwrap().rect;
                assert!(page[1] + page[3] <= there.rect[1] + 0.6, "{case}");
                for (key, mark) in HALVES.into_iter().zip(["in:", "out:"]) {
                    assert!(whole(&find(&rt, key).unwrap()), "{case}");
                    assert!(reads(&rt, key).starts_with(mark), "{case}");
                }
                let faults = faults(&rt);
                assert!(faults.is_empty(), "{case}: {faults:#?}");
            }
        }
    }
    assert!(seen.iter().all(|times| *times > 3), "{seen:?}");
    // In the settings the strip of the window has the route, and a driver is one row.
    for scene in ["devices", "setup-asio"] {
        let mut rt = show(scene, |_| {}, LEAST);
        rest(&mut rt);
        assert!(find(&rt, LINE).is_none(), "{scene}");
    }
}

/// What it reads is what is chosen, and it says so where one half is still missing.
#[test]
fn it_names_what_is_chosen() {
    let mut rt = show("setup", |_| {}, LEAST);
    rest(&mut rt);
    assert_eq!(
        HALVES.map(|key| reads(&rt, key)),
        ["in: choose", "out: choose"]
    );
    let names = HALVES.map(|key| heard::hear(&rt, key).name);
    assert_eq!(names, ["Choose an input", "Choose an output"]);
    let (_, at) = in_reach(&rt, &["input-0"]).pop().unwrap();
    press_at(&mut rt, at);
    rest(&mut rt);
    assert_eq!(reads(&rt, "chosen-input"), "in: usb microphone");
    assert_eq!(
        heard::hear(&rt, "chosen-input").name,
        "Input: USB microphone"
    );
    assert_eq!(reads(&rt, "chosen-output"), "out: choose");

    let mut rt = show("welcome", |_| {}, LEAST);
    rest(&mut rt);
    let names = HALVES.map(|key| heard::hear(&rt, key).name);
    assert_eq!(
        names,
        ["Input: USB microphone", "Output: Headphones (USB DAC)"]
    );
    // The whole name is there for a pointer, too.
    let help = find(&rt, "chosen-output").unwrap().help;
    assert_eq!(help.as_deref(), Some("Headphones (USB DAC)"));
    let group = heard::hear(&rt, LINE);
    assert_eq!((group.kind, &*group.name), ("Group", "Chosen devices"));
}

/// By the pointer and by the keys. It only shows the list: nothing is chosen or started.
#[test]
fn each_half_leads_to_its_list() {
    for scene in ["welcome", "studio"] {
        for keys in [false, true] {
            let mut rt = show(scene, |_| {}, LEAST);
            rest(&mut rt);
            let before = chosen(&rt);
            // The output is out of sight at first, and the input is after that.
            for (key, side) in [HALVES[1], HALVES[0]].into_iter().zip(["output", "input"]) {
                let case = format!("{scene} {key}, by keys {keys}");
                let place = super::super::device::place(&rt.state, side == "input");
                let [_, row] = place.unwrap_or_else(|| panic!("{case}: nothing is chosen"));
                let seen = find(&rt, &row).is_some_and(|row| whole(&row));
                assert!(side == "input" || !seen, "{case}: in sight before");
                if keys {
                    rt.update(move |s, tx| s.steady.tab_to(tx, key, true));
                    rt.frame(0.016);
                    stroke(&mut rt, Key::Enter);
                } else {
                    let (_, at) = in_reach(&rt, &[key]).pop().unwrap();
                    press_at(&mut rt, at);
                }
                rest(&mut rt);
                let now = find(&rt, &row).unwrap();
                assert!(whole(&now), "{case}: {:?} of {:?}", now.visible, now.rect);
                assert_eq!(focused(&rt), Some(row), "{case}");
                assert_eq!(chosen(&rt), before, "{case}");
                assert_eq!(rt.state.dialog, Dialog::Devices, "{case}");
                assert!(!rt.state.started(), "{case}");
            }
        }
    }
    // Before there is a choice it is the list itself.
    let mut rt = show("setup", |_| {}, LEAST);
    rest(&mut rt);
    for (key, side) in [HALVES[1], HALVES[0]].into_iter().zip(["output", "input"]) {
        let (_, at) = in_reach(&rt, &[key]).pop().unwrap();
        press_at(&mut rt, at);
        rest(&mut rt);
        let list = find(&rt, &format!("{side}-choices")).unwrap();
        assert!(list.visible[3] > 38., "{side}: {:?}", list.visible);
        assert_eq!(chosen(&rt), [None, None]);
    }
}

/// A search can leave out every row that somebody could mean. Then a half leads to the
/// first one that is there, or to the field with the search.
#[test]
fn each_half_leads_into_a_list_that_a_search_has_narrowed() {
    type Search = fn(&mut State);
    // What is searched for on each side, and whether that leaves a row.
    let searches: [(&str, Search, [bool; 2]); 4] = [
        (
            "one row each",
            |s| {
                s.input_search = rune::TextEdit::new("webcam");
                s.output_search = rune::TextEdit::new("headset");
            },
            [true; 2],
        ),
        (
            "no row at all",
            |s| {
                s.input_search = rune::TextEdit::new("no such device");
                s.output_search = rune::TextEdit::new("no such device");
            },
            [false; 2],
        ),
        (
            "no input",
            |s| s.input_search = rune::TextEdit::new("no such device"),
            [false, true],
        ),
        (
            "no output",
            |s| s.output_search = rune::TextEdit::new("no such device"),
            [true, false],
        ),
    ];
    let mut out = 0;
    for (name, search, left) in searches {
        for missing in ["nothing", "input", "output"] {
            for keys in [false, true] {
                let mut rt = show("studio", |_| {}, LEAST);
                rt.update(move |s, _| {
                    match missing {
                        "input" => s.picker.input = None,
                        "output" => s.picker.selected = None,
                        _ => {}
                    }
                    search(s);
                });
                rest(&mut rt);
                let before = chosen(&rt);
                let halves = [(1, "output"), (0, "input"), (1, "output")];
                for (half, side) in halves {
                    let key = HALVES[half];
                    let case = format!("{name} {key}, {missing} missing, by keys {keys}");
                    // There are no outputs before there is an input.
                    if half == 1 && rt.state.picker.outputs().is_empty() {
                        assert_eq!(missing, "input", "{case}");
                        continue;
                    }
                    if keys {
                        rt.update(move |s, tx| s.steady.tab_to(tx, key, true));
                        rt.frame(0.016);
                        stroke(&mut rt, Key::Enter);
                    } else {
                        let (_, at) = in_reach(&rt, &[key]).pop().unwrap();
                        press_at(&mut rt, at);
                    }
                    rest(&mut rt);
                    let on = focused(&rt).unwrap_or_else(|| panic!("{case}: no focus"));
                    let now = find(&rt, &on).unwrap();
                    // To the pixel, which is two thirds of a point here.
                    let sizes = now.visible.iter().zip(now.rect);
                    let near = sizes.map(|(a, b)| (a - b).abs()).fold(0., f32::max) < 0.7;
                    assert!(near, "{case}: {on} {:?} of {:?}", now.visible, now.rect);
                    // The chosen one stays in its list, whatever is searched for.
                    let some = left[half] || missing != side;
                    if some {
                        let row = on.strip_prefix(&format!("{side}-"));
                        let row = row.and_then(|row| row.parse::<usize>().ok());
                        assert!(row.is_some(), "{case}: on {on}");
                    } else {
                        assert_eq!(on, format!("field-{side}s"), "{case}");
                    }
                    // Of the rows that are there it is the chosen one, or the first.
                    let list = find(&rt, &format!("{side}-choices")).unwrap();
                    let inside = format!("{}/", list.path);
                    let all = rt.elements().into_iter();
                    let rows = all.filter(|e| e.path.starts_with(&inside) && e.focusable);
                    let rows: Vec<_> = rows
                        .filter(|e| e.key.as_ref().is_some_and(|key| key.starts_with(side)))
                        .collect();
                    let name = heard::hear(&rt, key).name;
                    let name = name.split_once(": ").map(|(_, name)| name.to_owned());
                    let first = rows.iter().find(|row| {
                        let row = row.accessible_name.as_deref().unwrap_or_default();
                        name.as_ref()
                            .is_some_and(|name| row.contains(name.as_str()))
                    });
                    let first = first.or(rows.first()).and_then(|row| row.key.clone());
                    assert_eq!(first.is_some(), some, "{case}: {first:?}");
                    out += usize::from(!some);
                    assert!(first.is_none_or(|first| first == on), "{case}: on {on}");
                    assert_eq!(chosen(&rt), before, "{case}");
                }
            }
        }
    }
    assert!(out > 0);
}
