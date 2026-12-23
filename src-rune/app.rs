//! The only owner of the editable session. Long-running work comes back
//! through Rune's UI queue. The JUCE callback never calls this module.
use crate::{
    audio_config::{AudioDeviceConfig, DeviceCapabilities},
    controls,
    devices::Picker,
    editor::Editor,
    engine::{self, Host, Profile},
    graph::{self, Graph, Kind},
    levels::{Binding, Levels},
    library::{self, Plugin},
    license_manager::LicenseInfo,
    mapping,
    parameters::Parameters,
    plugin_probe::PluginQuarantineRecord,
    preset_policy, runtime,
    settings::AppSettings,
    shell::{self, ShellHandle, ShellRequest},
    state::{self, ApplyAudioSessionRequest, MidiInputDescriptor},
    storage, ui,
};
use rune::{
    App, AppHandle, AppSpec, Key, KeyEvent, LiveRegion, TextEdit, Tx, Waker, WindowOptions,
};
use serde_json::Value;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

mod audio;

/// Rune retains each distinct unkeyed deadline. Meter frames can arrive
/// many times per second, so each reason to poll owns one replaceable timer.
pub(crate) mod wake {
    use rune::WakeKey;
    pub const OPEN: WakeKey = WakeKey::new(1);
    pub const START: WakeKey = WakeKey::new(2);
    pub const STOP: WakeKey = WakeKey::new(3);
    pub const PROBE: WakeKey = WakeKey::new(4);
    pub const RESCAN: WakeKey = WakeKey::new(5);
    pub const MIDI: WakeKey = WakeKey::new(6);
    pub const GAIN: WakeKey = WakeKey::new(7);
    pub const NOTICE: WakeKey = WakeKey::new(8);
    pub const HEADPHONES: WakeKey = WakeKey::new(9);
    pub const UPDATE: WakeKey = WakeKey::new(10);
}
mod edit;
mod routes;
mod saved;
mod startup;
pub(crate) mod support;
pub use edit::PAGE;
pub(crate) mod account;
mod events;
mod faults;
mod files;
pub mod headphones;
mod midi;
#[cfg(test)]
mod tests;
mod unsaved;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    #[default]
    Library,
    Routing,
    Presets,
    Midi,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialog {
    #[default]
    None,
    Devices,
    MatchChannels,
    Preferences,
    Save,
    Rename,
    Delete,
    Discard,
    Help,
    License,
    Quarantine,
    Shortcuts,
    Learn,
    Start,
    Quit,
    Overwrite,
    PartialSave,
    OpenOffline,
    Pages,
    Updates,
    About,
    Notices,
    Headphones,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    #[default]
    Stopped,
    Applying,
    Live,
    Stopping,
    Lost,
}

#[derive(Default)]
pub struct Session {
    pub status: Status,
    pub generation: u64,
    pub cancelling: Arc<AtomicBool>,
    pub running: bool,
    pub pending: bool,
    pub changed: bool,
    pub hosted: bool,
    pub replacing: bool,
    pub capturing: bool,
    pub committed: Option<Graph>,
    pub rate: u32,
    pub buffer: u32,
    pub latency: Option<f64>,
    pub device: Option<AudioDeviceConfig>,
    pub caps: Option<DeviceCapabilities>,
    pub input_gain: f64,
    pub output_gain: f64,
    pub start: Option<StartRequest>,
    switch_after_stop: Option<StartRequest>,
    stop_deadline: Option<Instant>,
    queued: Option<saved::SavedStart>,
    pub pending_state: Option<Value>,
    pub deferred_edit: bool,
    pub restore_level: Option<(f64, f64)>,
    pub startup_format: bool,
    pub reviewed_layout: bool,
    pub plugin_latency: u32,
    pub failed_plugin: Option<(String, String, String)>,
}

#[derive(Clone)]
pub struct StartRequest {
    pub device: AudioDeviceConfig,
    pub caps: DeviceCapabilities,
    pub draft: bool,
    pub listen: bool,
    pub plan: Option<crate::remap::Plan>,
    /// Loading an existing document keeps both it and the live graph intact
    /// until its channel proposal has been accepted by the engine.
    pub incoming: Option<(String, Graph)>,
    pub revision: u64,
}

impl Session {
    /// A driver timeout is not evidence that a stream has stopped. Keep
    /// the engine reserved until an actual Stopped event, but allow retry.
    pub fn stop_unconfirmed(&self) -> bool {
        self.status == Status::Stopping && self.stop_deadline.is_none()
    }

    pub fn total_latency(&self) -> Option<f64> {
        self.latency
            .filter(|_| self.rate > 0)
            .map(|ms| ms + 1000. * self.plugin_latency as f64 / self.rate as f64)
    }
}

pub enum AfterSave {
    Quit,
    Switch(Option<String>),
}

/// What a save may do to a preset file that is already there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overwrite {
    Never,
    /// Replace only the version this patch was opened from or last saved as.
    OwnVersion,
    /// The user agreed to lose whatever the file holds.
    Agreed,
}

/// A save that waits until the user agrees to replace a file that is not the
/// version this patch came from.
pub struct HeldSave {
    pub conflict: storage::Conflict,
    pub with_capture: bool,
    pub switch_held: bool,
}

#[derive(Default)]
pub struct Files {
    pub choosing_folder: bool,
    pub after_save: Option<AfterSave>,
    pub retry: Option<(String, Overwrite)>,
    /// Set while `Dialog::Overwrite` asks because of a conflict on disk.
    pub held_save: Option<HeldSave>,
    pub failed_load: Option<String>,
    pub open_stopped: Option<String>,
    pub changing_startup: bool,
    pub presets: Vec<String>,
    pub current: Option<String>,
    pub target: String,
    pub name: TextEdit,
    pub pending: bool,
    pub plugins: Vec<Plugin>,
    pub index: SearchResults,
    pub filter: TextEdit,
    pub quarantine: Vec<PluginQuarantineRecord>,
    pub scanning: bool,
    pub found: usize,
    pub page: usize,
    pub selected_plugin: Option<String>,
    pub scan_id: u64,
    pub cancel: Arc<AtomicBool>,
    pub save_version: u64,
    pub saved_version: u64,
    pub saving: bool,
    /// The latest request to quit or replace the document.
    pub leaving: u64,
    /// The document and plug-in revision the user agreed to discard.
    pub discarded: Option<(u64, u64)>,
    /// A replacement that was confirmed before it had to offer a save, and
    /// whether the start at a low level was confirmed as well.
    pub staged: Option<(StartRequest, bool)>,
}

#[derive(Default)]
pub struct Controllers {
    pub filter: TextEdit,
    pub inputs: Vec<MidiInputDescriptor>,
    pub learn: mapping::Learn,
    pub monitor: mapping::Monitor,
    pub params: mapping::Params,
    pub confirm: Option<mapping::Change>,
}

pub struct State {
    pub(crate) opening: Option<startup::Opening>,
    pub frame: Option<crate::placement::Frame>,
    pub host: Option<Host>,
    pub handle: Option<AppHandle<Self>>,
    pub shell: Option<ShellHandle>,
    pub settings: AppSettings,
    pub license: LicenseInfo,
    pub account: account::AccountExtras,
    pub updates: crate::updates::Updates,
    pub support: support::Support,
    pub key: TextEdit,
    pub email: TextEdit,
    pub code: TextEdit,
    pub recovering: bool,
    pub licensing: bool,
    pub picker: Picker,
    pub input_search: TextEdit,
    pub output_search: TextEdit,
    pub editor: Editor,
    pub session: Session,
    pub(crate) faults: faults::Faults,
    pub headphones: headphones::Monitor,
    pub files: Files,
    pub panel: Panel,
    pub dialog: Dialog,
    pub after_discard: Option<String>,
    pub sidebar: bool,
    pub inspector: bool,
    /// The destination list replaces the source control in compact layouts.
    pub(crate) focus_route: Option<String>,
    pub params: Parameters,
    pub pages: crate::pages::Pages,
    pub param_page: usize,
    pub param_search: TextEdit,
    pub shown_filter: String,
    pub param_index: SearchResults,
    pub levels: Levels,
    pub inserts: crate::insert_advice::InsertAdvice,
    pub insert_warnings: Vec<String>,
    pub midi: Controllers,
    pub message: String,
    pub show_startup_settings: bool,
    pub error: bool,
    pub(crate) announcements: Vec<(String, LiveRegion)>,
    pub(crate) notice_focused: bool,
    pub ready: bool,
    pub time: f64,
    pub probe_deadline: Option<Instant>,
    pub first_catalog: bool,
    pub closing: bool,
    pub recording: Option<(crate::shortcuts::Command, usize)>,
    pub clipboard: Option<Graph>,
    pub minimap: bool,
    pub contrast: bool,
    pub renaming_node: bool,
    pub advanced: bool,
    pub rescan_at: Option<Instant>,
    pub notice_expiry: Option<Instant>,
    pub gain_write_at: Option<Instant>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            frame: None,
            opening: None,
            host: None,
            handle: None,
            shell: None,
            settings: AppSettings::default(),
            license: LicenseInfo::free(),
            account: Default::default(),
            updates: Default::default(),
            support: Default::default(),
            key: TextEdit::new("").secure(),
            email: TextEdit::new(""),
            code: TextEdit::new("").secure(),
            input_search: TextEdit::new(""),
            output_search: TextEdit::new(""),
            recovering: false,
            licensing: false,
            picker: Picker::default(),
            editor: Editor::default(),
            session: Session::default(),
            faults: Default::default(),
            headphones: Default::default(),
            files: Files::default(),
            panel: Panel::Library,
            dialog: Dialog::None,
            after_discard: None,
            sidebar: true,
            inspector: false,
            focus_route: None,
            params: Parameters::default(),
            pages: Default::default(),
            param_page: 0,
            param_search: TextEdit::new(""),
            shown_filter: String::new(),
            param_index: Default::default(),
            levels: Levels::default(),
            inserts: Default::default(),
            insert_warnings: Vec::new(),
            midi: Controllers::default(),
            message: String::new(),
            show_startup_settings: false,
            error: false,
            announcements: Vec::new(),
            notice_focused: false,
            ready: false,
            time: 0.,
            probe_deadline: None,
            first_catalog: true,
            closing: false,
            recording: None,
            clipboard: None,
            minimap: false,
            contrast: false,
            renaming_node: false,
            advanced: false,
            rescan_at: None,
            notice_expiry: None,
            gain_write_at: None,
        }
    }
}

/// Reuse search results across telemetry frames. Rebuilding the visible
/// controls stays proportional to the number on screen.
#[derive(Default)]
pub struct SearchResults(std::cell::RefCell<Option<SearchIndex>>);

struct SearchIndex {
    source: String,
    query: String,
    version: (u64, u64),
    ids: Arc<[u32]>,
}
impl SearchResults {
    pub fn get(
        &self,
        source: &str,
        query: &str,
        version: (u64, u64),
        build: impl FnOnce(&str) -> Vec<u32>,
    ) -> Arc<[u32]> {
        if let Some(index) = self
            .0
            .borrow()
            .as_ref()
            .filter(|i| i.source == source && i.query == query && i.version == version)
        {
            return index.ids.clone();
        }
        let ids = Arc::<[u32]>::from(build(&query.trim().to_lowercase()));
        *self.0.borrow_mut() = Some(SearchIndex {
            source: source.into(),
            query: query.into(),
            version,
            ids: ids.clone(),
        });
        ids
    }
}

impl State {
    /// Several engine and UI results can arrive in one event drain. Keep
    /// their speech independent of the most recent visible banner.
    pub(crate) fn say(&mut self, text: String, priority: LiveRegion) {
        const LIMIT: usize = 8;
        if text.is_empty()
            || self
                .announcements
                .last()
                .is_some_and(|(last, kind)| *last == text && *kind == priority)
        {
            return;
        }
        if self.announcements.len() == LIMIT {
            let first_polite = self
                .announcements
                .iter()
                .position(|(_, p)| *p == LiveRegion::Polite);
            if first_polite.is_none() && priority == LiveRegion::Polite {
                return;
            }
            self.announcements.remove(first_polite.unwrap_or(0));
        }
        self.announcements.push((text, priority));
    }
    pub(crate) fn focus_notice(&mut self, focused: bool) {
        self.notice_focused = focused;
        if !focused && self.notice_expiry.is_some() {
            self.notice_expiry = Some(Instant::now() + Duration::from_secs(5));
        }
    }
    pub fn notice(&mut self, text: impl Into<String>) {
        self.show_startup_settings = false;
        self.faults.message_replaced();
        self.message = text.into();
        self.error = false;
        self.say(self.message.clone(), LiveRegion::Polite);
        self.notice_expiry = Some(Instant::now() + Duration::from_secs(5));
    }
    pub fn clear_notice(&mut self) {
        self.show_startup_settings = false;
        self.faults.message_replaced();
        self.message.clear();
        self.error = false;
        self.notice_focused = false;
        self.notice_expiry = None;
    }
    pub fn fail(&mut self, error: impl AsRef<str>) {
        self.show_startup_settings = false;
        self.faults.message_replaced();
        self.message = graph::error_message(error.as_ref());
        self.error = true;
        self.say(self.message.clone(), LiveRegion::Assertive);
        self.notice_expiry = None;
    }
    pub fn report<T>(&mut self, r: Result<T, String>) -> Option<T> {
        match r {
            Ok(value) => Some(value),
            Err(e) => {
                self.fail(e);
                None
            }
        }
    }
    pub fn panel(&mut self, panel: Panel) {
        self.panel = panel;
        self.sidebar = true;
    }
    pub fn appearance(&mut self, contrast: bool, minimap: bool) {
        self.contrast = contrast;
        self.minimap = minimap;
        self.settings.preferences.native.strong_contrast = contrast;
        self.settings.preferences.native.minimap = minimap;
        self.persist();
    }
    pub fn open(&mut self, dialog: Dialog) {
        self.session.queued = None;
        self.session.switch_after_stop = None;
        if dialog == Dialog::Headphones {
            self.prepare_headphones();
        }
        if dialog != Dialog::OpenOffline && self.error {
            self.clear_notice();
        }
        if self.dialog != Dialog::None && self.dialog != dialog {
            self.dismiss();
        }
        self.dialog = dialog;
        if dialog == Dialog::About {
            self.refresh_report();
        }
        if matches!(dialog, Dialog::Devices | Dialog::Headphones) {
            self.clear_device_filters();
        }
        if dialog == Dialog::Shortcuts {
            self.param_search = TextEdit::new("");
        }
        if dialog == Dialog::Save {
            let preferred = self.files.current.clone().or_else(|| {
                (!self.license.is_pro)
                    .then(|| self.files.presets.first().cloned())
                    .flatten()
            });
            self.files.name = TextEdit::new(preferred.unwrap_or_default());
        }
    }
    pub fn dismiss(&mut self) {
        if matches!(self.dialog, Dialog::Start | Dialog::MatchChannels) {
            self.session.start = None;
        }
        if self.error && self.dialog != Dialog::OpenOffline {
            self.clear_notice();
        }
        if matches!(
            self.dialog,
            Dialog::Save | Dialog::PartialSave | Dialog::Overwrite
        ) {
            self.files.after_save = None;
            self.files.retry = None;
            self.files.held_save = None;
        }
        if self.dialog == Dialog::License {
            self.account.close();
            self.key = TextEdit::new("").secure();
            self.code = TextEdit::new("").secure();
        }
        if self.dialog == Dialog::Learn {
            self.cancel_learn();
        }
        self.renaming_node = false;
        self.recording = None;
        self.dialog = Dialog::None;
    }
    pub fn running(&self) -> bool {
        self.session.running
    }
    pub fn blocked(&self, path: &str) -> Option<&PluginQuarantineRecord> {
        if path.is_empty() {
            return None;
        }
        self.files
            .quarantine
            .iter()
            .find(|p| p.path.eq_ignore_ascii_case(path))
    }
    pub fn fault(&self, n: &graph::Node) -> Option<&str> {
        self.session
            .failed_plugin
            .as_ref()
            .and_then(|(id, path, error)| {
                (n.kind == Kind::Plugin && n.id == *id && n.path.eq_ignore_ascii_case(path))
                    .then_some(error.as_str())
            })
    }
    pub fn is_pending(&self, n: &graph::Node) -> bool {
        self.session.changed
            && self
                .session
                .committed
                .as_ref()
                .and_then(|g| g.node(&n.id))
                .is_none_or(|old| {
                    old.path != n.path
                        || old.bypassed != n.bypassed
                        || old.muted != n.muted
                        || old.binding != n.binding
                        || old.midi_binding != n.midi_binding
                })
    }
    pub fn busy(&self) -> bool {
        self.session.pending || self.session.capturing || self.session.status == Status::Stopping
    }
    pub fn sync_graph(&mut self) {
        let graph = &self.editor.graph;
        self.params.sync_graph(
            graph
                .nodes
                .iter()
                .filter(|n| n.kind == Kind::Plugin)
                .map(|n| n.id.as_str()),
        );
        self.levels.bind(graph.nodes.iter().filter_map(|n| {
            let channels = || {
                n.binding
                    .as_ref()
                    .map(|b| b.channels.clone())
                    .unwrap_or_default()
            };
            Some((
                n.id.clone(),
                match n.kind {
                    Kind::Input => Binding::Input(channels()),
                    Kind::Output => Binding::Output(channels()),
                    Kind::Plugin => Binding::Plugin,
                    Kind::Midi => return None,
                },
            ))
        }));
    }

    pub fn close_window(&mut self, force_quit: bool) {
        if !force_quit && self.settings.preferences.minimize_to_system_tray {
            self.cancel_learn();
            if let Some(sh) = &self.shell {
                sh.close();
            }
        } else if self.files.pending {
            self.fail("A preset operation is in progress. Finish it before quitting.");
        } else if self.editor.dirty || self.busy() {
            // Closing again while plug-ins are being read asks immediately.
            self.supersede_check();
            self.open(Dialog::Quit);
        } else {
            self.check_edits(Self::finish_quit);
        }
    }
    fn shell_request(&mut self, request: ShellRequest, _: &mut Tx) {
        match request {
            ShellRequest::StopAudio => self.stop(),
            ShellRequest::StartAudio => {
                if self.session.status == Status::Stopped
                    && !self.busy()
                    && !self.waiting_to_start()
                    && self.dialog == Dialog::None
                {
                    self.toggle_audio();
                }
                if self.dialog != Dialog::None || self.error {
                    if let Some(sh) = &self.shell {
                        sh.show();
                    }
                }
            }
            ShellRequest::Exit => {
                self.close_window(true);
                if self.dialog != Dialog::None || self.error {
                    if let Some(sh) = &self.shell {
                        sh.show();
                    }
                }
            }
            ShellRequest::OpenSettings => self.open(Dialog::Preferences),
        }
    }
}

pub fn run() {
    let instance = match shell::launch() {
        shell::Launch::Run(instance) => instance,
        shell::Launch::Exit(code) => std::process::exit(code),
    };
    let hidden = instance.start_hidden();
    let renderer = startup::renderer();
    let placement = crate::placement::initial();
    let spec = AppSpec {
        min_size: Some(
            placement.map_or(crate::placement::MINIMUM, crate::placement::Frame::minimum),
        ),
        setup: Some(startup::setup),
        poll: Some(State::poll),
        on_key: Some(State::key_down),
        #[cfg(feature = "inspection")]
        scenes: crate::scenes::SCENES,
        ..AppSpec::new(
            "PatchTray",
            crate::placement::NORMAL,
            State::default,
            ui::view,
        )
    };
    rune::orderly_exit();
    let app = App::new(spec);
    let handle = app.handle();
    let shell = shell::Shell::start(instance, app.handle(), true, State::shell_request);
    let port = shell.handle();
    let mut app = app
        .init(move || State {
            shell: Some(port),
            handle: Some(handle),
            ..State::default()
        })
        .color_scheme(rune::ColorScheme::Dark)
        .cpu_first(renderer())
        .window_options(WindowOptions::default().borderless(true))
        .on_placement(|s, p, _| {
            if let Some(frame) = crate::placement::Frame::capture(p) {
                s.frame = Some(frame);
            }
            false
        })
        // Keep the renderer and its retained scene together across tray hides.
        // With release_gpu_when_closed the pinned Rune revision can reference
        // discarded layout nodes on reopen. See the private desktop smoke test.
        .keep_running()
        .on_key_capture(|s, e, tx| s.recording.is_some() && ui::shortcuts::record(s, e, tx))
        .on_focus(|s, focused, _| {
            if !focused {
                s.cancel_learn();
                s.recording = None;
            }
        })
        .on_close_request(|s, _| {
            s.close_window(false);
            rune::CloseResponse::Defer
        })
        .on_quit_cleanup(Duration::from_secs(15), |s, cleanup, _| {
            rune::exit_deadline(Duration::from_secs(20));
            s.closing = true;
            s.updates.stop();
            s.session.cancelling.store(true, Ordering::Release);
            s.files.cancel.store(true, Ordering::Release);
            let host = s.host.take();
            let opening = s.opening.take();
            let frame = s.frame;
            let prefs = s.settings.clone();
            let should_save = s.files.save_version != s.files.saved_version;
            let version = s.files.save_version;
            std::thread::spawn(move || {
                if let Some(opening) = opening {
                    // Drop a host that was still on its way to the UI. Its
                    // session guard and device threads must be unwound too.
                    drop(opening.recv_timeout(Duration::from_secs(12)));
                }
                if let Some(host) = host {
                    if should_save {
                        let _ = host.profile.save(&prefs, version);
                    }
                    if let Some(frame) = frame {
                        let _ = frame.save(&host.profile.local);
                    }
                    drop(host);
                }
                cleanup.finish();
            });
        });
    if let Some(frame) = placement {
        app = app.window_placement(frame.placement());
    } else if !rune::is_headless() {
        app = app.centered();
    }
    if hidden {
        app = app.windowless();
    }
    app.run();
    drop(shell);
}
