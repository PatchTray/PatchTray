//! The keyboard shortcuts dialog.
//!
//! Each command has up to two shortcut buttons. Pressing one arms it, and
//! [`record`] turns the next key press into the new shortcut. Progress and
//! errors go through `State::notice` and `State::fail`, which also announce
//! them, and the armed row repeats an error next to the button.

use super::{
    border_color, button, control, field, label, mono, primary, Dialog, State, DANGER, INK, LINE,
    MUTED, ORANGE, SURFACE,
};
use crate::settings::{AppSettings, KEYBINDINGS_PER_COMMAND_MAX};
use crate::shortcuts::{self, Capture, Command, Group};
use rune::{col, row, El, Key, KeyEvent, Tx};

const FILTER: &str = "field-shortcuts";
const KEEP: &str = "shortcut-reset-keep";

/// Asked through `State::notice`. The confirmation shows for as long as this is
/// the current message, so anything that happens in the meantime withdraws it.
const RESET_QUESTION: &str =
    "Reset every shortcut to its default? This removes the shortcuts you chose.";

pub(super) fn panel(s: &State) -> El {
    let query = s.param_search.text.trim().to_lowercase();
    let mut shown = 0;
    let mut groups = Vec::new();
    for group in Group::ALL {
        let commands: Vec<_> = group
            .commands()
            .filter(|command| matches(&s.settings, *command, &query))
            .collect();
        if !commands.is_empty() {
            shown += commands.len();
            groups.push(section(s, group, &commands));
        }
    }
    let status = match shown {
        _ if query.is_empty() => "Choose a shortcut to change it.".to_owned(),
        0 => "No shortcuts match. Try a command name or a key.".to_owned(),
        1 => "1 command".to_owned(),
        _ => format!("{shown} commands"),
    };

    let search = field(FILTER, "Filter shortcuts", &s.param_search, |s| {
        &mut s.param_search
    });
    let modified = Command::all().any(|command| shortcuts::is_modified(&s.settings, command));
    let asking = modified && s.message == RESET_QUESTION;
    let mut tools = row()
        .key("shortcut-tools")
        .w_full()
        .gap(8.)
        .child(search.grow(1.).min_w(0.).autofocus());
    if modified && !asking {
        let reset = button("shortcut-reset-all", "Reset all", |_: &mut State| {}).h(36.);
        tools = tools.child(reset.on_press(|s: &mut State, tx: &mut Tx| {
            s.notice(RESET_QUESTION);
            tx.focus(KEEP, tx.by_keys());
        }));
    }
    let mut top = col().key("shortcut-top").w_full().gap(10.).child(tools);
    if asking {
        top = top.child(confirmation());
    }
    col()
        .w_full()
        .gap(16.)
        .child(top.child(mono(status).key("shortcut-status").role("status")))
        .children(groups)
}

fn confirmation() -> El {
    let reset = primary("shortcut-reset-confirm", "Reset all", |_: &mut State| {});
    let keep = button(KEEP, "Keep mine", |_: &mut State| {});
    row()
        .key("shortcut-reset-question")
        .w_full()
        .items_center()
        .gap(8.)
        .px(12.)
        .py(12.)
        .fill(SURFACE)
        .border(1., ORANGE)
        .child(label(RESET_QUESTION).wrap().grow(1.).min_w(0.))
        .child(reset.on_press(|s: &mut State, tx: &mut Tx| {
            shortcuts::reset_all(&mut s.settings);
            s.notice("Every shortcut is back to its default.");
            s.persist();
            tx.focus(FILTER, tx.by_keys());
        }))
        .child(keep.on_press(|s: &mut State, tx: &mut Tx| {
            s.notice("Your shortcuts were kept.");
            tx.focus(FILTER, tx.by_keys());
        }))
}

fn section(s: &State, group: Group, commands: &[Command]) -> El {
    let mut list = col()
        .w_full()
        .fill(SURFACE)
        .border(1., border_color(LINE))
        .role("list")
        .label(group.label());
    for (index, command) in commands.iter().enumerate() {
        let top = if index == 0 { 0. } else { 1. };
        list = list.child(entry(s, *command).border_sides([top, 0., 0., 0.], border_color(LINE)));
    }
    col()
        .key(format!("shortcut-group-{}", group.label()))
        .w_full()
        .gap(6.)
        .child(mono(group.label()).role("heading"))
        .child(list)
}

fn entry(s: &State, command: Command) -> El {
    let bindings = shortcuts::bindings(&s.settings, command);
    let armed = s
        .recording
        .and_then(|(recording, slot)| (recording == command).then_some(slot));

    let mut about = col()
        .grow(1.)
        .min_w(0.)
        .gap(3.)
        .child(label(command.label()).wrap().help(command.description()));
    for (binding, other) in shortcuts::shadowed(&s.settings, command) {
        let keys = shortcuts::label(&binding);
        about = about.child(mono(format!("{keys} is used by “{}”.", other.label())).wrap());
    }
    if armed.is_some() {
        about = about.child(if s.error {
            mono(s.message.clone()).color(DANGER).wrap()
        } else {
            mono("Press the new shortcut. Escape cancels.")
                .color(ORANGE)
                .wrap()
        });
    }

    // An empty slot after the last shortcut adds another one.
    let slots = (bindings.len() + 1).min(KEYBINDINGS_PER_COMMAND_MAX);
    let keys = (0..slots).map(|slot| {
        let binding = bindings.get(slot);
        let (shown, spoken) = if armed == Some(slot) {
            (
                "[ press keys ]".to_owned(),
                format!("Recording a shortcut for {}. Cancel", command.label()),
            )
        } else if let Some(binding) = binding {
            (
                shortcuts::label(binding),
                format!(
                    "Change shortcut for {}, {}",
                    command.label(),
                    shortcuts::spoken_label(binding)
                ),
            )
        } else {
            (
                if slot == 0 { "Unbound" } else { "Add" }.to_owned(),
                format!("Add a shortcut for {}", command.label()),
            )
        };
        slot_button(
            command,
            slot,
            shown,
            spoken,
            armed == Some(slot),
            binding.is_some(),
        )
    });

    let mut actions = row().w(124.).gap(6.);
    if !bindings.is_empty() {
        actions = actions.child(action(command, "Unbind", |s, command| {
            shortcuts::clear(&mut s.settings, command);
            s.notice(format!("{} has no shortcut now.", command.label()));
        }));
    }
    if shortcuts::is_modified(&s.settings, command) {
        actions = actions.child(action(command, "Reset", |s, command| {
            shortcuts::reset(&mut s.settings, command);
            s.notice(format!("{} is back to its default.", command.label()));
        }));
    }

    row()
        .key(format!("shortcut-{}", command.id()))
        .role("listitem")
        .w_full()
        .items_center()
        .gap(8.)
        .px(12.)
        .py(5.)
        .child(about)
        .child(row().w(242.).gap(6.).children(keys))
        .child(actions)
}

fn slot_key(command: Command, slot: usize) -> String {
    format!("shortcut-{}-{slot}", command.id())
}

fn slot_button(
    command: Command,
    slot: usize,
    shown: String,
    spoken: String,
    armed: bool,
    bound: bool,
) -> El {
    let ink = match (armed, bound) {
        (true, _) => ORANGE,
        (_, true) => INK,
        _ => MUTED,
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
    .w(118.)
    .px(6.)
    .child(mono(shown).color(ink).a11y_hidden());
    if !armed {
        return button;
    }
    button
        .border(1., ORANGE)
        .hover_border(ORANGE)
        .on_focus_lost(move |s: &mut State, _: &mut Tx| {
            if s.recording == Some(target) {
                cancel(s);
            }
        })
}

/// A button that edits one command's row. It may disappear along with what it
/// removes, so focus moves to the first shortcut.
fn action(command: Command, name: &'static str, edit: fn(&mut State, Command)) -> El {
    let key = format!("shortcut-{}-{}", command.id(), name.to_lowercase());
    button(key, name, |_: &mut State| {})
        .label(format!("{name} {}", command.label()))
        .px(8.)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            edit(s, command);
            s.persist();
            tx.focus(slot_key(command, 0), tx.by_keys());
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
    .any(|text| text.to_lowercase().contains(query));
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
            s.fail(reason);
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
        Err(error) => s.fail(error.to_string()),
    }
    true
}
