use super::*;
use crate::{
    audio_config::DeviceBinding,
    editor::{switch, LateSwitch},
    mapping::Action,
    shortcuts::{self, Command},
};
use std::collections::HashMap;
pub const PAGE: usize = 10;

impl State {
    /// Snapshot the current instance before it can be removed or copied.
    /// A late snapshot must never drive an action on a different selection.
    pub(super) fn capture_then(&mut self, then: impl FnOnce(&mut State) + Send + 'static) {
        if !self.session.hosted
            || !self
                .editor
                .graph
                .nodes
                .iter()
                .any(|n| n.kind == Kind::Plugin)
        {
            then(self);
            return;
        }
        if self.busy() || self.files.pending {
            self.notice("Wait for the current plug-in operation to finish.");
            return;
        }
        if let Err(e) = self.flush_commands() {
            self.fail(e);
            return;
        }
        let (Some(host), Some(handle)) = (&self.host, self.handle.clone()) else {
            return;
        };
        let state = host.state.clone();
        let mut g = self.editor.graph.clone();
        let rev = self.editor.revision;
        let generation = self.session.generation;
        let selection = self.editor.selected.clone();
        let cable = self.editor.cable.clone();
        self.session.capturing = true;
        runtime::pool().spawn_blocking(move || {
            let result = engine::capture(&state, &mut g);
            handle.update(move |s, _| {
                s.session.capturing = false;
                if s.session.generation != generation || s.closing {
                    return;
                }
                if s.editor.revision != rev
                    || selection != s.editor.selected
                    || cable != s.editor.cable
                {
                    s.notice("The selection changed. Try the edit again.");
                    return;
                }
                if let Err(e) = result {
                    s.fail(format!(
                        "The plug-in settings could not be captured. {} The patch has not changed.",
                        graph::error_message(&e)
                    ));
                    return;
                }
                // Keep runtime changes (mute or bypass) received in the meantime.
                s.editor.graph.inherit_plugin_states(&g);
                then(s);
            });
        });
    }
    /// Validation and history have a single commit point even for paste and wire insertion.
    fn change<T>(&mut self, edit: impl FnOnce(&mut Graph) -> Result<T, String>) -> Option<T> {
        let mut g = self.editor.graph.clone();
        let outcome = self.report(edit(&mut g))?;
        self.report(g.validate(
            self.license.is_pro,
            self.session.caps.as_ref().filter(|_| self.running()),
        ))?;
        self.editor.commit(g, true);
        self.update_live();
        Some(outcome)
    }
    pub fn select(&mut self, id: &str, add: bool) {
        if let Some(from) = self.editor.patching.clone() {
            if from != id {
                self.connect(&from, id);
                return;
            }
            self.editor.patching = None;
        }
        if self.editor.current().is_none_or(|n| n.id != id) {
            self.param_search = TextEdit::new("");
            self.param_page = 0;
        }
        self.editor.select(id, add);
        self.inspector = !self.editor.selected.is_empty();
        self.editor.reveal_selection();
        self.refresh_visible_params();
    }
    pub fn wire(&mut self, id: &str) {
        if let Some(from) = self.editor.patching.take() {
            self.editor.cursor = None;
            if from != id {
                self.connect(&from, id);
            } else {
                self.notice("Connection cancelled.");
            }
            return;
        }
        let Some(n) = self.editor.graph.node(id) else {
            return;
        };
        if n.kind == Kind::Output {
            self.fail("Begin the cable at an input or plug-in.");
            return;
        }
        self.editor.select(id, false);
        self.editor.patching = Some(id.into());
        self.inspector = false;
        self.panel(Panel::Routing);
        let first = self
            .editor
            .graph
            .nodes
            .iter()
            .position(|n| self.editor.graph.candidate(id, &n.id).is_ok());
        self.focus_route = Some(match first {
            Some(i) => format!("route-{i}"),
            None => "cancel-wire".into(),
        });
        self.notice(if first.is_some() {
            "Choose a destination, or press Escape to cancel."
        } else {
            "No available destination. Cancel to add a plug-in or disconnect an existing cable."
        });
    }
    pub fn connect(&mut self, from: &str, to: &str) {
        self.editor.patching = None;
        self.editor.cursor = None;
        if self.change(|g| g.connect(from, to)).is_some() {
            self.select_wire(from, to);
            if !self.running() {
                self.notice("Cable connected. Check the channel map in the inspector.");
            }
        }
    }
    pub fn select_wire(&mut self, from: &str, to: &str) {
        self.editor.select_cable(from.into(), to.into());
        self.inspector = true;
    }
    pub fn channel_map(&mut self, from: &str, to: &str, pairs: &[(u32, u32)]) {
        if self
            .change(|g| g.set_channel_pairs(from, to, pairs))
            .is_some()
        {
            self.select_wire(from, to);
        }
    }
    pub fn midi_filter(&mut self, from: &str, to: &str, channels: &[u8]) {
        if self
            .change(|g| g.set_midi_channels(from, to, channels))
            .is_some()
        {
            self.select_wire(from, to);
        }
    }
    pub fn unpatch(&mut self, from: &str, to: &str) {
        self.select_wire(from, to);
        self.remove();
    }
    pub fn remove(&mut self) {
        if self.editor.selected.iter().any(|id| {
            self.editor
                .graph
                .node(id)
                .is_some_and(|n| n.kind == Kind::Plugin)
        }) {
            self.capture_then(Self::remove_captured);
        } else {
            self.remove_captured();
        }
    }
    fn remove_captured(&mut self) {
        match self.editor.remove_selection() {
            Ok(()) => {
                self.inspector = false;
                self.update_live();
            }
            Err(e) => self.fail(e),
        }
    }
    pub fn add_midi(&mut self, identifier: &str, name: &str) {
        if let Some(id) = self.change(|g| g.add_midi(identifier, name)) {
            self.editor.fit();
            self.select(&id, false);
        }
    }
    pub fn insert(&mut self, path: &str, name: &str, inline: bool) {
        let cable = self.editor.cable.clone().filter(|_| inline);
        self.add_effect(path, name, inline, None, cable);
    }
    pub fn drop_effect(
        &mut self,
        plugin: &Plugin,
        point: Option<(f32, f32)>,
        cable: Option<(String, String)>,
    ) {
        // An in-progress scan may have reordered or removed the source row.
        if !self.files.plugins.contains(plugin)
            || self.dialog != Dialog::None
            || self.session.replacing
        {
            return;
        }
        self.add_effect(&plugin.path, &plugin.name, false, point, cable);
    }
    fn add_effect(
        &mut self,
        path: &str,
        name: &str,
        inline: bool,
        point: Option<(f32, f32)>,
        cable: Option<(String, String)>,
    ) {
        if self
            .files
            .quarantine
            .iter()
            .any(|p| p.path.eq_ignore_ascii_case(path))
        {
            self.fail("This plug-in is blocked. Review it in the blocked list.");
            return;
        }
        let anchor = self
            .editor
            .current()
            .filter(|n| n.kind != Kind::Midi)
            .map(|n| n.id.clone());
        let camera = self.editor.resolved();
        if let Some(id) = self.change(|g| {
            if let Some((from, to)) = &cable {
                g.insert_on_cable(path, name, from, to)
            } else if inline {
                g.insert_plugin(path, name, anchor.as_deref())
            } else {
                let id = g.add_plugin(path, name)?;
                if let Some((x, y)) = point {
                    g.place_plugin(
                        &id,
                        (x - camera.x) / camera.zoom,
                        (y - camera.y) / camera.zoom,
                    );
                }
                Ok(id)
            }
        }) {
            self.editor.clear_selection();
            if point.is_some() {
                self.editor.camera = camera;
            } else {
                self.editor.fit();
            }
            self.select(&id, false);
            if point.is_some() && !self.error {
                self.notice("Plug-in placed. Connect it to a source and an output.");
            } else if !self.running() && !self.error {
                self.notice("Plug-in added. Start audio to load its controls.");
            }
        }
    }
    pub fn add_port(&mut self, input: bool) {
        let kind = if input { Kind::Input } else { Kind::Output };
        let limit = self
            .session
            .caps
            .as_ref()
            .map(|c| {
                if input {
                    c.input_channel_names.len()
                } else {
                    c.output_channel_names.len()
                }
            })
            .unwrap_or(64);
        let used: Vec<_> = self
            .editor
            .graph
            .nodes
            .iter()
            .filter(|n| n.kind == kind)
            .filter_map(|n| n.binding.as_ref())
            .flat_map(|b| b.channels.iter())
            .copied()
            .collect();
        let Some(channel) = (0..limit as u32).find(|i| !used.contains(i)) else {
            self.fail("All channels are in use. Choose a different channel or device.");
            return;
        };
        if let Some(id) = self.change(|g| g.add_io(input, DeviceBinding::mono(channel))) {
            self.editor.fit();
            self.select(&id, false);
        }
    }
    pub fn bind(&mut self, id: &str, channel: u32, stereo: bool) {
        let binding = if stereo {
            DeviceBinding::stereo([channel, channel + 1])
        } else {
            DeviceBinding::mono(channel)
        };
        self.change(|g| g.set_binding(id, binding));
    }
    pub fn history(&mut self, redo: bool) {
        if self.editor.history_removes_plugin(redo) {
            self.capture_then(move |s| s.history_captured(redo));
        } else {
            self.history_captured(redo);
        }
    }
    fn history_captured(&mut self, redo: bool) {
        let mappings = self.editor.graph.metadata("midi_control_bindings").cloned();
        if self.editor.history(redo) {
            if self.running()
                && self.session.caps.as_ref().is_some_and(|caps| {
                    self.editor
                        .graph
                        .validate(self.license.is_pro, Some(caps))
                        .is_err()
                })
            {
                self.editor.history(!redo);
                self.fail("This edit doesn't fit the active devices. Stop audio to change the patch offline.");
                return;
            }
            self.update_live();
        } else if self.editor.graph.metadata("midi_control_bindings") != mappings.as_ref() {
            self.publish_mappings();
        }
        self.inspector = self.editor.current().is_some();
    }
    pub fn arrange(&mut self) {
        let mut g = self.editor.graph.clone();
        g.auto_layout();
        self.editor.commit(g, false);
        self.editor.fit();
    }
    fn nudge(&mut self, x: f32, y: f32) {
        if self.editor.selected.is_empty() {
            return;
        }
        self.editor.camera = self.editor.resolved();
        let mut g = self.editor.graph.clone();
        for id in &self.editor.selected {
            if let Some(node) = g.node_mut(id) {
                node.x += x;
                node.y += y;
            }
        }
        self.editor.commit(g, false);
        self.editor.reveal_selection();
    }
    pub fn rename_node(&mut self) {
        let Some(n) = self.editor.current() else {
            return;
        };
        self.renaming_node = true;
        self.files.name = TextEdit::new(n.name.clone());
        self.open(Dialog::Rename);
    }
    pub fn finish_rename(&mut self) {
        if !self.renaming_node {
            self.rename_or_delete(true);
            return;
        }
        let name = self.files.name.text.trim().to_owned();
        if name.is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
            self.fail("Choose a short name without line breaks.");
            return;
        }
        let mut graph = self.editor.graph.clone();
        if let Some(n) = self
            .editor
            .selected
            .last()
            .and_then(|id| graph.node_mut(id))
        {
            n.name = name;
        }
        self.editor.commit(graph, false);
        self.dismiss();
    }
    pub fn runtime_toggle(&mut self, id: &str, bypass: bool) {
        let mut graph = self.editor.graph.clone();
        let Some(n) = graph.node_mut(id).filter(|n| n.kind == Kind::Plugin) else {
            self.fail("Select a plug-in first.");
            return;
        };
        let action = if bypass { Action::Bypass } else { Action::Mute };
        let value = !*switch(n, action);
        *switch(n, action) = value;
        if self.running() && !self.session.pending && !self.session.changed {
            let result = self.send_switch(id, action, value);
            if self.report(result).is_none() {
                return;
            }
            if let Some(node) = self.session.committed.as_mut().and_then(|g| g.node_mut(id)) {
                node.bypassed = n.bypassed;
                node.muted = n.muted;
            }
        }
        self.editor.commit(graph, true);
        if self.session.pending || self.session.status == Status::Lost {
            self.session.changed = true;
        }
    }
    /// Switches the running engine without applying the route again.
    fn send_switch(&mut self, id: &str, action: Action, value: bool) -> Result<(), String> {
        let Some(host) = &self.host else {
            return Ok(());
        };
        let name = match action {
            Action::Bypass => "bypass",
            Action::Mute => "mute",
        };
        let number = crate::midi_control::request_node_runtime_control(
            id.to_owned(),
            name.into(),
            value,
            &host.state,
        )?;
        self.editor.requested(id, action, number);
        Ok(())
    }
    /// Follows the bypass and mute switches that controllers made. The engine
    /// reports the UI's own too, which the board has had since they were sent.
    /// Returns whether the board changed.
    pub(super) fn follow_switches(&mut self, message: &str) -> bool {
        let Ok(event) = serde_json::from_str::<Value>(message) else {
            return false;
        };
        let updates = match event["updates"].as_array() {
            Some(updates) => updates.as_slice(),
            None => std::slice::from_ref(&event),
        };
        let mut changed = false;
        for update in updates {
            let action = match update["action"].as_str() {
                Some("bypass") => Action::Bypass,
                Some("mute") => Action::Mute,
                _ => continue,
            };
            let (Some(id), Some(value)) = (update["node_id"].as_str(), update["value"].as_bool())
            else {
                continue;
            };
            let handled = update["after_request"].as_u64();
            if update["origin"] == "ui" || self.editor.overtaken(id, action, handled) {
                continue;
            }
            let moved = self.editor.follow_switch(id, action, value);
            changed |= moved;
            if !self.session.pending {
                continue;
            }
            // The graph being applied was copied before this switch. Unless
            // `settle_switches` finds that the engine kept it, apply again. A
            // replacement graph is not the board's.
            let reapply = moved && !self.session.replacing;
            let alone = reapply && !self.session.changed;
            self.session.changed |= reapply;
            // The engine keeps switches together with the loaded plug-ins.
            let kept = self.session.hosted && update["during_apply"] == true;
            self.editor.late.add(
                self.session.generation,
                LateSwitch {
                    id: id.to_owned(),
                    action,
                    value,
                    kept,
                },
                alone.then_some(self.editor.revision),
            );
        }
        changed
    }
    /// Brings `applied` up to date with the switches controllers made while
    /// the engine was taking it. Call this once the engine runs it, before it
    /// becomes the live graph or the board, and only if it came from the open
    /// document: another document starts as it was saved.
    pub(super) fn settle_switches(&mut self, applied: &mut Graph) {
        let (late, alone) = self.editor.take_late(self.session.generation);
        let mut settled = true;
        for late in late {
            let id = late.id.as_str();
            let Some(node) = applied.node_mut(id).filter(|n| n.kind == Kind::Plugin) else {
                continue;
            };
            // The switch may have been made on the plug-in this one replaced.
            let live = self.session.committed.as_ref().and_then(|g| g.node(id));
            if live.is_some_and(|old| old.path != node.path) {
                settled = false;
                continue;
            }
            let current = switch(node, late.action);
            if *current == late.value {
                continue;
            }
            if !late.kept {
                // Made just before the engine accepted the graph, which has
                // therefore undone it. The board may have moved on since.
                let board = self.editor.graph.node_mut(id);
                if board.is_none_or(|n| *switch(n, late.action) != late.value) {
                    continue;
                }
                settled &= self.send_switch(id, late.action, late.value).is_ok();
            }
            *current = late.value;
        }
        if !settled {
            self.session.changed = true;
        } else if alone {
            self.session.changed = false;
        }
    }
    /// PatchTray Voice has no window of its own. Its controls are in the
    /// inspector, so every way to open an editor leads there instead.
    pub fn controls_in_inspector(&self, id: &str) -> bool {
        self.editor.graph.node(id).is_some_and(|n| {
            n.kind == Kind::Plugin
                && library::voice::is_included(&Plugin {
                    name: String::new(),
                    path: n.path.clone(),
                    vendor: None,
                })
        })
    }
    fn show_controls(&mut self, id: &str) {
        if self.editor.current().is_none_or(|n| n.id != id) {
            // Selecting a node while a cable is in hand would connect it.
            if self.editor.patching.is_some() {
                return;
            }
            self.select(id, false);
        }
        self.inspector = true;
        self.refresh_visible_params();
        let Some(n) = self.editor.graph.node(id) else {
            return;
        };
        let failed = self.blocked(&n.path).is_some() || self.fault(n).is_some();
        let running = self.running();
        let first = self
            .param_ids(id)
            .iter()
            .skip(self.param_page * PAGE)
            .take(PAGE)
            .copied()
            .find(|key| self.params.param(id, *key).is_some_and(|p| !p.read_only()));
        let (key, reveal) = match first {
            Some(key) if running => (format!("value-{key}"), format!("parameter-{key}")),
            _ if running && !self.param_search.text.is_empty() => {
                ("field-params".into(), "field-params".into())
            }
            _ => {
                // Do not focus "start audio". A second Enter would press it.
                self.notice(if failed {
                    "The inspector shows why this effect is not running."
                } else if running {
                    "The controls are not ready yet. The inspector shows them when they load."
                } else {
                    "The inspector shows this effect's controls once audio is running."
                });
                ("open-editor".into(), "open-editor".into())
            }
        };
        // Like a window that opens, this takes the keyboard. Callers include
        // shortcuts and menus, so ask here instead of in each of them.
        if let Some(handle) = &self.handle {
            handle.update(move |_, tx| {
                tx.focus_when_shown(key, true);
                tx.scroll_into_view(reveal);
            });
        }
    }
    pub fn plugin_window(&mut self, id: &str, reload: bool) {
        if !reload && self.controls_in_inspector(id) {
            self.show_controls(id);
            return;
        }
        if self.session.changed {
            self.fail("Apply or restore the live patch to use its editors.");
            return;
        }
        if !self.running() || self.busy() {
            self.fail("Start audio to load the plug-in first.");
            return;
        }
        let Some(n) = self
            .editor
            .graph
            .node(id)
            .filter(|n| n.kind == Kind::Plugin)
        else {
            return;
        };
        let (Some(host), Some(handle)) = (&self.host, self.handle.clone()) else {
            return;
        };
        let state = host.state.clone();
        let id = n.id.clone();
        let name = n.name.clone();
        if reload && self.dropped_out(n) {
            // Failing again must not look as if nothing had happened.
            self.notice(format!("Reloading “{name}”…"));
        }
        runtime::pool().spawn(async move {
            let result = if reload {
                controls::reload_plugin(id, &state).await
            } else {
                controls::open_plugin_editor(id, name, &state).await
            };
            if let Err(e) = result {
                handle.update(move |s, _| s.fail(e));
            }
        });
    }
    pub fn adjust(&mut self, id: &str, param: u32, value: f64) {
        if self.running()
            && !self.busy()
            && !self.session.changed
            && self.params.set(id, param, value.clamp(0., 1.))
        {
            self.editor.touch_plugin();
        }
    }
    pub fn param_ids(&self, id: &str) -> Arc<[u32]> {
        self.param_index.get(
            id,
            &self.param_search.text,
            (self.editor.revision, self.params.revision(id)),
            |query| {
                let mut ids = Vec::new();
                if query.is_empty() {
                    if let Some(node) = self.editor.graph.node(id) {
                        for key in crate::pages::visible(node, &self.params) {
                            if self.params.param(id, key).is_some() && !ids.contains(&key) {
                                ids.push(key);
                            }
                        }
                    }
                    // featured() is a stable ranking of *all* eligible controls.
                    // Only the six pinned slots can duplicate this list.
                    let pinned = ids.len();
                    for &key in self.params.featured(id) {
                        if !ids[..pinned].contains(&key) {
                            ids.push(key);
                        }
                    }
                    return ids;
                }
                for p in self.params.for_node(id) {
                    if p.eligible()
                        && (p.name.to_lowercase().contains(query)
                            || p.group.to_lowercase().contains(query))
                    {
                        ids.push(p.id);
                    }
                }
                ids
            },
        )
    }
    pub fn page(&mut self, delta: isize) {
        self.param_page = self.param_page.saturating_add_signed(delta);
        self.refresh_visible_params();
    }
    pub fn refresh_visible_params(&mut self) {
        let Some(n) = self.editor.current().filter(|n| n.kind == Kind::Plugin) else {
            return;
        };
        let ids = self.param_ids(&n.id);
        self.param_page = self.param_page.min(ids.len().saturating_sub(1) / PAGE);
        let start = self.param_page * PAGE;
        if self
            .params
            .for_node(&n.id)
            .iter()
            .map(|p| p.id)
            .eq(ids.iter().copied())
        {
            self.params.show_range(&n.id, start..start + PAGE);
        } else {
            self.params
                .show(&n.id, &ids[start..ids.len().min(start + PAGE)]);
        }
    }
}

impl State {
    fn copy(&mut self) -> bool {
        let mut g = self.editor.graph.clone();
        g.nodes
            .retain(|n| self.editor.selected.contains(&n.id) && n.kind == Kind::Plugin);
        if g.nodes.is_empty() {
            self.notice("Select a plug-in to copy.");
            return false;
        }
        g.connections.retain(|c| {
            g.nodes.iter().any(|n| n.id == c.source) && g.nodes.iter().any(|n| n.id == c.target)
        });
        self.notice(format!("Copied {} plug-in(s).", g.nodes.len()));
        self.clipboard = Some(g);
        true
    }
    fn paste(&mut self) {
        let Some(clip) = self.clipboard.clone() else {
            self.notice("Copy a plug-in first.");
            return;
        };
        let result = self.change(|g| {
            let mut ids = HashMap::new();
            let mut added = Vec::new();
            for node in &clip.nodes {
                let id = g.add_plugin(&node.path, &node.name)?;
                let pasted = g.node_mut(&id).unwrap();
                *pasted = node.clone();
                pasted.id = id.clone();
                pasted.x += 36.;
                pasted.y += graph::ROW_SPACING;
                ids.insert(&node.id, id.clone());
                added.push(id);
            }
            for c in &clip.connections {
                let (a, b) = (&ids[&c.source], &ids[&c.target]);
                g.connect(a, b)?;
                g.set_channel_pairs(a, b, &clip.channel_pairs(c))?;
            }
            Ok(added)
        });
        if let Some(ids) = result {
            self.editor.selected = ids;
            self.inspector = true;
            self.editor.fit();
        }
    }
    pub fn command(&mut self, command: Command) {
        use Command::*;
        let id = self.editor.current().map(|n| n.id.clone());
        match command {
            Save => self.save(),
            SaveAs => self.open(Dialog::Save),
            Open => {
                self.inspector = false;
                self.panel(Panel::Presets);
            }
            New | ClearGraph => self.request_document(None),
            Undo | Redo => self.history(command == Redo),
            Copy => self.capture_then(|s| {
                s.copy();
            }),
            Cut => self.capture_then(|s| {
                if s.copy() {
                    s.editor.selected.retain(|id| {
                        s.editor
                            .graph
                            .node(id)
                            .is_some_and(|n| n.kind == Kind::Plugin)
                    });
                    s.remove_captured();
                }
            }),
            Paste => self.paste(),
            Duplicate => self.capture_then(|s| {
                let previous = s.clipboard.take();
                if s.copy() {
                    s.paste();
                }
                s.clipboard = previous;
            }),
            Delete => self.remove(),
            SelectAll => {
                self.editor.clear_selection();
                self.editor.selected = self
                    .editor
                    .graph
                    .nodes
                    .iter()
                    .map(|n| n.id.clone())
                    .collect();
            }
            Insert | FindPlugin => {
                self.inspector = false;
                self.panel(Panel::Library);
            }
            Input | Output => self.add_port(command == Input),
            Midi => {
                self.inspector = false;
                self.mapping_panel();
            }
            Connect => {
                if let Some(id) = id {
                    self.wire(&id);
                } else {
                    self.inspector = false;
                    self.panel(Panel::Routing);
                    self.notice("Choose a source node to start a cable.");
                }
            }
            Bypass | Mute => {
                if let Some(id) = id {
                    self.runtime_toggle(&id, command == Bypass);
                }
            }
            Editor => {
                if let Some(id) = id {
                    self.plugin_window(&id, false);
                }
            }
            Rename => self.rename_node(),
            ConfigureParameters => self.open_pages(),
            PreviousParameterPage => self.change_plugin_page(-1),
            NextParameterPage => self.change_plugin_page(1),
            NudgeLeft => self.nudge(-12., 0.),
            NudgeRight => self.nudge(12., 0.),
            NudgeUp => self.nudge(0., -12.),
            NudgeDown => self.nudge(0., 12.),
            Fit => self.editor.fit(),
            ResetZoom => self.editor.zoom(1. / self.editor.resolved().zoom),
            ZoomIn => self.editor.zoom(1.18),
            ZoomOut => self.editor.zoom(1. / 1.18),
            AutoLayout => self.arrange(),
            Minimap => self.appearance(self.contrast, !self.minimap),
            Theme => self.appearance(!self.contrast, self.minimap),
            ToggleAudio => self.toggle_audio(),
            Panic => self.panic_midi(),
            Devices => self.open(Dialog::Devices),
            Settings => self.open(Dialog::Preferences),
            Help => self.open(Dialog::Help),
        }
    }
    /// Tabbing onto another card must not leave edits aimed at a previous card.
    /// Moving focus alone never changes the graph, opens panels, or joins a cable.
    fn target_for_key(&mut self, cmd: Command, key: &str) -> bool {
        if let Some(id) = key.strip_prefix("node-") {
            if self.editor.graph.node(id).is_none() || self.editor.patching.is_some() {
                return false;
            }
            let multi = matches!(
                cmd,
                Command::Delete
                    | Command::Copy
                    | Command::Cut
                    | Command::Duplicate
                    | Command::NudgeLeft
                    | Command::NudgeRight
                    | Command::NudgeUp
                    | Command::NudgeDown
            );
            if self.editor.current().is_none_or(|node| node.id != id)
                && !(multi && self.editor.selected.iter().any(|item| item == id))
            {
                self.select(id, false);
            }
            return true;
        }
        if let Some(index) = key
            .strip_prefix("wire-")
            .and_then(|i| i.parse::<usize>().ok())
        {
            if cmd != Command::Delete || self.editor.patching.is_some() {
                return false;
            }
            let Some(link) = self.editor.graph.connections.get(index) else {
                return false;
            };
            self.editor
                .select_cable(link.source.clone(), link.target.clone());
            return true;
        }
        false
    }
    pub fn key_down(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if self.opening.is_some() {
            return false;
        }
        if self.session.replacing {
            // The underlying route can still be audible. Only the explicit
            // "cancel and stop audio" action may interrupt replacement.
            return event.key == Key::Escape;
        }
        if event.key == Key::Escape {
            if self.dialog != Dialog::None {
                self.cancel_dialog();
            } else if self.editor.patching.is_some() {
                self.editor.patching = None;
                self.editor.cursor = None;
                self.notice("Connection cancelled.");
            } else {
                self.editor.clear_selection();
                self.inspector = false;
            }
            return true;
        }
        let Some(cmd) = shortcuts::resolve_at(&self.settings, event, tx.physical_key()) else {
            return false;
        };
        if self.dialog != Dialog::None && !matches!(cmd, Command::Panic) {
            return false;
        }
        if tx.focused().is_some_and(|k| k.starts_with("field-"))
            && matches!(
                cmd,
                Command::Copy
                    | Command::Cut
                    | Command::Paste
                    | Command::Undo
                    | Command::Redo
                    | Command::Delete
                    | Command::SelectAll
                    | Command::NudgeLeft
                    | Command::NudgeRight
                    | Command::NudgeUp
                    | Command::NudgeDown
            )
        {
            return false;
        }
        if !cmd.repeats() && tx.key_repeat() {
            return true;
        }
        if let Some(key) = tx.focused() {
            if cmd.needs_canvas_focus() {
                if !tx.focus_within("board") || !self.target_for_key(cmd, key) {
                    return false;
                }
            } else if tx.focus_within("board")
                && matches!(
                    cmd,
                    Command::Copy
                        | Command::Cut
                        | Command::Duplicate
                        | Command::Bypass
                        | Command::Mute
                        | Command::Editor
                        | Command::Connect
                        | Command::ConfigureParameters
                )
                && !self.target_for_key(cmd, key)
            {
                return false;
            }
        }
        self.command(cmd);
        if matches!(cmd, Command::Insert | Command::FindPlugin) {
            tx.focus_when_shown("field-plugins", true);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Event;
    use serde_json::json;

    fn live() -> (State, String) {
        let mut s = State::default();
        let mut graph = Graph::starter(1, 2);
        let id = graph.insert_plugin("D:/fx.vst3", "Gain", None).unwrap();
        s.editor.load(graph.clone());
        s.session.committed = Some(graph);
        s.session.status = Status::Live;
        s.session.running = true;
        (s, id)
    }
    fn report(s: &mut State, update: Value) -> bool {
        let updates = json!({ "updates": [update] });
        s.ingest(Event {
            channel: "midi-runtime-control",
            data: json!({"kind":28,"code":0,"message":updates.to_string()}),
        })
    }
    /// A switch as an engine reports it that does not say who made it.
    fn controller(s: &mut State, id: &str, action: &str, value: bool) -> bool {
        report(s, json!({"node_id":id,"action":action,"value":value}))
    }
    fn mute(id: &str, value: bool, origin: &str, after: u64, during: bool) -> Value {
        json!({"node_id":id,"action":"mute","value":value,"origin":origin,
            "after_request":after,"during_apply":during})
    }
    /// The board as it is now, on its way to the engine.
    fn applying(s: &mut State) -> Graph {
        s.session.generation += 1;
        s.session.hosted = true;
        s.session.pending = true;
        s.session.changed = false;
        s.editor.graph.clone()
    }
    fn muted(graph: &Graph, id: &str) -> bool {
        graph.node(id).unwrap().muted
    }
    fn agree(s: &State, id: &str, muted: bool) {
        assert_eq!(s.editor.graph.node(id).unwrap().muted, muted);
        let live = s.session.committed.as_ref().unwrap();
        assert_eq!(live.node(id).unwrap().muted, muted);
    }

    #[test]
    fn undoing_a_rename_keeps_the_board_and_engine_in_agreement() {
        let (mut s, id) = live();
        let mut graph = s.editor.graph.clone();
        graph.node_mut(&id).unwrap().name = "Lead".into();
        s.editor.commit(graph, false);
        assert!(controller(&mut s, &id, "mute", true));
        assert!(s.editor.dirty && !s.session.changed);
        for redo in [false, true] {
            s.history(redo);
            agree(&s, &id, true);
        }
    }
    #[test]
    fn a_controller_switch_during_an_apply_is_applied_again() {
        for action in ["mute", "bypass"] {
            for (pending, replacing) in [(true, false), (true, true), (false, false)] {
                let (mut s, id) = live();
                s.session.pending = pending;
                s.session.replacing = replacing;
                assert!(controller(&mut s, &id, action, true));
                let node = s.editor.graph.node(&id).unwrap();
                assert_eq!(node.muted, action == "mute");
                assert_eq!(node.bypassed, action == "bypass");
                assert_eq!(s.session.changed, pending && !replacing);
            }
        }
        let (mut s, id) = live();
        s.session.pending = true;
        assert!(!controller(&mut s, &id, "mute", false));
        assert!(!controller(&mut s, "gone", "mute", true));
        assert!(!s.session.changed);
    }
    #[test]
    fn the_live_graph_follows_a_controller_the_board_already_agrees_with() {
        let (mut s, id) = live();
        s.session.changed = true; // the last apply failed
        s.runtime_toggle(&id, false);
        let live = s.session.committed.as_ref().unwrap();
        assert!(!live.node(&id).unwrap().muted);
        assert!(!controller(&mut s, &id, "mute", true));
        agree(&s, &id, true);
    }
    #[test]
    fn a_ui_toggle_and_its_echo_are_one_undo() {
        let (mut s, id) = live();
        s.runtime_toggle(&id, false);
        s.editor.requested(&id, Action::Mute, 1);
        assert!(!report(&mut s, mute(&id, true, "ui", 1, false)));
        agree(&s, &id, true);
        s.history(false);
        assert!(!muted(&s.editor.graph, &id) && !s.editor.can_undo());

        // An undo overtakes the echo while its own graph is being applied.
        s.history(true);
        s.editor.requested(&id, Action::Mute, 2);
        s.history(false);
        applying(&mut s);
        assert!(!report(&mut s, mute(&id, true, "ui", 2, false)));
        assert!(!muted(&s.editor.graph, &id) && !s.session.changed);
    }
    #[test]
    fn rapid_opposite_toggles_ignore_older_reports_but_not_a_later_controller() {
        let (mut s, id) = live();
        for number in 1..=3 {
            s.runtime_toggle(&id, false);
            s.editor.requested(&id, Action::Mute, number);
        }
        // The controller unmuted between the first two toggles.
        for (value, origin, after) in [
            (true, "ui", 1),
            (false, "midi", 1),
            (false, "ui", 2),
            (true, "ui", 3),
        ] {
            assert!(!report(&mut s, mute(&id, value, origin, after, false)));
            assert!(muted(&s.editor.graph, &id));
        }
        agree(&s, &id, true);
        // The same value as an echo due at any moment, but made after it.
        assert!(report(&mut s, mute(&id, false, "midi", 3, false)));
        agree(&s, &id, false);
    }
    #[test]
    fn a_switch_during_an_apply_settles_without_another() {
        // Kept by the engine, or undone by the graph and sent once more.
        for kept in [true, false] {
            let (mut s, id) = live();
            let mut applied = applying(&mut s);
            assert!(!report(&mut s, mute(&id, false, "midi", 0, false)));
            assert!(report(&mut s, mute(&id, true, "midi", 0, kept)));
            assert!(s.session.changed);
            s.settle_switches(&mut applied);
            assert!(muted(&applied, &id) && !s.session.changed);

            // Nothing is left over for the next apply.
            let mut next = applying(&mut s);
            next.node_mut(&id).unwrap().muted = false;
            s.settle_switches(&mut next);
            assert!(!muted(&next, &id));
        }
    }
    #[test]
    fn settling_leaves_other_reasons_to_apply_again() {
        // The user switched back in the meantime.
        for (during, hosted) in [(true, true), (false, true), (true, false)] {
            let (mut s, id) = live();
            let mut applied = applying(&mut s);
            s.session.hosted = hosted;
            report(&mut s, mute(&id, true, "midi", 0, during));
            s.runtime_toggle(&id, false);
            s.settle_switches(&mut applied);
            assert_eq!(muted(&applied, &id), during && hosted);
            assert!(!muted(&s.editor.graph, &id) && s.session.changed);
        }
        // The plug-in is being replaced, so the switch was on the old one.
        let (mut s, id) = live();
        let mut graph = s.editor.graph.clone();
        graph.node_mut(&id).unwrap().path = "D:/other.vst3".into();
        s.editor.commit(graph, true);
        let mut applied = applying(&mut s);
        report(&mut s, mute(&id, true, "midi", 0, true));
        s.settle_switches(&mut applied);
        assert!(!muted(&applied, &id) && s.session.changed);
        // An apply that something else has taken over.
        let (mut s, id) = live();
        let mut applied = applying(&mut s);
        report(&mut s, mute(&id, true, "midi", 0, true));
        s.session.generation += 1;
        s.settle_switches(&mut applied);
        assert!(!muted(&applied, &id) && s.session.changed);
    }
    #[test]
    fn a_switch_survives_a_channel_change() {
        for kept in [true, false] {
            let (mut s, id) = live();
            let mut applied = applying(&mut s);
            s.session.replacing = true;
            applied.node_mut(&id).unwrap().name = "Remapped".into();
            assert!(report(&mut s, mute(&id, true, "midi", 0, kept)));
            assert!(!s.session.changed);
            s.settle_switches(&mut applied);
            assert!(!s.session.changed);
            s.editor.commit(applied.clone(), true);
            s.session.committed = Some(applied);
            agree(&s, &id, true);
            assert!(s.editor.history(false));
            assert!(muted(&s.editor.graph, &id));
        }
    }
}
