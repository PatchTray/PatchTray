use std::fs;
use std::path::{Path, PathBuf};
use serde::{Deserialize, Serialize};

pub const UI_SCALE_MIN: u32 = 75;
pub const UI_SCALE_MAX: u32 = 150;
pub const UI_SCALE_DEFAULT: u32 = 100;
pub const SELECTED_DEVICE_MAX_LEN: usize = 256;
pub const PLUGIN_DIR_MAX_LEN: usize = 512;
pub const PLUGIN_DIRS_MAX: usize = 64;
pub const ACTIVE_PRESET_MAX_LEN: usize = 256;

/// GitHub raw URL for the committed JSON Schema (editor `$schema` + docs).
pub const SETTINGS_SCHEMA_URL: &str =
    "https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/settings.schema.json";

fn settings_schema_url() -> String {
    SETTINGS_SCHEMA_URL.to_string()
}

/// Default VST3 scan root on Windows.
pub fn default_plugin_directories() -> Vec<String> {
    vec!["C:\\Program Files\\Common Files\\VST3".to_string()]
}

/// Nested preference flags under `preferences` in settings.json.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Preferences {
    /// UI scale percent (75–150). Applied via webview zoom.
    pub ui_scale: u32,
    pub start_with_windows: bool,
    pub minimize_to_system_tray: bool,
    pub hardware_acceleration: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            ui_scale: UI_SCALE_DEFAULT,
            start_with_windows: false,
            minimize_to_system_tray: true,
            hardware_acceleration: true,
        }
    }
}

/// First-run setup wizard gate under `setup` in settings.json.
///
/// Cold install (missing settings.json) defaults to `completed: false`.
/// Existing installs whose file lacks a `setup` key are migrated to
/// `completed: true` on load so veterans never re-see the wizard.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SetupState {
    pub completed: bool,
    /// ISO-8601 timestamp when setup finished or was skipped (optional).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    pub skipped: bool,
}

impl Default for SetupState {
    fn default() -> Self {
        Self {
            completed: false,
            completed_at: None,
            skipped: false,
        }
    }
}

/// Interactive tutorial state under `tutorial` in settings.json.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TutorialState {
    pub completed: bool,
    /// ISO-8601 timestamp when the tutorial was finished or skipped (optional).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    pub skipped: bool,
    pub current_step: u32,
}

impl Default for TutorialState {
    fn default() -> Self {
        Self {
            completed: false,
            completed_at: None,
            skipped: false,
            current_step: 0,
        }
    }
}

/// User settings stored at `%APPDATA%/<identifier>/settings.json`.
///
/// Schema (see `json_schema/settings.schema.json`):
/// ```json
/// {
///   "$schema": "https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/settings.schema.json",
///   "selected_device": "DRIVER NAME",
///   "preferences": {
///     "ui_scale": 110,
///     "start_with_windows": false,
///     "minimize_to_system_tray": true,
///     "hardware_acceleration": true
///   },
///   "plugin_directories": ["path", "path2"],
///   "setup": {
///     "completed": true,
///     "completed_at": "2026-07-08T12:00:00Z",
///     "skipped": false
///   },
///   "tutorial": {
///     "completed": false,
///     "completed_at": null,
///     "skipped": false,
///     "current_step": 0
///   },
///   "active_preset": "Default"
/// }
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AppSettings {
    /// JSON Schema URL for editor validation (always rewritten on save).
    #[serde(rename = "$schema", default = "settings_schema_url")]
    pub schema: String,
    pub selected_device: String,
    pub preferences: Preferences,
    pub plugin_directories: Vec<String>,
    /// First-run wizard completion flag (additive; missing key migrates on load).
    #[serde(default)]
    pub setup: SetupState,
    /// Interactive tutorial state (additive; missing key keeps defaults).
    #[serde(default)]
    pub tutorial: TutorialState,
    /// Last selected/saved preset name. Free tier may only use this single
    /// preset when multiple files exist. Empty string means none selected.
    ///
    /// Authorization state: written by Rust only, after an authorized preset
    /// save, load, rename, or delete. It is deliberately absent from
    /// [`SettingsUpdate`], the document the frontend may submit.
    #[serde(default)]
    pub active_preset: String,
}

/// The settings document the frontend may write.
///
/// A mirror of [`AppSettings`] minus `active_preset`. Splitting the type — as
/// opposed to filtering the field after deserialization — means there is no
/// representation in which a submitted `active_preset` exists at all, so no
/// future edit to the update path can accidentally begin honouring one. Unknown
/// keys are ignored rather than rejected, keeping older frontends compatible.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SettingsUpdate {
    #[serde(rename = "$schema", default = "settings_schema_url")]
    pub schema: String,
    pub selected_device: String,
    pub preferences: Preferences,
    pub plugin_directories: Vec<String>,
    #[serde(default)]
    pub setup: SetupState,
    #[serde(default)]
    pub tutorial: TutorialState,
}

impl Default for SettingsUpdate {
    /// Mirrors [`AppSettings::default`] so a document that omits keys lands on
    /// the same defaults it would have on a cold install.
    fn default() -> Self {
        let defaults = AppSettings::default();
        Self {
            schema: defaults.schema,
            selected_device: defaults.selected_device,
            preferences: defaults.preferences,
            plugin_directories: defaults.plugin_directories,
            setup: defaults.setup,
            tutorial: defaults.tutorial,
        }
    }
}

impl SettingsUpdate {
    /// Combine a frontend-submitted document with the server-held
    /// `active_preset`, which the caller reads from authoritative state.
    pub fn into_settings(self, active_preset: String) -> AppSettings {
        AppSettings {
            schema: self.schema,
            selected_device: self.selected_device,
            preferences: self.preferences,
            plugin_directories: self.plugin_directories,
            setup: self.setup,
            tutorial: self.tutorial,
            active_preset,
        }
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema: settings_schema_url(),
            selected_device: String::new(),
            preferences: Preferences::default(),
            plugin_directories: default_plugin_directories(),
            // Missing settings.json = cold install → show wizard.
            setup: SetupState::default(),
            tutorial: TutorialState::default(),
            active_preset: String::new(),
        }
    }
}

/// Legacy flat shape (pre nested preferences) for one-time migration.
#[derive(Debug, Deserialize)]
struct LegacyFlatSettings {
    selected_device: Option<String>,
    ui_scale: Option<u32>,
}

pub fn settings_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("settings.json")
}

pub fn clamp_ui_scale(value: u32) -> u32 {
    value.clamp(UI_SCALE_MIN, UI_SCALE_MAX)
}

/// Normalize fields that have safe defaults (clamp, trim, dedupe).
pub fn normalize_settings(settings: &mut AppSettings) {
    // Always pin the canonical schema URL so editors resolve the repo schema.
    settings.schema = settings_schema_url();
    settings.selected_device = settings.selected_device.trim().to_string();
    settings.active_preset = settings.active_preset.trim().to_string();
    settings.preferences.ui_scale = clamp_ui_scale(settings.preferences.ui_scale);
    settings.tutorial.current_step = settings.tutorial.current_step.clamp(0, 5);

    let mut seen = std::collections::HashSet::new();
    let mut dirs = Vec::new();
    for dir in settings.plugin_directories.drain(..) {
        let trimmed = dir.trim().to_string();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.clone()) {
            dirs.push(trimmed);
        }
    }
    if dirs.is_empty() {
        dirs = default_plugin_directories();
    }
    settings.plugin_directories = dirs;
}

/// Validate settings before writing. Returns a human-readable error on failure.
pub fn validate_settings(settings: &AppSettings) -> Result<(), String> {
    if settings.selected_device.len() > SELECTED_DEVICE_MAX_LEN {
        return Err(format!(
            "selected_device too long (max {SELECTED_DEVICE_MAX_LEN} characters)"
        ));
    }
    if settings
        .selected_device
        .chars()
        .any(|c| c.is_control() || c == '\0')
    {
        return Err("selected_device contains invalid control characters".into());
    }

    if settings.active_preset.len() > ACTIVE_PRESET_MAX_LEN {
        return Err(format!(
            "active_preset too long (max {ACTIVE_PRESET_MAX_LEN} characters)"
        ));
    }
    if settings
        .active_preset
        .chars()
        .any(|c| c.is_control() || c == '\0')
    {
        return Err("active_preset contains invalid control characters".into());
    }

    let scale = settings.preferences.ui_scale;
    if !(UI_SCALE_MIN..=UI_SCALE_MAX).contains(&scale) {
        return Err(format!(
            "preferences.ui_scale must be between {UI_SCALE_MIN} and {UI_SCALE_MAX} (got {scale})"
        ));
    }

    if settings.tutorial.current_step > 5 {
        return Err(format!(
            "tutorial.current_step must be between 0 and 5 (got {})",
            settings.tutorial.current_step
        ));
    }

    if settings.plugin_directories.len() > PLUGIN_DIRS_MAX {
        return Err(format!(
            "plugin_directories exceeds max of {PLUGIN_DIRS_MAX} entries"
        ));
    }

    for (i, dir) in settings.plugin_directories.iter().enumerate() {
        if dir.trim().is_empty() {
            return Err(format!("plugin_directories[{i}] is empty"));
        }
        if dir.len() > PLUGIN_DIR_MAX_LEN {
            return Err(format!(
                "plugin_directories[{i}] too long (max {PLUGIN_DIR_MAX_LEN} characters)"
            ));
        }
        if dir.chars().any(|c| c.is_control() || c == '\0') {
            return Err(format!(
                "plugin_directories[{i}] contains invalid control characters"
            ));
        }
        // Block obvious path traversal tokens in stored paths.
        if dir.contains("\0") || dir.split(['/', '\\']).any(|seg| seg == "..") {
            return Err(format!("plugin_directories[{i}] is not a valid path"));
        }
    }

    Ok(())
}

/// Existing installs that predate the setup wizard: file exists without a
/// `setup` key → treat as completed so the wizard never re-opens for veterans.
fn migrate_missing_setup_key(raw_value: &serde_json::Value, settings: &mut AppSettings) {
    if raw_value.get("setup").is_none() {
        settings.setup = SetupState {
            completed: true,
            completed_at: None,
            skipped: false,
        };
    }
}

/// Existing installs that predate the tutorial: file exists without a
/// `tutorial` key → keep defaults (completed: false).
fn migrate_missing_tutorial_key(raw_value: &serde_json::Value, settings: &mut AppSettings) {
    if raw_value.get("tutorial").is_none() {
        settings.tutorial = TutorialState::default();
    }
}

fn parse_settings_json(raw: &str) -> AppSettings {
    // Detect legacy flat shape first: top-level ui_scale without preferences object.
    // (Nested AppSettings still deserializes flat JSON via #[serde(default)], so order matters.)
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) {
        let is_legacy_flat = value.get("preferences").is_none()
            && (value.get("ui_scale").is_some() || value.get("selected_device").is_some())
            && value.get("plugin_directories").is_none();
        if is_legacy_flat {
            if let Ok(legacy) = serde_json::from_value::<LegacyFlatSettings>(value.clone()) {
                let mut settings = AppSettings::default();
                if let Some(device) = legacy.selected_device {
                    settings.selected_device = device;
                }
                if let Some(scale) = legacy.ui_scale {
                    settings.preferences.ui_scale = scale;
                }
                // Legacy files are pre-wizard installs.
                migrate_missing_setup_key(&value, &mut settings);
                migrate_missing_tutorial_key(&value, &mut settings);
                normalize_settings(&mut settings);
                return settings;
            }
        }

        if let Ok(mut settings) = serde_json::from_value::<AppSettings>(value.clone()) {
            migrate_missing_setup_key(&value, &mut settings);
            migrate_missing_tutorial_key(&value, &mut settings);
            normalize_settings(&mut settings);
            return settings;
        }
    }

    if let Ok(mut settings) = serde_json::from_str::<AppSettings>(raw) {
        normalize_settings(&mut settings);
        return settings;
    }

    AppSettings::default()
}

pub fn load_settings(path: &Path) -> AppSettings {
    let Ok(raw) = fs::read_to_string(path) else {
        return AppSettings::default();
    };
    parse_settings_json(&raw)
}

/// Validate + normalize, then write settings.json. Rejects invalid documents.
pub fn save_settings(path: &Path, settings: &AppSettings) -> Result<AppSettings, String> {
    let mut normalized = settings.clone();
    normalize_settings(&mut normalized);
    validate_settings(&normalized)?;

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let raw = serde_json::to_string_pretty(&normalized).map_err(|e| e.to_string())?;
    // Atomic-ish write: temp file then rename.
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, raw).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })?;
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_default() {
        let s = AppSettings::default();
        assert!(validate_settings(&s).is_ok());
    }

    #[test]
    fn rejects_bad_ui_scale() {
        let mut s = AppSettings::default();
        s.preferences.ui_scale = 200;
        // normalize would clamp; validate on un-normalized rejects
        assert!(validate_settings(&s).is_err());
    }

    #[test]
    fn migrates_legacy_flat() {
        let raw = r#"{"selected_device":"ASIO4ALL","ui_scale":125}"#;
        let s = parse_settings_json(raw);
        assert_eq!(s.selected_device, "ASIO4ALL");
        assert_eq!(s.preferences.ui_scale, 125);
        assert!(s.preferences.minimize_to_system_tray);
    }

    #[test]
    fn parses_nested_schema() {
        let raw = r#"{
          "selected_device": "Driver",
          "preferences": {
            "ui_scale": 110,
            "start_with_windows": true,
            "minimize_to_system_tray": false,
            "hardware_acceleration": false
          },
          "plugin_directories": ["D:/VST3"]
        }"#;
        let s = parse_settings_json(raw);
        assert_eq!(s.selected_device, "Driver");
        assert_eq!(s.preferences.ui_scale, 110);
        assert!(s.preferences.start_with_windows);
        assert!(!s.preferences.minimize_to_system_tray);
        assert!(!s.preferences.hardware_acceleration);
        assert_eq!(s.plugin_directories, vec!["D:/VST3".to_string()]);
        assert_eq!(s.schema, SETTINGS_SCHEMA_URL);
    }

    #[test]
    fn save_writes_schema_url() {
        let dir = std::env::temp_dir().join(format!(
            "patchtray_settings_test_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("settings.json");
        let saved = save_settings(&path, &AppSettings::default()).expect("save");
        assert_eq!(saved.schema, SETTINGS_SCHEMA_URL);
        let raw = fs::read_to_string(&path).expect("read");
        assert!(raw.contains(SETTINGS_SCHEMA_URL));
        assert!(raw.contains("\"$schema\""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_empty_plugin_dir_after_normalize_fills_default() {
        let mut s = AppSettings::default();
        s.plugin_directories = vec!["   ".to_string()];
        normalize_settings(&mut s);
        assert_eq!(s.plugin_directories, default_plugin_directories());
        assert!(validate_settings(&s).is_ok());
    }

    #[test]
    fn default_setup_is_incomplete() {
        let s = AppSettings::default();
        assert!(!s.setup.completed);
        assert!(!s.setup.skipped);
        assert!(s.setup.completed_at.is_none());
    }

    #[test]
    fn missing_setup_key_migrates_to_completed() {
        // Existing nested settings.json without setup → veterans skip wizard.
        let raw = r#"{
          "selected_device": "Driver",
          "preferences": {
            "ui_scale": 100,
            "start_with_windows": false,
            "minimize_to_system_tray": true,
            "hardware_acceleration": true
          },
          "plugin_directories": ["D:/VST3"]
        }"#;
        let s = parse_settings_json(raw);
        assert!(s.setup.completed);
        assert!(!s.setup.skipped);
        assert_eq!(s.selected_device, "Driver");
    }

    #[test]
    fn explicit_setup_incomplete_is_honored() {
        let raw = r#"{
          "selected_device": "",
          "preferences": {
            "ui_scale": 100,
            "start_with_windows": false,
            "minimize_to_system_tray": true,
            "hardware_acceleration": true
          },
          "plugin_directories": ["C:\\Program Files\\Common Files\\VST3"],
          "setup": {
            "completed": false,
            "skipped": false
          }
        }"#;
        let s = parse_settings_json(raw);
        assert!(!s.setup.completed);
        assert!(!s.setup.skipped);
    }

    #[test]
    fn explicit_setup_completed_is_honored() {
        let raw = r#"{
          "selected_device": "ASIO4ALL",
          "preferences": {
            "ui_scale": 100,
            "start_with_windows": false,
            "minimize_to_system_tray": true,
            "hardware_acceleration": true
          },
          "plugin_directories": ["C:\\Program Files\\Common Files\\VST3"],
          "setup": {
            "completed": true,
            "completed_at": "2026-07-08T12:00:00Z",
            "skipped": true
          }
        }"#;
        let s = parse_settings_json(raw);
        assert!(s.setup.completed);
        assert!(s.setup.skipped);
        assert_eq!(
            s.setup.completed_at.as_deref(),
            Some("2026-07-08T12:00:00Z")
        );
    }

    #[test]
    fn legacy_flat_migrates_setup_completed() {
        let raw = r#"{"selected_device":"ASIO4ALL","ui_scale":125}"#;
        let s = parse_settings_json(raw);
        assert!(s.setup.completed);
    }

    #[test]
    fn save_round_trips_setup() {
        let dir = std::env::temp_dir().join(format!(
            "patchtray_settings_setup_test_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("settings.json");
        let mut s = AppSettings::default();
        s.setup = SetupState {
            completed: true,
            completed_at: Some("2026-07-08T12:00:00Z".into()),
            skipped: false,
        };
        let saved = save_settings(&path, &s).expect("save");
        assert!(saved.setup.completed);
        let loaded = load_settings(&path);
        assert!(loaded.setup.completed);
        assert_eq!(
            loaded.setup.completed_at.as_deref(),
            Some("2026-07-08T12:00:00Z")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_missing_file_is_incomplete_setup() {
        let path = std::env::temp_dir().join(format!(
            "patchtray_settings_missing_{}.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);
        let s = load_settings(&path);
        assert!(!s.setup.completed);
    }

    #[test]
    fn default_tutorial_is_incomplete() {
        let s = AppSettings::default();
        assert!(!s.tutorial.completed);
        assert!(!s.tutorial.skipped);
        assert_eq!(s.tutorial.current_step, 0);
        assert!(s.tutorial.completed_at.is_none());
    }

    #[test]
    fn missing_tutorial_key_keeps_defaults() {
        let raw = r#"{
          "selected_device": "Driver",
          "preferences": {
            "ui_scale": 100,
            "start_with_windows": false,
            "minimize_to_system_tray": true,
            "hardware_acceleration": true
          },
          "plugin_directories": ["D:/VST3"]
        }"#;
        let s = parse_settings_json(raw);
        assert!(!s.tutorial.completed);
        assert!(!s.tutorial.skipped);
        assert_eq!(s.tutorial.current_step, 0);
    }

    #[test]
    fn explicit_tutorial_completed_is_honored() {
        let raw = r#"{
          "selected_device": "ASIO4ALL",
          "preferences": {
            "ui_scale": 100,
            "start_with_windows": false,
            "minimize_to_system_tray": true,
            "hardware_acceleration": true
          },
          "plugin_directories": ["C:\\Program Files\\Common Files\\VST3"],
          "tutorial": {
            "completed": true,
            "completed_at": "2026-07-08T12:00:00Z",
            "skipped": true,
            "current_step": 3
          }
        }"#;
        let s = parse_settings_json(raw);
        assert!(s.tutorial.completed);
        assert!(s.tutorial.skipped);
        assert_eq!(s.tutorial.current_step, 3);
        assert_eq!(
            s.tutorial.completed_at.as_deref(),
            Some("2026-07-08T12:00:00Z")
        );
    }

    #[test]
    fn save_round_trips_tutorial() {
        let dir = std::env::temp_dir().join(format!(
            "patchtray_settings_tutorial_test_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("settings.json");
        let mut s = AppSettings::default();
        s.tutorial = TutorialState {
            completed: true,
            completed_at: Some("2026-07-08T12:00:00Z".into()),
            skipped: false,
            current_step: 4,
        };
        let saved = save_settings(&path, &s).expect("save");
        assert!(saved.tutorial.completed);
        assert_eq!(saved.tutorial.current_step, 4);
        let loaded = load_settings(&path);
        assert!(loaded.tutorial.completed);
        assert_eq!(loaded.tutorial.current_step, 4);
        assert_eq!(
            loaded.tutorial.completed_at.as_deref(),
            Some("2026-07-08T12:00:00Z")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn current_step_clamped_to_0_5() {
        let mut s = AppSettings::default();
        s.tutorial.current_step = 10;
        normalize_settings(&mut s);
        assert_eq!(s.tutorial.current_step, 5);
        assert!(validate_settings(&s).is_ok());
    }

    #[test]
    fn default_active_preset_is_empty() {
        let s = AppSettings::default();
        assert_eq!(s.active_preset, "");
    }

    #[test]
    fn normalize_trims_active_preset() {
        let mut s = AppSettings::default();
        s.active_preset = "  Default  ".to_string();
        normalize_settings(&mut s);
        assert_eq!(s.active_preset, "Default");
    }

    #[test]
    fn rejects_active_preset_too_long() {
        let mut s = AppSettings::default();
        s.active_preset = "x".repeat(ACTIVE_PRESET_MAX_LEN + 1);
        assert!(validate_settings(&s).is_err());
    }

    #[test]
    fn rejects_active_preset_control_chars() {
        let mut s = AppSettings::default();
        s.active_preset = "bad\nname".to_string();
        assert!(validate_settings(&s).is_err());
    }

    #[test]
    fn save_round_trips_active_preset() {
        let dir = std::env::temp_dir().join(format!(
            "patchtray_settings_active_preset_test_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("settings.json");
        let mut s = AppSettings::default();
        s.active_preset = "My Preset".to_string();
        let saved = save_settings(&path, &s).expect("save");
        assert_eq!(saved.active_preset, "My Preset");
        let loaded = load_settings(&path);
        assert_eq!(loaded.active_preset, "My Preset");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_active_preset_key_defaults_empty() {
        let raw = r#"{
          "selected_device": "Driver",
          "preferences": {
            "ui_scale": 100,
            "start_with_windows": false,
            "minimize_to_system_tray": true,
            "hardware_acceleration": true
          },
          "plugin_directories": ["D:/VST3"]
        }"#;
        let s = parse_settings_json(raw);
        assert_eq!(s.active_preset, "");
    }
}
