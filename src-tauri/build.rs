use std::path::PathBuf;

fn main() {
    // ---- 1. Build the C++/JUCE engine static library via CMake -----------
    // The `cmake` crate configures + builds src-cpp and installs artifacts to
    // OUT_DIR. It mirrors the Cargo profile: it forwards the debug/release
    // selection so both halves stay on the matching dynamic CRT (/MD vs /MDd).
    let cpp_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri has a parent")
        .join("src-cpp");

    let dst = cmake::Config::new(&cpp_root)
        // Rust on MSVC always links the NON-debug dynamic CRT, even in debug
        // builds. Force the C++/JUCE side to the same (/MD, not /MDd) so the
        // final link doesn't hit LNK2038 CRT/iterator-debug-level mismatches.
        .define("CMAKE_MSVC_RUNTIME_LIBRARY", "MultiThreadedDLL")
        .profile("Release")
        // JUCE requires C++ exceptions. The `cmake` crate overrides MSVC's
        // default flags (dropping /EHsc), so we re-add exception support here.
        // Our FFI boundary (bridge.cpp) catches at the edge, so no exception
        // unwinds across into Rust.
        .cxxflag("/EHsc")
        .build();

    // CMake install lands static libs under <dst>/lib.
    println!("cargo:rustc-link-search=native={}", dst.join("lib").display());
    // Some generators place per-config archives under lib/<Config>; add both.
    println!(
        "cargo:rustc-link-search=native={}",
        dst.join("lib").join("Debug").display()
    );
    println!(
        "cargo:rustc-link-search=native={}",
        dst.join("lib").join("Release").display()
    );

    // The engine archive (JUCE modules are compiled into it).
    println!("cargo:rustc-link-lib=static=patchtray_engine");

    // ---- 2. Windows system libraries required by JUCE + Win32 windowing ---
    // JUCE emits some autolink pragmas, but declaring these explicitly makes
    // the final link deterministic across toolchains.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        for lib in [
            "ole32", "oleaut32", "uuid", "winmm", "wininet", "ws2_32",
            "wsock32", "shlwapi", "version", "rpcrt4", "user32", "gdi32",
            "kernel32", "advapi32", "shell32", "comdlg32", "imm32",
        ] {
            println!("cargo:rustc-link-lib=dylib={lib}");
        }
    }

    // ---- 3. Generate + compile the cxx bridge glue -----------------------
    // cxx_build parses the bridge module, emits the C++ header/source glue, and
    // compiles our bridge.cpp shim against it. The include dir gives bridge.cpp
    // access to AudioEngine.h; the crate name drives the generated header path
    // ("patchtray_lib/src/bridge.rs.h").
    let bridge_cpp = cpp_root.join("src").join("bridge.cpp");
    let mut bridge_build = cxx_build::bridge("src/bridge.rs");
    bridge_build
        .file(&bridge_cpp)
        .include(cpp_root.join("include"))
        .std("c++20");
    // bridge.cpp uses try/catch to keep exceptions from crossing the FFI edge;
    // MSVC needs /EHsc for that (the cc crate does not add it by default).
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        bridge_build.flag("/EHsc");
    }
    bridge_build.compile("patchtray_bridge");

    // ---- 4. Rerun triggers ------------------------------------------------
    println!("cargo:rerun-if-changed=src/bridge.rs");
    println!("cargo:rerun-if-changed={}", bridge_cpp.display());
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("CMakeLists.txt").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("src").join("AudioEngine.cpp").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("src").join("AudioEngineCallback.cpp").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("include").join("AudioEngine.h").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("include").join("AudioEngineCallback.h").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("include").join("TelemetryFIFO.h").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("include").join("GraphTypes.h").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("src").join("JsonUtils.cpp").display()
    );

    // ---- 5. Tauri build step (must run last) -----------------------------
    tauri_build::build();
}
