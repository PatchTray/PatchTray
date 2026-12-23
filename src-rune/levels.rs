//! Live engine load and signal levels for the native UI.
//!
//! The engine measures audio at the device: one peak and RMS per hardware
//! channel (kind 18). Input and output nodes therefore have real levels, found
//! through their channel binding. Plug-in nodes do not. What a plug-in reports
//! (kind 15) is its own read-only parameters, which may be gain reduction or a
//! tuner, so they are exposed as they are and never passed off as a level.
//!
//! The engine only sends a frame when something changed, and none at all once
//! audio stops. The last frame is thus current while audio runs and must be
//! hidden when it does not, or a dead session would look alive.

use serde_json::{Map, Value};
use std::collections::HashMap;

const EVENT_TELEMETRY: u32 = 3;
const EVENT_DEVICE_STATE: u32 = 7;
const EVENT_PLUGIN_METERS: u32 = 15;
const EVENT_IO_METERS: u32 = 18;
const EVENT_PARAM_DISCOVERY: u32 = 23;

/// `safety_limits::kDeviceChannelsPerDirection`.
const MAX_CHANNELS: usize = 64;
/// `safety_limits::kGraphNodes`.
const MAX_NODES: usize = 128;
/// `safety_limits::kPluginParameters`.
const MAX_METERS: usize = 4096;

/// Reported for digital silence, so levels stay finite for layout and easing.
pub const SILENCE_DB: f32 = -120.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Input,
    Output,
}

/// Linear amplitude; 1.0 is full scale.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Level {
    pub peak: f32,
    pub rms: f32,
    /// The peak reached full scale in this frame. See also
    /// [`Levels::clipped`], which holds.
    pub clipped: bool,
}

impl Level {
    pub fn peak_db(&self) -> f32 {
        to_db(self.peak)
    }

    pub fn rms_db(&self) -> f32 {
        to_db(self.rms)
    }

    fn loudest(levels: impl Iterator<Item = Level>) -> Option<Level> {
        levels.reduce(|a, b| Level {
            peak: a.peak.max(b.peak),
            rms: a.rms.max(b.rms),
            clipped: a.clipped || b.clipped,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Channel {
    /// Zero-based hardware channel.
    pub channel: u32,
    pub level: Level,
}

/// Engine load, averaged by the engine over its reporting interval.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stats {
    /// Fraction of the block deadline spent processing; 1.0 is all of it.
    pub cpu_load: f64,
    pub peak_load: f64,
    pub headroom_us: f64,
    /// An audio dropout happened in this interval.
    pub xrun: bool,
    /// Dropouts this session, from either cause.
    pub xrun_count: u64,
    /// Dropouts because processing missed its deadline.
    pub dsp_xrun_count: u64,
    /// Dropouts reported by the driver; `None` if it cannot report them.
    pub device_xrun_count: Option<u64>,
    pub callback_count: u64,
}

impl Stats {
    fn parse(event: &Map<String, Value>) -> Option<Self> {
        let number = |key: &str| event.get(key)?.as_f64().filter(|n| n.is_finite());
        let count = |key: &str| event.get(key)?.as_u64();
        Some(Self {
            cpu_load: number("cpu_load")?,
            peak_load: number("peak_load")?,
            headroom_us: number("headroom_us")?,
            xrun: event.get("xrun")?.as_bool()?,
            xrun_count: count("xrun_count")?,
            dsp_xrun_count: count("dsp_xrun_count")?,
            device_xrun_count: count("device_xrun_count"),
            callback_count: count("callback_count")?,
        })
    }
}

/// Latest value of one read-only plug-in parameter.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginMeter {
    pub param_id: u32,
    /// Normalized, `0.0..=1.0`. Its meaning is up to the plug-in.
    pub value: f64,
    pub display: String,
}

/// What a graph node is, as far as metering is concerned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Binding {
    /// Zero-based hardware channels.
    Input(Vec<u32>),
    Output(Vec<u32>),
    Plugin,
}

#[derive(Debug, Default)]
pub struct Levels {
    generation: u64,
    inputs: Vec<Channel>,
    outputs: Vec<Channel>,
    input_clipped: bool,
    output_clipped: bool,
    stats: Option<Stats>,
    /// Audio stopped; levels are hidden until it demonstrably runs again.
    stopped: bool,
    /// Callback count of the first telemetry seen while stopped.
    stopped_callbacks: Option<u64>,
    bindings: HashMap<String, Binding>,
    meters: HashMap<String, Vec<PluginMeter>>,
}

impl Levels {
    /// Feeds one engine event. Returns whether anything visible changed, not
    /// whether the kind was recognised, so other consumers must still see the
    /// event.
    pub fn ingest(&mut self, kind: u32, message: &str) -> bool {
        if !matches!(
            kind,
            EVENT_TELEMETRY
                | EVENT_DEVICE_STATE
                | EVENT_PLUGIN_METERS
                | EVENT_IO_METERS
                | EVENT_PARAM_DISCOVERY
        ) {
            return false;
        }
        let Ok(Value::Object(mut event)) = serde_json::from_str::<Value>(message) else {
            return false;
        };
        match kind {
            EVENT_TELEMETRY => self.telemetry(&event),
            EVENT_DEVICE_STATE => self.device_state(&event),
            EVENT_IO_METERS => self.io_meters(&event),
            EVENT_PLUGIN_METERS => self.plugin_meters_event(&mut event),
            _ => {
                // The plug-in was replaced or unloaded.
                event.get("status").and_then(Value::as_str) == Some("invalidated")
                    && node_id(&event).is_some_and(|id| self.meters.remove(id).is_some())
            }
        }
    }

    /// Declares every node in the graph, replacing the previous set. Until a
    /// node is bound it has no level.
    pub fn bind(&mut self, nodes: impl IntoIterator<Item = (String, Binding)>) {
        self.bindings = nodes.into_iter().take(MAX_NODES).collect();
        let bindings = &self.bindings;
        self.meters
            .retain(|id, _| bindings.get(id) == Some(&Binding::Plugin));
    }

    /// Peak of an input or output node in dBFS, across its channels. `None`
    /// when there is no measurement: audio is stopped, the channels are not
    /// active, or the node is a plug-in.
    pub fn db(&self, id: &str) -> Option<f32> {
        self.level(id).map(|level| level.peak_db())
    }

    /// Loudest peak and RMS across an input or output node's channels.
    pub fn level(&self, id: &str) -> Option<Level> {
        Level::loudest(self.node_channels(id).map(|c| c.level))
    }

    /// Active channels of an input or output node, for one bar each.
    pub fn node_channels(&self, id: &str) -> impl Iterator<Item = &Channel> {
        let (direction, bound) = match self.bindings.get(id) {
            Some(Binding::Input(channels)) => (Direction::Input, channels.as_slice()),
            Some(Binding::Output(channels)) => (Direction::Output, channels.as_slice()),
            _ => (Direction::Input, &[][..]),
        };
        self.channels(direction)
            .iter()
            .filter(move |c| bound.contains(&c.channel))
    }

    /// Every active hardware channel. Empty while audio is stopped.
    pub fn channels(&self, direction: Direction) -> &[Channel] {
        match direction {
            _ if self.stopped => &[],
            Direction::Input => &self.inputs,
            Direction::Output => &self.outputs,
        }
    }

    /// Loudest peak and RMS over all channels in one direction.
    pub fn master(&self, direction: Direction) -> Option<Level> {
        Level::loudest(self.channels(direction).iter().map(|c| c.level))
    }

    /// Whether any channel has clipped since [`Levels::clear_clipped`].
    pub fn clipped(&self, direction: Direction) -> bool {
        match direction {
            Direction::Input => self.input_clipped,
            Direction::Output => self.output_clipped,
        }
    }

    pub fn clear_clipped(&mut self) {
        self.input_clipped = false;
        self.output_clipped = false;
    }

    /// Engine load. `None` before the first report and while audio is stopped.
    pub fn stats(&self) -> Option<&Stats> {
        self.stats.as_ref()
    }

    /// Read-only parameters a plug-in has reported, ordered by ID.
    pub fn plugin_meters(&self, id: &str) -> &[PluginMeter] {
        self.meters.get(id).map_or(&[], Vec::as_slice)
    }

    fn device_state(&mut self, event: &Map<String, Value>) -> bool {
        let Some(status) = event.get("status").and_then(Value::as_str) else {
            return false;
        };
        let was_stopped = self.stopped;
        if status == "Running" {
            self.resume();
        } else {
            self.stopped = true;
            self.stopped_callbacks = None;
            self.stats = None;
        }
        was_stopped != self.stopped
    }

    fn resume(&mut self) {
        if std::mem::take(&mut self.stopped) {
            // A reopened engine may count generations from the start again.
            self.generation = 0;
        }
    }

    fn telemetry(&mut self, event: &Map<String, Value>) -> bool {
        let Some(stats) = Stats::parse(event) else {
            return false;
        };
        if self.stopped {
            // The engine drains what the last callbacks measured after it
            // announces the stop, so one report proves nothing. Callbacks that
            // keep advancing do: a failed device switch that rolled back, say.
            let first = *self.stopped_callbacks.get_or_insert(stats.callback_count);
            if first == stats.callback_count {
                return false;
            }
            self.resume();
        }
        self.stats.replace(stats) != Some(stats)
    }

    fn io_meters(&mut self, event: &Map<String, Value>) -> bool {
        let Some(generation) = event.get("generation").and_then(Value::as_u64) else {
            return false;
        };
        if generation < self.generation {
            return false;
        }
        let (Some(inputs), Some(outputs)) = (
            channels(event.get("inputs")),
            channels(event.get("outputs")),
        ) else {
            return false;
        };
        self.generation = generation;
        let mut changed = inputs != self.inputs || outputs != self.outputs;
        self.inputs = inputs;
        self.outputs = outputs;
        if self.stopped {
            // Kept, because the engine will not repeat it if it is still
            // accurate once audio resumes.
            return false;
        }
        for (latch, channels) in [
            (&mut self.input_clipped, &self.inputs),
            (&mut self.output_clipped, &self.outputs),
        ] {
            let clipped = *latch || channels.iter().any(|c| c.level.clipped);
            changed |= clipped != *latch;
            *latch = clipped;
        }
        changed
    }

    fn plugin_meters_event(&mut self, event: &mut Map<String, Value>) -> bool {
        let Some(Value::Array(updates)) = event.remove("meters") else {
            return false;
        };
        let Some(id) = node_id(event) else {
            return false;
        };
        let known = self.bindings.is_empty() || self.bindings.get(id) == Some(&Binding::Plugin);
        if !known || (self.meters.len() >= MAX_NODES && !self.meters.contains_key(id)) {
            return false;
        }
        let meters = self.meters.entry(id.to_owned()).or_default();
        let mut changed = false;
        // Events list only the meters that moved, so they merge.
        for update in updates {
            let Some(update) = plugin_meter(update) else {
                continue;
            };
            match meters.binary_search_by_key(&update.param_id, |m| m.param_id) {
                Ok(at) => changed |= std::mem::replace(&mut meters[at], update.clone()) != update,
                Err(at) if meters.len() < MAX_METERS => {
                    meters.insert(at, update);
                    changed = true;
                }
                Err(_) => {}
            }
        }
        changed
    }
}

fn to_db(amplitude: f32) -> f32 {
    if amplitude > 0.0 {
        (20.0 * amplitude.log10()).max(SILENCE_DB)
    } else {
        SILENCE_DB
    }
}

fn node_id(event: &Map<String, Value>) -> Option<&str> {
    event.get("node_id")?.as_str().filter(|id| !id.is_empty())
}

fn channels(section: Option<&Value>) -> Option<Vec<Channel>> {
    let amplitude = |value: Option<&Value>| Some((value?.as_f64()? as f32).max(0.0));
    let section = section?.as_array()?;
    let mut channels: Vec<Channel> = Vec::with_capacity(section.len().min(MAX_CHANNELS));
    for raw in section.iter().take(MAX_CHANNELS) {
        channels.push(Channel {
            channel: raw.get("channel")?.as_u64()?.try_into().ok()?,
            level: Level {
                peak: amplitude(raw.get("peak"))?,
                rms: amplitude(raw.get("rms"))?,
                clipped: raw.get("clipped")?.as_bool()?,
            },
        });
    }
    Some(channels)
}

fn plugin_meter(raw: Value) -> Option<PluginMeter> {
    let Value::Object(mut raw) = raw else {
        return None;
    };
    let value = raw.get("value_norm")?.as_f64()?;
    Some(PluginMeter {
        param_id: raw.get("param_id")?.as_u64()?.try_into().ok()?,
        value: value.clamp(0.0, 1.0),
        display: match raw.remove("plain") {
            Some(Value::String(text)) => text,
            _ => String::new(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exactly what `publish_telemetry` writes.
    fn telemetry(cpu: f64, callbacks: u64) -> String {
        format!(
            r#"{{"cpu_load":{cpu},"headroom_us":2100.5,"peak_load":0.31,"in_peak_l":0.5,"in_peak_r":0.25,"in_rms_l":0.1,"in_rms_r":0.1,"out_peak_l":0,"out_peak_r":0,"out_rms_l":0,"out_rms_r":0,"xrun_count":3,"dsp_xrun_count":3,"device_xrun_count":-1,"callback_count":{callbacks},"xrun":false,"dsp_xrun":false,"device_xrun":false,"arrival_latest_gap_us":2667,"arrival_max_gap_us":2801,"arrival_late_count":0,"rt_boost_requested":false,"rt_boost_status":"off","rt_boost_error":0}}"#
        )
    }

    /// `(channel, peak)` pairs in the `append_io_meter_value` format.
    fn frame(generation: u64, inputs: &[(u32, f64)], outputs: &[(u32, f64)]) -> String {
        let section = |values: &[(u32, f64)]| {
            values
                .iter()
                .map(|(channel, peak)| {
                    let clipped = *peak >= 1.0;
                    format!(
                        r#"{{"channel":{channel},"peak":{peak},"rms":{},"clipped":{clipped}}}"#,
                        peak / 2.0
                    )
                })
                .collect::<Vec<_>>()
                .join(",")
        };
        format!(
            r#"{{"generation":{generation},"inputs":[{}],"outputs":[{}]}}"#,
            section(inputs),
            section(outputs)
        )
    }

    fn device(status: &str) -> String {
        format!(
            r#"{{"status": "{status}", "driver_name": "Interface", "sample_rate": 48000.0, "buffer_size": 128, "session_generation": 4, "retry_delay_ms": null}}"#
        )
    }

    fn bound() -> Levels {
        let mut levels = Levels::default();
        levels.bind([
            ("mic".to_owned(), Binding::Input(vec![3])),
            ("speakers".to_owned(), Binding::Output(vec![2, 3])),
            ("comp".to_owned(), Binding::Plugin),
        ]);
        levels
    }

    fn close(actual: Option<f32>, expected: f32) {
        let actual = actual.expect("a level");
        assert!((actual - expected).abs() < 0.01, "{actual} != {expected}");
    }

    #[test]
    fn telemetry_reports_engine_load() {
        let mut levels = Levels::default();
        assert_eq!(levels.stats(), None, "nothing invented before a report");
        assert!(levels.ingest(3, &telemetry(0.125, 900)));
        assert!(!levels.ingest(3, &telemetry(0.125, 900)));
        let stats = levels.stats().unwrap();
        assert_eq!((stats.cpu_load, stats.peak_load), (0.125, 0.31));
        assert_eq!(stats.headroom_us, 2100.5);
        assert_eq!((stats.xrun_count, stats.device_xrun_count), (3, None));
        assert!(!levels.ingest(3, r#"{"cpu_load":0.9}"#), "incomplete");
        assert_eq!(levels.stats().unwrap().cpu_load, 0.125);
    }

    #[test]
    fn io_nodes_read_the_channels_they_are_bound_to() {
        let mut levels = bound();
        assert_eq!(levels.db("mic"), None);
        assert!(levels.ingest(18, &frame(7, &[(0, 0.9), (3, 0.5)], &[(2, 0.1), (3, 0.25)])));
        close(levels.db("mic"), -6.02);
        close(levels.db("speakers"), -12.04);
        close(levels.level("speakers").map(|l| l.rms_db()), -18.06);
        close(levels.master(Direction::Input).map(|l| l.peak_db()), -0.915);
        let bars: Vec<u32> = levels
            .node_channels("speakers")
            .map(|c| c.channel)
            .collect();
        assert_eq!(bars, [2, 3]);
        assert_eq!(levels.db("unknown"), None);

        // The device no longer has channel 3 open.
        levels.ingest(18, &frame(8, &[(0, 0.9)], &[]));
        assert_eq!(levels.db("mic"), None);
    }

    #[test]
    fn silence_is_a_finite_measurement() {
        let mut levels = bound();
        levels.ingest(18, &frame(1, &[(3, 0.0)], &[(2, 1e-9), (3, 0.0)]));
        assert_eq!(levels.db("mic"), Some(SILENCE_DB));
        assert_eq!(levels.db("speakers"), Some(SILENCE_DB));
    }

    #[test]
    fn older_generations_and_malformed_frames_are_dropped() {
        let mut levels = bound();
        levels.ingest(18, &frame(7, &[(3, 0.5)], &[]));
        assert!(!levels.ingest(18, &frame(6, &[(3, 0.9)], &[])));
        assert!(!levels.ingest(
            18,
            r#"{"generation":8,"inputs":[{"channel":3}],"outputs":[]}"#
        ));
        assert!(!levels.ingest(18, "{"));
        close(levels.db("mic"), -6.02);
    }

    #[test]
    fn clipping_latches_until_cleared() {
        let mut levels = bound();
        levels.ingest(18, &frame(1, &[(3, 0.5)], &[(2, 1.1)]));
        levels.ingest(18, &frame(1, &[(3, 0.5)], &[(2, 0.2)]));
        assert!(!levels.level("speakers").unwrap().clipped);
        assert!(levels.clipped(Direction::Output));
        assert!(!levels.clipped(Direction::Input));
        levels.clear_clipped();
        assert!(!levels.clipped(Direction::Output));
    }

    #[test]
    fn a_stopped_session_has_no_levels() {
        let mut levels = bound();
        levels.ingest(7, &device("Running"));
        levels.ingest(3, &telemetry(0.2, 100));
        levels.ingest(18, &frame(7, &[(3, 0.5)], &[]));

        assert!(levels.ingest(7, &device("Disconnected")));
        // Still queued from the final callbacks before the interruption.
        assert!(!levels.ingest(18, &frame(7, &[(3, 0.8)], &[])));
        assert!(!levels.ingest(3, &telemetry(0.2, 101)));
        assert_eq!(levels.db("mic"), None);
        assert_eq!(levels.stats(), None);
        assert_eq!(levels.master(Direction::Input), None);

        assert!(levels.ingest(7, &device("Running")));
        levels.ingest(18, &frame(2, &[(3, 0.25)], &[]));
        close(levels.db("mic"), -12.04);
    }

    #[test]
    fn advancing_callbacks_prove_a_failed_switch_rolled_back() {
        let mut levels = bound();
        levels.ingest(18, &frame(7, &[(3, 0.5)], &[]));
        levels.ingest(7, &device("Error"));
        assert!(!levels.ingest(3, &telemetry(0.2, 100)));
        assert_eq!(levels.db("mic"), None);
        assert!(levels.ingest(3, &telemetry(0.2, 112)));
        // The engine does not resend an unchanged frame.
        close(levels.db("mic"), -6.02);
    }

    #[test]
    fn plugin_meters_merge_and_are_not_levels() {
        let mut levels = bound();
        assert!(levels.ingest(
            15,
            r#"{"node_id": "comp", "meters": [{"param_id": 9, "value_norm": 0.25, "plain": "-3.2 dB"}, {"param_id": 4, "value_norm": 1.0, "plain": "On"}]}"#
        ));
        assert!(levels.ingest(
            15,
            r#"{"node_id": "comp", "meters": [{"param_id": 9, "value_norm": 0.5, "plain": "-6.4 dB"}]}"#
        ));
        let meters: Vec<_> = levels
            .plugin_meters("comp")
            .iter()
            .map(|m| (m.param_id, m.value, m.display.as_str()))
            .collect();
        assert_eq!(meters, [(4, 1.0, "On"), (9, 0.5, "-6.4 dB")]);
        assert_eq!(levels.db("comp"), None, "gain reduction is not a level");

        assert!(!levels.ingest(
            15,
            r#"{"node_id": "gone", "meters": [{"param_id": 1, "value_norm": 0.5, "plain": ""}]}"#
        ));
        assert!(levels.ingest(
            23,
            r#"{"node_id": "comp", "plugin_generation": "12", "catalog_revision": 1, "status": "invalidated", "phase": "catalog"}"#
        ));
        assert!(levels.plugin_meters("comp").is_empty());
    }

    #[test]
    fn rebinding_drops_removed_nodes() {
        let mut levels = bound();
        levels.ingest(18, &frame(1, &[(0, 0.5), (3, 0.1)], &[]));
        levels.ingest(
            15,
            r#"{"node_id": "comp", "meters": [{"param_id": 1, "value_norm": 0.5, "plain": ""}]}"#,
        );
        levels.bind([("mic".to_owned(), Binding::Input(vec![0]))]);
        close(levels.db("mic"), -6.02);
        assert!(levels.plugin_meters("comp").is_empty());
        assert_eq!(levels.db("speakers"), None);
    }
}
