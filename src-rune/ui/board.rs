//! The spatial view and the routing list both operate on the same graph.
//! Every draggable point also has a normal, named keyboard action.
use super::*;
use crate::{
    editor::Camera,
    graph::{Node, EXPANSION, MIN_KNOB_ZOOM, NODE_HEIGHT as NH, NODE_WIDTH as NW, PLUGIN_HEIGHT},
};
use rune::{memo, Align, Drag, Phase};
use std::time::{Duration, SystemTime};

/// Cards at or below this zoom are too small to hold usable jacks.
const JACK_ZOOM: f32 = 0.35;
/// About the least width for a letter and an ellipsis. Narrower cards stay
/// blank and keep only their accessible name.
const NAME_ROOM: f32 = 22.;

/// Half the size of a jack's hit target, which is centred on the card's edge.
fn jack_radius(z: f32) -> f32 {
    (15. * z).clamp(12., 18.)
}
/// Side padding of a name on a compact card. With jacks, the name stays clear
/// of their hit targets, so a press on a letter always reaches the card.
fn name_inset(z: f32) -> f32 {
    if z > JACK_ZOOM {
        jack_radius(z) + 2.
    } else {
        5.
    }
}

pub(super) fn db_text(value: Option<f32>) -> String {
    match value {
        Some(v) if v.is_finite() && v > -119. => format!("{v:.1} dB"),
        Some(_) => "−∞ dB".into(),
        None => "— dB".into(),
    }
}
pub(super) fn meter(w: f32, h: f32, db: Option<f32>, clipped: bool) -> El {
    let progress = ((db.unwrap_or(-120.) + 60.) / 60.).clamp(0., 1.);
    let count = (w / 5.).floor().max(6.) as usize;
    let pitch = w / count as f32;
    let mut shape = Shape::new();
    for i in 0..count {
        let ink = if clipped && i + 1 == count {
            DANGER
        } else if (i as f32) < progress * count as f32 {
            GREEN
        } else {
            color(0x414047)
        };
        shape = shape.rect([i as f32 * pitch, 0., pitch - 1., h], ink);
    }
    canvas(shape.view_box(w, h)).size(w, h).a11y_hidden()
}

fn grid(w: f32, h: f32, c: Camera, contrast: bool) -> El {
    let pitch = (24. * c.zoom).clamp(16., 44.);
    let ox = c.x.rem_euclid(pitch).round();
    let oy = c.y.rem_euclid(pitch).round();
    memo(
        "board-grid",
        (
            w.to_bits(),
            h.to_bits(),
            ox.to_bits(),
            oy.to_bits(),
            pitch.to_bits(),
            contrast,
        ),
        || {
            let mut shape = Shape::new();
            let mut x = ox;
            while x < w {
                let mut y = oy;
                while y < h {
                    shape = shape.rect(
                        [x, y, 1.5, 1.5],
                        if contrast { EDGE } else { color(0x303035) },
                    );
                    y += pitch;
                }
                x += pitch;
            }
            canvas(shape.view_box(w, h))
                .absolute(0., 0.)
                .size(w, h)
                .a11y_hidden()
        },
    )
}
fn cable(shape: Shape, x1: f32, y1: f32, x2: f32, y2: f32, ink: Color, stroke: f32) -> Shape {
    let r = ((x2 - x1).abs() * 0.48).clamp(28., 160.);
    let curve = Path::new()
        .move_to([x1, y1])
        .cubic_to([x1 + r, y1], [x2 - r, y2], [x2, y2]);
    shape
        .stroke_path(&curve, stroke + 3., LineCap::Round, BG)
        .stroke_path(&curve, stroke, LineCap::Round, ink)
}
/// Opening the inspector can shrink a fitted patch until its cables lose their
/// handles. Focus would be on a card, where Delete removes that card.
fn handle_gone(s: &mut State, tx: &mut Tx) {
    if s.editor.cable.is_some() && s.editor.resolved().zoom < State::WIRE_ZOOM {
        s.focus_selected(tx);
    }
}
fn wires(s: &State, w: f32, h: f32, c: Camera) -> (El, Vec<El>) {
    let mut shape = Shape::new();
    let mut handles = vec![];
    let graph = &s.editor.graph;
    for link in &graph.connections {
        let (Some(a), Some(b)) = (graph.node(&link.source), graph.node(&link.target)) else {
            continue;
        };
        let (x1, y1) = c.project(a.x + NW, a.y + NH * 0.5);
        let (x2, y2) = c.project(b.x, b.y + NH * 0.5);
        let selected = s
            .editor
            .cable
            .as_ref()
            .is_some_and(|(from, to)| from == &a.id && to == &b.id);
        let in_focus = s.editor.selected.contains(&a.id) || s.editor.selected.contains(&b.id);
        let ink = if selected || in_focus {
            ORANGE
        } else if link.midi {
            color(0xa1b8d6)
        } else if s.running() {
            GREEN
        } else {
            color(0xaaa9b2)
        };
        shape = cable(
            shape,
            x1,
            y1,
            x2,
            y2,
            ink,
            if selected || STRONG.get() { 3. } else { 2. },
        );
        if c.zoom >= State::WIRE_ZOOM {
            let a_id = a.id.clone();
            let b_id = b.id.clone();
            let edge = (a.id.clone(), b.id.clone());
            let x = (x1 + x2) * 0.5 - 14.;
            let y = (y1 + y2) * 0.5 - 14.;
            let name = format!(
                "{} cable from {} to {}. Edit or disconnect",
                if link.midi { "MIDI" } else { "Audio" },
                a.name,
                b.name
            );
            handles.push(
                menu::cable(
                    control(State::cable_key(&a.id, &b.id), name, move |s| {
                        s.select_wire(&a_id, &b_id)
                    }),
                    link,
                )
                .on_payload_drop_as(move |s: &mut State, p: &crate::library::Plugin, _, _| {
                    s.drop_effect(p, None, Some(edge.clone()));
                })
                .on_unmount(handle_gone)
                .absolute(x, y)
                .px(0.)
                .size(28., 28.)
                .fill(BG)
                .border(1., if selected { ORANGE } else { EDGE })
                .child(glyph(
                    if link.midi {
                        "M4 8 L10 15 L16 8 M8 6 V10 M20 6 V18"
                    } else {
                        "M5 12 H19 M13 6 L19 12 L13 18"
                    },
                    16.,
                    ink,
                )),
            );
        }
    }
    if let (Some(id), Some((x2, y2))) = (&s.editor.patching, s.editor.cursor) {
        if let Some(a) = graph.node(id) {
            let (x, y) = c.project(a.x + NW, a.y + NH * 0.5);
            shape = cable(shape, x, y, x2, y2, ORANGE, 2.);
        }
    }
    (
        canvas(shape.view_box(w, h))
            .size(w, h)
            .absolute(0., 0.)
            .a11y_hidden(),
        handles,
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

/// Preserve dense older layouts. Show the compact summary whenever the
/// expanded controls would overlap another card or cannot be read at scale.
fn expanded(s: &State, n: &Node, z: f32) -> bool {
    if n.kind != Kind::Plugin
        || z < MIN_KNOB_ZOOM
        || s.params.phase(&n.id) != crate::parameters::Phase::Ready
    {
        return false;
    }
    !s.editor.graph.nodes.iter().any(|near| {
        let gap = if near.kind == Kind::Plugin {
            PLUGIN_HEIGHT
        } else {
            NH + EXPANSION
        };
        near.id != n.id && (near.x - n.x).abs() < NW + 6. && (near.y - n.y).abs() < gap + 6.
    })
}
fn footer(s: &State, n: &Node, z: f32) -> El {
    let view = crate::pages::View::new(n, &s.params);
    let page = view.page;
    let count = view.grids.len();
    let code = TextStyle::new((12. * z).max(11.), 520.).mono();
    let toggle = n.id.clone();
    let mut bar = row()
        .w(210. * z)
        .h(40. * z)
        .px(4. * z)
        .gap(3. * z)
        .center_y()
        .fill(SURFACE);
    if count > 1 {
        let previous = n.id.clone();
        let next = n.id.clone();
        bar = bar
            .child(
                tool(
                    &format!("back-{}", n.id),
                    &format!("Previous page of {}", n.name),
                    "M15 5 L8 12 L15 19",
                    move |s| s.turn_to(&previous, page.saturating_sub(1)),
                )
                .size(30. * z, 32. * z)
                .pending(page == 0),
            )
            .child(
                mono(format!("{}/{}", page + 1, count))
                    .font(code)
                    .color(INK),
            )
            .child(
                tool(
                    &format!("forward-{}", n.id),
                    &format!("Next page of {}", n.name),
                    "M9 5 L16 12 L9 19",
                    move |s| s.turn_to(&next, page + 1),
                )
                .size(30. * z, 32. * z)
                .pending(page + 1 >= count),
            );
    } else {
        let id = n.id.clone();
        bar = bar.child(
            control(
                format!("pages-{}", n.id),
                format!("Edit pages of {}", n.name),
                move |s| {
                    s.select(&id, false);
                    s.open_pages();
                },
            )
            .h(32. * z)
            .px(7. * z)
            .child(mono("pages").font(code).color(INK).a11y_hidden()),
        );
    }
    bar.child(spacer()).child(
        control(
            format!("bypass-{}", n.id),
            format!("Bypass {}", n.name),
            move |s| s.runtime_toggle(&toggle, true),
        )
        .checked(n.bypassed)
        .border(1., if n.bypassed { ORANGE } else { LINE })
        .h(32. * z)
        .px(8. * z)
        .child(
            mono("bypass")
                .font(code)
                .color(if n.bypassed { ORANGE } else { INK })
                .a11y_hidden(),
        ),
    )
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
}
impl FirstPress {
    /// Keys and screen readers press a card too, but not at a point.
    fn new(id: &str, tx: &Tx) -> Option<Self> {
        let p = tx.press_point()?;
        Some(Self {
            id: id.to_owned(),
            point: [p.window_x, p.window_y],
            card: [p.window_x - p.x, p.window_y - p.y],
            touch: tx.touch_tap(),
            at: tx.wall_time(),
            held: false,
        })
    }
    /// Whether a click can still end at `now`. The clock may have been set back.
    fn recent(&self, now: SystemTime, interval: f64) -> bool {
        now.duration_since(self.at)
            .is_ok_and(|t| t < Duration::from_secs_f64(interval))
    }
}
/// What a double-click on a card does.
fn open(s: &mut State, id: &str) {
    if s.editor
        .graph
        .node(id)
        .is_some_and(|n| n.kind == Kind::Plugin)
    {
        s.plugin_window(id, false);
    }
}
fn drag_card(s: &mut State, id: &str, d: &mut Drag) {
    match d.phase {
        Phase::Down => d.data = 0.,
        Phase::Move if d.data != 0. || d.dx.abs() + d.dy.abs() > 4. => {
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
    let n = s.editor.graph.node(&first.id)?;
    // Rune cancels a drag when its element goes, so a held press keeps it.
    if !first.held {
        let interval = cx.double_click_interval();
        let current = s.editor.current().is_some_and(|c| c.id == n.id);
        if !current || !first.recent(cx.wall_time(), interval) {
            return None;
        }
        let c = s.editor.resolved();
        let raised = if expanded(s, n, c.zoom) {
            EXPANSION
        } else {
            0.
        };
        let (x, y) = c.project(n.x, n.y - raised);
        // A card that stayed in place gets the press itself.
        if (origin[0] + x - first.card[0]).abs() < 1.
            && (origin[1] + y - first.card[1]).abs() < 1.
            && first.point[0] < origin[0] + w
        {
            return None;
        }
        cx.wake_at_wall_time(first.at + Duration::from_secs_f64(interval));
    }
    // Rune's own limits for the distance between two clicks or two taps. The
    // second one may move as far again before its release.
    let r = if first.touch { 40. } else { 4. };
    let r = if first.held { r * 2. } else { r };
    let [x, y] = first.point;
    let (id, drag) = (n.id.clone(), n.id.clone());
    let spot = el()
        .key("second-press")
        .absolute(x - r, y - r)
        .size(r * 2., r * 2.)
        .a11y_hidden()
        .preserve_focus_on_press(true)
        .wheel_passes_below()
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
        })
        // As in Rune, a press anywhere else ends the pair.
        .on_any_press(|s: &mut State, _, p, _| {
            if p.x < 0. || p.y < 0. || p.x > p.w || p.y > p.h {
                s.first_press = None;
            }
        });
    Some(menu::node(spot, s, n))
}
fn node(s: &State, n: &Node, c: Camera, full: bool) -> El {
    let z = c.zoom;
    let (x, y) = c.project(n.x, if full { n.y - EXPANSION } else { n.y });
    let (w, h) = (NW * z, if full { PLUGIN_HEIGHT * z } else { NH * z });
    let selected = s.editor.selected.contains(&n.id);
    let edge = if selected {
        ORANGE
    } else if STRONG.get() {
        MUTED
    } else {
        EDGE
    };
    let (state, flag) = if s.blocked(&n.path).is_some() {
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
        ("muted", ORANGE)
    } else if n.bypassed {
        ("bypass", ORANGE)
    } else if s.running() {
        ("active", GREEN)
    } else {
        ("idle", MUTED)
    };
    let db = s.levels.db(&n.id).filter(|_| s.running());
    let reading = if matches!(n.kind, Kind::Input | Kind::Output) {
        db_text(db)
    } else {
        String::new()
    };
    let (id, drag, opened) = (n.id.clone(), n.id.clone(), n.id.clone());
    // Live meter readings would cause UI Automation to rename a focused control
    // on every level update. The inspector provides numeric peak and RMS.
    let action = match s.editor.patching.as_deref() {
        Some(from) if from == n.id => "Cancel connection",
        Some(_) => "Connect to",
        None => "Select to inspect",
    };
    let title = format!("{action} {}, {}, {}, {state}", n.name, kind(n), binding(n));
    let mut body = col()
        .key(format!("node-{}", n.id))
        .landmark_entry()
        .size(w, h)
        .absolute(x, y)
        .role("button")
        .focusable(true)
        .label(title)
        .checked(selected)
        .fill(if selected { color(0x242328) } else { PANEL })
        .border(if selected { 2. } else { 1. }, edge)
        .hover_border(if selected { ORANGE } else { INK })
        .clip_soft(0.)
        .padding(if selected { 2. } else { 1. })
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.first_press = FirstPress::new(&id, tx);
            s.select(&id, tx.mods().shift || tx.mods().ctrl)
        })
        .on_double_press(move |s: &mut State| open(s, &opened))
        .on_drag(move |s: &mut State, d: &mut Drag, _| drag_card(s, &drag, d));
    if z < 0.73 {
        let title = label(&n.name)
            .font(TextStyle::new((19. * z).clamp(11., 15.), 600.))
            .w_full()
            .truncate()
            .a11y_hidden();
        let inset = name_inset(z);
        let body = body.px(inset);
        if z < 0.38 {
            let fits = w - 2. * inset >= NAME_ROOM;
            return body
                .center()
                .children(fits.then(|| title.align(Align::Center)));
        }
        return body.center_y().gap(6.).child(title).child(
            mono(state)
                .w_full()
                .font(TextStyle::new(11., 520.).mono())
                .color(flag)
                .truncate()
                .a11y_hidden(),
        );
    }
    let code = TextStyle::new((12.5 * z).max(11.5), 510.).mono();
    let stripe = row()
        .w_full()
        .h(32. * z)
        .px(13. * z)
        .center_y()
        .justify_between()
        .fill(SURFACE)
        .child(mono(kind(n)).font(code).color(INK))
        .child(mono(format!("[ {state} ]")).font(code).color(flag));
    if full {
        return body.child(stripe.a11y_hidden()).child(rule()).child(
            row()
                .w_full()
                .px(13. * z)
                .h(36. * z)
                .center_y()
                .a11y_hidden()
                .child(
                    label(n.name.clone())
                        .font(TextStyle::new(16. * z, 640.))
                        .w_full()
                        .truncate(),
                ),
        );
    }
    let info = row()
        .w_full()
        .gap(4. * z)
        .center_y()
        .justify_between()
        .child(mono(binding(n)).font(code).min_w(0.).truncate())
        .children((!reading.is_empty()).then(|| mono(reading).font(code).color(INK)));
    let base = if matches!(n.kind, Kind::Input | Kind::Output) {
        meter(w - 38. * z, 11. * z, db, db.is_some_and(|v| v >= 0.))
    } else if n.kind == Kind::Midi {
        mono("note · cc · pitch").font(code)
    } else {
        let mut lower = row().w_full().gap(8. * z).center_y();
        let mut found = false;
        for id in crate::pages::visible(n, &s.params).iter().take(2) {
            if let Some(p) = s.params.param(&n.id, *id) {
                lower = lower.child(
                    mono(format!("{} {:.0}%", p.short_name, 100. * p.value))
                        .font(code)
                        .truncate()
                        .grow(1.)
                        .min_w(0.),
                );
                found = true;
            }
        }
        if !found {
            lower = lower.child(
                mono(if s.running() {
                    "inspect controls"
                } else {
                    "start to load"
                })
                .font(code),
            );
        }
        lower
    };
    body = body.child(stripe.a11y_hidden()).child(rule()).child(
        col()
            .w_full()
            .grow(1.)
            .px(16. * z)
            .py(12. * z)
            .justify_between()
            .a11y_hidden()
            .child(
                label(n.name.clone())
                    .w_full()
                    .font(TextStyle::new((18. * z).max(11.), 600.))
                    .truncate(),
            )
            .child(info)
            .child(base),
    );
    body
}
fn jack(s: &State, n: &Node, c: Camera, out: bool) -> El {
    let (x, y) = c.project(n.x + if out { NW } else { 0. }, n.y + NH / 2.);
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
    let name = format!(
        "{} {}",
        if out {
            "Start cable from"
        } else {
            "Connect to"
        },
        n.name
    );
    let key = format!("{}-{}", if out { "source" } else { "target" }, id);
    let color = if active {
        ORANGE
    } else if connected {
        INK
    } else {
        MUTED
    };
    let r = jack_radius(c.zoom);
    let jack = el()
        .key(key)
        .focusable(true)
        .role("button")
        .label(name)
        .size(r * 2., r * 2.)
        .absolute(x - r, y - r)
        .center()
        .on_press(move |s: &mut State| {
            if out || s.editor.patching.is_some() {
                s.wire(&id);
            } else {
                s.select(&id, false);
                s.panel(Panel::Routing);
            }
        })
        .child(
            el().size(r * 1.15, r * 1.15)
                .radius(r)
                .center()
                .fill(BG)
                .border(2., color)
                .hover_border(ORANGE)
                .a11y_hidden()
                .child(
                    el().size(r * 0.42, r * 0.42)
                        .radius(r)
                        .fill(if connected || active { color } else { EDGE }),
                ),
        );
    if !out {
        return jack;
    }
    jack.on_drag(move |s: &mut State, d: &mut Drag, _| match d.phase {
        Phase::Down => {
            d.data_xy = [x, y];
            d.data = 0.;
        }
        Phase::Move if d.data != 0. || d.dx.abs() + d.dy.abs() > 4. => {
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
            let (x, y) = (d.data_xy[0] + d.dx, d.data_xy[1] + d.dy);
            let c = s.editor.resolved();
            let target = s
                .editor
                .graph
                .nodes
                .iter()
                .rev()
                .find(|node| {
                    let (left, top) = c.project(node.x, node.y);
                    let more = if expanded(s, node, c.zoom) {
                        EXPANSION * c.zoom
                    } else {
                        0.
                    };
                    node.id != drag
                        && matches!(node.kind, Kind::Output | Kind::Plugin)
                        && x > left - 20.
                        && x < left + NW * c.zoom
                        && y > top - more - 6.
                        && y < top + NH * c.zoom + more + 6.
                })
                .map(|n| n.id.clone());
            if let Some(target) = target {
                s.connect(&drag, &target);
            } else {
                s.notice("Drop the cable on a plug-in or output.");
            }
        }
        _ => {}
    })
}

fn dock(c: Camera, w: f32, h: f32) -> El {
    let small = w < 432.;
    let mut dock = row()
        .key("zoom-controls")
        .h(40.)
        .absolute(12., h - 52.)
        .center_y()
        .px(3.)
        .gap(2.)
        .fill(SURFACE)
        .border(1., border_color(LINE))
        .child(tool("zoom-out", "Zoom out", MINUS, |s| {
            s.editor.zoom(1. / 1.18)
        }))
        .child(
            control("reset-zoom", "Reset zoom to 100%", |s| {
                s.command(crate::shortcuts::Command::ResetZoom)
            })
            .px(3.)
            .w(50.)
            .border(0., SURFACE)
            .fill(SURFACE)
            .child(mono(format!("{:.0}%", 100. * c.zoom)).a11y_hidden()),
        )
        .child(tool("zoom-in", "Zoom in", PLUS, |s| s.editor.zoom(1.18)))
        .child(divider())
        .child(tool(
            "fit",
            "Fit patch in window",
            "M3 9 V4 H9 M15 4 H21 V9 M3 15 V20 H9 M15 20 H21 V15 M8 9 H16 V15 H8 Z",
            |s| s.editor.fit(),
        ));
    if w >= 260. {
        dock = dock.child(tool(
            "arrange",
            "Arrange nodes",
            "M4 4 H10 V10 H4 Z M14 14 H20 V20 H14 Z M10 7 H17 V14",
            State::arrange,
        ));
    }
    if !small {
        dock = dock.child(divider()).child(
            button("add-effect", "+ plug-in", |s| {
                s.inspector = false;
                s.panel(Panel::Library);
            })
            .fill(SURFACE)
            .border(0., SURFACE),
        );
    }
    dock
}
fn map(s: &State, w: f32, h: f32, c: Camera) -> El {
    let small = Camera::default().resolve(&s.editor.graph, 232., 192.);
    let mut shape = Shape::new();
    for n in &s.editor.graph.nodes {
        let (x, y) = small.project(n.x, n.y);
        shape = shape.rect(
            [x - 34., y - 44., NW * small.zoom, NH * small.zoom],
            if s.editor.selected.contains(&n.id) {
                ORANGE
            } else {
                MUTED
            },
        );
    }
    let (x, y) = small.project(-c.x / c.zoom, -c.y / c.zoom);
    let (x, y) = (x - 34., y - 44.);
    let (x2, y2) = (x + w / c.zoom * small.zoom, y + h / c.zoom * small.zoom);
    shape = shape.stroke(vec![[x, y], [x2, y], [x2, y2], [x, y2], [x, y]], 1., ORANGE);
    control("map", "Miniature overview. Fit the patch", |s| {
        s.editor.fit()
    })
    .absolute(w - 176., h - 116.)
    .px(0.)
    .size(164., 104.)
    .clip_soft(0.)
    .fill(SURFACE)
    .child(
        canvas(shape.view_box(164., 104.))
            .size(164., 104.)
            .a11y_hidden(),
    )
}

pub(super) fn patch(s: &State, w: f32, h: f32) -> El {
    s.editor.viewport.set((w, h));
    let c = s.editor.resolved();
    let surface = el()
        .key("blank")
        .label("Clear selection. Drag to pan the patch.")
        .size(w, h)
        .absolute(0., 0.)
        .fill(BG)
        .on_press(|s: &mut State| {
            s.editor.clear_selection();
            s.inspector = false;
        })
        .on_drag(|s: &mut State, d: &mut Drag, _| match d.phase {
            Phase::Down => {
                let c = s.editor.resolved();
                d.data_xy = [c.x, c.y];
            }
            Phase::Move => {
                if d.dx.abs() + d.dy.abs() >= 3. {
                    let c = s.editor.resolved();
                    s.editor.camera = Camera {
                        zoom: c.zoom,
                        x: d.data_xy[0] + d.dx,
                        y: d.data_xy[1] + d.dy,
                    };
                }
            }
            Phase::Up if d.cancelled() => {
                s.editor.camera.x = d.data_xy[0];
                s.editor.camera.y = d.data_xy[1];
            }
            _ => {}
        });
    let mut board = el()
        .key("board")
        .size(w, h)
        .clip_soft(0.)
        .fill(BG)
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
        .child(menu::background(surface, s))
        .child(grid(w, h, c, STRONG.get()));
    let (lines, handles) = wires(s, w, h, c);
    board = board.child(lines).children(handles);
    for n in &s.editor.graph.nodes {
        let (x, y) = c.project(n.x, n.y);
        let full = expanded(s, n, c.zoom);
        let extra = if full { EXPANSION * c.zoom } else { 0. };
        if x > w + 20.
            || y - extra > h + 20.
            || x + NW * c.zoom < -20.
            || y + NH * c.zoom + extra < -20.
        {
            continue;
        }
        board = board.child(menu::node(node(s, n, c, full), s, n));
        if full {
            let z = c.zoom;
            board = board
                .child(knobs::grid(s, n, z).absolute(x + 2. * z, y - extra + 71. * z))
                .child(footer(s, n, z).absolute(x + 2. * z, y - extra + 240. * z));
        }
        if c.zoom > JACK_ZOOM {
            if matches!(n.kind, Kind::Plugin | Kind::Output) {
                board = board.child(jack(s, n, c, false));
            }
            if n.kind != Kind::Output {
                board = board.child(jack(s, n, c, true));
            }
        }
    }
    if s.minimap && w >= 525. && h > 258. {
        board = board.child(map(s, w, h, c));
    }
    let hint = if s.editor.patching.is_some() {
        Some("choose a destination · Esc to cancel")
    } else if !s.editor.has_path() {
        Some("open routing and connect an input to an output")
    } else {
        None
    };
    if let Some(hint) = hint {
        board = board.child(
            mono(hint)
                .absolute(16., 15.)
                .max_w(w - 32.)
                .wrap()
                .color(ORANGE),
        );
    }
    if s.session.changed && s.running() && !s.busy() {
        board = board.child(
            row()
                .absolute(12., 44.)
                .gap(6.)
                .child(button("retry", "retry route", State::update_live))
                .child(button("revert", "restore live", |s| {
                    if let Some(g) = s.session.committed.clone() {
                        s.editor.commit(g, true);
                        s.session.changed = false;
                        s.session.deferred_edit = false;
                        s.sync_graph();
                        s.notice("Restored the live route.");
                    }
                })),
        );
    }
    board.child(dock(c, w, h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec, ElementInfo, Env, Runtime};

    const VIEW: (f32, f32) = (900., 600.);

    fn stage(s: &State, cx: &mut Cx<State>) -> El {
        cx.press_on_return();
        patch(s, VIEW.0, VIEW.1)
    }
    /// "Mic 1", "Compressor" and "Main Output" at a fixed zoom, without audio.
    fn driver(z: f32) -> Runtime<State> {
        let app = App::new(AppSpec {
            on_key: Some(State::key_down),
            ..AppSpec::new("PatchTray board tests", VIEW, State::default, stage)
        })
        .init(move || {
            let mut s = State::default();
            let mut graph = s.editor.graph.clone();
            graph
                .insert_plugin("C:/Fx/Compressor.vst3", "Compressor", None)
                .unwrap();
            s.editor.load(graph);
            s.editor.camera = Camera {
                zoom: z,
                x: 40.,
                y: 40.,
            };
            s
        });
        let mut rt = app.headless_runtime(VIEW, Env::new(true, 1.));
        rt.frame(0.);
        rt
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
        rt.elements()
            .into_iter()
            .find(|e| e.path.starts_with(&card.path) && e.text.as_deref() == Some(n.name.as_str()))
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
            assert_eq!(jack.is_some(), wanted && z > JACK_ZOOM, "{side} at {z}");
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
    fn tiny_cards_centre_their_names_clear_of_edges_and_jacks() {
        for z in [0.15, 0.2, 0.27, JACK_ZOOM, 0.351, 0.36, 0.379] {
            let rt = driver(z);
            for n in &rt.state.editor.graph.nodes {
                let card = card(&rt, n);
                let name = name(&rt, n).unwrap_or_else(|| panic!("no {} at {z}", n.name));
                let (left, right) = gaps(&card, &name);
                assert!(left.min(right) >= 4., "{} at {z}: {left}, {right}", n.name);
                assert!((left - right).abs() < 1.1, "{left}, {right} at {z}");
                let ([_, y, _, h], [_, top, _, height]) = (card.rect, name.rect);
                assert!((top + height / 2. - y - h / 2.).abs() < 1.1, "{z}");
                assert!(top >= y && top + height <= y + h, "{z}");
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
        for z in [0.38, 0.5, 0.729] {
            let rt = driver(z);
            for n in &rt.state.editor.graph.nodes {
                let card = card(&rt, n);
                let name = name(&rt, n).expect("a name");
                let (left, right) = gaps(&card, &name);
                assert!((left - 14.).abs() < 1.1, "{left} at {z}");
                assert!((right - 14.).abs() < 1.1, "{right} at {z}");
                assert!(name.rect[1] + name.rect[3] / 2. < card.rect[1] + card.rect[3] / 2.);
                check_jacks(&rt, n, &name, z);
            }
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
                assert_eq!(name.is_some(), z > 0.1);
                // The first letter belongs to the card, not to a jack.
                let [x, y, w, h] = name.map_or(card.rect, |e| e.rect);
                let x = if z > 0.1 { x + 1. } else { x + w / 2. };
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
}
