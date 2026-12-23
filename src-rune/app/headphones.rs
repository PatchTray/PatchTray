//! Explicit post-effects monitoring. Only the selected main output is copied.
//! The main graph, master gain, preset and Windows defaults never change here.
use super::*;
use crate::audio_config::{DeviceBackend, DeviceDescriptor};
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
    pub sample_rate: u32,
    pub buffer_size: u32,
    pub latency_ms: f64,
    pub xruns: u64,
}

pub struct Monitor {
    pub selected: String,
    pub source: String,
    pub gain: f64,
    pub muted: bool,
    pub safe: bool,
    pub report: Report,
    /// No acknowledgement for Stop. Never claim an output is silent in
    /// this state or allow a second Start to race the old device.
    pub stop_unconfirmed: bool,
    token: u64,
    route: Option<Route>,
    deadline: Option<Instant>,
}
impl Default for Monitor {
    fn default() -> Self {
        Self {
            selected: String::new(),
            source: String::new(),
            gain: -24.,
            muted: false,
            safe: false,
            report: Report::default(),
            stop_unconfirmed: false,
            token: 0,
            route: None,
            deadline: None,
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
        let Ok(reply) = serde_json::from_str::<Report>(msg) else {
            return false;
        };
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
    /// Secondary output is always Windows shared. A render-only device is
    /// usable even when no Windows microphone is installed (e.g. ASIO mic).
    pub fn headphone_choices(&self) -> Vec<&DeviceDescriptor> {
        let main = if self.running() {
            self.session.device.as_ref()
        } else {
            self.settings.audio_device.as_ref()
        }
        .and_then(|d| d.output_endpoint_id.as_deref());
        let mut seen = HashSet::new();
        self.picker
            .catalog
            .descriptors
            .iter()
            .filter(|row| {
                row.backend == DeviceBackend::WasapiShared
                    && (row.duplex
                        || row.unavailable_reason
                            == Some(crate::audio_config::UnavailableReason::RenderOnly))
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
    fn headphone_route(&self) -> Result<Route, &'static str> {
        if self.headphones.stop_unconfirmed {
            return Err(
                "Extra output status is unknown. Stop main audio before starting another copy.",
            );
        }
        if !self.running() || self.session.status != Status::Live {
            return Err("Start a Windows Audio or ASIO route first.");
        }
        if self.session.changed || self.session.pending {
            return Err("Finish updating your main route before monitoring it.");
        }
        let h = &self.headphones;
        self.copy_route(&h.selected, &h.source, h.safe)
    }
    /// The copy of one output of the live graph on the open stream. Edits that
    /// the engine does not have yet make no difference.
    fn copy_route(&self, output: &str, source: &str, safe: bool) -> Result<Route, &'static str> {
        let device = self
            .session
            .device
            .as_ref()
            .ok_or("Choose a primary output device first.")?;
        crate::audio_config::validate_config_structure(device)
            .map_err(|_| "Choose the main audio device again.")?;
        let main = match device.backend {
            DeviceBackend::WasapiShared => Main::Windows(
                device
                    .output_endpoint_id
                    .as_ref()
                    .filter(|v| !v.is_empty())
                    .ok_or("Choose a primary output device first.")?
                    .clone(),
            ),
            DeviceBackend::Asio => {
                if crate::insert_advice::is_insert_driver(&device.display_name)
                    || self
                        .session
                        .caps
                        .as_ref()
                        .is_some_and(|c| c.vm_profile.is_some())
                {
                    return Err("Use VoiceMeeter to monitor an Insert route.");
                }
                Main::Asio(device.display_name.clone())
            }
            _ => return Err("An extra output requires Windows Audio or ASIO on the main route."),
        };
        if output.is_empty() {
            return Err("Choose headphones or a virtual cable for the extra output.");
        }
        if matches!(&main, Main::Windows(id) if id.eq_ignore_ascii_case(output)) {
            return Err("Choose a different device from the primary output.");
        }
        if !self
            .headphone_choices()
            .iter()
            .any(|r| r.output_endpoint_id.as_deref() == Some(output))
        {
            return Err("The extra output is unavailable. Reconnect it or choose another device.");
        }
        let node = self
            .session
            .committed
            .as_ref()
            .filter(|g| fed(g, source))
            .and_then(|g| g.node(source))
            .filter(|n| n.kind == Kind::Output)
            .ok_or("Choose a routed output to copy.")?;
        let binding = node
            .binding
            .as_ref()
            .ok_or("Select the primary output channels first.")?;
        crate::audio_config::validate_binding_shape(binding)
            .map_err(|_| "Invalid output channel map.")?;
        let channels = match binding.channels[..] {
            [ch] => [ch, ch],
            [l, r] => [l, r],
            _ => return Err("Use a mono or stereo output."),
        };
        if self.session.caps.as_ref().is_none_or(|caps| {
            channels
                .iter()
                .any(|ch| *ch as usize >= caps.output_channel_names.len())
        }) {
            return Err("The source channels are no longer available.");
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
    pub fn headphone_hint(&self) -> Option<&'static str> {
        self.headphone_route().err()
    }
    fn send_headphones(&mut self, route: Option<Route>, gain: f64, muted: bool) -> bool {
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
        let Some(route) = self.report(self.headphone_route().map_err(str::to_string)) else {
            return;
        };
        self.clear_notice();
        self.send_headphones(Some(route), self.headphones.gain.min(-24.), false);
    }
    pub fn stop_headphones(&mut self) {
        if self.headphones.active() {
            self.send_headphones(None, self.headphones.gain, false);
        }
    }
    pub fn set_headphone_level(&mut self, delta: f64, toggle_mute: bool) {
        if !delta.is_finite() || !self.headphones.running() {
            return;
        }
        let gain = ((self.headphones.gain + delta) * 10.)
            .round()
            .clamp(-600., 0.)
            / 10.;
        let muted = self.headphones.muted ^ toggle_mute;
        if gain == self.headphones.gain && !toggle_mute {
            return;
        }
        self.send_headphones(self.headphones.route.clone(), gain, muted);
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
        h.muted = false;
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

#[cfg(feature = "inspection")]
impl State {
    pub(crate) fn simulate_headphones(&mut self) {
        assert!(self.host.is_none());
        self.headphones.selected = self.headphone_choices()[0]
            .output_endpoint_id
            .clone()
            .unwrap();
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
