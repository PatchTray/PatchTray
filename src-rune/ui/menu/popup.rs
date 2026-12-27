//! Draws every menu of the window, those of text fields too, in place of the
//! native ones. Rune hands them over (`wire`), keeps one open at a time and
//! runs what was chosen once the menu is gone and focus is back where it was.
//! Nothing here runs while no menu is open.
use super::*;
use crate::ui::chrome::columns;
use crate::ui::{border_color, mono, row, tiny, DIM, EDGE, SURFACE};
use rune::{Align, App, HasPopup, Key, KeyEvent, PopupEntry, PopupMenuRequest, Side};
use std::time::Duration;

/// The first item of a menu that has a title. It cannot be chosen.
pub(super) const HEAD: &str = "menu-head";
/// Marks an item that is on or off, so that it says so when it is off as well.
pub(super) const SWITCH: &str = "switch";
const ROW: f32 = 24.;
/// The line back to the menu, above a list that covers it, and its hairline.
const BACK: f32 = ROW + 1.;
/// A line that is not available: darker than any other, and still readable.
pub(super) const OFF: Color = color(0x7d7d86);
/// What is free above and below the lines, and around a divider.
const PAD: f32 = 4.;
/// What stays free between a menu and the edge of the window.
const MARGIN: f32 = 8.;
const NARROWEST: f32 = 170.;
const WIDEST: f32 = 320.;
/// What is free at each side of the words of a line.
const SIDE: f32 = 12.;
/// How far the rows are apart of a name that takes more than one.
const LEAD: f32 = 15.;
/// How long the pointer rests on a line before its submenu opens, or before
/// that of another line closes. On its way into a submenu it crosses others.
const REST: Duration = Duration::from_millis(250);

/// The menu that is open.
pub(crate) struct Open {
    request: PopupMenuRequest,
    /// The dialog it was opened in, if any. It closes when that changes.
    dialog: Dialog,
    /// The patch that was there then.
    patch: u64,
    /// The entry whose submenu is open.
    sub: Option<usize>,
    /// The key of the line that has the focus. Rune lights a line for the
    /// pointer too, and that one stays lit when the arrow keys go on from it.
    at: String,
    /// The keys are in use, and the pointer rests. Lines that scroll by under it do
    /// not take the focus then.
    keys: bool,
    /// Keeps a menu that replaces another from being taken for the same one.
    turn: u64,
}
/// Which line has the focus, and whether the keys brought it there.
#[derive(Clone, Copy)]
struct On<'a> {
    key: &'a str,
    keys: bool,
}
impl Open {
    /// Which menu it is, while it is there to choose from.
    pub(crate) fn turn(&self) -> Option<u64> {
        self.request.is_open().then_some(self.turn)
    }
    /// Whether another patch has come since it was opened. What is in it was about the
    /// one before. A dialog closes by itself if it is about that, and its menus with it.
    pub(super) fn is_old(&self, s: &State) -> bool {
        self.dialog == Dialog::None && self.patch != s.editor.patch
    }
    fn on(&self) -> On<'_> {
        On {
            key: &self.at,
            keys: self.keys,
        }
    }
}

pub(crate) fn wire(app: App<State>) -> App<State> {
    app.on_key_capture(State::key_first)
        .in_window_popup_menus(true)
        .on_popup_menu(|s: &mut State, request, tx| {
            if s.opening.is_some() || s.session.replacing {
                // No menu shows then, and this one would later appear by itself.
                tx.resolve_popup_menu(None);
                return;
            }
            let turn = s.menu.as_ref().map_or(0, |m| m.turn.wrapping_add(1));
            s.menu = Some(Open {
                request,
                dialog: s.dialog,
                patch: s.editor.patch,
                sub: None,
                at: String::new(),
                keys: false,
                turn,
            });
        })
}

/// The open menu, over everything else in a window of `w` by `h`.
pub(in crate::ui) fn layer(s: &State, cx: &Cx<State>, w: f32, h: f32) -> Option<El> {
    let open = s.menu.as_ref()?;
    let request = &open.request;
    if !request.is_open() || open.dialog != s.dialog || open.is_old(s) {
        return None;
    }
    let point = request.point();
    let ([x, mut y, across, mut down], mut gap) = match request.anchor_rect() {
        Some(rect) if request.positioned().is_none() => (rect, 4.),
        // One that has a place for the current choice covers its control.
        Some([x, y, w, _]) => ([x, y, w, 0.], 0.),
        None => {
            let within = |v: f32, room: f32| v.min(room - MARGIN).max(MARGIN);
            ([within(point.x, w), within(point.y, h), 0., 0.], 0.)
        }
    };
    let entries = request.menu().entries();
    let title = match entries.first() {
        Some(PopupEntry::Item(head)) if head.id() == HEAD => Some(head.title()),
        _ => None,
    };
    let bounds = Bounds {
        min: request.min_width().max(NARROWEST),
        w: w - 2. * MARGIN,
        h: h - 2. * MARGIN,
    };
    // Rune puts it below or above. With no room for either it covers its place.
    let tall = height(entries, &bounds);
    if y + down + gap + tall > h - MARGIN && y - gap - tall < MARGIN {
        (y, down, gap) = (h - MARGIN - tall, 0., 0.);
    }
    // Where the list of a line with more goes, once it is known where the menu is.
    let place = |sub: &PopupMenu| Some(Place::of(cx.window_layout("menu")?, widest(sub), w));
    let over = entries.iter().any(|entry| match entry {
        PopupEntry::Submenu { menu, .. } => place(menu) == Some(Place::Over),
        _ => false,
    });
    let lines = lines(entries, open, over, &bounds);
    let mut menu = surface("menu", title.unwrap_or("Menu"), entries, &bounds)
        .children(title.map(|title| head(title, &bounds)))
        .child(crate::ui::thumbed(scroller("menu-lines").child(lines)))
        .anchored("menu-anchor", Side::Bottom, Align::Start, gap)
        .on_key_preview(|s: &mut State, e: &KeyEvent, _| {
            // Enter with no line lit chooses nothing, and the next arrow shows the first.
            if let Some(open) = s.menu.as_mut().filter(|_| moves(&e.key)) {
                open.keys = true;
            }
            false
        })
        .on_key(|_: &mut State, e: &KeyEvent, tx| {
            let tab = e.key == Key::Tab;
            if tab {
                tx.resolve_popup_menu(None);
            }
            tab
        })
        // The rest of the keys is not for the window behind the menu. Escape
        // goes on to close it.
        .key_layer(|_: &mut State, e: &KeyEvent, tx| {
            tx.live_only();
            e.key != Key::Escape
        })
        // A press on a line of it can open a dialog under the pointer.
        .on_any_press(State::pointer_down)
        .modal_tx(true, |_: &mut State, tx| tx.resolve_popup_menu(None));
    let mut side = None;
    if let Some((
        index,
        PopupEntry::Submenu {
            title, menu: sub, ..
        },
    )) = open.sub.and_then(|i| Some((i, entries.get(i)?)))
    {
        let line = cx.window_layout(&format!("menu-more-{index}"));
        if let (Some(menu_at), Some([_, y, ..]), Some(place)) =
            (cx.window_layout("menu"), line, place(sub))
        {
            let [left, top, across, down] = menu_at;
            let (x, align) = match place {
                Place::Left => (left, Align::End),
                Place::Right => (left + across, Align::Start),
                Place::Over => (left.min(w - MARGIN - widest(sub).max(across)), Align::Start),
            };
            let all = place == Place::Over;
            let own = if all { BACK } else { 0. };
            let room = Bounds {
                min: NARROWEST,
                h: bounds.h - own,
                ..bounds
            };
            let tall = height(sub.entries(), &room) + own;
            // Its first line is beside the one it belongs to, or it covers the
            // menu from its top to its end.
            let (y, tall) = if all {
                (top, tall.max(down))
            } else {
                (y - PAD - 1., tall)
            };
            let y = y.min(h - MARGIN - tall).max(MARGIN);
            side = Some(el().key("menu-side").absolute(x, y).size(0., 0.));
            let list = submenu(index, title, sub, open, &bounds, all);
            let list = if all {
                list.min_w(across.min(bounds.w)).min_h(tall).max_h(tall)
            } else {
                list
            };
            menu = menu.child(
                list.anchored("menu-side", Side::Bottom, align, 0.)
                    .anchored_flip_align(false),
            );
        }
    }
    let turn = open.turn;
    let menu = menu.on_unmount(move |s: &mut State, tx| {
        // Answered already, unless something else has taken its place.
        if let Some(open) = s.menu.take_if(|open| open.turn == turn) {
            if open.request.is_open() {
                tx.resolve_popup_menu(None);
            }
        }
    });
    let anchor = el().key("menu-anchor").absolute(x, y).size(across, down);
    Some(
        // Not menu-, which begins the keys of the lines. Some have a number.
        el().key(format!("popup-{turn}"))
            .absolute(0., 0.)
            .size(0., 0.)
            .instant_changes()
            .child(anchor.a11y_hidden())
            .children(side.map(El::a11y_hidden))
            .child(menu),
    )
}

/// Whether a key goes to another line. A letter goes to the next that begins with it.
fn moves(key: &Key) -> bool {
    match key {
        Key::Text(text) => text != " ",
        Key::Up | Key::Down | Key::Left | Key::Right => true,
        Key::Home | Key::End | Key::PageUp | Key::PageDown => true,
        _ => false,
    }
}

/// Where the list of a line with more goes: beside its menu or, with room on
/// neither side, over all of it. No word of the menu is ever covered in part.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Left,
    Right,
    Over,
}
impl Place {
    fn of([left, _, across, _]: [f32; 4], need: f32, w: f32) -> Place {
        let (before, after) = (left - MARGIN, w - MARGIN - left - across);
        if after >= need {
            Place::Right
        } else if before >= need {
            Place::Left
        } else {
            Place::Over
        }
    }
}
/// How wide the longest title of a list makes it.
fn widest(menu: &PopupMenu) -> f32 {
    let titles = menu.entries().iter().map(|entry| match entry {
        PopupEntry::Item(item) => columns(item.title()),
        _ => 0.,
    });
    let longest = titles.fold(0., f32::max) + 26.;
    longest.ceil().clamp(NARROWEST, WIDEST)
}

/// The least width of a menu, and the room there is for one.
struct Bounds {
    min: f32,
    w: f32,
    h: f32,
}
impl Bounds {
    /// The most that a menu takes across.
    fn widest(&self) -> f32 {
        WIDEST.max(self.min).min(self.w)
    }
    /// The words of a line in as many rows as they take beside what else it has.
    fn rows(&self, words: &str, beside: f32) -> Vec<String> {
        broken(words, self.widest() - 2. - 2. * SIDE - 1. - beside)
    }
    /// The same for the name above the lines, which is in the small style.
    fn head(&self, title: &str) -> Vec<String> {
        let across = self.widest() - 2. - 2. * SIDE - 1.;
        broken(title, across / SMALL * COLUMN)
    }
}
/// A text in rows of this width. No menu cuts a name: Rune shows no tooltip while one
/// is open, so nothing else could tell the rest of it. A word that is longer than a
/// row goes on in the next.
fn broken(words: &str, across: f32) -> Vec<String> {
    let fits = |text: &str| columns(text) <= across;
    let mut rows = vec![String::new()];
    for word in words.split(' ') {
        let row = rows.last_mut().expect("the first");
        let longer = format!("{row} {word}");
        if row.is_empty() {
            word.clone_into(row);
        } else if fits(&longer) {
            *row = longer;
        } else {
            rows.push(word.to_owned());
        }
        while rows.last().is_some_and(|row| !fits(row)) {
            let long = rows.pop().expect("a row");
            let mut at = 0;
            for (i, c) in long.char_indices() {
                let end = i + c.len_utf8();
                if i > 0 && !fits(&long[..end]) {
                    break;
                }
                at = end;
            }
            let (row, rest) = long.split_at(at);
            rows.push(row.to_owned());
            if rest.is_empty() {
                // One character that is wider than all there is.
                break;
            }
            rows.push(rest.to_owned());
        }
    }
    rows
}
/// The words of a line as they are drawn. A plug-in and a preset have names of
/// their own.
fn shown(id: &str, title: &str) -> String {
    if id.starts_with("plugin-") || id.starts_with("preset-") {
        title.to_owned()
    } else {
        drawn(title)
    }
}
/// The keys that do the same as a line. Those of a line that is not available do
/// nothing either, and are not drawn.
fn hint(item: &PopupItem) -> Option<String> {
    // Rune gives the items of a text field a shortcut of their own kind.
    item.badge_text().map(str::to_owned).or_else(|| {
        let shortcut = item.key_equivalent_shortcut()?;
        Some(shortcut.menu_keycaps().join("+"))
    })
}
fn has_mark(item: &PopupItem) -> bool {
    item.is_checked() || item.symbol_name() == Some(SWITCH)
}
/// What stands beside the words of an item, and its gap.
fn beside(item: &PopupItem) -> f32 {
    let mark = if has_mark(item) {
        MARK + 5. * COLUMN
    } else {
        0.
    };
    let hint = hint(item).filter(|_| item.is_enabled());
    mark + hint.map_or(0., |keys| GAP + columns(&keys) / COLUMN * SMALL)
}
/// A column of the small style.
const SMALL: f32 = 6.8;
const MARK: f32 = 8.;
const GAP: f32 = 16.;
/// That of a line with more.
const ARROW: f32 = GAP + COLUMN;

/// The height of a menu in this much room. One that has to scroll ends in the
/// middle of a line, so that it is seen to go on.
fn height(entries: &[PopupEntry], bounds: &Bounds) -> f32 {
    let (mut all, mut cut) = (PAD + 1., 0.);
    for entry in entries {
        if all > bounds.h {
            // A list can have thousands of lines.
            return cut;
        }
        let rows = match entry {
            PopupEntry::Item(item) if item.id() == HEAD => {
                all += tall(&bounds.head(item.title())) + 1.;
                continue;
            }
            PopupEntry::Item(item) => bounds.rows(&shown(item.id(), item.title()), beside(item)),
            PopupEntry::Submenu { title, .. } => bounds.rows(&drawn(title), ARROW),
            _ => {
                all += 2. * PAD + 1.;
                continue;
            }
        };
        if all + ROW / 2. < bounds.h {
            cut = all + ROW / 2.;
        }
        all += tall(&rows);
    }
    all += PAD + 1.;
    if all <= bounds.h {
        all
    } else {
        cut
    }
}
/// The height of a line whose words take these rows.
fn tall(rows: &[String]) -> f32 {
    ROW + rows.len().saturating_sub(1) as f32 * LEAD
}

fn surface(key: &str, name: &str, entries: &[PopupEntry], bounds: &Bounds) -> El {
    col()
        .key(key.to_owned())
        .role("menu")
        .label(sentence(name))
        .focus_group()
        .preserve_focus_on_press(true)
        .min_w(bounds.min.min(bounds.w))
        .max_w(bounds.widest())
        .max_h(height(entries, bounds))
        .fill(BG)
        .border(1., border_color(EDGE))
        // The border is inside, and the head would cover it.
        .padding(1.)
}

fn head(title: &str, bounds: &Bounds) -> El {
    let rows = bounds.head(title);
    let tall = tall(&rows);
    let part = |text: String| {
        let text = tiny(text).color(ORANGE).text_case(TextCase::Lowercase);
        row().h(LEAD).center_y().child(text.min_w(0.).truncate())
    };
    col()
        .key(HEAD)
        .w_full()
        .shrink_by(0.)
        .fill(SURFACE)
        .a11y_hidden()
        .child(
            row()
                .w_full()
                .h(tall)
                .px(SIDE)
                .center_y()
                .child(col().min_w(0.).children(rows.into_iter().map(part))),
        )
        .child(rule())
}

fn scroller(key: &str) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .shrink()
        .min_h(0.)
        .scroll(ScrollSpec::default())
        .scroll_margin(ROW / 2.)
}

/// `over`: a list would cover these lines, and the pointer that rests on one. It
/// waits for a press then.
fn lines(entries: &[PopupEntry], open: &Open, over: bool, bounds: &Bounds) -> El {
    let picker = open.request.positioned();
    let branches = entries
        .iter()
        .any(|entry| matches!(entry, PopupEntry::Submenu { .. }))
        && !over;
    let mut all = col().key("lines").w_full().shrink_by(0.).py(PAD);
    for (index, entry) in entries.iter().enumerate() {
        let (line, opens) = match entry {
            PopupEntry::Item(item) if item.id() == HEAD => continue,
            PopupEntry::Item(item) => (choice(item, picker, open.on(), bounds), None),
            PopupEntry::Submenu { title, enabled, .. } => {
                let lit = open.sub == Some(index);
                let opens = enabled.then_some(index);
                let words = bounds.rows(&drawn(title), ARROW);
                (
                    branch(index, title, words, *enabled, lit, open.on(), over),
                    opens,
                )
            }
            _ => {
                let gap = rule().shrink_by(0.).mt(PAD).mb(PAD);
                all = all.child(gap.key(format!("menu-gap-{index}")));
                continue;
            }
        };
        all = all.child(if branches {
            line.hover_delays(REST, Duration::ZERO).on_hover_change(
                move |s: &mut State, inside, tx: &mut Tx| {
                    let menu = s.menu.as_mut().filter(|_| inside);
                    match menu.filter(|menu| menu.sub != opens && !menu.keys) {
                        Some(menu) => menu.sub = opens,
                        None => tx.live_only(),
                    }
                },
            )
        } else {
            line
        });
    }
    all
}

/// The ink of a line, below that of the head and of what it marks.
fn plain() -> Color {
    if STRONG.get() {
        INK
    } else {
        MUTED
    }
}
/// That of a line which is not available. It is lit in grey, so it is lighter then.
fn off(lit: bool) -> Color {
    if lit || STRONG.get() {
        DIM
    } else {
        OFF
    }
}
/// A text on a line, black while the line is lit.
fn words(text: El, ink: Color, enabled: bool) -> El {
    text.color(ink)
        .group_color(if enabled { Color::BLACK } else { ink })
        .text_case(TextCase::Lowercase)
        .a11y_hidden()
}

/// As in the menus of Windows, a line that is not available can be reached,
/// says so and does nothing. `rows` are its words as they are drawn.
fn line(key: String, name: &str, rows: Vec<String>, ink: Color, enabled: bool, at: On) -> El {
    let ink = if enabled { ink } else { off(key == at.key) };
    let tall = tall(&rows);
    let own = key.clone();
    let row = if key == at.key {
        row().hover_group()
    } else {
        row()
    };
    let light = if enabled { ORANGE } else { RAISED };
    let row = if at.keys {
        let own = key.clone();
        // The pointer has it back as soon as it moves.
        row.focus_fill(light)
            .no_focus_ring()
            .on_pointer_move_local(move |s: &mut State, _, tx| match &mut s.menu {
                Some(menu) if menu.keys => {
                    menu.keys = false;
                    tx.focus(own.clone(), true);
                }
                _ => tx.live_only(),
            })
    } else {
        row.focus_highlight(light)
    };
    let part = |text: String| words(mono(text), ink, enabled).min_w(0.).truncate();
    let text = if rows.len() > 1 {
        let part = |text| crate::ui::row().h(LEAD).center_y().child(part(text));
        col().min_w(0.).children(rows.into_iter().map(part))
    } else {
        part(rows.concat())
    };
    row.key(key)
        .role("menuitem")
        .label(sentence(name))
        .focusable(true)
        .aria_disabled(!enabled)
        .w_full()
        .h(tall)
        .shrink_by(0.)
        .px(SIDE)
        .center_y()
        .on_focus_change(
            move |s: &mut State, on, tx| match s.menu.as_mut().filter(|_| on) {
                Some(menu) => menu.at.clone_from(&own),
                None => tx.live_only(),
            },
        )
        .child(text)
}

fn choice(item: &PopupItem, picker: Option<&str>, at: On, bounds: &Bounds) -> El {
    let (enabled, on) = (item.is_enabled(), item.is_checked());
    let ink = if item.is_destructive() {
        DANGER
    } else {
        plain()
    };
    let key = format!("menu-{}", item.id());
    let grey = off(key == at.key);
    let rows = bounds.rows(&shown(item.id(), item.title()), beside(item));
    let mut line = line(key, item.title(), rows, ink, enabled, at);
    if picker.is_some() {
        line = line
            .role("menuitemradio")
            .checked(on)
            .focus_selected(picker == Some(item.id()));
    } else if has_mark(item) {
        line = line.role("menuitemcheckbox").checked(on);
    }
    if has_mark(item) {
        let ink = match (enabled, on) {
            (false, _) => grey,
            (true, true) => ORANGE,
            (true, false) => MUTED,
        };
        let mark = mono(if on { "[ x ]" } else { "[   ]" });
        line = line.child(words(mark, ink, enabled).shrink_by(0.).ml(MARK));
    }
    if let Some(hint) = hint(item) {
        let shown = words(tiny(hint.clone()), DIM, enabled);
        line = line.shortcut_hint(hint);
        if enabled {
            line = line.child(spacer().min_w(GAP)).child(shown.shrink_by(0.));
        }
    }
    if !enabled {
        return line;
    }
    let id = item.id().to_owned();
    line.on_press(move |_: &mut State, tx: &mut Tx| tx.resolve_popup_menu(Some(&id)))
}

/// The first line of a submenu, which is where the keys enter it.
fn first(menu: &PopupMenu) -> Option<String> {
    menu.entries().iter().find_map(|entry| match entry {
        PopupEntry::Item(item) => Some(format!("menu-{}", item.id())),
        _ => None,
    })
}

fn branch(
    index: usize,
    title: &str,
    rows: Vec<String>,
    enabled: bool,
    lit: bool,
    at: On,
    over: bool,
) -> El {
    let key = format!("menu-more-{index}");
    let ink = if enabled { MUTED } else { off(key == at.key) };
    let mut line = line(key, title, rows, plain(), enabled, at)
        .has_popup(HasPopup::Menu)
        .expanded(lit)
        .child(spacer().min_w(GAP));
    line = line.child(words(mono("▶"), ink, enabled).shrink_by(0.));
    if lit {
        line = line.fill(RAISED);
    }
    if !enabled {
        return line;
    }
    let enter = move |s: &mut State, tx: &mut Tx| {
        let Some(open) = &mut s.menu else {
            return;
        };
        open.sub = Some(index);
        let entry = open.request.menu().entries().get(index);
        if let Some(PopupEntry::Submenu { menu, .. }) = entry {
            if let Some(key) = first(menu) {
                tx.focus_when_shown(key, true);
            }
        }
    };
    line.on_key(move |s: &mut State, e: &KeyEvent, tx| {
        let right = e.key == Key::Right;
        if right {
            enter(s, tx);
        }
        right
    })
    .on_press(move |s: &mut State, tx: &mut Tx| {
        // A list that covers this line takes the keyboard from it.
        if over || tx.press_point().is_none() {
            enter(s, tx);
        } else if let Some(open) = &mut s.menu {
            open.sub = Some(index);
        }
    })
}

/// `◀ add plugin`: the way back for the pointer, from a list that covers its menu.
fn back(title: &str, parent: String, at: On) -> El {
    let (name, shown) = (format!("{title}, back"), format!("◀ {}", drawn(title)));
    // It is a single row, which `BACK` counts on.
    let rows = vec![shown];
    let press = move |s: &mut State, tx: &mut Tx| {
        if let Some(open) = &mut s.menu {
            open.sub = None;
        }
        tx.focus(parent.clone(), true);
    };
    line("menu-back".into(), &name, rows, ORANGE, true, at).on_press(press)
}

fn submenu(
    index: usize,
    title: &str,
    menu: &PopupMenu,
    open: &Open,
    bounds: &Bounds,
    over: bool,
) -> El {
    let parent = format!("menu-more-{index}");
    let bounds = Bounds {
        min: NARROWEST,
        ..*bounds
    };
    let wide = bounds.widest().to_bits();
    let version = (open.turn, index, STRONG.get(), &open.at, open.keys, wide);
    // This can list hundreds of plug-ins, and meters redraw the window.
    let lines = memo("menu-sub-list", version, || {
        steady::inside(lines(menu.entries(), open, false, &bounds))
    });
    let back = over.then(|| back(title, parent.clone(), open.on()));
    surface("menu-sub", title, menu.entries(), &bounds)
        .children(back.map(|line| col().key("menu-top").w_full().child(line).child(rule())))
        .child(crate::ui::thumbed(scroller("menu-sub-lines").child(lines)))
        .on_key(move |s: &mut State, e: &KeyEvent, tx| {
            let back = matches!(e.key, Key::Left | Key::Escape);
            if let Some(open) = s.menu.as_mut().filter(|_| back) {
                open.sub = None;
                tx.focus(parent.clone(), true);
            }
            back
        })
}
