#![deny(unsafe_op_in_unsafe_fn)]
#![deny(missing_docs)]

//! Validated runtime trust policy, allowed host definitions, and key material ring types.

use crate::payload::ApprovedUrl;
use crate::FatalErrorCode;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;

/// Maximum payload byte capacity supported by v1 safety limits (500 MB decimal).
pub const MAX_V1_PAYLOAD_CAP_BYTES: u64 = 500_000_000;

/// Maximum allowable feed metadata validity window in days.
pub const MAX_V1_FEED_LIFETIME_DAYS: u32 = 92;

/// Maximum allowable clock skew tolerance in seconds (24 hours).
pub const MAX_V1_CLOCK_SKEW_TOLERANCE_SECONDS: i64 = 86_400;

/// A concrete, validated Minisign Ed25519 public key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinisignPublicKey {
    purpose: String,
    key_id: String,
    key_id_bytes: [u8; 8],
    raw_public_key: [u8; 32],
    public_key_b64: String,
}

impl MinisignPublicKey {
    /// Creates a new Minisign public key after verifying exact key ID formatting (16 uppercase hex chars).
    pub fn new(
        purpose: &str,
        key_id: &str,
        raw_public_key: [u8; 32],
    ) -> Result<Self, FatalErrorCode> {
        if key_id.len() != 16
            || !key_id
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, 'A'..='F'))
        {
            return Err(FatalErrorCode::CompiledPolicyInconsistency);
        }

        let mut key_id_bytes = [0u8; 8];
        for i in 0..8 {
            let byte_str = &key_id[i * 2..i * 2 + 2];
            key_id_bytes[i] = u8::from_str_radix(byte_str, 16)
                .map_err(|_| FatalErrorCode::CompiledPolicyInconsistency)?;
        }

        let mut blob = [0u8; 42];
        blob[0] = 0x45;
        blob[1] = 0x64;
        let mut le_key_id = key_id_bytes;
        le_key_id.reverse();
        blob[2..10].copy_from_slice(&le_key_id);
        blob[10..42].copy_from_slice(&raw_public_key);
        let public_key_b64 = BASE64_STANDARD.encode(blob);

        Ok(Self {
            purpose: purpose.to_string(),
            key_id: key_id.to_string(),
            key_id_bytes,
            raw_public_key,
            public_key_b64,
        })
    }

    /// Returns the purpose label for this key.
    pub fn purpose(&self) -> &str {
        &self.purpose
    }

    /// Returns the 16-character uppercase hex key identifier.
    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    /// Returns the 8-byte big-endian key ID.
    pub fn key_id_bytes(&self) -> &[u8; 8] {
        &self.key_id_bytes
    }

    /// Returns the raw 32-byte Ed25519 public key bytes.
    pub fn raw_public_key(&self) -> &[u8; 32] {
        &self.raw_public_key
    }

    /// Returns the canonical Base64 encoded 42-byte key blob.
    pub fn public_key_b64(&self) -> &str {
        &self.public_key_b64
    }
}

/// A trusted keyring containing authorized feed signing keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedKeyring {
    keys_by_id: BTreeMap<String, MinisignPublicKey>,
    keys_by_bytes: BTreeMap<[u8; 8], MinisignPublicKey>,
}

impl FeedKeyring {
    /// Creates a new FeedKeyring containing active and emergency feed keys.
    pub fn new(
        active: MinisignPublicKey,
        emergency: MinisignPublicKey,
    ) -> Result<Self, FatalErrorCode> {
        if active.key_id() == emergency.key_id() {
            return Err(FatalErrorCode::CompiledPolicyInconsistency);
        }

        let mut keys_by_id = BTreeMap::new();
        let mut keys_by_bytes = BTreeMap::new();

        keys_by_bytes.insert(*active.key_id_bytes(), active.clone());
        keys_by_id.insert(active.key_id().to_string(), active);

        keys_by_bytes.insert(*emergency.key_id_bytes(), emergency.clone());
        keys_by_id.insert(emergency.key_id().to_string(), emergency);

        Ok(Self {
            keys_by_id,
            keys_by_bytes,
        })
    }

    /// Looks up a feed public key by its 16-character hex identifier.
    pub fn get_by_id(&self, key_id: &str) -> Option<&MinisignPublicKey> {
        self.keys_by_id.get(key_id)
    }

    /// Looks up a feed public key by its 8-byte identifier.
    pub fn get_by_bytes(&self, key_id_bytes: &[u8; 8]) -> Option<&MinisignPublicKey> {
        self.keys_by_bytes.get(key_id_bytes)
    }

    /// Returns all registered feed keys.
    pub fn all_keys(&self) -> impl Iterator<Item = &MinisignPublicKey> {
        self.keys_by_id.values()
    }
}

/// A trusted keyring containing authorized updater payload keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdaterKeyring {
    keys_by_id: BTreeMap<String, MinisignPublicKey>,
    keys_by_bytes: BTreeMap<[u8; 8], MinisignPublicKey>,
}

impl UpdaterKeyring {
    /// Creates a new UpdaterKeyring containing active and recovery updater keys.
    pub fn new(
        active: MinisignPublicKey,
        recovery: MinisignPublicKey,
    ) -> Result<Self, FatalErrorCode> {
        if active.key_id() == recovery.key_id() {
            return Err(FatalErrorCode::CompiledPolicyInconsistency);
        }

        let mut keys_by_id = BTreeMap::new();
        let mut keys_by_bytes = BTreeMap::new();

        keys_by_bytes.insert(*active.key_id_bytes(), active.clone());
        keys_by_id.insert(active.key_id().to_string(), active);

        keys_by_bytes.insert(*recovery.key_id_bytes(), recovery.clone());
        keys_by_id.insert(recovery.key_id().to_string(), recovery);

        Ok(Self {
            keys_by_id,
            keys_by_bytes,
        })
    }

    /// Looks up an updater public key by its 16-character hex identifier.
    pub fn get_by_id(&self, key_id: &str) -> Option<&MinisignPublicKey> {
        self.keys_by_id.get(key_id)
    }

    /// Looks up an updater public key by its 8-byte identifier.
    pub fn get_by_bytes(&self, key_id_bytes: &[u8; 8]) -> Option<&MinisignPublicKey> {
        self.keys_by_bytes.get(key_id_bytes)
    }

    /// Returns all registered updater keys.
    pub fn all_keys(&self) -> impl Iterator<Item = &MinisignPublicKey> {
        self.keys_by_id.values()
    }
}

fn is_valid_canonical_domain(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if host.starts_with('.') || host.ends_with('.') || host.starts_with('-') || host.ends_with('-')
    {
        return false;
    }
    if host.contains("..") {
        return false;
    }
    for c in host.chars() {
        if !matches!(c, 'a'..='z' | '0'..='9' | '.' | '-') {
            return false;
        }
    }
    true
}

/// Immutable, validated runtime trust policy controlling feed and payload verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimePolicy {
    launcher_version: semver::Version,
    compiled_minimum_app_version: semver::Version,
    payload_cap_bytes: u64,
    allowed_delivery_hosts: Vec<String>,
    feed_keys: FeedKeyring,
    updater_keys: UpdaterKeyring,
    max_feed_lifetime_days: u32,
    clock_skew_tolerance_seconds: i64,
}

impl RuntimePolicy {
    /// Creates a new validated RuntimePolicy after verifying internal consistency against v1 limits.
    pub fn new(
        launcher_version: semver::Version,
        compiled_minimum_app_version: semver::Version,
        payload_cap_bytes: u64,
        allowed_delivery_hosts: Vec<String>,
        feed_keys: FeedKeyring,
        updater_keys: UpdaterKeyring,
        max_feed_lifetime_days: u32,
        clock_skew_tolerance_seconds: i64,
    ) -> Result<Self, FatalErrorCode> {
        if payload_cap_bytes == 0 || payload_cap_bytes > MAX_V1_PAYLOAD_CAP_BYTES {
            return Err(FatalErrorCode::CompiledPolicyInconsistency);
        }
        if allowed_delivery_hosts.is_empty() {
            return Err(FatalErrorCode::CompiledPolicyInconsistency);
        }

        let mut seen_hosts = BTreeSet::new();
        for host in &allowed_delivery_hosts {
            if !is_valid_canonical_domain(host) {
                return Err(FatalErrorCode::CompiledPolicyInconsistency);
            }
            if !seen_hosts.insert(host.clone()) {
                return Err(FatalErrorCode::CompiledPolicyInconsistency);
            }
        }

        if max_feed_lifetime_days == 0 || max_feed_lifetime_days > MAX_V1_FEED_LIFETIME_DAYS {
            return Err(FatalErrorCode::CompiledPolicyInconsistency);
        }
        if clock_skew_tolerance_seconds < 0
            || clock_skew_tolerance_seconds > MAX_V1_CLOCK_SKEW_TOLERANCE_SECONDS
        {
            return Err(FatalErrorCode::CompiledPolicyInconsistency);
        }

        Ok(Self {
            launcher_version,
            compiled_minimum_app_version,
            payload_cap_bytes,
            allowed_delivery_hosts,
            feed_keys,
            updater_keys,
            max_feed_lifetime_days,
            clock_skew_tolerance_seconds,
        })
    }

    /// Returns the compiled launcher version.
    pub fn launcher_version(&self) -> &semver::Version {
        &self.launcher_version
    }

    /// Returns the compiled minimum application floor version.
    pub fn compiled_minimum_app_version(&self) -> &semver::Version {
        &self.compiled_minimum_app_version
    }

    /// Returns the maximum allowed payload size in bytes.
    pub fn payload_cap_bytes(&self) -> u64 {
        self.payload_cap_bytes
    }

    /// Returns the list of allowlisted delivery hostnames.
    pub fn allowed_delivery_hosts(&self) -> &[String] {
        &self.allowed_delivery_hosts
    }

    /// Returns the trusted feed keyring.
    pub fn feed_keys(&self) -> &FeedKeyring {
        &self.feed_keys
    }

    /// Returns the trusted updater keyring.
    pub fn updater_keys(&self) -> &UpdaterKeyring {
        &self.updater_keys
    }

    /// Returns the maximum feed lifetime allowed between publication and expiry (in days).
    pub fn max_feed_lifetime_days(&self) -> u32 {
        self.max_feed_lifetime_days
    }

    /// Returns the allowed clock skew tolerance in seconds (typically 24 hours / 86400s).
    pub fn clock_skew_tolerance_seconds(&self) -> i64 {
        self.clock_skew_tolerance_seconds
    }
}

/// Validated feed metadata endpoints for acquisition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedEndpoints {
    manifest_url: ApprovedUrl,
    signature_url: ApprovedUrl,
}

impl FeedEndpoints {
    /// Creates and validates FeedEndpoints from URL strings and runtime policy.
    pub fn new(
        manifest_url_str: &str,
        signature_url_str: &str,
        policy: &RuntimePolicy,
    ) -> Result<Self, FatalErrorCode> {
        let manifest_url = ApprovedUrl::parse_with_policy(manifest_url_str, policy)?;
        let signature_url = ApprovedUrl::parse_with_policy(signature_url_str, policy)?;
        Ok(Self {
            manifest_url,
            signature_url,
        })
    }

    /// Returns the approved manifest URL.
    pub fn manifest_url(&self) -> &ApprovedUrl {
        &self.manifest_url
    }

    /// Returns the approved signature URL.
    pub fn signature_url(&self) -> &ApprovedUrl {
        &self.signature_url
    }
}
