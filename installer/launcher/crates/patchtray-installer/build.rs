use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const PINNED_WINDOWS_SDK_VERSION: &str = "10.0.22621.0";

fn main() {
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR environment variable not set");
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set");
    let target = env::var("TARGET").unwrap_or_default();

    // 1. Static CRT enforcement for MSVC target
    if target.contains("msvc") {
        let target_features = env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default();
        let has_crt_static = target_features.split(',').any(|f| f == "crt-static");
        if !has_crt_static {
            panic!(
                "Production PatchTrayInstaller requires static CRT linkage (target-feature=+crt-static).\n\
                 Target: {target}\n\
                 Target features present: '{target_features}'\n\
                 Ensure RUSTFLAGS includes target-feature=+crt-static or build with workspace configuration."
            );
        }
    }

    let manifest_path = Path::new(&manifest_dir);
    // workspace root: installer/launcher
    let workspace_root = manifest_path
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root");
    // repo root: PatchTray-Source
    let repo_root = workspace_root
        .parent()
        .expect("installer dir")
        .parent()
        .expect("repo root");

    let policy_path = repo_root.join("installer").join("phase0-trust-policy.json");
    let tauri_path = repo_root.join("src-tauri").join("tauri.conf.json");
    let icon_path = repo_root.join("src-tauri").join("icons").join("icon.ico");

    println!("cargo:rerun-if-changed={}", policy_path.display());
    println!("cargo:rerun-if-changed={}", tauri_path.display());
    println!("cargo:rerun-if-changed={}", icon_path.display());

    let policy_content = fs::read_to_string(&policy_path)
        .unwrap_or_else(|e| panic!("Failed reading {}: {e}", policy_path.display()));
    let tauri_content = fs::read_to_string(&tauri_path)
        .unwrap_or_else(|e| panic!("Failed reading {}: {e}", tauri_path.display()));

    let key_file_resolver = |relative_path: &str| -> Result<Vec<u8>, String> {
        let full_path = repo_root.join(relative_path);
        println!("cargo:rerun-if-changed={}", full_path.display());
        fs::read(&full_path)
            .map_err(|e| format!("Failed reading key file {}: {e}", full_path.display()))
    };

    let result = patchtray_installer_codegen::generate_production_policy(
        &policy_content,
        &tauri_content,
        &key_file_resolver,
    )
    .expect("Production policy code generation failed");

    let out_path = Path::new(&out_dir);
    fs::write(out_path.join("generated_policy.rs"), result.rust_code)
        .expect("Failed to write generated_policy.rs");
    fs::write(out_path.join("policy-evidence.json"), result.evidence_json)
        .expect("Failed to write policy-evidence.json");

    let app_manifest_path = workspace_root.join("app.manifest");
    let rc_path = workspace_root.join("resources").join("version.rc");
    let notices_path = workspace_root
        .join("resources")
        .join("THIRD_PARTY_NOTICES.txt");

    println!("cargo:rerun-if-changed={}", app_manifest_path.display());
    println!("cargo:rerun-if-changed={}", rc_path.display());
    println!("cargo:rerun-if-changed={}", notices_path.display());

    if target.contains("msvc") {
        // Linker hardening flags
        println!("cargo:rustc-link-arg=/DEPENDENTLOADFLAG:0x800");
        println!("cargo:rustc-link-arg=/PDBALTPATH:%_PDB%");
        println!("cargo:rustc-link-arg=/Brepro");
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg=/MANIFESTINPUT:{}",
            app_manifest_path.display()
        );

        // Pinned Windows SDK x64 rc.exe discovery and evidence
        let rc_exe = find_pinned_rc_exe()
            .unwrap_or_else(|| panic!("Could not find pinned Windows SDK {PINNED_WINDOWS_SDK_VERSION} x64 rc.exe. Required for deterministic native resource compilation."));

        let rc_bytes = fs::read(&rc_exe)
            .unwrap_or_else(|e| panic!("Failed reading rc.exe at {}: {e}", rc_exe.display()));
        let rc_size = rc_bytes.len();
        let rc_sha256 = patchtray_installer_codegen::sha256_hex(&rc_bytes);

        let rc_evidence = format!(
            "{{\n  \"pinnedSdkVersion\": {:?},\n  \"rcExePath\": {:?},\n  \"sizeBytes\": {},\n  \"sha256\": {:?}\n}}\n",
            PINNED_WINDOWS_SDK_VERSION,
            rc_exe.display().to_string(),
            rc_size,
            rc_sha256
        );
        fs::write(out_path.join("rc-evidence.json"), rc_evidence)
            .expect("Failed to write rc-evidence.json");

        // Compile and link native version/notices resource
        let res_path = out_path.join("version.res");
        let status = Command::new(&rc_exe)
            .arg("/nologo")
            .arg(format!("/fo{}", res_path.display()))
            .arg(format!("/i{}", workspace_root.join("resources").display()))
            .arg(format!(
                "/i{}",
                icon_path.parent().expect("icon directory").display()
            ))
            .arg(&rc_path)
            .status()
            .unwrap_or_else(|e| panic!("Failed executing rc.exe at {}: {e}", rc_exe.display()));

        if !status.success() {
            panic!("rc.exe failed to compile {}", rc_path.display());
        }
        println!("cargo:rustc-link-arg={}", res_path.display());
    }
}

fn find_pinned_rc_exe() -> Option<PathBuf> {
    let prog_files =
        env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".to_string());
    let candidate = Path::new(&prog_files)
        .join("Windows Kits")
        .join("10")
        .join("bin")
        .join(PINNED_WINDOWS_SDK_VERSION)
        .join("x64")
        .join("rc.exe");

    if candidate.exists() {
        Some(candidate)
    } else {
        None
    }
}
