//! The Win32 signals PatchTray handles itself: launches while it already runs, the installer's
//! quit event, `WM_ENDSESSION`, and an older version of PatchTray running at the same time.
//!
//! `rune::single_instance` does not fit an app that starts hidden and takes a while to close. It
//! drops a launch that arrives before the event loop runs, so the window stays hidden; it starts
//! the app again after an exit when it thinks a launch went unanswered; and it lets a second copy
//! run beside one that needs more than ten seconds to close.

use std::cell::RefCell;
use std::io;
use std::marker::PhantomData;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{w, HRESULT, HSTRING};
use windows::Win32::Foundation::{
    CloseHandle, BOOL, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, HANDLE, HWND, LPARAM, LRESULT,
    WAIT_ABANDONED_0, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcessId, OpenEventW, OpenMutexW, ResetEvent, SetEvent,
    WaitForMultipleObjects, WaitForSingleObject, EVENT_MODIFY_STATE, INFINITE,
    SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, GetClassNameW,
    GetWindow, GetWindowLongW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, MessageBoxW,
    MsgWaitForMultipleObjectsEx, PeekMessageW, RegisterClassW, GWL_EXSTYLE, GW_OWNER, IDRETRY,
    MB_ICONWARNING, MB_OK, MB_RETRYCANCEL, MB_SETFOREGROUND, MB_TOPMOST, MESSAGEBOX_RESULT,
    MESSAGEBOX_STYLE, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT, WM_ENDSESSION,
    WM_QUERYENDSESSION, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};

/// Windows calls an app hung after five seconds without an answer; answer just before that.
const SESSION_END_GRACE: Duration = Duration::from_secs(4);
/// How often a launch asks a closing copy again. Another launch may have taken over from it.
const CLOSING_POLL: Duration = Duration::from_millis(100);
/// The class Rune gives its windows. Plugin editors and the shell's own window have others.
const MAIN_WINDOW_CLASS: &str = "RuneWindow";

/// A Win32 event.
pub(super) struct Event(HANDLE);

// SAFETY: an event handle may be signalled and waited on from any thread, and is closed once.
unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Event {
    /// An unnamed manual-reset event.
    pub(super) fn new() -> io::Result<Self> {
        // SAFETY: creates an unnamed, unsignalled event owned by the returned value.
        Ok(Self(unsafe { CreateEventW(None, true, false, None) }?))
    }

    /// Creates or opens the session-wide event `name`. Manual reset, so one signal reaches every
    /// instance and survives until a starting instance is ready to look at it.
    pub(super) fn named(name: &str) -> io::Result<Self> {
        // SAFETY: the name outlives the call; the handle is owned by the returned value.
        Ok(Self(unsafe {
            CreateEventW(None, true, false, &HSTRING::from(name))
        }?))
    }

    /// The same, but auto reset: any number of signals wake one wait, now or whenever it starts.
    fn named_auto_reset(name: &str) -> io::Result<Self> {
        // SAFETY: as above.
        Ok(Self(unsafe {
            CreateEventW(None, false, false, &HSTRING::from(name))
        }?))
    }

    pub(super) fn set(&self) {
        // SAFETY: the handle stays open until `drop`.
        if let Err(error) = unsafe { SetEvent(self.0) } {
            eprintln!("shell: SetEvent failed: {error}");
        }
    }

    fn reset(&self) {
        // SAFETY: the handle stays open until `drop`.
        if let Err(error) = unsafe { ResetEvent(self.0) } {
            eprintln!("shell: ResetEvent failed: {error}");
        }
    }

    /// Only for manual-reset events: looking at an auto-reset one uses its signal up.
    pub(super) fn is_set(&self) -> bool {
        self.wait(Duration::ZERO)
    }

    fn wait(&self, timeout: Duration) -> bool {
        // SAFETY: the handle stays open until `drop`.
        unsafe { WaitForSingleObject(self.0, timeout.as_millis() as u32) == WAIT_OBJECT_0 }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: opened by the constructor, closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Signals the event `name`. `Ok(false)` when no instance holds it.
pub(super) fn signal(name: &str) -> io::Result<bool> {
    // SAFETY: the name outlives the call; `Event` closes the handle.
    match unsafe { OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(name)) } {
        Ok(handle) => {
            let event = Event(handle);
            // SAFETY: the handle was just opened with the right to signal it.
            unsafe { SetEvent(event.0) }?;
            Ok(true)
        }
        Err(error) if error.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// How later launches reach the running copy.
pub(super) struct Claim {
    /// A later launch wants to see the window. The signal waits for the [`Watcher`] to start.
    pub(super) show: Event,
    /// Set when this copy stops serving launches: later ones then wait until it is gone. It must
    /// be set before the copy turns the first one down. Never closed, because the signal goes with
    /// its last handle and has to hold for as long as the process does.
    pub(super) closing: &'static Event,
}

pub(super) enum Claimed {
    /// This process is the running copy until it ends.
    First(Claim),
    /// Another copy runs, and shows its window if this launch asked for that.
    Running,
    /// `quit` was signalled.
    Quit,
    /// Another copy is still closing after all of `patience`.
    StillClosing,
}

/// Makes this process the one running copy, or hands the launch to the copy that is. While that
/// one is closing, waits to take over from it.
///
/// `before_show` runs before the other copy is asked to show itself; without it that copy is left
/// alone. Fails when Windows denies access, which means that the other copy has more rights.
///
/// The claim is a mutex owned by the calling thread, so call this from the main thread. It is
/// never given back: Windows does that once the process ends, however it ends, and only then can
/// nothing of it write settings any more. Child processes do not inherit it.
pub(super) fn claim(
    name: &str,
    before_show: Option<fn()>,
    quit: Option<&Event>,
    patience: Duration,
) -> io::Result<Claimed> {
    let show = Event::named_auto_reset(&format!("{name}.show"))?;
    let closing = Event::named(&format!("{name}.closing"))?;
    // SAFETY: the name outlives the call, and the new handle has no other owner.
    let mutex = unsafe {
        let mutex = CreateMutexW(None, false, &HSTRING::from(format!("{name}.running")))?;
        OwnedHandle::from_raw_handle(mutex.0)
    };
    // The mutex comes last: Windows reports the first one that is ready, and `quit` wins.
    let handles: Vec<HANDLE> = quit
        .map(|event| event.0)
        .into_iter()
        .chain([HANDLE(mutex.as_raw_handle())])
        .collect();
    let last = handles.len() as u32 - 1;
    let deadline = Instant::now() + patience;
    let mut wait = Duration::ZERO;
    loop {
        // SAFETY: every handle outlives the wait.
        let woke = unsafe { WaitForMultipleObjects(&handles, false, wait.as_millis() as u32) };
        if woke == WAIT_FAILED {
            return Err(io::Error::last_os_error());
        }
        // Abandoned is the usual way to get it: the last copy ended.
        if woke.0 == WAIT_OBJECT_0.0 + last || woke.0 == WAIT_ABANDONED_0.0 + last {
            std::mem::forget(mutex);
            closing.reset();
            return Ok(Claimed::First(Claim {
                show,
                closing: Box::leak(Box::new(closing)),
            }));
        }
        if woke != WAIT_TIMEOUT {
            return Ok(Claimed::Quit);
        }
        if let Some(before_show) = before_show {
            before_show();
            show.set();
        }
        // Looked at after asking: if it is not set yet, the other copy was still serving launches.
        if !closing.is_set() {
            return Ok(Claimed::Running);
        }
        if Instant::now() >= deadline {
            return Ok(Claimed::StillClosing);
        }
        wait = CLOSING_POLL;
    }
}

/// Another program that holds the mutex `name` while it runs.
pub(super) struct Rival {
    name: HSTRING,
    was_running: bool,
}

impl Rival {
    pub(super) fn new(name: &str) -> Self {
        Self {
            name: HSTRING::from(name),
            was_running: false,
        }
    }

    /// Only looks: the mutex is neither created nor acquired, so its owner cannot notice.
    pub(super) fn is_running(&self) -> bool {
        // SAFETY: the name outlives the call.
        match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &self.name) } {
            Ok(handle) => {
                // SAFETY: just opened, closed once.
                let _ = unsafe { CloseHandle(handle) };
                true
            }
            // It exists, but belongs to a process with more rights.
            Err(error) => error.code() == HRESULT::from_win32(ERROR_ACCESS_DENIED.0),
        }
    }

    /// Whether it was started since the last call.
    fn appeared(&mut self) -> bool {
        let running = self.is_running();
        !std::mem::replace(&mut self.was_running, running) && running
    }
}

/// Asks the user to retry or cancel. `None` when `quit` was signalled first; the question is then
/// still on screen, and goes with the process.
pub(super) fn ask_to_retry(text: &'static str, quit: Option<&Event>) -> Option<bool> {
    unless_quit(quit, move || {
        message_box(text, MB_RETRYCANCEL | MB_ICONWARNING) == IDRETRY
    })
}

/// Shows a message until the user has read it or `quit` is signalled.
pub(super) fn tell(text: &'static str, quit: Option<&Event>) {
    unless_quit(quit, move || message_box(text, MB_OK | MB_ICONWARNING));
}

/// Shows a message without waiting for the user to read it.
pub(super) fn notify(text: &'static str) {
    std::thread::spawn(move || message_box(text, MB_OK | MB_ICONWARNING));
}

fn message_box(text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    // SAFETY: both strings outlive the call, which has no owner window.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(super::APP_NAME),
            style | MB_SETFOREGROUND | MB_TOPMOST,
        )
    }
}

/// Runs `ask` on a thread of its own and returns its answer, or `None` once `quit` is signalled.
fn unless_quit<T: Send + 'static>(
    quit: Option<&Event>,
    ask: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let thread = std::thread::spawn(ask);
    let handles: Vec<HANDLE> = std::iter::once(HANDLE(thread.as_raw_handle()))
        .chain(quit.map(|event| event.0))
        .collect();
    // SAFETY: the thread's handle and the event outlive the wait.
    let woke = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
    if woke.0 == WAIT_OBJECT_0.0 + 1 {
        return None;
    }
    thread.join().ok()
}

struct SessionContext {
    on_end: Arc<dyn Fn() + Send + Sync>,
    finished: Arc<Event>,
    grace: Duration,
}

thread_local! {
    /// What the watcher thread's window needs; that thread owns both.
    static SESSION: RefCell<Option<SessionContext>> = const { RefCell::new(None) };
}

/// What a [`Watcher`] looks out for. The callbacks run on its thread and must not wait.
pub(super) struct Watch {
    /// Never closed, like [`Claim::closing`]: once this copy is closing, the signal has to hold for
    /// launches that wait for it.
    pub(super) quit: Option<&'static Event>,
    /// `quit` was signalled. Returns whether this copy still runs normally. It may then refuse to
    /// quit, so the next signal has to reach it as well.
    pub(super) on_quit: Box<dyn Fn() -> bool + Send>,
    /// The session ends, and nothing can hold that up for long.
    pub(super) on_session_end: Arc<dyn Fn() + Send + Sync>,
    /// [`Claim::show`].
    pub(super) show: Option<Event>,
    /// `show` was signalled, before or after the watcher started.
    pub(super) on_show: Box<dyn Fn() + Send>,
    pub(super) rival: Rival,
    /// The rival was started, however often that happens.
    pub(super) on_rival: Box<dyn Fn() + Send>,
    /// How often to look for the rival: Windows does not announce new mutexes.
    pub(super) poll: Duration,
}

/// The thread that looks out for those things and holds the window Windows tells about a logoff.
pub(super) struct Watcher {
    stop: Arc<Event>,
    finished: Arc<Event>,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    pub(super) fn start(watch: Watch) -> io::Result<Self> {
        let stop = Arc::new(Event::new()?);
        let finished = Arc::new(Event::new()?);
        let thread = {
            let (stop, finished) = (stop.clone(), finished.clone());
            std::thread::Builder::new()
                .name("patchtray-shell".into())
                .spawn(move || watch.run(&stop, finished))?
        };
        Ok(Self {
            stop,
            finished,
            thread: Some(thread),
        })
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // Release a window procedure holding up the logoff before joining its thread.
        self.finished.set();
        self.stop.set();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Clone, Copy)]
enum Signal {
    Stop,
    Quit,
    Show,
}

impl Watch {
    fn run(mut self, stop: &Event, finished: Arc<Event>) {
        SESSION.set(Some(SessionContext {
            on_end: self.on_session_end.clone(),
            finished,
            grace: SESSION_END_GRACE,
        }));
        let window = create_session_window()
            .map_err(|error| {
                eprintln!("shell: no session window, logoff teardown is best effort: {error}")
            })
            .ok();
        let poll = self.poll.as_millis() as u32;
        loop {
            let (handles, signals): (Vec<HANDLE>, Vec<Signal>) = [
                (Some(stop), Signal::Stop),
                (self.quit, Signal::Quit),
                (self.show.as_ref(), Signal::Show),
            ]
            .into_iter()
            .filter_map(|(event, signal)| Some((event?.0, signal)))
            .unzip();
            // SAFETY: every handle outlives the wait.
            let woke = unsafe {
                MsgWaitForMultipleObjectsEx(Some(&handles), poll, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
            };
            if woke == WAIT_FAILED {
                eprintln!("shell: watcher wait failed: {}", io::Error::last_os_error());
                break;
            }
            if woke == WAIT_TIMEOUT {
                if self.rival.appeared() {
                    (self.on_rival)();
                }
                continue;
            }
            match signals.get((woke.0 - WAIT_OBJECT_0.0) as usize) {
                Some(Signal::Stop) => break,
                Some(Signal::Quit) => self.answer_quit(),
                Some(Signal::Show) => (self.on_show)(),
                None => pump_messages(),
            }
        }
        if let Some(window) = window {
            // SAFETY: this thread created the window.
            let _ = unsafe { DestroyWindow(window) };
        }
        SESSION.set(None);
    }

    fn answer_quit(&mut self) {
        let Some(quit) = self.quit else { return };
        // Taken back before asking, so that a signal from here on counts as another one. No launch
        // depends on it: while this copy is not closing, later ones end by themselves.
        quit.reset();
        if !(self.on_quit)() {
            // Closing already. Launches that wait for that have to quit too, not take over.
            quit.set();
            self.quit = None;
        }
    }
}

fn pump_messages() {
    let mut message = MSG::default();
    // SAFETY: `message` is written before it is dispatched, on the thread that owns the window.
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&message);
        }
    }
}

/// PatchTray's main window, if it is on screen and can own a dialog.
pub(super) fn main_window() -> Option<HWND> {
    find_window(MAIN_WINDOW_CLASS)
}

/// The frontmost window of this process that has `class`, is shown and not minimized, and stands
/// on its own: menus and other popups have an owner or are tool windows.
fn find_window(class: &str) -> Option<HWND> {
    struct Search<'a> {
        class: &'a str,
        found: Option<HWND>,
    }
    unsafe extern "system" fn each(window: HWND, search: LPARAM) -> BOOL {
        // SAFETY: `find_window` passes its own `Search`, which outlives the enumeration. The other
        // calls only read, and accept a window that is gone by now.
        unsafe {
            let search = &mut *(search.0 as *mut Search);
            let mut process = 0;
            GetWindowThreadProcessId(window, Some(&mut process));
            if process == GetCurrentProcessId()
                && IsWindowVisible(window).as_bool()
                && !IsIconic(window).as_bool()
                && GetWindow(window, GW_OWNER).is_err()
                && GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0
            {
                let mut name = [0; 64];
                let length = GetClassNameW(window, &mut name) as usize;
                if String::from_utf16_lossy(&name[..length]) == search.class {
                    search.found = Some(window);
                }
            }
            search.found.is_none().into()
        }
    }
    let mut search = Search { class, found: None };
    // SAFETY: `search` outlives the call. Stopping early is reported as an error, so the result
    // says nothing.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&raw mut search as isize)) };
    search.found
}

/// A hidden top-level window: message-only windows never hear about the end of a session.
fn create_session_window() -> windows::core::Result<HWND> {
    let class = w!("PatchTrayShell");
    // SAFETY: the class name is static and the procedure matches `WNDPROC`. Registering it twice
    // fails harmlessly; `CreateWindowExW` reports a class that is really missing.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(session_procedure),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        });
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            None,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            instance,
            None,
        )
    }
}

unsafe extern "system" fn session_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        // Another app may still cancel the logoff: nothing is torn down yet.
        WM_QUERYENDSESSION => LRESULT(1),
        // Windows may end the process once every window has answered, so hold this answer until
        // the audio engine is gone. The UI thread is free to work: it is not this one.
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                SESSION.with_borrow(|context| {
                    if let Some(context) = context {
                        (context.on_end)();
                        if !context.finished.wait(context.grace) {
                            eprintln!("shell: the session ended before teardown finished");
                        }
                    }
                });
            }
            LRESULT(0)
        }
        // SAFETY: the arguments are the ones Windows passed.
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

/// One use of COM on the thread that made it, for as long as the value lives. The thread of the
/// window keeps one until its loop has ended.
///
/// When the session ends with the window open, Rune drops the window, and its own uses of COM with
/// it, inside `WM_ENDSESSION`. Giving back the last use of a thread in there only returns once
/// Windows has stopped waiting for the answer. The engine is still open then, so the next start
/// would find an interrupted session.
pub struct Com(PhantomData<*const ()>);

impl Com {
    /// `None` if this thread cannot have it. Then everything works as it would without.
    pub fn enter() -> Option<Self> {
        // SAFETY: the kind of apartment that Rune asks for as well; `drop` gives a success back.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
            .is_ok()
            .then_some(Self(PhantomData))
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: gives back what `enter` got, once, and on its thread: the value cannot leave it.
        unsafe { CoUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::Sender;
    use std::sync::mpsc::{channel, Receiver};
    use windows::Win32::UI::WindowsAndMessaging::{
        SendMessageW, WINDOW_EX_STYLE, WINDOW_STYLE, WS_EX_NOACTIVATE, WS_VISIBLE,
    };

    /// Far longer than anything here takes, even on a busy machine.
    const SOON: Duration = Duration::from_secs(30);
    /// How long to look for something that must not happen. Too short never fails a good build.
    const NEVER: Duration = Duration::from_millis(100);

    fn unique(name: &str) -> String {
        format!(r"Local\patchtray-test-{}-{name}", std::process::id())
    }

    fn rival_name(name: &str) -> String {
        unique(&format!("{name}-rival"))
    }

    fn leaked(name: &str) -> &'static Event {
        Box::leak(Box::new(Event::named(name).unwrap()))
    }

    /// Watches names of the test's own, and reports quits and rivals. The app never quits.
    fn watch(name: &str) -> (Watch, Receiver<()>, Receiver<()>) {
        let (quit, quits) = channel();
        let (rival, rivals) = channel();
        let watch = Watch {
            quit: Some(leaked(&unique(name))),
            on_quit: Box::new(move || {
                quit.send(()).unwrap();
                true
            }),
            on_session_end: Arc::new(|| {}),
            show: None,
            on_show: Box::new(|| {}),
            rival: Rival::new(&rival_name(name)),
            on_rival: Box::new(move || rival.send(()).unwrap()),
            poll: Duration::from_millis(5),
        };
        (watch, quits, rivals)
    }

    /// The same for a copy that is closing by the time a signal arrives.
    fn watch_closing(name: &str) -> (Watch, Receiver<()>) {
        let (mut watch, _, _) = watch(name);
        let (quit, quits) = channel();
        watch.on_quit = Box::new(move || {
            quit.send(()).unwrap();
            false
        });
        (watch, quits)
    }

    /// Holds a mutex the way older versions do.
    struct Held(HANDLE);

    impl Held {
        fn new(name: &str) -> Self {
            // SAFETY: the name outlives the call; `drop` closes the handle.
            Self(unsafe { CreateMutexW(None, true, &HSTRING::from(name)) }.unwrap())
        }
    }

    impl Drop for Held {
        fn drop(&mut self) {
            // SAFETY: opened by `new`, closed once.
            unsafe { CloseHandle(self.0) }.unwrap();
        }
    }

    /// A launch on a thread of its own, which owns the claim as a process's main thread would.
    /// Dropping it ends that thread, as if the process had ended.
    struct Launched {
        claimed: Receiver<Claimed>,
        end: Option<Sender<()>>,
        thread: Option<JoinHandle<()>>,
    }

    /// Asks for the window, unless `background`.
    fn launch(name: &str, background: bool, patience: Duration) -> Launched {
        let name = unique(name);
        let (tell, claimed) = channel();
        let (end, ended) = channel();
        let thread = std::thread::spawn(move || {
            let before_show = (!background).then_some((|| {}) as fn());
            let quit = Event::named(&format!("{name}.quit")).unwrap();
            tell.send(claim(&name, before_show, Some(&quit), patience).unwrap())
                .unwrap();
            let _ = ended.recv();
        });
        Launched {
            claimed,
            end: Some(end),
            thread: Some(thread),
        }
    }

    impl Launched {
        fn result(&self) -> Claimed {
            self.claimed.recv_timeout(SOON).unwrap()
        }
        fn first(&self) -> Claim {
            match self.result() {
                Claimed::First(claim) => claim,
                _ => panic!("another copy runs"),
            }
        }
        fn is_waiting(&self) -> bool {
            self.claimed.recv_timeout(NEVER).is_err()
        }
    }

    impl Drop for Launched {
        fn drop(&mut self) {
            drop(self.end.take());
            self.thread.take().unwrap().join().unwrap();
        }
    }

    #[test]
    fn a_later_launch_asks_the_first_to_show_itself() {
        let first = launch("later", false, SOON);
        let claim = first.first();
        assert!(!claim.show.wait(Duration::ZERO), "asked itself");
        for _ in 0..3 {
            assert!(matches!(
                launch("later", false, SOON).result(),
                Claimed::Running
            ));
        }
        assert!(claim.show.wait(Duration::ZERO));
        assert!(!claim.show.wait(Duration::ZERO), "several count once");
    }

    #[test]
    fn a_background_launch_leaves_the_first_alone() {
        let first = launch("background", false, SOON);
        let claim = first.first();
        let second = launch("background", true, SOON);
        assert!(matches!(second.result(), Claimed::Running));
        assert!(!claim.show.wait(Duration::ZERO));
    }

    #[test]
    fn of_many_launches_at_once_exactly_one_runs() {
        for round in 0..20 {
            let name = format!("many-{round}");
            let launches: Vec<_> = (0..8).map(|_| launch(&name, false, SOON)).collect();
            let results: Vec<_> = launches.iter().map(Launched::result).collect();
            let mut claims = results.iter().filter_map(|result| match result {
                Claimed::First(claim) => Some(claim),
                _ => None,
            });
            let claim = claims.next().expect("nobody runs");
            assert!(claims.next().is_none(), "two copies run");
            let running = |result: &&Claimed| matches!(result, Claimed::Running);
            assert_eq!(results.iter().filter(running).count(), 7);
            assert!(claim.show.wait(Duration::ZERO));
        }
    }

    #[test]
    fn a_launch_takes_over_from_a_copy_that_crashed() {
        drop(launch("crash", false, SOON));
        launch("crash", false, SOON).first();
    }

    #[test]
    fn launches_wait_for_a_closing_copy_and_then_one_takes_over() {
        let first = launch("closing", false, SOON);
        first.first().closing.set();
        let mut waiting: Vec<_> = (0..3).map(|_| launch("closing", false, SOON)).collect();
        assert!(waiting.iter().all(Launched::is_waiting));
        drop(first);
        // Whoever takes over serves the others at once, instead of leaving them to wait for it.
        let results: Vec<_> = waiting.iter().map(Launched::result).collect();
        let firsts: Vec<_> = (0..3)
            .filter(|index| matches!(results[*index], Claimed::First(_)))
            .collect();
        assert_eq!(firsts.len(), 1);
        let running = |result: &&Claimed| matches!(result, Claimed::Running);
        assert_eq!(results.iter().filter(running).count(), 2);
        // It is an ordinary running copy: the next launch neither waits nor replaces it.
        let later = launch("closing", false, SOON);
        assert!(matches!(later.result(), Claimed::Running));
        drop(waiting.remove(firsts[0]));
    }

    #[test]
    fn a_launch_gives_up_on_a_copy_that_never_finishes_closing() {
        let first = launch("stuck", false, SOON);
        first.first().closing.set();
        let second = launch("stuck", false, Duration::from_millis(50));
        assert!(matches!(second.result(), Claimed::StillClosing));
    }

    #[test]
    fn quit_ends_a_launch_that_waits() {
        let first = launch("wait-quit", false, SOON);
        first.first().closing.set();
        let second = launch("wait-quit", false, SOON);
        assert!(second.is_waiting());
        assert!(signal(&format!("{}.quit", unique("wait-quit"))).unwrap());
        assert!(matches!(second.result(), Claimed::Quit));
    }

    #[test]
    fn a_launch_before_the_watcher_starts_is_shown_once_it_does() {
        let first = launch("deferred", true, SOON);
        let claim = first.first();
        // The first copy still asks about the older version, or is loading.
        assert!(matches!(
            launch("deferred", false, SOON).result(),
            Claimed::Running
        ));
        let (mut watch, quits, _rivals) = watch("deferred");
        let (show, shows) = channel();
        watch.show = Some(claim.show);
        watch.on_show = Box::new(move || show.send(()).unwrap());
        let _watcher = Watcher::start(watch).unwrap();
        shows.recv_timeout(SOON).unwrap();
        assert!(shows.recv_timeout(NEVER).is_err(), "shown twice");
        // And the next one, now that it runs.
        assert!(matches!(
            launch("deferred", false, SOON).result(),
            Claimed::Running
        ));
        shows.recv_timeout(SOON).unwrap();
        assert!(quits.try_recv().is_err());
        // Quitting still works after that.
        assert!(signal(&unique("deferred")).unwrap());
        quits.recv_timeout(SOON).unwrap();
    }

    /// Of no size and never active, so that nobody sees it.
    fn window(class: &str, style: WINDOW_STYLE, extended: WINDOW_EX_STYLE) -> HWND {
        let class = HSTRING::from(class);
        // SAFETY: the class name outlives both calls, and the procedure is Windows' own.
        unsafe {
            let instance = GetModuleHandleW(None).unwrap();
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(plain_procedure),
                hInstance: instance.into(),
                lpszClassName: windows::core::PCWSTR(class.as_ptr()),
                ..Default::default()
            });
            CreateWindowExW(
                extended | WS_EX_NOACTIVATE,
                &class,
                None,
                WS_POPUP | style,
                0,
                0,
                0,
                0,
                None,
                None,
                instance,
                None,
            )
            .unwrap()
        }
    }

    unsafe extern "system" fn plain_procedure(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: the arguments are the ones Windows passed.
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }

    #[test]
    fn only_a_shown_main_window_can_own_a_dialog() {
        let shown = WS_VISIBLE;
        let none = WINDOW_EX_STYLE::default();
        let others = [
            window("PatchTrayTestMain", WINDOW_STYLE::default(), none),
            window("PatchTrayTestMain", shown, WS_EX_TOOLWINDOW),
            window("PatchTrayTestEditor", shown, none),
        ];
        assert_eq!(find_window("PatchTrayTestMain"), None);
        let main = window("PatchTrayTestMain", shown, none);
        assert_eq!(find_window("PatchTrayTestMain"), Some(main));
        for window in others.into_iter().chain([main]) {
            // SAFETY: this thread created it.
            unsafe { DestroyWindow(window) }.unwrap();
        }
        assert_eq!(find_window("PatchTrayTestMain"), None);
    }

    #[test]
    fn signalling_without_an_instance_reports_none() {
        assert!(!signal(&unique("absent")).unwrap());
    }

    #[test]
    fn each_quit_signal_reaches_the_watcher_exactly_once() {
        let (watch, quits, _rivals) = watch("quit");
        let _watcher = Watcher::start(watch).unwrap();
        // The user can cancel, and setup can then ask again.
        for _ in 0..3 {
            assert!(signal(&unique("quit")).unwrap());
            quits.recv_timeout(SOON).unwrap();
            // The event is manual reset: the watcher must not spin on it.
            assert!(quits.recv_timeout(NEVER).is_err());
        }
    }

    #[test]
    fn a_refused_quit_does_not_turn_later_launches_away() {
        let first = launch("refused", false, SOON);
        let claim = first.first();
        let (mut watch, quits, _rivals) = watch("refused");
        let quit = format!("{}.quit", unique("refused"));
        watch.quit = Some(leaked(&quit));
        let _watcher = Watcher::start(watch).unwrap();
        assert!(signal(&quit).unwrap());
        quits.recv_timeout(SOON).unwrap();
        // A signal that stayed set would end this launch without showing the first copy.
        let second = launch("refused", false, SOON);
        assert!(matches!(second.result(), Claimed::Running));
        assert!(claim.show.wait(Duration::ZERO));
    }

    #[test]
    fn a_closing_copy_leaves_the_signal_for_launches_that_wait() {
        let first = launch("leaves", false, SOON);
        first.first().closing.set();
        let early = launch("leaves", false, SOON);
        assert!(early.is_waiting());
        let (mut watch, quits) = watch_closing("leaves");
        let quit = format!("{}.quit", unique("leaves"));
        watch.quit = Some(leaked(&quit));
        let watcher = Watcher::start(watch).unwrap();
        assert!(signal(&quit).unwrap());
        quits.recv_timeout(SOON).unwrap();
        assert!(quits.recv_timeout(NEVER).is_err(), "answered twice");
        assert!(matches!(early.result(), Claimed::Quit));
        // The watcher ends a little before the process does.
        drop(watcher);
        let late = launch("leaves", false, SOON);
        assert!(matches!(late.result(), Claimed::Quit));
    }

    #[test]
    fn quit_signalled_before_the_watcher_starts_is_not_lost() {
        let (watch, quits, _rivals) = watch("early");
        assert!(signal(&unique("early")).unwrap());
        let _watcher = Watcher::start(watch).unwrap();
        quits.recv_timeout(SOON).unwrap();
    }

    #[test]
    fn one_signal_reaches_every_closing_instance() {
        let (first, first_quits) = watch_closing("all");
        let (second, second_quits) = watch_closing("all");
        let _first = Watcher::start(first).unwrap();
        let _second = Watcher::start(second).unwrap();
        assert!(signal(&unique("all")).unwrap());
        first_quits.recv_timeout(SOON).unwrap();
        second_quits.recv_timeout(SOON).unwrap();
    }

    #[test]
    fn the_event_goes_with_its_last_holder() {
        let name = unique("released");
        drop(Event::named(&name).unwrap());
        assert!(!signal(&name).unwrap());
    }

    #[test]
    fn each_start_of_a_rival_is_noticed_once() {
        let name = rival_name("each");
        let mut rival = Rival::new(&name);
        assert!(!rival.appeared());
        for _ in 0..2 {
            let held = Held::new(&name);
            assert!(rival.appeared());
            // Looking neither released the mutex nor reports it again.
            assert!(!rival.appeared());
            assert!(rival.is_running());
            drop(held);
            assert!(!rival.is_running(), "looking must not keep it alive");
            assert!(!rival.appeared());
        }
    }

    #[test]
    fn the_watcher_reports_a_rival_and_keeps_running() {
        let (watch, quits, rivals) = watch("report");
        let _watcher = Watcher::start(watch).unwrap();
        let _held = Held::new(&rival_name("report"));
        rivals.recv_timeout(SOON).unwrap();
        assert!(rivals.recv_timeout(NEVER).is_err(), "reported twice");
        assert!(quits.try_recv().is_err(), "a rival is no reason to quit");
        assert!(signal(&unique("report")).unwrap());
        quits.recv_timeout(SOON).unwrap();
    }

    #[test]
    fn an_answer_is_returned() {
        let quit = Event::new().unwrap();
        assert_eq!(unless_quit(Some(&quit), || 7), Some(7));
        assert_eq!(unless_quit(None, || 7), Some(7));
    }

    #[test]
    fn quit_does_not_wait_for_an_answer() {
        let quit = Event::new().unwrap();
        quit.set();
        let (answer, answers) = channel::<()>();
        // Nobody answers until the assertion is done.
        assert_eq!(unless_quit(Some(&quit), move || answers.recv()), None);
        drop(answer);
    }

    /// Sends `message` to a session window whose app takes `teardown` to finish once it is asked
    /// to quit, or never does. Returns whether it was asked, and whether it had finished by the
    /// time the message was answered. The clock starts with the request, never with the setup.
    fn answer(
        message: u32,
        wparam: usize,
        teardown: Option<Duration>,
        grace: Duration,
    ) -> (bool, bool) {
        let finished = Arc::new(Event::new().unwrap());
        let (quit, quits) = channel();
        let on_end = {
            let finished = finished.clone();
            move || {
                quit.send(()).unwrap();
                if let Some(teardown) = teardown {
                    let finished = finished.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(teardown);
                        finished.set();
                    });
                }
            }
        };
        let window = create_session_window().unwrap();
        SESSION.set(Some(SessionContext {
            on_end: Arc::new(on_end),
            finished: finished.clone(),
            grace,
        }));
        // SAFETY: the window belongs to this thread.
        unsafe { SendMessageW(window, message, WPARAM(wparam), LPARAM(0)) };
        let result = (quits.try_recv().is_ok(), finished.wait(Duration::ZERO));
        // SAFETY: as above.
        unsafe { DestroyWindow(window) }.unwrap();
        SESSION.set(None);
        result
    }

    #[test]
    fn session_end_quits_and_waits_for_teardown() {
        let teardown = Some(Duration::from_millis(100));
        assert_eq!(answer(WM_ENDSESSION, 1, teardown, SOON), (true, true));
    }

    #[test]
    fn session_end_never_waits_past_the_grace_period() {
        let grace = Duration::from_millis(50);
        assert_eq!(answer(WM_ENDSESSION, 1, None, grace), (true, false));
    }

    #[test]
    fn a_query_or_a_cancelled_logoff_does_not_quit() {
        for (message, wparam) in [(WM_QUERYENDSESSION, 0), (WM_ENDSESSION, 0)] {
            assert_eq!(answer(message, wparam, None, SOON), (false, false));
        }
    }
}
