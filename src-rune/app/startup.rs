//! The worker owns the opening host until the event loop (or a simultaneous
//! Quit) receives it. The first frame never blocks on storage or drivers.
use super::*;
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
            let mode =
                Profile::user().map_or(rune::CpuFirst::Auto, |p| renderer_hint(&p.settings_path()));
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
    license: LicenseInfo,
    files: Result<Vec<String>, String>,
    blocked: Result<Vec<PluginQuarantineRecord>, String>,
    active: Result<Option<Graph>, String>,
    clean: bool,
}

fn open(wake: Waker) -> Result<Opened, String> {
    let profile = Profile::user()?;
    crate::utils::install_panic_hook(profile.local.join("crashes"));
    let _ = crate::windows_audio_policy::ensure_timer_resolution_requests_are_honored();
    let mut prefs = profile.load();
    if let Ok(enabled) = shell::startup::is_enabled() {
        prefs.settings.preferences.start_with_windows = enabled;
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
    let blocked = host.state.plugin_probe.list_quarantine();
    Ok(Opened {
        host,
        prefs,
        license,
        files,
        blocked,
        active,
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
            license,
            files,
            blocked,
            active,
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
        self.license = license;
        if let Some(sh) = &self.shell {
            sh.set_close_to_tray(self.settings.preferences.minimize_to_system_tray);
        }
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
            self.open(Dialog::Devices);
        }
        if let Some(files) = self.report(files) {
            self.files.presets = files;
        }
        if let Some(list) = self.report(blocked) {
            self.files.quarantine = list;
        }
        if let Some(Some(graph)) = self.report(active) {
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
            } else {
                self.queue_start(true);
            }
        }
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
            self.fail(reason);
        }
        self.reveal_failure();
    }
}
