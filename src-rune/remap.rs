//! Moves a patch onto a device with a different channel layout.
//!
//! A [`Plan`] lists only the inputs and outputs that the device cannot serve
//! as they are, each with every channel it could use instead and, where one is
//! safe, a preselected choice. Everything else in the patch stays untouched.
//!
//! What a plan never does by itself:
//! * add a cable, or remove a node or a cable;
//! * give an output a channel that another output owns;
//! * send a device input into a second signal path. The user can choose to;
//! * offer a loopback channel to an input that reaches an output.
//!
//! [`Plan::new`] trusts every channel that exists. When the patch comes from
//! other hardware, use [`Plan::for_switch`]: the same channel number may be a
//! loopback there.
//!
//! ```ignore
//! let mut plan = Plan::new(&graph, &caps);
//! if !plan.is_empty() {
//!     plan.select(&row_id, choice); // optional, from the review dialog
//!     graph = plan.apply(&graph, &caps)?;
//! }
//! ```

use crate::audio_config::{validate_binding_shape, DeviceBinding, DeviceCapabilities};
use crate::graph::{Connection, Graph, Kind, Node};
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};

/// The engine's channel ceiling, as in `Graph::validate`.
const MAX_CHANNELS: usize = 64;

const LOOPBACK_CHANNEL: &str = "Its current channel is a loopback on this device and could feed the output back. To use it anyway, disconnect this input, switch devices, then connect it again.";
const LOOPBACK_ENDPOINT: &str = "This device may record what the computer plays, which can cause feedback. Choose a channel only if you want that.";

/// What makes a node move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    /// The device cannot serve its channels.
    Layout,
    /// That, or an input would start to feed an output from a loopback.
    /// `endpoint` means that the whole input device is one.
    Switch { endpoint: bool },
}

/// One place a node can move to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub binding: DeviceBinding,
    /// For example "stereo 1 + 2  Left / Right".
    pub label: String,
}

/// An input or output that has to move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    pub name: String,
    /// [`Kind::Input`] or [`Kind::Output`].
    pub kind: Kind,
    /// The channels in the patch, counted from 1: "17 + 18".
    pub current: String,
    /// Same shape (mono or stereo) first, then by channel.
    pub choices: Vec<Choice>,
    /// Index into `choices`. `None` needs a decision from the user.
    pub selected: Option<usize>,
    stereo: bool,
    /// Why this input needs care on the new device.
    caution: Option<&'static str>,
}

impl Row {
    /// Names the whole row, for its heading and for screen readers.
    pub fn title(&self) -> String {
        let kind = if self.kind == Kind::Input {
            "input"
        } else {
            "output"
        };
        format!("{} · {kind}, was channel {}", self.name, self.current)
    }

    pub fn binding(&self) -> Option<&DeviceBinding> {
        self.choices.get(self.selected?).map(|c| &c.binding)
    }

    /// Why the input must not simply stay, even before anything is selected,
    /// or else what the selected choice does to the sound.
    pub fn note(&self) -> Option<&'static str> {
        if self.caution.is_some() {
            return self.caution;
        }
        let stereo = self.binding()?.channels.len() == 2;
        match (self.stereo, stereo, self.kind) {
            (true, false, Kind::Input) => Some("One channel will feed both left and right."),
            (true, false, _) => {
                Some("Left and right will be mixed into one channel, which can be louder.")
            }
            _ => None,
        }
    }
}

/// See the [module documentation](self).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    check: Check,
    device: String,
    rows: Vec<Row>,
    blocked: Option<String>,
}

impl Plan {
    /// For the device the patch already runs on: only bindings that the device
    /// cannot serve have to move.
    pub fn new(graph: &Graph, caps: &DeviceCapabilities) -> Self {
        Self::build(graph, caps, Check::Layout)
    }

    /// For a device the patch was not set up on. Inputs that fit must also move
    /// if their channel is a loopback there and they reach an output.
    ///
    /// `input_name` is the display name of the input endpoint, for example
    /// "Stereo Mix (Realtek Audio)". If that names a loopback, every input that
    /// reaches an output is listed and can keep its channel, but only when the
    /// user selects it: such an endpoint may record a different output device.
    pub fn for_switch(graph: &Graph, caps: &DeviceCapabilities, input_name: Option<&str>) -> Self {
        let endpoint = input_name.is_some_and(is_loopback_endpoint);
        Self::build(graph, caps, Check::Switch { endpoint })
    }

    fn build(graph: &Graph, caps: &DeviceCapabilities, check: Check) -> Self {
        let mut rows = plan_side(graph, Kind::Input, &caps.input_channel_names, check);
        let outputs = plan_side(graph, Kind::Output, &caps.output_channel_names, check);
        rows.extend(outputs);
        Self {
            check,
            device: caps.catalog_id.clone(),
            blocked: find_blocker(&rows, caps),
            rows,
        }
    }

    /// Whether the patch can be used on the device as it is.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Inputs, then outputs, each in the order of their old channels.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Picks `row.choices[choice]`. Returns `false`, changing nothing, if there
    /// is no such row or choice. Other rows never move in response: a clash is
    /// reported by [`Plan::conflict`].
    pub fn select(&mut self, id: &str, choice: usize) -> bool {
        let row = self.rows.iter_mut().find(|row| row.id == id);
        let Some(row) = row.filter(|row| choice < row.choices.len()) else {
            return false;
        };
        row.selected = Some(choice);
        true
    }

    /// Another output in this plan that is set to one of the same channels.
    pub fn conflict(&self, row: &Row) -> Option<&Row> {
        let own = &row.binding().filter(|_| row.kind == Kind::Output)?.channels;
        self.rows.iter().find(|other| {
            other.id != row.id
                && other.kind == Kind::Output
                && other
                    .binding()
                    .is_some_and(|b| b.channels.iter().any(|c| own.contains(c)))
        })
    }

    /// Why no selection can work on this device, and what to do about it.
    pub fn blocked(&self) -> Option<&str> {
        self.blocked.as_deref()
    }

    /// The first thing that stops [`Plan::apply`], or `None` when it is ready.
    pub fn problem(&self) -> Option<String> {
        if self.blocked.is_some() {
            return self.blocked.clone();
        }
        if let Some(row) = self.rows.iter().find(|row| row.binding().is_none()) {
            return Some(format!("Choose a channel for “{}”.", row.name));
        }
        self.rows.iter().find_map(|row| {
            let other = self.conflict(row)?;
            Some(format!(
                "“{}” and “{}” use the same output channel. Move one of them.",
                row.name, other.name
            ))
        })
    }

    /// Returns `graph` with the selected channels. Pass the current graph, not
    /// a copy from when the plan was made: recent plug-in state is kept, and
    /// the plan is worked out again, with the checks it was made with, to make
    /// sure its choices still hold.
    ///
    /// Entitlement is not checked here; run `Graph::validate` as for any edit.
    pub fn apply(&self, graph: &Graph, caps: &DeviceCapabilities) -> Result<Graph, String> {
        let mut fresh = Plan::build(graph, caps, self.check);
        for (row, reviewed) in fresh.rows.iter_mut().zip(&self.rows) {
            row.selected = reviewed.selected;
        }
        if fresh != *self {
            return Err("The patch or the device changed. Review the channels again.".into());
        }
        if let Some(problem) = self.problem() {
            return Err(problem);
        }

        // All at once, because one node may take a channel another is leaving.
        let mut next = graph.clone();
        for row in &self.rows {
            if let Some(node) = next.node_mut(&row.id) {
                node.binding = row.binding().cloned();
            }
        }
        for cable in graph.connections.iter().filter(|cable| !cable.midi) {
            let (old, new) = (widths(graph, cable), widths(&next, cable));
            if old != new {
                let pairs = resize(graph.channel_pairs(cable), old.0, new.0, old.1);
                let pairs = flip(resize(flip(pairs), old.1, new.1, new.0));
                next.set_channel_pairs(&cable.source, &cable.target, &pairs)?;
            }
        }
        debug_assert!(Plan::new(&next, caps).is_empty());
        Ok(next)
    }
}

/// Rows for one direction of the device.
fn plan_side(graph: &Graph, kind: Kind, names: &[String], check: Check) -> Vec<Row> {
    let names = &names[..names.len().min(MAX_CHANNELS)];
    let input = kind == Kind::Input;
    let switching = check != Check::Layout;
    let endpoint = check == Check::Switch { endpoint: true };
    let loops = |c: u32| input && (endpoint || is_loopback(&names[c as usize]));
    let newly_loops = |node: &Node| {
        switching && channels(node).iter().any(|&c| loops(c)) && reaches_output(graph, &node.id)
    };

    // Nodes that fit keep their channels. If two outputs claim one channel,
    // the first in the patch keeps it.
    let mut held = BTreeSet::new();
    let (mut staying, mut moving) = (Vec::new(), Vec::new());
    for node in graph.nodes.iter().filter(|node| node.kind == kind) {
        let own = channels(node);
        if fits(node, names.len())
            && (input || !own.iter().any(|c| held.contains(c)))
            && !newly_loops(node)
        {
            held.extend(own.iter().copied());
            staying.push(node);
        } else {
            moving.push(node);
        }
    }
    // Old channel order, and a stereo pair before the single channels in it.
    moving.sort_by_key(|node| {
        let own = channels(node);
        let first = own.first().copied().unwrap_or_default();
        (first / 2, Reverse(own.len()), first)
    });

    let free: BTreeSet<u32> = (0..names.len() as u32)
        .filter(|c| !held.contains(c) && !loops(*c))
        .collect();
    // On a new device, no input follows another one onto a loopback.
    let shared: BTreeSet<u32> = held
        .iter()
        .copied()
        .filter(|&c| !(switching && loops(c)))
        .collect();
    let mut proposals = propose(&moving, &shared, free, input);

    moving
        .into_iter()
        .map(|node| {
            let feeds_output = input && reaches_output(graph, &node.id);
            let usable = |c: u32| {
                if input {
                    !(feeds_output && is_loopback(&names[c as usize]))
                } else {
                    !held.contains(&c)
                }
            };
            let stereo = channels(node).len() > 1;
            let choices = choices(names, stereo, usable, if input { &staying } else { &[] });
            let selected = proposals
                .remove(node.id.as_str())
                .and_then(|binding| choices.iter().position(|c| c.binding == binding));
            let caution = if !feeds_output {
                None
            } else if endpoint {
                Some(LOOPBACK_ENDPOINT)
            } else if fits(node, names.len()) {
                Some(LOOPBACK_CHANNEL) // The only reason for it to move.
            } else {
                None
            };
            Row {
                id: node.id.clone(),
                name: node.name.clone(),
                kind,
                current: match channels(node) {
                    [] => "unset".into(),
                    own => numbers(own),
                },
                choices,
                selected,
                stereo,
                caution,
            }
        })
        .collect()
}

/// A safe channel for each moving node, by node id, as far as there are any.
/// Inputs may join a node that stays only on the `shared` channels.
fn propose<'a>(
    moving: &[&'a Node],
    shared: &BTreeSet<u32>,
    free: BTreeSet<u32>,
    input: bool,
) -> HashMap<&'a str, DeviceBinding> {
    // Inputs that already listen to the same channel keep doing so. Only the
    // first of them needs a channel of its own; `moved` maps old to new.
    let mut claimed = shared.clone();
    let (leaders, followers): (Vec<&Node>, Vec<&Node>) = moving.iter().copied().partition(|node| {
        let own = channels(node);
        let alone = !input || !own.iter().any(|c| claimed.contains(c));
        claimed.extend(own.iter().copied());
        alone
    });
    let mut moved: HashMap<u32, u32> = shared.iter().map(|&c| (c, c)).collect();
    let mut proposals = HashMap::new();
    let wide: Vec<bool> = leaders.iter().map(|n| channels(n).len() > 1).collect();
    for (node, binding) in leaders.into_iter().zip(allocate(&wide, free)) {
        if let Some(binding) = binding {
            let own = channels(node).iter().copied();
            moved.extend(own.zip(binding.channels.iter().copied()));
            proposals.insert(node.id.as_str(), binding);
        }
    }
    for node in followers {
        let own = channels(node).iter();
        let new: Vec<u32> = own.filter_map(|c| moved.get(c).copied()).collect();
        let binding = match new[..] {
            [left, right] if left % 2 == 0 && right == left + 1 => {
                DeviceBinding::stereo([left, right])
            }
            [first, ..] => DeviceBinding::mono(first),
            [] => continue,
        };
        proposals.insert(node.id.as_str(), binding);
    }
    proposals
}

/// Gives each request channels of its own, lowest first. Stereo requests stay
/// stereo as long as that does not leave another request with nothing.
fn allocate(stereo: &[bool], mut free: BTreeSet<u32>) -> Vec<Option<DeviceBinding>> {
    let mut spare = free.len().saturating_sub(stereo.len());
    let mut given = vec![None; stereo.len()];
    for (slot, _) in given.iter_mut().zip(stereo).filter(|(_, stereo)| **stereo) {
        let pair = free
            .iter()
            .copied()
            .find(|left| left % 2 == 0 && free.contains(&(left + 1)));
        let Some(left) = pair.filter(|_| spare > 0) else {
            break;
        };
        spare -= 1;
        free.remove(&left);
        free.remove(&(left + 1));
        *slot = Some(DeviceBinding::stereo([left, left + 1]));
    }
    for slot in given.iter_mut().filter(|slot| slot.is_none()) {
        *slot = free.pop_first().map(DeviceBinding::mono);
    }
    given
}

/// Every pair and every single channel, so at most 1.5 per device channel.
/// Rows are independent: clashes between them are checked, not enumerated.
fn choices(
    names: &[String],
    stereo_first: bool,
    usable: impl Fn(u32) -> bool,
    sharing: &[&Node],
) -> Vec<Choice> {
    let count = names.len() as u32;
    let pairs = (0..count / 2).map(|n| DeviceBinding::stereo([2 * n, 2 * n + 1]));
    let singles = (0..count).map(DeviceBinding::mono);
    let mut all: Vec<DeviceBinding> = pairs.chain(singles).collect();
    if !stereo_first {
        all.rotate_left(count as usize / 2);
    }
    all.into_iter()
        .filter(|binding| binding.channels.iter().all(|&c| usable(c)))
        .map(|binding| {
            let named: Vec<&str> = binding
                .channels
                .iter()
                .map(|&c| names[c as usize].as_str())
                .collect();
            let mode = if named.len() == 2 { "stereo" } else { "mono" };
            let mut label = format!(
                "{mode} {}  {}",
                numbers(&binding.channels),
                named.join(" / ")
            );
            let users: Vec<String> = sharing
                .iter()
                .filter(|node| channels(node).iter().any(|c| binding.channels.contains(c)))
                .map(|node| format!("“{}”", node.name))
                .collect();
            if !users.is_empty() {
                label.push_str(&format!(" · also used by {}", users.join(", ")));
            }
            Choice { binding, label }
        })
        .collect()
}

/// Explains a plan that no selection can complete. `rows` must still have
/// their initial selection.
fn find_blocker(rows: &[Row], caps: &DeviceCapabilities) -> Option<String> {
    if let Some(row) = rows
        .iter()
        .find(|row| row.kind == Kind::Input && row.choices.is_empty())
    {
        return Some(if caps.input_channel_names.is_empty() {
            "This device has no input channels. Choose another device.".into()
        } else {
            format!(
                "The only inputs on this device are loopback channels, which would feed its output back into “{}”. Choose another device.",
                row.name
            )
        });
    }
    // Each output needs a channel of its own, and `allocate` only leaves one
    // out when there are fewer free channels than outputs.
    let left_out: Vec<String> = rows
        .iter()
        .filter(|row| row.kind == Kind::Output && row.selected.is_none())
        .map(|row| format!("“{}”", row.name))
        .collect();
    if left_out.is_empty() {
        None
    } else if caps.output_channel_names.is_empty() {
        Some("This device has no output channels. Choose another device.".into())
    } else {
        Some(format!(
            "This device has no output channel left for {}. In the patch, connect what feeds it to another output and remove it, or choose a device with more output channels.",
            left_out.join(", ")
        ))
    }
}

/// Reroutes one end of a cable whose node goes from `before` to `after`
/// channels, so that nothing it carried goes silent. Pairs are
/// `(this end, other end)`.
fn resize(pairs: Vec<(u32, u32)>, before: u32, after: u32, other_width: u32) -> Vec<(u32, u32)> {
    if before == after {
        return pairs;
    }
    if before != 1 {
        // Narrower: the lost channel joins the one that remains.
        let last = after.saturating_sub(1);
        return pairs.into_iter().map(|(c, o)| (c.min(last), o)).collect();
    }
    let mut others: Vec<u32> = pairs.into_iter().map(|(_, other)| other).collect();
    others.sort_unstable();
    others.dedup();
    if others == [0] && other_width > 1 {
        // The default mono cable reaches only channel 1 of a stereo node
        // (rule V23). Between two stereo nodes it is an ordinary stereo cable.
        others.push(1);
    }
    if let [only] = others[..] {
        return (0..after).map(|c| (c, only)).collect();
    }
    (0..after).cycle().zip(others).collect()
}

fn flip(pairs: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    pairs.into_iter().map(|(a, b)| (b, a)).collect()
}

fn widths(graph: &Graph, cable: &Connection) -> (u32, u32) {
    (
        graph.node(&cable.source).map_or(0, Node::output_channels),
        graph.node(&cable.target).map_or(0, Node::input_channels),
    )
}

fn channels(node: &Node) -> &[u32] {
    match &node.binding {
        Some(binding) => &binding.channels,
        None => &[],
    }
}

fn fits(node: &Node, count: usize) -> bool {
    node.binding.as_ref().is_some_and(|binding| {
        validate_binding_shape(binding).is_ok()
            && binding.channels.iter().all(|&c| (c as usize) < count)
    })
}

/// Channel numbers as people count them: "17 + 18".
fn numbers(channels: &[u32]) -> String {
    let numbers: Vec<String> = channels
        .iter()
        .map(|&c| (u64::from(c) + 1).to_string())
        .collect();
    numbers.join(" + ")
}

/// Whether a driver's channel name says that it records the device's own
/// output. Drivers have no better way to tell.
fn is_loopback(name: &str) -> bool {
    let name = name.to_lowercase();
    [
        "loopback",
        "loop back",
        "stereo mix",
        "wave out mix",
        "what u hear",
        "what you hear",
    ]
    .iter()
    .any(|word| name.contains(word))
}

/// The same for a whole input device, by its Windows name. Only the part before
/// the adapter in "Stereo Mix (Realtek Audio)" says what the endpoint records,
/// and a "Stereo Mixer" is an ordinary input.
pub(crate) fn is_loopback_endpoint(name: &str) -> bool {
    let endpoint = name.split('(').next().unwrap_or_default();
    is_loopback(&endpoint.to_lowercase().replace("mixer", ""))
}

fn reaches_output(graph: &Graph, id: &str) -> bool {
    let mut seen = vec![id];
    let mut next = 0;
    while let Some(&current) = seen.get(next) {
        for cable in graph.connections.iter().filter(|c| c.source == current) {
            let target = cable.target.as_str();
            if graph.node(target).is_some_and(|n| n.kind == Kind::Output) {
                return true;
            }
            if !seen.contains(&target) {
                seen.push(target);
            }
        }
        next += 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::fixture;
    use serde_json::json;

    fn mono(channel: u32) -> DeviceBinding {
        DeviceBinding::mono(channel)
    }

    fn stereo(left: u32) -> DeviceBinding {
        DeviceBinding::stereo([left, left + 1])
    }

    fn device(inputs: usize, outputs: usize) -> DeviceCapabilities {
        let names = |kind: &str, count: usize| (1..=count).map(|n| format!("{kind} {n}")).collect();
        let mut caps = fixture::caps(&fixture::pair("mic", "phones"));
        caps.input_channel_names = names("In", inputs);
        caps.output_channel_names = names("Out", outputs);
        caps
    }

    /// input → plug-in with saved state → output, and the three ids.
    fn chain(input: DeviceBinding, output: DeviceBinding) -> (Graph, [String; 3]) {
        let mut graph = Graph::default();
        let input = graph.add_io(true, input).unwrap();
        let plugin = graph.add_plugin("C:/VST3/EQ.vst3", "EQ").unwrap();
        let output = graph.add_io(false, output).unwrap();
        graph.connect(&input, &plugin).unwrap();
        graph.connect(&plugin, &output).unwrap();
        let node = graph.node_mut(&plugin).unwrap();
        node.set_metadata("state", Some(json!("QUJD")));
        node.bypassed = true;
        (graph, [input, plugin, output])
    }

    /// Unconnected outputs with the given channels, and their ids.
    fn outputs(bindings: &[DeviceBinding]) -> (Graph, Vec<String>) {
        let mut graph = Graph::default();
        let add = |binding: &DeviceBinding| graph.add_io(false, binding.clone()).unwrap();
        let ids = bindings.iter().map(add).collect();
        (graph, ids)
    }

    fn pairs(graph: &Graph, source: &str, target: &str) -> Vec<(u32, u32)> {
        let cable = graph
            .connections
            .iter()
            .find(|c| c.source == source && c.target == target);
        graph.channel_pairs(cable.expect("cable"))
    }

    fn proposed(plan: &Plan) -> Vec<Option<DeviceBinding>> {
        plan.rows().iter().map(|r| r.binding().cloned()).collect()
    }

    fn pick(plan: &mut Plan, id: &str, binding: DeviceBinding) {
        let row = plan.rows().iter().find(|r| r.id == id).expect("row");
        let choice = row.choices.iter().position(|c| c.binding == binding);
        assert!(plan.select(id, choice.expect("choice")));
    }

    #[test]
    fn a_patch_that_fits_is_left_alone() {
        let (graph, _) = chain(stereo(0), stereo(2));
        let plan = Plan::new(&graph, &device(2, 4));
        assert!(plan.is_empty() && plan.problem().is_none());
        assert_eq!(plan.apply(&graph, &device(2, 4)).unwrap(), graph);
    }

    #[test]
    fn voicemeeter_channels_move_to_stereo_headphones() {
        let (graph, [_, _, output]) = chain(stereo(0), stereo(16));
        let caps = device(2, 2);
        let plan = Plan::new(&graph, &caps);
        let [row] = plan.rows() else {
            panic!("only the output moves: {plan:?}")
        };
        assert_eq!(
            (row.id.as_str(), row.current.as_str()),
            (&*output, "17 + 18")
        );
        assert_eq!(row.title(), "Device Output · output, was channel 17 + 18");
        assert_eq!(row.choices[0].label, "stereo 1 + 2  Out 1 / Out 2");
        assert_eq!(row.note(), None);

        let mut expected = graph.clone();
        expected.set_binding(&output, stereo(0)).unwrap();
        let next = plan.apply(&graph, &caps).unwrap();
        assert_eq!(next, expected, "plug-in, state and cables are unchanged");
        next.validate(false, Some(&caps)).unwrap();
    }

    #[test]
    fn stereo_input_on_a_mono_microphone_still_feeds_both_sides() {
        let (graph, [input, plugin, output]) = chain(stereo(0), stereo(0));
        let caps = device(1, 2);
        let plan = Plan::new(&graph, &caps);
        assert_eq!(proposed(&plan), [Some(mono(0))]);
        assert!(plan.rows()[0].note().is_some());

        let next = plan.apply(&graph, &caps).unwrap();
        assert_eq!(pairs(&next, &input, &plugin), [(0, 0), (0, 1)]);
        assert_eq!(pairs(&next, &plugin, &output), [(0, 0), (1, 1)]);
        assert_eq!(next.node(&plugin), graph.node(&plugin));
        next.validate(false, Some(&caps)).unwrap();
    }

    #[test]
    fn both_ends_of_a_direct_cable_can_change() {
        let mut graph = Graph::default();
        let input = graph.add_io(true, stereo(16)).unwrap();
        let output = graph.add_io(false, stereo(16)).unwrap();
        graph.connect(&input, &output).unwrap();
        let caps = device(1, 1);
        let next = Plan::new(&graph, &caps).apply(&graph, &caps).unwrap();
        assert_eq!(pairs(&next, &input, &output), [(0, 0)]);

        // Only the input narrows.
        let caps = device(2, 2);
        let mut plan = Plan::new(&graph, &caps);
        pick(&mut plan, &input, mono(1));
        let next = plan.apply(&graph, &caps).unwrap();
        assert_eq!(pairs(&next, &input, &output), [(0, 0), (0, 1)]);
    }

    #[test]
    fn a_right_channel_cable_survives_a_mono_output() {
        let (mut graph, [_, plugin, output]) = chain(mono(0), stereo(16));
        let caps = device(1, 1);
        let plan = Plan::new(&graph, &caps);
        let next = plan.apply(&graph, &caps).unwrap();
        assert_eq!(pairs(&next, &plugin, &output), [(0, 0), (1, 0)], "summed");

        graph
            .set_channel_pairs(&plugin, &output, &[(1, 1)])
            .unwrap();
        let next = plan.apply(&graph, &caps).unwrap();
        assert_eq!(pairs(&next, &plugin, &output), [(1, 0)]);
    }

    #[test]
    fn resizing_keeps_every_channel_audible() {
        let both = |pairs: &[(u32, u32)], old: (u32, u32), new: (u32, u32)| {
            let source = resize(pairs.to_vec(), old.0, new.0, old.1);
            let mut pairs = flip(resize(flip(source), old.1, new.1, new.0));
            pairs.sort_unstable();
            pairs.dedup();
            pairs
        };
        let straight = [(0, 0), (1, 1)];
        // Narrowing.
        assert_eq!(both(&straight, (2, 2), (1, 2)), [(0, 0), (0, 1)]);
        assert_eq!(both(&straight, (2, 2), (2, 1)), [(0, 0), (1, 0)]);
        assert_eq!(both(&straight, (2, 2), (1, 1)), [(0, 0)]);
        // Widening: the default cable, a spread one and a deliberate one.
        assert_eq!(both(&[(0, 0)], (1, 2), (2, 2)), straight);
        assert_eq!(both(&[(0, 0), (0, 1)], (1, 2), (2, 2)), straight);
        assert_eq!(both(&[(0, 1)], (1, 2), (2, 2)), [(0, 1), (1, 1)]);
        assert_eq!(both(&[(0, 0)], (1, 1), (1, 2)), [(0, 0), (0, 1)]);
        assert_eq!(both(&[(0, 0)], (1, 1), (2, 2)), straight);
        // One end each way.
        assert_eq!(both(&[(0, 0)], (2, 1), (1, 2)), [(0, 0), (0, 1)]);
        assert_eq!(both(&[(0, 0), (0, 1)], (1, 2), (2, 1)), [(0, 0), (1, 0)]);
        // A side-chain pair on a four-channel plug-in.
        assert_eq!(both(&[(0, 2), (0, 3)], (1, 4), (2, 4)), [(0, 2), (1, 3)]);
    }

    #[test]
    fn outputs_share_out_the_channels_in_order() {
        // Listed out of order on purpose.
        let (graph, ids) = outputs(&[mono(20), stereo(18), mono(21), stereo(16)]);
        let plan = Plan::new(&graph, &device(1, 8));
        let order: Vec<&str> = plan.rows().iter().map(|r| r.id.as_str()).collect();
        assert_eq!(order, [&ids[3], &ids[1], &ids[0], &ids[2]]);
        let all = [stereo(0), stereo(2), mono(4), mono(5)].map(Some);
        assert_eq!(proposed(&plan), all);

        // Stereo gives way only as far as needed to seat everyone.
        let plan = Plan::new(&graph, &device(1, 5));
        let all = [stereo(0), mono(2), mono(3), mono(4)].map(Some);
        assert_eq!(proposed(&plan), all);
        assert_eq!(plan.problem(), None);
    }

    #[test]
    fn a_channel_can_pass_from_one_moving_output_to_another() {
        // 3 + 4 half fits. It moves away from channel 3, which the other gets.
        let (graph, ids) = outputs(&[stereo(4), stereo(2)]);
        let caps = device(1, 3);
        let next = Plan::new(&graph, &caps).apply(&graph, &caps).unwrap();
        assert_eq!(next.node(&ids[0]).unwrap().binding, Some(mono(2)));
        assert_eq!(next.node(&ids[1]).unwrap().binding, Some(stereo(0)));
    }

    #[test]
    fn outputs_that_fit_keep_their_channels() {
        let (graph, ids) = outputs(&[mono(0), stereo(16)]);
        let caps = device(1, 4);
        let plan = Plan::new(&graph, &caps);
        assert_eq!(proposed(&plan), [Some(stereo(2))]);
        let offered = |c: u32| {
            let mut choices = plan.rows()[0].choices.iter();
            choices.any(|choice| choice.binding.channels.contains(&c))
        };
        assert!(!offered(0) && offered(1));
        let next = plan.apply(&graph, &caps).unwrap();
        assert_eq!(next.node(&ids[0]), graph.node(&ids[0]));
    }

    #[test]
    fn too_many_outputs_are_reported_with_a_way_out() {
        let (mut graph, ids) = outputs(&[stereo(0), stereo(16)]);
        graph.node_mut(&ids[1]).unwrap().name = "Stream".into();
        let caps = device(1, 2);
        let plan = Plan::new(&graph, &caps);
        assert_eq!(proposed(&plan), [None]);
        let reason = plan.blocked().expect("impossible");
        assert!(reason.contains("“Stream”") && reason.contains("another output"));
        assert_eq!(plan.apply(&graph, &caps).unwrap_err(), reason);

        assert!(Plan::new(&graph, &device(1, 3)).blocked().is_none());
        assert!(Plan::new(&graph, &device(1, 0)).blocked().is_some());
    }

    #[test]
    fn clashing_choices_are_refused_until_resolved() {
        let (graph, ids) = outputs(&[stereo(16), stereo(18)]);
        let caps = device(1, 4);
        let mut plan = Plan::new(&graph, &caps);
        pick(&mut plan, &ids[1], mono(1));
        let [first, second] = plan.rows() else {
            panic!("two rows")
        };
        assert_eq!(plan.conflict(first), Some(second));
        assert_eq!(plan.conflict(second), Some(first));
        assert_eq!(plan.blocked(), None);
        assert_eq!(plan.apply(&graph, &caps).err(), plan.problem());

        pick(&mut plan, &ids[0], stereo(2));
        assert_eq!(plan.problem(), None);
        let next = plan.apply(&graph, &caps).unwrap();
        assert_eq!(next.node(&ids[0]).unwrap().binding, Some(stereo(2)));
        assert_eq!(next.node(&ids[1]).unwrap().binding, Some(mono(1)));

        assert!(!plan.select(&ids[0], usize::MAX) && !plan.select("ghost", 0));
        assert_eq!(plan.problem(), None);
    }

    #[test]
    fn damaged_bindings_are_repaired_too() {
        let (mut graph, ids) = outputs(&[stereo(0), stereo(2), mono(4)]);
        // Two owners for channels 1 + 2, and a pair that is not a pair.
        graph.node_mut(&ids[1]).unwrap().binding = Some(stereo(0));
        graph.node_mut(&ids[2]).unwrap().binding = Some(DeviceBinding::stereo([3, 4]));
        let caps = device(1, 6);
        let next = Plan::new(&graph, &caps).apply(&graph, &caps).unwrap();
        let bindings = ids.iter().map(|id| next.node(id).unwrap().binding.clone());
        let expected = [stereo(0), stereo(2), stereo(4)].map(Some);
        assert_eq!(bindings.collect::<Vec<_>>(), expected);
    }

    #[test]
    fn inputs_on_the_same_channel_stay_together() {
        let mut graph = Graph::default();
        let pair = graph.add_io(true, stereo(16)).unwrap();
        let right = graph.add_io(true, mono(17)).unwrap();
        let again = graph.add_io(true, stereo(16)).unwrap();
        let plan = Plan::new(&graph, &device(4, 2));
        let binding = |id: &str| {
            let row = plan.rows().iter().find(|r| r.id == id).unwrap();
            row.binding().cloned()
        };
        assert_eq!(binding(&pair), Some(stereo(0)));
        assert_eq!(binding(&again), Some(stereo(0)));
        assert_eq!(binding(&right), Some(mono(1)));
    }

    #[test]
    fn a_microphone_enters_a_second_path_only_on_request() {
        let mut graph = Graph::default();
        graph.add_io(true, mono(0)).unwrap();
        let music = graph.add_io(true, stereo(16)).unwrap();
        let caps = device(1, 2);
        let mut plan = Plan::new(&graph, &caps);
        assert_eq!(proposed(&plan), [None]);
        assert_eq!(plan.blocked(), None);
        assert!(plan.apply(&graph, &caps).is_err());
        let label = &plan.rows()[0].choices[0].label;
        assert!(label.ends_with("also used by “Device Input”"), "{label}");

        pick(&mut plan, &music, mono(0));
        let next = plan.apply(&graph, &caps).unwrap();
        assert_eq!(next.node(&music).unwrap().binding, Some(mono(0)));
    }

    #[test]
    fn loopback_never_feeds_an_output() {
        let (graph, [input, plugin, _]) = chain(stereo(16), stereo(0));
        let mut caps = device(4, 2);
        for name in &mut caps.input_channel_names[..2] {
            *name = format!("Loopback {name}");
        }
        let plan = Plan::new(&graph, &caps);
        assert_eq!(proposed(&plan), [Some(stereo(2))]);
        assert_eq!(plan.rows()[0].choices.len(), 3);

        caps.input_channel_names.truncate(2);
        let plan = Plan::new(&graph, &caps);
        assert!(plan.blocked().unwrap().contains("loopback"));

        // Without a way out it is only a source, so it may be chosen.
        let mut graph = graph;
        assert!(graph.disconnect(&input, &plugin));
        let mut plan = Plan::new(&graph, &caps);
        assert_eq!((plan.blocked(), proposed(&plan)), (None, vec![None]));
        pick(&mut plan, &input, stereo(0));
        assert!(plan.apply(&graph, &caps).is_ok());
    }

    /// Four inputs, of which 3 + 4 are a loopback, and two outputs.
    fn loopback_device() -> DeviceCapabilities {
        let mut caps = device(4, 2);
        for name in &mut caps.input_channel_names[2..] {
            *name = format!("Loopback {name}");
        }
        caps
    }

    #[test]
    fn a_switch_reviews_a_loopback_that_fits() {
        let (graph, [input, plugin, _]) = chain(stereo(2), stereo(0));
        let caps = loopback_device();
        assert!(Plan::new(&graph, &caps).is_empty(), "chosen on this device");

        let plan = Plan::for_switch(&graph, &caps, None);
        assert_eq!(proposed(&plan), [Some(stereo(0))]);
        let row = &plan.rows()[0];
        assert!(row.id == input && row.note().unwrap().contains("loopback"));
        assert_eq!(row.choices.len(), 3, "only channels 1 and 2");

        let next = plan.apply(&graph, &caps).unwrap();
        let mut expected = graph.clone();
        expected.set_binding(&input, stereo(0)).unwrap();
        assert_eq!(next, expected);
        next.validate(false, Some(&caps)).unwrap();
        assert!(Plan::for_switch(&next, &caps, None).is_empty());

        // Nothing to review without a path to an output.
        let mut cut = graph.clone();
        assert!(cut.disconnect(&input, &plugin));
        assert!(Plan::for_switch(&cut, &caps, None).is_empty());
    }

    #[test]
    fn a_switch_without_a_loopback_only_checks_the_layout() {
        let name = Some("Microphone (USB Audio Device)");
        let (graph, _) = chain(stereo(2), stereo(0));
        let plan = Plan::for_switch(&graph, &device(4, 2), name);
        assert!(plan.is_empty());
        assert_eq!(plan.apply(&graph, &device(4, 2)).unwrap(), graph);

        let (graph, _) = chain(stereo(16), stereo(16));
        for caps in [device(1, 2), device(4, 2), loopback_device()] {
            let switch = Plan::for_switch(&graph, &caps, name);
            assert_eq!(switch.rows(), Plan::new(&graph, &caps).rows());
        }
    }

    #[test]
    fn a_switch_never_picks_a_loopback_or_a_second_path() {
        // Channels 1 + 2 are taken, so the user has to decide.
        let (mut graph, [_, plugin, _]) = chain(stereo(2), stereo(0));
        let microphone = graph.add_io(true, stereo(0)).unwrap();
        graph.connect(&microphone, &plugin).unwrap();
        let caps = loopback_device();
        let plan = Plan::for_switch(&graph, &caps, None);
        assert_eq!((plan.blocked(), proposed(&plan)), (None, vec![None]));
        assert!(plan.rows()[0].note().is_some());
        assert!(plan.apply(&graph, &caps).is_err());

        // An unconnected input may stay on the loopback, but the live one that
        // shared its channels does not follow it there.
        let (mut graph, [live, _, _]) = chain(stereo(2), stereo(0));
        let idle = graph.add_io(true, stereo(2)).unwrap();
        let plan = Plan::for_switch(&graph, &caps, None);
        assert_eq!(proposed(&plan), [Some(stereo(0))]);
        let next = plan.apply(&graph, &caps).unwrap();
        assert_eq!(next.node(&live).unwrap().binding, Some(stereo(0)));
        assert_eq!(next.node(&idle), graph.node(&idle));
    }

    #[test]
    fn a_loopback_endpoint_needs_an_explicit_choice() {
        let name = Some("Stereo Mix (Realtek(R) Audio)");
        let caps = device(2, 2);
        for old in [stereo(0), stereo(16)] {
            let (graph, [input, _, _]) = chain(old, stereo(0));
            let mut plan = Plan::for_switch(&graph, &caps, name);
            assert_eq!((plan.blocked(), proposed(&plan)), (None, vec![None]));
            assert!(plan.rows()[0].note().unwrap().contains("feedback"));
            assert!(plan.apply(&graph, &caps).is_err());

            pick(&mut plan, &input, stereo(0));
            let next = plan.apply(&graph, &caps).unwrap();
            assert_eq!(next.node(&input).unwrap().binding, Some(stereo(0)));
        }
    }

    #[test]
    fn endpoint_names_are_read_without_the_adapter() {
        for name in [
            "Stereo Mix (Realtek(R) Audio)",
            "What U Hear (Sound Blaster Z)",
            "Loopback 1 + 2 (Focusrite USB Audio)",
            "LOOPBACK",
        ] {
            assert!(is_loopback_endpoint(name), "{name}");
        }
        for name in [
            "Microphone (USB Audio Device)",
            "Microphone (Loopback Studio)",
            "Line (USB Stereo Mixer)",
            "Stereo Mixer (USB Audio)",
            "",
        ] {
            assert!(!is_loopback_endpoint(name), "{name}");
        }
    }

    #[test]
    fn apply_repeats_the_checks_of_a_switch() {
        // Reviewed while the loopback input was still unconnected.
        let (graph, [input, plugin, _]) = chain(stereo(2), stereo(16));
        let mut cut = graph.clone();
        assert!(cut.disconnect(&input, &plugin));
        let caps = loopback_device();
        let plan = Plan::for_switch(&cut, &caps, None);
        assert_eq!(plan.rows().len(), 1, "only the output");
        assert!(plan.apply(&cut, &caps).is_ok());
        let error = plan.apply(&graph, &caps).unwrap_err();
        assert!(error.contains("Review"), "{error}");
        assert!(Plan::new(&cut, &caps).apply(&graph, &caps).is_ok());
    }

    #[test]
    fn a_stale_plan_is_refused() {
        let (graph, [input, plugin, output]) = chain(stereo(0), stereo(16));
        let caps = device(2, 4);
        let plan = Plan::new(&graph, &caps);
        let stale = |graph: &Graph, caps: &DeviceCapabilities| {
            let error = plan.apply(graph, caps).unwrap_err();
            assert!(error.contains("Review"), "{error}");
        };

        let mut rebound = graph.clone();
        rebound.set_binding(&output, stereo(18)).unwrap();
        stale(&rebound, &caps);
        let mut taken = graph.clone();
        taken.add_io(false, stereo(0)).unwrap();
        stale(&taken, &caps);
        stale(&graph, &device(2, 2));
        stale(&graph, &device(1, 4));
        let mut other = caps.clone();
        other.catalog_id = "another device".into();
        stale(&graph, &other);

        // Edits elsewhere do not matter, and the newest state is kept.
        let mut edited = graph.clone();
        let node = edited.node_mut(&plugin).unwrap();
        node.set_metadata("state", Some(json!("TkVX")));
        edited.node_mut(&input).unwrap().muted = true;
        let next = plan.apply(&edited, &caps).unwrap();
        assert_eq!(next.node(&plugin), edited.node(&plugin));
        assert_eq!(next.node(&input), edited.node(&input));
    }

    #[test]
    fn choices_grow_with_the_device_and_not_with_the_patch() {
        let bindings: Vec<DeviceBinding> = (32..48).map(|n| stereo(2 * n)).collect();
        let (graph, _) = outputs(&bindings);
        let caps = device(1, 80);
        let plan = Plan::new(&graph, &caps);
        assert_eq!(plan.rows().len(), 16);
        assert!(plan.rows().iter().all(|row| row.choices.len() == 96));
        assert_eq!(plan, Plan::new(&graph, &caps), "deterministic");
        assert_eq!(plan.problem(), None);
    }
}
