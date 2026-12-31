//! The six controls on a plug-in's card, in three rows of two: the current
//! parameter page, drawn as the manual's knobs, segments, on/off boxes and
//! meters. Orange is what the user sets, green is what the plug-in reports.
//!
//! The grid is an overlay on the card, not a part of its button. A control
//! keeps its own presses, drags and keys. Blank slots, meters and controls
//! that are off let the pointer through, so the card can still be selected
//! and moved there. The wheel always belongs to the board: panning across a
//! card must never change a sound.
use super::{board::type_at, *};
use crate::{
    graph::Node,
    mapping::Target,
    pages::{View, SLOTS},
    parameters::{Param, Phase as ParamPhase, Taper, Widget},
};
use rune::{
    memo, Cursor, Drag, Key, KeyEvent, Orientation, Phase, PopupItem, PopupMenu, StrokeStyle,
    TextCase,
};
use std::rc::Rc;

const COLUMNS: usize = 2;
/// The size of the grid and the space between two controls, at a zoom of one.
const GRID: [f32; 2] = [308., 284.];
const GAP: f32 = 16.;
/// Pointer travel for the whole range, and with Shift held.
const TRAVEL: f32 = 150.;
const FINE_TRAVEL: f32 = 1500.;
/// Travel that is still a click, as in Rune.
const SLOP: f32 = 4.;
/// Selectors with more positions than this are drawn as a knob with a tick for
/// each, because the segments of a strip would be too narrow to tell apart.
const MAX_SEGMENTS: u32 = 6;
/// And with more than this as a plain knob.
const MAX_TICKS: u32 = 12;
/// Longer lists only open from the control itself, not from its context menu.
const MENU_OPTIONS: usize = 16;

/// The parameter is part of the key, so turning a page ends a drag instead of
/// letting it carry on with another parameter.
fn key(node: &str, slot: usize, param: u32) -> String {
    format!("knob-{node}-{slot}-{param}")
}

/// How large one control is, at a zoom of one.
fn cell() -> [f32; 2] {
    let share = |size: f32, count: usize| (size - GAP * (count - 1) as f32) / count as f32;
    [share(GRID[0], COLUMNS), share(GRID[1], SLOTS / COLUMNS)]
}
/// Where the grid has the control of a parameter at this zoom: its left, top,
/// width and height. None if it is on another page, or not loaded yet.
pub(super) fn place(s: &State, n: &Node, param: u32, z: f32) -> Option<[f32; 4]> {
    let view = View::new(n, &s.params);
    let slot = view.grid().iter().position(|id| *id == Some(param))?;
    let ([w, h], known) = (cell(), waiting(s, n, &view).is_none());
    let [column, line] = [slot % COLUMNS, slot / COLUMNS].map(|at| at as f32);
    known.then(|| [column * (w + GAP), line * (h + GAP), w, h].map(|part| part * z))
}

pub(super) fn grid(s: &State, n: &Node, z: f32) -> El {
    let view = View::new(n, &s.params);
    let ([w, h], gap) = (GRID.map(|size| size * z), GAP * z);
    let mut root = col()
        .key(format!("knobs-{}", n.id))
        .size(w, h)
        .gap(gap)
        .role("group")
        .label(format!(
            "{} controls, page {} of {}",
            n.name,
            view.page + 1,
            view.grids.len()
        ));
    if let Some(message) = waiting(s, n, &view) {
        let id = n.id.clone();
        let failed = s.params.phase(&n.id) == ParamPhase::Failed;
        return root
            .center()
            .gap(8. * z)
            .child(
                // "plugin" is for the eye, like the lowercase.
                mono(message.replace("lug-in", "lugin"))
                    .a11y_value(message)
                    .text_case(TextCase::Lowercase)
                    .font(type_at(z))
                    .max_w(w)
                    .truncate(),
            )
            .children(failed.then(|| {
                button(format!("retry-knobs-{}", n.id), "retry", move |s| {
                    s.params.retry(&id)
                })
                .label(format!("Retry loading the controls of {}", n.name))
                .focus_return("fit")
                .off(!s.running() || s.busy())
            }));
    }
    let [cw, ch] = cell().map(|size| size * z);
    for line in 0..SLOTS / COLUMNS {
        let cells = (0..COLUMNS).map(|column| {
            let slot = line * COLUMNS + column;
            let Some(id) = view.grid()[slot] else {
                return el()
                    .size(cw, ch)
                    .center()
                    .a11y_hidden()
                    .child(el().size(12. * z, 1.).fill(border_color(LINE)));
            };
            let Some(p) = s.params.param(&n.id, id) else {
                return col()
                    .key(key(&n.id, slot, id))
                    .size(cw, ch)
                    .center()
                    .role("group")
                    .label(format!("Slot {}, missing from the plug-in", slot + 1))
                    .child(
                        mono("missing")
                            .font(type_at(z))
                            .color(DANGER)
                            .max_w(cw)
                            .truncate()
                            .a11y_hidden(),
                    );
            };
            // Presets may repeat a control, and plug-ins repeat names.
            let repeated = view.grid().iter().enumerate().any(|(other, id)| {
                other != slot
                    && id
                        .and_then(|id| s.params.param(&n.id, id))
                        .is_some_and(|o| o.name == p.name)
            });
            // What is drawn is said too, so that one can ask for it by that.
            let (mut name, short) = (p.name.clone(), p.short_name.trim());
            if !name.to_lowercase().contains(&short.to_lowercase()) {
                name = format!("{name}, {short}");
            }
            if repeated {
                name = format!("{name}, slot {}", slot + 1);
            }
            knob(s, n, p, key(&n.id, slot, id), name, (cw, ch, z))
        });
        root = root.child(row().w_full().h(ch).gap(gap).children(cells));
    }
    root
}

/// Why there is nothing to draw yet, if so.
fn waiting(s: &State, n: &Node, view: &View) -> Option<&'static str> {
    let ready = s.params.phase(&n.id) == ParamPhase::Ready;
    if ready {
        let bare = !view.custom[view.page] && view.grid().iter().all(Option::is_none);
        return bare.then_some("No exposed controls");
    }
    Some(if !board::loads(s, n) {
        // Above it are the state in red and what to do about it.
        "Plug-in not loaded"
    } else if s.params.phase(&n.id) == ParamPhase::Failed {
        "Controls unavailable"
    } else if !s.running() {
        "Start audio to load"
    } else if s.session.changed && !s.busy() {
        "Not live yet"
    } else {
        "Loading controls…"
    })
}

/// Whether a MIDI control turns this parameter. This reads the mappings as the
/// document has them: a frame asks for a few controls, a patch has a few
/// mappings, and nothing has to be kept up to date. A record that the list of
/// mappings cannot read does not count. It is only read in full if it is this
/// parameter's.
pub(super) fn mapped(s: &State, node: &str, param: u32) -> bool {
    let graph = &s.editor.graph;
    let records = graph.metadata("midi_control_bindings");
    records
        .and_then(|records| records.as_array())
        .into_iter()
        .flatten()
        .any(|record| {
            let target = &record["target"];
            record.get("enabled").is_none_or(|on| *on == true)
                && target["type"] == "node_param"
                && target["node_id"] == node
                && target["param_id"] == param
                && record["id"]
                    .as_str()
                    .is_some_and(|id| crate::mapping::target_of(graph, id).is_some())
        })
}

fn knob(
    s: &State,
    n: &Node,
    p: &Param,
    key: String,
    name: String,
    (w, h, z): (f32, f32, f32),
) -> El {
    let live = s.running() && board::loads(s, n);
    // Short pauses keep the focus and swallow presses: a drag that begins while
    // the route is being applied must not move the card instead.
    let hold = s.busy() || s.session.changed;
    // A failed effect keeps its settings but no longer measures anything.
    let measuring = live && !s.dropped_out(n);
    let lit = measuring && !n.muted && !n.bypassed;
    let (pid, size) = (p.id, 48. * z);

    let level = s
        .levels
        .plugin_meters(&n.id)
        .iter()
        .find(|m| m.param_id == pid)
        .filter(|_| p.read_only());
    let value = level.map_or(p.value, |m| m.value);
    let text: String = match level {
        _ if p.read_only() && !measuring => "—".into(),
        Some(m) if !m.display.trim().is_empty() => measured(&m.display, &p.unit),
        _ => reading(p),
    };
    let known = measuring || !p.read_only();
    let bipolar = p.taper == Taper::Bipolar;
    let (toggle, stops) = (is_toggle(p), stops(p));
    let version = (
        value.to_bits(),
        size.to_bits(),
        stops,
        bipolar,
        toggle,
        p.read_only(),
        known,
        (lit, STRONG.get()),
    );
    let face = memo(format!("face-{key}"), version, || {
        let boxed = if p.read_only() {
            gauge(if known { value as f32 } else { 0. }, lit, z)
        } else if toggle {
            on_off(value >= 0.5, lit, z)
        } else if (1..=MAX_SEGMENTS).contains(&stops) {
            positions(value as f32, stops, lit, z)
        } else {
            let shape = dial(value as f32, stops, bipolar, lit, z);
            return canvas(shape.view_box(48., 48.))
                .size(size, size)
                .a11y_hidden();
        };
        plaque(z).child(boxed)
    });
    let caption = if p.short_name.trim().is_empty() {
        &p.name
    } else {
        &p.short_name
    };
    // The box of a switch already says on or off. A plug-in's own word for it,
    // such as "Slow", goes where the other controls have their value.
    let said = toggle && ["on", "off"].contains(&text.to_lowercase().as_str());
    let under = if said { String::new() } else { text.clone() };
    let mapped = mapped(s, &n.id, pid);
    let mark = mapped.then(|| midi::mark(s, &n.id, pid));
    let room = if mapped { w - 8. * z } else { w };
    let mut cell = col()
        .key(key.clone())
        .size(w, h)
        .center()
        .gap(2. * z)
        .label(name)
        // Not the card: on that, a press of Delete that was meant for the knob
        // would remove the effect.
        .focus_return("fit")
        .child(face)
        .child(
            row()
                .max_w(w)
                .gap(4. * z)
                .center_y()
                .a11y_hidden()
                .children(mark.map(|(ink, _)| led(4. * z, ink)))
                .child(
                    mono(caption.to_lowercase())
                        .font(type_at(z))
                        .max_w(room)
                        .truncate(),
                ),
        )
        .child(
            mono(under)
                .font(type_at(z))
                .color(INK)
                .max_w(w)
                .truncate()
                .a11y_hidden(),
        )
        .help(format!(
            "{}  ·  {text}{}",
            p.name,
            mark.map_or(String::new(), |(_, says)| format!("  ·  {says}"))
        ));

    if p.read_only() {
        return cell
            .role("meter")
            .read_only(true)
            .orientation(Orientation::Vertical)
            .range_value(if known { value } else { f64::NAN }, 0., 1.)
            .a11y_value(if known { text } else { "No reading".into() })
            .opacity(if measuring { 1. } else { 0.54 });
    }
    cell = if toggle {
        cell.role("switch").checked(value >= 0.5).a11y_value(text)
    } else {
        cell.role("slider")
            .orientation(Orientation::Vertical)
            .range_value(value, 0., 1.)
            .range_step(step(p))
            .a11y_value(text)
    };
    if !live {
        return cell.off(true);
    }

    let id: Rc<str> = Rc::from(n.id.as_str());
    let (keys, menu, knob) = (id.clone(), id.clone(), key.clone());
    let source = mark.map_or(String::new(), |(_, says)| format!("{says}. "));
    cell = cell
        .focusable(true)
        .hover_fill(RAISED)
        .on_key(move |s: &mut State, event: &KeyEvent, _| stroke(s, &keys, pid, event))
        .on_secondary_press(move |s: &mut State, at, tx| {
            if let Some(items) = context(s, &menu, pid) {
                menu::offer(tx, items, at, pick(knob.clone(), menu.clone(), pid));
            }
        });
    cell = if toggle {
        cell.cursor(Cursor::Pointer)
            .description(format!("{source}Press to switch. Delete resets."))
            .on_press(move |s: &mut State| {
                let on = s.params.param(&id, pid).is_some_and(|p| p.value >= 0.5);
                set(s, &id, pid, if on { 0. } else { 1. });
            })
    } else {
        let (steps, exact, drag) = (id.clone(), id.clone(), id.clone());
        let range = if p.min_display.is_empty() || p.max_display.is_empty() {
            String::new()
        } else {
            format!("{} to {}. ", p.min_display, p.max_display)
        };
        let choices = p.options.len();
        let hint = if choices > 1 {
            format!("{source}Press to choose from {choices} options, or drag up or down. Delete resets.")
        } else {
            format!(
                "{source}{range}Drag up or down, with Shift for fine steps. Double-click or Delete resets."
            )
        };
        cell = cell
            .cursor(Cursor::ResizeNs)
            .touch_drags_at_once()
            .description(hint)
            .on_step(move |s: &mut State, count, _| nudge(s, &steps, pid, f64::from(count)))
            .on_set_value(move |s: &mut State, value, _| set(s, &exact, pid, value))
            .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
                turn(s, d, tx.mods().shift, &drag, pid)
            });
        if choices > 1 {
            cell.on_press(move |s: &mut State, tx: &mut Tx| {
                if let Some(p) = s.params.param(&id, pid) {
                    let pick = pick(key.clone(), id.clone(), pid);
                    menu::offer(tx, options(p), key.clone(), pick);
                }
            })
        } else {
            cell.on_double_press(move |s: &mut State| reset(s, &id, pid))
        }
    };
    if hold {
        cell = cell
            .aria_disabled(true)
            .opacity(if s.busy() { 1. } else { 0.7 });
    }
    cell
}

fn is_toggle(p: &Param) -> bool {
    p.widget == Widget::Toggle || p.steps == 1
}

/// Distance between the ends in positions, zero for a continuous control.
fn stops(p: &Param) -> u32 {
    if p.steps > 0 {
        p.steps
    } else {
        p.options.len().saturating_sub(1) as u32
    }
}

fn step(p: &Param) -> f64 {
    if is_toggle(p) {
        1.
    } else {
        match stops(p) {
            0 => 0.01,
            stops => 1. / f64::from(stops),
        }
    }
}

/// Text for a value the plug-in measured. It may send a raw number.
fn measured(display: &str, unit: &str) -> String {
    match display.trim().parse::<f64>() {
        Ok(number) if number.is_finite() => {
            if unit.is_empty() {
                format!("{number:.1}")
            } else {
                format!("{number:.1} {unit}")
            }
        }
        _ => display.trim().to_owned(),
    }
}

fn reading(p: &Param) -> String {
    let option = p
        .selected_option()
        .and_then(|i| p.options.get(i))
        .filter(|o| !o.trim().is_empty());
    option.cloned().or_else(|| p.text()).unwrap_or_else(|| {
        if !is_toggle(p) {
            format!("{:.1}%", p.value * 100.)
        } else if p.value >= 0.5 {
            "on".into()
        } else {
            "off".into()
        }
    })
}

/// Every edit ends here. Repeats of the same value are dropped, so holding a
/// selector still neither marks the patch as edited nor floods the engine.
fn set(s: &mut State, id: &str, param: u32, value: f64) {
    let Some(p) = s.params.param(id, param) else {
        return;
    };
    let mut value = value.clamp(0., 1.);
    if p.steps > 0 {
        value = (value * f64::from(p.steps)).round() / f64::from(p.steps);
    }
    if (value - p.value).abs() > 1e-9 {
        s.adjust(id, param, value);
    }
}

fn nudge(s: &mut State, id: &str, param: u32, count: f64) {
    if let Some(value) = s.params.param(id, param).map(|p| p.value + step(p) * count) {
        set(s, id, param, value);
    }
}

fn reset(s: &mut State, id: &str, param: u32) {
    if let Some(value) = s.params.param(id, param).map(|p| p.default) {
        set(s, id, param, value);
    }
}

/// Takes the keys that turn a control even while it is held, because the
/// board would nudge or delete the selected card with them.
fn stroke(s: &mut State, id: &str, param: u32, event: &KeyEvent) -> bool {
    let m = event.mods;
    if m.ctrl || m.cmd || m.alt || m.logo {
        return false;
    }
    let Some(p) = s.params.param(id, param) else {
        return false;
    };
    let continuous = stops(p) == 0 && !is_toggle(p);
    let small = if continuous && m.shift { 0.1 } else { 1. };
    let large = if continuous {
        10.
    } else {
        f64::from(stops(p).div_ceil(10).max(1))
    };
    match event.key {
        Key::Left | Key::Down => nudge(s, id, param, -small),
        Key::Right | Key::Up => nudge(s, id, param, small),
        Key::PageDown => nudge(s, id, param, -large),
        Key::PageUp => nudge(s, id, param, large),
        Key::Home => set(s, id, param, 0.),
        Key::End => set(s, id, param, 1.),
        Key::Delete | Key::Backspace => reset(s, id, param),
        _ => return false,
    }
    true
}

/// Up is more. Only the travel since the last move counts, so Shift can be
/// pressed or released on the way without a jump.
fn turn(s: &mut State, d: &mut Drag, fine: bool, id: &str, param: u32) {
    // Where it started, where it is, the last travel, and whether it moved.
    let [start, at, last, moved] = d.data_rect;
    match d.phase {
        Phase::Down => {
            let value = s.params.param(id, param).map_or(0., |p| p.value as f32);
            d.data_rect = [value, value, 0., 0.];
        }
        Phase::Move => {
            if moved == 0. && d.dy.abs() <= SLOP {
                return;
            }
            let Some(p) = s.params.param(id, param) else {
                return;
            };
            let last = if moved == 0. {
                SLOP.copysign(d.dy)
            } else {
                last
            };
            // Long lists get more travel, so each option can be hit.
            let travel = match stops(p) {
                0 if fine => FINE_TRAVEL,
                stops => (stops as f32 * 6.).clamp(TRAVEL, 600.),
            };
            let at = (at + (last - d.dy) / travel).clamp(0., 1.);
            d.data_rect = [start, at, d.dy, 1.];
            set(s, id, param, f64::from(at));
        }
        Phase::Up => {
            if d.cancelled() && moved != 0. {
                set(s, id, param, f64::from(start));
            }
        }
    }
}

fn options(p: &Param) -> PopupMenu {
    let selected = p.selected_option();
    p.options
        .iter()
        .enumerate()
        .fold(menu::titled(&*p.name), |menu, (i, option)| {
            let title = if option.trim().is_empty() {
                format!("Option {}", i + 1)
            } else {
                option.clone()
            };
            menu.item(PopupItem::new(i.to_string(), title).checked(selected == Some(i)))
        })
}

fn context(s: &State, id: &str, param: u32) -> Option<PopupMenu> {
    let p = s.params.param(id, param)?;
    let menu = if (2..=MENU_OPTIONS).contains(&p.options.len()) {
        options(p).separator()
    } else {
        menu::titled(&*p.name)
    };
    Some(
        menu.item(PopupItem::new("reset", "Reset to default"))
            .item(PopupItem::new("learn", "MIDI learn…").enabled(p.eligible() && p.automatable())),
    )
}

fn pick(
    knob: String,
    id: Rc<str>,
    param: u32,
) -> impl FnOnce(&mut State, Option<&str>, &mut Tx) + 'static {
    move |s: &mut State, choice: Option<&str>, tx: &mut Tx| match choice {
        Some("reset") => reset(s, &id, param),
        Some("learn") => {
            // The bar gives focus back to what had it. A right click moves none.
            tx.focus(knob, false);
            s.learn_target(Target::param(id.to_string(), param));
        }
        Some(index) => {
            let value = index
                .parse::<usize>()
                .ok()
                .and_then(|i| s.params.param(&id, param)?.option_value(i));
            if let Some(value) = value {
                set(s, &id, param, value);
            }
        }
        None => {}
    }
}

/// The colour of a value the user has set. An effect that is bypassed, muted or
/// not running keeps its settings, but they do nothing.
pub(super) fn set_ink(lit: bool) -> Color {
    if lit {
        ORANGE
    } else if STRONG.get() {
        INK
    } else {
        MUTED
    }
}

/// The part of a dial that is not set.
const TRACK: Color = color(0x1a1a1a);
fn track() -> Color {
    if STRONG.get() {
        EDGE
    } else {
        TRACK
    }
}

/// The dials are drawn in a box of 48 by 48. A dial turns 270 degrees and leaves
/// its gap at the bottom.
///
/// Rune stretches the points of a box to the size on the card, but not the radius of
/// a corner nor the width of a line. So those are times `ratio`, that size over 48,
/// but for the ring of the face, which is a hairline at every size.
fn dial(value: f32, stops: u32, bipolar: bool, lit: bool, ratio: f32) -> Shape {
    let ink = set_ink(lit);
    let angle = |v: f32| (135. + 270. * v).to_radians();
    let at = |v: f32, r: f32| [24. + r * angle(v).cos(), 24. + r * angle(v).sin()];
    let mut shape = Shape::new();
    if (1..=MAX_TICKS).contains(&stops) {
        let selected = (value * stops as f32).round() as u32;
        for i in 0..=stops {
            let (v, on) = (i as f32 / stops as f32, i == selected);
            shape = shape.line(
                at(v, if on { 17.5 } else { 19. }),
                at(v, 21.75),
                if on { 3.5 } else { 2. } * ratio,
                LineCap::Butt,
                if on { ink } else { border_color(EDGE) },
            );
        }
    } else {
        let arc = |from: f32, to: f32| Path::arc([24., 24.], 20., angle(from), angle(to));
        // As one filled outline. `stroke_path` draws a piece for each bit of the
        // curve, and thin seams show between them.
        let flat = StrokeStyle::new().with_cap(LineCap::Butt);
        shape = shape.stroke_path_styled(&arc(0., 1.), 3.5 * ratio, &flat, track());
        let from = if bipolar { 0.5 } else { 0. };
        if (value - from).abs() > 0.002 {
            let set = arc(from.min(value), from.max(value));
            shape = shape.stroke_path_styled(&set, 3.5 * ratio, &flat, ink);
        }
    }
    // Not two boxes: Rune puts the edges of a box on whole pixels, and where two edges
    // fell on the same one, that side of the ring was gone.
    let ring = circle(16. - 0.5 / ratio);
    shape
        .fill_path(&ring, SURFACE)
        .stroke_path_styled(&ring, 1., &StrokeStyle::new(), border_color(LINE))
        .line(
            [24., 24.],
            at(value, 16.),
            1.75 * ratio,
            LineCap::Round,
            INK,
        )
        .rounded_rect([22.5, 22.5, 3., 3.], 1.5 * ratio, ink)
}

/// A circle round the middle of a dial. It is closed, and no point is in it twice, as
/// the first one of `Path::arc` would be: there is no start to be seen.
fn circle(radius: f32) -> Path {
    let at = |step: u8| {
        let angle = (f32::from(step) * 5.).to_radians();
        [24. + radius * angle.cos(), 24. + radius * angle.sin()]
    };
    Path::new().polygon((0..72).map(at).collect::<Vec<_>>())
}

/// The place of a box among dials, so that the names below stay in line.
fn plaque(z: f32) -> El {
    col().size(56. * z, 48. * z).center().a11y_hidden()
}

fn on_off(on: bool, lit: bool, z: f32) -> El {
    let ink = set_ink(lit);
    let (w, h) = (52. * z, 24. * z);
    let tint = if on && lit {
        ORANGE.alpha(0.07)
    } else {
        Color::TRANSPARENT
    };
    // The tint lies on the box, not on the card, whose own fill varies.
    el().size(w, h).fill(BG).child(
        el().size(w, h)
            .center()
            .border(1., if on { ink } else { border_color(EDGE) })
            .fill(tint)
            .child(
                mono(if on { "on" } else { "off" })
                    .font(type_at(z))
                    .color(if on { ink } else { MUTED }),
            ),
    )
}

/// One cell for each position, as in the manual's segmented control. The name
/// of the chosen one is under it, where a dial has its value.
fn positions(value: f32, stops: u32, lit: bool, z: f32) -> El {
    let edge = border_color(EDGE);
    let selected = (value * stops as f32).round() as u32;
    let mut strip = row()
        .size(52. * z, 18. * z)
        .border(1., edge)
        .padding(1.)
        .fill(BG);
    for i in 0..=stops {
        if i > 0 {
            strip = strip.child(el().w(1.).h_full().fill(edge));
        }
        let cell = el().h_full().grow(1.);
        strip = strip.child(if i == selected {
            cell.fill(set_ink(lit))
        } else {
            cell
        });
    }
    strip
}

/// A level the plug-in measures: a framed column with marks at the quarters. The frame
/// and the marks are hairlines, and nothing in the frame lies on it.
fn gauge(value: f32, lit: bool, z: f32) -> El {
    let ([w, h], value) = ([14. * z, 44. * z], value.clamp(0., 1.));
    // How far down a level is, and what the bar leaves at its sides.
    let (down, gap) = (|at: f32| 1. + (h - 2.) * (1. - at), z.max(1.));
    let bar = el()
        .absolute(1. + gap, down(value))
        .size(w - 2. * (1. + gap), (h - 2.) * value)
        .fill(if lit { GREEN } else { set_ink(false) });
    let marks = [0.25, 0.5, 0.75].map(|at| {
        el().absolute(1., down(at))
            .size(w - 2., 1.)
            .fill(border_color(LINE))
    });
    el().size(w, h)
        .border(1., border_color(EDGE))
        .fill(BG)
        .child(bar)
        .children(marks)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::pages::fixture;
    use rune::{App, AppSpec, Env, Mods, PhysicalInput, Runtime};

    const SHIFT: Mods = Mods {
        shift: true,
        cmd: false,
        alt: false,
        ctrl: false,
        logo: false,
    };

    /// The overlay as the board places it: beside its card, not inside it.
    fn stage(s: &State, cx: &mut Cx<State>) -> El {
        cx.press_on_return();
        let n = s.paged_node().expect("a plug-in");
        let z = s.editor.camera.zoom;
        let (x, y) = (20. + s.editor.camera.x, 20. + s.editor.camera.y);
        el().key("board")
            .size(STAGE.0, STAGE.1)
            .fill(BG)
            .role("group")
            .label("Board")
            .on_wheel(|s: &mut State, _, _| {
                s.message = "scrolled".into();
                true
            })
            .child(
                el().key("card")
                    .absolute(x, y)
                    .size(340. * z, 384. * z)
                    .fill(SURFACE)
                    .role("button")
                    .label("Card")
                    .focusable(true)
                    .on_press(|s: &mut State| s.message = "pressed".into())
                    .on_drag(|s: &mut State, d: &mut Drag, _| {
                        if d.phase == Phase::Move {
                            s.message = "dragged".into();
                        }
                    }),
            )
            .child(el().absolute(x + 16. * z, y + 52. * z).child(grid(s, n, z)))
    }
    /// Room for a card at 200%.
    const STAGE: (f32, f32) = (720., 810.);

    /// Ten controls at 50%, on a running engine that is not there.
    fn driver(scene: impl Fn(&mut State) + 'static) -> Runtime<State> {
        let app = App::new(AppSpec {
            on_key: Some(State::key_down),
            ..AppSpec::new("PatchTray knob tests", STAGE, State::default, stage)
        })
        .init(move || {
            let mut s = State::default();
            fixture::open(&mut s, 10);
            s.dialog = Dialog::None;
            s.session.running = true;
            s.editor.camera.zoom = 1.;
            scene(&mut s);
            s.message.clear();
            s
        });
        let mut rt = app
            .on_key_capture(State::key_first)
            .headless_runtime(STAGE, Env::new(true, 1.));
        rt.frame(0.);
        rt
    }
    fn at(s: &State, slot: usize, param: u32) -> String {
        key(&s.pages.node, slot, param)
    }
    fn find(rt: &Runtime<State>, slot: usize, param: u32) -> (f32, f32) {
        let key = at(&rt.state, slot, param);
        rt.find(&key).unwrap_or_else(|| panic!("no {key}"))
    }
    fn value(rt: &Runtime<State>, param: u32) -> f64 {
        rt.state
            .params
            .param(&rt.state.pages.node, param)
            .unwrap()
            .value
    }
    fn close(rt: &Runtime<State>, param: u32, expected: f64) {
        assert!(
            (value(rt, param) - expected).abs() < 1e-4,
            "{} is not {expected}",
            value(rt, param)
        );
    }
    fn click(rt: &mut Runtime<State>, (x, y): (f32, f32)) {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
    }
    fn drag(rt: &mut Runtime<State>, (x, y): (f32, f32)) {
        rt.pointer_move(x, y);
        rt.frame(0.016);
    }
    fn press(rt: &mut Runtime<State>, key: Key, mods: Mods) {
        rt.key(KeyEvent { key, mods });
        rt.frame(0.016);
    }
    fn focused(rt: &Runtime<State>) -> String {
        rt.elements()
            .into_iter()
            .find(|e| e.focused)
            .and_then(|e| e.key)
            .unwrap_or_default()
            .to_string()
    }
    fn focus(rt: &mut Runtime<State>, slot: usize, param: u32) {
        let wanted = at(&rt.state, slot, param);
        for _ in 0..12 {
            if focused(rt) == wanted {
                return;
            }
            press(rt, Key::Tab, Mods::default());
        }
        panic!("Tab does not reach {wanted}");
    }
    /// Changes controls 0, 3 and 6 to a switch, a selector and a meter.
    fn mixed(s: &mut State) {
        let id = s.pages.node.clone();
        assert!(s.params.ingest(
            24,
            &serde_json::json!({"schema_version":1,"node_id":id,"plugin_generation":"5",
            "catalog_revision":1,"patches":[
                {"id":0,"widgetType":"Toggle"},
                {"id":3,"widgetType":"Dropdown","discreteOptions":["Low","Mid","High"]},
                {"id":6,"widgetType":"Meter"},
                {"id":9,"taper":"Bipolar","plainMinimum":"-12 dB","plainMaximum":"12 dB"}]})
            .to_string()
        ));
        assert!(s.levels.ingest(
            15,
            &serde_json::json!({"node_id":id,
            "meters":[{"param_id":6,"value_norm":0.25,"plain":"-6.020599913279624"}]})
            .to_string()
        ));
    }

    /// Maps a CC to control 0, as a preset stores it.
    fn map(s: &mut State, enabled: bool) {
        let id = s.pages.node.clone();
        s.editor.graph.set_metadata(
            "midi_control_bindings",
            Some(serde_json::json!([{ "id": "mb-1", "enabled": enabled,
                "source": { "device_identifier": "keys", "protocol": "midi1", "device_name": "Keys" },
                "match": { "channel": null, "message": { "kind": "cc", "number": 7 } },
                "transform": { "mode": "absolute" },
                "target": { "type": "node_param", "node_id": id, "param_id": 0 } }])),
        );
    }
    /// Gives control 0 this many positions.
    fn stepped(s: &mut State, count: usize) {
        let id = s.pages.node.clone();
        let options: Vec<_> = (1..=count).map(|i| format!("Position {i}")).collect();
        assert!(s.params.ingest(
            24,
            &serde_json::json!({"schema_version":1,"node_id":id,"plugin_generation":"5",
            "catalog_revision":1,"patches":[
                {"id":0,"widgetType":"Segmented","discreteOptions":options}]})
            .to_string()
        ));
    }
    fn texts(rt: &Runtime<State>) -> Vec<String> {
        let all = rt.elements().into_iter();
        all.filter_map(|e| e.text.map(|t| t.to_string())).collect()
    }

    #[test]
    fn a_mapped_control_is_marked_and_says_so() {
        let spoken = |rt: &Runtime<State>, slot, param| {
            let key = at(&rt.state, slot, param);
            let tree = rt.accessibility_tree();
            let found = tree
                .nodes
                .iter()
                .find(|(_, node)| node.author_id() == Some(key.as_str()));
            let node = &found.expect("a knob").1;
            node.description()
                .unwrap_or_default()
                .contains("Mapped to MIDI")
        };
        let rt = driver(|s| map(s, true));
        let id = rt.state.pages.node.clone();
        // The reader here and the mapping list have to agree on the format.
        assert_eq!(
            crate::mapping::target_of(&rt.state.editor.graph, "mb-1"),
            Some(Target::param(id.clone(), 0))
        );
        assert!(mapped(&rt.state, &id, 0));
        assert!(!mapped(&rt.state, &id, 3) && !mapped(&rt.state, "other", 0));
        assert!(spoken(&rt, 0, 0) && !spoken(&rt, 1, 3));

        let rt = driver(|s| map(s, false));
        assert!(!mapped(&rt.state, &id, 0) && !spoken(&rt, 0, 0));
    }

    /// `stroke_path` draws one piece for each bit of a curve, and the seams
    /// between them show.
    /// The whole dial can be seen, not only the part that is set.
    #[test]
    fn the_track_of_a_knob_can_be_told_from_the_card() {
        let light = |c: Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
        let contrast = |a: Color, b: Color| {
            let (a, b) = (light(a), light(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        };
        assert_eq!(track(), TRACK);
        // As faint as it was in the old design, whose colour this is.
        let faint = contrast(track(), SURFACE);
        assert!((1.09..1.2).contains(&faint), "{faint}");
        let _strong = ContrastScope::enter(true);
        let plain = contrast(track(), SURFACE);
        assert!(plain >= 3., "{plain}");
    }

    #[test]
    fn the_arcs_of_a_knob_are_drawn_whole() {
        for (value, bipolar, arcs) in [(0., false, 1), (0.7, false, 2), (0.2, true, 2)] {
            let shape = dial(value, 0, bipolar, true, 1.);
            let ops: Vec<_> = shape.ops.iter().map(|op| format!("{op:?}")).collect();
            let of = |kind: &str| ops.iter().filter(|op| op.starts_with(kind)).count();
            // And the ring of the face.
            assert_eq!(of("StrokeStyled"), arcs + 1, "{ops:?}");
            // The pointer is the only other line.
            assert_eq!(of("Stroke {"), 1, "{ops:?}");
            assert_eq!(ops.len(), arcs + 4, "{ops:?}");
        }
    }

    /// The box of a dial stretches where things are, but no corner and no line. With
    /// those of 100 % the face was a rounded square at 200 %.
    #[test]
    fn a_dial_has_the_same_shape_at_every_size() {
        use rune::shape::Op;
        // Its value, its stops, whether it is bipolar, and its lines at 100 %.
        let kinds: [(f32, u32, bool, &[f32]); 3] = [
            (0.7, 0, false, &[3.5, 3.5, 1.75]),
            (0.25, 0, true, &[3.5, 3.5, 1.75]),
            (0.5, 2, false, &[2., 3.5, 2., 1.75]),
        ];
        // How far out the points of a circle round the middle are, in the box.
        let radius = |points: &[[f32; 2]], case: &str| {
            let far = |p: &[f32; 2]| (p[0] - 24.).hypot(p[1] - 24.);
            let radius = far(&points[0]);
            let even = points.iter().all(|p| (far(p) - radius).abs() < 1e-4);
            // Neighbours are as far from each other all the way round, and so are the
            // last point and the first.
            let steps = (0..points.len()).map(|i| {
                let (a, b) = (points[i], points[(i + 1) % points.len()]);
                (a[0] - b[0]).hypot(a[1] - b[1])
            });
            let step = std::f32::consts::TAU * radius / points.len() as f32;
            let whole = steps.into_iter().all(|s| (s - step).abs() < 0.01);
            assert!(even && whole && points.len() >= 72, "{case}: {points:?}");
            radius
        };
        for (value, stops, bipolar, lines) in kinds {
            for ratio in [0.75, 0.81, 1., 1.47, 1.5, 2.] {
                let case = format!("{stops} stops, bipolar {bipolar}, at {ratio}");
                let shape = dial(value, stops, bipolar, true, ratio);
                let (mut widths, mut discs, mut rings, mut hubs) = (vec![], vec![], vec![], 0);
                for op in &shape.ops {
                    match op {
                        Op::Rect { rect, radius, .. } => {
                            assert_eq!(*rect, [22.5, 22.5, 3., 3.], "{case}");
                            assert_eq!(*radius, 1.5 * ratio, "{case}");
                            hubs += 1;
                        }
                        Op::FillCompound { contours, .. } => {
                            assert_eq!(contours.len(), 1, "{case}");
                            discs.push(radius(&contours[0], &case));
                        }
                        Op::StrokeStyled(line) if line.closed => {
                            // In points of the display, which the ratio leads to.
                            let half = line.width / 2. / ratio;
                            rings.push((radius(&line.points, &case) + half, line.width));
                        }
                        Op::StrokeStyled(line) => widths.push(line.width),
                        Op::Stroke { width, .. } => widths.push(*width),
                        op => panic!("{case}: {op:?}"),
                    }
                }
                let ([disc], [(edge, width)], 1) = (&discs[..], &rings[..], hubs) else {
                    panic!("{case}: {discs:?}, {rings:?}, {hubs} hubs");
                };
                assert!((edge - 16.).abs() < 1e-4 && disc < edge, "{case}: {edge}");
                assert_eq!(*width, 1., "{case}");
                let wanted: Vec<_> = lines.iter().map(|width| width * ratio).collect();
                assert_eq!(widths, wanted, "{case}");
            }
        }
    }

    #[test]
    fn a_dial_at_100_percent_is_drawn_from_these() {
        let flat = StrokeStyle::new().with_cap(LineCap::Butt);
        let arc = |shape: Shape, from: f32, to: f32, ink| {
            let path = Path::arc([24., 24.], 20., from.to_radians(), to.to_radians());
            shape.stroke_path_styled(&path, 3.5, &flat, ink)
        };
        let tick = |shape: Shape, from: [f32; 2], to: [f32; 2], width, ink| {
            shape.line(from, to, width, LineCap::Butt, ink)
        };
        let face = |shape: Shape, tip: [f32; 2]| {
            shape
                .fill_path(&circle(15.5), SURFACE)
                .stroke_path_styled(&circle(15.5), 1., &StrokeStyle::new(), LINE)
                .line([24., 24.], tip, 1.75, LineCap::Round, INK)
                .rounded_rect([22.5, 22.5, 3., 3.], 1.5, ORANGE)
        };

        let plain = arc(Shape::new(), 135., 405., TRACK);
        let plain = arc(plain, 135., 337.5, ORANGE);
        let plain = face(plain, [38.782_074, 17.877_065]);
        assert_eq!(dial(0.75, 0, false, true, 1.).ops, plain.ops);

        let bipolar = arc(Shape::new(), 135., 405., TRACK);
        let bipolar = arc(bipolar, 202.5, 270., ORANGE);
        let bipolar = face(bipolar, [9.217_928, 17.877_065]);
        assert_eq!(dial(0.25, 0, true, true, 1.).ops, bipolar.ops);

        let edge = border_color(EDGE);
        let stepped = [
            ([10.564_971, 37.435_028], [8.620_428, 39.379_57], 2., edge),
            ([24., 6.5], [24., 2.25], 3.5, ORANGE),
            ([37.435_028, 37.435_028], [39.379_57, 39.379_57], 2., edge),
        ];
        let stepped = stepped
            .into_iter()
            .fold(Shape::new(), |shape, (from, to, width, ink)| {
                tick(shape, from, to, width, ink)
            });
        let stepped = face(stepped, [24., 8.]);
        assert_eq!(dial(0.5, 2, false, true, 1.).ops, stepped.ops);
    }

    /// What a renderer gets of one kind for a control, in the order it is drawn. On the
    /// display of these tests a point is a pixel.
    fn painted(rt: &Runtime<State>, key: &str, kind: f32) -> Vec<rune::render::Instance> {
        let mut all = rt.elements().into_iter();
        let cell = all.find(|e| e.key.as_deref() == Some(key)).unwrap();
        let [x, y, w, h] = cell.rect;
        let here = rt.instances().iter().filter(|it| {
            let (across, down) = (it.rect[0] - x, it.rect[1] - y);
            (0. ..w).contains(&across) && (0. ..h).contains(&down)
        });
        here.filter(|it| it.params[1] == kind).cloned().collect()
    }
    /// What a box leaves of the one it lies on: at the left, top, right and bottom.
    fn sides(outer: [f32; 4], inner: [f32; 4]) -> [f32; 4] {
        let far = |of: [f32; 4], axis: usize| of[axis] + of[axis + 2];
        [
            inner[0] - outer[0],
            inner[1] - outer[1],
            far(outer, 0) - far(inner, 0),
            far(outer, 1) - far(inner, 1),
        ]
    }
    /// Four dials, the first with a tick for each position, and a meter that is full. The
    /// pointers are between the directions in which the rings are looked at.
    const DIALS: [(usize, u32); 4] = [(0, 0), (3, 9), (4, 1), (5, 2)];
    fn dials(s: &mut State) {
        mixed(s);
        stepped(s, 8);
        let id = s.pages.node.clone();
        for ((_, param), value) in DIALS.into_iter().zip([2. / 7., 0.21, 0.21, 0.79]) {
            set(s, &id, param, value);
        }
        measure(s, 1.);
    }
    fn measure(s: &mut State, level: f64) {
        let level = serde_json::json!({"node_id":s.pages.node,
            "meters":[{"param_id":6,"value_norm":level,"plain":"-6"}]});
        assert!(s.levels.ingest(15, &level.to_string()));
    }
    /// A window of this size in pixels, drawn by Rune's CPU painter without a GPU.
    pub(in crate::ui) fn picture(rt: &mut Runtime<State>, (w, h): (f32, f32)) -> Vec<u8> {
        use rune::render::cpu_boot::{CpuPainter, Scene, Target};
        let (w, h) = (w as u32, h as u32);
        let mut painter = CpuPainter::new(1);
        painter.fill_masks(&mut rt.text.atlas);
        let clear = rt.clear_color();
        let scene = Scene::new(&rt.instances, &rt.text.atlas, &rt.images, (w, h), clear)
            .fade_stops(rt.fade_stops())
            .spatial_nodes(rt.spatial_nodes());
        let mut pixels = vec![0; (w * h * 4) as usize];
        let drawn = painter.paint(&scene, &mut Target::new(&mut pixels, w, h));
        drawn.expect("a picture");
        pixels
    }
    /// These as pixels, at zooms from 75 to 200 % and in three places each: a dial is
    /// seldom on whole pixels, and what it loses depends on where it is.
    fn pictures(look: impl Fn(&Runtime<State>, &dyn Fn(i32, i32) -> [f32; 3], &str)) {
        let mut rt = driver(dials);
        for zoom in [0.75, 0.81, 0.847, 0.97, 1., 1.08, 1.2, 1.33, 1.47, 2.] {
            for (x, y) in [(0., 0.), (0.37, 0.61), (0.73, 0.23)] {
                rt.update(move |s, _| s.editor.camera = crate::editor::Camera { zoom, x, y });
                rt.frame(0.016);
                let all = picture(&mut rt, STAGE);
                let pixel = |x: i32, y: i32| {
                    let at = (y * STAGE.0 as i32 + x) as usize * 4;
                    [2, 1, 0].map(|part| f32::from(all[at + part]) / 255.)
                };
                look(&rt, &pixel, &format!("{zoom} at {x}, {y}"));
            }
        }
    }
    fn seen(ink: Color) -> [f32; 3] {
        let [r, g, b, _] = ink.premul_srgb(1.);
        [r, g, b]
    }

    /// Two round boxes made it once, whose edges were on whole pixels. Where two of them
    /// fell on the same one, that side was gone.
    #[test]
    fn the_ring_of_a_knob_is_whole_at_every_zoom() {
        let (card, line) = (seen(SURFACE), seen(LINE));
        pictures(|rt, pixel, case| {
            // How much of the ring's colour is over the card's, if it is that one.
            let ink = |x: i32, y: i32| {
                let of = pixel(x, y);
                let parts = [0, 1, 2].map(|i| (of[i] - card[i]) / (line[i] - card[i]));
                let most = parts.into_iter().fold(f32::MIN, f32::max);
                let least = parts.into_iter().fold(f32::MAX, f32::min);
                (most <= 1.1).then_some(least)
            };
            for (slot, param) in DIALS {
                let key = at(&rt.state, slot, param);
                // The pointer goes from the middle of the face to its edge.
                let pointer = painted(rt, &key, rune::render::KIND_SEGMENT);
                let [x, y, tip_x, tip_y] = pointer.last().expect("a dial").radii;
                let ring = (tip_x - x).hypot(tip_y - y) - 0.5;
                for step in 0..16 {
                    let angle = (22.5 * step as f32).to_radians();
                    let on = [x + ring * angle.cos(), y + ring * angle.sin()];
                    let [across, down] = on.map(|v| v.floor() as i32);
                    // The pixels there that the ring goes through.
                    let near = (across - 1..=across + 1)
                        .flat_map(|x| (down - 1..=down + 1).map(move |y| (x, y)))
                        .filter(|p| {
                            let far = (p.0 as f32 + 0.5 - x).hypot(p.1 as f32 + 0.5 - y);
                            (far - ring).abs() <= 0.75
                        });
                    let best = near.filter_map(|(x, y)| ink(x, y)).fold(0., f32::max);
                    assert!(best >= 0.4, "{case}: {best} at step {step} of {key}");
                }
            }
        });
    }

    /// It lost sides below 100 %, when it was thinner than a pixel there.
    #[test]
    fn the_frame_of_a_meter_is_whole_at_every_zoom() {
        let edge = seen(EDGE);
        pictures(|rt, pixel, case| {
            let boxes = painted(rt, &at(&rt.state, 2, 6), rune::render::KIND_RECT);
            let boxes: Vec<_> = boxes.iter().map(|it| it.rect).collect();
            let [frame, level, marks @ ..] = &boxes[..] else {
                panic!("{case}: {boxes:?}");
            };
            let [x, y, w, h] = frame.map(|v| v as i32);
            assert_eq!([x, y, w, h].map(|v| v as f32), *frame, "{case}");
            let across = (x..x + w).flat_map(|x| [(x, y), (x, y + h - 1)]);
            let down = (y..y + h).flat_map(|y| [(x, y), (x + w - 1, y)]);
            for (x, y) in across.chain(down) {
                let of = pixel(x, y);
                let same = of.iter().zip(edge).all(|(a, b)| (a - b).abs() < 0.01);
                assert!(same, "{case}: {of:?} at {x}, {y} of {frame:?}");
            }
            // One pixel is the frame, and the full bar leaves another at each side of it.
            let [left, top, right, bottom] = sides(*frame, *level);
            assert!(left >= 2. && right >= 2., "{case}: {left} and {right}");
            assert!(top >= 1. && bottom >= 1., "{case}: {top} and {bottom}");
            assert_eq!(marks.len(), 3, "{case}");
            for mark in marks {
                let [left, _, right, _] = sides(*frame, *mark);
                assert_eq!([left, right, mark[3]], [1.; 3], "{case}");
            }
        });
    }

    #[test]
    fn a_meter_shows_its_level_between_marks_at_the_quarters() {
        for (zoom, value) in [(0.75, 0.25), (1., 0.5), (1.47, 1.), (2., 0.75)] {
            let rt = driver(move |s| {
                mixed(s);
                measure(s, value);
                s.editor.camera.zoom = zoom;
            });
            let boxes = painted(&rt, &at(&rt.state, 2, 6), rune::render::KIND_RECT);
            let boxes: Vec<_> = boxes.iter().map(|it| it.rect).collect();
            let [frame, level, marks @ ..] = &boxes[..] else {
                panic!("{zoom}: {boxes:?}");
            };
            let near = |a: f32, b: f32| (a - b).abs() <= 1.;
            let [_, _, w, h] = *frame;
            assert!(
                near(w, 14. * zoom) && near(h, 44. * zoom),
                "{zoom}: {frame:?}"
            );
            let room = h - 2.;
            assert_eq!(sides(*frame, *level)[3], 1., "{zoom}: {level:?}");
            assert!(near(level[3], room * value as f32), "{zoom}: {level:?}");
            assert_eq!(marks.len(), 3, "{zoom}");
            for (mark, part) in marks.iter().zip([0.75, 0.5, 0.25]) {
                let down = sides(*frame, *mark)[1] - 1.;
                assert!(near(down, room * part), "{zoom}: {mark:?}");
            }
        }
    }

    #[test]
    fn a_switch_has_its_state_in_words_once() {
        let mut rt = driver(mixed);
        let count = |rt: &Runtime<State>, word| texts(rt).iter().filter(|t| *t == word).count();
        assert_eq!((count(&rt, "on"), count(&rt, "off")), (1, 0));
        let place = find(&rt, 0, 0);
        click(&mut rt, place);
        assert_eq!((count(&rt, "on"), count(&rt, "off")), (0, 1));

        // The plug-in's own word is not lost.
        let rt = driver(|s| {
            mixed(s);
            low_cut(s, 0., "Slow");
        });
        assert_eq!((count(&rt, "off"), count(&rt, "Slow")), (1, 1));
    }

    #[test]
    fn a_drag_is_relative_and_shift_makes_it_fine() {
        let mut rt = driver(|_| {});
        let (x, y) = find(&rt, 0, 0);
        rt.pointer_down(x, y);
        rt.frame(0.016);
        drag(&mut rt, (x, y - 4.));
        close(&rt, 0, 0.5);
        drag(&mut rt, (x, y - 34.));
        close(&rt, 0, 0.7);
        rt.physical_input(PhysicalInput::Modifiers(SHIFT));
        drag(&mut rt, (x, y - 64.));
        close(&rt, 0, 0.72);
        rt.physical_input(PhysicalInput::Modifiers(Mods::default()));
        rt.pointer_up(x, y - 64.);
        rt.frame(0.016);
        close(&rt, 0, 0.72);
        assert!(rt.state.message.is_empty() && rt.state.editor.dirty);
        close(&rt, 3, 0.5);
    }

    #[test]
    fn a_cancelled_drag_puts_the_value_back() {
        let mut rt = driver(|_| {});
        let (x, y) = find(&rt, 1, 3);
        rt.pointer_down(x, y);
        rt.frame(0.016);
        drag(&mut rt, (x, y + 34.));
        close(&rt, 3, 0.3);
        rt.cancel_pointer();
        rt.frame(0.016);
        close(&rt, 3, 0.5);
    }

    #[test]
    fn keys_turn_the_control_and_leave_the_card_alone() {
        let mut rt = driver(|_| {});
        let nodes = rt.state.editor.graph.nodes.len();
        let place = |rt: &Runtime<State>| rt.state.paged_node().map(|n| (n.x, n.y));
        let before = place(&rt);
        focus(&mut rt, 0, 0);
        for (key, mods, expected) in [
            (Key::Right, Mods::default(), 0.51),
            (Key::Up, SHIFT, 0.511),
            (Key::PageUp, Mods::default(), 0.611),
            (Key::Left, Mods::default(), 0.601),
            (Key::End, Mods::default(), 1.),
            (Key::Up, Mods::default(), 1.),
            (Key::Home, Mods::default(), 0.),
            (Key::Delete, Mods::default(), 0.5),
        ] {
            press(&mut rt, key, mods);
            close(&rt, 0, expected);
        }
        assert_eq!(
            (rt.state.editor.graph.nodes.len(), place(&rt)),
            (nodes, before)
        );
        // The next control is one Tab away.
        press(&mut rt, Key::Tab, Mods::default());
        assert_eq!(focused(&rt), at(&rt.state, 1, 3));
    }

    #[test]
    fn a_double_click_resets_and_a_click_does_nothing() {
        let mut rt = driver(|_| {});
        let id = rt.state.pages.node.clone();
        rt.update(move |s, _| s.adjust(&id, 0, 0.9));
        rt.frame(0.016);
        let place = find(&rt, 0, 0);
        click(&mut rt, place);
        close(&rt, 0, 0.9);
        click(&mut rt, place);
        close(&rt, 0, 0.5);
        assert!(rt.state.message.is_empty());
    }

    #[test]
    fn the_wheel_moves_the_board() {
        let mut rt = driver(|_| {});
        let (x, y) = find(&rt, 0, 0);
        // The wheel() convenience helper drives scroll containers directly.
        // Dispatch the same gesture as the native host to reach on_wheel.
        rt.wheel_event(rune::WheelEvent::new(0., -40.).at(x, y));
        rt.frame(0.016);
        assert_eq!(rt.state.message, "scrolled");
        close(&rt, 0, 0.5);
    }

    #[test]
    fn blank_slots_belong_to_the_card() {
        let mut rt = driver(|s| s.clear_slot(1));
        assert!(rt.find(&at(&rt.state, 1, 3)).is_none());
        // The other controls stay in their places, two in a row.
        let ((left, first), (right, second)) = (find(&rt, 0, 0), find(&rt, 3, 9));
        let (x, y) = find(&rt, 2, 6);
        assert!(x == left && y == second && right > left && second > first);
        click(&mut rt, (right, first));
        assert_eq!(rt.state.message, "pressed");
    }

    #[test]
    fn a_control_is_off_without_audio_and_held_while_busy() {
        let mut rt = driver(|s| s.session.running = false);
        let place = find(&rt, 0, 0);
        click(&mut rt, place);
        assert_eq!(rt.state.message, "pressed");
        close(&rt, 0, 0.5);

        for changed in [false, true] {
            let mut rt = driver(|_| {});
            focus(&mut rt, 0, 0);
            rt.update(move |s, _| {
                s.session.pending = !changed;
                s.session.changed = changed;
            });
            rt.frame(0.016);
            let before = rt.state.paged_node().map(|n| (n.x, n.y));
            press(&mut rt, Key::Right, Mods::default());
            assert_eq!(rt.state.paged_node().map(|n| (n.x, n.y)), before);
            assert_eq!(focused(&rt), at(&rt.state, 0, 0));
            let (x, y) = find(&rt, 0, 0);
            rt.pointer_down(x, y);
            drag(&mut rt, (x, y - 40.));
            rt.pointer_up(x, y - 40.);
            rt.frame(0.016);
            close(&rt, 0, 0.5);
            assert!(rt.state.message.is_empty(), "{}", rt.state.message);
        }
    }

    #[test]
    fn switches_selectors_and_meters_work() {
        let mut rt = driver(mixed);
        let roles: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("knob-")))
            .map(|e| e.role)
            .collect();
        assert_eq!(
            roles,
            ["switch", "slider", "meter", "slider", "slider", "slider"]
        );
        let place = find(&rt, 0, 0);
        click(&mut rt, place);
        close(&rt, 0, 0.);
        focus(&mut rt, 0, 0);
        press(&mut rt, Key::Text(" ".into()), Mods::default());
        close(&rt, 0, 1.);
        press(&mut rt, Key::Left, Mods::default());
        close(&rt, 0, 0.);

        // The selector steps by option and lists them all when pressed.
        focus(&mut rt, 1, 3);
        press(&mut rt, Key::Right, Mods::default());
        close(&rt, 3, 1.);
        let place = find(&rt, 1, 3);
        click(&mut rt, place);
        assert!(rt.popup_menu().is_some());
        rt.resolve_popup(Some("0")).unwrap();
        rt.frame(0.016);
        close(&rt, 3, 0.);

        // A meter is read, not turned.
        let shown: Vec<_> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(shown.iter().any(|t| t == "-6.0"), "{shown:?}");
        let (x, y) = find(&rt, 2, 6);
        rt.pointer_down(x, y);
        drag(&mut rt, (x, y - 40.));
        rt.pointer_up(x, y - 40.);
        rt.frame(0.016);
        assert_eq!(
            rt.state.levels.plugin_meters(&rt.state.pages.node)[0].value,
            0.25
        );
        close(&rt, 6, 0.5);
    }

    /// Detail for control 0, which is off at the bottom of its range.
    fn low_cut(s: &mut State, value: f64, plain: &str) {
        let id = s.pages.node.clone();
        assert!(s.params.ingest(
            24,
            &serde_json::json!({"schema_version":1,"node_id":id,"plugin_generation":"5",
            "catalog_revision":1,"patches":[{"id":0,"plainMinimum":"Off","plainMaximum":"220",
                "valueSeed":{"normalized":value,"plain":plain}}]})
            .to_string()
        ));
    }

    #[test]
    fn an_end_word_is_shown_and_spoken() {
        let read = |rt: &Runtime<State>| {
            let key = at(&rt.state, 0, 0);
            let tree = rt.accessibility_tree();
            let (_, node) = tree
                .nodes
                .iter()
                .find(|(_, node)| node.author_id() == Some(key.as_str()))
                .expect("a knob");
            let spoken = node.value().unwrap_or_default().to_owned();
            let shown = rt
                .elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(spoken.as_str()));
            assert!(shown, "{spoken} is spoken but not shown");
            spoken
        };
        let rt = driver(|s| low_cut(s, 0., "Off"));
        assert_eq!(read(&rt), "Off");

        let mut rt = driver(|s| low_cut(s, 0.5, "120"));
        assert_eq!(read(&rt), "120");
        focus(&mut rt, 0, 0);
        press(&mut rt, Key::Home, Mods::default());
        assert_eq!(read(&rt), "Off");
        press(&mut rt, Key::Right, Mods::default());
        assert_eq!(read(&rt), "1.0%");
    }

    #[test]
    fn the_context_menu_resets() {
        let mut rt = driver(|s| {
            let id = s.pages.node.clone();
            s.adjust(&id, 0, 0.2);
        });
        let (x, y) = find(&rt, 0, 0);
        close(&rt, 0, 0.2);
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(0.016);
        let menu = rt.popup_menu().expect("its menu");
        let head = menu.find("menu-head").expect("a head");
        assert_eq!(head.title(), "Control 0");
        rt.resolve_popup(Some("reset")).unwrap();
        rt.frame(0.016);
        close(&rt, 0, 0.5);
    }

    #[test]
    fn values_read_well() {
        assert_eq!(measured("-6.020599913279624", "dB"), "-6.0 dB");
        assert_eq!(measured("3", ""), "3.0");
        assert_eq!(measured(" -3.2 dB ", "dB"), "-3.2 dB");
        assert_ne!(key("a", 1, 0), key("b", 1, 0));
        assert_ne!(key("a", 1, 0), key("a", 2, 0));
    }

    #[test]
    fn every_state_is_named_and_fits() {
        type Setup = fn(&mut State);
        let states: [(&str, Setup); 13] = [
            ("knobs", |_| {}),
            ("mixed", mixed),
            ("mapped", |s| map(s, true)),
            ("mapped switch", |s| {
                mixed(s);
                map(s, true);
            }),
            ("segments", |s| stepped(s, 7)),
            ("ticks", |s| stepped(s, 8)),
            ("long list", |s| stepped(s, 40)),
            ("stopped", |s| {
                mixed(s);
                s.session.running = false;
            }),
            ("busy", |s| s.session.pending = true),
            ("changed", |s| s.session.changed = true),
            ("repeated", |s| {
                fixture::open_with(s, 1, serde_json::json!({"paramPages":[[0,0,77]]}))
            }),
            ("unloaded", |s| fixture::open(s, 0)),
            ("blank", |s| s.add_page()),
        ];
        let mut issues = vec![];
        for (name, scene) in states {
            for z in [crate::graph::MIN_KNOB_ZOOM, 1., 2.] {
                let rt = driver(move |s| {
                    scene(s);
                    s.dialog = Dialog::None;
                    s.editor.camera.zoom = z;
                });
                issues.extend(
                    crate::ui::heard::audit(&rt)
                        .iter()
                        .map(|issue| format!("{name}/{z}: {issue:?}")),
                );
                let all = rt.elements();
                let root = format!("knobs-{}", rt.state.pages.node);
                let [x, y, w, h] = all
                    .iter()
                    .find(|e| e.key.as_deref() == Some(root.as_str()))
                    .expect("grid")
                    .rect;
                assert!(
                    (w - 308. * z).abs() < 0.6 && (h - 284. * z).abs() < 0.6,
                    "{name}/{z}: {w} by {h}"
                );
                let inside = format!("{root}/");
                for e in all.iter().filter(|e| e.path.contains(&inside)) {
                    let [l, t, ew, eh] = e.rect;
                    if l < x - 0.6 || t < y - 0.6 || l + ew > x + w + 0.6 || t + eh > y + h + 0.6 {
                        issues.push(format!("{name}/{z}: {} does not fit", e.path));
                    }
                }
            }
        }
        assert!(issues.is_empty(), "{}", issues.join("\n"));
    }

    #[test]
    fn a_mapping_that_cannot_be_read_leaves_no_mark() {
        // The list of mappings shows these as problems. They turn nothing.
        for (enabled, protocol, works) in [
            (serde_json::json!(true), "midi1", true),
            (serde_json::json!(false), "midi1", false),
            (serde_json::json!(null), "midi1", false),
            (serde_json::json!("yes"), "midi1", false),
            (serde_json::json!(true), "midi2", false),
        ] {
            let case = format!("{enabled}, {protocol}");
            let rt = driver(move |s| {
                map(s, true);
                let field = "midi_control_bindings";
                let mut records = s.editor.graph.metadata(field).unwrap().clone();
                records[0]["enabled"] = enabled.clone();
                records[0]["source"]["protocol"] = protocol.into();
                s.editor.graph.set_metadata(field, Some(records));
            });
            let id = rt.state.pages.node.clone();
            assert_eq!(mapped(&rt.state, &id, 0), works, "{case}");
        }
        // Left out, it is on, as in the engine.
        let rt = driver(|s| {
            map(s, true);
            let field = "midi_control_bindings";
            let mut records = s.editor.graph.metadata(field).unwrap().clone();
            records[0].as_object_mut().unwrap().remove("enabled");
            s.editor.graph.set_metadata(field, Some(records));
        });
        assert!(mapped(&rt.state, &rt.state.pages.node, 0));
    }
}
