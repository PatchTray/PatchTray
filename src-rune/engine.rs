//! Boundary between Rune's UI thread and the native control thread.
use crate::{
    bridge::ffi,
    controls, event_pump,
    graph::Graph,
    plugin_probe,
    settings::{self, AppSettings},
    state::{self, cmd_kind, AppLicenseState, EngineState, MainWindowActivityState},
};
use serde_json::Value;
use std::{
    collections::VecDeque,
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex, RwLock},
    time::{Duration, Instant},
};

mod backup;

/// Rune's own settings. Versions before Rune drop the fields they do not know
/// whenever they save `settings.json`, which their startup entry can cause at
/// every login. Rune reads that file once and never writes it.
const SETTINGS: &str = "settings.rune.json";

pub struct Profile {
    pub roaming: PathBuf,
    pub local: PathBuf,
    saved_version: Mutex<u64>,
    backup: Mutex<backup::Backup>,
    imported: std::sync::atomic::AtomicBool,
    read_only: std::sync::atomic::AtomicBool,
    session_guard: std::sync::atomic::AtomicBool,
}

impl Profile {
    pub fn user() -> Result<Self, String> {
        fn folder(var: &str) -> Result<PathBuf, String> {
            env::var_os(var)
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join("io.patchtray.desktop"))
                .ok_or_else(|| format!("Windows did not supply a valid {var} folder."))
        }
        Ok(Self {
            roaming: folder("APPDATA")?,
            local: folder("LOCALAPPDATA")?,
            saved_version: Mutex::default(),
            backup: Mutex::default(),
            imported: Default::default(),
            read_only: Default::default(),
            session_guard: Default::default(),
        })
    }

    pub fn isolated(dir: &Path) -> Self {
        Self {
            roaming: dir.join("roaming"),
            local: dir.join("local"),
            saved_version: Mutex::default(),
            backup: Mutex::default(),
            imported: Default::default(),
            read_only: Default::default(),
            session_guard: Default::default(),
        }
    }

    pub fn settings_path(&self) -> PathBuf {
        self.roaming.join(SETTINGS)
    }
    /// The file of versions before Rune, and of the first Rune previews.
    fn earlier_settings_path(&self) -> PathBuf {
        settings::settings_path(&self.roaming)
    }
    /// The file a launch reads. The earlier one counts only until Rune has its
    /// own. Even a damaged file of our own wins over it, because falling back
    /// would quietly return to an old route and old levels.
    pub fn settings_source(&self) -> PathBuf {
        let own = self.settings_path();
        match own.try_exists() {
            Ok(false) => self.earlier_settings_path(),
            _ => own,
        }
    }
    /// Whether the settings were loaded from the earlier file. Until they are
    /// saved, another version can still change what the next launch reads.
    pub fn imported(&self) -> bool {
        self.imported.load(std::sync::atomic::Ordering::Acquire)
    }
    pub fn load(&self) -> settings::SettingsLoadReport {
        let source = self.settings_source();
        let own = source == self.settings_path();
        // Whoever has no settings at all is new here, and is offered the guide with the
        // first sound. Nobody else is.
        let new = matches!(source.try_exists(), Ok(false));
        let mut report = settings::load_settings_report(&source);
        if new && report.issues.is_empty() {
            report.settings.tutorial.guide = Some(settings::GuideState {
                offer: true,
                step: 0,
            });
        }
        // Only another version's file needs the adjustments made for those.
        report.pre_rune &= !own;
        self.imported.store(
            !own && report.issues.is_empty() && source.is_file(),
            std::sync::atomic::Ordering::Release,
        );
        if report.issues.iter().any(|issue| {
            !matches!(
                issue,
                settings::SettingsLoadIssue::Corrupt {
                    preserved_as: Some(_)
                }
            )
        }) {
            self.read_only
                .store(true, std::sync::atomic::Ordering::Release);
        }
        for issue in &report.issues {
            if let settings::SettingsLoadIssue::Corrupt {
                preserved_as: Some(copy),
            } = issue
            {
                self.backup
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .recovered(copy.clone());
            }
        }
        report
    }
    /// A clean shutdown removes the marker after the driver and all plug-ins
    /// close. If an in-process plug-in crashes, the next launch stays silent.
    pub fn begin_session(&self) -> bool {
        let marker = self.local.join("rune-session.lock");
        if fs::create_dir_all(&self.local).is_err() {
            return false;
        }
        let clean = match fs::File::create_new(&marker) {
            Ok(_) => true,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(_) => return false,
        };
        self.session_guard
            .store(true, std::sync::atomic::Ordering::Release);
        clean
    }
    fn end_session(&self) {
        if self
            .session_guard
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            let _ = fs::remove_file(self.local.join("rune-session.lock"));
        }
    }

    pub fn save(&self, prefs: &AppSettings, version: u64) -> Result<(), String> {
        if self.read_only.load(std::sync::atomic::Ordering::Acquire) {
            return Err("This session could not read the settings safely. Close PatchTray and check the settings file before trying again.".into());
        }
        // A worker may still be queued when the final quit snapshot arrives.
        let mut last = self.saved_version.lock().map_err(|e| e.to_string())?;
        if *last >= version {
            return Ok(());
        }
        // A save that will be rejected replaces nothing.
        let mut next = prefs.clone();
        settings::normalize_settings(&mut next);
        settings::validate_settings(&next)?;
        let raw = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;

        let path = self.settings_path();
        if backup::existing(&path)?.is_none() {
            // Once our own file exists, the earlier one is never read again.
            self.backup
                .lock()
                .map_err(|e| e.to_string())?
                .before_import(&self.earlier_settings_path())?;
        }
        replace(&path, &raw).map_err(|e| format!("{}: {e}", path.display()))?;
        *last = version;
        Ok(())
    }
}

/// Whatever interrupts this, `path` keeps either all of the old contents or
/// all of the new ones. Without the flush, a power cut could leave neither.
pub(crate) fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let draft = path.with_extension("json.tmp");
    let done = fs::File::create(&draft)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        })
        .and_then(|_| fs::rename(&draft, path));
    if done.is_err() {
        let _ = fs::remove_file(&draft);
    }
    done
}

#[derive(Debug)]
pub struct Event {
    pub channel: &'static str,
    pub data: Value,
}

impl Event {
    pub fn kind(&self) -> u32 {
        self.data
            .get("kind")
            .and_then(Value::as_u64)
            .unwrap_or_default() as u32
    }
    pub fn message(&self) -> &str {
        self.data
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default()
    }
    fn replaceable(&self) -> bool {
        matches!(self.kind(), 3 | 18 | 21 | 29)
    }
    /// Changes to some of one plug-in's meters, which the engine never repeats.
    fn is_plugin_meters(&self) -> bool {
        self.kind() == 15
    }
    /// A catalog, lifecycle or metadata event. Meters reported before one may
    /// belong to another plug-in, or be older than the values it carries.
    fn fences_plugin_meters(&self) -> bool {
        matches!(self.kind(), 13 | 23 | 24)
    }
    /// The complete set of failed plug-ins, sent only when it changes.
    fn is_plugin_faults(&self) -> bool {
        self.kind() == 31
    }
    fn plugin_meters(message: String) -> Self {
        Self {
            channel: "meter-update",
            data: serde_json::json!({"kind":15,"code":0,"message":message}),
        }
    }
}

// UI stalls must not back up the native pump. Coalesce telemetry before
// scheduling a frame, and never interleave it with apply acknowledgements,
// which use a separate non-droppable channel in the shared host.
#[derive(Default)]
pub struct Inbox {
    items: VecDeque<Event>,
    bytes: usize,
    /// Plug-in meters arrived since they were last merged.
    unmerged: bool,
    /// The newest fault report, if there was no room for it. It is delivered
    /// last. That is safe because the engine reports the end of a fault before it
    /// confirms the graph that ended it, so a report still held here is true.
    faults: Option<Event>,
    pub overflow: bool,
}

impl Inbox {
    const MAX_ITEMS: usize = 1024;
    const MAX_BYTES: usize = 32 * 1024 * 1024;

    fn push(&mut self, item: Event) -> bool {
        let wake = self.items.is_empty() && !self.overflow;
        if item.replaceable() {
            if let Some(index) = self.items.iter().position(|x| x.kind() == item.kind()) {
                let old = self.items.remove(index).unwrap();
                self.bytes -= old.message().len();
            }
        }
        let replaceable = item.replaceable();
        if item.is_plugin_faults() {
            self.faults = None;
        }
        self.unmerged |= item.is_plugin_meters();
        self.bytes += item.message().len();
        self.items.push_back(item);
        if self.over_limit() && std::mem::take(&mut self.unmerged) {
            self.merge_plugin_meters();
        }
        if self.over_limit() {
            if let Some(last) = self.items.pop_back() {
                self.bytes -= last.message().len();
                if last.is_plugin_faults() {
                    // Nothing is lost: it replaces every earlier report.
                    self.faults = Some(last);
                    return wake;
                }
            }
            if !replaceable {
                self.overflow = true;
            }
        }
        wake
    }

    fn over_limit(&self) -> bool {
        self.items.len() > Self::MAX_ITEMS || self.bytes > Self::MAX_BYTES
    }

    /// Leaves one meter event per plug-in between any two fences, in the place
    /// of the newest one there. This decodes every waiting meter event, so it
    /// is only done once the UI has fallen far enough behind to fill the inbox.
    fn merge_plugin_meters(&mut self) {
        fn place(batch: &mut event_pump::PluginMeterBatch, at: usize, items: &mut VecDeque<Event>) {
            let later = items.split_off(at);
            items.extend(batch.drain().map(Event::plugin_meters));
            items.extend(later);
        }
        let mut items = VecDeque::with_capacity(self.items.len());
        let mut batch = event_pump::PluginMeterBatch::default();
        let mut newest = 0;
        for event in std::mem::take(&mut self.items) {
            if event.is_plugin_meters() && batch.push(event.message()) {
                newest = items.len();
                continue;
            }
            if event.fences_plugin_meters() {
                place(&mut batch, newest, &mut items);
            }
            items.push_back(event);
        }
        place(&mut batch, newest, &mut items);
        self.bytes = items.iter().map(|event| event.message().len()).sum();
        self.items = items;
    }

    pub fn events(self) -> impl Iterator<Item = Event> {
        self.items.into_iter().chain(self.faults)
    }
}

pub struct Host {
    pub state: Arc<EngineState>,
    pub license: Arc<AppLicenseState>,
    pub activity: Arc<MainWindowActivityState>,
    pub profile: Arc<Profile>,
    /// Windows may bypass Rune's asynchronous quit hook at logoff.
    pub exit_prefs: Option<(AppSettings, u64)>,
    inbox: Arc<Mutex<Inbox>>,
}

impl Host {
    pub fn open(profile: Profile, wake: rune::Waker) -> Result<Self, String> {
        let presets_dir = profile.roaming.join("presets");
        fs::create_dir_all(&presets_dir)
            .and_then(|_| fs::create_dir_all(&profile.local))
            .map_err(|e| format!("Could not prepare your PatchTray folders. {e}"))?;
        let license_path = profile.local.join("license.dat");
        let license = Arc::new(AppLicenseState {
            state: RwLock::new(
                crate::license_manager::load_local_license(&license_path).unwrap_or_default(),
            ),
            license_path,
        });
        let engine = ffi::new_audio_engine();
        if engine.is_null() {
            return Err("Could not create the JUCE audio engine.".into());
        }
        let state = Arc::new(EngineState {
            engine: Mutex::new(engine),
            plugin_probe: plugin_probe::PluginProbeState::load(plugin_probe::quarantine_path(
                &profile.local,
            )),
            presets_dir,
            lifecycle: Arc::new(state::ApplicationLifecycle::new(false)),
            pending_graph_request: Default::default(),
            event_pump: Default::default(),
            open_editors: Default::default(),
            device_catalog: Default::default(),
            midi_input_catalog: Default::default(),
            active_midi_learn_token: Default::default(),
            latest_midi_learn_token: Default::default(),
            completed_midi_learn_token: Default::default(),
            midi_binding_publish_gate: Default::default(),
            latest_midi_binding_generation: Default::default(),
            device_capabilities: Default::default(),
            voicemeeter_observation: Default::default(),
            session_request: Default::default(),
            stream_stopped: Default::default(),
            next_command_id: 1.into(),
            latest_apply_intent: Default::default(),
            apply_intent_gate: Default::default(),
            next_capture_token: 1.into(),
            pending_applies: Default::default(),
        });
        if !controls::start_engine(&state)? {
            return Err("Could not start the audio control thread.".into());
        }
        let activity = Arc::new(MainWindowActivityState::new(false));
        let inbox = Arc::new(Mutex::new(Inbox::default()));
        let queue = inbox.clone();
        let handle = event_pump::spawn_event_pump(
            Arc::downgrade(&state),
            activity.clone(),
            move |channel, data| {
                let wake_needed = queue
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(Event { channel, data });
                if wake_needed {
                    wake();
                }
            },
        );
        *state.event_pump.lock().map_err(|e| e.to_string())? = Some(handle);
        let host = Self {
            state,
            license,
            activity,
            profile: Arc::new(profile),
            exit_prefs: None,
            inbox,
        };
        controls::enumerate_devices(&host.state)?;
        Ok(host)
    }

    pub fn drain(&self) -> Inbox {
        std::mem::take(&mut *self.inbox.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn stop(&self) -> Result<(), String> {
        let s = &self.state;
        let _gate = s.apply_intent_gate.lock().map_err(|e| e.to_string())?;
        let id = s
            .latest_apply_intent
            .swap(0, std::sync::atomic::Ordering::AcqRel);
        if id != 0 {
            if let Some(engine) = s.engine.lock().map_err(|e| e.to_string())?.as_mut() {
                ffi::engine_cancel_apply(engine, id);
            }
        }
        controls::close_device(s)
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        if rune::session_ending() {
            if let Some((prefs, version)) = self.exit_prefs.take() {
                let _ = self.profile.save(&prefs, version);
            }
        }
        self.state.lifecycle.begin_shutdown();
        let pump = self
            .state
            .event_pump
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(pump) = pump {
            pump.shutdown();
        }
        // Take ownership instead of calling the potentially blocking join
        // under the mutex. Delayed workers can only see a closed engine.
        let mut owner = std::mem::replace(
            &mut *self.state.engine.lock().unwrap_or_else(|e| e.into_inner()),
            cxx::UniquePtr::null(),
        );
        if let Some(engine) = owner.as_mut() {
            ffi::engine_stop(engine);
        }
        drop(owner);
        if !std::thread::panicking() {
            self.profile.end_session();
        }
    }
}

/// Capture on a worker, never the frame thread. An abandoned token is left
/// in its slot until the pump receives it: this wire event has no request ID,
/// so retrying early could attribute an old reply to a newer preset.
pub fn capture(state: &EngineState, graph: &mut Graph) -> Result<(), String> {
    capture_within(state, graph, Duration::from_secs(5))
}
/// Why there are none to save or to copy.
pub const NO_SETTINGS: &str = "One or more plug-ins did not return their settings.";
/// The same with another limit. Only the end of the Windows session leaves no time for a
/// worker.
pub fn capture_within(
    state: &EngineState,
    graph: &mut Graph,
    limit: Duration,
) -> Result<(), String> {
    if !graph
        .nodes
        .iter()
        .any(|node| node.kind == crate::graph::Kind::Plugin)
    {
        return Ok(());
    }
    let (sender, receiver) = mpsc::sync_channel(1);
    let token = state::allocate_capture_token(state);
    {
        let mut slot = state
            .pending_graph_request
            .lock()
            .map_err(|e| e.to_string())?;
        if slot.is_some() {
            return Err(state::GRAPH_REQUEST_BUSY_MESSAGE.into());
        }
        *slot = Some(state::PendingGraphRequest::Capture(state::PendingCapture {
            token,
            sender,
        }));
        if let Err(error) = state::enqueue_engine_command(state, cmd_kind::GET_GRAPH, String::new())
        {
            *slot = None;
            return Err(error);
        }
    }
    let raw = receiver
        .recv_timeout(limit)
        .map_err(|_| "The plug-in state capture timed out. Wait a moment and try again.")??;
    take_settings(graph, &raw)
}
/// Puts the settings in `raw`, the graph that the engine has sent, into `graph`.
fn take_settings(graph: &mut Graph, raw: &str) -> Result<(), String> {
    let live: Value =
        serde_json::from_str(raw).map_err(|e| format!("Could not read live plug-in state. {e}"))?;
    // If it could not read one of them, or they are too large, the engine sends an empty
    // object. The cause is in an event of its own.
    if live.get("nodes").is_none() {
        return Err(NO_SETTINGS.into());
    }
    graph.merge_engine_capture(&live, &[])?;
    Ok(())
}

pub fn check() -> Result<(), String> {
    let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (tx, rx) = mpsc::sync_channel(1);
    let host = Host::open(
        Profile::isolated(scratch.path()),
        Arc::new(move || {
            let _ = tx.try_send(());
        }),
    )?;
    let deadline = Instant::now() + Duration::from_secs(30);
    // Verify the complete Rune -> Rust -> JUCE -> event-pump round trip on
    // this isolated engine. Disabling an absent mirror opens no audio stream.
    state::enqueue_engine_command(
        &host.state,
        cmd_kind::SET_HEADPHONE_MONITOR,
        r#"{"enabled":false,"token":"1"}"#.into(),
    )?;
    let mut summary = None;
    let mut monitor_stopped = false;
    loop {
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| if summary.is_none() {
                "No audio device catalog received within 30 seconds."
            } else {
                "The engine did not acknowledge the headphone control request within 30 seconds."
            })?;
        for event in host.drain().events() {
            if event.channel == "audio-device-catalog" {
                let catalog: state::DeviceCatalogCache =
                    serde_json::from_value(event.data).map_err(|e| e.to_string())?;
                let mut counts = std::collections::BTreeMap::new();
                for row in &catalog.descriptors {
                    if row.duplex {
                        crate::audio_config::validate_descriptor_for_apply(row)
                            .map_err(|e| e.to_string())?;
                        *counts.entry(row.backend.as_str()).or_insert(0usize) += 1;
                    }
                }
                let defaults =
                    crate::devices::WindowsPair::read().is_some_and(|p| p.find(&catalog).is_some());
                let mut included = Vec::new();
                crate::library::voice::include(&mut included);
                summary = Some(serde_json::json!({
                    "voice_available": !included.is_empty(),
                    "descriptors": catalog.descriptors.len(), "duplex": counts,
                    "revision": catalog.revision, "windows_default_pair_available": defaults,
                    "headphone_control_roundtrip": true
                }));
                continue;
            }
            if event.kind() == 30 {
                let report: serde_json::Value = serde_json::from_str(event.message())
                    .map_err(|e| format!("Invalid headphone response: {e}"))?;
                if report["token"] == "1" {
                    if report["status"] != "Stopped" {
                        return Err(
                            "Failed to verify headphone control on the isolated engine.".into()
                        );
                    }
                    monitor_stopped = true;
                }
            }
            if event.kind() == 5 {
                eprintln!("{}", event.message());
            }
        }
        if monitor_stopped {
            if let Some(value) = &summary {
                println!("{value}");
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plug_ins_that_could_not_be_read_are_named_as_the_reason() {
        let mut graph = Graph::starter(1, 2);
        let id = graph.insert_plugin("D:/fx.vst3", "Gain", None).unwrap();
        let (blank, state) = (graph.clone(), Some(&serde_json::json!("AQID")));
        // As the engine answers if one of them has too many.
        assert_eq!(take_settings(&mut graph, "{}"), Err(NO_SETTINGS.into()));
        assert!(take_settings(&mut graph, "{").is_err());
        assert_eq!(graph, blank);
        let mut live = graph.to_json();
        for node in live["nodes"].as_array_mut().unwrap() {
            if node["id"] == id.as_str() {
                node["state"] = "AQID".into();
            }
        }
        assert_eq!(take_settings(&mut graph, &live.to_string()), Ok(()));
        assert_eq!(graph.node(&id).unwrap().metadata("state"), state);
    }
    #[test]
    fn settings_read_failure_blocks_writes_even_after_the_file_becomes_readable() {
        let own: fn(&Profile) -> PathBuf = Profile::settings_path;
        for file in [own, Profile::earlier_settings_path] {
            let temp = tempfile::tempdir().unwrap();
            let profile = Profile::isolated(temp.path());
            fs::create_dir_all(&profile.roaming).unwrap();
            let path = file(&profile);
            fs::write(&path, [0xff, 0xfe]).unwrap();
            assert_eq!(
                profile.load().issues,
                vec![settings::SettingsLoadIssue::Unreadable]
            );
            assert!(!profile.imported());
            let before = br#"{"schema_version":2,"active_preset":"Meeting"}"#;
            fs::write(&path, before).unwrap();
            assert!(profile.save(&AppSettings::default(), 1).is_err());
            assert_eq!(fs::read(path).unwrap(), before);
            assert_eq!(fs::read_dir(&profile.roaming).unwrap().count(), 1);
        }
    }
    #[test]
    fn a_save_that_cannot_finish_leaves_the_old_file_and_no_draft() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(SETTINGS);
        replace(&path, b"old").unwrap();
        replace(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);

        // A folder in the place of the file cannot be replaced.
        let blocked = temp.path().join("blocked.json");
        fs::create_dir_all(blocked.join("inside")).unwrap();
        assert!(replace(&blocked, b"new").is_err());
        assert!(blocked.join("inside").is_dir());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
    }
    #[test]
    fn a_crash_leaves_a_marker_until_the_next_clean_exit() {
        let temp = tempfile::tempdir().unwrap();
        assert!(Profile::isolated(temp.path()).begin_session());
        let next = Profile::isolated(temp.path());
        assert!(!next.begin_session());
        next.end_session();
        assert!(Profile::isolated(temp.path()).begin_session());
    }
    #[test]
    fn late_settings_write_cannot_undo_a_newer_quit_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let profile = Profile::isolated(temp.path());
        let mut newest = AppSettings::default();
        newest.preferences.native.strong_contrast = true;
        newest.preferences.native.output_gain_tenths = -211;
        profile.save(&newest, 4).unwrap();
        profile.save(&AppSettings::default(), 3).unwrap();
        assert_eq!(
            profile.load().settings.preferences.native,
            newest.preferences.native
        );
    }
    #[test]
    fn meters_do_not_displace_ordered_events_or_keep_waking_a_busy_window() {
        let mut q = Inbox::default();
        for index in 0..10_000 {
            let kind = if index == 40 { 7 } else { 18 };
            let item = Event {
                channel: "engine-event",
                data: serde_json::json!({"kind":kind,"message":index.to_string()}),
            };
            assert_eq!(q.push(item), index == 0);
        }
        assert_eq!(q.items.len(), 2);
        assert_eq!(q.items[0].message(), "40");
        assert_eq!(q.items[1].message(), "9999");
        assert_eq!(q.bytes, 6);
        assert!(!q.overflow);
    }

    fn event(kind: u32, message: impl Into<String>) -> Event {
        Event {
            channel: "engine-event",
            data: serde_json::json!({"kind":kind,"code":0,"message":message.into()}),
        }
    }
    /// One meter of one plug-in, in the engine's format.
    fn meter(node: &str, param: u32, value: f64) -> Event {
        let meters = serde_json::json!([{"param_id":param,"value_norm":value,"plain":""}]);
        Event::plugin_meters(serde_json::json!({"node_id":node,"meters":meters}).to_string())
    }
    /// `node param=value ...` for meter events, `#kind` for all others.
    fn summary(q: &Inbox) -> Vec<String> {
        assert_eq!(
            q.bytes,
            q.items.iter().map(|e| e.message().len()).sum::<usize>()
        );
        q.items
            .iter()
            .map(|e| {
                if !e.is_plugin_meters() {
                    return format!("#{}", e.kind());
                }
                assert_eq!(e.channel, "meter-update");
                let update: Value = serde_json::from_str(e.message()).unwrap();
                let mut text = update["node_id"].as_str().unwrap().to_owned();
                for m in update["meters"].as_array().unwrap() {
                    text += &format!(" {}={}", m["param_id"], m["value_norm"]);
                }
                text
            })
            .collect()
    }

    #[test]
    fn plugin_meters_wait_untouched_while_there_is_room() {
        let mut q = Inbox::default();
        // Not even valid, which nobody would know without decoding it.
        for index in 0..Inbox::MAX_ITEMS {
            assert_eq!(q.push(event(15, format!("raw {index}"))), index == 0);
        }
        assert!(q
            .items
            .iter()
            .enumerate()
            .all(|(i, e)| e.message() == format!("raw {i}")));
        assert!(!q.overflow);
    }

    #[test]
    fn a_stalled_window_keeps_the_newest_value_of_every_plugin_meter() {
        let mut q = Inbox::default();
        assert!(q.push(meter("quiet", 9, 0.5)));
        for index in 0..10_000u32 {
            if index == 40 {
                assert!(!q.push(event(7, "{}")));
            }
            let node = if index % 2 == 0 { "a" } else { "b" };
            assert!(!q.push(meter(node, index % 4, f64::from(index))));
            assert!(q.items.len() <= Inbox::MAX_ITEMS);
        }
        assert!(!q.overflow);
        q.merge_plugin_meters();
        assert_eq!(
            summary(&q),
            [
                "#7",
                "a 0=9996.0 2=9998.0",
                "b 1=9997.0 3=9999.0",
                "quiet 9=0.5"
            ]
        );

        assert_eq!(std::mem::take(&mut q).events().count(), 4);
        assert!(
            q.push(meter("a", 0, 0.1)),
            "an emptied inbox must wake the window again"
        );
    }

    #[test]
    fn merging_never_moves_plugin_meters_across_a_fence() {
        for fence in [13, 23, 24] {
            let mut q = Inbox::default();
            q.push(meter("a", 1, 0.1));
            q.push(event(14, "{}"));
            q.push(meter("a", 2, 0.2));
            q.push(event(7, "{}"));
            q.push(event(fence, r#"{"node_id":"a","status":"invalidated"}"#));
            q.push(event(14, "{}"));
            for index in 0..Inbox::MAX_ITEMS {
                q.push(meter("a", 3, index as f64));
            }
            q.push(event(5, "last"));
            q.merge_plugin_meters();
            let fence = format!("#{fence}");
            assert_eq!(
                summary(&q),
                [
                    "#14",
                    "a 1=0.1 2=0.2",
                    "#7",
                    &fence,
                    "#14",
                    "a 3=1023.0",
                    "#5"
                ]
            );
            assert!(!q.overflow);
        }
    }

    #[test]
    fn a_full_inbox_still_follows_the_meters_it_holds() {
        let mut q = Inbox::default();
        q.push(meter("a", 1, 0.1));
        for index in 1..Inbox::MAX_ITEMS {
            q.push(event(14, index.to_string()));
        }
        q.push(meter("a", 1, 0.2));
        q.push(meter("a", 2, 0.3));
        assert_eq!(q.items.len(), Inbox::MAX_ITEMS);
        assert_eq!(summary(&q).last().unwrap(), "a 1=0.2 2=0.3");
        assert!(q
            .items
            .iter()
            .zip(1..Inbox::MAX_ITEMS)
            .all(|(e, i)| e.message() == i.to_string()));
        assert!(!q.overflow);

        // Nothing is left to merge, so losing an ordered event is reported.
        assert!(!q.push(event(14, "lost")));
        assert_eq!(q.items.len(), Inbox::MAX_ITEMS);
        assert_eq!(summary(&q).last().unwrap(), "a 1=0.2 2=0.3");
        assert!(q.overflow);
    }

    #[test]
    fn plugin_meters_also_merge_at_the_byte_limit() {
        let mut q = Inbox::default();
        q.push(event(13, "x".repeat(Inbox::MAX_BYTES - 200)));
        for index in 0..100 {
            q.push(meter("a", 1, f64::from(index)));
        }
        q.merge_plugin_meters();
        assert_eq!(summary(&q), ["#13", "a 1=99.0"]);
        assert!(!q.overflow);
    }

    /// A report of these failed plug-ins, as `(node id, fault number)`.
    fn faults(nodes: &[(&str, u64)]) -> Event {
        let nodes: Vec<_> = nodes
            .iter()
            .map(|(id, fault)| serde_json::json!({"node_id":id,"fault":fault}))
            .collect();
        event(31, serde_json::json!({ "nodes": nodes }).to_string())
    }
    /// Ordered events that cannot be merged, up to the item limit.
    fn fill(q: &mut Inbox) {
        while q.items.len() < Inbox::MAX_ITEMS {
            let index = q.items.len();
            q.push(event(14, index.to_string()));
        }
    }
    /// Kind and message of everything the window receives, in order.
    fn delivered(q: &mut Inbox) -> Vec<(u32, String)> {
        std::mem::take(q)
            .events()
            .map(|e| (e.kind(), e.message().to_owned()))
            .collect()
    }
    fn sent(event: Event) -> (u32, String) {
        (event.kind(), event.message().to_owned())
    }

    #[test]
    fn fault_reports_keep_their_place_while_there_is_room() {
        let script = || {
            [
                faults(&[("a", 1)]),
                event(7, r#"{"status":"Running"}"#),
                faults(&[]),
                event(4, "graph snapshot applied"),
                faults(&[("b", 2)]),
                event(5, "last"),
            ]
        };
        let mut q = Inbox::default();
        for (index, item) in script().into_iter().enumerate() {
            assert_eq!(q.push(item), index == 0);
        }
        assert!(q.faults.is_none() && !q.overflow);
        assert_eq!(delivered(&mut q), script().map(sent));

        // Merging meters makes room, so nothing has to be held back.
        for index in 0..Inbox::MAX_ITEMS {
            q.push(meter("a", 1, index as f64));
        }
        q.push(faults(&[("a", 3)]));
        q.push(event(4, "graph snapshot applied"));
        assert_eq!(summary(&q), ["a 1=1023.0", "#31", "#4"]);
        assert!(q.faults.is_none() && !q.overflow);
    }

    #[test]
    fn a_full_inbox_holds_only_the_newest_fault_report_and_delivers_it_last() {
        let mut q = Inbox::default();
        q.push(faults(&[("a", 1)]));
        fill(&mut q);
        for report in [&[("a", 1), ("b", 2)][..], &[], &[("b", 3)]] {
            assert!(!q.push(faults(report)));
            assert_eq!(q.items.len(), Inbox::MAX_ITEMS);
        }
        // Every report is a complete one, so nothing has been lost so far.
        assert!(!q.overflow);
        // This is, and it does not take the report with it.
        q.push(event(4, "graph snapshot applied"));
        assert!(q.overflow);

        let events = delivered(&mut q);
        assert_eq!(events.len(), Inbox::MAX_ITEMS + 1);
        assert_eq!(events[0], sent(faults(&[("a", 1)])));
        assert!(events[1..Inbox::MAX_ITEMS]
            .iter()
            .zip(1..)
            .all(|(e, i)| *e == (14, i.to_string())));
        assert_eq!(events[Inbox::MAX_ITEMS], sent(faults(&[("b", 3)])));

        // The report belonged to that batch. The next one starts empty.
        assert!(q.push(event(7, "{}")));
        assert_eq!(delivered(&mut q), [(7, "{}".to_owned())]);
    }

    #[test]
    fn a_fault_report_that_fits_replaces_the_one_held_back() {
        // A small event can still fit after a longer one did not.
        let clear = faults(&[]).message().len();
        let full = || {
            let mut q = Inbox::default();
            q.push(event(13, "x".repeat(Inbox::MAX_BYTES - clear - 3)));
            q.push(faults(&[("a", 1)]));
            assert!(q.faults.is_some());
            q.push(event(4, "ack"));
            assert_eq!(summary(&q), ["#13", "#4"]);
            assert!(!q.overflow);
            q
        };
        let mut q = full();
        assert_eq!(
            delivered(&mut q)[1..],
            [(4, "ack".to_owned()), sent(faults(&[("a", 1)]))]
        );
        let mut q = full();
        q.push(faults(&[]));
        assert!(q.faults.is_none() && !q.overflow);
        assert_eq!(
            delivered(&mut q)[1..],
            [(4, "ack".to_owned()), sent(faults(&[]))]
        );
    }

    #[test]
    fn the_board_ends_up_with_the_faults_of_the_live_graph_after_a_stall() {
        use crate::app::{State, Status};
        fn receive(s: &mut State, q: &mut Inbox) {
            for event in std::mem::take(q).events() {
                if event.is_plugin_faults() {
                    s.plugin_faults(event.message());
                }
            }
        }
        let marked = |s: &State, id: &str| s.dropped_out(s.editor.graph.node(id).unwrap());
        let show = |s: &mut State, graph: Graph| {
            s.editor.load(graph.clone());
            s.session.committed = Some(graph);
            s.session.pending = false;
        };

        // A plug-in fails while the window is stalled.
        let mut graph = Graph::starter(1, 2);
        let id = graph.insert_plugin("D:/gate.vst3", "Gate", None).unwrap();
        let mut s = State::default();
        s.session.status = Status::Live;
        s.session.running = true;
        show(&mut s, graph.clone());
        let mut q = Inbox::default();
        fill(&mut q);
        q.push(faults(&[(&id, 1)]));
        receive(&mut s, &mut q);
        assert!(marked(&s, &id) && s.error);

        // Another plug-in takes over its node id during the next stall. The
        // report that ends the old fault is the one without room.
        graph.node_mut(&id).unwrap().path = "D:/other.vst3".into();
        s.session.pending = true;
        q.push(faults(&[(&id, 2)]));
        fill(&mut q);
        q.push(faults(&[]));
        q.push(event(4, "graph snapshot applied"));
        assert!(q.overflow);
        receive(&mut s, &mut q);
        show(&mut s, graph);
        assert!(!marked(&s, &id));

        // The replacement fails as well, with nothing but its last report left.
        s.session.pending = true;
        q.push(faults(&[(&id, 2)]));
        fill(&mut q);
        q.push(faults(&[]));
        q.push(faults(&[(&id, 3)]));
        receive(&mut s, &mut q);
        s.session.pending = false;
        assert!(marked(&s, &id));
    }
}
