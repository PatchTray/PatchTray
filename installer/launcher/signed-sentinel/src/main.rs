#![windows_subsystem = "windows"]

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

use patchtray_installer_signed_sentinel::{
    format_report, parse_challenge_bytes, read_bounded_challenge_bytes,
};

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn SetEvent(hEvent: *mut core::ffi::c_void) -> i32;
}

fn execute_sentinel() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Strictly verify that zero additional CLI arguments were supplied (argv0 only)
    if std::env::args_os().count() != 1 {
        return Err("Sentinel accepts exactly zero additional CLI arguments".into());
    }

    // 2. Obtain current working directory
    let cwd = std::env::current_dir()?;
    let challenge_path = cwd.join("challenge.txt");

    // 3. Read bounded challenge.txt (never allocating or consuming past limit + 1)
    let challenge_file = File::open(&challenge_path)?;
    let challenge_bytes = read_bounded_challenge_bytes(challenge_file)?;
    let challenge = parse_challenge_bytes(&challenge_bytes)?;

    // 4. Test handle noninheritance via SetEvent
    #[cfg(windows)]
    let set_event_succeeded = unsafe {
        if challenge.handle == 0 {
            false
        } else {
            SetEvent(challenge.handle as usize as *mut core::ffi::c_void) != 0
        }
    };
    #[cfg(not(windows))]
    let set_event_succeeded = false;

    // 5. Capture environment and execution context safely
    let argv0 = std::env::args_os()
        .next()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cwd_str = cwd.to_string_lossy().into_owned();

    let vars: BTreeMap<String, String> = std::env::vars().collect();
    let mut env_keys: Vec<String> = vars.keys().map(|k| k.to_ascii_uppercase()).collect();
    env_keys.sort();
    env_keys.dedup();

    let path_val = vars
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        .map(|(_, v)| v.as_str())
        .unwrap_or("");
    let custom_var_present = vars
        .keys()
        .any(|k| k.eq_ignore_ascii_case("CUSTOM_TEST_VAR"));
    let profiler_present = vars
        .keys()
        .any(|k| k.eq_ignore_ascii_case("COR_ENABLE_PROFILING"));

    // 6. Deterministically format report
    let report_content = format_report(
        &argv0,
        &cwd_str,
        path_val,
        custom_var_present,
        profiler_present,
        set_event_succeeded,
        &challenge.nonce,
        &env_keys,
    );

    // 7. Atomically write report.txt in cwd
    let temp_report_path = cwd.join(format!("report.txt.tmp.{}", std::process::id()));
    let final_report_path = cwd.join("report.txt");

    write_file_atomic(
        &temp_report_path,
        &final_report_path,
        report_content.as_bytes(),
    )?;

    Ok(())
}

fn write_file_atomic(temp_path: &Path, final_path: &Path, content: &[u8]) -> std::io::Result<()> {
    {
        let mut file = File::create(temp_path)?;
        file.write_all(content)?;
        file.sync_all()?;
    }
    if let Err(e) = std::fs::rename(temp_path, final_path) {
        let _ = std::fs::remove_file(temp_path);
        return Err(e);
    }
    Ok(())
}

fn main() {
    match execute_sentinel() {
        Ok(()) => std::process::exit(0),
        Err(_) => std::process::exit(1),
    }
}
