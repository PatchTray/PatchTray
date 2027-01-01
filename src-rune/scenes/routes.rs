//! The audio devices, the setup, the channels and the extra output.
use super::*;
use crate::{
    app::headphones::Phase,
    audio_config::{DeviceBackend, VmProfile},
    graph::Graph,
};
use rune::TextEdit;

const NO_ANSWER: &str = "The driver did not respond. Reconnect the device and scan again.";

/// A device that was chosen, but could not be opened.
fn no_answer(s: &mut State) {
    let row = s.picker.catalog.descriptors[0].catalog_id.clone();
    s.picker.choose(&row);
    s.picker.caps = None;
    s.picker.error = Some(NO_ANSWER.into());
}
/// The first run with its other settings open.
pub(super) fn setup_details(s: &mut State) {
    welcome(s);
    s.show_details(true);
}
pub(super) fn setup_error(s: &mut State) {
    setup(s);
    no_answer(s);
}
pub(super) fn devices_error(s: &mut State) {
    devices(s);
    no_answer(s);
}
/// The first look for devices, with none known yet.
pub(super) fn setup_scanning(s: &mut State) {
    setup(s);
    s.picker.catalog.descriptors.clear();
    s.picker.scanning = true;
}
/// Another look, while the known ones stay in the list.
pub(super) fn devices_scanning(s: &mut State) {
    devices(s);
    s.picker.scanning = true;
}
fn nothing_there(s: &mut State) {
    s.picker.catalog.descriptors.clear();
    s.picker.defaults = None;
}
pub(super) fn setup_empty(s: &mut State) {
    setup(s);
    nothing_there(s);
}
pub(super) fn devices_empty(s: &mut State) {
    setup(s);
    s.settings.setup.completed = true;
    nothing_there(s);
}
fn no_match(s: &mut State) {
    s.input_search = TextEdit::new("turntable");
    s.output_search = TextEdit::new("projector");
}
/// Only a long list has a search. What was chosen before stays in it.
pub(super) fn setup_no_match(s: &mut State) {
    studio(s);
    no_match(s);
}
pub(super) fn devices_no_match(s: &mut State) {
    studio(s);
    s.settings.setup.completed = true;
    no_match(s);
}
/// Adds two ASIO drivers and chooses the one with this name.
fn asio(s: &mut State, chosen: &str) {
    for name in ["Studio USB ASIO", "Voicemeeter Insert Virtual ASIO"] {
        let mut row = pair(name, name);
        row.backend = DeviceBackend::Asio;
        row.juce_type_name = "ASIO".into();
        row.display_name = name.into();
        (row.input_endpoint_id, row.input_endpoint_name) = (None, None);
        (row.output_endpoint_id, row.output_endpoint_name) = (None, None);
        row.container_id = None;
        row.catalog_id = crate::audio_config::descriptor_catalog_id(&row);
        s.picker.catalog.descriptors.push(row);
    }
    s.picker.set_mode(DeviceBackend::Asio);
    let row = s.picker.rows().find(|row| row.display_name == chosen);
    let row = row.unwrap().clone();
    s.picker.choose(&row.catalog_id);
    s.picker.accept(caps(&row));
}
pub(super) fn setup_asio(s: &mut State) {
    setup(s);
    asio(s, "Studio USB ASIO");
}
pub(super) fn devices_asio(s: &mut State) {
    devices(s);
    asio(s, "Studio USB ASIO");
}
/// The live patch is on an Insert driver, and the switches do not match it.
pub(super) fn devices_inserts(s: &mut State) {
    window::clipped(s);
    s.open(Dialog::Devices);
    asio(s, "Voicemeeter Insert Virtual ASIO");
    s.picker.caps.as_mut().unwrap().vm_profile = Some(VmProfile::BananaInsert);
}

/// A patch for more outputs than the device has, which no choice can fit.
pub(super) fn channels_blocked(s: &mut State) {
    use crate::audio_config::DeviceBinding;
    devices(s);
    let mut graph = Graph::default();
    let input = graph.add_io(true, DeviceBinding::mono(0)).unwrap();
    for (name, channels) in [("Monitors", 8), ("Stream", 10), ("Recorder", 12)] {
        let binding = DeviceBinding::stereo([channels, channels + 1]);
        let output = graph.add_io(false, binding).unwrap();
        graph.node_mut(&output).unwrap().name = name.into();
        graph.connect(&input, &output).unwrap();
    }
    s.files.current = Some("Broadcast".into());
    s.editor.load(graph);
    s.sync_graph();
    let caps = s.picker.caps.as_mut().unwrap();
    caps.output_channel_names.truncate(1);
    s.set_device(false);
}

/// The copy could not start, and the dialog was opened again. The words are the
/// ones of the engine and of Windows Audio.
pub(super) fn copy_error(s: &mut State) {
    headphones(s);
    let choice = s.headphone_choices()[0].output_endpoint_id.clone();
    s.headphones.selected = choice.unwrap();
    s.headphones.report.status = Phase::Error;
    s.headphones.report.message =
        "the headphone device could not be opened: Couldn't open the output device!".into();
}
/// Neither a start nor a stop of the copy was answered.
pub(super) fn copy_unconfirmed(s: &mut State) {
    monitoring(s);
    s.headphones.report.status = Phase::Error;
    s.headphones.stop_unconfirmed = true;
    s.fail("The extra output did not respond. Stop main audio to silence all outputs.");
}
