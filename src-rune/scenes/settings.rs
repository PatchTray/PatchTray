//! The pages of the settings: license, updates, plug-ins and shortcuts.
use super::*;
use crate::{
    license_manager,
    shortcuts::{self, Command},
    updates::{fixture, Package, Step},
};
use std::sync::{Arc, Mutex};

/// A license of a customer, with every text that the page can show.
fn customer(s: &mut State) {
    editor(s);
    let info = &mut s.license;
    info.customer_name = Some("Example Customer".into());
    info.customer_email = Some("customer@example.com".into());
    info.max_activations = Some(3);
    s.open(Dialog::License);
}
pub(super) fn pro(s: &mut State) {
    customer(s);
    let info = &mut s.license;
    info.is_pro = true;
    info.edition = "PatchTray Pro".into();
    info.status = Some("active".into());
    // The page counts whole days. From the middle of one, they stay the same
    // from one picture to the next.
    info.valid_until = Some(license_manager::now_unix() + 9 * 86_400 + 43_200);
}
/// The license has not been checked for too long.
pub(super) fn lapsed(s: &mut State) {
    customer(s);
    s.license.status = Some("offline_grace_expired".into());
}
pub(super) fn managed(s: &mut State) {
    lapsed(s);
    s.license.management_mode = Some("admin".into());
}
pub(super) fn managed_pro(s: &mut State) {
    pro(s);
    s.license.management_mode = Some("admin".into());
}
pub(super) fn deactivate(s: &mut State) {
    pro(s);
    s.account.confirming = true;
}
pub(super) fn recover(s: &mut State) {
    editor(s);
    s.open(Dialog::License);
    s.recovering = true;
    rune::scene_focus("license-email", false);
}
pub(super) fn recovery_code(s: &mut State) {
    recover(s);
    rune::scene_focus("license-code", false);
    s.email = rune::TextEdit::new("customer@example.com");
    s.account.sent = Some("If that address has a license, a code is on its way.".into());
}
pub(super) fn activating(s: &mut State) {
    editor(s);
    s.open(Dialog::License);
    s.key = rune::TextEdit::new("EXAMPLE-KEY-0000").secure();
    s.licensing = true;
    s.account.work = Some("license-activate");
}
pub(super) fn account_error(s: &mut State) {
    editor(s);
    s.open(Dialog::License);
    s.account.error = true;
    s.account.note =
        "PatchTray could not reach the license service. Your existing offline lease is unchanged."
            .into();
}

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
