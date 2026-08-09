fn main() {
    // The same executable is both the contained supervisor and its private
    // sacrificial child, exactly like the production PatchTray binary.
    if let Some(exit_code) = patchtray_lib::maybe_run_plugin_probe_child() {
        std::process::exit(exit_code);
    }
    std::process::exit(patchtray_lib::run_plugin_probe_diagnostic(
        std::env::args_os().skip(1),
    ));
}
