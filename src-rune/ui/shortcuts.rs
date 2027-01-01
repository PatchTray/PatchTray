//! The keyboard shortcuts dialog.
//!
//! Each command has up to two shortcut buttons. Pressing one arms it, and
//! [`record`] turns the next key press into the new shortcut. Progress and
//! errors go through `State::notice` and `State::fail`, which also announce
//! them. An error is shown in the armed row, next to the button.

use super::{
    border_color, button, card, control, danger, dialogs, field, flag, focus_in_view, hint, label,
    midi, mono, sans, tiny, Dialog, Off, State, DANGER, DASH, EDGE, INK, LINE, MUTED, ORANGE,
    STRONG, SURFACE,
};
use crate::settings::{AppSettings, KEYBINDINGS_PER_COMMAND_MAX};
use crate::shortcuts::{self, Capture, Command, Group};
use rune::tok::TextStyle;
use rune::{col, el, row, Color, El, Key, KeyEvent, TextCase, Tx};

const FILTER: &str = "field-shortcuts";
const KEEP: &str = "shortcut-reset-keep";

/// The name of a command. Also with a line below it, a row is hardly higher than a
/// button makes it.
const COMMAND: TextStyle = sans(12., 600.).lh(15.);
/// Beside the rows and the heads of the list.
const INSET: f32 = 14.;
/// The widths that line the rows up. Below them, the keys go under the name.
const NAME: f32 = 160.;
const KEYS: f32 = 240.;
const ACTIONS: f32 = 170.;

/// Keys that no command has: what they do, how they are shown, and how that is said.
/// They are the same everywhere and cannot be changed.
type Fixed = (&'static str, &'static [&'static str], &'static str);
const FIXED: [Fixed; 8] = [
    ("Next pane", &["F6"], "F6"),
    ("Previous pane", &["Shift+F6"], "Shift F6"),
    ("Next control", &["Tab"], "Tab"),
    ("Previous control", &["Shift+Tab"], "Shift Tab"),
    (
        "Browse a list or adjust a slider",
        &["Left", "Right", "Up", "Down"],
        "Arrows",
    ),
    ("Press a control", &["Enter", "Space"], "Enter or Space"),
    ("Open the menu of an item", &["Shift+F10"], "Shift F10"),
    ("Cancel or close", &["Escape"], "Escape"),
];
const FIXED_GROUP: &str = "Everywhere";

/// Asked through `State::notice`. The confirmation shows for as long as this is
/// the current message, so anything that happens in the meantime withdraws it.
/// Time does not: focus is on an answer, and would pass to Close.
pub(crate) const RESET_QUESTION: &str =
    "Reset every shortcut to its default? This removes the shortcuts you chose.";

pub(super) fn panel(s: &State) -> El {
    let query = s.param_search.text.trim().to_lowercase();
    let mut shown = 0;
    // The hairline of the card is drawn inside it, under what it holds.
    let mut list = card().gap(0.).padding(1.);
    for group in Group::ALL {
        let commands: Vec<_> = group
            .commands()
            .filter(|command| matches(&s.settings, *command, &query))
            .collect();
        if !commands.is_empty() {
            list = list.child(list_of(s, group, &commands, shown == 0));
            shown += commands.len();
        }
    }
    let fixed: Vec<_> = FIXED.iter().filter(|row| finds(row, &query)).collect();
    if !fixed.is_empty() {
        let count = [fixed.len(), FIXED.len()];
        let rows = fixed.iter().enumerate();
        let rows = rows.map(|(index, row)| fixed_entry(row, index > 0));
        list = list.child(section(FIXED_GROUP, count, shown == 0, rows));
        shown += fixed.len();
    }
    let status = match shown {
        0 => "No shortcuts match.".to_owned(),
        1 => "1 command".to_owned(),
        _ => format!("{shown} commands"),
    };

    let search = field(FILTER, "Filter shortcuts", &s.param_search, |s| {
        &mut s.param_search
    });
    let modified = Command::all().any(|command| shortcuts::is_modified(&s.settings, command));
    let asking = modified && s.message == RESET_QUESTION;
    let reset = button("shortcut-reset-all", "Reset all", |_: &mut State| {}).h(32.);
    let reset = reset.on_press(|s: &mut State, tx: &mut Tx| {
        s.notice(RESET_QUESTION);
        s.notice_expiry = None;
        let ring = tx.by_keys();
        focus_in_view(tx, KEEP, &[], ring);
    });
    let tools = row()
        .key("shortcut-tools")
        .w_full()
        .gap(8.)
        .child(search.grow(1.).min_w(0.).autofocus())
        // With nothing to reset, or while it asks, it only says that it is there.
        .child(reset.shrink_by(0.).off(!modified || asking));
    let mut top = col().key("shortcut-top").w_full().gap(10.).child(tools);
    if asking {
        top = top.child(confirmation());
    }
    col()
        .w_full()
        .gap(20.)
        .child(top.child(line(status, MUTED).key("shortcut-status").role("status")))
        .children((shown > 0).then_some(list))
}

/// `// a line`: what a row or the list is waiting for, in the ink of its state.
fn line(value: impl Into<String>, ink: Color) -> El {
    let words = value.into();
    let drawn = midi::drawn(&words);
    let same = drawn == words;
    let line = hint(drawn).color(ink);
    // The name of a command can be in it.
    if same {
        line
    } else {
        line.a11y_value(words)
    }
}

fn confirmation() -> El {
    // The second click of the double click that asked is no answer.
    let answer = |key: &'static str, button: El, action: fn(&mut State)| {
        button.on_press(dialogs::answer(key, move |s, tx| {
            action(s);
            let ring = tx.by_keys();
            focus_in_view(tx, FILTER, &[], ring);
        }))
    };
    let reset = danger("shortcut-reset-confirm", "Reset all", |_: &mut State| {});
    let keep = button(KEEP, "Keep mine", |_: &mut State| {});
    let answers = row()
        .w_full()
        .gap(8.)
        .flex_wrap()
        .justify_end()
        .child(answer(KEEP, keep, |s| {
            s.notice("Your shortcuts were kept.")
        }))
        .child(answer("shortcut-reset-confirm", reset, |s| {
            shortcuts::reset_all(&mut s.settings);
            s.notice("Every shortcut is back to its default.");
            s.persist();
        }));
    col()
        .key("shortcut-reset-question")
        .on_mount(State::question_opened)
        // The dialog was closed without an answer.
        .on_unmount(|s: &mut State, _: &mut Tx| {
            if s.message == RESET_QUESTION {
                s.clear_notice();
            }
        })
        .w_full()
        .gap(12.)
        .padding(12.)
        .fill(SURFACE)
        .border(1., ORANGE)
        .child(label(RESET_QUESTION).w_full().wrap())
        .child(answers)
}

fn list_of(s: &State, group: Group, commands: &[Command], first: bool) -> El {
    let count = [commands.len(), group.commands().count()];
    let rows = commands.iter().enumerate();
    let rows = rows.map(|(index, command)| entry(s, *command, index > 0));
    section(group.label(), count, first, rows)
}
/// `▸ group` in orange, with how many commands it has, and their rows.
fn section(
    name: &'static str,
    [some, all]: [usize; 2],
    first: bool,
    rows: impl IntoIterator<Item = El>,
) -> El {
    let (count, spoken) = if some == all {
        (all.to_string(), format!("{all} commands"))
    } else {
        (
            format!("{some} / {all}"),
            format!("{some} of {all} commands"),
        )
    };
    let above = if first { 0. } else { 1. };
    let head = row()
        .w_full()
        .gap(8.)
        .px(INSET)
        .py(6.)
        .center_y()
        .fill(SURFACE)
        .border_sides([above, 0., 1., 0.], border_color(LINE))
        .child(tiny("▸").color(ORANGE).a11y_hidden())
        .child(
            tiny(name)
                .role("heading")
                .level(3)
                .text_case(TextCase::Lowercase)
                .color(ORANGE)
                .grow(1.)
                .min_w(0.)
                .wrap(),
        )
        .child(tiny(count).shrink_by(0.).a11y_value(spoken));
    let list = col().w_full().role("list").label(name).children(rows);
    col()
        .key(format!("shortcut-group-{name}"))
        .w_full()
        .child(head)
        .child(list)
}
/// A row without buttons. Its keys stand where those of the others do.
fn fixed_entry((name, keys, spoken): &Fixed, ruled: bool) -> El {
    let caps = keys.iter().map(|keys| {
        row()
            .h(28.)
            .px(8.)
            .center_y()
            .shrink_by(0.)
            .border(1., border_color(LINE))
            .child(cap(keys))
            .a11y_hidden()
    });
    let words = label(*name)
        .text_case(TextCase::Lowercase)
        .font(COMMAND)
        .wrap();
    row()
        .key(format!("shortcut-fixed-{name}"))
        .role("listitem")
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(4.)
        .px(INSET)
        .py(6.)
        .border_sides(
            [if ruled { 1. } else { 0. }, 0., 0., 0.],
            border_color(LINE),
        )
        .child(col().grow(1000.).flex_basis(NAME).min_w(0.).child(words))
        .child(
            row()
                .grow(1.)
                .min_w(0.)
                .flex_basis(KEYS + 4. + ACTIONS)
                .flex_wrap()
                .gap(4.)
                .role("group")
                .label(*spoken)
                .children(caps),
        )
}
fn finds((name, keys, spoken): &Fixed, query: &str) -> bool {
    let texts = [*name, FIXED_GROUP, *spoken].into_iter();
    let mut texts = texts.chain(keys.iter().copied());
    texts.any(|text| text.to_lowercase().contains(query))
}

/// The keys of a shortcut one by one, from its text such as "Ctrl+Shift+S".
/// The last one may be a plus itself, so this does not split at every plus.
fn caps(shown: &str) -> Vec<&str> {
    let mut rest = shown;
    let mut caps = Vec::new();
    for modifier in ["Ctrl", "Shift"] {
        let after = rest.strip_prefix(modifier);
        if let Some(after) = after.and_then(|after| after.strip_prefix('+')) {
            caps.push(modifier);
            rest = after;
        }
    }
    caps.push(rest);
    caps
}

/// `ctrl+shift+s`, on the one cap that its button is.
fn cap(keys: &str) -> El {
    let text = |words: &str| mono(words).color(INK).group_color(ORANGE);
    let mut cap = row();
    for (index, key) in caps(keys).into_iter().enumerate() {
        let plus = (index > 0).then(|| text("+"));
        cap = cap
            .children(plus)
            .child(text(key).text_case(TextCase::Lowercase));
    }
    cap
}

fn row_key(command: Command) -> String {
    format!("shortcut-{}", command.id())
}

fn entry(s: &State, command: Command, ruled: bool) -> El {
    let bindings = shortcuts::bindings(&s.settings, command);
    let armed = s
        .recording
        .and_then(|(recording, slot)| (recording == command).then_some(slot));

    let modified = shortcuts::is_modified(&s.settings, command);
    let name = row()
        .w_full()
        .flex_wrap()
        .gap(8.)
        .center_y()
        .child(
            label(midi::drawn(command.label()))
                .a11y_value(command.label())
                .text_case(TextCase::Lowercase)
                .font(COMMAND)
                .wrap(),
        )
        .children(modified.then(|| flag("modified", ORANGE)));
    // The button says that it waits for keys, so arming it moves nothing. Why one was
    // refused is under the name.
    let waits = armed.map(|slot| {
        let (key, line) = if refused(s) {
            ("shortcut-refused", line(s.message.clone(), DANGER))
        } else {
            ("shortcut-awaited", el().a11y_hidden())
        };
        line.key(key).on_mount(move |_: &mut State, tx: &mut Tx| {
            // What waits for keys has focus, or it stops waiting.
            tx.focus(slot_key(command, slot), tx.focus_visible());
            tx.scroll_into_view(row_key(command));
        })
    });
    // It takes what the columns beside it leave, on a line of its own too.
    let mut about = col()
        .grow(1000.)
        .flex_basis(NAME)
        .min_w(0.)
        .child(name)
        .children(waits);
    for (binding, other) in shortcuts::shadowed(&s.settings, command) {
        let keys = shortcuts::label(&binding);
        let taken = format!("{keys} is used by “{}”.", other.label());
        about = about.child(line(taken, MUTED).pt(3.));
    }

    // An empty slot after the last shortcut adds another one.
    let slots = (bindings.len() + 1).min(KEYBINDINGS_PER_COMMAND_MAX);
    let keys = (0..slots).map(|slot| {
        let binding = bindings.get(slot);
        let (shown, spoken) = if armed == Some(slot) {
            (
                Shown::Text("[ press keys ]", ORANGE),
                format!("Press keys for {}. Cancel recording", command.label()),
            )
        } else if let Some(binding) = binding {
            (
                Shown::Keys(shortcuts::label(binding)),
                format!(
                    "Change shortcut for {}, {}",
                    command.label(),
                    shortcuts::spoken_label(binding)
                ),
            )
        } else {
            (
                Shown::Text(if slot == 0 { "[ unbound ]" } else { "[ + ]" }, MUTED),
                format!(
                    "{}Add a shortcut for {}",
                    if slot == 0 { "Unbound. " } else { "" },
                    command.label()
                ),
            )
        };
        let button = slot_button(command, slot, shown, spoken, armed == Some(slot));
        // What the command does is only for a screen reader, and once.
        if slot == 0 {
            button.description(command.description())
        } else {
            button
        }
    });

    // Both always stand here. If one came or went with what the other does, the
    // second click of a double click would press its neighbour.
    let unbind = action(command, "Unbind", |s, command| {
        shortcuts::clear(&mut s.settings, command);
        s.notice(format!("{} has no shortcut now.", command.label()));
    });
    let reset = action(command, "Reset", |s, command| {
        shortcuts::reset(&mut s.settings, command);
        s.notice(format!("{} is back to its default.", command.label()));
    });
    let actions = row()
        .grow(1.)
        .shrink_by(0.)
        .gap(4.)
        .justify_end()
        .child(unbind.off(bindings.is_empty()))
        .child(reset.off(!modified));

    let line = row()
        .key(row_key(command))
        .role("listitem")
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(4.)
        .px(INSET)
        .py(6.)
        .border_sides(
            [if ruled { 1. } else { 0. }, 0., 0., 0.],
            border_color(LINE),
        )
        .child(about)
        // Where even this is too wide, the commands go under the keys.
        .child(
            row()
                .grow(1.)
                .min_w(0.)
                .flex_basis(KEYS + 4. + ACTIONS)
                .flex_wrap()
                .gap(4.)
                .items_center()
                .child(
                    row()
                        .w(KEYS)
                        .max_w_full()
                        .shrink_by(0.)
                        .flex_wrap()
                        .gap(4.)
                        .children(keys),
                )
                .child(actions),
        );
    if armed.is_some() {
        line.fill(SURFACE)
    } else {
        line
    }
}

/// What a shortcut button shows: the keys, or a word where there are none.
enum Shown {
    Keys(String),
    Text(&'static str, Color),
}

fn slot_key(command: Command, slot: usize) -> String {
    format!("shortcut-{}-{slot}", command.id())
}

fn slot_button(command: Command, slot: usize, shown: Shown, spoken: String, armed: bool) -> El {
    let (face, fill, edge) = match shown {
        Shown::Keys(keys) => (cap(&keys), SURFACE, border_color(EDGE)),
        Shown::Text(word, ink) => (
            mono(word)
                .color(ink)
                .group_color(if armed { ORANGE } else { INK }),
            Color::TRANSPARENT,
            at_rest(),
        ),
    };
    let target = (command, slot);
    let button = control(slot_key(command, slot), spoken, move |s: &mut State| {
        if s.recording == Some(target) {
            cancel(s);
        } else {
            s.recording = Some(target);
            s.notice(format!(
                "Press the new shortcut for {}. Escape cancels.",
                command.label()
            ));
        }
    })
    .min_w(28.)
    .px(8.)
    .fill(fill)
    .border(1., edge)
    .child(face.a11y_hidden());
    if !armed {
        return button;
    }
    button
        // Dashed, like an empty slot, for as long as something is to come.
        .border(1., ORANGE)
        .border_dash(DASH[0], DASH[1])
        .hover_border(ORANGE)
        .on_focus_lost(move |s: &mut State, _: &mut Tx| {
            if s.recording == Some(target) {
                cancel(s);
            }
        })
}

/// The frame of a button in a row. The key caps and brackets already say what
/// it is, and dozens of frames would hide them.
fn at_rest() -> Color {
    if STRONG.get() {
        border_color(LINE)
    } else {
        Color::TRANSPARENT
    }
}

/// A button that edits one command's row. It is off once there is nothing left
/// for it to do, so focus moves to the first shortcut.
fn action(command: Command, name: &'static str, edit: fn(&mut State, Command)) -> El {
    let key = format!("shortcut-{}-{}", command.id(), name.to_lowercase());
    button(key, name, |_: &mut State| {})
        .label(format!("{name} {}", command.label()))
        .px(5.)
        .border(1., at_rest())
        .on_press(move |s: &mut State, tx: &mut Tx| {
            edit(s, command);
            s.persist();
            let ring = tx.by_keys();
            focus_in_view(tx, slot_key(command, 0), &[], ring);
        })
}

fn matches(settings: &AppSettings, command: Command, query: &str) -> bool {
    let named = [
        command.label(),
        command.description(),
        command.group().label(),
        command.id(),
    ]
    .iter()
    // As it is drawn, and as it is spoken.
    .any(|text| {
        text.to_lowercase().contains(query) || midi::drawn(text).to_lowercase().contains(query)
    });
    named
        || shortcuts::bindings(settings, command)
            .iter()
            .any(|binding| {
                shortcuts::label(binding).to_lowercase().contains(query)
                    || shortcuts::spoken_label(binding).contains(query)
            })
}

fn cancel(s: &mut State) {
    s.recording = None;
    s.notice("Shortcut unchanged.");
}
pub(crate) fn refuse(s: &mut State, why: &str) {
    s.fail(why);
    s.refused_keys.clone_from(&s.message);
}
/// Whether the message is about keys that cannot be used, and stands beside them. The
/// dialog shows any other one.
pub(super) fn refused(s: &State) -> bool {
    s.recording.is_some() && s.error && s.message == s.refused_keys
}

/// Handles a key press while a shortcut is being recorded. Returns whether the
/// key was used up; Tab is passed on so that it still moves focus.
pub(crate) fn record(s: &mut State, event: &KeyEvent, tx: &mut Tx) -> bool {
    let Some((command, slot)) = s.recording else {
        return false;
    };
    if s.dialog == Dialog::None {
        s.recording = None;
        return false;
    }
    // The key that armed the button may still be held down.
    if tx.key_repeat() {
        return true;
    }
    let binding = match shortcuts::capture(event, tx.physical_key()) {
        Capture::Waiting => return true,
        Capture::Cancelled => {
            cancel(s);
            return event.key != Key::Tab;
        }
        Capture::Rejected(reason) => {
            refuse(s, reason);
            return true;
        }
        Capture::Captured(binding) => binding,
    };
    match shortcuts::assign(&mut s.settings, command, slot, &binding) {
        Ok(()) => {
            s.recording = None;
            s.notice(format!(
                "{} is now {}.",
                command.label(),
                shortcuts::label(&binding)
            ));
            s.persist();
        }
        Err(error) => refuse(s, &error.to_string()),
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::midi::tests::{poll, rings};
    use rune::{App, AppSpec, Env, Mods, Runtime};

    fn driver(scene: impl Fn(&mut State) + 'static, w: f32, h: f32) -> Runtime<State> {
        let app = App::new(AppSpec {
            poll: Some(poll),
            on_key: Some(State::key_down),
            ..AppSpec::new(
                "PatchTray shortcuts tests",
                (w, h),
                State::default,
                crate::ui::view,
            )
        })
        .init(move || {
            let mut s = State::default();
            s.open(Dialog::Shortcuts);
            scene(&mut s);
            s
        })
        .on_key_capture(State::key_first);
        let mut rt = app.headless_runtime((w, h), Env::new(true, 1.));
        rt.frame(0.);
        rt
    }

    /// Presses the control as the keyboard does, which also works for one that
    /// is scrolled out of sight.
    fn press(rt: &mut Runtime<State>, key: &str) {
        for _ in 0..400 {
            if focused(rt) == key {
                stroke(rt, Key::Enter, false);
                return;
            }
            stroke(rt, Key::Tab, false);
        }
        panic!("no control '{key}'");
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

    fn keys(rt: &Runtime<State>, command: Command) -> Vec<String> {
        let bindings = shortcuts::bindings(&rt.state.settings, command);
        bindings.iter().map(shortcuts::label).collect()
    }

    /// The texts inside the element `key`, in order.
    fn texts(rt: &Runtime<State>, key: &str) -> Vec<String> {
        let all = rt.elements();
        let inside = all
            .iter()
            .filter(|e| e.path.split('/').any(|part| part == key));
        inside.filter_map(|e| e.text.clone()).collect()
    }

    #[test]
    fn a_shortcut_is_shown_key_by_key() {
        assert_eq!(caps("Ctrl+Shift+S"), ["Ctrl", "Shift", "S"]);
        assert_eq!(caps("Ctrl+="), ["Ctrl", "="]);
        assert_eq!(caps("Ctrl++"), ["Ctrl", "+"]);
        assert_eq!(caps("Shift"), ["Shift"]);
        assert_eq!(caps("Page Up"), ["Page Up"]);
        for binding in Command::all().flat_map(|c| shortcuts::bindings(&Default::default(), c)) {
            let shown = shortcuts::label(&binding);
            assert_eq!(caps(&shown).join("+"), shown);
        }
    }

    #[test]
    fn a_shortcut_is_one_cap() {
        let rt = driver(|_| {}, 1280., 1400.);
        for command in Command::all() {
            let bindings = shortcuts::bindings(&Default::default(), command);
            for (slot, binding) in bindings.iter().enumerate() {
                let shown = texts(&rt, &slot_key(command, slot)).concat();
                assert_eq!(shown, shortcuts::label(binding), "{command:?}");
            }
        }
    }

    /// What the page of the quick guide had about the keyboard.
    #[test]
    fn the_keys_that_are_the_same_everywhere_are_listed() {
        let mut rt = driver(|_| {}, 1280., 1400.);
        for (name, keys, _) in FIXED {
            let row = format!("shortcut-fixed-{name}");
            let shown = texts(&rt, &row);
            assert_eq!(shown[0], name);
            assert_eq!(shown[1..].concat(), keys.concat());
            let mut buttons = rt.elements().into_iter().filter(|e| e.focusable);
            assert!(!buttons.any(|e| e.path.contains(&row)), "{name}");
        }
        for (search, found) in [
            ("f6", &["Next pane", "Previous pane"][..]),
            ("shift+f10", &["Open the menu of an item"]),
            ("escape", &["Cancel or close"]),
            ("space", &["Press a control"]),
            ("slider", &["Browse a list or adjust a slider"]),
        ] {
            filter(&mut rt, search);
            let all = rt.elements().into_iter().filter_map(|e| e.key);
            let mut rows: Vec<_> = all.map(|key| key.to_string()).collect();
            rows.retain(|key| key.starts_with("shortcut-fixed-"));
            let wanted = found.iter().map(|name| format!("shortcut-fixed-{name}"));
            assert_eq!(rows, wanted.collect::<Vec<_>>(), "{search}");
            let issues = crate::ui::heard::audit(&rt);
            assert!(issues.is_empty(), "{search}: {issues:?}");
        }
    }

    /// They have nothing that could have focus, so the keys that scroll a page reach them.
    #[test]
    fn the_keyboard_brings_the_last_of_them_into_view() {
        for (w, h) in [(1280., 768.), (533., 400.), (355., 267.)] {
            let mut rt = driver(|_| {}, w, h);
            let last = format!("shortcut-fixed-{}", FIXED[7].0);
            let seen = |rt: &Runtime<State>| {
                let mut all = rt.elements().into_iter();
                let row = all.find(|e| e.key.as_deref() == Some(&*last)).unwrap();
                row.visible[3] > row.rect[3] - 0.6
            };
            assert!(!seen(&rt));
            // From the last button of all, where Tab would leave the page.
            let all = rt.elements().into_iter().rev();
            let mut all = all.filter(|e| e.focusable && e.path.contains("/shortcut-group-"));
            let on = all.next().and_then(|e| e.key).unwrap();
            rt.update(move |s, tx| s.steady.tab_to(tx, on, true));
            rt.frame(0.6);
            assert!(!seen(&rt), "{w}");
            stroke(&mut rt, Key::End, false);
            rt.frame(1.);
            rt.frame(1.);
            assert!(seen(&rt), "{w}");
        }
    }

    #[test]
    fn a_row_says_what_its_command_does() {
        let mut rt = driver(|_| {}, 1280., 1400.);
        for command in Command::all() {
            let shown = texts(&rt, &row_key(command));
            assert_eq!(shown[0], midi::drawn(command.label()));
            // What it does is for a screen reader only, on the first of its buttons.
            let about = midi::drawn(command.description());
            assert!(!shown.contains(&about), "{shown:?}");
        }
        for command in Command::all() {
            // It only gets the rows that are in sight.
            filter(&mut rt, command.id());
            let all = crate::ui::heard::heard(&rt);
            let told = all.iter().filter(|h| {
                h.description == command.description() || h.name == command.description()
            });
            let told: Vec<_> = told.map(|h| h.key.clone()).collect();
            assert_eq!(told, [slot_key(command, 0)], "{command:?}");
        }
        // Nor does it take that sentence to be found by it.
        filter(&mut rt, "clipboard");
        let found = [Command::Copy, Command::Cut, Command::Paste].map(Command::id);
        assert_eq!(listed(&rt), found);
        // It is drawn as "plugin" and read as "plug-in". Either finds it.
        for search in ["insert plugin", "insert plug-in"] {
            filter(&mut rt, search);
            assert_eq!(listed(&rt), [Command::Insert.id()], "{search}");
        }
        let names = crate::ui::heard::names(&rt);
        let name = Command::Insert.label();
        assert!(names.iter().any(|heard| heard == name), "{names:?}");
    }

    /// A press that hides its button, or brings up the other, would let the
    /// second click of a double click undo it or lose more.
    #[test]
    fn unbind_and_reset_keep_their_places() {
        let find = |rt: &Runtime<State>, name: &str| {
            let key = format!("shortcut-undo-{name}");
            let all = rt.elements().into_iter();
            let mut found = all.filter(|e| e.key.as_deref() == Some(key.as_str()));
            found.next().unwrap_or_else(|| panic!("no '{key}'"))
        };
        for (w, h) in [(1280., 800.), (533., 400.)] {
            let mut rt = driver(|_| {}, w, h);
            filter(&mut rt, "undo the last");
            let places = |rt: &Runtime<State>| {
                ["unbind", "reset"].map(|name| (find(rt, name).rect, find(rt, name).disabled))
            };
            let [unbind, reset] = places(&rt);
            assert!(!unbind.1 && reset.1, "{w}: {unbind:?}, {reset:?}");

            let twice = |rt: &mut Runtime<State>, [x, y, w, h]: [f32; 4]| {
                rt.frame(0.6);
                for _ in 0..2 {
                    rt.pointer_down(x + w / 2., y + h / 2.);
                    rt.pointer_up(x + w / 2., y + h / 2.);
                    rt.frame(0.016);
                    rt.frame(0.016);
                }
            };
            twice(&mut rt, unbind.0);
            assert!(keys(&rt, Command::Undo).is_empty(), "{w}");
            assert_eq!(places(&rt), [(unbind.0, true), (reset.0, false)], "{w}");
            twice(&mut rt, reset.0);
            assert_eq!(keys(&rt, Command::Undo), ["Ctrl+Z"], "{w}");
            assert_eq!(places(&rt), [unbind, reset], "{w}");
        }
    }

    #[test]
    fn reset_all_is_there_before_it_has_anything_to_reset() {
        let off = |rt: &Runtime<State>| {
            let all = rt.elements().into_iter();
            let mut found = all.filter(|e| e.key.as_deref() == Some("shortcut-reset-all"));
            let button = found.next().expect("no 'reset all'");
            (button.rect, button.disabled)
        };
        let mut rt = driver(|_| {}, 1280., 800.);
        let (at, is_off) = off(&rt);
        assert!(is_off);
        rt.update(|s, _| shortcuts::clear(&mut s.settings, Command::Save));
        rt.frame(0.016);
        assert_eq!(off(&rt), (at, false));
        press(&mut rt, "shortcut-reset-all");
        assert_eq!(off(&rt), (at, true));
    }

    #[test]
    fn a_refused_shortcut_says_why_once_and_in_sight() {
        for (w, h, scale) in [(1280., 768., 100), (533., 400., 100), (533., 400., 150)] {
            let mut rt = driver(move |s| s.settings.preferences.ui_scale = scale, w, h);
            press(&mut rt, "shortcut-save-preset-0");
            // This is what Undo has.
            stroke(&mut rt, Key::Command('z'), true);
            rt.frame(0.6);
            assert_eq!(rt.state.recording, Some((Command::Save, 0)));
            let why = rt.state.message.clone();
            assert!(rt.state.error && why.contains("Undo"), "{why}");
            let all = rt.elements();
            let told = |e: &&rune::ElementInfo| e.text.as_ref().is_some_and(|t| t.contains(&why));
            let told: Vec<_> = all.iter().filter(told).collect();
            assert_eq!(told.len(), 1, "{w} at {scale}%: {told:#?}");
            for e in [
                told[0],
                all.iter()
                    .find(|e| e.key.as_deref() == Some("shortcut-save-preset-0"))
                    .unwrap(),
            ] {
                let ([x, y, w, h], [vx, vy, vw, vh]) = (e.rect, e.visible);
                let whole = vx <= x + 1. && vy <= y + 1.;
                let whole = whole && vx + vw >= x + w - 1. && vy + vh >= y + h - 1.;
                assert!(
                    whole,
                    "{w}x{h} at {scale}%: {:?} in {:?}",
                    e.rect, e.visible
                );
            }
        }
    }

    /// Something else can fail while keys are awaited. The dialog says that, and the
    /// row says nothing about keys that nobody has pressed.
    #[test]
    fn an_error_from_elsewhere_is_no_refused_shortcut() {
        const ELSEWHERE: &str = "The audio device was removed.";
        let mut rt = driver(|_| {}, 1280., 768.);
        let at = |rt: &Runtime<State>, text: &str| {
            let mut all = rt.elements();
            all.retain(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(text)));
            assert_eq!(all.len(), 1, "{text}: {all:#?}");
            all.remove(0).path.contains("shortcut-refused")
        };
        press(&mut rt, "shortcut-save-preset-0");
        for _ in 0..2 {
            rt.update(|s, tx| s.comes(tx, |s| s.fail(ELSEWHERE)));
            rt.frame(0.6);
            assert!(!at(&rt, ELSEWHERE));
            assert_eq!(rt.state.recording, Some((Command::Save, 0)));
            assert_eq!(focused(&rt), "shortcut-save-preset-0");
            // This is what Undo has.
            stroke(&mut rt, Key::Command('z'), true);
            rt.frame(0.6);
            let why = rt.state.message.clone();
            assert!(why.contains("Undo") && at(&rt, &why), "{why}");
        }
    }

    #[test]
    fn a_shortcut_is_recorded_removed_and_reset() {
        let mut rt = driver(|_| {}, 1280., 800.);
        press(&mut rt, "shortcut-save-preset-0");
        assert_eq!(rt.state.recording, Some((Command::Save, 0)));
        stroke(&mut rt, Key::Command('j'), true);
        assert_eq!(rt.state.recording, None);
        assert_eq!(keys(&rt, Command::Save), ["Ctrl+J"]);
        press(&mut rt, "shortcut-save-preset-unbind");
        assert!(keys(&rt, Command::Save).is_empty());
        // The pressed button is gone, so focus waits on the first shortcut.
        assert_eq!(focused(&rt), "shortcut-save-preset-0");
        press(&mut rt, "shortcut-save-preset-reset");
        assert_eq!(keys(&rt, Command::Save), ["Ctrl+S"]);
        // Escape ends the recording, not the dialog.
        press(&mut rt, "shortcut-undo-0");
        stroke(&mut rt, Key::Escape, false);
        assert_eq!(rt.state.recording, None);
        assert_eq!(rt.state.dialog, Dialog::Shortcuts);
        assert_eq!(keys(&rt, Command::Undo), ["Ctrl+Z"]);
    }

    #[test]
    fn resetting_everything_asks_first_and_starts_on_the_answer_that_keeps_them() {
        let mut rt = driver(change, 1280., 800.);
        let own = keys(&rt, Command::Save);
        assert!(own.is_empty());
        press(&mut rt, "shortcut-reset-all");
        assert_eq!(focused(&rt), KEEP);
        // Another Enter keeps them.
        stroke(&mut rt, Key::Enter, false);
        assert_eq!(keys(&rt, Command::Save), own);
        assert_eq!(focused(&rt), FILTER);
        assert!(!rt.elements().iter().any(|e| e.key.as_deref() == Some(KEEP)));

        press(&mut rt, "shortcut-reset-all");
        assert_eq!(focused(&rt), KEEP);
        press(&mut rt, "shortcut-reset-confirm");
        assert_eq!(keys(&rt, Command::Save), ["Ctrl+S"]);
        assert!(!Command::all().any(|c| shortcuts::is_modified(&rt.state.settings, c)));
        assert_eq!(focused(&rt), FILTER);
    }

    /// The commands in the list, by the keys of their rows.
    fn listed(rt: &Runtime<State>) -> Vec<&'static str> {
        let all = rt.elements();
        let rows = all.iter().filter(|e| e.role == "listitem");
        let rows: Vec<_> = rows.filter_map(|e| e.key.clone()).collect();
        let ids = Command::all().map(Command::id);
        ids.filter(|id| rows.iter().any(|key| **key == format!("shortcut-{id}")))
            .collect()
    }

    fn filter(rt: &mut Runtime<State>, search: &str) {
        let search = rune::TextEdit::new(search);
        rt.update(move |s, _| s.param_search = search);
        rt.frame(0.016);
    }

    /// Anything else would lose shortcuts that nobody asked to reset.
    #[test]
    fn a_reset_of_one_command_leaves_the_others_as_they_were() {
        let mut rt = driver(
            |s| {
                shortcuts::clear(&mut s.settings, Command::Save);
                shortcuts::clear(&mut s.settings, Command::Undo);
                let own = shortcuts::bindings(&Default::default(), Command::Redo);
                let id = Command::New.id().to_owned();
                s.settings.keybindings.insert(id, own);
            },
            1280.,
            800.,
        );
        let before = rt.state.settings.keybindings.clone();
        // Few rows, so that few steps lead to the button.
        filter(&mut rt, Command::Save.id());
        press(&mut rt, "shortcut-save-preset-reset");
        assert_eq!(keys(&rt, Command::Save), ["Ctrl+S"]);
        let mut expected = before;
        expected.remove(Command::Save.id());
        assert_eq!(expected.len(), 2);
        assert_eq!(rt.state.settings.keybindings, expected);
    }

    #[test]
    fn the_second_button_adds_a_shortcut_and_keeps_the_first() {
        let mut rt = driver(|_| {}, 1280., 800.);
        filter(&mut rt, Command::Save.id());
        press(&mut rt, "shortcut-save-preset-1");
        assert_eq!(rt.state.recording, Some((Command::Save, 1)));
        stroke(&mut rt, Key::Command('j'), true);
        assert_eq!(keys(&rt, Command::Save), ["Ctrl+S", "Ctrl+J"]);
        // Both are drawn, and a third has no place.
        let second = rt.elements().into_iter().find(|e| {
            let key = e.key.as_deref();
            key == Some("shortcut-save-preset-1")
        });
        let name = second.unwrap().label.unwrap();
        assert!(name.ends_with("control j"), "{name}");
        assert!(rt.find("shortcut-save-preset-2").is_none());
    }

    #[test]
    fn the_search_leaves_only_what_matches() {
        let mut rt = driver(|_| {}, 1280., 1400.);
        let every: Vec<_> = Command::all().map(Command::id).collect();
        assert_eq!(listed(&rt), every);
        let saves: Vec<_> = Command::all()
            .filter(|command| {
                let text = format!("{} {}", command.label(), command.description());
                text.to_lowercase().contains("undo")
            })
            .map(Command::id)
            .collect();
        assert!(saves.contains(&Command::Undo.id()) && saves.len() < every.len());
        filter(&mut rt, "  UNDO ");
        assert_eq!(listed(&rt), saves);
        // By its keys, which no other command can have.
        filter(&mut rt, "ctrl+z");
        assert!(listed(&rt).contains(&Command::Undo.id()));
        assert!(!listed(&rt).contains(&Command::Save.id()));
        filter(&mut rt, "nothing like it");
        assert_eq!(listed(&rt), [""; 0]);
        let names = crate::ui::heard::names(&rt);
        let none = "No shortcuts match.";
        assert!(names.iter().any(|name| name == none), "{names:?}");
    }

    #[test]
    fn each_group_says_how_many_commands_it_has() {
        let mut rt = driver(|_| {}, 1280., 1400.);
        let shows = |rt: &Runtime<State>, group: Group, count: &str| {
            let all = rt.elements();
            let key = format!("shortcut-group-{}", group.label());
            let mut inside = all.iter().filter(|e| e.path.contains(&key));
            assert!(
                inside.any(|e| e.text.as_deref() == Some(count)),
                "{key}: no {count:?}"
            );
        };
        for group in Group::ALL {
            shows(&rt, group, &group.commands().count().to_string());
        }
        // A screen reader only gets those in sight, so ask for the first.
        let first = Group::ALL[0];
        let names = crate::ui::heard::names(&rt);
        let count = format!("{} commands", first.commands().count());
        assert!(names.contains(&count), "{names:?}");

        filter(&mut rt, "ctrl+z");
        let group = Command::Undo.group();
        let (some, all) = (listed(&rt).len(), group.commands().count());
        assert!(some < all);
        shows(&rt, group, &format!("{some} / {all}"));
        let names = crate::ui::heard::names(&rt);
        let count = format!("{some} of {all} commands");
        assert!(names.contains(&count), "{names:?}");
    }

    #[test]
    fn the_question_about_all_of_them_waits_for_an_answer() {
        let mut rt = driver(change, 1280., 800.);
        press(&mut rt, "shortcut-reset-all");
        assert_eq!(focused(&rt), KEEP);
        // Any other notice goes by itself.
        assert_eq!(rt.state.notice_expiry, None);
        stroke(&mut rt, Key::Escape, false);
        assert_eq!(rt.state.dialog, Dialog::None);
        rt.frame(0.016);
        assert!(rt.state.message.is_empty(), "{}", rt.state.message);
        // Nor does it come back with the dialog.
        rt.update(|s, _| s.open(Dialog::Shortcuts));
        rt.frame(0.016);
        assert!(rt.find(KEEP).is_none());
    }

    /// No row is wider than the list, however little room there is.
    #[test]
    fn every_button_of_a_row_is_whole_in_the_smallest_window() {
        let mut rt = driver(change, 533., 400.);
        for ((w, h), scale) in [
            ((533., 400.), 150),
            ((533., 400.), 125),
            ((533., 400.), 100),
            ((640., 480.), 150),
            ((760., 500.), 150),
            ((1280., 768.), 150),
            ((1280., 768.), 100),
        ] {
            rt.set_viewport((w, h), 1.);
            rt.update(|s, _| {
                s.settings.preferences.ui_scale = scale as _;
                // The widest that a row can get.
                s.recording = Some((Command::Redo, 1));
            });
            rt.frame(0.016);
            rt.frame(0.016);
            let all = rt.elements();
            let pane = all
                .iter()
                .find(|e| e.key.as_deref() == Some("dialog-scroll"));
            let [left, _, width, _] = pane.unwrap().rect;
            let mut unbinds = 0;
            for e in all.iter().filter(|e| e.role == "button") {
                let key = e.key.as_deref().unwrap_or_default();
                if key.starts_with("shortcut-") {
                    let [x, _, w, _] = e.rect;
                    let at = format!("{key}, {w}x{h} at {scale}%: {:?}", e.rect);
                    assert!(w >= 24. && x >= left && x + w <= left + width, "{at}");
                    unbinds += usize::from(key.ends_with("-unbind"));
                }
            }
            assert!(unbinds > 20, "{unbinds}");
        }
    }

    #[test]
    fn the_second_click_of_a_double_click_is_no_answer() {
        let click = |rt: &mut Runtime<State>, key: &str| {
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.016);
            rt.frame(0.016);
        };
        let mut rt = driver(change, 1280., 800.);
        rt.frame(0.6);
        let own = rt.state.settings.keybindings.clone();
        click(&mut rt, "shortcut-reset-all");
        for key in ["shortcut-reset-confirm", KEEP] {
            click(&mut rt, key);
            assert_eq!(rt.state.message, RESET_QUESTION, "{key}");
        }
        rt.frame(0.6);
        assert_eq!(rt.state.settings.keybindings, own);
        click(&mut rt, "shortcut-reset-confirm");
        assert!(rt.state.settings.keybindings.is_empty());
    }

    #[test]
    fn groups_and_changes_are_spoken_as_they_are_written() {
        let rt = driver(change, 1280., 800.);
        let all = rt.elements();
        for group in Group::ALL {
            let mut heads = all.iter().filter(|e| e.role == "heading");
            let name = |e: &rune::ElementInfo| e.label.clone().or(e.text.clone());
            assert!(
                heads.any(|e| name(e).as_deref() == Some(group.label())),
                "{}",
                group.label()
            );
        }
        let flag = |e: &rune::ElementInfo| e.text.as_deref() == Some("[ modified ]");
        assert!(all.iter().any(flag));
        let names = crate::ui::heard::names(&rt);
        assert!(names.iter().any(|name| name == "Modified"));
    }

    #[test]
    fn focus_rings_are_drawn_whole() {
        for (w, h) in [(1280., 800.), (533., 400.)] {
            let mut rt = driver(change, w, h);
            rings(&mut rt, &format!("{w}"), None, "dialog-Shortcuts");
        }
    }

    #[test]
    fn the_keys_go_under_the_name_in_a_narrow_window() {
        let below = |w: f32| {
            let rt = driver(|_| {}, w, 400.);
            let (_, row) = rt.find("shortcut-save-preset").unwrap();
            let (_, keys) = rt.find("shortcut-save-preset-0").unwrap();
            keys - row
        };
        assert!(below(1280.).abs() < 2.);
        assert!(below(533.) > 8., "the keys cover the name");
    }

    fn change(s: &mut State) {
        shortcuts::clear(&mut s.settings, Command::Save);
        // Only a settings file can give a key to two commands, so one is
        // written here as it would be loaded.
        let taken = shortcuts::bindings(&s.settings, Command::Redo);
        for command in [Command::Open, Command::New] {
            let id = command.id().to_owned();
            s.settings.keybindings.insert(id, taken.clone());
        }
    }

    fn fits(w: f32, h: f32, scale: u32) {
        type Setup = fn(&mut State);
        let states: [(&str, Setup); 6] = [
            ("defaults", |_| {}),
            ("changed", change),
            ("recording", |s| {
                change(s);
                s.recording = Some((Command::Redo, 1));
            }),
            ("refused", |s| {
                s.recording = Some((Command::Save, 0));
                refuse(s, "Hold Ctrl with that key.");
            }),
            ("asking", |s| {
                change(s);
                s.notice(RESET_QUESTION);
            }),
            ("no match", |s| {
                s.param_search = rune::TextEdit::new("nothing like it");
            }),
        ];
        let mut problems = Vec::new();
        for (name, scene) in states {
            let rt = driver(
                move |s| {
                    scene(s);
                    s.settings.preferences.ui_scale = scale as _;
                },
                w,
                h,
            );
            let issues = crate::ui::heard::audit(&rt);
            if !issues.is_empty() {
                problems.push(format!("{name}: {issues:?}"));
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    #[test]
    fn every_state_is_named_and_fits() {
        fits(1280., 800., 100);
    }

    #[test]
    fn every_state_fits_a_small_window() {
        fits(533., 400., 100);
    }

    #[test]
    fn every_state_fits_at_a_larger_scale() {
        fits(1280., 768., 150);
    }
}
