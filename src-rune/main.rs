#![cfg_attr(
    all(not(debug_assertions), not(feature = "inspection")),
    windows_subsystem = "windows"
)]

mod app;
mod devices;
mod editor;
mod engine;
mod file_dialog;
mod graph;
mod insert_advice;
mod levels;
mod library;
mod mapping;
mod pages;
mod parameters;
mod placement;
mod remap;
#[cfg(feature = "inspection")]
mod scenes;
mod shell;
mod shortcuts;
mod storage;
mod ui;
mod updates;
#[cfg(all(windows, feature = "inspection"))]
mod window_probe;

// Keep the mature, tested native host contracts in one place. These are
// Rust sources shared with the previous shell, with no WebView dependency.
#[path = "../src-tauri/src/audio_config.rs"]
pub mod audio_config;
#[path = "../src-tauri/src/bridge.rs"]
pub mod bridge;
#[path = "../src-core/controls.rs"]
pub mod controls;
pub mod event_pump;
#[path = "../src-tauri/src/graph_policy.rs"]
pub mod graph_policy;
#[path = "../src-tauri/src/license_manager.rs"]
pub mod license_manager;
#[path = "../src-tauri/src/midi_control.rs"]
pub mod midi_control;
#[path = "../src-tauri/src/plugin_probe.rs"]
pub mod plugin_probe;
#[path = "../src-tauri/src/preset_policy.rs"]
pub mod preset_policy;
#[path = "../src-tauri/src/presets.rs"]
pub mod presets;
#[path = "../src-tauri/src/settings.rs"]
pub mod settings;
#[path = "../src-tauri/src/state.rs"]
pub mod state;
#[path = "../src-tauri/src/utils.rs"]
mod utils;
#[path = "../src-tauri/src/voicemeeter_remote.rs"]
pub mod voicemeeter_remote;
#[path = "../src-tauri/src/windows_audio_policy.rs"]
mod windows_audio_policy;

mod runtime {
    use std::sync::OnceLock;
    pub use tokio::task::spawn_blocking;

    // Only control-plane work uses this pool. JUCE owns every audio callback
    // and its message thread. No UI handler waits for a plug-in or a driver.
    pub fn pool() -> &'static tokio::runtime::Runtime {
        static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
        RUNTIME.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .max_blocking_threads(8)
                .thread_name("patchtray-control")
                .enable_all()
                .build()
                .expect("create PatchTray worker runtime")
        })
    }

    #[cfg(test)]
    pub fn block_on<F: std::future::Future>(task: F) -> F::Output {
        pool().block_on(task)
    }
}

/// Geist and Geist Mono, the design system's typefaces. They travel inside the
/// executable, so the text never depends on what is installed. One variable
/// file holds every weight of a face. Rune reads the bytes where they are.
pub(crate) fn register_fonts() {
    static FONTS: std::sync::Once = std::sync::Once::new();
    FONTS.call_once(|| {
        for font in [
            include_bytes!("../assets/fonts/Geist-Variable.ttf").as_slice(),
            include_bytes!("../assets/fonts/GeistMono-Variable.ttf"),
        ] {
            let names = rune::text::add_static_font(font);
            debug_assert!(!names.is_empty(), "Rune cannot read a bundled font");
        }
    });
}

fn main() {
    // A probe child never opens UI, touches user state or claims the tray.
    if let Some(code) = plugin_probe::maybe_run_child(std::env::args_os().skip(1)) {
        std::process::exit(code);
    }
    if cfg!(feature = "session-fixture") {
        eprintln!("This test build uses a simulated audio device. Rebuild without session-fixture to launch PatchTray.");
        std::process::exit(2);
    }
    // Before any text is laid out, in the window and in every headless mode.
    register_fonts();
    #[cfg(all(windows, feature = "inspection"))]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--inspect-window")) {
        std::process::exit(window_probe::run(std::env::args_os().skip(2)));
    }
    #[cfg(feature = "inspection")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--benchmark-ui")) {
        scenes::measure();
        return;
    }
    #[cfg(feature = "plugin-probe-diagnostic")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--probe-plugin")) {
        std::process::exit(plugin_probe::run_diagnostic_cli(
            std::env::args_os().skip(2),
        ));
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--check-engine")) {
        if let Err(error) = engine::check() {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    app::run();
}

#[cfg(test)]
mod tests {
    use rune::{row, text, text::advance, App, AppSpec, Env, Family, TextStyle};

    /// A name that Rune cannot find silently falls back to another font, and
    /// the status strip plans its width by the column of this one.
    #[test]
    fn text_is_set_in_the_bundled_fonts() {
        crate::register_fonts();
        let of = |name, text: &str| {
            advance(text, TextStyle::new(100., 450.).family(Family::Named(name)))
        };
        for text in ["iiii", "MMMM", "[──]", "→·×—"] {
            let width = of("Geist Mono", text);
            assert!((width - 240.).abs() < 0.5, "{text} is {width} wide");
        }
        let (sans, missing) = (of("Geist", "PatchTray"), of("No such font", "PatchTray"));
        assert!((sans - missing).abs() > 1., "Geist fell back to {missing}");
        // The same faces behind Rune's own two slots, which its tooltips use.
        let size = (900., 200.);
        let view = |_: &(), _: &mut rune::Cx<()>| {
            row().child(
                text("iiii")
                    .key("slot")
                    .font(TextStyle::new(100., 450.).mono()),
            )
        };
        let app = App::new(AppSpec {
            families: ("Geist", "Geist Mono"),
            ..AppSpec::new("Fonts", size, || (), view)
        });
        let mut rt = app.headless_runtime(size, Env::new(true, 1.));
        rt.frame(0.);
        let slot = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("slot"));
        let width = slot.expect("the text").rect[2];
        assert!((width - 240.).abs() < 0.5, "the mono slot is {width} wide");
    }
}
