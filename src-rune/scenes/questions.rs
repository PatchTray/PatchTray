//! The start of the application, and the questions that it asks.
use super::*;
use crate::graph::Kind;
use rune::TextEdit;

/// The engine is still opening. The other end of the channel is kept, or this
/// would be an engine that never came.
pub(super) fn boot(s: &mut State) {
    let (sender, opening) = std::sync::mpsc::channel();
    std::mem::forget(sender);
    s.opening = Some(opening);
}
/// The very first start, once all of its pictures have come.
pub(super) fn first_start(s: &mut State) {
    boot(s);
    s.begin_first_run();
    s.end_first_run();
}
/// Another preset is getting ready while the live patch plays on.
pub(super) fn opening_patch(s: &mut State) {
    editor(s);
    s.session.replacing = true;
}

pub(super) fn rename(s: &mut State) {
    editor(s);
    s.files.name = TextEdit::new("Broadcast");
    s.files.target = "Broadcast".into();
    s.open(Dialog::Rename);
}
pub(super) fn rename_node(s: &mut State) {
    effect(s);
    s.rename_node();
}
pub(super) fn delete(s: &mut State) {
    editor(s);
    s.files.target = "Broadcast".into();
    s.open(Dialog::Delete);
}
/// The effect of the patch that plays, from the menu of its card.
pub(super) fn block(s: &mut State) {
    effect(s);
    let card = s.editor.graph.nodes.iter().find(|n| n.kind == Kind::Plugin);
    s.files.target = card.map(|n| n.path.clone()).unwrap_or_default();
    s.open(Dialog::Block);
}
/// Save as, with the name of another preset.
pub(super) fn replace(s: &mut State) {
    editor(s);
    s.files.target = "Sunday service - main hall, two vocals and acoustic guitar".into();
    s.open(Dialog::Overwrite);
}
pub(super) fn quit(s: &mut State) {
    editor(s);
    s.editor.dirty = true;
    s.open(Dialog::Quit);
}
/// Another preset was chosen while this one has unsaved changes.
pub(super) fn discard(s: &mut State) {
    editor(s);
    s.editor.dirty = true;
    s.after_discard = Some("Guitar practice".into());
    s.open(Dialog::Discard);
}
/// The settings of the plug-ins could not be read for a save.
pub(super) fn partial_save(s: &mut State) {
    editor(s);
    s.editor.dirty = true;
    s.open(Dialog::PartialSave);
    s.files.retry = Some(("Broadcast".into(), crate::app::Overwrite::OwnVersion));
}
/// The same before an effect is removed.
pub(super) fn partial_edit(s: &mut State) {
    effect(s);
    s.session.hosted = true;
    s.remove();
    let edit = s.uncaptured.as_mut();
    edit.unwrap().reason = crate::engine::NO_SETTINGS.into();
}
/// Another preset could not start. The live one goes on.
pub(super) fn open_offline(s: &mut State) {
    editor(s);
    let error = window::crash("C:/VST3/Reverb.vst3");
    s.files.quarantine = vec![window::crashed("C:/VST3/Reverb.vst3")];
    s.fail(format!(
        "Reverb — {error}. The previous route is still live."
    ));
    s.files.failed_load = Some("Guitar practice".into());
    s.open(Dialog::OpenOffline);
}
pub(super) fn start(s: &mut State) {
    devices(s);
    s.set_device(true);
    assert!(s.dialog == Dialog::Start);
}
