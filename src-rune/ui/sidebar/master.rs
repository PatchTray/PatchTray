//! The engine's load and the master faders, above whichever view is open.
//! Everything here is drawn from the last report. Only the meters fall after it.
use super::*;
use crate::levels::{Bar, Direction, Level};
use rune::{Align, Cursor, Drag, Orientation};

/// Both ends of a fader, in dB. The meters beside it have the same scale.
const LOWEST: f32 = -60.;
const HIGHEST: f32 = 12.;
/// From the top of a fader to where its highest value is, half of its thumb.
const INSET: f32 = 5.;
/// Around the fader of a card: its name, its readout and the space between.
const CARD: f32 = 64.;
/// Below the cards.
pub(super) const GAP: f32 = 12.;
/// The expanded load: the bar with its caption, then two rows of numbers.
const LOAD: f32 = 130.;
/// The figures below a fader as they nearly always are: `0.0 db`. Those are in
/// the middle of the card. A sign and another digit stand out at the left.
const FIGURES: f32 = 6. * COLUMN;

/// By default the faders are there when the list below still shows more than a
/// few rows. A choice made with the section's own control wins. Here and below,
/// the height is the one that the panel has without a message.
pub(super) fn shown(s: &State, full: f32) -> bool {
    s.faders.unwrap_or(full >= 600.)
}
fn travel(full: f32) -> f32 {
    (full - 576.).clamp(88., 128.)
}
/// The air above the cards, and inside of them at the top and the bottom. A
/// window of about 850 and more has some to give.
fn air(full: f32) -> [f32; 2] {
    if full < 770. {
        [0., 7.]
    } else {
        [10., 12.]
    }
}
/// What the two sections take with the line below them.
pub(super) fn needed(s: &State, full: f32) -> f32 {
    2. * (head_height(full) + 1.)
        + if s.telemetry { LOAD } else { 0. }
        + if shown(s, full) {
            let [above, inside] = air(full);
            above + travel(full) + CARD + 2. * inside + GAP
        } else {
            0.
        }
}

/// The two sections. `owner` says that the levels are in sight here. Otherwise
/// the status strip has the overload reset, and a card only shows the light.
pub(super) fn sections(s: &State, w: f32, full: f32, owner: bool) -> El {
    let line = head_height(full);
    let faders = shown(s, full);
    let travel = travel(full);
    let mut all = col()
        .key("master-sections")
        .w_full()
        .shrink_by(0.)
        .child(load_head(s, w, line));
    if s.telemetry {
        all = all.child(load(s, w));
    }
    let title = headline("Master I/O").a11y_hidden();
    all = all.child(rule()).child(
        section("toggle-faders", "Master I/O", title, faders, w, line)
            .w_full()
            .on_press(move |s: &mut State, tx: &mut Tx| {
                s.faders = Some(!faders);
                if !faders {
                    tx.scroll_into_view("master-io");
                }
            })
            .child(spacer())
            .child(chevron(faders)),
    );
    if faders {
        let pad = margin(w);
        let gap = 8.;
        let card_width = ((w - 2. * pad - gap) / 2.).floor();
        let [above, inside] = air(full);
        let size = [card_width, travel, inside];
        all = all.child(
            row()
                .key("master-io")
                .role("group")
                .label("Master input and output")
                .w_full()
                .h(above + travel + CARD + 2. * inside + GAP)
                .pt(above)
                .px(pad)
                .gap(gap)
                .child(card(s, true, size, owner))
                .child(card(s, false, size, owner)),
        );
    }
    all
}

/// The head of a section that opens and closes. All of it is the control.
/// It reaches from edge to edge of what clips it, so its ring is inside. The
/// control has the title's name. Unless that is hidden, it is read twice.
pub(super) fn section(key: &str, name: &str, title: El, open: bool, w: f32, h: f32) -> El {
    ring_inside(el())
        .key(key.to_owned())
        .role("button")
        .label(name.to_owned())
        .expanded(open)
        .focusable(true)
        .h(h)
        .pl(margin(w))
        .pr(clear(w))
        .gap(8.)
        .center_y()
        .hover_group()
        .hover_fill(RAISED)
        .press_fill(BG)
        .child(title)
}
/// What a head line keeps clear at the panel's right edge, for the panel's tab.
pub(super) fn clear(w: f32) -> f32 {
    TAB / 2. + if w < COMPACT { 4. } else { 8. }
}
/// The sign of a section whose head has a control of its own before it. It is
/// for the pointer. The keyboard has the rest of the head.
pub(super) fn sign(open: bool, w: f32, h: f32, toggle: impl Fn(&mut State) + 'static) -> El {
    el().h(h)
        .pl(4.)
        .pr(clear(w))
        .center_y()
        .shrink_by(0.)
        .hover_group()
        .a11y_hidden()
        .on_press(toggle)
        .child(chevron(open))
}
/// `[ ⮟ ]`, and how wide that is. The arrow is drawn, because not every mono font
/// has one.
fn chevron(open: bool) -> El {
    let bracket = |sign: &str| mono(sign).group_color(INK);
    let turn = if open { Turn::Up } else { Turn::Down };
    row()
        .shrink_by(0.)
        .center_y()
        .gap(5.)
        .a11y_hidden()
        .child(bracket("["))
        .child(arrowhead(turn, 10., MUTED))
        .child(bracket("]"))
}
pub(super) const CHEVRON: f32 = 2. * COLUMN + 20.;

fn percent(load: f64) -> String {
    format!("{:.1}%", load * 100.)
}
/// The load in the head, in four columns at most, so that no part of the head
/// comes or goes with it: `4.7%`, `31%`, `100%`.
fn brief(load: f64) -> String {
    if load < 0.0995 {
        percent(load)
    } else {
        format!("{:.0}%", load * 100.)
    }
}
/// What the audio does, in the word and the ink that the strip has for it.
fn state(s: &State, compact: bool) -> (&'static str, Color) {
    match s.session.status {
        // Here is no room to say that an edit is pending. The strip does.
        Status::Live if s.running() => ("live", GREEN),
        Status::Live => ("stopped", DANGER),
        _ => {
            let (words, ink) = chrome::engine(s);
            (words[usize::from(compact)], ink)
        }
    }
}
fn load_head(s: &State, w: f32, h: f32) -> El {
    let compact = w < COMPACT;
    let open = s.telemetry;
    let stats = s.levels.stats().filter(|_| s.running());
    let dropouts = stats.map_or(0, |_| s.levels.dropouts());
    let lost = dropouts > 0;
    // The name changes with the state only, so a reader does not chatter. The
    // load is there for whoever asks for it.
    let (state, ink) = state(s, compact);
    let count = xruns(dropouts);
    let name = if lost {
        format!("Telemetry, {count}")
    } else {
        format!("Telemetry, {state}")
    };
    // What the title and the load have, beside what stands at the right.
    let gap = if compact { 5. } else { 8. };
    let flag = |word: &str| (columns(word) + 4) as f32 * PLATE;
    let right = if lost {
        flag(&count) + 10. + 4.
    } else {
        gap + flag(state) + gap
    };
    let room = w - margin(w) - right - CHEVRON - clear(w);
    // The section repeats the load in full. In a small window the dropouts are
    // the one thing there is room for.
    let load = 4. * PLATE;
    let shown = stats.filter(|_| !open && title_width("Telemetry") + 8. + load <= room);
    let room = room - shown.map_or(0., |_| 8. + load);
    let title = row()
        .grow(1.)
        .min_w(0.)
        .gap(8.)
        .center_y()
        .a11y_hidden()
        .child(headline_in("Telemetry", room))
        .children(shown.map(|stats| {
            let load = tiny(brief(stats.cpu_load)).color(MUTED);
            load.shrink_by(0.)
        }));
    let toggle = move |s: &mut State| s.telemetry = !open;
    let mut head = section("toggle-telemetry", &name, title, open, w, h)
        .data(steady::Measures)
        .w(0.)
        .grow(1.)
        .gap(gap)
        .pr(clear(w) - TAB / 2.)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            toggle(s);
            if !open {
                tx.scroll_into_view("telemetry");
            }
        });
    if let Some(stats) = stats {
        head = head.description(format!("Engine load {:.0}%", stats.cpu_load * 100.));
    }
    // It ends at the panel's tab, which would hide a part of its ring.
    let all = row()
        .key("telemetry-head")
        .w_full()
        .h(h)
        .pr(TAB / 2.)
        .center_y();
    if !lost {
        return all.child(
            head.child(
                tiny(format!("[ {state} ]"))
                    .color(ink)
                    .shrink_by(0.)
                    .a11y_hidden(),
            )
            .child(chevron(open)),
        );
    }
    // Dropouts must not wait for the section to be opened. The count is a
    // control of its own, so it stands beside the one that opens it.
    all.child(head.pr(0.))
        .child(
            control(
                "telemetry-xruns",
                format!("{count}. Clear the count"),
                |_| {},
            )
            .data(steady::Measures)
            .h(24.)
            .px(4.)
            .shrink_by(0.)
            .border(1., Color::TRANSPARENT)
            .help("Clear the count of dropouts")
            .on_press(|s: &mut State, tx: &mut Tx| {
                s.levels.clear_dropouts();
                // This button goes away. Its section stays.
                tx.focus("toggle-telemetry", tx.by_keys());
            })
            .child(tiny(format!("[ {count} ]")).color(DANGER).a11y_hidden()),
        )
        .child(sign(open, w, h, toggle).pr(clear(w) - TAB / 2.))
}

/// What the engine reports about itself, or a dash while there is no report.
fn load(s: &State, w: f32) -> El {
    let stats = s.levels.stats().filter(|_| s.running());
    let session = &s.session;
    let or_dash = |value: Option<String>| value.unwrap_or_else(|| "—".into());
    let now = or_dash(stats.map(|stats| percent(stats.cpu_load)));
    let peak = or_dash(stats.map(|stats| percent(stats.peak_load)));
    let bar = w - 2. * margin(w);
    let at = |load: f64| load.clamp(0., 1.) as f32;
    let mut design = Shape::new().rect([0., 0., bar, 8.], LED_OFF);
    if let Some(stats) = stats {
        design = design
            .rect([0., 0., bar * at(stats.cpu_load), 8.], GREEN)
            .rect([(bar - 2.) * at(stats.peak_load), 0., 2., 8.], INK);
    }
    let meter = canvas(design.view_box(bar, 8.))
        .key("dsp-load")
        .size(bar, 8.)
        .role("meter")
        .label("DSP workload")
        .range_value(
            stats.map_or(0., |stats| 100. * f64::from(at(stats.cpu_load))),
            0.,
            100.,
        )
        .a11y_value(match stats {
            Some(_) => format!("{now}, peak {peak}"),
            None => "No measurement".into(),
        });
    let cell = |name: &str, value: String, ink: Color, help: String| {
        tip(col(), &help)
            .grow(1.)
            .w(0.)
            .h_full()
            .px(8.)
            .justify_center()
            .gap(2.)
            .child(tiny(name).text_case(TextCase::Lowercase))
            .child(mono(value).color(ink))
    };
    let upright = || el().w(1.).h_full().fill(border_color(LINE)).a11y_hidden();
    let total = session.total_latency().filter(|_| s.running());
    let plugins = total.unwrap_or(0.) - session.latency.unwrap_or(0.);
    let dropouts = stats.map(|stats| {
        let device = or_dash(stats.device_xrun_count.map(|n| n.to_string()));
        format!("{}/{device}", stats.dsp_xrun_count)
    });
    let dropped = stats.is_some() && s.levels.dropouts() > 0;
    col()
        .key("telemetry")
        .role("group")
        .label("Engine telemetry")
        .w_full()
        .h(LOAD)
        .px((w - bar) / 2.)
        .pt(4.)
        .child(
            row()
                .w_full()
                .h(18.)
                .center_y()
                .justify_between()
                // The bar says both, together with the peak.
                .child(mono("dsp workload").a11y_hidden())
                .child(mono(now).color(INK).a11y_hidden()),
        )
        .child(el().h(4.).a11y_hidden())
        .child(meter)
        .child(el().h(10.).a11y_hidden())
        .child(
            col()
                .w_full()
                .h(78.)
                .border(1., border_color(LINE))
                .child(
                    row()
                        .w_full()
                        .h(39.)
                        .child(cell(
                            "Headroom",
                            or_dash(
                                stats.map(|stats| format!("{:.1} ms", stats.headroom_us / 1000.)),
                            ),
                            INK,
                            "Time left before the next buffer is due".into(),
                        ))
                        .child(upright())
                        .child(cell(
                            "Total RTL",
                            or_dash(total.map(|ms| format!("{ms:.1} ms"))),
                            if total.is_some() { ORANGE } else { INK },
                            match (total, session.latency) {
                                (Some(_), Some(device)) => {
                                    format!("Device {device:.1} ms, plug-ins {plugins:.1} ms")
                                }
                                _ => "Delay from input to output".into(),
                            },
                        )),
                )
                .child(rule())
                .child(
                    row()
                        .w_full()
                        .h(38.)
                        .child(cell(
                            "Peak load",
                            peak,
                            INK,
                            "The highest load since the last report".into(),
                        ))
                        .child(upright())
                        .child(cell(
                            "Xruns DSP/dev",
                            or_dash(dropouts),
                            if dropped { DANGER } else { INK },
                            "Dropouts from late processing, then those the device reported".into(),
                        )),
                ),
        )
}

/// Where a level is on a fader or meter of this height, from the top.
fn place(db: f32, travel: f32) -> f32 {
    let above = (HIGHEST - db.clamp(LOWEST, HIGHEST)) / (HIGHEST - LOWEST);
    INSET + above * (travel - 2. * INSET)
}

fn side(input: bool) -> (&'static str, &'static str, Direction) {
    if input {
        ("in", "Input", Direction::Input)
    } else {
        ("out", "Output", Direction::Output)
    }
}

/// Its size is the width, the travel of its fader and the air inside of it.
fn card(s: &State, input: bool, [w, travel, inside]: [f32; 3], owner: bool) -> El {
    let (short, name, direction) = side(input);
    let small = w < 120.;
    let level = s.levels.said(direction).filter(|_| s.running());
    let clipped = s.levels.clipped(direction);
    let value = chrome::Gain::master(input).current(s) + 0.;
    col()
        .key(format!("master-{short}"))
        .role("group")
        .label(format!("Master {}", name.to_lowercase()))
        .size(w, travel + CARD + 2. * inside)
        .px(if small { 6. } else { inside.max(9.) })
        .py(inside)
        .fill(BG)
        .border(1., border_color(LINE))
        .child(
            row()
                .w_full()
                .h(24.)
                .center_y()
                .justify_between()
                .child(tiny(name).color(MUTED).text_case(TextCase::Lowercase))
                .child(match (clipped, owner) {
                    (false, _) => led(12., LED_OFF),
                    (true, true) => clip(input),
                    (true, false) => row()
                        .gap(4.)
                        .center_y()
                        .child(
                            tiny("clip")
                                .a11y_value(format!("{name} clipped"))
                                .color(DANGER),
                        )
                        .child(led(8., DANGER)),
                }),
        )
        .child(el().h(8.).a11y_hidden())
        .child(
            row()
                .w_full()
                .h(travel)
                .justify_between()
                .child(fader(s, input, if small { 26. } else { 32. }, travel))
                .child(meter(s, input, level, clipped || !owner, travel))
                .child(scale(travel)),
        )
        .child(el().h(8.).a11y_hidden())
        .child(readout(input, value))
}

/// The level, under its fader. Above 0 dB it is also the way back to that. It
/// never raises one: a new route starts low, and a press must not end that.
fn readout(input: bool, value: f64) -> El {
    let (short, name, _) = side(input);
    let over = value > 0.;
    let level = el()
        .key(format!("reset-{short}"))
        .data(steady::Measures)
        .role("button")
        .focusable(true)
        .w_full()
        .h(24.)
        .center()
        .child(
            // They stay in place while their number of digits changes.
            row().w(FIGURES).justify_end().a11y_hidden().child(
                mono(gain_text(value))
                    .color(if over { ORANGE } else { MUTED })
                    .shrink_by(0.),
            ),
        );
    if !over {
        // It keeps its place in the Tab order, and focus once it was pressed.
        return level
            .label(format!("{name} {value:+.1} dB"))
            .aria_disabled(true);
    }
    // Its frame says that it can be pressed. The level alone looks like text.
    tip(level, "Turn down to 0 dB")
        .label(format!("{name} {value:+.1} dB. Turn down to 0 dB"))
        .border(1., border_color(LINE))
        .hover_fill(RAISED)
        .hover_border(if STRONG.get() { INK } else { EDGE })
        .press_fill(BG)
        .on_press(move |s: &mut State| unity(s, input))
}

/// Down to 0 dB, and said aloud, because the fader itself has no focus here.
fn unity(s: &mut State, input: bool) {
    let gain = chrome::Gain::master(input);
    let value = gain.current(s);
    if value > 0. {
        gain.press(s, -value);
    }
}

/// Red, and with the word, only once a side has clipped.
fn clip(input: bool) -> El {
    let (short, name, _) = side(input);
    el().key(format!("meter-{short}"))
        .role("button")
        .label(format!("{name} clipped. Clear overload indicators"))
        .help("Clear overload indicators")
        .focusable(true)
        .h(24.)
        .px(4.)
        .gap(4.)
        .center_y()
        .border(1., DANGER)
        .hover_fill(DANGER.alpha(0.1))
        .press_fill(DANGER.alpha(0.16))
        .on_press(|s: &mut State, tx: &mut Tx| {
            s.levels.clear_clipped();
            // This button goes away. Focus would move on to the fader, where
            // Page Up turns up the level that has just clipped.
            tx.focus("toggle-faders", tx.by_keys());
        })
        .child(tiny("clip").color(DANGER).a11y_hidden())
        .child(led(8., DANGER))
}

fn fader(s: &State, input: bool, w: f32, travel: f32) -> El {
    let (short, name, _) = side(input);
    let gain = chrome::Gain::master(input);
    let value = gain.current(s);
    let rail = Shape::new()
        .rect([w / 2. - 1.5, 0., 3., travel], border_color(LINE))
        .rect([w / 2. - 0.5, 1., 1., travel - 2.], BG);
    el().key(format!("fader-{short}"))
        .role("slider")
        .orientation(Orientation::Vertical)
        .focusable(true)
        .label(format!("{name} fader"))
        .description(
            "Drag up or down, or use the arrow keys. Page Up and Page Down change 3 dB. Home turns down to −60 dB. Double-click turns a level above 0 dB down to that.",
        )
        .range_value(value, f64::from(LOWEST), f64::from(HIGHEST))
        .range_step(1.)
        .a11y_value(format!("{:+.1} dB", value + 0.))
        .size(w, travel)
        .cursor(Cursor::ResizeNs)
        .hover_group()
        .on_step(move |s: &mut State, n, _| gain.step(s, f64::from(n)))
        .on_set_value(move |s: &mut State, v, _| gain.set(s, v))
        .on_key(move |s: &mut State, e, _| gain.key(s, &e.key))
        .on_drag(move |s: &mut State, d: &mut Drag, _| {
            gain.drag(s, d, (HIGHEST - LOWEST) / (travel - 2. * INSET));
        })
        .on_double_press(move |s: &mut State| unity(s, input))
        .child(
            canvas(rail.view_box(w, travel))
                .absolute(0., 0.)
                .size(w, travel)
                .a11y_hidden(),
        )
        .child(
            el().absolute(w / 2. - 11., place(value as f32, travel) - INSET)
                .size(22., 2. * INSET)
                .fill(ORANGE)
                .group_fill(color(0xff8833))
                .a11y_hidden(),
        )
}

/// The peak over the average, for the left and the right, with a line where the
/// peak was. Any other number of channels shows the loudest of them in both. The
/// bars fall slowly enough to see. What is said is the level itself.
fn meter(s: &State, input: bool, level: Option<Level>, taken: bool, travel: f32) -> El {
    let (short, name, direction) = side(input);
    // What 60 dB take of it.
    let points = place(LOWEST, travel) - place(0., travel);
    let bars = s.levels.pair(direction, points);
    let bars = bars.map(|bar| bar.filter(|_| s.running()));
    let bottom = travel - INSET;
    let edge = border_color(LINE);
    let mut design = Shape::new()
        .rect([0., 0., 34., travel], edge)
        .rect([1., 1., 32., travel - 2.], CANVAS);
    for (x, bar) in [(6., bars[0]), (19., bars[1])] {
        design = design
            .rect([x - 1., INSET - 1., 11., bottom - INSET + 2.], edge)
            .rect([x, INSET, 9., bottom - INSET], BG);
        let Some(Bar {
            peak,
            average,
            line,
        }) = bar
        else {
            continue;
        };
        let [peak, average, line] = [peak, average, line].map(|db| place(db, travel));
        design = design
            .rect([x, average, 9., bottom - average], GREEN.alpha(0.3))
            .rect([x + 2., peak, 5., bottom - peak], GREEN)
            .rect([x, (line - 1.).min(bottom - 2.), 9., 2.], Color::WHITE);
    }
    let db = level.map(|level| level.peak_db());
    canvas(design.view_box(34., travel))
        // The usual key goes to the reset, or to the meter in the strip.
        .key(if taken {
            format!("level-{short}")
        } else {
            format!("meter-{short}")
        })
        .size(34., travel)
        .shrink_by(0.)
        .role("meter")
        .orientation(Orientation::Vertical)
        .label(format!("{name} peak"))
        .range_value(f64::from(db.unwrap_or(-60.).clamp(-60., 0.)), -60., 0.)
        .a11y_value(if db.is_some() {
            board::db_text(db)
        } else {
            "No signal".into()
        })
}

fn scale(travel: f32) -> El {
    el().size(22., travel)
        .shrink_by(0.)
        .a11y_hidden()
        .children([12, 0, -12, -24, -40, -60].map(|db| {
            let sign = if db > 0 { "+" } else { "" };
            tiny(format!("{sign}{db}"))
                .align(Align::End)
                .w(22.)
                .absolute(0., place(db as f32, travel) - 6.5)
        }))
}
