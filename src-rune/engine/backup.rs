//! A one-time copy of the settings left by PatchTray versions before Rune.
//!
//! The first save that would replace such a file keeps its exact bytes beside
//! it, so going back to the earlier version loses nothing. Nothing here writes
//! until a save does, and an existing copy is never replaced or removed.

use crate::{
    audio_config::SETTINGS_SCHEMA_VERSION,
    settings::{self, AppSettings},
};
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

    /// Call before every save. An error means that replacing the settings now
    /// could lose the only copy of the earlier ones.
    pub fn before_save(&self, path: &Path, prefs: &AppSettings) -> Result<(), String> {
        // A save that will be rejected replaces nothing.
        let mut next = prefs.clone();
        settings::normalize_settings(&mut next);
        settings::validate_settings(&next)?;

        match fs::read_to_string(path) {
            Ok(raw) => {
                let current = serde_json::from_str::<Value>(&raw).ok();
                let version = current
                    .as_ref()
                    .and_then(|doc| doc.get("schema_version")?.as_u64());
                if version.is_some_and(|v| v != 1 && v != u64::from(SETTINGS_SCHEMA_VERSION)) {
                    return Err("The settings file belongs to a newer version of PatchTray, so it was left unchanged.".into());
                }
                match current {
                    Some(doc) if has_native(&doc) => {}
                    _ if self.has_recovered(&raw) => {}
                    _ => keep(path, raw.as_bytes())?,
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "Cannot read the existing settings file. Resolve this before saving. {error}"
                ))
            }
        }
        Ok(())
    }

    fn has_recovered(&self, raw: &str) -> bool {
        self.recovered
            .as_ref()
            .is_some_and(|copy| fs::read(copy).is_ok_and(|kept| kept == raw.as_bytes()))
    }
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
    if fs::metadata(path).is_ok_and(|file| file.permissions().readonly()) {
        return Err(format!(
            "{} is read-only. Clear Read-only in its Windows properties, then try again.",
            path.display()
        ));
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
    use super::super::Profile;
    use super::*;
    use tempfile::{tempdir, TempDir};

    // Formatting and an unknown key that no PatchTray writer would reproduce.
    const V1: &str = "{ \"selected_device\":\"ASIO4ALL\",\r\n\t\"ui_scale\":125, \"mine\":1 }\r\n";
    const V2: &str = "{\"schema_version\":2,  \"active_preset\":\"Meeting\",\n\"mine\":[1, 2]}";

    /// A new session. The profile outlives it on disk, as after a restart.
    fn session(temp: &TempDir) -> Profile {
        Profile::isolated(temp.path())
    }

    fn with_settings(raw: impl AsRef<[u8]>) -> (TempDir, PathBuf, PathBuf) {
        let temp = tempdir().unwrap();
        let path = session(&temp).settings_path();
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

    fn files(path: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_first_save_keeps_the_original_bytes_once() {
        for raw in [V1, V2] {
            let (temp, path, backup) = with_settings(raw);
            let profile = session(&temp);
            let report = profile.load();
            assert!(report.pre_rune);
            let mut prefs = report.settings;
            assert_eq!(files(&path), ["settings.json"], "loading writes nothing");

            prefs.preferences.ui_scale = 80;
            profile.save(&prefs, 1).unwrap();
            assert_eq!(fs::read_to_string(&backup).unwrap(), raw);
            assert!(!session(&temp).load().pre_rune);
            assert_eq!(session(&temp).load().settings.preferences.ui_scale, 80);

            // The earlier version runs again, then Rune replaces its settings.
            fs::write(&path, V2.replace("Meeting", "Later")).unwrap();
            profile.save(&native(), 2).unwrap();
            session(&temp).save(&prefs, 1).unwrap();
            assert_eq!(fs::read_to_string(&backup).unwrap(), raw);
            assert!(files(&path).iter().all(|name| !name.ends_with(".tmp")));
        }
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
            profile.load();
            profile.save(&prefs, 1).unwrap();
            profile.save(&scaled(130), 2).unwrap();
            profile.save(&prefs, 3).unwrap();
            assert!(!backup.exists());
        }
        assert_eq!(files(&path), ["settings.json"]);
        let saved = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(has_native(&saved));
    }

    #[test]
    fn an_interrupted_save_does_not_disown_the_current_file() {
        let (temp, path, backup) = fresh();
        session(&temp).save(&scaled(110), 1).unwrap();
        // The process ends after this step, before the settings are replaced.
        Backup::default().before_save(&path, &scaled(120)).unwrap();
        session(&temp).save(&scaled(130), 1).unwrap();
        assert!(!backup.exists());
    }

    #[test]
    fn a_backup_the_user_removed_does_not_return_with_native_settings() {
        let (temp, _, backup) = with_settings(V2);
        session(&temp).save(&scaled(110), 1).unwrap();
        session(&temp).save(&scaled(120), 1).unwrap();
        fs::remove_file(&backup).unwrap();
        session(&temp).save(&scaled(130), 1).unwrap();
        assert!(!backup.exists());
    }

    #[test]
    fn an_earlier_version_used_after_a_fresh_install_is_backed_up() {
        let (temp, path, backup) = fresh();
        session(&temp).save(&scaled(110), 1).unwrap();
        fs::write(&path, V2).unwrap();
        session(&temp).save(&scaled(110), 1).unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), V2);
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
        fs::write(&path, V2).unwrap();
        profile.save(&scaled(110), 3).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), V2);
        assert!(!backup.exists());
    }

    #[test]
    fn a_read_only_file_is_reported_and_left_alone() {
        let (temp, path, _) = with_settings(V2);
        let read_only = |on| {
            let mut access = fs::metadata(&path).unwrap().permissions();
            access.set_readonly(on);
            fs::set_permissions(&path, access).unwrap();
        };
        read_only(true);
        let result = session(&temp).save(&native(), 1);
        read_only(false);
        assert!(result.unwrap_err().contains("read-only"));
        assert_eq!(fs::read_to_string(&path).unwrap(), V2);
        assert_eq!(files(&path), ["settings.json"]);
    }

    #[test]
    fn a_damaged_file_is_kept_exactly_once() {
        const DAMAGED: &str = r#"{"schema_version":2,"audio_device":{"#;
        // Loading already kept a copy, and this one is no use for going back.
        let (temp, path, backup) = with_settings(DAMAGED);
        let profile = session(&temp);
        profile.load();
        assert_eq!(files(&path).len(), 2);
        profile.save(&scaled(110), 1).unwrap();
        session(&temp).save(&scaled(120), 1).unwrap();
        assert!(!backup.exists());

        // Damaged after loading, so this would be the only copy.
        let (temp, path, backup) = with_settings(V2);
        let profile = session(&temp);
        profile.load();
        fs::write(&path, DAMAGED).unwrap();
        profile.save(&scaled(110), 1).unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), DAMAGED);
    }
}
