#![deny(unsafe_op_in_unsafe_fn)]
#![deny(missing_docs)]

//! Schema validation, policy enforcement, and approved payload capability minting.

use alloc::string::{String, ToString};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use core::fmt;
use time::OffsetDateTime;
use url::Url;

use crate::feed::{parse_strict_semver, AuthenticatedFeed};
use crate::minisign::parse_minisign_envelope;
use crate::policy::RuntimePolicy;
use crate::FatalErrorCode;

/// An opaque, unforgeable wrapper around a validated HTTPS download URL satisfying runtime policy.
#[derive(Clone, PartialEq, Eq)]
pub struct ApprovedUrl {
    url: Url,
    _sealed: (),
}

impl fmt::Debug for ApprovedUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApprovedUrl")
            .field("scheme", &self.url.scheme())
            .field("host", &self.url.host_str().unwrap_or_default())
            .field("path", &self.url.path())
            .field("has_query", &self.url.query().is_some())
            .finish()
    }
}

impl ApprovedUrl {
    /// Approves an absolute URL string against runtime policy.
    pub fn parse_with_policy(
        url_str: &str,
        policy: &RuntimePolicy,
    ) -> Result<Self, FatalErrorCode> {
        validate_url_policy(url_str, policy)
    }

    /// Resolves a location header (relative or absolute) against current URL and validates with policy.
    pub fn resolve_relative(
        &self,
        location: &str,
        policy: &RuntimePolicy,
    ) -> Result<Self, FatalErrorCode> {
        let resolved = self
            .url
            .join(location)
            .map_err(|_| FatalErrorCode::FeedPolicyUnapprovedVersion)?;
        validate_url_policy(resolved.as_str(), policy)
    }

    /// Binds a feed ID query parameter (`?feed=<feed-id>`) to the URL and verifies against policy.
    pub fn with_feed_query(
        &self,
        feed_id: &str,
        policy: &RuntimePolicy,
    ) -> Result<Self, FatalErrorCode> {
        if self.url.query().is_some() {
            return Err(FatalErrorCode::FeedPolicyUnapprovedVersion);
        }
        let mut cloned = self.url.clone();
        cloned.set_query(Some(&alloc::format!("feed={feed_id}")));
        validate_url_policy(cloned.as_str(), policy)
    }

    /// Returns the full canonical URL string slice.
    pub fn as_str(&self) -> &str {
        self.url.as_str()
    }

    /// Returns the URL scheme (always "https").
    pub fn scheme(&self) -> &str {
        self.url.scheme()
    }

    /// Returns the verified host string slice.
    pub fn host_str(&self) -> &str {
        self.url.host_str().unwrap_or_default()
    }

    /// Returns the path component of the URL.
    pub fn path(&self) -> &str {
        self.url.path()
    }

    /// Returns the query string of the URL, if present.
    pub fn query(&self) -> Option<&str> {
        self.url.query()
    }

    /// Returns the underlying parsed `Url` reference.
    pub fn as_url(&self) -> &Url {
        &self.url
    }
}

/// An opaque, unforgeable capability holding verified payload metadata approved for download.
///
/// Cannot be constructed publicly or cloned. Holds verified download URL, version, size,
/// checksum, and updater signature envelope.
#[derive(PartialEq, Eq)]
pub struct ApprovedPayload {
    url: ApprovedUrl,
    version: semver::Version,
    size: u64,
    sha256_hex: String,
    sha256_bytes: [u8; 32],
    updater_signature_envelope: String,
    feed_id: String,
    feed_key_id: String,
    published_at: OffsetDateTime,
    expires_at: OffsetDateTime,
    _sealed: (),
}

impl fmt::Debug for ApprovedPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApprovedPayload")
            .field("version", &self.version)
            .field("size", &self.size)
            .field("has_sha256", &(!self.sha256_hex.is_empty()))
            .field(
                "has_updater_signature",
                &(!self.updater_signature_envelope.is_empty()),
            )
            .field("published_at", &self.published_at)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl ApprovedPayload {
    /// Returns the approved HTTPS payload download URL.
    pub fn url(&self) -> &ApprovedUrl {
        &self.url
    }

    /// Returns the validated semantic version of the payload.
    pub fn version(&self) -> &semver::Version {
        &self.version
    }

    /// Returns the expected payload size in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Returns the expected 64-character lowercase hexadecimal SHA-256 hash.
    pub fn sha256_hex(&self) -> &str {
        &self.sha256_hex
    }

    /// Returns the expected 32-byte binary SHA-256 hash.
    pub fn sha256_bytes(&self) -> &[u8; 32] {
        &self.sha256_bytes
    }

    /// Returns the parsed 4-line Minisign updater signature envelope.
    pub fn updater_signature_envelope(&self) -> &str {
        &self.updater_signature_envelope
    }

    /// Returns the correlation feed ID that authorized this payload.
    pub fn feed_id(&self) -> &str {
        &self.feed_id
    }

    /// Returns the key ID of the feed key that authenticated this payload.
    pub fn feed_key_id(&self) -> &str {
        &self.feed_key_id
    }

    /// Returns the feed publication timestamp.
    pub fn published_at(&self) -> &OffsetDateTime {
        &self.published_at
    }

    /// Returns the feed expiration timestamp.
    pub fn expires_at(&self) -> &OffsetDateTime {
        &self.expires_at
    }
}

fn validate_url_policy(
    url_str: &str,
    policy: &RuntimePolicy,
) -> Result<ApprovedUrl, FatalErrorCode> {
    let parsed = Url::parse(url_str).map_err(|_| FatalErrorCode::FeedPolicyUnapprovedVersion)?;

    if parsed.scheme() != "https" {
        return Err(FatalErrorCode::FeedPolicyUnapprovedVersion);
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(FatalErrorCode::FeedPolicyUnapprovedVersion);
    }
    if parsed.fragment().is_some() {
        return Err(FatalErrorCode::FeedPolicyUnapprovedVersion);
    }
    if let Some(port) = parsed.port() {
        if port != 443 {
            return Err(FatalErrorCode::FeedPolicyUnapprovedVersion);
        }
    }

    let host_str = match parsed.host() {
        Some(url::Host::Domain(d)) => d,
        _ => return Err(FatalErrorCode::FeedPolicyUnapprovedVersion),
    };

    if !policy
        .allowed_delivery_hosts()
        .iter()
        .any(|h| h == host_str)
    {
        return Err(FatalErrorCode::FeedPolicyUnapprovedVersion);
    }

    Ok(ApprovedUrl {
        url: parsed,
        _sealed: (),
    })
}

/// Consumes an authenticated feed document, enforces payload version, size, hash, URL policy,
/// updater signature envelope, and rollback floors, and mints the unforgeable `ApprovedPayload` capability.
pub fn parse_and_approve_feed(
    feed: AuthenticatedFeed,
    policy: &RuntimePolicy,
    highest_verified_version: Option<&semver::Version>,
) -> Result<ApprovedPayload, FatalErrorCode> {
    // 1. Version floor and rollback checks
    let payload_ver = parse_strict_semver(&feed.payload_version)?;
    if payload_ver < *policy.compiled_minimum_app_version() {
        return Err(FatalErrorCode::PayloadAppVersionUnsupported);
    }
    if let Some(highest) = highest_verified_version {
        if payload_ver < *highest {
            return Err(FatalErrorCode::FeedRollbackDetected);
        }
    }

    // 2. Payload size validation
    if feed.payload_size == 0 || feed.payload_size > policy.payload_cap_bytes() {
        return Err(FatalErrorCode::FeedManifestSchemaInvalid);
    }

    // 3. Payload SHA-256 hash syntax validation
    if feed.payload_sha256.len() != 64
        || !feed
            .payload_sha256
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, 'a'..='f'))
    {
        return Err(FatalErrorCode::FeedManifestSchemaInvalid);
    }

    let mut sha256_bytes = [0u8; 32];
    hex::decode_to_slice(&feed.payload_sha256, &mut sha256_bytes)
        .map_err(|_| FatalErrorCode::FeedManifestSchemaInvalid)?;

    // 4. Payload URL policy validation
    let approved_url = validate_url_policy(&feed.payload_url, policy)?;

    // 5. Payload updater signature envelope validation
    if feed.payload_updater_signature.is_empty() || feed.payload_updater_signature.len() > 8192 {
        return Err(FatalErrorCode::FeedManifestSchemaInvalid);
    }

    let sig_bytes = BASE64_STANDARD
        .decode(&feed.payload_updater_signature)
        .map_err(|_| FatalErrorCode::FeedManifestSchemaInvalid)?;

    if BASE64_STANDARD.encode(&sig_bytes) != feed.payload_updater_signature {
        return Err(FatalErrorCode::FeedManifestSchemaInvalid);
    }

    // Validate decoded envelope structure
    let env = parse_minisign_envelope(&sig_bytes)
        .map_err(|_| FatalErrorCode::FeedManifestSchemaInvalid)?;

    Ok(ApprovedPayload {
        url: approved_url,
        version: payload_ver,
        size: feed.payload_size,
        sha256_hex: feed.payload_sha256,
        sha256_bytes,
        updater_signature_envelope: env.raw_envelope_text().to_string(),
        feed_id: feed.feed_id,
        feed_key_id: feed.accepted_key_id,
        published_at: feed.published_at,
        expires_at: feed.expires_at,
        _sealed: (),
    })
}
