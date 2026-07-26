use std::fmt;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const LEMON_API_BASE: &str = "https://api.lemonsqueezy.com/v1/licenses";
const PATCHTRAY_STAGING_API_BASE: &str = "https://patchtray-license-staging.cyrien3519.workers.dev";
const PATCHTRAY_PRODUCTION_API_BASE: &str = "https://license.patchtray.io";
const LOCAL_STATE_SCHEMA_VERSION: u32 = 2;
const LEASE_SCHEMA_VERSION: u32 = 1;
const LEASE_DOMAIN_PREFIX: &str = "PatchTray-Lease-v1.";
const VERIFY_TTL_SECS: i64 = 30 * 24 * 60 * 60;
const CLOCK_SKEW_SECS: i64 = 5 * 60;

const PROVIDER_LEMON: &str = "lemonsqueezy";
const PROVIDER_PATCHTRAY: &str = "patchtray";

// Public verification keys only. Keeping the previous key in this map during a
// signing-key rotation lets already-issued offline leases remain valid until
// their own expiration time.
#[cfg(debug_assertions)]
const DEV_PUBLIC_KEY_HEX: &str = "c02dccba403c84da64d0f6ab101f33954488143f587f69cd08a4cba544d8e7ea";
#[cfg(debug_assertions)]
const STAGING_PUBLIC_KEY_HEX: &str =
    "31506c24c1f10957d86822afdeee7bbac0958909f0f6a35f51c81e5b7a5d005d";
const PRODUCTION_PUBLIC_KEY_HEX: &str =
    "20946d144d3d050f3501752ef036755c6dddb3d6dc201ba2901caafc656e9b93";

#[cfg(test)]
const TEST_PUBLIC_KEY_HEX: &str =
    "463d087a6a3a2d7e851fefae3b15d708e311509e5b4deedbf5e160ab5d647724";

fn legacy_schema_version() -> u32 {
    1
}

fn legacy_provider() -> String {
    PROVIDER_LEMON.to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LocalLicenseState {
    #[serde(default = "legacy_schema_version")]
    pub schema_version: u32,
    #[serde(default = "legacy_provider")]
    pub provider: String,
    pub license_key: String,
    pub instance_id: String,
    pub machine_uid: String,
    pub customer_name: Option<String>,
    pub customer_email: Option<String>,
    pub product_name: Option<String>,
    pub status: String,
    pub activated_at: i64,
    pub last_verified_at: i64,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub device_hash: Option<String>,
    #[serde(default)]
    pub lease: Option<String>,
    #[serde(default)]
    pub max_activations: Option<u32>,
    #[serde(default)]
    pub refresh_after: Option<i64>,
    #[serde(default)]
    pub valid_until: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LicenseInfo {
    pub edition: String,
    pub is_pro: bool,
    pub provider: Option<String>,
    pub customer_name: Option<String>,
    pub customer_email: Option<String>,
    pub product_name: Option<String>,
    pub status: Option<String>,
    pub last_verified_at: Option<i64>,
    pub max_activations: Option<u32>,
    pub refresh_after: Option<i64>,
    pub valid_until: Option<i64>,
}

impl LicenseInfo {
    pub fn free() -> Self {
        Self {
            edition: "PatchTray Free".into(),
            is_pro: false,
            provider: None,
            customer_name: None,
            customer_email: None,
            product_name: None,
            status: None,
            last_verified_at: None,
            max_activations: None,
            refresh_after: None,
            valid_until: None,
        }
    }

    pub fn from_state(state: &LocalLicenseState) -> Self {
        let now = now_unix();
        let is_pro = is_entitled_at(state, now);
        let status = if state.provider == PROVIDER_PATCHTRAY {
            match state
                .lease
                .as_deref()
                .and_then(|lease| verify_lease(lease).ok())
            {
                Some(payload) if now > payload.exp => "offline_grace_expired".to_string(),
                Some(payload) if payload.st != "active" => payload.st,
                Some(_) if is_pro => "active".to_string(),
                Some(_) => "invalid".to_string(),
                None => "invalid_lease".to_string(),
            }
        } else {
            state.status.clone()
        };

        Self {
            edition: if is_pro {
                "PatchTray Pro".into()
            } else {
                "PatchTray Free".into()
            },
            is_pro,
            provider: Some(state.provider.clone()),
            customer_name: state.customer_name.clone(),
            customer_email: state.customer_email.clone(),
            product_name: state
                .product_name
                .clone()
                .or_else(|| Some("PatchTray Pro".into())),
            status: Some(status),
            last_verified_at: Some(state.last_verified_at),
            max_activations: state.max_activations,
            refresh_after: state.refresh_after,
            valid_until: state.valid_until,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct LeasePayload {
    v: u32,
    kid: String,
    lid: String,
    aid: String,
    ent: String,
    dev: String,
    max: u32,
    st: String,
    iat: i64,
    #[serde(rename = "ref")]
    refresh_after: i64,
    exp: i64,
    lexp: Option<i64>,
}

#[derive(Debug)]
pub struct LicenseServiceError {
    message: String,
    code: Option<String>,
}

impl LicenseServiceError {
    fn local(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: None,
        }
    }

    fn api(code: Option<String>, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code,
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self.code.as_deref(),
            Some(
                "license_revoked"
                    | "license_expired"
                    | "license_not_found"
                    | "activation_not_found"
                    | "device_mismatch"
            )
        )
    }
}

impl fmt::Display for LicenseServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

pub fn is_fresh(state: &LocalLicenseState) -> bool {
    if state.provider == PROVIDER_PATCHTRAY {
        state
            .refresh_after
            .map(|refresh_after| now_unix() < refresh_after)
            .unwrap_or(false)
    } else {
        now_unix().saturating_sub(state.last_verified_at) <= VERIFY_TTL_SECS
    }
}

pub fn should_refresh(state: &LocalLicenseState) -> bool {
    // Phase 5: give every released Lemon state one exchange opportunity on app
    // startup, even if its old 30-day validation TTL is still fresh. A
    // successful exchange changes the provider to PatchTray and returns to the
    // normal seven-day lease schedule; a failed exchange falls back to Lemon.
    state.provider == PROVIDER_LEMON || !is_fresh(state)
}

pub fn is_entitled(state: &LocalLicenseState) -> bool {
    is_entitled_at(state, now_unix())
}

fn is_entitled_at(state: &LocalLicenseState, now: i64) -> bool {
    if state.provider != PROVIDER_PATCHTRAY {
        return state.status == "active"
            && now.saturating_sub(state.last_verified_at) <= VERIFY_TTL_SECS;
    }

    let Some(lease) = state.lease.as_deref() else {
        return false;
    };
    let Ok(payload) = verify_lease_at(lease, now) else {
        return false;
    };

    payload.aid == state.instance_id
        && state.device_hash.as_deref() == Some(payload.dev.as_str())
        && state.valid_until == Some(payload.exp)
        && state.refresh_after == Some(payload.refresh_after)
}

pub fn current_machine_uid() -> Result<String, String> {
    machine_uid::get().map_err(|e| e.to_string())
}

fn device_id_for_machine(machine_uid: &str) -> String {
    let digest = Sha256::digest(machine_uid.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn load_local_license(path: &Path) -> Result<Option<LocalLicenseState>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let encrypted = fs::read(path).map_err(|e| e.to_string())?;
    let plain = dpapi_unprotect(&encrypted)?;
    let state: LocalLicenseState = serde_json::from_slice(&plain).map_err(|e| e.to_string())?;
    if state.machine_uid != current_machine_uid()? {
        return Err("license hardware fingerprint mismatch".into());
    }
    if state.provider == PROVIDER_PATCHTRAY {
        if state.schema_version != LOCAL_STATE_SCHEMA_VERSION {
            return Err("unsupported local license schema".into());
        }
        let lease = state
            .lease
            .as_deref()
            .ok_or("stored license has no lease")?;
        verify_lease(lease)?;
    }
    Ok(Some(state))
}

pub fn save_local_license(path: &Path, state: &LocalLicenseState) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let plain = serde_json::to_vec_pretty(state).map_err(|e| e.to_string())?;
    let encrypted = dpapi_protect(&plain)?;
    fs::write(path, encrypted).map_err(|e| e.to_string())
}

pub fn delete_local_license(path: &Path) -> Result<(), String> {
    if path.exists() {
        fs::remove_file(path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn activate_license(license_key: &str) -> Result<LocalLicenseState, LicenseServiceError> {
    if license_key.trim().to_ascii_uppercase().starts_with("PT-") {
        activate_patchtray_license(license_key.trim())
    } else {
        activate_lemon_license(license_key.trim())
    }
}

pub fn validate_license(
    state: &LocalLicenseState,
) -> Result<LocalLicenseState, LicenseServiceError> {
    if state.provider == PROVIDER_PATCHTRAY {
        validate_patchtray_license(state)
    } else {
        validate_lemon_license(state)
    }
}

pub fn deactivate_license(state: &LocalLicenseState) -> Result<(), LicenseServiceError> {
    if state.provider == PROVIDER_PATCHTRAY {
        deactivate_patchtray_license(state)
    } else {
        deactivate_lemon_license(state)
    }
}

fn patchtray_api_base() -> String {
    if let Ok(value) = std::env::var("PATCHTRAY_LICENSE_API_BASE") {
        let trimmed = value.trim().trim_end_matches('/');
        if trimmed.starts_with("https://") || trimmed.starts_with("http://127.0.0.1") {
            return trimmed.to_string();
        }
    }
    option_env!("PATCHTRAY_LICENSE_API_BASE")
        .map(|value| value.trim_end_matches('/').to_string())
        .unwrap_or_else(|| {
            if cfg!(debug_assertions) {
                PATCHTRAY_STAGING_API_BASE.to_string()
            } else {
                PATCHTRAY_PRODUCTION_API_BASE.to_string()
            }
        })
}

#[derive(Serialize)]
struct ActivateRequest<'a> {
    license_key: &'a str,
    device_id: &'a str,
    device_label: &'a str,
    app_version: &'a str,
    os_version: &'a str,
}

#[derive(Serialize)]
struct ValidateRequest<'a> {
    license_key: &'a str,
    activation_id: &'a str,
    device_id: &'a str,
    app_version: &'a str,
}

#[derive(Serialize)]
struct DeactivateRequest<'a> {
    license_key: &'a str,
    activation_id: &'a str,
    device_id: &'a str,
}

#[derive(Serialize)]
struct LemonMigrationRequest<'a> {
    license_key: &'a str,
    instance_id: &'a str,
    device_id: &'a str,
    device_label: &'a str,
    app_version: &'a str,
    os_version: &'a str,
}

#[derive(Deserialize)]
struct LeaseResponse {
    ok: bool,
    lease: String,
    activation_id: String,
    device_hash: String,
    license: LicenseResponseSummary,
    policy: LeasePolicy,
}

#[derive(Deserialize)]
struct LemonMigrationResponse {
    license_key: String,
    #[serde(flatten)]
    lease: LeaseResponse,
}

#[derive(Deserialize)]
struct LicenseResponseSummary {
    status: String,
    entitlement: String,
    max_activations: u32,
    expires_at: Option<i64>,
    customer_email_masked: Option<String>,
}

#[derive(Deserialize)]
struct LeasePolicy {
    issued_at: i64,
    refresh_after: i64,
    valid_until: i64,
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: ApiErrorBody,
}

#[derive(Deserialize)]
struct ApiErrorBody {
    code: String,
    message: String,
}

fn patchtray_post<T: Serialize>(
    path: &str,
    body: &T,
) -> Result<reqwest::blocking::Response, LicenseServiceError> {
    reqwest::blocking::Client::new()
        .post(format!("{}{path}", patchtray_api_base()))
        .json(body)
        .send()
        .map_err(|_| {
            LicenseServiceError::local(
                "PatchTray could not reach the license service. Your existing offline lease is unchanged.",
            )
        })
}

fn parse_patchtray_response(
    response: reqwest::blocking::Response,
) -> Result<LeaseResponse, LicenseServiceError> {
    if response.status().is_success() {
        let parsed = response.json::<LeaseResponse>().map_err(|_| {
            LicenseServiceError::local("The license service returned an unreadable response.")
        })?;
        if !parsed.ok {
            return Err(LicenseServiceError::local(
                "The license service did not confirm the request.",
            ));
        }
        return Ok(parsed);
    }

    let status = response.status();
    let parsed = response.json::<ErrorEnvelope>().ok();
    let code = parsed.as_ref().map(|body| body.error.code.clone());
    let message = parsed
        .map(|body| body.error.message)
        .unwrap_or_else(|| match status.as_u16() {
            429 => "Too many license attempts. Wait a minute and try again.".to_string(),
            500..=599 => "The license service is temporarily unavailable.".to_string(),
            _ => "The license request was rejected.".to_string(),
        });
    Err(LicenseServiceError::api(code, message))
}

fn parse_lemon_migration_response(
    response: reqwest::blocking::Response,
) -> Result<LemonMigrationResponse, LicenseServiceError> {
    if response.status().is_success() {
        let parsed = response.json::<LemonMigrationResponse>().map_err(|_| {
            LicenseServiceError::local("The migration service returned an unreadable response.")
        })?;
        if !parsed.lease.ok {
            return Err(LicenseServiceError::local(
                "The migration service did not confirm the request.",
            ));
        }
        return Ok(parsed);
    }

    let status = response.status();
    let parsed = response.json::<ErrorEnvelope>().ok();
    Err(LicenseServiceError::api(
        parsed.as_ref().map(|body| body.error.code.clone()),
        parsed
            .map(|body| body.error.message)
            .unwrap_or_else(|| match status.as_u16() {
                429 => "Too many migration attempts. Wait a minute and try again.".to_string(),
                500..=599 => "Legacy-license migration is temporarily unavailable.".to_string(),
                _ => "The legacy license could not be migrated.".to_string(),
            }),
    ))
}

fn activate_patchtray_license(license_key: &str) -> Result<LocalLicenseState, LicenseServiceError> {
    let machine_uid = current_machine_uid().map_err(LicenseServiceError::local)?;
    let device_id = device_id_for_machine(&machine_uid);
    let device_label = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows Desktop".into());
    let response = patchtray_post(
        "/v1/licenses/activate",
        &ActivateRequest {
            license_key,
            device_id: &device_id,
            device_label: &device_label,
            app_version: env!("CARGO_PKG_VERSION"),
            os_version: std::env::consts::OS,
        },
    )?;
    state_from_lease_response(
        license_key,
        machine_uid,
        device_id,
        parse_patchtray_response(response)?,
    )
}

fn validate_patchtray_license(
    state: &LocalLicenseState,
) -> Result<LocalLicenseState, LicenseServiceError> {
    let device_id = state.device_id.as_deref().ok_or_else(|| {
        LicenseServiceError::local("The stored license is missing its device identifier.")
    })?;
    let response = patchtray_post(
        "/v1/licenses/validate",
        &ValidateRequest {
            license_key: &state.license_key,
            activation_id: &state.instance_id,
            device_id,
            app_version: env!("CARGO_PKG_VERSION"),
        },
    )?;
    let mut updated = state_from_lease_response(
        &state.license_key,
        state.machine_uid.clone(),
        device_id.to_string(),
        parse_patchtray_response(response)?,
    )?;
    updated.activated_at = state.activated_at;
    updated.customer_name = state.customer_name.clone();
    Ok(updated)
}

fn deactivate_patchtray_license(state: &LocalLicenseState) -> Result<(), LicenseServiceError> {
    let device_id = state.device_id.as_deref().ok_or_else(|| {
        LicenseServiceError::local("The stored license is missing its device identifier.")
    })?;
    let response = patchtray_post(
        "/v1/licenses/deactivate",
        &DeactivateRequest {
            license_key: &state.license_key,
            activation_id: &state.instance_id,
            device_id,
        },
    )?;
    if response.status().is_success() {
        Ok(())
    } else {
        let status = response.status();
        let parsed = response.json::<ErrorEnvelope>().ok();
        Err(LicenseServiceError::api(
            parsed.as_ref().map(|body| body.error.code.clone()),
            parsed.map(|body| body.error.message).unwrap_or_else(|| {
                format!("The license service rejected deactivation ({status}).")
            }),
        ))
    }
}

fn state_from_lease_response(
    license_key: &str,
    machine_uid: String,
    device_id: String,
    response: LeaseResponse,
) -> Result<LocalLicenseState, LicenseServiceError> {
    let now = now_unix();
    let payload = verify_lease_at(&response.lease, now).map_err(LicenseServiceError::local)?;
    if payload.aid != response.activation_id
        || payload.dev != response.device_hash
        || payload.st != response.license.status
        || payload.ent != response.license.entitlement
        || payload.max != response.license.max_activations
        || payload.lexp != response.license.expires_at
        || payload.iat != response.policy.issued_at
        || payload.refresh_after != response.policy.refresh_after
        || payload.exp != response.policy.valid_until
    {
        return Err(LicenseServiceError::local(
            "The signed lease did not match the license-service response.",
        ));
    }

    Ok(LocalLicenseState {
        schema_version: LOCAL_STATE_SCHEMA_VERSION,
        provider: PROVIDER_PATCHTRAY.to_string(),
        license_key: license_key.to_string(),
        instance_id: response.activation_id,
        machine_uid,
        customer_name: None,
        customer_email: response.license.customer_email_masked,
        product_name: Some("PatchTray Pro".into()),
        status: response.license.status,
        activated_at: now,
        last_verified_at: payload.iat,
        device_id: Some(device_id),
        device_hash: Some(response.device_hash),
        lease: Some(response.lease),
        max_activations: Some(response.license.max_activations),
        refresh_after: Some(response.policy.refresh_after),
        valid_until: Some(response.policy.valid_until),
    })
}

fn state_from_lemon_migration_response(
    legacy: &LocalLicenseState,
    device_id: String,
    response: LemonMigrationResponse,
) -> Result<LocalLicenseState, LicenseServiceError> {
    let mut migrated = state_from_lease_response(
        &response.license_key,
        legacy.machine_uid.clone(),
        device_id,
        response.lease,
    )?;
    migrated.activated_at = legacy.activated_at;
    migrated.customer_name = legacy.customer_name.clone();
    Ok(migrated)
}

fn trusted_public_key_hex(kid: &str) -> Option<&'static str> {
    match kid {
        #[cfg(debug_assertions)]
        "dev-2026-07" => Some(DEV_PUBLIC_KEY_HEX),
        #[cfg(debug_assertions)]
        "staging-2026-07" => Some(STAGING_PUBLIC_KEY_HEX),
        "production-2026-07" => Some(PRODUCTION_PUBLIC_KEY_HEX),
        #[cfg(test)]
        "test-fixed" => Some(TEST_PUBLIC_KEY_HEX),
        _ => None,
    }
}

fn decode_hex_32(value: &str) -> Result<[u8; 32], String> {
    if value.len() != 64 {
        return Err("trusted lease key has the wrong length".into());
    }
    let mut bytes = [0u8; 32];
    for (index, pair) in value.as_bytes().chunks_exact(2).enumerate() {
        let text = std::str::from_utf8(pair).map_err(|_| "trusted lease key is not UTF-8")?;
        bytes[index] =
            u8::from_str_radix(text, 16).map_err(|_| "trusted lease key is not hexadecimal")?;
    }
    Ok(bytes)
}

fn verify_lease(lease: &str) -> Result<LeasePayload, String> {
    let mut parts = lease.split('.');
    let encoded_payload = parts.next().ok_or("lease is missing its payload")?;
    let encoded_signature = parts.next().ok_or("lease is missing its signature")?;
    if encoded_payload.is_empty() || encoded_signature.is_empty() || parts.next().is_some() {
        return Err("lease must contain exactly two non-empty parts".into());
    }

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(encoded_payload)
        .map_err(|_| "lease payload is not valid base64url")?;
    let payload: LeasePayload =
        serde_json::from_slice(&payload_bytes).map_err(|_| "lease payload is not valid JSON")?;
    if payload.v != LEASE_SCHEMA_VERSION {
        return Err("unsupported lease schema version".into());
    }

    let public_key_hex = trusted_public_key_hex(&payload.kid)
        .ok_or_else(|| "lease uses an unknown signing key".to_string())?;
    let verifying_key = VerifyingKey::from_bytes(&decode_hex_32(public_key_hex)?)
        .map_err(|_| "trusted lease key is invalid")?;
    let signature_bytes = URL_SAFE_NO_PAD
        .decode(encoded_signature)
        .map_err(|_| "lease signature is not valid base64url")?;
    let signature = Signature::from_slice(&signature_bytes)
        .map_err(|_| "lease signature has the wrong length")?;
    let message = format!("{LEASE_DOMAIN_PREFIX}{encoded_payload}");
    verifying_key
        .verify(message.as_bytes(), &signature)
        .map_err(|_| "lease signature is invalid")?;

    Ok(payload)
}

fn verify_lease_at(lease: &str, now: i64) -> Result<LeasePayload, String> {
    let payload = verify_lease(lease)?;
    if payload.ent != "pro" {
        return Err("lease does not grant the Pro entitlement".into());
    }
    if payload.st != "active" {
        return Err(format!("license status is {}", payload.st));
    }
    if payload.iat > now.saturating_add(CLOCK_SKEW_SECS) {
        return Err("lease issue time is in the future".into());
    }
    if now > payload.exp || payload.lexp.is_some_and(|expires| now > expires) {
        return Err("offline lease has expired".into());
    }
    Ok(payload)
}

fn activate_lemon_license(license_key: &str) -> Result<LocalLicenseState, LicenseServiceError> {
    let legacy = activate_lemon_license_legacy(license_key)?;
    // Migration is deliberately opportunistic. Until the server-side window is
    // enabled (and during a transient outage), a freshly activated Lemon key
    // must continue working exactly as it did in the released client.
    Ok(migrate_lemon_license(&legacy).unwrap_or(legacy))
}

fn activate_lemon_license_legacy(
    license_key: &str,
) -> Result<LocalLicenseState, LicenseServiceError> {
    let instance_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows Desktop".into());
    let response = reqwest::blocking::Client::new()
        .post(format!("{LEMON_API_BASE}/activate"))
        .form(&[
            ("license_key", license_key),
            ("instance_name", instance_name.as_str()),
        ])
        .send()
        .map_err(|_| LicenseServiceError::local("Could not reach Lemon Squeezy."))?
        .error_for_status()
        .map_err(|_| LicenseServiceError::local("Lemon Squeezy rejected the activation."))?
        .json::<serde_json::Value>()
        .map_err(|_| {
            LicenseServiceError::local("Lemon Squeezy returned an unreadable response.")
        })?;

    if !response
        .get("activated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Err(LicenseServiceError::local(
            response
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("license activation failed"),
        ));
    }

    let now = now_unix();
    Ok(LocalLicenseState {
        schema_version: 1,
        provider: PROVIDER_LEMON.to_string(),
        license_key: license_key.to_string(),
        instance_id: response
            .pointer("/instance/id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        machine_uid: current_machine_uid().map_err(LicenseServiceError::local)?,
        customer_name: response
            .pointer("/license_key/customer_name")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        customer_email: response
            .pointer("/license_key/customer_email")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        product_name: response
            .pointer("/meta/product_name")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        status: response
            .pointer("/license_key/status")
            .and_then(|v| v.as_str())
            .unwrap_or("active")
            .to_string(),
        activated_at: now,
        last_verified_at: now,
        device_id: None,
        device_hash: None,
        lease: None,
        max_activations: None,
        refresh_after: None,
        valid_until: None,
    })
}

fn validate_lemon_license(
    state: &LocalLicenseState,
) -> Result<LocalLicenseState, LicenseServiceError> {
    // A successful response is verified before this function returns, so the
    // caller replaces encrypted local state only after it holds a valid signed
    // PatchTray lease. Any exchange failure falls through to the old provider
    // for the duration of the migration window.
    if let Ok(migrated) = migrate_lemon_license(state) {
        return Ok(migrated);
    }
    validate_lemon_license_legacy(state)
}

fn validate_lemon_license_legacy(
    state: &LocalLicenseState,
) -> Result<LocalLicenseState, LicenseServiceError> {
    let response = reqwest::blocking::Client::new()
        .post(format!("{LEMON_API_BASE}/validate"))
        .form(&[
            ("license_key", state.license_key.as_str()),
            ("instance_id", state.instance_id.as_str()),
        ])
        .send()
        .map_err(|_| LicenseServiceError::local("Could not reach Lemon Squeezy."))?
        .error_for_status()
        .map_err(|_| LicenseServiceError::local("Lemon Squeezy rejected validation."))?
        .json::<serde_json::Value>()
        .map_err(|_| {
            LicenseServiceError::local("Lemon Squeezy returned an unreadable response.")
        })?;

    if !response
        .get("valid")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Err(LicenseServiceError::api(
            Some("license_not_found".into()),
            "license is no longer valid",
        ));
    }

    let mut updated = state.clone();
    updated.status = response
        .pointer("/license_key/status")
        .and_then(|v| v.as_str())
        .unwrap_or(&state.status)
        .to_string();
    updated.customer_name = response
        .pointer("/license_key/customer_name")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or(updated.customer_name);
    updated.customer_email = response
        .pointer("/license_key/customer_email")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or(updated.customer_email);
    updated.product_name = response
        .pointer("/meta/product_name")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or(updated.product_name);
    updated.last_verified_at = now_unix();
    Ok(updated)
}

fn migrate_lemon_license(
    state: &LocalLicenseState,
) -> Result<LocalLicenseState, LicenseServiceError> {
    let device_id = device_id_for_machine(&state.machine_uid);
    let device_label = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows Desktop".into());
    let response = patchtray_post(
        "/v1/licenses/migrate/lemon",
        &LemonMigrationRequest {
            license_key: &state.license_key,
            instance_id: &state.instance_id,
            device_id: &device_id,
            device_label: &device_label,
            app_version: env!("CARGO_PKG_VERSION"),
            os_version: std::env::consts::OS,
        },
    )?;
    state_from_lemon_migration_response(state, device_id, parse_lemon_migration_response(response)?)
}

fn deactivate_lemon_license(state: &LocalLicenseState) -> Result<(), LicenseServiceError> {
    reqwest::blocking::Client::new()
        .post(format!("{LEMON_API_BASE}/deactivate"))
        .form(&[
            ("license_key", state.license_key.as_str()),
            ("instance_id", state.instance_id.as_str()),
        ])
        .send()
        .map_err(|_| LicenseServiceError::local("Could not reach Lemon Squeezy."))?
        .error_for_status()
        .map_err(|_| LicenseServiceError::local("Lemon Squeezy rejected deactivation."))?;
    Ok(())
}

#[cfg(windows)]
fn dpapi_protect(data: &[u8]) -> Result<Vec<u8>, String> {
    use windows::core::w;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &in_blob,
            w!("PatchTray License"),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|e| e.to_string())?;
        let bytes = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        let _ = LocalFree(HLOCAL(out_blob.pbData as _));
        Ok(bytes)
    }
}

#[cfg(windows)]
fn dpapi_unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|e| e.to_string())?;
        let bytes = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        let _ = LocalFree(HLOCAL(out_blob.pbData as _));
        Ok(bytes)
    }
}

#[cfg(not(windows))]
fn dpapi_protect(data: &[u8]) -> Result<Vec<u8>, String> {
    Ok(data.to_vec())
}

#[cfg(not(windows))]
fn dpapi_unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    Ok(data.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_LEASE: &str = "eyJ2IjoxLCJraWQiOiJ0ZXN0LWZpeGVkIiwibGlkIjoibGljXzAwMDAwMDAwLTAwMDAtNDAwMC04MDAwLTAwMDAwMDAwMDAwMSIsImFpZCI6ImFjdF8wMDAwMDAwMC0wMDAwLTQwMDAtODAwMC0wMDAwMDAwMDAwMDEiLCJlbnQiOiJwcm8iLCJkZXYiOiI5YTdmM2MyZTFkMGI4YTVmNGUzZDJjMWIwYTlmOGU3ZDZjNWI0YTM5MjgxNzA2ZjVlNGQzYzJiMWEwOTE4MjczIiwibWF4IjoyLCJzdCI6ImFjdGl2ZSIsImlhdCI6MTc4Mjk1MDQwMCwicmVmIjoxNzgzNTU1MjAwLCJleHAiOjE3ODU1NDI0MDAsImxleHAiOm51bGx9.MDL5RDnPmX9gSBZZWn1F5itZ6jaMfWYXLTDNzMVEZdzflsr0n_cOo-hSlSxUyOQXGIEvgMSpVayUcmQwkK6GAg";
    const TAMPERED_SIGNATURE: &str = "eyJ2IjoxLCJraWQiOiJ0ZXN0LWZpeGVkIiwibGlkIjoibGljXzAwMDAwMDAwLTAwMDAtNDAwMC04MDAwLTAwMDAwMDAwMDAwMSIsImFpZCI6ImFjdF8wMDAwMDAwMC0wMDAwLTQwMDAtODAwMC0wMDAwMDAwMDAwMDEiLCJlbnQiOiJwcm8iLCJkZXYiOiI5YTdmM2MyZTFkMGI4YTVmNGUzZDJjMWIwYTlmOGU3ZDZjNWI0YTM5MjgxNzA2ZjVlNGQzYzJiMWEwOTE4MjczIiwibWF4IjoyLCJzdCI6ImFjdGl2ZSIsImlhdCI6MTc4Mjk1MDQwMCwicmVmIjoxNzgzNTU1MjAwLCJleHAiOjE3ODU1NDI0MDAsImxleHAiOm51bGx9.MTL5RDnPmX9gSBZZWn1F5itZ6jaMfWYXLTDNzMVEZdzflsr0n_cOo-hSlSxUyOQXGIEvgMSpVayUcmQwkK6GAg";
    const EXPIRED_LEASE: &str = "eyJ2IjoxLCJraWQiOiJ0ZXN0LWZpeGVkIiwibGlkIjoibGljXzAwMDAwMDAwLTAwMDAtNDAwMC04MDAwLTAwMDAwMDAwMDAwMSIsImFpZCI6ImFjdF8wMDAwMDAwMC0wMDAwLTQwMDAtODAwMC0wMDAwMDAwMDAwMDEiLCJlbnQiOiJwcm8iLCJkZXYiOiI5YTdmM2MyZTFkMGI4YTVmNGUzZDJjMWIwYTlmOGU3ZDZjNWI0YTM5MjgxNzA2ZjVlNGQzYzJiMWEwOTE4MjczIiwibWF4IjoyLCJzdCI6ImFjdGl2ZSIsImlhdCI6MTc3Nzc2NjQwMCwicmVmIjoxNzgzNTU1MjAwLCJleHAiOjE3ODI5NTAzOTksImxleHAiOm51bGx9.RolAuAmujaN9Pk-RLDf-Hsbu6_UV-Bx3TBB5REshhUPBgJ7G0X2xUM-s01lAw8u7ji4Yexqy85RZhN50-GFoCw";

    #[test]
    fn verifies_cross_language_vector() {
        let payload = verify_lease_at(VALID_LEASE, 1_782_950_460).unwrap();
        assert_eq!(payload.ent, "pro");
        assert_eq!(payload.exp, 1_785_542_400);
    }

    #[test]
    fn rejects_tampered_signature() {
        assert!(verify_lease_at(TAMPERED_SIGNATURE, 1_782_950_460).is_err());
    }

    #[test]
    fn rejects_expired_lease() {
        assert!(verify_lease_at(EXPIRED_LEASE, 1_782_950_460).is_err());
    }

    #[test]
    fn old_local_state_defaults_to_lemon_provider() {
        let state: LocalLicenseState = serde_json::from_value(serde_json::json!({
            "license_key": "legacy-key",
            "instance_id": "instance",
            "machine_uid": "machine",
            "customer_name": null,
            "customer_email": null,
            "product_name": "PatchTray Pro",
            "status": "active",
            "activated_at": 1,
            "last_verified_at": 1
        }))
        .unwrap();
        assert_eq!(state.schema_version, 1);
        assert_eq!(state.provider, PROVIDER_LEMON);
        assert!(should_refresh(&state));
    }

    #[test]
    fn released_lemon_state_upgrades_to_verified_patchtray_state() {
        let legacy: LocalLicenseState = serde_json::from_value(serde_json::json!({
            "license_key": "legacy-key",
            "instance_id": "legacy-instance",
            "machine_uid": "machine",
            "customer_name": "Legacy Customer",
            "customer_email": "legacy@example.com",
            "product_name": "PatchTray Pro",
            "status": "active",
            "activated_at": 123,
            "last_verified_at": 456
        }))
        .unwrap();
        let payload = verify_lease(VALID_LEASE).unwrap();
        let migrated = state_from_lemon_migration_response(
            &legacy,
            "00".repeat(32),
            LemonMigrationResponse {
                license_key: "PT-MIGRATED-KEY".into(),
                lease: LeaseResponse {
                    ok: true,
                    lease: VALID_LEASE.into(),
                    activation_id: payload.aid.clone(),
                    device_hash: payload.dev.clone(),
                    license: LicenseResponseSummary {
                        status: payload.st.clone(),
                        entitlement: payload.ent.clone(),
                        max_activations: payload.max,
                        expires_at: payload.lexp,
                        customer_email_masked: Some("l***@example.com".into()),
                    },
                    policy: LeasePolicy {
                        issued_at: payload.iat,
                        refresh_after: payload.refresh_after,
                        valid_until: payload.exp,
                    },
                },
            },
        )
        .unwrap();

        assert_eq!(migrated.schema_version, LOCAL_STATE_SCHEMA_VERSION);
        assert_eq!(migrated.provider, PROVIDER_PATCHTRAY);
        assert_eq!(migrated.license_key, "PT-MIGRATED-KEY");
        assert_eq!(migrated.instance_id, payload.aid);
        assert_eq!(migrated.customer_name.as_deref(), Some("Legacy Customer"));
        assert_eq!(migrated.activated_at, 123);
        assert_eq!(migrated.lease.as_deref(), Some(VALID_LEASE));
    }

    #[test]
    fn patchtray_entitlement_requires_matching_signed_state() {
        let payload = verify_lease(VALID_LEASE).unwrap();
        let state = LocalLicenseState {
            schema_version: LOCAL_STATE_SCHEMA_VERSION,
            provider: PROVIDER_PATCHTRAY.into(),
            license_key: "PT-TEST".into(),
            instance_id: payload.aid.clone(),
            machine_uid: "machine".into(),
            customer_name: None,
            customer_email: None,
            product_name: Some("PatchTray Pro".into()),
            status: "active".into(),
            activated_at: payload.iat,
            last_verified_at: payload.iat,
            device_id: Some("00".repeat(32)),
            device_hash: Some(payload.dev.clone()),
            lease: Some(VALID_LEASE.into()),
            max_activations: Some(payload.max),
            refresh_after: Some(payload.refresh_after),
            valid_until: Some(payload.exp),
        };
        assert!(is_entitled_at(&state, 1_782_950_460));

        let mut mismatched = state;
        mismatched.device_hash = Some("00".repeat(32));
        assert!(!is_entitled_at(&mismatched, 1_782_950_460));
    }

    #[test]
    #[ignore = "creates and deactivates a real staging activation"]
    fn staging_activation_validation_and_deactivation() {
        let key_path = std::env::var("PATCHTRAY_E2E_LICENSE_FILE")
            .expect("PATCHTRAY_E2E_LICENSE_FILE must point to a temporary key file");
        let key = fs::read_to_string(key_path).expect("read temporary staging key");
        std::env::set_var("PATCHTRAY_LICENSE_API_BASE", PATCHTRAY_STAGING_API_BASE);

        let activated = activate_patchtray_license(key.trim()).expect("activate staging license");
        assert!(is_entitled(&activated));
        assert_eq!(activated.provider, PROVIDER_PATCHTRAY);
        assert_eq!(activated.schema_version, LOCAL_STATE_SCHEMA_VERSION);

        let refreshed = validate_patchtray_license(&activated).expect("refresh staging lease");
        assert!(is_entitled(&refreshed));
        assert_eq!(refreshed.instance_id, activated.instance_id);

        deactivate_patchtray_license(&refreshed).expect("deactivate staging license");
    }
}
