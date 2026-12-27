//! Enabling or disabling another endpoint on an interface can turn a matched
//! pair into an independent route, or back. Both endpoint IDs stay the same,
//! so a saved or open route has to stay the same as well.
use super::*;
use crate::{
    audio_config::{DeviceAffinity, DeviceBinding, LatencyProfile},
    devices::fixture::{caps, independent, pair},
    engine::Event,
    state::DeviceCatalogCache,
};
use serde_json::json;
#[cfg(feature = "inspection")]
mod levels;

const LAYOUT: &str = "test-layout";

fn groupings() -> [DeviceDescriptor; 2] {
    let paired = pair("Microphone", "Headphones");
    let separate = independent(&paired);
    [paired, separate]
}

/// As after one successful session with a saved preset.
fn confirmed(row: &DeviceDescriptor) -> State {
    let mut s = State {
        ready: true,
        first_catalog: false,
        ..State::default()
    };
    s.picker.set_catalog(
        DeviceCatalogCache {
            revision: 1,
            descriptors: vec![row.clone()],
        },
        None,
    );
    s.picker.choose(&row.catalog_id);
    assert!(s.picker.accept(caps(row)));
    s.sync_graph();
    s.set_device(false);
    s.clear_notice();
    s.files.current = Some("Meeting".into());
    s.session.input_gain = -12.;
    s.session.output_gain = -30.;
    let device = s.settings.audio_device.clone().unwrap();
    assert!(s.remember_route(&device));
    s
}

/// A new catalog, then the probe of the selected row if there is one.
fn scan(s: &mut State, rows: &[&DeviceDescriptor], layout: &str) {
    let revision = s.picker.catalog.revision + 1;
    assert!(s.ingest(Event {
        channel: "audio-device-catalog",
        data: json!({"revision": revision, "descriptors": rows}),
    }));
    let Some(row) = s.picker.device().cloned() else {
        return;
    };
    let mut probe = caps(&row);
    probe.capability_revision = revision;
    probe.layout_fingerprint = layout.into();
    assert!(s.ingest(Event {
        channel: "audio-device-capabilities",
        data: serde_json::to_value(probe).unwrap(),
    }));
}

/// There is no engine in these tests. Getting this far means that neither the
/// channels nor a first start at a low level had to be reviewed.
fn reached_the_engine(s: &State) -> bool {
    s.dialog == Dialog::None && s.message.contains("unavailable in this view")
}

#[test]
fn a_regrouped_route_starts_at_its_own_levels_without_a_review() {
    let [paired, separate] = groupings();
    let other = pair("Line", "Speakers");
    for (before, now) in [(&paired, &separate), (&separate, &paired)] {
        let mut s = confirmed(before);
        let saved = s.settings.audio_device.clone().unwrap();
        s.session.input_gain = 0.;
        s.session.output_gain = 0.;
        scan(&mut s, &[&other, now], LAYOUT);
        assert!(s.picker.error.is_none());
        assert_eq!(s.picker.device(), Some(now));
        assert!(s.present(&saved) && s.can_resume());
        let device = s.picker.config().unwrap();
        assert_eq!(device.container_id, now.container_id);
        assert_eq!(s.levels_for(&saved), Some((-12., -30.)));
        assert_eq!(s.levels_for(&device), Some((-12., -30.)));
        s.restore_gains();
        assert_eq!((s.session.input_gain, s.session.output_gain), (-12., -30.));
        s.toggle_audio();
        assert!(reached_the_engine(&s), "{:?}: {}", s.dialog, s.message);
        assert!(!s.waiting_to_start());
        // The new grouping is saved only after the engine has opened it.
        assert_eq!(s.settings.audio_device, Some(saved));
        assert!(!s.remember_route(&device));
        assert!(s.settings.preferences.native.recent_routes.is_empty());
    }
}

#[test]
fn a_regrouped_route_with_different_channels_is_reviewed() {
    let [paired, separate] = groupings();
    for (before, now) in [(&paired, &separate), (&separate, &paired)] {
        let mut s = confirmed(before);
        scan(&mut s, &[now], "moved");
        s.toggle_audio();
        assert_eq!(s.dialog, Dialog::Devices);
        assert!(s.picker.error.as_ref().unwrap().contains("Channel"));
        assert!(!s.running() && !s.waiting_to_start());
        let device = s.picker.config().unwrap();
        assert!(!s.confirmed(&device));
        s.set_device(true);
        assert!(matches!(s.dialog, Dialog::MatchChannels | Dialog::Start));
    }
}

#[test]
fn other_endpoints_with_the_same_labels_and_group_inherit_nothing() {
    let [paired, separate] = groupings();
    let mut output = pair("Microphone", "Headphones 2");
    output.container_id = paired.container_id.clone();
    output.catalog_id = crate::audio_config::descriptor_catalog_id(&output);
    let input = independent(&pair("Microphone 2", "Headphones"));
    for (before, mut other) in [(&paired, output), (&separate, input)] {
        other.display_name = before.display_name.clone();
        other.input_endpoint_name = before.input_endpoint_name.clone();
        other.output_endpoint_name = before.output_endpoint_name.clone();
        let mut s = confirmed(before);
        let saved = s.settings.audio_device.clone().unwrap();
        scan(&mut s, &[&other], LAYOUT);
        assert!(!s.present(&saved) && s.picker.device().is_none());
        s.toggle_audio();
        assert_eq!(s.dialog, Dialog::Devices);
        assert!(s.picker.error.is_some());
        s.picker.choose(&other.catalog_id);
        let mut probe = caps(&other);
        probe.capability_revision = 2;
        assert!(s.picker.accept(probe));
        let device = s.picker.config().unwrap();
        assert!(s.levels_for(&device).is_none());
        s.set_device(true);
        assert!(matches!(s.dialog, Dialog::MatchChannels | Dialog::Start));
    }
}

#[test]
fn a_regrouped_live_route_keeps_its_stream_and_still_takes_edits() {
    let [paired, separate] = groupings();
    for (before, now) in [(&paired, &separate), (&separate, &paired)] {
        let mut s = confirmed(before);
        let open = s.settings.audio_device.clone().unwrap();
        s.session.device = Some(open.clone());
        s.session.committed = Some(s.editor.graph.clone());
        s.session.running = true;
        s.session.status = Status::Live;
        scan(&mut s, &[now], LAYOUT);
        assert_eq!(s.session.device.as_ref(), Some(&open));
        assert_eq!(s.settings.audio_device.as_ref(), Some(&open));
        let probe = s.session.caps.as_ref().unwrap();
        assert_eq!(probe.catalog_id, now.catalog_id);
        assert_eq!(probe.capability_revision, 2);

        s.update_live();
        assert!(!s.session.deferred_edit && !s.session.changed);
        assert!(reached_the_engine(&s), "{:?}: {}", s.dialog, s.message);
        assert_eq!(s.session.device.as_ref(), Some(&open));

        // Applying the picker is the explicit switch. The faders stay put.
        s.session.output_gain = -20.;
        s.remember_gain();
        let next = s.picker.config().unwrap();
        assert!(!audio::same_stream(Some(&open), &next));
        assert_eq!(s.levels_for(&next), Some((-12., -20.)));
        assert_eq!(s.prepare_switch(&next), Ok(None));
    }
}

#[test]
fn losing_the_extra_buffering_is_reviewed_first() {
    let [paired, separate] = groupings();
    for (now, reviewed) in [(&paired, true), (&separate, false)] {
        let mut s = confirmed(&separate);
        s.settings.audio_device.as_mut().unwrap().latency_profile = Some(LatencyProfile::Safe);
        scan(&mut s, &[now], LAYOUT);
        s.toggle_audio();
        assert_eq!(reached_the_engine(&s), !reviewed);
        if reviewed {
            assert_eq!(s.dialog, Dialog::Devices);
            let reason = s.picker.error.as_ref().unwrap();
            assert!(reason.contains("extra buffering"), "{reason}");
            assert!(!s.waiting_to_start());
        }
    }
}

#[test]
fn a_regrouping_during_confirmation_returns_to_the_same_selection() {
    let [paired, separate] = groupings();
    for (before, now) in [(&paired, &separate), (&separate, &paired)] {
        let mut s = confirmed(before);
        s.settings.preferences.native.confirmed_route.clear();
        s.set_device(true);
        assert_eq!(s.dialog, Dialog::Start);
        scan(&mut s, &[now], LAYOUT);
        assert_eq!(s.dialog, Dialog::Devices);
        assert!(s.session.start.is_none() && !s.session.pending);
        assert_eq!(s.picker.device(), Some(now));
        s.set_device(true);
        assert_eq!(s.dialog, Dialog::Start);
        let request = s.session.start.as_ref().unwrap();
        assert_eq!(request.device.container_id, now.container_id);
        assert_eq!(request.caps.catalog_id, now.catalog_id);
    }
}

#[test]
fn catalog_ids_from_older_settings_survive_a_regrouping() {
    let [paired, separate] = groupings();
    let other = pair("Microphone", "Speakers");
    let other_separate = independent(&other);
    for (before, now) in [(&paired, &separate), (&separate, &paired)] {
        let mut s = confirmed(before);
        let device = s.settings.audio_device.clone().unwrap();
        let p = &mut s.settings.preferences.native;
        p.confirmed_route = controls::session_catalog_id(&device);
        p.confirmed_layout.clear();
        // The same endpoints were remembered once for each grouping.
        p.recent_routes = [(&other, -50), (&other_separate, -10)]
            .into_iter()
            .map(|(row, gain)| RememberedRoute {
                id: row.catalog_id.clone(),
                layout: LAYOUT.into(),
                input_gain_tenths: gain,
                output_gain_tenths: gain,
            })
            .collect();
        scan(&mut s, &[before, &other], LAYOUT);
        assert_eq!(s.settings.preferences.native.recent_routes.len(), 1);
        scan(&mut s, &[now, &other_separate], LAYOUT);
        assert!(s.can_resume());
        assert_eq!(s.levels_for(&device), Some((-12., -30.)));
        assert_eq!(
            s.levels_for(&s.picker.config().unwrap()),
            Some((-12., -30.))
        );
        s.picker.choose(&other_separate.catalog_id);
        let mut probe = caps(&other_separate);
        probe.capability_revision = 3;
        assert!(s.picker.accept(probe));
        assert_eq!(s.levels_for(&s.picker.config().unwrap()), Some((-5., -5.)));
    }
}

#[test]
fn a_preset_from_before_the_regrouping_keeps_its_channels() {
    let [paired, separate] = groupings();
    for (before, now) in [(&paired, &separate), (&separate, &paired)] {
        let mut s = confirmed(before);
        let saved = s.settings.audio_device.clone().unwrap();
        scan(&mut s, &[now], LAYOUT);
        let device = s.picker.config().unwrap();
        let mut probe = s.picker.caps.clone().unwrap();
        // Any real change of device has to ask about a loopback channel.
        probe.input_channel_names[0] = "Loopback 1".into();
        let mut affinity = DeviceAffinity {
            backend: saved.backend,
            juce_type_name: saved.juce_type_name.clone(),
            input_endpoint_id: saved.input_endpoint_id.clone(),
            output_endpoint_id: saved.output_endpoint_id.clone(),
            container_id: saved.container_id.clone(),
            input_endpoint_name: saved.input_endpoint_name.clone(),
            output_endpoint_name: saved.output_endpoint_name.clone(),
            layout_fingerprint: saved.last_layout_fingerprint.clone(),
        };
        let mut graph = s.editor.graph.clone();
        graph.set_metadata("device_affinity", serde_json::to_value(&affinity).ok());
        assert!(s.channel_plan(&graph, &device, &probe, true).is_empty());
        // The live stream still has its original container.
        assert!(s.channel_plan(&graph, &saved, &probe, true).is_empty());
        affinity.output_endpoint_id = Some("Speakers".into());
        graph.set_metadata("device_affinity", serde_json::to_value(&affinity).ok());
        assert!(!s.channel_plan(&graph, &device, &probe, true).is_empty());
    }
}

#[test]
fn a_preset_for_other_channels_opens_on_a_regrouped_live_route() {
    let [paired, separate] = groupings();
    let other = pair("Microphone", "Speakers");
    for (before, now) in [(&paired, &separate), (&separate, &paired)] {
        let mut s = confirmed(before);
        let open = s.settings.audio_device.clone().unwrap();
        s.session.device = Some(open.clone());
        s.session.running = true;
        s.session.status = Status::Live;
        scan(&mut s, &[now, &other], LAYOUT);
        let current = s.editor.graph.clone();
        let mut incoming = Graph::starter(2, 2);
        incoming.node_mut("device-output-1").unwrap().binding = Some(DeviceBinding::stereo([2, 3]));
        s.switch_document(incoming, Some("Stream".into()));
        assert_eq!(s.dialog, Dialog::MatchChannels);
        let request = s.session.start.clone().unwrap();
        assert_eq!(request.device, open);
        assert_eq!(request.caps.catalog_id, now.catalog_id);
        s.confirm_channels();
        // There is no engine here, so this is as far as the preset can get.
        assert!(
            s.message.contains("unavailable in this view"),
            "{}",
            s.message
        );
        assert_eq!(s.session.device.as_ref(), Some(&open));
        assert_eq!(s.editor.graph, current);
        assert_eq!(s.files.current.as_deref(), Some("Meeting"));

        // An old probe, or one of other endpoints, still has to be repeated.
        let mut old_probe = request.clone();
        old_probe.caps.capability_revision -= 1;
        let mut other_probe = request.clone();
        other_probe.caps.catalog_id = other.catalog_id.clone();
        let mut other_output = request;
        other_output.device.output_endpoint_id = other.output_endpoint_id.clone();
        for refused in [old_probe, other_probe, other_output] {
            s.message.clear();
            s.finish_route(refused, false);
            assert!(
                s.message.contains("available devices changed"),
                "{}",
                s.message
            );
        }
    }
}
