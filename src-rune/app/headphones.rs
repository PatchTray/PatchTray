//! Explicit post-effects monitoring. Only the selected main output is copied.
//! The main graph, master gain, preset and Windows defaults never change here.
use super::*;
use crate::audio_config::{DeviceBackend, DeviceDescriptor, UnavailableReason};
use crate::devices::virtual_cable::{self, COPY_LOOP};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashSet;

const TIMEOUT: Duration = Duration::from_secs(8);

/// Keep the primary identity independent of the secondary endpoint. An
/// ASIO driver's exact name is not a Windows render device identifier.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Main {
    Windows(String),
    Asio(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Route {
    main: Main,
    output: String,
    node: String,
    channels: [u32; 2],
    safe: bool,
    /// The stream it was started on, as rate, buffer and channel layout.
    stream: (Option<u32>, Option<u32>, Option<String>),
}
/// Why no copy can start: the state in a few words, and what helps as a sentence.
#[derive(Clone, Copy, Debug)]
pub struct Missing {
    pub state: &'static str,
    pub helps: &'static str,
}
fn missing(state: &'static str, helps: &'static str) -> Missing {
    Missing { state, helps }
}
/// Whether an input records what an output plays, by their Windows names. VB-CABLE
/// gives back at "CABLE Output" what goes to "CABLE Input". Both ends of a Virtual
/// Audio Cable have one name, and "Stereo Mix" records its own adapter.
fn records(input: &str, output: &str) -> bool {
    let parts = |name: &str| {
        let name = name.to_lowercase();
        let (end, adapter) = name.split_once('(').unwrap_or((&name, ""));
        (end.trim().to_owned(), adapter.trim().to_owned())
    };
    let ((from, of), (to, on)) = (parts(input), parts(output));
    let same = of == on;
    if !same && !of.is_empty() && !on.is_empty() {
        return false;
    }
    let ends = from.strip_suffix(" output").zip(to.strip_suffix(" input"));
    ends.is_some_and(|(a, b)| a == b && a.contains("cable"))
        || from == to && of.contains("cable")
        || same && !of.is_empty() && crate::remap::is_loopback_endpoint(input)
}
/// Whether an output of the graph is reached by a source. The live graph can
/// differ from the one on the board, which `Editor::routed` is about.
fn fed(graph: &Graph, output: &str) -> bool {
    let mut seen = HashSet::new();
    let mut stack = vec![output];
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let kind = graph.node(id).map(|n| n.kind);
        if matches!(kind, Some(Kind::Input | Kind::Midi)) {
            return true;
        }
        let cables = graph.connections.iter().filter(|c| c.target == id);
        stack.extend(cables.map(|c| c.source.as_str()));
    }
    false
}
impl Route {
    fn payload(&self, token: u64, gain: f64, muted: bool, update_only: bool) -> String {
        let mut payload = json!({"enabled":true,"token":token.to_string(),
            "output_endpoint_id":self.output,"source_channels":self.channels,
            "gain_db":gain,"muted":muted,"safe_buffer":self.safe,"update_only":update_only});
        match &self.main {
            Main::Windows(id) => payload["primary_output_endpoint_id"] = json!(id),
            Main::Asio(driver) => payload["primary_asio_driver"] = json!(driver),
        }
        payload.to_string()
    }
}

#[derive(Default, Debug, PartialEq, Eq, Deserialize, Clone, Copy)]
pub enum Phase {
    #[default]
    Stopped,
    Starting,
    Running,
    Stopping,
    Disconnected,
    Error,
}
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Report {
    pub status: Phase,
    token: String,
    output_endpoint_id: String,
    pub message: String,
    /// Which refusal the message is about, where the app says it in its own words.
    error_code: String,
    pub sample_rate: u32,
    pub buffer_size: u32,
    pub latency_ms: f64,
    pub xruns: u64,
}

pub struct Monitor {
    pub selected: String,
    pub source: String,
    pub gain: f64,
    /// The level at which it was last heard. It can be set higher while muted.
    heard: f64,
    pub muted: bool,
    pub safe: bool,
    pub report: Report,
    /// No acknowledgement for Stop. Never claim an output is silent in
    /// this state or allow a second Start to race the old device.
    pub stop_unconfirmed: bool,
    token: u64,
    route: Option<Route>,
    deadline: Option<Instant>,
    /// Takes every request, as the engine would, in a test that has none.
    #[cfg(test)]
    pub(crate) stand_in: bool,
}
impl Default for Monitor {
    fn default() -> Self {
        Self {
            selected: String::new(),
            source: String::new(),
            gain: -24.,
            heard: -24.,
            muted: false,
            safe: false,
            report: Report::default(),
            stop_unconfirmed: false,
            token: 0,
            route: None,
            deadline: None,
            #[cfg(test)]
            stand_in: false,
        }
    }
}
impl Monitor {
    pub fn active(&self) -> bool {
        self.route.is_some()
    }
    pub fn running(&self) -> bool {
        self.report.status == Phase::Running && self.active()
    }
    pub fn pending(&self) -> bool {
        matches!(self.report.status, Phase::Starting | Phase::Stopping)
    }
    fn request(&mut self, route: Option<Route>, gain: f64, muted: bool) {
        self.token = self.token.wrapping_add(1);
        self.deadline = Some(Instant::now() + TIMEOUT);
        let update = self.running() && route.is_some();
        self.route = route;
        self.gain = gain;
        self.muted = muted;
        if !muted {
            self.heard = gain;
        }
        if !update {
            self.report = Report {
                status: if self.active() {
                    Phase::Starting
                } else {
                    Phase::Stopping
                },
                ..Report::default()
            };
        }
    }
    fn receive(&mut self, msg: &str) -> bool {
        let Ok(mut reply) = serde_json::from_str::<Report>(msg) else {
            return false;
        };
        if reply.error_code == controls::VIRTUAL_CABLE_LOOP {
            reply.message = COPY_LOOP.into();
        }
        if self.token == 0 || reply.token != self.token.to_string() {
            return false;
        }
        match reply.status {
            Phase::Running => {
                let Some(active) = &self.route else {
                    return false;
                };
                if active.output != reply.output_endpoint_id {
                    return false;
                }
            }
            Phase::Error | Phase::Disconnected | Phase::Stopped => {
                self.route = None;
                self.stop_unconfirmed = false;
            }
            _ => return false,
        }
        self.deadline = None;
        self.report = reply;
        true
    }
}

impl State {
    /// The main route that an extra output goes with.
    fn main_route(&self) -> Option<&AudioDeviceConfig> {
        if self.running() {
            self.session.device.as_ref()
        } else {
            self.settings.audio_device.as_ref()
        }
    }
    /// Where the extra output plays, while it does.
    pub fn copy_plays_to(&self) -> Option<&str> {
        Some(self.headphones.route.as_ref()?.output.as_str())
    }
    /// What an extra output says about itself, if it is an end of a virtual cable. It
    /// cannot be chosen while the main input records it.
    pub fn copy_note(&self, row: &DeviceDescriptor) -> Option<virtual_cable::Note> {
        let input = self
            .main_route()
            .and_then(|device| device.input_endpoint_id.as_deref());
        virtual_cable::Note::extra(
            &self.picker.catalog.descriptors,
            row,
            self.copy_howls(input, row.output_endpoint_id.as_deref()),
        )
    }
    fn copy_howls(&self, input: Option<&str>, output: Option<&str>) -> bool {
        crate::audio_config::is_virtual_cable_loop(&self.picker.catalog.descriptors, input, output)
    }
    /// Secondary output is always Windows shared. A render-only device is
    /// usable even when no Windows microphone is installed (e.g. ASIO mic). One
    /// that would howl is listed as well, to say that: see `copy_note`.
    pub fn headphone_choices(&self) -> Vec<&DeviceDescriptor> {
        let main = self
            .main_route()
            .and_then(|d| d.output_endpoint_id.as_deref());
        let mut seen = HashSet::new();
        self.picker
            .catalog
            .descriptors
            .iter()
            .filter(|row| {
                row.backend == DeviceBackend::WasapiShared
                    && (row.duplex
                        || matches!(
                            row.unavailable_reason,
                            Some(
                                UnavailableReason::RenderOnly | UnavailableReason::VirtualCableLoop
                            )
                        ))
                    && row.output_endpoint_id.as_deref().is_some_and(|id| {
                        !id.is_empty()
                            && main.is_none_or(|x| !x.eq_ignore_ascii_case(id))
                            && seen.insert(id)
                    })
            })
            .collect()
    }
    pub fn headphone_sources(&self) -> impl Iterator<Item = &graph::Node> {
        self.editor
            .graph
            .nodes
            .iter()
            .filter(|n| n.kind == Kind::Output && self.editor.routed(&n.id))
    }
    pub(super) fn prepare_headphones(&mut self) {
        if self.headphones.active() {
            return;
        }
        let native = &self.settings.preferences.native;
        if self.headphones.selected.is_empty() {
            self.headphones.selected = native.headphone_endpoint.clone();
            self.headphones.safe = native.headphone_safe_buffer;
        }
        let sources: Vec<String> = self.headphone_sources().map(|n| n.id.clone()).collect();
        if !sources.contains(&self.headphones.source) {
            self.headphones.source = sources.first().cloned().unwrap_or_default();
        }
    }
    fn headphone_route(&self) -> Result<Route, Missing> {
        if self.headphones.stop_unconfirmed {
            return Err(missing(
                "main audio must stop first",
                "Extra output status is unknown. Stop main audio before starting another copy.",
            ));
        }
        if !self.running() || self.session.status != Status::Live {
            return Err(missing(
                "main audio is not running",
                "Start a Windows Audio or ASIO route first.",
            ));
        }
        if self.session.changed || self.session.pending {
            return Err(missing(
                "main route has unapplied changes",
                "Finish updating your main route before monitoring it.",
            ));
        }
        let h = &self.headphones;
        self.copy_route(&h.selected, &h.source, h.safe)
    }
    /// What the copy says about itself, if it does.
    pub(crate) fn copy_trouble(&self) -> Option<&str> {
        let report = &self.headphones.report;
        let told = !report.message.is_empty() && report.status != Phase::Stopped;
        told.then_some(&*report.message)
    }
    /// Whether this driver is one of the Inserts of VoiceMeeter: by its name, or by what
    /// the check of the open one has found.
    pub(super) fn is_insert(&self, device: &AudioDeviceConfig) -> bool {
        let session = &self.session;
        let open = session.device.as_ref();
        let open = open.is_some_and(|open| open.display_name == device.display_name);
        let found = session.caps.as_ref().filter(|_| open);
        crate::insert_advice::is_insert_driver(&device.display_name)
            || found.is_some_and(|caps| caps.vm_profile.is_some())
    }
    /// The copy of one output of the live graph on the open stream. Edits that
    /// the engine does not have yet make no difference.
    fn copy_route(&self, output: &str, source: &str, safe: bool) -> Result<Route, Missing> {
        let no_main = missing(
            "no main output device",
            "Choose a primary output device first.",
        );
        let device = self.session.device.as_ref().ok_or(no_main)?;
        crate::audio_config::validate_config_structure(device).map_err(|_| {
            missing(
                "main audio device is not valid",
                "Choose the main audio device again.",
            )
        })?;
        let main = match device.backend {
            DeviceBackend::WasapiShared => Main::Windows(
                device
                    .output_endpoint_id
                    .as_ref()
                    .filter(|v| !v.is_empty())
                    .ok_or(no_main)?
                    .clone(),
            ),
            DeviceBackend::Asio => {
                if self.is_insert(device) {
                    return Err(missing(
                        "main route is a VoiceMeeter insert",
                        "Use VoiceMeeter to monitor an Insert route.",
                    ));
                }
                Main::Asio(device.display_name.clone())
            }
            _ => {
                return Err(missing(
                    "main route is not Windows Audio or ASIO",
                    "An extra output requires Windows Audio or ASIO on the main route.",
                ))
            }
        };
        if output.is_empty() {
            return Err(missing(
                "no device chosen",
                "Choose headphones or a virtual cable for the extra output.",
            ));
        }
        if matches!(&main, Main::Windows(id) if id.eq_ignore_ascii_case(output)) {
            return Err(missing(
                "chosen device is the main output",
                "Choose a different device from the primary output.",
            ));
        }
        if self.copy_howls(device.input_endpoint_id.as_deref(), Some(output)) {
            return Err(missing("would howl", COPY_LOOP));
        }
        if !self
            .headphone_choices()
            .iter()
            .any(|r| r.output_endpoint_id.as_deref() == Some(output))
        {
            return Err(missing(
                "chosen device is unavailable",
                "The extra output is unavailable. Reconnect it or choose another device.",
            ));
        }
        let node = self
            .session
            .committed
            .as_ref()
            .filter(|g| fed(g, source))
            .and_then(|g| g.node(source))
            .filter(|n| n.kind == Kind::Output)
            .ok_or(missing(
                "no output to copy",
                "Choose a routed output to copy.",
            ))?;
        let binding = node.binding.as_ref().ok_or(missing(
            "main output has no channels",
            "Select the primary output channels first.",
        ))?;
        crate::audio_config::validate_binding_shape(binding).map_err(|_| {
            missing(
                "output channels are not valid",
                "Invalid output channel map.",
            )
        })?;
        let channels = match binding.channels[..] {
            [ch] => [ch, ch],
            [l, r] => [l, r],
            _ => {
                return Err(missing(
                    "output is not mono or stereo",
                    "Use a mono or stereo output.",
                ))
            }
        };
        if self.session.caps.as_ref().is_none_or(|caps| {
            channels
                .iter()
                .any(|ch| *ch as usize >= caps.output_channel_names.len())
        }) {
            return Err(missing(
                "source channels are gone",
                "The source channels are no longer available.",
            ));
        }
        Ok(Route {
            main,
            output: output.to_owned(),
            channels,
            node: source.to_owned(),
            safe,
            stream: (
                device.sample_rate_hz,
                device.buffer_size_samples,
                device.last_layout_fingerprint.clone(),
            ),
        })
    }
    pub fn headphone_missing(&self) -> Option<Missing> {
        self.headphone_route().err()
    }
    #[cfg(test)]
    pub fn headphone_hint(&self) -> Option<&'static str> {
        self.headphone_missing().map(|missing| missing.helps)
    }
    /// Whether the main input records what the chosen device plays, so that a copy
    /// would come back in. Only a warning: the names are all there is to go by. That is
    /// for what the engine does not know as a virtual cable. A loop through one that it
    /// does know cannot start: see `copy_howls`.
    pub fn copy_feeds_back(&self) -> bool {
        let Some(device) = &self.session.device else {
            return false;
        };
        let Some(input) = device.input_endpoint_id.as_deref() else {
            return false;
        };
        let output = &*self.headphones.selected;
        let rows = &self.picker.catalog.descriptors;
        // The names in the list of devices, and the identity where it is one.
        let inputs = rows
            .iter()
            .filter(|row| row.input_endpoint_id.as_deref() == Some(input))
            .map(|row| crate::devices::endpoint(row, true))
            .chain([input]);
        let outputs: Vec<_> = rows
            .iter()
            .filter(|row| row.output_endpoint_id.as_deref() == Some(output))
            .map(|row| crate::devices::endpoint(row, false))
            .chain([output])
            .collect();
        inputs
            .into_iter()
            .any(|input| outputs.iter().any(|output| records(input, output)))
    }
    /// The only way by which a level of the copy reaches the engine.
    fn send_headphones(&mut self, route: Option<Route>, gain: f64, muted: bool) -> bool {
        #[cfg(test)]
        if self.headphones.stand_in {
            self.headphones.request(route, gain, muted);
            self.log_levels();
            // Nothing answers, however long the test takes.
            self.headphones.deadline = None;
            return true;
        }
        let Some(host) = &self.host else {
            self.fail("The audio engine is unavailable in this view.");
            return false;
        };
        let token = self.headphones.token.wrapping_add(1);
        let payload = match &route {
            Some(route) => route.payload(token, gain, muted, self.headphones.running()),
            None => json!({"enabled":false,"token":token.to_string()}).to_string(),
        };
        if let Err(e) = state::enqueue_engine_command(
            &host.state,
            state::cmd_kind::SET_HEADPHONE_MONITOR,
            payload,
        ) {
            self.fail(e);
            return false;
        }
        self.headphones.request(route, gain, muted);
        true
    }
    pub fn start_headphones(&mut self) {
        if self.headphones.pending() || self.headphones.active() || self.picker.scanning {
            return;
        }
        let route = self.headphone_route();
        let Some(route) = self.report(route.map_err(|missing| missing.helps.to_owned())) else {
            return;
        };
        self.clear_notice();
        self.rises.climb(ui::Gain::Copy, None);
        self.send_headphones(Some(route), self.headphones.gain.min(-24.), false);
    }
    pub fn stop_headphones(&mut self) {
        if self.headphones.active() {
            self.send_headphones(None, self.headphones.gain, false);
        }
    }
    /// Down works at once. What can be heard goes up only as fast as `ui::Rises`
    /// lets it, and that includes a copy that was turned up while it was muted: it
    /// comes back as it was last heard and climbs from there.
    pub fn set_headphone_level(&mut self, delta: f64, toggle_mute: bool) {
        if !delta.is_finite() || !self.headphones.running() {
            return;
        }
        let copy = ui::Gain::Copy;
        let (now, was_muted) = (self.headphones.gain, self.headphones.muted);
        let muted = was_muted ^ toggle_mute;
        // Nobody hears a muted copy, so it is set to where it was going.
        let from = if muted {
            self.rises.heading(copy, now)
        } else {
            now
        };
        let set = ((from + delta) * 10.).round().clamp(-600., 0.) / 10.;
        let mut gain = set;
        if !muted && set > now {
            gain = self.rises.rise(copy, now, set, self.time);
        }
        if was_muted && !muted {
            gain = gain.min(self.headphones.heard);
        }
        if gain == now && !toggle_mute {
            return;
        }
        if muted || set < now {
            self.rises.climb(copy, None);
        }
        if !self.send_headphones(self.headphones.route.clone(), gain, muted) {
            self.rises.climb(copy, None);
        } else if was_muted && !muted {
            self.rises.climb(copy, (gain < set).then_some(set));
        }
    }
    pub(super) fn receive_headphones(&mut self, msg: &str) -> bool {
        let was_running = self.headphones.running();
        if !self.headphones.receive(msg) {
            return false;
        }
        let state = self.headphones.report.status;
        if state == Phase::Running && !was_running {
            let id = self.headphones.selected.clone();
            let label = self
                .headphone_choices()
                .into_iter()
                .find(|row| row.output_endpoint_id.as_ref() == Some(&id))
                .map(|r| crate::devices::endpoint(r, false).to_owned())
                .unwrap_or_default();
            let prefs = &mut self.settings.preferences.native;
            prefs.headphone_endpoint = id;
            prefs.headphone_name = label;
            prefs.headphone_safe_buffer = self.headphones.safe;
            self.persist();
        }
        if state == Phase::Error || state == Phase::Disconnected {
            self.fail(format!(
                "Extra output stopped. {}",
                self.headphones.report.message
            ));
        } else if was_running && state == Phase::Stopped && self.dialog != Dialog::Headphones {
            self.notice("Extra output stopped.");
        }
        true
    }
    pub(super) fn primary_ended(&mut self) {
        // Stop also invalidates the native tap, even if an earlier Start is in
        // the queue. Invalidate its acknowledgement before the next session.
        let h = &mut self.headphones;
        h.token = h.token.wrapping_add(1);
        h.deadline = None;
        h.route = None;
        h.report = Report::default();
        h.stop_unconfirmed = false;
        h.gain = -24.;
        h.heard = -24.;
        h.muted = false;
        self.rises.climb(ui::Gain::Copy, None);
    }
    /// Whether the live route still is the one that the copy was started on.
    /// An edit that waits for its own apply is checked again after that.
    fn copy_holds(&self) -> bool {
        self.headphones.route.as_ref().is_some_and(|active| {
            !self.headphones.stop_unconfirmed
                && self.running()
                && self.session.status == Status::Live
                && !self.layout_unchecked()
                && self
                    .copy_route(&active.output, &active.node, active.safe)
                    .is_ok_and(|now| now == *active)
        })
    }
    pub(super) fn recheck_headphones(&mut self) {
        if self.headphones.active() && !self.copy_holds() {
            self.stop_headphones();
            self.notice("The output changed. Choose the channels you want to monitor again.");
        }
    }
    pub(super) fn poll_headphones(&mut self, now: Instant, tx: &mut Tx) -> bool {
        let Some(end) = self.headphones.deadline else {
            return false;
        };
        if end > now {
            tx.wake_after_key(wake::HEADPHONES, end - now);
            return false;
        }
        self.monitor_timeout();
        true
    }
    fn monitor_timeout(&mut self) {
        self.headphones.deadline = None;
        if !self.headphones.active() || !self.send_headphones(None, self.headphones.gain, false) {
            self.headphones.report.status = Phase::Error;
            self.headphones.stop_unconfirmed = true;
        }
        self.fail("The extra output did not respond. Stop main audio to silence all outputs.");
    }
}

#[cfg(test)]
impl State {
    /// What the engine says about the copy by itself.
    pub(crate) fn copy_says(&mut self, status: &str, message: &str) {
        let h = &self.headphones;
        let words = json!({"status":status,"token":h.token.to_string(),"message":message,
            "output_endpoint_id":h.selected});
        assert!(self.receive_headphones(&words.to_string()));
    }
    /// The engine does not open the copy, and says why with a code.
    pub(crate) fn copy_is_refused(&mut self, code: &str, message: &str) {
        let h = &self.headphones;
        let words = json!({"status":"Error","token":h.token.to_string(),"message":message,
            "error_code":code,"output_endpoint_id":h.selected});
        assert!(self.receive_headphones(&words.to_string()));
    }
    /// The main audio has stopped, and the copy with it.
    pub(crate) fn main_ends(&mut self) {
        self.primary_ended();
        self.session.running = false;
        self.session.status = Status::Stopped;
    }
}

#[cfg(feature = "inspection")]
impl State {
    pub(crate) fn simulate_headphones(&mut self) {
        let first = self.headphone_choices()[0].output_endpoint_id.clone();
        self.simulate_copy_to(&first.unwrap());
    }
    pub(crate) fn simulate_copy_to(&mut self, output: &str) {
        assert!(self.host.is_none());
        self.headphones.selected = output.to_owned();
        let route = self.headphone_route().unwrap();
        let ack = json!({"status":"Running","output_endpoint_id":route.output,"token":"1",
            "sample_rate":48000,"buffer_size":480,"latency_ms":26.5,"xruns":0});
        self.headphones.request(Some(route), -24., false);
        assert!(self.headphones.receive(&ack.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        audio_config::DeviceBinding,
        devices::fixture::{caps, pair},
        engine::Event,
        state::DeviceCatalogCache,
    };
    fn live() -> State {
        let mut s = State::default();
        let a = pair("USB", "Cable");
        s.picker.set_catalog(
            DeviceCatalogCache {
                revision: 1,
                descriptors: vec![
                    a.clone(),
                    pair("USB", "Headphones"),
                    pair("Line", "Headphones"),
                    pair("Line", "Speakers"),
                ],
            },
            None,
        );
        s.picker.choose(&a.catalog_id);
        s.picker.accept(caps(&a));
        s.set_device(false);
        s.session.status = Status::Live;
        s.session.running = true;
        s.session.device = s.settings.audio_device.clone();
        s.session.committed = Some(s.editor.graph.clone());
        s.open(Dialog::Headphones);
        s
    }
    fn emit(s: &mut State, status: &str, token: u64) -> bool {
        let ack = json!({"status":status,"token":token.to_string(),"message":"",
            "output_endpoint_id":"Headphones","sample_rate":48000,"buffer_size":480,"latency_ms":26.5,"xruns":4});
        s.ingest(Event {
            channel: "engine-event",
            data: json!({"kind":30,"message":ack.to_string()}),
        })
    }
    #[test]
    fn only_distinct_secondary_playback_devices_are_offered() {
        let mut s = live();
        let choices = s.headphone_choices();
        assert_eq!(choices.len(), 2);
        assert_eq!(choices[0].output_endpoint_id.as_deref(), Some("Headphones"));
        assert_eq!(choices[1].output_endpoint_id.as_deref(), Some("Speakers"));
        // No default and no re-identification by a repeated friendly name.
        for id in ["", "Cable", "EP-not-connected"] {
            s.headphones.selected = id.into();
            assert!(s.headphone_route().is_err());
        }
        s.headphones.selected = "Headphones".into();
        assert!(s.headphone_route().is_ok());
        s.session.pending = true;
        assert!(s.headphone_route().is_err());
        s.session.pending = false;
        s.session.changed = true;
        assert!(s.headphone_route().is_err());
        s.session.changed = false;
        s.session.device.as_mut().unwrap().backend = DeviceBackend::Asio;
        assert!(s.headphone_route().is_err());
    }
    #[test]
    fn asio_monitor_uses_driver_identity_and_a_render_only_destination() {
        let mut s = live();
        let device = s.session.device.as_mut().unwrap();
        device.backend = DeviceBackend::Asio;
        device.juce_type_name = "ASIO".into();
        device.display_name = "Interface ASIO".into();
        device.input_endpoint_id = None;
        device.output_endpoint_id = None;
        device.container_id = None;
        let mut output = pair("unused", "Cable");
        output.duplex = false;
        output.input_endpoint_id = None;
        output.input_endpoint_name = None;
        output.unavailable_reason = Some(crate::audio_config::UnavailableReason::RenderOnly);
        s.picker.catalog.descriptors = vec![output];
        s.headphones.selected = "Cable".into();
        let route = s.headphone_route().unwrap();
        assert_eq!(route.main, Main::Asio("Interface ASIO".into()));
        let updates: Value = serde_json::from_str(&route.payload(17, -18., true, true)).unwrap();
        assert!(updates.get("primary_output_endpoint_id").is_none());
        assert_eq!(updates["primary_asio_driver"], "Interface ASIO");
        assert_eq!(updates["output_endpoint_id"], "Cable");
        assert_eq!(updates["update_only"], true);
        assert_eq!(updates["muted"], true);
        s.session.device.as_mut().unwrap().display_name = "Another ASIO".into();
        assert_ne!(route, s.headphone_route().unwrap());
        s.session.device.as_mut().unwrap().display_name = "VoiceMeeter Insert Virtual ASIO".into();
        assert!(s.headphone_hint().unwrap().contains("Insert"));
        s.session.device.as_mut().unwrap().display_name = "Interface ASIO".into();
        s.session.caps.as_mut().unwrap().vm_profile =
            Some(crate::audio_config::VmProfile::PotatoInsert);
        assert!(s.headphone_hint().unwrap().contains("Insert"));
    }
    #[test]
    fn only_supported_primary_types_can_start_an_extra_output() {
        let mut s = live();
        for backend in [
            DeviceBackend::DirectSound,
            DeviceBackend::WasapiLowLatency,
            DeviceBackend::WasapiExclusive,
        ] {
            let device = s.session.device.as_mut().unwrap();
            device.backend = backend;
            device.juce_type_name = backend.juce_type_name().to_owned();
            s.headphones.selected = "Headphones".into();
            assert!(s
                .headphone_hint()
                .unwrap()
                .contains("Windows Audio or ASIO"));
        }
    }
    #[test]
    fn copy_uses_the_committed_channel_order_and_duplicates_mono() {
        let mut s = live();
        s.headphones.selected = "Headphones".into();
        let source = s.headphones.source.clone();
        let json: Value =
            serde_json::from_str(&s.headphone_route().unwrap().payload(13, -24., false, false))
                .unwrap();
        assert_eq!(
            json,
            json!({"enabled":true,"primary_output_endpoint_id":"Cable",
            "output_endpoint_id":"Headphones","token":"13","safe_buffer":false,
            "gain_db":-24.0,"muted":false,"update_only":false,"source_channels":[0,1]})
        );
        s.session
            .committed
            .as_mut()
            .unwrap()
            .node_mut(&source)
            .unwrap()
            .binding = Some(DeviceBinding::stereo([1, 0]));
        assert!(
            s.headphone_route().is_err(),
            "reversed pair is not a valid graph binding"
        );
        s.session
            .caps
            .as_mut()
            .unwrap()
            .output_channel_names
            .extend(["Three".to_string(), "Four".to_string()]);
        for (binding, expected) in [
            (DeviceBinding::mono(1), [1, 1]),
            (DeviceBinding::stereo([2, 3]), [2, 3]),
        ] {
            s.session
                .committed
                .as_mut()
                .unwrap()
                .node_mut(&source)
                .unwrap()
                .binding = Some(binding);
            assert_eq!(s.headphone_route().unwrap().channels, expected);
        }
        s.session.caps.as_mut().unwrap().output_channel_names.pop();
        assert!(s.headphone_route().is_err());
    }
    #[test]
    fn disconnected_headphones_never_stop_the_main_device_or_reopen_the_copy() {
        let mut s = live();
        s.headphones.selected = "Headphones".into();
        s.headphones
            .request(Some(s.headphone_route().unwrap()), -24., false);
        assert!(s.settings.preferences.native.headphone_endpoint.is_empty());
        assert!(emit(&mut s, "Running", 1));
        assert!(s.headphones.running());
        assert_eq!(s.headphones.report.xruns, 4);
        assert_eq!(
            s.settings.preferences.native.headphone_endpoint,
            "Headphones"
        );
        assert!(emit(&mut s, "Disconnected", 1));
        assert_eq!(s.session.status, Status::Live);
        assert!(!s.headphones.active());
        assert!(s.error);
        assert!(!emit(&mut s, "Running", 1));
        let mut next = live();
        next.settings.preferences.native = s.settings.preferences.native.clone();
        next.open(Dialog::Headphones);
        assert_eq!(next.headphones.selected, "Headphones");
        assert_eq!(next.headphones.gain, -24.);
        assert!(!next.headphones.active());
    }
    #[test]
    fn ambiguous_stop_blocks_restart_until_acknowledged_or_the_main_device_closes() {
        let mut s = live();
        s.headphones.selected = "Headphones".into();
        s.headphones.request(None, -24., false);
        s.monitor_timeout();
        assert!(s.headphones.stop_unconfirmed);
        assert!(s.headphone_route().is_err());
        assert!(!emit(&mut s, "Running", 1));
        assert!(emit(&mut s, "Stopped", 1));
        assert!(!s.headphones.stop_unconfirmed);
        s.headphones.request(None, -24., false);
        s.monitor_timeout();
        s.primary_ended();
        assert!(!s.headphones.stop_unconfirmed);
        assert!(!emit(&mut s, "Running", 2));
    }
    fn copying() -> State {
        let mut s = live();
        s.headphones.selected = "Headphones".into();
        s.headphones
            .request(Some(s.headphone_route().unwrap()), -24., false);
        assert!(emit(&mut s, "Running", 1));
        assert!(s.headphones.running() && s.copy_holds());
        s
    }
    #[test]
    fn an_edit_that_waits_for_the_last_one_does_not_stop_the_copy() {
        let mut s = copying();
        // The plug-in of the first edit is still loading.
        s.session.pending = true;
        let source = s.headphones.source.clone();
        let mut next = s.editor.graph.clone();
        next.node_mut(&source).unwrap().binding = Some(DeviceBinding::mono(1));
        next.connections.clear();
        s.editor.commit(next.clone(), true);
        s.update_live();
        assert!(s.session.changed && !s.editor.routed(&source));
        s.session.pending = false;
        assert!(s.headphone_route().is_err(), "no new copy until then");
        s.recheck_headphones();
        assert!(s.headphones.running() && !s.error, "{}", s.message);

        // The engine has the second edit now. It has no signal to copy.
        s.session.changed = false;
        s.session.committed = Some(next);
        assert!(!s.copy_holds());
    }
    #[test]
    fn the_copy_ends_with_the_stream_and_the_channels_it_was_started_on() {
        let device = |s: &mut State, change: fn(&mut AudioDeviceConfig)| {
            change(s.session.device.as_mut().unwrap());
        };
        let changes: [fn(&mut State); 9] = [
            |s| s.session.status = Status::Lost,
            |s| s.session.running = false,
            |s| s.session.committed = None,
            |s| s.session.caps.as_mut().unwrap().capability_revision = audio::UNCHECKED,
            |s| {
                let caps = s.session.caps.as_mut().unwrap();
                caps.output_channel_names.pop();
            },
            |s| {
                let source = s.headphones.source.clone();
                let live = s.session.committed.as_mut().unwrap();
                live.node_mut(&source).unwrap().binding = Some(DeviceBinding::mono(1));
            },
            |s| {
                let source = s.headphones.source.clone();
                let live = s.session.committed.as_mut().unwrap();
                live.connections.retain(|c| c.target != source);
            },
            |s| {
                let rows = &mut s.picker.catalog.descriptors;
                rows.retain(|r| r.output_endpoint_id.as_deref() != Some("Headphones"));
            },
            |s| s.headphones.stop_unconfirmed = true,
        ];
        for (i, change) in changes.into_iter().enumerate() {
            let mut s = copying();
            change(&mut s);
            assert!(!s.copy_holds(), "change {i}");
        }
        let streams: [fn(&mut AudioDeviceConfig); 4] = [
            |d| d.sample_rate_hz = Some(96000),
            |d| d.buffer_size_samples = Some(512),
            |d| d.last_layout_fingerprint = Some("moved".into()),
            |d| d.output_endpoint_id = Some("Speakers".into()),
        ];
        for (i, change) in streams.into_iter().enumerate() {
            let mut s = copying();
            device(&mut s, change);
            assert!(!s.copy_holds(), "stream {i}");
        }
        // Neither of these reaches the stream.
        let mut s = copying();
        device(&mut s, |d| d.auto_reconnect = !d.auto_reconnect);
        s.headphones.selected = "Speakers".into();
        assert!(s.copy_holds());
    }
    /// By their Windows names, as they are all there is to go by.
    #[test]
    fn an_input_that_records_the_other_end_is_known_by_its_name() {
        for (input, output, expected) in [
            ("CABLE Output", "CABLE Input", true),
            (
                "CABLE Output (VB-Audio Virtual Cable)",
                "CABLE Input (VB-Audio Virtual Cable)",
                true,
            ),
            (
                "CABLE-A Output (VB-Audio Cable A)",
                "CABLE-B Input (VB-Audio Cable B)",
                false,
            ),
            (
                "Line 1 (Virtual Audio Cable)",
                "Line 1 (Virtual Audio Cable)",
                true,
            ),
            (
                "Line 1 (Virtual Audio Cable)",
                "Line 2 (Virtual Audio Cable)",
                false,
            ),
            (
                "Stereo Mix (Realtek Audio)",
                "Speakers (Realtek Audio)",
                true,
            ),
            ("Stereo Mix (Realtek Audio)", "Headphones (USB DAC)", false),
            (
                "Microphone (USB Audio Device)",
                "Speakers (USB Audio Device)",
                false,
            ),
        ] {
            assert_eq!(records(input, output), expected, "{input} and {output}");
        }
    }
    #[test]
    fn late_status_cannot_reactivate_monitoring() {
        let mut s = live();
        s.headphones.selected = "Headphones".into();
        let route = s.headphone_route().unwrap();
        s.headphones.request(Some(route.clone()), -24., false);
        assert!(emit(&mut s, "Running", 1));
        s.headphones.request(Some(route.clone()), -33., true);
        assert!(!emit(&mut s, "Error", 1));
        assert!(s.headphones.running());
        assert!(s.headphones.muted);
        assert!(!s
            .headphones
            .receive(r#"{"status":"Running","token":"2","output_endpoint_id":"other"}"#));
        s.headphones.request(None, -33., false);
        assert!(!emit(&mut s, "Running", 2));
        assert!(emit(&mut s, "Stopped", 3));
        s.headphones.request(Some(route), -33., false);
        s.device_state(&json!({"status":"Disconnected"}));
        assert!(!s.headphones.active());
        assert!(!emit(&mut s, "Running", 4));
        assert_eq!(s.session.status, Status::Lost);
    }
}
