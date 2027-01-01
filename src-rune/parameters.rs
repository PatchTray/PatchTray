//! Plug-in parameter state for the native UI.
//!
//! The engine discovers parameters in phases, and every phase is an event:
//!
//! 1. A catalog request carries a token this module allocates. Kind 23
//!    (`discovering`/`catalog`) echoes the token and establishes the exact
//!    plug-in identity (generation + revision).
//! 2. Kind 13 delivers the complete catalog for that identity, once.
//! 3. Kind 24 patches expensive detail (option labels, ranges, text) for the
//!    IDs that were asked for, and kind 23 (`settled`) closes that request.
//! 4. Kinds 14 and 15 stream live values.
//!
//! Anything carrying another identity or token belongs to a plug-in that has
//! been replaced, or to a deleted node whose ID was reused, and is ignored.
//!
//! This module never talks to the engine. Methods record intent, and
//! [`Parameters::take_commands`] turns it into bounded engine commands.

use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ops::Range;

const EVENT_ACK: u32 = 2;
const EVENT_PLUGIN_PARAMS: u32 = 13;
const EVENT_PARAMETER_CHANGED: u32 = 14;
const EVENT_PLUGIN_METERS: u32 = 15;
const EVENT_PARAM_DISCOVERY: u32 = 23;
const EVENT_PARAM_METADATA: u32 = 24;

const CMD_GET_PLUGIN_PARAMS: u32 = 16;
const CMD_SET_PARAM: u32 = 17;

const SESSION_APPLIED: &str = "audio session transaction applied:";

/// `safety_limits::kPluginParameters`.
const MAX_PARAMS: usize = 4096;
/// `safety_limits::kPluginDiscreteOptions`.
const MAX_OPTIONS: usize = 128;
/// `safety_limits::kNodeIdBytes`.
const MAX_NODE_ID_BYTES: usize = 128;
/// `safety_limits::kGraphNodes`.
const MAX_NODES: usize = 128;
/// The engine admits 128 requested IDs into one job and silently drops the
/// rest. It also adds six IDs of its own and truncates its reply at 128, so
/// staying well below that is what guarantees every request is answered.
const MAX_IN_FLIGHT: usize = 64;
/// Size of a background request. A job replies only when all of its IDs are
/// done, so small chunks keep newly visible parameters responsive.
const BACKGROUND_CHUNK: usize = 32;
const MAX_VISIBLE: usize = 256;
/// The engine queue holds 128 commands and is shared with everything else.
const MAX_COMMANDS_PER_TAKE: usize = 32;
/// Largest integer the engine writes as an exact JSON number.
const MAX_REVISION: u64 = 9_007_199_254_740_991;
/// The engine's own threshold for "this value moved".
const VALUE_EPSILON: f64 = 1.0e-6;

const FLAG_CAN_AUTOMATE: u32 = 1;
const FLAG_READ_ONLY: u32 = 1 << 1;

/// Control the engine recommends for a parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Widget {
    #[default]
    Knob,
    Toggle,
    Segmented,
    Dropdown,
    /// Read-only output from the plug-in.
    Meter,
    Hidden,
    Bypass,
    Preset,
}

impl Widget {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "Knob" => Self::Knob,
            "Toggle" => Self::Toggle,
            "Segmented" => Self::Segmented,
            "Dropdown" => Self::Dropdown,
            "Meter" => Self::Meter,
            "Hidden" => Self::Hidden,
            "Bypass" => Self::Bypass,
            "Preset" => Self::Preset,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Taper {
    #[default]
    Linear,
    Log,
    Bipolar,
}

impl Taper {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "Linear" => Self::Linear,
            "Log" => Self::Log,
            "Bipolar" => Self::Bipolar,
            _ => return None,
        })
    }
}

/// How much of a parameter's display metadata has arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Detail {
    /// Name and value only. Nothing has asked for the rest yet.
    #[default]
    Partial,
    Loading,
    Ready,
    /// The engine could not supply it. The value still works; see
    /// [`Parameters::retry`].
    Failed,
}

/// Catalog state of one plug-in node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    /// Untracked, or waiting for the graph to be applied.
    #[default]
    Idle,
    Discovering,
    /// `for_node` is complete. It can be empty: some plug-ins have none.
    Ready,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Param {
    pub id: u32,
    pub name: String,
    pub short_name: String,
    /// Normalized, `0.0..=1.0`.
    pub value: f64,
    /// Normalized, `0.0..=1.0`.
    pub default: f64,
    /// Latest text the plug-in reported. Empty until it reports one, and one
    /// step behind right after an edit; see [`Param::display_stale`].
    pub display: String,
    pub unit: String,
    /// Name and ID of the VST3 unit (section) the parameter belongs to.
    pub group: String,
    pub group_id: u32,
    /// Text at normalized 0 and 1. Empty until detail is ready. Detail may
    /// give a bare number where the plug-in has a word, such as "Off"; its
    /// next live report there replaces the number.
    pub min_display: String,
    pub max_display: String,
    /// Number of steps between the ends; 0 is continuous.
    pub steps: u32,
    /// Option labels in order. Empty until detail is ready.
    pub options: Vec<String>,
    pub widget: Widget,
    pub taper: Taper,
    /// Raw VST3 parameter flags.
    pub flags: u32,
    /// Chosen by the engine for the node's default controls.
    pub curated: bool,
    pub detail: Detail,
    /// The value `display` was reported for.
    described: f64,
    /// Edited here but not yet handed to the engine.
    queued: Option<f64>,
    /// A live value or an edit has been seen since the catalog arrived, so
    /// sampled metadata may no longer overwrite `value`.
    live: bool,
}

impl Param {
    fn from_catalog(raw: Value) -> Option<Self> {
        let Value::Object(mut raw) = raw else {
            return None;
        };
        let id = param_id(raw.get("id"))?;
        let value = normalized(raw.get("currentValueNormalized"))?;
        let short_name = take_text(&mut raw, "shortTitle");
        let name = [take_text(&mut raw, "title"), short_name.clone()]
            .into_iter()
            .find(|name| !name.trim().is_empty())
            .unwrap_or_else(|| format!("Parameter {id}"));
        let hydrated = raw.get("isHydrated").and_then(Value::as_bool) == Some(true);
        let mut param = Self {
            id,
            name,
            short_name,
            value,
            default: normalized(raw.get("defaultValueNormalized")).unwrap_or(0.0),
            display: tidy(take_text(&mut raw, "currentValuePlain")),
            unit: take_text(&mut raw, "units"),
            group: take_text(&mut raw, "unitName"),
            group_id: param_id(raw.get("unitId")).unwrap_or(0),
            min_display: tidy(take_text(&mut raw, "plainMinimum")),
            max_display: tidy(take_text(&mut raw, "plainMaximum")),
            steps: param_id(raw.get("stepCount")).unwrap_or(0),
            options: take_options(&mut raw).unwrap_or_default(),
            widget: widget(&raw).unwrap_or_default(),
            taper: taper(&raw).unwrap_or_default(),
            flags: param_id(raw.get("flags")).unwrap_or(0),
            curated: raw.get("isCurated").and_then(Value::as_bool) == Some(true),
            detail: if hydrated {
                Detail::Ready
            } else {
                Detail::Partial
            },
            described: value,
            ..Self::default()
        };
        param.label_step();
        Some(param)
    }

    pub fn read_only(&self) -> bool {
        self.widget == Widget::Meter || self.flags & FLAG_READ_ONLY != 0
    }

    pub fn automatable(&self) -> bool {
        self.flags & FLAG_CAN_AUTOMATE != 0
    }

    /// Whether the parameter belongs in a node's control list. Hidden,
    /// bypass, preset and MIDI helper parameters do not.
    pub fn eligible(&self) -> bool {
        if matches!(
            self.widget,
            Widget::Hidden | Widget::Bypass | Widget::Preset
        ) {
            return false;
        }
        let name = self.name.to_lowercase();
        let is_cc = name
            .strip_prefix("cc")
            .map(str::trim_start)
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
        !(matches!(name.as_str(), "bypass" | "master bypass" | "midi")
            || name.starts_with("midi ")
            || name.contains("midi cc")
            || is_cc)
    }

    /// `display` describes an earlier value, because the plug-in has not yet
    /// reported text for an edit.
    pub fn display_stale(&self) -> bool {
        (self.value - self.described).abs() > VALUE_EPSILON
    }

    /// Text for the current value with its unit, for labels and screen
    /// readers. `None` while the plug-in has not described this value.
    pub fn text(&self) -> Option<String> {
        let text: &str = if self.display.is_empty() || self.display_stale() {
            self.end_label()?
        } else {
            &self.display
        };
        // Plug-ins that format their own text already include the unit.
        let bare_number = text.trim().parse::<f64>().is_ok();
        Some(if bare_number && !self.unit.is_empty() {
            format!("{text} {}", self.unit)
        } else {
            text.to_owned()
        })
    }

    /// The plug-in's wording for the end of the range the value is exactly on.
    /// A plain number is not trusted: the engine samples it without asking the
    /// plug-in for its text, which may be "Off".
    fn end_label(&self) -> Option<&str> {
        let text = if self.value == 0.0 {
            self.min_display.trim()
        } else if self.value == 1.0 {
            self.max_display.trim()
        } else {
            return None;
        };
        let number = text.parse::<f64>().is_ok_and(f64::is_finite);
        (!text.is_empty() && !number).then_some(text)
    }

    /// Index into `options` of the current value.
    pub fn selected_option(&self) -> Option<usize> {
        if self.options.is_empty() {
            return None;
        }
        if self.steps > 0 {
            let index = self.step();
            return (index < self.options.len()).then_some(index);
        }
        // Some plug-ins claim to be continuous but only have a few distinct
        // texts. Their options need not be evenly spaced, so trust the text
        // first and a position only when it lies exactly on the grid.
        if !self.display_stale() {
            if let Some(index) = self.options.iter().position(|o| *o == self.display) {
                return Some(index);
            }
        }
        let position = self.value * (self.options.len() - 1) as f64;
        ((position - position.round()).abs() < 1.0e-3).then_some(position.round() as usize)
    }

    /// Normalized value that selects `options[index]`.
    pub fn option_value(&self, index: usize) -> Option<f64> {
        if index >= self.options.len() {
            return None;
        }
        let last = if self.steps > 0 {
            self.steps as usize
        } else {
            (self.options.len() - 1).max(1)
        };
        Some((index as f64 / last as f64).min(1.0))
    }

    fn step(&self) -> usize {
        (self.value * f64::from(self.steps)).round() as usize
    }

    /// A stepped parameter's text is its option label, exactly.
    fn label_step(&mut self) {
        if self.steps == 0 {
            return;
        }
        let label = self.options.get(self.step()).cloned();
        self.describe(label.unwrap_or_default());
    }

    /// Records the plug-in's text for the current value, if it gave any.
    fn describe(&mut self, text: String) {
        if !text.is_empty() {
            self.display = text;
            self.described = self.value;
        }
    }

    fn edit(&mut self, value: f64) {
        let value = value.clamp(0.0, 1.0);
        let value = if self.steps > 0 {
            let steps = f64::from(self.steps);
            (value * steps).round() / steps
        } else {
            value
        };
        self.value = value;
        self.live = true;
        self.queued = Some(value);
        self.label_step();
        // Two-position controls can give their words only as end labels. Remember the
        // displayed word now so an identical echo after Save is not a second edit.
        if self.steps == 1 && self.display_stale() && self.options.is_empty() {
            if let Some(label) = self.end_label() {
                self.describe(label.to_owned());
            }
        }
    }

    /// Adopts a live value from the plug-in.
    fn report(&mut self, value: f64, plain: String) -> bool {
        self.live = true;
        if self.queued.is_some() {
            // The user has moved on; this predates an edit still to be sent.
            return false;
        }
        let changed = self.value != value
            || self.display_stale()
            || (!plain.is_empty() && self.display != plain);
        self.value = value;
        if plain.is_empty() {
            self.label_step();
        } else {
            // Newer than the detail, and always the plug-in's own text.
            if value == 0.0 {
                self.min_display.clone_from(&plain);
            } else if value == 1.0 {
                self.max_display.clone_from(&plain);
            }
            self.describe(plain);
        }
        changed
    }

    fn patch(&mut self, mut raw: Map<String, Value>) {
        if let Some(widget) = widget(&raw) {
            self.widget = widget;
        }
        if let Some(taper) = taper(&raw) {
            self.taper = taper;
        }
        if let Some(options) = take_options(&mut raw) {
            self.options = options;
        }
        if raw.contains_key("plainMinimum") {
            self.min_display = tidy(take_text(&mut raw, "plainMinimum"));
        }
        if raw.contains_key("plainMaximum") {
            self.max_display = tidy(take_text(&mut raw, "plainMaximum"));
        }
        if let Some(Value::Object(mut seed)) = raw.remove("valueSeed") {
            if let Some(value) = normalized(seed.get("normalized")) {
                self.seed(value, tidy(take_text(&mut seed, "plain")));
            }
        }
        self.label_step();
    }

    /// The seed was sampled after the catalog but possibly before the newest
    /// live value, so it must never pull a moved control back.
    fn seed(&mut self, value: f64, plain: String) {
        if !self.live {
            self.value = value;
        } else if (self.value - value).abs() > VALUE_EPSILON
            || !(self.display.is_empty() || self.display_stale())
        {
            return;
        }
        self.describe(plain);
    }
}

/// Exact plug-in incarnation that owns a catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Identity {
    generation: u64,
    revision: u64,
}

impl Identity {
    fn parse(event: &Map<String, Value>) -> Option<Self> {
        let revision = event.get("catalog_revision")?.as_u64()?;
        Some(Self {
            generation: decimal(event.get("plugin_generation")?)?,
            revision: Some(revision).filter(|r| (1..=MAX_REVISION).contains(r))?,
        })
    }
}

/// A command for the engine queue, from [`Parameters::take_commands`].
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    /// Engine command kind (`cmd_kind::GET_PLUGIN_PARAMS` or `SET_PARAM`).
    pub kind: u32,
    pub payload: String,
    node: String,
    origin: Origin,
}

#[derive(Debug, Clone, PartialEq)]
enum Origin {
    Catalog {
        token: u64,
    },
    Detail {
        identity: Identity,
        ids: Vec<u32>,
    },
    Set {
        identity: Identity,
        id: u32,
        value: f64,
    },
}

#[derive(Debug, Default)]
struct Node {
    phase: Phase,
    /// A catalog request is waiting for `take_commands`.
    catalog_wanted: bool,
    /// Token of the newest catalog request, the only one still trusted.
    token: Option<u64>,
    identity: Option<Identity>,
    error: Option<String>,
    params: Vec<Param>,
    index: HashMap<u32, usize>,
    featured: Vec<u32>,
    loading: HashSet<u32>,
    /// Detail priority: on screen, next to the screen, then everything else.
    /// These survive a plug-in reload so its replacement fills in unprompted.
    visible: Vec<u32>,
    nearby: Vec<u32>,
    background: VecDeque<u32>,
    /// Parameters with a queued edit, oldest first.
    edits: VecDeque<u32>,
    revision: u64,
}

impl Node {
    fn param_mut(&mut self, id: u32) -> Option<&mut Param> {
        self.index.get(&id).map(|&at| &mut self.params[at])
    }

    /// Asks for a fresh catalog. Clearing the token and identity is what makes
    /// replies to earlier requests stale.
    fn want_catalog(&mut self) {
        self.phase = Phase::Discovering;
        self.catalog_wanted = true;
        self.token = None;
        self.identity = None;
        self.error = None;
        self.params.clear();
        self.index.clear();
        self.featured.clear();
        self.loading.clear();
        // Edits addressed the outgoing plug-in, and set_param carries no
        // identity, so sending them now would change its replacement.
        self.edits.clear();
        self.nearby.clear();
    }

    fn fail(&mut self, error: String) {
        self.phase = Phase::Failed;
        self.catalog_wanted = false;
        self.error = Some(error);
    }

    fn set_detail(&mut self, id: u32, detail: Detail) -> bool {
        if detail == Detail::Loading {
            self.loading.insert(id);
        } else {
            self.loading.remove(&id);
        }
        self.param_mut(id)
            .is_some_and(|param| std::mem::replace(&mut param.detail, detail) != detail)
    }

    fn is_partial(&self, id: u32) -> bool {
        self.index
            .get(&id)
            .is_some_and(|&at| self.params[at].detail == Detail::Partial)
    }

    fn install(&mut self, event: &mut Map<String, Value>) -> bool {
        if event.get("schema_version").and_then(Value::as_u64) != Some(2)
            || self.phase == Phase::Ready
            || self.identity.is_none()
            || Identity::parse(event) != self.identity
        {
            return false;
        }
        let Some(Value::Array(raw)) = event.remove("params") else {
            return false;
        };
        self.params = Vec::with_capacity(raw.len().min(MAX_PARAMS));
        self.index.clear();
        for param in raw
            .into_iter()
            .filter_map(Param::from_catalog)
            .take(MAX_PARAMS)
        {
            // Engine lookups resolve a duplicate ID to its first descriptor.
            if let std::collections::hash_map::Entry::Vacant(slot) = self.index.entry(param.id) {
                slot.insert(self.params.len());
                self.params.push(param);
            }
        }
        self.featured = featured(&self.params);
        self.phase = Phase::Ready;
        self.error = None;
        true
    }

    fn lifecycle(&mut self, event: &Map<String, Value>) -> bool {
        let text = |key: &str| event.get(key).and_then(Value::as_str);
        let identity = Identity::parse(event);
        let same_identity = identity.is_some() && identity == self.identity;
        let same_token =
            self.token.is_some() && event.get("request_token").and_then(decimal) == self.token;
        let enrichment = text("phase") == Some("enrichment") || text("scope") == Some("enrichment");
        let error = || {
            text("error")
                .filter(|e| !e.is_empty())
                .unwrap_or("plugin parameter discovery failed")
                .to_owned()
        };

        match text("status") {
            Some("discovering") if !enrichment => {
                if same_token && identity.is_some() && self.identity.is_none() {
                    self.identity = identity;
                }
                false
            }
            Some("settled") if enrichment && same_identity => {
                if event.get("stale_request").and_then(Value::as_bool) == Some(true) {
                    // The engine moved to another incarnation. Nothing pending
                    // against this one can complete any more.
                    return same_token && self.fail_loading(error());
                }
                let mut changed = false;
                for id in ids(event, "settled_param_ids") {
                    changed |= self.set_detail(id, Detail::Ready);
                }
                let failed: Vec<u32> = ids(event, "unknown_param_ids")
                    .chain(ids(event, "failed_param_ids"))
                    .collect();
                if !failed.is_empty() {
                    changed |= self.fail_detail(&failed, error());
                }
                changed
            }
            Some("error") if enrichment => {
                if !same_identity {
                    return false;
                }
                let failed: Vec<u32> = ids(event, "failed_param_ids").collect();
                if failed.is_empty() {
                    // Under queue pressure the engine omits the list and
                    // releases every ID it was working on.
                    self.fail_loading(error())
                } else {
                    self.fail_detail(&failed, error())
                }
            }
            Some("error") => {
                let current = self.identity.is_none() || same_identity;
                if !same_token || !current || self.phase == Phase::Ready {
                    return false;
                }
                self.fail(error());
                true
            }
            Some("invalidated") => {
                // Before the handshake only the token can tie this to us.
                let ours = same_identity || (self.identity.is_none() && same_token);
                if ours {
                    self.want_catalog();
                }
                ours
            }
            _ => false,
        }
    }

    fn fail_loading(&mut self, error: String) -> bool {
        let ids: Vec<u32> = self.loading.iter().copied().collect();
        self.fail_detail(&ids, error)
    }

    fn fail_detail(&mut self, ids: &[u32], error: String) -> bool {
        let mut changed = false;
        for &id in ids {
            changed |= self.set_detail(id, Detail::Failed);
        }
        if changed {
            self.error = Some(error);
        }
        changed
    }

    fn metadata(&mut self, event: &mut Map<String, Value>) -> bool {
        if event.get("schema_version").and_then(Value::as_u64) != Some(1)
            || self.phase != Phase::Ready
            || Identity::parse(event) != self.identity
        {
            return false;
        }
        let Some(Value::Array(patches)) = event.remove("patches") else {
            return false;
        };
        let mut changed = false;
        for patch in patches {
            let Value::Object(patch) = patch else {
                continue;
            };
            let Some(id) = param_id(patch.get("id")) else {
                continue;
            };
            let hydrated = patch.get("isHydrated").and_then(Value::as_bool) == Some(true);
            let Some(param) = self.param_mut(id) else {
                continue;
            };
            param.patch(patch);
            changed = true;
            if hydrated {
                self.set_detail(id, Detail::Ready);
            }
        }
        changed
    }

    fn changed(&mut self, event: &mut Map<String, Value>) -> bool {
        if self.phase != Phase::Ready || Identity::parse(event) != self.identity {
            return false;
        }
        let (Some(id), Some(value)) = (
            param_id(event.get("param_id")),
            normalized(event.get("value_norm")),
        ) else {
            return false;
        };
        let plain = take_text(event, "plain");
        self.param_mut(id)
            .is_some_and(|param| param.report(value, plain))
    }

    /// Meter events carry no identity, but the engine only emits them for an
    /// installed catalog and always after that catalog's invalidation.
    fn meters(&mut self, event: &mut Map<String, Value>) -> bool {
        let Some(Value::Array(meters)) = event.remove("meters") else {
            return false;
        };
        let mut changed = false;
        for meter in meters {
            let Value::Object(mut meter) = meter else {
                continue;
            };
            let (Some(id), Some(value)) = (
                param_id(meter.get("param_id")),
                normalized(meter.get("value_norm")),
            ) else {
                continue;
            };
            let plain = take_text(&mut meter, "plain");
            if let Some(param) = self.param_mut(id).filter(|p| p.widget == Widget::Meter) {
                changed |= param.report(value, plain);
            }
        }
        changed
    }

    /// Next IDs to load, marked as loading. What is on screen goes out alone
    /// and immediately; the rest waits until the engine is otherwise idle.
    fn next_detail(&mut self) -> Vec<u32> {
        let room = MAX_IN_FLIGHT.saturating_sub(self.loading.len());
        let mut next: Vec<u32> = self
            .visible
            .iter()
            .copied()
            .filter(|&id| self.is_partial(id))
            .take(room)
            .collect();
        if next.is_empty() && self.loading.is_empty() {
            next.extend(
                self.nearby
                    .iter()
                    .copied()
                    .filter(|&id| self.is_partial(id))
                    .take(BACKGROUND_CHUNK),
            );
            while next.len() < BACKGROUND_CHUNK {
                let Some(id) = self.background.pop_front() else {
                    break;
                };
                if self.is_partial(id) && !next.contains(&id) {
                    next.push(id);
                }
            }
        }
        for &id in &next {
            self.set_detail(id, Detail::Loading);
        }
        next
    }
}

/// Parameters of every plug-in node in the graph.
#[derive(Debug, Default)]
pub struct Parameters {
    nodes: BTreeMap<String, Node>,
    last_token: u64,
    /// `take_commands` may have something to do.
    work: bool,
}

impl Parameters {
    /// Feeds one engine event. Returns whether anything visible changed, not
    /// whether the kind was recognised, so other consumers must still see the
    /// event. Follow with [`Parameters::take_commands`].
    pub fn ingest(&mut self, kind: u32, message: &str) -> bool {
        if kind == EVENT_ACK {
            return message.starts_with(SESSION_APPLIED) && self.graph_applied();
        }
        if !matches!(
            kind,
            EVENT_PLUGIN_PARAMS
                | EVENT_PARAMETER_CHANGED
                | EVENT_PLUGIN_METERS
                | EVENT_PARAM_DISCOVERY
                | EVENT_PARAM_METADATA
        ) {
            return false;
        }
        let Ok(Value::Object(mut event)) = serde_json::from_str::<Value>(message) else {
            return false;
        };
        let Some(node) = event
            .get("node_id")
            .and_then(Value::as_str)
            .and_then(|id| self.nodes.get_mut(id))
        else {
            return false;
        };
        let changed = match kind {
            EVENT_PLUGIN_PARAMS => node.install(&mut event),
            EVENT_PARAMETER_CHANGED => node.changed(&mut event),
            EVENT_PLUGIN_METERS => node.meters(&mut event),
            EVENT_PARAM_DISCOVERY => node.lifecycle(&event),
            _ => node.metadata(&mut event),
        };
        if changed {
            node.revision += 1;
        }
        // Catalogs, settlements and invalidations all unblock requests.
        self.work |= !matches!(kind, EVENT_PARAMETER_CHANGED | EVENT_PLUGIN_METERS);
        changed
    }

    /// Parameters in the plug-in's own order, which never changes while the
    /// plug-in is loaded. Empty unless [`Parameters::phase`] is `Ready`.
    pub fn for_node(&self, id: &str) -> &[Param] {
        self.nodes.get(id).map_or(&[], |node| &node.params)
    }

    pub fn param(&self, id: &str, param: u32) -> Option<&Param> {
        let node = self.nodes.get(id)?;
        node.index.get(&param).map(|&at| &node.params[at])
    }

    /// IDs worth showing on the node by default: curated first, then common
    /// controls, then the rest. Fixed once the catalog arrives.
    pub fn featured(&self, id: &str) -> &[u32] {
        self.nodes.get(id).map_or(&[], |node| &node.featured)
    }

    pub fn phase(&self, id: &str) -> Phase {
        self.nodes.get(id).map_or(Phase::Idle, |node| node.phase)
    }

    /// Latest failure for the node: discovery when the phase is `Failed`,
    /// otherwise parameters whose detail is `Failed`.
    pub fn error(&self, id: &str) -> Option<&str> {
        self.nodes.get(id)?.error.as_deref()
    }

    /// Increases whenever the node's parameters change.
    pub fn revision(&self, id: &str) -> u64 {
        self.nodes.get(id).map_or(0, |node| node.revision)
    }

    /// Declares the graph's plug-in nodes. Nodes that stay keep their catalog,
    /// values and pending edits; nodes that left are forgotten, so late events
    /// for them cannot reach a new node that reuses the ID.
    pub fn sync_graph<'a>(&mut self, plugin_ids: impl IntoIterator<Item = &'a str>) {
        let ids: HashSet<&str> = plugin_ids
            .into_iter()
            .filter(|id| !id.is_empty() && id.len() <= MAX_NODE_ID_BYTES)
            .take(MAX_NODES)
            .collect();
        self.nodes.retain(|id, _| ids.contains(id.as_str()));
        for id in ids {
            if !self.nodes.contains_key(id) {
                self.nodes.insert(id.to_owned(), Node::default());
            }
        }
    }

    /// The engine now hosts the synced graph, so catalogs can be requested for
    /// nodes without one. `ingest` calls this for an applied session.
    pub fn graph_applied(&mut self) -> bool {
        let mut changed = false;
        for node in self.nodes.values_mut() {
            if matches!(node.phase, Phase::Idle | Phase::Failed) {
                node.want_catalog();
                node.revision += 1;
                changed = true;
            }
        }
        self.work |= changed;
        changed
    }

    /// Events of the engine are gone, and nothing says which ones. A node that waits
    /// for one of them would wait forever, and one whose plug-in was replaced would not
    /// know. So every catalog is asked for again. What was sent before that is stale.
    pub fn events_lost(&mut self) {
        for node in self.nodes.values_mut() {
            node.want_catalog();
            node.revision += 1;
        }
        self.work = true;
    }

    /// Replaces the set of parameters on screen, in display order. They are
    /// loaded ahead of everything else. Cheap to call on every render.
    pub fn show(&mut self, id: &str, visible: &[u32]) {
        self.focus(id, visible, &[]);
    }

    /// [`Parameters::show`] for a virtual list over `for_node`. One page on
    /// either side is loaded next, following page first.
    pub fn show_range(&mut self, id: &str, range: Range<usize>) {
        let params = self.for_node(id);
        let end = range.end.min(params.len());
        let start = range.start.min(end);
        let page = (end - start).min(BACKGROUND_CHUNK);
        let ids = |range: Range<usize>| params[range].iter().map(|p| p.id).collect::<Vec<_>>();
        let visible = ids(start..end);
        let mut nearby = ids(end..(end + page).min(params.len()));
        nearby.extend(ids(start.saturating_sub(page)..start));
        self.focus(id, &visible, &nearby);
    }

    fn focus(&mut self, id: &str, visible: &[u32], nearby: &[u32]) {
        let visible = &visible[..visible.len().min(MAX_VISIBLE)];
        let Some(node) = self.nodes.get_mut(id) else {
            return;
        };
        if node.visible != visible || node.nearby != nearby {
            node.visible = visible.to_vec();
            node.nearby = nearby.to_vec();
            self.work = true;
        }
    }

    /// Loads detail in the background, in small chunks, for parameters that
    /// will be needed soon, such as other pages or a restored layout. May be
    /// called before the catalog arrives.
    pub fn warm(&mut self, id: &str, params: &[u32]) {
        let Some(node) = self.nodes.get_mut(id) else {
            return;
        };
        let room = MAX_PARAMS.saturating_sub(node.background.len());
        node.background.extend(params.iter().take(room));
        self.work = true;
    }

    /// Retries discovery, or only the failed details of a ready catalog.
    pub fn retry(&mut self, id: &str) {
        let Some(node) = self.nodes.get_mut(id) else {
            return;
        };
        if node.phase == Phase::Ready {
            for param in &mut node.params {
                if param.detail == Detail::Failed {
                    param.detail = Detail::Partial;
                    node.background.push_back(param.id);
                }
            }
            node.error = None;
        } else {
            node.want_catalog();
        }
        node.revision += 1;
        self.work = true;
    }

    /// Edits a parameter. The value shows immediately and is sent by the next
    /// `take_commands`; edits in between replace each other. Returns false for
    /// unknown or read-only parameters and non-finite values.
    pub fn set(&mut self, id: &str, param: u32, value: f64) -> bool {
        let Some(node) = self.nodes.get_mut(id) else {
            return false;
        };
        let Some(target) = node.param_mut(param) else {
            return false;
        };
        if target.read_only() || !value.is_finite() {
            return false;
        }
        let already_queued = target.queued.is_some();
        target.edit(value);
        if !already_queued {
            node.edits.push_back(param);
        }
        node.revision += 1;
        self.work = true;
        true
    }

    /// Drains the commands to enqueue, edits first. The batch is bounded, and
    /// whatever did not fit comes out of the next call. Hand any command the
    /// engine refuses to [`Parameters::send_failed`].
    pub fn take_commands(&mut self) -> Vec<Command> {
        let mut commands = Vec::new();
        if !std::mem::take(&mut self.work) {
            return commands;
        }
        for (id, node) in &mut self.nodes {
            let Some(identity) = node.identity else {
                continue;
            };
            while commands.len() < MAX_COMMANDS_PER_TAKE {
                let Some(param) = node.edits.pop_front() else {
                    break;
                };
                if let Some(value) = node.param_mut(param).and_then(|p| p.queued.take()) {
                    commands.push(set_command(id, identity, param, value));
                }
            }
        }
        for (id, node) in &mut self.nodes {
            if commands.len() >= MAX_COMMANDS_PER_TAKE {
                self.work = true;
                break;
            }
            if node.catalog_wanted {
                node.catalog_wanted = false;
                self.last_token += 1;
                node.token = Some(self.last_token);
                commands.push(catalog_command(id, self.last_token));
            } else if node.phase == Phase::Ready {
                if let Some(identity) = node.identity {
                    let ids = node.next_detail();
                    if !ids.is_empty() {
                        node.revision += 1;
                        commands.push(detail_command(id, identity, node.token, ids));
                    }
                }
            }
        }
        commands
    }

    /// Reports a command that never reached the engine, which will therefore
    /// never answer it. Edits are queued again; requests become failures the
    /// user can retry.
    pub fn send_failed(&mut self, command: Command, error: &str) {
        let Some(node) = self.nodes.get_mut(&command.node) else {
            return;
        };
        match command.origin {
            Origin::Catalog { token } => {
                if node.token == Some(token) && node.phase == Phase::Discovering {
                    node.fail(error.to_owned());
                }
            }
            Origin::Detail { identity, ids } => {
                if node.identity == Some(identity) {
                    node.fail_detail(&ids, error.to_owned());
                }
            }
            Origin::Set {
                identity,
                id,
                value,
            } => {
                if node.identity != Some(identity) {
                    return;
                }
                if let Some(param) = node.param_mut(id).filter(|p| p.queued.is_none()) {
                    param.queued = Some(value);
                    node.edits.push_front(id);
                }
                self.work = true;
            }
        }
        node.revision += 1;
    }
}

fn catalog_command(node: &str, token: u64) -> Command {
    Command {
        kind: CMD_GET_PLUGIN_PARAMS,
        payload: json!({
            "node_id": node,
            "hydrate_param_ids": [],
            "request_token": token.to_string(),
        })
        .to_string(),
        node: node.to_owned(),
        origin: Origin::Catalog { token },
    }
}

fn detail_command(node: &str, identity: Identity, token: Option<u64>, ids: Vec<u32>) -> Command {
    let mut payload = json!({
        "node_id": node,
        "hydrate_param_ids": ids,
        "plugin_generation": identity.generation.to_string(),
        "catalog_revision": identity.revision,
    });
    if let Some(token) = token {
        payload["request_token"] = token.to_string().into();
    }
    Command {
        kind: CMD_GET_PLUGIN_PARAMS,
        payload: payload.to_string(),
        node: node.to_owned(),
        origin: Origin::Detail { identity, ids },
    }
}

fn set_command(node: &str, identity: Identity, id: u32, value: f64) -> Command {
    Command {
        kind: CMD_SET_PARAM,
        payload: json!({ "node_id": node, "param_id": id, "value_norm": value }).to_string(),
        node: node.to_owned(),
        origin: Origin::Set {
            identity,
            id,
            value,
        },
    }
}

/// Mirrors `prioritizeCommonNodeParams`, so automatic pages keep the layout
/// existing presets were made with.
fn featured(params: &[Param]) -> Vec<u32> {
    const COMMON: [&str; 13] = [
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
    let mut ranked: Vec<((bool, bool), u32)> = params
        .iter()
        .filter(|param| param.eligible())
        .map(|param| {
            let name = param.name.to_lowercase();
            let common = COMMON.iter().any(|word| name.contains(word));
            ((!param.curated, !common), param.id)
        })
        .collect();
    // Stable, so catalog order decides within a rank.
    ranked.sort_by_key(|&(rank, _)| rank);
    ranked.into_iter().map(|(_, id)| id).collect()
}

/// Detail text comes from the plug-in as a raw double, such as
/// "-6.020599913279624". Shortens those and leaves formatted text alone.
fn tidy(text: String) -> String {
    let Some(number) = text.parse::<f64>().ok().filter(|n| n.is_finite()) else {
        return text;
    };
    let decimals = match number.abs() {
        n if n >= 100.0 => 1,
        n if n >= 1.0 => 2,
        _ => 4,
    };
    if text.split_once('.').map_or(0, |(_, digits)| digits.len()) <= decimals {
        return text;
    }
    let short = format!("{number:.decimals$}");
    let short = short.trim_end_matches('0').trim_end_matches('.');
    if short == "-0" { "0" } else { short }.to_owned()
}

fn param_id(value: Option<&Value>) -> Option<u32> {
    value?.as_u64()?.try_into().ok()
}

fn normalized(value: Option<&Value>) -> Option<f64> {
    let value = value?.as_f64()?;
    value.is_finite().then(|| value.clamp(0.0, 1.0))
}

/// Non-zero u64 in the canonical decimal form the engine uses for values that
/// do not fit a JSON number.
fn decimal(value: &Value) -> Option<u64> {
    let text = value.as_str()?;
    let number = text.parse::<u64>().ok()?;
    (number != 0 && number.to_string() == text).then_some(number)
}

fn ids<'a>(event: &'a Map<String, Value>, key: &str) -> impl Iterator<Item = u32> + 'a {
    event
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|id| param_id(Some(id)))
}

fn take_text(object: &mut Map<String, Value>, key: &str) -> String {
    match object.remove(key) {
        Some(Value::String(text)) => text,
        _ => String::new(),
    }
}

fn take_options(object: &mut Map<String, Value>) -> Option<Vec<String>> {
    let Some(Value::Array(options)) = object.remove("discreteOptions") else {
        return None;
    };
    Some(
        options
            .into_iter()
            .take(MAX_OPTIONS)
            .map(|option| match option {
                Value::String(label) => label,
                _ => String::new(),
            })
            .collect(),
    )
}

fn widget(object: &Map<String, Value>) -> Option<Widget> {
    Widget::parse(object.get("widgetType")?.as_str()?)
}

fn taper(object: &Map<String, Value>) -> Option<Taper> {
    Taper::parse(object.get("taper")?.as_str()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NODE: &str = "plugin-1";
    const GENERATION: &str = "9007199254740993";

    /// One entry exactly as `writeCatalogValue` serializes it.
    fn entry(id: u32, title: &str, value: f64, widget: &str, curated: bool) -> String {
        let (steps, flags) = match widget {
            "Toggle" => (1, 1),
            "Segmented" => (3, 1),
            "Meter" => (0, 2),
            _ => (0, 1),
        };
        format!(
            r#"{{"id":{id},"title":"{title}","shortTitle":"{title}","units":"dB","defaultValueNormalized":0.5,"currentValueNormalized":{value},"currentValuePlain":"","plainMinimum":"","plainMaximum":"","stepCount":{steps},"unitId":0,"unitName":"Main","flags":{flags},"widgetType":"{widget}","taper":"Linear","discreteOptions":[],"isModulated":false,"modDepth":0,"isCurated":{curated},"isHydrated":false}}"#
        )
    }

    fn catalog(generation: &str, entries: &[String]) -> String {
        format!(
            r#"{{"schema_version":2,"node_id":"{NODE}","plugin_generation":"{generation}","catalog_revision":1,"params":[{}]}}"#,
            entries.join(",")
        )
    }

    /// `discovery_status_json`, which JUCE writes with spaces.
    fn discovering(generation: &str, token: &str) -> String {
        format!(
            r#"{{"node_id": "{NODE}", "plugin_generation": "{generation}", "catalog_revision": 1, "status": "discovering", "request_token": "{token}", "phase": "catalog"}}"#
        )
    }

    fn settled(settled: &str, unknown: &str, failed: &str) -> String {
        format!(
            r#"{{"node_id":"{NODE}","plugin_generation":"{GENERATION}","catalog_revision":1,"request_token":"1","status":"settled","phase":"enrichment","settled_param_ids":[{settled}],"unknown_param_ids":[{unknown}],"failed_param_ids":[{failed}]}}"#
        )
    }

    fn patch(id: u32, body: &str, seed: f64, plain: &str) -> String {
        format!(
            r#"{{"schema_version":1,"node_id":"{NODE}","plugin_generation":"{GENERATION}","catalog_revision":1,"patches":[{{"id":{id},{body}"isHydrated":true,"valueSeed":{{"normalized":{seed},"plain":"{plain}"}}}}]}}"#
        )
    }

    fn live(generation: &str, id: u32, value: f64, plain: &str) -> String {
        format!(
            r#"{{"node_id": "{NODE}", "param_id": {id}, "plugin_generation": "{generation}", "catalog_revision": 1, "value_norm": {value}, "plain": "{plain}"}}"#
        )
    }

    fn payload(command: &Command) -> Value {
        serde_json::from_str(&command.payload).unwrap()
    }

    fn requested(commands: &[Command]) -> Vec<u32> {
        commands
            .iter()
            .flat_map(|c| {
                payload(c)["hydrate_param_ids"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            })
            .map(|id| id.as_u64().unwrap() as u32)
            .collect()
    }

    fn requesting() -> Parameters {
        let mut params = Parameters::default();
        params.sync_graph([NODE]);
        assert!(params.take_commands().is_empty(), "not hosted yet");
        assert!(params.ingest(2, "audio session transaction applied: generation 4"));
        assert_eq!(params.take_commands().len(), 1);
        params
    }

    fn ready(entries: &[String]) -> Parameters {
        let mut params = requesting();
        params.ingest(23, &discovering(GENERATION, "1"));
        assert!(params.ingest(13, &catalog(GENERATION, entries)));
        params
    }

    fn knobs(count: u32) -> Vec<String> {
        (0..count)
            .map(|id| entry(id, &format!("P{id}"), 0.5, "Knob", false))
            .collect()
    }

    #[test]
    fn catalog_request_waits_for_the_graph_and_matches_the_engine_payload() {
        let mut params = Parameters::default();
        params.sync_graph([NODE]);
        assert_eq!(params.phase(NODE), Phase::Idle);
        params.graph_applied();
        assert_eq!(params.phase(NODE), Phase::Discovering);

        let commands = params.take_commands();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].kind, 16);
        assert_eq!(
            payload(&commands[0]),
            json!({"node_id": NODE, "hydrate_param_ids": [], "request_token": "1"})
        );
        params.graph_applied();
        assert!(params.take_commands().is_empty(), "already in flight");
    }

    #[test]
    fn catalog_needs_the_handshake_and_keeps_the_plugin_order() {
        let entries = [
            entry(9, "Zeta", 0.1, "Knob", false),
            entry(2, "Output Gain", 0.2, "Knob", false),
            entry(7, "Tone", 0.3, "Knob", true),
            entry(2, "Duplicate", 0.9, "Knob", true),
            entry(4, "Bypass", 0.0, "Bypass", false),
        ];
        let mut params = requesting();
        let snapshot = catalog(GENERATION, &entries);
        assert!(!params.ingest(13, &snapshot), "no handshake yet");
        params.ingest(23, &discovering(GENERATION, "77"));
        assert!(!params.ingest(13, &snapshot), "someone else's token");
        params.ingest(23, &discovering(GENERATION, "1"));
        assert!(!params.ingest(13, &catalog("5", &entries)), "other plug-in");
        assert!(params.ingest(13, &snapshot));
        assert!(!params.ingest(13, &snapshot), "installed once");

        let order: Vec<u32> = params.for_node(NODE).iter().map(|p| p.id).collect();
        assert_eq!(order, [9, 2, 7, 4]);
        assert_eq!(params.featured(NODE), [7, 2, 9]);

        let gain = params.param(NODE, 2).unwrap();
        assert_eq!((gain.name.as_str(), gain.value), ("Output Gain", 0.2));
        assert_eq!((gain.unit.as_str(), gain.group.as_str()), ("dB", "Main"));
        assert!(gain.automatable() && !gain.read_only());
        assert_eq!(gain.text(), None, "nothing reported yet");
    }

    #[test]
    fn visible_parameters_load_before_nearby_and_background_ones() {
        let mut params = ready(&knobs(100));
        params.warm(NODE, &[90, 91]);
        params.show_range(NODE, 20..24);

        let commands = params.take_commands();
        assert_eq!(requested(&commands), [20, 21, 22, 23]);
        assert_eq!(
            payload(&commands[0]),
            json!({
                "node_id": NODE,
                "hydrate_param_ids": [20, 21, 22, 23],
                "request_token": "1",
                "plugin_generation": GENERATION,
                "catalog_revision": 1,
            })
        );
        assert_eq!(params.param(NODE, 20).unwrap().detail, Detail::Loading);
        params.show_range(NODE, 20..24);
        assert!(params.take_commands().is_empty(), "nothing new to ask for");

        // Scrolling does not wait for the request in flight.
        params.show_range(NODE, 40..42);
        assert_eq!(requested(&params.take_commands()), [40, 41]);

        params.ingest(23, &settled("20,21,22,23,40,41", "", ""));
        assert_eq!(params.param(NODE, 20).unwrap().detail, Detail::Ready);
        assert_eq!(
            requested(&params.take_commands()),
            [42, 43, 38, 39, 90, 91],
            "next page, previous page, then the rest"
        );
    }

    #[test]
    fn requests_stay_below_the_engine_limits() {
        let mut params = ready(&knobs(400));
        params.show_range(NODE, 0..200);
        assert_eq!(requested(&params.take_commands()).len(), MAX_IN_FLIGHT);
        assert!(params.take_commands().is_empty());

        params.ingest(23, &settled("0,1", "", ""));
        assert_eq!(requested(&params.take_commands()), [64, 65]);

        let mut params = ready(&knobs(400));
        params.warm(NODE, &(0..400).collect::<Vec<_>>());
        assert_eq!(requested(&params.take_commands()).len(), BACKGROUND_CHUNK);
    }

    #[test]
    fn parameters_wanted_before_the_catalog_are_requested_after_it() {
        let mut params = requesting();
        params.show(NODE, &[3]);
        params.warm(NODE, &[1, 999]);
        assert!(params.take_commands().is_empty());
        params.ingest(23, &discovering(GENERATION, "1"));
        params.ingest(13, &catalog(GENERATION, &knobs(5)));
        assert_eq!(requested(&params.take_commands()), [3]);
        params.ingest(23, &settled("3", "", ""));
        assert_eq!(requested(&params.take_commands()), [1], "999 is unknown");
    }

    #[test]
    fn metadata_fills_in_place() {
        let mut params = ready(&[
            entry(5, "Level", 0.5, "Knob", true),
            entry(3, "Mode", 0.34, "Segmented", true),
        ]);
        assert!(params.ingest(
            24,
            &patch(
                5,
                r#""widgetType":"Knob","taper":"Log","discreteOptions":[],"plainMinimum":"-60","plainMaximum":"12","#,
                0.5,
                "-6.020599913279624",
            )
        ));
        assert!(params.ingest(
            24,
            &patch(
                3,
                r#""widgetType":"Segmented","taper":"Linear","discreteOptions":["Off","Sine","Saw","Noise"],"plainMinimum":"0","plainMaximum":"3","#,
                0.34,
                "1.0",
            )
        ));

        let [level, mode] = params.for_node(NODE) else {
            panic!("order or count changed");
        };
        assert_eq!((level.id, level.detail), (5, Detail::Ready));
        assert_eq!(level.taper, Taper::Log);
        assert_eq!((&*level.min_display, &*level.max_display), ("-60", "12"));
        assert_eq!(level.text().as_deref(), Some("-6.02 dB"));
        assert_eq!(mode.display, "Sine", "label, not the raw step number");
        assert_eq!(mode.selected_option(), Some(1));
        assert_eq!(mode.option_value(3), Some(1.0));
        assert_eq!(mode.option_value(4), None);

        let stale = patch(5, "", 0.9, "x").replace(GENERATION, "4");
        assert!(!params.ingest(24, &stale));
    }

    #[test]
    fn sampled_metadata_cannot_pull_back_a_moved_control() {
        let mut params = ready(&knobs(2));
        params.ingest(14, &live(GENERATION, 0, 0.9, "-1.0 dB"));
        params.set(NODE, 1, 0.8);
        params.ingest(24, &patch(0, "", 0.5, "-6"));
        params.ingest(24, &patch(1, "", 0.5, "-6"));
        let [moved, edited] = params.for_node(NODE) else {
            panic!()
        };
        assert_eq!((moved.value, &*moved.display), (0.9, "-1.0 dB"));
        assert_eq!((edited.value, &*edited.display), (0.8, ""));
    }

    #[test]
    fn live_values_require_the_current_plugin() {
        let mut params = ready(&knobs(1));
        assert!(!params.ingest(14, &live("5", 0, 0.9, "old")));
        assert!(params.ingest(14, &live(GENERATION, 0, 0.75, "-3.0 dB")));
        assert!(!params.ingest(14, &live(GENERATION, 0, 0.75, "-3.0 dB")));
        let param = params.param(NODE, 0).unwrap();
        assert_eq!(param.value, 0.75);
        assert_eq!(param.text().as_deref(), Some("-3.0 dB"), "unit not doubled");
    }

    #[test]
    fn meter_events_update_only_read_only_parameters() {
        let mut params = ready(&[
            entry(1, "Reduction", 0.0, "Meter", false),
            entry(2, "Gain", 0.5, "Knob", false),
        ]);
        let event = format!(
            r#"{{"node_id": "{NODE}", "meters": [{{"param_id": 1, "value_norm": 0.25, "plain": "-3.2"}}, {{"param_id": 2, "value_norm": 0.0, "plain": "x"}}]}}"#
        );
        assert!(params.ingest(15, &event));
        assert_eq!(params.param(NODE, 1).unwrap().value, 0.25);
        assert_eq!(params.param(NODE, 2).unwrap().value, 0.5);
        assert!(!params.set(NODE, 1, 0.5), "read-only");
    }

    #[test]
    fn edits_show_at_once_and_send_only_the_latest_value() {
        let mut params = ready(&knobs(2));
        params.ingest(14, &live(GENERATION, 0, 0.5, "-6.0"));
        assert!(params.set(NODE, 0, 0.6));
        assert!(params.set(NODE, 0, 7.0));
        assert!(!params.set(NODE, 0, f64::NAN));
        assert!(!params.set(NODE, 55, 0.5));

        let param = params.param(NODE, 0).unwrap();
        assert_eq!((param.value, param.display_stale()), (1.0, true));
        assert_eq!(param.text(), None, "-6.0 describes the previous value");
        // An echo from before the edit must not move the control back.
        assert!(!params.ingest(14, &live(GENERATION, 0, 0.55, "-5.0")));

        let commands = params.take_commands();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].kind, 17);
        assert_eq!(
            payload(&commands[0]),
            json!({"node_id": NODE, "param_id": 0, "value_norm": 1.0})
        );
        assert!(params.ingest(14, &live(GENERATION, 0, 1.0, "12.0")));
        assert_eq!(
            params.param(NODE, 0).unwrap().text().as_deref(),
            Some("12.0 dB")
        );
    }

    #[test]
    fn undoing_an_edit_restores_its_text() {
        let mut params = ready(&knobs(1));
        params.ingest(14, &live(GENERATION, 0, 0.5, "-6.0"));
        params.set(NODE, 0, 0.6);
        // Back before the engine polled, so it sees no change to report.
        params.set(NODE, 0, 0.5);
        let param = params.param(NODE, 0).unwrap();
        assert_eq!(param.text().as_deref(), Some("-6.0 dB"));
    }

    /// Detail for a control that is off at the bottom of its range.
    fn low_cut(minimum: &str, seed: f64, plain: &str) -> String {
        let ends = format!(r#""plainMinimum":"{minimum}","plainMaximum":"220","#);
        patch(1, &ends, seed, plain)
    }

    fn text(params: &Parameters) -> Option<String> {
        params.param(NODE, 1).unwrap().text()
    }

    #[test]
    fn an_end_word_shows_on_load_and_after_a_restore() {
        let entries = [entry(1, "Low cut", 0.0, "Knob", true)];
        let detail = low_cut("Off", 0.0, "Off");
        let mut params = ready(&entries);
        assert_eq!(text(&params), None, "nothing reported yet");
        assert!(params.ingest(24, &detail));
        assert_eq!(text(&params).as_deref(), Some("Off"), "without a unit");

        // A state restored in place is an ordinary live change.
        assert!(params.ingest(14, &live(GENERATION, 1, 0.3, "80")));
        assert_eq!(text(&params).as_deref(), Some("80 dB"));
        assert!(params.ingest(14, &live(GENERATION, 1, 0.0, "Off")));
        assert_eq!(text(&params).as_deref(), Some("Off"));

        // A replacement starts over and never borrows the old wording.
        let next = "9007199254740994";
        assert!(params.ingest(
            23,
            &format!(
                r#"{{"node_id": "{NODE}", "plugin_generation": "{GENERATION}", "catalog_revision": 1, "status": "invalidated", "phase": "catalog"}}"#
            )
        ));
        params.take_commands();
        params.ingest(23, &discovering(next, "2"));
        assert!(params.ingest(13, &catalog(next, &entries)));
        assert!(!params.ingest(24, &detail));
        assert_eq!(text(&params), None);
        assert!(params.ingest(24, &detail.replace(GENERATION, next)));
        assert_eq!(text(&params).as_deref(), Some("Off"));
    }

    #[test]
    fn an_end_word_never_describes_another_value() {
        let mut params = ready(&[entry(1, "Low cut", 0.3, "Knob", true)]);
        params.ingest(24, &low_cut("Off", 0.3, "80"));
        assert_eq!(text(&params).as_deref(), Some("80 dB"));
        for (value, expected) in [
            (0.0, Some("Off")),
            (0.01, None),
            (0.0, Some("Off")),
            // The engine's bare number may hide a word, so it is not shown.
            (1.0, None),
        ] {
            params.set(NODE, 1, value);
            assert_eq!(text(&params).as_deref(), expected, "at {value}");
        }
        params.take_commands();
        params.ingest(14, &live(GENERATION, 1, 0.004, "21"));
        assert_eq!(text(&params).as_deref(), Some("21 dB"));

        // The plug-in changed its mind about the end, as with a tempo switch.
        params.ingest(14, &live(GENERATION, 1, 0.0, "20"));
        assert_eq!(text(&params).as_deref(), Some("20 dB"));
        params.ingest(14, &live(GENERATION, 1, 0.3, "80"));
        params.set(NODE, 1, 0.0);
        assert_eq!(text(&params), None, "no longer off");

        params.ingest(24, &low_cut("-inf", 0.3, "80"));
        assert_eq!(text(&params).as_deref(), Some("-inf dB"));
    }

    #[test]
    fn a_reported_end_word_outlives_the_sampled_number() {
        let mut params = ready(&[entry(1, "Low cut", 0.0, "Knob", true)]);
        // All the engine knows until the plug-in reports this value.
        let sampled = low_cut("0", 0.0, "0");
        params.ingest(24, &sampled);
        assert_eq!(text(&params).as_deref(), Some("0 dB"));

        params.ingest(14, &live(GENERATION, 1, 0.3, "80"));
        params.ingest(14, &live(GENERATION, 1, 0.0, "Off"));
        params.ingest(14, &live(GENERATION, 1, 0.3, "80"));
        params.set(NODE, 1, 0.0);
        assert_eq!(text(&params).as_deref(), Some("Off"), "before the echo");
        params.take_commands();
        params.ingest(14, &live(GENERATION, 1, 0.0, "Off"));
        params.ingest(24, &sampled);
        assert_eq!(text(&params).as_deref(), Some("Off"), "late sample");
    }

    #[test]
    fn confirming_a_switch_with_end_words_is_not_a_second_edit() {
        let mut params = ready(&[entry(8, "AI noise reduction", 1.0, "Toggle", false)]);
        params.ingest(
            24,
            &patch(8, r#""plainMinimum":"Off","plainMaximum":"On","#, 1.0, "On"),
        );
        for (value, word) in [(0.0, "Off"), (1.0, "On")] {
            assert!(params.set(NODE, 8, value));
            assert_eq!(params.param(NODE, 8).unwrap().text().as_deref(), Some(word));
            params.take_commands();
            assert!(!params.ingest(14, &live(GENERATION, 8, value, word)));
        }
        assert!(params.ingest(14, &live(GENERATION, 8, 0.0, "Off")));
    }

    #[test]
    fn stepped_edits_snap_to_an_option() {
        let mut params = ready(&[entry(3, "Mode", 0.0, "Segmented", true)]);
        params.ingest(
            24,
            &patch(
                3,
                r#""discreteOptions":["Off","Sine","Saw","Noise"],"#,
                0.0,
                "0",
            ),
        );
        params.set(NODE, 3, 0.7);
        let param = params.param(NODE, 3).unwrap();
        assert_eq!(param.value, 2.0 / 3.0);
        assert_eq!(param.text().as_deref(), Some("Saw"));
    }

    #[test]
    fn refused_commands_are_recoverable() {
        let mut params = requesting();
        params.retry(NODE);
        let request = params.take_commands().remove(0);
        params.send_failed(request, "queue full");
        assert_eq!(params.phase(NODE), Phase::Failed);
        assert_eq!(params.error(NODE), Some("queue full"));

        let mut params = ready(&knobs(2));
        params.set(NODE, 0, 0.1);
        let edit = params.take_commands().remove(0);
        params.send_failed(edit.clone(), "queue full");
        assert_eq!(params.take_commands(), vec![edit.clone()]);
        params.set(NODE, 0, 0.2);
        params.send_failed(edit, "queue full");
        let resent = params.take_commands();
        assert_eq!(resent.len(), 1);
        assert_eq!(payload(&resent[0])["value_norm"], 0.2, "newer edit wins");

        params.show(NODE, &[1]);
        let detail = params.take_commands().remove(0);
        params.send_failed(detail, "queue full");
        assert_eq!(params.param(NODE, 1).unwrap().detail, Detail::Failed);
        assert!(params.take_commands().is_empty(), "no retry storm");
        params.retry(NODE);
        assert_eq!(requested(&params.take_commands()), [1]);
    }

    #[test]
    fn detail_failures_leave_the_catalog_usable() {
        let mut params = ready(&knobs(4));
        params.show(NODE, &[0, 1, 2, 3]);
        params.take_commands();
        params.ingest(23, &settled("0", "1", "2"));
        let detail = |params: &Parameters| {
            params
                .for_node(NODE)
                .iter()
                .map(|p| p.detail)
                .collect::<Vec<_>>()
        };
        use Detail::{Failed, Loading, Ready};
        assert_eq!(detail(&params), [Ready, Failed, Failed, Loading]);

        // The engine's queue-pressure form has no ID lists.
        let error = format!(
            r#"{{"node_id": "{NODE}", "plugin_generation": "{GENERATION}", "catalog_revision": 1, "status": "error", "phase": "enrichment", "scope": "enrichment", "error": "blocked"}}"#
        );
        assert!(params.ingest(23, &error));
        assert_eq!(detail(&params), [Ready, Failed, Failed, Failed]);
        assert_eq!(params.phase(NODE), Phase::Ready);
        assert_eq!(params.error(NODE), Some("blocked"));
    }

    #[test]
    fn discovery_errors_match_by_token_and_retry_with_a_new_one() {
        let mut params = requesting();
        // The node was not hosted, so the engine has no identity to report.
        let error = |token: &str| {
            format!(
                r#"{{"node_id": "{NODE}", "status": "error", "request_token": "{token}", "error": "get_plugin_params: node not in cache: {NODE}"}}"#
            )
        };
        assert!(!params.ingest(23, &error("9")));
        assert!(params.ingest(23, &error("1")));
        assert_eq!(params.phase(NODE), Phase::Failed);

        params.retry(NODE);
        assert_eq!(payload(&params.take_commands()[0])["request_token"], "2");
        assert!(!params.ingest(23, &error("1")), "late reply to the first");
        assert_eq!(params.phase(NODE), Phase::Discovering);
    }

    #[test]
    fn replacement_drops_edits_and_reloads_what_was_visible() {
        let mut params = ready(&knobs(3));
        params.show(NODE, &[2]);
        params.take_commands();
        params.set(NODE, 0, 0.9);
        let invalidated = |generation: &str| {
            format!(
                r#"{{"node_id": "{NODE}", "plugin_generation": "{generation}", "catalog_revision": 1, "status": "invalidated", "phase": "catalog"}}"#
            )
        };
        assert!(!params.ingest(23, &invalidated("5")));
        assert!(params.ingest(23, &invalidated(GENERATION)));
        assert!(params.for_node(NODE).is_empty());

        let commands = params.take_commands();
        assert_eq!(commands.len(), 1, "the edit must not reach the new plug-in");
        assert_eq!(payload(&commands[0])["request_token"], "2");
        // The old catalog was still queued behind the invalidation.
        assert!(!params.ingest(13, &catalog(GENERATION, &knobs(3))));

        params.ingest(23, &discovering("9007199254740994", "2"));
        assert!(params.ingest(13, &catalog("9007199254740994", &knobs(3))));
        assert_eq!(requested(&params.take_commands()), [2]);
    }

    #[test]
    fn lost_events_leave_no_node_waiting_or_out_of_date() {
        // The answer to a request, or word of a new plug-in, may be among them.
        for mut params in [requesting(), ready(&knobs(3))] {
            params.show(NODE, &[2]);
            params.take_commands();
            params.graph_applied();
            assert!(
                params.take_commands().is_empty(),
                "a new graph does not help"
            );
            params.events_lost();
            assert_eq!(params.phase(NODE), Phase::Discovering);
            let commands = params.take_commands();
            assert_eq!(commands.len(), 1);
            let token = payload(&commands[0])["request_token"].clone();
            assert_eq!(token, "2");
            // What was sent before that says nothing any more.
            assert!(!params.ingest(23, &discovering(GENERATION, "1")));
            assert!(!params.ingest(13, &catalog(GENERATION, &knobs(3))));
            assert!(!params.ingest(14, &live(GENERATION, 0, 0.9, "loud")));

            params.ingest(23, &discovering("9007199254740994", "2"));
            assert!(params.ingest(13, &catalog("9007199254740994", &knobs(3))));
            assert_eq!(requested(&params.take_commands()), [2]);
        }
    }

    #[test]
    fn graph_changes_keep_survivors_and_forget_removed_nodes() {
        let mut params = ready(&knobs(2));
        params.ingest(14, &live(GENERATION, 0, 0.9, "loud"));
        params.sync_graph([NODE, "plugin-2"]);
        params.ingest(2, "audio session transaction applied: generation 5");
        assert_eq!(params.param(NODE, 0).unwrap().value, 0.9);
        let commands = params.take_commands();
        assert_eq!(commands.len(), 1);
        assert_eq!(payload(&commands[0])["node_id"], "plugin-2");

        params.sync_graph(["plugin-2"]);
        params.sync_graph([NODE, "plugin-2"]);
        assert_eq!(params.phase(NODE), Phase::Idle);
        assert!(!params.ingest(23, &discovering(GENERATION, "1")));
        assert!(!params.ingest(13, &catalog(GENERATION, &knobs(2))));
        assert!(params.for_node(NODE).is_empty());
    }

    #[test]
    fn malformed_and_unrelated_events_are_ignored() {
        let mut params = ready(&knobs(1));
        let before = params.revision(NODE);
        for kind in 0..32 {
            for message in ["", "null", "[]", "{", "{}", r#"{"node_id":"plugin-1"}"#] {
                assert!(!params.ingest(kind, message), "{kind} {message}");
            }
        }
        assert_eq!(params.revision(NODE), before);
        assert_eq!(params.for_node("missing"), []);
    }

    #[test]
    fn tidy_shortens_raw_numbers_only() {
        for (raw, expected) in [
            ("-6.020599913279624", "-6.02"),
            ("440.00000000000006", "440"),
            ("0.30000000000000004", "0.3"),
            ("-0.00000001", "0"),
            ("0.0", "0.0"),
            ("20000", "20000"),
            ("-6.02059 dB", "-6.02059 dB"),
            ("-inf", "-inf"),
            ("", ""),
        ] {
            assert_eq!(tidy(raw.to_owned()), expected);
        }
    }
}
