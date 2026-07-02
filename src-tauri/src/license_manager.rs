use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const LEMON_API_BASE: &str = "https://api.lemonsqueezy.com/v1/licenses";
const VERIFY_TTL_SECS: i64 = 30 * 24 * 60 * 60;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LocalLicenseState {
    pub license_key: String,
    pub instance_id: String,
    pub machine_uid: String,
    pub customer_name: Option<String>,
    pub customer_email: Option<String>,
    pub product_name: Option<String>,
    pub status: String,
    pub activated_at: i64,
    pub last_verified_at: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct LicenseInfo {
    pub edition: String,
    pub is_pro: bool,
    pub customer_name: Option<String>,
    pub customer_email: Option<String>,
    pub product_name: Option<String>,
    pub status: Option<String>,
    pub last_verified_at: Option<i64>,
}

impl LicenseInfo {
    pub fn free() -> Self {
        Self {
            edition: "PatchTray Free".into(),
            is_pro: false,
            customer_name: None,
            customer_email: None,
            product_name: None,
            status: None,
            last_verified_at: None,
        }
    }
}

impl From<&LocalLicenseState> for LicenseInfo {
    fn from(state: &LocalLicenseState) -> Self {
        Self {
            edition: "PatchTray Pro".into(),
            is_pro: true,
            customer_name: state.customer_name.clone(),
            customer_email: state.customer_email.clone(),
            product_name: state.product_name.clone().or_else(|| Some("PatchTray Pro".into())),
            status: Some(state.status.clone()),
            last_verified_at: Some(state.last_verified_at),
        }
    }
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

pub fn is_fresh(state: &LocalLicenseState) -> bool {
    now_unix().saturating_sub(state.last_verified_at) <= VERIFY_TTL_SECS
}

pub fn current_machine_uid() -> Result<String, String> {
    machine_uid::get().map_err(|e| e.to_string())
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

pub fn activate_license(license_key: &str) -> Result<LocalLicenseState, String> {
    let instance_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows Desktop".into());
    let response = reqwest::blocking::Client::new()
        .post(format!("{LEMON_API_BASE}/activate"))
        .form(&[("license_key", license_key), ("instance_name", instance_name.as_str())])
        .send()
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .json::<serde_json::Value>()
        .map_err(|e| e.to_string())?;

    if !response.get("activated").and_then(|v| v.as_bool()).unwrap_or(false) {
        return Err(response
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("license activation failed")
            .to_string());
    }

    let now = now_unix();
    Ok(LocalLicenseState {
        license_key: license_key.to_string(),
        instance_id: response.pointer("/instance/id").and_then(|v| v.as_str()).unwrap_or_default().to_string(),
        machine_uid: current_machine_uid()?,
        customer_name: response.pointer("/license_key/customer_name").and_then(|v| v.as_str()).map(str::to_string),
        customer_email: response.pointer("/license_key/customer_email").and_then(|v| v.as_str()).map(str::to_string),
        product_name: response.pointer("/meta/product_name").and_then(|v| v.as_str()).map(str::to_string),
        status: response.pointer("/license_key/status").and_then(|v| v.as_str()).unwrap_or("active").to_string(),
        activated_at: now,
        last_verified_at: now,
    })
}

pub fn validate_license(state: &LocalLicenseState) -> Result<LocalLicenseState, String> {
    let response = reqwest::blocking::Client::new()
        .post(format!("{LEMON_API_BASE}/validate"))
        .form(&[("license_key", state.license_key.as_str()), ("instance_id", state.instance_id.as_str())])
        .send()
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .json::<serde_json::Value>()
        .map_err(|e| e.to_string())?;

    if !response.get("valid").and_then(|v| v.as_bool()).unwrap_or(false) {
        return Err("license is no longer valid".into());
    }

    let mut updated = state.clone();
    updated.status = response.pointer("/license_key/status").and_then(|v| v.as_str()).unwrap_or(&state.status).to_string();
    updated.customer_name = response.pointer("/license_key/customer_name").and_then(|v| v.as_str()).map(str::to_string).or(updated.customer_name);
    updated.customer_email = response.pointer("/license_key/customer_email").and_then(|v| v.as_str()).map(str::to_string).or(updated.customer_email);
    updated.product_name = response.pointer("/meta/product_name").and_then(|v| v.as_str()).map(str::to_string).or(updated.product_name);
    updated.last_verified_at = now_unix();
    Ok(updated)
}

pub fn deactivate_license(state: &LocalLicenseState) -> Result<(), String> {
    reqwest::blocking::Client::new()
        .post(format!("{LEMON_API_BASE}/deactivate"))
        .form(&[("license_key", state.license_key.as_str()), ("instance_id", state.instance_id.as_str())])
        .send()
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(windows)]
fn dpapi_protect(data: &[u8]) -> Result<Vec<u8>, String> {
    use windows::core::w;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};

    let in_blob = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(&in_blob, w!("PatchTray License"), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out_blob)
            .map_err(|e| e.to_string())?;
        let bytes = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        let _ = LocalFree(HLOCAL(out_blob.pbData as _));
        Ok(bytes)
    }
}

#[cfg(windows)]
fn dpapi_unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};

    let in_blob = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(&in_blob, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out_blob)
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
