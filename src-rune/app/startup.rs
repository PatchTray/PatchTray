//! The worker owns the opening host until the event loop (or a simultaneous
//! Quit) receives it. The first frame never blocks on storage or drivers.
use super::{
    session_end::{CopyFile, Kept},
    *,
};
use crate::shell::startup::Login;
use std::sync::mpsc::{self, TryRecvError};

// Rune chooses its renderer before the first frame. Read only the one flag
// needed here, without running settings migration or opening the audio host.
// Work overlaps window placement and tray setup. A roaming profile on a slow
// network must never hold the desktop startup indefinitely.
fn renderer_hint(path: &std::path::Path) -> rune::CpuFirst {
    use std::io::Read;
    #[derive(serde::Deserialize)]
    struct Boot {
        preferences: Flags,
    }
    #[derive(serde::Deserialize)]
    struct Flags {
        hardware_acceleration: bool,
    }
    let disabled = std::fs::File::open(path)
        .ok()
        .and_then(|file| {
            serde_json::from_reader::<_, Boot>(std::io::BufReader::new(file.take(512 * 1024))).ok()
        })
        .is_some_and(|config| !config.preferences.hardware_acceleration);
    if disabled {
        rune::CpuFirst::Only
    } else {
        rune::CpuFirst::Auto
    }
}

pub(super) fn renderer() -> impl FnOnce() -> rune::CpuFirst {
    let (send, receive) = mpsc::sync_channel(1);
    if !rune::is_headless() {
        runtime::pool().spawn_blocking(move || {
            let mode = Profile::user().map_or(rune::CpuFirst::Auto, |p| {
                let settings = p.settings_source();
                first_run::look_for(&settings);
                renderer_hint(&settings)
            });
            let _ = send.send(mode);
        });
    } else {
        let _ = send.send(rune::CpuFirst::Auto);
    }
    move || {
        receive
            .recv_timeout(Duration::from_millis(40))
            .unwrap_or(rune::CpuFirst::Only)
    }
}

#[cfg(test)]
#[test]
fn renderer_uses_the_saved_acceleration_preference_without_touching_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("settings.json");
    for (raw, expected) in [
        (
            r#"{"preferences":{"hardware_acceleration":false},"other":3}"#,
            rune::CpuFirst::Only,
        ),
        (
            r#"{"preferences":{"hardware_acceleration":true}}"#,
            rune::CpuFirst::Auto,
        ),
        ("{}", rune::CpuFirst::Auto),
        ("[", rune::CpuFirst::Auto),
    ] {
        std::fs::write(&file, raw).unwrap();
        assert_eq!(renderer_hint(&file), expected);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), raw);
    }
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
}

pub(crate) type Opening = mpsc::Receiver<Result<Opened, String>>;
pub(crate) struct Opened {
    host: Host,
    prefs: crate::settings::SettingsLoadReport,
    login: Login,
    license: LicenseInfo,
    files: Result<Vec<String>, String>,
    blocked: Result<Vec<PluginQuarantineRecord>, String>,
    active: Result<Option<Graph>, String>,
    kept: Result<Option<Kept>, String>,
    clean: bool,
}

fn open(wake: Waker) -> Result<Opened, String> {
    let profile = Profile::user()?;
    crate::utils::install_panic_hook(profile.local.join("crashes"));
    let _ = crate::windows_audio_policy::ensure_timer_resolution_requests_are_honored();
    let mut prefs = profile.load();
    let login = shell::startup::login();
    if let Ok(login) = login {
        prefs.settings.preferences.start_with_windows = login == Login::ThisCopy;
    }
    // No audio can start until the UI receives the host. Arm the crash
    // marker only after the host (which owns its cleanup) exists.
    let host = Host::open(profile, wake)?;
    let clean = host.profile.begin_session();
    let license = controls::get_license_info(&host.license);
    let name = &prefs.settings.active_preset;
    let dir = &host.state.presets_dir;
    let files =
        storage::list(dir).map(|names| preset_policy::visible(&names, name, license.is_pro));
    // Loading the saved document must never persist a replacement or arm
    // the starter graph as a fallback when a named preset no longer exists.
    let active = match &files {
        Ok(names) if !name.is_empty() && names.contains(name) => {
            files::read_patch(dir, name, license.is_pro).map(Some)
        }
        Ok(_) if !name.is_empty() => Err(format!("The last preset “{name}” is missing. Audio is stopped. Open a different preset or create a new patch.")),
        _ => Ok(None),
    };
    let kept = Kept::read(&host.profile.local);
    let blocked = host.state.plugin_probe.list_quarantine();
    Ok(Opened {
        host,
        prefs,
        login: login.unwrap_or_default(),
        license,
        files,
        blocked,
        active,
        kept,
        clean,
    })
}

pub(super) fn setup(s: &mut State, wake: Waker) {
    if rune::is_headless() {
        s.ready = true;
        return;
    }
    let (send, receive) = mpsc::sync_channel(1);
    s.opening = Some(receive);
    s.look_for_first_run();
    s.picker.scanning = true;
    runtime::pool().spawn_blocking(move || {
        let result = open(wake.clone());
        if send.send(result).is_ok() {
            wake();
        }
    });
}

impl State {
    pub(super) fn use_preferences(&mut self, mut settings: AppSettings, pre_rune: bool) {
        let prefs = &mut settings.preferences;
        if pre_rune {
            // Respect an explicit old UI zoom. Otherwise carry over the
            // typography choice once, now that scale controls all text.
            if prefs.ui_scale == crate::settings::UI_SCALE_DEFAULT {
                prefs.ui_scale = match prefs.font_size.as_str() {
                    "large" => 110,
                    "small" => 90,
                    _ => prefs.ui_scale,
                };
            }
            if settings.audio_device.is_some() && !self.error {
                self.notice("Settings imported. Audio starts manually. To enable automatic start, save a preset and start it once.");
                self.show_startup_settings = true;
                self.notice_expiry = None;
            }
        }
        self.contrast = prefs.native.strong_contrast;
        self.minimap = prefs.native.minimap;
        self.session.startup_format = settings.audio_device.is_some();
        self.settings = settings;
    }

    /// The settings come from the file that other versions write. Keep them in
    /// our own from now on, before a login can start one of those again.
    fn finish_import(&mut self) {
        const OFFER: &str = "Windows still opens another copy of PatchTray when you sign in. You can switch that to this one in the settings, on the Preferences tab.";
        self.persist();
        // Preferences go on offering it, also when an error comes first here.
        if self.files.login != Login::OtherCopy || self.error {
            return;
        }
        if self.show_startup_settings {
            self.say(OFFER.into(), LiveRegion::Polite);
            self.message = format!("{} {OFFER}", self.message);
        } else {
            self.notice(OFFER);
        }
        self.show_startup_settings = true;
        self.notice_expiry = None;
    }

    /// Makes Windows open this copy instead of another one. Call it only when
    /// the user asks for that.
    pub fn move_login(&mut self) {
        let Some(handle) = self.reply().filter(|_| self.host.is_some()) else {
            return;
        };
        if self.files.changing_startup {
            return;
        }
        self.files.changing_startup = true;
        runtime::pool().spawn_blocking(move || {
            let result = shell::startup::take_over();
            handle.update(move |s, _| s.login_moved(result));
        });
    }
    fn login_moved(&mut self, result: std::io::Result<Login>) {
        let login = result.as_ref().ok().copied();
        self.login_checked(result);
        match login {
            Some(Login::ThisCopy) => {
                self.notice("This copy of PatchTray now starts with Windows.");
            }
            Some(Login::Nothing) => {
                self.notice("The other copy no longer starts with Windows. Nothing was changed.");
            }
            Some(Login::OtherCopy) | None => {}
        }
    }
    /// Windows was asked to change what it starts, and answered with that.
    pub(super) fn login_checked(&mut self, result: std::io::Result<Login>) {
        self.files.changing_startup = false;
        match result {
            Ok(login) => {
                self.files.login = login;
                self.settings.preferences.start_with_windows = login == Login::ThisCopy;
                self.persist();
            }
            Err(e) => self.fail(format!("Windows could not change the startup entry. {e}")),
        }
    }

    pub(super) fn poll_startup(&mut self, tx: &mut Tx) -> bool {
        let Some(opening) = &self.opening else {
            return false;
        };
        let result = match opening.try_recv() {
            Ok(v) => v,
            Err(TryRecvError::Disconnected) => {
                Err("The audio engine stopped while opening. Restart PatchTray.".into())
            }
            Err(TryRecvError::Empty) => {
                // A worker panic drops its sender without a final wake.
                tx.wake_after_key(wake::OPEN, Duration::from_millis(500));
                return false;
            }
        };
        self.opening = None;
        self.ready = true;
        let Opened {
            host,
            prefs,
            login,
            license,
            files,
            blocked,
            active,
            kept,
            clean,
        } = match result {
            Ok(opened) => opened,
            Err(reason) => {
                self.picker.scanning = false;
                self.fail(reason);
                self.reveal_failure();
                return true;
            }
        };
        self.probe_deadline = Some(Instant::now() + Duration::from_secs(25));
        self.use_preferences(prefs.settings, prefs.pre_rune);
        self.files.login = login;
        self.license = license;
        if let Some(sh) = &self.shell {
            sh.set_close_to_tray(self.settings.preferences.minimize_to_system_tray);
        }
        self.files.copy = Some(CopyFile::new(&host.profile.local));
        self.host = Some(host);
        if prefs.pre_rune
            && self.show_startup_settings
            && self.settings.preferences.start_with_windows
        {
            if let Some(sh) = &self.shell {
                sh.show_if_hidden();
            }
        }
        if self.settings.audio_device.is_none() && !self.settings.setup.completed {
            self.open_unasked(Dialog::Devices);
        }
        if let Some(files) = self.report(files) {
            self.files.presets = files;
        }
        if let Some(list) = self.report(blocked) {
            self.files.quarantine = list;
        }
        // Whether what the last session has left was live, if it has left anything.
        let mut kept_live = None;
        if let Some(Some(kept)) = self.report(kept) {
            kept_live = Some(kept.live);
            self.put_back(kept, active.ok().flatten());
        } else if let Some(Some(graph)) = self.report(active) {
            self.editor.load(graph);
            self.files.current = Some(self.settings.active_preset.clone());
        }
        self.sync_graph();
        self.restore_gains();
        if !prefs.issues.is_empty() {
            self.fail(
                "Some settings could not be loaded. Review your devices before starting audio.",
            );
        }
        if self.host.as_ref().is_some_and(|h| h.profile.imported()) {
            self.finish_import();
        }
        self.tell_put_back();
        if self.settings.preferences.native.resume_audio {
            if !clean {
                self.settings.preferences.native.resume_needs_start = true;
                self.persist();
                self.abandon_resume("Automatic start is paused after an interrupted session. Check the route and start it manually once.");
            } else if self.error || !self.can_resume() {
                self.abandon_resume(
                    self.resume_hint()
                        .unwrap_or("Check your saved preset and devices before starting audio."),
                );
            } else if kept_live == Some(false) {
                self.abandon_resume(
                    "Automatic start is paused, because these changes were not live.",
                );
            } else {
                self.queue_start(true);
            }
        }
        self.answer_early_audio();
        self.refresh_if_due();
        self.scan();
        true
    }

    pub(super) fn reveal_failure(&self) {
        if let Some(shell) = self.shell.as_ref().filter(|sh| sh.is_backgrounded()) {
            shell.show();
        }
    }
    pub(super) fn abandon_resume(&mut self, reason: &str) {
        self.session.queued = None;
        if !self.error {
            match self.take_put_back_words() {
                Some(back) => self.fail(format!("{back} {reason}")),
                None => self.fail(reason),
            }
        }
        self.reveal_failure();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn the_renderer_reads_the_earlier_file_only_until_we_have_our_own() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = Profile::isolated(tmp.path());
        let hint = || renderer_hint(&profile.settings_source());
        let saved = |on: bool| {
            format!(r#"{{"schema_version":2,"preferences":{{"hardware_acceleration":{on}}}}}"#)
        };
        assert_eq!(hint(), rune::CpuFirst::Auto);
        fs::create_dir_all(&profile.roaming).unwrap();
        let earlier = profile.roaming.join("settings.json");
        fs::write(&earlier, saved(false)).unwrap();
        assert_eq!(hint(), rune::CpuFirst::Only);

        // The import keeps the choice, whatever the other version does later.
        profile.save(&profile.load().settings, 1).unwrap();
        fs::write(&earlier, saved(true)).unwrap();
        assert_eq!(hint(), rune::CpuFirst::Only);

        // The settings do not fall back from a damaged file either.
        fs::write(&earlier, saved(false)).unwrap();
        fs::write(profile.settings_path(), "[").unwrap();
        assert_eq!(hint(), rune::CpuFirst::Auto);
    }

    fn signing_in_with(login: Login) -> State {
        let mut s = State::default();
        s.files.login = login;
        s
    }

    #[test]
    fn an_import_is_kept_and_points_out_a_login_that_opens_another_copy() {
        // Also in a profile without a device, where nothing else is said.
        let mut s = signing_in_with(Login::OtherCopy);
        s.use_preferences(AppSettings::default(), true);
        assert!(!s.show_startup_settings);
        s.finish_import();
        assert!(s.message.starts_with("Windows still opens another copy"));
        assert!(s.show_startup_settings && s.notice_expiry.is_none() && !s.error);
        assert_eq!(s.files.save_version, 1);
        // Nothing is switched without being asked.
        assert_eq!(s.files.login, Login::OtherCopy);
        assert!(!s.files.changing_startup && !s.settings.preferences.start_with_windows);

        let mut s = signing_in_with(Login::OtherCopy);
        let device = crate::audio_config::audio_config_from_legacy_selected_device("ASIO4ALL");
        assert!(device.is_some());
        s.use_preferences(
            AppSettings {
                audio_device: device,
                ..AppSettings::default()
            },
            true,
        );
        s.finish_import();
        assert!(s.message.starts_with("Settings imported."));
        assert!(s.message.contains("Windows still opens another copy"));
        assert!(s.show_startup_settings && s.notice_expiry.is_none());
        assert_eq!(s.announcements.len(), 2, "each part is read once");

        for login in [Login::Nothing, Login::ThisCopy] {
            let mut s = signing_in_with(login);
            s.finish_import();
            assert!(s.message.is_empty() && !s.show_startup_settings);
            assert_eq!(s.files.save_version, 1);
        }

        // A problem is more urgent. Preferences still have the offer.
        let mut s = signing_in_with(Login::OtherCopy);
        s.fail("The last preset is missing.");
        s.finish_import();
        assert!(s.error && s.message.contains("The last preset is missing."));
        assert_eq!(s.files.login, Login::OtherCopy);
        assert_eq!(s.files.save_version, 1);
    }

    #[test]
    fn a_moved_login_is_shown_as_windows_reports_it() {
        for (login, on) in [(Login::ThisCopy, true), (Login::Nothing, false)] {
            let mut s = signing_in_with(Login::OtherCopy);
            s.files.changing_startup = true;
            s.login_moved(Ok(login));
            assert_eq!(s.files.login, login);
            assert_eq!(s.settings.preferences.start_with_windows, on);
            assert!(!s.files.changing_startup && !s.error && !s.message.is_empty());
            assert_eq!(s.files.save_version, 1);
        }

        let mut s = signing_in_with(Login::OtherCopy);
        s.files.changing_startup = true;
        s.login_moved(Err(std::io::ErrorKind::PermissionDenied.into()));
        assert_eq!(s.files.login, Login::OtherCopy, "it can be tried again");
        assert!(s.error && !s.files.changing_startup);
        assert!(!s.settings.preferences.start_with_windows);
        assert_eq!(s.files.save_version, 0);
    }
}
