use std::env;
use std::fs;
use std::path::Path;

fn main() {
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR environment variable not set");
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set");

    let manifest_path = Path::new(&manifest_dir);
    // workspace root: installer/launcher
    let workspace_root = manifest_path
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root");

    let error_register_path = workspace_root.join("error-register.json");
    println!("cargo:rerun-if-changed={}", error_register_path.display());

    let error_register_content = fs::read_to_string(&error_register_path)
        .unwrap_or_else(|e| panic!("Failed reading {}: {e}", error_register_path.display()));

    let generated_code =
        patchtray_installer_codegen::generate_error_register_code(&error_register_content)
            .expect("Error register code generation failed");

    let out_path = Path::new(&out_dir);
    fs::write(out_path.join("generated_errors.rs"), generated_code)
        .expect("Failed to write generated_errors.rs");
}
