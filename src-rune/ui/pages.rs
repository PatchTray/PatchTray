//! The parameter page editor: which controls a plug-in shows, and where.
//!
//! Pick a slot, then a control for it. Dragging does the same, and every drag
//! also has a button and a key.

use super::*;
use crate::pages::{choices, name, View, MAX_PAGES, SLOTS};
use crate::parameters::{Detail, Phase};
use rune::{Key, KeyEvent, PayloadHoverPhase};
use std::collections::HashSet;

/// Controls listed at a time. The dialog scrolls as a whole, so a longer list
/// would push the slots out of sight.
const LISTED: usize = 8;
const COLUMNS: usize = 2;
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

/// Runs `action`, then keeps keyboard focus on the selected slot, because the
/// pressed button may be gone or disabled.
fn then_slot(button: El, action: impl Fn(&mut State) + 'static) -> El {
    button.on_press(move |s: &mut State, tx: &mut Tx| {
        action(s);
        tx.focus(slot_key(s.pages.slot), tx.by_keys());
    })
}

fn note(value: impl Into<String>) -> El {
    label(value)
        .font(TextStyle::new(13., 450.))
        .color(MUTED)
        .w_full()
        .wrap()
}

/// Something to act on, with the button that does.
fn hint(text: String, action: Option<El>) -> El {
    row()
        .w_full()
        .gap(10.)
        .px(12.)
        .py(8.)
        .center_y()
        .fill(SURFACE)
        .border(1., border_color(EDGE))
        .child(note(text).role("status").w_full().min_w(0.).grow(1.))
        .children(action)
}

pub(super) fn panel(s: &State) -> El {
    let body = col().key("pages").w_full().gap(12.);
    let Some(node) = s.paged_node() else {
        return body.child(note("This plug-in is no longer in the patch."));
    };
    let view = View::new(node, &s.params);
    body.child(
        row()
            .w_full()
            .gap(10.)
            .center_y()
            .child(heading(node.name.clone()).truncate().grow(1.).min_w(0.))
            .child(
                then_slot(
                    button("pages-reset-all", "reset all", |_| {}),
                    State::reset_pages,
                )
                .label("Reset all pages")
                .help("Let the plug-in's main controls fill every page.")
                .off(!view.customized),
            ),
    )
    .child(tabs(&view))
    .children(hints(s, &view))
    .child(slots(s, &view))
    .child(tools(s, &view))
    .children(view.ready.then(rule))
    .children(view.ready.then(|| picker(s, &view)))
}

fn tabs(view: &View) -> El {
    let tabs = (0..view.grids.len()).map(|page| {
        let kind = if view.custom[page] {
            "customized"
        } else {
            "automatic"
        };
        chip(
            format!("page-tab-{page}"),
            (page + 1).to_string(),
            page == view.page,
            move |s| s.show_page(page),
        )
        .role("radio")
        .label(format!("Page {}, {kind}", page + 1))
    });
    let mut line = row().w_full().gap(8.).center_y().flex_wrap().child(
        row()
            .role("radiogroup")
            .label("Page")
            .focus_group()
            .gap(6.)
            .children(tabs),
    );
    if view.grids.len() < MAX_PAGES {
        line = line.child(
            then_slot(button("page-add", "+ page", |_| {}), State::add_page)
                .label("Add a page")
                .off(!view.ready),
        );
    }
    line = line.child(spacer()).child(mono(if view.custom[view.page] {
        "customized"
    } else {
        "automatic"
    }));
    if view.removable && view.page + 1 == view.grids.len() {
        line = line.child(then_slot(
            button("page-remove", "remove page", |_| {}),
            State::remove_page,
        ));
    } else if view.resettable() {
        line = line.child(
            then_slot(
                button("page-reset", "reset page", |_| {}),
                State::reset_page,
            )
            .help("Let the plug-in's main controls fill this page."),
        );
    }
    line
}

/// What keeps the pages from being complete, if anything.
fn hints(s: &State, view: &View) -> Vec<El> {
    let id = &s.pages.node;
    let mut hints = Vec::new();
    if !view.ready {
        let retry = id.clone();
        hints.push(match (s.params.phase(id), s.params.error(id)) {
            (Phase::Failed, error) => hint(
                error
                    .unwrap_or("The control list is unavailable.")
                    .to_owned(),
                Some(then_slot(
                    button("pages-retry", "retry", |_| {}),
                    move |s| s.params.retry(&retry),
                )),
            ),
            (Phase::Discovering, _) => hint("Loading the plug-in's controls…".into(), None),
            _ => hint(
                "Start audio to load this plug-in's controls. Saved slots can be moved or cleared \
                 until then."
                    .into(),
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
        hints.push(hint(
            format!(
                "{} saved {pages} hidden: the plug-in has fewer controls now.",
                view.hidden
            ),
            Some(then_slot(
                button("pages-hidden", format!("show {them}"), |_| {}),
                State::show_hidden_pages,
            )),
        ));
    }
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
        hints.push(hint(
            format!("{missing} {slots} to a control this plug-in no longer has. Choose another or clear it."),
            None,
        ));
    }
    let lost = s.unpaged_mappings();
    if !lost.is_empty() {
        hints.push(hint(
            format!(
                "On no page, so its MIDI mapping has a problem: {}.",
                lost.join(", ")
            ),
            None,
        ));
    }
    if s.pages_await_route() {
        hints.push(hint(
            "Update the live route so new controls follow the plug-in and MIDI.".into(),
            Some(
                then_slot(
                    button("pages-apply", "update route", |_| {}),
                    State::update_live,
                )
                .pending(s.busy()),
            ),
        ));
    }
    hints
}

fn slots(s: &State, view: &View) -> El {
    let mapped = s.mapped_params();
    let mut grid = col()
        .w_full()
        .gap(8.)
        .role("radiogroup")
        .label(format!("Slots of page {}", view.page + 1))
        .focus_group();
    for line in 0..SLOTS / COLUMNS {
        let cells = (0..COLUMNS).map(|column| slot(s, view, &mapped, line * COLUMNS + column));
        grid = grid.child(row().w_full().gap(8.).children(cells));
    }
    grid
}

fn slot(s: &State, view: &View, mapped: &HashSet<u32>, slot: usize) -> El {
    let node = &s.pages.node;
    let id = view.grid()[slot];
    let param = id.and_then(|id| s.params.param(node, id));
    let title = match id {
        Some(id) => name(&s.params, node, id),
        None if view.editable() => "Empty".into(),
        None => "Automatic".into(),
    };
    let mut details = Vec::new();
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
                (true, _) => "choose a control below",
                (false, true) => "no control",
                (false, false) => "fills itself when loaded",
            }
            .into(),
        );
    }
    if let Some(id) = id {
        if mapped.contains(&id) {
            details.push("MIDI".into());
        }
        let mut others = view.places(id).filter(|place| *place != (view.page, slot));
        if let Some((page, _)) = others.next() {
            details.push(if page == view.page {
                "also on this page".into()
            } else {
                format!("also on page {}", page + 1)
            });
        }
    }
    let selected = s.pages.slot == slot;
    let over = s.pages.over == Some(slot);
    let detail = details.join("  ·  ");
    let mut cell = row()
        .key(slot_key(slot))
        .role("radio")
        .checked(selected)
        .label(format!(
            "Slot {}, {title}, {}",
            slot + 1,
            details.join(", ")
        ))
        .focusable(true)
        .grow(1.)
        .w(0.)
        .min_w(0.)
        .h(54.)
        .px(11.)
        .gap(11.)
        .center_y()
        .fill(if over {
            LINE
        } else if selected {
            RAISED
        } else {
            SURFACE
        })
        .border(
            1.,
            if over || selected {
                ORANGE
            } else if problem {
                DANGER
            } else {
                EDGE
            },
        )
        .hover_fill(RAISED)
        .on_press(move |s: &mut State| s.pages.slot = slot)
        .on_key(move |s: &mut State, event: &KeyEvent, tx: &mut Tx| key(s, event, tx, slot))
        .child(
            mono((slot + 1).to_string())
                .color(if selected { ORANGE } else { MUTED })
                .a11y_hidden(),
        )
        .child(
            col()
                .grow(1.)
                .min_w(0.)
                .gap(2.)
                .a11y_hidden()
                .child(label(title).w_full().truncate().color(if id.is_some() {
                    INK
                } else {
                    MUTED
                }))
                .child(mono(detail).w_full().truncate().color(if problem {
                    DANGER
                } else {
                    MUTED
                })),
        );
    if selected {
        cell = cell.autofocus();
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

/// Arrows choose a slot by its position, with Ctrl they carry its control
/// along, and Delete clears it.
fn key(s: &mut State, event: &KeyEvent, tx: &mut Tx, slot: usize) -> bool {
    let column = slot % COLUMNS;
    let to = match event.key {
        Key::Left if column > 0 => slot - 1,
        Key::Right if column + 1 < COLUMNS => slot + 1,
        Key::Up if slot >= COLUMNS => slot - COLUMNS,
        Key::Down if slot + COLUMNS < SLOTS => slot + COLUMNS,
        Key::Left | Key::Right | Key::Up | Key::Down => return true,
        Key::Delete | Key::Backspace => {
            s.clear_slot(slot);
            return true;
        }
        _ => return false,
    };
    if event.mods.ctrl {
        s.move_slot(slot, to);
    } else {
        s.pages.slot = to;
    }
    tx.focus(slot_key(s.pages.slot), true);
    true
}

/// The selected slot's actions.
fn tools(s: &State, view: &View) -> El {
    let slot = s.pages.slot.min(SLOTS - 1);
    let filled = view.grid()[slot].is_some();
    let step = |key: &str, name: &str, icon: &str, to: Option<usize>| {
        let button = tool(key, name, icon, |_| {})
            .fill(RAISED)
            .off(to.is_none() || !filled);
        then_slot(button, move |s| {
            if let Some(to) = to {
                s.move_slot(slot, to);
            }
        })
    };
    row()
        .w_full()
        .gap(6.)
        .center_y()
        .child(
            mono("drag or ctrl + arrows to reorder")
                .grow(1.)
                .min_w(0.)
                .truncate()
                .label("Drag slots to reorder them, or use Control and the arrow keys. Delete clears a slot."),
        )
        .child(step("slot-back", "Move control to the previous slot", BACK, slot.checked_sub(1)))
        .child(step(
            "slot-forward",
            "Move control to the next slot",
            FORWARD,
            Some(slot + 1).filter(|to| *to < SLOTS),
        ))
        .child(
            then_slot(
                button("slot-clear", "clear", |_| {}).label(format!("Clear slot {}", slot + 1)).help("Delete"),
                move |s| s.clear_slot(slot),
            )
            .off(!filled),
        )
}

/// Everything that can go into the selected slot.
fn picker(s: &State, view: &View) -> El {
    let node = &s.pages.node;
    let slot = s.pages.slot.min(SLOTS - 1);
    let body = col().w_full().gap(8.);
    let found = choices(view, node, &s.params, &s.pages.search.text);
    let pages = found.len().div_ceil(LISTED).max(1);
    let page = s.pages.list.min(pages - 1);
    let mut head = row().w_full().gap(6.).center_y().child(
        label(format!("choose a control for slot {}", slot + 1))
            .grow(1.)
            .min_w(0.)
            .truncate(),
    );
    if pages > 1 {
        let turn = |key: &str, name: &str, icon: &str, to: Option<usize>| {
            tool(key, name, icon, move |s| s.pages.list = to.unwrap_or(page)).pending(to.is_none())
        };
        head = head
            .child(turn(
                "choices-back",
                "Previous controls",
                BACK,
                page.checked_sub(1),
            ))
            .child(mono(format!("{} / {pages}", page + 1)))
            .child(turn(
                "choices-forward",
                "More controls",
                FORWARD,
                Some(page + 1).filter(|to| *to < pages),
            ));
    }
    let first = found.first().map(|(id, _)| *id);
    let body = body.child(head).child(
        field(SEARCH, "Find by name or section", &s.pages.search, |s| {
            s.pages.list = 0;
            &mut s.pages.search
        })
        .w_full()
        .on_submit(move |s: &mut State, _| {
            if let (Some(id), false) = (first, s.pages.search.text.trim().is_empty()) {
                s.assign_slot(s.pages.slot, id);
                s.pages.search = TextEdit::new("");
            }
        }),
    );
    if found.is_empty() {
        let text = if !s.pages.search.text.trim().is_empty() {
            "No other control matches."
        } else if s.params.featured(node).is_empty() {
            "This plug-in has no controls for its pages."
        } else {
            "Every control is on this page."
        };
        return body.child(note(text).role("status"));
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
            .fill(SURFACE)
            .border(1., border_color(LINE))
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
    row()
        .key(format!("choice-{index}"))
        .role("button")
        .label(spoken)
        .focusable(true)
        .w_full()
        .h(34.)
        .px(11.)
        .gap(12.)
        .center_y()
        .hover_fill(RAISED)
        .press_fill(LINE)
        .drag_payload(Dragged::Control(id))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.assign_slot(s.pages.slot, id);
            // The next control takes this row's place, unless it was the last.
            let left = s.paged_node().map_or(0, |node| {
                let view = View::new(node, &s.params);
                let left = choices(&view, &node.id, &s.params, &s.pages.search.text).len();
                left.saturating_sub(s.pages.list * LISTED)
            });
            if left <= index {
                tx.focus(SEARCH, tx.by_keys());
            }
        })
        .child(label(title).grow(1.).min_w(0.).truncate().a11y_hidden())
        .children((!group.is_empty()).then(|| mono(group).max_w(170.).truncate().a11y_hidden()))
        .children(place.map(|place| mono(place).color(ORANGE).a11y_hidden()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::fixture;
    use rune::{App, AppSpec, Env, Mods, Runtime};

    fn driver(scene: impl Fn(&mut State) + 'static, w: f32, h: f32) -> Runtime<State> {
        let app = App::new(AppSpec {
            poll: Some(State::poll),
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
        let mut rt = app.headless_runtime((w, h), Env::new(true, 1.));
        rt.frame(0.);
        rt
    }

    fn press(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no control '{key}'"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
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
    fn every_state_is_named_and_fits() {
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
            for (w, h) in [(1280., 800.), (860., 560.)] {
                let rt = driver(scene, w, h);
                let issues = rt.a11y_audit();
                if !issues.is_empty() {
                    problems.push(format!("{name}/{w}: {issues:?}"));
                }
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }
}
