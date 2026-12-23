//! The MIDI panel in the sidebar and the mapping dialog.
//!
//! The panel lists mappings and devices. Everything that takes more than one
//! step happens in the dialog: choosing a target, learning, the settings of a
//! mapping, and every confirmation.

use super::*;
use crate::mapping::{self, Behavior, Continuous, Edit, Key, Mode, Phase, Row, Status, Transform};
use crate::midi_control::MAX_BINDINGS;
use crate::parameters;
use std::collections::HashSet;

const CANCEL: &str = "midi-cancel";
const DONE: &str = "midi-done";

// ------------------------------------------------------------------- Shared

fn note(value: impl Into<String>) -> El {
    label(value)
        .font(TextStyle::new(13., 430.))
        .color(MUTED)
        .wrap()
}

/// Text that is announced at once.
fn alert(value: impl Into<String>) -> El {
    note(value).color(DANGER).role("alert").w_full()
}

fn section(title: &str) -> El {
    mono(title).role("heading").w_full()
}

/// Runs `action`, then moves focus to the control keyed `focus`, because the
/// pressed one may be gone.
fn then(button: El, focus: &'static str, action: impl Fn(&mut State) + 'static) -> El {
    button.on_press(move |s: &mut State, tx: &mut Tx| {
        action(s);
        tx.focus(focus, tx.by_keys());
    })
}

fn nothing(_: &mut State) {}

fn switch(
    key: impl Into<String>,
    name: impl Into<String>,
    on: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let knob = el()
        .size(12., 12.)
        .absolute(if on { 19. } else { 3. }, 3.)
        .fill(if on { BG } else { MUTED });
    let track = el()
        .size(36., 20.)
        .border(1., if on { ORANGE } else { border_color(EDGE) })
        .fill(if on { ORANGE } else { BG })
        .child(knob);
    el().key(key.into())
        .role("switch")
        .label(name.into())
        .checked(on)
        .focusable(true)
        .size(36., 34.)
        .center()
        .hover_fill(RAISED)
        .on_press(action)
        .child(track.a11y_hidden())
}

fn boxed(color: Color) -> El {
    col()
        .w_full()
        .gap(8.)
        .padding(12.)
        .fill(SURFACE)
        .border(1., color)
}

fn tone(status: Status) -> Color {
    match status {
        Status::Active => GREEN,
        Status::Disabled => MUTED,
        Status::DeviceOffline => ORANGE,
        Status::Problem => DANGER,
    }
}

fn dot(color: Color) -> El {
    el().size(7., 7.).fill(color).a11y_hidden()
}

// -------------------------------------------------------------------- Panel

pub(super) fn panel(s: &State) -> El {
    let rows = s.mapping_rows();
    let problems = mapping::general_problems(&s.editor.graph, &s.midi.monitor);
    let can_clear = !rows.is_empty() || !problems.is_empty();
    let title = row()
        .w_full()
        .items_center()
        .child(heading("MIDI control"))
        .child(spacer())
        .child(
            mono(format!("{} / {MAX_BINDINGS}", rows.len()))
                .label(format!("{} of {MAX_BINDINGS} mappings", rows.len())),
        );
    let learn = primary("midi-learn", "Learn a control", State::learn_control).w_full();
    let mut list = scroll("midi-panel")
        .gap(12.)
        .padding(14.)
        .child(title)
        .child(learn)
        .children(problems.into_iter().map(|problem| alert(problem.text)));
    if rows.is_empty() {
        list = list.child(note(
            "Move a knob or press a button on your controller to run a plug-in. Mappings are \
             saved with the preset.",
        ));
    } else {
        if rows.len() > 4 || !s.midi.filter.text.is_empty() {
            list = list.child(
                field("field-midi-filter", "Find a mapping", &s.midi.filter, |s| {
                    &mut s.midi.filter
                })
                .w_full(),
            );
            let visible: Vec<_> = rows
                .into_iter()
                .filter(|row| row.matches(&s.midi.filter.text))
                .collect();
            if visible.is_empty() {
                list = list.child(note("No matching controls."));
            } else {
                list = list.children(groups(&visible));
            }
        } else {
            list = list.children(groups(&rows));
        }
    }
    list = list.child(rule()).child(devices(s));
    let mut tools = col().w_full().gap(8.).child(
        button("midi-panic", "All notes off", State::panic_midi)
            .w_full()
            .help("Stops notes that keep sounding."),
    );
    if can_clear {
        tools = tools
            .child(button("midi-clear", "Remove all mappings", State::clear_mappings).w_full());
    }
    list.child(rule()).child(tools)
}

/// The mappings under the name of their plug-in, in preset order.
fn groups(rows: &[Row]) -> Vec<El> {
    let node_of = |row: &Row| row.binding.as_ref().map(|b| b.target.node_id().to_owned());
    let mut seen = HashSet::new();
    let mut groups = Vec::new();
    for (index, first) in rows.iter().enumerate() {
        let node = node_of(first);
        if !seen.insert(node.clone()) {
            continue;
        }
        let title = match &node {
            Some(_) => first.node.as_str(),
            None => "Damaged",
        };
        let members = rows.iter().enumerate().skip(index);
        let members = members.filter(|(_, row)| node_of(row) == node);
        let list = col()
            .w_full()
            .role("list")
            .label(format!("Mappings of {title}"))
            .fill(SURFACE)
            .border(1., border_color(LINE))
            .children(members.map(|(index, row)| entry(index, row)));
        groups.push(
            col()
                .key(format!("midi-group-{index}"))
                .w_full()
                .gap(6.)
                .child(section(title).truncate())
                .child(list),
        );
    }
    groups
}

fn entry(index: usize, item: &Row) -> El {
    let key = item.key.clone();
    let mut about = col()
        .key(format!("midi-edit-{index}"))
        .role("button")
        .label(format!("{} Edit.", item.accessible_label()))
        .focusable(true)
        .grow(1.)
        .min_w(0.)
        .px(10.)
        .py(8.)
        .gap(3.)
        .hover_fill(RAISED)
        .press_fill(LINE)
        .on_press(move |s: &mut State| s.edit_mapping(key.clone()));
    let Some(binding) = &item.binding else {
        return about.child(label("Damaged mapping").color(DANGER).a11y_hidden());
    };
    let target = row()
        .w_full()
        .items_center()
        .gap(8.)
        .child(dot(tone(item.status)))
        .child(label(&item.target).truncate().grow(1.).min_w(0.));
    about = about
        .child(target.a11y_hidden())
        .child(mono(&item.source).wrap().max_lines(2).a11y_hidden());
    if !matches!(item.status, Status::Active | Status::Disabled) {
        about = about.child(
            mono(item.status.label())
                .color(tone(item.status))
                .a11y_hidden(),
        );
    }
    let (key, enabled) = (item.key.clone(), binding.enabled);
    let toggle = switch(
        format!("midi-enable-{index}"),
        format!("Enable {}", item.title()),
        enabled,
        move |s| s.change_mapping(&key, Edit::Enabled(!enabled)),
    );
    let line = row()
        .w_full()
        .items_center()
        .child(about)
        .child(toggle)
        .child(el().w(10.));
    let hint = item.pickup_hint.as_ref().map(|hint| {
        let hint = mono(hint).color(ORANGE).wrap().role("status");
        col()
            .w_full()
            .px(10.)
            .child(hint.w_full())
            .child(el().h(8.))
    });
    col()
        .key(format!("midi-row-{index}"))
        .role("listitem")
        .w_full()
        .child(line)
        .children(hint)
}

fn devices(s: &State) -> El {
    let devices = mapping::devices(&s.editor.graph, &s.midi.inputs, &s.midi.monitor);
    let list = col().w_full().gap(8.).child(section("MIDI devices"));
    if devices.is_empty() {
        return list.child(note(
            "No MIDI devices found. Connect one and it appears here.",
        ));
    }
    let on_board = |identifier: &str| {
        let mut ports = s
            .editor
            .graph
            .nodes
            .iter()
            .filter_map(|n| n.midi_binding.as_ref());
        ports.any(|port| port.identifier == identifier)
    };
    list.children(devices.into_iter().enumerate().map(|(index, device)| {
        let connected = s
            .midi
            .inputs
            .iter()
            .any(|input| input.available && input.identifier == device.identifier);
        let color = match (&device.problem, connected) {
            (Some(_), _) => DANGER,
            (None, true) => GREEN,
            (None, false) => ORANGE,
        };
        let mut status = device.status.clone();
        if !device.used_by.is_empty() {
            status = format!("{status}, used by {}", device.used_by.join(" and "));
        }
        let mut about = col()
            .grow(1.)
            .min_w(0.)
            .gap(2.)
            .child(label(&device.name).truncate())
            .child(mono(status).wrap());
        if let Some(problem) = &device.problem {
            about = about.child(alert(&problem.text));
        }
        let mut line = row()
            .key(format!("midi-device-{index}"))
            .w_full()
            .items_center()
            .gap(8.)
            .child(dot(color))
            .child(about);
        if connected && !on_board(&device.identifier) {
            let name = format!("Add {} to the patch", device.name);
            line = line.child(
                control(format!("midi-add-{index}"), &name, move |s: &mut State| {
                    s.add_midi(&device.identifier, &device.name)
                })
                .help("Send its notes to a plug-in.")
                .child(label("Add").a11y_hidden()),
            );
        }
        line
    }))
}

// ------------------------------------------------------------------- Dialog

pub(super) fn learn(s: &State) -> El {
    if let Some(change) = &s.midi.confirm {
        return question(change);
    }
    let learn = &s.midi.learn;
    let editing = learn.view.editing.as_ref();
    match learn.phase() {
        Phase::ChoosingTarget => picker(s, None),
        Phase::Listening | Phase::Confirming | Phase::Failed => session(s),
        Phase::Idle => match editing {
            Some(key) if learn.view.retargeting => picker(s, Some(key)),
            Some(key) => settings(s, key),
            None => page("midi-idle")
                .child(note(
                    "Choose what to control, then move a knob or press a button.",
                ))
                .child(then(
                    primary("midi-start", "Learn a control", nothing).autofocus(),
                    CANCEL,
                    State::learn_control,
                )),
        },
    }
}

fn page(key: &str) -> El {
    col().key(key.to_owned()).w_full().gap(14.)
}

fn actions() -> El {
    row().w_full().gap(8.).items_center()
}

fn question(change: &mapping::Change) -> El {
    page("midi-question")
        .child(
            label(change.question().unwrap_or_default())
                .wrap()
                .role("alert")
                .w_full(),
        )
        .child(
            actions()
                .child(then(
                    primary("midi-confirm", change.verb(), nothing),
                    DONE,
                    State::confirm_mapping,
                ))
                .child(
                    then(
                        button("midi-keep", "Cancel", nothing),
                        CANCEL,
                        State::decline_mapping,
                    )
                    .autofocus()
                    .on_mount(|_: &mut State, tx: &mut Tx| {
                        tx.focus("midi-keep", tx.focus_visible());
                    }),
                ),
        )
}

/// Waiting for a control, what was found, or why it failed.
fn session(s: &State) -> El {
    let learn = &s.midi.learn;
    let phase = learn.phase();
    let sources = learn.sources(&s.editor.graph, &s.midi.inputs);
    let candidate = learn.candidate();

    let mut state = boxed(if phase == Phase::Failed {
        DANGER
    } else {
        ORANGE
    })
    .child(
        label(learn.instruction())
            .font(TextStyle::new(14., 600.))
            .wrap(),
    );
    state = match (&candidate, phase) {
        (Some(source), _) => state.child(mono(source).color(GREEN).wrap()),
        (None, Phase::Listening) => state.child(mono("Listening…").color(ORANGE)),
        _ => state,
    };
    let mut body = page("midi-session")
        .children(
            learn
                .target()
                .and_then(|target| s.editor.graph.node(target.node_id()))
                .map(|node| mono(node.name.clone()).w_full().wrap()),
        )
        // One status line for assistive technology, instead of each change.
        .child(state.role("status").label(learn.announcement().to_owned()));
    if let Some(error) = learn.error() {
        body = body.child(alert(error));
    }

    let mut buttons = actions();
    if phase == Phase::Confirming && learn.error().is_none() {
        buttons = buttons.child(
            then(
                primary("midi-accept", "Use this control", nothing),
                DONE,
                State::accept_learned,
            )
            .default_button()
            // The controller was just moved, so the keyboard is elsewhere.
            .on_mount(|_: &mut State, tx: &mut Tx| {
                tx.focus("midi-accept", tx.focus_visible());
            }),
        );
    }
    if !sources.is_empty() {
        buttons = buttons.child(then(
            primary("midi-listen", "Listen to these", nothing),
            CANCEL,
            State::learn_from_selected,
        ));
    } else if candidate.is_some() || phase == Phase::Failed {
        buttons = buttons.child(then(
            button("midi-retry", "Try again", nothing),
            CANCEL,
            State::retry_learn,
        ));
    }
    if learn.view.editing.is_none() {
        buttons = buttons.child(then(
            button("midi-other", "Choose another target", nothing),
            CANCEL,
            State::learn_control,
        ));
    }
    let list = (!sources.is_empty()).then(|| source_list(&sources));
    body.child(buttons.child(cancel())).children(list)
}

/// Stops learning. It keeps its key from step to step, so focus can wait here.
fn cancel() -> El {
    then(button(CANCEL, "Cancel", nothing), DONE, State::cancel_learn).autofocus()
}

fn source_list(sources: &[mapping::SourceOption]) -> El {
    let options = sources.iter().enumerate().map(|(index, source)| {
        let identifier = source.identifier.clone();
        let mark = if source.selected { "[x]" } else { "[ ]" };
        let mut name = source.name.clone();
        if source.in_use {
            name = format!("{name} (already in use)");
        }
        let option = row()
            .key(format!("midi-source-{index}"))
            .role("checkbox")
            .label(name.clone())
            .checked(source.selected)
            .w_full()
            .h(34.)
            .px(10.)
            .gap(10.)
            .items_center()
            .child(mono(mark).a11y_hidden())
            .child(label(name).truncate().grow(1.).min_w(0.).a11y_hidden());
        if source.available {
            option
                .focusable(true)
                .hover_fill(RAISED)
                .on_press(move |s: &mut State| s.toggle_learn_source(&identifier))
        } else {
            option.disabled(true).opacity(0.5)
        }
    });
    col()
        .w_full()
        .role("group")
        .label("MIDI devices to listen to")
        .fill(SURFACE)
        .border(1., border_color(LINE))
        .children(options)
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
    let back = match editing {
        Some(_) => then(button(CANCEL, "Back", nothing), "midi-retarget", |s| {
            s.midi.learn.view.retargeting = false;
        }),
        None => cancel(),
    };
    let Some(chosen) = chosen else {
        return body
            .child(note("Add a plug-in first. MIDI controls run plug-ins."))
            .child(actions().child(back));
    };

    let mut body = body.child(note(match edited {
        Some(_) => "Choose what this control should run. Its settings go back to the defaults.",
        None => "Choose what to control. Next, you move a knob or press a button.",
    }));
    if plugins.len() > 1 {
        let chips = plugins.iter().map(|node| {
            let id = node.id.clone();
            chip(
                format!("midi-node-{id}"),
                &node.name,
                node.id == chosen.id,
                move |s: &mut State| s.midi.learn.view.node = Some(id.clone()),
            )
            .role("radio")
        });
        body = body.child(
            row()
                .w_full()
                .flex_wrap()
                .gap(6.)
                .role("radiogroup")
                .label("Plug-in")
                .focus_group()
                .children(chips),
        );
    }
    if let Some(message) = loading(s, &chosen.id) {
        body = body.child(note(message).role("status"));
    }

    let targets = mapping::targets(graph, &s.midi.params);
    let targets = targets
        .into_iter()
        .filter(|option| option.target.node_id() == chosen.id);
    let options = targets.enumerate().map(|(index, option)| {
        let used = rows.iter().find_map(|row| {
            let binding = row.binding.as_ref()?;
            (binding.target == option.target).then(|| row.source.clone())
        });
        let is_current = edited.is_some_and(|binding| binding.target == option.target);
        let kind = if option.continuous { "range" } else { "switch" };
        let detail = used.clone().unwrap_or_else(|| kind.to_owned());
        let name = match &used {
            Some(source) => format!("{}, {kind}, mapped to {source}", option.name),
            None => format!("{}, {kind}", option.name),
        };
        let line = row()
            .key(format!("midi-target-{index}"))
            .role("option")
            .label(name)
            .a11y_selected(is_current)
            .focusable(true)
            .w_full()
            .h(34.)
            .px(10.)
            .gap(12.)
            .items_center()
            .hover_fill(RAISED)
            .press_fill(LINE)
            .child(
                label(&option.name)
                    .truncate()
                    .grow(1.)
                    .min_w(0.)
                    .a11y_hidden(),
            )
            .child(
                mono(detail)
                    .color(if used.is_some() { ORANGE } else { MUTED })
                    .a11y_hidden(),
            );
        // Opening on this list starts at the target in use, or at the top.
        let line = if is_current || (edited.is_none() && index == 0) {
            line.autofocus()
        } else {
            line
        };
        let target = option.target;
        match editing.cloned() {
            Some(key) => then(line, DONE, move |s| {
                s.change_mapping(&key, Edit::Target(target.clone()));
            }),
            None => then(line, CANCEL, move |s| s.learn_target(target.clone())),
        }
    });
    body.child(
        col()
            // A new list per plug-in, so that focus starts at its top.
            .key(format!("midi-targets-{}", chosen.id))
            .w_full()
            .role("listbox")
            .label(format!("Controls of {}", chosen.name))
            .focus_group()
            .fill(SURFACE)
            .border(1., border_color(LINE))
            .children(options),
    )
    .child(actions().child(back))
}

/// Why a plug-in's parameters are not in the list, or `None` if they are.
fn loading(s: &State, node: &str) -> Option<String> {
    if s.midi.params.contains_key(node) {
        return None;
    }
    Some(match s.params.phase(node) {
        parameters::Phase::Failed => {
            let error = s
                .params
                .error(node)
                .unwrap_or("The plug-in did not answer.");
            format!("The parameters could not be loaded. {error}")
        }
        parameters::Phase::Idle if !s.running() => {
            "Start audio to list the parameters. Bypass and mute always work.".into()
        }
        _ => "Loading the parameters…".into(),
    })
}

// ----------------------------------------------------------------- Settings

fn settings(s: &State, key: &Key) -> El {
    let body = page("midi-settings");
    let done = then(primary(DONE, "Done", nothing), "midi-learn", State::dismiss)
        .default_button()
        .on_mount(|_: &mut State, tx: &mut Tx| tx.focus(DONE, tx.focus_visible()));
    let position = mapping::position(&s.editor.graph, key);
    let item = position.and_then(|index| s.mapping_rows().into_iter().nth(index));
    let Some(item) = item else {
        return body
            .child(note("This mapping is no longer in the patch."))
            .child(actions().child(done));
    };
    let remove = {
        let key = key.clone();
        then(
            button("midi-remove", "Remove", nothing),
            "midi-keep",
            move |s| s.remove_mapping(&key),
        )
    };
    let problems = item.problems.iter().map(|problem| alert(&problem.text));
    let Some(binding) = &item.binding else {
        return body
            .child(heading("Damaged mapping"))
            .children(problems)
            .child(note("Remove it, then learn the control again."))
            .child(actions().child(done).child(remove));
    };

    // The actions come first, where a small window still shows them.
    let status = row()
        .grow(1.)
        .items_center()
        .gap(8.)
        .child(dot(tone(item.status)))
        .child(mono(item.status.label()).color(tone(item.status)));
    let more = then(
        button("midi-more", "Learn another", nothing),
        CANCEL,
        State::learn_control,
    );
    let (relearn, enabled) = (key.clone(), binding.enabled);
    let mut body = body
        .child(
            actions()
                .child(status)
                .child(remove)
                .child(more)
                .child(done),
        )
        .child(rule())
        .children(problems)
        .child(setting(
            "Target",
            Some(item.title()),
            then(button("midi-retarget", "Change", nothing), CANCEL, |s| {
                s.midi.learn.view.retargeting = true;
            })
            .label("Change target"),
        ))
        .child(setting(
            "Control",
            Some(item.source.clone()),
            then(button("midi-relearn", "Learn again", nothing), CANCEL, {
                move |s| s.relearn_mapping(&relearn)
            }),
        ))
        .child(toggle(
            key,
            "midi-enabled",
            "Enabled",
            enabled,
            Edit::Enabled,
        ));
    if let Some(hint) = &item.pickup_hint {
        body = body.child(note(hint).color(ORANGE).role("status"));
    }
    if item.also_routed {
        body = body.child(note(
            "This device is also connected to the plug-in with a MIDI cable, so the plug-in may \
             react to the same control twice.",
        ));
    }
    body = body.child(rule());
    body = match binding.transform {
        Transform::Continuous(settings) => continuous(body, key, binding.modes(), settings, &item),
        Transform::Discrete(behavior) => body
            .child(choice(
                "midi-behavior",
                "Behavior",
                binding.behaviors().into_iter().map(|option| {
                    let edit = Edit::Behavior(option);
                    (option.label().to_owned(), option == behavior, edit)
                }),
                key,
            ))
            .child(note(match behavior {
                Behavior::Toggle => "Each press switches between on and off.",
                Behavior::Momentary => "On while you hold the control.",
                Behavior::OnOnly => "Each press switches it on.",
                Behavior::OffOnly => "Each press switches it off.",
            })),
    };
    let channels = (0..=16u8).map(|channel| {
        let channel = (channel > 0).then_some(channel);
        let name = channel.map_or("Any".to_owned(), |channel| channel.to_string());
        (name, channel == binding.channel, Edit::Channel(channel))
    });
    body.child(choice("midi-channel", "MIDI channel", channels, key))
}

/// A name and what it is set to, with a control on the right.
fn setting(name: &str, value: Option<String>, control: El) -> El {
    let about = col()
        .grow(1.)
        .min_w(0.)
        .gap(2.)
        .child(mono(name))
        .children(value.map(|value| label(value).wrap()));
    row()
        .w_full()
        .gap(12.)
        .items_center()
        .child(about)
        .child(control)
}

fn toggle(key: &Key, id: &str, name: &str, on: bool, edit: fn(bool) -> Edit) -> El {
    let key = key.clone();
    let switch = switch(id, name, on, move |s| s.change_mapping(&key, edit(!on)));
    row()
        .w_full()
        .items_center()
        .child(label(name).a11y_hidden())
        .child(spacer())
        .child(switch)
}

/// One option out of a few, as a group of buttons.
fn choice(
    id: &str,
    name: &str,
    options: impl IntoIterator<Item = (String, bool, Edit)>,
    key: &Key,
) -> El {
    let options = options.into_iter().enumerate();
    let options = options.map(|(index, (name, selected, edit))| {
        let key = key.clone();
        chip(format!("{id}-{index}"), name, selected, move |s| {
            if !selected {
                s.change_mapping(&key, edit.clone());
            }
        })
        .role("radio")
    });
    col()
        .w_full()
        .gap(6.)
        .child(mono(name).a11y_hidden())
        .child(
            row()
                .key(id.to_owned())
                .w_full()
                .flex_wrap()
                .gap(6.)
                .role("radiogroup")
                .label(name.to_owned())
                .focus_group()
                .children(options),
        )
}

fn continuous(body: El, key: &Key, modes: &[Mode], settings: Continuous, item: &Row) -> El {
    let Continuous {
        mode,
        pickup,
        invert,
        min,
        max,
        sensitivity,
    } = settings;
    let mut body = body;
    if modes.len() > 1 {
        let options = modes.iter().map(|&option| {
            let edit = Edit::Mode(option);
            (option.label().to_owned(), option == mode, edit)
        });
        body = body.child(choice("midi-mode", "Mode", options, key));
    }
    if mode == Mode::Absolute {
        let pickup = toggle(key, "midi-pickup", "Pickup", pickup, Edit::Pickup);
        body = body.child(col().w_full().child(pickup).child(note(
            "Waits until the control passes the current value, so the sound does not jump.",
        )));
    } else {
        // Hundredths, which add up exactly.
        let current = (sensitivity * 100.).round() as i32;
        body = body.child(stepper(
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
    body = body.child(toggle(key, "midi-invert", "Invert", invert, Edit::Invert));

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
    body = body
        .child(stepper(
            key,
            "midi-minimum",
            "Minimum",
            format!("{low}%"),
            minimum,
        ))
        .child(stepper(
            key,
            "midi-maximum",
            "Maximum",
            format!("{high}%"),
            maximum,
        ));
    match &item.plain_range {
        Some(range) => body.child(note(format!("0% to 100% is {range}."))),
        None => body,
    }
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
        let button = control(
            format!("{id}-{index}"),
            format!("{name} {text}"),
            move |s| {
                if possible {
                    s.change_mapping(&key, edit.clone());
                }
            },
        )
        .w(52.)
        .child(mono(text).color(INK).a11y_hidden());
        // It keeps focus at the limit, so that the keyboard does not lose it.
        if possible {
            button
        } else {
            button.aria_disabled(true).opacity(0.5)
        }
    });
    let (first, second) = (buttons.next(), buttons.next());
    row()
        .w_full()
        .gap(6.)
        .items_center()
        .role("group")
        .label(name.to_owned())
        .child(label(name).a11y_hidden())
        .child(spacer())
        .children(first)
        .children(second)
        .child(el().w(112.).center().child(shown))
        .children(buttons)
}
