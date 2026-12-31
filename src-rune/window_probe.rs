//! Opt-in smoke test of the real Win32 window, renderer and lifecycle, using fake scenes.
//! See testing/rune-window/README.md.
//!
//! `run` starts this executable again on a private desktop that never receives input, inside a job
//! that ends with the test. Every thread of that child belongs to the private desktop, so nothing
//! can appear on, or take focus from, the desktop in use. There is no fallback to that desktop.
//!
//! An exit code alone proves nothing: Rune can end a process with code 0 before the checks finish.
//! A pass therefore also needs the report the child writes after `App::try_run` has returned.
#![cfg(all(windows, feature = "inspection"))]

use crate::{
    app::{Dialog, State},
    placement::{MINIMUM, NORMAL},
    scenes::SCENES,
};
use rune::{App, AppHandle, AppSpec, FrameGate, FrameObservation, FrameOutcome, Tx, WindowOptions};
use serde_json::{json, Value};
use std::{
    cell::Cell,
    collections::HashMap,
    ffi::{c_void, OsStr, OsString},
    fs,
    io::Write,
    mem::size_of,
    os::windows::{ffi::OsStrExt, io::IntoRawHandle},
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::{
    core::{PCWSTR, PWSTR},
    Win32::{
        Foundation::{CloseHandle, BOOL, HANDLE, HWND, LPARAM, RECT, WAIT_OBJECT_0, WPARAM},
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicUIRestrictions,
                JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
                JOBOBJECT_BASIC_UI_RESTRICTIONS, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_UILIMIT_DESKTOP,
                JOB_OBJECT_UILIMIT_DISPLAYSETTINGS, JOB_OBJECT_UILIMIT_EXITWINDOWS,
                JOB_OBJECT_UILIMIT_READCLIPBOARD, JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS,
                JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
            },
            Threading::{
                CreateProcessW, GetCurrentProcess, GetCurrentThreadId, GetExitCodeProcess,
                ResumeThread, TerminateProcess, WaitForSingleObject, CREATE_SUSPENDED,
                DETACHED_PROCESS, PROCESS_INFORMATION, STARTUPINFOW,
            },
        },
        UI::{
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                EnumWindows, GetClassNameW, GetClientRect, GetWindowTextW,
                GetWindowThreadProcessId, IsWindow, IsWindowVisible, SendMessageTimeoutW,
                SMTO_NORMAL, WM_ENDSESSION, WM_QUERYENDSESSION,
            },
        },
    },
};

mod uia;

const PASS: i32 = 0;
const FAIL: i32 = 1;
const USAGE: i32 = 2;
const TIMEOUT: i32 = 3;
/// The child was not on its private desktop, so it created no window.
const NOT_ISOLATED: i32 = 4;

const PREFIX: &str = "PatchTrayProbe-";
const WORK_PREFIX: &str = "patchtray-window-probe-";
const TITLE: &str = "PatchTray window probe";
/// The child stops itself first, so the parent's limit only matters if the child is stuck.
const CHILD_LIMIT: Duration = Duration::from_secs(60);
const PARENT_LIMIT: Duration = Duration::from_secs(75);
const FIRST_FRAME: Duration = Duration::from_secs(15);
const GPU_FRAME: Duration = Duration::from_secs(12);
const STEP: Duration = Duration::from_secs(6);
const QUIET: Duration = Duration::from_millis(500);
/// After this long without an answer, Windows says that an app holds up the shutdown.
const SESSION_END: Duration = Duration::from_secs(5);

static WAKE: std::sync::OnceLock<rune::Waker> = std::sync::OnceLock::new();
static POLLS: AtomicU32 = AtomicU32::new(0);
static CLOSED: AtomicU32 = AtomicU32::new(0);
static QUIT: AtomicU32 = AtomicU32::new(0);
static CLEANUP: AtomicU32 = AtomicU32::new(0);

// Declared here so that this test adds no `windows` crate features to the shipping build.
const DESKTOP_READOBJECTS: u32 = 0x1;
const DESKTOP_CREATEWINDOW: u32 = 0x2;
const UOI_NAME: i32 = 2;
const UOI_IO: i32 = 6;
const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const STD_ERROR_HANDLE: u32 = -12i32 as u32;

#[link(name = "user32")]
extern "system" {
    fn CreateDesktopW(
        name: *const u16,
        device: *const u16,
        mode: *const c_void,
        flags: u32,
        access: u32,
        security: *const c_void,
    ) -> *mut c_void;
    fn CloseDesktop(desktop: *mut c_void) -> i32;
    fn GetThreadDesktop(thread: u32) -> *mut c_void;
    fn GetProcessWindowStation() -> *mut c_void;
    fn GetUserObjectInformationW(
        object: *mut c_void,
        index: i32,
        info: *mut c_void,
        length: u32,
        needed: *mut u32,
    ) -> i32;
}
#[link(name = "kernel32")]
extern "system" {
    fn SetStdHandle(kind: u32, handle: *mut c_void) -> i32;
}

/// Runs the test and returns the process exit code. `args` is what follows `--inspect-window`.
pub fn run(args: impl Iterator<Item = OsString>) -> i32 {
    let args: Vec<OsString> = args.collect();
    if let [child_flag, desktop, folder, mode] = args.as_slice() {
        if let (true, Some(options)) = (child_flag == "--child", Options::from_mode(mode)) {
            return child(desktop, Path::new(folder), options);
        }
    }
    if let Some(options) = Options::parse(&args) {
        supervise(options)
    } else {
        // run.ps1 looks for the start of this text to tell that a build has the test.
        eprintln!(
            "usage: --inspect-window [--require-gpu | --cpu-only] [--require-uia] [--start-hidden] [--end-session]"
        );
        USAGE
    }
}

#[derive(Clone, Copy, Default)]
struct Options {
    /// Fail if the GPU renderer never drew.
    gpu: bool,
    /// Exercise the software renderer used when graphics acceleration is off.
    cpu: bool,
    /// Also read the window through UI Automation, and fail if any of those checks did not pass.
    uia: bool,
    /// Start in the background.
    hidden: bool,
    /// Leave as Windows ends a session, with the window open, instead of by the app's own quit.
    end: bool,
}

impl Options {
    fn parse(args: &[OsString]) -> Option<Self> {
        let mut options = Self::default();
        for arg in args {
            match arg.to_str()? {
                "--require-gpu" => options.gpu = true,
                "--cpu-only" => options.cpu = true,
                "--require-uia" => options.uia = true,
                "--start-hidden" => options.hidden = true,
                "--end-session" => options.end = true,
                _ => return None,
            }
        }
        (!(options.cpu && options.gpu)).then_some(options)
    }

    /// What the child has to know, as one argument. Only the parent judges the renderer.
    fn mode(self) -> String {
        let base = match (self.hidden, self.uia) {
            (false, false) => "visible",
            (true, false) => "hidden",
            (false, true) => "visible-uia",
            (true, true) => "hidden-uia",
        };
        let cpu = if self.cpu { "cpu-" } else { "" };
        let end = if self.end { "-end" } else { "" };
        format!("{cpu}{base}{end}")
    }

    fn from_mode(mode: &OsStr) -> Option<Self> {
        let mode = mode.to_str()?;
        let cpu = mode.starts_with("cpu-");
        let mode = mode.strip_prefix("cpu-").unwrap_or(mode);
        let end = mode.ends_with("-end");
        let (hidden, uia) = match mode.strip_suffix("-end").unwrap_or(mode) {
            "visible" => (false, false),
            "hidden" => (true, false),
            "visible-uia" => (false, true),
            "hidden-uia" => (true, true),
            _ => return None,
        };
        Some(Self {
            gpu: false,
            cpu,
            uia,
            hidden,
            end,
        })
    }
}

// ---- Parent: contains the child and decides the result. It never creates a window. ----

fn supervise(options: Options) -> i32 {
    let started = Instant::now();
    let (code, mut report) = match run_contained(options) {
        Ok(ended) => judge(ended, options),
        Err(error) => (FAIL, json!({ "error": error })),
    };
    report["elapsed_ms"] = json!(started.elapsed().as_millis() as u64);
    let verdict = if code == PASS { "PASS" } else { "FAIL" };
    println!("{verdict} {report}");
    code
}

struct Ended {
    /// `None` when the parent had to stop the child.
    code: Option<u32>,
    report: Option<Value>,
    run: String,
    ui_limits: bool,
    stage: String,
    log: String,
}

fn judge(ended: Ended, options: Options) -> (i32, Value) {
    let mut report = match ended.report {
        Some(report) if report.is_object() => report,
        _ => json!({}),
    };
    let complete = report["passed"] == json!(true) && report["run"] == json!(ended.run);
    let (code, error) = match ended.code {
        None => (TIMEOUT, Some("the child was stopped at the time limit")),
        Some(code) if code == TIMEOUT as u32 => {
            (TIMEOUT, Some("the child stopped itself at its time limit"))
        }
        Some(code) if code == NOT_ISOLATED as u32 => (
            FAIL,
            Some("the child was not on its private desktop and created no window"),
        ),
        Some(0) if !complete => (FAIL, Some("the child exited without a passing report")),
        Some(0) if options.gpu && report["renderer"] != json!("gpu") => {
            (FAIL, Some("no frame was drawn by the GPU renderer"))
        }
        Some(0) if options.cpu && report["renderer"] != json!("cpu") => {
            (FAIL, Some("Rune did not stay on the CPU renderer"))
        }
        Some(0) if options.uia && report["uia"]["checked"] != json!(true) => {
            (FAIL, Some("the UI Automation checks did not all run"))
        }
        Some(0) => (PASS, None),
        Some(_) => (FAIL, None),
    };
    report["ui_limits"] = json!(ended.ui_limits);
    if !options.uia {
        // So that nobody takes this result for one of the accessibility tree.
        report["uia"] = json!("not checked");
    }
    if code != PASS {
        report["passed"] = json!(false);
        report["exit_code"] = json!(ended.code);
        report["stage"] = json!(ended.stage);
        report["log"] = json!(ended.log);
        if let Some(error) = error {
            report["error"] = json!(error);
        }
    }
    (code, report)
}

fn run_contained(options: Options) -> Result<Ended, String> {
    // Dropped in reverse order: the job ends the child, then its handles, desktop and files go.
    let work = tempfile::Builder::new()
        .prefix(WORK_PREFIX)
        .tempdir()
        .map_err(|e| format!("create the work folder: {e}"))?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos());
    let name = format!("{PREFIX}{}-{nonce:x}", std::process::id());
    let desktop = Desktop::create(&name)?;
    if receives_input(desktop.0)? {
        return Err("the private desktop receives user input".into());
    }
    let station = object_name(unsafe { GetProcessWindowStation() })?;
    let exe = std::env::current_exe().map_err(|e| format!("find this executable: {e}"))?;
    let child = Child::suspended(
        &exe,
        &format!("{station}\\{name}"),
        &name,
        work.path(),
        options,
    )?;
    let (job, ui_limits) = Job::contain(child.0.hProcess)?;
    if unsafe { ResumeThread(child.0.hThread) } == u32::MAX {
        return Err(os_error("resume the child"));
    }

    let code = if child.wait(PARENT_LIMIT) {
        let mut code = 0;
        unsafe { GetExitCodeProcess(child.0.hProcess, &mut code) }
            .map_err(|e| format!("read the child's exit code: {e}"))?;
        Some(code)
    } else {
        let _ = unsafe { TerminateJobObject(job.0, TIMEOUT as u32) };
        child.wait(Duration::from_secs(5));
        None
    };
    let read = |file: &str| {
        fs::read(work.path().join(file))
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default()
    };
    let log = read("child.log");
    let tail = log.chars().count().saturating_sub(2000);
    Ok(Ended {
        code,
        report: serde_json::from_str(&read("report.json")).ok(),
        run: name,
        ui_limits,
        stage: read("stages.log").lines().last().unwrap_or("").into(),
        log: log.chars().skip(tail).collect(),
    })
}

struct Desktop(*mut c_void);

impl Desktop {
    fn create(name: &str) -> Result<Self, String> {
        let name = wide(name);
        // No DESKTOP_SWITCHDESKTOP: this handle cannot be used to show the desktop.
        let desktop = unsafe {
            CreateDesktopW(
                name.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                DESKTOP_READOBJECTS | DESKTOP_CREATEWINDOW,
                std::ptr::null(),
            )
        };
        if desktop.is_null() {
            return Err(os_error("create the private desktop"));
        }
        Ok(Self(desktop))
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        unsafe { CloseDesktop(self.0) };
    }
}

struct Child(PROCESS_INFORMATION);

impl Child {
    fn suspended(
        exe: &Path,
        desktop: &str,
        name: &str,
        work: &Path,
        options: Options,
    ) -> Result<Self, String> {
        // Windows paths cannot contain quotes, and none of these ends in a backslash.
        let mut command = OsString::from("\"");
        command.push(exe);
        command.push(format!("\" --inspect-window --child {name} \""));
        command.push(work);
        command.push(format!("\" {}", options.mode()));
        let (exe, folder) = (wide(exe), wide(work));
        let (mut command, mut desktop) = (wide(command), wide(desktop));
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(desktop.as_mut_ptr()),
            ..Default::default()
        };
        let mut process = PROCESS_INFORMATION::default();
        unsafe {
            CreateProcessW(
                PCWSTR(exe.as_ptr()),
                PWSTR(command.as_mut_ptr()),
                None,
                None,
                false,
                CREATE_SUSPENDED | DETACHED_PROCESS,
                None,
                PCWSTR(folder.as_ptr()),
                &startup,
                &mut process,
            )
        }
        .map_err(|e| format!("start the child: {e}"))?;
        Ok(Self(process))
    }

    fn wait(&self, limit: Duration) -> bool {
        unsafe { WaitForSingleObject(self.0.hProcess, limit.as_millis() as u32) == WAIT_OBJECT_0 }
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if !self.wait(Duration::ZERO) {
            let _ = unsafe { TerminateProcess(self.0.hProcess, FAIL as u32) };
            self.wait(Duration::from_secs(5));
        }
        unsafe {
            let _ = CloseHandle(self.0.hThread);
            let _ = CloseHandle(self.0.hProcess);
        }
    }
}

struct Job(HANDLE);

impl Job {
    /// Windows may refuse UI limits when this process already runs in a job, as some terminals and
    /// CI runners arrange. The private desktop and the kill-on-close job still apply then.
    fn contain(process: HANDLE) -> Result<(Self, bool), String> {
        Self::assign(process, true)
            .map(|job| (job, true))
            .or_else(|_| Self::assign(process, false).map(|job| (job, false)))
            .map_err(|e| format!("contain the child in a job: {e}"))
    }

    fn assign(process: HANDLE, ui_limits: bool) -> windows::core::Result<Self> {
        let job = Self(unsafe { CreateJobObjectW(None, PCWSTR::null())? });
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                std::ptr::addr_of!(limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )?;
        }
        if ui_limits {
            let limits = JOBOBJECT_BASIC_UI_RESTRICTIONS {
                UIRestrictionsClass: JOB_OBJECT_UILIMIT_DESKTOP
                    | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
                    | JOB_OBJECT_UILIMIT_EXITWINDOWS
                    | JOB_OBJECT_UILIMIT_READCLIPBOARD
                    | JOB_OBJECT_UILIMIT_WRITECLIPBOARD
                    | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS,
            };
            unsafe {
                SetInformationJobObject(
                    job.0,
                    JobObjectBasicUIRestrictions,
                    std::ptr::addr_of!(limits).cast(),
                    size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
                )?;
            }
        }
        unsafe { AssignProcessToJobObject(job.0, process)? };
        Ok(job)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

// ---- Child: owns the only window, on the private desktop. ----

fn child(desktop: &OsStr, work: &Path, options: Options) -> i32 {
    // Checked before anything else, so that a hand-typed `--child` cannot open a window either.
    let desktop = desktop.to_string_lossy().into_owned();
    if !isolated(&desktop, work) {
        return NOT_ISOLATED;
    }
    if let Err(error) = isolate_process(work) {
        let _ = fs::write(work.join("child.log"), error);
        return FAIL;
    }
    let stages = Stages(work.join("stages.log"));
    let limit = Stages(stages.0.clone());
    thread::spawn(move || {
        thread::sleep(CHILD_LIMIT);
        limit.enter("time limit");
        // Skips every destructor and DLL callback, any of which could be what is stuck.
        let _ = unsafe { TerminateProcess(GetCurrentProcess(), TIMEOUT as u32) };
    });

    let mut report = json!({ "run": desktop });
    let result = exercise(&desktop, &stages, &mut report, options);
    report["passed"] = json!(result.is_ok());
    if let Err(error) = &result {
        report["error"] = json!(error);
    }
    let draft = work.join("report.tmp");
    let saved = fs::write(&draft, report.to_string())
        .and_then(|()| fs::rename(&draft, work.join("report.json")));
    if result.is_ok() && saved.is_ok() {
        PASS
    } else {
        FAIL
    }
}

fn isolated(desktop: &str, work: &Path) -> bool {
    let current = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
    desktop.starts_with(PREFIX)
        && object_name(current).as_deref() == Ok(desktop)
        && receives_input(current) == Ok(false)
        && work.is_dir()
        && work
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(WORK_PREFIX))
}

/// Runs while the process still has one thread.
fn isolate_process(work: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("isolate the child: {e}");
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_uppercase();
        if ["RUNE_", "OPENCODE_RUNE_", "WGPU_"]
            .iter()
            .any(|prefix| upper.starts_with(prefix))
        {
            std::env::remove_var(name);
        }
    }
    for name in ["APPDATA", "LOCALAPPDATA", "TEMP", "TMP"] {
        let folder = work.join(name);
        fs::create_dir_all(&folder).map_err(failed)?;
        std::env::set_var(name, folder);
    }
    std::env::set_var("RUNE_PIPELINE_CACHE", "off");
    for kind in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(work.join("child.log"))
            .map_err(failed)?;
        // The handle has to stay open for the rest of the process.
        if unsafe { SetStdHandle(kind, log.into_raw_handle()) } == 0 {
            return Err(os_error("redirect the child's output"));
        }
    }
    Ok(())
}

/// Progress on disk, so that the parent can say where a stuck or crashed child was.
struct Stages(PathBuf);

impl Stages {
    fn enter(&self, stage: &str) {
        let file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.0);
        if let Ok(mut file) = file {
            let _ = writeln!(file, "{stage}");
        }
    }
}

/// What one presented frame showed.
struct Frame {
    dialog: Dialog,
    /// Draw calls of a GPU frame, `None` for a frame of Rune's CPU painter.
    gpu_draws: Option<u16>,
    /// The present call returned.
    presented: bool,
    boxes: HashMap<String, [f32; 4]>,
}

fn exercise(
    desktop: &str,
    stages: &Stages,
    report: &mut Value,
    options: Options,
) -> Result<(), String> {
    let editor = scene("editor")?;
    let midi = scene("midi")?;
    let devices = scene("devices")?;
    stages.enter("start");
    // Without this, Rune ends the process on quit and `try_run` never returns.
    rune::orderly_exit();
    let _com = crate::shell::Com::enter();
    // The same window as `app::run`, without its setup, shell, placement and updates.
    let spec = AppSpec {
        min_size: Some(MINIMUM),
        setup: Some(|_, wake| {
            let _ = WAKE.set(wake);
        }),
        poll: Some(|s: &mut State, t, tx| {
            POLLS.fetch_add(1, Ordering::SeqCst);
            s.poll(t, tx)
        }),
        on_key: Some(State::key_down),
        families: ("Geist", "Geist Mono"),
        ..AppSpec::new(TITLE, NORMAL, State::default, crate::ui::view)
    };
    let (send, frames) = mpsc::channel();
    let encoded = Rc::new(Cell::new(None));
    let seen = encoded.clone();
    let app = crate::ui::menu::wire(App::new(spec));
    let handle = app.handle();
    let app = app
        // Rune would otherwise read this process's own arguments.
        .args(Vec::<String>::new())
        .init(move || state(editor))
        .color_scheme(rune::ColorScheme::Dark)
        .cpu_first(if options.cpu {
            rune::CpuFirst::Only
        } else {
            rune::CpuFirst::Auto
        })
        .window_options(WindowOptions::default().borderless(true))
        .centered()
        .open_inactive()
        .keep_running()
        .pipeline_cache(false)
        .on_close(closed)
        .on_quit(quit)
        .on_quit_cleanup(STEP, |_, cleanup, _| {
            thread::spawn(move || {
                CLEANUP.fetch_add(1, Ordering::SeqCst);
                cleanup.finish();
            });
        })
        .on_frame_observation_when(FrameGate::new(true), move |observation| {
            if let FrameObservation::Encoded(frame) = observation {
                if frame.outcome() == FrameOutcome::Drawn {
                    encoded.set(Some((
                        frame.gpu_stats().map(|stats| stats.draw_calls),
                        frame.present_returned().is_some(),
                    )));
                }
            }
        })
        .on_frame_drawn(move |rt| {
            let (gpu_draws, presented) = seen.take().unwrap_or((None, false));
            let _ = send.send(Frame {
                dialog: rt.state.dialog,
                gpu_draws,
                presented,
                boxes: rt
                    .elements()
                    .into_iter()
                    .filter(|element| !element.exiting)
                    .filter_map(|element| Some((element.key?, element.rect)))
                    .collect(),
            });
        });

    let app = if options.hidden {
        app.windowless()
    } else {
        app
    };
    let driver = {
        let (desktop, stages, handle) =
            (desktop.to_owned(), Stages(stages.0.clone()), handle.clone());
        thread::Builder::new()
            .name("window-probe".into())
            .spawn(move || {
                let probe = Probe {
                    desktop,
                    stages,
                    handle: handle.clone(),
                    frames,
                };
                let mut facts = json!({});
                let result = catch_unwind(AssertUnwindSafe(|| {
                    probe.drive([editor, midi, devices], &mut facts, options)
                }))
                .unwrap_or_else(|_| Err("the probe panicked; see the log".into()));
                if result.is_err() {
                    handle.quit();
                }
                (result, facts)
            })
            .map_err(|e| format!("start the probe thread: {e}"))?
    };
    let ran = app.try_run();
    stages.enter("app returned");
    let (driven, facts) = driver
        .join()
        .map_err(|_| "the probe thread panicked".to_string())?;
    if let (Some(report), Value::Object(facts)) = (report.as_object_mut(), facts) {
        report.extend(facts);
    }
    let (closed, quit) = (CLOSED.load(Ordering::SeqCst), QUIT.load(Ordering::SeqCst));
    report["on_close"] = json!(closed);
    report["on_quit"] = json!(quit);
    let cleanups = CLEANUP.load(Ordering::SeqCst);
    report["on_quit_cleanup"] = json!(cleanups);
    ran.map_err(|e| format!("Rune could not run the app: {e}"))?;
    if let Some(error) = handle.window_error() {
        return Err(format!("Rune could not create the window: {error}"));
    }
    driven?;
    // The end of a session leaves no time for the cleanup. It also closes the reopened window,
    // which a quit only hides.
    let expected = if options.end { (2, 1, 0) } else { (1, 1, 1) };
    if (closed, quit, cleanups) != expected {
        return Err(format!(
            "on_close, on_quit and the cleanup ran {:?} times, expected {expected:?}",
            (closed, quit, cleanups)
        ));
    }
    stages.enter("done");
    Ok(())
}

fn closed(_: &mut State, _: &mut Tx) {
    CLOSED.fetch_add(1, Ordering::SeqCst);
}

fn quit(_: &mut State, _: &mut Tx) {
    QUIT.fetch_add(1, Ordering::SeqCst);
}

fn scene(name: &str) -> Result<fn(&mut State), String> {
    SCENES
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, scene)| *scene)
        .ok_or_else(|| format!("there is no scene named {name}"))
}

fn state(scene: fn(&mut State)) -> State {
    let mut state = State::default();
    scene(&mut state);
    state
}

/// Drives the app from another thread, through Rune's `AppHandle` only.
struct Probe {
    desktop: String,
    stages: Stages,
    handle: AppHandle<State>,
    frames: Receiver<Frame>,
}

impl Probe {
    fn drive(
        &self,
        [editor, midi, devices]: [fn(&mut State); 3],
        facts: &mut Value,
        options: Options,
    ) -> Result<(), String> {
        if options.hidden {
            self.stages.enter("hidden launch");
            until("background setup", STEP, || WAKE.get().is_some())?;
            let before = POLLS.load(Ordering::SeqCst);
            WAKE.get().unwrap()();
            until("background poll", STEP, || {
                POLLS.load(Ordering::SeqCst) > before
            })?;
            if self.handle.is_visible() || Window::find().is_ok_and(|w| w.visible()) {
                return Err("a window was visible during hidden startup".into());
            }
            facts["hidden_poll"] = json!(true);
            self.handle.open();
        }
        self.stages.enter("first frame");
        let first = self.frame(
            "first frame",
            FIRST_FRAME,
            |_| {},
            |frame| {
                if frame.presented {
                    Ok(())
                } else {
                    Err("a frame was drawn but not presented".into())
                }
            },
        )?;
        let window = Window::find()?;
        if window.desktop()? != self.desktop {
            return Err("the window is not on the private desktop".into());
        }
        until("the window is visible", STEP, || {
            window.visible() && self.handle.is_visible()
        })?;
        facts["first_renderer"] = json!(renderer(&first));

        self.stages.enter("editor layout");
        let shown = self.frame(
            "editor",
            STEP,
            |n| self.redraw(n),
            |f| editor_layout(f, &window),
        )?;
        facts["editor"] = json!(shown.boxes["patchtray"]);

        // Rune paints on the CPU until the GPU is ready. A machine without one stays there.
        self.stages.enter("GPU frame");
        let gpu = self.frame(
            "GPU frame",
            if options.cpu {
                Duration::from_millis(600)
            } else {
                GPU_FRAME
            },
            |n| self.redraw(n),
            |frame| match frame.gpu_draws {
                Some(draws) if draws > 0 && frame.presented => Ok(()),
                _ => Err("only CPU frames were drawn".into()),
            },
        );
        facts["renderer"] = json!(if gpu.is_ok() { "gpu" } else { "cpu" });
        match &gpu {
            Ok(frame) => facts["gpu_draw_calls"] = json!(frame.gpu_draws),
            Err(error) => facts["gpu_note"] = json!(error),
        }
        if let Some(adapter) = self.handle.gpu_adapter_info() {
            facts["adapter"] = json!(format!(
                "{} ({:?}, {:?})",
                adapter.name, adapter.device_type, adapter.backend
            ));
        }

        let client = if options.uia {
            self.stages.enter("UI Automation: start");
            let client = uia::Client::start(&self.desktop)
                .map_err(|e| format!("UI Automation, start: {e}"))?;
            self.accessible(&client, facts, &window, "editor", uia::editor)?;
            // A client also has to see a change it did not make.
            self.set_gain(-6.);
            self.accessible(&client, facts, &window, "changed gain", |nodes| {
                uia::main_window(nodes, -6.)
            })?;
            self.show_scene(midi);
            self.accessible(&client, facts, &window, "MIDI panel", uia::midi_panel)?;
            // A menu is part of the window, so Rune's tree has to describe it.
            self.show_scene(editor);
            self.handle.update(|s, tx| {
                s.minimap = true;
                crate::ui::menu::probe(s, tx);
            });
            self.accessible(&client, facts, &window, "open menu", uia::board_menu)?;
            self.handle.update(|_, tx| tx.resolve_popup_menu(None));
            self.accessible(&client, facts, &window, "closed menu", |nodes| {
                uia::main_window(nodes, 0.)
            })?;
            Some(client)
        } else {
            None
        };

        self.stages.enter("devices dialog");
        self.show_scene(devices);
        let shown = self.frame("devices", STEP, |_| {}, |f| devices_layout(f, &window))?;
        facts["devices"] = json!(shown.boxes["dialog-Devices"]);
        if let Some(client) = &client {
            self.accessible(client, facts, &window, "open dialog", uia::devices_dialog)?;
        }

        self.stages.enter("resize");
        self.handle
            .update(|_, tx| tx.resize_window_instant(MINIMUM));
        let shown = self.frame(
            "resize",
            STEP,
            |_| {},
            |frame| {
                let (w, h) = window.size()?;
                if !near(w, MINIMUM.0) || !near(h, MINIMUM.1) {
                    return Err(format!("the window is {w} x {h}"));
                }
                devices_layout(frame, &window)
            },
        )?;
        facts["resized"] = json!(shown.boxes["dialog-Devices"]);

        self.stages.enter("hide");
        self.handle.hide();
        until("the window is hidden", STEP, || {
            !window.visible() && !self.handle.is_visible()
        })?;
        if !window.exists() {
            return Err("hiding destroyed the window".into());
        }

        self.stages.enter("show");
        self.handle.show();
        until("the window is shown again", STEP, || {
            window.visible() && self.handle.is_visible()
        })?;
        self.show_scene(editor);
        self.frame(
            "editor after show",
            STEP,
            |_| {},
            |f| editor_layout(f, &window),
        )?;
        if let Some(client) = &client {
            self.accessible(client, facts, &window, "closed dialog", |nodes| {
                uia::main_window(nodes, 0.)
            })?;
        }

        self.stages.enter("close");
        self.handle.close();
        // As in production, Rune can retain a hidden HWND and its GPU. The
        // close hook and visibility change must both finish before reopening.
        until("close to background", STEP, || {
            CLOSED.load(Ordering::SeqCst) == 1 && !window.visible() && !self.handle.is_visible()
        })?;
        facts["retained_window"] = json!(window.exists());
        // A frame presented before Close cannot prove the next Open worked.
        while self.frames.try_recv().is_ok() {}
        self.stages.enter("reopen");
        self.handle.open();
        until("the new window is shown", STEP, || {
            self.handle.is_visible() && Window::find().is_ok_and(|w| w.visible())
        })?;
        let reopened = Window::find()?;
        if reopened.desktop()? != self.desktop {
            return Err("reopened window is on the wrong desktop".into());
        }
        self.show_scene(editor);
        let frame = self.frame(
            "reopened editor",
            FIRST_FRAME,
            |n| self.redraw(n),
            |f| editor_layout(f, &reopened),
        )?;
        facts["reopened"] = json!(frame.boxes["patchtray"]);
        if options.cpu && frame.gpu_draws.is_some() {
            return Err("the reopened window used the GPU despite --cpu-only".into());
        }
        if let Some(client) = client {
            // A new value, because the tree from before the window closed looks the same otherwise.
            self.set_gain(-12.);
            self.accessible(&client, facts, &reopened, "reopened", |nodes| {
                uia::main_window(nodes, -12.)
            })?;
            client
                .finish()
                .map_err(|e| format!("UI Automation, finish: {e}"))?;
            // Only here, after every check has passed. The parent looks for it.
            facts["uia"]["checked"] = json!(true);
        }
        if options.end {
            self.stages.enter("session end");
            facts["session_end_ms"] = json!(end_session()?);
        } else {
            self.stages.enter("quit");
            self.handle.quit();
        }
        Ok(())
    }

    fn show_scene(&self, scene: fn(&mut State)) {
        self.handle.update(move |s, _| *s = state(scene));
    }

    fn set_gain(&self, gain: f64) {
        self.handle.update(move |s, _| s.session.output_gain = gain);
    }

    /// Waits until a UI Automation client sees a tree that passes `check`. It asks for no frame:
    /// Rune has to publish its tree on an idle window too.
    fn accessible(
        &self,
        client: &uia::Client,
        facts: &mut Value,
        window: &Window,
        what: &str,
        check: impl Fn(&[uia::Node]) -> Result<Value, String> + Send + 'static,
    ) -> Result<(), String> {
        self.stages.enter(&format!("UI Automation: {what}"));
        facts["uia"][what] = client
            .check(window, check)
            .map_err(|e| format!("UI Automation, {what}: {e}"))?;
        // The next step has to see a new frame, not one drawn during this check.
        while self.frames.try_recv().is_ok() {}
        Ok(())
    }

    /// An idle window draws nothing, so this changes some visible text.
    fn redraw(&self, n: u32) {
        self.handle
            .update(move |s, _| s.message = format!("Window probe {n}"));
    }

    /// Waits for a frame that passes `check`. `quiet` runs when no frame came for a while.
    fn frame(
        &self,
        what: &str,
        limit: Duration,
        quiet: impl Fn(u32),
        check: impl Fn(&Frame) -> Result<(), String>,
    ) -> Result<Frame, String> {
        let end = Instant::now() + limit;
        let mut reason = "no frame was drawn".to_string();
        let mut pauses = 0;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!("{what}: {reason}"));
            }
            match self.frames.recv_timeout(left.min(QUIET)) {
                Ok(frame) => match check(&frame) {
                    Ok(()) => return Ok(frame),
                    Err(error) => reason = error,
                },
                Err(RecvTimeoutError::Timeout) => {
                    pauses += 1;
                    quiet(pauses);
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(format!("{what}: the app ended early ({reason})"));
                }
            }
        }
    }
}

fn until(what: &str, limit: Duration, done: impl Fn() -> bool) -> Result<(), String> {
    let end = Instant::now() + limit;
    while !done() {
        if Instant::now() >= end {
            return Err(format!("timed out waiting until {what}"));
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn renderer(frame: &Frame) -> &'static str {
    if frame.gpu_draws.is_some() {
        "gpu"
    } else {
        "cpu"
    }
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() <= 2.
}

/// Checks that `key` was laid out with a size and inside the window.
fn placed(frame: &Frame, key: &str, (w, h): (f32, f32)) -> Result<[f32; 4], String> {
    let &[x, y, bw, bh] = frame
        .boxes
        .get(key)
        .ok_or_else(|| format!("{key} is missing"))?;
    let inside = x >= -2. && y >= -2. && x + bw <= w + 2. && y + bh <= h + 2.;
    if bw < 1. || bh < 1. || !inside {
        return Err(format!(
            "{key} is at {x}, {y} with size {bw} x {bh} in a window of {w} x {h}"
        ));
    }
    Ok([x, y, bw, bh])
}

/// Compares the root with the size Windows reports, not with Rune's own idea of it.
fn fills(frame: &Frame, key: &str, (w, h): (f32, f32)) -> Result<(), String> {
    let [x, y, bw, bh] = placed(frame, key, (w, h))?;
    if near(x, 0.) && near(y, 0.) && near(bw, w) && near(bh, h) {
        Ok(())
    } else {
        Err(format!("{key} covers {bw} x {bh} of a window of {w} x {h}"))
    }
}

fn editor_layout(frame: &Frame, window: &Window) -> Result<(), String> {
    if frame.dialog != Dialog::None {
        return Err(format!("the {:?} dialog is open", frame.dialog));
    }
    let size = window.size()?;
    fills(frame, "patchtray", size)?;
    let title = placed(frame, "title-bar", size)?;
    let workspace = placed(frame, "workspace", size)?;
    let status = placed(frame, "status-bar", size)?;
    placed(frame, "board", size)?;
    if title[1] + title[3] > workspace[1] + 2. || workspace[1] + workspace[3] > status[1] + 2. {
        return Err("the title bar, workspace and status bar overlap".into());
    }
    if frame.boxes.contains_key("dialog-Devices") {
        return Err("the Devices dialog is still drawn".into());
    }
    Ok(())
}

fn devices_layout(frame: &Frame, window: &Window) -> Result<(), String> {
    if frame.dialog != Dialog::Devices {
        return Err(format!("the open dialog is {:?}", frame.dialog));
    }
    let size = window.size()?;
    fills(frame, "patchtray", size)?;
    fills(frame, "backdrop", size)?;
    let [x, _, w, _] = placed(frame, "dialog-Devices", size)?;
    if !near(x + w / 2., size.0 / 2.) {
        return Err(format!("the dialog is off centre, at {x} with width {w}"));
    }
    placed(frame, "dismiss", size).map(|_| ())
}

/// The probe's own window. Kept as a number because `HWND` cannot move between threads.
#[derive(Clone, Copy)]
struct Window(isize);

impl Window {
    fn find() -> Result<Self, String> {
        Self::named(TITLE, |hwnd, title| unsafe { GetWindowTextW(hwnd, title) })
    }

    /// The hidden one in which Rune hears that the session ends.
    fn of_session() -> Result<Self, String> {
        Self::named("RuneSession", |hwnd, class| unsafe {
            GetClassNameW(hwnd, class)
        })
    }

    /// `EnumWindows` only lists the calling thread's desktop, so no user window is ever looked at.
    fn named(name: &str, read: fn(HWND, &mut [u16]) -> i32) -> Result<Self, String> {
        unsafe extern "system" fn visit(hwnd: HWND, found: LPARAM) -> BOOL {
            let found = unsafe { &mut *(found.0 as *mut Vec<Window>) };
            let mut process = 0;
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process)) };
            if process == std::process::id() {
                found.push(Window(hwnd.0 as isize));
            }
            true.into()
        }
        let mut found = Vec::<Self>::new();
        let _ = unsafe { EnumWindows(Some(visit), LPARAM(std::ptr::addr_of_mut!(found) as isize)) };
        found.retain(|window| {
            let mut text = [0; 64];
            let length = read(window.hwnd(), &mut text).max(0) as usize;
            String::from_utf16_lossy(&text[..length]) == name
        });
        match found[..] {
            [window] => Ok(window),
            _ => Err(format!("found {} windows of {name}, not 1", found.len())),
        }
    }

    fn hwnd(&self) -> HWND {
        HWND(self.0 as *mut c_void)
    }

    fn exists(&self) -> bool {
        unsafe { IsWindow(self.hwnd()) }.as_bool()
    }

    fn visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd()) }.as_bool()
    }

    fn desktop(&self) -> Result<String, String> {
        object_name(unsafe { GetThreadDesktop(GetWindowThreadProcessId(self.hwnd(), None)) })
    }

    /// Client size in logical pixels, as Windows reports it.
    fn size(&self) -> Result<(f32, f32), String> {
        let mut client = RECT::default();
        unsafe { GetClientRect(self.hwnd(), &mut client) }
            .map_err(|e| format!("read the window size: {e}"))?;
        let scale = unsafe { GetDpiForWindow(self.hwnd()) } as f32 / 96.;
        if scale <= 0. {
            return Err("the window has no DPI".into());
        }
        Ok((client.right as f32 / scale, client.bottom as f32 / scale))
    }
}

/// Asks whether the session may end, then says that it does, as Windows would. Returns how long
/// both answers took, in milliseconds.
fn end_session() -> Result<u64, String> {
    let window = Window::of_session()?;
    let started = Instant::now();
    for (what, message, ends) in [
        ("asked whether the session may end", WM_QUERYENDSESSION, 0),
        ("told that the session ends", WM_ENDSESSION, 1),
    ] {
        let mut answer = 0;
        let answered = unsafe {
            SendMessageTimeoutW(
                window.hwnd(),
                message,
                WPARAM(ends),
                LPARAM(0),
                SMTO_NORMAL,
                SESSION_END.as_millis() as u32,
                Some(&mut answer),
            )
        };
        if answered.0 == 0 {
            return Err(format!("no answer within {SESSION_END:?} when {what}"));
        }
        if message == WM_QUERYENDSESSION && answer == 0 {
            return Err("the app did not let the session end".into());
        }
    }
    Ok(started.elapsed().as_millis() as u64)
}

// ---- Shared Win32 helpers ----

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(Some(0)).collect()
}

fn os_error(what: &str) -> String {
    format!("{what}: {}", std::io::Error::last_os_error())
}

fn object_name(object: *mut c_void) -> Result<String, String> {
    let mut name = [0u16; 256];
    let mut used = 0;
    let read = unsafe {
        GetUserObjectInformationW(
            object,
            UOI_NAME,
            name.as_mut_ptr().cast(),
            std::mem::size_of_val(&name) as u32,
            &mut used,
        )
    };
    if read == 0 {
        return Err(os_error("read a desktop name"));
    }
    let length = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    Ok(String::from_utf16_lossy(&name[..length]))
}

/// Whether `desktop` is the one that currently gets the user's keyboard and mouse input.
fn receives_input(desktop: *mut c_void) -> Result<bool, String> {
    let mut input = 0i32;
    let mut used = 0;
    let read = unsafe {
        GetUserObjectInformationW(
            desktop,
            UOI_IO,
            std::ptr::addr_of_mut!(input).cast(),
            size_of::<i32>() as u32,
            &mut used,
        )
    };
    if read == 0 {
        return Err(os_error("read a desktop's input state"));
    }
    Ok(input != 0)
}

// These cover the verdict only. They start no process and create no desktop or window.
#[cfg(test)]
mod tests {
    use super::*;

    fn ended(code: Option<u32>, report: Option<Value>) -> Ended {
        Ended {
            code,
            report,
            run: "run".into(),
            ui_limits: true,
            stage: "close".into(),
            log: String::new(),
        }
    }

    #[test]
    fn a_clean_exit_needs_the_report_of_this_run() {
        let judge = |code, report| judge(ended(code, report), Options::default()).0;
        let passed = json!({ "passed": true, "run": "run", "renderer": "cpu" });
        assert_eq!(judge(Some(0), Some(passed.clone())), PASS);
        assert_eq!(judge(Some(0), None), FAIL);
        let other = json!({ "passed": true, "run": "other" });
        assert_eq!(judge(Some(0), Some(other)), FAIL);
        assert_eq!(judge(Some(1), Some(passed.clone())), FAIL);
        assert_eq!(judge(None, Some(passed)), TIMEOUT);
    }

    #[test]
    fn a_cpu_run_only_passes_when_the_gpu_is_optional() {
        let report = |renderer| json!({ "passed": true, "run": "run", "renderer": renderer });
        let gpu = Options {
            gpu: true,
            ..Options::default()
        };
        assert_eq!(judge(ended(Some(0), Some(report("cpu"))), gpu).0, FAIL);
        assert_eq!(judge(ended(Some(0), Some(report("gpu"))), gpu).0, PASS);
    }

    #[test]
    fn ui_automation_only_passes_when_every_check_ran() {
        let passed = |uia| json!({ "passed": true, "run": "run", "uia": uia });
        let uia = Options {
            uia: true,
            ..Options::default()
        };
        for partial in [json!(null), json!({ "editor": {} }), json!("not checked")] {
            assert_eq!(judge(ended(Some(0), Some(passed(partial))), uia).0, FAIL);
        }
        let all = passed(json!({ "checked": true }));
        assert_eq!(judge(ended(Some(0), Some(all.clone())), uia).0, PASS);
        // Without the flag, the result says that it is not about UI Automation.
        let (code, report) = judge(ended(Some(0), Some(all)), Options::default());
        assert_eq!((code, &report["uia"]), (PASS, &json!("not checked")));
    }

    #[test]
    fn the_child_gets_the_options_that_concern_it() {
        let none: &[&str] = &[];
        for args in [
            none,
            &["--start-hidden"],
            &["--require-uia"],
            &["--end-session"],
            &[
                "--cpu-only",
                "--require-uia",
                "--start-hidden",
                "--end-session",
            ],
        ] {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            let asked = Options::parse(&args).unwrap();
            let got = Options::from_mode(OsStr::new(&asked.mode())).unwrap();
            assert_eq!(
                (got.hidden, got.uia, got.cpu, got.end),
                (asked.hidden, asked.uia, asked.cpu, asked.end)
            );
        }
        assert!(Options::parse(&["--child".into()]).is_none());
        assert!(Options::parse(&["--cpu-only".into(), "--require-gpu".into()]).is_none());
        assert!(Options::from_mode(OsStr::new("uia")).is_none());
    }

    #[test]
    fn a_child_outside_the_private_desktop_refuses_to_start() {
        assert!(!isolated("Default", Path::new(".")));
        assert!(!isolated(&format!("{PREFIX}0-0"), Path::new(".")));
    }
}
