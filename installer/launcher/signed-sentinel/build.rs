use std::env;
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
                "PatchTrayLauncherSentinel requires static CRT linkage (target-feature=+crt-static).\n\
                 Target: {target}\n\
                 Target features present: '{target_features}'\n\
                 Ensure RUSTFLAGS includes target-feature=+crt-static or build with workspace configuration."
            );
        }
    }

    let manifest_path = Path::new(&manifest_dir);
    let app_manifest_path = manifest_path.join("app.manifest");
    let rc_path = manifest_path.join("resources").join("version.rc");

    println!("cargo:rerun-if-changed={}", app_manifest_path.display());
    println!("cargo:rerun-if-changed={}", rc_path.display());

    if target.contains("msvc") {
        // Linker hardening flags
        println!("cargo:rustc-link-arg=/DEPENDENTLOADFLAG:0x800");
        println!("cargo:rustc-link-arg=/PDBALTPATH:%_PDB%");
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg=/MANIFESTINPUT:{}",
            app_manifest_path.display()
        );

        // Pinned Windows SDK x64 rc.exe discovery and compilation
        let rc_exe = find_pinned_rc_exe().unwrap_or_else(|| {
            panic!(
                "Could not find pinned Windows SDK {PINNED_WINDOWS_SDK_VERSION} x64 rc.exe. \
                 Required for deterministic native resource compilation."
            )
        });

        let out_path = Path::new(&out_dir);
        let res_path = out_path.join("version.res");
        let status = Command::new(&rc_exe)
            .arg("/nologo")
            .arg(format!("/fo{}", res_path.display()))
            .arg(format!("/i{}", manifest_path.join("resources").display()))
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
