//! Actions behind the MIDI panel and the mapping dialog.
//!
//! `mapping` decides what is valid and what needs a confirmation. This file
//! sends its commands to the engine and commits its changes to the patch.

use super::*;
use crate::{
    midi_control,
    parameters::{Param, Phase, Widget},
};
use mapping::{Command, Reaction};
use rune::ScrollPos;
use std::{cell::Cell, rc::Rc};

const EVENT_MIDI_INPUTS: u32 = 19;
const EVENT_PARAM_METADATA: u32 = 24;
const EVENT_CONTROL_ACTIVITY: u32 = 29;

#[cfg(test)]
thread_local! {
    /// The mappings and switches for the engine, which tests run without.
    pub(super) static SENT: std::cell::RefCell<Vec<Value>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Where the list of the panel is scrolled to. A message takes some of the
/// panel's height for a while. When it gives that back, a list at its end would
/// move down under the pointer.
#[derive(Clone, Default)]
pub struct Place(Rc<Cell<At>>);

#[derive(Clone, Copy, Default)]
struct At {
    /// The height of the panel when the rest was so.
    panel: f32,
    offset: f32,
    room: f32,
    /// How high the list is by itself, with the space around it.
    text: f32,
}

impl Place {
    /// The most that a message takes.
    const MESSAGE: f32 = 66.;

    /// Follows how the list is scrolled in a panel of this height.
    pub(crate) fn follow(&self, panel: f32) -> impl Fn(ScrollPos) + 'static {
        let at = self.0.clone();
        move |now| {
            at.set(At {
                panel,
                offset: now.offset[1],
                room: now.viewport[1],
                ..at.get()
            });
        }
    }

    /// The same for the list itself, which has the height `space` around it.
    pub(crate) fn measure(&self, space: f32) -> impl Fn([f32; 4], &mut Tx) + 'static {
        let at = self.0.clone();
        move |[_, _, _, height], tx| {
            at.set(At {
                text: height + space,
                ..at.get()
            });
            tx.live_only();
        }
    }

    /// The least height of the list that keeps it where it is scrolled to, in a
    /// panel of this height.
    pub(crate) fn held(&self, panel: f32) -> f32 {
        let at = self.0.get();
        let more = panel - at.panel;
        if at.offset > 0.5 && more <= Self::MESSAGE {
            (at.offset + at.room + more).min(at.text + Self::MESSAGE)
        } else {
            0.
        }
    }
}

// Opening the panel and the dialog.
impl State {
    /// Shows the MIDI panel in the sidebar.
    pub fn mapping_panel(&mut self) {
        self.sync_midi();
        self.panel(Panel::Midi);
    }

    /// Starts learning by asking what to control. The selected plug-in's
    /// controls are offered first.
    pub fn learn_control(&mut self) {
        self.sync_midi();
        self.midi.confirm = None;
        let node = self.editor.current().map(|node| node.id.clone());
        self.midi.learn.view = self.start_of_learn(node);
        if let Some(command) = self.midi.learn.choose_target() {
            self.send_learn(command);
        }
        self.open(Dialog::Learn);
    }

    /// Starts learning a control for `target`. The bar at the foot of the window
    /// shows it.
    pub fn learn_target(&mut self, target: mapping::Target) {
        self.sync_midi();
        self.midi.confirm = None;
        let view = self.start_of_learn(Some(target.node_id().to_owned()));
        let midi = &mut self.midi;
        match midi.learn.start(target, &self.editor.graph, &midi.params) {
            Ok(command) => {
                midi.learn.view = view;
                self.send_learn(command);
                self.open(Dialog::Learn);
            }
            Err(error) => self.fail(error),
        }
    }

    /// What learning leads back to, however it ends: the window, or the step of
    /// the settings that started it. Choosing a target comes between the two.
    fn start_of_learn(&self, node: Option<String>) -> mapping::View {
        let before = &self.midi.learn.view;
        if self.dialog != Dialog::Learn {
            return mapping::View {
                node,
                ..Default::default()
            };
        }
        let lists = !self.midi.learn.is_active() && before.editing.is_none();
        mapping::View {
            node,
            listed: before.listed || lists,
            retargeting: false,
            ..before.clone()
        }
    }

    /// Whether the bar at the foot of the window has what is learned: from the
    /// moment that there is a target until it is over. The settings are open
    /// instead where there is a choice among many, of targets or of devices.
    pub fn learning(&self) -> bool {
        use mapping::Phase as Learning;
        let midi = &self.midi;
        let waits = matches!(
            midi.learn.phase(),
            Learning::Listening | Learning::Confirming | Learning::Failed
        );
        waits
            && self.dialog == Dialog::Learn
            && (midi.confirm.as_ref()).is_none_or(mapping::Change::is_learned)
            && (midi.learn.sources(&self.editor.graph, &midi.inputs)).is_empty()
    }

    /// Opens the settings of a mapping.
    pub fn edit_mapping(&mut self, key: mapping::Key) {
        self.cancel_learn();
        self.sync_midi();
        self.midi.confirm = None;
        let rows = self.mapping_rows();
        let binding = mapping::position(&self.editor.graph, &key)
            .and_then(|index| rows.into_iter().nth(index)?.binding);
        if let Some(mapping::Target::Param { node, id }) = binding.map(|binding| binding.target) {
            // The plug-in's own text for the ends of the range.
            self.params.warm(&node, &[id]);
        }
        self.midi.learn.view = mapping::View {
            editing: Some(key),
            ..Default::default()
        };
        self.open(Dialog::Learn);
    }

    /// Leaves the settings of a mapping, for the lists that led there or for the
    /// window.
    pub fn leave_mapping(&mut self) {
        if !self.midi.learn.view.listed {
            return self.dismiss();
        }
        if self.error {
            self.clear_notice();
        }
        self.midi.learn.view = mapping::View {
            listed: true,
            ..Default::default()
        };
    }

    pub fn mapping_rows(&self) -> Vec<mapping::Row> {
        let midi = &self.midi;
        mapping::rows(
            &self.editor.graph,
            &midi.params,
            &midi.inputs,
            &midi.monitor,
        )
    }
}

// Learning.
impl State {
    /// Stops learning. The settings of a mapping stay open. Safe to call at
    /// any time, for example whenever the window loses focus.
    pub fn cancel_learn(&mut self) {
        if !self.midi.learn.is_active() {
            return;
        }
        // Why it had ended is news also after it, and so is anything else that
        // failed while the bar had the place of the message.
        let told =
            self.error && (self.learning() || self.midi.learn.error() == Some(&self.message));
        if let Some(command) = self.midi.learn.cancel() {
            self.send_learn(command);
        }
        if !told {
            self.notice(self.midi.learn.announcement().to_owned());
        }
        self.decline_mapping();
    }

    /// Leaves nothing of the dialog for the next time it opens: no question that
    /// nobody answered, and no mapping whose settings were open.
    pub(super) fn close_learn(&mut self) {
        self.midi.confirm = None;
        self.midi.learn.view = Default::default();
        self.cancel_learn();
    }

    /// Stops learning because of the failure that the message is about. The
    /// dialog stays and says so: a click on its way to an answer would land on
    /// what is behind it.
    pub(crate) fn interrupt_learn(&mut self) {
        if let Some(command) = self.midi.learn.interrupt(&self.message) {
            self.send_learn(command);
        }
        self.forget_learned();
    }

    /// A question about a control that was found goes with its session.
    fn forget_learned(&mut self) {
        if self.midi.learn.phase() == mapping::Phase::Failed {
            self.midi.confirm = None;
        }
    }

    /// Closes the dialog once it has nothing left to show.
    fn close_if_done(&mut self) {
        let midi = &self.midi;
        let view = &midi.learn.view;
        let idle = !midi.learn.is_active() && view.editing.is_none() && !view.listed;
        if idle && midi.confirm.is_none() && self.dialog == Dialog::Learn {
            self.steady.rewind();
            self.dialog = Dialog::None;
        }
    }

    /// Discards the control that was found, or recovers from a failure.
    pub fn retry_learn(&mut self) {
        self.midi.confirm = None;
        // It was about the control that was found.
        let refused = self.midi.learn.phase() == mapping::Phase::Confirming;
        if refused && self.error && self.midi.learn.error() == Some(&self.message) {
            self.clear_notice();
        }
        if let Some(command) = self.midi.learn.retry() {
            self.send_learn(command);
        }
    }

    /// Listens for a new control for a mapping and keeps its settings.
    pub fn relearn_mapping(&mut self, key: &mapping::Key) {
        let midi = &mut self.midi;
        match midi.learn.relearn(&self.editor.graph, &midi.params, key) {
            Ok(command) => self.send_learn(command),
            Err(error) => self.fail(error),
        }
    }

    /// Maps the control that was found, after asking about conflicts.
    pub fn accept_learned(&mut self) {
        let midi = &mut self.midi;
        // The bar shows a refusal as `learn.error()`.
        if let Ok(change) = midi.learn.accept(&self.editor.graph, &midi.params) {
            self.propose_mapping(change);
        }
    }

    pub fn toggle_learn_source(&mut self, identifier: &str) {
        let midi = &mut self.midi;
        midi.learn
            .toggle_source(&self.editor.graph, &midi.inputs, identifier);
    }

    pub fn learn_from_selected(&mut self) {
        let midi = &mut self.midi;
        match midi.learn.start_selected(&self.editor.graph, &midi.inputs) {
            Some(command) => self.send_learn(command),
            None => self.fail("Choose at least one MIDI device."),
        }
    }

    fn send_learn(&mut self, command: Command) {
        let result = match (&self.host, &command) {
            (None, _) => Err("The audio engine is unavailable in this view.".into()),
            (Some(host), Command::Start { sources }) => {
                midi_control::start_midi_learn(sources.clone(), &host.state)
            }
            (Some(host), Command::Retry { token }) => {
                midi_control::retry_midi_learn(*token, &host.state)
            }
            (Some(host), Command::Cancel { token }) => {
                midi_control::cancel_midi_learn(*token, &host.state)
            }
        };
        if let Err(error) = result {
            self.midi.learn.command_failed(&command, &error);
        }
    }
}

// Changing mappings.
impl State {
    pub fn change_mapping(&mut self, key: &mapping::Key, edit: mapping::Edit) {
        let change = mapping::edit(&self.editor.graph, &self.midi.params, key, edit);
        if let Some(change) = self.report(change) {
            self.propose_mapping(change);
        }
    }

    /// Another target for a mapping, with the defaults for that. The one that it has keeps its
    /// settings, unless they need the defaults to work again.
    pub fn retarget_mapping(&mut self, key: &mapping::Key, target: mapping::Target) {
        if mapping::drives(&self.editor.graph, &self.midi.params, key, &target) {
            self.midi.learn.view.retargeting = false;
        } else {
            self.change_mapping(key, mapping::Edit::Target(target));
        }
    }

    pub fn remove_mapping(&mut self, key: &mapping::Key) {
        let change = mapping::remove(&self.editor.graph, &self.midi.params, key);
        if let Some(change) = self.report(change) {
            self.propose_mapping(change);
        }
    }

    pub fn clear_mappings(&mut self) {
        self.cancel_learn();
        self.midi.learn.view = Default::default();
        self.propose_mapping(mapping::clear(&self.editor.graph));
    }

    /// Commits a change, or shows its question in the dialog first.
    pub fn propose_mapping(&mut self, change: mapping::Change) {
        if change.question().is_none() {
            return self.commit_mapping(change);
        }
        self.midi.confirm = Some(change);
        self.open(Dialog::Learn);
    }

    /// Answers the open question with yes.
    pub fn confirm_mapping(&mut self) {
        if let Some(change) = self.midi.confirm.take() {
            self.commit_mapping(change);
            self.close_if_done();
        }
    }

    /// Answers the open question with no.
    pub fn decline_mapping(&mut self) {
        self.midi.confirm = None;
        self.close_if_done();
    }

    /// Publishes a change to the engine and commits it to the patch, without
    /// asking its question. Undoable.
    pub fn commit_mapping(&mut self, change: mapping::Change) {
        self.midi.confirm = None;
        if !self.midi.learn.allows(&change) {
            return self.fail("MIDI learn ended before the mapping was saved. Try again.");
        }
        let mut next = self.editor.graph.clone();
        let applied = change
            .apply(&mut next)
            .and_then(|()| self.send_mappings(&next));
        if let Err(error) = applied {
            self.fail(error);
            // The same words, or the bar would say it twice.
            self.midi.learn.apply_failed(&change, &self.message);
            return;
        }
        // Mappings are already live, so the route need not be applied again.
        self.editor.commit(next, false);
        self.keep_live_mappings();

        if let Some(command) = self.midi.learn.applied(&change) {
            self.send_learn(command);
        }
        let graph = &self.editor.graph;
        let view = &mut self.midi.learn.view;
        view.retargeting = false;
        let editing = view.editing.take();
        view.editing = editing.and_then(|key| {
            if mapping::position(graph, &key).is_some() {
                return Some(key);
            }
            // The control that was learned was its own, so it is among those that
            // were replaced. What took its place has its settings.
            let next = change.focus().filter(|_| change.is_learned())?;
            mapping::key(graph, next)
        });
        self.notice(change.announcement());
        self.close_if_done();
    }

    /// Sends the patch's mappings to the engine. Call this after undo, redo or
    /// anything else that replaces them without applying the route.
    pub fn publish_mappings(&mut self) {
        match self.send_mappings(&self.editor.graph) {
            Ok(()) => self.keep_live_mappings(),
            Err(error) => self.fail(error),
        }
    }

    /// Does nothing until the engine has loaded this patch. The plug-ins it may
    /// still have are another's, and can have the same IDs. The apply that loads
    /// the patch sends its mappings, and `keep_new_mappings` any newer ones.
    fn send_mappings(&self, graph: &Graph) -> Result<(), String> {
        if !self.session.hosted {
            return Ok(());
        }
        let document = graph.to_json();
        self.publish_midi_bindings(midi_control::bindings_from_graph(&document), document)
    }

    /// Ends the mappings of a patch that was replaced while audio is stopped.
    /// The engine keeps its plug-ins, and would keep running these on them. In
    /// an apply the engine ends them itself, when the next patch goes live: if
    /// that fails, the patch and whatever its controllers switched remain.
    pub(super) fn retire_mappings(&self) {
        // Should this fail, they last until the next apply. `follow_switches`
        // and `settle_switches` still keep them off the next patch's board.
        let _ = self.publish_midi_bindings(Value::Array(Vec::new()), Value::Null);
    }

    /// The engine handles this in order with applies and switches.
    fn publish_midi_bindings(&self, bindings: Value, document: Value) -> Result<(), String> {
        #[cfg(test)]
        SENT.with_borrow_mut(|sent| sent.push(bindings.clone()));
        let Some(host) = &self.host else {
            return Ok(());
        };
        midi_control::set_midi_control_bindings(bindings, document, &host.state).map(drop)
    }

    /// The live patch follows, so restoring it does not bring back mappings
    /// the engine no longer runs.
    fn keep_live_mappings(&mut self) {
        if let Some(live) = &mut self.session.committed {
            mapping::copy(&self.editor.graph, live);
        }
    }
}

// Engine events.
impl State {
    /// Feeds one engine event. Returns whether anything visible changed. Call
    /// it after `self.params.ingest`, whose catalogs it reads.
    pub fn on_midi(&mut self, kind: u32, message: &str) -> bool {
        let mut changed = self.sync_catalogs();
        match kind {
            EVENT_MIDI_INPUTS => {
                if let Ok(catalog) = serde_json::from_str::<state::MidiInputCatalogCache>(message) {
                    changed |= self.midi.inputs != catalog.inputs;
                    self.midi.inputs = catalog.inputs;
                }
            }
            EVENT_PARAM_METADATA => changed |= self.refresh_catalog(message),
            _ => {}
        }
        if self.midi.monitor.event(kind, message, Instant::now()) {
            if kind == EVENT_CONTROL_ACTIVITY {
                self.refresh_pickup(message);
            }
            changed = true;
        }
        let bar = self.learning();
        match self.midi.learn.event(kind, message) {
            Reaction::Ignored => return changed,
            Reaction::Changed => self.forget_learned(),
            Reaction::Send(command) => self.send_learn(command),
        }
        if bar && !self.learning() {
            // Too many devices. The settings come back to choose among them.
            self.shown_unasked();
        }
        true
    }

    /// Catches up with whatever arrived before the panel was opened.
    fn sync_midi(&mut self) {
        self.sync_catalogs();
        if let Some(host) = &self.host {
            if let Ok(catalog) = host.state.midi_input_catalog.read() {
                self.midi.inputs.clone_from(&catalog.inputs);
            }
        }
    }

    /// Keeps `midi.params` to the plug-ins whose catalog is complete.
    fn sync_catalogs(&mut self) -> bool {
        let (params, known) = (&self.params, &mut self.midi.params);
        let is_ready = |id: &str| params.phase(id) == Phase::Ready;
        let count = known.len();
        known.retain(|id, _| is_ready(id));
        let mut changed = known.len() != count;
        for node in &self.editor.graph.nodes {
            if node.kind == Kind::Plugin && is_ready(&node.id) && !known.contains_key(&node.id) {
                known.insert(node.id.clone(), catalog(params.for_node(&node.id)));
                changed = true;
            }
        }
        changed
    }

    /// Reads a plug-in's range texts once they arrive.
    fn refresh_catalog(&mut self, message: &str) -> bool {
        #[derive(serde::Deserialize)]
        struct Metadata {
            node_id: String,
        }
        let Ok(Metadata { node_id }) = serde_json::from_str(message) else {
            return false;
        };
        let Some(known) = self.midi.params.get_mut(&node_id) else {
            return false;
        };
        *known = catalog(self.params.for_node(&node_id));
        true
    }

    /// A pickup hint names the parameter's current value.
    fn refresh_pickup(&mut self, message: &str) {
        #[derive(serde::Deserialize)]
        struct Activity {
            binding_id: String,
        }
        let Ok(Activity { binding_id }) = serde_json::from_str(message) else {
            return;
        };
        let target = mapping::target_of(&self.editor.graph, &binding_id);
        let Some(mapping::Target::Param { node, id }) = target else {
            return;
        };
        let known = self.midi.params.get_mut(&node);
        let known = known.and_then(|params| params.iter_mut().find(|param| param.id == id));
        if let (Some(known), Some(param)) = (known, self.params.param(&node, id)) {
            known.current_value_plain = param.text().unwrap_or_default();
        }
    }
}

fn catalog(params: &[Param]) -> Vec<mapping::Param> {
    let text = |text: &String| (!text.is_empty()).then(|| text.clone());
    let params = params.iter().map(|param| mapping::Param {
        id: param.id,
        title: param.name.clone(),
        step_count: param.steps.try_into().unwrap_or(i32::MAX),
        flags: param.flags,
        widget_type: match param.widget {
            Widget::Knob => "Knob",
            Widget::Toggle => "Toggle",
            Widget::Segmented => "Segmented",
            Widget::Dropdown => "Dropdown",
            Widget::Meter => "Meter",
            Widget::Hidden => "Hidden",
            Widget::Bypass => "Bypass",
            Widget::Preset => "Preset",
        }
        .into(),
        is_curated: param.curated,
        current_value_plain: param.text().unwrap_or_default(),
        plain_minimum: text(&param.min_display),
        plain_maximum: text(&param.max_display),
    });
    params.collect()
}
