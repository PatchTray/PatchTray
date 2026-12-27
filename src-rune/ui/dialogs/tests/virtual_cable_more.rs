//! More about a virtual cable in the dialogs: every way to press a row that cannot be
//! chosen, and the lists in the shape in which the engine sends them. The lists of the
//! scenes are every input with every output in one audio system, and the engine never
//! sends that.
use super::super::device::tests::{faults, focused, in_reach, press_at, show, under, ROOM};
use super::*;
use crate::audio_config::{
    descriptor_catalog_id, independent_route_container_id, is_virtual_cable_loop,
    AudioDeviceConfig, DeviceBackend, DeviceDescriptor, UnavailableReason,
};
use crate::devices::{
    virtual_cable::{
        fixture::{catalog, PLAYS, RECORDS},
        Sends,
    },
    Picker, WindowsPair,
};
use crate::state::DeviceCatalogCache;
use rune::rune_a11y::Action;
use rune::ElementInfo;

const PHONES: &str = "Headphones (USB DAC)";
const VIEWS: [(u32, (f32, f32)); 6] = [
    (100, (1280., 768.)),
    (100, (860., 560.)),
    (100, (640., 480.)),
    (100, (533., 400.)),
    (150, (860., 560.)),
    (150, (533., 400.)),
];

fn find(rt: &Runtime<State>, key: &str) -> Option<ElementInfo> {
    let mut all = rt.elements().into_iter();
    all.find(|e| e.key.as_deref() == Some(key) && !e.exiting)
}
/// All that a press in the devices can change without an engine.
fn draft(rt: &Runtime<State>) -> String {
    let s = &rt.state;
    let p = &s.picker;
    format!(
        "{:?}",
        (
            (&p.input, &p.selected, p.backend),
            (p.rate, p.buffer, p.reconnect, p.safer_buffer),
            (s.dialog, s.started(), s.advanced),
            &s.headphones.selected,
        )
    )
}
fn settle(rt: &mut Runtime<State>) {
    for _ in 0..6 {
        rt.frame(0.2);
    }
}

// ---- A row that cannot be chosen ----

/// Space, Enter, the press of a screen reader and a double click, in every window.
/// Focus still goes there, so that the reason can be read.
#[test]
fn a_blocked_row_takes_no_press_of_any_kind() {
    for (scene, key) in [
        ("virtual-cable-output", "input-2"),
        ("virtual-cable-input", "output-2"),
        ("virtual-cable-copy-loop", "phones-1"),
        ("virtual-cable-copied", "input-2"),
    ] {
        for view in VIEWS {
            let mut rt = show(scene, |_| {}, view);
            rt.frame(0.6);
            let case = format!("{scene} {key} {view:?}");
            let before = draft(&rt);
            rt.update(|s, tx| s.steady.tab_to(tx, key, true));
            rt.frame(0.016);
            assert_eq!(focused(&rt).as_deref(), Some(key), "{case}");
            for press in [Key::Text(" ".into()), Key::Enter] {
                stroke(&mut rt, press.clone());
                rt.frame(0.016);
                assert_eq!(draft(&rt), before, "{case}: {press:?}");
            }
            rt.accessibility_action(key, Action::Click, None);
            rt.frame(0.016);
            rt.frame(0.016);
            assert_eq!(draft(&rt), before, "{case}: a screen reader");
            rt.update(|_, tx| tx.scroll_into_view(key));
            settle(&mut rt);
            rt.frame(0.6);
            let row = find(&rt, key).unwrap();
            let [x, y, w, h] = row.rect;
            let at = (x + w * 0.4, y + h / 2.);
            assert_eq!(under(&rt, at).as_deref(), Some(key), "{case}");
            press_at(&mut rt, at);
            press_at(&mut rt, at);
            assert_eq!(draft(&rt), before, "{case}: a double click");
            let told = heard::hear(&rt, key);
            assert!(told.description.contains("howl"), "{case}: {told:?}");
        }
    }
    // The same presses do choose a row that is free.
    let mut rt = show("virtual-cable-output", |_| {}, ROOM);
    rt.frame(0.6);
    rt.update(|s, tx| s.steady.tab_to(tx, "input-1", true));
    rt.frame(0.016);
    stroke(&mut rt, Key::Text(" ".into()));
    rt.frame(0.016);
    assert_eq!(
        rt.state.picker.input.as_deref(),
        Some("Line in (USB Audio)")
    );
    assert!(rt.accessibility_action("input-0", Action::Click, None));
    rt.frame(0.016);
    rt.frame(0.016);
    assert_eq!(rt.state.picker.input.as_deref(), Some("USB microphone"));
}

// ---- Rows that come by themselves ----

/// The first run is up before the devices are known, and then their rows come up under a
/// pointer that rests. A press right after that chooses nothing.
#[test]
fn a_row_that_a_scan_brings_takes_no_press_at_once() {
    fn found(rt: &mut Runtime<State>) {
        let brings = |s: &mut State| {
            let outputs = [PHONES, "Speakers (Realtek Audio)", PLAYS];
            let known = catalog(&["USB microphone", RECORDS], &outputs, &[[RECORDS, PLAYS]]);
            s.picker.set_catalog(known, None);
        };
        rt.update(move |s, tx| s.comes(tx, brings));
        rt.frame(0.016);
    }
    let waiting = |view| {
        let mut rt = show("setup-scanning", |_| {}, view);
        settle(&mut rt);
        rt
    };
    let mut landed = 0;
    for view in VIEWS {
        for key in ["input-0", "output-0", "output-1"] {
            // Where the row comes up, in a window that is the same until then.
            let mut twin = waiting(view);
            found(&mut twin);
            let Some((_, at)) = in_reach(&twin, &[key]).pop() else {
                continue;
            };
            let mut rt = waiting(view);
            rt.pointer_move(at.0, at.1);
            settle(&mut rt);
            found(&mut rt);
            let before = draft(&rt);
            // At once, and a moment later, as a quick hand does.
            for wait in [None, Some(0.2)] {
                if let Some(wait) = wait {
                    rt.frame(wait);
                }
                let on = under(&rt, at);
                landed += usize::from(on.as_deref() == Some(key));
                press_at(&mut rt, at);
                assert_eq!(
                    draft(&rt),
                    before,
                    "{view:?}: a press on {on:?} after {wait:?}"
                );
            }
            rt.frame(0.7);
            rt.frame(0.1);
            press_at(&mut rt, at);
            assert_ne!(
                draft(&rt),
                before,
                "{view:?}: a press on {key} that was meant"
            );
        }
    }
    assert!(
        landed >= 12,
        "a row was under the pointer only {landed} times"
    );
}

// ---- An end that Windows has as its default ----

/// Then its row has two flags. It keeps its place and its height when it cannot be
/// chosen, in every window, and both flags fit.
#[test]
fn an_end_that_is_a_default_keeps_every_row_in_place_when_it_is_blocked() {
    fn defaults(s: &mut State) {
        s.picker.defaults = Some(WindowsPair {
            input: RECORDS.into(),
            output: PLAYS.into(),
        });
    }
    let places = |rt: &Runtime<State>| -> Vec<_> {
        let all = rt.elements().into_iter();
        all.filter(|e| e.role == "radio")
            .filter_map(|e| Some((e.key?, e.rect.map(|v| (v * 50.).round()))))
            .collect()
    };
    for view in VIEWS {
        let mut rt = show("virtual-cable-setup", defaults, view);
        rt.frame(0.6);
        assert!(
            find(&rt, "default-pair").is_none(),
            "{view:?}: neither end is suggested"
        );
        let before = places(&rt);
        for (input, output) in [
            ("USB microphone", PLAYS),
            (RECORDS, PHONES),
            ("USB microphone", PHONES),
        ] {
            let id = crate::devices::fixture::pair(input, output).catalog_id;
            rt.update(move |s, _| s.choose_device(&id));
            rt.frame(0.05);
            assert!(rt.state.picker.device().is_some(), "{input} {output}");
            assert_eq!(places(&rt), before, "{view:?}: {input} {output}");
        }
    }
    for (scene, key) in [
        ("virtual-cable-output", "input-2"),
        ("virtual-cable-input", "output-2"),
    ] {
        for view in VIEWS {
            let mut rt = show(scene, defaults, view);
            rt.frame(0.6);
            rt.update(|_, tx| tx.scroll_into_view(key));
            settle(&mut rt);
            let found = faults(&rt);
            assert!(found.is_empty(), "{scene} {view:?}\n{}", found.join("\n"));
            let told = heard::hear(&rt, key);
            assert!(
                told.name.contains(", default, "),
                "{scene} {view:?}: {told:?}"
            );
            assert!(
                told.description.contains("howl"),
                "{scene} {view:?}: {told:?}"
            );
        }
    }
}

// ---- The lists as the engine sends them ----

/// One endpoint as the scan of the engine has it.
#[derive(Clone, Copy)]
struct End {
    id: &'static str,
    name: &'static str,
    records: bool,
    /// What Windows calls its container. All software devices share one.
    container: &'static str,
    parent: &'static str,
    /// The engine knows it as an end of a virtual cable, by its hardware ID.
    cable: bool,
}
const SOFTWARE: &str = "{00000000-0000-0000-FFFF-FFFFFFFFFFFF}";
const BOARD: &str = "{11111111-1111-1111-1111-111111111111}";
const CABLE_RECORDS: &str = "{0.0.1.00000000}.{aaaaaaaa-0000-4000-8000-000000000001}";
const CABLE_PLAYS: &str = "{0.0.0.00000000}.{aaaaaaaa-0000-4000-8000-000000000002}";
const USB_MIC: &str = "{0.0.1.00000000}.{bbbbbbbb-0000-4000-8000-000000000003}";
const DAC: &str = "{0.0.0.00000000}.{cccccccc-0000-4000-8000-000000000004}";
const BOARD_MIC: &str = "{0.0.1.00000000}.{dddddddd-0000-4000-8000-000000000005}";
const BOARD_OUT: &str = "{0.0.0.00000000}.{dddddddd-0000-4000-8000-000000000006}";
const LINE_RECORDS: &str = "{0.0.1.00000000}.{eeeeeeee-0000-4000-8000-000000000007}";
const LINE_PLAYS: &str = "{0.0.0.00000000}.{eeeeeeee-0000-4000-8000-000000000008}";

/// A USB microphone, a sound card, a cable that the engine does not know, one that it
/// does, and a USB DAC.
fn machine() -> Vec<End> {
    let end = |id, name, records, container, parent, cable| End {
        id,
        name,
        records,
        container,
        parent,
        cable,
    };
    let (usb, dac) = (
        "{22222222-2222-2222-2222-222222222222}",
        "{33333333-3333-3333-3333-333333333333}",
    );
    vec![
        end(
            USB_MIC,
            "Microphone (USB mic)",
            true,
            usb,
            "USB\\VID_1\\7",
            false,
        ),
        end(
            BOARD_MIC,
            "Microphone (Realtek(R) Audio)",
            true,
            BOARD,
            "HDAUDIO\\FUNC_01\\4",
            false,
        ),
        end(
            LINE_RECORDS,
            "Line 1 (Virtual Audio Cable)",
            true,
            SOFTWARE,
            "ROOT\\MEDIA\\0000",
            false,
        ),
        end(
            CABLE_RECORDS,
            RECORDS,
            true,
            SOFTWARE,
            "ROOT\\MEDIA\\0001",
            true,
        ),
        end(
            BOARD_OUT,
            "Speakers (Realtek(R) Audio)",
            false,
            BOARD,
            "HDAUDIO\\FUNC_01\\4",
            false,
        ),
        end(
            DAC,
            "Headphones (USB DAC)",
            false,
            dac,
            "USB\\VID_2\\8",
            false,
        ),
        end(
            LINE_PLAYS,
            "Line 1 (Virtual Audio Cable)",
            false,
            SOFTWARE,
            "ROOT\\MEDIA\\0000",
            false,
        ),
        end(
            CABLE_PLAYS,
            PLAYS,
            false,
            SOFTWARE,
            "ROOT\\MEDIA\\0001",
            true,
        ),
    ]
}

/// The rows that `enumerate_devices_on_message_thread` in `AudioEngineDevice.cpp`
/// makes of these endpoints: the drivers first, then for each audio system the
/// pairs and the single ends, and after all of them the separate routes of Windows
/// Audio. Every name resolves here. Keep it like the engine.
fn engine_rows(ends: &[End], drivers: &[&str]) -> Vec<DeviceDescriptor> {
    let blank = |backend: DeviceBackend| DeviceDescriptor {
        catalog_id: String::new(),
        backend,
        juce_type_name: backend.juce_type_name().into(),
        display_name: String::new(),
        input_endpoint_id: None,
        output_endpoint_id: None,
        container_id: None,
        input_endpoint_name: None,
        output_endpoint_name: None,
        input_direct_sound_guid: None,
        output_direct_sound_guid: None,
        input_virtual_cable: false,
        output_virtual_cable: false,
        duplex: false,
        unavailable_reason: None,
    };
    let mut rows = vec![];
    for driver in drivers {
        let mut row = blank(DeviceBackend::Asio);
        row.display_name = (*driver).into();
        row.input_endpoint_name = Some((*driver).into());
        row.output_endpoint_name = Some((*driver).into());
        row.duplex = true;
        rows.push(row);
    }
    // As `pair_endpoints_by_container`: an end of a known cable never pairs; a real
    // container pairs by itself; in the software container one recording and one
    // playing end under one parent are a pair.
    fn pairs_with(capture: &End, render: &End) -> bool {
        !capture.cable
            && !render.cable
            && capture.container == render.container
            && (capture.container != SOFTWARE || capture.parent == render.parent)
    }
    let captures: Vec<&End> = ends.iter().filter(|end| end.records).collect();
    let renders: Vec<&End> = ends.iter().filter(|end| !end.records).collect();
    let mut pairs: Vec<(Option<&End>, Option<&End>)> = vec![];
    let mut taken: Vec<&str> = vec![];
    for capture in captures.iter().copied() {
        let free = |other: &&End| pairs_with(capture, other) && !taken.contains(&other.id);
        let render = renders.iter().copied().find(free);
        taken.extend(render.map(|render| render.id));
        pairs.push((Some(capture), render));
    }
    for render in renders.iter().copied() {
        if !taken.contains(&render.id) {
            pairs.push((None, Some(render)));
        }
    }
    fn guid(end: &End) -> Option<String> {
        Some(format!("{{{}}}", &end.id[18..54]))
    }
    let split = [
        DeviceBackend::WasapiShared,
        DeviceBackend::WasapiExclusive,
        DeviceBackend::WasapiLowLatency,
        DeviceBackend::DirectSound,
    ];
    for backend in split {
        for (capture, render) in pairs.iter().copied() {
            let mut row = blank(backend);
            if let Some(capture) = capture {
                row.input_endpoint_id = Some(capture.id.into());
                row.input_endpoint_name = Some(capture.name.into());
                row.input_virtual_cable = capture.cable;
                if backend == DeviceBackend::DirectSound {
                    row.input_direct_sound_guid = guid(capture);
                }
            }
            if let Some(render) = render {
                row.output_endpoint_id = Some(render.id.into());
                row.output_endpoint_name = Some(render.name.into());
                row.output_virtual_cable = render.cable;
                if backend == DeviceBackend::DirectSound {
                    row.output_direct_sound_guid = guid(render);
                }
            }
            match (capture, render) {
                (Some(capture), Some(render)) => {
                    row.container_id = Some(capture.container.into());
                    row.display_name = render.name.into();
                    row.duplex = true;
                }
                (Some(capture), None) => {
                    row.display_name = capture.name.into();
                    row.unavailable_reason = Some(UnavailableReason::CaptureOnly);
                }
                (None, Some(render)) => {
                    row.display_name = render.name.into();
                    row.unavailable_reason = Some(UnavailableReason::RenderOnly);
                }
                (None, None) => unreachable!(),
            }
            rows.push(row);
        }
    }
    for capture in captures.iter().copied() {
        for render in renders.iter().copied() {
            let paired = pairs.iter().copied().any(|(c, r)| {
                c.is_some_and(|c| c.id == capture.id) && r.is_some_and(|r| r.id == render.id)
            });
            if paired {
                continue;
            }
            let mut row = blank(DeviceBackend::WasapiShared);
            row.display_name = format!("{} + {}", capture.name, render.name);
            row.input_endpoint_id = Some(capture.id.into());
            row.output_endpoint_id = Some(render.id.into());
            row.container_id = Some(independent_route_container_id(capture.id, render.id));
            row.input_endpoint_name = Some(capture.name.into());
            row.output_endpoint_name = Some(render.name.into());
            row.input_virtual_cable = capture.cable;
            row.output_virtual_cable = render.cable;
            // As `is_virtual_cable_loop` for two ends that are both known and placed.
            let howls = capture.cable && render.cable && capture.parent == render.parent;
            row.duplex = !howls;
            row.unavailable_reason = howls.then_some(UnavailableReason::VirtualCableLoop);
            rows.push(row);
        }
    }
    for row in &mut rows {
        row.catalog_id = descriptor_catalog_id(row);
    }
    rows
}

/// Through the words of `device_catalog_json` in `JsonUtils.cpp`: its keys, and
/// nothing for what is empty.
fn through_the_wire(rows: &[DeviceDescriptor]) -> DeviceCatalogCache {
    let wire: Vec<_> = rows
        .iter()
        .map(|row| {
            let reason = match row.unavailable_reason {
                Some(UnavailableReason::CaptureOnly) => Some("capture_only"),
                Some(UnavailableReason::RenderOnly) => Some("render_only"),
                Some(UnavailableReason::VirtualCableLoop) => Some("virtual_cable_loop"),
                None => None,
            };
            serde_json::json!({
                "catalog_id": row.catalog_id,
                "backend": row.backend.as_str(),
                "juce_type_name": row.juce_type_name,
                "display_name": row.display_name,
                "input_endpoint_id": row.input_endpoint_id,
                "output_endpoint_id": row.output_endpoint_id,
                "container_id": row.container_id,
                "input_endpoint_name": row.input_endpoint_name,
                "output_endpoint_name": row.output_endpoint_name,
                "input_direct_sound_guid": row.input_direct_sound_guid,
                "output_direct_sound_guid": row.output_direct_sound_guid,
                "input_virtual_cable": row.input_virtual_cable,
                "output_virtual_cable": row.output_virtual_cable,
                "duplex": row.duplex,
                "unavailable_reason": reason,
            })
        })
        .collect();
    let text = serde_json::json!({ "revision": 7, "descriptors": wire }).to_string();
    serde_json::from_str(&text).expect("the list of the engine")
}

/// A route between the two ends, as it was saved while they were one device.
fn old_pair(backend: DeviceBackend) -> AudioDeviceConfig {
    AudioDeviceConfig {
        backend,
        juce_type_name: backend.juce_type_name().into(),
        display_name: PLAYS.into(),
        input_endpoint_id: Some(CABLE_RECORDS.into()),
        output_endpoint_id: Some(CABLE_PLAYS.into()),
        input_endpoint_name: Some(RECORDS.into()),
        output_endpoint_name: Some(PLAYS.into()),
        container_id: Some(SOFTWARE.into()),
        sample_rate_hz: Some(48000),
        buffer_size_samples: None,
        auto_reconnect: true,
        last_layout_fingerprint: Some("test-layout".into()),
        latency_profile: None,
    }
}

/// There each end is a row of its own that cannot be opened, in four audio systems.
/// Only Windows Audio has rows that open with one of them, and the one row for the
/// loop comes after all the others.
#[test]
fn the_lists_work_with_the_rows_that_the_engine_sends() {
    let rows = engine_rows(&machine(), &["Studio USB ASIO"]);
    let known = through_the_wire(&rows);
    assert_eq!(known.descriptors, rows, "the wire keeps every field");
    let loops: Vec<_> = rows
        .iter()
        .filter(|row| row.unavailable_reason == Some(UnavailableReason::VirtualCableLoop))
        .collect();
    assert_eq!(loops.len(), 1);

    // The other cable is one device with two ends, as before, in every audio system.
    let line = |row: &&DeviceDescriptor| {
        row.input_endpoint_id.as_deref() == Some(LINE_RECORDS)
            && row.output_endpoint_id.as_deref() == Some(LINE_PLAYS)
    };
    let line: Vec<_> = rows.iter().filter(line).collect();
    assert!(line.len() == 4 && line.iter().all(|row| row.duplex));

    for backend in crate::devices::MODES {
        let mut p = Picker::default();
        p.set_catalog(known.clone(), None);
        p.set_mode(backend);
        let ids: Vec<_> = p
            .inputs()
            .iter()
            .map(|row| row.input_endpoint_id.clone())
            .collect();
        let shared = backend == DeviceBackend::WasapiShared;
        let listed = p.inputs().iter().any(|row| row.input_virtual_cable);
        assert_eq!(listed, shared, "{backend:?}");
        assert_eq!(p.virtual_cable_offer(None).is_some(), shared, "{backend:?}");
        for id in ids.into_iter().flatten() {
            p.select_input(id.clone());
            // No list has half a device, or a row of another audio system.
            for row in p.inputs().into_iter().chain(p.outputs()) {
                assert_eq!(row.backend, backend);
                assert!(row.input_endpoint_id.is_some() && row.output_endpoint_id.is_some());
                let howls = row.unavailable_reason == Some(UnavailableReason::VirtualCableLoop);
                assert!(row.duplex || howls, "{backend:?}: {}", row.display_name);
            }
            let ends = p
                .outputs()
                .into_iter()
                .filter(|row| row.output_virtual_cable);
            let blocked: Vec<_> = ends
                .map(|row| p.note(row, false, None).expect("a line").blocked)
                .collect();
            let expected: &[bool] = if shared { &[id == CABLE_RECORDS] } else { &[] };
            assert_eq!(blocked, expected, "{backend:?} from {id}");
        }
    }

    // Windows Audio, in both orders. Each end has the name of the other one, which
    // comes from the row for the loop.
    let mut p = Picker::default();
    p.set_catalog(known.clone(), None);
    p.select_input(CABLE_RECORDS.into());
    let before = (p.input.clone(), p.selected.clone());
    p.choose(&loops[0].catalog_id);
    assert_eq!(
        (p.input.clone(), p.selected.clone()),
        before,
        "the loop is never chosen"
    );
    p.select_input(USB_MIC.into());
    let plays = |row: &&DeviceDescriptor| row.output_endpoint_id.as_deref() == Some(CABLE_PLAYS);
    let to_cable = p.outputs().into_iter().find(plays).unwrap().clone();
    let note = p.note(&to_cable, false, None).unwrap();
    assert_eq!(note.words, "Other programs hear this as CABLE Output.");
    let cable = p.virtual_cable(None).unwrap();
    assert_eq!(cable.name, "VB-Audio Virtual Cable");
    assert_eq!(cable.playback, Some(PLAYS));
    assert_eq!(cable.recording.as_deref(), Some(RECORDS));
    assert_eq!(cable.sends, Sends::Can(None));
    p.choose(&to_cable.catalog_id);
    assert_eq!(
        p.device().unwrap().output_endpoint_id.as_deref(),
        Some(CABLE_PLAYS)
    );
    let mut inputs = p.inputs().into_iter();
    let end = inputs.find(|row| row.input_virtual_cable).unwrap();
    let note = p.note(end, true, None).unwrap();
    assert!(note.blocked);
    p.select_input(CABLE_RECORDS.into());
    assert!(p.device().is_none(), "the output is not taken along");

    // What Windows suggests is never one of the ends.
    for (input, output, some) in [
        (USB_MIC, DAC, true),
        (BOARD_MIC, BOARD_OUT, true),
        (CABLE_RECORDS, DAC, false),
        (USB_MIC, CABLE_PLAYS, false),
        (CABLE_RECORDS, CABLE_PLAYS, false),
    ] {
        p.defaults = Some(WindowsPair {
            input: input.into(),
            output: output.into(),
        });
        assert_eq!(p.windows_default().is_some(), some, "{input} {output}");
    }

    // Old settings with both ends do not start in any audio system, and neither the
    // app nor the gate before the engine needs a row of that system to know it.
    for backend in crate::devices::MODES
        .into_iter()
        .filter(|mode| mode.is_split())
    {
        let old = old_pair(backend);
        let (input, output) = (
            old.input_endpoint_id.as_deref(),
            old.output_endpoint_id.as_deref(),
        );
        assert!(is_virtual_cable_loop(&known.descriptors, input, output));
        let request = crate::state::ApplyAudioSessionRequest {
            device: old.clone(),
            capability_revision: None,
            graph: serde_json::json!({}),
        };
        let gate = crate::controls::validate_session_request(&known, None, &request, None);
        let refusal: serde_json::Value = serde_json::from_str(&gate.unwrap_err()).unwrap();
        assert_eq!(refusal["code"], "virtual_cable_loop", "{backend:?}");
        let mut s = State::default();
        // The lists come from the engine after the settings, as when the app opens.
        s.picker.set_catalog(known.clone(), Some(&old));
        s.settings.audio_device = Some(old);
        s.start_audio();
        assert!(!s.started(), "{backend:?}");
        assert_eq!(s.dialog, Dialog::Devices, "{backend:?}");
        let words = crate::controls::messages::VIRTUAL_CABLE_LOOP;
        assert_eq!(s.picker.error.as_deref(), Some(words), "{backend:?}");
    }

    // The extra output has the playback end once, from the row that is only an
    // output, and blocks it for the main input that would record it.
    for (input, howls) in [(USB_MIC, false), (CABLE_RECORDS, true)] {
        let mut s = State::default();
        s.picker.set_catalog(known.clone(), None);
        s.picker.select_input(input.into());
        let to_dac =
            |row: &&DeviceDescriptor| row.duplex && row.output_endpoint_id.as_deref() == Some(DAC);
        let to_dac = s.picker.outputs().into_iter().find(to_dac).unwrap().clone();
        s.picker.choose(&to_dac.catalog_id);
        let mut caps = crate::devices::fixture::caps(&to_dac);
        caps.capability_revision = known.revision;
        assert!(s.picker.accept(caps));
        s.settings.audio_device = s.picker.config();
        assert!(s.settings.audio_device.is_some());
        let ends: Vec<_> = s
            .headphone_choices()
            .into_iter()
            .filter(|row| row.output_endpoint_id.as_deref() == Some(CABLE_PLAYS))
            .collect();
        assert_eq!(ends.len(), 1, "from {input}");
        let note = s.copy_note(ends[0]).expect("it says what it is for");
        assert_eq!(note.blocked, howls, "from {input}: {}", note.words);
    }
}
