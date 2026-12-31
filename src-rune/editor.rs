//! Document edits are transactional. View changes never enqueue audio work.
use crate::graph::{Connection, Graph, Kind, Node, MIN_KNOB_ZOOM};
use crate::mapping::Action;
use std::collections::{HashMap, HashSet, VecDeque};

/// Two walks find every node that lies on a path from an audio or MIDI
/// source to at least one output. Rebuild on edits, never on meter ticks.
fn routed_nodes(graph: &Graph) -> HashSet<String> {
    on_paths(graph, |_| true)
}
/// The same over some of the cables.
fn on_paths(graph: &Graph, takes: impl Fn(&Connection) -> bool) -> HashSet<String> {
    let mut forward: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut reverse: HashMap<&str, Vec<&str>> = HashMap::new();
    for c in graph.connections.iter().filter(|c| takes(c)) {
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

/// What a fitted patch leaves free at each side, for the jacks and a little
/// air, and above and below it. The dock can need more than that below.
pub const FIT_SIDE: f32 = 21.5;
pub const FIT_END: f32 = 58.;
/// The same on a board of this width. The narrowest have more use for the room.
fn fit_side(w: f32) -> f32 {
    FIT_SIDE.min(w / 8.)
}
/// The smallest view that one can zoom out to, and the smallest that shows a
/// whole patch: a dozen cards on the strip of a board that is left beside the
/// panel in the smallest window at 150 %.
const LEAST_ZOOM: f32 = 0.1;
const LEAST_FIT: f32 = 0.01;

/// What lies over a board, for a fitted patch to stay clear of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cover {
    /// The height taken along the whole upper edge.
    pub head: f32,
    /// The height taken along the whole lower edge.
    pub foot: f32,
    /// The top left of what is taken in the lower right corner, if anything.
    pub corner: Option<(f32, f32)>,
}
impl Default for Cover {
    fn default() -> Self {
        Self {
            head: FIT_END,
            foot: FIT_END,
            corner: None,
        }
    }
}
/// The largest view of `cards`, each `[left, top, right, bottom]`, that stays
/// clear of `cover`. It is in the middle, or as near to that as `cover` lets it.
fn fitted(cards: &[[f32; 4]], w: f32, h: f32, cover: Cover, most: f32) -> Camera {
    // How much smaller than 100% something must be to have this room.
    let need = |size: f32, room: f32| size / room.max(1.);
    let least = |i: usize| cards.iter().map(|c| c[i]).fold(f32::INFINITY, f32::min);
    let end = |i: usize, which: &dyn Fn(&[f32; 4]) -> bool| {
        let ends = cards.iter().filter(|c| which(c)).map(|c| c[i]);
        ends.fold(f32::NEG_INFINITY, f32::max)
    };
    let (left, top) = (least(0), least(1));
    let (right, bottom) = (end(2, &|_| true), end(3, &|_| true));
    let whole = (1. / most)
        .max(need(right - left, w - 2. * fit_side(w)))
        .max(need(bottom - top, h - cover.head - cover.foot));
    let (x, y) = cover.corner.unwrap_or((w, h));
    // Every card is left of the corner or above it. The ones further right are
    // above it, and each card can be the last that is not.
    let splits = cards.iter().map(|c| c[2]).chain([f32::NEG_INFINITY]);
    let views = splits.map(|split| {
        let beside = end(2, &|c| c[2] <= split);
        let above = end(3, &|c| c[2] > split);
        let need = whole
            .max(need(beside - left, x - fit_side(w)))
            .max(need(above - top, y - cover.head));
        let zoom = (1. / need).max(LEAST_FIT);
        let middle_x = (w - (right + left) * zoom) * 0.5;
        let middle_y = (h - (bottom + top) * zoom) * 0.5;
        let view = Camera {
            zoom,
            x: middle_x.min(x - beside * zoom),
            y: middle_y
                .max(cover.head - top * zoom)
                .min(h - cover.foot - bottom * zoom)
                .min(y - above * zoom),
        };
        (view, (middle_x - view.x).hypot(middle_y - view.y))
    });
    let best = views.max_by(|(a, a_off), (b, b_off)| {
        let size = a.zoom.total_cmp(&b.zoom);
        size.then(b_off.total_cmp(a_off))
    });
    best.unwrap_or_default().0
}

/// The edges of the cards at this zoom.
fn cards(graph: &Graph, zoom: f32) -> Vec<[f32; 4]> {
    graph.nodes.iter().map(|n| n.rect(zoom)).collect()
}

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub zoom: f32, // zero means fit, including after a window resize
    pub x: f32,
    pub y: f32,
}
impl Camera {
    pub fn resolve(self, graph: &Graph, w: f32, h: f32, cover: Cover) -> Self {
        if self.zoom > 0.0 {
            return self;
        }
        if graph.nodes.is_empty() {
            return Self {
                zoom: 1.,
                ..Default::default()
            };
        }
        // A plug-in's card is lower without its knobs, so that can fit larger.
        let below = MIN_KNOB_ZOOM - 0.001;
        let full = fitted(&cards(graph, 1.), w, h, cover, 1.05);
        if full.zoom >= MIN_KNOB_ZOOM {
            return full;
        }
        fitted(&cards(graph, below), w, h, cover, below)
    }
    /// The view of the whole patch in this much room, with the cards as they are
    /// at `zoom`.
    pub fn around(graph: &Graph, zoom: f32, w: f32, h: f32) -> Self {
        if graph.nodes.is_empty() {
            return Self {
                zoom: 1.,
                ..Default::default()
            };
        }
        fitted(&cards(graph, zoom), w, h, Cover::default(), 1.05)
    }
    pub fn scale_at(&mut self, x: f32, y: f32, factor: f32) {
        let next = (self.zoom * factor).clamp(LEAST_ZOOM.min(self.zoom), 2.0);
        self.x = x - (x - self.x) * next / self.zoom;
        self.y = y - (y - self.y) * next / self.zoom;
        self.zoom = next;
    }
    pub fn project(self, x: f32, y: f32) -> (f32, f32) {
        (x * self.zoom + self.x, y * self.zoom + self.y)
    }
}

/// The latest press on the window, for a command that must not run by the second
/// half of a double one. Rune only pairs presses on the same element, so it does
/// not know when that half ends on a neighbour, or on what has come up there.
#[derive(Default)]
pub struct Presses {
    /// When and where, on the window's clock and in its points.
    last: Option<(f64, [f32; 2])>,
    /// When something that lay over the board went.
    uncovered: Option<f64>,
    second: bool,
}
impl Presses {
    /// Call this for every press, before what it is on hears of it. `interval`
    /// and `stray` are how long and how far apart the halves can be.
    pub fn down(&mut self, now: f64, interval: f64, at: [f32; 2], stray: f32) {
        let soon = |then: f64| (0. ..interval).contains(&(now - then));
        let near = |then: [f32; 2]| (0..2).all(|i| (at[i] - then[i]).abs() < stray);
        self.second =
            self.last.is_some_and(|(t, p)| soon(t) && near(p)) || self.uncovered.is_some_and(soon);
        self.last = Some((now, at));
    }
    /// The board does not hear a press on a dialog or a menu that lies over it.
    pub fn uncovered(&mut self, now: f64) {
        self.uncovered = Some(now);
    }
    /// Whether the latest press can be the second half of a double one.
    pub fn second(&self) -> bool {
        self.second
    }
}

#[derive(Clone)]
struct Change {
    graph: Graph,
    audio: bool,
    /// The bypass and mute switches this step itself made.
    switched: Vec<(String, Action)>,
    /// The plug-ins that only the undone steps had which this one replaced.
    dropped: Vec<String>,
    /// What `graph` lacks because of a mute. Undo and redo can bring it back.
    held: Held,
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

/// The source and target of a cable.
type Ends = (String, String);
/// The cables that were taken out of a graph because of a mute, in that order,
/// each with the place it had.
type Held = Vec<(usize, Connection)>;

/// What the board has lost to the mute of a plug-in that is no longer on it.
struct LostRoute {
    id: String,
    name: String,
    cables: Vec<Ends>,
}

/// Whether `before` leads from one node to another, directly or through
/// plug-ins that `after` no longer has. With `silent`, that includes muted
/// plug-ins and the cables that were `held` back from `before`.
fn leads(before: &Graph, after: &Graph, held: &[Ends], silent: bool, from: &str, to: &str) -> bool {
    let mut cables: Vec<(&str, &str)> = Vec::new();
    for c in before.connections.iter().filter(|c| !c.midi) {
        cables.push((c.source.as_str(), c.target.as_str()));
    }
    if silent {
        for (source, target) in held {
            cables.push((source.as_str(), target.as_str()));
        }
    }
    let mut seen = vec![from];
    let mut next = 0;
    while let Some(&at) = seen.get(next) {
        next += 1;
        for &(source, target) in &cables {
            if source != at {
                continue;
            }
            if target == to {
                return true;
            }
            let gone = after.node(target).is_none();
            let passes = before.node(target).is_some_and(|n| silent || !n.muted);
            if gone && passes && !seen.contains(&target) {
                seen.push(target);
            }
        }
    }
    false
}

/// Takes out of `after` the cables that replace a silent route of `before` by
/// an open one, and returns them. A route was silent if it only led through a
/// muted plug-in that is gone, or over a cable that was `held` back itself.
/// `kept` gets the cables themselves.
fn hold_silent(before: &Graph, held: &[Ends], after: &mut Graph, kept: &mut Held) -> Vec<Ends> {
    let mut found = Vec::new();
    if held.is_empty() && !lacks_muted(before, after) {
        return found;
    }
    for c in after.connections.iter().filter(|c| !c.midi) {
        let (from, to) = (c.source.as_str(), c.target.as_str());
        if leads(before, after, held, true, from, to)
            && !leads(before, after, held, false, from, to)
        {
            found.push((c.source.clone(), c.target.clone()));
        }
    }
    for (source, target) in &found {
        let mut cables = after.connections.iter();
        let place = cables.position(|c| !c.midi && c.source == *source && c.target == *target);
        if let Some(place) = place {
            kept.push((place, after.connections.remove(place)));
        }
    }
    found
}

/// The steps beyond `graph`, nearest first, were made while its `held` cables
/// were there. Holds those back too, or what replaces them, up to a step
/// without any. A cable after that was patched by the user.
fn hold_steps<'a>(
    graph: &'a Graph,
    mut held: Vec<Ends>,
    steps: impl Iterator<Item = &'a mut Change>,
) {
    let mut before = graph;
    for step in steps {
        if held.is_empty() {
            return;
        }
        held = hold_silent(before, &held, &mut step.graph, &mut step.held);
        before = &step.graph;
    }
}

/// Holds back in `steps`, and then on the `board`, the cables that replace a
/// silent route of `before`, as far as they follow from there. Returns those
/// that the board has lost, and adds them to `kept`.
fn hold_through<'a>(
    before: &'a Graph,
    steps: impl Iterator<Item = &'a mut Change>,
    board: &mut Graph,
    kept: &mut Held,
) -> Vec<Ends> {
    let mut before = before;
    let mut held = Vec::new();
    for step in steps {
        held = hold_silent(before, &held, &mut step.graph, &mut step.held);
        before = &step.graph;
    }
    hold_silent(before, &held, board, kept)
}

/// Whether `before` has a muted plug-in that `after` lacks.
fn lacks_muted(before: &Graph, after: &Graph) -> bool {
    let mut nodes = before.nodes.iter();
    nodes.any(|n| n.kind == Kind::Plugin && n.muted && after.node(&n.id).is_none())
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

/// What a board has its room from: the size of the window, and the widths of the
/// panels at its left and at its right.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Room {
    pub window: (f32, f32),
    pub panels: [Option<f32>; 2],
}
impl Room {
    /// What each panel takes, with the hairline beside it.
    fn taken(self) -> [f32; 2] {
        self.panels.map(|panel| panel.map_or(0., |w| w + 1.))
    }
}
/// The least that something from `start` to `end` has to move to be whole in this
/// much room, with some air. What is whole already stays. What is too large for
/// that comes to the nearest edge, unless it fills the room.
pub(crate) fn nearest(start: f32, end: f32, room: f32, air: f32) -> f32 {
    let air = air.min((room - (end - start)).max(0.) / 2.);
    let [to_start, to_end] = [air - start, room - air - end];
    if start >= 0. && end <= room || start <= 0. && end >= room {
        0.
    } else if start < 0. || to_start.abs() < to_end.abs() {
        to_start
    } else {
        to_end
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
    /// What the dock and the overview take of the viewport.
    pub cover: std::cell::Cell<Cover>,
    pub presses: Presses,
    /// The view as `reveal_selection` left it, and the board's width then.
    revealed: Option<(Camera, f32)>,
    /// The window and its panels, as they were last drawn.
    pub room: std::cell::Cell<Room>,
    /// The fitted view as it was when a selection opened or closed the inspector,
    /// for as long as the room is the one that this left.
    kept: Option<(Camera, Room)>,
    /// The view and the room before the inspector came up.
    opened: Option<(Camera, Room)>,
    /// The view as `show` left it. Any other is somebody's own.
    shown: Option<Camera>,
    pub dirty: bool,
    pub revision: u64,
    pub plugin_revision: u64,
    /// The number of this document. Another one has another number, also if it was made
    /// from the same file.
    pub patch: u64,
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
    /// What the current graph lacks because of a mute, as in `Change`.
    held: Held,
    /// The last plug-in for which `hold_removed` took out a cable, and the
    /// revision since then.
    held_for: Option<(String, u64)>,
    /// Those that the user has not been told about yet.
    lost: Vec<LostRoute>,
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
            cover: Default::default(),
            presses: Default::default(),
            revealed: None,
            room: Default::default(),
            kept: None,
            opened: None,
            shown: None,
            dirty: false,
            revision: 0,
            plugin_revision: 0,
            patch: 0,
            initial: true,
            plugin_changed: false,
            undo: VecDeque::new(),
            redo: vec![],
            drag: None,
            requests: HashMap::new(),
            late: Late::default(),
            held: vec![],
            held_for: None,
            lost: vec![],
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
            patch: self.patch + 1,
            initial: false,
            presses: std::mem::take(&mut self.presses),
            ..Default::default()
        };
    }
    /// Opens a patch with changes that `saved` does not have. Nothing can take those back,
    /// so it stays unsaved until a save.
    pub fn load_unsaved(&mut self, graph: Graph, saved: Graph) {
        self.load(graph);
        self.saved = saved;
        self.touch_plugin();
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
        self.kept = None;
    }
    /// Fits a view again that nobody has moved.
    pub fn refit(&mut self) {
        self.kept = None;
    }
    pub fn resolved(&self) -> Camera {
        if let Some((view, room)) = self.kept.filter(|_| self.camera.zoom <= 0.) {
            if room == self.room.get() {
                return view;
            }
        }
        let (w, h) = self.viewport.get();
        self.camera.resolve(&self.graph, w, h, self.cover.get())
    }
    /// Shows this view without making it one that somebody has moved.
    fn show(&mut self, view: Camera) {
        if self.camera.zoom > 0. {
            self.camera = view;
        } else {
            self.kept = Some((view, self.room.get()));
        }
        self.shown = Some(view);
    }
    /// Keeps `view` where it is in the window while the inspector comes or goes
    /// and leaves the board these panels at its sides.
    ///
    /// In a window without room for both, the sidebar goes with it, and comes
    /// back over what had moved into its place. So then the view does as well.
    pub fn keep(&mut self, view: Camera, panels: [Option<f32>; 2]) {
        let before = self.room.get();
        let room = Room { panels, ..before };
        self.room.set(room);
        let ([left, right], [new_left, new_right]) = (before.taken(), room.taken());
        let (w, h) = self.viewport.get();
        let w = (w + left + right - new_left - new_right).max(0.);
        self.viewport.set((w, h));
        if new_left <= left {
            if before.panels[1].is_none() {
                self.opened = Some((view, before));
            }
            self.show(Camera {
                x: view.x + left - new_left,
                ..view
            });
        } else if self.camera.zoom <= 0. {
            self.refit();
        } else {
            let untouched = self.shown == Some(view);
            let back = self.opened.filter(|(_, then)| untouched && *then == room);
            self.show(back.map_or(view, |(view, _)| view));
        }
    }
    /// Brings a card into view, by the least that shows it whole.
    pub fn reveal_card(&mut self, id: &str) {
        let Some(node) = self.graph.node(id) else {
            return;
        };
        let c = self.resolved();
        let [left, top, right, bottom] = node.rect(c.zoom);
        let (from, to) = (c.project(left, top), c.project(right, bottom));
        self.reveal([from.0, from.1, to.0, to.1]);
    }
    /// A selection can be anywhere, and the inspector comes up over the board.
    pub fn reveal_selection(&mut self) {
        let Some(id) = self.current().map(|n| n.id.clone()) else {
            return;
        };
        self.reveal_card(&id);
        self.revealed = Some((self.camera, self.viewport.get().0));
    }
    /// The same for what is at `[left, top, right, bottom]` on the board.
    pub fn reveal(&mut self, [left, top, right, bottom]: [f32; 4]) {
        let ((w, h), c) = (self.viewport.get(), self.resolved());
        let x = nearest(left, right, w, fit_side(w));
        let y = nearest(top, bottom, h, 16.);
        if x != 0. || y != 0. {
            self.show(Camera {
                x: c.x + x,
                y: c.y + y,
                ..c
            });
        }
    }
    /// The board has another size. If nothing has moved the view since a card was
    /// selected, that is brought back into it. Returns whether the view has moved.
    /// A message only takes height, and must not move the board when it arrives.
    pub fn board_resized(&mut self) -> bool {
        // A view that was kept for other room does not come back with that.
        self.kept = self.kept.filter(|(_, room)| *room == self.room.get());
        let (before, now) = (self.camera, self.viewport.get().0);
        if self
            .revealed
            .is_some_and(|(view, w)| view == before && w != now)
        {
            self.reveal_selection();
        }
        self.camera != before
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
    /// A plug-in that has left the board was muted while the engine still runs
    /// it, in `live`. Takes out the cables that have replaced it since, which
    /// would open its route, also in history. `follow_switch` has to come
    /// first. A cable that the user has patched by hand after that stays.
    /// Returns whether the board has lost a cable to this mute, also if that
    /// was in an earlier call and the board is still the same.
    pub fn hold_removed(&mut self, id: &str, live: Option<&Graph>) -> bool {
        let mut held = Vec::new();
        let has = |s: &Change| s.graph.node(id).is_some();
        let removed = self.undo.iter().rposition(has);
        let undone = self.redo.iter().rposition(has);
        let had = removed.map(|at| &self.undo[at].graph);
        let had = had.or(undone.map(|at| &self.redo[at].graph)).or(live);
        let name = had.and_then(|g| g.node(id)).map(|n| n.name.clone());
        if let Some(at) = removed {
            let before = self.undo[at].graph.clone();
            let since = self.undo.range_mut(at + 1..);
            held = hold_through(&before, since, &mut self.graph, &mut self.held);
        }
        if let Some(at) = undone {
            let before = self.redo[at].graph.clone();
            let since = self.redo[at + 1..].iter_mut();
            let more = hold_through(&before, since, &mut self.graph, &mut self.held);
            held.extend(more);
        }
        if let (None, None, Some(live)) = (removed, undone, live) {
            // Another edit took the place of its redo, or its removal is too
            // long ago. Other muted plug-ins there are not what this is about.
            let mut before = live.clone();
            for node in &mut before.nodes {
                node.muted = node.id == id;
            }
            let dropped = |s: &Change| s.dropped.iter().any(|d| d == id);
            let from = self.undo.iter().rposition(dropped);
            let from = from.unwrap_or(self.undo.len());
            let mut older = self.undo.range_mut(..from).rev();
            if let Some(step) = older.next() {
                let held = hold_silent(&before, &[], &mut step.graph, &mut step.held);
                hold_steps(&step.graph, held, older);
            }
            let since = self.undo.range_mut(from..);
            held = hold_through(&before, since, &mut self.graph, &mut self.held);
            self.settle_held();
        }
        if held.is_empty() {
            let same = |(last, revision): &(String, u64)| last == id && *revision == self.revision;
            return self.held_for.as_ref().is_some_and(same);
        }
        hold_steps(&self.graph, held.clone(), self.redo.iter_mut().rev());
        hold_steps(&self.graph, held.clone(), self.undo.iter_mut().rev());
        self.told_lost_route(id);
        self.lost.push(LostRoute {
            id: id.to_owned(),
            name: name.unwrap_or_default(),
            cables: held,
        });
        if removed.is_none() && undone.is_none() {
            self.settle_held(); // these as well
        }
        self.changed();
        self.held_for = Some((id.to_owned(), self.revision));
        true
    }
    pub fn has_lost_route(&self) -> bool {
        !self.lost.is_empty()
    }
    /// The next plug-in whose mute has disconnected a route, by name. Each is
    /// returned once, unless the plug-in or a cable is back on the board.
    pub fn take_lost_route(&mut self) -> Option<String> {
        while self.has_lost_route() {
            let lost = self.lost.remove(0);
            let back = self.graph.connections.iter().any(|c| {
                let mut cables = lost.cables.iter();
                !c.midi && cables.any(|(from, to)| c.source == *from && c.target == *to)
            });
            if !back && self.graph.node(&lost.id).is_none() {
                return Some(lost.name);
            }
        }
        None
    }
    /// Another message has said what the mute of this plug-in has done.
    pub fn told_lost_route(&mut self, id: &str) {
        self.lost.retain(|lost| lost.id != id);
    }
    /// History no longer has the plug-in whose mute has disconnected a route,
    /// so nothing can tell when it ends. The route stays disconnected.
    fn settle_held(&mut self) {
        self.held.clear();
        for step in self.undo.iter_mut().chain(&mut self.redo) {
            step.held.clear();
        }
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
        let full = self.undo.len() >= 64;
        if full {
            self.undo.pop_front();
        }
        let mut dropped = Vec::new();
        for step in self.redo.drain(..) {
            let plugins = step.graph.nodes.into_iter();
            let plugins = plugins.filter(|n| n.kind == Kind::Plugin).map(|n| n.id);
            for id in plugins.chain(step.dropped) {
                if before.node(&id).is_none() && !dropped.contains(&id) {
                    dropped.push(id);
                }
            }
        }
        if full || !dropped.is_empty() {
            self.settle_held();
        }
        self.undo.push_back(Change {
            switched: switched(&before, &self.graph),
            graph: before,
            audio,
            dropped,
            held: std::mem::take(&mut self.held),
        });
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
        let held_before = std::mem::replace(&mut self.held, change.held);
        self.graph.inherit_plugin_states(&before);
        // What a mute has disconnected here returns once no step has a muted
        // plug-in any more that this one lacks.
        let steps = self.undo.iter().chain(&self.redo).map(|s| &s.graph);
        if !steps.chain([&before]).any(|g| lacks_muted(g, &self.graph)) {
            while let Some((place, cable)) = self.held.pop() {
                self.graph.connections.insert(place, cable);
            }
        }
        // A controller mutes an effect without an edit. Undoing its insertion,
        // or repeating its removal, must not open the route that it silences.
        let held = hold_silent(&before, &[], &mut self.graph, &mut self.held);
        if redo {
            hold_steps(&self.graph, held, self.redo.iter_mut().rev());
        } else {
            hold_steps(&self.graph, held, self.undo.iter_mut().rev());
        }
        // Also a step that does not concern audio can bring a cable back.
        let audio = change.audio || self.graph.connections != before.connections;
        let inverse = Change {
            graph: before,
            audio: change.audio,
            switched: change.switched,
            dropped: change.dropped,
            held: held_before,
        };
        if redo {
            self.undo.push_back(inverse);
        } else {
            self.redo.push(inverse);
        }
        self.changed();
        audio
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
                // Preserve the signal path when removing one serial effect,
                // unless it is muted. Joining the cables around a muted one
                // would send the dry signal to the output.
                let serial = if self.selected.len() == 1
                    && next
                        .node(id)
                        .is_some_and(|n| n.kind == Kind::Plugin && !n.muted)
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
                        next.connect_channels(&a, &b, &pairs)?;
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
    /// All that sound goes through on its way from an input to an output. A cable
    /// without any channels has none.
    pub fn sounding(&self) -> HashSet<String> {
        on_paths(&self.graph, |c| self.sounds(c))
    }
    fn sounds(&self, cable: &Connection) -> bool {
        !cable.midi && !self.graph.channel_pairs(cable).is_empty()
    }
    /// The cables that it goes through, by their ends.
    pub fn way(&self) -> Vec<(String, String)> {
        let all = self.sounding();
        let cables = self.graph.connections.iter();
        let cables = cables.filter(|c| self.sounds(c));
        let cables = cables.filter(|c| all.contains(&c.source) && all.contains(&c.target));
        cables
            .map(|c| (c.source.clone(), c.target.clone()))
            .collect()
    }
    /// The effects among them. One that only makes its own sound, from notes, is none.
    pub fn treating(&self) -> HashSet<String> {
        self.effects(self.sounding())
    }
    /// Those that can be heard: neither they nor what comes before and after them is
    /// muted.
    pub fn heard(&self) -> HashSet<String> {
        let muted = |id: &str| self.graph.node(id).is_some_and(|n| n.muted);
        self.effects(on_paths(&self.graph, |c| {
            self.sounds(c) && !muted(&c.source) && !muted(&c.target)
        }))
    }
    fn effects(&self, mut all: HashSet<String>) -> HashSet<String> {
        all.retain(|id| self.graph.node(id).is_some_and(|n| n.kind == Kind::Plugin));
        all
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
    fn an_effect_is_heard_on_a_path_that_nothing_mutes() {
        let mut e = Editor::default();
        let mut graph = e.graph.clone();
        let (from, to) = {
            let cable = &graph.connections[0];
            (cable.source.clone(), cable.target.clone())
        };
        graph.disconnect(&from, &to);
        let add = |g: &mut Graph, name: &str| g.add_plugin("D:/fx.vst3", name).unwrap();
        let [one, two, fed, feeds] = ["one", "two", "fed", "feeds"].map(|n| add(&mut graph, n));
        for (a, b) in [
            (&from, &one),
            (&one, &two),
            (&two, &to),
            (&from, &fed),
            (&feeds, &to),
        ] {
            graph.connect(a, b).unwrap();
        }
        e.commit(graph.clone(), true);
        let ends = |a: &String, b: &String| (a.clone(), b.clone());
        let way = [ends(&from, &one), ends(&one, &two), ends(&two, &to)];
        assert_eq!(e.way(), way);
        let both = HashSet::from([one.clone(), two.clone()]);
        assert_eq!((e.treating(), e.heard()), (both.clone(), both.clone()));
        // Whichever of them is muted, the other has nothing to be heard with either.
        for id in [&from, &one, &two, &to] {
            let mut muted = graph.clone();
            muted.node_mut(id).unwrap().muted = true;
            e.commit(muted, true);
            assert_eq!(
                (e.treating(), e.heard()),
                (both.clone(), HashSet::new()),
                "{id}"
            );
            assert_eq!(e.way(), way);
        }
        // Beside the path it makes no difference, and on another path one is heard.
        let mut muted = graph.clone();
        muted.node_mut(&fed).unwrap().muted = true;
        e.commit(muted, true);
        assert_eq!(e.heard(), both);
        graph.connect(&one, &to).unwrap();
        graph.node_mut(&two).unwrap().muted = true;
        e.commit(graph.clone(), true);
        assert_eq!(e.heard(), HashSet::from([one.clone()]));
        // Apart, there is no way at all.
        graph.disconnect(&from, &one);
        e.commit(graph, true);
        assert!(e.way().is_empty() && e.treating().is_empty() && e.heard().is_empty());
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

    const IN: &str = "device-input-1";
    const OUT: &str = "device-output-1";

    #[test]
    fn removing_a_muted_effect_never_opens_the_dry_route() {
        for bypassed in [false, true] {
            let (mut e, id) = with_plugin();
            edit(&mut e, &id, true, |n| {
                n.muted = true;
                n.bypassed = bypassed;
            });
            let before = e.graph.clone();
            e.select(&id, false);
            e.remove_selection().unwrap();
            for _ in 0..2 {
                assert!(e.graph.node(&id).is_none());
                assert!(e.graph.connections.is_empty() && !e.has_path());
                assert!(e.history(false));
                assert_eq!(e.graph, before);
                assert!(e.has_path() && muted(&e, &id));
                assert!(e.history(true));
            }
        }
    }
    #[test]
    fn removing_an_effect_that_is_not_muted_keeps_the_route() {
        for bypassed in [false, true] {
            let (mut e, id) = with_plugin();
            edit(&mut e, &id, true, |n| n.bypassed = bypassed);
            let before = e.graph.clone();
            e.select(&id, false);
            e.remove_selection().unwrap();
            for _ in 0..2 {
                assert!(e.has_path());
                assert_eq!(e.graph.connections.len(), 1);
                assert_eq!(
                    e.graph.channel_pairs(&e.graph.connections[0]),
                    [(0, 0), (0, 1)]
                );
                assert!(e.history(false));
                assert_eq!(e.graph, before);
                assert!(e.history(true));
            }
        }
    }
    #[test]
    fn a_muted_effect_only_silences_its_own_route() {
        // Its neighbour can go. What feeds the output is still muted.
        let (e, first) = with_plugin();
        let mut graph = e.graph.clone();
        let second = graph.insert_plugin("D:/verb.vst3", "Verb", None).unwrap();
        graph.node_mut(&first).unwrap().muted = true;
        let mut e = Editor::default();
        e.load(graph);
        e.select(&second, false);
        e.remove_selection().unwrap();
        assert!(e.routed(&first));
        let mut cables = e.graph.connections.iter();
        assert!(cables.all(|c| c.source != IN || c.target != OUT));

        // A dry cable that the user has patched next to it stays as it is.
        let mut graph = e.graph.clone();
        graph.connect(IN, OUT).unwrap();
        e.commit(graph, true);
        e.select(&first, false);
        e.remove_selection().unwrap();
        assert_eq!(e.graph.connections.len(), 1);
        assert_eq!(e.graph.channel_pairs(&e.graph.connections[0]), [(0, 0)]);
    }
    #[test]
    fn redoing_a_removal_respects_a_mute_from_a_controller() {
        let (mut e, id) = with_plugin();
        e.select(&id, false);
        e.remove_selection().unwrap();
        edit(&mut e, OUT, false, |n| n.name = "Desk".into());
        e.select_cable(IN.into(), OUT.into());
        e.remove_selection().unwrap();
        let mut graph = e.graph.clone();
        graph.connect(IN, OUT).unwrap();
        e.commit(graph, true);
        for _ in 0..4 {
            e.history(false);
        }
        e.history(true);
        assert!(e.has_path(), "nothing is muted yet");
        e.history(false);

        // The last step is a cable that the user patched by hand.
        assert!(e.follow_switch(&id, Action::Mute, true));
        for open in [false, false, false, true] {
            e.history(true);
            assert_eq!(e.has_path(), open);
        }
        assert!(!e.can_redo());
        for _ in 0..4 {
            e.history(false);
        }
        assert!(e.has_path() && muted(&e, &id));
    }
    #[test]
    fn undoing_an_insert_respects_a_mute_from_a_controller() {
        let mut e = Editor::default();
        edit(&mut e, OUT, false, |n| n.name = "Desk".into());
        let mut graph = e.graph.clone();
        let id = graph.insert_plugin("D:/fx.vst3", "Gain", None).unwrap();
        e.commit(graph, true);
        edit(&mut e, &id, false, |n| n.x += 40.);
        assert!(e.follow_switch(&id, Action::Mute, true));
        let latest = e.graph.clone();

        e.history(false);
        assert!(e.has_path() && muted(&e, &id), "only the move is undone");
        for _ in 0..2 {
            // The insertion, and then the name that was given before it.
            e.history(false);
            assert!(e.graph.node(&id).is_none());
            assert!(e.graph.connections.is_empty() && !e.has_path());
        }
        assert!(!e.can_undo() && e.dirty);

        e.history(true);
        assert!(!e.has_path());
        e.history(true);
        assert!(e.has_path() && muted(&e, &id));
        e.history(true);
        assert_eq!(e.graph, latest);
        assert!(!e.can_redo());
    }
    #[test]
    fn undoing_an_insert_that_is_not_muted_restores_the_patch() {
        for switched in [false, true] {
            let mut e = Editor::default();
            let first = e.graph.clone();
            edit(&mut e, OUT, false, |n| n.name = "Desk".into());
            let named = e.graph.clone();
            let mut graph = e.graph.clone();
            let id = graph.insert_plugin("D:/fx.vst3", "Gain", None).unwrap();
            e.commit(graph.clone(), true);
            if switched {
                e.follow_switch(&id, Action::Mute, true);
                e.follow_switch(&id, Action::Mute, false);
                e.follow_switch(&id, Action::Bypass, true);
                graph = e.graph.clone();
            }
            for _ in 0..2 {
                assert!(e.history(false));
                assert_eq!(e.graph, named);
                e.history(false);
                assert_eq!(e.graph, first);
                assert!(!e.dirty);
                e.history(true);
                assert_eq!(e.graph, named);
                assert!(e.history(true));
                assert_eq!(e.graph, graph);
            }
        }
    }
    #[test]
    fn undoing_several_inserts_keeps_following_the_silent_route() {
        for mute_second in [false, true] {
            let mut e = Editor::default();
            let mut graph = e.graph.clone();
            let first = graph.insert_plugin("D:/fx.vst3", "Gain", None).unwrap();
            e.commit(graph.clone(), true);
            let second = graph.insert_plugin("D:/verb.vst3", "Verb", None).unwrap();
            e.commit(graph, true);
            let id = if mute_second { &second } else { &first };
            assert!(e.follow_switch(id, Action::Mute, true));

            // The first effect still silences its own route.
            e.history(false);
            assert!(e.graph.node(&second).is_none());
            assert_eq!(e.has_path(), !mute_second);
            // Now the dry cable from before both would be back.
            e.history(false);
            assert!(e.graph.node(&first).is_none());
            assert!(e.graph.connections.is_empty() && !e.has_path());
            e.history(true);
            assert_eq!(e.has_path(), !mute_second);
            e.history(true);
            assert!(e.routed(&first) && e.routed(&second) && muted(&e, id));
        }
    }
    #[test]
    fn undoing_a_muted_insert_leaves_every_other_cable() {
        use crate::audio_config::DeviceBinding;
        let mut graph = Graph::starter(2, 4);
        let other = graph.add_io(true, DeviceBinding::mono(1)).unwrap();
        let phones = graph.add_io(false, DeviceBinding::stereo([2, 3])).unwrap();
        graph.connect(IN, &phones).unwrap();
        graph.connect(&other, &phones).unwrap();
        let mut e = Editor::default();
        e.load(graph.clone());
        let id = graph.insert_plugin("D:/fx.vst3", "Gain", Some(IN)).unwrap();
        e.commit(graph, true);
        e.follow_switch(&id, Action::Mute, true);
        e.history(false);
        // It fed both outputs. The second input never went through it.
        assert!(!e.routed(IN) && e.routed(&other) && e.routed(&phones));
        assert_eq!(e.graph.connections.len(), 1);
    }
    #[test]
    fn a_cable_patched_by_hand_survives_a_muted_undo() {
        // Unplugged, patched again, and only then an effect in between.
        let mut e = Editor::default();
        e.select_cable(IN.into(), OUT.into());
        e.remove_selection().unwrap();
        let mut graph = e.graph.clone();
        graph.connect(IN, OUT).unwrap();
        e.commit(graph.clone(), true);
        let id = graph.insert_plugin("D:/fx.vst3", "Gain", None).unwrap();
        e.commit(graph, true);
        e.follow_switch(&id, Action::Mute, true);
        for open in [false, false, true] {
            e.history(false);
            assert_eq!(e.has_path(), open);
        }

        // Patched after the undo that left the route open.
        let mut e = Editor::default();
        let mut graph = e.graph.clone();
        let id = graph.insert_plugin("D:/fx.vst3", "Gain", None).unwrap();
        e.commit(graph, true);
        e.follow_switch(&id, Action::Mute, true);
        e.history(false);
        let mut graph = e.graph.clone();
        graph.connect(IN, OUT).unwrap();
        e.commit(graph.clone(), true);
        for _ in 0..2 {
            assert!(e.has_path());
            e.history(false);
            assert!(!e.has_path());
            e.history(true);
            assert_eq!(e.graph, graph);
        }
    }
    #[test]
    fn a_disconnected_route_returns_with_undo_once_nothing_is_muted() {
        use crate::audio_config::DeviceBinding;
        let mut graph = Graph::starter(2, 4);
        let phones = graph.add_io(false, DeviceBinding::stereo([2, 3])).unwrap();
        graph.connect(IN, &phones).unwrap();
        let mut e = Editor::default();
        e.load(graph);
        edit(&mut e, OUT, false, |n| n.name = "Desk".into());
        let dry = e.graph.clone();
        let mut graph = e.graph.clone();
        let id = graph.insert_plugin("D:/fx.vst3", "Gain", Some(IN)).unwrap();
        e.commit(graph, true);
        let wet = e.graph.clone();
        for _ in 0..2 {
            e.follow_switch(&id, Action::Mute, true);
            for _ in 0..2 {
                assert!(e.history(false));
                assert!(e.graph.connections.is_empty());
                assert!(e.history(true) && e.has_path() && muted(&e, &id));
            }
            e.follow_switch(&id, Action::Mute, false);
            assert_eq!(e.graph, wet);
            assert!(e.history(false));
            assert_eq!(e.graph, dry);
            e.history(false);
            assert!(!e.dirty, "the route before that is back as well");
            e.history(true);
            e.history(true);
        }

        // Another edit in between does not make it permanent.
        e.follow_switch(&id, Action::Mute, true);
        e.history(false);
        e.history(true);
        edit(&mut e, &id, false, |n| n.x += 40.);
        e.history(false);
        e.history(false);
        assert!(!e.has_path());
        e.history(true);
        e.history(true);
        e.follow_switch(&id, Action::Mute, false);
        e.history(false);
        e.history(false);
        assert_eq!(e.graph, dry);
        e.history(true);

        // Its removal, repeated while it was muted.
        e.select(&id, false);
        let mut graph = e.graph.clone();
        graph.disconnect(&id, &phones);
        e.commit(graph, true);
        e.select(&id, false);
        e.remove_selection().unwrap();
        let joined = e.graph.clone();
        assert!(e.has_path());
        e.history(false);
        e.follow_switch(&id, Action::Mute, true);
        e.history(true);
        assert!(!e.has_path());
        e.history(false);
        e.follow_switch(&id, Action::Mute, false);
        e.history(true);
        assert_eq!(e.graph, joined);
    }
    #[test]
    fn a_mute_disconnects_what_has_replaced_a_plugin_that_still_plays() {
        for undone in [false, true] {
            let (mut e, id) = if undone {
                let mut e = Editor::default();
                let mut graph = e.graph.clone();
                let id = graph.insert_plugin("D:/fx.vst3", "Gain", None).unwrap();
                e.commit(graph, true);
                (e, id)
            } else {
                with_plugin()
            };
            let live = e.graph.clone();
            if undone {
                e.history(false);
            } else {
                e.select(&id, false);
                e.remove_selection().unwrap();
                edit(&mut e, OUT, false, |n| n.name = "Desk".into());
            }
            assert!(e.has_path());
            assert!(!e.hold_removed("gone", Some(&live)) && e.has_path());
            assert!(!e.follow_switch(&id, Action::Mute, true));
            let revision = e.revision;
            assert!(e.hold_removed(&id, Some(&live)));
            assert!(!e.has_path() && e.dirty && e.revision > revision);
            // The engine can report it and refuse an edit because of it.
            let board = (e.graph.clone(), e.revision);
            assert!(e.hold_removed(&id, Some(&live)));
            assert!((e.graph.clone(), e.revision) == board);

            // History has the plug-in, so it knows when the mute has ended.
            if undone {
                e.history(true);
            } else {
                e.history(false);
                assert!(!e.has_path(), "the removal itself");
                e.history(false);
            }
            assert!(e.has_path() && muted(&e, &id));
            e.follow_switch(&id, Action::Mute, false);
            e.history(!undone);
            assert!(e.has_path() && e.graph.node(&id).is_none());
            assert!(!e.hold_removed("gone", Some(&live)));
        }
    }
    #[test]
    fn a_mute_disconnects_the_route_after_its_plugin_has_left_history() {
        // Undone, and then another edit took the place of the redo.
        let mut e = Editor::default();
        edit(&mut e, OUT, false, |n| n.name = "Desk".into());
        let mut graph = e.graph.clone();
        let id = graph.insert_plugin("D:/fx.vst3", "Gain", None).unwrap();
        e.commit(graph.clone(), true);
        let live = graph;
        e.history(false);
        edit(&mut e, IN, false, |n| n.name = "Voice".into());
        assert!(!e.follow_switch(&id, Action::Mute, true));
        assert!(e.hold_removed(&id, Some(&live)) && !e.has_path());
        for _ in 0..2 {
            e.history(false);
            assert!(!e.has_path());
        }
        assert!(!e.can_undo());

        // Removed longer ago than history goes back.
        let (mut e, id) = with_plugin();
        let live = e.graph.clone();
        e.select(&id, false);
        e.remove_selection().unwrap();
        for n in 0..70 {
            edit(&mut e, OUT, false, |node| node.name = format!("Desk {n}"));
        }
        assert!(e.has_path());
        assert!(e.hold_removed(&id, Some(&live)) && !e.has_path());
        while e.can_undo() {
            e.history(false);
            assert!(!e.has_path());
        }
    }
    #[test]
    fn a_mute_leaves_cables_that_were_patched_by_hand() {
        for undone in [false, true] {
            let (mut e, id) = with_plugin();
            let live = e.graph.clone();
            if undone {
                e.load(Editor::default().graph);
                e.commit(live.clone(), true);
                e.history(false);
            } else {
                e.select(&id, false);
                e.remove_selection().unwrap();
            }
            e.select_cable(IN.into(), OUT.into());
            e.remove_selection().unwrap();
            let mut graph = e.graph.clone();
            graph.connect(IN, OUT).unwrap();
            e.commit(graph, true);
            let revision = e.revision;
            e.follow_switch(&id, Action::Mute, true);
            assert!(!e.hold_removed(&id, Some(&live)));
            assert!(e.has_path() && e.revision == revision);
            // History must not open the route again by itself.
            for _ in 0..2 {
                e.history(false);
                assert!(!e.has_path());
            }
            e.history(true);
            e.history(true);
            assert!(e.has_path());

            // Also when it was patched after the mute.
            e.history(false);
            assert!(!e.hold_removed(&id, Some(&live)));
            let mut graph = e.graph.clone();
            graph.connect(IN, OUT).unwrap();
            e.commit(graph, true);
            assert!(!e.hold_removed(&id, Some(&live)) && e.has_path());
        }

        // Nor does it concern another input of the same output.
        let (e, id) = with_plugin();
        let mut graph = e.graph.clone();
        let other = graph
            .add_io(true, crate::audio_config::DeviceBinding::mono(1))
            .unwrap();
        graph.connect(&other, OUT).unwrap();
        let mut e = Editor::default();
        e.load(graph.clone());
        e.select(&id, false);
        e.remove_selection().unwrap();
        e.follow_switch(&id, Action::Mute, true);
        assert!(e.hold_removed(&id, Some(&graph)));
        assert!(!e.routed(IN) && e.routed(&other) && e.routed(OUT));
    }
    /// A wide source, an effect and a wide target with these cables, among so
    /// many others that the patch has `total` connections.
    fn crowded(
        into: &[(u32, u32)],
        out: &[(u32, u32)],
        total: usize,
    ) -> (Graph, String, String, String) {
        let count = |graph: &Graph| graph.to_json()["connections"].as_array().unwrap().len();
        let mut graph = Graph::starter(1, 2);
        let source = graph.add_plugin("D:/drums.vst3", "Drums").unwrap();
        let effect = graph.add_plugin("D:/fx.vst3", "Gain").unwrap();
        let target = graph.add_plugin("D:/mixer.vst3", "Mixer").unwrap();
        let mut document = graph.to_json();
        for node in document["nodes"].as_array_mut().unwrap() {
            if node["id"] == source.as_str() {
                node["num_outputs"] = serde_json::json!(64);
            } else if node["id"] == target.as_str() {
                node["num_inputs"] = serde_json::json!(64);
            }
        }
        let mut graph = Graph::from_json(&document).unwrap();
        graph.connect_channels(&source, &effect, into).unwrap();
        graph.connect_channels(&effect, &target, out).unwrap();
        let mut others = Vec::new();
        for _ in 0..24 {
            others.push(graph.add_plugin("D:/fx.vst3", "Gain").unwrap());
        }
        'fill: for (index, from) in others.iter().enumerate() {
            for to in &others[index + 1..] {
                if count(&graph) >= total {
                    break 'fill;
                }
                graph.connect(from, to).unwrap();
            }
        }
        assert_eq!(count(&graph), total);
        (graph, source, effect, target)
    }
    #[test]
    fn a_removal_counts_its_finished_cable_against_the_limit() {
        // The default pairs of the two wide neighbours would be 64.
        let (graph, source, effect, target) = crowded(&[(2, 0), (3, 1)], &[(0, 10), (1, 11)], 500);
        let mut e = Editor::default();
        e.load(graph);
        e.select(&effect, false);
        e.remove_selection().unwrap();
        let mut cables = e.graph.connections.iter();
        let cable = cables.find(|c| c.source == source).unwrap();
        assert_eq!(cable.target, target);
        assert_eq!(e.graph.channel_pairs(cable), [(2, 10), (3, 11)]);
        e.graph.validate(true, None).expect("valid");

        // Here, 8 connections would really become 16.
        let into = [(0, 0), (1, 0), (2, 0), (3, 0)];
        let out = [(0, 0), (0, 1), (0, 2), (0, 3)];
        let (graph, _, effect, _) = crowded(&into, &out, 512);
        let mut e = Editor::default();
        e.load(graph.clone());
        e.select(&effect, false);
        let error = e.remove_selection().unwrap_err();
        assert!(error.contains("512"), "{error}");
        assert!(e.graph == graph && !e.can_undo() && e.selected == [effect]);
    }
    #[test]
    fn removing_a_muted_effect_reports_the_open_route() {
        use crate::app::{State, Status};
        for (mute, live, failed) in [
            (true, false, false),
            (false, false, false),
            // Whatever keeps a live edit waiting, or has failed, matters more.
            (true, true, false),
            (true, false, true),
        ] {
            let (mut editor, id) = with_plugin();
            edit(&mut editor, &id, true, |n| n.muted = mute);
            editor.select(&id, false);
            let mut s = State {
                editor,
                ..State::default()
            };
            if live {
                s.session.running = true;
                s.session.status = Status::Live;
            }
            if failed {
                s.fail("The preset could not be saved.");
            } else {
                s.notice("Checking the device…");
            }
            let before = s.message.clone();
            s.remove();
            assert!(s.editor.graph.node(&id).is_none());
            let told = mute && !live && !failed;
            assert_eq!(s.message != before, told, "{}", s.message);
            assert_eq!(s.message.contains("disconnected"), told);
            assert_eq!(s.error, failed);
        }
    }
    #[test]
    fn delete_and_cut_keep_a_muted_route_silent() {
        use crate::{app::State, shortcuts::Command};
        for command in [Command::Delete, Command::Cut] {
            let (mut editor, id) = with_plugin();
            edit(&mut editor, &id, true, |n| n.muted = true);
            editor.select(&id, false);
            let mut s = State {
                editor,
                ..State::default()
            };
            let before = s.editor.graph.clone();
            s.command(command);
            assert!(s.editor.graph.node(&id).is_none(), "{command:?}");
            assert!(!s.editor.has_path(), "{command:?}");
            s.command(Command::Undo);
            assert_eq!(s.editor.graph, before, "{command:?}");
            s.command(Command::Redo);
            assert!(!s.editor.has_path(), "{command:?}");
            if command == Command::Cut {
                s.command(Command::Paste);
                let pasted = s.editor.current().expect("the cut effect");
                assert!(pasted.muted && !s.editor.has_path());
            }
        }
    }
    #[test]
    fn an_effect_after_a_wide_plugin_can_be_taken_out_again() {
        let (mut e, id) = with_plugin();
        let mut document = e.graph.to_json();
        for node in document["nodes"].as_array_mut().unwrap() {
            if node["id"] == id.as_str() {
                node["num_outputs"] = serde_json::json!(4);
            }
        }
        let mut graph = Graph::from_json(&document).unwrap();
        graph
            .set_channel_pairs(&id, OUT, &[(2, 0), (3, 1)])
            .unwrap();
        e.load(graph.clone());
        let effect = graph
            .insert_plugin("D:/verb.vst3", "Verb", Some(&id))
            .unwrap();
        e.commit(graph, true);
        assert!(e.routed(&effect));
        e.select(&effect, false);
        e.remove_selection().unwrap();
        assert!(e.graph.same_audio(e.saved()));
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
    fn a_view_below_the_least_zoom_does_not_jump_up_to_it() {
        let mut camera = Camera {
            zoom: 0.07,
            ..Default::default()
        };
        camera.scale_at(0., 0., 0.9);
        assert_eq!(camera.zoom, 0.07);
        camera.scale_at(0., 0., 1.5);
        assert!((camera.zoom - 0.105).abs() < 1e-5);
        camera.scale_at(0., 0., 0.5);
        assert_eq!(camera.zoom, LEAST_ZOOM);
    }

    #[test]
    fn a_press_is_the_second_of_a_double_one_only_soon_and_near() {
        let mut presses = Presses::default();
        let mut down = |now: f64, x: f32| {
            presses.down(now, 0.5, [x, 0.], 8.);
            presses.second()
        };
        assert!(!down(1., 0.));
        assert!(down(1.4, 5.) && down(1.8, 0.));
        assert!(!down(2., 9.), "too far");
        assert!(!down(2.6, 9.), "too late");
        presses.uncovered(3.);
        // Wherever it is, as nobody knows where the first one was.
        for (now, second) in [(3.4, true), (3.6, true), (4.2, false)] {
            let at = [now as f32 * 100. % 7., 0.];
            presses.down(now, 0.5, at, 8.);
            assert_eq!(presses.second(), second, "{now}");
        }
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
