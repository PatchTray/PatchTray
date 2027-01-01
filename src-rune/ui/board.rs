//! The spatial view and the routing list both operate on the same graph.
//! Every draggable point also has a normal, named keyboard action.
use super::*;
use crate::{
    editor::{Camera, Cover, FIT_END, FIT_SIDE},
    graph::{Connection, Node, MIN_KNOB_ZOOM, PLUGIN_WIDTH},
    mapping::{Action, Target},
};
use rune::{memo, rich, Align, Drag, Phase, Pick, Picked, Pixels, Span, StrokeStyle};
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::time::{Duration, SystemTime};

/// Below this zoom a card has neither a foot nor jacks: four commands of 24 points
/// and the jacks beside them would lie on each other. Its cables end at mid-height.
const LEAST_CARD: f32 = 0.355;
/// Down to this zoom it still has its head, with a light and all of a name like
/// "mic 1", and its state below that. A smaller one has its name and a sign, or
/// the one of them that says more.
const LEAST_HEAD: f32 = 0.27;
/// A muted card's light and word.
pub(super) const SILENT: Color = color(0x9ca3af);
/// About the least width for a letter and an ellipsis. Narrower cards stay
/// blank and keep only their accessible name.
const NAME_ROOM: f32 = 22.;
/// The space inside those at their sides.
const LEAST_SIDE: f32 = 4.;
/// The space inside a card at its sides, and between its light and its name.
const SIDE: f32 = 12.;
const LIGHT_GAP: f32 = 6.;
/// The space around the knobs. That above them also holds the state.
const KNOBS: f32 = 16.;
/// The light in a plug-in's head, and in that of any other card.
const LIGHTS: [f32; 2] = [12., 6.];
/// One finer dash and gap, for MIDI. `MARCH` starts over after one audio dash
/// and gap, so this has to fit into that a whole number of times.
const MIDI_DASH: [f32; 2] = [2., 3.];

/// Half the size of a jack's hit target, which is centred on the card's edge.
fn jack_radius(z: f32) -> f32 {
    (15. * z).clamp(12., 18.)
}
/// The bars at the top and bottom of a card, in points. On the small cards of an
/// overview they are high enough for a name and for commands.
fn head_height(z: f32) -> f32 {
    if z < MIN_KNOB_ZOOM {
        (44. * z).max(22.)
    } else {
        36. * z
    }
}
fn foot_height(z: f32) -> f32 {
    if z < MIN_KNOB_ZOOM {
        (48. * z).max(26.)
    } else {
        32. * z
    }
}
/// Where a card lies on the board: its left and top edge, its width and height.
fn place(n: &Node, c: Camera) -> [f32; 4] {
    let [left, top, right, bottom] = n.rect(c.zoom);
    let (x, y) = c.project(left, top);
    [x, y, (right - left) * c.zoom, (bottom - top) * c.zoom]
}
/// Where a cable meets a card, in board points. The cables, the jacks and the
/// cable in hand all ask here, so that they cannot drift apart.
fn port(n: &Node, c: Camera, out: bool) -> (f32, f32) {
    let [x, y, w, h] = place(n, c);
    let foot = if c.zoom < LEAST_CARD {
        h
    } else {
        foot_height(c.zoom)
    };
    (if out { x + w } else { x }, y + h - foot / 2.)
}

/// The target of 28 points in the middle of a cable: `[left, top, right, bottom]`
/// on the board, where cables are large enough to have one.
pub(crate) fn cable_handle(s: &State, from: &str, to: &str) -> Option<[f32; 4]> {
    let (graph, c) = (&s.editor.graph, s.editor.resolved());
    let (from, to) = (
        port(graph.node(from)?, c, true),
        port(graph.node(to)?, c, false),
    );
    let (x, y) = ((from.0 + to.0) * 0.5, (from.1 + to.1) * 0.5);
    (c.zoom >= State::WIRE_ZOOM).then_some([x - 14., y - 14., x + 14., y + 14.])
}

pub(super) fn db_text(value: Option<f32>) -> String {
    match value {
        Some(v) if v.is_finite() && v > -119. => format!("{v:.1} dB"),
        Some(_) => "−∞ dB".into(),
        None => "— dB".into(),
    }
}
/// How many segments a `meter` of this width has.
pub(super) fn segments(w: f32) -> usize {
    (w / 5.).floor().max(6.) as usize
}
pub(super) fn meter(w: f32, h: f32, db: Option<f32>, clipped: bool) -> El {
    let progress = ((db.unwrap_or(-120.) + 60.) / 60.).clamp(0., 1.);
    let count = segments(w);
    let pitch = w / count as f32;
    let off = if STRONG.get() { EDGE } else { LED_OFF };
    let mut shape = Shape::new();
    for i in 0..count {
        let ink = if clipped && i + 1 == count {
            DANGER
        } else if (i as f32) < progress * count as f32 {
            GREEN
        } else {
            off
        };
        shape = shape.rect([i as f32 * pitch, 0., pitch - 1., h], ink);
    }
    canvas(shape.view_box(w, h)).size(w, h).a11y_hidden()
}

/// One hole of the speaker grill behind the patch, at three times its size so
/// that it stays round on a scaled display. The stops are the manual's.
fn hole() -> Pixels {
    const N: usize = 36;
    let fade = |d: f32, full: f32, none: f32| ((none - d) / (none - full)).clamp(0., 1.);
    let mut rgba = Vec::with_capacity(N * N * 4);
    for i in 0..N * N {
        let at = |i: usize| (i as f32 + 0.5) / 3. - 6.;
        let (x, y) = (at(i % N), at(i / N));
        let black = fade(x.hypot(y), 1.87, 2.21);
        let glint = 0.04 * fade(x.hypot(y - 0.6), 2.14, 2.5);
        for base in [12., 11., 14.] {
            rgba.push(((base + (255. - base) * glint) * (1. - black)).round() as u8);
        }
        rgba.push(255);
    }
    Pixels::from_rgba(N as u32, N as u32, rgba)
}
/// The board's floor. It belongs to the window: it does not pan or zoom.
fn grill(floor: El) -> El {
    thread_local! {
        static HOLE: Pixels = hole();
    }
    let floor = floor.fill(CANVAS);
    if STRONG.get() {
        return floor;
    }
    HOLE.with(|hole| floor.pixels_tile(hole, [12., 12.]))
}

fn curve((x1, y1): (f32, f32), (x2, y2): (f32, f32)) -> Path {
    let (dx, dy) = ((x2 - x1).abs(), (y2 - y1).abs());
    // With longer handles a short level cable would run back over itself, and
    // that fills the gaps between its dashes.
    let r = (dx * 0.48).clamp(28., 160.).min(dx + dy);
    Path::new()
        .move_to([x1, y1])
        .cubic_to([x1 + r, y1], [x2 - r, y2], [x2, y2])
}
/// A line that is solid without a `dash`. With one, `moved` is how far the
/// pattern has travelled towards the target.
fn cable(
    shape: Shape,
    path: &Path,
    ink: Color,
    w: f32,
    dash: Option<[f32; 2]>,
    moved: f32,
) -> Shape {
    let mut style = StrokeStyle::new().with_cap(LineCap::Butt);
    if let Some(dash) = dash {
        style = style.with_dash_array(dash).with_dash_offset(-moved);
    }
    shape.stroke_path_styled(path, w, &style, ink)
}
/// Whether the engine has this cable as it is drawn. A new one, or one whose
/// edit was refused, is only on the board.
pub(super) fn applied(s: &State, link: &Connection) -> bool {
    let live = s.session.committed.as_ref();
    live.is_some_and(|live| live.connections.contains(link))
}
/// Whether the engine plays, or may still do so: audio that was told to stop has
/// stopped only once the driver has said so.
fn may_sound(s: &State) -> bool {
    s.running() || s.session.status == Status::Stopping
}
/// What a stop is called that is not over, here as in the strip above.
fn stopping(s: &State) -> Option<(&'static str, Color)> {
    (s.session.status == Status::Stopping).then(|| {
        if s.session.stop_unconfirmed() {
            ("not stopped", DANGER)
        } else {
            ("stopping", ORANGE)
        }
    })
}
/// The nodes of the live route that send a signal on. What nothing but muted
/// cards feeds has none to send. A plug-in without a cable to it may make its own.
/// Only the live route counts: to block a plug-in, or to fail at the next route,
/// takes nothing out of it, and an edit is not heard before it is applied.
fn sounding(s: &State) -> HashSet<&str> {
    let mut found = HashSet::new();
    let Some(live) = s.session.committed.as_ref().filter(|_| may_sound(s)) else {
        return found;
    };
    let fed = |n: &Node| live.connections.iter().any(|link| link.target == n.id);
    let mut next: Vec<&Node> = live.nodes.iter().collect();
    next.retain(|n| match n.kind {
        Kind::Input | Kind::Midi => true,
        Kind::Plugin => !fed(n),
        Kind::Output => false,
    });
    while let Some(n) = next.pop() {
        if !n.muted && found.insert(n.id.as_str()) {
            let links = live.connections.iter().filter(|link| link.source == n.id);
            next.extend(links.filter_map(|link| live.node(&link.target)));
        }
    }
    found
}
/// Whether a signal goes through a cable. The canvas, the inspector and the
/// clock of the dashes all go by this. A bypassed plug-in still passes it on. So
/// does one that stopped while audio was running: the engine goes round it.
/// Whoever asks for all the cables of a frame asks here once.
pub(super) fn flowing(s: &State) -> impl Fn(&Connection) -> bool + '_ {
    let sounding = sounding(s);
    move |link| s.running() && applied(s, link) && sounding.contains(link.source.as_str())
}
/// What this cable does, in a word and its colour.
pub(super) fn passage(s: &State, link: &Connection, from: &Node) -> (&'static str, Color) {
    passage_in(s, link, from, &sounding(s))
}
fn passage_in(
    s: &State,
    link: &Connection,
    from: &Node,
    sounding: &HashSet<&str>,
) -> (&'static str, Color) {
    let live = may_sound(s) && applied(s, link);
    let broken = s.blocked(&from.path).is_some() || s.fault(from).is_some();
    if live && sounding.contains(link.source.as_str()) {
        stopping(s).unwrap_or_else(|| ("active", signal(link, from)))
    } else if live || from.muted {
        ("muted", SILENT)
    } else if s.running() && !broken {
        ("pending", ORANGE)
    } else {
        ("idle", MUTED)
    }
}
/// Whether the engine has this very plug-in in the route that plays.
fn plays(s: &State, n: &Node) -> bool {
    let live = s.session.committed.as_ref().filter(|_| s.running());
    live.and_then(|live| live.node(&n.id))
        .is_some_and(|live| live.path.eq_ignore_ascii_case(&n.path))
}
/// Whether the engine can have this plug-in. One that is blocked, or that a new
/// route failed at, stays in the route that plays, with all of its controls.
pub(super) fn loads(s: &State, n: &Node) -> bool {
    s.blocked(&n.path).is_none() && s.fault(n).is_none() || plays(s, n)
}
/// The colour of a cable that a signal goes through. Past a bypassed plug-in it
/// is still the input's.
pub(super) fn signal(link: &Connection, from: &Node) -> Color {
    if link.midi {
        AMBER
    } else if from.kind == Kind::Input || from.bypassed {
        ORANGE
    } else {
        GREEN
    }
}
/// Zooming out, or a smaller window, takes their handles from the cables. Focus
/// would be on a card, where Delete removes that card.
fn handle_gone(s: &mut State, tx: &mut Tx) {
    if s.editor.cable.is_some() && s.editor.resolved().zoom < State::WIRE_ZOOM {
        s.focus_selected(tx);
    }
}
/// A cable as it is drawn.
struct Line {
    from: (f32, f32),
    to: (f32, f32),
    ink: Color,
    w: f32,
    dash: Option<[f32; 2]>,
    moved: f32,
}
/// All that the layer of cables is drawn from. While it stays the same, the
/// layer is kept from the frame before and no cable is cut into dashes again.
/// `draw` must not ask anything else, or an old cable could stay on the board.
struct Cables {
    size: (f32, f32),
    lines: Vec<Line>,
}
impl Hash for Line {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // By name and in full, so that another field cannot be forgotten here.
        let Self {
            from,
            to,
            ink,
            w,
            dash,
            moved,
        } = self;
        [from.0, from.1, to.0, to.1, *w, *moved]
            .map(f32::to_bits)
            .hash(state);
        dash.map(|dash| dash.map(f32::to_bits)).hash(state);
        ink.hash(state);
    }
}
impl Hash for Cables {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let Self { size, lines } = self;
        [size.0, size.1].map(f32::to_bits).hash(state);
        lines.hash(state);
    }
}
impl Cables {
    fn draw(&self) -> El {
        let (w, h) = self.size;
        let shape = self.lines.iter().fold(Shape::new(), |shape, line| {
            let path = curve(line.from, line.to);
            cable(shape, &path, line.ink, line.w, line.dash, line.moved)
        });
        canvas(shape.view_box(w, h))
            .size(w, h)
            .absolute(0., 0.)
            .a11y_hidden()
    }
    fn layer(&self) -> El {
        memo("cables", self, || self.draw())
    }
}
fn line(
    s: &State,
    link: &Connection,
    (a, b): (&Node, &Node),
    c: Camera,
    selected: bool,
    sounding: &HashSet<&str>,
) -> Line {
    let lit = selected || s.editor.selected.contains(&a.id) || s.editor.selected.contains(&b.id);
    let (word, ink) = passage_in(s, link, a, sounding);
    Line {
        from: port(a, c, true),
        to: port(b, c, false),
        ink: match word {
            _ if lit => ORANGE,
            "active" | "muted" => ink,
            "pending" | "idle" => border_color(DIM),
            // Nobody knows whether it has ended. It only stops to move.
            _ => signal(link, a),
        },
        w: if lit || STRONG.get() { 3. } else { 2. },
        dash: (!lit).then_some(if link.midi { MIDI_DASH } else { DASH }),
        moved: if word == "active" { MARCH.get() } else { 0. },
    }
}
fn wires(s: &State, w: f32, h: f32, c: Camera, sounding: &HashSet<&str>) -> (El, Vec<El>) {
    let mut lines = vec![];
    let mut handles = vec![];
    let graph = &s.editor.graph;
    for link in &graph.connections {
        let (Some(a), Some(b)) = (graph.node(&link.source), graph.node(&link.target)) else {
            continue;
        };
        let selected = s
            .editor
            .cable
            .as_ref()
            .is_some_and(|(from, to)| from == &a.id && to == &b.id);
        let line = line(s, link, (a, b), c, selected, sounding);
        let (from, to) = (line.from, line.to);
        // A curve stays between its ends, but for its handles' length.
        let (left, right) = (from.0.min(to.0) - 160., from.0.max(to.0) + 160.);
        let (top, bottom) = (from.1.min(to.1) - 4., from.1.max(to.1) + 4.);
        if right > 0. && left < w && bottom > 0. && top < h {
            lines.push(line);
        }
        if c.zoom >= State::WIRE_ZOOM {
            let a_id = a.id.clone();
            let b_id = b.id.clone();
            let edge = (a.id.clone(), b.id.clone());
            let ends = edge.clone();
            let x = (from.0 + to.0) * 0.5 - 14.;
            let y = (from.1 + to.1) * 0.5 - 14.;
            let name = format!(
                "{} cable from {} to {}. Edit or disconnect",
                if link.midi { "MIDI" } else { "Audio" },
                a.name,
                b.name
            );
            handles.push(
                menu::cable(
                    bare(
                        control(State::cable_key(&a.id, &b.id), name, move |s| {
                            s.select_wire(&a_id, &b_id)
                        }),
                        28.,
                        28.,
                    ),
                    link,
                )
                .data(steady::For::the(s.editor.patch))
                .on_payload_drop_as(move |s: &mut State, p: &crate::library::Plugin, _, _| {
                    s.drop_effect(p, None, Some(edge.clone()));
                })
                // The next control would be a card or another cable, which
                // Delete then removes. It does nothing here.
                .focus_return("fit")
                // As for the parts of a card.
                .chain_on_focus_change(move |s: &mut State, here, tx| {
                    let handle = cable_handle(s, &ends.0, &ends.1);
                    if let Some(handle) = handle.filter(|_| here && tx.focus_visible()) {
                        s.editor.reveal(handle);
                    }
                })
                .on_unmount(handle_gone)
                .absolute(x, y)
                // Only drawn under the pointer, with the keyboard on it, or for
                // the cable that is selected. The target is always there.
                .child(
                    el().size(8., 8.)
                        .fill(if selected { ORANGE } else { Color::TRANSPARENT })
                        .group_fill(INK)
                        .a11y_hidden(),
                ),
            );
        }
    }
    let size = (w, h);
    (Cables { size, lines }.layer(), handles)
}
/// The cable being dragged. It lies over the cards, as its end follows the
/// pointer across them.
fn cable_in_hand(s: &State, w: f32, h: f32, c: Camera) -> Option<El> {
    let from = s.editor.graph.node(s.editor.patching.as_deref()?)?;
    let line = curve(port(from, c, true), s.editor.cursor?);
    let width = if STRONG.get() { 3. } else { 2. };
    let shape = cable(Shape::new(), &line, ORANGE, width, Some(DASH), 0.);
    Some(
        canvas(shape.view_box(w, h))
            .key("cable-in-hand")
            .size(w, h)
            .absolute(0., 0.)
            .a11y_hidden(),
    )
}
pub(super) fn kind(n: &Node) -> &'static str {
    match n.kind {
        Kind::Input => "input",
        Kind::Output => "output",
        Kind::Plugin => "VST3",
        Kind::Midi => "MIDI",
    }
}
pub(super) fn binding(n: &Node) -> String {
    if let Some(b) = &n.binding {
        if b.channels.len() == 2 {
            format!(
                "stereo · {}+{}",
                b.channels[0].saturating_add(1),
                b.channels[1].saturating_add(1)
            )
        } else if let Some(ch) = b.channels.first() {
            format!("mono · {}", ch.saturating_add(1))
        } else {
            "unassigned".into()
        }
    } else if n.kind == Kind::Midi {
        "all channels".into()
    } else {
        "stereo".into()
    }
}
/// What an audio or MIDI card is connected to outside the patch.
fn device(s: &State, n: &Node) -> Option<String> {
    if n.kind == Kind::Midi {
        return n.midi_binding.as_ref().map(|b| b.name.clone());
    }
    let device = s.settings.audio_device.as_ref()?;
    let end = if n.kind == Kind::Input {
        &device.input_endpoint_name
    } else {
        &device.output_endpoint_name
    };
    Some(end.as_ref().unwrap_or(&device.display_name).clone())
}

/// The type on a card: `LABEL`, and `TINY` over a value. It is as large as the
/// card is, but never below 10 points.
pub(super) fn type_at(z: f32) -> TextStyle {
    let size = (11. * z).max(10.);
    monospace(size, 400.).tracking(0.04 * size).lh(1.2 * size)
}
fn small(z: f32) -> TextStyle {
    let size = (10. * z).max(10.);
    monospace(size, 500.).tracking(0.08 * size).lh(1.2 * size)
}
/// What so many characters of either take.
fn length(text: &str, z: f32) -> f32 {
    text.chars().count() as f32 * 0.64 * (11. * z).max(10.)
}
fn small_length(text: &str, z: f32) -> f32 {
    text.chars().count() as f32 * 0.68 * (10. * z).max(10.)
}
/// A control without a box, as the old cards have them. The whole area still
/// takes the press and shows the focus ring.
fn bare(control: El, w: f32, h: f32) -> El {
    control
        .px(0.)
        .size(w, h)
        .border(0., Color::TRANSPARENT)
        .hover_fill(Color::TRANSPARENT)
        .hover_border(Color::TRANSPARENT)
        .press_fill(Color::TRANSPARENT)
}
/// The size of a command on a card. It keeps a target of 24 points at the
/// smallest zoom that shows it.
fn sign_width(sign: &str, z: f32) -> f32 {
    (length(sign, z) + 2.).max(24.)
}
fn sign_height(z: f32) -> f32 {
    (26. * z).max(24.)
}
/// The accessible name begins with the word that `sign` shows, so that saying
/// what one sees finds the command. Without it, the keyboard goes to "fit", like
/// that of a card: on the card itself, Delete would remove the card.
fn on_card(
    n: &Node,
    key: &str,
    name: String,
    sign: &str,
    ink: Color,
    z: f32,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let key = format!("{key}-{}", n.id);
    let hover = match ink {
        // What removes the card is red before it is pressed.
        MUTED if sign.contains(CROSS) => DANGER,
        MUTED => INK,
        ink => ink,
    };
    bare(
        control(key, name.clone(), action),
        sign_width(sign, z),
        sign_height(z),
    )
    .help(name)
    .focus_return("fit")
    .child(
        mono(sign)
            .font(type_at(z))
            .color(ink)
            .group_color(hover)
            .a11y_hidden(),
    )
}
/// A line under the sign of a switch that is on, so that its colour does not say
/// it alone.
fn underlined(command: El, sign: &str, ink: Color, z: f32) -> El {
    let (w, line) = (sign_width(sign, z), length(sign, z));
    let below = sign_height(z) / 2. + 0.64 * (11. * z).max(10.);
    command.child(
        el().absolute((w - line) / 2., below)
            .size(line, 2.)
            .fill(ink)
            .a11y_hidden(),
    )
}
/// A command in a card's head, which is where one takes hold of the card. So
/// apart from its own press it does what the card does: its menu opens and it
/// drags. Every press counts, however fast, as for any other switch.
fn on_head(command: El, s: &State, n: &Node) -> El {
    let drag = n.id.clone();
    let command = command.on_drag(move |s: &mut State, d: &mut Drag, _| drag_card(s, &drag, d));
    menu::node(command, s, n)
}
const CROSS: char = '×';
/// The commands of a plug-in and where they are on its card: at the right of the
/// head as `[ on ] [ m ] [ gui ] [ × ]`, or in the middle of a small card's foot
/// as `[ b ] [ m ] [ g ] [ × ]`.
struct Signs {
    /// The whole signs are only in a head.
    head: bool,
    /// Without the air inside the brackets.
    tight: bool,
    /// What `[ on ]` reads on a bypassed card.
    off: &'static str,
    widths: [f32; 4],
    gap: f32,
    /// From the card's top left corner.
    at: [f32; 2],
}
impl Signs {
    fn new(n: &Node, c: Camera) -> Self {
        let z = c.zoom;
        let [_, _, w, h] = place(n, c);
        let mut signs = Self {
            head: z >= MIN_KNOB_ZOOM,
            tight: false,
            off: "[ b ]",
            widths: [0.; 4],
            gap: 0.,
            at: [0.; 2],
        };
        if !signs.head {
            let room = w - 2. * (jack_radius(z) + 2.);
            let free = |signs: &Self| (room - signs.widths.iter().sum::<f32>()) / 3.;
            signs.measure(z);
            if free(&signs) < 4. {
                signs.tight = true;
                signs.off = "[b]";
                signs.measure(z);
            }
            signs.gap = free(&signs).clamp(0., 20. * z);
            let foot = foot_height(z);
            signs.at = [(w - signs.width()) / 2., h - (foot + sign_height(z)) / 2.];
            return signs;
        }
        // The manual's 10 between two signs, each of which has a point around it.
        // A name that needs the room brings them closer, and then takes the air
        // out of them.
        let name = length(&n.name, z) + 1.;
        let room = (PLUGIN_WIDTH - 2. * SIDE - LIGHTS[0] - 2. * LIGHT_GAP) * z - name;
        for (off, tight, least) in [
            ("[ byp ]", false, 8.),
            ("[byp]", false, 5.),
            ("[byp]", true, 2.),
        ] {
            (signs.off, signs.tight) = (off, tight);
            signs.measure(z);
            let free = (room - signs.widths.iter().sum::<f32>()) / 3.;
            signs.gap = free.clamp(least * z, 8. * z);
            if free >= least * z {
                break;
            }
        }
        signs.at = [
            w - SIDE * z + 1. - signs.width(),
            (head_height(z) - sign_height(z)) / 2.,
        ];
        signs
    }
    fn sign(&self, word: &str) -> String {
        dock_text(word, self.tight)
    }
    fn words(&self) -> [&'static str; 4] {
        if self.head {
            ["on", "m", "gui", "×"]
        } else {
            ["b", "m", "g", "×"]
        }
    }
    fn measure(&mut self, z: f32) {
        self.widths = self.words().map(|word| sign_width(&self.sign(word), z));
        // If the first one changed with its word, the next press at its left end
        // could miss it.
        self.widths[0] = self.widths[0].max(sign_width(self.off, z));
    }
    fn width(&self) -> f32 {
        self.widths.iter().sum::<f32>() + 3. * self.gap
    }
    /// Where the command of this number begins on its card.
    fn begins(&self, index: usize) -> [f32; 2] {
        let before = &self.widths[..index];
        let x = self.at[0] + before.iter().map(|w| w + self.gap).sum::<f32>();
        [x, self.at[1]]
    }
}
/// What the bypass and the mute of a card read now within their brackets, or nothing
/// where the card is too small for them.
pub(super) fn switch_words(s: &State, n: &Node) -> Option<[&'static str; 2]> {
    let c = s.editor.resolved();
    let shown = n.kind == Kind::Plugin && c.zoom >= LEAST_CARD;
    shown.then(|| {
        let signs = Signs::new(n, c);
        let [on, mute, ..] = signs.words();
        let off = signs.off.trim_matches(['[', ' ', ']']);
        [if signs.head && n.bypassed { off } else { on }, mute]
    })
}
fn commands(s: &State, n: &Node, c: Camera) -> El {
    let (z, signs) = (c.zoom, Signs::new(n, c));
    let [on, mute, gui, cross] = signs.words().map(|word| signs.sign(word));
    let (toggle, silence, opened) = (n.id.clone(), n.id.clone(), n.id.clone());
    let (sign, name) = match (signs.head, n.bypassed) {
        (true, true) => (signs.off, format!("Bypass {}", n.name)),
        (true, false) => (on.as_str(), format!("On: bypass {}", n.name)),
        _ => (on.as_str(), format!("B: bypass {}", n.name)),
    };
    let ink = if n.bypassed { ORANGE } else { MUTED };
    let mut bypass = on_card(n, "bypass", name, sign, ink, z, move |s| {
        s.runtime_toggle(&toggle, true)
    })
    .checked(n.bypassed);
    if signs.head {
        bypass = bypass.w(signs.widths[0]).justify_end().pr(1.);
    } else if n.bypassed {
        bypass = underlined(bypass, sign, ink, z);
    }
    // The grey of the card's light and word. Orange means bypass here.
    let ink = if n.muted { SILENT } else { MUTED };
    let name = format!("M: mute {}", n.name);
    let mut muted = on_card(n, "mute", name, &mute, ink, z, move |s| {
        s.runtime_toggle(&silence, false)
    })
    .checked(n.muted);
    if n.muted {
        muted = underlined(muted, &mute, ink, z);
    }

    let shown = window_open(s, &n.id);
    let does = if s.controls_in_inspector(&n.id) {
        "show the controls"
    } else if shown {
        "close the window"
    } else {
        "open the window"
    };
    let name = if signs.head { "GUI" } else { "G" };
    let name = format!("{name}: {does} of {}", n.name);
    let ink = if shown { GREEN } else { MUTED };
    let at = signs.begins(2);
    let mut window = on_card(n, "gui", name, &gui, ink, z, |_| {}).on_press(
        // Showing the controls selects the card, which can move it as well.
        move |s: &mut State, tx: &mut Tx| {
            // The second press of a double one must not undo the first.
            if tx.press_point().is_some() && s.editor.presses.second() {
                return;
            }
            if window_open(s, &opened) {
                close_window(s, &opened);
                return;
            }
            s.first_press = FirstPress::new(&opened, tx, at);
            open(s, &opened);
        },
    );
    if shown {
        window = underlined(window, &gui, ink, z);
    }

    let (gone, key) = (n.id.clone(), format!("remove-{}", n.id));
    let name = format!("Remove {}", n.name);
    let at = signs.begins(3);
    let remove = on_card(n, "remove", name, &cross, MUTED, z, |_| {}).on_press(
        move |s: &mut State, tx: &mut Tx| {
            // Nor may one that began beside it, or on what was here before.
            let pointed = tx.press_point().is_some();
            if pointed && s.editor.presses.second() || !s.takes(&key, tx) {
                return;
            }
            s.first_press = FirstPress::new(&gone, tx, at).map(|first| FirstPress {
                removes: true,
                ..first
            });
            put_down(s);
            s.editor.select(&gone, false);
            s.command(crate::shortcuts::Command::Delete);
        },
    );
    row()
        .key(format!("head-{}", n.id))
        .gap(signs.gap)
        .children([bypass, muted, window, remove].map(|command| on_head(command, s, n)))
}
/// Below the knobs: the pages at the left, `[ cfg ]` in the middle and what the
/// plug-in delays the sound by at the right.
fn foot_commands(s: &State, n: &Node, c: Camera) -> El {
    let (z, [x, y, w, h]) = (c.zoom, place(n, c));
    let (tall, foot) = (sign_height(z), foot_height(z));
    let view = crate::pages::View::new(n, &s.params);
    let (page, count) = (view.page, view.grids.len());
    let mut bar = el()
        .key(format!("foot-{}", n.id))
        .absolute(x, y + h - (foot + tall) / 2.)
        .size(w, tall);
    const CONFIGURE: &str = "[ cfg ]";
    let edge = foot_pad(z);
    let mut end = 0.;
    if count > 1 {
        let (previous, next) = (n.id.clone(), n.id.clone());
        let arrow = sign_width("◀", z);
        let digits = (length(&format!("{count}/{count}"), z) + 2.).max(24. * z);
        let left = (32. * z).max(edge + small_length("in", z) + 2.);
        end = left + 2. * arrow + digits;
        bar = bar.child(
            row()
                .key("turn")
                .absolute(left, 0.)
                .child(
                    on_card(
                        n,
                        "back",
                        format!("Previous page of {}", n.name),
                        "◀",
                        MUTED,
                        z,
                        move |s| s.turn_to(&previous, page.saturating_sub(1)),
                    )
                    .pending(page == 0),
                )
                .child(
                    row()
                        .size(digits, tall)
                        .center()
                        .child(page_count(page + 1, count).font(type_at(z))),
                )
                .child(
                    on_card(
                        n,
                        "forward",
                        format!("Next page of {}", n.name),
                        "▶",
                        MUTED,
                        z,
                        move |s| s.turn_to(&next, page + 1),
                    )
                    .pending(page + 1 >= count),
                ),
        );
    }
    let id = n.id.clone();
    let middle = (w - sign_width(CONFIGURE, z)) / 2.;
    bar = bar.child(
        on_card(
            n,
            "pages",
            format!("Cfg: edit pages of {}", n.name),
            CONFIGURE,
            MUTED,
            z,
            move |s| {
                put_down(s);
                // The pages open in a dialog. The panels stay as they are.
                s.select_in_place(&id);
                s.open_pages();
            },
        )
        .absolute(middle.max(end), 0.),
    );
    let delay = s.session.latencies.get(&n.id).copied().unwrap_or(0);
    if delay == 0 || !s.running() {
        return bar;
    }
    let shown = format!("{delay} smp");
    let long = length(&shown, z) + 1.;
    let right = w - edge - small_length("out", z) - 8. * z;
    bar.child(
        row()
            .key("latency")
            .absolute(right - long, 0.)
            .size(long, tall)
            .center_y()
            .child(
                mono(shown)
                    .font(type_at(z))
                    .a11y_value(format!("{} delays by {delay} samples", n.name)),
            ),
    )
}
/// What keeps the words in a foot clear of the jacks' hit targets, so that a
/// press on a word reaches the card.
fn foot_pad(z: f32) -> f32 {
    (16. * z).max(jack_radius(z) + 1.)
}
/// `1/3`, which a screen reader gets as one phrase.
pub(super) fn page_count(page: usize, count: usize) -> El {
    let shown = page.to_string();
    let end = shown.len();
    rich(
        format!("{shown}/{count}"),
        vec![Span::new(0, end).color(ORANGE)],
    )
    .color(MUTED)
    // Windows takes the name of a plain text from its value.
    .a11y_value(format!("Page {page} of {count}"))
}
/// The latest click on a card, which may be the first half of a double-click.
pub(crate) struct FirstPress {
    id: String,
    /// The pointer and the card's top left corner, in window points.
    point: [f32; 2],
    card: [f32; 2],
    touch: bool,
    /// When it ended. A later press on the same spot counts from its start.
    at: SystemTime,
    /// Whether that later press is still down.
    held: bool,
    /// It was on `[ × ]`. What the card was over must not get the second half.
    removes: bool,
}
impl FirstPress {
    /// Keys and screen readers press a card too, but not at a point.
    /// `at` is where the pressed element begins on its card.
    fn new(id: &str, tx: &Tx, at: [f32; 2]) -> Option<Self> {
        let p = tx.press_point()?;
        Some(Self {
            id: id.to_owned(),
            point: [p.window_x, p.window_y],
            card: [p.window_x - p.x - at[0], p.window_y - p.y - at[1]],
            touch: tx.touch_tap(),
            at: tx.wall_time(),
            held: false,
            removes: false,
        })
    }
    /// Whether a click can still end at `now`. The clock may have been set back.
    fn recent(&self, now: SystemTime, interval: f64) -> bool {
        now.duration_since(self.at)
            .is_ok_and(|t| t < Duration::from_secs_f64(interval))
    }
}
/// With a cable in hand, selecting a card connects it. So a command that has to
/// select its own card puts the cable down first.
fn put_down(s: &mut State) {
    s.editor.patching = None;
    s.editor.cursor = None;
}
#[cfg(any(test, feature = "inspection"))]
thread_local! {
    /// The plug-ins that have a window in a test or a scene, which has no engine.
    static WINDOWS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(vec![]) };
}
/// From here on this plug-in has a window, for a scene.
#[cfg(feature = "inspection")]
pub(crate) fn pretend_window(id: String) {
    WINDOWS.with_borrow_mut(|open| open.push(id));
}
/// Whether the plug-in has its own window open.
fn window_open(s: &State, id: &str) -> bool {
    #[cfg(any(test, feature = "inspection"))]
    if WINDOWS.with_borrow(|open| open.iter().any(|open| open == id)) {
        return true;
    }
    let open = s.host.as_ref().map(|host| host.state.open_editors.lock());
    open.is_some_and(|open| open.is_ok_and(|open| open.contains(id)))
}
/// The settings that were changed in it stay, so this waits for nothing.
fn close_window(s: &mut State, id: &str) {
    #[cfg(any(test, feature = "inspection"))]
    WINDOWS.with_borrow_mut(|open| open.retain(|open| open != id));
    let result = s.host.as_ref().map(|host| {
        crate::controls::close_plugin_editor(id.to_owned(), &host.state).map_err(|e| e.to_string())
    });
    if let Some(Err(e)) = result {
        s.fail(e);
    }
}
/// What a double-click on a card does, and `[ gui ]`. The controls of an
/// included effect are in the inspector, which selects the card.
fn open(s: &mut State, id: &str) {
    if s.controls_in_inspector(id) {
        put_down(s);
    }
    if s.editor
        .graph
        .node(id)
        .is_some_and(|n| n.kind == Kind::Plugin)
    {
        s.plugin_window(id, false);
    }
}
/// Whether a press has gone too far to be a click.
fn slid(d: &Drag) -> bool {
    let way = if d.touch() {
        d.dx.hypot(d.dy)
    } else {
        d.dx.abs().max(d.dy.abs())
    };
    way > slip(d)
}
fn drag_card(s: &mut State, id: &str, d: &mut Drag) {
    match d.phase {
        Phase::Down => d.data = 0.,
        Phase::Move if d.data != 0. || slid(d) => {
            if d.data == 0. {
                s.editor.start_drag(id);
                d.data = 1.;
            }
            s.editor.move_drag(d.dx, d.dy);
        }
        Phase::Up if d.data != 0. => s.editor.end_drag(d.cancelled()),
        _ => {}
    }
}
/// Selecting a card opens the inspector at once. That can move the card away
/// from a resting pointer, or cover it. Rune pairs only presses on the same
/// element, so the second click would act on whatever took the card's place.
/// Until a double-click is no longer possible, that spot stays the card's: a
/// click there is the second one, and a drag or a right-click is on the card.
/// `origin` is the board's top left corner in the window and `w` its width.
pub(super) fn second_press(s: &State, cx: &Cx<State>, origin: [f32; 2], w: f32) -> Option<El> {
    let first = s.first_press.as_ref()?;
    let interval = cx.double_click_interval();
    let until = first.at + Duration::from_secs_f64(interval);
    let n = s.editor.graph.node(&first.id);
    if first.removes {
        // The rest of a double press on `[ × ]`, whose card has gone.
        if n.is_some() || !first.recent(cx.wall_time(), interval) {
            return None;
        }
        cx.wake_at_wall_time(until);
        let r = if first.touch { 40. } else { 8. };
        return Some(
            spot(first.point, r)
                .on_background_press(|_: &mut State| {})
                .on_drag(|_: &mut State, _: &mut Drag, _| {}),
        );
    }
    let n = n?;
    // Rune cancels a drag when its element goes, so a held press keeps it.
    if !first.held {
        let current = s.editor.current().is_some_and(|c| c.id == n.id);
        if !current || !first.recent(cx.wall_time(), interval) {
            return None;
        }
        let [x, y, ..] = place(n, s.editor.resolved());
        // A card that stayed in place gets the press itself.
        if (origin[0] + x - first.card[0]).abs() < 1.
            && (origin[1] + y - first.card[1]).abs() < 1.
            && first.point[0] < origin[0] + w
        {
            return None;
        }
        cx.wake_at_wall_time(until);
    }
    // Rune's own limits for the distance between two clicks or two taps. The
    // second one may move as far again before its release.
    let r = if first.touch { 40. } else { 4. };
    let r = if first.held { r * 2. } else { r };
    let (id, drag) = (n.id.clone(), n.id.clone());
    let spot = spot(first.point, r)
        .on_background_press(move |s: &mut State, tx: &mut Tx| {
            // As in Rune, a press held for longer is not a click.
            let (now, interval) = (tx.wall_time(), tx.double_click_interval());
            let first = s.first_press.as_ref();
            if first.is_some_and(|f| f.recent(now, interval)) {
                open(s, &id);
            }
        })
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            drag_card(s, &drag, d);
            if let Some(first) = &mut s.first_press {
                if d.phase == Phase::Down {
                    first.at = tx.wall_time();
                }
                first.held = d.phase != Phase::Up;
            }
        });
    Some(menu::node(spot, s, n))
}
/// What takes a press at this point of the window, within `r` around it.
fn spot([x, y]: [f32; 2], r: f32) -> El {
    el().key("second-press")
        .data(steady::StandIn)
        .absolute(x - r, y - r)
        .size(r * 2., r * 2.)
        .a11y_hidden()
        .preserve_focus_on_press(true)
        .wheel_passes_below()
        // As in Rune, a press anywhere else ends the pair.
        .on_any_press(|s: &mut State, _, p, _| {
            if p.x < 0. || p.y < 0. || p.x > p.w || p.y > p.h {
                s.first_press = None;
            }
        })
}
/// A bar at the top or the bottom of a card, on the tone that recedes. The card's
/// own edge takes one point of it.
fn bar(h: f32) -> El {
    row().w_full().h(h - 1.).shrink_by(0.).center_y().fill(BG)
}
/// The light and the name at the top of a card, which end before `right`.
fn head(n: &Node, z: f32, light: Color, right: f32) -> El {
    let size = LIGHTS[usize::from(n.kind != Kind::Plugin)];
    let (size, pad, gap, font) = if z < MIN_KNOB_ZOOM {
        (size.max(9.), 12., 9., title_type(z))
    } else {
        (size, SIDE, LIGHT_GAP, type_at(z))
    };
    let side = if z < LEAST_CARD {
        3.
    } else {
        (pad * z).max(5.)
    };
    bar(head_height(z))
        .key("head")
        // Here one takes hold of the card.
        .cursor(rune::Cursor::Grab)
        .pl(side)
        .pr(right.max(side))
        .gap((gap * z).max(4.))
        .child(led((size * z).max(5.), light))
        .child(
            mono(n.name.to_lowercase())
                .key("name")
                .font(font)
                .color(INK)
                .min_w(0.)
                .truncate(),
        )
}
/// The name on a card that is too small for its controls, where it is larger
/// than all else.
fn title_type(z: f32) -> TextStyle {
    monospace((16. * z).max(11.), 560.)
}
/// `[ active ]`, `[active]` or `active`, whichever has all of its letters in this
/// much room. If none has, there is a sign in its place, so that a state never is
/// a colour alone.
fn state_word(state: &'static str, ink: Color, room: f32, z: f32) -> El {
    let shapes = [
        format!("[ {state} ]"),
        format!("[{state}]"),
        state.to_owned(),
    ];
    // The space after the last letter may go over.
    let fits = |word: &String| length(word, z) - 0.4 <= room;
    match shapes.into_iter().find(fits) {
        Some(word) => mono(word).font(type_at(z)).color(ink),
        None => state_sign(state, ink, 9.),
    }
}
/// The width for that on a card without knobs, between edges that are this far
/// apart.
fn state_room(z: f32, inner: f32) -> f32 {
    let side = if z < LEAST_CARD {
        LEAST_SIDE
    } else {
        (12. * z).max(5.)
    };
    inner - 2. * side
}
/// Whether the card needs nobody: what it does is what it should do.
fn usual(state: &str) -> bool {
    matches!(state, "active" | "idle")
}
/// A state as a shape: a cross for what does not work, a bar for silence, an open
/// square for what is passed by, two dots for what is on its way, and a triangle
/// for what leads nowhere. The light of a card is a full square.
fn state_sign(state: &str, ink: Color, size: f32) -> El {
    canvas(state_shape(state, ink).view_box(9., 9.))
        .key("sign")
        .size(size, size)
        .shrink_by(0.)
        .a11y_hidden()
}
fn state_shape(state: &str, ink: Color) -> Shape {
    let shape = Shape::new();
    let pen = |shape: Shape, path: &str| shape.stroke_svg(path, 1.8, LineCap::Butt, ink);
    match state {
        "active" | "idle" => shape.rect([1., 1., 7., 7.], ink),
        "muted" | "no input" => shape.rect([0., 3., 9., 3.], ink),
        "bypass" => pen(shape, "M1.4 1.4 H7.6 V7.6 H1.4 Z"),
        "pending" | "stopping" => shape
            .rect([0., 2.5, 3.5, 3.5], ink)
            .rect([5.5, 2.5, 3.5, 3.5], ink),
        "unrouted" => pen(shape, "M4.5 1.8 L8 7.6 H1 Z"),
        _ => pen(shape, "M1 1 L8 8 M8 1 L1 8"),
    }
}
/// The level of each channel of an input or output, in a width of `w`: its number,
/// a thin bar, and a dot while it is overloaded. Each has a line of this height.
fn channels(s: &State, n: &Node, w: f32, z: f32, line: f32) -> El {
    let bound = n.binding.as_ref().map_or(&[][..], |b| &b.channels);
    let numbers: Vec<_> = bound
        .iter()
        .map(|channel| channel.saturating_add(1).to_string())
        .collect();
    let widths = numbers.iter().map(|number| small_length(number, z));
    let number_width = widths.fold(0., f32::max);
    let (gap, dot, high) = ((6. * z).max(4.), (4. * z).max(4.), (4. * z).max(3.));
    let long = (w - number_width - dot - 2. * gap).max(0.);
    let levels = s.levels.bars(&n.id, long).filter(|_| s.running());
    let levels: Vec<_> = levels.collect();
    let off = if STRONG.get() { EDGE } else { LED_OFF };
    let rows = bound.iter().zip(numbers).map(|(channel, number)| {
        let level = levels.iter().find(|(of, ..)| of == channel);
        let (db, clipped) = level.map_or((f32::MIN, false), |&(_, db, clipped)| (db, clipped));
        let part = ((db + 60.) / 60.).clamp(0., 1.);
        row()
            .gap(gap)
            .center_y()
            .child(
                row()
                    .w(number_width)
                    .justify_end()
                    .child(tiny(number).font(small(z).lh(line))),
            )
            .child(
                el().size(long, high)
                    .fill(off)
                    .child(el().size(long * part, high).fill(GREEN)),
            )
            .child(
                el().size(dot, dot)
                    .fill(if clipped { DANGER } else { Color::TRANSPARENT }),
            )
    });
    col().children(rows)
}
/// The state of a node in one word, on its card and in the inspector.
pub(super) fn state_of(s: &State, n: &Node) -> (&'static str, Color) {
    state_in(s, n, &sounding(s))
}
fn state_in(s: &State, n: &Node, sounding: &HashSet<&str>) -> (&'static str, Color) {
    let live = s.session.committed.as_ref().and_then(|g| g.node(&n.id));
    let device = matches!(n.kind, Kind::Input | Kind::Output);
    if device && s.session.status == Status::Lost {
        // The app waits for it. Nothing else about the card matters until then.
        ("offline", DANGER)
    } else if s.blocked(&n.path).is_some() {
        ("blocked", DANGER)
    } else if s.fault(n).is_some() {
        ("failed", DANGER)
    } else if s.dropped_out(n) {
        ("stopped", DANGER)
    } else if s.is_pending(n) {
        ("pending", ORANGE)
    } else if !s.editor.routed(&n.id) {
        ("unrouted", ORANGE)
    } else if n.muted {
        ("muted", SILENT)
    } else if n.bypassed {
        ("bypass", ORANGE)
    } else if let Some(stopping) = stopping(s) {
        stopping
    } else if !s.running() {
        ("idle", MUTED)
    } else if live.is_some() && !sounding.contains(n.id.as_str()) {
        // Every way to it comes through a muted card.
        ("no input", SILENT)
    } else {
        ("active", GREEN)
    }
}
/// What there is to add to the state, for assistive technology and where a card
/// has the room: what still sounds, or else what brings it back.
fn note_of(s: &State, n: &Node) -> Option<&'static str> {
    if s.blocked(&n.path).is_some() {
        Some(if plays(s, n) {
            "playing until the next apply"
        } else if s.selection_opens() {
            "unblock in inspector"
        } else {
            "unblock in its menu"
        })
    } else if s.fault(n).is_some() {
        Some(if plays(s, n) {
            "the last route still plays"
        } else if s.running() {
            "retry the route"
        } else {
            "start audio to retry"
        })
    } else {
        None
    }
}
/// How thick a card's edge is, its colour, and its colour under the pointer. That
/// of a selected card is twice as thick, so that its colour does not have to say
/// it alone.
fn frame(selected: bool) -> (f32, Color, Color) {
    if selected {
        (2., ORANGE, ORANGE)
    } else {
        let hover = if STRONG.get() { INK } else { EDGE };
        (1., border_color(LINE), hover)
    }
}
/// The accessible name of a card: what a press does, and all that it shows.
fn title_of(s: &State, n: &Node, state: &str) -> String {
    // Live meter readings would cause UI Automation to rename a focused control
    // on every level update. The inspector provides numeric peak and RMS.
    let action = match s.editor.patching.as_deref() {
        Some(from) if from == n.id => "Cancel connection",
        Some(_) => "Connect to",
        None if s.selection_opens() => "Select to inspect",
        None => "Select",
    };
    let mut title = format!("{action} {}, {}, {}, {state}", n.name, kind(n), binding(n));
    if let Some(note) = note_of(s, n) {
        title += ", ";
        title += note;
    }
    title
}
/// The keyboard can get to a part of a card that is out of view, or behind the
/// inspector. The card then comes in, by the least that shows it whole. A press
/// of the pointer moves nothing.
fn brought_in(part: El, id: &str) -> El {
    let id = id.to_owned();
    part.chain_on_focus_within_change(move |s: &mut State, here, tx| {
        if here && tx.focus_visible() {
            s.editor.reveal_card(&id);
        }
    })
}
/// What stands for a card that is out of view, for the keyboard and for assistive
/// technology. It brings the card in and hands the keyboard on to it. It has a key
/// of its own: where a card goes out of view, the keyboard goes to "fit" as it
/// does when one is removed, and Delete never means a card that nobody sees.
fn away(s: &State, n: &Node, c: Camera, sounding: &HashSet<&str>) -> El {
    let [x, y, w, h] = place(n, c);
    let (id, shown) = (n.id.clone(), n.id.clone());
    el().key(format!("away-{}", n.id))
        .size(w, h)
        .absolute(x, y)
        .data(steady::For::the((s.editor.patch, &n.path)))
        .role("button")
        .focusable(true)
        .label(title_of(s, n, state_in(s, n, sounding).0))
        .checked(s.editor.selected.contains(&n.id))
        .description("")
        .focus_return("fit")
        .on_press(move |s: &mut State| s.select(&id, false))
        .on_focus_change(move |s: &mut State, here, tx| {
            if here {
                s.editor.reveal_card(&shown);
                let to = format!("node-{shown}");
                tx.focus_when_shown(to, tx.focus_visible());
            }
        })
}
fn node(s: &State, n: &Node, c: Camera, sounding: &HashSet<&str>) -> El {
    let (z, [x, y, w, h]) = (c.zoom, place(n, c));
    let selected = s.editor.selected.contains(&n.id);
    let (state, ink) = state_in(s, n, sounding);
    let light = if matches!(state, "idle" | "no input") {
        LED_OFF
    } else {
        ink
    };
    let (id, drag, opened) = (n.id.clone(), n.id.clone(), n.id.clone());
    let note = note_of(s, n);
    // The frame lies over the content, and moves no text. Under it, the bars of a
    // card between two pixels would cover one side.
    let (thick, edge, hover) = frame(selected);
    let mark = |card: El| {
        card.child(
            el().absolute(0., 0.)
                .size(w, h)
                .border(thick, edge)
                .group_border(hover)
                .a11y_hidden(),
        )
    };
    let body = col()
        .key(format!("node-{}", n.id))
        .landmark_entry()
        .size(w, h)
        .absolute(x, y)
        .role("button")
        .focusable(true)
        .label(title_of(s, n, state))
        .checked(selected)
        .fill(SURFACE)
        .hover_group()
        .clip_soft(0.)
        .padding(1.)
        // The accessible name has it already.
        .description("")
        // The next control would be another card, which Delete then removes.
        .focus_return("fit")
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.first_press = FirstPress::new(&id, tx, [0.; 2]);
            s.select(&id, tx.mods().shift || tx.mods().ctrl)
        })
        .on_double_press(move |s: &mut State| open(s, &opened))
        .on_drag(move |s: &mut State, d: &mut Drag, _| drag_card(s, &drag, d));
    // What the card has between its edges.
    let inner = w - 2.;
    if z < LEAST_HEAD {
        let named = w - 2. * LEAST_SIDE >= NAME_ROOM;
        let both = named && h >= 28.;
        // With room for one of the two, a state that wants something comes first.
        let named = both || named && usual(state);
        let title = named.then(|| {
            mono(n.name.to_lowercase())
                .key("name")
                .font(title_type(z))
                .color(INK)
                .w_full()
                .align(Align::Center)
                .truncate()
                .a11y_hidden()
        });
        let ink = if usual(state) { light } else { ink };
        // On the smallest cards of all it lies on their edge.
        let size = (inner - 1.).clamp(5., 7.);
        let sign = (both || !named).then(|| state_sign(state, ink, size));
        let body = if !usual(state) {
            // No word says what the sign means.
            body.help(format!("{}, {state}", n.name))
        } else if named {
            body.help_when_descendant_truncated("name", n.name.clone(), None)
        } else {
            body.help(n.name.clone())
        };
        let body = body.px(LEAST_SIDE.min(w / 4.)).gap(2.).center();
        return mark(body.children(title).children(sign));
    }
    let room = state_room(z, inner);
    let body = if z < MIN_KNOB_ZOOM && length(state, z) - 0.4 > room {
        body.help(format!("{}, {state}", n.name))
    } else {
        body.help_when_descendant_truncated("face/head/name", n.name.clone(), None)
    };
    let face = if z < LEAST_CARD {
        col().child(head(n, z, light, 0.)).child(rule()).child(
            row()
                .w_full()
                .grow(1.)
                .min_h(0.)
                .center()
                .child(state_word(state, ink, room, z)),
        )
    } else if z < MIN_KNOB_ZOOM {
        small_face(s, n, z, inner, light, (state, ink), note)
    } else if n.kind == Kind::Plugin {
        plugin_face(n, c, light, (state, ink), note)
    } else {
        io_face(s, n, z, inner, light, (state, ink))
    };
    mark(body.child(face.key("face").w_full().h_full().a11y_hidden()))
}
/// A card of the overview: name, state and, in the foot, a plug-in's commands or
/// the levels of an input or output.
fn small_face(
    s: &State,
    n: &Node,
    z: f32,
    inner: f32,
    light: Color,
    (state, ink): (&'static str, Color),
    note: Option<&'static str>,
) -> El {
    let pad = (12. * z).max(5.);
    let room = state_room(z, inner);
    let (what, gap) = (kind(n), 8.);
    // What it is comes before its state, where there is room for both on every
    // card of this width.
    let most = if n.kind == Kind::Plugin {
        what
    } else {
        "output"
    };
    let taken = small_length(most, z) + gap + length(state, z) + length("[  ]", z);
    let both = taken <= room;
    let note = note.filter(|note| taken + gap + small_length(note, z) <= room);
    let clear = jack_radius(z) + 3.;
    let foot = match n.kind {
        Kind::Plugin => None,
        // Its channels fit under the name of the smallest card.
        Kind::Midi => Some(mono("all ch").font(type_at(z))),
        _ => Some(channels(s, n, inner - pad - clear, z, small(z).line_px())),
    };
    let (left, right) = if n.kind == Kind::Output {
        (clear, pad)
    } else {
        (pad, clear)
    };
    col()
        .child(head(n, z, light, 0.))
        .child(rule())
        .child(
            row()
                .w_full()
                .grow(1.)
                .min_h(0.)
                .px(pad)
                .gap(gap)
                .center_y()
                .children(both.then(|| tiny(what.to_lowercase()).font(small(z))))
                .child(state_word(state, ink, room, z))
                .children(note.map(|note| tiny(note).font(small(z)))),
        )
        .child(rule())
        .child(bar(foot_height(z)).pl(left).pr(right).children(foot))
}
/// A plug-in's card around its knobs and commands, which lie over it.
fn plugin_face(
    n: &Node,
    c: Camera,
    light: Color,
    (state, ink): (&'static str, Color),
    note: Option<&'static str>,
) -> El {
    let z = c.zoom;
    let port_name = |name: &str| tiny(name).font(small(z));
    // The head already says on and bypass. Anything else needs a word.
    let known = matches!(state, "active" | "bypass");
    let room = (PLUGIN_WIDTH - 2. * KNOBS) * z - length(state, z) - length("[  ]", z) - 8.;
    let note = note.filter(|note| small_length(note, z) <= room);
    let commands = SIDE * z + Signs::new(n, c).width() - 1. + LIGHT_GAP * z;
    col()
        .child(head(n, z, light, commands - 1.))
        .child(rule())
        .children((!known).then(|| {
            row()
                .h(KNOBS * z - 1.)
                .px(KNOBS * z - 1.)
                .center_y()
                .gap(8.)
                .child(state_word(state, ink, f32::MAX, z))
                .children(note.map(|note| tiny(note).font(small(z))))
        }))
        .child(spacer())
        .child(rule())
        .child(
            bar(foot_height(z))
                .px(foot_pad(z) - 1.)
                .justify_between()
                .child(port_name("in"))
                .child(port_name("out")),
        )
}
/// The card of an input, an output or a MIDI port, as the old application had it:
/// what it is connected to, its state and its channels, each under its name, and
/// all of it on one left edge. The bars of the channels are new. They take the
/// air of the old card, which is shared out evenly among what is left.
fn io_face(
    s: &State,
    n: &Node,
    z: f32,
    inner: f32,
    light: Color,
    (state, ink): (&'static str, Color),
) -> El {
    // One line of a name or of a bar's number, as low as its letters allow.
    let line = 1.1 * (10. * z).max(10.);
    let size = (12. * z).max(11.);
    let pad = SIDE * z - 1.;
    let room = inner - 2. * pad;
    let gap = (8. * (z - MIN_KNOB_ZOOM)).clamp(0., 2. * z);
    let pair = |name: &str, value: El| {
        col()
            .w_full()
            .min_w(0.)
            .shrink_by(0.)
            .gap(gap)
            .child(tiny(name).font(small(z).lh(line)))
            .child(value.truncate())
    };
    let (title, side) = match n.kind {
        Kind::Output => ("destination", "input"),
        _ => ("source", "output"),
    };
    let device = device(s, n).unwrap_or_else(|| "no device chosen".into());
    let device = label(device).font(sans(size, 500.));
    let state = label(format!("[ {state} ]"))
        .font(sans(size, 500.))
        .color(ink);

    let bound = match n.kind {
        Kind::Midi => format!("midi · {}", binding(n)),
        _ => binding(n).replace(" · ", " · ch "),
    };
    let bound = if bound.chars().count() as f32 * 0.6 * size > room {
        binding(n)
    } else {
        bound
    };
    // Its first word is what one looks for, and the channels are the detail.
    let first = bound.find(' ').unwrap_or(bound.len());
    let tall = 1.2 * size;
    let bound = rich(bound, vec![Span::new(0, first).color(INK)])
        .font(monospace(size, 400.).lh(tall))
        .color(MUTED);
    // The jack is level with this line, as with the foot of any other card.
    let below = foot_height(z) / 2. - tall / 2. - 1.;

    let two = 2. * line;
    let bars = match n.kind {
        Kind::Midi => col(),
        _ => channels(s, n, room, z, line),
    };
    col().child(head(n, z, light, 0.)).child(rule()).child(
        col()
            .w_full()
            .grow(1.)
            .min_h(0.)
            .px(pad)
            .pb(below)
            .child(spacer())
            .child(pair(title, device))
            .child(spacer())
            .child(pair("status", state))
            .child(spacer())
            // As high as two, so that the lines above are level on every card.
            .child(bars.min_h(two).shrink_by(0.))
            .child(spacer())
            .child(rule())
            .child(spacer())
            .child(pair(side, bound)),
    )
}
fn jack(s: &State, n: &Node, c: Camera, out: bool) -> El {
    let (x, y) = port(n, c, out);
    let id = n.id.clone();
    let drag = n.id.clone();
    let active = s.editor.patching.as_ref() == Some(&n.id) || !out && s.editor.patching.is_some();
    let connected = s.editor.graph.connections.iter().any(|wire| {
        if out {
            wire.source == n.id
        } else {
            wire.target == n.id
        }
    });
    // What a press does. That is something else while a cable is in hand, and then the two
    // jacks of a card do the same. Each has its own words, as in a list they are neighbours.
    let does = match s.editor.patching.as_deref() {
        None if out => "Start cable from",
        None => "Open routing for",
        Some(from) if from == n.id && out => "Cancel cable from",
        Some(from) if from == n.id => "Cancel connection",
        Some(_) if out => "Connect cable to",
        Some(_) => "Connect to",
    };
    let name = format!("{does} {}", n.name);
    let key = format!("{}-{}", if out { "source" } else { "target" }, id);
    let color = if active {
        ORANGE
    } else if connected {
        INK
    } else {
        MUTED
    };
    let r = jack_radius(c.zoom);
    // Even sizes keep the dark centre in the middle at every zoom.
    let even = |size: f32| (size * c.zoom / 2.).round() * 2.;
    let (outer, inner) = (even(12.).clamp(8., 18.), even(4.).clamp(4., 6.));
    let jack = el()
        .key(key)
        .focusable(true)
        .role("button")
        .label(name)
        .size(r * 2., r * 2.)
        .absolute(x - r, y - r)
        .center()
        .focus_return("fit")
        .hover_group()
        .on_press(move |s: &mut State| {
            if out || s.editor.patching.is_some() {
                s.wire(&id);
            } else {
                s.select(&id, false);
                s.panel(Panel::Routing);
            }
        })
        .child(
            el().size(outer, outer)
                .center()
                .fill(color)
                .group_fill(ORANGE)
                .a11y_hidden()
                .child(el().size(inner, inner).fill(SURFACE)),
        );
    if !out {
        return jack;
    }
    jack.on_drag(move |s: &mut State, d: &mut Drag, tx| match d.phase {
        Phase::Down => {
            // The cable ends under the pointer, wherever on the jack that is.
            d.data_xy = [x - r + d.x, y - r + d.y];
            d.data = 0.;
        }
        Phase::Move if d.data != 0. || slid(d) => {
            d.data = 1.;
            s.editor.patching = Some(drag.clone());
            s.editor.cursor = Some((d.data_xy[0] + d.dx, d.data_xy[1] + d.dy));
        }
        Phase::Up if d.data != 0. => {
            s.editor.patching = None;
            s.editor.cursor = None;
            if d.cancelled() {
                return;
            }
            let (from, at) = (drag.clone(), [d.data_xy[0] + d.dx, d.data_xy[1] + d.dy]);
            let ([x, y], pick) = (d.window_point(), Pick::new().interactive(true));
            tx.element_at_with(x, y, pick, move |s: &mut State, hit, _| {
                let target = hit.filter(on_board).and_then(|_| dropped_on(s, &from, at));
                if let Some(target) = target {
                    s.connect(&from, &target);
                } else {
                    s.notice("Drop the cable on a plug-in or output.");
                }
            });
        }
        _ => {}
    })
}
/// Whether this belongs to the patch. A panel, a message, the dock and the overview hide
/// the cards behind them, and nobody lets go of a cable there to connect one of those.
fn on_board(hit: &Picked) -> bool {
    const OVER: [&str; 3] = ["board-notes", "zoom-controls", "map"];
    let mut parts = hit.path().split('/');
    parts.any(|part| part == "board") && !parts.any(|part| OVER.contains(&part))
}
/// The card that a cable from this one ends at, when it is let go at this point of the board.
fn dropped_on(s: &State, from: &str, [x, y]: [f32; 2]) -> Option<String> {
    let c = s.editor.resolved();
    let mut nodes = s.editor.graph.nodes.iter().rev();
    let target = nodes.find(|node| {
        let [left, top, w, h] = place(node, c);
        node.id != from
            && matches!(node.kind, Kind::Output | Kind::Plugin)
            && x > left - 20.
            && x < left + w
            && y > top - 6.
            && y < top + h + 6.
    });
    target.map(|n| n.id.clone())
}

/// How far the dock, the overview and the messages stay from the board's edges,
/// and how far on a board that would be too narrow for the dock like that.
const MARGIN: f32 = 16.;
const LEAST_MARGIN: f32 = 8.;
/// What a character of `LABEL` takes. The plans below go by it.
const COLUMN: f32 = 7.04;
/// The overview's drawing, and the room it needs beside the dock.
const MAP: [f32; 2] = [178., 92.];
const MAP_HEAD: f32 = 23.;
fn map_fits(w: f32, h: f32) -> bool {
    w >= 525. && h > 258.
}
/// Where the overview lies on the board, if it is there.
fn overview(s: &State, w: f32, h: f32) -> Option<[f32; 4]> {
    let (width, height) = (MAP[0] + 2., MAP[1] + MAP_HEAD + 3.);
    let shown = s.minimap && map_fits(w, h);
    shown.then_some([w - MARGIN - width, h - MARGIN - height, width, height])
}
/// What a dock button reads. `[ + ]` is `[+]` on the narrowest board.
fn dock_text(word: &str, tight: bool) -> String {
    if tight {
        format!("[{word}]")
    } else {
        format!("[ {word} ]")
    }
}
/// The space at each side of that.
fn dock_pad(tight: bool) -> f32 {
    if tight {
        3.
    } else {
        // The old cells were 48 and 64 wide, and these are 49 and 63.
        7.
    }
}
fn dock_sign(word: &str, tight: bool, ink: Color) -> El {
    mono(dock_text(word, tight))
        .color(ink)
        .group_color(if ink == MUTED { INK } else { ink })
        .a11y_hidden()
}
/// Commands that share one frame, with a hairline between them.
fn pod(commands: Vec<El>, tight: bool) -> El {
    let line = || el().w(1.).h_full().fill(border_color(LINE)).a11y_hidden();
    let mut pod = row()
        .h(28.)
        .fill(BG)
        .border(1., border_color(LINE))
        .padding(1.);
    for (i, command) in commands.into_iter().enumerate() {
        pod = pod.children((i > 0).then(line)).child(
            command
                .h_full()
                .px(dock_pad(tight))
                .border(0., Color::TRANSPARENT)
                .hover_border(Color::TRANSPARENT),
        );
    }
    pod
}
/// The shape of the dock on a board.
#[derive(Clone, Copy)]
struct Dock {
    margin: f32,
    /// The narrowest boards, where the signs have no air.
    tight: bool,
    /// All of it in one row. Otherwise the zoom has a row of its own.
    one: bool,
    /// The background's menu and Ctrl+Shift+L arrange the nodes as well, so
    /// this button is the first to go.
    arrange: bool,
    /// Without room for the overview its button would seem to do nothing.
    map: bool,
}
impl Dock {
    const ROW: f32 = 28.;
    const ROWS: f32 = 6.;
    /// The best shape that fits whole. On a board without room for any there is
    /// no dock: zoom is on the keys and the wheel, fit and arrange are also in
    /// the background's menu, and effects are in the library.
    fn new(s: &State, w: f32, h: f32) -> Option<Self> {
        let shape = |margin, tight, one, arrange| Self {
            margin,
            tight,
            one,
            arrange,
            map: map_fits(w, h),
        };
        let shapes = [
            shape(MARGIN, false, true, true),
            shape(MARGIN, false, false, true),
            shape(LEAST_MARGIN, false, false, true),
            shape(LEAST_MARGIN, true, false, true),
            shape(LEAST_MARGIN, true, false, false),
        ];
        let end = overview(s, w, h).map(|[x, ..]| x - 8.);
        shapes.into_iter().find(|dock| {
            let end = end.unwrap_or(w - dock.margin);
            dock.margin + dock.width() <= end
        })
    }
    fn view(&self) -> &'static [&'static str] {
        if self.map {
            &["fit", "map"]
        } else {
            &["fit"]
        }
    }
    fn edit(&self) -> &'static [&'static str] {
        if self.arrange {
            &["arrange", "add"]
        } else {
            &["add"]
        }
    }
    fn gap(&self) -> f32 {
        if self.tight {
            4.
        } else {
            8.
        }
    }
    /// What `dock` takes, at the zoom with the longest name.
    fn width(&self) -> f32 {
        let button = |word: &&str| {
            let sign = dock_text(word, self.tight);
            sign.len() as f32 * COLUMN + 2. * dock_pad(self.tight)
        };
        // The frame, and the lines between the buttons.
        let pod = |words: &[&str]| words.iter().map(button).sum::<f32>() + words.len() as f32 + 3.;
        let zoom = pod(&["-", "200%", "+"]);
        let rest = pod(self.view()) + self.gap() + pod(self.edit());
        if self.one {
            zoom + 8. + rest
        } else {
            zoom.max(rest)
        }
    }
    fn height(&self) -> f32 {
        if self.one {
            Self::ROW
        } else {
            2. * Self::ROW + Self::ROWS
        }
    }
}
/// The lines that `text` takes in so many columns, as Rune breaks them.
pub(super) fn lines(text: &str, columns: usize) -> usize {
    let (mut lines, mut used) = (1, 0);
    for word in text.split(' ').map(|word| word.chars().count()) {
        if used > 0 && used + 1 + word > columns {
            lines += 1;
            used = word;
        } else {
            used += word + usize::from(used > 0);
        }
    }
    lines
}
const NO_ROUTE: &str = "Open routing and connect an input to an output";
/// What lies at the board's top left: the commands for an edit that is not
/// live, and below them what to do next.
struct Notes {
    margin: f32,
    /// The width that they can take.
    room: f32,
    hint: Option<&'static str>,
    commands: bool,
}
impl Notes {
    const GAP: f32 = 6.;
    const HINT_LINE: f32 = 15.;
    const COMMANDS: [&'static str; 2] = ["retry route", "restore live"];
    const SHORT: [&'static str; 2] = ["retry", "restore"];
    fn new(s: &State, dock: Option<Dock>, w: f32) -> Self {
        let margin = dock.map_or(LEAST_MARGIN, |dock| dock.margin);
        let room = w - 2. * margin;
        // Like the dock, nothing here is ever cut. A panel that closes gives
        // the board its width back.
        let hint = if s.editor.patching.is_some() {
            Some("Choose a destination · Esc to cancel")
        } else if !s.editor.has_path() {
            Some(NO_ROUTE)
        } else {
            None
        };
        let least = Self::command(Self::SHORT[1]);
        Self {
            margin,
            room,
            hint: hint.filter(|_| dock.is_some()),
            commands: s.session.changed && s.running() && !s.busy() && room >= least,
        }
    }
    /// The space at each side of a hint, and after its light. On the narrowest
    /// board with a dock, the longest word just fits.
    fn hint_pads(&self) -> (f32, f32) {
        if self.margin < MARGIN {
            (8., 5.)
        } else {
            (10., 8.)
        }
    }
    fn hint_room(&self) -> f32 {
        let (pad, gap) = self.hint_pads();
        // The frame's own two points and the light.
        self.room - 2. * pad - gap - 8.
    }
    fn command(word: &str) -> f32 {
        (word.len() + 4) as f32 * COLUMN + 20.
    }
    fn words(&self) -> [&'static str; 2] {
        if self.room < Self::command(Self::COMMANDS[1]) {
            Self::SHORT
        } else {
            Self::COMMANDS
        }
    }
    /// The height that a fitted patch leaves free for them. A cable in hand
    /// also has a hint, but a patch that moved then would leave the pointer.
    fn cover(&self, routed: bool) -> f32 {
        let mut height = 0.;
        if self.commands {
            let [a, b] = self.words().map(Self::command);
            let one = a + Self::GAP + b <= self.room;
            height += if one { 28. } else { 56. + Self::GAP };
        }
        if !routed && self.margin + self.room > 0. {
            let columns = (self.hint_room() / COLUMN).max(1.) as usize;
            let lines = lines(NO_ROUTE, columns) as f32;
            height += if height > 0. { Self::GAP } else { 0. };
            height += lines * Self::HINT_LINE + 14.;
        }
        FIT_END.max(MARGIN + height + 14.)
    }
}
/// What a fitted patch leaves free, with room for half a jack beside it. A jack
/// hardly sticks out above or below a card, so less will do there.
fn cover(s: &State, w: f32, h: f32) -> Cover {
    const JACK: f32 = 18.;
    let dock = Dock::new(s, w, h);
    let height = dock.map_or(0., |dock| dock.height());
    // Without a dock there is no hint either.
    let routed = s.editor.has_path() || dock.is_none();
    Cover {
        head: Notes::new(s, dock, w).cover(routed),
        foot: MARGIN + height + 14.,
        corner: overview(s, w, h).map(|[x, y, ..]| (x - JACK, y - 8.)),
    }
}
/// Any command here can change the zoom, the board's width or what else is on
/// it, and with that the shape of the dock. The groups have keys, so that the
/// keyboard stays on the button it pressed in any of them.
fn dock(s: &State, shape: Dock, c: Camera, h: f32) -> El {
    let tight = shape.tight;
    let button = |key: &str, name: &str, word: &str, action: fn(&mut State)| {
        control(key, name, action)
            // The same words as its name, as in `tool`.
            .help(name.to_lowercase())
            .description("")
            .child(dock_sign(word, tight, MUTED))
    };
    let percent = format!("{:.0}%", 100. * c.zoom);
    let zoom = pod(
        vec![
            button("zoom-out", "Zoom out", "-", |s| s.editor.zoom(1. / 1.18)),
            button(
                "reset-zoom",
                &format!("{percent}, reset zoom to 100%"),
                &percent,
                |s| s.command(crate::shortcuts::Command::ResetZoom),
            )
            .data(steady::Measures),
            button("zoom-in", "Zoom in", "+", |s| s.editor.zoom(1.18)),
        ],
        tight,
    );
    let mut view = vec![button("fit", "Fit patch in window", "fit", |s| {
        s.editor.fit()
    })];
    if shape.map {
        let ink = if s.minimap { ORANGE } else { MUTED };
        view.push(
            control("toggle-map", "Map, the minimap", |s| {
                s.appearance(s.contrast, !s.minimap)
            })
            .checked(s.minimap)
            .child(dock_sign("map", tight, ink))
            // On is also a line under the word.
            .children(s.minimap.then(|| {
                el().absolute(dock_pad(tight), 21.)
                    .size(7. * COLUMN, 2.)
                    .fill(ORANGE)
                    .a11y_hidden()
            }))
            .help("show or hide the minimap")
            .description("Show or hide the minimap")
            .focus_return("fit"),
        );
    }
    let mut edit = vec![];
    if shape.arrange {
        edit.push(
            button("arrange", "Arrange nodes", "arrange", State::arrange).focus_return("fit"),
        );
    }
    edit.push(
        control("add-effect", "Add plug-in from the library", |s| {
            s.inspector = false;
            s.panel(Panel::Library);
        })
        .help("add plugin from the library")
        .description("")
        .child(dock_sign("add", tight, MUTED)),
    );
    let zoom = zoom.key("dock-zoom");
    let rest = row()
        .key("dock-commands")
        .gap(shape.gap())
        .child(pod(view, tight))
        .child(pod(edit, tight));
    let dock = if shape.one {
        row().gap(8.).child(zoom).child(rest)
    } else {
        col().gap(Dock::ROWS).items_start().child(rest).child(zoom)
    };
    dock.key("zoom-controls")
        // On a board that has become too narrow for it, `patch` has something
        // else with that key.
        .focus_return("fit")
        .absolute(shape.margin, h - MARGIN - shape.height())
}
fn map(s: &State, [x, y, width, height]: [f32; 4], w: f32, h: f32, c: Camera) -> El {
    // `resolve` leaves the margins of the board, which the overview trims.
    let trim = (FIT_SIDE - 14., FIT_END - 10.);
    let (across, down) = (MAP[0] + 2. * trim.0, MAP[1] + 2. * trim.1);
    let small = Camera::around(&s.editor.graph, c.zoom, across, down);
    let place = |x: f32, y: f32| {
        let (x, y) = small.project(x, y);
        [x - trim.0, y - trim.1]
    };
    // Lines stay sharp on whole points, and inside the drawing.
    let frame = |shape: Shape, [x, y]: [f32; 2], [w, h]: [f32; 2], ink: Color| {
        let inside = |v: f32, end: f32| v.round().clamp(0., end - 1.) + 0.5;
        let (l, r) = (inside(x, MAP[0]), inside(x + w, MAP[0]));
        let (t, b) = (inside(y, MAP[1]), inside(y + h, MAP[1]));
        let corners = vec![[l, t], [r, t], [r, b], [l, b]];
        shape.stroke_with(corners, true, 1., LineCap::Square, ink)
    };
    let mut shape = Shape::new();
    for n in &s.editor.graph.nodes {
        let [left, top, right, bottom] = n.rect(c.zoom);
        let at = place(left, top);
        let size = [right - left, bottom - top].map(|size| size * small.zoom);
        shape = if s.editor.selected.contains(&n.id) {
            shape.rect([at[0], at[1], size[0], size[1]], ORANGE)
        } else {
            frame(shape, at, size, MUTED)
        };
    }
    let view = [w / c.zoom * small.zoom, h / c.zoom * small.zoom];
    shape = frame(shape, place(-c.x / c.zoom, -c.y / c.zoom), view, ORANGE);
    control("map", "Viewport scope, the minimap. Fit the patch", |s| {
        s.editor.fit()
    })
    .focus_return("fit")
    // The word beside the light.
    .description("Active")
    .absolute(x, y)
    .px(0.)
    .padding(1.)
    .size(width, height)
    .clip_soft(0.)
    .fill(BG)
    .child(
        col()
            .w_full()
            .h_full()
            .a11y_hidden()
            .child(
                row()
                    .w_full()
                    .h(MAP_HEAD)
                    .px(10.)
                    .center_y()
                    .gap(6.)
                    .child(tiny("viewport scope").color(MUTED))
                    .child(spacer())
                    .child(led(4., ORANGE))
                    .child(tiny("active")),
            )
            .child(rule())
            .child(canvas(shape.view_box(MAP[0], MAP[1])).size(MAP[0], MAP[1])),
    )
}

/// Where the target of a control that is being learned is on the board: its card,
/// and the knob or the command on that, if the card shows it.
fn learned(s: &State, c: Camera) -> Option<[[f32; 4]; 2]> {
    let target = s.midi.learn.target().filter(|_| s.learning())?;
    let n = s.editor.graph.node(target.node_id())?;
    let (z, card) = (c.zoom, place(n, c));
    let part = match target {
        Target::Param { id, .. } if z >= MIN_KNOB_ZOOM => knobs::place(s, n, *id, z)
            .map(|[x, y, w, h]| [x + KNOBS * z, y + head_height(z) + KNOBS * z, w, h]),
        Target::Action { action, .. } if z >= LEAST_CARD => {
            let (signs, at) = (Signs::new(n, c), usize::from(*action == Action::Mute));
            let [x, y] = signs.begins(at);
            Some([x, y, signs.widths[at], sign_height(z)])
        }
        _ => None,
    };
    let part = part.map(|[x, y, w, h]| [card[0] + x, card[1] + y, w, h]);
    Some([card, part.unwrap_or(card)])
}

pub(super) fn patch(s: &State, w: f32, h: f32) -> El {
    s.editor.viewport.set((w, h));
    s.editor.cover.set(cover(s, w, h));
    let mut c = s.editor.resolved();
    if let Some(places) = learned(s, c) {
        // Only what is drawn moves out from under the bar.
        let [x, y] = midi::bar::sight(s, w, h, &places);
        (c.x, c.y) = (c.x + x, c.y + y);
    }
    let shape = Dock::new(s, w, h);
    let surface = grill(el().key("blank"))
        .label("Clear selection. Drag to pan the patch.")
        .size(w, h)
        .absolute(0., 0.)
        .on_press(State::deselect)
        .on_drag(|s: &mut State, d: &mut Drag, _| match d.phase {
            Phase::Down => {
                let c = s.editor.resolved();
                d.data_xy = [c.x, c.y];
                d.data = 0.;
            }
            Phase::Move if d.data != 0. || slid(d) => {
                d.data = 1.;
                let c = s.editor.resolved();
                s.editor.camera = Camera {
                    zoom: c.zoom,
                    x: d.data_xy[0] + d.dx,
                    y: d.data_xy[1] + d.dy,
                };
            }
            Phase::Up if d.cancelled() => {
                s.editor.camera.x = d.data_xy[0];
                s.editor.camera.y = d.data_xy[1];
            }
            _ => {}
        });
    let floor = menu::background(surface, s);
    // The keyboard goes to "fit" when what it was on has gone, as Delete does
    // nothing there. Where there is no dock, the floor takes its place.
    let floor = if shape.is_some() {
        floor
    } else {
        // Without an area it could not take the keyboard, and a card would.
        let [w, h] = [w.max(1.), h.max(1.)];
        el().key("fit")
            .size(w, h)
            .absolute(0., 0.)
            .focus_return("fit")
            .child(ring_inside(floor.size(w, h).focusable(true)))
    };
    let sounding = sounding(s);
    let (lines, handles) = wires(s, w, h, c, &sounding);
    let mut board = el()
        .key("board")
        .on_layout_tx(|s: &mut State, _, tx: &mut Tx| {
            if !s.editor.board_resized() {
                tx.live_only();
            }
        })
        .on_any_press(|s: &mut State, _, p, tx| {
            let stray = if p.touch() { 40. } else { 8. };
            let at = [p.window_x, p.window_y];
            s.editor
                .presses
                .down(tx.clock(), tx.double_click_interval(), at, stray);
        })
        .size(w, h)
        .clip_soft(0.)
        .fill(CANVAS)
        .role("main")
        .label("Audio patch. Use the routing list to edit without dragging.")
        .on_payload_drop_as(|s: &mut State, plugin: &crate::library::Plugin, at, _| {
            s.drop_effect(plugin, Some((at.x, at.y)), None);
        })
        .on_wheel(|s: &mut State, ev, _| {
            let mut c = s.editor.resolved();
            if ev.precise && !ev.mods.ctrl {
                c.x += ev.dx;
                c.y += ev.dy;
            } else {
                c.scale_at(ev.x, ev.y, (ev.dy * 0.003).clamp(-0.4, 0.4).exp());
            }
            s.editor.camera = c;
            true
        })
        .on_magnify(|s: &mut State, ev, _| {
            s.editor.zoom(1. + ev.delta);
            true
        })
        .child(floor)
        .child(lines)
        .children(handles);
    for n in &s.editor.graph.nodes {
        let (z, [x, y, across, down]) = (c.zoom, place(n, c));
        if x > w + 20. || y > h + 20. || x + across < -20. || y + down < -20. {
            board = board.child(away(s, n, c, &sounding));
            continue;
        }
        let mut parts = vec![menu::node(node(s, n, c, &sounding), s, n)];
        if n.kind == Kind::Plugin && z >= LEAST_CARD {
            let [left, top] = Signs::new(n, c).at;
            parts.push(commands(s, n, c).absolute(x + left, y + top));
        }
        if n.kind == Kind::Plugin && z >= MIN_KNOB_ZOOM {
            let top = y + head_height(z) + KNOBS * z;
            parts.push(knobs::grid(s, n, z).absolute(x + KNOBS * z, top));
            parts.push(foot_commands(s, n, c));
        }
        if z >= LEAST_CARD {
            if matches!(n.kind, Kind::Plugin | Kind::Output) {
                parts.push(jack(s, n, c, false));
            }
            if n.kind != Kind::Output {
                parts.push(jack(s, n, c, true));
            }
        }
        // Another patch can have another effect with the same number. What lies over a card
        // is beside it here, and not in it, so all of these say it.
        let one = (s.editor.patch, &n.path);
        let parts = parts
            .into_iter()
            .map(|part| part.data(steady::For::the(one)));
        board = board.children(parts.map(|part| brought_in(part, &n.id)));
    }
    board = board.children(cable_in_hand(s, w, h, c));
    let target = learned(s, c).zip(s.midi.learn.target());
    board = board.children(target.map(|([_, [x, y, w, h]], target)| {
        let place = el().key("learn-target").absolute(x, y).size(w, h);
        midi::bar::marked(s, place, target).a11y_hidden()
    }));
    // What lies over the board takes the presses on it, and can go with the first
    // of a double one.
    let covered = s.dialog != Dialog::None || s.menu.is_some() || s.session.replacing;
    board = board.children(covered.then(|| {
        el().key("covered")
            .size(0., 0.)
            .absolute(0., 0.)
            .a11y_hidden()
            .on_unmount(|s: &mut State, tx| s.editor.presses.uncovered(tx.clock()))
    }));
    if let Some(at) = overview(s, w, h) {
        board = board.child(map(s, at, w, h, c));
    }
    let said = Notes::new(s, shape, w);
    let mut notes = col()
        .key("board-notes")
        .absolute(said.margin, MARGIN)
        .max_w(said.room)
        .gap(Notes::GAP);
    // First, so that a hint does not push them away from the pointer.
    if said.commands {
        let [retry, restore] = said.words();
        notes = notes.child(
            row()
                .key("route-commands")
                .data(steady::For::the(s.editor.patch))
                .max_w(said.room)
                .flex_wrap()
                .gap(Notes::GAP)
                .child(command("retry", "Retry route", retry, State::update_live).fill(BG))
                .child(
                    command("revert", "Restore live", restore, |s| {
                        if let Some(g) = s.session.committed.clone() {
                            s.editor.commit(g, true);
                            s.session.changed = false;
                            s.session.deferred_edit = false;
                            s.sync_graph();
                            s.notice("Restored the live route.");
                        }
                    })
                    .fill(BG),
                ),
        );
    }
    if let Some(hint) = said.hint {
        let (pad, gap) = said.hint_pads();
        notes = notes.child(
            row()
                .key("board-hint")
                .px(pad)
                .py(6.)
                .gap(gap)
                .center_y()
                .fill(BG)
                .border(1., border_color(LINE))
                .child(led(6., ORANGE))
                .child(
                    mono(hint)
                        .text_case(TextCase::Lowercase)
                        .max_w(said.hint_room())
                        .wrap()
                        .color(ORANGE),
                ),
        );
    }
    let dock = shape.map(|shape| dock(s, shape, c, h));
    board.child(notes).children(dock)
}

#[cfg(test)]
mod tests {
    use super::*;
    // The box whose middle is the middle of every card.
    use crate::graph::{NODE_HEIGHT as NH, NODE_WIDTH as NW};
    use rune::{
        App, AppSpec, ElementInfo, Env, Key, KeyEvent, Mods, PhysicalInput, Runtime, TouchPhase,
    };
    use std::slice::from_ref;

    /// Room for the whole default patch at every zoom below.
    const VIEW: (f32, f32) = (1400., 900.);

    fn stage(s: &State, cx: &mut Cx<State>) -> El {
        cx.press_on_return();
        let (w, h) = cx.window_size();
        patch(s, w, h)
    }
    fn open(view: (f32, f32), z: f32, scene: impl Fn(&mut State) + 'static) -> Runtime<State> {
        let app = App::new(AppSpec {
            on_key: Some(State::key_down),
            ..AppSpec::new("PatchTray board tests", view, State::default, stage)
        })
        .init(move || {
            let mut s = State::default();
            scene(&mut s);
            s.editor.camera = Camera {
                zoom: z,
                x: 40.,
                y: 40.,
            };
            s
        });
        let mut rt = app
            .on_key_capture(State::key_first)
            .headless_runtime(view, Env::new(true, 1.));
        rt.frame(0.);
        rt
    }
    /// "Mic 1", "Compressor" and "Main Output" at a fixed zoom, without audio.
    fn driver(z: f32) -> Runtime<State> {
        open(VIEW, z, |s| {
            let mut graph = s.editor.graph.clone();
            graph
                .insert_plugin("C:/Fx/Compressor.vst3", "Compressor", None)
                .unwrap();
            s.editor.load(graph);
        })
    }
    /// The same patch with an effect that has loaded three pages of controls.
    fn loaded(z: f32) -> Runtime<State> {
        open(VIEW, z, |s| {
            crate::pages::fixture::open(s, 18);
            s.dismiss();
            s.editor.clear_selection();
            s.inspector = false;
        })
    }
    fn effect(rt: &Runtime<State>) -> String {
        effect_of(&rt.state)
    }
    fn effect_of(s: &State) -> String {
        let mut nodes = s.editor.graph.nodes.iter();
        nodes.find(|n| n.kind == Kind::Plugin).unwrap().id.clone()
    }
    fn rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
        by_key(rt, key).unwrap_or_else(|| panic!("no {key}")).rect
    }
    fn overlap([ax, ay, aw, ah]: [f32; 4], [bx, by, bw, bh]: [f32; 4]) -> bool {
        ax + aw > bx + 0.6 && bx + bw > ax + 0.6 && ay + ah > by + 0.6 && by + bh > ay + 0.6
    }
    fn press(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
        click(rt, x, y);
    }
    fn by_key(rt: &Runtime<State>, key: &str) -> Option<ElementInfo> {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
    }
    fn card(rt: &Runtime<State>, n: &Node) -> ElementInfo {
        by_key(rt, &format!("node-{}", n.id)).expect("a card")
    }
    fn name(rt: &Runtime<State>, n: &Node) -> Option<ElementInfo> {
        let card = card(rt, n);
        rt.elements().into_iter().find(|e| {
            e.path.starts_with(&card.path)
                && e.text.as_deref() == Some(n.name.to_lowercase().as_str())
        })
    }
    fn click(rt: &mut Runtime<State>, x: f32, y: f32) {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
    }
    /// The name's gap to the left and right edge of its card.
    fn gaps(card: &ElementInfo, name: &ElementInfo) -> (f32, f32) {
        let ([x, _, w, _], [left, _, width, _]) = (card.rect, name.rect);
        (left - x, x + w - left - width)
    }
    /// Checks that each jack the card should have is there, at full size, and
    /// that its hit target does not reach the name.
    fn check_jacks(rt: &Runtime<State>, n: &Node, name: &ElementInfo, z: f32) {
        let [left, _, width, _] = name.rect;
        for (side, wanted) in [
            ("target", n.kind != Kind::Input),
            ("source", n.kind != Kind::Output),
        ] {
            let jack = by_key(rt, &format!("{side}-{}", n.id));
            assert_eq!(jack.is_some(), wanted && z >= LEAST_CARD, "{side} at {z}");
            let Some([x, _, w, h]) = jack.map(|e| e.rect) else {
                continue;
            };
            assert!((w - 24.).abs() < 1.1 && (h - 24.).abs() < 1.1, "{w}x{h}");
            assert!(
                x + w <= left + 0.6 || x >= left + width - 0.6,
                "the {side} jack covers {} at {z}",
                n.name
            );
        }
    }

    #[test]
    fn tiny_cards_have_a_name_and_a_state_clear_of_edges_and_jacks() {
        for z in [
            0.17, 0.2, 0.269, LEAST_HEAD, 0.3, 0.354, LEAST_CARD, 0.36, 0.379,
        ] {
            let rt = driver(z);
            for n in &rt.state.editor.graph.nodes {
                let card = card(&rt, n);
                let name = name(&rt, n).unwrap_or_else(|| panic!("no {} at {z}", n.name));
                let (left, right) = gaps(&card, &name);
                assert!(left.min(right) >= 4., "{} at {z}: {left}, {right}", n.name);
                let ([_, y, _, h], [_, top, _, height]) = (card.rect, name.rect);
                assert!(top >= y && top + height <= y + h, "{z}");
                // In the middle of the card, or in its head like on a larger one.
                let says = words(&rt, &n.id).iter().any(|w| w.contains("idle"));
                assert_eq!(says, z >= LEAST_HEAD, "{} at {z}", n.name);
                if z < LEAST_HEAD {
                    assert!((left - right).abs() < 1.1, "{left}, {right} at {z}");
                    let [x, line, w, tall] = sign_on(&rt, &n.id).expect("a sign");
                    let middle = (top + line + tall) / 2.;
                    assert!((middle - y - h / 2.).abs() < 1.1, "{z}");
                    assert!(line >= top + height && w >= 5. && tall >= 5., "{z}");
                    let (left, right) = (x - card.rect[0], card.rect[0] + card.rect[2] - x - w);
                    assert!((left - right).abs() < 1.1, "{left}, {right} at {z}");
                } else {
                    assert!(top + height <= y + head_height(z), "{z}");
                }
                // The drawn line, with its ellipsis, fits the padded box.
                let drawn = name.text_size.expect("a drawn name")[0];
                assert!(name.truncate && drawn > 0. && drawn <= name.rect[2] + 0.6);
                check_jacks(&rt, n, &name, z);
            }
        }
        // A short name is whole and a long one is cut at both reported sizes.
        for z in [0.27, 0.36] {
            let rt = driver(z);
            let cut = |id: &str| {
                let n = rt.state.editor.graph.node(id).unwrap();
                name(&rt, n).unwrap().text_cut
            };
            assert!(!cut("device-input-1") && cut("device-output-1"), "{z}");
        }
    }

    #[test]
    fn larger_compact_cards_keep_their_name_above_the_state() {
        for z in [0.38, 0.5, 0.749] {
            let rt = driver(z);
            for n in &rt.state.editor.graph.nodes {
                let card = card(&rt, n);
                let name = name(&rt, n).expect("a name");
                let (left, right) = gaps(&card, &name);
                assert!(left >= 12. && right >= 5., "{left}, {right} at {z}");
                let [_, y, _, h] = name.rect;
                let state = rt.elements().into_iter().find(|e| {
                    e.path.starts_with(&card.path)
                        && e.text.as_ref().is_some_and(|t| t.contains("idle"))
                });
                let state = state.expect("a state");
                assert!(y + h <= state.rect[1] + 0.6 && !state.text_cut, "{z}");
                let jacks = ["target", "source"].map(|side| format!("{side}-{}", n.id));
                for jack in jacks.iter().filter_map(|key| by_key(&rt, key)) {
                    assert!(jack.rect[2] >= 23.9 && jack.rect[3] >= 23.9, "{z}");
                    assert!(!overlap(jack.rect, name.rect), "{} at {z}", n.name);
                    assert!(!overlap(jack.rect, state.rect), "{} at {z}", n.name);
                }
            }
        }
    }

    /// At the zooms that fit three nodes into a window 800 wide beside the
    /// inspector, and into one 1024 wide.
    #[test]
    fn a_card_in_use_shows_its_whole_state_and_channels() {
        for (z, whole) in [(0.6, "[ active ]"), (0.755, "stereo · ch 1+2")] {
            let mut rt = driver(z);
            rt.update(|s, _| s.session.running = true);
            rt.frame(0.016);
            let cut: Vec<_> = rt
                .elements()
                .into_iter()
                .filter_map(|e| (e.text.as_deref() == Some(whole)).then_some(e.text_cut))
                .collect();
            assert!(
                !cut.is_empty() && !cut.contains(&true),
                "{whole} at {z}: {cut:?}"
            );
        }
    }

    #[test]
    fn cards_stay_named_and_pressable_at_every_compact_size() {
        for z in [0.1, 0.27, 0.36] {
            let mut rt = driver(z);
            for n in rt.state.editor.graph.nodes.clone() {
                let card = card(&rt, &n);
                assert!(card.focusable && card.role == "button");
                assert!(card.label.is_some_and(|l| l.contains(&n.name)), "{z}");
                // Too narrow for a letter: no stray ellipsis.
                let name = name(&rt, &n);
                assert_eq!(name.is_some(), z > 0.1 || n.kind == Kind::Plugin);
                // The first letter belongs to the card, not to a jack.
                let named = name.is_some();
                let [x, y, w, h] = name.map_or(card.rect, |e| e.rect);
                let x = if named { x + 1. } else { x + w / 2. };
                click(&mut rt, x, y + h / 2.);
                assert_eq!(rt.state.editor.selected, [n.id], "{z}");
                assert!(rt.state.editor.patching.is_none());
            }
        }
        let mut rt = driver(0.36);
        let (x, y) = rt.find("source-device-input-1").expect("a jack");
        click(&mut rt, x, y);
        assert_eq!(
            rt.state.editor.patching.as_deref(),
            Some("device-input-1"),
            "the jack still starts a cable"
        );
    }

    #[test]
    fn a_short_level_cable_does_not_run_back_over_itself() {
        // Folded, it would fill the gaps between its own dashes.
        for end in 1..=80 {
            let line = curve((10., 50.), (10. + end as f32, 50.));
            let points = &line.subpaths[0].points;
            for pair in points.windows(2) {
                assert!(pair[0][0] <= pair[1][0] + 0.01, "{end} long: {points:?}");
            }
        }
        // Between cards of different heights it still leaves and arrives level.
        let line = curve((10., 50.), (12., 150.));
        let furthest = line.subpaths[0].points.iter().map(|p| p[0]);
        assert!(furthest.fold(0., f32::max) > 15.);
    }

    #[test]
    fn cable_ends_meet_the_jacks_at_every_zoom() {
        for z in [0.36, LEAST_CARD, 0.5, 0.749, MIN_KNOB_ZOOM, 0.9, 1., 1.2] {
            for rt in [driver(z), loaded(z)] {
                let (s, c) = (&rt.state, rt.state.editor.resolved());
                let graph = &s.editor.graph;
                assert_eq!(graph.connections.len(), 2);
                for link in &graph.connections {
                    let (a, b) = (
                        graph.node(&link.source).unwrap(),
                        graph.node(&link.target).unwrap(),
                    );
                    let line = curve(port(a, c, true), port(b, c, false));
                    let last = line.subpaths[0].points.len() - 1;
                    for (n, side, end) in [(a, "source", 0), (b, "target", last)] {
                        let [x, y] = line.subpaths[0].points[end];
                        let [left, top, w, h] = rect(&rt, &format!("{side}-{}", n.id));
                        let (jx, jy) = (left + w / 2., top + h / 2.);
                        assert!((jx - x).abs() < 1.1 && (jy - y).abs() < 1.1, "{side} {z}");
                        // On the card's edge, in its foot where it has one.
                        let [left, top, w, h] = card(&rt, n).rect;
                        let edge = if side == "source" { left + w } else { left };
                        assert!((x - edge).abs() < 1.1, "{side} {z}");
                        let foot = if z < LEAST_CARD { h } else { foot_height(z) };
                        let up = top + h - y;
                        assert!((up - foot / 2.).abs() < 1.1, "{side} {z}: {up}");
                    }
                }
            }
        }
    }

    #[test]
    fn commands_on_a_card_are_large_enough_and_apart() {
        for z in [LEAST_CARD, 0.5, 0.749, MIN_KNOB_ZOOM, 1., 1.2] {
            let mut rt = loaded(z);
            let id = effect(&rt);
            let card = rect(&rt, &format!("node-{id}"));
            let full = z >= MIN_KNOB_ZOOM;
            let keys = [
                "bypass", "mute", "gui", "remove", "back", "forward", "pages", "source", "target",
            ]
            .map(|name| format!("{name}-{id}"));
            let keys: Vec<_> = keys
                .into_iter()
                .filter(|key| full || by_key(&rt, key).is_some())
                .collect();
            assert_eq!(keys.len(), if full { 9 } else { 6 }, "{z}: {keys:?}");
            for (i, key) in keys.iter().enumerate() {
                let [x, y, w, h] = rect(&rt, key);
                assert!(w >= 23.9 && h >= 23.9, "{key} at {z}: {w}x{h}");
                if full {
                    assert!(!overlap([x, y, w, h], rect(&rt, &format!("knobs-{id}"))));
                }
                for other in &keys[i + 1..] {
                    assert!(
                        !overlap([x, y, w, h], rect(&rt, other)),
                        "{key} and {other} at {z}"
                    );
                }
                if i < keys.len() - 2 {
                    assert!(x > card[0] && x + w < card[0] + card[2], "{key} at {z}");
                    assert!(
                        y >= card[1] - 0.1 && y + h <= card[1] + card[3] + 0.1,
                        "{key} at {z}"
                    );
                }
            }
            // The title is the card's own, also for a double-click.
            let n = rt.state.editor.graph.node(&id).unwrap().clone();
            let [x, y, w, h] = name(&rt, &n).expect("a name").rect;
            click(&mut rt, x + w / 2., y + h / 2.);
            assert_eq!(rt.state.editor.selected, from_ref(&id), "{z}");
            assert!(!rt.state.editor.graph.node(&id).unwrap().bypassed);
        }
    }

    #[test]
    fn the_head_and_foot_run_their_commands() {
        let mut rt = loaded(1.);
        let id = effect(&rt);
        let toggle = format!("bypass-{id}");
        let name = |rt: &Runtime<State>| by_key(rt, &toggle).unwrap().label;
        assert_eq!(name(&rt).as_deref(), Some("On: bypass Amp"));
        press(&mut rt, &toggle);
        assert!(rt.state.editor.graph.node(&id).unwrap().bypassed);
        assert_eq!(name(&rt).as_deref(), Some("Bypass Amp"));
        assert!(rt
            .elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("[ byp ]")));
        press(&mut rt, &toggle);
        assert!(!rt.state.editor.graph.node(&id).unwrap().bypassed);

        // Without audio the plug-in has no window, and the app says why.
        assert!(!rt.state.error);
        press(&mut rt, &format!("gui-{id}"));
        assert!(rt.state.error && rt.state.message.contains("Start audio"));

        press(&mut rt, &format!("forward-{id}"));
        let page = |rt: &Runtime<State>| {
            let s = &rt.state;
            crate::pages::View::new(s.editor.graph.node(&id).unwrap(), &s.params).page
        };
        assert_eq!(page(&rt), 1);
        press(&mut rt, &format!("back-{id}"));
        assert_eq!(page(&rt), 0);
        press(&mut rt, &format!("pages-{id}"));
        assert_eq!(rt.state.dialog, Dialog::Pages);
    }

    /// The manual's plug-in and input, and `PatchNode` in the old application.
    #[test]
    fn a_card_has_the_measures_of_the_old_design() {
        let near = |a: f32, b: f32| (a - b).abs() < 1.1;
        let rt = open(VIEW, 1., live);
        let id = effect(&rt);
        let [x, y, w, h] = rect(&rt, &format!("node-{id}"));
        assert!(near(w, 340.) && near(h, 384.), "{w} by {h}");
        for io in [INPUT_1, OUTPUT_1] {
            let [_, _, w, h] = rect(&rt, &format!("node-{io}"));
            assert!(near(w, 192.) && near(h, 184.), "{w} by {h}");
        }
        // Two columns by three rows of 84, 16 apart, 16 from the card's edges.
        let keys = rt.elements().into_iter().filter_map(|e| e.key);
        let mut knobs: Vec<_> = keys
            .filter(|key| key.starts_with("knob-"))
            .map(|key| rect(&rt, &key))
            .collect();
        knobs.sort_by(|a, b| (a[1], a[0]).partial_cmp(&(b[1], b[0])).unwrap());
        assert_eq!(knobs.len(), 6);
        for (i, [left, top, w, h]) in knobs.into_iter().enumerate() {
            let (column, row) = ((i % 2) as f32, (i / 2) as f32);
            assert!(near(w, 146.) && near(h, 84.), "{w} by {h}");
            assert!(near(left, x + 16. + column * 162.), "{left} in {column}");
            assert!(near(top, y + 36. + 16. + row * 100.), "{top} in {row}");
        }
        // The words in the head are 10 apart, and end 12 from the edge.
        let sign = |name: &str| {
            let path = by_key(&rt, &format!("{name}-{id}")).unwrap().path + "/";
            let mut all = rt.elements().into_iter();
            let text = all.find(|e| e.path.starts_with(&path) && e.text.is_some());
            text.unwrap().rect
        };
        let signs = ["bypass", "mute", "gui", "remove"].map(sign);
        for pair in signs.windows(2) {
            let gap = pair[1][0] - pair[0][0] - pair[0][2];
            assert!(near(gap, 10.), "{gap}");
        }
        assert!(near(signs[3][0] + signs[3][2], x + w - 12.));
        // `[ cfg ]` is in the middle of the foot, as the jacks are in its height.
        let [left, top, width, height] = sign("pages");
        assert!(near(left + width / 2., x + w / 2.), "{left}");
        assert!(near(top + height / 2., y + h - 16.), "{top}");
        for (key, edge) in [("target", x), ("source", x + w)] {
            let (jack, middle) = rt.find(&format!("{key}-{id}")).unwrap();
            assert!(near(jack, edge) && near(middle, y + h - 16.), "{key}");
        }
    }

    /// 960 by 600 was the smallest window of the old application.
    #[test]
    fn a_fitted_patch_shows_cards_in_the_old_smallest_window() {
        let mut rt = window((960., 600.), live);
        change(&mut rt, |s| {
            s.sync_graph();
            s.editor.fit();
        });
        for side in [true, false] {
            change(&mut rt, |s| s.sidebar = side);
            let id = effect(&rt);
            for n in rt.state.editor.graph.nodes.clone() {
                let card = card(&rt, &n);
                assert_eq!(card.visible, card.rect, "{} beside {side}", n.name);
                let name = name(&rt, &n).expect("a name");
                assert!(!name.text_cut, "{} beside {side}", n.name);
                // Beside no sidebar there is room for the whole card, where a
                // plug-in that works has only its light.
                let words = words(&rt, &n.id);
                let full = by_key(&rt, &format!("knobs-{}", n.id)).is_some();
                assert!(!(full && side), "{} beside {side}", n.name);
                let says = words.iter().any(|w| w == "[ active ]");
                assert_ne!(says, full, "{} beside {side}: {words:?}", n.name);
                if n.kind != Kind::Plugin {
                    let wanted = if n.kind == Kind::Input { 1 } else { 2 };
                    assert_eq!(bars_of(&rt, &n.id).len(), wanted, "{}", n.name);
                }
            }
            for name in ["bypass", "mute", "gui", "remove"] {
                let [_, _, w, h] = rect(&rt, &format!("{name}-{id}"));
                assert!(w >= 23.9 && h >= 23.9, "{name} beside {side}: {w} by {h}");
            }
        }
        // The whole card, with its knobs, as soon as the window lets it.
        for (w, h) in [(1024., 640.), (1280., 768.)] {
            rt.set_viewport((w, h), 1.);
            change(&mut rt, |s| s.sidebar = true);
            assert!(rt.state.editor.resolved().zoom >= MIN_KNOB_ZOOM, "{w}");
            assert!(by_key(&rt, &format!("knobs-{}", effect(&rt))).is_some());
        }
    }

    /// Where the sign is that stands for the state on the card of a node.
    fn sign_on(rt: &Runtime<State>, id: &str) -> Option<[f32; 4]> {
        let path = by_key(rt, &format!("node-{id}")).expect("a card").path + "/";
        let mut all = rt.elements().into_iter();
        let sign = all.find(|e| e.path.starts_with(&path) && e.key.as_deref() == Some("sign"));
        sign.map(|e| e.rect)
    }
    /// The words on the card of a node.
    fn words(rt: &Runtime<State>, id: &str) -> Vec<String> {
        let path = by_key(rt, &format!("node-{id}")).expect("a card").path + "/";
        let mut all = rt.elements();
        all.retain(|e| e.path.starts_with(&path));
        all.into_iter().filter_map(|e| e.text).collect()
    }
    /// The colour of a command's sign, and whether there is a line under it.
    fn sign_of(rt: &Runtime<State>, key: &str) -> (Color, bool) {
        let path = by_key(rt, key).unwrap_or_else(|| panic!("no {key}")).path + "/";
        let mut all = rt.elements();
        all.retain(|e| e.path.starts_with(&path));
        let sign = all.iter().find(|e| e.text.is_some()).expect("a sign");
        let line = all.iter().any(|e| {
            let [_, y, w, h] = e.rect;
            e.text.is_none() && w > 10. && (h - 2.).abs() < 0.1 && y > sign.rect[1] + 5.
        });
        (sign.text_color.expect("an ink"), line)
    }

    #[test]
    fn mute_is_on_the_card_and_a_muted_card_is_grey_and_says_so() {
        for z in [LEAST_CARD, 1.] {
            let mut rt = open(VIEW, z, live);
            let id = effect(&rt);
            let key = format!("mute-{id}");
            let muted = |rt: &Runtime<State>| rt.state.editor.graph.node(&id).unwrap().muted;
            assert_eq!(
                by_key(&rt, &key).unwrap().label.as_deref(),
                Some("M: mute Amp")
            );
            assert_eq!(sign_of(&rt, &key), (MUTED, false));
            press(&mut rt, &key);
            rt.frame(0.4);
            assert!(muted(&rt) && rt.state.editor.selected.is_empty(), "{z}");
            // The grey of the state, as orange means bypass on a card.
            assert_eq!(sign_of(&rt, &key), (SILENT, true), "{z}");
            let word = |rt: &Runtime<State>, id: &str| {
                let path = by_key(rt, &format!("node-{id}")).unwrap().path + "/";
                let mut all = rt.elements().into_iter();
                let found = all.find(|e| {
                    let text = e.text.as_deref().unwrap_or_default();
                    e.path.starts_with(&path) && text.contains("muted")
                });
                found.and_then(|e| e.text_color)
            };
            assert_eq!(word(&rt, &id), Some(SILENT), "{:?} at {z}", words(&rt, &id));
            assert!(crate::ui::heard::audit(&rt).is_empty(), "{z}");
            press(&mut rt, &key);
            assert!(!muted(&rt), "{z}");
        }
        // The grey is told from the card and from the word of an idle one.
        assert_eq!(SILENT, color(0x9ca3af));
        assert!(SILENT != MUTED);
    }

    #[test]
    fn the_cross_removes_the_card_as_the_delete_key_does() {
        for z in [LEAST_CARD, MIN_KNOB_ZOOM, 1.] {
            let mut rt = open(VIEW, z, live);
            let id = effect(&rt);
            let key = format!("remove-{id}");
            let before = rt.state.editor.graph.clone();
            assert_eq!(
                by_key(&rt, &key).unwrap().label.as_deref(),
                Some("Remove Amp")
            );
            change(&mut rt, |s| s.editor.select(&id, false));
            stroke(&mut rt, Key::Delete, false);
            let deleted = rt.state.editor.graph.clone();
            assert!(deleted.node(&id).is_none());
            change(&mut rt, |s| s.command(crate::shortcuts::Command::Undo));
            assert_eq!(rt.state.editor.graph, before);
            change(&mut rt, |s| {
                s.editor.clear_selection();
                s.editor.camera.zoom = z;
            });

            press(&mut rt, &key);
            assert_eq!(rt.state.editor.graph, deleted, "{z}");
            assert!(rt.state.editor.selected.is_empty(), "{z}");
            change(&mut rt, |s| s.command(crate::shortcuts::Command::Undo));
            assert_eq!(rt.state.editor.graph, before, "{z}");
        }
    }

    #[test]
    fn a_double_press_beside_the_cross_never_removes_the_card() {
        for z in [LEAST_CARD, 0.5, MIN_KNOB_ZOOM, 1., 1.5] {
            for name in ["gui", "mute", "bypass"] {
                let mut rt = open(VIEW, z, live);
                let id = effect(&rt);
                let there = |rt: &Runtime<State>| rt.state.editor.graph.node(&id).is_some();
                let [cross, y, w, h] = rect(&rt, &format!("remove-{id}"));
                let [x, _, width, _] = rect(&rt, &format!("{name}-{id}"));
                let at = (x + width / 2., y + h / 2.);
                click(&mut rt, at.0, at.1);
                // The first press can move the board, as `[ gui ]` does when it
                // brings the inspector, and the cross with it.
                change(&mut rt, |s| {
                    let mut c = s.editor.resolved();
                    c.x += at.0 - cross - w / 2.;
                    s.editor.camera = c;
                });
                let now = rect(&rt, &format!("remove-{id}"));
                assert!((now[0] + w / 2. - at.0).abs() < 1., "{name} at {z}");
                click(&mut rt, at.0, at.1);
                assert!(there(&rt), "{name} at {z}");
                // Later it is a press of its own.
                rest(&mut rt);
                click(&mut rt, at.0, at.1);
                assert!(!there(&rt), "{name} at {z}");
            }
        }
        // What lay over the board can take the first press of a double one.
        let covers: [(&str, fn(&mut State)); 2] = [
            ("a dialog", |s| s.dialog = Dialog::Shortcuts),
            ("a busy session", |s| s.session.replacing = true),
        ];
        for (name, cover) in covers {
            let mut rt = open(VIEW, 1., live);
            let id = effect(&rt);
            let there = |rt: &Runtime<State>| rt.state.editor.graph.node(&id).is_some();
            let key = format!("remove-{id}");
            change(&mut rt, cover);
            change(&mut rt, |s| {
                s.dialog = Dialog::None;
                s.session.replacing = false;
            });
            press(&mut rt, &key);
            assert!(there(&rt), "after {name}");
            rest(&mut rt);
            press(&mut rt, &key);
            assert!(!there(&rt), "after {name}");
        }
    }

    #[test]
    fn the_rest_of_a_double_press_on_the_cross_does_nothing() {
        for (z, under) in [
            (0.6, "remove"),
            (1., "remove"),
            (0.6, "bypass"),
            (1., "bypass"),
        ] {
            // Another effect under the first, with this of its commands there.
            let mut rt = window(VIEW, move |s| {
                live(s);
                let mut graph = s.editor.graph.clone();
                let (x, y) = graph.node(&effect_of(s)).map(|n| (n.x, n.y)).unwrap();
                let below = graph.add_plugin("C:/Fx/Echo.vst3", "Amp").unwrap();
                let node = graph.node_mut(&below).unwrap();
                (node.x, node.y) = (x, y);
                let last = graph.nodes.pop().unwrap();
                graph.nodes.insert(0, last);
                s.editor.load(graph);
                s.editor.camera = Camera { zoom: z, ..AT_ONE };
            });
            // Time passes only in `frame`, for the rest below as well.
            rt.set_wall_time(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000));
            let count = |rt: &Runtime<State>| rt.state.editor.graph.nodes.len();
            let top = rt.state.editor.graph.nodes.iter().rev();
            let id = top
                .clone()
                .find(|n| n.kind == Kind::Plugin)
                .unwrap()
                .id
                .clone();
            let at = rt.find(&format!("remove-{id}")).unwrap();
            let below = rt.state.editor.graph.nodes[0].id.clone();
            let [x, y, w, h] = rect(&rt, &format!("{under}-{below}"));
            change(&mut rt, |s| {
                let node = s.editor.graph.node_mut(&below).unwrap();
                node.x += (at.0 - x - w / 2.) / z;
                node.y += (at.1 - y - h / 2.) / z;
            });
            let camera = rt.state.editor.resolved();
            assert_eq!(count(&rt), 4);
            let mut after = None;
            for press in 1..=3 {
                let case = format!("press {press} over {under} at {z}");
                click(&mut rt, at.0, at.1);
                assert_eq!(count(&rt), 3, "{case}");
                let graph = rt.state.editor.graph.clone();
                assert_eq!(*after.get_or_insert(graph.clone()), graph, "{case}");
                assert!(rt.state.editor.selected.is_empty(), "{case}");
                assert!(!rt.state.inspector && !rt.state.error, "{case}");
                assert_eq!(rt.state.editor.resolved(), camera, "{case}");
            }
            // Until then what was below keeps it. After that the next one counts.
            rest(&mut rt);
            click(&mut rt, at.0, at.1);
            assert_ne!(after, Some(rt.state.editor.graph.clone()), "{under} at {z}");
        }
    }

    #[test]
    fn a_drag_by_the_cross_moves_the_card() {
        let mut rt = open(VIEW, 1., live);
        let id = effect(&rt);
        let place = |rt: &Runtime<State>| rt.state.editor.graph.node(&id).map(|n| (n.x, n.y));
        let before = place(&rt).unwrap();
        let (x, y) = rt.find(&format!("remove-{id}")).unwrap();
        rt.pointer_down(x, y);
        rt.frame(0.016);
        rt.pointer_move(x + 40., y + 30.);
        rt.frame(0.016);
        rt.pointer_up(x + 40., y + 30.);
        rt.frame(0.016);
        let after = place(&rt).expect("the card is still there");
        assert!((after.0 - before.0 - 40.).abs() < 0.1 && (after.1 - before.1 - 30.).abs() < 0.1);
    }

    #[test]
    fn the_cross_leaves_the_keyboard_where_delete_changes_nothing() {
        for z in [LEAST_CARD, 1.] {
            let mut rt = open(VIEW, z, live);
            let key = format!("remove-{}", effect(&rt));
            focus(&mut rt, &key);
            stroke(&mut rt, Key::Enter, false);
            let after = rt.state.editor.graph.clone();
            assert_eq!(after.nodes.len(), 2, "{z}");
            assert_eq!(focused(&rt).as_deref(), Some("fit"), "{z}");
            for key in [Key::Delete, Key::Backspace] {
                stroke(&mut rt, key, false);
            }
            assert_eq!(rt.state.editor.graph, after, "{z}");
        }
    }

    #[test]
    fn gui_is_green_while_the_window_is_open_and_then_closes_it() {
        for (z, word) in [(LEAST_CARD, "G"), (1., "GUI")] {
            let mut rt = open(VIEW, z, |s| {
                live(s);
                s.session.running = false;
            });
            let id = effect(&rt);
            let key = format!("gui-{id}");
            let name = |rt: &Runtime<State>| by_key(rt, &key).unwrap().label.unwrap();
            assert_eq!(name(&rt), format!("{word}: open the window of Amp"));
            assert_eq!(sign_of(&rt, &key), (MUTED, false), "{z}");
            WINDOWS.with_borrow_mut(|open| *open = vec![id.clone()]);
            change(&mut rt, |_| {});
            rt.frame(0.4);
            assert_eq!(name(&rt), format!("{word}: close the window of Amp"));
            assert_eq!(sign_of(&rt, &key), (GREEN, true), "{z}");
            press(&mut rt, &key);
            assert!(WINDOWS.with_borrow(Vec::is_empty), "{z}");
            assert!(
                !rt.state.error && rt.state.editor.selected.is_empty(),
                "{z}"
            );
            assert_eq!(name(&rt), format!("{word}: open the window of Amp"));
            // The second half of a double press must not open it again. Without
            // an engine, that would be an error here.
            press(&mut rt, &key);
            assert!(!rt.state.error, "{z}: {}", rt.state.message);
            rest(&mut rt);
            press(&mut rt, &key);
            assert!(rt.state.error, "{z}");
        }
    }

    #[test]
    fn a_plugin_that_delays_the_sound_says_by_how_much() {
        for z in [MIN_KNOB_ZOOM, 1., 1.5] {
            let mut rt = open(VIEW, z, live);
            let id = effect(&rt);
            let shown = |rt: &Runtime<State>| {
                let mut all = rt.elements().into_iter();
                all.find(|e| e.text.as_deref().is_some_and(|t| t.ends_with(" smp")))
            };
            assert!(shown(&rt).is_none(), "{z}");
            for delay in [64, 262_144] {
                change(&mut rt, |s| {
                    s.session.latencies.insert(id.clone(), delay);
                });
                let text = shown(&rt).expect("its delay");
                assert_eq!(text.text, Some(format!("{delay} smp")));
                assert!(!text.text_cut, "{z}");
                // Between `[ cfg ]` and the name of the output.
                let [x, _, w, _] = text.rect;
                let [left, _, width, _] = rect(&rt, &format!("pages-{id}"));
                assert!(x >= left + width - 0.6, "{delay} at {z}");
                let path = by_key(&rt, &format!("node-{id}")).unwrap().path + "/";
                let mut all = rt.elements().into_iter();
                let out = all.find(|e| {
                    let text = e.text.as_deref().unwrap_or_default();
                    e.path.starts_with(&path) && text.eq_ignore_ascii_case("out")
                });
                let out = out.map(|e| e.rect[0]);
                assert!(
                    out.is_some_and(|out| x + w <= out),
                    "{delay} at {z}: {out:?}"
                );
                let tree = rt.accessibility_tree();
                let mut said = tree.nodes.iter().filter_map(|(_, n)| n.value());
                assert!(said.any(|t| t == format!("Amp delays by {delay} samples")));
                assert!(crate::ui::heard::audit(&rt).is_empty(), "{z}");
            }
            // It is the engine's own figure, which a stopped one does not have.
            change(&mut rt, |s| s.session.running = false);
            assert!(shown(&rt).is_none(), "{z}");
        }
    }

    #[test]
    fn audio_cards_name_their_device_or_say_there_is_none() {
        let texts = |rt: &Runtime<State>| -> Vec<String> {
            rt.elements().into_iter().filter_map(|e| e.text).collect()
        };
        let mut rt = driver(1.);
        let shown = texts(&rt);
        assert_eq!(shown.iter().filter(|t| *t == "no device chosen").count(), 2);
        rt.update(|s, _| {
            let row = crate::devices::fixture::pair("USB microphone", "Headphones");
            let descriptors = vec![row.clone()];
            s.picker.set_catalog(
                crate::state::DeviceCatalogCache {
                    revision: 1,
                    descriptors,
                },
                None,
            );
            s.picker.choose(&row.catalog_id);
            s.picker.accept(crate::devices::fixture::caps(&row));
            s.settings.audio_device = s.picker.config();
            assert!(s.settings.audio_device.is_some());
        });
        rt.frame(0.016);
        let shown = texts(&rt);
        assert!(shown.iter().any(|t| t == "USB microphone"), "{shown:?}");
        assert!(shown.iter().any(|t| t == "Headphones"), "{shown:?}");
    }

    #[test]
    fn the_canvas_passes_the_accessibility_audit() {
        for mut rt in [driver(1.), loaded(1.)] {
            assert!(
                crate::ui::heard::audit(&rt).is_empty(),
                "{:?}",
                crate::ui::heard::audit(&rt)
            );
            press(&mut rt, "toggle-map");
            press(&mut rt, "source-device-input-1");
            assert!(rt.state.minimap && rt.state.editor.patching.is_some());
            assert!(
                crate::ui::heard::audit(&rt).is_empty(),
                "{:?}",
                crate::ui::heard::audit(&rt)
            );
        }
    }

    #[test]
    fn the_dock_fits_beside_the_overview() {
        // The least canvas is beside an open panel in the smallest window.
        for w in [
            225., 299., 300., 459., 460., 524., 525., 600., 700., 701., 1200.,
        ] {
            for minimap in [false, true] {
                let rt = open((w, 560.), 0.5, move |s| s.minimap = minimap);
                let dock = rect(&rt, "zoom-controls");
                assert!(dock[0] >= 0. && dock[0] + dock[2] <= w, "{w}: {dock:?}");
                assert!(dock[1] + dock[3] <= 560.);
                // The toggle is only offered where the overview has room.
                let toggle = by_key(&rt, "toggle-map");
                assert_eq!(toggle.is_some(), w >= 525., "{w}");
                let map = by_key(&rt, "map");
                assert_eq!(map.is_some(), minimap && w >= 525., "{w}");
                if let Some(map) = map {
                    assert!(!overlap(map.rect, dock), "{w}: {:?} {dock:?}", map.rect);
                }
            }
        }
    }

    #[test]
    fn a_dragged_cable_connects_what_it_is_dropped_on() {
        let mut rt = loaded(1.);
        let id = effect(&rt);
        press(&mut rt, "blank");
        rt.update(|s, _| s.unpatch("device-input-1", &effect_of(s)));
        rt.frame(0.016);
        assert_eq!(rt.state.editor.graph.connections.len(), 1);
        let (x, y) = rt.find("source-device-input-1").unwrap();
        let [left, top, w, h] = rect(&rt, &format!("node-{id}"));
        let (to_x, to_y) = (left + w / 2., top + h / 2.);
        rt.pointer_down(x, y);
        rt.pointer_move(to_x, to_y);
        rt.frame(0.016);
        let s = &rt.state;
        let from = port(&s.editor.graph.nodes[0], s.editor.resolved(), true);
        let (dx, dy) = (from.0 - x, from.1 - y);
        assert!(dx.abs() < 1.1 && dy.abs() < 1.1, "{dx} {dy}");
        let at = s.editor.cursor.expect("a cable in hand");
        assert!((at.0 - to_x).abs() < 1.1 && (at.1 - to_y).abs() < 1.1);
        rt.pointer_up(to_x, to_y);
        rt.frame(0.016);
        assert_eq!(rt.state.editor.graph.connections.len(), 2);
        assert!(rt.state.editor.has_path() && rt.state.editor.patching.is_none());
    }

    /// A press, a move by so much, and a release.
    fn slide(rt: &mut Runtime<State>, (x, y): (f32, f32), by: [f32; 2], finger: bool) {
        let to = (x + by[0], y + by[1]);
        if finger {
            let phases = [TouchPhase::Started, TouchPhase::Moved, TouchPhase::Ended];
            for (i, (phase, (x, y))) in phases.into_iter().zip([(x, y), to, to]).enumerate() {
                rt.touch(1, phase, x, y, 0.02 * i as f64);
                rt.frame(0.016);
            }
        } else {
            rt.pointer_down(x, y);
            rt.frame(0.016);
            rt.pointer_move(to.0, to.1);
            rt.frame(0.016);
            rt.pointer_up(to.0, to.1);
        }
        rt.frame(0.016);
        rt.frame(0.016);
    }

    /// Rune still takes it for a click when the hand slips a little. Then it is only that.
    #[test]
    fn a_click_that_slips_drags_nothing() {
        const FINGER: [([f32; 2], bool); 2] = [([5., 5.], true), ([0., -7.5], true)];
        let slips = [[4., 0.], [-3., 3.], [4., 4.], [0., -4.]].map(|by| (by, false));
        for (by, finger) in slips.into_iter().chain(FINGER) {
            let case = format!("{by:?}, finger: {finger}");
            let fresh = || {
                let mut rt = open(VIEW, 1., live);
                change(&mut rt, |s| s.editor.camera = AT_ONE);
                rt
            };
            // Each kind of place on a card that takes hold of it, with Ctrl and without.
            let mut rt = fresh();
            let id = effect(&rt);
            let before = rt.state.editor.graph.clone();
            for held in [false, true].into_iter().filter(|held| !(finger && *held)) {
                change(&mut rt, |s| {
                    s.editor.select("device-output-1", false);
                    s.editor.camera = AT_ONE;
                });
                let ctrl = held && !finger;
                rt.physical_input(PhysicalInput::Modifiers(Mods {
                    ctrl,
                    cmd: ctrl,
                    ..Mods::default()
                }));
                let [x, y, ..] = rect(&rt, &format!("node-{id}"));
                slide(&mut rt, (x + 60., y + 18.), by, finger);
                rt.physical_input(PhysicalInput::Modifiers(Mods::default()));
                let s = &rt.state.editor;
                let chosen: &[String] = &["device-output-1".into(), id.clone()];
                let chosen = if ctrl { chosen } else { from_ref(&id) };
                assert_eq!(s.selected, chosen, "{case}, ctrl: {ctrl}");
                assert_eq!(s.graph, before, "{case}, ctrl: {ctrl}");
                assert!(!s.dirty && !s.can_undo(), "{case}, ctrl: {ctrl}");
                rt.frame(1.);
            }
            // A jack starts a cable, which stays in hand after the release.
            let mut rt = fresh();
            let at = rt.find("source-device-input-1").unwrap();
            slide(&mut rt, at, by, finger);
            let s = &rt.state;
            assert_eq!(s.editor.patching.as_deref(), Some("device-input-1"));
            assert!(s.message.starts_with("Choose a destination"), "{case}");
            // The floor gives up the selection and stays where it is.
            let mut rt = fresh();
            change(&mut rt, |s| s.editor.select("device-output-1", false));
            slide(&mut rt, (700., 700.), by, finger);
            let c = rt.state.editor.resolved();
            assert!(rt.state.editor.selected.is_empty(), "{case}");
            assert_eq!([c.x, c.y], [AT_ONE.x, AT_ONE.y], "{case}");
        }
        // One step further, all of these drag, and none is a click as well.
        for (by, finger) in [([5., 0.], false), ([0., -5.], false), ([9., 0.], true)] {
            let case = format!("{by:?}, finger: {finger}");
            let mut rt = open(VIEW, 1., live);
            change(&mut rt, |s| {
                s.editor.camera = AT_ONE;
                s.editor.select("device-output-1", false);
            });
            slide(&mut rt, (700., 700.), by, finger);
            let c = rt.state.editor.resolved();
            assert_eq!(rt.state.editor.selected, ["device-output-1"], "{case}");
            assert_eq!([c.x - AT_ONE.x, c.y - AT_ONE.y], by, "{case}");
            let id = effect(&rt);
            let at = |rt: &Runtime<State>| rt.state.editor.graph.node(&id).map(|n| [n.x, n.y]);
            let (from, [x, y, ..]) = (at(&rt).unwrap(), rect(&rt, &format!("node-{id}")));
            slide(&mut rt, (x + 60., y + 18.), by, finger);
            let to = at(&rt).unwrap();
            let way = [to[0] - from[0] - by[0], to[1] - from[1] - by[1]];
            assert!(way.iter().all(|way| way.abs() < 0.1), "{case}: {way:?}");
            assert!(rt.state.editor.can_undo(), "{case}");
        }
    }

    /// A panel, the dock or the overview can lie over a card. A cable that is let go there does
    /// not connect a card that nobody sees at that point.
    #[test]
    fn a_cable_that_is_dropped_on_what_covers_a_card_connects_nothing() {
        // Which way the board is from there.
        for (over, out) in [
            ("sidebar-Library", [1., 0.]),
            ("inspector", [-1., 0.]),
            ("map", [-1., 0.]),
            ("zoom-controls", [0., -1.]),
        ] {
            for covered in [true, false] {
                let case = format!("{over}, covered: {covered}");
                let mut rt = window(VIEW, |s| {
                    live(s);
                    s.session.running = false;
                    s.session.committed = None;
                    let id = effect_of(s);
                    s.unpatch("device-input-1", &id);
                    s.dismiss();
                    s.minimap = true;
                    s.sidebar = true;
                    s.panel = Panel::Library;
                    s.editor.select("device-output-1", false);
                    s.inspector = true;
                });
                let id = effect(&rt);
                let camera = Camera {
                    zoom: 1.,
                    x: 0.,
                    y: 0.,
                };
                // The dock names the zoom, and is as wide as that.
                change(&mut rt, |s| s.editor.camera = camera);
                let ([left, top, ..], [x, y, w, h]) = (rect(&rt, "board"), rect(&rt, over));
                // The middle of its edge, which half of the card is beyond.
                let edge = [x + w / 2. + out[0] * w / 2., y + h / 2. + out[1] * h / 2.];
                let side = if covered { -12. } else { 12. };
                let to = [edge[0] + side * out[0], edge[1] + side * out[1]];
                change(&mut rt, |s| {
                    let input = s.editor.graph.node_mut("device-input-1").unwrap();
                    (input.x, input.y) = (200., 20.);
                    let card = s.editor.graph.node_mut(&id).unwrap();
                    let [.., w, h] = place(card, camera);
                    (card.x, card.y) = (edge[0] - left - w / 2., edge[1] - top - h / 2.);
                });
                assert_eq!(rect(&rt, over), [x, y, w, h], "{case}");
                let card = place(rt.state.editor.graph.node(&id).unwrap(), camera);
                let point = [to[0] - left, to[1] - top, 0., 0.];
                assert!(overlap(card, point), "{case}: there is no card");
                let from = rt.find("source-device-input-1").unwrap();
                rt.pointer_down(from.0, from.1);
                rt.frame(0.016);
                rt.pointer_move((from.0 + to[0]) / 2., (from.1 + to[1]) / 2.);
                rt.frame(0.016);
                rt.pointer_move(to[0], to[1]);
                rt.frame(0.016);
                assert!(rt.state.editor.cursor.is_some(), "{case}");
                rt.pointer_up(to[0], to[1]);
                rt.frame(0.016);
                let s = &rt.state;
                let cables = s.editor.graph.connections.iter();
                let found = cables.filter(|c| c.source == "device-input-1").count();
                assert_eq!(found, usize::from(!covered), "{case}");
                assert!(s.editor.patching.is_none() && !s.error, "{case}");
                let told = s.message == "Drop the cable on a plug-in or output.";
                assert_eq!(told, covered, "{case}: {}", s.message);
            }
        }
    }

    /// With a cable in hand a press on a jack is about that cable.
    #[test]
    fn a_jack_says_what_a_press_on_it_does() {
        #[derive(Clone, Copy, Debug)]
        enum Hand {
            Empty,
            Input,
            Effect,
        }
        // The jacks of the effect, then those of the input and the output.
        for (hand, names) in [
            (
                Hand::Empty,
                [
                    "Start cable from Amp",
                    "Open routing for Amp",
                    "Start cable from Mic 1",
                    "Open routing for Main Output",
                ],
            ),
            (
                Hand::Input,
                [
                    "Connect cable to Amp",
                    "Connect to Amp",
                    "Cancel cable from Mic 1",
                    "Connect to Main Output",
                ],
            ),
            (
                Hand::Effect,
                [
                    "Cancel cable from Amp",
                    "Cancel connection Amp",
                    "Connect cable to Mic 1",
                    "Connect to Main Output",
                ],
            ),
        ] {
            for (i, name) in names.into_iter().enumerate() {
                let mut rt = open(VIEW, 1., |s| {
                    live(s);
                    s.session.running = false;
                    s.session.committed = None;
                    let id = effect_of(s);
                    s.unpatch("device-input-1", &id);
                    s.unpatch(&id, "device-output-1");
                    s.editor.clear_selection();
                    s.dismiss();
                });
                let id = effect(&rt);
                change(&mut rt, |s| {
                    s.editor.camera = AT_ONE;
                    s.editor.patching = match hand {
                        Hand::Empty => None,
                        Hand::Input => Some("device-input-1".into()),
                        Hand::Effect => Some(id.clone()),
                    };
                });
                let key = match i {
                    0 => format!("source-{id}"),
                    1 => format!("target-{id}"),
                    2 => "source-device-input-1".into(),
                    _ => "target-device-output-1".into(),
                };
                assert_eq!(by_key(&rt, &key).unwrap().label.as_deref(), Some(name));
                let issues = crate::ui::heard::audit(&rt);
                assert!(issues.is_empty(), "{hand:?}: {issues:?}");
                press(&mut rt, &key);
                let s = &rt.state;
                let case = format!("{name}, in hand: {hand:?}: {}", s.message);
                let started = s.editor.patching.is_some();
                assert_eq!(started, name.starts_with("Start"), "{case}");
                let cancelled = s.message == "Connection cancelled.";
                assert_eq!(cancelled, name.starts_with("Cancel"), "{case}");
                // An input takes no cable, and says so.
                let refused = s.error && s.message.contains("cannot receive a cable");
                assert_eq!(refused, name == "Connect cable to Mic 1", "{case}");
                let joined = !s.editor.graph.connections.is_empty();
                assert_eq!(joined || refused, name.starts_with("Connect"), "{case}");
                let routing = s.sidebar && s.panel == Panel::Routing && !started;
                assert_eq!(routing, name.starts_with("Open routing"), "{case}");
            }
        }
    }

    #[test]
    fn a_midi_cable_marches_without_a_jump() {
        // `MARCH` starts over after one dash and gap of an audio cable.
        assert_eq!((DASH[0] + DASH[1]) % (MIDI_DASH[0] + MIDI_DASH[1]), 0.);
    }

    /// The whole window, where a command can also change the width of the board.
    fn window(view: (f32, f32), scene: impl Fn(&mut State) + 'static) -> Runtime<State> {
        let app = App::new(AppSpec {
            on_key: Some(State::key_down),
            ..AppSpec::new(
                "PatchTray board window tests",
                view,
                State::default,
                crate::ui::view,
            )
        })
        .init(move || {
            let mut s = State::default();
            scene(&mut s);
            s
        });
        let mut rt = app
            .on_key_capture(State::key_first)
            .headless_runtime(view, Env::new(true, 1.));
        rt.frame(0.);
        rt
    }
    /// Audio runs through an effect with three pages. Nothing is selected.
    fn live(s: &mut State) {
        crate::pages::fixture::open(s, 18);
        s.dismiss();
        s.clear_notice();
        s.editor.clear_selection();
        s.inspector = false;
        s.sidebar = false;
        s.session.running = true;
        s.session.committed = Some(s.editor.graph.clone());
    }
    fn restage(rt: &mut Runtime<State>, scene: impl FnOnce(&mut State)) {
        rt.update(|s, _| {
            *s = State::default();
            scene(s);
        });
        rt.frame(0.016);
    }
    fn change(rt: &mut Runtime<State>, f: impl FnOnce(&mut State)) {
        rt.update(|s, tx| s.comes(tx, f));
        rt.frame(0.016);
        rt.frame(0.016);
    }
    fn focused(rt: &Runtime<State>) -> Option<String> {
        let mut all = rt.elements().into_iter();
        all.find(|e| e.focused).and_then(|e| e.key)
    }
    fn focus(rt: &mut Runtime<State>, key: &str) {
        let wanted = key.to_owned();
        rt.update(move |s, tx| s.steady.tab_to(tx, wanted, true));
        rt.frame(0.016);
        assert_eq!(focused(rt).as_deref(), Some(key));
    }
    fn stroke(rt: &mut Runtime<State>, key: Key, ctrl: bool) {
        let mods = Mods {
            cmd: ctrl,
            ctrl,
            ..Mods::default()
        };
        rt.key(KeyEvent { key, mods });
        rt.frame(0.016);
        rt.frame(0.016);
    }
    const DOCK: [&str; 7] = [
        "zoom-out",
        "reset-zoom",
        "zoom-in",
        "fit",
        "toggle-map",
        "arrange",
        "add-effect",
    ];
    /// Widths of the board on both sides of every change of the dock's shape,
    /// and between those that only the overview or an open library causes.
    const WIDTHS: [f32; 20] = [
        124., 125., 180., 181., 238., 240., 254., 256., 361., 363., 419., 425., 426., 494., 524.,
        525., 567., 664., 673., 675.,
    ];

    /// `rail` is what the window has beside the board.
    fn dock_keeps_the_keyboard(
        mut rt: Runtime<State>,
        rail: f32,
        minimap: bool,
        keys: &[&'static str],
    ) {
        let mut lost = vec![];
        for board in WIDTHS {
            rt.set_viewport((board + rail, 640.), 1.);
            for &key in keys {
                restage(&mut rt, |s| {
                    live(s);
                    s.minimap = minimap;
                });
                assert_eq!(rt.state.editor.viewport.get().0, board);
                let dock = by_key(&rt, "zoom-controls").is_some();
                if !dock || by_key(&rt, key).is_none() {
                    continue;
                }
                let cables = rt.state.editor.graph.connections.clone();
                focus(&mut rt, key);
                // The second Enter acts on whatever has the keyboard by then.
                // The shortcut switches the overview, which moves the dock.
                for (event, ctrl) in [
                    (Key::Enter, false),
                    (Key::Enter, false),
                    (Key::Command('m'), true),
                ] {
                    stroke(&mut rt, event.clone(), ctrl);
                    let now = focused(&rt);
                    // Beside the library there may be no room for a dock.
                    let there = by_key(&rt, "zoom-controls").is_some();
                    let wanted = if there { key } else { "blank" };
                    if now.as_deref() != Some(wanted) {
                        lost.push(format!("{key} {board} {event:?}: {now:?}"));
                        break;
                    }
                }
                let s = &rt.state;
                if s.editor.patching.is_some()
                    || s.editor.graph.connections != cables
                    || s.editor.graph.nodes.len() != 3
                {
                    lost.push(format!("{key} {board} edits the patch"));
                }
            }
        }
        assert!(lost.is_empty(), "{} lost:\n{}", lost.len(), lost.join("\n"));
    }
    #[test]
    fn a_dock_command_leaves_the_keyboard_on_its_button() {
        dock_keeps_the_keyboard(open(VIEW, 1., live), 0., false, &DOCK[..6]);
    }
    #[test]
    fn a_dock_command_beside_the_overview_leaves_the_keyboard_on_its_button() {
        dock_keeps_the_keyboard(open(VIEW, 1., live), 0., true, &DOCK[..6]);
    }
    /// The library takes its width from the board.
    #[test]
    fn opening_the_library_leaves_the_keyboard_on_its_button() {
        for minimap in [false, true] {
            dock_keeps_the_keyboard(window(VIEW, live), 53., minimap, &DOCK[6..]);
        }
    }

    type Edit = fn(&mut State);
    /// What can change on the board while one of its controls has the keyboard.
    const EDITS: [(&str, Edit); 15] = [
        ("cable in hand", |s| {
            s.editor.patching = Some("device-input-1".into())
        }),
        ("no cables", |s| {
            let mut graph = s.editor.graph.clone();
            graph.connections.clear();
            s.editor.commit(graph, true);
        }),
        ("one cable less", |s| {
            s.unpatch("device-input-1", &effect_of(s));
            // Whoever takes it out goes to `[ fit ]`. This is about everybody else.
            s.focus_route = None;
        }),
        ("another effect", |s| {
            let mut graph = s.editor.graph.clone();
            graph.add_plugin("C:/Fx/Echo.vst3", "Echo").unwrap();
            s.editor.commit(graph, true);
        }),
        ("not live yet", |s| s.session.changed = true),
        ("overview", |s| s.minimap = !s.minimap),
        ("selected", |s| {
            let id = effect_of(s);
            s.editor.select(&id, false);
        }),
        ("bypassed", |s| {
            let id = effect_of(s);
            s.editor.graph.node_mut(&id).unwrap().bypassed = true;
        }),
        ("page two", |s| {
            let id = effect_of(s);
            s.turn_to(&id, 1);
        }),
        ("80%", |s| s.editor.camera.zoom = 0.8),
        ("60%", |s| s.editor.camera.zoom = 0.6),
        ("40%", |s| s.editor.camera.zoom = 0.4),
        ("30%", |s| s.editor.camera.zoom = 0.3),
        ("panned", |s| s.editor.camera.x -= 30.),
        ("out of view", |s| s.editor.camera.x -= 3000.),
    ];
    const AT_ONE: Camera = Camera {
        zoom: 1.,
        x: 40.,
        y: 40.,
    };

    fn board_keeps_the_keyboard(edits: &[(&str, Edit)]) {
        let mut rt = open(VIEW, 1., live);
        change(&mut rt, |s| s.editor.camera = AT_ONE);
        let graph = rt.state.editor.graph.clone();
        // The same cards again, so that every key stays what it is.
        let restage = |rt: &mut Runtime<State>| {
            let graph = graph.clone();
            change(rt, |s| {
                s.session.committed = Some(graph.clone());
                s.session.changed = false;
                s.editor.load(graph);
                s.editor.clear_selection();
                s.editor.patching = None;
                s.editor.camera = AT_ONE;
                s.minimap = false;
                s.inspector = false;
                let id = effect_of(s);
                s.turn_to(&id, 0);
            });
        };
        restage(&mut rt);
        let mut keys = vec![];
        for e in rt.elements() {
            if let Some(key) = e.key.filter(|_| e.focusable && !e.disabled) {
                keys.push(key);
            }
        }
        // One knob in each line is enough.
        let knobs = |key: &&String| key.starts_with("knob-");
        let extra: Vec<_> = keys.iter().filter(knobs).cloned().collect();
        assert_eq!(extra.len(), 6);
        keys.retain(|key| !extra[1..5].contains(key));
        assert!(keys.len() > 20, "{keys:?}");
        let mut lost = vec![];
        for (name, edit) in edits {
            for key in &keys {
                restage(&mut rt);
                focus(&mut rt, key);
                change(&mut rt, edit);
                let now = focused(&rt);
                // Also if it cannot act for a while.
                if now.as_ref() == Some(key) {
                    continue;
                }
                let there = by_key(&rt, key).is_some_and(|e| e.focusable && !e.disabled);
                // Delete must not reach a card or a cable that the user has not
                // gone to. That is also so for the card of a knob that is gone.
                let wanted = if there { key } else { "fit" };
                if now.as_deref() != Some(wanted) {
                    lost.push(format!("{name}: {key} went to {now:?}, not {wanted}"));
                }
            }
        }
        assert!(lost.is_empty(), "{} lost:\n{}", lost.len(), lost.join("\n"));
    }
    #[test]
    fn the_board_keeps_the_keyboard_when_cables_and_cards_change() {
        board_keeps_the_keyboard(&EDITS[..5]);
    }
    #[test]
    fn the_board_keeps_the_keyboard_when_a_state_changes() {
        board_keeps_the_keyboard(&EDITS[5..9]);
    }
    #[test]
    fn the_board_keeps_the_keyboard_when_it_zooms_or_pans() {
        board_keeps_the_keyboard(&EDITS[9..]);
    }
    #[test]
    fn a_command_that_leaves_with_the_knobs_leaves_the_keyboard_on_fit() {
        // The head's commands are also on the smaller card.
        for (name, stays) in [
            ("bypass", true),
            ("mute", true),
            ("gui", true),
            ("remove", true),
            ("pages", false),
            ("forward", false),
        ] {
            let mut rt = window((1400., 900.), live);
            change(&mut rt, |s| {
                s.editor.camera = Camera {
                    zoom: 0.8,
                    ..AT_ONE
                }
            });
            let id = effect(&rt);
            let key = format!("{name}-{id}");
            focus(&mut rt, &key);
            let wanted = if stays { key.as_str() } else { "fit" };
            stroke(&mut rt, Key::Command('-'), true);
            assert!(rt.state.editor.resolved().zoom < MIN_KNOB_ZOOM);
            assert_eq!(focused(&rt).as_deref(), Some(wanted), "{name}");
            // The way back.
            stroke(&mut rt, Key::Command('='), true);
            assert!(rt.state.editor.resolved().zoom >= MIN_KNOB_ZOOM);
            assert_eq!(focused(&rt).as_deref(), Some(wanted), "{name}");
            // Smaller than any card with commands.
            change(&mut rt, |s| s.editor.camera.zoom = LEAST_CARD - 0.01);
            assert_eq!(focused(&rt).as_deref(), Some("fit"), "{name}");
        }
    }

    #[test]
    fn no_dock_button_is_cut_off_at_any_width() {
        let check = |rt: &Runtime<State>, case: &str| {
            let mut last = vec![];
            // Then "fit" is the floor of the board, for the keyboard.
            if by_key(rt, "zoom-controls").is_none() {
                let shown = |key: &&str| *key != "fit" && by_key(rt, key).is_some();
                assert_eq!(DOCK.iter().find(|key| shown(key)), None, "{case}");
                return false;
            }
            for key in DOCK {
                let Some(e) = by_key(rt, key) else { continue };
                assert_eq!(e.visible, e.rect, "{key} is cut off, {case}");
                let [_, _, w, h] = e.rect;
                assert!(w >= 23.9 && h >= 23.9, "{key} is {w} by {h}, {case}");
                for (other, rect) in &last {
                    assert!(!overlap(e.rect, *rect), "{key} and {other}, {case}");
                }
                last.push((key, e.rect));
            }
            // Zooming, fitting and adding an effect are in every dock.
            assert!(last.len() >= 5, "{last:?}, {case}");
            true
        };
        let mut rt = open((400., 560.), 1., |s| {
            crate::pages::fixture::open(s, 18);
            s.dismiss();
        });
        for width in (0..720).step_by(9).chain([124, 125]) {
            for (minimap, zoom) in [(false, 1.), (true, 2.)] {
                rt.set_viewport((width as f32, 560.), 1.);
                change(&mut rt, |s| {
                    s.minimap = minimap;
                    s.editor.camera.zoom = zoom;
                });
                let shown = check(&rt, &format!("board of {width}, map={minimap}"));
                assert_eq!(shown, width >= 125, "board of {width}");
            }
        }
        // The smallest window at 150% is the first of these.
        let mut rt = window((355., 267.), live);
        for (w, h) in SMALL {
            rt.set_viewport((w, h), 1.);
            for sidebar in [false, true] {
                change(&mut rt, |s| s.sidebar = sidebar);
                let shown = check(&rt, &format!("window of {w}, sidebar={sidebar}"));
                assert!(shown || sidebar && w < 400., "window of {w}");
            }
        }
    }
    const SMALL: [(f32, f32); 5] = [
        (355., 267.),
        (426., 320.),
        (533., 400.),
        (640., 480.),
        (800., 600.),
    ];

    #[test]
    fn restore_live_is_whole_on_the_narrowest_board() {
        let mut rt = window((355., 267.), live);
        for (w, h) in SMALL {
            rt.set_viewport((w, h), 1.);
            for sidebar in [false, true] {
                change(&mut rt, |s| {
                    s.sidebar = sidebar;
                    s.session.changed = true;
                });
                for key in ["retry", "revert"] {
                    // Without room for them they are not shown at all.
                    let Some(e) = by_key(&rt, key) else {
                        assert!(sidebar && w < 400., "no {key} at {w}");
                        continue;
                    };
                    assert_eq!(e.visible, e.rect, "{key} at {w}, sidebar={sidebar}");
                }
            }
        }
    }

    /// Two inputs into one effect, which make the patch high and narrow.
    fn two_inputs(s: &mut State) {
        live(s);
        let mut graph = s.editor.graph.clone();
        let mono = crate::audio_config::DeviceBinding::mono(1);
        let extra = graph.add_io(true, mono).unwrap();
        let plugin = effect_of(s);
        graph.connect(&extra, &plugin).unwrap();
        graph.auto_layout();
        s.editor.load(graph);
    }

    /// Fits the patch on boards of every such size, with and without the
    /// overview, and lists the cards and jacks under it or under the dock.
    fn covered(
        scene: fn(&mut State),
        widths: impl Iterator<Item = u16>,
        heights: impl Iterator<Item = u16> + Clone,
    ) -> Vec<String> {
        let mut rt = open((740., 520.), 1., scene);
        let mut covered = vec![];
        for w in widths {
            for h in heights.clone() {
                rt.set_viewport((w.into(), h.into()), 1.);
                for minimap in [false, true] {
                    change(&mut rt, |s| {
                        s.minimap = minimap;
                        s.editor.fit();
                    });
                    let dock = rect(&rt, "zoom-controls");
                    let map = by_key(&rt, "map").map(|e| e.rect);
                    assert_eq!(map.is_some(), minimap && w >= 525, "{w}x{h}");
                    for e in rt.elements() {
                        let key = e.key.unwrap_or_default();
                        let parts = ["node-", "source-", "target-"];
                        if parts.iter().any(|part| key.starts_with(part))
                            && (overlap(e.rect, dock) || map.is_some_and(|m| overlap(e.rect, m)))
                        {
                            covered.push(format!("{key} at {w}x{h}, map={minimap}"));
                        }
                    }
                }
            }
        }
        covered
    }

    #[test]
    fn a_fitted_patch_stays_clear_of_the_dock() {
        let covered = covered(two_inputs, (460..=780).step_by(20), (400..=640).step_by(24));
        assert!(covered.is_empty(), "{}", covered.join("\n"));
    }

    #[test]
    fn a_fitted_patch_stays_clear_of_the_overview() {
        for scene in [live as fn(&mut State), two_inputs] {
            let covered = covered(scene, (525..=1125).step_by(50), (300..=700).step_by(50));
            assert!(covered.is_empty(), "{}", covered.join("\n"));
        }
    }

    #[test]
    fn a_fitted_patch_is_never_smaller_than_in_the_old_window() {
        // The old window had a second toolbar row and no rail.
        let old = |s: &State, w: f32, h: f32, side: bool| {
            let compact = w < 770.;
            let panel = if compact { 253. } else { 293. };
            let w = (w - if side { panel } else { 0. }).max(160.);
            let h = (h - if compact { 130. } else { 136. }).max(120.);
            let nodes = &s.editor.graph.nodes;
            let left = nodes.iter().map(|n| n.x).fold(f32::INFINITY, f32::min);
            let right = nodes.iter().map(|n| n.x + NW).fold(0., f32::max);
            let top = nodes.iter().map(|n| n.y).fold(f32::INFINITY, f32::min);
            let bottom = nodes.iter().map(|n| n.y + NH).fold(0., f32::max);
            ((w - 96.) / (right - left))
                .min((h - 116.) / (bottom - top))
                .clamp(0.1, MIN_KNOB_ZOOM - 0.001)
        };
        let mut rt = window((1024., 640.), live);
        for (w, h) in [
            (426., 320.),
            (512., 384.),
            (533., 400.),
            (640., 480.),
            (800., 600.),
            (1024., 640.),
            (1280., 768.),
        ] {
            rt.set_viewport((w, h), 1.);
            for side in [false, true] {
                change(&mut rt, |s| s.sidebar = side);
                let now = rt.state.editor.resolved().zoom;
                let before = old(&rt.state, w, h, side);
                assert!(now >= before - 0.001, "{now} < {before} at {w}, {side}");
                for n in rt.state.editor.graph.nodes.clone() {
                    let card = card(&rt, &n);
                    assert_eq!(card.visible, card.rect, "{} at {w}, {side}", n.name);
                }
            }
        }
    }

    #[test]
    fn a_small_card_keeps_the_end_of_its_state() {
        for z in [LEAST_CARD, 0.39, 0.42, 0.45, 0.5, 0.6, 0.749] {
            let rt = open(VIEW, z, live);
            let all = rt.elements();
            let states = all.iter().filter(|e| {
                let text = e.text.as_deref().unwrap_or_default();
                e.path.contains("node-") && text.contains("active")
            });
            let cut: Vec<_> = states.map(|e| e.text_cut).collect();
            assert_eq!(cut, [false; 3], "{z}");
        }
    }

    #[test]
    fn the_whole_head_belongs_to_the_card() {
        let mut rt = loaded(1.);
        let id = effect(&rt);
        let [left, top, w, _] = rect(&rt, &format!("node-{id}"));
        let start = |rt: &mut Runtime<State>| {
            restage(rt, |s| {
                crate::pages::fixture::open(s, 18);
                s.dismiss();
                s.editor.clear_selection();
                s.inspector = false;
                s.session.running = true;
                s.session.committed = Some(s.editor.graph.clone());
                s.editor.camera = Camera {
                    zoom: 1.,
                    x: 40.,
                    y: 40.,
                };
            });
        };
        let place = |rt: &Runtime<State>, id: &str| {
            let n = rt.state.editor.graph.node(id).unwrap();
            (n.x, n.y)
        };
        // Across the head, along its middle and just inside its edges.
        for part in 0..20 {
            for y in [3., 18., 33.] {
                let (x, y) = (left + w * (part as f32 + 0.5) / 20., top + y);
                start(&mut rt);
                let id = effect(&rt);
                rt.secondary_down(x, y);
                rt.secondary_up(x, y);
                rt.frame(0.016);
                let menu = rt.popup_menu();
                let menu = menu.unwrap_or_else(|| panic!("no menu at {part}, {y}"));
                assert!(menu.find("inspect").is_some(), "{part}, {y}");
                rt.resolve_popup(None).unwrap();
                rt.frame(0.016);

                let before = place(&rt, &id);
                rt.pointer_down(x, y);
                rt.frame(0.016);
                rt.pointer_move(x + 40., y + 30.);
                rt.frame(0.016);
                rt.pointer_up(x + 40., y + 30.);
                rt.frame(0.016);
                let after = place(&rt, &id);
                let moved = (after.0 - before.0 - 40., after.1 - before.1 - 30.);
                assert!(moved.0.hypot(moved.1) < 0.1, "{moved:?} at {part}, {y}");
                let n = rt.state.editor.graph.node(&id).unwrap();
                assert!(!n.bypassed && !rt.state.error, "{part}, {y}");
            }
        }
        // The Menu key and Shift+F10 on the buttons as well.
        for name in ["bypass", "mute", "gui", "remove"] {
            start(&mut rt);
            let id = effect(&rt);
            focus(&mut rt, &format!("{name}-{id}"));
            rt.key(KeyEvent {
                key: Key::ContextMenu,
                mods: Mods::default(),
            });
            rt.frame(0.016);
            let menu = rt.popup_menu();
            assert!(menu.is_some_and(|m| m.find("inspect").is_some()), "{name}");
            rt.resolve_popup(None).unwrap();
        }
    }

    fn is_bypassed(rt: &Runtime<State>) -> bool {
        let id = effect(rt);
        rt.state.editor.graph.node(&id).unwrap().bypassed
    }
    fn set_bypassed(rt: &mut Runtime<State>, on: bool) {
        let id = effect(rt);
        change(rt, |s| {
            s.editor.graph.node_mut(&id).unwrap().bypassed = on;
        });
    }
    /// Long enough that the next press does not belong to the last one.
    fn rest(rt: &mut Runtime<State>) {
        for _ in 0..4 {
            rt.frame(0.3);
        }
    }

    #[test]
    fn every_press_on_bypass_switches_it_however_fast() {
        for zoom in [LEAST_CARD, 0.6, MIN_KNOB_ZOOM, 1.] {
            let mut rt = loaded(zoom);
            let toggle = format!("bypass-{}", effect(&rt));
            // At both ends as well, where a longer sign could reach further.
            for start in [false, true] {
                for part in [0.02, 0.5, 0.98] {
                    for presses in [2, 4] {
                        set_bypassed(&mut rt, start);
                        let [x, y, w, h] = rect(&rt, &toggle);
                        let mut wanted = start;
                        for press in 1..=presses {
                            click(&mut rt, x + w * part, y + h / 2.);
                            wanted = !wanted;
                            let case = format!("{press} of {presses} at {part} from {start}");
                            assert_eq!(is_bypassed(&rt), wanted, "{case}, {zoom}");
                        }
                        assert_eq!(is_bypassed(&rt), start);
                        assert!(rt.state.editor.selected.is_empty() && !rt.state.error);
                        rest(&mut rt);
                    }
                }
            }
            set_bypassed(&mut rt, false);
            focus(&mut rt, &toggle);
            for wanted in [true, false] {
                stroke(&mut rt, Key::Enter, false);
                assert_eq!(is_bypassed(&rt), wanted);
            }
        }
    }

    #[test]
    fn a_double_press_on_the_title_opens_the_editor_and_leaves_bypass_alone() {
        for zoom in [MIN_KNOB_ZOOM, 0.9, 0.91, 1., 1.5] {
            let mut rt = loaded(zoom);
            let id = effect(&rt);
            for (part, bypass) in [(0.05, false), (0.15, true), (0.25, false), (0.25, true)] {
                let case = format!("{part} at {zoom}, bypassed={bypass}");
                set_bypassed(&mut rt, bypass);
                change(&mut rt, |s| {
                    s.clear_notice();
                    s.error = false;
                    s.editor.clear_selection();
                    s.inspector = false;
                });
                let [left, top, w, _] = rect(&rt, &format!("node-{id}"));
                let at = (left + w * part, top + 18. * zoom);
                click(&mut rt, at.0, at.1);
                assert!(!rt.state.error, "{case}");
                click(&mut rt, at.0, at.1);
                // Without audio the plug-in has no window, and the app says why.
                let s = &rt.state;
                assert!(s.error && s.message.contains("Start audio"), "{case}");
                assert_eq!(s.editor.selected, from_ref(&id), "{case}");
                assert_eq!(is_bypassed(&rt), bypass, "{case}");
                rest(&mut rt);
            }
        }
    }

    /// The whole effect, where the inspector of its selection comes up over it.
    fn at_the_edge(rt: &mut Runtime<State>) {
        let id = effect(rt);
        change(rt, |s| {
            let (w, h) = s.editor.viewport.get();
            let n = s.editor.graph.node(&id).unwrap();
            s.editor.camera = Camera {
                zoom: 1.,
                x: w - 30. - n.rect(1.)[2],
                y: h / 2. - n.y - NH / 2.,
            };
        });
    }

    #[test]
    fn the_place_kept_for_a_second_click_never_takes_a_press_on_bypass() {
        for (w, h) in [(1440., 860.), (1700., 900.)] {
            let mut rt = window((w, h), live);
            let id = effect(&rt);
            at_the_edge(&mut rt);
            let toggle = format!("bypass-{id}");
            let spot = |rt: &Runtime<State>| by_key(rt, "second-press").is_some();
            // First on a card that is not selected. Selecting it would move it.
            let at = rt.find(&toggle).unwrap();
            for wanted in [true, false] {
                click(&mut rt, at.0, at.1);
                assert_eq!(is_bypassed(&rt), wanted, "{w}");
                assert!(rt.state.first_press.is_none() && !spot(&rt), "{w}");
            }
            // Then straight after a press on the title, which does move it.
            let [x, y, ..] = rect(&rt, &format!("node-{id}"));
            click(&mut rt, x + 60., y + 18.);
            assert!(spot(&rt), "{w}");
            let moved = rt.find(&toggle).unwrap();
            assert_ne!(moved, at, "{w}");
            for wanted in [true, false, true, false] {
                click(&mut rt, moved.0, moved.1);
                assert_eq!(is_bypassed(&rt), wanted, "{w}");
                assert!(!spot(&rt), "{w}");
            }
        }
    }

    #[test]
    fn selecting_a_card_brings_its_jacks_into_view() {
        for (audio, ups) in [
            (true, [80., 130., 160., 190.]),
            (false, [209., 220., 240., 260.]),
        ] {
            for up in ups {
                let mut rt = if audio { loaded(1.) } else { driver(1.) };
                let id = effect(&rt);
                let h = rt.state.editor.viewport.get().1;
                // The card's middle, this far above the lower edge.
                change(&mut rt, |s| {
                    let n = s.editor.graph.node(&id).unwrap();
                    let (x, y) = (300. - n.x, h - up - NH / 2. - n.y);
                    s.editor.camera = Camera { zoom: 1., x, y };
                });
                let before = rt.state.editor.camera;
                change(&mut rt, |s| s.select(&id, false));
                for side in ["source", "target"] {
                    let [_, y, _, jack] = rect(&rt, &format!("{side}-{id}"));
                    assert!(y >= 0. && y + jack <= h, "{side}, {up}: {y} of {h}");
                }
                // A card that is whole already does not make the board jump.
                assert!(audio || rt.state.editor.camera == before, "{up}");
            }
        }
    }

    /// The colour of a cable that is not selected.
    fn cable_ink(rt: &Runtime<State>, from: &str, to: &str) -> Color {
        let (s, graph) = (&rt.state, &rt.state.editor.graph);
        let mut links = graph.connections.iter();
        let link = links.find(|c| c.source == from && c.target == to);
        let (a, b) = (graph.node(from).unwrap(), graph.node(to).unwrap());
        let c = s.editor.resolved();
        line(s, link.unwrap(), (a, b), c, false, &sounding(s)).ink
    }

    #[test]
    fn the_canvas_and_the_inspector_agree_on_a_cable() {
        let mut rt = window((1600., 900.), live);
        for (running, muted, bypassed, word) in [
            (true, false, false, "[ active ]"),
            (true, false, true, "[ active ]"),
            (true, true, false, "[ muted ]"),
            (true, true, true, "[ muted ]"),
            (false, true, false, "[ muted ]"),
            (false, false, false, "[ idle ]"),
        ] {
            restage(&mut rt, |s| {
                live(s);
                s.session.running = running;
                let id = effect_of(s);
                let n = s.editor.graph.node_mut(&id).unwrap();
                (n.muted, n.bypassed) = (muted, bypassed);
                s.session.committed = Some(s.editor.graph.clone());
            });
            let id = effect(&rt);
            let ink = cable_ink(&rt, &id, "device-output-1");
            // Past a bypassed effect it is still the input's signal.
            let signal = if bypassed { ORANGE } else { GREEN };
            let flows = ink == signal;
            assert!(flows || ink == if muted { SILENT } else { DIM }, "{ink:?}");
            change(&mut rt, |s| s.select_wire(&id, "device-output-1"));
            let pane = by_key(&rt, "inspector").unwrap().path;
            let said: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|e| e.path.starts_with(&pane))
                .filter_map(|e| e.text.filter(|t| t.starts_with('[') && t.len() > 5))
                .collect();
            assert!(said.iter().any(|t| t == word), "no {word} in {said:?}");
            assert_eq!(said.iter().any(|t| t == "[ active ]"), flows, "{word}");
        }
    }

    #[test]
    fn a_cable_connects_when_it_is_dropped_on_a_jack() {
        for zoom in [0.5, 0.85, 1., 1.5] {
            // The middle of the jack and its far corners.
            for corner in [(0., 0.), (-1., -1.), (1., 1.)] {
                let mut rt = open((1900., 1100.), zoom, |s| {
                    crate::pages::fixture::open(s, 18);
                    s.dismiss();
                    let id = effect_of(s);
                    s.unpatch("device-input-1", &id);
                    s.editor.clear_selection();
                    s.inspector = false;
                });
                let id = effect(&rt);
                let (x, y) = rt.find("source-device-input-1").unwrap();
                let [left, top, w, h] = rect(&rt, &format!("target-{id}"));
                let reach = w / 2. - 1.;
                let to = (
                    left + w / 2. + corner.0 * reach,
                    top + h / 2. + corner.1 * reach,
                );
                rt.pointer_down(x, y);
                rt.frame(0.016);
                rt.pointer_move((x + to.0) / 2., (y + to.1) / 2.);
                rt.frame(0.016);
                rt.pointer_move(to.0, to.1);
                rt.frame(0.016);
                rt.pointer_up(to.0, to.1);
                rt.frame(0.016);
                let graph = &rt.state.editor.graph;
                let found = graph.connections.iter();
                let found = found.filter(|c| c.source == "device-input-1" && c.target == id);
                assert_eq!(found.count(), 1, "{zoom} {corner:?}");
            }
        }
    }

    #[cfg(feature = "inspection")]
    #[test]
    fn the_controls_of_an_included_effect_open_with_a_cable_in_hand() {
        let mut rt = open(VIEW, 1., |s| {
            let path = crate::library::voice::fixture().path;
            crate::pages::fixture::open(s, 18);
            s.dismiss();
            let id = effect_of(s);
            s.editor.graph.node_mut(&id).unwrap().path = path;
            s.editor.clear_selection();
            s.inspector = false;
            s.session.running = true;
        });
        let id = effect(&rt);
        assert!(rt.state.controls_in_inspector(&id));
        change(&mut rt, |s| {
            s.editor.camera.zoom = 1.;
            s.editor.patching = Some("device-input-1".into());
        });
        let cables = rt.state.editor.graph.connections.len();
        press(&mut rt, &format!("gui-{id}"));
        let s = &rt.state;
        assert!(s.inspector && s.editor.patching.is_none());
        assert_eq!(s.editor.selected, from_ref(&id));
        assert_eq!(s.editor.graph.connections.len(), cables);
    }

    #[cfg(feature = "inspection")]
    #[test]
    fn a_double_press_on_gui_leaves_the_controls_open() {
        for (w, h) in [(1024., 640.), (1280., 800.), (1440., 860.)] {
            let mut rt = window((w, h), |s| {
                live(s);
                let id = effect_of(s);
                let path = crate::library::voice::fixture().path;
                s.editor.graph.node_mut(&id).unwrap().path = path;
                s.session.committed = Some(s.editor.graph.clone());
            });
            let id = effect(&rt);
            at_the_edge(&mut rt);
            let gui = format!("gui-{id}");
            let at = rt.find(&gui).unwrap();
            for press in 1..=3 {
                // The first one opens the inspector, and that moves the card.
                click(&mut rt, at.0, at.1);
                let s = &rt.state;
                assert!(s.inspector && !s.error, "{press} at {w}");
                assert_eq!(s.editor.selected, from_ref(&id), "{press} at {w}");
                assert_ne!(rt.find(&gui), Some(at), "{press} at {w}");
            }
            // Where the card stays, the button takes the second press itself.
            rest(&mut rt);
            if let Some(at) = rt.find(&gui) {
                click(&mut rt, at.0, at.1);
                assert_eq!(rt.find(&gui), Some(at), "{w}");
                assert!(by_key(&rt, "second-press").is_none(), "{w}");
            }
        }
    }

    #[test]
    fn a_selected_card_differs_by_more_than_a_colour() {
        for z in [0.3, 0.5, 0.75, 1.] {
            let mut rt = loaded(z);
            for n in rt.state.editor.graph.nodes.clone() {
                let words = |rt: &Runtime<State>| -> Vec<_> {
                    let card = card(rt, &n).path;
                    let all = rt.elements().into_iter();
                    let all = all.filter(|e| e.path.starts_with(&card));
                    all.filter_map(|e| e.text.map(|t| (t, e.rect))).collect()
                };
                change(&mut rt, |s| s.editor.clear_selection());
                // The frame over the whole card gets thicker as well.
                let frame = |rt: &Runtime<State>| {
                    let card = card(rt, &n);
                    let mut all = rt.elements().into_iter();
                    let frame = all.find(|e| {
                        let over = e.rect == card.rect && e.path != card.path;
                        over && e.border_color.is_some()
                    });
                    let frame = frame.unwrap_or_else(|| panic!("no frame at {z}"));
                    frame.border_color
                };
                let [plain, chosen] = [false, true].map(super::frame);
                assert_eq!((plain.0, chosen.0), (1., 2.));
                let before = words(&rt);
                assert_eq!(frame(&rt), Some(plain.1), "{} at {z}", n.name);
                change(&mut rt, |s| s.editor.select(&n.id, false));
                assert_eq!(frame(&rt), Some(chosen.1), "{} at {z}", n.name);
                assert_eq!(words(&rt), before, "the text of {} moves at {z}", n.name);
            }
        }
    }

    const LEVELS: &str = r#"{"generation":1,"inputs":[{"channel":0,"peak":0.0000316,"rms":0.00001,"clipped":false}],"outputs":[{"channel":0,"peak":0.0000316,"rms":0.00001,"clipped":false},{"channel":1,"peak":0.0000316,"rms":0.00001,"clipped":false}]}"#;

    #[test]
    fn nothing_on_a_card_is_smaller_than_ten_points() {
        for z in [0.3, 0.38, 0.5, 0.73, 0.749, 0.75, 0.8, 0.85, 1., 1.5] {
            for mut rt in [driver(z), loaded(z)] {
                change(&mut rt, |s| {
                    s.session.running = true;
                    s.sync_graph();
                    assert!(s.levels.ingest(18, LEVELS));
                });
                for e in rt.elements() {
                    if let (Some(text), Some(style)) = (e.text, e.text_style) {
                        assert!(style.size >= 9.99, "{text} is {} at {z}", style.size);
                    }
                }
            }
        }
    }

    #[test]
    fn a_level_and_its_channels_are_whole_and_readable() {
        for z in [LEAST_CARD, 0.5, 0.749, MIN_KNOB_ZOOM, 0.85, 1., 1.5] {
            let mut rt = driver(z);
            change(&mut rt, |s| {
                s.session.running = true;
                s.sync_graph();
                assert!(s.levels.ingest(18, LEVELS));
            });
            for (id, numbers) in [(INPUT_1, &["1"][..]), (OUTPUT_1, &["1", "2"])] {
                let bars = bars_of(&rt, id);
                let shown: Vec<_> = bars.iter().map(|b| b.number.as_str()).collect();
                assert_eq!(shown, numbers, "{id} at {z}");
                let n = rt.state.editor.graph.node(id).unwrap();
                let card = card(&rt, n).rect;
                for bar in &bars {
                    // Its number, the whole length of the bar, and its dot.
                    assert!(
                        !bar.cut && bar.track[2] >= 20. && bar.track[3] >= 2.9,
                        "{z}"
                    );
                    for [x, y, w, h] in [bar.track, bar.dot] {
                        assert!(x > card[0] && x + w < card[0] + card[2], "{id} at {z}");
                        assert!(y > card[1] && y + h < card[1] + card[3], "{id} at {z}");
                    }
                    assert!(!overlap(bar.track, bar.dot), "{id} at {z}");
                }
                if let [first, second] = &bars[..] {
                    assert!(
                        second.track[1] >= first.track[1] + first.track[3] + 1.,
                        "{z}"
                    );
                }
            }
            if z >= MIN_KNOB_ZOOM {
                let all = rt.elements();
                let mut all = all.iter();
                let channels = all.find(|e| e.text.as_deref() == Some("stereo · ch 1+2"));
                assert!(!channels.expect("its channels").text_cut, "{z}");
            }
        }
    }

    const INPUT_1: &str = "device-input-1";
    const OUTPUT_1: &str = "device-output-1";
    struct Bar {
        number: String,
        cut: bool,
        track: [f32; 4],
        /// How much of the track is lit.
        lit: f32,
        dot: [f32; 4],
        clipped: bool,
    }
    /// The bar of each channel on the card of an input or output.
    fn bars_of(rt: &Runtime<State>, id: &str) -> Vec<Bar> {
        let path = by_key(rt, &format!("node-{id}")).expect("a card").path + "/";
        let mut all = rt.elements();
        all.retain(|e| e.path.starts_with(&path));
        let numbers = all.iter().filter(|e| {
            let text = e.text.as_deref().unwrap_or_default();
            text.parse::<u32>().is_ok()
        });
        let bars = numbers.map(|number| {
            // The number is in a box of its own, beside the bar and the dot.
            let boxed = number
                .parent
                .map(|at| rt.elements()[at].path.clone())
                .unwrap();
            let row = boxed.rsplit_once('/').unwrap().0.to_owned() + "/";
            let depth = row.matches('/').count();
            let parts: Vec<_> = all
                .iter()
                .filter(|e| e.path.starts_with(&row) && e.path != boxed && e.text.is_none())
                .collect();
            let own: Vec<_> = parts
                .iter()
                .filter(|e| e.path.matches('/').count() == depth)
                .collect();
            let [track, dot] = own[..] else {
                panic!("{} parts beside {:?}", own.len(), number.text)
            };
            let lit = parts
                .iter()
                .find(|e| e.path.starts_with(&format!("{}/", track.path)) && e.fill == GREEN);
            Bar {
                number: number.text.clone().unwrap(),
                cut: number.text_cut,
                track: track.rect,
                lit: lit.map_or(0., |e| e.rect[2] / track.rect[2]),
                dot: dot.rect,
                clipped: dot.fill == DANGER,
            }
        });
        bars.collect()
    }

    #[test]
    fn each_channel_of_a_card_has_its_own_bar_and_overload_dot() {
        for z in [LEAST_CARD, 0.6, 1.] {
            let mut rt = driver(z);
            let ingest = |rt: &mut Runtime<State>, left: f32, right: f32, over: bool| {
                let levels = format!(
                    r#"{{"generation":1,"inputs":[{{"channel":0,"peak":0.1,"rms":0.1,"clipped":false}}],"outputs":[{{"channel":0,"peak":{left},"rms":0.01,"clipped":false}},{{"channel":1,"peak":{right},"rms":0.01,"clipped":{over}}}]}}"#
                );
                change(rt, move |s| {
                    s.session.running = true;
                    s.sync_graph();
                    assert!(s.levels.ingest(18, &levels));
                });
            };
            // Without audio, and before the first reading, they are empty.
            assert!(bars_of(&rt, OUTPUT_1)
                .iter()
                .all(|b| b.lit == 0. && !b.clipped));
            // -20 dB is two thirds of the way from -60 to 0.
            ingest(&mut rt, 0.1, 0.01, false);
            let bars = bars_of(&rt, OUTPUT_1);
            assert!(
                (bars[0].lit - 2. / 3.).abs() < 0.03,
                "{} at {z}",
                bars[0].lit
            );
            assert!(
                (bars[1].lit - 1. / 3.).abs() < 0.03,
                "{} at {z}",
                bars[1].lit
            );
            assert!(!bars[0].clipped && !bars[1].clipped);
            assert!((bars_of(&rt, INPUT_1)[0].lit - 2. / 3.).abs() < 0.03);
            ingest(&mut rt, 0.1, 1., true);
            let bars = bars_of(&rt, OUTPUT_1);
            assert!(!bars[0].clipped && bars[1].clipped, "{z}");
            assert!(bars[1].lit > 0.99, "{} at {z}", bars[1].lit);
            change(&mut rt, |s| s.session.running = false);
            assert!(bars_of(&rt, OUTPUT_1)
                .iter()
                .all(|b| b.lit == 0. && !b.clipped));
        }
    }

    #[test]
    fn a_name_has_the_word_that_the_button_shows() {
        let mut checked = vec![];
        for bypassed in [false, true] {
            let rt = open(VIEW, 1., move |s| {
                live(s);
                let id = effect_of(s);
                s.editor.graph.node_mut(&id).unwrap().bypassed = bypassed;
                s.session.changed = true;
            });
            let all = rt.elements();
            for e in all.iter().filter(|e| e.role == "button") {
                let (Some(key), Some(name)) = (&e.key, &e.label) else {
                    continue;
                };
                if key.starts_with("node-") || key == "map" {
                    continue;
                }
                let inside = format!("{}/", e.path);
                for word in all.iter().filter(|c| c.path.starts_with(&inside)) {
                    let word = word.text.clone().unwrap_or_default();
                    let word = word.trim_matches(|c: char| !c.is_alphabetic());
                    if word.is_empty() {
                        continue;
                    }
                    let (name, word) = (name.to_lowercase(), word.to_lowercase());
                    assert!(name.contains(&word), "{word} of {name}");
                    // The short ones are no part of a sentence.
                    let short = ["bypass-", "mute-", "gui-", "pages-", "toggle-map"];
                    let short = short.iter().any(|k| key.starts_with(k));
                    assert!(!short || name.starts_with(&word), "{word} of {name}");
                    checked.push(key.clone());
                }
            }
        }
        for key in [
            "bypass-",
            "mute-",
            "gui-",
            "pages-",
            "toggle-map",
            "arrange",
            "add-effect",
            "retry",
        ] {
            assert!(checked.iter().any(|k| k.starts_with(key)), "{key}");
        }
    }

    #[test]
    fn the_overview_button_shows_that_it_is_on_by_more_than_a_colour() {
        let mut rt = loaded(1.);
        let mark = |rt: &Runtime<State>| {
            let button = by_key(rt, "toggle-map").unwrap().path + "/";
            let all = rt.elements().into_iter();
            let mut all = all.filter(|e| e.path.starts_with(&button));
            // A shape, as a colour alone would not be enough.
            all.any(|e| e.text.is_none() && e.fill == ORANGE && e.rect[2] > 20.)
        };
        let width = rect(&rt, "toggle-map")[2];
        assert!(!mark(&rt));
        press(&mut rt, "toggle-map");
        assert!(rt.state.minimap && mark(&rt));
        assert_eq!(rect(&rt, "toggle-map")[2], width);
    }

    #[test]
    fn the_page_counter_is_one_phrase() {
        let rt = loaded(1.);
        // The name of a plain text is its value on Windows.
        let tree = rt.accessibility_tree();
        let said: Vec<_> = tree.nodes.iter().filter_map(|(_, n)| n.value()).collect();
        assert!(said.contains(&"Page 1 of 3"), "{said:?}");
        assert!(!said.iter().any(|text| text.contains("/3")), "{said:?}");
    }

    // Not `mod second;`, which has to be in a folder "tests", nor a path to it,
    // which `rustfmt` cannot follow from this file alone.
    mod second {
        include!("board/second.rs");
    }
}
