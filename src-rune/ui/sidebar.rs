use super::*;
use crate::library::voice;
use rune::{rich, Side, Span};
use std::sync::atomic::Ordering;
mod master;
#[cfg(test)]
mod tests;

/// The width of the strip of views at the window's left edge.
pub(super) const RAIL: f32 = 52.;
/// Below this width the panel is the one of a small window, and says less.
const COMPACT: f32 = 260.;
/// What a view keeps, besides its head line, however low the window is: its
/// search field, three rows and its actions. The sections above it scroll in
/// what is left.
const VIEW: f32 = 201.;
/// What it keeps where not even a fader would be in sight whole above that.
const LEAST: f32 = 206.;
const FADER: f32 = 90.;
/// What it needs around its list with its usual actions, and one row.
const ROOMY: f32 = 157.;
/// The tab that closes the panel. Half of it stands over the panel's edge.
const TAB: f32 = 24.;

/// Whether the master levels are in sight in the panel, in a window whose body
/// has this height. Otherwise the status strip has them, and
/// with them the overload reset.
pub(super) fn levels_shown(s: &State, full: f32) -> bool {
    master::shown(s, full) && master::needed(s, full) - master::GAP < above(s, full)
}
/// Whether the open view is only its head line.
fn folded(s: &State) -> bool {
    s.panel == Panel::Library && !s.plugins
}
/// The height of the sections above a view, never less than their heads.
fn above(s: &State, full: f32) -> f32 {
    let line = head_height(full);
    let view = if folded(s) { 0. } else { VIEW };
    let most = (full - line - view)
        .max(FADER.min(full - LEAST))
        .max(2. * (line + 1.));
    master::needed(s, full).min(most).max(0.)
}
/// How much of the panel a message below the body has to leave: `all notes off`
/// ends the head of its view, and nothing may hide that.
pub(super) fn kept(s: &State, full: f32) -> f32 {
    if s.panel == Panel::Midi {
        above(s, full) + 40. + 28.
    } else {
        0.
    }
}
/// A count of dropouts, which has room for only so many digits.
pub(super) fn xruns(count: u64) -> String {
    match count {
        1 => "1 xrun".into(),
        0..=999 => format!("{count} xruns"),
        _ => "999+ xruns".into(),
    }
}

/// The views of the side panel, always in reach, as in the manual's app
/// shell. The lit one is open, and pressing it again closes the panel.
pub(super) fn rail(s: &State, w: f32, h: f32) -> El {
    const EDGE_SPACE: f32 = 6.;
    const SPACE: f32 = 4.;
    let nav=[(Panel::Library,"library","plug-ins",PLUG),(Panel::Routing,"routing","routing",ROUTE),
        (Panel::Presets,"presets","presets","M3 6 H10 L12 9 H21 V19 H3 Z M3 10 H21"),
        (Panel::Midi,"midi","MIDI","M5 16 Q1 11 5 6 Q12 0 19 6 Q23 11 19 16 L15 20 H9 Z M7 11 V12 M10 8 V9 M14 8 V9 M17 11 V12")];
    // Focus goes to these buttons when a panel closes, so in a low window they
    // all get smaller, and none of them is dropped or pushed out.
    let each = ((h - 2. * EDGE_SPACE - 6. * SPACE) / 6.).floor().max(24.);
    let mut bar = col()
        .key("commands")
        .role("navigation")
        .label("Patch tools and editing")
        .w(RAIL)
        .h(h)
        .py(EDGE_SPACE)
        .gap(SPACE)
        .items_center()
        .fill(SURFACE);
    for (panel, id, name, path) in nav {
        let active = panel == s.panel && panels(s, w)[0].is_some();
        bar = bar.child(
            control(id, sentence(name), move |s| {
                if active {
                    s.sidebar = false;
                } else {
                    if w < BESIDE {
                        s.inspector = false;
                    }
                    if panel == Panel::Midi {
                        s.mapping_panel();
                    } else {
                        s.panel(panel);
                    }
                }
            })
            .help(drawn(name).to_lowercase())
            // The tooltip has the same word in lowercase.
            .description("")
            // Below, it would lie on the next one.
            .help_side(Side::Right)
            .checked(active)
            .size(40., each.min(40.))
            .shrink_by(0.)
            .px(0.)
            .fill(if active { ORANGE } else { SURFACE })
            .border(1., Color::TRANSPARENT)
            .hover_fill(if active { ORANGE } else { RAISED })
            .press_fill(if active { ORANGE } else { BG })
            .child(glyph(path, 18., if active { Color::BLACK } else { MUTED })),
        );
    }
    let edit = |key: &str, name: &str, path: &str, can: bool, forward: bool| {
        tool(key, name, path, move |s| s.history(forward))
            .data(steady::For::the(s.editor.patch))
            .size(40., each.min(32.))
            .shrink_by(0.)
            .help_side(Side::Right)
            .pending(!can)
    };
    bar.child(spacer())
        .child(edit(
            "undo",
            "Undo",
            "M10 5 L4 11 L10 17 M4 11 H14 Q20 11 20 19",
            s.editor.can_undo(),
            false,
        ))
        .child(edit(
            "redo",
            "Redo",
            "M14 5 L20 11 L14 17 M20 11 H10 Q4 11 4 19",
            s.editor.can_redo(),
            true,
        ))
}

/// The heads of the sections are lower where every row counts.
pub(super) fn head_height(full: f32) -> f32 {
    if full < 260. {
        26.
    } else if full < 460. {
        30.
    } else {
        36.
    }
}
/// From the panel's edge to all that it says, in a panel of this width.
fn margin(w: f32) -> f32 {
    if w < COMPACT {
        10.
    } else {
        14.
    }
}
/// What a row of a list keeps clear on either side, for its hover fill.
const ROW: f32 = 6.;
/// What a view has to know about the panel it is in.
#[derive(Clone, Copy)]
struct Fit {
    /// The width of the panel.
    w: f32,
    /// See `margin`.
    pad: f32,
    /// The height of its head.
    line: f32,
    /// The panel is the narrow one of a small window.
    compact: bool,
    /// The window is so low that the actions get lower for the list.
    low: bool,
}
/// `title ————`. The dashes are whole or not there at all: where the head has
/// more to say, they go to a second line, and there is only room for one.
pub(super) fn headline(title: &str) -> El {
    const LINE: f32 = 17.;
    row()
        .min_w(0.)
        .shrink_by(1.)
        .h(LINE)
        .flex_wrap()
        .gap(8.)
        .center_y()
        .clip_soft(0.)
        // The clip ends at a whole pixel, and the dashes need not.
        .pr(1.)
        .child(name(title).font(LABEL.lh(LINE)))
        .child(dashes().font(LABEL.lh(LINE)).shrink_by(0.))
}
fn name(title: &str) -> El {
    heading(title).text_case(TextCase::Lowercase).shrink_by(0.)
}
/// The same for a head that knows how much room there is. Without the dashes the
/// title is as wide as it reads, so that what follows it stays beside it.
fn headline_in(title: &str, room: f32) -> El {
    if room < title_width(title) + 8. + 4. * COLUMN + 1. {
        name(title)
    } else {
        headline(title)
    }
}
fn title_width(title: &str) -> f32 {
    columns(title) as f32 * COLUMN
}
/// How wide a character of `TINY` is: 0.6 of its size, and the tracking.
const PLATE: f32 = 6.8;
/// How many a view lists, as small as the other figures in the heads.
fn number(count: usize, name: &str) -> El {
    tiny(count.to_string())
        .color(MUTED)
        .shrink_by(0.)
        .role("status")
        .label(match name.strip_suffix('s') {
            Some(one) if count == 1 => format!("1 {one}"),
            _ => format!("{count} {name}"),
        })
}
/// The head of a view: what it lists, and how many there are.
fn header(title: &str, name: &str, count: usize, fit: Fit) -> El {
    row()
        .w_full()
        .h(fit.line)
        .shrink_by(0.)
        .pl(fit.pad)
        .pr(master::clear(fit.w))
        .center_y()
        .gap(8.)
        .child(headline(title))
        .child(number(count, name))
}
/// The way out of the panel, on its edge as the old app had it. It is at the
/// same place over every view, and over what scrolls below it.
fn tab(s: &State, w: f32, line: f32) -> El {
    let tab = control("hide-side", "Hide sidebar", |_| {})
        .absolute(w - TAB / 2., ((line - TAB) / 2.).floor())
        .size(TAB, TAB)
        .px(0.)
        .fill(SURFACE)
        .paint_order(1)
        .help("hide sidebar")
        // The same words as its name.
        .description("")
        .help_side(Side::Right)
        .on_press(|s: &mut State, tx: &mut Tx| s.switch_panel(tx, |s| s.sidebar = false))
        .child(arrowhead(Turn::Left, 14., INK));
    // F6 goes to the view, past the sections that are always here. In the MIDI
    // view it goes to what stops a note.
    if s.panel == Panel::Midi {
        tab
    } else {
        tab.landmark_entry()
    }
}
/// The commands under a list. In a small window they have less air.
fn foot(fit: Fit) -> El {
    row()
        .w_full()
        .h(if fit.low { 30. } else { 44. })
        .shrink_by(0.)
        .pl(fit.pad)
        .pr(8.)
        .gap(if fit.compact { 4. } else { 8. })
        .center_y()
}
fn snug(button: El, fit: Fit) -> El {
    let button = if fit.compact { button.px(5.) } else { button };
    // With room for the ring around it, also at the edge of the panel.
    if fit.low {
        button.h(24.)
    } else {
        button
    }
}
/// A row of a list, without a box. Hairlines part it from the next. The bar at
/// its left marks the chosen one, in a list where one can be.
fn line(
    key: String,
    name: String,
    chosen: Option<bool>,
    h: f32,
    action: impl Fn(&mut State) + 'static,
) -> El {
    // The list clips what is outside of it, so the ring is inside.
    let row = ring_inside(row())
        .key(key)
        .role("button")
        .label(name)
        .focusable(true)
        .min_w(0.)
        .grow(1.)
        .h(h)
        .px(ROW)
        .gap(8.)
        .center_y()
        .hover_group()
        .hover_fill(RAISED)
        .press_fill(BG)
        .on_press(action);
    let Some(chosen) = chosen else {
        return row;
    };
    row.checked(chosen)
        .children(chosen.then(|| el().absolute(0., 0.).size(3., h).fill(ORANGE).a11y_hidden()))
}
/// The whole of a row that is cut. It lies beside the panel, because below the
/// row it would cover the ones that come next. `last` is the row's last control.
fn beside(row: El, last: String) -> El {
    // The name of the row says it already.
    row.description("").help_anchor(last).help_side(Side::Right)
}
/// How many columns a text of the label style takes. East Asian scripts take
/// two for a character.
fn columns(text: &str) -> usize {
    let wide = |c: char| c >= '\u{1100}' && c != '…';
    text.chars().map(|c| 1 + usize::from(wide(c))).sum()
}
/// How many of them fit in a row of a list, beside what else is in it.
fn room(fit: Fit, taken: f32) -> usize {
    let list = fit.w - 2. * (fit.pad - ROW);
    ((list - 2. * ROW - taken) / COLUMN).max(0.) as usize
}
pub(super) fn panel(s: &State, w: f32, h: f32) -> El {
    // Side by side, never one in the other. Moving focus scrolls only the
    // nearest list, so a list in a scrolled panel could keep it out of sight.
    let above = above(s, h);
    let sections = master::sections(s, w, h, levels_shown(s, h));
    let line = head_height(h);
    let fit = Fit {
        w,
        pad: margin(w),
        line,
        compact: w < COMPACT,
        low: line < 30. && h - above < line + ROOMY,
    };
    let view = col()
        .key("view")
        .w_full()
        .h(h - above)
        .shrink_by(0.)
        .clip_soft(0.);
    let view = match s.panel {
        Panel::Library => library(s, view, fit),
        Panel::Presets => presets(s, view, fit),
        Panel::Routing => routing(s, view, fit),
        Panel::Midi => view.child(midi::panel(s, fit.pad, h - above)),
    };
    // Focus in either part belongs to the panel: see `State::switch_panel`.
    col()
        .key(format!("sidebar-{:?}", s.panel))
        .role("region")
        .label(match s.panel {
            Panel::Library => "Plug-in library",
            Panel::Presets => "Presets",
            Panel::Routing => "Routing",
            Panel::Midi => "MIDI mappings",
        })
        .size(w, h)
        // Its tab reaches over the canvas.
        .paint_order(1)
        .fill(SURFACE)
        // In a small window the inspector takes this panel's place, along with the
        // row that opened it. Focus would move to the first cable, where Delete
        // cuts that cable, and nobody has gone to the card either. A card that
        // was pressed keeps it.
        .focus_return("close-inspector")
        .child(thumbed(
            col()
                .key("sidebar-body")
                .w_full()
                .h((above - 1.).max(0.))
                .shrink_by(0.)
                .scroll(ScrollSpec::default())
                .child(sections),
        ))
        .child(rule().shrink_by(0.))
        .child(tab(s, w, line))
        .child(view)
}

fn add_folder(s: &State) -> El {
    // Windows returns focus here when its folder picker closes.
    command(
        "add-plugin-folder",
        "Add folder",
        "+ add folder",
        State::add_folder,
    )
    .pending(s.files.choosing_folder)
}

/// `name · vendor` in so many columns, and whether all of it is there. The name
/// goes first: the vendor has what it leaves, and is left out where that is only
/// a letter or two. A name that is too long by itself loses its middle, because
/// the plug-ins of one maker begin alike.
fn entry(name: &str, extra: &str, ink: Color, room: usize) -> (El, bool) {
    const PART: &str = " · ";
    let (mut words, extra) = (name.to_lowercase(), extra.to_lowercase());
    let start = words.len();
    let left = room.saturating_sub(columns(&words) + columns(PART));
    let whole = columns(&extra) <= left;
    if !whole && ink == DANGER {
        // `blocked` is no vendor. Cut, it would read like the command `block…`.
        let words = row()
            .grow(1.)
            .min_w(0.)
            .center_y()
            .a11y_hidden()
            .child(mono(words).color(INK).min_w(0.).truncate_middle())
            .child(mono(format!("{PART}{extra}")).color(ink).shrink_by(0.));
        return (words, false);
    }
    let both = whole || left >= 4;
    if both {
        words.push_str(PART);
        words.push_str(&extra);
    }
    let end = words.len();
    let words = rich(words, vec![Span::new(start, end).color(ink)])
        .font(LABEL)
        .color(INK)
        .grow(1.)
        .min_w(0.)
        .a11y_hidden();
    let words = if both {
        words.truncate()
    } else {
        words.truncate_middle()
    };
    (words, whole)
}
/// What the head of the library reads in a panel of this width.
pub(super) fn library_title(w: f32) -> &'static str {
    if w < COMPACT {
        "plugins"
    } else {
        "VST3 plugins"
    }
}
/// The library's head line. It opens and closes the list like the sections
/// above it, and `[ scan ]` stands beside its sign.
fn library_head(s: &State, count: usize, fit: Fit) -> El {
    let open = s.plugins;
    let toggle = move |s: &mut State| s.plugins = !open;
    let scan = if s.files.scanning {
        command("stop-scan", "Cancel scan", "cancel", |s| {
            s.files.cancel.store(true, Ordering::Release)
        })
    } else {
        command("scan", "Scan plug-in folders", "scan", State::scan).help(SCAN)
    };
    let title = library_title(fit.w);
    // With the command's own margin there is 8 at each side of its brackets.
    const AIR: f32 = 3.;
    let word = if s.files.scanning { "cancel" } else { "scan" };
    let command = (columns(word) + 4) as f32 * COLUMN + 10.;
    let figures = 8. + columns(&count.to_string()) as f32 * PLATE;
    let sign = AIR + master::CHEVRON + master::clear(fit.w);
    let room = fit.w - fit.pad - figures - AIR - command - sign;
    let head = headline_in(title, room).a11y_hidden();
    row()
        .key("library-head")
        .w_full()
        .h(fit.line)
        .shrink_by(0.)
        .center_y()
        .child(
            master::section(
                "toggle-library",
                "VST3 plug-ins",
                head,
                open,
                fit.w,
                fit.line,
            )
            .min_w(0.)
            .shrink_by(1.)
            .pr(0.)
            .on_press(toggle),
        )
        .child(number(count, "plug-ins").pl(8.))
        .child(
            // For the pointer, like the sign at the end.
            el().h(fit.line)
                .grow(1.)
                .min_w(AIR)
                .a11y_hidden()
                .on_press(toggle),
        )
        .child(
            scan.h(24.)
                .px(4.)
                .shrink_by(0.)
                .border(1., Color::TRANSPARENT),
        )
        .child(master::sign(open, fit.w, fit.line, toggle).pl(AIR))
}

/// What the list of the library has now.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Listed {
    Some,
    /// The first scan is not over.
    Fills,
    /// The search leaves none, or none that can be added.
    NoMatch,
    Nothing,
    /// There are some, but none that can be added.
    Blocked,
}
pub(super) const FILLS: &str = "Scanning folders";
/// What has to come before a scan, and what can be done after it.
const SCAN: &str =
    "Finds the VST3 plug-ins that are installed. If one is still missing, add its folder.";
pub(super) fn listed(s: &State) -> Listed {
    let found = matches(s);
    let free = |i: &u32| {
        let plugin = s.files.plugins.get(*i as usize);
        plugin.is_some_and(|p| s.blocked(&p.path).is_none())
    };
    if found.iter().any(free) {
        Listed::Some
    } else if found.is_empty() && (s.files.scanning || !s.ready) {
        Listed::Fills
    } else if !s.files.filter.text.trim().is_empty() {
        Listed::NoMatch
    } else if found.is_empty() {
        Listed::Nothing
    } else {
        Listed::Blocked
    }
}
/// The rows on this page of the list that add an effect, and whether all of them do.
pub(super) fn adding(s: &State) -> (Vec<String>, bool) {
    let found = matches(s);
    let page = shown_page(s, found.len());
    let rows = found.iter().skip(page * PAGE).take(PAGE);
    let free = |i: &&u32| {
        let plugin = s.files.plugins.get(**i as usize);
        plugin.is_some_and(|p| s.blocked(&p.path).is_none())
    };
    let all = rows.clone().all(|i| free(&i));
    let rows = rows.filter(free).map(|i| format!("plugin-{i}"));
    (rows.collect(), all)
}
/// The button that turns to the nearest page with a row that adds an effect, and its
/// name, while the page that is shown has none.
pub(super) fn turns_to_add(s: &State) -> Option<(&'static str, &'static str)> {
    let found = matches(s);
    let page = shown_page(s, found.len());
    let free = |i: &u32| {
        let plugin = s.files.plugins.get(*i as usize);
        plugin.is_some_and(|p| s.blocked(&p.path).is_none())
    };
    let rows = found.iter().enumerate().filter(|(_, i)| free(i));
    let pages = rows.map(|(at, _)| at / PAGE);
    let nearest = pages.min_by_key(|at| at.abs_diff(page))?;
    if nearest > page {
        Some(("next-fx", "Next"))
    } else {
        (nearest < page).then_some(("prev-fx", "Prev"))
    }
}
const SEARCH: &str = "field-plugins";
/// How many of them there are on a page, and the one that is shown.
const PAGE: usize = 36;
fn shown_page(s: &State, count: usize) -> usize {
    s.files.page.min(count.saturating_sub(1) / PAGE)
}
/// Which of the plug-ins the search leaves.
fn matches(s: &State) -> std::sync::Arc<[u32]> {
    let f = &s.files;
    let q = f.filter.text.trim();
    let count = f.plugins.len() as u64;
    f.index.get("library", q, (f.scan_id, count), |filter| {
        let named = |p: &crate::library::Plugin| {
            let vendor = p.vendor.as_ref();
            filter.is_empty()
                || p.name.to_lowercase().contains(filter)
                || vendor.is_some_and(|v| v.to_lowercase().contains(filter))
        };
        let all = f.plugins.iter().enumerate();
        let some = all.filter(|(_, p)| named(p));
        some.map(|(i, _)| i as u32).collect()
    })
}

fn library(s: &State, pane: El, fit: Fit) -> El {
    let (f, compact, pad) = (&s.files, fit.compact, fit.pad);
    let q = f.filter.text.trim();
    let found = matches(s);
    // The first scan lists nothing before it is over, but it counts. The text
    // below has the same number.
    let counting = found.is_empty() && (f.scanning || !s.ready);
    let count = if counting { f.found } else { found.len() };
    let pane = pane.child(library_head(s, count, fit));
    if !s.plugins {
        return pane.child(rule());
    }
    // `[ + ]` with the space before it, and the options of the row.
    let room = room(fit, 8. + 5. * COLUMN + SIGN);
    let page = shown_page(s, found.len());
    let mut list = scroll(if found.is_empty() {
        "plugin-help"
    } else {
        "plugin-list"
    })
    .role("group")
    .label("Available plug-ins")
    .description("Choose one to insert it. Drag it onto the middle of a cable to split the cable, or onto empty space to place it without cables.")
    .focus_group()
    .no_focus_follows()
    .px(pad - ROW);
    if found.is_empty() {
        let (title, body) = match listed(s) {
            Listed::Fills => {
                let s = if f.found == 1 { "" } else { "s" };
                let body = format!("{} plug-in{s} found so far.", f.found);
                (FILLS, Some(body))
            }
            Listed::NoMatch => ("No matches", None),
            _ => ("No VST3 plug-ins found", None),
        };
        list = list.child(
            col()
                .key("plugin-list-empty")
                .w_full()
                .px(6.)
                .py(12.)
                .gap(10.)
                .child(
                    mono(drawn(title))
                        .a11y_value(title)
                        .text_case(TextCase::Lowercase)
                        .color(INK),
                )
                .children(body.map(|body| para(drawn(&body)).a11y_value(body)))
                .children((!f.scanning && q.is_empty()).then(|| add_folder(s))),
        );
    }
    for i in found.iter().skip(page * PAGE).take(PAGE).copied() {
        let p = &f.plugins[i as usize];
        let blocked = s.blocked(&p.path).is_some();
        let (path, name) = (p.path.clone(), p.name.clone());
        let extra = if blocked {
            "blocked"
        } else {
            p.vendor
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("VST3")
        };
        let expanded = f.selected_plugin.as_deref() == Some(&p.path);
        let folder = p.path.clone();
        let (words, whole) = entry(&p.name, extra, if blocked { DANGER } else { MUTED }, room);
        let show = line(
            format!("plugin-{i}"),
            format!(
                "{} {}, {}",
                if blocked {
                    "Review blocked plug-in"
                } else {
                    "Insert"
                },
                name,
                extra
            ),
            None,
            30.,
            move |s: &mut State| {
                if blocked {
                    s.open(Dialog::Quarantine);
                } else {
                    s.insert(&path, &name, true);
                }
            },
        )
        .child(words)
        .child(
            mono(if blocked { "[ ! ]" } else { "[ + ]" })
                .color(if blocked { DANGER } else { MUTED })
                .group_color(if blocked { DANGER } else { ORANGE })
                .shrink_by(0.)
                .a11y_hidden(),
        );
        // The other names say who made it. This one comes with the program, so its row
        // says what it is for, to the eye on demand and to a screen reader.
        let included = !blocked && voice::is_included(p);
        let show = match (whole, included) {
            (true, false) => show,
            (true, true) => beside(show.help(voice::purpose()), format!("details-{i}")),
            (false, _) => {
                let mut all = format!("{} · {extra}", p.name).to_lowercase();
                if included {
                    all = format!("{all}. {}", voice::purpose());
                }
                beside(show.help(all), format!("details-{i}"))
            }
        };
        let show = if included {
            show.description(voice::purpose())
        } else {
            show
        };
        let show = if blocked {
            show
        } else {
            let scan = f.scan_id;
            show.on_drag_payload(move |s: &State| {
                if s.files.scan_id != scan {
                    return None;
                }
                let entry = s.files.plugins.get(i as usize)?;
                Some(rune::DragPayload::tagged("patchtray/effect", entry.clone()))
            })
            .drag_threshold(6.)
            .drag_preview_label(p.name.clone())
            .data(crate::app::steady::Once)
        };
        list = list.child(
            row()
                .key(format!("library-row-{i}"))
                // What it adds goes into this patch.
                .data(steady::For::the((s.editor.patch, &p.path)))
                .w_full()
                .shrink_by(0.)
                .center_y()
                .child(menu::library(show, p, blocked))
                .child(
                    ring_inside(tool(
                        &format!("details-{i}"),
                        &format!("Options for {}", p.name),
                        MORE,
                        move |s| {
                            s.files.selected_plugin = (!expanded).then(|| folder.clone());
                        },
                    ))
                    .expanded(expanded),
                ),
        );
        if expanded {
            let (file, name, block) = (p.path.clone(), p.name.clone(), p.path.clone());
            list = list.child(
                col()
                    .key(format!("library-details-{i}"))
                    .data(steady::For::the(&p.path))
                    .w_full()
                    .shrink_by(0.)
                    .gap(8.)
                    .padding(8.)
                    .fill(BG)
                    .border(1., border_color(LINE))
                    .child(tiny("file").a11y_hidden())
                    .child(
                        readout(p.path.clone())
                            .color(MUTED)
                            .selectable(true)
                            .w_full()
                            .wrap(),
                    )
                    .child(
                        row()
                            .w_full()
                            .gap(6.)
                            .children((!blocked).then(|| {
                                control(format!("unwired-{i}"), "Add unwired", move |s| {
                                    s.insert(&file, &name, false)
                                })
                                .data(steady::Once)
                                .child(caption(
                                    if compact { "unwired" } else { "add unwired" },
                                    MUTED,
                                ))
                            }))
                            .child(button(
                                format!("block-{i}"),
                                if blocked { "unblock" } else { "block…" },
                                move |s| {
                                    if blocked {
                                        s.block(block.clone(), false);
                                    } else {
                                        menu::ask_to_block(s, block.clone());
                                    }
                                },
                            )),
                    ),
            );
        }
        // The box of an open row has an edge of its own.
        if !expanded {
            list = list.child(rule().shrink_by(0.));
        }
    }
    if let [only] = f.plugins.as_slice() {
        if q.is_empty() && s.blocked(&only.path).is_none() && voice::is_included(only) {
            // Nothing else is installed yet. Tab reaches this directly, and the arrow keys
            // stay with the plug-ins.
            let add = add_folder(s).focus_group_item(false);
            list = list.child(row().w_full().px(6.).py(12.).child(add));
        }
    }
    let mut pane = pane
        .child(
            row()
                .w_full()
                .shrink_by(0.)
                .px(pad)
                .pb(8.)
                .gap(4.)
                .center_y()
                .child(
                    field(SEARCH, "Find a plug-in", &f.filter, |s| &mut s.files.filter)
                        .on_input_change(|s: &mut State, _| s.files.page = 0)
                        .placeholder("search...", DIM)
                        .grow(1.)
                        .min_w(0.),
                )
                .children((!q.is_empty()).then(|| {
                    let clear = tool("clear-filter", "Clear search", CLOSE, |_| {});
                    clear.on_press(|s: &mut State, tx: &mut Tx| {
                        s.files.filter = TextEdit::new("");
                        s.files.page = 0;
                        // This button goes with the text, and focus was on it.
                        let ring = tx.by_keys();
                        focus_in_view(tx, SEARCH, &[], ring);
                    })
                })),
        )
        .child(rule())
        .child(list);
    if found.len() > PAGE {
        pane = pane.child(rule()).child(
            row()
                .w_full()
                .h(if fit.low { 30. } else { 38. })
                .shrink_by(0.)
                .px(pad)
                .justify_between()
                .center_y()
                .child(
                    button("prev-fx", "prev", move |s| {
                        s.files.page = page.saturating_sub(1)
                    })
                    .h(if fit.low { 24. } else { 28. })
                    .pending(page == 0),
                )
                .child(mono(format!(
                    "{} / {}",
                    page + 1,
                    found.len().div_ceil(PAGE)
                )))
                .child(
                    button("next-fx", "next", move |s| s.files.page = page + 1)
                        .h(if fit.low { 24. } else { 28. })
                        .pending((page + 1) * PAGE >= found.len()),
                ),
        );
    }
    pane.child(rule()).child(
        foot(fit)
            .child(snug(
                button("folders", "folders", |s| {
                    s.refresh_blocked();
                    s.open(Dialog::Quarantine);
                }),
                fit,
            ))
            .child(spacer())
            .child(
                tool(
                    "blocked",
                    "Review blocked plug-ins",
                    "M8 10 V7 Q8 3 12 3 Q16 3 16 7 V10 M5 10 H19 V21 H5 Z M12 14 V17",
                    |s| {
                        s.refresh_blocked();
                        s.open(Dialog::Quarantine);
                    },
                )
                .h(if fit.low { 24. } else { 28. }),
            ),
    )
}

fn presets(s: &State, pane: El, fit: Fit) -> El {
    /// The tooltip of the button, as long as nobody has a preset.
    const FIRST: &str = "A preset keeps the cables, plug-in settings and MIDI controls together.";
    let (f, pad) = (&s.files, fit.pad);
    let mut list = scroll("presets-list").px(pad - ROW);
    let none = f.presets.is_empty();
    if none {
        list = list.child(row().w_full().px(6.).py(12.).child(state("Empty", MUTED)));
    }
    for (i, name) in f.presets.iter().enumerate() {
        let (a, b, c) = (name.clone(), name.clone(), name.clone());
        let selected = f.current.as_ref() == Some(name);
        let open = line(
            format!("preset-{i}"),
            format!("Open preset {name}"),
            Some(selected),
            36.,
            move |s| s.request_document_here(Some(a.clone())),
        )
        // The user's own word, so it keeps its case.
        .child(
            label(name.clone())
                .key("words")
                .grow(1.)
                .min_w(0.)
                .truncate_middle()
                .a11y_hidden(),
        )
        .children(selected.then(|| tiny("[ open ]").color(ORANGE).shrink_by(0.).a11y_hidden()))
        .help_when_descendant_truncated("words", name.clone(), None);
        list = list
            .child(
                row()
                    .data(steady::For::the(name))
                    .w_full()
                    .shrink_by(0.)
                    .center_y()
                    .child(beside(open, format!("delete-{i}")))
                    .child(tool(
                        &format!("rename-{i}"),
                        &format!("Rename {name}"),
                        EDIT,
                        move |s| {
                            s.files.name = TextEdit::new(b.clone());
                            s.files.target = b.clone();
                            s.open(Dialog::Rename);
                        },
                    ))
                    .child(tool(
                        &format!("delete-{i}"),
                        &format!("Delete {name}"),
                        REMOVE,
                        move |s| {
                            s.files.target = c.clone();
                            s.open(Dialog::Delete);
                        },
                    )),
            )
            .child(rule().shrink_by(0.));
    }
    let save = primary(
        "save-patch",
        if f.pending {
            "working…"
        } else {
            "save patch"
        },
        State::save,
    )
    .description(if none { FIRST } else { "" })
    .off(s.save_blocked())
    .h(if fit.low { 24. } else { 28. })
    .grow(1.);
    let save = if none { save.help(drawn(FIRST)) } else { save };
    pane.child(header("Presets", "presets", f.presets.len(), fit))
        .child(
            row()
                .w_full()
                .shrink_by(0.)
                .px(pad)
                .pb(8.)
                .gap(6.)
                .child(command("new", "New patch", "new", |s| {
                    s.request_document_here(None)
                }))
                .child(button("save-as", "save as…", |s| s.open(Dialog::Save))),
        )
        .child(rule())
        .child(list)
        .child(rule())
        .children((!s.license.is_pro).then(|| {
            row().w_full().shrink_by(0.).px(pad).pt(8.).child(
                tiny("Free · one saved preset")
                    .text_case(TextCase::Lowercase)
                    .w_full()
                    .wrap(),
            )
        }))
        .child(foot(fit).pr(pad).child(save))
}
/// The next row moves up under the pointer, so the second click of a pair must
/// not disconnect it too. Focus leaves the rows, so a second Enter cannot either.
fn disconnect(s: &mut State, from: &str, to: &str, tx: &mut Tx) {
    // Keys and screen readers press without a point.
    let press = tx
        .press_point()
        .map(|p| (tx.clock(), p.window_x, p.window_y));
    let again = match (s.unpatched, press) {
        (Some((t, x, y)), Some((now, px, py))) => {
            now - t < tx.double_click_interval() && (px - x).abs().max((py - y).abs()) < 20.
        }
        _ => false,
    };
    s.unpatched = press;
    if !again {
        s.unpatch(from, to);
    }
    tx.focus("routing-list", tx.by_keys());
}
/// `from → to` in so many columns, and whether all of it is there. A short name
/// leaves the other what it does not need, and both lose their middle.
fn cable(from: &str, to: &str, room: usize) -> (El, bool) {
    const TO: &str = " → ";
    let names = [from, to].map(str::to_lowercase);
    let [a, b] = [columns(&names[0]), columns(&names[1])];
    let room = room.saturating_sub(columns(TO));
    let whole = a + b <= room;
    let half = room / 2;
    let widths = if a <= half {
        [a, room - a]
    } else if b <= half {
        [room - b, b]
    } else {
        [half, room - half]
    };
    let mut names = names.into_iter().zip(widths).map(|(name, most)| {
        let cut = columns(&name) > most;
        let name = mono(name).color(INK).shrink_by(0.);
        if cut {
            // Half a point more, so that no rounding takes a letter.
            name.w(most as f32 * COLUMN + 0.5).truncate_middle()
        } else {
            name
        }
    });
    let words = row()
        .grow(1.)
        .min_w(0.)
        .center_y()
        .a11y_hidden()
        .children(names.next())
        .child(mono(TO).color(INK).shrink_by(0.))
        .children(names.next());
    (words, whole)
}
fn routing(s: &State, pane: El, fit: Fit) -> El {
    let g = &s.editor.graph;
    let mut list = scroll("routing-list")
        .label("Nodes and cables")
        // Only `disconnect` puts focus here. Tab goes straight to the rows.
        .focusable(true)
        .tab_index(-1)
        .px(fit.pad - ROW);
    if let Some(from) = &s.editor.patching {
        if let Some(node) = g.node(from) {
            list = list
                .child(
                    row()
                        .w_full()
                        .shrink_by(0.)
                        .px(ROW)
                        .py(8.)
                        .gap(8.)
                        .center_y()
                        .child(
                            mono(format!("connect from {}", node.name))
                                .a11y_value(format!("Connect from {}", node.name))
                                .text_case(TextCase::Lowercase)
                                // A name can be one long word.
                                .wrap_anywhere()
                                .grow(1.)
                                .min_w(0.)
                                .color(ORANGE),
                        )
                        .child(button("cancel-wire", "cancel", State::deselect).shrink_by(0.)),
                )
                .child(rule().shrink_by(0.));
        }
    }
    for (i, n) in g.nodes.iter().enumerate() {
        let (a, b) = (n.id.clone(), n.id.clone());
        let selected = s.editor.selected.contains(&a);
        let target = s.editor.patching.is_some();
        let disabled = s
            .editor
            .patching
            .as_ref()
            .is_some_and(|from| g.candidate(from, &n.id).is_err());
        let kind = format!("{} · {}", board::kind(n), board::binding(n)).to_lowercase();
        let connect = target && !disabled;
        let start = !target && n.kind != Kind::Output;
        // `[ connect ]` with the space before it, or the control beside the row.
        let taken = match (connect, start) {
            (true, _) => 83.,
            (_, true) => 28.,
            _ => 0.,
        };
        let cut = columns(&kind) > room(fit, taken);
        let entry = line(
            format!("route-{i}"),
            format!(
                "{} {}, {}, {}",
                match target {
                    true => "Connect to",
                    false if s.selection_opens() => "Inspect",
                    false => "Select",
                },
                n.name,
                board::kind(n),
                board::binding(n)
            ),
            Some(selected),
            44.,
            move |s| s.select(&a, false),
        )
        .off(disabled)
        .child(
            col()
                .key("lines")
                .grow(1.)
                .min_w(0.)
                .a11y_hidden()
                .gap(2.)
                .child(
                    // As the card writes it.
                    mono(n.name.clone())
                        .key("words")
                        .text_case(TextCase::Lowercase)
                        .color(INK)
                        .w_full()
                        .truncate_middle(),
                )
                .child(mono(kind.clone()).w_full().truncate()),
        )
        .children(connect.then(|| {
            tiny("[ connect ]")
                .color(ORANGE)
                .shrink_by(0.)
                .a11y_hidden()
        }));
        let entry = if cut {
            entry.help(format!("{} · {kind}", n.name))
        } else {
            entry.help_when_descendant_truncated("lines/words", n.name.clone(), None)
        };
        let entry = beside(entry, format!("start-{i}"));
        list = list
            .child(
                row()
                    .key(format!("route-row-{}", n.id))
                    .data(steady::For::the((s.editor.patch, &n.id, &n.path)))
                    .w_full()
                    .shrink_by(0.)
                    .center_y()
                    .child(entry)
                    .children(start.then(|| {
                        tool(
                            &format!("start-{i}"),
                            &format!("Start a cable from {}", n.name),
                            ROUTE,
                            move |s| s.wire(&b),
                        )
                    })),
            )
            .child(rule().shrink_by(0.));
    }
    list = list.child(
        row()
            .w_full()
            .h(32.)
            .shrink_by(0.)
            .px(ROW)
            .gap(8.)
            .center_y()
            .child(headline("Cables"))
            .child(number(g.connections.len(), "cables")),
    );
    for link in &g.connections {
        let (a, b) = (link.source.clone(), link.target.clone());
        let (c, d) = (a.clone(), b.clone());
        let key = State::cable_key(&a, &b);
        let [from, to] = [&a, &b].map(|id| g.node(id).map_or("?", |n| n.name.as_str()));
        let name = format!("{from} → {to}");
        let (words, whole) = cable(from, to, room(fit, SIGN));
        let chosen = s.editor.cable.as_ref() == Some(&(a.clone(), b.clone()));
        let does = if s.selection_opens() {
            "Configure"
        } else {
            "Select"
        };
        let edit = line(
            format!("edit-{key}"),
            format!("{does} {name}"),
            Some(chosen),
            32.,
            move |s| s.select_wire(&a, &b),
        )
        .child(words);
        let edit = if whole {
            edit
        } else {
            beside(edit.help(name.to_lowercase()), format!("disconnect-{key}"))
        };
        list = list.child(rule().shrink_by(0.)).child(
            row()
                .key(format!("row-{key}"))
                .data(steady::For::the(s.editor.patch))
                .w_full()
                .shrink_by(0.)
                .center_y()
                .child(edit)
                .child(
                    ring_inside(tool(
                        &format!("disconnect-{key}"),
                        &format!("Disconnect {name}"),
                        CLOSE,
                        |_| {},
                    ))
                    .on_press(move |s: &mut State, tx: &mut Tx| disconnect(s, &c, &d, tx)),
                ),
        );
    }
    let add = |button: El| {
        let to = steady::For::the(s.editor.patch);
        snug(button, fit).px(5.).data(to)
    };
    pane.child(header("Routing", "cards", g.nodes.len(), fit))
        .child(rule())
        .child(list)
        .child(rule())
        .child(
            foot(fit)
                .child(mono("add").color(DIM).a11y_hidden())
                .child(add(command("add-input", "Add input", "in", |s| {
                    s.add_port(true)
                })))
                .child(add(command("add-output", "Add output", "out", |s| {
                    s.add_port(false)
                })))
                .child(
                    add(command("add-midi", "Add MIDI input", "midi", |_| {})).on_press(
                        |s: &mut State, tx: &mut Tx| s.switch_panel(tx, State::mapping_panel),
                    ),
                ),
        )
}
