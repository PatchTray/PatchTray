//! What is selected on the board: a node or a cable, its state, its settings
//! and what can be done with it. The head and the foot stay in place, and what
//! is between them scrolls. What takes something away is red, and comes last.
use super::*;
use crate::{
    app::PAGE,
    graph::{Connection, Node},
    mapping::Target,
    parameters::{Param, Phase as ParamPhase},
};
use rune::{Drag, Key, Phase};

/// Space at the sides, and the width of the names in a short table.
const PAD: f32 = 14.;
const NAMES: f32 = 72.;
/// A lower panel has one line in place of that table, so that the controls and
/// "start audio" are in view without scrolling.
const SHORT: f32 = 420.;

/// Lowercase is for the eye. A screen reader gets the text as it was written.
fn low(text: El) -> El {
    text.text_case(TextCase::Lowercase)
}
/// "plugin", as the old application wrote it, for what a screen reader is given
/// as "plug-in".
fn spelled(style: fn(String) -> El, words: &str) -> El {
    let drawn = words.replace("lug-in", "lugin");
    style(drawn).a11y_value(words.to_owned())
}
/// A sign without a box at the right edge of the panel. It ends where the texts
/// end, and its target of 28 points lies to its left.
fn flush(tool: El) -> El {
    tool.justify_end()
        .hover_fill(Color::TRANSPARENT)
        .hover_border(Color::TRANSPARENT)
        .press_fill(Color::TRANSPARENT)
}
/// `◀ 1/2 ▶`, as on a card, with what the pages are of before it. `keys` are the
/// key and the name of the way back and of the way on.
fn pager(
    of: &str,
    keys: [(&str, &str); 2],
    [page, count]: [usize; 2],
    turn: fn(&mut State, isize),
) -> El {
    let arrow = |(key, name): (&str, &str), sign: &str, by: isize, last: bool| {
        control(key, name, move |s| turn(s, by))
            // The same words as its name, as in `tool`.
            .help(name.to_lowercase().replace("plug-in", "plugin"))
            .description("")
            .size(28., 28.)
            .shrink_by(0.)
            .px(0.)
            .border(1., Color::TRANSPARENT)
            .pending(last)
            .child(mono(sign).group_color(INK).a11y_hidden())
    };
    let [back, on] = keys;
    // The arrows stay where they are when a number gets another digit.
    let digits = (2 * count.to_string().len() + 1) as f32 * COLUMN;
    row()
        .w_full()
        .center_y()
        .child(low(tiny(of)).min_w(0.).truncate())
        .child(spacer())
        .child(arrow(back, "◀", -1, page == 0))
        .child(
            row()
                .w(digits)
                .shrink_by(0.)
                .center()
                .child(board::page_count(page + 1, count).font(LABEL)),
        )
        // As near to the numbers as the other one, whose sign is in its middle.
        .child(flush(arrow(on, "▶", 1, page + 1 >= count)).ml(-10.))
}
/// One line of the table under the name: a small label and, beside it, what it
/// says.
fn entry(name: &str, value: El) -> El {
    row()
        .w_full()
        .center_y()
        .child(low(tiny(name)).w(NAMES).shrink_by(0.))
        .child(value.min_w(0.))
}
/// The state in brackets, which are not read aloud either. Windows takes the
/// name of a plain text from its value and passes over a label.
fn said(word: &str, ink: Color) -> El {
    let mut name = word.to_owned();
    name[..1].make_ascii_uppercase();
    flag(word, ink).a11y_value(name)
}
/// A small label over a level.
fn reading(name: &str, db: Option<f32>, ink: Color) -> El {
    let said = board::db_text(db);
    let value = mono(said.to_lowercase()).a11y_value(said).color(ink);
    col()
        .gap(3.)
        .grow(1.)
        .child(low(tiny(name)))
        .child(if db.is_some() {
            value
        } else {
            value.a11y_value("No reading")
        })
}
/// The light of a control that a MIDI control turns. No text beside it says
/// that, so this one has a name.
fn mapped_mark((ink, says): (Color, &'static str)) -> El {
    el().size(5., 5.)
        .shrink_by(0.)
        .fill(ink)
        .role("img")
        .label(MAPPED)
        .help(says)
}
const MAPPED: &str = "Mapped to MIDI";
/// The name of the thing, with a light that repeats its state. `read` is the
/// name for a screen reader.
fn title(name: String, read: String, light: Color) -> El {
    row()
        .w_full()
        .center_y()
        .gap(9.)
        .child(led(8., light))
        .child(
            // Also a name without spaces stays clear of the pencil.
            low(label(name))
                .a11y_value(read)
                .font(TITLE)
                .grow(1.)
                .min_w(0.)
                .wrap_anywhere(),
        )
}
/// One of several choices whose text is shorter than its accessible name.
fn choice(
    key: String,
    name: String,
    short: String,
    active: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let ink = if active { ORANGE } else { MUTED };
    let edge = match active {
        true if STRONG.get() => ORANGE,
        true => ORANGE.alpha(0.5),
        false => border_color(LINE),
    };
    control(key, name, action)
        .checked(active)
        .border(1., edge)
        .px(3.)
        .child(
            mono(if active {
                format!("[ {short} ]")
            } else {
                short
            })
            .color(ink)
            .group_color(if active { ORANGE } else { INK })
            .a11y_hidden(),
        )
}
/// The square of a jack in a list. The chosen one is filled.
fn socket(chosen: bool) -> El {
    el().size(11., 11.)
        .shrink_by(0.)
        .center()
        .border(1., if chosen { ORANGE } else { border_color(EDGE) })
        .children(chosen.then(|| led(5., ORANGE)))
}
/// What can be done with the selection, below all that is known of it.
fn commands() -> El {
    row().w_full().px(PAD).py(12.).gap(8.)
}
/// What a character of a channel's name takes at most, on average.
const LETTER: f32 = 7.4;
/// Shorter forms of the names of a device's channels, for `room` characters.
/// Drivers tend to begin them all alike, as "Voicemeeter Insert 3 (strip input,
/// left)", so what they share makes way for what tells them apart: first the
/// words at the start, then as many as it takes at the end.
fn shortened(names: &[String], room: usize) -> Vec<String> {
    let words: Vec<Vec<&str>> = names.iter().map(|n| n.split(' ').collect()).collect();
    let least = words.iter().map(Vec::len).min().unwrap_or_default();
    let alike = |place: &dyn Fn(&[&str]) -> bool| words.iter().all(|w| place(w));
    let first = &words[0];
    let mut start = 0;
    while start + 1 < least && alike(&|w| w[start] == first[start]) {
        start += 1;
    }
    let mut shared = 0;
    while start + shared + 1 < least
        && alike(&|w| w[w.len() - 1 - shared] == first[first.len() - 1 - shared])
    {
        shared += 1;
    }
    let form = |end: usize| -> Vec<String> {
        let one = |w: &Vec<&str>| {
            let kept = w[start..w.len() - end].join(" ");
            let before = if start > 0 { "…" } else { "" };
            format!("{before}{kept}{}", if end > 0 { "…" } else { "" })
        };
        words.iter().map(one).collect()
    };
    let fits = |form: &Vec<String>| form.iter().all(|name| name.chars().count() <= room);
    (0..=shared)
        .map(form)
        .find(fits)
        .unwrap_or_else(|| form(shared))
}

/// `full` is the height that the panel has without a message.
pub(super) fn panel(s: &State, w: f32, h: f32, full: f32) -> El {
    // Level with the first head of the panel at the other side.
    let line = sidebar::head_height(full);
    let about = s.editor.current().map(|n| (&n.id, &n.path));
    let mut pane = col()
        .key("inspector")
        // Another card has its values in the same places.
        .data(steady::For::the((s.editor.patch, &s.editor.cable, about)))
        .size(w, h)
        .role("complementary")
        .label("Inspector")
        // Whatever closes it. In a small window the next control would be a card,
        // which Delete then removes.
        .focus_return("fit")
        .clip_soft(0.)
        .fill(SURFACE)
        .child(
            row()
                .w_full()
                .h(line)
                .pl(PAD)
                .pr(10.)
                .center_y()
                .justify_between()
                .child(plate("Inspector"))
                .child(
                    tool("close-inspector", "Close inspector", CLOSE, |s| {
                        s.keep_view(|s| s.inspector = false);
                        s.editor.refit();
                    })
                    // With room for the ring around it.
                    .h(if line < 30. { 24. } else { 28. }),
                ),
        )
        .child(rule());
    // While a control is learned, the last row can come out from under that bar.
    let across = s.editor.room.get().window.0;
    let under = midi::bar::below(s, across - w, across);
    let body = scroll("inspector-body").gap(12.).padding(PAD);
    let mut body = body.pb(PAD + under);
    // Two points less than there are, so that nothing touches the scroll bar.
    let width = w - 2. * PAD - 2.;
    if let Some((a, b)) = &s.editor.cable {
        if let Some(c) = s
            .editor
            .graph
            .connections
            .iter()
            .find(|c| &c.source == a && &c.target == b)
        {
            body = wire(s, c, body, width);
            return pane
                .child(body)
                .child(rule())
                .child(commands().child(spacer()).child(danger(
                    "disconnect",
                    "Disconnect cable",
                    State::remove,
                )));
        }
    } else if let Some(n) = s.editor.current() {
        let (word, ink) = board::state_of(s, n);
        let kind = match n.kind {
            Kind::Input => "Audio input",
            Kind::Output => "Audio output",
            Kind::Plugin => "VST3 plug-in",
            Kind::Midi => "MIDI input",
        };
        let wires = s.editor.graph.connections.iter();
        let cables = wires
            .filter(|c| c.source == n.id || c.target == n.id)
            .count();
        body = body
            .child(title(n.name.clone(), n.name.clone(), ink).child(flush(tool(
                "rename-node",
                "Rename node",
                EDIT,
                State::rename_node,
            ))))
            .child(if h < SHORT {
                row()
                    .gap(8.)
                    .child(said(word, ink))
                    .child(low(spelled(mono, kind)))
            } else {
                col()
                    .w_full()
                    .gap(5.)
                    .child(entry("Type", low(spelled(mono, kind)).color(INK)))
                    .child(entry("State", said(word, ink)))
                    .child(entry(
                        "Routing",
                        mono(board::binding(n))
                            .a11y_value(sentence(&board::binding(n)))
                            .color(INK)
                            .truncate(),
                    ))
                    .child(entry("Cables", mono(cables.to_string()).color(INK)))
            });
        if !s.editor.routed(&n.id) {
            body = body.child(
                label("No complete route. Connect a source through this node to an output.")
                    .color(ORANGE)
                    .w_full()
                    .wrap(),
            );
        }
        body = match n.kind {
            Kind::Input | Kind::Output => io(s, n, body.child(rule()), width),
            Kind::Plugin => plugin(s, n, body.child(rule()), width),
            Kind::Midi => body
                .child(rule())
                .child(plate("MIDI source"))
                .child(
                    label(
                        n.midi_binding
                            .as_ref()
                            .map_or("Unassigned", |m| m.name.as_str()),
                    )
                    .w_full()
                    .wrap(),
                )
                .child(button(
                    "midi-options",
                    "MIDI controls",
                    State::mapping_panel,
                ))
                .child(button("panic", "All notes off", State::panic_midi)),
        };
        let id = n.id.clone();
        pane = pane.child(body).child(rule()).child(
            commands()
                .children(
                    (n.kind != Kind::Output)
                        .then(|| button("connect", "Connect", move |s| s.wire(&id))),
                )
                .child(spacer())
                .child(
                    danger("remove", "Remove", State::remove).off(s.editor.graph.is_last_io(&n.id)),
                ),
        );
        return pane;
    }
    pane.child(body)
}

fn io(s: &State, n: &Node, mut body: El, width: f32) -> El {
    let input = n.kind == Kind::Input;
    let gain = if input {
        s.session.input_gain
    } else {
        s.session.output_gain
    };
    let name = if input { "input" } else { "output" };
    let channels = s.session.caps.as_ref().map(|c| {
        if input {
            &c.input_channel_names
        } else {
            &c.output_channel_names
        }
    });
    let count = channels.map_or(8, Vec::len);
    let stereo = n.binding.as_ref().is_some_and(|b| b.channels.len() == 2);
    let channel = n
        .binding
        .as_ref()
        .and_then(|b| b.channels.first())
        .copied()
        .unwrap_or_default();
    let db = s.levels.db(&n.id).filter(|_| s.running());
    let bar = s.levels.bar(&n.id, board::segments(width));
    let bar = bar.filter(|_| s.running());
    let rms = s
        .levels
        .level(&n.id)
        .filter(|_| s.running())
        .map(|l| l.rms_db());
    let (a, b) = (n.id.clone(), n.id.clone());
    body = body
        .child(plate("Level"))
        .child(board::meter(width, 11., bar, db.is_some_and(|v| v >= 0.)))
        .child(
            row()
                .w_full()
                .gap(8.)
                .child(reading("Peak", db, INK))
                .child(reading("RMS", rms, MUTED)),
        )
        .child(rule())
        .child(plate(&format!("Master {name} gain")))
        .child(
            row()
                .key("gain-row")
                .w_full()
                .gap(6.)
                .center_y()
                .child(
                    tool(
                        "gain-down",
                        &format!("Decrease {name} gain by one decibel"),
                        MINUS,
                        move |s| chrome::Gain::master(input).press(s, -1.),
                    )
                    .w(44.)
                    .border(1., border_color(LINE)),
                )
                .child(chrome::gain_readout("gain-value", input, gain))
                .child(
                    tool(
                        "gain-up",
                        &format!("Increase {name} gain by one decibel"),
                        PLUS,
                        move |s| chrome::Gain::master(input).press(s, 1.),
                    )
                    .w(44.)
                    .border(1., border_color(LINE)),
                ),
        )
        .child(rule())
        .child(plate("Device channels"))
        .child(
            segmented(
                "Mono or stereo",
                [
                    segment("mono", "Mono", !stereo, move |s| s.bind(&a, channel, false)),
                    segment("stereo", "Stereo", stereo, move |s| {
                        s.bind(&b, channel.min(count.saturating_sub(2) as u32) & !1, true)
                    })
                    .off(count < 2),
                ],
            )
            .key("channel-mode"),
        );
    if channels.is_none() {
        body = body.child(
            low(mono("Offline · choose a device to see its channels"))
                .w_full()
                .wrap(),
        );
    }
    // The number, and a pair's two names under each other if one line is short.
    let letters = |text: &str| text.chars().count();
    let room = ((width - 38.) / LETTER) as usize;
    let digits = if stereo { 7 } else { 4 };
    let names = channels.map(|all| {
        let widest = all.iter().map(|name| letters(name)).max().unwrap_or(0);
        let beside = all
            .chunks(2)
            .map(|two| two.iter().map(|n| letters(n)).sum::<usize>() + 3);
        let one_line = if stereo {
            digits + beside.max().unwrap_or(0) <= room
        } else {
            digits + widest <= room
        };
        let short = (digits + widest > room && !all.is_empty())
            .then(|| shortened(all, room.saturating_sub(digits)));
        (one_line, short)
    });
    let mut list = col()
        .key("channel-list")
        .w_full()
        .padding(1.)
        .border(1., border_color(LINE));
    for i in (0..count.saturating_sub(stereo as usize)).step_by(if stereo { 2 } else { 1 }) {
        let id = n.id.clone();
        let name = if let Some(ch) = channels {
            if stereo {
                format!("{} + {}  {} / {}", i + 1, i + 2, ch[i], ch[i + 1])
            } else {
                format!("{}  {}", i + 1, ch[i])
            }
        } else if stereo {
            format!("Channels {} + {}", i + 1, i + 2)
        } else {
            format!("Channel {}", i + 1)
        };
        let selected = channel == i as u32;
        let ink = if selected { INK } else { MUTED };
        let line = |text: String| label(text).color(ink).min_w(0.).truncate();
        let row = row()
            .key("line")
            .w_full()
            .center_y()
            .gap(9.)
            .a11y_hidden()
            .child(socket(selected));
        let mut entry = control(format!("channel-{i}"), name.clone(), move |s| {
            s.bind(&id, i as u32, stereo)
        })
        .checked(selected)
        .w_full()
        .px(8.)
        .border(1., Color::TRANSPARENT)
        .fill(if selected { RAISED } else { SURFACE });
        // The names that a device gives its channels stay as they are.
        entry = match (channels, &names) {
            (Some(all), Some((one_line, short))) if !one_line => {
                let part = |at: usize| short.as_ref().map_or(&all[at], |s| &s[at]).clone();
                let number = if stereo {
                    format!("{} + {}", i + 1, i + 2)
                } else {
                    (i + 1).to_string()
                };
                let mut two = col().min_w(0.).grow(1.).child(line(part(i)));
                if stereo {
                    two = two.child(line(part(i + 1)));
                    entry = entry.h(46.);
                }
                entry
                    .help(name)
                    .child(row.child(line(number).shrink_by(0.)).child(two))
            }
            _ => {
                let shown = line(name.clone()).key("name");
                let shown = if channels.is_some() {
                    shown
                } else {
                    low(shown)
                };
                entry
                    .help_when_descendant_truncated("line/name", name, None)
                    .child(row.child(shown))
            }
        };
        list = list.children((i > 0).then(rule)).child(entry);
    }
    body = body.child(list);
    if !input {
        let source = n.id.clone();
        body = body.child(button("monitor-output", "Extra output", move |s| {
            if !s.headphones.active() {
                s.headphones.source = source.clone();
            }
            s.open(Dialog::Headphones);
        }));
    }
    body.child(button("change-device", "Change devices", |s| {
        s.open(Dialog::Devices)
    }))
}

fn wire(s: &State, c: &Connection, mut list: El, width: f32) -> El {
    let g = &s.editor.graph;
    let (Some(a), Some(b)) = (g.node(&c.source), g.node(&c.target)) else {
        return list;
    };
    // The cable on the board is lit by the same rule, in the same colour.
    let (word, ink) = board::passage(s, c, a);
    let ends = format!("{} → {}", a.name, b.name);
    let read = format!("{} to {}", a.name, b.name);
    list = list
        .child(title(ends, read, ink))
        .child(
            col()
                .w_full()
                .gap(5.)
                .child(entry(
                    "Type",
                    low(mono(if c.midi { "MIDI cable" } else { "Audio cable" })).color(INK),
                ))
                .child(entry("State", said(word, ink))),
        )
        .child(rule());
    if c.midi {
        list = list.child(plate("MIDI channels"));
        let (a1, b1) = (a.id.clone(), b.id.clone());
        let every = c.midi_channels.is_empty();
        list = list.child(
            chip("all-channels", "all channels", every, move |s| {
                s.midi_filter(&a1, &b1, &[])
            })
            .label("All channels"),
        );
        for bank in 0..4 {
            let mut line = row().w_full().gap(4.);
            for ch in bank * 4 + 1..=bank * 4 + 4 {
                let (left, right) = (a.id.clone(), b.id.clone());
                let mut channels = c.midi_channels.clone();
                let selected = channels.contains(&ch);
                if selected {
                    channels.retain(|c| *c != ch);
                } else {
                    channels.push(ch);
                }
                line = line.child(
                    chip(
                        format!("midi-channel-{ch}"),
                        ch.to_string(),
                        selected,
                        move |s| s.midi_filter(&left, &right, &channels),
                    )
                    .px(3.)
                    .grow(1.),
                );
            }
            list = list.child(line);
        }
    } else {
        let pairs = g.channel_pairs(c);
        list = list.child(plate("Channel map"));
        // A row for each channel that leaves, with the ones it can go into. Two
        // fit beside its name at every width, and more go on to the next line.
        let each = ((width - NAMES - 6.) * 0.5).floor();
        for from in 0..a.output_channels() {
            let mut line = row().w(width - NAMES).gap(6.).flex_wrap();
            for to in 0..b.input_channels() {
                let (left, right) = (a.id.clone(), b.id.clone());
                let mut next = pairs.clone();
                let selected = pairs.contains(&(from, to));
                if selected {
                    next.retain(|pair| *pair != (from, to));
                } else {
                    next.push((from, to));
                }
                let title = format!("Out {} to in {}", from + 1, to + 1);
                let disabled = next.is_empty();
                line = line.child(
                    choice(
                        format!("pair-{from}-{to}"),
                        title,
                        format!("in {}", to + 1),
                        selected,
                        move |s| s.channel_map(&left, &right, &next),
                    )
                    .w(each)
                    .off(disabled),
                );
            }
            list = list.child(entry(&format!("Out {}", from + 1), line));
        }
        let (a, b) = (a.id.clone(), b.id.clone());
        list = list.child(button("default-map", "Reset channel map", move |s| {
            s.channel_map(&a, &b, &[])
        }));
    }
    list
}

/// Keep the timing switch in view even when a preset has customized all six card slots.
/// A request changes the saved setting. The engine switches clocks on a quiescent apply.
fn voice_timing(s: &State, n: &Node, width: f32, [held, lit]: [bool; 2]) -> Option<El> {
    use crate::library::voice::{ai_delay, is_companion, NOISE_REDUCTION};
    let id = &n.id;
    let switch = s.params.param(id, NOISE_REDUCTION)?;
    if !is_companion(&n.path) || switch.name != "AI noise reduction" {
        return None;
    }
    let requested = switch.value >= 0.5;
    let rate = s.session.rate;
    let live = s.session.latencies.get(id).copied();
    let delay = ai_delay(rate);
    let target = if requested { delay.unwrap_or(0) } else { 0 };
    let pending = live.is_some_and(|actual| actual != target);
    let node = id.clone();
    // The model has no version for any other rate. Without one there is nothing to say yet.
    let impossible = delay.is_none() && rate > 0;
    let mut panel = col().key("voice-timing").w_full().gap(6.).child(
        toggle_held(
            "voice-ai",
            "AI noise reduction",
            "Reduce background noise on this computer.",
            impossible.then_some("needs 44.1, 48 or 96 kHz"),
            requested,
            move |s| s.adjust(&node, NOISE_REDUCTION, if requested { 0. } else { 1. }),
        )
        .pending(held),
    );
    // `30.0 ms (1440 smp)`, as in the status bar, and what is said for it.
    let ms = |samples: u32| format!("{:.1} ms", 1000. * samples as f64 / rate as f64);
    let reading = |samples: u32| match samples {
        0 => ("none".to_owned(), "None".to_owned()),
        _ => (
            format!("{} ({samples} smp)", ms(samples)),
            format!("{}, {samples} samples", ms(samples)),
        ),
    };
    let line = |name: &str, (shown, said): (String, String)| {
        entry(name, mono(shown).a11y_value(said).color(INK).wrap())
    };
    let mut rows = Vec::new();
    match (delay, live) {
        (None, _) if impossible => rows.push(line("Delay", reading(0))),
        (None, _) | (_, None) => {
            let word = "checking…".to_owned();
            rows.push(line("Delay", (word, "Checking…".into())));
        }
        (_, Some(now)) if pending => {
            let short = |samples| match samples {
                0 => "none".to_owned(),
                _ => ms(samples),
            };
            let [from, to] = [now, target].map(short);
            let said = format!("{from} now, {to} once applied");
            rows.push(line("Delay", (format!("{from} → {to}"), sentence(&said))));
            rows.push(entry("Change", flag("not applied", ORANGE)));
        }
        (Some(with), Some(0)) => {
            rows.push(line("Delay", reading(0)));
            rows.push(line("With AI", reading(with)));
        }
        (_, Some(now)) => rows.push(line("Delay", reading(now))),
    }
    panel = panel.child(col().key("voice-delay").w_full().gap(5.).children(rows));
    if pending {
        panel = panel
            .child(
                label("Applying briefly interrupts audio.")
                    .w_full()
                    .wrap()
                    .color(MUTED),
            )
            .child(
                button(
                    "apply-voice-timing",
                    "Apply AI change",
                    State::apply_voice_timing,
                )
                .w_full()
                .pending(held),
            );
    }
    if let Some(amount) = s.params.param(id, crate::library::voice::NOISE_AMOUNT) {
        panel = panel.child(param_row(s, id, amount, width, [held, lit]));
    }
    Some(panel)
}

fn plugin(s: &State, n: &Node, mut body: El, width: f32) -> El {
    let id = &n.id;
    let (a, b, c, d) = (id.clone(), id.clone(), id.clone(), id.clone());
    if let Some(blocked) = s.blocked(&n.path) {
        let path = blocked.path.clone();
        body = body
            .child(spelled(label, "This plug-in is blocked.").color(DANGER))
            .children(board::loads(s, n).then(|| {
                label("It plays on in the live route until the next apply.")
                    .key("blocked-plays")
                    .w_full()
                    .wrap()
            }))
            .child(label(blocked.reason.clone()).w_full().wrap())
            .child(mono(n.path.clone()).selectable(true).wrap().w_full())
            .child(
                label("Only unblock a file you trust. Retrying can start monitoring.")
                    .w_full()
                    .wrap()
                    .color(MUTED),
            )
            .child(
                button("retry-blocked", "Unblock and retry", move |s| {
                    s.unblock_and_retry(path.clone())
                })
                .data(steady::Once)
                .pending(s.busy()),
            )
            .child(rule());
    } else if let Some(reason) = s.fault(n) {
        body = body
            .child(label(reason).color(DANGER).w_full().wrap())
            .child(mono(n.path.clone()).selectable(true).wrap().w_full())
            .child(rule());
    } else if s.dropped_out(n) {
        body = body
            .child(
                label("This effect stopped working while audio was running.")
                    .key("effect-stopped")
                    .color(DANGER)
                    .w_full()
                    .wrap(),
            )
            .child(
                label("Audio continues without it. Reload it to try again. If it stops again, replace or remove it.")
                    .w_full()
                    .wrap()
                    .color(MUTED),
            )
            .child(rule());
    } else if s.is_pending(n) {
        body = body.child(low(mono("Not yet live")).color(ORANGE));
    }
    // Route updates are brief and frequent. Hold the controls, so that a
    // focused one does not lose the keyboard on every edit.
    let held = s.busy() || s.session.changed;
    // The words of the card, whose names begin with them as well.
    let sign = |key: &str, word: &str, does: &str, action: Box<dyn Fn(&mut State)>| {
        let name = format!("{word}: {does} of {}", n.name);
        control(key, name, action).child(caption(word, MUTED))
    };
    let editor = if s.controls_in_inspector(id) {
        // Works at any time. While stopped it says how to get the controls.
        sign(
            "open-editor",
            "GUI",
            "show the controls",
            Box::new(move |s| s.plugin_window(&c, false)),
        )
        .help("Go to this effect's controls below. It has no separate window.")
    } else {
        sign(
            "open-editor",
            "GUI",
            "open the window",
            Box::new(move |s| s.plugin_window(&c, false)),
        )
        .help("Open the plugin's own window")
        .description("")
        .pending(held)
        .off(!s.running())
    };
    let pages = sign(
        "edit-pages",
        "Cfg",
        "edit pages",
        Box::new(State::open_pages),
    )
    .help("Choose the controls on the card, and their pages")
    .description("");
    // Two columns. In a compact panel "midi learn" just fits in one.
    let half = (width + 2. - 6.) / 2.;
    let half = |control: El| control.w(half).px(4.);
    let actions = col()
        .key("inspector-actions")
        .w_full()
        .gap(6.)
        .child(
            row()
                .w_full()
                .gap(6.)
                .child(half(midi::bar::marked(
                    s,
                    chip("bypass", "bypass", n.bypassed, move |s| {
                        s.runtime_toggle(&a, true)
                    })
                    .label("Bypass"),
                    &Target::bypass(n.id.clone()),
                )))
                .child(half(midi::bar::marked(
                    s,
                    chip("mute", "mute", n.muted, move |s| {
                        s.runtime_toggle(&b, false)
                    })
                    .label("Mute"),
                    &Target::mute(n.id.clone()),
                ))),
        )
        .child(
            row().w_full().gap(6.).child(half(editor)).child(half(
                button("reload-plugin", "Reload", move |s| {
                    s.plugin_window(&d, true)
                })
                .pending(held)
                .off(!s.running()),
            )),
        )
        .child(
            row()
                .w_full()
                .gap(6.)
                .child(half(button(
                    "learn-plugin",
                    "MIDI learn",
                    State::learn_control,
                )))
                .child(half(pages)),
        );
    body = body.child(actions).child(rule());
    if !s.running() {
        // Without its device the audio cannot be started, and comes back by itself or not.
        let needs = match s.lost() {
            None => "Start audio to load the plug-in and its controls.",
            Some(true) => {
                "Audio disconnected. The plug-in and its controls load when the device is back."
            }
            Some(false) => RECONNECT_OFF,
        };
        return body
            .child(
                spelled(label, needs)
                    .key("start-needs")
                    .w_full()
                    .wrap()
                    .color(MUTED),
            )
            .child(
                // A start that waits is taken back in the header, where the button says so.
                primary("start-from-node", "Start audio", State::start_audio)
                    .description(needs)
                    .data(steady::Once)
                    .pending(s.busy() || s.started()),
            );
    }
    let lit = !n.bypassed && !n.muted && !s.dropped_out(n);
    let timing = voice_timing(s, n, width, [held, lit]);
    let has_timing = timing.is_some();
    if let Some(panel) = timing {
        body = body.child(panel).child(rule());
    }
    let ids = s.param_ids(id);
    let page = s.param_page.min(ids.len().saturating_sub(1) / PAGE);
    let pages = ids.len().div_ceil(PAGE);
    if let Some(error) = s.params.error(id) {
        let id = id.clone();
        body = body
            .child(label(error).w_full().wrap().color(DANGER))
            .child(button("retry-params", "Retry controls", |_| {}).on_press(
                move |s: &mut State, tx: &mut Tx| {
                    // The message and this button go away.
                    s.params.retry(&id);
                    tx.focus("field-params", tx.by_keys());
                },
            ));
    }
    let view = crate::pages::View::new(n, &s.params);
    if view.grids.len() > 1 {
        let keys = [
            ("prev-page", "Previous plug-in page"),
            ("next-page", "Next plug-in page"),
        ];
        let turn = |s: &mut State, by| s.change_plugin_page(by);
        let at = [view.page, view.grids.len()];
        body = body.child(pager("Page on the card", keys, at, turn).key("card-pager"));
    }
    body = body
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(plate("Parameters"))
                .child(
                    mono(format!("{}", ids.len()))
                        .role("status")
                        .label(format!("{} matching parameters", ids.len())),
                ),
        )
        .child(
            // `filter_params` goes back to the first page with a new text.
            field("field-params", "Find a parameter", &s.param_search, |s| {
                &mut s.param_search
            })
            .w_full(),
        );
    if pages > 1 {
        let keys = [("prev-controls", "Previous"), ("next-controls", "Next")];
        let turn = |s: &mut State, by| s.page(by);
        let at = [page, pages];
        body = body.child(pager("Page of this list", keys, at, turn).key("controls-pager"));
    }
    if ids.is_empty() {
        body = body.child(
            low(mono(match s.params.phase(id) {
                ParamPhase::Discovering | ParamPhase::Idle => "Loading controls…",
                ParamPhase::Ready if !s.param_search.text.is_empty() => "No matching controls",
                ParamPhase::Ready => "No exposed controls",
                ParamPhase::Failed => "Control list unavailable",
            }))
            .w_full()
            .wrap(),
        );
    } else {
        let start = page * PAGE;
        let end = (start + PAGE).min(ids.len());
        let mut list = col().key("parameter-list").w_full();
        for &key in &ids[start..end] {
            use crate::library::voice::{NOISE_AMOUNT, NOISE_REDUCTION};
            if has_timing && matches!(key, NOISE_REDUCTION | NOISE_AMOUNT) {
                continue;
            }
            if let Some(p) = s.params.param(id, key) {
                list = list
                    .child(rule())
                    .child(param_row(s, id, p, width, [held, lit]));
            }
        }
        body = body.child(list);
    }
    body
}

fn param_row(s: &State, id: &str, p: &Param, width: f32, flags: [bool; 2]) -> El {
    let meter = s
        .levels
        .plugin_meters(id)
        .iter()
        .find(|m| m.param_id == p.id);
    let mark = knobs::mapped(s, id, p.id).then(|| midi::mark(s, id, p.id));
    let row = param(id, p, width, flags, mark, meter);
    midi::bar::marked(s, row, &Target::param(id.to_owned(), p.id))
}

fn param(
    id: &str,
    p: &Param,
    w: f32,
    [held, lit]: [bool; 2],
    mark: Option<(Color, &'static str)>,
    meter: Option<&crate::levels::PluginMeter>,
) -> El {
    let (value, key) = (meter.map_or(p.value, |m| m.value), p.id);
    let display = meter
        .filter(|m| !m.display.is_empty())
        .map(|m| m.display.clone())
        .or_else(|| p.text())
        .unwrap_or_else(|| format!("{:.1}%", value * 100.));
    // The box of a selector has its value in it.
    let listed = !p.read_only() && (2..=128).contains(&p.options.len());
    let mut entry = col()
        .key(format!("parameter-{key}"))
        .w_full()
        .py(8.)
        .gap(2.)
        .child(
            row()
                .w_full()
                .gap(6.)
                .center_y()
                .children(mark.map(mapped_mark))
                .child(
                    low(mono(p.name.clone()))
                        .min_w(0.)
                        .grow(1.)
                        .truncate()
                        .help_when_truncated(p.name.clone()),
                )
                .children(
                    (!listed).then(|| mono(display.clone()).max_w(w * 0.45).truncate().color(INK)),
                ),
        );
    if p.read_only() {
        return entry.child(board::meter(w, 7., Some(60. * value as f32 - 60.), false));
    }
    let step = if p.steps > 0 {
        1. / p.steps as f64
    } else {
        0.01
    };
    let a = id.to_string();
    let b = a.clone();
    let c = a.clone();
    let d = a.clone();
    let e = a.clone();
    let f = a.clone();
    let default = p.default;
    // The rest of the row is its two buttons and the gaps. `w` leaves out the
    // two points next to the scroll bar.
    let track = w + 2. - 64.;
    let ink = knobs::set_ink(lit);
    let slider = if listed {
        let selected = p.selected_option();
        let options: Vec<_> = p
            .options
            .iter()
            .enumerate()
            .filter_map(|(i, name)| {
                Some((
                    if name.trim().is_empty() {
                        format!("Option {}", i + 1)
                    } else {
                        name.clone()
                    },
                    p.option_value(i)?,
                ))
            })
            .collect();
        let current = selected
            .and_then(|index| options.get(index))
            .map(|v| v.0.clone())
            .unwrap_or_else(|| display.clone());
        let node = id.to_owned();
        let name = p.name.clone();
        el().key(format!("value-{key}"))
            .focusable(true)
            .role("button")
            .label(format!("{} · {}. Choose a value", p.name, current))
            .size(track, 34.)
            .px(10.)
            .fill(BG)
            .border(1., border_color(EDGE))
            .hover_border(INK)
            .pending(held)
            .center_y()
            .on_press(move |_: &mut State, tx: &mut Tx| {
                let mut menu = menu::titled(&*name);
                let mut values = Vec::with_capacity(options.len());
                for (index, (caption, v)) in options.iter().enumerate() {
                    values.push(*v);
                    menu = menu.item(
                        rune::PopupItem::new(index.to_string(), caption.clone())
                            .checked(selected == Some(index)),
                    );
                }
                let id = node.clone();
                menu::offer(
                    tx,
                    menu,
                    format!("value-{key}"),
                    move |s: &mut State, choice, _| {
                        if let Some(v) = choice
                            .and_then(|i| i.parse::<usize>().ok())
                            .and_then(|i| values.get(i))
                        {
                            s.adjust(&id, key, *v);
                        }
                    },
                );
            })
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(4.)
                    .a11y_hidden()
                    .child(mono(current).color(INK).min_w(0.).grow(1.).truncate())
                    .child(arrowhead(Turn::Down, 12., MUTED)),
            )
    } else {
        el().key(format!("value-{key}"))
            .focusable(true)
            .role("slider")
            .label(p.name.clone())
            .range_value(value, 0., 1.)
            .range_step(step)
            .a11y_value(display)
            .pending(held)
            .size(track, 34.)
            .center_y()
            .on_step(move |s: &mut State, steps, _| s.adjust(&a, key, value + steps as f64 * step))
            .on_set_value(move |s: &mut State, v, _| s.adjust(&b, key, v))
            .on_key(move |s: &mut State, event, _| {
                let next = match event.key {
                    Key::Left | Key::Down => value - step,
                    Key::Right | Key::Up => value + step,
                    Key::Home => 0.,
                    Key::End => 1.,
                    Key::PageUp => value + step * 10.,
                    Key::PageDown => value - step * 10.,
                    Key::Delete | Key::Backspace => default,
                    _ => return false,
                };
                s.adjust(&c, key, next);
                true
            })
            .on_drag(move |s: &mut State, d: &mut Drag, _| {
                if d.phase == Phase::Down {
                    d.data = value as f32;
                }
                let v = if d.cancelled() {
                    d.data
                } else {
                    (d.x - 4.) / (d.w - 8.)
                };
                s.adjust(&f, key, v as f64);
            })
            .child(el().size(track, 2.).fill(border_color(EDGE)).a11y_hidden())
            .child(
                el().absolute(0., 16.)
                    .size(track * value as f32, 2.)
                    .fill(ink)
                    .a11y_hidden(),
            )
            .child(
                el().absolute((track - 8.) * value as f32, 9.)
                    .size(8., 16.)
                    .fill(ink)
                    .a11y_hidden(),
            )
    };
    let slider = if let Some((_, says)) = mark {
        slider.description(says)
    } else {
        slider
    };
    entry = entry.child(
        row()
            .gap(4.)
            .center_y()
            .child(slider)
            .child(
                flush(tool(
                    &format!("reset-{key}"),
                    &format!("Reset {}", p.name),
                    "M5 4 V10 H11 M5 10 A8 8 0 1 1 5 16",
                    move |s| s.adjust(&d, key, default),
                ))
                .pending(held),
            )
            .child(
                flush(tool(
                    &format!("learn-{key}"),
                    &format!("MIDI learn {}", p.name),
                    ROUTE,
                    move |s| s.learn_target(Target::param(e.clone(), key)),
                ))
                .pending(held)
                .off(!p.eligible() || !p.automatable()),
            ),
    );
    entry
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{graph::Graph, pages::fixture};
    use rune::{App, AppSpec, Env, Runtime};

    const PLUGIN: usize = 2;

    fn stage(s: &State, cx: &mut Cx<State>) -> El {
        cx.press_on_return();
        cx.help_look(HelpLook::system(true).on_focus(true));
        let (w, h) = cx.window_size();
        panel(s, w, h, h)
    }
    /// The panel alone, for a running patch with one plug-in of ten controls.
    fn driver(w: f32, h: f32, scene: impl Fn(&mut State) + 'static) -> Runtime<State> {
        let app = App::new(AppSpec {
            on_key: Some(State::key_down),
            ..AppSpec::new("PatchTray inspector tests", (w, h), State::default, stage)
        })
        .init(move || {
            let mut s = State::default();
            fixture::open(&mut s, 10);
            s.dialog = Dialog::None;
            s.session.running = true;
            scene(&mut s);
            s.inspector = true;
            s
        });
        let mut rt = app
            .on_key_capture(State::key_first)
            .headless_runtime((w, h), Env::new(true, 1.));
        rt.frame(0.);
        rt
    }
    fn select(s: &mut State, wanted: Kind) {
        let nodes = &s.editor.graph.nodes;
        let id = nodes.iter().find(|n| n.kind == wanted).unwrap().id.clone();
        s.select(&id, false);
    }
    fn cable(s: &mut State) {
        s.session.committed = Some(s.editor.graph.clone());
        let link = s.editor.graph.connections[0].clone();
        s.select_wire(&link.source, &link.target);
    }
    /// Controls of every kind: a list, a meter and a knob without steps.
    fn detail(s: &mut State) {
        select(s, Kind::Plugin);
        let id = s.pages.node.clone();
        assert!(s.params.ingest(
            24,
            &serde_json::json!({"schema_version":1,"node_id":id,"plugin_generation":"5",
            "catalog_revision":1,"patches":[
                {"id":0,"widgetType":"Dropdown","discreteOptions":["Low","A much longer name than fits","High"]},
                {"id":3,"widgetType":"Meter"}]})
            .to_string()
        ));
    }
    fn label_of(rt: &Runtime<State>, key: &str) -> Option<String> {
        let all = rt.elements().into_iter();
        let found = all.filter(|e| e.key.as_deref() == Some(key)).last()?;
        found.label.map(|l| l.to_string())
    }

    #[test]
    fn everything_is_named_and_fits_the_width() {
        type Setup = fn(&mut State);
        let states: [(&str, Setup); 7] = [
            ("input", |s| select(s, Kind::Input)),
            ("output", |s| select(s, Kind::Output)),
            ("plug-in", detail),
            ("bypassed", |s| {
                detail(s);
                s.editor.graph.nodes[PLUGIN].bypassed = true;
            }),
            ("stopped", |s| {
                detail(s);
                s.session.running = false;
            }),
            ("held", |s| {
                detail(s);
                s.session.pending = true;
            }),
            ("cable", cable),
        ];
        let mut issues = vec![];
        for (name, scene) in states {
            for (w, h) in [(304., 640.), (254., 640.), (254., 200.)] {
                let rt = driver(w, h, scene);
                let audit = crate::ui::heard::audit(&rt);
                issues.extend(audit.iter().map(|i| format!("{name}/{w}/{h}: {i:?}")));
                for e in rt.elements() {
                    let [x, _, width, _] = e.rect;
                    if x < -0.6 || x + width > w + 0.6 {
                        issues.push(format!("{name}/{w}/{h}: {} does not fit", e.path));
                    }
                }
            }
        }
        assert!(issues.is_empty(), "{}", issues.join("\n"));
    }

    /// What Voice adds to the way of the sound is a reading, and so is all that can stand
    /// in for one. Only a change that waits has a sentence: what applying it interrupts.
    #[test]
    #[cfg(feature = "inspection")]
    fn the_delay_of_voice_is_a_reading_in_every_state() {
        const NOW: &str = "30.0 ms (1440 smp)";
        const COST: &str = "Applying briefly interrupts audio.";
        type Case = (
            &'static str,
            u32,
            Option<u32>,
            bool,
            &'static [&'static str],
        );
        let states: [Case; 6] = [
            ("with AI", 48_000, Some(1440), true, &["Delay", NOW]),
            (
                "without",
                48_000,
                Some(0),
                false,
                &["Delay", "none", "With AI", NOW],
            ),
            ("at 88.2 kHz", 88_200, Some(0), true, &["Delay", "none"]),
            ("not read yet", 48_000, None, true, &["Delay", "checking…"]),
            (
                "switched off",
                48_000,
                Some(1440),
                false,
                &["Delay", "30.0 ms → none", "Change", "[ not applied ]"],
            ),
            (
                "switched on",
                48_000,
                Some(0),
                true,
                &["Delay", "none → 30.0 ms", "Change", "[ not applied ]"],
            ),
        ];
        for (name, rate, live, on, expected) in states {
            for w in [304., 254.] {
                let rt = driver(w, 900., move |s| {
                    fixture::voice(s, on);
                    s.dialog = Dialog::None;
                    s.session.rate = rate;
                    let id = s.pages.node.clone();
                    s.session.latencies = live.map(|samples| (id, samples)).into_iter().collect();
                });
                let all = rt.elements();
                let text = |key: &str| -> Vec<String> {
                    let of = all.iter().find(|e| e.key.as_deref() == Some(key)).unwrap();
                    let inside = format!("{}/", of.path);
                    let texts = all.iter().filter(|e| e.path.starts_with(&inside));
                    texts
                        .filter_map(|e| Some(e.text.as_deref()?.to_owned()))
                        .collect()
                };
                let at = format!("{name} at {w}");
                assert_eq!(text("voice-delay"), expected, "{at}");
                let waits = name.starts_with("switched");
                assert_eq!(rt.find("apply-voice-timing").is_some(), waits, "{at}");
                let timing = text("voice-timing");
                let sentences: Vec<_> = timing.iter().filter(|t| t.ends_with('.')).collect();
                assert_eq!(sentences, if waits { vec![COST] } else { vec![] }, "{at}");
                // Why the switch does nothing at this rate is in its name.
                let switch = crate::ui::heard::hear(&rt, "voice-ai");
                let held = if rate == 88_200 {
                    ", needs 44.1, 48 or 96 kHz"
                } else {
                    ""
                };
                assert_eq!(switch.name, format!("AI noise reduction{held}"), "{at}");
                assert_eq!(
                    switch.description,
                    "Reduce background noise on this computer."
                );
                let audit = crate::ui::heard::audit(&rt);
                assert!(audit.is_empty(), "{at}: {audit:#?}");
                for e in &all {
                    let [x, _, width, _] = e.rect;
                    assert!(x > -0.6 && x + width < w + 0.6, "{at}: {}", e.path);
                }
            }
        }
    }

    #[test]
    fn the_last_command_stays_in_reach_at_every_height() {
        for (scene, key) in [
            (detail as fn(&mut State), "remove"),
            (cable as fn(&mut State), "disconnect"),
        ] {
            for h in [120., 400., 900.] {
                let rt = driver(254., h, scene);
                let (_, y) = rt.find(key).expect("a command");
                assert!(y > h - 40. && y < h, "{key} is at {y} of {h}");
            }
        }
    }

    #[test]
    fn a_low_panel_still_shows_how_to_start() {
        // The panel's height in a window of 640 by 480.
        let rt = driver(254., 404., |s| {
            detail(s);
            s.session.running = false;
        });
        let all = rt.elements();
        let key = |key: &str| all.iter().find(|e| e.key.as_deref() == Some(key)).unwrap();
        let ([_, y, _, h], [_, top, _, room]) =
            (key("start-from-node").rect, key("inspector-body").rect);
        assert!(y + h <= top + room, "{y} + {h} is below {top} + {room}");
        let word = |word: &str| all.iter().any(|e| e.text.as_deref() == Some(word));
        assert!(word("[ idle ]") && word("VST3 plugin"));
    }

    #[test]
    fn short_captions_keep_their_full_names() {
        let mut rt = driver(304., 640., cable);
        for (key, name) in [
            ("pair-0-0", "Out 1 to in 1"),
            ("disconnect", "Disconnect cable"),
            ("default-map", "Reset channel map"),
        ] {
            assert_eq!(label_of(&rt, key).as_deref(), Some(name));
        }
        let before = rt.state.editor.graph.connections.len();
        let (x, y) = rt.find("disconnect").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
        assert_eq!(rt.state.editor.graph.connections.len(), before - 1);
    }

    #[test]
    fn the_state_is_written_beside_its_light() {
        let shown = |scene: fn(&mut State), word: &str| {
            let rt = driver(304., 640., scene);
            let found = rt
                .elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(word));
            assert!(found, "no {word}");
        };
        shown(detail, "[ active ]");
        shown(
            |s| {
                detail(s);
                s.editor.graph.nodes[PLUGIN].muted = true;
            },
            "[ muted ]",
        );
        shown(
            |s| {
                select(s, Kind::Output);
                s.session.running = false;
            },
            "[ idle ]",
        );
        shown(
            |s| {
                let mut graph = Graph::starter(1, 2);
                graph.insert_plugin("C:/Fx/Amp.vst3", "Amp", None).unwrap();
                graph.connections.clear();
                s.editor.load(graph);
                select(s, Kind::Input);
            },
            "[ unrouted ]",
        );
    }

    fn focused(rt: &Runtime<State>) -> Option<String> {
        let mut all = rt.elements().into_iter();
        all.find(|e| e.focused).and_then(|e| e.key)
    }
    type Edit = fn(&mut State);
    /// Every change that adds or removes a line above a control, or switches
    /// between the panel's low and high and narrow and wide forms.
    fn panel_keeps_the_keyboard(stage: Edit) {
        const HIGH: (f32, f32) = (304., 900.);
        fn blocked(s: &mut State) {
            let path = s.editor.graph.nodes[PLUGIN].path.clone();
            s.files.quarantine = vec![crate::plugin_probe::PluginQuarantineRecord {
                path,
                fingerprint: String::new(),
                probe_status: "crashed".into(),
                stage: "load".into(),
                reason: "It closed while loading.".into(),
                updated_at_ms: 0,
                manual: false,
            }];
        }
        fn failed(s: &mut State) {
            let n = &s.editor.graph.nodes[PLUGIN];
            let failure = (n.id.clone(), n.path.clone(), "It did not load.".into());
            s.session.failed_plugin = Some(failure);
        }
        fn pending(s: &mut State) {
            s.session.committed = Some(s.editor.graph.clone());
            s.session.changed = true;
            s.editor.graph.nodes[PLUGIN].bypassed = true;
        }
        fn unrouted(s: &mut State) {
            let mut graph = s.editor.graph.clone();
            graph.connections.clear();
            let selected = s.editor.selected.clone();
            s.editor.commit(graph, true);
            s.editor.selected = selected;
        }
        let edits: [(&str, (f32, f32), Edit); 9] = [
            ("blocked", HIGH, blocked),
            ("failed", HIGH, failed),
            ("pending", HIGH, pending),
            ("unrouted", HIGH, unrouted),
            ("stopped", HIGH, |s| s.session.running = false),
            ("busy", HIGH, |s| s.session.pending = true),
            ("narrow", (254., 900.), |_| {}),
            ("low", (304., 400.), |_| {}),
            ("page", HIGH, |s| s.change_plugin_page(1)),
        ];
        let restage = move |s: &mut State| {
            *s = State::default();
            fixture::open(s, 10);
            s.dialog = Dialog::None;
            s.session.running = true;
            stage(s);
            s.inspector = true;
        };
        let mut rt = driver(HIGH.0, HIGH.1, |_| {});
        rt.update(move |s, _| restage(s));
        rt.frame(0.016);
        let able = |e: &rune::ElementInfo| e.focusable && !e.disabled;
        // The first two controls and channels stand for the others.
        let same = |key: &String| {
            let last = key.rsplit('-').next().and_then(|n| n.parse::<u32>().ok());
            last.is_some_and(|n| n > 1)
        };
        let all = rt.elements().into_iter().filter(able);
        let mut keys: Vec<_> = all.filter_map(|e| e.key).collect();
        keys.retain(|key| !same(key));
        assert!(keys.len() > 8, "{keys:?}");
        let mut lost = vec![];
        for (name, size, edit) in edits {
            for key in &keys {
                rt.set_viewport(HIGH, 1.);
                rt.update(move |s, _| restage(s));
                rt.frame(0.016);
                let wanted = key.clone();
                rt.update(move |s, tx| s.steady.tab_to(tx, wanted, true));
                rt.frame(0.016);
                assert_eq!(focused(&rt).as_ref(), Some(key));
                rt.set_viewport(size, 1.);
                rt.update(move |s, _| edit(s));
                rt.frame(0.016);
                rt.frame(0.016);
                let mut all = rt.elements().into_iter();
                let there = all.any(|e| e.key.as_ref() == Some(key) && able(&e));
                if there && focused(&rt).as_ref() != Some(key) {
                    lost.push(format!("{name}: {key} to {:?}", focused(&rt)));
                }
            }
        }
        assert!(lost.is_empty(), "{} lost:\n{}", lost.len(), lost.join("\n"));
    }
    #[test]
    fn a_plug_in_keeps_the_keyboard_when_the_panel_changes() {
        panel_keeps_the_keyboard(detail);
    }
    #[test]
    fn a_long_list_keeps_the_keyboard_when_the_panel_changes() {
        panel_keeps_the_keyboard(|s| {
            fixture::open(s, 60);
            s.dialog = Dialog::None;
        });
    }
    #[test]
    fn an_input_keeps_the_keyboard_when_the_panel_changes() {
        panel_keeps_the_keyboard(|s| select(s, Kind::Input));
    }
    #[test]
    fn an_output_keeps_the_keyboard_when_the_panel_changes() {
        panel_keeps_the_keyboard(|s| select(s, Kind::Output));
    }

    #[test]
    fn a_mapped_control_says_so_without_the_pointer() {
        let mut rt = driver(304., 900., |s| select(s, Kind::Plugin));
        let said = |rt: &Runtime<State>| {
            let tree = rt.accessibility_tree();
            let nodes = tree.nodes.iter().map(|(_, n)| n);
            let marks = nodes
                .clone()
                .filter(|n| n.label() == Some("Mapped to MIDI"));
            // Not only by its tooltip, which would also be read as a name.
            let lights = rt.elements().into_iter().filter(|e| e.role == "img");
            let named = lights.filter(|e| e.label.as_deref() == Some("Mapped to MIDI"));
            assert_eq!(named.count(), marks.clone().count());
            let mut value = nodes.filter(|n| n.author_id() == Some("value-0"));
            let about = value.next().expect("a slider").description();
            (
                marks.count(),
                about.unwrap_or_default().contains("Mapped to MIDI"),
            )
        };
        assert_eq!(said(&rt), (0, false));
        rt.update(|s, _| {
            let id = s.pages.node.clone();
            s.editor.graph.set_metadata(
                "midi_control_bindings",
                Some(serde_json::json!([{ "id": "mb-1", "enabled": true,
                    "source": { "device_identifier": "keys", "protocol": "midi1", "device_name": "Keys" },
                    "match": { "channel": null, "message": { "kind": "cc", "number": 7 } },
                    "transform": { "mode": "absolute" },
                    "target": { "type": "node_param", "node_id": id, "param_id": 0 } }])),
            );
        });
        rt.frame(0.016);
        assert_eq!(said(&rt), (1, true));
        let issues = crate::ui::heard::audit(&rt);
        assert!(issues.is_empty(), "{issues:?}");
    }

    #[test]
    fn the_menu_of_a_value_says_whose_it_is() {
        let mut rt = driver(304., 900., detail);
        let (x, y) = rt.find("value-0").expect("a list");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
        let menu = rt.popup_menu().expect("its menu");
        let head = menu.find("menu-head").expect("a head");
        assert_eq!(head.title(), "Control 0");
    }

    #[test]
    fn mono_and_stereo_are_the_two_halves_of_one_choice() {
        let mut rt = driver(304., 900., |s| {
            let row = crate::devices::fixture::pair("Interface", "Interface");
            s.session.caps = Some(crate::devices::fixture::caps(&row));
            select(s, Kind::Input);
        });
        assert_eq!(by_key(&rt, "channel-mode").role, "radiogroup");
        let wide = |rt: &Runtime<State>| {
            let id = rt.state.editor.current().unwrap().id.clone();
            let node = rt.state.editor.graph.node(&id).unwrap();
            node.binding.as_ref().unwrap().channels.len() == 2
        };
        for (key, name, stereo) in [("stereo", "Stereo", true), ("mono", "Mono", false)] {
            assert_eq!(wide(&rt), !stereo);
            let half = by_key(&rt, key);
            assert_eq!((half.role, half.label.as_deref()), ("radio", Some(name)));
            assert_ne!(half.fill, ORANGE);
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            for _ in 0..4 {
                rt.frame(0.4);
            }
            assert_eq!(wide(&rt), stereo, "{key}");
            assert_eq!(by_key(&rt, key).fill, ORANGE);
        }
    }

    fn by_key(rt: &Runtime<State>, key: &str) -> rune::ElementInfo {
        let mut all = rt.elements().into_iter();
        let found = all.find(|e| e.key.as_deref() == Some(key));
        found.unwrap_or_else(|| panic!("no {key}"))
    }
    fn texts_in(rt: &Runtime<State>, key: &str) -> Vec<rune::ElementInfo> {
        let path = by_key(rt, key).path + "/";
        let mut all = rt.elements();
        all.retain(|e| e.path.starts_with(&path) && e.text.is_some());
        all
    }
    fn tooltip(rt: &mut Runtime<State>) -> Option<String> {
        for _ in 0..4 {
            rt.frame(0.4);
        }
        rt.help_tooltip().map(|(text, _)| text.to_owned())
    }
    fn end([x, _, w, _]: [f32; 4]) -> f32 {
        x + w
    }

    #[test]
    fn channels_differ_in_what_is_shown_of_them() {
        let scene = |s: &mut State, stereo: bool| {
            let row = crate::devices::fixture::pair("Voicemeeter", "Voicemeeter");
            let mut caps = crate::devices::fixture::caps(&row);
            caps.input_channel_names = (1..=6)
                .map(|i| format!("Voicemeeter Insert {i} (strip input, left or right)"))
                .collect();
            s.session.caps = Some(caps);
            select(s, Kind::Input);
            let id = s.editor.current().unwrap().id.clone();
            s.editor.graph.node_mut(&id).unwrap().binding = Some(if stereo {
                crate::audio_config::DeviceBinding::stereo([0, 1])
            } else {
                crate::audio_config::DeviceBinding::mono(0)
            });
        };
        for (w, stereo) in [(304., false), (254., false), (304., true), (254., true)] {
            let mut rt = driver(w, 1400., move |s| {
                scene(s, stereo);
            });
            let mut seen = std::collections::HashSet::new();
            for i in (0..6).step_by(if stereo { 2 } else { 1 }) {
                let case = format!("channel {i} at {w}, stereo={stereo}");
                let key = format!("channel-{i}");
                let row = by_key(&rt, &key);
                let whole = row.label.clone().unwrap();
                let name = |i: usize| format!("Insert {i} (strip input, left or right)");
                assert!(whole.contains(&name(i + 1)), "{whole}");
                assert!(!stereo || whole.contains(&name(i + 2)), "{whole}");
                let mut names = 0;
                for text in texts_in(&rt, &key) {
                    let shown = text.text.unwrap();
                    assert!(!text.text_cut, "{shown} is cut, {case}");
                    assert!(end(text.rect) <= end(row.rect) - 8., "{shown}, {case}");
                    if shown.contains('…') {
                        names += 1;
                        assert!(seen.insert(shown.clone()), "{shown} twice, {case}");
                    }
                }
                assert_eq!(names, 1 + stereo as usize, "{case}");
                let (x, y) = rt.find(&key).unwrap();
                rt.pointer_move(x, y);
                assert_eq!(tooltip(&mut rt), Some(whole.clone()), "{case}");
                rt.pointer_move(2., 2.);
                assert_eq!(tooltip(&mut rt), None, "{case}");
                let wanted = key.clone();
                rt.update(move |s, tx| s.steady.tab_to(tx, wanted, true));
                assert_eq!(tooltip(&mut rt), Some(whole), "{case}");
                rt.update(|s, tx| s.steady.tab_to(tx, "close-inspector", false));
                rt.frame(0.016);
            }
            let issues = crate::ui::heard::audit(&rt);
            assert!(issues.is_empty(), "{issues:?}");
        }
        // Names that fit are as they were.
        let rt = driver(304., 1400., |s| {
            let row = crate::devices::fixture::pair("USB microphone", "Headphones");
            s.session.caps = Some(crate::devices::fixture::caps(&row));
            select(s, Kind::Input);
        });
        let shown = texts_in(&rt, "channel-0");
        assert_eq!(shown[0].text, by_key(&rt, "channel-0").label);
    }

    #[test]
    fn what_channels_share_makes_way_for_what_they_do_not() {
        let short = |names: &[&str], room| {
            let names: Vec<_> = names.iter().map(|n| n.to_string()).collect();
            shortened(&names, room)
        };
        let strips = ["Insert 1 (strip, left)", "Insert 2 (strip, right)"];
        assert_eq!(
            short(&strips, 18),
            ["…1 (strip, left)", "…2 (strip, right)"]
        );
        let alike = ["Loopback left of the mix", "Loopback right of the mix"];
        assert_eq!(short(&alike, 14), ["…left of the…", "…right of the…"]);
        assert_eq!(short(&alike, 8), ["…left…", "…right…"]);
        // Nothing is ever left empty.
        assert_eq!(short(&["Line in", "Line in"], 3), ["…in", "…in"]);
        assert_eq!(short(&["Microphone"], 3), ["Microphone"]);
        assert_eq!(short(&["", "Line in"], 3), ["", "Line in"]);
    }

    #[test]
    fn a_long_name_stays_clear_of_the_pencil() {
        for name in ["W".repeat(70), "One_word_after_another".repeat(4)] {
            for w in [304., 254.] {
                let name = name.clone();
                let rt = driver(w, 900., move |s| {
                    select(s, Kind::Plugin);
                    let id = s.editor.current().unwrap().id.clone();
                    s.editor.graph.node_mut(&id).unwrap().name = name.clone();
                });
                let shown = rt.state.editor.current().unwrap().name.to_lowercase();
                let mut all = rt.elements().into_iter();
                let title = all.find(|e| {
                    let text = e.text.as_deref().unwrap_or_default();
                    text.to_lowercase() == shown && !e.text_cut
                });
                let title = title.expect("the whole name");
                let pencil = by_key(&rt, "rename-node").rect;
                let drawn = title.rect[0] + title.text_size.unwrap()[0];
                assert!(drawn <= pencil[0], "{drawn} over {pencil:?} at {w}");
                assert_eq!(pencil[2], 28.);
                assert!(end(pencil) <= w - PAD + 0.6);
            }
        }
    }

    #[test]
    fn commands_and_rows_keep_the_panels_edges() {
        for w in [304., 254.] {
            let rt = driver(w, 1400., detail);
            let pairs = [
                ("bypass", "mute"),
                ("open-editor", "reload-plugin"),
                ("learn-plugin", "edit-pages"),
            ];
            let (left, right) = (by_key(&rt, "bypass").rect, by_key(&rt, "mute").rect);
            assert!((left[2] - right[2]).abs() < 0.6, "{left:?} {right:?}");
            assert!((left[0] - PAD).abs() < 0.6 && (end(right) - w + PAD).abs() < 0.6);
            for (a, b) in pairs {
                for (key, column) in [(a, left), (b, right)] {
                    let [x, _, width, _] = by_key(&rt, key).rect;
                    let off = (x - column[0]).abs() + (width - column[2]).abs();
                    assert!(off < 0.6, "{key} at {w}: {x} {width}");
                    for sign in texts_in(&rt, key) {
                        let drawn = sign.text_size.unwrap()[0];
                        assert!(!sign.text_cut && drawn <= width - 2., "{key} at {w}");
                    }
                }
            }
            // The foot, and the rows of the parameters.
            assert!((by_key(&rt, "connect").rect[0] - PAD).abs() < 0.6);
            for key in ["remove", "learn-0", "learn-1"] {
                let at = end(by_key(&rt, key).rect);
                assert!((at - w + PAD).abs() < 0.6, "{key} ends at {at} of {w}");
            }
        }
    }

    fn drawn_in(rt: &Runtime<State>, key: &str) -> Vec<String> {
        let texts = texts_in(rt, key).into_iter();
        texts.filter_map(|e| e.text).collect()
    }

    /// One thing has one sign, here and on the card.
    #[test]
    fn pages_turn_by_the_pager_of_the_card() {
        let mut rt = driver(304., 1400., |s| {
            fixture::open(s, 30);
            s.dismiss();
            s.session.running = true;
        });
        let turned = |rt: &Runtime<State>, pager: &str| {
            let drawn = drawn_in(rt, pager);
            assert_eq!((drawn[1].as_str(), drawn[3].as_str()), ("◀", "▶"));
            drawn[2].clone()
        };
        let pagers = [
            ("card-pager", "prev-page", "next-page"),
            ("controls-pager", "prev-controls", "next-controls"),
        ];
        for (pager, back, on) in pagers {
            assert!(turned(&rt, pager).starts_with("1/"), "{pager}");
            let rects = [back, on].map(|key| by_key(&rt, key).rect);
            for (key, other, page) in [(on, back, "2/"), (back, on, "1/")] {
                let (x, y) = rt.find(key).unwrap();
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.4);
                rt.frame(0.4);
                assert!(turned(&rt, pager).starts_with(page), "{key}");
                assert_eq!([back, on].map(|key| by_key(&rt, key).rect), rects, "{key}");
                assert!(!by_key(&rt, other).disabled, "{other}");
            }
            for rect in rects {
                assert!(rect[2] >= 24. && rect[3] >= 24., "{pager}: {rect:?}");
            }
        }
    }

    #[test]
    fn the_editor_and_the_pages_have_the_signs_of_the_card() {
        let mut rt = driver(304., 900., detail);
        let name = rt.state.editor.current().unwrap().name.clone();
        for (key, sign, said) in [
            (
                "open-editor",
                "[ gui ]",
                format!("GUI: open the window of {name}"),
            ),
            (
                "edit-pages",
                "[ cfg ]",
                format!("Cfg: edit pages of {name}"),
            ),
        ] {
            assert_eq!(drawn_in(&rt, key), [sign]);
            assert_eq!(label_of(&rt, key), Some(said));
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_move(x, y);
            assert!(
                tooltip(&mut rt).is_some_and(|text| text.len() > 20),
                "{key}"
            );
            rt.pointer_move(2., 2.);
            assert_eq!(tooltip(&mut rt), None);
        }
    }

    /// The signs at the right end where the texts end, and not where their targets
    /// would put them.
    #[test]
    fn the_signs_at_the_right_edge_are_flush_with_the_texts() {
        for w in [304., 254.] {
            let rt = driver(w, 1400., detail);
            for key in ["rename-node", "learn-0", "learn-1"] {
                let tool = by_key(&rt, key);
                let path = tool.path.clone() + "/";
                let mut all = rt.elements().into_iter();
                let sign = all.find(|e| e.path.starts_with(&path)).expect("a sign");
                // The drawing has two points of air around it.
                let gap = w - PAD - end(sign.rect);
                assert!((0. ..=2.6).contains(&gap), "{key} at {w}: {gap}");
                assert!(tool.rect[2] >= 24. && tool.rect[3] >= 24., "{key}");
            }
        }
    }

    /// The old application wrote `db` and `plugin`. A screen reader gets the words.
    #[test]
    fn units_are_lowercase_for_the_eye_only() {
        let rt = driver(304., 900., |s| {
            select(s, Kind::Input);
            assert!(s.levels.ingest(
                18,
                r#"{"generation":1,"inputs":[{"channel":0,"peak":0.1,"rms":0.1,"clipped":false}],"outputs":[]}"#
            ));
        });
        let mut all = rt.elements().into_iter();
        assert!(all.any(|e| e.text.as_deref() == Some("-20.0 db")));
        let names = crate::ui::heard::names(&rt);
        assert!(names.iter().any(|name| name == "-20.0 dB"), "{names:?}");

        let rt = driver(304., 900., detail);
        let names = crate::ui::heard::names(&rt);
        assert!(names.iter().any(|name| name == "VST3 plug-in"), "{names:?}");
        let mut all = rt.elements().into_iter();
        assert!(!all.any(|e| e.text.is_some_and(|text| text.contains("plug-in"))));
    }

    /// Lowercase, brackets and dashes are for the eye.
    #[test]
    fn a_screen_reader_gets_sentences_not_the_look() {
        for scene in [
            detail as fn(&mut State),
            |s| select(s, Kind::Input),
            |s| select(s, Kind::Output),
            cable,
            |s| {
                detail(s);
                s.session.running = false;
            },
        ] {
            let rt = driver(304., 900., scene);
            let tree = rt.accessibility_tree();
            for (_, node) in &tree.nodes {
                for said in [node.label(), node.value()].into_iter().flatten() {
                    let look = |sign: &str| said.contains(sign);
                    let signs = ["[ ", " ]", "—", "→"];
                    assert!(!signs.into_iter().any(look), "{said}");
                    let role = format!("{:?}", node.role());
                    let plain = role == "Heading" || role == "Button";
                    let first = said.chars().next();
                    assert!(!plain || !first.is_some_and(char::is_lowercase), "{said}");
                }
            }
            // The name of a plain text is its value on Windows.
            let texts = tree.nodes.iter().map(|(_, n)| n);
            let mut texts = texts.filter(|n| format!("{:?}", n.role()) == "Label");
            assert!(texts.any(|n| matches!(n.value(), Some("Active" | "Idle"))));
        }
    }
}
