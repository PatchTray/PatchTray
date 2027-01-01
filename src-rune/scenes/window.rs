//! The main window: the strip, its messages, the sidebar and the cards.
use super::*;
use crate::{
    audio_config::{DeviceBackend, DeviceBinding},
    editor::Camera,
    graph::{Graph, Kind, MIN_KNOB_ZOOM},
    plugin_probe::PluginQuarantineRecord,
};
use serde_json::json;

/// What the engine says about its load, with this many dropouts so far.
fn load(s: &mut State, dropouts: u64) {
    let report = json!({ "cpu_load": 0.612, "peak_load": 0.97, "headroom_us": 160,
        "xrun_count": dropouts, "device_xrun_count": 0, "dsp_xrun_count": dropouts,
        "callback_count": 4000, "xrun": false });
    s.levels.ingest(3, &report.to_string());
}
/// Full scale at the input and at the left output.
fn clip(s: &mut State) {
    let channel = |at: u32, peak: f32| json!({ "channel": at, "peak": peak, "rms": peak / 2.5, "clipped": peak >= 1. });
    let peaks = json!({ "generation": 1, "inputs": [channel(0, 1.2)],
        "outputs": [channel(0, 1.05), channel(1, 0.7)] });
    s.levels.ingest(18, &peaks.to_string());
}
/// Audio is not running any more, as the engine reports it.
fn silence(s: &mut State, status: Status) {
    s.session.running = false;
    s.session.status = status;
    s.session.latencies.clear();
    s.session.plugin_latency = 0;
    let stopped = json!({ "status": "Stopped" });
    s.levels.ingest(7, &stopped.to_string());
}
/// The live patch runs on the Insert driver of VoiceMeeter, whose switches do
/// not match it. The warnings are the ones that the application writes.
fn on_inserts(s: &mut State) {
    let mut device = s.session.device.clone().unwrap();
    device.backend = DeviceBackend::Asio;
    device.juce_type_name = "ASIO".into();
    device.display_name = "Voicemeeter Insert Virtual ASIO".into();
    (device.input_endpoint_id, device.input_endpoint_name) = (None, None);
    (device.output_endpoint_id, device.output_endpoint_name) = (None, None);
    device.container_id = None;
    let mut switches = vec![false; 22];
    switches[0] = true;
    s.inserts.ingest(
        json!({ "status": "connected", "voicemeeter_type": 2, "option_sample_rate_hz": 48000,
        "a1_device_name": null, "a1_sample_rate_hz": 48000, "patch_insert": switches,
        "observation_generation": 1 }),
    );
    s.insert_warnings = s.inserts.warnings(&device, &s.editor.graph);
    assert!(!s.insert_warnings.is_empty());
    s.settings.audio_device = Some(device.clone());
    s.session.device = Some(device);
}

/// Everything that the strip can warn of at once. The sidebar is closed, or it
/// would have the levels and their flags.
pub(super) fn clipped(s: &mut State) {
    use crate::updates::{fixture, Step};
    editor(s);
    s.sidebar = false;
    load(s, 7);
    clip(s);
    on_inserts(s);
    s.updates.step = Step::Available(fixture::release(fixture::SIGNATURE));
    s.toggle_update_checks();
}
/// The same levels beside the faders, and the load in full.
pub(super) fn clipped_sidebar(s: &mut State) {
    editor(s);
    s.telemetry = true;
    s.faders = Some(true);
    load(s, 7);
    clip(s);
}

/// Lays the message out once. Only then it is known how much of it fits, and the
/// button for the rest is there in a small window.
fn laid_out(s: &mut State) {
    menus::press(s, |_| {});
}
/// Longer than the strip of a message, as what a plug-in says itself can be.
pub(super) fn long_error(s: &mut State) {
    editor(s);
    s.fail(
        "Compressor — The plug-in could not be loaded. It reported: “The shared component of this product was not found. \
        Expected C:/Program Files/Common Files/Example Audio/Shared Components/Dynamics Engine/4.2/dynamics-engine-x64.dll. \
        Run the installer of the product again and choose Repair. If the message comes back, remove the product, restart the \
        computer and install it for all users. On computers without a connection to the internet, the license file has to be \
        copied by hand to C:/ProgramData/Example Audio/Licenses before the plug-in is opened for the first time. The log of \
        the installer is in C:/Users/Public/Documents/Example Audio/Logs, and the support team asks for it with every \
        request. Error 0x8007007E in module loader, stage two of four.” The previous route is still live.",
    );
    laid_out(s);
}
/// In a small window it leaves `all notes off` in sight.
pub(super) fn midi_error(s: &mut State) {
    long_error(s);
    s.panel(Panel::Midi);
}
/// The first start with settings from the older edition.
pub(super) fn settings_offer(s: &mut State) {
    editor(s);
    silence(s, Status::Stopped);
    s.session.committed = None;
    s.session.device = None;
    s.notice("Settings imported. Audio starts manually. To enable automatic start, save a preset and start it once.");
    s.show_startup_settings = true;
    s.notice_expiry = None;
    laid_out(s);
}
/// The driver never answered to Stop. The message has the way to try again.
pub(super) fn stop_unconfirmed(s: &mut State) {
    editor(s);
    silence(s, Status::Stopping);
    s.fail("The driver has not confirmed that audio stopped. Choose Retry stop or quit PatchTray. No device switch will run.");
    laid_out(s);
}

pub(super) fn collapsed(s: &mut State) {
    editor(s);
    s.sidebar = false;
}
/// The first look for plug-ins, before it has a list to show.
pub(super) fn scan(s: &mut State) {
    editor(s);
    s.files.plugins.clear();
    s.files.index = Default::default();
    s.files.scan_id += 1;
    s.files.scanning = true;
    s.files.found = 37;
}
/// What the check of a plug-in says of one that crashed in it.
pub(super) fn crash(path: &str) -> String {
    format!("{path} crashed or exited abnormally during VST3 preflight (48000 Hz, 256 samples, 2 in/2 out)")
}
/// The records of a plug-in that the user blocked and of one that crashed, as
/// the check writes them.
pub(super) fn by_hand(path: &str) -> PluginQuarantineRecord {
    record(path, "manual", "disabled by user".into())
}
pub(super) fn crashed(path: &str) -> PluginQuarantineRecord {
    record(path, "crash", crash(path))
}
fn record(path: &str, status: &str, reason: String) -> PluginQuarantineRecord {
    let manual = status == "manual";
    PluginQuarantineRecord {
        path: path.into(),
        fingerprint: String::new(),
        probe_status: status.into(),
        stage: if manual { "manual" } else { "process" }.into(),
        reason,
        updated_at_ms: 0,
        manual,
    }
}
/// One that the user blocked, with its options open, and one that crashed.
pub(super) fn library_blocked(s: &mut State) {
    editor(s);
    let off = "C:/VST3/De-esser.vst3";
    s.files.quarantine = vec![by_hand(off), crashed("C:/VST3/Gate.vst3")];
    s.files.selected_plugin = Some(off.into());
}

/// Puts more plug-ins of the library at the end of the live patch.
fn chain(s: &mut State, names: &[&str]) -> Vec<String> {
    let mut graph = s.editor.graph.clone();
    let add = |name: &&str| {
        let path = format!("C:/VST3/{name}.vst3");
        graph.insert_plugin(&path, name, None).unwrap()
    };
    let ids = names.iter().map(add).collect();
    applied(s, graph);
    ids
}
/// The patch on the board, which is also what the engine runs.
fn applied(s: &mut State, graph: Graph) {
    s.editor.load(graph);
    s.sync_graph();
    s.session.committed = Some(s.editor.graph.clone());
}

/// One card of each state that a patch without problems has.
pub(super) fn cards(s: &mut State) {
    editor(s);
    let ids = chain(s, &["Gate", "Limiter"]);
    let compressor = plugin(s);
    let mut graph = s.editor.graph.clone();
    graph.node_mut(&compressor).unwrap().bypassed = true;
    graph.node_mut(&ids[0]).unwrap().muted = true;
    applied(s, graph);
    delay(s, &ids[1]);
}
/// The plug-in holds the sound back by 512 samples, as the engine reports it.
fn delay(s: &mut State, id: &str) {
    s.session.latencies.insert(id.into(), 512);
    s.session.plugin_latency = 512;
}
/// The same on a card that is large enough to say so itself.
pub(super) fn latency(s: &mut State) {
    editor(s);
    let id = plugin(s);
    delay(s, &id);
}
/// The plug-in has its own window open, which the card and the inspector show.
pub(super) fn editor_open(s: &mut State) {
    editor(s);
    let id = plugin(s);
    crate::ui::pretend_window(id);
}
/// A second effect did not load, so the route without it plays on.
pub(super) fn failed_live(s: &mut State) {
    editor(s);
    let mut graph = s.editor.graph.clone();
    let path = "C:/VST3/Gate.vst3";
    let id = graph.insert_plugin(path, "Gate", None).unwrap();
    s.editor.load(graph);
    s.sync_graph();
    s.session.changed = true;
    let error = "unable to fingerprint VST3 package: The system cannot find the file specified. (os error 2)";
    s.fail(format!("Gate — {error}"));
    s.session.failed_plugin = Some((id, path.into(), error.into()));
    laid_out(s);
}
/// The user blocked an effect of the route that plays. It is heard until the
/// next apply.
pub(super) fn blocked_live(s: &mut State) {
    editor(s);
    let path = s.editor.graph.node(&plugin(s)).unwrap().path.clone();
    s.files.quarantine = vec![by_hand(&path)];
    laid_out(s);
}
/// A start that ended at a plug-in whose file is gone.
pub(super) fn failed(s: &mut State) {
    editor(s);
    silence(s, Status::Stopped);
    s.session.committed = None;
    s.session.device = None;
    let node = s.editor.graph.node(&plugin(s)).unwrap().clone();
    s.files.plugins.retain(|p| p.path != node.path);
    s.files.found = s.files.plugins.len();
    let error = "unable to fingerprint VST3 package: The system cannot find the file specified. (os error 2)";
    s.fail(format!("{} — {error}", node.name));
    s.session.failed_plugin = Some((node.id, node.path, error.into()));
    laid_out(s);
}
/// The same, but the plug-in crashed, and is not tried again.
pub(super) fn blocked(s: &mut State) {
    editor(s);
    silence(s, Status::Stopped);
    s.session.committed = None;
    s.session.device = None;
    let node = s.editor.graph.node(&plugin(s)).unwrap().clone();
    let error = crash(&node.path);
    s.files.quarantine = vec![crashed(&node.path)];
    s.fail(format!("{} — {error}", node.name));
    s.session.failed_plugin = Some((node.id, node.path, error));
    laid_out(s);
}
/// A plug-in stopped working while audio went on.
pub(super) fn stopped_plugin(s: &mut State) {
    editor(s);
    let faults = json!({ "nodes": [{ "node_id": plugin(s), "fault": 1 }] });
    assert!(s.plugin_faults(&faults.to_string()));
    laid_out(s);
}
/// The microphone was unplugged. PatchTray waits for it.
pub(super) fn lost(s: &mut State) {
    editor(s);
    silence(s, Status::Lost);
    s.fail("Audio disconnected. Check the devices and reconnect.");
    laid_out(s);
}

/// A control of a plug-in: its name, its short name, where it is and what the
/// plug-in calls that.
type Control<'a> = (&'a str, &'a str, f64, &'a str);
/// What the engine answers when it is asked for the controls of the plug-ins.
fn controls(s: &mut State, sets: &[(&str, &[Control])]) {
    s.params.graph_applied();
    for command in s.params.take_commands() {
        let request: serde_json::Value = serde_json::from_str(&command.payload).unwrap();
        let node = request["node_id"].as_str().unwrap_or_default();
        let Some((_, set)) = sets.iter().find(|(id, _)| *id == node) else {
            continue;
        };
        let started = json!({ "schema_version": 2, "node_id": node, "plugin_generation": "5",
            "catalog_revision": 1, "status": "discovering", "phase": "catalog",
            "request_token": request["request_token"] });
        s.params.ingest(23, &started.to_string());
        let all = set.iter().enumerate();
        let all = all.map(|(id, (title, short, value, text))| {
            json!({ "id": id, "title": title, "shortTitle": short, "units": "", "stepCount": 0,
                "defaultValueNormalized": 0.5, "currentValueNormalized": value,
                "currentValuePlain": text, "flags": 1, "widgetType": "Knob", "taper": "Linear",
                "isCurated": true, "isHydrated": true, "unitId": 0, "unitName": "" })
        });
        let catalog = json!({ "schema_version": 2, "node_id": node, "plugin_generation": "5",
            "catalog_revision": 1, "params": all.collect::<Vec<_>>() });
        assert!(s.params.ingest(13, &catalog.to_string()));
    }
    s.warm_pages();
}
/// Three plug-ins beside each other, with one, three and six controls. The view
/// is at its full size: the whole patch would only fit without the knobs.
pub(super) fn knobs(s: &mut State) {
    editor(s);
    s.sidebar = false;
    let mut graph = s.editor.graph.clone();
    graph.remove(&plugin(s));
    let input = graph.nodes.iter().find(|n| n.kind == Kind::Input);
    let input = input.unwrap().id.clone();
    let output = graph.nodes.iter().find(|n| n.kind == Kind::Output);
    let output = output.unwrap().id.clone();
    if graph.connections.is_empty() {
        graph.connect(&input, &output).unwrap();
    }
    s.editor.load(graph);
    let ids = chain(s, &["Limiter", "Gate", "Equalizer"]);
    controls(
        s,
        &[
            (&ids[0], &[("Ceiling", "Ceiling", 0.9, "−0.3 dB")]),
            (
                &ids[1],
                &[
                    ("Threshold", "Thresh", 0.3, "−42 dB"),
                    ("Attack", "Attack", 0.1, "1 ms"),
                    ("Release", "Release", 0.5, "120 ms"),
                ],
            ),
            (
                &ids[2],
                &[
                    ("Low gain", "Low", 0.42, "−1.5 dB"),
                    ("Low frequency", "Low freq", 0.2, "120 Hz"),
                    ("Mid gain", "Mid", 0.6, "+2 dB"),
                    ("Mid frequency", "Mid freq", 0.55, "1.8 kHz"),
                    ("High gain", "High", 0.55, "+1 dB"),
                    ("High frequency", "Hi freq", 0.8, "9 kHz"),
                ],
            ),
        ],
    );
    menus::press(s, |window| {
        window.update(|s, _| s.editor.zoom(1. / s.editor.resolved().zoom));
    });
}
/// A plug-in with a control of every kind that a card can draw. Its card is in the
/// middle of the board, or one of its dials in a window that is too small for it.
/// What does not grow with a card is the wrong size here, and right at 100 %.
fn every_kind(s: &mut State, zoom: f32) {
    editor(s);
    s.sidebar = false;
    let id = plugin(s);
    let mut graph = s.editor.graph.clone();
    let drive = json!({ "type": "node_param", "node_id": id, "param_id": 0 });
    let turned = midi::record(
        "1",
        midi::HERE,
        json!({ "kind": "cc", "number": 21 }),
        drive,
    );
    graph.set_metadata("midi_control_bindings", Some(json!([turned])));
    s.midi.inputs = vec![midi::input(midi::HERE[0], midi::HERE[1])];
    applied(s, graph);
    s.params = Default::default();
    s.sync_graph();
    let set: &[Control] = &[
        ("Drive", "Drive", 0.7, "7.0"),
        ("Balance", "Balance", 0.25, "50 L"),
        ("Character", "Char", 3. / 7., "Tape"),
        ("Limiter", "Limit", 1., "On"),
        ("Detector", "Detect", 0.5, "RMS"),
        ("Gain reduction", "Reduction", 0., ""),
    ];
    controls(s, &[(&id, set)]);
    let kinds = json!({ "schema_version": 1, "node_id": id, "plugin_generation": "5",
        "catalog_revision": 1, "patches": [
            { "id": 1, "taper": "Bipolar" },
            { "id": 2, "widgetType": "Dropdown", "discreteOptions":
                ["Clean", "Warm", "Tube", "Tape", "Fuzz", "Fold", "Clip", "Crush"] },
            { "id": 3, "widgetType": "Toggle" },
            { "id": 4, "widgetType": "Segmented", "discreteOptions": ["Peak", "RMS", "Both"] },
            { "id": 5, "widgetType": "Meter" }] });
    assert!(s.params.ingest(24, &kinds.to_string()));
    let level = json!({ "node_id": id, "meters": [
        { "param_id": 5, "value_norm": 0.6, "plain": "-7.2 dB" }] });
    assert!(s.levels.ingest(15, &level.to_string()));
    menus::press(s, |window| {
        window.update(move |s, _| {
            let [left, top, right, bottom] = s.editor.graph.node(&id).unwrap().rect(zoom);
            let (w, h) = s.editor.viewport.get();
            let mut at = [(left + right) / 2., (top + bottom) / 2., w / 2., h / 2.];
            if w < (right - left) * zoom {
                // The dial at the left of the second line, above the commands.
                at = [left + 89., top + 176., w / 2., h * 0.3];
            }
            let (x, y) = (at[2] - at[0] * zoom, at[3] - at[1] * zoom);
            s.editor.camera = Camera { zoom, x, y };
        });
    });
}
/// As large as a card can be.
pub(super) fn zoom_most(s: &mut State) {
    every_kind(s, 2.);
}
/// The controls end between two pixels.
pub(super) fn zoom_between(s: &mut State) {
    every_kind(s, 1.47);
}
/// As small as a card with its controls can be.
pub(super) fn zoom_least(s: &mut State) {
    every_kind(s, MIN_KNOB_ZOOM);
}
/// Names as some plug-ins really have them, on the card and in the inspector.
pub(super) fn long_names(s: &mut State) {
    editor(s);
    let id = plugin(s);
    let name = "Vintage Program Equalizer and Dynamic Range Processor MkII (Mastering Edition)";
    let mut graph = s.editor.graph.clone();
    graph.node_mut(&id).unwrap().name = name.into();
    applied(s, graph);
    s.params = Default::default();
    s.sync_graph();
    controls(
        s,
        &[(
            &id,
            &[
                (
                    "Low frequency shelf boost amount",
                    "Low frequency shelf boost amount",
                    0.42,
                    "−1.5 dB at 60 Hz",
                ),
                (
                    "Sidechain high-pass filter frequency",
                    "Sidechain high-pass filter frequency",
                    0.2,
                    "120.00 Hz",
                ),
                (
                    "Program dependent release time",
                    "Program dependent release time",
                    0.6,
                    "1234.56 milliseconds",
                ),
                (
                    "Harmonic saturation character",
                    "Harmonic saturation character",
                    0.55,
                    "Transformer and tube",
                ),
                (
                    "Stereo width below crossover",
                    "Stereo width below crossover",
                    0.55,
                    "100.0 percent",
                ),
                (
                    "Output trim after limiter",
                    "Output trim after limiter",
                    0.8,
                    "−12.00 dBFS",
                ),
            ],
        )],
    );
    s.select(&id, false);
}
/// Two voices with four effects each. The whole patch only fits as an overview.
pub(super) fn dozen(s: &mut State) {
    editor(s);
    let mut graph = Graph::default();
    let voices = [
        ["Gate", "De-esser", "Compressor", "Equalizer"],
        ["Tuner", "Optical compressor", "Stereo delay", "Reverb"],
    ];
    for (channel, effects) in voices.into_iter().enumerate() {
        let binding = || DeviceBinding::mono(channel as u32);
        let mut last = graph.add_io(true, binding()).unwrap();
        for name in effects {
            let path = format!("C:/VST3/{name}.vst3");
            let next = graph.add_plugin(&path, name).unwrap();
            graph.connect(&last, &next).unwrap();
            last = next;
        }
        let output = graph.add_io(false, binding()).unwrap();
        graph.connect(&last, &output).unwrap();
    }
    graph.auto_layout();
    applied(s, graph);
    s.minimap = true;
}
/// A cable on its way from the input, with its end where the pointer would be.
pub(super) fn cable(s: &mut State) {
    editor(s);
    s.sidebar = false;
    let input = s.editor.graph.nodes.iter().find(|n| n.kind == Kind::Input);
    s.editor.patching = Some(input.unwrap().id.clone());
    s.editor.cursor = Some((300., 60.));
}
