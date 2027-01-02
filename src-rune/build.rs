use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};

// Cargo's OUT_DIR has included different numbers of package/hash components
// across releases. Find the enclosing profile instead of counting parents.
// The engine archive stays private, only the app-local VST3 travels with the EXE.
fn stage_voice(out: &Path) {
    const FILE: &str = "PatchTray Voice.vst3";
    // A signature changes the file, so a release signs it before its digest is
    // recorded here. See -Sign in packaging/rune/package.ps1.
    println!("cargo:rerun-if-env-changed=PATCHTRAY_SIGNED_VOICE");
    let source = env::var_os("PATCHTRAY_SIGNED_VOICE")
        .map_or_else(|| out.join("effects").join(FILE), PathBuf::from);
    let module = fs::read(&source)
        .unwrap_or_else(|e| panic!("PatchTray Voice is not at {}: {e}", source.display()));
    println!(
        "cargo:rustc-env=PATCHTRAY_VOICE_SHA256={:x}",
        Sha256::digest(&module)
    );
    // Each feature set links its own copy with other bytes, and cargo test runs
    // this script without rebuilding PatchTray.exe. Inspection and session builds
    // must not replace the effect that belongs to a normal EXE in this profile.
    // They load the one in OUT_DIR, see companion() in library/voice.rs.
    if cfg!(feature = "inspection") {
        return;
    }
    let profile = out
        .ancestors()
        .find(|p| p.ends_with("build"))
        .and_then(Path::parent)
        .expect("Cargo profile directory missing from OUT_DIR");
    let destination = profile.join(FILE);
    if !fs::read(&destination).is_ok_and(|bytes| bytes == module) {
        let mut staging = tempfile::NamedTempFile::new_in(profile).expect("stage PatchTray Voice");
        staging.write_all(&module).expect("write PatchTray Voice");
        staging
            .persist(&destination)
            .expect("close the development build before updating PatchTray Voice");
    }
    println!("cargo:rerun-if-changed={}", destination.display());
}

fn main() {
    assert_eq!(
        env::var("TARGET").as_deref(),
        Ok("x86_64-pc-windows-msvc"),
        "PatchTray uses the Windows x64 MSVC JUCE host"
    );
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cpp = root.join("src-cpp");
    let mut config = cmake::Config::new(&cpp);
    config.define("PATCHTRAY_BUILD_VOICE", "ON");
    println!("cargo:rerun-if-changed=src-voice");
    // An explicit directory is strictly offline. Pass both settings on every configure
    // so an old CMake cache cannot silently change the contents of the companion.
    println!("cargo:rerun-if-env-changed=PATCHTRAY_VOICE_AI");
    println!("cargo:rerun-if-env-changed=PATCHTRAY_RNNOISE_CACHE");
    let ai = match env::var("PATCHTRAY_VOICE_AI").as_deref() {
        Ok("OFF") => false,
        Ok("ON") | Err(env::VarError::NotPresent) => true,
        _ => panic!("PATCHTRAY_VOICE_AI must be ON or OFF"),
    };
    let mode = if ai { "ON" } else { "OFF" };
    println!("cargo:rustc-env=PATCHTRAY_VOICE_AI={mode}");
    config.define("PATCHTRAY_VOICE_AI", mode);
    let cache = env::var_os("PATCHTRAY_RNNOISE_CACHE")
        .filter(|_| ai)
        .filter(|value| !value.is_empty())
        .map(|value| root.join(value));
    if let Some(path) = &cache {
        for input in ["rnnoise.tar.gz", "rnweights.tar.gz"] {
            println!("cargo:rerun-if-changed={}", path.join(input).display());
        }
    }
    config.define("PATCHTRAY_RNNOISE_CACHE", cache.unwrap_or_default());
    let fixture = cfg!(feature = "session-fixture");
    config.define(
        "PATCHTRAY_SESSION_FIXTURE",
        if fixture { "ON" } else { "OFF" },
    );
    if fixture {
        println!("cargo:rerun-if-changed=src-cpp/tests/SessionFixtureDevice.cpp");
        println!("cargo:rerun-if-changed=src-cpp/tests/SessionFixtureDevice.h");
    }
    config
        .define("CMAKE_MSVC_RUNTIME_LIBRARY", "MultiThreadedDLL")
        .profile("Release")
        .cxxflag("/EHsc");
    // Optional local checkout of the JUCE tag pinned in src-cpp/CMakeLists.txt.
    println!("cargo:rerun-if-env-changed=PATCHTRAY_JUCE_DIR");
    if let Some(juce) = env::var_os("PATCHTRAY_JUCE_DIR") {
        config.define("FETCHCONTENT_SOURCE_DIR_JUCE", PathBuf::from(juce));
    }
    let native = config.build();
    stage_voice(&native);
    let lib = native.join("lib");
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=static=patchtray_engine");
    for lib in [
        "ole32", "oleaut32", "uuid", "winmm", "wininet", "ws2_32", "wsock32", "shlwapi", "version",
        "rpcrt4", "user32", "gdi32", "kernel32", "advapi32", "shell32", "comdlg32", "imm32",
        "avrt", "cfgmgr32",
    ] {
        println!("cargo:rustc-link-lib=dylib={lib}");
    }
    const BRIDGE: &str = "src-core/bridge.rs";
    const MANIFEST: &str = "src-rune/app.manifest";
    cxx_build::bridge(BRIDGE)
        .file(cpp.join("src/bridge.cpp"))
        .include(cpp.join("include"))
        .std("c++20")
        .flag("/EHsc")
        .compile("patchtray_bridge");
    for file in [
        BRIDGE,
        "src-cpp/CMakeLists.txt",
        "src-cpp/src",
        "src-cpp/include",
        "assets/app-icon.ico",
        MANIFEST,
    ] {
        println!("cargo:rerun-if-changed={file}");
    }
    let mut resources = winresource::WindowsResource::new();
    resources
        .set_icon("assets/app-icon.ico")
        .set_manifest_file(MANIFEST)
        .set("ProductName", "PatchTray")
        .set("FileDescription", "PatchTray • Visual VST3 host")
        .set("OriginalFilename", "PatchTray.exe");
    resources
        .compile_for("PatchTray")
        .expect("compile Windows application resources");
}
