//! Tests of the independent review `beh8`: behaviour and safety of the main window.
use super::*;
use std::collections::BTreeSet;

type Stage = fn(&mut State);

/// The window as the application runs it: its poll, its keys and its menus.
fn real(stage: Stage, (w, h): (f32, f32)) -> Runtime<State> {
    let spec = AppSpec {
        poll: Some(State::poll),
        on_key: Some(State::key_down),
        ..AppSpec::new("PatchTray beh8", (w, h), State::default, view)
    };
    let app = menu::wire(App::new(spec)).init(move || {
        let mut s = State::default();
        stage(&mut s);
        s
    });
    let mut rt = app.headless_runtime((w, h), Env::new(true, 1.));
    rt.set_wall_time(START);
    rt.window_focus(true);
    rt.frame(0.);
    calm(&mut rt);
    rt
}
/// Past every transition, shield and double click.
fn calm(rt: &mut Runtime<State>) {
    rt.frame(0.016);
    rt.frame(0.6);
    rt.frame(0.016);
}
fn restage(rt: &mut Runtime<State>, stage: Stage) {
    rt.pointer_move(1., 1.);
    rt.update(|s, tx| {
        *s = State::default();
        stage(s);
        tx.blur();
    });
    calm(rt);
}
fn tap(rt: &mut Runtime<State>, (x, y): (f32, f32)) {
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.016);
}
fn scene_of(name: &str) -> Stage {
    crate::scenes::SCENES
        .iter()
        .find(|(n, _)| *n == name)
        .expect("a scene")
        .1
}
/// Everything that matters to a person who plays through this patch.
#[derive(Clone, PartialEq, Debug)]
struct Sound {
    cables: BTreeSet<String>,
    nodes: BTreeSet<String>,
    levels: [String; 3],
    preset: Option<String>,
    params: Vec<String>,
    status: String,
}
fn sound(s: &State) -> Sound {
    let g = &s.editor.graph;
    let name = |id: &str| g.node(id).map_or("?".into(), |n| n.name.clone());
    let cables = g.connections.iter();
    let cables = cables.map(|c| {
        format!(
            "{}>{} {:?}",
            name(&c.source),
            name(&c.target),
            g.channel_pairs(c)
        )
    });
    let nodes = g.nodes.iter().map(|n| {
        let (byp, mute) = (n.bypassed, n.muted);
        format!("{} byp={byp} mute={mute} {:?}", n.name, n.binding)
    });
    let params = g.nodes.iter().filter(|n| n.kind == Kind::Plugin);
    let params = params.flat_map(|n| {
        let ids = s.param_ids(&n.id).to_vec();
        let own = n.name.clone();
        ids.into_iter().map(move |i| (own.clone(), n.id.clone(), i))
    });
    let params = params
        .filter_map(|(own, id, i)| Some(format!("{own}/{i}={:.4}", s.params.param(&id, i)?.value)));
    Sound {
        cables: cables.collect(),
        nodes: nodes.collect(),
        levels: [
            s.session.input_gain,
            s.session.output_gain,
            s.headphones.gain,
        ]
        .map(|v| format!("{v:.1}")),
        preset: s.files.current.clone(),
        params: params.collect(),
        status: format!("{:?}", s.session.status),
    }
}
fn differ(a: &Sound, b: &Sound) -> String {
    let mut out = vec![];
    let set = |what: &str, a: &BTreeSet<String>, b: &BTreeSet<String>, out: &mut Vec<String>| {
        for x in a.difference(b) {
            out.push(format!("{what} -{x}"));
        }
        for x in b.difference(a) {
            out.push(format!("{what} +{x}"));
        }
    };
    set("cable", &a.cables, &b.cables, &mut out);
    set("node", &a.nodes, &b.nodes, &mut out);
    if a.levels != b.levels {
        out.push(format!("levels {:?} to {:?}", a.levels, b.levels));
    }
    if a.preset != b.preset {
        out.push(format!("preset {:?} to {:?}", a.preset, b.preset));
    }
    if a.status != b.status {
        out.push(format!("status {} to {}", a.status, b.status));
    }
    for (x, y) in a.params.iter().zip(&b.params).filter(|(x, y)| x != y) {
        out.push(format!("param {x} to {y}"));
    }
    out.join("; ")
}
/// The control that a press at this point reaches, as `elements` has it: the
/// last one in the tree that contains the point and can be pressed.
fn under(rt: &Runtime<State>, (x, y): (f32, f32)) -> String {
    let all = now(rt);
    let hit = all.iter().rev().find(|e| {
        let [l, t, w, h] = e.visible;
        (e.focusable || e.key.as_deref() == Some("second-press"))
            && x >= l
            && y >= t
            && x < l + w
            && y < t + h
    });
    hit.and_then(|e| e.key.clone())
        .unwrap_or_else(|| "(nothing)".into())
}
/// Every control in sight, and where to press it.
fn targets(rt: &Runtime<State>) -> Vec<(String, (f32, f32))> {
    let mut all = vec![];
    for e in now(rt) {
        let [l, t, w, h] = e.visible;
        let Some(key) = e
            .key
            .filter(|_| e.focusable && !e.disabled && w > 3. && h > 3.)
        else {
            continue;
        };
        // A wide one also near its ends, where something else can come up.
        let wide = if w > 90. {
            vec![0.12, 0.5, 0.88]
        } else {
            vec![0.5]
        };
        for part in wide {
            let at = (l + w * part, t + h / 2.);
            if key.ends_with(|c: char| ('3'..='9').contains(&c))
                && ["plugin-", "details-", "route-", "start-"]
                    .iter()
                    .any(|k| key.starts_with(k))
            {
                continue;
            }
            if under(rt, at) == key {
                all.push((key.clone(), at));
            }
        }
    }
    all
}

/// The head, the rail and the strip are the same in every stage.
fn worth(stage: &str, (_, at): &(String, (f32, f32)), h: f32) -> bool {
    ["library", "message", "stop unconfirmed"].contains(&stage)
        || at.1 > 44. && at.1 < h - 30. && at.0 > 53.
}

// ---- What a second click does ----

fn board_of(s: &mut State, effects: usize) {
    scene_of("editor")(s);
    let mut graph = s.editor.graph.clone();
    for i in 1..effects {
        let name = format!("Effect {i}");
        graph
            .insert_plugin(&format!("C:/Fx/{i}.vst3"), &name, None)
            .unwrap();
    }
    s.editor.load(graph.clone());
    s.session.committed = Some(graph);
    s.sync_graph();
}
fn three(s: &mut State) {
    board_of(s, 3);
}
fn first_effect(s: &State) -> String {
    let mut nodes = s.editor.graph.nodes.iter();
    nodes.find(|n| n.kind == Kind::Plugin).unwrap().id.clone()
}
const STAGES: &[(&str, Stage)] = &[
    ("library", |s| scene_of("editor")(s)),
    ("three effects", three),
    ("three effects, routing", |s| {
        three(s);
        s.panel(Panel::Routing);
    }),
    ("six effects, routing", |s| {
        board_of(s, 6);
        s.panel(Panel::Routing);
    }),
    ("presets", |s| {
        three(s);
        s.files.presets = ["Alpha", "Broadcast", "Church"].map(String::from).to_vec();
        s.panel(Panel::Presets);
    }),
    ("no panel", |s| {
        three(s);
        s.sidebar = false;
    }),
    ("inspector of an effect", |s| {
        three(s);
        let id = first_effect(s);
        s.select(&id, false);
    }),
    ("inspector of the output", |s| {
        three(s);
        s.select("device-output-1", false);
    }),
    ("inspector of a cable", |s| {
        three(s);
        let c = s.editor.graph.connections[0].clone();
        s.select_wire(&c.source, &c.target);
    }),
    ("inspector of a cable, routing", |s| {
        three(s);
        s.panel(Panel::Routing);
        let c = s.editor.graph.connections[1].clone();
        s.select_wire(&c.source, &c.target);
    }),
    ("message", |s| {
        three(s);
        let id = first_effect(s);
        s.select(&id, false);
        s.fail("The driver has not confirmed that audio stopped. Choose Retry stop or quit PatchTray. No device switch will run.");
    }),
    ("message, no inspector", |s| {
        three(s);
        s.notice("Plug-in added. Start audio to load its controls.");
    }),
    ("message, a long one", |s| {
        three(s);
        s.fail("The device reported a problem. ".repeat(14));
    }),
    ("stop unconfirmed", |s| {
        three(s);
        s.session.status = Status::Stopping;
        s.session.running = false;
        s.session.stop_deadline = None;
        s.fail("The driver has not confirmed that audio stopped. Choose Retry stop or quit PatchTray. No device switch will run.");
    }),
    ("edits pending", |s| {
        three(s);
        let c = s.editor.graph.connections[1].clone();
        let mut g = s.editor.graph.clone();
        g.disconnect(&c.source, &c.target);
        s.editor.commit(g, true);
        s.session.changed = true;
    }),
];

fn sweep(sizes: &[(f32, f32)], scale: u32) {
    for (name, stage) in STAGES {
        let mut rt = real(*stage, sizes[0]);
        for &(w, h) in sizes {
            rt.set_viewport((w, h), 1.);
            let again = |rt: &mut Runtime<State>| {
                restage(rt, *stage);
                if scale != 100 {
                    rt.update(|s, _| s.settings.preferences.ui_scale = scale);
                    calm(rt);
                }
            };
            again(&mut rt);
            for (key, at) in targets(&rt).into_iter().filter(|t| worth(name, t, h)) {
                // Zoom applies to what the tree says, and to the pointer alike.
                again(&mut rt);
                tap(&mut rt, at);
                calm(&mut rt);
                let one = sound(&rt.state);
                let dialog = rt.state.dialog;
                again(&mut rt);
                tap(&mut rt, at);
                rt.frame(0.06);
                rt.frame(0.06);
                let second = under(&rt, at);
                tap(&mut rt, at);
                calm(&mut rt);
                let two = sound(&rt.state);
                if two != one {
                    let what = differ(&one, &two);
                    let same = if second == key { "same" } else { "OTHER" };
                    println!("CLICK {same} | {name} {w}x{h}@{scale} | {key} then {second} | {what} | {dialog:?} {:?}", rt.state.dialog);
                }
            }
        }
        println!("CLICK done {name}");
    }
}
#[test]
#[ignore = "prints a list for a person to read, and takes minutes"]
fn sweep_of_second_clicks_a() {
    sweep(&[(1280., 768.), (1200., 700.), (853., 512.)], 100);
}
#[test]
#[ignore = "prints a list for a person to read, and takes minutes"]
fn sweep_of_second_clicks_b() {
    sweep(
        &[(1600., 900.), (640., 480.), (533., 400.), (355., 267.)],
        100,
    );
}

// ---- Menus ----

fn right(rt: &mut Runtime<State>, (x, y): (f32, f32)) {
    rt.pointer_move(x, y);
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(0.016);
}
fn is_menu(rt: &Runtime<State>) -> bool {
    find(rt, "menu").is_some()
}
/// Opens each menu that a click or a right click has, and presses once more in the
/// same place, by either button, before anyone could have read it.
fn menus_under_the_pointer(sizes: &[(f32, f32)]) {
    for (name, stage) in STAGES {
        let mut rt = real(*stage, sizes[0]);
        for &(w, h) in sizes {
            rt.set_viewport((w, h), 1.);
            restage(&mut rt, *stage);
            for (key, at) in targets(&rt).into_iter().filter(|t| worth(name, t, h)) {
                for (how, open) in [
                    ("left", tap as fn(&mut Runtime<State>, (f32, f32))),
                    ("right", right),
                ] {
                    restage(&mut rt, *stage);
                    let before = sound(&rt.state);
                    open(&mut rt, at);
                    if !is_menu(&rt) {
                        continue;
                    }
                    let opened = sound(&rt.state);
                    if opened != before {
                        println!(
                            "MENU opening it did | {name} {w}x{h} | {how} {key} | {}",
                            differ(&before, &opened)
                        );
                    }
                    let menu = get(&rt, "menu").visible;
                    let over = at.0 >= menu[0]
                        && at.0 < menu[0] + menu[2]
                        && at.1 >= menu[1]
                        && at.1 < menu[1] + menu[3];
                    rt.frame(0.06);
                    rt.frame(0.06);
                    let line = under(&rt, at);
                    let (panel, dialog, message) =
                        (rt.state.panel, rt.state.dialog, rt.state.message.clone());
                    for again in ["left", "right"] {
                        restage(&mut rt, *stage);
                        open(&mut rt, at);
                        rt.frame(0.06);
                        rt.frame(0.06);
                        if again == "left" {
                            tap(&mut rt, at)
                        } else {
                            right(&mut rt, at)
                        }
                        calm(&mut rt);
                        let after = sound(&rt.state);
                        if after != before {
                            println!("MENU second {again} | {name} {w}x{h} | {how} {key} at {at:?} on {line} | {}", differ(&before, &after));
                        } else if over
                            && (rt.state.dialog != dialog
                                || rt.state.panel != panel
                                || rt.state.message != message)
                        {
                            println!("MENU second {again} did something else | {name} {w}x{h} | {how} {key} on {line} | {:?} {:?} {:?}", rt.state.dialog, rt.state.panel, rt.state.message);
                        } else if over && again == "left" && !is_menu(&rt) {
                            println!("MENU second {again} chose or closed | {name} {w}x{h} | {how} {key} on {line}");
                        }
                    }
                }
            }
        }
    }
}
#[test]
#[ignore = "prints a list for a person to read, and takes minutes"]
fn sweep_of_menus_a() {
    menus_under_the_pointer(&[(1280., 768.), (853., 512.)]);
}
#[test]
#[ignore = "prints a list for a person to read, and takes minutes"]
fn sweep_of_menus_b() {
    menus_under_the_pointer(&[(533., 400.), (355., 267.)]);
}

// ---- Delete and Backspace ----

/// Presses each control, by the keyboard and by the pointer, and then Delete twice.
fn sweep_of_delete(sizes: &[(f32, f32)]) {
    for (name, stage) in STAGES {
        let mut rt = real(*stage, sizes[0]);
        for &(w, h) in sizes {
            rt.set_viewport((w, h), 1.);
            restage(&mut rt, *stage);
            let mut seen = BTreeSet::new();
            for (key, at) in targets(&rt).into_iter().filter(|t| worth(name, t, h)) {
                if !seen.insert(key.clone()) {
                    continue;
                }
                for (how, press) in [("Enter", true), ("click", false)] {
                    restage(&mut rt, *stage);
                    if press {
                        rt.update(|s, tx| s.steady.tab_to(tx, key.clone(), true));
                        rt.frame(0.016);
                        if focused(&rt).as_deref() != Some(key.as_str()) {
                            continue;
                        }
                        stroke(&mut rt, Key::Enter);
                    } else {
                        tap(&mut rt, at);
                    }
                    calm(&mut rt);
                    let mut last = sound(&rt.state);
                    let mut on = focused(&rt);
                    for nth in 1..=2 {
                        let selected = rt.state.editor.selected.clone();
                        stroke(&mut rt, Key::Delete);
                        calm(&mut rt);
                        let next = sound(&rt.state);
                        if next != last {
                            println!("DELETE {nth} | {name} {w}x{h} | {how} {key} | focus {on:?} selected {selected:?} | {}", differ(&last, &next));
                        }
                        last = next;
                        on = focused(&rt);
                    }
                }
            }
        }
    }
}
#[test]
#[ignore = "prints a list for a person to read, and takes minutes"]
fn sweep_of_delete_a() {
    sweep_of_delete(&[(1280., 768.), (853., 512.)]);
}
#[test]
#[ignore = "prints a list for a person to read, and takes minutes"]
fn sweep_of_delete_b() {
    sweep_of_delete(&[(1600., 900.), (533., 400.)]);
}

// ---- What moves under a pointer that rests ----

type Change = fn(&mut State);
/// What the application does by itself while a person is about to press.
const CHANGES: &[(&str, Change)] = &[
    ("a notice", |s| s.notice("Audio stopped.")),
    ("a failure", |s| {
        s.fail("The driver has not confirmed that audio stopped. Choose Retry stop or quit PatchTray. No device switch will run.")
    }),
    ("a long failure", |s| {
        s.fail("The device reported a problem. ".repeat(14))
    }),
    ("the notice goes", |s| s.clear_notice()),
    ("a scan ends", |s| {
        let mut plugins = s.files.plugins.clone();
        let mut more = plugins[0].clone();
        more.name = "AAA first".into();
        more.path = "C:/Fx/aaa.vst3".into();
        plugins.insert(0, more);
        s.files.plugins = plugins;
        s.files.index = Default::default();
        s.files.scanning = false;
    }),
];
/// A press that was aimed at one control, just as something else comes there.
fn sweep_of_moves(sizes: &[(f32, f32)]) {
    for (name, stage) in STAGES {
        let mut rt = real(*stage, sizes[0]);
        for &(w, h) in sizes {
            rt.set_viewport((w, h), 1.);
            restage(&mut rt, *stage);
            let all = targets(&rt);
            for (what, change) in CHANGES {
                restage(&mut rt, *stage);
                rt.update(|s, _| change(s));
                rt.frame(0.016);
                rt.frame(0.1);
                let other: Vec<_> = all
                    .iter()
                    .filter(|(key, at)| under(&rt, *at) != *key)
                    .cloned()
                    .collect();
                for (key, at) in other {
                    restage(&mut rt, *stage);
                    rt.pointer_move(at.0, at.1);
                    rt.frame(0.016);
                    rt.update(|s, _| change(s));
                    rt.frame(0.016);
                    rt.frame(0.1);
                    let now = under(&rt, at);
                    let before = sound(&rt.state);
                    tap(&mut rt, at);
                    calm(&mut rt);
                    let after = sound(&rt.state);
                    if after != before {
                        println!(
                            "MOVED {what} | {name} {w}x{h} | meant {key}, met {now} | {}",
                            differ(&before, &after)
                        );
                    }
                }
            }
        }
    }
}
#[test]
#[ignore = "prints a list for a person to read, and takes minutes"]
fn sweep_of_moves_a() {
    sweep_of_moves(&[(1280., 768.), (1200., 700.), (853., 512.)]);
}

/// A first click on a card refits the patch. What is under the pointer then, for a
/// click that is too late to be the second of a pair.
#[test]
#[ignore = "prints a list for a person to read, and takes minutes"]
fn sweep_of_the_refit() {
    for &(w, h) in &[
        (1280., 768.),
        (1600., 900.),
        (1200., 700.),
        (1024., 640.),
        (853., 512.),
    ] {
        for (name, stage) in &[STAGES[1], STAGES[3], STAGES[5]] {
            let mut rt = real(*stage, (w, h));
            for card in now(&rt)
                .into_iter()
                .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("node-")))
            {
                let [l, t, cw, ch] = card.visible;
                let key = card.key.unwrap();
                for (i, j) in (0..9).flat_map(|i| (0..8).map(move |j| (i, j))) {
                    let at = (
                        l + cw * (i as f32 + 0.5) / 9.,
                        t + ch * (j as f32 + 0.5) / 8.,
                    );
                    restage(&mut rt, *stage);
                    if under(&rt, at) != key {
                        continue;
                    }
                    let zoom = rt.state.editor.camera.zoom;
                    tap(&mut rt, at);
                    calm(&mut rt);
                    let met = under(&rt, at);
                    if met == key || met == "board" || met == "(nothing)" {
                        continue;
                    }
                    let before = sound(&rt.state);
                    tap(&mut rt, at);
                    calm(&mut rt);
                    let after = sound(&rt.state);
                    if after != before {
                        println!("REFIT | {name} {w}x{h} | {key} then {met} zoom {zoom:.2} to {:.2} | {}", rt.state.editor.camera.zoom, differ(&before, &after));
                    }
                }
            }
        }
    }
}

// ---- Levels ----

/// A level that is turned down goes down, whatever the application is busy with.
#[test]
fn a_level_can_be_turned_down_while_a_route_is_being_applied() {
    let mut wrong = vec![];
    // Each with the level that it sets.
    for (key, own) in [("fader-in", 0), ("fader-out", 1), ("master-level", 1)] {
        let mut rt = levels_driver("editor");
        set_levels(&mut rt, 0.);
        // As `apply` leaves it while the driver opens another device.
        rt.update(|s, _| {
            s.session.pending = true;
            s.session.status = Status::Applying;
            s.session.restore_level = Some((0., 0.));
        });
        rt.frame(0.016);
        let before = levels(&rt);
        let off = get(&rt, key).disabled;
        rt.update(|s, tx| s.steady.tab_to(tx, key, true));
        rt.frame(0.016);
        stroke(&mut rt, Key::PageDown);
        let paged = levels(&rt);
        if paged[own] >= before[own] {
            wrong.push(format!(
                "{key}: Page Down did nothing, message {:?}, shown as off: {off}",
                rt.state.message
            ));
        }
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_move(x, y + 80.);
        rt.pointer_up(x, y + 80.);
        rt.frame(0.016);
        let dragged = levels(&rt);
        if dragged[own] >= paged[own] {
            wrong.push(format!("{key}: a drag down did nothing"));
        }
        let others = (0..3).filter(|at| *at != own);
        if others.clone().any(|at| dragged[at] != before[at]) {
            wrong.push(format!(
                "{key}: another level went from {before:?} to {dragged:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
/// The clock that the limit goes by stands still while nothing is drawn.
#[test]
fn the_first_rises_after_a_long_wait_are_limited_too() {
    first_rises_after(&[0.2, 5., 30.]);
}
#[test]
#[ignore = "the same after ten minutes, takes minutes"]
fn the_first_rises_after_a_long_wait_are_limited_too_everywhere() {
    first_rises_after(&[0.2, 5., 600.]);
}
fn first_rises_after(waits: &[f64]) {
    let mut rt = real(|s| scene_of("editor")(s), (1280., 800.));
    for &wait in waits {
        rt.update(|s, tx| {
            s.session.output_gain = -40.;
            s.steady.tab_to(tx, "fader-out", true);
        });
        rt.frame(0.6);
        let mut seen = vec![(0., levels(&rt))];
        let mut time = 0.;
        for dt in [wait, 0.004, 0.004, 0.016, 0.016, 0.016, 0.016] {
            rt.key(KeyEvent {
                key: Key::PageUp,
                mods: Mods::default(),
            });
            rt.key(KeyEvent {
                key: Key::PageUp,
                mods: Mods::default(),
            });
            rt.frame(dt);
            time += f64::from(dt);
            seen.push((time, levels(&rt)));
        }
        println!(
            "after {wait}: {:.1?}",
            seen.iter().map(|(_, l)| l[1]).collect::<Vec<_>>()
        );
        assert!(steepest(&seen) <= RISE + 1e-6, "after {wait} s: {seen:?}");
    }
}
/// Undo, redo, another patch and another panel never touch a level.
#[test]
fn undo_redo_and_another_patch_leave_the_levels_alone() {
    let mut rt = real(|s| scene_of("editor")(s), (1280., 800.));
    rt.update(|s, _| (s.session.input_gain, s.session.output_gain) = (-9., -30.));
    rt.frame(0.6);
    let id = first_effect(&rt.state);
    rt.update(|s, _| s.select(&id, false));
    rt.frame(0.6);
    fn press(rt: &mut Runtime<State>, key: Key, ctrl: bool) {
        rt.key(KeyEvent {
            key,
            mods: Mods {
                ctrl,
                ..Mods::default()
            },
        });
        rt.frame(0.6);
    }
    rt.update(|s, _| s.remove());
    for (name, key) in [("undo", "z"), ("redo", "y"), ("undo again", "z")] {
        let before = rt.state.editor.graph.clone();
        press(&mut rt, Key::Text(key.into()), true);
        assert_ne!(rt.state.editor.graph, before, "{name} did nothing");
        assert_eq!(levels(&rt)[..2], [-9., -30.], "{name}");
    }
    for panel in [Panel::Routing, Panel::Presets, Panel::Midi, Panel::Library] {
        rt.update(move |s, _| s.panel(panel));
        rt.frame(0.6);
        assert_eq!(levels(&rt)[..2], [-9., -30.], "{panel:?}");
    }
    rt.update(|s, _| {
        let next = crate::graph::Graph::starter(2, 2);
        s.install_document(next, Some("Other".into()));
    });
    rt.frame(0.6);
    assert_eq!(rt.state.files.current.as_deref(), Some("Other"));
    assert_eq!(levels(&rt)[..2], [-9., -30.], "another patch");
}

// ---- Menus: which entries take something away ----

#[test]
#[ignore = "prints a list for a person to read, and takes minutes"]
fn list_of_every_menu() {
    let mut seen = BTreeSet::new();
    for (name, stage) in STAGES {
        let mut rt = real(*stage, (1280., 768.));
        for (key, at) in targets(&rt).into_iter().filter(|t| worth(name, t, 768.)) {
            for (how, open) in [
                ("left", tap as fn(&mut Runtime<State>, (f32, f32))),
                ("right", right),
            ] {
                restage(&mut rt, *stage);
                open(&mut rt, at);
                if !is_menu(&rt) {
                    continue;
                }
                rt.frame(0.2);
                let path = get(&rt, "menu").path;
                let lines = now(&rt)
                    .into_iter()
                    .filter(|e| e.path.starts_with(&path) && !e.role.is_empty());
                let lines: Vec<_> = lines
                    .map(|e| {
                        format!(
                            "{:?}{}",
                            e.accessible_name.or(e.label).unwrap_or_default(),
                            if e.disabled { " (off)" } else { "" }
                        )
                    })
                    .collect();
                if seen.insert(lines.clone()) {
                    println!("== {name}, {how} {key}: {}", lines.join(" | "));
                }
            }
        }
    }
}

// ---- What a screen reader gets ----

#[test]
#[ignore = "prints a list for a person to read, and takes minutes"]
fn list_of_every_control() {
    for (name, stage) in STAGES {
        for (w, h) in [(1280., 768.), (533., 400.)] {
            let mut rt = real(*stage, (w, h));
            rt.update(|s, _| {
                peaks(s, 1., 0.5);
                load(s, 4000, 3);
            });
            calm(&mut rt);
            let faults = crate::ui::heard::audit(&rt);
            println!("== {name} {w}x{h}: audit {faults:?}");
            if w < 1000. && !name.contains("message") {
                continue;
            }
            for e in now(&rt) {
                if e.focusable || ["meter", "status"].contains(&e.role) {
                    println!(
                        "   {:?} role={:?} name={:?} off={} at {:.0?}",
                        e.key.unwrap_or_default(),
                        e.role,
                        e.accessible_name,
                        e.disabled,
                        e.rect
                    );
                }
            }
        }
    }
}

// ---- A press by any means ----

/// What the window shows and holds, beside the sound.
fn look(rt: &Runtime<State>) -> String {
    let s = &rt.state;
    let g = &s.editor.graph;
    let name = |id: &String| g.node(id).map_or("?".into(), |n| n.name.clone());
    let selected: Vec<_> = s.editor.selected.iter().map(name).collect();
    let cable = s.editor.cable.as_ref().map(|(a, b)| (name(a), name(b)));
    let from = s.editor.patching.as_ref().map(name);
    format!(
        "{:?} {:?} sidebar={} inspector={} plugins={} telemetry={} faders={:?} map={} selected={selected:?} cable={cable:?} patching={from:?} menu={} message={:?} zoom={:.2}",
        s.dialog, s.panel, s.sidebar, s.inspector, s.plugins, s.telemetry, s.faders, s.minimap, is_menu(rt), s.message, s.editor.camera.zoom,
    )
}
/// Every control in sight by the pointer, Enter, Space and a screen reader.
fn sweep_of_ways(sizes: &[(f32, f32)]) {
    for (name, stage) in STAGES {
        let mut rt = real(*stage, sizes[0]);
        for &(w, h) in sizes {
            rt.set_viewport((w, h), 1.);
            restage(&mut rt, *stage);
            let mut seen = BTreeSet::new();
            let all = targets(&rt).into_iter().filter(|t| worth(name, t, h));
            // Of a wide one, the middle.
            let all: Vec<_> = all.collect();
            for i in 0..all.len() {
                let (key, _) = &all[i];
                if !seen.insert(key.clone()) {
                    continue;
                }
                let same: Vec<_> = all.iter().filter(|(k, _)| k == key).collect();
                let at = same[same.len() / 2].1;
                let place = |rt: &Runtime<State>| {
                    now(rt)
                        .iter()
                        .filter(|e| e.key.is_some())
                        .position(|e| e.rect[0] <= at.0 && e.rect[1] <= at.1)
                };
                let _ = place;
                let mut results = vec![];
                for way in ["click", "Enter", "Space", "reader"] {
                    restage(&mut rt, *stage);
                    // The ids of new cards are different each time.
                    let own = under(&rt, at);
                    if way == "click" {
                        tap(&mut rt, at);
                    } else {
                        if way != "reader" {
                            rt.update(|s, tx| s.steady.tab_to(tx, own.clone(), true));
                            rt.frame(0.016);
                        }
                        match way {
                            "Enter" => stroke(&mut rt, Key::Enter),
                            "Space" => stroke(&mut rt, Key::Text(" ".into())),
                            _ => {
                                rt.accessibility_action(&own, Action::Click, None);
                                rt.frame(0.016);
                            }
                        }
                    }
                    calm(&mut rt);
                    results.push((way, sound(&rt.state), look(&rt)));
                }
                let (_, first, shown) = &results[0];
                for (way, sound, look) in &results[1..] {
                    if sound != first || look != shown {
                        println!("WAY {way} | {name} {w}x{h} | {key} | {} | click: {shown} | {way}: {look}", differ(first, sound));
                    }
                }
            }
        }
    }
}
#[test]
#[ignore = "prints a list for a person to read, and takes minutes"]
fn sweep_of_ways_a() {
    sweep_of_ways(&[(1280., 768.), (533., 400.)]);
}

/// A right click at every point of the window: what is under the pointer once the
/// menu is there, which the next click would choose.
#[test]
#[ignore = "prints a list for a person to read, and takes minutes"]
fn sweep_of_menus_at_every_point() {
    let mut met = std::collections::BTreeMap::new();
    for (w, h) in [(1280., 768.), (853., 512.), (533., 400.), (355., 267.)] {
        for (name, stage) in [STAGES[1], STAGES[5]] {
            let mut rt = real(stage, (w, h));
            let (across, down) = ((w / 18.) as usize, (h / 14.) as usize);
            for (i, j) in (0..across).flat_map(|i| (0..down).map(move |j| (i, j))) {
                let at = (i as f32 * 18. + 9., j as f32 * 14. + 7.);
                right(&mut rt, at);
                if is_menu(&rt) {
                    rt.frame(0.1);
                    let line = under(&rt, at);
                    if line.starts_with("menu-") {
                        met.entry(format!("{name} {w}x{h}: {line}"))
                            .or_insert_with(Vec::new)
                            .push(at);
                    }
                    stroke(&mut rt, Key::Escape);
                    rt.frame(0.6);
                    if is_menu(&rt) {
                        println!("MENUPOINT stays open at {at:?} {name} {w}x{h}");
                    }
                }
                restage(&mut rt, stage);
            }
        }
    }
    for (line, points) in &met {
        println!(
            "MENUPOINT {line} under the pointer at {} points, first {:?}",
            points.len(),
            points[0]
        );
    }
}

// ---- Proofs ----

/// The first click opens the inspector over the jack, and the second one lands on
/// what has come up there.
#[test]
fn a_double_click_on_the_jack_of_the_output_leaves_the_output_as_it_is() {
    // It switched to mono at the first of these sizes, and did nothing at the second.
    let stages = [("one effect", STAGES[0].1)];
    double_clicks_on_the_ends(
        &[(1280., 768.), (853., 512.)],
        &stages,
        &["target-device-output-1"],
        3,
    );
}
#[test]
#[ignore = "the full sweep, takes over ten minutes"]
fn a_double_click_on_the_jack_of_the_output_leaves_the_output_as_it_is_everywhere() {
    let sizes = [
        (1280., 768.),
        (1366., 768.),
        (1440., 900.),
        (1600., 900.),
        (1920., 1080.),
        (1200., 700.),
        (1024., 640.),
        (853., 512.),
    ];
    let stages = [
        ("one effect", STAGES[0].1),
        ("three effects", three as Stage),
    ];
    let keys = [
        "target-device-output-1",
        "source-device-input-1",
        "node-device-output-1",
        "node-device-input-1",
    ];
    double_clicks_on_the_ends(&sizes, &stages, &keys, 5);
}
/// Double clicks a grid of `n` by `n` points on each of `keys`.
fn double_clicks_on_the_ends(
    sizes: &[(f32, f32)],
    stages: &[(&str, Stage)],
    keys: &[&str],
    n: usize,
) {
    let mut wrong = vec![];
    let mut clicked = BTreeSet::new();
    for &(w, h) in sizes {
        for &(name, stage) in stages {
            let mut rt = real(stage, (w, h));
            for &key in keys {
                restage(&mut rt, stage);
                let Some(jack) = find(&rt, key).filter(|e| e.visible[2] > 4.) else {
                    continue;
                };
                let [l, t, jw, jh] = jack.visible;
                for (a, b) in (0..n).flat_map(|a| (0..n).map(move |b| (a, b))) {
                    let at = (
                        l + jw * (a as f32 + 0.5) / n as f32,
                        t + jh * (b as f32 + 0.5) / n as f32,
                    );
                    restage(&mut rt, stage);
                    if under(&rt, at) != key {
                        continue;
                    }
                    clicked.insert((key, w as u32));
                    let before = sound(&rt.state);
                    tap(&mut rt, at);
                    rt.frame(0.12);
                    let met = under(&rt, at);
                    tap(&mut rt, at);
                    calm(&mut rt);
                    let after = sound(&rt.state);
                    if after != before {
                        wrong.push(format!(
                            "{w}x{h}, {name}: {key} at {at:.0?}, then {met}: {}",
                            differ(&before, &after)
                        ));
                    }
                }
            }
        }
    }
    // An end that nobody could click proves nothing.
    let all = sizes
        .iter()
        .flat_map(|(w, _)| keys.iter().map(|k| (*k, *w as u32)));
    assert_eq!(clicked, all.collect());
    assert!(
        wrong.is_empty(),
        "{} times\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// A message moves the board. A press a moment after it, meant for a card, must
/// not remove the effect.
#[test]
fn a_message_that_arrives_brings_no_cross_under_the_pointer() {
    // Where `[ on ]`, `[ m ]` and `[ × ]` came up when a message took its height
    // off the board. The last size never failed.
    no_cross_comes(&[(1280., 768.)], &[(2, 9), (5, 9), (11, 9)]);
    let sizes = [(1600., 900.), (1200., 700.), (853., 512.), (1920., 1080.)];
    no_cross_comes(&sizes, &[(11, 9)]);
}
#[test]
#[ignore = "the full sweep, takes over ten minutes"]
fn a_message_that_arrives_brings_no_cross_under_the_pointer_everywhere() {
    let grid: Vec<_> = (0..14).flat_map(|a| (0..14).map(move |b| (a, b))).collect();
    no_cross_comes(
        &[(1280., 768.), (1600., 900.), (1200., 700.), (853., 512.)],
        &grid,
    );
}
fn no_cross_comes(sizes: &[(f32, f32)], grid: &[(usize, usize)]) {
    let mut wrong = vec![];
    for &(w, h) in sizes {
        for (name, stage) in [
            ("one effect", STAGES[0].1),
            ("three effects", three as Stage),
        ] {
            let mut rt = real(stage, (w, h));
            let cards: Vec<_> = now(&rt)
                .into_iter()
                .filter(|e| {
                    e.key
                        .as_deref()
                        .is_some_and(|k| k.starts_with("node-plugin"))
                })
                .map(|e| e.visible)
                .collect();
            for [l, t, cw, ch] in cards {
                for &(a, b) in grid {
                    let at = (
                        l + cw * (a as f32 + 0.5) / 14.,
                        t + ch * (b as f32 + 0.5) / 14.,
                    );
                    restage(&mut rt, stage);
                    let meant = under(&rt, at);
                    if !meant.starts_with("node-") {
                        continue;
                    }
                    rt.pointer_move(at.0, at.1);
                    rt.update(|s, _| {
                        s.fail("The device list changed. Review and confirm this route again.")
                    });
                    rt.frame(0.016);
                    let before = sound(&rt.state);
                    for wait in [0.05, 0.05, 0.05] {
                        rt.frame(wait);
                    }
                    let met = under(&rt, at);
                    if met.starts_with("remove-")
                        || met.starts_with("mute-")
                        || met.starts_with("bypass-")
                    {
                        tap(&mut rt, at);
                        calm(&mut rt);
                        let after = sound(&rt.state);
                        if after != before {
                            wrong.push(format!(
                                "{w}x{h}, {name}, at {at:.0?}: {}",
                                met.split("-plugin").next().unwrap()
                            ));
                        }
                    }
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} points\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// Blocking a plug-in takes nothing out of the live route: the engine plays on
/// with it. The board may not say that nothing comes out of it.
#[test]
fn a_blocked_effect_that_still_sounds_is_not_drawn_as_silent() {
    let mut s = State::default();
    three(&mut s);
    let id = first_effect(&s);
    let node = s.editor.graph.node(&id).unwrap().clone();
    let out = s
        .editor
        .graph
        .connections
        .iter()
        .find(|c| c.source == id)
        .unwrap()
        .clone();
    assert!(s.running() && super::super::board::flowing(&s)(&out));
    // What `State::block` ends with. The route is not applied again.
    s.files.quarantine = vec![crate::plugin_probe::PluginQuarantineRecord {
        path: node.path.clone(),
        fingerprint: String::new(),
        probe_status: "manual".into(),
        stage: "manual".into(),
        reason: "disabled by user".into(),
        updated_at_ms: 0,
        manual: true,
    }];
    assert!(s.running() && !s.session.changed && s.message.is_empty());
    let committed = s.session.committed.as_ref().unwrap();
    assert!(
        committed.connections.contains(&out),
        "the engine still has the cable"
    );
    // Its card says so. The cable goes by what is heard.
    assert_eq!(super::super::board::state_of(&s, &node).0, "blocked");
    assert!(
        super::super::board::flowing(&s)(&out),
        "drawn as silent while the sound goes on"
    );
}

/// Below 1200 points the inspector takes the place of the list, and the keyboard
/// goes to a card that nobody has gone to.
#[test]
fn delete_after_enter_on_a_row_of_the_sidebar_removes_nothing() {
    let mut wrong = vec![];
    for (w, h) in [
        (1600., 900.),
        (1280., 768.),
        (1200., 700.),
        (1190., 700.),
        (1024., 640.),
        (853., 512.),
        (533., 400.),
    ] {
        for (name, stage, key) in [
            ("routing", STAGES[2].1, "route-2"),
            ("library", STAGES[1].1, "plugin-1"),
        ] {
            for press in [Key::Delete, Key::Backspace] {
                let mut rt = real(stage, (w, h));
                rt.update(|s, tx| s.steady.tab_to(tx, key, true));
                rt.frame(0.016);
                if focused(&rt).as_deref() != Some(key) {
                    wrong.push(format!("{w}x{h}: {key} is out of reach"));
                    continue;
                }
                stroke(&mut rt, Key::Enter);
                calm(&mut rt);
                let before = sound(&rt.state);
                let on = focused(&rt).unwrap_or_default();
                stroke(&mut rt, press.clone());
                calm(&mut rt);
                let after = sound(&rt.state);
                if after != before {
                    let on = on.split("-plugin").next().unwrap().to_owned();
                    wrong.push(format!(
                        "{w}x{h}, {name}: Enter on {key}, focus on {on}-…, {press:?}: {}",
                        differ(&before, &after)
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A card removed with its cross, by the pointer or the keyboard: one more Delete
/// removes nothing, and undo brings all of it back, after which Delete removes
/// nothing either.
#[test]
fn after_the_cross_and_after_undo_delete_does_nothing() {
    for (w, h) in [(1600., 900.), (1280., 768.), (1200., 700.), (853., 512.)] {
        for by_key in [false, true] {
            let mut rt = real(three, (w, h));
            let id = first_effect(&rt.state);
            let all = sound(&rt.state);
            let cross = format!("remove-{id}");
            let Some(e) = find(&rt, &cross) else {
                println!("CROSS none at {w}x{h}");
                continue;
            };
            if by_key {
                rt.update(|s, tx| s.steady.tab_to(tx, cross.clone(), true));
                rt.frame(0.016);
                stroke(&mut rt, Key::Enter);
            } else {
                tap(
                    &mut rt,
                    (e.rect[0] + e.rect[2] / 2., e.rect[1] + e.rect[3] / 2.),
                );
            }
            calm(&mut rt);
            let gone = sound(&rt.state);
            assert_ne!(gone, all);
            let first = focused(&rt);
            for key in [Key::Delete, Key::Backspace, Key::Delete] {
                stroke(&mut rt, key);
                calm(&mut rt);
            }
            assert_eq!(
                sound(&rt.state),
                gone,
                "{w}x{h} {by_key}: a second Delete, focus {first:?}"
            );
            rt.key(KeyEvent {
                key: Key::Text("z".into()),
                mods: Mods {
                    ctrl: true,
                    ..Mods::default()
                },
            });
            calm(&mut rt);
            let back = sound(&rt.state);
            assert!(
                back.cables == all.cables && back.nodes == all.nodes,
                "{w}x{h} {by_key}: undo: {}",
                differ(&all, &back)
            );
            println!(
                "CROSS {w}x{h} undone, what else differs: {}",
                differ(&all, &back)
            );
            let all = back;
            let second = focused(&rt);
            for key in [Key::Delete, Key::Backspace] {
                stroke(&mut rt, key);
                calm(&mut rt);
            }
            assert_eq!(
                sound(&rt.state),
                all,
                "{w}x{h} {by_key}: Delete after undo, focus {second:?}"
            );
            println!("CROSS {w}x{h} by_key={by_key}: focus {first:?}, after undo {second:?}");
        }
    }
}

/// `[ dismiss ]` is under the inspector. When the message goes, `[ remove ]` of the
/// selected effect, or `[ disconnect ]` of the selected cable, comes down to it.
#[test]
fn a_double_click_on_dismiss_removes_nothing() {
    // It removed the effect and the cable in each of these windows, and did nothing
    // where neither was selected.
    double_clicks_on_dismiss(&[(1280., 768.), (640., 480.), (355., 267.)]);
}
#[test]
#[ignore = "the full sweep, ten windows"]
fn a_double_click_on_dismiss_removes_nothing_everywhere() {
    double_clicks_on_dismiss(&[
        (1920., 1080.),
        (1600., 900.),
        (1280., 768.),
        (1200., 700.),
        (1024., 640.),
        (860., 560.),
        (853., 512.),
        (640., 480.),
        (533., 400.),
        (355., 267.),
    ]);
}
fn double_clicks_on_dismiss(sizes: &[(f32, f32)]) {
    let mut wrong = vec![];
    for &(w, h) in sizes {
        for (name, stage) in [
            ("effect", STAGES[6].1),
            ("cable", STAGES[8].1),
            ("nothing", three as Stage),
        ] {
            let mut rt = real(stage, (w, h));
            rt.update(|s, _| s.fail("Could not save settings. Access is denied."));
            calm(&mut rt);
            let Some(e) = find(&rt, "dismiss-notice") else {
                wrong.push(format!("{w}x{h}: no dismiss"));
                continue;
            };
            let at = (e.rect[0] + e.rect[2] / 2., e.rect[1] + e.rect[3] / 2.);
            let before = sound(&rt.state);
            tap(&mut rt, at);
            rt.frame(0.12);
            let met = under(&rt, at);
            tap(&mut rt, at);
            calm(&mut rt);
            let after = sound(&rt.state);
            if after != before {
                wrong.push(format!(
                    "{w}x{h}, {name} selected, then {met}: {}",
                    differ(&before, &after)
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
/// The list of the sidebar changes under the pointer: at 1200 to 1319 points it
/// gets narrower as the inspector opens, and the sources make way for destinations.
#[test]
fn a_double_click_in_the_routing_list_changes_no_cable() {
    // Three pairs of its rows changed a cable here, and the others did nothing.
    double_clicks_in_the_routing_list(&[(1280., 768.)]);
}
#[test]
#[ignore = "the full sweep, six windows"]
fn a_double_click_in_the_routing_list_changes_no_cable_everywhere() {
    double_clicks_in_the_routing_list(&[
        (1600., 900.),
        (1280., 768.),
        (1200., 700.),
        (1024., 640.),
        (853., 512.),
        (533., 400.),
    ]);
}
fn double_clicks_in_the_routing_list(sizes: &[(f32, f32)]) {
    let mut wrong = vec![];
    for &(w, h) in sizes {
        let mut rt = real(STAGES[2].1, (w, h));
        restage(&mut rt, STAGES[2].1);
        for (key, at) in targets(&rt) {
            let row = ["route-", "start-", "edit-cable"]
                .iter()
                .any(|k| key.starts_with(k));
            if !row {
                continue;
            }
            restage(&mut rt, STAGES[2].1);
            let before = sound(&rt.state);
            tap(&mut rt, at);
            rt.frame(0.12);
            let met = under(&rt, at);
            tap(&mut rt, at);
            calm(&mut rt);
            let after = sound(&rt.state);
            if after != before {
                let short = |k: &str| k.split("-plugin").next().unwrap().to_owned();
                wrong.push(format!(
                    "{w}x{h}: {} then {}: {}",
                    short(&key),
                    short(&met),
                    differ(&before, &after)
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
/// On the board, the first click opens the inspector, and the cards get smaller.
#[test]
fn a_double_click_on_a_cable_or_a_jack_switches_no_effect() {
    // It switched an effect at the first of these sizes, and none at the second.
    double_clicks_on_the_wires(
        &[(1280., 768.), (853., 512.)],
        &[("three effects", three as Stage)],
        1,
    );
}
#[test]
#[ignore = "the full sweep, takes over ten minutes"]
fn a_double_click_on_a_cable_or_a_jack_switches_no_effect_everywhere() {
    let sizes = [
        (1920., 1080.),
        (1600., 900.),
        (1440., 900.),
        (1366., 768.),
        (1280., 768.),
        (1200., 700.),
        (1024., 640.),
        (853., 512.),
    ];
    let stages = [
        ("one effect", STAGES[0].1),
        ("three effects", three as Stage),
        ("no panel", STAGES[5].1),
        ("inspector open", STAGES[6].1),
    ];
    double_clicks_on_the_wires(&sizes, &stages, 4);
}
/// Double clicks a grid of `n` by `n` points on every cable handle and jack.
fn double_clicks_on_the_wires(sizes: &[(f32, f32)], stages: &[(&str, Stage)], n: usize) {
    let mut wrong = std::collections::BTreeMap::new();
    for &(w, h) in sizes {
        for &(name, stage) in stages {
            let mut rt = real(stage, (w, h));
            restage(&mut rt, stage);
            let all: Vec<_> = now(&rt)
                .into_iter()
                .filter_map(|e| Some((e.key.clone()?, e)))
                .collect();
            for (key, e) in all {
                if !["cable-", "source-", "target-"]
                    .iter()
                    .any(|k| key.starts_with(k))
                {
                    continue;
                }
                let [l, t, cw, ch] = e.visible;
                for (a, b) in (0..n).flat_map(|a| (0..n).map(move |b| (a, b))) {
                    let at = (
                        l + cw * (a as f32 + 0.5) / n as f32,
                        t + ch * (b as f32 + 0.5) / n as f32,
                    );
                    restage(&mut rt, stage);
                    let own = under(&rt, at);
                    if own.split('-').next() != key.split('-').next() {
                        continue;
                    }
                    let before = sound(&rt.state);
                    tap(&mut rt, at);
                    rt.frame(0.12);
                    let met = under(&rt, at);
                    tap(&mut rt, at);
                    calm(&mut rt);
                    let after = sound(&rt.state);
                    if after.nodes != before.nodes || after.cables != before.cables {
                        let short = |k: &str| k.split('-').next().unwrap().to_owned();
                        *wrong
                            .entry(format!(
                                "{w}x{h}, {name}: {} then {}",
                                short(&own),
                                short(&met)
                            ))
                            .or_insert(0) += 1;
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The controls of this step that the sweeps did not meet, by a double click, a
/// slow second one, Enter and Space. `[ review ]` and the save menu open a menu, and
/// the second click may choose nothing from it.
#[test]
fn a_double_click_on_the_controls_that_are_left_changes_no_sound() {
    // Each of them once. `[ review ]` is only in a narrow window.
    let parts: [((f32, f32), &str, &[&str]); 5] = [
        (
            (1280., 768.),
            "flags",
            &[
                "insert-advice",
                "available-update",
                "save-menu",
                "toggle-library",
            ],
        ),
        ((1280., 768.), "long message", &["notice-more"]),
        ((1280., 768.), "output", &["mono", "stereo"]),
        ((1280., 768.), "stop", &["retry-stop"]),
        ((533., 400.), "flags", &["strip-review"]),
    ];
    std::thread::scope(|threads| {
        for (size, stage, keys) in parts {
            threads.spawn(move || double_clicks_on_the_rest(&[size], &[stage], keys, true));
        }
    });
}
#[test]
#[ignore = "the full sweep, takes over ten minutes"]
fn a_double_click_on_the_controls_that_are_left_changes_no_sound_everywhere() {
    let sizes = [
        (1600., 900.),
        (1280., 768.),
        (1200., 700.),
        (1024., 640.),
        (853., 512.),
        (640., 480.),
        (533., 400.),
        (355., 267.),
    ];
    let stages = ["flags", "long message", "library", "output", "stop"];
    let keys = [
        "strip-review",
        "insert-advice",
        "available-update",
        "notice-more",
        "save-menu",
        "toggle-library",
        "retry-stop",
        "mono",
        "stereo",
    ];
    double_clicks_on_the_rest(&sizes, &stages, &keys, false);
}
/// Presses each control at every place where it is, or only the first time it is met.
fn double_clicks_on_the_rest(sizes: &[(f32, f32)], some: &[&str], keys: &[&str], first: bool) {
    fn flags(s: &mut State) {
        use crate::updates::{fixture, Step};
        three(s);
        s.insert_warnings = vec!["Insert is off".into()];
        s.toggle_update_checks();
        s.updates.step = Step::Available(fixture::release(fixture::SIGNATURE));
        s.session.changed = true;
        peaks(s, 1.2, 1.2);
    }
    fn long(s: &mut State) {
        three(s);
        s.fail("The device reported a problem. ".repeat(40));
    }
    let stages: [(&str, Stage); 5] = [
        ("flags", flags),
        ("long message", long),
        ("library", STAGES[0].1),
        ("output", STAGES[7].1),
        ("stop", STAGES[13].1),
    ];
    let (mut wrong, mut met, mut seen) = (vec![], BTreeSet::new(), BTreeSet::new());
    for &(w, h) in sizes {
        for (name, stage) in stages.into_iter().filter(|(name, _)| some.contains(name)) {
            let mut rt = real(stage, (w, h));
            let all: Vec<_> = targets(&rt)
                .into_iter()
                .filter(|(k, _)| keys.contains(&k.as_str()))
                .collect();
            for (key, at) in all {
                if !seen.insert(key.clone()) && first {
                    continue;
                }
                met.insert(format!("{key} ({name}, {w}x{h})"));
                for wait in [0.12, 0.4] {
                    restage(&mut rt, stage);
                    let start = sound(&rt.state);
                    tap(&mut rt, at);
                    rt.frame(wait);
                    let once = sound(&rt.state);
                    let (hit, dialog) = (under(&rt, at), rt.state.dialog);
                    let said = rt.state.message.clone();
                    State::asked_to_write();
                    tap(&mut rt, at);
                    calm(&mut rt);
                    let twice = sound(&rt.state);
                    // A save would show in neither: there is no folder here, or it is refused.
                    let saves = State::asked_to_write().map(|(name, _)| name);
                    if saves.is_some() || rt.state.message != said {
                        wrong.push(format!(
                            "{w}x{h}: {key}, after {wait} s {hit}: saves {saves:?}, says {:?}",
                            rt.state.message
                        ));
                    }
                    if once != twice || dialog != rt.state.dialog {
                        wrong.push(format!(
                            "{w}x{h}, {name}: {key}, after {wait} s {hit}: {}, {dialog:?} to {:?}",
                            differ(&once, &twice),
                            rt.state.dialog
                        ));
                    }
                    if once != start {
                        println!("LEFT {w}x{h} {key}: one click: {}", differ(&start, &once));
                    }
                }
                // The keyboard does what the pointer does.
                let mut ways = vec![];
                for how in ["click", "Enter", "Space"] {
                    // A window of its own: the message keeps its place in the old one.
                    rt = real(stage, (w, h));
                    if how == "click" {
                        tap(&mut rt, at);
                    } else {
                        rt.update(|s, tx| s.steady.tab_to(tx, key.clone(), true));
                        rt.frame(0.016);
                        stroke(
                            &mut rt,
                            if how == "Enter" {
                                Key::Enter
                            } else {
                                Key::Text(" ".into())
                            },
                        );
                    }
                    calm(&mut rt);
                    let more = find(&rt, "notice-more").and_then(|e| e.label);
                    let list = find(&rt, "plugin-1").is_some();
                    ways.push((
                        sound(&rt.state),
                        format!("{} more={more:?} list={list}", look(&rt)),
                    ));
                }
                if ways.iter().any(|w| *w != ways[0]) {
                    let said: Vec<_> = ways.iter().map(|w| &w.1).collect();
                    wrong.push(format!(
                        "{w}x{h}, {name}: {key}: click, Enter and Space differ: {said:#?}"
                    ));
                }
            }
        }
    }
    println!("LEFT met {met:?}");
    assert_eq!(
        seen.len(),
        keys.len(),
        "not every control was there: {seen:?}"
    );
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
