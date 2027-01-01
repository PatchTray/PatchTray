//! MIDI controller mappings: the learn session and the mapping list.
//!
//! Mappings live in the graph's `midi_control_bindings` field, so they are
//! saved with the preset and follow undo. This module never talks to the
//! engine. [`Learn`] returns the [`Command`] to send, and every edit is a
//! [`Change`] that the caller confirms, applies and publishes.
//! `midi_control::validate_and_compile` stays the authority on what is valid.
//!
//! Learning, with `state: EngineState` and `params` filled from the
//! `plugin-params` events:
//!
//! ```ignore
//! // A button next to a control. `Target::bypass(id)` and `Target::mute(id)`
//! // work the same way, and `learn.relearn(..)` replaces a mapping's source.
//! match learn.start(Target::param(node_id, param_id), &graph, &params) {
//!     Ok(command) => send(&mut learn, command),
//!     Err(reason) => announce(reason),
//! }
//!
//! fn send(learn: &mut Learn, command: Command) {
//!     let result = match &command {
//!         Command::Start { sources } => midi_control::start_midi_learn(sources.clone(), &state),
//!         Command::Retry { token } => midi_control::retry_midi_learn(*token, &state),
//!         Command::Cancel { token } => midi_control::cancel_midi_learn(*token, &state),
//!     };
//!     if let Err(error) = result {
//!         learn.command_failed(&command, &error);
//!     }
//! }
//!
//! // Every engine event, on the UI thread.
//! match learn.event(kind, message) {
//!     Reaction::Send(command) => send(&mut learn, command),
//!     Reaction::Changed => redraw(), // also when it timed out: `Phase::Failed`
//!     Reaction::Ignored => {}
//! }
//! monitor.event(kind, message, Instant::now());
//! mapping::apply_runtime_control(&mut graph, kind, message);
//! ```
//!
//! "Use this control" (`learn.accept`), [`edit`], [`remove`] and [`clear`] all
//! produce a [`Change`]. One function can commit them:
//!
//! ```ignore
//! let change = learn.accept(&graph, &params)?; // or mapping::edit(..)?
//! if let Some(question) = change.question() {
//!     // Ask first. Continue only if the user agrees.
//! }
//! if !learn.allows(&change) {
//!     return; // learning was cancelled while the question was open
//! }
//! let mut next = graph.clone();
//! change.apply(&mut next)?;
//! let document = next.to_json();
//! let bindings = midi_control::bindings_from_graph(&document);
//! match midi_control::set_midi_control_bindings(bindings, document, &state) {
//!     Ok(_) => {
//!         graph = next;
//!         announce(change.announcement());
//!         if let Some(command) = learn.applied(&change) {
//!             send(&mut learn, command);
//!         }
//!     }
//!     Err(error) => {
//!         learn.apply_failed(&change, &error); // shown as `learn.error()`
//!         announce(&error);
//!     }
//! }
//! ```
//!
//! Undo, redo and preset loads replace the mappings too, so publish them again
//! afterwards. Call [`Learn::cancel`] when the preset changes or the window
//! loses focus or is minimized: the engine does not run mappings while it is
//! learning.

use crate::graph::{Graph, Kind};
use crate::midi_control::{self, codes, BindingIssue, MAX_BINDINGS, MAX_CONTROL_SOURCES};
use crate::state::MidiInputDescriptor;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::hash_map::RandomState;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};
use std::time::{Duration, Instant};

/// Engine event kinds read here, pinned with `src-cpp/include/AudioEngine.h`.
const EVENT_SOURCE_STATE: u32 = 20;
const EVENT_CONTROL_STATE: u32 = 25;
const EVENT_LEARN_SESSION: u32 = 26;
const EVENT_LEARN_CANDIDATE: u32 = 27;
const EVENT_RUNTIME_CONTROL: u32 = 28;
const EVENT_CONTROL_ACTIVITY: u32 = 29;

const FIELD: &str = "midi_control_bindings";
const PARAM_PAGE_SLOTS: usize = 6;
const MAX_PARAM_PAGES: usize = 5;
/// How long a pickup hint stays up after the controller stops moving.
const PICKUP_HINT_TTL: Duration = Duration::from_secs(2);

const CHANGED_ELSEWHERE: &str = "The mappings changed in the meantime. Try again.";
const UNREADABLE: &str = "This mapping is damaged. Remove it and learn the control again.";

// ---------------------------------------------------------------- Parameters

/// The parts of the engine's parameter descriptor that mappings need. It
/// deserializes from the entries of a `plugin-params` event.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Param {
    pub id: u32,
    pub title: String,
    /// Number of discrete steps. Zero is a continuous parameter, whatever
    /// widget it is shown with.
    pub step_count: i32,
    pub flags: u32,
    pub widget_type: String,
    pub is_curated: bool,
    /// The current value as the plug-in prints it. Used in pickup hints.
    pub current_value_plain: String,
    pub plain_minimum: Option<String>,
    pub plain_maximum: Option<String>,
}

/// Parameters by plug-in node id. Leave a node out until its parameters have
/// arrived, so that its mappings are not reported as broken while it loads.
pub type Params = HashMap<String, Vec<Param>>;

impl Param {
    /// Whether the engine accepts this parameter as a mapping target.
    fn is_mappable(&self) -> bool {
        const CAN_AUTOMATE: u32 = 1;
        // Read-only, hidden, program change and bypass.
        const PROHIBITED: u32 = 1 << 1 | 1 << 4 | 1 << 15 | 1 << 16;
        self.flags & CAN_AUTOMATE != 0
            && self.flags & PROHIBITED == 0
            && !matches!(
                self.widget_type.as_str(),
                "Meter" | "Hidden" | "Bypass" | "Preset"
            )
    }

    /// Whether the parameter may appear on an automatically filled page.
    fn is_page_eligible(&self) -> bool {
        let title = self.title.to_lowercase();
        let is_controller_number = title.strip_prefix("cc").is_some_and(|rest| {
            let digits = rest.trim_start();
            !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
        });
        !matches!(self.widget_type.as_str(), "Hidden" | "Bypass" | "Preset")
            && !matches!(title.as_str(), "bypass" | "master bypass" | "midi")
            && !title.starts_with("midi ")
            && !title.contains("midi cc")
            && !is_controller_number
    }

    fn is_commonly_used(&self) -> bool {
        const NAMES: [&str; 13] = [
            "gain",
            "output",
            "mix",
            "drive",
            "cutoff",
            "frequency",
            "resonance",
            "threshold",
            "ratio",
            "attack",
            "release",
            "volume",
            "pan",
        ];
        let title = self.title.to_lowercase();
        NAMES.iter().any(|name| title.contains(name))
    }
}

/// Ids that a node's saved pages name, as the engine reads them. It does not know
/// what a page without a saved layout shows.
fn named_params(node: &crate::graph::Node) -> HashSet<u32> {
    let slots = |page: &Value, zero_is_empty: bool| -> Vec<u32> {
        let slots = page.as_array().into_iter().flatten().take(PARAM_PAGE_SLOTS);
        let ids = slots.filter_map(|slot| u32::try_from(slot.as_u64()?).ok());
        ids.filter(|id| *id != 0 || !zero_is_empty).collect()
    };
    if let Some(pages) = node.metadata("paramPages").and_then(Value::as_array) {
        let pages = pages.iter().take(MAX_PARAM_PAGES);
        return pages.flat_map(|page| slots(page, false)).collect();
    }
    let grid = node.metadata("paramGrid");
    grid.map_or_else(HashSet::new, |grid| slots(grid, true).into_iter().collect())
}

/// Ids assigned to a node's parameter pages. Pages without a saved layout are
/// filled automatically, curated and commonly used parameters first.
fn assigned_params(node: &crate::graph::Node, params: &[Param]) -> HashSet<u32> {
    let mut ordered: Vec<&Param> = params.iter().filter(|p| p.is_page_eligible()).collect();
    ordered.sort_by_key(|p| (!p.is_curated, !p.is_commonly_used()));

    let slots = |page: &Value, zero_is_empty: bool| -> Option<Vec<u32>> {
        let slots = page.as_array().filter(|slots| !slots.is_empty())?;
        let ids = slots.iter().take(PARAM_PAGE_SLOTS).filter_map(|slot| {
            let id = u32::try_from(slot.as_u64()?).ok()?;
            (id != 0 || !zero_is_empty).then_some(id)
        });
        Some(ids.collect())
    };
    let pages: Vec<Option<Vec<u32>>> = match node.metadata("paramPages").and_then(Value::as_array) {
        Some(pages) if !pages.is_empty() => pages.iter().map(|page| slots(page, false)).collect(),
        // The single page of old presets, where 0 meant an empty slot.
        _ => vec![node.metadata("paramGrid").and_then(|g| slots(g, true))],
    };
    let page_count = node
        .metadata("pageCount")
        .and_then(Value::as_u64)
        .map_or(0, |count| count.min(MAX_PARAM_PAGES as u64) as usize)
        .max(ordered.len().div_ceil(PARAM_PAGE_SLOTS))
        .clamp(1, MAX_PARAM_PAGES);

    let mut assigned = HashSet::new();
    for page in 0..page_count {
        match pages.get(page) {
            Some(Some(ids)) => assigned.extend(ids),
            _ => assigned.extend(
                ordered
                    .iter()
                    .skip(page * PARAM_PAGE_SLOTS)
                    .take(PARAM_PAGE_SLOTS)
                    .map(|param| param.id),
            ),
        }
    }
    assigned
}

// ------------------------------------------------------------------- Targets

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Bypass,
    Mute,
}

impl Action {
    fn as_str(self) -> &'static str {
        match self {
            Action::Bypass => "bypass",
            Action::Mute => "mute",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Action::Bypass => "Bypass",
            Action::Mute => "Mute",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        [Action::Bypass, Action::Mute]
            .into_iter()
            .find(|action| action.as_str() == text)
    }
}

/// What a mapping controls.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Param { node: String, id: u32 },
    Action { node: String, action: Action },
}

impl Target {
    pub fn param(node: impl Into<String>, id: u32) -> Self {
        let node = node.into();
        Target::Param { node, id }
    }

    pub fn bypass(node: impl Into<String>) -> Self {
        let (node, action) = (node.into(), Action::Bypass);
        Target::Action { node, action }
    }

    pub fn mute(node: impl Into<String>) -> Self {
        let (node, action) = (node.into(), Action::Mute);
        Target::Action { node, action }
    }

    pub fn node_id(&self) -> &str {
        match self {
            Target::Param { node, .. } | Target::Action { node, .. } => node,
        }
    }

    fn read(value: &Value) -> Option<Self> {
        let node = value.get("node_id")?.as_str()?.to_owned();
        match value.get("type")?.as_str()? {
            "node_param" => {
                let id = u32::try_from(value.get("param_id")?.as_u64()?).ok()?;
                Some(Target::Param { node, id })
            }
            "node_action" => {
                let action = Action::parse(value.get("action")?.as_str()?)?;
                Some(Target::Action { node, action })
            }
            _ => None,
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Target::Param { node, id } => {
                json!({ "type": "node_param", "node_id": node, "param_id": id })
            }
            Target::Action { node, action } => {
                json!({ "type": "node_action", "node_id": node, "action": action.as_str() })
            }
        }
    }

    /// For example "Gain on Amp". Also works for targets that are gone.
    fn describe(&self, graph: &Graph, params: &Params) -> String {
        let (node, name) = self.names(graph, params);
        format!("{name} on {node}")
    }

    fn names(&self, graph: &Graph, params: &Params) -> (String, String) {
        let node = graph.node(self.node_id());
        let node = node.map_or_else(|| "a missing plug-in".into(), |node| node.name.clone());
        let name = match self {
            Target::Action { action, .. } => action.label().into(),
            Target::Param { node, id } => params
                .get(node)
                .and_then(|params| params.iter().find(|param| param.id == *id))
                .map_or_else(|| format!("Parameter {id}"), |param| param.title.clone()),
        };
        (node, name)
    }
}

/// A control that can be mapped.
#[derive(Clone, Debug, PartialEq)]
pub struct TargetOption {
    pub target: Target,
    /// Name of the plug-in node.
    pub node: String,
    /// Name of the parameter, "Bypass" or "Mute".
    pub name: String,
    /// Takes a range of values, as opposed to switching between states.
    pub continuous: bool,
}

impl TargetOption {
    /// For example "Gain on Amp".
    pub fn label(&self) -> String {
        format!("{} on {}", self.name, self.node)
    }
}

/// Everything that can be mapped: the automatable parameters on the plug-ins'
/// parameter pages, plus bypass and mute of each plug-in. An automatic page can
/// show more than the engine accepts: see [`why_not`].
pub fn targets(graph: &Graph, params: &Params) -> Vec<TargetOption> {
    let mut options = Vec::new();
    for node in graph.nodes.iter().filter(|n| n.kind == Kind::Plugin) {
        let catalog = params.get(&node.id).map_or(&[][..], Vec::as_slice);
        let (assigned, named) = (assigned_params(node, catalog), named_params(node));
        for param in catalog {
            let known = param.is_curated || named.contains(&param.id);
            if assigned.contains(&param.id) && known && param.is_mappable() {
                options.push(TargetOption {
                    target: Target::param(&node.id, param.id),
                    node: node.name.clone(),
                    name: param.title.clone(),
                    continuous: param.step_count <= 0,
                });
            }
        }
        for target in [Target::bypass(&node.id), Target::mute(&node.id)] {
            let (node, name) = target.names(graph, params);
            options.push(TargetOption {
                target,
                node,
                name,
                continuous: false,
            });
        }
    }
    options
}

/// Why a parameter of a plug-in that has loaded is not among the [`targets`].
fn why_not(graph: &Graph, params: &Params, target: &Target) -> String {
    let shown = || {
        let Target::Param { node, id } = target else {
            return None;
        };
        let catalog = params.get(node)?;
        let param = catalog.iter().find(|param| param.id == *id)?;
        let assigned = assigned_params(graph.node(node)?, catalog);
        (param.is_mappable() && assigned.contains(id)).then_some(param)
    };
    match shown() {
        // The engine picks the parameters of a plug-in that MIDI may move, and
        // leaves out names such as "Bypass Fade", "MIDI Learn" or "Mod Wheel".
        // Those on a page that the user has made come on top of that.
        Some(param) => format!(
            "“{}” sounds like a bypass or a MIDI setting, so it is not mapped by itself. Move it \
             to another slot of its parameter page first.",
            param.title
        ),
        None => explain(codes::PARAM_NOT_ELIGIBLE, ""),
    }
}

/// Finds a mappable target, or explains why it cannot be mapped.
fn target_option(graph: &Graph, params: &Params, target: &Target) -> Result<TargetOption, String> {
    if let Some(option) = targets(graph, params)
        .into_iter()
        .find(|option| option.target == *target)
    {
        return Ok(option);
    }
    let reason = match graph.node(target.node_id()) {
        None => explain(codes::UNKNOWN_NODE, ""),
        Some(node) if node.kind != Kind::Plugin => "Only plug-ins can be mapped.".into(),
        Some(node) if !params.contains_key(&node.id) => format!(
            "The parameters of {} are still loading. Try again in a moment.",
            node.name
        ),
        Some(_) => why_not(graph, params, target),
    };
    Err(reason)
}

// ------------------------------------------------------------------ Bindings

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    Cc,
    Note,
    PitchBend,
    ChannelPressure,
    ProgramChange,
}

impl MessageKind {
    fn as_str(self) -> &'static str {
        match self {
            MessageKind::Cc => "cc",
            MessageKind::Note => "note",
            MessageKind::PitchBend => "pitch_bend",
            MessageKind::ChannelPressure => "channel_pressure",
            MessageKind::ProgramChange => "program_change",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            MessageKind::Cc => "CC",
            MessageKind::Note => "note",
            MessageKind::PitchBend => "pitch bend",
            MessageKind::ChannelPressure => "channel pressure",
            MessageKind::ProgramChange => "program change",
        }
    }

    fn is_numbered(self) -> bool {
        !matches!(self, MessageKind::PitchBend | MessageKind::ChannelPressure)
    }

    fn can_drive(self, continuous: bool) -> bool {
        match self {
            MessageKind::Cc => true,
            MessageKind::PitchBend | MessageKind::ChannelPressure => continuous,
            MessageKind::Note | MessageKind::ProgramChange => !continuous,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
pub struct Message {
    pub kind: MessageKind,
    /// Controller, note or program number. `None` for the other kinds.
    #[serde(default)]
    pub number: Option<u8>,
}

impl Message {
    fn to_json(self) -> Value {
        match self.number {
            Some(number) => json!({ "kind": self.kind.as_str(), "number": number }),
            None => json!({ "kind": self.kind.as_str() }),
        }
    }
}

/// How a controller value moves a continuous parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Absolute,
    RelativeTwosComplement,
    RelativeBinaryOffset,
}

impl Mode {
    const ALL: [Mode; 3] = [
        Mode::Absolute,
        Mode::RelativeTwosComplement,
        Mode::RelativeBinaryOffset,
    ];

    fn as_str(self) -> &'static str {
        match self {
            Mode::Absolute => "absolute",
            Mode::RelativeTwosComplement => "relative_twos_complement",
            Mode::RelativeBinaryOffset => "relative_binary_offset",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::Absolute => "Absolute",
            Mode::RelativeTwosComplement => "Relative, two's complement",
            Mode::RelativeBinaryOffset => "Relative, binary offset",
        }
    }
}

/// How a button drives a bypass, a mute or a stepped parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Behavior {
    Toggle,
    Momentary,
    OnOnly,
    OffOnly,
}

impl Behavior {
    const ALL: [Behavior; 4] = [
        Behavior::Toggle,
        Behavior::Momentary,
        Behavior::OnOnly,
        Behavior::OffOnly,
    ];

    fn as_str(self) -> &'static str {
        match self {
            Behavior::Toggle => "toggle",
            Behavior::Momentary => "momentary",
            Behavior::OnOnly => "on_only",
            Behavior::OffOnly => "off_only",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Behavior::Toggle => "Toggle",
            Behavior::Momentary => "While held",
            Behavior::OnOnly => "Switch on",
            Behavior::OffOnly => "Switch off",
        }
    }
}

/// Settings of a mapping to a continuous parameter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Continuous {
    pub mode: Mode,
    /// Hold the parameter until the controller passes its current value, which
    /// prevents jumps. Only used in absolute mode.
    pub pickup: bool,
    pub invert: bool,
    /// Range within the parameter, where 0 is its minimum and 1 its maximum.
    pub min: f64,
    pub max: f64,
    /// Percentage points per encoder step, 0.01 to 4. Only used in the
    /// relative modes.
    pub sensitivity: f64,
}

impl Default for Continuous {
    fn default() -> Self {
        Self {
            mode: Mode::Absolute,
            pickup: true,
            invert: false,
            min: 0.0,
            max: 1.0,
            sensitivity: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Transform {
    Continuous(Continuous),
    Discrete(Behavior),
}

impl Transform {
    fn default_for(continuous: bool) -> Self {
        if continuous {
            Transform::Continuous(Continuous::default())
        } else {
            Transform::Discrete(Behavior::Toggle)
        }
    }

    /// Reads the settings the engine would use. Values it would reject are
    /// shown as the default; the row still carries the validation problem.
    fn read(value: &Value, target: &Target) -> Option<Self> {
        let fields = value.as_object()?;
        let text = |key: &str| fields.get(key).and_then(Value::as_str);
        if matches!(target, Target::Action { .. }) || fields.contains_key("behavior") {
            let behavior = Behavior::ALL
                .into_iter()
                .find(|behavior| Some(behavior.as_str()) == text("behavior"));
            return Some(Transform::Discrete(behavior.unwrap_or(Behavior::Toggle)));
        }
        let default = Continuous::default();
        let flag = |key: &str| fields.get(key).and_then(Value::as_bool);
        let number = |key: &str| fields.get(key).and_then(Value::as_f64);
        Some(Transform::Continuous(Continuous {
            mode: Mode::ALL
                .into_iter()
                .find(|mode| Some(mode.as_str()) == text("mode"))
                .unwrap_or(default.mode),
            pickup: flag("pickup").unwrap_or(default.pickup),
            invert: flag("invert").unwrap_or(default.invert),
            min: number("min").unwrap_or(default.min),
            max: number("max").unwrap_or(default.max),
            sensitivity: number("sensitivity").unwrap_or(default.sensitivity),
        }))
    }

    fn to_json(self) -> Value {
        match self {
            Transform::Discrete(behavior) => json!({ "behavior": behavior.as_str() }),
            Transform::Continuous(settings) => json!({
                "mode": settings.mode.as_str(),
                "pickup": settings.pickup,
                "invert": settings.invert,
                "min": settings.min,
                "max": settings.max,
                "sensitivity": settings.sensitivity,
            }),
        }
    }

    fn is_continuous(self) -> bool {
        matches!(self, Transform::Continuous(_))
    }
}

/// One mapping, as read from the graph. Reading is lenient, so a mapping that
/// the engine rejects can still be shown and corrected.
#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    pub id: String,
    pub enabled: bool,
    pub device_identifier: String,
    /// Only a label. The device is matched by its identifier.
    pub device_name: String,
    /// MIDI channel 1 to 16, or `None` for any channel.
    pub channel: Option<u8>,
    pub message: Message,
    pub transform: Transform,
    pub target: Target,
}

impl Binding {
    fn read(record: &Value) -> Option<Self> {
        let source = record.get("source")?;
        if source.get("protocol")?.as_str()? != "midi1" {
            return None;
        }
        let matcher = record.get("match")?;
        let target = Target::read(record.get("target")?)?;
        Some(Self {
            id: record.get("id")?.as_str()?.to_owned(),
            enabled: record.get("enabled").map_or(Some(true), Value::as_bool)?,
            device_identifier: source.get("device_identifier")?.as_str()?.to_owned(),
            device_name: source
                .get("device_name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            channel: match matcher.get("channel")? {
                Value::Null => None,
                channel => Some(u8::try_from(channel.as_u64()?).ok()?),
            },
            message: Message::deserialize(matcher.get("message")?).ok()?,
            transform: Transform::read(record.get("transform")?, &target)?,
            target,
        })
    }

    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "enabled": self.enabled,
            "source": {
                "device_identifier": self.device_identifier,
                "protocol": "midi1",
                "device_name": self.device_name,
            },
            "match": { "channel": self.channel, "message": self.message.to_json() },
            "transform": self.transform.to_json(),
            "target": self.target.to_json(),
        })
    }

    /// For example "nanoKONTROL2, CC 74, channel 1".
    pub fn source(&self) -> String {
        describe_source(&self.device_name, self.message, self.channel)
    }

    /// The modes this mapping's control supports. Relative modes need a CC.
    pub fn modes(&self) -> &'static [Mode] {
        match self.message.kind {
            MessageKind::Cc => &Mode::ALL,
            _ => &Mode::ALL[..1],
        }
    }

    /// The behaviors this mapping's control supports. A program change has no
    /// release, so it cannot be momentary.
    pub fn behaviors(&self) -> Vec<Behavior> {
        Behavior::ALL
            .into_iter()
            .filter(|behavior| {
                *behavior != Behavior::Momentary || self.message.kind != MessageKind::ProgramChange
            })
            .collect()
    }

    fn same_control(&self, other: &Self) -> bool {
        self.device_identifier == other.device_identifier
            && self.message == other.message
            && (self.channel.is_none() || other.channel.is_none() || self.channel == other.channel)
    }
}

fn describe_source(device: &str, message: Message, channel: Option<u8>) -> String {
    let device = match device.trim() {
        "" => "Unnamed device",
        name => name,
    };
    let kind = message.kind.label();
    let number = message
        .number
        .map_or_else(String::new, |number| format!(" {number}"));
    let channel = channel.map_or_else(
        || "any channel".into(),
        |channel| format!("channel {channel}"),
    );
    format!("{device}, {kind}{number}, {channel}")
}

fn records(graph: &Graph) -> &[Value] {
    graph
        .metadata(FIELD)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn record_id(record: &Value) -> &str {
    record.get("id").and_then(Value::as_str).unwrap_or_default()
}

fn new_id() -> String {
    // The standard library's only random source: randomly seeded hashers.
    let random = || RandomState::new().build_hasher().finish();
    format!("mb-{:016x}{:016x}", random(), random())
}

// ---------------------------------------------------------------- Validation

/// Something that stops one or all mappings from working.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// Stable `BIND_…` or device error code, for support and tests.
    pub code: String,
    /// Explanation for the user.
    pub text: String,
}

impl Problem {
    fn new(code: &str, message: &str) -> Self {
        Self {
            code: code.into(),
            text: explain(code, message),
        }
    }
}

fn push_problem(problems: &mut Vec<Problem>, problem: Problem) {
    if problems.iter().all(|other| other.code != problem.code) {
        problems.push(problem);
    }
}

fn explain(code: &str, message: &str) -> String {
    let text = match code {
        codes::INVALID_ROOT => "The MIDI mappings in this preset are damaged and cannot be read.",
        codes::LIMIT_REACHED => {
            return format!(
                "The limit of {MAX_BINDINGS} mappings or {MAX_CONTROL_SOURCES} MIDI devices is \
                 reached. Remove a mapping or a MIDI input first."
            )
        }
        codes::DUPLICATE_SOURCE => "Another mapping already uses this control.",
        codes::DUPLICATE_TARGET => "Another mapping already controls this target.",
        codes::UNKNOWN_NODE => "The plug-in is no longer in the graph.",
        codes::PARAM_NOT_ELIGIBLE => {
            "The plug-in does not allow this parameter to be mapped, or it is not on one of the \
             plug-in's parameter pages."
        }
        codes::ACTION_UNSUPPORTED => "Only bypass and mute of a plug-in can be mapped.",
        codes::SOURCE_MISMATCH => "This kind of MIDI control cannot drive this target.",
        codes::BAD_RANGE => "A channel, number or range in this mapping is out of bounds.",
        _ if message.is_empty() => return format!("This mapping does not work ({code})."),
        codes::INVALID_RECORD => return format!("This mapping is damaged: {message}."),
        _ => return message.into(),
    };
    text.into()
}

/// The parts of the graph that the binding policy reads. `Graph::to_json`
/// gives the same result but copies every plug-in state, which can be
/// megabytes, and this runs whenever the list is drawn.
fn policy_graph(graph: &Graph) -> Value {
    let nodes = graph.nodes.iter().map(|node| {
        let kind = match node.kind {
            Kind::Input => "input",
            Kind::Output => "output",
            Kind::Plugin => "plugin",
            Kind::Midi => "midi_input",
        };
        let mut value = json!({ "id": node.id, "type": kind });
        for key in ["paramPages", "paramGrid"] {
            if let Some(pages) = node.metadata(key) {
                value[key] = pages.clone();
            }
        }
        if let Some(binding) = &node.midi_binding {
            value["midi_binding"] = json!({ "identifier": binding.identifier });
        }
        value
    });
    let connections = graph.connections.iter().filter(|cable| cable.midi);
    let connections = connections.map(|cable| json!({ "kind": "midi", "source": cable.source }));
    json!({
        "nodes": nodes.collect::<Vec<_>>(),
        "connections": connections.collect::<Vec<_>>(),
    })
}

fn validate(records: &Value, policy_graph: &Value) -> Vec<BindingIssue> {
    midi_control::validate_and_compile(records, policy_graph)
        .result
        .issues
}

/// Problems that affect every mapping, such as a damaged list.
pub fn general_problems(graph: &Graph, monitor: &Monitor) -> Vec<Problem> {
    let records = graph.metadata(FIELD).unwrap_or(&Value::Null);
    let mut problems = Vec::new();
    for issue in validate(records, &policy_graph(graph)) {
        if issue.index.is_none() {
            push_problem(&mut problems, Problem::new(issue.code, &issue.message));
        }
    }
    if let Some(code) = &monitor.general_issue {
        push_problem(&mut problems, Problem::new(code, ""));
    }
    problems
}

// ------------------------------------------------------------------- Changes

/// A prepared edit of the mapping list. Nothing happens until it is applied.
#[derive(Clone, Debug)]
pub struct Change {
    before: Option<Value>,
    after: Vec<Value>,
    question: Option<String>,
    /// Label of the button that answers the question with yes.
    verb: &'static str,
    announcement: String,
    focus: Option<String>,
    /// The learn attempt that produced this change.
    learned: Option<u64>,
}

impl Change {
    fn new(graph: &Graph, after: Vec<Value>, announcement: String) -> Self {
        Self {
            before: graph.metadata(FIELD).cloned(),
            after,
            question: None,
            verb: "Replace",
            announcement,
            focus: None,
            learned: None,
        }
    }

    /// What to ask before applying, or `None` if no confirmation is needed. It
    /// lists every mapping that would be replaced.
    pub fn question(&self) -> Option<&str> {
        self.question.as_deref()
    }

    /// Label for the button that confirms the [`Change::question`].
    pub fn verb(&self) -> &'static str {
        self.verb
    }

    /// Text for a live region once the change is applied.
    pub fn announcement(&self) -> &str {
        &self.announcement
    }

    /// Id of the mapping to focus once the change is applied.
    pub fn focus(&self) -> Option<&str> {
        self.focus.as_deref()
    }

    /// Whether it maps a control that was learned.
    pub fn is_learned(&self) -> bool {
        self.learned.is_some()
    }

    /// Writes the new list to the graph. Fails, changing nothing, if the
    /// mappings are no longer the ones the change was prepared for.
    pub fn apply(&self, graph: &mut Graph) -> Result<(), String> {
        if graph.metadata(FIELD) != self.before.as_ref() {
            return Err(CHANGED_ELSEWHERE.into());
        }
        graph.set_metadata(FIELD, Some(Value::Array(self.after.clone())));
        Ok(())
    }

    /// Rejects a change that would break the mapping it touches, or all of
    /// them. Problems that were there before do not count: a mapping whose
    /// plug-in is gone can still be edited.
    fn checked(self, graph: &Graph, id: &str) -> Result<Self, String> {
        let policy_graph = policy_graph(graph);
        let relevant = |records: &Value| {
            let mut issues = validate(records, &policy_graph);
            issues.retain(|issue| {
                issue.index.is_none() || (!id.is_empty() && issue.binding_id.as_deref() == Some(id))
            });
            issues
        };
        let before = relevant(self.before.as_ref().unwrap_or(&Value::Null));
        let after = relevant(&Value::Array(self.after.clone()));
        let new_issue = after.iter().find(|issue| {
            before
                .iter()
                .all(|old| (old.code, old.index.is_none()) != (issue.code, issue.index.is_none()))
        });
        match new_issue {
            Some(issue) => Err(explain(issue.code, &issue.message)),
            None => Ok(self),
        }
    }
}

/// Puts `binding` in place of the records at `editing`, or at the end, and
/// drops every other mapping that uses the same control or target.
fn replace(
    graph: &Graph,
    params: &Params,
    binding: &Binding,
    record: Value,
    editing: &[usize],
) -> (Vec<Value>, Option<String>) {
    let mut after = Vec::new();
    let mut replaced = Vec::new();
    let mut record = Some(record);
    for (index, other) in records(graph).iter().enumerate() {
        if editing.contains(&index) {
            after.extend(record.take());
            continue;
        }
        let reason = Binding::read(other).and_then(|other| {
            let reason = match (other.same_control(binding), other.target == binding.target) {
                (true, true) => "same control and target",
                (true, false) => "same control",
                (false, true) => "same target",
                (false, false) => return None,
            };
            let target = other.target.describe(graph, params);
            Some(format!("• {target}: {} ({reason})", other.source()))
        });
        match reason {
            Some(line) => replaced.push(line),
            None => after.push(other.clone()),
        }
    }
    after.extend(record);
    let question = (!replaced.is_empty()).then(|| {
        let mappings = match replaced.len() {
            1 => "1 existing mapping".into(),
            count => format!("{count} existing mappings"),
        };
        format!("This will replace {mappings}:\n\n{}", replaced.join("\n"))
    });
    (after, question)
}

/// Identifies a row of the mapping list across redraws.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    index: usize,
    id: String,
}

fn locate(graph: &Graph, key: &Key) -> Result<usize, String> {
    let records = records(graph);
    if records
        .get(key.index)
        .is_some_and(|record| record_id(record) == key.id)
    {
        return Ok(key.index);
    }
    // The row moved. An id only identifies it if it is not used twice.
    let mut matches = (0..records.len()).filter(|&index| record_id(&records[index]) == key.id);
    match (matches.next(), matches.next()) {
        (Some(index), None) if !key.id.is_empty() => Ok(index),
        _ => Err(CHANGED_ELSEWHERE.into()),
    }
}

/// Position in [`rows`] of the mapping behind a key, wherever it has moved, or
/// `None` if it is gone.
pub fn position(graph: &Graph, key: &Key) -> Option<usize> {
    locate(graph, key).ok()
}

/// Key of the mapping with this id, for example [`Change::focus`].
pub fn key(graph: &Graph, id: &str) -> Option<Key> {
    let index = records(graph).iter().position(|r| record_id(r) == id)?;
    Some(Key {
        index,
        id: id.to_owned(),
    })
}

/// Whether a mapping has this target already, with settings that work for it. To choose it
/// again is then no change, and [`Edit::Target`] would lose the settings.
pub fn drives(graph: &Graph, params: &Params, key: &Key, target: &Target) -> bool {
    let Ok(index) = locate(graph, key) else {
        return false;
    };
    let fits = |binding: Binding| {
        let option = target_option(graph, params, target);
        binding.target == *target
            && option.is_ok_and(|to| to.continuous == binding.transform.is_continuous())
    };
    let stored = graph.metadata(FIELD).unwrap_or(&Value::Null);
    Binding::read(&records(graph)[index]).is_some_and(fits)
        && !validate(stored, &policy_graph(graph))
            .iter()
            .any(|issue| issue.index == Some(index))
}

/// Target of the mapping with this id.
pub fn target_of(graph: &Graph, id: &str) -> Option<Target> {
    let record = records(graph).iter().find(|r| record_id(r) == id)?;
    Some(Binding::read(record)?.target)
}

/// Makes `to` hold the same mappings as `from`.
pub fn copy(from: &Graph, to: &mut Graph) {
    if from.metadata(FIELD) != to.metadata(FIELD) {
        to.set_metadata(FIELD, from.metadata(FIELD).cloned());
    }
}

/// One edit of a mapping.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Enabled(bool),
    /// Also resets the other settings to the defaults for the new target.
    Target(Target),
    /// `None` listens to any channel.
    Channel(Option<u8>),
    Mode(Mode),
    Pickup(bool),
    Invert(bool),
    /// Between 0 and 1, with `min` below `max`.
    Range {
        min: f64,
        max: f64,
    },
    /// Between 0.01 and 4.
    Sensitivity(f64),
    Behavior(Behavior),
}

/// Prepares an edit. The error explains to the user why it is not possible.
pub fn edit(graph: &Graph, params: &Params, key: &Key, edit: Edit) -> Result<Change, String> {
    let index = locate(graph, key)?;
    let mut record = records(graph)[index].clone();
    let mut binding = Binding::read(&record).ok_or(UNREADABLE)?;
    let mut may_conflict = false;
    let mut done = "updated";
    // Only the edited field is written, so unknown fields stay as they are.
    match edit {
        Edit::Enabled(enabled) => {
            done = if enabled { "enabled" } else { "disabled" };
            record["enabled"] = enabled.into();
        }
        Edit::Channel(channel) => {
            if channel.is_some_and(|channel| !(1..=16).contains(&channel)) {
                return Err("Choose a channel from 1 to 16, or any channel.".into());
            }
            binding.channel = channel;
            record["match"]["channel"] = json!(channel);
            may_conflict = true;
        }
        Edit::Target(target) => {
            let option = target_option(graph, params, &target)?;
            if !binding.message.kind.can_drive(option.continuous) {
                return Err(incompatible(binding.message.kind, option.continuous));
            }
            binding.transform = Transform::default_for(option.continuous);
            binding.target = target;
            record["target"] = binding.target.to_json();
            record["transform"] = binding.transform.to_json();
            may_conflict = true;
        }
        setting => {
            binding.transform = change_setting(&binding, setting)?;
            record["transform"] = binding.transform.to_json();
        }
    }

    let announcement = format!(
        "Mapping for {} {done}.",
        binding.target.describe(graph, params)
    );
    let (after, question) = if may_conflict {
        replace(graph, params, &binding, record, &[index])
    } else {
        let mut after = records(graph).to_vec();
        after[index] = record;
        (after, None)
    };
    let mut change = Change::new(graph, after, announcement);
    change.question = question;
    change.focus = Some(binding.id.clone());
    change.checked(graph, &binding.id)
}

fn change_setting(binding: &Binding, edit: Edit) -> Result<Transform, String> {
    let not_applicable = || Err("This setting does not apply to this mapping.".into());
    let mut settings = match (binding.transform, &edit) {
        (Transform::Continuous(settings), _) => settings,
        (Transform::Discrete(_), Edit::Behavior(behavior)) => {
            if !binding.behaviors().contains(behavior) {
                return Err("A program change has no release, so it cannot be momentary.".into());
            }
            return Ok(Transform::Discrete(*behavior));
        }
        (Transform::Discrete(_), _) => return not_applicable(),
    };
    match edit {
        Edit::Mode(mode) if !binding.modes().contains(&mode) => {
            return Err("Relative modes need a control that sends CC messages.".into());
        }
        Edit::Mode(mode) => settings.mode = mode,
        Edit::Pickup(pickup) => settings.pickup = pickup,
        Edit::Invert(invert) => settings.invert = invert,
        Edit::Range { min, max } => {
            if !(0.0 <= min && min < max && max <= 1.0) {
                return Err(
                    "The range must stay within 0 to 1, with the minimum below the \
                            maximum."
                        .into(),
                );
            }
            (settings.min, settings.max) = (min, max);
        }
        Edit::Sensitivity(sensitivity) => {
            if !(0.01..=4.0).contains(&sensitivity) {
                return Err("Sensitivity must be between 0.01 and 4.".into());
            }
            settings.sensitivity = sensitivity;
        }
        Edit::Enabled(_) | Edit::Target(_) | Edit::Channel(_) | Edit::Behavior(_) => {
            return not_applicable();
        }
    }
    Ok(Transform::Continuous(settings))
}

/// Prepares removing one mapping, which asks first. Works for damaged ones too.
pub fn remove(graph: &Graph, params: &Params, key: &Key) -> Result<Change, String> {
    let index = locate(graph, key)?;
    let mut after = records(graph).to_vec();
    let name = match Binding::read(&after.remove(index)) {
        Some(binding) => format!("mapping for {}", binding.target.describe(graph, params)),
        None => "damaged mapping".into(),
    };
    let mut change = Change::new(graph, after, format!("Removed the {name}."));
    change.question = Some(format!("Remove the {name}?"));
    change.verb = "Remove";
    Ok(change)
}

/// Prepares removing every mapping, which always asks first. This also repairs
/// a damaged list.
pub fn clear(graph: &Graph) -> Change {
    let mut change = Change::new(graph, Vec::new(), "All MIDI mappings removed.".into());
    change.question = Some("Remove every MIDI mapping from this preset?".into());
    change.verb = "Remove all";
    change
}

fn incompatible(kind: MessageKind, continuous: bool) -> String {
    let kind = kind.label();
    if continuous {
        format!(
            "This control sends {kind} messages, which cannot set a value. Use a knob, fader, \
             pitch wheel or channel pressure."
        )
    } else {
        format!(
            "This control sends {kind} messages, which cannot switch a state. Use a button, pad, \
             key or program change."
        )
    }
}

// --------------------------------------------------------------------- Learn

/// A request for the engine. If sending it fails, report that with
/// [`Learn::command_failed`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use = "the engine and the learn session disagree until this is sent"]
pub enum Command {
    /// `midi_control::start_midi_learn`
    Start { sources: Option<Vec<String>> },
    /// `midi_control::retry_midi_learn`
    Retry { token: u64 },
    /// `midi_control::cancel_midi_learn`
    Cancel { token: u64 },
}

/// What an engine event did to the learn session.
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub enum Reaction {
    Ignored,
    /// Redraw the session.
    Changed,
    Send(Command),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    /// The user is choosing one of [`targets`].
    ChoosingTarget,
    /// Waiting for the user to move a control.
    Listening,
    /// A control was found: offer accept, retry and cancel.
    Confirming,
    /// The engine could not listen: offer retry and cancel, and a device list
    /// if [`Learn::sources`] is not empty.
    Failed,
}

/// A MIDI device offered when there are too many to listen to all of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceOption {
    pub identifier: String,
    pub name: String,
    pub selected: bool,
    /// Already in use by a MIDI cable or a mapping, so it does not count
    /// toward the limit.
    pub in_use: bool,
    /// Whether it can be toggled. `false` once the limit is reached.
    pub available: bool,
}

#[derive(Clone, Debug)]
struct Candidate {
    device_identifier: String,
    device_name: String,
    channel: u8,
    message: Message,
}

/// What the mapping dialog shows besides the learn session.
#[derive(Clone, Debug, Default)]
pub struct View {
    /// The mapping whose settings are open. Learning again returns to it.
    pub editing: Option<Key>,
    /// Choosing another target for that mapping.
    pub retargeting: bool,
    /// Id of the plug-in whose controls the target picker lists.
    pub node: Option<String>,
    /// What is open was opened from the lists in the settings, and leads back
    /// to them.
    pub listed: bool,
    /// The control in the settings that started learning. It gets the keyboard
    /// when they are open again.
    pub from: Option<&'static str>,
}

/// The learn session. One instance lives as long as the engine does.
#[derive(Debug, Default)]
pub struct Learn {
    /// Not used by the session itself, which never changes it.
    pub view: View,
    phase: Phase,
    target: Option<Target>,
    label: String,
    /// Id of the mapping that is being learned again.
    editing: Option<String>,
    token: Option<u64>,
    candidate: Option<Candidate>,
    error: Option<String>,
    announcement: String,
    /// It listened, and then ended by itself.
    interrupted: bool,
    /// The engine ran out of device slots, so the user has to pick devices.
    choosing_sources: bool,
    sources: Option<Vec<String>>,

    /// Counts attempts, so a [`Change`] cannot outlive the one it came from.
    attempt: u64,
    /// Newest engine session seen. Session tokens only ever increase.
    latest_token: u64,
    /// Starts sent whose session the engine has not reported yet.
    unopened: u64,
}

impl Learn {
    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn is_active(&self) -> bool {
        self.phase != Phase::Idle
    }

    pub fn target(&self) -> Option<&Target> {
        self.target.as_ref()
    }

    /// The control that was moved, for example "nanoKONTROL2, CC 74, channel 1".
    pub fn candidate(&self) -> Option<String> {
        self.candidate.as_ref().map(Candidate::describe)
    }

    /// Why the last step failed. Show it as an alert.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Latest progress for a polite live region. It outlives the session so
    /// that the outcome is announced.
    pub fn announcement(&self) -> &str {
        &self.announcement
    }

    /// What the user should do now. Empty while idle.
    pub fn instruction(&self) -> String {
        match self.phase {
            Phase::Idle => String::new(),
            Phase::ChoosingTarget => "Choose a parameter, bypass or mute to control.".into(),
            Phase::Listening => format!("Move a MIDI control to use for {}.", self.label),
            Phase::Confirming if self.error.is_some() => {
                format!("Could not use this control for {}.", self.label)
            }
            Phase::Confirming => format!("Use this control for {}?", self.label),
            Phase::Failed if self.choosing_sources => {
                "Too many MIDI devices are connected. Choose which ones to listen to.".into()
            }
            Phase::Failed if self.interrupted => {
                format!("Stopped listening for a control for {}.", self.label)
            }
            Phase::Failed => format!("Could not listen for a control for {}.", self.label),
        }
    }

    /// Asks the user to choose a target first. Follow up with [`Learn::start`].
    #[must_use]
    pub fn choose_target(&mut self) -> Option<Command> {
        let command = self.cancel();
        self.phase = Phase::ChoosingTarget;
        self.announcement = format!("MIDI learn started. {}", self.instruction());
        command
    }

    /// Starts listening for a control for `target`, replacing any session that
    /// is already running. Fails if the target cannot be mapped.
    pub fn start(
        &mut self,
        target: Target,
        graph: &Graph,
        params: &Params,
    ) -> Result<Command, String> {
        match target_option(graph, params, &target) {
            Ok(option) => Ok(self.begin(target, option.label(), None, None)),
            Err(reason) => {
                self.announcement = reason.clone();
                Err(reason)
            }
        }
    }

    /// Starts listening for a new control for an existing mapping. Its target
    /// and settings are kept.
    pub fn relearn(
        &mut self,
        graph: &Graph,
        params: &Params,
        key: &Key,
    ) -> Result<Command, String> {
        let binding = Binding::read(&records(graph)[locate(graph, key)?])
            .filter(|binding| !binding.id.is_empty())
            .ok_or(UNREADABLE)?;
        let label = binding.target.describe(graph, params);
        Ok(self.begin(binding.target, label, Some(binding.id), None))
    }

    fn begin(
        &mut self,
        target: Target,
        label: String,
        editing: Option<String>,
        sources: Option<Vec<String>>,
    ) -> Command {
        // The engine cancels a running session itself when a new one starts.
        self.reset(Phase::Listening);
        self.target = Some(target);
        self.label = label;
        self.editing = editing;
        self.sources = sources.clone();
        self.unopened += 1;
        self.announcement = self.instruction();
        Command::Start { sources }
    }

    /// Discards the control that was found, or recovers from a failure, and
    /// listens again.
    #[must_use]
    pub fn retry(&mut self) -> Option<Command> {
        match (self.phase, self.token) {
            (Phase::Listening | Phase::Confirming, Some(token)) => {
                self.attempt += 1;
                self.phase = Phase::Listening;
                self.candidate = None;
                self.error = None;
                self.announcement = self.instruction();
                Some(Command::Retry { token })
            }
            // The engine session is gone or did not respond.
            (Phase::Failed, _) => self.restart(self.sources.clone()),
            _ => None,
        }
    }

    fn restart(&mut self, sources: Option<Vec<String>>) -> Option<Command> {
        let target = self.target.clone()?;
        let (label, editing) = (self.label.clone(), self.editing.clone());
        Some(self.begin(target, label, editing, sources))
    }

    /// Stops learning. Nothing is changed.
    #[must_use]
    pub fn cancel(&mut self) -> Option<Command> {
        if !self.is_active() {
            return None;
        }
        self.finish("MIDI learn cancelled.")
    }

    #[must_use]
    fn finish(&mut self, announcement: &str) -> Option<Command> {
        let token = self.token;
        self.reset(Phase::Idle);
        self.announcement = announcement.into();
        token.map(|token| Command::Cancel { token })
    }

    fn reset(&mut self, phase: Phase) {
        *self = Self {
            view: std::mem::take(&mut self.view),
            phase,
            announcement: std::mem::take(&mut self.announcement),
            attempt: self.attempt + 1,
            latest_token: self.latest_token,
            unopened: self.unopened,
            ..Self::default()
        };
    }

    fn fail(&mut self, error: String, out_of_slots: bool) {
        self.phase = Phase::Failed;
        self.candidate = None;
        self.choosing_sources = out_of_slots;
        self.announcement = self.instruction();
        self.error = Some(error);
    }

    /// Stops listening for a reason that is not the user's. The session stays,
    /// with the reason as its [`Learn::error`], so that they can read it and
    /// retry.
    #[must_use]
    pub fn interrupt(&mut self, reason: &str) -> Option<Command> {
        if !matches!(self.phase, Phase::Listening | Phase::Confirming) {
            return None;
        }
        let token = self.token.take();
        self.interrupted = true;
        self.fail(reason.into(), false);
        self.announcement = reason.into();
        token.map(|token| Command::Cancel { token })
    }

    /// Reports that a command could not be sent.
    pub fn command_failed(&mut self, command: &Command, error: &str) {
        match command {
            Command::Start { .. } => {
                self.unopened = self.unopened.saturating_sub(1);
                if self.phase == Phase::Listening && self.token.is_none() {
                    let out_of_slots = error.to_lowercase().contains("capacity")
                        || error.contains(&MAX_CONTROL_SOURCES.to_string());
                    self.fail(format!("MIDI learn could not start: {error}"), out_of_slots);
                }
            }
            Command::Retry { token } if self.token == Some(*token) => {
                self.fail(format!("MIDI learn could not continue: {error}"), false);
            }
            // A session that cannot be cancelled has already ended, or times
            // out by itself.
            Command::Retry { .. } | Command::Cancel { .. } => {}
        }
    }

    /// Feeds one engine event, given its kind and JSON message. Kinds that do
    /// not belong to learning are ignored.
    pub fn event(&mut self, kind: u32, message: &str) -> Reaction {
        match kind {
            EVENT_LEARN_SESSION => serde_json::from_str(message)
                .map_or(Reaction::Ignored, |event| self.session_event(event)),
            EVENT_LEARN_CANDIDATE => serde_json::from_str(message)
                .map_or(Reaction::Ignored, |event| self.candidate_event(event)),
            _ => Reaction::Ignored,
        }
    }

    fn session_event(&mut self, event: SessionEvent) -> Reaction {
        let token = event.token;
        if token < self.latest_token {
            return Reaction::Ignored;
        }
        if token > self.latest_token {
            // The engine numbers its sessions consecutively, one per start.
            let opened = token - self.latest_token;
            self.unopened = self.unopened.saturating_sub(opened);
            self.latest_token = token;
            if self.phase == Phase::Listening && self.token.is_none() {
                self.token = Some(token);
            }
        }
        if self.token != Some(token) {
            let is_ours = matches!(self.phase, Phase::Listening | Phase::Confirming);
            return if event.state == "capturing_source" && !is_ours {
                // Learning was cancelled before the engine reported its token.
                Reaction::Send(Command::Cancel { token })
            } else {
                Reaction::Ignored
            };
        }
        match event.state.as_str() {
            "capturing_source" => {
                if self.phase == Phase::Failed {
                    self.phase = Phase::Listening;
                }
                self.error = None;
                Reaction::Changed
            }
            // This was an earlier start. The session of the last one follows.
            "cancelled" | "error" if self.unopened > 0 => {
                self.phase = Phase::Listening;
                self.token = None;
                self.candidate = None;
                Reaction::Changed
            }
            // Nobody asked for either. The engine session is over, so there is
            // nothing to cancel.
            "cancelled" | "expired" => {
                let _ = self.interrupt(if event.state == "expired" {
                    "MIDI learn timed out. Nothing was changed."
                } else {
                    "The audio engine stopped listening. Nothing was changed."
                });
                Reaction::Changed
            }
            "error" => {
                self.token = None;
                let code = event.error_code.or(event.code).unwrap_or_default();
                let message = event.message.unwrap_or_default();
                let out_of_slots =
                    code == codes::LIMIT_REACHED || code.to_lowercase().contains("capacity");
                let error = if out_of_slots {
                    format!("PatchTray can listen to {MAX_CONTROL_SOURCES} MIDI devices at once.")
                } else if message.is_empty() {
                    format!("The audio engine could not start MIDI learn ({code}).")
                } else {
                    message
                };
                self.fail(error, out_of_slots);
                Reaction::Changed
            }
            // "confirming" repeats what the settled candidate says.
            _ => Reaction::Ignored,
        }
    }

    fn candidate_event(&mut self, event: CandidateEvent) -> Reaction {
        let valid = (1..=16).contains(&event.channel)
            && !event.device_identifier.is_empty()
            && event.message.kind.is_numbered() == event.message.number.is_some()
            && event.message.number.unwrap_or(0) <= 127;
        let listening = matches!(self.phase, Phase::Listening | Phase::Confirming);
        if !valid || !listening || self.token != Some(event.token) {
            return Reaction::Ignored;
        }
        let candidate = Candidate {
            device_identifier: event.device_identifier,
            device_name: event.device_name,
            channel: event.channel,
            message: event.message,
        };
        let source = candidate.describe();
        self.candidate = Some(candidate);
        self.error = None;
        self.phase = if event.settled {
            Phase::Confirming
        } else {
            Phase::Listening
        };
        self.announcement = if event.settled {
            format!("Found {source}. {}", self.instruction())
        } else {
            format!("Detected {source}.")
        };
        Reaction::Changed
    }

    /// Prepares mapping the control that was found. On failure the session
    /// stays open with [`Learn::error`] set, so the user can retry.
    pub fn accept(&mut self, graph: &Graph, params: &Params) -> Result<Change, String> {
        let change = self.propose(graph, params);
        self.error = change.as_ref().err().cloned();
        change
    }

    fn propose(&self, graph: &Graph, params: &Params) -> Result<Change, String> {
        let (Phase::Confirming, Some(candidate), Some(target)) =
            (self.phase, &self.candidate, &self.target)
        else {
            return Err("Move a MIDI control first.".into());
        };
        let editing: Vec<usize> = match &self.editing {
            Some(id) => (0..records(graph).len())
                .filter(|&index| record_id(&records(graph)[index]) == id)
                .collect(),
            None => Vec::new(),
        };
        let previous = editing
            .first()
            .and_then(|&index| Binding::read(&records(graph)[index]))
            .filter(|previous| previous.target == *target);
        // A mapping whose target is gone can still get a new control.
        let continuous = match (target_option(graph, params, target), &previous) {
            (Ok(option), _) => option.continuous,
            (Err(_), Some(previous)) => previous.transform.is_continuous(),
            (Err(reason), None) => return Err(reason),
        };
        let kind = candidate.message.kind;
        if !kind.can_drive(continuous) {
            return Err(incompatible(kind, continuous));
        }

        let mut binding = Binding {
            id: new_id(),
            enabled: true,
            device_identifier: candidate.device_identifier.clone(),
            device_name: candidate.device_name.clone(),
            channel: Some(candidate.channel),
            message: candidate.message,
            transform: Transform::default_for(continuous),
            target: target.clone(),
        };
        let mut announcement = format!("Mapping learned for {}.", self.label);
        if let Some(previous) = previous {
            binding.id = previous.id;
            binding.enabled = previous.enabled;
            if previous.transform.is_continuous() == continuous {
                binding.transform = previous.transform;
            }
            // Keep the settings, except one that the new control cannot do.
            let unsupported = match &mut binding.transform {
                Transform::Continuous(settings)
                    if settings.mode != Mode::Absolute && kind != MessageKind::Cc =>
                {
                    settings.mode = Mode::Absolute;
                    Some("Its mode is now absolute.")
                }
                Transform::Discrete(behavior)
                    if *behavior == Behavior::Momentary && kind == MessageKind::ProgramChange =>
                {
                    *behavior = Behavior::Toggle;
                    Some("Its behavior is now toggle.")
                }
                _ => None,
            };
            if let Some(note) = unsupported {
                announcement = format!("{announcement} {note}");
            }
        }

        let (after, question) = replace(graph, params, &binding, binding.to_json(), &editing);
        if after.len() > MAX_BINDINGS {
            return Err(explain(codes::LIMIT_REACHED, ""));
        }
        let mut change = Change::new(graph, after, announcement);
        change.question = question;
        change.focus = Some(binding.id.clone());
        change.learned = Some(self.attempt);
        change.checked(graph, &binding.id)
    }

    /// Whether a change may still be applied. `false` if it was learned in a
    /// session that has since been cancelled or retried.
    pub fn allows(&self, change: &Change) -> bool {
        change.learned.is_none() || self.owns(change)
    }

    fn owns(&self, change: &Change) -> bool {
        self.phase == Phase::Confirming && change.learned == Some(self.attempt)
    }

    /// Ends the session once its change is live. Does nothing for changes that
    /// were not learned.
    #[must_use]
    pub fn applied(&mut self, change: &Change) -> Option<Command> {
        if !self.owns(change) {
            return None;
        }
        self.finish(change.announcement())
    }

    /// Keeps the session open because its change could not be applied. Does
    /// nothing for changes that were not learned.
    pub fn apply_failed(&mut self, change: &Change, error: &str) {
        if self.owns(change) {
            self.error = Some(error.into());
        }
    }

    /// The devices to choose from when the engine cannot listen to all of
    /// them. Empty when no choice is needed.
    pub fn sources(&self, graph: &Graph, inputs: &[MidiInputDescriptor]) -> Vec<SourceOption> {
        if self.phase != Phase::Failed || !self.choosing_sources {
            return Vec::new();
        }
        let mut in_use: HashSet<&str> = graph
            .nodes
            .iter()
            .filter_map(|node| Some(node.midi_binding.as_ref()?.identifier.as_str()))
            .collect();
        for record in records(graph) {
            if Binding::read(record).is_some_and(|binding| binding.enabled) {
                in_use.extend(record["source"]["device_identifier"].as_str());
            }
        }
        let free = MAX_CONTROL_SOURCES.saturating_sub(in_use.len());
        let mut used = 0;
        let mut options: Vec<SourceOption> = inputs
            .iter()
            .filter(|input| input.available && input.protocol == "midi1")
            .map(|input| {
                let in_use = in_use.contains(input.identifier.as_str());
                let selected = match &self.sources {
                    Some(sources) => sources.contains(&input.identifier),
                    None => true,
                };
                let selected = selected && (in_use || used < free);
                used += usize::from(selected && !in_use);
                SourceOption {
                    identifier: input.identifier.clone(),
                    name: input.name.clone(),
                    selected,
                    in_use,
                    available: true,
                }
            })
            .collect();
        for option in &mut options {
            option.available = option.selected || option.in_use || used < free;
        }
        options
    }

    /// Selects or deselects one of [`Learn::sources`].
    pub fn toggle_source(
        &mut self,
        graph: &Graph,
        inputs: &[MidiInputDescriptor],
        identifier: &str,
    ) {
        let mut options = self.sources(graph, inputs);
        let Some(option) = options
            .iter_mut()
            .find(|option| option.identifier == identifier && option.available)
        else {
            return;
        };
        option.selected = !option.selected;
        self.sources = Some(selected_sources(options));
    }

    /// Listens to the selected devices only. `None` if none is selected.
    #[must_use]
    pub fn start_selected(
        &mut self,
        graph: &Graph,
        inputs: &[MidiInputDescriptor],
    ) -> Option<Command> {
        let selected = selected_sources(self.sources(graph, inputs));
        if selected.is_empty() {
            return None;
        }
        self.restart(Some(selected))
    }
}

fn selected_sources(options: Vec<SourceOption>) -> Vec<String> {
    let selected = options.into_iter().filter(|option| option.selected);
    selected.map(|option| option.identifier).collect()
}

impl Candidate {
    fn describe(&self) -> String {
        describe_source(&self.device_name, self.message, Some(self.channel))
    }
}

#[derive(Deserialize)]
struct SessionEvent {
    token: u64,
    state: String,
    error_code: Option<String>,
    code: Option<String>,
    message: Option<String>,
}

#[derive(Deserialize)]
struct CandidateEvent {
    token: u64,
    device_identifier: String,
    #[serde(default)]
    device_name: String,
    channel: u8,
    message: Message,
    settled: bool,
}

// ------------------------------------------------------------------- Monitor

/// Live state of the mappings and MIDI devices, collected from engine events.
#[derive(Debug, Default)]
pub struct Monitor {
    /// Engine error code by mapping id.
    issues: HashMap<String, String>,
    general_issue: Option<String>,
    devices: HashMap<String, SourceState>,
    pickups: HashMap<String, Pickup>,
}

#[derive(Debug)]
struct Pickup {
    controller: f64,
    target: f64,
    seen: Instant,
}

#[derive(Debug, Deserialize)]
struct SourceState {
    identifier: String,
    state: String,
    #[serde(default)]
    error_code: Option<String>,
    #[serde(default)]
    reference_reasons: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SourceStates {
    All { sources: Vec<SourceState> },
    One(SourceState),
}

#[derive(Deserialize)]
struct ControlState {
    error_code: Option<String>,
    #[serde(default)]
    bindings: Vec<ControlStateBinding>,
}

#[derive(Deserialize)]
struct ControlStateBinding {
    id: String,
    error_code: Option<String>,
}

#[derive(Deserialize)]
struct Activity {
    binding_id: Option<String>,
    pickup_wait_count: Option<u64>,
    controller_norm: Option<f64>,
    target_norm: Option<f64>,
}

impl Monitor {
    /// Feeds one engine event, given its kind and JSON message. Returns whether
    /// the mapping list may look different.
    pub fn event(&mut self, kind: u32, message: &str, now: Instant) -> bool {
        match kind {
            EVENT_SOURCE_STATE => {
                let Ok(event) = serde_json::from_str(message) else {
                    return false;
                };
                let sources = match event {
                    SourceStates::All { sources } => sources,
                    SourceStates::One(source) => vec![source],
                };
                self.devices = sources
                    .into_iter()
                    .map(|source| (source.identifier.clone(), source))
                    .collect();
                true
            }
            EVENT_CONTROL_STATE => {
                let Ok(event) = serde_json::from_str::<ControlState>(message) else {
                    return false;
                };
                // Each event is a complete snapshot.
                self.general_issue = event.error_code;
                self.issues = event
                    .bindings
                    .into_iter()
                    .filter_map(|binding| Some((binding.id, binding.error_code?)))
                    .collect();
                true
            }
            EVENT_CONTROL_ACTIVITY => {
                let Ok(event) = serde_json::from_str::<Activity>(message) else {
                    return false;
                };
                let (Some(id), Some(waiting)) = (event.binding_id, event.pickup_wait_count) else {
                    return false;
                };
                if waiting == 0 {
                    return self.pickups.remove(&id).is_some();
                }
                let (Some(controller), Some(target)) = (event.controller_norm, event.target_norm)
                else {
                    return false;
                };
                let pickup = Pickup {
                    controller,
                    target,
                    seen: now,
                };
                self.pickups.insert(id, pickup);
                true
            }
            _ => false,
        }
    }

    /// Drops pickup hints of controllers that stopped moving. Returns whether
    /// the list changed.
    pub fn expire(&mut self, now: Instant) -> bool {
        let count = self.pickups.len();
        self.pickups
            .retain(|_, pickup| now.saturating_duration_since(pickup.seen) < PICKUP_HINT_TTL);
        self.pickups.len() != count
    }

    /// When to call [`Monitor::expire`] next.
    pub fn next_expiry(&self) -> Option<Instant> {
        let seen = self.pickups.values().map(|pickup| pickup.seen).min()?;
        Some(seen + PICKUP_HINT_TTL)
    }

    /// Forgets everything about the current mappings. Call it when another
    /// preset is loaded. Device states are kept.
    pub fn reset(&mut self) {
        self.issues.clear();
        self.general_issue = None;
        self.pickups.clear();
    }
}

impl Pickup {
    /// `plain` is the plug-in's text for the value that the parameter has.
    fn hint(&self, settings: Continuous, plain: Option<&str>) -> String {
        // The control cannot leave its range. The engine lets it take over at the
        // end that is nearest to a value outside.
        let goal = self.target.max(settings.min).min(settings.max);
        let plain = plain.map(str::trim).filter(|plain| !plain.is_empty());
        let target = match plain.filter(|_| goal == self.target) {
            Some(plain) => plain.to_owned(),
            None => format!("{:.0}%", (goal.clamp(0.0, 1.0) * 100.0).round()),
        };
        // `controller` is what the control would set. An inverted one has to be
        // turned the other way for that.
        let direction = if (self.controller > goal) != settings.invert {
            "down"
        } else {
            "up"
        };
        format!("{PICKUP}{direction} toward {target}.")
    }
}
/// How a [`Row::pickup_hint`] starts.
const PICKUP: &str = "Waiting for pickup. Turn the control ";

/// Applies a bypass or mute that was switched by a MIDI control to the graph,
/// so the UI matches the engine. Returns whether anything changed.
pub fn apply_runtime_control(graph: &mut Graph, kind: u32, message: &str) -> bool {
    if kind != EVENT_RUNTIME_CONTROL {
        return false;
    }
    let Ok(event) = serde_json::from_str::<Value>(message) else {
        return false;
    };
    let updates = match event.get("updates").and_then(Value::as_array) {
        Some(updates) => updates.as_slice(),
        None => std::slice::from_ref(&event),
    };
    let mut changed = false;
    for update in updates {
        let text = |key: &str| update.get(key).and_then(Value::as_str);
        let (Some(node), Some(action), Some(value)) = (
            text("node_id").and_then(|id| graph.node_mut(id)),
            text("action").and_then(Action::parse),
            update.get("value").and_then(Value::as_bool),
        ) else {
            continue;
        };
        let state = match action {
            Action::Bypass => &mut node.bypassed,
            Action::Mute => &mut node.muted,
        };
        changed |= *state != value;
        *state = value;
    }
    changed
}

// --------------------------------------------------------------------- Lists

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Active,
    Disabled,
    /// The MIDI device is not connected. The mapping resumes when it returns.
    DeviceOffline,
    /// See [`Row::problems`].
    Problem,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Active => "Active",
            Status::Disabled => "Disabled",
            Status::DeviceOffline => "Device offline",
            Status::Problem => "Not working",
        }
    }
}

/// One mapping, ready to be shown.
#[derive(Clone, Debug)]
pub struct Row {
    pub key: Key,
    /// The mapping's settings, or `None` if it is damaged and can only be
    /// removed.
    pub binding: Option<Binding>,
    /// Plug-in name. Rows of the same plug-in can be grouped by it.
    pub node: String,
    /// Parameter name, "Bypass" or "Mute".
    pub target: String,
    /// For example "nanoKONTROL2, CC 74, channel 1".
    pub source: String,
    pub status: Status,
    pub problems: Vec<Problem>,
    /// The device is also routed to the plug-in, which may react to the same
    /// messages by itself.
    pub also_routed: bool,
    /// Which way to turn the control before it takes over.
    pub pickup_hint: Option<String>,
    /// What the range 0 to 1 means for the plug-in, for example
    /// "-60 dB to 12 dB".
    pub plain_range: Option<String>,
}

impl Row {
    /// For example "Gain on Amp".
    pub fn title(&self) -> String {
        if self.binding.is_some() {
            format!("{} on {}", self.target, self.node)
        } else {
            "Damaged mapping".into()
        }
    }

    /// The [`Row::pickup_hint`] in as few words as a row has room for, for
    /// example "turn down to -6 dB".
    pub fn pickup_in_short(&self) -> Option<String> {
        let way = self.pickup_hint.as_deref()?.strip_prefix(PICKUP)?;
        let way = way.strip_suffix('.').unwrap_or(way);
        Some(format!("turn {}", way.replacen(" toward ", " to ", 1)))
    }

    /// The whole row as one sentence for assistive technology.
    pub fn accessible_label(&self) -> String {
        let mut label = self.title();
        if self.binding.is_some() {
            label = format!("{label}, controlled by {}", self.source);
        }
        label = format!("{label}. {}.", self.status.label());
        for problem in &self.problems {
            label = format!("{label} {}", problem.text);
        }
        label
    }

    /// Whether the row matches a search by plug-in, target or device.
    pub fn matches(&self, search: &str) -> bool {
        let text = format!("{} {} {}", self.node, self.target, self.source).to_lowercase();
        // Damaged rows have nothing to search for and must stay reachable.
        self.binding.is_none() || text.contains(&search.trim().to_lowercase())
    }
}

/// The mapping list, in preset order.
pub fn rows(
    graph: &Graph,
    params: &Params,
    inputs: &[MidiInputDescriptor],
    monitor: &Monitor,
) -> Vec<Row> {
    let stored = graph.metadata(FIELD).unwrap_or(&Value::Null);
    let issues = validate(stored, &policy_graph(graph));
    let options: HashSet<Target> = targets(graph, params)
        .into_iter()
        .map(|option| option.target)
        .collect();

    let row = |(index, record): (usize, &Value)| {
        let mut problems = Vec::new();
        for issue in issues.iter().filter(|issue| issue.index == Some(index)) {
            push_problem(&mut problems, Problem::new(issue.code, &issue.message));
        }
        if index >= MAX_BINDINGS {
            push_problem(&mut problems, Problem::new(codes::LIMIT_REACHED, ""));
        }
        let key = Key {
            index,
            id: record_id(record).to_owned(),
        };
        let Some(binding) = Binding::read(record) else {
            return Row {
                key,
                binding: None,
                node: String::new(),
                target: String::new(),
                source: String::new(),
                status: Status::Problem,
                problems,
                also_routed: false,
                pickup_hint: None,
                plain_range: None,
            };
        };

        let node_id = binding.target.node_id();
        // Until its parameters arrive, a plug-in's mappings are not judged.
        let is_loaded = graph.node(node_id).is_some() && params.contains_key(node_id);
        if is_loaded && !options.contains(&binding.target) {
            let text = why_not(graph, params, &binding.target);
            let code = codes::PARAM_NOT_ELIGIBLE.into();
            push_problem(&mut problems, Problem { code, text });
        }
        // The engine gives no more than the code.
        if let Some(code) = monitor.issues.get(&binding.id) {
            push_problem(&mut problems, Problem::new(code, ""));
        }
        let device = monitor.devices.get(&binding.device_identifier);
        if let Some(problem) = device.and_then(SourceState::problem) {
            push_problem(&mut problems, problem);
        }
        let is_offline = is_offline(&binding.device_identifier, inputs, monitor);
        let status = if !problems.is_empty() {
            Status::Problem
        } else if is_offline {
            Status::DeviceOffline
        } else if binding.enabled {
            Status::Active
        } else {
            Status::Disabled
        };

        let param = match &binding.target {
            Target::Param { node, id } => params
                .get(node)
                .and_then(|params| params.iter().find(|param| param.id == *id)),
            Target::Action { .. } => None,
        };
        let settings = match binding.transform {
            Transform::Continuous(settings) => Some(settings),
            Transform::Discrete(_) => None,
        };
        let waits = settings.filter(|settings| {
            binding.enabled && settings.pickup && settings.mode == Mode::Absolute
        });
        let pickup = waits.zip(monitor.pickups.get(&binding.id));
        let plain = |text: &Option<String>| {
            let text = text.as_deref().map(str::trim).unwrap_or_default();
            (!text.is_empty()).then(|| text.to_owned())
        };
        let (node, target) = binding.target.names(graph, params);
        Row {
            key,
            node,
            target,
            source: binding.source(),
            status,
            problems,
            also_routed: is_routed(graph, &binding.device_identifier, node_id),
            pickup_hint: pickup.map(|(settings, pickup)| {
                let plain = param.map(|param| param.current_value_plain.as_str());
                pickup.hint(settings, plain)
            }),
            plain_range: param.and_then(|param| {
                let (min, max) = (plain(&param.plain_minimum)?, plain(&param.plain_maximum)?);
                Some(format!("{min} to {max}"))
            }),
            binding: Some(binding),
        }
    };
    records(graph).iter().enumerate().map(row).collect()
}

/// Whether a MIDI device is not there, so that its mappings wait for it.
fn is_offline(identifier: &str, inputs: &[MidiInputDescriptor], monitor: &Monitor) -> bool {
    let mut inputs = inputs.iter();
    let device = monitor.devices.get(identifier);
    !inputs.any(|input| input.available && input.identifier == identifier)
        || device.is_some_and(SourceState::is_offline)
}

/// Whether nothing turns this parameter now, although it is mapped: no device of
/// its mappings is there. It reads the records as they are, for a card asks with
/// every frame.
pub fn is_waiting(
    graph: &Graph,
    inputs: &[MidiInputDescriptor],
    monitor: &Monitor,
    node: &str,
    param: u32,
) -> bool {
    let its_own = |record: &&Value| {
        let target = &record["target"];
        record.get("enabled").is_none_or(|on| *on == true)
            && target["type"] == "node_param"
            && target["node_id"] == node
            && target["param_id"] == param
    };
    let mut own = records(graph).iter().filter(its_own).peekable();
    own.peek().is_some()
        && own.all(|record| {
            let device = record["source"]["device_identifier"].as_str();
            is_offline(device.unwrap_or_default(), inputs, monitor)
        })
}

/// Whether MIDI from a device reaches a node through the graph's cables.
fn is_routed(graph: &Graph, identifier: &str, target: &str) -> bool {
    let sources = graph.nodes.iter().filter(|node| {
        node.midi_binding
            .as_ref()
            .is_some_and(|binding| binding.identifier == identifier)
    });
    let mut pending: Vec<&str> = sources.map(|node| node.id.as_str()).collect();
    let mut visited = HashSet::new();
    while let Some(node) = pending.pop() {
        if !visited.insert(node) {
            continue;
        }
        for cable in &graph.connections {
            if cable.midi && cable.source == node {
                if cable.target == target {
                    return true;
                }
                pending.push(&cable.target);
            }
        }
    }
    false
}

const USED_BY_CABLE: &str = "MIDI cable";
const USED_BY_MAPPING: &str = "mapping";

/// A MIDI device that is connected or used by this preset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub identifier: String,
    pub name: String,
    /// For example "connected", "available" or "missing".
    pub status: String,
    pub problem: Option<Problem>,
    /// Why PatchTray uses the device, for example "MIDI cable". May be empty.
    pub used_by: Vec<&'static str>,
}

/// Every MIDI device to show next to the mappings.
pub fn devices(graph: &Graph, inputs: &[MidiInputDescriptor], monitor: &Monitor) -> Vec<Device> {
    let mut devices: Vec<Device> = Vec::new();
    let mut add = |identifier: &str, name: &str, fallback: &str, used_by: Option<&'static str>| {
        let position = devices.iter().position(|d| d.identifier == identifier);
        let position = position.unwrap_or_else(|| {
            let live = monitor.devices.get(identifier);
            let reasons = live.map_or(&[][..], |live| live.reference_reasons.as_slice());
            devices.push(Device {
                identifier: identifier.into(),
                name: if name.trim().is_empty() {
                    "Unnamed device".into()
                } else {
                    name.into()
                },
                status: match live.map(|live| live.state.as_str()) {
                    Some("unresolved") => "missing".into(),
                    Some(state) => state.into(),
                    None => fallback.into(),
                },
                problem: live.and_then(SourceState::problem),
                used_by: reasons
                    .iter()
                    .filter_map(|reason| match reason.as_str() {
                        "graph_route" => Some(USED_BY_CABLE),
                        "enabled_binding" => Some(USED_BY_MAPPING),
                        "active_learn" => Some("MIDI learn"),
                        _ => None,
                    })
                    .collect(),
            });
            devices.len() - 1
        });
        let reasons = &mut devices[position].used_by;
        if let Some(reason) = used_by.filter(|reason| !reasons.contains(reason)) {
            reasons.push(reason);
        }
    };
    for input in inputs {
        let status = if input.available {
            "available"
        } else {
            "closed"
        };
        add(&input.identifier, &input.name, status, None);
    }
    for binding in graph.nodes.iter().filter_map(|n| n.midi_binding.as_ref()) {
        if !binding.identifier.is_empty() {
            let used_by = Some(USED_BY_CABLE);
            add(&binding.identifier, &binding.name, "missing", used_by);
        }
    }
    for binding in records(graph).iter().filter_map(Binding::read) {
        let used_by = binding.enabled.then_some(USED_BY_MAPPING);
        let (identifier, name) = (&binding.device_identifier, &binding.device_name);
        add(identifier, name, "missing", used_by);
    }
    devices
}

impl SourceState {
    fn is_offline(&self) -> bool {
        matches!(
            self.state.as_str(),
            "unresolved" | "missing" | "disconnected" | "reconnecting"
        )
    }

    fn problem(&self) -> Option<Problem> {
        // A missing device also has an error code, but it is only offline.
        if self.is_offline() {
            return None;
        }
        let code = self.error_code.as_deref().filter(|code| !code.is_empty());
        if code.is_none() && self.state != "error" {
            return None;
        }
        let code = code.unwrap_or("MIDI-02");
        Some(Problem {
            code: code.into(),
            text: format!(
                "The MIDI device could not be opened. Another app may be using it ({code})."
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CC: MessageKind = MessageKind::Cc;

    fn graph_with(bindings: Value) -> Graph {
        let binding = |channel| json!({ "mode": "mono", "channels": [channel] });
        Graph::from_json(&json!({
            "schema_version": 4,
            "nodes": [
                { "id": "in", "type": "input", "x": 0, "y": 0, "num_inputs": 0, "num_outputs": 1,
                  "device_binding": binding(0) },
                { "id": "amp", "type": "plugin", "pluginLabel": "Amp", "path": "C:/amp.vst3",
                  "x": 300, "y": 0, "num_inputs": 2, "num_outputs": 2, "state": "c3RhdGU=" },
                { "id": "verb", "type": "plugin", "pluginLabel": "Verb", "path": "C:/verb.vst3",
                  "x": 600, "y": 0, "num_inputs": 2, "num_outputs": 2,
                  "paramPages": [[9, -1, -1, -1, -1, -1]] },
                { "id": "keys", "type": "midi_input", "x": 0, "y": 300,
                  "midi_binding": { "identifier": "dev-1", "name": "Keys", "protocol": "midi1" } },
            ],
            "connections": [{ "kind": "midi", "source": "keys", "target": "amp" }],
            "midi_control_bindings": bindings,
        }))
        .expect("valid graph")
    }

    fn param(id: u32, title: &str, step_count: i32) -> Param {
        Param {
            id,
            title: title.into(),
            step_count,
            flags: 1,
            widget_type: "Knob".into(),
            // As the engine marks up to 30 of them, unless the name speaks against it.
            is_curated: true,
            ..Param::default()
        }
    }

    fn params() -> Params {
        let amp = vec![
            param(1, "Gain", 0),
            param(2, "Channel", 3),
            param(3, "Tone", 0),
        ];
        let verb = vec![param(8, "Size", 0), param(9, "Mix", 0)];
        Params::from([("amp".into(), amp), ("verb".into(), verb)])
    }

    fn input(identifier: &str, name: &str) -> MidiInputDescriptor {
        MidiInputDescriptor {
            identifier: identifier.into(),
            name: name.into(),
            protocol: "midi1".into(),
            available: true,
        }
    }

    fn record(id: &str, number: u8, channel: Option<u8>, target: Target) -> Value {
        let continuous = matches!(target, Target::Param { .. });
        Binding {
            id: id.into(),
            enabled: true,
            device_identifier: "dev-1".into(),
            device_name: "Keys".into(),
            channel,
            message: Message {
                kind: CC,
                number: Some(number),
            },
            transform: Transform::default_for(continuous),
            target,
        }
        .to_json()
    }

    fn row(graph: &Graph, index: usize) -> Row {
        rows(
            graph,
            &params(),
            &[input("dev-1", "Keys")],
            &Monitor::default(),
        )
        .swap_remove(index)
    }

    fn apply(graph: &Graph, change: &Change) -> Graph {
        let mut next = graph.clone();
        change.apply(&mut next).expect("change applies");
        next
    }

    fn edited(graph: &Graph, index: usize, change: Edit) -> Result<Graph, String> {
        let key = row(graph, index).key;
        edit(graph, &params(), &key, change).map(|change| apply(graph, &change))
    }

    fn session(learn: &mut Learn, token: u64, state: &str) -> Reaction {
        let message = json!({ "token": token, "state": state }).to_string();
        learn.event(EVENT_LEARN_SESSION, &message)
    }

    fn candidate(learn: &mut Learn, token: u64, message: Value, settled: bool) -> Reaction {
        let event = json!({
            "token": token, "device_identifier": "dev-2", "device_name": "Faders",
            "protocol": "midi1", "channel": 2, "message": message, "settled": settled,
        });
        learn.event(EVENT_LEARN_CANDIDATE, &event.to_string())
    }

    /// Learns up to the point where a control has been found.
    fn found(graph: &Graph, target: Target, message: Value) -> Learn {
        let mut learn = Learn::default();
        let command = learn.start(target, graph, &params()).expect("starts");
        assert_eq!(command, Command::Start { sources: None });
        assert_eq!(
            session(&mut learn, 1, "capturing_source"),
            Reaction::Changed
        );
        assert_eq!(candidate(&mut learn, 1, message, true), Reaction::Changed);
        assert_eq!(learn.phase(), Phase::Confirming);
        learn
    }

    #[test]
    fn learning_a_parameter_creates_a_mapping_the_policy_accepts() {
        let graph = graph_with(json!([]));
        let mut learn = Learn::default();
        let _ = learn.start(Target::param("amp", 1), &graph, &params());
        assert_eq!(
            learn.instruction(),
            "Move a MIDI control to use for Gain on Amp."
        );
        let _ = session(&mut learn, 1, "capturing_source");
        let _ = candidate(&mut learn, 1, json!({ "kind": "cc", "number": 7 }), false);
        assert_eq!(learn.phase(), Phase::Listening);
        assert!(learn.accept(&graph, &params()).is_err());
        let _ = candidate(&mut learn, 1, json!({ "kind": "cc", "number": 7 }), true);
        assert_eq!(learn.candidate().unwrap(), "Faders, CC 7, channel 2");

        let change = learn.accept(&graph, &params()).unwrap();
        assert_eq!(change.question(), None);
        assert!(learn.allows(&change));
        let next = apply(&graph, &change);
        assert_eq!(learn.applied(&change), Some(Command::Cancel { token: 1 }));
        assert_eq!(learn.announcement(), "Mapping learned for Gain on Amp.");
        assert!(!learn.is_active());

        let document = next.to_json();
        let bindings = midi_control::bindings_from_graph(&document);
        let result = midi_control::validate_and_compile(&bindings, &document).result;
        assert_eq!((result.applied_count, result.issues.len()), (1, 0));
        let row = row(&next, 0);
        assert_eq!(change.focus(), Some(row.binding.unwrap().id.as_str()));
    }

    #[test]
    fn actions_and_stepped_parameters_get_a_toggle() {
        let graph = graph_with(json!([]));
        let note = json!({ "kind": "note", "number": 60 });
        for target in [
            Target::bypass("amp"),
            Target::mute("verb"),
            Target::param("amp", 2),
        ] {
            let mut learn = found(&graph, target.clone(), note.clone());
            let next = apply(&graph, &learn.accept(&graph, &params()).unwrap());
            let binding = row(&next, 0).binding.unwrap();
            assert_eq!(binding.target, target);
            assert_eq!(binding.transform, Transform::Discrete(Behavior::Toggle));
        }
    }

    #[test]
    fn an_unsuitable_control_keeps_the_session_open_for_a_retry() {
        let graph = graph_with(json!([]));
        let note = json!({ "kind": "note", "number": 60 });
        let mut learn = found(&graph, Target::param("amp", 1), note);
        assert!(learn.accept(&graph, &params()).is_err());
        assert!(learn.error().unwrap().contains("note messages"));
        assert_eq!(learn.phase(), Phase::Confirming);

        assert_eq!(learn.retry(), Some(Command::Retry { token: 1 }));
        assert_eq!((learn.error(), learn.candidate()), (None, None));
        let _ = session(&mut learn, 1, "capturing_source");
        let _ = candidate(&mut learn, 1, json!({ "kind": "pitch_bend" }), true);
        assert!(learn.accept(&graph, &params()).is_ok());
    }

    #[test]
    fn only_mappable_targets_can_be_learned() {
        let graph = graph_with(json!([]));
        let mut learn = Learn::default();
        // Size is not on the only parameter page that Verb has.
        for target in [
            Target::param("verb", 8),
            Target::param("amp", 99),
            Target::bypass("in"),
            Target::bypass("gone"),
        ] {
            assert!(learn.start(target, &graph, &params()).is_err());
            assert!(!learn.is_active());
        }
        let loading = learn.start(Target::param("amp", 1), &graph, &Params::new());
        assert!(loading.unwrap_err().contains("still loading"));
    }

    #[test]
    fn conflicts_on_both_sides_are_listed_and_replaced_together() {
        let mut by_source = record("a", 7, None, Target::param("amp", 3));
        by_source["source"]["device_identifier"] = json!("dev-2");
        let graph = graph_with(json!([
            by_source,
            record("b", 20, Some(1), Target::bypass("amp")),
            record("c", 21, Some(1), Target::mute("amp")),
        ]));
        let message = json!({ "kind": "cc", "number": 7 });
        let mut learn = found(&graph, Target::bypass("amp"), message);
        let change = learn.accept(&graph, &params()).unwrap();
        let question = change.question().unwrap();
        assert!(question.contains("2 existing mappings"));
        assert!(question.contains("Tone on Amp") && question.contains("same control"));
        assert!(question.contains("Bypass on Amp") && question.contains("same target"));

        let next = apply(&graph, &change);
        let ids: Vec<&str> = records(&next).iter().map(record_id).collect();
        assert_eq!(ids, ["c", change.focus().unwrap()]);
    }

    #[test]
    fn a_change_does_not_outlive_its_session_or_list() {
        let graph = graph_with(json!([]));
        let message = json!({ "kind": "cc", "number": 7 });
        let mut learn = found(&graph, Target::param("amp", 1), message.clone());
        let change = learn.accept(&graph, &params()).unwrap();
        assert_eq!(learn.cancel(), Some(Command::Cancel { token: 1 }));
        assert!(!learn.allows(&change));
        assert_eq!(learn.applied(&change), None);

        let mut learn = found(&graph, Target::param("amp", 1), message.clone());
        let change = learn.accept(&graph, &params()).unwrap();
        let _ = learn.retry();
        let _ = candidate(&mut learn, 1, message, true);
        assert!(!learn.allows(&change));

        let mut other = graph_with(json!([record("x", 1, None, Target::mute("amp"))]));
        let before = other.clone();
        assert!(change.apply(&mut other).is_err());
        assert_eq!(other, before);
    }

    #[test]
    fn relearning_keeps_the_identity_position_and_settings() {
        let mut first = record("a", 7, Some(1), Target::param("amp", 1));
        first["enabled"] = json!(false);
        first["transform"]["mode"] = json!("relative_binary_offset");
        first["transform"]["max"] = json!(0.5);
        let graph = graph_with(json!([first, record("b", 8, Some(1), Target::mute("amp"))]));
        let mut learn = Learn::default();
        let key = row(&graph, 0).key;
        let _ = learn.relearn(&graph, &params(), &key).unwrap();
        let _ = session(&mut learn, 1, "capturing_source");
        let _ = candidate(&mut learn, 1, json!({ "kind": "pitch_bend" }), true);
        let change = learn.accept(&graph, &params()).unwrap();
        assert_eq!(change.question(), None);
        assert!(change.announcement().contains("mode is now absolute"));

        let binding = row(&apply(&graph, &change), 0).binding.unwrap();
        assert_eq!((binding.id.as_str(), binding.enabled), ("a", false));
        assert_eq!(binding.device_identifier, "dev-2");
        let Transform::Continuous(settings) = binding.transform else {
            panic!("expected continuous settings");
        };
        assert_eq!((settings.mode, settings.max), (Mode::Absolute, 0.5));
    }

    #[test]
    fn a_mapping_whose_plugin_is_gone_can_still_be_edited() {
        let graph = graph_with(json!([record("a", 7, None, Target::param("gone", 1))]));
        let gone = row(&graph, 0);
        assert_eq!(gone.status, Status::Problem);
        assert_eq!(gone.problems[0].code, codes::UNKNOWN_NODE);
        let next = edited(&graph, 0, Edit::Enabled(false)).unwrap();
        assert!(!row(&next, 0).binding.unwrap().enabled);
        let next = edited(&graph, 0, Edit::Target(Target::param("amp", 1))).unwrap();
        assert_eq!(row(&next, 0).status, Status::Active);
    }

    #[test]
    fn events_of_an_earlier_session_do_not_end_the_current_one() {
        let graph = graph_with(json!([]));
        let mut learn = Learn::default();
        // Cancelled before the engine reported a token, then started again.
        let _ = learn.start(Target::param("amp", 1), &graph, &params());
        assert_eq!(learn.cancel(), None);
        let _ = learn.start(Target::param("amp", 3), &graph, &params());
        let _ = session(&mut learn, 1, "capturing_source");
        assert_eq!(session(&mut learn, 1, "cancelled"), Reaction::Changed);
        assert_eq!(learn.phase(), Phase::Listening);
        let _ = session(&mut learn, 2, "capturing_source");
        assert_eq!(
            candidate(&mut learn, 1, json!({ "kind": "pitch_bend" }), true),
            Reaction::Ignored
        );
        let _ = candidate(&mut learn, 2, json!({ "kind": "pitch_bend" }), true);
        assert_eq!(learn.phase(), Phase::Confirming);

        // Replaced while its token was known.
        let _ = learn.start(Target::param("amp", 1), &graph, &params());
        assert_eq!(session(&mut learn, 2, "cancelled"), Reaction::Ignored);
        let _ = session(&mut learn, 3, "capturing_source");
        assert_eq!(learn.cancel(), Some(Command::Cancel { token: 3 }));
    }

    #[test]
    fn a_session_nobody_waits_for_is_cancelled() {
        let graph = graph_with(json!([]));
        let mut learn = Learn::default();
        let _ = learn.start(Target::param("amp", 1), &graph, &params());
        assert_eq!(learn.cancel(), None);
        assert_eq!(
            session(&mut learn, 5, "capturing_source"),
            Reaction::Send(Command::Cancel { token: 5 })
        );
        assert_eq!(session(&mut learn, 5, "cancelled"), Reaction::Ignored);
    }

    #[test]
    fn a_timeout_ends_the_session_and_is_announced() {
        let graph = graph_with(json!([]));
        let message = json!({ "kind": "cc", "number": 7 });
        let mut learn = found(&graph, Target::param("amp", 1), message);
        assert_eq!(session(&mut learn, 1, "expired"), Reaction::Changed);
        // The reason stays, and nothing can be accepted any more.
        assert_eq!((learn.phase(), learn.candidate()), (Phase::Failed, None));
        assert!(learn.error().unwrap().contains("timed out"));
        assert!(learn.accept(&graph, &params()).is_err());
        assert!(learn.announcement().contains("timed out"));
        assert_eq!(session(&mut learn, 1, "cancelled"), Reaction::Ignored);
        for message in ["", "[]", r#"{"token":"1","state":"expired"}"#] {
            assert_eq!(learn.event(EVENT_LEARN_SESSION, message), Reaction::Ignored);
        }
    }

    #[test]
    fn a_failed_start_can_be_retried() {
        let graph = graph_with(json!([]));
        let mut learn = Learn::default();
        let command = learn.start(Target::param("amp", 1), &graph, &params());
        learn.command_failed(&command.unwrap(), "engine command queue is full");
        assert_eq!(learn.phase(), Phase::Failed);
        assert!(learn.error().unwrap().contains("queue is full"));
        assert!(learn.sources(&graph, &[input("dev-1", "Keys")]).is_empty());
        assert_eq!(learn.retry(), Some(Command::Start { sources: None }));
        let _ = session(&mut learn, 1, "capturing_source");
        assert_eq!((learn.phase(), learn.error()), (Phase::Listening, None));
    }

    #[test]
    fn too_many_devices_ask_for_a_selection_within_the_limit() {
        let graph = graph_with(json!([]));
        let mut inputs: Vec<_> = (0..40)
            .map(|index| input(&format!("extra-{index}"), "Extra"))
            .collect();
        inputs.push(input("dev-1", "Keys"));
        let mut learn = Learn::default();
        let _ = learn.start(Target::param("amp", 1), &graph, &params());
        let error = json!({ "token": 1, "state": "error", "error_code": codes::LIMIT_REACHED });
        let _ = learn.event(EVENT_LEARN_SESSION, &error.to_string());

        let options = learn.sources(&graph, &inputs);
        let selected = options.iter().filter(|option| option.selected).count();
        assert_eq!(selected, MAX_CONTROL_SOURCES);
        // The device behind the MIDI cable is always included.
        assert!(options[40].in_use && options[40].selected);
        assert!(!options[39].available);

        learn.toggle_source(&graph, &inputs, "extra-39");
        assert!(!learn.sources(&graph, &inputs)[39].selected);
        learn.toggle_source(&graph, &inputs, "extra-0");
        learn.toggle_source(&graph, &inputs, "extra-39");
        let Some(Command::Start {
            sources: Some(sources),
        }) = learn.start_selected(&graph, &inputs)
        else {
            panic!("expected a start with devices");
        };
        assert_eq!(sources.len(), MAX_CONTROL_SOURCES);
        assert!(sources.contains(&"extra-39".into()) && !sources.contains(&"extra-0".into()));
    }

    #[test]
    fn settings_are_edited_within_what_the_control_supports() {
        let mut bend = record("b", 0, None, Target::param("amp", 3));
        bend["match"]["message"] = json!({ "kind": "pitch_bend" });
        let mut program = record("c", 5, Some(3), Target::bypass("amp"));
        program["match"]["message"]["kind"] = json!("program_change");
        let mut graph = graph_with(json!([
            record("a", 7, Some(1), Target::param("amp", 1)),
            bend,
            program
        ]));
        for change in [
            Edit::Mode(Mode::RelativeTwosComplement),
            Edit::Pickup(false),
            Edit::Invert(true),
            Edit::Range {
                min: 0.25,
                max: 0.75,
            },
            Edit::Sensitivity(2.0),
            Edit::Channel(None),
        ] {
            graph = edited(&graph, 0, change).unwrap();
        }
        let binding = row(&graph, 0).binding.unwrap();
        assert_eq!(binding.channel, None);
        assert_eq!(
            binding.transform,
            Transform::Continuous(Continuous {
                mode: Mode::RelativeTwosComplement,
                pickup: false,
                invert: true,
                min: 0.25,
                max: 0.75,
                sensitivity: 2.0,
            })
        );
        let range = |min, max| Edit::Range { min, max };
        for (index, change) in [
            (0, range(0.5, 0.5)),
            (0, range(-0.1, 0.5)),
            (0, range(0.0, f64::NAN)),
            (0, Edit::Sensitivity(0.0)),
            (0, Edit::Channel(Some(17))),
            (0, Edit::Behavior(Behavior::Toggle)),
            (1, Edit::Mode(Mode::RelativeBinaryOffset)),
            (1, Edit::Target(Target::mute("amp"))),
            (2, Edit::Behavior(Behavior::Momentary)),
            (2, Edit::Pickup(true)),
        ] {
            assert!(edited(&graph, index, change).is_err());
        }
    }

    #[test]
    fn widening_a_channel_asks_before_replacing_an_overlap() {
        let graph = graph_with(json!([
            record("a", 7, Some(1), Target::param("amp", 1)),
            record("b", 7, Some(2), Target::param("amp", 3)),
        ]));
        let key = row(&graph, 1).key;
        let change = edit(&graph, &params(), &key, Edit::Channel(None)).unwrap();
        assert!(change.question().unwrap().contains("Gain on Amp"));
        let next = apply(&graph, &change);
        assert_eq!(records(&next).len(), 1);
        assert_eq!(record_id(&records(&next)[0]), "b");
    }

    #[test]
    fn an_edit_cannot_exceed_the_device_limit_that_stops_every_mapping() {
        // The graph's MIDI cable already uses one device.
        let bindings: Vec<Value> = (0..MAX_CONTROL_SOURCES as u8)
            .map(|index| {
                let mut value = record("", index, None, Target::param("amp", 100));
                value["id"] = json!(format!("id-{index}"));
                value["target"]["param_id"] = json!(100 + index);
                value["source"]["device_identifier"] = json!(format!("other-{index}"));
                value["enabled"] = json!(index != 0);
                value
            })
            .collect();
        let graph = graph_with(Value::Array(bindings));
        assert!(general_problems(&graph, &Monitor::default()).is_empty());
        let error = edited(&graph, 0, Edit::Enabled(true)).unwrap_err();
        assert!(error.contains("32 MIDI devices"));
    }

    #[test]
    fn learning_beyond_the_mapping_limit_is_refused() {
        let bindings: Vec<Value> = (0..MAX_BINDINGS as u32)
            .map(|index| {
                let target = Target::param("verb", 100 + index);
                record(&format!("id-{index}"), index as u8, Some(1), target)
            })
            .collect();
        let graph = graph_with(Value::Array(bindings));
        let message = json!({ "kind": "cc", "number": 7 });
        let mut learn = found(&graph, Target::param("amp", 1), message);
        let error = learn.accept(&graph, &params()).unwrap_err();
        assert!(error.contains("limit of 128 mappings"));
    }

    #[test]
    fn damaged_records_are_kept_until_removed() {
        let damaged = json!({ "id": "x", "future": true });
        let graph = graph_with(json!([
            damaged,
            record("a", 7, None, Target::mute("amp")),
            5
        ]));
        let next = edited(&graph, 1, Edit::Enabled(false)).unwrap();
        assert_eq!(records(&next)[0], damaged);
        let first = row(&next, 0);
        assert!(first.binding.is_none() && first.matches("no such text"));
        assert_eq!(first.problems[0].code, codes::INVALID_RECORD);
        assert!(edited(&next, 0, Edit::Enabled(false)).is_err());

        let next = apply(&next, &remove(&next, &params(), &first.key).unwrap());
        assert_eq!(record_id(&records(&next)[0]), "a");
        // The rows moved up, so the old key no longer names a record.
        assert!(remove(&next, &params(), &first.key).is_err());
    }

    #[test]
    fn a_damaged_list_is_reported_and_cleared() {
        let graph = graph_with(json!({}));
        let monitor = Monitor::default();
        assert_eq!(
            general_problems(&graph, &monitor)[0].code,
            codes::INVALID_ROOT
        );
        assert!(rows(&graph, &params(), &[], &monitor).is_empty());
        let change = clear(&graph);
        assert!(change.question().is_some());
        let next = apply(&graph, &change);
        assert!(general_problems(&next, &monitor).is_empty());
    }

    #[test]
    fn removing_asks_first_and_mappings_can_be_found_and_copied() {
        let graph = graph_with(json!([
            record("a", 7, None, Target::param("amp", 1)),
            record("b", 8, None, Target::param("amp", 3)),
        ]));
        let b = key(&graph, "b").unwrap();
        assert_eq!(position(&graph, &b), Some(1));
        assert_eq!(target_of(&graph, "b"), Some(Target::param("amp", 3)));
        let change = remove(&graph, &params(), &key(&graph, "a").unwrap()).unwrap();
        let question = "Remove the mapping for Gain on Amp?";
        assert_eq!(
            (change.question(), change.verb()),
            (Some(question), "Remove")
        );
        let next = apply(&graph, &change);
        assert_eq!((position(&next, &b), key(&next, "a")), (Some(0), None));
        let mut other = graph.clone();
        copy(&next, &mut other);
        assert_eq!(other.metadata(FIELD), next.metadata(FIELD));
    }

    #[test]
    fn keys_follow_a_row_that_moved() {
        let graph = graph_with(json!([
            record("a", 7, None, Target::param("amp", 1)),
            record("b", 8, None, Target::param("amp", 3)),
        ]));
        let (a, b) = (row(&graph, 0).key, row(&graph, 1).key);
        let next = apply(&graph, &remove(&graph, &params(), &a).unwrap());
        let next = apply(&next, &remove(&next, &params(), &b).unwrap());
        assert!(records(&next).is_empty());
    }

    #[test]
    fn targets_follow_the_parameter_pages() {
        // The engine curates up to 30 parameters. The common ones of them come first.
        let mut catalog: Vec<Param> = (10..45)
            .map(|id| param(id, &format!("Other {id}"), 0))
            .collect();
        catalog.push(param(1, "Output Gain", 0));
        catalog.push(param(2, "MIDI CC 7", 0));
        catalog.push(param(3, "Drive", 0));
        let mut read_only = param(4, "Mix", 0);
        read_only.flags |= 1 << 1;
        catalog.push(read_only);
        for param in &mut catalog {
            param.is_curated = param.id != 2 && param.id < 37;
        }
        let params = Params::from([("amp".to_string(), catalog)]);
        let mappable = |graph: &Graph| -> Vec<u32> {
            let options = targets(graph, &params).into_iter();
            let ids = options.filter_map(|option| match option.target {
                Target::Param { id, .. } => Some(id),
                Target::Action { .. } => None,
            });
            ids.collect()
        };

        let mut graph = graph_with(json!([]));
        let automatic = mappable(&graph);
        // Five pages of six, one slot of which holds the read-only parameter.
        assert_eq!(automatic.len(), 29);
        assert!(automatic.contains(&1) && automatic.contains(&3) && !automatic.contains(&2));

        let pages = json!([[44, -1, -1, -1, -1, -1], null, [-1, -1, -1, -1, -1, -1]]);
        let node = graph.node_mut("amp").unwrap();
        node.set_metadata("paramPages", Some(pages));
        let customized = mappable(&graph);
        // The engine has not curated 44, but the page names it.
        assert!(customized.contains(&44) && !customized.contains(&3));
        assert_eq!(customized.len(), 19);
    }

    #[test]
    fn a_control_that_the_engine_refuses_is_not_offered() {
        let mut catalog = vec![param(1, "Gain", 0), param(2, "Bypass Fade", 0)];
        catalog[1].is_curated = false;
        let params = Params::from([("amp".to_string(), catalog)]);
        let fade = Target::param("amp", 2);
        let offered = |graph: &Graph| targets(graph, &params).iter().any(|o| o.target == fade);

        // The automatic page of the card shows both.
        let mut graph = graph_with(json!([record("a", 7, None, fade.clone())]));
        let shown = assigned_params(graph.node("amp").unwrap(), &params["amp"]);
        assert_eq!(shown, HashSet::from([1, 2]));
        assert!(!offered(&graph));
        let mut learn = Learn::default();
        let reason = learn.start(fade.clone(), &graph, &params).unwrap_err();
        assert!(reason.contains("“Bypass Fade”") && reason.contains("another slot"));
        // One that is mapped already says why it does not work, and only once.
        let mut monitor = Monitor::default();
        let refused = json!({ "bindings": [
            { "id": "a", "active": false, "error_code": codes::PARAM_NOT_ELIGIBLE },
        ]});
        let _ = monitor.event(EVENT_CONTROL_STATE, &refused.to_string(), Instant::now());
        let row = rows(&graph, &params, &[input("dev-1", "Keys")], &monitor).swap_remove(0);
        assert_eq!(row.status, Status::Problem);
        let problems: Vec<_> = row.problems.iter().map(|p| p.text.clone()).collect();
        assert_eq!(problems, [reason]);

        // The engine knows the pages that are saved. Moving a control does that.
        for (field, saved) in [
            ("paramPages", json!([[2, 1, -1, -1, -1, -1]])),
            ("paramGrid", json!([2, 1])),
        ] {
            let node = graph.node_mut("amp").unwrap();
            node.set_metadata("paramPages", None);
            node.set_metadata(field, Some(saved));
            assert!(offered(&graph), "{field}");
            assert!(Learn::default()
                .start(fade.clone(), &graph, &params)
                .is_ok());
        }
        // It does not read the old field beside the new one, and then only this page
        // is one that the user has made.
        let node = graph.node_mut("amp").unwrap();
        node.set_metadata("paramPages", Some(json!([])));
        assert!(named_params(graph.node("amp").unwrap()).is_empty());
    }

    #[test]
    fn the_pickup_hint_names_a_place_and_a_way_that_the_control_has() {
        let hint = |settings: Value, controller: f64, target: f64| {
            let mut record = record("a", 7, None, Target::param("amp", 1));
            for (key, value) in settings.as_object().unwrap() {
                record["transform"][key] = value.clone();
            }
            let graph = graph_with(json!([record]));
            let mut params = params();
            params.get_mut("amp").unwrap()[0].current_value_plain = "-6 dB".into();
            let mut monitor = Monitor::default();
            let waits = json!({ "binding_id": "a", "matched_count": 1, "pickup_wait_count": 1,
                "controller_norm": controller, "target_norm": target });
            assert!(monitor.event(EVENT_CONTROL_ACTIVITY, &waits.to_string(), Instant::now()));
            let row = rows(&graph, &params, &[], &monitor).swap_remove(0);
            row.pickup_in_short().unwrap()
        };
        assert_eq!(hint(json!({}), 0.9, 0.2), "turn down to -6 dB");
        assert_eq!(hint(json!({}), 0.1, 0.2), "turn up to -6 dB");
        // The engine reports what the control would set. Its own way is the other one.
        let inverted = json!({ "invert": true });
        assert_eq!(hint(inverted.clone(), 0.9, 0.2), "turn up to -6 dB");
        assert_eq!(hint(inverted, 0.1, 0.2), "turn down to -6 dB");
        // It cannot get to a value outside its range, only to the end of that.
        let range = json!({ "min": 0.25, "max": 0.5 });
        assert_eq!(hint(range.clone(), 0.3, 0.8), "turn up to 50%");
        assert_eq!(hint(range.clone(), 0.4, 0.1), "turn down to 25%");
        assert_eq!(hint(range, 0.3, 0.4), "turn up to -6 dB");
        let both = json!({ "min": 0.25, "max": 0.5, "invert": true });
        assert_eq!(hint(both, 0.3, 0.8), "turn down to 50%");
    }

    #[test]
    fn rows_describe_state_and_live_problems() {
        let graph = graph_with(json!([
            record("a", 7, None, Target::param("amp", 1)),
            record("b", 8, Some(4), Target::mute("verb")),
        ]));
        let inputs = [input("dev-1", "Keys")];
        let mut params = params();
        let gain = &mut params.get_mut("amp").unwrap()[0];
        gain.current_value_plain = "-6 dB".into();
        gain.plain_minimum = Some("-60 dB".into());
        gain.plain_maximum = Some("12 dB".into());
        let mut monitor = Monitor::default();
        let now = Instant::now();

        let list = rows(&graph, &params, &inputs, &monitor);
        assert_eq!(
            list[0].accessible_label(),
            "Gain on Amp, controlled by Keys, CC 7, any channel. Active."
        );
        assert_eq!(list[0].plain_range.as_deref(), Some("-60 dB to 12 dB"));
        assert!(list[0].also_routed && !list[1].also_routed);
        assert!(list[1].matches(" VERB ") && !list[1].matches("amp"));

        let activity = json!({
            "binding_id": "a", "matched_count": 1, "pickup_wait_count": 1,
            "controller_norm": 0.9, "target_norm": 0.2,
        });
        assert!(monitor.event(EVENT_CONTROL_ACTIVITY, &activity.to_string(), now));
        let hint = |monitor: &Monitor| {
            rows(&graph, &params, &inputs, monitor)
                .swap_remove(0)
                .pickup_hint
        };
        assert!(hint(&monitor).unwrap().contains("down toward -6 dB"));
        assert_eq!(monitor.next_expiry(), Some(now + PICKUP_HINT_TTL));
        assert!(monitor.expire(now + PICKUP_HINT_TTL));
        assert_eq!(hint(&monitor), None);

        let rejected = json!({ "bindings": [
            { "id": "a", "active": false, "error_code": codes::PARAM_NOT_ELIGIBLE },
            { "id": "b", "active": true },
        ]});
        assert!(monitor.event(EVENT_CONTROL_STATE, &rejected.to_string(), now));
        let list = rows(&graph, &params, &inputs, &monitor);
        assert_eq!(
            (list[0].status, list[1].status),
            (Status::Problem, Status::Active)
        );
        monitor.reset();

        // The engine gives missing devices an error code too.
        for (state, code, status) in [
            ("missing", "MIDI-01", Status::DeviceOffline),
            ("error", "MIDI-02", Status::Problem),
        ] {
            let source = json!({ "identifier": "dev-1", "state": state, "error_code": code,
                "reference_reasons": ["graph_route"] });
            let event = json!({ "sources": [source] }).to_string();
            assert!(monitor.event(EVENT_SOURCE_STATE, &event, now));
            assert_eq!(
                rows(&graph, &params, &inputs, &monitor)[0].status,
                status,
                "{state}"
            );
            let devices = devices(&graph, &inputs, &monitor);
            assert_eq!(devices.len(), 1);
            assert_eq!(devices[0].status, state);
            assert_eq!(devices[0].used_by, ["MIDI cable", "mapping"]);
        }
    }

    #[test]
    fn mappings_of_a_loading_plugin_are_not_reported_as_broken() {
        let graph = graph_with(json!([record("a", 7, None, Target::param("amp", 1))]));
        let inputs = [input("dev-1", "Keys")];
        let list = rows(&graph, &Params::new(), &inputs, &Monitor::default());
        assert_eq!(list[0].status, Status::Active);
        assert_eq!(list[0].title(), "Parameter 1 on Amp");
    }

    #[test]
    fn the_policy_projection_matches_the_full_document() {
        let mut duplicate = record("b", 7, Some(1), Target::bypass("amp"));
        duplicate["target"]["node_id"] = json!("in");
        let graph = graph_with(json!([
            record("a", 7, None, Target::param("verb", 8)),
            record("c", 7, Some(3), Target::param("amp", 1)),
            duplicate,
        ]));
        let bindings = graph.metadata(FIELD).unwrap();
        let full = midi_control::validate_and_compile(bindings, &graph.to_json());
        assert_eq!(full.result.issues.len(), 2);
        assert_eq!(
            full.result.issues,
            validate(bindings, &policy_graph(&graph))
        );
    }

    #[test]
    fn runtime_control_events_update_the_graph() {
        let mut graph = graph_with(json!([]));
        let event = json!({ "updates": [
            { "node_id": "amp", "action": "bypass", "value": true },
            { "node_id": "verb", "action": "mute", "value": true },
            { "node_id": "gone", "action": "mute", "value": true },
        ]})
        .to_string();
        assert!(apply_runtime_control(
            &mut graph,
            EVENT_RUNTIME_CONTROL,
            &event
        ));
        assert!(graph.node("amp").unwrap().bypassed && graph.node("verb").unwrap().muted);
        assert!(!apply_runtime_control(
            &mut graph,
            EVENT_RUNTIME_CONTROL,
            &event
        ));
    }

    #[test]
    fn parameters_read_from_engine_descriptors() {
        let value = json!({
            "id": 4294967295u32, "title": "Gain", "shortTitle": "G", "stepCount": 0, "flags": 1,
            "widgetType": "Knob", "isCurated": true, "currentValuePlain": "0 dB",
            "plainMinimum": "-60 dB", "plainMaximum": null,
        });
        let param: Param = serde_json::from_value(value).unwrap();
        assert!(param.is_mappable() && param.is_curated);
        assert_eq!((param.id, param.plain_maximum), (u32::MAX, None));
    }
}
