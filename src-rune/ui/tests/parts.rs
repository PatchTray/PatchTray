//! The parts that every surface is made of: their measures, what a screen
//! reader gets from them, and when they ask for frames.
use super::*;

type Parts = fn(&State) -> El;
thread_local! {
    static PARTS: std::cell::Cell<Parts> = const { std::cell::Cell::new(|_| el()) };
}
/// Parts by themselves in a window, set up as `view` sets up its own.
fn show(w: f32, h: f32, parts: Parts) -> Runtime<State> {
    fn alone(s: &State, cx: &mut Cx<State>) -> El {
        let _palette = ContrastScope::enter(s.contrast);
        cx.focus_ring(2., 1., ORANGE);
        cx.reduced_motion(cx.system_reduced_motion());
        cx.help_look(help_look());
        cx.zoom(s.settings.preferences.ui_scale as f32 / 100.);
        blink(s, cx);
        let (w, h) = cx.window_size();
        let parts = PARTS.get()(s);
        let root = col().key("alone").size(w, h).fill(BG).items_start();
        keep_blinking(cx);
        root.child(parts)
    }
    PARTS.set(parts);
    let app = App::new(AppSpec::new("Parts", (w, h), State::default, alone));
    let mut rt = app
        .on_key_capture(State::key_first)
        .headless_runtime((w, h), Env::new(true, 1.));
    rt.set_wall_time(START);
    rt.window_focus(true);
    settle(&mut rt);
    rt
}
/// The texts inside an element, in the order in which they are drawn.
fn words(rt: &Runtime<State>, e: &ElementInfo) -> Vec<ElementInfo> {
    let inside = format!("{}/", e.path);
    let mut all = now(rt);
    all.retain(|e| e.text.is_some() && e.path.starts_with(&inside));
    all
}
fn right(e: &ElementInfo) -> f32 {
    e.rect[0] + e.rect[2]
}
fn below(e: &ElementInfo) -> f32 {
    e.rect[1] + e.rect[3]
}
fn holds(outer: &ElementInfo, inner: &ElementInfo) -> bool {
    inner.rect[0] >= outer.rect[0] - 0.3
        && inner.rect[1] >= outer.rect[1] - 0.3
        && right(inner) <= right(outer) + 0.3
        && below(inner) <= below(outer) + 0.3
}

// ---- What says that there is more ----

/// It is as long as what shows is of the whole, never too short to be seen, and
/// at the end when that is.
#[test]
fn the_thumb_is_where_the_page_is() {
    assert_eq!(thumb([0., 100., 100.]), [0., 50.]);
    assert_eq!(thumb([50., 100., 100.]), [25., 50.]);
    assert_eq!(thumb([100., 100., 100.]), [50., 50.]);
    assert_eq!(thumb([9000., 9000., 100.]), [76., 24.]);
    for nothing_more in [[0., 0., 100.], [0., 0.4, 100.], [0., 50., 0.]] {
        assert_eq!(thumb(nothing_more), [0., 0.], "{nothing_more:?}");
    }
}

#[test]
fn a_hint_is_small_except_for_names() {
    let small = |line: &str| {
        let mut drawn = line.to_owned();
        for at in small_words(line) {
            let word = drawn[at.clone()].to_lowercase();
            drawn.replace_range(at, &word);
        }
        drawn
    };
    for (line, drawn) in [
        ("// Scales the Canvas.", "// scales the canvas."),
        ("Open ASIO in VoiceMeeter", "open ASIO in VoiceMeeter"),
        ("Press Ctrl+O. Then USB 2", "press Ctrl+O. then USB 2"),
        ("“Mix A” is MK2", "“mix a” is MK2"),
        ("", ""),
    ] {
        assert_eq!(small(line), drawn);
    }
}

// ---- The type scale ----

#[test]
fn a_column_is_as_wide_as_every_plan_takes_it_for() {
    const SAMPLE: &str = "Broadcast // 48000 hz [ + ] ———— × · 0.6";
    fn samples(_: &State) -> El {
        let sample = |key: &str, font| text(SAMPLE).key(key.to_owned()).font(font);
        col()
            .items_start()
            .child(sample("label", LABEL))
            .child(sample("code", CODE))
            .child(sample("tiny", TINY))
    }
    let mut rt = show(900., 300., samples);
    for scale in [85, 100, 110, 125, 150] {
        rt.update(|s, _| s.settings.preferences.ui_scale = scale);
        settle(&mut rt);
        for (key, column) in [("label", COLUMN), ("code", 7.2), ("tiny", 6.8)] {
            let width = get(&rt, key).rect[2] / SAMPLE.chars().count() as f32;
            assert!((width - column).abs() < 0.03, "{key} at {scale}: {width}");
        }
    }
}

#[test]
fn a_fact_is_as_high_as_it_says() {
    fn facts(_: &State) -> El {
        let one = |key: &str, value: El| fact("Name", value).key(key.to_owned());
        row()
            .items_start()
            .child(one("name", label("Speakers")))
            .child(one("value", readout("48000 hz")))
            .child(one("line", readout("48000 hz").font(TITLE)))
    }
    let rt = show(600., 200., facts);
    for (key, font) in [("name", BODY), ("value", CODE), ("line", TITLE)] {
        let (high, said) = (get(&rt, key).rect[3], fact_height(font));
        assert!((high - said).abs() < 0.05, "{key}: {high} is not {said}");
    }
}

#[test]
fn the_dashes_are_part_of_the_title() {
    let rt = show(600., 200., |_| section("Release notes").key("head"));
    let all = words(&rt, &get(&rt, "head"));
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].text.as_deref(), Some("————"));
    assert!(all.iter().all(|e| e.text_color == Some(INK)));
    // Only the title is heard.
    let heard = heard::names(&rt);
    assert_eq!(heard, ["Release notes"]);
}

// ---- Choices ----

/// Ten cells of different lengths. The one that is chosen follows the state.
fn ten(s: &State) -> El {
    let cells = (0..10).map(|i| {
        segment(
            format!("cell-{i}"),
            ["Any", "16", "Windows Audio"][i % 3],
            s.pages.slot == i,
            move |s: &mut State| s.pages.slot = i,
        )
    });
    col()
        .w(300.)
        .child(segmented("Channel", cells).key("cells"))
        .child(button("after", "after", |_| {}))
}

#[test]
fn nothing_changes_its_width_when_it_is_chosen() {
    let mut rt = show(600., 300., ten);
    let rects = |rt: &Runtime<State>| -> Vec<_> {
        (0..10)
            .map(|i| get(rt, &format!("cell-{i}")).rect)
            .collect()
    };
    let before = rects(&rt);
    for i in 0..10 {
        click(&mut rt, &format!("cell-{i}"));
        settle(&mut rt);
        assert_eq!(rt.state.pages.slot, i);
        assert_eq!(rects(&rt), before, "{i}");
        let cell = get(&rt, &format!("cell-{i}"));
        assert_eq!(cell.effective_fill, Some(ORANGE));
        assert_eq!(words(&rt, &cell)[0].text_color, Some(Color::BLACK));
    }

    // Nor does a command that is on or off by itself.
    let mut rt = show(600., 200., |s| {
        chip("mute", "Mute", s.contrast, |s| s.contrast = !s.contrast)
    });
    // Brackets say that it can be pressed, and it has them in both states.
    let drawn = |rt: &Runtime<State>| {
        let chip = get(rt, "mute");
        let word = words(rt, &chip).remove(0);
        (word.text, word.text_color, chip.effective_fill, chip.rect)
    };
    let off = drawn(&rt);
    assert_eq!((off.0.as_deref(), off.1), (Some("[ mute ]"), Some(MUTED)));
    click(&mut rt, "mute");
    settle(&mut rt);
    let on = drawn(&rt);
    assert_eq!((on.0.as_deref(), on.1), (Some("[ mute ]"), Some(ORANGE)));
    assert_ne!(
        on.2, off.2,
        "a tint, so that its colour does not say it alone"
    );
    assert_eq!(on.3, off.3);
}

#[test]
fn choices_wrap_and_none_is_cut() {
    let rt = show(600., 300., ten);
    let group = get(&rt, "cells");
    let cells: Vec<_> = (0..10).map(|i| get(&rt, &format!("cell-{i}"))).collect();
    for (i, cell) in cells.iter().enumerate() {
        assert!(whole(cell) && holds(&group, cell), "{i}: {:?}", cell.rect);
        assert!(cell.rect[2] >= 24. && cell.rect[3] >= 24.);
        let text = &words(&rt, cell)[0];
        assert!(!text.text_cut && holds(cell, text), "{i}");
    }
    for pair in cells.windows(2) {
        let [a, b] = pair else { unreachable!() };
        // They share one hairline: beside each other, or on two lines.
        let beside = (right(a) - b.rect[0] - 1.).abs() < 0.05 && a.rect[1] == b.rect[1];
        let under = (below(a) - b.rect[1] - 1.).abs() < 0.05 && b.rect[0] == cells[0].rect[0];
        assert!(beside || under, "{:?} {:?}", a.rect, b.rect);
    }
    let lines: std::collections::BTreeSet<_> = cells.iter().map(|c| c.rect[1] as i32).collect();
    assert!(lines.len() > 1, "they do wrap");
}

#[test]
fn a_choice_longer_than_its_line_keeps_both_ends() {
    let rt = show(600., 200., |_| {
        let name = "Microphone (USB Audio Device 2.0 with a long name)  ·  output 3 + 4";
        let cell = |i, name: &str| segment(format!("cell-{i}"), name, i == 0, |_| {});
        let cells = [cell(0, "Mix"), cell(1, name)];
        col()
            .w(260.)
            .child(segmented("Copy from", cells).key("cells"))
    });
    let (group, cell) = (get(&rt, "cells"), get(&rt, "cell-1"));
    assert!(holds(&group, &cell), "{:?} {:?}", group.rect, cell.rect);
    let text = &words(&rt, &cell)[0];
    assert!(text.text_cut && holds(&cell, text));
}

#[test]
fn choices_are_one_stop_for_the_keyboard() {
    let mut rt = show(600., 300., ten);
    let group = get(&rt, "cells");
    assert_eq!(group.role, "radiogroup");
    assert_eq!(group.accessible_name.as_deref(), Some("Channel"));
    stroke(&mut rt, Key::Tab);
    assert_eq!(focused(&rt).as_deref(), Some("cell-0"));
    stroke(&mut rt, Key::Right);
    settle(&mut rt);
    assert_eq!(focused(&rt).as_deref(), Some("cell-1"));
    assert_eq!(rt.state.pages.slot, 1, "the choice goes with the focus");
    stroke(&mut rt, Key::Tab);
    assert_eq!(focused(&rt).as_deref(), Some("after"));
}

#[test]
fn the_ring_of_a_choice_is_seen_on_both_fills() {
    for (key, ink) in [("cell-0", Color::BLACK), ("cell-1", ORANGE)] {
        let mut rt = show(600., 300., ten);
        rt.update(|s, tx| s.steady.tab_to(tx, key, true));
        settle(&mut rt);
        let cell = get(&rt, key);
        let rect = ring(&rt, ink, &cell).unwrap_or_else(|| panic!("{key}: no ring"));
        // Inside, so that no neighbour covers a side of it. It is on whole pixels.
        assert!(rect[0] >= cell.rect[0] - 0.6, "{key}: {rect:?}");
        assert!(rect[0] + rect[2] <= right(&cell) + 0.6, "{key}: {rect:?}");
    }
}

// ---- The switch row ----

#[test]
fn a_switch_row_is_one_target_with_a_name_and_a_description() {
    let mut rt = show(500., 200., |s| {
        settings_part(
            "Interface",
            [
                toggle(
                    "contrast",
                    "Stronger borders",
                    "Draws lighter edges around controls.",
                    s.contrast,
                    |s| s.contrast = !s.contrast,
                ),
                toggle_held(
                    "resume",
                    "Start audio",
                    "Save or open a preset first.",
                    Some("no saved preset"),
                    false,
                    |_| {},
                ),
            ],
        )
    });
    let row = get(&rt, "contrast");
    assert_eq!(row.role, "checkbox");
    let heard = heard::hear(&rt, "contrast");
    assert_eq!(heard.kind, "CheckBox");
    assert_eq!(heard.name, "Stronger borders");
    assert_eq!(heard.description, "Draws lighter edges around controls.");
    // Nothing but the name is drawn. The box is at the right end, and the name stops
    // before it.
    let texts = words(&rt, &row);
    let [title, word] = &texts[..] else {
        panic!("{texts:?}")
    };
    assert_eq!(title.text.as_deref(), Some("Stronger borders"));
    assert_eq!(word.text.as_deref(), Some("off"));
    assert!(right(title) < word.rect[0]);
    assert!(row.rect[3] >= 32., "{:?}", row.rect);
    // A state is under the name, and it is only read as a part of that.
    let texts = words(&rt, &get(&rt, "resume"));
    let [title, state, word] = &texts[..] else {
        panic!("{texts:?}")
    };
    assert_eq!(state.text.as_deref(), Some("[ no saved preset ]"));
    assert!(right(title) < word.rect[0] && right(state) < word.rect[0]);
    assert!(below(title) <= state.rect[1] + 0.05);
    let said = heard::hear(&rt, "resume");
    assert_eq!(said.name, "Start audio, no saved preset");
    assert_eq!(said.description, "Save or open a preset first.");
    let names = heard::names(&rt).into_iter();
    assert_eq!(
        names.filter(|name| name.contains("saved preset")).count(),
        1
    );
    // Every part of the row turns it.
    let (y, mut on) = (row.rect[1] + row.rect[3] / 2., false);
    for x in [
        row.rect[0] + 2.,
        row.rect[0] + row.rect[2] / 2.,
        right(&row) - 4.,
    ] {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        on = !on;
        assert_eq!(rt.state.contrast, on, "at {x}");
    }
    let word = &words(&rt, &get(&rt, "contrast"))[1];
    assert_eq!(word.text.as_deref(), Some("on"));
    assert_eq!(heard::faults(&rt), [String::new(); 0]);
}

#[test]
fn every_switch_of_the_app_says_what_it_does() {
    let mut seen = 0;
    for scene in ["preferences", "devices", "headphones", "updates"] {
        let mut rt = driver(scene, 1280., 1400.);
        for e in now(&rt).iter().filter(|e| e.role == "checkbox") {
            let key = e.key.as_deref().expect("a key");
            rt.update(|_, tx| tx.scroll_into_view(key));
            settle(&mut rt);
            let heard = heard::hear(&rt, key);
            assert!(heard.description.ends_with('.'), "{scene} {key}: {heard:?}");
            assert!(!heard.name.contains(&heard.description), "{scene} {key}");
            assert!(e.rect[2] >= 44. && e.rect[3] >= 28., "{scene} {key}");
            seen += 1;
        }
    }
    assert!(seen >= 11, "only {seen}");
}

// ---- States ----

#[test]
fn a_state_is_framed_in_its_own_ink() {
    let rt = show(500., 400., |_| {
        col()
            .w_full()
            .child(
                state("error", DANGER)
                    .key("error")
                    .child(para("It failed.")),
            )
            .child(state("empty", MUTED).key("empty"))
            .child(scanning("scanning").key("scanning"))
    });
    let edge = |key: &str| get(&rt, key).border_color.unwrap();
    for (key, ink) in [("error", DANGER), ("scanning", ORANGE), ("empty", LINE)] {
        let edge = edge(key);
        assert_eq!([edge.r, edge.g, edge.b], [ink.r, ink.g, ink.b], "{key}");
        let word = &words(&rt, &get(&rt, key))[0];
        assert_eq!(word.text, Some(format!("[ {key} ]")));
    }
    let mut names = heard::names(&rt);
    names.retain(|name| !name.is_empty());
    assert_eq!(names, ["Error", "It failed.", "Empty", "Scanning"]);
}

/// The three squares, by how much they are lit.
fn squares(rt: &Runtime<State>) -> Vec<f32> {
    let mut all = now(rt);
    all.retain(|e| e.rect[2] == 5. && e.rect[3] == 5.);
    all.iter().map(|e| e.fill.a).collect()
}
/// A loader at the top of a list that is longer than the window.
fn searching(_: &State) -> El {
    scroll("list").h_full().child(
        col()
            .w_full()
            .shrink_by(0.)
            .child(button("start", "start", |_| {}).shrink_by(0.))
            .child(scanning("scanning"))
            .child(el().h(900.).shrink_by(0.))
            .child(button("end", "end", |_| {}).shrink_by(0.)),
    )
}

#[test]
fn a_loader_blinks_at_the_pace_of_the_cables() {
    let mut rt = show(400., 300., searching);
    let first = squares(&rt);
    assert_eq!(first.len(), 3);
    assert!(first[0] != first[1] && first[1] != first[2], "{first:?}");
    // Two seconds with a rest of 80 ms between two steps.
    let count = frames(&mut rt, None);
    assert!((20..=26).contains(&count), "{count} frames");
    assert_ne!(squares(&rt), first);
}

#[test]
fn a_loader_that_may_not_move_or_is_out_of_sight_asks_for_nothing() {
    let still: [(&str, fn(&mut Runtime<State>)); 3] = [
        ("less motion", |rt| rt.set_system_reduced_motion(true)),
        ("the preference", |rt| {
            rt.update(|s, _| s.settings.preferences.native.still_cables = true)
        }),
        ("another window", |rt| rt.window_focus(false)),
    ];
    for (name, set) in still {
        let mut rt = show(400., 300., searching);
        assert!(rt.next_wake().is_some(), "it moves");
        set(&mut rt);
        settle(&mut rt);
        assert_eq!(frames(&mut rt, None), 0, "{name}");
        assert_eq!(squares(&rt), [1.; 3], "{name}");
    }
    // Scrolled away it is still there, and starts again when it comes back.
    let mut rt = show(400., 300., searching);
    for (key, moves) in [("end", false), ("start", true)] {
        rt.update(|_, tx| tx.scroll_into_view(key));
        settle(&mut rt);
        settle(&mut rt);
        assert_eq!(squares(&rt).len(), 3);
        assert_eq!(rt.next_wake().is_some(), moves, "{key}");
    }
    // A surface without one asks for nothing.
    let mut rt = show(400., 300., |_| state("empty", MUTED));
    assert_eq!(frames(&mut rt, None), 0);
}

#[test]
fn the_dialogs_have_a_loader_while_they_search() {
    let mut rt = driver("devices", 1280., 768.);
    assert!(squares(&rt).is_empty());
    change(&mut rt, |s| s.picker.scanning = true);
    settle(&mut rt);
    assert_eq!(squares(&rt).len(), 3);
    assert!(rt.next_wake().is_some());
    change(&mut rt, |s| s.picker.scanning = false);
    settle(&mut rt);
    assert_eq!(frames(&mut rt, None), 0);
}

#[test]
fn a_control_that_waits_can_still_be_read() {
    let rt = show(500., 200., |_| {
        toggle(
            "wait",
            "Start audio",
            "Connect a source first.",
            false,
            |_| {},
        )
        .pending(true)
    });
    let row = get(&rt, "wait");
    assert!(row.disabled && row.focusable);
    for surface in [BG, SURFACE] {
        for ink in [INK, MUTED] {
            let drawn = over(ink.alpha(row.opacity), surface);
            assert!(contrast(drawn, surface) >= 4.5);
        }
    }
}

// ---- Signs and tooltips ----

#[test]
fn every_sign_fits_its_control() {
    const SIGNS: [&str; 4] = ["[ × ]", "[ + ]", "[ - ]", "[ ! ]"];
    let shared = |a: &ElementInfo, b: &ElementInfo| {
        let wide = right(a).min(right(b)) - a.rect[0].max(b.rect[0]);
        let high = below(a).min(below(b)) - a.rect[1].max(b.rect[1]);
        wide.min(high)
    };
    let scenes = ["editor", "inspect", "routing", "preferences", "shortcuts"];
    let sizes = [
        (1280., 768., 100),
        (860., 560., 100),
        (533., 400., 100),
        (1280., 768., 150),
        (533., 400., 150),
    ];
    let (mut issues, mut seen) = (vec![], 0);
    for scene in scenes {
        for (w, h, scale) in sizes {
            let mut rt = driver(scene, w, h);
            change(&mut rt, |s| s.settings.preferences.ui_scale = scale);
            settle(&mut rt);
            let all = rt.elements();
            for (i, sign) in all.iter().enumerate() {
                // Nothing behind a dialog is a control.
                if sign.inert || !sign.text.as_deref().is_some_and(|t| SIGNS.contains(&t)) {
                    continue;
                }
                seen += 1;
                // The control it is in, and whatever stands beside that.
                let mut at = Some(i);
                while let Some(j) = at.filter(|j| !all[*j].focusable) {
                    at = all[j].parent;
                }
                let Some(at) = at else {
                    issues.push(format!("{scene} {w}x{h}: {} is no control", sign.path));
                    continue;
                };
                let control = &all[at];
                let place = format!("{scene} {w}x{h} at {scale}: {:?}", control.key);
                if !holds(control, sign) {
                    issues.push(format!("{place}: {:?} in {:?}", sign.rect, control.rect));
                }
                if control.rect[2] < 23.9 || control.rect[3] < 23.9 {
                    issues.push(format!("{place} is small: {:?}", control.rect));
                }
                let beside = all
                    .iter()
                    .filter(|e| e.focusable && e.parent == control.parent);
                for e in beside.filter(|e| e.path != control.path) {
                    if shared(e, control) > 1.1 {
                        issues.push(format!("{place} is over {:?}", e.key));
                    }
                }
            }
        }
    }
    assert!(seen > 60, "only {seen}");
    assert!(issues.is_empty(), "{}", issues.join("\n"));
}

#[test]
fn a_tooltip_with_more_than_a_name_is_also_heard() {
    // Signs in a small window, words in a large one.
    for (w, h) in [(533., 400.), (860., 560.), (1280., 768.)] {
        let rt = driver("editor", w, h);
        let save = heard::hear(&rt, "save");
        assert_eq!(save.name, "Save preset", "{w}");
        assert!(save.description.contains("Ctrl"), "{w}: {save:?}");
        if find(&rt, "to-tray").is_some() {
            let hide = heard::hear(&rt, "to-tray");
            assert!(hide.description.contains("keeps running"), "{w}: {hide:?}");
        }
        // A name alone is not said twice.
        let minimize = heard::hear(&rt, "minimize");
        assert_eq!(minimize.name, "Minimize");
        assert_eq!(minimize.description, "", "{w}");
    }
}

#[test]
fn a_tooltip_is_square_and_as_wide_as_its_name() {
    let boxes = |rt: &Runtime<State>| -> Vec<_> {
        let paint = |c: Color| [c.r, c.g, c.b].map(encoded);
        let same = |a: &[f32; 4], b: [f32; 3]| (0..3).all(|i| (a[i] - b[i]).abs() < 0.004);
        let all = rt.instances().iter();
        let all = all.filter(|it| same(&it.fill, paint(BG)) && it.fill[3] > 0.9);
        all.filter(|it| it.rect[3] < 40. && it.rect[2] < 120.)
            .map(|it| (it.rect, it.radii))
            .collect()
    };
    let mut rt = driver("editor", 1280., 768.);
    let before = boxes(&rt);
    focus(&mut rt, "undo");
    settle(&mut rt);
    let mut after = boxes(&rt);
    after.retain(|it| !before.contains(it));
    let [(rect, radii)] = after[..] else {
        panic!("{after:?}")
    };
    assert_eq!(radii, [0.; 4]);
    // `undo` in the label style, with room around it.
    assert!((rect[2] - 4. * COLUMN - 16.).abs() < 2.5, "{rect:?}");
}

// ---- Focus that is seen ----

/// A list that scrolls inside one that scrolls.
fn nested(_: &State) -> El {
    let filler = || el().h(600.).w_full().shrink_by(0.);
    let inner = scroll("inner").child(
        col()
            .shrink_by(0.)
            .child(filler())
            .child(button("deep", "deep", |_| {}).shrink_by(0.)),
    );
    let inner = col().w_full().h(120.).shrink_by(0.).child(inner);
    scroll("outer").h_full().child(
        col()
            .w_full()
            .shrink_by(0.)
            .child(button("first", "first", |_| {}))
            .child(filler())
            .child(inner)
            .child(filler()),
    )
}

#[test]
fn focus_that_code_moves_can_be_seen() {
    let seen = |rt: &Runtime<State>| {
        assert_eq!(focused(rt).as_deref(), Some("deep"));
        whole(&get(rt, "deep"))
    };
    let mut rt = show(400., 300., nested);
    // This is what the helper is for: by itself focus scrolls nothing.
    rt.update(|s, tx| s.steady.tab_to(tx, "deep", true));
    settle(&mut rt);
    assert!(!seen(&rt));

    for ring in [true, false] {
        let mut rt = show(400., 300., nested);
        rt.update(|_, tx| focus_in_view(tx, "deep", &["inner"], ring));
        settle(&mut rt);
        assert!(seen(&rt), "{:?}", get(&rt, "deep").visible);
        let e = get(&rt, "deep");
        assert_eq!(e.focus_visible, ring);
        // Something in view already stays where it is.
        let mut rt = show(400., 300., nested);
        let before = get(&rt, "first").rect;
        rt.update(|_, tx| focus_in_view(tx, "first", &[], ring));
        settle(&mut rt);
        assert_eq!(get(&rt, "first").rect, before);
    }
}

#[test]
fn the_parts_read_well() {
    let rt = show(700., 1200., |_| {
        let choices = || {
            let cell = |i: usize, name| segment(format!("rate-{i}"), name, i == 0, |_| {});
            [cell(0, "44100 hz"), cell(1, "48000 hz")]
        };
        col()
            .w_full()
            .gap(8.)
            .child(plate("Parts").key("plate"))
            .child(section("Section"))
            .child(lead("What a card is about"))
            .child(legend("Sample rate"))
            .child(segmented("Sample rate", choices()))
            .child(card().child(fact("Path", readout("C:\\Plug-ins"))))
            .child(hint("Needs the same sample rate in VoiceMeeter."))
            .child(state("error", DANGER).child(para("It failed.")))
            .child(scanning("scanning"))
            .child(danger("delete", "delete", |_| {}))
            .child(primary("go", "go", |_| {}))
            .child(tool("close", "Close", CLOSE, |_| {}))
            .child(switch("mute", "Mute", true, |_| {}))
    });
    assert_eq!(heard::faults(&rt), [String::new(); 0]);
    let hint = heard::names(&rt);
    let hint = hint.iter().find(|name| name.contains("rate in")).unwrap();
    assert_eq!(hint, "Needs the same sample rate in VoiceMeeter.");
}
