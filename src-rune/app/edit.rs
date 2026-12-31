use super::*;
use crate::{
    audio_config::DeviceBinding,
    editor::{switch, LateSwitch},
    mapping::Action,
    shortcuts::{self, Command},
};
use std::collections::HashMap;
pub const PAGE: usize = 10;

/// An edit that removes or copies effects, so that it needs their current settings first,
/// and what it was asked for.
pub(crate) struct Uncaptured {
    /// Why there are none, once that is known.
    pub(crate) reason: String,
    then: Box<dyn FnOnce(&mut State) + Send>,
    revision: u64,
    selected: Vec<String>,
    cable: Option<(String, String)>,
}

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
        let edit = Uncaptured {
            reason: String::new(),
            then: Box::new(then),
            revision: self.editor.revision,
            selected: self.editor.selected.clone(),
            cable: self.editor.cable.clone(),
        };
        let plugin_rev = self.editor.plugin_revision;
        let engine = self.host.as_ref().map(|host| host.state.clone());
        let Some((state, handle)) = engine.zip(self.reply()) else {
            let error = "The audio engine is unavailable.".into();
            self.captured(edit, plugin_rev, Err(error));
            return;
        };
        let mut live = self.editor.graph.clone();
        let generation = self.session.generation;
        self.session.capturing = true;
        runtime::pool().spawn_blocking(move || {
            let result = engine::capture(&state, &mut live).map(|()| live);
            handle.update(move |s, _| {
                let same = s.session.generation == generation;
                // The engine reports a failure in words of its own, which are not to come
                // up beside the question about it.
                if s.finish_reading() && same {
                    s.captured(edit, plugin_rev, result);
                }
            });
        });
    }
    /// The plug-ins have returned the settings they had at `revision`, or not all did.
    fn captured(&mut self, edit: Uncaptured, revision: u64, live: Result<Graph, String>) {
        if !self.still_asked(&edit) {
            return;
        }
        match live {
            Ok(live) => {
                // Keep runtime changes (mute or bypass) received in the meantime.
                self.keep_settings(&live, revision);
                (edit.then)(self);
            }
            Err(e) => self.offer_partial_edit(edit, graph::error_message(&e)),
        }
    }
    /// Whether the patch and what is selected in it are what `edit` was meant for.
    fn still_asked(&mut self, edit: &Uncaptured) -> bool {
        let editor = &self.editor;
        let same = editor.revision == edit.revision
            && editor.selected == edit.selected
            && editor.cable == edit.cable;
        if !same {
            self.notice("The selection changed. Try the edit again.");
        }
        same
    }
    /// Asks before an edit goes on without the current settings of the plug-ins. An
    /// effect that never returns them would otherwise keep all the others from being
    /// removed or copied as well.
    fn offer_partial_edit(&mut self, edit: Uncaptured, reason: String) {
        if !self.nothing_over() {
            // Somebody is busy with something else by now.
            self.fail(format!("{reason} The patch has not changed."));
            return;
        }
        self.open(Dialog::PartialEdit);
        self.uncaptured = Some(Uncaptured { reason, ..edit });
    }
    /// The answer to that: what is removed or copied has the settings on the board.
    pub fn edit_without_capture(&mut self) {
        let edit = self.uncaptured.take();
        self.dismiss();
        if let Some(edit) = edit.filter(|edit| self.still_asked(edit)) {
            (edit.then)(self);
        }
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
        self.select_and(id, add, |s| s.follow(!s.editor.selected.is_empty()));
    }
    /// Selects this card alone and leaves the panels as they are.
    pub(crate) fn select_in_place(&mut self, id: &str) {
        let open = self.inspecting();
        self.select_and(id, false, |s| s.inspector = open);
    }
    fn select_and(&mut self, id: &str, add: bool, panels: impl FnOnce(&mut Self)) {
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
        self.keep_view(|s| {
            s.editor.select(id, add);
            panels(s);
        });
        self.editor.reveal_selection();
        self.refresh_visible_params();
    }
    pub(crate) fn deselect(&mut self) {
        self.keep_view(|s| {
            s.editor.clear_selection();
            s.inspector = false;
        });
    }
    /// Whether a selection opens the inspector by itself. This is a preference.
    pub(crate) fn selection_opens(&self) -> bool {
        !self.settings.preferences.native.quiet_selection
    }
    /// The preference. What a selection has opened goes with it, so that it can
    /// be seen to work.
    pub(crate) fn switch_selection_opens(&mut self) {
        let native = &mut self.settings.preferences.native;
        native.quiet_selection = !native.quiet_selection;
        if !self.selection_opens() {
            self.keep_view(|s| s.inspector = false);
        }
        self.persist();
    }
    /// Whether the inspector is in the window. It shows what is selected, so
    /// without that there is none.
    pub(crate) fn inspecting(&self) -> bool {
        self.inspector && (self.editor.current().is_some() || self.editor.cable.is_some())
    }
    /// The same for this card.
    pub(crate) fn inspects(&self, id: &str) -> bool {
        self.inspecting() && self.editor.current().is_some_and(|n| n.id == id)
    }
    /// The selection has changed. That opens the inspector, unless the preference
    /// says otherwise. One that is open then goes on to what is `selected` now.
    fn follow(&mut self, selected: bool) {
        self.inspector = selected && (self.inspector || self.selection_opens());
    }
    /// Without a selection the inspector has gone, whatever took that. What is
    /// selected next must not bring it back.
    pub(super) fn settle_inspector(&mut self) {
        self.inspector &= self.selection_opens() || self.inspecting();
    }
    /// Opens or closes the inspector because somebody asked for that. Focus can
    /// stay where it is, so this says what a screen reader would not notice.
    pub(crate) fn set_inspector(&mut self, open: bool) {
        if open == self.inspecting() {
            return;
        }
        self.keep_view(|s| s.inspector = open);
        if open {
            self.reveal_selected();
            self.refresh_visible_params();
        }
        let done = ["Inspector closed.", "Inspector opened."][open as usize];
        self.say(done.into(), LiveRegion::Polite);
    }
    fn toggle_inspector(&mut self) {
        if self.editor.current().is_none() && self.editor.cable.is_none() {
            self.notice("Select a card or a cable first. The inspector shows its settings.");
            return;
        }
        self.set_inspector(!self.inspecting());
    }
    /// The command with the keyboard. A card or a cable that has the focus is what
    /// is meant, as for every other command.
    fn inspector_key(&mut self, tx: &Tx) {
        let on = tx.focused().filter(|_| tx.focus_within("board"));
        if let Some(key) = on.filter(|_| !self.inspecting()) {
            self.target_for_key(Command::Inspector, key);
            // The selection can have opened it.
            if self.inspecting() {
                return;
            }
        }
        self.toggle_inspector();
    }
    /// A message that sends somebody to the inspector says how to open it, where
    /// the selection has not done that.
    fn with_way(&self, message: &str) -> String {
        if self.selection_opens() || self.inspecting() || !message.contains("in the inspector") {
            return message.into();
        }
        match shortcuts::hint(&self.settings, Command::Inspector) {
            Some(keys) => format!("{message} {keys} opens it."),
            None => format!("{message} Its menu opens it."),
        }
    }
    /// Brings what is selected into view. The inspector may have come up over it.
    fn reveal_selected(&mut self) {
        let cable = self.editor.cable.as_ref();
        match cable.and_then(|(from, to)| crate::ui::cable_handle(self, from, to)) {
            Some(handle) => self.editor.reveal(handle),
            None => self.editor.reveal_selection(),
        }
    }
    /// Runs a change that can open or close the inspector. Every card stays where
    /// it is in the window, and as large as it is: a pointer may rest on one, and
    /// the next click must not land on something else.
    pub(crate) fn keep_view(&mut self, change: impl FnOnce(&mut Self)) {
        let (view, sidebar) = (self.editor.resolved(), self.sidebar);
        change(self);
        let room = self.editor.room.get();
        let panels = crate::ui::panels(self, room.window.0);
        // Somebody who opens or hides the sidebar has asked for other room.
        if sidebar == self.sidebar && panels != room.panels && room.window.0 > 0. {
            self.editor.keep(view, panels);
        }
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
        self.keep_view(|s| {
            s.editor.select(id, false);
            s.editor.patching = Some(id.into());
            s.inspector = false;
            s.panel(Panel::Routing);
        });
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
            self.focus_selection();
            if !self.running() {
                let done = "Cable connected. Check the channel map in the inspector.";
                self.notice(self.with_way(done));
            }
        }
    }
    /// Names a cable's controls by the two nodes it joins. A position would pass
    /// to the next cable when one goes. The length keeps the two ids apart.
    pub(crate) fn cable_key(from: &str, to: &str) -> String {
        format!("cable-{}-{from}-{to}", from.len())
    }
    /// Below this zoom, cables on the board have no handle.
    pub(crate) const WIRE_ZOOM: f32 = 0.48;
    /// The control for what is selected, where Delete removes just that.
    fn selected_key(&self) -> Option<String> {
        if let Some((from, to)) = &self.editor.cable {
            return Some(if self.editor.resolved().zoom >= Self::WIRE_ZOOM {
                Self::cable_key(from, to)
            } else if self.inspecting() {
                "close-inspector".into()
            } else {
                "fit".into()
            });
        }
        self.editor.current().map(|n| format!("node-{}", n.id))
    }
    /// Delete acts on the card that has focus. After an edit on the board that
    /// selects something else, focus must follow, or Delete hits the old card.
    fn focus_selection(&mut self) {
        self.focus_route = self.selected_key();
    }
    /// The same without an edit. A right-click leaves focus on the old card, and
    /// a panel that closes leaves it on the first cable.
    pub(crate) fn focus_selected(&self, tx: &mut Tx) {
        let astray = tx.focused().is_none() || tx.focus_within("board");
        let Some(key) = self.selected_key() else {
            return;
        };
        if astray && !tx.focus_within(&key) {
            tx.focus(key, tx.focus_visible());
        }
    }
    /// Runs `change`, which may hide the sidebar or show another panel in it.
    /// Focus inside the old panel would go to the first cable, where Delete cuts
    /// that cable. The panel's toolbar button is always there to take it.
    pub(crate) fn switch_panel(&mut self, tx: &mut Tx, change: impl FnOnce(&mut Self)) {
        let panel = self.panel;
        let inside = tx.focus_within(&format!("sidebar-{panel:?}"));
        change(self);
        let gone = !self.sidebar || self.panel != panel;
        if inside && gone && self.focus_route.is_none() {
            let button = match self.panel {
                Panel::Library => "library",
                Panel::Routing => "routing",
                Panel::Presets => "presets",
                Panel::Midi => "midi",
            };
            tx.focus(button, tx.by_keys());
        }
    }
    pub fn select_wire(&mut self, from: &str, to: &str) {
        self.keep_view(|s| {
            s.editor.select_cable(from.into(), to.into());
            s.follow(true);
        });
        self.reveal_selected();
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
        // Removing one effect joins the cables around it, unless it is muted.
        let graph = &self.editor.graph;
        let opened = match self.editor.selected.as_slice() {
            [id] if self.editor.cable.is_none() => {
                graph
                    .node(id)
                    .is_some_and(|n| n.kind == Kind::Plugin && n.muted)
                    && graph.connections.iter().any(|c| !c.midi && c.target == *id)
                    && graph.connections.iter().any(|c| !c.midi && c.source == *id)
            }
            _ => false,
        };
        match self.editor.remove_selection() {
            Ok(()) => {
                self.keep_view(|s| s.inspector = false);
                self.update_live();
                // An error, or whatever a live edit waits for, matters more.
                let settled = self.session.pending || self.session.status == Status::Stopped;
                if opened && settled && !self.error {
                    self.notice("Muted effect removed. Its route is now disconnected.");
                }
                // Focus would move to the next card or cable, where a second
                // Delete removes that as well. Delete does nothing here.
                self.focus_route = Some("fit".into());
            }
            Err(e) => self.fail(self.with_way(&e)),
        }
    }
    pub fn add_midi(&mut self, identifier: &str, name: &str) {
        if let Some(id) = self.change(|g| g.add_midi(identifier, name)) {
            self.select(&id, false);
            self.editor.fit();
            self.focus_selection();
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
        // The guide says that `[ + ]` puts it in the signal path. Where there is one, it
        // does that whatever is selected. Without one this makes no cable that it would
        // not make at any other time.
        let way = (inline && self.guide_adds()).then(|| self.editor.way());
        let way = way.filter(|way| !way.is_empty());
        let on = |id: &str| {
            let mut ends = way.iter().flatten();
            way.is_none() || ends.any(|(from, to)| from == id || to == id)
        };
        let cable = cable.filter(|cable| way.as_ref().is_none_or(|way| way.contains(cable)));
        let output = || {
            let all = way.as_ref().map(|_| &self.editor.graph.nodes)?.iter();
            let mut outputs = all.filter(|n| n.kind == Kind::Output);
            outputs.find(|n| on(&n.id))
        };
        let chosen = self.editor.current().filter(|n| n.kind != Kind::Midi);
        let anchor = chosen.filter(|n| on(&n.id)).or_else(output);
        let anchor = anchor.map(|n| n.id.clone());
        let camera = self.editor.resolved();
        if let Some(id) = self.change(|g| {
            if let Some((from, to)) = &cable {
                g.insert_on_cable(path, name, from, to)
            } else if inline {
                // Not every place takes one: see `insert_plugin`.
                g.insert_plugin(path, name, anchor.as_deref()).or_else(|e| {
                    let mut cables = way.iter().flatten();
                    let one = |(from, to): &(String, String)| {
                        g.insert_on_cable(path, name, from, to).ok()
                    };
                    cables.find_map(one).ok_or(e)
                })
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
            }
            self.select(&id, false);
            if point.is_none() {
                self.editor.fit();
            }
            self.focus_selection();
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
            self.select(&id, false);
            self.editor.fit();
            self.focus_selection();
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
        self.keep_view(|s| s.follow(s.editor.current().is_some()));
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
        let action = if bypass { Action::Bypass } else { Action::Mute };
        self.toggle_effects(&[id.to_owned()], action);
    }
    /// Switches these effects in one step, and all of them alike: while one is not
    /// bypassed or muted yet, that is what happens to all.
    fn toggle_effects(&mut self, ids: &[String], action: Action) {
        let mut graph = self.editor.graph.clone();
        let effects = graph.nodes.iter_mut();
        let effects = effects.filter(|n| n.kind == Kind::Plugin && ids.contains(&n.id));
        let mut effects: Vec<_> = effects.collect();
        if effects.is_empty() {
            self.fail("Select a plug-in first.");
            return;
        }
        let value = !effects.iter_mut().all(|n| *switch(n, action));
        let (mut switched, mut sent) = (false, vec![]);
        for node in effects {
            if *switch(node, action) == value {
                continue;
            }
            // With a change of the route on its way, the switch comes with that. One that
            // was refused, or that waits, does not keep it from an effect that plays on.
            if self.running() && !self.session.pending && self.plays_on(node) {
                let result = self.switch_live(&node.id, action, value);
                if self.report(result).is_none() {
                    break;
                }
                sent.push(node.id.clone());
            }
            *switch(node, action) = value;
            switched = true;
        }
        if !switched {
            return;
        }
        // The switch cuts no cable, so the one in the inspector stays there.
        let cable = self.editor.cable.clone();
        self.editor.commit(graph, true);
        self.editor.cable = cable;
        if self.session.pending || self.session.status == Status::Lost {
            self.session.changed = true;
        }
        for id in sent.iter().filter(|_| action == Action::Bypass) {
            self.guide_switched(id);
        }
    }
    /// Whether the live route has this effect of the board. While it is missing an
    /// edit, that can be the one that brought the effect.
    fn plays_on(&self, node: &graph::Node) -> bool {
        let live = self.session.committed.as_ref();
        let live = live.and_then(|graph| graph.node(&node.id));
        !self.session.changed || live.is_some_and(|live| live.path == node.path)
    }
    /// The route goes on as it was before an apply that failed. A switch that was to come
    /// with it needs no apply, and the board shows it already.
    pub(super) fn send_held_switches(&mut self) {
        let Some(live) = self.session.committed.as_ref().filter(|_| self.running()) else {
            return;
        };
        let mut held = vec![];
        for old in live.nodes.iter().filter(|n| n.kind == Kind::Plugin) {
            let board = self.editor.graph.node(&old.id);
            let Some(now) = board.filter(|now| now.path == old.path) else {
                continue;
            };
            for (action, was, is) in [
                (Action::Bypass, old.bypassed, now.bypassed),
                (Action::Mute, old.muted, now.muted),
            ] {
                if was != is {
                    held.push((old.id.clone(), action, is));
                }
            }
        }
        for (id, action, value) in held {
            // One that cannot be sent waits for the next apply, like the other edits.
            let _ = self.switch_live(&id, action, value);
        }
    }
    /// Switches an effect of the live route, and in what is known of that.
    fn switch_live(&mut self, id: &str, action: Action, value: bool) -> Result<(), String> {
        self.send_switch(id, action, value)?;
        let live = self.session.committed.as_mut();
        if let Some(node) = live.and_then(|graph| graph.node_mut(id)) {
            *switch(node, action) = value;
        }
        Ok(())
    }
    /// Switches the running engine without applying the route again.
    fn send_switch(&mut self, id: &str, action: Action, value: bool) -> Result<(), String> {
        let name = match action {
            Action::Bypass => "bypass",
            Action::Mute => "mute",
        };
        #[cfg(test)]
        super::midi::SENT.with_borrow_mut(|sent| sent.push(serde_json::json!([id, name, value])));
        let Some(host) = &self.host else {
            return Ok(());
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
    /// Until it has loaded this patch, a report can be about the one before it,
    /// whose plug-ins it keeps after a stop and which can have the same IDs.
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
            let moved = self.session.hosted && self.editor.follow_switch(id, action, value);
            changed |= moved;
            if action == Action::Bypass && moved {
                self.guide_switched(id);
            }
            if action == Action::Mute && value {
                let revision = self.editor.revision;
                self.hold_removed_mute(id);
                changed |= self.editor.revision != revision;
            }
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
    /// The engine says that a plug-in is muted, in a report or by refusing an
    /// edit without it. If it has left the board but still plays, because its
    /// removal or the undo of its insertion is not live yet, disconnects the
    /// cables that have replaced it: they would send the dry signal instead.
    /// Cables that the user has patched by hand since then stay.
    ///
    /// Returns whether the board has lost a cable to this mute, be it now or
    /// when the same mute was reported. `session.changed` is set then, unless
    /// nothing is live or another patch or new channels are being applied.
    pub(super) fn hold_removed_mute(&mut self, id: &str) -> bool {
        if !self.session.hosted {
            return false;
        }
        for loaded in self.session.loaded_mut() {
            if let Some(node) = loaded.node_mut(id) {
                node.muted |= node.kind == Kind::Plugin;
            }
        }
        if self.editor.graph.node(id).is_some() {
            return false;
        }
        self.editor.follow_switch(id, Action::Mute, true);
        // Audio may have stopped since, with the plug-in still loaded.
        let had = self.session.loaded().find(|g| g.node(id).is_some());
        if !self.editor.hold_removed(id, had) {
            return false;
        }
        let live = self.session.pending || self.running() || self.session.status == Status::Lost;
        self.session.changed |= live && !self.session.replacing;
        true
    }
    /// Brings `applied` up to date with the switches controllers made while
    /// the engine was taking it. Call this once the engine runs it, before it
    /// becomes the live graph or the board. Another document has to be on the
    /// board first, which `install_document` sees to.
    pub(super) fn settle_switches(&mut self, applied: &mut Graph) {
        let (late, alone) = self.editor.take_late(self.session.generation);
        let mut settled = true;
        for late in late {
            let id = late.id.as_str();
            let Some(node) = applied.node_mut(id).filter(|n| n.kind == Kind::Plugin) else {
                // For one that is gone, `hold_removed_mute` has corrected the
                // board. That is an edit, so `alone` cannot cancel its apply.
                continue;
            };
            if !self.session.hosted {
                // The engine has only now loaded this patch. Nothing tells a
                // switch of the patch before it from one made just after that,
                // so the board has not followed. Undo it in case it was that.
                let value = *switch(node, late.action);
                settled &= self.send_switch(id, late.action, value).is_ok();
                continue;
            }
            // The switch may have been made on the plug-in this one replaced.
            let loaded = self.session.loaded().find_map(|g| g.node(id));
            if loaded.is_some_and(|old| old.path != node.path) {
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
        self.keep_view(|s| s.inspector = true);
        self.editor.reveal_selection();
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
        self.controls_shown = Some((key, reveal));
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
        let (Some(host), Some(handle)) = (&self.host, self.reply()) else {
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
    pub fn apply_voice_timing(&mut self) {
        if !self.running() || self.busy() || self.session.changed {
            return;
        }
        // An immediate click can precede the regular parameter poll. Preserve command order.
        if let Err(error) = self.flush_commands() {
            self.fail(error);
            return;
        }
        self.update_live();
    }

    pub fn adjust(&mut self, id: &str, param: u32, value: f64) {
        if self.running()
            && !self.busy()
            && !self.session.changed
            && self.params.set(id, param, value.clamp(0., 1.))
        {
            self.plugin_edited();
            if param == crate::library::voice::NOISE_REDUCTION
                && self
                    .editor
                    .graph
                    .node(id)
                    .is_some_and(|n| crate::library::voice::is_companion(&n.path))
            {
                if let (Some(delay), Some(&live)) = (
                    crate::library::voice::ai_delay(self.session.rate),
                    self.session.latencies.get(id),
                ) {
                    let target = if value >= 0.5 { delay } else { 0 };
                    if live != target {
                        self.notice(
                            "AI change pending. Apply it in the inspector or restart audio.",
                        );
                    }
                }
            }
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
        // A copy that took its time does not call anybody back from where they are now.
        if let Some(ids) = result.filter(|_| !self.gone_on()) {
            self.editor.selected = ids;
            self.follow(true);
            self.editor.fit();
            self.focus_selection();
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
            New => self.request_document(None),
            ClearGraph => self.clear_patch(),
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
                if id.is_some() {
                    let action = match command {
                        Bypass => Action::Bypass,
                        _ => Action::Mute,
                    };
                    let selected = self.editor.selected.clone();
                    self.toggle_effects(&selected, action);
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
            Inspector => self.toggle_inspector(),
            Theme => self.appearance(!self.contrast, self.minimap),
            ToggleAudio => self.toggle_audio(),
            Panic => self.panic_midi(),
            Devices => self.open(Dialog::Devices),
            Settings => self.open(Dialog::Preferences),
            Help => self.run_guide(),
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
                    | Command::Bypass
                    | Command::Mute
                    | Command::Inspector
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
        let cable = matches!(cmd, Command::Delete | Command::Inspector);
        if !cable || self.editor.patching.is_some() {
            return false;
        }
        let Some((from, to)) = self
            .editor
            .graph
            .connections
            .iter()
            .find(|c| key == Self::cable_key(&c.source, &c.target))
            .map(|c| (c.source.clone(), c.target.clone()))
        else {
            return false;
        };
        self.editor.select_cable(from, to);
        true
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
            } else if self.guiding()
                && self.editor.selected.is_empty()
                && self.editor.cable.is_none()
                && !tx.focused().is_some_and(|k| k.starts_with("field-"))
            {
                self.leave_guide(tx);
            } else {
                self.deselect();
            }
            return true;
        }
        let Some(cmd) = shortcuts::resolve_at(&self.settings, event, tx.physical_key()) else {
            return false;
        };
        if self.dialog != Dialog::None && !matches!(cmd, Command::Panic) {
            return false;
        }
        if tx.focused().is_some_and(|k| k.starts_with("field-")) && cmd.edits_text() {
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
        if cmd == Command::Inspector {
            self.inspector_key(tx);
            return true;
        }
        self.switch_panel(tx, |s| s.command(cmd));
        if matches!(cmd, Command::Insert | Command::FindPlugin) {
            tx.focus_when_shown("field-plugins", true);
        }
        if cmd == Command::Help {
            ui::bring_guide(self, tx, true);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::{audio::live_apply_tests, midi::SENT},
        engine::Event,
    };
    use serde_json::json;

    fn live() -> (State, String) {
        let mut s = State::default();
        let mut graph = Graph::starter(1, 2);
        let id = graph.insert_plugin("D:/fx.vst3", "Gain", None).unwrap();
        s.editor.load(graph.clone());
        s.session.committed = Some(graph);
        s.session.hosted = true;
        s.session.status = Status::Live;
        s.session.running = true;
        (s, id)
    }
    /// The engine keeps the patch and its plug-ins after this.
    fn stop(s: &mut State) {
        s.device_state(&json!({ "status": "Stopped" }));
        assert_eq!(s.session.status, Status::Stopped);
        assert!(s.session.hosted && !s.running() && s.session.committed.is_none());
    }
    /// Opens a patch with the same IDs while audio is stopped.
    fn open_variant(s: &mut State, id: &str) {
        let mut next = s.editor.graph.clone();
        next.node_mut(id).unwrap().name = "Variant".into();
        s.switch_document(next, Some("Variant".into()));
        assert_eq!(s.editor.graph.node(id).unwrap().name, "Variant");
        assert!(!s.session.hosted && !s.editor.dirty);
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
    #[test]
    fn an_effect_that_returns_no_settings_does_not_keep_the_others_on_the_board() {
        use Command::*;
        let effects = |s: &State| {
            let nodes = s.editor.graph.nodes.iter();
            nodes.filter(|n| n.kind == Kind::Plugin).count()
        };
        // Without an engine, none of them can be read. This is how many effects there are
        // then, and whether one is on the clipboard.
        for (command, left, copied) in [
            (Delete, 0, false),
            (Cut, 0, true),
            (Copy, 1, true),
            (Duplicate, 2, false),
            (Undo, 0, false),
        ] {
            let (mut s, id) = live();
            let graph = s.editor.graph.clone();
            let mut dry = graph.clone();
            assert!(dry.remove(&id));
            s.editor.load(dry);
            s.editor.commit(graph.clone(), true);
            s.editor.select(&id, false);
            let done = |s: &State| (effects(s), s.clipboard.is_some());

            s.command(command);
            assert_eq!(s.dialog, Dialog::PartialEdit, "{command:?}");
            let edit = s.uncaptured.as_ref().unwrap();
            assert!(edit.reason.contains("unavailable"), "{command:?}");
            assert!(s.editor.graph == graph && s.clipboard.is_none());
            // No is an answer as well, and a late one is not for this edit.
            s.cancel_dialog();
            assert!(s.uncaptured.is_none(), "{command:?}");
            s.edit_without_capture();
            assert_eq!(done(&s), (1, false), "{command:?}");

            s.command(command);
            s.edit_without_capture();
            assert_eq!(s.dialog, Dialog::None, "{command:?}");
            assert!(!s.error, "{command:?}: {}", s.message);
            assert_eq!(done(&s), (left, copied), "{command:?}");
        }
    }
    #[test]
    fn an_edit_without_settings_is_only_for_what_it_was_asked_for() {
        let (mut s, id) = live();
        let graph = s.editor.graph.clone();
        s.editor.select(&id, false);
        // Something else was selected by the time of the answer.
        s.remove();
        assert_eq!(s.dialog, Dialog::PartialEdit);
        s.editor.clear_selection();
        s.edit_without_capture();
        assert_eq!(s.dialog, Dialog::None);
        assert!(s.message.contains("selection changed"), "{}", s.message);
        assert_eq!(s.editor.graph, graph);

        // Another patch takes the question with it.
        s.editor.select(&id, false);
        s.remove();
        s.install_document(graph.clone(), None);
        assert_eq!(s.dialog, Dialog::None);
        assert!(s.uncaptured.is_none());

        // It does not come up over what somebody has opened in the meantime.
        let (mut s, id) = live();
        s.editor.select(&id, false);
        s.remove();
        let edit = s.uncaptured.take().unwrap();
        s.open(Dialog::Preferences);
        s.captured(edit, 0, Err("They did not answer.".into()));
        assert_eq!(s.dialog, Dialog::Preferences);
        assert!(s.error && s.message.contains("has not changed"));
        assert!(s.uncaptured.is_none() && s.editor.graph.node(&id).is_some());
    }
    /// The board as it is now, on its way to the engine.
    fn applying(s: &mut State) -> Graph {
        s.session.generation += 1;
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

    const IN: &str = "device-input-1";
    const OUT: &str = "device-output-1";

    /// Takes the only effect off the board, by removing it or by undoing its
    /// insertion. It is not muted, and the engine still runs it.
    fn leave_board(s: &mut State, id: &str, undone: bool) {
        if undone {
            let live = s.editor.graph.clone();
            let mut dry = live.clone();
            assert!(dry.remove(id));
            dry.connect(IN, OUT).unwrap();
            s.editor.load(dry);
            s.editor.commit(live, true);
            s.history_captured(false);
        } else {
            s.editor.select(id, false);
            s.remove_captured();
        }
        assert!(s.editor.graph.node(id).is_none() && s.editor.has_path());
    }

    #[test]
    fn a_mute_reaches_an_edit_that_waits_to_be_applied() {
        for undone in [false, true] {
            for wait in ["check", "retry", "reconnect"] {
                let (mut s, id) = live_apply_tests::live();
                match wait {
                    "check" => s.picker.scanning = true,
                    "reconnect" => s.device_state(&json!({ "status": "Disconnected" })),
                    _ => {}
                }
                leave_board(&mut s, &id, undone);
                if wait == "retry" {
                    s.session.changed = true; // the apply failed
                }
                assert!(s.session.changed, "{wait}");
                assert!(report(&mut s, mute(&id, true, "midi", 0, false)));
                assert!(!s.editor.has_path() && s.session.changed, "{wait}");
                let live = s.session.committed.as_ref().unwrap();
                assert!(muted(live, &id) && s.editor.dirty);

                // Whatever continues the edit submits the board as it is now.
                s.clear_notice();
                match wait {
                    "check" => {
                        s.picker.scanning = false;
                        assert!(s.continue_held_edit());
                    }
                    "reconnect" => {
                        s.ready = true; // the driver answers at once
                        s.device_state(&json!({ "status": "Running" }));
                    }
                    _ => s.update_live(),
                }
                assert!(live_apply_tests::reached_the_engine(&s), "{wait}");
                assert!(!s.editor.has_path());

                // The effect comes back as the engine has it.
                s.history_captured(undone);
                assert!(s.editor.has_path());
                agree(&s, &id, true);
            }
        }
    }
    #[test]
    fn a_mute_during_the_apply_of_a_removal_is_applied_again() {
        for during in [true, false] {
            // Another switch would settle without a second apply.
            for others in [false, true] {
                let (mut s, id) = live();
                let mut graph = s.editor.graph.clone();
                let other = graph.insert_plugin("D:/verb.vst3", "Verb", None).unwrap();
                s.editor.load(graph.clone());
                s.session.committed = Some(graph);
                s.editor.select(&id, false);
                s.remove_captured();
                assert!(s.editor.has_path());
                let mut applied = applying(&mut s);
                if others {
                    assert!(report(&mut s, mute(&other, true, "midi", 0, during)));
                }
                assert!(report(&mut s, mute(&id, true, "midi", 0, during)));
                assert!(!s.editor.has_path() && s.session.changed);
                s.settle_switches(&mut applied);
                assert!(s.session.changed, "the board has yet to be applied");
                assert_eq!(muted(&applied, &other), others);
                // This is what the engine runs until then.
                assert_eq!(applied.connections.len(), 2);
            }
        }

        // The board is not what is being applied here.
        let (mut s, id) = live();
        leave_board(&mut s, &id, false);
        applying(&mut s);
        s.session.replacing = true;
        assert!(report(&mut s, mute(&id, true, "midi", 0, true)));
        assert!(!s.editor.has_path() && !s.session.changed);
    }
    #[test]
    fn a_refused_removal_disconnects_the_route_of_the_muted_effect() {
        for reported in [false, true] {
            let (mut s, id) = live();
            leave_board(&mut s, &id, false);
            applying(&mut s);
            if reported {
                assert!(report(&mut s, mute(&id, true, "midi", 0, false)));
            }
            s.session.pending = false;
            s.session.changed = false;
            assert!(s.hold_removed_mute(&id));
            assert!(!s.editor.has_path() && s.session.changed);
            assert!(muted(s.session.committed.as_ref().unwrap(), &id));

            // Once the user goes on, it has nothing left to say about that.
            s.connect(IN, OUT);
            assert!(!s.hold_removed_mute(&id) && s.editor.has_path());
        }

        // The user has brought it back already, or it was never there.
        let (mut s, id) = live();
        assert!(!s.hold_removed_mute(&id) && !s.hold_removed_mute("gone"));
        assert!(!s.session.changed && s.editor.has_path());
        assert!(muted(s.session.committed.as_ref().unwrap(), &id));
        // The engine still has another patch, which can have the same IDs.
        let (mut s, id) = live();
        leave_board(&mut s, &id, false);
        s.session.hosted = false;
        assert!(!s.hold_removed_mute(&id) && s.editor.has_path());
    }
    #[test]
    fn a_late_mute_leaves_a_cable_that_was_patched_by_hand() {
        for undone in [false, true] {
            let (mut s, id) = live();
            leave_board(&mut s, &id, undone);
            s.unpatch(IN, OUT);
            assert!(!s.editor.has_path());
            s.connect(IN, OUT);
            assert!(s.editor.has_path());
            s.session.changed = false;
            assert!(!report(&mut s, mute(&id, true, "midi", 0, false)));
            assert!(s.editor.has_path() && !s.session.changed);
            assert!(muted(s.session.committed.as_ref().unwrap(), &id));
        }
    }
    #[test]
    fn a_mute_while_stopped_also_disconnects_a_removed_effect() {
        let (mut s, id) = live();
        stop(&mut s);
        leave_board(&mut s, &id, false);
        assert!(report(&mut s, mute(&id, true, "midi", 0, false)));
        assert!(!s.editor.has_path());
        // The next start takes the board, so nothing waits to be applied.
        assert!(!s.session.changed);
    }
    #[test]
    fn a_mute_while_stopped_finds_an_effect_that_has_left_history() {
        for undone in [false, true] {
            let (mut s, id) = live();
            stop(&mut s);
            leave_board(&mut s, &id, undone);
            for n in 0..70 {
                let mut graph = s.editor.graph.clone();
                graph.node_mut(OUT).unwrap().name = format!("Desk {n}");
                s.editor.commit(graph, false);
            }
            assert!(s.editor.has_path());
            assert!(report(&mut s, mute(&id, true, "midi", 0, false)));
            assert!(!s.editor.has_path());
            while s.editor.can_undo() {
                s.editor.history(false);
                assert!(!s.editor.has_path());
            }
            // It is still a stopped session, with nothing to apply.
            assert!(!s.running() && s.session.committed.is_none());
            assert!(!s.session.changed);
        }
    }
    #[test]
    fn a_stop_keeps_track_of_the_switches_of_a_removed_effect() {
        let (mut s, id) = live();
        assert!(report(&mut s, mute(&id, true, "midi", 0, false)));
        stop(&mut s);
        s.editor.select(&id, false);
        s.remove_captured();
        assert!(s.editor.graph.node(&id).is_none() && !s.editor.has_path());
        for value in [false, true] {
            report(&mut s, mute(&id, value, "midi", 0, false));
            let loaded: Vec<_> = s.session.loaded().collect();
            assert!(loaded.len() == 1 && muted(loaded[0], &id) == value);
        }

        // Another patch is not in the engine, even if it has the same IDs.
        let (mut s, id) = live();
        stop(&mut s);
        assert_eq!(s.session.loaded().count(), 1);
        open_variant(&mut s, &id);
        assert_eq!(s.session.loaded().count(), 0);
    }
    #[test]
    fn a_mute_of_a_plugin_that_was_replaced_while_stopped_is_applied_again() {
        let (mut s, id) = live();
        stop(&mut s);
        let mut graph = s.editor.graph.clone();
        graph.node_mut(&id).unwrap().path = "D:/other.vst3".into();
        s.editor.commit(graph, true);
        let mut applied = applying(&mut s);
        report(&mut s, mute(&id, true, "midi", 0, true));
        s.settle_switches(&mut applied);
        // The engine has muted the old one, and plays the new one.
        assert!(!muted(&applied, &id));
        assert!(muted(&s.editor.graph, &id) && s.session.changed);
    }
    #[test]
    fn an_undo_that_the_device_refuses_keeps_the_disconnected_cable() {
        let (mut s, id) = live_apply_tests::live();
        let wet = s.editor.graph.clone();
        let mut dry = wet.clone();
        assert!(dry.remove(&id));
        dry.connect(IN, OUT).unwrap();
        let mut elsewhere = dry.clone();
        let outputs = DeviceBinding::stereo([6, 7]);
        elsewhere.set_binding(OUT, outputs).unwrap();
        s.editor.load(elsewhere);
        s.editor.commit(dry.clone(), true);
        s.editor.commit(wet, true);

        s.editor.follow_switch(&id, Action::Mute, true);
        s.history_captured(false);
        assert!(!s.editor.has_path());
        let board = s.editor.graph.clone();
        s.history_captured(false);
        assert!(s.message.contains("doesn't fit"), "{}", s.message);
        assert_eq!(s.editor.graph, board);

        s.history_captured(true);
        assert!(s.editor.follow_switch(&id, Action::Mute, false));
        s.history_captured(false);
        assert_eq!(s.editor.graph, dry);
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
    /// Puts the board back in the state it has when an edit was refused, or waits. The
    /// edit has brought another effect, which the live route does not have.
    fn unapplied(s: &mut State, deferred: bool) -> String {
        let mut graph = s.editor.graph.clone();
        let other = graph.insert_plugin("D:/verb.vst3", "Verb", None).unwrap();
        s.editor.commit(graph, true);
        s.session.changed = true;
        s.session.deferred_edit = deferred;
        other
    }
    #[test]
    fn an_edit_that_was_refused_does_not_keep_a_mute_from_what_plays_on() {
        let sent = || SENT.with_borrow_mut(std::mem::take);
        for deferred in [false, true] {
            for (bypass, name) in [(false, "mute"), (true, "bypass")] {
                let (mut s, id) = live();
                let other = unapplied(&mut s, deferred);
                sent();
                for value in [true, false] {
                    s.runtime_toggle(&id, bypass);
                    assert_eq!(sent(), [json!([id, name, value])]);
                    let live = s.session.committed.as_ref().unwrap();
                    for graph in [&s.editor.graph, live] {
                        let node = graph.node(&id).unwrap();
                        assert_eq!(
                            (node.bypassed, node.muted),
                            (value && bypass, value && !bypass)
                        );
                    }
                    // The edit itself is still to come.
                    assert!(s.session.changed && s.session.deferred_edit == deferred);
                    assert!(live.node(&other).is_none());
                }
                // What came with the edit is not live, so it waits with that.
                s.runtime_toggle(&other, bypass);
                assert!(sent().is_empty());
                let node = s.editor.graph.node(&other).unwrap();
                assert!(if bypass { node.bypassed } else { node.muted });
            }
        }

        // An effect that has taken the place of another one is not that one.
        let (mut s, id) = live();
        unapplied(&mut s, false);
        s.editor.graph.node_mut(&id).unwrap().path = "D:/new.vst3".into();
        sent();
        s.runtime_toggle(&id, false);
        assert!(sent().is_empty() && muted(&s.editor.graph, &id));
        assert!(!muted(s.session.committed.as_ref().unwrap(), &id));
    }
    #[test]
    fn a_switch_that_waited_for_an_apply_is_sent_when_that_fails() {
        let sent = || SENT.with_borrow_mut(std::mem::take);
        let (mut s, id) = live();
        let other = unapplied(&mut s, false);
        applying(&mut s);
        sent();
        s.runtime_toggle(&id, false);
        s.runtime_toggle(&other, false);
        assert!(sent().is_empty() && s.session.changed);
        // The previous route goes on, and with it the effect.
        s.session.pending = false;
        s.send_held_switches();
        assert_eq!(sent(), [json!([id, "mute", true])]);
        agree(&s, &id, true);
        s.send_held_switches();
        assert!(sent().is_empty(), "it has been sent already");

        // With no route left there is nothing to switch.
        s.runtime_toggle(&id, false);
        sent();
        s.session
            .committed
            .as_mut()
            .unwrap()
            .node_mut(&id)
            .unwrap()
            .muted = true;
        s.session.running = false;
        s.send_held_switches();
        assert!(sent().is_empty());
    }
    #[test]
    fn bypass_and_mute_switch_everything_that_is_selected() {
        let sent = || SENT.with_borrow_mut(std::mem::take);
        for (command, name) in [(Command::Bypass, "bypass"), (Command::Mute, "mute")] {
            let is_on = |s: &State, id: &str| {
                let node = s.editor.graph.node(id).unwrap();
                assert!(!(node.bypassed && node.muted));
                node.bypassed || node.muted
            };
            let (mut s, first) = live();
            let mut graph = s.editor.graph.clone();
            let second = graph.insert_plugin("D:/verb.vst3", "Verb", None).unwrap();
            let third = graph.insert_plugin("D:/eq.vst3", "EQ", None).unwrap();
            s.editor.load(graph.clone());
            s.session.committed = Some(graph);
            s.runtime_toggle(&second, command == Command::Bypass);
            sent();

            // One of the two is switched already. The input has no such switch.
            s.editor.selected = vec![first.clone(), IN.into(), second.clone()];
            s.command(command);
            assert_eq!(sent(), [json!([first, name, true])]);
            assert!(is_on(&s, &first) && is_on(&s, &second) && !is_on(&s, &third));
            assert_eq!(s.editor.selected.len(), 3, "it stays selected");
            // One step back is what the command did.
            let on = s.editor.graph.clone();
            s.history_captured(false);
            assert!(!is_on(&s, &first) && is_on(&s, &second));
            s.history_captured(true);
            assert!(s.editor.graph.same_audio(&on));
            s.session.pending = false;
            s.session.changed = false;
            s.session.committed = Some(on);

            // Now all are, so the same command takes it back, for all.
            sent();
            s.editor.selected = vec![first.clone(), second.clone()];
            s.command(command);
            assert_eq!(sent().len(), 2);
            assert!(!is_on(&s, &first) && !is_on(&s, &second));

            // Without an effect among them it says so.
            s.editor.selected = vec![IN.into(), OUT.into()];
            s.command(command);
            assert!(s.error && s.message.contains("Select a plug-in"));
            assert!(sent().is_empty());
        }
    }
    #[test]
    fn a_key_on_one_of_the_selected_cards_means_all_of_them() {
        for command in [Command::Bypass, Command::Mute] {
            let (mut s, id) = live();
            let all = vec![id.clone(), OUT.to_owned()];
            s.editor.selected = all.clone();
            assert!(s.target_for_key(command, &format!("node-{id}")));
            assert_eq!(s.editor.selected, all);
            // Elsewhere it is about the card that has the focus.
            assert!(s.target_for_key(command, &format!("node-{IN}")));
            assert_eq!(s.editor.selected, [IN]);
        }
    }
    #[test]
    fn the_live_graph_follows_a_controller_the_board_already_agrees_with() {
        let (mut s, id) = live();
        s.session.pending = true; // the switch comes with the next apply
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
        for during in [true, false] {
            let (mut s, id) = live();
            let mut applied = applying(&mut s);
            report(&mut s, mute(&id, true, "midi", 0, during));
            s.runtime_toggle(&id, false);
            s.settle_switches(&mut applied);
            assert_eq!(muted(&applied, &id), during);
            assert!(!muted(&s.editor.graph, &id) && s.session.changed);
        }
        // During a first start, only the user can have switched this patch.
        let (mut s, id) = live();
        stop(&mut s);
        open_variant(&mut s, &id);
        let mut applied = applying(&mut s);
        report(&mut s, mute(&id, true, "midi", 0, true));
        s.runtime_toggle(&id, false);
        s.settle_switches(&mut applied);
        assert!(!muted(&applied, &id));
        assert!(muted(&s.editor.graph, &id) && s.session.changed);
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
    #[test]
    fn a_stopped_patch_still_follows_its_controllers_through_undo() {
        let (mut s, id) = live();
        let mut graph = s.editor.graph.clone();
        graph.node_mut(&id).unwrap().name = "Lead".into();
        s.editor.commit(graph, false);
        stop(&mut s);
        assert!(report(&mut s, mute(&id, true, "midi", 0, false)));
        assert!(muted(&s.editor.graph, &id));
        for redo in [false, true] {
            s.history(redo);
            assert!(muted(&s.editor.graph, &id) && s.editor.dirty);
        }
        // A click is a step of its own, which a controller does not rewrite.
        s.runtime_toggle(&id, false);
        assert!(!muted(&s.editor.graph, &id));
        s.history(false);
        assert!(muted(&s.editor.graph, &id));
        assert!(report(&mut s, mute(&id, false, "midi", 0, false)));
        for redo in [true, false] {
            s.history(redo);
            assert!(!muted(&s.editor.graph, &id));
        }
        // The next start takes the board, so nothing waits to be applied.
        assert!(!s.session.changed);
    }
    #[test]
    fn a_restart_of_the_same_patch_keeps_its_controllers() {
        let (mut s, id) = live();
        stop(&mut s);
        let mut applied = applying(&mut s);
        // Made while stopped, but reported after the graph was copied.
        assert!(report(&mut s, mute(&id, true, "midi", 0, false)));
        assert!(muted(&s.editor.graph, &id) && s.session.changed);
        s.settle_switches(&mut applied);
        assert!(muted(&applied, &id) && !s.session.changed);
    }
    #[test]
    fn the_previous_patch_cannot_switch_the_next_one_before_or_during_its_start() {
        for during in [true, false] {
            let (mut s, id) = live();
            stop(&mut s);
            open_variant(&mut s, &id);
            let opened = s.editor.graph.clone();
            // Reports that were waiting when it opened.
            assert!(!report(&mut s, mute(&id, true, "midi", 0, false)));
            assert!(!controller(&mut s, &id, "bypass", true));
            let mut applied = applying(&mut s);
            assert!(!report(&mut s, mute(&id, true, "midi", 0, during)));
            assert!(!s.session.changed);
            s.settle_switches(&mut applied);
            assert!(applied == opened && s.editor.graph == opened);
            assert!(!s.session.changed && !s.editor.dirty && !s.editor.can_undo());

            // From here on the engine runs this patch, with its own mappings.
            s.session.pending = false;
            s.session.hosted = true;
            s.session.committed = Some(applied);
            assert!(report(&mut s, mute(&id, true, "midi", 0, false)));
            agree(&s, &id, true);
            assert!(s.editor.dirty);
        }
    }
    #[test]
    fn a_patch_opened_during_playback_ignores_switches_of_the_one_before_it() {
        for during in [true, false] {
            let (mut s, id) = live();
            let mut next = s.editor.graph.clone();
            next.node_mut(&id).unwrap().name = "Variant".into();
            applying(&mut s);
            s.session.status = Status::Applying;
            s.session.replacing = true;
            // It is still on the board, and stays there if the next one fails.
            assert!(report(&mut s, mute(&id, true, "midi", 0, during)));
            agree(&s, &id, true);

            s.session.pending = false;
            s.session.replacing = false;
            SENT.take();
            s.install_document(next.clone(), Some("Variant".into()));
            assert!(s.editor.graph == next && !s.editor.dirty);
            assert!(!s.session.changed && !s.editor.can_undo());
            // In case the switch was made on the plug-in of the next patch,
            // whose own mappings run by now and must not be ended.
            assert_eq!(SENT.take(), [json!([id, "mute", false])]);

            s.session.hosted = true;
            s.session.status = Status::Live;
            s.session.committed = Some(next);
            assert!(report(&mut s, mute(&id, true, "midi", 0, false)));
            agree(&s, &id, true);
            assert!(s.editor.dirty);
        }
    }
    #[test]
    fn a_patch_keeps_what_its_controllers_switched_if_the_next_one_fails() {
        let (mut s, id) = live();
        applying(&mut s);
        s.session.status = Status::Applying;
        s.session.replacing = true;
        assert!(report(&mut s, mute(&id, true, "midi", 0, true)));

        // The engine has kept the patch, its switches and its mappings.
        s.session.pending = false;
        s.session.replacing = false;
        s.session.status = Status::Live;
        agree(&s, &id, true);
        assert!(s.editor.dirty && !s.session.changed);
        assert!(report(&mut s, mute(&id, false, "midi", 0, false)));
        agree(&s, &id, false);
    }
    #[test]
    fn mappings_last_as_long_as_the_engine_has_their_patch() {
        let (mut s, id) = live();
        stop(&mut s);
        // In a form that only the engine would reject.
        let mappings = json!([{ "id": "previous" }]);
        let graph = &mut s.editor.graph;
        graph.set_metadata("midi_control_bindings", Some(mappings.clone()));
        SENT.take();
        s.publish_mappings();
        assert_eq!(SENT.take(), [mappings]);
        open_variant(&mut s, &id);
        assert_eq!(SENT.take(), [json!([])]);
        // An undo, or a first start that failed.
        s.publish_mappings();
        assert!(SENT.take().is_empty());
    }
    #[test]
    fn review_old_midi_binding_cannot_mute_new_stopped_patch() {
        let (mut s, id) = live();
        s.session.hosted = true;
        s.session.status = Status::Stopped;
        s.session.running = false;
        let mut other = s.editor.graph.clone();
        other.node_mut(&id).unwrap().name = "New preset variant".into();
        s.install_document(other, Some("B".into()));
        assert!(!s.session.hosted && !s.editor.dirty);
        assert!(!muted(&s.editor.graph, &id));
        report(&mut s, mute(&id, true, "midi", 0, false));
        assert!(
            !muted(&s.editor.graph, &id) && !s.editor.dirty,
            "old MIDI switch on B: muted={} dirty={}",
            muted(&s.editor.graph, &id),
            s.editor.dirty
        );
    }
}
