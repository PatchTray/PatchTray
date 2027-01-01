use serde::{Deserialize, Serialize};
use std::collections::HashMap;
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

/// Valid `font_size` preference values ("default" is the app default).
pub const FONT_SIZE_OPTIONS: [&str; 3] = ["small", "default", "large"];
/// Maximum length of a persisted font family name.
pub const MAX_FONT_FAMILY_LEN: usize = 128;

/// Maximum number of persisted keybinding overrides.
pub const KEYBINDINGS_MAX: usize = 128;
/// Maximum length of a keybinding command id (map key).
pub const KEYBINDING_COMMAND_MAX_LEN: usize = 128;
/// Maximum length of a `code` or `key` token.
pub const KEYBINDING_TOKEN_MAX_LEN: usize = 32;
/// Maximum number of bindings per command (the settings UI binds at most two).
pub const KEYBINDINGS_PER_COMMAND_MAX: usize = 2;

/// Bitmask bits for [`KeyBinding::modifier`] (mirrors the standard
/// `KeyboardEvent` modifier set; persisted in the JSON `mod` field).
pub const KEYBINDING_MOD_CTRL: u32 = 1;
pub const KEYBINDING_MOD_ALT: u32 = 2;
pub const KEYBINDING_MOD_SHIFT: u32 = 4;
pub const KEYBINDING_MOD_META: u32 = 8;
/// All valid modifier bits OR-ed together (0..=15 is the valid range).
pub const KEYBINDING_MOD_ALL: u32 =
    KEYBINDING_MOD_CTRL | KEYBINDING_MOD_ALT | KEYBINDING_MOD_SHIFT | KEYBINDING_MOD_META;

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

/// Levels belong to one physical route and channel layout. The identity uses
/// endpoint IDs (or the ASIO driver identity) and never a friendly label.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct RememberedRoute {
    pub id: String,
    pub layout: String,
    pub input_gain_tenths: i32,
    pub output_gain_tenths: i32,
}

/// Native desktop options. Older files do not opt into opening a microphone
/// unattended. A saved route is confirmed by endpoint identity, not its label.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct NativePreferences {
    pub strong_contrast: bool,
    /// Check the Rune release feed at launch and every four hours. Never
    /// downloads an installer or opens it in the background.
    pub check_for_updates: bool,
    pub minimap: bool,
    /// Whether the dashes of live cables hold still. They move by default, also
    /// for a file from before there was this choice.
    pub still_cables: bool,
    /// Whether a selection leaves the inspector closed. It opens it by default,
    /// also for a file from before there was this choice.
    pub quiet_selection: bool,
    pub confirmed_route: String,
    pub confirmed_layout: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recent_routes: Vec<RememberedRoute>,
    pub resume_audio: bool,
    pub resume_needs_start: bool,
    pub resume_needs_preset: bool,
    pub input_gain_tenths: i32,
    pub output_gain_tenths: i32,
    /// Remember the endpoint choice, never permission to open a second
    /// playback device. Every new session starts with the copy disabled.
    pub headphone_endpoint: String,
    pub headphone_name: String,
    pub headphone_safe_buffer: bool,
}

/// Nested preference flags under `preferences` in settings.json.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Preferences {
    /// Always include this section, including for default values. Its presence
    /// identifies files that already use the Rune-compatible settings format.
    pub native: NativePreferences,
    /// UI scale percent (75–150).
    pub ui_scale: u32,
    pub start_with_windows: bool,
    pub minimize_to_system_tray: bool,
    pub hardware_acceleration: bool,
    /// On cold start, substitute the device's observed rate for a stale saved rate.
    pub match_device_sample_rate_on_startup: bool,
    /// UI font family. Empty string means the app's default font stack.
    #[serde(default)]
    pub font_family_ui: String,
    /// Monospace font family. Empty string means the app's default mono stack.
    #[serde(default)]
    pub font_family_mono: String,
    /// Font size preset; one of `FONT_SIZE_OPTIONS` ("default" is the app default).
    #[serde(default)]
    pub font_size: String,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            ui_scale: UI_SCALE_DEFAULT,
            native: NativePreferences::default(),
            start_with_windows: false,
            minimize_to_system_tray: true,
            hardware_acceleration: true,
            match_device_sample_rate_on_startup: true,
            font_family_ui: String::new(),
            font_family_mono: String::new(),
            font_size: "default".to_string(),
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
    /// Of the older edition, whose steps are others.
    pub current_step: u32,
    /// Only the Rune edition writes this. Without it there is no place to go on from, and
    /// nobody to offer the guide to.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "read_guide"
    )]
    pub guide: Option<GuideState>,
}
/// The most steps that the quick guide has.
const GUIDE_STEPS: u32 = 5;
/// Where the quick guide of the Rune edition stands, under `tutorial.guide`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct GuideState {
    /// This profile was new, and has not had the offer answered yet. It comes with the
    /// first start of audio, however often the program starts before that.
    pub offer: bool,
    /// Where somebody has left it: 0 = nowhere, 1-5 = that step.
    pub step: u32,
}
/// Reads it so that nothing in it can fail. A field that does fails the whole file, and
/// this one is not worth the devices, the folders and the preferences. What is not
/// understood counts as not there.
fn read_guide<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Option<GuideState>, D::Error> {
    let value = serde_json::Value::deserialize(from)?;
    let step = |step: &serde_json::Value| u32::try_from(step.as_u64()?).ok();
    Ok(value.as_object().map(|guide| GuideState {
        offer: guide
            .get("offer")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or_default(),
        step: guide.get("step").and_then(step).unwrap_or_default(),
    }))
}

/// One editable keybinding under `keybindings` in settings.json. Each command
/// id maps to an array of 0..=[`KEYBINDINGS_PER_COMMAND_MAX`] bindings; an
/// empty array explicitly unbinds the command.
///
/// The JSON field for modifiers is the reserved word `mod`, so the Rust field
/// is named `modifier` and renamed via `#[serde(rename = "mod")]`.
///
/// Shape rules (enforced by [`validate_settings`]):
/// - exactly one of `code` (physical `KeyboardEvent.code`, e.g. `"KeyA"`) or
///   `key` (logical `KeyboardEvent.key`, e.g. `"a"`) must be present;
/// - `mod` is a bitmask over [`KEYBINDING_MOD_ALL`] (Ctrl=1, Alt=2, Shift=4,
///   Meta=8);
/// - `shift` is an explicit shift flag that must agree with the Shift bit of
///   `mod` when both are present.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeyBinding {
    /// Physical key code (`KeyboardEvent.code`), e.g. `"KeyA"` / `"Digit1"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Logical key (`KeyboardEvent.key`), e.g. `"a"` / `"Enter"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Modifier bitmask (Ctrl=1, Alt=2, Shift=4, Meta=8); 0 = no modifiers.
    #[serde(rename = "mod", default, skip_serializing_if = "Option::is_none")]
    pub modifier: Option<u32>,
    /// Explicit shift flag; must be consistent with `mod`'s Shift bit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shift: Option<bool>,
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
///     "hardware_acceleration": true,
///     "font_family_ui": "",
///     "font_family_mono": "",
///     "font_size": "default"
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
///   "keybindings": {},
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
    /// Editable per-command keybinding overrides (additive; missing key on
    /// older documents defaults to the empty map, meaning "no overrides").
    /// Map: command id → up to [`KEYBINDINGS_PER_COMMAND_MAX`] [`KeyBinding`]s.
    /// An empty vector explicitly unbinds the command. Documents written by
    /// the pre-array implementation (one binding object per command) are
    /// migrated to one-element arrays on load (see
    /// [`deserialize_keybindings`]). Written only via the settings update
    /// path; see [`SettingsUpdate::keybindings`] for patch semantics.
    #[serde(default, deserialize_with = "deserialize_keybindings")]
    pub keybindings: HashMap<String, Vec<KeyBinding>>,
    /// Last selected/saved preset name, opened again at the next start. Empty
    /// string means none selected.
    ///
    /// Written by Rust only, as part of a preset save, load, rename, or delete.
    /// It is deliberately absent from [`SettingsUpdate`], the document the
    /// frontend may submit, so an older copy of the settings can never bring
    /// back a name that has changed since.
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
///
/// `keybindings` follows the same patch semantics as `audio_device`: `None`
/// (key absent or explicit null) leaves the persisted map unchanged,
/// `Some(empty map)` resets all overrides, and `Some(map)` replaces the map
/// (each command maps to 0..=[`KEYBINDINGS_PER_COMMAND_MAX`] bindings; an
/// empty vector explicitly unbinds the command).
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
    /// Editable keybinding overrides, patch semantics: `None` (key absent or
    /// explicit null) preserves the persisted map; `Some(empty map)` resets
    /// all overrides; `Some(map)` replaces the map. Each command maps to up
    /// to [`KEYBINDINGS_PER_COMMAND_MAX`] bindings (an empty vector is an
    /// explicit unbind). The legacy pre-array single-object shape is accepted
    /// and migrated to one-element arrays. Validated on update.
    #[serde(default, deserialize_with = "deserialize_keybindings_update")]
    pub keybindings: Option<HashMap<String, Vec<KeyBinding>>>,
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
            keybindings: None,
        }
    }
}

impl SettingsUpdate {
    /// Combine a frontend-submitted document with the server-held
    /// `active_preset`, the prior `audio_device` selection, and the prior
    /// `keybindings` map, all read from authoritative state.
    ///
    /// A submitted `audio_device` wins; `None` carries the prior selection
    /// over unchanged. A submitted `keybindings` map wins (an empty map resets
    /// all overrides); `None` carries the prior map over unchanged. When
    /// nothing was ever selected, a legacy `selected_device` string is still
    /// migrated into `audio_device` by [`normalize_settings`] (spec §5.2
    /// rule 2).
    pub fn into_settings(
        self,
        active_preset: String,
        prior_audio_device: Option<AudioDeviceConfig>,
        prior_keybindings: HashMap<String, Vec<KeyBinding>>,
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
            keybindings: self.keybindings.unwrap_or(prior_keybindings),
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
            keybindings: HashMap::new(),
            active_preset: String::new(),
        }
    }
}

/// Deserialize a `keybindings` map value (a per-command entry): an array of
/// bindings (canonical shape, empty = explicitly unbound) or a single binding
/// object (legacy pre-array contract, migrated to a one-element array so
/// existing documents keep their overrides). Any other value is an error.
fn deserialize_keybindings_entry(
    command_id: &str,
    entry: &serde_json::Value,
) -> Result<Vec<KeyBinding>, String> {
    match entry {
        serde_json::Value::Array(_) => serde_json::from_value::<Vec<KeyBinding>>(entry.clone())
            .map_err(|e| format!("keybindings[{command_id:?}]: {e}")),
        serde_json::Value::Object(_) => {
            // Legacy single-object shape → one-element array (never discarded).
            let binding = serde_json::from_value::<KeyBinding>(entry.clone())
                .map_err(|e| format!("keybindings[{command_id:?}]: {e}"))?;
            Ok(vec![binding])
        }
        _ => Err(format!(
            "keybindings[{command_id:?}]: must be an array of bindings or a single binding object"
        )),
    }
}

/// Deserialize the persisted `keybindings` field. `null`/missing → empty map;
/// each command id maps to an array (canonical) or is migrated from the legacy
/// single-binding-object shape.
fn deserialize_keybindings<'de, D>(
    deserializer: D,
) -> Result<HashMap<String, Vec<KeyBinding>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    match value {
        None => Ok(HashMap::new()),
        Some(value) => deserialize_keybindings_value(&value).map_err(serde::de::Error::custom),
    }
}

/// Deserialize the `SettingsUpdate.keybindings` field: `None` (absent or
/// explicit null) keeps the patch semantics; `Some(map)` accepts the same two
/// shapes as [`deserialize_keybindings`].
fn deserialize_keybindings_update<'de, D>(
    deserializer: D,
) -> Result<Option<HashMap<String, Vec<KeyBinding>>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    value
        .map(|v| deserialize_keybindings_value(&v).map_err(serde::de::Error::custom))
        .transpose()
}

/// Shared map-level conversion for both deserializers: the top-level value
/// must be an object of command id → per-command entry.
fn deserialize_keybindings_value(
    value: &serde_json::Value,
) -> Result<HashMap<String, Vec<KeyBinding>>, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "keybindings must be an object of command id → bindings".to_string())?;
    let mut out = HashMap::with_capacity(object.len());
    for (command_id, entry) in object {
        out.insert(
            command_id.clone(),
            deserialize_keybindings_entry(command_id, entry)?,
        );
    }
    Ok(out)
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
    let native = &mut settings.preferences.native;
    native.input_gain_tenths = native.input_gain_tenths.clamp(-600, 120);
    native.output_gain_tenths = native.output_gain_tenths.clamp(-600, 120);
    if native.headphone_endpoint.len() > 1024
        || native.headphone_endpoint.contains('\0')
        || native.headphone_name.len() > 2048
    {
        native.headphone_endpoint.clear();
        native.headphone_name.clear();
    }
    if native.confirmed_route.len() > 512 || native.confirmed_layout.len() > 512 {
        native.confirmed_route.clear();
        native.confirmed_layout.clear();
        native.resume_audio = false;
    }
    native.recent_routes.retain_mut(|route| {
        route.input_gain_tenths = route.input_gain_tenths.clamp(-600, 120);
        route.output_gain_tenths = route.output_gain_tenths.clamp(-600, 120);
        !route.id.is_empty()
            && !route.layout.is_empty()
            && route.id.len() <= 512
            && route.layout.len() <= 512
            && route.id != native.confirmed_route
    });
    native.recent_routes.truncate(7);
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
    settings.preferences.font_family_ui = settings
        .preferences
        .font_family_ui
        .trim()
        .chars()
        .take(MAX_FONT_FAMILY_LEN)
        .collect();
    settings.preferences.font_family_mono = settings
        .preferences
        .font_family_mono
        .trim()
        .chars()
        .take(MAX_FONT_FAMILY_LEN)
        .collect();
    let font_size = settings.preferences.font_size.trim().to_lowercase();
    settings.preferences.font_size = if FONT_SIZE_OPTIONS.contains(&font_size.as_str()) {
        font_size
    } else {
        "default".to_string()
    };
    settings.tutorial.current_step = settings.tutorial.current_step.clamp(0, 5);
    if let Some(guide) = &mut settings.tutorial.guide {
        guide.step = guide.step.min(GUIDE_STEPS);
    }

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

/// Effective modifier bits of a binding, folding the explicit `shift` flag
/// into the Shift bit so `{ shift: true }` and `{ mod: 4 }` compare equal.
fn effective_modifier(binding: &KeyBinding) -> u32 {
    let base = binding.modifier.unwrap_or(0);
    match binding.shift {
        Some(true) => base | KEYBINDING_MOD_SHIFT,
        Some(false) => base & !KEYBINDING_MOD_SHIFT,
        None => base,
    }
}

/// The canonical chord of a binding: the physical code or logical key plus
/// its effective modifier bits. `None` when the binding has no token (the
/// exact-one-of rule is enforced separately).
fn binding_chord(binding: &KeyBinding) -> Option<(String, u32)> {
    let token = binding.code.clone().or_else(|| binding.key.clone())?;
    Some((token, effective_modifier(binding)))
}

/// Validate a keybinding command id (the map key). Unknown command ids are
/// deliberately accepted — the map is forward-compatible with commands added
/// by newer frontends — so only shape is checked here.
fn validate_keybinding_command_id(command_id: &str) -> Result<(), String> {
    if command_id.is_empty() {
        return Err("keybindings: command id must not be empty".into());
    }
    if command_id.len() > KEYBINDING_COMMAND_MAX_LEN {
        return Err(format!(
            "keybindings: command id too long (max {KEYBINDING_COMMAND_MAX_LEN} characters)"
        ));
    }
    if command_id.chars().any(|c| c.is_control() || c == '\0') {
        return Err("keybindings: command id contains invalid control characters".into());
    }
    Ok(())
}

/// Validate one keybinding. Rules:
/// - exactly one of `code` / `key` must be present;
/// - `code` is a conservative `KeyboardEvent.code` allowlist (a letter
///   followed by letters/digits: `KeyA`, `Digit1`, `F5`, `Space`, ...);
/// - `key` is any 1–32 char string without control characters;
/// - `mod` is a bitmask in 0..=15 (Ctrl=1, Alt=2, Shift=4, Meta=8);
/// - an explicit `shift` must agree with the Shift bit of `mod`.
fn validate_keybinding(binding: &KeyBinding) -> Result<(), String> {
    match (&binding.code, &binding.key) {
        (Some(_), Some(_)) => {
            return Err(
                "keybindings: a binding must have exactly one of `code` or `key`, not both".into(),
            )
        }
        (None, None) => {
            return Err("keybindings: a binding must have exactly one of `code` or `key`".into())
        }
        _ => {}
    }
    if let Some(code) = &binding.code {
        if code.is_empty() || code.len() > KEYBINDING_TOKEN_MAX_LEN {
            return Err(format!(
                "keybindings: `code` must be 1..={KEYBINDING_TOKEN_MAX_LEN} characters"
            ));
        }
        let mut chars = code.chars();
        let starts_with_letter = chars
            .next()
            .map(|c| c.is_ascii_alphabetic())
            .unwrap_or(false);
        let rest_is_alphanumeric = chars.all(|c| c.is_ascii_alphanumeric());
        if !starts_with_letter || !rest_is_alphanumeric {
            return Err(format!(
                "keybindings: `code` {code:?} is not a valid key code"
            ));
        }
    }
    if let Some(key) = &binding.key {
        if key.is_empty() || key.len() > KEYBINDING_TOKEN_MAX_LEN {
            return Err(format!(
                "keybindings: `key` must be 1..={KEYBINDING_TOKEN_MAX_LEN} characters"
            ));
        }
        if key.chars().any(|c| c.is_control() || c == '\0') {
            return Err("keybindings: `key` contains invalid control characters".into());
        }
    }
    if let Some(modifier) = binding.modifier {
        if modifier > KEYBINDING_MOD_ALL {
            return Err(format!(
                "keybindings: `mod` must be a bitmask of 0..={KEYBINDING_MOD_ALL} \
                 (Ctrl=1, Alt=2, Shift=4, Meta=8), got {modifier}"
            ));
        }
    }
    if let Some(shift) = binding.shift {
        // Consistency is only meaningful when both fields are present; a bare
        // `shift` (with `mod` absent) is the whole modifier spec and is valid.
        if let Some(modifier) = binding.modifier {
            let raw_shift_bit = modifier & KEYBINDING_MOD_SHIFT != 0;
            if shift && !raw_shift_bit {
                return Err(
                    "keybindings: `shift: true` conflicts with `mod` (missing Shift bit)".into(),
                );
            }
            if !shift && raw_shift_bit {
                return Err(
                    "keybindings: `shift: false` conflicts with `mod` (Shift bit set)".into(),
                );
            }
        }
    }
    Ok(())
}

/// Validate the persisted keybinding map: bounded map size, bounded per-command
/// binding count, per-entry shape, and duplicate-chord rejection (no chord may
/// appear twice — within one command or across commands). Empty vectors are
/// valid: they explicitly unbind the command.
fn validate_keybindings(keybindings: &HashMap<String, Vec<KeyBinding>>) -> Result<(), String> {
    if keybindings.len() > KEYBINDINGS_MAX {
        return Err(format!(
            "keybindings exceeds max of {KEYBINDINGS_MAX} entries"
        ));
    }
    for (command_id, bindings) in keybindings {
        validate_keybinding_command_id(command_id)?;
        if bindings.len() > KEYBINDINGS_PER_COMMAND_MAX {
            return Err(format!(
                "keybindings: {command_id:?} exceeds max of {KEYBINDINGS_PER_COMMAND_MAX} bindings"
            ));
        }
        for binding in bindings {
            validate_keybinding(binding)?;
        }
    }
    let mut chord_owners: HashMap<(String, u32), &str> = HashMap::new();
    for (command_id, bindings) in keybindings {
        for binding in bindings {
            let Some(chord) = binding_chord(binding) else {
                continue; // exact-one-of violations were already rejected above.
            };
            if let Some(owner) = chord_owners.insert(chord, command_id) {
                return Err(format!(
                    "keybindings: {command_id:?} conflicts with {owner:?}: \
                     the same key with the same modifiers is already bound"
                ));
            }
        }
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

    if !FONT_SIZE_OPTIONS.contains(&settings.preferences.font_size.as_str()) {
        return Err(format!(
            "preferences.font_size must be one of {:?} (got {:?})",
            FONT_SIZE_OPTIONS, settings.preferences.font_size
        ));
    }

    if settings.tutorial.current_step > 5 {
        return Err(format!(
            "tutorial.current_step must be between 0 and 5 (got {})",
            settings.tutorial.current_step
        ));
    }
    if let Some(guide) = &settings.tutorial.guide {
        if guide.step > GUIDE_STEPS {
            return Err(format!(
                "tutorial.guide.step must be between 0 and {GUIDE_STEPS} (got {})",
                guide.step
            ));
        }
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

    validate_keybindings(&settings.keybindings)?;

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
    /// A file was present but could not be read. Do not replace it with
    /// defaults if the file becomes readable again later in the session.
    Unreadable,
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
    /// A usable file from a build that did not store native preferences.
    pub pre_rune: bool,
}

impl SettingsLoadReport {
    fn clean(settings: AppSettings, migrated_from_v1: bool) -> Self {
        Self {
            settings,
            issues: Vec::new(),
            migrated_from_v1,
            pre_rune: migrated_from_v1,
        }
    }
}

/// Internal parse result: `settings == None` means corrupt (unusable JSON).
struct ParseOutcome {
    settings: Option<AppSettings>,
    issue: Option<SettingsLoadIssue>,
    migrated_from_v1: bool,
    pre_rune: bool,
}

impl ParseOutcome {
    fn ok(settings: AppSettings, migrated_from_v1: bool) -> Self {
        Self {
            settings: Some(settings),
            issue: None,
            migrated_from_v1,
            pre_rune: migrated_from_v1,
        }
    }

    fn corrupt() -> Self {
        Self {
            settings: None,
            issue: None,
            migrated_from_v1: false,
            pre_rune: false,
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
                pre_rune: false,
            };
        }
        // Current version: direct parse; audio_device is native v2.
        Some(found) if found == u64::from(SETTINGS_SCHEMA_VERSION) => {
            if let Ok(mut settings) = serde_json::from_value::<AppSettings>(value.clone()) {
                migrate_missing_setup_key(&value, &mut settings);
                migrate_missing_tutorial_key(&value, &mut settings);
                normalize_settings(&mut settings);
                let mut parsed = ParseOutcome::ok(settings, false);
                parsed.pre_rune = !value
                    .pointer("/preferences/native")
                    .is_some_and(serde_json::Value::is_object);
                return parsed;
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
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return SettingsLoadReport::clean(AppSettings::default(), false)
        }
        Err(_) => {
            return SettingsLoadReport {
                settings: AppSettings::default(),
                issues: vec![SettingsLoadIssue::Unreadable],
                migrated_from_v1: false,
                pre_rune: false,
            }
        }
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
            pre_rune: false,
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
            SettingsLoadIssue::Corrupt { .. } | SettingsLoadIssue::Unreadable => {}
        }
    }
    SettingsLoadReport {
        settings,
        issues: outcome.issue.into_iter().collect(),
        migrated_from_v1: outcome.migrated_from_v1,
        pre_rune: outcome.pre_rune,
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
    let existing = match fs::read_to_string(path) {
        Ok(existing) => Some(existing),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(format!(
                "Cannot read the existing settings file. Resolve this before saving. {error}"
            ))
        }
    };
    if let Some(existing) = existing {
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
                guide: Some(GuideState {
                    offer: true,
                    step: 2,
                }),
            },
            ..Default::default()
        };
        let saved = save_settings(&path, &s).expect("save");
        assert_eq!(saved.tutorial.guide, s.tutorial.guide);
        assert_eq!(load_settings(&path).tutorial, s.tutorial);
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

    /// Any shape of it that is not understood counts as not there, and so does each part.
    /// The rest of the file is what it would be without it.
    #[test]
    fn a_guide_that_is_not_understood_costs_nothing_else() {
        let some = |offer, step| Some(GuideState { offer, step });
        let shapes = [
            ("null", None),
            ("\"x\"", None),
            ("3", None),
            ("true", None),
            ("[true, 3]", None),
            ("{}", some(false, 0)),
            (r#"{"offer":"yes"}"#, some(false, 0)),
            (r#"{"offer":null}"#, some(false, 0)),
            (r#"{"step":"3"}"#, some(false, 0)),
            (r#"{"step":null}"#, some(false, 0)),
            (r#"{"step":-1}"#, some(false, 0)),
            (r#"{"step":3.5}"#, some(false, 0)),
            (r#"{"step":3.0}"#, some(false, 0)),
            (r#"{"step":4294967296}"#, some(false, 0)),
            (r#"{"step":[3]}"#, some(false, 0)),
            // The part that is understood counts.
            (r#"{"offer":true,"step":"3"}"#, some(true, 0)),
            (r#"{"offer":{},"step":2,"other":1}"#, some(false, 2)),
            (r#"{"offer":true,"step":4}"#, some(true, 4)),
            (r#"{"offer":false,"step":9}"#, some(false, GUIDE_STEPS)),
        ];
        // Of this version, and of the first one.
        for version in [2, 1] {
            let file = |guide: &str| {
                format!(
                    r#"{{"schema_version":{version},"preferences":{{"ui_scale":125}},"plugin_directories":["D:/Effects"],"setup":{{"completed":true,"skipped":false}},"tutorial":{{"completed":false,"skipped":true,"current_step":4{guide}}}}}"#
                )
            };
            let mut without = parse_settings_document(&file("")).settings.unwrap();
            assert_eq!(without.preferences.ui_scale, 125);
            assert_eq!(without.plugin_directories, ["D:/Effects"]);
            assert!(without.setup.completed && without.tutorial.skipped);
            for (guide, read) in &shapes {
                let all = parse_settings_document(&file(&format!(r#","guide":{guide}"#)));
                without.tutorial.guide = read.clone();
                assert!(all.issue.is_none(), "{version} {guide}");
                assert_eq!(all.settings.as_ref(), Some(&without), "{version} {guide}");
            }
        }
        // Any other field is read as before.
        let raw = r#"{"schema_version":2,"tutorial":{"current_step":"4"}}"#;
        assert!(parse_settings_document(raw).settings.is_none());
    }

    /// A file of today has no place of this guide and is not offered it. Nothing of that
    /// is written before there is something to say.
    #[test]
    fn a_file_without_a_guide_gets_none() {
        let raw = r#"{"schema_version":2,"tutorial":{"completed":false,"skipped":false,"current_step":4}}"#;
        let settings = parse_settings_json(raw);
        assert_eq!(settings.tutorial.current_step, 4);
        assert_eq!(settings.tutorial.guide, None);
        let saved = serde_json::to_value(&settings).expect("JSON");
        assert!(saved["tutorial"].get("guide").is_none());

        let schema = include_str!("../../json_schema/settings.schema.json");
        let schema: serde_json::Value = serde_json::from_str(schema).expect("JSON");
        let known = &schema["$defs"]["tutorial"]["properties"]["guide"];
        let guide = serde_json::to_value(GuideState::default()).expect("JSON");
        for name in guide.as_object().expect("an object").keys() {
            assert!(!known["properties"][name].is_null(), "{name}");
        }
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

    #[test]
    fn cables_move_until_told_otherwise_and_the_choice_is_saved() {
        assert!(!AppSettings::default().preferences.native.still_cables);
        // As every version before this choice wrote it.
        let old = |native: &str| {
            parse_settings_json(&format!(
                r#"{{
                  "selected_device": "Driver",
                  "preferences": {{
                    "ui_scale": 110,
                    "start_with_windows": false,
                    "minimize_to_system_tray": true,
                    "hardware_acceleration": true
                    {native}
                  }},
                  "plugin_directories": ["D:/VST3"]
                }}"#
            ))
        };
        let native = r#", "native": { "strong_contrast": true, "minimap": true }"#;
        let s = old(native);
        assert_eq!(s.preferences.ui_scale, 110);
        assert!(s.preferences.native.strong_contrast && s.preferences.native.minimap);
        assert!(!s.preferences.native.still_cables);
        assert!(!old("").preferences.native.still_cables);

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        for still in [true, false] {
            let mut s = old(native);
            s.preferences.native.still_cables = still;
            save_settings(&path, &s).expect("save");
            let loaded = load_settings(&path);
            assert_eq!(loaded.preferences.native, s.preferences.native);
        }
    }

    #[test]
    fn a_selection_opens_the_inspector_until_told_otherwise() {
        let mut settings = AppSettings::default();
        assert!(!settings.preferences.native.quiet_selection);
        settings.preferences.native.strong_contrast = true;
        // As the last version before this choice wrote it.
        let mut file = serde_json::to_value(&settings).expect("JSON");
        let native = file.pointer_mut("/preferences/native").expect("native");
        let native = native.as_object_mut().expect("an object");
        assert!(native.remove("quiet_selection").is_some());
        let old = parse_settings_json(&file.to_string());
        assert!(old.preferences.native.strong_contrast);
        assert!(!old.preferences.native.quiet_selection);

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        for quiet in [true, false] {
            settings.preferences.native.quiet_selection = quiet;
            save_settings(&path, &settings).expect("save");
            let loaded = load_settings(&path);
            assert_eq!(loaded.preferences.native, settings.preferences.native);
        }
    }

    /// The schema allows no other field, and a check validates saved files by it.
    #[test]
    fn the_schema_has_every_native_preference() {
        let schema = include_str!("../../json_schema/settings.schema.json");
        let schema: serde_json::Value = serde_json::from_str(schema).expect("JSON");
        let known = &schema["$defs"]["nativePreferences"];
        assert_eq!(known["additionalProperties"], false);
        let native = NativePreferences {
            // Left out of the file while it is empty.
            recent_routes: vec![RememberedRoute::default()],
            ..Default::default()
        };
        let native = serde_json::to_value(native).expect("JSON");
        for name in native.as_object().expect("an object").keys() {
            assert!(!known["properties"][name].is_null(), "{name}");
        }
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
                latency_profile: None,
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

    // ---- Editable keybindings (additive v2 field) ----

    fn binding(
        code: Option<&str>,
        key: Option<&str>,
        modifier: Option<u32>,
        shift: Option<bool>,
    ) -> KeyBinding {
        KeyBinding {
            code: code.map(str::to_string),
            key: key.map(str::to_string),
            modifier,
            shift,
        }
    }

    /// One binding per command (wrapped in a one-element vector).
    fn binding_map(entries: Vec<(&str, KeyBinding)>) -> HashMap<String, Vec<KeyBinding>> {
        entries
            .into_iter()
            .map(|(id, b)| (id.to_string(), vec![b]))
            .collect()
    }

    /// Explicit per-command binding vectors (multiple or empty).
    fn binding_map_multi(
        entries: Vec<(&str, Vec<KeyBinding>)>,
    ) -> HashMap<String, Vec<KeyBinding>> {
        entries
            .into_iter()
            .map(|(id, bs)| (id.to_string(), bs))
            .collect()
    }

    #[test]
    fn keybindings_default_is_empty_map() {
        assert!(AppSettings::default().keybindings.is_empty());
        assert!(validate_settings(&AppSettings::default()).is_ok());
    }

    #[test]
    fn missing_keybindings_key_on_load_defaults_to_empty_map() {
        let raw = r#"{
          "schema_version": 2,
          "audio_device": null,
          "preferences": {
            "ui_scale": 100,
            "start_with_windows": false,
            "minimize_to_system_tray": true,
            "hardware_acceleration": true
          },
          "plugin_directories": ["C:\\Program Files\\Common Files\\VST3"],
          "setup": { "completed": true, "skipped": false },
          "tutorial": { "completed": false, "skipped": false, "current_step": 0 }
        }"#;
        let s = parse_settings_json(raw);
        assert!(s.keybindings.is_empty());
    }

    #[test]
    fn keybindings_round_trip_through_save_and_load() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let settings = AppSettings {
            keybindings: binding_map_multi(vec![
                (
                    "graph.toggle_bypass",
                    vec![
                        binding(Some("KeyB"), None, Some(KEYBINDING_MOD_CTRL), None),
                        binding(None, Some("b"), None, None),
                    ],
                ),
                (
                    "graph.delete_selection",
                    vec![binding(
                        None,
                        Some("Delete"),
                        Some(KEYBINDING_MOD_SHIFT),
                        None,
                    )],
                ),
                // An explicit empty vector is preserved: the command is unbound.
                ("graph.mute_all", vec![]),
            ]),
            ..Default::default()
        };
        let saved = save_settings(&path, &settings).expect("save");
        assert_eq!(saved.keybindings, settings.keybindings);
        // The canonical shape on disk is arrays per command, including the
        // empty vector for the explicitly unbound command.
        let raw = fs::read_to_string(&path).expect("read saved");
        assert!(raw.contains("\"graph.toggle_bypass\": ["), "got {raw}");
        assert!(raw.contains("\"graph.mute_all\": []"), "got {raw}");
        let loaded = load_settings(&path);
        assert_eq!(loaded.keybindings, settings.keybindings);
    }

    #[test]
    fn serde_writes_mod_key_and_round_trips_binding() {
        // The JSON key for modifiers is the reserved word `mod`.
        let b = binding(Some("KeyA"), None, Some(1), Some(false));
        let json = serde_json::to_string(&b).unwrap();
        assert!(json.contains("\"mod\":1"), "got {json}");
        assert!(json.contains("\"code\":\"KeyA\""), "got {json}");
        assert!(json.contains("\"shift\":false"), "got {json}");

        let parsed: KeyBinding =
            serde_json::from_str(r#"{"code":"KeyA","mod":1,"shift":false}"#).unwrap();
        assert_eq!(parsed, b);

        // Absent fields stay absent on save (skip_serializing_if).
        let sparse = binding(Some("KeyB"), None, None, None);
        let json = serde_json::to_string(&sparse).unwrap();
        assert_eq!(json, r#"{"code":"KeyB"}"#);
    }

    #[test]
    fn settings_update_omitted_keybindings_preserves_prior_map() {
        let prior = binding_map(vec![(
            "graph.toggle_bypass",
            binding(Some("KeyB"), None, None, None),
        )]);
        let update = SettingsUpdate::default();
        assert_eq!(update.keybindings, None);
        let merged = update.into_settings(String::new(), None, prior.clone());
        assert_eq!(merged.keybindings, prior);
    }

    #[test]
    fn settings_update_explicit_empty_map_resets_overrides() {
        let prior = binding_map(vec![(
            "graph.toggle_bypass",
            binding(Some("KeyB"), None, None, None),
        )]);
        let update = SettingsUpdate {
            keybindings: Some(HashMap::new()),
            ..Default::default()
        };
        let merged = update.into_settings(String::new(), None, prior);
        assert!(merged.keybindings.is_empty());
    }

    #[test]
    fn settings_update_submitted_map_replaces_prior() {
        let prior = binding_map(vec![("a", binding(Some("KeyA"), None, None, None))]);
        let replacement = binding_map(vec![("b", binding(None, Some("b"), None, None))]);
        let update = SettingsUpdate {
            keybindings: Some(replacement.clone()),
            ..Default::default()
        };
        let merged = update.into_settings(String::new(), None, prior);
        assert_eq!(merged.keybindings, replacement);
    }

    #[test]
    fn unrelated_update_preserves_keybindings_audio_device_and_active_preset() {
        let prior_audio = Some(AudioDeviceConfig {
            backend: crate::audio_config::DeviceBackend::Asio,
            juce_type_name: "ASIO".to_string(),
            display_name: "Driver".to_string(),
            input_endpoint_id: None,
            output_endpoint_id: None,
            container_id: None,
            input_endpoint_name: None,
            output_endpoint_name: None,
            sample_rate_hz: None,
            buffer_size_samples: None,
            auto_reconnect: true,
            last_layout_fingerprint: None,
            latency_profile: None,
        });
        let prior_keybindings = binding_map(vec![
            ("a", binding(Some("KeyA"), None, None, None)),
            ("b", binding(None, Some("b"), None, None)),
        ]);
        let update = SettingsUpdate::default();
        let merged = update.into_settings(
            "My Preset".to_string(),
            prior_audio.clone(),
            prior_keybindings.clone(),
        );
        assert_eq!(merged.keybindings, prior_keybindings);
        assert_eq!(merged.audio_device, prior_audio);
        assert_eq!(merged.active_preset, "My Preset");
    }

    fn settings_with_bindings(keybindings: HashMap<String, Vec<KeyBinding>>) -> AppSettings {
        AppSettings {
            keybindings,
            ..AppSettings::default()
        }
    }

    #[test]
    fn rejects_binding_with_both_code_and_key() {
        let s = settings_with_bindings(binding_map(vec![(
            "a",
            binding(Some("KeyA"), Some("a"), None, None),
        )]));
        let err = validate_settings(&s).unwrap_err();
        assert!(err.contains("exactly one of `code` or `key`"), "got {err}");
    }

    #[test]
    fn rejects_binding_without_code_or_key() {
        let s =
            settings_with_bindings(binding_map(vec![("a", binding(None, None, Some(1), None))]));
        let err = validate_settings(&s).unwrap_err();
        assert!(err.contains("exactly one of `code` or `key`"), "got {err}");
    }

    #[test]
    fn rejects_code_outside_allowlist() {
        for bad in ["Key A", "key-a", "1Key", "Key.A", "Space!", ""] {
            let s = settings_with_bindings(binding_map(vec![(
                "a",
                binding(Some(bad), None, None, None),
            )]));
            assert!(validate_settings(&s).is_err(), "code {bad:?} accepted");
        }
        // Valid KeyboardEvent.code shapes pass.
        for good in ["KeyA", "Digit1", "F5", "Space", "NumpadAdd", "ShiftLeft"] {
            let s = settings_with_bindings(binding_map(vec![(
                "a",
                binding(Some(good), None, None, None),
            )]));
            assert!(validate_settings(&s).is_ok(), "code {good:?} rejected");
        }
    }

    #[test]
    fn rejects_key_with_control_characters() {
        let s = settings_with_bindings(binding_map(vec![(
            "a",
            binding(None, Some("bad\nkey"), None, None),
        )]));
        let err = validate_settings(&s).unwrap_err();
        assert!(err.contains("control characters"), "got {err}");
    }

    #[test]
    fn rejects_modifier_out_of_range() {
        for bad in [16u32, u32::MAX] {
            let s = settings_with_bindings(binding_map(vec![(
                "a",
                binding(Some("KeyA"), None, Some(bad), None),
            )]));
            let err = validate_settings(&s).unwrap_err();
            assert!(err.contains("bitmask"), "got {err}");
        }
        // 0..=15 (all four bits) are valid.
        for good in [0u32, 1, 4, 15] {
            let s = settings_with_bindings(binding_map(vec![(
                "a",
                binding(Some("KeyA"), None, Some(good), None),
            )]));
            assert!(validate_settings(&s).is_ok(), "mod {good} rejected");
        }
    }

    #[test]
    fn rejects_shift_modifier_conflict() {
        // shift: true but mod lacks the Shift bit.
        let s = settings_with_bindings(binding_map(vec![(
            "a",
            binding(Some("KeyA"), None, Some(1), Some(true)),
        )]));
        let err = validate_settings(&s).unwrap_err();
        assert!(err.contains("conflicts"), "got {err}");

        // shift: false but mod has the Shift bit.
        let s = settings_with_bindings(binding_map(vec![(
            "a",
            binding(Some("KeyA"), None, Some(4), Some(false)),
        )]));
        assert!(validate_settings(&s).is_err());

        // Consistent combinations pass.
        let s = settings_with_bindings(binding_map(vec![
            ("a", binding(Some("KeyA"), None, Some(4), Some(true))),
            ("b", binding(Some("KeyB"), None, Some(0), Some(false))),
            ("c", binding(Some("KeyC"), None, None, Some(true))),
        ]));
        assert!(validate_settings(&s).is_ok());
    }

    #[test]
    fn rejects_duplicate_chords() {
        let s = settings_with_bindings(binding_map(vec![
            ("a", binding(Some("KeyA"), None, Some(1), None)),
            ("b", binding(Some("KeyA"), None, Some(1), None)),
        ]));
        let err = validate_settings(&s).unwrap_err();
        assert!(err.contains("conflicts"), "got {err}");
    }

    #[test]
    fn duplicate_chord_detection_folds_shift_into_mod() {
        // `shift: true` and `mod: 4` are the same chord.
        let s = settings_with_bindings(binding_map(vec![
            ("a", binding(Some("KeyA"), None, Some(4), None)),
            ("b", binding(Some("KeyA"), None, None, Some(true))),
        ]));
        assert!(validate_settings(&s).is_err());

        // Different modifier sets are different chords.
        let s = settings_with_bindings(binding_map(vec![
            ("a", binding(Some("KeyA"), None, Some(1), None)),
            ("b", binding(Some("KeyA"), None, Some(2), None)),
        ]));
        assert!(validate_settings(&s).is_ok());

        // Physical code and logical key namespaces are distinct chords.
        let s = settings_with_bindings(binding_map(vec![
            ("a", binding(Some("KeyA"), None, None, None)),
            ("b", binding(None, Some("a"), None, None)),
        ]));
        assert!(validate_settings(&s).is_ok());
    }

    #[test]
    fn rejects_too_many_keybindings() {
        let s = settings_with_bindings(
            (0..=KEYBINDINGS_MAX)
                .map(|i| {
                    (
                        format!("cmd.{i}"),
                        vec![binding(Some("KeyA"), None, None, None)],
                    )
                })
                .collect(),
        );
        let err = validate_settings(&s).unwrap_err();
        assert!(err.contains("exceeds max"), "got {err}");

        let s = settings_with_bindings(
            (0..KEYBINDINGS_MAX)
                .map(|i| {
                    (
                        format!("cmd.{i}"),
                        vec![binding(Some(&format!("Key{i}")), None, None, None)],
                    )
                })
                .collect(),
        );
        assert!(validate_settings(&s).is_ok());
    }

    #[test]
    fn rejects_oversized_or_control_command_ids() {
        let s = settings_with_bindings(binding_map(vec![(
            &"x".repeat(KEYBINDING_COMMAND_MAX_LEN + 1),
            binding(Some("KeyA"), None, None, None),
        )]));
        let err = validate_settings(&s).unwrap_err();
        assert!(err.contains("command id too long"), "got {err}");

        let s = settings_with_bindings(binding_map(vec![(
            "bad\nid",
            binding(Some("KeyA"), None, None, None),
        )]));
        let err = validate_settings(&s).unwrap_err();
        assert!(err.contains("control characters"), "got {err}");
    }

    #[test]
    fn unknown_command_ids_are_forward_compatible() {
        // Deliberate: command ids are not allowlisted so newer frontends can
        // bind new commands against an older backend without data loss.
        let s = settings_with_bindings(binding_map(vec![(
            "future.command.not.known.to.this.build",
            binding(None, Some("F24"), None, None),
        )]));
        assert!(validate_settings(&s).is_ok());
    }

    #[test]
    fn empty_binding_vector_means_explicitly_unbound() {
        // An explicit empty array is valid and distinct from a missing entry:
        // it unbinds the command instead of leaving the app default in place.
        let s = settings_with_bindings(HashMap::from([(
            "graph.toggle_bypass".to_string(),
            Vec::<KeyBinding>::new(),
        )]));
        assert!(validate_settings(&s).is_ok());

        // And it round-trips through save/load as an explicit empty array.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let saved = save_settings(&path, &s).expect("save");
        let raw = fs::read_to_string(&path).expect("read");
        assert!(raw.contains("\"graph.toggle_bypass\": []"), "got {raw}");
        let loaded = load_settings(&path);
        assert_eq!(loaded.keybindings, saved.keybindings);
        assert!(loaded.keybindings["graph.toggle_bypass"].is_empty());
    }

    #[test]
    fn rejects_more_than_two_bindings_per_command() {
        let s = settings_with_bindings(binding_map_multi(vec![(
            "graph.toggle_bypass",
            vec![
                binding(Some("KeyB"), None, None, None),
                binding(None, Some("b"), None, None),
                binding(Some("KeyC"), None, None, None),
            ],
        )]));
        let err = validate_settings(&s).unwrap_err();
        assert!(err.contains("exceeds max of 2 bindings"), "got {err}");
    }

    #[test]
    fn allows_up_to_two_bindings_per_command() {
        let s = settings_with_bindings(binding_map_multi(vec![(
            "graph.toggle_bypass",
            vec![
                binding(Some("KeyB"), None, Some(KEYBINDING_MOD_CTRL), None),
                binding(Some("KeyB"), None, Some(KEYBINDING_MOD_ALT), None),
            ],
        )]));
        assert!(validate_settings(&s).is_ok());
    }

    #[test]
    fn rejects_duplicate_chord_within_one_command() {
        // The same chord bound twice in one command is a conflict, not an
        // alternate binding.
        let s = settings_with_bindings(binding_map_multi(vec![(
            "graph.toggle_bypass",
            vec![
                binding(Some("KeyB"), None, Some(1), None),
                binding(Some("KeyB"), None, Some(1), None),
            ],
        )]));
        let err = validate_settings(&s).unwrap_err();
        assert!(err.contains("conflicts"), "got {err}");
    }

    #[test]
    fn distinct_chords_within_one_command_are_allowed() {
        let s = settings_with_bindings(binding_map_multi(vec![(
            "graph.toggle_bypass",
            vec![
                binding(Some("KeyB"), None, None, None),
                binding(None, Some("b"), None, None),
            ],
        )]));
        assert!(validate_settings(&s).is_ok());
    }

    #[test]
    fn legacy_single_object_keybindings_migrate_on_load() {
        // Documents written by the pre-array implementation stored one binding
        // object per command; they load as one-element arrays, never dropped.
        let raw = r#"{
          "schema_version": 2,
          "audio_device": null,
          "keybindings": {
            "graph.toggle_bypass": { "code": "KeyB", "mod": 1 },
            "graph.mute_all": { "key": "m", "shift": true }
          }
        }"#;
        let s = parse_settings_json(raw);
        assert_eq!(
            s.keybindings["graph.toggle_bypass"],
            vec![binding(Some("KeyB"), None, Some(1), None)]
        );
        assert_eq!(
            s.keybindings["graph.mute_all"],
            vec![binding(None, Some("m"), None, Some(true))]
        );
    }

    #[test]
    fn settings_update_accepts_arrays_null_and_legacy_shape() {
        // Canonical array shape, including an explicit empty (unbound) array.
        let raw = r#"{
          "keybindings": {
            "graph.toggle_bypass": [
              { "code": "KeyB", "mod": 1 },
              { "key": "b", "shift": true }
            ],
            "graph.mute_all": []
          }
        }"#;
        let update: SettingsUpdate = serde_json::from_str(raw).unwrap();
        let keybindings = update.keybindings.expect("keybindings present");
        assert_eq!(
            keybindings["graph.toggle_bypass"],
            vec![
                binding(Some("KeyB"), None, Some(1), None),
                binding(None, Some("b"), None, Some(true)),
            ]
        );
        assert!(keybindings["graph.mute_all"].is_empty());

        // Explicit null keeps the patch-preserves semantics.
        let update: SettingsUpdate = serde_json::from_str(r#"{"keybindings": null}"#).unwrap();
        assert_eq!(update.keybindings, None);

        // Legacy single-object shape is accepted and migrated to a vector.
        let raw = r#"{
          "keybindings": { "graph.toggle_bypass": { "code": "KeyB", "mod": 1 } }
        }"#;
        let update: SettingsUpdate = serde_json::from_str(raw).unwrap();
        let keybindings = update.keybindings.expect("keybindings present");
        assert_eq!(
            keybindings["graph.toggle_bypass"],
            vec![binding(Some("KeyB"), None, Some(1), None)]
        );
    }
}
