// What the second review of the canvas found: where the keyboard goes, where a
// cable ends, which cables are lit, and what the board shows at every width.
use super::*;
use crate::plugin_probe::PluginQuarantineRecord;

const LONG: &str = "Compressor with a name that is longer than any card";
const INPUT: &str = "device-input-1";
const OUTPUT: &str = "device-output-1";

fn texts_in(rt: &Runtime<State>, key: &str) -> Vec<ElementInfo> {
    let path = by_key(rt, key).unwrap_or_else(|| panic!("no {key}")).path + "/";
    let mut all = rt.elements();
    all.retain(|e| e.path.starts_with(&path) && e.text.is_some());
    all
}
fn inside(rect: [f32; 4], [x, y, w, h]: [f32; 4]) -> bool {
    rect[0] >= x - 0.6
        && rect[1] >= y - 0.6
        && rect[0] + rect[2] <= x + w + 0.6
        && rect[1] + rect[3] <= y + h + 0.6
}
/// Long enough for a colour to change, and for a tooltip to open.
fn wait(rt: &mut Runtime<State>) {
    for _ in 0..4 {
        rt.frame(0.4);
    }
}
/// `focused` without a list of the whole tree, for the long sweeps.
fn keyboard(rt: &mut Runtime<State>) -> Option<String> {
    let mut now = None;
    rt.update(|_, tx| now = tx.focused().map(str::to_owned));
    now
}

/// Every control of the board in turn has the keyboard while the board zooms or
/// a panel opens or closes. Delete may then only change the patch if the control
/// is still there and still has the keyboard.
fn delete_is_harmless(size: (f32, f32)) {
    fn show(s: &mut State, panel: Panel) {
        s.inspector = false;
        s.sidebar = true;
        s.panel = panel;
    }
    // With the inspector of what the control belongs to.
    fn inspect(s: &mut State, key: &str) {
        let links = s.editor.graph.connections.iter();
        let ends = links.map(|c| (c.source.clone(), c.target.clone()));
        let link = ends.clone().find(|(a, b)| State::cable_key(a, b) == key);
        if let Some((a, b)) = link {
            return s.select_wire(&a, &b);
        }
        let mut nodes = s.editor.graph.nodes.iter();
        let own = nodes.find(|n| key.contains(&n.id)).map(|n| n.id.clone());
        let id = own.unwrap_or_else(|| effect_of(s));
        s.select(&id, false);
    }
    let panels: [(&str, fn(&mut State, &str)); 6] = [
        ("the library", |s, _| show(s, Panel::Library)),
        ("routing", |s, _| show(s, Panel::Routing)),
        ("presets", |s, _| show(s, Panel::Presets)),
        ("MIDI", |s, _| show(s, Panel::Midi)),
        // In place of the panel, where there is no room for both.
        ("the inspector", inspect),
        ("no panel", |s, _| (s.sidebar, s.inspector) = (false, false)),
    ];
    let mut rt = window(size, live);
    let graph = rt.state.editor.graph.clone();
    // One frame for all of it, as these tests take thousands of them.
    let restage = |rt: &mut Runtime<State>, sidebar: bool, view: Camera, key: Option<&String>| {
        let graph = graph.clone();
        rt.update(|s, tx| {
            s.session.committed = Some(graph.clone());
            s.session.changed = false;
            s.editor.load(graph);
            s.clear_notice();
            s.inspector = false;
            s.sidebar = sidebar;
            s.panel = Panel::Library;
            s.editor.camera = view;
            if let Some(key) = key {
                s.steady.tab_to(tx, key.clone(), true);
            }
        });
        rt.frame(0.016);
        // Not if it is out of view, as beside a panel in a small window.
        key.is_some() && keyboard(rt).as_ref() == key
    };
    let (mut tried, mut moved, mut wrong) = (0, 0, vec![]);
    // Whether the control has kept the keyboard. If not, what Delete does now.
    let mut kept = |rt: &mut Runtime<State>, key: &String, last: bool, case: String| {
        tried += 1;
        if last {
            rt.frame(0.016);
        }
        if keyboard(rt).as_ref() == Some(key) {
            return true;
        }
        moved += 1;
        // A request to move the keyboard elsewhere takes effect after a frame.
        rt.frame(0.016);
        let now = keyboard(rt);
        let before = rt.state.editor.graph.clone();
        for event in [Key::Delete, Key::Backspace] {
            stroke(rt, event, false);
        }
        if rt.state.editor.graph != before {
            wrong.push(format!("{case}: {key} to {now:?}"));
        }
        false
    };
    for (sidebar, close) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut view = Camera::default();
        restage(&mut rt, sidebar, view, None);
        if close {
            // The effect in the middle, with its knobs.
            let s = &rt.state;
            let (w, h) = s.editor.viewport.get();
            let n = s.editor.graph.node(&effect_of(s)).unwrap();
            view = Camera {
                zoom: 1.,
                x: w / 2. - n.x - NW / 2.,
                y: h / 2. - n.y - NH / 2.,
            };
            restage(&mut rt, sidebar, view, None);
        }
        let board = by_key(&rt, "board").unwrap().path + "/";
        let all = rt.elements().into_iter();
        let all = all.filter(|e| e.focusable && !e.disabled && e.path.starts_with(&board));
        let mut keys: Vec<_> = all.filter_map(|e| e.key).collect();
        // The first and the last knob stand for the others.
        let knobs = |key: &&String| key.starts_with("knob-");
        let extra: Vec<_> = keys.iter().filter(knobs).cloned().collect();
        keys.retain(|key| !extra.iter().skip(1).rev().skip(1).any(|k| k == key));
        let from = format!("sidebar={sidebar}, close={close}");
        let ctrl = Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        };
        for key in &keys {
            // From the whole patch beside a panel, and from an effect at 100%.
            let signs: &[char] = if sidebar != close { &['=', '-'] } else { &[] };
            for &sign in signs {
                let mut on = restage(&mut rt, sidebar, view, Some(key));
                for step in 1..=3 {
                    if on {
                        rt.key(KeyEvent {
                            key: Key::Command(sign),
                            mods: ctrl,
                        });
                        rt.frame(0.016);
                        let case = format!("{sign} {step} times, {from}");
                        on = kept(&mut rt, key, step == 3, case);
                    }
                }
            }
            let mut on = false;
            for (at, (name, make)) in panels.into_iter().enumerate() {
                // From the library, another panel takes nothing from the board.
                if sidebar && at < 4 {
                    continue;
                }
                if on || restage(&mut rt, sidebar, view, Some(key)) {
                    rt.update(|s, _| make(s, key));
                    rt.frame(0.016);
                    on = kept(&mut rt, key, at == 5, format!("{name}, {from}"));
                }
            }
        }
    }
    let all = wrong.join("\n");
    assert!(wrong.is_empty(), "{} of {moved}:\n{all}", wrong.len());
    // Few, as the commands in the head stay on the card at a smaller zoom.
    assert!(tried > 200 && moved > 5, "only {moved} of {tried}");
}
#[test]
fn delete_is_harmless_after_a_move_at_533x400() {
    delete_is_harmless((533., 400.));
}
#[test]
fn delete_is_harmless_after_a_move_at_640x480() {
    delete_is_harmless((640., 480.));
}
#[test]
fn delete_is_harmless_after_a_move_at_800x600() {
    delete_is_harmless((800., 600.));
}
#[test]
fn delete_is_harmless_after_a_move_at_860x560() {
    delete_is_harmless((860., 560.));
}
#[test]
fn delete_is_harmless_after_a_move_at_1024x640() {
    delete_is_harmless((1024., 640.));
}
#[test]
fn delete_is_harmless_after_a_move_at_1280x768() {
    delete_is_harmless((1280., 768.));
}

#[test]
fn a_card_that_leaves_alone_hands_the_keyboard_to_fit() {
    for name in ["node", "target"] {
        let mut rt = open(VIEW, 1., live);
        change(&mut rt, |s| s.editor.camera = AT_ONE);
        let last = format!("{name}-{OUTPUT}");
        focus(&mut rt, &last);
        let effect = format!("node-{}", effect(&rt));
        // The effect is still in view, and next to it in the tree.
        change(&mut rt, |s| {
            let n = s.editor.graph.node(OUTPUT).unwrap();
            s.editor.camera.x = VIEW.0 + 60. - n.x;
        });
        assert!(by_key(&rt, &last).is_none() && by_key(&rt, &effect).is_some());
        assert_eq!(focused(&rt).as_deref(), Some("fit"), "{name}");
    }
}

/// Where the dock does not fit, the floor of the board takes its place.
#[test]
fn a_board_without_a_dock_has_a_harmless_place_for_the_keyboard() {
    for size in [(0., 300.), (47., 200.), (100., 300.)] {
        let mut rt = open((740., 560.), 1., live);
        change(&mut rt, |s| s.editor.camera = AT_ONE);
        focus(&mut rt, "zoom-in");
        rt.set_viewport(size, 1.);
        let effect = effect(&rt);
        let onto = |s: &mut State| {
            let n = s.editor.graph.node(&effect).unwrap();
            s.editor.camera = Camera {
                zoom: 0.5,
                x: 10. - 0.5 * n.x,
                y: 50. - 0.5 * n.y,
            };
        };
        change(&mut rt, onto);
        assert!(by_key(&rt, "zoom-controls").is_none());
        assert_eq!(focused(&rt).as_deref(), Some("blank"), "{size:?}");
        let before = rt.state.editor.graph.clone();
        stroke(&mut rt, Key::Delete, false);
        assert_eq!(rt.state.editor.graph, before);
        let issues = crate::ui::heard::audit(&rt);
        assert!(size.0 == 0. || issues.is_empty(), "{size:?}: {issues:?}");
    }
}

#[test]
fn a_cable_ends_under_the_pointer_wherever_the_press_was() {
    for zoom in [0.5, 1., 1.5] {
        for (x, y) in [(-1., -1.), (1., -1.), (-1., 1.), (1., 1.)] {
            let mut rt = open((1900., 1100.), zoom, |s| {
                crate::pages::fixture::open(s, 18);
                s.dismiss();
                let id = effect_of(s);
                s.unpatch(INPUT, &id);
                s.editor.clear_selection();
                s.inspector = false;
            });
            let id = effect(&rt);
            let corner = |rt: &Runtime<State>, key: &str, x: f32, y: f32| {
                let [left, top, w, h] = rect(rt, key);
                let reach = w / 2. - 1.;
                (left + w / 2. + x * reach, top + h / 2. + y * reach)
            };
            let from = corner(&rt, &format!("source-{INPUT}"), x, y);
            let to = corner(&rt, &format!("target-{id}"), -x, -y);
            rt.pointer_down(from.0, from.1);
            rt.frame(0.016);
            for part in [0.5, 1.] {
                let at = (
                    from.0 + (to.0 - from.0) * part,
                    from.1 + (to.1 - from.1) * part,
                );
                rt.pointer_move(at.0, at.1);
                rt.frame(0.016);
                let end = rt.state.editor.cursor.expect("a cable in hand");
                let off = (end.0 - at.0).hypot(end.1 - at.1);
                assert!(off < 0.6, "{off} from the pointer at {zoom}");
            }
            rt.pointer_up(to.0, to.1);
            rt.frame(0.016);
            let mut links = rt.state.editor.graph.connections.iter();
            let found = links.any(|c| c.source == INPUT && c.target == id);
            assert!(found, "from {x},{y} at {zoom}");
        }
    }
}

/// With a cable in hand, selecting a card connects it.
#[test]
fn no_command_connects_the_cable_in_hand() {
    let stage = |s: &mut State| {
        live(s);
        let id = effect_of(s);
        let mut graph = s.editor.graph.clone();
        graph.connections.retain(|c| c.source != INPUT);
        s.editor.load(graph);
        s.session.committed = Some(s.editor.graph.clone());
        s.session.changed = true;
        // The inspector of the effect, which a shortcut can open meanwhile.
        s.select(&id, false);
        s.editor.camera = AT_ONE;
        s.editor.patching = Some(INPUT.into());
    };
    let mut rt = window((1600., 900.), stage);
    let id = effect(&rt);
    let mut keys = vec![];
    for (key, _) in [("board", 0), ("inspector", 1)] {
        let path = by_key(&rt, key).unwrap().path + "/";
        let all = rt.elements().into_iter();
        let all = all.filter(|e| e.path.starts_with(&path) && e.focusable && !e.disabled);
        keys.extend(all.filter(|e| e.role == "button").filter_map(|e| e.key));
    }
    // What a cable is for, and what is there to change the patch.
    let meant = ["node-", "source-", "target-", "cable-", "connect", "remove"];
    keys.retain(|key| !meant.iter().any(|word| key.starts_with(word)));
    let ids = rt.state.editor.graph.clone();
    let mut done = vec![];
    for key in &keys {
        let graph = ids.clone();
        change(&mut rt, |s| {
            s.dialog = Dialog::None;
            s.clear_notice();
            s.error = false;
            s.editor.load(graph.clone());
            s.session.committed = Some(graph);
            s.session.changed = true;
            s.select(&effect_of(s), false);
            s.editor.camera = AT_ONE;
            s.editor.patching = Some(INPUT.into());
        });
        let Some(name) = by_key(&rt, key).map(|e| e.label) else {
            continue;
        };
        focus(&mut rt, key);
        stroke(&mut rt, Key::Enter, false);
        let s = &rt.state;
        assert_eq!(s.editor.graph.connections, ids.connections, "{name:?}");
        assert!(!s.message.contains("Select a plug-in"), "{name:?}");
        if key.starts_with("pages-") {
            assert_eq!(s.dialog, Dialog::Pages);
            assert_eq!(s.editor.selected, from_ref(&id));
        }
        done.push(key.clone());
    }
    for key in [
        "pages-", "gui-", "bypass-", "mute-", "forward-", "arrange", "learn-",
    ] {
        assert!(done.iter().any(|k| k.starts_with(key)), "{key} of {done:?}");
    }
}

#[test]
fn a_selected_card_is_whole_beside_the_inspector() {
    for (w, h) in [
        (1024., 640.),
        (1280., 768.),
        (1366., 768.),
        (1440., 860.),
        (1600., 900.),
    ] {
        for (sidebar, zoom) in [(false, 0.6), (false, 1.), (true, 0.6), (true, 1.)] {
            let mut rt = window((w, h), live);
            change(&mut rt, |s| s.sidebar = sidebar);
            let id = effect(&rt);
            // Its right edge is 30 points from that of the board.
            change(&mut rt, |s| {
                let (width, height) = s.editor.viewport.get();
                let n = s.editor.graph.node(&id).unwrap();
                s.editor.camera = Camera {
                    zoom,
                    x: width - 30. - n.rect(zoom)[2] * zoom,
                    y: height / 2. - (n.y + NH / 2.) * zoom,
                };
            });
            press(&mut rt, &format!("node-{id}"));
            rt.frame(0.016);
            let case = format!("{w}x{h}, sidebar={sidebar}, {zoom}");
            assert!(rt.state.inspector && by_key(&rt, "inspector").is_some());
            let board = rect(&rt, "board");
            let card = by_key(&rt, &format!("node-{id}")).expect(&case);
            assert!(board[2] >= card.rect[2], "{case}");
            assert!(
                inside(card.rect, board),
                "{:?} of {board:?}, {case}",
                card.rect
            );
        }
    }
}

/// A message lies over the foot of the board, and may come at any time.
#[test]
fn a_message_does_not_move_the_board() {
    let mut rt = window((1280., 768.), live);
    let id = effect(&rt);
    let key = format!("node-{id}");
    // The card is whole, 20 points over the lower edge.
    change(&mut rt, |s| {
        let h = s.editor.viewport.get().1;
        let n = s.editor.graph.node(&id).unwrap();
        s.editor.camera = Camera {
            zoom: 0.6,
            x: 300. - 0.6 * n.x,
            y: h - 20. - 0.6 * n.rect(0.6)[3],
        };
    });
    press(&mut rt, &key);
    rt.frame(0.016);
    let (before, card) = (rt.state.editor.camera, rect(&rt, &key));
    let board = rect(&rt, "board");
    assert!(rt.state.inspector && inside(card, board));
    change(&mut rt, |s| s.notice("Saved."));
    rect(&rt, "notice");
    assert_eq!((rect(&rt, "board"), rect(&rt, &key)), (board, card));
    assert_eq!(rt.state.editor.camera, before);
}

fn failed(s: &mut State) {
    let id = effect_of(s);
    let path = s.editor.graph.node(&id).unwrap().path.clone();
    s.session.failed_plugin = Some((id, path, "It did not load.".into()));
}
fn blocked(s: &mut State) {
    let id = effect_of(s);
    s.files.quarantine = vec![PluginQuarantineRecord {
        path: s.editor.graph.node(&id).unwrap().path.clone(),
        fingerprint: String::new(),
        probe_status: "crashed".into(),
        stage: "load".into(),
        reason: "It closed while loading.".into(),
        updated_at_ms: 0,
        manual: false,
    }];
}
#[test]
fn a_cable_is_active_only_when_the_engine_passes_a_signal_through_it() {
    type Setup = fn(&mut State);
    // The effect's own cable, then the input's.
    let cases: [(&str, Setup, (Color, &str), (Color, &str)); 12] = [
        ("live", |_| {}, (GREEN, "active"), (ORANGE, "active")),
        (
            "bypassed",
            |s| {
                let id = effect_of(s);
                s.editor.graph.node_mut(&id).unwrap().bypassed = true;
            },
            (ORANGE, "active"),
            (ORANGE, "active"),
        ),
        // Neither takes it out of the route that plays.
        ("failed", failed, (GREEN, "active"), (ORANGE, "active")),
        ("blocked", blocked, (GREEN, "active"), (ORANGE, "active")),
        (
            "blocked before it was applied",
            |s| {
                blocked(s);
                let live = s.session.committed.as_mut().unwrap();
                let id = live.nodes.iter().find(|n| n.kind == Kind::Plugin);
                let id = id.unwrap().id.clone();
                live.connections.retain(|c| c.source != id);
            },
            (DIM, "idle"),
            (ORANGE, "active"),
        ),
        (
            "muted, but not applied yet",
            |s| s.editor.graph.nodes[0].muted = true,
            (GREEN, "active"),
            (ORANGE, "active"),
        ),
        (
            "behind a muted card",
            |s| {
                s.editor.graph.nodes[0].muted = true;
                s.session.committed = Some(s.editor.graph.clone());
            },
            (SILENT, "muted"),
            (SILENT, "muted"),
        ),
        (
            "a stop that nobody has confirmed",
            |s| {
                s.session.running = false;
                s.session.status = Status::Stopping;
            },
            (GREEN, "not stopped"),
            (ORANGE, "not stopped"),
        ),
        (
            "not applied",
            |s| {
                let live = s.session.committed.as_mut().unwrap();
                live.connections.retain(|c| c.target != OUTPUT);
            },
            (DIM, "pending"),
            (ORANGE, "active"),
        ),
        (
            "another channel map",
            |s| {
                let id = effect_of(s);
                let graph = &mut s.editor.graph;
                graph.set_channel_pairs(&id, OUTPUT, &[(0, 1)]).unwrap();
            },
            (DIM, "pending"),
            (ORANGE, "active"),
        ),
        (
            "nothing applied",
            |s| s.session.committed = None,
            (DIM, "pending"),
            (DIM, "pending"),
        ),
        (
            "stopped",
            |s| {
                s.session.running = false;
                s.session.committed = None;
            },
            (DIM, "idle"),
            (DIM, "idle"),
        ),
    ];
    let mut rt = window((1600., 900.), live);
    for (name, setup, own, first) in cases {
        restage(&mut rt, |s| {
            live(s);
            setup(s);
        });
        let id = effect(&rt);
        // The clock of the dashes stops when none of them has to move.
        let any = own.1 == "active" || first.1 == "active";
        assert_eq!(crate::ui::dashes_move(&rt.state), any, "{name}");
        for (from, to, (ink, word)) in [(id.as_str(), OUTPUT, own), (INPUT, &id, first)] {
            assert_eq!(cable_ink(&rt, from, to), ink, "{name}, from {from}");
            change(&mut rt, |s| s.select_wire(from, to));
            let said = texts_in(&rt, "inspector");
            let wanted = format!("[ {word} ]");
            let said = said.iter().find(|e| e.text.as_ref() == Some(&wanted));
            let said = said.unwrap_or_else(|| panic!("{name}: no {wanted}"));
            if word == "active" {
                assert_eq!(said.text_color, Some(ink), "{name}, from {from}");
            }
            change(&mut rt, |s| s.editor.clear_selection());
        }
    }
}

#[test]
fn a_midi_cable_is_amber_here_and_in_the_inspector() {
    let mut rt = window((1600., 900.), |s| {
        live(s);
        let id = effect_of(s);
        let mut graph = s.editor.graph.clone();
        let keys = graph.add_midi("port-1", "Keys").unwrap();
        graph.connect(&keys, &id).unwrap();
        s.editor.load(graph.clone());
        s.session.committed = Some(graph);
    });
    let id = effect(&rt);
    let links = &rt.state.editor.graph.connections;
    let keys = links.iter().find(|c| c.midi).unwrap().source.clone();
    assert_eq!(cable_ink(&rt, &keys, &id), AMBER);
    change(&mut rt, |s| s.select_wire(&keys, &id));
    let said = texts_in(&rt, "inspector");
    let mark = said
        .iter()
        .find(|e| e.text.as_deref() == Some("[ active ]"));
    assert_eq!(mark.unwrap().text_color, Some(AMBER));
}

#[test]
fn the_middle_of_a_cable_shows_a_square_only_when_it_is_meant() {
    let mut rt = open(VIEW, 1., live);
    change(&mut rt, |s| s.editor.camera = AT_ONE);
    let id = effect(&rt);
    let key = State::cable_key(&id, OUTPUT);
    let square = |rt: &Runtime<State>| {
        let handle = by_key(rt, &key).unwrap();
        assert!(handle.rect[2] >= 27.9 && handle.rect[3] >= 27.9);
        let inside = handle.path + "/";
        let mut all = rt.elements().into_iter();
        let found = all.find(|e| e.path.starts_with(&inside)).unwrap();
        assert_eq!(found.rect[2..], [8., 8.]);
        found.effective_fill.unwrap_or(found.fill).a > 0.5
    };
    rt.pointer_move(5., 5.);
    wait(&mut rt);
    assert!(!square(&rt), "at rest");
    let (x, y) = rt.find(&key).unwrap();
    rt.pointer_move(x, y);
    wait(&mut rt);
    assert!(square(&rt), "under the pointer");
    rt.pointer_move(5., 5.);
    wait(&mut rt);
    assert!(!square(&rt), "at rest again");
    focus(&mut rt, &key);
    wait(&mut rt);
    assert!(square(&rt), "with the keyboard");
    focus(&mut rt, "fit");
    wait(&mut rt);
    assert!(!square(&rt), "without the keyboard");
    change(&mut rt, |s| s.select_wire(&id, OUTPUT));
    wait(&mut rt);
    assert!(square(&rt), "selected");
}

#[test]
fn adding_an_effect_is_a_word_at_every_width() {
    let mut rt = open((740., 560.), 1., live);
    for width in (125..=740).step_by(5) {
        rt.set_viewport((width as f32, 560.), 1.);
        rt.frame(0.016);
        let sign = texts_in(&rt, "add-effect");
        let sign: Vec<_> = sign.iter().filter_map(|e| e.text.as_deref()).collect();
        assert!(
            sign == ["[ add ]"] || sign == ["[add]"],
            "{sign:?} at {width}"
        );
        let name = by_key(&rt, "add-effect").unwrap().label.unwrap();
        assert!(name.starts_with("Add "), "{name}");
    }
}

#[test]
fn the_zoom_button_is_named_by_what_it_shows() {
    let mut rt = open(VIEW, 0.73, live);
    change(&mut rt, |s| s.editor.camera.zoom = 0.73);
    let button = by_key(&rt, "reset-zoom").unwrap();
    assert_eq!(
        texts_in(&rt, "reset-zoom")[0].text.as_deref(),
        Some("[ 73% ]")
    );
    assert_eq!(button.label.as_deref(), Some("73%, reset zoom to 100%"));
    let issues = crate::ui::heard::audit(&rt);
    assert!(issues.is_empty(), "{issues:?}");
}

/// A button is made for its sign, on the cards as in the dock.
#[test]
fn no_button_is_narrower_than_its_sign() {
    for zoom in [MIN_KNOB_ZOOM, 0.9, 1., 1.2, 1.5] {
        for bypassed in [false, true] {
            let mut rt = open(VIEW, zoom, live);
            let id = effect(&rt);
            set_bypassed(&mut rt, bypassed);
            change(&mut rt, |s| {
                s.editor.camera = Camera { zoom, ..AT_ONE };
                s.session.changed = true;
            });
            let dock = [&DOCK[..], &["retry", "revert"]].concat();
            let dock = dock.into_iter().map(str::to_owned);
            let card = ["bypass", "gui", "back", "forward", "pages"];
            for key in card
                .map(|name| format!("{name}-{id}"))
                .into_iter()
                .chain(dock)
            {
                let button = by_key(&rt, &key).unwrap_or_else(|| panic!("no {key}"));
                for sign in texts_in(&rt, &key) {
                    let (text, drawn) = (sign.text.unwrap(), sign.text_size.unwrap()[0]);
                    let room = button.rect[2];
                    assert!(drawn <= room + 0.1, "{text}: {drawn} in {room} at {zoom}");
                    assert!(!sign.text_cut, "{text} at {zoom}");
                }
            }
        }
    }
}

/// Four inputs over each other, higher than the board.
fn high(s: &mut State) {
    two_inputs(s);
    let mut graph = s.editor.graph.clone();
    let id = effect_of(s);
    for channel in [2, 3] {
        let binding = crate::audio_config::DeviceBinding::mono(channel);
        let input = graph.add_io(true, binding).unwrap();
        graph.connect(&input, &id).unwrap();
    }
    graph.auto_layout();
    s.editor.load(graph);
}
/// The highest and the lowest edge of a card.
fn ends(rt: &Runtime<State>) -> (f32, f32) {
    let nodes = &rt.state.editor.graph.nodes;
    let rects = nodes.iter().map(|n| card(rt, n).rect);
    rects.fold((f32::INFINITY, 0.), |(top, end), [_, y, _, h]| {
        (y.min(top), end.max(y + h))
    })
}
/// Two more, as it is the height that has to decide on a narrow board too.
fn higher(s: &mut State) {
    high(s);
    let mut graph = s.editor.graph.clone();
    let id = effect_of(s);
    for channel in [4, 5] {
        let binding = crate::audio_config::DeviceBinding::mono(channel);
        let input = graph.add_io(true, binding).unwrap();
        graph.connect(&input, &id).unwrap();
    }
    graph.auto_layout();
    s.editor.load(graph);
}
#[test]
fn a_high_patch_keeps_its_margins_over_a_dock_of_any_height() {
    for (w, rows) in [(300., 62.), (500., 28.)] {
        let mut rt = open((w, 420.), 1., higher);
        change(&mut rt, |s| s.editor.fit());
        let dock = rect(&rt, "zoom-controls");
        assert!((dock[3] - rows).abs() < 1.1, "{dock:?} at {w}");
        let (top, end) = ends(&rt);
        assert!(top >= crate::editor::FIT_END - 0.6, "{top} at {w}");
        assert!(end <= dock[1] - 10., "{end} over {dock:?} at {w}");
        // It is as large as that lets it be.
        assert!(end - top > dock[1] - crate::editor::FIT_END - 30., "{w}");
    }
}

#[test]
fn a_fitted_patch_stays_clear_of_the_messages() {
    // A patch that takes the whole height which it can have.
    fn refused(s: &mut State) {
        high(s);
        s.session.changed = true;
    }
    fn without_a_route(s: &mut State) {
        refused(s);
        let mut graph = s.editor.graph.clone();
        graph.connections.clear();
        s.editor.load(graph);
    }
    let mut covered = vec![];
    for (name, scene) in [
        ("refused", refused as fn(&mut State)),
        ("without a route", without_a_route),
    ] {
        let mut rt = open((740., 520.), 1., scene);
        for w in (100..=760).step_by(30) {
            for h in [300., 324., 420., 560.] {
                rt.set_viewport((w as f32, h), 1.);
                change(&mut rt, |s| s.editor.fit());
                let notes = rect(&rt, "board-notes");
                if let Some(dock) = by_key(&rt, "zoom-controls") {
                    let (top, end) = ends(&rt);
                    assert!(end <= dock.rect[1] - 10., "{name} at {w}x{h}: {end}");
                    // Four inputs are high, and a low board has little room left
                    // for them under a hint.
                    let free = top - notes[1] - notes[3];
                    assert!(free >= 10., "{name} at {w}x{h}: {free} below the notes");
                }
                let commands = by_key(&rt, "retry").is_some();
                assert!(w < 125 || commands && notes[3] >= 28., "{name}, {w}");
                for n in &rt.state.editor.graph.nodes {
                    for key in ["node", "source", "target"] {
                        let part = by_key(&rt, &format!("{key}-{}", n.id));
                        if part.is_some_and(|part| overlap(part.rect, notes)) {
                            covered.push(format!("{name}: {key} of {} at {w}x{h}", n.name));
                        }
                    }
                }
            }
        }
    }
    assert!(covered.is_empty(), "{}", covered.join("\n"));
}

/// The board of the whole width, as no part of it is outside of the window.
#[test]
fn a_fitted_patch_is_in_the_middle_of_the_narrowest_boards() {
    for w in [100., 136., 158., 160., 161., 200.] {
        let mut rt = open((w, 420.), 1., live);
        change(&mut rt, |s| s.editor.fit());
        let nodes = &rt.state.editor.graph.nodes;
        let rects: Vec<_> = nodes.iter().map(|n| card(&rt, n).rect).collect();
        let left = rects.iter().map(|r| r[0]).fold(f32::INFINITY, f32::min);
        let right = rects.iter().map(|r| r[0] + r[2]).fold(0., f32::max);
        assert!((left + right - w).abs() < 2.1, "{left} to {right} of {w}");
    }
}

#[test]
fn the_hints_are_whole_on_every_board_with_a_dock() {
    let mut rt = open((740., 420.), 1., |s| {
        live(s);
        let mut graph = s.editor.graph.clone();
        graph.connections.clear();
        s.editor.load(graph);
    });
    let mut most = 0.;
    for w in (125..=740).step_by(15) {
        for patching in [false, true] {
            rt.set_viewport((w as f32, 420.), 1.);
            change(&mut rt, |s| {
                s.editor.patching = patching.then(|| INPUT.into());
            });
            let hint = by_key(&rt, "board-hint").unwrap();
            let text = &texts_in(&rt, "board-hint")[0];
            let case = format!("{:?} at {w}", text.text);
            assert!(inside(hint.rect, [0., 0., w as f32, 420.]), "{case}");
            assert_eq!(hint.visible, hint.rect, "{case}");
            assert!(inside(text.rect, hint.rect) && !text.text_cut, "{case}");
            let [drawn, lines] = text.text_size.unwrap();
            assert!(drawn <= text.rect[2] + 0.6, "{case}: {drawn}");
            assert!(lines <= text.rect[3] + 0.6, "{case}: {lines}");
            assert!(!overlap(hint.rect, rect(&rt, "zoom-controls")), "{case}");
            most = f32::max(most, lines);
        }
    }
    assert!(most > 40., "no hint had to wrap: {most}");
}

#[test]
fn the_dock_and_the_overview_have_the_old_margins() {
    let mut rt = open((1000., 600.), 1., live);
    change(&mut rt, |s| s.minimap = true);
    let ([x, y, _, h], map) = (rect(&rt, "zoom-controls"), rect(&rt, "map"));
    assert_eq!((x, 600. - y - h), (16., 16.));
    assert_eq!(map[2], 180.);
    assert_eq!(
        (1000. - map[0] - map[2], 600. - map[1] - map[3]),
        (16., 16.)
    );
    let said = texts_in(&rt, "map");
    let word = said.iter().find(|e| e.text.as_deref() == Some("active"));
    assert!(word.is_some_and(|e| !e.text_cut && inside(e.rect, map)));
    let issues = crate::ui::heard::audit(&rt);
    assert!(issues.is_empty(), "{issues:?}");
}

/// Under the pointer and with the keyboard, at the sizes that draw it whole,
/// cut, or not at all.
#[test]
fn a_card_gives_its_whole_name() {
    let mut rt = window((1500., 900.), |s| {
        live(s);
        let mut graph = s.editor.graph.clone();
        for n in &mut graph.nodes {
            n.name = format!("{LONG}, {}", n.id);
        }
        s.editor.load(graph.clone());
        s.session.committed = Some(graph);
    });
    for zoom in [0.15, 0.27, 0.36, 0.5, 0.7, 0.85, 1.] {
        change(&mut rt, |s| s.editor.camera = Camera { zoom, ..AT_ONE });
        for keyboard in [false, true] {
            for n in rt.state.editor.graph.nodes.clone() {
                let key = format!("node-{}", n.id);
                if keyboard {
                    rt.pointer_move(5., 5.);
                    focus(&mut rt, &key);
                } else {
                    let [x, y, w, _] = rect(&rt, &key);
                    rt.pointer_move(x + w / 2., y + 4.);
                }
                wait(&mut rt);
                let shown = rt.help_tooltip().map(|(text, _)| text.to_owned());
                let case = format!("{} at {zoom}, keyboard={keyboard}", n.name);
                assert_eq!(shown.as_deref(), Some(n.name.as_str()), "{case}");
            }
        }
    }
    // A name that is whole already is not said again.
    let mut rt = window((1500., 900.), live);
    change(&mut rt, |s| {
        s.editor.camera = Camera {
            zoom: 1.2,
            ..AT_ONE
        }
    });
    focus(&mut rt, &format!("node-{INPUT}"));
    wait(&mut rt);
    assert_eq!(rt.help_tooltip().map(|(text, _)| text.to_owned()), None);
}

/// The cards that are drawn, and where each is in the window.
fn cards_of(rt: &Runtime<State>) -> Vec<(String, [f32; 4])> {
    let all = rt.elements().into_iter();
    all.filter_map(|e| Some((e.key?, e.rect)))
        .filter(|(key, _)| key.starts_with("node-"))
        .collect()
}
/// By how much all of these cards have moved, which has to be the same for each.
/// None of them may have another size.
fn moved(before: &[(String, [f32; 4])], now: &[(String, [f32; 4])], case: &str) -> (f32, f32) {
    let mut by = None;
    for (key, [x, y, w, h]) in now {
        let Some((_, old)) = before.iter().find(|(old, _)| old == key) else {
            continue;
        };
        let same = (old[2] - w).abs() < 0.05 && (old[3] - h).abs() < 0.05;
        assert!(same, "{case}: {key} is rescaled");
        let own = (x - old[0], y - old[1]);
        let all: (f32, f32) = *by.get_or_insert(own);
        assert!((own.0 - all.0).abs() < 0.05 && (own.1 - all.1).abs() < 0.05, "{case}: {key}");
    }
    by.expect("a card")
}
fn stays(before: &[(String, [f32; 4])], now: &[(String, [f32; 4])], case: &str) {
    let (x, y) = moved(before, now, case);
    assert!(x.abs() < 0.05 && y.abs() < 0.05, "{case}: moved by {x}, {y}");
}
/// The windows on both sides of every width at which a panel comes or goes.
const WINDOWS_OF_ALL_KINDS: [(f32, f32); 8] = [
    (533., 400.),
    (860., 560.),
    (1024., 640.),
    (1190., 700.),
    (1200., 700.),
    (1280., 768.),
    (1366., 768.),
    (1600., 900.),
];

/// One click opens the inspector. The board may not be fitted into what is left,
/// or the next click lands on something else.
#[test]
fn a_click_on_a_card_keeps_the_zoom_and_the_place_of_all() {
    clicks_keep_the_view(&[(860., 560.), (1280., 768.), (1600., 900.)]);
}
#[test]
#[ignore = "takes half a minute: the same in every kind of window"]
fn a_click_on_a_card_keeps_the_view_in_windows_of_all_kinds() {
    clicks_keep_the_view(&WINDOWS_OF_ALL_KINDS);
}
fn clicks_keep_the_view(windows: &[(f32, f32)]) {
    let (mut kept, mut brought) = (0, 0);
    for &size in windows {
        // The fitted view, and one that somebody has moved.
        for (sidebar, own) in [(true, false), (true, true), (false, false)] {
            let mut rt = window(size, live);
            change(&mut rt, |s| {
                s.sidebar = sidebar;
            });
            if own {
                change(&mut rt, |s| s.editor.zoom(0.9));
            }
            let before = cards_of(&rt);
            for (key, [x, y, w, h]) in before.clone() {
                let case = format!("{size:?}, sidebar={sidebar}, own={own}, {key}");
                // On its name: the commands begin further right.
                click(&mut rt, x + w * 0.25, y + 6.);
                rt.frame(0.016);
                let selected = &rt.state.editor.selected[0];
                assert!(rt.state.inspector && key.ends_with(selected), "{case}");
                let (board, now) = (rect(&rt, "board"), cards_of(&rt));
                let card = now.iter().find(|(other, _)| *other == key).unwrap().1;
                assert!(inside(card, board), "{case}: {card:?} of {board:?}");
                let (across, down) = moved(&before, &now, &case);
                if inside([x, y, w, h], board) {
                    stays(&before, &now, &case);
                    kept += 1;
                } else {
                    // By what was missing, and the air that a fitted card has.
                    let missing = (board[0] - x).max(x + w - board[0] - board[2]);
                    assert!(down.abs() < 0.05, "{case}: {down} down");
                    assert!(across.abs() <= missing + 22., "{case}: {across} for {missing}");
                    brought += 1;
                }

                // It goes without a move, but where the sidebar comes back.
                stroke(&mut rt, Key::Escape, false);
                assert!(!rt.state.inspector, "{case}");
                let back = sidebar && size.0 < 1320.;
                stays(if back { &before } else { &now }, &cards_of(&rt), &case);
                if own {
                    change(&mut rt, |s| s.editor.fit());
                    change(&mut rt, |s| s.editor.zoom(0.9));
                } else {
                    press(&mut rt, "fit");
                    rt.frame(0.016);
                }
                stays(&before, &cards_of(&rt), &case);
            }
        }
    }
    println!("{kept} stayed, {brought} were brought into view");
    assert!(kept > 2 * windows.len() && brought > 0);
}

/// What fits a view again that nobody has moved: another window, and a panel that
/// is closed by its own button. A view of somebody's own stays.
#[test]
fn a_view_that_nobody_moved_is_fitted_again() {
    let id = format!("node-{OUTPUT}");
    for sidebar in [false, true] {
        let case = format!("sidebar={sidebar}");
        let stage = move |s: &mut State| {
            live(s);
            s.sidebar = sidebar;
        };
        let mut rt = window((1280., 768.), stage);
        let before = cards_of(&rt);
        press(&mut rt, &id);
        rt.frame(0.016);
        press(&mut rt, "close-inspector");
        rt.frame(0.016);
        stays(&before, &cards_of(&rt), &case);

        press(&mut rt, &id);
        rt.frame(0.016);
        let selected = cards_of(&rt);
        for size in [(1500., 900.), (1280., 500.), (1280., 768.)] {
            rt.set_viewport(size, 1.);
            rt.frame(0.016);
            rt.frame(0.016);
            let board = rect(&rt, "board");
            let now = cards_of(&rt);
            assert_eq!(now.len(), 3, "{case}, {size:?}");
            assert!(now.iter().all(|(_, card)| inside(*card, board)), "{case}, {size:?}");
        }
        // The first size again: fitted beside the inspector, not what was kept.
        let zoom = |cards: &[(String, [f32; 4])]| cards[0].1[2];
        assert!(zoom(&cards_of(&rt)) < zoom(&selected) - 1., "{case}");

        // Somebody has moved it: neither may fit it.
        change(&mut rt, |s| s.editor.zoom(1.1));
        let own = rt.state.editor.resolved().zoom;
        press(&mut rt, "close-inspector");
        rt.frame(0.016);
        rt.set_viewport((1500., 900.), 1.);
        rt.frame(0.016);
        assert_eq!(rt.state.editor.resolved().zoom, own, "{case}");
    }
}

/// The inspector comes up over cards that stay where they are. The keyboard still
/// gets to each of them, and sees what it is on.
#[test]
fn the_keyboard_brings_in_what_the_inspector_covers() {
    keys_bring_it_in(&[((1280., 768.), false), ((533., 400.), false)]);
}
#[test]
#[ignore = "takes long: the same in every kind of window, also in a view of somebody's own"]
fn the_keyboard_brings_in_what_is_out_of_view_everywhere() {
    keys_bring_it_in(&[((355., 267.), false), ((860., 560.), false), ((1600., 900.), false)]);
    keys_bring_it_in(&[((860., 560.), true), ((1280., 768.), true)]);
}
fn keys_bring_it_in(windows: &[((f32, f32), bool)]) {
    for &(size, own) in windows {
        let case = format!("{size:?}, own={own}");
        let mut rt = window(size, live);
        if own {
            // Two of the three cards are out of view even without the inspector.
            let camera = Camera {
                zoom: 1.,
                x: -40.,
                y: -60.,
            };
            change(&mut rt, |s| s.editor.camera = camera);
        }
        change(&mut rt, |s| s.select(INPUT, false));
        rt.update(|s, tx| s.steady.tab_to(tx, format!("node-{INPUT}"), true));
        rt.frame(0.016);
        assert_eq!(focused(&rt), Some(format!("node-{INPUT}")), "{case}");

        // From the first card to the end of the board, and back to its beginning.
        for shift in [false, true] {
            let mut seen = vec![];
            for _ in 0..60 {
                let mods = Mods {
                    shift,
                    ..Mods::default()
                };
                let key = Key::Tab;
                rt.key(KeyEvent { key, mods });
                rt.frame(0.016);
                rt.frame(0.016);
                rt.frame(0.016);
                let all = rt.elements();
                let board = all.iter().find(|e| e.key.as_deref() == Some("board")).unwrap();
                let Some(at) = all.iter().find(|e| e.focused) else {
                    break;
                };
                let inner = at.path.starts_with(&format!("{}/", board.path));
                let key = at.key.clone().unwrap_or_default();
                if !inner || key == "fit" {
                    break;
                }
                assert!(!key.starts_with("away-"), "{case}: {key} keeps the keyboard");
                // Beside the inspector in the smallest window there is not room for
                // a whole card.
                let large = at.rect[2] > board.rect[2] && overlap(at.rect, board.rect);
                let whole = inside(at.rect, board.rect) || large;
                assert!(whole, "{case}: {key} at {:?} of {:?}", at.rect, board.rect);
                seen.push(key);
            }
            let graph = &rt.state.editor.graph;
            for n in graph.nodes.iter().filter(|n| shift || n.id != INPUT) {
                let key = format!("node-{}", n.id);
                assert!(seen.contains(&key), "{case}, {shift}: no {key} in {seen:?}");
            }
            let handles = rt.state.editor.resolved().zoom >= State::WIRE_ZOOM;
            for link in graph.connections.iter().filter(|_| shift && handles) {
                let key = State::cable_key(&link.source, &link.target);
                assert!(seen.contains(&key), "{case}: no {key} in {seen:?}");
            }
        }
    }
}
/// A card that somebody moves out of view does not keep the keyboard: Delete would
/// remove what nobody sees.
#[test]
fn delete_does_nothing_to_a_card_that_went_out_of_view() {
    let mut rt = window((1280., 768.), live);
    let id = effect(&rt);
    let graph = rt.state.editor.graph.clone();
    let key = format!("node-{id}");
    change(&mut rt, |s| s.select(&effect_of(s), false));
    rt.update(|s, tx| s.steady.tab_to(tx, key.clone(), true));
    rt.frame(0.016);
    assert_eq!(focused(&rt), Some(key));
    change(&mut rt, |s| {
        s.editor.camera = Camera {
            x: 4000.,
            ..s.editor.resolved()
        }
    });
    assert!(by_key(&rt, &format!("away-{id}")).is_some());
    assert_eq!(focused(&rt).as_deref(), Some("fit"));
    for key in [Key::Delete, Key::Backspace] {
        stroke(&mut rt, key, false);
        assert_eq!(rt.state.editor.graph, graph);
    }
}

/// A cable that is selected keeps the keyboard, so its handle has to be there.
#[test]
fn a_selected_cable_has_its_handle_in_view() {
    for size in [(1024., 640.), (1280., 768.), (1600., 900.)] {
        let mut rt = window(size, live);
        change(&mut rt, |s| s.editor.camera = Camera { zoom: 1., ..s.editor.resolved() });
        let id = effect(&rt);
        for (from, to) in [(INPUT, id.as_str()), (&id, OUTPUT)] {
            change(&mut rt, |s| s.select_wire(from, to));
            let handle = rect(&rt, &State::cable_key(from, to));
            assert!(inside(handle, rect(&rt, "board")), "{size:?}: {from} to {to}, {handle:?}");
        }
    }
}

/// The states that a card can have, each with what brings it about. The first
/// ones are of the effect, the others of the input and the output.
type Stage = fn(&mut State);
const OF_AN_EFFECT: [(&str, Stage); 11] = [
    ("active", |_| {}),
    ("idle", |s| s.session.running = false),
    ("blocked", blocked),
    ("failed", failed),
    ("stopped", |s| {
        let faults = serde_json::json!({ "nodes": [{ "node_id": effect_of(s), "fault": 1 }] });
        assert!(s.plugin_faults(&faults.to_string()));
    }),
    ("pending", |s| {
        s.session.committed = None;
        s.session.changed = true;
    }),
    ("unrouted", |s| {
        let id = effect_of(s);
        s.unpatch(&id, OUTPUT);
        s.session.committed = Some(s.editor.graph.clone());
        s.session.changed = false;
    }),
    ("muted", |s| {
        let id = effect_of(s);
        s.editor.graph.node_mut(&id).unwrap().muted = true;
        s.session.committed = Some(s.editor.graph.clone());
    }),
    ("bypass", |s| {
        let id = effect_of(s);
        s.editor.graph.node_mut(&id).unwrap().bypassed = true;
        s.session.committed = Some(s.editor.graph.clone());
    }),
    ("no input", |s| {
        s.editor.graph.node_mut(INPUT).unwrap().muted = true;
        s.session.committed = Some(s.editor.graph.clone());
    }),
    ("not stopped", unconfirmed),
];
const OF_A_DEVICE: [(&str, Stage); 4] = [
    ("active", |_| {}),
    ("offline", |s| {
        s.session.running = false;
        s.session.status = Status::Lost;
    }),
    ("not stopped", unconfirmed),
    ("no input", |s| {
        let id = effect_of(s);
        s.editor.graph.node_mut(&id).unwrap().muted = true;
        s.session.committed = Some(s.editor.graph.clone());
    }),
];
fn unconfirmed(s: &mut State) {
    s.session.running = false;
    s.session.status = Status::Stopping;
}

/// Colour alone tells nobody who cannot see it that an effect has failed. Every
/// zoom counts that the wheel can reach, and what a fitted patch needs below it.
/// At 2% a card is six points wide, a little more than its sign.
#[test]
fn a_card_says_its_state_by_more_than_a_colour_at_every_zoom() {
    let zooms = [
        0.02, 0.05, 0.1, 0.149, 0.17, 0.2, 0.269, LEAST_HEAD, 0.3, 0.354, LEAST_CARD, 0.4, 0.5,
        0.749, MIN_KNOB_ZOOM, 1., 2.,
    ];
    let effects = OF_AN_EFFECT.map(|(state, setup)| (false, state, setup));
    let devices = OF_A_DEVICE.map(|(state, setup)| (true, state, setup));
    let mut rt = open((1900., 1100.), 1., live);
    let (mut words_seen, mut signs_seen) = (0, 0);
    for (device, state, setup) in effects.into_iter().chain(devices) {
        for zoom in zooms {
            restage(&mut rt, |s| {
                live(s);
                setup(s);
                s.editor.camera = Camera { zoom, ..AT_ONE };
            });
            let id = if device { OUTPUT.into() } else { effect(&rt) };
            let case = format!("{state} at {zoom}, device={device}");
            let key = format!("node-{id}");
            let card = by_key(&rt, &key).expect(&case);
            assert!(card.label.clone().unwrap().contains(state), "{case}");
            let mut all = texts_in(&rt, &key).into_iter();
            let word = all.find(|e| e.text.as_deref().unwrap().contains(state));
            if let Some(word) = word {
                assert!(!word.text_cut && inside(word.rect, card.rect), "{case}");
                words_seen += 1;
                continue;
            }
            // A plug-in that works only has its light, as in the old application,
            // and one that is bypassed has the word on its button.
            let known = ["active", "bypass"].contains(&state);
            if zoom >= MIN_KNOB_ZOOM && !device && known {
                let button = texts_in(&rt, &format!("bypass-{id}")).remove(0);
                let sign = if state == "bypass" { "byp" } else { "on" };
                assert!(button.text.unwrap().contains(sign), "{case}");
                continue;
            }
            let sign = sign_on(&rt, &id);
            if state == "active" || state == "idle" {
                // It may leave its room to the name.
                assert!(sign.is_some() || !texts_in(&rt, &key).is_empty(), "{case}");
                continue;
            }
            let sign = sign.unwrap_or_else(|| panic!("nothing says {case}"));
            assert!(sign[2] >= 5. && sign[3] >= 5., "{case}: {sign:?}");
            signs_seen += 1;
            // The sign is explained under the pointer.
            let [x, y, w, h] = card.rect;
            rt.pointer_move(x + w / 2., y + h / 2.);
            wait(&mut rt);
            let help = rt.help_tooltip().map(|(text, _)| text.to_owned());
            assert!(help.as_ref().is_some_and(|text| text.ends_with(state)), "{case}: {help:?}");
            rt.pointer_move(1890., 1090.);
        }
    }
    println!("{words_seen} words, {signs_seen} signs");
    assert!(words_seen > 60 && signs_seen > 30);
}
#[test]
fn the_signs_of_the_states_differ_by_their_shape() {
    let drawn = |state| format!("{:?}", state_shape(state, INK).ops);
    let kinds = ["active", "blocked", "muted", "bypass", "pending", "unrouted"].map(drawn);
    for (i, one) in kinds.iter().enumerate() {
        assert!(!kinds[i + 1..].contains(one), "{one}");
    }
    // What does not work has one sign, and so has silence.
    for state in ["failed", "stopped", "offline", "not stopped"] {
        assert_eq!(drawn(state), kinds[1], "{state}");
    }
    assert_eq!(drawn("no input"), kinds[2]);
}

/// The input and the output of the old application: three pairs of a name and a
/// value on one left edge, and the jack level with the last.
#[test]
fn an_input_and_an_output_are_laid_out_as_they_were() {
    for zoom in [MIN_KNOB_ZOOM, 0.81, 1., 1.05, 1.5, 2.] {
        let mut rt = open((1900., 1100.), zoom, live);
        change(&mut rt, |s| s.editor.camera = Camera { zoom, ..AT_ONE });
        let ends = [
            (INPUT, ["source", "output"], "source"),
            (OUTPUT, ["destination", "input"], "target"),
        ];
        for (id, [title, side], jack) in ends {
            let case = format!("{id} at {zoom}");
            let card = rect(&rt, &format!("node-{id}"));
            let texts = texts_in(&rt, &format!("node-{id}"));
            let at = |word: &str| {
                let found = texts.iter().position(|e| e.text.as_deref() == Some(word));
                found.unwrap_or_else(|| panic!("{case}: no {word}"))
            };
            let bound = texts.iter().rposition(|_| true).unwrap();
            let lines = [at(title), at(title) + 1, at("status"), at("[ active ]"), at(side), bound];
            assert!(texts[bound].text.as_deref().unwrap().contains(" · ch "), "{case}");
            let mut end = card[1];
            for line in lines {
                let e = &texts[line];
                let [x, y, _, h] = e.rect;
                let what = format!("{case}: {:?}", e.text);
                assert!((x - card[0] - SIDE * zoom).abs() < 1.1, "{what} begins at {x}");
                assert!(!e.text_cut && inside(e.rect, card), "{what}");
                assert!(y >= end - 0.6, "{what} lies on what is above it");
                end = y + h;
            }
            // The state is set like the name of the device.
            let style = |line: usize| texts[line].text_style.clone().unwrap();
            let (device, state) = (style(at(title) + 1), style(at("[ active ]")));
            assert_eq!((device.size, device.weight), (state.size, state.weight), "{case}");
            assert_eq!(texts[at(title) + 1].rect[3], texts[at("[ active ]")].rect[3]);
            let [_, y, _, h] = texts[bound].rect;
            let [_, top, _, tall] = rect(&rt, &format!("{jack}-{id}"));
            assert!((y + h / 2. - top - tall / 2.).abs() < 1.1, "{case}");
            // The bars are between the state and the foot.
            let bars = bars_of(&rt, id);
            assert_eq!(bars.len(), if id == INPUT { 1 } else { 2 }, "{case}");
            for bar in bars {
                assert!(bar.track[1] > texts[at("[ active ]")].rect[1], "{case}");
                assert!(bar.track[1] + bar.track[3] < texts[at(side)].rect[1], "{case}");
            }
        }
    }
}

/// What still sounds, or else what brings the effect back, for everybody.
#[test]
fn a_blocked_or_failed_card_says_what_comes_next() {
    fn off(s: &mut State) {
        s.session.running = false;
        s.session.committed = None;
    }
    let cases: [(&str, Stage, &str); 5] = [
        ("blocked, playing", blocked, "playing until the next apply"),
        ("failed, playing", failed, "the last route still plays"),
        ("blocked", |s| (blocked(s), off(s)).1, "unblock in inspector"),
        ("failed", |s| (failed(s), off(s)).1, "start audio to retry"),
        (
            "failed at the next route",
            |s| {
                failed(s);
                let id = effect_of(s);
                s.session.committed.as_mut().unwrap().remove(&id);
            },
            "retry the route",
        ),
    ];
    let mut rt = open(VIEW, 1., live);
    for (name, setup, note) in cases {
        for zoom in [MIN_KNOB_ZOOM, 1.] {
            restage(&mut rt, |s| {
                live(s);
                setup(s);
                s.editor.camera = Camera { zoom, ..AT_ONE };
            });
            let key = format!("node-{}", effect(&rt));
            let said = by_key(&rt, &key).unwrap().label.unwrap();
            assert!(said.ends_with(note), "{name}: {said}");
            let texts = texts_in(&rt, &key);
            let drawn = texts.iter().find(|e| e.text.as_deref() == Some(note));
            // A line that does not fit is not cut, but left to the inspector.
            assert!(drawn.is_some() || zoom < 1. && note.len() > 20, "{name} at {zoom}");
            assert!(drawn.is_none_or(|e| !e.text_cut), "{name} at {zoom}");
        }
    }
}

#[test]
fn an_effect_that_is_not_loaded_says_so_where_its_controls_were() {
    let mut rt = open(VIEW, 1., live);
    change(&mut rt, |s| {
        blocked(s);
        s.session.running = false;
        s.session.committed = None;
        s.params = Default::default();
    });
    let texts = texts_in(&rt, &format!("knobs-{}", effect(&rt)));
    assert!(texts.iter().any(|e| e.text.as_deref() == Some("Plugin not loaded")));
    let names = crate::ui::heard::names(&rt);
    assert!(names.iter().any(|name| name == "Plug-in not loaded"), "{names:?}");
}

/// In the smallest windows as well, and with a dozen cards.
#[test]
fn a_fitted_patch_is_whole_on_every_board() {
    for (w, h) in [(355., 267.), (427., 320.), (533., 400.), (860., 560.)] {
        for more in [2, 10] {
            for sidebar in [false, true] {
                let mut rt = window((w, h), live);
                change(&mut rt, |s| {
                    let mut graph = s.editor.graph.clone();
                    for i in 0..more {
                        let path = format!("C:/Fx/{i}.vst3");
                        graph.insert_plugin(&path, "Gate", None).unwrap();
                    }
                    s.editor.load(graph);
                    s.sidebar = sidebar;
                    s.editor.fit();
                });
                let board = rect(&rt, "board");
                let cards = cards_of(&rt);
                let case = format!("{w}x{h}, {} cards, sidebar={sidebar}", more + 3);
                assert_eq!(cards.len(), more + 3, "{case}");
                for (key, card) in cards {
                    assert!(inside(card, board), "{case}: {key} at {card:?} of {board:?}");
                }
            }
        }
    }
}

/// The two panels are the two sides of one frame.
#[test]
fn the_heads_of_the_two_panels_are_level() {
    for size in [(1280., 768.), (1600., 900.), (1366., 560.), (1400., 430.), (1400., 330.)] {
        let mut rt = window(size, live);
        change(&mut rt, |s| {
            s.sidebar = true;
            s.select(INPUT, false);
        });
        for message in [false, true] {
            if message {
                change(&mut rt, |s| s.notice("Saved."));
            }
            let head = |key: &str| {
                let all = rt.elements().into_iter();
                let mut all = all.filter(|e| e.text.is_some());
                let title = all.find(|e| e.text.as_deref().unwrap().to_lowercase() == key);
                let [_, y, _, h] = title.unwrap_or_else(|| panic!("no {key}")).rect;
                y + h / 2.
            };
            let (left, right) = (head("telemetry"), head("inspector"));
            assert!((left - right).abs() < 0.6, "{size:?}, message={message}: {left}, {right}");
            let [_, y, _, h] = rect(&rt, "close-inspector");
            assert!(h >= 24. && (y + h / 2. - right).abs() < 1.1, "{size:?}");
        }
    }
}

/// The cells of the old dock were 48 and 64 wide.
#[test]
fn the_dock_has_the_cells_of_the_old_one() {
    let mut rt = window((1600., 900.), live);
    for (key, wide) in [("zoom-out", 48.), ("zoom-in", 48.), ("fit", 64.), ("toggle-map", 64.)] {
        let [_, _, w, _] = rect(&rt, key);
        assert!((w - wide).abs() < 2., "{key} is {w} wide");
    }
    // What a sign is called is lowercase for the eye, like all of the interface.
    for key in ["zoom-out", "reset-zoom", "fit", "toggle-map", "arrange", "add-effect"] {
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_move(x, y);
        wait(&mut rt);
        let help = rt.help_tooltip().expect(key).0.to_owned();
        assert_eq!(help, help.to_lowercase(), "{key}");
        rt.pointer_move(800., 5.);
        wait(&mut rt);
    }
}

/// An open hand says where one can take hold of a card.
#[test]
fn the_pointer_is_a_hand_over_the_head_of_a_card() {
    for zoom in [0.3, 0.5, 1.] {
        let mut rt = open(VIEW, zoom, live);
        for n in rt.state.editor.graph.nodes.clone() {
            let [x, y, _, h] = name(&rt, &n).expect("a name").rect;
            rt.pointer_move(x + 2., y + h / 2.);
            rt.frame(0.016);
            assert_eq!(rt.cursor(), rune::Cursor::Grab, "{} at {zoom}", n.name);
        }
    }
}
