//! The panels beside the canvas: how they share the window, and that what the
//! sidebar says can be read and reached in every one.
use super::*;
use rune::render::Instance;

fn right(e: &ElementInfo) -> f32 {
    e.rect[0] + e.rect[2]
}
fn below(e: &ElementInfo) -> f32 {
    e.rect[1] + e.rect[3]
}
/// What the app does between two frames for the levels and for a message.
const POLL: Poll = |s, time, tx| {
    s.time = time;
    follow_levels(s, tx)
};
fn effect(s: &State) -> String {
    let mut nodes = s.editor.graph.nodes.iter();
    nodes.find(|n| n.kind == Kind::Plugin).unwrap().id.clone()
}
/// The sidebar and the inspector, as far as each is there.
fn sides(rt: &Runtime<State>) -> [Option<ElementInfo>; 2] {
    let mut all = now(rt).into_iter();
    let bar = all.find(|e| {
        let key = e.key.as_deref();
        key.is_some_and(|key| key.starts_with("sidebar-") && key != "sidebar-body")
    });
    [bar, find(rt, "inspector")]
}
/// What is painted in this place, with where each piece of it is.
fn paint(rt: &Runtime<State>, [x, y, w, h]: [f32; 4]) -> Vec<Instance> {
    let inside = |it: &&Instance| {
        let [left, top, width, height] = it.rect;
        left >= x - 0.5
            && top >= y - 0.5
            && left + width <= x + w + 0.5
            && top + height <= y + h + 0.5
    };
    rt.instances().iter().filter(inside).cloned().collect()
}
/// The tooltip on the screen: the only new square of its fill since `before`.
fn tips(rt: &Runtime<State>) -> Vec<[f32; 4]> {
    let same = |a: f32, b: f32| (a - encoded(b)).abs() < 0.004;
    let fill = |f: [f32; 4]| same(f[0], BG.r) && same(f[1], BG.g) && same(f[2], BG.b) && f[3] > 0.9;
    let all = rt.instances().iter().filter(|it| fill(it.fill));
    all.map(|it| it.rect).collect()
}
fn tip(rt: &mut Runtime<State>, key: &str) -> Option<[f32; 4]> {
    rt.update(|_, tx| tx.blur());
    settle(rt);
    let before = tips(rt);
    focus(rt, key);
    for _ in 0..4 {
        settle(rt);
    }
    let mut after = tips(rt);
    after.retain(|it| !before.contains(it) && it[3] > 20.);
    assert!(after.len() < 2, "{key}: {after:?}");
    after.pop()
}

// ---- The panels share the window ----

#[test]
fn both_panels_show_in_the_default_window_and_leave_the_canvas_its_width() {
    let mut rt = driver("inspect", 1600., 768.);
    for (w, sidebar, inspector) in [
        (1600., Some(284.), 304.),
        (1320., Some(284.), 304.),
        (1319., Some(236.), 254.),
        (1280., Some(236.), 254.),
        (1200., Some(236.), 254.),
        (1199., None, 304.),
        (1024., None, 304.),
        (860., None, 304.),
        (770., None, 304.),
        (769., None, 254.),
        (533., None, 254.),
    ] {
        resize(&mut rt, w, 768.);
        settle(&mut rt);
        let [bar, pane] = sides(&rt);
        assert_eq!(bar.as_ref().map(|e| e.rect[2]), sidebar, "{w}");
        let pane = pane.expect("an inspector");
        assert_eq!((pane.rect[2], right(&pane)), (inspector, w), "{w}");
        // The canvas has all that is between them, but for the hairlines.
        let board = get(&rt, "board");
        let start = bar.map_or(sidebar::RAIL, |e| right(&e)) + 1.;
        assert_eq!((board.rect[0], right(&board) + 1.), (start, pane.rect[0]));
        assert!(w != 1280. || board.rect[2] >= 734., "{:?}", board.rect);

        // Without the inspector the sidebar is there in every window.
        change(&mut rt, |s| s.inspector = false);
        let [bar, pane] = sides(&rt);
        let own = if w < 770. { 236. } else { 284. };
        assert_eq!(bar.map(|e| e.rect[2]), Some(own), "{w}");
        assert!(pane.is_none());
        change(&mut rt, |s| s.inspector = true);
    }
}

#[test]
fn the_rail_only_closes_the_inspector_where_it_stands_in_the_way() {
    let lit = |rt: &Runtime<State>, key: &str| get(rt, key).fill == ORANGE;
    for (w, beside) in [(1320., true), (1280., true), (1199., false), (533., false)] {
        let mut rt = driver("inspect", w, 768.);
        settle(&mut rt);
        assert_eq!(lit(&rt, "library"), beside, "{w}");
        click(&mut rt, "routing");
        settle(&mut rt);
        assert!(lit(&rt, "routing"), "{w}");
        assert_eq!(rt.state.inspector, beside, "{w}");
        let [bar, pane] = sides(&rt);
        assert_eq!((bar.is_some(), pane.is_some()), (true, beside), "{w}");
    }
}

#[test]
fn a_card_s_own_button_never_changes_which_panel_shows() {
    type Shown = fn(&mut State);
    // What the inspector is about, beside one of the panels each.
    let shown: [(Panel, &str, Shown); 4] = [
        (Panel::Midi, "nothing", |_| {}),
        (Panel::Routing, "the effect", |s| {
            let id = effect(s);
            s.select(&id, false);
        }),
        (Panel::Presets, "another card", |s| {
            let id = s.editor.graph.nodes[0].id.clone();
            s.select(&id, false);
        }),
        (Panel::Library, "a cable", |s| {
            let link = s.editor.graph.connections[0].clone();
            s.select_wire(&link.source, &link.target);
        }),
    ];
    for (w, h) in [(860., 560.), (1024., 640.), (1280., 768.)] {
        for (panel, name, show) in shown {
            let mut rt = driver("editor", w, h);
            for button in ["bypass", "pages", "forward"] {
                change(&mut rt, |s| {
                    s.panel(panel);
                    s.editor.clear_selection();
                    s.inspector = false;
                    show(s);
                    // As near as it takes for a card to have its buttons.
                    let id = effect(s);
                    let node = s.editor.graph.node(&id).unwrap();
                    let (x, y) = (60. - node.x, 60. - node.y);
                    s.editor.camera = crate::editor::Camera { zoom: 1., x, y };
                });
                settle(&mut rt);
                let key = format!("{button}-{}", effect(&rt.state));
                assert!(!get(&rt, &key).disabled, "{key} at {w}");
                // The key of the sidebar names its panel.
                let open = |rt: &Runtime<State>| sides(rt).map(|side| side?.key);
                let about = |rt: &Runtime<State>| {
                    let editor = &rt.state.editor;
                    (editor.selected.clone(), editor.cable.clone())
                };
                let before = open(&rt);
                let own = format!("sidebar-{panel:?}");
                assert!(before[0].iter().all(|key| *key == own), "{before:?}");
                // The pages are those of the effect that is selected.
                let chosen = match button {
                    "pages" => (vec![effect(&rt.state)], None),
                    _ => about(&rt),
                };
                focus(&mut rt, &key);
                stroke(&mut rt, Key::Enter);
                if rt.state.dialog != Dialog::None {
                    assert_eq!(rt.state.dialog, Dialog::Pages);
                    change(&mut rt, State::dismiss);
                }
                settle(&mut rt);
                let at = format!("{button} at {w} beside {name}");
                assert_eq!(open(&rt), before, "{at}");
                assert_eq!(about(&rt), chosen, "{at}");
            }
        }
    }
}

// ---- The tab ----

#[test]
fn the_tab_stands_on_the_panel_s_edge_and_closes_it() {
    for (w, h) in [(533., 400.), (860., 560.), (1280., 768.)] {
        let mut rt = driver("editor", w, h);
        for view in VIEWS {
            for on_canvas in [true, false] {
                change(&mut rt, |s| s.panel(view));
                settle(&mut rt);
                let at = format!("{view:?} at {w}, {on_canvas}");
                let tab = get(&rt, "hide-side");
                let edge = right(sides(&rt)[0].as_ref().unwrap());
                assert_eq!(tab.rect[2..], [24., 24.], "{at}");
                assert!((tab.rect[0] + 12. - edge).abs() < 0.6, "{at}");
                assert!(whole(&tab), "{at}: {:?} {:?}", tab.rect, tab.visible);
                assert_eq!(tab.accessible_name.as_deref(), Some("Hide sidebar"));
                // Either half of it is the control, also the one over the canvas.
                let x = edge + if on_canvas { 9. } else { -9. };
                rt.pointer_down(x, tab.rect[1] + 12.);
                rt.pointer_up(x, tab.rect[1] + 12.);
                rt.frame(0.016);
                assert!(!rt.state.sidebar, "{at}");
                assert!(rt.state.editor.selected.is_empty(), "{at}");
            }
        }
    }
}

// ---- The library's section ----

#[test]
fn the_library_closes_to_its_head_and_opens_for_whoever_asks_for_it() {
    for (w, h) in [(533., 400.), (1280., 768.)] {
        for by_keys in [true, false] {
            let mut rt = driver("editor", w, h);
            settle(&mut rt);
            let turn = |rt: &mut Runtime<State>| {
                if by_keys {
                    focus(rt, "toggle-library");
                    stroke(rt, Key::Enter);
                    assert_eq!(focused(rt).as_deref(), Some("toggle-library"));
                } else {
                    // Its sign belongs to the head as well.
                    let head = get(rt, "library-head");
                    let y = head.rect[1] + head.rect[3] / 2.;
                    rt.pointer_down(right(&head) - 30., y);
                    rt.pointer_up(right(&head) - 30., y);
                    rt.frame(0.016);
                }
                settle(rt);
            };
            assert_eq!(get(&rt, "toggle-library").expanded, Some(true));
            turn(&mut rt);
            let at = format!("{w} {by_keys}");
            assert_eq!(get(&rt, "toggle-library").expanded, Some(false), "{at}");
            for key in ["plugin-list", "field-plugins", "folders", "blocked"] {
                assert!(find(&rt, key).is_none(), "{at}: {key}");
            }
            // The rest of the head is still of use, and nothing left its place.
            let scan = get(&rt, "scan");
            assert!(whole(&scan) && scan.rect[3] >= 24., "{at}");
            // An effect of another maker is installed first, and that is nowhere else.
            let help = scan.help.as_deref().unwrap_or_default();
            assert!(
                help.contains("installed") && help.contains("add its folder"),
                "{at}"
            );
            turn(&mut rt);
            assert!(find(&rt, "plugin-list").is_some(), "{at}");

            turn(&mut rt);
            let search = KeyEvent {
                key: Key::Command('f'),
                mods: Mods {
                    cmd: true,
                    ctrl: true,
                    ..Mods::default()
                },
            };
            rt.update(|s, tx| assert!(s.key_down(&search, tx)));
            settle(&mut rt);
            assert_eq!(focused(&rt).as_deref(), Some("field-plugins"), "{at}");
        }
    }
}

// ---- Names ----

const MAKER: &str = "Meridian Channel Strip Collection";
/// Plug-ins, presets, cards and cables whose names begin alike.
fn alike(s: &mut State) {
    let names = ["Vocal", "Drums", "Master"].map(|end| format!("{MAKER} {end}"));
    s.files.plugins = names
        .clone()
        .map(|name| crate::library::Plugin {
            path: format!("C:/VST3/{name}.vst3"),
            vendor: Some("Meridian Audio".into()),
            name,
        })
        .into();
    s.files.scan_id += 1;
    s.files.presets = names.clone().into();
    let mut names = names.into_iter();
    for node in &mut s.editor.graph.nodes {
        node.name = names.next().unwrap();
    }
}
/// The glyphs of a row's words, from where the row begins.
fn glyphs(rt: &Runtime<State>, key: &str) -> Vec<[u32; 6]> {
    let row = get(rt, key);
    let [x, y, w, h] = row.rect;
    // Without the bar at its left, its fill, and a plug-in's sign at the right.
    let sign = if key.starts_with("plugin") { 40. } else { 0. };
    let all = paint(rt, [x + 4., y, w - 5. - sign, h]).into_iter();
    all.map(|it| {
        let at = [it.rect[0] - x, it.rect[1] - y];
        let [a, b, c, d] = it.uv;
        [at[0], at[1], a, b, c, d].map(f32::to_bits)
    })
    .collect()
}

#[test]
fn names_that_begin_alike_can_be_told_apart() {
    let mut tips = 0;
    for (w, h) in [(533., 640.), (1280., 768.)] {
        let mut rt = driver("editor", w, h);
        change(&mut rt, |s| {
            alike(s);
            s.faders = Some(false);
        });
        for (view, key) in [
            (Panel::Library, "plugin-"),
            (Panel::Presets, "preset-"),
            (Panel::Routing, "route-"),
        ] {
            change(&mut rt, |s| s.panel(view));
            settle(&mut rt);
            let rows = [0, 1, 2].map(|i| glyphs(&rt, &format!("{key}{i}")));
            assert!(rows.iter().all(|row| row.len() > 8), "{view:?} {w}");
            for (a, b) in [(0, 1), (0, 2), (1, 2)] {
                assert!(rows[a] != rows[b], "{view:?} at {w}: {a} and {b}");
            }
            for i in 0..3 {
                // All of it is beside the panel, where it covers no other name.
                let key = format!("{key}{i}");
                let Some(help) = get(&rt, &key).help else {
                    // All of it is in the row.
                    let inside = format!("{}/", get(&rt, &key).path);
                    let mut texts = now(&rt);
                    texts.retain(|e| e.path.starts_with(&inside) && e.text_cut);
                    assert!(texts.is_empty(), "{key} at {w}: {texts:?}");
                    assert_ne!(view, Panel::Library, "{w}: a vendor is missing");
                    continue;
                };
                tips += 1;
                let name = MAKER.to_lowercase();
                assert!(help.to_lowercase().starts_with(&name), "{help}");
                let row = format!("{}/", get(&rt, &key).path);
                // The options of a plug-in are a part of its row.
                let options = format!("/details-{i}/");
                let edge = right(sides(&rt)[0].as_ref().unwrap());
                let tip = tip(&mut rt, &key).unwrap_or_else(|| panic!("no tip for {key}"));
                assert!(tip[0] + tip[2] <= w, "{key} at {w}: {tip:?}");
                // The smallest window is too narrow for all of it beside that,
                // so its end may lie over the row it belongs to.
                // Elsewhere it begins in the space at the panel's edge.
                assert!(w < 600. || tip[0] >= edge - 6., "{key}: {tip:?} {edge}");
                let mut under = now(&rt);
                under.retain(|e| {
                    let list = ["plugin-", "preset-", "route-"];
                    list.iter().any(|it| e.path.contains(&format!("/{it}")))
                        && !e.path.starts_with(&row)
                        && !e.path.contains(&options)
                        && e.text.is_some()
                        && right(e) > tip[0] + 0.5
                        && below(e) > tip[1] + 0.5
                        && e.rect[1] < tip[1] + tip[3] - 0.5
                });
                assert!(under.is_empty(), "{key} at {w}: {tip:?} {under:?}");
            }
        }
        // Both ends of a cable show, though neither has room for its name.
        change(&mut rt, |s| s.panel(Panel::Routing));
        settle(&mut rt);
        let link = rt.state.editor.graph.connections[0].clone();
        let key = format!("edit-{}", State::cable_key(&link.source, &link.target));
        let row = get(&rt, &key);
        let inside = format!("{}/", row.path);
        let mut names = now(&rt);
        names.retain(|e| e.path.starts_with(&inside) && e.text.is_some());
        assert_eq!(names.len(), 3, "{names:?}");
        assert!(names[0].rect[2] >= 60. && names[2].rect[2] >= 60., "{w}");
        assert!(names.iter().all(|e| right(e) <= right(&row) + 0.5), "{w}");
    }
    assert!(tips >= 9, "only {tips} tooltips");
}

#[test]
fn a_vendor_gives_way_to_the_name_and_a_short_row_needs_no_tooltip() {
    let mut rt = driver("editor", 1280., 768.);
    let texts = |rt: &Runtime<State>, i: usize| {
        let inside = format!("{}/", get(rt, &format!("plugin-{i}")).path);
        let mut all = now(rt);
        all.retain(|e| e.path.starts_with(&inside) && e.text.is_some());
        all.swap_remove(0)
    };
    change(&mut rt, |s| {
        for (plugin, name) in s.files.plugins.iter_mut().zip([
            "Echo",
            "Linear phase equalizer 1",
            "Linear phase equalizer number 12",
        ]) {
            plugin.name = name.into();
            plugin.vendor = Some("Studio Nord".into());
        }
        s.files.scan_id += 1;
    });
    settle(&mut rt);
    let [short, near, long] = [0, 1, 2].map(|i| texts(&rt, i));
    assert_eq!(short.text.as_deref(), Some("echo · studio nord"));
    assert!(!short.text_cut && get(&rt, "plugin-0").help.is_none());
    // Two letters of a vendor say nothing, so the name stands alone and whole.
    assert_eq!(near.text.as_deref(), Some("linear phase equalizer 1"));
    assert!(!near.text_cut);
    let help = get(&rt, "plugin-1").help;
    assert_eq!(
        help.as_deref(),
        Some("linear phase equalizer 1 · studio nord")
    );
    assert!(long.text_cut);
    // How to use the list is said once, with the list.
    let list = heard::hear(&rt, "plugin-list");
    assert!(list.description.contains("Drag it onto"), "{list:?}");
    let row = heard::hear(&rt, "plugin-1");
    assert_eq!(row.name, "Insert Linear phase equalizer 1, Studio Nord");
    assert_eq!(row.description, "");
}

#[test]
fn a_cable_in_hand_never_paints_over_the_way_out() {
    for (w, h) in [(533., 640.), (1280., 768.)] {
        for name in [
            "Microphone",
            "Meridian Channel Strip Collection Vocal",
            "MeridianChannelStripCollectionVocalWithoutASpace",
        ] {
            let mut rt = driver("routing", w, h);
            change(&mut rt, |s| {
                s.faders = Some(false);
                s.editor.graph.nodes[0].name = name.into();
                let id = s.editor.graph.nodes[0].id.clone();
                s.wire(&id);
            });
            settle(&mut rt);
            let words = format!("connect from {name}");
            let all = now(&rt);
            let words = all.iter().find(|e| e.text.as_deref() == Some(&words));
            let words = words.expect("what is in hand");
            let cancel = get(&rt, "cancel-wire");
            assert!(whole(&cancel) && !words.text_cut, "{name} at {w}");
            assert!(right(words) <= cancel.rect[0], "{name} at {w}");
            // The letters themselves too, not only the box around them.
            let [x, y, _, h] = words.rect;
            let row = paint(&rt, [x, y, right(&cancel) - x, h]);
            let over = |it: &&Instance| {
                let end = it.rect[0] + it.rect[2];
                it.rect[0] < cancel.rect[0] - 0.5 && end > cancel.rect[0] + 0.5
            };
            assert_eq!(row.iter().filter(over).count(), 0, "{name} at {w}");
            assert!(below(words) <= get(&rt, "route-0").rect[1] + 0.5);
        }
    }
}

// ---- Heights ----

const VIEWS: [Panel; 4] = [Panel::Library, Panel::Routing, Panel::Presets, Panel::Midi];

#[test]
fn the_heads_of_the_sections_keep_their_height_in_the_smallest_windows() {
    for (size, scale) in [
        ((533., 400.), 100),
        ((533., 400.), 125),
        ((533., 400.), 150),
        ((640., 480.), 150),
        ((640., 480.), 125),
    ] {
        for view in VIEWS {
            let mut rt = window("editor", size.0, size.1, Some(POLL));
            change(&mut rt, |s| {
                s.settings.preferences.ui_scale = scale;
                s.panel(view);
            });
            settle(&mut rt);
            let at = format!("{view:?} at {size:?} and {scale} %");
            for key in ["toggle-telemetry", "toggle-faders", "hide-side"] {
                let e = get(&rt, key);
                assert!(whole(&e), "{at}: {key} {:?} {:?}", e.rect, e.visible);
                assert!(e.rect[3] >= 23.9, "{at}: {key} {:?}", e.rect);
            }
            if view == Panel::Library {
                for key in ["toggle-library", "scan", "field-plugins", "plugin-0"] {
                    let e = get(&rt, key);
                    assert!(whole(&e), "{at}: {key} {:?} {:?}", e.rect, e.visible);
                }
                // A message takes no room of the view. Where it has no board to lie
                // on, what it covers comes into sight for the keyboard.
                change(&mut rt, |s| s.message = "x".repeat(120));
                for key in ["hide-side", "toggle-library", "field-plugins", "folders"] {
                    focus(&mut rt, key);
                    settle(&mut rt);
                    let e = get(&rt, key);
                    assert!(whole(&e), "{at}: {key} {:?} {:?}", e.rect, e.visible);
                }
            }
        }
    }
}

#[test]
fn a_section_that_opens_comes_into_view() {
    for (w, h) in [(853., 512.), (1024., 640.), (1280., 768.)] {
        let mut rt = driver("editor", w, h);
        for view in [Panel::Library, Panel::Midi] {
            for (button, part, other) in [
                ("toggle-telemetry", "telemetry", "faders"),
                ("toggle-faders", "master-io", "telemetry"),
            ] {
                for both in [true, false] {
                    change(&mut rt, |s| {
                        s.panel(view);
                        s.telemetry = both && other == "telemetry";
                        s.faders = Some(both && other == "faders");
                    });
                    settle(&mut rt);
                    focus(&mut rt, button);
                    stroke(&mut rt, Key::Enter);
                    settle(&mut rt);
                    settle(&mut rt);
                    let part = get(&rt, part);
                    let at = format!("{button} at {w}x{h}, {view:?}, both {both}");
                    assert!(whole(&part), "{at}: {:?} {:?}", part.rect, part.visible);
                }
            }
        }
    }
}

// ---- Its edges ----

#[test]
fn everything_in_a_panel_begins_at_one_edge() {
    for (w, pad) in [(533., 10.), (1280., 14.)] {
        let mut rt = driver("editor", w, 768.);
        change(&mut rt, |s| s.telemetry = true);
        settle(&mut rt);
        let start = sidebar::RAIL + 1. + pad;
        let text = |rt: &Runtime<State>, words: &str| {
            let all = now(rt);
            let e = all.iter().find(|e| e.text.as_deref() == Some(words));
            e.unwrap_or_else(|| panic!("no {words}")).rect[0]
        };
        let title = if w < 770. { "plugins" } else { "VST3 plugins" };
        for words in ["Telemetry", "Master I/O", title, "dsp workload"] {
            assert_eq!(text(&rt, words), start, "{words} at {w}");
        }
        assert_eq!(text(&rt, "compressor · studio"), start, "{w}");
        for key in ["dsp-load", "master-in", "field-plugins", "folders"] {
            assert_eq!(get(&rt, key).rect[0], start, "{key} at {w}");
        }
        for (view, words) in [(Panel::Routing, "Routing"), (Panel::Presets, "Presets")] {
            change(&mut rt, |s| s.panel(view));
            settle(&mut rt);
            assert_eq!(text(&rt, words), start, "{words} at {w}");
        }
        assert_eq!(get(&rt, "new").rect[0], start, "{w}");
    }
}

#[test]
fn an_open_row_has_one_line_below_its_box() {
    let mut rt = driver("editor", 1280., 768.);
    let path = rt.state.files.plugins[0].path.clone();
    change(&mut rt, |s| {
        s.faders = Some(false);
        s.files.selected_plugin = Some(path);
    });
    settle(&mut rt);
    let (box_, next) = (get(&rt, "library-details-0"), get(&rt, "library-row-1"));
    assert_eq!(below(&box_), next.rect[1]);
    let (row, next) = (next, get(&rt, "library-row-2"));
    assert_eq!(below(&row) + 1., next.rect[1]);
}

#[test]
fn a_gain_s_figures_stay_in_place_while_their_number_changes() {
    let mut rt = driver("editor", 1280., 768.);
    let mut ends = vec![];
    for (gain, words) in [
        (-9.9, "-9.9 db"),
        (-10., "-10.0 db"),
        (0., "0.0 db"),
        (6., "+6.0 db"),
        (12., "+12.0 db"),
        (-60., "-∞ db"),
    ] {
        change(&mut rt, |s| s.session.output_gain = gain);
        settle(&mut rt);
        let inside = format!("{}/", get(&rt, "reset-out").path);
        let all = now(&rt);
        let figures = all
            .iter()
            .find(|e| e.path.starts_with(&inside) && e.text.is_some())
            .unwrap();
        assert_eq!(figures.text.as_deref(), Some(words));
        assert!(!figures.text_cut, "{words}");
        // The last thing painted in it is the `b`, wherever the sign begins.
        let paint = paint(&rt, figures.rect);
        let last = paint.iter().map(|it| it.rect[0] + it.rect[2]);
        ends.push(last.fold(0., f32::max));
    }
    assert!(
        ends.iter().all(|end| (end - ends[0]).abs() < 0.6),
        "{ends:?}"
    );
}

// ---- The rail's tooltips ----

#[test]
fn a_tooltip_of_the_rail_lies_beside_it() {
    for (w, h) in [(533., 400.), (1280., 768.)] {
        let mut rt = driver("editor", w, h);
        for key in ["library", "routing", "presets", "midi", "undo", "redo"] {
            let tip = tip(&mut rt, key).unwrap_or_else(|| panic!("no tip for {key}"));
            let button = get(&rt, key);
            assert!(tip[0] >= right(&button), "{key}: {tip:?}");
            let middle = button.rect[1] + button.rect[3] / 2.;
            assert!((tip[1] + tip[3] / 2. - middle).abs() < 3., "{key}: {tip:?}");
        }
    }
}

// ---- A message ----

const WINDOWS: [(f32, f32); 4] = [(1280., 768.), (853., 512.), (533., 400.), (355., 267.)];
const LONG: &str = "The audio device could not be opened with these settings. The driver reported that another application has exclusive control of the input. Close that application, or turn off exclusive mode in the settings of the device, then start the audio again.";
/// The sign for how far the body is scrolled in a small window. No pointer and no
/// key can reach it.
fn is_thumb(e: &ElementInfo) -> bool {
    e.path.ends_with("body-scroll/thumb") && e.inert && !e.focusable
}
/// Everything in the window but the message, and where it is. The body can be
/// scrolled in a small window, so there the message covers its foot, and the sign
/// for that comes with it.
fn places(rt: &Runtime<State>) -> Vec<(String, [f32; 4])> {
    let mut all = now(rt);
    let own = |path: &str| path.split('/').any(|part| part == "notice");
    all.retain(|e| e.key.as_ref().is_some_and(|key| key != "body-scroll") && !own(&e.path));
    all.retain(|e| !is_thumb(e));
    // The mark of the rule about presses has no size, and is another one whenever
    // there are other controls.
    all.retain(|e| {
        !e.key
            .as_ref()
            .is_some_and(|key| key.starts_with("controls-"))
    });
    all.into_iter().map(|e| (e.key.unwrap(), e.rect)).collect()
}
fn overlap(a: &ElementInfo, b: &ElementInfo) -> bool {
    let [a, b] = [a.visible, b.visible];
    (0..2).all(|i| (a[i] + a[i + 2]).min(b[i] + b[i + 2]) - a[i].max(b[i]) > 0.6)
}

#[test]
fn nothing_moves_when_a_message_comes_or_goes() {
    for (scene, panel, windows) in [
        ("editor", Panel::Library, &WINDOWS[..]),
        ("editor", Panel::Routing, &WINDOWS[..1]),
        ("inspect", Panel::Library, &WINDOWS[..2]),
    ] {
        let mut rt = driver(scene, 1280., 768.);
        for &(w, h) in windows {
            resize(&mut rt, w, h);
            change(&mut rt, |s| {
                s.panel(panel);
                s.message.clear();
            });
            settle(&mut rt);
            let before = places(&rt);
            assert!(before.len() > 15, "{scene} {w}x{h}: {}", before.len());
            for message in ["Saved.", LONG, ""] {
                change(&mut rt, |s| match message {
                    "" => s.message.clear(),
                    LONG => s.fail(message),
                    _ => s.notice(message),
                });
                assert_eq!(find(&rt, "notice").is_some(), !message.is_empty());
                rt.frame(0.4);
                let after = places(&rt);
                let moved: Vec<_> = before.iter().filter(|it| !after.contains(it)).collect();
                let at = format!("{scene} {w}x{h} {panel:?} {}", message.len());
                assert!(moved.is_empty(), "{at}: {moved:?}");
                assert_eq!(after.len(), before.len(), "{at}");
            }
        }
    }
}

/// The sign for how far the body is scrolled lies on the body, not below it. It is
/// only a sign: a press goes to what is under it.
#[test]
fn the_thumb_of_the_body_is_on_top_and_takes_no_press() {
    let mut rt = driver("editor", 355., 267.);
    change(&mut rt, |s| {
        s.panel(Panel::Library);
        s.fail(LONG);
    });
    settle(&mut rt);
    let sign = now(&rt).into_iter().find(is_thumb).expect("a thumb");
    let [x, y, w, h] = sign.visible;
    assert!(w > 5. && h > 20., "{:?}", sign.visible);
    let above = rt.drawn_above("workspace");
    let on_top = above
        .iter()
        .any(|it| (0..4).all(|i| (it.rect[i] - sign.visible[i]).abs() < 0.6));
    assert!(on_top, "{:?} is not among {above:?}", sign.visible);
    let pressed = rune::Pick::new().interactive(true);
    let under = rt
        .element_at_with(x + w / 2., y + h / 2., pressed)
        .expect("the body");
    assert!(!under.path.as_str().contains("thumb"), "{under:?}");
}

/// The scenes with a message and what can be done about it.
#[test]
fn a_message_shows_its_words_and_covers_no_command() {
    let scenes = [
        ("settings-offer", Some("startup-settings")),
        ("stopped-plugin", Some("reload-stopped")),
        ("stop-unconfirmed", Some("retry-stop")),
        ("blocked", Some("review-blocked")),
        ("long-error", None),
    ];
    for (scene, answer) in scenes {
        let mut rt = driver(scene, 1280., 768.);
        assert!(!rt.state.message.is_empty(), "{scene}");
        for (w, h) in WINDOWS {
            resize(&mut rt, w, h);
            rt.frame(0.016);
            let all = now(&rt);
            let find = |key: &str| all.iter().find(|e| e.key.as_deref() == Some(key));
            let get = |key: &str| find(key).unwrap_or_else(|| panic!("no {key}"));
            let at = format!("{scene} {w}x{h}");
            let (bar, text) = (get("notice"), get("notice-text"));
            assert!(
                whole(bar) && whole(text),
                "{at}: {:?} {:?}",
                bar.rect,
                text.rect
            );
            // Three lines, or all there are.
            let more = find("notice-more");
            let least = if more.is_some() { 3. } else { 1. };
            assert!(text.rect[3] >= least * 16., "{at}: {:?}", text.rect);
            let buttons = [Some("dismiss-notice"), answer, more.map(|_| "notice-more")];
            for key in buttons.into_iter().flatten() {
                let button = get(key);
                assert!(whole(button), "{at}: {key} {:?}", button.rect);
                assert!(!overlap(button, text), "{at}: {key}");
                assert!(
                    button.rect[2] >= 24. && button.rect[3] >= 24.,
                    "{at}: {key}"
                );
            }
            assert!(!overlap(bar, get("status-bar")), "{at}");
            if w < 533. {
                continue;
            }
            // It takes a hand off no command, and covers nothing of a panel.
            for key in ["zoom-controls", "overview", "board-notes"] {
                if let Some(other) = find(key) {
                    assert!(!overlap(bar, other), "{at}: {key} {:?}", other.visible);
                }
            }
            for panel in sides(&rt).into_iter().flatten() {
                assert!(
                    !overlap(bar, &panel),
                    "{at}: {:?} {:?}",
                    bar.rect,
                    panel.rect
                );
            }
        }
    }
}

/// Where a message has no board to lie on, it is below the body, and the body can
/// be scrolled: with the wheel, and to whatever the keyboard goes to.
#[test]
fn what_a_message_covers_in_a_small_window_can_be_reached() {
    for (scene, last) in [("editor", "scan"), ("inspect", "connect")] {
        let mut rt = window(scene, 355., 267., Some(POLL));
        change(&mut rt, |s| s.fail(LONG));
        settle(&mut rt);
        assert!(!whole(&get(&rt, "redo")), "{scene}");
        let mut met: Vec<String> = vec![];
        for _ in 0..70 {
            stroke(&mut rt, Key::Tab);
            rt.frame(0.1);
            rt.frame(0.1);
            let all = now(&rt);
            let e = all.iter().find(|e| e.focused).expect("focus");
            // The inspector leaves no board here, and so nothing of a card.
            let board = e.path.contains("board/");
            let seen = whole(e) || e.rect[3] > 80. && e.visible[3] >= 24.;
            assert!(
                board || seen,
                "{scene} {:?} {:?} {:?}",
                e.key,
                e.rect,
                e.visible
            );
            let key = e.key.clone().unwrap_or_default();
            if met.first() == Some(&key) {
                break;
            }
            met.push(key);
        }
        for key in ["redo", "dismiss-notice", last] {
            assert!(met.iter().any(|it| it == key), "{scene}: {key} {met:?}");
        }
    }

    let mut rt = driver("editor", 355., 267.);
    change(&mut rt, |s| s.fail(LONG));
    settle(&mut rt);
    for _ in 0..6 {
        rt.wheel(20., 100., -60.);
        rt.frame(0.1);
    }
    settle(&mut rt);
    let redo = get(&rt, "redo");
    assert!(whole(&redo), "{:?} {:?}", redo.rect, redo.visible);
}

/// A note that hangs is stopped at once, not after the message is gone.
#[test]
fn no_message_covers_all_notes_off() {
    for scene in ["editor", "settings-offer", "stopped-plugin", "lost"] {
        let mut rt = driver(scene, 355.33, 266.67);
        for (w, h) in [
            (355.33, 266.67),
            (426.67, 320.),
            (506.67, 333.33),
            (640., 267.),
        ] {
            resize(&mut rt, w, h);
            for (long, open) in [(false, false), (false, true), (true, false), (true, true)] {
                let own = rt.state.message.clone();
                change(&mut rt, |s| {
                    s.inspector = false;
                    s.panel(Panel::Midi);
                    (s.telemetry, s.faders) = (open, Some(open));
                    if long || scene == "editor" {
                        s.message = if long { LONG.into() } else { "Saved.".into() };
                    }
                });
                settle(&mut rt);
                let at = format!("{scene} at {w}x{h}, long: {long}, open: {open}");
                for key in ["midi-panic", "notice", "notice-text", "dismiss-notice"] {
                    let e = get(&rt, key);
                    assert!(whole(&e), "{at}: {key} {:?} {:?}", e.rect, e.visible);
                }
                // At least a line of it, and in the smallest window two.
                let lines = if open { 1. } else { 2. };
                let words = get(&rt, "notice-text").rect[3];
                assert!(!long || words >= lines * 16., "{at}: {words}");
                let answers = now(&rt).into_iter();
                let bar = format!("{}/", get(&rt, "notice").path);
                let mut answers =
                    answers.filter(|e| e.path.starts_with(&bar) && e.role == "button");
                assert!(answers.all(|e| whole(&e) && e.rect[3] >= 23.9), "{at}");
                change(&mut rt, |s| s.message = own);
            }
        }
    }
}

/// A board that is too small for a message is one that can be scrolled.
#[test]
fn a_message_has_a_place_in_a_window_of_any_size() {
    let mut rt = driver("inspect", 1280., 768.);
    change(&mut rt, |s| s.fail(LONG));
    for (w, heights) in [
        (355., &[267., 334., 336.][..]),
        (480., &[267., 336.]),
        (532., &[336., 400.]),
        (533., &[267., 335., 336., 400.]),
        (600., &[336.]),
        (769., &[336., 400.]),
        (770., &[336., 400.]),
        (860., &[335., 336.]),
        (1199., &[336.]),
        (1200., &[336., 400., 480.]),
        (1320., &[336.]),
    ] {
        for h in heights {
            for sidebar in [true, false] {
                change(&mut rt, |s| s.sidebar = sidebar);
                resize(&mut rt, w, *h);
                rt.frame(0.016);
                let all = now(&rt);
                let get = |key: &str| all.iter().find(|e| e.key.as_deref() == Some(key)).unwrap();
                for key in ["notice", "status-bar", "dismiss-notice", "notice-text"] {
                    let e = get(key);
                    assert!(whole(e), "{w}x{h}: {key} {:?} {:?}", e.rect, e.visible);
                }
                assert!(!overlap(get("notice"), get("status-bar")), "{w}x{h}");
            }
        }
    }
}

// ---- What is said twice in the window, is said alike ----

/// The elements of the sidebar, the header, the strips and the menus.
fn around(rt: &Runtime<State>) -> Vec<ElementInfo> {
    let mut all = now(rt);
    let part = |e: &&ElementInfo| {
        let key = e.key.as_deref().unwrap_or_default();
        let parts = [
            "title-bar",
            "status-bar",
            "notice",
            "commands",
            "menu",
            "menu-sub",
        ];
        key.starts_with("sidebar-") || parts.contains(&key)
    };
    let roots: Vec<_> = all
        .iter()
        .filter(part)
        .map(|e| format!("{}/", e.path))
        .collect();
    all.retain(|e| roots.iter().any(|root| e.path.starts_with(root.as_str())));
    all
}

#[test]
fn a_state_has_one_name_and_one_ink_in_the_window() {
    for (w, h) in [(1280., 768.), (533., 400.)] {
        for scene in [
            "settings-offer",
            "stop-unconfirmed",
            "lost",
            "editor",
            "clipped",
        ] {
            let mut rt = driver(scene, w, h);
            change(&mut rt, |s| {
                s.dialog = Dialog::None;
                s.message.clear();
                s.sidebar = true;
                s.inspector = false;
                s.levels.clear_dropouts();
            });
            settle(&mut rt);
            let strip = get(&rt, "engine-state");
            let head = format!("{}/", get(&rt, "telemetry-head").path);
            let all = now(&rt).into_iter();
            let mut flags = all.filter(|e| e.path.starts_with(&head)).filter(|e| {
                let text = e.text.as_deref().unwrap_or_default();
                text.starts_with("[ ") && text.ends_with(" ]")
            });
            let flag = flags.next().unwrap_or_else(|| panic!("{scene} at {w}"));
            // The strip is wider than the sidebar, so it can say it in full.
            let (long, short) = (strip.text.unwrap(), flag.text.unwrap());
            let one = long == short
                || (long.as_str(), short.as_str()) == ("[ disconnected ]", "[ lost ]");
            assert!(one, "{scene} at {w}: {long} and {short}");
            assert_eq!(strip.text_color, flag.text_color, "{scene} at {w}");
        }
    }
}

/// `plugin` and `db`, as the old application wrote them. A screen reader gets
/// the usual spelling. The MIDI view has a test of its own for that.
#[test]
fn what_is_drawn_says_plugin_and_db() {
    let mut said = 0;
    let scenes = [
        "editor",
        "empty",
        "first-use",
        "scan",
        "clipped",
        "menu-card",
        "menu-canvas",
        "menu-library",
        "blocked",
        "stopped-plugin",
        "coach-offer",
        "coach-add",
    ];
    for (w, h, scenes) in [(1280., 768., &scenes[..]), (533., 400., &scenes[..2])] {
        for scene in scenes {
            let mut rt = driver(scene, w, h);
            let mut check = |rt: &Runtime<State>, view: &str| {
                for e in around(rt) {
                    let text = e.text.unwrap_or_default();
                    let usual = ["plug-in", "Plug-in", "dB"]
                        .iter()
                        .any(|it| text.contains(it));
                    assert!(!usual, "{scene}, {view} at {w}: {text}");
                    said += usize::from(e.label.is_some_and(|name| name.contains("lug-in")));
                }
            };
            check(&rt, "");
            if !["editor", "empty"].contains(scene) {
                continue;
            }
            for panel in [Panel::Library, Panel::Routing, Panel::Presets] {
                change(&mut rt, |s| {
                    s.sidebar = true;
                    s.panel(panel);
                });
                check(&rt, "a view");
            }
        }
    }
    assert!(said > 20, "only {said} names have the usual spelling");
}

/// Messages are written in many files, all in the usual spelling. The notice and
/// the strip draw them in ours, and a screen reader gets them as they are.
#[test]
fn a_message_is_drawn_in_our_spelling_and_read_as_it_was_written() {
    for (told, seen) in [
        ("Copied 3 plug-in(s).", "Copied 3 plugin(s)."),
        ("Plug-ins: 2 plug-ins.", "Plugins: 2 plugins."),
        ("The plug-in's −6.0 dB.", "The plugin's −6.0 db."),
        ("The plug-in’s, in dB…", "The plugin’s, in db…"),
        (r"No C:\My plug-ins\dB.vst3", r"No C:\My plug-ins\dB.vst3"),
    ] {
        for (w, h) in WINDOWS {
            let mut rt = driver("failed", w, h);
            change(&mut rt, |s| s.fail(told));
            settle(&mut rt);
            let bar = format!("{}/", get(&rt, "notice").path);
            let drawn = now(&rt).into_iter().filter(|e| e.path.starts_with(&bar));
            let drawn: Vec<_> = drawn.filter_map(|e| e.text).collect();
            assert!(drawn.iter().any(|text| text == seen), "{w}: {drawn:?}");
            let names = heard::names(&rt);
            assert!(names.iter().any(|name| name == told), "{w}: {names:?}");
            assert!(names.iter().all(|name| name == told || name != seen), "{w}");
            // The strip has what the look for devices ended with.
            change(&mut rt, |s| {
                s.clear_notice();
                s.picker.error = Some(told.into());
            });
            settle(&mut rt);
            let strip = get(&rt, "status-message");
            assert_eq!(heard::hear(&rt, "status-message").name, told, "{w}");
            let whole = strip.text.as_deref() == Some(seen) && !strip.text_cut;
            assert!(
                whole || strip.help.as_deref() == Some(seen),
                "{w}: {strip:?}"
            );
        }
    }
}

/// The rows of the routing list are written as the cards are.
#[test]
fn the_routing_list_has_the_style_of_the_cards() {
    let mut rt = driver("editor", 1280., 768.);
    change(&mut rt, |s| s.panel(Panel::Routing));
    settle(&mut rt);
    let row = format!("{}/", get(&rt, "route-0").path);
    let mut all = now(&rt).into_iter();
    let name = all
        .find(|e| e.path.starts_with(&row) && e.text.is_some())
        .unwrap();
    let words = name.text.clone().unwrap();
    // One column for each letter, and small ones: it paints what `mono` does.
    let wide = words.chars().count() as f32 * COLUMN;
    assert!(name.rect[2] >= wide, "{name:?}");
    let paint = |rt: &Runtime<State>| {
        let shapes = paint(rt, get(rt, "route-0").rect);
        shapes.iter().map(|it| it.rect).collect::<Vec<_>>()
    };
    let before = paint(&rt);
    change(&mut rt, |s| {
        let name = &mut s.editor.graph.nodes[0].name;
        *name = name.to_lowercase();
    });
    settle(&mut rt);
    assert_eq!(paint(&rt), before, "{words} has capitals");
}

/// Every head of the inspector and of the sidebar, in every window.
#[test]
fn the_dashes_of_a_head_are_whole_or_not_there_in_both_panels() {
    let mut seen = 0;
    for (w, h) in [(1600., 900.), (1280., 768.), (860., 560.), (533., 400.)] {
        for scene in [
            "inspect",
            "effect",
            "cable",
            "routing",
            "midi",
            "scan",
            "library-blocked",
        ] {
            let mut rt = driver(scene, w, h);
            settle(&mut rt);
            for e in now(&rt)
                .iter()
                .filter(|e| e.text.as_deref() == Some("————"))
            {
                let [w_all, w_seen] = [e.rect[2], e.visible[2]];
                let gone = w_seen < 0.1 || e.visible[3] < 0.1;
                assert!(
                    gone || (w_all - w_seen).abs() < 0.1,
                    "{scene} at {w}: {e:?}"
                );
                seen += usize::from(!gone);
            }
        }
    }
    assert!(seen > 60, "only {seen}");
}

// ---- Focus, when the inspector takes the panel's place ----

/// The row that was pressed goes. A cable or a card that has the focus because of
/// that would be deleted with the next key, though nobody went to it.
#[test]
fn a_row_that_gives_way_to_the_inspector_leaves_the_keyboard_in_it() {
    let known = |rt: &Runtime<State>| {
        let graph = &rt.state.editor.graph;
        (graph.nodes.len(), graph.connections.len())
    };
    for (panel, key) in [(Panel::Routing, "route-0"), (Panel::Library, "plugin-0")] {
        for by_keys in [true, false] {
            let mut rt = driver("editor", 853., 512.);
            change(&mut rt, |s| {
                s.sidebar = true;
                s.panel(panel);
            });
            settle(&mut rt);
            if by_keys {
                focus(&mut rt, key);
                stroke(&mut rt, Key::Enter);
            } else {
                click(&mut rt, key);
            }
            settle(&mut rt);
            assert!(find(&rt, "sidebar-body").is_none() && find(&rt, key).is_none());
            let on = now(&rt).into_iter().find(|e| e.focused).expect("focus");
            assert_eq!(
                on.key.as_deref(),
                Some("close-inspector"),
                "{key} {by_keys}"
            );
            assert_eq!(on.focus_visible, by_keys, "{key}");
            let before = known(&rt);
            stroke(&mut rt, Key::Delete);
            settle(&mut rt);
            assert_eq!(known(&rt), before, "{key} {by_keys}");
        }
    }
    // A card that was pressed keeps the keyboard.
    let mut rt = driver("editor", 853., 512.);
    let id = effect(&rt.state);
    let card = format!("node-{id}");
    change(&mut rt, |s| {
        s.sidebar = true;
        s.inspector = false;
    });
    settle(&mut rt);
    focus(&mut rt, &card);
    stroke(&mut rt, Key::Enter);
    settle(&mut rt);
    assert!(find(&rt, "inspector").is_some());
    assert_eq!(focused(&rt).as_deref(), Some(card.as_str()));
}
