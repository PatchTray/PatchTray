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
    let mut rt = app.headless_runtime(size, Env::new(true, 1.));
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
