//! Routes with a virtual cable, in made-up device lists. There is no engine here, so
//! a route that gets through fails for that reason.
use super::*;
use crate::{
    controls::messages::VIRTUAL_CABLE_LOOP as LOOP,
    devices::{
        fixture::{caps, pair},
        virtual_cable::{
            fixture::{catalog, PLAYS, RECORDS},
            COPY_LOOP,
        },
        WindowsPair,
    },
    engine::Event,
    state::DeviceCatalogCache,
};
use serde_json::json;

fn present() -> DeviceCatalogCache {
    catalog(
        &["USB", RECORDS],
        &["Headphones", PLAYS],
        &[[RECORDS, PLAYS]],
    )
}
fn absent() -> DeviceCatalogCache {
    catalog(&["USB"], &["Headphones"], &[])
}
/// The route between these two, checked and saved, with the audio stopped. The
/// device lists are the `known` ones.
fn saved(input: &str, output: &str, known: DeviceCatalogCache) -> State {
    let mut s = State {
        ready: true,
        first_catalog: false,
        ..State::default()
    };
    // As it was opened when nobody knew that these two are ends of one device.
    let row = pair(input, output);
    let before = DeviceCatalogCache {
        revision: 1,
        descriptors: vec![row.clone()],
    };
    s.picker.set_catalog(before, None);
    s.picker.choose(&row.catalog_id);
    assert!(s.picker.accept(caps(&row)));
    s.sync_graph();
    s.set_device(false);
    s.clear_notice();
    s.files.current = Some("Meeting".into());
    let device = s.settings.audio_device.clone().unwrap();
    assert!(s.remember_route(&device));
    learn(&mut s, known, 2);
    s
}
/// The engine has looked for the devices again.
fn learn(s: &mut State, mut known: DeviceCatalogCache, revision: u64) {
    known.revision = revision;
    assert!(s.ingest(Event {
        channel: "audio-device-catalog",
        data: serde_json::to_value(known).unwrap(),
    }));
}
fn live(input: &str, output: &str) -> State {
    let mut s = saved(input, output, present());
    s.session.device = s.settings.audio_device.clone();
    s.session.caps = Some(caps(&pair(input, output)));
    s.session.committed = Some(s.editor.graph.clone());
    s.session.running = true;
    s.session.status = Status::Live;
    s
}
/// Nothing runs or waits, and the devices are on screen with the reason.
#[track_caller]
fn refused(s: &State) {
    assert_eq!(s.dialog, Dialog::Devices, "{}", s.message);
    assert_eq!(s.picker.error.as_deref(), Some(LOOP));
    assert!(!s.running() && !s.waiting_to_start());
    assert!(s.picker.device().is_none() && s.picker.config().is_none());
}

#[test]
fn old_settings_with_the_loop_do_not_start_and_say_why() {
    let mut s = saved(RECORDS, PLAYS, present());
    let settings = s.settings.audio_device.clone();
    s.start_audio();
    refused(&s);
    // They are not changed behind the user's back either.
    assert_eq!(s.settings.audio_device, settings);

    // The automatic start does not try again and again until its time is over.
    let mut s = saved(RECORDS, PLAYS, present());
    s.settings.preferences.native.resume_audio = true;
    assert!(s.can_resume());
    s.queue_start(true);
    assert!(s.waiting_to_start());
    assert!(s.advance_start(Instant::now()));
    refused(&s);
}

#[test]
fn a_device_that_comes_while_a_start_waits_is_refused_as_well() {
    let mut s = saved(RECORDS, PLAYS, absent());
    s.settings.preferences.native.resume_audio = true;
    s.queue_start(true);
    s.advance_start(Instant::now());
    assert!(s.waiting_to_start(), "it can still come");
    learn(&mut s, present(), 3);
    s.advance_start(Instant::now());
    refused(&s);
}

#[test]
fn the_same_settings_start_with_any_other_device_in_its_place() {
    let mut s = saved("USB", PLAYS, present());
    let mut known = caps(s.picker.device().unwrap());
    known.capability_revision = s.picker.catalog.revision;
    assert!(s.ingest(Event {
        channel: "audio-device-capabilities",
        data: serde_json::to_value(known).unwrap(),
    }));
    s.start_audio();
    assert_eq!(s.dialog, Dialog::None, "{:?}", s.picker.error);
    assert!(live_apply_tests::reached_the_engine(&s), "{}", s.message);
}

#[test]
fn a_loop_that_gets_past_the_lists_is_not_sent_to_the_engine() {
    let mut s = saved(RECORDS, PLAYS, present());
    let device = s.settings.audio_device.clone().unwrap();
    let mut known = caps(&pair(RECORDS, PLAYS));
    known.capability_revision = s.picker.catalog.revision;
    s.open(Dialog::Devices);
    s.request_route(device, known, true, true);
    assert_eq!(s.dialog, Dialog::Devices);
    assert_eq!(s.picker.error.as_deref(), Some(LOOP));
    assert!(!s.session.pending && s.session.start.is_none());
}

/// The engine has the last word, and the app says it in its own words, with what
/// to change.
#[test]
fn every_refusal_of_the_engine_is_explained() {
    let code = controls::VIRTUAL_CABLE_LOOP;
    let native = "the endpoints are ends of one device";
    let data = json!({"code": code, "message": native});
    assert_eq!(refusal(&data.to_string()), LOOP);
    let other = json!({"code": "device_open_failed", "message": native});
    assert_eq!(refusal(&other.to_string()), native);

    let mut s = live("USB", "Headphones");
    s.device_state(&json!({"status": "Error", "error_code": code, "error_message": native}));
    assert_eq!(s.session.status, Status::Lost);
    assert!(s.error && s.message == LOOP, "{}", s.message);

    let mut s = saved("USB", "Headphones", present());
    s.open(Dialog::Devices);
    s.picker.probing = true;
    let selected = s.picker.selected.clone().unwrap();
    assert!(s.ingest(Event {
        channel: "audio-device-probe-error",
        data: json!({"catalog_id": selected, "capability_revision": 2, "error": code}),
    }));
    assert_eq!(s.picker.error.as_deref(), Some(LOOP));
}

#[test]
fn the_extra_output_can_be_the_cable_unless_the_input_records_it() {
    let choices = |s: &State| -> Vec<String> {
        let rows = s.headphone_choices().into_iter();
        rows.filter_map(|row| row.output_endpoint_id.clone())
            .collect()
    };
    let note = |s: &State| {
        let rows = s.headphone_choices();
        let row = rows.iter().find(|row| row.output_virtual_cable);
        let note = s.copy_note(row.unwrap()).unwrap();
        (note.blocked, note.words.contains("howl"))
    };
    let mut s = live("USB", "Headphones");
    s.open(Dialog::Headphones);
    assert_eq!(choices(&s), [PLAYS]);
    assert_eq!(note(&s), (false, false));
    s.headphones.selected = PLAYS.into();
    assert_eq!(s.headphone_hint(), None);

    // The same with its recording end as the main input. It stays in the list.
    let mut s = live(RECORDS, "Headphones");
    s.open(Dialog::Headphones);
    assert_eq!(choices(&s), [PLAYS]);
    assert_eq!(note(&s), (true, true));
    s.headphones.selected = PLAYS.into();
    assert_eq!(s.headphone_hint(), Some(COPY_LOOP));
    s.start_headphones();
    assert!(!s.headphones.active() && s.message == COPY_LOOP);
}

#[test]
fn a_copy_that_the_engine_refuses_says_what_to_change() {
    let mut s = live("USB", "Headphones");
    s.open(Dialog::Headphones);
    s.headphones.selected = PLAYS.into();
    s.headphones.stand_in = true;
    s.start_headphones();
    assert!(s.headphones.active(), "{}", s.message);
    s.copy_is_refused(controls::VIRTUAL_CABLE_LOOP, "the endpoints are one device");
    assert!(!s.headphones.active());
    assert_eq!(s.headphones.report.message, COPY_LOOP);
    assert_eq!(s.message, format!("Extra output stopped. {COPY_LOOP}"));
}

#[test]
fn the_steps_know_whether_something_goes_to_the_cable() {
    use crate::devices::virtual_cable::Sends;
    #[track_caller]
    fn sends(s: &State, expected: Option<Sends>) {
        let cable = s.virtual_cable();
        assert_eq!(cable.map(|cable| cable.sends), expected);
    }
    sends(&saved("USB", "Headphones", absent()), None);
    let mut s = saved("USB", "Headphones", present());
    sends(&s, Some(Sends::Can(None)));
    // What the lists have chosen, which is what the page of the devices shows.
    s.choose_device(&pair("USB", PLAYS).catalog_id);
    sends(&s, Some(Sends::Chosen));
    sends(&saved("USB", PLAYS, present()), Some(Sends::Chosen));
    sends(&live("USB", PLAYS), Some(Sends::Chosen));
    // A loop goes nowhere, and the step is a way out of it.
    let s = saved(RECORDS, PLAYS, present());
    sends(&s, Some(Sends::Can(Some("USB"))));

    let mut s = live("USB", "Headphones");
    s.headphones.selected = PLAYS.into();
    s.open(Dialog::Headphones);
    sends(&s, Some(Sends::Can(None)));
    s.headphones.stand_in = true;
    s.start_headphones();
    sends(&s, Some(Sends::Copy));
}

/// The steps are a part of choosing the devices. What the engine says meanwhile is for
/// the draft, and the way back has it as it was.
#[test]
fn the_steps_keep_the_draft_and_lead_back_to_it() {
    let mut s = saved("USB", "Headphones", present());
    let settings = s.settings.audio_device.clone();
    s.open(Dialog::Devices);
    s.open_other_apps();
    assert_eq!(s.dialog, Dialog::OtherApps);
    s.send_to_virtual_cable();
    let chosen = s.picker.selected.clone();
    assert!(chosen.is_some());
    // The same devices come in again, as after a scan.
    learn(&mut s, present(), 3);
    assert_eq!(s.dialog, Dialog::OtherApps);
    assert_eq!(s.picker.selected, chosen);
    s.cancel_dialog();
    assert_eq!((s.dialog, &s.picker.selected), (Dialog::Devices, &chosen));
    assert!(s.came_back() && !s.came_back(), "it is told once");
    // Leaving the devices is what forgets it.
    s.cancel_dialog();
    assert_eq!(s.dialog, Dialog::None);
    let device = s.picker.device().unwrap();
    assert_eq!(device.output_endpoint_id.as_deref(), Some("Headphones"));
    assert_eq!(s.settings.audio_device, settings);
}

/// Pressed, it says why, once and for as long as that is so.
#[test]
fn a_refused_row_says_why_until_something_else_happens() {
    let mut s = saved("USB", PLAYS, present());
    s.open(Dialog::Devices);
    assert_eq!(s.refusal(), None);
    s.refuse(true, RECORDS);
    let why = s.refusal().expect("a reason").into_owned();
    assert!(why.contains("howl"));
    // A screen reader is told with every press, also of the same row.
    for _ in 0..2 {
        s.announcements.clear();
        s.refuse(true, RECORDS);
        let told: Vec<_> = s.announcements.iter().map(|(words, _)| &**words).collect();
        assert_eq!(told, [&*why]);
    }
    assert!(s.picker.device().is_some() && s.picker.error.is_none() && !s.error);
    // The other output takes the reason away with it.
    s.choose_device(&pair("USB", "Headphones").catalog_id);
    assert_eq!(s.refusal(), None);
    s.choose_device(&pair("USB", PLAYS).catalog_id);
    assert_eq!(s.refusal().as_deref(), Some(&*why));
    s.forget_refusal();
    assert_eq!(s.refusal(), None);
    for leave in [State::dismiss, State::open_other_apps, State::rescan] {
        s.open(Dialog::Devices);
        s.refuse(true, RECORDS);
        assert!(s.refusal().is_some());
        leave(&mut s);
        s.dialog = Dialog::Devices;
        assert_eq!(s.refusal(), None);
    }
    // One that can be chosen was never refused.
    s.refuse(true, "USB");
    assert_eq!(s.refusal(), None);
}

#[test]
fn sending_to_the_cable_only_changes_the_draft() {
    let mut s = saved("USB", "Headphones", present());
    s.picker.defaults = Some(WindowsPair {
        input: "USB".into(),
        output: "Headphones".into(),
    });
    s.open(Dialog::Devices);
    let settings = s.settings.audio_device.clone();
    s.send_to_virtual_cable();
    let row = s.picker.device().unwrap();
    assert_eq!(row.input_endpoint_id.as_deref(), Some("USB"));
    assert_eq!(row.output_endpoint_id.as_deref(), Some(PLAYS));
    assert_eq!(s.settings.audio_device, settings);
    assert!(!s.running() && !s.waiting_to_start() && !s.session.pending);
}

/// Even where Windows has made an end the default device by itself.
#[test]
fn the_setup_never_fills_in_an_end_of_the_cable() {
    for (input, output) in [("USB", PLAYS), (RECORDS, "Headphones")] {
        let mut s = State {
            ready: true,
            ..State::default()
        };
        s.picker.set_catalog(present(), None);
        s.picker.defaults = Some(WindowsPair {
            input: input.into(),
            output: output.into(),
        });
        s.open(Dialog::Devices);
        s.prefill_setup();
        assert!(s.picker.input.is_none() && s.picker.selected.is_none());
        s.use_windows_devices();
        assert!(s.picker.selected.is_none(), "{input} {output}");
    }
}
