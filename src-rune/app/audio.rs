use super::*;
use crate::controls::ApplyScope;

/// Only the recovery policy may be changed in place without re-negotiating
/// the stream, moving the faders or stopping the headphone copy.
pub(super) fn same_stream(current: Option<&AudioDeviceConfig>, next: &AudioDeviceConfig) -> bool {
    current.is_some_and(|device| controls::same_stream(device, next))
}

enum Commit {
    Current,
    Document(Option<String>),
    MappedDocument(String, Graph),
    Channels,
}

impl State {
    pub fn rescan(&mut self) {
        let Some(host) = &self.host else { return };
        match controls::enumerate_devices(&host.state) {
            Ok(()) => {
                self.picker.scanning = true;
                self.picker.error = None;
                self.picker.caps = None;
                self.picker.probing = false;
                self.probe_deadline = Some(Instant::now() + Duration::from_secs(20));
            }
            Err(e) => self.picker.error = Some(e),
        }
    }
    pub fn probe(&mut self) {
        let Some(row) = self.picker.device().cloned() else {
            return;
        };
        let Some(host) = &self.host else {
            #[cfg(any(feature = "inspection", test))]
            if self.ready {
                self.picker.accept(crate::devices::fixture::caps(&row));
            }
            return;
        };
        self.picker.error = None;
        self.picker.probing = true;
        self.picker.caps = None;
        self.probe_deadline = Some(Instant::now() + Duration::from_secs(15));
        if let Err(e) = controls::probe_device(row, &host.state) {
            self.picker.error = Some(graph::error_message(&e));
            self.picker.probing = false;
        }
    }
    pub fn choose_device(&mut self, id: &str) {
        self.picker.choose(id);
        self.probe();
    }
    pub fn clear_device_filters(&mut self) {
        self.input_search = TextEdit::new("");
        self.output_search = TextEdit::new("");
    }
    /// A suggestion never persists a device or starts a stream. Reopening the
    /// picker, rescanning or changing Windows defaults cannot change a draft.
    pub(crate) fn prefill_setup(&mut self) {
        if self.dialog == Dialog::Devices
            && self.session.status == Status::Stopped
            && self.settings.audio_device.is_none()
            && !self.settings.setup.completed
            && !self.settings.setup.skipped
            && self.settings.active_preset.is_empty()
            && self.files.current.is_none()
            && self.editor.initial
            && !self.editor.dirty
            && !self.error
            && self.picker.error.is_none()
            && self.picker.input.is_none()
            && self.picker.selected.is_none()
            && !self.picker.probing
            && self.input_search.text.is_empty()
            && self.output_search.text.is_empty()
        {
            self.use_windows_devices();
        }
    }
    pub fn use_windows_devices(&mut self) {
        if self.busy()
            || self.picker.scanning
            || self.picker.backend != crate::audio_config::DeviceBackend::WasapiShared
        {
            return;
        }
        let Some(id) = self.picker.windows_default().map(|d| d.catalog_id.clone()) else {
            return;
        };
        self.clear_device_filters();
        self.choose_device(&id);
    }
    /// Dismissing a draft must not silently select it. Going from the picker
    /// to its confirmation is deliberately not a cancellation.
    pub fn cancel_dialog(&mut self) {
        let from_picker = self.session.start.as_ref().is_some_and(|start| start.draft);
        match self.dialog {
            Dialog::Start
                if self
                    .session
                    .start
                    .as_ref()
                    .is_some_and(|r| r.plan.is_some()) =>
            {
                let request = self.session.start.take();
                self.open(Dialog::MatchChannels);
                self.session.start = request;
            }
            Dialog::MatchChannels | Dialog::Start if from_picker => {
                self.dismiss();
                self.open(Dialog::Devices);
            }
            Dialog::Devices => {
                self.dismiss();
                self.restore_picker();
                self.adapt_starter();
            }
            _ => self.dismiss(),
        }
    }
    pub(super) fn restore_picker(&mut self) {
        let Some(saved) = &self.settings.audio_device else {
            return;
        };
        if self.picker.scanning {
            return;
        }
        let caps = self.session.caps.clone().filter(|c| {
            c.capability_revision == self.picker.catalog.revision && self.caps_describe(c, saved)
        });
        let same = self
            .picker
            .device()
            .is_some_and(|r| controls::descriptor_matches_config(r, saved));
        self.picker.restore(saved);
        if self.picker.device().is_some() {
            if let Some(caps) = caps.filter(|_| same) {
                self.picker.accept(caps);
            } else if self.running() || saved.backend != crate::audio_config::DeviceBackend::Asio {
                self.probe();
            }
        }
    }
    pub(super) fn present(&self, device: &AudioDeviceConfig) -> bool {
        self.current_row(device).is_some()
    }
    pub(super) fn adapt_starter(&mut self) {
        if !self.editor.initial
            || self.editor.dirty
            || self.files.current.is_some()
            || self.running()
        {
            return;
        }
        let Some(caps) = self.picker.caps.as_ref() else {
            return;
        };
        let graph = Graph::starter(
            caps.input_channel_names.len(),
            caps.output_channel_names.len(),
        );
        if graph != self.editor.graph {
            self.editor.load(graph);
            self.editor.initial = true;
            self.sync_graph();
        }
    }
    pub fn set_device(&mut self, start: bool) {
        self.session.queued = None;
        if self.busy() || self.files.pending || self.picker.scanning || self.picker.probing {
            return;
        }
        let Some(device) = self.picker.config() else {
            self.open(Dialog::Devices);
            return;
        };
        let Some(caps) = self.picker.caps.clone() else {
            return;
        };
        self.adapt_starter();
        self.request_route(device, caps, true, start || self.running());
    }
    pub fn toggle_audio(&mut self) {
        if self.session.queued.take().is_some() {
            self.notice("Audio start cancelled.");
            return;
        }
        if self.running()
            || self.session.pending
            || matches!(self.session.status, Status::Lost | Status::Stopping)
        {
            self.stop();
            return;
        }
        if !self.busy() && self.dialog == Dialog::None {
            self.queue_start(false);
        }
    }
    pub(super) fn channel_plan(
        &self,
        graph: &Graph,
        device: &AudioDeviceConfig,
        caps: &DeviceCapabilities,
        incoming: bool,
    ) -> crate::remap::Plan {
        use crate::{audio_config::DeviceAffinity, remap::Plan};
        let same_route = self.settings.audio_device.as_ref().is_some_and(|d| {
            self.caps_describe(caps, d)
                && d.last_layout_fingerprint.as_ref() == Some(&caps.layout_fingerprint)
        });
        let changed_preset = (incoming || !self.session.reviewed_layout)
            && graph
                .metadata("device_affinity")
                .and_then(|v| serde_json::from_value::<DeviceAffinity>(v.clone()).ok())
                .map_or(incoming, |a| {
                    a.backend != device.backend
                        || a.juce_type_name != device.juce_type_name
                        || a.input_endpoint_id != device.input_endpoint_id
                        || a.output_endpoint_id != device.output_endpoint_id
                        || (a.container_id != device.container_id
                            && (a.shared_route().is_none()
                                || a.shared_route() != device.shared_route()))
                        || a.layout_fingerprint != device.last_layout_fingerprint
                        || (a.backend == crate::audio_config::DeviceBackend::Asio
                            && a.input_endpoint_name != device.input_endpoint_name)
                });
        if !same_route || changed_preset {
            Plan::for_switch(graph, caps, device.input_endpoint_name.as_deref())
        } else {
            Plan::new(graph, caps)
        }
    }

    pub(super) fn request_route(
        &mut self,
        device: AudioDeviceConfig,
        caps: DeviceCapabilities,
        draft: bool,
        listen: bool,
    ) {
        let plan = self.channel_plan(&self.editor.graph, &device, &caps, false);
        let request = StartRequest {
            device,
            caps,
            draft,
            listen,
            revision: self.editor.revision,
            incoming: None,
            plan: (!plan.is_empty()).then_some(plan),
        };
        if request.plan.is_some() {
            self.open(Dialog::MatchChannels);
            self.session.start = Some(request);
        } else {
            self.finish_route(request, false);
        }
    }

    pub fn confirm_channels(&mut self) {
        if self.dialog == Dialog::MatchChannels {
            self.confirm_route(false);
        }
    }
    pub fn confirm_start(&mut self) {
        if self.dialog == Dialog::Start {
            self.confirm_route(true);
        }
    }
    fn confirm_route(&mut self, consent: bool) {
        let Some(request) = self.session.start.clone() else {
            return;
        };
        let replaces = request.incoming.is_some();
        if replaces && !consent && !self.running() {
            return;
        }
        // finish_route explains why a proposal does not fit any more.
        if !replaces || self.discard_agreed() || self.proposed_graph(&request).is_err() {
            self.finish_route(request, consent);
        } else {
            self.confirm_replacement(consent);
        }
    }
    /// Continues a confirmed replacement after its save prompt. If the route
    /// has changed since, the preset has to be read and matched again.
    pub(super) fn resume_replacement(&mut self, request: StartRequest, consent: bool) -> bool {
        let fits = self.running() && self.proposed_graph(&request).is_ok();
        if fits {
            self.finish_route(request, consent);
        }
        fits
    }

    fn proposed_graph(&self, request: &StartRequest) -> Result<Option<Graph>, String> {
        let (device, caps) = (&request.device, &request.caps);
        if self.busy() || self.files.pending {
            return Err("Wait for the current operation to finish.".into());
        }
        if self.editor.revision != request.revision {
            return Err(
                "Your patch changed. Choose the device again to update the channel list.".into(),
            );
        }
        if self.picker.scanning
            || self.picker.probing
            || caps.capability_revision != self.picker.catalog.revision
            || !self.caps_describe(caps, device)
            || !self.present(device)
            // The driver has restarted since these channels were read.
            || (self.running()
                && self.layout_unchecked()
                && self.picker.caps.as_ref() != Some(caps))
        {
            return Err(
                "The available devices changed. Check the selected input and output again.".into(),
            );
        }
        let graph = request
            .incoming
            .as_ref()
            .map_or(&self.editor.graph, |(_, g)| g);
        if request.listen && request.incoming.is_none() && !self.editor.has_path() {
            return Err("Connect a source to an output before starting audio.".into());
        }
        let mapped = request
            .plan
            .as_ref()
            .map(|plan| plan.apply(graph, caps))
            .transpose()?;
        mapped
            .as_ref()
            .unwrap_or(graph)
            .validate(self.license.is_pro, Some(caps))
            .map_err(|e| graph::error_message(&e))?;
        Ok(mapped)
    }

    pub(super) fn finish_route(&mut self, request: StartRequest, consent: bool) {
        let mapped = match self.proposed_graph(&request) {
            Ok(graph) => graph,
            Err(e) => {
                if self.dialog == Dialog::Devices {
                    self.picker.error = Some(e);
                } else {
                    self.fail(e);
                }
                return;
            }
        };
        let low_start = !self.confirmed(&request.device) && request.caps.vm_profile.is_none();
        if request.listen && low_start && !consent {
            self.open(Dialog::Start);
            self.session.start = Some(request);
            return;
        }
        if self.session.status == Status::Lost {
            // A reconnecting driver owns the engine until it acknowledges Stop.
            // The frozen proposal is revalidated on the Stopped event.
            self.stop();
            if self.session.status == Status::Stopping {
                self.dismiss();
                self.session.switch_after_stop = Some(request);
            }
            return;
        }
        let StartRequest {
            device,
            caps,
            listen,
            incoming,
            ..
        } = request;
        if !listen {
            if self.running() {
                self.fail("Audio reconnected. Review the route before applying changes.");
                return;
            }
            let remapped = mapped.is_some();
            if let Some(graph) = mapped {
                self.editor.commit(graph, true);
                self.sync_graph();
            }
            self.session.startup_format = false;
            self.session.reviewed_layout = true;
            self.settings.audio_device = Some(device);
            self.settings.setup.completed = true;
            self.settings.setup.skipped = false;
            self.session.caps = Some(caps);
            self.dismiss();
            self.restore_gains();
            self.persist();
            if !self.error {
                self.notice(if remapped {
                    "Channels matched. Save the preset to keep these changes, or use Undo."
                } else {
                    "Route ready. Use headphones and start at a low level."
                });
            }
            return;
        }
        if low_start {
            if self.host.is_none() || self.handle.is_none() {
                self.fail("Audio is unavailable in this view.");
                return;
            }
            let previous = (self.session.input_gain, self.session.output_gain);
            if !self.apply_levels(self.initial_levels()) {
                return;
            }
            self.session.restore_level = Some(previous);
        }
        if let Some((name, original)) = incoming {
            let Some(graph) = mapped else {
                self.undo_start_gain();
                return;
            };
            self.submit(
                device,
                caps,
                graph,
                false,
                Commit::MappedDocument(name, original),
            );
        } else if let Some(graph) = mapped {
            self.submit(device, caps, graph, self.session.hosted, Commit::Channels);
        } else {
            self.apply(device, caps, true);
        }
        if self.session.pending {
            self.dismiss();
        } else {
            self.undo_start_gain();
        }
    }
    pub fn initial_levels(&self) -> (f64, f64) {
        (
            self.session.input_gain.min(0.),
            self.session.output_gain.min(-24.),
        )
    }
    pub(super) fn undo_start_gain(&mut self) {
        if let Some((i, o)) = self.session.restore_level.take() {
            if let Some(host) = &self.host {
                if let Err(e) = controls::set_gain(i, o, &host.state) {
                    self.fail(e);
                    return;
                }
            }
            self.session.input_gain = i;
            self.session.output_gain = o;
        }
    }
    pub fn stop(&mut self) {
        self.files.after_save = None;
        self.session.queued = None;
        self.session.switch_after_stop = None;
        if self.session.status == Status::Stopping && self.session.stop_deadline.is_some() {
            return;
        }
        self.cancel_learn();
        let _ = self.flush_commands();
        let Some(host) = &self.host else { return };
        self.session.cancelling.store(true, Ordering::Release);
        if let Err(e) = host.stop() {
            self.files.open_stopped = None;
            self.fail(e);
            return;
        }
        self.primary_ended();
        self.session.generation += 1;
        self.session.status = Status::Stopping;
        self.session.running = false;
        self.session.stop_deadline = Some(Instant::now() + Duration::from_secs(12));
        self.session.deferred_edit = false;
        self.session.pending_state = None;
        self.session.changed = false;
        self.notice("Stopping audio…");
    }
    pub fn update_live(&mut self) {
        self.sync_graph();
        if self.session.pending || self.session.status == Status::Lost {
            self.session.changed = true;
            return;
        }
        // Nothing is live. A pending edit would only prevent saving.
        if !self.running() || self.session.status == Status::Stopping {
            return;
        }
        // An edit that has waited already must not make the session busy just
        // when the document that replaces it has been read.
        if self.session.capturing || (self.session.deferred_edit && self.files.pending) {
            self.hold_edit();
            return;
        }
        let Some(device) = self.session.device.clone() else {
            return;
        };
        if self.picker.scanning || !self.present(&device) {
            self.hold_edit();
            if !self.picker.scanning {
                self.rescan_at = Some(Instant::now() + Duration::from_millis(500));
            }
            return;
        }
        match self.checked_layout(&device) {
            Layout::Current(caps) => {
                self.session.deferred_edit = false;
                self.apply_edit(device, caps);
            }
            // Restoring the live patch leaves nothing to wait for.
            _ if self.session.committed.as_ref() == Some(&self.editor.graph) => {
                self.session.changed = false;
                self.session.deferred_edit = false;
            }
            Layout::Changed => self.review_edit(),
            Layout::Checking => {
                self.hold_edit();
                self.notice("Checking the device before your edit is applied…");
            }
            Layout::Unknown => {
                self.hold_edit();
                let failed = self.picker.error.clone().filter(|_| self.picked(&device));
                if let Some(error) = failed {
                    let error = self.check_failure(&error);
                    self.fail(error);
                } else {
                    self.notice("Your edit will be applied after the device has been checked.");
                }
            }
        }
    }
    fn apply(&mut self, device: AudioDeviceConfig, caps: DeviceCapabilities, preserve: bool) {
        self.submit(
            device,
            caps,
            self.editor.graph.clone(),
            preserve && self.session.hosted,
            Commit::Current,
        );
    }
    /// An edit of the live patch. It never changes the format of an ASIO driver.
    fn apply_edit(&mut self, device: AudioDeviceConfig, caps: DeviceCapabilities) {
        let graph = self.editor.graph.clone();
        let preserve = self.session.hosted;
        self.submit_as(
            ApplyScope::Graph,
            device,
            caps,
            graph,
            preserve,
            Commit::Current,
        );
    }
    /// Only with channels from `document_layout`.
    pub(super) fn apply_document(
        &mut self,
        device: AudioDeviceConfig,
        caps: DeviceCapabilities,
        graph: Graph,
        name: Option<String>,
    ) {
        self.submit(device, caps, graph, false, Commit::Document(name));
    }
    fn submit(
        &mut self,
        device: AudioDeviceConfig,
        caps: DeviceCapabilities,
        graph: Graph,
        preserve: bool,
        commit: Commit,
    ) {
        // Opening a patch keeps the device. The others come from a route that the
        // user has just confirmed.
        let scope = if matches!(commit, Commit::Document(_) | Commit::MappedDocument(..)) {
            ApplyScope::Graph
        } else {
            ApplyScope::Device
        };
        self.submit_as(scope, device, caps, graph, preserve, commit);
    }
    fn submit_as(
        &mut self,
        scope: ApplyScope,
        device: AudioDeviceConfig,
        caps: DeviceCapabilities,
        graph: Graph,
        preserve: bool,
        commit: Commit,
    ) {
        if self.busy() {
            return;
        }
        if matches!(commit, Commit::Current | Commit::Channels)
            && !self.editor.has_path()
            && !self.running()
        {
            self.fail("Connect an input to an output before starting audio.");
            return;
        }
        let (Some(host), Some(handle)) = (&self.host, self.handle.clone()) else {
            self.fail("The native audio engine is unavailable in this view.");
            return;
        };
        let state = host.state.clone();
        let license = host.license.clone();
        let previous = self.running();
        let same_live = previous && same_stream(self.session.device.as_ref(), &device);
        let changing_device = !same_stream(self.settings.audio_device.as_ref(), &device);
        let levels_after_switch = if !same_live
            && (changing_device || !self.confirmed(&device))
            && self.session.restore_level.is_none()
        {
            let Ok(levels) = self.prepare_switch(&device) else {
                return;
            };
            levels
        } else {
            None
        };
        if !same_live && previous {
            self.stop_headphones();
        }
        self.session.pending_state = None;
        self.session.replacing = !matches!(commit, Commit::Current);
        if let Some(sh) = &self.shell {
            sh.set_audio_running(true);
        }
        self.session.generation += 1;
        let ticket = self.session.generation;
        self.session.cancelling = Arc::new(AtomicBool::new(false));
        let cancelled = self.session.cancelling.clone();
        self.session.status = Status::Applying;
        self.session.pending = true;
        self.session.changed = false;
        self.session.deferred_edit = false;
        if same_live {
            // The driver may still take this back during the apply.
            self.session.caps = Some(caps.clone());
        }
        self.notice(if previous {
            "Applying the route…"
        } else {
            "Opening audio…"
        });
        runtime::pool().spawn(async move {
            let request = ApplyAudioSessionRequest {
                device: device.clone(),
                capability_revision: (!same_live).then_some(caps.capability_revision),
                graph: graph.to_json(),
            };
            let result = match library::voice::check(&graph) {
                Ok(()) => controls::apply_scoped_session(
                    request,
                    Some(scope),
                    &state,
                    &license,
                    preserve,
                    Some(&cancelled),
                )
                .await,
                Err(message) => Err(message),
            };
            let retained = state.session_request.read().is_ok_and(|r| r.is_some());
            handle.update(move |s, _| {
                if ticket == s.session.generation {
                    s.drain_engine_events();
                }
                s.session.pending = false;
                s.session.replacing = false;
                if ticket != s.session.generation {
                    s.apply_interrupted(&commit);
                    return;
                }
                let latest = s.session.pending_state.take();
                match result {
                    Ok(()) => {
                        s.session.failed_plugin = None;
                        s.session.restore_level = None;
                        let remapped = matches!(commit, Commit::Channels | Commit::MappedDocument(..));
                        let mut graph = graph;
                        if matches!(commit, Commit::Current | Commit::Channels) {
                            s.settle_switches(&mut graph);
                        }
                        match commit {
                            Commit::Document(name) => s.install_document(graph.clone(), name),
                            Commit::MappedDocument(name, original) => {
                                s.install_document(original, Some(name));
                                s.editor.commit(graph.clone(), true);
                                s.sync_graph();
                            }
                            Commit::Channels => s.adopt_channels(&graph),
                            Commit::Current => {}
                        }
                        s.session.hosted = true;
                        s.session.running = true;
                        s.session.status = Status::Live;
                        s.session.committed = Some(graph);
                        let level_ok = levels_after_switch.is_none_or(|v| s.apply_levels(v));
                        let first = s.remember_route(&device);
                        s.session.startup_format = false;
                        s.session.reviewed_layout = true;
                        s.session.device = Some(device.clone());
                        if !(same_live && s.layout_unchecked()) {
                            s.session.caps = Some(caps);
                        }
                        s.refresh_inserts();
                        s.params.graph_applied();
                        if first
                            || s.settings.audio_device.as_ref() != Some(&device)
                            || !s.settings.setup.completed
                        {
                            s.settings.audio_device = Some(device);
                            s.settings.setup.completed = true;
                            s.settings.setup.skipped = false;
                            s.persist();
                        }
                        if let Some(shell) = &s.shell {
                            shell.set_audio_running(true);
                        }
                        if level_ok {
                            s.notice(if remapped {
                                "Audio is running with the new channels. Save the preset to keep the change."
                            } else { "Audio is running." });
                        }
                        // After the notice, which would hide what these report.
                        s.recheck_headphones();
                        s.keep_new_mappings();
                        if let Some(latest) = latest.as_ref().filter(|v| v["status"] != "Stopped") {
                            s.device_state(latest);
                        }
                        if s.session.changed && s.running() {
                            s.update_live();
                        }
                    }
                    Err(e) => {
                        s.undo_start_gain();
                        if !retained {
                            s.session.device = None;
                            s.session.committed = None;
                            s.insert_warnings.clear();
                            s.primary_ended();
                        }
                        s.session.running = previous && retained;
                        s.session.status = if s.session.running {
                            Status::Live
                        } else if retained {
                            Status::Lost
                        } else {
                            Status::Stopped
                        };
                        if let Some(latest) = latest
                            .as_ref()
                            .filter(|v| retained || v["status"] == "Stopped")
                        {
                            s.device_state(latest);
                        }
                        s.session.changed = s.edits_unapplied();
                        if let Some(sh) = &s.shell {
                            sh.set_audio_running(
                                s.session.running || s.session.status == Status::Lost,
                            );
                        }
                        let explanation = if s.session.running {
                            " The previous route is still live."
                        } else {
                            ""
                        };
                        let error = graph::error_message(&e);
                        let offender = serde_json::from_str::<Value>(&e).ok().and_then(|data| {
                            graph
                                .node(data["node_id"].as_str()?)
                                .filter(|n| n.kind == Kind::Plugin)
                        });
                        if let Some(node) = offender {
                            s.session.failed_plugin =
                                Some((node.id.clone(), node.path.clone(), error.clone()));
                            s.fail(format!("{} — {error}{explanation}", node.name));
                        } else {
                            s.fail(format!("{error}{explanation}"));
                        }
                        s.refresh_blocked();
                        if let Commit::Document(Some(name)) | Commit::MappedDocument(name, _) = commit {
                            s.files.failed_load = Some(name);
                            s.open(Dialog::OpenOffline);
                        } else if changing_device && s.dialog == Dialog::None {
                            let error = s.message.clone();
                            s.open(Dialog::Devices);
                            s.picker.error = Some(error);
                        }
                        if let Some(sh) = &s.shell {
                            if !previous && sh.is_backgrounded() {
                                sh.show();
                            }
                        }
                    }
                }
            });
        });
    }
    pub fn gain(&mut self, input: bool, delta: f64) {
        if !delta.is_finite()
            || self.session.status == Status::Stopping
            || self.session.restore_level.is_some()
        {
            return;
        }
        let mut i = self.session.input_gain;
        let mut o = self.session.output_gain;
        let target = if input { &mut i } else { &mut o };
        let next = (((*target + delta) * 10.).round() / 10.).clamp(-60., 12.);
        if *target == next {
            return;
        }
        *target = next;
        if let Some(host) = &self.host {
            if let Err(e) = controls::set_gain(i, o, &host.state) {
                self.fail(e);
                return;
            }
        }
        self.session.input_gain = i;
        self.session.output_gain = o;
        if self
            .settings
            .audio_device
            .as_ref()
            .is_some_and(|d| self.confirmed(d))
        {
            self.remember_gain();
            self.files.save_version += 1;
            if let Some(host) = self.host.as_mut() {
                let (snapshot, version) = host
                    .exit_prefs
                    .get_or_insert_with(|| (self.settings.clone(), 0));
                snapshot
                    .preferences
                    .native
                    .clone_from(&self.settings.preferences.native);
                *version = self.files.save_version;
            }
            self.gain_write_at = Some(Instant::now() + Duration::from_millis(320));
        }
    }
    pub fn panic_midi(&mut self) {
        if let Some(host) = &self.host {
            match controls::midi_panic(controls::MidiPanicTarget::All, &host.state) {
                Ok(()) => self.notice("Sent MIDI all notes off."),
                Err(e) => self.fail(e),
            }
        }
    }
}

/// Marks `session.caps` as read before the driver last restarted. The names
/// stay on screen, but the catalog never has this revision.
pub(super) const UNCHECKED: u64 = 0;

/// The channels of the open stream, compared with those it was opened with.
enum Layout {
    Current(DeviceCapabilities),
    Changed,
    /// The driver has been asked.
    Checking,
    Unknown,
}

// What an apply has to know about the open stream, and what it leaves behind.
impl State {
    pub(super) fn layout_unchecked(&self) -> bool {
        let caps = self.session.caps.as_ref();
        caps.is_some_and(|caps| caps.capability_revision == UNCHECKED)
    }

    /// A driver can come back with other channels, and the engine reconnects
    /// without comparing them. Nothing that was read before counts any more.
    pub(super) fn distrust_layout(&mut self) {
        let Some(device) = &self.session.device else {
            return;
        };
        let probed = self.picker.caps.as_ref();
        if probed.is_some_and(|caps| self.caps_describe(caps, device)) {
            self.picker.caps = None;
        }
        if let Some(caps) = &mut self.session.caps {
            caps.capability_revision = UNCHECKED;
        }
    }

    /// Reads the channels again as soon as the device is back. Neither the
    /// next edit nor the picker should have to wait for that.
    pub(super) fn check_open_device(&mut self) {
        if let Some(device) = self.session.device.clone() {
            if self.present(&device) {
                self.checked_layout(&device);
            }
        }
    }

    fn picked(&self, device: &AudioDeviceConfig) -> bool {
        self.picker
            .device()
            .is_some_and(|row| controls::descriptor_matches_config(row, device))
    }

    fn live_layout(&self, device: &AudioDeviceConfig) -> Layout {
        if let Some(caps) = &self.session.caps {
            if caps.capability_revision != UNCHECKED {
                return Layout::Current(caps.clone());
            }
        }
        if self.picker.probing && self.picked(device) {
            return Layout::Checking;
        }
        let Some(caps) = self.picker.caps.as_ref().filter(|caps| {
            caps.capability_revision == self.picker.catalog.revision
                && self.caps_describe(caps, device)
        }) else {
            return Layout::Unknown;
        };
        // The engine keeps a stream that came back at another rate or buffer.
        if device.last_layout_fingerprint.as_ref() == Some(&caps.layout_fingerprint) {
            Layout::Current(caps.clone())
        } else {
            Layout::Changed
        }
    }

    /// Asks the driver if necessary, unless the picker is in use for another
    /// route that the user is choosing.
    fn checked_layout(&mut self, device: &AudioDeviceConfig) -> Layout {
        let known = self.live_layout(device);
        if !matches!(known, Layout::Unknown) || self.picker.scanning {
            return known;
        }
        match self.dialog {
            // Keep the format that is being chosen.
            Dialog::Devices if self.picked(device) => {}
            Dialog::Devices | Dialog::Start | Dialog::MatchChannels => return known,
            _ => self.picker.restore(device),
        }
        self.probe();
        // An immediate error or a headless probe posts no event.
        self.live_layout(device)
    }

    fn hold_edit(&mut self) {
        self.session.changed = true;
        self.session.deferred_edit = true;
    }

    /// The edit stays pending, but only the user can continue it. Otherwise
    /// every check of the device would open the review again.
    fn review_edit(&mut self) {
        self.session.changed = true;
        self.session.deferred_edit = false;
        self.review_layout(
            "The device's channels have changed. Review the route to apply your edits.",
        );
    }

    fn review_layout(&mut self, reason: &str) {
        if self.dialog == Dialog::None {
            self.open(Dialog::Devices);
        }
        self.explain(reason);
    }

    /// The device picker only shows its own error.
    fn explain(&mut self, reason: &str) {
        if self.dialog == Dialog::Devices {
            self.picker.error = Some(reason.into());
        } else {
            self.fail(reason);
        }
    }

    /// The channels that the next document has to fit, or the reason why it
    /// cannot be opened yet. Opening it later is up to the user, whose patch
    /// may have changed by the time the driver answers.
    pub(super) fn document_layout(&mut self) -> Option<DeviceCapabilities> {
        let Some(device) = self.session.device.clone() else {
            self.fail("Stop audio before opening another patch.");
            return None;
        };
        match self.checked_layout(&device) {
            Layout::Current(caps) => return Some(caps),
            Layout::Changed => self.review_layout(
                "The device's channels have changed. Review the route, then open the patch again.",
            ),
            Layout::Checking | Layout::Unknown => {
                let failed = self.picker.error.clone().filter(|_| self.picked(&device));
                let later =
                    "PatchTray has to check the device first. Open the patch again in a moment.";
                self.explain(failed.as_deref().unwrap_or(later));
            }
        }
        None
    }

    /// The driver has answered. Continues an edit that waited for it.
    pub(super) fn resume_held_edit(&mut self) {
        let waiting = self.session.changed && self.session.deferred_edit;
        let live = self.session.device.as_ref();
        if !waiting
            || !self.running()
            || self.busy()
            || live.is_none_or(|device| !self.picked(device))
        {
            return;
        }
        if self.picker.caps.is_some() {
            self.update_live();
        } else {
            // No channels in one direction. Asking again would not help.
            self.review_edit();
        }
    }

    /// Continues a held edit when a capture or a preset that was loading is
    /// out of its way. This never asks the driver, so a check that failed
    /// cannot start over by itself.
    pub(super) fn continue_held_edit(&mut self) -> bool {
        let waiting = self.session.changed && self.session.deferred_edit;
        if !waiting || !self.running() || self.busy() || self.files.pending || self.picker.scanning
        {
            return false;
        }
        let device = self.session.device.clone();
        let Some(device) = device.filter(|device| self.present(device)) else {
            return false;
        };
        if self.session.committed.as_ref() == Some(&self.editor.graph) {
            // It was undone in the meantime.
            self.session.changed = false;
            self.session.deferred_edit = false;
            return true;
        }
        let known = self.live_layout(&device);
        if matches!(known, Layout::Checking | Layout::Unknown) {
            return false;
        }
        self.update_live();
        true
    }

    /// Whether an edit or the next document depends on what the driver says.
    fn awaits_check(&self) -> bool {
        let unknown = self.session.caps.is_none() || self.layout_unchecked();
        self.running() && (self.session.deferred_edit || unknown)
    }

    /// An edit that is held stays held. Only the user or a new device list
    /// asks the driver again.
    pub(super) fn check_failure(&self, reason: &str) -> String {
        if !(self.running() && self.session.changed && self.session.deferred_edit) {
            return reason.into();
        }
        let end = if reason.ends_with(['.', '!', '?']) {
            ""
        } else {
            "."
        };
        format!(
            "{reason}{end} Your edits are not applied yet. Choose “retry route” to check again."
        )
    }

    /// Ends a check without an answer. The status bar of a live route does
    /// not show the picker's error, so say it if something depends on it.
    pub(super) fn check_failed(&mut self, reason: &str) {
        self.picker.probing = false;
        self.picker.error = Some(reason.into());
        self.probe_deadline = None;
        if self.awaits_check() && self.dialog != Dialog::Devices {
            let reason = self.check_failure(reason);
            self.fail(reason);
        }
    }

    /// After a failed apply: whether the live route, now or once its device is
    /// back, is missing an edit that is on the board.
    fn edits_unapplied(&self) -> bool {
        let live = self.session.committed.as_ref();
        (self.running() || self.session.status == Status::Lost)
            && (self.session.changed || live.is_some_and(|g| !g.same_audio(&self.editor.graph)))
    }

    /// Stop came before the apply was done. The engine may already have
    /// swapped in the plug-ins of the next document. New channels keep the
    /// ones that are loaded, with settings that only they have.
    fn apply_interrupted(&mut self, commit: &Commit) {
        if matches!(commit, Commit::Document(_) | Commit::MappedDocument(..)) {
            self.session.hosted = false;
        }
    }

    /// Puts the reviewed channels on the board. It was locked during the
    /// apply, but mappings and a controller's switches can have changed.
    fn adopt_channels(&mut self, reviewed: &Graph) {
        let mut graph = reviewed.clone();
        mapping::copy(&self.editor.graph, &mut graph);
        for node in graph.nodes.iter_mut().filter(|n| n.kind == Kind::Plugin) {
            let Some(now) = self.editor.graph.node(&node.id) else {
                continue;
            };
            node.accepts_midi = now.accepts_midi;
            if (node.bypassed, node.muted) != (now.bypassed, now.muted) {
                node.bypassed = now.bypassed;
                node.muted = now.muted;
                // Not what `settle_switches` has found in the engine.
                self.session.changed = true;
            }
        }
        self.editor.commit(graph, true);
        self.sync_graph();
    }

    /// The apply has published the mappings that were submitted, over any that
    /// were edited while it was loading plug-ins. Send those again. It does no
    /// harm if the engine has them already.
    fn keep_new_mappings(&mut self) {
        let field = "midi_control_bindings";
        let live = self.session.committed.as_ref();
        if live.is_some_and(|live| live.metadata(field) != self.editor.graph.metadata(field)) {
            self.publish_mappings();
        }
    }
}

#[cfg(test)]
pub(super) mod live_apply_tests;
