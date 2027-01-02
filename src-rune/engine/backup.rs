//! A one-time copy of the settings left by PatchTray versions before Rune.
//!
//! The first save that takes such a file over keeps its exact bytes beside it.
//! Rune leaves the file itself alone, but the earlier version may go on writing
//! it. Nothing here writes until a save does, and an existing copy is never
//! replaced or removed.

use crate::audio_config::SETTINGS_SCHEMA_VERSION;
use serde_json::Value;
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

const BACKUP: &str = "settings.pre-rune.json";

#[derive(Default)]
pub struct Backup {
    /// The copy the loader made of a file it could not parse.
    recovered: Option<PathBuf>,
}

impl Backup {
    pub fn recovered(&mut self, copy: PathBuf) {
        self.recovered = Some(copy);
    }

    /// Call before the save that takes over from the file at `path`. An error
    /// means that doing so now could leave earlier settings behind for good.
    pub fn before_import(&self, path: &Path) -> Result<(), String> {
        let Some(raw) = existing(path)? else {
            return Ok(());
        };
        match serde_json::from_str::<Value>(&raw) {
            Ok(doc) if has_native(&doc) => Ok(()),
            _ if self.has_recovered(&raw) => Ok(()),
            _ => keep(path, raw.as_bytes()),
        }
    }

    fn has_recovered(&self, raw: &str) -> bool {
        self.recovered
            .as_ref()
            .is_some_and(|copy| fs::read(copy).is_ok_and(|kept| kept == raw.as_bytes()))
    }
}

/// The settings file at `path`, if there is one. An error means that it cannot
/// be read, or that a newer version keeps settings in it that this one does
/// not know.
pub fn existing(path: &Path) -> Result<Option<String>, String> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "Cannot read the existing settings file. Resolve this before saving. {error}"
            ))
        }
    };
    let version = serde_json::from_str::<Value>(&raw)
        .ok()
        .and_then(|doc| doc.get("schema_version")?.as_u64());
    if version.is_some_and(|v| v != 1 && v != u64::from(SETTINGS_SCHEMA_VERSION)) {
        return Err(
            "The settings file belongs to a newer version of PatchTray, so it was left unchanged."
                .into(),
        );
    }
    Ok(Some(raw))
}

/// Earlier versions drop this section whenever they save.
fn has_native(doc: &Value) -> bool {
    doc.pointer("/preferences/native")
        .is_some_and(Value::is_object)
}

fn keep(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let backup = path.with_file_name(BACKUP);
    if backup.is_file() {
        return Ok(());
    }
    let made = staged(&backup, bytes)
        .and_then(|file| file.persist_noclobber(&backup).map_err(|e| e.error));
    match made {
        Ok(_) => Ok(()),
        // It appeared since the check above.
        Err(_) if backup.is_file() => Ok(()),
        Err(error) => Err(format!(
            "Your earlier settings are unchanged because PatchTray could not back them up to {} first. Check that folder's permissions and free space, then try again. {error}",
            backup.display()
        )),
    }
}

/// A complete, flushed file beside `target` that only needs its final name.
fn staged(target: &Path, bytes: &[u8]) -> io::Result<tempfile::NamedTempFile> {
    let dir = target.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut file = tempfile::Builder::new()
        .prefix(".settings-")
        .suffix(".tmp")
        .tempfile_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::super::{Profile, SETTINGS};
    use super::*;
    use crate::{
        audio_config::{AudioDeviceConfig, DeviceBackend, LatencyProfile},
        settings::{AppSettings, NativePreferences, RememberedRoute, SettingsLoadIssue},
    };
    use tempfile::{tempdir, TempDir};

    // Formatting and an unknown key that no PatchTray writer would reproduce.
    const V1: &str = "{ \"selected_device\":\"ASIO4ALL\",\r\n\t\"ui_scale\":125, \"mine\":1 }\r\n";
    const V2: &str = "{\"schema_version\":2,  \"active_preset\":\"Meeting\",\n\"mine\":[1, 2]}";
    const DAMAGED: &str = r#"{"schema_version":2,"audio_device":{"#;

    /// A new session. The profile outlives it on disk, as after a restart.
    fn session(temp: &TempDir) -> Profile {
        Profile::isolated(temp.path())
    }

    /// A profile that an earlier version left, with the paths of its settings
    /// and of the backup.
    fn with_settings(raw: impl AsRef<[u8]>) -> (TempDir, PathBuf, PathBuf) {
        let temp = tempdir().unwrap();
        let path = session(&temp).earlier_settings_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, raw).unwrap();
        let backup = path.with_file_name(BACKUP);
        (temp, path, backup)
    }

    fn fresh() -> (TempDir, PathBuf, PathBuf) {
        let (temp, path, backup) = with_settings("");
        fs::remove_file(&path).unwrap();
        (temp, path, backup)
    }

    fn scaled(ui_scale: u32) -> AppSettings {
        let mut prefs = AppSettings::default();
        prefs.preferences.ui_scale = ui_scale;
        prefs
    }

    fn native() -> AppSettings {
        let mut prefs = scaled(90);
        prefs.preferences.native.strong_contrast = true;
        prefs
    }

    /// Settings that use every field an earlier version drops.
    fn everything() -> AppSettings {
        let mut prefs = scaled(110);
        prefs.setup.completed = true;
        prefs.active_preset = "Meeting".into();
        prefs.audio_device = Some(AudioDeviceConfig {
            backend: DeviceBackend::WasapiShared,
            juce_type_name: DeviceBackend::WasapiShared.juce_type_name().into(),
            display_name: "Microphone to Headphones".into(),
            input_endpoint_id: Some("{in}".into()),
            output_endpoint_id: Some("{out}".into()),
            container_id: Some("independent-route-v1:sha256:test".into()),
            input_endpoint_name: Some("Microphone".into()),
            output_endpoint_name: Some("Headphones".into()),
            sample_rate_hz: Some(48_000),
            buffer_size_samples: Some(480),
            auto_reconnect: true,
            last_layout_fingerprint: Some("sha256:layout".into()),
            latency_profile: Some(LatencyProfile::Safe),
        });
        prefs.preferences.native = NativePreferences {
            strong_contrast: true,
            check_for_updates: true,
            minimap: true,
            still_cables: true,
            quiet_selection: true,
            confirmed_route: "sha256:route".into(),
            confirmed_layout: "sha256:layout".into(),
            recent_routes: vec![RememberedRoute {
                id: "sha256:recent".into(),
                layout: "sha256:recent-layout".into(),
                input_gain_tenths: -31,
                output_gain_tenths: -47,
            }],
            resume_audio: true,
            resume_needs_start: true,
            resume_needs_preset: true,
            input_gain_tenths: -125,
            output_gain_tenths: -237,
            headphone_endpoint: "{phones}".into(),
            headphone_name: "Headphones".into(),
            headphone_safe_buffer: true,
        };
        prefs
    }

    /// What version 0.5.7 does to its file. It saves at a login where Windows
    /// disagrees with the startup setting in there, and at any later change.
    fn earlier_version_saves(path: &Path, start_with_windows: bool) {
        let mut doc: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        doc["preferences"]["start_with_windows"] = start_with_windows.into();
        doc["preferences"].as_object_mut().unwrap().remove("native");
        if let Some(device) = doc["audio_device"].as_object_mut() {
            device.remove("latency_profile");
        }
        fs::write(path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    }

    fn files(path: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_first_save_takes_over_and_keeps_the_original_bytes_once() {
        for raw in [V1, V2] {
            let (temp, path, backup) = with_settings(raw);
            let profile = session(&temp);
            let report = profile.load();
            assert!(report.pre_rune && profile.imported());
            let mut prefs = report.settings;
            assert_eq!(files(&path), ["settings.json"], "loading writes nothing");

            prefs.preferences.ui_scale = 80;
            profile.save(&prefs, 1).unwrap();
            assert_eq!(fs::read_to_string(&backup).unwrap(), raw);
            assert_eq!(fs::read_to_string(&path).unwrap(), raw);
            assert_eq!(files(&path), ["settings.json", BACKUP, SETTINGS]);

            // The earlier version runs again, which no longer concerns Rune.
            let later = V2.replace("Meeting", "Later");
            fs::write(&path, &later).unwrap();
            let profile = session(&temp);
            let report = profile.load();
            assert!(!report.pre_rune && !profile.imported());
            assert_eq!(report.settings.preferences, prefs.preferences);
            assert_eq!(report.settings.audio_device, prefs.audio_device);
            assert_eq!(report.settings.active_preset, prefs.active_preset);
            profile.save(&native(), 1).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), later);
            assert_eq!(fs::read_to_string(&backup).unwrap(), raw);
            assert_eq!(files(&path).len(), 3);
        }
    }

    #[test]
    fn logins_and_saves_of_an_earlier_version_never_reach_our_settings() {
        // An upgrade from 0.5.7, then one from a preview that shared its file.
        for preview in [false, true] {
            let (temp, path, backup) = with_settings(V2);
            if preview {
                fs::write(&path, serde_json::to_vec_pretty(&everything()).unwrap()).unwrap();
            }
            let profile = session(&temp);
            let report = profile.load();
            assert!(profile.imported());
            assert_eq!(report.pre_rune, !preview);
            if preview {
                assert_eq!(report.settings, everything());
            }
            profile.save(&everything(), 1).unwrap();
            assert_eq!(backup.exists(), !preview);
            let saved = fs::read(profile.settings_path()).unwrap();

            // The user keeps both versions, logs in twice and changes
            // something in the earlier one each time.
            for _ in 0..2 {
                earlier_version_saves(&path, true);
                earlier_version_saves(&path, false);
                let theirs = fs::read(&path).unwrap();
                assert!(!has_native(&serde_json::from_slice(&theirs).unwrap()));

                let profile = session(&temp);
                let report = profile.load();
                assert!(report.issues.is_empty());
                assert!(!report.pre_rune && !profile.imported());
                assert_eq!(report.settings, everything());
                profile.save(&report.settings, 1).unwrap();
                assert_eq!(fs::read(profile.settings_path()).unwrap(), saved);
                assert_eq!(fs::read(&path).unwrap(), theirs);
            }
        }
    }

    #[test]
    fn a_damaged_or_newer_file_of_ours_never_falls_back_to_the_earlier_one() {
        let (temp, path, backup) = with_settings(V2);
        let profile = session(&temp);
        let own = profile.settings_path();
        fs::write(&own, DAMAGED).unwrap();
        let report = profile.load();
        assert!(matches!(
            report.issues[..],
            [SettingsLoadIssue::Corrupt {
                preserved_as: Some(_)
            }]
        ));
        assert_eq!(report.settings, AppSettings::default());
        assert!(!report.pre_rune && !profile.imported());
        profile.save(&native(), 1).unwrap();
        assert!(session(&temp).load().issues.is_empty());

        // A later version saved here before this one was installed again.
        const NEWER: &str = r#"{"schema_version":3,"active_preset":"Newer"}"#;
        fs::write(&own, NEWER).unwrap();
        let profile = session(&temp);
        let report = profile.load();
        assert_eq!(
            report.issues,
            [SettingsLoadIssue::UnsupportedSchemaVersion { found: 3 }]
        );
        assert_eq!(report.settings, AppSettings::default());
        assert!(!profile.imported());
        assert!(profile.save(&native(), 1).is_err());
        // The same if it appears only after loading.
        assert!(session(&temp).save(&native(), 1).is_err());
        assert_eq!(fs::read_to_string(&own).unwrap(), NEWER);
        assert_eq!(fs::read_to_string(&path).unwrap(), V2);
        assert!(!backup.exists());
    }

    #[test]
    fn an_existing_backup_is_never_replaced() {
        let (temp, path, backup) = with_settings(V2);
        fs::write(&backup, "sentinel").unwrap();
        session(&temp).save(&native(), 1).unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), "sentinel");

        // Even when it appears after the check, the move itself refuses.
        let late = staged(&backup, b"late").unwrap();
        assert!(late.persist_noclobber(&backup).is_err());
        assert_eq!(fs::read_to_string(&backup).unwrap(), "sentinel");
        assert!(files(&path).iter().all(|name| !name.ends_with(".tmp")));
    }

    #[test]
    fn a_fresh_install_never_gets_a_backup() {
        let (temp, path, backup) = fresh();
        for prefs in [scaled(100), scaled(110), native(), scaled(120), scaled(120)] {
            let profile = session(&temp);
            assert!(!profile.load().pre_rune && !profile.imported());
            profile.save(&prefs, 1).unwrap();
            profile.save(&scaled(130), 2).unwrap();
            profile.save(&prefs, 3).unwrap();
            assert!(!backup.exists());
        }
        assert_eq!(files(&path), [SETTINGS]);
        let saved = fs::read(session(&temp).settings_path()).unwrap();
        assert!(has_native(&serde_json::from_slice(&saved).unwrap()));
    }

    #[test]
    fn an_interrupted_import_starts_over() {
        let (temp, path, backup) = with_settings(V2);
        // The process ends after this step, before our own file exists.
        Backup::default().before_import(&path).unwrap();
        assert_eq!(files(&path), ["settings.json", BACKUP]);
        let profile = session(&temp);
        assert!(profile.load().pre_rune && profile.imported());
        profile.save(&scaled(130), 1).unwrap();
        assert!(!session(&temp).load().pre_rune);
        assert_eq!(fs::read_to_string(&backup).unwrap(), V2);
    }

    #[test]
    fn a_backup_the_user_removed_does_not_return() {
        let (temp, _, backup) = with_settings(V2);
        session(&temp).save(&scaled(110), 1).unwrap();
        session(&temp).save(&scaled(120), 1).unwrap();
        fs::remove_file(&backup).unwrap();
        session(&temp).save(&scaled(130), 1).unwrap();
        assert!(!backup.exists());
    }

    #[test]
    fn an_earlier_version_installed_later_is_not_imported() {
        let (temp, path, backup) = fresh();
        session(&temp).save(&scaled(110), 1).unwrap();
        fs::write(&path, V2).unwrap();
        let profile = session(&temp);
        assert_eq!(profile.load().settings.preferences.ui_scale, 110);
        assert!(!profile.imported());
        profile.save(&scaled(120), 1).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), V2);
        assert!(!backup.exists());
    }

    #[test]
    fn a_failed_backup_leaves_the_original_and_can_be_retried() {
        let (temp, path, backup) = with_settings(V2);
        fs::create_dir(&backup).unwrap();
        let profile = session(&temp);
        let error = profile.save(&native(), 1).unwrap_err();
        assert!(error.contains(BACKUP), "{error}");
        assert_eq!(fs::read_to_string(&path).unwrap(), V2);
        assert_eq!(files(&path), ["settings.json", BACKUP]);

        fs::remove_dir(&backup).unwrap();
        profile.save(&native(), 1).unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), V2);
    }

    #[test]
    fn saves_that_replace_nothing_make_no_backup() {
        let refused = |raw: &[u8], prefs: AppSettings| {
            let (temp, path, _) = with_settings(raw);
            assert!(session(&temp).save(&prefs, 1).is_err());
            assert_eq!(fs::read(&path).unwrap(), raw);
            assert_eq!(files(&path), ["settings.json"]);
        };
        refused(br#"{"schema_version":3}"#, native());
        refused(&[0xff, 0xfe], native());
        let mut invalid = native();
        invalid.active_preset = "a\u{1}b".into();
        refused(V2.as_bytes(), invalid);

        // An older snapshot that finishes late.
        let (temp, path, backup) = fresh();
        let profile = session(&temp);
        profile.save(&native(), 4).unwrap();
        fs::remove_file(profile.settings_path()).unwrap();
        fs::write(&path, V2).unwrap();
        profile.save(&scaled(110), 3).unwrap();
        assert_eq!(files(&path), ["settings.json"]);
        assert!(!backup.exists());
    }

    #[test]
    fn a_read_only_file_is_imported_and_left_alone() {
        let (temp, path, backup) = with_settings(V2);
        let read_only = |on| {
            let mut access = fs::metadata(&path).unwrap().permissions();
            access.set_readonly(on);
            fs::set_permissions(&path, access).unwrap();
        };
        read_only(true);
        let profile = session(&temp);
        let mut prefs = profile.load().settings;
        prefs.preferences.ui_scale = 80;
        // The second one replaces our own file, which must stay writable.
        let saves = [profile.save(&prefs, 1), profile.save(&prefs, 2)];
        let kept = fs::metadata(&path).unwrap().permissions().readonly();
        read_only(false);
        assert_eq!(saves, [Ok(()), Ok(())]);
        assert!(kept);
        assert_eq!(fs::read_to_string(&path).unwrap(), V2);
        assert_eq!(fs::read_to_string(&backup).unwrap(), V2);
        assert_eq!(session(&temp).load().settings, prefs);
    }

    #[test]
    fn a_damaged_file_is_kept_exactly_once() {
        // Loading already kept a copy, and this one is no use for going back.
        let (temp, path, backup) = with_settings(DAMAGED);
        let profile = session(&temp);
        profile.load();
        assert!(!profile.imported());
        assert_eq!(files(&path).len(), 2);
        profile.save(&scaled(110), 1).unwrap();
        session(&temp).save(&scaled(120), 1).unwrap();
        assert!(!backup.exists());
        assert_eq!(fs::read_to_string(&path).unwrap(), DAMAGED);

        // Damaged after loading, so this would be the only copy.
        let (temp, path, backup) = with_settings(V2);
        let profile = session(&temp);
        profile.load();
        fs::write(&path, DAMAGED).unwrap();
        profile.save(&scaled(110), 1).unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), DAMAGED);
    }
}
