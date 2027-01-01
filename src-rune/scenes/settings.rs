//! The pages of the settings: updates, plug-ins and shortcuts.
use super::*;
use crate::{
    shortcuts::{self, Command},
    updates::{fixture, Package, Step},
};
use std::sync::{Arc, Mutex};

fn updating(s: &mut State, step: Step) {
    editor(s);
    s.updates.step = step;
    s.open(Dialog::Updates);
}
/// A verified installer that is as empty as the null device it comes from.
fn package() -> Arc<Package> {
    Arc::new(Package {
        release: fixture::release(fixture::SIGNATURE),
        file: Mutex::new(std::fs::File::open("NUL").unwrap()),
    })
}
pub(super) fn update_idle(s: &mut State) {
    updating(s, Step::Idle);
}
pub(super) fn update_checking(s: &mut State) {
    updating(s, Step::Checking);
}
pub(super) fn update_none(s: &mut State) {
    updating(s, Step::Unpublished);
}
pub(super) fn update_current(s: &mut State) {
    updating(s, Step::Current);
}
pub(super) fn update_downloading(s: &mut State) {
    let release = fixture::release(fixture::SIGNATURE);
    let (received, total) = (14_300_000, Some(38_600_000));
    let step = Step::Downloading {
        release,
        received,
        total,
    };
    updating(s, step);
}
pub(super) fn update_ready(s: &mut State) {
    updating(s, Step::Ready(package()));
}
pub(super) fn update_saving(s: &mut State) {
    updating(s, Step::Saving(package()));
}
pub(super) fn update_saved(s: &mut State) {
    let version = fixture::release(fixture::SIGNATURE).version.clone();
    let path = format!("D:/Downloads/Audio tools/PatchTray-{version}-windows-x64-setup.exe");
    let path = path.into();
    updating(s, Step::Saved { version, path });
}
pub(super) fn update_failed(s: &mut State) {
    updating(s, Step::Idle);
    s.updates.problem = Some(
        "PatchTray could not reach GitHub. Check your internet connection and try again.".into(),
    );
}

/// The page of the blocked plug-ins with one of each kind.
pub(super) fn blocked_files(s: &mut State) {
    editor(s);
    let long = "C:/Program Files/Common Files/VST3/Example Audio/Mastering Bundle/Vintage Program Equalizer (x64).vst3";
    s.files.quarantine = vec![
        window::by_hand("C:/VST3/De-esser.vst3"),
        window::crashed(long),
    ];
    s.open(Dialog::Quarantine);
}
pub(super) fn blocked_none(s: &mut State) {
    editor(s);
    s.open(Dialog::Quarantine);
}
/// The page of the plug-ins with folders, and the keyboard below them.
pub(super) fn folders(s: &mut State) {
    editor(s);
    s.settings.plugin_directories = vec![
        "D:/Audio/VST3".into(),
        "D:/Audio/Archive of older projects/Shared plug-ins for the studio and the rehearsal room/VST3 (64-bit)".into(),
    ];
    s.open(Dialog::Quarantine);
    rune::scene_focus("folder", true);
}

/// The keyboard page with shortcuts that the user has chosen.
pub(super) fn shortcuts_changed(s: &mut State) {
    editor(s);
    let own = shortcuts::bindings(&s.settings, Command::Paste).remove(0);
    shortcuts::clear(&mut s.settings, Command::Paste);
    shortcuts::assign(&mut s.settings, Command::Save, 1, &own).unwrap();
    s.open(Dialog::Shortcuts);
}
fn record(s: &mut State, command: Command, slot: usize) {
    s.recording = Some((command, slot));
    rune::scene_focus(format!("shortcut-{}-{slot}", command.id()), true);
}
pub(super) fn shortcut_recording(s: &mut State) {
    shortcuts(s);
    record(s, Command::Save, 0);
    s.notice(format!(
        "Press the new shortcut for {}. Escape cancels.",
        Command::Save.label()
    ));
    s.notice_expiry = None;
}
/// The shortcut that was pressed belongs to another command.
pub(super) fn shortcut_conflict(s: &mut State) {
    shortcuts(s);
    record(s, Command::Save, 0);
    let taken = shortcuts::bindings(&s.settings, Command::Undo).remove(0);
    let refused = shortcuts::assign(&mut s.settings, Command::Save, 0, &taken);
    crate::ui::shortcuts::refuse(s, &refused.unwrap_err().to_string());
}
pub(super) fn shortcuts_reset(s: &mut State) {
    shortcuts_changed(s);
    s.notice(crate::ui::shortcuts::RESET_QUESTION);
    s.notice_expiry = None;
    rune::scene_focus("shortcut-reset-keep", true);
}
/// The pages of a plug-in that is running, at a control in the middle.
pub(super) fn pages_live(s: &mut State) {
    effect(s);
    s.open_pages();
    s.pages.slot = 4;
}
