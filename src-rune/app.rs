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
    pub const QUESTION: WakeKey = WakeKey::new(11);
    pub const LEVEL: WakeKey = WakeKey::new(12);
    pub const SHIELD: WakeKey = WakeKey::new(20);
    pub const FIRST_RUN: WakeKey = WakeKey::new(21);
    pub const CONTROLS: WakeKey = WakeKey::new(22);
    pub const HELD: WakeKey = WakeKey::new(23);
    pub const RESULT: WakeKey = WakeKey::new(24);
    pub const GUIDE: WakeKey = WakeKey::new(25);
}
mod device_page;
pub(crate) mod door;
mod edit;
pub(crate) mod first_run;
pub(crate) mod guide;
mod routes;
mod saved;
mod session_end;
mod startup;
pub(crate) mod steady;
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

/// What to do about a lost device that nothing looks for.
pub(crate) const RECONNECT_OFF: &str =
    "Automatic reconnect is off. Switch or retry in the audio device settings.";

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
    /// The steps to send to other programs, which the devices open.
    OtherApps,
    MatchChannels,
    Preferences,
    Save,
    Rename,
    Delete,
    Discard,
    License,
    Quarantine,
    Shortcuts,
    Learn,
    Start,
    Quit,
    Overwrite,
    PartialSave,
    /// The same question as for a save, before an effect is removed or copied.
    PartialEdit,
    OpenOffline,
    Pages,
    Updates,
    About,
    Notices,
    Headphones,
    Block,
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
    /// The engine has the plug-ins of the document on the board.
    pub hosted: bool,
    /// They have, or may have, newer settings than the board. Once `hosted` has
    /// ended, those can no longer be read. See `State::plugin_edited`.
    pub unread: bool,
    pub replacing: bool,
    pub capturing: bool,
    pub committed: Option<Graph>,
    /// Patches that are not live, but whose plug-ins the engine can still have:
    /// the last live one after a stop, and one whose apply was interrupted.
    /// Controllers still switch those plug-ins. Read it through `loaded`.
    parked: Vec<Graph>,
    pub rate: u32,
    pub buffer: u32,
    pub latency: Option<f64>,
    pub device: Option<AudioDeviceConfig>,
    pub caps: Option<DeviceCapabilities>,
    pub input_gain: f64,
    pub output_gain: f64,
    pub start: Option<StartRequest>,
    switch_after_stop: Option<StartRequest>,
    pub(crate) stop_deadline: Option<Instant>,
    queued: Option<saved::SavedStart>,
    /// A report of the device that has to wait. During an apply, it is the
    /// latest one, of any status, for when the result is known. Otherwise it is
    /// one of the live route whose warning has not been shown yet.
    pub pending_state: Option<Value>,
    pub deferred_edit: bool,
    pub restore_level: Option<(f64, f64)>,
    pub startup_format: bool,
    pub reviewed_layout: bool,
    pub plugin_latency: u32,
    /// What each plug-in adds to that, in samples, by its node.
    pub latencies: std::collections::HashMap<String, u32>,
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

    /// The patches that the engine's plug-ins can be from, the live one first.
    fn loaded(&self) -> impl Iterator<Item = &Graph> {
        self.committed.iter().chain(&self.parked)
    }
    fn loaded_mut(&mut self) -> impl Iterator<Item = &mut Graph> {
        self.committed.iter_mut().chain(&mut self.parked)
    }
    /// Nothing is live any more, but the engine keeps the plug-ins.
    fn end_live(&mut self) {
        if let Some(live) = self.committed.take() {
            self.park(live);
        }
    }
    /// The apply of `graph` returned after a stop. If it was `applied`, nothing
    /// older is left in the engine. Otherwise the engine may still have taken
    /// it just before the stop, which its result does not tell.
    fn park_interrupted(&mut self, graph: Graph, applied: bool) {
        if applied {
            self.parked.clear();
        }
        self.park(graph);
    }
    /// The engine can have the plug-ins of `graph`, which is not live. Only kept
    /// if it adds one, so `removals` can limit how many there are.
    fn park(&mut self, graph: Graph) {
        let unknown = |id: &str| self.parked.iter().all(|g| g.node(id).is_none());
        let mut nodes = graph.nodes.iter();
        let adds = nodes.any(|n| n.kind == Kind::Plugin && unknown(&n.id));
        if self.hosted && adds {
            self.parked.push(graph.outline());
        }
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

/// What was ready to replace the document when that had to offer a save first.
/// The answer continues it.
pub enum Staged {
    /// A preset that has been read.
    Loaded(String, Graph),
    /// Channels that were reviewed for a preset, and whether the start at a low
    /// level was confirmed as well.
    Route(Box<StartRequest>, bool),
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
    /// What Windows starts when the user signs in, as far as we last saw.
    pub login: shell::startup::Login,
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
    /// The blank patch that was asked for last is to have no cable. See `clear_patch`.
    clearing: bool,
    /// Belongs to the save prompt that is open, or to the save chosen there.
    pub staged: Option<Staged>,
    /// Where unsaved work goes when Windows ends the session, once the profile is open.
    pub(crate) copy: Option<session_end::CopyFile>,
    /// Set only while a replacement goes on right after its plug-ins were asked
    /// for their settings, whether they answered or not.
    plugins_read: bool,
}

#[derive(Default)]
pub struct Controllers {
    pub filter: TextEdit,
    pub inputs: Vec<MidiInputDescriptor>,
    pub learn: mapping::Learn,
    pub monitor: mapping::Monitor,
    pub params: mapping::Params,
    pub confirm: Option<mapping::Change>,
    pub(crate) list: midi::Place,
    /// Where the bar of a learn lies in the window: its left, top, width and
    /// height, as the view found it.
    pub(crate) bar: std::cell::Cell<Option<[f32; 4]>>,
    /// The bar has more text than it shows.
    pub(crate) bar_scrolls: bool,
}

pub struct State {
    pub(crate) opening: Option<startup::Opening>,
    pub(crate) first_run: first_run::FirstRun,
    pub(crate) guide: guide::Guide,
    /// What the tray asked for last while `opening`: to start audio, or to stop it.
    pub(crate) early_audio: Option<bool>,
    /// The check whose result answers `--quit`, as counted by `Files::leaving`.
    pub(crate) quit_check: Option<u64>,
    pub frame: Option<crate::placement::Frame>,
    pub host: Option<Host>,
    /// The window, for what works beside it: see `State::reply`.
    pub(crate) handle: Option<door::Door>,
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
    /// The audio system, input and output that the user has chosen in the setup.
    pub(crate) setup_chosen: [Option<String>; 3],
    pub(crate) device_page: device_page::DevicePage,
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
    /// Set while `Dialog::PartialEdit` asks whether it goes on.
    pub(crate) uncaptured: Option<edit::Uncaptured>,
    pub sidebar: bool,
    pub inspector: bool,
    pub(crate) first_press: Option<ui::FirstPress>,
    pub(crate) rises: ui::Rises,
    pub(crate) notice_scroll: ui::NoticeScroll,
    pub(crate) page: ui::Page,
    pub(crate) menu: Option<ui::menu::Open>,
    pub(crate) steady: steady::Steady,
    /// Where the next poll puts focus. The destination list replaces the source
    /// control in compact layouts, and an edit on the board can take the focused
    /// control away or select something else.
    pub(crate) focus_route: Option<String>,
    /// The control of an effect that is about to come up in the inspector and takes focus
    /// then, and what of it has to be in view.
    pub(crate) controls_shown: Option<(String, String)>,
    /// When and where the pointer last pressed Disconnect in the cable list.
    pub(crate) unpatched: Option<(f64, f32, f32)>,
    pub params: Parameters,
    pub pages: crate::pages::Pages,
    pub param_page: usize,
    pub param_search: TextEdit,
    pub shown_filter: String,
    pub param_index: SearchResults,
    pub levels: Levels,
    /// They have changed, and the window has to be drawn for that.
    pub(crate) measured: bool,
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
    /// Why the last keys that were pressed for it cannot be used. While they are
    /// awaited, `message` can also be about something else.
    pub refused_keys: String,
    pub clipboard: Option<Graph>,
    pub minimap: bool,
    /// Whether the sidebar shows the plug-ins below their head.
    pub plugins: bool,
    /// Whether the sidebar shows the engine load in full.
    pub telemetry: bool,
    /// Whether the sidebar shows the master faders. Unset, the height of the
    /// window decides.
    pub faders: Option<bool>,
    pub contrast: bool,
    pub renaming_node: bool,
    pub advanced: bool,
    pub rescan_at: Option<Instant>,
    pub notice_expiry: Option<Instant>,
    pub gain_write_at: Option<Instant>,
}

impl Default for State {
    fn default() -> Self {
        // The tests never run main, and must lay text out as the app does.
        #[cfg(test)]
        crate::register_fonts();
        Self {
            frame: None,
            opening: None,
            first_run: Default::default(),
            guide: Default::default(),
            early_audio: None,
            quit_check: None,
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
            setup_chosen: Default::default(),
            device_page: Default::default(),
            editor: Editor::default(),
            session: Session::default(),
            faults: Default::default(),
            headphones: Default::default(),
            files: Files::default(),
            panel: Panel::Library,
            dialog: Dialog::None,
            after_discard: None,
            uncaptured: None,
            sidebar: true,
            inspector: false,
            first_press: None,
            rises: Default::default(),
            notice_scroll: Default::default(),
            page: Default::default(),
            menu: None,
            steady: Default::default(),
            focus_route: None,
            controls_shown: None,
            unpatched: None,
            params: Parameters::default(),
            pages: Default::default(),
            param_page: 0,
            param_search: TextEdit::new(""),
            shown_filter: String::new(),
            param_index: Default::default(),
            levels: Levels::default(),
            measured: false,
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
            refused_keys: String::new(),
            clipboard: None,
            minimap: false,
            plugins: true,
            telemetry: false,
            faders: None,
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
        self.forget_refusal();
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
    /// Hides the window and leaves the audio running, whatever the close
    /// preference says.
    pub fn hide_to_tray(&mut self) {
        self.cancel_learn();
        if let Some(sh) = &self.shell {
            sh.hide_to_tray();
        }
    }
    pub fn panel(&mut self, panel: Panel) {
        // Whoever asks for the library wants its plug-ins, not only its head.
        self.plugins |= panel == Panel::Library;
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
            if self.dialog == Dialog::Discard {
                self.forget_replacement();
            }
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
        self.uncaptured = None;
        if self.dialog == Dialog::License {
            self.account.close();
            self.key = TextEdit::new("").secure();
            self.code = TextEdit::new("").secure();
        }
        if self.dialog == Dialog::Learn {
            self.close_learn();
        }
        self.renaming_node = false;
        self.recording = None;
        self.leave_devices();
        self.steady.rewind();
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
        } else if self.files.pending || self.editor.dirty || self.busy() {
            self.hold_quit();
        } else {
            self.check_edits(Self::finish_quit);
        }
    }
    /// Says why PatchTray cannot quit yet, or asks about unsaved changes.
    fn hold_quit(&mut self) {
        if self.files.pending {
            self.fail("A preset operation is in progress. Finish it before quitting.");
            return;
        }
        // Closing again while plug-ins are being read asks immediately.
        self.supersede_check();
        // A question that is still open keeps its explanation.
        if self.dialog != Dialog::Quit {
            self.open(Dialog::Quit);
        }
    }
    fn shell_request(&mut self, request: ShellRequest, tx: &mut Tx) {
        match request {
            // Until the profile has loaded, the device and the patch are only defaults.
            ShellRequest::StopAudio if self.opening.is_some() => self.early_audio = Some(false),
            ShellRequest::StartAudio if self.opening.is_some() => self.early_audio = Some(true),
            ShellRequest::StopAudio => self.stop(),
            ShellRequest::StartAudio => self.start_from_tray(),
            ShellRequest::Exit => {
                self.close_window(true);
                self.reveal_answer();
            }
            // All the others are in the menu of the tray, where somebody has chosen them.
            ShellRequest::QuitSignal => {
                self.result(None, tx, |s, _| {
                    s.quit_for_signal();
                    true
                });
            }
            ShellRequest::OpenSettings => self.open(Dialog::Preferences),
        }
    }
    /// Shows the window if a request from outside led to a question or a problem.
    fn reveal_answer(&self) {
        if self.dialog != Dialog::None || self.error {
            if let Some(sh) = &self.shell {
                sh.show();
            }
        }
    }
    fn start_from_tray(&mut self) {
        self.start_audio();
        self.reveal_answer();
    }
    /// Does what the tray asked for before the profile had loaded. Call it once an automatic
    /// start has been queued, so that a request to start joins it and a request to stop cancels it.
    fn answer_early_audio(&mut self) {
        match self.early_audio.take() {
            // Whoever asked could not know yet that a preset is missing or that the last session
            // was interrupted. They have to see that first.
            Some(true) if self.error => self.reveal_answer(),
            Some(true) => self.start_from_tray(),
            Some(false) if self.waiting_to_start() => {
                self.session.queued = None;
                self.notice("Audio start cancelled.");
            }
            _ => {}
        }
    }

    /// `--quit`, which setup and the uninstallers of older versions send. They have said that audio
    /// will stop, so only work that would be lost holds it up. It can come at any time, and again
    /// after the user has cancelled.
    fn quit_for_signal(&mut self) {
        if self.session.capturing && self.quit_check == Some(self.files.leaving) {
            // The plug-ins are still being read for the last signal. That ends within seconds.
            return;
        }
        // Before its first start, a patch has no plug-ins that anyone could have edited.
        if self.files.pending || self.editor.dirty || (self.session.hosted && self.busy()) {
            self.hold_quit();
            self.reveal_answer();
            return;
        }
        self.check_edits(Self::finish_quit_signal);
        self.quit_check = self.session.capturing.then_some(self.files.leaving);
    }
    fn finish_quit_signal(&mut self, check: unsaved::Check) {
        let settled = !self.files.pending && !(self.session.hosted && self.busy());
        match check {
            unsaved::Check::Saved if settled => {
                if let Some(sh) = &self.shell {
                    sh.exit_for_signal();
                }
                return;
            }
            unsaved::Check::Unsaved(problem) if !self.files.pending => {
                self.offer_save(Dialog::Quit, problem);
            }
            _ => self.hold_quit(),
        }
        self.reveal_answer();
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
        // For the text that Rune sets by itself, such as tooltips.
        families: ("Geist", "Geist Mono"),
        ..AppSpec::new(
            "PatchTray",
            crate::placement::NORMAL,
            State::default,
            ui::view,
        )
    };
    rune::orderly_exit();
    // Has to outlive the loop, or Windows waits in vain for an open window at the end of a session.
    let com = shell::Com::enter();
    let app = ui::menu::wire(App::new(spec));
    let handle = app.handle();
    let shell = shell::Shell::start(instance, app.handle(), true, State::shell_request);
    let port = shell.handle();
    let mut app = app
        .init(move || State {
            shell: Some(port),
            handle: Some(handle.into()),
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
        // Before the cleanup, and the only one of the two when Windows ends the session.
        .on_quit(|s, _| {
            let shell = s.shell.as_ref();
            let ends = rune::session_ending() || shell.is_some_and(ShellHandle::session_ending);
            s.quitting(ends);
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
    drop(com);
}
