//! Run the session state machine without acquiring an endpoint or starting
//! the real tray. Late probe replies and disconnects can be injected in order.
use super::*;
use crate::{
    devices::fixture::{caps, pair},
    engine::Event,
    state::DeviceCatalogCache,
};
use serde_json::json;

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
fn new_patch_preserves_the_free_slot_and_replacing_it_requires_consent() {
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
    assert_eq!(s.files.name.text, name);
    s.save_as(name.clone(), false);
    assert_eq!(s.dialog, Dialog::Overwrite);
    assert!(!s.files.pending);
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
    assert_eq!((s.session.input_gain, s.session.output_gain), (-5., -3.));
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
    assert_eq!((s.session.input_gain, s.session.output_gain), (12., -24.));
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
