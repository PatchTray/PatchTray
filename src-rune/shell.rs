//! PatchTray's native Windows shell: tray icon, close-to-tray, single instance, `--quit`
//! and start-with-Windows.
//!
//! Rune owns the window and the tray icon's message loop, so everything here goes through its
//! hooks; [`native`] adds what it has none for, or none that fits. Every method on
//! [`ShellHandle`] returns at once and may be called from any thread.
//!
//! One copy runs per Windows session. A later launch brings its window to the front and exits, or
//! waits to take over if that copy is closing: two copies would overwrite each other's settings.
//!
//! Older, Tauri-based versions (0.5.x) share this one's presets, license and start-with-Windows
//! entry, so the two must not run together, although this one keeps its own settings, in
//! `settings.rune.json`. [`launch`] waits for the user to exit the older one, and never closes it
//! itself.
//! An older version started later cannot be stopped from here. Holding its mutex would only make
//! it skip its own single-instance check, and answering in its place would mean posing as its
//! window. The user is told instead.

mod native;
pub mod startup;

pub use native::Com;

use std::ffi::OsString;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rune::{AppHandle, Tray, TrayError, TrayEvent, TrayIcon, TrayItem, TraySpec, Tx};

const APP_ID: &str = "io.patchtray.desktop";
const APP_NAME: &str = "PatchTray";
const AUTOSTART_ARG: &str = "--autostart";
const QUIT_ARG: &str = "--quit";
const QUIT_EVENT: &str = r"Local\io.patchtray.desktop.quit";
/// Prefix of the names that launches of this version find each other by.
const INSTANCE: &str = r"Local\io.patchtray.desktop";
/// A closing copy ends within 20 seconds; src-rune/app.rs sets that as Rune's exit deadline.
const CLOSING_PATIENCE: Duration = Duration::from_secs(30);
const STILL_CLOSING: &str = "PatchTray is still closing, so it cannot start again yet.\n\n\
    Wait a moment and try again. If that does not help, end PatchTray in Task Manager.";
const UNREACHABLE: &str = "PatchTray seems to be running already, but Windows does not let this \
    launch reach it. That happens when it was started as administrator.\n\n\
    Open it from its icon in the notification area. To start it normally, exit it there first.";

/// Held by older versions while they run, visible or in the tray: tauri-plugin-single-instance
/// names it after the app identifier. packaging/rune/installer.nsi looks for it too.
const LEGACY_MUTEX: &str = "io.patchtray.desktop-sim";
const LEGACY_POLL: Duration = Duration::from_secs(3);
const LEGACY_RUNNING: &str = "An older version of PatchTray is already running. Both versions use \
    the same presets, license and start-with-Windows entry, so only one can be open at a time.\n\n\
    To use this version:\n\
    1. Save any preset changes in the older version.\n\
    2. Right-click its icon in the notification area and choose exit. Closing its window may only \
    hide it.\n\
    3. Choose Retry.";
const LEGACY_STARTED: &str = "An older version of PatchTray was opened while this one is running. \
    Both use the same presets, license and start-with-Windows entry, and can overwrite each \
    other's changes.\n\n\
    Exit one of them from its icon in the notification area. This version's icon menu has \
    \"start audio\" and \"stop audio\"; the older one's does not.";

const ICON_PNG: &[u8] = include_bytes!("../src-tauri/icons/128x128.png");
/// Small-icon sizes from 100% to 400% scaling; Windows picks the closest one that is big enough.
const ICON_SIZES: [u32; 6] = [16, 20, 24, 32, 48, 64];

const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_LONGEST: Duration = Duration::from_secs(30);
const RETRY_ATTEMPTS: u32 = 10;

const MENU_SHOW: &str = "show";
const MENU_HIDE: &str = "hide";
const MENU_SETTINGS: &str = "settings";
const MENU_STOP_AUDIO: &str = "stop-audio";
const MENU_START_AUDIO: &str = "start-audio";
const MENU_EXIT: &str = "exit";

/// What this process should do, decided before anything else is initialized.
pub enum Launch {
    /// This is the running instance.
    Run(Instance),
    /// Another instance took over, an older version is running, or `--quit` was delivered: exit
    /// with this code now.
    Exit(i32),
}

/// The claim on being the one running instance. Hand it to [`Shell::start`].
pub struct Instance {
    claim: Option<native::Claim>,
    quit: Option<native::Event>,
    start_hidden: bool,
    headless: bool,
}

impl Instance {
    /// Windows started PatchTray at logon: run in the tray without showing the window.
    pub fn start_hidden(&self) -> bool {
        self.start_hidden
    }
}

/// Handles `--quit`, which only ever reaches this version, then claims the single instance and
/// waits for an older version to be gone. A second launch makes the first copy show its window,
/// unless Windows started it at logon. Headless Rune runs (inspection, screenshots) claim nothing
/// and read no settings. Call this from the main thread, which holds the claim until it ends.
pub fn launch() -> Launch {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if has_flag(&args, QUIT_ARG) {
        // The running copy may have to ask about unsaved changes.
        allow_foreground();
        return Launch::Exit(match native::signal(QUIT_EVENT) {
            // Nothing running is what the caller wanted.
            Ok(_) => 0,
            Err(error) => {
                eprintln!("shell: could not ask PatchTray to quit: {error}");
                1
            }
        });
    }
    let headless = rune::is_headless();
    let start_hidden = has_flag(&args, AUTOSTART_ARG);
    let mut quit = None;
    let mut claim = None;
    if !headless {
        // Before the claim, so no `--quit` falls between the two. An instance that starts while
        // another is quitting sees the same signal and quits too, which is what an installer needs.
        quit = native::Event::named(QUIT_EVENT)
            .map_err(|error| eprintln!("shell: --quit will not work: {error}"))
            .ok();
        let before_show = (!start_hidden).then_some(allow_foreground as fn());
        let claimed = native::claim(INSTANCE, before_show, quit.as_ref(), CLOSING_PATIENCE);
        let first = match claimed {
            Ok(native::Claimed::First(first)) => first,
            Ok(native::Claimed::Running | native::Claimed::Quit) => return Launch::Exit(0),
            Ok(native::Claimed::StillClosing) => {
                return refuse(STILL_CLOSING, start_hidden, quit.as_ref());
            }
            Err(error) => {
                eprintln!("shell: could not claim the single instance: {error}");
                return refuse(UNREACHABLE, start_hidden, quit.as_ref());
            }
        };
        // After the claim, so that launching again meanwhile does not ask a second time.
        let legacy = native::Rival::new(LEGACY_MUTEX);
        let ask = || native::ask_to_retry(LEGACY_RUNNING, quit.as_ref());
        if let Err(code) = wait_until_gone(|| legacy.is_running(), ask) {
            // A launch from here on waits for this process to end, then asks for itself.
            first.closing.set();
            return Launch::Exit(code);
        }
        claim = Some(first);
    }
    Launch::Run(Instance {
        claim,
        quit,
        start_hidden,
        headless,
    })
}

/// Starting next to another copy could damage its settings, so a launch that cannot claim the
/// instance ends. The user is told, unless they did not start it.
fn refuse(reason: &'static str, start_hidden: bool, quit: Option<&native::Event>) -> Launch {
    if !start_hidden {
        native::tell(reason, quit);
    }
    Launch::Exit(1)
}

/// Windows lets only the program the user just started come to the front. Passes that on to the
/// running copy, whose process is not known here.
fn allow_foreground() {
    rune::allow_foreground(None);
}

/// The main window, to own a file or folder dialog: it then opens in front of PatchTray and keeps
/// it from being used meanwhile. `None` while the window is hidden or minimized.
pub fn owner_hwnd() -> Option<isize> {
    native::main_window().map(|window| window.0 as isize)
}

/// Asks until the older version is gone. Fails with the exit code when the user gives up or
/// `--quit` arrives.
fn wait_until_gone(
    is_running: impl Fn() -> bool,
    ask: impl Fn() -> Option<bool>,
) -> Result<(), i32> {
    while is_running() {
        match ask() {
            Some(true) => {}
            Some(false) => return Err(1),
            None => return Err(0),
        }
    }
    Ok(())
}

fn has_flag(args: &[OsString], flag: &str) -> bool {
    args.iter().any(|arg| arg == flag)
}

/// Something the tray or `--quit` asks of the app's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellRequest {
    StopAudio,
    StartAudio,
    Exit,
    /// `--quit`: an installer waits for PatchTray to end. Answer with
    /// [`ShellHandle::exit_for_signal`], or keep running until it asks again.
    QuitSignal,
    /// The window is already on its way to the front.
    OpenSettings,
}

/// Owns the tray icon and the watcher thread. Dropping it removes both, so keep it until
/// `App::run` is done.
#[must_use = "dropping the shell removes the tray icon"]
pub struct Shell {
    inner: Arc<Inner>,
    watcher: Option<native::Watcher>,
}

impl Shell {
    /// Call before `App::run`. `on_request` runs on the UI thread with the app's state, including
    /// while there is no window.
    pub fn start<S: 'static>(
        instance: Instance,
        app: AppHandle<S>,
        close_to_tray: bool,
        on_request: fn(&mut S, ShellRequest, &mut Tx),
    ) -> Self {
        let port = RunePort { app, on_request };
        let (show, closing) = instance
            .claim
            .map(|claim| (claim.show, claim.closing))
            .unzip();
        let quit = instance.quit.map(|quit| &*Box::leak(Box::new(quit)));
        let inner = Arc::new(Inner::new(
            Box::new(port),
            closing,
            quit,
            close_to_tray,
            RETRY_FIRST,
        ));
        let mut watcher = None;
        if !instance.headless {
            inner.add_tray_icon(instance.start_hidden);
            let (asking, ending, showing) = (inner.clone(), inner.clone(), inner.clone());
            let watch = native::Watch {
                quit,
                on_quit: Box::new(move || asking.ask_to_quit()),
                on_session_end: Arc::new(move || ending.end_session()),
                show,
                on_show: Box::new(move || showing.show()),
                rival: native::Rival::new(LEGACY_MUTEX),
                on_rival: Box::new(|| native::notify(LEGACY_STARTED)),
                poll: LEGACY_POLL,
            };
            watcher = native::Watcher::start(watch)
                .map_err(|error| {
                    eprintln!("shell: --quit, logoff and later launches are not watched: {error}")
                })
                .ok();
        }
        Self { inner, watcher }
    }

    pub fn handle(&self) -> ShellHandle {
        ShellHandle(self.inner.clone())
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        // The app may have ended without `exit`.
        self.inner.stop_serving();
        self.inner.remove_tray_icon();
        self.watcher = None;
    }
}

/// The app's side of the shell.
#[derive(Clone)]
pub struct ShellHandle(Arc<Inner>);

impl ShellHandle {
    /// Reveal an upgrade notice on a background launch without taking focus.
    pub fn show_if_hidden(&self) {
        if !self.0.exiting.load(SeqCst) && !self.0.app.is_visible() {
            self.0.app.show_behind();
        }
    }

    /// Shows, restores and focuses the main window.
    pub fn show(&self) {
        self.0.show();
    }

    /// Hides the window whatever the close preference says. Without a tray icon to bring it back,
    /// it is minimized instead.
    pub fn hide_to_tray(&self) {
        self.0.hide_to_tray();
    }

    /// Quits PatchTray, through the app's normal teardown.
    pub fn exit(&self) {
        self.0.exit();
    }

    /// Windows is ending the session. PatchTray quits for that without asking, so its app has
    /// to keep what would be lost.
    pub fn session_ending(&self) -> bool {
        self.0.session_ending.load(SeqCst)
    }

    /// [`Self::exit`], as the answer to [`ShellRequest::QuitSignal`]. Copies that are started before
    /// this one is gone then quit too, instead of taking over and holding up the installer.
    pub fn exit_for_signal(&self) {
        self.0.exit_for_signal();
    }

    /// Closes the window the way the user prefers: to the tray, or by quitting. Call it after any
    /// unsaved-changes prompt.
    pub fn close(&self) {
        self.0.close();
    }

    pub fn set_close_to_tray(&self, close_to_tray: bool) {
        self.0.close_to_tray.store(close_to_tray, SeqCst);
    }

    /// Whether the tray menu offers "stop audio".
    pub fn set_audio_running(&self, running: bool) {
        self.0.audio_running.store(running, SeqCst);
    }

    /// Nobody can see the window: it is hidden or minimized, so meters need not animate.
    pub fn is_backgrounded(&self) -> bool {
        !self.0.on_screen()
    }
}

/// What the shell needs from the running app, without its state type.
trait AppPort: Send + Sync {
    /// Shows the window in front.
    fn open(&self);
    /// Shows the window without taking the focus from another app.
    fn show_behind(&self);
    fn hide(&self);
    fn minimize(&self);
    fn quit(&self);
    fn is_visible(&self) -> bool;
    fn is_minimized(&self) -> bool;
    fn request(&self, request: ShellRequest);
}

struct RunePort<S: 'static> {
    app: AppHandle<S>,
    on_request: fn(&mut S, ShellRequest, &mut Tx),
}

impl<S: 'static> AppPort for RunePort<S> {
    fn open(&self) {
        self.app.open();
    }
    fn show_behind(&self) {
        self.app.show();
    }
    fn hide(&self) {
        self.app.hide();
    }
    fn minimize(&self) {
        self.app.minimize();
    }
    fn quit(&self) {
        self.app.quit();
    }
    fn is_visible(&self) -> bool {
        self.app.is_visible()
    }
    fn is_minimized(&self) -> bool {
        self.app.is_minimized() == Some(true)
    }
    fn request(&self, request: ShellRequest) {
        let on_request = self.on_request;
        self.app
            .update(move |state, tx| on_request(state, request, tx));
    }
}

/// The notification icon.
trait Icon: Send {
    /// False while Windows has not accepted the icon, such as before Explorer is up.
    fn is_shown(&self) -> bool;
    /// Offers a refused icon to Windows again.
    fn retry(&self);
    fn set_menu(&self, items: Vec<TrayItem>);
}

impl Icon for Tray {
    fn is_shown(&self) -> bool {
        self.host_shown() != Some(false)
    }
    fn retry(&self) {
        // Any update of an icon Windows does not have yet makes Rune add it.
        self.set_tooltip(APP_NAME);
    }
    fn set_menu(&self, items: Vec<TrayItem>) {
        Tray::set_menu(self, items);
    }
}

#[derive(Default)]
struct Retry {
    running: bool,
    stopped: bool,
}

struct Inner {
    app: Box<dyn AppPort>,
    /// [`native::Claim::closing`].
    closing: Option<&'static native::Event>,
    /// [`native::Watch::quit`].
    quit: Option<&'static native::Event>,
    /// Dropping the icon joins its thread, whose callback takes this lock: take the icon out and
    /// release the lock first.
    icon: Mutex<Option<Box<dyn Icon>>>,
    /// Always locked before `icon`, never after it.
    retry: Mutex<Retry>,
    retry_stopped: Condvar,
    retry_first: Duration,
    close_to_tray: AtomicBool,
    audio_running: AtomicBool,
    exiting: AtomicBool,
    session_ending: AtomicBool,
}

impl Inner {
    fn new(
        app: Box<dyn AppPort>,
        closing: Option<&'static native::Event>,
        quit: Option<&'static native::Event>,
        close_to_tray: bool,
        retry_first: Duration,
    ) -> Self {
        Self {
            app,
            closing,
            quit,
            icon: Mutex::new(None),
            retry: Mutex::default(),
            retry_stopped: Condvar::new(),
            retry_first,
            close_to_tray: AtomicBool::new(close_to_tray),
            audio_running: AtomicBool::new(false),
            exiting: AtomicBool::new(false),
            session_ending: AtomicBool::new(false),
        }
    }

    fn show(&self) {
        if !self.exiting.load(SeqCst) {
            self.app.open();
        }
    }

    fn hide_to_tray(&self) {
        if self.exiting.load(SeqCst) {
            return;
        }
        if lock(&self.icon)
            .as_ref()
            .is_some_and(|icon| icon.is_shown())
        {
            self.app.hide();
        } else {
            self.app.minimize();
        }
    }

    fn close(&self) {
        if self.close_to_tray.load(SeqCst) {
            self.hide_to_tray();
        } else {
            self.exit();
        }
    }

    fn exit(&self) {
        if self.stop_serving() {
            self.app.quit();
        }
    }

    /// Rune can hear of it later than this window, so the reason goes ahead of the request.
    fn end_session(&self) {
        self.session_ending.store(true, SeqCst);
        self.exit();
    }

    /// `--quit` arrived. Only the app knows whether anything would be lost. Returns false if it is
    /// closing already.
    fn ask_to_quit(&self) -> bool {
        let serving = !self.exiting.load(SeqCst);
        if serving {
            self.app.request(ShellRequest::QuitSignal);
        }
        serving
    }

    fn exit_for_signal(&self) {
        let first = self.stop_serving();
        // Only now: the watcher took the signal for this copy back, and must find it closing.
        if let Some(quit) = self.quit {
            quit.set();
        }
        if first {
            self.app.quit();
        }
    }

    /// From now on the window stays closed, and later launches wait for this process to end.
    /// Returns false if that was so already.
    fn stop_serving(&self) -> bool {
        // In this order, a launch that `show` turns down always finds the event set.
        if let Some(closing) = self.closing {
            closing.set();
        }
        !self.exiting.swap(true, SeqCst)
    }

    fn on_screen(&self) -> bool {
        self.app.is_visible() && !self.app.is_minimized()
    }

    fn menu(&self) -> Vec<TrayItem> {
        vec![
            TrayItem::action(MENU_SHOW, "show main window"),
            TrayItem::action(MENU_HIDE, "hide to tray").enabled(self.app.is_visible()),
            TrayItem::Separator,
            TrayItem::action(MENU_SETTINGS, "settings"),
            TrayItem::action(MENU_START_AUDIO, "start audio")
                .enabled(!self.audio_running.load(SeqCst)),
            TrayItem::action(MENU_STOP_AUDIO, "stop audio")
                .enabled(self.audio_running.load(SeqCst)),
            TrayItem::Separator,
            TrayItem::action(MENU_EXIT, "exit"),
        ]
    }

    /// Runs on the icon's own thread.
    fn on_tray_event(self: &Arc<Self>, event: TrayEvent) {
        match event {
            // Never hides: Windows reports a double-click as two of these.
            TrayEvent::Activate { .. } => self.show(),
            TrayEvent::MenuOpened => {
                let menu = self.menu();
                if let Some(icon) = lock(&self.icon).as_ref() {
                    icon.set_menu(menu);
                }
            }
            TrayEvent::Menu(id) => match id.as_str() {
                MENU_SHOW => self.show(),
                MENU_HIDE => self.hide_to_tray(),
                MENU_SETTINGS => {
                    self.show();
                    self.app.request(ShellRequest::OpenSettings);
                }
                MENU_STOP_AUDIO => self.app.request(ShellRequest::StopAudio),
                MENU_START_AUDIO => self.app.request(ShellRequest::StartAudio),
                MENU_EXIT => self.app.request(ShellRequest::Exit),
                _ => {}
            },
            TrayEvent::HostChanged(false) => self.retry_icon(),
            _ => {}
        }
    }

    fn add_tray_icon(self: &Arc<Self>, start_hidden: bool) {
        let inner = self.clone();
        let created = tray_icon().and_then(|icon| {
            let spec = TraySpec::new(APP_ID, APP_NAME, icon)
                .tooltip(APP_NAME)
                .menu(self.menu());
            Tray::new(spec, move |event| inner.on_tray_event(event))
        });
        match created {
            Ok(tray) => self.set_icon(Box::new(tray)),
            Err(error) => {
                eprintln!("shell: no tray icon: {error}");
                if start_hidden {
                    // Otherwise nothing on screen would lead to the running app. The user did not
                    // ask for it just now, so it does not interrupt them.
                    self.app.show_behind();
                }
            }
        }
    }

    fn set_icon(self: &Arc<Self>, icon: Box<dyn Icon>) {
        let shown = icon.is_shown();
        *lock(&self.icon) = Some(icon);
        if !shown {
            self.retry_icon();
        }
    }

    fn remove_tray_icon(&self) {
        lock(&self.retry).stopped = true;
        self.retry_stopped.notify_all();
        let icon = lock(&self.icon).take();
        drop(icon);
    }

    /// Windows refuses icons while Explorer is busy, typically right after logon, and announces
    /// the taskbar only once. Offers the icon again until it is accepted.
    fn retry_icon(self: &Arc<Self>) {
        let mut retry = lock(&self.retry);
        if retry.running || retry.stopped {
            return;
        }
        let inner = self.clone();
        let spawned = std::thread::Builder::new()
            .name("patchtray-tray-retry".into())
            .spawn(move || inner.retry_until_shown());
        match spawned {
            Ok(_) => retry.running = true,
            Err(error) => eprintln!("shell: cannot retry the tray icon: {error}"),
        }
    }

    fn retry_until_shown(&self) {
        let mut delay = self.retry_first;
        let mut retry = lock(&self.retry);
        for _ in 0..RETRY_ATTEMPTS {
            retry = self
                .retry_stopped
                .wait_timeout_while(retry, delay, |retry| !retry.stopped)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            if retry.stopped {
                return;
            }
            match lock(&self.icon).as_ref() {
                Some(icon) if !icon.is_shown() => icon.retry(),
                // A refusal after this check finds `running` false and starts over.
                _ => {
                    retry.running = false;
                    return;
                }
            }
            delay = (delay * 2).min(RETRY_LONGEST);
        }
        retry.running = false;
        eprintln!("shell: Windows keeps refusing the tray icon; waiting for Explorer to restart");
    }
}

fn tray_icon() -> Result<TrayIcon, TrayError> {
    let mut icon = TrayIcon::from_png_resized(ICON_PNG, ICON_SIZES[0])?;
    for size in &ICON_SIZES[1..] {
        icon = icon.with_representation(TrayIcon::from_png_resized(ICON_PNG, *size)?);
    }
    Ok(icon)
}

/// Nothing behind these locks can be left half-changed by a panic.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A shell without a tray icon, a window or anything that another process could see.
#[cfg(test)]
pub mod fixture {
    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Call {
        Open,
        ShowBehind,
        Hide,
        Minimize,
        Quit,
        Request(ShellRequest),
    }

    /// Records what would have been asked of Rune.
    #[derive(Default)]
    pub struct FakeApp {
        calls: Mutex<Vec<Call>>,
        pub visible: AtomicBool,
        pub minimized: AtomicBool,
    }

    impl FakeApp {
        fn push(&self, call: Call) {
            lock(&self.calls).push(call);
        }
        /// The calls since the last time.
        pub fn calls(&self) -> Vec<Call> {
            std::mem::take(&mut lock(&self.calls))
        }
    }

    impl AppPort for Arc<FakeApp> {
        fn open(&self) {
            self.push(Call::Open);
        }
        fn show_behind(&self) {
            self.push(Call::ShowBehind);
        }
        fn hide(&self) {
            self.push(Call::Hide);
        }
        fn minimize(&self) {
            self.push(Call::Minimize);
        }
        fn quit(&self) {
            self.push(Call::Quit);
        }
        fn is_visible(&self) -> bool {
            self.visible.load(SeqCst)
        }
        fn is_minimized(&self) -> bool {
            self.minimized.load(SeqCst)
        }
        fn request(&self, request: ShellRequest) {
            self.push(Call::Request(request));
        }
    }

    pub(super) fn inner(app: &Arc<FakeApp>, close_to_tray: bool) -> Inner {
        let event = || Some(&*Box::leak(Box::new(native::Event::new().unwrap())));
        Inner::new(
            Box::new(app.clone()),
            event(),
            event(),
            close_to_tray,
            Duration::from_millis(1),
        )
    }

    /// For tests of the app. The window is hidden in the tray.
    pub fn hidden() -> (ShellHandle, Arc<FakeApp>) {
        let app = Arc::new(FakeApp::default());
        (ShellHandle(Arc::new(inner(&app, true))), app)
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::{Call, FakeApp};
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::time::Instant;

    /// Accepted by "Windows" once `refusals` retries have been used up.
    #[derive(Default)]
    struct FakeIcon {
        refusals: AtomicU32,
        retries: AtomicU32,
        menu: Mutex<Vec<TrayItem>>,
    }

    impl Icon for Arc<FakeIcon> {
        fn is_shown(&self) -> bool {
            self.retries.load(SeqCst) >= self.refusals.load(SeqCst)
        }
        fn retry(&self) {
            self.retries.fetch_add(1, SeqCst);
        }
        fn set_menu(&self, items: Vec<TrayItem>) {
            *lock(&self.menu) = items;
        }
    }

    struct Fixture {
        inner: Arc<Inner>,
        app: Arc<FakeApp>,
        icon: Arc<FakeIcon>,
    }

    /// A visible window; `refusals` is how often Windows turns the icon down.
    fn fixture(close_to_tray: bool, refusals: u32) -> Fixture {
        let app = Arc::new(FakeApp::default());
        app.visible.store(true, SeqCst);
        let icon = Arc::new(FakeIcon::default());
        icon.refusals.store(refusals, SeqCst);
        let inner = Arc::new(super::fixture::inner(&app, close_to_tray));
        Fixture { inner, app, icon }
    }

    impl Fixture {
        fn with_icon(self) -> Self {
            self.inner.set_icon(Box::new(self.icon.clone()));
            self
        }
        fn calls(&self) -> Vec<Call> {
            self.app.calls()
        }
        fn pick(&self, id: &str) {
            self.inner.on_tray_event(TrayEvent::Menu(id.into()));
        }
        fn click(&self) {
            self.inner
                .on_tray_event(TrayEvent::Activate { token: None });
        }
    }

    fn eventually(what: &str, condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn enabled(items: &[TrayItem], wanted: &str) -> bool {
        items
            .iter()
            .find_map(|item| match item {
                TrayItem::Action { id, enabled, .. } if id == wanted => Some(*enabled),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no {wanted} item"))
    }

    #[test]
    fn close_hides_or_quits_by_preference() {
        let shell = fixture(true, 0).with_icon();
        let handle = ShellHandle(shell.inner.clone());
        handle.close();
        assert_eq!(shell.calls(), [Call::Hide]);
        handle.set_close_to_tray(false);
        handle.close();
        assert_eq!(shell.calls(), [Call::Quit]);
    }

    #[test]
    fn hiding_ignores_the_close_preference() {
        let shell = fixture(false, 0).with_icon();
        shell.inner.hide_to_tray();
        assert_eq!(shell.calls(), [Call::Hide]);
    }

    #[test]
    fn without_a_visible_icon_the_window_stays_on_the_taskbar() {
        let shell = fixture(true, 0);
        shell.inner.close();
        assert_eq!(shell.calls(), [Call::Minimize]);
        let shell = fixture(true, u32::MAX).with_icon();
        shell.inner.close();
        assert_eq!(shell.calls(), [Call::Minimize]);
        shell.inner.remove_tray_icon();
    }

    #[test]
    fn clicks_only_ever_show_the_window() {
        let shell = fixture(true, 0).with_icon();
        // A double-click on the icon of a hidden window: it is on screen by the second click.
        shell.app.visible.store(false, SeqCst);
        shell.click();
        shell.app.visible.store(true, SeqCst);
        shell.click();
        shell.app.minimized.store(true, SeqCst);
        shell.click();
        assert_eq!(shell.calls(), [Call::Open, Call::Open, Call::Open]);
    }

    #[test]
    fn later_launches_wait_as_soon_as_the_app_exits() {
        let closing = |shell: &Fixture| shell.inner.closing.unwrap().is_set();
        let shell = fixture(true, 0).with_icon();
        shell.inner.close();
        assert!(!closing(&shell), "hiding is not closing");
        shell.inner.exit();
        assert!(closing(&shell));
        assert_eq!(shell.calls(), [Call::Hide, Call::Quit]);

        // The app ended by itself: nothing is left to quit.
        let shell = fixture(true, 0);
        let inner = shell.inner.clone();
        drop(Shell {
            inner,
            watcher: None,
        });
        assert!(closing(&shell));
        shell.inner.show();
        shell.inner.exit();
        assert_eq!(shell.calls(), []);
    }

    #[test]
    fn a_quit_signal_asks_the_app_every_time_until_it_exits() {
        let shell = fixture(true, 0).with_icon();
        let quit = shell.inner.quit.unwrap();
        let ask = Call::Request(ShellRequest::QuitSignal);
        for _ in 0..2 {
            assert!(shell.inner.ask_to_quit());
            assert_eq!(shell.calls(), [ask]);
        }
        // Not answered, or refused: it still serves launches.
        assert!(!shell.inner.closing.unwrap().is_set() && !quit.is_set());
        shell.inner.show();
        assert_eq!(shell.calls(), [Call::Open]);

        ShellHandle(shell.inner.clone()).exit_for_signal();
        assert!(shell.inner.closing.unwrap().is_set() && quit.is_set());
        assert!(!shell.inner.ask_to_quit());
        shell.inner.exit_for_signal();
        assert_eq!(shell.calls(), [Call::Quit]);
    }

    #[test]
    fn only_a_quit_signal_turns_waiting_launches_away() {
        // Also the end of the session, which never asks anybody.
        let shell = fixture(true, 0);
        assert!(!ShellHandle(shell.inner.clone()).session_ending());
        shell.inner.end_session();
        assert!(ShellHandle(shell.inner.clone()).session_ending());
        assert!(!shell.inner.quit.unwrap().is_set());
        assert_eq!(shell.calls(), [Call::Quit]);
        // The answer can come after the user has quit from the tray.
        shell.inner.exit_for_signal();
        assert!(shell.inner.quit.unwrap().is_set());
        assert_eq!(shell.calls(), []);
    }

    #[test]
    fn menu_items_do_what_they_say() {
        let shell = fixture(true, 0).with_icon();
        for (id, calls) in [
            (MENU_SHOW, vec![Call::Open]),
            (MENU_HIDE, vec![Call::Hide]),
            (
                MENU_SETTINGS,
                vec![Call::Open, Call::Request(ShellRequest::OpenSettings)],
            ),
            (
                MENU_STOP_AUDIO,
                vec![Call::Request(ShellRequest::StopAudio)],
            ),
            ("unknown", vec![]),
            (
                MENU_START_AUDIO,
                vec![Call::Request(ShellRequest::StartAudio)],
            ),
            (MENU_EXIT, vec![Call::Request(ShellRequest::Exit)]),
        ] {
            shell.pick(id);
            assert_eq!(shell.calls(), calls, "{id}");
        }
    }

    #[test]
    fn menu_is_refreshed_as_it_opens() {
        let shell = fixture(true, 0).with_icon();
        let handle = ShellHandle(shell.inner.clone());
        shell.inner.on_tray_event(TrayEvent::MenuOpened);
        assert!(enabled(&lock(&shell.icon.menu), MENU_HIDE));
        assert!(!enabled(&lock(&shell.icon.menu), MENU_STOP_AUDIO));
        assert!(enabled(&lock(&shell.icon.menu), MENU_START_AUDIO));
        handle.set_audio_running(true);
        shell.app.visible.store(false, SeqCst);
        shell.inner.on_tray_event(TrayEvent::MenuOpened);
        assert!(!enabled(&lock(&shell.icon.menu), MENU_HIDE));
        assert!(enabled(&lock(&shell.icon.menu), MENU_STOP_AUDIO));
        assert!(!enabled(&lock(&shell.icon.menu), MENU_START_AUDIO));
    }

    #[test]
    fn nothing_reopens_the_window_while_quitting() {
        let shell = fixture(true, 0).with_icon();
        shell.inner.exit();
        shell.inner.exit();
        shell.click();
        shell.pick(MENU_SHOW);
        shell.inner.close();
        assert_eq!(shell.calls(), [Call::Quit]);
    }

    #[test]
    fn backgrounded_means_hidden_or_minimized() {
        let shell = fixture(true, 0);
        let handle = ShellHandle(shell.inner.clone());
        assert!(!handle.is_backgrounded());
        shell.app.minimized.store(true, SeqCst);
        assert!(handle.is_backgrounded());
        shell.app.minimized.store(false, SeqCst);
        shell.app.visible.store(false, SeqCst);
        assert!(handle.is_backgrounded());
    }

    #[test]
    fn a_refused_icon_is_retried_until_accepted_each_time() {
        let shell = fixture(true, 3).with_icon();
        eventually("first acceptance", || {
            shell.icon.is_shown() && !lock(&shell.inner.retry).running
        });
        assert_eq!(shell.icon.retries.load(SeqCst), 3);
        // Explorer restarted and refused it again.
        shell.icon.refusals.store(5, SeqCst);
        shell.inner.on_tray_event(TrayEvent::HostChanged(false));
        eventually("second acceptance", || shell.icon.is_shown());
        assert_eq!(shell.icon.retries.load(SeqCst), 5);
    }

    #[test]
    fn removing_the_icon_stops_the_retries() {
        let mut shell = fixture(true, u32::MAX);
        Arc::get_mut(&mut shell.inner).unwrap().retry_first = Duration::from_secs(60);
        let shell = shell.with_icon();
        shell.inner.remove_tray_icon();
        // The retry thread lets go of the shell instead of sleeping out its delay.
        eventually("retry thread exit", || Arc::strong_count(&shell.inner) == 1);
        shell.inner.on_tray_event(TrayEvent::HostChanged(false));
        assert_eq!(Arc::strong_count(&shell.inner), 1);
        assert_eq!(shell.icon.retries.load(SeqCst), 0);
    }

    /// The older version exits after `retries` retries; the user then answers `last`.
    fn wait_for_legacy(retries: usize, last: Option<bool>) -> (Result<(), i32>, usize) {
        let asked = std::cell::Cell::new(0);
        let result = wait_until_gone(
            || asked.get() < retries || last != Some(true),
            || {
                asked.set(asked.get() + 1);
                if asked.get() > retries {
                    last
                } else {
                    Some(true)
                }
            },
        );
        (result, asked.get())
    }

    #[test]
    fn launch_waits_for_the_older_version_to_exit() {
        assert_eq!(wait_for_legacy(0, Some(true)), (Ok(()), 0), "not running");
        assert_eq!(wait_for_legacy(3, Some(true)), (Ok(()), 3));
        assert_eq!(wait_for_legacy(2, Some(false)), (Err(1), 3), "cancelled");
        assert_eq!(wait_for_legacy(0, None), (Err(0), 1), "--quit");
    }

    #[test]
    fn legacy_mutex_is_named_after_the_shared_identifier() {
        assert_eq!(LEGACY_MUTEX, format!("{APP_ID}-sim"));
        let config = include_str!("../src-tauri/tauri.conf.json");
        assert!(config.contains(&format!("\"identifier\": \"{APP_ID}\"")));
        let installer = include_str!("../packaging/rune/installer.nsi");
        assert!(installer.contains(&format!("!define APP_ID \"{APP_ID}\"")));
        assert!(installer.contains("!define LEGACY_MUTEX \"${APP_ID}-sim\""));
        assert_eq!(QUIT_EVENT, format!("{INSTANCE}.quit"));
        assert_eq!(INSTANCE, format!(r"Local\{APP_ID}"));
    }

    #[test]
    fn flags_are_found_anywhere_but_only_exactly() {
        let args = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
        assert!(has_flag(&args(&["--quit"]), QUIT_ARG));
        assert!(has_flag(&args(&["--autostart", "--quit"]), QUIT_ARG));
        assert!(!has_flag(&args(&["--quit-now", "quit"]), QUIT_ARG));
        assert!(!has_flag(&[], AUTOSTART_ARG));
    }

    #[test]
    fn the_bundled_icon_decodes_at_every_size() {
        tray_icon().unwrap();
    }
}
