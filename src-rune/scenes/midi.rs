//! MIDI controls: the list in the sidebar, every step of the dialog, and the bar
//! that has the place of the dialog while a control is learned.
use super::*;
use crate::{graph::Graph, mapping, state::MidiInputDescriptor};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

pub(super) const HERE: [&str; 2] = ["a", "Launch Control XL"];

pub(super) fn input(identifier: &str, name: &str) -> MidiInputDescriptor {
    MidiInputDescriptor {
        identifier: identifier.into(),
        name: name.into(),
        protocol: "midi1".into(),
        available: true,
    }
}
/// A mapping as a preset has it.
pub(super) fn record(
    id: &str,
    [identifier, name]: [&str; 2],
    message: Value,
    target: Value,
) -> Value {
    let transform = if target["type"] == "node_param" {
        json!({ "mode": "absolute", "pickup": true, "invert": false, "min": 0.0, "max": 1.0,
            "sensitivity": 1.0 })
    } else {
        json!({ "behavior": "toggle" })
    };
    json!({ "id": id, "enabled": true,
        "source": { "device_identifier": identifier, "protocol": "midi1", "device_name": name },
        "match": { "channel": 1, "message": message },
        "transform": transform, "target": target })
}
/// The live patch with two controllers and three mappings: one that works, one
/// whose controller is not connected and one that is switched off.
fn mapped(s: &mut State) {
    editor(s);
    s.midi.inputs = vec![input("a", "Launch Control XL"), input("b", "Keystep 37")];
    let node = plugin(s);
    let param = |id: u32| json!({ "type": "node_param", "node_id": node, "param_id": id });
    let bypass = json!({ "type": "node_action", "node_id": node, "action": "bypass" });
    let gone = ["z", "NanoKONTROL2 Studio"];
    let mut off = record("3", HERE, json!({ "kind": "note", "number": 60 }), bypass);
    off["enabled"] = json!(false);
    let mut document = s.editor.graph.to_json();
    document["midi_control_bindings"] = json!([
        record("1", HERE, json!({ "kind": "cc", "number": 21 }), param(0)),
        record("2", gone, json!({ "kind": "pitch_bend" }), param(3)),
        off,
    ]);
    s.editor.load(Graph::from_json(&document).unwrap());
    s.session.committed = Some(s.editor.graph.clone());
    s.mapping_panel();
}
/// The first controller is ahead of its control, and has to come back to it.
pub(super) fn mappings(s: &mut State) {
    mapped(s);
    let states = json!({ "sources": [
        { "identifier": "a", "state": "connected", "reference_reasons": ["enabled_binding"] }] });
    let monitor = &mut s.midi.monitor;
    monitor.event(20, &states.to_string(), Instant::now());
    let waits = json!({ "binding_id": "1", "pickup_wait_count": 2,
        "controller_norm": 0.2, "target_norm": 0.5 });
    // The hint goes after two seconds. This one stays for the picture.
    let later = Instant::now() + Duration::from_secs(3600);
    monitor.event(29, &waits.to_string(), later);
}

/// The MIDI tab of the settings, with nothing going on.
pub(super) fn idle(s: &mut State) {
    editor(s);
    s.open(Dialog::Learn);
}
/// The same tab in a patch that has mappings.
pub(super) fn page(s: &mut State) {
    mapped(s);
    s.open(Dialog::Learn);
}
/// Choosing what a controller is for.
pub(super) fn picker(s: &mut State) {
    mapped(s);
    let id = plugin(s);
    s.editor.select(&id, false);
    s.learn_control();
}
/// An answer of the engine to the dialog, which must have an effect.
fn hear(s: &mut State, kind: u32, message: Value) {
    let reaction = s.midi.learn.event(kind, &message.to_string());
    assert!(!matches!(reaction, mapping::Reaction::Ignored));
}
pub(super) fn listening(s: &mut State) {
    mapped(s);
    s.midi.learn = Default::default();
    let target = mapping::Target::param(plugin(s), 4);
    let midi = &mut s.midi;
    let start = midi.learn.start(target, &s.editor.graph, &midi.params);
    // There is no engine here that would take it.
    assert!(matches!(start, Ok(mapping::Command::Start { .. })));
    hear(s, 26, json!({ "token": 1, "state": "capturing_source" }));
    s.open(Dialog::Learn);
}
/// Nobody moved a control in time.
pub(super) fn ended(s: &mut State) {
    listening(s);
    assert!(s.on_midi(26, &json!({ "token": 1, "state": "expired" }).to_string()));
}
fn turn(s: &mut State, number: u32) {
    let heard = json!({ "token": 1, "device_identifier": HERE[0], "device_name": HERE[1],
        "protocol": "midi1", "channel": 1, "message": { "kind": "cc", "number": number },
        "settled": true });
    hear(s, 27, heard);
}
pub(super) fn found(s: &mut State) {
    listening(s);
    turn(s, 33);
}
/// The plug-in was reloaded meanwhile, and its controls are not known yet.
pub(super) fn refused(s: &mut State) {
    found(s);
    s.midi.params.clear();
    s.accept_learned();
    assert!(s.midi.learn.error().is_some());
}
/// More controllers than PatchTray can listen to at once.
pub(super) fn sources(s: &mut State) {
    listening(s);
    s.midi.inputs = (1..=40)
        .map(|i| input(&format!("d{i}"), &format!("Controller {i}")))
        .collect();
    let full = json!({ "token": 1, "state": "error", "error_code": "capacity" });
    hear(s, 26, full);
}
/// The controller already has a mapping.
pub(super) fn taken(s: &mut State) {
    listening(s);
    turn(s, 21);
    s.accept_learned();
    assert!(s.midi.confirm.is_some());
}

fn key(s: &State, index: usize) -> mapping::Key {
    s.mapping_rows()[index].key.clone()
}
pub(super) fn mapping(s: &mut State) {
    mapped(s);
    s.edit_mapping(key(s, 0));
}
/// The settings of a mapping, while another target is chosen for it.
pub(super) fn retarget(s: &mut State) {
    mapping(s);
    s.midi.learn.view.retargeting = true;
}
pub(super) fn remove(s: &mut State) {
    mapped(s);
    let key = key(s, 0);
    s.remove_mapping(&key);
    assert!(s.midi.confirm.is_some());
}
