use super::*;
use rune::{App, AppSpec, Env, Key, KeyEvent, Mods, Runtime};

mod accessibility;
mod faults;
mod first_use;
#[cfg(feature = "session-fixture")]
mod session;

fn driver(scene: fn(&mut State), w: f32, h: f32) -> Runtime<State> {
    let app = App::new(AppSpec {
        poll: Some(State::poll),
        on_key: Some(State::key_down),
        ..AppSpec::new(
            "PatchTray UI tests",
            (w, h),
            State::default,
            crate::ui::view,
        )
    })
    .init(move || {
        let mut s = State::default();
        scene(&mut s);
        s
    })
    .on_key_capture(State::key_first);
    let mut rt = app.headless_runtime((w, h), Env::new(true, 1.));
    rt.frame(0.);
    rt
}

fn press(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("No control '{key}'"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.016);
}
fn stroke(rt: &mut Runtime<State>, key: Key, ctrl: bool) {
    rt.key(KeyEvent {
        key,
        mods: Mods {
            cmd: ctrl,
            ctrl,
            ..Mods::default()
        },
    });
    rt.frame(0.016);
}

#[test]
fn first_run_can_choose_independent_endpoints_without_opening_streams() {
    let mut rt = driver(setup, 1120., 720.);
    assert!(rt.state.picker.config().is_none());
    press(&mut rt, "input-1");
    press(&mut rt, "output-0");
    assert_eq!(
        rt.state
            .picker
            .config()
            .unwrap()
            .input_endpoint_id
            .as_deref(),
        Some("Line in (USB Audio)")
    );
    assert_eq!(rt.state.dialog, Dialog::Devices);
    press(&mut rt, "choose");
    assert!(rt.state.settings.setup.completed);
    assert_eq!(rt.state.dialog, Dialog::None);
    assert!(rt.state.editor.has_path() && !rt.state.running());
    press(&mut rt, "run");
    assert_eq!(rt.state.dialog, Dialog::Start);
    assert!(!rt.state.running());
    stroke(&mut rt, Key::Escape, false);
    assert_eq!(rt.state.dialog, Dialog::None);
    assert!(!rt.state.running());
}
#[test]
fn edit_without_devices_and_insert_then_undo_redo() {
    let mut rt = driver(
        |s| {
            setup(s);
            s.files.plugins.push(Plugin {
                name: "Gain".into(),
                path: "C:/Fx/Gain.vst3".into(),
                vendor: None,
            });
        },
        1280.,
        800.,
    );
    press(&mut rt, "offline");
    assert!(!rt.state.running() && rt.state.settings.setup.skipped);
    press(&mut rt, "plugin-0");
    assert_eq!(rt.state.editor.graph.nodes.len(), 3);
    assert!(rt.state.editor.has_path());
    assert!(rt.state.inspector && rt.state.editor.dirty);
    press(&mut rt, "bypass");
    assert!(rt.state.editor.current().unwrap().bypassed);
    press(&mut rt, "undo");
    assert!(!rt.state.editor.current().unwrap().bypassed);
    press(&mut rt, "undo");
    assert_eq!(rt.state.editor.graph.nodes.len(), 2);
    press(&mut rt, "redo");
    assert_eq!(rt.state.editor.graph.nodes.len(), 3);
}
/// The first cable's handle on the board.
fn first_wire(rt: &Runtime<State>) -> String {
    let link = &rt.state.editor.graph.connections[0];
    State::cable_key(&link.source, &link.target)
}
#[test]
fn wiring_is_possible_without_dragging() {
    let mut rt = driver(empty, 1240., 720.);
    let wire = first_wire(&rt);
    press(&mut rt, &wire);
    assert!(rt.state.editor.cable.is_some());
    press(&mut rt, "disconnect");
    assert!(!rt.state.editor.has_path());
    press(&mut rt, "routing");
    press(&mut rt, "start-0");
    assert!(rt.state.editor.patching.is_some());
    press(&mut rt, "route-1");
    assert!(rt.state.editor.has_path());
    press(&mut rt, "pair-0-1");
    let g = &rt.state.editor.graph;
    assert_eq!(g.channel_pairs(&g.connections[0]), vec![(0, 0), (0, 1)]);
}
#[test]
fn drag_one_node_undo_without_processing_audio() {
    let mut rt = driver(empty, 1240., 720.);
    let id = "node-device-input-1";
    let (x, y) = rt.find(id).unwrap();
    let start = rt.state.editor.graph.clone();
    rt.pointer_down(x, y);
    rt.pointer_move(x + 70., y - 80.);
    rt.pointer_up(x + 70., y - 80.);
    rt.frame(0.016);
    assert_ne!(rt.state.editor.graph, start);
    press(&mut rt, "undo");
    assert_eq!(rt.state.editor.graph, start);
}
#[test]
fn modal_limits_tab_and_does_not_pass_shortcuts_to_canvas() {
    let mut rt = driver(setup, 860., 560.);
    for _ in 0..32 {
        stroke(&mut rt, Key::Tab, false);
        let focused = rt
            .elements()
            .into_iter()
            .find(|e| e.focused)
            .and_then(|e| e.key)
            .expect("dialog focus");
        assert!(
            !matches!(
                focused.as_str(),
                "field-plugins" | "save" | "run" | "routing" | "zoom-in"
            ),
            "focus escaped to {focused}"
        );
    }
    stroke(&mut rt, Key::Command('s'), true);
    assert_eq!(rt.state.dialog, Dialog::Devices);
    stroke(&mut rt, Key::Escape, false);
    stroke(&mut rt, Key::Command('s'), true);
    assert_eq!(rt.state.dialog, Dialog::Save);
}
#[test]
fn scenes_have_named_accessible_controls_at_both_window_sizes() {
    let mut problems = vec![];
    for &(name, scene) in SCENES {
        for (w, h) in [(1280., 800.), (860., 560.)] {
            let rt = driver(scene, w, h);
            let issues = rt.a11y_audit();
            if !issues.is_empty() {
                problems.push(format!("{name}/{w} {} {:?}", issues.len(), issues.first()));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

fn effect_id(rt: &Runtime<State>) -> String {
    rt.state
        .editor
        .graph
        .nodes
        .iter()
        .find(|n| n.kind == crate::graph::Kind::Plugin)
        .unwrap()
        .id
        .clone()
}

#[test]
fn direct_controls_on_the_card_own_their_drag_and_keys() {
    let mut rt = driver(editor, 1280., 800.);
    let id = effect_id(&rt);
    let key = format!("knob-{id}-0-0");
    let graph = rt.state.editor.graph.clone();
    let (x, y) = rt.find(&key).expect("threshold control on the card");
    let value = |rt: &Runtime<State>| rt.state.params.param(&id, 0).unwrap().value;
    let before = value(&rt);
    rt.pointer_down(x, y);
    rt.frame(0.016);
    rt.pointer_move(x, y - 32.);
    rt.frame(0.016);
    rt.pointer_up(x, y - 32.);
    rt.frame(0.016);
    let dragged = value(&rt);
    assert!(dragged > before);
    assert_eq!(rt.state.editor.graph, graph);
    assert!(!rt.state.inspector);
    press(&mut rt, &key);
    stroke(&mut rt, Key::Right, false);
    assert!(value(&rt) > dragged);
    stroke(&mut rt, Key::Delete, false);
    assert!((value(&rt) - 0.5).abs() < 1e-4);
    assert_eq!(rt.state.editor.graph, graph);
    let before = rt.state.editor.resolved();
    rt.wheel_event(rune::WheelEvent::new(0., -12.).at(x, y));
    rt.frame(0.016);
    assert!(rt.state.editor.resolved().zoom < before.zoom);
    assert!((value(&rt) - 0.5).abs() < 1e-4);
}

#[test]
fn page_and_bypass_on_the_card_do_not_open_the_inspector_or_move_the_patch() {
    let mut rt = driver(editor, 1280., 800.);
    let id = effect_id(&rt);
    let pos = |rt: &Runtime<State>| {
        let n = rt.state.editor.graph.node(&id).unwrap();
        (n.x, n.y)
    };
    let start = pos(&rt);
    press(&mut rt, &format!("forward-{id}"));
    assert!(rt.find(&format!("knob-{id}-0-0")).is_none());
    assert!(rt.state.editor.dirty);
    press(&mut rt, &format!("back-{id}"));
    assert!(rt.find(&format!("knob-{id}-0-0")).is_some());
    press(&mut rt, &format!("bypass-{id}"));
    assert!(rt.state.editor.graph.node(&id).unwrap().bypassed);
    assert!(
        rt.state
            .session
            .committed
            .as_ref()
            .unwrap()
            .node(&id)
            .unwrap()
            .bypassed
    );
    assert!(!rt.state.inspector);
    assert_eq!(pos(&rt), start);
}

#[test]
fn adding_live_controls_preserves_tightly_packed_presets() {
    let mut rt = driver(editor, 1280., 800.);
    let id = effect_id(&rt);
    rt.update(|s, _| {
        let plugin = s.editor.graph.node(&id).unwrap();
        let (x, y) = (plugin.x, plugin.y);
        s.editor.graph.nodes[0].x = x;
        s.editor.graph.nodes[0].y = y - 190.;
        s.editor.camera.zoom = 1.;
    });
    let before = rt.state.editor.graph.clone();
    rt.frame(0.016);
    assert!(rt.find(&format!("node-{id}")).is_some());
    // They are on the card, and move neither it nor what it lies on. Only
    // opening the file makes room.
    assert!(rt.find(&format!("knobs-{id}")).is_some());
    assert_eq!(rt.state.editor.graph, before);
}

#[test]
fn the_monitor_picker_does_not_start_or_switch_anything_on_selection() {
    let mut rt = driver(headphones, 1080., 700.);
    let saved = rt.state.settings.audio_device.clone();
    press(&mut rt, "phones-0");
    assert_eq!(rt.state.headphones.selected, "Headphones (USB DAC)");
    assert!(rt.state.headphone_hint().is_none());
    press(&mut rt, "safe-headphones");
    assert!(rt.state.headphones.safe);
    press(&mut rt, "phones-close");
    assert_eq!(rt.state.dialog, Dialog::None);
    assert_eq!(rt.state.settings.audio_device, saved);
    assert!(rt.state.running() && !rt.state.headphones.active());
    press(&mut rt, "headphones");
    assert_eq!(rt.state.dialog, Dialog::Headphones);
    assert_eq!(rt.state.headphones.selected, "Headphones (USB DAC)");
}

#[test]
fn a_cable_is_searchable_without_changing_the_current_asio_destination() {
    let mut rt = driver(asio_copy, 1150., 740.);
    assert!(rt.find("field-monitor").is_some());
    rt.update(|s, _| s.output_search = rune::TextEdit::new("CaBLe"));
    rt.frame(0.016);
    assert!(rt.find("phones-0").is_none());
    press(&mut rt, "phones-5");
    assert_eq!(rt.state.headphones.selected, "CABLE Input");
    assert!(rt.state.headphone_hint().is_none());
    rt.update(|s, _| s.output_search = rune::TextEdit::new("No such device"));
    rt.frame(0.016);
    assert!(rt.find("phones-5").is_none());
    assert_eq!(rt.state.headphones.selected, "CABLE Input");
    assert!(!rt.state.headphones.active());
    press(&mut rt, "phones-close");
    press(&mut rt, "headphones");
    assert!(rt.state.output_search.text.is_empty());
}
#[test]
fn master_gain_owns_its_arrows_and_respects_limits() {
    let mut rt = driver(inspect, 1180., 720.);
    let graph = rt.state.editor.graph.clone();
    press(&mut rt, "master-level");
    stroke(&mut rt, Key::Right, false);
    assert_eq!(rt.state.session.output_gain, 1.);
    for _ in 0..15 {
        stroke(&mut rt, Key::Up, false);
        // A level rises by 3 dB in a tenth of a second at most.
        rt.frame(0.1);
    }
    assert_eq!(rt.state.session.output_gain, 12.);
    stroke(&mut rt, Key::Down, false);
    assert_eq!(rt.state.session.output_gain, 11.);
    assert_eq!(rt.state.editor.graph, graph);
}

#[test]
fn applying_windows_defaults_is_only_a_draft() {
    let mut rt = driver(setup, 1180., 740.);
    assert!(rt.state.picker.config().is_none());
    press(&mut rt, "default-pair");
    let route = rt.state.picker.config().expect("matching endpoints");
    assert_eq!(route.input_endpoint_id.as_deref(), Some("USB microphone"));
    assert_eq!(
        route.output_endpoint_id.as_deref(),
        Some("Headphones (USB DAC)")
    );
    assert_eq!(rt.state.dialog, Dialog::Devices);
    assert!(rt.state.settings.audio_device.is_none());
    assert!(!rt.state.running());
    stroke(&mut rt, Key::Escape, false);
    assert!(rt.state.settings.audio_device.is_none());
}

#[test]
fn searching_a_large_catalog_preserves_the_selection_and_filters_both_lists() {
    let mut rt = driver(studio, 1180., 740.);
    let draft = rt.state.picker.config().unwrap();
    rt.update(|s, _| {
        s.input_search = rune::TextEdit::new("Webcam");
        s.output_search = rune::TextEdit::new("Bluetooth");
    });
    rt.frame(0.016);
    assert!(rt.find("input-0").is_none() && rt.find("output-0").is_none());
    assert!(rt.find("input-2").is_some() && rt.find("output-1").is_some());
    assert_eq!(rt.state.picker.config().as_ref(), Some(&draft));
    press(&mut rt, "input-4");
    press(&mut rt, "output-6");
    assert_eq!(
        rt.state
            .picker
            .config()
            .unwrap()
            .input_endpoint_id
            .as_deref(),
        Some("Webcam microphone")
    );
    assert_eq!(
        rt.state
            .picker
            .config()
            .unwrap()
            .output_endpoint_id
            .as_deref(),
        Some("Bluetooth headset")
    );
    press(&mut rt, "default-pair");
    assert_eq!(rt.state.picker.config(), Some(draft));
    assert!(rt.state.input_search.text.is_empty() && rt.state.output_search.text.is_empty());
    assert!(rt.state.settings.audio_device.is_none() && !rt.state.running());
}

fn focused(rt: &Runtime<State>) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| e.focused)
        .and_then(|e| e.key)
}
fn focus(rt: &mut Runtime<State>, key: &str) {
    rt.update(|s, tx| s.steady.tab_to(tx, key, true));
    rt.frame(0.016);
    assert_eq!(focused(rt).as_deref(), Some(key));
}

#[test]
fn delete_and_backspace_in_the_inspector_reset_only_the_focused_slider() {
    let mut rt = driver(effect, 1280., 800.);
    let id = effect_id(&rt);
    let graph = rt.state.editor.graph.clone();
    focus(&mut rt, "value-0");
    for key in [Key::Delete, Key::Backspace] {
        stroke(&mut rt, Key::End, false);
        assert_eq!(rt.state.params.param(&id, 0).unwrap().value, 1.);
        stroke(&mut rt, key, false);
        let p = rt.state.params.param(&id, 0).unwrap();
        assert!((p.value - p.default).abs() < 0.0001);
        assert_eq!(rt.state.editor.graph, graph);
    }
    focus(&mut rt, "reset-0");
    stroke(&mut rt, Key::Delete, false);
    assert_eq!(rt.state.editor.graph, graph);
}

#[test]
fn a_board_edit_targets_the_focused_node_or_wire() {
    let mut rt = driver(empty, 1280., 800.);
    let a = rt.state.editor.graph.nodes[0].id.clone();
    let b = rt.state.editor.graph.nodes[1].id.clone();
    press(&mut rt, &format!("node-{a}"));
    // The inspector now covers the second card. What stands for that brings it in.
    rt.update(|s, tx| s.steady.tab_to(tx, format!("away-{b}"), true));
    rt.frame(0.016);
    rt.frame(0.016);
    assert_eq!(focused(&rt), Some(format!("node-{b}")));
    assert_eq!(rt.state.editor.current().unwrap().id, a);
    let (left, right) = (
        rt.state.editor.graph.nodes[0].x,
        rt.state.editor.graph.nodes[1].x,
    );
    stroke(&mut rt, Key::Left, false);
    assert_eq!(rt.state.editor.graph.node(&a).unwrap().x, left);
    assert_eq!(rt.state.editor.graph.node(&b).unwrap().x, right - 12.);
    let wire = first_wire(&rt);
    focus(&mut rt, &wire);
    stroke(&mut rt, Key::Delete, false);
    assert_eq!(rt.state.editor.graph.nodes.len(), 2);
    assert!(rt.state.editor.graph.connections.is_empty());
    press(&mut rt, &format!("node-{a}"));
    focus(&mut rt, &format!("node-{b}"));
    stroke(&mut rt, Key::Delete, false);
    assert!(rt.state.editor.graph.node(&a).is_some());
    assert!(rt.state.message.contains("Keep one input and one output"));
    assert_eq!(rt.state.editor.current().unwrap().id, b);

    let mut rt = driver(editor, 1280., 800.);
    let input = rt.state.editor.graph.nodes[0].id.clone();
    let plugin = effect_id(&rt);
    press(&mut rt, &format!("node-{input}"));
    focus(&mut rt, &format!("node-{plugin}"));
    stroke(&mut rt, Key::Delete, false);
    assert!(rt.state.editor.graph.node(&input).is_some());
    assert!(rt.state.editor.graph.node(&plugin).is_none());
    assert!(rt.state.editor.has_path());
}

#[test]
fn connect_shows_and_focuses_a_destination_at_narrow_widths() {
    for (w, h, shortcut) in [(1280., 800., false), (860., 560., true)] {
        let mut rt = driver(empty, w, h);
        let wire = first_wire(&rt);
        press(&mut rt, &wire);
        press(&mut rt, "disconnect");
        let id = rt.state.editor.graph.nodes[0].id.clone();
        press(&mut rt, &format!("node-{id}"));
        if shortcut {
            stroke(&mut rt, Key::Command('l'), true);
        } else {
            press(&mut rt, "connect");
        }
        assert!(rt.state.editor.patching.is_some());
        assert!(rt.find("route-1").is_some());
        assert_eq!(focused(&rt).as_deref(), Some("route-1"));
        stroke(&mut rt, Key::Enter, false);
        assert!(rt.state.editor.has_path());
        assert!(rt.state.editor.patching.is_none());
    }
}

#[test]
fn rescan_retains_focus_and_arrow_navigation_does_not_choose_a_driver() {
    let mut rt = driver(setup, 1120., 720.);
    focus(&mut rt, "rescan");
    rt.update(|s, _| s.picker.scanning = true);
    rt.frame(0.016);
    assert_eq!(focused(&rt).as_deref(), Some("rescan"));
    stroke(&mut rt, Key::Enter, false);
    assert_eq!(rt.state.dialog, Dialog::Devices);
    rt.update(|s, _| s.picker.scanning = false);
    rt.frame(0.016);
    assert_eq!(focused(&rt).as_deref(), Some("rescan"));
    let backend = rt.state.picker.backend;
    press(&mut rt, "setup-details");
    focus(&mut rt, "mode-0");
    stroke(&mut rt, Key::Right, false);
    assert_eq!(focused(&rt).as_deref(), Some("mode-1"));
    assert_eq!(rt.state.picker.backend, backend);
    stroke(&mut rt, Key::Enter, false);
    assert_ne!(rt.state.picker.backend, backend);
}

#[test]
fn f6_can_reach_the_patch_without_tabbing_through_the_library() {
    let mut rt = driver(editor, 1280., 800.);
    focus(&mut rt, "field-plugins");
    stroke(&mut rt, Key::Function(6), false);
    assert!(focused(&rt).is_some_and(|k| k.starts_with("node-")));
}

#[test]
fn f6_reaches_recovery_and_a_focused_notice_does_not_vanish() {
    let mut rt = driver(editor, 1280., 800.);
    rt.update(|s, _| s.fail("Audio device missing."));
    rt.frame(0.016);
    focus(&mut rt, "field-plugins");
    for _ in 0..10 {
        stroke(&mut rt, Key::Function(6), false);
        if focused(&rt).as_deref() == Some("review-devices") {
            break;
        }
    }
    assert_eq!(focused(&rt).as_deref(), Some("review-devices"));
    rt.update(|s, _| s.notice("Checked devices."));
    rt.frame(0.016);
    focus(&mut rt, "dismiss-notice");
    rt.update(|s, _| s.notice_expiry = Some(std::time::Instant::now()));
    rt.frame(0.016);
    assert!(!rt.state.message.is_empty());
    focus(&mut rt, "field-plugins");
    rt.update(|s, _| s.notice_expiry = Some(std::time::Instant::now()));
    rt.frame(0.016);
    assert!(rt.state.message.is_empty());
}

#[test]
fn level_updates_never_rename_the_active_audio_node() {
    let mut rt = driver(editor, 1280., 800.);
    let key = format!("node-{}", rt.state.editor.graph.nodes[0].id);
    let name = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_ref() == Some(&key))
            .unwrap()
            .label
            .unwrap()
    };
    let old = name(&rt);
    assert!(!old.contains(" dB"));
    rt.update(|s, _| {
        s.levels.ingest(18, r#"{"generation":1,"inputs":[{"channel":0,"peak":0.9,"rms":0.7,"clipped":false}],"outputs":[]}"#);
    });
    rt.frame(0.016);
    assert_eq!(name(&rt), old);
}

#[test]
fn routing_list_can_recover_a_node_outside_the_camera() {
    let mut rt = driver(routing, 1280., 800.);
    let id = rt.state.editor.graph.nodes[0].id.clone();
    let key = format!("node-{id}");
    rt.update(|s, _| {
        let mut c = s.editor.resolved();
        c.x += 7500.;
        s.editor.camera = c;
    });
    rt.frame(0.016);
    assert!(rt.find(&key).is_none());
    let zoom = rt.state.editor.resolved().zoom;
    press(&mut rt, "route-0");
    assert_eq!(rt.state.editor.resolved().zoom, zoom);
    assert!(rt.find(&key).is_some());
}

#[test]
fn matching_devices_is_a_single_undoable_change_and_cancel_preserves_the_patch() {
    let mut rt = driver(channels, 1080., 720.);
    assert_eq!(rt.state.dialog, Dialog::MatchChannels);
    let original = rt.state.editor.graph.clone();
    assert!(rt.state.settings.audio_device.is_none());
    // A question takes no click before it can have been read.
    rt.frame(0.6);
    press(&mut rt, "channels-cancel");
    assert_eq!(rt.state.dialog, Dialog::Devices);
    assert!(rt.state.settings.audio_device.is_none());
    assert_eq!(rt.state.editor.graph, original);
    assert!(!rt.state.editor.dirty);
    press(&mut rt, "choose");
    assert_eq!(rt.state.dialog, Dialog::MatchChannels);
    rt.frame(0.6);
    press(&mut rt, "channels-apply");
    assert_eq!(rt.state.dialog, Dialog::None);
    assert!(!rt.state.running());
    assert_eq!(rt.state.files.current.as_deref(), Some("Broadcast"));
    assert!(rt.state.editor.dirty);
    let mapped = rt.state.editor.graph.clone();
    assert_eq!(mapped.nodes[0].binding.as_ref().unwrap().channels, [0]);
    assert_eq!(mapped.nodes[1].binding.as_ref().unwrap().channels, [0, 1]);
    assert_eq!(
        mapped.channel_pairs(&mapped.connections[0]),
        [(0, 0), (0, 1)]
    );
    stroke(&mut rt, Key::Command('z'), true);
    assert_eq!(rt.state.editor.graph, original);
    assert!(!rt.state.editor.can_undo());
}

#[test]
fn backing_out_of_monitoring_never_commits_a_remap() {
    let mut rt = driver(channels, 860., 560.);
    let original = rt.state.editor.graph.clone();
    // A question takes no click before it can have been read.
    rt.frame(0.6);
    press(&mut rt, "channels-cancel");
    press(&mut rt, "choose-start");
    rt.frame(0.6);
    press(&mut rt, "channels-apply");
    assert_eq!(rt.state.dialog, Dialog::Start);
    assert_eq!(rt.state.editor.graph, original);
    stroke(&mut rt, Key::Escape, false);
    assert_eq!(rt.state.dialog, Dialog::MatchChannels);
    stroke(&mut rt, Key::Escape, false);
    assert_eq!(rt.state.dialog, Dialog::Devices);
    assert_eq!(rt.state.editor.graph, original);
    assert!(!rt.state.editor.dirty && !rt.state.running());
    assert!(rt.state.settings.audio_device.is_none());
}

fn drag_item(rt: &mut Runtime<State>, key: &str, to: (f32, f32)) {
    let (x, y) = rt.find(key).unwrap();
    rt.pointer_down(x, y);
    rt.frame(0.016);
    rt.pointer_move(x + 8., y);
    rt.frame(0.016);
    rt.pointer_move(to.0, to.1);
    rt.frame(0.016);
    rt.pointer_up(to.0, to.1);
    rt.frame(0.016);
}

#[test]
fn library_drop_on_an_audio_cable_preserves_the_mono_channel_map() {
    let mut rt = driver(editor, 1280., 800.);
    let before = rt.state.editor.graph.clone();
    let first = &before.connections[0];
    let old = before.channel_pairs(first);
    let target = rt.find(&first_wire(&rt)).unwrap();
    drag_item(&mut rt, "plugin-3", target);
    let g = &rt.state.editor.graph;
    assert_eq!(g.nodes.len(), before.nodes.len() + 1);
    assert_eq!(g.connections.len(), before.connections.len() + 1);
    let id = &g.nodes.iter().find(|n| n.name == "Equalizer").unwrap().id;
    let a = g
        .connections
        .iter()
        .find(|c| c.source == first.source && c.target == *id)
        .unwrap();
    let b = g
        .connections
        .iter()
        .find(|c| c.source == *id && c.target == first.target)
        .unwrap();
    let mut pairs = vec![];
    for (src, via) in g.channel_pairs(a) {
        for (input, dst) in g.channel_pairs(b) {
            if via == input {
                pairs.push((src, dst));
            }
        }
    }
    pairs.sort_unstable();
    assert_eq!(pairs, old);
    assert!(rt.state.editor.has_path());
    assert!(rt.state.editor.can_undo());
    stroke(&mut rt, Key::Command('z'), true);
    assert_eq!(rt.state.editor.graph, before);
}

#[test]
fn library_drag_to_the_canvas_uses_local_coordinates_and_never_rewires_audio() {
    let mut rt = driver(editor, 1460., 1000.);
    let before = rt.state.editor.graph.clone();
    let camera = rt.state.editor.resolved();
    let (mid_x, mid_y) = rt.find("board").unwrap();
    let (width, height) = rt.state.editor.viewport.get();
    // Clear of the other cards, which are as high as this one will be.
    let point = (mid_x - 100., mid_y - 440.);
    drag_item(&mut rt, "plugin-2", point);
    let g = &rt.state.editor.graph;
    assert_eq!(g.connections, before.connections);
    assert_eq!(g.nodes.len(), before.nodes.len() + 1);
    let new = g.nodes.iter().find(|n| n.name == "Echo").unwrap();
    let (x, y) = camera.project(
        new.x + crate::graph::NODE_WIDTH / 2.,
        new.y + crate::graph::NODE_HEIGHT / 2.,
    );
    assert!((x - (width / 2. - 100.)).abs() < 2.0, "x={x}");
    assert!((y - (height / 2. - 440.)).abs() < 2.0, "y={y}");
    assert!(!rt.state.editor.routed(&new.id));
}

#[test]
fn replacing_the_library_and_dialog_survives_resize_and_restore() {
    let mut rt = driver(editor, 1280., 800.);
    for scale in [1., 1.25, 1.5, 2.] {
        for (scene, dims, key) in [
            (devices as fn(&mut State), (860., 560.), "dialog-Devices"),
            (editor, (1280., 800.), "plugin-0"),
        ] {
            rt.update(move |s, _| {
                *s = State::default();
                scene(s);
            });
            rt.frame(0.016);
            rt.set_viewport(dims, scale);
            rt.frame(0.016);
            rt.rest();
            rt.frame(0.016);
            assert!(rt.find(key).is_some(), "missing {key} at {scale}");
        }
    }
}

#[test]
fn a_reader_can_search_page_and_return_to_the_report() {
    let mut rt = driver(notices, 860., 560.);
    press(&mut rt, "credits-next");
    assert!(rt.find("credits-text-1").is_some());
    press(&mut rt, "credits-prev");
    assert!(rt.find("credits-text-0").is_some());
    rt.update(|s, _| {
        let book = s.support.notices.as_mut().unwrap().as_mut().unwrap();
        book.query = rune::TextEdit::new("DOES NOT EXIST");
    });
    rt.frame(0.016);
    assert!(rt.find("credits-text-0").is_none());
    rt.update(|s, _| {
        let book = s.support.notices.as_mut().unwrap().as_mut().unwrap();
        book.query = rune::TextEdit::new("BUNDLED NOTICE");
    });
    rt.frame(0.016);
    assert!(rt.find("credits-text-0").is_some());
    press(&mut rt, "credits-back");
    assert_eq!(rt.state.dialog, Dialog::About);
    assert!(rt.find("copy-diagnostics").is_some());
    assert!(rt.state.support.report.contains("automatic_reconnect"));
}

#[test]
fn new_profiles_can_review_the_default_pair_and_start_without_a_wizard() {
    let mut rt = driver(welcome, 1120., 710.);
    let pair = rt.state.picker.config().unwrap();
    assert_eq!(pair.input_endpoint_id.as_deref(), Some("USB microphone"));
    assert!(!rt.state.running() && rt.state.settings.audio_device.is_none());
    press(&mut rt, "choose-start");
    assert_eq!(rt.state.dialog, Dialog::Start);
    assert!(!rt.state.running() && rt.state.settings.audio_device.is_none());
    stroke(&mut rt, Key::Escape, false);
    assert_eq!(rt.state.dialog, Dialog::Devices);
    assert_eq!(rt.state.picker.config().as_ref(), Some(&pair));
    press(&mut rt, "offline");
    assert!(rt.state.settings.audio_device.is_none());
    assert!(!rt.state.running());
}
#[test]
fn defaults_never_replace_a_draft_saved_route_or_search() {
    let mut s = State::default();
    setup(&mut s);
    s.input_search = rune::TextEdit::new("line");
    s.prefill_setup();
    assert!(s.picker.input.is_none());
    s.clear_device_filters();
    s.picker.select_input("Line in (USB Audio)".into());
    s.prefill_setup();
    assert_eq!(s.picker.input.as_deref(), Some("Line in (USB Audio)"));
    s.picker
        .set_mode(crate::audio_config::DeviceBackend::WasapiShared);
    s.settings.setup.completed = true;
    s.prefill_setup();
    assert!(s.picker.input.is_none());
    s.settings.setup.completed = false;
    s.use_windows_devices();
    s.settings.audio_device = s.picker.config();
    s.picker
        .set_mode(crate::audio_config::DeviceBackend::WasapiShared);
    s.prefill_setup();
    assert!(s.picker.selected.is_none());
}
