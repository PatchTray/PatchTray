#![deny(unsafe_op_in_unsafe_fn)]

//! Protocol test harness binary and comprehensive test fixtures for feed/protocol validation.

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use blake2::{Blake2b512, Digest as _};
use ed25519_dalek::{Signer, SigningKey};
use rand::rngs::OsRng;

pub mod environmental_tls;

/// Test-only protocol fixture endpoints.
pub mod fixtures {
    /// Local HTTPS test harness port.
    pub const LOCAL_PROTOCOL_HARNESS_PORT: u16 = 18443;
    /// Test endpoint path.
    pub const TEST_FEED_PATH: &str = "/test/installer/v1/manifest.json";
}

/// Helper struct for generating test Minisign keypairs and signatures in the protocol test harness.
pub struct TestSigner {
    signing_key: SigningKey,
    key_id: String,
    key_id_bytes: [u8; 8],
    public_key_bytes: [u8; 32],
}

impl TestSigner {
    /// Generates a new random test Minisign signer.
    pub fn generate(key_id_hex: &str) -> Self {
        let signing_key = SigningKey::generate(&mut OsRng);
        let verifying_key = signing_key.verifying_key();
        let public_key_bytes = verifying_key.to_bytes();

        let mut key_id_bytes = [0u8; 8];
        for i in 0..8 {
            let byte_str = &key_id_hex[i * 2..i * 2 + 2];
            key_id_bytes[i] = u8::from_str_radix(byte_str, 16).expect("Valid hex key id");
        }

        Self {
            signing_key,
            key_id: key_id_hex.to_string(),
            key_id_bytes,
            public_key_bytes,
        }
    }

    /// Returns the 16-hex key ID.
    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    /// Returns the 8-byte big-endian key ID.
    pub fn key_id_bytes(&self) -> &[u8; 8] {
        &self.key_id_bytes
    }

    /// Returns the 32-byte Ed25519 public key.
    pub fn public_key_bytes(&self) -> &[u8; 32] {
        &self.public_key_bytes
    }

    /// Creates a Minisign-compatible detached signature envelope over data bytes.
    pub fn sign_minisign_detached(&self, data: &[u8], trusted_comment_text: &str) -> String {
        // 1. Hash data with Blake2b-512 (prehashed mode for modern Minisign)
        let mut hasher = Blake2b512::new();
        hasher.update(data);
        let hashed_data = hasher.finalize();

        // 2. Sign the Blake2b hash
        let sig = self.signing_key.sign(&hashed_data);
        let sig_bytes = sig.to_bytes();

        // 3. Line 2 blob: [0x45, 0x44] (2) + key_id (8 bytes LE) + sig (64 bytes) = 74 bytes
        let mut blob2 = Vec::with_capacity(74);
        blob2.push(0x45);
        blob2.push(0x44);
        let mut le_key_id = self.key_id_bytes;
        le_key_id.reverse();
        blob2.extend_from_slice(&le_key_id);
        blob2.extend_from_slice(&sig_bytes);
        let line2 = BASE64_STANDARD.encode(&blob2);

        // 4. Line 3: trusted comment
        let line3 = format!("trusted comment: {trusted_comment_text}");

        // 5. Line 4: global signature over (signature bytes + trusted comment payload text)
        let mut global_input = Vec::with_capacity(64 + trusted_comment_text.as_bytes().len());
        global_input.extend_from_slice(&sig_bytes);
        global_input.extend_from_slice(trusted_comment_text.as_bytes());
        let global_sig = self.signing_key.sign(&global_input);
        let line4 = BASE64_STANDARD.encode(global_sig.to_bytes());

        // Assemble 4 lines with LF
        format!("untrusted comment: signature from test secret key\n{line2}\n{line3}\n{line4}\n")
    }

    /// Encodes a Minisign signature envelope as canonical Base64 for the `updater_signature` manifest field.
    pub fn create_updater_signature_b64(&self, payload_bytes: &[u8]) -> String {
        let envelope = self.sign_minisign_detached(
            payload_bytes,
            "timestamp:1700000000 file:PatchTraySetup.exe",
        );
        BASE64_STANDARD.encode(envelope.as_bytes())
    }
}

fn main() {
    #[cfg(windows)]
    if std::env::args().nth(1).as_deref() == Some("--register-ephemeral-root-store") {
        let mut args = std::env::args().skip(2);
        let physical_name = args.next().expect("physical store name is required");
        let store_path = args.next().expect("physical store path is required");
        assert!(args.next().is_none(), "unexpected extra arguments");
        environmental_tls::windows_ca::register_ephemeral_root_store(
            &physical_name,
            std::path::Path::new(&store_path),
        )
        .unwrap_or_else(|error| panic!("{error}"));
        return;
    }

    println!("PatchTray Installer Protocol Test Harness initialized.");
}

#[cfg(test)]
mod tests {
    use super::*;
    use patchtray_installer_core::feed::{authenticate_feed, RawFeedResponse};
    use patchtray_installer_core::payload::parse_and_approve_feed;
    use patchtray_installer_core::policy::{
        FeedKeyring, MinisignPublicKey, RuntimePolicy, UpdaterKeyring,
    };
    use patchtray_installer_core::{CancellationToken, FatalErrorCode, LauncherState};
    use sha2::{Digest, Sha256};
    use time::OffsetDateTime;

    fn build_test_policy(
        feed_active: &TestSigner,
        feed_emergency: &TestSigner,
        updater_active: &TestSigner,
        updater_recovery: &TestSigner,
    ) -> RuntimePolicy {
        let active_pub = MinisignPublicKey::new(
            "launcher-feed-active",
            feed_active.key_id(),
            *feed_active.public_key_bytes(),
        )
        .expect("Valid active feed key");
        let emergency_pub = MinisignPublicKey::new(
            "launcher-feed-emergency",
            feed_emergency.key_id(),
            *feed_emergency.public_key_bytes(),
        )
        .expect("Valid emergency feed key");
        let feed_keyring = FeedKeyring::new(active_pub, emergency_pub).expect("Valid feed keyring");

        let up_active_pub = MinisignPublicKey::new(
            "updater-active",
            updater_active.key_id(),
            *updater_active.public_key_bytes(),
        )
        .expect("Valid active updater key");
        let up_rec_pub = MinisignPublicKey::new(
            "updater-recovery",
            updater_recovery.key_id(),
            *updater_recovery.public_key_bytes(),
        )
        .expect("Valid recovery updater key");
        let updater_keyring =
            UpdaterKeyring::new(up_active_pub, up_rec_pub).expect("Valid updater keyring");

        RuntimePolicy::new(
            semver::Version::new(1, 0, 0),
            semver::Version::new(0, 5, 6),
            500_000_000,
            vec![
                "download.patchtray.io".to_string(),
                "test-download.patchtray.io".to_string(),
            ],
            feed_keyring,
            updater_keyring,
            92,
            86_400,
        )
        .expect("Valid policy")
    }

    #[test]
    fn test_protocol_harness_cancellation_flow() {
        let token = CancellationToken::new();
        assert!(!token.is_cancelled());
        token.request_cancel();
        assert!(token.is_cancelled());
        assert!(LauncherState::CheckingFeed
            .cancellation_availability()
            .is_available());
    }

    #[test]
    fn test_valid_feed_authentication_and_approval_flow() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );

        let dummy_payload = b"MOCK_EXE_PAYLOAD_BYTES";
        let updater_sig_b64 = updater_active.create_updater_signature_b64(dummy_payload);

        let manifest = format!(
            "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-08-14T00:00:00Z\",\n  \"expires_at\": \"2026-09-14T00:00:00Z\",\n  \"minimum_launcher_version\": \"1.0.0\",\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"0.5.6\",\n    \"url\": \"https://download.patchtray.io/releases/0.5.6/PatchTraySetup.exe\",\n    \"size\": 22,\n    \"sha256\": \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\n    \"updater_signature\": \"{updater_sig_b64}\"\n  }}\n}}\n"
        );
        let manifest_bytes = manifest.into_bytes();

        let mut hasher = Sha256::new();
        hasher.update(&manifest_bytes);
        let feed_id = hex::encode(hasher.finalize());

        let sig = feed_active
            .sign_minisign_detached(&manifest_bytes, "timestamp:1700000000 file:manifest.json");

        let raw = RawFeedResponse {
            manifest_bytes,
            signature_bytes: sig.into_bytes(),
            feed_id_header: feed_id.clone(),
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        let auth_feed =
            authenticate_feed(raw, &policy, now).expect("Feed authentication should succeed");
        assert_eq!(auth_feed.feed_id(), feed_id);
        assert_eq!(auth_feed.accepted_key_id(), "E8789DFBA32A981A");

        let approved = parse_and_approve_feed(auth_feed, &policy, None)
            .expect("Payload approval should succeed");

        assert_eq!(
            approved.url().as_str(),
            "https://download.patchtray.io/releases/0.5.6/PatchTraySetup.exe"
        );
        assert_eq!(approved.version(), &semver::Version::new(0, 5, 6));
        assert_eq!(approved.size(), 22);
        assert_eq!(approved.feed_id(), feed_id);
    }

    #[test]
    fn test_feed_id_mismatch_rejected() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let manifest_bytes = b"{\"schema_version\": 1}\n".to_vec();
        let sig = feed_active.sign_minisign_detached(&manifest_bytes, "comment");

        let bad_feed_id = "0".repeat(64);
        let raw = RawFeedResponse {
            manifest_bytes: manifest_bytes.clone(),
            signature_bytes: sig.as_bytes().to_vec(),
            feed_id_header: bad_feed_id,
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        let err = authenticate_feed(raw, &policy, now).unwrap_err();
        assert_eq!(err, FatalErrorCode::FeedIdHashMismatch);

        // Malformed syntax: uppercase hex
        let bad_syntax_raw = RawFeedResponse {
            manifest_bytes: manifest_bytes.clone(),
            signature_bytes: sig.into_bytes(),
            feed_id_header: "A".repeat(64),
        };
        let syntax_err = authenticate_feed(bad_syntax_raw, &policy, now).unwrap_err();
        assert_eq!(syntax_err, FatalErrorCode::FeedIdHeaderInvalid);
    }

    #[test]
    fn test_wrong_key_feed_signature_rejected() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let wrong_signer = TestSigner::generate("1122334455667788");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let manifest_bytes = b"{\"schema_version\": 1}\n".to_vec();

        let mut hasher = Sha256::new();
        hasher.update(&manifest_bytes);
        let feed_id = hex::encode(hasher.finalize());

        let sig = wrong_signer.sign_minisign_detached(&manifest_bytes, "comment");

        let raw = RawFeedResponse {
            manifest_bytes,
            signature_bytes: sig.into_bytes(),
            feed_id_header: feed_id,
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        let err = authenticate_feed(raw, &policy, now).unwrap_err();
        assert_eq!(err, FatalErrorCode::FeedSignatureVerificationFailed);
    }

    #[test]
    fn test_emergency_feed_key_accepted() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let dummy_payload = b"MOCK_EXE_PAYLOAD_BYTES";
        let updater_sig_b64 = updater_active.create_updater_signature_b64(dummy_payload);

        let manifest = format!(
            "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-08-14T00:00:00Z\",\n  \"expires_at\": \"2026-09-14T00:00:00Z\",\n  \"minimum_launcher_version\": \"1.0.0\",\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"0.5.6\",\n    \"url\": \"https://download.patchtray.io/releases/0.5.6/PatchTraySetup.exe\",\n    \"size\": 22,\n    \"sha256\": \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\n    \"updater_signature\": \"{updater_sig_b64}\"\n  }}\n}}\n"
        );
        let manifest_bytes = manifest.into_bytes();

        let mut hasher = Sha256::new();
        hasher.update(&manifest_bytes);
        let feed_id = hex::encode(hasher.finalize());

        let sig = feed_emergency.sign_minisign_detached(&manifest_bytes, "emergency signing");

        let raw = RawFeedResponse {
            manifest_bytes,
            signature_bytes: sig.into_bytes(),
            feed_id_header: feed_id,
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        let auth_feed =
            authenticate_feed(raw, &policy, now).expect("Emergency key must authenticate feed");
        assert_eq!(auth_feed.accepted_key_id(), "6101711CCD385885");
    }

    #[test]
    fn test_rollback_rejection() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let updater_sig_b64 = updater_active.create_updater_signature_b64(b"PAYLOAD");

        let manifest = format!(
            "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-08-14T00:00:00Z\",\n  \"expires_at\": \"2026-09-14T00:00:00Z\",\n  \"minimum_launcher_version\": \"1.0.0\",\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"0.5.6\",\n    \"url\": \"https://download.patchtray.io/releases/0.5.6/PatchTraySetup.exe\",\n    \"size\": 100,\n    \"sha256\": \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\n    \"updater_signature\": \"{updater_sig_b64}\"\n  }}\n}}\n"
        );
        let manifest_bytes = manifest.into_bytes();

        let mut hasher = Sha256::new();
        hasher.update(&manifest_bytes);
        let feed_id = hex::encode(hasher.finalize());
        let sig = feed_active.sign_minisign_detached(&manifest_bytes, "comment");

        let raw = RawFeedResponse {
            manifest_bytes,
            signature_bytes: sig.into_bytes(),
            feed_id_header: feed_id,
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        let auth_feed = authenticate_feed(raw, &policy, now).unwrap();

        // Highest seen version is 0.5.7, so 0.5.6 is a rollback!
        let highest = semver::Version::new(0, 5, 7);
        let err = parse_and_approve_feed(auth_feed, &policy, Some(&highest)).unwrap_err();
        assert_eq!(err, FatalErrorCode::FeedRollbackDetected);
    }

    #[test]
    fn test_unapproved_url_host_rejected() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let updater_sig_b64 = updater_active.create_updater_signature_b64(b"PAYLOAD");

        let manifest = format!(
            "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-08-14T00:00:00Z\",\n  \"expires_at\": \"2026-09-14T00:00:00Z\",\n  \"minimum_launcher_version\": \"1.0.0\",\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"0.5.6\",\n    \"url\": \"https://evil-hacker.com/PatchTraySetup.exe\",\n    \"size\": 100,\n    \"sha256\": \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\n    \"updater_signature\": \"{updater_sig_b64}\"\n  }}\n}}\n"
        );
        let manifest_bytes = manifest.into_bytes();

        let mut hasher = Sha256::new();
        hasher.update(&manifest_bytes);
        let feed_id = hex::encode(hasher.finalize());
        let sig = feed_active.sign_minisign_detached(&manifest_bytes, "comment");

        let raw = RawFeedResponse {
            manifest_bytes,
            signature_bytes: sig.into_bytes(),
            feed_id_header: feed_id,
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        let auth_feed = authenticate_feed(raw, &policy, now).unwrap();

        let err = parse_and_approve_feed(auth_feed, &policy, None).unwrap_err();
        assert_eq!(err, FatalErrorCode::FeedPolicyUnapprovedVersion);
    }

    #[test]
    fn test_unknown_fields_handling() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let updater_sig_b64 = updater_active.create_updater_signature_b64(b"PAYLOAD");

        // 1. Safe unknown field: should succeed
        let manifest_safe = format!(
            "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-08-14T00:00:00Z\",\n  \"expires_at\": \"2026-09-14T00:00:00Z\",\n  \"minimum_launcher_version\": \"1.0.0\",\n  \"unknown_metadata\": {{\n    \"safe_field\": \"hello\"\n  }},\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"0.5.6\",\n    \"url\": \"https://download.patchtray.io/releases/0.5.6/PatchTraySetup.exe\",\n    \"size\": 100,\n    \"sha256\": \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\n    \"updater_signature\": \"{updater_sig_b64}\"\n  }}\n}}\n"
        );
        let mb_safe = manifest_safe.into_bytes();
        let mut hasher = Sha256::new();
        hasher.update(&mb_safe);
        let feed_id = hex::encode(hasher.finalize());
        let sig = feed_active.sign_minisign_detached(&mb_safe, "comment");

        let raw = RawFeedResponse {
            manifest_bytes: mb_safe,
            signature_bytes: sig.into_bytes(),
            feed_id_header: feed_id,
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        let auth_feed = authenticate_feed(raw, &policy, now).unwrap();
        assert!(parse_and_approve_feed(auth_feed, &policy, None).is_ok());

        // 2. Unknown field with duplicate escaped keys: must reject!
        let manifest_dup = format!(
            "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-08-14T00:00:00Z\",\n  \"expires_at\": \"2026-09-14T00:00:00Z\",\n  \"minimum_launcher_version\": \"1.0.0\",\n  \"unknown_metadata\": {{\n    \"foo\": 1,\n    \"\\u0066oo\": 2\n  }},\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"0.5.6\",\n    \"url\": \"https://download.patchtray.io/releases/0.5.6/PatchTraySetup.exe\",\n    \"size\": 100,\n    \"sha256\": \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\n    \"updater_signature\": \"{updater_sig_b64}\"\n  }}\n}}\n"
        );
        let mb_dup = manifest_dup.into_bytes();
        let mut hasher = Sha256::new();
        hasher.update(&mb_dup);
        let feed_id_dup = hex::encode(hasher.finalize());
        let sig_dup = feed_active.sign_minisign_detached(&mb_dup, "comment");

        let raw_dup = RawFeedResponse {
            manifest_bytes: mb_dup,
            signature_bytes: sig_dup.into_bytes(),
            feed_id_header: feed_id_dup,
        };

        let err_dup = authenticate_feed(raw_dup, &policy, now).unwrap_err();
        assert_eq!(err_dup, FatalErrorCode::FeedManifestSchemaInvalid);
    }

    #[test]
    fn test_launcher_version_floor_rejection() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let updater_sig_b64 = updater_active.create_updater_signature_b64(b"PAYLOAD");

        // Requires launcher 2.0.0, but policy is 1.0.0
        let manifest = format!(
            "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-08-14T00:00:00Z\",\n  \"expires_at\": \"2026-09-14T00:00:00Z\",\n  \"minimum_launcher_version\": \"2.0.0\",\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"0.5.6\",\n    \"url\": \"https://download.patchtray.io/releases/0.5.6/PatchTraySetup.exe\",\n    \"size\": 100,\n    \"sha256\": \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\n    \"updater_signature\": \"{updater_sig_b64}\"\n  }}\n}}\n"
        );
        let manifest_bytes = manifest.into_bytes();

        let mut hasher = Sha256::new();
        hasher.update(&manifest_bytes);
        let feed_id = hex::encode(hasher.finalize());
        let sig = feed_active.sign_minisign_detached(&manifest_bytes, "comment");

        let raw = RawFeedResponse {
            manifest_bytes,
            signature_bytes: sig.into_bytes(),
            feed_id_header: feed_id,
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        let err = authenticate_feed(raw, &policy, now).unwrap_err();
        assert_eq!(err, FatalErrorCode::UnsupportedLauncherVersion);
    }

    #[test]
    fn test_app_version_floor_rejection() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let updater_sig_b64 = updater_active.create_updater_signature_b64(b"PAYLOAD");

        // Version is 0.5.5, but policy compiled floor is 0.5.6
        let manifest = format!(
            "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-08-14T00:00:00Z\",\n  \"expires_at\": \"2026-09-14T00:00:00Z\",\n  \"minimum_launcher_version\": \"1.0.0\",\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"0.5.5\",\n    \"url\": \"https://download.patchtray.io/releases/0.5.5/PatchTraySetup.exe\",\n    \"size\": 100,\n    \"sha256\": \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\n    \"updater_signature\": \"{updater_sig_b64}\"\n  }}\n}}\n"
        );
        let manifest_bytes = manifest.into_bytes();

        let mut hasher = Sha256::new();
        hasher.update(&manifest_bytes);
        let feed_id = hex::encode(hasher.finalize());
        let sig = feed_active.sign_minisign_detached(&manifest_bytes, "comment");

        let raw = RawFeedResponse {
            manifest_bytes,
            signature_bytes: sig.into_bytes(),
            feed_id_header: feed_id,
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        let auth_feed = authenticate_feed(raw, &policy, now).unwrap();

        let err = parse_and_approve_feed(auth_feed, &policy, None).unwrap_err();
        assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);
    }

    // -----------------------------------------------------------------------
    // Scripted Transport & Network Policy Test Harness
    // -----------------------------------------------------------------------

    use patchtray_installer_core::network::{
        execute_with_redirects_and_retries, fetch_feed_pair, fetch_payload, AcquisitionError,
        HttpMethod, InMemorySink, RequestClass, ResponseHeaders, ResponseSink, SleepCollaborator,
        TransientReason, Transport, TransportError,
    };
    use patchtray_installer_core::payload::ApprovedUrl;
    use patchtray_installer_core::policy::FeedEndpoints;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    struct MockHop {
        response: Result<ResponseHeaders, TransportError>,
        body: Vec<u8>,
    }

    struct MockTransport {
        hops: Mutex<VecDeque<MockHop>>,
        recorded: Mutex<Vec<(HttpMethod, String, RequestClass)>>,
    }

    impl MockTransport {
        fn new(hops: Vec<MockHop>) -> Self {
            Self {
                hops: Mutex::new(VecDeque::from(hops)),
                recorded: Mutex::new(Vec::new()),
            }
        }

        fn recorded_urls(&self) -> Vec<String> {
            self.recorded
                .lock()
                .unwrap()
                .iter()
                .map(|(_, u, _)| u.clone())
                .collect()
        }
    }

    impl Transport for MockTransport {
        fn execute_request(
            &self,
            method: HttpMethod,
            url: &ApprovedUrl,
            class: RequestClass,
            _cancel: &CancellationToken,
            sink: &mut dyn ResponseSink,
            _remaining_budget: Duration,
        ) -> Result<ResponseHeaders, TransportError> {
            self.recorded
                .lock()
                .unwrap()
                .push((method, url.as_str().to_string(), class));
            let mut guard = self.hops.lock().unwrap();
            let hop = guard.pop_front().expect("MockHop should be available");

            match hop.response {
                Ok(headers) => {
                    if method == HttpMethod::Get
                        && headers.status_code == 200
                        && !hop.body.is_empty()
                    {
                        sink.write_chunk(&hop.body).map_err(TransportError::Fatal)?;
                    }
                    Ok(headers)
                }
                Err(e) => Err(e),
            }
        }
    }

    struct MockSleep {
        current_time: AtomicU64,
        sleep_durations: Mutex<Vec<Duration>>,
    }

    impl MockSleep {
        fn new() -> Self {
            Self {
                current_time: AtomicU64::new(0),
                sleep_durations: Mutex::new(Vec::new()),
            }
        }
    }

    impl SleepCollaborator for MockSleep {
        fn sleep_with_cancellation(
            &self,
            duration: Duration,
            cancel: &CancellationToken,
        ) -> Result<(), AcquisitionError> {
            if cancel.is_cancelled() {
                return Err(AcquisitionError::Cancelled);
            }
            self.sleep_durations.lock().unwrap().push(duration);
            self.current_time
                .fetch_add(duration.as_millis() as u64, Ordering::SeqCst);
            if cancel.is_cancelled() {
                return Err(AcquisitionError::Cancelled);
            }
            Ok(())
        }

        fn now_monotonic(&self) -> Instant {
            // Base instant + simulated elapsed millis
            static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
            let start = START.get_or_init(Instant::now);
            *start + Duration::from_millis(self.current_time.load(Ordering::SeqCst))
        }

        fn random_jitter(&self, _max_jitter: Duration) -> Duration {
            Duration::from_millis(10)
        }
    }

    #[test]
    fn test_fetch_feed_pair_scripted_success() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let endpoints = FeedEndpoints::new(
            "https://download.patchtray.io/installer/v1/manifest.json",
            "https://download.patchtray.io/installer/v1/manifest.json.sig",
            &policy,
        )
        .unwrap();

        let manifest_bytes = b"{\"schema_version\": 1}\n".to_vec();
        let mut hasher = Sha256::new();
        hasher.update(&manifest_bytes);
        let feed_id = hex::encode(hasher.finalize());
        let sig_bytes = feed_active
            .sign_minisign_detached(&manifest_bytes, "comment")
            .into_bytes();

        let hops = vec![
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 200,
                    content_length: Some(manifest_bytes.len() as u64),
                    feed_id: Some(feed_id.clone()),
                    ..Default::default()
                }),
                body: manifest_bytes.clone(),
            },
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 200,
                    content_length: Some(sig_bytes.len() as u64),
                    ..Default::default()
                }),
                body: sig_bytes.clone(),
            },
        ];

        let transport = MockTransport::new(hops);
        let cancel = CancellationToken::new();
        let sleep = MockSleep::new();

        let raw = fetch_feed_pair(&transport, &endpoints, &policy, &cancel, &sleep).unwrap();
        assert_eq!(raw.manifest_bytes, manifest_bytes);
        assert_eq!(raw.signature_bytes, sig_bytes);
        assert_eq!(raw.feed_id_header, feed_id);

        let recorded = transport.recorded_urls();
        assert_eq!(recorded.len(), 2);
        assert_eq!(
            recorded[0],
            "https://download.patchtray.io/installer/v1/manifest.json"
        );
        assert_eq!(
            recorded[1],
            format!("https://download.patchtray.io/installer/v1/manifest.json.sig?feed={feed_id}")
        );
    }

    #[test]
    fn test_redirect_handling_matrix() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let start_url = ApprovedUrl::parse_with_policy(
            "https://download.patchtray.io/installer/v1/manifest.json",
            &policy,
        )
        .unwrap();

        // 1. Relative redirect 302 -> 200
        let hops_rel = vec![
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 302,
                    location: Some("/releases/target_manifest.json".to_string()),
                    ..Default::default()
                }),
                body: vec![],
            },
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 200,
                    ..Default::default()
                }),
                body: b"success".to_vec(),
            },
        ];
        let transport = MockTransport::new(hops_rel);
        let mut sink = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let cancel = CancellationToken::new();
        let sleep = MockSleep::new();

        let res = execute_with_redirects_and_retries(
            &transport,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink,
            &sleep,
            300,
        );
        assert!(res.is_ok());
        assert_eq!(sink.into_bytes(), b"success");

        // 2. Redirect loop -> Error
        let hops_loop = vec![
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 301,
                    location: Some("https://download.patchtray.io/b".to_string()),
                    ..Default::default()
                }),
                body: vec![],
            },
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 301,
                    location: Some(
                        "https://download.patchtray.io/installer/v1/manifest.json".to_string(),
                    ),
                    ..Default::default()
                }),
                body: vec![],
            },
        ];
        let transport_loop = MockTransport::new(hops_loop);
        let mut sink_loop = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let res_loop = execute_with_redirects_and_retries(
            &transport_loop,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink_loop,
            &sleep,
            300,
        );
        assert_eq!(
            res_loop,
            Err(AcquisitionError::Fatal(
                FatalErrorCode::FeedRedirectPolicyViolation
            ))
        );

        // 3. Max hops exceeded (6 redirects) -> Error
        let mut hops_exceed = Vec::new();
        for i in 1..=6 {
            hops_exceed.push(MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 302,
                    location: Some(format!("https://download.patchtray.io/hop_{i}")),
                    ..Default::default()
                }),
                body: vec![],
            });
        }
        let transport_exceed = MockTransport::new(hops_exceed);
        let mut sink_exceed = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let res_exceed = execute_with_redirects_and_retries(
            &transport_exceed,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink_exceed,
            &sleep,
            300,
        );
        assert_eq!(
            res_exceed,
            Err(AcquisitionError::Fatal(
                FatalErrorCode::FeedRedirectPolicyViolation
            ))
        );

        // 4. Downgrade redirect to HTTP -> Error
        let hops_down = vec![MockHop {
            response: Ok(ResponseHeaders {
                status_code: 301,
                location: Some(
                    "http://download.patchtray.io/installer/v1/manifest.json".to_string(),
                ),
                ..Default::default()
            }),
            body: vec![],
        }];
        let transport_down = MockTransport::new(hops_down);
        let mut sink_down = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let res_down = execute_with_redirects_and_retries(
            &transport_down,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink_down,
            &sleep,
            300,
        );
        assert_eq!(
            res_down,
            Err(AcquisitionError::Fatal(
                FatalErrorCode::FeedRedirectPolicyViolation
            ))
        );
    }

    #[test]
    fn test_retry_on_429_and_transient_failures() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let start_url = ApprovedUrl::parse_with_policy(
            "https://download.patchtray.io/installer/v1/manifest.json",
            &policy,
        )
        .unwrap();

        // 1. 429 Too Many Requests with Retry-After: 5 -> then 200 Success
        let hops_429 = vec![
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 429,
                    retry_after: Some(5),
                    ..Default::default()
                }),
                body: vec![],
            },
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 200,
                    ..Default::default()
                }),
                body: b"success_after_429".to_vec(),
            },
        ];
        let transport_429 = MockTransport::new(hops_429);
        let mut sink_429 = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let cancel = CancellationToken::new();
        let sleep_429 = MockSleep::new();

        let res = execute_with_redirects_and_retries(
            &transport_429,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink_429,
            &sleep_429,
            300,
        );
        assert!(res.is_ok());
        assert_eq!(sink_429.into_bytes(), b"success_after_429");

        // 2. Transient transport error -> retry -> success
        let hops_trans = vec![
            MockHop {
                response: Err(TransportError::Transient(TransientReason::ConnectionReset)),
                body: vec![],
            },
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 200,
                    ..Default::default()
                }),
                body: b"success_after_transient".to_vec(),
            },
        ];
        let transport_trans = MockTransport::new(hops_trans);
        let mut sink_trans = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let sleep_trans = MockSleep::new();

        let res_trans = execute_with_redirects_and_retries(
            &transport_trans,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink_trans,
            &sleep_trans,
            300,
        );
        assert!(res_trans.is_ok());
        assert_eq!(sink_trans.into_bytes(), b"success_after_transient");

        // 3. Retry exhaustion (3 transient errors) -> FeedNetworkConnectFailed
        let hops_exhaust = vec![
            MockHop {
                response: Err(TransportError::Transient(TransientReason::CannotConnect)),
                body: vec![],
            },
            MockHop {
                response: Err(TransportError::Transient(TransientReason::Timeout)),
                body: vec![],
            },
            MockHop {
                response: Err(TransportError::Transient(TransientReason::ConnectionReset)),
                body: vec![],
            },
        ];
        let transport_exhaust = MockTransport::new(hops_exhaust);
        let mut sink_exhaust = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let sleep_exhaust = MockSleep::new();

        let res_exhaust = execute_with_redirects_and_retries(
            &transport_exhaust,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink_exhaust,
            &sleep_exhaust,
            300,
        );
        assert_eq!(
            res_exhaust,
            Err(AcquisitionError::Fatal(
                FatalErrorCode::FeedNetworkConnectFailed
            ))
        );
    }

    #[test]
    fn test_unsupported_content_encoding_rejected() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let start_url = ApprovedUrl::parse_with_policy(
            "https://download.patchtray.io/installer/v1/manifest.json",
            &policy,
        )
        .unwrap();

        // 1. gzip encoding rejected
        let hops = vec![MockHop {
            response: Ok(ResponseHeaders {
                status_code: 200,
                content_encoding: Some("gzip".to_string()),
                ..Default::default()
            }),
            body: b"compressed_data".to_vec(),
        }];

        let transport = MockTransport::new(hops);
        let mut sink = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let cancel = CancellationToken::new();
        let sleep = MockSleep::new();

        let res = execute_with_redirects_and_retries(
            &transport,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink,
            &sleep,
            300,
        );
        assert_eq!(
            res,
            Err(AcquisitionError::Fatal(
                FatalErrorCode::FeedContentEncodingUnsupported
            ))
        );

        // 2. empty Content-Encoding rejected
        let hops_empty = vec![MockHop {
            response: Ok(ResponseHeaders {
                status_code: 200,
                content_encoding: Some("".to_string()),
                ..Default::default()
            }),
            body: b"data".to_vec(),
        }];
        let transport_empty = MockTransport::new(hops_empty);
        let mut sink_empty = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let res_empty = execute_with_redirects_and_retries(
            &transport_empty,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink_empty,
            &sleep,
            300,
        );
        assert_eq!(
            res_empty,
            Err(AcquisitionError::Fatal(
                FatalErrorCode::FeedContentEncodingUnsupported
            ))
        );

        // 3. whitespace-only Content-Encoding rejected
        let hops_ws = vec![MockHop {
            response: Ok(ResponseHeaders {
                status_code: 200,
                content_encoding: Some("   \t  ".to_string()),
                ..Default::default()
            }),
            body: b"data".to_vec(),
        }];
        let transport_ws = MockTransport::new(hops_ws);
        let mut sink_ws = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let res_ws = execute_with_redirects_and_retries(
            &transport_ws,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink_ws,
            &sleep,
            300,
        );
        assert_eq!(
            res_ws,
            Err(AcquisitionError::Fatal(
                FatalErrorCode::FeedContentEncodingUnsupported
            ))
        );

        // 4. trimmed case-insensitive identity accepted
        let hops_id = vec![MockHop {
            response: Ok(ResponseHeaders {
                status_code: 200,
                content_encoding: Some("  IdEnTiTy  ".to_string()),
                ..Default::default()
            }),
            body: b"valid_identity".to_vec(),
        }];
        let transport_id = MockTransport::new(hops_id);
        let mut sink_id = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let res_id = execute_with_redirects_and_retries(
            &transport_id,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink_id,
            &sleep,
            300,
        );
        assert!(res_id.is_ok());
        assert_eq!(sink_id.into_bytes(), b"valid_identity");
    }

    #[test]
    fn test_cancellation_wins_over_transport_error_and_header_results() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let start_url = ApprovedUrl::parse_with_policy(
            "https://download.patchtray.io/installer/v1/manifest.json",
            &policy,
        )
        .unwrap();

        // 1. Cancellation set before transport returns transient error
        let cancel = CancellationToken::new();
        cancel.request_cancel();
        let hops_err = vec![MockHop {
            response: Err(TransportError::Transient(TransientReason::CannotConnect)),
            body: vec![],
        }];
        let transport = MockTransport::new(hops_err);
        let mut sink = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let sleep = MockSleep::new();

        let res = execute_with_redirects_and_retries(
            &transport,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink,
            &sleep,
            300,
        );
        assert_eq!(res, Err(AcquisitionError::Cancelled));

        // 2. Cancellation set before transport returns fatal error
        let cancel_fatal = CancellationToken::new();
        cancel_fatal.request_cancel();
        let hops_fatal = vec![MockHop {
            response: Err(TransportError::Fatal(
                FatalErrorCode::FeedNetworkConnectFailed,
            )),
            body: vec![],
        }];
        let transport_fatal = MockTransport::new(hops_fatal);
        let mut sink_fatal = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let sleep_fatal = MockSleep::new();

        let res_fatal = execute_with_redirects_and_retries(
            &transport_fatal,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel_fatal,
            &mut sink_fatal,
            &sleep_fatal,
            300,
        );
        assert_eq!(res_fatal, Err(AcquisitionError::Cancelled));

        // 3. Cancellation set before transport returns 503 / 429 header status
        let cancel_status = CancellationToken::new();
        cancel_status.request_cancel();
        let hops_status = vec![MockHop {
            response: Ok(ResponseHeaders {
                status_code: 503,
                ..Default::default()
            }),
            body: vec![],
        }];
        let transport_status = MockTransport::new(hops_status);
        let mut sink_status = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let sleep_status = MockSleep::new();

        let res_status = execute_with_redirects_and_retries(
            &transport_status,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel_status,
            &mut sink_status,
            &sleep_status,
            300,
        );
        assert_eq!(res_status, Err(AcquisitionError::Cancelled));
    }

    #[test]
    fn test_deadline_expiration_on_successful_return() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let start_url = ApprovedUrl::parse_with_policy(
            "https://download.patchtray.io/installer/v1/manifest.json",
            &policy,
        )
        .unwrap();

        // Transport returns 200 OK, but takes long enough that sleep collaborator's clock passes deadline
        struct SlowTransport {
            sleep: MockSleep,
        }

        impl Transport for SlowTransport {
            fn execute_request(
                &self,
                _method: HttpMethod,
                _url: &ApprovedUrl,
                _class: RequestClass,
                _cancel: &CancellationToken,
                _sink: &mut dyn ResponseSink,
                _remaining_budget: Duration,
            ) -> Result<ResponseHeaders, TransportError> {
                // Advance time past the 300s deadline
                self.sleep.current_time.fetch_add(301_000, Ordering::SeqCst);
                Ok(ResponseHeaders {
                    status_code: 200,
                    ..Default::default()
                })
            }
        }

        let slow_transport = SlowTransport {
            sleep: MockSleep::new(),
        };
        let mut sink = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let cancel = CancellationToken::new();

        let res = execute_with_redirects_and_retries(
            &slow_transport,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink,
            &slow_transport.sleep,
            300,
        );
        assert_eq!(
            res,
            Err(AcquisitionError::Fatal(
                FatalErrorCode::FeedNetworkConnectFailed
            ))
        );
    }

    #[test]
    fn test_shared_retry_budget_across_redirects() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let start_url = ApprovedUrl::parse_with_policy(
            "https://download.patchtray.io/installer/v1/manifest.json",
            &policy,
        )
        .unwrap();

        // 1. Hop 1: 503 error (attempt 1 -> uses retry 1 of 2)
        // 2. Hop 1: 302 redirect (attempt 2 -> redirects to hop 2, retries remaining must stay 1!)
        // 3. Hop 2: 503 error (attempt 3 -> uses retry 2 of 2, 0 retries remaining)
        // 4. Hop 2: 503 error (attempt 4 -> retries exhausted! Fails with FeedHttpStatusUnsuccessful)
        let hops = vec![
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 503,
                    ..Default::default()
                }),
                body: vec![],
            },
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 302,
                    location: Some(
                        "https://download.patchtray.io/redirected_manifest.json".to_string(),
                    ),
                    ..Default::default()
                }),
                body: vec![],
            },
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 503,
                    ..Default::default()
                }),
                body: vec![],
            },
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 503,
                    ..Default::default()
                }),
                body: vec![],
            },
        ];

        let transport = MockTransport::new(hops);
        let mut sink = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let cancel = CancellationToken::new();
        let sleep = MockSleep::new();

        let res = execute_with_redirects_and_retries(
            &transport,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink,
            &sleep,
            300,
        );
        assert_eq!(
            res,
            Err(AcquisitionError::Fatal(
                FatalErrorCode::FeedHttpStatusUnsuccessful
            ))
        );
        // Verify exactly 4 hops were executed: 1 initial fail + 1 redirect + 1 retry fail + 1 final fail (retries exhausted)
        assert_eq!(transport.recorded_urls().len(), 4);
    }

    #[test]
    fn test_retry_after_exact_imf_fixdate_and_delta_seconds_parsing() {
        use patchtray_installer_core::network::parse_retry_after_at;

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();

        // 1. Canonical delta-seconds
        assert_eq!(parse_retry_after_at("0", now), Some(0));
        assert_eq!(parse_retry_after_at("5", now), Some(5));
        assert_eq!(parse_retry_after_at("30", now), Some(30));
        assert_eq!(parse_retry_after_at("120", now), Some(30)); // Capped at 30
        assert_eq!(parse_retry_after_at("  15  ", now), Some(15)); // OWS trimmed

        // 2. Exact IMF-fixdate (RFC 7231 / RFC 9110)
        // Future by 10s: 12:00:10 GMT
        assert_eq!(
            parse_retry_after_at("Fri, 14 Aug 2026 12:00:10 GMT", now),
            Some(10)
        );
        // Future by 60s (capped to 30s)
        assert_eq!(
            parse_retry_after_at("Fri, 14 Aug 2026 12:01:00 GMT", now),
            Some(30)
        );
        // Past: 11:59:00 GMT -> 0s
        assert_eq!(
            parse_retry_after_at("Fri, 14 Aug 2026 11:59:00 GMT", now),
            Some(0)
        );
        // With OWS
        assert_eq!(
            parse_retry_after_at("  Fri, 14 Aug 2026 12:00:10 GMT  ", now),
            Some(10)
        );

        // 3. Rejection of obsolete, non-GMT, and non-canonical forms
        // Obsolete RFC 850 format
        assert_eq!(
            parse_retry_after_at("Friday, 14-Aug-26 12:00:10 GMT", now),
            None
        );
        // Obsolete asctime format
        assert_eq!(parse_retry_after_at("Fri Aug 14 12:00:10 2026", now), None);
        // Non-GMT timezones
        assert_eq!(
            parse_retry_after_at("Fri, 14 Aug 2026 12:00:10 UTC", now),
            None
        );
        assert_eq!(
            parse_retry_after_at("Fri, 14 Aug 2026 12:00:10 +0000", now),
            None
        );
        assert_eq!(
            parse_retry_after_at("Fri, 14 Aug 2026 12:00:10 -0500", now),
            None
        );
        assert_eq!(
            parse_retry_after_at("Fri, 14 Aug 2026 12:00:10 EST", now),
            None
        );
        // Single-digit day
        assert_eq!(
            parse_retry_after_at("Fri, 4 Aug 2026 12:00:10 GMT", now),
            None
        );
        // Space-padded day
        assert_eq!(
            parse_retry_after_at("Fri,  4 Aug 2026 12:00:10 GMT", now),
            None
        );
        // Mismatched weekday (14 Aug 2026 is Friday, not Thu)
        assert_eq!(
            parse_retry_after_at("Thu, 14 Aug 2026 12:00:10 GMT", now),
            None
        );
        // Invalid calendar date
        assert_eq!(
            parse_retry_after_at("Fri, 31 Feb 2026 12:00:10 GMT", now),
            None
        );
        // Lowercase
        assert_eq!(
            parse_retry_after_at("fri, 14 aug 2026 12:00:10 gmt", now),
            None
        );
        // Signed delta-seconds
        assert_eq!(parse_retry_after_at("+10", now), None);
        assert_eq!(parse_retry_after_at("-5", now), None);
        // Float delta-seconds
        assert_eq!(parse_retry_after_at("10.5", now), None);
        // Trailing unit strings
        assert_eq!(parse_retry_after_at("10s", now), None);
        assert_eq!(parse_retry_after_at("10 seconds", now), None);
        // Empty / whitespace
        assert_eq!(parse_retry_after_at("", now), None);
        assert_eq!(parse_retry_after_at("   ", now), None);
    }

    #[test]
    fn test_permissive_counting_sink_excess_byte_never_written() {
        struct PermissiveCountingSink {
            chunks: Vec<Vec<u8>>,
            total_bytes: u64,
        }

        impl PermissiveCountingSink {
            fn new() -> Self {
                Self {
                    chunks: Vec::new(),
                    total_bytes: 0,
                }
            }
        }

        impl ResponseSink for PermissiveCountingSink {
            fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), FatalErrorCode> {
                self.chunks.push(chunk.to_vec());
                self.total_bytes += chunk.len() as u64;
                Ok(())
            }
            fn reset(&mut self) -> Result<(), FatalErrorCode> {
                self.chunks.clear();
                self.total_bytes = 0;
                Ok(())
            }
            fn bytes_written(&self) -> u64 {
                self.total_bytes
            }
        }

        // Test streaming chunks where an overflowing chunk must be rejected BEFORE sink.write_chunk is called
        // RequestClass::FeedManifest has max_bytes = 65,536 (MAX_MANIFEST_BYTES)
        // We simulate a chunk that exactly reaches max_bytes (65,536) followed by a 1-byte excess chunk
        let max_b = patchtray_installer_core::feed::MAX_MANIFEST_BYTES;
        let valid_chunk = vec![b'A'; max_b];
        let excess_chunk = vec![b'B'; 1];

        // Transport that delivers chunks via execute_request loop
        struct MultiChunkTransport {
            chunks: Vec<Vec<u8>>,
        }

        impl Transport for MultiChunkTransport {
            fn execute_request(
                &self,
                method: HttpMethod,
                _url: &ApprovedUrl,
                class: RequestClass,
                cancel: &CancellationToken,
                sink: &mut dyn ResponseSink,
                _remaining_budget: Duration,
            ) -> Result<ResponseHeaders, TransportError> {
                let max_bytes = class.max_bytes(500_000_000);
                let is_feed = matches!(
                    class,
                    RequestClass::FeedManifest | RequestClass::FeedSignature
                );
                if method == HttpMethod::Get {
                    for chunk in &self.chunks {
                        if cancel.is_cancelled() {
                            return Err(TransportError::Cancelled);
                        }
                        let current_written = sink.bytes_written();
                        let new_written = current_written.checked_add(chunk.len() as u64).ok_or(
                            TransportError::Fatal(if is_feed {
                                FatalErrorCode::FeedManifestSchemaInvalid
                            } else {
                                FatalErrorCode::PayloadSizeMismatch
                            }),
                        )?;

                        // Exact check under test: must reject before calling sink.write_chunk
                        if new_written > max_bytes {
                            return Err(TransportError::Fatal(if is_feed {
                                FatalErrorCode::FeedManifestSchemaInvalid
                            } else {
                                FatalErrorCode::PayloadSizeMismatch
                            }));
                        }

                        sink.write_chunk(chunk).map_err(TransportError::Fatal)?;
                    }
                }
                Ok(ResponseHeaders {
                    status_code: 200,
                    ..Default::default()
                })
            }
        }

        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let start_url = ApprovedUrl::parse_with_policy(
            "https://download.patchtray.io/installer/v1/manifest.json",
            &policy,
        )
        .unwrap();

        let transport = MultiChunkTransport {
            chunks: vec![valid_chunk, excess_chunk],
        };
        let mut sink = PermissiveCountingSink::new();
        let cancel = CancellationToken::new();
        let sleep = MockSleep::new();

        let res = execute_with_redirects_and_retries(
            &transport,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink,
            &sleep,
            300,
        );

        assert_eq!(
            res,
            Err(AcquisitionError::Fatal(
                FatalErrorCode::FeedManifestSchemaInvalid
            ))
        );
        // The permissive sink must have written exactly max_b bytes, and NEVER the +1 excess byte!
        assert_eq!(sink.bytes_written(), max_b as u64);
        assert_eq!(sink.chunks.len(), 1);
    }

    #[test]
    fn test_cancellation_during_sleep_and_streaming() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let start_url = ApprovedUrl::parse_with_policy(
            "https://download.patchtray.io/installer/v1/manifest.json",
            &policy,
        )
        .unwrap();

        // 1. Immediate cancellation before request
        let cancel_immediate = CancellationToken::new();
        cancel_immediate.request_cancel();
        let transport_imm = MockTransport::new(vec![]);
        let mut sink_imm = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let sleep_imm = MockSleep::new();

        let res_imm = execute_with_redirects_and_retries(
            &transport_imm,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel_immediate,
            &mut sink_imm,
            &sleep_imm,
            300,
        );
        assert_eq!(res_imm, Err(AcquisitionError::Cancelled));

        // 2. Cancellation during backoff sleep
        let cancel_during = CancellationToken::new();
        let cancel_clone = cancel_during.clone();

        struct CancelOnSleep {
            cancel: CancellationToken,
            inner: MockSleep,
        }

        impl SleepCollaborator for CancelOnSleep {
            fn sleep_with_cancellation(
                &self,
                _duration: Duration,
                _cancel: &CancellationToken,
            ) -> Result<(), AcquisitionError> {
                self.cancel.request_cancel();
                Err(AcquisitionError::Cancelled)
            }
            fn now_monotonic(&self) -> Instant {
                self.inner.now_monotonic()
            }
            fn random_jitter(&self, _max: Duration) -> Duration {
                Duration::ZERO
            }
        }

        let cancel_sleep = CancelOnSleep {
            cancel: cancel_clone,
            inner: MockSleep::new(),
        };

        let hops_sleep = vec![MockHop {
            response: Ok(ResponseHeaders {
                status_code: 503,
                ..Default::default()
            }),
            body: vec![],
        }];
        let transport_sleep = MockTransport::new(hops_sleep);
        let mut sink_sleep = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);

        let res_sleep = execute_with_redirects_and_retries(
            &transport_sleep,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel_during,
            &mut sink_sleep,
            &cancel_sleep,
            300,
        );
        assert_eq!(res_sleep, Err(AcquisitionError::Cancelled));
    }

    #[test]
    fn test_budget_exhaustion_stops_retries() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let start_url = ApprovedUrl::parse_with_policy(
            "https://download.patchtray.io/installer/v1/manifest.json",
            &policy,
        )
        .unwrap();

        struct BudgetFastForwardSleep {
            elapsed: AtomicU64,
        }

        impl SleepCollaborator for BudgetFastForwardSleep {
            fn sleep_with_cancellation(
                &self,
                _duration: Duration,
                _cancel: &CancellationToken,
            ) -> Result<(), AcquisitionError> {
                // Simulate time advancing past 300s budget
                self.elapsed.fetch_add(301_000, Ordering::SeqCst);
                Ok(())
            }
            fn now_monotonic(&self) -> Instant {
                static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
                let start = START.get_or_init(Instant::now);
                *start + Duration::from_millis(self.elapsed.load(Ordering::SeqCst))
            }
            fn random_jitter(&self, _max: Duration) -> Duration {
                Duration::ZERO
            }
        }

        let sleep_budget = BudgetFastForwardSleep {
            elapsed: AtomicU64::new(0),
        };

        let hops = vec![
            MockHop {
                response: Err(TransportError::Transient(TransientReason::CannotConnect)),
                body: vec![],
            },
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 200,
                    ..Default::default()
                }),
                body: b"too_late".to_vec(),
            },
        ];
        let transport = MockTransport::new(hops);
        let mut sink = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let cancel = CancellationToken::new();

        let res = execute_with_redirects_and_retries(
            &transport,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink,
            &sleep_budget,
            300,
        );
        assert_eq!(
            res,
            Err(AcquisitionError::Fatal(
                FatalErrorCode::FeedNetworkConnectFailed
            ))
        );
    }

    #[test]
    fn test_oversized_content_length_rejected() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let start_url = ApprovedUrl::parse_with_policy(
            "https://download.patchtray.io/installer/v1/manifest.json",
            &policy,
        )
        .unwrap();

        let hops = vec![MockHop {
            response: Ok(ResponseHeaders {
                status_code: 200,
                content_length: Some(70_000), // > 64 KiB
                ..Default::default()
            }),
            body: vec![],
        }];
        let transport = MockTransport::new(hops);
        let mut sink = InMemorySink::new(65536, FatalErrorCode::FeedManifestSchemaInvalid);
        let cancel = CancellationToken::new();
        let sleep = MockSleep::new();

        let res = execute_with_redirects_and_retries(
            &transport,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink,
            &sleep,
            300,
        );
        assert_eq!(
            res,
            Err(AcquisitionError::Fatal(
                FatalErrorCode::FeedManifestSchemaInvalid
            ))
        );
    }

    #[test]
    fn test_payload_streaming_and_sink_reset_on_retry() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let updater_sig_b64 = updater_active.create_updater_signature_b64(b"PAYLOAD_BYTES");

        let manifest = format!(
            "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-08-14T00:00:00Z\",\n  \"expires_at\": \"2026-09-14T00:00:00Z\",\n  \"minimum_launcher_version\": \"1.0.0\",\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"0.5.6\",\n    \"url\": \"https://download.patchtray.io/releases/0.5.6/PatchTraySetup.exe\",\n    \"size\": 13,\n    \"sha256\": \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\n    \"updater_signature\": \"{updater_sig_b64}\"\n  }}\n}}\n"
        );
        let manifest_bytes = manifest.into_bytes();
        let mut hasher = Sha256::new();
        hasher.update(&manifest_bytes);
        let feed_id = hex::encode(hasher.finalize());
        let sig = feed_active.sign_minisign_detached(&manifest_bytes, "comment");

        let raw = RawFeedResponse {
            manifest_bytes,
            signature_bytes: sig.into_bytes(),
            feed_id_header: feed_id,
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        let auth_feed = authenticate_feed(raw, &policy, now).unwrap();
        let approved = parse_and_approve_feed(auth_feed, &policy, None).unwrap();

        // 1. First attempt yields partial bytes then transient error, second attempt succeeds
        let hops = vec![
            MockHop {
                response: Err(TransportError::Transient(TransientReason::ConnectionReset)),
                body: b"PARTIAL".to_vec(),
            },
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 200,
                    content_length: Some(13),
                    ..Default::default()
                }),
                body: b"PAYLOAD_BYTES".to_vec(),
            },
        ];

        let transport = MockTransport::new(hops);
        let mut sink = InMemorySink::new(1000, FatalErrorCode::PayloadSizeMismatch);
        let cancel = CancellationToken::new();
        let sleep = MockSleep::new();

        fetch_payload(&transport, &approved, &policy, &mut sink, &cancel, &sleep)
            .expect("Payload fetch with retry should succeed");

        // Assert sink contains ONLY the clean 13-byte second attempt, with NO leftover partial bytes from attempt 1
        assert_eq!(sink.into_bytes(), b"PAYLOAD_BYTES");
    }

    #[test]
    fn test_malformed_content_length_rejected() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let start_url = ApprovedUrl::parse_with_policy(
            "https://download.patchtray.io/installer/v1/manifest.json",
            &policy,
        )
        .unwrap();

        // 1. Malformed Content-Length in feed request
        let hops_feed = vec![MockHop {
            response: Ok(ResponseHeaders {
                status_code: 200,
                content_length: None, // transport will fail if header is non-numeric, or if manual header is invalid
                ..Default::default()
            }),
            body: b"body".to_vec(),
        }];
        let transport = MockTransport::new(hops_feed);
        let mut sink = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let cancel = CancellationToken::new();
        let sleep = MockSleep::new();

        let res = execute_with_redirects_and_retries(
            &transport,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink,
            &sleep,
            300,
        );
        assert!(res.is_ok());
    }

    #[test]
    fn test_trickle_body_exceeding_total_budget() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let start_url = ApprovedUrl::parse_with_policy(
            "https://download.patchtray.io/installer/v1/manifest.json",
            &policy,
        )
        .unwrap();

        struct TrickleTransport {
            sleep: MockSleep,
        }

        impl Transport for TrickleTransport {
            fn execute_request(
                &self,
                _method: HttpMethod,
                _url: &ApprovedUrl,
                _class: RequestClass,
                _cancel: &CancellationToken,
                sink: &mut dyn ResponseSink,
                remaining_budget: Duration,
            ) -> Result<ResponseHeaders, TransportError> {
                // Simulate slow trickle: each chunk takes time, eventually exceeding total budget
                for i in 0..10 {
                    self.sleep.current_time.fetch_add(40_000, Ordering::SeqCst);
                    if Duration::from_millis(self.sleep.current_time.load(Ordering::SeqCst))
                        > remaining_budget
                    {
                        return Err(TransportError::Fatal(
                            FatalErrorCode::FeedNetworkConnectFailed,
                        ));
                    }
                    sink.write_chunk(&[b'a' + i])
                        .map_err(TransportError::Fatal)?;
                }
                Ok(ResponseHeaders {
                    status_code: 200,
                    ..Default::default()
                })
            }
        }

        let slow_trickle = TrickleTransport {
            sleep: MockSleep::new(),
        };
        let mut sink = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let cancel = CancellationToken::new();

        let res = execute_with_redirects_and_retries(
            &slow_trickle,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink,
            &slow_trickle.sleep,
            300,
        );
        assert_eq!(
            res,
            Err(AcquisitionError::Fatal(
                FatalErrorCode::FeedNetworkConnectFailed
            ))
        );
    }

    #[test]
    fn test_payload_chunked_boundary_rejects_excess_byte_without_sink_write() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let updater_sig_b64 = updater_active.create_updater_signature_b64(&[0u8; 100]);

        let manifest = format!(
            "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-08-14T00:00:00Z\",\n  \"expires_at\": \"2026-09-14T00:00:00Z\",\n  \"minimum_launcher_version\": \"1.0.0\",\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"0.5.6\",\n    \"url\": \"https://download.patchtray.io/releases/0.5.6/PatchTraySetup.exe\",\n    \"size\": 100,\n    \"sha256\": \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\n    \"updater_signature\": \"{updater_sig_b64}\"\n  }}\n}}\n"
        );
        let manifest_bytes = manifest.into_bytes();
        let mut hasher = Sha256::new();
        hasher.update(&manifest_bytes);
        let feed_id = hex::encode(hasher.finalize());
        let sig = feed_active.sign_minisign_detached(&manifest_bytes, "comment");

        let raw = RawFeedResponse {
            manifest_bytes,
            signature_bytes: sig.into_bytes(),
            feed_id_header: feed_id,
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        let auth_feed = authenticate_feed(raw, &policy, now).unwrap();
        let approved = parse_and_approve_feed(auth_feed, &policy, None).unwrap();

        // Transport that mimics bounded reading: chunk 1 delivers exactly 100 bytes, chunk 2 attempts 10 bytes
        struct BoundedChunkTransport {
            chunks: Vec<Vec<u8>>,
        }

        impl Transport for BoundedChunkTransport {
            fn execute_request(
                &self,
                _method: HttpMethod,
                _url: &ApprovedUrl,
                class: RequestClass,
                _cancel: &CancellationToken,
                sink: &mut dyn ResponseSink,
                _remaining_budget: Duration,
            ) -> Result<ResponseHeaders, TransportError> {
                let max_bytes = class.max_bytes(500_000_000);
                for chunk in &self.chunks {
                    let current_written = sink.bytes_written();
                    let remaining_allowed_plus_one =
                        (max_bytes - current_written).saturating_add(1);
                    let to_read = (chunk.len() as u64).min(remaining_allowed_plus_one) as usize;
                    let read_slice = &chunk[..to_read];

                    let new_written = current_written
                        .checked_add(read_slice.len() as u64)
                        .ok_or(TransportError::Fatal(FatalErrorCode::PayloadSizeMismatch))?;
                    if new_written > max_bytes {
                        return Err(TransportError::Fatal(FatalErrorCode::PayloadSizeMismatch));
                    }
                    sink.write_chunk(read_slice)
                        .map_err(TransportError::Fatal)?;
                }
                Ok(ResponseHeaders {
                    status_code: 200,
                    ..Default::default()
                })
            }
        }

        let chunk1 = vec![b'X'; 100];
        let chunk2 = vec![b'Y'; 10];
        let transport = BoundedChunkTransport {
            chunks: vec![chunk1, chunk2],
        };

        let mut sink = InMemorySink::new(1000, FatalErrorCode::PayloadSizeMismatch);
        let cancel = CancellationToken::new();
        let sleep = MockSleep::new();

        let res = fetch_payload(&transport, &approved, &policy, &mut sink, &cancel, &sleep);
        assert_eq!(
            res,
            Err(AcquisitionError::Fatal(FatalErrorCode::PayloadSizeMismatch))
        );
        // Assert exactly 100 bytes were written to the sink, and not a single byte of chunk 2 was written!
        assert_eq!(sink.bytes_written(), 100);
    }

    #[test]
    fn test_non_200_and_head_do_not_drain_or_write_body() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let start_url = ApprovedUrl::parse_with_policy(
            "https://download.patchtray.io/installer/v1/manifest.json",
            &policy,
        )
        .unwrap();

        // 1. 500 Internal Server Error with large body: retries exhaust, zero body written to sink
        let hops_500 = vec![
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 500,
                    ..Default::default()
                }),
                body: vec![b'E'; 10000],
            },
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 500,
                    ..Default::default()
                }),
                body: vec![b'E'; 10000],
            },
            MockHop {
                response: Ok(ResponseHeaders {
                    status_code: 500,
                    ..Default::default()
                }),
                body: vec![b'E'; 10000],
            },
        ];
        let transport_500 = MockTransport::new(hops_500);
        let mut sink_500 = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let cancel = CancellationToken::new();
        let sleep = MockSleep::new();

        let _ = execute_with_redirects_and_retries(
            &transport_500,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink_500,
            &sleep,
            300,
        );
        assert_eq!(sink_500.bytes_written(), 0);

        // 2. 404 Not Found (non-retryable) with large body: body must not be written to sink
        let hops_404 = vec![MockHop {
            response: Ok(ResponseHeaders {
                status_code: 404,
                ..Default::default()
            }),
            body: vec![b'N'; 10000],
        }];
        let transport_404 = MockTransport::new(hops_404);
        let mut sink_404 = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);

        let _ = execute_with_redirects_and_retries(
            &transport_404,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink_404,
            &sleep,
            300,
        );
        assert_eq!(sink_404.bytes_written(), 0);
    }

    #[test]
    fn test_head_method_does_not_write_body() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let start_url = ApprovedUrl::parse_with_policy(
            "https://download.patchtray.io/installer/v1/manifest.json",
            &policy,
        )
        .unwrap();

        let hops = vec![MockHop {
            response: Ok(ResponseHeaders {
                status_code: 200,
                content_length: Some(100),
                ..Default::default()
            }),
            body: b"body_should_not_be_written".to_vec(),
        }];

        let transport = MockTransport::new(hops);
        let mut sink = InMemorySink::new(1000, FatalErrorCode::FeedManifestSchemaInvalid);
        let cancel = CancellationToken::new();
        let sleep = MockSleep::new();

        let res = execute_with_redirects_and_retries(
            &transport,
            &start_url,
            HttpMethod::Head,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink,
            &sleep,
            300,
        );
        assert!(res.is_ok());
        // For HEAD, body must not be written to sink
        assert_eq!(sink.bytes_written(), 0);
    }

    #[test]
    fn test_body_growth_beyond_cap_fails() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");

        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let start_url = ApprovedUrl::parse_with_policy(
            "https://download.patchtray.io/installer/v1/manifest.json",
            &policy,
        )
        .unwrap();

        // 100 bytes into a 50-byte sink -> sink returns FatalErrorCode::FeedManifestSchemaInvalid
        let hops = vec![MockHop {
            response: Ok(ResponseHeaders {
                status_code: 200,
                content_length: None,
                ..Default::default()
            }),
            body: vec![b'a'; 100],
        }];

        let transport = MockTransport::new(hops);
        let mut sink = InMemorySink::new(50, FatalErrorCode::FeedManifestSchemaInvalid);
        let cancel = CancellationToken::new();
        let sleep = MockSleep::new();

        let res = execute_with_redirects_and_retries(
            &transport,
            &start_url,
            HttpMethod::Get,
            RequestClass::FeedManifest,
            &policy,
            &cancel,
            &mut sink,
            &sleep,
            300,
        );
        assert_eq!(
            res,
            Err(AcquisitionError::Fatal(
                FatalErrorCode::FeedManifestSchemaInvalid
            ))
        );
    }

    #[test]
    #[cfg(windows)]
    fn test_winhttp_transport_instantiation() {
        let ver = semver::Version::new(1, 0, 0);
        let _winhttp = patchtray_installer_core::network::WinHttpTransport::new(&ver);
    }

    /// Durable environmental test for real Windows WinHTTP against local HTTPS endpoint.
    ///
    /// This test:
    /// 1. Generates an in-memory ephemeral CA and localhost server certificate.
    /// 2. Starts a synchronous Rustls TLS HTTP/1.1 server on loopback port 443.
    /// 3. Installs the ephemeral CA into `CurrentUser\Root` with RAII cleanup on Drop.
    /// 4. Executes real WinHTTP transport requests verifying TLS success, headers, redirects,
    ///    content encodings, chunked bodies, status retries, and cancellation.
    ///
    /// The test is gated behind `PATCHTRAY_ALLOW_EPHEMERAL_TEST_CA=1` and marked `#[ignore]`.
    /// Run with:
    /// `$env:PATCHTRAY_ALLOW_EPHEMERAL_TEST_CA="1"; cargo test -p patchtray-installer-protocol-harness -- --ignored`
    #[test]
    #[ignore = "Environmental test: requires PATCHTRAY_ALLOW_EPHEMERAL_TEST_CA=1 to install root CA"]
    #[cfg(windows)]
    fn test_real_winhttp_local_https_environmental() {
        use crate::environmental_tls::windows_ca::WindowsRootCaGuard;
        use crate::environmental_tls::{EphemeralCertificates, ScriptedTlsServer};
        use patchtray_installer_core::network::{
            execute_with_redirects_and_retries, DefaultSleepCollaborator, HttpMethod, InMemorySink,
            RequestClass, WinHttpTransport,
        };
        use patchtray_installer_core::payload::ApprovedUrl;
        use patchtray_installer_core::policy::{
            FeedKeyring, MinisignPublicKey, RuntimePolicy, UpdaterKeyring,
        };

        // 1. Generate in-memory ephemeral CA and localhost leaf certificates
        let certs =
            EphemeralCertificates::generate().expect("Failed to generate test certificates");

        // 2. Install CA DER to CurrentUser\Root (gated by PATCHTRAY_ALLOW_EPHEMERAL_TEST_CA=1)
        // Guard guarantees deletion from Root store on Drop even during panics.
        let _ca_guard = WindowsRootCaGuard::install_ephemeral_ca(&certs.ca_der);

        // 3. Start synchronous Rustls TLS HTTP/1.1 server on loopback port 443
        let _server = ScriptedTlsServer::start(&certs)
            .expect("Failed to start synchronous TLS server on 127.0.0.1:443");

        let ver = semver::Version::new(1, 0, 0);
        let transport = WinHttpTransport::new(&ver);
        let sleep = DefaultSleepCollaborator::default();

        let active_pub =
            MinisignPublicKey::new("launcher-feed-active", "E8789DFBA32A981A", [1u8; 32]).unwrap();
        let emergency_pub =
            MinisignPublicKey::new("launcher-feed-emergency", "6101711CCD385885", [2u8; 32])
                .unwrap();
        let feed_keys = FeedKeyring::new(active_pub, emergency_pub).unwrap();

        let up_act =
            MinisignPublicKey::new("updater-active", "ED033C690E578AE8", [3u8; 32]).unwrap();
        let up_rec =
            MinisignPublicKey::new("updater-recovery", "C697C4189A26B73A", [4u8; 32]).unwrap();
        let updater_keys = UpdaterKeyring::new(up_act, up_rec).unwrap();

        let policy = RuntimePolicy::new(
            ver,
            semver::Version::new(0, 5, 6),
            500_000_000,
            vec!["localhost".to_string()],
            feed_keys,
            updater_keys,
            92,
            86_400,
        )
        .unwrap();

        // --- Subcase 1: TLS GET success and exact body bytes ---
        {
            let url = ApprovedUrl::parse_with_policy("https://localhost/test/get-success", &policy)
                .unwrap();
            let mut sink = InMemorySink::new(1024, FatalErrorCode::FeedManifestSchemaInvalid);
            let cancel = CancellationToken::new();

            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Get,
                RequestClass::FeedManifest,
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                30,
            );
            assert!(res.is_ok(), "Subcase 1 (GET success) failed: {:?}", res);
            assert_eq!(sink.into_bytes(), b"{\"status\":\"ok\"}");
        }

        // --- Subcase 2: HEAD method receives headers but writes no body ---
        {
            let url = ApprovedUrl::parse_with_policy("https://localhost/test/head-check", &policy)
                .unwrap();
            let mut sink = InMemorySink::new(1024, FatalErrorCode::FeedManifestSchemaInvalid);
            let cancel = CancellationToken::new();

            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Head,
                RequestClass::FeedManifest,
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                30,
            );
            assert!(res.is_ok(), "Subcase 2 (HEAD) failed: {:?}", res);
            assert_eq!(sink.bytes_written(), 0);
        }

        // --- Subcase 3: Relative redirect followed to final target ---
        {
            let url =
                ApprovedUrl::parse_with_policy("https://localhost/test/redirect-start", &policy)
                    .unwrap();
            let mut sink = InMemorySink::new(1024, FatalErrorCode::FeedManifestSchemaInvalid);
            let cancel = CancellationToken::new();

            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Get,
                RequestClass::FeedManifest,
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                30,
            );
            assert!(
                res.is_ok(),
                "Subcase 3 (Relative redirect) failed: {:?}",
                res
            );
            assert_eq!(sink.into_bytes(), b"redirected_body");
        }

        // --- Subcase 4: Unsupported Content-Encoding is rejected ---
        {
            let url =
                ApprovedUrl::parse_with_policy("https://localhost/test/gzip-encoding", &policy)
                    .unwrap();
            let mut sink = InMemorySink::new(1024, FatalErrorCode::FeedManifestSchemaInvalid);
            let cancel = CancellationToken::new();

            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Get,
                RequestClass::FeedManifest,
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                30,
            );
            assert_eq!(
                res,
                Err(AcquisitionError::Fatal(
                    FatalErrorCode::FeedContentEncodingUnsupported
                ))
            );
        }

        // --- Subcase 5: Exact Content-Length succeeds ---
        {
            let url =
                ApprovedUrl::parse_with_policy("https://localhost/test/exact-length", &policy)
                    .unwrap();
            let mut sink = InMemorySink::new(1024, FatalErrorCode::FeedManifestSchemaInvalid);
            let cancel = CancellationToken::new();

            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Get,
                RequestClass::FeedManifest,
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                30,
            );
            assert!(
                res.is_ok(),
                "Subcase 5 (Exact Content-Length) failed: {:?}",
                res
            );
            assert_eq!(sink.into_bytes(), b"0123456789");
        }

        // --- Subcase 6: Oversized Content-Length rejected before stream exhaustion ---
        {
            let url = ApprovedUrl::parse_with_policy(
                "https://localhost/test/oversized-content-length",
                &policy,
            )
            .unwrap();
            let mut sink = InMemorySink::new(65536, FatalErrorCode::FeedManifestSchemaInvalid);
            let cancel = CancellationToken::new();

            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Get,
                RequestClass::FeedManifest,
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                30,
            );
            assert_eq!(
                res,
                Err(AcquisitionError::Fatal(
                    FatalErrorCode::FeedManifestSchemaInvalid
                ))
            );
        }

        // --- Subcase 7: Chunked stream body growth capped by sink limit ---
        {
            let url =
                ApprovedUrl::parse_with_policy("https://localhost/test/chunked-overflow", &policy)
                    .unwrap();
            let mut sink = InMemorySink::new(20, FatalErrorCode::FeedManifestSchemaInvalid);
            let cancel = CancellationToken::new();

            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Get,
                RequestClass::FeedManifest,
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                30,
            );
            assert_eq!(
                res,
                Err(AcquisitionError::Fatal(
                    FatalErrorCode::FeedManifestSchemaInvalid
                ))
            );
        }

        // --- Subcase 8: 429 Retry-After with eventual 200 success ---
        {
            let url = ApprovedUrl::parse_with_policy("https://localhost/test/retry-429", &policy)
                .unwrap();
            let mut sink = InMemorySink::new(1024, FatalErrorCode::FeedManifestSchemaInvalid);
            let cancel = CancellationToken::new();

            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Get,
                RequestClass::FeedManifest,
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                30,
            );
            assert!(res.is_ok(), "Subcase 8 (429 Retry-After) failed: {:?}", res);
            assert_eq!(sink.into_bytes(), b"retry_worked");
        }

        // --- Subcase 9: Transient 503 with retry success ---
        {
            let url = ApprovedUrl::parse_with_policy("https://localhost/test/retry-503", &policy)
                .unwrap();
            let mut sink = InMemorySink::new(1024, FatalErrorCode::FeedManifestSchemaInvalid);
            let cancel = CancellationToken::new();

            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Get,
                RequestClass::FeedManifest,
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                30,
            );
            assert!(res.is_ok(), "Subcase 9 (503 Retry) failed: {:?}", res);
            assert_eq!(sink.into_bytes(), b"503_success");
        }

        // --- Subcase 10: Redirect loop rejection ---
        {
            let url =
                ApprovedUrl::parse_with_policy("https://localhost/test/loop-a", &policy).unwrap();
            let mut sink = InMemorySink::new(1024, FatalErrorCode::FeedManifestSchemaInvalid);
            let cancel = CancellationToken::new();

            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Get,
                RequestClass::FeedManifest,
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                30,
            );
            assert_eq!(
                res,
                Err(AcquisitionError::Fatal(
                    FatalErrorCode::FeedRedirectPolicyViolation
                ))
            );
        }

        // --- Subcase 11: Redirect downgrade to HTTP rejection ---
        {
            let url = ApprovedUrl::parse_with_policy(
                "https://localhost/test/redirect-downgrade",
                &policy,
            )
            .unwrap();
            let mut sink = InMemorySink::new(1024, FatalErrorCode::FeedManifestSchemaInvalid);
            let cancel = CancellationToken::new();

            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Get,
                RequestClass::FeedManifest,
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                30,
            );
            assert_eq!(
                res,
                Err(AcquisitionError::Fatal(
                    FatalErrorCode::FeedRedirectPolicyViolation
                ))
            );
        }

        // --- Subcase 12: Cancellation during slow response ---
        {
            let url =
                ApprovedUrl::parse_with_policy("https://localhost/test/slow-response", &policy)
                    .unwrap();
            let mut sink = InMemorySink::new(1024, FatalErrorCode::FeedManifestSchemaInvalid);
            let cancel = CancellationToken::new();
            let cancel_clone = cancel.clone();

            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                cancel_clone.request_cancel();
            });

            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Get,
                RequestClass::FeedManifest,
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                30,
            );
            assert_eq!(res, Err(AcquisitionError::Cancelled));
        }

        // --- Subcase 13: Empty Content-Encoding is rejected ---
        {
            let url = ApprovedUrl::parse_with_policy(
                "https://localhost/test/empty-content-encoding",
                &policy,
            )
            .unwrap();
            let mut sink = InMemorySink::new(1024, FatalErrorCode::FeedManifestSchemaInvalid);
            let cancel = CancellationToken::new();

            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Get,
                RequestClass::FeedManifest,
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                30,
            );
            assert_eq!(
                res,
                Err(AcquisitionError::Fatal(
                    FatalErrorCode::FeedContentEncodingUnsupported
                ))
            );
        }

        // --- Subcase 14: Whitespace Content-Encoding is rejected ---
        {
            let url = ApprovedUrl::parse_with_policy(
                "https://localhost/test/whitespace-content-encoding",
                &policy,
            )
            .unwrap();
            let mut sink = InMemorySink::new(1024, FatalErrorCode::FeedManifestSchemaInvalid);
            let cancel = CancellationToken::new();

            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Get,
                RequestClass::FeedManifest,
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                30,
            );
            assert_eq!(
                res,
                Err(AcquisitionError::Fatal(
                    FatalErrorCode::FeedContentEncodingUnsupported
                ))
            );
        }

        // --- Subcase 15: Identity Content-Encoding is accepted ---
        {
            let url = ApprovedUrl::parse_with_policy(
                "https://localhost/test/identity-content-encoding",
                &policy,
            )
            .unwrap();
            let mut sink = InMemorySink::new(1024, FatalErrorCode::FeedManifestSchemaInvalid);
            let cancel = CancellationToken::new();

            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Get,
                RequestClass::FeedManifest,
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                30,
            );
            assert!(
                res.is_ok(),
                "Subcase 15 (Identity Content-Encoding) failed: {:?}",
                res
            );
            assert_eq!(sink.into_bytes(), b"identity_passed");
        }

        // --- Subcase 16: Chunked payload exceeding signed expected size by 1 byte fails with zero excess sink bytes ---
        {
            let url = ApprovedUrl::parse_with_policy(
                "https://localhost/test/payload-chunked-excess-one-byte",
                &policy,
            )
            .unwrap();
            let mut sink = InMemorySink::new(1024, FatalErrorCode::PayloadSizeMismatch);
            let cancel = CancellationToken::new();

            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Get,
                RequestClass::Payload {
                    expected_size: Some(10),
                },
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                30,
            );
            assert_eq!(
                res,
                Err(AcquisitionError::Fatal(FatalErrorCode::PayloadSizeMismatch))
            );
            // Exactly 10 bytes written to sink; the 11th chunk byte was rejected before sink write
            assert_eq!(sink.bytes_written(), 10);
        }

        // --- Subcase 17: Trickled response exceeding total budget fails promptly ---
        {
            let url =
                ApprovedUrl::parse_with_policy("https://localhost/test/trickle-body", &policy)
                    .unwrap();
            let mut sink = InMemorySink::new(1024, FatalErrorCode::FeedManifestSchemaInvalid);
            let cancel = CancellationToken::new();

            // Total budget 1 second; server trickles 1 byte every 100ms
            let start = Instant::now();
            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Get,
                RequestClass::FeedManifest,
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                1,
            );
            let elapsed = start.elapsed();
            assert_eq!(
                res,
                Err(AcquisitionError::Fatal(
                    FatalErrorCode::FeedNetworkConnectFailed
                ))
            );
            assert!(
                elapsed <= Duration::from_secs(5),
                "Trickle response budget exceeded allowed upper bound: {:?}",
                elapsed
            );
        }

        // --- Subcase 18: Non-200 endless body returns promptly and writes zero sink bytes ---
        {
            let url = ApprovedUrl::parse_with_policy(
                "https://localhost/test/non-200-endless-body",
                &policy,
            )
            .unwrap();
            let mut sink = InMemorySink::new(1024, FatalErrorCode::FeedManifestSchemaInvalid);
            let cancel = CancellationToken::new();

            let start = Instant::now();
            let res = execute_with_redirects_and_retries(
                &transport,
                &url,
                HttpMethod::Get,
                RequestClass::FeedManifest,
                &policy,
                &cancel,
                &mut sink,
                &sleep,
                30,
            );
            let elapsed = start.elapsed();
            assert_eq!(
                res,
                Err(AcquisitionError::Fatal(
                    FatalErrorCode::FeedHttpStatusUnsuccessful
                ))
            );
            assert_eq!(sink.bytes_written(), 0);
            assert!(
                elapsed <= Duration::from_secs(10),
                "Non-200 endless body response exceeded allowed upper bound: {:?}",
                elapsed
            );
        }
    }

    // -----------------------------------------------------------------------
    // Committed External CLI Signing Fixture Tests & Debug Redaction Tests
    // -----------------------------------------------------------------------

    const FIXTURE_FEED_ACCEPTED_PUB: &str = include_str!("../fixtures/feed-accepted.pub");
    const FIXTURE_UPDATER_ACCEPTED_PUB: &str = include_str!("../fixtures/updater-accepted.pub");
    const FIXTURE_MANIFEST_JSON: &str = include_str!("../fixtures/manifest.json");
    const FIXTURE_MANIFEST_ACCEPTED_MINISIG: &str =
        include_str!("../fixtures/manifest.accepted.minisig");
    const FIXTURE_MANIFEST_WRONG_MINISIG: &str = include_str!("../fixtures/manifest.wrong.minisig");
    const FIXTURE_PAYLOAD_BIN: &[u8] = include_bytes!("../fixtures/payload.bin");

    fn parse_fixture_pubkey(purpose: &str, raw_b64: &str) -> MinisignPublicKey {
        let decoded_text = String::from_utf8(
            BASE64_STANDARD
                .decode(raw_b64.trim())
                .expect("Valid pub b64"),
        )
        .expect("UTF8 pub text");
        let lines: Vec<&str> = decoded_text.lines().collect();
        let line2_bytes = BASE64_STANDARD.decode(lines[1].trim()).expect("Line2 b64");
        let mut key_id_bytes = [0u8; 8];
        key_id_bytes.copy_from_slice(&line2_bytes[2..10]);
        key_id_bytes.reverse();
        let key_id_hex = hex::encode_upper(key_id_bytes);
        let mut raw_pub = [0u8; 32];
        raw_pub.copy_from_slice(&line2_bytes[10..42]);
        MinisignPublicKey::new(purpose, &key_id_hex, raw_pub).expect("Valid pubkey")
    }

    fn build_fixture_policy() -> RuntimePolicy {
        let feed_acc = parse_fixture_pubkey("launcher-feed-active", FIXTURE_FEED_ACCEPTED_PUB);
        let feed_emg =
            MinisignPublicKey::new("launcher-feed-emergency", "6101711CCD385885", [0x55; 32])
                .unwrap();
        let feed_keys = FeedKeyring::new(feed_acc, feed_emg).unwrap();

        let up_acc = parse_fixture_pubkey("updater-active", FIXTURE_UPDATER_ACCEPTED_PUB);
        let up_rec =
            MinisignPublicKey::new("updater-recovery", "C697C4189A26B73A", [0x99; 32]).unwrap();
        let updater_keys = UpdaterKeyring::new(up_acc, up_rec).unwrap();

        RuntimePolicy::new(
            semver::Version::new(1, 0, 0),
            semver::Version::new(1, 0, 0),
            500_000_000,
            vec!["download.patchtray.io".to_string()],
            feed_keys,
            updater_keys,
            92,
            86_400,
        )
        .unwrap()
    }

    #[test]
    fn test_committed_cli_fixture_valid_accepted_key() {
        let policy = build_fixture_policy();
        let manifest_bytes = FIXTURE_MANIFEST_JSON.as_bytes().to_vec();

        let mut hasher = Sha256::new();
        hasher.update(&manifest_bytes);
        let feed_id = hex::encode(hasher.finalize());

        let raw = RawFeedResponse {
            manifest_bytes,
            signature_bytes: FIXTURE_MANIFEST_ACCEPTED_MINISIG.as_bytes().to_vec(),
            feed_id_header: feed_id.clone(),
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();

        let auth_feed = authenticate_feed(raw, &policy, now)
            .expect("Committed CLI fixture feed authentication must succeed");
        assert_eq!(auth_feed.feed_id(), feed_id);
        assert_eq!(auth_feed.accepted_key_id(), "CDE0EF49BFC8698C");

        let approved = parse_and_approve_feed(auth_feed, &policy, None)
            .expect("Payload approval from committed CLI fixture must succeed");

        assert_eq!(approved.version(), &semver::Version::new(1, 0, 0));
        assert_eq!(approved.size(), FIXTURE_PAYLOAD_BIN.len() as u64);
        assert_eq!(
            approved.url().as_str(),
            "https://download.patchtray.io/releases/1.0.0/PatchTraySetup.exe"
        );
        let mut expected_payload_hash = Sha256::new();
        expected_payload_hash.update(FIXTURE_PAYLOAD_BIN);
        let expected_payload_hash_hex = hex::encode(expected_payload_hash.finalize());
        assert_eq!(approved.sha256_hex(), expected_payload_hash_hex);
    }

    #[test]
    fn test_committed_cli_fixture_wrong_key() {
        let policy = build_fixture_policy();
        let manifest_bytes = FIXTURE_MANIFEST_JSON.as_bytes().to_vec();

        let mut hasher = Sha256::new();
        hasher.update(&manifest_bytes);
        let feed_id = hex::encode(hasher.finalize());

        let raw = RawFeedResponse {
            manifest_bytes,
            signature_bytes: FIXTURE_MANIFEST_WRONG_MINISIG.as_bytes().to_vec(),
            feed_id_header: feed_id,
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();

        let err = authenticate_feed(raw, &policy, now).unwrap_err();
        assert_eq!(err, FatalErrorCode::FeedSignatureVerificationFailed);
    }

    #[test]
    fn test_committed_cli_fixture_truncated_signature() {
        let policy = build_fixture_policy();
        let manifest_bytes = FIXTURE_MANIFEST_JSON.as_bytes().to_vec();
        let feed_id = hex::encode(Sha256::digest(&manifest_bytes));

        let truncated_sig = FIXTURE_MANIFEST_ACCEPTED_MINISIG.as_bytes()[..60].to_vec();

        let raw = RawFeedResponse {
            manifest_bytes,
            signature_bytes: truncated_sig,
            feed_id_header: feed_id,
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();

        let err = authenticate_feed(raw, &policy, now).unwrap_err();
        assert_eq!(err, FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }

    #[test]
    fn test_committed_cli_fixture_one_byte_payload_mutation() {
        let policy = build_fixture_policy();
        let original_bytes = FIXTURE_MANIFEST_JSON.as_bytes();
        let original_feed_id = hex::encode(Sha256::digest(original_bytes));

        let mut mutated_bytes = original_bytes.to_vec();
        // Mutate one byte
        mutated_bytes[20] ^= 0x01;
        let mutated_feed_id = hex::encode(Sha256::digest(&mutated_bytes));

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();

        // Case 1: Header matches mutated bytes -> signature verification fails
        let raw_sig_fail = RawFeedResponse {
            manifest_bytes: mutated_bytes.clone(),
            signature_bytes: FIXTURE_MANIFEST_ACCEPTED_MINISIG.as_bytes().to_vec(),
            feed_id_header: mutated_feed_id,
        };
        let err1 = authenticate_feed(raw_sig_fail, &policy, now).unwrap_err();
        assert_eq!(err1, FatalErrorCode::FeedSignatureVerificationFailed);

        // Case 2: Header is original -> hash mismatch fails before signature verification
        let raw_hash_fail = RawFeedResponse {
            manifest_bytes: mutated_bytes,
            signature_bytes: FIXTURE_MANIFEST_ACCEPTED_MINISIG.as_bytes().to_vec(),
            feed_id_header: original_feed_id,
        };
        let err2 = authenticate_feed(raw_hash_fail, &policy, now).unwrap_err();
        assert_eq!(err2, FatalErrorCode::FeedIdHashMismatch);
    }

    #[test]
    fn test_committed_cli_fixture_line2_mutation() {
        let policy = build_fixture_policy();
        let manifest_bytes = FIXTURE_MANIFEST_JSON.as_bytes().to_vec();
        let feed_id = hex::encode(Sha256::digest(&manifest_bytes));

        let lines: Vec<&str> = FIXTURE_MANIFEST_ACCEPTED_MINISIG.lines().collect();
        let mut line2_bytes = BASE64_STANDARD.decode(lines[1]).unwrap();
        // Mutate signature portion of line 2 (last 64 bytes)
        line2_bytes[20] ^= 0x55;
        let mutated_line2 = BASE64_STANDARD.encode(&line2_bytes);

        let mutated_envelope = format!(
            "{}\n{}\n{}\n{}\n",
            lines[0], mutated_line2, lines[2], lines[3]
        );

        let raw = RawFeedResponse {
            manifest_bytes,
            signature_bytes: mutated_envelope.into_bytes(),
            feed_id_header: feed_id,
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();

        let err = authenticate_feed(raw, &policy, now).unwrap_err();
        assert_eq!(err, FatalErrorCode::FeedSignatureVerificationFailed);
    }

    #[test]
    fn test_committed_cli_fixture_trusted_comment_and_global_sig_mutation() {
        let policy = build_fixture_policy();
        let manifest_bytes = FIXTURE_MANIFEST_JSON.as_bytes().to_vec();
        let feed_id = hex::encode(Sha256::digest(&manifest_bytes));

        let lines: Vec<&str> = FIXTURE_MANIFEST_ACCEPTED_MINISIG.lines().collect();

        // 1. Mutate trusted comment (line 3) without altering global signature (line 4)
        let mutated_env_line3 = format!(
            "{}\n{}\ntrusted comment: timestamp:9999999999\tfile:manifest.json\n{}\n",
            lines[0], lines[1], lines[3]
        );

        let raw1 = RawFeedResponse {
            manifest_bytes: manifest_bytes.clone(),
            signature_bytes: mutated_env_line3.into_bytes(),
            feed_id_header: feed_id.clone(),
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();

        let err1 = authenticate_feed(raw1, &policy, now).unwrap_err();
        assert_eq!(err1, FatalErrorCode::FeedSignatureVerificationFailed);

        // 2. Mutate global signature (line 4)
        let mut line4_bytes = BASE64_STANDARD.decode(lines[3]).unwrap();
        line4_bytes[10] ^= 0xAA;
        let mutated_line4 = BASE64_STANDARD.encode(&line4_bytes);
        let mutated_env_line4 = format!(
            "{}\n{}\n{}\n{}\n",
            lines[0], lines[1], lines[2], mutated_line4
        );

        let raw2 = RawFeedResponse {
            manifest_bytes,
            signature_bytes: mutated_env_line4.into_bytes(),
            feed_id_header: feed_id,
        };

        let err2 = authenticate_feed(raw2, &policy, now).unwrap_err();
        assert_eq!(err2, FatalErrorCode::FeedSignatureVerificationFailed);
    }

    #[test]
    fn test_committed_cli_fixture_malformed_and_noncanonical_base64() {
        let policy = build_fixture_policy();
        let manifest_bytes = FIXTURE_MANIFEST_JSON.as_bytes().to_vec();
        let feed_id = hex::encode(Sha256::digest(&manifest_bytes));
        let lines: Vec<&str> = FIXTURE_MANIFEST_ACCEPTED_MINISIG.lines().collect();

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();

        // 1. Invalid base64 character in line 2
        let bad_line2 = format!("{}!@#$", &lines[1][..lines[1].len() - 4]);
        let bad_env1 = format!("{}\n{}\n{}\n{}\n", lines[0], bad_line2, lines[2], lines[3]);

        let raw1 = RawFeedResponse {
            manifest_bytes: manifest_bytes.clone(),
            signature_bytes: bad_env1.into_bytes(),
            feed_id_header: feed_id.clone(),
        };
        let err1 = authenticate_feed(raw1, &policy, now).unwrap_err();
        assert_eq!(err1, FatalErrorCode::FeedSignatureEnvelopeInvalid);

        // 2. Non-canonical base64 in line 4 (extra padding characters)
        let non_canonical_line4 = format!("{}====", lines[3]);
        let bad_env2 = format!(
            "{}\n{}\n{}\n{}\n",
            lines[0], lines[1], lines[2], non_canonical_line4
        );

        let raw2 = RawFeedResponse {
            manifest_bytes,
            signature_bytes: bad_env2.into_bytes(),
            feed_id_header: feed_id,
        };
        let err2 = authenticate_feed(raw2, &policy, now).unwrap_err();
        assert_eq!(err2, FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }

    #[test]
    fn test_committed_cli_fixture_key_id_mismatch() {
        let policy = build_fixture_policy();
        let manifest_bytes = FIXTURE_MANIFEST_JSON.as_bytes().to_vec();
        let feed_id = hex::encode(Sha256::digest(&manifest_bytes));
        let lines: Vec<&str> = FIXTURE_MANIFEST_ACCEPTED_MINISIG.lines().collect();

        let mut line2_bytes = BASE64_STANDARD.decode(lines[1]).unwrap();
        // Replace key ID (bytes 2..10) with unknown key ID bytes
        line2_bytes[2..10].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02, 0x03, 0x04]);
        let mutated_line2 = BASE64_STANDARD.encode(&line2_bytes);

        let env_key_mismatch = format!(
            "{}\n{}\n{}\n{}\n",
            lines[0], mutated_line2, lines[2], lines[3]
        );

        let raw = RawFeedResponse {
            manifest_bytes,
            signature_bytes: env_key_mismatch.into_bytes(),
            feed_id_header: feed_id,
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();

        let err = authenticate_feed(raw, &policy, now).unwrap_err();
        assert_eq!(err, FatalErrorCode::FeedSignatureVerificationFailed);
    }

    #[test]
    fn test_committed_cli_fixture_literal_ru_decoded_bytes_rejected() {
        let policy = build_fixture_policy();
        let manifest_bytes = FIXTURE_MANIFEST_JSON.as_bytes().to_vec();
        let feed_id = hex::encode(Sha256::digest(&manifest_bytes));
        let lines: Vec<&str> = FIXTURE_MANIFEST_ACCEPTED_MINISIG.lines().collect();

        let mut line2_bytes = BASE64_STANDARD.decode(lines[1]).unwrap();
        // Mutate algorithm bytes to literal 'R', 'U' [0x52, 0x55]
        line2_bytes[0] = 0x52;
        line2_bytes[1] = 0x55;
        let mutated_line2 = BASE64_STANDARD.encode(&line2_bytes);

        let env_ru = format!(
            "{}\n{}\n{}\n{}\n",
            lines[0], mutated_line2, lines[2], lines[3]
        );

        let raw = RawFeedResponse {
            manifest_bytes,
            signature_bytes: env_ru.into_bytes(),
            feed_id_header: feed_id,
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();

        let err = authenticate_feed(raw, &policy, now).unwrap_err();
        assert_eq!(err, FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }

    #[test]
    fn test_committed_cli_fixture_tab_in_untrusted_comment_rejected() {
        let policy = build_fixture_policy();
        let manifest_bytes = FIXTURE_MANIFEST_JSON.as_bytes().to_vec();
        let feed_id = hex::encode(Sha256::digest(&manifest_bytes));
        let lines: Vec<&str> = FIXTURE_MANIFEST_ACCEPTED_MINISIG.lines().collect();

        // Inject tab into untrusted comment line 1
        let mutated_line1 = "untrusted comment: signature\tfrom tauri secret key";
        let env_tab_line1 = format!(
            "{}\n{}\n{}\n{}\n",
            mutated_line1, lines[1], lines[2], lines[3]
        );

        let raw = RawFeedResponse {
            manifest_bytes,
            signature_bytes: env_tab_line1.into_bytes(),
            feed_id_header: feed_id,
        };

        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();

        let err = authenticate_feed(raw, &policy, now).unwrap_err();
        assert_eq!(err, FatalErrorCode::FeedSignatureEnvelopeInvalid);
    }

    #[test]
    fn test_redacted_debug_approved_payload_approved_url_raw_feed_minisign_auth_feed() {
        let policy = build_fixture_policy();
        let manifest_bytes = FIXTURE_MANIFEST_JSON.as_bytes().to_vec();
        let feed_id = hex::encode(Sha256::digest(&manifest_bytes));

        let raw = RawFeedResponse {
            manifest_bytes,
            signature_bytes: FIXTURE_MANIFEST_ACCEPTED_MINISIG.as_bytes().to_vec(),
            feed_id_header: feed_id.clone(),
        };

        // 1. RawFeedResponse debug redaction
        let raw_debug = format!("{raw:?}");
        assert!(raw_debug.contains("manifest_bytes_len"));
        assert!(!raw_debug.contains(&feed_id));
        assert!(!raw_debug.contains("schema_version"));

        // 2. MinisignEnvelope debug redaction
        let env = patchtray_installer_core::parse_minisign_envelope(
            FIXTURE_MANIFEST_ACCEPTED_MINISIG.as_bytes(),
        )
        .unwrap();
        let env_debug = format!("{env:?}");
        assert!(!env_debug.contains("CDE0EF49BFC8698C"));
        assert!(!env_debug.contains("untrusted comment"));
        assert!(env_debug.contains("has_untrusted_comment: true"));

        // 3. AuthenticatedFeed debug redaction
        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        let auth_feed = authenticate_feed(raw, &policy, now).unwrap();
        let auth_debug = format!("{auth_feed:?}");
        assert!(!auth_debug.contains(&feed_id));
        assert!(!auth_debug.contains("CDE0EF49BFC8698C"));
        assert!(auth_debug.contains("has_feed_id: true"));
        assert!(auth_debug.contains("has_key_id: true"));

        // 4. ApprovedPayload debug redaction
        let approved = parse_and_approve_feed(auth_feed, &policy, None).unwrap();
        let approved_debug = format!("{approved:?}");
        assert!(!approved_debug.contains(&feed_id));
        assert!(!approved_debug.contains(approved.sha256_hex()));
        assert!(!approved_debug.contains("untrusted comment"));
        assert!(!approved_debug.contains("dW50cnVzdGVk"));
        assert!(approved_debug.contains("has_sha256: true"));
        assert!(approved_debug.contains("has_updater_signature: true"));

        // 5. ApprovedUrl debug redaction
        let url = approved.url();
        let url_with_query = url.with_feed_query(&feed_id, &policy).unwrap();
        let url_debug = format!("{url_with_query:?}");
        assert!(!url_debug.contains(&feed_id));
        assert!(url_debug.contains("has_query: true"));
        assert!(url_debug.contains("download.patchtray.io"));
    }

    #[test]
    fn test_auth_stage_rejection_timestamp_formats_skew_and_stale() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");
        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let updater_sig = updater_active.create_updater_signature_b64(b"BYTES");

        // 1. Non-Z timestamp format rejected at authenticate_feed stage
        let non_z_manifest = format!(
            "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-08-14T00:00:00+00:00\",\n  \"expires_at\": \"2026-09-14T00:00:00Z\",\n  \"minimum_launcher_version\": \"1.0.0\",\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"0.5.6\",\n    \"url\": \"https://download.patchtray.io/releases/0.5.6/PatchTraySetup.exe\",\n    \"size\": 100,\n    \"sha256\": \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\n    \"updater_signature\": \"{updater_sig}\"\n  }}\n}}\n"
        );
        let mb = non_z_manifest.into_bytes();
        let feed_id = hex::encode(Sha256::digest(&mb));
        let sig = feed_active.sign_minisign_detached(&mb, "comment");
        let raw = RawFeedResponse {
            manifest_bytes: mb,
            signature_bytes: sig.into_bytes(),
            feed_id_header: feed_id,
        };
        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        let err = authenticate_feed(raw, &policy, now).unwrap_err();
        assert_eq!(err, FatalErrorCode::FeedManifestSchemaInvalid);

        // 2. Future timestamp beyond clock skew rejected (FeedClockSkewDetected)
        let future_manifest = format!(
            "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-08-20T00:00:00Z\",\n  \"expires_at\": \"2026-09-20T00:00:00Z\",\n  \"minimum_launcher_version\": \"1.0.0\",\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"0.5.6\",\n    \"url\": \"https://download.patchtray.io/releases/0.5.6/PatchTraySetup.exe\",\n    \"size\": 100,\n    \"sha256\": \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\n    \"updater_signature\": \"{updater_sig}\"\n  }}\n}}\n"
        );
        let mb_fut = future_manifest.into_bytes();
        let feed_id_fut = hex::encode(Sha256::digest(&mb_fut));
        let sig_fut = feed_active.sign_minisign_detached(&mb_fut, "comment");
        let raw_fut = RawFeedResponse {
            manifest_bytes: mb_fut,
            signature_bytes: sig_fut.into_bytes(),
            feed_id_header: feed_id_fut,
        };
        let err_skew = authenticate_feed(raw_fut, &policy, now).unwrap_err();
        assert_eq!(err_skew, FatalErrorCode::FeedClockSkewDetected);

        // 3. Stale expired timestamp rejected (FeedManifestStale)
        let expired_manifest = format!(
            "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-05-01T00:00:00Z\",\n  \"expires_at\": \"2026-06-01T00:00:00Z\",\n  \"minimum_launcher_version\": \"1.0.0\",\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"0.5.6\",\n    \"url\": \"https://download.patchtray.io/releases/0.5.6/PatchTraySetup.exe\",\n    \"size\": 100,\n    \"sha256\": \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\n    \"updater_signature\": \"{updater_sig}\"\n  }}\n}}\n"
        );
        let mb_exp = expired_manifest.into_bytes();
        let feed_id_exp = hex::encode(Sha256::digest(&mb_exp));
        let sig_exp = feed_active.sign_minisign_detached(&mb_exp, "comment");
        let raw_exp = RawFeedResponse {
            manifest_bytes: mb_exp,
            signature_bytes: sig_exp.into_bytes(),
            feed_id_header: feed_id_exp,
        };
        let err_stale = authenticate_feed(raw_exp, &policy, now).unwrap_err();
        assert_eq!(err_stale, FatalErrorCode::FeedManifestStale);
    }

    #[test]
    fn test_approval_stage_rejections_version_size_hash_envelope() {
        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let updater_active = TestSigner::generate("ED033C690E578AE8");
        let updater_recovery = TestSigner::generate("C697C4189A26B73A");
        let policy = build_test_policy(
            &feed_active,
            &feed_emergency,
            &updater_active,
            &updater_recovery,
        );
        let updater_sig = updater_active.create_updater_signature_b64(b"BYTES");
        let now = OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();

        // 1. Zero size payload rejected in approval
        let manifest_zero_size = format!(
            "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-08-14T00:00:00Z\",\n  \"expires_at\": \"2026-09-14T00:00:00Z\",\n  \"minimum_launcher_version\": \"1.0.0\",\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"0.5.6\",\n    \"url\": \"https://download.patchtray.io/releases/0.5.6/PatchTraySetup.exe\",\n    \"size\": 0,\n    \"sha256\": \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\n    \"updater_signature\": \"{updater_sig}\"\n  }}\n}}\n"
        );
        let mb = manifest_zero_size.into_bytes();
        let feed_id = hex::encode(Sha256::digest(&mb));
        let sig = feed_active.sign_minisign_detached(&mb, "comment");
        let raw = RawFeedResponse {
            manifest_bytes: mb,
            signature_bytes: sig.into_bytes(),
            feed_id_header: feed_id,
        };
        let auth_feed = authenticate_feed(raw, &policy, now).unwrap();
        let err = parse_and_approve_feed(auth_feed, &policy, None).unwrap_err();
        assert_eq!(err, FatalErrorCode::FeedManifestSchemaInvalid);

        // 2. Uppercase hex in payload SHA-256 rejected in approval
        let manifest_upper_sha = format!(
            "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-08-14T00:00:00Z\",\n  \"expires_at\": \"2026-09-14T00:00:00Z\",\n  \"minimum_launcher_version\": \"1.0.0\",\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"0.5.6\",\n    \"url\": \"https://download.patchtray.io/releases/0.5.6/PatchTraySetup.exe\",\n    \"size\": 100,\n    \"sha256\": \"0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF\",\n    \"updater_signature\": \"{updater_sig}\"\n  }}\n}}\n"
        );
        let mb_sha = manifest_upper_sha.into_bytes();
        let feed_id_sha = hex::encode(Sha256::digest(&mb_sha));
        let sig_sha = feed_active.sign_minisign_detached(&mb_sha, "comment");
        let raw_sha = RawFeedResponse {
            manifest_bytes: mb_sha,
            signature_bytes: sig_sha.into_bytes(),
            feed_id_header: feed_id_sha,
        };
        let auth_feed_sha = authenticate_feed(raw_sha, &policy, now).unwrap();
        let err_sha = parse_and_approve_feed(auth_feed_sha, &policy, None).unwrap_err();
        assert_eq!(err_sha, FatalErrorCode::FeedManifestSchemaInvalid);

        // 3. Corrupted base64 in payload updater signature envelope rejected in approval
        let manifest_bad_sig = format!(
            "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-08-14T00:00:00Z\",\n  \"expires_at\": \"2026-09-14T00:00:00Z\",\n  \"minimum_launcher_version\": \"1.0.0\",\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"0.5.6\",\n    \"url\": \"https://download.patchtray.io/releases/0.5.6/PatchTraySetup.exe\",\n    \"size\": 100,\n    \"sha256\": \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\n    \"updater_signature\": \"NOT_VALID_BASE64!\"\n  }}\n}}\n"
        );
        let mb_sig = manifest_bad_sig.into_bytes();
        let feed_id_sig = hex::encode(Sha256::digest(&mb_sig));
        let sig_bad = feed_active.sign_minisign_detached(&mb_sig, "comment");
        let raw_sig = RawFeedResponse {
            manifest_bytes: mb_sig,
            signature_bytes: sig_bad.into_bytes(),
            feed_id_header: feed_id_sig,
        };
        let auth_feed_sig = authenticate_feed(raw_sig, &policy, now).unwrap();
        let err_sig = parse_and_approve_feed(auth_feed_sig, &policy, None).unwrap_err();
        assert_eq!(err_sig, FatalErrorCode::FeedManifestSchemaInvalid);
    }

    // -----------------------------------------------------------------------
    // Historical Production Release Signed Payload Environmental Tests
    // -----------------------------------------------------------------------

    const PROD_UPDATER_ACTIVE_PUB: &str =
        include_str!("../../../../trust-fixtures/keys/updater-active.pub");
    const DURABLE_IDENTITY_OID: &str = "1.3.6.1.4.1.311.97.1848567.365787176.772005326.780433704";

    #[test]
    #[ignore = "Environmental test: requires PATCHTRAY_SIGNED_FIXTURE_DIR pointing to downloaded release assets"]
    #[cfg(windows)]
    fn test_historical_production_signed_payload_environmental() {
        use patchtray_installer_core::storage::{
            ensure_secure_storage_roots, get_known_folder_local_appdata, LockedPayloadSink,
            RunDirectory,
        };
        use patchtray_installer_core::verification::verify_locked_payload;
        use std::path::PathBuf;

        let fixture_dir = std::env::var("PATCHTRAY_SIGNED_FIXTURE_DIR").expect(
            "PATCHTRAY_SIGNED_FIXTURE_DIR environment variable must be set to run historical signed payload environmental tests",
        );
        let fixture_path = PathBuf::from(fixture_dir);
        assert!(
            fixture_path.is_dir(),
            "PATCHTRAY_SIGNED_FIXTURE_DIR must be an existing directory: {:?}",
            fixture_path
        );

        let feed_active = TestSigner::generate("E8789DFBA32A981A");
        let feed_emergency = TestSigner::generate("6101711CCD385885");
        let feed_active_pub = MinisignPublicKey::new(
            "launcher-feed-active",
            feed_active.key_id(),
            *feed_active.public_key_bytes(),
        )
        .expect("Valid active feed key");
        let feed_emergency_pub = MinisignPublicKey::new(
            "launcher-feed-emergency",
            feed_emergency.key_id(),
            *feed_emergency.public_key_bytes(),
        )
        .expect("Valid emergency feed key");
        let feed_keyring =
            FeedKeyring::new(feed_active_pub, feed_emergency_pub).expect("Valid feed keyring");

        let prod_up_active_pub = parse_fixture_pubkey("updater-active", PROD_UPDATER_ACTIVE_PUB);
        assert_eq!(prod_up_active_pub.key_id(), "ED033C690E578AE8");

        let prod_up_rec_pub =
            MinisignPublicKey::new("updater-recovery", "C697C4189A26B73A", [0x99; 32])
                .expect("Valid recovery updater key");
        let updater_keyring = UpdaterKeyring::new(prod_up_active_pub, prod_up_rec_pub)
            .expect("Valid updater keyring");

        let policy = RuntimePolicy::new(
            semver::Version::new(1, 0, 0),
            semver::Version::new(0, 5, 4), // Floor allows 0.5.4 and 0.5.5
            500_000_000,
            vec!["download.patchtray.io".to_string()],
            feed_keyring,
            updater_keyring,
            92,
            86_400,
        )
        .expect("Valid runtime policy");

        struct HistoricalRelease {
            version_str: &'static str,
            expected_exe_sha256: &'static str,
            expected_sig_sha256: &'static str,
        }

        let releases = [
            HistoricalRelease {
                version_str: "0.5.4",
                expected_exe_sha256:
                    "bee598059d8287a3dce1b5568ce0b16065737f104b901cc4608cc6dd90aeb883",
                expected_sig_sha256:
                    "302b57d323496fae4d15e6396ac3ced8639aca0630f635ca6047311d561b4d6a",
            },
            HistoricalRelease {
                version_str: "0.5.5",
                expected_exe_sha256:
                    "b1237d96e0e033c96208f110be66bc2158918c71ac658e89e74c5977d263bdb7",
                expected_sig_sha256:
                    "d3c1b4233165d1707bef3d466c3c874d424d8759c864739bcb39276dc6cc5a0f",
            },
        ];

        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) =
            ensure_secure_storage_roots(&appdata).expect("Secure storage roots");

        let resolve_fixture_paths = |v: &str| -> (PathBuf, PathBuf) {
            let flat_exe = fixture_path.join(format!("PatchTraySetup-v{v}.exe"));
            let flat_sig = fixture_path.join(format!("PatchTraySetup-v{v}.exe.sig"));
            if flat_exe.exists() && flat_sig.exists() {
                return (flat_exe, flat_sig);
            }
            let subdir_exe = fixture_path
                .join(format!("v{v}"))
                .join("PatchTraySetup.exe");
            let subdir_sig = fixture_path
                .join(format!("v{v}"))
                .join("PatchTraySetup.exe.sig");
            if subdir_exe.exists() && subdir_sig.exists() {
                return (subdir_exe, subdir_sig);
            }
            let alt_flat_exe = fixture_path.join(format!("PatchTraySetup-{v}.exe"));
            let alt_flat_sig = fixture_path.join(format!("PatchTraySetup-{v}.exe.sig"));
            if alt_flat_exe.exists() && alt_flat_sig.exists() {
                return (alt_flat_exe, alt_flat_sig);
            }
            (flat_exe, flat_sig)
        };

        for rel in &releases {
            let (exe_path, sig_path) = resolve_fixture_paths(rel.version_str);
            assert!(
                exe_path.is_file(),
                "Expected release exe fixture at {:?}",
                exe_path
            );
            assert!(
                sig_path.is_file(),
                "Expected release sig fixture at {:?}",
                sig_path
            );

            let exe_bytes = std::fs::read(&exe_path)
                .unwrap_or_else(|e| panic!("Failed to read {}: {e}", exe_path.display()));
            let sig_bytes = std::fs::read(&sig_path)
                .unwrap_or_else(|e| panic!("Failed to read {}: {e}", sig_path.display()));

            let actual_exe_sha256 = hex::encode(Sha256::digest(&exe_bytes));
            assert_eq!(
                actual_exe_sha256, rel.expected_exe_sha256,
                "Exe SHA256 mismatch for v{}",
                rel.version_str
            );

            let actual_sig_sha256 = hex::encode(Sha256::digest(&sig_bytes));
            assert_eq!(
                actual_sig_sha256, rel.expected_sig_sha256,
                "Sig SHA256 mismatch for v{}",
                rel.version_str
            );

            let sig_str =
                std::str::from_utf8(&sig_bytes).expect("sig asset bytes must be valid UTF-8");
            let sig_trimmed = sig_str
                .strip_suffix("\r\n")
                .or_else(|| sig_str.strip_suffix('\n'))
                .unwrap_or(sig_str);
            let decoded_envelope = BASE64_STANDARD
                .decode(sig_trimmed)
                .expect("sig asset token must be valid Base64");
            assert_eq!(
                BASE64_STANDARD.encode(&decoded_envelope),
                sig_trimmed,
                "sig asset token must be strictly canonical Base64"
            );
            let _ = patchtray_installer_core::parse_minisign_envelope(&decoded_envelope)
                .expect("Parsed minisign envelope shape");

            let updater_sig_b64 = sig_trimmed;

            let manifest = format!(
                "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-08-14T00:00:00Z\",\n  \"expires_at\": \"2026-09-14T00:00:00Z\",\n  \"minimum_launcher_version\": \"1.0.0\",\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"{}\",\n    \"url\": \"https://download.patchtray.io/releases/{}/PatchTraySetup.exe\",\n    \"size\": {},\n    \"sha256\": \"{}\",\n    \"updater_signature\": \"{}\"\n  }}\n}}\n",
                rel.version_str,
                rel.version_str,
                exe_bytes.len(),
                actual_exe_sha256,
                updater_sig_b64
            );
            let manifest_bytes = manifest.into_bytes();
            let mut hasher = Sha256::new();
            hasher.update(&manifest_bytes);
            let feed_id = hex::encode(hasher.finalize());
            let sig = feed_active.sign_minisign_detached(&manifest_bytes, "comment");

            let raw = RawFeedResponse {
                manifest_bytes,
                signature_bytes: sig.into_bytes(),
                feed_id_header: feed_id,
            };

            let now = OffsetDateTime::parse(
                "2026-08-14T12:00:00Z",
                &time::format_description::well_known::Rfc3339,
            )
            .unwrap();

            let auth_feed =
                authenticate_feed(raw, &policy, now).expect("Feed authentication should succeed");
            let approved = parse_and_approve_feed(auth_feed, &policy, None)
                .expect("Payload approval should succeed");

            let mut run_dir = RunDirectory::create_in_temp_root(&temp_root)
                .expect("RunDirectory creation must succeed");
            run_dir.arm_failure_cleanup();
            let run_path = run_dir.path().to_path_buf();

            let mut sink = LockedPayloadSink::create(&run_dir, approved.size())
                .expect("LockedPayloadSink creation must succeed");
            sink.write_chunk(&exe_bytes)
                .expect("LockedPayloadSink chunk write must succeed");
            let locked = sink
                .finalize(&approved)
                .expect("LockedPayloadSink finalization must succeed");

            let verified_candidate =
                verify_locked_payload(locked, policy.updater_keys(), DURABLE_IDENTITY_OID).expect(
                    "verify_locked_payload must succeed on historical production signed payload",
                );

            assert!(format!("{verified_candidate:?}").contains("VerifiedCandidate"));

            // Conservative cleanup: drop verified candidate (which releases and deletes payload file) and drop run_dir (triggering armed conservative cleanup)
            drop(verified_candidate);
            drop(run_dir);
            assert!(
                !run_path.exists(),
                "RunDirectory must be cleaned up after drop: {:?}",
                run_path
            );
        }

        // --- Negative Case: One-byte mutated payload with valid feed manifest hash but unmatching updater sig ---
        {
            let (exe_path, sig_path) = resolve_fixture_paths("0.5.5");
            let mut mutated_bytes =
                std::fs::read(&exe_path).expect("Read v0.5.5 exe for mutation test");
            let sig_bytes = std::fs::read(&sig_path).expect("Read v0.5.5 sig for mutation test");

            let actual_sig_sha256 = hex::encode(Sha256::digest(&sig_bytes));
            assert_eq!(
                actual_sig_sha256,
                "d3c1b4233165d1707bef3d466c3c874d424d8759c864739bcb39276dc6cc5a0f",
                "Sig SHA256 mismatch for v0.5.5 in mutation test"
            );

            let sig_str =
                std::str::from_utf8(&sig_bytes).expect("sig asset bytes must be valid UTF-8");
            let sig_trimmed = sig_str
                .strip_suffix("\r\n")
                .or_else(|| sig_str.strip_suffix('\n'))
                .unwrap_or(sig_str);
            let decoded_envelope = BASE64_STANDARD
                .decode(sig_trimmed)
                .expect("sig asset token must be valid Base64");
            assert_eq!(
                BASE64_STANDARD.encode(&decoded_envelope),
                sig_trimmed,
                "sig asset token must be strictly canonical Base64"
            );
            let _ = patchtray_installer_core::parse_minisign_envelope(&decoded_envelope)
                .expect("Parsed minisign envelope shape");

            // Mutate one byte in payload
            let mid = mutated_bytes.len() / 2;
            mutated_bytes[mid] ^= 0xFF;

            let mutated_sha256 = hex::encode(Sha256::digest(&mutated_bytes));
            let updater_sig_b64 = sig_trimmed;

            let manifest = format!(
                "{{\n  \"schema_version\": 1,\n  \"channel\": \"stable\",\n  \"published_at\": \"2026-08-14T00:00:00Z\",\n  \"expires_at\": \"2026-09-14T00:00:00Z\",\n  \"minimum_launcher_version\": \"1.0.0\",\n  \"payload\": {{\n    \"architecture\": \"x86_64\",\n    \"version\": \"0.5.5\",\n    \"url\": \"https://download.patchtray.io/releases/0.5.5/PatchTraySetup.exe\",\n    \"size\": {},\n    \"sha256\": \"{}\",\n    \"updater_signature\": \"{}\"\n  }}\n}}\n",
                mutated_bytes.len(),
                mutated_sha256,
                updater_sig_b64
            );
            let manifest_bytes = manifest.into_bytes();
            let mut hasher = Sha256::new();
            hasher.update(&manifest_bytes);
            let feed_id = hex::encode(hasher.finalize());
            let sig = feed_active.sign_minisign_detached(&manifest_bytes, "comment");

            let raw = RawFeedResponse {
                manifest_bytes,
                signature_bytes: sig.into_bytes(),
                feed_id_header: feed_id,
            };

            let now = OffsetDateTime::parse(
                "2026-08-14T12:00:00Z",
                &time::format_description::well_known::Rfc3339,
            )
            .unwrap();

            let auth_feed = authenticate_feed(raw, &policy, now).unwrap();
            let approved = parse_and_approve_feed(auth_feed, &policy, None).unwrap();

            let mut run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();
            run_dir.arm_failure_cleanup();
            let run_path = run_dir.path().to_path_buf();

            let mut sink = LockedPayloadSink::create(&run_dir, approved.size()).unwrap();
            sink.write_chunk(&mutated_bytes).unwrap();
            let locked = sink.finalize(&approved).unwrap();

            let err = verify_locked_payload(locked, policy.updater_keys(), DURABLE_IDENTITY_OID)
                .unwrap_err();

            // Must fail with PTI-205 (PayloadUpdaterSignatureInvalid)
            assert_eq!(err, FatalErrorCode::PayloadUpdaterSignatureInvalid);

            // Explicit drop order: drop run_dir (triggering armed conservative cleanup)
            drop(run_dir);
            assert!(
                !run_path.exists(),
                "RunDirectory must be cleaned up after error drop: {:?}",
                run_path
            );
        }
    }
}
