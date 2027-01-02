use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn install_panic_hook(crash_dir: PathBuf) {
    let _ = fs::create_dir_all(&crash_dir);
    std::panic::set_hook(Box::new(move |panic_info| {
        let _ = fs::create_dir_all(&crash_dir);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_default();
        let path = crash_dir.join(format!("panic_{ts}.txt"));
        if let Ok(mut file) = fs::File::create(path) {
            let location = panic_info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown".into());
            let payload = panic_info
                .payload()
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| panic_info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-string panic payload".into());
            let backtrace = std::backtrace::Backtrace::force_capture();
            let _ = writeln!(file, "PatchTray Rust panic");
            let _ = writeln!(file, "location: {location}");
            let _ = writeln!(file, "message: {payload}");
            let _ = writeln!(file, "\nBacktrace:\n{backtrace}");
        }
    }));
}
