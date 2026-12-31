//! Edits and mappings that meet a reconnect, a Stop or another apply. There
//! is no engine here, so an edit that gets through fails for that reason.
use super::*;
use crate::{
    audio_config::DeviceBinding,
    devices::fixture::{caps, pair},
    engine::Event,
    state::DeviceCatalogCache,
};
use rune::{App, AppSpec, Env, Runtime};
use serde_json::json;

const LAYOUT: &str = "test-layout";
const MAPPINGS: &str = "midi_control_bindings";

/// A live route with one plug-in. Its driver only answers through `answer`.
pub(in crate::app) fn live() -> (State, String) {
    let mut s = State {
        first_catalog: false,
        ..State::default()
    };
    let row = pair("USB", "Cable");
    s.picker.set_catalog(
        DeviceCatalogCache {
            revision: 1,
            descriptors: vec![row.clone()],
        },
        None,
    );
    s.picker.choose(&row.catalog_id);
    assert!(s.picker.accept(caps(&row)));
    s.set_device(false);
    let mut graph = s.editor.graph.clone();
    let id = graph.insert_plugin("D:/fx.vst3", "Gain", None).unwrap();
    s.editor.load(graph.clone());
    s.sync_graph();
    s.session.device = s.settings.audio_device.clone();
    assert!(s.session.device.is_some() && s.session.caps.is_some());
    s.session.committed = Some(graph);
    s.session.hosted = true;
    s.session.running = true;
    s.session.status = Status::Live;
    s.clear_notice();
    (s, id)
}
fn report(s: &mut State, status: &str) {
    s.device_state(&json!({"status": status, "sample_rate": 48000, "buffer_size": 256}));
}
fn reconnect(s: &mut State) {
    report(s, "Disconnected");
    assert_eq!(s.session.status, Status::Lost);
    report(s, "Running");
    assert!(s.running() && s.session.status == Status::Live);
    s.clear_notice();
}
pub(in crate::app) fn edit(s: &mut State, id: &str) {
    let mut graph = s.editor.graph.clone();
    graph.node_mut(id).unwrap().name.push('+');
    s.editor.commit(graph, true);
    s.update_live();
}
fn answer(s: &mut State, change: impl FnOnce(&mut DeviceCapabilities)) {
    let row = s.picker.device().expect("a selected device").clone();
    let mut probe = caps(&row);
    probe.capability_revision = s.picker.catalog.revision;
    change(&mut probe);
    assert!(s.ingest(Event {
        channel: "audio-device-capabilities",
        data: serde_json::to_value(probe).unwrap(),
    }));
}
fn moved(caps: &mut DeviceCapabilities) {
    caps.layout_fingerprint = "moved".into();
}
pub(in crate::app) fn reached_the_engine(s: &State) -> bool {
    s.dialog == Dialog::None && s.message.contains("unavailable in this view")
}
fn waits(s: &State) -> bool {
    s.session.changed && s.session.deferred_edit && !reached_the_engine(s)
}
/// An edit that the driver has been asked about.
fn checking() -> (State, String) {
    let (mut s, id) = live();
    reconnect(&mut s);
    edit(&mut s, &id);
    s.picker.probing = true;
    s.probe_deadline = Some(Instant::now() + Duration::from_secs(15));
    assert!(waits(&s));
    (s, id)
}
fn refuse(s: &mut State) -> bool {
    let data = json!({
        "catalog_id": s.picker.selected,
        "capability_revision": s.picker.catalog.revision,
        "error": "device_busy",
    });
    s.ingest(Event {
        channel: "audio-device-probe-error",
        data,
    })
}
fn expire(s: &mut State) {
    let now = Instant::now();
    s.picker.probing = true;
    s.probe_deadline = Some(now + Duration::from_secs(1));
    assert!(!s.expire_probe(now) && s.picker.probing);
    assert!(s.expire_probe(now + Duration::from_secs(1)));
    assert!(!s.picker.probing && s.picker.error.is_some());
    assert!(!s.expire_probe(now + Duration::from_secs(9)));
}
/// The app with a live route, for what only happens in its window.
fn window(scene: impl Fn(&mut State, &str) + 'static) -> Runtime<State> {
    let size = (1280., 800.);
    let app = App::new(AppSpec {
        poll: Some(State::poll),
        ..AppSpec::new(
            "PatchTray live apply tests",
            size,
            State::default,
            crate::ui::view,
        )
    })
    .init(move || {
        let (mut s, id) = live();
        scene(&mut s, &id);
        s
    });
    let mut rt = app
        .on_key_capture(State::key_first)
        .headless_runtime(size, Env::new(true, 1.));
    rt.frame(0.);
    rt
}

#[test]
fn an_edit_after_a_reconnect_waits_for_the_channels_and_then_applies() {
    let (mut s, id) = live();
    edit(&mut s, &id);
    assert!(reached_the_engine(&s), "nothing to check: {}", s.message);

    reconnect(&mut s);
    assert!(s.layout_unchecked());
    assert!(s.picker.caps.is_none(), "read before the reconnect");
    edit(&mut s, &id);
    assert!(waits(&s) && !s.message.is_empty());
    s.picker.probing = true;
    edit(&mut s, &id);
    assert!(waits(&s) && s.message.contains("Checking"));

    answer(&mut s, |caps| assert_eq!(caps.layout_fingerprint, LAYOUT));
    assert!(reached_the_engine(&s), "{:?}: {}", s.dialog, s.message);
    assert!(!s.session.deferred_edit && !s.layout_unchecked());
}

#[test]
fn an_edit_without_any_known_channels_is_never_dropped() {
    let (mut s, id) = live();
    s.session.caps = None;
    s.picker.caps = None;
    edit(&mut s, &id);
    assert!(waits(&s));
    answer(&mut s, |_| {});
    assert!(reached_the_engine(&s));

    // A driver can also answer, or fail, before `probe` returns.
    let (mut s, id) = live();
    s.ready = true;
    reconnect(&mut s);
    edit(&mut s, &id);
    assert!(reached_the_engine(&s));
}

#[test]
fn changed_channels_are_reviewed_once_and_never_applied_silently() {
    let (mut s, id) = live();
    reconnect(&mut s);
    edit(&mut s, &id);
    answer(&mut s, moved);
    assert_eq!(s.dialog, Dialog::Devices);
    assert!(s.picker.error.as_ref().unwrap().contains("channels"));
    assert!(s.session.changed && !s.session.deferred_edit);

    // Closing the review checks the device again, but does not reopen it.
    s.cancel_dialog();
    answer(&mut s, moved);
    assert_eq!(s.dialog, Dialog::None);
    assert!(s.session.changed && !s.session.pending);

    s.update_live(); // retry route
    assert_eq!(s.dialog, Dialog::Devices);
    s.set_device(true);
    assert!(
        matches!(s.dialog, Dialog::MatchChannels | Dialog::Start),
        "{:?}",
        s.picker.error
    );
    let request = s.session.start.as_ref().unwrap();
    assert_eq!(request.caps.layout_fingerprint, "moved");
}

#[test]
fn a_layout_that_changes_without_a_reconnect_also_stops_edits() {
    for format_gone in [false, true] {
        let (mut s, id) = live();
        s.picker.rate = Some(48000);
        answer(&mut s, |caps| {
            moved(caps);
            if format_gone {
                caps.sample_rates_hz = vec![96000];
            }
        });
        assert!(s.layout_unchecked() && s.session.caps.is_some());
        assert_eq!(s.dialog, Dialog::None, "no edit to review yet");
        edit(&mut s, &id);
        assert_eq!(s.dialog, Dialog::Devices);
        assert!(s.session.changed);
    }
}

#[test]
fn another_format_with_the_same_channels_does_not_hold_edits() {
    let (mut s, id) = live();
    s.session.device.as_mut().unwrap().sample_rate_hz = Some(48000);
    s.settings.audio_device = s.session.device.clone();
    reconnect(&mut s);
    edit(&mut s, &id);
    answer(&mut s, |caps| caps.sample_rates_hz = vec![96000]);
    assert!(reached_the_engine(&s), "{:?}: {}", s.dialog, s.message);
}

#[test]
fn a_device_without_channels_opens_the_review_instead_of_asking_forever() {
    let (mut s, id) = live();
    reconnect(&mut s);
    edit(&mut s, &id);
    answer(&mut s, |caps| caps.output_channel_names.clear());
    assert_eq!(s.dialog, Dialog::Devices);
    assert!(s.picker.caps.is_none() && !s.picker.probing);
    assert!(s.session.changed && !s.session.deferred_edit);
}

#[test]
fn a_restored_live_patch_leaves_nothing_pending() {
    let (mut s, id) = live();
    reconnect(&mut s);
    edit(&mut s, &id);
    assert!(waits(&s));
    let committed = s.session.committed.clone().unwrap();
    s.editor.commit(committed, true);
    s.session.changed = false;
    let rows = s.picker.catalog.descriptors.clone();
    assert!(s.ingest(Event {
        channel: "audio-device-catalog",
        data: json!({"revision": 2, "descriptors": rows}),
    }));
    assert!(!s.session.changed && !s.session.deferred_edit);
    answer(&mut s, moved);
    assert_eq!(s.dialog, Dialog::None);
}

#[test]
fn an_edit_during_a_capture_or_an_apply_stays_pending() {
    for capturing in [true, false] {
        let (mut s, id) = live();
        s.session.capturing = capturing;
        s.session.pending = !capturing;
        edit(&mut s, &id);
        assert!(s.session.changed && !reached_the_engine(&s));
        assert_eq!(s.session.deferred_edit, capturing);
    }
    // With audio stopped there is nothing to apply it to later, and a pending
    // edit would keep the patch from being saved.
    let (mut s, id) = live();
    report(&mut s, "Stopped");
    s.session.capturing = true;
    edit(&mut s, &id);
    assert!(!s.session.changed && !s.session.deferred_edit);
}

#[test]
fn a_failed_check_keeps_the_edit_and_leaves_the_next_try_to_the_user() {
    for same in [true, false] {
        let (mut s, _) = checking();
        assert!(refuse(&mut s));
        assert!(waits(&s) && s.error, "{}", s.message);
        assert!(s.message.contains("could not check this device."));
        assert!(s.message.contains("“retry route”"), "{}", s.message);
        // Nothing asks again or applies the edit by itself.
        assert!(!refuse(&mut s) && !s.continue_held_edit());
        assert!(waits(&s) && !s.picker.probing);

        s.update_live(); // retry route
        assert!(waits(&s) && !s.error, "{}", s.message);
        if same {
            answer(&mut s, |_| {});
            assert!(reached_the_engine(&s), "{:?}: {}", s.dialog, s.message);
        } else {
            answer(&mut s, moved);
            assert_eq!(s.dialog, Dialog::Devices);
            assert!(s.session.changed && !s.session.deferred_edit);
        }
    }
}

#[test]
fn a_new_device_list_starts_over_after_a_failed_check() {
    let (mut s, _) = checking();
    assert!(refuse(&mut s));
    let rows = s.picker.catalog.descriptors.clone();
    assert!(s.ingest(Event {
        channel: "audio-device-catalog",
        data: json!({"revision": 2, "descriptors": rows}),
    }));
    assert!(waits(&s) && s.picker.error.is_none(), "{}", s.message);
    answer(&mut s, |_| {});
    assert!(reached_the_engine(&s), "{:?}: {}", s.dialog, s.message);
}

#[test]
fn a_silent_driver_is_reported_if_something_waits_for_it() {
    let (mut s, _) = checking();
    expire(&mut s);
    assert!(waits(&s) && s.error && s.message.contains("“retry route”"));
    // The driver was only slow.
    answer(&mut s, |_| {});
    assert!(reached_the_engine(&s), "{:?}: {}", s.dialog, s.message);

    let (mut s, _) = checking();
    expire(&mut s);
    answer(&mut s, moved);
    assert_eq!(s.dialog, Dialog::Devices);
    assert!(s.session.changed && !s.session.deferred_edit);

    // Without an edit, the next document still depends on it.
    let (mut s, _) = live();
    reconnect(&mut s);
    expire(&mut s);
    assert!(s.error && s.message.contains("did not respond"));
    assert!(!s.message.contains("edits"), "{}", s.message);

    // The channels of this route are known.
    let (mut s, _) = live();
    expire(&mut s);
    assert!(!s.error && s.message.is_empty());

    // The picker shows its own error.
    let (mut s, _) = checking();
    s.open(Dialog::Devices);
    expire(&mut s);
    assert!(waits(&s) && !s.error);
}

#[test]
fn an_engine_error_during_a_check_is_shown_with_the_edit_it_holds() {
    let (mut s, _) = checking();
    assert!(s.ingest(Event {
        channel: "engine-event",
        data: json!({"kind": 5, "code": 0, "message": "The driver is in use"}),
    }));
    assert!(waits(&s) && s.error && !s.picker.probing);
    let shown = "The driver is in use. Your edits are not applied yet.";
    assert!(s.message.starts_with(shown), "{}", s.message);
    assert!(s.probe_deadline.is_none());
}

#[test]
fn a_held_edit_lets_a_preset_load_first() {
    let mut rt = window(|s, id| {
        reconnect(s);
        edit(s, id);
        s.files.pending = true;
        answer(s, |_| {});
        assert!(waits(s), "{}", s.message);
        s.update_live(); // retry route
        assert!(waits(s), "{}", s.message);
    });
    rt.frame(0.016);
    assert!(waits(&rt.state) && !rt.state.busy());

    // Another patch can open, but its save prompt can also be cancelled.
    rt.update(|s, _| {
        s.files.pending = false;
        s.open(Dialog::Discard);
    });
    rt.frame(0.032);
    rt.frame(0.048);
    assert!(waits(&rt.state));
    rt.update(|s, _| s.cancel_dialog());
    rt.frame(0.064);
    rt.frame(0.08);
    assert!(reached_the_engine(&rt.state), "{}", rt.state.message);
    assert!(!rt.state.session.deferred_edit);
}

#[test]
fn a_document_that_has_loaded_is_not_refused_for_a_held_edit() {
    let (mut s, _) = checking();
    s.files.pending = true;
    answer(&mut s, |_| {});
    assert!(waits(&s) && !s.busy());
    s.files.pending = false;
    s.switch_document(Graph::starter(1, 1), None);
    assert!(reached_the_engine(&s), "{:?}: {}", s.dialog, s.message);
}

#[test]
fn a_patch_opened_without_known_channels_says_why_and_opens_after_the_check() {
    let next = || Graph::starter(1, 1);
    let unknown = || {
        let (mut s, _) = live();
        s.session.caps = None;
        s.picker.caps = None;
        let board = s.editor.graph.clone();
        s.switch_document(next(), Some("Next".into()));
        assert!(s.error && s.message.contains("Open the patch again"));
        assert_eq!((s.dialog, &s.editor.graph), (Dialog::None, &board));
        assert!(!s.session.changed && !s.session.pending);
        s
    };
    let mut s = unknown();
    answer(&mut s, |_| {});
    assert!(!reached_the_engine(&s), "only the user opens it");
    s.switch_document(next(), None);
    assert!(reached_the_engine(&s), "{:?}: {}", s.dialog, s.message);

    let mut s = unknown();
    let board = s.editor.graph.clone();
    answer(&mut s, moved);
    s.switch_document(next(), Some("Next".into()));
    assert_eq!(s.dialog, Dialog::Devices);
    let reason = s.picker.error.as_ref().unwrap();
    assert!(reason.contains("open the patch again"), "{reason}");
    assert_eq!(s.editor.graph, board);
}

#[test]
fn restore_live_also_forgets_the_held_edit() {
    let mut rt = window(|s, id| {
        reconnect(s);
        edit(s, id);
    });
    assert!(waits(&rt.state));
    let (x, y) = rt.find("revert").expect("restore live");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.016);
    let session = &rt.state.session;
    assert!(!session.changed && !session.deferred_edit);
    assert_eq!(session.committed.as_ref(), Some(&rt.state.editor.graph));
    rt.update(|s, _| answer(s, moved));
    rt.frame(0.032);
    assert_eq!(rt.state.dialog, Dialog::None);
}

#[test]
fn an_edit_whose_apply_failed_stays_pending_until_the_device_is_back() {
    let (mut s, id) = live();
    assert!(!s.edits_unapplied());
    let mut graph = s.editor.graph.clone();
    graph.node_mut(&id).unwrap().muted = true;
    s.editor.commit(graph, true);
    assert!(s.edits_unapplied());
    report(&mut s, "Disconnected");
    assert!(s.edits_unapplied());
    s.session.changed = s.edits_unapplied();
    report(&mut s, "Running");
    assert!(waits(&s));
    answer(&mut s, |_| {});
    assert!(reached_the_engine(&s), "{:?}: {}", s.dialog, s.message);
    report(&mut s, "Stopped");
    assert!(!s.edits_unapplied());
}

#[test]
fn a_reconnect_hidden_by_an_apply_still_needs_a_check() {
    let (mut s, _) = live();
    s.session.pending = true;
    s.session.status = Status::Applying;
    report(&mut s, "Disconnected");
    report(&mut s, "Running");
    let last = s.session.pending_state.as_ref().unwrap();
    assert_eq!(last["status"], "Running");
    assert!(s.layout_unchecked() && s.picker.caps.is_none());
}

#[test]
fn a_reconnect_reads_the_channels_again_without_touching_another_choice() {
    let (mut s, _) = live();
    s.ready = true; // the driver answers at once
    s.open(Dialog::Devices);
    s.picker.buffer = Some(128);
    s.picker.caps.as_mut().unwrap().layout_fingerprint = "old".into();
    reconnect(&mut s);
    let fresh = s.picker.caps.as_ref().unwrap();
    assert_eq!(fresh.layout_fingerprint, LAYOUT);
    assert_eq!(s.picker.buffer, Some(128));

    let (mut s, _) = live();
    s.ready = true;
    let other = pair("USB", "Speakers");
    s.picker.catalog.descriptors.push(other.clone());
    s.open(Dialog::Devices);
    s.choose_device(&other.catalog_id);
    let chosen = s.picker.caps.clone();
    assert!(chosen.is_some());
    reconnect(&mut s);
    assert_eq!(s.picker.selected.as_ref(), Some(&other.catalog_id));
    assert_eq!(s.picker.caps, chosen);
}

#[test]
fn a_confirmation_from_before_a_reconnect_is_refused() {
    let (mut s, _) = live();
    s.open(Dialog::Devices);
    s.set_device(true);
    assert_eq!(s.dialog, Dialog::Start);
    reconnect(&mut s);
    s.confirm_start();
    assert!(s.message.contains("devices changed"), "{}", s.message);
    assert!(!s.session.pending);
}

#[test]
fn another_patch_does_not_open_on_unchecked_channels() {
    let next = || Graph::starter(1, 1);
    let (mut s, _) = live();
    let board = s.editor.graph.clone();
    reconnect(&mut s);
    s.switch_document(next(), None);
    assert!(s.error && s.message.contains("check"), "{}", s.message);
    answer(&mut s, moved);
    s.switch_document(next(), None);
    assert_eq!(s.dialog, Dialog::Devices);
    assert_eq!(s.editor.graph, board);

    let (mut s, _) = live();
    reconnect(&mut s);
    s.switch_document(next(), None);
    answer(&mut s, |_| {});
    s.switch_document(next(), None);
    assert!(reached_the_engine(&s), "{:?}: {}", s.dialog, s.message);
}

#[test]
fn stop_forgets_the_plugins_only_when_their_document_was_being_replaced() {
    let next = Commit::MappedDocument("Next".into(), Graph::default());
    for (commit, hosted) in [
        (Commit::Current, true),
        (Commit::Channels, true),
        (Commit::Document(None), false),
        (next, false),
    ] {
        let (mut s, _) = live();
        s.apply_interrupted(&commit);
        assert_eq!(s.session.hosted, hosted);
        // A first start never got as far as loading them.
        s.session.hosted = false;
        s.apply_interrupted(&commit);
        assert!(!s.session.hosted);
    }
}

#[test]
fn mappings_edited_during_an_apply_replace_the_submitted_ones() {
    let (mut s, _) = live();
    let submitted = s.editor.graph.clone();
    s.session.pending = true;
    let newer = json!([{ "id": "learned" }]);
    s.editor.graph.set_metadata(MAPPINGS, Some(newer.clone()));
    s.publish_mappings();

    // The apply succeeds with the graph it was given.
    s.session.pending = false;
    s.session.committed = Some(submitted);
    s.keep_new_mappings();
    let committed = s.session.committed.as_ref().unwrap();
    assert_eq!(committed.metadata(MAPPINGS), Some(&newer));
    assert_eq!(s.editor.graph.metadata(MAPPINGS), Some(&newer));
    assert!(!s.session.changed, "mappings need no other apply");
}

#[test]
fn matched_channels_keep_what_changed_while_they_were_applied() {
    let (mut s, id) = live();
    let mut reviewed = s.editor.graph.clone();
    let output = reviewed
        .nodes
        .iter()
        .find(|n| n.kind == Kind::Output)
        .map(|n| n.id.clone())
        .unwrap();
    let right = DeviceBinding::mono(1);
    reviewed.set_binding(&output, right.clone()).unwrap();

    s.session.pending = true;
    s.session.replacing = true;
    let newer = json!([{ "id": "learned" }]);
    s.editor.graph.set_metadata(MAPPINGS, Some(newer.clone()));
    s.editor.graph.node_mut(&id).unwrap().accepts_midi = Some(true);
    let mut quiet = s.editor.graph.clone();
    let update = json!({"updates": [{"node_id": id, "action": "mute", "value": true}]});
    assert!(s.ingest(Event {
        channel: "midi-runtime-control",
        data: json!({"kind": 28, "code": 0, "message": update.to_string()}),
    }));
    assert!(!s.session.changed);
    s.session.pending = false;
    s.session.replacing = false;
    s.adopt_channels(&reviewed);
    let board = &s.editor.graph;
    assert_eq!(board.node(&output).unwrap().binding, Some(right.clone()));
    assert_eq!(board.metadata(MAPPINGS), Some(&newer));
    let node = board.node(&id).unwrap();
    assert!(node.muted && node.accepts_midi == Some(true));
    assert!(s.session.changed, "the engine has to mute it again");

    // Without a switch in the meantime there is nothing to apply again.
    s.session.changed = false;
    std::mem::swap(&mut s.editor.graph, &mut quiet);
    s.adopt_channels(&reviewed);
    assert_eq!(s.editor.graph.node(&output).unwrap().binding, Some(right));
    assert!(!s.session.changed);
}

#[test]
fn matched_channels_leave_out_a_route_that_a_mute_has_disconnected() {
    for by_hand in [false, true] {
        let (mut s, id) = removing();
        let cable = s.editor.graph.connections[0].clone();
        if by_hand {
            s.unpatch(&cable.source, &cable.target);
            s.connect(&cable.source, &cable.target);
        }
        // A route that has nothing to do with it.
        let mut graph = s.editor.graph.clone();
        let other = graph.add_plugin("D:/verb.vst3", "Verb").unwrap();
        graph.connect(&cable.source, &other).unwrap();
        graph.connect(&other, &cable.target).unwrap();
        s.editor.commit(graph, true);

        // The engine was not told what this removes.
        s.session.committed = None;
        let mut reviewed = s.editor.graph.clone();
        let right = DeviceBinding::mono(1);
        reviewed.set_binding(&cable.target, right.clone()).unwrap();
        s.session.changed = false;
        s.session.pending = true;
        s.session.replacing = true;
        assert_eq!(mute(&mut s, &id), !by_hand);
        assert!(!s.session.changed);
        s.session.pending = false;
        s.session.replacing = false;
        s.adopt_channels(&reviewed);

        let board = &s.editor.graph;
        assert_eq!(board.node(&cable.target).unwrap().binding, Some(right));
        let direct =
            |c: &crate::graph::Connection| c.source == cable.source && c.target == cable.target;
        assert_eq!(board.connections.iter().any(direct), by_hand);
        // The others are as they were reviewed, with their channels.
        let mut expected = reviewed.connections.clone();
        expected.retain(|c| by_hand || !direct(c));
        assert_eq!(board.connections, expected);
        assert_eq!(s.session.changed, !by_hand, "the engine still has it");
        assert_eq!(s.show_advisory(), !by_hand);
        assert_eq!(s.explains_late_mute(), !by_hand);
    }
}

#[test]
fn review_an_edit_before_a_cancelled_start_returns_does_not_block_saving() {
    let (mut s, _) = live();
    s.files.current = Some("Show".into());
    s.session.hosted = false;
    s.session.running = false;
    s.session.pending = true;
    s.session.status = Status::Stopping;
    s.session.stop_deadline = Some(Instant::now() + Duration::from_secs(12));
    report(&mut s, "Stopped");
    let cable = s.editor.graph.connections[0].clone();
    s.unpatch(&cable.source, &cable.target);
    assert!(s.editor.dirty && !s.editor.has_path());
    s.session.pending = false; // the late worker result
    s.apply_interrupted(&Commit::Current);
    s.save();
    assert!(
        s.message.contains("Preset storage is unavailable"),
        "{}",
        s.message
    );
}

#[test]
fn review_running_advisories() {
    let mut actual = Vec::new();
    for (code, text) in [
        ("V26", "Audio format changed."),
        ("V34", "Audio instability detected."),
        (
            "independent_route_unstable",
            "The input stream is unstable.",
        ),
    ] {
        let (mut s, _) = live();
        if code == "V26" {
            report(&mut s, "Disconnected");
            report(&mut s, "Running");
        }
        s.device_state(&json!({"status":"Running","sample_rate":44100,"buffer_size":441,"error_code":code,"error_message":text}));
        assert!(s.running());
        actual.push((code, s.message.clone(), s.message.contains(text)));
    }
    assert!(actual.iter().all(|a| a.2), "advisories: {actual:?}");
}

/// Stop during a start whose worker, still loading plug-ins, has not returned.
fn cancelled_start() -> (State, String) {
    let (mut s, id) = live();
    s.files.current = Some("Show".into());
    s.session.hosted = false;
    s.session.running = false;
    s.session.pending = true;
    s.session.status = Status::Stopping;
    s.session.stop_deadline = Some(Instant::now() + Duration::from_secs(12));
    (s, id)
}
/// The worker of an apply that was stopped returns.
fn interrupted(s: &mut State, commit: &Commit) {
    s.session.pending = false;
    s.session.replacing = false;
    s.apply_interrupted(commit);
}
const SAVES: [fn(&mut State); 3] = [
    State::save,
    |s| s.save_as("Other".into(), false),
    |s| {
        s.open(Dialog::Quit);
        s.save_and_continue();
    },
];
/// There is no storage here. A save that is allowed gets exactly this far.
fn assert_saves(s: &mut State, save: fn(&mut State)) {
    save(s);
    let allowed = "Preset storage is unavailable";
    assert!(s.message.contains(allowed), "{}", s.message);
    assert!(s.editor.dirty && s.files.after_save.is_none());
}
fn assert_refuses(s: &mut State, save: fn(&mut State)) {
    save(s);
    let refused = "Finish the current route";
    assert!(s.message.starts_with(refused), "{}", s.message);
    assert!(s.editor.dirty && !s.files.pending && s.files.after_save.is_none());
}

#[test]
fn every_way_to_save_works_once_a_cancelled_start_has_ended() {
    let edits: [fn(&mut State, &str); 2] = [edit, |s, id| s.runtime_toggle(id, false)];
    for save in SAVES {
        for change in edits {
            // The edit can come before or after the stop is confirmed, and so
            // can the worker.
            for (edit_first, worker_first) in [(false, false), (true, false), (true, true)] {
                let (mut s, id) = cancelled_start();
                if edit_first {
                    change(&mut s, &id);
                    assert!(s.session.changed);
                }
                if worker_first {
                    interrupted(&mut s, &Commit::Current);
                    assert!(s.session.changed, "the stop is not confirmed yet");
                    assert_refuses(&mut s, save);
                }
                report(&mut s, "Stopped");
                if !edit_first {
                    change(&mut s, &id);
                    assert!(s.session.changed);
                }
                if !worker_first {
                    assert_refuses(&mut s, save);
                    interrupted(&mut s, &Commit::Current);
                }
                assert!(!s.session.changed && !s.session.deferred_edit);
                assert!(!s.busy() && !s.save_blocked() && !s.running());
                assert_saves(&mut s, save);
            }
        }
    }
}

#[test]
fn a_cancelled_replacement_leaves_nothing_pending_either() {
    let next = Commit::MappedDocument("Next".into(), Graph::default());
    for commit in [Commit::Channels, Commit::Document(None), next] {
        let (mut s, id) = cancelled_start();
        report(&mut s, "Stopped");
        edit(&mut s, &id);
        // The old stream can still have reported something.
        warn(&mut s, "V34", UNSTABLE);
        assert!(s.session.changed && s.session.pending_state.is_some());
        interrupted(&mut s, &commit);
        assert!(!s.session.changed && s.session.pending_state.is_none());
        assert_eq!(s.session.status, Status::Stopped);
        assert_saves(&mut s, State::save);
    }
}

#[test]
fn only_a_confirmed_stop_forgets_the_edits_of_an_interrupted_apply() {
    // The driver never answers. Its plug-ins may not match the board.
    let (mut s, id) = cancelled_start();
    s.session.hosted = true;
    edit(&mut s, &id);
    assert!(s.expire_stop(Instant::now() + Duration::from_secs(13)));
    interrupted(&mut s, &Commit::Current);
    assert!(s.session.stop_unconfirmed() && s.busy() && s.session.changed);
    s.save();
    assert_eq!(s.dialog, Dialog::PartialSave);
    s.cancel_dialog();
    assert!(s.session.changed);
    report(&mut s, "Stopped");
    assert!(!s.session.changed && !s.busy());
    assert_saves(&mut s, State::save);

    // A route that is live, or that may come back, still has to take them.
    for status in [Status::Live, Status::Lost, Status::Stopping] {
        let (mut s, _) = live();
        s.session.status = status;
        s.hold_edit();
        s.apply_interrupted(&Commit::Current);
        assert!(s.session.changed && s.session.deferred_edit, "{status:?}");
    }
}

const OLD: &str = "QUJD";
const NEW: &str = "TkVX";

/// A saved patch whose plug-in the engine has loaded.
fn loaded() -> (State, String) {
    let mut s = State::default();
    crate::pages::fixture::open_with(&mut s, 3, json!({ "state": OLD }));
    s.dismiss();
    s.files.current = Some("Show".into());
    s.session.hosted = true;
    let id = s.editor.selected[0].clone();
    assert!(!s.editor.dirty && !s.session.unread);
    (s, id)
}
/// Someone turns a knob in the plug-in's own window.
fn turn(s: &mut State, id: &str, value: f64) {
    let update = json!({ "node_id": id, "param_id": 1, "plugin_generation": "5",
        "catalog_revision": 1, "value_norm": value, "plain": "" });
    assert!(s.ingest(Event {
        channel: "engine-event",
        data: json!({ "kind": 14, "code": 0, "message": update.to_string() }),
    }));
}
/// What the engine returns when it is asked for the plug-ins of the board now.
fn reading(s: &State, id: &str) -> Graph {
    let mut graph = s.editor.graph.clone();
    let node = graph.node_mut(id).unwrap();
    node.set_metadata("state", Some(json!(NEW)));
    graph
}
fn settings(s: &State, id: &str) -> Option<Value> {
    s.editor.graph.node(id).unwrap().metadata("state").cloned()
}
/// Stop comes while `commit` is being applied. Its worker returns last.
fn stop_during(s: &mut State, commit: &Commit, confirmed: bool) {
    let now = Instant::now();
    s.session.pending = true;
    s.session.replacing = !matches!(commit, Commit::Current);
    s.session.status = Status::Stopping;
    s.session.stop_deadline = Some(now + Duration::from_secs(12));
    if confirmed {
        report(s, "Stopped");
    } else {
        assert!(s.expire_stop(now + Duration::from_secs(12)));
    }
    interrupted(s, commit);
    assert_eq!(s.session.stop_unconfirmed(), !confirmed);
}
fn replacements() -> [Commit; 2] {
    let mapped = Commit::MappedDocument("Next".into(), Graph::default());
    [Commit::Document(None), mapped]
}
/// The save says that it would miss something, and goes on only if told to.
fn assert_asks(s: &mut State, save: fn(&mut State)) {
    save(s);
    assert_eq!(s.dialog, Dialog::PartialSave);
    let reason = "while another patch was loading";
    assert!(s.error && s.message.contains(reason), "{}", s.message);
    assert!(s.editor.dirty && !s.files.pending && s.files.after_save.is_none());
    s.save_without_capture();
    let allowed = "Preset storage is unavailable";
    assert!(s.message.contains(allowed), "{}", s.message);
    s.cancel_dialog();
    assert!(s.editor.dirty);
}

#[test]
fn a_save_after_an_interrupted_replacement_says_what_it_would_miss() {
    for commit in replacements() {
        for save in SAVES {
            for confirmed in [true, false] {
                // Before the user chose Discard, or while the next one loads.
                for late in [false, true] {
                    let (mut s, id) = loaded();
                    s.session.pending = late;
                    turn(&mut s, &id, 0.9);
                    stop_during(&mut s, &commit, confirmed);
                    assert!(!s.session.hosted);
                    assert_eq!(settings(&s, &id), Some(json!(OLD)));
                    assert_asks(&mut s, save);
                    // Cancelling is no answer for the next save.
                    assert_asks(&mut s, save);
                }
            }
        }
        // It is the same if they could not say whether there were any edits.
        let (mut s, _) = loaded();
        s.check_edits(|_, _| {});
        stop_during(&mut s, &commit, true);
        assert_asks(&mut s, State::save);
    }
}

#[test]
fn an_interrupted_apply_that_loses_no_settings_saves_as_usual() {
    let reasons: [fn(&mut State, &str); 3] = [
        |s, _| s.editor.lose_file(),
        edit,
        |s, id| {
            turn(s, id, 0.9);
            let (live, revision) = (reading(s, id), s.editor.plugin_revision);
            s.keep_settings(&live, revision);
        },
    ];
    let kept = || [Commit::Current, Commit::Channels];
    for commit in replacements().into_iter().chain(kept()) {
        for reason in reasons {
            let (mut s, id) = loaded();
            reason(&mut s, &id);
            assert!(!s.session.unread);
            stop_during(&mut s, &commit, true);
            assert_saves(&mut s, State::save);
        }
    }
    // The plug-ins of this patch are still there, so the save reads them.
    for commit in kept() {
        let (mut s, id) = loaded();
        turn(&mut s, &id, 0.9);
        stop_during(&mut s, &commit, true);
        assert!(s.session.hosted && s.session.unread);
        assert_saves(&mut s, State::save);
    }
    // Before the first start, what the engine reports is about another patch.
    let (mut s, id) = loaded();
    s.session.hosted = false;
    turn(&mut s, &id, 0.9);
    edit(&mut s, &id);
    stop_during(&mut s, &Commit::Current, true);
    assert_saves(&mut s, State::save);
}

#[test]
fn settings_that_were_read_in_time_survive_an_interrupted_replacement() {
    for commit in replacements() {
        for newer in [false, true] {
            let (mut s, id) = loaded();
            turn(&mut s, &id, 0.9);
            let (live, revision) = (reading(&s, &id), s.editor.plugin_revision);
            if newer {
                turn(&mut s, &id, 0.2);
            }
            s.keep_settings(&live, revision);
            stop_during(&mut s, &commit, true);
            assert_eq!(settings(&s, &id), Some(json!(NEW)));
            if newer {
                assert_asks(&mut s, State::save);
            } else {
                assert_saves(&mut s, State::save);
            }
        }
    }
}

#[test]
fn starting_or_opening_a_patch_ends_the_question_about_lost_settings() {
    let lost = || {
        let (mut s, id) = loaded();
        turn(&mut s, &id, 0.9);
        stop_during(&mut s, &Commit::Document(None), true);
        assert!(s.session.unread);
        (s, id)
    };
    // The engine starts with what is on the board, which is not what was heard
    // last. That is said once, and the patch stays unsaved.
    let (mut s, id) = lost();
    assert!(s.settings_loaded(false));
    s.session.hosted = true;
    assert_eq!(settings(&s, &id), Some(json!(OLD)));
    assert_saves(&mut s, State::save);
    assert!(!s.settings_loaded(false));
    for (remapped, silent) in [(false, false), (false, true), (true, false), (true, true)] {
        let usual = running_notice(remapped, silent, false);
        let outdated = running_notice(remapped, silent, true);
        assert!(!usual.contains("last known settings"));
        assert!(outdated.starts_with(&usual) && outdated.contains("last known settings"));
        // New channels can leave nothing connected as well, but have more to say.
        assert_eq!(usual.contains("no input"), silent && !remapped);
    }

    // An edit of the live patch keeps its plug-ins, and what only they know.
    turn(&mut s, &id, 0.2);
    assert!(!s.settings_loaded(true) && s.session.unread);

    let (mut s, _) = lost();
    s.install_document(Graph::starter(1, 2), None);
    assert!(!s.session.unread && !s.editor.dirty);
}

const FORMAT: &str = "Audio format changed. PatchTray muted audio while plugins reconfigure at 48000 Hz / 256 samples.";
const UNSTABLE: &str = "Audio instability detected at 48000 Hz / 256 samples. Increase the buffer size if you hear crackling or dropouts.";
const INTERRUPTED: &str = "Input audio was interrupted repeatedly between the two selected devices. Use the safe latency profile if you hear dropouts.";
const WARNINGS: [(&str, &str); 3] = [
    ("V26", FORMAT),
    ("V34", UNSTABLE),
    ("independent_route_unstable", INTERRUPTED),
];

fn warning(code: &str, text: &str) -> Value {
    json!({
        "status": "Running", "sample_rate": 48000.0, "buffer_size": 256,
        "error_code": code, "error_message": text,
    })
}
fn warn(s: &mut State, code: &str, text: &str) {
    s.device_state(&warning(code, text));
}
fn shows(s: &State, text: &str) -> bool {
    s.error && s.message.starts_with(text)
}
/// The warning is on screen, and it is not going to be repeated.
fn assert_shown_once(s: &mut State, text: &str) {
    assert!(shows(s, text), "{}", s.message);
    s.clear_notice();
    assert!(!s.show_advisory() && s.message.is_empty());
}

#[test]
fn a_warning_leaves_the_route_as_it_is() {
    for (code, text) in WARNINGS {
        let (mut s, _) = live();
        let committed = s.session.committed.clone();
        s.announcements.clear();
        warn(&mut s, code, text);
        assert!(shows(&s, text), "{}", s.message);
        assert_eq!(s.announcements.len(), 1);
        assert!(s.running() && !s.busy() && s.session.status == Status::Live);
        assert!(!s.session.changed && s.session.committed == committed);
        assert!(!s.layout_unchecked() && !s.save_blocked());
        assert_eq!((s.session.rate, s.session.buffer), (48000, 256));

        // Stopped or stopping, it is only an old report.
        for status in [Status::Stopped, Status::Stopping] {
            let (mut s, _) = live();
            s.session.status = status;
            s.session.running = false;
            warn(&mut s, code, text);
            assert!(s.message.is_empty() && !s.running());
            assert_eq!(s.session.status, status);
        }
    }
    // Without its text, the code still says enough.
    for (code, _) in WARNINGS {
        let (mut s, _) = live();
        warn(&mut s, code, "");
        assert!(s.error && !s.message.is_empty());
    }
    let (mut s, _) = live();
    warn(&mut s, "V33", "Something else.");
    assert!(s.message.is_empty());
}

#[test]
fn a_warning_during_an_apply_follows_its_result() {
    for (code, text) in WARNINGS {
        let (mut s, _) = live();
        s.session.pending = true;
        s.session.status = Status::Applying;
        s.notice("Applying the route…");
        warn(&mut s, code, text);
        // The engine can report the same stream again after its warning.
        report(&mut s, "Running");
        assert_eq!(s.message, "Applying the route…");
        assert!(!s.show_advisory());

        let latest = s.session.pending_state.take();
        s.session.pending = false;
        s.session.status = Status::Live;
        s.notice("Audio is running.");
        s.device_state(latest.as_ref().unwrap());
        assert!(shows(&s, text), "{}", s.message);

        // An edit that waited starts another apply, which hides it again.
        s.session.pending = true;
        s.repeat_advisory(latest);
        s.notice("Applying the route…");
        assert!(!s.show_advisory());
        s.session.pending = false;
        s.notice("Audio is running.");
        assert!(s.show_advisory());
        assert_shown_once(&mut s, text);
    }
}

#[test]
fn a_format_that_the_user_applied_is_no_warning() {
    for (rate, buffer, expected) in [
        (Some(48000), Some(256), true),
        (Some(48000), None, true),
        // The driver was left to choose.
        (None, None, true),
        (Some(96000), Some(256), false),
        (Some(48000), Some(512), false),
        (None, Some(512), false),
    ] {
        let (mut s, _) = live();
        let mut device = s.session.device.clone().unwrap();
        device.sample_rate_hz = rate;
        device.buffer_size_samples = buffer;
        let message = running_notice(true, false, false);
        s.notice(message.clone());
        s.announcements.clear();
        let mut report = warning("V26", FORMAT);
        accept_format(&mut report, &device);
        s.device_state(&report);
        assert_eq!((s.session.rate, s.session.buffer), (48000, 256));
        if expected {
            assert!(!s.show_advisory() && s.session.pending_state.is_none());
            assert!(!s.error && s.message == message, "{}", s.message);
            assert!(s.announcements.is_empty());
        } else {
            assert_shown_once(&mut s, FORMAT);
        }
        // The others are about how the stream runs, whoever chose its format.
        for (code, text) in &WARNINGS[1..] {
            let mut report = warning(code, text);
            accept_format(&mut report, &device);
            assert_eq!(report, warning(code, text));
        }
    }
}

#[test]
fn a_plug_in_that_fails_during_an_apply_is_named_after_it() {
    let failed = "Plugin could not reconfigure at the current audio format; the slot is bypassed. Use Reload Plugin to recover it. (V34)";
    let send = |s: &mut State, kind: u32, message: &str| {
        let data = json!({ "kind": kind, "code": 0, "message": message });
        s.ingest(Event {
            channel: "engine-event",
            data,
        });
    };
    // The set of faults can also follow the result, with the next telemetry.
    for in_time in [true, false] {
        let (mut s, id) = live();
        let faults = json!({ "nodes": [{ "node_id": id, "fault": 1 }] }).to_string();
        s.session.pending = true;
        s.session.status = Status::Applying;
        send(&mut s, 5, failed);
        if in_time {
            send(&mut s, 31, &faults);
        }
        s.session.pending = false;
        s.session.status = Status::Live;
        s.notice(running_notice(false, false, false));
        if !in_time {
            send(&mut s, 31, &faults);
        }
        s.show_faults();
        assert!(s.error && s.message.contains("stopped working"));
        assert_eq!(s.faults.offer(), Some(id.as_str()));
    }
}

#[test]
fn a_warning_is_dropped_with_the_stream_it_was_about() {
    let other = json!({"status": "Running", "sample_rate": 96000, "buffer_size": 256});
    let elsewhere = json!({
        "status": "Running", "sample_rate": 48000, "buffer_size": 256,
        "output_endpoint_id": "another",
    });
    for next in [&other, &elsewhere] {
        for pending in [true, false] {
            let (mut s, _) = live();
            s.fail("The preset could not be saved.");
            s.session.pending = pending;
            warn(&mut s, "V34", UNSTABLE);
            s.device_state(next);
            s.session.pending = false;
            s.clear_notice();
            assert!(!s.show_advisory() && s.message.is_empty());
        }
    }
    let (mut s, _) = live();
    s.fail("The preset could not be saved.");
    warn(&mut s, "V34", UNSTABLE);
    report(&mut s, "Stopped");
    assert!(s.session.pending_state.is_none());
    assert_eq!(s.message, "Audio stopped.");
}

#[test]
fn a_warning_follows_the_reconnect_and_the_check_after_it() {
    for (code, text) in WARNINGS {
        // It can also be the first report of the stream that came back.
        for first in [true, false] {
            let (mut s, _) = live();
            report(&mut s, "Disconnected");
            if !first {
                report(&mut s, "Running");
                assert_eq!(s.message, "Audio reconnected.");
            }
            warn(&mut s, code, text);
            assert!(s.running() && s.layout_unchecked());
            assert_shown_once(&mut s, text);
        }
        // One that is still waiting survives an outage.
        let (mut s, _) = live();
        s.fail("The preset could not be saved.");
        warn(&mut s, code, text);
        report(&mut s, "Disconnected");
        assert!(!s.show_advisory() && s.session.status == Status::Lost);
        report(&mut s, "Running");
        assert_shown_once(&mut s, text);
    }

    let (mut s, _) = live();
    reconnect(&mut s);
    s.picker.probing = true;
    warn(&mut s, "V26", FORMAT);
    assert!(s.message.is_empty() && !s.show_advisory());
    answer(&mut s, |_| {});
    assert!(s.show_advisory());
    assert_shown_once(&mut s, FORMAT);
}

#[test]
fn a_warning_does_not_get_in_the_way_of_a_held_edit() {
    let (mut s, _) = checking();
    warn(&mut s, "V26", FORMAT);
    assert!(waits(&s) && !s.show_advisory());
    assert!(!shows(&s, FORMAT), "{}", s.message);
    answer(&mut s, |_| {});
    assert!(reached_the_engine(&s), "{:?}: {}", s.dialog, s.message);
    assert!(!s.show_advisory(), "that failure has not been dismissed");
    s.clear_notice();
    assert!(s.show_advisory());
    assert_shown_once(&mut s, FORMAT);

    // If the check fails, how to continue the edit comes first.
    let (mut s, _) = checking();
    warn(&mut s, "V26", FORMAT);
    assert!(refuse(&mut s));
    assert!(!s.show_advisory() && s.message.contains("“retry route”"));
    s.clear_notice();
    assert!(s.show_advisory() && waits(&s));
    assert_shown_once(&mut s, FORMAT);
}

#[test]
fn a_warning_does_not_replace_a_message_that_needs_an_answer() {
    let (mut s, id) = live();
    s.fail("This plug-in is blocked.");
    s.announcements.clear();
    warn(&mut s, "V34", UNSTABLE);
    warn(&mut s, "V34", UNSTABLE);
    assert_eq!(s.message, "This plug-in is blocked.");
    // It is spoken meanwhile, but only once.
    assert_eq!(s.announcements.len(), 1);
    assert!(s.announcements[0].0.starts_with(UNSTABLE));

    // An effect that can be reloaded comes before advice as well.
    let faults = json!({ "nodes": [{ "node_id": id, "fault": 1 }] });
    s.plugin_faults(&faults.to_string());
    s.clear_notice();
    assert!(s.show_advisory());
    assert_eq!(s.faults.offer(), Some(id.as_str()));
    assert!(!s.show_advisory() && !shows(&s, UNSTABLE));
    s.clear_notice();
    assert!(s.show_advisory());

    // The same warning again, while it is still on screen, changes nothing.
    warn(&mut s, "V34", UNSTABLE);
    assert_shown_once(&mut s, UNSTABLE);

    let (mut s, _) = live();
    s.open(Dialog::PartialSave);
    s.fail("One or more plug-ins did not return their settings.");
    warn(&mut s, "V34", UNSTABLE);
    assert!(s.message.starts_with("One or more"), "{}", s.message);
    s.cancel_dialog();
    assert!(s.show_advisory());
    assert_shown_once(&mut s, UNSTABLE);
}

#[test]
fn a_warning_about_the_buffer_or_the_devices_offers_to_open_them() {
    let missing = format!("{FORMAT} The selected buffer size was not available when the device reconnected. Apply the audio settings again to retry it.");
    for (code, text) in [
        ("V26", missing.as_str()),
        ("V34", UNSTABLE),
        ("independent_route_unstable", INTERRUPTED),
    ] {
        let owned = text.to_owned();
        let mut rt = window(move |s, _| {
            s.open(Dialog::Preferences);
            warn(s, code, &owned);
        });
        rt.frame(0.016);
        assert!(!shows(&rt.state, text));
        // It takes no further event to show it once the dialog is closed.
        rt.update(|s, _| s.cancel_dialog());
        rt.frame(1.);
        rt.frame(1.016);
        assert!(shows(&rt.state, text), "{}", rt.state.message);
        let (x, y) = rt.find("review-devices").expect("devices");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.032);
        assert_eq!(rt.state.dialog, Dialog::Devices);
        assert!(rt.state.running() && !rt.state.error);
    }
}

/// The only effect of the live route has been removed, which joined the cables
/// around it. The engine has not taken that yet.
fn removing() -> (State, String) {
    let (mut s, id) = live();
    s.editor.select(&id, false);
    s.editor.remove_selection().unwrap();
    assert!(s.editor.graph.node(&id).is_none() && s.editor.has_path());
    s.session.changed = s.edits_unapplied();
    assert!(s.session.changed);
    (s, id)
}
fn refusal(code: &str) -> String {
    json!({"code": code, "message": "refused"}).to_string()
}
/// A controller mutes a plug-in. Returns whether the board changed.
fn mute(s: &mut State, id: &str) -> bool {
    let update = json!({"updates": [{"node_id": id, "action": "mute", "value": true}]});
    s.ingest(Event {
        channel: "midi-runtime-control",
        data: json!({"kind": 28, "code": 0, "message": update.to_string()}),
    })
}
/// `removing`, with another route that stays open.
fn removing_one_of_two() -> (State, String) {
    let (mut s, id) = live();
    let mut graph = s.editor.graph.clone();
    let around = graph.connections.clone();
    let input = around.iter().find(|c| c.target == id).unwrap();
    let output = around.iter().find(|c| c.source == id).unwrap();
    let other = graph.add_plugin("D:/verb.vst3", "Verb").unwrap();
    graph.connect(&input.source, &other).unwrap();
    graph.connect(&other, &output.target).unwrap();
    s.editor.load(graph.clone());
    s.session.committed = Some(graph);
    s.editor.select(&id, false);
    s.editor.remove_selection().unwrap();
    s.session.changed = true;
    (s, id)
}
/// The ends of the cable that has replaced the removed effect.
fn joined(s: &State) -> (String, String) {
    let graph = &s.editor.graph;
    let direct = |c: &&crate::graph::Connection| {
        let effect = |id: &str| graph.node(id).unwrap().kind == Kind::Plugin;
        !effect(&c.source) && !effect(&c.target)
    };
    let cable = graph.connections.iter().find(direct).unwrap();
    (cable.source.clone(), cable.target.clone())
}

#[test]
fn a_route_that_a_mute_disconnects_is_explained_once_nothing_else_is_going_on() {
    const TEXT: &str = "“Gain” was muted while it was being removed.";
    // The device is being checked, and then takes the edit.
    let (mut s, id) = removing_one_of_two();
    s.session.deferred_edit = true;
    s.picker.scanning = true;
    s.notice("Checking the device before your edit is applied…");
    assert!(mute(&mut s, &id) && s.editor.has_path());
    assert!(!s.show_advisory() && s.message.starts_with("Checking"));
    s.picker.scanning = false;
    assert!(!s.show_advisory() && s.message.starts_with("Checking"));
    assert!(s.continue_held_edit() && reached_the_engine(&s));
    // The result is an error here, which stays until it is dismissed.
    assert!(!s.show_advisory() && reached_the_engine(&s));
    s.clear_notice();
    assert!(s.show_advisory() && s.explains_late_mute());
    assert_shown_once(&mut s, TEXT);

    // Neither an apply nor a dialog is interrupted.
    let (mut s, id) = removing_one_of_two();
    s.session.pending = true;
    assert!(mute(&mut s, &id) && !s.show_advisory());
    s.session.pending = false;
    s.open(Dialog::Preferences);
    assert!(!s.show_advisory());
    // An effect that dropped out comes first.
    let other = s.editor.graph.nodes.iter().find(|n| n.name == "Verb");
    let faults = json!({"nodes": [{"node_id": other.unwrap().id, "fault": 1}]});
    s.plugin_faults(&faults.to_string());
    s.cancel_dialog();
    assert!(s.show_advisory() && !shows(&s, TEXT));
    s.clear_notice();
    assert!(s.show_advisory());
    assert_shown_once(&mut s, TEXT);
}

#[test]
fn a_mute_that_disconnects_nothing_is_not_mentioned() {
    // It is still on the board, or the user has chosen the cable.
    let (mut s, id) = live();
    assert!(mute(&mut s, &id) && !s.show_advisory());
    let (mut s, id) = removing_one_of_two();
    let (from, to) = joined(&s);
    s.unpatch(&from, &to);
    s.connect(&from, &to);
    s.clear_notice();
    assert!(!mute(&mut s, &id) && !s.show_advisory());

    // By the time it could be said, it is no longer true.
    for undo in [false, true] {
        let (mut s, id) = removing_one_of_two();
        let (from, to) = joined(&s);
        assert!(mute(&mut s, &id));
        if undo {
            s.editor.history(false);
            assert!(s.editor.graph.node(&id).is_some());
        } else {
            s.connect(&from, &to);
        }
        s.clear_notice();
        assert!(!s.show_advisory() && s.message.is_empty());
    }
}

#[test]
fn a_refusal_that_mentions_the_disconnected_route_says_it_for_good() {
    let code = |id: &str| refusal(&format!("removed_plugin_muted:{id}"));
    for applies in [true, false] {
        let (mut s, id) = removing_one_of_two();
        assert!(mute(&mut s, &id));
        let late = s.hold_late_mute(&code(&id)).expect("a late mute");
        assert!(late.held);
        s.session.pending = applies;
        s.picker.scanning = !applies; // the edit has to wait again
        s.retry_late_mute(&late);
        assert!(s.error && s.message.contains("“Gain” was muted"));
        assert_eq!(s.explains_late_mute(), applies, "{}", s.message);
        s.session.pending = false;
        s.session.deferred_edit = false;
        s.picker.scanning = false;
        s.clear_notice();
        assert!(!s.show_advisory() && s.message.is_empty());
    }

    // Another error took the place of that message.
    let (mut s, id) = removing_one_of_two();
    let late = s.hold_late_mute(&code(&id)).expect("a late mute");
    s.retry_late_mute(&late);
    assert!(reached_the_engine(&s) && !s.show_advisory());
    s.clear_notice();
    assert!(s.show_advisory() && s.explains_late_mute());
}

#[test]
fn only_the_request_for_an_edit_lists_the_unmuted_plugins_it_removes() {
    let (s, id) = removing();
    let next = &s.editor.graph;
    let live = s.session.committed.clone().unwrap();
    assert_eq!(
        removed_unmuted(Some(&live), next),
        std::slice::from_ref(&id)
    );
    assert!(removed_unmuted(Some(&live), &live).is_empty());
    assert!(removed_unmuted(None, next).is_empty());
    // The board knew about this mute, so the edit has allowed for it.
    let mut muted = live;
    muted.node_mut(&id).unwrap().muted = true;
    assert!(removed_unmuted(Some(&muted), next).is_empty());

    assert_eq!(engine_graph(next, vec![]), next.to_json());
    let mut document = next.to_json();
    assert!(document.get(REMOVED_UNMUTED).is_none());
    document[REMOVED_UNMUTED] = json!(["stale"]);
    let imported = Graph::from_json(&document).unwrap();
    assert!(engine_graph(&imported, vec![])
        .get(REMOVED_UNMUTED)
        .is_none());
    let request = engine_graph(&imported, vec![id.clone()]);
    assert_eq!(request[REMOVED_UNMUTED], json!([id]));
}

#[test]
fn a_late_mute_closes_the_route_on_the_board_before_the_edit_is_sent_again() {
    let (mut s, id) = removing();
    let joined = s.editor.graph.clone();
    for other in ["graph_apply_failed", "removed_plugin_muted"] {
        assert!(s.hold_late_mute(&refusal(other)).is_none());
    }
    assert!(s.hold_late_mute("not from the engine").is_none());
    assert!(s.editor.graph == joined);

    let late = s
        .hold_late_mute(&refusal(&format!("removed_plugin_muted:{id}")))
        .expect("a late mute");
    assert!(late.held && late.id == id && late.name == "“Gain”");
    assert!(!s.editor.has_path());
    let live = s.session.committed.as_ref();
    assert!(live.unwrap().node(&id).unwrap().muted);
    // The next request does not ask the engine to refuse it again.
    assert!(removed_unmuted(live, &s.editor.graph).is_empty());
    assert!(s.edits_unapplied());

    s.retry_late_mute(&late);
    assert!(reached_the_engine(&s), "{:?}: {}", s.dialog, s.message);
    assert!(s.session.changed);

    // It says why a cable is gone, also after the edit has been applied.
    s.session.pending = true;
    s.retry_late_mute(&late);
    assert!(s.explains_late_mute(), "{}", s.message);
    s.clear_notice();
    assert!(!s.explains_late_mute());
}

#[test]
fn a_late_mute_that_is_still_unknown_leaves_the_next_try_to_the_user() {
    let (mut s, id) = removing();
    let late = LateMute {
        id,
        name: "“Gain”".into(),
        held: false,
    };
    s.retry_late_mute(&late);
    assert!(!reached_the_engine(&s));
    assert!(s.error && s.message.contains("your edit was not applied"));
    assert!(s.message.contains("“retry route”"), "{}", s.message);
    // What the board needs to offer that.
    assert!(s.session.changed && s.running() && !s.busy());
}

/// The engine keeps the plug-ins of the board after this.
fn stopped(s: &mut State) {
    report(s, "Stopped");
    assert!(s.session.status == Status::Stopped && !s.running());
    assert!(s.session.hosted && s.session.committed.is_none());
}
/// What the engine is told if the board is started now.
fn removals(s: &State) -> Vec<String> {
    s.session.removals(&s.editor.graph).expect("a short list")
}
/// The board as it is, with another effect that is not connected.
fn with_effect(s: &State) -> (Graph, String) {
    let mut graph = s.editor.graph.clone();
    let id = graph.add_plugin("D:/verb.vst3", "Verb").unwrap();
    let node = graph.node_mut(&id).unwrap();
    node.set_metadata("state", Some(json!("large")));
    (graph, id)
}

#[test]
fn a_start_after_a_stop_still_lists_the_unmuted_plugins_it_removes() {
    for before in [true, false] {
        let (mut s, id) = if before { removing() } else { live() };
        stopped(&mut s);
        if !before {
            assert!(removals(&s).is_empty());
            s.editor.select(&id, false);
            s.editor.remove_selection().unwrap();
        }
        assert!(s.editor.has_path());
        assert_eq!(removals(&s), std::slice::from_ref(&id));
        // A start that fails leaves them in the engine as well.
        s.session.end_live();
        assert_eq!(removals(&s), std::slice::from_ref(&id));
        // None of this is an edit that a live route is missing.
        assert!(!s.session.changed && !s.edits_unapplied());

        // Muted while audio was starting, so the engine has refused that.
        let (from, to) = joined(&s);
        let late = s
            .hold_late_mute(&refusal(&format!("removed_plugin_muted:{id}")))
            .expect("a late mute");
        assert!(late.held && late.name == "“Gain”");
        assert!(late.refusal(false).contains("so audio was not started."));
        assert!(!s.editor.has_path() && !s.session.changed);
        assert!(removals(&s).is_empty(), "it would be refused again");

        // The user wants the dry signal after all.
        s.connect(&from, &to);
        mute(&mut s, &id);
        assert!(s.editor.has_path() && removals(&s).is_empty());
    }

    // The board knew about this mute when it closed the route.
    let (mut s, id) = live();
    mute(&mut s, &id);
    stopped(&mut s);
    s.editor.select(&id, false);
    s.editor.remove_selection().unwrap();
    assert!(!s.editor.has_path() && removals(&s).is_empty());
}

#[test]
fn a_start_after_an_interrupted_apply_covers_what_the_engine_may_have() {
    for commit in [Commit::Current, Commit::Channels, Commit::Document(None)] {
        for (applied, stops_first) in [(false, false), (false, true), (true, true)] {
            let (mut s, id) = removing();
            let (next, other) = with_effect(&s);
            s.session.pending = true;
            s.session.status = Status::Stopping;
            if stops_first {
                stopped(&mut s);
            }
            s.session.park_interrupted(next, applied);
            interrupted(&mut s, &commit);
            if !stops_first {
                report(&mut s, "Stopped");
            }
            assert!(!s.running() && s.session.committed.is_none());

            // The board has neither of them now.
            let mut expected = match commit {
                Commit::Document(_) => vec![],
                _ if applied => vec![other],
                _ => vec![id, other],
            };
            expected.sort_unstable();
            assert_eq!(removals(&s), expected);
        }
    }
}

#[test]
fn interrupted_starts_cannot_pile_up() {
    let limit = crate::graph_policy::NATIVE_GRAPH_NODE_LIMIT as usize;
    for muted in [false, true] {
        let (mut s, _) = live();
        stopped(&mut s);
        let mut last = None;
        for _ in 0..=limit {
            if s.session.removals(&s.editor.graph).is_none() {
                break;
            }
            let (mut next, id) = with_effect(&s);
            next.node_mut(&id).unwrap().muted = muted;
            s.session.park_interrupted(next.clone(), false);
            let kept = s.session.parked.len();
            s.session.park_interrupted(next.clone(), false);
            assert_eq!(s.session.parked.len(), kept, "nothing new in it");
            last = Some(next);
        }
        assert!(s.session.removals(&s.editor.graph).is_none());
        assert!(s.session.parked.len() <= limit + 1);
        // Settings are not kept with them.
        let settings = |g: &Graph| g.nodes.iter().any(|n| n.metadata("state").is_some());
        assert!(settings(last.as_ref().unwrap()));
        assert!(!s.session.parked.iter().any(settings));

        // Nothing is left out of the list without a word.
        let device = s.settings.audio_device.clone().unwrap();
        let caps = s.session.caps.clone().unwrap();
        s.apply(device, caps, true);
        assert!(!reached_the_engine(&s) && !s.session.pending);
        assert!(s.error && s.message.contains("restart PatchTray"));

        // One that the engine has taken for certain ends the doubt.
        s.session.park_interrupted(last.unwrap(), true);
        assert_eq!(s.session.parked.len(), 1);
        assert!(s.session.removals(&s.editor.graph).is_some());
    }
}
