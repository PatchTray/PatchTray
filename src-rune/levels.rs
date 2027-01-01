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
//!
//! The engine leaves the fall of a meter to the interface. A level is what was
//! measured, and is what is printed. A [`Bar`] is what a meter draws of it.
//!
//! Whatever reads a level here to build the tree says with that how it shows it.
//! A report asks for a frame only if one of these looks different after it.

use serde_json::{Map, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::{Duration, SystemTime};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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

    /// Where each part of a meter rests on it.
    fn parts(&self) -> [f32; 3] {
        let [peak, average] = [self.peak_db(), self.rms_db()].map(|db| db.max(FLOOR));
        [peak, average, peak]
    }

    fn loudest(levels: impl Iterator<Item = Level>) -> Option<Level> {
        levels.reduce(|a, b| Level {
            peak: a.peak.max(b.peak),
            rms: a.rms.max(b.rms),
            clipped: a.clipped || b.clipped,
        })
    }
}

/// The lower end of every meter, in dB.
const FLOOR: f32 = -60.;
/// Two levels this close look the same: it is one step of a printed figure.
const SAME: f32 = 0.1;
/// The time between two steps of a meter that falls by itself.
pub const STEP: Duration = Duration::from_millis(80);
/// A sound that moves has a frame more often than this.
const RESTED: Duration = Duration::from_secs(1);

/// How a part of a meter comes down once the level is below it: after a rest in
/// seconds, by so many dB a second. It goes up at once.
#[derive(Clone, Copy)]
struct Pace {
    fall: f32,
    rest: f32,
}
/// The parts of a meter: the bar of the peak, that of the average, and the line.
const PEAK: usize = 0;
const AVERAGE: usize = 1;
const LINE: usize = 2;
const PACES: [Pace; 3] = [
    Pace {
        fall: 25.,
        rest: 0.,
    },
    Pace {
        fall: 35.,
        rest: 0.,
    },
    Pace {
        fall: 12.,
        rest: 1.2,
    },
];

/// Where a part of a meter was when it was last at the level, and when.
#[derive(Debug, Clone, Copy)]
struct Part {
    from: f32,
    since: SystemTime,
}
impl Part {
    fn at(self, now: SystemTime, pace: Pace) -> f32 {
        let gone = now.duration_since(self.since).unwrap_or_default();
        let fallen = pace.fall * (gone.as_secs_f32() - pace.rest).max(0.);
        (self.from - fallen).max(FLOOR)
    }
    fn hear(&mut self, level: f32, now: SystemTime, pace: Pace) {
        // The clock of the computer can be set back.
        self.since = self.since.min(now);
        if level + SAME >= self.at(now, pace) {
            *self = Self {
                from: level,
                since: now,
            };
        }
    }
    /// When it next looks different by itself on this grid, over a level that
    /// stays: a step from now, or later if it takes longer to the next place.
    fn next(self, level: f32, now: SystemTime, pace: Pace, grid: Grid) -> Option<SystemTime> {
        let at = self.at(now, pace);
        if at <= level + SAME || grid.place(at) <= grid.place(level) {
            return None;
        }
        // A hair further, or rounding could leave it where it is.
        let wait = pace.rest + (self.from - grid.below(at) + 0.01) / pace.fall;
        let there = self.since + Duration::from_secs_f32(wait.max(0.));
        Some(there.max(now + STEP))
    }
}

/// The places that the end of a meter can be in, from the floor to 0 dB. It is
/// drawn in one of them and nowhere between, so a level that stays in its place
/// changes nothing on the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Grid {
    /// So many segments. One is lit as soon as the level is in it.
    Segments(usize),
    /// So many pixels, and as many to the decibel above 0 dB.
    Pixels(usize),
}
impl Grid {
    fn place(self, db: f32) -> i32 {
        let part = ((db - FLOOR) / -FLOOR).max(0.);
        match self {
            Self::Segments(count) => (part.min(1.) * count as f32).ceil() as i32,
            Self::Pixels(count) => (part * count as f32).round() as i32,
        }
    }
    /// The level at which this one leaves its place on the way down.
    fn below(self, db: f32) -> f32 {
        let place = self.place(db) as f32;
        let (edge, count) = match self {
            Self::Segments(count) => (place - 1., count),
            Self::Pixels(count) => (place - 0.5, count),
        };
        FLOOR - FLOOR * edge / count as f32
    }
    /// The level of the place that this one is in.
    fn snap(self, db: f32) -> f32 {
        match self {
            // The meter does this by itself.
            Self::Segments(_) => db,
            Self::Pixels(count) => FLOOR - FLOOR * self.place(db) as f32 / count as f32,
        }
    }
}
/// A bar that is longer than any, for one whose pixels are not known.
const FINE: Grid = Grid::Pixels(600);

/// The meter of one channel, as it was last drawn.
#[derive(Debug, Clone, Copy)]
struct Fall {
    channel: u32,
    /// The level then, or the highest since then that was no reason for a frame.
    level: [f32; 3],
    /// The highest that was one. A sound can come and go between two frames.
    heard: [f32; 3],
    parts: [Part; 3],
}

/// What a meter draws, in dB from -60 up. All of it rises with the sound at once
/// and falls at a pace that the eye can follow, so it is not what to print.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    pub peak: f32,
    pub average: f32,
    /// Rests at the highest peak for a while before it falls.
    pub line: f32,
}

/// The channels that a meter shows the loudest of. `None` is all of a side.
type Slot<'a> = (Direction, Option<&'a [u32]>);
fn within((_, only): Slot, channel: u32) -> bool {
    only.is_none_or(|only| only.contains(&channel))
}

/// How the tree shows the level of a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Look {
    /// The peak and the average in figures, down to silence.
    Figures,
    /// The peak in figures, down to the lower end of the meters.
    Short,
    /// The peak, only for a screen reader.
    Said,
    /// The peak and the average in a meter.
    Peak(Grid),
    Average(Grid),
    /// Whether there is an overload in the last report or still in this meter.
    Overload(Grid),
}
/// What the tree shows of one slot.
#[derive(Debug, Clone, Copy)]
struct Shown {
    level: Level,
    /// Where the peak and the average of its meter are if they are above that.
    over: [f32; 2],
}
impl Shown {
    /// Where that part of a meter with this grid is while it is on its way down. It
    /// draws itself then, and hides all that is lower. In the place of the level it
    /// has ended, and a lower one is seen.
    fn falling(self, part: usize, grid: Grid) -> f32 {
        let (over, level) = (self.over[part], self.level.parts()[part]);
        if grid.place(over) > grid.place(level) {
            over
        } else {
            FLOOR
        }
    }
    /// Whether it looks different with another level.
    fn differs(self, look: Look, level: Level) -> bool {
        fn two<T: PartialEq>(levels: [Level; 2], look: impl Fn(Level) -> T) -> bool {
            let [before, after] = levels.map(look);
            before != after
        }
        let levels = [self.level, level];
        match look {
            Look::Figures => two(levels, |l| [l.peak_db(), l.rms_db()].map(figures)),
            Look::Short => two(levels, |l| short(l.peak_db())),
            Look::Said => {
                let [before, after] = levels.map(|l| l.peak_db());
                // As closely as a screen reader has to follow what is not printed.
                // Below the meters noise never rests, and nobody would see the frames.
                let hair = if before.max(after) < FLOOR { 10. } else { 1. };
                (before - after).abs() >= hair
            }
            Look::Peak(grid) => {
                let peak = self.falling(PEAK, grid);
                two(levels, |l| grid.place(l.peak_db().max(peak)))
            }
            Look::Average(grid) => {
                let average = self.falling(AVERAGE, grid);
                two(levels, |l| grid.place(l.rms_db().max(average)))
            }
            Look::Overload(grid) => {
                let peak = self.falling(PEAK, grid);
                two(levels, |l| l.clipped || l.peak_db().max(peak) >= 0.)
            }
        }
    }
}
/// `None` for a slot without a level.
type Seen = HashMap<(Look, Direction, Option<Vec<u32>>), Option<Shown>>;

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

    /// All of a report that the interface prints, in the way it prints it. What
    /// is not here changes nothing on the screen, above all the count of
    /// callbacks, which is another one in every report.
    fn shown(&self) -> impl PartialEq {
        let tenths = |value: f64| format!("{value:.1}");
        (
            tenths(self.cpu_load * 100.),
            // For a screen reader, and rounded by itself.
            format!("{:.0}", self.cpu_load * 100.),
            tenths(self.peak_load * 100.),
            tenths(self.headroom_us / 1000.),
            (self.xrun_count, self.dsp_xrun_count, self.device_xrun_count),
        )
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
    /// Dropouts the user has seen. The engine itself only starts over with a
    /// device, so without this one dropout would be reported until then.
    seen_dropouts: u64,
    /// Audio stopped; levels are hidden until it demonstrably runs again.
    stopped: bool,
    /// Callback count of the first telemetry seen while stopped.
    stopped_callbacks: Option<u64>,
    bindings: HashMap<String, Binding>,
    meters: HashMap<String, Vec<PluginMeter>>,
    /// The time of the last tree that was built, if its meters may fall.
    now: Cell<Option<SystemTime>>,
    /// Those of the inputs and of the outputs, as that tree has them.
    falls: RefCell<[Vec<Fall>; 2]>,
    /// When a meter in that tree next looks different by itself.
    next: Cell<Option<SystemTime>>,
    /// All that this tree shows of the levels, once there is one.
    seen: RefCell<Option<Seen>>,
    /// The pixels of the screen to a point in it.
    scale: Cell<f32>,
}

impl Levels {
    /// Whether events of this kind only say how loud something is, or how busy the engine.
    pub fn measures(kind: u32) -> bool {
        matches!(
            kind,
            EVENT_TELEMETRY | EVENT_PLUGIN_METERS | EVENT_IO_METERS
        )
    }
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

    /// Loudest peak and RMS across an input or output node's channels, to print
    /// them.
    pub fn level(&self, id: &str) -> Option<Level> {
        self.show(Look::Figures, self.node(id));
        Level::loudest(self.node_channels(id).map(|c| c.level))
    }

    /// Active channels of an input or output node, for one bar each.
    pub fn node_channels(&self, id: &str) -> impl Iterator<Item = &Channel> {
        self.of(self.node(id))
    }
    fn node(&self, id: &str) -> Slot<'_> {
        match self.bindings.get(id) {
            Some(Binding::Input(channels)) => (Direction::Input, Some(channels)),
            Some(Binding::Output(channels)) => (Direction::Output, Some(channels)),
            _ => (Direction::Input, Some(&[])),
        }
    }
    fn of<'a>(&'a self, slot: Slot<'a>) -> impl Iterator<Item = &'a Channel> {
        let all = self.channels(slot.0).iter();
        all.filter(move |c| within(slot, c.channel))
    }
    fn loudest(&self, slot: Slot) -> Option<Level> {
        Level::loudest(self.of(slot).map(|c| c.level))
    }
    /// The tree that is being built shows it like this.
    fn show(&self, look: Look, slot: Slot) {
        if let Some(seen) = &mut *self.seen.borrow_mut() {
            let (direction, only) = slot;
            let key = (look, direction, only.map(<[u32]>::to_vec));
            seen.entry(key).or_insert_with(|| self.shown(slot));
        }
    }
    fn shown(&self, slot: Slot) -> Option<Shown> {
        let level = self.loudest(slot)?;
        let over = [PEAK, AVERAGE].map(|part| {
            let highest = self.highest(slot, part);
            let at = highest.map_or(FLOOR, |(highest, now)| highest.at(now, PACES[part]));
            if at > level.parts()[part] + SAME {
                at
            } else {
                FLOOR
            }
        });
        Some(Shown { level, over })
    }

    /// The meter of each active channel of an input or output node: the channel,
    /// where its bar is in dB, and whether it is overloaded. From -60 to 0 dB the
    /// bar is so many points long.
    pub fn bars(&self, id: &str, points: f32) -> impl Iterator<Item = (u32, f32, bool)> + '_ {
        let (node, grid) = (self.node(id), self.pixels(points));
        self.of(node).map(move |c| {
            // It falls as every other meter does.
            let slot = (node.0, Some(std::slice::from_ref(&c.channel)));
            self.show(Look::Peak(grid), slot);
            self.show(Look::Overload(grid), slot);
            let peak = self.fallen(slot, PEAK, grid).unwrap_or(FLOOR);
            let overload = c.level.clipped || peak >= 0.;
            (c.channel, grid.snap(peak), overload)
        })
    }
    /// The grid of a bar of this length. A place is never less than a pixel, or a
    /// step to the next one could show nothing.
    fn pixels(&self, points: f32) -> Grid {
        match self.scale.get() {
            scale if scale > 0. => Grid::Pixels((points * scale).floor().max(1.) as usize),
            // Nobody has said how large they are.
            _ => FINE,
        }
    }

    /// Every active hardware channel. Empty while audio is stopped.
    pub fn channels(&self, direction: Direction) -> &[Channel] {
        match direction {
            _ if self.stopped => &[],
            Direction::Input => &self.inputs,
            Direction::Output => &self.outputs,
        }
    }

    /// Loudest peak and RMS over all channels in one direction, to print the peak
    /// as far down as the meters go.
    pub fn master(&self, direction: Direction) -> Option<Level> {
        self.show(Look::Short, (direction, None));
        self.said(direction)
    }

    /// The same where nobody can see it, for a screen reader. Every frame has it
    /// right, but it is a reason for one only when it is off by more than a hair
    /// and no meter is about to draw one anyway.
    pub fn said(&self, direction: Direction) -> Option<Level> {
        self.show(Look::Said, (direction, None));
        self.loudest((direction, None))
    }

    /// The time for the meters of a tree that is about to be built. They fall by
    /// this clock, in whatever frames are drawn. Give none if no frame may be
    /// asked for: they are at the level itself then, or a fall would stop halfway.
    /// `scale` is the pixels of the screen to a point in that tree.
    pub fn draw(&self, now: Option<SystemTime>, scale: f32) {
        self.scale.set(scale);
        let last = self.now.replace(now);
        self.next.set(None);
        self.seen.borrow_mut().get_or_insert_default().clear();
        let mut sides = self.falls.borrow_mut();
        for (falls, direction) in sides.iter_mut().zip([Direction::Input, Direction::Output]) {
            let before = std::mem::take(falls);
            let Some(now) = now else { continue };
            // Until when a meter that was at rest in the last tree was there. The
            // sound was lower for all of the report that says so, which is about a
            // step. So this frame has the first step of the fall in it, but never
            // more than there was time for since the last frame. A fall from now
            // would look like that one, and a frame would be drawn for nothing.
            // After a longer rest it is still seen to start where it was.
            let held = last.filter(|last| *last + RESTED >= now);
            let held = held.map_or(now, |last| last.max(now - STEP));
            falls.extend(self.channels(direction).iter().map(|c| {
                let level = c.level.parts();
                let known = before.iter().find(|fall| fall.channel == c.channel);
                let mut fall = known.copied().unwrap_or(Fall {
                    channel: c.channel,
                    level,
                    heard: level,
                    parts: level.map(|from| Part { from, since: now }),
                });
                for (i, part) in fall.parts.iter_mut().enumerate() {
                    part.hear(fall.level[i], held, PACES[i]);
                    part.hear(fall.heard[i].max(level[i]), now, PACES[i]);
                }
                Fall {
                    level,
                    heard: [FLOOR; 3],
                    ..fall
                }
            }));
        }
    }

    /// When the tree that was just built has to be drawn again because of its
    /// meters: a step from now while one falls, or when a line has rested. A
    /// meter that is not in the tree asks for nothing.
    pub fn next(&self) -> Option<SystemTime> {
        self.next.get()
    }

    /// Where the meter of an input or output node is, by its peak, for a meter of
    /// so many segments. `None` when [`Levels::db`] is.
    pub fn bar(&self, id: &str, segments: usize) -> Option<f32> {
        self.segmented(self.node(id), Grid::Segments(segments))
    }

    /// The same over all channels in one direction.
    pub fn side(&self, direction: Direction, segments: usize) -> Option<f32> {
        self.segmented((direction, None), Grid::Segments(segments))
    }
    fn segmented(&self, slot: Slot, grid: Grid) -> Option<f32> {
        self.show(Look::Peak(grid), slot);
        self.fallen(slot, PEAK, grid)
    }

    /// The left and the right meter of one direction. Any other number of
    /// channels shows the loudest of them in both. From -60 to 0 dB they are so
    /// many points long.
    pub fn pair(&self, direction: Direction, points: f32) -> [Option<Bar>; 2] {
        let grid = self.pixels(points);
        let whole = |only| {
            let slot = (direction, only);
            // The line only ever rises with the peak, and falls by itself.
            self.show(Look::Peak(grid), slot);
            self.show(Look::Average(grid), slot);
            let part = |part| Some(grid.snap(self.fallen(slot, part, grid)?));
            Some(Bar {
                peak: part(PEAK)?,
                average: part(AVERAGE)?,
                line: part(LINE)?,
            })
        };
        match self.channels(direction) {
            [left, right] => [left, right].map(|c| whole(Some(std::slice::from_ref(&c.channel)))),
            _ => [whole(None); 2],
        }
    }

    /// Where one part of a slot's meter is. It asks for the frame in which that
    /// next looks different.
    fn fallen(&self, slot: Slot, part: usize, grid: Grid) -> Option<f32> {
        let level = self.loudest(slot)?.parts()[part];
        let Some((highest, now)) = self.highest(slot, part) else {
            return Some(level);
        };
        let Some(next) = highest.next(level, now, PACES[part], grid) else {
            // The fall has ended. There may be a hair left of it, in the same place.
            return Some(level);
        };
        let sooner = self.next.get().map_or(next, |other| other.min(next));
        self.next.set(Some(sooner));
        Some(highest.at(now, PACES[part]))
    }

    /// The highest of one part among the channels of a slot, at the time of the
    /// last tree. It hides the others.
    fn highest(&self, slot: Slot, part: usize) -> Option<(Part, SystemTime)> {
        let now = self.now.get()?;
        let sides = self.falls.borrow();
        let falls = sides[slot.0 as usize].iter();
        let parts = falls.filter(|fall| within(slot, fall.channel));
        let at = |part_of: &Part| part_of.at(now, PACES[part]);
        let highest = parts
            .map(|fall| fall.parts[part])
            .max_by(|a, b| at(a).total_cmp(&at(b)))?;
        Some((highest, now))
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

    /// Dropouts since [`Levels::clear_dropouts`], or since audio started.
    pub fn dropouts(&self) -> u64 {
        let count = self.stats.map_or(0, |stats| stats.xrun_count);
        count.saturating_sub(self.seen_dropouts)
    }

    pub fn clear_dropouts(&mut self) {
        self.seen_dropouts = self.stats.map_or(0, |stats| stats.xrun_count);
    }

    /// Read-only parameters a plug-in has reported, ordered by ID.
    pub fn plugin_meters(&self, id: &str) -> &[PluginMeter] {
        self.meters.get(id).map_or(&[], Vec::as_slice)
    }

    /// All that a tree can show of the levels, for a report that comes before
    /// there is one: the loudest of each side, its left and right, every input and
    /// output node, and each of its channels. A channel that is none of these is
    /// not in the window.
    fn every(&self) -> Seen {
        let mut all = Seen::new();
        let mut add = |looks: &[Look], slot: Slot| {
            let (direction, only) = slot;
            for look in looks {
                let key = (*look, direction, only.map(<[u32]>::to_vec));
                all.insert(key, self.shown(slot));
            }
        };
        // Meters of every length there is, and bars that are longer than any.
        let mut long: Vec<_> = (6..=64).map(|n| Look::Peak(Grid::Segments(n))).collect();
        let bars = [Look::Peak(FINE), Look::Average(FINE)];
        for side in [Direction::Input, Direction::Output] {
            add(&[Look::Short, Look::Said], (side, None));
            add(&bars, (side, None));
            add(&long, (side, None));
            if let [left, right] = self.channels(side) {
                add(&bars, (side, Some(&[left.channel])));
                add(&bars, (side, Some(&[right.channel])));
            }
        }
        long.push(Look::Figures);
        for id in self.bindings.keys() {
            let node = self.node(id);
            add(&long, node);
            for c in self.of(node) {
                let card = [Look::Peak(FINE), Look::Overload(FINE)];
                add(&card, (node.0, Some(&[c.channel])));
            }
        }
        all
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
            self.seen_dropouts = 0;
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
        if stats.xrun_count < self.seen_dropouts {
            // A device started, and with it the engine's count.
            self.seen_dropouts = 0;
        }
        let before = self.stats.replace(stats);
        before.is_none_or(|before| before.shown() != stats.shown())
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
        if self.stopped {
            // Kept, because the engine will not repeat it if it is still
            // accurate once audio resumes.
            self.inputs = inputs;
            self.outputs = outputs;
            return false;
        }
        // Which channels there are decides what the meters of a side show.
        let ids = |all: &[Channel]| all.iter().map(|c| c.channel).collect::<Vec<_>>();
        let mut changed = ids(&self.inputs) != ids(&inputs) || ids(&self.outputs) != ids(&outputs);
        let seen = self.seen.take();
        let every = seen.is_none().then(|| self.every());
        self.inputs = inputs;
        self.outputs = outputs;
        // A frame that comes by itself has the levels right for a screen reader.
        let soon = self.next.get().is_some();
        let mut all = seen.iter().chain(&every).flatten();
        changed |= all.any(|((look, direction, only), before)| {
            match (before, self.loudest((*direction, only.as_deref()))) {
                _ if soon && *look == Look::Said => false,
                (Some(before), Some(after)) => before.differs(*look, after),
                (before, after) => before.is_some() != after.is_some(),
            }
        });
        self.seen.replace(seen);
        let sides = self.falls.get_mut().iter_mut();
        for (falls, channels) in sides.zip([&self.inputs, &self.outputs]) {
            for fall in falls {
                let Some(c) = channels.iter().find(|c| c.channel == fall.channel) else {
                    continue;
                };
                let known = if changed {
                    &mut fall.heard
                } else {
                    &mut fall.level
                };
                for (known, level) in known.iter_mut().zip(c.level.parts()) {
                    *known = known.max(level);
                }
            }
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

/// A level in figures. Below them there is only the sign for silence.
fn figures(db: f32) -> Option<String> {
    (db > -119.).then(|| format!("{db:.1}"))
}

/// The figures of the strip. It has a sign for all that is below the meters.
fn short(db: f32) -> Option<String> {
    (db >= FLOOR).then(|| format!("{db:.1}"))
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

    /// A report with one thing in it changed from the usual.
    fn report(callbacks: u64, key: &str, value: f64) -> String {
        let mut event: Value = serde_json::from_str(&telemetry(0.047, callbacks)).unwrap();
        event[key] = if value.fract() == 0. {
            (value as i64).into()
        } else {
            value.into()
        };
        event.to_string()
    }

    #[test]
    fn a_report_counts_only_if_it_reads_differently() {
        let mut levels = Levels::default();
        assert!(levels.ingest(3, &telemetry(0.047, 100)));
        for i in 1..500 {
            assert!(!levels.ingest(3, &telemetry(0.047, 100 + i)));
        }
        assert_eq!(levels.stats().unwrap().callback_count, 599, "still kept");

        // The most that reads the same, and the least that does not.
        for (key, same, other) in [
            ("cpu_load", 0.04741, 0.04756),
            ("peak_load", 0.31049, 0.31051),
            ("headroom_us", 2149., 2151.),
        ] {
            let usual = |levels: &mut Levels| levels.ingest(3, &telemetry(0.047, 700));
            assert!(!levels.ingest(3, &report(700, key, same)), "{key}");
            assert!(!usual(&mut levels), "{key}");
            assert!(levels.ingest(3, &report(700, key, other)), "{key}");
            assert!(usual(&mut levels), "{key}");
        }
        // The strip and the sidebar still read 4.5%, a screen reader 5%.
        assert!(levels.ingest(3, &telemetry(0.0449, 700)));
        assert!(!levels.ingest(3, &telemetry(0.0446, 700)));
        assert!(levels.ingest(3, &telemetry(0.0454, 700)));
        assert!(levels.ingest(3, &telemetry(0.047, 700)));
        for key in ["xrun_count", "dsp_xrun_count", "device_xrun_count"] {
            assert!(levels.ingest(3, &report(700, key, 4.)), "{key}");
            assert!(!levels.ingest(3, &report(701, key, 4.)), "{key}");
            assert!(levels.ingest(3, &telemetry(0.047, 702)), "{key}");
        }
    }

    /// The amplitude of a level in dB.
    fn at(db: f64) -> f64 {
        10f64.powf(db / 20.)
    }
    /// The peak and the average of the microphone, in dB.
    fn both(peak: f64, rms: f64) -> String {
        let (peak, rms) = (at(peak), at(rms));
        format!(
            r#"{{"generation":1,"inputs":[{{"channel":3,"peak":{peak},"rms":{rms},"clipped":false}}],"outputs":[]}}"#
        )
    }

    #[test]
    fn a_level_counts_only_if_it_is_drawn_differently() {
        // What it reads, where the segments of some meter change, and where the
        // figures give way to a sign.
        for (from, same, other) in [
            (-20.02, -20.04, -20.06),
            (-54.97, -54.99, -55.01),
            (-59.97, -59.99, -60.01),
            (-90.02, -90.04, -90.06),
            (-118.97, -118.99, -119.01),
            (0.04, 0.02, -0.02),
        ] {
            let mut levels = bound();
            let mut hear = |db| levels.ingest(18, &both(db, -30.));
            assert!(hear(from), "{from}");
            assert!(!hear(same) && !hear(from), "{from} and {same}");
            assert!(hear(other), "{from} and {other}");
            assert!(!hear(other) && hear(from), "{other} and {from}");
        }
        // The average alone.
        let mut levels = bound();
        assert!(levels.ingest(18, &both(-6., -20.02)));
        assert!(!levels.ingest(18, &both(-6., -20.04)));
        assert!(levels.ingest(18, &both(-6., -20.06)));
    }

    #[test]
    fn a_level_that_creeps_is_drawn_at_every_figure() {
        let mut levels = bound();
        let mut hear = |db| levels.ingest(18, &frame(1, &[(3, at(db))], &[]));
        assert!(hear(-30.));
        // No step is a tenth of a decibel. All of them together are ten.
        let mut last = "-30.0".to_owned();
        for i in 1..=1000 {
            // Never halfway between two figures.
            let db = -30.003 - f64::from(i) / 100.;
            let text = format!("{:.1}", db as f32);
            assert!(hear(db) || text == last, "{db}");
            last = text;
        }
        close(levels.db("mic"), -40.);
    }

    #[test]
    fn a_falling_level_is_drawn_until_it_rests() {
        let mut levels = bound();
        let mut hear = |peak| levels.ingest(18, &frame(1, &[], &[(2, peak), (3, peak)]));
        for i in 0..=228 {
            assert!(hear(at(-4. - f64::from(i) / 2.)), "report {i}");
        }
        assert!(hear(0.));
        assert!((0..100).all(|_| !hear(0.)));
        assert!(!hear(at(-119.5)), "both read as silence");
        assert!(hear(at(-40.)), "and again when there is a sound");
    }

    #[test]
    fn only_the_channels_in_the_window_count() {
        let mut levels = bound();
        // Channel 3 is a node, channel 0 the loudest and channel 1 neither.
        let mut hear = |loudest: f64, other: f64, node: f64| {
            levels.ingest(18, &frame(1, &[(0, loudest), (1, other), (3, node)], &[]))
        };
        assert!(hear(0.5, 0.1, 0.2));
        assert!(!hear(0.5, 0.4, 0.2), "nobody sees it");
        assert!(hear(0.5, 0.4, 0.3), "the node");
        assert!(hear(0.6, 0.4, 0.3), "the loudest");
        assert!(hear(0.6, 0.7, 0.3), "another is the loudest");

        // Of two, each has a bar of its own beside the fader.
        let mut levels = Levels::default();
        let mut hear = |a, b| levels.ingest(18, &frame(1, &[(0, a), (1, b)], &[]));
        assert!(hear(0.5, 0.1) && hear(0.5, 0.2) && !hear(0.5, 0.2));
    }

    #[test]
    fn an_overload_counts_once_and_again_after_it_was_cleared() {
        let mut levels = bound();
        let clip = frame(1, &[], &[(2, 1.1)]);
        assert!(levels.ingest(18, &clip));
        assert!(!levels.ingest(18, &clip));
        levels.clear_clipped();
        assert!(levels.ingest(18, &clip) && levels.clipped(Direction::Output));
        assert!(!levels.ingest(18, &clip));
    }

    /// What a window has of the levels, each part as the interface reads it.
    #[derive(Clone, Copy, Default)]
    struct Window {
        /// The bars beside the faders, 98 points for 60 dB.
        sidebar: bool,
        /// The cards of the microphone and the speakers, with bars of 120 points.
        cards: bool,
        /// The strip with eight segments, and whether it has figures too.
        strip: Option<bool>,
        /// The inspector of this node, with 54 segments.
        inspector: Option<&'static str>,
    }
    const EDITOR: Window = Window {
        sidebar: true,
        cards: true,
        strip: None,
        inspector: None,
    };
    /// Builds a tree at this time, and gives all that can be seen in it.
    fn tree(levels: &Levels, window: Window, now: SystemTime) -> Vec<String> {
        let mut seen = vec![];
        let place = |db: f32, points: f32| ((db + 60.) / 60. * points).round();
        let lit = |db: Option<f32>, count: f32| {
            db.map(|db| (((db + 60.) / 60.).clamp(0., 1.) * count).ceil())
        };
        levels.draw(Some(now), 1.);
        for side in [Direction::Input, Direction::Output] {
            if window.sidebar {
                levels.said(side);
                for bar in levels.pair(side, 98.).into_iter().flatten() {
                    let all = [bar.peak, bar.average, bar.line].map(|db| place(db, 98.));
                    seen.push(format!("{side:?} {all:?}"));
                }
            }
            if let Some(printed) = window.strip {
                let level = if printed {
                    levels.master(side)
                } else {
                    levels.said(side)
                };
                if let Some(level) = level.filter(|_| printed) {
                    let db = level.peak_db();
                    seen.push(format!("{side:?} {:.1}", if db < -60. { -99. } else { db }));
                }
                seen.push(format!("{side:?} {:?}", lit(levels.side(side, 8), 8.)));
            }
        }
        for id in ["mic", "speakers"].into_iter().filter(|_| window.cards) {
            for (channel, db, overload) in levels.bars(id, 120.) {
                seen.push(format!("{id} {channel} {} {overload}", place(db, 120.)));
            }
        }
        if let Some(id) = window.inspector {
            let (db, rms) = (levels.db(id), levels.level(id).map(|l| l.rms_db()));
            let shown = [db, rms].map(|db| db.map(|db| format!("{db:.1}")));
            seen.push(format!("{id} {shown:?} {:?}", lit(levels.bar(id, 54), 54.)));
        }
        seen
    }
    fn seconds(t: f64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000) + Duration::from_secs_f64(t)
    }
    /// Reports fifteen times a second. A frame is drawn at every wake and at every
    /// report that counts: how many, and how many of them look like the last one.
    fn play(window: Window, sound: impl Fn(u32) -> String) -> (usize, usize) {
        let mut levels = bound();
        levels.ingest(18, &sound(0));
        let mut before = tree(&levels, window, seconds(0.));
        let (mut frames, mut idle, mut i) = (0, 0, 0);
        while i < 150 {
            let due = seconds(f64::from(i + 1) / 15.);
            let wake = levels.next().filter(|wake| *wake < due);
            if wake.is_none() {
                i += 1;
                if !levels.ingest(18, &sound(i)) {
                    // Nothing is left out either.
                    continue;
                }
            }
            let after = tree(&levels, window, wake.unwrap_or(due));
            frames += 1;
            idle += usize::from(after == before);
            before = after;
        }
        (frames, idle)
    }

    #[test]
    fn a_frame_that_a_sound_asks_for_looks_different() {
        // Syllables on the microphone and the left, and half as loud on the right.
        let speech = |i: u32| {
            let t = f64::from(i) / 15.;
            let voice = 0.02 + 0.35 * (t * 7.2).sin().powi(2);
            let voice = if t % 4. < 3. { voice } else { 0. };
            frame(1, &[(3, voice)], &[(2, voice), (3, voice / 2.)])
        };
        // On and off, three reports each.
        let gate = |i: u32| {
            let sound = if i / 3 % 2 == 0 { 0.4 } else { 0.05 };
            frame(1, &[(3, sound)], &[(2, sound), (3, 0.1)])
        };
        let cards = Window {
            sidebar: false,
            ..EDITOR
        };
        for (name, window) in [("sidebar and cards", EDITOR), ("cards", cards)] {
            for (sound, (frames, idle)) in [
                ("speech", play(window, speech)),
                ("gate", play(window, gate)),
            ] {
                assert!(frames > 60, "{sound}, {name}: {frames}");
                assert!(idle * 50 <= frames, "{sound}, {name}: {idle} of {frames}");
            }
        }
    }

    #[test]
    fn a_fall_is_in_the_frame_that_starts_it() {
        // Each channel of a card by itself.
        let mut levels = bound();
        let hear = |levels: &mut Levels, left: f64, right: f64| {
            levels.ingest(18, &frame(1, &[], &[(2, at(left)), (3, at(right))]))
        };
        let bars = |levels: &Levels, now: f64| {
            levels.draw(Some(seconds(now)), 10.);
            let all: Vec<_> = levels.bars("speakers", 120.).map(|bar| bar.1).collect();
            [all[0], all[1]]
        };
        assert!(hear(&mut levels, -10., -10.));
        let [left, right] = bars(&levels, 0.);
        assert!((left + 10.).abs() < 0.1 && left == right, "{left} {right}");
        assert!(hear(&mut levels, -50., -10.));
        // A fifteenth of a second at 25 dB a second.
        let [left, right] = bars(&levels, 1. / 15.);
        assert!((left + 11.67).abs() < 0.1, "{left}");
        assert!((right + 10.).abs() < 0.1, "{right}");
        // It goes on by itself, at the same pace, down to the level.
        let (mut last, mut wakes) = (1. / 15., 0);
        while let Some(wake) = levels.next() {
            let now = wake.duration_since(seconds(0.)).unwrap().as_secs_f64();
            assert!(now - last >= 0.0799, "{now}");
            let [left, _] = bars(&levels, now);
            let wanted = (-10. - 25. * now as f32).max(-50.);
            assert!((left - wanted).abs() < 0.15, "{left} for {wanted}");
            (last, wakes) = (now, wakes + 1);
            assert!(wakes < 30, "it never rests");
        }
        assert!((bars(&levels, last)[0] + 50.).abs() < 0.1);

        // After a long rest too it falls by a step at a time at most.
        assert!(hear(&mut levels, -10., -10.));
        bars(&levels, 10.);
        for rest in [0.2, 0.9, 1.1, 60.] {
            hear(&mut levels, -10., -10.);
            bars(&levels, 100.);
            assert!(hear(&mut levels, -50., -10.));
            let [left, _] = bars(&levels, 100. + rest);
            assert!((-12.1..=-9.9).contains(&left), "{left} after {rest}");
            bars(&levels, 200.);
        }
    }

    #[test]
    fn a_sound_between_two_frames_is_seen() {
        // Both reports come before the window draws again.
        let mut levels = bound();
        let hear = |levels: &mut Levels, db| levels.ingest(18, &both(db, db));
        hear(&mut levels, -40.);
        tree(&levels, EDITOR, seconds(0.));
        assert!(hear(&mut levels, -5.));
        hear(&mut levels, -40.);
        levels.draw(Some(seconds(0.07)), 10.);
        let [Some(bar), _] = levels.pair(Direction::Input, 98.) else {
            panic!("a meter")
        };
        for part in [bar.peak, bar.average, bar.line] {
            assert!((part + 5.).abs() < 0.1, "{bar:?}");
        }
    }

    #[test]
    fn a_report_that_changes_only_what_is_not_printed_asks_for_no_frame() {
        let window = |inspector| Window {
            inspector,
            ..EDITOR
        };
        let strip = |figures| Window {
            strip: Some(figures),
            ..Window::default()
        };
        // Before and after, on the microphone, the left and the right.
        let quiet = ([-72.3, -78.3, -78.3], [-71.9, -77.9, -77.9]);
        let right = ([-20., -20., -75.], [-20., -20., -73.]);
        let hair = ([-18.044, -18.044, -30.], [-18.051, -18.051, -30.]);
        for (name, window, (before, after), counts) in [
            ("noise below the meters", window(None), quiet, false),
            ("the quieter channel", window(None), right, false),
            ("less than a pixel", window(None), hair, false),
            ("the same in the strip's bar", strip(false), hair, false),
            ("below the strip's figures", strip(true), quiet, false),
            // The same reports where they are printed.
            ("in the strip", strip(true), hair, true),
            ("in the inspector", window(Some("mic")), quiet, true),
            ("another node", window(Some("speakers")), quiet, true),
            ("not that node", window(Some("speakers")), right, false),
            ("not its loudest", window(Some("mic")), right, false),
        ] {
            let report = |[mic, left, right]: [f64; 3]| {
                frame(1, &[(3, at(mic))], &[(2, at(left)), (3, at(right))])
            };
            let mut levels = bound();
            levels.ingest(18, &report(before));
            let old = tree(&levels, window, seconds(0.));
            assert_eq!(levels.ingest(18, &report(after)), counts, "{name}");
            let new = tree(&levels, window, seconds(0.));
            assert_eq!(new != old, counts, "{name}: {old:?} {new:?}");
        }

        // A channel whose bar is on its way down, below another that stays.
        let report = |right: f64| frame(1, &[], &[(2, at(-6.)), (3, at(right))]);
        let mut levels = bound();
        levels.ingest(18, &report(-10.));
        tree(&levels, EDITOR, seconds(0.));
        assert!(levels.ingest(18, &report(-40.)));
        tree(&levels, EDITOR, seconds(0.07));
        assert!(!levels.ingest(18, &report(-50.)), "it is not there yet");
        assert!(levels.next().is_some(), "and gets there by itself");
        assert!(levels.ingest(18, &report(-8.)), "a rise is seen at once");
    }

    #[test]
    fn a_change_too_small_to_see_does_not_hide_the_next() {
        // Three segments of 7.5 dB below the top, each report within or below one.
        let window = Window {
            strip: Some(false),
            ..Window::default()
        };
        let mut levels = bound();
        let hear = |levels: &mut Levels, db| levels.ingest(18, &both(db, -70.));
        hear(&mut levels, -1.);
        let first = tree(&levels, window, seconds(0.));
        assert!(!hear(&mut levels, -1.9), "the same segment");
        assert!(hear(&mut levels, -40.), "far below it");
        let mut now = seconds(0.2);
        let mut seen = tree(&levels, window, now);
        while let Some(wake) = levels.next() {
            assert!(wake > now, "time goes on");
            now = wake;
            let after = tree(&levels, window, now);
            assert_ne!(after, seen, "a segment goes out in every frame");
            seen = after;
        }
        assert_ne!(seen, first);
        assert_eq!(seen[0], "Input Some(3.0)", "all the way to the level");
    }

    #[test]
    fn a_fall_that_has_ended_is_no_reason_to_miss_the_next() {
        // It can end a hair above the level, in the same pixel or segment. Nothing else
        // moves here that would ask for the frame: the left is louder and stays, or the
        // second drop is too small for a screen reader.
        let bars = |db: f64| frame(1, &[], &[(2, at(-6.)), (3, at(db))]);
        let segments = |db: f64| frame(1, &[(3, at(db))], &[]);
        let cards = Window {
            cards: true,
            ..Window::default()
        };
        let strip = Window {
            strip: Some(false),
            ..Window::default()
        };
        let mut wrong = vec![];
        for i in 0..60 {
            let rest = -20. - f64::from(i) * 0.13;
            for (name, window, report, further) in [
                ("bars", cards, &bars as &dyn Fn(f64) -> String, 30.),
                ("segments", strip, &segments, 0.9),
            ] {
                let mut levels = bound();
                // Not a whole number of steps from the edge of a pixel.
                levels.ingest(18, &report(-10.1));
                let mut now = seconds(0.);
                let mut seen = tree(&levels, window, now);
                for db in [rest, rest - further] {
                    now += Duration::from_millis(50);
                    if levels.ingest(18, &report(db)) {
                        seen = tree(&levels, window, now);
                    }
                    while let Some(wake) = levels.next() {
                        now = wake;
                        seen = tree(&levels, window, now);
                    }
                    // As in a window that opens now.
                    let mut fresh = bound();
                    fresh.ingest(18, &report(db));
                    if seen != tree(&fresh, window, now) {
                        wrong.push(format!("{name} {rest:.2} to {db:.2}"));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{} of 240: {wrong:?}", wrong.len());
    }

    #[test]
    fn a_screen_reader_is_not_left_behind() {
        // In a strip with a bar only, whose segments are 7.5 dB each.
        let window = Window {
            strip: Some(false),
            ..Window::default()
        };
        let mut levels = bound();
        let hear = |levels: &mut Levels, db| levels.ingest(18, &both(db, -70.));
        hear(&mut levels, -14.);
        tree(&levels, window, seconds(0.));
        assert!(!hear(&mut levels, -13.5), "half a decibel");
        assert!(hear(&mut levels, -12.9), "more than one since it was said");
        tree(&levels, window, seconds(1.));
        // While the meter falls its next frame says it.
        assert!(hear(&mut levels, -50.));
        tree(&levels, window, seconds(1.07));
        assert!(!hear(&mut levels, -45.) && levels.next().is_some());
        // Where the meter is empty it takes ten.
        let mut levels = bound();
        hear(&mut levels, -80.);
        tree(&levels, window, seconds(0.));
        assert!(!hear(&mut levels, -72.) && !hear(&mut levels, -88.));
        assert!(hear(&mut levels, -91.));
    }

    #[test]
    fn other_channels_count_even_if_the_loudest_stays() {
        let mut levels = bound();
        levels.ingest(18, &frame(1, &[(0, 0.5)], &[]));
        tree(&levels, EDITOR, seconds(0.));
        // The right bar shows the second channel now, not the loudest.
        assert!(levels.ingest(18, &frame(1, &[(0, 0.5), (1, 0.1)], &[])));
        tree(&levels, EDITOR, seconds(0.));
        assert!(levels.ingest(18, &frame(1, &[(0, 0.5)], &[])));
    }

    #[test]
    fn a_card_has_an_overload_only_from_full_scale() {
        let mut levels = bound();
        let dots = |levels: &Levels, now| {
            levels.draw(Some(seconds(now)), 1.);
            // A pixel of this bar is three decibels.
            let all: Vec<_> = levels.bars("speakers", 20.).map(|bar| bar.2).collect();
            [all[0], all[1]]
        };
        levels.ingest(18, &frame(1, &[], &[(2, at(-0.2)), (3, at(1.))]));
        assert_eq!(dots(&levels, 0.), [false, true]);
        // One report is over. The bar takes a moment to come down below it.
        assert!(levels.ingest(18, &frame(1, &[], &[(2, at(-0.2)), (3, at(-30.))])));
        assert_eq!(dots(&levels, 0.02), [false, true]);
        let next = levels.next().expect("it falls");
        let next = next.duration_since(seconds(0.)).unwrap().as_secs_f64();
        assert_eq!(dots(&levels, next), [false, false]);

        // Down to just below it, in the same pixel, while no other meter moves.
        let quiet = |db: f64| frame(1, &[], &[(2, at(db)), (3, at(-30.))]);
        let mut levels = bound();
        levels.ingest(18, &quiet(3.));
        assert_eq!(dots(&levels, 0.), [true, false]);
        assert!(levels.ingest(18, &quiet(-0.2)));
        let mut now = 0.02;
        while dots(&levels, now) != [false, false] {
            let next = levels.next().expect("the dot goes out by itself");
            now = next.duration_since(seconds(0.)).unwrap().as_secs_f64();
            assert!(now < 0.5, "{now}");
        }
        // And on again, in that pixel still.
        assert!(levels.ingest(18, &quiet(0.1)));
        assert_eq!(dots(&levels, 1.), [true, false]);
    }

    #[test]
    fn a_stop_and_a_return_count_after_any_number_of_equal_reports() {
        let mut levels = bound();
        levels.ingest(18, &frame(7, &[(3, 0.)], &[]));
        for i in 0..200 {
            levels.ingest(3, &telemetry(0.2, 100 + i));
        }
        assert!(levels.ingest(7, &device("Error")));
        assert!(levels.stats().is_none());
        // What the last callbacks left behind, however often it comes.
        for _ in 0..10 {
            assert!(!levels.ingest(3, &telemetry(0.2, 299)));
        }
        // Callbacks that go on are the only sign of life, and read the same.
        assert!(levels.ingest(3, &telemetry(0.2, 300)));
        assert!(levels.stats().is_some());
    }
}
