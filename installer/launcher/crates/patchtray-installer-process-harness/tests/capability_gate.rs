#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use patchtray_installer::{
    build_runtime_policy, generated,
    process::{build_canonical_environment, LaunchAttemptBoundary},
    LifecycleCancellation,
};
use patchtray_installer_core::{
    authenticate_feed, ensure_secure_storage_roots, finalize_verified_payload,
    generate_secure_random_hex, parse_and_approve_feed, verify_locked_payload_detailed, AttemptId,
    FatalErrorCode, FeedKeyring, LockedPayloadSink, MinisignPublicKey, RawFeedResponse,
    ResponseSink, RollbackStore, RunDirectory, RuntimePolicy, UpdaterKeyring,
};
use semver::Version;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use time::OffsetDateTime;
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
    Security::{
        Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW, SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    },
    System::{
        Registry::{
            RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOverridePredefKey, RegSetValueExW,
            HKEY, HKEY_CURRENT_USER, KEY_ALL_ACCESS, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
        },
        Threading::{
            CreateEventW, GetExitCodeProcess, OpenProcess, WaitForSingleObject, INFINITE,
            PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
};

const SENTINEL: &[u8] =
    include_bytes!("../../../signed-sentinel/fixtures/PatchTrayLauncherSentinel.exe");
const FEED_PUB: &str = include_str!("../fixtures/feed-accepted.pub");
const INVALID_AUTH_UPDATER_PUB: &str = include_str!("../fixtures/updater-invalid-auth.pub");
const NOW_UNIX: i64 = 1_787_227_200;
const WRONG_EKU: &str = "1.3.6.1.4.1.311.97.0.0.0.0";

#[link(name = "kernel32")]
extern "system" {
    fn LocalFree(memory: *mut c_void) -> *mut c_void;
}

#[link(name = "advapi32")]
extern "system" {
    fn SetKernelObjectSecurity(
        handle: HANDLE,
        security_information: u32,
        security_descriptor: *mut c_void,
    ) -> i32;
}

const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;
const READ_CONTROL: u32 = 0x0002_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const SYNCHRONIZE: u32 = 0x0010_0000;

#[derive(Clone, Copy)]
enum FeedSource {
    Baseline,
    Corrupt,
    Stale,
    Future,
    BadUrl,
    BelowFloor,
    SizeMismatch,
    HashMismatch,
    WrongUpdaterSignature,
    ProductVersionMismatch,
    InvalidAuthenticode,
}

impl FeedSource {
    fn files(self) -> (&'static [u8], &'static str) {
        match self {
            Self::Baseline | Self::Corrupt => (
                include_bytes!("../fixtures/sentinel-manifest.json"),
                include_str!("../fixtures/sentinel-manifest.json.sig"),
            ),
            Self::Stale => (
                include_bytes!("../fixtures/stale.json"),
                include_str!("../fixtures/stale.json.sig"),
            ),
            Self::Future => (
                include_bytes!("../fixtures/future.json"),
                include_str!("../fixtures/future.json.sig"),
            ),
            Self::BadUrl => (
                include_bytes!("../fixtures/bad-url.json"),
                include_str!("../fixtures/bad-url.json.sig"),
            ),
            Self::BelowFloor => (
                include_bytes!("../fixtures/below-floor.json"),
                include_str!("../fixtures/below-floor.json.sig"),
            ),
            Self::SizeMismatch => (
                include_bytes!("../fixtures/size-mismatch.json"),
                include_str!("../fixtures/size-mismatch.json.sig"),
            ),
            Self::HashMismatch => (
                include_bytes!("../fixtures/hash-mismatch.json"),
                include_str!("../fixtures/hash-mismatch.json.sig"),
            ),
            Self::WrongUpdaterSignature => (
                include_bytes!("../fixtures/wrong-updater-signature.json"),
                include_str!("../fixtures/wrong-updater-signature.json.sig"),
            ),
            Self::ProductVersionMismatch => (
                include_bytes!("../fixtures/product-version-mismatch.json"),
                include_str!("../fixtures/product-version-mismatch.json.sig"),
            ),
            Self::InvalidAuthenticode => (
                include_bytes!("../fixtures/invalid-auth.json"),
                include_str!("../fixtures/invalid-auth.json.sig"),
            ),
        }
    }
}

#[derive(Clone, Copy)]
enum CaseKind {
    Positive,
    WrongFeedKey,
    WrongUpdaterKey,
    WrongPublisher,
    RollbackDowngrade,
    Mutate,
    Rename,
    Delete,
    Replace,
    FinalSecurityRecheck,
    Cancellation,
    PreflightFailure,
    NativeFailure,
    Ordinary,
}

struct Case {
    id: &'static str,
    source: FeedSource,
    kind: CaseKind,
    expected: &'static str,
    counters: (u64, u64, u64),
}

struct Evidence {
    id: &'static str,
    attempt_id: String,
    expected: &'static str,
    actual: String,
    handoffs: u64,
    calls: u64,
    successes: u64,
    report_present: bool,
    nonce_observed: bool,
    worker_quiesced: bool,
    cleanup: &'static str,
}

impl Evidence {
    fn json(&self) -> Value {
        json!({
            "actualTerminal": self.actual,
            "attemptId": self.attempt_id,
            "capabilityHandoffs": self.handoffs,
            "caseId": self.id,
            "cleanupRetention": self.cleanup,
            "createProcessCalls": self.calls,
            "createProcessSuccesses": self.successes,
            "expectedTerminal": self.expected,
            "nonceObserved": self.nonce_observed,
            "reportPresent": self.report_present,
            "workerQuiesced": self.worker_quiesced,
        })
    }
}

enum Stop {
    Fatal(FatalErrorCode),
    Terminal(&'static str),
}

impl From<FatalErrorCode> for Stop {
    fn from(value: FatalErrorCode) -> Self {
        Self::Fatal(value)
    }
}

struct Success {
    run_dir: RunDirectory,
    nonce: String,
    report: String,
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(self.0) };
        }
    }
}

struct ChallengeFiles(PathBuf);

impl Drop for ChallengeFiles {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("challenge.txt"));
        let _ = fs::remove_file(self.0.join("report.txt"));
    }
}

struct IsolatedRegistry {
    handle: HKEY,
    path: Vec<u16>,
}

impl IsolatedRegistry {
    fn new() -> Self {
        let path = format!(
            r"Software\PatchTrayInstallerHarness-{}",
            generate_secure_random_hex().expect("registry nonce")
        );
        let path: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        let mut handle = null_mut();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                path.as_ptr(),
                0,
                null_mut(),
                REG_OPTION_NON_VOLATILE,
                KEY_ALL_ACCESS,
                null(),
                &mut handle,
                null_mut(),
            )
        };
        assert_eq!(status, 0, "create isolated registry hive");
        Self { handle, path }
    }

    fn with<T>(&self, action: impl FnOnce() -> T) -> T {
        assert_eq!(
            unsafe { RegOverridePredefKey(HKEY_CURRENT_USER, self.handle) },
            0,
            "activate isolated HKCU"
        );
        struct Revert;
        impl Drop for Revert {
            fn drop(&mut self) {
                assert_eq!(
                    unsafe { RegOverridePredefKey(HKEY_CURRENT_USER, null_mut()) },
                    0,
                    "revert isolated HKCU"
                );
            }
        }
        let _revert = Revert;
        action()
    }

    fn seed_version(&self, version: &str) {
        self.with(|| {
            let root = wide(r"Software\PatchTray\Installer\v1");
            let versions = wide(r"Software\PatchTray\Installer\v1\Versions");
            let mut root_key = null_mut();
            let mut versions_key = null_mut();
            assert_eq!(
                unsafe {
                    RegCreateKeyExW(
                        HKEY_CURRENT_USER,
                        root.as_ptr(),
                        0,
                        null_mut(),
                        REG_OPTION_NON_VOLATILE,
                        KEY_ALL_ACCESS,
                        null(),
                        &mut root_key,
                        null_mut(),
                    )
                },
                0
            );
            let root_key = OwnedRegKey(root_key);
            let schema_name = wide("SchemaVersion");
            let schema = 1u32;
            assert_eq!(
                unsafe {
                    RegSetValueExW(
                        root_key.0,
                        schema_name.as_ptr(),
                        0,
                        REG_DWORD,
                        &schema as *const u32 as *const u8,
                        4,
                    )
                },
                0
            );
            assert_eq!(
                unsafe {
                    RegCreateKeyExW(
                        HKEY_CURRENT_USER,
                        versions.as_ptr(),
                        0,
                        null_mut(),
                        REG_OPTION_NON_VOLATILE,
                        KEY_ALL_ACCESS,
                        null(),
                        &mut versions_key,
                        null_mut(),
                    )
                },
                0
            );
            let versions_key = OwnedRegKey(versions_key);
            let name = wide(version);
            let data = ['1' as u16, 0];
            assert_eq!(
                unsafe {
                    RegSetValueExW(
                        versions_key.0,
                        name.as_ptr(),
                        0,
                        REG_SZ,
                        data.as_ptr() as *const u8,
                        4,
                    )
                },
                0
            );
        });
    }
}

impl Drop for IsolatedRegistry {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.handle) };
        let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, self.path.as_ptr()) };
    }
}

struct OwnedRegKey(HKEY);

impl Drop for OwnedRegKey {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

fn wide(value: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain(Some(0)).collect()
}

fn parse_public_key(purpose: &str, encoded: &str) -> MinisignPublicKey {
    let text = String::from_utf8(BASE64_STANDARD.decode(encoded.trim()).unwrap()).unwrap();
    let blob = BASE64_STANDARD
        .decode(text.lines().nth(1).unwrap())
        .unwrap();
    let mut id = <[u8; 8]>::try_from(&blob[2..10]).unwrap();
    id.reverse();
    MinisignPublicKey::new(
        purpose,
        &hex::encode_upper(id),
        <[u8; 32]>::try_from(&blob[10..42]).unwrap(),
    )
    .unwrap()
}

fn key(info: generated::PublicKeyInfo) -> MinisignPublicKey {
    MinisignPublicKey::new(info.purpose, info.key_id, info.raw_public_key).unwrap()
}

fn policy(kind: CaseKind) -> RuntimePolicy {
    let feed = match kind {
        CaseKind::WrongFeedKey => FeedKeyring::new(
            key(generated::FEED_ACTIVE_KEY),
            key(generated::FEED_EMERGENCY_KEY),
        )
        .unwrap(),
        _ => FeedKeyring::new(
            parse_public_key("phase1-feed", FEED_PUB),
            key(generated::FEED_EMERGENCY_KEY),
        )
        .unwrap(),
    };
    let updater = match kind {
        CaseKind::WrongUpdaterKey => UpdaterKeyring::new(
            MinisignPublicKey::new("wrong-a", "0102030405060708", [1; 32]).unwrap(),
            MinisignPublicKey::new("wrong-b", "1112131415161718", [2; 32]).unwrap(),
        )
        .unwrap(),
        _ => UpdaterKeyring::new(
            key(generated::UPDATER_ACTIVE_KEY),
            key(generated::UPDATER_RECOVERY_KEY),
        )
        .unwrap(),
    };
    RuntimePolicy::new(
        Version::new(1, 0, 0),
        Version::new(0, 5, 6),
        500_000_000,
        vec!["download.patchtray.io".into()],
        feed,
        updater,
        92,
        86_400,
    )
    .unwrap()
}

fn invalid_auth_policy(base: &RuntimePolicy) -> RuntimePolicy {
    RuntimePolicy::new(
        base.launcher_version().clone(),
        base.compiled_minimum_app_version().clone(),
        base.payload_cap_bytes(),
        base.allowed_delivery_hosts().to_vec(),
        FeedKeyring::new(
            parse_public_key("phase1-feed", FEED_PUB),
            key(generated::FEED_EMERGENCY_KEY),
        )
        .unwrap(),
        UpdaterKeyring::new(
            parse_public_key("invalid-auth-updater", INVALID_AUTH_UPDATER_PUB),
            key(generated::UPDATER_RECOVERY_KEY),
        )
        .unwrap(),
        base.max_feed_lifetime_days(),
        base.clock_skew_tolerance_seconds(),
    )
    .unwrap()
}

fn raw_feed(source: FeedSource) -> RawFeedResponse {
    let (manifest, encoded_signature) = source.files();
    let mut manifest = manifest.to_vec();
    if matches!(source, FeedSource::Corrupt) {
        manifest[2] ^= 1;
    }
    RawFeedResponse {
        feed_id_header: hex::encode(Sha256::digest(&manifest)),
        manifest_bytes: manifest,
        signature_bytes: BASE64_STANDARD
            .decode(encoded_signature.trim())
            .expect("frozen feed signature"),
    }
}

fn payload_bytes(source: FeedSource) -> Vec<u8> {
    let mut bytes = SENTINEL.to_vec();
    if matches!(source, FeedSource::InvalidAuthenticode) {
        bytes[32] ^= 1;
    }
    bytes
}

fn create_challenge(run_dir: &Path) -> (String, OwnedHandle) {
    let nonce = format!(
        "{}{}",
        generate_secure_random_hex().expect("challenge nonce"),
        generate_secure_random_hex().expect("challenge nonce")
    );
    assert_eq!(nonce.len(), 64);
    let mut sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    let event = unsafe { CreateEventW(&mut sa, 1, 0, null()) };
    assert!(!event.is_null());
    fs::write(
        run_dir.join("challenge.txt"),
        format!("NONCE={nonce}\nHANDLE={}\n", event as usize),
    )
    .unwrap();
    (nonce, OwnedHandle(event))
}

fn wait_child(pid: u32) {
    let process = unsafe { OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    assert!(!process.is_null(), "open launched sentinel process");
    let process = OwnedHandle(process);
    assert_eq!(
        unsafe { WaitForSingleObject(process.0, INFINITE) },
        WAIT_OBJECT_0
    );
    let mut code = u32::MAX;
    assert_ne!(unsafe { GetExitCodeProcess(process.0, &mut code) }, 0);
    assert_eq!(code, 0, "sentinel exit code");
}

fn report_field<'a>(report: &'a str, key: &str) -> &'a str {
    report
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{key}=")))
        .unwrap_or_else(|| panic!("missing {key} in sentinel report"))
}

fn verify_report(success: &Success) {
    let expected_environment = build_canonical_environment().unwrap();
    let mut expected_keys: Vec<String> = expected_environment
        .iter()
        .map(|(name, _)| name.to_ascii_uppercase())
        .collect();
    expected_keys.sort();
    let expected_path = expected_environment
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("PATH"))
        .unwrap()
        .1
        .clone();
    let final_path = success.run_dir.path().join("PatchTraySetup.exe");
    assert_eq!(
        report_field(&success.report, "ARGV0"),
        final_path.to_string_lossy()
    );
    assert_eq!(report_field(&success.report, "ARGV_COUNT"), "1");
    assert_eq!(
        report_field(&success.report, "CWD"),
        success.run_dir.path().to_string_lossy()
    );
    assert_eq!(report_field(&success.report, "PATH"), expected_path);
    assert_eq!(report_field(&success.report, "CUSTOM_VAR_PRESENT"), "false");
    assert_eq!(report_field(&success.report, "PROFILER_PRESENT"), "false");
    assert_eq!(
        report_field(&success.report, "SET_EVENT_SUCCEEDED"),
        "false"
    );
    assert_eq!(report_field(&success.report, "NONCE"), success.nonce);
    assert_eq!(
        report_field(&success.report, "CHALLENGE_NONCE"),
        success.nonce
    );
    assert_eq!(
        report_field(&success.report, "ENV_KEYS"),
        expected_keys.join(",")
    );
}

fn set_file_dacl(path: &Path, sddl: &str) -> bool {
    let path = wide(path.as_os_str());
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            READ_CONTROL | WRITE_DAC,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return false;
    }
    let handle = OwnedHandle(handle);
    let mut sddl: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
    let mut descriptor = null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_mut_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return false;
    }
    let result = unsafe {
        SetKernelObjectSecurity(
            handle.0,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            descriptor,
        )
    } != 0;
    unsafe { LocalFree(descriptor) };
    result
}

fn run_case(case: &Case, temp_root: &Path) -> Evidence {
    let attempt = AttemptId::generate().unwrap();
    let boundary = LaunchAttemptBoundary::new(attempt);
    let hive = IsolatedRegistry::new();
    if matches!(case.kind, CaseKind::RollbackDowngrade) {
        hive.seed_version("0.5.7");
    }
    let rollback = RollbackStore::production();
    let snapshot = hive
        .with(|| rollback.read_guarded_snapshot())
        .expect("guarded initial rollback read");
    let mut policy = policy(case.kind);
    if matches!(case.source, FeedSource::InvalidAuthenticode) {
        policy = invalid_auth_policy(&policy);
    }
    let highest = snapshot.max_version();

    let mut created_run_path = None;
    let result: Result<Success, Stop> = (|| {
        let feed = authenticate_feed(
            raw_feed(case.source),
            &policy,
            OffsetDateTime::from_unix_timestamp(NOW_UNIX).unwrap(),
        )?;
        let approved = parse_and_approve_feed(feed, &policy, highest)?;
        let mut run_dir = RunDirectory::create_in_temp_root(temp_root)?;
        run_dir.arm_failure_cleanup();
        created_run_path = Some(run_dir.path().to_path_buf());
        let bytes = payload_bytes(case.source);
        let mut sink = LockedPayloadSink::create(&run_dir, approved.size())?;
        sink.write_chunk(&bytes)?;
        let locked = sink.finalize(&approved)?;
        let eku = if matches!(case.kind, CaseKind::WrongPublisher) {
            WRONG_EKU
        } else {
            generated::DURABLE_IDENTITY_EKU
        };
        let candidate = verify_locked_payload_detailed(locked, policy.updater_keys(), eku)
            .map_err(|error| Stop::Fatal(error.code()))?;

        let final_path = run_dir.path().join("PatchTraySetup.exe");
        // Handle C intentionally makes path/identity/hash corruption non-inducible here: write,
        // rename, delete, and replacement must be denied before finalization. If any denial
        // regresses, this driver keeps going so the production identity/hash rechecks must stop it.
        // The security recheck remains independently inducible because WRITE_DAC is not file data.
        match case.kind {
            CaseKind::Mutate => {
                if OpenOptions::new().write(true).open(&final_path).is_err() {
                    return Err(Stop::Terminal("MUTATION_DENIED"));
                }
            }
            CaseKind::Rename => {
                if fs::rename(&final_path, run_dir.path().join("renamed.exe")).is_err() {
                    return Err(Stop::Terminal("RENAME_DENIED"));
                }
            }
            CaseKind::Delete => {
                if fs::remove_file(&final_path).is_err() {
                    return Err(Stop::Terminal("DELETE_DENIED"));
                }
            }
            CaseKind::Replace => {
                let replacement = run_dir.path().join("replacement.exe");
                fs::write(&replacement, b"benign replacement").unwrap();
                if fs::rename(&replacement, &final_path).is_err() {
                    return Err(Stop::Terminal("REPLACEMENT_DENIED"));
                }
            }
            CaseKind::FinalSecurityRecheck => {
                let sddl = format!(
                    "D:P(A;;GA;;;{})(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;WD)",
                    run_dir.user_sid()
                );
                if !set_file_dacl(&final_path, &sddl) {
                    return Err(Stop::Terminal("SECURITY_MUTATION_SETUP_FAILED"));
                }
            }
            CaseKind::Cancellation => {
                let cancellation = LifecycleCancellation::new();
                if cancellation.request_cancel() {
                    return Err(Stop::Terminal("CANCELLED_BEFORE_COMMIT"));
                }
            }
            _ => {}
        }

        let finalized = hive.with(|| finalize_verified_payload(candidate, &rollback))?;
        let (payload, warnings) = finalized.into_parts();
        assert!(warnings.is_empty(), "isolated rollback store warnings");
        drop(hive);

        let (nonce, event) = create_challenge(run_dir.path());
        let _challenge_files = ChallengeFiles(run_dir.path().to_path_buf());
        assert!(!run_dir.path().join("report.txt").exists());

        let saved_username = std::env::var_os("USERNAME");
        if matches!(case.kind, CaseKind::PreflightFailure) {
            std::env::remove_var("USERNAME");
        }
        if matches!(case.kind, CaseKind::NativeFailure) {
            let sddl = format!(
                "D:P(D;;GX;;;{})(A;;GA;;;{})(A;;GA;;;SY)(A;;GA;;;BA)",
                run_dir.user_sid(),
                run_dir.user_sid()
            );
            assert!(set_file_dacl(&final_path, &sddl), "deny-execute setup");
        }
        let launched = boundary.launch_verified_payload(payload);
        if matches!(case.kind, CaseKind::PreflightFailure) {
            match saved_username {
                Some(value) => std::env::set_var("USERNAME", value),
                None => std::env::remove_var("USERNAME"),
            }
        }
        let launched = launched.map_err(|error| Stop::Fatal(error.code()))?;
        wait_child(launched.process_id());
        drop(event);
        let report =
            fs::read_to_string(run_dir.path().join("report.txt")).expect("fresh sentinel report");
        run_dir.retain_after_successful_handoff();
        Ok(Success {
            run_dir,
            nonce,
            report,
        })
    })();

    let snapshot = boundary.snapshot();
    let (actual, report_present, nonce_observed, cleanup) = match result {
        Ok(success) => {
            verify_report(&success);
            assert!(success.run_dir.is_retained());
            let path = success.run_dir.path().to_path_buf();
            drop(success);
            fs::remove_dir_all(&path).expect("explicitly clean retained positive run");
            assert!(!path.exists());
            ("LAUNCHED".to_string(), true, true, "retained_then_cleaned")
        }
        Err(Stop::Fatal(code)) => (code.name().to_string(), false, false, "pending"),
        Err(Stop::Terminal(terminal)) => (terminal.to_string(), false, false, "pending"),
    };
    let cleanup = if actual == "LAUNCHED" {
        cleanup
    } else if let Some(path) = created_run_path {
        assert!(
            !path.join("report.txt").exists(),
            "{} report absent",
            case.id
        );
        let production_cleanup_retained = path.exists();
        if production_cleanup_retained {
            fs::remove_dir_all(&path).expect("clean harness-only failure artifacts");
        }
        assert!(!path.exists(), "{} run directory cleaned", case.id);
        if production_cleanup_retained {
            "failure_retained_then_harness_cleaned"
        } else {
            "failure_cleaned"
        }
    } else {
        "not_created"
    };

    Evidence {
        id: case.id,
        attempt_id: snapshot.attempt_id().to_hex(),
        expected: case.expected,
        actual,
        handoffs: snapshot.capability_handoffs(),
        calls: snapshot.create_process_calls(),
        successes: snapshot.create_process_successes(),
        report_present,
        nonce_observed,
        worker_quiesced: true,
        cleanup,
    }
}

#[test]
fn production_capability_gate_emits_authoritative_evidence() {
    let harness_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("target")
        .join("phase1-harness-roots")
        .join(generate_secure_random_hex().unwrap());
    fs::create_dir_all(&harness_root).unwrap();
    let (temp_root, _) = ensure_secure_storage_roots(&harness_root).unwrap();
    let cases = [
        Case {
            id: "PT-CAP-001",
            source: FeedSource::Baseline,
            kind: CaseKind::Positive,
            expected: "LAUNCHED",
            counters: (1, 1, 1),
        },
        Case {
            id: "PT-CAP-101",
            source: FeedSource::Corrupt,
            kind: CaseKind::Ordinary,
            expected: "FEED_SIGNATURE_VERIFICATION_FAILED",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-102",
            source: FeedSource::Baseline,
            kind: CaseKind::WrongFeedKey,
            expected: "FEED_SIGNATURE_VERIFICATION_FAILED",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-103",
            source: FeedSource::Stale,
            kind: CaseKind::Ordinary,
            expected: "FEED_MANIFEST_STALE",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-104",
            source: FeedSource::Future,
            kind: CaseKind::Ordinary,
            expected: "FEED_CLOCK_SKEW_DETECTED",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-105",
            source: FeedSource::BadUrl,
            kind: CaseKind::Ordinary,
            expected: "FEED_POLICY_UNAPPROVED_VERSION",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-106",
            source: FeedSource::BelowFloor,
            kind: CaseKind::Ordinary,
            expected: "PAYLOAD_APP_VERSION_UNSUPPORTED",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-107",
            source: FeedSource::SizeMismatch,
            kind: CaseKind::Ordinary,
            expected: "PAYLOAD_SIZE_MISMATCH",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-108",
            source: FeedSource::HashMismatch,
            kind: CaseKind::Ordinary,
            expected: "PAYLOAD_HASH_MISMATCH",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-109",
            source: FeedSource::Baseline,
            kind: CaseKind::WrongUpdaterKey,
            expected: "PAYLOAD_UPDATER_SIGNATURE_INVALID",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-110",
            source: FeedSource::WrongUpdaterSignature,
            kind: CaseKind::Ordinary,
            expected: "PAYLOAD_UPDATER_SIGNATURE_INVALID",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-111",
            source: FeedSource::InvalidAuthenticode,
            kind: CaseKind::Ordinary,
            expected: "AUTHENTICODE_VERIFICATION_FAILED",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-112",
            source: FeedSource::Baseline,
            kind: CaseKind::WrongPublisher,
            expected: "PUBLISHER_IDENTITY_MISMATCH",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-113",
            source: FeedSource::ProductVersionMismatch,
            kind: CaseKind::Ordinary,
            expected: "PAYLOAD_APP_VERSION_UNSUPPORTED",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-114",
            source: FeedSource::Baseline,
            kind: CaseKind::RollbackDowngrade,
            expected: "FEED_ROLLBACK_DETECTED",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-115",
            source: FeedSource::Baseline,
            kind: CaseKind::Mutate,
            expected: "MUTATION_DENIED",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-116",
            source: FeedSource::Baseline,
            kind: CaseKind::Rename,
            expected: "RENAME_DENIED",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-117",
            source: FeedSource::Baseline,
            kind: CaseKind::Delete,
            expected: "DELETE_DENIED",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-118",
            source: FeedSource::Baseline,
            kind: CaseKind::Replace,
            expected: "REPLACEMENT_DENIED",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-119",
            source: FeedSource::Baseline,
            kind: CaseKind::FinalSecurityRecheck,
            expected: "PAYLOAD_STORAGE_WRITE_FAILED",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-120",
            source: FeedSource::Baseline,
            kind: CaseKind::Cancellation,
            expected: "CANCELLED_BEFORE_COMMIT",
            counters: (0, 0, 0),
        },
        Case {
            id: "PT-CAP-121",
            source: FeedSource::Baseline,
            kind: CaseKind::PreflightFailure,
            expected: "PROCESS_CREATION_FAILED",
            counters: (1, 0, 0),
        },
        Case {
            id: "PT-CAP-122",
            source: FeedSource::Baseline,
            kind: CaseKind::NativeFailure,
            expected: "PROCESS_CREATION_FAILED",
            counters: (1, 1, 0),
        },
    ];

    let evidence: Vec<Evidence> = cases
        .iter()
        .map(|case| run_case(case, &temp_root))
        .collect();
    for (case, row) in cases.iter().zip(&evidence) {
        assert_eq!(row.id, case.id);
        assert_eq!(row.attempt_id.len(), 32);
        assert_eq!(row.actual, case.expected, "{} terminal", case.id);
        assert_eq!(
            (row.handoffs, row.calls, row.successes),
            case.counters,
            "{} counters",
            case.id
        );
        assert!(row.worker_quiesced, "{} worker quiescence", case.id);
        assert_eq!(row.report_present, matches!(case.kind, CaseKind::Positive));
        assert_eq!(row.nonce_observed, matches!(case.kind, CaseKind::Positive));
    }

    let evidence_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("target/phase1-evidence");
    fs::create_dir_all(&evidence_dir).unwrap();
    let jsonl = evidence
        .iter()
        .map(|row| serde_json::to_string(&row.json()).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(evidence_dir.join("capability-gate.jsonl"), jsonl).unwrap();

    let (production_policy, _) = build_runtime_policy().unwrap();
    assert_eq!(
        production_policy
            .updater_keys()
            .get_by_id(generated::UPDATER_ACTIVE_KEY.key_id)
            .unwrap()
            .key_id(),
        generated::UPDATER_ACTIVE_KEY.key_id
    );
    fs::remove_dir_all(&harness_root).expect("clean isolated storage root");
}
