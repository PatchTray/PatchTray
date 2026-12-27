//! What the guide has to do with the patch: an effect counts where sound goes through it,
//! one that is compared has to be heard, and no cable is made for the sake of a step.
use super::follows::{in_frame, press, reads, says};
use super::*;
use crate::graph::Graph;

/// The effects on the board, by their names.
fn effects(rt: &Runtime<State>) -> Vec<String> {
    let nodes = rt.state.editor.graph.nodes.iter();
    let nodes = nodes.filter(|n| n.kind == Kind::Plugin);
    nodes.map(|n| n.name.clone()).collect()
}
/// Its cables by the names at their ends, because each run has other IDs.
fn cables(graph: &Graph) -> Vec<[String; 2]> {
    let name = |id: &str| graph.node(id).unwrap().name.clone();
    let cables = graph.connections.iter();
    let mut all: Vec<_> = cables.map(|c| [name(&c.source), name(&c.target)]).collect();
    all.sort();
    all
}
/// A patch that somebody has made before they come to the step, with `Beside` in it.
type Patch = fn(&mut State);
/// The input, the output and an effect that is on no cable yet.
fn beside(s: &mut State, change: impl FnOnce(&mut Graph, &str, &str, &str)) -> [String; 3] {
    let mut graph = s.editor.graph.clone();
    let cable = &graph.connections[0];
    let (from, to) = (cable.source.clone(), cable.target.clone());
    let voice = s.files.plugins[0].clone();
    let id = graph.add_plugin(&voice.path, "Beside").unwrap();
    change(&mut graph, &from, &to, &id);
    s.editor.commit(graph, true);
    s.editor.clear_selection();
    [from, to, id]
}

/// Where there is a path from an input to an output, `[ + ]` puts the effect on that,
/// whatever is selected, and leaves the rest of the patch as it is.
#[test]
fn an_effect_goes_into_the_path_whatever_is_selected() {
    let patches: [(&str, Patch); 7] = [
        ("nothing", |s| {
            beside(s, |_, _, _, _| {});
        }),
        ("an effect without a cable", |s| {
            let [.., id] = beside(s, |_, _, _, _| {});
            s.select_in_place(&id);
        }),
        ("an effect that has only a way out", |s| {
            let [.., id] = beside(s, |g, _, to, id| g.connect(id, to).unwrap());
            s.select_in_place(&id);
        }),
        ("an effect that has only a way in", |s| {
            let [.., id] = beside(s, |g, from, _, id| g.connect(from, id).unwrap());
            s.select_in_place(&id);
        }),
        ("a cable into a dead end", |s| {
            let [from, _, id] = beside(s, |g, from, _, id| g.connect(from, id).unwrap());
            s.editor.select_cable(from, id);
        }),
        ("a cable from nowhere", |s| {
            let [_, to, id] = beside(s, |g, _, to, id| g.connect(id, to).unwrap());
            s.editor.select_cable(id, to);
        }),
        ("the cable of the path", |s| {
            let [from, to, _] = beside(s, |_, _, _, _| {});
            s.editor.select_cable(from, to);
        }),
    ];
    for (selected, patch) in patches {
        for size in [SIZES[1], SIZES[5]] {
            let case = format!("{selected} {size:?}");
            let mut rt = driver("coach-add", size);
            rt.update(move |s, _| patch(s));
            settle(&mut rt);
            assert_eq!(at(&rt), Some(2), "{case}");
            assert!(effect(&rt.state).is_none(), "{case}");
            let before = cables(&rt.state.editor.graph);
            // The inspector of what is selected can lie over the library.
            for _ in 0..3 {
                if at(&rt) != Some(2) {
                    break;
                }
                let (_, place) = in_frame(&rt).unwrap_or_else(|| panic!("{case}: no frame"));
                press(&mut rt, place);
            }
            assert_eq!(at(&rt), Some(3), "{case}");
            let s = &rt.state;
            assert_eq!(effects(&rt).len(), 2, "{case}");
            let new = effect(s).expect("one in the path");
            assert_ne!(new.name, "Beside", "{case}");
            // One cable more is all, and none of those beside the path has gone.
            let after = cables(&s.editor.graph);
            assert_eq!(after.len(), before.len() + 1, "{case}: {after:?}");
            let into = before.iter().filter(|cable| cable[0] != "Beside");
            for cable in into.filter(|cable| cable[1] == "Beside") {
                assert!(after.contains(cable), "{case}: {after:?}");
            }
        }
    }
}

/// The effects that can be added are on another page of the library, or below what can be
/// seen of it. The frame leads there, and the line under the step says how: each time there
/// is a press or a turn of the wheel that brings a row with `[ + ]` into the frame.
#[test]
fn an_effect_that_is_out_of_sight_is_led_to() {
    let mut met = [0; 3];
    for size in [SIZES[1], SIZES[3], SIZES[5]] {
        // How many before it add nothing, and the page that is shown at first.
        for (blocked, page) in [
            (1, 0),
            (12, 0),
            (35, 0),
            (36, 0),
            (37, 0),
            (80, 0),
            (1, 1),
            (1, 2),
        ] {
            let case = format!("{blocked} blocked, page {page}, {size:?}");
            let mut rt = driver("coach-add", size);
            let had = driver("library-blocked", SIZES[1]).state.files.quarantine[0].clone();
            rt.update(move |s, _| {
                let free = s.files.plugins[0].clone();
                let named = |i: usize| {
                    let path = format!("C:/VST3/Blocked {i}.vst3");
                    (path, format!("Blocked {i}"))
                };
                // After it as well, so that there is a page to come back from.
                let after = if page > 0 { 80 } else { 0 };
                let mut plugins = vec![];
                s.files.quarantine.clear();
                for i in 0..blocked + after {
                    let (mut plugin, mut record) = (free.clone(), had.clone());
                    (plugin.path, plugin.name) = named(i);
                    record.path = plugin.path.clone();
                    plugins.push(plugin);
                    s.files.quarantine.push(record);
                }
                plugins.insert(blocked, free);
                s.files.found = plugins.len();
                s.files.plugins = plugins;
                s.files.scan_id += 1;
                s.files.page = page;
            });
            settle(&mut rt);
            for tries in 0.. {
                assert!(tries < 12, "{case}: {:?}", reads(&rt));
                let Some(line) = reads(&rt).get(1).cloned() else {
                    break;
                };
                let said = says(&rt);
                if let Some(way) = line.strip_prefix("// first scroll ") {
                    met[0] += 1;
                    assert!(
                        said.starts_with(&format!("First scroll {way} in the ")),
                        "{said}"
                    );
                    let [x, y, w, h] = get(&rt, "plugin-list").visible;
                    rt.pointer_move(x + w / 2., y + h / 2.);
                    let by = if way == "down" { -0.8 * h } else { 0.8 * h };
                    rt.wheel(x + w / 2., y + h / 2., by);
                    settle(&mut rt);
                    continue;
                }
                let (key, name) = match line.as_str() {
                    "// first [ next ]" => ("next-fx", "Next"),
                    "// first [ prev ]" => ("prev-fx", "Prev"),
                    _ => panic!("{case}: {line}"),
                };
                met[usize::from(name == "Next") + 1] += 1;
                assert!(
                    said.starts_with(&format!("First choose {name}, in the ")),
                    "{said}"
                );
                let (on, place) = in_frame(&rt).unwrap_or_else(|| panic!("{case}: no frame"));
                assert_eq!(on.key.as_deref(), Some(key), "{case}");
                press(&mut rt, place);
            }
            let (on, place) = in_frame(&rt).unwrap_or_else(|| panic!("{case}: no frame"));
            let name = heard::hear(&rt, on.key.as_deref().unwrap_or_default()).name;
            assert!(!name.contains("Blocked"), "{case}: {name}");
            press(&mut rt, place);
            assert_eq!(at(&rt), Some(3), "{case}: {name}");
        }
    }
    assert!(met.iter().all(|count| *count > 3), "{met:?}");
}

/// Where somebody has taken the path apart, `[ + ]` does what it does without the guide.
/// The card says so in a line, frames nothing, and does not count the effect.
#[test]
fn without_a_path_no_cable_is_made_for_the_step() {
    let patches: [(&str, Patch); 6] = [
        ("no cable", |s| {
            beside(s, |g, _, _, _| g.connections.clear());
        }),
        ("no cable, with an effect selected", |s| {
            let [.., id] = beside(s, |g, _, _, _| g.connections.clear());
            s.select_in_place(&id);
        }),
        ("no cable, with the input selected", |s| {
            let [from, ..] = beside(s, |g, _, _, _| g.connections.clear());
            s.select_in_place(&from);
        }),
        ("a dead end", |s| {
            let [from, _, id] = beside(s, |g, from, _, id| {
                g.connections.clear();
                g.connect(from, id).unwrap();
            });
            s.editor.select_cable(from, id);
        }),
        ("an effect that nothing comes into", |s| {
            beside(s, |g, _, to, id| {
                g.connections.clear();
                g.connect(id, to).unwrap();
            });
        }),
        ("an input without channels", |s| {
            beside(s, |g, from, _, _| {
                let binding = &mut g.node_mut(from).unwrap().binding;
                binding.as_mut().unwrap().channels.clear();
            });
        }),
    ];
    for (name, patch) in patches {
        for size in SIZES {
            let case = format!("{name} {size:?}");
            let after = |guided: bool| {
                let mut rt = driver("coach-add", size);
                rt.update(move |s, tx| {
                    if !guided {
                        s.leave_guide(tx);
                    }
                    patch(s);
                    s.inspector = false;
                });
                settle(&mut rt);
                if guided {
                    assert_eq!(reads(&rt), [NO_PATH], "{case}");
                    assert!(
                        says(&rt).contains("no signal path"),
                        "{case}: {}",
                        says(&rt)
                    );
                    assert!(find(&rt, FRAME).is_none(), "{case}");
                    let issues = issues(&rt);
                    assert!(issues.is_empty(), "{case}: {issues:?}");
                }
                rt.update(|s, _| {
                    let voice = s.files.plugins[0].clone();
                    s.insert(&voice.path, &voice.name, true);
                });
                settle(&mut rt);
                // Not the window itself. It is large, and `map` puts what it is given on the
                // stack many times over: see `ui\tests\stack.rs`.
                (cables(&rt.state.editor.graph), effects(&rt), at(&rt))
            };
            let [with, without] = [true, false].map(after);
            assert_eq!(with.0, without.0, "{case}");
            assert_eq!(with.1, without.1, "{case}");
            // An input that brings nothing takes none, with the guide or without it.
            let more = usize::from(name != "an input without channels");
            assert_eq!(with.1.len(), 1 + more, "{case}");
            assert_eq!(with.2, Some(2), "{case}");
        }
    }
    // The way on from there is the one that the line names.
    let mut rt = driver("coach-add", SIZES[1]);
    rt.update(move |s, _| {
        beside(s, |g, _, _, _| g.connections.clear());
    });
    settle(&mut rt);
    click(&mut rt, "guide-skip");
    assert_eq!(at(&rt), Some(3));
}

/// Two effects behind each other, with the step that compares one of them on screen.
fn chain(size: (f32, f32)) -> (Runtime<State>, [String; 2]) {
    let mut rt = driver("coach-compare", size);
    rt.update(|s, _| {
        let first = effect(s).unwrap().id.clone();
        let mut graph = s.editor.graph.clone();
        let voice = s.files.plugins[0].clone();
        let second = graph.insert_plugin(&voice.path, "Second", Some(&first));
        second.unwrap();
        s.editor.commit(graph, true);
        s.session.committed = Some(s.editor.graph.clone());
        s.select_in_place(&first);
    });
    settle(&mut rt);
    let nodes = rt.state.editor.graph.nodes.iter();
    let effects = nodes.filter(|n| n.kind == Kind::Plugin);
    let ids: Vec<_> = effects.map(|n| n.id.clone()).collect();
    (rt, ids.try_into().expect("two effects"))
}
/// A muted effect sounds the same with its bypass on and off. So does one that has a muted
/// effect before or after it. The frame is around the mute first, and then it is the step.
#[test]
fn to_compare_takes_an_effect_that_is_heard() {
    // In the smallest window there is no room for the card and the inspector.
    for size in [SIZES[1], SIZES[3], SIZES[5]] {
        for muted in 0..2 {
            let case = format!("{size:?} {muted}");
            let (mut rt, ids) = chain(size);
            assert_eq!(at(&rt), Some(3), "{case}");
            // It is the one that is selected.
            assert_eq!(effect(&rt.state).unwrap().id, ids[0], "{case}");
            let mute = |rt: &mut Runtime<State>, id: &String| {
                let id = id.clone();
                rt.update(move |s, _| s.runtime_toggle(&id, false));
                settle(rt);
            };
            mute(&mut rt, &ids[muted]);
            // Neither of them is compared with that, however often it is switched.
            for id in &ids {
                for off in [true, false] {
                    let switched = id.clone();
                    rt.update(move |s, _| s.runtime_toggle(&switched, true));
                    settle(&mut rt);
                    let node = rt.state.editor.graph.node(id).unwrap();
                    assert_eq!(node.bypassed, off, "{case}");
                    assert_eq!(at(&rt), Some(3), "{case}: {id} {off}");
                }
            }
            // The way there is through the mute, wherever this window has it.
            assert_eq!(effect(&rt.state).unwrap().id, ids[muted], "{case}");
            let mut pressed = vec![];
            for _ in 0..8 {
                let Some((control, place)) = in_frame(&rt) else {
                    let card = find(&rt, CARD).map(|_| reads(&rt));
                    panic!("{case}: no frame, {card:?} after {pressed:?}");
                };
                let key = control.key.unwrap_or_default();
                let words = (reads(&rt), says(&rt));
                if key.contains("mute") {
                    assert!(
                        words.1.starts_with("Turn off Mute first. Then choose "),
                        "{case}: {words:?}"
                    );
                    let first = ["// first [ mute ]", "// first [ m ]", "// first [ muted ]"];
                    assert!(first.contains(&words.0[1].as_str()), "{case}: {words:?}");
                } else if key.contains("bypass") {
                    assert_eq!(words.0.len(), 1, "{case}: {words:?}");
                }
                press(&mut rt, place);
                pressed.push(key);
                if at(&rt) != Some(3) {
                    break;
                }
            }
            assert_eq!(at(&rt), Some(4), "{case}: {pressed:?}");
            let after = pressed
                .iter()
                .skip_while(|key| !key.contains("mute"))
                .skip(1);
            let after = after.filter(|key| key.contains("bypass")).count();
            assert_eq!(after, 2, "{case}: {pressed:?}");
            let nodes = &rt.state.editor.graph.nodes;
            assert!(!nodes.iter().any(|n| n.muted || n.bypassed), "{case}");
        }
    }
    // A mute that comes after the first switch counts as well, and so does its end.
    let (mut rt, ids) = chain(SIZES[1]);
    let id = ids[0].clone();
    for (bypass, step) in [
        (true, 3),
        (false, 3),
        (true, 3),
        (false, 3),
        (true, 3),
        (true, 4),
    ] {
        let id = id.clone();
        rt.update(move |s, _| s.runtime_toggle(&id, bypass));
        settle(&mut rt);
        assert_eq!(at(&rt), Some(step));
    }
}

/// A step about a list goes by a row that can be added. With a search that leaves only a
/// blocked plug-in there is none, and what is in the field is what to change first.
#[test]
fn a_blocked_plugin_is_nothing_to_add() {
    fn library(rt: &mut Runtime<State>, search: &'static str) {
        let blocked = driver("library-blocked", SIZES[1]);
        let plugins = blocked.state.files.plugins.clone();
        let quarantine = blocked.state.files.quarantine.clone();
        rt.update(move |s, _| {
            s.files.plugins = plugins;
            s.files.quarantine = quarantine;
            s.files.scan_id += 1;
            s.files.filter = rune::TextEdit::new(search);
        });
        settle(rt);
    }
    for size in [SIZES[1], SIZES[3], SIZES[5]] {
        let mut rt = driver("coach-add", size);
        library(&mut rt, "De-esser");
        let blocked: Vec<_> = (rt.state.files.plugins.iter())
            .filter(|plugin| rt.state.blocked(&plugin.path).is_some())
            .map(|plugin| plugin.name.clone())
            .collect();
        assert!(blocked.iter().any(|name| name == "De-esser"), "{blocked:?}");
        let case = format!("{size:?}");
        assert_eq!(reads(&rt)[1], CLEAR_SEARCH, "{case}");
        let (field, _) = in_frame(&rt).expect("a frame");
        assert_eq!(field.key.as_deref(), Some("field-plugins"), "{case}");
        // Without the search the frame has a row of the list that adds something.
        library(&mut rt, "");
        let mut names = vec![];
        for _ in 0..3 {
            let (row, place) = in_frame(&rt).expect("a frame");
            let key = row.key.unwrap_or_default();
            names.push(key.clone());
            if key.starts_with("plugin-") {
                let name = heard::hear(&rt, &key).name;
                assert!(
                    !blocked.iter().any(|b| name.contains(b.as_str())),
                    "{case}: {name}"
                );
            }
            press(&mut rt, place);
            if at(&rt) != Some(2) {
                break;
            }
        }
        assert_eq!(at(&rt), Some(3), "{case}: {names:?}");
        assert_eq!(rt.state.dialog, Dialog::None, "{case}");
    }
}

/// The word of the button and what a press does come from one place. It resumes wherever
/// somebody has left it but at the start, also at the step that can go back to the first.
#[test]
fn the_way_back_says_that_it_goes_on_at_every_step() {
    let button = |rt: &Runtime<State>| {
        let inside = format!("{}/", get(rt, "help").path);
        let all = rt.elements().into_iter();
        let texts = all.filter(|e| e.path.starts_with(&inside));
        let texts: Vec<_> = texts.filter_map(|e| e.text).collect();
        (texts.join(" "), heard::hear(rt, "help").name)
    };
    let cases: [(&str, Patch, bool, usize); 9] = [
        ("coach-start", |_| {}, false, 1),
        ("coach-add", |_| {}, true, 2),
        ("coach-compare", |_| {}, true, 3),
        ("coach-save", |_| {}, true, 4),
        ("coach-share", |_| {}, true, 5),
        // Without sound it begins with that again, and without an effect with one.
        (
            "coach-compare",
            |s| {
                s.session.running = false;
                s.session.status = Status::Stopped;
            },
            false,
            1,
        ),
        (
            "coach-compare",
            |s| {
                let id = effect(s).unwrap().id.clone();
                let mut graph = s.editor.graph.clone();
                graph.remove(&id);
                let one = |kind: Kind| graph.nodes.iter().find(|n| n.kind == kind).unwrap();
                let ends = [Kind::Input, Kind::Output].map(|kind| one(kind).id.clone());
                graph.connect(&ends[0], &ends[1]).unwrap();
                s.editor.commit(graph, true);
            },
            true,
            2,
        ),
        // What is done by now is not where it goes on.
        (
            "coach-save",
            |s| {
                s.files.current = Some("Voice".into());
                s.editor.dirty = false;
            },
            true,
            5,
        ),
        (
            "coach-start",
            |s| {
                s.session.running = true;
                s.session.status = Status::Live;
            },
            false,
            2,
        ),
    ];
    for (i, (scene, change, resumes, to)) in cases.into_iter().enumerate() {
        let mut rt = driver(scene, SIZES[0]);
        let step = at(&rt).unwrap() as u32;
        rt.update(move |s, _| s.settings.tutorial.guide = mark(false, step));
        click(&mut rt, "guide-exit");
        rt.update(move |s, _| change(s));
        settle(&mut rt);
        let wanted = if resumes {
            ("[ resume guide ]", "Resume guide")
        } else {
            ("[ guide ]", "Quick guide")
        };
        let (word, name) = button(&rt);
        assert_eq!((&*word, &*name), wanted, "{i} {scene}");
        click(&mut rt, "help");
        assert_eq!(at(&rt), Some(to), "{i} {scene}");
    }
}
