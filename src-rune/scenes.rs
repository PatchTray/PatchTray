//! Opt-in deterministic Rune scenes for layout, input and assistive-technology tests.
//! No engine, network access, device settings or preset directory are used here.
use crate::{
    app::{Dialog, Panel, State, Status},
    devices::fixture::{caps, pair},
    library::Plugin,
    state::DeviceCatalogCache,
};
mod guide;
mod menus;
mod midi;
mod questions;
mod routes;
mod settings;
mod virtual_cable;
mod window;

type Scene = (&'static str, fn(&mut State));
/// Each is described in `docs/rune.md`.
pub const SCENES: &[Scene] = &[
    ("setup", setup),
    ("welcome", welcome),
    ("empty", empty),
    ("first-use", first_use),
    ("presets", no_presets),
    ("editor", editor),
    ("inspect", inspect),
    ("routing", routing),
    ("preferences", preferences),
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
    ("selected", selected),
    ("headphones", headphones),
    ("monitoring", monitoring),
    ("asio-copy", asio_copy),
    ("studio", studio),
    ("channels", channels),
    ("about", about),
    ("notices", notices),
    // The main window.
    ("clipped", window::clipped),
    ("clipped-sidebar", window::clipped_sidebar),
    ("long-error", window::long_error),
    ("midi-error", window::midi_error),
    ("settings-offer", window::settings_offer),
    ("stop-unconfirmed", window::stop_unconfirmed),
    ("collapsed", window::collapsed),
    ("scan", window::scan),
    ("library-blocked", window::library_blocked),
    ("cards", window::cards),
    ("latency", window::latency),
    ("editor-open", window::editor_open),
    ("failed-live", window::failed_live),
    ("blocked-live", window::blocked_live),
    ("failed", window::failed),
    ("blocked", window::blocked),
    ("stopped-plugin", window::stopped_plugin),
    ("lost", window::lost),
    ("knobs", window::knobs),
    ("zoom-200", window::zoom_most),
    ("zoom-147", window::zoom_between),
    ("zoom-75", window::zoom_least),
    ("long-names", window::long_names),
    ("dozen", window::dozen),
    ("cable", window::cable),
    // The quick guide on the window.
    ("coach-offer", guide::offer),
    ("coach-offer-full", guide::offer_full),
    ("coach-start", guide::start),
    ("coach-add", guide::add),
    ("coach-add-search", guide::add_search),
    ("coach-add-below", guide::add_below),
    ("coach-add-page", guide::add_page),
    ("coach-add-beside", guide::add_beside),
    ("coach-add-apart", guide::add_apart),
    ("coach-add-error", guide::add_error),
    ("coach-compare", guide::compare),
    ("coach-compare-off", guide::compare_off),
    ("coach-compare-muted", guide::compare_muted),
    ("coach-compare-lost", guide::compare_lost),
    ("coach-compare-stopped", guide::compare_stopped),
    ("coach-save", guide::save),
    ("coach-save-named", guide::save_named),
    ("coach-save-insert", guide::save_insert),
    ("coach-share", guide::share),
    ("coach-share-list", guide::share_list),
    ("coach-share-asio", guide::share_asio),
    ("coach-missing", guide::missing),
    ("coach-dialog", guide::dialog),
    ("coach-complete", guide::complete),
    ("coach-left", guide::left),
    // Menus.
    ("menu-preset", menus::preset),
    ("menu-save", menus::save),
    ("menu-card", menus::card),
    ("menu-card-long", menus::card_long),
    ("menu-canvas", menus::canvas),
    ("menu-plugins", menus::plugins),
    ("menu-review", menus::review),
    ("menu-guide", menus::guide),
    ("menu-library", menus::library),
    ("menu-cable", menus::cable),
    // MIDI controls.
    ("mappings", midi::mappings),
    ("midi-idle", midi::idle),
    ("midi-page", midi::page),
    ("learn-picker", midi::picker),
    ("learn-listening", midi::listening),
    ("learn-ended", midi::ended),
    ("learn-sources", midi::sources),
    ("learn-found", midi::found),
    ("learn-refused", midi::refused),
    ("learn-taken", midi::taken),
    ("mapping", midi::mapping),
    ("mapping-retarget", midi::retarget),
    ("mapping-remove", midi::remove),
    // The other pages of the settings.
    ("folders", settings::folders),
    ("blocked-files", settings::blocked_files),
    ("blocked-none", settings::blocked_none),
    ("account-pro", settings::pro),
    ("account-lapsed", settings::lapsed),
    ("account-managed", settings::managed),
    ("account-managed-pro", settings::managed_pro),
    ("account-working", settings::activating),
    ("account-error", settings::account_error),
    ("account-recover", settings::recover),
    ("account-code", settings::recovery_code),
    ("account-deactivate", settings::deactivate),
    ("update-idle", settings::update_idle),
    ("update-checking", settings::update_checking),
    ("update-none", settings::update_none),
    ("update-current", settings::update_current),
    ("update-downloading", settings::update_downloading),
    ("update-ready", settings::update_ready),
    ("update-saving", settings::update_saving),
    ("update-saved", settings::update_saved),
    ("update-failed", settings::update_failed),
    ("shortcuts-changed", settings::shortcuts_changed),
    ("shortcut-recording", settings::shortcut_recording),
    ("shortcut-conflict", settings::shortcut_conflict),
    ("shortcuts-reset", settings::shortcuts_reset),
    ("pages-live", settings::pages_live),
    // Devices, channels and the extra output.
    ("setup-details", routes::setup_details),
    ("setup-error", routes::setup_error),
    ("setup-scanning", routes::setup_scanning),
    ("setup-empty", routes::setup_empty),
    ("setup-no-match", routes::setup_no_match),
    ("setup-asio", routes::setup_asio),
    ("devices-error", routes::devices_error),
    ("devices-scanning", routes::devices_scanning),
    ("devices-empty", routes::devices_empty),
    ("devices-no-match", routes::devices_no_match),
    ("devices-asio", routes::devices_asio),
    ("devices-inserts", routes::devices_inserts),
    ("channels-blocked", routes::channels_blocked),
    ("copy-error", routes::copy_error),
    ("copy-unconfirmed", routes::copy_unconfirmed),
    // The same with a virtual cable among the devices.
    ("virtual-cable-setup", virtual_cable::first_setup),
    ("virtual-cable-output", virtual_cable::output),
    ("virtual-cable-refused", virtual_cable::refused),
    ("virtual-cable-failed", virtual_cable::failed),
    ("virtual-cable-input", virtual_cable::input),
    ("virtual-cable-alone", virtual_cable::alone),
    ("virtual-cable-loop", virtual_cable::in_a_loop),
    ("virtual-cable-copy", virtual_cable::copy),
    ("virtual-cable-copy-loop", virtual_cable::copy_in_a_loop),
    ("virtual-cable-copy-refused", virtual_cable::copy_refused),
    ("virtual-cable-copied", virtual_cable::copied),
    // The steps to send to other apps.
    ("other-apps-no-cable", virtual_cable::steps_without),
    ("other-apps", virtual_cable::steps),
    ("other-apps-chosen", virtual_cable::steps_done),
    ("other-apps-running", virtual_cable::steps_running),
    ("other-apps-heard", virtual_cable::steps_heard),
    ("other-apps-muted", virtual_cable::steps_muted),
    ("other-apps-end-missing", virtual_cable::steps_half),
    // The start, and questions.
    ("boot", questions::boot),
    ("first-start", questions::first_start),
    ("opening-patch", questions::opening_patch),
    ("rename", questions::rename),
    ("rename-node", questions::rename_node),
    ("delete", questions::delete),
    ("block", questions::block),
    ("replace", questions::replace),
    ("quit", questions::quit),
    ("discard", questions::discard),
    ("partial-save", questions::partial_save),
    ("partial-edit", questions::partial_edit),
    ("open-offline", questions::open_offline),
    ("start", questions::start),
];
/// The plug-in of the scene `editor`.
fn plugin(s: &State) -> String {
    let mut nodes = s.editor.graph.nodes.iter();
    let first = nodes.find(|n| n.kind == crate::graph::Kind::Plugin);
    first.unwrap().id.clone()
}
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
    s.settings.setup.completed = true;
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
    // Or the notice's end, five seconds away by the real clock, would outlive it.
    s.notice_expiry = None;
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
    sound(s);
}
/// The route on the board runs.
fn sound(s: &mut State) {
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
fn no_presets(s: &mut State) {
    first_use(s);
    s.panel(Panel::Presets);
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
    let id = plugin(s);
    s.select(&id, false);
}
/// The same with the preference that a selection leaves the inspector closed.
fn selected(s: &mut State) {
    s.settings.preferences.native.quiet_selection = true;
    effect(s);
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
            n.x = (i % 6) as f32 * 404.;
            n.y = (i / 6) as f32 * 408.;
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
        let mut rt = app
            .on_key_capture(State::key_first)
            .headless_runtime(size, Env::new(true, 1.));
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
