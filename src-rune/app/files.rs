use super::{
    unsaved::{Check, Edits},
    *,
};

mod conflict;
mod recovery;

#[cfg(test)]
thread_local! {
    /// The preset that the last save was to write, and over what. Tests run without
    /// any storage.
    static ASKED: std::cell::RefCell<Option<(String, Overwrite)>> =
        const { std::cell::RefCell::new(None) };
}

/// What a save has to know once its file is written.
struct Write {
    name: String,
    overwrite: Overwrite,
    with_capture: bool,
    /// Another document was meant to open next, but has to wait for the stop.
    switch_held: bool,
    revision: u64,
    plugin_revision: u64,
}

pub(super) fn read_patch(dir: &std::path::Path, name: &str, pro: bool) -> Result<Graph, String> {
    let graph = shown(&storage::load(dir, name)?)?;
    graph.validate(pro, None)?;
    Ok(graph)
}

/// The patch in a preset document, with its cards where the editor puts them:
/// where they were saved, or apart if the application before this one saved them.
pub(super) fn shown(document: &Value) -> Result<Graph, String> {
    let mut graph = decode(document)?;
    if !Graph::has_own_places(document) {
        graph.spread();
    }
    Ok(graph)
}

/// The patch in a preset document, as the editor gets it.
fn decode(document: &Value) -> Result<Graph, String> {
    let mut graph = Graph::from_json(document)?;
    library::voice::for_load(&mut graph);
    Ok(graph)
}

// This is the sole writer of Settings. Save requests coalesce while the
// previous snapshot is on disk, so a slower write can never undo a newer one.
impl State {
    pub fn persist(&mut self) {
        self.gain_write_at = None;
        self.files.save_version += 1;
        if let Some(host) = self.host.as_mut() {
            host.exit_prefs = Some((self.settings.clone(), self.files.save_version));
        }
        self.write_prefs();
    }
    pub(super) fn write_prefs(&mut self) {
        if self.files.saving || self.closing || self.gain_write_at.is_some() {
            return;
        }
        let (Some(host), Some(handle)) = (&self.host, self.reply()) else {
            return;
        };
        self.files.saving = true;
        let version = self.files.save_version;
        let profile = host.profile.clone();
        let prefs = self.settings.clone();
        runtime::pool().spawn_blocking(move || {
            let result = profile.save(&prefs, version);
            handle.update(move |s, _| {
                s.files.saving = false;
                match result {
                    Ok(()) => s.files.saved_version = version,
                    Err(e) => s.fail(format!("Could not save settings. {e}")),
                }
                if version != s.files.save_version {
                    s.write_prefs();
                }
            });
        });
    }
    pub fn toggle_startup(&mut self) {
        let Some(handle) = self.reply().filter(|_| self.host.is_some()) else {
            return;
        };
        if self.files.changing_startup {
            return;
        }
        let enabled = !self.settings.preferences.start_with_windows;
        self.files.changing_startup = true;
        runtime::pool().spawn_blocking(move || {
            let result = shell::startup::set_enabled(enabled);
            handle.update(move |s, _| s.login_checked(result));
        });
    }
    pub fn scan(&mut self) {
        let Some(handle) = self.reply().filter(|_| self.host.is_some()) else {
            return;
        };
        self.files.cancel.store(true, Ordering::Release);
        self.files.scan_id += 1;
        let id = self.files.scan_id;
        self.files.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.files.cancel.clone();
        self.files.scanning = true;
        self.files.found = 0;
        let directories = self.settings.plugin_directories.clone();
        runtime::pool().spawn_blocking(move || {
            let mut last = Instant::now();
            let result = library::scan(&directories, &cancel, |count| {
                if last.elapsed() < Duration::from_millis(80) {
                    return;
                }
                last = Instant::now();
                handle.update_if(move |s, _| {
                    if s.files.scan_id != id || !s.files.scanning {
                        return false;
                    }
                    s.files.found = count;
                    true
                });
            });
            let result = result.map(|mut plugins| {
                library::voice::include(&mut plugins);
                plugins
            });
            handle.update(move |s, _| {
                if s.files.scan_id != id {
                    return;
                }
                s.files.scanning = false;
                match result {
                    Ok(plugins) => {
                        s.files.found = plugins.len();
                        s.files.plugins = plugins;
                        s.files.index = Default::default();
                        s.files.page = 0;
                    }
                    Err(e) if e == library::CANCELLED => s.notice(e),
                    Err(e) => s.fail(e),
                }
            });
        });
    }
    pub fn add_folder(&mut self) {
        if self.files.choosing_folder || rune::is_headless() {
            return;
        }
        let Some(handle) = self.reply().filter(|_| self.host.is_some()) else {
            return;
        };
        let dialog = crate::file_dialog::owned().set_title("Choose a VST3 folder");
        self.files.choosing_folder = true;
        runtime::pool().spawn_blocking(move || {
            let picked =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dialog.pick_folder()));
            handle.update(move |s, _| {
                s.files.choosing_folder = false;
                if s.closing {
                    return;
                }
                let Ok(path) = picked else {
                    s.fail("Windows could not open the folder picker.");
                    return;
                };
                let Some(path) = path else {
                    return;
                };
                let value = path.to_string_lossy().to_string();
                if s.settings
                    .plugin_directories
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(&value))
                {
                    s.notice("That folder is already in the plug-in search path.");
                    return;
                }
                let mut next = s.settings.clone();
                next.plugin_directories.push(value);
                if let Err(e) = crate::settings::validate_settings(&next) {
                    s.fail(e);
                    return;
                }
                s.settings = next;
                s.persist();
                s.scan();
            });
        });
    }
    pub fn refresh_blocked(&mut self) {
        let (Some(host), Some(handle)) = (&self.host, self.reply()) else {
            return;
        };
        let probe = host.state.plugin_probe.clone();
        runtime::pool().spawn_blocking(move || {
            let result = probe.list_quarantine();
            handle.update(move |s, _| {
                if let Some(rows) = s.report(result) {
                    s.files.quarantine = rows;
                }
            });
        });
    }
    pub fn block(&mut self, path: String, blocked: bool) {
        let (Some(host), Some(handle)) = (&self.host, self.reply()) else {
            return;
        };
        let probe = host.state.plugin_probe.clone();
        runtime::pool().spawn_blocking(move || {
            let result = if blocked {
                probe.set_manual_quarantine(path)
            } else {
                probe.clear_quarantine(path)
            };
            handle.update(move |s, _| {
                if s.report(result).is_some() {
                    s.refresh_blocked();
                }
            });
        });
    }
    pub fn unblock_and_retry(&mut self, path: String) {
        if self.busy() {
            return;
        }
        let (Some(host), Some(handle)) = (&self.host, self.reply()) else {
            return;
        };
        let probe = host.state.plugin_probe.clone();
        let ticket = self.session.generation;
        let revision = self.editor.revision;
        runtime::pool().spawn_blocking(move || {
            let result = probe.clear_quarantine(path.clone());
            handle.update(move |s, _| {
                if s.report(result).is_some() {
                    s.retry_unblocked(&path, ticket, revision);
                }
            });
        });
    }
    /// The plug-in at `path` is unblocked, as asked for in this session and with this
    /// revision of the patch.
    pub(super) fn retry_unblocked(&mut self, path: &str, ticket: u64, revision: u64) {
        self.files
            .quarantine
            .retain(|row| !row.path.eq_ignore_ascii_case(path));
        self.session.failed_plugin = None;
        if let Some(looks) = self.lost() {
            // Nothing can start now. With the device the route comes back, and edits that
            // wait are applied.
            self.notice(if looks {
                "Plug-in unblocked. It loads when the audio device is back.".into()
            } else {
                format!("Plug-in unblocked. {RECONNECT_OFF}")
            });
        } else if self.session.generation == ticket
            && self.editor.revision == revision
            && !self.busy()
            && self.dialog == Dialog::None
        {
            if self.running() {
                self.update_live();
            } else {
                // A start that waits already does it, and goes on.
                self.start_audio();
            }
        } else {
            self.notice("Plug-in unblocked. Start or update the route to retry it.");
        }
    }
    pub fn refresh_presets(&mut self) {
        let (Some(host), Some(handle)) = (&self.host, self.reply()) else {
            return;
        };
        let dir = host.state.presets_dir.clone();
        runtime::pool().spawn_blocking(move || {
            let result = storage::list(&dir);
            handle.update(move |s, _| {
                if let Some(list) = s.report(result) {
                    s.files.presets =
                        preset_policy::visible(&list, &s.settings.active_preset, s.license.is_pro);
                }
            });
        });
    }
    fn set_active(&mut self, name: Option<String>) {
        self.files.current = name.clone();
        self.settings.preferences.native.resume_needs_preset = name.is_none();
        self.settings.active_preset = name.unwrap_or_default();
        self.persist();
        self.refresh_presets();
    }
    pub(crate) fn install_document(&mut self, graph: Graph, name: Option<String>) {
        self.steady.patch_came();
        self.drop_copy();
        // What is open on the one that goes closes with it. A menu sees to that itself.
        if match self.dialog {
            Dialog::Save | Dialog::Overwrite | Dialog::PartialSave => true,
            Dialog::PartialEdit | Dialog::Pages => true,
            Dialog::Rename => self.renaming_node,
            _ => false,
        } {
            self.cancel_dialog();
        }
        self.first_press = None;
        self.cancel_learn();
        self.session.reviewed_layout = false;
        let late = std::mem::take(&mut self.editor.late);
        self.editor.load(graph);
        self.inspector = false;
        self.session.failed_plugin = None;
        self.params = Parameters::default();
        self.param_index = Default::default();
        self.midi.filter = TextEdit::new("");
        self.midi.monitor.reset();
        self.midi.params.clear();
        self.param_search = TextEdit::new("");
        self.param_page = 0;
        self.sync_graph();
        self.session.hosted = false;
        self.session.unread = false;
        self.session.committed = None;
        self.session.parked.clear();
        if self.session.status == Status::Stopped {
            self.retire_mappings();
        } else {
            // An apply has loaded this document, and its mappings run already.
            self.editor.late = late;
            let mut applied = self.editor.graph.clone();
            self.settle_switches(&mut applied);
        }
        if name.is_some() {
            self.set_active(name);
        } else {
            self.files.current = None;
            // A new, unsaved patch must not change which on-disk preset
            // belongs to a Free install, or resume an earlier patch on login.
            if self.settings.preferences.native.resume_audio {
                self.settings.preferences.native.resume_needs_preset = true;
                self.persist();
            }
        }
    }
    pub(super) fn switch_document(&mut self, graph: Graph, name: Option<String>) {
        if self.busy() || self.session.status == Status::Lost {
            self.fail("Stop the current audio session first.");
            return;
        }
        if self.running() {
            if let (Some(device), Some(caps)) =
                (self.session.device.clone(), self.document_layout())
            {
                if let Some(name) = &name {
                    let plan = self.channel_plan(&graph, &device, &caps, true);
                    if !plan.is_empty() {
                        self.open(Dialog::MatchChannels);
                        self.session.start = Some(StartRequest {
                            device,
                            caps,
                            draft: false,
                            listen: true,
                            revision: self.editor.revision,
                            plan: Some(plan),
                            incoming: Some((name.clone(), graph)),
                        });
                        return;
                    }
                }
                if self.must_read_first() {
                    self.close_windows_first(move |s, edited| {
                        if edited {
                            s.offer_loaded(graph, name, None);
                        } else {
                            s.switch_document(graph, name);
                        }
                    });
                    return;
                }
                let mut graph = graph;
                if name.is_none() {
                    // Its cable would send the dry input out at once, at the levels
                    // that are set for the patch before.
                    graph.connections.clear();
                }
                self.apply_document(device, caps, graph, name);
            }
        } else {
            self.install_document(graph, name);
            if let Some(name) = &self.files.current {
                self.notice(format!("Loaded {name}."));
            } else if self.editor.has_path() {
                self.notice("New patch. Add a plug-in or edit the cable.");
            } else {
                self.notice("New patch. No input is connected to an output.");
            }
        }
    }
    /// The last step before the current document is replaced. Its plug-ins are
    /// read here, once the next one is known to load, so that nothing slow is
    /// left between the check and the switch.
    pub(super) fn replace_with(&mut self, graph: Graph, name: Option<String>, edits: Edits) {
        // Reading a preset takes time. `Edits::Discard` alone says nothing about
        // what was edited since, so only the revisions can answer that here.
        // switch_document explains why a session in transition has to stop.
        if self.discard_agreed() || self.busy() || self.session.status == Status::Lost {
            self.switch_document(graph, name);
        } else if self.editor.dirty {
            self.offer_loaded(graph, name, None);
        } else if edits == Edits::Saved {
            self.switch_document(graph, name);
        } else {
            self.close_plugin_windows();
            self.check_edits(move |s, check| match check {
                Check::Saved => s.switch_document(graph, name),
                Check::Unsaved(problem) => s.offer_loaded(graph, name, problem),
                Check::Stale => {
                    s.notice("The patch changed before it could be replaced. Try again.");
                }
            });
        }
    }
    pub fn request_document(&mut self, name: Option<String>) {
        self.request_next(name, false);
    }
    /// Starts over with one input and one output, and no cable between them.
    pub fn clear_patch(&mut self) {
        self.request_next(None, true);
    }
    fn request_next(&mut self, name: Option<String>, clear: bool) {
        self.steady.asks_nowhere();
        self.session.queued = None;
        if self.files.pending || self.busy() {
            self.notice("Wait for the current operation to finish.");
            return;
        }
        self.files.discarded = None;
        // The answer to a question about unsaved changes goes on from here.
        self.files.clearing = clear;
        if self.editor.dirty {
            self.offer_replace(name, None, None);
        } else {
            self.leave_document(name, Edits::Protect);
        }
    }
    /// The same for a control on screen. When the patch is there, the keyboard is still
    /// on this control.
    pub fn request_document_here(&mut self, name: Option<String>) {
        self.request_document(name);
        self.steady.asks();
    }
    /// Replaces the document without asking about the unsaved changes it has
    /// now. Any that are made before the next one is ready are asked about.
    pub fn replace_document(&mut self, name: Option<String>) {
        if self.dialog != Dialog::Discard {
            // Left over from a save that failed before it could go on.
            self.files.staged = None;
        }
        self.files.discarded = Some((self.editor.revision, self.editor.plugin_revision));
        self.close_plugin_windows();
        self.leave_document(name, Edits::Discard);
    }
    fn leave_document(&mut self, name: Option<String>, edits: Edits) {
        self.dismiss();
        if self.resume_staged(edits) {
            return;
        }
        if let Some(name) = name {
            self.open_preset(name, edits);
        } else {
            let (i, o) = self
                .session
                .caps
                .as_ref()
                .map(|c| (c.input_channel_names.len(), c.output_channel_names.len()))
                .unwrap_or((1, 2));
            let mut blank = Graph::starter(i, o);
            if self.files.clearing {
                blank.connections.clear();
            }
            self.replace_with(blank, None, edits);
        }
    }
    pub fn load_preset(&mut self, name: String) {
        self.open_preset(name, Edits::Protect);
    }
    fn open_preset(&mut self, name: String, edits: Edits) {
        if self.files.pending {
            return;
        }
        let (Some(host), Some(handle)) = (&self.host, self.reply()) else {
            return;
        };
        let dir = host.state.presets_dir.clone();
        let license = host.license.clone();
        let active = self.settings.active_preset.clone();
        let rev = self.editor.revision;
        self.files.pending = true;
        runtime::pool().spawn_blocking(move || {
            let read = || -> Result<Graph, String> {
                let pro = state::has_pro_license(&license);
                let all = storage::list(&dir)?;
                if !preset_policy::can_access(&all, &active, &name, pro) {
                    return Err("This preset needs PatchTray Pro.".into());
                }
                read_patch(&dir, &name, pro)
            };
            let result = read();
            handle.update(move |s, _| {
                // An edit that was reported meanwhile has to count below.
                s.drain_engine_events();
                s.files.pending = false;
                if rev != s.editor.revision {
                    s.fail("The patch changed while loading. Select the preset again.");
                    return;
                }
                let Some(graph) = s.report(result) else {
                    return;
                };
                s.replace_with(graph, Some(name), edits);
            });
        });
    }
}

impl State {
    pub fn save(&mut self) {
        if let Some(name) = self.files.current.clone() {
            self.write_preset(name, Overwrite::OwnVersion, true);
        } else {
            self.open(Dialog::Save);
        }
    }
    pub fn save_and_continue(&mut self) {
        let intent = if self.dialog == Dialog::Quit {
            AfterSave::Quit
        } else {
            AfterSave::Switch(self.after_discard.take())
        };
        // This takes back an earlier choice to discard.
        self.files.discarded = None;
        self.dismiss();
        self.files.after_save = Some(intent);
        self.save();
    }
    pub fn open_offline(&mut self) {
        self.dismiss();
        let Some(name) = self.files.failed_load.take() else {
            return;
        };
        if self.running() || self.session.status == Status::Lost {
            self.files.open_stopped = Some(name);
            self.stop();
        } else {
            self.load_preset(name);
        }
    }
    /// Saves under a name the user chose. `agreed` allows replacing a preset.
    pub fn save_as(&mut self, name: String, agreed: bool) {
        let name = name.trim().to_string();
        if !agreed && self.files.presets.contains(&name) {
            self.files.target = name;
            self.dialog = Dialog::Overwrite;
            return;
        }
        let overwrite = if agreed {
            Overwrite::Agreed
        } else {
            Overwrite::Never
        };
        self.write_preset(name, overwrite, true);
    }
    pub fn save_without_capture(&mut self) {
        // Closing the dialog forgets this. Until then a failed save can be
        // repeated.
        if let Some((name, overwrite)) = self.files.retry.clone() {
            self.write_preset(name, overwrite, false);
        }
    }
    fn write_preset(&mut self, name: String, overwrite: Overwrite, with_capture: bool) {
        // A failed Save and quit must never arm an unrelated later Ctrl+S.
        let (intent, mut switch_held) = self.take_save_intent();
        switch_held |= self.files.held_save.as_ref().is_some_and(|h| h.switch_held);
        let name = name.trim().to_string();
        if let Some(reason) = self.save_refusal() {
            self.fail(reason);
            return;
        }
        if let Err(e) = crate::presets::validate_preset_name(&name) {
            self.fail(e);
            return;
        }
        if let Err(e) = self.flush_commands() {
            self.fail(e);
            return;
        }
        if let Some(reason) = self.plugins_unreadable().filter(|_| with_capture) {
            self.offer_partial_save(name, overwrite, reason);
            return;
        }
        let (Some(host), Some(handle)) = (&self.host, self.reply()) else {
            #[cfg(test)]
            ASKED.set(Some((name, overwrite)));
            self.fail("Preset storage is unavailable in this view.");
            return;
        };
        self.files.after_save = intent;
        if with_capture && matches!(self.files.after_save, Some(AfterSave::Switch(_))) {
            // The save then has the last edit that was made in one of them.
            self.close_plugin_windows();
        }
        let state = host.state.clone();
        let license = host.license.clone();
        let mut graph = self.editor.graph.clone();
        let known = self.editor.saved().clone();
        let write = Write {
            name: name.clone(),
            overwrite,
            with_capture,
            switch_held,
            revision: self.editor.revision,
            plugin_revision: self.editor.plugin_revision,
        };
        let active = self.settings.active_preset.clone();
        // JUCE keeps the graph after closing a device. Its last parameter
        // values remain authoritative until this document is replaced.
        let live = self.session.hosted && with_capture;
        if let Some(d) = self.settings.audio_device.as_ref() {
            let affinity = crate::audio_config::DeviceAffinity {
                backend: d.backend,
                juce_type_name: d.juce_type_name.clone(),
                input_endpoint_id: d.input_endpoint_id.clone(),
                output_endpoint_id: d.output_endpoint_id.clone(),
                container_id: d.container_id.clone(),
                input_endpoint_name: d.input_endpoint_name.clone(),
                output_endpoint_name: d.output_endpoint_name.clone(),
                layout_fingerprint: d.last_layout_fingerprint.clone(),
            };
            graph.set_metadata("device_affinity", serde_json::to_value(affinity).ok());
        }
        self.files.pending = true;
        runtime::pool().spawn_blocking(move||{
            let mut failed_capture=false;
            let mut conflict=None;
            let mut captured=None;
            let result=(||->Result<(),String>{
                let pro=state::has_pro_license(&license);
                if !preset_policy::can_save(&storage::list(&state.presets_dir)?,&active,&name,pro) {
                    return Err("Free includes one preset. Save over your current preset or upgrade for more.".into());
                }
                graph.validate(pro,None)?;
                if live {
                    if let Err(e)=engine::capture(&state,&mut graph){
                        failed_capture=true;
                        return Err(e);
                    }
                    captured=Some(graph.clone());
                }
                library::voice::for_save(&mut graph);
                conflict=conflict::store(&state.presets_dir,&name,&graph,&known,overwrite)?;
                Ok(())
            })();
            let result=result.map(|()|graph);
            handle.update(move|s,_|{
                // They are known now, even if the file was not written.
                if let Some(live)=captured {
                    s.keep_settings(&live,write.plugin_revision);
                }
                match conflict {
                    Some(conflict)=>s.hold_save(write,conflict),
                    None=>s.finish_write(write,failed_capture,result),
                }
            });
        });
    }
    /// What the last save was to write, once.
    #[cfg(test)]
    pub(crate) fn asked_to_write() -> Option<(String, Overwrite)> {
        ASKED.take()
    }
    /// What follows once the file of a save is there, for tests without any storage.
    #[cfg(test)]
    pub(crate) fn written(&mut self, name: &str) {
        let write = Write {
            name: name.into(),
            overwrite: Overwrite::OwnVersion,
            with_capture: true,
            switch_held: false,
            revision: self.editor.revision,
            plugin_revision: self.editor.plugin_revision,
        };
        self.finish_write(write, false, Ok(self.editor.graph.clone()));
    }
    fn finish_write(&mut self, write: Write, failed_capture: bool, result: Result<Graph, String>) {
        self.files.pending = false;
        let intent = self.files.after_save.take();
        let name = write.name;
        if failed_capture {
            self.offer_partial_save(name, write.overwrite, engine::NO_SETTINGS);
            return;
        }
        let Some(graph) = self.report(result) else {
            return;
        };
        self.editor
            .mark_saved(graph, write.revision, write.plugin_revision);
        self.drop_copy();
        if !write.with_capture {
            self.editor.touch_plugin();
        }
        self.set_active(Some(name.clone()));
        self.guide_saved();
        if matches!(
            self.dialog,
            Dialog::Save | Dialog::Overwrite | Dialog::PartialSave
        ) {
            self.dismiss();
        }
        if !write.with_capture {
            self.notice(format!(
                "Saved {name} with the last known plug-in settings."
            ));
        } else if self.editor.dirty {
            self.notice(format!(
                "Saved {name}. More recent edits are still unsaved."
            ));
        } else if write.switch_held {
            self.notice(format!(
                "Saved {name}. Stop audio before opening another preset."
            ));
        } else {
            self.notice(format!("Saved {name}."));
            match intent {
                Some(AfterSave::Quit) => {
                    if let Some(sh) = &self.shell {
                        sh.exit();
                    }
                }
                Some(AfterSave::Switch(next)) => self.leave_document(next, Edits::Saved),
                None => {}
            }
        }
    }
    pub fn rename_or_delete(&mut self, rename: bool) {
        if self.files.pending {
            return;
        }
        let (Some(host), Some(handle)) = (&self.host, self.reply()) else {
            return;
        };
        let dir = host.state.presets_dir.clone();
        let license = host.license.clone();
        let active = self.settings.active_preset.clone();
        let name = self.files.target.clone();
        let next = self.files.name.text.trim().to_owned();
        self.files.pending = true;
        runtime::pool().spawn_blocking(move || {
            let result = (|| -> Result<(), String> {
                if !preset_policy::can_access(
                    &storage::list(&dir)?,
                    &active,
                    &name,
                    state::has_pro_license(&license),
                ) {
                    return Err("This preset needs PatchTray Pro.".into());
                }
                if rename {
                    storage::rename(&dir, &name, &next)
                } else {
                    storage::delete(&dir, &name)
                }
            })();
            handle.update(move |s, _| {
                s.files.pending = false;
                if s.report(result).is_none() {
                    return;
                }
                if s.files.current.as_ref() == Some(&name) {
                    s.files.current = rename.then_some(next.clone());
                    if !rename {
                        s.editor.lose_file();
                    }
                }
                if s.settings.active_preset == name {
                    s.settings.active_preset = if rename { next } else { String::new() };
                    if !rename {
                        s.settings.preferences.native.resume_needs_preset = true;
                    }
                    s.persist();
                }
                s.refresh_presets();
                s.dismiss();
                s.notice(if rename {
                    "Preset renamed."
                } else {
                    "Preset deleted. The patch is still on the canvas."
                });
            });
        });
    }
}
