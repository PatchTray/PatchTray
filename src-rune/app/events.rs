use super::*;

impl State {
    pub(super) fn flush_commands(&mut self) -> Result<(), String> {
        if !self.running() || self.session.pending {
            return Ok(());
        }
        let Some(host) = &self.host else {
            return Ok(());
        };
        let mut error = None;
        for command in self.params.take_commands() {
            if let Err(e) =
                state::enqueue_engine_command(&host.state, command.kind, command.payload.clone())
            {
                self.params.send_failed(command, &e);
                error = Some(e);
            }
        }
        error.map_or(Ok(()), Err)
    }
    /// The update queue can run before the regular poll. Drain here as well
    /// as from poll so an apply result cannot overtake its own device events.
    pub(super) fn drain_engine_events(&mut self) -> bool {
        let mut changed = false;
        if let Some(host) = &self.host {
            let hidden = self
                .shell
                .as_ref()
                .is_some_and(ShellHandle::is_backgrounded);
            let visibility = host.activity.set_backgrounded(hidden);
            let inbox = host.drain();
            if visibility && hidden {
                self.cancel_learn();
            }
            changed |= visibility;
            if inbox.overflow {
                // What was turned meanwhile goes out first. A new catalog forgets it.
                let _ = self.flush_commands();
                self.params.events_lost();
                self.fail("The engine sent more updates than the display could keep up with. Refresh the device list if it has changed.");
                changed = true;
            }
            let overflow = inbox.overflow;
            for event in inbox.events() {
                let measures = Levels::measures(event.kind());
                let shown = self.ingest(event);
                if measures {
                    self.measured |= shown;
                } else {
                    changed |= shown;
                }
            }
            if overflow {
                let snapshot = self.host.as_ref().and_then(|h| {
                    h.state
                        .voicemeeter_observation
                        .read()
                        .ok()
                        .and_then(|v| v.clone())
                });
                if self.inserts.set(snapshot) {
                    self.refresh_inserts();
                }
            }
        }
        changed |= self.show_advisory();
        changed
    }
    fn unconfirmed_stop(&mut self, message: &str) {
        self.session.stop_deadline = None;
        self.session.switch_after_stop = None;
        self.files.open_stopped = None;
        self.session.running = false;
        self.fail(message);
        self.reveal_failure();
    }
    pub(super) fn expire_stop(&mut self, now: Instant) -> bool {
        if self.session.status == Status::Stopping
            && self.session.stop_deadline.is_some_and(|end| now >= end)
        {
            self.unconfirmed_stop("The driver has not confirmed that audio stopped. Choose Retry stop or quit PatchTray. No device switch will run.");
            return true;
        }
        false
    }
    /// A late answer still counts, but nothing asks again by itself.
    pub(super) fn expire_probe(&mut self, now: Instant) -> bool {
        let waiting = self.picker.probing || self.picker.scanning;
        if !waiting || self.probe_deadline.is_none_or(|end| now < end) {
            return false;
        }
        self.picker.scanning = false;
        self.check_failed("The driver did not respond. Reconnect the device and scan again.");
        true
    }
    pub fn poll(&mut self, time: f64, tx: &mut Tx) -> bool {
        self.time = time;
        let mut changed = self.poll_question(tx);
        let now = Instant::now();
        changed |= self.poll_guide(tx);
        changed |= self.filter_params();
        changed |= self.goes_on(tx);
        // What somebody has done is drawn before a result is let in. So each of the two is
        // seen for what it did.
        if self.steady.results_wait(changed) {
            tx.wake_after_key(wake::RESULT, Duration::ZERO);
        } else {
            changed |= self.result(None, tx, |s, tx| s.poll_results(now, tx));
        }
        changed |= crate::ui::follow_levels(self, tx);
        // They have their own places, and nothing that can be pressed changes with them.
        changed |= std::mem::take(&mut self.measured);
        if !self.busy() && self.flush_commands().is_err() {
            changed = true;
        }
        if let Some(end) = self.gain_write_at {
            if end <= now {
                self.gain_write_at = None;
                self.write_prefs();
            } else {
                tx.wake_after_key(wake::GAIN, end - now);
            }
        }
        for (text, priority) in self.announcements.drain(..) {
            tx.announce(text, priority);
            changed = true;
        }
        changed
    }
    /// What is typed above the controls of an effect says which of them are there.
    fn filter_params(&mut self) -> bool {
        let shown = self.dialog == Dialog::None && self.inspector;
        if !shown || self.shown_filter == self.param_search.text {
            return false;
        }
        self.shown_filter.clone_from(&self.param_search.text);
        self.param_page = 0;
        self.refresh_visible_params();
        true
    }
    /// All that comes from the engine and the devices, and all times that are over.
    fn poll_results(&mut self, now: Instant, tx: &mut Tx) -> bool {
        let mut changed = self.poll_startup(tx);
        changed |= self.poll_first_run(tx);
        changed |= self.poll_updates(now, tx);
        // Expire first so a late acknowledgement after sleep cannot start
        // a route the user requested before the machine was suspended.
        changed |= self.expire_stop(now);
        changed |= self.drain_engine_events();
        changed |= self.show_faults();
        if let Some(end) = self.session.stop_deadline {
            tx.wake_after_key(wake::STOP, end.saturating_duration_since(now));
        }
        changed |= self.expire_probe(now);
        if self.picker.probing || self.picker.scanning {
            if let Some(end) = self.probe_deadline {
                tx.wake_after_key(wake::PROBE, end.saturating_duration_since(now));
            }
        }
        // A capture or a preset that did not load ends without an event.
        if self.dialog == Dialog::None {
            changed |= self.continue_held_edit();
        }
        if let Some(at) = self.rescan_at {
            if at > now {
                tx.wake_after_key(wake::RESCAN, at - now);
            } else if self.busy() || self.picker.probing || self.picker.scanning {
                tx.wake_after_key(wake::RESCAN, Duration::from_millis(500));
            } else {
                self.rescan_at = None;
                self.rescan();
                changed = true;
            }
        }
        changed |= self.poll_headphones(now, tx);
        changed |= self.midi.monitor.expire(now);
        if let Some(deadline) = self.midi.monitor.next_expiry() {
            tx.wake_after_key(wake::MIDI, deadline.saturating_duration_since(now));
        }
        if let Some(end) = self.notice_expiry.filter(|_| !self.notice_focused) {
            if end <= now {
                self.clear_notice();
                changed = true;
            } else {
                tx.wake_after_key(wake::NOTICE, end - now);
            }
        }
        changed | self.poll_start(now, tx)
    }
    pub(super) fn refresh_inserts(&mut self) {
        self.insert_warnings = match (&self.session.device, &self.session.committed) {
            (Some(device), Some(graph)) if self.running() => self.inserts.warnings(device, graph),
            _ => Vec::new(),
        };
    }
    pub(super) fn ingest(&mut self, event: engine::Event) -> bool {
        match event.channel {
            "voicemeeter-observation" => {
                let changed = self.inserts.ingest(event.data);
                if changed {
                    self.refresh_inserts();
                }
                return changed;
            }
            "audio-device-catalog" => {
                let Ok(catalog) = serde_json::from_value::<state::DeviceCatalogCache>(event.data)
                else {
                    return false;
                };
                if catalog.revision < self.picker.catalog.revision {
                    return false;
                }
                let saved = if self.first_catalog
                    || !matches!(
                        self.dialog,
                        Dialog::Devices | Dialog::OtherApps | Dialog::Start | Dialog::MatchChannels
                    ) {
                    self.settings.audio_device.as_ref()
                } else {
                    None
                };
                self.picker.set_catalog(catalog, saved);
                self.adopt_route_ids();
                // IMMDevice can wait on Windows Audio. Only the initial,
                // untouched setup may be prefilled, and only while opening it.
                if let Some(handle) = self
                    .reply()
                    .filter(|_| self.host.is_some() && !cfg!(feature = "session-fixture"))
                {
                    let revision = self.picker.catalog.revision;
                    let first = self.first_catalog;
                    let requested = Instant::now();
                    runtime::pool().spawn_blocking(move || {
                        let defaults = crate::devices::WindowsPair::read();
                        handle.update(move |s, _| {
                            if s.picker.catalog.revision == revision && !s.picker.scanning {
                                s.picker.defaults = defaults;
                                if first && requested.elapsed() < Duration::from_secs(1) {
                                    s.prefill_setup();
                                }
                            }
                        });
                    });
                }
                self.first_catalog = false;
                self.probe_deadline = None;
                if matches!(self.dialog, Dialog::Start | Dialog::MatchChannels)
                    && self.session.start.as_ref().is_some_and(|r| {
                        r.caps.capability_revision != self.picker.catalog.revision
                            || !self.present(&r.device)
                    })
                {
                    self.open_unasked(Dialog::Devices);
                    self.fail("Your device list changed. Review and confirm this route again.");
                }
                if self.picker.device().is_some()
                    && !self.picker.probing
                    && self.picker.caps.is_none()
                    && (self.picker.backend != crate::audio_config::DeviceBackend::Asio
                        || self.running())
                {
                    self.probe();
                }
                if self.session.deferred_edit
                    && self.running()
                    && !self.busy()
                    && self
                        .session
                        .device
                        .as_ref()
                        .is_some_and(|d| self.present(d))
                {
                    self.update_live();
                }
                return true;
            }
            "audio-device-probe-error" => {
                if self.picker.scanning
                    || !self.picker.probing
                    || event.data["catalog_id"].as_str() != self.picker.selected.as_deref()
                    || event.data["capability_revision"].as_u64()
                        != Some(self.picker.catalog.revision)
                {
                    return false;
                }
                self.picker.probing = false;
                self.probe_deadline = None;
                self.picker.caps = None;
                let message=match event.data["error"].as_str(){
                    Some("device_not_found")=>"Device not found. Reconnect it and rescan.",
                    Some("unsupported_backend")=>"This driver is unavailable. Try Windows Audio.",
                    Some("stale_capability_revision")=>"The device list changed. Rescan and select the route again.",
                    Some(controls::VIRTUAL_CABLE_LOOP)=>controls::messages::VIRTUAL_CABLE_LOOP,
                    _=>"PatchTray could not check this device. Close other apps using it, or choose another route."
                };
                self.picker.error = Some(message.into());
                self.forget_refusal();
                let waiting = event.data["error"] != "unsupported_backend"
                    && self.retry_start(Instant::now());
                if !waiting && !self.choosing() {
                    let message = self.check_failure(message);
                    self.fail(message);
                }
                return true;
            }
            "audio-device-capabilities" => {
                let Ok(caps) = serde_json::from_value::<DeviceCapabilities>(event.data) else {
                    return false;
                };
                if self.session.startup_format
                    && self.dialog == Dialog::None
                    && !self.picker.scanning
                    && self.picker.catalog.revision == caps.capability_revision
                    && self.picker.selected.as_ref() == Some(&caps.catalog_id)
                {
                    if let Some(saved) = self
                        .settings
                        .audio_device
                        .as_ref()
                        .filter(|d| self.caps_describe(&caps, d))
                    {
                        let adjusted = self.launch_format(saved.clone(), &caps);
                        self.picker.rate = adjusted.sample_rate_hz;
                        self.picker.buffer = adjusted.buffer_size_samples;
                    }
                }
                if !self.picker.accept(caps) {
                    return false;
                }
                self.probe_deadline = None;
                // The saved format can be gone as well.
                let fits = self.picker.error.is_none();
                if let (Some(row), Some(config)) =
                    (self.picker.device(), &self.settings.audio_device)
                {
                    if controls::descriptor_matches_config(row, config) {
                        if let Some(caps) = &self.picker.caps {
                            if config
                                .last_layout_fingerprint
                                .as_ref()
                                .is_some_and(|sig| sig != &caps.layout_fingerprint)
                            {
                                if self.session.device.is_none() {
                                    self.session.caps = None;
                                } else if let Some(known) = &mut self.session.caps {
                                    // Edits of the open route need a review now.
                                    known.capability_revision = audio::UNCHECKED;
                                }
                                if fits {
                                    self.picker.error=Some("Channel names or positions changed. Check the route before starting audio.".into());
                                }
                            } else if fits {
                                self.session.caps = Some(caps.clone());
                                if self.editor.initial
                                    && !self.files.pending
                                    && !self.running()
                                    && !self.session.pending
                                    && !self.waiting_to_start()
                                {
                                    self.adapt_starter();
                                }
                            }
                        }
                    }
                }
                self.resume_held_edit();
                return true;
            }
            _ => {}
        }
        let (kind, msg) = (event.kind(), event.message());
        let mut changed = self.levels.ingest(kind, msg);
        changed |= self.params.ingest(kind, msg);
        changed |= self.on_midi(kind, msg);
        if kind == 28 {
            // The engine has switched already, even if the board was ahead.
            for loaded in self.session.loaded_mut() {
                mapping::apply_runtime_control(loaded, kind, msg);
            }
            if self.follow_switches(msg) {
                self.editor.touch_plugin();
                changed = true;
            }
        }
        match kind {
            30 => self.receive_headphones(msg),
            31 => self.plugin_faults(msg),
            _ if msg == "audio device list changed" => {
                self.rescan_at = Some(Instant::now() + Duration::from_millis(550));
                false
            }
            5 if !msg.trim().is_empty() => {
                if self.picker.probing && !self.session.pending {
                    self.check_failed(&graph::error_message(msg));
                } else {
                    self.fail(msg);
                }
                true
            }
            7 => {
                if let Ok(device) = serde_json::from_str::<Value>(msg) {
                    self.device_state(&device);
                }
                true
            }
            9 => {
                self.session.plugin_latency = event.data["code"]
                    .as_u64()
                    .unwrap_or_default()
                    .min(u32::MAX as u64) as u32;
                let report = serde_json::from_str::<Value>(msg).unwrap_or_default();
                let plugins = report["plugins"].as_array().into_iter().flatten();
                let latency = |p: &Value| {
                    let samples = p["latency_samples"].as_u64()?;
                    let samples = samples.min(u32::MAX as u64) as u32;
                    Some((p["node_id"].as_str()?.to_owned(), samples))
                };
                self.session.latencies = plugins.filter_map(latency).collect();
                true
            }
            // A plug-in's window has opened or closed, which its card says.
            4 => true,
            13 => {
                self.warm_pages();
                self.refresh_visible_params();
                true
            }
            14 => {
                // Plug-ins and their windows stay open after audio stops or
                // the device is lost. Their edits still belong to this patch.
                if changed && self.session.hosted {
                    self.plugin_edited();
                }
                changed
            }
            22 => {
                if let Ok(data) = serde_json::from_str::<Value>(msg) {
                    if let (Some(id), Some(accepts)) =
                        (data["node_id"].as_str(), data["accepts_midi"].as_bool())
                    {
                        if let Some(n) = self.editor.graph.node_mut(id) {
                            n.accepts_midi = Some(accepts);
                            return true;
                        }
                    }
                }
                changed
            }
            _ => changed,
        }
    }
    pub(super) fn device_state(&mut self, data: &Value) {
        let status = data["status"].as_str().unwrap_or_default();
        let error = if data["error_code"] == controls::VIRTUAL_CABLE_LOOP {
            // It says what to change as well, which the engine cannot know.
            Some(controls::messages::VIRTUAL_CABLE_LOOP)
        } else {
            data["error_message"].as_str().filter(|s| !s.is_empty())
        };
        if self.session.pending && self.session.status != Status::Stopping {
            if matches!(status, "Running" | "Stopped" | "Error" | "Disconnected") {
                self.session.pending_state = Some(self.with_advisory(data));
            }
            // A reconnect during the apply replaces this report.
            if matches!(status, "Error" | "Disconnected") {
                self.distrust_layout();
            }
            return;
        }
        match status {
            "Running"
                if matches!(
                    self.session.status,
                    Status::Applying | Status::Live | Status::Lost
                ) && self.session.device.is_some() =>
            {
                self.session.rate = data["sample_rate"].as_f64().unwrap_or_default().round() as u32;
                self.session.buffer = data["buffer_size"].as_u64().unwrap_or_default() as u32;
                self.session.latency = match (
                    data["input_latency"].as_f64(),
                    data["output_latency"].as_f64(),
                ) {
                    (Some(i), Some(o)) if self.session.rate > 0 => {
                        Some(1000. * (i + o) / self.session.rate as f64)
                    }
                    _ => None,
                };
                if !self.session.pending {
                    let resumed = self.session.status == Status::Lost;
                    if resumed {
                        self.distrust_layout();
                        self.notice("Audio reconnected.");
                        self.params.graph_applied();
                    }
                    self.session.status = Status::Live;
                    self.session.running = true;
                    self.refresh_inserts();
                    if let Some(sh) = &self.shell {
                        sh.set_audio_running(true);
                    }
                    if resumed {
                        self.check_open_device();
                        if self.session.changed {
                            self.update_live();
                        }
                    }
                }
                // After the messages above, which would hide a warning.
                self.advise(data);
            }
            "Stopped" if !self.session.pending || self.session.status == Status::Stopping => {
                self.expire_stop(Instant::now());
                self.session.stop_deadline = None;
                self.primary_ended();
                self.insert_warnings.clear();
                self.session.status = Status::Stopped;
                self.session.running = false;
                self.undo_start_gain();
                self.session.end_live();
                self.session.device = None;
                self.session.changed = false;
                self.session.deferred_edit = false;
                self.session.pending_state = None;
                self.session.plugin_latency = 0;
                self.session.latencies.clear();
                if let Some(host) = &self.host {
                    if let Ok(mut request) = host.state.session_request.write() {
                        *request = None;
                    }
                }
                if let Some(sh) = &self.shell {
                    sh.set_audio_running(false);
                }
                self.notice("Audio stopped.");
                if let Some(request) = self.session.switch_after_stop.take() {
                    self.resume_after_stop(request);
                    return;
                }
                if let Some(name) = self.files.open_stopped.take() {
                    self.load_preset(name);
                }
            }
            "Error" if self.session.status == Status::Stopping => {
                self.unconfirmed_stop(
                    error.unwrap_or(
                        "The driver reported a problem while stopping. Choose Retry stop.",
                    ),
                );
            }
            "Disconnected" | "Error"
                if self.session.status != Status::Stopping
                    && !self.session.pending
                    && self.session.device.is_some() =>
            {
                self.primary_ended();
                self.insert_warnings.clear();
                self.session.status = Status::Lost;
                self.session.running = false;
                self.fail(error.unwrap_or("Audio disconnected. Check the devices and reconnect."));
                self.interrupt_learn();
                if let Some(sh) = &self.shell {
                    sh.set_audio_running(true);
                }
            }
            _ => {}
        }
    }
}
