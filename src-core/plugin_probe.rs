//! Fault-contained VST3 preflight and persistent quarantine.
//!
//! Plug-in code is never probed inside the app's own process. The parent starts
//! a private mode of the signed PatchTray executable, bounds its lifetime, and
//! only lets the native engine see plug-ins which completed that probe.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_void, CString, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::audio_config::DeviceCapabilities;
use crate::state::ApplyAudioSessionRequest;

const CHILD_ARG: &str = "--patchtray-plugin-probe-v1";
const QUARANTINE_SCHEMA_VERSION: u32 = 1;
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const CHILD_START_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const MAX_PLUGIN_PATH_BYTES: usize = 4096;
const MAX_FINGERPRINT_FILES: usize = 4096;
const MAX_FINGERPRINT_CONTENT_BYTES: u64 = 512 * 1024 * 1024;
const MAX_QUARANTINE_ENTRIES: usize = 512;
const MAX_QUARANTINE_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SUCCESS_CACHE_ENTRIES: usize = 4096;
const MAX_RESULT_BYTES: u64 = 16 * 1024;
const MAX_PROGRESS_BYTES: u64 = 1024;
const MAX_PROGRESS_STAGE_BYTES: usize = 32;
const CODE_BUFFER_BYTES: usize = 128;
const MESSAGE_BUFFER_BYTES: usize = 2048;
const CHILD_EXIT_INVALID_ARGS: i32 = 64;
const CHILD_EXIT_START_TIMEOUT: i32 = 65;
const CHILD_EXIT_SERIALIZE_FAILED: i32 = 66;
const CHILD_EXIT_RESULT_WRITE_FAILED: i32 = 67;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

extern "C" {
    fn patchtray_probe_vst3(
        utf8_path: *const c_char,
        sample_rate: f64,
        block_size: i32,
        inputs: i32,
        outputs: i32,
        progress_callback: Option<unsafe extern "C" fn(*const c_char, *mut c_void)>,
        progress_context: *mut c_void,
        code: *mut c_char,
        code_cap: usize,
        message: *mut c_char,
        message_cap: usize,
    ) -> i32;
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginQuarantineRecord {
    pub path: String,
    pub fingerprint: String,
    pub probe_status: String,
    pub stage: String,
    pub reason: String,
    pub updated_at_ms: u64,
    pub manual: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct QuarantineFile {
    schema_version: u32,
    entries: Vec<PluginQuarantineRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ChildProbeResponse {
    success: bool,
    code: String,
    message: String,
}

#[derive(Debug, Clone)]
pub struct PluginProbeSpec {
    pub node_id: String,
    pub path: String,
    pub sample_rate: f64,
    pub block_size: i32,
    pub inputs: i32,
    pub outputs: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProbeCacheKey {
    path_key: String,
    fingerprint: String,
    sample_rate_bits: u64,
    block_size: i32,
    inputs: i32,
    outputs: i32,
}

#[derive(Debug)]
struct ProbeFailure {
    code: &'static str,
    probe_status: &'static str,
    stage: String,
    reason: String,
    retryable: bool,
    quarantine: bool,
}

impl ProbeFailure {
    fn structured_error(&self, spec: &PluginProbeSpec, path: &str, fingerprint: &str) -> String {
        serde_json::json!({
            "code": self.code,
            "message": self.reason,
            "node_id": spec.node_id,
            "path": path,
            "fingerprint": fingerprint,
            "probe_status": self.probe_status,
            "stage": self.stage,
            "profile": {
                "sample_rate_hz": spec.sample_rate,
                "block_size_samples": spec.block_size,
                "inputs": spec.inputs,
                "outputs": spec.outputs,
            },
            "retryable": self.retryable,
            "quarantined": self.quarantine || self.code == "plugin_quarantined",
        })
        .to_string()
    }
}

#[derive(Default)]
struct ProbeRuntime {
    successes: HashSet<ProbeCacheKey>,
    quarantine: HashMap<String, PluginQuarantineRecord>,
}

struct ProbeShared {
    quarantine_path: PathBuf,
    runtime: Mutex<ProbeRuntime>,
    serial_gate: Mutex<()>,
    #[cfg(test)]
    allow_all: bool,
}

#[derive(Clone)]
pub struct PluginProbeState {
    shared: Arc<ProbeShared>,
}

impl PluginProbeState {
    pub fn load(quarantine_path: PathBuf) -> Self {
        let records = load_quarantine(&quarantine_path).unwrap_or_else(|error| {
            eprintln!("failed to load plug-in quarantine: {error}");
            Vec::new()
        });
        let quarantine = records
            .into_iter()
            .map(|record| (path_key(&record.path), record))
            .collect();
        Self {
            shared: Arc::new(ProbeShared {
                quarantine_path,
                runtime: Mutex::new(ProbeRuntime {
                    successes: HashSet::new(),
                    quarantine,
                }),
                serial_gate: Mutex::new(()),
                #[cfg(test)]
                allow_all: false,
            }),
        }
    }

    #[cfg(test)]
    pub fn allow_all_for_tests() -> Self {
        Self {
            shared: Arc::new(ProbeShared {
                quarantine_path: PathBuf::new(),
                runtime: Mutex::new(ProbeRuntime::default()),
                serial_gate: Mutex::new(()),
                allow_all: true,
            }),
        }
    }

    pub async fn preflight(&self, specs: Vec<PluginProbeSpec>) -> Result<(), String> {
        #[cfg(test)]
        if self.shared.allow_all {
            return Ok(());
        }
        if specs.is_empty() {
            return Ok(());
        }
        let this = self.clone();
        crate::runtime::spawn_blocking(move || this.preflight_sync(specs))
            .await
            .map_err(|error| format!("plugin probe task failed: {error}"))?
    }

    fn preflight_sync(&self, specs: Vec<PluginProbeSpec>) -> Result<(), String> {
        let _serial = self
            .shared
            .serial_gate
            .lock()
            .map_err(|error| error.to_string())?;
        for spec in specs {
            self.probe_one(&spec)?;
        }
        Ok(())
    }

    fn probe_one(&self, spec: &PluginProbeSpec) -> Result<(), String> {
        validate_spec(spec).map_err(|reason| {
            ProbeFailure {
                code: "plugin_probe_incompatible",
                probe_status: "incompatible",
                stage: "validation".to_string(),
                reason,
                retryable: true,
                quarantine: false,
            }
            .structured_error(spec, &spec.path, "unavailable")
        })?;
        let artifact = fingerprint_plugin(Path::new(&spec.path)).map_err(|reason| {
            ProbeFailure {
                code: "plugin_probe_incompatible",
                probe_status: "incompatible",
                stage: "fingerprint".to_string(),
                reason: format!("unable to fingerprint VST3 package: {reason}"),
                retryable: true,
                quarantine: false,
            }
            .structured_error(spec, &spec.path, "unavailable")
        })?;
        let cache_key = ProbeCacheKey {
            path_key: artifact.path_key.clone(),
            fingerprint: artifact.fingerprint.clone(),
            sample_rate_bits: spec.sample_rate.to_bits(),
            block_size: spec.block_size,
            inputs: spec.inputs,
            outputs: spec.outputs,
        };

        {
            let mut runtime = self
                .shared
                .runtime
                .lock()
                .map_err(|error| error.to_string())?;
            if runtime.successes.contains(&cache_key) {
                return Ok(());
            }
            if let Some(record) = runtime.quarantine.get(&artifact.path_key).cloned() {
                if record.manual || record.fingerprint == artifact.fingerprint {
                    let failure = ProbeFailure {
                        code: "plugin_quarantined",
                        probe_status: "quarantined",
                        stage: record.stage,
                        reason: record.reason,
                        retryable: true,
                        quarantine: false,
                    };
                    return Err(failure.structured_error(
                        spec,
                        &artifact.display_path,
                        &artifact.fingerprint,
                    ));
                }
                runtime.quarantine.remove(&artifact.path_key);
                if let Err(error) = persist_runtime(&self.shared, &runtime) {
                    eprintln!("failed to persist stale plug-in quarantine removal: {error}");
                }
            }
        }

        let child_spec = PluginProbeSpec {
            path: artifact.display_path.clone(),
            ..spec.clone()
        };
        match run_probe_process(&child_spec, PROBE_TIMEOUT) {
            Ok(()) => {
                // The child inspected the fingerprint captured above. Verify
                // the package did not change while untrusted code was running
                // before granting an in-process success permit.
                let verified = fingerprint_plugin(Path::new(&artifact.display_path)).map_err(
                    |error| {
                        ProbeFailure {
                            code: "plugin_probe_incompatible",
                            probe_status: "stale",
                            stage: "fingerprint".to_string(),
                            reason: format!(
                                "plug-in package changed or became unreadable during preflight: {error}"
                            ),
                            retryable: true,
                            quarantine: false,
                        }
                        .structured_error(
                            spec,
                            &artifact.display_path,
                            &artifact.fingerprint,
                        )
                    },
                )?;
                if verified.path_key != artifact.path_key
                    || verified.fingerprint != artifact.fingerprint
                {
                    let failure = ProbeFailure {
                        code: "plugin_probe_incompatible",
                        probe_status: "stale",
                        stage: "fingerprint".to_string(),
                        reason: "plug-in package changed during preflight; retry the operation"
                            .to_string(),
                        retryable: true,
                        quarantine: false,
                    };
                    return Err(failure.structured_error(
                        spec,
                        &verified.display_path,
                        &verified.fingerprint,
                    ));
                }
                let mut runtime = self
                    .shared
                    .runtime
                    .lock()
                    .map_err(|error| error.to_string())?;
                if runtime.successes.len() >= MAX_SUCCESS_CACHE_ENTRIES {
                    runtime.successes.clear();
                }
                runtime.successes.insert(cache_key);
                Ok(())
            }
            Err(failure) => {
                if failure.quarantine {
                    let record = PluginQuarantineRecord {
                        path: artifact.display_path.clone(),
                        fingerprint: artifact.fingerprint.clone(),
                        probe_status: failure.probe_status.to_string(),
                        stage: failure.stage.clone(),
                        reason: failure.reason.clone(),
                        updated_at_ms: unix_timestamp_ms(),
                        manual: false,
                    };
                    let mut runtime = self
                        .shared
                        .runtime
                        .lock()
                        .map_err(|error| error.to_string())?;
                    runtime.quarantine.insert(artifact.path_key, record);
                    // A storage failure must not erase the actionable native
                    // timeout/crash/incompatibility which caused quarantine.
                    if let Err(error) = persist_runtime(&self.shared, &runtime) {
                        eprintln!("failed to persist plug-in quarantine: {error}");
                    }
                }
                Err(failure.structured_error(spec, &artifact.display_path, &artifact.fingerprint))
            }
        }
    }

    pub fn list_quarantine(&self) -> Result<Vec<PluginQuarantineRecord>, String> {
        let _serial = self
            .shared
            .serial_gate
            .lock()
            .map_err(|error| error.to_string())?;
        // Auto quarantine is bound to the package fingerprint. Prune changed
        // packages before reporting the list so a scanner cannot permanently
        // hide an upgraded plug-in. Manual disables intentionally survive an
        // upgrade until the user clears them.
        let automatic = {
            let runtime = self
                .shared
                .runtime
                .lock()
                .map_err(|error| error.to_string())?;
            runtime
                .quarantine
                .iter()
                .filter(|(_, record)| !record.manual)
                .map(|(key, record)| (key.clone(), record.clone()))
                .collect::<Vec<_>>()
        };
        let stale_keys = automatic
            .into_iter()
            .filter_map(|(key, record)| {
                fingerprint_plugin(Path::new(&record.path))
                    .ok()
                    .filter(|artifact| artifact.fingerprint != record.fingerprint)
                    .map(|_| key)
            })
            .collect::<Vec<_>>();
        let mut runtime = self
            .shared
            .runtime
            .lock()
            .map_err(|error| error.to_string())?;
        if !stale_keys.is_empty() {
            for key in stale_keys {
                if runtime
                    .quarantine
                    .get(&key)
                    .is_some_and(|record| !record.manual)
                {
                    runtime.quarantine.remove(&key);
                }
            }
            persist_runtime(&self.shared, &runtime)?;
        }
        let mut records = runtime.quarantine.values().cloned().collect::<Vec<_>>();
        records.sort_by_cached_key(|record| record.path.to_lowercase());
        Ok(records)
    }

    pub fn set_manual_quarantine(&self, path: String) -> Result<(), String> {
        let _serial = self
            .shared
            .serial_gate
            .lock()
            .map_err(|error| error.to_string())?;
        validate_path_text(&path)?;
        let artifact = fingerprint_plugin(Path::new(&path)).unwrap_or_else(|_| FingerprintedPath {
            display_path: path.clone(),
            path_key: path_key(&path),
            fingerprint: "unavailable".to_string(),
        });
        let mut runtime = self
            .shared
            .runtime
            .lock()
            .map_err(|error| error.to_string())?;
        runtime
            .successes
            .retain(|entry| entry.path_key != artifact.path_key);
        runtime.quarantine.insert(
            artifact.path_key,
            PluginQuarantineRecord {
                path: artifact.display_path,
                fingerprint: artifact.fingerprint,
                probe_status: "manual".to_string(),
                stage: "manual".to_string(),
                reason: "disabled by user".to_string(),
                updated_at_ms: unix_timestamp_ms(),
                manual: true,
            },
        );
        persist_runtime(&self.shared, &runtime)
    }

    pub fn clear_quarantine(&self, path: String) -> Result<(), String> {
        let _serial = self
            .shared
            .serial_gate
            .lock()
            .map_err(|error| error.to_string())?;
        validate_path_text(&path)?;
        let key = canonical_display_path(Path::new(&path))
            .map(|value| path_key(&value))
            .unwrap_or_else(|_| path_key(&path));
        let mut runtime = self
            .shared
            .runtime
            .lock()
            .map_err(|error| error.to_string())?;
        runtime.successes.retain(|entry| entry.path_key != key);
        runtime.quarantine.remove(&key);
        persist_runtime(&self.shared, &runtime)
    }
}

pub fn quarantine_path(app_local_data_dir: &Path) -> PathBuf {
    app_local_data_dir.join("plugin-quarantine.json")
}

pub fn required_graph_probes(
    request: &ApplyAudioSessionRequest,
    previous_graph: Option<&Value>,
    preserve_plugin_instances: bool,
    capabilities: Option<&DeviceCapabilities>,
) -> Result<Vec<PluginProbeSpec>, String> {
    let nodes = request
        .graph
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| "routing graph nodes must be an array".to_string())?;
    let previous = previous_graph
        .and_then(|graph| graph.get("nodes"))
        .and_then(Value::as_array)
        .map(|nodes| {
            nodes
                .iter()
                .filter_map(|node| {
                    let id = node.get("id")?.as_str()?;
                    (node.get("type").and_then(Value::as_str) == Some("plugin"))
                        .then_some((id.to_string(), node))
                })
                .collect::<HashMap<_, _>>()
        })
        .unwrap_or_default();
    let sample_rate = request
        .device
        .sample_rate_hz
        .or_else(|| capabilities.and_then(|value| value.default_sample_rate_hz))
        .unwrap_or(48_000) as f64;
    let block_size = request
        .device
        .buffer_size_samples
        .or_else(|| capabilities.and_then(|value| value.default_buffer_size_samples))
        .unwrap_or(512) as i32;
    let mut specs = Vec::new();

    for node in nodes {
        if node.get("type").and_then(Value::as_str) != Some("plugin") {
            continue;
        }
        let id = node
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "plugin node is missing its id".to_string())?;
        let path = node
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("plugin node {id} is missing its path"))?;
        let inputs = node.get("num_inputs").and_then(Value::as_i64).unwrap_or(2) as i32;
        let outputs = node.get("num_outputs").and_then(Value::as_i64).unwrap_or(2) as i32;
        let reusable = previous.get(id).is_some_and(|old| {
            old.get("path").and_then(Value::as_str) == Some(path)
                && old.get("num_inputs").and_then(Value::as_i64).unwrap_or(2) as i32 == inputs
                && old.get("num_outputs").and_then(Value::as_i64).unwrap_or(2) as i32 == outputs
                && preserve_plugin_instances
        });
        if !reusable {
            specs.push(PluginProbeSpec {
                node_id: id.to_string(),
                path: path.to_string(),
                sample_rate,
                block_size,
                inputs,
                outputs,
            });
        }
    }
    Ok(specs)
}

pub fn probe_spec_for_node(
    request: &ApplyAudioSessionRequest,
    node_id: &str,
    capabilities: Option<&DeviceCapabilities>,
) -> Result<PluginProbeSpec, String> {
    required_graph_probes(request, None, true, capabilities)?
        .into_iter()
        .find(|spec| spec.node_id == node_id)
        .ok_or_else(|| "plugin node is not present in the committed session".to_string())
}

/// Called at the very start of `src-rune/main.rs`, before the app itself starts.
pub fn maybe_run_child(args: impl IntoIterator<Item = OsString>) -> Option<i32> {
    let args = args.into_iter().collect::<Vec<_>>();
    if args.first().and_then(|value| value.to_str()) != Some(CHILD_ARG) {
        return None;
    }
    Some(run_child_args(&args[1..]))
}

fn run_child_args(args: &[OsString]) -> i32 {
    if args.len() != 8 {
        return CHILD_EXIT_INVALID_ARGS;
    }
    let Some(path) = args[0].to_str() else {
        return CHILD_EXIT_INVALID_ARGS;
    };
    let Ok(sample_rate) = args[1].to_string_lossy().parse::<f64>() else {
        return CHILD_EXIT_INVALID_ARGS;
    };
    let Ok(block_size) = args[2].to_string_lossy().parse::<i32>() else {
        return CHILD_EXIT_INVALID_ARGS;
    };
    let Ok(inputs) = args[3].to_string_lossy().parse::<i32>() else {
        return CHILD_EXIT_INVALID_ARGS;
    };
    let Ok(outputs) = args[4].to_string_lossy().parse::<i32>() else {
        return CHILD_EXIT_INVALID_ARGS;
    };
    let result_path = PathBuf::from(&args[5]);
    let go_path = PathBuf::from(&args[6]);
    let progress_path = PathBuf::from(&args[7]);

    let deadline = Instant::now() + CHILD_START_TIMEOUT;
    while !go_path.is_file() {
        if Instant::now() >= deadline {
            return CHILD_EXIT_START_TIMEOUT;
        }
        thread::sleep(POLL_INTERVAL);
    }

    let response = call_native_probe(
        path,
        sample_rate,
        block_size,
        inputs,
        outputs,
        &progress_path,
    );
    let raw = match serde_json::to_vec(&response) {
        Ok(raw) => raw,
        Err(_) => return CHILD_EXIT_SERIALIZE_FAILED,
    };
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(result_path)
        .and_then(|mut file| file.write_all(&raw))
    {
        Ok(()) => 0,
        Err(_) => CHILD_EXIT_RESULT_WRITE_FAILED,
    }
}

fn call_native_probe(
    path: &str,
    sample_rate: f64,
    block_size: i32,
    inputs: i32,
    outputs: i32,
    progress_path: &Path,
) -> ChildProbeResponse {
    let Ok(path) = CString::new(path) else {
        return ChildProbeResponse {
            success: false,
            code: "probe_invalid_argument".to_string(),
            message: "plugin path contains an embedded NUL".to_string(),
        };
    };
    let mut code = [0 as c_char; CODE_BUFFER_BYTES];
    let mut message = [0 as c_char; MESSAGE_BUFFER_BYTES];
    let progress_sink = ProbeProgressSink {
        path: progress_path.to_path_buf(),
    };
    let result = unsafe {
        patchtray_probe_vst3(
            path.as_ptr(),
            sample_rate,
            block_size,
            inputs,
            outputs,
            Some(record_probe_progress),
            std::ptr::addr_of!(progress_sink).cast_mut().cast(),
            code.as_mut_ptr(),
            code.len(),
            message.as_mut_ptr(),
            message.len(),
        )
    };
    ChildProbeResponse {
        success: result == 1,
        code: c_buffer_string(&code, "probe_internal_error"),
        message: c_buffer_string(&message, "native plug-in probe returned no detail"),
    }
}

struct ProbeProgressSink {
    path: PathBuf,
}

/// Native code only supplies PatchTray-owned stage literals, but keep the FFI
/// callback defensive: copy no more than a tiny fixed bound, accept only the
/// stable lifecycle vocabulary, and never unwind into C++.
unsafe extern "C" fn record_probe_progress(stage: *const c_char, context: *mut c_void) {
    let _ = std::panic::catch_unwind(|| {
        if stage.is_null() || context.is_null() {
            return;
        }
        let mut bytes = Vec::with_capacity(MAX_PROGRESS_STAGE_BYTES);
        for index in 0..MAX_PROGRESS_STAGE_BYTES {
            let byte = unsafe { *stage.add(index) } as u8;
            if byte == 0 {
                break;
            }
            bytes.push(byte);
        }
        let Ok(stage) = std::str::from_utf8(&bytes) else {
            return;
        };
        if !is_lifecycle_stage(stage) {
            return;
        }
        let sink = unsafe { &*(context.cast::<ProbeProgressSink>()) };
        let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&sink.path)
        else {
            return;
        };
        // Six fixed lifecycle entries keep this intrinsically bounded. A
        // newline-delimited append journal preserves the preceding stage even
        // if vendor code faults immediately after the next transition.
        let _ = file.write_all(stage.as_bytes());
        let _ = file.write_all(b"\n");
        let _ = file.flush();
    });
}

fn is_lifecycle_stage(stage: &str) -> bool {
    matches!(
        stage,
        "initialization" | "discovery" | "instantiation" | "capabilities" | "prepare" | "cleanup"
    )
}

fn last_probe_stage(progress_path: &Path) -> Option<&'static str> {
    let metadata = fs::metadata(progress_path).ok()?;
    if metadata.len() == 0 || metadata.len() > MAX_PROGRESS_BYTES {
        return None;
    }
    let raw = fs::read(progress_path).ok()?;
    std::str::from_utf8(&raw)
        .ok()?
        .lines()
        .rev()
        .find_map(|stage| match stage.trim() {
            "initialization" => Some("initialization"),
            "discovery" => Some("discovery"),
            "instantiation" => Some("instantiation"),
            "capabilities" => Some("capabilities"),
            "prepare" => Some("prepare"),
            "cleanup" => Some("cleanup"),
            _ => None,
        })
}

fn c_buffer_string(buffer: &[c_char], fallback: &str) -> String {
    // Do not trust even the native failure path to have written its promised
    // NUL terminator; stay within the fixed Rust-owned buffer regardless.
    let bytes = buffer
        .iter()
        .copied()
        .map(|byte| byte as u8)
        .take_while(|byte| *byte != 0)
        .collect::<Vec<_>>();
    let value = String::from_utf8_lossy(&bytes).trim().to_string();
    if value.is_empty() {
        fallback.to_string()
    } else {
        value
    }
}

fn run_probe_process(spec: &PluginProbeSpec, timeout: Duration) -> Result<(), ProbeFailure> {
    let temp = tempfile::tempdir().map_err(internal_probe_failure)?;
    let result_path = temp.path().join("result.json");
    let go_path = temp.path().join("go");
    let progress_path = temp.path().join("progress.log");
    let executable = std::env::current_exe().map_err(internal_probe_failure)?;
    // Cargo's unit test runner replaces main(), so a re-exec would parse
    // the private probe arguments as test filters. Use the matching app
    // built by the session test. No executable override in application builds.
    #[cfg(test)]
    let executable = std::env::var_os("PATCHTRAY_TEST_PROBE_EXE")
        .map(PathBuf::from)
        .unwrap_or(executable);
    let mut command = Command::new(executable);
    command
        .arg(CHILD_ARG)
        .arg(&spec.path)
        .arg(spec.sample_rate.to_string())
        .arg(spec.block_size.to_string())
        .arg(spec.inputs.to_string())
        .arg(spec.outputs.to_string())
        .arg(&result_path)
        .arg(&go_path)
        .arg(&progress_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(internal_probe_failure)?;
    #[cfg(windows)]
    let job = match ProbeJob::assign(&child) {
        Ok(job) => Some(job),
        Err(error) => {
            // Never execute vendor code when descendant containment could not
            // be established. The child is still waiting on the go-file, so
            // terminating it here cannot interrupt plug-in cleanup.
            terminate_and_reap(&mut child, None);
            return Err(internal_probe_failure(format!(
                "failed to contain plug-in probe in a Windows job: {error}"
            )));
        }
    };
    fs::write(&go_path, b"go").map_err(|error| {
        terminate_and_reap(&mut child, {
            #[cfg(windows)]
            {
                job.as_ref()
            }
            #[cfg(not(windows))]
            {
                None
            }
        });
        internal_probe_failure(error)
    })?;

    let deadline = Instant::now() + timeout;
    let exit = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(POLL_INTERVAL),
            Ok(None) => {
                terminate_and_reap(&mut child, {
                    #[cfg(windows)]
                    {
                        job.as_ref()
                    }
                    #[cfg(not(windows))]
                    {
                        None
                    }
                });
                return Err(timeout_probe_failure(
                    spec,
                    last_probe_stage(&progress_path),
                ));
            }
            Err(error) => {
                terminate_and_reap(&mut child, {
                    #[cfg(windows)]
                    {
                        job.as_ref()
                    }
                    #[cfg(not(windows))]
                    {
                        None
                    }
                });
                return Err(internal_probe_failure(error));
            }
        }
    };

    if !exit.success() {
        #[cfg(windows)]
        if let Some(job) = job.as_ref() {
            let _ = job.terminate();
        }
        return Err(child_exit_failure(
            spec,
            exit.code(),
            last_probe_stage(&progress_path),
        ));
    }
    let result_size = fs::metadata(&result_path)
        .map(|metadata| metadata.len())
        .map_err(|_| ProbeFailure {
            code: "plugin_probe_crash",
            probe_status: "crash",
            stage: "process".to_string(),
            reason: format!("{} exited without a VST3 probe result", spec.path),
            retryable: true,
            quarantine: false,
        })?;
    if result_size > MAX_RESULT_BYTES {
        return Err(ProbeFailure {
            code: "plugin_probe_crash",
            probe_status: "crash",
            stage: "protocol".to_string(),
            reason: format!("{} returned an oversized VST3 probe result", spec.path),
            retryable: true,
            quarantine: false,
        });
    }
    let raw = fs::read(&result_path).map_err(|_| ProbeFailure {
        code: "plugin_probe_crash",
        probe_status: "crash",
        stage: "process".to_string(),
        reason: format!("{} exited without a VST3 probe result", spec.path),
        retryable: true,
        quarantine: false,
    })?;
    let response: ChildProbeResponse = serde_json::from_slice(&raw).map_err(|_| ProbeFailure {
        code: "plugin_probe_crash",
        probe_status: "crash",
        stage: "protocol".to_string(),
        reason: format!("{} returned an invalid VST3 probe result", spec.path),
        retryable: true,
        quarantine: false,
    })?;
    if response.success {
        #[cfg(windows)]
        if let Some(job) = job.as_ref() {
            // KILL_ON_JOB_CLOSE protects against PatchTray itself exiting
            // while vendor code is hung. Disarm it only after a complete,
            // valid success so legitimate licensing helpers may survive the
            // short-lived probe host.
            job.disarm().map_err(internal_probe_failure)?;
        }
        return Ok(());
    }
    Err(ProbeFailure {
        code: "plugin_probe_incompatible",
        probe_status: "incompatible",
        stage: stage_for_native_code(&response.code).to_string(),
        reason: response.message,
        retryable: true,
        quarantine: true,
    })
}

#[cfg(feature = "plugin-probe-diagnostic")]
pub fn run_diagnostic_cli(args: impl IntoIterator<Item = OsString>) -> i32 {
    let args = args.into_iter().collect::<Vec<_>>();
    let usage = "usage: plugin-probe-diagnostic <path> <sample-rate-hz> <block-size> <inputs> <outputs> <timeout-ms>";
    if args.len() != 6 {
        eprintln!("{usage}");
        return CHILD_EXIT_INVALID_ARGS;
    }
    let Some(path) = args[0].to_str().map(str::to_string) else {
        eprintln!("plugin path must be valid UTF-8\n{usage}");
        return CHILD_EXIT_INVALID_ARGS;
    };
    let parsed = (
        args[1].to_string_lossy().parse::<f64>(),
        args[2].to_string_lossy().parse::<i32>(),
        args[3].to_string_lossy().parse::<i32>(),
        args[4].to_string_lossy().parse::<i32>(),
        args[5].to_string_lossy().parse::<u64>(),
    );
    let (Ok(sample_rate), Ok(block_size), Ok(inputs), Ok(outputs), Ok(timeout_ms)) = parsed else {
        eprintln!("numeric probe arguments are invalid\n{usage}");
        return CHILD_EXIT_INVALID_ARGS;
    };
    if !(1..=300_000).contains(&timeout_ms) {
        eprintln!("timeout-ms must be between 1 and 300000\n{usage}");
        return CHILD_EXIT_INVALID_ARGS;
    }
    let spec = PluginProbeSpec {
        node_id: "diagnostic".to_string(),
        path,
        sample_rate,
        block_size,
        inputs,
        outputs,
    };
    if let Err(message) = validate_spec(&spec) {
        println!(
            "{}",
            serde_json::json!({
                "success": false,
                "code": "plugin_probe_incompatible",
                "probe_status": "incompatible",
                "stage": "validation",
                "message": message,
                "path": spec.path,
                "profile": {
                    "sample_rate_hz": spec.sample_rate,
                    "block_size_samples": spec.block_size,
                    "inputs": spec.inputs,
                    "outputs": spec.outputs,
                },
                "timeout_ms": timeout_ms,
            })
        );
        return 1;
    }
    let started = Instant::now();
    match run_probe_process(&spec, Duration::from_millis(timeout_ms)) {
        Ok(()) => {
            println!(
                "{}",
                serde_json::json!({
                    "success": true,
                    "code": "ok",
                    "probe_status": "compatible",
                    "stage": "cleanup",
                    "message": "VST3 probe succeeded",
                    "path": spec.path,
                    "profile": {
                        "sample_rate_hz": spec.sample_rate,
                        "block_size_samples": spec.block_size,
                        "inputs": spec.inputs,
                        "outputs": spec.outputs,
                    },
                    "timeout_ms": timeout_ms,
                    "elapsed_ms": started.elapsed().as_millis(),
                })
            );
            0
        }
        Err(failure) => {
            println!(
                "{}",
                serde_json::json!({
                    "success": false,
                    "code": failure.code,
                    "probe_status": failure.probe_status,
                    "stage": failure.stage,
                    "message": failure.reason,
                    "path": spec.path,
                    "profile": {
                        "sample_rate_hz": spec.sample_rate,
                        "block_size_samples": spec.block_size,
                        "inputs": spec.inputs,
                        "outputs": spec.outputs,
                    },
                    "timeout_ms": timeout_ms,
                    "elapsed_ms": started.elapsed().as_millis(),
                    "quarantined": false,
                })
            );
            1
        }
    }
}

fn stage_for_native_code(code: &str) -> &'static str {
    match code {
        "probe_invalid_argument" => "validation",
        "probe_initialization_failed" => "initialization",
        "probe_discovery_failed" | "probe_plugin_not_found" => "discovery",
        "probe_instantiation_failed" => "instantiation",
        "probe_capability_query_failed" => "capabilities",
        "probe_prepare_failed" => "prepare",
        "probe_cleanup_failed" => "cleanup",
        _ => "internal",
    }
}

/// Classify the private child's reserved host/protocol exits separately from
/// abnormal termination. Only the latter is evidence that vendor code crashed
/// and therefore eligible for persistent quarantine.
fn profile_summary(spec: &PluginProbeSpec) -> String {
    format!(
        "{} Hz, {} samples, {} in/{} out",
        spec.sample_rate, spec.block_size, spec.inputs, spec.outputs
    )
}

fn timeout_probe_failure(spec: &PluginProbeSpec, last_stage: Option<&'static str>) -> ProbeFailure {
    let stage = last_stage.unwrap_or("probe");
    ProbeFailure {
        code: "plugin_probe_timeout",
        probe_status: "timeout",
        stage: stage.to_string(),
        reason: format!(
            "{} timed out during VST3 {} ({})",
            spec.path,
            stage,
            profile_summary(spec)
        ),
        retryable: true,
        quarantine: true,
    }
}

fn child_exit_failure(
    spec: &PluginProbeSpec,
    exit_code: Option<i32>,
    last_stage: Option<&'static str>,
) -> ProbeFailure {
    let (probe_status, default_stage, detail, quarantine) = match exit_code {
        Some(CHILD_EXIT_INVALID_ARGS) => (
            "protocol_error",
            "protocol",
            "rejected the private probe launch arguments",
            false,
        ),
        Some(CHILD_EXIT_START_TIMEOUT) => (
            "host_error",
            "host",
            "did not receive the contained-start signal before its deadline",
            false,
        ),
        Some(CHILD_EXIT_SERIALIZE_FAILED) => (
            "protocol_error",
            "protocol",
            "could not serialize the native probe result",
            false,
        ),
        Some(CHILD_EXIT_RESULT_WRITE_FAILED) => (
            "protocol_error",
            "protocol",
            "could not publish the native probe result",
            false,
        ),
        _ => (
            "crash",
            "process",
            "crashed or exited abnormally during VST3 preflight",
            true,
        ),
    };
    let stage = if quarantine {
        last_stage.unwrap_or(default_stage)
    } else {
        default_stage
    };
    ProbeFailure {
        code: "plugin_probe_crash",
        probe_status,
        stage: stage.to_string(),
        reason: format!("{} {} ({})", spec.path, detail, profile_summary(spec)),
        retryable: true,
        quarantine,
    }
}

fn internal_probe_failure(error: impl std::fmt::Display) -> ProbeFailure {
    ProbeFailure {
        code: "plugin_probe_crash",
        probe_status: "crash",
        stage: "host".to_string(),
        reason: format!("VST3 probe host failed: {error}"),
        retryable: true,
        quarantine: false,
    }
}

#[cfg(windows)]
struct ProbeJob(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl ProbeJob {
    fn assign(child: &Child) -> windows::core::Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        let job = unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null())? };
        let guard = Self(job);
        guard.set_kill_on_close(true)?;
        let process = HANDLE(child.as_raw_handle());
        unsafe { AssignProcessToJobObject(job, process)? };
        Ok(guard)
    }

    fn disarm(&self) -> windows::core::Result<()> {
        self.set_kill_on_close(false)
    }

    fn set_kill_on_close(&self, enabled: bool) -> windows::core::Result<()> {
        use windows::Win32::System::JobObjects::{
            JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        if enabled {
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        }
        unsafe {
            SetInformationJobObject(
                self.0,
                JobObjectExtendedLimitInformation,
                std::ptr::addr_of!(limits).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        }
    }

    fn terminate(&self) -> bool {
        unsafe { windows::Win32::System::JobObjects::TerminateJobObject(self.0, 0xE000_0001) }
            .is_ok()
    }
}

#[cfg(windows)]
impl Drop for ProbeJob {
    fn drop(&mut self) {
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
    }
}

#[cfg(windows)]
fn terminate_and_reap(child: &mut Child, job: Option<&ProbeJob>) {
    let terminated_job = job.is_some_and(ProbeJob::terminate);
    if !terminated_job {
        let _ = child.kill();
    }
    bounded_reap(child);
}

#[cfg(not(windows))]
fn terminate_and_reap(child: &mut Child, _job: Option<&()>) {
    let _ = child.kill();
    bounded_reap(child);
}

fn bounded_reap(child: &mut Child) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) if Instant::now() < deadline => thread::sleep(POLL_INTERVAL),
            Ok(None) => {
                eprintln!("plug-in probe process did not reap within the shutdown deadline");
                return;
            }
        }
    }
}

struct FingerprintedPath {
    display_path: String,
    path_key: String,
    fingerprint: String,
}

fn validate_spec(spec: &PluginProbeSpec) -> Result<(), String> {
    validate_path_text(&spec.path)?;
    if !spec.sample_rate.is_finite() || !(8_000.0..=768_000.0).contains(&spec.sample_rate) {
        return Err("plugin probe sample rate is out of range".to_string());
    }
    if !(1..=65_536).contains(&spec.block_size) {
        return Err("plugin probe block size is out of range".to_string());
    }
    if !(0..=256).contains(&spec.inputs) || !(0..=256).contains(&spec.outputs) {
        return Err("plugin probe channel count is out of range".to_string());
    }
    Ok(())
}

fn validate_path_text(path: &str) -> Result<(), String> {
    if path.trim().is_empty() || path.len() > MAX_PLUGIN_PATH_BYTES {
        return Err("plugin path is empty or exceeds 4096 UTF-8 bytes".to_string());
    }
    if path.chars().any(char::is_control) {
        return Err("plugin path contains a control character".to_string());
    }
    if !Path::new(path)
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("vst3"))
    {
        return Err("plugin path must identify a .vst3 package".to_string());
    }
    Ok(())
}

fn canonical_display_path(path: &Path) -> Result<String, String> {
    let canonical = fs::canonicalize(path).map_err(|error| error.to_string())?;
    let value = canonical.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        if let Some(rest) = value.strip_prefix(r"\\?\UNC\") {
            return Ok(format!(r"\\{rest}"));
        }
        if let Some(rest) = value.strip_prefix(r"\\?\") {
            return Ok(rest.to_string());
        }
    }
    Ok(value)
}

fn path_key(path: &str) -> String {
    #[cfg(windows)]
    {
        path.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        path.to_string()
    }
}

fn fingerprint_plugin(path: &Path) -> Result<FingerprintedPath, String> {
    let display_path = canonical_display_path(path)?;
    let canonical = fs::canonicalize(path).map_err(|error| error.to_string())?;
    let metadata = fs::metadata(&canonical).map_err(|error| error.to_string())?;
    let mut hasher = Sha256::new();
    hasher.update(b"patchtray-vst3-fingerprint-v1\0");
    if metadata.is_file() {
        hash_file(&canonical, &canonical, &mut hasher, true)?;
        hash_flat_companions(&canonical, &mut hasher)?;
    } else if metadata.is_dir() {
        hash_bundle(&canonical, &mut hasher)?;
    } else {
        return Err("plugin path is not a file or directory".to_string());
    }
    Ok(FingerprintedPath {
        path_key: path_key(&display_path),
        display_path,
        fingerprint: format!("sha256:{:x}", hasher.finalize()),
    })
}

fn hash_flat_companions(plugin: &Path, hasher: &mut Sha256) -> Result<(), String> {
    let Some(parent) = plugin.parent() else {
        return Ok(());
    };
    let stem = plugin
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("");
    let mut files = fs::read_dir(parent)
        .map_err(|error| error.to_string())?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path != plugin && path.is_file())
        .filter(|path| {
            path.file_stem()
                .and_then(|value| value.to_str())
                .is_some_and(|value| value.eq_ignore_ascii_case(stem))
        })
        .collect::<Vec<_>>();
    files.sort_by_key(|path| path.to_string_lossy().to_lowercase());
    for path in files.into_iter().take(32) {
        hash_file(parent, &path, hasher, true)?;
    }
    Ok(())
}

fn hash_bundle(root: &Path, hasher: &mut Sha256) -> Result<(), String> {
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut files = Vec::new();
    while let Some((directory, depth)) = stack.pop() {
        if depth > 16 {
            return Err("plugin bundle nesting exceeds fingerprint limit".to_string());
        }
        for entry in fs::read_dir(&directory)
            .map_err(|error| error.to_string())?
            .flatten()
        {
            let path = entry.path();
            let kind = entry.file_type().map_err(|error| error.to_string())?;
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                stack.push((path, depth + 1));
            } else if kind.is_file() {
                files.push(path);
                if files.len() > MAX_FINGERPRINT_FILES {
                    return Err("plugin bundle contains too many files to fingerprint".to_string());
                }
            }
        }
    }
    files.sort_by_key(|path| {
        path.strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .to_lowercase()
    });
    let mut content_bytes = 0u64;
    for path in files {
        let metadata = fs::metadata(&path).map_err(|error| error.to_string())?;
        let executable = path
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|value| {
                matches!(value.to_ascii_lowercase().as_str(), "vst3" | "dll" | "bin")
            });
        let include_content = executable
            && content_bytes.saturating_add(metadata.len()) <= MAX_FINGERPRINT_CONTENT_BYTES;
        if include_content {
            content_bytes += metadata.len();
        }
        hash_file(root, &path, hasher, include_content)?;
    }
    Ok(())
}

fn hash_file(root: &Path, path: &Path, hasher: &mut Sha256, content: bool) -> Result<(), String> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    let relative = path.strip_prefix(root).unwrap_or(path).to_string_lossy();
    hasher.update(relative.as_bytes());
    hasher.update([0]);
    hasher.update(metadata.len().to_le_bytes());
    let modified = metadata
        .modified()
        .ok()
        .and_then(|value| value.duration_since(UNIX_EPOCH).ok())
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    hasher.update(modified.to_le_bytes());
    if content {
        let mut file = File::open(path).map_err(|error| error.to_string())?;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let read = file.read(&mut buffer).map_err(|error| error.to_string())?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
    }
    Ok(())
}

fn load_quarantine(path: &Path) -> Result<Vec<PluginQuarantineRecord>, String> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.len() > MAX_QUARANTINE_FILE_BYTES => {
            return Err("plugin quarantine file exceeds the 4 MiB limit".to_string());
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    }
    let raw = match fs::read(path) {
        Ok(raw) => raw,
        Err(error) => return Err(error.to_string()),
    };
    let file: QuarantineFile = serde_json::from_slice(&raw).map_err(|error| error.to_string())?;
    if file.schema_version != QUARANTINE_SCHEMA_VERSION {
        return Ok(Vec::new());
    }
    Ok(file
        .entries
        .into_iter()
        .take(MAX_QUARANTINE_ENTRIES)
        .collect())
}

fn persist_runtime(shared: &ProbeShared, runtime: &ProbeRuntime) -> Result<(), String> {
    if shared.quarantine_path.as_os_str().is_empty() {
        return Ok(());
    }
    let parent = shared
        .quarantine_path
        .parent()
        .ok_or("plugin quarantine path has no parent directory")?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let mut entries = runtime.quarantine.values().cloned().collect::<Vec<_>>();
    entries.sort_by_key(|record| std::cmp::Reverse(record.updated_at_ms));
    entries.truncate(MAX_QUARANTINE_ENTRIES);
    let document = QuarantineFile {
        schema_version: QUARANTINE_SCHEMA_VERSION,
        entries,
    };
    let mut temporary =
        tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    serde_json::to_writer_pretty(&mut temporary, &document).map_err(|error| error.to_string())?;
    temporary
        .write_all(b"\n")
        .map_err(|error| error.to_string())?;
    temporary.flush().map_err(|error| error.to_string())?;
    temporary
        .persist(&shared.quarantine_path)
        .map_err(|error| error.error.to_string())?;
    Ok(())
}

fn unix_timestamp_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_config::{AudioDeviceConfig, DeviceBackend, VmObservability};

    fn request(graph: Value) -> ApplyAudioSessionRequest {
        ApplyAudioSessionRequest {
            device: AudioDeviceConfig {
                backend: DeviceBackend::Asio,
                juce_type_name: "ASIO".to_string(),
                display_name: "Test".to_string(),
                input_endpoint_id: None,
                output_endpoint_id: None,
                container_id: None,
                input_endpoint_name: None,
                output_endpoint_name: None,
                sample_rate_hz: Some(48_000),
                buffer_size_samples: Some(256),
                auto_reconnect: true,
                last_layout_fingerprint: None,
                latency_profile: None,
            },
            capability_revision: None,
            graph,
        }
    }

    fn fixture_spec() -> PluginProbeSpec {
        PluginProbeSpec {
            node_id: "plugin-1".to_string(),
            path: "C:/Fixture.vst3".to_string(),
            sample_rate: 48_000.0,
            block_size: 128,
            inputs: 2,
            outputs: 2,
        }
    }

    #[test]
    fn graph_plan_skips_a_reusable_handle_but_probes_replacement_state() {
        let old = serde_json::json!({"nodes":[
            {"id":"p","type":"plugin","path":"C:/x/Test.vst3","num_inputs":2,"num_outputs":2}
        ],"connections":[]});
        let next = request(serde_json::json!({"nodes":[
            {"id":"p","type":"plugin","path":"C:/x/Test.vst3","num_inputs":2,"num_outputs":2,"state":"AA=="}
        ],"connections":[]}));
        assert!(required_graph_probes(&next, Some(&old), true, None)
            .unwrap()
            .is_empty());
        assert_eq!(
            required_graph_probes(&next, Some(&old), false, None)
                .unwrap()
                .len(),
            1
        );

        // A document loaded without a state blob still requests a fresh
        // instance. Live edits of that document can reuse it afterwards.
        let empty_state = request(serde_json::json!({"nodes":[
            {"id":"p","type":"plugin","path":"C:/x/Test.vst3","num_inputs":2,"num_outputs":2,"state":""}
        ],"connections":[]}));
        assert_eq!(
            required_graph_probes(&empty_state, Some(&old), false, None)
                .unwrap()
                .len(),
            1
        );
        assert!(required_graph_probes(&empty_state, Some(&old), true, None)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn device_default_profile_uses_probed_capability_defaults() {
        let mut request = request(serde_json::json!({"nodes":[
            {"id":"p","type":"plugin","path":"C:/x/Test.vst3","num_inputs":1,"num_outputs":2}
        ],"connections":[]}));
        request.device.sample_rate_hz = None;
        request.device.buffer_size_samples = None;
        let capabilities = DeviceCapabilities {
            catalog_id: "fixture".to_string(),
            capability_revision: 1,
            input_channel_names: vec!["In".to_string()],
            output_channel_names: vec!["Out".to_string()],
            sample_rates_hz: vec![44_100],
            buffer_sizes_samples: vec![128],
            default_sample_rate_hz: Some(44_100),
            default_buffer_size_samples: Some(128),
            has_control_panel: false,
            vm_profile: None,
            vm_observability: VmObservability::Unavailable,
            layout_fingerprint: "fixture".to_string(),
        };
        let probes = required_graph_probes(&request, None, true, Some(&capabilities)).unwrap();
        assert_eq!(probes.len(), 1);
        assert_eq!(probes[0].sample_rate, 44_100.0);
        assert_eq!(probes[0].block_size, 128);
    }

    #[test]
    fn bundle_fingerprint_changes_when_an_inner_module_changes() {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("Fixture.vst3");
        let module_dir = bundle.join("Contents").join("x86_64-win");
        fs::create_dir_all(&module_dir).unwrap();
        let module = module_dir.join("Fixture.vst3");
        fs::write(&module, b"one").unwrap();
        let first = fingerprint_plugin(&bundle).unwrap().fingerprint;
        fs::write(&module, b"two-two").unwrap();
        let second = fingerprint_plugin(&bundle).unwrap().fingerprint;
        assert_ne!(first, second);
    }

    #[test]
    fn manual_quarantine_round_trips_and_clear_removes_it() {
        let directory = tempfile::tempdir().unwrap();
        let plugin = directory.path().join("Fixture.vst3");
        fs::write(&plugin, b"fixture").unwrap();
        let store_path = directory.path().join("plugin-quarantine.json");
        let state = PluginProbeState::load(store_path.clone());
        state
            .set_manual_quarantine(plugin.to_string_lossy().to_string())
            .unwrap();
        assert_eq!(state.list_quarantine().unwrap().len(), 1);
        let reloaded = PluginProbeState::load(store_path);
        assert!(reloaded.list_quarantine().unwrap()[0].manual);
        reloaded
            .clear_quarantine(plugin.to_string_lossy().to_string())
            .unwrap();
        assert!(reloaded.list_quarantine().unwrap().is_empty());
    }

    #[test]
    fn changed_package_prunes_automatic_but_not_manual_quarantine() {
        let directory = tempfile::tempdir().unwrap();
        let plugin = directory.path().join("Fixture.vst3");
        fs::write(&plugin, b"first").unwrap();
        let artifact = fingerprint_plugin(&plugin).unwrap();
        let state = PluginProbeState::load(directory.path().join("plugin-quarantine.json"));
        {
            let mut runtime = state.shared.runtime.lock().unwrap();
            runtime.quarantine.insert(
                artifact.path_key.clone(),
                PluginQuarantineRecord {
                    path: artifact.display_path.clone(),
                    fingerprint: artifact.fingerprint,
                    probe_status: "crash".to_string(),
                    stage: "process".to_string(),
                    reason: "fixture crash".to_string(),
                    updated_at_ms: unix_timestamp_ms(),
                    manual: false,
                },
            );
            persist_runtime(&state.shared, &runtime).unwrap();
        }
        fs::write(&plugin, b"replacement-package").unwrap();
        assert!(state.list_quarantine().unwrap().is_empty());

        state
            .set_manual_quarantine(plugin.to_string_lossy().to_string())
            .unwrap();
        fs::write(&plugin, b"another-replacement-package").unwrap();
        assert_eq!(state.list_quarantine().unwrap().len(), 1);
    }

    #[test]
    fn native_codes_map_to_stable_stages() {
        assert_eq!(stage_for_native_code("probe_plugin_not_found"), "discovery");
        assert_eq!(stage_for_native_code("probe_prepare_failed"), "prepare");
        assert_eq!(stage_for_native_code("unknown"), "internal");
    }

    #[test]
    fn progress_journal_reports_last_valid_bounded_lifecycle_stage() {
        let directory = tempfile::tempdir().unwrap();
        let progress_path = directory.path().join("progress.log");
        let sink = ProbeProgressSink {
            path: progress_path.clone(),
        };
        for stage in ["initialization", "discovery", "instantiation"] {
            let stage = CString::new(stage).unwrap();
            unsafe {
                record_probe_progress(stage.as_ptr(), std::ptr::addr_of!(sink).cast_mut().cast());
            }
        }
        assert_eq!(last_probe_stage(&progress_path), Some("instantiation"));

        fs::write(&progress_path, vec![b'x'; MAX_PROGRESS_BYTES as usize + 1]).unwrap();
        assert_eq!(last_probe_stage(&progress_path), None);
    }

    #[test]
    fn timeout_failure_contains_last_stage_and_full_profile() {
        let spec = fixture_spec();
        let failure = timeout_probe_failure(&spec, Some("prepare"));
        assert_eq!(failure.stage, "prepare");
        assert!(failure.reason.contains("VST3 prepare"));
        assert!(failure.reason.contains("48000 Hz, 128 samples, 2 in/2 out"));
        let structured: serde_json::Value =
            serde_json::from_str(&failure.structured_error(&spec, &spec.path, "fingerprint"))
                .unwrap();
        assert_eq!(structured["stage"], "prepare");
        assert_eq!(structured["profile"]["sample_rate_hz"], 48_000.0);
        assert_eq!(structured["profile"]["block_size_samples"], 128);
        assert_eq!(structured["profile"]["inputs"], 2);
        assert_eq!(structured["profile"]["outputs"], 2);
    }

    #[test]
    fn only_plugin_outcomes_are_quarantined() {
        assert!(!internal_probe_failure("job assignment failed").quarantine);
        let protocol = ProbeFailure {
            code: "plugin_probe_crash",
            probe_status: "crash",
            stage: "protocol".to_string(),
            reason: "invalid result".to_string(),
            retryable: true,
            quarantine: false,
        };
        let timeout = ProbeFailure {
            code: "plugin_probe_timeout",
            probe_status: "timeout",
            stage: "probe".to_string(),
            reason: "timed out".to_string(),
            retryable: true,
            quarantine: true,
        };
        let native_incompatible = ProbeFailure {
            code: "plugin_probe_incompatible",
            probe_status: "incompatible",
            stage: "prepare".to_string(),
            reason: "prepare failed".to_string(),
            retryable: true,
            quarantine: true,
        };
        assert!(!protocol.quarantine);
        assert!(timeout.quarantine);
        assert!(native_incompatible.quarantine);
    }

    #[test]
    fn reserved_child_exit_codes_are_transient_host_or_protocol_failures() {
        let spec = fixture_spec();
        for (code, expected_status, expected_stage) in [
            (CHILD_EXIT_INVALID_ARGS, "protocol_error", "protocol"),
            (CHILD_EXIT_START_TIMEOUT, "host_error", "host"),
            (CHILD_EXIT_SERIALIZE_FAILED, "protocol_error", "protocol"),
            (CHILD_EXIT_RESULT_WRITE_FAILED, "protocol_error", "protocol"),
        ] {
            let failure = child_exit_failure(&spec, Some(code), Some("prepare"));
            assert_eq!(failure.probe_status, expected_status);
            assert_eq!(failure.stage, expected_stage);
            assert!(!failure.quarantine, "reserved child exit {code}");
            let structured: serde_json::Value =
                serde_json::from_str(&failure.structured_error(&spec, &spec.path, "fingerprint"))
                    .unwrap();
            assert_eq!(structured["quarantined"], false);
        }

        let crash = child_exit_failure(&spec, Some(123), Some("instantiation"));
        assert!(crash.quarantine);
        assert_eq!(crash.stage, "instantiation");
        assert!(child_exit_failure(&spec, None, None).quarantine);
    }

    #[test]
    fn structured_error_marks_existing_quarantine_as_quarantined() {
        let spec = fixture_spec();
        let failure = ProbeFailure {
            code: "plugin_quarantined",
            probe_status: "quarantined",
            stage: "process".to_string(),
            reason: "already quarantined".to_string(),
            retryable: true,
            quarantine: false,
        };
        let structured: serde_json::Value =
            serde_json::from_str(&failure.structured_error(&spec, &spec.path, "fingerprint"))
                .unwrap();
        assert_eq!(structured["quarantined"], true);
    }
}
