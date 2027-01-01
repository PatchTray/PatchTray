//! The MIDI panel in the sidebar and the mapping dialog.
//!
//! The panel lists mappings and devices. Everything that takes more than one
//! step happens in the dialog: choosing a target, the settings of a mapping, and
//! every confirmation. Learning itself has a bar at the foot of the window.

use super::*;
use crate::mapping::{
    self, Binding, Continuous, Device, Edit, Key, MessageKind, Mode, Phase, Row, Status, Transform,
};
use crate::midi_control::MAX_BINDINGS;
use crate::parameters;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

pub(super) mod bar;

const START: &str = "midi-start";
const CANCEL: &str = "midi-cancel";
const DONE: &str = "midi-done";
const LEARN: &str = "midi-learn";
const RETRY: &str = "midi-retry";
/// In the settings of a mapping: what starts learning.
const RELEARN: &str = "midi-relearn";
const MORE_LIKE_IT: &str = "midi-more";
/// What says what learning is at.
const SESSION: &str = "midi-state";
/// In the settings of a mapping: what is wrong with it, and which control it is.
const PROBLEM: &str = "midi-problem";
const CONTROL: &str = "midi-control";
const FILTER: &str = "field-midi-filter";
const PAGE_FILTER: &str = "field-midi-page-filter";
/// Mappings that need no search.
const FEW: usize = 4;
/// What a focus ring takes around its control, at its widest.
const RING: f32 = 4.;

// ------------------------------------------------------------------- Shared

/// The two places of the lists, as their keys begin. The panel still stands
/// behind the dialog while that shows them, and no key may be there twice.
const PANEL: &str = "midi";
const PAGE: &str = "midi-page";

/// Words of ours as they are drawn, for `a11y_value` to say them as they are.
pub(super) fn drawn(words: &str) -> String {
    words.replace("lug-in", "lugin").replace(" dB", " db")
}

/// Sentences of ours.
pub(super) fn say(words: impl AsRef<str>) -> El {
    let words = words.as_ref();
    para(drawn(words)).a11y_value(words)
}

/// The same, announced when it comes up: at once as an "alert", or in turn as a
/// "status". Unlike a plain text, one with such a role has a name.
pub(super) fn announced(role: &'static str, words: impl AsRef<str>) -> El {
    let words = words.as_ref();
    para(drawn(words)).label(words).role(role)
}

fn alert(words: impl AsRef<str>) -> El {
    announced("alert", words).color(DANGER)
}

/// `title ————`, with a count at the right.
fn counted(title: &str, count: El) -> El {
    section(title).w_full().child(spacer()).child(count)
}

/// Rows between hairlines, as in the list of plug-ins.
fn lines(rows: impl IntoIterator<Item = El>) -> El {
    let rows = rows.into_iter();
    col()
        .w_full()
        .border_sides([0., 0., 1., 0.], border_color(LINE))
        .children(rows.map(|row| row.border_sides([1., 0., 0., 0.], border_color(LINE))))
}

/// What a press on `button` does in the dialog. The second click of the double
/// click that brought its step up is no press on it: see `waits`.
fn guarded(button: El, action: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let key = button.key_ref().unwrap_or_default().to_owned();
    button.on_press(dialogs::answer(key, action))
}

/// The same, and then moves focus to the control that `focus` names, because
/// the pressed one may be gone.
fn then(
    button: El,
    focus: impl Fn(&State) -> String + 'static,
    action: impl Fn(&mut State) + 'static,
) -> El {
    guarded(button, move |s, tx| {
        action(s);
        let ring = tx.by_keys();
        focus_in_view(tx, focus(s), &[], ring);
    })
}

/// Focus on one control, whatever came of the press.
fn on(key: &'static str) -> impl Fn(&State) -> String {
    move |_| key.to_owned()
}

/// Where a learn that was started in the settings leads back to, however it ends.
fn origin(s: &State) -> String {
    let view = &s.midi.learn.view;
    let from = view.editing.as_ref().and(view.from);
    lists_or(s, from.unwrap_or(DONE))
}

fn nothing(_: &mut State) {}

fn tone(status: Status) -> Color {
    match status {
        Status::Active => GREEN,
        Status::Disabled => MUTED,
        Status::DeviceOffline => ORANGE,
        Status::Problem => DANGER,
    }
}

/// The control of a mapping without its device, for example "cc 21 · ch 1".
fn wire(binding: &Binding) -> String {
    let kind = match binding.message.kind {
        MessageKind::ChannelPressure => "pressure",
        MessageKind::ProgramChange => "program",
        kind => kind.label(),
    };
    let number = binding.message.number;
    let number = number.map_or_else(String::new, |number| format!(" {number}"));
    let channel = binding
        .channel
        .map_or_else(|| "any ch".to_owned(), |channel| format!("ch {channel}"));
    format!("{}{number} · {channel}", kind.to_lowercase())
}

/// The device a mapping listens to, as its row names it.
fn device_name(binding: &Binding) -> &str {
    match binding.device_name.trim() {
        "" => "Unnamed device",
        name => name,
    }
}

/// What a mapping needs, or nothing while it works or is switched off.
fn complaint(row: &Row) -> Option<&'static str> {
    let fine = matches!(row.status, Status::Active | Status::Disabled);
    (!fine).then(|| row.status.label())
}

/// Whether a search finds the row: by what `mapping` knows of it, and by every
/// word it shows. The dot between control and channel can be left out.
fn is_match(row: &Row, search: &str) -> bool {
    let search = search.trim().to_lowercase();
    let shows = |binding: &Binding| {
        let wire = wire(binding);
        let mut shown = vec![wire.replace(" ·", ""), wire, device_name(binding).into()];
        shown.extend(complaint(row).map(str::to_owned));
        shown
            .iter()
            .any(|text| text.to_lowercase().contains(&search))
    };
    row.matches(&search) || row.binding.as_ref().is_some_and(shows)
}

// -------------------------------------------------------------------- Panel

/// `pad` is from the edge of the sidebar to all that it says, and `h` the height
/// it has for this.
pub(super) fn panel(s: &State, pad: f32, h: f32) -> El {
    let rows = s.mapping_rows();
    let problems = mapping::general_problems(&s.editor.graph, &s.midi.monitor);
    let devices = mapping::devices(&s.editor.graph, &s.midi.inputs, &s.midi.monitor);
    let (word, ink) = summary(s, &rows, !problems.is_empty(), &devices);
    let head = row()
        .w_full()
        .h(40.)
        .shrink_by(0.)
        .pl(pad)
        // Clear of the way out, which the sidebar has on its edge over every view.
        .pr(20.)
        .gap(8.)
        .center_y()
        .child(sidebar::headline("MIDI"))
        .child(spacer())
        .child(
            flag(word, ink)
                .shrink_by(0.)
                .a11y_value(format!("MIDI: {word}")),
        );
    // For a note that keeps sounding. It may not wait behind a list, so it is
    // part of the head.
    let panic = row().w_full().shrink_by(0.).px(pad).pb(10.).child(
        button("midi-panic", "All notes off", State::panic_midi)
            .landmark_entry()
            .help("Stops notes that keep sounding."),
    );
    let (place, space) = (&s.midi.list, 2. * pad);
    let lists = col()
        .w_full()
        .gap(24.)
        .child(mappings(s, PANEL, rows, problems))
        .child(sources(s, PANEL, devices))
        .on_layout_any(place.measure(space));
    let list = scroll("midi-panel")
        // Room for the focus ring of a control that Tab scrolls to.
        .scroll_margin(RING)
        .padding(pad)
        .chain_scroll_offset(place.follow(h))
        // It opens at its top.
        .on_mount(|s: &mut State, _: &mut Tx| s.midi.list = Default::default())
        .child(
            col()
                .w_full()
                .shrink_by(0.)
                .min_h(place.held(h) - space)
                .child(lists),
        );
    // The head stays while the rest scrolls, however little room is left.
    col()
        .w_full()
        .grow(1.)
        .min_h(0.)
        .child(head)
        .child(panic)
        .child(rule())
        .child(list)
}

/// What the head says about all of it: first what needs attention.
fn summary(s: &State, rows: &[Row], problem: bool, devices: &[Device]) -> (&'static str, Color) {
    let any = |status| rows.iter().any(|row| row.status == status);
    // No mapping speaks for a device that only a cable uses.
    let offline = any(Status::DeviceOffline) || devices.iter().any(|device| offline(s, device));
    if s.midi.learn.phase() == Phase::Listening {
        ("Listening", ORANGE)
    } else if problem || any(Status::Problem) || devices.iter().any(|d| d.problem.is_some()) {
        ("Not working", DANGER)
    } else if !devices.iter().any(|device| connected(s, device)) {
        ("No device", if offline { ORANGE } else { MUTED })
    } else if offline {
        // Short enough for the head of the narrow panel.
        ("Offline", ORANGE)
    } else if any(Status::Active) && !s.running() {
        // The mappings are in order, but there is nothing to hear.
        ("Audio off", MUTED)
    } else if any(Status::Active) {
        ("Active", GREEN)
    } else {
        ("Idle", MUTED)
    }
}

/// The mappings of the preset. On the page of the settings, the button that adds
/// one is in the foot.
fn mappings(s: &State, at: &'static str, rows: Vec<Row>, problems: Vec<mapping::Problem>) -> El {
    let count = mono(format!("{} / {MAX_BINDINGS}", rows.len()))
        .a11y_value(format!("{} of {MAX_BINDINGS} mappings", rows.len()));
    let can_clear = !rows.is_empty() || !problems.is_empty();
    let on_page = at == PAGE;
    let mut learn = primary(LEARN, "Learn a control", State::learn_control);
    let search = if on_page { PAGE_FILTER } else { FILTER };
    let mut list = col()
        .w_full()
        .gap(12.)
        .child(counted("Mappings", count))
        .children(problems.into_iter().map(|problem| alert(problem.text)));
    if rows.is_empty() && on_page {
        list = list.child(blank("Empty", None, None));
    } else if rows.is_empty() {
        const FIRST: &str = "Move a knob or press a button on your controller to run a plug-in. \
                             Mappings are saved with the preset.";
        learn = learn.description(FIRST).help(drawn(FIRST));
        list = list.child(blank("Empty", None, Some(learn)));
    } else {
        list = list.children((!on_page).then(|| learn.w_full()));
        if rows.len() > FEW || !s.midi.filter.text.is_empty() {
            list = list.child(
                field(search, "Find a mapping", &s.midi.filter, |s| {
                    &mut s.midi.filter
                })
                .w_full(),
            );
            let visible: Vec<_> = rows
                .into_iter()
                .filter(|row| is_match(row, &s.midi.filter.text))
                .collect();
            if visible.is_empty() {
                let clear = button(format!("{at}-filter-clear"), "Clear search", nothing).on_press(
                    move |s: &mut State, tx: &mut Tx| {
                        s.midi.filter = TextEdit::new("");
                        // A short list has no field without a search. Focus would
                        // pass to the button that removes every mapping.
                        let few = s.mapping_rows().len() <= FEW;
                        let learn = if on_page { START } else { LEARN };
                        let ring = tx.by_keys();
                        focus_in_view(tx, if few { learn } else { search }, &[], ring);
                    },
                );
                let text = "No matching controls.";
                list = list.child(blank("No match", Some(text), Some(clear)));
            } else {
                list = list.children(groups(s, at, &visible));
            }
        } else {
            list = list.children(groups(s, at, &rows));
        }
    }
    list.children(can_clear.then(|| {
        button(format!("{at}-clear"), "Remove all mappings", move |s| {
            s.clear_mappings();
            s.midi.learn.view.listed = on_page;
        })
        .self_start()
        .hover_border(DANGER)
    }))
}

/// A list with nothing in it: its state, what is not there, and what to do.
fn blank(word: &str, text: Option<&str>, action: Option<El>) -> El {
    state(word, MUTED).children(text.map(say)).children(action)
}

/// The mappings under the name of their plug-in, in preset order.
fn groups(s: &State, at: &'static str, rows: &[Row]) -> Vec<El> {
    let node_of = |row: &Row| row.binding.as_ref().map(|b| b.target.node_id().to_owned());
    let mut seen = HashSet::new();
    let mut groups = Vec::new();
    for (index, first) in rows.iter().enumerate() {
        let node = node_of(first);
        if !seen.insert(node.clone()) {
            continue;
        }
        // The name is the user's own, so it keeps its case.
        let title = match &node {
            Some(_) => first.node.as_str(),
            None => "Damaged",
        };
        let head = row()
            .w_full()
            .gap(8.)
            .center_y()
            // Nothing here takes focus, so a tooltip would not do for a name
            // that is cut. It takes another line.
            .child(
                label(title)
                    .role("heading")
                    .wrap_anywhere()
                    .shrink()
                    .min_w(0.),
            )
            .child(dashes().shrink_by(0.));
        let members = rows.iter().enumerate().skip(index);
        let members = members.filter(|(_, row)| node_of(row) == node);
        let list = lines(members.map(|(index, row)| entry(at, index, row)))
            .data(steady::For::the(s.editor.patch))
            .role("list")
            .label(format!("Mappings of {title}"));
        groups.push(
            col()
                .key(format!("{at}-group-{index}"))
                .w_full()
                .gap(6.)
                .child(head)
                .child(list),
        );
    }
    groups
}

/// `control → target` and what it needs, a switch, and a button that removes it.
fn entry(at: &'static str, index: usize, item: &Row) -> El {
    let (edited, removed) = (item.key.clone(), item.key.clone());
    let on_page = at == PAGE;
    let mut about = col().grow(1.).min_w(0.).gap(2.);
    about = match &item.binding {
        Some(binding) => about
            // The arrow stays with the channel where the line breaks.
            .child(
                mono(format!(
                    "{}\u{a0}→",
                    wire(binding).replace("ch ", "ch\u{a0}")
                ))
                .wrap(),
            )
            .child(cut(label(&item.target).w_full(), &item.target))
            .child(device_or_hint(binding, item)),
        None => about.child(label("Damaged mapping").w_full().wrap()),
    };
    if let Some(word) = complaint(item) {
        about = about.child(flag(&word.to_lowercase(), tone(item.status)));
    }
    let light = match item.status {
        Status::Disabled => LED_OFF,
        status => tone(status),
    };
    let about = row()
        .key(format!("{at}-edit-{index}"))
        .role("button")
        .label(format!("{} Edit.", item.accessible_label()))
        .focusable(true)
        .grow(1.)
        .min_w(0.)
        .items_start()
        .px(4.)
        .py(8.)
        .gap(8.)
        .hover_fill(RAISED)
        .press_fill(LINE)
        .child(led(7., light).mt(4.))
        .child(about.key("about").a11y_hidden());
    let about = pressed(at, about, move |s, _| {
        s.edit_mapping(edited.clone());
        s.midi.learn.view.listed = on_page;
    });
    let mut about = in_full(about, "about/name", &item.target);
    if let Some(way) = item.pickup_in_short() {
        about = about.description(sentence(&way));
    }
    let toggle = item.binding.as_ref().map(|binding| {
        let (key, enabled) = (item.key.clone(), binding.enabled);
        let id = format!("{at}-enable-{index}");
        let toggle = switch(
            id.clone(),
            format!("Enable {}", item.title()),
            enabled,
            |_| {},
        );
        pressed(at, toggle, move |s, tx| {
            s.change_mapping(&key, Edit::Enabled(!enabled));
            // The message about it takes some of the height of the list.
            tx.scroll_into_view(id.clone());
        })
    });
    let remove = tool(
        &format!("{at}-remove-{index}"),
        &format!("Remove {}", item.title()),
        CLOSE,
        |_| {},
    );
    let remove = pressed(at, remove, move |s, _| {
        // The answer leads back here, not to settings opened earlier.
        s.cancel_learn();
        s.midi.learn.view = Default::default();
        s.remove_mapping(&removed);
        s.midi.learn.view.listed = on_page;
    });
    let line = row()
        .w_full()
        .center_y()
        .gap(if on_page { 8. } else { 2. })
        .child(about)
        .children(toggle)
        .child(remove.shrink_by(0.));
    // The row is a button, whose name says nothing of what comes and goes.
    let said = item.pickup_hint.as_ref().map(|hint| {
        el().absolute(0., 0.)
            .size(1., 1.)
            .role("status")
            .label(hint.clone())
    });
    col()
        .key(format!("{at}-row-{index}"))
        .data(steady::For::the(&item.key))
        .role("listitem")
        .w_full()
        .child(line)
        .children(said)
}

/// The device of a mapping, or which way to turn its control while that has to
/// be picked up. The device keeps its room then, so no row moves with a hint
/// that comes and goes while a knob is in hand.
fn device_or_hint(binding: &Binding, item: &Row) -> El {
    let device = label(device_name(binding))
        .font(CAPTION)
        .color(MUTED)
        .w_full()
        .wrap_anywhere();
    let Some(way) = item.pickup_in_short() else {
        return device;
    };
    let hint = label(drawn(&way))
        .font(CAPTION)
        .color(ORANGE)
        .w_full()
        .truncate()
        .help_when_truncated(way);
    col()
        .w_full()
        .child(device.opacity(0.))
        .child(hint.absolute(0., 0.))
}

/// What a press on `button` in the lists does. In the dialog it waits as every
/// other press there does.
fn pressed(at: &str, button: El, action: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    if at == PAGE {
        guarded(button, action)
    } else {
        button.on_press(action)
    }
}

/// The one line of a row that is cut where it is too long. See `in_full`.
pub(super) fn cut(name: El, full: &str) -> El {
    // For the pointer, which rests on the text and not on the row.
    name.key("name").truncate().help_when_truncated(full)
}

/// Gives `row` a tooltip with the full name while the text at `path` in it is
/// cut. The row is what takes focus, so the keyboard gets the tooltip from it.
pub(super) fn in_full(row: El, path: &str, full: &str) -> El {
    row.help_when_descendant_truncated(path, full, None)
        // The row's name has it already.
        .description("")
}

/// Whether Windows offers the device right now.
fn connected(s: &State, device: &Device) -> bool {
    let mut inputs = s.midi.inputs.iter();
    inputs.any(|input| input.available && input.identifier == device.identifier)
}

/// The light of a mapped control beside its name on a card or in the inspector,
/// and what it says in words. Green is only for one that its device can turn.
pub(super) fn mark(s: &State, node: &str, param: u32) -> (Color, &'static str) {
    let (graph, midi) = (&s.editor.graph, &s.midi);
    if mapping::is_waiting(graph, &midi.inputs, &midi.monitor, node, param) {
        (
            tone(Status::DeviceOffline),
            "Mapped to MIDI, device offline",
        )
    } else {
        (tone(Status::Active), "Mapped to MIDI")
    }
}

/// Whether the patch waits for the device, by the same rule as for a mapping.
fn offline(s: &State, device: &Device) -> bool {
    let lost = matches!(
        device.status.as_str(),
        "missing" | "disconnected" | "reconnecting"
    );
    !device.used_by.is_empty() && (lost || !connected(s, device))
}

/// The devices, and what is heard from them.
fn sources(s: &State, at: &'static str, devices: Vec<Device>) -> El {
    let count = devices.len();
    let spoken = if count == 1 { "device" } else { "devices" };
    let count = mono(count.to_string()).a11y_value(format!("{count} {spoken}"));
    let list = col()
        .w_full()
        .gap(12.)
        .child(counted("MIDI devices", count));
    if devices.is_empty() {
        // Under this title the page needs no more than the state.
        let text = (at != PAGE).then_some("No MIDI devices found.");
        return list.child(blank("No device", text, None));
    }
    let rows = devices.into_iter().enumerate();
    list.child(lines(
        rows.map(|(index, device)| source(s, at, index, device)),
    ))
}

fn source(s: &State, at: &'static str, index: usize, device: Device) -> El {
    let connected = connected(s, &device);
    let mut ports = s.editor.graph.nodes.iter();
    let on_board = ports.any(|node| {
        let port = node.midi_binding.as_ref();
        port.is_some_and(|port| port.identifier == device.identifier)
    });
    // Green is for what the patch uses. A device that only waits stays dark.
    let (light, ink) = match (&device.problem, connected, device.used_by.is_empty()) {
        (Some(_), ..) => (DANGER, DANGER),
        (None, true, false) => (GREEN, GREEN),
        (None, true, true) => (LED_OFF, MUTED),
        (None, false, _) => (ORANGE, ORANGE),
    };
    let mut about = col()
        .grow(1.)
        .min_w(0.)
        .gap(2.)
        // Whole on as many lines as it takes: see `groups`.
        .child(label(&device.name).w_full().wrap_anywhere())
        .child(flag(&device.status, ink));
    if !device.used_by.is_empty() {
        let used = format!("used by {}", device.used_by.join(" and "));
        about = about.child(
            label(&used)
                .a11y_value(sentence(&used))
                .font(CAPTION)
                .color(MUTED)
                .w_full()
                .wrap(),
        );
    }
    if let Some(problem) = &device.problem {
        about = about.child(alert(&problem.text));
    }
    let mut line = row()
        .key(format!("{at}-device-{index}"))
        .data(steady::For::the(&device.identifier))
        .w_full()
        .items_start()
        .px(4.)
        .py(8.)
        .gap(8.)
        .child(led(7., light).mt(5.))
        .child(about);
    if connected && !on_board {
        let name = format!("Add {} to the patch", device.name);
        let add = command(&format!("{at}-add-{index}"), &name, "add", nothing);
        let add = pressed(at, add, move |s, _| {
            s.add_midi(&device.identifier, &device.name)
        });
        line = line.child(
            add.shrink_by(0.)
                .help("Send its notes to a plugin.")
                .description("Send its notes to a plug-in."),
        );
    }
    line
}

// ------------------------------------------------------------------- Dialog

/// What the dialog is at. Each step has a text, `learn`, and what can be done
/// next, `actions`, which the frame keeps in sight below it.
enum Step<'a> {
    /// A change that has to be confirmed.
    Question(&'a mapping::Change),
    /// Choosing what to control: for a new mapping, or in place of the target
    /// of this one.
    Target(Option<&'a Key>),
    /// Choosing which devices to listen to. The other steps of learning are in the
    /// `bar`, while this has as many rows as there are devices.
    Sources,
    Settings(&'a Key),
    Start,
}

fn step(s: &State) -> Step<'_> {
    if let Some(change) = &s.midi.confirm {
        return Step::Question(change);
    }
    let learn = &s.midi.learn;
    match (learn.phase(), &learn.view.editing) {
        (Phase::ChoosingTarget, _) => Step::Target(None),
        (Phase::Listening | Phase::Confirming | Phase::Failed, _) => Step::Sources,
        (Phase::Idle, Some(key)) if learn.view.retargeting => Step::Target(Some(key)),
        (Phase::Idle, Some(key)) => Step::Settings(key),
        (Phase::Idle, None) => Step::Start,
    }
}

/// The text of the dialog.
pub(super) fn learn(s: &State) -> El {
    let text = match step(s) {
        // The frame starts the wait for a question.
        Step::Question(change) => return question(change),
        Step::Target(editing) => picker(s, editing),
        Step::Sources => devices_to_hear(s),
        Step::Settings(key) => settings(s, key),
        Step::Start => start(s),
    };
    text.child(waits(s))
}

/// What a question about mappings asks, and the answer that does it.
pub(super) fn asks(change: &mapping::Change) -> (&'static str, &'static str) {
    // It lists the mappings that would be replaced.
    let lines = change.question().unwrap_or_default().lines();
    let several = lines.filter(|line| line.starts_with('•')).count() > 1;
    match change.verb() {
        "Remove" => ("Remove this mapping?", "Remove"),
        "Remove all" => ("Remove all mappings?", "Remove all"),
        _ if several => ("Replace these mappings?", "Replace mappings"),
        _ => ("Replace this mapping?", "Replace mapping"),
    }
}

/// The foot of the dialog, in a pane of this width. The way out of a step is
/// alone at the left, as in the other dialogs that list things, and what the
/// step asks for is last.
pub(super) fn actions(s: &State, width: f32) -> El {
    match step(s) {
        Step::Question(change) => {
            // The next mapping takes the row that asked, and its key. Leave it,
            // or a second press would ask about that mapping as well.
            let removes = change.verb().starts_with("Remove");
            let keep = then(
                button("midi-keep", "Cancel", nothing),
                |s| lists_or(s, DONE),
                State::decline_mapping,
            )
            .autofocus()
            .on_mount(|_: &mut State, tx: &mut Tx| {
                tx.focus("midi-keep", tx.focus_visible());
            });
            // Red also for a replacement: the mapping it replaces is lost.
            let confirm = then(
                danger("midi-confirm", asks(change).1, nothing),
                move |s| lists_or(s, if removes { LEARN } else { DONE }),
                State::confirm_mapping,
            );
            dialogs::foot().children([keep, confirm].map(dialogs::large))
        }
        Step::Target(None) => dialogs::foot_with(width, Some(cancel(width))),
        Step::Target(Some(_)) => {
            let back = dialogs::reply(width, dialogs::plain, CANCEL, "Back", "back");
            let back = then(back, on(DONE), |s| {
                s.midi.learn.view.retargeting = false;
            });
            dialogs::foot_with(width, Some(back.autofocus()))
        }
        Step::Sources => {
            let (name, short) = ("Listen to these", "listen to these");
            let listen = dialogs::reply(width, dialogs::main_one, "midi-listen", name, short);
            let listen = then(listen, on(CANCEL), State::learn_from_selected);
            dialogs::foot_with(width, Some(cancel(width))).child(listen)
        }
        Step::Settings(key) => settings_actions(s, key, width),
        Step::Start => {
            let (name, short) = ("Learn a control", "learn a control");
            let start = dialogs::reply(width, dialogs::main_one, START, name, short);
            let start = then(start, on(CANCEL), State::learn_control);
            dialogs::foot_with(width, None).child(start.autofocus())
        }
    }
}

/// Where focus goes once a question is answered: to the page with the lists if
/// one of its rows asked, or else to the control `key`.
fn lists_or(s: &State, key: &str) -> String {
    let lists = s.dialog == Dialog::Learn && matches!(step(s), Step::Start);
    if lists { START } else { key }.to_owned()
}

fn page(key: &str) -> El {
    col().key(key.to_owned()).w_full().gap(16.)
}

/// The page of the settings: the lists of the sidebar, for who looks for their
/// mappings here.
fn start(s: &State) -> El {
    let problems = mapping::general_problems(&s.editor.graph, &s.midi.monitor);
    let devices = mapping::devices(&s.editor.graph, &s.midi.inputs, &s.midi.monitor);
    page("midi-idle")
        .gap(24.)
        .child(lead("MIDI control"))
        .child(sources(s, PAGE, devices))
        .child(mappings(s, PAGE, s.mapping_rows(), problems))
}

/// Starts the guard's wait with every step. A press can bring one up under the
/// pointer, and a control that is found or a device that fails brings one up by
/// itself. It also starts at its top, however far the last one was scrolled.
fn waits(s: &State) -> El {
    // What a step is about can be below its text, and in a low window out of
    // sight. Then it starts a little further down.
    let mut about = None;
    let (step, top) = match step(s) {
        Step::Question(_) => ("question".to_owned(), false),
        Step::Target(None) => {
            about = Some("midi-target-0".to_owned());
            ("target".into(), true)
        }
        // This one opens on the target in use, wherever that is.
        Step::Target(Some(_)) => {
            about = Some(target_in_use(s));
            ("retarget".into(), true)
        }
        Step::Sources => {
            about = Some("midi-source-0".to_owned());
            ("sources".into(), true)
        }
        Step::Settings(key) => {
            let wrong = row_of(s, key).is_some_and(|item| !item.problems.is_empty());
            about = Some(if wrong { PROBLEM } else { CONTROL }.to_owned());
            ("settings".into(), true)
        }
        Step::Start => ("start".into(), true),
    };
    let key = format!("midi-step-{step}");
    // It takes no room among the rows.
    el().key(key.clone())
        .absolute(0., 0.)
        .a11y_hidden()
        .on_mount(move |s: &mut State, tx: &mut Tx| {
            s.question_opened(tx);
            if let Some(about) = about.clone() {
                // A jump to the top would win over it, in whatever order they are
                // asked for.
                tx.scroll_into_view(key.clone());
                tx.scroll_into_view(about);
            } else if top {
                tx.scroll_to_instant(key.clone(), 0., 0.);
            }
        })
}

fn question(change: &mapping::Change) -> El {
    page("midi-question").child(para(change.question().unwrap_or_default()).role("alert"))
}

/// Which devices to listen to, when there are more than the engine can.
fn devices_to_hear(s: &State) -> El {
    let learn = &s.midi.learn;
    let sources = learn.sources(&s.editor.graph, &s.midi.inputs);
    let asks = learn.instruction();
    // The status has it already. A screen reader gets it once.
    let frame = state("Choose devices", ORANGE).child(
        label("Too many MIDI devices are connected")
            .font(HEAD)
            .w_full()
            .wrap()
            .a11y_hidden(),
    );
    let target = learn
        .target()
        .and_then(|target| s.editor.graph.node(target.node_id()));
    let name = target.map_or("No longer in the patch".to_owned(), |node| {
        node.name.clone()
    });
    // What it asks for comes before what it was asked for.
    let most = learn.error().map(|error| alert(error).key("midi-error"));
    page("midi-session")
        // One status line for assistive technology.
        .child(frame.key(SESSION).role("status").label(asks))
        .child(source_list(&sources))
        .children(most)
        .child(named("Plug-in", name))
}

/// Stops learning. It has the key of the same button in the bar, so focus can
/// wait on it from step to step.
fn cancel(width: f32) -> El {
    let cancel = dialogs::reply(width, dialogs::plain, CANCEL, "Cancel", "cancel");
    then(cancel, origin, State::cancel_learn).autofocus()
}

fn source_list(sources: &[mapping::SourceOption]) -> El {
    let options = sources.iter().enumerate().map(|(index, source)| {
        let identifier = source.identifier.clone();
        let mark = if source.selected { "[ x ]" } else { "[   ]" };
        let mut name = source.name.clone();
        if source.in_use {
            name = format!("{name} (already in use)");
        }
        let option = row()
            .key(format!("midi-source-{index}"))
            .data(steady::For::the(&source.identifier))
            .role("checkbox")
            .label(name.clone())
            .checked(source.selected)
            .w_full()
            .h(34.)
            .px(4.)
            .gap(10.)
            .items_center()
            .child(
                mono(mark)
                    .color(if source.selected { ORANGE } else { MUTED })
                    .a11y_hidden(),
            )
            .child(
                cut(label(name.clone()), &name)
                    .grow(1.)
                    .min_w(0.)
                    .a11y_hidden(),
            );
        let option = in_full(option, "name", &name);
        if source.available {
            // The guard knows a row by what it holds. Its key is only its place.
            let holds = identifier.clone();
            option
                .focusable(true)
                .hover_fill(RAISED)
                .on_press(dialogs::answer(holds, move |s, _| {
                    s.toggle_learn_source(&identifier)
                }))
        } else {
            option.off(true)
        }
    });
    lines(options)
        .role("group")
        .label("MIDI devices to listen to")
}

/// What can be controlled of one plug-in, in the order of the list.
fn offered(s: &State, node: &str) -> Vec<mapping::TargetOption> {
    let mut options = mapping::targets(&s.editor.graph, &s.midi.params);
    options.retain(|option| option.target.node_id() == node);
    options
}

/// The row of the target that the mapping has now, or the way back while the
/// list does not have it: the plug-in's parameters can still be loading.
fn target_in_use(s: &State) -> String {
    let find = || {
        let key = s.midi.learn.view.editing.as_ref()?;
        let index = mapping::position(&s.editor.graph, key)?;
        let target = s.mapping_rows().into_iter().nth(index)?.binding?.target;
        let options = offered(s, target.node_id());
        options.iter().position(|option| option.target == target)
    };
    find().map_or(CANCEL.to_owned(), |index| format!("midi-target-{index}"))
}

/// Chooses what to control: for a new mapping, or in place of the target of
/// the mapping `editing`.
fn picker(s: &State, editing: Option<&Key>) -> El {
    let graph = &s.editor.graph;
    let plugins = graph.nodes.iter().filter(|node| node.kind == Kind::Plugin);
    let plugins: Vec<_> = plugins.collect();
    let rows = s.mapping_rows();
    let edited = editing
        .and_then(|key| mapping::position(graph, key))
        .and_then(|index| rows.get(index)?.binding.as_ref());

    let chosen = s.midi.learn.view.node.as_deref();
    let chosen = chosen.or_else(|| Some(edited?.target.node_id()));
    let chosen = plugins
        .iter()
        .find(|node| Some(node.id.as_str()) == chosen)
        .or(plugins.first());

    let body = page("midi-picker");
    let Some(chosen) = chosen else {
        return body.child(lamp("no effect in the patch", MUTED));
    };

    let mut body = body.child(match edited {
        Some(_) => intro(
            "Choose a new target",
            "Its settings go back to the defaults.",
        ),
        None => lead("Choose what to control"),
    });
    if plugins.len() > 1 {
        let nodes = plugins.iter().map(|node| {
            let id = node.id.clone();
            let cell = segment(
                format!("midi-node-{id}"),
                &node.name,
                node.id == chosen.id,
                nothing,
            )
            // The name is the user's own, so it is read as it was typed.
            .label(&node.name);
            guarded(cell, move |s, _| {
                s.midi.learn.view.node = Some(id.clone());
            })
        });
        body = body.child(
            col()
                .w_full()
                .gap(6.)
                .child(tiny("plugin").a11y_hidden())
                .child(
                    segmented("Plug-in", nodes)
                        .focus_group_active(format!("midi-node-{}", chosen.id)),
                ),
        );
    } else {
        body = body.child(named("Plug-in", chosen.name.clone()));
    }
    body = body.children(loading(s, &chosen.id));

    let targets = offered(s, &chosen.id);
    let current = targets
        .iter()
        .position(|option| edited.is_some_and(|binding| binding.target == option.target));
    let options = targets.into_iter().enumerate().map(|(index, option)| {
        let used = rows.iter().find_map(|row| {
            let binding = row.binding.as_ref()?;
            (binding.target == option.target).then(|| (row.source.clone(), wire(binding)))
        });
        let is_current = current == Some(index);
        let kind = if option.continuous { "range" } else { "switch" };
        let name = match &used {
            Some((source, _)) => format!("{}, {kind}, mapped to {source}", option.name),
            None => format!("{}, {kind}", option.name),
        };
        let detail = match &used {
            _ if is_current => flag("current", ORANGE),
            Some((_, wire)) => mono(format!("{wire} →")),
            None => mono(kind).color(DIM),
        };
        let line = row()
            .key(format!("midi-target-{index}"))
            .data(steady::For::the(format!("{:?}", option.target)))
            .role("option")
            .label(name)
            .a11y_selected(is_current)
            .focusable(true)
            .w_full()
            .h(34.)
            .px(4.)
            .gap(12.)
            .items_center()
            .hover_fill(RAISED)
            .press_fill(LINE)
            .child(
                cut(label(&option.name), &option.name)
                    .grow(1.)
                    .min_w(0.)
                    .a11y_hidden(),
            )
            .child(detail.shrink_by(0.).a11y_hidden());
        let line = in_full(line, "name", &option.name);
        // Opening on this list starts at the target in use, or at the top.
        let line = if is_current || (edited.is_none() && index == 0) {
            line.autofocus()
        } else {
            line
        };
        let target = option.target;
        let (editing, holds) = (editing.cloned(), format!("{target:?}"));
        line.on_press(dialogs::answer(holds, move |s, tx| {
            let focus = if let Some(key) = &editing {
                s.retarget_mapping(key, target.clone());
                DONE
            } else {
                s.learn_target(target.clone());
                CANCEL
            };
            let ring = tx.by_keys();
            focus_in_view(tx, focus, &[], ring);
        }))
    });
    body.child(
        lines(options)
            // A new list per plug-in, so that focus starts at its top.
            .key(format!("midi-targets-{}", chosen.id))
            .role("listbox")
            .label(format!("Controls of {}", chosen.name))
            .focus_group()
            .focus_group_active(format!("midi-target-{}", current.unwrap_or(0))),
    )
}

/// Why a plug-in's parameters are not in the list, or `None` if they are.
fn loading(s: &State, node: &str) -> Option<El> {
    if s.midi.params.contains_key(node) {
        return None;
    }
    // The state in a few words, and what a screen reader hears when it comes up.
    let waits = |state, says: &str| {
        let flag = flag(state, MUTED).w_full().wrap();
        flag.label(says.to_owned()).role("status")
    };
    Some(match s.params.phase(node) {
        parameters::Phase::Failed => {
            let error = s
                .params
                .error(node)
                .unwrap_or("The plug-in did not answer.");
            announced(
                "status",
                format!("The parameters could not be loaded. {error}"),
            )
        }
        parameters::Phase::Idle if !s.running() => waits(
            "parameters need running audio",
            "Start audio to list the parameters. Bypass and mute always work.",
        ),
        _ => waits("loading parameters", "Loading the parameters…"),
    })
}

// ----------------------------------------------------------------- Settings

/// The mapping as the list shows it, while it is in the patch.
fn row_of(s: &State, key: &Key) -> Option<Row> {
    let index = mapping::position(&s.editor.graph, key)?;
    s.mapping_rows().into_iter().nth(index)
}

fn settings_actions(s: &State, key: &Key, width: f32) -> El {
    let plain = |key, name, short| dialogs::reply(width, dialogs::plain, key, name, short);
    let done = dialogs::reply(width, dialogs::main_one, DONE, "Done", "done");
    let done = then(done, |s| lists_or(s, LEARN), State::leave_mapping)
        .default_button()
        .on_mount(|s: &mut State, tx: &mut Tx| {
            // After learning, what started it.
            let from = s.midi.learn.view.from.take();
            tx.focus(from.unwrap_or(DONE), tx.focus_visible());
        });
    let Some(item) = row_of(s, key) else {
        return dialogs::foot_with(width, None).child(done);
    };
    let key = key.clone();
    let remove = then(
        plain("midi-remove", "Remove", "remove"),
        on("midi-keep"),
        move |s| s.remove_mapping(&key),
    );
    let foot = dialogs::foot_with(width, Some(remove));
    if item.binding.is_none() {
        return foot.child(done);
    }
    let more = then(
        plain(MORE_LIKE_IT, "Learn another", "learn"),
        on(CANCEL),
        |s| {
            s.midi.learn.view.from = Some(MORE_LIKE_IT);
            s.learn_control();
        },
    );
    foot.child(more).child(done)
}

fn settings(s: &State, key: &Key) -> El {
    let body = page("midi-settings");
    let Some(item) = row_of(s, key) else {
        return body.child(lamp("no longer in the patch", MUTED));
    };
    let problems = item.problems.iter().enumerate().map(|(index, problem)| {
        let alert = alert(&problem.text);
        if index == 0 {
            alert.key(PROBLEM)
        } else {
            alert
        }
    });
    let Some(binding) = &item.binding else {
        return body
            .child(
                row().gap(8.).center_y().child(led(7., DANGER)).child(
                    flag("damaged mapping", DANGER)
                        .role("heading")
                        .label("Damaged mapping"),
                ),
            )
            .children(problems);
    };

    let (relearn, enabled) = (key.clone(), binding.enabled);
    let mut body = body
        .child(lamp(item.status.label(), tone(item.status)))
        .children(problems);
    let mapping = settings_part(
        "Mapping",
        [
            setting(
                "Target",
                item.title(),
                then(
                    button("midi-retarget", "Change", nothing),
                    target_in_use,
                    |s| {
                        let view = &mut s.midi.learn.view;
                        view.retargeting = true;
                        // Not the plug-in that was looked at the last time.
                        view.node = None;
                    },
                )
                .label("Change target"),
            ),
            setting(
                "Control",
                item.source.clone(),
                then(
                    button(RELEARN, "Learn again", nothing),
                    // The bar, unless it cannot be learned.
                    |s| if s.learning() { CANCEL } else { RELEARN }.to_owned(),
                    move |s| {
                        s.relearn_mapping(&relearn);
                        let learn = &mut s.midi.learn;
                        learn.view.from = learn.is_active().then_some(RELEARN);
                    },
                ),
            )
            .key(CONTROL),
            edits(
                key,
                "midi-enabled",
                "Enabled",
                "Turn this off to keep the mapping without letting it change anything.",
                enabled,
                Edit::Enabled,
            ),
        ],
    );
    body = body.child(mapping);
    if let Some(hint) = &item.pickup_hint {
        // In as few words as its row in the list has it. A screen reader gets them all.
        let way = item.pickup_in_short();
        let waits = way.map_or("waiting".into(), |way| format!("waiting, {way}"));
        let waits = flag(&waits, ORANGE).w_full().wrap();
        body = body.child(waits.label(hint.clone()).role("status"));
    }
    if item.also_routed {
        let twice = "may react twice: also on a MIDI cable";
        body = body.child(flag(twice, ORANGE).w_full().wrap());
    }
    let mut rows = match binding.transform {
        Transform::Continuous(settings) => continuous(key, binding.modes(), settings, &item),
        Transform::Discrete(behavior) => vec![choice(
            "midi-behavior",
            "Behavior",
            binding.behaviors().into_iter().map(|option| {
                let edit = Edit::Behavior(option);
                (option.label().to_owned(), option == behavior, edit)
            }),
            key,
        )],
    };
    let channels = (0..=16u8).map(|channel| {
        let channel = (channel > 0).then_some(channel);
        let name = channel.map_or("Any".to_owned(), |channel| channel.to_string());
        (name, channel == binding.channel, Edit::Channel(channel))
    });
    rows.push(choice("midi-channel", "MIDI channel", channels, key));
    body.child(settings_part("Response", rows))
}

/// A name under the small label that says what it is of.
fn named(name: &str, value: impl Into<String>) -> El {
    let caption = tiny(drawn(name)).text_case(TextCase::Lowercase);
    col()
        .w_full()
        .min_w(0.)
        .gap(FACT_GAP)
        .child(caption.a11y_value(name))
        .child(label(value).w_full().wrap())
}

/// A label over what it is set to, with a control on the right.
fn setting(name: &str, set: String, control: El) -> El {
    row()
        .w_full()
        .gap(12.)
        .items_center()
        .child(named(name, set).w(0.).grow(1.))
        .child(control.shrink_by(0.))
}

/// A switch that edits the mapping `key`.
fn edits(key: &Key, id: &str, name: &str, about: &str, on: bool, edit: fn(bool) -> Edit) -> El {
    let key = key.clone();
    guarded(toggle(id, name, about, on, nothing), move |s, _| {
        s.change_mapping(&key, edit(!on))
    })
}

/// One option out of a few.
fn choice(
    id: &str,
    name: &str,
    options: impl IntoIterator<Item = (String, bool, Edit)>,
    key: &Key,
) -> El {
    let options: Vec<_> = options.into_iter().collect();
    let chosen = options.iter().position(|(_, selected, _)| *selected);
    let options = options.into_iter().enumerate();
    let options = options.map(|(index, (name, selected, edit))| {
        let key = key.clone();
        let cell = segment(format!("{id}-{index}"), name.as_str(), selected, nothing);
        guarded(cell.label(name), move |s, _| {
            if !selected {
                s.change_mapping(&key, edit.clone());
            }
        })
    });
    col()
        .w_full()
        .gap(6.)
        .child(tiny(name.to_lowercase()).a11y_hidden())
        .child(
            segmented(name, options)
                .key(id.to_owned())
                .focus_group_active(format!("{id}-{}", chosen.unwrap_or(0))),
        )
}

fn continuous(key: &Key, modes: &[Mode], settings: Continuous, item: &Row) -> Vec<El> {
    let Continuous {
        mode,
        pickup,
        invert,
        min,
        max,
        sensitivity,
    } = settings;
    let mut rows = Vec::new();
    if modes.len() > 1 {
        let options = modes.iter().map(|&option| {
            let edit = Edit::Mode(option);
            (option.label().to_owned(), option == mode, edit)
        });
        rows.push(choice("midi-mode", "Mode", options, key));
    }
    if mode == Mode::Absolute {
        rows.push(edits(
            key,
            "midi-pickup",
            "Pick up without a jump",
            "Prevents jumps: the value stays put until the control passes it. Turn off for immediate response.",
            pickup,
            Edit::Pickup,
        ));
    } else {
        // Hundredths, which add up exactly.
        let current = (sensitivity * 100.).round() as i32;
        rows.push(stepper(
            key,
            "midi-sensitivity",
            "Sensitivity",
            format!("{sensitivity:.2}% per step"),
            [-50, -10, 10, 50].map(|step| {
                let next = (current + step).clamp(1, 400);
                let edit = Edit::Sensitivity(f64::from(next) / 100.);
                (
                    format!("{:+.1}", f64::from(step) / 100.),
                    next != current,
                    edit,
                )
            }),
        ));
    }
    rows.push(edits(
        key,
        "midi-invert",
        "Reverse the direction",
        "Reverses the direction of travel. The control's minimum sets the maximum of what it runs.",
        invert,
        Edit::Invert,
    ));

    let (low, high) = ((min * 100.).round() as i32, (max * 100.).round() as i32);
    let percent = |value: i32| f64::from(value) / 100.;
    let steps = [-10, -1, 1, 10];
    let minimum = steps.map(|step| {
        let next = (low + step).clamp(0, (high - 1).max(0));
        let edit = Edit::Range {
            min: percent(next),
            max,
        };
        (format!("{step:+}"), next != low, edit)
    });
    let maximum = steps.map(|step| {
        let next = (high + step).clamp((low + 1).min(100), 100);
        let edit = Edit::Range {
            min,
            max: percent(next),
        };
        (format!("{step:+}"), next != high, edit)
    });
    rows.push(stepper(
        key,
        "midi-minimum",
        "Minimum",
        format!("{low}%"),
        minimum,
    ));
    rows.push(stepper(
        key,
        "midi-maximum",
        "Maximum",
        format!("{high}%"),
        maximum,
    ));
    // What the two rows above it are percentages of.
    rows.extend(item.plain_range.as_ref().map(|r| named("0% to 100%", r)));
    rows
}

/// A number with buttons that change it by a fixed amount.
fn stepper(key: &Key, id: &str, name: &str, value: String, steps: [(String, bool, Edit); 4]) -> El {
    let shown = mono(value.clone())
        .color(INK)
        .role("status")
        .label(format!("{name} {value}"));
    let mut buttons = steps.into_iter().enumerate().map(|(index, step)| {
        let (text, possible, edit) = step;
        let key = key.clone();
        let button = control(format!("{id}-{index}"), format!("{name} {text}"), nothing)
            .w(46.)
            .shrink_by(0.)
            .px(0.)
            .child(mono(text).group_color(INK).a11y_hidden());
        // It keeps focus at the limit, so that the keyboard does not lose it.
        guarded(button, move |s, _| {
            if possible {
                s.change_mapping(&key, edit.clone());
            }
        })
        .pending(!possible)
    });
    let (first, second) = (buttons.next(), buttons.next());
    // In a narrow dialog the steps go under the name, and then on two lines.
    let steps = row()
        .max_w_full()
        .flex_wrap()
        .justify_end()
        .gap(4.)
        .items_center()
        .children(first)
        .children(second)
        .child(el().w(124.).shrink_by(0.).center().child(shown))
        .children(buttons);
    row()
        // Which rows there are depends on the mode.
        .key(id.to_owned())
        .w_full()
        .flex_wrap()
        .gap(4.)
        .items_center()
        .role("group")
        .label(name.to_owned())
        .child(mono(name.to_lowercase()).shrink_by(0.).a11y_hidden())
        .child(spacer())
        .child(steps)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::mapping::Behavior;
    use crate::{graph::Graph, pages::fixture, state::MidiInputDescriptor};
    use rune::{App, AppSpec, ElementInfo, Env, KeyEvent, Mods, Runtime};
    use serde_json::{json, Value};
    use std::time::{Duration, Instant};

    mod learning;

    /// A message goes after five seconds, and what is around it moves. On a busy
    /// machine that is in the middle of a test, so here one stays until something
    /// clears it, or a test sets its end to now.
    pub(in crate::ui) fn poll(s: &mut State, time: f64, tx: &mut Tx) -> bool {
        let now = Instant::now();
        if let Some(end) = s.notice_expiry.as_mut().filter(|end| **end > now) {
            *end = now + Duration::from_secs(3600);
        }
        s.poll(time, tx)
    }

    fn app(scene: impl Fn(&mut State) + 'static, w: f32, h: f32) -> App<State> {
        App::new(AppSpec {
            poll: Some(poll),
            on_key: Some(State::key_down),
            ..AppSpec::new(
                "PatchTray MIDI tests",
                (w, h),
                State::default,
                crate::ui::view,
            )
        })
        .init(move || {
            let mut s = State::default();
            scene(&mut s);
            s
        })
        // As `app::run` does it.
        .on_focus(|s, focused, _| {
            if !focused {
                s.cancel_learn();
            }
        })
    }

    fn driver(scene: impl Fn(&mut State) + 'static, w: f32, h: f32) -> Runtime<State> {
        let mut rt = app(scene, w, h)
            .on_key_capture(State::key_first)
            .headless_runtime((w, h), Env::new(true, 1.));
        rt.frame(0.);
        rt.frame(0.016);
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

    fn click(rt: &mut Runtime<State>, x: f32, y: f32) {
        // No question takes a click before it can have been read.
        rt.frame(0.016);
        rt.frame(0.6);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
        rt.frame(0.016);
    }

    /// Brings a control of a long list into view, as the wheel would.
    fn show(rt: &mut Runtime<State>, key: &str) {
        rt.update(|_, tx| tx.scroll_into_view(key.to_owned()));
        rt.frame(0.016);
        rt.frame(0.016);
    }

    /// Presses the middle of a control, which must be there to be pressed.
    #[track_caller]
    fn press(rt: &mut Runtime<State>, key: &str) {
        let control = find(rt, key);
        let [x, y, w, h] = control.rect;
        let (x, y) = (x + w / 2., y + h / 2.);
        let [left, top, width, height] = control.visible;
        assert!(
            (left..left + width).contains(&x) && (top..top + height).contains(&y),
            "'{key}' is out of sight"
        );
        click(rt, x, y);
    }

    fn stroke(rt: &mut Runtime<State>, key: rune::Key) {
        rt.key(KeyEvent {
            key,
            mods: Mods::default(),
        });
        rt.frame(0.016);
        rt.frame(0.016);
    }

    fn tab(rt: &mut Runtime<State>, shift: bool) {
        rt.key(KeyEvent {
            key: rune::Key::Tab,
            mods: Mods {
                shift,
                ..Mods::default()
            },
        });
        rt.frame(0.016);
        rt.frame(0.016);
    }

    fn change(rt: &mut Runtime<State>, edit: impl FnOnce(&mut State)) {
        rt.update(|s, tx| s.comes(tx, edit));
        rt.frame(0.016);
        rt.frame(0.016);
    }

    /// The same view in another window. Starting it again would take longer.
    fn resize(rt: &mut Runtime<State>, size: (f32, f32), scale: u32) {
        rt.set_viewport(size, 1.);
        change(rt, |s| s.settings.preferences.ui_scale = scale as _);
    }

    /// Whether all of it can be seen.
    fn whole(e: &ElementInfo) -> bool {
        e.rect[2] > 0. && (0..4).all(|i| (e.rect[i] - e.visible[i]).abs() < 0.6)
    }

    fn inside([x, y, w, h]: [f32; 4], [left, top, width, height]: [f32; 4]) -> bool {
        x >= left - 0.1
            && y >= top - 0.1
            && x + w <= left + width + 0.1
            && y + h <= top + height + 0.1
    }

    fn head(rt: &Runtime<State>) -> String {
        let mut names = crate::ui::heard::names(rt).into_iter();
        names.find(|name| name.starts_with("MIDI: ")).unwrap()
    }

    fn focused(rt: &Runtime<State>) -> String {
        let element = rt.elements().into_iter().find(|e| e.focused);
        element.and_then(|e| e.key).unwrap_or_default().to_string()
    }

    fn input(identifier: &str, name: &str) -> MidiInputDescriptor {
        MidiInputDescriptor {
            identifier: identifier.into(),
            name: name.into(),
            protocol: "midi1".into(),
            available: true,
        }
    }

    fn record(id: &str, device: [&str; 2], message: Value, target: Value) -> Value {
        let transform = if target["type"] == "node_param" {
            json!({ "mode": "absolute", "pickup": true, "invert": false, "min": 0.0, "max": 1.0,
                "sensitivity": 1.0 })
        } else {
            json!({ "behavior": "toggle" })
        };
        json!({ "id": id, "enabled": true,
            "source": { "device_identifier": device[0], "protocol": "midi1",
                "device_name": device[1] },
            "match": { "channel": 1, "message": message },
            "transform": transform, "target": target })
    }

    /// A plug-in with ten controls, all on pages that are saved, and the MIDI view
    /// beside it.
    fn unmapped(s: &mut State) {
        let pages = json!([[0, 3, 6, 9, 1, 2], [4, 5, 7, 8, -1, -1]]);
        fixture::open_with(s, 10, json!({ "paramPages": pages }));
        s.dismiss();
        s.inspector = false;
        s.sidebar = true;
        s.mapping_panel();
        s.midi.inputs = vec![input("a", "Launch Control XL"), input("b", "Keystep 37")];
    }

    fn with_records(s: &mut State, records: impl Fn(&str) -> Value) {
        unmapped(s);
        let mut document = s.editor.graph.to_json();
        let node = s.pages.node.clone();
        document["midi_control_bindings"] = records(&node);
        s.editor.load(Graph::from_json(&document).unwrap());
    }

    fn records(node: &str) -> Vec<Value> {
        let param = |id: u32| json!({ "type": "node_param", "node_id": node, "param_id": id });
        let (here, gone) = (["a", "Launch Control XL"], ["z", "NanoKONTROL2 Studio"]);
        let mut disabled = record(
            "3",
            here,
            json!({ "kind": "note", "number": 60 }),
            json!({
            "type": "node_action", "node_id": node, "action": "bypass" }),
        );
        disabled["enabled"] = json!(false);
        vec![
            record("1", here, json!({ "kind": "cc", "number": 21 }), param(0)),
            record("2", gone, json!({ "kind": "pitch_bend" }), param(3)),
            disabled,
            json!({ "id": "4", "source": {} }),
        ]
    }

    /// One mapping of each state: active, offline, disabled and damaged.
    fn mapped(s: &mut State) {
        with_records(s, |node| records(node).into());
    }

    fn key_of(s: &State, index: usize) -> Key {
        s.mapping_rows()[index].key.clone()
    }

    fn settings_of(index: usize) -> impl Fn(&mut State) {
        move |s| {
            mapped(s);
            s.edit_mapping(key_of(s, index));
        }
    }

    /// An engine event of the learn session, which must have an effect.
    fn hear(s: &mut State, kind: u32, message: &str) {
        let reaction = s.midi.learn.event(kind, message);
        assert!(!matches!(reaction, mapping::Reaction::Ignored));
    }

    fn listen(s: &mut State) {
        mapped(s);
        engine_listens(s);
    }

    /// What the engine makes of a request to listen. There is none here.
    fn engine_listens(s: &mut State) {
        s.midi.learn = Default::default();
        let target = mapping::Target::param(s.pages.node.clone(), 6);
        let started = s
            .midi
            .learn
            .start(target, &s.editor.graph, &s.midi.params)
            .unwrap();
        assert!(matches!(started, mapping::Command::Start { .. }));
        hear(s, 26, r#"{"token":1,"state":"capturing_source"}"#);
        s.open(Dialog::Learn);
    }

    /// A control of the first device is moved while the bar listens.
    fn turn(s: &mut State, cc: u32) {
        let heard = json!({ "token": 1, "device_identifier": "a",
            "device_name": "Launch Control XL", "protocol": "midi1", "channel": 1,
            "message": { "kind": "cc", "number": cc }, "settled": true });
        hear(s, 27, &heard.to_string());
    }

    fn found(s: &mut State) {
        listen(s);
        turn(s, 33);
    }

    /// The control that was found has a mapping, so it asks before replacing it.
    fn taken(s: &mut State) {
        listen(s);
        turn(s, 21);
        s.accept_learned();
        assert!(s.midi.confirm.is_some());
    }

    /// The control that was found cannot be used: the plug-in's parameters are
    /// still loading.
    fn refused(s: &mut State) {
        found(s);
        s.midi.params.clear();
        s.accept_learned();
        assert!(s.midi.learn.error().is_some());
    }

    fn crowded(s: &mut State) {
        listen(s);
        s.midi.inputs = (0..20)
            .map(|i| input(&format!("d{i}"), &format!("Controller {i}")))
            .collect();
        let error = json!({ "token": 1, "state": "error", "error_code": "capacity" });
        hear(s, 26, &error.to_string());
    }

    type Scene = fn(&mut State);
    /// The settings, open on the page with the lists.
    fn paged(s: &mut State) {
        mapped(s);
        s.open(Dialog::Learn);
    }

    /// Learning that nobody stopped.
    fn ended(s: &mut State) {
        listen(s);
        assert!(s.on_midi(26, r#"{"token":1,"state":"expired"}"#));
    }

    /// Another target for a mapping, which already has one.
    fn swapping(s: &mut State) {
        settings_of(0)(s);
        let rows = s.mapping_rows();
        let taken = rows[1].binding.as_ref().unwrap().target.clone();
        s.change_mapping(&key_of(s, 0), Edit::Target(taken));
        assert!(s.midi.confirm.is_some());
    }

    /// The steps that the bar has.
    const LEARNING: [&str; 5] = ["listening", "found", "ended", "refused", "replacing"];

    const STATES: [(&str, Scene); 22] = [
        ("bare", |s| {
            unmapped(s);
            s.midi.inputs.clear();
        }),
        ("unmapped", unmapped),
        ("mapped", mapped),
        ("filtered", |s| {
            // A damaged mapping would stay in the list.
            with_records(s, |node| records(node)[..3].into());
            s.midi.filter = TextEdit::new("nothing like it");
        }),
        ("busy", |s| {
            mapped(s);
            let states = json!({ "sources": [
                { "identifier": "a", "state": "connected", "reference_reasons": ["enabled_binding"] },
                { "identifier": "b", "state": "error", "error_code": "MIDI-02" }] });
            s.midi
                .monitor
                .event(20, &states.to_string(), Instant::now());
            let waits = json!({ "binding_id": "1", "pickup_wait_count": 2,
                "controller_norm": 0.2, "target_norm": 0.5 });
            // The hint goes after two seconds. This one stays, however slow the
            // test runs.
            let later = Instant::now() + Duration::from_secs(3600);
            s.midi.monitor.event(29, &waits.to_string(), later);
        }),
        ("picker", |s| {
            mapped(s);
            s.learn_control();
        }),
        ("listening", listen),
        ("found", found),
        ("crowded", crowded),
        ("continuous", |s| settings_of(0)(s)),
        ("discrete", |s| settings_of(2)(s)),
        ("damaged", |s| settings_of(3)(s)),
        ("removing", |s| {
            mapped(s);
            let key = key_of(s, 0);
            s.remove_mapping(&key);
        }),
        ("retarget", |s| {
            settings_of(0)(s);
            s.midi.learn.view.retargeting = true;
        }),
        ("replacing", taken),
        ("swapping", swapping),
        ("refused", refused),
        ("relative", |s| {
            settings_of(0)(s);
            let key = key_of(s, 0);
            s.change_mapping(&key, Edit::Mode(Mode::RelativeTwosComplement));
        }),
        ("page", paged),
        ("empty page", |s| {
            unmapped(s);
            s.midi.inputs.clear();
            s.open(Dialog::Learn);
        }),
        ("ended", ended),
        // The device of this one is not there.
        ("offline", |s| settings_of(1)(s)),
    ];

    #[track_caller]
    fn state(name: &str) -> Scene {
        let found = STATES.iter().find(|(state, _)| *state == name);
        found.unwrap_or_else(|| panic!("no state '{name}'")).1
    }

    fn fits(w: f32, h: f32, scale: u32) {
        let mut problems = Vec::new();
        for (name, scene) in STATES {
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
    fn every_state_fits_the_narrow_panel() {
        fits(760., 500., 100);
    }

    #[test]
    fn every_state_fits_a_small_window() {
        fits(533., 400., 100);
    }

    #[test]
    fn every_state_fits_at_a_larger_scale() {
        fits(1280., 768., 150);
    }

    #[test]
    fn a_mapping_is_removed_from_the_list_once_confirmed() {
        let mut rt = driver(mapped, 1280., 800.);
        assert_eq!(rt.state.mapping_rows().len(), 4);
        press(&mut rt, "midi-remove-1");
        // It asks first, and the answer that keeps the mapping has focus.
        assert_eq!(rt.state.dialog, Dialog::Learn);
        assert_eq!(rt.state.mapping_rows().len(), 4);
        assert_eq!(focused(&rt), "midi-keep");
        press(&mut rt, "midi-keep");
        assert_eq!(rt.state.dialog, Dialog::None);
        assert_eq!(rt.state.mapping_rows().len(), 4);

        let titles = |rt: &Runtime<State>| -> Vec<String> {
            let rows = rt.state.mapping_rows();
            rows.iter().map(Row::accessible_label).collect()
        };
        let mut kept = titles(&rt);
        kept.remove(1);
        press(&mut rt, "midi-remove-1");
        press(&mut rt, "midi-confirm");
        assert_eq!(rt.state.dialog, Dialog::None);
        assert_eq!(titles(&rt), kept);
    }

    #[test]
    fn removing_from_the_list_does_not_lead_to_settings_opened_earlier() {
        let mut rt = driver(settings_of(0), 1280., 800.);
        press(&mut rt, "midi-done");
        assert_eq!(rt.state.dialog, Dialog::None);
        press(&mut rt, "midi-remove-2");
        press(&mut rt, "midi-keep");
        assert_eq!(rt.state.dialog, Dialog::None);
    }

    #[test]
    fn the_head_says_what_needs_attention_first() {
        let word = |scene: Scene| {
            let mut s = State::default();
            scene(&mut s);
            let rows = s.mapping_rows();
            let problem = !mapping::general_problems(&s.editor.graph, &s.midi.monitor).is_empty();
            let devices = mapping::devices(&s.editor.graph, &s.midi.inputs, &s.midi.monitor);
            summary(&s, &rows, problem, &devices).0
        };
        let healthy: Scene = |s| with_records(s, |node| json!([records(node)[0]]));
        let offline: Scene = |s| with_records(s, |node| json!(records(node)[..2]));
        assert_eq!(word(|s| unmapped(s)), "Idle");
        assert_eq!(word(STATES[0].1), "No device");
        // The mappings are in order either way. Nothing sounds without audio.
        assert_eq!(word(healthy), "Audio off");
        let live: Scene = |s| {
            with_records(s, |node| json!([records(node)[0]]));
            s.session.running = true;
        };
        assert_eq!(word(live), "Active");
        assert_eq!(word(offline), "Offline");
        assert_eq!(word(mapped), "Not working");
        assert_eq!(word(listen), "Listening");
    }

    #[test]
    fn a_damaged_mapping_is_a_heading_of_its_dialog() {
        let rt = driver(settings_of(3), 1280., 800.);
        let all = rt.elements();
        let mut heads = all.iter().filter(|e| e.role == "heading");
        assert!(heads.any(|e| e.label.as_deref() == Some("Damaged mapping")));
    }

    #[test]
    fn a_search_without_a_match_can_be_cleared() {
        let mut rt = driver(STATES[3].1, 1280., 800.);
        assert!(rt.find("midi-edit-0").is_none());
        press(&mut rt, "midi-filter-clear");
        assert!(rt.find("midi-edit-0").is_some());
        assert!(rt.state.midi.filter.text.is_empty());
    }

    // ------------------------------------------------------- What is in sight

    /// The windows, and the interface sizes in them, from roomy to the least.
    const SIZES: [((f32, f32), u32); 11] = [
        ((1280., 1400.), 100),
        ((1280., 768.), 100),
        ((1280., 768.), 150),
        ((1024., 640.), 100),
        ((760., 500.), 100),
        ((533., 400.), 100),
        ((860., 560.), 150),
        ((760., 500.), 150),
        ((640., 480.), 150),
        ((533., 400.), 125),
        ((533., 400.), 150),
    ];

    /// `mappings` mappings of one device, and `devices` devices.
    fn many(s: &mut State, mappings: usize, devices: usize) {
        with_records(s, |node| {
            let records = (0..mappings).map(|i| {
                let target = json!({ "type": "node_param", "node_id": node, "param_id": i % 10 });
                let message = json!({ "kind": "cc", "number": i });
                record(&i.to_string(), ["d0", "Launch Control XL"], message, target)
            });
            records.collect::<Vec<_>>().into()
        });
        s.midi.inputs = (0..devices)
            .map(|i| input(&format!("d{i}"), &format!("Controller {i}")))
            .collect();
    }

    #[test]
    fn all_notes_off_is_in_sight_whatever_the_panel_holds() {
        all_notes_off_is_in_sight_with(&[(0, 0), (4, 2)]);
    }

    #[test]
    #[ignore = "the same with more and with a full list, which takes half a minute"]
    fn all_notes_off_is_in_sight_whatever_the_panel_holds_everywhere() {
        all_notes_off_is_in_sight_with(&[(0, 0), (1, 2), (4, 2), (5, 0), (MAX_BINDINGS, 20)]);
    }

    fn all_notes_off_is_in_sight_with(held: &[(usize, usize)]) {
        let mut narrow = false;
        for &(mappings, devices) in held {
            let mut rt = driver(move |s| many(s, mappings, devices), 1280., 800.);
            for ((w, h), scale) in SIZES {
                resize(&mut rt, (w, h), scale);
                // A notice takes some of the height, as do the sections above.
                let long = "The device is gone. ".repeat(6);
                for (message, open) in [("", false), ("", true), (&long, false), (&long, true)] {
                    change(&mut rt, |s| {
                        s.message = message.to_owned();
                        s.telemetry = open;
                        s.faders = Some(open);
                    });
                    let at = format!("{w}x{h} at {scale}%, {mappings} and {devices}, {open}");
                    let (button, view) = (find(&rt, "midi-panic"), find(&rt, "view"));
                    let zoom = scale as f32 / 100.;
                    narrow |= (view.rect[2] / zoom - 236.).abs() < 1.;
                    assert!(whole(&button), "{at}: {:?}", button.visible);
                    assert!(inside(button.rect, view.rect), "{at}: {:?}", button.rect);
                    assert!(inside(button.rect, [0., 0., w, h]), "{at}");
                    assert_eq!(button.label.as_deref(), Some("All notes off"));
                    assert!(button.rect[2] >= 24. && button.rect[3] >= 24., "{at}");
                }
            }
        }
        assert!(narrow, "the narrow panel was never shown");
    }

    #[test]
    fn a_long_list_of_devices_leaves_the_answers_in_sight() {
        for ((w, h), scale) in SIZES {
            let rt = driver(
                move |s| {
                    crowded(s);
                    s.settings.preferences.ui_scale = scale as _;
                },
                w,
                h,
            );
            let at = format!("{w}x{h} at {scale}%");
            assert_eq!(focused(&rt), CANCEL, "{at}");
            assert!(whole(&find(&rt, CANCEL)), "{at}: where focus starts");
            assert!(whole(&find(&rt, "midi-listen")), "{at}: the answer to give");
            // Not because it went past the list to get to them.
            let list = find(&rt, "midi-source-0");
            assert!(whole(&list), "{at}: the devices are out of sight");
        }
    }

    /// The windows of the brief, down to the least there is.
    const WINDOWS: [((f32, f32), u32); 4] = [
        ((1280., 768.), 100),
        ((860., 560.), 100),
        ((533., 400.), 100),
        ((533., 400.), 150),
    ];

    /// Not only its tabs and its answers: what it is about, as well.
    #[test]
    fn every_step_opens_on_what_it_is_about() {
        for (name, about) in [
            ("crowded", "midi-source-0"),
            ("continuous", CONTROL),
            ("offline", CONTROL),
            ("damaged", PROBLEM),
            // The target in use.
            ("retarget", "midi-target-0"),
        ] {
            for ((w, h), scale) in WINDOWS {
                let scene = state(name);
                let mut rt = driver(
                    move |s| {
                        scene(s);
                        s.settings.preferences.ui_scale = scale as _;
                    },
                    w,
                    h,
                );
                // It gets there in a moment.
                rt.frame(0.3);
                rt.frame(0.3);
                let e = find(&rt, about);
                let at = format!("{name}, {w}x{h} at {scale}%");
                assert!(whole(&e), "{at}: {:?} of {:?}", e.visible, e.rect);
            }
        }
    }

    /// The foot of the dialog keeps every way on in sight, whatever is above.
    #[test]
    fn each_step_ends_in_a_foot() {
        each_step_ends_in_a_foot_in(&WINDOWS);
    }

    #[test]
    #[ignore = "the same in every window, which takes more than half a minute"]
    fn each_step_ends_in_a_foot_everywhere() {
        each_step_ends_in_a_foot_in(&SIZES);
    }

    fn each_step_ends_in_a_foot_in(sizes: &[((f32, f32), u32)]) {
        for (name, keys) in [
            ("picker", &[CANCEL][..]),
            ("crowded", &[CANCEL, "midi-listen"]),
            ("page", &[START]),
            ("continuous", &["midi-remove", "midi-more", DONE]),
            ("damaged", &["midi-remove", DONE]),
            ("removing", &["midi-keep", "midi-confirm"]),
            ("swapping", &["midi-keep", "midi-confirm"]),
            ("retarget", &[CANCEL]),
        ] {
            let mut rt = driver(state(name), 1280., 1400.);
            for &(size, scale) in sizes {
                resize(&mut rt, size, scale);
                let text = find(&rt, "dialog-scroll").rect;
                for key in keys {
                    let at = format!("{name}, {key}, {size:?} at {scale}%");
                    let answer = find(&rt, key);
                    assert!(whole(&answer), "{at}: {:?}", answer.visible);
                    assert!(answer.rect[1] >= text[1] + text[3] - 0.1, "{at}");
                }
                if size.0 == 1280. {
                    let lines = keys.iter().map(|key| find(&rt, key).rect[1]);
                    let lines: Vec<_> = lines.collect();
                    let one = lines.iter().all(|y| (y - lines[0]).abs() < 0.1);
                    assert!(one, "{name}, {size:?} at {scale}%: {lines:?}");
                }
            }
        }
    }

    /// Tab stops at every control of the dialog, and each is whole when it does.
    #[test]
    fn whatever_has_focus_in_the_dialog_is_whole() {
        for name in ["continuous", "relative", "discrete", "crowded"] {
            let mut rt = driver(state(name), 533., 400.);
            for scale in [100, 125, 150] {
                resize(&mut rt, (533., 400.), scale);
                // Tab goes on with what is in sight, so start at the top.
                rt.update(|_, tx| {
                    tx.focus("dismiss", true);
                    tx.scroll_to_instant("dialog-scroll", 0., 0.);
                });
                rt.frame(0.016);
                let mut seen = Vec::new();
                loop {
                    tab(&mut rt, false);
                    let key = focused(&rt);
                    let e = find(&rt, &key);
                    let at = format!("{name}, {key} at {scale}%");
                    assert!(whole(&e), "{at}: {:?} of {:?}", e.visible, e.rect);
                    if seen.contains(&key) {
                        break;
                    }
                    seen.push(key);
                }
                let last = match name {
                    // Tab stops at the choice that is on, here the first channel.
                    "continuous" | "relative" | "discrete" => "midi-channel-1",
                    _ => "midi-listen",
                };
                assert!(seen.iter().any(|key| key == last), "{name}: {seen:?}");
            }
        }
    }

    #[test]
    fn states_and_captions_are_spoken_as_sentences() {
        let settings: Scene = |s| settings_of(0)(s);
        let asks: Scene = |s| {
            mapped(s);
            s.clear_mappings();
        };
        for (name, scene, words) in [
            ("unmapped", unmapped as Scene, &["Empty", "Mappings"][..]),
            ("filtered", STATES[3].1, &["No match"]),
            ("crowded", crowded, &["Choose devices", "Plug-in"]),
            ("asks", asks, &["Remove all mappings?"]),
            (
                "page",
                state("page"),
                &["MIDI control", "MIDI devices", "Mappings"],
            ),
            (
                "settings",
                settings,
                &["Target", "Control", "Mode", "MIDI channel"],
            ),
        ] {
            let rt = driver(scene, 1280., 1400.);
            let names = crate::ui::heard::names(&rt);
            for word in words {
                assert!(names.iter().any(|name| name == word), "{name}: no '{word}'");
            }
            let bracket: Vec<_> = names.iter().filter(|name| name.starts_with('[')).collect();
            assert!(bracket.is_empty(), "{name}: {bracket:?}");
        }
    }

    #[test]
    fn f6_enters_the_view_at_all_notes_off() {
        let mut rt = driver(mapped, 1280., 1000.);
        let visited: Vec<_> = (0..6)
            .map(|_| {
                stroke(&mut rt, rune::Key::Function(6));
                focused(&rt)
            })
            .collect();
        assert!(visited.iter().any(|key| key == "midi-panic"), "{visited:?}");
        // The next control is the one the view is for.
        while focused(&rt) != "midi-panic" {
            stroke(&mut rt, rune::Key::Function(6));
        }
        stroke(&mut rt, rune::Key::Tab);
        assert_eq!(focused(&rt), LEARN);
    }

    /// The ring around a focused control is drawn outside it. No list or panel
    /// may cut one of its sides off.
    #[test]
    fn focus_rings_are_drawn_whole() {
        for name in ["mapped", "continuous", "page"] {
            rings_of(name, state(name), &[(533., 400.)]);
        }
    }

    #[test]
    #[ignore = "a sweep of minutes: every state, also in a large window"]
    fn focus_rings_are_drawn_whole_everywhere() {
        for (name, scene) in STATES {
            rings_of(name, scene, &[(1280., 800.), (533., 400.)]);
        }
    }

    fn rings_of(name: &str, scene: Scene, sizes: &[(f32, f32)]) {
        let mut rt = driver(scene, 1280., 800.);
        // The dialog traps focus, and so does the bar. In the panel, start at its
        // first control.
        let (first, place) = match rt.state.dialog {
            _ if rt.state.learning() => (None, "learn-bar"),
            Dialog::Learn => (None, "dialog-Learn"),
            _ => (Some("midi-panic"), "midi-"),
        };
        for size in sizes {
            resize(&mut rt, *size, 100);
            // What had focus can be out of sight in the smaller window.
            let key = focused(&rt);
            show(&mut rt, &key);
            let at = format!("{name} {size:?}");
            rings(&mut rt, &at, first, place);
        }
    }

    /// Goes through the controls under `place` with Tab and back, from `first`
    /// or from where focus is, and checks that nothing cuts their rings.
    pub(in crate::ui) fn rings(
        rt: &mut Runtime<State>,
        at: &str,
        first: Option<&'static str>,
        place: &str,
    ) {
        // Two points wide, and one away.
        const RING: f32 = 3.;
        if let Some(first) = first {
            rt.update(move |s, tx| s.steady.tab_to(tx, first, true));
            rt.frame(0.016);
        }
        let mut seen = HashSet::new();
        // Around once, or to the end of the panel, and then back.
        let mut back = false;
        loop {
            let all = rt.elements();
            let e = all.iter().find(|e| e.focused);
            let e = e.filter(|e| e.path.contains(place));
            let Some(e) = e.filter(|e| seen.insert((back, e.path.clone()))) else {
                if back {
                    break;
                }
                back = true;
                tab(rt, true);
                continue;
            };
            let [x, y, w, h] = e.rect;
            let ring = [x - RING, y - RING, w + 2. * RING, h + 2. * RING];
            let mut parent = e.parent;
            while let Some(index) = parent {
                let above = &all[index];
                if above.clips {
                    assert!(
                        inside(ring, above.rect),
                        "{at}: {:?} cuts the ring of {:?}, {ring:?} in {:?}",
                        above.key,
                        e.key,
                        above.rect
                    );
                }
                parent = above.parent;
            }
            tab(rt, back);
        }
        assert!(!seen.is_empty(), "{at}: nothing took focus");
    }

    // ------------------------------------------------- What each control does

    fn enabled(rt: &Runtime<State>, index: usize) -> bool {
        let rows = rt.state.mapping_rows();
        rows[index].binding.as_ref().unwrap().enabled
    }

    fn kept_ids(rt: &Runtime<State>) -> Vec<String> {
        let rows = rt.state.mapping_rows();
        let ids = rows.iter().filter_map(|row| row.binding.as_ref());
        ids.map(|binding| binding.id.clone()).collect()
    }

    #[test]
    fn all_notes_off_is_sent_or_says_why_not() {
        let mut rt = driver(mapped, 1280., 800.);
        assert!(!rt.state.error && rt.state.message.is_empty());
        press(&mut rt, "midi-panic");
        // These tests have no engine, and the button must not pass over that.
        assert!(rt.state.error);
        assert!(rt.state.message.contains("audio engine is unavailable"));
    }

    #[test]
    fn learning_starts_from_the_view() {
        let mut rt = driver(mapped, 1280., 800.);
        press(&mut rt, LEARN);
        assert_eq!(rt.state.dialog, Dialog::Learn);
        assert_eq!(rt.state.midi.learn.phase(), Phase::ChoosingTarget);
        // Without an engine it cannot listen, but it has the target.
        press(&mut rt, "midi-target-0");
        let target = rt.state.midi.learn.target().cloned();
        assert!(target.is_some());
        assert_ne!(rt.state.midi.learn.phase(), Phase::ChoosingTarget);
        // The bar has it now, and leads back to the view.
        assert!(rt.state.learning());
        press(&mut rt, CANCEL);
        assert_eq!(rt.state.dialog, Dialog::None);
        assert_eq!(focused(&rt), LEARN);
    }

    #[test]
    fn accepting_a_control_maps_it() {
        let mut rt = driver(found, 1280., 800.);
        press(&mut rt, "midi-accept");
        assert_eq!(rt.state.midi.learn.phase(), Phase::Idle);
        let rows = rt.state.mapping_rows();
        assert_eq!(rows.len(), 5);
        let binding = rows[4].binding.as_ref().unwrap();
        assert_eq!(binding.message.number, Some(33));
        assert_eq!(binding.device_identifier, "a");
        let target = mapping::Target::param(rt.state.pages.node.clone(), 6);
        assert_eq!(binding.target, target);
        // Nothing is left over the window, and the message says what was done.
        assert_eq!(rt.state.dialog, Dialog::None);
        let name = format!("Mapping learned for {}.", rows[4].title());
        assert!(!rt.state.error);
        assert_eq!(rt.state.message, name);
    }

    #[test]
    fn trying_again_forgets_the_control_that_was_found() {
        let mut rt = driver(found, 1280., 800.);
        assert!(rt.state.midi.learn.candidate().is_some());
        press(&mut rt, "midi-retry");
        assert!(rt.state.midi.learn.candidate().is_none());
        assert_ne!(rt.state.midi.learn.phase(), Phase::Confirming);
        assert!(rt.state.midi.learn.is_active());
        assert_eq!(rt.state.mapping_rows().len(), 4);
        assert_eq!(focused(&rt), CANCEL);
    }

    #[test]
    fn the_devices_to_listen_to_can_be_chosen() {
        let mut rt = driver(crowded, 1280., 800.);
        let chosen = |rt: &Runtime<State>| -> Vec<bool> {
            let s = &rt.state;
            let sources = s.midi.learn.sources(&s.editor.graph, &s.midi.inputs);
            sources.iter().map(|source| source.selected).collect()
        };
        let before = chosen(&rt);
        press(&mut rt, "midi-source-0");
        let after = chosen(&rt);
        assert_eq!(after[0], !before[0]);
        assert_eq!(after[1..], before[1..]);
        press(&mut rt, "midi-listen");
        // It asked the engine again, for these. There is none in this test.
        let error = rt.state.midi.learn.error().unwrap();
        assert!(error.contains("audio engine is unavailable"), "{error}");
    }

    #[test]
    fn a_mapping_is_switched_from_the_list() {
        let mut rt = driver(mapped, 1280., 1400.);
        assert_eq!([0, 1, 2].map(|i| enabled(&rt, i)), [true, true, false]);
        press(&mut rt, "midi-enable-0");
        assert_eq!([0, 1, 2].map(|i| enabled(&rt, i)), [false, true, false]);
        press(&mut rt, "midi-enable-2");
        assert_eq!([0, 1, 2].map(|i| enabled(&rt, i)), [false, true, true]);
        press(&mut rt, "midi-enable-0");
        assert_eq!([0, 1, 2].map(|i| enabled(&rt, i)), [true, true, true]);
    }

    #[test]
    fn shared_controls_look_as_they_do_in_the_other_dialogs() {
        // The control with this key or name, and all that is in it.
        let look = |rt: &Runtime<State>, key: &str| {
            let all = rt.elements();
            let at = all.iter().position(|e| e.key.as_deref() == Some(key));
            let at = at.unwrap_or_else(|| panic!("no control '{key}'"));
            let within = |mut i: usize| loop {
                match all[i].parent {
                    Some(parent) if parent == at => return true,
                    Some(parent) => i = parent,
                    None => return false,
                }
            };
            let parts: Vec<_> = (0..all.len()).filter(|i| within(*i)).collect();
            (
                all[at].clone(),
                parts
                    .into_iter()
                    .map(|i| all[i].clone())
                    .collect::<Vec<_>>(),
            )
        };
        let boxed = |rt: &Runtime<State>, key: &str| {
            let parts = look(rt, key).1;
            let face = parts.iter().find(|e| e.rect[2..] == [44., 22.]);
            let face = face.unwrap_or_else(|| panic!("'{key}' has no box"));
            let word = parts
                .iter()
                .find(|e| matches!(e.text.as_deref(), Some("on" | "off")));
            let word = word.unwrap();
            (
                face.fill,
                face.border_color,
                word.text.clone(),
                word.text_color,
            )
        };
        let mut rt = driver(mapped, 1280., 1400.);
        let mut other = driver(|s| s.dialog = Dialog::Preferences, 1280., 800.);
        for on in [true, false] {
            if enabled(&rt, 0) != on {
                press(&mut rt, "midi-enable-0");
            }
            change(&mut other, |s| s.minimap = on);
            // Not as it looks under the pointer.
            rt.pointer_move(2., 2.);
            for _ in 0..60 {
                rt.frame(0.016);
            }
            assert_eq!(
                boxed(&rt, "midi-enable-0"),
                boxed(&other, "minimap"),
                "{on}"
            );
        }

        let mut rt = driver(settings_of(0), 1280., 1400.);
        press(&mut rt, "midi-remove");
        rt.pointer_move(2., 2.);
        let mut other = driver(|s| s.dialog = Dialog::Delete, 1280., 800.);
        for rt in [&mut rt, &mut other] {
            for _ in 0..60 {
                rt.frame(0.016);
            }
        }
        let danger = |rt: &Runtime<State>, key: &str| {
            let (control, parts) = look(rt, key);
            let ink = parts.iter().find_map(|e| e.text.as_ref().and(e.text_color));
            (control.fill, control.border_color, ink)
        };
        let red = danger(&other, "delete-preset");
        assert_eq!(danger(&rt, "midi-confirm"), red);

        // A replacement loses a mapping as well, and is as red.
        let mut rt = driver(taken, 1280., 800.);
        rt.pointer_move(2., 2.);
        for _ in 0..60 {
            rt.frame(0.016);
        }
        assert_eq!(danger(&rt, "midi-confirm"), red);
        let all = rt.elements();
        let mut words = all.iter().filter(|e| e.text_color == red.2);
        assert!(words.any(|e| e.text.as_deref() == Some("[ replace mapping ]")));
    }

    #[test]
    fn a_mapping_opens_its_settings_from_the_list() {
        let mut rt = driver(mapped, 1280., 1400.);
        let key = key_of(&rt.state, 2);
        press(&mut rt, "midi-edit-2");
        assert_eq!(rt.state.dialog, Dialog::Learn);
        assert_eq!(rt.state.midi.learn.view.editing, Some(key));
    }

    #[test]
    fn every_mapping_is_removed_after_a_question() {
        let mut rt = driver(mapped, 1280., 1400.);
        press(&mut rt, "midi-clear");
        assert!(rt.state.midi.confirm.is_some());
        assert_eq!(rt.state.mapping_rows().len(), 4);
        assert_eq!(focused(&rt), "midi-keep");
        press(&mut rt, "midi-keep");
        assert!(rt.state.midi.confirm.is_none());
        assert_eq!(rt.state.mapping_rows().len(), 4);
        press(&mut rt, "midi-clear");
        press(&mut rt, "midi-confirm");
        assert!(rt.state.mapping_rows().is_empty());
        assert_eq!(rt.state.dialog, Dialog::None);
        assert_eq!(focused(&rt), LEARN);
    }

    #[test]
    fn a_device_is_added_to_the_patch() {
        let mut rt = driver(mapped, 1280., 1400.);
        let ports = |rt: &Runtime<State>| -> Vec<String> {
            let nodes = rt.state.editor.graph.nodes.iter();
            let ports = nodes.filter_map(|node| node.midi_binding.as_ref());
            ports.map(|port| port.identifier.clone()).collect()
        };
        assert!(ports(&rt).is_empty());
        press(&mut rt, "midi-add-1");
        assert_eq!(ports(&rt), ["b"]);
    }

    /// Presses each control of a mapping's settings, with what it must change.
    #[test]
    fn every_setting_changes_its_mapping() {
        type Check = fn(&Binding) -> bool;
        fn of(b: &Binding) -> Continuous {
            match b.transform {
                Transform::Continuous(settings) => settings,
                Transform::Discrete(_) => panic!("not a range"),
            }
        }
        fn behavior(b: &Binding) -> Behavior {
            match b.transform {
                Transform::Discrete(behavior) => behavior,
                Transform::Continuous(_) => panic!("not a switch"),
            }
        }
        let knob: [(&str, Check); 10] = [
            ("midi-enabled", |b| !b.enabled),
            ("midi-pickup", |b| !of(b).pickup),
            ("midi-invert", |b| of(b).invert),
            ("midi-mode-1", |b| of(b).mode != Mode::Absolute),
            ("midi-minimum-2", |b| (of(b).min - 0.01).abs() < 1e-6),
            ("midi-minimum-3", |b| (of(b).min - 0.10).abs() < 1e-6),
            ("midi-maximum-0", |b| (of(b).max - 0.90).abs() < 1e-6),
            ("midi-maximum-1", |b| (of(b).max - 0.99).abs() < 1e-6),
            ("midi-channel-0", |b| b.channel.is_none()),
            ("midi-channel-16", |b| b.channel == Some(16)),
        ];
        let switch: [(&str, Check); 3] = [
            ("midi-enabled", |b| b.enabled),
            ("midi-behavior-1", |b| behavior(b) != Behavior::Toggle),
            ("midi-channel-2", |b| b.channel == Some(2)),
        ];
        let cases = knob.iter().map(|case| (0, case));
        for (row, (key, changed)) in cases.chain(switch.iter().map(|case| (2, case))) {
            let mut rt = driver(settings_of(row), 1280., 1400.);
            let binding = |rt: &Runtime<State>| {
                let rows = rt.state.mapping_rows();
                rows[row].binding.clone().unwrap()
            };
            assert!(!changed(&binding(&rt)), "{key} before");
            show(&mut rt, key);
            press(&mut rt, key);
            assert!(changed(&binding(&rt)), "{key} does nothing");
        }
        // The steps of a relative control.
        let mut rt = driver(settings_of(0), 1280., 1400.);
        show(&mut rt, "midi-mode-1");
        press(&mut rt, "midi-mode-1");
        let step = |rt: &Runtime<State>| {
            let rows = rt.state.mapping_rows();
            of(rows[0].binding.as_ref().unwrap()).sensitivity
        };
        for (key, expected) in [
            ("midi-sensitivity-3", 1.5),
            ("midi-sensitivity-2", 1.6),
            ("midi-sensitivity-1", 1.5),
            ("midi-sensitivity-0", 1.),
        ] {
            show(&mut rt, key);
            press(&mut rt, key);
            assert!((step(&rt) - expected).abs() < 1e-6, "{key}");
        }
    }

    /// The list opens on the target that the mapping has. To take that is no change.
    #[test]
    fn the_target_in_use_keeps_its_settings() {
        let set = |s: &mut State| {
            settings_of(0)(s);
            for edit in [
                Edit::Invert(true),
                Edit::Pickup(false),
                Edit::Range { min: 0.2, max: 0.6 },
            ] {
                s.change_mapping(&key_of(s, 0), edit);
            }
            s.clear_notice();
        };
        let mut rt = driver(set, 1280., 1000.);
        let settings = |rt: &Runtime<State>| {
            let binding = rt.state.mapping_rows()[0].binding.clone().unwrap();
            (binding.target, binding.transform)
        };
        let before = settings(&rt);
        press(&mut rt, "midi-retarget");
        let current = focused(&rt);
        assert!(current.starts_with("midi-target-"), "{current}");
        press(&mut rt, &current);
        assert_eq!(settings(&rt), before);
        assert!(!rt.state.midi.learn.view.retargeting && rt.state.message.is_empty());
        assert_eq!(focused(&rt), DONE);
        // Another one starts with the defaults, and so does the first one after that.
        for target in ["midi-target-1", current.as_str()] {
            press(&mut rt, "midi-retarget");
            press(&mut rt, target);
            let default = Transform::Continuous(mapping::Continuous::default());
            assert_eq!(settings(&rt).1, default, "{target}");
        }
        assert_eq!(settings(&rt).0, before.0);
        // The engine takes no range like this. The defaults repair it.
        change(&mut rt, |s| {
            with_records(s, |node| {
                let mut all = records(node);
                all[0]["transform"]["max"] = json!(7.);
                all.into()
            });
            s.edit_mapping(key_of(s, 0));
        });
        let row = |rt: &Runtime<State>| rt.state.mapping_rows().swap_remove(0);
        assert_eq!(row(&rt).status, Status::Problem);
        press(&mut rt, "midi-retarget");
        press(&mut rt, &current);
        assert_eq!(row(&rt).status, Status::Active);
    }

    #[test]
    fn the_settings_lead_to_every_other_step() {
        let open = || driver(settings_of(0), 1280., 1000.);
        let mut rt = open();
        press(&mut rt, "midi-retarget");
        assert!(rt.state.midi.learn.view.retargeting);
        // Mute, the last of what a plug-in offers, and then back again.
        let node = rt.state.pages.node.clone();
        let targets = mapping::targets(&rt.state.editor.graph, &rt.state.midi.params);
        let targets: Vec<_> = targets.into_iter().map(|option| option.target).collect();
        let mute = targets
            .iter()
            .position(|t| *t == mapping::Target::mute(&node));
        press(&mut rt, &format!("midi-target-{}", mute.unwrap()));
        let rows = rt.state.mapping_rows();
        let binding = rows[0].binding.as_ref().unwrap();
        assert_eq!(binding.target, mapping::Target::mute(&node));
        assert!(!rt.state.midi.learn.view.retargeting);

        let mut rt = open();
        press(&mut rt, "midi-retarget");
        press(&mut rt, CANCEL);
        assert!(!rt.state.midi.learn.view.retargeting);

        let mut rt = open();
        press(&mut rt, RELEARN);
        assert!(rt.state.midi.learn.is_active());
        assert!(rt.state.midi.learn.view.editing.is_some());

        // Learning another one leads back to them too.
        let mut rt = open();
        press(&mut rt, MORE_LIKE_IT);
        assert_eq!(rt.state.midi.learn.phase(), Phase::ChoosingTarget);
        press(&mut rt, CANCEL);
        assert_eq!(rt.state.midi.learn.phase(), Phase::Idle);
        assert!(find(&rt, "midi-settings").rect[3] > 0.);
        assert_eq!(focused(&rt), MORE_LIKE_IT);

        let mut rt = open();
        press(&mut rt, "midi-remove");
        assert!(rt.state.midi.confirm.is_some());
        assert_eq!(focused(&rt), "midi-keep");
    }

    // ---------------------------------------------------- Where focus goes on

    /// Six mappings, enough for a search, of which one is a bypass.
    fn searched(s: &mut State) {
        many(s, 5, 2);
        let mut document = s.editor.graph.to_json();
        let node = s.pages.node.clone();
        let bypass = json!({ "type": "node_action", "node_id": node, "action": "bypass" });
        let note = json!({ "kind": "note", "number": 60 });
        let list = document["midi_control_bindings"].as_array_mut().unwrap();
        list.insert(2, record("bypass", ["d1", "Keystep 37"], note, bypass));
        s.editor.load(Graph::from_json(&document).unwrap());
    }

    #[test]
    fn a_removal_leaves_the_next_mapping_alone() {
        let last: Scene = |s| many(s, 4, 2);
        let only: Scene = |s| many(s, 1, 2);
        let filtered: Scene = |s| {
            searched(s);
            s.midi.filter = TextEdit::new("bypass");
        };
        for (name, scene, button, gone) in [
            ("first", last, "midi-remove-0", "0"),
            ("last", last, "midi-remove-3", "3"),
            ("only", only, "midi-remove-0", "0"),
            // The one row that is shown is the third of the patch.
            ("filtered", filtered, "midi-remove-0", "bypass"),
        ] {
            for keys in [false, true] {
                let mut rt = driver(scene, 1280., 1400.);
                let mut expected = kept_ids(&rt);
                expected.retain(|id| id != gone);
                press(&mut rt, button);
                if keys {
                    stroke(&mut rt, rune::Key::Tab);
                    assert_eq!(focused(&rt), "midi-confirm", "{name}");
                    stroke(&mut rt, rune::Key::Enter);
                } else {
                    press(&mut rt, "midi-confirm");
                }
                assert_eq!(kept_ids(&rt), expected, "{name}");
                assert_eq!(rt.state.dialog, Dialog::None, "{name}");
                assert_eq!(focused(&rt), LEARN, "{name}");
                // Another Enter starts something new, and removes nothing.
                stroke(&mut rt, rune::Key::Enter);
                assert!(rt.state.midi.confirm.is_none(), "{name}");
                assert_eq!(kept_ids(&rt), expected, "{name}");
            }
        }
    }

    #[test]
    fn a_kept_mapping_keeps_focus_on_its_button() {
        let mut rt = driver(|s| many(s, 4, 2), 1280., 1400.);
        press(&mut rt, "midi-remove-3");
        press(&mut rt, "midi-keep");
        assert_eq!(focused(&rt), "midi-remove-3");
    }

    #[test]
    fn a_cleared_search_never_leads_to_remove_all_mappings() {
        // Three mappings are listed without a search field, six with one.
        let few: Scene = STATES[3].1;
        let more: Scene = |s| {
            searched(s);
            s.midi.filter = TextEdit::new("nothing like it");
        };
        for (scene, expected) in [(few, LEARN), (more, FILTER)] {
            for keys in [false, true] {
                let mut rt = driver(scene, 1280., 1400.);
                let count = rt.state.mapping_rows().len();
                if keys {
                    while focused(&rt) != "midi-filter-clear" {
                        stroke(&mut rt, rune::Key::Tab);
                    }
                    stroke(&mut rt, rune::Key::Enter);
                } else {
                    press(&mut rt, "midi-filter-clear");
                }
                assert_eq!(focused(&rt), expected);
                stroke(&mut rt, rune::Key::Enter);
                assert!(rt.state.midi.confirm.is_none());
                assert_eq!(rt.state.mapping_rows().len(), count);
            }
        }
    }

    #[test]
    fn emptying_the_search_by_hand_does_not_either() {
        let mut rt = driver(STATES[3].1, 1280., 1400.);
        change(&mut rt, |s| s.midi.filter = TextEdit::new("x"));
        press(&mut rt, FILTER);
        assert_eq!(focused(&rt), FILTER);
        stroke(&mut rt, rune::Key::End);
        stroke(&mut rt, rune::Key::Backspace);
        assert!(rt.state.midi.filter.text.is_empty());
        assert_ne!(focused(&rt), "midi-clear");
        stroke(&mut rt, rune::Key::Enter);
        assert!(rt.state.midi.confirm.is_none());
    }

    #[test]
    fn a_search_finds_what_a_row_shows() {
        let mut s = State::default();
        mapped(&mut s);
        let rows = s.mapping_rows();
        let hits = |search: &str| -> Vec<usize> {
            let rows = rows.iter().enumerate();
            let rows = rows.filter(|(_, row)| row.binding.is_some() && is_match(row, search));
            rows.map(|(index, _)| index).collect()
        };
        for (search, expected) in [
            // As it is drawn, whole and in part, however it is typed.
            ("cc 21 · ch 1", &[0][..]),
            ("  CC 21 ", &[0]),
            ("cc 21 ch 1", &[0]),
            ("ch 1", &[0, 1, 2]),
            ("pitch bend", &[1]),
            ("device offline", &[1]),
            // As before: the plug-in, the target, the device and its channel.
            ("channel 1", &[0, 1, 2]),
            ("bypass", &[2]),
            ("control 0", &[0]),
            ("amp", &[0, 1, 2]),
            ("nanokontrol", &[1]),
            ("", &[0, 1, 2]),
            ("ch 2", &[]),
        ] {
            assert_eq!(hits(search), expected, "{search:?}");
        }
        // A damaged mapping has nothing to search for, and stays in reach.
        assert!(is_match(&rows[3], "nothing like it"));

        // In the list as well, for every row that is drawn.
        let mut rt = driver(searched, 1280., 1400.);
        assert!(rt.find("midi-edit-5").is_some());
        change(&mut rt, |s| s.midi.filter = TextEdit::new("cc 3 · ch 1"));
        assert!(rt.find("midi-edit-0").is_some());
        assert!(rt.find("midi-edit-1").is_none());
    }

    // ---------------------------------------------------- Learning always ends

    #[test]
    fn every_way_out_of_learning_ends_it() {
        let choosing: Scene = |s| {
            mapped(s);
            s.learn_control();
        };
        type Leave = fn(&mut Runtime<State>);
        let ways: [(&str, Leave); 5] = [
            ("escape", |rt| stroke(rt, rune::Key::Escape)),
            ("a window that loses focus", |rt| {
                rt.window_focus(false);
                rt.frame(0.016);
                rt.frame(0.016);
            }),
            ("a press outside", |rt| click(rt, 6., 300.)),
            ("close", |rt| press(rt, "dismiss")),
            ("cancel", |rt| press(rt, CANCEL)),
        ];
        for (name, scene) in [
            ("choosing", choosing),
            ("listening", listen),
            ("found", found),
            ("crowded", crowded),
            ("asking", taken),
        ] {
            for (way, leave) in ways {
                let mut rt = driver(scene, 1280., 800.);
                rt.window_focus(true);
                rt.frame(0.016);
                assert!(rt.state.midi.learn.is_active(), "{name}");
                if rt.state.learning() && ["a press outside", "close"].contains(&way) {
                    // The bar has neither.
                    continue;
                }
                leave(&mut rt);
                let learn = &rt.state.midi.learn;
                assert_eq!(learn.phase(), Phase::Idle, "{name}, {way}");
                assert!(rt.state.midi.confirm.is_none(), "{name}, {way}");
                assert_eq!(rt.state.dialog, Dialog::None, "{name}, {way}");
                assert_eq!(rt.state.mapping_rows().len(), 4, "{name}, {way}");
            }
        }
    }

    /// Nobody may have looked. A dialog that closed by itself would leave the
    /// click that was meant for it to what is behind it.
    #[test]
    fn learning_that_ends_by_itself_says_so_in_its_place() {
        type End = fn(&mut State);
        let ends: [(&str, End); 3] = [
            ("time", |s| {
                assert!(s.on_midi(26, r#"{"token":1,"state":"expired"}"#));
            }),
            ("the engine", |s| {
                assert!(s.on_midi(26, r#"{"token":1,"state":"cancelled"}"#));
            }),
            ("the audio", |s| {
                s.fail("Audio disconnected. Check the devices and reconnect.");
                s.interrupt_learn();
            }),
        ];
        for (name, scene) in [
            ("listening", listen as Scene),
            ("found", found),
            ("asking", taken),
        ] {
            for (why, end) in ends {
                let at = format!("{name}, {why}");
                let mut rt = driver(scene, 1280., 800.);
                let before = (name != "asking").then(|| find(&rt, CANCEL).rect);
                change(&mut rt, end);
                assert_eq!(rt.state.dialog, Dialog::Learn, "{at}");
                assert_eq!(rt.state.midi.learn.phase(), Phase::Failed, "{at}");
                assert!(rt.state.midi.confirm.is_none(), "{at}");
                assert!(whole(&find(&rt, "midi-error")), "{at}");
                assert!(rt.find("midi-accept").is_none(), "{at}");
                // The way out is where Cancel was, and has its focus.
                let close = find(&rt, CANCEL);
                assert_eq!(close.label.as_deref(), Some("Close"), "{at}");
                if let Some(before) = before {
                    assert_eq!(close.rect[..2], before[..2], "{at}");
                }
                assert_eq!(focused(&rt), CANCEL, "{at}");
                press(&mut rt, CANCEL);
                assert_eq!(rt.state.dialog, Dialog::None, "{at}");
                assert_eq!(rt.state.mapping_rows().len(), 4, "{at}");
            }
        }
        // It can be started again from there.
        let mut rt = driver(ended, 1280., 800.);
        press(&mut rt, RETRY);
        assert!(rt.state.midi.learn.is_active());
        assert_eq!(rt.state.dialog, Dialog::Learn);
    }

    /// A key that was on its way to Cancel would press what came up under it.
    #[test]
    fn a_control_that_is_found_moves_neither_focus_nor_an_answer() {
        let mut rt = driver(listen, 1280., 800.);
        assert_eq!(focused(&rt), CANCEL);
        let cancel = find(&rt, CANCEL).rect;
        assert!(rt.find("midi-accept").is_none() && rt.find(RETRY).is_none());
        change(&mut rt, |s| turn(s, 33));
        assert_eq!(focused(&rt), CANCEL);
        let places =
            |rt: &Runtime<State>| [CANCEL, RETRY, "midi-accept"].map(|key| find(rt, key).rect);
        let before = places(&rt);
        assert_eq!(before[0], cancel);
        // Another one can come before the first is taken.
        change(&mut rt, |s| turn(s, 34));
        assert_eq!(focused(&rt), CANCEL);
        assert_eq!(places(&rt), before);
    }

    /// Tab stops once in a group, at the choice that is on.
    #[test]
    fn tab_stops_at_the_choice_that_is_on() {
        let channel: Scene = |s| {
            settings_of(0)(s);
            let key = key_of(s, 0);
            s.change_mapping(&key, Edit::Mode(Mode::RelativeBinaryOffset));
            s.change_mapping(&key, Edit::Channel(Some(5)));
        };
        let retarget: Scene = |s| {
            settings_of(1)(s);
            s.midi.learn.view.retargeting = true;
        };
        for (name, scene, on) in [
            ("settings", channel, &["midi-mode-2", "midi-channel-5"][..]),
            ("retarget", retarget, &["midi-target-3"]),
        ] {
            let mut rt = driver(scene, 1280., 1400.);
            rt.update(|s, tx| s.steady.tab_to(tx, "dismiss", true));
            rt.frame(0.016);
            let mut stops: Vec<String> = Vec::new();
            loop {
                tab(&mut rt, false);
                let key = focused(&rt);
                if stops.contains(&key) {
                    break;
                }
                stops.push(key);
            }
            for on in on {
                let group = on.rsplit_once('-').unwrap().0;
                let mut of_it = stops.clone();
                of_it.retain(|key| key.rsplit_once('-').is_some_and(|key| key.0 == group));
                assert_eq!(of_it, [*on], "{name}: {stops:?}");
            }
        }
    }

    // ----------------------------------------------- The page of the settings

    #[test]
    fn the_page_has_the_lists_of_the_view() {
        let rt = driver(paged, 1280., 1400.);
        let names = crate::ui::heard::names(&rt);
        for title in ["MIDI control", "MIDI devices", "Mappings"] {
            assert!(names.iter().any(|name| name == title), "no '{title}'");
        }
        for key in [
            "midi-page-edit-0",
            "midi-page-enable-1",
            "midi-page-remove-2",
        ] {
            assert!(whole(&find(&rt, key)), "{key}");
        }
        // The view behind it can show the same lists, and no key is there twice.
        let mut keys: Vec<_> = rt.elements().into_iter().filter_map(|e| e.key).collect();
        keys.retain(|key| key.starts_with("midi-"));
        keys.sort();
        let all = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), all);

        let empty = driver(state("empty page"), 1280., 768.);
        let names = crate::ui::heard::names(&empty);
        assert!(names.iter().any(|name| name == "Empty"), "{names:?}");
        assert!(whole(&find(&empty, START)));
    }

    #[test]
    fn what_a_row_of_the_page_opens_leads_back_to_it() {
        let mut rt = driver(paged, 1280., 1000.);
        press(&mut rt, "midi-page-edit-0");
        assert!(rt.state.midi.learn.view.editing.is_some());
        press(&mut rt, DONE);
        assert_eq!(rt.state.dialog, Dialog::Learn);
        assert!(rt.state.midi.learn.view.editing.is_none());
        assert_eq!(focused(&rt), START);

        for (answer, left) in [("midi-keep", 4), ("midi-confirm", 3)] {
            press(&mut rt, "midi-page-remove-0");
            assert_eq!(focused(&rt), "midi-keep", "{answer}");
            press(&mut rt, answer);
            assert_eq!(rt.state.mapping_rows().len(), left);
            assert_eq!(rt.state.dialog, Dialog::Learn, "{answer}");
            assert_eq!(focused(&rt), START, "{answer}");
        }

        press(&mut rt, "midi-page-enable-0");
        assert!(!rt.state.mapping_rows()[0].binding.as_ref().unwrap().enabled);
        assert_eq!(rt.state.dialog, Dialog::Learn);
        // From the view, Done still closes the dialog.
        let mut rt = driver(mapped, 1280., 1400.);
        press(&mut rt, "midi-edit-0");
        press(&mut rt, DONE);
        assert_eq!(rt.state.dialog, Dialog::None);
    }

    /// N1: a question that nobody answered is gone with its dialog.
    #[test]
    fn a_closed_dialog_leaves_nothing_for_the_next_one() {
        let mut rt = driver(state("removing"), 1280., 800.);
        change(&mut rt, |s| s.dismiss());
        assert_eq!(rt.state.dialog, Dialog::None);
        change(&mut rt, |s| s.open(Dialog::Learn));
        assert!(rt.state.midi.confirm.is_none());
        assert!(whole(&find(&rt, START)));
        assert_eq!(rt.state.mapping_rows().len(), 4);
    }

    /// As in every other dialog that asks: the question is its title, and its
    /// frame has no light.
    #[test]
    fn a_question_is_the_title_of_its_dialog() {
        for (name, title, answer) in [
            ("removing", "Remove this mapping?", "[ remove ]"),
            ("swapping", "Replace this mapping?", "[ replace mapping ]"),
        ] {
            let rt = driver(state(name), 1280., 800.);
            let all = rt.elements();
            let texts: Vec<_> = all
                .iter()
                .filter(|e| e.path.contains("dialog-Learn"))
                .filter_map(|e| e.text.as_deref())
                .collect();
            assert!(texts.contains(&title), "{name}: {texts:?}");
            assert!(texts.contains(&answer), "{name}: {texts:?}");
            assert!(!texts.contains(&"[ confirm ]"), "{name}: {texts:?}");
        }
    }

    // ------------------------------------------------- What is said about it

    /// A green light beside a knob means that the controller turns it. One whose
    /// device is away has the ink of a waiting mapping, and says so in words.
    #[test]
    fn a_control_whose_device_is_away_does_not_look_ready() {
        let shown = |s: &mut State| {
            mapped(s);
            let node = s.pages.node.clone();
            // The inspector has no sliders before.
            s.session.running = true;
            s.select(&node, false);
            s.sidebar = false;
        };
        // High enough for all the sliders of the inspector.
        let mut rt = driver(shown, 1280., 1600.);
        let node = rt.state.pages.node.clone();
        // What the knob on the card and the slider in the inspector say, and the
        // inks of the lights in both places.
        let marks = |rt: &Runtime<State>, param: u32| {
            let all = rt.elements();
            let start = format!("knob-{node}-");
            let end = format!("-{param}");
            let knob = all.iter().find(|e| {
                let key = e.key.as_deref().unwrap_or_default();
                key.starts_with(&start) && key.ends_with(&end)
            });
            let slider = find(rt, &format!("value-{param}"));
            let said = [
                knob.expect("a knob").description.clone(),
                slider.description.clone(),
            ];
            said.map(|text| {
                let text = text.unwrap_or_default().to_string();
                (text.contains("Mapped to MIDI"), text.contains("offline"))
            })
        };
        let lights = |rt: &Runtime<State>| {
            let all = rt.elements().into_iter();
            let named = all.filter(|e| e.label.as_deref() == Some("Mapped to MIDI"));
            let mut lights: Vec<_> = named.map(|e| (e.rect[1], e.fill)).collect();
            lights.sort_by(|a, b| a.0.total_cmp(&b.0));
            lights.into_iter().map(|(_, ink)| ink).collect::<Vec<_>>()
        };
        assert_eq!(marks(&rt, 0), [(true, false); 2]);
        assert_eq!(marks(&rt, 3), [(true, true); 2]);
        assert_eq!(marks(&rt, 1), [(false, false); 2]);
        assert_eq!(lights(&rt), [GREEN, ORANGE]);

        change(&mut rt, |s| {
            s.midi.inputs = vec![input("z", "NanoKONTROL2 Studio")];
        });
        assert_eq!(marks(&rt, 0), [(true, true); 2]);
        assert_eq!(marks(&rt, 3), [(true, false); 2]);
        assert_eq!(lights(&rt), [ORANGE, GREEN]);
    }

    /// Also in the narrow sidebar, which has less room at its edges.
    #[test]
    fn the_head_lines_up_with_those_of_the_other_views() {
        for (w, h) in [(1280., 768.), (533., 400.)] {
            let mut rt = driver(mapped, w, h);
            let mut left = |panel: Panel, title: &str| {
                change(&mut rt, |s| {
                    s.sidebar = true;
                    s.panel = panel;
                });
                let all = rt.elements().into_iter();
                let mut heads = all.filter(|e| !e.exiting && e.role == "heading");
                let head = heads.find(|e| e.text.as_deref() == Some(title));
                head.unwrap_or_else(|| panic!("no '{title}' at {w}")).rect[0]
            };
            assert_eq!(left(Panel::Midi, "MIDI"), left(Panel::Presets, "Presets"));
            let head = left(Panel::Midi, "MIDI");
            assert_eq!(find(&rt, "midi-panic").rect[0], head, "{w}");
            assert_eq!(find(&rt, LEARN).rect[0], head, "{w}");
        }
    }

    /// The old application writes `plugin` and `db`. A screen reader reads
    /// "plug-in" and "dB" better.
    #[test]
    fn what_is_drawn_has_the_spelling_of_the_old_application() {
        for (name, scene) in STATES {
            let rt = driver(scene, 1280., 1000.);
            for e in rt.elements() {
                // The tabs are of the frame.
                let dialog = e.path.contains("dialog-Learn") && !e.path.contains("/tab-");
                let ours = dialog || e.path.contains("midi-panel");
                let text = e.text.unwrap_or_default();
                let old = text.contains("lug-in") || text.contains(" dB");
                assert!(!ours || !old, "{name}: {text:?}");
            }
        }
    }

    #[test]
    fn the_head_does_not_call_a_failed_device_active() {
        let healthy = |s: &mut State| {
            with_records(s, |node| json!([records(node)[0]]));
            s.session.running = true;
        };
        assert_eq!(head(&driver(healthy, 1280., 800.)), "MIDI: Active");
        // Only a cable uses the second device, so no mapping reports it.
        let rt = driver(
            move |s| {
                healthy(s);
                let states = json!({ "sources": [
                    { "identifier": "a", "state": "connected",
                      "reference_reasons": ["enabled_binding"] },
                    { "identifier": "b", "state": "error", "error_code": "MIDI-02",
                      "reference_reasons": ["graph_route"] }] });
                let now = Instant::now();
                s.midi.monitor.event(20, &states.to_string(), now);
            },
            1280.,
            800.,
        );
        assert_eq!(rt.state.mapping_rows()[0].status, Status::Active);
        assert_eq!(head(&rt), "MIDI: Not working");
        let stopped = move |s: &mut State| {
            healthy(s);
            s.session.running = false;
        };
        assert_eq!(head(&driver(stopped, 1280., 800.)), "MIDI: Audio off");
    }

    #[test]
    fn the_head_does_not_pass_over_a_device_that_only_a_cable_misses() {
        // With a mapping in order, and with none at all.
        for (records, alone) in [(1, "MIDI: Active"), (0, "MIDI: Idle")] {
            let mut rt = driver(
                move |s| {
                    with_records(s, |node| self::records(node)[..records].into());
                    s.session.running = true;
                },
                1280.,
                800.,
            );
            assert_eq!(head(&rt), alone);
            for (state, word) in [
                ("missing", "MIDI: Offline"),
                ("reconnecting", "MIDI: Offline"),
                ("disconnected", "MIDI: Offline"),
                ("connected", alone),
            ] {
                let states = json!({ "sources": [{ "identifier": "b", "state": state,
                    "reference_reasons": ["graph_route"] }] });
                change(&mut rt, |s| {
                    let now = Instant::now();
                    s.midi.monitor.event(20, &states.to_string(), now);
                });
                assert_eq!(head(&rt), word, "{state}");
            }
            // Nothing in the patch waits for this one.
            let states = json!({ "sources": [{ "identifier": "b", "state": "missing" }] });
            change(&mut rt, |s| {
                let now = Instant::now();
                s.midi.monitor.event(20, &states.to_string(), now);
            });
            assert_eq!(head(&rt), alone);
        }
    }

    #[test]
    fn a_device_is_connected_only_while_it_is_there_itself() {
        // Two others are, and the third is what a mapping waits for.
        let rt = driver(mapped, 1280., 1400.);
        let device = |index: usize| {
            let all = rt.elements();
            let key = format!("midi-device-{index}");
            let mut flags = all.iter().filter(|e| e.path.contains(&key));
            let flag = flags.find(|e| e.text.as_deref().is_some_and(|t| t.starts_with("[ ")));
            let flag = flag.unwrap();
            let add = rt.find(&format!("midi-add-{index}")).is_some();
            (flag.text.clone().unwrap(), flag.text_color.unwrap(), add)
        };
        assert_eq!(device(0), ("[ available ]".into(), GREEN, true));
        assert_eq!(device(1), ("[ available ]".into(), MUTED, true));
        assert_eq!(device(2), ("[ missing ]".into(), ORANGE, false));
    }

    #[test]
    fn one_device_is_not_called_devices() {
        for (count, spoken) in [(0, "0 devices"), (1, "1 device"), (2, "2 devices")] {
            let rt = driver(move |s| many(s, 0, count), 1280., 800.);
            let names = crate::ui::heard::names(&rt);
            assert!(names.iter().any(|name| name == spoken), "{names:?}");
        }
    }

    /// A long name of a parameter and of a device, as controllers have them.
    fn long_names(s: &mut State) {
        mapped(s);
        let node = s.pages.node.clone();
        for param in s.midi.params.get_mut(&node).unwrap() {
            param.title = format!("Channel strip compressor release time {}", param.id);
        }
        for input in &mut s.midi.inputs {
            input.name = format!(
                "{} MIDI 2 (Port 1, the second one on this desk)",
                input.name
            );
        }
        let mut graph = s.editor.graph.clone();
        graph.node_mut(&node).unwrap().name = "Channel_strip_for_the_lead_vocal_take_2".into();
        s.editor.load(graph);
    }

    /// Nothing under these takes focus, so no tooltip can give the rest.
    #[test]
    fn a_long_name_without_a_tooltip_takes_more_lines() {
        for (size, scale) in SIZES {
            let mut rt = driver(long_names, size.0, size.1);
            resize(&mut rt, size, scale);
            let all = rt.elements();
            let view = find(&rt, "midi-panel").rect;
            let within = |e: &&ElementInfo| e.path.contains("midi-panel") && e.text.is_some();
            let mut names = 0;
            for e in all.iter().filter(within) {
                let text = e.text.as_deref().unwrap_or_default();
                // The dashes are there to fill the line.
                if e.path.contains("/name") || text == "————" {
                    continue;
                }
                names += usize::from(text.contains("lead_vocal") || text.contains("(Port 1"));
                let [x, _, w, _] = e.rect;
                let fits = x >= view[0] - 0.5 && x + w <= view[0] + view[2] + 0.5;
                assert!(
                    fits,
                    "{text:?} at {size:?}, {scale}%: {:?} in {view:?}",
                    e.rect
                );
                assert_eq!(e.help, None, "{text:?} at {size:?}, {scale}%");
            }
            assert!(names >= 3, "{names}");
        }
    }

    #[test]
    fn a_name_that_is_cut_is_whole_in_the_tooltip_of_its_row() {
        let name = "Channel strip compressor release time 0";
        let listing: Scene = |s| {
            long_names(s);
            s.learn_control();
        };
        let sources: Scene = |s| {
            long_names(s);
            engine_listens(s);
            let error = json!({ "token": 1, "state": "error", "error_code": "capacity" });
            hear(s, 26, &error.to_string());
        };
        let device = "Launch Control XL MIDI 2 (Port 1, the second one on this desk)";
        for (scene, row, name) in [
            (long_names as Scene, "midi-edit-0", name),
            (listing, "midi-target-0", name),
            (sources, "midi-source-0", device),
        ] {
            let mut rt = driver(scene, 1280., 1400.);
            for ((w, h), scale) in [((1280., 1400.), 100), ((533., 400.), 150)] {
                resize(&mut rt, (w, h), scale);
                show(&mut rt, row);
                let all = rt.elements();
                let control = find(&rt, row);
                let mut texts = all.iter().filter(|e| e.path.starts_with(&control.path));
                let text = texts.find(|e| e.text.as_deref().is_some_and(|t| t.contains(name)));
                let text = text.unwrap_or_else(|| panic!("{row} does not show {name:?}"));
                // For the pointer on the name, and for focus on the row. There
                // is no tooltip for a name that is whole.
                let helps = [text, &control].map(|e| e.help.as_deref().unwrap_or_default());
                let at = format!("{row} at {w}, {:?}: {helps:?}", text.rect);
                let cut = helps.map(|help| help.contains(name));
                assert_eq!(cut[0], cut[1], "{at}");
                let roomy = w > 1000. && row != "midi-edit-0";
                assert_eq!(cut[0], !roomy, "{at}");
            }
        }
    }

    #[test]
    fn the_view_can_be_closed_at_its_head() {
        for (w, h) in [(1280., 768.), (533., 400.)] {
            let mut rt = driver(mapped, w, h);
            assert!(rt.state.sidebar);
            assert!(whole(&find(&rt, "hide-side")), "{w}");
            assert_eq!(
                find(&rt, "hide-side").label.as_deref(),
                Some("Hide sidebar")
            );
            press(&mut rt, "hide-side");
            assert!(!rt.state.sidebar, "{w}");
            assert!(rt.find("midi-panel").is_none(), "{w}");
        }
    }

    // --------------------------------------------- Double clicks and focus

    /// Everything a press in the dialog can change.
    fn outcome(s: &State) -> String {
        let learn = &s.midi.learn;
        let sources = learn.sources(&s.editor.graph, &s.midi.inputs);
        let sources: Vec<_> = sources.iter().map(|source| source.selected).collect();
        let view = &learn.view;
        // What is behind the bar comes back under the pointer when that goes.
        let behind = (&s.editor.selected, s.inspector, s.sidebar);
        format!(
            "{:?} {behind:?} {:?} {:?} {:?} {:?} {sources:?} {:?} {}",
            s.dialog,
            learn.phase(),
            learn.error(),
            learn.target(),
            (&view.editing, view.retargeting, &view.node),
            s.midi.confirm.is_some(),
            s.editor.graph.to_json()["midi_control_bindings"],
        )
    }

    #[test]
    fn the_second_click_of_a_double_click_is_no_press_on_the_next_step() {
        a_double_click_is_no_press_on_the_next_step_in(&[((533., 400.), 125)]);
    }

    #[test]
    #[ignore = "the same in a large window too, which takes half a minute"]
    fn the_second_click_of_a_double_click_is_no_press_on_the_next_step_everywhere() {
        a_double_click_is_no_press_on_the_next_step_in(&[
            ((1280., 768.), 100),
            ((533., 400.), 125),
        ]);
    }

    fn a_double_click_is_no_press_on_the_next_step_in(sizes: &[((f32, f32), u32)]) {
        type Engine = fn(&mut State);
        let nothing: Engine = |_| {};
        for (name, key, engine) in [
            ("crowded", "midi-listen", engine_listens as Engine),
            ("crowded", "midi-listen", nothing),
            ("found", RETRY, engine_listens),
            ("found", "midi-accept", nothing),
            ("picker", "midi-target-0", engine_listens),
            ("picker", "midi-target-3", engine_listens),
            ("picker", "midi-target-6", engine_listens),
            ("listening", CANCEL, nothing),
            ("retarget", "midi-target-4", nothing),
            ("retarget", CANCEL, nothing),
            ("continuous", "midi-retarget", nothing),
            ("continuous", "midi-relearn", engine_listens),
            ("continuous", "midi-more", nothing),
            ("continuous", "midi-remove", nothing),
            ("replacing", "midi-confirm", nothing),
            ("replacing", RETRY, engine_listens),
            ("swapping", "midi-confirm", nothing),
            ("swapping", "midi-keep", nothing),
            // From the view, where the dialog comes up over the button.
            ("mapped", LEARN, nothing),
            ("mapped", "midi-edit-0", nothing),
            ("mapped", "midi-remove-0", nothing),
        ] {
            let mut rt = driver(state(name), 1280., 768.);
            for &(size, scale) in sizes {
                let scene = state(name);
                change(&mut rt, move |s| {
                    *s = State::default();
                    scene(s);
                });
                resize(&mut rt, size, scale);
                show(&mut rt, key);
                let at = format!("{name}, {key}, {size:?}");
                let before = outcome(&rt.state);
                let [x, y, w, h] = find(&rt, key).visible;
                let (x, y) = (x + w / 2., y + h / 2.);
                click(&mut rt, x, y);
                assert_ne!(outcome(&rt.state), before, "{at} does nothing");
                change(&mut rt, engine);
                let after = outcome(&rt.state);
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.016);
                rt.frame(0.016);
                assert_eq!(outcome(&rt.state), after, "{at}: the second click counts");
            }
        }
    }

    /// The step that a press leads to, and the control that waits there.
    #[test]
    fn every_step_opens_with_its_focus_in_sight() {
        for (name, key, next) in [
            // The last target but one of a list that is longer than the window.
            ("discrete", "midi-retarget", "midi-target-10"),
            ("continuous", "midi-retarget", "midi-target-0"),
            ("retarget", CANCEL, DONE),
            ("retarget", "midi-target-5", DONE),
            ("picker", "midi-target-9", CANCEL),
            ("found", RETRY, CANCEL),
            ("crowded", "midi-listen", CANCEL),
            ("replacing", RETRY, CANCEL),
            ("continuous", RELEARN, CANCEL),
            ("continuous", MORE_LIKE_IT, CANCEL),
            ("swapping", "midi-confirm", DONE),
            ("continuous", "midi-remove", "midi-keep"),
            // The ways in from the view.
            ("mapped", LEARN, "midi-target-0"),
            ("mapped", "midi-edit-0", DONE),
            ("mapped", "midi-remove-0", "midi-keep"),
        ] {
            let mut rt = driver(state(name), 1280., 768.);
            for (size, scale) in SIZES {
                for keys in [false, true] {
                    let scene = state(name);
                    change(&mut rt, move |s| {
                        *s = State::default();
                        scene(s);
                    });
                    resize(&mut rt, size, scale);
                    show(&mut rt, key);
                    if keys {
                        // The other scene can have put focus there by itself.
                        rt.frame(0.6);
                        rt.update(move |s, tx| s.steady.tab_to(tx, key, true));
                        rt.frame(0.016);
                        stroke(&mut rt, rune::Key::Enter);
                    } else {
                        press(&mut rt, key);
                    }
                    rt.frame(0.016);
                    let at = format!("{name}, {key}, {size:?} at {scale}%, keys: {keys}");
                    assert_eq!(focused(&rt), next, "{at}");
                    let e = find(&rt, next);
                    assert!(whole(&e), "{at}: {:?} of {:?}", e.visible, e.rect);
                }
            }
        }
    }

    /// At its top, or as near to it as the first target allows.
    #[test]
    fn the_list_of_targets_opens_on_the_first() {
        for (size, scale) in SIZES {
            for (name, key) in [("mapped", LEARN), ("continuous", MORE_LIKE_IT)] {
                let mut rt = driver(state(name), size.0, size.1);
                resize(&mut rt, size, scale);
                // The step before was left at its end.
                rt.update(|_, tx| tx.scroll_to_instant("dialog-scroll", 0., 1e4));
                rt.frame(0.016);
                show(&mut rt, key);
                press(&mut rt, key);
                let at = format!("{name}, {size:?} at {scale}%");
                let target = find(&rt, "midi-target-0");
                assert!(whole(&target), "{at}: {:?}", target.visible);
                let [_, top, _, height] = find(&rt, "dialog-scroll").rect;
                let head = find(&rt, "midi-picker").rect[1];
                let below = top + height - target.rect[1] - target.rect[3];
                assert!(head >= top || below < 6., "{at}: {head} {top} {below}");
            }
        }
    }

    #[test]
    fn the_arrows_keep_a_target_in_sight() {
        for (size, scale) in SIZES {
            let mut rt = driver(state("picker"), size.0, size.1);
            resize(&mut rt, size, scale);
            rt.update(|s, tx| s.steady.tab_to(tx, "midi-target-0", true));
            rt.frame(0.016);
            for index in 1..12 {
                stroke(&mut rt, rune::Key::Down);
                let key = format!("midi-target-{index}");
                assert_eq!(focused(&rt), key);
                let e = find(&rt, &key);
                assert!(whole(&e), "{key}, {size:?} at {scale}%: {:?}", e.visible);
            }
        }
    }

    #[test]
    fn a_refused_control_can_be_tried_again_with_the_next_key() {
        for keys in [false, true] {
            let mut rt = driver(found, 1280., 800.);
            change(&mut rt, |s| s.midi.params.clear());
            if keys {
                // Focus did not move there when the control was found.
                assert_eq!(focused(&rt), CANCEL);
                while focused(&rt) != "midi-accept" {
                    tab(&mut rt, false);
                }
                stroke(&mut rt, rune::Key::Enter);
            } else {
                press(&mut rt, "midi-accept");
            }
            assert!(rt.state.midi.learn.error().is_some());
            assert!(whole(&find(&rt, "midi-error")));
            assert_eq!(focused(&rt), RETRY);
            stroke(&mut rt, rune::Key::Enter);
            assert_eq!(rt.state.dialog, Dialog::Learn);
            assert!(rt.state.midi.learn.is_active());
            assert!(rt.state.midi.learn.candidate().is_none());
        }
    }

    /// The message about it takes a strip of the window, and of this list.
    #[test]
    fn a_switch_is_still_whole_after_its_press() {
        for (size, scale) in [
            ((1280., 768.), 100),
            ((760., 500.), 100),
            ((533., 400.), 100),
        ] {
            let mut rt = driver(|s| many(s, 6, 2), size.0, size.1);
            for index in 0..6 {
                for keys in [false, true] {
                    change(&mut rt, |s| {
                        s.clear_notice();
                        s.settings.preferences.ui_scale = scale as _;
                    });
                    let key = format!("midi-enable-{index}");
                    // At the lower edge, where the strip reaches.
                    rt.update(|_, tx| tx.scroll_into_view("midi-panic"));
                    rt.update(|_, tx| tx.scroll_to_instant("midi-panel", 0., 0.));
                    rt.frame(0.016);
                    show(&mut rt, &key);
                    if keys {
                        let key = key.clone();
                        rt.update(move |s, tx| s.steady.tab_to(tx, key, true));
                        rt.frame(0.016);
                        stroke(&mut rt, rune::Key::Enter);
                    } else {
                        press(&mut rt, &key);
                    }
                    assert!(!rt.state.message.is_empty());
                    // While the message is there, and once its time is over.
                    for over in [false, true] {
                        if over {
                            change(&mut rt, |s| s.notice_expiry = Some(Instant::now()));
                        }
                        for _ in 0..10 {
                            rt.frame(0.032);
                        }
                        assert_eq!(rt.state.message.is_empty(), over);
                        let e = find(&rt, &key);
                        let at = format!("{key}, {size:?}, keys: {keys}, over: {over}");
                        assert!(whole(&e), "{at}: {:?} of {:?}", e.visible, e.rect);
                    }
                }
            }
        }
    }
}
