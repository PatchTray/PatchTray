//! Opt-in deterministic Rune scenes for layout, input and assistive-technology tests.
//! No engine, network access, device settings or preset directory are used here.
use crate::{
    app::{Dialog, Panel, State, Status},
    devices::fixture::{caps, pair},
    library::Plugin,
    state::DeviceCatalogCache,
};
type Scene = (&'static str, fn(&mut State));
pub const SCENES: &[Scene] = &[
    ("setup", setup),
    ("welcome", welcome),
    ("empty", empty),
    ("first-use", first_use),
    ("editor", editor),
    ("inspect", inspect),
    ("routing", routing),
    ("preferences", preferences),
    ("help", help),
    ("save", save),
    ("file-changed", file_changed),
    ("file-unreadable", file_unreadable),
    ("shortcuts", shortcuts),
    ("account", account),
    ("midi", midi),
    ("devices", devices),
    ("large", large),
    ("updates", updates),
    ("pages", pages),
    ("effect", effect),
    ("headphones", headphones),
    ("monitoring", monitoring),
    ("asio-copy", asio_copy),
    ("studio", studio),
    ("channels", channels),
    ("about", about),
    ("notices", notices),
];
fn empty(s: &mut State) {
    s.ready = true;
    let descriptors = ["USB microphone", "Line in (USB Audio)", "Microphone array"]
        .into_iter()
        .flat_map(|i| {
            ["Headphones (USB DAC)", "Speakers (Realtek Audio)"]
                .into_iter()
                .map(move |o| pair(i, o))
        })
        .collect();
    s.picker.set_catalog(
        DeviceCatalogCache {
            revision: 1,
            descriptors,
        },
        None,
    );
    s.picker.defaults = Some(crate::devices::WindowsPair {
        input: "USB microphone".into(),
        output: "Headphones (USB DAC)".into(),
    });
    s.sync_graph();
}
fn setup(s: &mut State) {
    empty(s);
    s.open(Dialog::Devices);
}
fn welcome(s: &mut State) {
    setup(s);
    s.prefill_setup();
}
fn devices(s: &mut State) {
    setup(s);
    let row = s.picker.catalog.descriptors[0].clone();
    s.picker.choose(&row.catalog_id);
    s.picker.accept(caps(&row));
}
fn channels(s: &mut State) {
    use crate::{audio_config::DeviceBinding, graph::Graph};
    devices(s);
    let mut graph = Graph::default();
    let a = graph.add_io(true, DeviceBinding::stereo([8, 9])).unwrap();
    let b = graph
        .add_io(false, DeviceBinding::stereo([16, 17]))
        .unwrap();
    graph.node_mut(&a).unwrap().name = "Studio mic".into();
    graph.node_mut(&b).unwrap().name = "Monitor send".into();
    graph.connect(&a, &b).unwrap();
    s.files.current = Some("Broadcast".into());
    s.editor.load(graph);
    s.sync_graph();
    s.picker
        .caps
        .as_mut()
        .unwrap()
        .input_channel_names
        .truncate(1);
    s.set_device(false);
}
fn studio(s: &mut State) {
    setup(s);
    let mut descriptors = vec![];
    for input in [
        "Microphone (USB PnP Sound Device)",
        "Microphone array (USB Audio)",
        "USB microphone",
        "Line in (Studio USB Interface)",
        "Webcam microphone",
        "CABLE Output",
        "Line 3",
        "Digital audio in",
    ] {
        for output in [
            "Speakers (USB Audio)",
            "Headphones (USB DAC)",
            "CABLE Input",
            "HDMI 1",
            "Speakers (Realtek Audio)",
            "HDMI 2",
            "Bluetooth headset",
            "Monitor speakers",
        ] {
            descriptors.push(pair(input, output));
        }
    }
    s.picker.catalog.descriptors = descriptors;
    s.use_windows_devices();
}
fn editor(s: &mut State) {
    devices(s);
    s.set_device(false);
    s.message.clear();
    s.files.plugins = [
        "Compressor",
        "De-esser",
        "Echo",
        "Equalizer",
        "Gate",
        "Limiter",
        "Optical compressor",
        "Reverb",
        "Stereo delay",
        "Tuner",
    ]
    .into_iter()
    .map(|name| Plugin {
        name: name.into(),
        path: format!("C:/VST3/{name}.vst3"),
        vendor: Some("Studio".into()),
    })
    .collect();
    s.files.found = s.files.plugins.len();
    s.files.current = Some("Broadcast".into());
    let mut graph = s.editor.graph.clone();
    let id = graph
        .insert_plugin("C:/VST3/Compressor.vst3", "Compressor", None)
        .unwrap();
    s.editor.load(graph);
    s.sync_graph();
    crate::pages::fixture::compressor(s, &id);
    s.warm_pages();
    s.session.running = true;
    s.session.status = Status::Live;
    s.session.rate = 48000;
    s.session.buffer = 256;
    s.session.latency = Some(14.7);
    s.session.device = s.settings.audio_device.clone();
    s.session.committed = Some(s.editor.graph.clone());
    s.levels.ingest(3,r#"{"cpu_load":0.047,"peak_load":0.11,"headroom_us":1200,"xrun_count":0,"device_xrun_count":0,"dsp_xrun_count":0,"callback_count":200,"xrun":false}"#);
    s.levels.ingest(18,r#"{"generation":1,"inputs":[{"channel":0,"peak":0.25,"rms":0.1,"clipped":false}],"outputs":[{"channel":0,"peak":0.15,"rms":0.09,"clipped":false},{"channel":1,"peak":0.15,"rms":0.09,"clipped":false}]}"#);
}
/// A clean install after choosing devices: a direct route, no saved patch and
/// only the included effect in the library.
fn first_use(s: &mut State) {
    devices(s);
    s.set_device(false);
    s.clear_notice();
    s.files.plugins = vec![crate::library::voice::fixture()];
    s.files.found = 1;
}
fn inspect(s: &mut State) {
    editor(s);
    let id = s.editor.graph.nodes[0].id.clone();
    s.select(&id, false);
}
fn routing(s: &mut State) {
    editor(s);
    s.panel(Panel::Routing);
}
fn preferences(s: &mut State) {
    editor(s);
    s.open(Dialog::Preferences);
}
fn help(s: &mut State) {
    editor(s);
    s.open(Dialog::Help);
}
fn about(s: &mut State) {
    editor(s);
    s.open(Dialog::About);
}
fn notices(s: &mut State) {
    about(s);
    s.support.notices = Some(Ok(crate::app::support::Book::from_text(
        &"Native dependency\nAn example of a bundled notice.\n".repeat(220),
    )));
    s.open(Dialog::Notices);
}
fn save(s: &mut State) {
    editor(s);
    s.open(Dialog::Save);
}
/// Save and quit, held because the preset's file is not the version it was
/// opened from. Nothing is read or written: the reason is given here.
fn held_save(s: &mut State, name: &str, conflict: crate::storage::Conflict) {
    use crate::app::{AfterSave, HeldSave};
    editor(s);
    s.files.current = Some(name.into());
    s.editor.lose_file();
    s.open(Dialog::Overwrite);
    s.files.target = name.into();
    s.files.after_save = Some(AfterSave::Quit);
    s.files.held_save = Some(HeldSave {
        conflict,
        with_capture: true,
        switch_held: false,
    });
}
fn file_changed(s: &mut State) {
    held_save(s, "Broadcast", crate::storage::Conflict::Changed);
}
/// The longest text: the name appears in the explanation and in the reason.
fn file_unreadable(s: &mut State) {
    let name =
        "Sunday service - main hall, two vocals, acoustic guitar and stream mix (after rehearsal)";
    let reason = format!("could not read preset {name}: The process cannot access the file because it is being used by another process. (os error 32)");
    held_save(s, name, crate::storage::Conflict::Unreadable(reason));
}
fn shortcuts(s: &mut State) {
    editor(s);
    s.open(Dialog::Shortcuts);
}
fn account(s: &mut State) {
    editor(s);
    s.open(Dialog::License);
}
fn midi(s: &mut State) {
    editor(s);
    s.panel(Panel::Midi);
}
fn headphones(s: &mut State) {
    editor(s);
    let cable = pair("USB microphone", "CABLE Input");
    s.picker.catalog.descriptors.push(cable.clone());
    s.picker.choose(&cable.catalog_id);
    s.picker.accept(caps(&cable));
    s.settings.audio_device = s.picker.config();
    s.session.device = s.settings.audio_device.clone();
    s.session.caps = s.picker.caps.clone();
    s.open(Dialog::Headphones);
}
fn monitoring(s: &mut State) {
    headphones(s);
    s.simulate_headphones();
}
fn asio_copy(s: &mut State) {
    use crate::audio_config::{DeviceBackend, UnavailableReason};
    editor(s);
    let mut device = s.session.device.clone().unwrap();
    device.backend = DeviceBackend::Asio;
    device.juce_type_name = "ASIO".into();
    device.display_name = "Studio Interface ASIO".into();
    device.input_endpoint_id = None;
    device.output_endpoint_id = None;
    device.container_id = None;
    s.settings.audio_device = Some(device.clone());
    s.session.device = Some(device);
    s.picker.catalog.descriptors = [
        "Headphones",
        "Monitor",
        "Speakers",
        "HDMI",
        "USB DAC",
        "CABLE Input",
        "Optical",
    ]
    .into_iter()
    .map(|name| {
        let mut output = pair("unused", name);
        output.input_endpoint_id = None;
        output.input_endpoint_name = None;
        output.duplex = false;
        output.unavailable_reason = Some(UnavailableReason::RenderOnly);
        output
    })
    .collect();
    s.open(Dialog::Headphones);
}
fn large(s: &mut State) {
    inspect(s);
    s.settings.preferences.ui_scale = 150;
}
fn updates(s: &mut State) {
    use crate::updates::{fixture, Step};
    editor(s);
    s.updates.step = Step::Available(fixture::release(fixture::SIGNATURE));
    s.open(Dialog::Updates);
}
fn pages(s: &mut State) {
    crate::pages::fixture::open(s, 18);
}
fn effect(s: &mut State) {
    editor(s);
    let id = s
        .editor
        .graph
        .nodes
        .iter()
        .find(|n| n.kind == crate::graph::Kind::Plugin)
        .unwrap()
        .id
        .clone();
    s.select(&id, false);
}

#[cfg(test)]
mod tests;

/// Headless CPU cost of a meter tick, layout and retained display-list update.
/// No GPU readback, driver, scanner or license service. The real callback is
/// timed separately by JUCE. To compare changes, run the same release binary
/// several times on an otherwise idle machine.
pub fn measure() {
    use rune::{App, AppSpec, Env};
    use std::time::Instant;
    fn many(s: &mut State) {
        editor(s);
        let mut graph = s.editor.graph.clone();
        for i in 1..24 {
            let name = format!("Processor {i}");
            graph
                .insert_plugin(&format!("C:/Fx/{name}.vst3"), &name, None)
                .unwrap();
        }
        // A compact grid keeps the complete patch in view, including the
        // long cables at the end of each row.
        for (i, n) in graph.nodes.iter_mut().enumerate() {
            n.x = (i % 6) as f32 * 290.;
            n.y = (i / 6) as f32 * 190.;
        }
        s.editor.load(graph);
        s.sync_graph();
        s.files.plugins = (0..5000)
            .map(|i| Plugin {
                name: format!("Processor {i:04}"),
                path: format!("C:/Fx/{i}.vst3"),
                vendor: Some("Studio".into()),
            })
            .collect();
    }
    fn search(s: &mut State) {
        many(s);
        s.files.filter = rune::TextEdit::new("process");
    }
    fn params(s: &mut State) {
        crate::pages::fixture::open(s, 2048);
        s.dismiss();
        s.inspector = true;
        s.session.running = true;
        s.session.status = Status::Live;
        s.param_search = rune::TextEdit::new("control 2");
        s.refresh_visible_params();
    }
    for (name, scene) in [
        ("editor", editor as fn(&mut State)),
        ("large-library", many),
        ("filtered-library", search),
        ("filtered-parameters", params),
    ] {
        let size = (1280., 800.);
        let app = App::new(AppSpec {
            poll: Some(State::poll),
            ..AppSpec::new("Frame test", size, State::default, crate::ui::view)
        })
        .init(move || {
            let mut s = State::default();
            scene(&mut s);
            s
        });
        let mut rt = app.headless_runtime(size, Env::new(true, 1.));
        rt.frame(0.);
        let mut frames = Vec::with_capacity(240);
        for tick in 0..260 {
            let peak = (1 + tick % 40) as f32 / 40.;
            let data=serde_json::json!({"generation":1,"inputs":[{"channel":0,"peak":peak,"rms":0.1,"clipped":false}],
                "outputs":[{"channel":0,"peak":peak/2.,"rms":0.06,"clipped":false},{"channel":1,"peak":peak/2.,"rms":0.06,"clipped":false}]}).to_string();
            let start = Instant::now();
            rt.update(|s, _| {
                s.levels.ingest(18, &data);
            });
            std::hint::black_box(rt.frame(1. / 30.));
            if tick >= 20 {
                frames.push(start.elapsed().as_micros() as u64);
            }
        }
        frames.sort_unstable();
        println!(
            "{}",
            serde_json::json!({"case":name,"frames":frames.len(),"median_us":frames[120],
            "p95_us":frames[227],"p99_us":frames[237],"max_us":frames[239]})
        );
    }
}
