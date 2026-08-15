#![deny(unsafe_op_in_unsafe_fn)]
#![deny(missing_docs)]

//! Authenticated feed response processing and cryptographically verified feed capability.

use crate::minisign::{
    parse_minisign_envelope, verify_minisign_signature, MAX_SIGNATURE_ENVELOPE_BYTES,
};
use crate::policy::RuntimePolicy;
use crate::FatalErrorCode;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use time::OffsetDateTime;

/// Maximum allowable byte length for feed manifest documents (64 KiB).
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;

/// Raw, unverified feed response components received from network transport.
#[derive(Clone, PartialEq, Eq)]
pub struct RawFeedResponse {
    /// Exact downloaded manifest response bytes.
    pub manifest_bytes: Vec<u8>,
    /// Exact downloaded detached signature response bytes.
    pub signature_bytes: Vec<u8>,
    /// Value of the `X-PatchTray-Feed-Id` HTTP header.
    pub feed_id_header: String,
}

impl fmt::Debug for RawFeedResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawFeedResponse")
            .field("manifest_bytes_len", &self.manifest_bytes.len())
            .field("signature_bytes_len", &self.signature_bytes.len())
            .field("feed_id_header_len", &self.feed_id_header.len())
            .finish()
    }
}

/// Private signature-verified intermediate state before schema, timestamp, and policy validation.
struct SignatureVerifiedFeed {
    manifest_bytes: Vec<u8>,
    feed_id: String,
    accepted_key_id: String,
}

#[derive(serde::Deserialize)]
struct ManifestDto {
    schema_version: u32,
    channel: String,
    published_at: String,
    expires_at: String,
    minimum_launcher_version: String,
    payload: PayloadDto,
}

#[derive(serde::Deserialize)]
struct PayloadDto {
    architecture: String,
    version: String,
    url: String,
    size: u64,
    sha256: String,
    updater_signature: String,
}

pub(crate) fn parse_strict_semver(s: &str) -> Result<semver::Version, FatalErrorCode> {
    let ver = semver::Version::parse(s).map_err(|_| FatalErrorCode::FeedManifestSchemaInvalid)?;
    if !ver.pre.is_empty() || !ver.build.is_empty() {
        return Err(FatalErrorCode::FeedManifestSchemaInvalid);
    }
    let canonical = alloc::format!("{}.{}.{}", ver.major, ver.minor, ver.patch);
    if canonical != s {
        return Err(FatalErrorCode::FeedManifestSchemaInvalid);
    }
    Ok(ver)
}

/// An opaque, unforgeable capability proving that the feed has been cryptographically verified,
/// parsed against strict JSON and manifest schema rules, checked for freshness and clock skew,
/// and validated against minimum launcher requirements.
///
/// Cannot be constructed publicly or cloned. Holds typed validated manifest fields needed for payload approval.
#[derive(PartialEq, Eq)]
pub struct AuthenticatedFeed {
    pub(crate) feed_id: String,
    pub(crate) accepted_key_id: String,
    pub(crate) published_at: OffsetDateTime,
    pub(crate) expires_at: OffsetDateTime,
    pub(crate) minimum_launcher_version: semver::Version,
    pub(crate) payload_architecture: String,
    pub(crate) payload_version: String,
    pub(crate) payload_url: String,
    pub(crate) payload_size: u64,
    pub(crate) payload_sha256: String,
    pub(crate) payload_updater_signature: String,
    pub(crate) _sealed: (),
}

impl AuthenticatedFeed {
    /// Returns the verified 64-character lowercase hex feed ID (SHA-256 of manifest bytes).
    pub fn feed_id(&self) -> &str {
        &self.feed_id
    }

    /// Returns the 16-character hex identifier of the compiled feed key that authenticated this feed.
    pub fn accepted_key_id(&self) -> &str {
        &self.accepted_key_id
    }

    /// Returns the feed publication timestamp.
    pub fn published_at(&self) -> &OffsetDateTime {
        &self.published_at
    }

    /// Returns the feed expiration timestamp.
    pub fn expires_at(&self) -> &OffsetDateTime {
        &self.expires_at
    }

    /// Returns the validated minimum launcher semantic version.
    pub fn minimum_launcher_version(&self) -> &semver::Version {
        &self.minimum_launcher_version
    }
}

impl fmt::Debug for AuthenticatedFeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthenticatedFeed")
            .field("has_feed_id", &(!self.feed_id.is_empty()))
            .field("has_key_id", &(!self.accepted_key_id.is_empty()))
            .field("published_at", &self.published_at)
            .field("expires_at", &self.expires_at)
            .field("minimum_launcher_version", &self.minimum_launcher_version)
            .finish()
    }
}

fn verify_raw_feed_signature(
    raw: RawFeedResponse,
    policy: &RuntimePolicy,
) -> Result<SignatureVerifiedFeed, FatalErrorCode> {
    if raw.manifest_bytes.is_empty() || raw.manifest_bytes.len() > MAX_MANIFEST_BYTES {
        return Err(FatalErrorCode::FeedManifestSchemaInvalid);
    }
    if raw.signature_bytes.is_empty() || raw.signature_bytes.len() > MAX_SIGNATURE_ENVELOPE_BYTES {
        return Err(FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }

    // Validate feed ID header syntax (must be exactly 64 lowercase hex characters)
    if raw.feed_id_header.len() != 64
        || !raw
            .feed_id_header
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, 'a'..='f'))
    {
        return Err(FatalErrorCode::FeedIdHeaderInvalid);
    }

    // Compute SHA-256 over exact manifest bytes
    let mut hasher = Sha256::new();
    hasher.update(&raw.manifest_bytes);
    let computed_hash = hasher.finalize();
    let computed_hex = hex::encode(computed_hash);

    // Constant-time comparison of computed digest against feed ID header
    if computed_hex
        .as_bytes()
        .ct_eq(raw.feed_id_header.as_bytes())
        .unwrap_u8()
        != 1
    {
        return Err(FatalErrorCode::FeedIdHashMismatch);
    }

    // Parse detached signature envelope
    let envelope = parse_minisign_envelope(&raw.signature_bytes)?;

    // Select candidate feed public key
    let feed_key = policy
        .feed_keys()
        .get_by_bytes(envelope.key_id_bytes())
        .ok_or(FatalErrorCode::FeedSignatureVerificationFailed)?;

    // Cryptographic signature verification
    verify_minisign_signature(&raw.manifest_bytes, &envelope, feed_key)?;

    Ok(SignatureVerifiedFeed {
        manifest_bytes: raw.manifest_bytes,
        feed_id: raw.feed_id_header,
        accepted_key_id: feed_key.key_id().to_string(),
    })
}

/// Authenticates a raw feed response against trusted runtime policy and reference time:
/// 1. Enforces size bounds: manifest <= 64 KiB, signature <= 8 KiB.
/// 2. Validates `X-PatchTray-Feed-Id` syntax (must be exactly 64 lowercase hex characters).
/// 3. Computes SHA-256 digest of exact manifest bytes and compares against `feed_id_header` in constant time.
/// 4. Strictly parses the detached Minisign signature envelope.
/// 5. Selects the matching feed public key from the trusted keyring.
/// 6. Verifies cryptographic signature over the exact manifest bytes.
/// 7. Validates strict JSON syntax, duplicate keys, and object nesting.
/// 8. Deserializes manifest fields and enforces schema version 1, stable channel, and x86_64 architecture.
/// 9. Parses RFC 3339 Z timestamps and enforces validity window and max lifetime.
/// 10. Evaluates freshness and clock skew against `now`.
/// 11. Enforces minimum launcher version requirement against policy.
pub fn authenticate_feed(
    raw: RawFeedResponse,
    policy: &RuntimePolicy,
    now: OffsetDateTime,
) -> Result<AuthenticatedFeed, FatalErrorCode> {
    let verified = verify_raw_feed_signature(raw, policy)?;

    // Strict JSON structure and duplicate validation across all levels
    let manifest_text =
        patchtray_installer_strict_json::validate_manifest_json_structure(&verified.manifest_bytes)
            .map_err(|_| FatalErrorCode::FeedManifestSchemaInvalid)?;

    // Typed deserialization
    let dto: ManifestDto = serde_json::from_str(manifest_text)
        .map_err(|_| FatalErrorCode::FeedManifestSchemaInvalid)?;

    // Invariant schema fields
    if dto.schema_version != 1 || dto.channel != "stable" || dto.payload.architecture != "x86_64" {
        return Err(FatalErrorCode::FeedManifestSchemaInvalid);
    }

    // RFC 3339 timestamps (must end with 'Z')
    if !dto.published_at.ends_with('Z') || !dto.expires_at.ends_with('Z') {
        return Err(FatalErrorCode::FeedManifestSchemaInvalid);
    }

    let published_at = OffsetDateTime::parse(
        &dto.published_at,
        &time::format_description::well_known::Rfc3339,
    )
    .map_err(|_| FatalErrorCode::FeedManifestSchemaInvalid)?;
    let expires_at = OffsetDateTime::parse(
        &dto.expires_at,
        &time::format_description::well_known::Rfc3339,
    )
    .map_err(|_| FatalErrorCode::FeedManifestSchemaInvalid)?;

    if expires_at <= published_at {
        return Err(FatalErrorCode::FeedManifestSchemaInvalid);
    }

    let max_lifetime_seconds = policy.max_feed_lifetime_days() as i64 * 86_400;
    if (expires_at - published_at).whole_seconds() > max_lifetime_seconds {
        return Err(FatalErrorCode::FeedManifestSchemaInvalid);
    }

    // Freshness and clock skew
    let skew_tolerance = time::Duration::seconds(policy.clock_skew_tolerance_seconds());
    if now < published_at - skew_tolerance {
        return Err(FatalErrorCode::FeedClockSkewDetected);
    }
    if now > expires_at + skew_tolerance {
        return Err(FatalErrorCode::FeedManifestStale);
    }

    // Minimum launcher version policy
    let min_launcher_ver = parse_strict_semver(&dto.minimum_launcher_version)?;
    if min_launcher_ver > *policy.launcher_version() {
        return Err(FatalErrorCode::UnsupportedLauncherVersion);
    }

    Ok(AuthenticatedFeed {
        feed_id: verified.feed_id,
        accepted_key_id: verified.accepted_key_id,
        published_at,
        expires_at,
        minimum_launcher_version: min_launcher_ver,
        payload_architecture: dto.payload.architecture,
        payload_version: dto.payload.version,
        payload_url: dto.payload.url,
        payload_size: dto.payload.size,
        payload_sha256: dto.payload.sha256,
        payload_updater_signature: dto.payload.updater_signature,
        _sealed: (),
    })
}
