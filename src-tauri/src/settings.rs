use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::audio_config::{self, AudioDeviceConfig, SETTINGS_SCHEMA_VERSION};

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

fn current_schema_version() -> u32 {
    SETTINGS_SCHEMA_VERSION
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
    /// On cold start, substitute the device's observed rate for a stale saved rate.
    pub match_device_sample_rate_on_startup: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            ui_scale: UI_SCALE_DEFAULT,
            start_with_windows: false,
            minimize_to_system_tray: true,
            hardware_acceleration: true,
            match_device_sample_rate_on_startup: true,
        }
    }
}

/// First-run setup wizard gate under `setup` in settings.json.
///
/// Cold install (missing settings.json) defaults to `completed: false`.
/// Existing installs whose file lacks a `setup` key are migrated to
/// `completed: true` on load so veterans never re-see the wizard.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SetupState {
    pub completed: bool,
    /// ISO-8601 timestamp when setup finished or was skipped (optional).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    pub skipped: bool,
}

/// Interactive tutorial state under `tutorial` in settings.json.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TutorialState {
    pub completed: bool,
    /// ISO-8601 timestamp when the tutorial was finished or skipped (optional).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    pub skipped: bool,
    pub current_step: u32,
}

/// User settings stored at `%APPDATA%/<identifier>/settings.json`.
///
/// Schema v2 (see `json_schema/settings.schema.json` and
/// `docs/general-device-io-plan.md` §5.2):
/// ```json
/// {
///   "$schema": "https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/settings.schema.json",
///   "schema_version": 2,
///   "audio_device": {
///     "backend": "asio",
///     "juce_type_name": "ASIO",
///     "display_name": "Voicemeeter Potato Insert Virtual ASIO",
///     "input_endpoint_id": null,
///     "output_endpoint_id": null,
///     "container_id": null,
///     "input_endpoint_name": "Voicemeeter Potato Insert Virtual ASIO",
///     "output_endpoint_name": "Voicemeeter Potato Insert Virtual ASIO",
///     "sample_rate_hz": null,
///     "buffer_size_samples": null,
///     "auto_reconnect": true,
///     "last_layout_fingerprint": null
///   },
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
///
/// v1 documents (missing `schema_version`, flat `selected_device` string) are
/// migrated in memory on load; saves always write v2.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AppSettings {
    /// JSON Schema URL for editor validation (always rewritten on save).
    #[serde(rename = "$schema", default = "settings_schema_url")]
    pub schema: String,
    /// On-disk document version. Missing on disk means v1 and is migrated on
    /// load; saves always write the current version.
    #[serde(default = "current_schema_version")]
    pub schema_version: u32,
    /// DEPRECATED v1 device string. Read during v1 load and migrated into
    /// `audio_device`; never written to disk. Kept in memory so the legacy
    /// update path keeps working until the device IPC lands.
    #[serde(default, skip_serializing)]
    pub selected_device: String,
    /// Structured v2 audio device selection; `None` = no device configured.
    #[serde(default)]
    pub audio_device: Option<AudioDeviceConfig>,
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
    /// Structured v2 device selection (spec §5.2), patch semantics: a
    /// submitted config replaces the persisted selection and is validated on
    /// update against the save-time V2 structural rules; `None` — key absent
    /// or explicit null — leaves the persisted selection unchanged.
    #[serde(default)]
    pub audio_device: Option<AudioDeviceConfig>,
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
            audio_device: defaults.audio_device,
            preferences: defaults.preferences,
            plugin_directories: defaults.plugin_directories,
            setup: defaults.setup,
            tutorial: defaults.tutorial,
        }
    }
}

impl SettingsUpdate {
    /// Combine a frontend-submitted document with the server-held
    /// `active_preset` and the prior `audio_device` selection, both read from
    /// authoritative state.
    ///
    /// A submitted `audio_device` wins; `None` carries the prior selection
    /// over unchanged. When nothing was ever selected, a legacy
    /// `selected_device` string is still migrated into `audio_device` by
    /// [`normalize_settings`] (spec §5.2 rule 2).
    pub fn into_settings(
        self,
        active_preset: String,
        prior_audio_device: Option<AudioDeviceConfig>,
    ) -> AppSettings {
        AppSettings {
            schema: self.schema,
            schema_version: SETTINGS_SCHEMA_VERSION,
            selected_device: self.selected_device,
            audio_device: self.audio_device.or(prior_audio_device),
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
            schema_version: SETTINGS_SCHEMA_VERSION,
            selected_device: String::new(),
            audio_device: None,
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
    // Saves always serialize the current schema version (spec §5.2 rule 4).
    settings.schema_version = SETTINGS_SCHEMA_VERSION;
    settings.selected_device = settings.selected_device.trim().to_string();
    // v1 → v2 device migration (spec §5.2 rule 2): a legacy selected_device
    // string becomes an ASIO config. An explicit audio_device always wins.
    if settings.audio_device.is_none() {
        settings.audio_device =
            audio_config::audio_config_from_legacy_selected_device(&settings.selected_device);
    }
    if let Some(device) = settings.audio_device.as_mut() {
        audio_config::normalize_audio_device_config(device);
    }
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

/// Validate one device identity/presentation string (length + control chars).
fn validate_device_string(field: &str, value: &str) -> Result<(), String> {
    if value.len() > SELECTED_DEVICE_MAX_LEN {
        return Err(format!(
            "{field} too long (max {SELECTED_DEVICE_MAX_LEN} characters)"
        ));
    }
    if value.chars().any(|c| c.is_control() || c == '\0') {
        return Err(format!("{field} contains invalid control characters"));
    }
    Ok(())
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

    if let Some(device) = &settings.audio_device {
        // Structural contract only (V2). Endpoint/container identity (V4) and
        // directionality (V3) are enforced at apply time, not on save.
        audio_config::validate_config_structure(device).map_err(|e| e.to_string())?;
        validate_device_string("audio_device.display_name", &device.display_name)?;
        for (field, value) in [
            (
                "audio_device.juce_type_name",
                Some(device.juce_type_name.as_str()),
            ),
            (
                "audio_device.input_endpoint_id",
                device.input_endpoint_id.as_deref(),
            ),
            (
                "audio_device.output_endpoint_id",
                device.output_endpoint_id.as_deref(),
            ),
            ("audio_device.container_id", device.container_id.as_deref()),
            (
                "audio_device.input_endpoint_name",
                device.input_endpoint_name.as_deref(),
            ),
            (
                "audio_device.output_endpoint_name",
                device.output_endpoint_name.as_deref(),
            ),
        ]
        .into_iter()
        .filter_map(|(field, value)| value.map(|v| (field, v)))
        {
            validate_device_string(field, value)?;
        }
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

/// Why a settings document could not be used as-is. Each variant surfaces
/// the V32 condition (spec §6): start with no device and preserve the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsLoadIssue {
    /// The file was not valid JSON or not a recognizable settings document.
    /// The original content was preserved beside settings.json as
    /// `settings.corrupt-<UTC timestamp>.json` (best-effort).
    Corrupt { preserved_as: Option<PathBuf> },
    /// The file declares a schema version this build does not understand.
    /// Fail closed: the file is left untouched and defaults are loaded.
    UnsupportedSchemaVersion { found: u64 },
}

impl SettingsLoadIssue {
    /// Stable validation code for the condition (spec §6 row V32).
    // Consumed by the startup-banner IPC in the device-IPC lane; tests use it now.
    #[allow(dead_code)]
    pub fn code(&self) -> &'static str {
        audio_config::codes::V32
    }
}

/// Result of loading settings.json, including migration diagnostics. The
/// `settings` field is always usable; `issues` describes any condition the
/// caller should surface (V32 startup banner).
#[derive(Debug, Clone)]
// `issues`/`migrated_from_v1` are the diagnostics contract for the
// device-IPC lane (startup banner, first-save backup notice); tests read them now.
#[allow(dead_code)]
pub struct SettingsLoadReport {
    pub settings: AppSettings,
    pub issues: Vec<SettingsLoadIssue>,
    /// True when the on-disk document was schema v1 and was migrated in
    /// memory (the file itself is only rewritten on the next save).
    pub migrated_from_v1: bool,
}

impl SettingsLoadReport {
    fn clean(settings: AppSettings, migrated_from_v1: bool) -> Self {
        Self {
            settings,
            issues: Vec::new(),
            migrated_from_v1,
        }
    }
}

/// Internal parse result: `settings == None` means corrupt (unusable JSON).
struct ParseOutcome {
    settings: Option<AppSettings>,
    issue: Option<SettingsLoadIssue>,
    migrated_from_v1: bool,
}

impl ParseOutcome {
    fn ok(settings: AppSettings, migrated_from_v1: bool) -> Self {
        Self {
            settings: Some(settings),
            issue: None,
            migrated_from_v1,
        }
    }

    fn corrupt() -> Self {
        Self {
            settings: None,
            issue: None,
            migrated_from_v1: false,
        }
    }
}

fn parse_settings_document(raw: &str) -> ParseOutcome {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return ParseOutcome::corrupt();
    };

    match value.get("schema_version").and_then(|v| v.as_u64()) {
        // Unknown (future) version: fail closed, never rewrite the file
        // (spec §5.2 rule 5). Defaults have audio_device: null → audio stopped.
        Some(found) if found != 1 && found != u64::from(SETTINGS_SCHEMA_VERSION) => {
            return ParseOutcome {
                settings: Some(AppSettings::default()),
                issue: Some(SettingsLoadIssue::UnsupportedSchemaVersion { found }),
                migrated_from_v1: false,
            };
        }
        // Current version: direct parse; audio_device is native v2.
        Some(found) if found == u64::from(SETTINGS_SCHEMA_VERSION) => {
            if let Ok(mut settings) = serde_json::from_value::<AppSettings>(value.clone()) {
                migrate_missing_setup_key(&value, &mut settings);
                migrate_missing_tutorial_key(&value, &mut settings);
                normalize_settings(&mut settings);
                return ParseOutcome::ok(settings, false);
            }
            return ParseOutcome::corrupt();
        }
        // Missing version or explicit 1 → v1 path below.
        _ => {}
    }

    // v1: detect legacy flat shape first (top-level ui_scale/selected_device
    // without a preferences object; order matters because the nested struct
    // also deserializes flat JSON via #[serde(default)]).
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
            return ParseOutcome::ok(settings, true);
        }
    }

    if let Ok(mut settings) = serde_json::from_value::<AppSettings>(value.clone()) {
        migrate_missing_setup_key(&value, &mut settings);
        migrate_missing_tutorial_key(&value, &mut settings);
        normalize_settings(&mut settings);
        return ParseOutcome::ok(settings, true);
    }

    ParseOutcome::corrupt()
}

#[cfg(test)]
fn parse_settings_json(raw: &str) -> AppSettings {
    parse_settings_document(raw).settings.unwrap_or_default()
}

/// Load settings with full diagnostics. Never fails: missing/corrupt/future
/// files yield defaults (audio stopped) plus a surfacing issue.
pub fn load_settings_report(path: &Path) -> SettingsLoadReport {
    let Ok(raw) = fs::read_to_string(path) else {
        return SettingsLoadReport::clean(AppSettings::default(), false);
    };
    let outcome = parse_settings_document(&raw);
    let Some(settings) = outcome.settings else {
        // Corrupt v1/v2 JSON: preserve the original and start stopped (V32).
        let preserved_as = preserve_corrupt_settings(path, &raw);
        eprintln!(
            "settings: {} — could not parse {}; preserved as {}; starting with defaults (audio stopped)",
            audio_config::codes::V32,
            path.display(),
            preserved_as
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "<copy failed>".to_string())
        );
        return SettingsLoadReport {
            settings: AppSettings::default(),
            issues: vec![SettingsLoadIssue::Corrupt { preserved_as }],
            migrated_from_v1: false,
        };
    };
    if let Some(issue) = &outcome.issue {
        match issue {
            SettingsLoadIssue::UnsupportedSchemaVersion { found } => {
                eprintln!(
                    "settings: {} — unsupported schema_version {found}; leaving the file untouched and starting with defaults (audio stopped)",
                    audio_config::codes::V32
                );
            }
            SettingsLoadIssue::Corrupt { .. } => {}
        }
    }
    SettingsLoadReport {
        settings,
        issues: outcome.issue.into_iter().collect(),
        migrated_from_v1: outcome.migrated_from_v1,
    }
}

pub fn load_settings(path: &Path) -> AppSettings {
    load_settings_report(path).settings
}

/// `YYYYMMDDTHHMMSSZ` UTC stamp for corrupt-file preservation names.
fn utc_timestamp_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_utc_timestamp(secs)
}

/// Format seconds since the Unix epoch as a basic ISO-8601 UTC stamp.
fn format_utc_timestamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let day_secs = secs % 86_400;
    let hour = day_secs / 3_600;
    let minute = (day_secs % 3_600) / 60;
    let second = day_secs % 60;
    // Howard Hinnant's civil_from_days (proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let day = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

/// Preserve corrupt settings content beside the original as
/// `<stem>.corrupt-<UTC timestamp>.json` (spec §5.2 rule 5). Best-effort:
/// returns the preservation path on success.
fn preserve_corrupt_settings(path: &Path, raw: &str) -> Option<PathBuf> {
    let parent = path.parent()?;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("settings");
    let stamp = utc_timestamp_now();
    for attempt in 0..10u32 {
        let name = if attempt == 0 {
            format!("{stem}.corrupt-{stamp}.json")
        } else {
            format!("{stem}.corrupt-{stamp}-{attempt}.json")
        };
        let candidate = parent.join(name);
        if candidate.exists() {
            continue;
        }
        return fs::write(&candidate, raw).ok().map(|_| candidate);
    }
    None
}

/// Path of the one-time v1 backup written before the first v2 save
/// (spec §5.2 rule 4).
pub fn settings_v1_backup_path(settings_path: &Path) -> PathBuf {
    let stem = settings_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("settings");
    settings_path.with_file_name(format!("{stem}.v1.backup.json"))
}

/// Best-effort copy of a v1 original to `settings.v1.backup.json` before the
/// first successful v2 write. Never overwrites an existing backup, never
/// backs up v2/future/corrupt documents, and ignores all I/O errors.
fn backup_v1_settings(path: &Path) {
    let backup = settings_v1_backup_path(path);
    if backup.exists() {
        return;
    }
    let Ok(existing) = fs::read_to_string(path) else {
        return; // Nothing on disk yet → nothing to preserve.
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&existing) else {
        return; // Corrupt files get their own timestamped preservation on load.
    };
    let is_v1 = matches!(
        value.get("schema_version").and_then(|v| v.as_u64()),
        None | Some(1)
    );
    if is_v1 {
        let _ = fs::copy(path, backup);
    }
}

/// Validate + normalize, then write settings.json. Rejects invalid documents.
///
/// Always serializes schema v2 (never the deprecated `selected_device`).
/// Before the first successful v2 write the v1 original is best-effort copied
/// to `settings.v1.backup.json` (spec §5.2 rule 4). A document declaring an
/// unsupported future schema_version is never rewritten (rule 5).
pub fn save_settings(path: &Path, settings: &AppSettings) -> Result<AppSettings, String> {
    let mut normalized = settings.clone();
    normalize_settings(&mut normalized);
    validate_settings(&normalized)?;

    // Fail closed (rule 5): never overwrite a document from a schema version
    // this build does not understand.
    if let Ok(existing) = fs::read_to_string(path) {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&existing) {
            if let Some(found) = value.get("schema_version").and_then(|v| v.as_u64()) {
                if found != 1 && found != u64::from(SETTINGS_SCHEMA_VERSION) {
                    return Err(format!(
                        "{}: settings file declares unsupported schema_version {found}; not rewriting it",
                        audio_config::codes::V32
                    ));
                }
            }
        }
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let raw = serde_json::to_string_pretty(&normalized).map_err(|e| e.to_string())?;
    // Rule 4: preserve the v1 original once, before the first v2 write.
    backup_v1_settings(path);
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
        assert!(s.preferences.match_device_sample_rate_on_startup);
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
        // Older settings files omit the new cold-start policy and migrate to
        // its safe default-on behavior.
        assert!(s.preferences.match_device_sample_rate_on_startup);
        assert_eq!(s.plugin_directories, vec!["D:/VST3".to_string()]);
        assert_eq!(s.schema, SETTINGS_SCHEMA_URL);
    }

    #[test]
    fn explicit_startup_sample_rate_match_opt_out_is_honored() {
        let raw = r#"{
          "preferences": {
            "ui_scale": 100,
            "start_with_windows": false,
            "minimize_to_system_tray": true,
            "hardware_acceleration": true,
            "match_device_sample_rate_on_startup": false
          },
          "plugin_directories": ["D:/VST3"]
        }"#;
        let s = parse_settings_json(raw);
        assert!(!s.preferences.match_device_sample_rate_on_startup);
    }

    #[test]
    fn save_writes_schema_url() {
        let dir =
            std::env::temp_dir().join(format!("patchtray_settings_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("settings.json");
        let saved = save_settings(&path, &AppSettings::default()).expect("save");
        assert_eq!(saved.schema, SETTINGS_SCHEMA_URL);
        let raw = fs::read_to_string(&path).expect("read");
        assert!(raw.contains(SETTINGS_SCHEMA_URL));
        assert!(raw.contains("\"$schema\""));
        assert!(raw.contains("\"match_device_sample_rate_on_startup\": true"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_empty_plugin_dir_after_normalize_fills_default() {
        let mut s = AppSettings {
            plugin_directories: vec!["   ".to_string()],
            ..Default::default()
        };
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
        let s = AppSettings {
            setup: SetupState {
                completed: true,
                completed_at: Some("2026-07-08T12:00:00Z".into()),
                skipped: false,
            },
            ..Default::default()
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
        let s = AppSettings {
            tutorial: TutorialState {
                completed: true,
                completed_at: Some("2026-07-08T12:00:00Z".into()),
                skipped: false,
                current_step: 4,
            },
            ..Default::default()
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
        let mut s = AppSettings {
            active_preset: "  Default  ".to_string(),
            ..Default::default()
        };
        normalize_settings(&mut s);
        assert_eq!(s.active_preset, "Default");
    }

    #[test]
    fn rejects_active_preset_too_long() {
        let s = AppSettings {
            active_preset: "x".repeat(ACTIVE_PRESET_MAX_LEN + 1),
            ..Default::default()
        };
        assert!(validate_settings(&s).is_err());
    }

    #[test]
    fn rejects_active_preset_control_chars() {
        let s = AppSettings {
            active_preset: "bad\nname".to_string(),
            ..Default::default()
        };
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
        let s = AppSettings {
            active_preset: "My Preset".to_string(),
            ..Default::default()
        };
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

    // ---- Schema v2 / General Device I/O (Phase 0) ----

    const TEST_DRIVER: &str = "Voicemeeter Potato Insert Virtual ASIO";

    fn v1_settings_json(selected_device: &str) -> String {
        format!(
            r#"{{
              "$schema": "{SETTINGS_SCHEMA_URL}",
              "selected_device": "{selected_device}",
              "preferences": {{
                "ui_scale": 100,
                "start_with_windows": false,
                "minimize_to_system_tray": true,
                "hardware_acceleration": true
              }},
              "plugin_directories": ["C:\\Program Files\\Common Files\\VST3"],
              "setup": {{ "completed": true, "skipped": false }},
              "tutorial": {{ "completed": false, "skipped": false, "current_step": 0 }}
            }}"#
        )
    }

    #[test]
    fn load_missing_file_report_is_clean() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let report = load_settings_report(&path);
        assert!(report.issues.is_empty());
        assert!(!report.migrated_from_v1);
        assert_eq!(report.settings, AppSettings::default());
        assert_eq!(report.settings.audio_device, None);
    }

    #[test]
    fn v1_selected_device_migrates_to_asio_config() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        fs::write(&path, v1_settings_json(TEST_DRIVER)).expect("write v1");

        let report = load_settings_report(&path);
        assert!(report.issues.is_empty());
        assert!(report.migrated_from_v1);
        assert_eq!(report.settings.schema_version, SETTINGS_SCHEMA_VERSION);
        // The legacy string is retained in memory for the deprecated field…
        assert_eq!(report.settings.selected_device, TEST_DRIVER);
        // …and migrated into the exact ASIO audio_device config (rule 2).
        let device = report.settings.audio_device.expect("audio_device migrated");
        assert_eq!(device.backend, crate::audio_config::DeviceBackend::Asio);
        assert_eq!(device.juce_type_name, "ASIO");
        assert_eq!(device.display_name, TEST_DRIVER);
        assert_eq!(device.input_endpoint_id, None);
        assert_eq!(device.output_endpoint_id, None);
        assert_eq!(device.container_id, None);
        assert_eq!(device.input_endpoint_name.as_deref(), Some(TEST_DRIVER));
        assert_eq!(device.output_endpoint_name.as_deref(), Some(TEST_DRIVER));
        assert_eq!(device.sample_rate_hz, None);
        assert_eq!(device.buffer_size_samples, None);
        assert!(device.auto_reconnect);
        assert_eq!(device.last_layout_fingerprint, None);
    }

    #[test]
    fn v1_empty_selected_device_migrates_to_null() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        fs::write(&path, v1_settings_json("")).expect("write v1");
        let report = load_settings_report(&path);
        assert!(report.migrated_from_v1);
        assert_eq!(report.settings.audio_device, None);
    }

    #[test]
    fn legacy_flat_migrates_device_to_asio_config() {
        let raw = r#"{"selected_device":"ASIO4ALL","ui_scale":125}"#;
        let s = parse_settings_json(raw);
        let device = s.audio_device.expect("audio_device migrated");
        assert_eq!(device.backend, crate::audio_config::DeviceBackend::Asio);
        assert_eq!(device.display_name, "ASIO4ALL");
        assert_eq!(s.preferences.ui_scale, 125);
    }

    #[test]
    fn first_v2_save_creates_v1_backup_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let v1_raw = v1_settings_json(TEST_DRIVER);
        fs::write(&path, &v1_raw).expect("write v1");

        let loaded = load_settings(&path);
        save_settings(&path, &loaded).expect("save v2");

        // The v1 original is preserved beside it, byte for byte.
        let backup = settings_v1_backup_path(&path);
        assert!(backup.exists(), "v1 backup created");
        assert_eq!(fs::read_to_string(&backup).expect("read backup"), v1_raw);

        // The new file is v2 only: schema_version 2, structured audio_device,
        // and no deprecated selected_device key.
        let saved_raw = fs::read_to_string(&path).expect("read saved");
        assert!(saved_raw.contains("\"schema_version\": 2"));
        assert!(saved_raw.contains("\"audio_device\""));
        assert!(!saved_raw.contains("selected_device"));

        // A second save must not overwrite the preserved original.
        fs::write(&backup, "sentinel").expect("seed backup");
        let loaded = load_settings(&path);
        save_settings(&path, &loaded).expect("second save");
        assert_eq!(
            fs::read_to_string(&backup).expect("read backup"),
            "sentinel"
        );
    }

    #[test]
    fn corrupt_json_is_preserved_with_timestamp_and_defaults_loaded() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let corrupt_raw = r#"{"schema_version": 2, "audio_device": {"#;
        fs::write(&path, corrupt_raw).expect("write corrupt");

        let report = load_settings_report(&path);
        assert_eq!(report.settings, AppSettings::default());
        assert_eq!(report.settings.audio_device, None);
        assert!(!report.migrated_from_v1);
        assert_eq!(report.issues.len(), 1);
        let SettingsLoadIssue::Corrupt { preserved_as } = &report.issues[0] else {
            panic!("expected corrupt issue");
        };
        assert_eq!(report.issues[0].code(), crate::audio_config::codes::V32);

        // Original preserved under a timestamped name with identical content;
        // the corrupt file itself is left in place.
        let preserved = preserved_as.as_ref().expect("preserved path");
        let name = preserved
            .file_name()
            .expect("file name")
            .to_string_lossy()
            .to_string();
        assert!(name.starts_with("settings.corrupt-"), "got {name}");
        assert!(name.ends_with(".json"), "got {name}");
        assert_eq!(
            fs::read_to_string(preserved).expect("read copy"),
            corrupt_raw
        );
        assert_eq!(
            fs::read_to_string(&path).expect("read original"),
            corrupt_raw
        );
    }

    #[test]
    fn future_schema_version_fails_closed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let future_raw = r#"{
          "schema_version": 3,
          "audio_device": null,
          "preferences": {
            "ui_scale": 120,
            "start_with_windows": true,
            "minimize_to_system_tray": false,
            "hardware_acceleration": false
          }
        }"#;
        fs::write(&path, future_raw).expect("write future");

        let report = load_settings_report(&path);
        assert_eq!(report.settings, AppSettings::default());
        assert_eq!(report.settings.audio_device, None);
        assert_eq!(
            report.issues,
            vec![SettingsLoadIssue::UnsupportedSchemaVersion { found: 3 }]
        );

        // The file is untouched and no backup/corrupt copies were created.
        assert_eq!(fs::read_to_string(&path).expect("read file"), future_raw);
        let entries: Vec<_> = fs::read_dir(dir.path())
            .expect("read dir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(entries.len(), 1, "only settings.json exists: {entries:?}");

        // Saves also refuse to rewrite the future document.
        let err = save_settings(&path, &report.settings).expect_err("save refused");
        assert!(err.contains(crate::audio_config::codes::V32));
        assert_eq!(fs::read_to_string(&path).expect("read file"), future_raw);
    }

    #[test]
    fn v2_spec_example_parses_without_migration() {
        // The canonical example from docs/general-device-io-plan.md §5.2.
        let raw = r#"{
          "$schema": "https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/settings.schema.json",
          "schema_version": 2,
          "audio_device": {
            "backend": "asio",
            "juce_type_name": "ASIO",
            "display_name": "Voicemeeter Potato Insert Virtual ASIO",
            "input_endpoint_id": null,
            "output_endpoint_id": null,
            "container_id": null,
            "input_endpoint_name": "Voicemeeter Potato Insert Virtual ASIO",
            "output_endpoint_name": "Voicemeeter Potato Insert Virtual ASIO",
            "sample_rate_hz": null,
            "buffer_size_samples": null,
            "auto_reconnect": true,
            "last_layout_fingerprint": "sha256:abc"
          },
          "preferences": {
            "ui_scale": 100,
            "start_with_windows": false,
            "minimize_to_system_tray": true,
            "hardware_acceleration": true
          },
          "plugin_directories": [],
          "setup": { "completed": true, "skipped": false },
          "tutorial": { "completed": false, "skipped": false, "current_step": 0 },
          "active_preset": "Default"
        }"#;
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        fs::write(&path, raw).expect("write v2");

        let report = load_settings_report(&path);
        assert!(report.issues.is_empty());
        assert!(!report.migrated_from_v1);
        let device = report.settings.audio_device.expect("audio_device");
        assert_eq!(device.backend, crate::audio_config::DeviceBackend::Asio);
        assert_eq!(
            device.last_layout_fingerprint.as_deref(),
            Some("sha256:abc")
        );
        assert_eq!(report.settings.active_preset, "Default");
        // Empty plugin_directories normalize back to the platform default.
        assert_eq!(
            report.settings.plugin_directories,
            default_plugin_directories()
        );
    }

    #[test]
    fn atomic_v2_save_round_trips_split_config() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let settings = AppSettings {
            audio_device: Some(AudioDeviceConfig {
                backend: crate::audio_config::DeviceBackend::WasapiShared,
                juce_type_name: "Windows Audio".to_string(),
                display_name: "Speakers (USB Audio)".to_string(),
                input_endpoint_id: Some("{in}".to_string()),
                output_endpoint_id: Some("{out}".to_string()),
                container_id: Some("{container}".to_string()),
                input_endpoint_name: Some("Mic (USB Audio)".to_string()),
                output_endpoint_name: Some("Speakers (USB Audio)".to_string()),
                sample_rate_hz: Some(48_000),
                buffer_size_samples: Some(256),
                auto_reconnect: true,
                last_layout_fingerprint: None,
            }),
            ..Default::default()
        };

        let saved = save_settings(&path, &settings).expect("save");
        assert_eq!(saved.schema_version, SETTINGS_SCHEMA_VERSION);
        let raw = fs::read_to_string(&path).expect("read saved");
        assert!(raw.contains("\"schema_version\": 2"));
        assert!(raw.contains("\"wasapi_shared\""));
        assert!(!raw.contains("selected_device"));
        // Atomic write cleans up its temp file.
        assert!(!path.with_extension("json.tmp").exists());

        let report = load_settings_report(&path);
        assert!(report.issues.is_empty());
        assert!(!report.migrated_from_v1);
        assert_eq!(report.settings.audio_device, saved.audio_device);
        assert_eq!(report.settings, saved);
    }

    #[test]
    fn utc_timestamp_format_is_stable() {
        assert_eq!(format_utc_timestamp(0), "19700101T000000Z");
        assert_eq!(format_utc_timestamp(1_700_000_000), "20231114T221320Z");
        assert_eq!(format_utc_timestamp(86_399), "19700101T235959Z");
        assert_eq!(format_utc_timestamp(86_400), "19700102T000000Z");
    }
}
