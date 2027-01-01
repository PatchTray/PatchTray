//! Preset files on disk.
//!
//! Reads and writes the same documents as earlier PatchTray versions: one
//! `<encoded name>.json` per preset, schema v1 to v4 on load and v4 on save.
//! This module only guards the files. The caller applies the entitlement and
//! graph policies before acting on a loaded graph or saving a new one.

use crate::presets;
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Largest preset file read or written. The engine accepts 16 MiB of compact
/// graph JSON; the same graph is larger on disk once indented.
pub const MAX_PRESET_BYTES: u64 = 32 * 1024 * 1024;

/// Longest file name NTFS allows, in UTF-16 units.
const MAX_FILE_NAME_UNITS: usize = 255;

const MOVEFILE_WRITE_THROUGH: u32 = 0x8;

#[link(name = "kernel32")]
extern "system" {
    fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
}

/// The names of all presets, sorted. A folder that does not exist yet has none.
pub fn list(dir: &Path) -> Result<Vec<String>, String> {
    Ok(read_entries(dir)?
        .into_iter()
        .map(|entry| entry.name)
        .collect())
}

/// Reads a preset and migrates it in memory. The file is never rewritten.
pub fn load(dir: &Path, name: &str) -> Result<Value, String> {
    let name = checked_name(name)?;
    let entries = read_entries(dir)?;
    let entry = find(&entries, name).ok_or_else(|| not_found(name))?;
    parse(name, &read(name, &entry.path)?)
}

fn read(name: &str, path: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_PRESET_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("could not read preset {name}: {error}"))?;
    check_size(bytes.len())?;
    Ok(bytes)
}

fn parse(name: &str, bytes: &[u8]) -> Result<Value, String> {
    let mut graph: Value = serde_json::from_slice(bytes)
        .map_err(|error| format!("preset {name} is not valid JSON: {error}"))?;
    presets::migrate_preset_graph(&mut graph)?;
    check_nodes(&graph)?;
    Ok(graph)
}

/// Writes `graph` as a schema v4 preset. The file appears complete or not at
/// all, and a failed save leaves the previous version untouched.
///
/// `overwrite` replaces only the preset with exactly this name. One that
/// differs in capitalization shares its file on Windows, so it is reported as
/// a conflict instead of being replaced under another name.
pub fn save(dir: &Path, name: &str, graph: &Value, overwrite: bool) -> Result<(), String> {
    write(dir, name, graph, overwrite, |_, _| None).map(drop)
}

/// Why [`save_over`] left a file alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Conflict {
    /// It holds something other than the version the caller knows.
    Changed,
    /// It could not be compared, for the given reason.
    Unreadable(String),
}

/// Saves over a preset without anyone having been asked. That is safe only
/// while its file holds `known`, the version last loaded or saved. Anything
/// else, for example from a synced folder, stays as it is. A missing file is
/// created.
///
/// `normalize` gives a document that was read the form `known` has.
pub fn save_over(
    dir: &Path,
    name: &str,
    graph: &Value,
    known: &Value,
    normalize: impl FnOnce(&Value) -> Result<Value, String>,
) -> Result<Option<Conflict>, String> {
    write(dir, name, graph, true, |path, body| {
        match holds(name, path, body, known, normalize) {
            Ok(true) => None,
            Ok(false) => Some(Conflict::Changed),
            Err(reason) => Some(Conflict::Unreadable(reason)),
        }
    })
}

/// Whether the file at `path` holds `known`, or already what replaces it.
fn holds(
    name: &str,
    path: &Path,
    body: &str,
    known: &Value,
    normalize: impl FnOnce(&Value) -> Result<Value, String>,
) -> Result<bool, String> {
    let bytes = read(name, path)?;
    // Compare with the text of the last save first. Reading a number back can
    // change its last digit.
    if bytes == body.as_bytes()
        || presets::format_preset_json(known.clone()).is_ok_and(|text| bytes == text.as_bytes())
    {
        return Ok(true);
    }
    let mut found = normalize(&parse(name, &bytes)?)?;
    let mut known = known.clone();
    presets::inject_preset_schema(&mut found);
    presets::inject_preset_schema(&mut known);
    Ok(found == known)
}

/// `conflict` gets the file that is about to be replaced and its new content.
fn write(
    dir: &Path,
    name: &str,
    graph: &Value,
    overwrite: bool,
    conflict: impl FnOnce(&Path, &str) -> Option<Conflict>,
) -> Result<Option<Conflict>, String> {
    let name = checked_name(name)?;
    check_nodes(graph)?;
    let body = presets::format_preset_json(graph.clone())?;
    check_size(body.len())?;

    let failed = |error: io::Error| format!("could not save preset {name}: {error}");
    fs::create_dir_all(dir).map_err(failed)?;
    let dir = resolved(dir);
    let entries = read_entries(&dir)?;
    let (target, replace) = match find(&entries, name) {
        Some(entry) if overwrite && entry.name == name => (entry.path.clone(), true),
        Some(entry) => return Err(already_exists(&entry.name)),
        None => (new_path(&dir, name)?, false),
    };

    let mut temporary = tempfile::Builder::new()
        .prefix(".preset-")
        .suffix(".tmp")
        .tempfile_in(&dir)
        .map_err(failed)?;
    temporary.write_all(body.as_bytes()).map_err(failed)?;
    temporary.as_file().sync_all().map_err(failed)?;
    // Last, to leave as little time as possible for yet another change.
    if replace {
        if let Some(conflict) = conflict(&target, &body) {
            return Ok(Some(conflict));
        }
    }
    let saved = if replace {
        temporary.persist(&target)
    } else {
        // Refuses to replace a file that appeared since the check above.
        temporary.persist_noclobber(&target)
    };
    match saved {
        Ok(_) => Ok(None),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            Err(already_exists(name))
        }
        Err(error) => Err(failed(error.error)),
    }
}

/// Renames a preset without ever replacing another one. Changing only the
/// capitalization is allowed.
pub fn rename(dir: &Path, from: &str, to: &str) -> Result<(), String> {
    let from = checked_name(from)?;
    let to = checked_name(to)?;
    let dir = resolved(dir);
    let entries = read_entries(&dir)?;
    let source = find(&entries, from).ok_or_else(|| not_found(from))?;
    if source.name == to {
        return Ok(());
    }
    if let Some(existing) = find(&entries, to).filter(|entry| entry.path != source.path) {
        return Err(already_exists(&existing.name));
    }
    let target = new_path(&dir, to)?;
    move_without_replacing(&source.path, &target).map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => already_exists(to),
        _ => format!("could not rename preset {from}: {error}"),
    })
}

/// Permanently deletes a preset.
pub fn delete(dir: &Path, name: &str) -> Result<(), String> {
    let name = checked_name(name)?;
    let entries = read_entries(dir)?;
    let entry = find(&entries, name).ok_or_else(|| not_found(name))?;
    fs::remove_file(&entry.path).map_err(|error| format!("could not delete preset {name}: {error}"))
}

fn not_found(name: &str) -> String {
    format!("preset not found: {name}")
}

fn already_exists(name: &str) -> String {
    format!("preset already exists: {name}")
}

fn checked_name(name: &str) -> Result<&str, String> {
    presets::validate_preset_name(name)?;
    Ok(name.trim())
}

fn check_size(bytes: usize) -> Result<(), String> {
    if bytes as u64 > MAX_PRESET_BYTES {
        return Err(format!(
            "preset is larger than the {} MiB limit",
            MAX_PRESET_BYTES / (1024 * 1024)
        ));
    }
    Ok(())
}

fn check_nodes(graph: &Value) -> Result<(), String> {
    if !graph.get("nodes").is_some_and(Value::is_array) {
        return Err("preset graph nodes must be an array".to_string());
    }
    Ok(())
}

struct Entry {
    name: String,
    path: PathBuf,
    /// Whether the file name is the one PatchTray gives a preset of this name.
    canonical: bool,
}

/// Every operation picks its file from this listing, so a name can only ever
/// reach a regular file that is directly inside `dir`.
fn read_entries(dir: &Path) -> Result<Vec<Entry>, String> {
    let unreadable = |error: io::Error| format!("could not read the presets folder: {error}");
    let files = match fs::read_dir(dir) {
        Ok(files) => files,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(unreadable(error)),
    };
    let mut entries = Vec::new();
    for file in files {
        let file = file.map_err(unreadable)?;
        let path = file.path();
        let is_json = path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("json"));
        if !is_json || !file.file_type().map_err(unreadable)?.is_file() {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let (name, canonical) = display_name(stem);
        // Files that no valid name can refer to are not PatchTray's.
        if checked_name(&name).is_ok_and(|valid| valid == name) {
            entries.push(Entry {
                name,
                path,
                canonical,
            });
        }
    }
    entries.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| b.canonical.cmp(&a.canonical))
    });
    entries.dedup_by(|later, first| later.name == first.name);
    Ok(entries)
}

/// The preset name for a file stem, and whether encoding it gives that stem
/// back. A stem PatchTray did not write, such as `50%`, is shown unchanged.
fn display_name(stem: &str) -> (String, bool) {
    let decoded = presets::decode_preset_filename(stem);
    // The shared decoder turns each UTF-8 byte into its own character, which
    // garbles names such as "Café". Put those bytes back together.
    let bytes: Option<Vec<u8>> = decoded.chars().map(|c| u8::try_from(c).ok()).collect();
    let name = bytes
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or(decoded);
    if presets::encode_preset_filename(&name).eq_ignore_ascii_case(stem) {
        (name, true)
    } else {
        (stem.to_string(), false)
    }
}

/// Finds a preset by name, preferring an exact match but otherwise ignoring
/// case like the file system does.
fn find<'a>(entries: &'a [Entry], name: &str) -> Option<&'a Entry> {
    entries.iter().find(|entry| entry.name == name).or_else(|| {
        let name = name.to_lowercase();
        entries
            .iter()
            .find(|entry| entry.name.to_lowercase() == name)
    })
}

/// `dir` as an extended-length path, so long preset names are not cut short by
/// the 260-character limit.
fn resolved(dir: &Path) -> PathBuf {
    fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
}

/// The path for a preset that has no file yet.
fn new_path(dir: &Path, name: &str) -> Result<PathBuf, String> {
    if is_reserved(name) {
        return Err(format!(
            "Windows reserves the name {name}; choose another preset name"
        ));
    }
    let path = presets::preset_path(dir, name);
    let units = path
        .file_name()
        .map_or(0, |file_name| file_name.encode_wide().count());
    if units > MAX_FILE_NAME_UNITS {
        return Err("preset name is too long to use as a file name".to_string());
    }
    Ok(path)
}

/// Whether Windows treats `name` as a device, which it does with any extension.
fn is_reserved(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or(name).trim_end();
    let base = base.to_ascii_uppercase();
    if matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    base.strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .and_then(|port| {
            let mut characters = port.chars();
            characters.next().filter(|_| characters.next().is_none())
        })
        .is_some_and(|port| matches!(port, '1'..='9' | '¹' | '²' | '³'))
}

/// `fs::rename` replaces an existing target, so ask Windows for a plain move.
fn move_without_replacing(from: &Path, to: &Path) -> io::Result<()> {
    let wide = |path: &Path| -> Vec<u16> { path.as_os_str().encode_wide().chain([0]).collect() };
    let (from, to) = (wide(from), wide(to));
    // SAFETY: both buffers are NUL-terminated and outlive the call.
    let moved = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) };
    if moved == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::{tempdir, TempDir};

    fn graph(marker: &str) -> Value {
        json!({
            "schema_version": 4,
            "nodes": [{ "id": "plugin-1", "type": "plugin", "path": "C:/x/A.vst3", "state": marker }],
            "connections": [{ "from": "a", "to": "b", "kind": "audio" }],
            "midi_control_bindings": [],
        })
    }

    fn state(dir: &TempDir, name: &str) -> String {
        load(dir.path(), name).unwrap()["nodes"][0]["state"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn file_count(dir: &TempDir) -> usize {
        fs::read_dir(dir.path()).unwrap().count()
    }

    #[test]
    fn saves_and_loads_a_v4_document() {
        let dir = tempdir().unwrap();
        save(dir.path(), "  Lead  ", &graph("s"), false).unwrap();

        assert_eq!(list(dir.path()).unwrap(), ["Lead"]);
        let loaded = load(dir.path(), "Lead").unwrap();
        assert_eq!(loaded["schema_version"], 4);
        assert_eq!(loaded["$schema"], presets::PRESET_SCHEMA_URL);
        assert_eq!(loaded["nodes"], graph("s")["nodes"]);
        assert_eq!(file_count(&dir), 1);
    }

    #[test]
    fn a_missing_folder_is_empty_until_the_first_save() {
        let root = tempdir().unwrap();
        let dir = root.path().join("app").join("presets");
        assert!(list(&dir).unwrap().is_empty());
        assert!(load(&dir, "A").unwrap_err().contains("not found"));
        save(&dir, "A", &graph("s"), false).unwrap();
        assert_eq!(list(&dir).unwrap(), ["A"]);
    }

    #[test]
    fn older_documents_migrate_in_memory_only() {
        let dir = tempdir().unwrap();
        for version in [None, Some(1), Some(2), Some(3), Some(4)] {
            let mut document = json!({
                "nodes": [],
                "connections": [{ "from": "a", "to": "b" }],
                "custom": { "kept": true },
            });
            if let Some(version) = version {
                document["schema_version"] = json!(version);
            }
            let raw = document.to_string();
            let path = dir.path().join("old.json");
            fs::write(&path, &raw).unwrap();

            let loaded = load(dir.path(), "old").unwrap();
            assert_eq!(loaded["custom"]["kept"], true);
            if version.unwrap_or(1) <= 2 {
                assert_eq!(loaded["connections"][0]["kind"], "audio");
            }
            if version.unwrap_or(1) <= 3 {
                assert_eq!(loaded["midi_control_bindings"], json!([]));
            }
            assert_eq!(fs::read_to_string(&path).unwrap(), raw);
        }
    }

    #[test]
    fn unusable_documents_are_rejected() {
        let dir = tempdir().unwrap();
        for raw in [
            "",
            "{",
            "[]",
            r#"{"connections":[]}"#,
            r#"{"nodes":[]}"#,
            r#"{"schema_version":0,"nodes":[],"connections":[]}"#,
            r#"{"schema_version":5,"nodes":[],"connections":[]}"#,
        ] {
            fs::write(dir.path().join("bad.json"), raw).unwrap();
            assert!(load(dir.path(), "bad").is_err(), "accepted {raw:?}");
        }
    }

    #[test]
    fn oversized_files_are_rejected() {
        let dir = tempdir().unwrap();
        let file = File::create(dir.path().join("big.json")).unwrap();
        file.set_len(MAX_PRESET_BYTES + 1).unwrap();
        assert!(load(dir.path(), "big").unwrap_err().contains("limit"));
    }

    #[test]
    fn names_with_special_characters_round_trip() {
        let dir = tempdir().unwrap();
        let names = ["100%", "Café ☕", "a|b", "drums/bus", "g:1?"];
        for name in names {
            save(dir.path(), name, &graph(name), false).unwrap();
        }
        let mut expected = names.map(str::to_string);
        expected.sort();
        assert_eq!(list(dir.path()).unwrap(), expected);
        for name in names {
            assert_eq!(state(&dir, name), name);
        }
        // The encoding shared with earlier versions, all inside the folder.
        assert!(dir.path().join("a%7Cb.json").is_file());
        assert!(dir.path().join("drums%2Fbus.json").is_file());
        assert_eq!(file_count(&dir), names.len());
    }

    #[test]
    fn files_named_outside_patchtray_stay_usable() {
        let dir = tempdir().unwrap();
        let raw = graph("s").to_string();
        for file in ["50%.json", "a%20b.json", "Upper.JSON"] {
            fs::write(dir.path().join(file), &raw).unwrap();
        }
        fs::write(dir.path().join("notes.txt"), "x").unwrap();
        fs::create_dir(dir.path().join("folder.json")).unwrap();

        let names = list(dir.path()).unwrap();
        assert_eq!(names, ["50%", "Upper", "a%20b"]);
        for name in &names {
            assert_eq!(state(&dir, name), "s");
            save(dir.path(), name, &graph("new"), true).unwrap();
            assert_eq!(state(&dir, name), "new");
        }
        assert_eq!(list(dir.path()).unwrap(), names);
    }

    #[test]
    fn unsafe_names_are_rejected() {
        let dir = tempdir().unwrap();
        for name in ["", "  ", ".", "..", "../up", r"..\up", "a\0b", "a\nb"] {
            assert!(
                save(dir.path(), name, &graph("s"), true).is_err(),
                "{name:?}"
            );
            assert!(load(dir.path(), name).is_err(), "{name:?}");
            assert!(delete(dir.path(), name).is_err(), "{name:?}");
        }
        for name in ["CON", "aux", "Nul.bak", "com1", "LPT9 .x", "COM²"] {
            let error = save(dir.path(), name, &graph("s"), false).unwrap_err();
            assert!(error.contains("reserves"), "{name:?}: {error}");
        }
        for name in ["Console", "COM", "COM10", "Auxiliary"] {
            save(dir.path(), name, &graph("s"), false).unwrap();
        }
        // Valid as a name, but every character takes three once encoded.
        let long = "|".repeat(200);
        let error = save(dir.path(), &long, &graph("s"), false).unwrap_err();
        assert!(error.contains("too long"), "{error}");
        assert_eq!(file_count(&dir), 4);
    }

    #[test]
    fn overwriting_needs_consent_for_that_exact_name() {
        let dir = tempdir().unwrap();
        save(dir.path(), "Lead", &graph("first"), true).unwrap();
        assert_eq!(
            save(dir.path(), "Lead", &graph("second"), false).unwrap_err(),
            "preset already exists: Lead"
        );
        for overwrite in [false, true] {
            assert_eq!(
                save(dir.path(), "LEAD", &graph("second"), overwrite).unwrap_err(),
                "preset already exists: Lead"
            );
        }
        assert_eq!(state(&dir, "Lead"), "first");

        save(dir.path(), "Lead", &graph("second"), true).unwrap();
        assert_eq!(state(&dir, "Lead"), "second");
        assert_eq!(file_count(&dir), 1);
    }

    #[test]
    fn saving_over_spares_every_version_the_caller_does_not_know() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("Lead.json");
        let over = |new: &str, known: &str| {
            let same = |found: &Value| Ok(found.clone());
            save_over(dir.path(), "Lead", &graph(new), &graph(known), same).unwrap()
        };
        // Nothing to lose: no file yet, the known one, or the new one already.
        assert_eq!(over("first", "never saved"), None);
        assert_eq!(over("second", "first"), None);
        assert_eq!(over("second", "first"), None);
        assert_eq!(state(&dir, "Lead"), "second");
        // The same version as another program would write it.
        fs::write(&path, graph("second").to_string()).unwrap();
        assert_eq!(over("third", "second"), None);

        assert_eq!(over("fourth", "second"), Some(Conflict::Changed));
        assert_eq!(state(&dir, "Lead"), "third");

        let future = r#"{"schema_version":5,"nodes":[],"connections":[]}"#;
        for raw in ["", "{", future] {
            fs::write(&path, raw).unwrap();
            let found = over("fourth", "third");
            assert!(matches!(found, Some(Conflict::Unreadable(_))), "{raw:?}");
            assert_eq!(fs::read_to_string(&path).unwrap(), raw);
        }
        let file = File::create(&path).unwrap();
        file.set_len(MAX_PRESET_BYTES + 1).unwrap();
        drop(file);
        let Some(Conflict::Unreadable(reason)) = over("fourth", "third") else {
            panic!("an oversized file was compared");
        };
        assert!(reason.contains("limit"), "{reason}");
        assert_eq!(fs::metadata(&path).unwrap().len(), MAX_PRESET_BYTES + 1);

        // Consent covers all of these. Nothing temporary is left behind.
        save(dir.path(), "Lead", &graph("fourth"), true).unwrap();
        assert_eq!(state(&dir, "Lead"), "fourth");
        assert_eq!(file_count(&dir), 1);
    }

    #[test]
    fn a_rejected_graph_leaves_the_saved_preset_alone() {
        let dir = tempdir().unwrap();
        save(dir.path(), "Lead", &graph("good"), false).unwrap();
        for bad in [
            json!({ "connections": [] }),
            json!({ "schema_version": 4, "nodes": [], "connections": [] }),
            json!({ "schema_version": 5, "nodes": [], "connections": [] }),
        ] {
            assert!(save(dir.path(), "Lead", &bad, true).is_err());
        }
        assert_eq!(state(&dir, "Lead"), "good");
        assert_eq!(file_count(&dir), 1);
    }

    #[test]
    fn rename_moves_the_file_but_never_replaces_one() {
        let dir = tempdir().unwrap();
        save(dir.path(), "One", &graph("1"), false).unwrap();
        save(dir.path(), "Two", &graph("2"), false).unwrap();

        for taken in ["Two", "TWO"] {
            assert_eq!(
                rename(dir.path(), "One", taken).unwrap_err(),
                "preset already exists: Two"
            );
        }
        assert!(rename(dir.path(), "Missing", "New").is_err());
        assert!(rename(dir.path(), "One", "../out").is_err());
        assert!(rename(dir.path(), "One", "NUL").is_err());
        assert_eq!(state(&dir, "One"), "1");
        assert_eq!(state(&dir, "Two"), "2");

        rename(dir.path(), "One", "One").unwrap();
        rename(dir.path(), "One", "A/B").unwrap();
        rename(dir.path(), "Two", "two").unwrap();
        assert_eq!(list(dir.path()).unwrap(), ["A/B", "two"]);
        assert_eq!(state(&dir, "A/B"), "1");
        assert_eq!(state(&dir, "two"), "2");
    }

    #[test]
    fn the_move_itself_refuses_to_replace() {
        let dir = tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        fs::write(&from, "from").unwrap();
        fs::write(&to, "to").unwrap();
        let error = move_without_replacing(&from, &to).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&from).unwrap(), "from");
        assert_eq!(fs::read_to_string(&to).unwrap(), "to");
    }

    #[test]
    fn delete_removes_only_the_named_preset() {
        let dir = tempdir().unwrap();
        save(dir.path(), "Keep", &graph("s"), false).unwrap();
        save(dir.path(), "Drop", &graph("s"), false).unwrap();
        delete(dir.path(), "Drop").unwrap();
        assert_eq!(list(dir.path()).unwrap(), ["Keep"]);
        assert!(delete(dir.path(), "Drop")
            .unwrap_err()
            .contains("not found"));
    }
}
