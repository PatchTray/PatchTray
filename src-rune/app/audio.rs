use super::{unsaved::Edits, *};
use crate::controls::ApplyScope;

/// Only the recovery policy may be changed in place without re-negotiating
/// the stream, moving the faders or stopping the headphone copy.
pub(super) fn same_stream(current: Option<&AudioDeviceConfig>, next: &AudioDeviceConfig) -> bool {
    current.is_some_and(|device| controls::same_stream(device, next))
}

/// Why a route was not opened. The engine says of a loop only what it is, and the
/// app also what to change.
fn refusal(error: &str) -> String {
    let coded = serde_json::from_str::<Value>(error).ok();
    if coded.is_some_and(|error| error["code"] == controls::VIRTUAL_CABLE_LOOP) {
        controls::messages::VIRTUAL_CABLE_LOOP.into()
    } else {
        graph::error_message(error)
    }
}

enum Commit {
    Current,
    Document(Option<String>),
    MappedDocument(String, Graph),
    Channels,
}

impl State {
    pub fn rescan(&mut self) {
        self.forget_refusal();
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
        self.keep_details();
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
        self.forget_refusal();
        self.input_search = TextEdit::new("");
        self.output_search = TextEdit::new("");
    }
    /// A suggestion never persists a device or starts a stream. Reopening the
    /// picker, rescanning or changing Windows defaults cannot change a draft.
    pub(crate) fn prefill_setup(&mut self) {
        if self.choosing()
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
    /// Whether this route would record what it plays, through a virtual cable. The
    /// engine refuses it as well.
    pub(super) fn howls(&self, device: &AudioDeviceConfig) -> bool {
        crate::audio_config::is_virtual_cable_loop(
            &self.picker.catalog.descriptors,
            device.input_endpoint_id.as_deref(),
            device.output_endpoint_id.as_deref(),
        )
    }
    /// Makes a virtual cable the output, for other programs to hear. It only fills in
    /// the draft, as the Windows defaults do: no stream starts, and Windows itself is
    /// not changed.
    pub fn send_to_virtual_cable(&mut self) {
        if self.busy() || self.picker.scanning {
            return;
        }
        let Some(offer) = self.picker.virtual_cable_offer(self.copy_plays_to()) else {
            return;
        };
        let id = offer.route.catalog_id.clone();
        self.clear_device_filters();
        self.choose_device(&id);
    }
    /// The input and the output that this would choose. Two cables can have the same name.
    pub(crate) fn virtual_cable_ends(&self) -> Option<[Option<String>; 2]> {
        let offer = self.picker.virtual_cable_offer(self.copy_plays_to())?;
        let route = offer.route;
        Some([&route.input_endpoint_id, &route.output_endpoint_id].map(Clone::clone))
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
            Dialog::OtherApps => self.close_other_apps(),
            Dialog::Devices => {
                self.dismiss();
                self.restore_picker();
                self.adapt_starter();
            }
            Dialog::Discard => {
                self.dismiss();
                self.forget_replacement();
            }
            Dialog::Save | Dialog::Overwrite | Dialog::PartialSave => {
                self.dismiss();
                // It may have been chosen to save first. An earlier Discard is
                // for a preset that can still be loading.
                self.files.staged = None;
            }
            // Its bar leads back to where it was started, as its own button does.
            Dialog::Learn if self.learning() => self.cancel_learn(),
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
            // It is still the same one, with as many channels as the device has.
            let patch = self.editor.patch;
            self.editor.load(graph);
            self.editor.patch = patch;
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
    /// Whether the audio goes on or comes: there is something to stop or to take back. The
    /// button for the audio and its key end that then, and start the audio otherwise. This
    /// alone says which.
    pub fn started(&self) -> bool {
        self.session.status != Status::Stopped
            || self.running()
            || self.session.pending
            || self.waiting_to_start()
    }
    /// Only for the key, which has no name on screen. A button does what it reads, also
    /// if the audio has changed since it was drawn: `start_audio` or `stop_audio`.
    pub fn toggle_audio(&mut self) {
        if self.started() {
            self.stop_audio();
        } else {
            self.start_audio();
        }
    }
    /// Never stops the audio, and never takes a start back.
    pub fn start_audio(&mut self) {
        if !self.started() && !self.busy() && self.dialog == Dialog::None {
            self.queue_start(false);
        }
    }
    /// Stops the audio or takes its start back. Never starts it.
    pub fn stop_audio(&mut self) {
        if self.session.queued.take().is_some() {
            self.notice("Audio start cancelled.");
        } else if self.started() {
            self.stop();
        }
    }
    /// Whether the audio device is gone, and if it is, whether the engine looks for it.
    pub fn lost(&self) -> Option<bool> {
        let device = self.session.device.as_ref();
        (self.session.status == Status::Lost).then(|| device.is_some_and(|d| d.auto_reconnect))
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
        // An edit that was reported just now has to count below.
        self.drain_engine_events();
        let Some(request) = self.session.start.clone() else {
            return;
        };
        let replaces = request.incoming.is_some();
        if replaces && !consent && !self.running() {
            self.open_unrouted(request, Edits::Protect);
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
        // The devices are all there, so to look for them again would not help.
        if self.howls(device) {
            return Err(controls::messages::VIRTUAL_CABLE_LOOP.into());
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
                if self.choosing() {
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
        if request.incoming.is_some() && self.must_read_first() {
            self.dismiss();
            self.close_windows_first(move |s, edited| {
                if edited {
                    s.offer_route(request, consent, None);
                } else {
                    s.finish_route(request, consent);
                }
            });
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
            let previous = self.levels_set();
            if !self.apply_levels(self.initial_levels()) {
                return;
            }
            self.rises.switching();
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
    /// Back to the levels from before a switch that came to nothing. While the
    /// old route plays on they climb there. A level that a person has turned down
    /// meanwhile stays where they put it.
    pub(super) fn undo_start_gain(&mut self) {
        if let Some(levels) = self.session.restore_level.take() {
            self.apply_levels(self.rises.within(levels));
        }
    }
    pub fn stop(&mut self) {
        self.files.after_save = None;
        self.session.queued = None;
        self.session.switch_after_stop = None;
        if self.session.status == Status::Stopping && self.session.stop_deadline.is_some() {
            return;
        }
        if self.ending_start() {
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
    /// The audio has ended, and the start that was taken back has not returned yet.
    pub fn ending_start(&self) -> bool {
        self.session.status == Status::Stopped
            && self.session.pending
            && self.session.cancelling.load(Ordering::Acquire)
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
        let removed = if preserve {
            self.session.removals(&graph)
        } else {
            Some(vec![])
        };
        let Some(removed) = removed else {
            self.fail(
                "Audio was not started, because too many removed effects may still be loaded. Save this patch, then restart PatchTray.",
            );
            return;
        };
        let (Some(host), Some(handle)) = (&self.host, self.reply()) else {
            self.fail("The native audio engine is unavailable in this view.");
            return;
        };
        let state = host.state.clone();
        let license = host.license.clone();
        let previous = self.running();
        let same_live = previous && same_stream(self.session.device.as_ref(), &device);
        let changing_device = !same_stream(self.settings.audio_device.as_ref(), &device);
        // The strip of a VoiceMeeter Insert has its normal level already.
        let insert = caps.vm_profile.is_some() && !self.confirmed(&device);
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
        // A warning that has not been shown yet still holds for this stream.
        if !same_live {
            self.session.pending_state = None;
        }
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
                graph: engine_graph(&graph, removed),
            };
            let result = match library::voice::check(&graph) {
                Ok(()) => {
                    controls::apply_scoped_session(
                        request,
                        Some(scope),
                        &state,
                        &license,
                        preserve,
                        Some(&cancelled),
                    )
                    .await
                }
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
                    s.session.park_interrupted(graph, result.is_ok());
                    s.apply_interrupted(&commit);
                    return;
                }
                let latest = s.session.pending_state.take();
                match result {
                    Ok(()) => {
                        s.session.failed_plugin = None;
                        s.session.restore_level = None;
                        let remapped =
                            matches!(commit, Commit::Channels | Commit::MappedDocument(..));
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
                        let outdated = s.settings_loaded(preserve);
                        s.session.hosted = true;
                        s.session.running = true;
                        s.session.status = Status::Live;
                        s.session.committed = Some(graph);
                        s.session.parked.clear();
                        let level_ok =
                            levels_after_switch.is_none_or(|v| s.finish_switch(v, insert));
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
                        // What is wrong with the levels stays on screen, and goes on.
                        let well = level_ok && !s.explains_late_mute();
                        let silent = !s.editor.has_path();
                        s.announce_start(well.then(|| running_notice(remapped, silent, outdated)));
                        // After the notice, which would hide what these report.
                        s.recheck_headphones();
                        s.keep_new_mappings();
                        let mut latest = latest.filter(|v| v["status"] != "Stopped");
                        if let (ApplyScope::Device, Some(report), Some(device)) =
                            (scope, &mut latest, &s.session.device)
                        {
                            accept_format(report, device);
                        }
                        if let Some(latest) = &latest {
                            s.device_state(latest);
                        }
                        if s.session.changed && s.running() {
                            s.update_live();
                            // Its result would replace a warning shown just now.
                            if s.session.pending {
                                s.repeat_advisory(latest);
                            }
                        }
                    }
                    Err(e) => {
                        // While the live patch is still known, and even if its
                        // session is gone: the next start takes the board.
                        let late = s.hold_late_mute(&e);
                        if !retained {
                            s.session.device = None;
                            s.session.end_live();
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
                        s.send_held_switches();
                        // Now that it is known whether anything can be heard.
                        s.undo_start_gain();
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
                        // Only an edit of the live patch. A route that was being
                        // changed has to be reviewed again.
                        let edit = scope == ApplyScope::Graph && matches!(commit, Commit::Current);
                        if let Some(late) = late
                            .as_ref()
                            .filter(|_| edit && s.running() && s.session.changed)
                        {
                            s.retry_late_mute(late);
                            s.repeat_advisory(latest);
                            return;
                        }
                        let explanation = if s.session.running {
                            " The previous route is still live."
                        } else {
                            ""
                        };
                        let error = match late {
                            Some(late) => {
                                s.told_late_mute(&late);
                                late.refusal(previous)
                            }
                            None => refusal(&e),
                        };
                        let offender = serde_json::from_str::<Value>(&e).ok().and_then(|data| {
                            graph
                                .node(data["node_id"].as_str()?)
                                .filter(|n| n.kind == Kind::Plugin)
                        });
                        let ends = error.trim_end_matches('”').ends_with(['.', '!', '?']);
                        let stop = if explanation.is_empty() || ends {
                            ""
                        } else {
                            "."
                        };
                        if let Some(node) = offender {
                            s.session.failed_plugin =
                                Some((node.id.clone(), node.path.clone(), error.clone()));
                            s.fail(format!("{} — {error}{stop}{explanation}", node.name));
                        } else {
                            s.fail(format!("{error}{stop}{explanation}"));
                        }
                        s.refresh_blocked();
                        if let Commit::Document(Some(name)) | Commit::MappedDocument(name, _) =
                            commit
                        {
                            s.files.failed_load = Some(name);
                            s.open(Dialog::OpenOffline);
                        } else if changing_device && s.dialog == Dialog::None {
                            let error = s.message.clone();
                            s.open_unasked(Dialog::Devices);
                            s.picker.error = Some(error);
                        }
                        // The failure comes first, on screen and in importance.
                        s.repeat_advisory(latest);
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
    /// Turns a master level up or down. Down works at once, whatever the audio is
    /// busy with. Up waits until a switch is over, and what can be heard goes up
    /// only as fast as `ui::Rises` lets it.
    pub fn gain(&mut self, input: bool, delta: f64) {
        let gain = ui::Gain::master(input);
        let switching =
            self.session.status == Status::Stopping || self.session.restore_level.is_some();
        if !delta.is_finite() || (delta > 0. && switching) {
            return;
        }
        let now = gain.current(self);
        let mut next = (((now + delta) * 10.).round() / 10.).clamp(-60., 12.);
        if next > now && self.audible() {
            next = self.rises.rise(gain, now, next, self.time);
        }
        if now == next {
            return;
        }
        let levels = if input {
            (next, self.session.output_gain)
        } else {
            (self.session.input_gain, next)
        };
        if let Err(e) = self.send_levels(levels) {
            self.rises.climb(gain, None);
            self.fail(e);
            return;
        }
        if next < now {
            self.hold_level(gain);
        } else {
            self.keep_levels();
        }
    }
    /// A person has turned a level down to where it is, or holds it there. It does
    /// not go up from here by itself, not even at the end of a switch.
    pub(crate) fn hold_level(&mut self, gain: ui::Gain) {
        self.rises.climb(gain, None);
        if self.session.restore_level.is_some() {
            self.rises.hold(gain, gain.current(self));
        }
        self.keep_levels();
    }
    /// Whether sound can come out of a device. A driver that reconnects, or one
    /// that has not confirmed Stop, may still play.
    pub(super) fn audible(&self) -> bool {
        self.running() || self.session.status != Status::Stopped
    }
    /// The master levels as they are set. One that is still climbing, or that was
    /// lowered for a switch, is not there yet.
    pub(super) fn levels_set(&self) -> (f64, f64) {
        if let Some(levels) = self.session.restore_level {
            return self.rises.within(levels);
        }
        let set = |gain: ui::Gain| self.rises.heading(gain, gain.current(self));
        (set(ui::Gain::Input), set(ui::Gain::Output))
    }
    /// The only way by which the master levels reach the engine.
    fn send_levels(&mut self, (i, o): (f64, f64)) -> Result<(), String> {
        if let Some(host) = &self.host {
            controls::set_gain(i, o, &host.state)?;
        }
        self.session.input_gain = i;
        self.session.output_gain = o;
        #[cfg(test)]
        self.log_levels();
        Ok(())
    }
    /// What the tests of the levels go by.
    #[cfg(test)]
    pub(super) fn log_levels(&mut self) {
        let all = [ui::Gain::Input, ui::Gain::Output, ui::Gain::Copy];
        let copy = self.headphones.running() && !self.headphones.muted;
        let heard = [self.audible(), self.audible(), copy];
        let levels = all.map(|gain| gain.current(self));
        self.rises.told.push((self.time, levels, heard));
    }
    /// Sets both master levels at once, however far up that is. This is for
    /// silence, and for the first start of a VoiceMeeter Insert.
    pub(super) fn set_levels(&mut self, levels: (f64, f64)) -> bool {
        self.rises.climb(ui::Gain::Input, None);
        self.rises.climb(ui::Gain::Output, None);
        if let Err(e) = self.send_levels(levels) {
            self.session.queued = None;
            self.fail(e);
            return false;
        }
        true
    }
    /// Remembers the levels with the route, once it is known.
    fn keep_levels(&mut self) {
        if self
            .settings
            .audio_device
            .as_ref()
            .is_some_and(|d| self.confirmed(d))
            && self.remember_gain()
        {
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
        let Some(host) = &self.host else {
            // Silence would read as sent, while a note may still sound.
            return self.fail("The audio engine is unavailable in this view.");
        };
        match controls::midi_panic(controls::MidiPanicTarget::All, &host.state) {
            Ok(()) => self.notice("Sent MIDI all notes off."),
            Err(e) => self.fail(e),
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
            _ if self.choosing() && self.picked(device) => {}
            Dialog::Devices | Dialog::OtherApps | Dialog::Start | Dialog::MatchChannels => {
                return known
            }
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
            self.open_unasked(Dialog::Devices);
        }
        self.explain(reason);
    }

    /// The device picker only shows its own error.
    fn explain(&mut self, reason: &str) {
        if self.choosing() {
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
    pub(crate) fn check_failed(&mut self, reason: &str) {
        self.picker.probing = false;
        self.picker.error = Some(reason.into());
        self.forget_refusal();
        self.probe_deadline = None;
        if self.awaits_check() && !self.choosing() {
            let reason = self.check_failure(reason);
            self.fail(reason);
        }
    }

    /// After a failed apply: whether the live route, now or once its device is
    /// back, is missing an edit that is on the board.
    pub(super) fn edits_unapplied(&self) -> bool {
        let live = self.session.committed.as_ref();
        (self.running() || self.session.status == Status::Lost)
            && (self.session.changed || live.is_some_and(|g| !g.same_audio(&self.editor.graph)))
    }

    /// Stop came before the apply was done. The engine may already have
    /// swapped in the plug-ins of the next document. New channels keep the
    /// ones that are loaded, with settings that only they have.
    ///
    /// Both documents can use the same plug-ins under the same IDs, so what the
    /// engine returns from now on proves nothing. The board keeps the settings
    /// that were read last, and `unread` tells a save if there were newer ones.
    fn apply_interrupted(&mut self, commit: &Commit) {
        if matches!(commit, Commit::Document(_) | Commit::MappedDocument(..)) {
            self.session.hosted = false;
            self.session.parked.clear();
        }
        // Edits were held for this apply even after the stop was confirmed.
        // No route is left to take them, so they must not prevent saving.
        // Without that confirmation, one may still be open.
        if self.session.status == Status::Stopped {
            self.session.changed = false;
            self.session.deferred_edit = false;
            self.session.pending_state = None;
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
        // Matching channels neither adds nor removes cables. One that the board
        // no longer has was disconnected by a mute, and the engine still has it.
        let cables = graph.connections.len();
        let board = &self.editor.graph.connections;
        graph.connections.retain(|c| {
            let mut board = board.iter();
            board.any(|b| b.midi == c.midi && b.source == c.source && b.target == c.target)
        });
        self.session.changed |= graph.connections.len() != cables;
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

/// The warning in a report about a route that goes on playing. The engine has
/// already done what it can, so this neither stops audio nor holds up an edit.
fn advisory(report: &Value) -> Option<String> {
    if report["status"] != "Running" {
        return None;
    }
    let (fallback, action) = match report["error_code"].as_str()? {
        "V26" => ("The audio format has changed.", ""),
        // The engine does not say where. The message bar has a button for
        // messages that mention devices.
        "V34" => (
            "The audio stream is unstable. Try a larger buffer.",
            " Open the audio device settings to change it.",
        ),
        "independent_route_unstable" => ("The input stream is unstable. Try a larger buffer.", ""),
        _ => return None,
    };
    let text = report["error_message"].as_str();
    let text = text.filter(|s| !s.trim().is_empty()).unwrap_or(fallback);
    Some(format!("{text}{action}"))
}

/// The engine also reports a changed format after the user has applied another
/// one. That is no news, unless the stream runs at something else than `device`
/// asks for. Where that leaves it to the driver, any format is right.
fn accept_format(report: &mut Value, device: &AudioDeviceConfig) {
    let rate = report["sample_rate"].as_f64().map(f64::round);
    let buffer = report["buffer_size"].as_u64();
    let right_rate = |chosen: u32| rate == Some(f64::from(chosen));
    let right_buffer = |chosen: u32| buffer == Some(u64::from(chosen));
    if report["error_code"] == "V26"
        && device.sample_rate_hz.is_none_or(right_rate)
        && device.buffer_size_samples.is_none_or(right_buffer)
    {
        report["error_code"] = Value::Null;
        report["error_message"] = Value::Null;
    }
}

/// `silent` says that no input reaches an output, and `outdated` that plug-ins had
/// newer settings than those now loaded.
fn running_notice(remapped: bool, silent: bool, outdated: bool) -> String {
    let mut text = String::from(match (remapped, silent) {
        (true, _) => "Audio is running with the new channels. Save the preset to keep the change.",
        (false, true) => "Audio is running, but no input is connected to an output.",
        (false, false) => "Audio is running.",
    });
    if outdated {
        text.push_str(
            " The plug-ins use their last known settings, because newer changes could not be read.",
        );
    }
    text
}

/// Whether two reports are about the same devices at the same format.
fn same_format(a: &Value, b: &Value) -> bool {
    let rate = |v: &Value| v["sample_rate"].as_f64().map(f64::round);
    let fields = [
        "buffer_size",
        "backend",
        "display_name",
        "input_endpoint_id",
        "output_endpoint_id",
    ];
    rate(a) == rate(b) && fields.iter().all(|field| a[field] == b[field])
}

// The engine sends each of these warnings once, often just before a message
// that would replace it. `pending_state` keeps it until it has been shown.
impl State {
    /// `report`, with a warning that has not been shown yet if it still holds.
    pub(super) fn with_advisory(&self, report: &Value) -> Value {
        let mut report = report.clone();
        if report["status"] == "Running" && advisory(&report).is_none() {
            let waiting = self.session.pending_state.as_ref();
            let waiting = waiting.filter(|old| advisory(old).is_some());
            if let Some(old) = waiting.filter(|old| same_format(old, &report)) {
                for field in ["error_code", "error_message"] {
                    report[field] = old[field].clone();
                }
            }
        }
        report
    }

    /// Takes the warning from a report of the live route.
    pub(super) fn advise(&mut self, report: &Value) {
        let before = self.session.pending_state.as_ref().and_then(advisory);
        let report = self.with_advisory(report);
        let text = advisory(&report);
        self.session.pending_state = text.is_some().then_some(report);
        self.show_warning();
        // Like a fault, it is spoken at once if the user has to make room.
        let waits = self.session.pending_state.is_some()
            && !self.session.pending
            && !self.settling()
            && text != before;
        if let Some(text) = text.filter(|_| waits) {
            self.say(text, LiveRegion::Assertive);
        }
    }

    /// Shows what has waited until nothing else needs the screen.
    pub(super) fn show_advisory(&mut self) -> bool {
        self.show_lost_route() || self.show_warning()
    }

    /// Shows a waiting warning when nothing else needs the screen: an apply or
    /// a check, whose result comes first, an open dialog, or a problem not yet
    /// dismissed, which can offer a button of its own.
    fn show_warning(&mut self) -> bool {
        if self.session.pending || !self.running() {
            return false;
        }
        let Some(text) = self.session.pending_state.as_ref().and_then(advisory) else {
            return false;
        };
        // An effect that dropped out can be reloaded. That is more urgent.
        let changed = self.show_faults();
        if !(self.error && self.message == text) {
            if self.error || self.dialog != Dialog::None || self.settling() {
                return changed;
            }
            self.fail(text);
        }
        self.session.pending_state = None;
        true
    }

    /// Shows the warning in `report` again after what has just replaced it.
    fn repeat_advisory(&mut self, report: Option<Value>) {
        let report = report.filter(|report| advisory(report).is_some());
        if self.running() && report.is_some() {
            self.session.pending_state = report;
        }
    }

    /// Whether a check of the open device or a held edit is still going on.
    /// Both continue by themselves and then have something to say.
    fn settling(&self) -> bool {
        let checking = self.picker.probing || self.picker.scanning;
        let resuming = self.session.capturing || self.files.pending || self.rescan_at.is_some();
        (checking && self.awaits_check()) || (resuming && self.session.deferred_edit)
    }
}

/// Lists the plug-ins that a request removes, except those that were known to be
/// muted. The engine refuses it if one of them is muted by the time it would
/// replace the graph it has, which it keeps after a stop. Never in a document.
const REMOVED_UNMUTED: &str = "removed_unmuted";
/// The engine's code for that refusal. The plug-in's ID follows.
const REMOVED_PLUGIN_MUTED: &str = "removed_plugin_muted:";
const LATE_MUTE: &str = "was muted while it was being removed. Its route is now disconnected.";

fn removed_unmuted(live: Option<&Graph>, next: &Graph) -> Vec<String> {
    live.into_iter()
        .flat_map(|graph| &graph.nodes)
        .filter(|n| n.kind == Kind::Plugin && !n.muted && next.node(&n.id).is_none())
        .map(|n| n.id.clone())
        .collect()
}

impl Session {
    /// [`REMOVED_UNMUTED`] for a request that keeps the loaded plug-ins. It has
    /// to cover every patch they can be from. The engine ignores IDs that it
    /// does not have.
    ///
    /// `None` if that is more than the engine accepts. A shorter list would let
    /// a mute through. Interrupted starts can leave several possible graphs,
    /// so we refuse to start until the user reloads the patch or restarts.
    fn removals(&self, next: &Graph) -> Option<Vec<String>> {
        let limit = crate::graph_policy::NATIVE_GRAPH_NODE_LIMIT as usize;
        let mut removed: Vec<String> = self
            .loaded()
            .flat_map(|graph| removed_unmuted(Some(graph), next))
            .collect();
        removed.sort_unstable();
        removed.dedup();
        (removed.len() <= limit && self.parked.len() <= limit).then_some(removed)
    }
}

/// `graph` as the engine gets it. A list that came with the patch is dropped.
fn engine_graph(graph: &Graph, removed: Vec<String>) -> Value {
    let mut request = graph.to_json();
    if let Some(root) = request.as_object_mut() {
        root.remove(REMOVED_UNMUTED);
        if !removed.is_empty() {
            root.insert(REMOVED_UNMUTED.into(), removed.into());
        }
    }
    request
}

/// The plug-in that made the engine refuse an edit, see [`REMOVED_UNMUTED`].
struct LateMute {
    id: String,
    name: String,
    /// The board has lost the cable that would have bypassed the mute.
    held: bool,
}

impl LateMute {
    /// `playing`: audio was on already, so this was an edit and not a start.
    fn refusal(&self, playing: bool) -> String {
        let result = if playing {
            "your edit was not applied"
        } else {
            "audio was not started"
        };
        let board = if self.held {
            " Its route is now disconnected on the board."
        } else {
            ""
        };
        format!(
            "{} was muted while it was being removed, so {result}.{board}",
            self.name
        )
    }
}

impl State {
    /// Says that a controller's mute has disconnected a route on the board. An
    /// edit that goes on by itself comes first: its messages would replace this.
    fn show_lost_route(&mut self) -> bool {
        if !self.editor.has_lost_route()
            || self.busy()
            || self.files.pending
            || self.settling()
            || self.edit_resumes()
        {
            return false;
        }
        // An effect that dropped out can be reloaded. That is more urgent.
        let changed = self.show_faults();
        if self.error || self.dialog != Dialog::None {
            return changed;
        }
        let Some(name) = self.editor.take_lost_route() else {
            return changed;
        };
        self.fail(format!("“{name}” {LATE_MUTE}"));
        true
    }

    /// Whether `continue_held_edit` is about to apply an edit.
    fn edit_resumes(&self) -> bool {
        let device = self.session.device.as_ref();
        self.running()
            && self.session.changed
            && self.session.deferred_edit
            && device.is_some_and(|device| {
                let known = self.live_layout(device);
                self.present(device) && !matches!(known, Layout::Checking | Layout::Unknown)
            })
    }

    /// A message about the refused edit says what has become of the route too.
    fn told_late_mute(&mut self, late: &LateMute) {
        if late.held {
            self.editor.told_lost_route(&late.id);
        }
    }

    /// Keeps the route closed on the board, as it still is in the engine.
    fn hold_late_mute(&mut self, error: &str) -> Option<LateMute> {
        let error = serde_json::from_str::<Value>(error).ok()?;
        let id = error["code"].as_str()?.strip_prefix(REMOVED_PLUGIN_MUTED)?;
        let loaded = self.session.loaded().find_map(|g| g.node(id));
        let name = loaded.map_or("The effect".into(), |n| format!("“{}”", n.name));
        let held = self.hold_removed_mute(id);
        Some(LateMute {
            id: id.into(),
            name,
            held,
        })
    }

    /// Submits the edit again, unless the engine would refuse it for the same
    /// mute. So it takes another press of the user's for each further attempt.
    fn retry_late_mute(&mut self, late: &LateMute) {
        let live = self.session.committed.as_ref();
        let known = !removed_unmuted(live, &self.editor.graph).contains(&late.id);
        if known {
            self.clear_notice();
            self.update_live();
        }
        if self.session.pending {
            if late.held {
                self.fail(format!("{} {LATE_MUTE}", late.name));
                self.told_late_mute(late);
            }
        } else if self.session.changed && !(known && self.error) {
            self.fail(format!(
                "{} Choose “retry route” to apply it.",
                late.refusal(true)
            ));
            self.told_late_mute(late);
        }
    }

    /// The board has changed by itself, which matters more than that audio is
    /// running. An error stays until it is dismissed or replaced.
    fn explains_late_mute(&self) -> bool {
        self.error && self.message.ends_with(LATE_MUTE)
    }
    /// Audio has started. The offer of the guide comes with that whatever else there is
    /// to say, because it waits for the first sound and not for a good one.
    pub(crate) fn announce_start(&mut self, words: Option<String>) {
        if let Some(words) = words {
            if let Some(back) = self.take_put_back_words() {
                self.notice(format!("{words} {back}"));
                self.notice_expiry = None;
            } else {
                self.notice(words);
            }
        }
        self.offer_guide();
    }
}

#[cfg(test)]
pub(super) mod live_apply_tests;
#[cfg(test)]
mod virtual_cable_tests;
