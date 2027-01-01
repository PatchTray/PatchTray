//! An effect that failed while audio was running.
use super::*;

fn stopped(s: &mut State) {
    editor(s);
    s.clear_notice();
    let nodes = &s.editor.graph.nodes;
    let id = &nodes
        .iter()
        .find(|n| n.kind == crate::graph::Kind::Plugin)
        .unwrap()
        .id;
    let report = format!(r#"{{"nodes":[{{"node_id":"{id}","fault":1}}]}}"#);
    s.plugin_faults(&report);
}
fn label(rt: &Runtime<State>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .and_then(|e| e.label)
}

#[test]
fn the_message_offers_to_reload_the_stopped_effect_at_both_window_sizes() {
    for (w, h) in [(1280., 800.), (860., 560.)] {
        let rt = driver(stopped, w, h);
        assert_eq!(
            label(&rt, "reload-stopped").as_deref(),
            Some("Reload Compressor")
        );
        let issues = rt.a11y_audit();
        assert!(issues.is_empty(), "{w} {:?}", issues.first());
    }
}

#[test]
fn a_card_says_stopped_until_the_effect_is_back() {
    let mut rt = driver(stopped, 1280., 800.);
    let card = format!("node-{}", effect_id(&rt));
    assert!(label(&rt, &card).unwrap().ends_with(", stopped"));
    press(&mut rt, "dismiss-notice");
    assert!(rt.find("reload-stopped").is_none());
    assert!(label(&rt, &card).unwrap().ends_with(", stopped"));

    rt.update(|s, _| {
        s.plugin_faults(r#"{"nodes":[]}"#);
    });
    rt.frame(0.016);
    assert!(label(&rt, &card).unwrap().ends_with(", active"));
}

#[test]
fn the_inspector_explains_a_stopped_effect_next_to_its_reload() {
    let mut rt = driver(stopped, 1280., 800.);
    let id = effect_id(&rt);
    rt.update(|s, _| s.select(&id, false));
    rt.frame(0.016);
    assert!(rt.find("effect-stopped").is_some());
    assert!(rt.find("reload-plugin").is_some());
    assert!(rt.a11y_audit().is_empty());
}
