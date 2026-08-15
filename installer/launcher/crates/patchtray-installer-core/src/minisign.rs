#![deny(unsafe_op_in_unsafe_fn)]
#![deny(missing_docs)]

//! Strict Minisign signature envelope pre-parsing and whole-buffer cryptographic verification.

use crate::policy::MinisignPublicKey;
use crate::FatalErrorCode;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use core::fmt;

/// Maximum allowable byte length for detached Minisign signature envelopes (8 KiB).
pub const MAX_SIGNATURE_ENVELOPE_BYTES: usize = 8192;

const UNTRUSTED_COMMENT_PREFIX: &str = "untrusted comment: ";
const TRUSTED_COMMENT_PREFIX: &str = "trusted comment: ";

/// Parsed, strictly pre-validated four-line Minisign signature envelope.
#[derive(Clone, PartialEq, Eq)]
pub struct MinisignEnvelope {
    untrusted_comment: String,
    signature_blob_base64: String,
    key_id: String,
    key_id_bytes: [u8; 8],
    trusted_comment: String,
    global_signature_blob_base64: String,
    raw_envelope_text: String,
}

impl fmt::Debug for MinisignEnvelope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MinisignEnvelope")
            .field("has_untrusted_comment", &!self.untrusted_comment.is_empty())
            .field("has_trusted_comment", &!self.trusted_comment.is_empty())
            .finish()
    }
}

impl MinisignEnvelope {
    /// Returns the untrusted comment line text.
    pub fn untrusted_comment(&self) -> &str {
        &self.untrusted_comment
    }

    /// Returns the 16-character uppercase hex key ID derived from the signature blob.
    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    /// Returns the 8-byte big-endian key ID.
    pub fn key_id_bytes(&self) -> &[u8; 8] {
        &self.key_id_bytes
    }

    /// Returns the trusted comment line text.
    pub fn trusted_comment(&self) -> &str {
        &self.trusted_comment
    }

    /// Returns the exact raw canonical envelope string.
    pub fn raw_envelope_text(&self) -> &str {
        &self.raw_envelope_text
    }
}

/// Strictly pre-parses a Minisign signature envelope from raw byte slice:
/// - Maximum 8 KiB in size
/// - Reject byte-order marks (BOM), carriage returns (CR), NUL bytes, or any control characters (except structural newline and trusted comment tabs)
/// - Exactly 4 lines ending with a single trailing newline (`\n`), with no trailing data
/// - Line 1: `untrusted comment: <nonempty-text>` (all tabs and control characters forbidden)
/// - Line 2: canonical standard Base64 encoding of 74-byte binary blob (`[0x45, 0x44]`, 8-byte key ID, 64-byte signature; all tabs and control characters forbidden)
/// - Line 3: `trusted comment: <nonempty-text>` (tabs permitted in comment text following prefix; all other control characters forbidden)
/// - Line 4: canonical standard Base64 encoding of 64-byte global signature blob (all tabs and control characters forbidden)
pub fn parse_minisign_envelope(raw_bytes: &[u8]) -> Result<MinisignEnvelope, FatalErrorCode> {
    if raw_bytes.is_empty() || raw_bytes.len() > MAX_SIGNATURE_ENVELOPE_BYTES {
        return Err(FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }

    // Envelope byte constraints: no BOM, no CR
    if raw_bytes.starts_with(b"\xEF\xBB\xBF") || raw_bytes.contains(&b'\r') {
        return Err(FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }
    if !raw_bytes.ends_with(b"\n") {
        return Err(FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }
    if raw_bytes.len() >= 2 && raw_bytes[raw_bytes.len() - 2] == b'\n' {
        return Err(FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }

    let text = core::str::from_utf8(raw_bytes)
        .map_err(|_| FatalErrorCode::FeedSignatureEnvelopeInvalid)?;

    let lines: Vec<&str> = text.split('\n').collect();
    // split by '\n' on string ending with single '\n' yields 5 items with lines[4] == ""
    if lines.len() != 5 || !lines[4].is_empty() {
        return Err(FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }

    let line1 = lines[0];
    let line2 = lines[1];
    let line3 = lines[2];
    let line4 = lines[3];

    // Line 1: Require exact nonempty prefix "untrusted comment: " (reject all control characters and tabs)
    if !line1.starts_with(UNTRUSTED_COMMENT_PREFIX)
        || line1.len() <= UNTRUSTED_COMMENT_PREFIX.len()
        || line1.chars().any(|c| c.is_control())
    {
        return Err(FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }

    // Line 2: Signature blob Base64 validation (reject all control characters and tabs)
    if line2.chars().any(|c| c.is_control()) {
        return Err(FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }
    let blob2_bytes = BASE64_STANDARD
        .decode(line2)
        .map_err(|_| FatalErrorCode::FeedSignatureEnvelopeInvalid)?;

    if BASE64_STANDARD.encode(&blob2_bytes) != line2 {
        return Err(FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }
    if blob2_bytes.len() != 74 {
        return Err(FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }

    // Must be modern algorithm [0x45, 0x44] ("ED"); legacy [0x45, 0x64] ("Ed") and any other algorithm bytes are rejected
    if blob2_bytes[0] != 0x45 || blob2_bytes[1] != 0x44 {
        return Err(FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }

    // Extract 8-byte key ID (stored little-endian in Minisign blob)
    let mut key_id_bytes = [0u8; 8];
    key_id_bytes.copy_from_slice(&blob2_bytes[2..10]);
    key_id_bytes.reverse(); // Convert to big-endian for hex representation
    let key_id_hex = hex::encode_upper(key_id_bytes);

    // Line 3: Require exact nonempty prefix "trusted comment: " (tabs permitted in comment body, other control chars rejected)
    if !line3.starts_with(TRUSTED_COMMENT_PREFIX)
        || line3.len() <= TRUSTED_COMMENT_PREFIX.len()
        || line3.chars().any(|c| c.is_control() && c != '\t')
    {
        return Err(FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }

    // Line 4: Global signature blob Base64 validation (reject all control characters and tabs)
    if line4.chars().any(|c| c.is_control()) {
        return Err(FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }
    let blob4_bytes = BASE64_STANDARD
        .decode(line4)
        .map_err(|_| FatalErrorCode::FeedSignatureEnvelopeInvalid)?;

    if BASE64_STANDARD.encode(&blob4_bytes) != line4 {
        return Err(FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }
    if blob4_bytes.len() != 64 {
        return Err(FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }

    Ok(MinisignEnvelope {
        untrusted_comment: line1.to_string(),
        signature_blob_base64: line2.to_string(),
        key_id: key_id_hex,
        key_id_bytes,
        trusted_comment: line3.to_string(),
        global_signature_blob_base64: line4.to_string(),
        raw_envelope_text: text.to_string(),
    })
}

/// Verifies a detached Minisign signature over a complete data byte slice using `minisign_verify`.
///
/// Uses `allow_legacy=false` and verifies both data signature and trusted comment global signature.
pub fn verify_minisign_signature(
    data: &[u8],
    envelope: &MinisignEnvelope,
    public_key: &MinisignPublicKey,
) -> Result<(), FatalErrorCode> {
    let pubkey = minisign_verify::PublicKey::from_base64(public_key.public_key_b64())
        .map_err(|_| FatalErrorCode::FeedSignatureVerificationFailed)?;

    let signature = minisign_verify::Signature::decode(envelope.raw_envelope_text())
        .map_err(|_| FatalErrorCode::FeedSignatureVerificationFailed)?;

    pubkey
        .verify(data, &signature, false)
        .map_err(|_| FatalErrorCode::FeedSignatureVerificationFailed)?;

    Ok(())
}
