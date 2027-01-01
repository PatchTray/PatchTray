//! PatchTray's native Rune controls and window composition.
use crate::app::{steady, Dialog, Panel, State, Status, RECONNECT_OFF};
use crate::graph::Kind;
use rune::tok::TextStyle;
use rune::{
    canvas, col, el, row, text, text_input, Color, Cx, El, Family, HelpLook, LineCap, Path,
    ScrollSpec, Shape, TextCase, TextEdit, Tx,
};
mod account;
mod board;
mod chrome;
mod dialogs;
mod guide;
#[cfg(test)]
mod heard;
mod inspector;
mod knobs;
pub(crate) mod menu;
mod midi;
mod pages;
pub(crate) mod shortcuts;
mod sidebar;
#[cfg(all(test, feature = "inspection"))]
mod tests;
mod updates;
pub(crate) use board::FirstPress;
pub(crate) use chrome::REST;
pub(crate) use chrome::{follow_levels, Gain, NoticeScroll, Rises};
pub(crate) use dialogs::Page;
pub(crate) use guide::{bring as bring_guide, CARD as GUIDE_CARD, INSTEAD as GUIDE_INSTEAD};

// The design tokens are sRGB. Rune's colours hold linear light, though it
// blends them in sRGB. A const fifth root gives x^2.4 without doing any
// conversion in the frame loop.
const fn linear(v: u32) -> f32 {
    let c = (v & 255) as f64 / 255.;
    if c <= 0.04045 {
        return (c / 12.92) as f32;
    }
    let x = (c + 0.055) / 1.055;
    let (mut root, mut i) = (1., 0);
    while i < 24 {
        root = (4. * root + x / (root * root * root * root)) / 5.;
        i += 1;
    }
    (x * x * root * root) as f32
}
const fn color(rgb: u32) -> Color {
    Color {
        r: linear(rgb >> 16),
        g: linear(rgb >> 8),
        b: linear(rgb),
        a: 1.,
    }
}
// The field manual's palette. Carbon is the floor, card is the chrome and
// popover recedes. Orange is the action, input, focus or bypass. Green is
// what is routed and live. Red only ever means an error or a loss.
const BG: Color = color(0x0a090d);
const SURFACE: Color = color(0x0f0e12);
const PANEL: Color = color(0x131217);
const RAISED: Color = color(0x1f1e24);
const CANVAS: Color = color(0x0c0b0e);
const LINE: Color = color(0x2e2e34);
/// The only boundary of a field, a switch that is off and a chip, so it is 3 to
/// 1 or more on `BG`, `SURFACE` and `PANEL`.
const EDGE: Color = color(0x66656e);
const INK: Color = color(0xe5e5e5);
const MUTED: Color = color(0xb2b2b2);
/// Plates and captions. The manual's own is darker, and below 4.5 to 1.
const DIM: Color = color(0x8a8a92);
const LED_OFF: Color = color(0x27272a);
const ORANGE: Color = color(0xff6600);
const GREEN: Color = color(0x00ff66);
const DANGER: Color = color(0xef4949);
/// A MIDI cable, the one signal that is neither audio in nor audio out.
const AMBER: Color = color(0xff9f43);
// Rune constructs a tree synchronously. Scope the palette to that build, including
// nested views, so window and OS preferences never leak into another window.
thread_local! {
    static STRONG: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// How far the dashes of a live cable have moved along it, in points, in
    /// this build of the tree. See `march`.
    static MARCH: std::cell::Cell<f32> = const { std::cell::Cell::new(0.) };
    /// Whether the system asks for less motion. Preferences say so beside the
    /// choice that it overrules.
    static LESS_MOTION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Where the squares of a loader are in their cycle in this build of the
    /// tree, in milliseconds, or nothing while they hold still. See `loader`.
    static BLINK: std::cell::Cell<Option<u128>> = const { std::cell::Cell::new(None) };
    /// Whether this build of the tree has a loader in it.
    static LOADING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether that loader can be seen, and is not scrolled away.
    static LOADER_SEEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// One dash and its gap, in points, and the time they take to pass.
const DASH: [f32; 2] = [6., 4.];
const DASH_PERIOD_MS: u128 = 600;
/// How long the dashes rest between two steps. The meters redraw the window
/// about as often, so the steps come with their frames and cost none of their
/// own. The clock says how far a step goes, so this does not change the speed.
const DASH_REST: std::time::Duration = crate::levels::STEP;
/// Whether someone can see the audio at work here. Only then may the window
/// ask for frames that nothing but the sound is a reason for.
fn watched(s: &State, cx: &Cx<State>) -> bool {
    s.running()
        && (s.dialog == Dialog::None || s.learning())
        && !s.session.replacing
        && s.opening.is_none()
        && cx.window_focused()
        && !cx.is_reduced_motion()
}
/// The dashes only move to show that audio is flowing. They hold still while
/// it is stopped, behind a dialog, in a background window, and whenever the
/// system asks for less motion or the user has turned them off in preferences.
/// Nothing else in the window animates by itself, except a `loader`.
fn march(s: &State, cx: &Cx<State>) -> f32 {
    LESS_MOTION.set(cx.is_reduced_motion());
    let still = s.settings.preferences.native.still_cables;
    if still || !watched(s, cx) || !dashes_move(s) {
        return 0.;
    }
    let now = cx.wall_time();
    let ms = now
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.as_millis());
    cx.wake_at_wall_time(now + DASH_REST);
    (ms % DASH_PERIOD_MS) as f32 / DASH_PERIOD_MS as f32 * (DASH[0] + DASH[1])
}
/// Whether a cable is drawn with dashes that move. The cables of what is
/// selected are solid, and those of a muted source hold still.
fn dashes_move(s: &State) -> bool {
    let (graph, chosen) = (&s.editor.graph, &s.editor.selected);
    let flows = board::flowing(s);
    graph.connections.iter().any(|link| {
        let selected = |(a, b): &(String, String)| *a == link.source && *b == link.target;
        !chosen.contains(&link.source)
            && !chosen.contains(&link.target)
            && !s.editor.cable.as_ref().is_some_and(selected)
            && flows(link)
            && graph.node(&link.target).is_some()
    })
}
/// How long the squares of a loader take from one blink to the next.
const BLINK_PERIOD_MS: u128 = 900;
/// Sets the squares of a loader for the tree that is about to be built. They
/// hold still where the cables would: in a background window, whenever the
/// system asks for less motion, and with the moving cables turned off.
fn blink(s: &State, cx: &Cx<State>) {
    // One that comes later has not been seen yet.
    if !LOADING.replace(false) {
        LOADER_SEEN.set(false);
    }
    let moves = cx.window_focused()
        && !cx.is_reduced_motion()
        && !s.settings.preferences.native.still_cables;
    let since = cx.wall_time().duration_since(std::time::UNIX_EPOCH);
    BLINK.set(moves.then(|| since.map_or(0, |t| t.as_millis())));
}
/// Asks for the next step of the squares, at the pace of the cables, but only
/// if the tree that was just built has a loader, and it is on screen.
fn keep_blinking(cx: &Cx<State>) {
    if LOADING.get() && LOADER_SEEN.get() && BLINK.get().is_some() {
        cx.wake_at_wall_time(cx.wall_time() + DASH_REST);
    }
}
struct ContrastScope(bool);
impl ContrastScope {
    fn enter(strong: bool) -> Self {
        Self(STRONG.replace(strong))
    }
}
impl Drop for ContrastScope {
    fn drop(&mut self) {
        STRONG.set(self.0);
    }
}
fn border_color(regular: Color) -> Color {
    if STRONG.get() {
        MUTED
    } else {
        regular
    }
}
// Mono is for state, values and commands. Sans is for sentences. Both faces are
// named, not left to Rune's slots, whose mono is whatever Windows has installed.
/// Geist at `size` points. Its weight is continuous, from 100 to 900.
const fn sans(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).family(Family::Named("Geist"))
}
/// Geist Mono. Every character is 0.6 of `size` wide, plus the tracking.
const fn monospace(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).family(Family::Named("Geist Mono"))
}
// The manual's type scale. Sizes are never below 10 points.
/// Body: sentences, 13 / 400.
const BODY: TextStyle = sans(13., 400.);
/// Body, a little looser, so that several lines stay easy to read.
const PROSE: TextStyle = BODY.lh(19.);
/// Body, semibold, for the few names that stand alone: the app, its preset and
/// a part of the settings.
const HEAD: TextStyle = sans(13., 600.);
/// Body at the size of a label: the sentence under a setting, or a detail under
/// a name. The old settings wrote their descriptions like this.
const CAPTION: TextStyle = sans(11., 400.).lh(15.);
/// The name of a setting, above its sentence. It is a label, so it is drawn in
/// lowercase, and between the head of its part and its sentence in size.
const SETTING: TextStyle = sans(12., 600.).lh(16.);
/// Label, 11 / 400 / .04em: labels, captions, buttons, flags and card text. The
/// status strip and the header plan their widths by its `COLUMN`.
const LABEL: TextStyle = monospace(11., 400.).tracking(0.44);
/// How wide a character of `LABEL` is: 0.6 of its size, and the tracking.
const COLUMN: f32 = 7.04;
/// Code, 12 / 400: paths, typed text and readouts only. Its column is 7.2.
const CODE: TextStyle = monospace(12., 400.);
/// The plate over a value. The manual sets it at 9, too small to read at a glance.
const TINY: TextStyle = monospace(10., 500.).tracking(0.8);
/// Display, 13 / 400 / .02em: the one readout that a surface is about. A title
/// is a label in bright ink, see `heading`.
const TITLE: TextStyle = monospace(13., 400.).tracking(0.26);
/// The app's name where it stands beside its sign, as when it starts. It is
/// drawn, not set: wide apart, as the old first run had it.
const WORDMARK: TextStyle = monospace(18., 500.).tracking(3.6);

trait Off {
    fn off(self, off: bool) -> Self;
    fn pending(self, busy: bool) -> Self;
}
impl Off for El {
    /// Keep focus on a control while a short request is in flight, or while it
    /// is at its limit. Rune suppresses pointer, keyboard and accessibility
    /// activation. `off` would hand focus to a neighbour, which the next key
    /// press would then activate, so it is for controls that cannot apply.
    fn pending(self, busy: bool) -> Self {
        if busy {
            // Muted text keeps 4.5 to 1, because it can say why.
            self.aria_disabled(true).opacity(0.68)
        } else {
            self
        }
    }
    fn off(self, off: bool) -> Self {
        if off {
            self.disabled(true).opacity(0.54)
        } else {
            self
        }
    }
}

fn label(value: impl Into<String>) -> El {
    text(value.into()).font(BODY).color(INK)
}
fn mono(value: impl Into<String>) -> El {
    text(value.into()).font(LABEL).color(MUTED)
}
/// The title of a section or a dialog: the label style in bright ink.
fn heading(value: impl Into<String>) -> El {
    mono(value).color(INK).role("heading")
}
/// A path, or a value of the system: `48000 hz`.
fn readout(value: impl Into<String>) -> El {
    text(value.into()).font(CODE).color(INK)
}
/// Sentences. They take the width there is and wrap.
fn para(value: impl Into<String>) -> El {
    label(value).font(PROSE).color(MUTED).w_full().wrap()
}
/// `// a hint`: how a control works, below it. The slashes and the lowercase are
/// for the eye, and a name keeps its capitals. Give it a key for a field that it
/// describes.
fn hint(value: impl Into<String>) -> El {
    let drawn = format!("// {}", value.into());
    let small = small_words(&drawn);
    mono(drawn)
        .text_case_ranges(small.into_iter().map(|at| (at, TextCase::Lowercase)))
        .a11y_replace(0..3, "")
        .color(DIM)
        .w_full()
        .wrap()
}
/// The small label over a value.
fn tiny(value: impl Into<String>) -> El {
    text(value.into()).font(TINY).color(DIM)
}
/// What is drawn in lowercase, as a screen reader gets it: `Start audio`.
fn sentence(words: &str) -> String {
    let mut rest = words.chars();
    let first = rest.next().into_iter().flat_map(char::to_uppercase);
    first.chain(rest).collect()
}
/// A state in brackets, so that its colour never has to say it alone. A screen
/// reader gets the state without them. A `.label` would not do that: Windows
/// takes the name of a plain text from its words and passes over a label.
fn flag(state: &str, ink: Color) -> El {
    let drawn = format!("[ {} ]", state.to_lowercase());
    let all = 0..drawn.len();
    mono(drawn).a11y_replace(all, sentence(state)).color(ink)
}
/// A square light. Its colour repeats what the text beside it says.
fn led(size: f32, ink: Color) -> El {
    el().size(size, size).shrink_by(0.).fill(ink).a11y_hidden()
}
/// The dashes that run on from a section's title, as on a hardware plate. They
/// are part of it, in the same ink.
fn dashes() -> El {
    mono("————").color(INK).a11y_hidden()
}
/// `title ————`, the head of a section or a dialog. Lowercase is for the eye:
/// a screen reader gets the title as the caller wrote it.
fn plate(title: &str) -> El {
    row()
        .gap(8.)
        .center_y()
        .child(heading(title).text_case(TextCase::Lowercase))
        .child(dashes())
}
/// `title ————` over a part of a dialog or a panel, one level below the title of
/// the whole. Add a spacer and what belongs at the right.
fn section(title: &str) -> El {
    row()
        .gap(8.)
        .center_y()
        .child(heading(title).level(2).text_case(TextCase::Lowercase))
        .child(dashes())
}
/// `▸ title`, the head of a part of the settings, or of what a card is about.
/// It wraps in the width it is given.
fn lead(title: impl Into<String>) -> El {
    row()
        .gap(8.)
        .min_w(0.)
        .child(
            // Its font may draw it wider than a column of the title's.
            el().w(COLUMN)
                .shrink_by(0.)
                .a11y_hidden()
                .child(mono("▸").color(ORANGE)),
        )
        .child(
            heading(title)
                .font(HEAD)
                .level(2)
                .text_case(TextCase::Lowercase)
                .grow(1.)
                .min_w(0.)
                .wrap(),
        )
}
/// `input ————————`, the small label over a list or a set of choices, with a line
/// to the edge. Add what belongs at its right end.
fn legend(title: &str) -> El {
    let line = el().h(1.).min_w(8.).grow(1.).fill(border_color(LINE));
    row()
        .w_full()
        .min_h(16.)
        .gap(8.)
        .center_y()
        .child(tiny(title).color(MUTED).text_case(TextCase::Lowercase))
        .child(line.a11y_hidden())
}
/// A small label over what it names: `readout(..)` for a value of the system,
/// `label(..)` for a name, or any other element.
fn fact(name: &str, value: El) -> El {
    col()
        .min_w(0.)
        .gap(FACT_GAP)
        .child(tiny(name).text_case(TextCase::Lowercase))
        .child(value.max_w_full())
}
const FACT_GAP: f32 = 3.;
/// How high a `fact` is whose value is one line in `font`. Whatever holds the
/// place of one while it is not known yet has to have this height.
fn fact_height(font: TextStyle) -> f32 {
    TINY.line_px() + FACT_GAP + font.line_px()
}
/// Facts or controls that belong together, set back from the pane.
fn card() -> El {
    col()
        .w_full()
        .gap(12.)
        .padding(16.)
        .fill(BG)
        .border(1., border_color(LINE))
}
/// One part of the settings: its head, and its rows in a card, with a hairline
/// between two of them.
fn settings_part(title: &str, rows: impl IntoIterator<Item = El>) -> El {
    let head = lead(title);
    let mut all = card().gap(10.);
    for (i, row) in rows.into_iter().enumerate() {
        all = all.children((i > 0).then(rule)).child(row);
    }
    col().w_full().gap(12.).child(head).child(all)
}
/// A light and the word it stands for.
fn lamp(word: &str, ink: Color) -> El {
    row()
        .gap(8.)
        .center_y()
        .shrink_by(0.)
        .child(led(7., if ink == MUTED { LED_OFF } else { ink }))
        .child(flag(word, ink))
}
/// Something that failed, is empty or takes a while, framed in the ink of its
/// state. Say below it what that means, and give the way on if there is one.
fn state(word: &str, ink: Color) -> El {
    framed(ink).child(lamp(word, ink))
}
/// The state of a search that is still going on, with the three squares.
fn scanning(word: &str) -> El {
    state(word, ORANGE).child(loader())
}
/// Three squares that blink one after the other while something is looked for.
/// They only ask for frames while they are on screen. Held still, all three are
/// lit, and the word beside them says the same.
fn loader() -> El {
    LOADING.set(true);
    let square = |i: u128| {
        let light = BLINK.get().map_or(1., |now| {
            // Each one starts 150 ms after the one before it.
            let at = (now + BLINK_PERIOD_MS - 150 * i) % BLINK_PERIOD_MS;
            let turn = at as f32 / BLINK_PERIOD_MS as f32 * std::f32::consts::TAU;
            0.625 - 0.375 * turn.cos()
        });
        led(5., ORANGE.alpha(light))
    };
    row()
        .gap(3.)
        .py(4.)
        .a11y_hidden()
        .on_visible_any(|seen, _| LOADER_SEEN.set(seen))
        .children((0..3).map(square))
}
fn rule() -> El {
    el().h(1.).w_full().fill(border_color(LINE)).a11y_hidden()
}
fn spacer() -> El {
    el().grow(1.).a11y_hidden()
}
/// The keyboard's ring inside a control, for one that touches the edge of what
/// clips it. The usual ring is outside, and would lose a side there.
fn ring_inside(control: El) -> El {
    let (w, ink) = if STRONG.get() {
        (3., Color::WHITE)
    } else {
        (2., ORANGE)
    };
    control.focus_ring(w, -w, ink)
}
/// A square, flat control with a hairline. Its text says what it does. Pressed,
/// it sinks: a lighter surface would leave red text without enough contrast.
fn control(
    key: impl Into<String>,
    name: impl Into<String>,
    action: impl Fn(&mut State) + 'static,
) -> El {
    el().key(key.into())
        .role("button")
        .label(name.into())
        .focusable(true)
        .h(28.)
        .px(9.)
        .center()
        .border(1., border_color(LINE))
        .hover_group()
        .hover_fill(RAISED)
        .hover_border(if STRONG.get() { INK } else { EDGE })
        .press_fill(BG)
        .on_press(action)
}
/// What a button reads: lowercase, in brackets, brighter under the pointer.
fn caption(name: &str, ink: Color) -> El {
    mono(format!("[ {} ]", name.to_lowercase()))
        .color(ink)
        .group_color(if ink == MUTED { INK } else { ink })
        .a11y_hidden()
}
fn button(
    key: impl Into<String>,
    name: impl Into<String>,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let name = name.into();
    control(key, sentence(&name), action).child(caption(&name, MUTED))
}
/// A button whose accessible name says more than its short text.
fn command(key: &str, name: &str, short: &str, action: impl Fn(&mut State) + 'static) -> El {
    control(key, name, action).child(caption(short, MUTED))
}
/// An answer that loses something, or a command that takes something away.
fn danger(key: &str, name: &str, action: impl Fn(&mut State) + 'static) -> El {
    control(key, sentence(name), action)
        .fill(DANGER.alpha(0.05))
        .border(1., DANGER.alpha(if STRONG.get() { 1. } else { 0.5 }))
        .hover_fill(DANGER.alpha(0.12))
        .hover_border(DANGER)
        .press_fill(DANGER.alpha(0.2))
        .child(caption(name, DANGER))
}
/// The answer a surface asks for: orange text on a tint, never a field of it.
fn primary(
    key: impl Into<String>,
    name: impl Into<String>,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let name = name.into();
    control(key, sentence(&name), action)
        .fill(ORANGE.alpha(0.07))
        .border(1., ORANGE.alpha(if STRONG.get() { 1. } else { 0.5 }))
        .hover_fill(ORANGE.alpha(0.16))
        .hover_border(ORANGE)
        .press_fill(ORANGE.alpha(0.22))
        .child(caption(&name, ORANGE))
}
/// The one filled control of the window, which starts the audio.
fn solid(
    key: impl Into<String>,
    name: impl Into<String>,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let name = name.into();
    control(key, sentence(&name), action)
        .fill(ORANGE)
        .border(1., ORANGE)
        .hover_fill(color(0xff7928))
        .hover_border(color(0xff7928))
        .press_fill(color(0xe65c00))
        .child(mono(name.to_lowercase()).color(Color::BLACK).a11y_hidden())
}
/// One of several choices, of which exactly one holds. Put them in a `segmented`.
/// The chosen one is a field of orange. No choice changes its width.
fn segment(
    key: impl Into<String>,
    name: impl Into<String>,
    active: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let name = name.into();
    let ink = if active { Color::BLACK } else { MUTED };
    let cell = control(key, sentence(&name), action)
        .role("radio")
        .checked(active)
        .min_w(38.)
        .max_w_full()
        .shrink_by(0.)
        // Neighbours share a hairline, beside each other and on two lines.
        .ml(-1.)
        .mt(-1.)
        .fill(if active { ORANGE } else { SURFACE })
        .border(1., if active { ORANGE } else { border_color(EDGE) })
        .hover_fill(if active { ORANGE } else { RAISED })
        .child(
            mono(name)
                .text_case(TextCase::Lowercase)
                .color(ink)
                .group_color(if active { ink } else { INK })
                // Names that are too long often differ only in how they end.
                .min_w(0.)
                .truncate_middle()
                .a11y_hidden(),
        );
    if active {
        // Orange around orange cannot be seen, so this ring is inside and dark.
        cell.focus_ring(if STRONG.get() { 3. } else { 2. }, -4., Color::BLACK)
            .hover_border(ORANGE)
            .press_fill(ORANGE)
    } else {
        ring_inside(cell)
    }
}
/// Connected choices, named `name` for a screen reader. They wrap where they do
/// not fit on one line, and no choice is ever cut. Arrow keys go from one to the
/// next, and Tab goes past them as one stop.
fn segmented(name: &str, choices: impl IntoIterator<Item = El>) -> El {
    segments(choices)
        .role("radiogroup")
        .label(name.to_owned())
        .focus_group()
}
/// The same without a role or the arrow keys, for a set that has its own.
fn segments(choices: impl IntoIterator<Item = El>) -> El {
    row()
        // The first line and the first column have their hairline here.
        .pl(1.)
        .pt(1.)
        .max_w_full()
        .flex_wrap()
        .children(choices)
}
/// A small command that is on or off by itself, as mute is. On, it is orange and
/// lies on a tint of it. For one of several choices see `segment`.
fn chip(
    key: impl Into<String>,
    name: impl Into<String>,
    active: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let name = name.into();
    let edge = if active {
        ORANGE.alpha(if STRONG.get() { 1. } else { 0.5 })
    } else {
        border_color(LINE)
    };
    let chip = control(key, name.clone(), action)
        .checked(active)
        .border(1., edge)
        .child(caption(&name, if active { ORANGE } else { MUTED }));
    if active {
        chip.fill(ORANGE.alpha(0.12)).hover_fill(ORANGE.alpha(0.16))
    } else {
        chip
    }
}
/// The box of a switch, which says whether it is on.
fn switch_box(on: bool) -> El {
    let (word, ink, edge, lit) = if on {
        ("on", ORANGE, ORANGE, ORANGE)
    } else {
        ("off", MUTED, border_color(EDGE), INK)
    };
    el().size(44., 22.)
        .shrink_by(0.)
        .center()
        .fill(if on { ORANGE.alpha(0.12) } else { BG })
        .border(1., edge)
        .group_border(lit)
        .child(tiny(word).color(ink).group_color(lit))
        .a11y_hidden()
}
/// A switch alone, for a row that has other controls. Only the box is the target.
/// A setting has a row of its own: see `toggle`.
fn switch(
    key: impl Into<String>,
    name: impl Into<String>,
    on: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    el().key(key.into())
        .role("switch")
        .label(name.into())
        .checked(on)
        .focusable(true)
        .size(44., 28.)
        .shrink_by(0.)
        .center()
        .hover_group()
        .on_press(action)
        .child(switch_box(on))
}
/// A setting that is on or off: its name and the box. All of the row is the
/// target. It belongs in a card, as the rows of `settings_part` are. What it does
/// is only for a screen reader, as its description: the name has to say enough.
fn toggle(
    key: &str,
    name: &str,
    about: &str,
    on: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    toggle_with(key, name, about, None, on, action)
}
/// The same with what stands against the choice, if anything does, as a flag under the
/// name: `[ no saved preset open ]`. Like every flag on a control it is part of what a
/// screen reader calls it.
fn toggle_held(
    key: &str,
    name: &str,
    about: &str,
    state: Option<&str>,
    on: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let flag = state.map(|state| flag(state, MUTED).w_full().wrap());
    let row = toggle_with(key, name, about, flag, on, action);
    match state {
        Some(state) => row.label(format!("{name}, {state}")),
        None => row,
    }
}
/// The same with a `line` under the name, for what somebody has to know before they
/// choose. It is not read by itself, so the description has to say it as well.
fn toggle_with(
    key: &str,
    name: &str,
    about: &str,
    line: Option<El>,
    on: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    row()
        .key(key.to_owned())
        // To Windows a switch is only a button that stays down.
        .role("checkbox")
        .label(name.to_owned())
        .description(about.to_owned())
        .checked(on)
        .focusable(true)
        .w_full()
        .min_h(32.)
        .gap(16.)
        .center_y()
        .hover_group()
        .on_press(action)
        .child(
            col()
                .grow(1.)
                .min_w(0.)
                .gap(4.)
                .a11y_hidden()
                .child(
                    label(name)
                        .font(SETTING)
                        .text_case(TextCase::Lowercase)
                        .w_full()
                        .wrap(),
                )
                .children(line),
        )
        .child(switch_box(on))
}
/// A sentence under the name of a setting.
fn under(words: &str) -> El {
    label(words).font(CAPTION).color(MUTED).w_full().wrap()
}
/// `edit` only finds the text. Rune also calls it when focus comes and goes, so what
/// else a new text changes belongs in `on_input_change`.
fn field(key: &str, title: &str, model: &TextEdit, edit: fn(&mut State) -> &mut TextEdit) -> El {
    text_input(model, CODE)
        .key(key.to_owned())
        .label(title.to_owned())
        .single_line()
        .placeholder(title.to_lowercase(), DIM)
        .color(INK)
        .fill(BG)
        .h(32.)
        .px(10.)
        .py(7.)
        .border(1., border_color(EDGE))
        .on_edit(edit)
}
/// What scrolls, with the thumb that shows where it is: see `thumbed`.
fn scroll(key: &str) -> El {
    thumbed(
        col()
            .key(key.to_owned())
            .w_full()
            .grow(1.)
            .min_h(0.)
            .scroll(ScrollSpec::default()),
    )
}
/// Moves focus to the control keyed `key` and brings it into view. `Tx::focus`
/// by itself scrolls nothing, so the keyboard could be on something that cannot
/// be seen. Use this wherever code moves focus, with `tx.by_keys()` for `ring`.
/// `lists` are the lists around it that scroll by themselves, the outer one
/// first, for a control that is in one: Rune only scrolls the nearest.
fn focus_in_view(tx: &mut Tx, key: impl Into<String>, lists: &[&str], ring: bool) {
    let key = key.into();
    tx.focus(key.clone(), ring);
    for list in lists {
        tx.scroll_into_view(*list);
    }
    tx.scroll_into_view(key);
}

// The canvas gets the remaining space. At large text sizes the inspector
// takes the same column as the library, so neither panel covers a node.
pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    steady::begin(&s.steady);
    let strong = s.contrast || cx.system_increased_contrast();
    let _palette = ContrastScope::enter(strong);
    cx.focus_ring(
        if strong { 3. } else { 2. },
        1.,
        if strong { Color::WHITE } else { ORANGE },
    );
    cx.tab_into_view();
    cx.press_on_return();
    cx.reduced_motion(cx.system_reduced_motion());
    // The rail and the small header only have signs. Their names show for the
    // keyboard too, not only under a pointer.
    cx.help_look(help_look());
    cx.zoom(s.settings.preferences.ui_scale as f32 / 100.);
    MARCH.set(march(s, cx));
    blink(s, cx);
    let now = watched(s, cx).then(|| cx.wall_time());
    s.levels.draw(now, cx.env().scale);
    let root = window(s, cx);
    keep_blinking(cx);
    // The earliest wake counts, so a meter that falls beside moving cables
    // costs no frames of its own.
    if let Some(next) = s.levels.next() {
        cx.wake_at_wall_time(next);
    }
    // The last thing: it reads all that can be pressed.
    let zoom = s.settings.preferences.ui_scale as f32 / 100.;
    let (w, h) = cx.window_size();
    steady::guard(root, &s.steady, zoom, || {
        // A dialog has its own, over its pane.
        let open = s.dialog != Dialog::None;
        (!open).then(|| dialogs::shield(s, w, h)).flatten()
    })
}
/// How far a press can slip and still be a click for Rune: along either axis with a mouse,
/// and in all with a finger. What can be pressed as well as dragged is not dragged before
/// that, or one press would do both.
fn slip(d: &rune::Drag) -> f32 {
    if d.touch() {
        8.
    } else {
        4.
    }
}
/// Square and flat, on the popover fill with a hairline. One look has one face
/// for every tooltip, and most of them are the names of signs, so it is the
/// label's. What draws a name writes it in lowercase, as `tool` does.
fn help_look() -> HelpLook {
    HelpLook::system(true)
        .fill(BG)
        .ink(INK)
        .ring(1., border_color(EDGE))
        .radius(0.)
        .padding(8., 6.)
        .font(LABEL.lh(15.))
        .max_width(Some(260.))
        .on_focus(true)
}
/// From this width up, the sidebar and the inspector stand side by side.
/// Below it the inspector takes the sidebar's place.
const BESIDE: f32 = 1200.;
/// From this width up, both have their full width beside each other.
const WIDE: f32 = 1320.;
/// Below this width a panel is always the narrow one.
const SMALL: f32 = 770.;
/// How wide the sidebar and the inspector are in a window of this width, or
/// `None` for one that is not there.
pub(crate) fn panels(s: &State, w: f32) -> [Option<f32>; 2] {
    let inspect = s.inspecting();
    let side = s.sidebar && !(inspect && w < BESIDE);
    let narrow = w < SMALL || (side && inspect && w < WIDE);
    let [left, right] = if narrow { [236., 254.] } else { [284., 304.] };
    [side.then_some(left), inspect.then_some(right)]
}
pub(crate) use board::cable_handle;
#[cfg(feature = "inspection")]
pub(crate) use board::pretend_window;
/// A gain as it is printed below a fader and in the header.
fn gain_text(db: f64) -> String {
    // Never "-0.0", and no sign for what rounds to nothing.
    let db = (db * 10.).round() / 10. + 0.;
    match db {
        db if db <= -60. => "-∞ db".into(),
        db if db > 0. => format!("+{db:.1} db"),
        db => format!("{db:.1} db"),
    }
}
fn window(s: &State, cx: &mut Cx<State>) -> El {
    let (w, h) = cx.window_size();
    let first = s.first_run_at(cx);
    if s.opening.is_some() || first.is_some() {
        return dialogs::opening(s, first, w, h);
    }
    let [left, right] = panels(s, w);
    s.editor.room.set(crate::editor::Room {
        window: (w, h),
        panels: [left, right],
    });
    midi::bar::measure(s, cx);
    let rail = sidebar::RAIL + 1.;
    // Each with the hairline beside it.
    let [side, inspect] = [left, right].map(|panel| panel.map_or(0., |w| w + 1.));
    let title = 44.;
    let bottom = 30.;
    // No message takes any of this height: a fader may be in hand, or the
    // pointer on its way to a card, when one comes or goes.
    let height = (h - title - bottom - 2.).max(120.);
    // What the panels leave, however little. A panel that kept a width for the
    // canvas would have its own controls outside of a small window.
    let width = (w - rail - side - inspect).max(0.);
    let bar = || el().w(1.).h_full().fill(border_color(LINE)).a11y_hidden();
    let part = |part: El| guide::follows(s, part);
    // In-flight panel transitions can cover an already clickable row.
    // Preserve hover states, but never tween the canvas or its hit targets.
    let mut body = row()
        .key("workspace")
        .instant_changes()
        .w_full()
        .h(height)
        .shrink_by(0.)
        .child(part(sidebar::rail(s, w, height)))
        .child(bar());
    if let Some(side) = left {
        let side = sidebar::panel(s, side, height);
        body = body.child(part(side)).child(bar());
    }
    body = body.child(part(board::patch(s, width, height)));
    if let Some(right) = right {
        let inspector = inspector::panel(s, right, height, height);
        body = body.child(bar()).child(part(inspector));
    }
    // In a small window a panel may leave no board to lie on. The message is
    // below the body then, and what it covers of that can be scrolled to.
    if w < 533. || height < 260. {
        let area = col()
            .key("body-scroll")
            .w_full()
            .grow(1.)
            .min_h(0.)
            .scroll(ScrollSpec::default())
            .on_scroll_offset_state(move |s: &mut State, pos, tx: &mut Tx| {
                tx.live_only();
                s.notice_scroll
                    .body(title + 1., pos.offset[1], pos.viewport[1]);
                if pos.offset[1] > 0. {
                    // It would move back under the pointer if the message went.
                    s.notice_expiry = None;
                }
            })
            .child(body);
        // `scroll` would have it below the body, which fills all of this.
        body = thumbed(area);
    }
    let told = !s.message.is_empty() && s.dialog == Dialog::None;
    let place = chrome::notice_place(s, width, height);
    let [below, over] = [place.is_none(), place.is_some()].map(|here| told && here);
    let most = (height * 0.55).min(height - left.map_or(0., |_| sidebar::kept(s, height)));
    // First, because the strip has more of the guide where there is no room for its card.
    let guide = guide::layer(s, cx, w, h);
    let root = col()
        .key("patchtray")
        .size(w, h)
        .fill(BG)
        .instant_changes()
        .on_any_press(State::pointer_down)
        .child(part(chrome::title(s, w, title)))
        .child(rule())
        .child(body)
        .child(rule())
        .children(below.then(|| chrome::notice(s, w, most, false)))
        .children(place.filter(|_| over).map(|[x, y, width, height]| {
            // It has the height of its words, and grows upwards.
            col()
                .absolute(rail + side + x, title + 1. + y)
                .size(width, height)
                .justify_end()
                .items_start()
                .child(chrome::notice(s, width, height, true))
        }))
        .child(chrome::status(
            s,
            w,
            bottom,
            left.is_some() && sidebar::levels_shown(s, height),
            s.guide.shown.alone(),
        ));
    if s.session.replacing {
        return root.child(dialogs::loading(s, w, h));
    }
    let root = root.children(guide);
    let root = if s.learning() {
        root.child(midi::bar::layer(s, w, h))
    } else if s.dialog != Dialog::None {
        root.child(dialogs::overlay(s, w, h))
            .children(guide::over(s, cx, w, h))
    } else {
        root.children(board::second_press(s, cx, [rail + side, title + 1.], width))
    };
    root.children(menu::layer(s, cx, w, h))
}

fn glyph(path: &str, size: f32, ink: Color) -> El {
    canvas(
        Shape::new()
            .stroke_svg(path, 1.5, LineCap::Square, ink)
            .view_box(24., 24.),
    )
    .size(size, size)
    .a11y_hidden()
}
/// The width of a `tool` that is a character: `[ × ]` and a little room.
const SIGN: f32 = 36.;
/// A small command. The few the manual writes as a character read that way,
/// in brackets, and are `SIGN` wide. The others keep a drawn sign.
fn tool(key: &str, name: &str, path: &str, action: impl Fn(&mut State) + 'static) -> El {
    let sign = match path {
        CLOSE => Some("×"),
        PLUS => Some("+"),
        MINUS => Some("-"),
        MORE => Some("…"),
        _ => None,
    };
    let tool = control(key, name, action)
        // The same words as its name, so a screen reader needs them once.
        .help(drawn(name).to_lowercase())
        .description("")
        .size(if sign.is_some() { SIGN } else { 28. }, 28.)
        .px(0.)
        .border(1., Color::TRANSPARENT);
    match sign {
        Some(sign) => tool.child(mono(format!("[ {sign} ]")).group_color(INK).a11y_hidden()),
        None => tool.child(glyph(path, 16., MUTED)),
    }
}
fn divider() -> El {
    el().w(1.).h(16.).fill(border_color(LINE)).a11y_hidden()
}
const CLOSE: &str = "M6 6 L18 18 M18 6 L6 18";
const REMOVE: &str = "M4 7 H20 M9 7 V4 H15 V7 M6 7 L7 20 H17 L18 7 M10 10 V17 M14 10 V17";
const PLUS: &str = "M5 12 H19 M12 5 V19";
const MINUS: &str = "M5 12 H19";
const EDIT: &str = "M4 20 L5 15 L16 4 L20 8 L9 19 Z M13 7 L17 11";
const SAVE: &str = "M4 4 H16 L20 8 V20 H4 Z M8 4 V10 H15 V4 M8 20 V14 H16 V20";
const PLUG: &str = "M5 4 V10 M13 4 V10 M3 10 H15 V12 Q15 17 9 17 Q3 17 3 12 Z M9 17 V20 H21 V16";
const ROUTE: &str =
    "M5 5 H13 Q18 5 18 11 V19 M14 15 L18 19 L22 15 M3 3 H7 V7 H3 Z M6 13 V20 M3 17 H9";
const PREFERENCES:&str="M4 6 H8 M12 6 H20 M4 12 H14 M18 12 H20 M4 18 H6 M10 18 H20 M8 4 H12 V8 H8 Z M14 10 H18 V14 H14 Z M6 16 H10 V20 H6 Z";

/// The frame of a `state` without its light, for one that has more beside that. An
/// empty list has the hairline of the cards around it: it is nothing to look at.
fn framed(ink: Color) -> El {
    let edge = if ink == MUTED {
        border_color(LINE)
    } else {
        ink.alpha(if STRONG.get() { 1. } else { 0.5 })
    };
    col()
        .w_full()
        .gap(8.)
        .padding(16.)
        .items_start()
        .fill(BG)
        .border(1., edge)
}
/// `▸ title` with a line below it, past the sign, for what somebody has to know before
/// they use what is under it. Both are drawn in lowercase.
fn intro(title: &str, fact: &str) -> El {
    let line = under(fact).text_case(TextCase::Lowercase).pl(COLUMN + 8.);
    col().w_full().gap(4.).child(lead(title)).child(line)
}
/// The words of a line that are drawn in lowercase: all but the names. A name has
/// a capital or a digit after its first letter, as in ASIO, VoiceMeeter or
/// Ctrl+O. Neighbours that are small are one range.
fn small_words(line: &str) -> Vec<std::ops::Range<usize>> {
    let mut small: Vec<std::ops::Range<usize>> = Vec::new();
    let mut start = 0;
    for word in line.split_inclusive(' ') {
        let end = start + word.len();
        let mut letters = word.chars().filter(|c| c.is_alphanumeric());
        let first = letters.next().is_some_and(char::is_uppercase);
        let named = first && letters.any(|c| c.is_uppercase() || c.is_ascii_digit());
        match small.last_mut().filter(|last| last.end == start) {
            _ if named => {}
            Some(last) => last.end = end,
            None => small.push(start..end),
        }
        start = end;
    }
    small
}
/// How wide the thumb of a list is.
const THUMB: f32 = 6.;
/// Where the thumb is on the right edge of what scrolls, from its top. It has no
/// size where nothing is hidden.
fn thumb([offset, max, view]: [f32; 3]) -> [f32; 2] {
    if max < 1. || view <= 0. {
        return [0.; 2];
    }
    let long = (view * view / (view + max)).max(24.).min(view);
    [(view - long) * (offset / max).clamp(0., 1.), long]
}
fn thumb_sign(at: &rune::Live<[f32; 4]>) -> El {
    el().key("thumb")
        .absolute(0., 0.)
        .size(0., 0.)
        .live_rect(at)
        .fill(Color::WHITE.alpha(0.12))
        .a11y_hidden()
        .inert()
}
/// Draws the old thumb on an area that scrolls while something of it is hidden,
/// also at rest: a page can end between two lines, and look as if that were all.
/// It is in the margin that the area has at its right, so nothing makes room for
/// it, and only scrolling moves it. `scroll` has it already.
fn thumbed(area: El) -> El {
    let place = rune::Live::new([0.; 4]);
    let sign = thumb_sign(&place);
    // It is one of the things that scroll, so it goes along with the page.
    area.chain_scroll_offset(move |at| {
        let [y, long] = thumb([at.offset[1], at.max[1], at.viewport[1]]);
        let wide = if long > 0. { THUMB } else { 0. };
        place.set([at.viewport[0] - THUMB, at.offset[1] + y, wide, long]);
    })
    .child(sign)
}
/// The same for a list whose rows go to its edge. The thumb is beside it, in the
/// space there. Give it the place of the list.
fn thumb_beside(list: El) -> El {
    let place = rune::Live::new([0.; 4]);
    let sign = thumb_sign(&place);
    let list = list.chain_scroll_offset(move |at| {
        let [y, long] = thumb([at.offset[1], at.max[1], at.viewport[1]]);
        let wide = if long > 0. { THUMB } else { 0. };
        place.set([at.viewport[0] + 3., y, wide, long]);
    });
    col().w_full().min_h(0.).child(list).child(sign)
}
const MORE: &str = "M5 12 H6 M11 12 H12 M17 12 H18";
/// Which way an `arrowhead` points.
#[derive(Clone, Copy)]
enum Turn {
    Left,
    Down,
    Up,
}
/// The head of an arrow, filled, with a notch in its back: one outline, turned.
fn arrowhead(turn: Turn, size: f32, ink: Color) -> El {
    let points = [[0., 8.5], [8.5, -7.], [0., -2.5], [-8.5, -7.]].map(|[x, y]| match turn {
        Turn::Down => [12. + x, 12. + y],
        Turn::Up => [12. - x, 12. - y],
        Turn::Left => [12. - y, 12. + x],
    });
    canvas(Shape::new().fill(points, ink).view_box(24., 24.))
        .size(size, size)
        .a11y_hidden()
}
/// Our own words as the design writes them, `plugin` and `db`. What assistive
/// technology gets keeps the usual spelling. A path is not made of our words.
fn drawn(words: &str) -> String {
    let edge = |c: char| !c.is_alphanumeric() && !"\\/".contains(c);
    let words = words.split_inclusive(char::is_whitespace);
    let ours = words.map(|word| {
        let bare = word.trim_matches(edge);
        let rest = ["plug-in", "Plug-in"]
            .iter()
            .find_map(|it| bare.strip_prefix(it));
        match rest {
            // The last is that of `plug-in(s)`.
            Some("" | "s" | "'s" | "’s" | "(s") => word.replace("lug-in", "lugin"),
            None if bare == "dB" => word.replace("dB", "db"),
            _ => word.to_owned(),
        }
    });
    ours.collect()
}
/// A tooltip in that spelling, and what assistive technology gets of it.
fn tip(control: El, words: &str) -> El {
    control.help(drawn(words)).description(words)
}
