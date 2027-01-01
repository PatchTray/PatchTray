//! Updates for the Rune edition. Nothing here downloads until the user asks, and
//! nothing here starts an installer. A download can only be saved after the
//! publisher's signature matches every byte of it. If the user opts in, a quiet
//! check reads the same feed in the background. It can offer a release and
//! nothing more: it never announces, moves focus, reports an error or downloads.
use crate::app::{door::Reply, Dialog, State};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use minisign_verify::{PublicKey, Signature};
use reqwest::{
    blocking::{Client, ClientBuilder, Response},
    redirect::Policy,
    StatusCode, Url,
};
use rune::{LiveRegion, Tx};
use semver::Version;
use serde::Deserialize;
use serde_json::Value;
use std::{
    cmp::Ordering as Order,
    collections::HashMap,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, RawHandle},
    },
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// The keys of the buttons that carry a step. Focus follows them.
pub const CHECK: &str = "update-check";
pub const DOWNLOAD: &str = "update-download";
pub const SAVE: &str = "update-save";

/// Older editions read `windows-x86_64` from the same feed. A key of its own
/// keeps their installers out of this edition, and this one's out of theirs.
const PLATFORM: &str = "windows-x86_64-rune";
const DOWNLOADS: &str = "https://github.com/PatchTray/PatchTray/releases/download/";
const MAX_FEED: u64 = 64 * 1024;
const MAX_INSTALLER: u64 = 256 * 1024 * 1024;
const MAX_NOTES: usize = 4000;
const MAX_REDIRECTS: usize = 5;
const CONNECT: Duration = Duration::from_secs(10);
/// The longest wait for a reply, and for each read after it.
const STALL: Duration = Duration::from_secs(20);
const FEED_TIME: Duration = Duration::from_secs(30);
const DOWNLOAD_TIME: Duration = Duration::from_secs(30 * 60);

/// The time between quiet checks.
const EVERY: Duration = Duration::from_secs(4 * 60 * 60);
/// Waits after quiet checks that fail in a row. Later ones wait for `EVERY`.
const RETRIES: [Duration; 3] = [
    Duration::from_secs(30),
    Duration::from_secs(2 * 60),
    Duration::from_secs(10 * 60),
];
/// Lets the audio start and the network connect after a launch or a sleep.
const SETTLE: Duration = Duration::from_secs(15);
/// A check this overdue was held up, most likely by sleep.
const LATE: Duration = Duration::from_secs(60);
/// The longest single wait. A timer can stand still while the computer sleeps,
/// so an idle window looks at the clock this often.
const LOOK: Duration = Duration::from_secs(15 * 60);

const UNREADABLE: &str =
    "The update information could not be read, so nothing was downloaded. Try again later.";
const UNTRUSTED: &str =
    "This update does not carry a valid PatchTray signature, so it was discarded. Try again later.";
const TOO_LARGE: &str = "The update is larger than PatchTray accepts, so it was discarded.";
const LOST: &str = "The connection was lost. Check your internet connection and try again.";
const TOO_SLOW: &str = "The connection is too slow to finish. Try again later.";
const CANCELLED: &str = "Download cancelled.";
const UNMARKED:&str="That drive can't keep the mark Windows uses for downloaded files, so nothing was saved. Choose a folder on this computer, such as Downloads.";

#[derive(Default)]
pub struct Updates {
    pub step: Step,
    /// Why the last action failed. The step it started from stays usable.
    pub problem: Option<String>,
    attempt: u64,
    cancel: Arc<AtomicBool>,
    quiet: Quiet,
}

/// Quiet checks keep their own state, so they can't disturb the user's step.
#[derive(Default)]
struct Quiet {
    on: bool,
    /// The ticket of the check in flight. An answer to any other is outdated.
    running: Option<u64>,
    tickets: u64,
    /// When to check next. It outlives the preference, so switching that off
    /// and on again doesn't ask GitHub each time.
    due: Option<Instant>,
    misses: usize,
    /// A newer release that waits for the panel to close.
    found: Option<Arc<Release>>,
}

/// What a frame has to do for the quiet checks.
#[derive(Debug, PartialEq, Eq)]
enum Turn {
    Rest,
    Wait(Duration),
    Offered,
    Check,
}

impl Quiet {
    fn start(&mut self) -> u64 {
        self.tickets += 1;
        self.running = Some(self.tickets);
        self.tickets
    }
    /// Ignore the check in flight and an answer nobody has seen.
    fn forget(&mut self) {
        self.running = None;
        if self.found.take().is_some() {
            self.due = None;
        }
    }
    fn reached(&mut self, now: Instant) {
        self.misses = 0;
        self.due = Some(now + EVERY);
    }
    fn missed(&mut self, now: Instant) {
        self.running = None;
        self.due = Some(now + RETRIES.get(self.misses).copied().unwrap_or(EVERY));
        self.misses += 1;
    }
    fn answered(&mut self, ticket: u64, result: Result<Offer, String>, now: Instant) {
        if self.running != Some(ticket) {
            return;
        }
        // The user didn't ask, so a failure is only a reason to try again.
        let Ok(offer) = result else {
            return self.missed(now);
        };
        self.running = None;
        self.reached(now);
        if let Offer::Newer(release) = offer {
            self.found = Some(release);
        }
    }
}

#[derive(Default)]
pub enum Step {
    #[default]
    Idle,
    Checking,
    /// The feed has nothing for this edition.
    Unpublished,
    Current,
    Available(Arc<Release>),
    Downloading {
        release: Arc<Release>,
        received: u64,
        total: Option<u64>,
    },
    Ready(Arc<Package>),
    /// The Windows save dialog is open, or the file is being written.
    Saving(Arc<Package>),
    Saved {
        version: Version,
        path: PathBuf,
    },
}

/// A newer release whose link, file name and signing key already check out.
/// Only `Package` means that the download itself does too.
pub struct Release {
    pub version: Version,
    /// Plain text from the unsigned feed. Show it, never act on it.
    pub notes: String,
    url: Url,
    signature: Signature,
    key: PublicKey,
}

/// A verified installer. Windows gives this process sole access to the
/// temporary file and removes it when the handle closes.
pub struct Package {
    pub release: Arc<Release>,
    pub(crate) file: Mutex<File>,
}

enum Offer {
    Unpublished,
    Current,
    Newer(Arc<Release>),
}

impl Updates {
    pub fn busy(&self) -> bool {
        matches!(
            self.step,
            Step::Checking | Step::Downloading { .. } | Step::Saving(_)
        )
    }
    /// Whether to show the small update link. Never without the user's opt-in.
    pub fn has_offer(&self) -> bool {
        self.quiet.on && matches!(self.step, Step::Available(_))
    }
    /// Follow the preference. Opting out hides the link and drops a check in
    /// flight. It keeps the step, which the user may be looking at.
    fn follow(&mut self, on: bool) {
        if self.quiet.on && !on {
            self.quiet.forget();
        }
        self.quiet.on = on;
    }
    /// Quiet checks only run while no offer, download or question to the user
    /// is pending. With the panel open they wait, because a new step would
    /// swap the buttons under the pointer.
    fn turn(&mut self, now: Instant, panel: bool) -> Turn {
        let resting = matches!(self.step, Step::Idle | Step::Unpublished | Step::Current);
        if !self.quiet.on || self.quiet.running.is_some() || panel || !resting {
            return Turn::Rest;
        }
        if let Some(release) = self.quiet.found.take() {
            self.settle(Ok(Step::Available(release)), Step::Idle);
            return Turn::Offered;
        }
        let due = *self.quiet.due.get_or_insert(now + SETTLE);
        if due > now {
            return Turn::Wait((due - now).min(LOOK));
        }
        if now - due > LATE {
            self.quiet.due = Some(now + SETTLE);
            return Turn::Wait(SETTLE);
        }
        Turn::Check
    }
    pub fn headline(&self) -> String {
        match &self.step {
            Step::Idle => "Check for a new version".into(),
            Step::Checking => "Checking for updates…".into(),
            Step::Unpublished => "No release for this edition yet".into(),
            Step::Current => "PatchTray is up to date".into(),
            Step::Available(r) => format!("PatchTray {} is available", r.version),
            Step::Downloading { release, .. } => {
                format!("Downloading PatchTray {}…", release.version)
            }
            Step::Ready(p) => format!(
                "PatchTray {} is verified and ready to save",
                p.release.version
            ),
            Step::Saving(p) => format!("Saving PatchTray {}…", p.release.version),
            Step::Saved { version, .. } => format!("The PatchTray {version} installer is saved"),
        }
    }
    /// Stop any running work and ignore its answer. Call this while quitting so
    /// a half-written installer is removed.
    pub fn stop(&mut self) {
        self.quiet.forget();
        self.cancel.store(true, Ordering::Release);
        self.attempt += 1;
    }
    fn begin(&mut self) -> (u64, Arc<AtomicBool>) {
        self.stop();
        self.cancel = Arc::default();
        (self.attempt, self.cancel.clone())
    }
    fn button(&self) -> &'static str {
        match self.step {
            Step::Available(_) | Step::Downloading { .. } => DOWNLOAD,
            Step::Ready(_) | Step::Saving(_) => SAVE,
            _ => CHECK,
        }
    }
    fn settle(&mut self, result: Result<Step, String>, before: Step) {
        (self.step, self.problem) = match result {
            Ok(step) => (step, None),
            Err(e) => (before, Some(e)),
        };
    }
    fn checked(&mut self, result: Result<Offer, String>) {
        if result.is_ok() {
            self.quiet.reached(Instant::now());
        }
        self.settle(
            result.map(|offer| match offer {
                Offer::Unpublished => Step::Unpublished,
                Offer::Current => Step::Current,
                Offer::Newer(release) => Step::Available(release),
            }),
            Step::Idle,
        );
    }
    fn downloaded(&mut self, release: Arc<Release>, result: Result<Package, String>) {
        self.settle(
            result.map(|package| Step::Ready(Arc::new(package))),
            Step::Available(release),
        );
    }
    // No path means the user closed the save dialog, which is not a failure.
    fn saved(&mut self, package: Arc<Package>, result: Result<Option<PathBuf>, String>) {
        let version = package.release.version.clone();
        self.settle(
            result.map(|path| match path {
                Some(path) => Step::Saved { version, path },
                None => Step::Ready(package.clone()),
            }),
            Step::Ready(package.clone()),
        );
    }
    fn cancel_download(&mut self) -> bool {
        let Step::Downloading { release, .. } = &self.step else {
            return false;
        };
        let release = release.clone();
        self.stop();
        self.settle(Ok(Step::Available(release)), Step::Idle);
        true
    }
}

struct Job {
    handle: Reply,
    attempt: u64,
    cancel: Arc<AtomicBool>,
}

impl Job {
    fn report(&self, done: u64, size: Option<u64>) {
        let attempt = self.attempt;
        self.handle.update_if(move |s, _| {
            if s.updates.attempt != attempt {
                return false;
            }
            let Step::Downloading {
                received, total, ..
            } = &mut s.updates.step
            else {
                return false;
            };
            (*received, *total) = (done, size);
            s.dialog == Dialog::Updates
        });
    }
}

impl State {
    /// Run the quiet checks. Call this from every poll. It reads a few fields
    /// and sets one wake, unless a check is due. True means the view changed.
    pub fn poll_updates(&mut self, now: Instant, tx: &mut Tx) -> bool {
        // A test must never reach the network, whatever state it sets up.
        if cfg!(test) || rune::is_headless() {
            return false;
        }
        self.poll_quiet(now, tx, check)
    }
    fn poll_quiet(
        &mut self,
        now: Instant,
        tx: &mut Tx,
        look: impl FnOnce() -> Result<Offer, String> + Send + 'static,
    ) -> bool {
        if !self.ready || self.closing || self.handle.is_none() {
            return false;
        }
        self.updates
            .follow(self.settings.preferences.native.check_for_updates);
        match self.updates.turn(now, self.dialog == Dialog::Updates) {
            Turn::Rest => {}
            Turn::Wait(time) => {
                tx.wake_after_key(crate::app::wake::UPDATE, time);
            }
            Turn::Offered => return true,
            Turn::Check => {
                if !self.check_quietly(look) {
                    self.updates.quiet.missed(now);
                    tx.wake_after_key(crate::app::wake::UPDATE, RETRIES[0]);
                }
            }
        }
        false
    }
    /// The answer comes back as an update, and the poll after it does the rest.
    fn check_quietly(
        &mut self,
        look: impl FnOnce() -> Result<Offer, String> + Send + 'static,
    ) -> bool {
        let Some(handle) = self.reply() else {
            return false;
        };
        let ticket = self.updates.quiet.start();
        thread::Builder::new()
            .name("patchtray-update-check".into())
            .spawn(move || {
                // Without an answer, no other check would ever start.
                let result =
                    catch_unwind(AssertUnwindSafe(look)).unwrap_or_else(|_| Err(String::new()));
                handle.update(move |s, _| {
                    if !s.closing {
                        s.updates.quiet.answered(ticket, result, Instant::now());
                    }
                });
            })
            .is_ok()
    }
    pub fn toggle_update_checks(&mut self) {
        let native = &mut self.settings.preferences.native;
        native.check_for_updates = !native.check_for_updates;
        self.updates.follow(native.check_for_updates);
        self.persist();
    }

    pub fn check_updates(&mut self, tx: &mut Tx) {
        if self.updates.busy() {
            return;
        }
        self.update_work(
            tx,
            Step::Checking,
            |_| check(),
            |u, result| u.checked(result),
        );
    }
    pub fn download_update(&mut self, tx: &mut Tx) {
        let Step::Available(release) = &self.updates.step else {
            return;
        };
        let (release, back) = (release.clone(), release.clone());
        let step = Step::Downloading {
            release: release.clone(),
            received: 0,
            total: None,
        };
        self.update_work(
            tx,
            step,
            move |job| {
                let mut last = Instant::now();
                download(release, &job.cancel, |done, size| {
                    if last.elapsed() < Duration::from_millis(120) {
                        return;
                    }
                    last = Instant::now();
                    job.report(done, size);
                })
            },
            |u, result| u.downloaded(back, result),
        );
    }
    pub fn cancel_update(&mut self, tx: &mut Tx) {
        if !self.updates.cancel_download() {
            return;
        }
        tx.announce(CANCELLED, LiveRegion::Polite);
        tx.focus_when_shown(DOWNLOAD, tx.by_keys());
    }
    pub fn save_update(&mut self, tx: &mut Tx) {
        let Step::Ready(package) = &self.updates.step else {
            return;
        };
        let (package, back) = (package.clone(), package.clone());
        let dialog = crate::file_dialog::owned();
        self.update_work(
            tx,
            Step::Saving(package.clone()),
            move |job| choose(dialog, &package, &job.cancel),
            |u, result| u.saved(back, result),
        );
    }

    // Network and disk waits get a thread of their own. The shared control pool
    // also serves the audio session, so a slow download must not occupy it.
    fn update_work<T: Send + 'static>(
        &mut self,
        tx: &mut Tx,
        step: Step,
        run: impl FnOnce(&Job) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Updates, Result<T, String>) + Send + 'static,
    ) {
        let ring = tx.by_keys();
        let Some(handle) = self.reply().filter(|_| !rune::is_headless()) else {
            self.updates.problem = Some("Updates are unavailable in this view.".into());
            self.update_settled(ring, tx);
            return;
        };
        let (attempt, cancel) = self.updates.begin();
        let job = Job {
            handle,
            attempt,
            cancel,
        };
        let worker = thread::Builder::new()
            .name("patchtray-updates".into())
            .spawn(move || {
                // An unexpected panic must not leave the dialog busy for good.
                let result = catch_unwind(AssertUnwindSafe(|| run(&job)))
                    .unwrap_or_else(|_| Err("The update stopped unexpectedly. Try again.".into()));
                job.handle.update(move |s, tx| {
                    if s.closing || s.updates.attempt != attempt {
                        return;
                    }
                    done(&mut s.updates, result);
                    s.update_settled(ring, tx);
                });
            });
        if worker.is_ok() {
            self.updates.step = step;
            self.updates.problem = None;
        } else {
            self.updates.problem = Some("Windows could not start the update. Try again.".into());
            self.update_settled(ring, tx);
        }
    }

    /// Say the outcome where the user is: in the open dialog, or in the main
    /// window if they closed it meanwhile.
    fn update_settled(&mut self, ring: bool, tx: &mut Tx) {
        let problem = self.updates.problem.clone();
        if self.dialog == Dialog::Updates {
            let how = if problem.is_some() {
                LiveRegion::Assertive
            } else {
                LiveRegion::Polite
            };
            tx.announce(problem.unwrap_or_else(|| self.updates.headline()), how);
            tx.focus_when_shown(self.updates.button(), ring);
        } else if let Some(problem) = problem {
            self.fail(problem);
        } else {
            self.notice(format!("{}.", self.updates.headline()));
        }
    }
}

fn check() -> Result<Offer, String> {
    let (endpoint, key) = pinned()?;
    let current = Version::parse(CURRENT).map_err(|_| UNREADABLE)?;
    let started = Instant::now();
    let reply = get(endpoint)?;
    // GitHub answers 404 until a release carries a feed.
    if reply.status() == StatusCode::NOT_FOUND {
        return Ok(Offer::Unpublished);
    }
    let mut feed = Vec::new();
    copy(accepted(reply)?, MAX_FEED, LOST, |chunk, _| {
        feed.extend_from_slice(chunk);
        within(started, FEED_TIME)
    })?;
    offer(&feed, &current, &key)
}

fn download(
    release: Arc<Release>,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<Package, String> {
    let started = Instant::now();
    let reply = accepted(get(release.url.clone())?)?;
    let total = reply.content_length();
    if total.is_some_and(|size| size > MAX_INSTALLER) {
        return Err(TOO_LARGE.into());
    }
    let mut file = tempfile::tempfile().map_err(|e| disk(&e))?;
    copy_verified(reply, &mut file, &release, LOST, |received| {
        going(cancel)?;
        within(started, DOWNLOAD_TIME)?;
        progress(received, total);
        Ok(())
    })?;
    Ok(Package {
        release,
        file: Mutex::new(file),
    })
}

fn choose(
    dialog: rfd::FileDialog,
    package: &Package,
    cancel: &AtomicBool,
) -> Result<Option<PathBuf>, String> {
    let chosen = dialog
        .set_title("Save the PatchTray installer")
        .set_file_name(file_name(&package.release.version))
        .add_filter("Windows installer", &["exe"])
        .save_file();
    let Some(path) = chosen else {
        return Ok(None);
    };
    // Windows asks before it returns a name that is already taken. A file that
    // turns up after that answer was never agreed to, so it is not replaced.
    let replace = path.symlink_metadata().is_ok();
    store(package, &path, replace, cancel, mark)?;
    Ok(Some(path))
}

/// Write beside the destination, then rename, so the chosen name only ever
/// holds a complete, marked installer. Any failure removes the partial file.
fn store(
    package: &Package,
    path: &Path,
    replace: bool,
    cancel: &AtomicBool,
    mark: impl Fn(&File, &Path) -> Result<(), String>,
) -> Result<(), String> {
    const FILE_SHARE_READ: u32 = 1;
    let folder = path.parent().ok_or("Choose a folder for the installer.")?;
    let mut source = package.file.lock().unwrap_or_else(|e| e.into_inner());
    source.rewind().map_err(|e| disk(&e))?;
    // While this is open, no one else can write, rename or delete it. So the
    // name can't be swapped for a link before the mark and the bytes go in.
    let (part, name) = tempfile::Builder::new()
        .prefix(".patchtray-")
        .suffix(".part")
        .make_in(folder, |name| {
            OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .share_mode(FILE_SHARE_READ)
                .open(name)
        })
        .map_err(|e| disk(&e))?
        .into_parts();
    // Declared after `name` to close before it: Windows can't remove an open file.
    let mut part = part;
    // Marked while empty, so not even an interrupted save leaves an unmarked program.
    mark(&part, &name)?;
    copy_verified(
        &mut *source,
        &mut part,
        &package.release,
        "The verified download could not be read. Check again to download it once more.",
        |_| going(cancel),
    )?;
    part.sync_all().map_err(|e| disk(&e))?;
    drop(part);
    // A rename keeps the mark. It replaces a link itself, never the link's target.
    let kept = if replace {
        name.persist(path)
    } else {
        name.persist_noclobber(path)
    };
    kept.map_err(|e| disk(&e.error))
}

/// Mark of the Web. Windows reads a file's origin from this named stream, and
/// zone 3 is the Internet ([MS-FSCC] 5.6.1). The format also allows addresses,
/// which would say more about the user's connection than Windows needs.
const MARK_STREAM: &str = ":Zone.Identifier";
const MARK: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";

fn mark(file: &File, name: &Path) -> Result<(), String> {
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    if !keeps_marks(file) {
        return Err(UNMARKED.into());
    }
    let mut stream = name.as_os_str().to_owned();
    stream.push(MARK_STREAM);
    let write = || {
        let mut stream = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&stream)?;
        stream.set_len(0)?;
        stream.write_all(MARK)?;
        stream.sync_all()
    };
    write().map_err(|e: io::Error| match e.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::StorageFull => disk(&e),
        _ => UNMARKED.into(),
    })
}

/// Whether the file's volume has named streams. FAT and exFAT drives and some
/// network folders do not.
fn keeps_marks(file: &File) -> bool {
    const FILE_NAMED_STREAMS: u32 = 0x0004_0000;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetVolumeInformationByHandleW(
            file: RawHandle,
            name: *mut u16,
            name_size: u32,
            serial: *mut u32,
            longest: *mut u32,
            flags: *mut u32,
            system: *mut u16,
            system_size: u32,
        ) -> i32;
    }
    let mut flags = 0;
    // SAFETY: `file` stays open for the call, `flags` is writable, and every
    // other output is optional and passed as absent.
    let known = unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        )
    };
    known != 0 && flags & FILE_NAMED_STREAMS != 0
}
/// Read the feed. The entry can name its own version, because the older
/// edition's version sits at the top of the same file.
fn offer(feed: &[u8], current: &Version, key: &PublicKey) -> Result<Offer, String> {
    #[derive(Deserialize)]
    struct Feed {
        version: Option<String>,
        notes: Option<String>,
        #[serde(default)]
        platforms: HashMap<String, Value>,
    }
    #[derive(Deserialize)]
    struct Entry {
        url: String,
        signature: String,
        version: Option<String>,
        notes: Option<String>,
    }

    let mut feed: Feed = serde_json::from_slice(feed).map_err(|_| UNREADABLE)?;
    let Some(entry) = feed.platforms.remove(PLATFORM) else {
        return Ok(Offer::Unpublished);
    };
    let entry: Entry = serde_json::from_value(entry).map_err(|_| UNREADABLE)?;
    // Top-level notes describe this edition only if it shares that version.
    let notes = entry
        .notes
        .or(if entry.version.is_none() {
            feed.notes
        } else {
            None
        })
        .unwrap_or_default();
    let version = entry
        .version
        .or(feed.version)
        .and_then(|v| Version::parse(&v).ok())
        .filter(|v| v.build.is_empty())
        .ok_or(UNREADABLE)?;
    if version.cmp_precedence(current) != Order::Greater {
        return Ok(Offer::Current);
    }

    let name = file_name(&version);
    let url = asset(&entry.url, &name).ok_or(UNREADABLE)?;
    let signature = decoded(&entry.signature)
        .and_then(|text| Signature::decode(&text).ok())
        .ok_or(UNREADABLE)?;
    // The feed is not signed, so it could offer an old or different installer
    // as a new one. The signature covers the file name it was made for, and
    // that name holds the edition and version. `finalize` proves it is genuine.
    if signed_name(&signature) != Some(name.as_str()) || key.verify_stream(&signature).is_err() {
        return Err(UNTRUSTED.into());
    }
    Ok(Offer::Newer(Arc::new(Release {
        notes: plain(&notes),
        version,
        url,
        signature,
        key: key.clone(),
    })))
}

fn file_name(version: &Version) -> String {
    format!("PatchTray-{version}-windows-x64-setup.exe")
}

fn signed_name(signature: &Signature) -> Option<&str> {
    signature
        .trusted_comment()
        .split('\t')
        .find_map(|part| part.strip_prefix("file:"))
}

/// The feed address and signing key that the older editions ship with.
fn pinned() -> Result<(Url, PublicKey), String> {
    let config: Value = serde_json::from_str(include_str!("../src-tauri/tauri.conf.json"))
        .map_err(|_| UNREADABLE)?;
    let updater = &config["plugins"]["updater"];
    let endpoint = updater["endpoints"][0]
        .as_str()
        .and_then(|url| Url::parse(url).ok())
        .filter(may_visit);
    let key = updater["pubkey"]
        .as_str()
        .and_then(decoded)
        .and_then(|text| PublicKey::decode(&text).ok());
    endpoint
        .zip(key)
        .ok_or_else(|| "This build has no update source.".into())
}

// Tauri's signer wraps minisign's text in base64.
fn decoded(value: &str) -> Option<String> {
    String::from_utf8(STANDARD.decode(value.trim()).ok()?).ok()
}

/// Only this file in a release of `PatchTray/PatchTray`. `Url` has already
/// resolved dots and escapes, so nothing can hide in the comparison.
fn asset(url: &str, name: &str) -> Option<Url> {
    let url = Url::parse(url).ok()?;
    let (tag, file) = url.as_str().strip_prefix(DOWNLOADS)?.split_once('/')?;
    (!tag.is_empty() && file == name).then_some(url)
}

/// GitHub serves release files from its own download hosts.
fn may_visit(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url
            .host_str()
            .is_some_and(|host| host == "github.com" || host.ends_with(".githubusercontent.com"))
}

fn client() -> ClientBuilder {
    Client::builder()
        .user_agent("PatchTray")
        .connect_timeout(CONNECT)
        .timeout(STALL)
        .referer(false)
        .redirect(Policy::custom(|next| {
            if next.previous().len() > MAX_REDIRECTS || !may_visit(next.url()) {
                next.error("redirect refused")
            } else {
                next.follow()
            }
        }))
}

fn get(url: Url) -> Result<Response, String> {
    client()
        .https_only(true)
        .build()
        .and_then(|client| client.get(url).send())
        .map_err(|e| offline(&e))
}

// A redirected address can carry a temporary access token, so no message
// repeats an address or the library's own error text.
fn offline(e: &reqwest::Error) -> String {
    if e.is_redirect() {
        "The update moved to an address PatchTray does not accept. Nothing was saved."
    } else {
        "PatchTray could not reach GitHub. Check your internet connection and try again."
    }
    .into()
}

fn accepted(reply: Response) -> Result<Response, String> {
    if reply.status().is_success() {
        Ok(reply)
    } else {
        Err(format!(
            "GitHub could not provide the update right now ({}). Try again later.",
            reply.status().as_u16()
        ))
    }
}

/// Read to the end, at most `limit` bytes. `each` gets the total so far.
fn copy(
    mut from: impl Read,
    limit: u64,
    lost: &str,
    mut each: impl FnMut(&[u8], u64) -> Result<(), String>,
) -> Result<(), String> {
    let mut buffer = vec![0; 64 * 1024];
    let mut total = 0;
    loop {
        let size = match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(size) => size,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(lost.into()),
        };
        total += size as u64;
        if total > limit {
            return Err(TOO_LARGE.into());
        }
        each(&buffer[..size], total)?;
    }
}

/// Copy an installer and check the signature over exactly what was written.
fn copy_verified(
    from: impl Read,
    to: &mut impl Write,
    release: &Release,
    lost: &str,
    mut each: impl FnMut(u64) -> Result<(), String>,
) -> Result<(), String> {
    let mut verifier = release
        .key
        .verify_stream(&release.signature)
        .map_err(|_| UNTRUSTED)?;
    copy(from, MAX_INSTALLER, lost, |chunk, total| {
        verifier.update(chunk);
        to.write_all(chunk).map_err(|e| disk(&e))?;
        each(total)
    })?;
    verifier.finalize().map_err(|_| UNTRUSTED.into())
}

fn within(started: Instant, limit: Duration) -> Result<(), String> {
    if started.elapsed() > limit {
        Err(TOO_SLOW.into())
    } else {
        Ok(())
    }
}
fn going(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err(CANCELLED.into())
    } else {
        Ok(())
    }
}

fn disk(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::AlreadyExists => {
            "A file with that name already exists. Choose another name."
        }
        io::ErrorKind::PermissionDenied => {
            "Windows did not allow PatchTray to write that file. Choose another name or folder."
        }
        io::ErrorKind::StorageFull => "There is not enough free disk space for the installer.",
        _ => "The installer could not be written. Check the drive and try again.",
    }
    .into()
}

/// Notes come from the unsigned feed. Drop control and direction characters
/// that could disguise what the panel says.
fn plain(notes: &str) -> String {
    let hidden = |c: char| {
        c != '\n'
            && (c.is_control()
                || matches!(c,'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{2069}'|'\u{feff}'))
    };
    notes
        .replace('\t', " ")
        .chars()
        .filter(|c| !hidden(*c))
        .take(MAX_NOTES)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Stand-ins for scenes and tests. They reach no network and hold no installer.
#[cfg(any(test, feature = "inspection"))]
pub mod fixture {
    use super::*;
    // The public example from minisign-verify's documentation: a signature
    // over the four bytes "test". No private key is used or needed here.
    pub const KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
    pub const SIGNATURE:&str="untrusted comment: signature from minisign secret key\n\
        RUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=\n\
        trusted comment: timestamp:1556193335\tfile:test\n\
        y/rUw2y8/hOUYjZU71eHp/Wo1KZ40fGy2VJEDl34XMJM+TX48Ss/17u3IvIfbVR1FkZZSNCisQbuQY+bHwhEBg==";
    pub fn release(signature: &str) -> Arc<Release> {
        let version = Version::new(9, 0, 0);
        let url = Url::parse(&format!("{DOWNLOADS}v{version}/{}", file_name(&version))).unwrap();
        Arc::new(Release{version,url,notes:"Adds independent input and output devices.\nFixes a crash when a headset is unplugged.".into(),
            signature:Signature::decode(signature).unwrap(),key:PublicKey::from_base64(KEY).unwrap()})
    }
    #[cfg(test)]
    pub fn package(bytes: &[u8]) -> Arc<Package> {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(bytes).unwrap();
        Arc::new(Package {
            release: release(SIGNATURE),
            file: Mutex::new(file),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{fixture::*, *};
    use rune::AppHandle;
    use rune::{App, AppSpec, Env, Runtime};
    use std::{cell::Cell, fs, net::TcpListener, sync::mpsc};

    // The same crate's example of the older format, which hashes nothing.
    const LEGACY:&str="untrusted comment: signature from minisign secret key\n\
        RWQf6LRCGA9i59SLOFxz6NxvASXDJeRtuZykwQepbDEGt87ig1BNpWaVWuNrm73YiIiJbq71Wi+dP9eKL8OC351vwIasSSbXxwA=\n\
        trusted comment: timestamp:1555779966\tfile:test\n\
        QtKMXWyYcwdpZAlPF7tE2ENJkRd1ujvKjlj1m9RtHTBnZPa5WKU5uWRs5GoP5M/VqE81QFuMKI5k/SfNQUaOAA==";

    fn key() -> PublicKey {
        PublicKey::from_base64(KEY).unwrap()
    }
    fn version(v: &str) -> Version {
        Version::parse(v).unwrap()
    }
    fn link(v: &str) -> String {
        format!("{DOWNLOADS}v{v}/PatchTray-{v}-windows-x64-setup.exe")
    }
    /// The example signature with its comment rewritten to claim another file.
    fn claiming(text: &str, name: &str) -> String {
        STANDARD.encode(text.replace("file:test", &format!("file:{name}")))
    }
    fn feed(v: &str, url: &str, signature: &str) -> Vec<u8> {
        serde_json::json!({"version":"0.5.9","notes":"For the older edition","platforms":{
            "windows-x86_64":{"url":"https://example.invalid/PatchTraySetup.exe","signature":"old"},
            PLATFORM:{"version":v,"url":url,"signature":signature,"notes":"First line\r\nSecond\u{202e} line"},
        }}).to_string().into_bytes()
    }
    fn names(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    #[test]
    fn the_source_is_the_one_released_builds_already_trust() {
        let (endpoint, pinned) = pinned().unwrap();
        assert_eq!(
            endpoint.as_str(),
            "https://github.com/PatchTray/PatchTray/releases/latest/download/latest.json"
        );
        assert_eq!(
            pinned.untrusted_comment(),
            Some("untrusted comment: minisign public key: ED033C690E578AE8")
        );
        assert!(DOWNLOADS.starts_with(endpoint.as_str().split_once("latest/").unwrap().0));
        assert!(pinned != key());
    }

    #[test]
    fn other_editions_and_old_versions_are_never_offered() {
        let name = file_name(&version("9.0.0"));
        let good = claiming(SIGNATURE, &name);
        let current = version("0.6.0-alpha.1");
        for empty in [
            &br#"{"version":"9.0.0","platforms":{"windows-x86_64":{"url":"x","signature":"x"}}}"#[..],
            br#"{"version":"9.0.0"}"#,
            b"{}",
        ] {
            assert!(matches!(
                offer(empty, &current, &key()),
                Ok(Offer::Unpublished)
            ));
        }
        for old in ["0.5.9", "0.6.0-alpha.1", "0.6.0-alpha"] {
            assert!(
                matches!(
                    offer(&feed(old, &link(old), &good), &current, &key()),
                    Ok(Offer::Current)
                ),
                "{old}"
            );
        }
        let Ok(Offer::Newer(found)) =
            offer(&feed("9.0.0", &link("9.0.0"), &good), &current, &key())
        else {
            panic!("no offer")
        };
        assert_eq!(
            (found.version.to_string().as_str(), found.notes.as_str()),
            ("9.0.0", "First line\nSecond line")
        );
        for bad in [
            &b"<html>"[..],
            b"[]",
            br#"{"platforms":{"windows-x86_64-rune":{}}}"#,
        ] {
            assert_eq!(
                offer(bad, &current, &key()).err().as_deref(),
                Some(UNREADABLE)
            );
        }
        for bad in ["", "9", "v9.0.0", "9.0.0+build"] {
            assert_eq!(
                offer(&feed(bad, &link(bad), &good), &current, &key())
                    .err()
                    .as_deref(),
                Some(UNREADABLE),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_shared_version_brings_its_notes_along() {
        let name = file_name(&version("9.0.0"));
        let text=serde_json::json!({"version":"9.0.0","notes":"Shared","platforms":{PLATFORM:{"url":link("9.0.0"),"signature":claiming(SIGNATURE,&name)}}}).to_string();
        let Ok(Offer::Newer(found)) = offer(text.as_bytes(), &version("0.6.0"), &key()) else {
            panic!("no offer")
        };
        assert_eq!(found.notes, "Shared");
    }

    #[test]
    fn an_offer_needs_a_signature_for_this_very_file_from_the_pinned_key() {
        let current = version("0.6.0");
        let name = file_name(&version("9.0.0"));
        let refused = |signature: &str, key: &PublicKey| {
            offer(&feed("9.0.0", &link("9.0.0"), signature), &current, key).err()
        };
        assert_eq!(
            refused(&claiming(SIGNATURE, "PatchTraySetup.exe"), &key()).as_deref(),
            Some(UNTRUSTED)
        );
        assert_eq!(
            refused(
                &claiming(SIGNATURE, "PatchTray-8.0.0-windows-x64-setup.exe"),
                &key()
            )
            .as_deref(),
            Some(UNTRUSTED)
        );
        assert_eq!(
            refused(&claiming(LEGACY, &name), &key()).as_deref(),
            Some(UNTRUSTED)
        );
        assert_eq!(
            refused(&claiming(SIGNATURE, &name), &pinned().unwrap().1).as_deref(),
            Some(UNTRUSTED)
        );
        assert_eq!(refused("not base64", &key()).as_deref(), Some(UNREADABLE));
        assert_eq!(refused("", &key()).as_deref(), Some(UNREADABLE));
    }

    #[test]
    fn only_the_named_file_in_the_public_repository_is_downloaded() {
        let name = file_name(&version("9.0.0"));
        assert!(asset(&link("9.0.0"), &name).is_some());
        for bad in [
            format!("http://github.com/PatchTray/PatchTray/releases/download/v9.0.0/{name}"),
            format!("https://github.com.example.com/PatchTray/PatchTray/releases/download/v9.0.0/{name}"),
            format!("https://github.com@example.com/PatchTray/PatchTray/releases/download/v9.0.0/{name}"),
            format!("https://user@github.com/PatchTray/PatchTray/releases/download/v9.0.0/{name}"),
            format!("https://github.com:8443/PatchTray/PatchTray/releases/download/v9.0.0/{name}"),
            format!("https://github.com/Other/PatchTray/releases/download/v9.0.0/{name}"),
            format!("{DOWNLOADS}../../../../Other/PatchTray/releases/download/v9.0.0/{name}"),
            format!("{DOWNLOADS}%2e%2e/%2e%2e/x/v9.0.0/{name}"),
            format!("{DOWNLOADS}v9.0.0/extra/{name}"),
            format!("{DOWNLOADS}/{name}"),
            format!("{DOWNLOADS}v9.0.0/{name}?x=1"),
            format!("{DOWNLOADS}v9.0.0/{name}#x"),
            format!("{DOWNLOADS}v9.0.0/PatchTraySetup.exe"),
            "file:///C:/Windows/notepad.exe".into(),String::new(),
        ] {assert!(asset(&bad,&name).is_none(),"{bad}");}

        let visit = |url: &str| may_visit(&Url::parse(url).unwrap());
        assert!(
            visit("https://release-assets.githubusercontent.com/a?token=b")
                && visit(&link("9.0.0"))
        );
        for bad in [
            "http://github.com/a",
            "https://githubusercontent.com.example.com/a",
            "https://evilgithubusercontent.com/a",
            "https://127.0.0.1/a",
            "https://github.com:444/a",
        ] {
            assert!(!visit(bad), "{bad}");
        }
    }

    #[test]
    fn only_the_exact_signed_bytes_pass() {
        let run = |bytes: &[u8], signature: &str| {
            let mut out = Vec::new();
            copy_verified(bytes, &mut out, &release(signature), LOST, |_| Ok(())).map(|()| out)
        };
        assert_eq!(run(b"test", SIGNATURE).unwrap(), b"test");
        for bad in [&b"Test"[..], b"tes", b"test\0", b""] {
            assert_eq!(run(bad, SIGNATURE).unwrap_err(), UNTRUSTED);
        }
        // A feed that relabels a genuine signature passes the first look only.
        let relabelled = SIGNATURE.replace(
            "file:test",
            &format!("file:{}", file_name(&version("9.0.0"))),
        );
        assert_eq!(run(b"test", &relabelled).unwrap_err(), UNTRUSTED);
        assert_eq!(run(b"test", LEGACY).unwrap_err(), UNTRUSTED);
    }

    #[test]
    fn reading_stops_at_the_limit_at_a_failure_and_on_request() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("https://secret.invalid/?token=1"))
            }
        }
        assert!(copy(io::repeat(1).take(100_000), 100_000, LOST, |_, _| Ok(())).is_ok());
        assert_eq!(
            copy(io::repeat(1), 100_000, LOST, |_, _| Ok(())).unwrap_err(),
            TOO_LARGE
        );
        assert_eq!(copy(Broken, 10, LOST, |_, _| Ok(())).unwrap_err(), LOST);
        let cancel = AtomicBool::new(true);
        assert_eq!(
            copy(io::repeat(1), u64::MAX, LOST, |_, _| going(&cancel)).unwrap_err(),
            CANCELLED
        );
        assert_eq!(
            copy(io::repeat(1), u64::MAX, LOST, |_, _| within(
                Instant::now(),
                Duration::ZERO
            ))
            .unwrap_err(),
            TOO_SLOW
        );
    }

    #[test]
    fn saving_is_complete_or_leaves_the_folder_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Setup é.exe");
        let go = AtomicBool::new(false);
        let good = package(b"test");

        store(&good, &path, false, &go, mark).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"test");
        assert!(!fs::metadata(&path).unwrap().permissions().readonly());

        // Without consent the file stays. With it, the same download works again.
        fs::write(&path, b"mine").unwrap();
        assert_eq!(
            store(&good, &path, false, &go, mark).unwrap_err(),
            disk(&io::ErrorKind::AlreadyExists.into())
        );
        assert_eq!(fs::read(&path).unwrap(), b"mine");
        assert_eq!(
            store(&package(b"evil"), &path, true, &go, mark).unwrap_err(),
            UNTRUSTED
        );
        assert_eq!(
            store(&good, &path, true, &AtomicBool::new(true), mark).unwrap_err(),
            CANCELLED
        );
        assert_eq!(fs::read(&path).unwrap(), b"mine");
        store(&good, &path, true, &go, mark).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"test");

        fs::create_dir(dir.path().join("folder.exe")).unwrap();
        assert!(store(&good, &dir.path().join("folder.exe"), true, &go, mark).is_err());
        assert!(store(&good, &dir.path().join("missing/a.exe"), false, &go, mark).is_err());
        let mut left = names(dir.path());
        left.sort();
        assert_eq!(left, ["Setup é.exe", "folder.exe"]);
    }

    fn stream(path: &Path, name: &str) -> PathBuf {
        let mut path = path.as_os_str().to_owned();
        path.push(name);
        path.into()
    }

    #[test]
    fn a_saved_installer_is_marked_as_downloaded_and_says_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let (path, twin) = (dir.path().join("setup.exe"), dir.path().join("twin.exe"));
        let go = AtomicBool::new(false);
        let good = package(b"test");

        // The file being replaced claims to be local and shares its data with
        // a hard link. The new file takes the name only.
        fs::write(&path, b"mine").unwrap();
        fs::write(
            stream(&path, MARK_STREAM),
            b"[ZoneTransfer]\r\nZoneId=0\r\n",
        )
        .unwrap();
        fs::write(stream(&path, ":extra"), b"old").unwrap();
        fs::hard_link(&path, &twin).unwrap();
        store(&good, &path, true, &go, mark).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"test");
        assert_eq!(
            fs::read(stream(&path, MARK_STREAM)).unwrap(),
            b"[ZoneTransfer]\r\nZoneId=3\r\n"
        );
        assert!(fs::read(stream(&path, ":extra")).is_err());
        assert_eq!(fs::read(&twin).unwrap(), b"mine");
        assert_eq!(
            fs::read(stream(&twin, MARK_STREAM)).unwrap(),
            b"[ZoneTransfer]\r\nZoneId=0\r\n"
        );

        // Windows lets only some accounts create symbolic links.
        let link = dir.path().join("link.exe");
        if std::os::windows::fs::symlink_file(&twin, &link).is_ok() {
            store(&good, &link, true, &go, mark).unwrap();
            assert!(!link.symlink_metadata().unwrap().file_type().is_symlink());
            assert_eq!(fs::read(&twin).unwrap(), b"mine");
        }
    }

    #[test]
    fn nothing_is_saved_where_the_mark_cannot_be_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("setup.exe");
        let go = AtomicBool::new(false);
        let good = package(b"test");
        let refuse = |_: &File, _: &Path| Err(UNMARKED.to_owned());
        assert_eq!(
            store(&good, &path, false, &go, refuse).unwrap_err(),
            UNMARKED
        );
        assert!(names(dir.path()).is_empty());
        fs::write(&path, b"mine").unwrap();
        assert_eq!(
            store(&good, &path, true, &go, refuse).unwrap_err(),
            UNMARKED
        );
        assert_eq!(
            (names(dir.path()).len(), fs::read(&path).unwrap()),
            (1, b"mine".to_vec())
        );

        assert!(keeps_marks(&File::open(&path).unwrap()));
        let device = File::open("NUL").unwrap();
        assert!(!keeps_marks(&device));
        assert_eq!(mark(&device, &path).unwrap_err(), UNMARKED);
        assert!(fs::read(stream(&path, MARK_STREAM)).is_err());
    }

    #[test]
    fn a_partial_file_is_marked_first_and_cannot_be_swapped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("setup.exe");
        let seen = Cell::new(false);
        store(
            &package(b"test"),
            &path,
            false,
            &AtomicBool::new(false),
            |file, name| {
                mark(file, name)?;
                assert_eq!(fs::read(name).unwrap(), b"");
                assert_eq!(fs::read(stream(name, MARK_STREAM)).unwrap(), MARK);
                assert!(fs::write(name, b"evil").is_err() && fs::remove_file(name).is_err());
                assert!(fs::rename(name, dir.path().join("moved")).is_err());
                assert!(!path.exists());
                seen.set(true);
                Ok(())
            },
        )
        .unwrap();
        assert!(seen.get() && names(dir.path()) == ["setup.exe"]);
        assert_eq!(fs::read(&path).unwrap(), b"test");
    }

    #[test]
    fn a_failure_returns_to_a_step_the_user_can_retry() {
        let mut u = Updates {
            step: Step::Checking,
            ..Default::default()
        };
        u.checked(Err("offline".into()));
        assert!(
            matches!(u.step, Step::Idle) && u.problem.as_deref() == Some("offline") && !u.busy()
        );

        let next = release(SIGNATURE);
        u.step = Step::Downloading {
            release: next.clone(),
            received: 1,
            total: None,
        };
        assert!(u.busy());
        u.downloaded(next.clone(), Err("lost".into()));
        assert!(matches!(u.step, Step::Available(_)) && u.button() == DOWNLOAD);

        let ready = package(b"test");
        u.saved(ready.clone(), Err("full".into()));
        assert!(matches!(u.step, Step::Ready(_)) && u.problem.is_some());
        u.saved(ready.clone(), Ok(None));
        assert!(matches!(u.step, Step::Ready(_)) && u.problem.is_none());
        u.saved(ready, Ok(Some("C:/a.exe".into())));
        assert!(matches!(u.step, Step::Saved { .. }) && u.button() == CHECK);
    }

    #[test]
    fn cancelling_stops_the_worker_and_outdates_its_answer() {
        let mut u = Updates::default();
        assert!(!u.cancel_download());
        let (attempt, cancel) = u.begin();
        u.step = Step::Downloading {
            release: release(SIGNATURE),
            received: 1,
            total: Some(4),
        };
        assert!(u.cancel_download());
        assert!(cancel.load(Ordering::Acquire) && u.attempt != attempt);
        assert!(matches!(u.step, Step::Available(_)) && u.problem.is_none());
        assert!(!u.begin().1.load(Ordering::Acquire));
    }

    const SECOND: Duration = Duration::from_secs(1);

    fn opted_in() -> Updates {
        let mut u = Updates::default();
        u.follow(true);
        u
    }
    fn newer() -> Result<Offer, String> {
        Ok(Offer::Newer(release(SIGNATURE)))
    }
    fn never() -> Result<Offer, String> {
        panic!("this check must not run")
    }

    #[test]
    fn quiet_checks_follow_the_launch_and_then_every_four_hours() {
        let mut now = Instant::now();
        let mut off = Updates::default();
        assert_eq!(off.turn(now, false), Turn::Rest);
        assert!(off.quiet.due.is_none());

        let mut u = opted_in();
        assert_eq!(u.turn(now, false), Turn::Wait(SETTLE));
        now += SETTLE;
        for _ in 0..3 {
            assert_eq!(u.turn(now, false), Turn::Check);
            let ticket = u.quiet.start();
            assert_eq!(u.turn(now, false), Turn::Rest);
            u.quiet.answered(ticket, Ok(Offer::Current), now);
            assert!(matches!(u.step, Step::Idle) && !u.has_offer());
            assert_eq!(u.turn(now, false), Turn::Wait(LOOK));
            assert_eq!(u.turn(now + EVERY - SECOND, false), Turn::Wait(SECOND));
            now += EVERY;
        }
    }

    #[test]
    fn quiet_failures_wait_longer_each_time_and_say_nothing() {
        let mut now = Instant::now();
        let mut u = opted_in();
        u.problem = Some("From the user's own check.".into());
        for wait in [RETRIES[0], RETRIES[1], RETRIES[2], EVERY, EVERY] {
            let ticket = u.quiet.start();
            u.quiet.answered(ticket, Err("offline".into()), now);
            assert_eq!(u.quiet.due, Some(now + wait));
            now += wait;
            assert_eq!(u.turn(now, false), Turn::Check);
        }
        let ticket = u.quiet.start();
        u.quiet.answered(ticket, Ok(Offer::Unpublished), now);
        assert!(matches!(u.step, Step::Idle));
        assert_eq!(u.problem.as_deref(), Some("From the user's own check."));

        let ticket = u.quiet.start();
        u.quiet.answered(ticket, Err("offline".into()), now);
        assert_eq!(u.quiet.due, Some(now + RETRIES[0]));
    }

    #[test]
    fn a_long_sleep_leads_to_one_check_once_the_network_is_back() {
        let start = Instant::now();
        let mut u = opted_in();
        u.quiet.reached(start);
        let woke = start + EVERY * 6;
        assert_eq!(u.turn(woke, false), Turn::Wait(SETTLE));
        assert_eq!(u.turn(woke + SECOND, false), Turn::Wait(SETTLE - SECOND));
        assert_eq!(u.turn(woke + SETTLE, false), Turn::Check);
        let ticket = u.quiet.start();
        u.quiet.answered(ticket, Ok(Offer::Current), woke + SETTLE);
        assert_eq!(u.quiet.due, Some(woke + SETTLE + EVERY));
    }

    #[test]
    fn a_quiet_offer_never_replaces_the_users_step() {
        let now = Instant::now();
        let offer = release(SIGNATURE);
        for step in [
            Step::Checking,
            Step::Available(offer.clone()),
            Step::Downloading {
                release: offer.clone(),
                received: 1,
                total: None,
            },
            Step::Ready(package(b"test")),
            Step::Saving(package(b"test")),
            Step::Saved {
                version: version("9.0.0"),
                path: "C:/a.exe".into(),
            },
        ] {
            let mut u = opted_in();
            let before = std::mem::discriminant(&step);
            u.step = step;
            u.quiet.due = Some(now);
            u.quiet.found = Some(offer.clone());
            assert_eq!(u.turn(now, false), Turn::Rest, "{}", u.headline());
            assert!(std::mem::discriminant(&u.step) == before);
        }

        // With the panel open the buttons stay put. The offer waits.
        let mut u = opted_in();
        u.quiet.due = Some(now);
        assert_eq!(u.turn(now, true), Turn::Rest);
        let ticket = u.quiet.start();
        u.quiet.answered(ticket, newer(), now);
        assert_eq!(u.turn(now, true), Turn::Rest);
        assert!(matches!(u.step, Step::Idle) && !u.has_offer());
        assert_eq!(u.turn(now, false), Turn::Offered);
        assert!(matches!(u.step, Step::Available(_)) && u.has_offer());
        assert_eq!(u.turn(now + EVERY, false), Turn::Rest);
    }

    #[test]
    fn a_users_check_opting_out_and_quitting_outdate_a_quiet_one() {
        let now = Instant::now();
        let leave: [fn(&mut Updates); 3] = [
            |u| {
                u.begin();
            },
            |u| u.follow(false),
            |u| u.stop(),
        ];
        for leave in leave {
            let mut u = opted_in();
            let ticket = u.quiet.start();
            leave(&mut u);
            u.follow(true);
            let next = u.quiet.start();
            u.quiet.answered(ticket, newer(), now);
            assert!(u.quiet.found.is_none() && u.quiet.running == Some(next));

            // An offer that was never shown is looked up again later.
            u.quiet.answered(next, newer(), now);
            leave(&mut u);
            u.follow(true);
            assert_eq!(u.turn(now, false), Turn::Wait(SETTLE));
            assert!(matches!(u.step, Step::Idle));
        }

        // The user's own answer counts, so the next quiet check waits its turn.
        let mut u = opted_in();
        u.checked(Ok(Offer::Current));
        assert_eq!(u.turn(now, false), Turn::Wait(LOOK));
        u.follow(false);
        u.follow(true);
        assert_eq!(u.turn(now, false), Turn::Wait(LOOK));

        // Opting out hides the link and leaves the panel as it was.
        u.step = Step::Available(release(SIGNATURE));
        assert!(u.has_offer());
        u.follow(false);
        assert!(!u.has_offer() && matches!(u.step, Step::Available(_)));
    }

    /// One canned reply on this computer's loopback address.
    fn reply(text: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/", listener.local_addr().unwrap());
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream.write_all(text.as_bytes());
        });
        address
    }

    #[test]
    fn the_connection_refuses_plain_http_and_foreign_redirects() {
        let local = |text| client().no_proxy().build().unwrap().get(reply(text)).send();
        let moved=local("HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:9/?token=secret\r\nContent-Length: 0\r\n\r\n").unwrap_err();
        assert!(moved.is_redirect() && !offline(&moved).contains("token"));
        let busy =
            accepted(local("HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n").unwrap()).unwrap_err();
        assert!(busy.contains("503"));
        let short = local("HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\ntest").unwrap();
        assert_eq!(copy(short, 100, LOST, |_, _| Ok(())).unwrap_err(), LOST);
        // The same server answers `local`, so only the HTTPS rule can refuse it.
        assert!(
            get(Url::parse(&reply("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")).unwrap())
                .is_err()
        );
    }

    #[test]
    fn the_published_example_matches_what_the_app_reads() {
        let text = include_str!("../packaging/rune/updates/latest.example.json");
        let example: Value = serde_json::from_str(text).unwrap();
        let entry = &example["platforms"][PLATFORM];
        let next = version(entry["version"].as_str().unwrap());
        assert!(asset(entry["url"].as_str().unwrap(), &file_name(&next)).is_some());
        // Its placeholder signature must never be mistaken for a real one.
        assert_eq!(
            offer(text.as_bytes(), &version("0.1.0"), &key())
                .err()
                .as_deref(),
            Some(UNREADABLE)
        );
        assert!(example["platforms"]["windows-x86_64"]["url"].is_string());
    }

    /// The real view and queue with no window, network, settings or engine.
    fn live() -> (Runtime<State>, AppHandle<State>) {
        let app = App::new(AppSpec::new(
            "PatchTray update tests",
            (900., 700.),
            State::default,
            crate::ui::view,
        ));
        let handle = app.handle();
        let held = handle.clone();
        let mut rt = app
            .init(move || State {
                handle: Some(held.into()),
                dialog: Dialog::Updates,
                ..State::default()
            })
            .on_key_capture(State::key_first)
            .headless_runtime((900., 700.), Env::new(true, 1.));
        rt.frame(0.);
        (rt, handle)
    }
    fn until(rt: &mut Runtime<State>, ready: impl Fn(&State) -> bool) {
        let started = Instant::now();
        while !ready(&rt.state) {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "stuck at {}",
                rt.state.updates.headline()
            );
            rt.frame(started.elapsed().as_secs_f64());
            thread::sleep(Duration::from_millis(4));
        }
    }

    #[test]
    fn the_worker_answers_even_after_a_panic() {
        let (mut rt, handle) = live();
        let (go, wait) = mpsc::channel();
        handle.update(move |s, tx| {
            s.update_work(
                tx,
                Step::Checking,
                move |_| {
                    wait.recv().unwrap();
                    Ok(Offer::Current)
                },
                Updates::checked,
            )
        });
        until(&mut rt, |s| matches!(s.updates.step, Step::Checking));
        go.send(()).unwrap();
        until(&mut rt, |s| matches!(s.updates.step, Step::Current));

        handle.update(|s, tx| {
            s.update_work(
                tx,
                Step::Checking,
                |_| -> Result<Offer, String> { panic!("expected by this test") },
                Updates::checked,
            )
        });
        until(&mut rt, |s| s.updates.problem.is_some());
        assert!(!rt.state.updates.busy() && !rt.state.error);

        // With the dialog closed, the main window shows the outcome instead.
        rt.state.dialog = Dialog::None;
        handle.update(|s, tx| {
            s.update_work(
                tx,
                Step::Checking,
                |_| Err("No connection.".into()),
                Updates::checked,
            )
        });
        until(&mut rt, |s| s.error);
        assert_eq!(rt.state.message, "No connection.");
    }

    /// Run one poll in the real queue, which supplies the transaction.
    fn polled(
        rt: &mut Runtime<State>,
        handle: &AppHandle<State>,
        poll: impl FnOnce(&mut State, &mut Tx) -> bool + Send + 'static,
    ) -> bool {
        let (tell, told) = mpsc::channel();
        handle.update(move |s, tx| tell.send(poll(s, tx)).unwrap());
        let started = Instant::now();
        loop {
            rt.frame(started.elapsed().as_secs_f64());
            if let Ok(changed) = told.try_recv() {
                return changed;
            }
            assert!(started.elapsed() < Duration::from_secs(10), "no poll");
            thread::sleep(Duration::from_millis(4));
        }
    }
    fn poll(
        rt: &mut Runtime<State>,
        handle: &AppHandle<State>,
        now: Instant,
        look: impl FnOnce() -> Result<Offer, String> + Send + 'static,
    ) -> bool {
        polled(rt, handle, move |s, tx| s.poll_quiet(now, tx, look))
    }

    #[test]
    fn a_quiet_check_changes_the_offer_and_nothing_else() {
        let (mut rt, handle) = live();
        rt.state.ready = true;
        rt.state.dialog = Dialog::None;
        rt.state.settings.preferences.native.check_for_updates = true;
        let focus = |rt: &Runtime<State>| rt.elements().into_iter().find(|e| e.focused)?.key;
        let calm = |s: &State| {
            s.dialog == Dialog::None
                && s.message.is_empty()
                && !s.error
                && s.announcements.is_empty()
        };
        let start = Instant::now();
        assert!(!poll(&mut rt, &handle, start, never));
        let before = focus(&rt);

        assert!(!poll(&mut rt, &handle, start + SETTLE, || Err(
            "offline".into()
        )));
        until(&mut rt, |s| s.updates.quiet.misses == 1);
        let due = rt.state.updates.quiet.due.unwrap();
        assert!(!poll(&mut rt, &handle, due, || -> Result<Offer, String> {
            panic!("expected by this test")
        }));
        until(&mut rt, |s| s.updates.quiet.misses == 2);
        assert!(calm(&rt.state) && rt.state.updates.problem.is_none());
        assert!(matches!(rt.state.updates.step, Step::Idle));

        let due = rt.state.updates.quiet.due.unwrap();
        assert!(!poll(&mut rt, &handle, due, newer));
        until(&mut rt, |s| s.updates.quiet.found.is_some());
        assert!(poll(&mut rt, &handle, due, never));
        assert!(rt.state.updates.has_offer() && calm(&rt.state));
        assert_eq!(focus(&rt), before);
        assert!(!poll(&mut rt, &handle, due + EVERY, never));
    }

    #[test]
    fn quiet_checks_need_consent_a_ready_window_and_a_real_one() {
        let (mut rt, handle) = live();
        let now = Instant::now();
        rt.state.dialog = Dialog::None;
        rt.state.ready = true;
        rt.state.updates.quiet.due = Some(now);
        assert!(!poll(&mut rt, &handle, now, never));
        assert!(!rt.state.updates.quiet.on);

        rt.state.settings.preferences.native.check_for_updates = true;
        rt.state.ready = false;
        assert!(!poll(&mut rt, &handle, now, never));
        rt.state.ready = true;
        rt.state.closing = true;
        assert!(!poll(&mut rt, &handle, now, never));
        rt.state.closing = false;
        let held = rt.state.handle.take();
        assert!(!poll(&mut rt, &handle, now, never));
        rt.state.handle = held;

        // The public entry holds the real request, so tests stop before it.
        assert!(!polled(&mut rt, &handle, move |s, tx| s.poll_updates(now, tx)));
        assert!(rt.state.updates.quiet.running.is_none());
    }

    #[test]
    fn cancel_wins_over_an_answer_already_on_its_way() {
        let (mut rt, handle) = live();
        let (go, wait) = mpsc::channel::<()>();
        let (tell, told) = mpsc::channel();
        let (item, back) = (release(SIGNATURE), release(SIGNATURE));
        handle.update(move |s, tx| {
            s.update_work(
                tx,
                Step::Downloading {
                    release: item,
                    received: 0,
                    total: None,
                },
                move |job| {
                    job.report(3, Some(9));
                    wait.recv().unwrap();
                    tell.send(going(&job.cancel).is_err()).unwrap();
                    Err("late".into())
                },
                |u, result| u.downloaded(back, result),
            )
        });
        until(&mut rt, |s| {
            matches!(
                s.updates.step,
                Step::Downloading {
                    received: 3,
                    total: Some(9),
                    ..
                }
            )
        });
        handle.update(|s, tx| s.cancel_update(tx));
        until(&mut rt, |s| matches!(s.updates.step, Step::Available(_)));
        go.send(()).unwrap();
        assert!(told.recv().unwrap());

        // The next answer is queued behind the late one, so both have landed.
        handle.update(|s, tx| {
            s.update_work(
                tx,
                Step::Checking,
                |_| {
                    thread::sleep(Duration::from_millis(50));
                    Ok(Offer::Current)
                },
                Updates::checked,
            )
        });
        until(&mut rt, |s| matches!(s.updates.step, Step::Current));
        assert!(rt.state.updates.problem.is_none());
    }

    #[test]
    fn a_refused_folder_keeps_the_download_for_another_try() {
        let (mut rt, handle) = live();
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = (dir.path().join("first.exe"), dir.path().join("second.exe"));
        let ready = package(b"test");
        let save = |path: PathBuf, allowed: bool| {
            let (package, back) = (ready.clone(), ready.clone());
            handle.update(move |s, tx| {
                s.update_work(
                    tx,
                    Step::Saving(back.clone()),
                    move |job| {
                        store(&package, &path, false, &job.cancel, |file, name| {
                            if allowed {
                                mark(file, name)
                            } else {
                                Err(UNMARKED.into())
                            }
                        })?;
                        Ok(Some(path))
                    },
                    |u, result| u.saved(back, result),
                )
            });
        };
        save(first.clone(), false);
        until(&mut rt, |s| s.updates.problem.is_some());
        assert!(
            matches!(rt.state.updates.step, Step::Ready(_))
                && rt.state.updates.problem.as_deref() == Some(UNMARKED)
        );
        save(second.clone(), true);
        until(
            &mut rt,
            |s| matches!(&s.updates.step,Step::Saved{path,..} if *path==second),
        );
        assert_eq!(names(dir.path()), ["second.exe"]);
        assert_eq!(fs::read(stream(&second, MARK_STREAM)).unwrap(), MARK);
    }
}
