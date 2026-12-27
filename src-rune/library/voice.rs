//! The optional companion travels next to PatchTray.exe. It is a normal
//! VST3, including preflight, quarantine, bypass, state capture and limits.
//! Do not search the executable folder or infer identity from a label.
use super::{Plugin, FILE_ATTRIBUTE_REPARSE_POINT};
use crate::graph::{Graph, Kind};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{self, Read};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

const FILE: &str = "PatchTray Voice.vst3";
const NAME: &str = "PatchTray Voice";
/// What it is for, for somebody who has not added it yet.
pub fn purpose() -> &'static str {
    if env!("PATCHTRAY_VOICE_AI") == "ON" {
        "Reduces background noise locally and evens out speech. AI is on by default and adds about 30 ms."
    } else {
        "Reduces rumble and evens out speech."
    }
}
const KEY: &str = "patchtray_effect";
const TAG: &str = "voice-v1";

#[cfg(not(feature = "inspection"))]
fn companion() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name(FILE))
}

// Test only, never in a package. The file next to this program can belong to a
// normal build, so build.rs leaves the matching effect in Cargo's OUT_DIR. The
// test harness and its separate probe executable load it from there. Collecting
// the components gives the path plain Windows separators.
#[cfg(feature = "inspection")]
fn companion() -> Option<PathBuf> {
    let module = Path::new(env!("OUT_DIR")).join("effects").join(FILE);
    Some(module.components().collect())
}

pub fn include(plugins: &mut Vec<Plugin>) {
    if let Some(path) = companion() {
        add(plugins, &path, env!("PATCHTRAY_VOICE_SHA256"));
    }
}

// A file with the right name alone is not an included effect. Both callers
// run off the UI and audio threads. Do not cache a successful check across
// device changes or a portable update.
fn matches_build(path: &Path, fingerprint: &str) -> io::Result<bool> {
    const LIMIT: u64 = 16 * 1024 * 1024;
    let meta = path.symlink_metadata()?;
    if !meta.is_file()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || meta.len() > LIMIT
    {
        return Ok(false);
    }
    let mut file = std::fs::File::open(path)?.take(LIMIT + 1);
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()) == fingerprint)
}

fn add(plugins: &mut Vec<Plugin>, module: &Path, fingerprint: &str) {
    let Some(path) = module.to_str() else { return };
    plugins.retain(|p| !p.path.eq_ignore_ascii_case(path));
    if !matches_build(module, fingerprint).unwrap_or(false) {
        return;
    }
    plugins.insert(0, entry(path));
}

fn entry(path: &str) -> Plugin {
    Plugin {
        name: NAME.to_owned(),
        vendor: Some("included · voice tools".into()),
        path: path.to_owned(),
    }
}

/// Whether this library row is the included effect. The scan lists the local
/// path only after checking the file, so compare paths and ignore the name.
pub fn is_included(plugin: &Plugin) -> bool {
    is_companion(&plugin.path)
}

pub fn is_companion(path: &str) -> bool {
    // Most rows end here, and nobody has to ask Windows where the program is for them.
    let named = Path::new(path).file_name();
    if !named.is_some_and(|name| name.eq_ignore_ascii_case(FILE)) {
        return false;
    }
    companion().is_some_and(|file| {
        file.to_str()
            .is_some_and(|file| file.eq_ignore_ascii_case(path))
    })
}

pub const NOISE_REDUCTION: u32 = 8;
pub const NOISE_AMOUNT: u32 = 9;

/// Activation latency of the bundled model. The live latency report stays authoritative.
pub fn ai_delay(rate: u32) -> Option<u32> {
    match rate {
        44_100 => Some(1457),
        48_000 => Some(1440),
        96_000 => Some(3168),
        _ => None,
    }
}

/// The row a clean install shows. Scenes never read or load the file.
#[cfg(feature = "inspection")]
pub fn fixture() -> Plugin {
    entry(companion().unwrap().to_str().unwrap())
}

pub fn check(graph: &Graph) -> Result<(), String> {
    let Some(module) = companion() else {
        return Ok(());
    };
    let Some(path) = module.to_str() else {
        return Ok(());
    };
    if graph
        .nodes
        .iter()
        .any(|n| n.kind == Kind::Plugin && n.path.eq_ignore_ascii_case(path))
        && !matches_build(&module, env!("PATCHTRAY_VOICE_SHA256")).unwrap_or(false)
    {
        return Err("PatchTray Voice is missing or belongs to another version. Extract the full package together, or remove the effect and try again.".into());
    }
    Ok(())
}

// A normal absolute path keeps the preset usable by earlier hosts. The
// extra field binds only this particular effect to the current installation.
pub fn for_save(graph: &mut Graph) {
    if let Some(path) = companion() {
        mark(graph, &path);
    }
}
pub fn for_load(graph: &mut Graph) {
    if let Some(path) = companion() {
        move_companion(graph, &path);
    }
}

fn mark(graph: &mut Graph, package: &Path) {
    let Some(path) = package.to_str() else { return };
    for node in &mut graph.nodes {
        if node.kind == Kind::Plugin && node.path.eq_ignore_ascii_case(path) {
            node.set_metadata(KEY, Some(Value::from(TAG)));
        }
    }
}

fn move_companion(graph: &mut Graph, package: &Path) {
    let Some(path) = package.to_str() else { return };
    for node in &mut graph.nodes {
        if node.kind == Kind::Plugin
            && node.metadata(KEY).and_then(Value::as_str) == Some(TAG)
            && Path::new(&node.path)
                .file_name()
                .is_some_and(|f| f.eq_ignore_ascii_case(FILE))
        {
            // If the package is incomplete, let the usual missing-plug-in
            // flow handle it. Never fall back to an abandoned old folder.
            node.path = path.to_owned();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_only_pins_the_local_companion_and_keeps_other_plug_ins() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let other = Plugin {
            name: NAME.into(),
            vendor: None,
            path: format!("D:/VST3/{FILE}"),
        };
        let mut plugins = vec![other.clone()];
        let data = b"discovery never executes this file";
        let fingerprint = format!("{:x}", Sha256::digest(data));
        add(&mut plugins, &file, &fingerprint);
        assert_eq!(plugins, vec![other.clone()]);
        std::fs::write(&file, data).unwrap();
        add(&mut plugins, &file, &fingerprint);
        add(&mut plugins, &file, &fingerprint);
        assert_eq!(plugins.len(), 2);
        assert_eq!(Path::new(&plugins[0].path), file);
        assert_eq!(plugins[1], other);
        std::fs::write(&file, b"different").unwrap();
        add(&mut plugins, &file, &fingerprint);
        assert_eq!(plugins, vec![other]);
    }

    // A missing or different file here would leave the effect out of the list.
    #[cfg(feature = "inspection")]
    #[test]
    fn inspection_builds_find_their_own_effect_in_the_build_output() {
        let module = companion().unwrap();
        assert!(module.starts_with(env!("OUT_DIR")));
        assert!(!module.to_str().unwrap().contains('/'));
        let mut plugins = Vec::new();
        include(&mut plugins);
        assert_eq!(plugins, vec![fixture()]);
    }

    #[test]
    fn only_explicit_companion_nodes_follow_the_portable_app() {
        let before = Path::new("C:/Old/PatchTray Voice.vst3");
        let after = Path::new("D:/新しい/PatchTray Voice.vst3");
        let mut g = Graph::default();
        let id = g.add_plugin(before.to_str().unwrap(), "Speech").unwrap();
        let other = g
            .add_plugin("C:/Vendor/PatchTray Voice.vst3", NAME)
            .unwrap();
        let fx = g.add_plugin("E:/Compressor.vst3", NAME).unwrap();
        g.node_mut(&id)
            .unwrap()
            .set_metadata("state", Some(Value::from("AAAA")));
        g.node_mut(&fx)
            .unwrap()
            .set_metadata(KEY, Some(Value::from(TAG)));
        mark(&mut g, before);
        let mut loaded = Graph::from_json(&g.to_json()).unwrap();
        move_companion(&mut loaded, after);
        let voice = loaded.node(&id).unwrap();
        assert_eq!(Path::new(&voice.path), after);
        assert_eq!(voice.name, "Speech");
        assert_eq!(voice.metadata("state").unwrap(), "AAAA");
        assert_eq!(
            loaded.node(&other).unwrap().path,
            "C:/Vendor/PatchTray Voice.vst3"
        );
        assert_eq!(loaded.node(&fx).unwrap().path, "E:/Compressor.vst3");
    }
}
