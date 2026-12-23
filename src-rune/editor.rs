//! Document edits are transactional. View changes never enqueue audio work.
use crate::graph::{Graph, Kind, Node, EXPANSION, MIN_KNOB_ZOOM, NODE_HEIGHT, NODE_WIDTH};
use crate::mapping::Action;
use std::collections::{HashMap, HashSet, VecDeque};

/// Two walks find every node that lies on a path from an audio or MIDI
/// source to at least one output. Rebuild on edits, never on meter ticks.
fn routed_nodes(graph: &Graph) -> HashSet<String> {
    let mut forward: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut reverse: HashMap<&str, Vec<&str>> = HashMap::new();
    for c in &graph.connections {
        forward.entry(&c.source).or_default().push(&c.target);
        reverse.entry(&c.target).or_default().push(&c.source);
    }
    fn walk<'a>(map: &HashMap<&'a str, Vec<&'a str>>, mut stack: Vec<&'a str>) -> HashSet<&'a str> {
        let mut seen = HashSet::new();
        while let Some(id) = stack.pop() {
            if seen.insert(id) {
                if let Some(next) = map.get(id) {
                    stack.extend(next.iter().copied());
                }
            }
        }
        seen
    }
    let start = graph
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, Kind::Input | Kind::Midi))
        .map(|n| n.id.as_str());
    let end = graph
        .nodes
        .iter()
        .filter(|n| n.kind == Kind::Output)
        .map(|n| n.id.as_str());
    let sources = walk(&forward, start.collect());
    let outputs = walk(&reverse, end.collect());
    sources
        .intersection(&outputs)
        .map(|s| (*s).to_owned())
        .collect()
}

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub zoom: f32, // zero means fit, including after a window resize
    pub x: f32,
    pub y: f32,
}
impl Camera {
    pub fn resolve(self, graph: &Graph, w: f32, h: f32) -> Self {
        if self.zoom > 0.0 {
            return self;
        }
        let mut left = f32::INFINITY;
        let mut top = f32::INFINITY;
        let mut right = f32::NEG_INFINITY;
        let mut bottom = f32::NEG_INFINITY;
        let mut expanded_top = f32::INFINITY;
        let mut expanded_bottom = f32::NEG_INFINITY;
        for n in &graph.nodes {
            left = left.min(n.x);
            top = top.min(n.y);
            right = right.max(n.x + NODE_WIDTH);
            bottom = bottom.max(n.y + NODE_HEIGHT);
            let extra = if n.kind == Kind::Plugin {
                EXPANSION
            } else {
                0.
            };
            expanded_top = expanded_top.min(n.y - extra);
            expanded_bottom = expanded_bottom.max(n.y + NODE_HEIGHT + extra);
        }
        if !left.is_finite() {
            return Self {
                zoom: 1.,
                ..Default::default()
            };
        }
        let horizontal = (w - 96.) / (right - left);
        let expanded = horizontal.min((h - 116.) / (expanded_bottom - expanded_top));
        let zoom = if expanded >= MIN_KNOB_ZOOM {
            (top, bottom) = (expanded_top, expanded_bottom);
            expanded.min(1.05)
        } else {
            horizontal
                .min((h - 116.) / (bottom - top))
                .clamp(0.10, MIN_KNOB_ZOOM - 0.001)
        };
        Self {
            zoom,
            x: (w - (right + left) * zoom) * 0.5,
            y: (h - (bottom + top) * zoom) * 0.5,
        }
    }
    pub fn scale_at(&mut self, x: f32, y: f32, factor: f32) {
        let next = (self.zoom * factor).clamp(0.10, 2.0);
        self.x = x - (x - self.x) * next / self.zoom;
        self.y = y - (y - self.y) * next / self.zoom;
        self.zoom = next;
    }
    pub fn project(self, x: f32, y: f32) -> (f32, f32) {
        (x * self.zoom + self.x, y * self.zoom + self.y)
    }
}

#[derive(Clone)]
struct Change {
    graph: Graph,
    audio: bool,
    /// The bypass and mute switches this step itself made.
    switched: Vec<(String, Action)>,
}

pub fn switch(node: &mut Node, action: Action) -> &mut bool {
    match action {
        Action::Bypass => &mut node.bypassed,
        Action::Mute => &mut node.muted,
    }
}

fn switched(before: &Graph, after: &Graph) -> Vec<(String, Action)> {
    let mut found = Vec::new();
    for node in after.nodes.iter().filter(|n| n.kind == Kind::Plugin) {
        let Some(old) = before.node(&node.id) else {
            continue;
        };
        if old.bypassed != node.bypassed {
            found.push((node.id.clone(), Action::Bypass));
        }
        if old.muted != node.muted {
            found.push((node.id.clone(), Action::Mute));
        }
    }
    found
}

/// Writes a live switch into the steps on one side of the current graph,
/// nearest first. `path` is the plug-in there, or `None` if it was removed.
fn carry<'a>(
    steps: impl Iterator<Item = &'a mut Change>,
    id: &str,
    action: Action,
    value: bool,
    mut path: Option<String>,
) {
    for step in steps {
        if step.switched.iter().any(|(n, a)| n == id && *a == action) {
            return;
        }
        let Some(node) = step.graph.node_mut(id) else {
            // Removed on the board, but live until the route is applied.
            if path.is_none() {
                continue;
            }
            return;
        };
        if node.kind != Kind::Plugin || path.as_ref().is_some_and(|p| *p != node.path) {
            return;
        }
        if path.is_none() {
            path = Some(node.path.clone());
        }
        *switch(node, action) = value;
    }
}

/// A controller's switch, reported while the engine was taking a graph that
/// had been copied before it.
pub struct LateSwitch {
    pub id: String,
    pub action: Action,
    pub value: bool,
    /// The engine had accepted that graph already and keeps the switch in it.
    pub kept: bool,
}

/// The late switches of one apply, the last of each kind.
#[derive(Default)]
pub struct Late {
    generation: u64,
    switches: Vec<LateSwitch>,
    /// The revision at which a switch was the only reason to apply again.
    reapply: Option<u64>,
}

impl Late {
    /// `alone` holds the revision if nothing else has asked for an apply yet.
    pub fn add(&mut self, generation: u64, late: LateSwitch, alone: Option<u64>) {
        if self.generation != generation {
            *self = Self {
                generation,
                ..Default::default()
            };
        }
        self.switches
            .retain(|s| s.action != late.action || s.id != late.id);
        self.switches.push(late);
        self.reapply = self.reapply.or(alone);
    }
}

pub struct Editor {
    pub graph: Graph,
    pub selected: Vec<String>,
    pub cable: Option<(String, String)>,
    pub patching: Option<String>,
    pub cursor: Option<(f32, f32)>,
    pub camera: Camera,
    pub viewport: std::cell::Cell<(f32, f32)>,
    pub dirty: bool,
    pub revision: u64,
    pub plugin_revision: u64,
    pub initial: bool,
    saved: Graph,
    routed: HashSet<String>,
    /// Something undo cannot take back, so matching `saved` proves nothing: a
    /// plug-in changed its own settings, or the saved file is gone.
    plugin_changed: bool,
    undo: VecDeque<Change>,
    redo: Vec<Change>,
    drag: Option<Graph>,
    /// The number of the last request for each switch sent to the engine.
    requests: HashMap<(String, Action), u64>,
    pub late: Late,
}

impl Default for Editor {
    fn default() -> Self {
        let graph = Graph::starter(1, 2);
        Self {
            routed: routed_nodes(&graph),
            saved: graph.clone(),
            graph,
            selected: vec![],
            cable: None,
            patching: None,
            cursor: None,
            camera: Camera::default(),
            viewport: (900., 600.).into(),
            dirty: false,
            revision: 0,
            plugin_revision: 0,
            initial: true,
            plugin_changed: false,
            undo: VecDeque::new(),
            redo: vec![],
            drag: None,
            requests: HashMap::new(),
            late: Late::default(),
        }
    }
}

impl Editor {
    pub fn load(&mut self, graph: Graph) {
        let revision = self.revision + 1;
        *self = Self {
            routed: routed_nodes(&graph),
            saved: graph.clone(),
            graph,
            revision,
            initial: false,
            ..Default::default()
        };
    }
    /// The document as it was last loaded or saved.
    pub fn saved(&self) -> &Graph {
        &self.saved
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn history_removes_plugin(&self, redo: bool) -> bool {
        let Some(change) = (if redo {
            self.redo.last()
        } else {
            self.undo.back()
        }) else {
            return false;
        };
        self.graph.nodes.iter().any(|n| {
            n.kind == Kind::Plugin
                && change
                    .graph
                    .node(&n.id)
                    .is_none_or(|other| other.path != n.path)
        })
    }
    pub fn current(&self) -> Option<&Node> {
        self.graph.node(self.selected.last()?)
    }
    pub fn select(&mut self, id: &str, additive: bool) {
        if !additive {
            self.selected.clear();
        }
        if let Some(index) = self.selected.iter().position(|v| v == id) {
            self.selected.remove(index);
        } else if self.graph.node(id).is_some() {
            self.selected.push(id.to_owned());
        }
        self.cable = None;
    }
    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.cable = None;
        self.patching = None;
        self.cursor = None;
    }
    pub fn select_cable(&mut self, source: String, target: String) {
        self.clear_selection();
        self.cable = Some((source, target));
    }
    pub fn fit(&mut self) {
        self.camera = Camera::default();
    }
    pub fn resolved(&self) -> Camera {
        let (w, h) = self.viewport.get();
        self.camera.resolve(&self.graph, w, h)
    }
    /// Routing lists include nodes outside the rendered viewport. Bring one
    /// back into reach without disrupting the user's zoom or a visible patch.
    pub fn reveal_selection(&mut self) {
        let Some(node) = self.current() else { return };
        let (w, h) = self.viewport.get();
        let mut c = self.resolved();
        let (cx, cy) = c.project(node.x + NODE_WIDTH / 2., node.y + NODE_HEIGHT / 2.);
        let pad_x = (NODE_WIDTH * c.zoom / 2. + 16.).min(w * 0.45);
        let pad_y = (NODE_HEIGHT * c.zoom / 2. + 16.).min(h * 0.45);
        if cx < pad_x || cy < pad_y || cx > w - pad_x || cy > h - pad_y {
            c.x += w / 2. - cx;
            c.y += h / 2. - cy;
            self.camera = c;
        }
    }
    pub fn zoom(&mut self, factor: f32) {
        let (w, h) = self.viewport.get();
        self.camera = self.resolved();
        self.camera.scale_at(w / 2., h / 2., factor);
    }
    pub fn start_drag(&mut self, id: &str) {
        if !self.selected.iter().any(|s| s == id) {
            self.select(id, false);
        }
        self.camera = self.resolved();
        self.drag = Some(self.graph.clone());
    }
    pub fn move_drag(&mut self, dx: f32, dy: f32) {
        let Some(before) = &self.drag else { return };
        for id in &self.selected {
            if let (Some(old), Some(node)) = (before.node(id), self.graph.node_mut(id)) {
                node.x = (old.x + dx / self.camera.zoom).clamp(-100_000., 100_000.);
                node.y = (old.y + dy / self.camera.zoom).clamp(-100_000., 100_000.);
            }
        }
    }
    pub fn end_drag(&mut self, cancel: bool) {
        let Some(start) = self.drag.take() else {
            return;
        };
        // A drag owns positions only. A plug-in may have been muted, by a
        // controller or a key, while it was held.
        let mut before = self.graph.clone();
        for node in &mut before.nodes {
            if let Some(old) = start.node(&node.id) {
                (node.x, node.y) = (old.x, old.y);
            }
        }
        if cancel {
            self.graph = before;
        } else if self.graph != before {
            self.checkpoint(before, false);
        }
    }
    /// The UI has asked the engine for a switch, as the request `number`.
    pub fn requested(&mut self, id: &str, action: Action, number: u64) {
        self.requests.insert((id.to_owned(), action), number);
    }
    /// Whether the UI asked for something else after the engine made a switch
    /// it now reports. `handled` is the last request the engine had seen by
    /// then. The newer request is still on its way and has the last word.
    pub fn overtaken(&self, id: &str, action: Action, handled: Option<u64>) -> bool {
        let asked = self.requests.get(&(id.to_owned(), action));
        handled
            .zip(asked)
            .is_some_and(|(done, asked)| done < *asked)
    }
    /// Takes the late switches of the apply `generation`, and whether they
    /// are the only reason to apply again.
    pub fn take_late(&mut self, generation: u64) -> (Vec<LateSwitch>, bool) {
        let late = std::mem::take(&mut self.late);
        if late.generation != generation {
            return (vec![], false);
        }
        (late.switches, late.reapply == Some(self.revision))
    }
    /// The engine reports that a plug-in was bypassed or muted. A controller
    /// does this without an edit, so there is nothing to undo. The new value
    /// holds in history too, as far as the nearest step that switched it.
    /// Returns whether the current graph changed.
    pub fn follow_switch(&mut self, id: &str, action: Action, value: bool) -> bool {
        let path = match self.graph.node(id) {
            Some(node) if node.kind != Kind::Plugin => return false,
            node => node.map(|n| n.path.clone()),
        };
        carry(self.undo.iter_mut().rev(), id, action, value, path.clone());
        carry(self.redo.iter_mut().rev(), id, action, value, path);
        self.graph
            .node_mut(id)
            .is_some_and(|n| std::mem::replace(switch(n, action), value) != value)
    }
    fn changed(&mut self) {
        self.routed = routed_nodes(&self.graph);
        self.initial = false;
        self.revision += 1;
        self.dirty = self.plugin_changed || !self.graph.same_document(&self.saved);
        self.selected.retain(|id| self.graph.node(id).is_some());
        self.cable = None;
        self.patching = None;
        self.cursor = None;
    }
    fn checkpoint(&mut self, before: Graph, audio: bool) {
        if self.undo.len() >= 64 {
            self.undo.pop_front();
        }
        self.undo.push_back(Change {
            switched: switched(&before, &self.graph),
            graph: before,
            audio,
        });
        self.redo.clear();
        self.changed();
    }
    pub fn commit(&mut self, next: Graph, audio: bool) {
        if self.graph == next {
            return;
        }
        let before = std::mem::replace(&mut self.graph, next);
        self.checkpoint(before, audio);
    }
    pub fn history(&mut self, redo: bool) -> bool {
        let Some(change) = (if redo {
            self.redo.pop()
        } else {
            self.undo.pop_back()
        }) else {
            return false;
        };
        let before = std::mem::replace(&mut self.graph, change.graph);
        self.graph.inherit_plugin_states(&before);
        let inverse = Change {
            graph: before,
            audio: change.audio,
            switched: change.switched,
        };
        if redo {
            self.undo.push_back(inverse);
        } else {
            self.redo.push(inverse);
        }
        self.changed();
        change.audio
    }
    pub fn touch_plugin(&mut self) {
        self.plugin_changed = true;
        self.dirty = true;
        self.plugin_revision += 1;
    }
    /// The file behind this document was deleted, or something else changed it,
    /// so this may be the only copy.
    /// It stays unsaved until a save that starts after this, or another load.
    pub fn lose_file(&mut self) {
        // The new revision keeps an earlier save from passing for a later one.
        self.touch_plugin();
    }
    pub fn mark_saved(&mut self, captured: Graph, revision: u64, plugin_revision: u64) {
        self.saved = captured;
        self.plugin_changed = self.plugin_revision != plugin_revision;
        if self.revision == revision && !self.plugin_changed && self.drag.is_none() {
            self.graph = self.saved.clone();
            self.dirty = false;
        } else {
            self.graph.inherit_plugin_states(&self.saved);
            self.dirty = self.plugin_changed || !self.graph.same_document(&self.saved);
        }
    }
    pub fn remove_selection(&mut self) -> Result<(), String> {
        let mut next = self.graph.clone();
        if let Some((a, b)) = &self.cable {
            if !next.disconnect(a, b) {
                return Err("Cable no longer exists.".into());
            }
        } else if self.selected.is_empty() {
            return Err("Select a cable or node to remove.".into());
        } else {
            for id in &self.selected {
                if next.is_last_io(id) {
                    return Err(
                        "Keep one input and one output. Change the channel in the inspector."
                            .into(),
                    );
                }
                // Preserve the signal path when removing one serial effect.
                let serial = if self.selected.len() == 1
                    && next.node(id).is_some_and(|n| n.kind == Kind::Plugin)
                {
                    let inputs: Vec<_> = next
                        .connections
                        .iter()
                        .filter(|c| !c.midi && c.target == *id)
                        .collect();
                    let outputs: Vec<_> = next
                        .connections
                        .iter()
                        .filter(|c| !c.midi && c.source == *id)
                        .collect();
                    if inputs.len() == 1 && outputs.len() == 1 {
                        // Compose the two channel maps. In particular, the
                        // starter mic must still reach both ears after an
                        // effect has been inserted and then taken out.
                        let incoming = next.channel_pairs(inputs[0]);
                        let outgoing = next.channel_pairs(outputs[0]);
                        let mut pairs = Vec::new();
                        for (input, via) in incoming {
                            for &(middle, output) in &outgoing {
                                if middle == via {
                                    pairs.push((input, output));
                                }
                            }
                        }
                        Some((inputs[0].source.clone(), outputs[0].target.clone(), pairs))
                    } else {
                        None
                    }
                } else {
                    None
                };
                if !next.remove(id) {
                    return Err("This node cannot be removed.".into());
                }
                if let Some((a, b, pairs)) = serial {
                    if !pairs.is_empty()
                        && !next
                            .connections
                            .iter()
                            .any(|c| c.source == a && c.target == b)
                    {
                        next.connect(&a, &b)?;
                        next.set_channel_pairs(&a, &b, &pairs)?;
                    }
                }
            }
        }
        self.commit(next, true);
        self.clear_selection();
        Ok(())
    }
    pub fn has_path(&self) -> bool {
        !self.routed.is_empty()
    }
    pub fn routed(&self, id: &str) -> bool {
        self.routed.contains(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_branch_needs_both_a_source_and_a_sink() {
        let mut e = Editor::default();
        let mut graph = e.graph.clone();
        let id = graph.add_plugin("D:/fx.vst3", "Tint").unwrap();
        let from = graph.connections[0].source.clone();
        let to = graph.connections[0].target.clone();
        graph.connect(&from, &id).unwrap();
        e.commit(graph.clone(), true);
        assert!(e.has_path() && !e.routed(&id));
        graph.connect(&id, &to).unwrap();
        e.commit(graph, true);
        assert!(e.routed(&id));
        e.history(false);
        assert!(!e.routed(&id));
    }
    #[test]
    fn a_drag_is_one_undo_and_no_audio_transaction() {
        let mut e = Editor::default();
        let id = e.graph.nodes[0].id.clone();
        let before = e.graph.clone();
        e.start_drag(&id);
        for n in 0..500 {
            e.move_drag(n as f32, 42.);
        }
        e.end_drag(false);
        assert_ne!(e.graph, before);
        assert!(!e.history(false));
        assert_eq!(e.graph, before);
        assert!(!e.dirty && !e.can_undo());
        assert!(!e.history(true));
        assert!(e.dirty);
    }
    #[test]
    fn live_topology_undo_preserves_earlier_edits_and_save_order() {
        let mut e = Editor::default();
        let mut graph = e.graph.clone();
        let id = graph.insert_plugin("D:/fx.vst3", "example", None).unwrap();
        e.commit(graph.clone(), true);
        let request = e.revision;
        e.select(&id, false);
        e.remove_selection().unwrap();
        assert!(e.has_path());
        assert_eq!(
            e.graph.channel_pairs(&e.graph.connections[0]),
            [(0, 0), (0, 1)]
        );
        e.mark_saved(graph.clone(), request, 0);
        assert!(e.dirty);
        assert!(e.history(false));
        assert!(e.graph.same_document(&graph));
        assert!(!e.dirty);
    }
    #[test]
    fn save_never_clobbers_in_flight_changes_or_restores_old_blob_on_undo() {
        let mut e = Editor::default();
        let mut original = e.graph.clone();
        let id = original
            .insert_plugin("D:/test.vst3", "Gain", None)
            .unwrap();
        e.load(original.clone());
        let mut moved = e.graph.clone();
        moved.node_mut(&id).unwrap().x += 32.;
        e.commit(moved, false);
        let mut captured = e.graph.clone();
        captured
            .node_mut(&id)
            .unwrap()
            .set_metadata("state", Some(serde_json::json!("AA==")));
        let request = (e.revision, e.plugin_revision);
        e.touch_plugin();
        e.graph.node_mut(&id).unwrap().muted = true;
        assert_eq!(request.0, e.revision);
        e.mark_saved(captured, request.0, request.1);
        assert!(e.dirty && e.graph.node(&id).unwrap().muted);
        e.history(false);
        assert_eq!(
            e.graph.node(&id).unwrap().metadata("state").unwrap(),
            "AA=="
        );
        assert_eq!(e.graph.node(&id).unwrap().x, original.node(&id).unwrap().x);
        assert!(e.dirty);
    }

    fn with_plugin() -> (Editor, String) {
        let mut e = Editor::default();
        let mut graph = e.graph.clone();
        let id = graph.insert_plugin("D:/fx.vst3", "Gain", None).unwrap();
        e.load(graph);
        (e, id)
    }
    fn edit(e: &mut Editor, id: &str, audio: bool, change: impl FnOnce(&mut Node)) {
        let mut graph = e.graph.clone();
        change(graph.node_mut(id).unwrap());
        e.commit(graph, audio);
    }
    fn muted(e: &Editor, id: &str) -> bool {
        e.graph.node(id).unwrap().muted
    }

    #[test]
    fn a_controller_switch_survives_undo_and_redo_of_other_edits() {
        let (mut e, id) = with_plugin();
        edit(&mut e, &id, false, |n| n.name = "Lead".into());
        edit(&mut e, &id, false, |n| n.x += 40.);
        edit(&mut e, &id, false, |n| n.y += 40.);
        e.history(false);
        assert!(e.follow_switch(&id, Action::Mute, true));
        assert!(e.follow_switch(&id, Action::Bypass, true));
        assert!(!e.follow_switch(&id, Action::Mute, true));
        for redo in [false, false, true, true, true] {
            assert!(!e.history(redo));
            let node = e.graph.node(&id).unwrap();
            assert!(node.muted && node.bypassed);
        }
        assert!(!e.can_redo());
    }
    #[test]
    fn a_controller_switch_does_not_erase_the_undo_of_a_ui_toggle() {
        let (mut e, id) = with_plugin();
        edit(&mut e, &id, false, |n| n.name = "Lead".into());
        edit(&mut e, &id, true, |n| n.muted = true);
        edit(&mut e, &id, false, |n| n.x += 40.);
        // Passing through the old value must not merge the two sides.
        e.follow_switch(&id, Action::Mute, false);
        e.follow_switch(&id, Action::Mute, true);
        // The other switch was not part of that toggle.
        e.follow_switch(&id, Action::Bypass, true);
        assert!(!e.history(false) && muted(&e, &id));
        assert!(e.history(false) && !muted(&e, &id));
        assert!(e.graph.node(&id).unwrap().bypassed);
        // Nor may a switch on this side of the toggle change its redo.
        e.follow_switch(&id, Action::Mute, true);
        e.follow_switch(&id, Action::Mute, false);
        assert!(!e.history(false) && !muted(&e, &id));
        assert!(!e.history(true) && !muted(&e, &id));
        assert!(e.history(true) && muted(&e, &id));
    }
    #[test]
    fn a_switch_during_a_drag_outlives_it() {
        for cancel in [true, false] {
            let (mut e, id) = with_plugin();
            let x = e.graph.node(&id).unwrap().x;
            e.start_drag(&id);
            e.move_drag(50., 0.);
            assert!(e.follow_switch(&id, Action::Mute, true));
            e.move_drag(90., 0.);
            e.end_drag(cancel);
            assert!(muted(&e, &id));
            assert_eq!(e.can_undo(), !cancel);
            if !cancel {
                assert!(e.graph.node(&id).unwrap().x > x);
                assert!(!e.history(false));
            }
            assert!(muted(&e, &id));
            assert_eq!(e.graph.node(&id).unwrap().x, x);
        }
    }
    #[test]
    fn cancelling_a_drag_keeps_a_toggle_made_with_the_keyboard() {
        let (mut e, id) = with_plugin();
        e.start_drag(&id);
        edit(&mut e, &id, true, |n| n.muted = true);
        e.end_drag(true);
        assert!(muted(&e, &id));
        assert!(e.history(false) && !muted(&e, &id));
    }
    #[test]
    fn a_controller_switch_stays_with_its_own_instance() {
        let (mut e, id) = with_plugin();
        let mut graph = e.graph.clone();
        let other = graph.insert_plugin("D:/fx.vst3", "Gain", None).unwrap();
        e.commit(graph, true);
        edit(&mut e, &id, true, |n| n.path = "D:/other.vst3".into());
        edit(&mut e, &id, false, |n| n.x += 40.);
        assert!(!e.follow_switch("gone", Action::Mute, true));
        assert!(e.follow_switch(&id, Action::Mute, true));
        e.history(false);
        assert!(muted(&e, &id) && !muted(&e, &other));
        e.history(false);
        assert_eq!(e.graph.node(&id).unwrap().path, "D:/fx.vst3");
        assert!(!muted(&e, &id) && !muted(&e, &other));
    }
    #[test]
    fn a_plugin_muted_while_its_removal_is_applied_comes_back_muted() {
        let (mut e, id) = with_plugin();
        e.select(&id, false);
        e.remove_selection().unwrap();
        assert!(!e.follow_switch(&id, Action::Mute, true));
        assert!(e.history(false) && muted(&e, &id));
    }
    #[test]
    fn a_report_is_overtaken_by_any_later_request_for_the_same_switch() {
        let (mut e, id) = with_plugin();
        assert!(!e.overtaken(&id, Action::Mute, Some(0)));
        // Two opposite toggles, however close together.
        e.requested(&id, Action::Mute, 4);
        e.requested(&id, Action::Mute, 5);
        for (handled, overtaken) in [
            (Some(3), true),
            (Some(4), true),
            (Some(5), false),
            (Some(6), false),
            (None, false),
        ] {
            assert_eq!(e.overtaken(&id, Action::Mute, handled), overtaken);
            assert!(!e.overtaken(&id, Action::Bypass, handled));
            assert!(!e.overtaken("other", Action::Mute, handled));
        }
        let graph = e.graph.clone();
        e.load(graph);
        assert!(!e.overtaken(&id, Action::Mute, Some(3)));
    }
    #[test]
    fn late_switches_belong_to_one_apply_and_keep_the_last_value() {
        let (mut e, id) = with_plugin();
        let late = |action, value| LateSwitch {
            id: id.clone(),
            action,
            value,
            kept: value,
        };
        e.late.add(1, late(Action::Bypass, true), Some(e.revision));
        e.late.add(2, late(Action::Mute, true), Some(e.revision));
        e.late.add(2, late(Action::Bypass, true), None);
        e.late.add(2, late(Action::Mute, false), None);
        let (switches, alone) = e.take_late(2);
        let found: Vec<_> = switches.iter().map(|s| (s.action, s.value)).collect();
        assert_eq!(found, [(Action::Bypass, true), (Action::Mute, false)]);
        assert!(alone && e.take_late(2).0.is_empty());

        // An edit since then is another reason to apply.
        e.late.add(3, late(Action::Mute, true), Some(e.revision));
        edit(&mut e, &id, true, |n| n.bypassed = true);
        assert!(!e.take_late(3).1);
        e.late.add(4, late(Action::Mute, true), Some(e.revision));
        assert!(e.take_late(5).0.is_empty() && e.take_late(4).0.is_empty());
    }

    #[test]
    fn a_deleted_file_leaves_the_patch_unsaved_through_history() {
        let (mut e, id) = with_plugin();
        edit(&mut e, &id, false, |n| n.name = "Lead".into());
        e.history(false);
        assert!(!e.dirty, "the file still holds this patch");
        e.lose_file();
        assert!(e.dirty);

        // The reported case: move a card, then undo it.
        e.start_drag(&id);
        e.move_drag(50., 0.);
        e.end_drag(false);
        e.history(false);
        assert!(e.graph.same_document(e.saved()) && e.dirty);
        e.history(true);
        assert!(e.dirty);
        e.history(false);
        e.start_drag(&id);
        e.move_drag(50., 0.);
        e.end_drag(true);
        assert!(e.dirty);
        e.touch_plugin();
        edit(&mut e, &id, true, |n| n.muted = true);
        e.history(false);
        assert!(e.graph.same_document(e.saved()) && e.dirty);
    }
    #[test]
    fn only_a_save_made_after_the_deletion_or_a_load_ends_it() {
        let (mut e, id) = with_plugin();
        let stale = (e.graph.clone(), e.revision, e.plugin_revision);
        e.lose_file();
        e.mark_saved(stale.0, stale.1, stale.2);
        assert!(e.dirty);
        edit(&mut e, &id, false, |n| n.x += 40.);
        e.history(false);
        assert!(e.dirty);

        // Edits made during the new save are unsaved, but undo reaches a file.
        let save = (e.graph.clone(), e.revision, e.plugin_revision);
        edit(&mut e, &id, false, |n| n.x += 40.);
        e.mark_saved(save.0, save.1, save.2);
        assert!(e.dirty);
        e.history(false);
        assert!(!e.dirty);

        e.lose_file();
        e.load(e.graph.clone());
        assert!(!e.dirty);
        edit(&mut e, &id, false, |n| n.x += 40.);
        e.history(false);
        assert!(!e.dirty);
    }
    #[test]
    fn leaving_a_patch_whose_file_was_deleted_offers_to_save_it() {
        use crate::app::{Dialog, State};
        let (editor, id) = with_plugin();
        let mut s = State {
            editor,
            ..State::default()
        };
        s.editor.lose_file();
        edit(&mut s.editor, &id, false, |n| n.x += 40.);
        s.editor.history(false);
        s.request_document(None);
        assert_eq!(s.dialog, Dialog::Discard);
        assert!(s.editor.graph.node(&id).is_some());
        s.replace_document(None);
        assert!(s.editor.graph.node(&id).is_none() && !s.editor.dirty);

        // A blank patch never had a file and has nothing to lose.
        s.request_document(None);
        assert_eq!(s.dialog, Dialog::None);
    }

    #[test]
    fn zoom_keeps_the_point_under_the_pointer_still() {
        let mut camera = Camera {
            zoom: 0.75,
            x: -80.,
            y: 33.,
        };
        let point = camera.project(157., 400.);
        camera.scale_at(point.0, point.1, 1.4);
        assert!((camera.project(157., 400.).0 - point.0).abs() < 0.001);
    }
}
