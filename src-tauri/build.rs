use std::path::PathBuf;

fn main() {
    // Configures and builds the C++ engine via CMake, matching the Cargo profile dynamic CRT.
    let cpp_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri has a parent")
        .join("src-cpp");

    let dst = cmake::Config::new(&cpp_root)
        // Force C++ to link /MD (non-debug dynamic CRT) to prevent MSVC dynamic CRT mismatch LNK2038.
        .define("CMAKE_MSVC_RUNTIME_LIBRARY", "MultiThreadedDLL")
        .profile("Release")
        // JUCE requires exceptions; re-add /EHsc since the cmake crate drops it. Exceptions are caught at the FFI edge.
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

    // Explicitly link Windows system libraries required by JUCE and Win32 windowing for determinism.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        for lib in [
            "ole32", "oleaut32", "uuid", "winmm", "wininet", "ws2_32",
            "wsock32", "shlwapi", "version", "rpcrt4", "user32", "gdi32",
            "kernel32", "advapi32", "shell32", "comdlg32", "imm32",
        ] {
            println!("cargo:rustc-link-lib=dylib={lib}");
        }
    }

    // Generates and compiles the cxx bridge glue and bridge.cpp shim.
    let bridge_cpp = cpp_root.join("src").join("bridge.cpp");
    let mut bridge_build = cxx_build::bridge("src/bridge.rs");
    bridge_build
        .file(&bridge_cpp)
        .include(cpp_root.join("include"))
        .std("c++20");
    // MSVC needs /EHsc for try/catch exception handling at the FFI edge.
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
        cpp_root.join("src").join("engine").join("AudioEngineDevice.cpp").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("src").join("engine").join("AudioEngineEditor.cpp").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("src").join("engine").join("AudioEngineGraph.cpp").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("src").join("engine").join("AudioEngineParameters.cpp").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("src").join("engine").join("AudioEnginePlugin.cpp").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("src").join("engine").join("AudioEngineTelemetry.cpp").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("src").join("engine").join("AudioEngineImpl.h").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("src").join("engine").join("Diagnostics.h").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("src").join("engine").join("Diagnostics.cpp").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("src").join("engine").join("MessageThreadHelpers.h").display()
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
