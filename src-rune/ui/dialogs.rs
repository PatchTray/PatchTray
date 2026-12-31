use super::*;
use crate::{devices, graph::error_message, storage::Conflict};
use rune::{Anim, Curve, Easing, FocusGroupAxis, Orientation, TextCase, Transition, TxHandler};
use std::hash::{DefaultHasher, Hash, Hasher};
mod channels;
mod device;
mod follow;
mod headphones;
mod login;
mod other_apps;
mod support;
use follow::follows;
pub(crate) use follow::Page;

/// What a dialog says or asks. A screen reader reads it with the title.
pub(super) const MESSAGE: &str = "dialog-message";
/// The bar with a dialog's title, and the space beside its text and answers.
const HEAD: f32 = 40.;
const EDGE_SPACE: f32 = 20.;
/// The space beside the words of an answer, and between two answers.
const ANSWER_SPACE: f32 = 16.;
pub(super) const ANSWER_GAP: f32 = 12.;
/// How wide the tabs are at the left, and how wide what is beside them has to
/// be. In a narrower window they are above it.
const RAIL: f32 = 224.;
const BESIDE_RAIL: f32 = 568.;
/// How wide a pane has to be for the tabs to share a line above the page. In
/// the narrowest window they take two.
const TABS_IN_LINE: f32 = 453.;
/// How wide the foot of a dialog that lists things has to be for three answers
/// side by side in all their words.
pub(super) const ROOMY: f32 = 490.;

/// One of the settings: the dialog, the key of its tab, its name, and the word
/// of that name which is enough where all of them share a line.
type Tab = (Dialog, &'static str, &'static str, &'static str);
/// The settings are one place. These are the tabs the old ones had, and the
/// updates, which were a part of its last one.
static TABS: [Tab; 8] = [
    (Dialog::Devices, "tab-devices", "Audio device", "audio"),
    (
        Dialog::Preferences,
        "tab-preferences",
        "Preferences",
        "preferences",
    ),
    (Dialog::Shortcuts, "tab-keyboard", "Keyboard", "keyboard"),
    (Dialog::Learn, "tab-midi", "MIDI control", "midi"),
    (Dialog::Quarantine, "tab-plugins", "Plug-ins", "plugins"),
    (
        Dialog::License,
        "tab-license",
        "License & Pro tiers",
        "license",
    ),
    (Dialog::Updates, "tab-updates", "Updates", "updates"),
    (Dialog::About, "tab-about", "About", "about"),
];
/// What the tabs choose from. It is named by the tab that is chosen.
const PAGE: &str = "settings-page";

/// The tab of the dialog on screen, if it is one of the settings and shows as
/// one. A question about them stands alone, as every question does.
fn tab(s: &State) -> Option<&'static Tab> {
    if deactivating(s) || s.dialog == Dialog::Learn && s.midi.confirm.is_some() || first_run(s) {
        return None;
    }
    let of = match s.dialog {
        Dialog::Notices => Dialog::About,
        dialog => dialog,
    };
    TABS.iter().find(|tab| tab.0 == of)
}
/// Whether the tabs scroll with the page in a window of this size: beside it or above it
/// they would leave no room for it.
pub(super) fn tabs_scroll(w: f32, h: f32) -> bool {
    let around = if h < 480. { 8. } else { 34. };
    w - 34. < RAIL + 3. + BESIDE_RAIL && h - around < 300.
}
/// Whether the settings are open, with their tabs.
pub(super) fn is_settings(s: &State) -> bool {
    tab(s).is_some()
}
/// Whether the devices are chosen for the first time, before there is anything
/// else to set.
pub(super) fn first_run(s: &State) -> bool {
    s.dialog == Dialog::Devices && !s.steady.by_tab && device::first_run(s)
}
/// Whether the license dialog asks if it should give up this device.
fn deactivating(s: &State) -> bool {
    s.dialog == Dialog::License && s.account.confirming && s.license.is_pro && !s.recovering
}
fn choose_tab(s: &mut State, (to, key, ..): &Tab, tx: &mut Tx) {
    if s.dialog != *to {
        if s.dialog == Dialog::Devices {
            // What was only chosen there is forgotten, as when it is closed.
            s.cancel_dialog();
        }
        if *to == Dialog::Quarantine {
            s.refresh_blocked();
        }
        s.open(*to);
        s.steady.by_tab = true;
    }
    // What the tab shows has a place of its own where focus would start.
    focus_in_view(tx, *key, &["settings-tabs"], tx.by_keys());
}
/// The tabs, under each other at the left or in as many lines as they need. Focus
/// can `start` on the chosen one.
fn tabs(s: &State, chosen: &'static Tab, beside: bool, start: bool) -> El {
    let opens = !s.page.is(s.dialog);
    let all = TABS.iter().map(|tab| {
        let (_, key, name, short) = tab;
        let active = tab.0 == chosen.0;
        let plan = (tab.0 == Dialog::License).then_some(s.license.is_pro);
        let name = match plan {
            Some(pro) => format!("{name}, {}", if pro { "Pro" } else { "Free" }),
            None => (*name).to_owned(),
        };
        // The sign has its room in every tab, so that none of them moves.
        let sign = el().w(COLUMN).shrink_by(0.).child(
            mono("›")
                .color(if active { ORANGE } else { Color::TRANSPARENT })
                .group_color(if active { ORANGE } else { DIM }),
        );
        let words = label(spelled(if beside { tab.2 } else { short }).0)
            .font(TAB)
            .text_case(TextCase::Lowercase)
            .color(if active { ORANGE } else { MUTED })
            .group_color(if active { ORANGE } else { INK });
        let face = row()
            .a11y_hidden()
            .center_y()
            .gap(if beside { 8. } else { 4. })
            .child(sign)
            .child(words);
        let face = match plan.filter(|_| beside) {
            Some(pro) => face.child(spacer()).child(badge(pro)),
            None => face,
        };
        let control = ring_inside(control(*key, name, |_| {}))
            // They go into the page and out of it with the height of the window, and
            // focus goes along.
            .focus_return(*key)
            .role("tab")
            .checked(active)
            .controls(PAGE)
            .border(1., Color::TRANSPARENT)
            .hover_border(Color::TRANSPARENT)
            .fill(if active { SURFACE } else { BG })
            .on_press(move |s: &mut State, tx: &mut Tx| choose_tab(s, tab, tx));
        let control = if active && start {
            control.autofocus()
        } else {
            control
        };
        if beside {
            control.w_full().h(32.).px(12.).child(face.w_full())
        } else {
            control.shrink_by(0.).h(28.).pl(1.).pr(2.).child(face)
        }
    });
    let list = if beside {
        thumbed(
            col()
                .w(RAIL)
                .h_full()
                .padding(8.)
                .gap(2.)
                .scroll(ScrollSpec::default()),
        )
        .focus_group_axis(FocusGroupAxis::Vertical)
        .orientation(Orientation::Vertical)
    } else {
        // The first word begins where the head above and the page below do. Its
        // sign and the edge of its tab are before that.
        row()
            .w_full()
            .pl(EDGE_SPACE - 1. - COLUMN - 4.)
            .flex_wrap()
            .orientation(Orientation::Horizontal)
    };
    list.key("settings-tabs")
        .role("tablist")
        .label("Settings")
        .focus_group()
        .focus_group_active(chosen.1)
        // Another of the settings can open while one of them has focus, which goes
        // to the chosen one then, as when that is pressed.
        .on_mount(move |_: &mut State, tx: &mut Tx| {
            let on = tx.focused_path().unwrap_or_default();
            if opens && on.contains("/settings-tabs/") && !on.ends_with(chosen.1) {
                focus_in_view(tx, chosen.1, &["settings-tabs"], tx.focus_visible());
            }
        })
        .shrink_by(0.)
        .fill(BG)
        .children(all)
}

/// The name of a tab: a label of the rail, as the old settings had them.
const TAB: TextStyle = sans(12., 500.);
/// `free` or `pro` in a frame of its own, as the old settings had it. What it is
/// about has the word in its name.
pub(super) fn badge(pro: bool) -> El {
    let (word, ink, edge) = if pro {
        ("pro", ORANGE, ORANGE.alpha(0.5))
    } else {
        ("free", DIM, LINE)
    };
    row()
        .shrink_by(0.)
        .px(6.)
        .py(1.)
        .border(1., border_color(edge))
        .a11y_hidden()
        .child(tiny(word).color(ink))
}
/// What is drawn for `plug-in` and `dB`, which is `plugin` and `db` as in the old
/// application, and where a screen reader gets the words as they are written.
fn spelled(words: &str) -> (String, Vec<(std::ops::Range<usize>, &'static str)>) {
    let (mut drawn, mut said) = (String::new(), Vec::new());
    let mut rest = words;
    loop {
        let all = [("lug-in", "lugin"), ("dB", "db")].into_iter();
        let next = all.filter_map(|(long, short)| Some((rest.find(long)?, long, short)));
        let Some((at, long, short)) = next.min_by_key(|(at, ..)| *at) else {
            drawn += rest;
            return (drawn, said);
        };
        drawn += &rest[..at];
        said.push((drawn.len()..drawn.len() + short.len(), long));
        drawn += short;
        rest = &rest[at + long.len()..];
    }
}
/// Sentences that name plug-ins or levels: see `spelled`.
pub(super) fn prose(words: &str) -> El {
    let (drawn, said) = spelled(words);
    let said = said.into_iter();
    said.fold(para(drawn), |text, (at, words)| {
        text.a11y_replace(at, words)
    })
}

/// A control that keeps focus while it cannot be used, and looks as one that is
/// off: what it says is only its own name. A `pending` row that says why it waits
/// has to be easier to read.
fn held(control: El, waits: bool) -> El {
    if waits {
        control.pending(true).opacity(0.54)
    } else {
        control
    }
}

/// How wide a question is: as the old ones were, or as its answers need to be
/// side by side, or its title in one line.
fn question_width(title: &str, answers: &[&str]) -> f32 {
    let room = |answer: &&str| {
        // The brackets and their spaces, and the hairlines.
        COLUMN * (answer.chars().count() + 4) as f32 + 2. * ANSWER_SPACE + 2.
    };
    let all: f32 = answers.iter().map(room).sum();
    let gaps = ANSWER_GAP * answers.len().saturating_sub(1) as f32;
    // All that `head` has beside the title: its words and signs, and their space.
    let head = COLUMN * (title.chars().count() + 18) as f32 + EDGE_SPACE + 60.;
    (all + gaps + 2. * EDGE_SPACE + 2.)
        .max(head)
        .ceil()
        .max(380.)
}

pub(super) fn overlay(s: &State, w: f32, h: f32) -> El {
    // A question is as high as its text, up to this.
    const ASKS: f32 = 420.;
    let ask = |title, answers: &[&str]| (title, question_width(title, answers), ASKS);
    let (title, width, height) = match s.dialog {
        Dialog::None => return el(),
        // Two lists and a button: less than the settings, which show all the rest.
        Dialog::Devices if first_run(s) => (device::SETUP, 704., 500.),
        Dialog::Devices => ("Audio devices", 704., 632.),
        Dialog::OtherApps => (other_apps::TITLE, 580., 416.),
        Dialog::MatchChannels => ("Match channels", 624., 606.),
        // One size, so that its answers stay in place when the copy starts or ends.
        Dialog::Headphones => ("Extra output", 580., 640.),
        Dialog::Preferences => ("Preferences", 624., 664.),
        Dialog::Save => ask("Save preset", &["cancel", "save"]),
        Dialog::Rename => {
            if s.renaming_node {
                ask("Rename node", &["cancel", "rename"])
            } else {
                ask("Rename preset", &["cancel", "rename"])
            }
        }
        Dialog::Block => ask("Block plug-in?", &["cancel", "block"]),
        Dialog::Delete => ask("Delete preset?", &["cancel", "delete"]),
        Dialog::Overwrite if s.files.held_save.is_some() => {
            ask("Replace the version on disk?", &["cancel", "replace"])
        }
        Dialog::Overwrite => ask("Replace existing preset?", &["cancel", "replace"]),
        Dialog::PartialSave => ask(
            "Save without live settings?",
            &["cancel", "save last known settings"],
        ),
        Dialog::PartialEdit => ask(
            "Continue without live settings?",
            &["cancel", "continue anyway"],
        ),
        Dialog::OpenOffline => ask(
            "Open the preset offline?",
            &["cancel", "stop and open offline"],
        ),
        Dialog::Discard => ask(
            "Discard unsaved changes?",
            &["cancel", "discard", "save first"],
        ),
        Dialog::Quit => ask(
            "Quit PatchTray?",
            &["cancel", "keep in tray", "quit", "save and quit"],
        ),
        Dialog::License if deactivating(s) => {
            ask("Deactivate this device?", &["keep pro", "deactivating…"])
        }
        Dialog::License => ("License", 604., 648.),
        Dialog::Quarantine => ("Plug-ins", 620., 488.),
        Dialog::Shortcuts => ("Keyboard shortcuts", 664., 690.),
        Dialog::Pages => ("Parameter pages", 646., 690.),
        Dialog::Updates => ("Updates", 600., 520.),
        Dialog::About => ("About & diagnostics", 624., 640.),
        Dialog::Notices => ("Third-party notices", 760., 684.),
        Dialog::Learn => match &s.midi.confirm {
            Some(change) => {
                let (title, answer) = midi::asks(change);
                ask(title, &["cancel", answer])
            }
            None => ("MIDI controls", 614., 622.),
        },
        Dialog::Start => ask("Start monitoring?", &["cancel", "start at low gain"]),
    };
    // All of the settings have one size, so that no tab ever moves. Where the
    // tabs, or the note of the extra output, take a line of a low window, the
    // pane has less room around it. In the least window every pane has.
    let tab = tab(s);
    let low = if tab.is_some() || s.dialog == Dialog::Headphones {
        480.
    } else {
        300.
    };
    let tight = h < low;
    let (width, height) = if tab.is_some() {
        (1088., 690.)
    } else {
        (width, height)
    };
    let around = if tight { 8. } else { 34. };
    let (width, height) = ((w - 34.).min(width), (h - around).min(height));
    let beside = width >= RAIL + 3. + BESIDE_RAIL;
    let inner = width
        - 2.
        - if tab.is_some() && beside {
            RAIL + 1.
        } else {
            0.
        };
    // The tabs scroll with the text where they would leave no room for it.
    let within = tab.is_some() && tabs_scroll(w, h);
    let lines = match tab {
        Some(_) if !beside && !within => tab_lines(inner),
        _ => 0.,
    };
    // The first run has a strip above its answers where the window is not too low.
    let setup = first_run(s);
    let strip = if setup {
        device::strip_room(height - 3. - HEAD - FOOT)
    } else {
        0.
    };
    // For the text above answers in one line, while nothing has gone wrong.
    let room = height - 3. - HEAD - lines - FOOT - strip;
    // Where its lists are not in sight together, it has what is chosen in them as well.
    let chosen = device::has_chosen(s, inner, room).then(|| device::Chosen::new(strip == 0.));
    // Its page has as much less space above the lists, so they have that room.
    let (taken, given) = chosen.map_or((0., 0.), |chosen| (chosen.taken, chosen.given));
    let room = room - taken + given;
    let again = (s.dialog == Dialog::Devices).then(|| device::look_again(s, inner, room));
    let again = again.flatten();
    let body = match s.dialog {
        Dialog::Devices => device::panel(s, inner, room, within),
        Dialog::OtherApps => other_apps::panel(s, inner),
        Dialog::MatchChannels => channels::panel(s, room),
        Dialog::Headphones => headphones::panel(s, room - headphones::NOTE, inner),
        Dialog::Preferences => preferences(s, guide::leads_to(s, w).is_some()),
        Dialog::License => account::panel(s),
        Dialog::Quarantine => plugins(s),
        Dialog::Shortcuts => col()
            .w_full()
            .gap(16.)
            .child(lead("Keyboard shortcuts"))
            .child(shortcuts::panel(s)),
        Dialog::Pages => pages::panel(s, inner, height),
        Dialog::Updates => updates::panel(s),
        Dialog::About => support::about(s),
        Dialog::Notices => follows(support::notices(s), "credits-page", [w, h]),
        Dialog::Learn => midi::learn(s),
        _ => simple(s),
    };
    let actions = match s.dialog {
        Dialog::Devices => Some(device::actions(s, inner)),
        Dialog::OtherApps => Some(other_apps::actions(s, inner)),
        Dialog::MatchChannels => Some(channels::actions(s, inner)),
        Dialog::Headphones => Some(headphones::actions(s, inner)),
        Dialog::Pages => Some(pages::actions(s, inner)),
        Dialog::Learn => Some(midi::actions(s, inner)),
        Dialog::License => account::actions(s, inner),
        _ => simple_actions(s, inner),
    };
    let asks = deactivating(s)
        || matches!(
            s.dialog,
            Dialog::Start
                | Dialog::Block
                | Dialog::Delete
                | Dialog::Overwrite
                | Dialog::PartialSave
                | Dialog::PartialEdit
                | Dialog::OpenOffline
                | Dialog::Discard
                | Dialog::Quit
        );
    let small = asks
        || matches!(s.dialog, Dialog::Save | Dialog::Rename)
        || s.dialog == Dialog::Learn && s.midi.confirm.is_some();
    // Every dialog marks where focus starts with `autofocus`, and the first
    // mark that can take focus wins. Without one, it would start on Close.
    let mut area = col()
        .key("dialog-scroll")
        .w_full()
        .min_h(0.)
        .scroll(ScrollSpec::default())
        .padding(EDGE_SPACE)
        .pt(EDGE_SPACE - given)
        // Room for the focus ring of a control that Tab scrolls to.
        .scroll_margin(4.);
    let below = if setup {
        device::space_below(s)
    } else {
        EDGE_SPACE
    };
    area = area.pb(below);
    // Also tells `steady` how the page is scrolled, and how high it is.
    area = follows(area, "dialog-scroll", [w, h]);
    // A question is as high as its text, and the others take the height there is.
    area = if small {
        area.shrink_by(1.)
    } else {
        area.grow(1.)
    };
    if small && actions.is_some() {
        // No line is between them, and the answers have some space above.
        area = area.pb(6.);
    }
    // What these list comes and goes with every press. The rest of it stays
    // where it is, also when it is scrolled to its end. A message that takes
    // the place of all that they list needs no such room.
    let lists = match s.dialog {
        Dialog::Devices => {
            Some(s.ready && !s.picker.scanning && !s.picker.catalog.descriptors.is_empty())
        }
        Dialog::Headphones => Some(!s.headphones.stop_unconfirmed),
        Dialog::MatchChannels => Some(true),
        _ => None,
    };
    // Devices and License show an error beside what it is about, and so does
    // a MIDI control that is being learned, and a shortcut that is recorded.
    let shown = match s.dialog {
        Dialog::Devices | Dialog::OtherApps | Dialog::License => true,
        Dialog::Learn => s.midi.learn.error() == Some(&s.message),
        Dialog::Shortcuts => shortcuts::refused(s),
        _ => false,
    };
    // The strip above the answers keeps its room.
    let most = match s.dialog {
        Dialog::Headphones => height - headphones::NOTE,
        _ => height - strip - taken,
    };
    let failed = match s.dialog {
        Dialog::Devices | Dialog::OtherApps => device::trouble(s, inner, most),
        Dialog::Headphones => headphones::trouble(s, inner, most),
        _ => None,
    };
    let error = failed
        .or_else(|| (s.error && !shown).then(|| problem((&s.message, DANGER), None, inner, most)));
    let covered = error.is_some();
    let body = if let Some(listed) = lists {
        area = area.on_scroll_offset(s.steady.follow(s.dialog, height));
        let held = if listed {
            s.steady.reach(s.dialog, height, covered)
        } else {
            0.
        };
        let space = EDGE_SPACE - given + below;
        col()
            .w_full()
            .shrink_by(0.)
            .min_h(held - space)
            .child(body.on_layout_any(s.steady.fit(s.dialog, height, space)))
    } else {
        body
    };
    // These are for reading: start on the text, where the arrow keys scroll it.
    let reading = match s.dialog {
        Dialog::About => Some("Version and diagnostics"),
        Dialog::Quarantine => Some("Folders and blocked files"),
        Dialog::OtherApps => Some("Steps"),
        _ => None,
    };
    if let Some(name) = reading {
        area = ring_inside(area.label(name).focusable(true).autofocus());
    }
    let question = question(s, asks);
    let guarded = question.is_some() || s.dialog == Dialog::Learn;
    let head = if setup {
        device::setup_head(s, width, strip == 0.)
    } else {
        // `rescan` has the room of its longer name, so that nothing comes or goes
        // beside it with a scan.
        let beside = if s.dialog == Dialog::Devices {
            COLUMN * 13. + 28.
        } else {
            0.
        };
        let title = if tab.is_some() { "Settings" } else { title };
        head(title, width - beside)
    };
    // Where the page has no sentence about itself, a screen reader has one.
    let about = match s.dialog {
        Dialog::Devices => {
            let backend = s.picker.backend;
            // The first run shows the warning only with the audio systems.
            let hidden = setup && !s.details_shown();
            let warning = device::warning(backend).filter(|_| hidden);
            let about = device::about(backend);
            Some(warning.map_or(about.into(), |warning| format!("{about} {warning}")))
        }
        Dialog::Quarantine => Some(BLOCKED.into()),
        Dialog::OtherApps => Some(other_apps::ABOUT.into()),
        Dialog::Headphones => Some(headphones::ABOUT.into()),
        _ => None,
    };
    let pane = col()
        .key(format!("dialog-{:?}", s.dialog))
        .role(if asks { "alertdialog" } else { "dialog" })
        .label(title);
    let mut pane = match about {
        Some(about) => pane.description(about),
        None => pane.described_by(MESSAGE),
    }
    .on_mount(State::dialog_opened)
    .on_any_press(State::pointer_down)
    .modal_tx(true, move |s: &mut State, tx| {
        if !guarded || s.dismisses(tx) {
            s.cancel_dialog();
        }
    })
    .w(width)
    .fill(SURFACE)
    // The border is drawn inside the pane, under what the pane holds.
    .border(1., border_color(EDGE))
    .padding(1.)
    .child(
        head.children((s.dialog == Dialog::Devices).then(|| {
            let rescan = button(
                device::HEAD_RESCAN,
                // Beside the sign for the details there is no room for the longer one, and
                // the page says it as well.
                if s.picker.scanning && !(setup && strip == 0.) {
                    "scanning…"
                } else {
                    "rescan"
                },
                State::rescan,
            )
            .pending(s.picker.scanning || s.picker.probing || s.busy());
            if again == Some(device::HEAD_RESCAN) {
                rescan.autofocus()
            } else {
                rescan
            }
        }))
        .child(dismiss(guarded)),
    )
    .children(question.map(|words| {
        // Other words are another question, which nobody has read yet.
        el().key(format!("question-{words:x}"))
            .a11y_hidden()
            .on_mount(State::question_opened)
    }))
    .child(first_focus())
    .children(s.came_from_steps().then(|| last_focus(w)))
    .child(rule());
    // A question is as high as its text. The others keep their size while
    // what they list comes and goes.
    pane = if small {
        pane.max_h(height)
    } else {
        pane.h(height)
    };
    let above = tab.filter(|_| !beside).map(|tab| {
        // Where they scroll with the page, focus starts on them, or they
        // would be out of sight above what has it. Every step of the MIDI
        // controls has a start of its own that is in sight, and the page goes
        // down to the field of a recovery, to what led away from the devices, and
        // to what the quick guide leads to.
        let start = within
            && s.dialog != Dialog::Learn
            && !(s.dialog == Dialog::License && s.recovering)
            && !(s.dialog == Dialog::Devices && device::starts_on_apps(s))
            && guide::leads_to(s, w).is_none();
        [tabs(s, tab, false, start), rule().shrink_by(0.)]
    });
    let (above, within) = if within && s.dialog != Dialog::Notices {
        (None, above)
    } else {
        (above, None)
    };
    let text = if s.dialog == Dialog::Notices {
        body
    } else if tab.is_some() {
        // It has the same names above it wherever the tabs are, or all that it
        // holds would be new with another size of the window, and focus lost.
        let text = col().key("dialog-text").w_full().shrink_by(0.).child(body);
        // Drawn last, or the ground of the tabs would be over the thumb.
        thumbed(match within {
            Some(tabs) => area
                .padding(0.)
                .children(tabs)
                .child(text.padding(EDGE_SPACE)),
            None => area.child(text),
        })
    } else {
        thumbed(area.child(body))
    };
    let text = if lists.is_some() {
        vec![col()
            .w_full()
            .grow(1.)
            .min_h(0.)
            .child(text)
            // What is cut off above it is no part of it.
            .children(error.map(|error| {
                let error = col().w_full().shrink_by(0.).child(rule()).child(error);
                error.on_layout_any(s.steady.covers(s.dialog, height))
            }))
            .on_layout_any(s.steady.measure(s.dialog, height))]
    } else {
        [Some(text), error].into_iter().flatten().collect()
    };
    let close = chosen.is_some_and(|chosen| chosen.close);
    let line = (!small && !close).then(rule);
    let strip = if s.dialog == Dialog::Headphones {
        vec![rule(), headphones::strip(s, inner)]
    } else if strip > 0. {
        vec![device::strip(s, (inner, room), covered)]
    } else {
        Vec::new()
    };
    let chosen = chosen.map(|chosen| device::chosen(s, chosen.close));
    let line = chosen.into_iter().chain(strip).chain(line);
    let actions = actions.map(|actions| {
        if close {
            actions.pt(0.).pb(8.)
        } else {
            actions
        }
    });
    let foot = actions.map(|actions| line.chain([actions]));
    let page = text.into_iter().chain(foot.into_iter().flatten());
    pane = match tab {
        None => pane.children(page),
        Some(tab) => {
            let page = col()
                .key(PAGE)
                .role("tabpanel")
                .labelled_by(tab.1)
                .grow(1.)
                .min_w(0.)
                .min_h(0.)
                .children(page);
            // One place for the tabs and the page, or crossing the width between
            // the two layouts would make another page of it.
            let both = if beside {
                row()
                    .child(follows(tabs(s, tab, true, false), "settings-tabs", [w, h]))
                    .child(el().w(1.).h_full().fill(border_color(LINE)).a11y_hidden())
                    .child(page.h_full())
            } else {
                col()
                    .children(above.into_iter().flatten())
                    .child(page.w_full())
            };
            // Not "settings": that is the button in the header, behind the dialog.
            pane.child(both.key("settings-frame").w_full().grow(1.).min_h(0.))
        }
    };
    backdrop(w, h)
        .key("backdrop")
        // The window lands all it gains at once. The pane alone may move.
        .animated_changes()
        .transition(Transition::none())
        .child(coming_up(pane, s.steady.by_tab))
        .children(shield(s, w, h))
}
/// The pane comes up as the old one did, from 4 below its place and a little
/// smaller. It can be read from its first frame on, which the shield counts from,
/// so it does not fade. What it holds is in its place in it, and it goes at once.
/// A tab only changes the page, so with that nothing moves.
fn coming_up(pane: El, by_tab: bool) -> El {
    let pane = pane.instant_changes();
    if by_tab {
        return pane.transition(Transition::none());
    }
    // `Transition::scale` would fade it in as well.
    let mut enter = Transition::offset(0., 4.);
    enter.insertion.scale = 0.98;
    pane.transition(Transition::asymmetric(enter, Transition::none()))
        .transition_motion(Curve::tween(0.15, Easing::ENTER), Anim::INSTANT)
}
/// Brings what focus starts on into view when a dialog comes up. `autofocus` by
/// itself scrolls nothing, and Enter would press what nobody has seen.
fn first_focus() -> El {
    el().key("first-focus")
        .absolute(0., 0.)
        .size(0., 0.)
        .a11y_hidden()
        .on_mount(|_: &mut State, tx: &mut Tx| {
            let on = tx.focused().map(|on| on.to_string());
            if let Some(on) = on.filter(|on| on != "dialog-scroll") {
                // Rune only scrolls the nearest list, and this one is in a page.
                if on.starts_with("channel-0-") {
                    tx.scroll_into_view("channels-0");
                }
                tx.scroll_into_view(on);
            }
        })
}
/// Where focus goes from the extra output that the steps for other apps have opened: to
/// what opens it in a window of this width, as if somebody had come from there.
fn last_focus(w: f32) -> El {
    let to = if chrome::has_copy(w) {
        "headphones"
    } else {
        "settings"
    };
    el().key("last-focus")
        .absolute(0., 0.)
        .size(0., 0.)
        .a11y_hidden()
        .on_unmount(move |s: &mut State, tx: &mut Tx| {
            // Another dialog can take its place.
            if s.dialog == Dialog::None {
                tx.focus(to, tx.focus_visible());
            }
        })
}
/// How much of a pane the tabs above the page take, with the line below them.
fn tab_lines(width: f32) -> f32 {
    28. * if width < TABS_IN_LINE { 2. } else { 1. } + 1.
}
/// What went wrong with what a dialog lists. It is where every dialog says it,
/// so it is in sight wherever the list is scrolled to, and nothing moves when it
/// comes or goes. The `word` for it is beside it, and so is a way on, if any.
fn trouble(
    key: &str,
    (word, ink): (&str, Color),
    (message, role): (&str, Option<&'static str>),
    (width, height): (f32, f32),
    way_on: Option<El>,
) -> El {
    // The light, the brackets and the space before them.
    let lamp_room = EDGE_SPACE + 15. + COLUMN * (word.chars().count() + 4) as f32;
    let named = width >= 440.;
    let beside = if named { lamp_room } else { 0. } + if way_on.is_some() { 110. } else { 0. };
    row()
        .key(key.to_owned())
        .w_full()
        .shrink_by(0.)
        .center_y()
        .children(named.then(|| lamp(word, ink).ml(EDGE_SPACE)))
        .child(col().grow(1.).min_w(0.).child(problem(
            (message, ink),
            role,
            width - beside,
            height,
        )))
        .children(way_on.map(|button| button.shrink_by(0.).mr(EDGE_SPACE)))
}
/// What went wrong, between the text and the answers. A long one takes some of
/// the room of the text, and scrolls if it needs more than that. In a pane of this
/// height it never reaches what is below it.
fn problem(
    (message, ink): (&str, Color),
    role: Option<&'static str>,
    width: f32,
    height: f32,
) -> El {
    let left = height - HEAD - FOOT - 2. * EDGE_SPACE - 4.;
    let room = (height * 0.3).clamp(74., 160.).min(left.max(36.));
    // Whether it needs more. An average character of the text is 6 wide.
    let line = ((width - 2. * EDGE_SPACE) / 6.).max(1.);
    let long = (message.chars().count() as f32 / line).ceil() * 19. + 16. > room;
    let text = as_sentence(message)
        .key("dialog-error-text")
        .color(ink)
        .font(PROSE)
        .w_full()
        .wrap_anywhere();
    let area = col()
        .key("dialog-error")
        .w_full()
        .shrink_by(0.)
        .max_h(room)
        .px(EDGE_SPACE)
        .py(8.)
        .scroll(ScrollSpec::default())
        .scroll_margin(4.)
        .child(match role {
            Some(role) => text.role(role),
            None => text,
        });
    let area = thumbed(gives_way(area));
    if long {
        // The arrow keys scroll it from there.
        ring_inside(area.label("What went wrong").focusable(true))
    } else {
        area
    }
}
/// A message takes its room from the page above it, when it comes and when it gets
/// longer. If that covers what the keyboard is on, the page goes on until all of it is
/// in sight again, and no further.
///
/// It only does so for the keyboard, while the ring shows and no hand is at work: a
/// pointer has the wheel, and nothing moves under it or against it. And only for what
/// was in sight as a whole until then: from anything else somebody has scrolled away.
/// No press in the page counts until that can have been read.
fn gives_way(message: El) -> El {
    message.on_layout_tx(|s: &mut State, [.., height], tx| {
        tx.live_only();
        if !tx.focus_visible() || s.steady.hand_at_work() {
            return;
        }
        let path = tx.focused_path().unwrap_or_default();
        let mut pages = steady::PAGES.into_iter();
        let Some(page) = pages.find(|page| path.contains(&format!("/{page}/"))) else {
            return;
        };
        // An element is found by the names above it. A part without one, as `#2`, is none.
        let named = |part: &&str| !part.starts_with('#') || part.starts_with("#!");
        let on = path.split('/').filter(named).collect::<Vec<_>>().join("/");
        // What is read below comes a frame later.
        let was = s.steady.page_was();
        let known = std::rc::Rc::new(std::cell::Cell::new([0.; 3]));
        let pane = known.clone();
        tx.read_layout(page, move |_: &mut State, at, tx| {
            tx.live_only();
            pane.set(at.map_or([0.; 3], |[_, y, _, h]| [y, h, 0.]));
        });
        let pane = known.clone();
        tx.read_scroll_offset(page, move |_: &mut State, at, tx| {
            tx.live_only();
            let [y, h, _] = pane.get();
            pane.set([y, h, at.map_or(0., |at| at.offset[1])]);
        });
        tx.read_layout(on, move |s: &mut State, on, tx| {
            tx.live_only();
            let ([start, room, offset], Some([_, y, _, h])) = (known.get(), on) else {
                return;
            };
            let (now, end) = (start + room, y + h);
            // If nothing tells, the message is a new one.
            let was = was.unwrap_or(room + height);
            let was_whole = y >= start - 0.5 && end <= start + was + 0.5;
            if !was_whole || end <= now + 0.5 {
                return;
            }
            // With its ring. Of what is higher than the page is now, the top.
            let more = (end + 5. - now).min(y - 5. - start);
            if more > 0. {
                tx.scroll_to_y(page, offset + more);
                s.steady.page_moves(tx);
            }
        });
    })
}
/// What the engine or the storage says, as a sentence: they begin in lowercase.
/// The name of a plug-in that comes first is drawn as it is.
fn as_sentence(words: &str) -> El {
    let said = sentence(words);
    if words.contains(" — ") && said != words {
        label(words).a11y_value(said)
    } else {
        label(said)
    }
}
/// Takes the second click of the double click that brought something else under
/// the pointer: see `app/steady.rs`.
pub(super) fn shield(s: &State, w: f32, h: f32) -> Option<El> {
    let [x, y, w, h] = s.steady.shielded(w, h)?;
    Some(
        el().key(steady::SHIELD)
            .absolute(x, y)
            .size(w, h)
            .a11y_hidden()
            .modal_exempt(true)
            .hover_passes_below()
            .wheel_passes_below()
            .preserve_focus_on_press(true)
            .on_press(|_: &mut State, tx: &mut Tx| tx.live_only()),
    )
}
/// What takes the place of a list that somebody has to read, as that nothing was
/// found. The dialog scrolls to it, or it could come up out of sight. `s.dialog`
/// is on screen by then: one that opens like this starts at its top.
fn instead(s: &State, key: &'static str, message: El) -> El {
    let moves = s.steady.shows(s.dialog);
    message
        .key(key)
        .on_mount(move |s: &mut State, tx: &mut Tx| {
            if moves && first_run(s) {
                // What was pressed can be somewhere else then.
                follow::shows(tx, "dialog-scroll", key.into());
            } else if moves {
                tx.scroll_into_view(key);
            }
        })
}
/// The question that the dialog asks, if it does, as one number for its words.
/// Its answers go through `answer`, and a click outside it waits as they do.
fn question(s: &State, asks: bool) -> Option<u64> {
    let inside = match s.dialog {
        // It leads on to the audio, and what it lists has to be read first.
        Dialog::MatchChannels => true,
        Dialog::Learn => s.midi.confirm.is_some(),
        _ => false,
    };
    (asks || inside).then(|| {
        let mut words = DefaultHasher::new();
        s.files.target.hash(&mut words);
        s.files.held_save.is_some().hash(&mut words);
        s.discard_outdated().hash(&mut words);
        // Quitting loses more once there is something to save.
        (s.dialog == Dialog::Quit && s.editor.dirty).hash(&mut words);
        let change = s.midi.confirm.as_ref();
        change.and_then(|c| c.question()).hash(&mut words);
        words.finish()
    })
}
/// What an answer to a question does. The second click of the double click that
/// brought the question up is no answer: see `State::answers`.
pub(super) fn answer(
    key: impl Into<String>,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> TxHandler {
    let key = key.into();
    TxHandler::new(move |s: &mut State, tx: &mut Tx| {
        if s.answers(&key, tx) {
            action(s, tx);
        }
    })
}
/// What a control does whose press can put another control in its place, or that
/// can come up in the place of another: see `State::takes`.
fn steady(key: impl Into<String>, action: impl Fn(&mut State, &mut Tx) + 'static) -> TxHandler {
    let key = key.into();
    TxHandler::new(move |s: &mut State, tx: &mut Tx| {
        if s.takes(&key, tx) {
            action(s, tx);
        }
    })
}
/// What is behind a dialog stays in place, too dark to be read as active.
fn backdrop(w: f32, h: f32) -> El {
    el().absolute(0., 0.)
        .size(w, h)
        .center()
        .fill(Color::BLACK.alpha(0.85))
}
/// `system // title ————`. It moves the window, whose own title bar is covered.
/// A screen reader hears the title alone, as it is written. In a pane that is not
/// `width` enough for all of it the dashes go first, and then the words before
/// the title. They are whole or absent, and no letter of the title is cut before.
fn head(title: &str, width: f32) -> El {
    // The space at the ends, and between the title, the close button and them.
    let room = width - EDGE_SPACE - 9. - 3. * 8. - 50.;
    let long = COLUMN * title.chars().count() as f32;
    let named = long + COLUMN * 9. + 8.;
    let dashed = named + COLUMN * 4. + 8.;
    row()
        .w_full()
        .h(HEAD)
        .shrink_by(0.)
        .pl(EDGE_SPACE)
        .pr(9.)
        .gap(8.)
        .center_y()
        .fill(BG)
        .window_drag()
        .children((named <= room).then(|| mono("system //").color(DIM).shrink_by(0.).a11y_hidden()))
        .child(
            heading(title)
                .text_case(TextCase::Lowercase)
                .level(1)
                .min_w(0.)
                .truncate()
                .help_when_truncated(title),
        )
        .children((dashed <= room).then(|| dashes().shrink_by(0.)))
        .child(spacer())
}
fn dismiss(guarded: bool) -> El {
    let close = |s: &mut State, _: &mut Tx| s.cancel_dialog();
    control("dismiss", "Close dialog", |_| {})
        .on_press(if guarded {
            answer("dismiss", close)
        } else {
            steady("dismiss", close)
        })
        .help("close dialog")
        // The same words as its name.
        .description("")
        .px(6.)
        .border(1., Color::TRANSPARENT)
        .child(mono("[ × ]").group_color(INK).a11y_hidden())
}
/// The answers, at the right: the one that changes nothing first, and the one
/// the dialog asks for last. They wrap where they do not fit side by side.
pub(super) fn foot() -> El {
    row()
        // Without a name, focus would be lost when a message comes in above it.
        .key("dialog-foot")
        .w_full()
        .shrink_by(0.)
        .px(EDGE_SPACE)
        .py(14.)
        .gap(ANSWER_GAP)
        .flex_wrap()
        .center_y()
        .justify_end()
        .data(steady::Answers)
}
/// A button of the foot. It is larger than those among the text.
pub(super) fn large(button: El) -> El {
    button.h(32.).px(ANSWER_SPACE)
}
/// How high a foot is whose answers share a line, with the line above it.
const FOOT: f32 = 61.;
/// The foot of a dialog that lists things, this wide. A way out of it that is no
/// answer is alone at the left, as the setup wizard's skip was.
pub(super) fn foot_with(width: f32, out: Option<El>) -> El {
    let foot = foot().children(out).child(spacer());
    if width < ROOMY {
        foot.gap(8.)
    } else {
        foot
    }
}
/// One of its buttons. In a narrow foot it is closer around the `short` words of
/// its name, because a second line of answers would leave a list no room.
pub(super) fn reply(
    width: f32,
    make: fn(&str, &str) -> El,
    key: &str,
    name: &str,
    short: &str,
) -> El {
    if width < ROOMY {
        large(make(key, short)).px(9.).label(sentence(name))
    } else {
        large(make(key, name))
    }
}
pub(super) fn plain(key: &str, name: &str) -> El {
    button(key, name, |_| {})
}
pub(super) fn main_one(key: &str, name: &str) -> El {
    primary(key, name, |_| {})
}

/// A row with the key `key` of the `list`, which scrolls. Tab and the arrow keys
/// only scroll the list to it, so this brings the list into view as well. A
/// press that moves focus scrolls nothing: what is under the pointer stays there.
fn listed(row: El, list: &str, key: &str) -> El {
    let (list, key) = (list.to_owned(), key.to_owned());
    ring_inside(row).on_focus_change(move |_: &mut State, here, tx| {
        if here && tx.focus_visible() {
            tx.scroll_into_view(list.clone());
            tx.scroll_into_view(key.clone());
            follow::reaches(tx, "dialog-scroll", key.clone());
        }
    })
}

fn simple(s: &State) -> El {
    let body = col().w_full().gap(12.);
    if matches!(s.dialog, Dialog::Save | Dialog::Rename) {
        let title = if s.renaming_node {
            "Node name"
        } else {
            "Preset name"
        };
        let name = field("field-name", title, &s.files.name, |s| &mut s.files.name)
            .w_full()
            .autofocus()
            .on_submit(|s: &mut State, _| submit_name(s));
        return body
            .children((s.dialog == Dialog::Save).then(|| {
                para("Enter a name or choose an existing preset to replace it.").key(MESSAGE)
            }))
            // The field has this name itself.
            .child(
                col()
                    .w_full()
                    .gap(6.)
                    .child(tiny(title).text_case(TextCase::Lowercase).a11y_hidden())
                    .child(name),
            );
    }
    let body = body.key(MESSAGE);
    match s.dialog {
        Dialog::Block=>body.child(para(menu::block_question(s)).wrap_anywhere()),
        Dialog::Delete=>body.child(para(format!("Delete “{}” from this computer? This cannot be undone.",s.files.target)).wrap_anywhere()),
        // What the answers do is in the brighter ink, and why they are needed below.
        Dialog::Overwrite=>body.children(overwrite_question(s).into_iter().enumerate().map(|(at,words)|para(words).wrap_anywhere().color(if at==0{INK}else{MUTED}))),
        Dialog::PartialSave=>body.child(prose("The most recent plug-in changes will remain unsaved. The layout, cables and MIDI mappings are saved with the last known plug-in settings.")),
        // Here as well, and the first of them is short for the least window.
        Dialog::PartialEdit=>body.child(prose("This uses the last known plug-in settings."))
            .child(prose("Copies, and effects that you bring back later with Undo, may lack the most recent changes.").color(MUTED))
            .children(s.uncaptured.as_ref().map(|edit|prose(&edit.reason).color(MUTED))),
        Dialog::OpenOffline=>body.child(para(format!("This stops monitoring. “{}” could not start. Once it is open, you can fix the route or remove what is not available.",s.files.failed_load.as_deref().unwrap_or("Preset"))).wrap_anywhere()),
        Dialog::Discard|Dialog::Quit=>body.child(para(if s.dialog==Dialog::Quit{
            "Quitting stops audio and discards unsaved changes. You can keep PatchTray running in the tray instead."
        }else if s.discard_outdated(){
            "The patch changed after you chose to discard it, so it is still open. Save it first to keep this version, or discard the new changes as well."
        }else{"You have unsaved changes. Save the patch first to keep this version."})),
        Dialog::Start=>{
            let device=s.session.start.as_ref().map(|req|&req.device);
            body.child(para("Your input will play through this output. Use headphones to avoid microphone feedback. Lower the volume on your headphones or speakers first."))
                .children(device.map(|device|fact("Route",route(s,device))))
                .child(fact("Initial output",{
                    let level=format!("{:.1} db",s.initial_levels().1);
                    let unit=level.len()-2..level.len();
                    readout(level).a11y_replace(unit,"dB").font(TITLE).color(ORANGE)
                }))
        }
        _=>body,
    }
}
/// Both devices of a route by their names, with a line on what it has to do with a
/// virtual cable, if it has.
fn route(s: &State, device: &crate::audio_config::AudioDeviceConfig) -> El {
    let names = label(devices::describe(device)).wrap_anywhere();
    let purpose = devices::virtual_cable::purpose(&s.picker.catalog.descriptors, device);
    let Some(purpose) = purpose else {
        return names;
    };
    let purpose = label(purpose).font(CAPTION).color(MUTED);
    col()
        .gap(2.)
        .child(names)
        .child(purpose.w_full().wrap().key("route-purpose"))
}
/// Why a save needs an answer, and what each answer does. That comes first: it
/// has to be in sight in the least window.
fn overwrite_question(s: &State) -> Vec<String> {
    let name = &s.files.target;
    let Some(held) = &s.files.held_save else {
        return vec![format!(
            "Replace “{name}” with this patch? The previous saved version will be lost."
        )];
    };
    let answers = "Replace overwrites the file with your patch. Cancel keeps the file and leaves your unsaved patch open.".to_owned();
    match &held.conflict {
        Conflict::Changed => vec![
            answers,
            format!(
                "“{name}” is no longer the version you opened or last saved. Another app or sync service may have changed it."
            ),
        ],
        Conflict::Unreadable(reason) => vec![
            answers,
            format!("PatchTray couldn’t check for changes to “{name}”."),
            cause(&error_message(reason)),
        ],
    }
}
/// Why a preset could not be read, in the words of the system alone. The line
/// above it has the name of the preset, and nobody can use the number.
fn cause(reason: &str) -> String {
    let named = reason.strip_prefix("could not read preset ");
    let why = named.and_then(|rest| rest.split_once(": "));
    let why = why.map_or(reason, |(_, why)| why);
    sentence(why.split(" (os error ").next().unwrap_or(why))
}
fn submit_name(s: &mut State) {
    // The field keeps focus while it saves. A second Enter would report an
    // error and forget what should happen after the save.
    if s.files.pending {
        return;
    }
    if s.dialog == Dialog::Rename {
        s.finish_rename();
    } else {
        s.save_as(s.files.name.text.clone(), false);
    }
}
/// The answers of a question that is this wide. In the least window two of them
/// are closer around fewer words, and share a line: a second one would leave the
/// question no room. Their names say the rest.
fn simple_actions(s: &State, width: f32) -> Option<El> {
    let narrow = width < 340.;
    let give = |control: fn(&str, &str) -> El, key, name, action: fn(&mut State)| {
        let answer = large(control(key, name)).on_press(answer(key, move |s, _| action(s)));
        if narrow {
            answer.px(9.)
        } else {
            answer
        }
    };
    let plain = |key: &str, name: &str| button(key, name, |_| {});
    let main = |key: &str, name: &str| primary(key, name, |_| {});
    let loss = |key: &str, name: &str| danger(key, name, |_| {});
    // Focus starts on the answer that changes nothing, except in Save and
    // Rename, where the name comes first.
    let pane = foot().child(give(plain, "cancel", "cancel", State::cancel_dialog).autofocus());
    let starting = s.busy() || s.picker.scanning;
    Some(match s.dialog {
        Dialog::Start => pane.child(
            give(
                main,
                "start-monitor",
                "start at low gain",
                State::confirm_start,
            )
            .pending(starting)
            .off(!starting && s.session.start.is_none()),
        ),
        Dialog::Save | Dialog::Rename => pane.child(
            give(
                main,
                "submit-name",
                if s.dialog == Dialog::Save {
                    "save"
                } else {
                    "rename"
                },
                submit_name,
            )
            .pending(s.files.pending)
            .off(!s.files.pending && s.files.name.text.trim().is_empty()),
        ),
        Dialog::Block => pane.child(give(loss, "block-plugin", "block", menu::block_target)),
        Dialog::Delete => pane.child(
            give(loss, "delete-preset", "delete", |s| {
                s.rename_or_delete(false)
            })
            .pending(s.files.pending),
        ),
        Dialog::Overwrite => pane.child(
            give(loss, "overwrite", "replace", State::replace_preset).pending(s.files.pending),
        ),
        Dialog::PartialSave => {
            let (word, name) = if narrow {
                ("save anyway", "Save anyway, with the last known settings")
            } else {
                ("save last known settings", "Save last known settings")
            };
            let save = give(loss, "save-partial", word, State::save_without_capture);
            pane.child(save.label(name).pending(s.files.pending))
        }
        Dialog::PartialEdit => {
            let word = if narrow {
                "continue"
            } else {
                "continue anyway"
            };
            let go_on = give(loss, "edit-partial", word, State::edit_without_capture);
            pane.child(go_on.label("Continue anyway, with the last known settings"))
        }
        Dialog::OpenOffline => {
            let word = if narrow {
                "open offline"
            } else {
                "stop and open offline"
            };
            let open = give(main, "open-stopped", word, State::open_offline);
            pane.child(open.label("Stop and open offline"))
        }
        Dialog::Discard => pane
            .child(
                give(loss, "discard", "discard", |s| {
                    let name = s.after_discard.take();
                    s.replace_document(name);
                })
                // The title says of what. A screen reader may only read this.
                .label("Discard changes"),
            )
            .child(give(
                main,
                "save-changes",
                "save first",
                State::save_and_continue,
            )),
        Dialog::Quit => pane
            .child(give(plain, "keep-tray", "keep in tray", |s| {
                s.dismiss();
                if let Some(sh) = &s.shell {
                    sh.hide_to_tray();
                }
            }))
            .child(give(loss, "exit", "quit", |s| {
                if let Some(sh) = &s.shell {
                    sh.exit();
                }
            }))
            // Always there: a plug-in can report an edit at any time, and none of
            // the answers may move then.
            .child(
                give(main, "save-quit", "save and quit", State::save_and_continue)
                    .off(!s.editor.dirty),
            ),
        _ => return None,
    })
}

/// The quick guide can lead to the button for the extra output on this page.
fn preferences(s: &State, to_copy: bool) -> El {
    col()
        .w_full()
        .gap(24.)
        .child(interface(s, !to_copy))
        .child(audio(s, to_copy))
        .child(windows(s))
        .child(program())
}
fn interface(s: &State, start: bool) -> El {
    let prefs = &s.settings.preferences;
    let mut scales = vec![85, 90, 100, 110, 125, 150];
    if !scales.contains(&prefs.ui_scale) {
        scales.push(prefs.ui_scale);
        scales.sort_unstable();
    }
    let choices = scales.into_iter().map(|scale| {
        let current = prefs.ui_scale == scale;
        let name = format!("{scale}%");
        let choice = segment(format!("scale-{scale}"), name, current, |_| {})
            .on_press(move |s: &mut State, tx: &mut Tx| {
                let was = s.settings.preferences.ui_scale;
                s.settings.preferences.ui_scale = scale;
                s.persist();
                if scale != was {
                    // Everything moves away from under the pointer.
                    s.shield_press(scale as f32 / was as f32, tx);
                }
            })
            // Every size is a button of its own for the keyboard, as before.
            .role("button");
        if current && start {
            choice.autofocus()
        } else {
            choice
        }
    });
    let size = col()
        .w_full()
        .gap(6.)
        .child(tiny("size").a11y_hidden())
        .child(segments(choices).role("group").label("Interface size"));
    let keys = crate::shortcuts::hint(&s.settings, crate::shortcuts::Command::Inspector);
    let keys = keys.map_or(String::new(), |keys| format!("{keys} or "));
    let inspector = format!("Shows the settings of a card or cable beside the canvas as soon as you select it. When this is off, {keys}its menu opens them.");
    let still = LESS_MOTION.get();
    settings_part(
        "Interface",
        [
            size,
            toggle(
                "contrast",
                "Stronger borders and focus rings",
                "Draws lighter edges around controls, and a wider ring around the one the keyboard is on.",
                s.contrast,
                |s| s.appearance(!s.contrast, s.minimap),
            ),
            toggle(
                "minimap",
                "Show minimap on wide canvases",
                "Keeps a small map of the whole patch in a corner of the canvas while there is room for it.",
                s.minimap,
                |s| s.appearance(s.contrast, !s.minimap),
            ),
            toggle(
                "selection-opens",
                "Open the inspector when something is selected",
                &inspector,
                s.selection_opens(),
                State::switch_selection_opens,
            ),
            toggle_held(
                "moving-cables",
                "Animate cables while audio runs",
                if still {
                    "Cables stay still either way."
                } else {
                    "Animates live routing cables. Turn this off to reduce renderer and GPU activity."
                },
                // Here, because it overrules the choice.
                still.then_some("animations are off in Windows"),
                !prefs.native.still_cables,
                |s| {
                    let native = &mut s.settings.preferences.native;
                    native.still_cables = !native.still_cables;
                    s.persist();
                },
            ),
            toggle(
                "graphics",
                "Use graphics acceleration after restart",
                "Draws the window on the graphics card. Turn this off if the window flickers or stays blank.",
                prefs.hardware_acceleration,
                |s| {
                    let prefs = &mut s.settings.preferences;
                    prefs.hardware_acceleration = !prefs.hardware_acceleration;
                    s.persist();
                },
            ),
        ],
    )
}
fn audio(s: &State, start: bool) -> El {
    let prefs = &s.settings.preferences;
    let copy = button("preferences-headphones", "extra output", |s| {
        s.open(Dialog::Headphones)
    });
    let copy = if start {
        // Focus brings it into view when the settings open. The tabs keep focus.
        copy.autofocus().on_mount(|_: &mut State, tx: &mut Tx| {
            if !tx.focus_visible() {
                tx.scroll_into_view("preferences-headphones");
            }
        })
    } else {
        copy
    };
    settings_part(
        "Audio",
        [
            toggle_held(
                "resume",
                "Start audio with my saved preset when PatchTray opens",
                // What it still needs, or what it will do, once there is either.
                s.resume_hint()
                    .unwrap_or("Opens the last preset and starts its route without asking."),
                s.resume_waits().map(|(state, _)| state),
                prefs.native.resume_audio,
                |s| {
                    let enabled = !s.settings.preferences.native.resume_audio;
                    s.settings.preferences.native.resume_audio = enabled;
                    s.persist();
                },
            )
            .pending(!prefs.native.resume_audio && !s.can_resume()),
            toggle(
                "follow-device-rate",
                "Start with the device's current sample rate",
                "On the next launch, uses the device's current sample rate instead of requiring its last saved rate. On by default.",
                prefs.match_device_sample_rate_on_startup,
                |s| {
                    let p = &mut s.settings.preferences;
                    p.match_device_sample_rate_on_startup = !p.match_device_sample_rate_on_startup;
                    s.persist();
                },
            ),
            row()
                .w_full()
                .child(copy),
        ],
    )
}
fn windows(s: &State) -> El {
    let prefs = &s.settings.preferences;
    let rows = [
        toggle(
            "tray",
            "Keep audio running in the tray when closing",
            "Closing the window hides it to the system tray and keeps the sound going.",
            prefs.minimize_to_system_tray,
            |s| {
                let next = !s.settings.preferences.minimize_to_system_tray;
                s.settings.preferences.minimize_to_system_tray = next;
                if let Some(sh) = &s.shell {
                    sh.set_close_to_tray(next);
                }
                s.persist();
            },
        ),
        toggle(
            "startup",
            "Start PatchTray with Windows",
            "Launches PatchTray hidden in the system tray when you sign in.",
            prefs.start_with_windows,
            State::toggle_startup,
        )
        .pending(s.files.changing_startup),
    ];
    settings_part("Windows", login::offer(s).into_iter().chain(rows))
}
fn folders(s: &State) -> El {
    let mut rows = Vec::new();
    if s.settings.plugin_directories.is_empty() {
        rows.push(flag("standard locations", MUTED));
    }
    for (i, dir) in s.settings.plugin_directories.iter().enumerate() {
        let key = dir.clone();
        rows.push(
            row()
                .w_full()
                .min_h(28.)
                .gap(10.)
                .center_y()
                .child(
                    readout(dir.clone())
                        .selectable(true)
                        .wrap_anywhere()
                        .grow(1.)
                        .min_w(0.),
                )
                .child(
                    tool(
                        &format!("forget-{i}"),
                        &format!("Remove {dir} from scan"),
                        CLOSE,
                        |_| {},
                    )
                    // The next folder takes this row and its key, and what is
                    // below the last one moves up.
                    .on_press(steady(format!("forget {dir}"), move |s, tx| {
                        s.settings.plugin_directories.retain(|p| p != &key);
                        s.persist();
                        s.scan();
                        s.shield_press(1., tx);
                        focus_in_view(tx, "folder", &[], tx.by_keys());
                    })),
                ),
        );
    }
    rows.push(
        row().w_full().child(
            button("folder", "+ folder", State::add_folder)
                .label("Add a VST3 folder")
                .pending(s.files.choosing_folder),
        ),
    );
    settings_part("VST3 folders", rows)
}
fn program() -> El {
    settings_part(
        "PatchTray",
        [row()
            .w_full()
            .gap(8.)
            .flex_wrap()
            .child(
                // It is on the window, so the settings go away for it.
                button("prefs-guide", "quick guide", |_| {}).on_press(
                    |s: &mut State, tx: &mut Tx| {
                        s.dismiss();
                        s.run_guide();
                        tx.focus_when_shown(guide::WORDS, tx.by_keys());
                    },
                ),
            )
            .child(spacer())
            .child(button("quit", "quit", |s| s.close_window(true)))],
    )
}
/// Where plug-ins come from, and those that are not loaded.
fn plugins(s: &State) -> El {
    let page = col().w_full().gap(24.);
    page.child(folders(s)).child(quarantine(s))
}
/// What a screen reader gets about the plug-ins on that page as it opens.
const BLOCKED: &str = "Blocked plug-ins stay on disk. Remove them from your patch to start audio.";
fn quarantine(s: &State) -> El {
    let mut rows = vec![if s.files.quarantine.is_empty() {
        lamp("empty", MUTED)
    } else {
        para("Unblock only files you trust.").key(MESSAGE)
    }];
    for (i, p) in s.files.quarantine.iter().enumerate() {
        let path = p.path.clone();
        rows.push(
            row()
                .w_full()
                .gap(12.)
                .items_start()
                .child(
                    col()
                        .grow(1.)
                        .min_w(0.)
                        .gap(6.)
                        .child(
                            readout(p.path.clone())
                                .selectable(true)
                                .w_full()
                                .wrap_anywhere(),
                        )
                        .child(para(sentence(&p.reason)).wrap_anywhere()),
                )
                .child(
                    button(format!("unblock-{i}"), "unblock", |_| {})
                        .label(format!("Unblock {}", p.path))
                        // The next file takes this row and its key.
                        .on_press(steady(format!("unblock {path}"), move |s, tx| {
                            s.block(path.clone(), false);
                            s.shield_press(1., tx);
                            tx.focus("dialog-scroll", tx.by_keys());
                        })),
                ),
        );
    }
    settings_part("Blocked files", rows)
}
/// The whole window while the audio engine opens. There is no patch to show
/// yet, and quitting is all that can be done. On the very first start its parts
/// come one after the other, and `first` says how many seconds that has taken.
/// It opens by itself, so quitting waits as an answer does.
pub(super) fn opening(s: &State, first: Option<f32>, w: f32, h: f32) -> El {
    let strip = || {
        row()
            .w_full()
            .h(32.)
            .shrink_by(0.)
            .px(12.)
            .gap(8.)
            .center_y()
            .a11y_hidden()
    };
    let light = |ink| el().size(8., 8.).border(1., ink);
    // The icon has some room around the sign.
    let sign = |height: f32, sign: fn(f32, f32) -> El, at: f32| {
        let unit = height / 104.;
        el().size(84. * unit, height)
            .shrink_by(0.)
            .pl(13. * unit)
            .pt(10. * unit)
            .child(sign(84. * unit, at))
    };
    // How much of what begins at `from` and takes `long` there is by now.
    let done = first.unwrap_or(crate::app::first_run::LENGTH);
    let part = move |from: f32, long: f32| ((done - from) / long).clamp(0., 1.);
    let playing = first.is_some();
    // Only the pictures of the first start can last longer than the wait.
    let ready = playing && s.opening.is_none();
    let first_start = s.first_run.here;
    let name = part(1.2, 0.4);
    let mut log = col()
        .w(256.)
        .px(10.)
        .py(9.)
        .gap(3.)
        .fill(BG)
        .border(1., border_color(LINE));
    if first_start {
        for (at, words, ink) in [
            (0.4, "loading settings…", MUTED),
            (0.8, "› no saved settings", MUTED),
            (1.2, "› first run", ORANGE),
        ] {
            log = log.child(mono(words).color(ink).opacity(part(at, 0.2)).a11y_hidden());
        }
    }
    let (state, ink) = if ready {
        ("Ready for setup", GREEN)
    } else {
        ("Opening the audio engine…", MUTED)
    };
    log = log.child(
        row()
            .gap(8.)
            .children((!first_start).then(|| mono("›").color(ORANGE).a11y_hidden()))
            .child(
                mono(state)
                    .color(ink)
                    .text_case(TextCase::Lowercase)
                    .role("status"),
            )
            .opacity(if first_start { part(1.6, 0.2) } else { 1. }),
    );
    // The sign and the space between the parts give way in a low window, or they
    // would lie on the lines at its ends.
    let (tall, gap) = match h {
        ..330. => (44., 9.),
        ..400. => (80., 18.),
        _ => (96., 24.),
    };
    // How far the cable begins above the middle. The longer log raises the name.
    let up = if first_start { 18. } else { -7. } + (gap - tall + 72.) / 2.;
    let screen = col()
        .size(w, h)
        .fill(SURFACE)
        .window_drag()
        .on_mount(State::question_opened)
        .child(backplate(w, h, up, part(0.3, 2.2)))
        .child(
            strip()
                .child(sign(14., |height, _| emblem(height, SURFACE), 0.))
                .child(
                    mono(if first_start {
                        "patchtray · setup"
                    } else {
                        "patchtray · boot"
                    })
                    .a11y_hidden(),
                )
                .child(spacer())
                .child(
                    mono(if ready {
                        "sys_init: ready"
                    } else {
                        "sys_init: pending"
                    })
                    .a11y_hidden(),
                )
                .child(light(ORANGE).fill(ORANGE).ml(8.))
                .child(light(border_color(EDGE)).ml(-4.)),
        )
        .child(rule())
        .child(
            col()
                .w_full()
                .grow(1.)
                .min_h(0.)
                .center()
                .gap(gap)
                .child(sign(
                    tall,
                    |height, at| emblem_at(height, SURFACE, at),
                    done,
                ))
                .child(
                    row()
                        .gap(12.)
                        .center_y()
                        .opacity(name)
                        .offset(0., 4. * (1. - name))
                        .child(led(8., ORANGE))
                        .child(
                            heading("PatchTray")
                                .font(WORDMARK)
                                .text_case(TextCase::Lowercase),
                        ),
                )
                .child(log)
                .child(
                    button("cancel-startup", "quit", |_| {})
                        .on_press(answer("cancel-startup", |s, _| s.close_window(true)))
                        .fill(SURFACE),
                ),
        )
        .child(rule())
        .child(
            strip()
                .child(
                    mono(if first_start {
                        "boot · first run"
                    } else {
                        concat!("boot · v", env!("CARGO_PKG_VERSION"))
                    })
                    .color(DIM)
                    .a11y_hidden(),
                )
                .child(spacer())
                .child(
                    mono(if playing {
                        "any key to skip"
                    } else {
                        "rune / juce / vst3"
                    })
                    .color(DIM)
                    .a11y_hidden(),
                ),
        );
    if !playing {
        return screen;
    }
    // What is behind it may be ready. Nobody has to wait for the pictures.
    screen
        .key("first-run")
        .on_mount(|s: &mut State, tx: &mut Tx| {
            s.first_run_shown(tx);
            s.question_opened(tx);
        })
        .on_any_press(|s: &mut State, _, _, _: &mut Tx| s.end_first_run())
        .key_layer(|s: &mut State, _: &rune::KeyEvent, _: &mut Tx| {
            s.end_first_run();
            true
        })
}
/// The faint grid of the boot screen, and a cable that crosses it, as much of
/// it as is `drawn`. It begins `up` above the middle, where the name is.
fn backplate(w: f32, h: f32, up: f32, drawn: f32) -> El {
    const STEP: f32 = 20.;
    let ink = MUTED.alpha(0.05);
    let mut grid = Shape::new();
    for i in 1..(w / STEP).ceil() as u32 {
        let x = i as f32 * STEP + 0.5;
        grid = grid.segment([x, 0.], [x, h], 1., LineCap::Butt, ink);
    }
    for i in 1..(h / STEP).ceil() as u32 {
        let y = i as f32 * STEP + 0.5;
        grid = grid.segment([0., y], [w, y], 1., LineCap::Butt, ink);
    }
    // It runs into the name from the left, behind the log, and out above.
    let (x, y) = (w / 2. - 200., h / 2. - 100. - up);
    let cable: Vec<_> = [
        [10., 100.],
        [120., 100.],
        [150., 150.],
        [272., 150.],
        [302., 50.],
        [390., 50.],
    ]
    .map(|[a, b]| [x + a, y + b])
    .into();
    // Fast at first, and slower towards the end.
    let cable = start_of(cable, 1. - 2f32.powf(-10. * drawn));
    canvas(grid.stroke_with(cable, false, 1., LineCap::Butt, ORANGE))
        .absolute(0., 0.)
        .size(w, h)
        .a11y_hidden()
}
/// The first `part` of a line through these points.
fn start_of(points: Vec<[f32; 2]>, part: f32) -> Vec<[f32; 2]> {
    let long = |a: [f32; 2], b: [f32; 2]| (b[0] - a[0]).hypot(b[1] - a[1]);
    let all: f32 = points.windows(2).map(|ends| long(ends[0], ends[1])).sum();
    let mut left = all * part;
    let mut line = vec![points[0]];
    for ends in points.windows(2) {
        let [a, b] = [ends[0], ends[1]];
        let share = (left / long(a, b)).min(1.);
        line.push([a[0] + (b[0] - a[0]) * share, a[1] + (b[1] - a[1]) * share]);
        left -= long(a, b);
        if left <= 0. {
            break;
        }
    }
    line
}
/// The app's sign, three sockets and a plug, as the icon draws it. The holes
/// show the `ground` it is on. The header's mark is drawn for a height of 23
/// and is too coarse at other sizes.
fn emblem(height: f32, ground: Color) -> El {
    emblem_at(height, ground, crate::app::first_run::LENGTH)
}
/// The same while it comes together, `at` seconds after that began: the sockets
/// one by one, the plug, which lands in the last place, and its cable.
fn emblem_at(height: f32, ground: Color, at: f32) -> El {
    let part = |from: f32, long: f32| ((at - from) / long).clamp(0., 1.);
    // The icon's own units. A view box would not scale the strokes.
    let k = height / 84.;
    let at = |[x, y]: [f32; 2]| [x * k, y * k];
    let dot = |shape: Shape, center: [f32; 2], across: f32, ink| {
        let [x, y] = at(center);
        shape.line([x, y], [x, y + 0.02], across * k, LineCap::Round, ink)
    };
    let mut sign = Shape::new();
    for (socket, from) in [([14., 14.], 0.3), ([44., 14.], 0.5), ([14., 44.], 0.7)] {
        let seen = part(from, 0.4);
        if seen > 0. {
            sign = dot(sign, socket, 24., INK.alpha(seen));
            sign = dot(sign, socket, 16., ground);
            sign = dot(sign, socket, 6., INK.alpha(seen));
        }
    }
    let (plug, end) = ([44., 44.], [44., 44. + 35. * part(1.15, 0.75)]);
    // It grows a little too large and settles.
    let landing = part(0.9, 0.55);
    let size = if landing < 0.6 {
        1.08 * landing / 0.6
    } else {
        1.08 - 0.08 * (landing - 0.6) / 0.4
    };
    if size > 0. {
        sign = dot(sign, plug, 28. * size, ORANGE);
        if end != plug {
            sign = sign.line(at(plug), at(end), 6. * k, LineCap::Round, color(0xd95700));
        }
        sign = dot(sign, plug, 8. * size, ground);
    }
    canvas(sign)
        .size(60. * k, height)
        .shrink_by(0.)
        .a11y_hidden()
}
/// Over the patch while another one opens.
pub(super) fn loading(s: &State, w: f32, h: f32) -> El {
    // This opens by itself, so a key or click meant for the patch can land
    // here. Only the button may stop the audio, and only once it can have been
    // read. Focus starts on the text.
    const WAIT: &str = "Your current patch stays in place until the new one is ready.";
    let stopping = s.session.status == Status::Stopping && !s.session.stop_unconfirmed();
    backdrop(w, h).child(
        col()
            .key("loading")
            .role("dialog")
            .label("Opening patch")
            .modal_trap()
            .on_mount(State::question_opened)
            .on_unmount(State::loaded)
            // Any Escape, also with Shift or without focus, would
            // otherwise reach State::key_down, which stops.
            .key_layer(|_: &mut State, event: &rune::KeyEvent, _: &mut Tx| {
                event.key == rune::Key::Escape
            })
            .w((w - 34.).min(380.))
            .fill(SURFACE)
            .border(1., border_color(EDGE))
            .padding(1.)
            .child(head("Opening patch…", (w - 34.).min(380.)))
            .child(rule())
            .child(
                col()
                    .key("loading-message")
                    .role("document")
                    .label(WAIT)
                    .focusable(true)
                    .autofocus()
                    .w_full()
                    .padding(EDGE_SPACE)
                    .pb(6.)
                    // Its name says it already.
                    .child(para(WAIT).a11y_hidden()),
            )
            .child(
                foot().child(
                    large(button(
                        "cancel-load",
                        if stopping {
                            "stopping audio…"
                        } else {
                            "cancel and stop audio"
                        },
                        |_| {},
                    ))
                    .on_press(answer("cancel-load", |s, _| s.stop()))
                    // If the driver does not answer, it can be tried again.
                    .data(steady::Does("stop"))
                    .pending(stopping),
                ),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec, Env, Key, KeyEvent, Mods, Runtime};
    mod chosen;
    mod clicks;
    mod failures;
    mod frame;
    mod look;
    mod other_apps;
    mod resize;
    mod safety;
    mod virtual_cable;
    mod virtual_cable_more;

    /// The least room there is: a small window, and the smallest at an interface size of 150%.
    const SMALL: [((f32, f32), u32); 2] = [((533., 400.), 100), ((860., 560.), 150)];

    fn show(
        view: fn(&State, &mut Cx<State>) -> El,
        size: (f32, f32),
        setup: impl FnOnce(&mut State) + 'static,
    ) -> Runtime<State> {
        let spec = AppSpec {
            on_key: Some(State::key_down),
            poll: Some(State::poll),
            ..AppSpec::new("PatchTray dialog tests", size, State::default, view)
        };
        let mut rt = App::new(spec)
            .init(move || {
                let mut s = State::default();
                setup(&mut s);
                s
            })
            .on_key_capture(State::key_first)
            .headless_runtime(size, Env::new(true, 1.));
        rt.frame(0.);
        rt.frame(0.016);
        rt
    }
    fn dialog(dialog: Dialog, size: (f32, f32), scale: u32) -> Runtime<State> {
        show(crate::ui::view, size, move |s| {
            s.settings.preferences.ui_scale = scale;
            s.editor.dirty = true;
            s.open(dialog);
        })
    }
    #[track_caller]
    fn rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
        let found = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key));
        found.unwrap_or_else(|| panic!("no '{key}'")).rect
    }
    fn inside([x, y, w, h]: [f32; 4], [left, top, width, height]: [f32; 4]) -> bool {
        x >= left - 0.5
            && y >= top - 0.5
            && x + w <= left + width + 0.5
            && y + h <= top + height + 0.5
    }
    fn stroke(rt: &mut Runtime<State>, key: Key) {
        rt.key(KeyEvent {
            key,
            mods: Mods::default(),
        });
        rt.frame(0.016);
    }

    #[test]
    fn every_dialog_can_be_closed_in_the_smallest_window() {
        for (size, scale) in SMALL {
            for which in [
                Dialog::Devices,
                Dialog::OtherApps,
                Dialog::MatchChannels,
                Dialog::Headphones,
                Dialog::Preferences,
                Dialog::Save,
                Dialog::Rename,
                Dialog::Delete,
                Dialog::Block,
                Dialog::Overwrite,
                Dialog::PartialSave,
                Dialog::PartialEdit,
                Dialog::OpenOffline,
                Dialog::Discard,
                Dialog::Quit,
                Dialog::License,
                Dialog::Quarantine,
                Dialog::Shortcuts,
                Dialog::Pages,
                Dialog::Updates,
                Dialog::About,
                Dialog::Notices,
                Dialog::Learn,
                Dialog::Start,
            ] {
                let mut rt = dialog(which, size, scale);
                let case = format!("{which:?} at {size:?}, {scale}%");
                let pane = rect(&rt, &format!("dialog-{which:?}"));
                let close = rect(&rt, "dismiss");
                assert!(inside(pane, rect(&rt, "backdrop")), "{case}: {pane:?}");
                assert!(inside(close, pane), "{case}: {close:?} in {pane:?}");
                assert!(close[2] >= 24. && close[3] >= 24., "{case}: {close:?}");
                if which == Dialog::Devices {
                    let rescan = rect(&rt, "rescan");
                    assert!(inside(rescan, pane), "{case}: {rescan:?}");
                    assert!(rescan[0] + rescan[2] <= close[0], "{case}: {rescan:?}");
                }
                read(&mut rt);
                let at = rt.find("dismiss").unwrap();
                click(&mut rt, at);
                assert_ne!(rt.state.dialog, which, "{case}");
            }
        }
    }

    /// Everything that asks before it goes on, and the keys of its answers.
    /// The first one changes nothing.
    type Question = (&'static str, fn(&mut State), &'static [&'static str]);
    const QUESTIONS: [Question; 15] = [
        (
            "block",
            |s| {
                s.files.target = "C:/VST3/Compressor.vst3".into();
                s.open(Dialog::Block);
            },
            &["cancel", "block-plugin"],
        ),
        (
            "delete",
            |s| {
                s.files.target = "Broadcast".into();
                s.open(Dialog::Delete);
            },
            &["cancel", "delete-preset"],
        ),
        (
            "overwrite",
            |s| {
                s.files.target = "Broadcast".into();
                s.open(Dialog::Overwrite);
            },
            &["cancel", "overwrite"],
        ),
        (
            "changed on disk",
            |s| {
                s.files.target = "Broadcast".into();
                s.open(Dialog::Overwrite);
                s.files.held_save = Some(crate::app::HeldSave {
                    conflict: Conflict::Changed,
                    with_capture: false,
                    switch_held: false,
                });
            },
            &["cancel", "overwrite"],
        ),
        (
            "partial save",
            |s| {
                s.open(Dialog::PartialSave);
                s.files.retry = Some(("Broadcast".into(), crate::app::Overwrite::Never));
            },
            &["cancel", "save-partial"],
        ),
        (
            "partial edit",
            |s| s.open(Dialog::PartialEdit),
            &["cancel", "edit-partial"],
        ),
        (
            "open offline",
            |s| s.open(Dialog::OpenOffline),
            &["cancel", "open-stopped"],
        ),
        (
            "discard",
            |s| s.open(Dialog::Discard),
            &["cancel", "discard", "save-changes"],
        ),
        (
            "quit",
            |s| s.open(Dialog::Quit),
            &["cancel", "keep-tray", "exit", "save-quit"],
        ),
        ("start", start, &["cancel", "start-monitor"]),
        (
            "match channels",
            |s| open_scene(s, "channels"),
            &["channels-cancel", "channel-1-1", "channels-apply"],
        ),
        (
            "deactivate",
            |s| {
                s.license.is_pro = true;
                s.open(Dialog::License);
                s.account.confirming = true;
            },
            &["license-keep", "license-deactivate-now"],
        ),
        (
            "remove a mapping",
            |s| {
                mapped(s);
                let first = s.mapping_rows()[0].key.clone();
                s.remove_mapping(&first);
            },
            &["midi-keep", "midi-confirm"],
        ),
        (
            "remove all mappings",
            |s| {
                mapped(s);
                s.clear_mappings();
            },
            &["midi-keep", "midi-confirm"],
        ),
        (
            "remove from its settings",
            |s| {
                mapped(s);
                let first = s.mapping_rows()[0].key.clone();
                s.edit_mapping(first.clone());
                s.remove_mapping(&first);
            },
            &["midi-keep", "midi-confirm"],
        ),
    ];
    fn open_scene(s: &mut State, name: &str) {
        let all = crate::scenes::SCENES;
        all.iter().find(|(scene, _)| *scene == name).unwrap().1(s);
    }
    fn start(s: &mut State) {
        open_scene(s, "devices");
        s.set_device(true);
        assert_eq!(s.dialog, Dialog::Start);
    }
    fn mapped(s: &mut State) {
        open_scene(s, "effect");
        let mut patch = s.editor.graph.to_json();
        let node = s.editor.current().unwrap().id.clone();
        let mapping = |id: &str, action: &str| {
            serde_json::json!({ "id": id, "enabled": true,
                "source": { "device_identifier": "a", "protocol": "midi1", "device_name": "A" },
                "match": { "channel": 1, "message": { "kind": "cc", "number": 21 } },
                "transform": { "behavior": "toggle" },
                "target": { "type": "node_action", "node_id": node, "action": action } })
        };
        patch["midi_control_bindings"] =
            serde_json::json!([mapping("1", "bypass"), mapping("2", "mute")]);
        s.editor
            .load(crate::graph::Graph::from_json(&patch).unwrap());
    }
    fn asked(open: fn(&mut State), size: (f32, f32), scale: u32) -> Runtime<State> {
        show(crate::ui::view, size, move |s| {
            s.settings.preferences.ui_scale = scale;
            s.editor.dirty = true;
            s.shell = Some(crate::shell::fixture::hidden().0);
            open(s);
        })
    }
    /// Longer than a double click, so that what is on screen can have been read.
    fn read(rt: &mut Runtime<State>) {
        rt.frame(0.016);
        rt.frame(0.6);
    }
    fn click(rt: &mut Runtime<State>, (x, y): (f32, f32)) {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.05);
    }
    /// What an answer can change here, without an engine or a file.
    fn outcome(s: &State) -> String {
        let plan = s
            .session
            .start
            .as_ref()
            .and_then(|start| start.plan.as_ref());
        format!(
            "{:?}",
            (
                (s.dialog, &s.message, &s.account.note, s.account.confirming),
                plan.map(|plan| plan.rows()[1].selected),
                (s.mapping_rows().len(), s.midi.confirm.is_some()),
                (s.editor.dirty, s.session.start.is_some()),
            )
        )
    }
    /// Only the file or the window would show these.
    const SILENT: [&str; 2] = ["delete-preset", "exit"];

    /// Asks something else in the same window. Another window takes longer.
    fn ask(rt: &mut Runtime<State>, open: fn(&mut State)) {
        rt.update(|s, _| {
            let scale = s.settings.preferences.ui_scale;
            *s = State::default();
            s.settings.preferences.ui_scale = scale;
            s.shell = Some(crate::shell::fixture::hidden().0);
            s.editor.dirty = true;
        });
        rt.frame(0.6);
        rt.update(move |s, _| {
            let scale = s.settings.preferences.ui_scale;
            open(s);
            s.settings.preferences.ui_scale = scale;
        });
        rt.frame(0.016);
    }

    #[test]
    fn a_question_takes_no_click_before_it_can_have_been_read() {
        let mut rt = asked(|_| (), (1280., 800.), 100);
        for (name, open, answers) in QUESTIONS {
            ask(&mut rt, open);
            let before = outcome(&rt.state);
            let outside = (30., 400.);
            let points = answers.iter().chain(&["dismiss"]);
            let points: Vec<_> = points.map(|key| (*key, rt.find(key).unwrap())).collect();
            for (key, at) in points.iter().copied().chain([("outside", outside)]) {
                click(&mut rt, at);
                assert_eq!(outcome(&rt.state), before, "{name}: {key}");
                assert_eq!(rt.state.steady.last(), None, "{name}: {key}");
            }
        }
    }

    #[test]
    fn a_question_takes_every_click_once_it_can_have_been_read() {
        let mut rt = asked(|_| (), (1280., 800.), 100);
        for (name, open, answers) in QUESTIONS {
            for key in answers.iter().chain(&["dismiss", "outside"]) {
                ask(&mut rt, open);
                let before = outcome(&rt.state);
                let at = rt.find(key).unwrap_or((30., 400.));
                // Clicks that came too soon do not put it off.
                for _ in 0..4 {
                    click(&mut rt, at);
                }
                assert_eq!(outcome(&rt.state), before, "{name}: {key}");
                rt.frame(0.4);
                click(&mut rt, at);
                if *key != "outside" {
                    // A channel is known by what it holds as well.
                    let last = rt.state.steady.last().unwrap_or_default();
                    assert_eq!(last.split(' ').next(), Some(*key), "{name}");
                }
                if !SILENT.contains(key) {
                    assert_ne!(outcome(&rt.state), before, "{name}: {key}");
                }
            }
        }
    }

    #[test]
    fn a_key_answers_a_question_at_once() {
        let mut rt = asked(|_| (), (1280., 800.), 100);
        for (name, open, answers) in QUESTIONS {
            for key in answers.iter().chain(&["dismiss", "Escape"]) {
                if SILENT.contains(key) {
                    continue;
                }
                ask(&mut rt, open);
                let before = outcome(&rt.state);
                if *key == "Escape" {
                    stroke(&mut rt, Key::Escape);
                } else {
                    rt.update(|s, tx| s.steady.tab_to(tx, *key, true));
                    rt.frame(0.016);
                    stroke(&mut rt, Key::Enter);
                }
                assert_ne!(outcome(&rt.state), before, "{name}: {key}");
            }
        }
    }

    #[test]
    fn a_question_with_other_words_has_to_be_read_again() {
        let mut rt = asked(|s| s.open(Dialog::Overwrite), (1280., 800.), 100);
        read(&mut rt);
        rt.update(|s, _| {
            s.files.held_save = Some(crate::app::HeldSave {
                conflict: Conflict::Changed,
                with_capture: false,
                switch_held: false,
            });
        });
        rt.frame(0.016);
        let at = rt.find("cancel").unwrap();
        click(&mut rt, at);
        assert_eq!(rt.state.dialog, Dialog::Overwrite);
        read(&mut rt);
        click(&mut rt, at);
        assert_eq!(rt.state.dialog, Dialog::None);
    }

    /// Two quick clicks anywhere on the button that brings a question up.
    fn double_click(open: fn(&mut State), button: &str, question: Dialog) {
        for (size, scale) in [
            ((1280., 768.), 100),
            ((860., 560.), 100),
            ((860., 560.), 150),
        ] {
            let mut rt = asked(|_| (), size, scale);
            for (x, y) in [(0.2, 0.1), (0.8, 0.1), (0.5, 0.5), (0.2, 0.9), (0.8, 0.9)] {
                ask(&mut rt, open);
                read(&mut rt);
                let [left, top, w, h] = rect(&rt, button);
                let at = (left + w * x, top + h * y);
                click(&mut rt, at);
                let before = outcome(&rt.state);
                assert_eq!(rt.state.dialog, question, "{size:?}, {scale}%");
                click(&mut rt, at);
                click(&mut rt, at);
                assert_eq!(outcome(&rt.state), before, "{size:?}, {scale}% at {x}, {y}");
            }
        }
    }
    #[test]
    fn a_double_click_on_save_replaces_no_preset() {
        let taken = |s: &mut State| {
            s.files.presets = vec!["Broadcast".into()];
            s.open(Dialog::Save);
            s.files.name = TextEdit::new("Broadcast");
        };
        double_click(taken, "submit-name", Dialog::Overwrite);
    }
    #[test]
    fn a_double_click_on_start_audio_starts_nothing() {
        double_click(|s| open_scene(s, "devices"), "choose-start", Dialog::Start);
    }

    #[test]
    fn a_refused_midi_target_says_why_once() {
        let told = |rt: &Runtime<State>, words: &str| {
            let all = rt.elements().into_iter();
            all.filter(|e| e.text.as_deref() == Some(words)).count()
        };
        let mut rt = asked(
            |s| {
                mapped(s);
                let first = s.mapping_rows()[0].key.clone();
                s.edit_mapping(first);
            },
            (1280., 800.),
            100,
        );
        const REASON: &str = "This control sends note messages, which cannot set a value.";
        rt.update(|s, _| s.fail(REASON));
        rt.frame(0.016);
        assert_eq!(told(&rt, REASON), 1);
        assert!(inside(rect(&rt, "dialog-error"), rect(&rt, "dialog-Learn")));
    }

    #[test]
    fn a_screen_reader_hears_plain_words() {
        let mut wrong = vec![];
        for which in [
            Dialog::Devices,
            Dialog::OtherApps,
            Dialog::Headphones,
            Dialog::Preferences,
            Dialog::Save,
            Dialog::Start,
            Dialog::License,
            Dialog::Quarantine,
            Dialog::Updates,
            Dialog::About,
        ] {
            let rt = dialog(which, (1280., 800.), 100);
            for node in heard::heard(&rt) {
                let title = node.level.is_some() || node.kind == "Window";
                for words in std::iter::once(&node.name).chain(&node.value) {
                    let sign = ["[ ", "——", "// ", "› "].iter().any(|s| words.contains(s));
                    if sign || title && words.starts_with(char::is_lowercase) {
                        wrong.push(format!("{which:?}: {} {words:?}", node.kind));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Rune paints a ring as a box without a fill, where it would be if nothing
    /// was scrolled. Everything that it is in and that clips can cut it.
    fn whole_ring(rt: &mut Runtime<State>, at: &str, wide: f32) {
        let all = rt.elements();
        let on = all.iter().find(|e| e.focused).unwrap();
        let [x, y, w, h] = on.rect;
        let painted = rt.paint_at_scale(1.).unwrap();
        let boxes = painted.instances.iter();
        let boxes = boxes.filter(|i| i.fill == [0.; 4] && i.params[0] == wide);
        let mut boxes = boxes.map(|i| {
            let [left, top, width, height] = i.rect;
            [left - on.scrolled[0], top - on.scrolled[1], width, height]
        });
        let ring = boxes.find(|[left, top, width, height]| {
            let off = [
                left - x,
                top - y,
                left + width - x - w,
                top + height - y - h,
            ];
            off.iter().all(|by| by.abs() <= wide + 2.)
        });
        let ring = ring.unwrap_or_else(|| panic!("{at}: no ring on {:?} at {:?}", on.key, on.rect));
        let mut parent = on.parent;
        while let Some(above) = parent.map(|ix| &all[ix]) {
            let whole = !above.clips || inside(ring, above.rect);
            let cut = (&above.key, above.rect);
            assert!(whole, "{at}: {:?}, {ring:?} in {cut:?}", on.key);
            parent = above.parent;
        }
    }

    #[test]
    fn every_focus_ring_is_drawn_whole() {
        // What the arrow keys go through, and how many there are at least.
        let shows: [(&str, (f32, f32), &[&str], usize); 5] = [
            ("studio", (1280., 768.), &["input-", "output-"], 16),
            ("studio", (533., 400.), &["input-", "output-"], 16),
            ("channels", (860., 560.), &["channel-"], 4),
            ("asio-copy", (533., 400.), &["phones-"], 7),
            ("about", (533., 400.), &[], 0),
        ];
        let check = |scene: &str, size, rows: &[&str], least, strong| {
            let at = format!("{scene} {size:?} {strong}");
            let mut rt = device::tests::show(scene, move |s| s.contrast = strong, (100, size));
            let wide = if strong { 3. } else { 2. };
            let mut seen = std::collections::HashSet::new();
            let mut next = |rt: &mut Runtime<State>, key| {
                stroke(rt, key);
                rt.frame(1.);
                let all = rt.elements();
                let on = all.into_iter().find(|e| e.focused).unwrap();
                let key = on.key.unwrap();
                let new = seen.insert(key.clone());
                // A text field has a caret and no ring.
                if new && !key.starts_with("field-") {
                    whole_ring(rt, &at, wide);
                }
                (new, key)
            };
            let mut found = 0;
            while let (true, on) = next(&mut rt, Key::Tab) {
                if rows.iter().any(|row| on.starts_with(row)) {
                    found += 1;
                    for key in [Key::Right, Key::Down, Key::Left, Key::Up] {
                        while next(&mut rt, key.clone()).0 {
                            found += 1;
                        }
                    }
                }
            }
            assert!(found >= least, "{at}: {found} rows");
        };
        std::thread::scope(|threads| {
            for (scene, size, rows, least) in shows {
                for strong in [false, true] {
                    threads.spawn(move || check(scene, size, rows, least, strong));
                }
            }
        });
    }

    #[test]
    fn a_title_that_is_cut_short_can_be_read_in_full() {
        // Narrower than the window can be: there the title goes before the dashes.
        let rt = dialog(Dialog::PartialSave, (400., 400.), 150);
        let all = rt.elements();
        let title = all
            .iter()
            .find(|e| e.role == "heading" && e.path.contains("dialog-"));
        let title = title.unwrap();
        let words = (title.text.as_ref(), title.help.as_ref());
        assert!(words.0.is_some() && words.0 == words.1, "{words:?}");
    }

    #[test]
    fn the_lights_of_the_boot_screen_are_stronger_with_more_contrast() {
        let boot = |s: &State, _: &mut Cx<State>| {
            let _contrast = ContrastScope::enter(s.contrast);
            opening(s, None, 860., 560.)
        };
        for (strong, off) in [(false, EDGE), (true, MUTED)] {
            let rt = show(boot, (860., 560.), move |s| s.contrast = strong);
            let lights = rt
                .elements()
                .into_iter()
                .filter(|e| e.rect[2..] == [8., 8.]);
            let lights: Vec<_> = lights.filter_map(|e| e.border_color).collect();
            assert_eq!(lights, [ORANGE, off]);
        }
    }

    #[test]
    fn every_foot_has_the_same_room() {
        let ends: [(&str, fn(&mut State), &str, &str); 5] = [
            ("Quit", |s| s.open(Dialog::Quit), "", "save-quit"),
            (
                "Devices",
                |s| open_scene(s, "devices"),
                "offline",
                "choose-start",
            ),
            (
                "MatchChannels",
                |s| open_scene(s, "channels"),
                "channels-cancel",
                "channels-apply",
            ),
            (
                "Headphones",
                |s| {
                    open_scene(s, "headphones");
                    s.session.running = false;
                },
                "phones-close",
                "phones-start",
            ),
            ("Save", |s| s.open(Dialog::Save), "", "submit-name"),
        ];
        for (name, open, first, last) in ends {
            let rt = asked(open, (1280., 800.), 100);
            let [x, y, w, h] = rect(&rt, &format!("dialog-{name}"));
            let [left, top, width, height] = rect(&rt, last);
            let room = [x + w - left - width, y + h - top - height];
            assert_eq!(room, [EDGE_SPACE + 1., 15.], "{name}");
            if !first.is_empty() {
                let page = rt.elements().into_iter();
                let mut page = page.filter(|e| e.key.as_deref() == Some(PAGE));
                let x = page.next().map_or(x + 1., |page| page.rect[0]);
                assert_eq!(rect(&rt, first)[0] - x, EDGE_SPACE, "{name}");
            }
        }
    }

    #[test]
    fn the_answer_that_changes_nothing_comes_first_and_the_one_asked_for_last() {
        let answers: [(Dialog, &[&str]); 11] = [
            (Dialog::Block, &["cancel", "block-plugin"]),
            (Dialog::Save, &["cancel", "submit-name"]),
            (Dialog::Rename, &["cancel", "submit-name"]),
            (Dialog::Delete, &["cancel", "delete-preset"]),
            (Dialog::Overwrite, &["cancel", "overwrite"]),
            (Dialog::PartialSave, &["cancel", "save-partial"]),
            (Dialog::PartialEdit, &["cancel", "edit-partial"]),
            (Dialog::OpenOffline, &["cancel", "open-stopped"]),
            (Dialog::Discard, &["cancel", "discard", "save-changes"]),
            (Dialog::Quit, &["cancel", "keep-tray", "exit", "save-quit"]),
            (Dialog::Start, &["cancel", "start-monitor"]),
        ];
        for (size, scale) in SMALL.into_iter().chain([((1280., 800.), 100)]) {
            for (which, keys) in answers {
                let rt = dialog(which, size, scale);
                let case = format!("{which:?} at {size:?}, {scale}%");
                let pane = rect(&rt, &format!("dialog-{which:?}"));
                let text = rect(&rt, "dialog-scroll");
                assert!(text[3] > 40., "{case}: the text has no room, {text:?}");
                let rects: Vec<_> = keys.iter().map(|key| rect(&rt, key)).collect();
                for (key, r) in keys.iter().zip(&rects) {
                    assert!(inside(*r, pane), "{case}: {key} {r:?} in {pane:?}");
                    assert!(r[1] >= text[1] + text[3], "{case}: {key} is over the text");
                }
                for pair in rects.windows(2) {
                    let ([x, y, w, h], next) = (pair[0], pair[1]);
                    assert!(
                        next[0] >= x + w || next[1] >= y + h,
                        "{case}: {pair:?} are out of order"
                    );
                }
            }
        }
    }

    #[test]
    fn a_long_error_leaves_the_answers_in_reach() {
        for (size, scale) in SMALL {
            let mut rt = dialog(Dialog::Save, size, scale);
            rt.update(|s, _| s.fail("The preset folder is not available. ".repeat(12)));
            rt.frame(0.032);
            rt.frame(0.048);
            let pane = rect(&rt, "dialog-Save");
            for key in ["dialog-error", "cancel", "submit-name"] {
                let r = rect(&rt, key);
                assert!(inside(r, pane), "{size:?}: {key} {r:?} in {pane:?}");
            }
        }
    }

    #[test]
    fn all_of_a_toggle_switches_it() {
        let mut rt = dialog(Dialog::Preferences, (1280., 800.), 100);
        let before = rt.state.minimap;
        let [x, y, w, h] = rect(&rt, "minimap");
        assert!(w > 400. && h >= 24.);
        for (press, expected) in [(x + 3., !before), (x + w - 3., before)] {
            rt.pointer_down(press, y + h / 2.);
            rt.pointer_up(press, y + h / 2.);
            rt.frame(0.016);
            assert_eq!(rt.state.minimap, expected);
        }
        let issues = crate::ui::heard::audit(&rt);
        assert!(issues.is_empty(), "{:?}", issues.first());
    }

    #[test]
    fn the_start_up_screen_says_what_it_waits_for_and_can_be_left() {
        for size in [(533., 400.), (1280., 800.)] {
            let rt = show(
                |s, cx| {
                    let (w, h) = cx.window_size();
                    opening(s, None, w, h)
                },
                size,
                |_| (),
            );
            let issues = crate::ui::heard::audit(&rt);
            assert!(issues.is_empty(), "{:?}", issues.first());
            let window = [0., 0., size.0, size.1];
            let quit = rect(&rt, "cancel-startup");
            assert!(inside(quit, window) && quit[2] >= 24. && quit[3] >= 24.);
            let status = rt.elements().into_iter().find(|e| e.role == "status");
            let status = status.unwrap();
            assert_eq!(status.text.as_deref(), Some("Opening the audio engine…"));
            assert!(inside(status.rect, window), "{:?}", status.rect);
        }
    }

    #[test]
    fn a_stray_key_does_not_stop_the_audio_while_a_patch_opens() {
        use crate::app::AfterSave;
        for size in [(533., 400.), (1280., 800.)] {
            let mut rt = show(
                |s, cx| {
                    let (w, h) = cx.window_size();
                    el().size(w, h).child(loading(s, w, h))
                },
                size,
                // State::stop drops this first, so it shows a stop without an engine.
                |s| s.files.after_save = Some(AfterSave::Quit),
            );
            let issues = crate::ui::heard::audit(&rt);
            assert!(issues.is_empty(), "{:?}", issues.first());
            let focus = rt.elements().into_iter().find(|e| e.focused);
            assert_eq!(focus.unwrap().key.as_deref(), Some("loading-message"));
            for key in [Key::Enter, Key::Text(" ".into()), Key::Escape] {
                stroke(&mut rt, key);
                assert!(rt.state.files.after_save.is_some());
            }
            assert!(inside(rect(&rt, "cancel-load"), rect(&rt, "loading")));
            read(&mut rt);
            let (x, y) = rt.find("cancel-load").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.016);
            assert!(rt.state.files.after_save.is_none());
        }
    }
}
