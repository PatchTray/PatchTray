//! The devices and the extra output with a virtual cable among them, named as Windows
//! names VB-CABLE. What there is to see without one is in the other scenes.
use super::*;
use crate::devices::virtual_cable::fixture::{catalog, PLAYS, RECORDS};

const MIC: &str = "USB microphone";
const PHONES: &str = "Headphones (USB DAC)";

/// Both of its ends, among a few other devices.
fn known() -> DeviceCatalogCache {
    catalog(
        &[MIC, "Line in (USB Audio)", RECORDS],
        &[PHONES, "Speakers (Realtek Audio)", PLAYS],
        &[[RECORDS, PLAYS]],
    )
}
/// The first start, with what Windows suggests filled in.
pub(super) fn first_setup(s: &mut State) {
    setup(s);
    s.picker.catalog = known();
    s.prefill_setup();
}
/// The same after its playback end was made the output.
pub(super) fn output(s: &mut State) {
    first_setup(s);
    s.send_to_virtual_cable();
}
/// Its recording end was pressed after that, which cannot be chosen.
pub(super) fn refused(s: &mut State) {
    output(s);
    s.refuse(true, RECORDS);
}
/// And then the check of the devices failed.
pub(super) fn failed(s: &mut State) {
    refused(s);
    s.picker.caps = None;
    s.picker.error = Some("The device did not respond. Reconnect it, then rescan.".into());
}
/// The steps for other apps, while no cable is known.
pub(super) fn steps_without(s: &mut State) {
    welcome(s);
    s.open_other_apps();
}
/// The same with a cable that nothing is sent to yet.
pub(super) fn steps(s: &mut State) {
    first_setup(s);
    s.open_other_apps();
}
/// And with one that is the output.
pub(super) fn steps_done(s: &mut State) {
    output(s);
    s.open_other_apps();
}
/// And while it plays, and nobody hears it here.
pub(super) fn steps_running(s: &mut State) {
    editor(s);
    s.picker.catalog = known();
    let route = pair(MIC, PLAYS);
    s.picker.choose(&route.catalog_id);
    s.picker.accept(caps(&route));
    s.settings.audio_device = s.picker.config();
    s.session.device = s.settings.audio_device.clone();
    s.open(Dialog::Devices);
    s.open_other_apps();
}
/// All of the steps are done: the headphones play what goes into the cable.
pub(super) fn steps_heard(s: &mut State) {
    steps_running(s);
    s.open(Dialog::Headphones);
    s.simulate_copy_to(PHONES);
    s.settings.preferences.native.headphone_name = PHONES.into();
    s.open(Dialog::Devices);
    s.open_other_apps();
}
/// The extra output is what goes into the cable, and it is muted.
pub(super) fn steps_muted(s: &mut State) {
    copied(s);
    s.headphones.muted = true;
    s.open_other_apps();
}
/// Its recording end is not there: see `alone`.
pub(super) fn steps_half(s: &mut State) {
    alone(s);
    s.choose_device(&pair(MIC, PHONES).catalog_id);
    s.open_other_apps();
}
/// The other order: its recording end is the input, in the settings.
pub(super) fn input(s: &mut State) {
    devices(s);
    s.picker.catalog = known();
    s.choose_device(&pair(RECORDS, PHONES).catalog_id);
}
/// Somebody has disabled its recording end in Windows.
pub(super) fn alone(s: &mut State) {
    devices(s);
    s.picker.catalog = catalog(
        &[MIC, "Line in (USB Audio)"],
        &[PHONES, "Speakers (Realtek Audio)", PLAYS],
        &[["", PLAYS]],
    );
    s.choose_device(&pair(MIC, PLAYS).catalog_id);
}
/// Audio was to start with settings from when both ends were one device.
pub(super) fn in_a_loop(s: &mut State) {
    first_use(s);
    // More than that one, or the library would show its guide.
    s.files.plugins.push(Plugin {
        name: "Compressor".into(),
        path: "C:/VST3/Compressor.vst3".into(),
        vendor: Some("Studio".into()),
    });
    s.files.found = 2;
    let mut saved = s.settings.audio_device.clone().unwrap();
    let both = pair(RECORDS, PLAYS);
    saved.display_name = PLAYS.into();
    saved.input_endpoint_id = both.input_endpoint_id;
    saved.input_endpoint_name = both.input_endpoint_name;
    saved.output_endpoint_id = both.output_endpoint_id;
    saved.output_endpoint_name = both.output_endpoint_name;
    saved.container_id = both.container_id;
    // The lists come from the engine after the settings, as when the app opens.
    let mut known = known();
    known.revision = s.picker.catalog.revision + 1;
    s.picker.set_catalog(known, Some(&saved));
    s.settings.audio_device = Some(saved);
    s.start_audio();
}
/// The main route stays on the headphones, and a copy can go to other programs.
pub(super) fn copy(s: &mut State) {
    editor(s);
    s.picker.catalog = known();
    s.headphones.selected = PLAYS.into();
    s.open(Dialog::Headphones);
}
/// A copy that the main input would hear.
pub(super) fn copy_in_a_loop(s: &mut State) {
    editor(s);
    s.picker.catalog = known();
    s.picker.choose(&pair(RECORDS, PHONES).catalog_id);
    s.picker.accept(caps(&pair(RECORDS, PHONES)));
    s.settings.audio_device = s.picker.config();
    s.session.device = s.settings.audio_device.clone();
    s.open(Dialog::Headphones);
}
/// The playback end was pressed there, which cannot be chosen.
pub(super) fn copy_refused(s: &mut State) {
    copy_in_a_loop(s);
    s.refuse(false, PLAYS);
}
/// The devices while the copy goes to other programs.
pub(super) fn copied(s: &mut State) {
    copy(s);
    s.simulate_copy_to(PLAYS);
    s.dismiss();
    s.open(Dialog::Devices);
}
