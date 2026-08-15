use std::env;
use std::path::Path;

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set");
    let target = env::var("TARGET").unwrap_or_default();

    let manifest_path = Path::new(&manifest_dir);
    if let Some(crates_dir) = manifest_path.parent() {
        if let Some(workspace_root) = crates_dir.parent() {
            let app_manifest_path = workspace_root.join("app.manifest");
            if app_manifest_path.exists() {
                println!("cargo:rerun-if-changed={}", app_manifest_path.display());
                if target.contains("msvc") {
                    println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
                    println!(
                        "cargo:rustc-link-arg=/MANIFESTINPUT:{}",
                        app_manifest_path.display()
                    );
                }
            }
        }
    }
}
