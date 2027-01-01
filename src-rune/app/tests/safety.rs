//! Tests of the independent review `beh8`: saved work, levels across a switch of
//! the route, and a plug-in that is blocked while it carries the sound.
use super::*;
use crate::{app::files::read_patch, graph::Graph, storage};
use serde_json::Value;

/// A patch as the application before this one saved it: narrow cards close
/// together, two effects with everything that they keep, mono into stereo.
fn old_file() -> Value {
    json!({
        "nodes": [
            { "id": "in", "type": "input", "portType": "mono", "x": 80.0, "y": 180.0, "name": "Mic",
              "device_channels": [1] },
            { "id": "eq", "type": "plugin", "path": "C:/Fx/EQ.vst3", "name": "EQ", "x": 300.0, "y": 180.0,
              "state": "QUJD", "bypassed": true, "is_bypassed": true,
              "exposed_params": [3, 1, 2], "param_pages": [[3, 1, null, 2, null, null]] },
            { "id": "comp", "type": "plugin", "path": "C:/Fx/Comp.vst3", "name": "Comp", "x": 520.0, "y": 180.0,
              "state": "REVG", "muted": true, "is_muted": true, "somebody_elses": { "kept": [1, 2.5, "three"] } },
            { "id": "verb", "type": "plugin", "path": "C:/Fx/Verb.vst3", "name": "Verb", "x": 520.0, "y": 300.0 },
            { "id": "out", "type": "output", "x": 740.0, "y": 180.0, "name": "Main" },
        ],
        "connections": [
            { "source": "in", "source_channel": 0, "target": "eq", "target_channel": 0 },
            { "source": "eq", "source_channel": 0, "target": "comp", "target_channel": 0 },
            { "source": "eq", "source_channel": 1, "target": "comp", "target_channel": 1 },
            { "source": "eq", "source_channel": 0, "target": "verb", "target_channel": 1 },
            { "source": "comp", "source_channel": 0, "target": "out", "target_channel": 0 },
            { "source": "verb", "source_channel": 1, "target": "out", "target_channel": 1 },
        ],
        "midi_control_bindings": [
            { "id": "m1", "enabled": true, "source": { "kind": "cc", "channel": 1, "number": 7 },
              "target": { "type": "node_param", "node_id": "comp", "param_id": 1 } },
        ],
        "somebody_elses_too": { "x": 1 },
    })
}
fn places(graph: &Graph) -> Vec<(f32, f32)> {
    graph.nodes.iter().map(|n| (n.x, n.y)).collect()
}
/// The document without where its cards are.
fn placeless(graph: &Graph) -> Value {
    let mut graph = graph.clone();
    for node in &mut graph.nodes {
        (node.x, node.y) = (0., 0.);
    }
    graph.to_json()
}
fn lie(graph: &Graph) -> bool {
    lie_at(graph, 1.)
}
/// Whether any cards lie on each other as they are drawn at this zoom.
fn lie_at(graph: &Graph, zoom: f32) -> bool {
    let boxes: Vec<_> = graph.nodes.iter().map(|n| n.rect(zoom)).collect();
    (0..boxes.len()).any(|a| {
        (0..a).any(|b| {
            let (a, b) = (boxes[a], boxes[b]);
            a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
        })
    })
}

#[test]
fn a_preset_of_the_old_application_keeps_everything_but_its_places() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let text = serde_json::to_string_pretty(&old_file()).unwrap();
    std::fs::write(dir.join("Show.json"), &text).unwrap();
    let file = || std::fs::read_to_string(dir.join("Show.json")).unwrap();
    let written = Graph::from_json(&old_file()).unwrap();
    let opened = read_patch(dir, "Show", true).unwrap();
    assert_eq!(placeless(&opened), placeless(&written));
    assert_eq!(opened.nodes.len(), 5);
    assert_eq!(opened.connections.len(), written.connections.len());
    assert!(lie(&written) && !lie(&opened));
    assert_eq!(file(), text, "opening wrote the file");

    let mut s = State::default();
    s.replace_with(
        opened.clone(),
        Some("Show".into()),
        super::super::unsaved::Edits::Discard,
    );
    assert!(!s.editor.dirty && !s.editor.can_undo() && !s.editor.can_redo());
    assert!(s.editor.graph.same_document(&opened));
    // Another document may take its place without a question.
    s.request_document(None);
    assert_eq!(s.dialog, Dialog::None);
    assert_eq!(file(), text);
}

/// Numbers that are the same each time.
fn random(seed: &mut u64) -> f32 {
    *seed = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    ((*seed >> 40) as f32) / (1u64 << 24) as f32
}
#[test]
fn spreading_moves_nothing_that_is_clear_and_leaves_nothing_piled() {
    let mut seed = 7;
    let (mut clear, mut piled) = (0, 0);
    for round in 0..4000 {
        let mut graph = Graph::from_json(&old_file()).unwrap();
        let reach = [600., 1500., 4000.][round % 3];
        for i in 0..round % 5 {
            graph
                .add_plugin(&format!("C:/Fx/{i}.vst3"), &format!("Fx {i}"))
                .unwrap();
        }
        for node in &mut graph.nodes {
            (node.x, node.y) = (
                random(&mut seed) * reach - 300.,
                random(&mut seed) * reach - 300.,
            );
        }
        let mut after = graph.clone();
        after.spread();
        assert_eq!(placeless(&after), placeless(&graph));
        if lie(&graph) {
            piled += 1;
            assert!(
                !lie(&after),
                "round {round}: {:?} to {:?}",
                places(&graph),
                places(&after)
            );
        } else {
            clear += 1;
            assert_eq!(places(&after), places(&graph), "round {round}");
        }
        let mut twice = after.clone();
        twice.spread();
        assert_eq!(
            places(&twice),
            places(&after),
            "round {round}: not the same twice"
        );
        // No card passes another.
        for a in 0..graph.nodes.len() {
            for b in 0..graph.nodes.len() {
                let (one, two) = (places(&graph), places(&after));
                if one[a].0 < one[b].0 {
                    assert!(two[a].0 <= two[b].0 + 0.01, "round {round}");
                }
                if one[a].1 < one[b].1 {
                    assert!(two[a].1 <= two[b].1 + 0.01, "round {round}");
                }
            }
        }
    }
    println!("{clear} clear, {piled} piled");
    assert!(clear > 200 && piled > 200);
}
/// What a pile that was made on purpose turns into, at each opening.
#[test]
fn a_pile_that_was_saved_on_purpose_does_not_stay() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut graph = Graph::from_json(&old_file()).unwrap();
    graph.spread();
    let tidy = places(&graph);
    // The two effects of the last column on each other, by half a card.
    graph.node_mut("verb").unwrap().y = graph.node("comp").unwrap().y + 60.;
    let mine = places(&graph);
    storage::save(dir, "Pile", &graph.to_json(), false).unwrap();
    let opened = read_patch(dir, "Pile", true).unwrap();
    println!(
        "tidy   {tidy:?}\nsaved  {mine:?}\nopened {:?}",
        places(&opened)
    );
    storage::save(dir, "Pile", &opened.to_json(), true).unwrap();
    let again = Graph::from_json(&storage::load(dir, "Pile").unwrap()).unwrap();
    println!("after the next save the file has {:?}", places(&again));
    assert_eq!(places(&opened), mine, "the places that were saved are lost");
}

/// Below 75 % the card of an effect is 184 points high, not 384. Rows that a person
/// made there, with room between them, are a pile to `spread`.
#[test]
fn rows_that_were_clear_when_they_were_made_open_as_they_were_saved() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut graph = Graph::from_json(&old_file()).unwrap();
    for (id, x, y) in [
        ("in", 80., 180.),
        ("eq", 420., 180.),
        ("comp", 830., 60.),
        ("verb", 830., 300.),
        ("out", 1200., 180.),
    ] {
        let node = graph.node_mut(id).unwrap();
        (node.x, node.y) = (x, y);
    }
    assert!(!lie_at(&graph, 0.7), "as the person saw it");
    storage::save(dir, "Rows", &graph.to_json(), false).unwrap();
    let opened = read_patch(dir, "Rows", true).unwrap();
    assert_eq!(places(&opened), places(&graph));
}

/// The rule: at most 3 dB in any 100 ms, from every path.
fn jump(from: (f64, f64), to: (f64, f64)) -> f64 {
    (to.0 - from.0).max(to.1 - from.1)
}
/// A route whose levels are kept, and another one, softer, to switch to.
fn two_routes(
    now: (f64, f64),
    other: (f64, f64),
) -> (State, crate::audio_config::AudioDeviceConfig) {
    let (mut s, _) = live();
    let here = s.settings.audio_device.clone().unwrap();
    let mut there = here.clone();
    there.output_endpoint_id = Some("second".into());
    (s.session.input_gain, s.session.output_gain) = other;
    s.remember_route(&there);
    (s.session.input_gain, s.session.output_gain) = now;
    s.remember_route(&here);
    s.settings.audio_device = Some(here);
    (s, there)
}
#[test]
fn a_switch_that_fails_while_the_old_route_plays_does_not_jump_up() {
    let (mut s, there) = two_routes((0., -3.), (0., -42.));
    assert!(s.running());
    s.prepare_switch(&there).unwrap();
    let staged = (s.session.input_gain, s.session.output_gain);
    assert_eq!(staged, (0., -42.));
    // `apply` failed, and the previous route is still live.
    s.undo_start_gain();
    let back = (s.session.input_gain, s.session.output_gain);
    assert!(s.running());
    assert!(
        jump(staged, back) <= 3.,
        "up {:.0} dB in one step while the sound goes on",
        jump(staged, back)
    );
}
#[test]
fn a_switch_to_a_louder_route_does_not_jump_up_once_it_plays() {
    let (mut s, there) = two_routes((0., -42.), (0., -3.));
    let after = s
        .prepare_switch(&there)
        .unwrap()
        .expect("the level of the other route");
    let staged = (s.session.input_gain, s.session.output_gain);
    // What `apply` does with it once the new route is live.
    assert!(s.apply_levels(after));
    let now = (s.session.input_gain, s.session.output_gain);
    assert!(
        jump(staged, now) <= 3.,
        "up {:.0} dB in one step on the new route",
        jump(staged, now)
    );
}
/// Between those two, the levels do not move at all, not even down.
#[test]
fn a_level_goes_down_while_a_switch_is_on_its_way() {
    let (mut s, there) = two_routes((0., -3.), (0., -42.));
    s.prepare_switch(&there).unwrap();
    s.session.pending = true;
    s.session.status = Status::Applying;
    let before = (s.session.input_gain, s.session.output_gain);
    s.gain(false, -10.);
    s.gain(true, -10.);
    let after = (s.session.input_gain, s.session.output_gain);
    assert_eq!(
        after,
        (before.0 - 10., before.1 - 10.),
        "message {:?}",
        s.message
    );
}
