//! The parameter page editor: which controls a plug-in shows, and where.
//!
//! The slots stand two across, in the order the card shows them three across,
//! with what can go into them beside them. Pick a slot, then a control for it.
//! Dragging does the same, and every drag also has a button and a key.

use super::*;
use crate::pages::{choices, name, View, MAX_PAGES, SLOTS};
use crate::parameters::{Detail, Param, Phase, Widget};
use rune::{rich, Key, KeyEvent, PayloadHoverPhase, Span};
use std::collections::HashSet;

/// Controls listed at a time. The dialog scrolls as a whole, so a list longer
/// than the slots beside it would push them out of sight.
const LISTED: usize = 10;
const COLUMNS: usize = 2;
/// The slots' share of the width, which keeps them about square.
const SHARE: f32 = 0.42;
/// Below this width they take half, so that a value in them is not cut.
const NARROW: f32 = 400.;
/// A value that is too long for its slot in the usual size.
const SMALL_VALUE: TextStyle = monospace(10., 400.);
/// As high as a slot gets, and the least that holds a control with its tools
/// still in sight below the slots.
const SLOT: f32 = 108.;
const LOW: f32 = 56.;
/// Around the drawing of a control in its slot: the number, the name and the
/// value. It is left out where less than `FACE` remains.
const TEXTS: f32 = 60.;
const FACE: f32 = 22.;
/// What the frame takes of the dialog's height: its title, its foot, the lines
/// between and the space above and below the text.
const FRAME: f32 = 144.;
const SEARCH: &str = "field-pages";
const BACK: &str = "M15 6 L9 12 L15 18";
const FORWARD: &str = "M9 6 L15 12 L9 18";

/// What is being dragged onto a slot.
#[derive(Clone, Copy)]
enum Dragged {
    Slot(usize),
    Control(u32),
}

fn slot_key(slot: usize) -> String {
    format!("page-slot-{slot}")
}

/// The sizes that keep every slot in sight, however low the dialog is, and what
/// is in them whole, however narrow.
struct Fit {
    slot: f32,
    /// Between two slots.
    gap: f32,
    /// Between the parts of the dialog.
    air: f32,
    /// The slots' share of the width.
    share: f32,
    /// Between the slots and the list.
    beside: f32,
    /// Beside the text in a slot, and the width that is left for it.
    inset: f32,
    text: f32,
}

impl Fit {
    /// `width` and `height` are those of the dialog's pane.
    fn new(width: f32, height: f32) -> Self {
        let width = width - 40.;
        let narrow = width < NARROW;
        let mut fit = Self {
            share: if narrow { 0.5 } else { SHARE },
            beside: if narrow { 12. } else { 20. },
            inset: if narrow { 4. } else { 8. },
            ..Self::high(height)
        };
        let slot = (width * fit.share - fit.gap) / COLUMNS as f32;
        // The frame of a slot is drawn inside it.
        fit.text = slot - 2. * (fit.inset + 1.);
        fit
    }

    /// What it reads below its drawing, never cut if it is as long as a number
    /// with its unit is.
    fn value(&self, value: &str) -> El {
        let wide = value.chars().count() as f32 * COLUMN;
        let text = mono(value).max_w_full().truncate();
        if wide <= self.text {
            text
        } else {
            text.font(SMALL_VALUE)
        }
    }

    fn high(dialog: f32) -> Self {
        const REST: Fit = Fit {
            slot: SLOT,
            gap: 8.,
            air: 16.,
            share: SHARE,
            beside: 20.,
            inset: 8.,
            text: 0.,
        };
        let lines = (SLOTS / COLUMNS) as f32;
        let share = |rest: f32, gap: f32| (dialog - FRAME - rest - (lines - 1.) * gap) / lines;
        // The plug-in's name and the pages are above the slots, the tools below.
        let slot = share(46. + 2. * 16. + 58., 8.);
        if slot >= LOW {
            let slot = slot.min(SLOT);
            return Self { slot, ..REST };
        }
        // The tools scroll into sight. The space below the text can go too.
        let slot = share(46. + 2. * 8. - 18., 4.);
        Self {
            slot: slot.clamp(48., LOW),
            gap: 4.,
            air: 8.,
            ..REST
        }
    }
}

/// Runs `action` and leaves focus on the button, also while it can do nothing
/// more. On a slot, Backspace clears that, and nobody aimed at one here. The
/// press can move the list, whose rows then take no second click: see `choice`.
fn stay(button: El, action: impl Fn(&mut State) + 'static) -> El {
    let key = button.key_ref().unwrap_or_default().to_owned();
    button.on_press(dialogs::answer(key.clone(), move |s, tx| {
        action(s);
        if tx.by_keys() {
            // It is about the slot. In a low window that can be out of sight,
            // but what has focus never is.
            tx.scroll_into_view(slot_key(s.pages.slot));
            tx.scroll_into_view(key.clone());
        }
    }))
}

/// The same for a button that `stays` says is gone after its press. The page on
/// show takes focus then, where a key changes nothing.
fn stay_while(
    button: El,
    stays: impl Fn(&State) -> bool + 'static,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let key = button.key_ref().unwrap_or_default().to_owned();
    button.on_press(dialogs::answer(key, move |s, tx| {
        action(s);
        let page = s.paged_node().map(|node| View::new(node, &s.params).page);
        if let Some(page) = page.filter(|_| !stays(s)) {
            let ring = tx.by_keys();
            focus_in_view(tx, format!("page-tab-{page}"), &[], ring);
        }
    }))
}

/// How many pages the plug-in has now.
fn count(s: &State) -> usize {
    let view = s.paged_node().map(|node| View::new(node, &s.params));
    view.map_or(0, |view| view.grids.len())
}

/// A state in a word, what it means here, and the button that acts on it.
fn told(word: &str, ink: Color, text: impl Into<String>, action: Option<El>) -> El {
    state(word, ink)
        .child(midi::announced("status", text.into()))
        .children(action)
}

pub(super) fn panel(s: &State, width: f32, height: f32) -> El {
    let fit = Fit::new(width, height);
    let body = col().key("pages").w_full().gap(fit.air);
    let Some(node) = s.paged_node() else {
        return body.child(told(
            "Gone",
            MUTED,
            "This plug-in is no longer in the patch.",
            None,
        ));
    };
    let view = View::new(node, &s.params);
    let kind = if view.custom[view.page] {
        flag("Customized", INK)
    } else {
        flag("Automatic", MUTED)
    };
    let title = row()
        .w_full()
        .gap(8.)
        .center_y()
        // The name is the user's own, so it keeps its case. A longer one goes
        // on in a second line: focus never comes here, so no tooltip would
        // open for the keyboard.
        .child(
            label(node.name.clone())
                .role("heading")
                .wrap_anywhere()
                .max_lines(2)
                .shrink()
                .help_when_truncated(node.name.clone())
                .min_w(0.),
        )
        .child(dashes().shrink_by(0.))
        .child(spacer())
        .child(kind.shrink_by(0.));
    let card = col()
        .w_frac(fit.share)
        .shrink_by(0.)
        .gap(10.)
        .child(slots(s, &view, &fit))
        .child(tools(s, &view));
    // Beside the slots, so that a hint that comes or goes moves none of them.
    // With nothing to choose from yet, the reason takes the list's place. What
    // a choice brings or settles is below the list, which stays where it is.
    let beside = col()
        .gap(fit.air)
        .children(hints(s, &view))
        .children(view.ready.then(|| picker(s, &view).w_full()))
        .children(
            view.ready
                .then(|| after_a_choice(s, &view))
                .into_iter()
                .flatten(),
        );
    body.child(title).child(tabs(&view)).child(
        row()
            .w_full()
            .gap(fit.beside)
            .items_start()
            .child(card)
            .child(beside.w(0.).min_w(0.).grow(1.)),
    )
}

/// The foot of the dialog, which stays in sight however low the window is.
/// `width` is that of its pane.
pub(super) fn actions(s: &State, width: f32) -> El {
    let main = |key, name, short| dialogs::reply(width, dialogs::main_one, key, name, short);
    let done = main("pages-done", "Done", "done").on_press(State::cancel_dialog);
    let Some(node) = s.paged_node() else {
        return dialogs::foot_with(width, None).child(done.autofocus());
    };
    let view = View::new(node, &s.params);
    let plain = |key, name, short| dialogs::reply(width, dialogs::plain, key, name, short);
    let reset = stay(
        plain("pages-reset-all", "reset all", "reset all"),
        State::reset_pages,
    )
    .label("Reset all pages")
    .help("Let the plugin's main controls fill every page.")
    .description("Let the plug-in's main controls fill every page.")
    .pending(!view.customized);
    let foot = dialogs::foot_with(width, Some(reset));
    // Every edit is already in the patch. While the live route still needs
    // it, that button is the one the dialog asks for. Done keeps its place.
    if view.ready && s.pages_await_route() {
        let update = stay(
            main("pages-apply", "update route", "update"),
            State::update_live,
        );
        let done = plain("pages-done", "Done", "done").on_press(State::cancel_dialog);
        foot.child(update.pending(s.busy())).child(done)
    } else {
        foot.child(done)
    }
}

/// The pages as one segmented control, and what changes the page itself.
fn tabs(view: &View) -> El {
    let tabs = (0..view.grids.len()).map(|page| {
        let kind = if view.custom[page] {
            "customized"
        } else {
            "automatic"
        };
        segment(
            format!("page-tab-{page}"),
            (page + 1).to_string(),
            page == view.page,
            move |s| s.show_page(page),
        )
        .label(format!("Page {}, {kind}", page + 1))
    });
    let mut line = row()
        .w_full()
        .gap(8.)
        .center_y()
        .flex_wrap()
        .child(segmented("Page", tabs).focus_group_active(format!("page-tab-{}", view.page)));
    if view.grids.len() < MAX_PAGES {
        line = line.child(
            stay_while(
                button("page-add", "+ page", |_| {}),
                |s| count(s) < MAX_PAGES,
                State::add_page,
            )
            .label("Add a page")
            .off(!view.ready),
        );
    }
    // One of the two always stands here. If the first change of a page brought
    // it, the line could wrap, and everything below would move.
    line.child(spacer())
        .child(if view.removable && view.page + 1 == view.grids.len() {
            stay_while(
                button("page-remove", "remove page", |_| {}),
                |_| false,
                State::remove_page,
            )
        } else {
            stay(
                button("page-reset", "reset page", |_| {}),
                State::reset_page,
            )
            .help("Let the plugin's main controls fill this page.")
            .description("Let the plug-in's main controls fill this page.")
            .pending(!view.resettable())
        })
}

/// What keeps the pages from being complete, if anything, when they are opened.
fn hints(s: &State, view: &View) -> Vec<El> {
    let id = &s.pages.node;
    let mut hints = Vec::new();
    if !view.ready {
        let retry = id.clone();
        hints.push(match (s.params.phase(id), s.params.error(id)) {
            (Phase::Failed, error) => told(
                "Error",
                DANGER,
                error.unwrap_or("The control list is unavailable."),
                Some(stay_while(
                    button("pages-retry", "retry", |_| {}),
                    |_| false,
                    move |s| s.params.retry(&retry),
                )),
            ),
            (Phase::Discovering, _) => scanning("Loading")
                .child(midi::announced("status", "Loading the plug-in's controls…")),
            _ => told(
                "Not loaded",
                MUTED,
                "Start audio to load this plug-in's controls. Saved slots can be moved or cleared \
                 until then.",
                None,
            ),
        });
        return hints;
    }
    if view.hidden > 0 {
        let (pages, them) = if view.hidden == 1 {
            ("page is", "it")
        } else {
            ("pages are", "them")
        };
        hints.push(told(
            "Hidden",
            ORANGE,
            format!(
                "{} saved {pages} hidden: the plug-in has fewer controls now.",
                view.hidden
            ),
            Some(stay_while(
                button("pages-hidden", format!("show {them}"), |_| {}),
                |_| false,
                State::show_hidden_pages,
            )),
        ));
    }
    hints
}

/// What the last choice still needs, or what the next one can settle.
fn after_a_choice(s: &State, view: &View) -> Vec<El> {
    let id = &s.pages.node;
    let mut hints = Vec::new();
    let missing = view.grid().iter().flatten();
    let missing = missing
        .filter(|param| s.params.param(id, **param).is_none())
        .count();
    if missing > 0 {
        let slots = if missing == 1 {
            "slot points"
        } else {
            "slots point"
        };
        hints.push(told(
            "Missing",
            DANGER,
            format!("{missing} {slots} to a control this plug-in no longer has. Choose another or clear it."),
            None,
        ));
    }
    let lost = s.unpaged_mappings();
    if !lost.is_empty() {
        hints.push(told(
            "Off page",
            ORANGE,
            format!(
                "On no page, so its MIDI mapping has a problem: {}.",
                lost.join(", ")
            ),
            None,
        ));
    }
    if s.pages_await_route() {
        // Its button is in the foot. See `actions`.
        hints.push(told(
            "Not live yet",
            ORANGE,
            "Update the live route so that the plug-in and MIDI follow these pages.",
            None,
        ));
    }
    hints
}

fn slots(s: &State, view: &View, fit: &Fit) -> El {
    let mapped = s.mapped_params();
    let mut grid = col()
        .w_full()
        .gap(fit.gap)
        .role("radiogroup")
        .label(format!("Slots of page {}", view.page + 1))
        .focus_group()
        .focus_group_active(slot_key(s.pages.slot));
    for line in 0..SLOTS / COLUMNS {
        let cells = (0..COLUMNS).map(|column| slot(s, view, &mapped, line * COLUMNS + column, fit));
        grid = grid.child(row().w_full().gap(fit.gap).children(cells));
    }
    grid
}

fn slot(s: &State, view: &View, mapped: &HashSet<u32>, slot: usize, fit: &Fit) -> El {
    let height = fit.slot;
    let node = &s.pages.node;
    let id = view.grid()[slot];
    let param = id.and_then(|id| s.params.param(node, id));
    let title = match id {
        Some(id) => name(&s.params, node, id),
        None if view.editable() => "Empty".into(),
        None => "Automatic".into(),
    };
    let mut details = Vec::new();
    // What the corner of the slot says in short.
    let mut marks = Vec::new();
    let mut problem = false;
    if let Some(param) = param {
        details.push(match param.detail {
            Detail::Partial | Detail::Loading if param.text().is_none() => "loading…".into(),
            _ => param
                .text()
                .unwrap_or_else(|| format!("{:.0}%", param.value * 100.)),
        });
    } else if id.is_some() {
        problem = view.ready;
        details.push(
            if problem {
                "missing from plug-in"
            } else {
                "not loaded"
            }
            .into(),
        );
    } else {
        details.push(
            match (view.ready, view.editable()) {
                (true, _) => "choose a control from the list",
                (false, true) => "no control",
                (false, false) => "fills itself when loaded",
            }
            .into(),
        );
    }
    if let Some(id) = id {
        if mapped.contains(&id) {
            details.push("MIDI".into());
            marks.push("midi".to_owned());
        }
        let mut others = view.places(id).filter(|place| *place != (view.page, slot));
        if let Some((page, _)) = others.next() {
            marks.push(if page == view.page {
                "twice".to_owned()
            } else {
                format!("also p{}", page + 1)
            });
            details.push(if page == view.page {
                "also on this page".into()
            } else {
                format!("also on page {}", page + 1)
            });
        }
    }
    let selected = s.pages.slot == slot;
    let over = s.pages.over == Some(slot);
    let number = slot + 1;
    let corner = row()
        .w_full()
        .gap(6.)
        .child(if selected {
            tiny(format!("[ {number} ]")).color(ORANGE)
        } else {
            // Lighter than a caption, for the tint of an empty slot.
            tiny(number.to_string()).color(MUTED)
        })
        .child(spacer())
        .child(tiny(marks.join(" · ")).color(MUTED).truncate().min_w(0.));
    let room = (height - TEXTS).min(38.);
    let (sign, below) = match (id, param) {
        (Some(_), Some(param)) => (face(param, room), fit.value(&details[0])),
        (Some(_), None) if problem => (
            mono("[ ? ]").color(DANGER),
            fit.value("missing").color(DANGER),
        ),
        (Some(_), None) => (mono("[ … ]"), fit.value("not loaded")),
        // What a press on it starts, as on the card of the old editor.
        (None, _) if view.ready => (mono("[ + ]").color(ORANGE), fit.value("add").color(ORANGE)),
        (None, _) if view.editable() => (mono("[ ]"), fit.value("no control")),
        (None, _) => (mono("[ … ]"), fit.value("fills itself")),
    };
    // Without room for both, a slot that has a name shows no sign.
    let sign = (id.is_none() || room >= FACE).then_some(sign);
    let add = id.is_none() && view.ready;
    let edge = if over || selected {
        ORANGE
    } else if problem {
        DANGER
    } else if add {
        ORANGE.alpha(if STRONG.get() { 1. } else { 0.6 })
    } else {
        border_color(EDGE)
    };
    let spoken = if add {
        // The word that it shows, and that a voice command would say.
        "add a control from the list".into()
    } else {
        details.join(", ")
    };
    // The whole of what is cut below, for the pointer and for the keyboard.
    let whole = format!("{title}  ·  {}", details.join("  ·  "));
    let mut cell = col()
        .key(slot_key(slot))
        // What it reads follows the plug-in, and a press only chooses it.
        .data(steady::For::the(id))
        .data(steady::Does("choose"))
        .role("radio")
        .checked(selected)
        .label(format!("Slot {number}, {title}, {spoken}"))
        // Only words of ours are drawn differently, not a value of the plug-in.
        .help(if problem {
            midi::drawn(&whole)
        } else {
            whole.clone()
        })
        .description(whole)
        .focusable(true)
        .grow(1.)
        .w(0.)
        .min_w(0.)
        .h(height)
        .px(fit.inset)
        .py(((height - 46.) / 2.).clamp(1., 7.))
        .items_center()
        .fill(if over {
            LINE
        } else if selected {
            RAISED
        } else if add {
            ORANGE.alpha(0.05)
        } else {
            BG
        })
        .border(1., edge)
        .hover_fill(RAISED)
        .on_press(move |s: &mut State| s.pages.slot = slot)
        .on_key(move |s: &mut State, event: &KeyEvent, tx: &mut Tx| key(s, event, tx, slot))
        .child(corner.a11y_hidden())
        .child(
            el().w_full()
                .grow(1.)
                .min_h(0.)
                .center()
                .children(sign)
                .a11y_hidden(),
        )
        .children(id.map(|_| {
            let name = label(title).max_w_full().truncate().a11y_hidden();
            if fit.share == SHARE {
                name
            } else {
                name.font(CAPTION)
            }
        }))
        .child(below.a11y_hidden());
    if id.is_none() {
        // Dashed for as long as nothing is in it, also while it is selected.
        cell = cell.border_dash(DASH[0], DASH[1]);
    }
    if selected {
        // In a low window it opens on a slot that would be out of sight.
        cell = cell
            .autofocus()
            .on_mount(move |_: &mut State, tx: &mut Tx| tx.scroll_into_view(slot_key(slot)));
    }
    if view.editable() {
        cell = cell
            .on_payload_hover(move |s: &mut State, hover, _| {
                if hover.phase() != PayloadHoverPhase::Leave {
                    s.pages.over = Some(slot);
                } else if s.pages.over == Some(slot) {
                    s.pages.over = None;
                }
            })
            .on_payload_drop_as(
                move |s: &mut State, dragged: &Dragged, _, _| match *dragged {
                    Dragged::Slot(from) => s.move_slot(from, slot),
                    Dragged::Control(param) => s.assign_slot(slot, param),
                },
            );
        if id.is_some() {
            cell = cell.drag_payload(Dragged::Slot(slot));
        }
    }
    cell
}

/// The control as it looks on the card, but grey: it cannot be turned here.
fn face(param: &Param, size: f32) -> El {
    canvas(drawing(param).view_box(48., 48.)).size(size, size)
}

fn drawing(param: &Param) -> Shape {
    let value = param.value as f32;
    // With stronger borders the track is as light as this. The value is not.
    let lit = if STRONG.get() { INK } else { MUTED };
    if param.widget == Widget::Toggle || param.steps == 1 {
        let on = value >= 0.5;
        Shape::new()
            .rect(
                [4., 13., 40., 22.],
                if on { lit } else { border_color(EDGE) },
            )
            .rect([5.5, 14.5, 37., 19.], BG)
            .rect([if on { 25. } else { 8. }, 17., 15., 14.], lit)
    } else {
        let angle = |v: f32| (135. + 270. * v).to_radians();
        let at = |r: f32| {
            let angle = angle(value);
            [24. + r * angle.cos(), 24. + r * angle.sin()]
        };
        let arc = |to: f32| Path::arc([24., 24.], 20., angle(0.), angle(to));
        let track = Shape::new().stroke_path(&arc(1.), 3.5, LineCap::Butt, border_color(LINE));
        let track = if value > 0.002 {
            track.stroke_path(&arc(value), 3.5, LineCap::Butt, lit)
        } else {
            track
        };
        track.line(at(4.), at(14.), 2., LineCap::Butt, INK)
    }
}

/// Arrows choose a slot by its position, with Ctrl they carry its control
/// along, and Delete clears it. Each of them also brings back a slot that the
/// wheel took out of sight, at an edge too.
fn key(s: &mut State, event: &KeyEvent, tx: &mut Tx, slot: usize) -> bool {
    let column = slot % COLUMNS;
    let to = match event.key {
        Key::Left if column > 0 => slot - 1,
        Key::Right if column + 1 < COLUMNS => slot + 1,
        Key::Up if slot >= COLUMNS => slot - COLUMNS,
        Key::Down if slot + COLUMNS < SLOTS => slot + COLUMNS,
        Key::Left | Key::Right | Key::Up | Key::Down => slot,
        Key::Delete | Key::Backspace => {
            s.clear_slot(slot);
            slot
        }
        _ => return false,
    };
    let mut focus = slot;
    if to != slot {
        if event.mods.ctrl {
            s.move_slot(slot, to);
        } else {
            s.pages.slot = to;
        }
        focus = s.pages.slot;
    }
    focus_in_view(tx, slot_key(focus), &[], true);
    true
}

/// The selected slot's actions.
fn tools(s: &State, view: &View) -> El {
    let slot = s.pages.slot.min(SLOTS - 1);
    let filled = view.grid()[slot].is_some();
    // What cannot be used keeps focus: it can be the button of the last press.
    let step = |key: &str, name: &str, icon: &str, to: Option<usize>| {
        let to = to.filter(|_| filled);
        stay(tool(key, name, icon, |_| {}), move |s| {
            if let Some(to) = to {
                s.move_slot(slot, to);
            }
        })
        .pending(to.is_none())
    };
    let buttons = row()
        .w_full()
        .gap(4.)
        .center_y()
        .child(step(
            "slot-back",
            "Move control to the previous slot",
            BACK,
            slot.checked_sub(1),
        ))
        .child(step(
            "slot-forward",
            "Move control to the next slot",
            FORWARD,
            Some(slot + 1).filter(|to| *to < SLOTS),
        ))
        .child(spacer())
        .child(
            stay(
                button("slot-clear", "clear", |_| {})
                    .label(format!("Clear slot {}", slot + 1))
                    .help("Delete"),
                move |s| {
                    if filled {
                        s.clear_slot(slot);
                    }
                },
            )
            .pending(!filled),
        );
    col().w_full().gap(6.).child(buttons).child(
        // Short enough for one line beside the list of a small window.
        tiny("drag or ctrl + arrows").w_full().wrap().a11y_value(
            "Drag slots to reorder them, or use Control and the arrow keys. Delete clears a slot.",
        ),
    )
}

/// Everything that can go into the selected slot.
fn picker(s: &State, view: &View) -> El {
    let node = &s.pages.node;
    let slot = s.pages.slot.min(SLOTS - 1);
    let body = col().gap(8.);
    let found = choices(view, node, &s.params, &s.pages.search.text);
    let pages = found.len().div_ceil(LISTED).max(1);
    let page = s.pages.list.min(pages - 1);
    let title = format!("slot {}", slot + 1);
    let room = COLUMN * title.len() as f32 + 1.;
    let title = heading(title).shrink_by(0.);
    // The dashes give way first, and then what turns the list goes below.
    let mut head = row()
        .w_full()
        .min_h(28.)
        .gap(8.)
        .center_y()
        .flex_wrap()
        .child(
            // The dashes are whole or absent: where they do not fit, they go to a
            // second line, which is out of sight.
            row()
                .key("slot-dashes")
                .grow(1.)
                .w(0.)
                .min_w(room)
                .h(LABEL.line_px())
                .gap(8.)
                .flex_wrap()
                .items_start()
                .clip_soft(0.)
                .child(title.label(format!("Choose a control for slot {}", slot + 1)))
                .child(dashes().shrink_by(0.)),
        );
    if pages > 1 {
        // As on the card: `◀ 1/2 ▶`, with the page in orange.
        let turn = |key: &str, name: &str, sign: &str, to: Option<usize>| {
            control(key, name, move |s| s.pages.list = to.unwrap_or(page))
                .help(name.to_lowercase())
                .description("")
                .size(28., 28.)
                .px(0.)
                .border(1., Color::TRANSPARENT)
                .child(mono(sign).group_color(INK).a11y_hidden())
                .pending(to.is_none())
        };
        let shown = (page + 1).to_string();
        let ink = vec![Span::new(0, shown.len()).color(ORANGE)];
        // The same room for every page, so that the signs stay in place.
        let digits = COLUMN * (2 * pages.to_string().len() + 1) as f32;
        head = head.child(
            row()
                .shrink_by(0.)
                .center_y()
                .child(turn(
                    "choices-back",
                    "Previous page",
                    "◀",
                    page.checked_sub(1),
                ))
                .child(
                    row().w(digits.max(24.)).center().child(
                        rich(format!("{shown}/{pages}"), ink)
                            .font(LABEL)
                            .color(MUTED)
                            .a11y_value(format!("Controls, page {shown} of {pages}")),
                    ),
                )
                .child(turn(
                    "choices-forward",
                    "Next page",
                    "▶",
                    Some(page + 1).filter(|to| *to < pages),
                )),
        );
    }
    // Return takes the first one that is in the list below.
    let first = found.get(page * LISTED).map(|(id, _)| *id);
    let body = body.child(head).child(
        field(SEARCH, "Find by name or section", &s.pages.search, |s| {
            &mut s.pages.search
        })
        .w_full()
        .on_input_change(|s: &mut State, _| s.pages.list = 0)
        .on_submit(move |s: &mut State, _| {
            if let (Some(id), false) = (first, s.pages.search.text.trim().is_empty()) {
                s.assign_slot(s.pages.slot, id);
                s.pages.search = TextEdit::new("");
                s.pages.list = 0;
            }
        }),
    );
    if found.is_empty() {
        let (word, text) = if !s.pages.search.text.trim().is_empty() {
            ("No match", "No other control matches.")
        } else if s.params.featured(node).is_empty() {
            ("Empty", "This plug-in has no controls for its pages.")
        } else {
            ("All placed", "Every control is on this page.")
        };
        return body.child(told(word, MUTED, text, None));
    }
    let shown = found
        .into_iter()
        .skip(page * LISTED)
        .take(LISTED)
        .enumerate();
    let options = shown.map(|(index, (id, on))| choice(s, slot, index, id, on));
    body.child(
        col()
            .w_full()
            .role("group")
            .label("Controls")
            .border_sides([0., 0., 1., 0.], border_color(LINE))
            .children(options),
    )
}

fn choice(s: &State, slot: usize, index: usize, id: u32, on: Option<usize>) -> El {
    let node = &s.pages.node;
    let title = name(&s.params, node, id);
    let group = s
        .params
        .param(node, id)
        .map(|p| p.group.clone())
        .unwrap_or_default();
    let place = on.map(|page| format!("page {}", page + 1));
    let mut spoken = format!("Put {title} in slot {}", slot + 1);
    if !group.is_empty() {
        spoken = format!("{spoken}, {group}");
    }
    if let Some(place) = &place {
        spoken = format!("{spoken}, now on {place}");
    }
    let line = row()
        .key(format!("choice-{index}"))
        .data(steady::For::the(id))
        .role("button")
        .label(spoken)
        .focusable(true)
        .w_full()
        .h(31.)
        .px(4.)
        .gap(10.)
        .center_y()
        .border_sides([1., 0., 0., 0.], border_color(LINE))
        .hover_fill(RAISED)
        .press_fill(LINE)
        .drag_payload(Dragged::Control(id))
        // The next control comes up in its place, and is another one.
        .on_press(dialogs::answer(format!("choice {id}"), move |s, tx| {
            s.assign_slot(s.pages.slot, id);
            // The next control takes this row's place, unless it was the last.
            let left = s.paged_node().map_or(0, |node| {
                let view = View::new(node, &s.params);
                let left = choices(&view, &node.id, &s.params, &s.pages.search.text).len();
                left.saturating_sub(s.pages.list * LISTED)
            });
            if left <= index {
                let ring = tx.by_keys();
                focus_in_view(tx, SEARCH, &[], ring);
            }
        }))
        // The section gives way first, then the name.
        .child(midi::cut(label(title.clone()), &title).a11y_hidden())
        .child(spacer())
        .children((!group.is_empty()).then(|| {
            mono(group.clone())
                .color(DIM)
                .max_w(170.)
                .truncate()
                .help_when_truncated(group)
                .shrink_by(8.)
                .a11y_hidden()
        }))
        .children(place.map(|place| mono(place).shrink_by(0.).a11y_hidden()));
    midi::in_full(line, "name", &title)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::fixture;
    use crate::ui::knobs::tests::picture;
    use crate::ui::midi::tests::{poll, rings};
    use rune::{App, AppSpec, ElementInfo, Env, Mods, Runtime};

    fn driver(scene: impl Fn(&mut State) + 'static, w: f32, h: f32) -> Runtime<State> {
        let app = App::new(AppSpec {
            poll: Some(poll),
            on_key: Some(State::key_down),
            ..AppSpec::new(
                "PatchTray pages tests",
                (w, h),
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
            .headless_runtime((w, h), Env::new(true, 1.));
        rt.frame(0.);
        rt
    }

    #[track_caller]
    fn find(rt: &Runtime<State>, key: &str) -> ElementInfo {
        let found = rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key));
        found.unwrap_or_else(|| panic!("no control '{key}'"))
    }

    /// Presses the middle of a control, which must be there to be pressed.
    #[track_caller]
    fn press(rt: &mut Runtime<State>, key: &str) {
        press_for(rt, key, 2);
    }

    /// The same with so many frames after it.
    #[track_caller]
    fn press_for(rt: &mut Runtime<State>, key: &str, frames: usize) {
        let control = find(rt, key);
        let [x, y, w, h] = control.rect;
        let (x, y) = (x + w / 2., y + h / 2.);
        let [left, top, width, height] = control.visible;
        assert!(
            (left..left + width).contains(&x) && (top..top + height).contains(&y),
            "'{key}' is out of sight"
        );
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..frames {
            rt.frame(0.016);
        }
    }

    /// Whether all of it can be seen.
    fn whole(e: &ElementInfo) -> bool {
        e.rect[2] > 0. && (0..4).all(|i| (e.rect[i] - e.visible[i]).abs() < 0.6)
    }

    fn view(rt: &Runtime<State>) -> View {
        View::new(rt.state.paged_node().unwrap(), &rt.state.params)
    }

    /// A live route that does not have the control in slot 1 yet.
    fn awaiting(s: &mut State) {
        fixture::open(s, 40);
        s.session.running = true;
        s.session.committed = Some(s.editor.graph.clone());
        s.assign_slot(0, 38);
        s.pages.slot = 0;
        assert!(s.pages_await_route());
    }

    fn stroke(rt: &mut Runtime<State>, key: Key, ctrl: bool) {
        rt.key(KeyEvent {
            key,
            mods: Mods {
                cmd: ctrl,
                ctrl,
                ..Mods::default()
            },
        });
        rt.frame(0.016);
    }

    fn focused(rt: &Runtime<State>) -> String {
        let element = rt.elements().into_iter().find(|e| e.focused);
        element.and_then(|e| e.key).unwrap_or_default().to_string()
    }

    fn grid(rt: &Runtime<State>) -> Vec<Option<u32>> {
        View::new(rt.state.paged_node().unwrap(), &rt.state.params)
            .grid()
            .to_vec()
    }

    #[test]
    fn a_page_is_edited_with_the_pointer() {
        let mut rt = driver(|s| fixture::open(s, 10), 1280., 800.);
        assert_eq!(grid(&rt), [0, 3, 6, 9, 1, 2].map(Some));
        press(&mut rt, "page-slot-1");
        press(&mut rt, "slot-clear");
        assert_eq!(grid(&rt)[1], None);
        press(&mut rt, "choice-0");
        assert_eq!(grid(&rt)[1], Some(3));
        // Dragging one slot onto another swaps them.
        let (from, to) = (
            rt.find("page-slot-0").unwrap(),
            rt.find("page-slot-3").unwrap(),
        );
        rt.pointer_down(from.0, from.1);
        rt.pointer_move(from.0 + 12., from.1 + 6.);
        rt.frame(0.032);
        rt.pointer_move(to.0, to.1);
        rt.frame(0.048);
        assert_eq!(rt.state.pages.over, Some(3));
        rt.pointer_up(to.0, to.1);
        rt.frame(0.064);
        assert_eq!(grid(&rt), [9, 3, 6, 0, 1, 2].map(Some));
        assert_eq!((rt.state.pages.over, rt.state.pages.slot), (None, 3));
        press(&mut rt, "page-tab-1");
        assert_eq!(grid(&rt)[0], Some(4));
        press(&mut rt, "page-add");
        assert!(grid(&rt).iter().all(Option::is_none));
        press(&mut rt, "page-remove");
        press(&mut rt, "pages-reset-all");
        assert_eq!(grid(&rt), [0, 3, 6, 9, 1, 2].map(Some));
    }

    #[test]
    fn a_page_is_edited_with_the_keyboard() {
        let mut rt = driver(|s| fixture::open(s, 10), 1280., 800.);
        for _ in 0..12 {
            if focused(&rt) == "page-slot-0" {
                break;
            }
            stroke(&mut rt, Key::Tab, false);
        }
        assert_eq!(focused(&rt), "page-slot-0");
        stroke(&mut rt, Key::Down, false);
        assert_eq!(
            (focused(&rt).as_str(), rt.state.pages.slot),
            ("page-slot-2", 2)
        );
        stroke(&mut rt, Key::Right, true);
        assert_eq!(
            (focused(&rt).as_str(), rt.state.pages.slot),
            ("page-slot-3", 3)
        );
        assert_eq!(grid(&rt), [0, 3, 9, 6, 1, 2].map(Some));
        stroke(&mut rt, Key::Delete, false);
        assert_eq!((focused(&rt).as_str(), grid(&rt)[3]), ("page-slot-3", None));
        assert_eq!(rt.state.dialog, Dialog::Pages);
        stroke(&mut rt, Key::Escape, false);
        assert_eq!(rt.state.dialog, Dialog::None);
        rt.state.history(false);
        assert_eq!(grid(&rt), [0, 3, 9, 6, 1, 2].map(Some));
    }

    #[test]
    fn done_closes_the_dialog_and_keeps_the_edits() {
        let mut rt = driver(|s| fixture::open(s, 10), 1280., 800.);
        press(&mut rt, "slot-clear");
        press(&mut rt, "pages-done");
        assert_eq!(rt.state.dialog, Dialog::None);
        assert_eq!(
            grid(&rt),
            [None, Some(3), Some(6), Some(9), Some(1), Some(2)]
        );
    }

    // ------------------------------------------------------- What is in sight

    /// The windows, and the interface sizes in them, from roomy to the least.
    const SIZES: [((f32, f32), u32); 7] = [
        ((1280., 1000.), 100),
        ((1280., 768.), 100),
        ((1280., 768.), 150),
        ((800., 600.), 100),
        ((760., 500.), 100),
        ((533., 400.), 100),
        ((860., 560.), 150),
    ];
    /// Too low for all six slots at once.
    const LOW: [((f32, f32), u32); 4] = [
        ((760., 500.), 150),
        ((640., 480.), 150),
        ((533., 400.), 125),
        ((533., 400.), 150),
    ];

    /// `scene` in a window and at an interface size.
    fn sized(scene: fn(&mut State), (w, h): (f32, f32), scale: u32) -> Runtime<State> {
        let mut rt = driver(
            move |s| {
                scene(s);
                s.settings.preferences.ui_scale = scale;
            },
            w,
            h,
        );
        rt.frame(0.016);
        rt
    }

    fn large(s: &mut State) {
        fixture::open(s, 40);
    }

    /// Pages in every condition that adds something to the dialog.
    fn conditions() -> [(&'static str, fn(&mut State)); 6] {
        [
            ("automatic", |s| fixture::open(s, 40)),
            ("unloaded", |s| fixture::open(s, 0)),
            ("missing", |s| {
                fixture::open_with(s, 1, serde_json::json!({ "paramPages": [[0, 0, 77]] }))
            }),
            ("hidden", |s| {
                fixture::open_with(s, 4, serde_json::json!({ "paramPages": [null, [1]] }))
            }),
            ("awaiting", awaiting),
            ("empty page", |s| {
                fixture::open(s, 10);
                s.add_page();
            }),
        ]
    }

    #[test]
    fn the_answers_and_every_slot_are_in_sight_when_it_opens() {
        for (name, scene) in conditions() {
            for ((w, h), scale) in SIZES {
                let mut rt = driver(
                    move |s| {
                        scene(s);
                        s.settings.preferences.ui_scale = scale;
                    },
                    w,
                    h,
                );
                rt.frame(0.016);
                let at = format!("{name}, {w}x{h} at {scale}%");
                let mut keys = vec!["pages-reset-all", "pages-done"];
                if name == "awaiting" {
                    keys.push("pages-apply");
                }
                let pane = find(&rt, "dialog-Pages").rect;
                for key in keys {
                    let button = find(&rt, key);
                    assert!(whole(&button), "{at}: {key} is cut off");
                    assert!(
                        button.rect[1] + button.rect[3] <= pane[1] + pane[3],
                        "{at}: {key} is outside the dialog"
                    );
                    // In the foot, below everything that scrolls.
                    let text = find(&rt, "dialog-scroll").rect;
                    assert!(button.rect[1] >= text[1] + text[3], "{at}: {key}");
                }
                for slot in 0..SLOTS {
                    let slot = find(&rt, &slot_key(slot));
                    assert!(whole(&slot), "{at}: {:?} is cut off", slot.key);
                    assert!(slot.rect[2] >= 24. && slot.rect[3] >= 24., "{at}");
                }
                // Focus starts on one of them, so on something that is seen.
                assert_eq!(focused(&rt), slot_key(rt.state.pages.slot), "{at}");
                // What a slot says fits in it: no line is cut at its edges.
                let all = rt.elements();
                for e in all.iter().filter(|e| e.path.contains("page-slot-")) {
                    let top_and_bottom = (e.rect[1] - e.visible[1]).abs() < 0.6
                        && (e.rect[3] - e.visible[3]).abs() < 0.6;
                    assert!(top_and_bottom, "{at}: {:?}", e.text);
                    if e.text.is_none() {
                        continue;
                    }
                    let slot = all.iter().find(|slot| {
                        let key = slot.key.as_deref();
                        key.is_some_and(|key| key.starts_with("page-slot-") && e.path.contains(key))
                    });
                    let ([_, y, _, h], [_, top, _, height]) = (e.rect, slot.unwrap().rect);
                    assert!(
                        y >= top && y + h <= top + height,
                        "{at}: {:?} sticks out of its slot",
                        e.text
                    );
                }
            }
        }
    }

    #[test]
    fn the_selected_slot_is_whole_wherever_it_moves() {
        the_selected_slot_is_whole_in([SIZES[1], SIZES[5], LOW[3]]);
    }

    #[test]
    #[ignore = "the same in every window, which takes most of a minute"]
    fn the_selected_slot_is_whole_wherever_it_moves_everywhere() {
        the_selected_slot_is_whole_in(SIZES.into_iter().chain(LOW));
    }

    fn the_selected_slot_is_whole_in(sizes: impl IntoIterator<Item = ((f32, f32), u32)>) {
        for (size, scale) in sizes {
            for (name, scene) in conditions() {
                let rt = sized(scene, size, scale);
                if view(&rt).ready {
                    let at = format!("{name}, {size:?} at {scale}%");
                    let slot = slot_key(rt.state.pages.slot);
                    assert_eq!(focused(&rt), slot, "{at}");
                    let slot = find(&rt, &slot);
                    assert!(whole(&slot), "{at}, opening: {:?}", slot.visible);
                }
            }
            // It can also open on another slot than the first.
            let last: fn(&mut State) = |s| {
                large(s);
                s.pages.slot = SLOTS - 1;
            };
            let mut rt = sized(last, size, scale);
            let seen = |rt: &Runtime<State>, what: &str| {
                let slot = find(rt, &slot_key(rt.state.pages.slot));
                assert_eq!(focused(rt), slot_key(rt.state.pages.slot), "{what}");
                let at = format!("{what}, slot {:?}, {size:?} at {scale}%", slot.key);
                assert!(whole(&slot), "{at}: {:?} of {:?}", slot.visible, slot.rect);
            };
            seen(&rt, "the last slot");
            for ctrl in [false, true] {
                for arrow in [
                    Key::Up,
                    Key::Up,
                    Key::Right,
                    Key::Down,
                    Key::Down,
                    Key::Left,
                    Key::Left,
                ] {
                    // The wheel can have moved the slots out of sight.
                    rt.update(|_, tx| tx.scroll_to_instant("dialog-scroll", 0., 1e4));
                    rt.frame(0.016);
                    stroke(&mut rt, arrow.clone(), ctrl);
                    rt.frame(0.016);
                    seen(&rt, &format!("{arrow:?}, ctrl {ctrl}"));
                }
            }
            // The tools are below the slots, and keep focus: on a slot, the next
            // Backspace would clear that.
            for key in ["slot-forward", "slot-back", "slot-clear"] {
                rt.update(|_, tx| tx.scroll_to_instant("dialog-scroll", 0., 1e4));
                rt.frame(0.016);
                rt.update(move |s, tx| {
                    s.steady.tab_to(tx, key, true);
                    tx.scroll_into_view(key);
                });
                rt.frame(0.016);
                assert_eq!(focused(&rt), key);
                stroke(&mut rt, Key::Enter, false);
                rt.frame(0.016);
                assert_eq!(focused(&rt), key);
                let e = find(&rt, key);
                let at = format!("{key}, {size:?} at {scale}%");
                assert!(whole(&e), "{at}: {:?} of {:?}", e.visible, e.rect);
            }
            // On a slot that still has a control.
            let slot = slot_key(rt.state.pages.slot);
            rt.update(move |s, tx| s.steady.tab_to(tx, slot, true));
            rt.frame(0.016);
            stroke(&mut rt, Key::Up, false);
            assert!(view(&rt).grid()[rt.state.pages.slot].is_some());
            rt.update(|_, tx| tx.scroll_to_instant("dialog-scroll", 0., 1e4));
            rt.frame(0.016);
            stroke(&mut rt, Key::Delete, false);
            assert!(view(&rt).grid()[rt.state.pages.slot].is_none());
            seen(&rt, "Delete");
        }
    }

    /// Down to the smallest window, nothing is cut at a side or out of reach.
    #[test]
    fn whatever_has_focus_in_the_dialog_is_whole() {
        for (size, scale) in LOW {
            let mut rt = sized(large, size, scale);
            // The page in the middle has both ways to turn.
            rt.update(|s, _| s.pages.list = 1);
            rt.frame(0.016);
            let mut seen: Vec<String> = Vec::new();
            loop {
                let key = focused(&rt);
                let e = find(&rt, &key);
                let at = format!("{key}, {size:?} at {scale}%");
                assert!(whole(&e), "{at}: {:?} of {:?}", e.visible, e.rect);
                if seen.contains(&key) {
                    break;
                }
                seen.push(key);
                stroke(&mut rt, Key::Tab, false);
                rt.frame(0.016);
            }
            for key in ["choices-back", "choices-forward", "slot-clear", "dismiss"] {
                assert!(seen.iter().any(|seen| seen == key), "{key} in {seen:?}");
            }
        }
    }

    #[test]
    fn a_control_can_be_chosen_in_the_smallest_window() {
        for ((w, h), scale) in SIZES {
            let mut rt = driver(
                move |s| {
                    fixture::open(s, 40);
                    s.settings.preferences.ui_scale = scale;
                },
                w,
                h,
            );
            // Tab reaches the list, and what has focus is always in sight.
            for _ in 0..40 {
                let e = rt.elements().into_iter().find(|e| e.focused).unwrap();
                assert!(whole(&e), "{w}x{h}: {:?}", e.key);
                if focused(&rt) == "choice-0" {
                    break;
                }
                stroke(&mut rt, Key::Tab, false);
                rt.frame(0.016);
            }
            assert_eq!(focused(&rt), "choice-0", "{w}x{h}");
            let before = grid(&rt)[0];
            stroke(&mut rt, Key::Enter, false);
            assert_ne!(grid(&rt)[0], before, "{w}x{h}");
        }
    }

    #[test]
    fn focus_rings_are_drawn_whole() {
        focus_rings_are_drawn_whole_in(&[(533., 400.)]);
    }

    #[test]
    #[ignore = "the same in a large window too, which takes longer than the suite should"]
    fn focus_rings_are_drawn_whole_everywhere() {
        focus_rings_are_drawn_whole_in(&[(1280., 800.), (533., 400.)]);
    }

    fn focus_rings_are_drawn_whole_in(sizes: &[(f32, f32)]) {
        for (name, scene) in conditions() {
            for &(w, h) in sizes {
                let mut rt = driver(scene, w, h);
                rings(&mut rt, &format!("{name} {w}"), None, "dialog-Pages");
            }
        }
    }

    // ------------------------------------------------- What each control does

    #[test]
    fn a_page_is_added_and_removed() {
        let mut rt = driver(|s| fixture::open(s, 10), 1280., 800.);
        assert_eq!((view(&rt).grids.len(), view(&rt).page), (2, 0));
        press(&mut rt, "page-add");
        assert_eq!((view(&rt).grids.len(), view(&rt).page), (3, 2));
        assert!(rt.state.editor.dirty);
        press(&mut rt, "page-remove");
        assert_eq!((view(&rt).grids.len(), view(&rt).page), (2, 1));
        // Its button is gone. The page on show has focus, where no key clears.
        assert_eq!(focused(&rt), "page-tab-1");
        // The other pages fill themselves, so there is nothing left to remove.
        assert!(rt.find("page-remove").is_none());
    }

    #[test]
    fn one_page_and_all_pages_are_reset() {
        let mut rt = driver(|s| fixture::open(s, 10), 1280., 800.);
        let automatic = grid(&rt);
        press(&mut rt, "slot-clear");
        press(&mut rt, "page-tab-1");
        press(&mut rt, "slot-clear");
        assert_eq!(view(&rt).custom, [true, true]);
        press(&mut rt, "page-reset");
        assert_eq!(view(&rt).custom, [true, false]);
        assert_eq!(focused(&rt), "page-reset");
        press(&mut rt, "pages-reset-all");
        assert_eq!(view(&rt).custom, [false, false]);
        assert_eq!(grid(&rt), automatic);
        assert!(!view(&rt).customized);
    }

    #[test]
    fn hidden_pages_are_shown_and_a_failed_plugin_is_asked_again() {
        let mut rt = driver(conditions()[3].1, 1280., 800.);
        assert_eq!((view(&rt).grids.len(), view(&rt).hidden), (1, 1));
        press(&mut rt, "pages-hidden");
        assert_eq!((view(&rt).grids.len(), view(&rt).hidden), (2, 0));

        let mut rt = driver(
            |s| {
                fixture::open(s, 0);
                s.params.graph_applied();
                let request = s.params.take_commands().remove(0);
                s.params.send_failed(request, "No answer.");
                assert_eq!(s.params.phase(&s.pages.node), Phase::Failed);
            },
            1280.,
            800.,
        );
        press(&mut rt, "pages-retry");
        assert_ne!(rt.state.params.phase(&rt.state.pages.node), Phase::Failed);
    }

    #[test]
    fn the_tools_move_and_clear_the_selected_slot() {
        let mut rt = driver(|s| fixture::open(s, 10), 1280., 800.);
        press(&mut rt, "slot-forward");
        assert_eq!(grid(&rt), [3, 0, 6, 9, 1, 2].map(Some));
        assert_eq!(rt.state.pages.slot, 1);
        press(&mut rt, "slot-back");
        assert_eq!(grid(&rt), [0, 3, 6, 9, 1, 2].map(Some));
        assert_eq!(rt.state.pages.slot, 0);
        press(&mut rt, "slot-clear");
        assert_eq!(grid(&rt)[0], None);
        // The list has a second page once there are more than ten to choose.
        let mut rt = driver(|s| fixture::open(s, 40), 1280., 800.);
        press(&mut rt, "choices-forward");
        assert_eq!(rt.state.pages.list, 1);
        press(&mut rt, "choices-back");
        assert_eq!(rt.state.pages.list, 0);
    }

    /// The controls that the list shows, by the number in their names.
    fn listed(rt: &Runtime<State>) -> Vec<u32> {
        let mut all = rt.elements();
        all.retain(|e| {
            e.key
                .as_deref()
                .is_some_and(|key| key.starts_with("choice-"))
        });
        let names = all.iter().map(|e| e.label.as_deref().unwrap());
        let ids = names.map(|name| name.strip_prefix("Put Control ")?.split(' ').next());
        ids.map(|id| id.unwrap().parse().unwrap()).collect()
    }

    #[test]
    fn every_control_is_on_one_page_of_the_list() {
        let mut rt = driver(large, 1280., 800.);
        let mut found = Vec::new();
        loop {
            found.extend(listed(&rt));
            let page = rt.state.pages.list;
            press(&mut rt, "choices-forward");
            if rt.state.pages.list == page {
                break;
            }
        }
        found.sort();
        // All that the slots beside it do not have already.
        let placed = grid(&rt);
        let expected: Vec<_> = (0..40).filter(|id| !placed.contains(&Some(*id))).collect();
        assert!(expected.len() > 3 * LISTED);
        assert_eq!(found, expected);
    }

    #[test]
    fn a_control_says_on_which_other_page_it_is() {
        // Control 0 is on the first page and on the third, and 6 on the second.
        let pages = serde_json::json!({ "pageCount": 3, "paramPages": [[0, 3], [6, 9], [2, 0]] });
        let mut rt = driver(
            move |s| fixture::open_with(s, 10, pages.clone()),
            1280.,
            800.,
        );
        // Every text of the control `key`, and its name.
        let drawn = |rt: &Runtime<State>, key: &str| {
            let control = find(rt, key);
            let mut inside = rt.elements();
            inside.retain(|e| e.path.starts_with(&control.path));
            let texts: Vec<_> = inside.into_iter().filter_map(|e| e.text).collect();
            (texts, control.label.unwrap().to_string())
        };
        let says = |rt: &Runtime<State>, key: &str, short: &str, long: &str| {
            let (texts, name) = drawn(rt, key);
            assert!(texts.iter().any(|text| *text == *short), "{texts:?}");
            assert!(name.ends_with(long), "{name}");
        };
        says(&rt, "page-slot-0", "also p3", "also on page 3");
        let (texts, name) = drawn(&rt, "page-slot-1");
        assert!(!texts.iter().any(|text| text.contains("also")), "{texts:?}");
        assert!(!name.contains("also"), "{name}");
        // Those on no page come first in the list.
        let row = listed(&rt).iter().position(|id| *id == 6).unwrap();
        says(&rt, &format!("choice-{row}"), "page 2", "now on page 2");
        press(&mut rt, "page-tab-2");
        says(&rt, "page-slot-1", "also p1", "also on page 1");
        let row = listed(&rt).iter().position(|id| *id == 3).unwrap();
        says(&rt, &format!("choice-{row}"), "page 1", "now on page 1");
    }

    #[test]
    fn only_a_slot_with_a_mapping_has_its_mark() {
        let mut rt = driver(|s| fixture::open(s, 10), 1280., 800.);
        let marked = |rt: &Runtime<State>| -> Vec<usize> {
            let all = rt.elements();
            (0..SLOTS)
                .filter(|slot| {
                    let key = slot_key(*slot);
                    let mut inside = all.iter().filter(|e| e.path.contains(&key));
                    let drawn = inside.any(|e| {
                        e.text
                            .as_deref()
                            .is_some_and(|text| text.to_lowercase().contains("midi"))
                    });
                    let spoken = crate::ui::heard::hear(rt, &key);
                    let words = format!("{} {}", spoken.name, spoken.description);
                    let words = format!("{words} {}", spoken.value.unwrap_or_default());
                    assert_eq!(words.contains("MIDI"), drawn, "{key}: {words:?}");
                    drawn
                })
                .collect()
        };
        assert_eq!(marked(&rt), [0; 0]);
        // Slot 3 has control 6, and no slot of this page has control 5.
        rt.update(|s, _| {
            let mut document = s.editor.graph.to_json();
            let node = s.pages.node.clone();
            let records = [6, 5].map(|id| {
                serde_json::json!({ "id": id.to_string(), "enabled": true,
                    "source": { "device_identifier": "a", "protocol": "midi1",
                        "device_name": "Launch Control XL" },
                    "match": { "channel": 1, "message": { "kind": "cc", "number": id } },
                    "transform": { "mode": "absolute", "pickup": true, "invert": false,
                        "min": 0.0, "max": 1.0, "sensitivity": 1.0 },
                    "target": { "type": "node_param", "node_id": node, "param_id": id } })
            });
            document["midi_control_bindings"] = records.to_vec().into();
            s.editor
                .load(crate::graph::Graph::from_json(&document).unwrap());
        });
        rt.frame(0.016);
        assert_eq!(grid(&rt)[2], Some(6));
        assert_eq!(marked(&rt), [2]);
    }

    #[test]
    fn enter_in_the_search_takes_the_first_match() {
        let mut rt = driver(large, 1280., 800.);
        rt.update(|s, tx| {
            s.pages.search = TextEdit::new("control 3");
            s.steady.tab_to(tx, SEARCH, true);
        });
        rt.frame(0.016);
        let list = listed(&rt);
        assert!(list.len() > 5, "{list:?}");
        assert!(!grid(&rt).contains(&Some(list[0])));
        stroke(&mut rt, Key::Enter, false);
        assert_eq!(grid(&rt)[0], Some(list[0]));

        // On another page of the list it is the first one there.
        rt.update(|s, tx| {
            s.pages.search = TextEdit::new("control");
            s.steady.tab_to(tx, SEARCH, true);
        });
        rt.frame(0.016);
        press(&mut rt, "choices-forward");
        let list = listed(&rt);
        rt.update(|s, tx| s.steady.tab_to(tx, SEARCH, true));
        rt.frame(0.016);
        assert_eq!((rt.state.pages.list, listed(&rt)), (1, list.clone()));
        let slot = rt.state.pages.slot;
        stroke(&mut rt, Key::Enter, false);
        assert_eq!(grid(&rt)[slot], Some(list[0]));
        assert_eq!(rt.state.pages.list, 0);
        assert!(rt.state.pages.search.text.is_empty());
    }

    #[test]
    fn a_double_click_on_a_control_assigns_that_one_alone() {
        let mut rt = driver(large, 1280., 800.);
        rt.frame(0.6);
        press(&mut rt, "slot-clear");
        rt.frame(0.6);
        let (row, first) = (find(&rt, "choice-0").rect, listed(&rt)[0]);
        press(&mut rt, "choice-0");
        assert_eq!(grid(&rt)[0], Some(first));
        // Another control is in its place now.
        assert_eq!(find(&rt, "choice-0").rect, row);
        let second = listed(&rt)[0];
        assert_ne!(second, first);
        press(&mut rt, "choice-0");
        assert_eq!(grid(&rt)[0], Some(first));
        // Once it is no double click, it is a press on that one.
        rt.frame(0.6);
        press(&mut rt, "choice-0");
        assert_eq!(grid(&rt)[0], Some(second));
    }

    /// All 48 moves: from each slot, each arrow, alone and with Ctrl.
    #[test]
    fn the_arrows_follow_the_slots_as_they_are_drawn() {
        let mut rt = driver(|s| fixture::open(s, 10), 1280., 800.);
        let start = grid(&rt);
        let at = |rt: &Runtime<State>, slot: usize| {
            let [x, y, w, h] = find(rt, &slot_key(slot)).rect;
            [x + w / 2., y + h / 2.]
        };
        let centers: Vec<_> = (0..SLOTS).map(|slot| at(&rt, slot)).collect();
        for from in 0..SLOTS {
            for (arrow, [dx, dy]) in [
                (Key::Left, [-1., 0.]),
                (Key::Right, [1., 0.]),
                (Key::Up, [0., -1.]),
                (Key::Down, [0., 1.]),
            ] {
                // The nearest slot that is exactly that way. At an edge there is
                // none, and nothing may move or wrap round.
                let [x, y] = centers[from];
                let near = (0..SLOTS)
                    .filter(|to| {
                        let [a, b] = centers[*to];
                        let along = (a - x) * dx + (b - y) * dy;
                        let across = (a - x) * dy + (b - y) * dx;
                        along > 1. && across.abs() < 1.
                    })
                    .min_by(|a, b| {
                        let far =
                            |to: usize| (centers[to][0] - x).abs() + (centers[to][1] - y).abs();
                        far(*a).total_cmp(&far(*b))
                    });
                let to = near.unwrap_or(from);
                for ctrl in [false, true] {
                    let case = format!("{arrow:?} from slot {from}, ctrl {ctrl}");
                    press(&mut rt, &slot_key(from));
                    assert_eq!(focused(&rt), slot_key(from), "{case}");
                    stroke(&mut rt, arrow.clone(), ctrl);
                    assert_eq!(rt.state.pages.slot, to, "{case}");
                    assert_eq!(focused(&rt), slot_key(to), "{case}");
                    let mut expected = start.clone();
                    if ctrl {
                        expected.swap(from, to);
                    }
                    assert_eq!(grid(&rt), expected, "{case}");
                    if expected != start {
                        rt.update(|s, _| s.history(false));
                        rt.frame(0.016);
                        // Nobody pressed a key for that.
                        rt.frame(0.6);
                        assert_eq!(grid(&rt), start, "{case}");
                    }
                }
            }
        }
    }

    // --------------------------------------------------------- The live route

    /// The first change of a page that is live brings several signs: that it is
    /// not live yet, that it is customized, and the buttons for both.
    #[test]
    fn the_first_assignment_in_a_live_patch_moves_nothing() {
        let live: fn(&mut State) = |s| {
            large(s);
            s.session.running = true;
            s.session.committed = Some(s.editor.graph.clone());
        };
        for (size, scale) in SIZES.into_iter().chain(LOW) {
            let mut rt = sized(live, size, scale);
            rt.update(|_, tx| tx.scroll_into_view("choice-3"));
            for _ in 0..3 {
                rt.frame(0.6);
            }
            let places = |rt: &Runtime<State>| -> Vec<_> {
                let mut all = rt.elements();
                all.retain(|e| {
                    let key = e.key.as_deref().unwrap_or_default();
                    let kept = ["page-", "choices-", "choice-", "slot-", SEARCH, "dismiss"];
                    kept.iter().any(|start| key.starts_with(start))
                });
                all.into_iter().map(|e| (e.key, e.rect)).collect()
            };
            let before = places(&rt);
            assert!(!rt.state.pages_await_route());
            press(&mut rt, "choice-3");
            rt.frame(0.6);
            assert!(rt.state.pages_await_route());
            let at = format!("{size:?} at {scale}%");
            // Each is where it was, and none has come or gone.
            assert!(before.len() > 20, "{at}: {}", before.len());
            assert_eq!(places(&rt), before, "{at}");
            // The sign is there, below the list, and can be scrolled to.
            let names = crate::ui::heard::names(&rt);
            assert!(names.iter().any(|name| name == "Not live yet"), "{at}");
            assert!(whole(&find(&rt, "pages-apply")), "{at}");
        }
    }
    #[test]
    fn the_route_is_updated_from_the_foot() {
        let mut rt = driver(awaiting, 1280., 800.);
        // A scan is under way, so the update has to wait for it. That it does
        // shows that it was asked for.
        rt.update(|s, _| {
            s.session.device = Some(device());
            s.picker.scanning = true;
        });
        rt.frame(0.016);
        assert!(!rt.state.session.deferred_edit);
        press(&mut rt, "pages-apply");
        assert!(rt.state.session.deferred_edit);
        assert_eq!(rt.state.dialog, Dialog::Pages);
        assert_eq!(focused(&rt), "pages-apply");
        // It waits while the route is busy, and keeps its place.
        rt.update(|s, _| {
            s.session.deferred_edit = false;
            s.session.pending = true;
        });
        rt.frame(0.016);
        press(&mut rt, "pages-apply");
        assert!(!rt.state.session.deferred_edit);
        // Once the route has it, the button is gone. Its focus goes on to no
        // slot, where a key would clear a control.
        rt.update(|s, _| {
            s.session.pending = false;
            s.session.committed = Some(s.editor.graph.clone());
        });
        rt.frame(0.016);
        rt.frame(0.016);
        assert!(rt.find("pages-apply").is_none());
        assert!(!focused(&rt).starts_with("page-slot-"), "{}", focused(&rt));
        let before = grid(&rt);
        stroke(&mut rt, Key::Backspace, false);
        assert_eq!(grid(&rt), before);
    }

    /// B11, for every button beside the slots and by pointer and key.
    #[test]
    fn no_button_beside_the_slots_gives_focus_to_one() {
        type Scene = fn(&mut State);
        let changed: Scene = |s| {
            fixture::open(s, 10);
            s.clear_slot(0);
            s.pages.slot = 1;
        };
        let added: Scene = |s| {
            fixture::open(s, 10);
            s.add_page();
        };
        for (key, scene) in [
            ("slot-back", changed),
            ("slot-forward", changed),
            ("slot-clear", changed),
            ("page-reset", changed),
            ("pages-reset-all", changed),
            ("page-add", changed),
            ("page-remove", added),
            ("pages-hidden", conditions()[3].1),
            ("pages-apply", awaiting),
        ] {
            for keys in [false, true] {
                let mut rt = driver(scene, 1280., 800.);
                if keys {
                    rt.update(move |s, tx| s.steady.tab_to(tx, key, true));
                    rt.frame(0.016);
                    stroke(&mut rt, Key::Enter, false);
                    rt.frame(0.016);
                } else {
                    press(&mut rt, key);
                }
                let at = format!("{key}, keys: {keys}");
                let on = focused(&rt);
                assert!(
                    !on.is_empty() && !on.starts_with("page-slot-"),
                    "{at}: {on}"
                );
                let before = grid(&rt);
                for clears in [Key::Backspace, Key::Delete] {
                    stroke(&mut rt, clears, false);
                    assert_eq!(grid(&rt), before, "{at}");
                }
            }
        }
    }

    /// Tab stops once at the pages and once at the slots, at the chosen one.
    #[test]
    fn tab_stops_at_the_page_and_at_the_slot_on_show() {
        let last: fn(&mut State) = |s| {
            large(s);
            s.show_page(1);
            s.pages.slot = 4;
        };
        let mut rt = sized(last, (1280., 1000.), 100);
        rt.update(|s, tx| s.steady.tab_to(tx, "dismiss", true));
        rt.frame(0.016);
        let mut stops: Vec<String> = Vec::new();
        loop {
            stroke(&mut rt, Key::Tab, false);
            let key = focused(&rt);
            if stops.contains(&key) {
                break;
            }
            stops.push(key);
        }
        stops.retain(|key| key.starts_with("page-tab-") || key.starts_with("page-slot-"));
        assert_eq!(stops, ["page-tab-1", "page-slot-4"]);
    }

    /// A number with its unit is never cut. A name can be, and then the slot
    /// gives all of it to the pointer and to the keyboard.
    #[test]
    fn a_value_is_whole_and_a_cut_name_has_a_tooltip() {
        // As long as numbers of plug-ins usually get.
        const VALUES: [(usize, u32, &str); 4] = [
            (0, 0, "-18.0 dB"),
            (1, 3, "12.50 kHz"),
            (2, 6, "-12.50 dB"),
            (3, 9, "100.0 %"),
        ];
        // And one of them has a name that no slot has room for.
        const LONG: &str = "Width of the low band in the detector before the second stage";
        let valued: fn(&mut State) = |s| {
            fixture::named(s, 40, VALUES[2].1, LONG);
            for (_, id, value) in VALUES {
                let event = serde_json::json!({ "schema_version": 2, "node_id": s.pages.node,
                    "plugin_generation": "5", "catalog_revision": 1, "param_id": id,
                    "value_norm": 0.25, "plain": value });
                assert!(s.params.ingest(14, &event.to_string()));
            }
        };
        for (size, scale) in SIZES.into_iter().chain(LOW) {
            let rt = sized(valued, size, scale);
            let at = format!("{size:?} at {scale}%");
            let all = rt.elements();
            for (slot, id, value) in VALUES {
                let key = slot_key(slot);
                let text = |words: &str| {
                    let mut own = all.iter().filter(|e| e.path.contains(&key));
                    let found = own.find(|e| e.text.as_deref() == Some(words));
                    found.unwrap_or_else(|| panic!("{at}: no {words}"))
                };
                let shown = text(value);
                assert!(!shown.text_cut, "{at}: {value} in {:?}", shown.rect);
                // What takes focus has the tooltip, so the keyboard gets it too.
                let help = find(&rt, &key).help.unwrap_or_default();
                let name = name(&rt.state.params, &rt.state.pages.node, id);
                assert_eq!(name == LONG, slot == 2, "{at}: {name}");
                assert!(slot != 2 || text(LONG).text_cut, "{at}: {name} is not cut");
                assert!(help.contains(&name) && help.contains(value), "{at}: {help}");
            }
        }
    }

    /// `slot 1 ————`, or `slot 1` where the pager leaves no room for all of them.
    #[test]
    fn the_dashes_after_a_slot_are_whole_or_absent() {
        for (size, scale) in SIZES.into_iter().chain(LOW) {
            let rt = sized(large, size, scale);
            let all = rt.elements();
            let dashes = |e: &&ElementInfo| {
                e.path.contains("slot-dashes") && e.text.as_deref() == Some("————")
            };
            let dashes = all.iter().find(dashes).unwrap();
            let seen = dashes.visible[2] > 0. && dashes.visible[3] > 0.;
            let at = format!("{size:?} at {scale}%: {:?}", dashes.visible);
            assert!(!seen || whole(dashes), "{at} of {:?}", dashes.rect);
        }
    }

    /// The pager is the one of the cards and says its page the same way.
    #[test]
    fn the_list_turns_as_a_card_does() {
        let mut rt = driver(large, 1280., 800.);
        for (key, name, sign) in [
            ("choices-back", "Previous page", "◀"),
            ("choices-forward", "Next page", "▶"),
        ] {
            assert_eq!(find(&rt, key).label.as_deref(), Some(name));
            let all = rt.elements();
            let mut inside = all.iter().filter(|e| e.path.contains(key));
            assert!(inside.any(|e| e.text.as_deref() == Some(sign)), "{key}");
        }
        let count = |rt: &Runtime<State>| {
            let names = crate::ui::heard::names(rt);
            let mut counts = names
                .into_iter()
                .filter(|name| name.starts_with("Controls, page "));
            counts.next().unwrap()
        };
        let first = count(&rt);
        press(&mut rt, "choices-back");
        assert_eq!(count(&rt), first);
        press(&mut rt, "choices-forward");
        assert_ne!(count(&rt), first);
        assert_eq!(focused(&rt), "choices-forward");
    }

    /// FD28: as far from the edges as the settings are.
    #[test]
    fn it_is_as_high_as_the_settings() {
        let mut rt = driver(large, 1280., 768.);
        let [_, y, _, h] = find(&rt, "dialog-Pages").rect;
        rt.update(|s, _| s.open(Dialog::Preferences));
        rt.frame(0.6);
        let settings = find(&rt, "dialog-Preferences").rect;
        assert_eq!([y, h], [settings[1], settings[3]]);
    }

    fn device() -> crate::audio_config::AudioDeviceConfig {
        use crate::devices::fixture::{caps, pair};
        let row = pair("mic", "phones");
        let mut picker = crate::app::State::default().picker;
        picker.set_catalog(
            crate::state::DeviceCatalogCache {
                revision: 1,
                descriptors: vec![row.clone()],
            },
            None,
        );
        picker.choose(&row.catalog_id);
        picker.accept(caps(&row));
        picker.config().unwrap()
    }

    #[test]
    fn done_leaves_a_pending_route_pending() {
        type Leave = fn(&mut Runtime<State>);
        let ways: [(&str, Leave); 4] = [
            ("done", |rt| press(rt, "pages-done")),
            ("close", |rt| press(rt, "dismiss")),
            ("escape", |rt| stroke(rt, Key::Escape, false)),
            ("a press outside", |rt| {
                rt.pointer_down(6., 300.);
                rt.pointer_up(6., 300.);
                rt.frame(0.016);
            }),
        ];
        for (way, leave) in ways {
            let mut rt = driver(awaiting, 1280., 800.);
            let (edited, live) = (grid(&rt), rt.state.session.committed.clone());
            leave(&mut rt);
            assert_eq!(rt.state.dialog, Dialog::None, "{way}");
            assert_eq!(grid(&rt), edited, "{way}");
            assert_eq!(rt.state.session.committed, live, "{way}");
            assert!(rt.state.pages_await_route(), "{way}");
            // It is still offered the next time.
            rt.update(|s, _| s.open_pages());
            rt.frame(0.016);
            rt.frame(0.016);
            assert!(whole(&find(&rt, "pages-apply")), "{way}");
        }
    }

    #[test]
    fn the_foot_has_one_main_button() {
        // Only the main button has a tint of its own.
        let main = |rt: &Runtime<State>| -> Vec<&str> {
            let keys = ["pages-reset-all", "pages-apply", "pages-done"];
            let shown = keys.into_iter().filter(|key| rt.find(key).is_some());
            shown.filter(|key| find(rt, key).fill.a > 0.).collect()
        };
        let at = |rt: &Runtime<State>| find(rt, "pages-done").rect;
        let rt = driver(|s| fixture::open(s, 40), 1280., 800.);
        assert_eq!(main(&rt), ["pages-done"]);
        let waiting = driver(awaiting, 1280., 800.);
        assert_eq!(main(&waiting), ["pages-apply"]);
        // The way out does not move when the other button comes or goes.
        assert_eq!(at(&rt), at(&waiting));
    }

    #[test]
    fn a_plugin_that_is_gone_leaves_done() {
        let mut rt = driver(
            |s| {
                fixture::open(s, 4);
                s.pages.node = "elsewhere".into();
            },
            1280.,
            800.,
        );
        assert_eq!(focused(&rt), "pages-done");
        press(&mut rt, "pages-done");
        assert_eq!(rt.state.dialog, Dialog::None);
    }

    /// Nine controls, as PatchTray Voice has. Two are switches, and these come first on
    /// the second page.
    fn voice(s: &mut State) {
        fixture::open(s, 9);
        let switch = |id: u32| serde_json::json!({ "id": id, "widgetType": "Toggle" });
        let switches = serde_json::json!({ "schema_version": 1, "node_id": s.pages.node,
            "plugin_generation": "5", "catalog_revision": 1, "patches": [switch(5), switch(7)] });
        assert!(s.params.ingest(24, &switches.to_string()));
        (s.sidebar, s.inspector) = (false, false);
    }

    /// The face of a control is in a `memo`. Rune puts away what it drew of it when the
    /// control leaves the window, and that has to fit the window it comes back to. Once
    /// it did not: the app crashed, or half of the window was gone.
    #[test]
    fn a_control_comes_back_as_it_was() {
        /// Past every transition, and past the time that makes two clicks a pair.
        fn settle(rt: &mut Runtime<State>) {
            rt.pointer_move(0., 0.);
            for _ in 0..20 {
                rt.frame(0.05);
            }
        }
        /// Presses one after the other. On the card, `*` stands for the plug-in.
        fn go(rt: &mut Runtime<State>, keys: &str, frames: usize) {
            for key in keys.split_whitespace() {
                let key = key.replace('*', &rt.state.pages.node);
                press_for(rt, &key, frames);
            }
        }
        // A debug build draws everything anew and only compares it with what it has kept,
        // unless it is told to copy that, as the released app does.
        for copies in [true, false] {
            for (size, zoom) in [((571., 1360.), Some(1.5)), ((1280., 800.), None)] {
                let mut rt = driver(voice, size.0, size.1);
                rt.set_paint_keep_copies(copies);
                rt.set_paint_keep_strict(true);
                let switch = format!("knob-{}-0-5", rt.state.pages.node);
                let way = |rt: &mut Runtime<State>, away: &str, back: &str| {
                    settle(rt);
                    let (before, view) = (picture(rt, size), rt.state.editor.camera);
                    for frames in 1..=3 {
                        let case = format!("{away}, {back}: {size:?}, {frames} frames, {copies}");
                        assert!(rt.find(&switch).is_some(), "{case}");
                        go(rt, away, frames);
                        assert!(rt.find(&switch).is_none(), "{case}");
                        go(rt, back, frames);
                        // Zooming in as often as out ends a hair beside it.
                        rt.update(move |s, _| s.editor.camera = view);
                        settle(rt);
                        assert!(picture(rt, size) == before, "{case}");
                    }
                };

                go(&mut rt, "pages-done", 3);
                if let Some(zoom) = zoom {
                    rt.update(move |s, _| s.editor.zoom(zoom / s.editor.resolved().zoom));
                }
                settle(&mut rt);
                go(&mut rt, "forward-*", 3);
                // Until the card has no controls, and back.
                way(&mut rt, &"zoom-out ".repeat(5), &"zoom-in ".repeat(5));
                way(&mut rt, "back-*", "forward-*");
                // This is what somebody did when the app crashed.
                go(&mut rt, "back-* forward-* forward-* back-* pages-*", 3);
                settle(&mut rt);
                go(&mut rt, "choice-0 page-slot-0", 3);
                way(&mut rt, "slot-forward", "slot-back");
                way(&mut rt, "page-tab-1", "page-tab-0");
                way(&mut rt, "pages-reset-all", "page-slot-0 choice-0");
            }
        }
    }

    // ------------------------------------------------- What is said about it

    #[test]
    fn controls_are_drawn_with_stronger_edges_on_request() {
        for (widget, faint) in [(Widget::Knob, LINE), (Widget::Toggle, EDGE)] {
            let mut param = Param::default();
            (param.widget, param.value) = (widget, 0.25);
            let drawn = |strong| {
                let _palette = ContrastScope::enter(strong);
                format!("{:?}", drawing(&param))
            };
            let faint = format!("{faint:?}");
            assert!(drawn(false).contains(&faint), "{widget:?}");
            assert!(!drawn(true).contains(&faint), "{widget:?}");
            // What is set stands out from the edge around it.
            let [edge, set] = [MUTED, INK].map(|ink| format!("{ink:?}"));
            assert!(drawn(true).contains(&edge) && drawn(true).contains(&set));
        }
    }

    #[test]
    fn slot_numbers_can_be_read() {
        let mut seen = 0;
        for (name, scene) in conditions() {
            let rt = driver(scene, 1280., 800.);
            let all = rt.elements();
            for e in &all {
                let text = e.text.as_deref().unwrap_or_default();
                let mut slots = 0..SLOTS;
                let slot = slots.find(|slot| text == (slot + 1).to_string());
                if !slot.is_some_and(|slot| e.path.contains(&slot_key(slot))) {
                    continue;
                }
                // Everything it is drawn on, from the back to the front.
                let mut fills = vec![];
                let mut parent = e.parent;
                while let Some(i) = parent {
                    fills.extend(all[i].effective_fill);
                    parent = all[i].parent;
                }
                let under = fills.iter().rev().fold(0., |under, fill| {
                    under + (fill.luminance() - under) * fill.a
                });
                let ink = e.text_color.unwrap().luminance();
                let ratio = (ink + 0.05) / (under + 0.05);
                assert!(ratio >= 4.5, "{name}, slot {text}: {ratio:.2}");
                seen += 1;
            }
        }
        assert!(seen >= 5 * (SLOTS - 1), "{seen}");
    }

    #[test]
    fn states_are_spoken_without_their_brackets() {
        for (index, words) in [
            (0, &["Automatic"][..]),
            (1, &["Not loaded"]),
            (2, &["Customized", "Missing"]),
            (3, &["Hidden"]),
            (4, &["Customized", "Not live yet"]),
        ] {
            let (name, scene) = conditions()[index];
            let rt = driver(scene, 1280., 800.);
            let all = rt.elements();
            let names = crate::ui::heard::names(&rt);
            for word in words {
                assert!(names.iter().any(|name| name == word), "{name}: no '{word}'");
                let drawn = format!("[ {} ]", word.to_lowercase());
                let flag = all.iter().any(|e| e.text.as_deref() == Some(&drawn));
                assert!(flag, "{name}: no '{drawn}'");
            }
        }
    }

    #[test]
    fn a_long_title_is_whole_or_has_a_tooltip() {
        const NAME: &str = "Channel strip for the lead vocal with the wide compressor, take two";
        for (size, scale) in SIZES.into_iter().chain(LOW) {
            let mut rt = sized(large, size, scale);
            for name in [NAME, &NAME.replace(' ', "-").repeat(3)] {
                let named = name.to_owned();
                rt.update(move |s, _| {
                    let node = s.pages.node.clone();
                    let mut graph = s.editor.graph.clone();
                    graph.node_mut(&node).unwrap().name = named;
                    s.editor.load(graph);
                });
                // Above the slot that it opens on, in a low window.
                rt.update(|_, tx| tx.scroll_to_instant("dialog-scroll", 0., 0.));
                rt.frame(0.016);
                rt.frame(0.016);
                let all = rt.elements();
                let title = all.iter().find(|e| {
                    e.role == "heading" && e.text.as_deref().is_some_and(|text| text == name)
                });
                let title = title.unwrap();
                let at = format!("{size:?} at {scale}%, {} letters", name.len());
                assert!(
                    whole(title),
                    "{at}: {:?} of {:?}",
                    title.visible,
                    title.rect
                );
                // The pointer gets all of one that is cut. The longer one is too long for
                // any window.
                let help = title.help.as_deref();
                assert!(!title.text_cut || help == Some(name), "{at}: {help:?}");
                assert!(name.len() < 200 || title.text_cut, "{at}");
                assert!(whole(&find(&rt, "dismiss")), "{at}");
            }
        }
    }

    #[test]
    fn the_line_about_dragging_takes_one_line() {
        for (size, scale) in SIZES {
            let rt = sized(large, size, scale);
            let all = rt.elements();
            let line = all.iter().find(|e| {
                e.text
                    .as_deref()
                    .is_some_and(|text| text.starts_with("drag or ctrl"))
            });
            let height = line.unwrap().rect[3] / (scale as f32 / 100.);
            assert!(
                height < 1.5 * TINY.line_px(),
                "{size:?} at {scale}%: {height}"
            );
        }
    }

    #[test]
    fn every_state_is_named_and_fits() {
        audit(&[(1280., 800.), (860., 560.)]);
    }

    #[test]
    fn every_state_fits_a_small_window() {
        audit(&[(533., 400.)]);
    }

    fn audit(sizes: &[(f32, f32)]) {
        type Setup = fn(&mut State);
        let states: [(&str, Setup); 7] = [
            ("large", |s| {
                fixture::open(s, 40);
                s.settings.preferences.ui_scale = 150;
            }),
            ("automatic", |s| fixture::open(s, 40)),
            ("unloaded", |s| fixture::open(s, 0)),
            ("none", |s| {
                fixture::open_with(s, 1, serde_json::json!({ "paramPages": [[0, 0, 77]] }))
            }),
            ("hidden", |s| {
                fixture::open_with(s, 4, serde_json::json!({ "paramPages": [null, [1]] }))
            }),
            ("custom", |s| {
                fixture::open(s, 40);
                s.session.running = true;
                s.session.committed = Some(s.editor.graph.clone());
                s.assign_slot(0, 38);
                s.add_page();
            }),
            ("gone", |s| {
                fixture::open(s, 4);
                s.pages.node = "elsewhere".into();
            }),
        ];
        let mut problems = Vec::new();
        for (name, scene) in states {
            for &(w, h) in sizes {
                let rt = driver(scene, w, h);
                let issues = crate::ui::heard::audit(&rt);
                if !issues.is_empty() {
                    problems.push(format!("{name}/{w}: {issues:?}"));
                }
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }
}
