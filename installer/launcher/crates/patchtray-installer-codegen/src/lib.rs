#![deny(unsafe_op_in_unsafe_fn)]

//! Deterministic offline production-policy and error-register code generation library.
//!
//! Validates Phase 0 trust policy, Tauri updater config, and Error register, and emits
//! only the minimal production runtime subset and evidence JSON without staging,
//! infrastructure, or ownership records.

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};

/// Generated code and evidence artifacts for production policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyGenerationResult {
    /// Generated Rust source code for inclusion in the production binary.
    pub rust_code: String,
    /// JSON evidence documenting input file checksums and verified policy parameters.
    pub evidence_json: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Phase0Policy {
    schema_version: u32,
    launcher_v1: LauncherV1Policy,
    endpoints: EndpointsPolicy,
    publisher_policy: PublisherPolicy,
    key_registry: Vec<KeyRegistryEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LauncherV1Policy {
    compiled_minimum_app_version: String,
    minimum_windows: MinimumWindowsPolicy,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MinimumWindowsPolicy {
    architecture: String,
    major: u32,
    minor: u32,
    build: u32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EndpointsPolicy {
    production_download: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublisherPolicy {
    authenticode_trust_action: String,
    durable_identity_eku: String,
    normalized_subject_diagnostic_only: String,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct KeyRegistryEntry {
    purpose: String,
    key_id: String,
    status: String,
    format: String,
    public_key_file: String,
    public_key: String,
}

#[derive(Debug, Deserialize)]
struct TauriConfig {
    plugins: Option<TauriPlugins>,
}

#[derive(Debug, Deserialize)]
struct TauriPlugins {
    updater: Option<TauriUpdater>,
}

#[derive(Debug, Deserialize)]
struct TauriUpdater {
    pubkey: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ErrorRegister {
    schema_version: u32,
    errors: Vec<ErrorRegisterEntry>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ErrorRegisterEntry {
    id: String,
    name: String,
    category: String,
    disposition: String,
    exit_code: Option<i32>,
    description: String,
    recovery_guidance: String,
}

#[derive(Debug, Clone)]
struct ValidatedKey {
    purpose: String,
    key_id: String,
    raw_public_key: [u8; 32],
    public_key_b64: String,
    file_sha256: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PolicyEvidence {
    phase0_policy_sha256: String,
    tauri_conf_sha256: String,
    launcher_version: String,
    compiled_minimum_app_version: String,
    minimum_windows_build: u32,
    target_architecture: String,
    production_manifest_url: String,
    production_signature_url: String,
    recovery_url: String,
    durable_identity_eku: String,
    authenticode_trust_action: String,
    keys: BTreeMap<String, KeyEvidence>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct KeyEvidence {
    key_id: String,
    file_sha256: String,
    raw_key_hex: String,
}

/// Computes lowercase SHA-256 hexadecimal digest for arbitrary byte slices.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let result = hasher.finalize();
    let mut s = String::with_capacity(64);
    for b in result {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Recursively verifies that a JSON string contains no duplicate keys in any object,
/// decoded property names match (e.g. "x" vs "\u0078" and surrogate pairs),
/// nesting depth is bounded, and no trailing content exists.
pub fn validate_no_duplicate_keys(json_str: &str) -> Result<(), String> {
    patchtray_installer_strict_json::validate_no_duplicate_keys(json_str).map_err(|e| e.to_string())
}

fn is_valid_oid(oid: &str) -> bool {
    let parts: Vec<&str> = oid.split('.').collect();
    if parts.len() < 2 {
        return false;
    }
    for part in parts {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        if part.len() > 1 && part.starts_with('0') {
            return false;
        }
    }
    true
}

fn is_valid_semver(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    if parts.len() != 3 {
        return false;
    }
    for part in parts {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        if part.len() > 1 && part.starts_with('0') {
            return false;
        }
    }
    true
}

fn is_valid_url(url: &str) -> bool {
    url.starts_with("https://") && url.len() > 8 && !url.contains(' ') && !url.ends_with('/')
}

fn parse_and_validate_minisign_pubkey(
    encoded_envelope: &str,
    expected_key_id: &str,
) -> Result<[u8; 32], String> {
    let envelope_bytes = BASE64_STANDARD
        .decode(encoded_envelope)
        .map_err(|e| format!("Base64 decoding failed for key envelope: {e}"))?;

    // Canonical base64 check
    let re_encoded = BASE64_STANDARD.encode(&envelope_bytes);
    if re_encoded != encoded_envelope {
        return Err("Outer Base64 encoding is not canonical".to_string());
    }

    let envelope_text = String::from_utf8(envelope_bytes)
        .map_err(|e| format!("Envelope is not valid UTF-8: {e}"))?;

    if envelope_text.contains('\r') {
        return Err("Key envelope contains carriage returns (CRLF); exact LF required".to_string());
    }
    if !envelope_text.ends_with('\n') {
        return Err("Key envelope must end with a trailing LF".to_string());
    }

    let lines: Vec<&str> = envelope_text.split('\n').collect();
    if lines.len() != 3 || !lines[2].is_empty() {
        return Err(format!(
            "Key envelope must contain exactly 2 lines followed by a trailing LF, got {} lines",
            lines.len() - 1
        ));
    }

    let expected_comment = format!("untrusted comment: minisign public key: {expected_key_id}");
    if lines[0] != expected_comment {
        return Err(format!(
            "Comment header '{}' does not match expected '{}'",
            lines[0], expected_comment
        ));
    }

    let blob_bytes = BASE64_STANDARD
        .decode(lines[1])
        .map_err(|e| format!("Base64 decoding failed for key blob: {e}"))?;

    if blob_bytes.len() != 42 {
        return Err(format!(
            "Key blob length must be 42 bytes, got {}",
            blob_bytes.len()
        ));
    }

    if blob_bytes[0] != 0x45 || blob_bytes[1] != 0x64 {
        return Err(format!(
            "Key blob algorithm identifier mismatch: expected [0x45, 0x64], got [0x{:02X}, 0x{:02X}]",
            blob_bytes[0], blob_bytes[1]
        ));
    }

    let mut key_id_bytes = [0u8; 8];
    key_id_bytes.copy_from_slice(&blob_bytes[2..10]);
    key_id_bytes.reverse();
    let derived_id: String = key_id_bytes.iter().map(|b| format!("{b:02X}")).collect();

    if derived_id != expected_key_id {
        return Err(format!(
            "Key blob derived ID '{derived_id}' does not match expected '{expected_key_id}'"
        ));
    }

    let mut raw_key = [0u8; 32];
    raw_key.copy_from_slice(&blob_bytes[10..42]);
    Ok(raw_key)
}

/// Generates the production policy code and evidence JSON after strictly validating all inputs.
pub fn generate_production_policy<F>(
    phase0_json: &str,
    tauri_conf_json: &str,
    key_file_resolver: &F,
) -> Result<PolicyGenerationResult, String>
where
    F: Fn(&str) -> Result<Vec<u8>, String>,
{
    validate_no_duplicate_keys(phase0_json)
        .map_err(|e| format!("Duplicate key check failed for phase0 policy: {e}"))?;
    validate_no_duplicate_keys(tauri_conf_json)
        .map_err(|e| format!("Duplicate key check failed for tauri.conf.json: {e}"))?;

    let policy: Phase0Policy = serde_json::from_str(phase0_json)
        .map_err(|e| format!("Failed to parse phase0 trust policy JSON: {e}"))?;

    if policy.schema_version != 1 {
        return Err(format!(
            "Unsupported phase0 schemaVersion: expected 1, found {}",
            policy.schema_version
        ));
    }

    // App floor version validation
    if !is_valid_semver(&policy.launcher_v1.compiled_minimum_app_version) {
        return Err(format!(
            "Invalid compiledMinimumAppVersion: '{}'",
            policy.launcher_v1.compiled_minimum_app_version
        ));
    }
    if policy.launcher_v1.compiled_minimum_app_version != "0.5.6" {
        return Err(format!(
            "Unexpected compiledMinimumAppVersion: expected '0.5.6', found '{}'",
            policy.launcher_v1.compiled_minimum_app_version
        ));
    }

    // Minimum Windows validation
    if policy.launcher_v1.minimum_windows.architecture != "x86_64" {
        return Err(format!(
            "Unexpected minimumWindows architecture: expected 'x86_64', found '{}'",
            policy.launcher_v1.minimum_windows.architecture
        ));
    }
    if policy.launcher_v1.minimum_windows.major != 10
        || policy.launcher_v1.minimum_windows.minor != 0
    {
        return Err(format!(
            "Unexpected minimumWindows major/minor version: expected 10.0, found {}.{}",
            policy.launcher_v1.minimum_windows.major, policy.launcher_v1.minimum_windows.minor
        ));
    }
    if policy.launcher_v1.minimum_windows.build != 19044 {
        return Err(format!(
            "Unexpected minimumWindows build: expected 19044, found {}",
            policy.launcher_v1.minimum_windows.build
        ));
    }

    // Endpoints validation
    if !is_valid_url(&policy.endpoints.production_download) {
        return Err(format!(
            "Invalid productionDownload URL: '{}'",
            policy.endpoints.production_download
        ));
    }
    if policy.endpoints.production_download != "https://download.patchtray.io" {
        return Err(format!(
            "Unexpected productionDownload URL: expected 'https://download.patchtray.io', found '{}'",
            policy.endpoints.production_download
        ));
    }

    // Publisher validation
    if policy.publisher_policy.authenticode_trust_action != "WINTRUST_ACTION_GENERIC_VERIFY_V2" {
        return Err(format!(
            "Unexpected authenticodeTrustAction: expected 'WINTRUST_ACTION_GENERIC_VERIFY_V2', found '{}'",
            policy.publisher_policy.authenticode_trust_action
        ));
    }
    if !is_valid_oid(&policy.publisher_policy.durable_identity_eku) {
        return Err(format!(
            "Invalid durableIdentityEku OID format: '{}'",
            policy.publisher_policy.durable_identity_eku
        ));
    }
    if policy.publisher_policy.durable_identity_eku
        != "1.3.6.1.4.1.311.97.1848567.365787176.772005326.780433704"
    {
        return Err(format!(
            "Unexpected durableIdentityEku: expected '1.3.6.1.4.1.311.97.1848567.365787176.772005326.780433704', found '{}'",
            policy.publisher_policy.durable_identity_eku
        ));
    }
    if !policy
        .publisher_policy
        .normalized_subject_diagnostic_only
        .starts_with("CN=Ethan Bacurio")
    {
        return Err(format!(
            "Unexpected normalizedSubjectDiagnosticOnly: '{}'",
            policy.publisher_policy.normalized_subject_diagnostic_only
        ));
    }

    // Exact key registry validation
    let expected_bindings: [(&str, &str, &str, &str); 4] = [
        (
            "launcher-feed-active",
            "active",
            "tauri-minisign-v1",
            "installer/trust-fixtures/keys/feed-active.pub",
        ),
        (
            "launcher-feed-emergency",
            "offline-emergency",
            "tauri-minisign-v1",
            "installer/trust-fixtures/keys/feed-emergency.pub",
        ),
        (
            "updater-active",
            "active",
            "tauri-minisign-v1",
            "installer/trust-fixtures/keys/updater-active.pub",
        ),
        (
            "updater-recovery",
            "dormant-offline",
            "tauri-minisign-v1",
            "installer/trust-fixtures/keys/updater-recovery.pub",
        ),
    ];

    if policy.key_registry.len() != 4 {
        return Err(format!(
            "Key registry must contain exactly 4 entries, found {}",
            policy.key_registry.len()
        ));
    }

    let mut seen_purposes = HashSet::new();
    let mut seen_ids = HashSet::new();
    let mut validated_keys: BTreeMap<String, ValidatedKey> = BTreeMap::new();

    for entry in &policy.key_registry {
        let expected = expected_bindings
            .iter()
            .find(|(p, _, _, _)| *p == entry.purpose.as_str())
            .ok_or_else(|| format!("Unexpected key purpose in registry: '{}'", entry.purpose))?;

        if entry.status != expected.1 {
            return Err(format!(
                "Key '{}' has unexpected status '{}' (expected '{}')",
                entry.purpose, entry.status, expected.1
            ));
        }
        if entry.format != expected.2 {
            return Err(format!(
                "Key '{}' has unexpected format '{}' (expected '{}')",
                entry.purpose, entry.format, expected.2
            ));
        }
        if entry.public_key_file != expected.3 {
            return Err(format!(
                "Key '{}' has unexpected publicKeyFile '{}' (expected '{}')",
                entry.purpose, entry.public_key_file, expected.3
            ));
        }

        if !seen_purposes.insert(entry.purpose.clone()) {
            return Err(format!(
                "Duplicate purpose in key registry: '{}'",
                entry.purpose
            ));
        }

        if entry.key_id.len() != 16
            || !entry
                .key_id
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, 'A'..='F'))
        {
            return Err(format!(
                "Invalid key ID format: '{}' for purpose '{}'",
                entry.key_id, entry.purpose
            ));
        }

        if !seen_ids.insert(entry.key_id.clone()) {
            return Err(format!(
                "Duplicate key ID in key registry: '{}'",
                entry.key_id
            ));
        }

        let file_bytes = key_file_resolver(&entry.public_key_file).map_err(|e| {
            format!(
                "Failed resolving public key file '{}': {e}",
                entry.public_key_file
            )
        })?;

        // Exact byte equality contract: publicKey + exactly one LF (0x0A)
        let expected_bytes = format!("{}\n", entry.public_key).into_bytes();
        if file_bytes != expected_bytes {
            return Err(format!(
                "Key file '{}' content must match exact byte equality to publicKey + one LF (0x0A)",
                entry.public_key_file
            ));
        }

        let raw_public_key =
            parse_and_validate_minisign_pubkey(&entry.public_key, &entry.key_id)
                .map_err(|e| format!("Key validation failed for '{}': {e}", entry.purpose))?;

        let file_sha = sha256_hex(&file_bytes);

        validated_keys.insert(
            entry.purpose.clone(),
            ValidatedKey {
                purpose: entry.purpose.clone(),
                key_id: entry.key_id.clone(),
                raw_public_key,
                public_key_b64: entry.public_key.clone(),
                file_sha256: file_sha,
            },
        );
    }

    // Tauri config validation & active updater parity check
    let tauri_conf: TauriConfig = serde_json::from_str(tauri_conf_json)
        .map_err(|e| format!("Failed to parse tauri.conf.json: {e}"))?;

    let tauri_updater_pubkey = tauri_conf
        .plugins
        .and_then(|p| p.updater)
        .and_then(|u| u.pubkey)
        .ok_or_else(|| "Missing plugins.updater.pubkey in tauri.conf.json".to_string())?;

    let updater_active_key = validated_keys
        .get("updater-active")
        .ok_or_else(|| "updater-active key missing".to_string())?;

    let tauri_raw_key =
        parse_and_validate_minisign_pubkey(&tauri_updater_pubkey, &updater_active_key.key_id)
            .map_err(|e| format!("Tauri updater key parse failed: {e}"))?;

    if tauri_raw_key != updater_active_key.raw_public_key {
        return Err(
            "Active updater key raw bytes mismatch between tauri.conf.json and phase0 updater-active"
                .to_string(),
        );
    }

    // Fixed production constants
    let launcher_version = "1.0.0";
    let compiled_min_app_version = policy.launcher_v1.compiled_minimum_app_version.as_str();
    let min_windows_build = policy.launcher_v1.minimum_windows.build;
    let target_arch = policy.launcher_v1.minimum_windows.architecture.as_str();
    let prod_download_host = policy
        .endpoints
        .production_download
        .strip_prefix("https://")
        .unwrap_or(&policy.endpoints.production_download);
    let prod_manifest_url = format!(
        "{}/installer/v1/manifest.json",
        policy.endpoints.production_download
    );
    let prod_sig_url = format!(
        "{}/installer/v1/manifest.json.sig",
        policy.endpoints.production_download
    );
    let recovery_url = "https://patchtray.io/download";
    let feed_budget_seconds: u64 = 300;
    let payload_budget_seconds: u64 = 3600;
    let retry_delay_cap_seconds: u64 = 30;
    let payload_cap_bytes: u64 = 500_000_000;
    let policy_fingerprint = sha256_hex(phase0_json.as_bytes());

    let feed_active = &validated_keys["launcher-feed-active"];
    let feed_emergency = &validated_keys["launcher-feed-emergency"];
    let updater_active = &validated_keys["updater-active"];
    let updater_recovery = &validated_keys["updater-recovery"];

    fn format_bytes(bytes: &[u8; 32]) -> String {
        let items: Vec<String> = bytes.iter().map(|b| format!("0x{b:02x}")).collect();
        format!("[{}]", items.join(", "))
    }

    let mut rust_code = String::new();
    rust_code.push_str("// Auto-generated production policy.\n");
    rust_code.push_str(
        "// Generated deterministically by patchtray-installer-codegen. DO NOT EDIT.\n\n",
    );

    rust_code.push_str(&format!(
        "pub const LAUNCHER_VERSION: &str = {launcher_version:?};\n"
    ));
    rust_code.push_str(&format!(
        "pub const COMPILED_MINIMUM_APP_VERSION: &str = {compiled_min_app_version:?};\n"
    ));
    rust_code.push_str(&format!(
        "pub const MINIMUM_WINDOWS_BUILD: u32 = {min_windows_build};\n"
    ));
    rust_code.push_str(&format!(
        "pub const TARGET_ARCHITECTURE: &str = {target_arch:?};\n\n"
    ));

    rust_code.push_str(&format!(
        "pub const PRODUCTION_DOWNLOAD_HOST: &str = {prod_download_host:?};\n"
    ));
    rust_code.push_str(&format!(
        "pub const PRODUCTION_MANIFEST_URL: &str = {prod_manifest_url:?};\n"
    ));
    rust_code.push_str(&format!(
        "pub const PRODUCTION_SIGNATURE_URL: &str = {prod_sig_url:?};\n"
    ));
    rust_code.push_str(&format!(
        "pub const RECOVERY_URL: &str = {recovery_url:?};\n\n"
    ));

    rust_code.push_str(&format!(
        "pub const AUTHENTICODE_TRUST_ACTION: &str = {:?};\n",
        policy.publisher_policy.authenticode_trust_action
    ));
    rust_code.push_str(&format!(
        "pub const DURABLE_IDENTITY_EKU: &str = {:?};\n",
        policy.publisher_policy.durable_identity_eku
    ));
    rust_code.push_str(&format!(
        "pub const NORMALIZED_SUBJECT_DIAGNOSTIC: &str = {:?};\n\n",
        policy.publisher_policy.normalized_subject_diagnostic_only
    ));

    rust_code.push_str(&format!(
        "pub const FEED_BUDGET_SECONDS: u64 = {feed_budget_seconds};\n"
    ));
    rust_code.push_str(&format!(
        "pub const PAYLOAD_BUDGET_SECONDS: u64 = {payload_budget_seconds};\n"
    ));
    rust_code.push_str(&format!(
        "pub const RETRY_DELAY_CAP_SECONDS: u64 = {retry_delay_cap_seconds};\n"
    ));
    rust_code.push_str(&format!(
        "pub const PAYLOAD_CAP_BYTES: u64 = {payload_cap_bytes};\n"
    ));
    rust_code.push_str(&format!(
        "pub const POLICY_FINGERPRINT_SHA256: &str = {policy_fingerprint:?};\n\n"
    ));

    rust_code.push_str("#[derive(Debug, Clone, Copy, PartialEq, Eq)]\n");
    rust_code.push_str("pub struct PublicKeyInfo {\n");
    rust_code.push_str("    pub purpose: &'static str,\n");
    rust_code.push_str("    pub key_id: &'static str,\n");
    rust_code.push_str("    pub raw_public_key: [u8; 32],\n");
    rust_code.push_str("    pub public_key_b64: &'static str,\n");
    rust_code.push_str("}\n\n");

    rust_code.push_str(&format!(
        "pub const FEED_ACTIVE_KEY: PublicKeyInfo = PublicKeyInfo {{\n    purpose: {:?},\n    key_id: {:?},\n    raw_public_key: {},\n    public_key_b64: {:?},\n}};\n\n",
        feed_active.purpose, feed_active.key_id, format_bytes(&feed_active.raw_public_key), feed_active.public_key_b64
    ));

    rust_code.push_str(&format!(
        "pub const FEED_EMERGENCY_KEY: PublicKeyInfo = PublicKeyInfo {{\n    purpose: {:?},\n    key_id: {:?},\n    raw_public_key: {},\n    public_key_b64: {:?},\n}};\n\n",
        feed_emergency.purpose, feed_emergency.key_id, format_bytes(&feed_emergency.raw_public_key), feed_emergency.public_key_b64
    ));

    rust_code.push_str(&format!(
        "pub const UPDATER_ACTIVE_KEY: PublicKeyInfo = PublicKeyInfo {{\n    purpose: {:?},\n    key_id: {:?},\n    raw_public_key: {},\n    public_key_b64: {:?},\n}};\n\n",
        updater_active.purpose, updater_active.key_id, format_bytes(&updater_active.raw_public_key), updater_active.public_key_b64
    ));

    rust_code.push_str(&format!(
        "pub const UPDATER_RECOVERY_KEY: PublicKeyInfo = PublicKeyInfo {{\n    purpose: {:?},\n    key_id: {:?},\n    raw_public_key: {},\n    public_key_b64: {:?},\n}};\n\n",
        updater_recovery.purpose, updater_recovery.key_id, format_bytes(&updater_recovery.raw_public_key), updater_recovery.public_key_b64
    ));

    rust_code.push_str(
        "pub const ALL_FEED_KEYS: &[PublicKeyInfo] = &[FEED_ACTIVE_KEY, FEED_EMERGENCY_KEY];\n",
    );
    rust_code.push_str("pub const ALL_UPDATER_KEYS: &[PublicKeyInfo] = &[UPDATER_ACTIVE_KEY, UPDATER_RECOVERY_KEY];\n");

    // Strict check that no forbidden staging/infrastructure/ownership strings were emitted
    let forbidden_substrings = [
        "staging",
        "r2S3",
        "cloudflarestorage",
        "workerDeploymentIsolation",
        "ownership",
        "cloudflareAccountId",
        "githubOwnerId",
        "githubRepositoryId",
        "windowsVmMatrix",
        "phase4QualificationTargets",
        "r2RoleMaximumTtlSeconds",
    ];

    for forbidden in forbidden_substrings {
        if rust_code.contains(forbidden) {
            return Err(format!(
                "Generated code contains forbidden staging/infrastructure string: '{forbidden}'"
            ));
        }
    }

    // Build evidence JSON
    let mut key_evidence_map = BTreeMap::new();
    for (purpose, key) in &validated_keys {
        let raw_hex: String = key
            .raw_public_key
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        key_evidence_map.insert(
            purpose.clone(),
            KeyEvidence {
                key_id: key.key_id.clone(),
                file_sha256: key.file_sha256.clone(),
                raw_key_hex: raw_hex,
            },
        );
    }

    let evidence = PolicyEvidence {
        phase0_policy_sha256: sha256_hex(phase0_json.as_bytes()),
        tauri_conf_sha256: sha256_hex(tauri_conf_json.as_bytes()),
        launcher_version: launcher_version.to_string(),
        compiled_minimum_app_version: compiled_min_app_version.to_string(),
        minimum_windows_build: min_windows_build,
        target_architecture: target_arch.to_string(),
        production_manifest_url: prod_manifest_url,
        production_signature_url: prod_sig_url,
        recovery_url: recovery_url.to_string(),
        durable_identity_eku: policy.publisher_policy.durable_identity_eku.clone(),
        authenticode_trust_action: policy.publisher_policy.authenticode_trust_action.clone(),
        keys: key_evidence_map,
    };

    let evidence_json = serde_json::to_string_pretty(&evidence)
        .map_err(|e| format!("Failed serializing policy evidence JSON: {e}"))?;

    Ok(PolicyGenerationResult {
        rust_code,
        evidence_json,
    })
}

fn to_pascal_case(s: &str) -> String {
    let mut result = String::new();
    for part in s.split('_') {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            result.push(first.to_ascii_uppercase());
            for c in chars {
                result.push(c.to_ascii_lowercase());
            }
        }
    }
    result
}

/// Generates opaque ErrorCode definitions and metadata tables from `error-register.json`.
pub fn generate_error_register_code(error_register_json: &str) -> Result<String, String> {
    validate_no_duplicate_keys(error_register_json)
        .map_err(|e| format!("Duplicate key check failed for error-register.json: {e}"))?;

    let reg: ErrorRegister = serde_json::from_str(error_register_json)
        .map_err(|e| format!("Failed to parse error-register.json: {e}"))?;

    if reg.schema_version != 1 {
        return Err(format!(
            "Unsupported error register schemaVersion: expected 1, found {}",
            reg.schema_version
        ));
    }

    let mut seen_ids = HashSet::new();
    let mut seen_names = HashSet::new();

    let mut fatal_variants: Vec<(String, ErrorRegisterEntry)> = Vec::new();
    let mut warning_variants: Vec<(String, ErrorRegisterEntry)> = Vec::new();

    for err in &reg.errors {
        if !err.id.starts_with("PTI-")
            || err.id.len() != 7
            || !err.id[4..].chars().all(|c| c.is_ascii_digit())
        {
            return Err(format!("Invalid error ID format: '{}'", err.id));
        }

        let id_num: u32 = err.id[4..]
            .parse()
            .map_err(|_| format!("Invalid error ID numeric part: '{}'", err.id))?;

        // Strict category, disposition, and exitCode semantics per subrange
        match id_num {
            1 => {
                if err.category != "CLI" || err.disposition != "fatal" || err.exit_code != Some(2) {
                    return Err(format!(
                        "Error '{}' mismatch: expected category 'CLI', disposition 'fatal', exitCode 2",
                        err.id
                    ));
                }
            }
            101 | 102 | 115 => {
                if err.category != "Feed" || err.disposition != "fatal" || err.exit_code != Some(20)
                {
                    return Err(format!(
                        "Error '{}' mismatch: expected category 'Feed', disposition 'fatal', exitCode 20",
                        err.id
                    ));
                }
            }
            103..=114 | 116..=199 => {
                if err.category != "Feed" || err.disposition != "fatal" || err.exit_code != Some(21)
                {
                    return Err(format!(
                        "Error '{}' mismatch: expected category 'Feed', disposition 'fatal', exitCode 21",
                        err.id
                    ));
                }
            }
            201 | 202 | 209 => {
                if err.category != "Payload"
                    || err.disposition != "fatal"
                    || err.exit_code != Some(22)
                {
                    return Err(format!(
                        "Error '{}' mismatch: expected category 'Payload', disposition 'fatal', exitCode 22",
                        err.id
                    ));
                }
            }
            203..=206 => {
                if err.category != "Payload"
                    || err.disposition != "fatal"
                    || err.exit_code != Some(23)
                {
                    return Err(format!(
                        "Error '{}' mismatch: expected category 'Payload', disposition 'fatal', exitCode 23",
                        err.id
                    ));
                }
            }
            207 | 208 => {
                if err.category != "Payload"
                    || err.disposition != "fatal"
                    || err.exit_code != Some(24)
                {
                    return Err(format!(
                        "Error '{}' mismatch: expected category 'Payload', disposition 'fatal', exitCode 24",
                        err.id
                    ));
                }
            }
            301 | 304 => {
                if err.category != "Filesystem"
                    || err.disposition != "fatal"
                    || err.exit_code != Some(22)
                {
                    return Err(format!(
                        "Error '{}' mismatch: expected category 'Filesystem', disposition 'fatal', exitCode 22",
                        err.id
                    ));
                }
            }
            302 | 308 => {
                if err.category != "Logging"
                    || err.disposition != "warning"
                    || err.exit_code.is_some()
                {
                    return Err(format!(
                        "Error '{}' mismatch: expected category 'Logging', disposition 'warning', exitCode null",
                        err.id
                    ));
                }
            }
            303 => {
                if err.category != "Process"
                    || err.disposition != "fatal"
                    || err.exit_code != Some(26)
                {
                    return Err(format!(
                        "Error '{}' mismatch: expected category 'Process', disposition 'fatal', exitCode 26",
                        err.id
                    ));
                }
            }
            305 => {
                if err.category != "Filesystem"
                    || err.disposition != "warning"
                    || err.exit_code.is_some()
                {
                    return Err(format!(
                        "Error '{}' mismatch: expected category 'Filesystem', disposition 'warning', exitCode null",
                        err.id
                    ));
                }
            }
            306 | 307 => {
                if err.category != "Rollback"
                    || err.disposition != "warning"
                    || err.exit_code.is_some()
                {
                    return Err(format!(
                        "Error '{}' mismatch: expected category 'Rollback', disposition 'warning', exitCode null",
                        err.id
                    ));
                }
            }
            901..=903 => {
                if err.category != "Environment"
                    || err.disposition != "fatal"
                    || err.exit_code != Some(25)
                {
                    return Err(format!(
                        "Error '{}' mismatch: expected category 'Environment', disposition 'fatal', exitCode 25",
                        err.id
                    ));
                }
            }
            904..=999 => {
                if err.category != "Internal"
                    || err.disposition != "fatal"
                    || err.exit_code != Some(30)
                {
                    return Err(format!(
                        "Error '{}' mismatch: expected category 'Internal', disposition 'fatal', exitCode 30",
                        err.id
                    ));
                }
            }
            _ => {
                return Err(format!(
                    "Unrecognized or unmapped error ID '{}' outside defined subranges",
                    err.id
                ));
            }
        }

        if err.description.is_empty() || err.description.len() > 300 {
            return Err(format!(
                "Description for error '{}' must be 1..300 chars, got {}",
                err.id,
                err.description.len()
            ));
        }
        if err.description.chars().any(|c| c.is_control() && c != '\n') {
            return Err(format!(
                "Description for error '{}' contains control characters",
                err.id
            ));
        }

        if err.recovery_guidance.is_empty() || err.recovery_guidance.len() > 300 {
            return Err(format!(
                "Recovery guidance for error '{}' must be 1..300 chars, got {}",
                err.id,
                err.recovery_guidance.len()
            ));
        }
        if err
            .recovery_guidance
            .chars()
            .any(|c| c.is_control() && c != '\n')
        {
            return Err(format!(
                "Recovery guidance for error '{}' contains control characters",
                err.id
            ));
        }

        if !seen_ids.insert(err.id.clone()) {
            return Err(format!("Duplicate error ID: '{}'", err.id));
        }
        if !seen_names.insert(err.name.clone()) {
            return Err(format!("Duplicate error name: '{}'", err.name));
        }

        let variant_name = to_pascal_case(&err.name);
        if err.disposition == "fatal" {
            fatal_variants.push((variant_name, err.clone()));
        } else {
            warning_variants.push((variant_name, err.clone()));
        }
    }

    let mut out = String::new();
    out.push_str("// Auto-generated opaque FatalErrorCode and WarningCode definitions.\n");
    out.push_str("// Generated deterministically by patchtray-installer-codegen. DO NOT EDIT.\n\n");

    // 1. FatalErrorCode enum
    out.push_str("/// Authoritative fatal error codes generated from error-register.json.\n");
    out.push_str("#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]\n");
    out.push_str("pub enum FatalErrorCode {\n");
    for (vname, err) in &fatal_variants {
        out.push_str(&format!("    /// [{}] {}\n", err.id, err.description));
        out.push_str(&format!("    {vname},\n"));
    }
    out.push_str("}\n\n");

    out.push_str("impl FatalErrorCode {\n");
    out.push_str("    /// Returns the static error identifier (e.g. \"PTI-001\").\n");
    out.push_str("    pub const fn id(&self) -> &'static str {\n");
    out.push_str("        match self {\n");
    for (vname, err) in &fatal_variants {
        out.push_str(&format!(
            "            FatalErrorCode::{vname} => {:?},\n",
            err.id
        ));
    }
    out.push_str("        }\n    }\n\n");

    out.push_str("    /// Returns the uppercase error name string.\n");
    out.push_str("    pub const fn name(&self) -> &'static str {\n");
    out.push_str("        match self {\n");
    for (vname, err) in &fatal_variants {
        out.push_str(&format!(
            "            FatalErrorCode::{vname} => {:?},\n",
            err.name
        ));
    }
    out.push_str("        }\n    }\n\n");

    out.push_str("    /// Returns the error category.\n");
    out.push_str("    pub const fn category(&self) -> &'static str {\n");
    out.push_str("        match self {\n");
    for (vname, err) in &fatal_variants {
        out.push_str(&format!(
            "            FatalErrorCode::{vname} => {:?},\n",
            err.category
        ));
    }
    out.push_str("        }\n    }\n\n");

    out.push_str("    /// Returns the mandatory process exit code for this fatal error.\n");
    out.push_str("    pub const fn exit_code(&self) -> i32 {\n");
    out.push_str("        match self {\n");
    for (vname, err) in &fatal_variants {
        let code = err.exit_code.expect("Fatal error must have exitCode");
        out.push_str(&format!("            FatalErrorCode::{vname} => {code},\n"));
    }
    out.push_str("        }\n    }\n\n");

    out.push_str("    /// Returns the user-facing error description.\n");
    out.push_str("    pub const fn description(&self) -> &'static str {\n");
    out.push_str("        match self {\n");
    for (vname, err) in &fatal_variants {
        out.push_str(&format!(
            "            FatalErrorCode::{vname} => {:?},\n",
            err.description
        ));
    }
    out.push_str("        }\n    }\n\n");

    out.push_str("    /// Returns the user-facing recovery guidance.\n");
    out.push_str("    pub const fn recovery_guidance(&self) -> &'static str {\n");
    out.push_str("        match self {\n");
    for (vname, err) in &fatal_variants {
        out.push_str(&format!(
            "            FatalErrorCode::{vname} => {:?},\n",
            err.recovery_guidance
        ));
    }
    out.push_str("        }\n    }\n");
    out.push_str("}\n\n");

    // 2. WarningCode enum
    out.push_str("/// Authoritative warning codes generated from error-register.json.\n");
    out.push_str("#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]\n");
    out.push_str("pub enum WarningCode {\n");
    for (vname, err) in &warning_variants {
        out.push_str(&format!("    /// [{}] {}\n", err.id, err.description));
        out.push_str(&format!("    {vname},\n"));
    }
    out.push_str("}\n\n");

    out.push_str("impl WarningCode {\n");
    out.push_str("    /// Returns the static error identifier (e.g. \"PTI-302\").\n");
    out.push_str("    pub const fn id(&self) -> &'static str {\n");
    out.push_str("        match self {\n");
    for (vname, err) in &warning_variants {
        out.push_str(&format!(
            "            WarningCode::{vname} => {:?},\n",
            err.id
        ));
    }
    out.push_str("        }\n    }\n\n");

    out.push_str("    /// Returns the uppercase warning name string.\n");
    out.push_str("    pub const fn name(&self) -> &'static str {\n");
    out.push_str("        match self {\n");
    for (vname, err) in &warning_variants {
        out.push_str(&format!(
            "            WarningCode::{vname} => {:?},\n",
            err.name
        ));
    }
    out.push_str("        }\n    }\n\n");

    out.push_str("    /// Returns the warning category.\n");
    out.push_str("    pub const fn category(&self) -> &'static str {\n");
    out.push_str("        match self {\n");
    for (vname, err) in &warning_variants {
        out.push_str(&format!(
            "            WarningCode::{vname} => {:?},\n",
            err.category
        ));
    }
    out.push_str("        }\n    }\n\n");

    out.push_str("    /// Returns the user-facing warning description.\n");
    out.push_str("    pub const fn description(&self) -> &'static str {\n");
    out.push_str("        match self {\n");
    for (vname, err) in &warning_variants {
        out.push_str(&format!(
            "            WarningCode::{vname} => {:?},\n",
            err.description
        ));
    }
    out.push_str("        }\n    }\n\n");

    out.push_str("    /// Returns the user-facing recovery guidance.\n");
    out.push_str("    pub const fn recovery_guidance(&self) -> &'static str {\n");
    out.push_str("        match self {\n");
    for (vname, err) in &warning_variants {
        out.push_str(&format!(
            "            WarningCode::{vname} => {:?},\n",
            err.recovery_guidance
        ));
    }
    out.push_str("        }\n    }\n");
    out.push_str("}\n\n");

    // 3. ErrorCode wrapper enum
    out.push_str("/// Authoritative unified error code wrapper (fatal or warning).\n");
    out.push_str("#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]\n");
    out.push_str("pub enum ErrorCode {\n");
    out.push_str("    /// Fatal error code.\n");
    out.push_str("    Fatal(FatalErrorCode),\n");
    out.push_str("    /// Warning code.\n");
    out.push_str("    Warning(WarningCode),\n");
    out.push_str("}\n\n");

    out.push_str("impl ErrorCode {\n");
    out.push_str("    /// Returns the static error identifier.\n");
    out.push_str("    pub const fn id(&self) -> &'static str {\n");
    out.push_str("        match self {\n");
    out.push_str("            ErrorCode::Fatal(f) => f.id(),\n");
    out.push_str("            ErrorCode::Warning(w) => w.id(),\n");
    out.push_str("        }\n    }\n\n");

    out.push_str("    /// Returns the uppercase error/warning name string.\n");
    out.push_str("    pub const fn name(&self) -> &'static str {\n");
    out.push_str("        match self {\n");
    out.push_str("            ErrorCode::Fatal(f) => f.name(),\n");
    out.push_str("            ErrorCode::Warning(w) => w.name(),\n");
    out.push_str("        }\n    }\n\n");

    out.push_str("    /// Returns the category.\n");
    out.push_str("    pub const fn category(&self) -> &'static str {\n");
    out.push_str("        match self {\n");
    out.push_str("            ErrorCode::Fatal(f) => f.category(),\n");
    out.push_str("            ErrorCode::Warning(w) => w.category(),\n");
    out.push_str("        }\n    }\n\n");

    out.push_str("    /// Returns true if this code represents a fatal error.\n");
    out.push_str("    pub const fn is_fatal(&self) -> bool {\n");
    out.push_str("        matches!(self, ErrorCode::Fatal(_))\n");
    out.push_str("    }\n\n");

    out.push_str("    /// Returns the process exit code, if fatal.\n");
    out.push_str("    pub const fn exit_code(&self) -> Option<i32> {\n");
    out.push_str("        match self {\n");
    out.push_str("            ErrorCode::Fatal(f) => Some(f.exit_code()),\n");
    out.push_str("            ErrorCode::Warning(_) => None,\n");
    out.push_str("        }\n    }\n\n");

    out.push_str("    /// Returns the user-facing description.\n");
    out.push_str("    pub const fn description(&self) -> &'static str {\n");
    out.push_str("        match self {\n");
    out.push_str("            ErrorCode::Fatal(f) => f.description(),\n");
    out.push_str("            ErrorCode::Warning(w) => w.description(),\n");
    out.push_str("        }\n    }\n\n");

    out.push_str("    /// Returns the user-facing recovery guidance.\n");
    out.push_str("    pub const fn recovery_guidance(&self) -> &'static str {\n");
    out.push_str("        match self {\n");
    out.push_str("            ErrorCode::Fatal(f) => f.recovery_guidance(),\n");
    out.push_str("            ErrorCode::Warning(w) => w.recovery_guidance(),\n");
    out.push_str("        }\n    }\n");
    out.push_str("}\n\n");

    out.push_str("impl From<FatalErrorCode> for ErrorCode {\n");
    out.push_str("    fn from(f: FatalErrorCode) -> Self {\n");
    out.push_str("        ErrorCode::Fatal(f)\n");
    out.push_str("    }\n");
    out.push_str("}\n\n");

    out.push_str("impl From<WarningCode> for ErrorCode {\n");
    out.push_str("    fn from(w: WarningCode) -> Self {\n");
    out.push_str("        ErrorCode::Warning(w)\n");
    out.push_str("    }\n");
    out.push_str("}\n");

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_PHASE0: &str = r#"{
  "schemaVersion": 1,
  "reviewedAt": "2026-08-13",
  "sourceSpecification": "docs/evergreen-online-installer-spec.md#phase-0--provision-trust-and-delivery",
  "launcherV1": {
    "compiledMinimumAppVersion": "0.5.6",
    "rationale": "Floor rationale",
    "minimumWindows": {
      "architecture": "x86_64",
      "major": 10,
      "minor": 0,
      "build": 19044,
      "displayName": "Windows 10 Enterprise LTSC 2021",
      "servicingCondition": "Servicing"
    }
  },
  "endpoints": {
    "productionDownload": "https://download.patchtray.io",
    "stagingDownload": "https://download-staging.patchtray.io",
    "productionCredentialBroker": "https://release-auth.patchtray.io",
    "stagingCredentialBroker": "https://release-auth-staging.patchtray.io",
    "r2S3": "https://bbf40503411bd5303c04e14eb32ef814.r2.cloudflarestorage.com"
  },
  "publisherPolicy": {
    "authenticodeTrustAction": "WINTRUST_ACTION_GENERIC_VERIFY_V2",
    "durableIdentityEku": "1.3.6.1.4.1.311.97.1848567.365787176.772005326.780433704",
    "normalizedSubjectDiagnosticOnly": "CN=Ethan Bacurio, O=Ethan Bacurio, L=Denver, S=CO, C=US, PostalCode=80231",
    "evidence": "installer/trust-fixtures/artifact-signing-evidence.json",
    "manufacturerDecision": {
      "burnValue": "CyR1en",
      "decision": "retain",
      "reason": "Branding"
    }
  },
  "keyRegistry": [
    {
      "purpose": "launcher-feed-active",
      "keyId": "E8789DFBA32A981A",
      "status": "active",
      "format": "tauri-minisign-v1",
      "publicKeyFile": "installer/trust-fixtures/keys/feed-active.pub",
      "publicKey": "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEU4Nzg5REZCQTMyQTk4MUEKUldRYW1DcWorNTE0NkQ3K0g2enNpdXNXR0o3MUpBcXQwRGVMYWRrdThDSEx1Q05TSzczZ2IzMU4K"
    },
    {
      "purpose": "launcher-feed-emergency",
      "keyId": "6101711CCD385885",
      "status": "offline-emergency",
      "format": "tauri-minisign-v1",
      "publicKeyFile": "installer/trust-fixtures/keys/feed-emergency.pub",
      "publicKey": "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDYxMDE3MTFDQ0QzODU4ODUKUldTRldEak5ISEVCWVEyazhmVUhEamNkOWFkVVdOVGJuZGVEVHkvcUdLNW9vNnZReExteTYyWjUK"
    },
    {
      "purpose": "updater-active",
      "keyId": "ED033C690E578AE8",
      "status": "active",
      "format": "tauri-minisign-v1",
      "publicKeyFile": "installer/trust-fixtures/keys/updater-active.pub",
      "publicKey": "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEVEMDMzQzY5MEU1NzhBRTgKUldUb2lsY09hVHdEN1U2OUM2UEJVdnpoUzJEVytneEVNeVV1VTJwR1dCdm95bXQ5MGZodHA3YUYK"
    },
    {
      "purpose": "updater-recovery",
      "keyId": "C697C4189A26B73A",
      "status": "dormant-offline",
      "format": "tauri-minisign-v1",
      "publicKeyFile": "installer/trust-fixtures/keys/updater-recovery.pub",
      "publicKey": "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEM2OTdDNDE4OUEyNkI3M0EKUldRNnR5YWFHTVNYeHBvenpha1h2M1IzNDJDMDlQMlFrY3REQ3RyeVRHVjZuMTZzSVRDa1Y5S1MK"
    }
  ],
  "ownership": {
    "accountOwner": "PatchTray organization"
  }
}"#;

    const SAMPLE_TAURI: &str = r#"{
  "plugins": {
    "updater": {
      "pubkey": "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEVEMDMzQzY5MEU1NzhBRTgKUldUb2lsY09hVHdEN1U2OUM2UEJVdnpoUzJEVytneEVNeVV1VTJwR1dCdm95bXQ5MGZodHA3YUYK"
    }
  }
}"#;

    const SAMPLE_ERRORS: &str = r#"{
  "schemaVersion": 1,
  "errors": [
    {
      "id": "PTI-001",
      "name": "INVALID_COMMAND_ARGUMENTS",
      "category": "CLI",
      "disposition": "fatal",
      "exitCode": 2,
      "description": "Invalid arguments",
      "recoveryGuidance": "Use --help"
    },
    {
      "id": "PTI-302",
      "name": "LOG_INITIALIZATION_FAILED",
      "category": "Logging",
      "disposition": "warning",
      "exitCode": null,
      "description": "Log init failed",
      "recoveryGuidance": "Continuing"
    }
  ]
}"#;

    fn sample_resolver(path: &str) -> Result<Vec<u8>, String> {
        match path {
            "installer/trust-fixtures/keys/feed-active.pub" => Ok(b"dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEU4Nzg5REZCQTMyQTk4MUEKUldRYW1DcWorNTE0NkQ3K0g2enNpdXNXR0o3MUpBcXQwRGVMYWRrdThDSEx1Q05TSzczZ2IzMU4K\n".to_vec()),
            "installer/trust-fixtures/keys/feed-emergency.pub" => Ok(b"dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDYxMDE3MTFDQ0QzODU4ODUKUldTRldEak5ISEVCWVEyazhmVUhEamNkOWFkVVdOVGJuZGVEVHkvcUdLNW9vNnZReExteTYyWjUK\n".to_vec()),
            "installer/trust-fixtures/keys/updater-active.pub" => Ok(b"dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEVEMDMzQzY5MEU1NzhBRTgKUldUb2lsY09hVHdEN1U2OUM2UEJVdnpoUzJEVytneEVNeVV1VTJwR1dCdm95bXQ5MGZodHA3YUYK\n".to_vec()),
            "installer/trust-fixtures/keys/updater-recovery.pub" => Ok(b"dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEM2OTdDNDE4OUEyNkI3M0EKUldRNnR5YWFHTVNYeHBvenpha1h2M1IzNDJDMDlQMlFrY3REQ3RyeVRHVjZuMTZzSVRDa1Y5S1MK\n".to_vec()),
            _ => Err(format!("Unknown key path: {path}")),
        }
    }

    #[test]
    fn test_duplicate_key_rejection_simple() {
        let json = r#"{"a": 1, "b": {"c": 2, "c": 3}}"#;
        assert!(validate_no_duplicate_keys(json).is_err());

        let valid_json = r#"{"a": 1, "b": {"c": 2, "d": 3}}"#;
        assert!(validate_no_duplicate_keys(valid_json).is_ok());
    }

    #[test]
    fn test_escaped_name_duplicates() {
        // "x" vs "\u0078"
        let json = r#"{"x": 1, "\u0078": 2}"#;
        let err = validate_no_duplicate_keys(json).unwrap_err();
        assert!(err.contains("Duplicate key 'x'"));
    }

    #[test]
    fn test_literal_vs_surrogate_escape_duplicate_names() {
        // Emoji grinning face: "\uD83D\uDE00" vs "😀"
        let json = r#"{"\uD83D\uDE00": 1, "😀": 2}"#;
        let err = validate_no_duplicate_keys(json).unwrap_err();
        assert!(err.contains("Duplicate key '😀'"));
    }

    #[test]
    fn test_nested_unknown_duplicates() {
        let json = r#"{
            "outer": {
                "ignored_field": {
                    "foo": 1,
                    "\u0066oo": 2
                }
            }
        }"#;
        let err = validate_no_duplicate_keys(json).unwrap_err();
        assert!(err.contains("Duplicate key 'foo'"));
    }

    #[test]
    fn test_malformed_surrogate_escapes() {
        // Lone high surrogate without low surrogate
        let json = r#"{"\uD800": 1}"#;
        assert!(validate_no_duplicate_keys(json).is_err());
    }

    #[test]
    fn test_trailing_json_rejected() {
        let json = r#"{"a": 1} trailing_data"#;
        let err = validate_no_duplicate_keys(json).unwrap_err();
        assert!(err.contains("Extraneous data after JSON root value"));

        let json_num = r#"{"a": 1} 12345"#;
        let err2 = validate_no_duplicate_keys(json_num).unwrap_err();
        assert!(err2.contains("Extraneous data after JSON root value"));
    }

    #[test]
    fn test_key_file_line_ending_mutations() {
        let sample_key = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEU4Nzg5REZCQTMyQTk4MUEKUldRYW1DcWorNTE0NkQ3K0g2enNpdXNXR0o3MUpBcXQwRGVMYWRrdThDSEx1Q05TSzczZ2IzMU4K";

        // 1. CRLF
        let crlf_resolver = |_path: &str| -> Result<Vec<u8>, String> {
            Ok(format!("{sample_key}\r\n").into_bytes())
        };
        assert!(generate_production_policy(SAMPLE_PHASE0, SAMPLE_TAURI, &crlf_resolver).is_err());

        // 2. Double LF
        let double_lf_resolver = |_path: &str| -> Result<Vec<u8>, String> {
            Ok(format!("{sample_key}\n\n").into_bytes())
        };
        assert!(
            generate_production_policy(SAMPLE_PHASE0, SAMPLE_TAURI, &double_lf_resolver).is_err()
        );

        // 3. Missing LF
        let no_lf_resolver =
            |_path: &str| -> Result<Vec<u8>, String> { Ok(sample_key.as_bytes().to_vec()) };
        assert!(generate_production_policy(SAMPLE_PHASE0, SAMPLE_TAURI, &no_lf_resolver).is_err());

        // 4. Trailing space
        let trailing_space_resolver = |_path: &str| -> Result<Vec<u8>, String> {
            Ok(format!("{sample_key} \n").into_bytes())
        };
        assert!(
            generate_production_policy(SAMPLE_PHASE0, SAMPLE_TAURI, &trailing_space_resolver)
                .is_err()
        );

        // 5. UTF-8 BOM
        let bom_resolver = |_path: &str| -> Result<Vec<u8>, String> {
            let mut bytes = vec![0xEF, 0xBB, 0xBF];
            bytes.extend_from_slice(format!("{sample_key}\n").as_bytes());
            Ok(bytes)
        };
        assert!(generate_production_policy(SAMPLE_PHASE0, SAMPLE_TAURI, &bom_resolver).is_err());
    }

    #[test]
    fn test_codegen_success() {
        let res = generate_production_policy(SAMPLE_PHASE0, SAMPLE_TAURI, &sample_resolver)
            .expect("Generation should succeed");

        assert!(res
            .rust_code
            .contains("pub const LAUNCHER_VERSION: &str = \"1.0.0\";"));
        assert!(res
            .rust_code
            .contains("pub const COMPILED_MINIMUM_APP_VERSION: &str = \"0.5.6\";"));
        assert!(res
            .rust_code
            .contains("pub const MINIMUM_WINDOWS_BUILD: u32 = 19044;"));
        assert!(res
            .rust_code
            .contains("pub const TARGET_ARCHITECTURE: &str = \"x86_64\";"));
        assert!(res
            .rust_code
            .contains("pub const PRODUCTION_DOWNLOAD_HOST: &str = \"download.patchtray.io\";"));
        assert!(res
            .rust_code
            .contains("pub const PRODUCTION_MANIFEST_URL: &str = \"https://download.patchtray.io/installer/v1/manifest.json\";"));
        assert!(res
            .rust_code
            .contains("pub const PRODUCTION_SIGNATURE_URL: &str = \"https://download.patchtray.io/installer/v1/manifest.json.sig\";"));
        assert!(res.rust_code.contains("https://patchtray.io/download"));
        assert!(res.rust_code.contains("E8789DFBA32A981A"));
        assert!(res.rust_code.contains("ED033C690E578AE8"));
        assert!(res.rust_code.contains("FEED_BUDGET_SECONDS: u64 = 300;"));
        assert!(res
            .rust_code
            .contains("PAYLOAD_BUDGET_SECONDS: u64 = 3600;"));
        assert!(res.rust_code.contains("RETRY_DELAY_CAP_SECONDS: u64 = 30;"));
        assert!(res
            .rust_code
            .contains("PAYLOAD_CAP_BYTES: u64 = 500000000;"));

        // Evidence JSON check
        assert!(res.evidence_json.contains("phase0PolicySha256"));
        assert!(res.evidence_json.contains("tauriConfSha256"));
    }

    #[test]
    fn test_codegen_excludes_staging_and_infrastructure() {
        let res = generate_production_policy(SAMPLE_PHASE0, SAMPLE_TAURI, &sample_resolver)
            .expect("Generation should succeed");

        assert!(!res.rust_code.contains("staging"));
        assert!(!res.rust_code.contains("download-staging.patchtray.io"));
        assert!(!res.rust_code.contains("release-auth.patchtray.io"));
        assert!(!res.rust_code.contains("release-auth-staging.patchtray.io"));
        assert!(!res.rust_code.contains("r2S3"));
        assert!(!res.rust_code.contains("cloudflarestorage"));
        assert!(!res.rust_code.contains("ownership"));
        assert!(!res.rust_code.contains("workerDeploymentIsolation"));
    }

    #[test]
    fn test_codegen_updater_active_parity_mismatch() {
        let bad_tauri = r#"{
  "plugins": {
    "updater": {
      "pubkey": "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEM2OTdDNDE4OUEyNkI3M0EKUldRNnR5YWFHTVNYeHBvenpha1h2M1IzNDJDMDlQMlFrY3REQ3RyeVRHVjZuMTZzSVRDa1Y5S1MK"
    }
  }
}"#;
        let err =
            generate_production_policy(SAMPLE_PHASE0, bad_tauri, &sample_resolver).unwrap_err();
        assert!(
            err.contains("Active updater key raw bytes mismatch")
                || err.contains("Tauri updater key parse failed")
        );
    }

    #[test]
    fn test_codegen_extra_purpose_rejected() {
        let bad_phase0 = SAMPLE_PHASE0.replace("updater-recovery", "extra-key");
        let err =
            generate_production_policy(&bad_phase0, SAMPLE_TAURI, &sample_resolver).unwrap_err();
        assert!(err.contains("Unexpected key purpose"));
    }

    #[test]
    fn test_codegen_wrong_status_rejected() {
        let bad_phase0 = SAMPLE_PHASE0.replace("\"active\"", "\"disabled\"");
        let err =
            generate_production_policy(&bad_phase0, SAMPLE_TAURI, &sample_resolver).unwrap_err();
        assert!(err.contains("unexpected status"));
    }

    #[test]
    fn test_codegen_noncanonical_envelope_rejected() {
        let bad_phase0 = SAMPLE_PHASE0.replace(
            "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEU4Nzg5REZCQTMyQTk4MUEKUldRYW1DcWorNTE0NkQ3K0g2enNpdXNXR0o3MUpBcXQwRGVMYWRrdThDSEx1Q05TSzczZ2IzMU4K",
            "  dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEU4Nzg5REZCQTMyQTk4MUEKUldRYW1DcWorNTE0NkQ3K0g2enNpdXNXR0o3MUpBcXQwRGVMYWRrdThDSEx1Q05TSzczZ2IzMU4K  "
        );
        let err =
            generate_production_policy(&bad_phase0, SAMPLE_TAURI, &sample_resolver).unwrap_err();
        assert!(err.contains("Outer Base64 encoding is not canonical") || err.contains("Key file"));
    }

    #[test]
    fn test_error_register_codegen_success() {
        let res =
            generate_error_register_code(SAMPLE_ERRORS).expect("Error register codegen failed");
        assert!(res.contains("pub enum FatalErrorCode"));
        assert!(res.contains("pub enum WarningCode"));
        assert!(res.contains("pub enum ErrorCode"));
        assert!(res.contains("InvalidCommandArguments"));
        assert!(res.contains("LogInitializationFailed"));

        let sample_with_pti909 = r#"{
  "schemaVersion": 1,
  "errors": [
    {
      "id": "PTI-909",
      "name": "PROCESS_DLL_HARDENING_FAILED",
      "category": "Internal",
      "disposition": "fatal",
      "exitCode": 30,
      "description": "Failed to establish process-wide System32-only DLL search policy.",
      "recoveryGuidance": "Download a fresh installer from https://patchtray.io/download."
    }
  ]
}"#;
        let res909 = generate_error_register_code(sample_with_pti909)
            .expect("Error register codegen failed for PTI-909");
        assert!(res909.contains("ProcessDllHardeningFailed"));
        assert!(res909.contains("FatalErrorCode::ProcessDllHardeningFailed => \"PTI-909\""));
        assert!(res909.contains("FatalErrorCode::ProcessDllHardeningFailed => 30"));
    }

    #[test]
    fn test_error_register_subrange_and_exit_code_validation() {
        // PTI-001 with wrong exit code
        let bad_exit = r#"{
  "schemaVersion": 1,
  "errors": [
    {
      "id": "PTI-001",
      "name": "INVALID_COMMAND_ARGUMENTS",
      "category": "CLI",
      "disposition": "fatal",
      "exitCode": 99,
      "description": "Invalid arguments",
      "recoveryGuidance": "Use --help"
    }
  ]
}"#;
        assert!(generate_error_register_code(bad_exit).is_err());

        // PTI-101 with wrong category
        let bad_category = r#"{
  "schemaVersion": 1,
  "errors": [
    {
      "id": "PTI-101",
      "name": "FEED_NETWORK_CONNECT_FAILED",
      "category": "CLI",
      "disposition": "fatal",
      "exitCode": 20,
      "description": "Feed error",
      "recoveryGuidance": "Retry"
    }
  ]
}"#;
        assert!(generate_error_register_code(bad_category).is_err());

        // Warning with non-null exit code
        let bad_warning = r#"{
  "schemaVersion": 1,
  "errors": [
    {
      "id": "PTI-302",
      "name": "LOG_INITIALIZATION_FAILED",
      "category": "Logging",
      "disposition": "warning",
      "exitCode": 22,
      "description": "Log init failed",
      "recoveryGuidance": "Continuing"
    }
  ]
}"#;
        assert!(generate_error_register_code(bad_warning).is_err());

        // Fatal with null exit code
        let bad_fatal_null = r#"{
  "schemaVersion": 1,
  "errors": [
    {
      "id": "PTI-303",
      "name": "PROCESS_CREATION_FAILED",
      "category": "Process",
      "disposition": "fatal",
      "exitCode": null,
      "description": "Process creation failed",
      "recoveryGuidance": "Retry"
    }
  ]
}"#;
        assert!(generate_error_register_code(bad_fatal_null).is_err());

        // Unmapped ID
        let unmapped_id = r#"{
  "schemaVersion": 1,
  "errors": [
    {
      "id": "PTI-500",
      "name": "SOME_UNKNOWN_ERROR",
      "category": "Internal",
      "disposition": "fatal",
      "exitCode": 30,
      "description": "Unknown",
      "recoveryGuidance": "Retry"
    }
  ]
}"#;
        assert!(generate_error_register_code(unmapped_id).is_err());
    }

    #[test]
    fn test_real_error_register_json_validity() {
        let content = include_str!("../../../error-register.json");
        let res = generate_error_register_code(content)
            .expect("Real error-register.json should pass codegen validation");
        assert!(res.contains("ProcessDllHardeningFailed"));
        assert!(res.contains("FatalErrorCode::ProcessDllHardeningFailed => \"PTI-909\""));
        assert!(res.contains("AcquisitionWorkerFailed"));
        assert!(res.contains("FatalErrorCode::AcquisitionWorkerFailed => \"PTI-910\""));
        assert!(res
            .contains("FatalErrorCode::AcquisitionWorkerFailed => \"ACQUISITION_WORKER_FAILED\""));
        assert!(res.contains("FatalErrorCode::AcquisitionWorkerFailed => 30"));
    }
}
