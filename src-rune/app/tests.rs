//! Run the session state machine without acquiring an endpoint or starting
//! the real tray. Late probe replies and disconnects can be injected in order.
use super::{audio::live_apply_tests::live, *};
use crate::{
    devices::fixture::{caps, pair},
    engine::Event,
    shell::fixture::{hidden, Call, FakeApp},
    state::DeviceCatalogCache,
};
use serde_json::json;

mod safety;

fn draft() -> State {
    let mut s = State {
        ready: true,
        ..State::default()
    };
    let a = pair("USB microphone", "Headphones");
    let b = pair("USB microphone", "Virtual cable");
    s.picker.set_catalog(
        DeviceCatalogCache {
            revision: 1,
            descriptors: vec![a.clone(), b],
        },
        None,
    );
    s.picker.choose(&a.catalog_id);
    assert!(s.picker.accept(caps(&a)));
    s.sync_graph();
    s.open(Dialog::Devices);
    s
}
fn selected() -> State {
    let mut s = draft();
    s.set_device(false);
    s.clear_notice();
    s
}
#[test]
fn a_pristine_starter_follows_the_layout_but_an_edit_or_a_preset_never_does() {
    let mut s = selected();
    s.picker.caps.as_mut().unwrap().output_channel_names.pop();
    s.adapt_starter();
    assert_eq!(s.editor.graph, Graph::starter(2, 1));
    assert!(!s.editor.can_undo() && !s.editor.dirty);
    s.picker
        .caps
        .as_mut()
        .unwrap()
        .output_channel_names
        .push("Right".into());
    s.adapt_starter();
    assert_eq!(s.editor.graph, Graph::starter(2, 2));
    let mut custom = s.editor.graph.clone();
    custom.nodes[0].name = "Stage microphone".into();
    s.editor.commit(custom.clone(), false);
    s.picker.caps.as_mut().unwrap().output_channel_names.pop();
    s.adapt_starter();
    assert_eq!(s.editor.graph, custom);
    let mut saved = configured();
    saved
        .picker
        .caps
        .as_mut()
        .unwrap()
        .output_channel_names
        .pop();
    saved.adapt_starter();
    assert_eq!(saved.editor.graph, Graph::starter(2, 2));
}
#[test]
fn duplicate_usb_labels_remain_distinguishable() {
    let mut a = pair("mic", "output-123456");
    let mut b = pair("mic", "output-654321");
    a.output_endpoint_name = Some("USB headset".into());
    b.output_endpoint_name = a.output_endpoint_name.clone();
    let choices = vec![&a, &b];
    assert_ne!(
        crate::devices::endpoint_label(&a, &choices, false),
        crate::devices::endpoint_label(&b, &choices, false)
    );
    assert_eq!(
        crate::devices::endpoint_label(&a, &[&a], false),
        "USB headset"
    );
}
fn configured() -> State {
    let mut s = selected();
    s.files.current = Some("Meeting".into());
    let device = s.settings.audio_device.as_ref().unwrap();
    s.settings.preferences.native.confirmed_route = controls::session_catalog_id(device);
    s
}

#[test]
fn saved_route_is_not_consent_and_switching_live_never_increases_gain() {
    let mut s = selected();
    s.session.input_gain = -47.;
    s.session.output_gain = -50.;
    s.toggle_audio();
    assert_eq!(s.dialog, Dialog::Start);
    assert_eq!(s.initial_levels(), (-47., -50.));
    assert!(!s.can_resume());
    s.cancel_dialog();
    s.session.input_gain = 10.;
    s.session.output_gain = 6.;
    assert_eq!(s.initial_levels(), (0., -24.));
}
#[test]
fn cancelling_device_draft_restores_the_confirmed_endpoint() {
    let mut s = configured();
    s.open(Dialog::Devices);
    let second = s.picker.catalog.descriptors[1].catalog_id.clone();
    s.choose_device(&second);
    s.set_device(true);
    assert_eq!(s.dialog, Dialog::Start);
    assert_eq!(s.session.start.as_ref().unwrap().caps.catalog_id, second);
    s.cancel_dialog();
    assert_eq!(s.dialog, Dialog::Devices);
    assert_eq!(s.picker.selected.as_ref(), Some(&second));
    s.cancel_dialog();
    assert_eq!(s.dialog, Dialog::None);
    assert_eq!(s.picker.config(), s.settings.audio_device);
}
#[test]
fn a_new_catalog_cannot_redirect_the_open_confirmation() {
    let mut s = selected();
    let a = s.picker.catalog.descriptors[0].clone();
    let second = s.picker.catalog.descriptors[1].catalog_id.clone();
    s.open(Dialog::Devices);
    s.choose_device(&second);
    s.set_device(true);
    assert_eq!(s.dialog, Dialog::Start);
    let mut old = caps(&a);
    s.picker.scanning = true;
    assert!(!s.picker.accept(old.clone()));
    s.ingest(Event {
        channel: "audio-device-catalog",
        data: json!({"revision":2,"descriptors":[a]}),
    });
    assert_eq!(s.dialog, Dialog::Devices);
    assert!(s.session.start.is_none() && s.picker.config().is_none());
    s.confirm_start();
    assert!(!s.running() && !s.busy());
    s.picker.choose(&a.catalog_id);
    assert!(!s.picker.accept(old.clone()));
    old.capability_revision = 2;
    assert!(s.picker.accept(old));
}
#[test]
fn a_late_driver_error_does_not_fail_a_newer_choice() {
    let mut s = draft();
    s.picker.probing = true;
    for (i, accepted) in [(1, false), (0, true)] {
        let id = &s.picker.catalog.descriptors[i].catalog_id;
        let event = Event {
            channel: "audio-device-probe-error",
            data: json!({"catalog_id":id,"capability_revision":1,"error":"device_not_found"}),
        };
        assert_eq!(s.ingest(event), accepted);
        assert_eq!(s.picker.probing, !accepted);
    }
    assert!(s.picker.error.as_ref().unwrap().contains("Reconnect"));
    assert!(s.picker.config().is_none());
}
#[test]
fn a_lost_driver_stays_armed_until_stopped_and_cannot_be_overwritten() {
    let mut s = configured();
    let saved = s.settings.audio_device.clone();
    s.session.status = Status::Lost;
    s.session.device = saved.clone();
    let second = s.picker.catalog.descriptors[1].catalog_id.clone();
    s.open(Dialog::Devices);
    s.choose_device(&second);
    for start in [false, true] {
        s.set_device(start);
    }
    assert_eq!(s.settings.audio_device, saved);
    assert_eq!(s.session.status, Status::Lost);
    s.close_window(true);
    assert_eq!(s.dialog, Dialog::Quit);
}
#[test]
fn a_disconnect_during_apply_is_replayed_after_the_result() {
    let mut s = configured();
    s.session.device = s.settings.audio_device.clone();
    s.session.pending = true;
    s.session.status = Status::Applying;
    let event = json!({"status":"Disconnected","error_message":"Reconnect the headset."});
    s.device_state(&event);
    assert_eq!(s.session.status, Status::Applying);
    let saved = s.session.pending_state.take().unwrap();
    assert_eq!(event, saved);
    s.session.pending = false;
    s.session.running = true;
    s.session.status = Status::Live;
    s.device_state(&saved);
    assert_eq!(s.session.status, Status::Lost);
    assert!(!s.running());
    s.update_live();
    assert!(s.session.changed);
}
#[test]
fn save_first_cannot_leave_a_quit_or_switch_armed_on_failure() {
    let mut s = selected();
    s.files.current = Some("Edited".into());
    for dialog in [Dialog::Quit, Dialog::Discard] {
        s.dialog = dialog;
        s.session.changed = true;
        s.save_and_continue();
        assert!(s.files.after_save.is_none() && s.error && !s.files.pending);
    }
}
#[test]
fn a_new_patch_is_a_preset_of_its_own_and_replacing_another_requires_consent() {
    let mut s = selected();
    let name = "Show".to_string();
    s.settings.active_preset = name.clone();
    s.files.current = Some(name.clone());
    s.files.presets = vec![name.clone()];
    s.settings.preferences.native.resume_audio = true;
    s.request_document(None);
    assert!(s.files.current.is_none());
    assert_eq!(s.settings.active_preset, name);
    assert!(s.settings.preferences.native.resume_audio);
    assert!(s.settings.preferences.native.resume_needs_preset);
    assert!(!s.can_resume());
    s.save();
    assert_eq!(s.dialog, Dialog::Save);
    assert_eq!(s.files.name.text, "");
    s.save_as(name.clone(), false);
    assert_eq!(s.dialog, Dialog::Overwrite);
    assert!(!s.files.pending);
    // Any other name makes a preset next to it, without a question.
    s.cancel_dialog();
    s.save();
    s.save_as("Second show".into(), false);
    assert_eq!(s.dialog, Dialog::Save);
    let asked = Some(("Second show".into(), Overwrite::Never));
    assert_eq!(State::asked_to_write(), asked);
}
#[test]
fn a_cleared_patch_has_no_cable_and_a_new_one_starts_with_one() {
    use crate::shortcuts::Command;
    let blank = |s: &State| {
        let kinds: Vec<_> = s.editor.graph.nodes.iter().map(|n| n.kind).collect();
        assert_eq!(kinds, [Kind::Input, Kind::Output]);
        assert!(!s.editor.dirty && s.files.current.is_none());
        s.editor.graph.connections.len()
    };
    let mut s = configured();
    s.command(Command::ClearGraph);
    assert_eq!(blank(&s), 0);
    assert!(!s.error && s.message.contains("No input is connected"));
    s.command(Command::New);
    assert_eq!(blank(&s), 1);
    assert!(!s.error && s.message.contains("edit the cable"));

    // Also when the question about unsaved changes comes in between. The answer is
    // about what was asked for last.
    let edited = || {
        let mut s = selected();
        let mut graph = s.editor.graph.clone();
        graph.insert_plugin("C:/Fx/EQ.vst3", "EQ", None).unwrap();
        s.editor.commit(graph, true);
        s
    };
    for (first, last, cables) in [
        (Command::New, Command::ClearGraph, 0),
        (Command::ClearGraph, Command::New, 1),
    ] {
        let mut s = edited();
        s.command(first);
        assert_eq!(s.dialog, Dialog::Discard);
        s.cancel_dialog();
        s.command(last);
        assert_eq!(s.dialog, Dialog::Discard);
        assert_eq!(s.editor.graph.nodes.len(), 3);
        s.replace_document(s.after_discard.clone());
        assert_eq!(blank(&s), cables);
    }

    // One that comes too early changes nothing about the question that is open.
    let mut s = edited();
    s.command(Command::ClearGraph);
    s.files.pending = true;
    s.request_document(None);
    s.files.pending = false;
    s.replace_document(None);
    assert_eq!(blank(&s), 0);
}
#[test]
fn reported_latency_includes_effects_and_gain_is_bounded() {
    let mut s = configured();
    s.session.latency = Some(9.);
    s.session.rate = 48000;
    s.ingest(Event {
        channel: "engine-event",
        data: json!({"kind":9,"code":480,"message":""}),
    });
    assert_eq!(s.session.total_latency(), Some(19.));
    // What each effect adds to that, for its card.
    let report = json!({"plugins":[
        {"node_id":"fx","latency_samples":480}, {"node_id":"eq","latency_samples":0}, {}
    ]});
    s.ingest(Event {
        channel: "engine-event",
        data: json!({"kind":9,"code":480,"message":report.to_string()}),
    });
    assert_eq!(s.session.latencies.get("fx"), Some(&480));
    assert_eq!(s.session.latencies.len(), 2);
    s.gain(false, -1.);
    s.gain(false, f64::NAN);
    assert_eq!(s.session.output_gain, -1.);
    assert_eq!(s.settings.preferences.native.output_gain_tenths, -10);
    s.gain(true, 100.);
    s.gain(false, -200.);
    assert_eq!((s.session.input_gain, s.session.output_gain), (12., -60.));
    s.settings.preferences.native.input_gain_tenths = -256;
    s.restore_gains();
    assert_eq!(s.session.input_gain, -25.6);
}
#[test]
fn dismissed_errors_do_not_hide_new_setup_messages_and_manual_actions_cancel_resume() {
    let mut s = configured();
    assert!(s.can_resume());
    s.settings.preferences.native.resume_audio = true;
    s.queue_start(true);
    s.fail("Old error");
    s.open(Dialog::Preferences);
    assert!(!s.error && !s.waiting_to_start());
    s.cancel_dialog();
    assert_eq!(s.dialog, Dialog::None);
}

#[test]
fn eight_successful_routes_keep_separate_levels_and_forget_replaced_layouts() {
    let mut s = configured();
    let mut device = s.settings.audio_device.clone().unwrap();
    let mut saved = Vec::new();
    for n in 0..10 {
        device.output_endpoint_id = Some(format!("usb-{n}"));
        s.session.input_gain = -(n as f64);
        s.session.output_gain = -20. - n as f64;
        assert!(s.remember_route(&device));
        saved.push(device.clone());
    }
    assert_eq!(s.settings.preferences.native.recent_routes.len(), 7);
    assert!(s.levels_for(&saved[0]).is_none());
    assert!(s.levels_for(&saved[1]).is_none());
    for (n, route) in saved.iter().enumerate().skip(2) {
        assert_eq!(s.levels_for(route), Some((-(n as f64), -20. - n as f64)));
    }
    // A different device with an identical display name cannot inherit gain.
    device.output_endpoint_id = Some("brand new headset".into());
    assert!(!s.confirmed(&device));
    device = saved[3].clone();
    device.last_layout_fingerprint = Some("left-right-reversed".into());
    assert!(!s.confirmed(&device));
    s.remember_route(&device);
    assert!(!s.confirmed(&saved[3]));
    assert!(s.confirmed(&device));
}

#[test]
fn a_handoff_cannot_raise_either_gain_until_the_old_device_closes() {
    let mut s = selected();
    let first = s.settings.audio_device.clone().unwrap();
    s.session.input_gain = 6.;
    s.session.output_gain = -42.;
    s.remember_route(&first);
    let mut second = first.clone();
    second.output_endpoint_id = Some("second".into());
    s.session.input_gain = -5.;
    s.session.output_gain = -3.;
    s.remember_route(&second);
    s.settings.audio_device = Some(second.clone());
    s.session.status = Status::Live;
    s.session.running = true;
    s.session.device = Some(second);
    let after = s.prepare_switch(&first).unwrap();
    assert_eq!((s.session.input_gain, s.session.output_gain), (-5., -42.));
    assert_eq!(after, Some((6., -42.)));
    s.undo_start_gain();
    // The old route plays on, so its levels climb back.
    assert_eq!((s.session.input_gain, s.session.output_gain), (-5., -42.));
    assert_eq!(s.levels_set(), (-5., -3.));
    s.session.running = false;
    s.session.status = Status::Stopped;
    assert_eq!(s.prepare_switch(&first), Ok(None));
    assert_eq!((s.session.input_gain, s.session.output_gain), (6., -42.));
}

#[test]
fn the_saved_start_is_bound_to_its_original_preset_device_and_graph() {
    for case in 0..6 {
        let mut s = configured();
        s.settings.preferences.native.resume_audio = true;
        s.picker.scanning = true;
        s.queue_start(true);
        assert!(!s.advance_start(Instant::now()) && s.waiting_to_start());
        match case {
            0 => s.files.current = Some("Different".into()),
            1 => s.editor.revision += 1,
            2 => {
                s.settings.audio_device.as_mut().unwrap().output_endpoint_id = Some("other".into())
            }
            3 => s.settings.preferences.native.resume_audio = false,
            4 => s.toggle_audio(),
            _ => s.open(Dialog::Preferences),
        }
        s.picker.scanning = false;
        s.advance_start(Instant::now());
        assert!(!s.waiting_to_start() && !s.session.pending && !s.running() && !s.error);
    }
}

/// Windows can end a session while a live patch has unsaved changes. The next launch then
/// goes on with that patch.
#[test]
fn only_a_patch_that_was_put_back_starts_by_itself_with_unsaved_changes() {
    for put_back in [true, false] {
        let mut s = configured();
        s.settings.preferences.native.resume_audio = true;
        s.picker.scanning = true;
        if put_back {
            let patch = s.editor.graph.clone();
            s.editor.load_unsaved(patch.clone(), patch);
        }
        s.queue_start(true);
        s.editor.touch_plugin();
        assert!(s.editor.dirty);
        s.picker.scanning = false;
        s.advance_start(Instant::now());
        // It reached the native submit.
        let submitted = s.message.contains("unavailable in this view");
        assert_eq!(submitted, put_back, "{}", s.message);
        assert!(!s.waiting_to_start() && s.dialog == Dialog::None);
    }
}

/// Two presses ask for it twice, and the first start can still wait for its driver
/// when the second answer comes.
#[test]
fn a_plugin_that_is_unblocked_twice_starts_the_audio_once() {
    let mut s = configured();
    s.picker.scanning = true;
    let (ticket, revision) = (s.session.generation, s.editor.revision);
    for answer in 1..=2 {
        s.retry_unblocked("C:/VST3/Gate.vst3", ticket, revision);
        assert!(s.waiting_to_start(), "answer {answer}: {}", s.message);
    }
}

/// Nothing can start while the device is gone, and the answer says what happens
/// instead. The recovery goes on, also if the patch has been edited meanwhile.
#[test]
fn a_plugin_that_is_unblocked_without_the_device_says_when_it_loads() {
    for (looks, edited) in [(true, false), (true, true), (false, false), (false, true)] {
        let mut s = configured();
        s.session.status = Status::Lost;
        let mut device = s.settings.audio_device.clone().unwrap();
        device.auto_reconnect = looks;
        s.session.device = Some(device);
        let (ticket, revision) = (s.session.generation, s.editor.revision);
        s.editor.revision += u64::from(edited);
        s.retry_unblocked("C:/VST3/Gate.vst3", ticket, revision);
        let says = if looks {
            "Plug-in unblocked. It loads when the audio device is back.".into()
        } else {
            format!("Plug-in unblocked. {RECONNECT_OFF}")
        };
        assert_eq!((s.message.as_str(), s.error), (says.as_str(), false));
        assert_eq!(s.session.status, Status::Lost, "looks {looks}");
        assert!(!s.waiting_to_start() && !s.session.pending && !s.running());
        assert_eq!(s.dialog, Dialog::None);
    }
}

#[test]
fn automatic_start_requires_review_on_stale_layouts_but_allows_usb_time_to_appear() {
    for case in 0..4 {
        let mut s = configured();
        s.settings.preferences.native.resume_audio = true;
        s.queue_start(true);
        let mut now = Instant::now();
        match case {
            0 => s.session.caps.as_mut().unwrap().layout_fingerprint = "moved".into(),
            1 => s.picker.catalog.descriptors.clear(),
            2 => {
                s.picker.scanning = true;
                now += Duration::from_secs(46);
            }
            _ => s.picker.error = Some("Saved rate changed.".into()),
        }
        assert!(s.advance_start(now));
        if case == 1 {
            assert!(s.waiting_to_start() && !s.running() && !s.error);
            assert!(!s.advance_start(now + Duration::from_millis(500)));
            assert!(s.advance_start(now + Duration::from_secs(46)));
            assert!(s.error && !s.waiting_to_start() && !s.running());
            continue;
        }
        assert!(!s.waiting_to_start() && !s.running());
        match case {
            0 => assert!(s.picker.error.unwrap().contains("Channel")),
            2 => assert!(s.error && s.message.contains("time")),
            _ => assert_eq!(s.picker.error.as_deref(), Some("Saved rate changed.")),
        }
    }
}

#[test]
fn pressing_start_on_a_saved_asio_device_checks_the_driver_and_continues_to_consent() {
    use crate::audio_config::{asio_catalog_id, DeviceBackend};
    let mut s = selected();
    let mut row = s.picker.catalog.descriptors[0].clone();
    row.backend = DeviceBackend::Asio;
    row.juce_type_name = row.backend.juce_type_name().into();
    row.display_name = "Test ASIO".into();
    row.catalog_id = asio_catalog_id(&row.display_name);
    row.input_endpoint_id = None;
    row.output_endpoint_id = None;
    row.container_id = None;
    s.picker.set_catalog(
        DeviceCatalogCache {
            revision: 1,
            descriptors: vec![row.clone()],
        },
        None,
    );
    s.picker.set_mode(DeviceBackend::Asio);
    s.picker.choose(&row.catalog_id);
    s.picker.accept(caps(&row));
    s.settings.audio_device = s.picker.config();
    assert!(s.settings.audio_device.is_some());
    s.session.caps = None;
    s.picker.caps = None;
    s.toggle_audio();
    assert_eq!(s.dialog, Dialog::Start);
    assert_eq!(
        s.session.start.as_ref().unwrap().device.backend,
        DeviceBackend::Asio
    );
    assert!(!s.waiting_to_start());
    assert!(s.session.caps.is_some());
    s.cancel_dialog();
    s.files.current = Some("Meeting".into());
    let device = s.settings.audio_device.clone().unwrap();
    s.remember_route(&device);
    assert!(s.can_resume());
    s.settings.preferences.native.resume_needs_start = true;
    assert!(!s.can_resume());
}

#[test]
fn an_offline_device_format_is_repaired_only_for_startup_and_saved_after_success() {
    use crate::audio_config::{DeviceBackend, VmProfile};
    let mut s = selected();
    let mut config = s.settings.audio_device.clone().unwrap();
    let mut caps = s.session.caps.clone().unwrap();
    config.sample_rate_hz = Some(88200);
    config.buffer_size_samples = Some(768);
    config.backend = DeviceBackend::WasapiExclusive;
    caps.catalog_id = controls::session_catalog_id(&config);
    let saved = s.settings.audio_device.clone();
    assert_eq!(s.launch_format(config.clone(), &caps), config);
    s.session.startup_format = true;
    let new = s.launch_format(config.clone(), &caps);
    assert_eq!(new.sample_rate_hz, Some(48000));
    assert_eq!(new.buffer_size_samples, Some(256));
    s.settings.preferences.match_device_sample_rate_on_startup = false;
    assert_eq!(
        s.launch_format(config.clone(), &caps).sample_rate_hz,
        Some(88200)
    );
    s.settings.preferences.match_device_sample_rate_on_startup = true;
    assert!(s.ingest(Event {
        channel: "voicemeeter-observation",
        data: json!({
            "status": "connected", "voicemeeter_type": 2, "option_sample_rate_hz": 48000,
            "a1_device_name": null, "a1_sample_rate_hz": 44100,
            "patch_insert": vec![false; 22], "observation_generation": 1
        })
    }));
    assert_eq!(
        s.launch_format(config.clone(), &caps).sample_rate_hz,
        Some(48000)
    );
    caps.vm_profile = Some(VmProfile::BananaInsert);
    assert_eq!(s.launch_format(config, &caps).sample_rate_hz, Some(44100));
    assert_eq!(s.settings.audio_device, saved);
}

#[test]
fn insert_advice_refers_only_to_the_committed_insert_route() {
    let mut s = configured();
    let mut switches = vec![false; 22];
    switches[0] = true;
    assert!(s.ingest(Event {
        channel: "voicemeeter-observation",
        data: json!({
            "status": "connected", "voicemeeter_type": 2, "option_sample_rate_hz": 48000,
            "a1_device_name": null, "a1_sample_rate_hz": 48000,
            "patch_insert": switches, "observation_generation": 1
        })
    }));
    assert!(s.insert_warnings.is_empty());
    let mut device = s.settings.audio_device.clone().unwrap();
    device.backend = crate::audio_config::DeviceBackend::Asio;
    device.display_name = "Voicemeeter Insert Virtual ASIO".into();
    s.session.device = Some(device);
    s.session.committed = Some(s.editor.graph.clone());
    s.session.status = Status::Live;
    s.session.running = true;
    s.refresh_inserts();
    assert!(!s.insert_warnings.is_empty());
    s.device_state(&json!({"status":"Stopped"}));
    assert!(s.insert_warnings.is_empty());
    s.device_state(&json!({"status":"Running"}));
    assert!(!s.running());
}

#[test]
fn a_failed_start_cannot_arm_a_reconnect_from_an_old_status_event() {
    let mut s = configured();
    for status in ["Disconnected", "Running", "Error"] {
        s.device_state(&json!({"status": status}));
        assert_eq!(s.session.status, Status::Stopped);
        assert!(!s.running());
    }
}

#[test]
fn an_unfamiliar_insert_starts_at_unity_without_boosting_the_old_route() {
    let mut s = configured();
    let mut insert = s.settings.audio_device.clone().unwrap();
    insert.backend = crate::audio_config::DeviceBackend::Asio;
    insert.display_name = "Voicemeeter Insert Virtual ASIO".into();
    s.session.running = true;
    s.session.status = Status::Live;
    s.session.input_gain = 12.;
    s.session.output_gain = -24.;
    assert_eq!(s.prepare_switch(&insert).unwrap(), Some((0., 0.)));
    assert_eq!(s.session.input_gain, 0.);
    assert_eq!(s.session.output_gain, -24.);
    s.undo_start_gain();
    // The old route plays on, so its level climbs back.
    assert_eq!((s.session.input_gain, s.session.output_gain), (0., -24.));
    assert_eq!(s.levels_set(), (12., -24.));
}

#[test]
fn a_replacement_preset_can_be_reviewed_without_interrupting_the_old_route() {
    use crate::audio_config::DeviceBinding;
    let mut s = configured();
    let current = s.editor.graph.clone();
    s.session.device = s.settings.audio_device.clone();
    s.session.committed = Some(current.clone());
    s.session.running = true;
    s.session.status = Status::Live;
    let mut incoming = Graph::default();
    let i = incoming.add_io(true, DeviceBinding::mono(16)).unwrap();
    let o = incoming
        .add_io(false, DeviceBinding::stereo([16, 17]))
        .unwrap();
    incoming.connect(&i, &o).unwrap();
    s.switch_document(incoming.clone(), Some("Other".into()));
    assert_eq!(s.dialog, Dialog::MatchChannels);
    assert_eq!(
        s.session
            .start
            .as_ref()
            .unwrap()
            .incoming
            .as_ref()
            .unwrap()
            .1,
        incoming
    );
    assert!(s.running());
    assert_eq!(s.editor.graph, current);
    s.confirm_channels(); // No native host is present, so apply cannot commit.
    assert!(s.error);
    assert_eq!(s.session.committed.as_ref(), Some(&current));
    s.cancel_dialog();
    assert_eq!(s.dialog, Dialog::None);
    assert_eq!(s.files.current.as_deref(), Some("Meeting"));
    assert_eq!(s.editor.graph, current);
    assert!(s.running());
}

#[test]
fn a_changed_device_prompts_even_when_the_old_channel_number_fits_a_loopback() {
    let mut s = configured();
    let second = s.picker.catalog.descriptors[1].clone();
    let mut next = caps(&second);
    next.input_channel_names[0] = "Loopback 1".into();
    s.picker.choose(&second.catalog_id);
    assert!(s.picker.accept(next.clone()));
    let device = s.picker.config().unwrap();
    assert!(!s
        .channel_plan(&s.editor.graph, &device, &next, false)
        .is_empty());
    s.settings.audio_device = Some(device.clone());
    assert!(s
        .channel_plan(&s.editor.graph, &device, &next, false)
        .is_empty());
    assert!(!s
        .channel_plan(&s.editor.graph, &device, &next, true)
        .is_empty());
}

#[test]
fn a_slow_usb_device_may_appear_before_the_saved_start_deadline() {
    let mut s = configured();
    let first = s.picker.catalog.descriptors[0].clone();
    s.settings.preferences.native.resume_audio = true;
    s.picker.catalog.descriptors.clear();
    s.queue_start(true);
    let now = Instant::now();
    s.advance_start(now);
    assert!(s.waiting_to_start());
    let mut fresh = caps(&first);
    fresh.capability_revision = 2;
    s.picker.set_catalog(
        DeviceCatalogCache {
            revision: 2,
            descriptors: vec![first],
        },
        s.settings.audio_device.as_ref(),
    );
    assert!(s.picker.accept(fresh));
    s.advance_start(now + Duration::from_secs(1));
    assert!(!s.waiting_to_start());
    assert_eq!(s.dialog, Dialog::None);
    assert!(s.message.contains("unavailable in this view")); // reached native submit
}

#[test]
fn changing_the_reconnect_preference_keeps_the_stream_and_monitor() {
    let s = selected();
    let old = s.settings.audio_device.as_ref().unwrap();
    let mut next = old.clone();
    next.auto_reconnect = !old.auto_reconnect;
    assert!(audio::same_stream(Some(old), &next));
    assert!(!audio::same_stream(None, &next));
    next.buffer_size_samples = Some(2048);
    assert!(!audio::same_stream(Some(old), &next));
    next.buffer_size_samples = old.buffer_size_samples;
    next.input_endpoint_id = Some("other".into());
    assert!(!audio::same_stream(Some(old), &next));
}

#[test]
fn a_driver_failure_or_timeout_disarms_the_switch_and_late_start() {
    for timed_out in [true, false] {
        let mut s = selected();
        let device = s.settings.audio_device.clone().unwrap();
        s.session.device = Some(device.clone());
        s.session.switch_after_stop = Some(StartRequest {
            device,
            caps: s.picker.caps.clone().unwrap(),
            draft: true,
            listen: true,
            revision: s.editor.revision,
            incoming: None,
            plan: None,
        });
        s.files.open_stopped = Some("Don't open".into());
        let now = Instant::now();
        s.session.status = Status::Stopping;
        s.session.stop_deadline = Some(now + Duration::from_secs(12));
        assert!(!s.expire_stop(now));
        if timed_out {
            assert!(s.expire_stop(now + Duration::from_secs(13)));
        } else {
            s.device_state(&json!({"status":"Error","error_message":"Driver unavailable"}));
        }
        assert!(s.busy() && s.session.stop_unconfirmed());
        assert!(s.session.switch_after_stop.is_none());
        assert!(s.files.open_stopped.is_none());
        assert!(s.error && !s.running());
        s.device_state(&json!({"status":"Running"}));
        assert!(s.session.stop_unconfirmed() && !s.running());
        s.device_state(&json!({"status":"Stopped"}));
        assert!(!s.busy() && !s.running());
        assert_eq!(s.session.status, Status::Stopped);
        assert!(!s.waiting_to_start() && s.session.start.is_none());
    }
}

#[test]
fn transfer_preserves_custom_zoom_and_never_arms_automatic_start() {
    let mut s = selected();
    let mut prefs = s.settings.clone();
    prefs.preferences.font_size = "large".into();
    s.use_preferences(prefs.clone(), true);
    assert_eq!(s.settings.preferences.ui_scale, 110);
    assert!(s.show_startup_settings && s.notice_expiry.is_none());
    assert!(!s.waiting_to_start() && !s.settings.preferences.native.resume_audio);
    assert!(!s.settings.preferences.native.check_for_updates);
    assert!(!s.running());
    s.fail("The last preset is missing.");
    assert!(!s.show_startup_settings);
    s.clear_notice();
    prefs.preferences.ui_scale = 125;
    s.use_preferences(prefs.clone(), true);
    assert_eq!(s.settings.preferences.ui_scale, 125);
    s.clear_notice();
    prefs.preferences.ui_scale = 100;
    s.use_preferences(prefs, false);
    assert_eq!(s.settings.preferences.ui_scale, 100);
    assert!(!s.show_startup_settings);
}

#[test]
fn speech_retains_distinct_results_even_if_a_new_message_arrives_in_the_same_frame() {
    let mut s = State::default();
    s.fail("Device unavailable.");
    s.clear_notice();
    s.notice("Loaded offline.");
    s.notice("Loaded offline.");
    assert_eq!(
        s.announcements,
        [
            ("Device unavailable.".to_owned(), LiveRegion::Assertive),
            ("Loaded offline.".to_owned(), LiveRegion::Polite),
        ]
    );
    for i in 0..50 {
        s.notice(format!("Change {i}"));
    }
    assert_eq!(s.announcements.len(), 8);
    assert_eq!(s.announcements[0].1, LiveRegion::Assertive);
    assert_eq!(s.announcements.last().unwrap().0, "Change 49");
}

#[test]
fn review_tray_start_does_not_open_setup_during_profile_load() {
    use rune::{App, AppSpec, Env};
    let app = App::new(AppSpec::new(
        "tray test",
        (1280., 800.),
        State::default,
        crate::ui::view,
    ));
    let mut rt = app
        .on_key_capture(State::key_first)
        .headless_runtime((1280., 800.), Env::new(true, 1.));
    let (_loader, rx) = std::sync::mpsc::channel();
    rt.update(move |s, tx| {
        s.opening = Some(rx);
        s.shell_request(ShellRequest::StartAudio, tx);
        assert_eq!(s.dialog, Dialog::None);
    });
}

/// Delivers `requests` one after the other on the UI thread, as the shell does.
fn ask(s: State, requests: &[ShellRequest]) -> State {
    use rune::{App, AppSpec, Env};
    let size = (1280., 800.);
    let app = App::new(AppSpec::new(
        "shell request tests",
        size,
        State::default,
        crate::ui::view,
    ));
    let mut rt = app
        .on_key_capture(State::key_first)
        .headless_runtime(size, Env::new(true, 1.));
    rt.state = s;
    for request in requests.iter().copied() {
        rt.update(move |s, tx| s.shell_request(request, tx));
    }
    std::mem::take(&mut rt.state)
}
fn quit_signal(s: State) -> State {
    ask(s, &[ShellRequest::QuitSignal])
}

#[test]
fn a_quit_signal_closes_a_clean_patch_without_a_question() {
    for case in 0..7 {
        let mut s = configured();
        let (shell, app) = hidden();
        s.shell = Some(shell);
        match case {
            0 => {}
            // The installer has already said that audio will stop.
            1 | 2 => {
                s.session.hosted = true;
                s.session.running = case == 1;
                s.session.status = if case == 1 {
                    Status::Live
                } else {
                    Status::Lost
                };
            }
            // The first route is opening, or its start was cancelled.
            3 | 4 => {
                s.session.pending = true;
                s.session.status = if case == 3 {
                    Status::Applying
                } else {
                    Status::Stopping
                };
            }
            // Windows started PatchTray a moment ago.
            5 => s.opening = Some(std::sync::mpsc::channel().1),
            _ => {
                s.open(Dialog::Preferences);
                s.fail("An older problem");
            }
        }
        assert!(!s.editor.dirty, "{case}");
        let s = quit_signal(s);
        assert_eq!(app.calls(), [Call::Quit], "{case}");
        assert_ne!(s.dialog, Dialog::Quit, "{case}");
    }
}

#[test]
fn a_quit_signal_asks_about_unsaved_work_as_often_as_it_comes() {
    let mut s = configured();
    let (shell, app) = hidden();
    s.shell = Some(shell);
    s.editor.touch_plugin();
    // Hidden in the tray, and again while the question is still open.
    for _ in 0..2 {
        s = quit_signal(s);
        assert_eq!(s.dialog, Dialog::Quit);
        assert_eq!(app.calls(), [Call::Open]);
    }
    s.cancel_dialog();
    assert!(s.editor.dirty && s.dialog == Dialog::None);
    s = quit_signal(s);
    assert_eq!(s.dialog, Dialog::Quit);
    assert_eq!(app.calls(), [Call::Open]);
    // Cancelled once more, and saved before setup tries again.
    s.cancel_dialog();
    let (graph, revision) = (s.editor.graph.clone(), s.editor.revision);
    let plugin_revision = s.editor.plugin_revision;
    s.editor.mark_saved(graph, revision, plugin_revision);
    assert!(!s.editor.dirty);
    quit_signal(s);
    assert_eq!(app.calls(), [Call::Quit]);
}

#[test]
fn a_quit_signal_does_not_interrupt_a_save() {
    for dirty in [false, true] {
        let mut s = configured();
        let (shell, app) = hidden();
        s.shell = Some(shell);
        s.files.pending = true;
        if dirty {
            s.editor.touch_plugin();
        }
        let mut s = quit_signal(s);
        assert!(s.error && s.message.contains("preset operation"));
        // Its question would offer to quit without waiting for the file.
        assert_eq!(s.dialog, Dialog::None);
        assert_eq!(app.calls(), [Call::Open]);
        s.files.pending = false;
        let s = quit_signal(s);
        let (dialog, call) = if dirty {
            (Dialog::Quit, Call::Open)
        } else {
            (Dialog::None, Call::Quit)
        };
        assert_eq!(s.dialog, dialog);
        assert_eq!(app.calls(), [call]);
    }
}

#[test]
fn a_quit_signal_reads_the_plug_ins_first() {
    use unsaved::Check;
    // No engine is present, so the plug-ins cannot answer.
    let (mut s, _) = live();
    let (shell, app) = hidden();
    s.shell = Some(shell);
    let mut s = quit_signal(s);
    assert_eq!(s.dialog, Dialog::Quit);
    assert!(s.editor.dirty && s.error);
    let calls = app.calls();
    assert!(calls.contains(&Call::Open) && !calls.contains(&Call::Quit));
    // Asking again must not hide the reason.
    let reason = s.message.clone();
    s = quit_signal(s);
    assert!(s.error && s.message == reason && s.dialog == Dialog::Quit);

    for (check, exits) in [
        (Check::Saved, true),
        (Check::Stale, false),
        (Check::Unsaved(None), false),
    ] {
        let (mut s, _) = live();
        let (shell, app) = hidden();
        s.shell = Some(shell);
        s.session.capturing = true;
        s.quit_check = Some(s.supersede_check());
        // One installer can signal twice. The answer is on its way.
        let mut s = quit_signal(s);
        assert_eq!(s.dialog, Dialog::None);
        assert_eq!(app.calls(), []);
        s.session.capturing = false;
        s.finish_quit_signal(check);
        let calls = app.calls();
        assert_eq!(calls.contains(&Call::Quit), exits);
        assert_eq!(calls.contains(&Call::Open), !exits);
        assert_eq!(s.dialog == Dialog::Quit, !exits);
    }

    // Something else is reading them, or the user has taken over from the signal's own check.
    for superseded in [false, true] {
        let (mut s, _) = live();
        let (shell, app) = hidden();
        s.shell = Some(shell);
        s.session.capturing = true;
        if superseded {
            s.quit_check = Some(s.supersede_check());
            s.close_window(true);
            s.cancel_dialog();
        }
        let s = quit_signal(s);
        assert_eq!(s.dialog, Dialog::Quit);
        assert_eq!(app.calls(), [Call::Open]);
    }
}

#[test]
fn work_that_starts_during_the_check_still_holds_a_quit_signal_up() {
    use unsaved::Check;
    for pending_file in [true, false] {
        let (mut s, _) = live();
        let (shell, app) = hidden();
        s.shell = Some(shell);
        s.files.pending = pending_file;
        s.session.pending = !pending_file;
        s.finish_quit_signal(Check::Saved);
        assert_eq!(app.calls(), [Call::Open]);
        assert_eq!(s.dialog == Dialog::Quit, !pending_file);
        assert_eq!(s.error, pending_file);
    }
}

#[test]
fn leaving_from_the_tray_still_asks_before_audio_stops() {
    let mut s = configured();
    let (shell, app) = hidden();
    s.shell = Some(shell);
    s.session.running = true;
    s.session.status = Status::Live;
    let s = ask(s, &[ShellRequest::Exit]);
    assert_eq!(s.dialog, Dialog::Quit);
    assert!(!app.calls().contains(&Call::Quit));
}

/// The tray is used while the profile loads. Then its saved route is there, but the list of
/// devices is not. `automatic` is what the profile starts by itself.
fn loaded(requests: &[ShellRequest], automatic: bool) -> (State, Arc<FakeApp>) {
    let (shell, app) = hidden();
    let opening = State {
        opening: Some(std::sync::mpsc::channel().1),
        shell: Some(shell),
        ..State::default()
    };
    let opening = ask(opening, requests);
    assert_eq!(opening.dialog, Dialog::None);
    assert!(!opening.waiting_to_start() && !opening.error);
    assert_eq!(app.calls(), []);
    let mut s = State {
        early_audio: opening.early_audio,
        shell: opening.shell,
        ..configured()
    };
    s.picker.scanning = true;
    s.settings.preferences.native.resume_audio = automatic;
    if automatic {
        s.queue_start(true);
    }
    (s, app)
}

#[test]
fn an_early_tray_start_runs_once_the_profile_is_there() {
    const START: ShellRequest = ShellRequest::StartAudio;
    const STOP: ShellRequest = ShellRequest::StopAudio;
    let cases: [(&[ShellRequest], bool, bool); 11] = [
        (&[START], false, true),
        // A second request must not cancel the first, or the automatic start.
        (&[START, START], false, true),
        (&[START], true, true),
        (&[START, START], true, true),
        (&[], true, true),
        (&[], false, false),
        // The last request counts, and outranks the automatic start.
        (&[START, STOP], false, false),
        (&[START, STOP], true, false),
        (&[STOP], true, false),
        (&[STOP, START], false, true),
        (&[STOP, START], true, true),
    ];
    for (requests, automatic, starts) in cases {
        let case = format!("{requests:?}, automatic: {automatic}");
        let (mut s, app) = loaded(requests, automatic);
        s.answer_early_audio();
        assert_eq!(s.waiting_to_start(), starts, "{case}");
        assert!(s.early_audio.is_none() && !s.error, "{case}");
        assert_eq!(s.dialog, Dialog::None, "{case}");
        assert_eq!(app.calls(), [], "{case}");
        let cancelled = automatic && !starts;
        assert_eq!(s.message.contains("cancelled"), cancelled, "{case}");
        // Nothing is left to start it again later.
        s.answer_early_audio();
        assert_eq!(s.waiting_to_start(), starts, "{case}");
        s.picker.scanning = false;
        s.advance_start(Instant::now());
        assert!(!s.waiting_to_start(), "{case}");
        // It reached the native submit.
        let submitted = s.message.contains("unavailable in this view");
        assert_eq!(submitted, starts, "{case}: {}", s.message);
    }
}

#[test]
fn an_early_tray_start_gives_way_to_what_loading_reports() {
    // A missing preset, damaged settings or an interrupted session.
    let (mut s, app) = loaded(&[ShellRequest::StartAudio], false);
    s.fail("The last preset is missing.");
    s.answer_early_audio();
    assert!(!s.waiting_to_start() && s.dialog == Dialog::None);
    assert!(s.error && s.message.contains("missing"));
    assert_eq!(app.calls(), [Call::Open]);

    // No device was ever chosen, so setup is open already.
    let (mut s, app) = loaded(&[ShellRequest::StartAudio], false);
    s.settings.audio_device = None;
    s.open(Dialog::Devices);
    s.answer_early_audio();
    assert!(!s.waiting_to_start() && s.dialog == Dialog::Devices);
    assert_eq!(app.calls(), [Call::Open]);

    // The route was never confirmed. An early request is no consent to that either.
    let (mut s, app) = loaded(&[ShellRequest::StartAudio], false);
    s.settings.preferences.native.confirmed_route.clear();
    s.settings.preferences.native.recent_routes.clear();
    s.answer_early_audio();
    s.picker.scanning = false;
    s.advance_start(Instant::now());
    assert_eq!(s.dialog, Dialog::Start);
    assert_eq!(app.calls(), [Call::Open]);
}

#[test]
fn a_device_that_is_lost_in_silence_is_noticed_at_once() {
    let (mut s, _) = live();
    let engine = |kind: u32, message: serde_json::Value| Event {
        channel: "engine-event",
        data: json!({"kind":kind,"code":0,"message":message.to_string()}),
    };
    let load = |calls: u64| {
        engine(
            3,
            json!({
                "cpu_load": 0.047, "peak_load": 0.11, "headroom_us": 1200, "xrun_count": 0,
                "device_xrun_count": 0, "dsp_xrun_count": 0, "callback_count": calls, "xrun": false
            }),
        )
    };
    let quiet = || {
        let one = |channel: u32| json!({"channel":channel,"peak":0,"rms":0,"clipped":false});
        engine(
            18,
            json!({"generation":1,"inputs":[one(0)],"outputs":[one(0), one(1)]}),
        )
    };
    let device = |status: &str| {
        engine(
            7,
            json!({
                "status": status, "driver_name": "USB", "sample_rate": 48000.0, "buffer_size": 256,
                "input_latency": 256, "output_latency": 256, "session_generation": 1,
                "error_message": if status == "Running" { "" } else { "Reconnect the headset." }
            }),
        )
    };
    assert!(s.ingest(load(0)) && s.ingest(quiet()));
    for i in 1..=150 {
        assert!(!s.ingest(load(6 * i)) && !s.ingest(quiet()), "report {i}");
    }
    assert_eq!(s.levels.stats().unwrap().callback_count, 900);

    assert!(s.ingest(device("Disconnected")));
    assert_eq!(s.session.status, Status::Lost);
    assert!(s.levels.stats().is_none() && !s.running());
    // What was still on its way says nothing new.
    assert!(!s.ingest(load(900)) && !s.ingest(quiet()));

    assert!(s.ingest(device("Running")));
    assert_eq!(s.session.status, Status::Live);
    assert!(s.ingest(load(6)) && s.levels.stats().is_some());
    assert!(!s.ingest(load(12)));
}
