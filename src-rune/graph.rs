//! Editable routing graph behind the Rune canvas.
//!
//! [`Graph`] is the in-memory form of a PatchTray preset. It has no UI, engine
//! or hardware dependency. [`Graph::to_json`] always produces schema v4, and
//! everything the model does not interpret (plug-in state, parameter pages,
//! MIDI control bindings, device affinity, unknown fields) is carried through
//! unchanged.
//!
//! One [`Connection`] is one visible cable. Native documents store a stereo
//! cable as two per-channel connections; the model folds and expands them.
//!
//! Editing methods either succeed or leave the graph untouched. They reject
//! routes that can never be valid, but entitlement and device limits are only
//! checked by [`Graph::validate`], so commit an edit like this:
//!
//! ```ignore
//! let mut next = graph.clone(); // cheap: opaque data is shared
//! next.insert_plugin(path, name, None)?;
//! next.validate(is_pro, Some(&capabilities))?;
//! graph = next;
//! ```

use crate::audio_config::{self, codes, DeviceBinding, DeviceCapabilities};
use crate::{graph_policy, presets};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// The box that a saved position belongs to, in world units. `Node::x` and
/// `Node::y` are its top-left corner, and its middle is the middle of the card,
/// however large that is drawn. No card has this size any more, but with any
/// other box the cards of every saved preset would move.
pub const NODE_WIDTH: f32 = 214.0;
pub const NODE_HEIGHT: f32 = 136.0;
/// The cards, as wide as the manual has them.
pub const IO_WIDTH: f32 = 192.0;
pub const PLUGIN_WIDTH: f32 = 340.0;
/// The height of every card but that of a plug-in with its knobs.
pub const CARD_HEIGHT: f32 = 184.0;
/// A head of 36, three rows of 84 with 16 around and between them, and a foot
/// of 32.
pub const PLUGIN_HEIGHT: f32 = 384.0;
/// The least zoom that shows a plug-in's knobs. The text on a card is never
/// below 10 points, and two lines of that need this much room under a knob.
pub const MIN_KNOB_ZOOM: f32 = 0.75;
/// Marks a document whose cards were placed at the sizes above. The application
/// before this one drew them narrower and writes no such field, also not when it
/// saves a document that had it.
const LAYOUT_KEY: &str = "layout_version";
const LAYOUT_VERSION: u64 = 2;
/// The room between neighbouring columns and rows. Two jacks and the handle of a
/// short cable fit side by side between plug-ins that show their knobs.
pub const COLUMN_GAP: f32 = 64.0;
const ROW_GAP: f32 = 24.0;
/// From one plug-in to the one below it.
pub const ROW_SPACING: f32 = PLUGIN_HEIGHT + ROW_GAP;
/// Nodes that are at most this far out of line still stand in one line.
const LINE: f32 = 24.0;

/// From an input to a plug-in, or from that to an output.
const BESIDE_PLUGIN: f32 = (IO_WIDTH + PLUGIN_WIDTH) / 2.0 + COLUMN_GAP;

const ORIGIN_X: f32 = 80.0;
const ORIGIN_Y: f32 = 180.0;
/// Smallest gap automatic placement leaves between two nodes.
const PLACEMENT_GAP: f32 = 24.0;

// Mirrors of src-cpp/include/SafetyLimits.h that graph_policy does not check.
const MAX_NODE_ID_BYTES: usize = 128;
const MAX_PLUGIN_PATH_BYTES: usize = 4096;
const MAX_CHANNELS: u32 = 64;
const MAX_MIDI_IDENTIFIER_BYTES: usize = 1024;
const MAX_MIDI_NAME_BYTES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Input,
    Output,
    Plugin,
    Midi,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Input => "input",
            Kind::Output => "output",
            Kind::Plugin => "plugin",
            Kind::Midi => "midi_input",
        }
    }

    fn default_name(self) -> &'static str {
        match self {
            Kind::Input => "Device Input",
            Kind::Output => "Device Output",
            Kind::Plugin => "VST3 Plugin",
            Kind::Midi => "MIDI Input",
        }
    }

    pub fn width(self) -> f32 {
        match self {
            Kind::Plugin => PLUGIN_WIDTH,
            _ => IO_WIDTH,
        }
    }

    /// The height at 100%.
    fn height(self) -> f32 {
        match self {
            Kind::Plugin => PLUGIN_HEIGHT,
            _ => CARD_HEIGHT,
        }
    }
}

/// How far apart the middles of two cards are, across and down, when the cards
/// touch. Their positions are as far apart, as each belongs to the same box.
fn touching(a: Kind, b: Kind) -> (f32, f32) {
    (
        (a.width() + b.width()) / 2.0,
        (a.height() + b.height()) / 2.0,
    )
}

/// From one column to the next.
fn column_step(left: Kind, right: Kind) -> f32 {
    touching(left, right).0 + COLUMN_GAP
}

/// From one row to the next.
fn row_step(upper: Kind, lower: Kind) -> f32 {
    touching(upper, lower).1 + ROW_GAP
}

/// The MIDI port a [`Kind::Midi`] node listens to. `identifier` is the
/// identity; `name` is only a label for when the device is missing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MidiBinding {
    pub identifier: String,
    pub name: String,
    pub protocol: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// Unique within the graph and referenced by connections and MIDI control
    /// bindings. Do not change it.
    pub id: String,
    /// Display name. A blank name falls back to the default for the kind.
    pub name: String,
    pub kind: Kind,
    pub x: f32,
    pub y: f32,
    pub bypassed: bool,
    pub muted: bool,
    /// Device channels of an input or output, `None` for other kinds. Prefer
    /// [`Graph::set_binding`], which also checks output ownership.
    pub binding: Option<DeviceBinding>,
    /// VST3 path of a plug-in, empty for other kinds.
    pub path: String,
    /// MIDI port of a [`Kind::Midi`] node, `None` for other kinds.
    pub midi_binding: Option<MidiBinding>,
    /// Whether the live plug-in takes MIDI, or `None` while unknown. This is a
    /// runtime observation: it is never loaded from or written to a document.
    pub accepts_midi: Option<bool>,
    plugin_channels: (u32, u32),
    extra: Arc<Map<String, Value>>,
}

impl Node {
    fn new(id: String, name: String, kind: Kind, (x, y): (f32, f32)) -> Self {
        Self {
            id,
            name,
            kind,
            x,
            y,
            bypassed: false,
            muted: false,
            binding: None,
            path: String::new(),
            midi_binding: None,
            accepts_midi: None,
            plugin_channels: if kind == Kind::Plugin { (2, 2) } else { (0, 0) },
            extra: Arc::default(),
        }
    }

    /// The left, top, right and bottom edge of the card at this zoom. Below
    /// `MIN_KNOB_ZOOM` a plug-in's card is lower, around the same middle.
    pub fn rect(&self, zoom: f32) -> [f32; 4] {
        let (x, y) = (self.x + NODE_WIDTH / 2.0, self.y + NODE_HEIGHT / 2.0);
        let height = if zoom < MIN_KNOB_ZOOM {
            CARD_HEIGHT
        } else {
            self.kind.height()
        };
        let (w, h) = (self.kind.width() / 2.0, height / 2.0);
        [x - w, y - h, x + w, y + h]
    }

    /// The room between this card and another at 100%, across and down. They
    /// lie on each other if both are negative.
    fn room(&self, other: &Self) -> (f32, f32) {
        let (across, down) = touching(self.kind, other.kind);
        (
            (self.x - other.x).abs() - across,
            (self.y - other.y).abs() - down,
        )
    }

    /// Audio channels this node receives: 1 is mono, 2 is stereo.
    pub fn input_channels(&self) -> u32 {
        match self.kind {
            Kind::Output => self.bound_channels(),
            _ => self.plugin_channels.0,
        }
    }

    /// Audio channels this node sends.
    pub fn output_channels(&self) -> u32 {
        match self.kind {
            Kind::Input => self.bound_channels(),
            _ => self.plugin_channels.1,
        }
    }

    fn bound_channels(&self) -> u32 {
        self.binding.as_ref().map_or(0, |b| b.channels.len() as u32)
    }

    /// Reads a document field the model does not interpret, for example
    /// `state`, `paramPages`, `pageCount`, `currentPage` or `collapsed`.
    pub fn metadata(&self, key: &str) -> Option<&Value> {
        self.extra.get(key)
    }

    /// Writes or, with `None`, removes an uninterpreted document field. Fields
    /// backed by a `Node` member are always written from that member.
    pub fn set_metadata(&mut self, key: &str, value: Option<Value>) {
        set_entry(&mut self.extra, key, value);
    }

    fn from_value(value: Value) -> Result<(Self, bool), String> {
        let Value::Object(mut fields) = value else {
            return Err("every graph node must be an object".into());
        };
        let id = take_string(&mut fields, "id")
            .filter(|id| !id.is_empty())
            .ok_or("every graph node needs an id")?;
        let kind = match take_string(&mut fields, "type").as_deref() {
            Some("input") => Kind::Input,
            Some("output") => Kind::Output,
            Some("plugin") => Kind::Plugin,
            Some("midi_input") => Kind::Midi,
            other => {
                return Err(format!(
                    "node “{id}” has an unsupported type {:?}",
                    other.unwrap_or_default()
                ))
            }
        };
        let (x, y) = (
            take_coordinate(&mut fields, "x"),
            take_coordinate(&mut fields, "y"),
        );
        let positioned = x.is_some() || y.is_some();
        let (default_x, default_y) = match kind {
            Kind::Input => (50.0, ORIGIN_Y),
            Kind::Output => (820.0, ORIGIN_Y),
            Kind::Plugin => (380.0, ORIGIN_Y),
            Kind::Midi => (80.0, 420.0),
        };
        let position = (x.unwrap_or(default_x), y.unwrap_or(default_y));
        let mut node = Node::new(id, String::new(), kind, position);
        node.bypassed = take_bool(&mut fields, "bypassed");
        node.muted = take_bool(&mut fields, "muted");
        node.path = take_string(&mut fields, "path").unwrap_or_default();
        // Capability is re-established by the live plug-in, never by a file.
        fields.remove("accepts_midi");
        fields.remove("acceptsMidi");

        let label = if kind == Kind::Plugin {
            "pluginLabel"
        } else {
            "label"
        };
        node.name = take_string(&mut fields, label)
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| default_name(kind, &node.path));

        match kind {
            Kind::Input | Kind::Output => node.binding = Some(take_binding(&mut fields, kind)?),
            Kind::Plugin => {
                let mut width = |key: &str| match fields.remove(key).and_then(|v| v.as_u64()) {
                    Some(count) if count > u64::from(MAX_CHANNELS) => Err(format!(
                        "plug-in “{}” declares {count} channels; the maximum is {MAX_CHANNELS}",
                        node.name
                    )),
                    count => Ok(count.map_or(2, |count| count as u32)),
                };
                node.plugin_channels = (width("num_inputs")?, width("num_outputs")?);
            }
            Kind::Midi => {
                node.midi_binding = fields
                    .remove("midi_binding")
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|error| {
                        format!("“{}” has an invalid MIDI binding: {error}", node.name)
                    })?;
            }
        }
        node.extra = Arc::new(fields);
        Ok((node, positioned))
    }

    fn to_value(&self, include_runtime: bool) -> Value {
        let mut fields = Map::clone(&self.extra);
        let mut set = |key: &str, value: Value| {
            fields.insert(key.to_string(), value);
        };
        set("id", json!(self.id));
        set("type", json!(self.kind.as_str()));
        set("x", coordinate(self.x));
        set("y", coordinate(self.y));
        // MIDI inputs have neither control, so they only appear if requested.
        if self.kind != Kind::Midi || self.bypassed {
            set("bypassed", json!(self.bypassed));
        }
        if self.kind != Kind::Midi || self.muted {
            set("muted", json!(self.muted));
        }
        if self.kind != Kind::Midi {
            set("path", json!(self.path));
            set("num_inputs", json!(self.input_channels()));
            set("num_outputs", json!(self.output_channels()));
        }
        if let Some(binding) = &self.binding {
            set(
                "device_binding",
                json!({ "mode": binding.mode, "channels": binding.channels }),
            );
        }
        if let Some(binding) = &self.midi_binding {
            set("midi_binding", json!(binding));
        }
        let name = self.name.trim();
        if self.kind == Kind::Plugin {
            if !name.is_empty() {
                set("pluginLabel", json!(name));
            }
        } else if !name.is_empty() && name != self.kind.default_name() {
            set("label", json!(name));
        }
        if include_runtime {
            if let Some(accepts) = self.accepts_midi {
                set("accepts_midi", json!(accepts));
            }
        }
        Value::Object(fields)
    }
}

/// One cable between two nodes.
#[derive(Clone, Debug, PartialEq)]
pub struct Connection {
    pub source: String,
    pub target: String,
    /// A MIDI cable, as opposed to an audio cable.
    pub midi: bool,
    /// MIDI channels (1 to 16) let through by a MIDI cable; empty means all.
    /// Prefer [`Graph::set_midi_channels`], which rejects invalid numbers.
    pub midi_channels: Vec<u8>,
    /// Explicit audio routing. `None` pairs channel n with channel n.
    route: Option<ChannelMap>,
}

/// Explicit channel pairs, valid only for the node widths they were made for.
/// After a mono/stereo change the cable falls back to default pairing.
#[derive(Clone, Debug, PartialEq)]
struct ChannelMap {
    widths: (u32, u32),
    pairs: Pairs,
}

/// `(source, target)` channels, zero-based and relative to each node.
type Pairs = Vec<(u32, u32)>;

impl Connection {
    fn new(source: &str, target: &str, midi: bool) -> Self {
        Self {
            source: source.to_string(),
            target: target.to_string(),
            midi,
            midi_channels: Vec::new(),
            route: None,
        }
    }

    fn joins(&self, source: &str, target: &str) -> bool {
        self.source == source && self.target == target
    }
}

/// A routing graph. `Default` is an empty graph.
#[derive(Clone, Debug, PartialEq)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub connections: Vec<Connection>,
    extra: Arc<Map<String, Value>>,
}

impl Default for Graph {
    fn default() -> Self {
        let mut extra = Map::new();
        extra.insert("midi_control_bindings".into(), json!([]));
        Self {
            nodes: Vec::new(),
            connections: Vec::new(),
            extra: Arc::new(extra),
        }
    }
}

impl Graph {
    /// Loads a preset or an engine capture of any schema version up to v4.
    ///
    /// Fails if the document cannot be represented: malformed or duplicate
    /// nodes, unknown endpoints, impossible channels, duplicate routes. Rules
    /// that a user can repair in the editor (channel ownership, device limits,
    /// cycles, entitlement) are left to [`Graph::validate`].
    ///
    /// A v4 document with a missing or malformed `midi_control_bindings` keeps
    /// it that way, so `presets` and `midi_control` can still report it.
    pub fn from_json(value: &Value) -> Result<Self, String> {
        let mut document = value.clone();
        presets::migrate_preset_graph(&mut document)?;
        let Value::Object(mut extra) = document else {
            return Err("preset graph root must be an object".into());
        };
        let nodes = take_array(&mut extra, "nodes")?;
        let connections = take_array(&mut extra, "connections")?;
        extra.remove("schema_version");
        extra.remove(LAYOUT_KEY);
        if nodes.len() > graph_policy::NATIVE_GRAPH_NODE_LIMIT as usize {
            return Err(node_limit_message());
        }
        if connections.len() > graph_policy::NATIVE_GRAPH_CONNECTION_LIMIT {
            return Err(connection_limit_message());
        }

        let mut graph = Graph {
            nodes: Vec::with_capacity(nodes.len()),
            connections: Vec::new(),
            extra: Arc::new(extra),
        };
        let mut any_positioned = false;
        for value in nodes {
            let (node, positioned) = Node::from_value(value)?;
            if graph.node(&node.id).is_some() {
                return Err(format!("duplicate node id “{}”", node.id));
            }
            any_positioned |= positioned;
            graph.nodes.push(node);
        }
        for value in connections {
            graph.read_connection(value)?;
        }
        for connection in &mut graph.connections {
            if let Some(map) = &mut connection.route {
                map.pairs.sort_unstable();
                if map.pairs == default_pairs(map.widths) {
                    connection.route = None;
                }
            }
        }
        if !any_positioned {
            graph.auto_layout();
        }
        Ok(graph)
    }

    /// Whether the cards of a preset document are where somebody put them in
    /// this application. Any other document was arranged for narrower cards,
    /// and wants [`Graph::spread`].
    pub fn has_own_places(document: &Value) -> bool {
        let version = document.get(LAYOUT_KEY).and_then(Value::as_u64);
        version.is_some_and(|version| version >= LAYOUT_VERSION)
    }

    /// Serializes a complete schema v4 document, ready for
    /// `presets::format_preset_json`, `presets::merge_ui_graph` and the session
    /// commands. The C++ engine itself reads at most v3: a graph sent straight
    /// to it must first pass `midi_control::strip_for_audio_session`.
    pub fn to_json(&self) -> Value {
        self.encode(false)
    }

    fn encode(&self, include_runtime: bool) -> Value {
        let mut root = Map::clone(&self.extra);
        let nodes = self.nodes.iter().map(|n| n.to_value(include_runtime));
        let mut connections = Vec::with_capacity(self.connections.len() * 2);
        for connection in &self.connections {
            let (source, target) = (&connection.source, &connection.target);
            if connection.midi {
                let mut value = json!({ "kind": "midi", "source": source, "target": target });
                let channels = canonical_midi_channels(&connection.midi_channels);
                if !channels.is_empty() {
                    value["filter"] = json!({ "channels": channels });
                }
                connections.push(value);
            } else {
                for (from, to) in self.channel_pairs(connection) {
                    connections.push(json!({
                        "kind": "audio",
                        "source": source,
                        "source_channel": from,
                        "target": target,
                        "target_channel": to,
                    }));
                }
            }
        }
        root.insert(
            "schema_version".into(),
            presets::PRESET_SCHEMA_VERSION.into(),
        );
        root.insert(LAYOUT_KEY.into(), LAYOUT_VERSION.into());
        root.insert("nodes".into(), nodes.collect());
        root.insert("connections".into(), Value::Array(connections));
        Value::Object(root)
    }

    /// First-run graph for a device with the given channel counts: "Mic 1"
    /// (mono) feeding the first output pair, or the only output channel. The
    /// mono microphone is sent to both sides of a stereo output.
    ///
    /// A direction with no channels gets no node, which [`Graph::validate`]
    /// reports as not runnable.
    pub fn starter(inputs: usize, outputs: usize) -> Self {
        let mut graph = Graph::default();
        if inputs > 0 {
            let position = (ORIGIN_X, ORIGIN_Y);
            let mut mic = Node::new(
                "device-input-1".into(),
                "Mic 1".into(),
                Kind::Input,
                position,
            );
            mic.binding = Some(DeviceBinding::mono(0));
            graph.nodes.push(mic);
        }
        if outputs > 0 {
            // Two columns away, leaving room for the first plug-in.
            let position = (ORIGIN_X + 2.0 * BESIDE_PLUGIN, ORIGIN_Y);
            let mut output = Node::new(
                "device-output-1".into(),
                "Main Output".into(),
                Kind::Output,
                position,
            );
            output.binding = Some(if outputs == 1 {
                DeviceBinding::mono(0)
            } else {
                DeviceBinding::stereo([0, 1])
            });
            graph.nodes.push(output);
        }
        if inputs > 0 && outputs > 0 {
            let mut cable = Connection::new("device-input-1", "device-output-1", false);
            if outputs > 1 {
                cable.route = Some(ChannelMap {
                    widths: (1, 2),
                    pairs: vec![(0, 0), (0, 1)],
                });
            }
            graph.connections.push(cable);
        }
        graph
    }

    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|node| node.id == id)
    }

    pub fn node_mut(&mut self, id: &str) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|node| node.id == id)
    }

    /// Adds an unconnected device input (`input == true`) or output and returns
    /// its id. Fails if the binding is not one channel or one adjacent L/R
    /// pair, or if another output already owns one of the channels.
    pub fn add_io(&mut self, input: bool, binding: DeviceBinding) -> Result<String, String> {
        self.check_node_limit()?;
        let (kind, prefix) = if input {
            (Kind::Input, "device-input")
        } else {
            (Kind::Output, "device-output")
        };
        self.check_binding(kind, &binding, None)?;
        let id = self.fresh_id(prefix);
        let name = self.unique_name(kind.default_name());
        let mut node = Node::new(id.clone(), name, kind, self.placement(kind));
        node.binding = Some(binding);
        self.nodes.push(node);
        Ok(id)
    }

    /// Rebinds an input or output to other device channels, keeping its cables.
    /// Same checks as [`Graph::add_io`].
    pub fn set_binding(&mut self, id: &str, binding: DeviceBinding) -> Result<(), String> {
        let node = self.node(id).ok_or_else(|| unknown_node(id))?;
        if !matches!(node.kind, Kind::Input | Kind::Output) {
            return Err(format!("“{}” is not a device input or output", node.name));
        }
        self.check_binding(node.kind, &binding, Some(id))?;
        if let Some(node) = self.node_mut(id) {
            node.binding = Some(binding);
        }
        Ok(())
    }

    /// Adds an unconnected stereo plug-in and returns its id. A blank name
    /// becomes the file name of the VST3.
    pub fn add_plugin(&mut self, path: &str, name: &str) -> Result<String, String> {
        self.check_node_limit()?;
        if path.trim().is_empty() {
            return Err("a plug-in needs a file path".into());
        }
        if path.len() > MAX_PLUGIN_PATH_BYTES {
            return Err("the plug-in path is too long".into());
        }
        let name = match name.trim() {
            "" => default_name(Kind::Plugin, path),
            name => name.to_string(),
        };
        let id = self.fresh_id("plugin");
        let mut node = Node::new(id.clone(), name, Kind::Plugin, self.placement(Kind::Plugin));
        node.path = path.to_string();
        self.nodes.push(node);
        Ok(id)
    }

    /// Adds a plug-in into the signal path and returns its id.
    ///
    /// * `after` an input or plug-in: takes over all of its outgoing audio
    ///   cables, or extends the chain if it has none.
    /// * `after` an output: goes directly before that output.
    /// * `None`: goes before the first output that receives audio, else before
    ///   the first output. With no output the plug-in is left unconnected.
    ///
    /// Every destination keeps exactly the source channels it had. Fails if
    /// that takes more than the two channels of the new plug-in.
    ///
    /// Nodes to the right move over when there is not enough room.
    pub fn insert_plugin(
        &mut self,
        path: &str,
        name: &str,
        after: Option<&str>,
    ) -> Result<String, String> {
        let anchor = match after {
            Some(id) => Some(self.node(id).ok_or_else(|| unknown_node(id))?),
            None => {
                let mut outputs = self.nodes.iter().filter(|n| n.kind == Kind::Output);
                let first = outputs.clone().next();
                outputs
                    .find(|n| self.connections.iter().any(|c| !c.midi && c.target == n.id))
                    .or(first)
            }
        };
        let Some(anchor) = anchor else {
            return self.add_plugin(path, name);
        };
        if anchor.kind == Kind::Midi {
            return Err(format!(
                "“{}” carries MIDI; choose an audio node to insert after",
                anchor.name
            ));
        }
        let before = anchor.kind == Kind::Output;
        let (anchor_id, anchor_y) = (anchor.id.clone(), anchor.y);

        let moves = |c: &Connection| {
            let end = if before { &c.target } else { &c.source };
            !c.midi && *end == anchor_id
        };
        let cables: Vec<&Connection> = self.connections.iter().filter(|c| moves(c)).collect();

        let mut next = self.clone();
        let id = next.add_plugin(path, name)?;
        // The new plug-in has stereo ports, which fit the cables of a stereo
        // anchor as they are. Carry the actual routing of any other width
        // through it, even when a source feeds several different outputs.
        let mut maps = Vec::new();
        if before && anchor.input_channels() == 1 {
            for c in &cables {
                maps.push((c.source.clone(), id.clone(), self.channel_pairs(c)));
            }
        } else if !before && !matches!(anchor.output_channels(), 0 | 2) && !cables.is_empty() {
            let (incoming, onward) = self.split_for_stereo(&cables)?;
            maps.push((anchor_id.clone(), id.clone(), incoming));
            for (c, pairs) in cables.iter().zip(onward) {
                maps.push((id.clone(), c.target.clone(), pairs));
            }
        }
        for cable in next.connections.iter_mut().filter(|c| moves(c)) {
            if before {
                cable.target = id.clone();
            } else {
                cable.source = id.clone();
            }
        }
        let (source, target) = if before {
            (&id, &anchor_id)
        } else {
            (&anchor_id, &id)
        };
        let cable = Connection::new(source, target, false);
        if !next.channel_pairs(&cable).is_empty() {
            next.connections.push(cable);
        }
        for (source, target, pairs) in maps {
            next.map_channels(&source, &target, &pairs)?;
        }
        next.check_connection_limit()?;
        next.place_in_path(&id, anchor_y);
        *self = next;
        Ok(id)
    }

    /// Adds an unconnected MIDI input and returns its id. `identifier` is the
    /// backend's port identifier; `name` labels both the port and the node.
    pub fn add_midi(&mut self, identifier: &str, name: &str) -> Result<String, String> {
        self.check_node_limit()?;
        let count = self.nodes.iter().filter(|n| n.kind == Kind::Midi).count();
        if count >= graph_policy::MAX_MIDI_INPUT_NODES {
            return Err(format!(
                "a graph may contain at most {} MIDI inputs",
                graph_policy::MAX_MIDI_INPUT_NODES
            ));
        }
        let name = name.trim();
        if identifier.trim().is_empty() || name.is_empty() {
            return Err("a MIDI input needs a device identifier and name".into());
        }
        if identifier.len() > MAX_MIDI_IDENTIFIER_BYTES || name.len() > MAX_MIDI_NAME_BYTES {
            return Err("the MIDI device identifier or name is too long".into());
        }
        let id = self.fresh_id("midi-input");
        let position = self.placement(Kind::Midi);
        let mut node = Node::new(id.clone(), name.to_string(), Kind::Midi, position);
        node.midi_binding = Some(MidiBinding {
            identifier: identifier.to_string(),
            name: name.to_string(),
            protocol: "midi1".into(),
        });
        self.nodes.push(node);
        Ok(id)
    }

    /// Connects two nodes. A cable from a MIDI input is a MIDI cable, any other
    /// is audio.
    ///
    /// Channels pair one to one. As in the rest of PatchTray (rule V23), a
    /// mono/stereo mix routes only channel 1; use [`Graph::set_channel_pairs`]
    /// to spread or fold deliberately.
    ///
    /// Fails on wrong directions, existing cables, cycles, and plug-ins known
    /// not to accept MIDI. While `accepts_midi` is `None` the cable is allowed
    /// and the engine has the final say.
    pub fn connect(&mut self, source: &str, target: &str) -> Result<(), String> {
        let cable = self.candidate(source, target)?;
        self.connections.push(cable);
        self.check_connection_limit().inspect_err(|_| {
            self.connections.pop();
        })
    }

    /// Connects two nodes for audio with these channel pairs. Only they count
    /// towards the connection limit, not the default pairs of such a cable.
    pub fn connect_channels(
        &mut self,
        source: &str,
        target: &str,
        pairs: &[(u32, u32)],
    ) -> Result<(), String> {
        let cable = self.candidate(source, target)?;
        self.connections.push(cable);
        let mapped = self.map_channels(source, target, pairs);
        let result = mapped.and_then(|_| self.check_connection_limit());
        if result.is_err() {
            self.connections.pop();
        }
        result
    }

    /// Check a destination without cloning any plug-in state or changing the patch.
    pub fn candidate(&self, source: &str, target: &str) -> Result<Connection, String> {
        let from = self.node(source).ok_or_else(|| unknown_node(source))?;
        let to = self.node(target).ok_or_else(|| unknown_node(target))?;
        if source == target {
            return Err(format!("“{}” cannot be connected to itself", from.name));
        }
        if from.kind == Kind::Output {
            return Err(format!(
                "“{}” is an output and cannot send audio",
                from.name
            ));
        }
        if matches!(to.kind, Kind::Input | Kind::Midi) {
            return Err(format!(
                "“{}” is an input and cannot receive a cable",
                to.name
            ));
        }
        let midi = from.kind == Kind::Midi;
        if midi && to.kind != Kind::Plugin {
            return Err("MIDI inputs can only be connected to plug-ins".into());
        }
        if midi && to.accepts_midi == Some(false) {
            return Err(format!("“{}” does not accept MIDI input", to.name));
        }
        if self.connections.iter().any(|c| c.joins(source, target)) {
            return Err(format!(
                "“{}” is already connected to “{}”",
                from.name, to.name
            ));
        }
        let cable = Connection::new(source, target, midi);
        if !midi && self.channel_pairs(&cable).is_empty() {
            return Err(format!(
                "“{}” and “{}” have no audio channels to connect",
                from.name, to.name
            ));
        }
        if self.reaches(target, source) {
            return Err(format!(
                "connecting “{}” to “{}” would create a feedback loop",
                from.name, to.name
            ));
        }
        Ok(cable)
    }

    /// Insert into just one audio cable. A branch, and any custom channel pairs
    /// on that branch, must keep exactly the same source and destination. Fails
    /// if that takes more than the two channels of the new plug-in.
    pub fn insert_on_cable(
        &mut self,
        path: &str,
        name: &str,
        from: &str,
        to: &str,
    ) -> Result<String, String> {
        let link = self
            .connections
            .iter()
            .find(|c| c.joins(from, to))
            .ok_or("That cable was disconnected.")?;
        if link.midi {
            return Err("Choose an audio cable to insert an effect.".into());
        }
        if self.channel_pairs(link).is_empty() {
            return Err("This cable has no audio channels.".into());
        }
        let (incoming, onward) = self.split_for_stereo(&[link])?;
        let a = self.node(from).ok_or_else(|| unknown_node(from))?;
        let b = self.node(to).ok_or_else(|| unknown_node(to))?;
        let y = (a.y + b.y) * 0.5;
        let mut next = self.clone();
        let id = next.add_plugin(path, name)?;
        next.disconnect(from, to);
        let hops = [
            (from, id.as_str(), &incoming),
            (id.as_str(), to, &onward[0]),
        ];
        for (source, target, pairs) in hops {
            let cable = next.candidate(source, target)?;
            next.connections.push(cable);
            next.map_channels(source, target, pairs)?;
        }
        next.check_connection_limit()?;
        next.place_in_path(&id, y);
        *self = next;
        Ok(id)
    }

    /// Channel pairs into, and per cable out of, a stereo effect placed on some
    /// or all of the audio cables of one source.
    fn split_for_stereo(&self, cables: &[&Connection]) -> Result<(Pairs, Vec<Pairs>), String> {
        let mut routes = Vec::new();
        for (index, cable) in cables.iter().enumerate() {
            for (source, target) in self.channel_pairs(cable) {
                routes.push((source, (index, target)));
            }
        }
        routes.sort_unstable();
        let source = cables.first().and_then(|c| self.node(&c.source));
        let lanes: Option<Vec<u32>> = if source.is_some_and(|n| n.output_channels() == 2) {
            Some(routes.iter().map(|route| route.0).collect())
        } else {
            stereo_lanes(&routes)
        };
        let Some(lanes) = lanes else {
            let from = source.map_or("", |n| n.name.as_str());
            return Err(match cables {
                [cable] => format!(
                    "The cable from “{from}” to “{}” carries more separate channels than a stereo effect can. Change its channel map first.",
                    self.node(&cable.target).map_or("", |n| n.name.as_str())
                ),
                _ => format!(
                    "“{from}” sends more separate channels than one stereo effect can carry. Select one of its cables and insert the effect there."
                ),
            });
        };
        let mut incoming: Pairs = Vec::new();
        let mut onward: Vec<Pairs> = vec![Vec::new(); cables.len()];
        for ((source, (index, target)), lane) in routes.into_iter().zip(lanes) {
            incoming.push((source, lane));
            onward[index].push((lane, target));
        }
        Ok((incoming, onward))
    }

    pub fn place_plugin(&mut self, id: &str, x: f32, y: f32) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        let (x, y) = (x - NODE_WIDTH / 2., y - NODE_HEIGHT / 2.);
        // Keep the nearest clear position instead of moving the card through
        // all rows below it.
        let reach = |n: &Node| {
            let (w, h) = touching(Kind::Plugin, n.kind);
            (w + PLACEMENT_GAP, h + PLACEMENT_GAP)
        };
        let clear = |px: f32, py: f32| {
            self.nodes.iter().all(|n| {
                let (w, h) = reach(n);
                n.id == id || (px - n.x).abs() >= w || (py - n.y).abs() >= h
            })
        };
        let position = if clear(x, y) {
            (x, y)
        } else {
            self.nodes
                .iter()
                .filter(|n| n.id != id)
                .flat_map(|n| {
                    let (w, h) = reach(n);
                    [
                        (x, n.y - h - 1.),
                        (x, n.y + h + 1.),
                        (n.x - w - 1., y),
                        (n.x + w + 1., y),
                    ]
                })
                .filter(|&(a, b)| clear(a, b))
                .min_by(|a, b| {
                    let distance = |p: &(f32, f32)| (p.0 - x).abs() + (p.1 - y).abs();
                    distance(a).total_cmp(&distance(b))
                })
                .unwrap_or_else(|| self.free_slot(Kind::Plugin, x, y, id))
        };
        if let Some(node) = self.node_mut(id) {
            (node.x, node.y) = position;
        }
    }

    /// Removes the cable between two nodes. Returns whether there was one.
    pub fn disconnect(&mut self, source: &str, target: &str) -> bool {
        let count = self.connections.len();
        self.connections.retain(|c| !c.joins(source, target));
        self.connections.len() != count
    }

    /// Removes a node and its cables. Returns `false`, changing nothing, if the
    /// node is unknown or is the last input or output (rule V15; see
    /// [`Graph::is_last_io`]).
    ///
    /// Neighbours are not reconnected, and MIDI control bindings that target
    /// the node are kept so that undo restores them.
    pub fn remove(&mut self, id: &str) -> bool {
        if self.node(id).is_none() || self.is_last_io(id) {
            return false;
        }
        self.nodes.retain(|node| node.id != id);
        self.connections
            .retain(|c| c.source != id && c.target != id);
        true
    }

    /// Whether `id` is the only input or the only output, which must stay.
    pub fn is_last_io(&self, id: &str) -> bool {
        self.node(id).is_some_and(|node| {
            matches!(node.kind, Kind::Input | Kind::Output)
                && self.nodes.iter().filter(|n| n.kind == node.kind).count() == 1
        })
    }

    /// The `(source, target)` channel pairs an audio cable carries, zero-based
    /// and relative to each node. Empty for MIDI cables. Fewer pairs than
    /// either node has channels means some channel stays silent (rule V23).
    pub fn channel_pairs(&self, connection: &Connection) -> Pairs {
        if connection.midi {
            return Vec::new();
        }
        let widths = self.widths(&connection.source, &connection.target);
        match &connection.route {
            Some(map) if map.widths == widths => map.pairs.clone(),
            _ => default_pairs(widths),
        }
    }

    /// Routes an existing audio cable explicitly, for example `[(0, 0), (0, 1)]`
    /// to hear a mono source on both sides. An empty slice restores one-to-one
    /// pairing, and so does a later change of either node between mono and
    /// stereo.
    pub fn set_channel_pairs(
        &mut self,
        source: &str,
        target: &str,
        pairs: &[(u32, u32)],
    ) -> Result<(), String> {
        let (index, previous) = self.map_channels(source, target, pairs)?;
        self.check_connection_limit().inspect_err(|_| {
            self.connections[index].route = previous;
        })
    }

    /// [`Graph::set_channel_pairs`] without the connection limit, for an edit
    /// that checks its finished graph. Returns the cable and its previous map.
    fn map_channels(
        &mut self,
        source: &str,
        target: &str,
        pairs: &[(u32, u32)],
    ) -> Result<(usize, Option<ChannelMap>), String> {
        let widths = self.widths(source, target);
        let mut pairs = pairs.to_vec();
        pairs.sort_unstable();
        pairs.dedup();
        if pairs.iter().any(|&(s, t)| s >= widths.0 || t >= widths.1) {
            return Err("the cable has no such channel".into());
        }
        let index = self
            .connections
            .iter()
            .position(|c| !c.midi && c.joins(source, target))
            .ok_or("there is no audio cable between these nodes")?;
        let route = (!pairs.is_empty() && pairs != default_pairs(widths))
            .then_some(ChannelMap { widths, pairs });
        let previous = std::mem::replace(&mut self.connections[index].route, route);
        Ok((index, previous))
    }

    /// Limits a MIDI cable to some channels (1 to 16). Empty means all.
    pub fn set_midi_channels(
        &mut self,
        source: &str,
        target: &str,
        channels: &[u8],
    ) -> Result<(), String> {
        if channels.iter().any(|channel| !(1..=16).contains(channel)) {
            return Err("MIDI channels are numbered 1 to 16".into());
        }
        let cable = self
            .connections
            .iter_mut()
            .find(|c| c.midi && c.joins(source, target))
            .ok_or("there is no MIDI cable between these nodes")?;
        cable.midi_channels = canonical_midi_channels(channels);
        Ok(())
    }

    /// Arranges nodes in columns that follow the signal from left to right:
    /// inputs first, outputs last, each plug-in right of everything feeding it.
    /// Deterministic, and safe on graphs that contain a cycle.
    pub fn auto_layout(&mut self) {
        let edges = self.edges();
        let mut feeds = vec![Vec::new(); self.nodes.len()];
        let mut fed_by = vec![Vec::new(); self.nodes.len()];
        for &(source, target) in &edges {
            feeds[source].push(target);
            fed_by[target].push(source);
        }

        // Longest path from any source. Nodes on a cycle never become ready and
        // keep the best column their acyclic feeders gave them.
        let mut column: Vec<usize> = self
            .nodes
            .iter()
            .map(|n| usize::from(matches!(n.kind, Kind::Plugin | Kind::Output)))
            .collect();
        let mut waiting: Vec<usize> = fed_by.iter().map(Vec::len).collect();
        let mut ready: VecDeque<usize> = (0..self.nodes.len())
            .filter(|&index| waiting[index] == 0)
            .collect();
        while let Some(source) = ready.pop_front() {
            for &target in &feeds[source] {
                column[target] = column[target].max(column[source] + 1);
                waiting[target] -= 1;
                if waiting[target] == 0 {
                    ready.push_back(target);
                }
            }
        }
        let is_output = |index: usize| self.nodes[index].kind == Kind::Output;
        let last = (0..self.nodes.len())
            .filter(|&index| !is_output(index))
            .map(|index| column[index] + 1)
            .max()
            .unwrap_or(0);
        let mut columns = vec![Vec::new(); last + 1];
        for index in 0..self.nodes.len() {
            columns[if is_output(index) {
                last
            } else {
                column[index]
            }]
            .push(index);
        }

        // Order each column by the average height of what feeds it, so that
        // cables mostly run straight, then by where the user had the nodes.
        let heights: Vec<f32> = columns
            .iter()
            .map(|members| {
                let cards = members.iter().map(|&i| self.nodes[i].kind.height());
                cards.map(|h| h + ROW_GAP).sum::<f32>() - ROW_GAP
            })
            .collect();
        let tallest = heights.iter().copied().fold(PLUGIN_HEIGHT, f32::max);
        // A single row stands at the origin.
        let centre = ORIGIN_Y + (tallest - PLUGIN_HEIGHT) / 2.0;
        let mut placed: Vec<Option<f32>> = vec![None; self.nodes.len()];
        let (mut x, mut last_kind) = (ORIGIN_X, None);
        for (mut members, height) in columns.into_iter().zip(heights) {
            let rank = |index: usize| {
                let feeders: Vec<f32> = fed_by[index].iter().filter_map(|&f| placed[f]).collect();
                if feeders.is_empty() {
                    f32::INFINITY
                } else {
                    feeders.iter().sum::<f32>() / feeders.len() as f32
                }
            };
            members.sort_by(|&a, &b| {
                let (left, right) = (&self.nodes[a], &self.nodes[b]);
                (rank(a).total_cmp(&rank(b)))
                    .then((left.kind == Kind::Midi).cmp(&(right.kind == Kind::Midi)))
                    .then(left.y.total_cmp(&right.y))
                    .then(a.cmp(&b))
            });
            // The widest card decides how far the next column is.
            let kinds = members.iter().map(|&i| self.nodes[i].kind);
            let Some(widest) = kinds.max_by(|a, b| a.width().total_cmp(&b.width())) else {
                continue;
            };
            x += last_kind.map_or(0.0, |last| column_step(last, widest));
            last_kind = Some(widest);
            let mut top = centre - height / 2.0;
            for index in members {
                let node = &mut self.nodes[index];
                let height = node.kind.height();
                (node.x, node.y) = (x, top + height / 2.0);
                placed[index] = Some(node.y);
                top += height + ROW_GAP;
            }
        }
    }

    /// Moves the cards of a preset apart if any of them lie on each other, as
    /// they do in one that was arranged for the narrow cards of an earlier
    /// version. Otherwise nothing moves at all. Not for a document that
    /// [`Graph::has_own_places`]: there a pile is what somebody made.
    ///
    /// Lines of cards move as one, to the right and down, so columns and rows
    /// stay what they are, no card passes another and none gets closer.
    pub fn spread(&mut self) {
        let lie = |(across, down): (f32, f32)| across < 0.0 && down < 0.0;
        let mut pairs = (0..self.nodes.len()).flat_map(|a| (0..a).map(move |b| (a, b)));
        if !pairs.any(|(a, b)| lie(self.nodes[a].room(&self.nodes[b]))) {
            return;
        }
        let columns = Lines::new(self.nodes.iter().map(|n| n.x).collect(), |_, _| false);
        // Two cards of one column never share a row, so that one can move.
        let rows = Lines::new(self.nodes.iter().map(|n| n.y).collect(), |a, b| {
            columns.of[a] == columns.of[b]
        });
        // Cards that are beside each other, or that are quicker to put there.
        let across = columns.spread(|a, b| {
            let (a_node, b_node) = (&self.nodes[a], &self.nodes[b]);
            let (across, down) = a_node.room(b_node);
            let nearer = COLUMN_GAP - across <= ROW_GAP - down;
            let beside = across >= 0.0 || rows.of[a] == rows.of[b] || nearer;
            let close = down < 0.0 && across < COLUMN_GAP && columns.of[a] != columns.of[b];
            (close && beside).then(|| column_step(a_node.kind, b_node.kind))
        });
        for (node, x) in self.nodes.iter_mut().zip(across) {
            node.x = x;
        }
        // The others are over each other.
        let down = rows.spread(|a, b| {
            let (a_node, b_node) = (&self.nodes[a], &self.nodes[b]);
            let (across, down) = a_node.room(b_node);
            let close = across < 0.0 && down < ROW_GAP;
            close.then(|| row_step(a_node.kind, b_node.kind))
        });
        for (node, y) in self.nodes.iter_mut().zip(down) {
            node.y = y;
        }
    }

    /// Checks everything that would stop this graph from running: entitlement,
    /// structure, native limits and, with `caps`, the device's channels.
    ///
    /// Errors keep the format of [`graph_policy::authorize_session_graph`]:
    /// often a JSON object with a stable `code` and a `message`. Pass them
    /// through [`error_message`] before showing them.
    pub fn validate(&self, is_pro: bool, caps: Option<&DeviceCapabilities>) -> Result<(), String> {
        for node in &self.nodes {
            self.check_native_node(node)?;
        }
        graph_policy::authorize_session_graph(&self.encode(true), is_pro, caps).map(|_| ())
    }

    /// Limits the engine enforces but `authorize_session_graph` does not.
    fn check_native_node(&self, node: &Node) -> Result<(), String> {
        let name = &node.name;
        if node.id.len() > MAX_NODE_ID_BYTES {
            return Err(rule(
                codes::V25,
                format!("“{name}” has an id that is too long."),
            ));
        }
        match (node.kind, &node.binding) {
            (Kind::Plugin, _) if node.path.trim().is_empty() => {
                Err(rule(codes::V25, format!("“{name}” has no plug-in file.")))
            }
            (Kind::Plugin, _) if node.path.len() > MAX_PLUGIN_PATH_BYTES => Err(rule(
                codes::V25,
                format!("“{name}” has a plug-in path that is too long."),
            )),
            (Kind::Input | Kind::Output, None) => Err(rule(
                codes::V31,
                format!("Choose a device channel for “{name}”."),
            )),
            (Kind::Input | Kind::Output, Some(binding))
                if binding.channels.iter().any(|c| *c >= MAX_CHANNELS) =>
            {
                Err(rule(
                    codes::V7,
                    format!("“{name}” uses a channel beyond the supported {MAX_CHANNELS}."),
                ))
            }
            _ => Ok(()),
        }
    }

    /// Stores freshly captured plug-in states, keyed by node id, as returned by
    /// `capture_plugin_states`. Returns how many plug-ins were updated.
    ///
    /// Only the id is matched, so pass states captured for this graph's own
    /// nodes. For a whole engine graph use [`Graph::merge_engine_capture`].
    pub fn merge_plugin_states(&mut self, states: &HashMap<String, String>) -> usize {
        let mut updated = 0;
        for node in self.nodes.iter_mut().filter(|n| n.kind == Kind::Plugin) {
            if let Some(state) = states.get(&node.id) {
                node.set_metadata("state", Some(json!(state)));
                updated += 1;
            }
        }
        updated
    }

    /// Takes plug-in state from a full engine graph and nothing else: nodes,
    /// cables and layout stay as edited. Returns how many plug-ins changed.
    ///
    /// State is only accepted for the same id, path and channel counts, and
    /// never for `unavailable` ids, matching `presets::merge_ui_graph`.
    pub fn merge_engine_capture(
        &mut self,
        engine: &Value,
        unavailable: &[String],
    ) -> Result<usize, String> {
        let captured = engine
            .get("nodes")
            .and_then(Value::as_array)
            .ok_or("engine graph nodes must be an array")?;
        let mut states = HashMap::new();
        for value in captured {
            let text = |key: &str| value.get(key).and_then(Value::as_str);
            let width = |key: &str| value.get(key).and_then(Value::as_u64);
            let (Some(id), Some(state)) = (text("id"), text("state")) else {
                continue;
            };
            let same_plugin = self.node(id).is_some_and(|node| {
                node.kind == Kind::Plugin
                    && text("type") == Some("plugin")
                    && text("path") == Some(node.path.as_str())
                    && width("num_inputs") == Some(node.input_channels().into())
                    && width("num_outputs") == Some(node.output_channels().into())
            });
            if same_plugin && !unavailable.iter().any(|other| other == id) {
                states.insert(id.to_string(), state.to_string());
            }
        }
        Ok(self.merge_plugin_states(&states))
    }

    /// Reads a top-level document field the model does not interpret, for
    /// example `midi_control_bindings` or `device_affinity`.
    pub fn metadata(&self, key: &str) -> Option<&Value> {
        self.extra.get(key)
    }

    /// Writes or, with `None`, removes a top-level document field.
    pub fn set_metadata(&mut self, key: &str, value: Option<Value>) {
        set_entry(&mut self.extra, key, value);
    }

    /// Keep live instance data when undoing an unrelated edit, such as a
    /// node rename. A removed instance is restored from its own snapshot.
    pub fn inherit_plugin_states(&mut self, live: &Self) {
        for dst in self.nodes.iter_mut().filter(|n| n.kind == Kind::Plugin) {
            let Some(src) = live.node(&dst.id) else {
                continue;
            };
            if src.kind != dst.kind
                || src.path != dst.path
                || src.plugin_channels != dst.plugin_channels
                || Arc::ptr_eq(&dst.extra, &src.extra)
            {
                continue;
            }
            if let Some(blob) = src.metadata("state") {
                if dst.metadata("state") != Some(blob) {
                    dst.set_metadata("state", Some(blob.clone()));
                }
            }
        }
    }

    /// The nodes with their switches, and the cables, without anything else the
    /// document holds. Plug-in settings in particular can be large.
    pub fn outline(mut self) -> Self {
        self.extra = Arc::default();
        for node in &mut self.nodes {
            node.extra = Arc::default();
        }
        self
    }

    /// Audio changes require a fresh graph submission. Layout changes do not.
    pub fn same_audio(&self, other: &Self) -> bool {
        self.connections == other.connections
            && self.nodes.len() == other.nodes.len()
            && self.nodes.iter().all(|n| {
                other.node(&n.id).is_some_and(|p| {
                    n.kind == p.kind
                        && n.path == p.path
                        && n.bypassed == p.bypassed
                        && n.muted == p.muted
                        && n.binding == p.binding
                        && n.midi_binding == p.midi_binding
                        && n.plugin_channels == p.plugin_channels
                })
            })
    }

    /// Whether both graphs would save the same document.
    pub fn same_document(&self, other: &Self) -> bool {
        let saved = |graph: &Self| {
            let mut saved = graph.clone();
            for node in &mut saved.nodes {
                node.accepts_midi = None;
            }
            for cable in &mut saved.connections {
                // A map made for other node widths is no longer in effect.
                let widths = graph.widths(&cable.source, &cable.target);
                cable.route = cable.route.take().filter(|map| map.widths == widths);
            }
            saved
        };
        saved(self) == saved(other)
    }

    fn read_connection(&mut self, value: Value) -> Result<(), String> {
        let Value::Object(mut fields) = value else {
            return Err("every graph connection must be an object".into());
        };
        let source = take_string(&mut fields, "source").unwrap_or_default();
        let target = take_string(&mut fields, "target").unwrap_or_default();
        let (Some(from), Some(to)) = (self.node(&source), self.node(&target)) else {
            return Err(format!(
                "a connection references an unknown node (“{source}” to “{target}”)"
            ));
        };
        let route = format!("the connection from “{}” to “{}”", from.name, to.name);
        let kind = take_string(&mut fields, "kind");
        let existing = self
            .connections
            .iter()
            .position(|c| c.joins(&source, &target));
        match kind.as_deref() {
            Some("audio") => {
                let widths = (from.output_channels(), to.input_channels());
                let mut channel = |key: &str, width: u32| {
                    fields
                        .remove(key)
                        .and_then(|value| value.as_u64())
                        .filter(|&channel| channel < u64::from(width))
                        .map(|channel| channel as u32)
                        .ok_or_else(|| format!("{route} has an invalid {key}"))
                };
                let pair = (
                    channel("source_channel", widths.0)?,
                    channel("target_channel", widths.1)?,
                );
                let index = existing.unwrap_or_else(|| {
                    self.connections
                        .push(Connection::new(&source, &target, false));
                    self.connections.len() - 1
                });
                let map = self.connections[index].route.get_or_insert(ChannelMap {
                    widths,
                    pairs: Vec::new(),
                });
                if map.pairs.contains(&pair) {
                    return Err(format!("{route} is listed twice"));
                }
                map.pairs.push(pair);
            }
            Some("midi") => {
                if from.kind != Kind::Midi || to.kind != Kind::Plugin {
                    return Err(format!("{route} must run from a MIDI input to a plug-in"));
                }
                if existing.is_some() {
                    return Err(format!("{route} is listed twice"));
                }
                let mut cable = Connection::new(&source, &target, true);
                cable.midi_channels = take_midi_filter(&mut fields)
                    .ok_or_else(|| format!("{route} has an invalid MIDI channel filter"))?;
                self.connections.push(cable);
            }
            _ => return Err(format!("{route} needs an audio or MIDI kind")),
        }
        match fields.keys().next() {
            Some(field) => Err(format!("{route} contains an unsupported field “{field}”")),
            None => Ok(()),
        }
    }

    fn widths(&self, source: &str, target: &str) -> (u32, u32) {
        (
            self.node(source).map_or(0, Node::output_channels),
            self.node(target).map_or(0, Node::input_channels),
        )
    }

    /// Cables as node indices, skipping any with an unknown endpoint.
    fn edges(&self) -> Vec<(usize, usize)> {
        let index: HashMap<&str, usize> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.id.as_str(), index))
            .collect();
        self.connections
            .iter()
            .filter_map(|c| {
                Some((
                    *index.get(c.source.as_str())?,
                    *index.get(c.target.as_str())?,
                ))
            })
            .collect()
    }

    /// Whether a signal leaving `from` can arrive at `to`.
    fn reaches(&self, from: &str, to: &str) -> bool {
        let mut seen = vec![from];
        let mut next = 0;
        while let Some(&current) = seen.get(next) {
            if current == to {
                return true;
            }
            for cable in self.connections.iter().filter(|c| c.source == current) {
                if !seen.contains(&cable.target.as_str()) {
                    seen.push(&cable.target);
                }
            }
            next += 1;
        }
        false
    }

    fn check_node_limit(&self) -> Result<(), String> {
        if self.nodes.len() < graph_policy::NATIVE_GRAPH_NODE_LIMIT as usize {
            Ok(())
        } else {
            Err(node_limit_message())
        }
    }

    /// Native limits count channels, so one stereo cable counts twice.
    fn check_connection_limit(&self) -> Result<(), String> {
        let midi = self.connections.iter().filter(|c| c.midi).count();
        if midi > graph_policy::MAX_MIDI_CONNECTIONS {
            return Err(format!(
                "a graph may contain at most {} MIDI connections",
                graph_policy::MAX_MIDI_CONNECTIONS
            ));
        }
        let audio: usize = self
            .connections
            .iter()
            .map(|c| self.channel_pairs(c).len())
            .sum();
        if midi + audio > graph_policy::NATIVE_GRAPH_CONNECTION_LIMIT {
            return Err(connection_limit_message());
        }
        Ok(())
    }

    fn check_binding(
        &self,
        kind: Kind,
        binding: &DeviceBinding,
        ignore: Option<&str>,
    ) -> Result<(), String> {
        audio_config::validate_binding_shape(binding).map_err(|_| {
            "Choose one channel for mono or one adjacent L/R pair for stereo.".to_string()
        })?;
        if kind == Kind::Input {
            return Ok(()); // Several inputs may share a channel (rule V10).
        }
        for owner in self.nodes.iter().filter(|n| n.kind == Kind::Output) {
            let taken = owner.binding.iter().flat_map(|b| &b.channels);
            if ignore == Some(owner.id.as_str()) {
                continue;
            }
            if let Some(channel) = taken.into_iter().find(|c| binding.channels.contains(c)) {
                return Err(format!(
                    "Output channel {} is already owned by “{}”. Sum signals before a single output node.",
                    u64::from(*channel) + 1,
                    owner.name
                ));
            }
        }
        Ok(())
    }

    /// Ids are never reused, even after a removal: late engine events and MIDI
    /// control bindings for a deleted node must not reach a new one.
    fn fresh_id(&self, prefix: &str) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis());
        loop {
            let id = format!(
                "{prefix}-{millis:x}-{:x}",
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            if self.node(&id).is_none() {
                return id;
            }
        }
    }

    fn unique_name(&self, base: &str) -> String {
        let taken = |name: &str| self.nodes.iter().any(|node| node.name == name);
        if !taken(base) {
            return base.to_string();
        }
        (2..)
            .map(|number| format!("{base} {number}"))
            .find(|name| !taken(name))
            .unwrap_or_else(|| base.to_string())
    }

    /// Free position for a new, unconnected node: below its own kind if there
    /// is one, else in the column where that kind belongs.
    fn placement(&self, kind: Kind) -> (f32, f32) {
        let lowest = |kind: Kind| {
            self.nodes
                .iter()
                .filter(|n| n.kind == kind)
                .max_by(|a, b| a.y.total_cmp(&b.y))
        };
        let beside = |n: &Node| column_step(n.kind, kind);
        let left = self.nodes.iter().map(|n| n.x - beside(n));
        let right = self.nodes.iter().map(|n| n.x + beside(n));
        let sibling = match kind {
            Kind::Input => lowest(Kind::Input).or_else(|| lowest(Kind::Midi)),
            Kind::Midi => lowest(Kind::Midi).or_else(|| lowest(Kind::Input)),
            _ => lowest(kind),
        };
        let (x, y) = match (sibling, kind) {
            (Some(node), _) => (node.x, node.y + row_step(node.kind, kind)),
            (None, Kind::Input | Kind::Midi) => {
                (left.min_by(f32::total_cmp).unwrap_or(ORIGIN_X), ORIGIN_Y)
            }
            (None, Kind::Output) => (
                right
                    .max_by(f32::total_cmp)
                    .unwrap_or(ORIGIN_X + 2.0 * BESIDE_PLUGIN),
                ORIGIN_Y,
            ),
            // One row down, so it does not look patched into a cable.
            (None, Kind::Plugin) => match lowest(Kind::Input) {
                Some(input) => (
                    input.x + BESIDE_PLUGIN,
                    input.y + row_step(Kind::Input, kind),
                ),
                None => (ORIGIN_X + BESIDE_PLUGIN, ORIGIN_Y),
            },
        };
        self.free_slot(kind, x, y, "")
    }

    /// Moves down from the given position until no other node is in the way.
    fn free_slot(&self, kind: Kind, x: f32, mut y: f32, ignore: &str) -> (f32, f32) {
        // Below each node that is in the way in turn, so none is met twice.
        for _ in 0..=self.nodes.len() {
            let blocking = self.nodes.iter().filter(|node| {
                let (across, down) = touching(kind, node.kind);
                node.id != ignore
                    && (node.x - x).abs() < across + PLACEMENT_GAP
                    && (node.y - y).abs() < down + PLACEMENT_GAP
            });
            let below = blocking.map(|node| node.y + row_step(node.kind, kind));
            let Some(below) = below.max_by(f32::total_cmp) else {
                break;
            };
            y = below;
        }
        (x, y)
    }

    /// Positions an inserted node between its neighbours. If they are too close
    /// together, everything from the next node rightwards shifts as one block,
    /// which keeps the user's arrangement and cannot cause new overlaps.
    fn place_in_path(&mut self, id: &str, y: f32) {
        let kind = Kind::Plugin;
        // Where each neighbour is, and the nearest place for a card beside it.
        let after = |id: &str| {
            let node = self.node(id)?;
            Some((node.x, node.x + column_step(node.kind, kind)))
        };
        let before = |id: &str| {
            let node = self.node(id)?;
            Some((node.x, node.x - column_step(kind, node.kind)))
        };
        let feeders = self.connections.iter().filter(|c| c.target == id);
        let previous = feeders
            .filter_map(|c| after(&c.source))
            .max_by(|a, b| a.0.total_cmp(&b.0));
        let fed = self.connections.iter().filter(|c| c.source == id);
        let following = fed
            .filter_map(|c| before(&c.target))
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let x = match (previous, following) {
            (Some((left, first)), Some((right, last))) if right > left => {
                let shift = (first - last).max(0.0);
                for node in self.nodes.iter_mut().filter(|n| n.id != id) {
                    if node.x >= right {
                        node.x += shift;
                    }
                }
                (first + last + shift) / 2.0
            }
            (Some((_, first)), _) => first,
            (None, Some((_, last))) => last,
            (None, None) => return,
        };
        let (x, y) = self.free_slot(kind, x, y, id);
        if let Some(node) = self.node_mut(id) {
            (node.x, node.y) = (x, y);
        }
    }
}

/// The columns or the rows of a patch, for [`Graph::spread`].
struct Lines {
    /// The place of each node, across or down.
    at: Vec<f32>,
    /// The nodes in the order of their places.
    order: Vec<usize>,
    /// The number of the line that each node is in, in the same order.
    of: Vec<usize>,
}

impl Lines {
    /// Nodes `apart` are never in the same line.
    fn new(at: Vec<f32>, apart: impl Fn(usize, usize) -> bool) -> Self {
        let mut order: Vec<usize> = (0..at.len()).collect();
        order.sort_by(|&a, &b| at[a].total_cmp(&at[b]).then(a.cmp(&b)));
        let (mut of, mut line, mut members) = (vec![0; at.len()], 0, Vec::<usize>::new());
        for &node in &order {
            let first = members.first().map_or(at[node], |&first| at[first]);
            if at[node] - first > LINE || members.iter().any(|&other| apart(node, other)) {
                line += 1;
                members.clear();
            }
            of[node] = line;
            members.push(node);
        }
        Self { at, order, of }
    }

    /// The places of the nodes once every pair is at least `step` apart, where
    /// that asks for something. A line only moves on, and takes all that
    /// follow it along.
    fn spread(&self, step: impl Fn(usize, usize) -> Option<f32>) -> Vec<f32> {
        let mut at = self.at.clone();
        let mut shift = 0.0_f32;
        let mut start = 0;
        while start < self.order.len() {
            let line = self.of[self.order[start]];
            let rest = &self.order[start..];
            let count = rest.iter().take_while(|&&n| self.of[n] == line).count();
            let mut more = 0.0_f32;
            for &node in &rest[..count] {
                for &other in &self.order[..start] {
                    if let Some(step) = step(other, node) {
                        more = more.max(at[other] + step - self.at[node] - shift);
                    }
                }
            }
            shift += more;
            for &node in &rest[..count] {
                at[node] = self.at[node] + shift;
            }
            start += count;
        }
        at
    }
}

/// The readable part of an error from [`Graph::validate`], which may be a JSON
/// object with a rule code. Any other text is returned unchanged.
pub fn error_message(error: &str) -> String {
    serde_json::from_str::<Value>(error)
        .ok()
        .and_then(|value| Some(value.get("message")?.as_str()?.to_string()))
        .unwrap_or_else(|| error.to_string())
}

fn rule(code: &str, message: String) -> String {
    json!({ "code": code, "message": message }).to_string()
}

fn unknown_node(id: &str) -> String {
    format!("there is no node with id “{id}”")
}

fn node_limit_message() -> String {
    format!(
        "a graph may contain at most {} nodes",
        graph_policy::NATIVE_GRAPH_NODE_LIMIT
    )
}

fn connection_limit_message() -> String {
    format!(
        "a graph may contain at most {} channel connections",
        graph_policy::NATIVE_GRAPH_CONNECTION_LIMIT
    )
}

fn default_pairs(widths: (u32, u32)) -> Pairs {
    (0..widths.0.min(widths.1)).map(|n| (n, n)).collect()
}

/// Picks the channel of a stereo effect that carries each route, given as a
/// source channel and a destination (cable and channel), in sorted order.
///
/// Whatever shares a channel is mixed there. To give every destination its old
/// sources, once each, the routes on one channel must therefore join each of
/// their sources to each of their destinations. `None` if no choice does that.
fn stereo_lanes(routes: &[(u32, (usize, u32))]) -> Option<Vec<u32>> {
    let fits = |lanes: &Vec<u32>| {
        lanes.iter().all(|lane| *lane < 2)
            && (0..2u32).all(|lane| {
                let shared = routes.iter().zip(lanes).filter(|(_, l)| **l == lane);
                let (sources, ends): (BTreeSet<_>, BTreeSet<_>) =
                    shared.clone().map(|(route, _)| *route).unzip();
                sources.len() * ends.len() == shared.count()
            })
    };
    // Keep left on the left, which also puts a mono source on both sides. Else
    // only equally routed sources, or equally fed destinations, can share.
    let sides: Vec<u32> = routes.iter().map(|route| route.1 .1 % 2).collect();
    let by_source = routes.iter().map(|own| {
        let same = routes.iter().filter(|route| route.0 == own.0);
        same.map(|route| route.1).collect::<Vec<_>>()
    });
    let by_end = routes.iter().map(|own| {
        let same = routes.iter().filter(|route| route.1 == own.1);
        same.map(|route| route.0).collect::<Vec<_>>()
    });
    [sides, numbered(by_source), numbered(by_end)]
        .into_iter()
        .find(fits)
}

/// Numbers equal keys alike, in order of appearance.
fn numbered<K: PartialEq>(keys: impl Iterator<Item = K>) -> Vec<u32> {
    let mut seen: Vec<K> = Vec::new();
    let mut numbers = Vec::new();
    for key in keys {
        let known = seen.iter().position(|other| *other == key);
        numbers.push(known.unwrap_or(seen.len()) as u32);
        if known.is_none() {
            seen.push(key);
        }
    }
    numbers
}

/// Sorted and unique; "all sixteen" becomes empty. Out-of-range numbers are
/// kept so that validation rejects them instead of widening the filter.
fn canonical_midi_channels(channels: &[u8]) -> Vec<u8> {
    let mut channels = channels.to_vec();
    channels.sort_unstable();
    channels.dedup();
    if channels.iter().copied().eq(1..=16) {
        channels.clear();
    }
    channels
}

/// Name of a node whose document has none.
fn default_name(kind: Kind, path: &str) -> String {
    let file = path.rsplit(['/', '\\']).find(|part| !part.is_empty());
    file.filter(|_| kind == Kind::Plugin)
        .and_then(|file| Path::new(file).file_stem()?.to_str())
        .map(str::trim)
        .filter(|stem| !stem.is_empty())
        .unwrap_or(kind.default_name())
        .to_string()
}

/// Shortest decimal form of the `f32`, so that 12.3 is saved as 12.3.
fn coordinate(value: f32) -> Value {
    json!(value
        .to_string()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .unwrap_or(0.0))
}

fn set_entry(map: &mut Arc<Map<String, Value>>, key: &str, value: Option<Value>) {
    let map = Arc::make_mut(map);
    match value {
        Some(value) => map.insert(key.to_string(), value),
        None => map.remove(key),
    };
}

fn take_string(fields: &mut Map<String, Value>, key: &str) -> Option<String> {
    match fields.remove(key) {
        Some(Value::String(text)) => Some(text),
        _ => None,
    }
}

fn take_bool(fields: &mut Map<String, Value>, key: &str) -> bool {
    fields
        .remove(key)
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn take_coordinate(fields: &mut Map<String, Value>, key: &str) -> Option<f32> {
    let value = fields.remove(key)?.as_f64()? as f32;
    value.is_finite().then_some(value)
}

fn take_array(fields: &mut Map<String, Value>, key: &str) -> Result<Vec<Value>, String> {
    match fields.remove(key) {
        Some(Value::Array(values)) => Ok(values),
        _ => Err(format!("preset graph {key} must be an array")),
    }
}

/// Reads `device_binding`, or the v1 fields it replaced. The channel counts are
/// dropped because they always follow from the binding.
fn take_binding(fields: &mut Map<String, Value>, kind: Kind) -> Result<DeviceBinding, String> {
    let inputs = fields.remove("num_inputs");
    let outputs = fields.remove("num_outputs");
    let width = if kind == Kind::Input { outputs } else { inputs };
    let port_type = take_string(fields, "portType");
    let selected = fields.remove("selectedChannels");
    let invalid = |_| "an input or output has an invalid device channel binding".to_string();
    if let Some(binding) = fields.remove("device_binding") {
        return serde_json::from_value(binding).map_err(invalid);
    }
    let selected: Option<Vec<u32>> = selected
        .map(serde_json::from_value)
        .transpose()
        .map_err(invalid)?;
    let mono = port_type.as_deref() == Some("mono")
        || (port_type.is_none() && width.and_then(|width| width.as_u64()) == Some(1));
    if selected.is_none() && mono {
        return Ok(DeviceBinding::mono(0)); // As the engine reads such nodes.
    }
    Ok(audio_config::device_binding_from_legacy(
        port_type.as_deref(),
        selected.as_deref(),
    ))
}

/// Reads a MIDI cable's channel filter; `None` if it is malformed.
fn take_midi_filter(fields: &mut Map<String, Value>) -> Option<Vec<u8>> {
    let Some(filter) = fields.remove("filter") else {
        return Some(Vec::new());
    };
    let filter = filter.as_object()?;
    if filter.keys().any(|key| key != "channels") {
        return None;
    }
    let channels: Vec<u8> = match filter.get("channels") {
        Some(channels) => serde_json::from_value(channels.clone()).ok()?,
        None => Vec::new(),
    };
    let valid = channels.iter().all(|channel| (1..=16).contains(channel));
    valid.then(|| canonical_midi_channels(&channels))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EQ: &str = "C:/VST3/EQ.vst3";
    const IN: &str = "device-input-1";
    const OUT: &str = "device-output-1";

    fn cables(graph: &Graph) -> Vec<(&str, &str)> {
        graph
            .connections
            .iter()
            .map(|c| (c.source.as_str(), c.target.as_str()))
            .collect()
    }

    fn pairs(graph: &Graph, source: &str, target: &str) -> Vec<(u32, u32)> {
        let cable = graph.connections.iter().find(|c| c.joins(source, target));
        graph.channel_pairs(cable.expect("cable"))
    }

    /// What gets from one node to another through an inserted one. A signal
    /// that arrives twice is listed twice.
    fn through(graph: &Graph, source: &str, via: &str, target: &str) -> Vec<(u32, u32)> {
        let onward = pairs(graph, via, target);
        let mut found = Vec::new();
        for (from, middle) in pairs(graph, source, via) {
            for &(lane, to) in &onward {
                if lane == middle {
                    found.push((from, to));
                }
            }
        }
        found.sort_unstable();
        found
    }

    /// A starter patch, as loaded from a file, whose plug-in has four outputs.
    fn wide(routes: &[(u32, u32)]) -> (Graph, String) {
        let mut graph = Graph::starter(1, 2);
        let id = graph.insert_plugin(EQ, "Drums", None).unwrap();
        graph.node_mut(&id).unwrap().plugin_channels = (2, 4);
        graph.set_channel_pairs(&id, OUT, routes).unwrap();
        (Graph::from_json(&graph.to_json()).unwrap(), id)
    }

    /// Inserts on the only cable between two nodes, or after the first one.
    fn insert(graph: &mut Graph, on_cable: bool, source: &str, target: &str) -> String {
        let result = if on_cable {
            graph.insert_on_cable(EQ, "EQ", source, target)
        } else {
            graph.insert_plugin(EQ, "EQ", Some(source))
        };
        result.expect("a representable insert")
    }

    fn assert_no_overlap(graph: &Graph) {
        for (index, a) in graph.nodes.iter().enumerate() {
            for b in &graph.nodes[index + 1..] {
                let (across, down) = a.room(b);
                assert!(
                    across >= 0.0 || down >= 0.0,
                    "“{}” overlaps “{}”",
                    a.name,
                    b.name
                );
            }
        }
    }

    fn capabilities(inputs: usize, outputs: usize) -> DeviceCapabilities {
        let names = |count: usize| (1..=count).map(|n| format!("Ch {n}")).collect();
        DeviceCapabilities {
            catalog_id: "test".into(),
            capability_revision: 1,
            input_channel_names: names(inputs),
            output_channel_names: names(outputs),
            sample_rates_hz: vec![48_000],
            buffer_sizes_samples: vec![256],
            default_sample_rate_hz: None,
            default_buffer_size_samples: None,
            has_control_panel: false,
            vm_profile: None,
            vm_observability: audio_config::VmObservability::Unavailable,
            layout_fingerprint: "test".into(),
        }
    }

    fn rich_preset() -> Value {
        json!({
            "$schema": presets::PRESET_SCHEMA_URL,
            "schema_version": 4,
            "layout_version": 2,
            "latency_samples": 64,
            "device_affinity": { "backend": "asio", "layout_fingerprint": "abc" },
            "future_root_field": { "keep": true },
            "midi_control_bindings": [{ "id": "b1", "anything": [1, 2] }, "invalid but kept"],
            "nodes": [
                { "id": "in", "type": "input", "path": "", "state": "", "x": 10.5, "y": -20.3,
                  "bypassed": false, "muted": true, "num_inputs": 0, "num_outputs": 2,
                  "label": "Guitar", "device_binding": { "mode": "stereo", "channels": [2, 3] } },
                { "id": "fx", "type": "plugin", "path": "C:\\VST3\\Amp.vst3", "state": "QUJD",
                  "x": 300.0, "y": 0.0, "bypassed": true, "muted": false,
                  "num_inputs": 2, "num_outputs": 2, "pluginLabel": "My Amp",
                  "paramPages": [[1, 2, -1, -1, -1, -1], null], "pageCount": 2,
                  "currentPage": 1, "collapsed": true, "configureMode": false,
                  "vendorField": "keep me" },
                { "id": "keys", "type": "midi_input", "x": 10.0, "y": 400.0, "label": "Keys",
                  "midi_binding": { "identifier": "port-1", "name": "Keystation", "protocol": "midi1" } },
                { "id": "out", "type": "output", "path": "", "state": "", "x": 600.0, "y": 0.0,
                  "bypassed": false, "muted": false, "num_inputs": 2, "num_outputs": 0,
                  "device_binding": { "mode": "stereo", "channels": [0, 1] } }
            ],
            "connections": [
                { "kind": "audio", "source": "in", "source_channel": 0, "target": "fx", "target_channel": 0 },
                { "kind": "audio", "source": "in", "source_channel": 1, "target": "fx", "target_channel": 1 },
                { "kind": "midi", "source": "keys", "target": "fx", "filter": { "channels": [1, 10] } },
                { "kind": "audio", "source": "fx", "source_channel": 0, "target": "out", "target_channel": 1 },
                { "kind": "audio", "source": "fx", "source_channel": 1, "target": "out", "target_channel": 0 }
            ]
        })
    }

    #[test]
    fn default_is_an_empty_saveable_document() {
        let empty = Graph::default();
        assert!(empty.nodes.is_empty() && empty.connections.is_empty());
        assert_eq!(
            empty.to_json(),
            json!({ "schema_version": 4, "layout_version": 2, "midi_control_bindings": [],
                    "nodes": [], "connections": [] })
        );
        presets::format_preset_json(empty.to_json()).expect("saveable");
        assert_eq!(Graph::from_json(&empty.to_json()).unwrap(), empty);
    }

    #[test]
    fn every_document_that_is_written_says_that_its_places_are_kept() {
        let mut old = rich_preset();
        old.as_object_mut().unwrap().remove("layout_version");
        assert!(!Graph::has_own_places(&old));
        let not_own = [json!(1), json!("2")].map(|version| (version, false));
        let own = [json!(2), json!(3)].map(|version| (version, true));
        for (version, own) in not_own.into_iter().chain(own) {
            old["layout_version"] = version;
            assert_eq!(
                Graph::has_own_places(&old),
                own,
                "{}",
                old["layout_version"]
            );
            // The mark is the file's. The patch is the same one either way.
            let graph = Graph::from_json(&old).unwrap();
            assert!(graph.same_document(&Graph::from_json(&rich_preset()).unwrap()));
            assert!(Graph::has_own_places(&graph.to_json()));
            assert!(Graph::has_own_places(&graph.encode(true)));
        }
        assert!(Graph::has_own_places(&Graph::starter(1, 2).to_json()));
    }

    #[test]
    fn v4_round_trip_is_lossless() {
        let preset = rich_preset();
        let graph = Graph::from_json(&preset).expect("load");
        assert_eq!(graph.to_json(), preset);
        assert_eq!(
            graph.connections.len(),
            3,
            "stereo pairs fold into one cable"
        );
        assert_eq!(graph.node("in").unwrap().name, "Guitar");
        assert_eq!(graph.node("fx").unwrap().name, "My Amp");
        assert_eq!(
            graph.node("fx").unwrap().metadata("state"),
            Some(&json!("QUJD"))
        );
        assert_eq!(
            pairs(&graph, "fx", "out"),
            [(0, 1), (1, 0)],
            "swap survives"
        );
        graph
            .validate(false, Some(&capabilities(4, 2)))
            .expect("valid");
    }

    #[test]
    fn legacy_document_migrates_to_v4() {
        let legacy = json!({
            "nodes": [
                { "id": "a", "type": "input", "portType": "stereo", "selectedChannels": [2, 3], "x": 0, "y": 0 },
                { "id": "m", "type": "input", "portType": "mono", "x": 0, "y": 300 },
                { "id": "p", "type": "plugin", "path": "C:\\VST3\\Old Verb.vst3", "x": 300, "y": 0, "accepts_midi": true },
                { "id": "b", "type": "output", "num_inputs": 1, "x": 600, "y": 0 }
            ],
            "connections": [
                { "source": "a", "source_channel": 0, "target": "p", "target_channel": 0 },
                { "source": "a", "source_channel": 1, "target": "p", "target_channel": 1 },
                { "source": "p", "source_channel": 0, "target": "b", "target_channel": 0 }
            ]
        });
        let graph = Graph::from_json(&legacy).expect("load");
        assert_eq!(
            graph.node("a").unwrap().binding,
            Some(DeviceBinding::stereo([2, 3]))
        );
        assert_eq!(
            graph.node("m").unwrap().binding,
            Some(DeviceBinding::mono(0))
        );
        assert_eq!(
            graph.node("b").unwrap().binding,
            Some(DeviceBinding::mono(0))
        );
        assert_eq!(graph.node("p").unwrap().name, "Old Verb");
        assert_eq!(graph.node("p").unwrap().accepts_midi, None);
        let saved = graph.to_json();
        assert_eq!(saved["schema_version"], 4);
        assert_eq!(saved["midi_control_bindings"], json!([]));
        assert_eq!(saved["connections"][0]["kind"], "audio");
        assert!(saved["nodes"][0].get("portType").is_none());
        assert!(saved["nodes"][2].get("accepts_midi").is_none());
        assert_eq!(Graph::from_json(&saved).unwrap(), graph);
        graph.validate(true, None).expect("valid");
    }

    #[test]
    fn invalid_v4_binding_root_stays_reportable() {
        for root in [None, Some(json!({}))] {
            let mut preset = Graph::default().to_json();
            match &root {
                Some(value) => preset["midi_control_bindings"] = value.clone(),
                None => drop(
                    preset
                        .as_object_mut()
                        .unwrap()
                        .remove("midi_control_bindings"),
                ),
            }
            let saved = Graph::from_json(&preset).unwrap().to_json();
            assert_eq!(saved.get("midi_control_bindings"), root.as_ref());
        }
    }

    #[test]
    fn unrepresentable_documents_are_rejected() {
        type Edit = fn(&mut Value);
        let cases: [(&str, Edit); 12] = [
            ("root", |v| *v = json!([])),
            ("future version", |v| v["schema_version"] = json!(5)),
            ("nodes", |v| v["nodes"] = json!({})),
            ("missing id", |v| v["nodes"][0]["id"] = json!("")),
            ("duplicate id", |v| v["nodes"][1]["id"] = json!("in")),
            ("unknown type", |v| {
                v["nodes"][0]["type"] = json!("midi_output")
            }),
            ("too wide", |v| {
                v["nodes"][1]["num_inputs"] = json!(4_000_000_000_u32)
            }),
            ("unknown endpoint", |v| {
                v["connections"][0]["target"] = json!("ghost")
            }),
            ("channel range", |v| {
                v["connections"][0]["target_channel"] = json!(2)
            }),
            ("duplicate route", |v| {
                v["connections"][1] = v["connections"][0].clone()
            }),
            ("missing kind", |v| {
                drop(v["connections"][0].as_object_mut().unwrap().remove("kind"))
            }),
            ("bad filter", |v| {
                v["connections"][2]["filter"]["channels"] = json!([17])
            }),
        ];
        for (name, edit) in cases {
            let mut preset = rich_preset();
            edit(&mut preset);
            assert!(Graph::from_json(&preset).is_err(), "{name}");
        }
    }

    #[test]
    fn starter_fits_the_device() {
        let stereo = Graph::starter(8, 8);
        assert_eq!(stereo.node(IN).unwrap().name, "Mic 1");
        assert_eq!(
            stereo.node(IN).unwrap().binding,
            Some(DeviceBinding::mono(0))
        );
        assert_eq!(
            stereo.node(OUT).unwrap().binding,
            Some(DeviceBinding::stereo([0, 1]))
        );
        assert_eq!(
            pairs(&stereo, IN, OUT),
            [(0, 0), (0, 1)],
            "mic on both sides"
        );
        stereo
            .validate(false, Some(&capabilities(8, 8)))
            .expect("free tier");
        assert_eq!(Graph::from_json(&stereo.to_json()).unwrap(), stereo);

        let mono = Graph::starter(1, 1);
        assert_eq!(pairs(&mono, IN, OUT), [(0, 0)]);
        mono.validate(false, Some(&capabilities(1, 1)))
            .expect("mono");

        assert!(Graph::starter(0, 2).connections.is_empty());
        assert!(Graph::starter(0, 2).validate(true, None).is_err());
        assert_eq!(Graph::starter(0, 0), Graph::default());
    }

    #[test]
    fn insert_defaults_to_before_the_output() {
        let mut graph = Graph::starter(2, 2);
        let first = graph.insert_plugin(EQ, "EQ", None).unwrap();
        let second = graph.insert_plugin(EQ, " ", None).unwrap();
        assert_eq!(graph.node(&second).unwrap().name, "EQ", "name from file");
        assert_eq!(
            cables(&graph),
            [(IN, first.as_str()), (&first, &second), (&second, OUT)]
        );
        assert_eq!(
            pairs(&graph, IN, &first),
            [(0, 0), (0, 1)],
            "still on both sides"
        );
        assert_eq!(pairs(&graph, &second, OUT), [(0, 0), (1, 1)]);
        let node = |id: &str| graph.node(id).unwrap();
        for (left, right) in [(IN, first.as_str()), (&first, &second), (&second, OUT)] {
            let (left, right) = (node(left), node(right));
            assert!(right.x > left.x && left.room(right).0 >= COLUMN_GAP - 0.01);
        }
        assert_no_overlap(&graph);
        graph.validate(false, None).expect("valid");
    }

    #[test]
    fn insert_after_a_node_takes_over_its_cables() {
        let mut graph = Graph::starter(2, 4);
        let other = graph.add_io(false, DeviceBinding::stereo([2, 3])).unwrap();
        graph.connect(IN, &other).unwrap();
        let eq = graph.insert_plugin(EQ, "EQ", Some(IN)).unwrap();
        assert_eq!(
            cables(&graph),
            [(eq.as_str(), OUT), (&eq, &other), (IN, &eq)]
        );
        assert_eq!(
            pairs(&graph, &eq, OUT),
            [(0, 0), (1, 1)],
            "the stereo output receives both channels"
        );
        assert_eq!(pairs(&graph, IN, &eq), [(0, 0), (0, 1)]);
        assert_eq!(pairs(&graph, &eq, &other), [(0, 0)]);
        assert_no_overlap(&graph);

        // An output as anchor means "directly before it", leaving others alone.
        let limiter = graph.insert_plugin(EQ, "Limiter", Some(&other)).unwrap();
        assert!(cables(&graph).contains(&(&eq, &limiter)));
        assert!(cables(&graph).contains(&(&limiter, &other)));
        assert!(cables(&graph).contains(&(&eq, OUT)));
        graph.validate(true, None).expect("valid");
    }

    #[test]
    fn failed_edits_change_nothing() {
        let mut graph = Graph::starter(2, 2);
        let keys = graph.add_midi("port-1", "Keys").unwrap();
        let before = graph.clone();
        assert!(graph.insert_plugin(EQ, "EQ", Some("ghost")).is_err());
        assert!(graph.insert_plugin(EQ, "EQ", Some(&keys)).is_err());
        assert!(graph.insert_plugin("  ", "EQ", None).is_err());
        assert!(graph.add_midi("", "Keys").is_err());
        assert!(graph.connect(IN, OUT).is_err(), "duplicate");
        assert!(graph.connect(OUT, IN).is_err(), "direction");
        assert!(graph.connect(IN, IN).is_err(), "self");
        assert!(graph.connect(&keys, OUT).is_err(), "MIDI to audio output");
        assert!(graph.connect("ghost", OUT).is_err());
        assert!(!graph.disconnect(OUT, IN));
        assert!(!graph.remove("ghost"));
        assert_eq!(graph, before);
    }

    #[test]
    fn cycles_are_refused_and_survivable() {
        let mut graph = Graph::starter(2, 2);
        let a = graph.insert_plugin(EQ, "A", None).unwrap();
        let b = graph.insert_plugin(EQ, "B", None).unwrap();
        assert!(graph.connect(&b, &a).unwrap_err().contains("feedback loop"));
        // A hand-edited file can still contain one.
        graph.connections.push(Connection::new(&b, &a, false));
        graph.auto_layout();
        assert_no_overlap(&graph);
        let error = graph.validate(true, None).unwrap_err();
        assert!(error.contains(codes::V25));
        assert!(error_message(&error).ends_with("graph contains a cycle."));
    }

    #[test]
    fn mono_stereo_changes_rewire_cables() {
        let mut graph = Graph::starter(4, 4);
        let eq = graph.add_plugin(EQ, "EQ").unwrap();
        graph.connect(IN, &eq).unwrap();
        assert_eq!(pairs(&graph, IN, &eq), [(0, 0)], "V23: no implicit upmix");
        graph.set_channel_pairs(IN, &eq, &[(0, 1), (0, 0)]).unwrap();
        assert_eq!(pairs(&graph, IN, &eq), [(0, 0), (0, 1)]);
        assert!(graph.set_channel_pairs(IN, &eq, &[(1, 0)]).is_err());

        graph
            .set_binding(IN, DeviceBinding::stereo([2, 3]))
            .unwrap();
        assert_eq!(pairs(&graph, IN, &eq), [(0, 0), (1, 1)]);
        assert_eq!(pairs(&graph, IN, OUT), [(0, 0), (1, 1)]);
        graph
            .validate(true, None)
            .expect("widths follow the binding");
        let reloaded = Graph::from_json(&graph.to_json()).unwrap();
        assert!(reloaded.same_document(&graph), "a dropped map is no edit");

        // The same holds for a direct field edit.
        graph.node_mut(OUT).unwrap().binding = Some(DeviceBinding::mono(3));
        assert_eq!(pairs(&graph, IN, OUT), [(0, 0)]);
        assert_eq!(graph.to_json()["nodes"][1]["num_inputs"], 1);
        graph.validate(true, None).expect("valid");
    }

    #[test]
    fn io_bindings_are_checked() {
        let mut graph = Graph::starter(2, 4);
        graph
            .add_io(true, DeviceBinding::mono(0))
            .expect("inputs may share");
        assert!(graph
            .add_io(false, DeviceBinding::mono(1))
            .unwrap_err()
            .contains("Main Output"));
        assert!(graph.add_io(false, DeviceBinding::stereo([1, 2])).is_err());
        let second = graph.add_io(false, DeviceBinding::stereo([2, 3])).unwrap();
        assert!(graph.set_binding(&second, DeviceBinding::mono(0)).is_err());
        graph
            .set_binding(&second, DeviceBinding::mono(3))
            .expect("own channel");
        assert_no_overlap(&graph);

        assert_eq!(
            graph.validate(false, None).unwrap_err(),
            graph_policy::FREE_TIER_IO_UPSELL_MESSAGE
        );
        graph
            .validate(true, Some(&capabilities(2, 4)))
            .expect("pro");
        assert!(graph
            .validate(true, Some(&capabilities(2, 2)))
            .unwrap_err()
            .contains(codes::V7));
        graph.node_mut(&second).unwrap().binding = None;
        assert!(graph.validate(true, None).unwrap_err().contains(codes::V31));
    }

    #[test]
    fn midi_routes() {
        let mut graph = Graph::starter(2, 2);
        let synth = graph
            .insert_plugin("C:/VST3/Synth.vst3", "Synth", None)
            .unwrap();
        let keys = graph.add_midi("port-1", "Keys").unwrap();
        assert_no_overlap(&graph);

        graph.node_mut(&synth).unwrap().accepts_midi = Some(false);
        assert!(graph.connect(&keys, &synth).is_err());
        graph.node_mut(&synth).unwrap().accepts_midi = None;
        graph
            .connect(&keys, &synth)
            .expect("capability still unknown");
        assert!(graph.connect(&keys, &synth).is_err(), "duplicate");
        graph.validate(false, None).expect("valid");
        graph.node_mut(&synth).unwrap().accepts_midi = Some(false);
        assert!(graph
            .validate(false, None)
            .unwrap_err()
            .contains(graph_policy::MIDI_03));

        graph
            .set_midi_channels(&keys, &synth, &[10, 1, 10])
            .unwrap();
        assert!(graph.set_midi_channels(&keys, &synth, &[0]).is_err());
        let saved = graph.to_json();
        let route = saved["connections"].as_array().unwrap().last().unwrap();
        assert_eq!(
            route,
            &json!({ "kind": "midi", "source": keys, "target": synth, "filter": { "channels": [1, 10] } })
        );
        let all: Vec<u8> = (1..=16).collect();
        graph.set_midi_channels(&keys, &synth, &all).unwrap();
        assert!(graph.connections.last().unwrap().midi_channels.is_empty());
        assert!(graph.disconnect(&keys, &synth));
    }

    #[test]
    fn remove_keeps_the_last_io_and_never_reuses_ids() {
        let mut graph = Graph::starter(2, 2);
        assert!(graph.is_last_io(IN));
        assert!(!graph.remove(IN) && !graph.remove(OUT));
        graph.set_metadata("midi_control_bindings", Some(json!([{ "id": "b" }])));
        let first = graph.insert_plugin(EQ, "EQ", None).unwrap();
        assert!(graph.remove(&first));
        assert!(graph.connections.is_empty());
        assert_eq!(
            graph.metadata("midi_control_bindings"),
            Some(&json!([{ "id": "b" }]))
        );
        assert_ne!(graph.add_plugin(EQ, "EQ").unwrap(), first);
        graph.add_io(true, DeviceBinding::mono(1)).unwrap();
        assert!(graph.remove(IN));
    }

    #[test]
    fn auto_layout_follows_the_signal() {
        let mut graph = Graph::starter(4, 4);
        let a = graph.insert_plugin(EQ, "A", None).unwrap();
        let b = graph.insert_plugin(EQ, "B", None).unwrap();
        let side = graph.add_plugin(EQ, "Side").unwrap();
        let keys = graph.add_midi("port-1", "Keys").unwrap();
        graph.connect(&a, &side).unwrap();
        graph.connect(&side, OUT).unwrap();
        graph.connect(&keys, &b).unwrap();
        graph.add_io(false, DeviceBinding::stereo([2, 3])).unwrap();
        graph.add_plugin(EQ, "Loose").unwrap();
        for node in &mut graph.nodes {
            (node.x, node.y) = (0.0, 0.0);
        }
        graph.auto_layout();
        assert_no_overlap(&graph);
        let x = |id: &str| graph.node(id).unwrap().x;
        for link in &graph.connections {
            let ends = [&link.source, &link.target].map(|id| graph.node(id).unwrap());
            let [from, to] = ends;
            assert!(to.x > from.x && from.room(to).0 >= COLUMN_GAP - 0.01);
        }
        assert_eq!(x(IN), x(&keys));
        assert!(graph
            .nodes
            .iter()
            .all(|n| (n.kind == Kind::Output) == (n.x == x(OUT))));
        let once = graph.clone();
        graph.auto_layout();
        assert_eq!(graph, once, "stable");
        Graph::default().auto_layout();
    }

    /// Cards at these places, in a chain of cables.
    fn laid(places: &[(Kind, f32, f32)]) -> Graph {
        let mut graph = Graph::default();
        for (index, &(kind, x, y)) in places.iter().enumerate() {
            let name = format!("{index}");
            graph
                .nodes
                .push(Node::new(name.clone(), name, kind, (x, y)));
        }
        for (a, b) in graph.nodes.iter().zip(graph.nodes.iter().skip(1)) {
            let link = Connection::new(&a.id, &b.id, a.kind == Kind::Midi);
            graph.connections.push(link);
        }
        graph
    }
    fn places(graph: &Graph) -> Vec<(f32, f32)> {
        graph.nodes.iter().map(|n| (n.x, n.y)).collect()
    }
    fn unmoved(places: &[(Kind, f32, f32)]) {
        let graph = laid(places);
        assert_no_overlap(&graph);
        let mut spread = graph.clone();
        spread.spread();
        assert_eq!(spread, graph);
    }

    #[test]
    fn a_layout_that_does_not_overlap_is_not_moved() {
        use Kind::{Input, Midi, Output, Plugin};
        // What the old application gave a patch, with one and two effects.
        unmoved(&[
            (Input, 50., 180.),
            (Plugin, 380., 180.),
            (Output, 820., 180.),
        ]);
        unmoved(&[
            (Input, 50., 180.),
            (Plugin, 380., 180.),
            (Plugin, 800., 180.),
            (Output, 1220., 180.),
        ]);
        // What this one gave a patch with narrow cards, before they were wide.
        unmoved(&[
            (Input, 80., 180.),
            (Plugin, 370., 180.),
            (Output, 660., 180.),
        ]);
        // Edge to edge, across and down, is still no overlap.
        unmoved(&[
            (Input, 0., 0.),
            (Plugin, 266., 0.),
            (Plugin, 266., PLUGIN_HEIGHT),
            (Midi, 0., CARD_HEIGHT),
        ]);
        unmoved(&[]);
        for graph in [Graph::starter(2, 2), Graph::starter(1, 1)] {
            let mut graph = graph;
            for effects in 0..4 {
                let mut spread = graph.clone();
                spread.spread();
                assert_eq!(spread, graph, "{effects} effects");
                graph.insert_plugin(EQ, "EQ", None).unwrap();
            }
            graph.auto_layout();
            let mut spread = graph.clone();
            spread.spread();
            assert_eq!(spread, graph);
        }
    }

    #[test]
    fn a_layout_for_narrow_cards_is_spread_in_its_own_order() {
        use Kind::{Input, Midi, Output, Plugin};
        // One row, as it was laid out 290 apart.
        let row = |count: usize| {
            let mut row = vec![(Input, 80., 180.)];
            row.extend((1..=count).map(|i| (Plugin, 80. + 290. * i as f32, 180.)));
            row.push((Output, 80. + 290. * (count + 1) as f32, 180.));
            row
        };
        // Two effects over each other, 306 apart, and inputs 160 apart.
        let branch = vec![
            (Input, 80., 180.),
            (Input, 80., 340.),
            (Midi, 80., 500.),
            (Plugin, 370., 180.),
            (Plugin, 370., 486.),
            (Plugin, 660., 333.),
            (Output, 950., 333.),
        ];
        for places_before in [row(2), row(3), row(8), branch] {
            let before = laid(&places_before);
            let mut after = before.clone();
            after.spread();
            assert_no_overlap(&after);
            assert_ne!(after, before);
            // Nothing but the places.
            let mut same = after.clone();
            for (node, old) in same.nodes.iter_mut().zip(&before.nodes) {
                (node.x, node.y) = (old.x, old.y);
            }
            assert_eq!(same, before);
            // What was at the left of a card, above it or level with it still is.
            let pairs = places(&before).into_iter().zip(places(&after));
            let pairs: Vec<_> = pairs.collect();
            for &((ax, ay), (bx, by)) in &pairs {
                for &((cx, cy), (dx, dy)) in &pairs {
                    assert_eq!(ax.total_cmp(&cx), bx.total_cmp(&dx));
                    assert_eq!(ay.total_cmp(&cy), by.total_cmp(&dy));
                }
            }
            // The first card stays, and once is enough.
            assert_eq!(pairs[0].0, pairs[0].1);
            let once = after.clone();
            after.spread();
            assert_eq!(after, once);
        }
        // Neighbours that need no more room than they have keep their distance.
        let mut graph = laid(&row(2));
        graph.spread();
        let x: Vec<_> = graph.nodes.iter().map(|n| n.x).collect();
        assert!(x[2] - x[1] >= PLUGIN_WIDTH + COLUMN_GAP - 0.01, "{x:?}");
    }

    #[test]
    fn no_layout_is_left_with_cards_on_each_other() {
        // A small generator, so that a failure comes back.
        let mut seed = 7_u32;
        let mut next = |below: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) % below
        };
        for case in 0..2000 {
            let kinds = [Kind::Input, Kind::Plugin, Kind::Plugin, Kind::Output];
            let count = 2 + next(12);
            // From cards all over each other to cards that are far apart.
            let area = 1 + [1, 300, 1200, 4000][next(4) as usize];
            let nodes: Vec<_> = (0..count)
                .map(|_| {
                    let kind = kinds[next(4) as usize];
                    (kind, next(area) as f32, next(area) as f32)
                })
                .collect();
            let before = laid(&nodes);
            let mut after = before.clone();
            after.spread();
            for (index, a) in after.nodes.iter().enumerate() {
                for b in &after.nodes[index + 1..] {
                    let (across, down) = a.room(b);
                    assert!(
                        across > -0.1 || down > -0.1,
                        "{case}: {:?}",
                        places(&before)
                    );
                }
            }
            let mut again = after.clone();
            again.spread();
            assert!(
                places(&again)
                    .iter()
                    .zip(places(&after))
                    .all(|(a, b)| { (a.0 - b.0).abs() < 1. && (a.1 - b.1).abs() < 1. }),
                "{case}"
            );
            assert_eq!(after.connections, before.connections);
        }
    }

    #[test]
    fn a_card_keeps_its_middle_when_its_knobs_go() {
        let graph = laid(&[(Kind::Input, 80., 180.), (Kind::Plugin, 410., 180.)]);
        let middle = |[l, t, r, b]: [f32; 4]| ((l + r) / 2., (t + b) / 2.);
        for (node, size) in graph.nodes.iter().zip([[192., 184.], [340., 384.]]) {
            let [full, small] = [MIN_KNOB_ZOOM, MIN_KNOB_ZOOM - 0.001].map(|z| node.rect(z));
            assert_eq!([full[2] - full[0], full[3] - full[1]], size);
            assert_eq!([small[2] - small[0], small[3] - small[1]], [size[0], 184.]);
            assert_eq!(middle(full), middle(small));
            assert_eq!(middle(full), (node.x + 107., node.y + 68.));
        }
    }

    #[test]
    fn documents_without_positions_are_laid_out() {
        let mut preset = rich_preset();
        for node in preset["nodes"].as_array_mut().unwrap() {
            node.as_object_mut()
                .unwrap()
                .retain(|key, _| key != "x" && key != "y");
        }
        assert_no_overlap(&Graph::from_json(&preset).unwrap());
    }

    #[test]
    fn captured_state_only_reaches_the_same_plugin() {
        let mut graph = Graph::from_json(&rich_preset()).unwrap();
        let mut engine = graph.to_json();
        engine["nodes"][1]["state"] = json!("TkVX");
        engine["nodes"][1]["x"] = json!(9999.0);
        engine["connections"] = json!([]);
        let untouched = graph.clone();

        let mut replaced = engine.clone();
        replaced["nodes"][1]["path"] = json!("C:/VST3/Other.vst3");
        assert_eq!(graph.merge_engine_capture(&replaced, &[]), Ok(0));
        assert_eq!(graph.merge_engine_capture(&engine, &["fx".into()]), Ok(0));
        assert_eq!(graph, untouched);

        assert_eq!(graph.merge_engine_capture(&engine, &[]), Ok(1));
        let mut expected = untouched.to_json();
        expected["nodes"][1]["state"] = json!("TkVX");
        assert_eq!(graph.to_json(), expected);
        assert!(graph.merge_engine_capture(&json!({}), &[]).is_err());

        let states = HashMap::from([
            ("fx".to_string(), "Rg==".to_string()),
            ("in".to_string(), "ignored".to_string()),
        ]);
        assert_eq!(graph.merge_plugin_states(&states), 1);
        assert_eq!(
            graph.node("fx").unwrap().metadata("state"),
            Some(&json!("Rg=="))
        );
    }

    #[test]
    fn output_is_accepted_by_the_preset_merge() {
        let graph = Graph::from_json(&rich_preset()).unwrap();
        let ui = graph.to_json().to_string();
        let mut engine = graph.to_json();
        engine["schema_version"] = json!(3);
        engine["nodes"][1]["state"] = json!("TkVX");
        let merged = presets::merge_ui_graph(&engine.to_string(), &ui, &[]).expect("merge");
        let merged = Graph::from_json(&serde_json::from_str(&merged).unwrap()).unwrap();
        assert_eq!(
            merged.node("fx").unwrap().metadata("state"),
            Some(&json!("TkVX"))
        );
        assert_eq!(merged.connections, graph.connections);
    }

    #[test]
    fn runtime_capability_does_not_make_a_document_dirty() {
        let saved = Graph::from_json(&rich_preset()).unwrap();
        let mut live = saved.clone();
        live.node_mut("fx").unwrap().accepts_midi = Some(true);
        assert_ne!(live, saved);
        assert!(live.same_document(&saved));
        assert!(live.to_json()["nodes"][1].get("accepts_midi").is_none());
        live.node_mut("fx").unwrap().muted = true;
        assert!(!live.same_document(&saved));
    }

    #[test]
    fn native_limits_are_enforced() {
        let mut graph = Graph::starter(2, 2);
        while graph.nodes.len() < graph_policy::NATIVE_GRAPH_NODE_LIMIT as usize {
            graph.add_plugin(EQ, "EQ").unwrap();
        }
        assert!(graph.add_plugin(EQ, "EQ").is_err());
        assert_no_overlap(&graph);
        graph.validate(true, None).expect("at the limit");
        assert!(graph
            .validate(false, None)
            .unwrap_err()
            .contains("Free tier"));

        let plugins: Vec<String> = graph
            .nodes
            .iter()
            .filter(|n| n.kind == Kind::Plugin)
            .map(|n| n.id.clone())
            .collect();
        let error = 'fill: {
            for (index, source) in plugins.iter().enumerate() {
                for target in &plugins[index + 1..] {
                    if let Err(error) = graph.connect(source, target) {
                        break 'fill error;
                    }
                }
            }
            panic!("no connection limit");
        };
        assert!(error.contains("512"), "{error}");
        let encoded = graph.to_json();
        assert!(encoded["connections"].as_array().unwrap().len() <= 512);
        graph.validate(true, None).expect("still valid");
    }

    #[test]
    fn review_insert_after_four_outputs_keeps_channel_pair() {
        let mut g = Graph::starter(1, 2);
        let id = g.insert_plugin(EQ, "Four outputs", None).unwrap();
        g.node_mut(&id).unwrap().plugin_channels = (2, 4);
        g.set_channel_pairs(&id, OUT, &[(2, 0), (3, 1)]).unwrap();
        let mut loaded = Graph::from_json(&g.to_json()).unwrap();
        let original = pairs(&loaded, &id, OUT);
        assert_eq!(original, [(2, 0), (3, 1)]);
        let effect = loaded
            .insert_plugin("C:/VST3/Echo.vst3", "Echo", Some(&id))
            .expect("two channels fit a stereo effect");
        let onward = pairs(&loaded, &effect, OUT);
        let mut combined = vec![];
        for (a, b) in pairs(&loaded, &id, &effect) {
            for &(c, d) in &onward {
                if b == c {
                    combined.push((a, d));
                }
            }
        }
        assert_eq!(
            combined, original,
            "the source pair changed after insertion"
        );
        assert_eq!(onward, [(0, 0), (1, 1)], "left stays left in the effect");
        loaded.validate(true, None).expect("valid");
        assert_eq!(Graph::from_json(&loaded.to_json()).unwrap(), loaded);
    }

    #[test]
    fn an_insert_after_a_wide_plugin_keeps_custom_routes() {
        let cases = [
            vec![(0, 0), (1, 1)],
            vec![(2, 1), (3, 0)],
            vec![(2, 0), (2, 1)],
            vec![(1, 0), (2, 1)],
            vec![(3, 1)],
            // Several channels mixed down on each side.
            vec![(0, 0), (1, 1), (2, 0), (3, 1)],
            vec![(0, 0), (1, 0), (1, 1), (2, 1)],
        ];
        for routes in cases {
            for on_cable in [false, true] {
                let (mut graph, id) = wide(&routes);
                let effect = insert(&mut graph, on_cable, &id, OUT);
                assert_eq!(through(&graph, &id, &effect, OUT), routes, "{on_cable}");
                assert_eq!(pairs(&graph, IN, &id), [(0, 0), (0, 1)]);
                assert_eq!(graph.connections.len(), 3);
                graph.validate(true, None).expect("valid");
            }
        }
    }

    #[test]
    fn an_insert_keeps_every_destination_of_a_wide_plugin() {
        let (mut graph, id) = wide(&[(2, 0), (3, 1)]);
        let mono = graph.add_io(false, DeviceBinding::mono(2)).unwrap();
        let both = graph.add_io(false, DeviceBinding::stereo([4, 5])).unwrap();
        graph.connect(&id, &mono).unwrap();
        graph.connect(&id, &both).unwrap();
        // Channel 4 alone, channel 3 on both sides, and channels 3 and 4 mixed.
        for (to_mono, to_both) in [
            (vec![(3, 0)], vec![(2, 0), (2, 1)]),
            (vec![(2, 0), (3, 0)], vec![(2, 1), (3, 0)]),
        ] {
            graph.set_channel_pairs(&id, &mono, &to_mono).unwrap();
            graph.set_channel_pairs(&id, &both, &to_both).unwrap();
            let mut next = graph.clone();
            let effect = next.insert_plugin(EQ, "EQ", Some(&id)).unwrap();
            assert_eq!(through(&next, &id, &effect, OUT), [(2, 0), (3, 1)]);
            assert_eq!(through(&next, &id, &effect, &mono), to_mono);
            assert_eq!(through(&next, &id, &effect, &both), to_both);
            assert_eq!(next.connections.len(), graph.connections.len() + 1);
            next.validate(true, None).expect("valid");
        }
    }

    #[test]
    fn an_insert_that_cannot_carry_every_channel_changes_nothing() {
        let (mut graph, id) = wide(&[(0, 0), (1, 1)]);
        let phones = graph.add_io(false, DeviceBinding::stereo([2, 3])).unwrap();
        graph.connect(&id, &phones).unwrap();
        graph
            .set_channel_pairs(&id, &phones, &[(2, 0), (3, 1)])
            .unwrap();
        let before = graph.clone();
        let error = graph.insert_plugin(EQ, "EQ", Some(&id)).unwrap_err();
        assert!(error.contains("“Drums”"), "{error}");
        assert!(error.contains("Select one of its cables"), "{error}");
        assert_eq!(graph, before);

        // What the message suggests works, and leaves the other pair alone.
        let effect = insert(&mut graph, true, &id, &phones);
        assert_eq!(through(&graph, &id, &effect, &phones), [(2, 0), (3, 1)]);
        assert_eq!(pairs(&graph, &id, OUT), [(0, 0), (1, 1)]);
        graph.validate(true, None).expect("valid");

        // Four separate channels on one cable do not fit either way.
        let (mut graph, id) = wide(&[]);
        let quad = graph.add_plugin(EQ, "Quad").unwrap();
        graph.node_mut(&quad).unwrap().plugin_channels = (4, 2);
        graph.disconnect(&id, OUT);
        graph.connect(&id, &quad).unwrap();
        let before = graph.clone();
        for error in [
            graph.insert_plugin(EQ, "EQ", Some(&id)).unwrap_err(),
            graph.insert_on_cable(EQ, "EQ", &id, &quad).unwrap_err(),
        ] {
            assert!(error.contains("from “Drums” to “Quad”"), "{error}");
            assert!(error.contains("channel map"), "{error}");
        }
        assert_eq!(graph, before);
    }

    #[test]
    fn an_insert_keeps_routes_into_a_wide_plugin() {
        let routes = [
            vec![(0, 2), (0, 3)],
            vec![(0, 3)],
            vec![(0, 0), (0, 1), (0, 2), (0, 3)],
        ];
        for routes in routes {
            for on_cable in [false, true] {
                let mut graph = Graph::starter(1, 2);
                let quad = graph.insert_plugin(EQ, "Quad", None).unwrap();
                graph.node_mut(&quad).unwrap().plugin_channels = (4, 2);
                graph.set_channel_pairs(IN, &quad, &routes).unwrap();
                let effect = insert(&mut graph, on_cable, IN, &quad);
                assert_eq!(through(&graph, IN, &effect, &quad), routes);
                if routes.len() > 1 {
                    let both = [(0, 0), (0, 1)];
                    assert_eq!(pairs(&graph, IN, &effect), both, "a mono source");
                }
                graph.validate(true, None).expect("valid");
            }
        }
    }

    #[test]
    fn an_insert_keeps_a_stereo_swap_in_its_place() {
        for on_cable in [false, true] {
            let mut graph = Graph::from_json(&rich_preset()).unwrap();
            let effect = insert(&mut graph, on_cable, "fx", "out");
            assert_eq!(pairs(&graph, "fx", &effect), [(0, 0), (1, 1)]);
            assert_eq!(pairs(&graph, &effect, "out"), [(0, 1), (1, 0)]);
        }
    }

    #[test]
    fn an_insert_before_an_output_keeps_a_wide_source() {
        let (mut graph, id) = wide(&[(2, 0), (3, 1)]);
        let effect = graph.insert_plugin(EQ, "EQ", None).unwrap();
        assert_eq!(through(&graph, &id, &effect, OUT), [(2, 0), (3, 1)]);

        let (mut graph, id) = wide(&[]);
        graph.set_binding(OUT, DeviceBinding::mono(0)).unwrap();
        let mixed = [(2, 0), (3, 0)];
        graph.set_channel_pairs(&id, OUT, &mixed).unwrap();
        let effect = graph.insert_plugin(EQ, "EQ", Some(OUT)).unwrap();
        assert_eq!(through(&graph, &id, &effect, OUT), mixed);
    }

    #[test]
    fn an_insert_counts_its_finished_routes_against_the_limit() {
        let count = |graph: &Graph| graph.to_json()["connections"].as_array().unwrap().len();
        let (mut graph, id) = wide(&[(2, 0)]);
        let mut plugins = Vec::new();
        for _ in 0..24 {
            plugins.push(graph.add_plugin(EQ, "EQ").unwrap());
        }
        'fill: for (index, source) in plugins.iter().enumerate() {
            for target in &plugins[index + 1..] {
                if count(&graph) >= 511 {
                    break 'fill;
                }
                graph.connect(source, target).unwrap();
            }
        }
        assert_eq!(count(&graph), 511);

        // One route becomes two, although default stereo cables would not fit.
        let mut other = graph.clone();
        insert(&mut other, true, &id, OUT);
        assert_eq!(count(&other), 512);
        let effect = insert(&mut graph, false, &id, OUT);
        assert_eq!(count(&graph), 512);
        graph.validate(true, None).expect("at the limit");

        let full = graph.clone();
        for error in [
            graph.insert_plugin(EQ, "EQ", Some(&id)).unwrap_err(),
            graph.insert_on_cable(EQ, "EQ", &id, &effect).unwrap_err(),
        ] {
            assert!(error.contains("512"), "{error}");
        }
        assert_eq!(graph, full);
    }

    #[test]
    fn stereo_lanes_are_exact_and_found_whenever_they_exist() {
        let ends: [(usize, u32); 3] = [(0, 0), (0, 1), (1, 0)];
        let mut all = Vec::new();
        for source in 0..3u32 {
            for end in ends {
                all.push((source, end));
            }
        }
        // Does each destination get its own sources once, and no others?
        let exact = |routes: &[(u32, (usize, u32))], lanes: &[u32]| {
            all.iter().all(|&(source, end)| {
                let mut paths = 0;
                for lane in 0..2u32 {
                    let mut used = routes.iter().zip(lanes).filter(|(_, l)| **l == lane);
                    let fed = used.clone().any(|(route, _)| route.0 == source);
                    paths += usize::from(fed && used.any(|(route, _)| route.1 == end));
                }
                paths == usize::from(routes.contains(&(source, end)))
            })
        };
        for chosen in 1..(1u32 << all.len()) {
            let mut routes = Vec::new();
            for (bit, route) in all.iter().enumerate() {
                if (chosen >> bit) & 1 == 1 {
                    routes.push(*route);
                }
            }
            let found = stereo_lanes(&routes);
            if let Some(lanes) = &found {
                assert!(exact(&routes, lanes), "{routes:?} on {lanes:?}");
            }
            let possible = (0..(1u32 << routes.len())).any(|split| {
                let lanes: Vec<u32> = (0..routes.len()).map(|n| (split >> n) & 1).collect();
                exact(&routes, &lanes)
            });
            assert_eq!(found.is_some(), possible, "{routes:?}");
        }
    }
}
