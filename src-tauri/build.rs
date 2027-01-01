use std::path::PathBuf;

fn main() {
    // Configures and builds the C++ engine via CMake, matching the Cargo profile dynamic CRT.
    let cpp_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri has a parent")
        .join("src-cpp");

    let mut config = cmake::Config::new(&cpp_root);
    println!("cargo:rerun-if-env-changed=PATCHTRAY_JUCE_DIR");
    if let Some(juce) = std::env::var_os("PATCHTRAY_JUCE_DIR") {
        config.define("FETCHCONTENT_SOURCE_DIR_JUCE", PathBuf::from(juce));
    }
    let dst = config
        // Force C++ to link /MD (non-debug dynamic CRT) to prevent MSVC dynamic CRT mismatch LNK2038.
        .define("CMAKE_MSVC_RUNTIME_LIBRARY", "MultiThreadedDLL")
        .profile("Release")
        // JUCE requires exceptions; re-add /EHsc since the cmake crate drops it. Exceptions are caught at the FFI edge.
        .cxxflag("/EHsc")
        .build();

    // CMake install lands static libs under <dst>/lib.
    println!(
        "cargo:rustc-link-search=native={}",
        dst.join("lib").display()
    );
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
            "ole32", "oleaut32", "uuid", "winmm", "wininet", "ws2_32", "wsock32", "shlwapi",
            "version", "rpcrt4", "user32", "gdi32", "kernel32", "advapi32", "shell32", "comdlg32",
            "imm32", "avrt", "cfgmgr32",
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
    println!(
        "cargo:rerun-if-changed={}",
        cpp_root.join("CMakeLists.txt").display()
    );
    // Cargo accepts directory paths here and recursively tracks their contents.
    // This covers newly added native sources, private/public headers, and tests
    // without relying on a fragile hand-maintained file list.
    for native_input_dir in ["src", "include", "tests"] {
        println!(
            "cargo:rerun-if-changed={}",
            cpp_root.join(native_input_dir).display()
        );
    }

    // ---- 5. Tauri build step (must run last) -----------------------------
    tauri_build::build();
}
