//! The quick guide on the window: its offer, each of its steps where a newcomer comes to
//! it, and its end. The library has only what comes with PatchTray.
use super::*;
use crate::app::guide::{Stage, Step};

fn at(s: &mut State, step: Step) {
    s.show_guide(Stage::At(step));
}
/// The setup is over and the sound goes straight through.
fn through(s: &mut State) {
    first_use(s);
    sound(s);
}
/// The included effect is in the path and selected, as it is right after it was chosen,
/// and nothing is saved yet.
fn effect(s: &mut State) {
    first_use(s);
    let voice = s.files.plugins[0].clone();
    let mut graph = s.editor.graph.clone();
    let id = graph.insert_plugin(&voice.path, &voice.name, None).unwrap();
    s.editor.load(graph);
    s.editor.dirty = true;
    s.sync_graph();
    sound(s);
    s.select(&id, false);
}
/// A new profile, which waits for its first sound.
fn new(s: &mut State) {
    s.settings.tutorial.guide = Some(crate::settings::GuideState {
        offer: true,
        step: 0,
    });
}
/// The first start with sound, after the setup.
pub(super) fn offer(s: &mut State) {
    through(s);
    new(s);
    s.announce_start(Some("Audio is running.".into()));
}
/// The same beside everything else that the strip can have to say.
pub(super) fn offer_full(s: &mut State) {
    window::clipped(s);
    new(s);
    s.offer_guide();
}
pub(super) fn start(s: &mut State) {
    first_use(s);
    at(s, Step::Start);
}
pub(super) fn add(s: &mut State) {
    through(s);
    at(s, Step::Add);
}
/// A search that matches nothing hides what the step is about.
pub(super) fn add_search(s: &mut State) {
    add(s);
    s.files.filter = rune::TextEdit::new("reverb");
}
/// This many effects before the included one that crashed and are blocked, as after a scan
/// of a folder that this computer cannot use.
fn add_after(s: &mut State, count: usize) {
    add(s);
    let blocked = (1..=count).map(|i| crate::library::Plugin {
        name: format!("Channel strip {i:02}"),
        path: format!("C:/VST3/Channel strip {i:02}.vst3"),
        vendor: None,
    });
    let blocked: Vec<_> = blocked.collect();
    let records = blocked.iter().map(|p| window::crashed(&p.path));
    s.files.quarantine = records.collect();
    s.files.plugins.splice(0..0, blocked);
    s.files.found = s.files.plugins.len();
    s.files.scan_id += 1;
}
/// The included effect is below what can be seen of the list.
pub(super) fn add_below(s: &mut State) {
    add_after(s, 30);
}
/// It is on the next page.
pub(super) fn add_page(s: &mut State) {
    add_after(s, 40);
}
/// Somebody has put an effect beside the signal path, where nobody hears it.
pub(super) fn add_beside(s: &mut State) {
    add(s);
    let voice = s.files.plugins[0].clone();
    s.drop_effect(&voice, Some((275., 100.)), None);
    s.clear_notice();
}
/// Somebody has taken all cables away, so there is no path to put an effect into.
pub(super) fn add_apart(s: &mut State) {
    add(s);
    let mut graph = s.editor.graph.clone();
    graph.connections.clear();
    s.editor.load(graph);
    s.editor.dirty = true;
    s.sync_graph();
}
/// What went wrong stays on screen beside the step.
pub(super) fn add_error(s: &mut State) {
    add(s);
    s.fail("The levels could not be restored.");
}
pub(super) fn compare(s: &mut State) {
    effect(s);
    at(s, Step::Compare);
}
/// After the first press, with the effect off.
pub(super) fn compare_off(s: &mut State) {
    compare(s);
    let id = s.editor.current().unwrap().id.clone();
    s.runtime_toggle(&id, true);
}
/// Nobody hears the effect while it is muted, so the step leads to that first.
pub(super) fn compare_muted(s: &mut State) {
    compare(s);
    let id = s.editor.current().unwrap().id.clone();
    s.runtime_toggle(&id, false);
}
/// The device is gone, and the button at the top would end the wait for it.
pub(super) fn compare_lost(s: &mut State) {
    compare(s);
    s.session.running = false;
    s.session.status = Status::Lost;
}
/// Without sound there is nothing to compare, so the step leads to that first.
pub(super) fn compare_stopped(s: &mut State) {
    effect(s);
    s.session.running = false;
    s.session.status = Status::Stopped;
    at(s, Step::Compare);
}
pub(super) fn save(s: &mut State) {
    effect(s);
    at(s, Step::Save);
}
/// The preset has a name, so saving writes over it.
pub(super) fn save_named(s: &mut State) {
    save(s);
    s.files.presets = vec!["Call".into()];
    s.files.current = Some("Call".into());
}
/// The route is on the Insert driver of VoiceMeeter, which has no way to other apps, so
/// this is the last step.
pub(super) fn save_insert(s: &mut State) {
    asio_copy(s);
    s.dismiss();
    let mut device = s.session.device.clone().unwrap();
    device.display_name = "Voicemeeter Insert Virtual ASIO".into();
    s.settings.audio_device = Some(device.clone());
    s.session.device = Some(device);
    s.editor.dirty = true;
    at(s, Step::Save);
}
pub(super) fn share(s: &mut State) {
    effect(s);
    at(s, Step::Share);
}
/// After the first press of the last step.
pub(super) fn share_list(s: &mut State) {
    share(s);
    s.open(Dialog::Devices);
}
/// With ASIO there is no Windows output to record from, so the extra output is the way.
pub(super) fn share_asio(s: &mut State) {
    asio_copy(s);
    s.dismiss();
    at(s, Step::Share);
}
/// The effect that the step is about was taken off the board again.
pub(super) fn missing(s: &mut State) {
    through(s);
    at(s, Step::Compare);
}
/// Somebody has left it at the last step, and can go on from there.
pub(super) fn left(s: &mut State) {
    effect(s);
    s.settings.tutorial.skipped = true;
    s.settings.tutorial.guide = Some(crate::settings::GuideState {
        offer: false,
        step: 5,
    });
}
/// What the step to save opens.
pub(super) fn dialog(s: &mut State) {
    save(s);
    s.open(Dialog::Save);
}
pub(super) fn complete(s: &mut State) {
    effect(s);
    s.show_guide(Stage::Complete);
}
