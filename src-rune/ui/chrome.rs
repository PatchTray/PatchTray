use super::*;
use crate::levels::Direction;
mod device_label;

fn mark() -> El {
    let mut design = Shape::new();
    for (x, y) in [(6., 6.), (17., 6.), (6., 17.)] {
        design = design
            .line([x, y], [x, y + 0.02], 9., LineCap::Round, INK)
            .line([x, y], [x, y + 0.02], 6., LineCap::Round, BG)
            .line([x, y], [x, y + 0.02], 2., LineCap::Round, INK);
    }
    canvas(
        design
            .line([17., 17.], [17., 17.02], 10., LineCap::Round, ORANGE)
            .line([17., 17.], [17., 26.], 2.6, LineCap::Round, ORANGE)
            .line([17., 17.], [17., 17.02], 3., LineCap::Round, BG)
            .view_box(24., 28.),
    )
    .size(26., 30.)
    .a11y_hidden()
}

fn window_control(key: &str, name: &str, path: &str, f: fn(&mut Tx)) -> El {
    el().key(key.to_owned())
        .size(38., 34.)
        .focusable(true)
        .role("button")
        .label(name.to_owned())
        .help(name.to_owned())
        .center()
        .hover_fill(if key == "close" {
            color(0x982920)
        } else {
            RAISED
        })
        .press_fill(LINE)
        .on_press(move |_: &mut State, tx: &mut Tx| f(tx))
        .child(glyph(path, 16., INK))
}

pub(super) fn title(s: &State, w: f32, h: f32) -> El {
    let name = s.files.current.as_deref().unwrap_or("untitled");
    let save_help = crate::shortcuts::hint(&s.settings, crate::shortcuts::Command::Save)
        .map_or_else(
            || "Save preset".to_string(),
            |hint| format!("Save preset · {hint}"),
        );
    let mut head = row()
        .key("title-bar")
        .role("banner")
        .label("PatchTray window and audio controls")
        .w_full()
        .h(h)
        .px(9.)
        .gap(6.)
        .center_y()
        .fill(BG)
        .child(
            row()
                .h_full()
                .px(6.)
                .gap(9.)
                .center_y()
                .window_drag()
                .child(mark())
                .children(
                    (w >= 700.).then(|| label("patchtray").font(TextStyle::new(17., 650.).mono())),
                ),
        )
        .child(divider())
        .child(
            row()
                .key("active-preset")
                .role("button")
                .label(format!(
                    "Preset {name}{}",
                    if s.editor.dirty { ", unsaved" } else { "" }
                ))
                .focusable(true)
                .h(34.)
                .max_w((w * 0.23).max(92.))
                .px(8.)
                .gap(6.)
                .center_y()
                .hover_fill(PANEL)
                .on_press(|s: &mut State| {
                    s.inspector = false;
                    s.panel(Panel::Presets);
                })
                .child(
                    label(format!("{name}{}", if s.editor.dirty { " *" } else { "" }))
                        .truncate()
                        .min_w(0.)
                        .a11y_hidden(),
                )
                .child(glyph("M6 9 L12 15 L18 9", 13., MUTED)),
        )
        .child(
            tool("save", "Save preset", SAVE, State::save)
                .help(save_help)
                .fill(BG),
        )
        .child(el().h_full().grow(1.).window_drag());
    if w >= 920. {
        let label = if s.license.is_pro { "pro" } else { "free" };
        head = head.child(
            control("license", "License and account", |s| {
                s.open(Dialog::License)
            })
            .fill(BG)
            .border(0., BG)
            .child(mono(format!("[ {label} ]")).a11y_hidden()),
        );
    }
    if w >= 674. {
        head = head.child(
            tool(
                "help",
                "Quick guide and keyboard help",
                "M8 8 C8 2 17 2 17 8 Q17 10 14 12 L12 14 V15 M12 19 V20",
                |s| s.open(Dialog::Help),
            )
            .fill(BG),
        );
    }
    head.child(
        tool("settings", "Preferences", PREFERENCES, |s| {
            s.open(Dialog::Preferences)
        })
        .fill(BG),
    )
    .child(divider())
    .child(
        row()
            .child(window_control(
                "minimize",
                "Minimize",
                "M4 12 H20",
                Tx::minimize,
            ))
            .child(window_control(
                "maximize",
                "Maximize or restore",
                "M5 5 H19 V19 H5 Z",
                Tx::toggle_maximized,
            ))
            .child(window_control(
                "close",
                "Close window",
                CLOSE,
                Tx::request_user_close,
            )),
    )
}

pub(super) fn toolbar(s: &State, w: f32, h: f32) -> El {
    let mut bar = row()
        .key("commands")
        .role("navigation")
        .label("Patch tools and editing")
        .w_full()
        .h(h)
        .px(10.)
        .center_y()
        .gap(5.)
        .fill(SURFACE);
    let nav=[(Panel::Library,"library","plug-ins",PLUG),(Panel::Routing,"routing","routing",ROUTE),
        (Panel::Presets,"presets","presets","M3 6 H10 L12 9 H21 V19 H3 Z M3 10 H21"),
        (Panel::Midi,"midi","MIDI","M5 16 Q1 11 5 6 Q12 0 19 6 Q23 11 19 16 L15 20 H9 Z M7 11 V12 M10 8 V9 M14 8 V9 M17 11 V12")];
    let compact = w < 920.;
    for (panel, id, name, path) in nav {
        let active = s.sidebar && panel == s.panel && !(s.inspector && w < 1320.);
        let mut button = control(id, name, move |s| {
            if active {
                s.sidebar = false;
            } else {
                if w < 1320. {
                    s.inspector = false;
                }
                if panel == Panel::Midi {
                    s.mapping_panel();
                } else {
                    s.panel(panel);
                }
            }
        })
        .fill(if active { RAISED } else { SURFACE })
        .help(name)
        .border(
            1.,
            if active {
                border_color(EDGE)
            } else {
                border_color(SURFACE)
            },
        )
        .checked(active)
        .px(if compact { 7. } else { 10. });
        let ink = if active { ORANGE } else { INK };
        button = button.child(
            row()
                .center_y()
                .gap(7.)
                .child(glyph(path, 17., ink))
                .children((!compact || active).then(|| mono(name).color(ink).a11y_hidden())),
        );
        bar = bar.child(button);
    }
    if w >= 805. {
        bar = bar
            .child(divider())
            .child(
                tool(
                    "undo",
                    "Undo",
                    "M10 5 L4 11 L10 17 M4 11 H14 Q20 11 20 19",
                    |s| s.history(false),
                )
                .pending(!s.editor.can_undo()),
            )
            .child(
                tool(
                    "redo",
                    "Redo",
                    "M14 5 L20 11 L14 17 M20 11 H10 Q4 11 4 19",
                    |s| s.history(true),
                )
                .pending(!s.editor.can_redo()),
            );
    }
    bar = bar.child(spacer());
    let h = &s.headphones;
    let (copy, ink) = if h.stop_unconfirmed {
        ("check output", DANGER)
    } else if h.pending() {
        ("switching…", ORANGE)
    } else if h.running() && h.muted {
        ("copy muted", ORANGE)
    } else if h.running() {
        ("copy on", GREEN)
    } else {
        ("extra output", INK)
    };
    let description = if h.running() {
        format!(
            "Extra output · {copy} · {}",
            s.settings.preferences.native.headphone_name
        )
    } else {
        "Extra output for headphones or a virtual cable".into()
    };
    bar = bar.child(
        control("headphones", description.clone(), |s| s.open(Dialog::Headphones))
            .help(description)
            .checked(h.active())
            .px(if w >= 1100. { 9. } else { 7. })
            .border(1., if ink == INK { border_color(LINE) } else { ink })
            .fill(if h.active() { RAISED } else { SURFACE })
            .child(row().center_y().gap(6.)
                .child(glyph("M3 16 V12 A9 9 0 0 1 21 12 V16 M3 14 H8 V21 H5 Q3 21 3 19 Z M21 14 H16 V21 H19 Q21 21 21 19 Z", 18., ink))
                .children((w >= 1100.).then(|| mono(copy).color(ink).a11y_hidden())))
    );
    let device = s.settings.audio_device.as_ref();
    let route = device.map_or_else(
        || String::from("Choose audio devices"),
        crate::devices::describe,
    );
    let caption = match device {
        _ if w < 788. => mono("devices").color(INK),
        None => mono("choose devices").color(INK),
        Some(device) => device_label::caption(device),
    };
    // What the other controls need at their widest, and a little air.
    let others = if compact {
        500.
    } else if w < 1100. {
        664.
    } else {
        760.
    };
    bar = bar.child(
        control("devices", route.clone(), |s| s.open(Dialog::Devices))
            .max_w((w - others).clamp(86., 428.))
            .help(route)
            .child(caption.a11y_hidden()),
    );
    let (cmd, stop) = match s.session.status {
        Status::Live => ("stop audio", true),
        Status::Applying => ("cancel", true),
        Status::Stopping if s.session.stop_unconfirmed() => ("retry stop", true),
        Status::Stopping => ("stopping…", true),
        Status::Lost => ("stop audio", true),
        Status::Stopped if s.waiting_to_start() => ("cancel", true),
        Status::Stopped => ("start audio", false),
    };
    bar.child(if stop {
        button("run", cmd, State::toggle_audio)
            .border(1., if s.running() { GREEN } else { EDGE })
            .pending(s.session.status == Status::Stopping && !s.session.stop_unconfirmed())
    } else {
        primary("run", cmd, State::toggle_audio)
    })
}

/// A column of the strip's font, rounded up, and the space between its items.
const COLUMN: f32 = 7.5;
const GAP: f32 = 14.;

fn columns(text: &str) -> f32 {
    text.chars().count() as f32 * COLUMN
}

/// What the bottom strip shows beside its message. Levels without bars keep
/// their numbers. Without levels, a clipped side still shows its reset.
#[derive(Clone, Copy)]
struct Strip {
    bars: Option<f32>,
    caption: bool,
    load: bool,
}

/// From the full design down. The first that leaves room for the message wins.
const STRIPS: [Strip; 5] = {
    const fn strip(bars: f32, caption: bool, load: bool) -> Strip {
        Strip {
            bars: Some(bars),
            caption,
            load,
        }
    }
    [
        strip(64., true, true),
        strip(64., true, false),
        strip(40., true, false),
        strip(40., false, false),
        strip(0., false, false),
    ]
};
/// For a small window, or a message that does not fit beside any levels.
const BARE: Strip = Strip {
    bars: None,
    caption: false,
    load: false,
};

impl Strip {
    /// Points left for the message. `others` are the items it cannot give up.
    fn room(self, w: f32, others: f32, load: f32, clipped: [bool; 2]) -> f32 {
        let level = |name: &str, clipped: bool| match self.bars.or(clipped.then_some(0.)) {
            Some(bars) if bars > 0. => columns(name) + 6. + bars + 6. + 64. + GAP,
            Some(_) => columns(name) + 6. + 64. + GAP,
            None => 0.,
        };
        let levels = level("in", clipped[0]) + level("out", clipped[1]);
        let divider = if levels > 0. { 1. + GAP } else { 0. };
        let caption = if self.caption {
            columns("output") + 5.
        } else {
            0.
        };
        let load = if self.load { load + GAP } else { 0. };
        // The gain controls: 34 + 84 + 34 with two spaces of 5.
        w - 2. * GAP - others - levels - divider - load - caption - 162. - GAP
    }

    /// The layout for a message, with the room it leaves. Prefers one that
    /// fits the second text, which is complete but brief, to the last.
    fn fit(
        w: f32,
        others: f32,
        load: Option<f32>,
        clipped: [bool; 2],
        texts: &[String],
    ) -> (Self, f32) {
        let room = |strip: Self| strip.room(w, others, load.unwrap_or(0.), clipped);
        let first = |text: Option<&String>| {
            let wanted = text.map_or(0., |text| columns(text));
            STRIPS
                .into_iter()
                .filter(|strip| w >= 700. && (load.is_some() || !strip.load))
                .find(|strip| room(*strip) >= wanted)
        };
        let strip = first(texts.get(1).or(texts.first()))
            .or_else(|| first(texts.last()))
            .unwrap_or(BARE);
        (strip, room(strip))
    }
}

/// The running format, complete first. A rate in kHz is exact, not rounded.
fn metrics(rate: u32, buffer: u32, latency: Option<f64>) -> Vec<String> {
    let full = format!("{rate} Hz  /  {buffer} samples");
    let brief = format!("{} kHz / {buffer}", f64::from(rate) / 1000.);
    let Some(ms) = latency else {
        return vec![full, brief];
    };
    vec![
        format!("{full}  /  {ms:.1} ms"),
        format!("{brief} / {ms:.1} ms"),
        format!("{buffer} / {ms:.1} ms"),
        format!("{ms:.1} ms"),
    ]
}

/// The strip's message, complete first, then shorter ways to say it. The flag
/// marks a name or an error, whose start is still useful when it is cut.
fn message(s: &State) -> (Vec<String>, bool) {
    let texts: &[&str] = if s.running() {
        let session = &s.session;
        let texts = metrics(session.rate, session.buffer, session.total_latency());
        return (texts, false);
    } else if s.session.stop_unconfirmed() {
        &[
            "Audio may still be active. Retry Stop or quit PatchTray.",
            "retry stop or quit",
        ]
    } else if s.session.status == Status::Lost
        && !s.session.device.as_ref().is_some_and(|d| d.auto_reconnect)
    {
        &[
            "Automatic reconnect is off. Open devices to switch or retry.",
            "auto-reconnect is off",
        ]
    } else if s.waiting_to_start() || s.session.status == Status::Lost {
        let device = s.settings.audio_device.as_ref();
        let device = device.map_or_else(|| String::from("device"), crate::devices::describe);
        let texts = vec![
            format!("waiting for {device}"),
            String::from("waiting for device"),
        ];
        return (texts, true);
    } else if s.session.capturing {
        &["reading plug-in settings…", "reading settings…"]
    } else if s.files.pending {
        &["working on preset…"]
    } else if s.picker.scanning || s.picker.probing {
        &["checking devices…"]
    } else if let Some(error) = &s.picker.error {
        return (vec![error.clone(), String::from("check devices")], true);
    } else if s.settings.audio_device.is_none() {
        &["select devices to start audio", "select devices"]
    } else {
        &["ready to start"]
    };
    (
        texts.iter().map(|text| String::from(*text)).collect(),
        false,
    )
}

pub(super) fn status(s: &State, w: f32, h: f32) -> El {
    let (state, ink) = match s.session.status {
        Status::Live if s.session.changed => ("live · edits pending", ORANGE),
        Status::Live => ("live", GREEN),
        Status::Applying => ("applying", ORANGE),
        Status::Stopping if s.session.stop_unconfirmed() => ("stop unconfirmed", DANGER),
        Status::Stopping => ("stopping", ORANGE),
        Status::Lost => ("disconnected", DANGER),
        Status::Stopped => ("stopped", MUTED),
    };
    let title = format!("[ {state} ]");
    let advice = w >= 790. && !s.insert_warnings.is_empty();
    let offer = s.updates.has_offer();
    let load = s
        .levels
        .stats()
        .filter(|_| s.running() && w >= if offer { 1190. } else { 1110. })
        .map(|stats| {
            let text = format!(
                "cpu {:.1}%   xruns {}",
                stats.cpu_load * 100.,
                stats.xrun_count
            );
            (text, if stats.xrun_count > 0 { ORANGE } else { MUTED })
        });
    let sides = [(Direction::Input, "in"), (Direction::Output, "out")];
    let clipped = sides.map(|(side, _)| w >= 700. && s.levels.clipped(side));
    // The two buttons are set in another font, so these are their usual widths.
    let others = columns(&title)
        + GAP
        + if advice { 108. + GAP } else { 0. }
        + if offer { 72. + GAP } else { 0. };
    let (texts, open) = message(s);
    let (plan, room) = Strip::fit(
        w,
        others,
        // A changing load must not move the message between two of its texts.
        load.as_ref().map(|(text, _)| columns(text).max(150.)),
        clipped,
        &texts,
    );
    let full = &texts[0];
    let shown = if open && room >= 240. {
        full
    } else {
        let fits = texts.iter().find(|text| columns(text) <= room);
        fits.unwrap_or(&texts[texts.len() - 1])
    };
    let mut strip = row()
        .key("status-bar")
        .role("region")
        .label("Engine status and levels")
        .w_full()
        .h(h)
        .px(GAP)
        .gap(GAP)
        .center_y()
        .fill(SURFACE)
        .child(mono(title).label(state).color(ink).role("status"));
    for ((side, name), clipped) in sides.into_iter().zip(clipped) {
        if plan.bars.is_none() && !clipped {
            continue;
        }
        let db = s
            .levels
            .master(side)
            .map(|l| l.peak_db())
            .filter(|_| s.running());
        let value = if clipped {
            "clip".into()
        } else {
            board::db_text(db)
        };
        let side_name = if name == "in" { "Input" } else { "Output" };
        let mut item = row().key(format!("meter-{name}")).gap(6.).center_y();
        if clipped {
            item = item
                .focusable(true)
                .role("button")
                .label(format!("{side_name} clipped. Clear overload indicators"))
                .on_press(|s: &mut State| s.levels.clear_clipped());
        } else {
            item = item
                .role("meter")
                .label(format!("{side_name} peak"))
                .range_value(db.unwrap_or(-60.).clamp(-60., 0.) as f64, -60., 0.)
                .a11y_value(if db.is_some() {
                    value.clone()
                } else {
                    "No signal".to_owned()
                });
        }
        let bars = plan.bars.filter(|bars| *bars > 0.);
        strip = strip.child(
            item.child(mono(name).a11y_hidden())
                .children(bars.map(|bars| board::meter(bars, 9., db, clipped)))
                .child(
                    mono(value)
                        .w(64.)
                        .a11y_hidden()
                        .color(if clipped { DANGER } else { INK }),
                ),
        );
    }
    if plan.bars.is_some() || clipped.contains(&true) {
        strip = strip.child(divider());
    }
    if advice {
        strip = strip.child(
            button("insert-advice", "check inserts", |s| {
                s.open(Dialog::Devices)
            })
            .label("Review VoiceMeeter Insert warnings")
            .border(1., ORANGE),
        );
    }
    let text = mono(shown.clone())
        .key("status-message")
        .label(full.clone())
        .grow(1.)
        .min_w(0.)
        .truncate();
    strip = strip.child(if shown == full {
        text.help_when_truncated(full.clone())
    } else {
        text.help(full.clone())
    });
    if offer {
        strip = strip.child(
            button("available-update", "update", |s| s.open(Dialog::Updates))
                .label("Review available PatchTray update")
                .help("View release notes and download options")
                .border(1., ORANGE),
        );
    }
    if let Some((text, ink)) = load.filter(|_| plan.load) {
        strip = strip.child(mono(text).color(ink));
    }
    strip.child(
        row()
            .key("master-output")
            .center_y()
            .gap(5.)
            .children(plan.caption.then(|| mono("output")))
            .child(
                tool(
                    "volume-down",
                    "Lower master output by one decibel",
                    MINUS,
                    |s| Gain::Output.press(s, -1.),
                )
                .pending(s.session.output_gain <= -60.),
            )
            .child(gain_readout("master-level", false, s.session.output_gain))
            .child(
                tool(
                    "volume-up",
                    "Raise master output by one decibel",
                    PLUS,
                    |s| Gain::Output.press(s, 1.),
                )
                .pending(s.session.output_gain >= 12.),
            ),
    )
}

pub(super) fn gain_readout(key: &str, input: bool, value: f64) -> El {
    Gain::master(input).readout(key, value)
}

#[derive(Clone, Copy)]
pub(super) enum Gain {
    Input,
    Output,
    Copy,
}

impl Gain {
    pub(super) fn master(input: bool) -> Self {
        if input {
            Self::Input
        } else {
            Self::Output
        }
    }
    fn title(self) -> &'static str {
        match self {
            Self::Input => "Master input gain",
            Self::Output => "Master output gain",
            Self::Copy => "Extra output gain",
        }
    }
    fn current(self, s: &State) -> f64 {
        match self {
            Self::Input => s.session.input_gain,
            Self::Output => s.session.output_gain,
            Self::Copy => s.headphones.gain,
        }
    }
    fn adjust(self, s: &mut State, delta: f64) {
        match self {
            Self::Input => s.gain(true, delta),
            Self::Output => s.gain(false, delta),
            Self::Copy => s.set_headphone_level(delta, false),
        }
    }
    pub(super) fn press(self, s: &mut State, delta: f64) {
        let before = self.current(s);
        self.adjust(s, delta);
        let value = self.current(s);
        if before != value {
            s.say(
                format!("{} {value:+.1} dB", self.title()),
                rune::LiveRegion::Polite,
            );
        }
    }
    pub(super) fn readout(self, key: &str, value: f64) -> El {
        use rune::{Drag, Key, Phase};
        let db = format!("{value:+.1} dB");
        el().key(key.to_owned())
        .role("slider")
        .focusable(true)
        .label(self.title())
        .range_value(value, -60., if matches!(self, Self::Copy) { 0. } else { 12. })
        .range_step(1.)
        .a11y_value(db.clone())
        .w(84.)
        .h(32.)
        .center()
        .border(1., border_color(LINE))
        .hover_border(EDGE)
        .fill(BG)
        .help("Drag vertically or use arrows to adjust. Page Up and Page Down change 3 dB. Home turns down to −60 dB.")
        .on_step(move |s: &mut State, n, _| self.adjust(s, n as f64))
        .on_set_value(move |s: &mut State, v, _| self.adjust(s, v - self.current(s)))
        .on_key(move |s: &mut State, e, _| {
            let step = match e.key {
                Key::Left | Key::Down => -1.,
                Key::Right | Key::Up => 1.,
                Key::PageDown => -3.,
                Key::PageUp => 3.,
                Key::Home => -60. - self.current(s),
                _ => return false,
            };
            self.adjust(s, step);
            true
        })
        .on_drag(move |s: &mut State, d: &mut Drag, _| {
            if d.phase == Phase::Down {
                d.data = value as f32;
                return;
            }
            let target = d.data as f64
                - if d.cancelled() {
                    0.
                } else {
                    (d.dy as f64 * 0.1).round()
                };
            self.adjust(s, target - self.current(s));
        })
        .child(
            mono(db)
                .color(if value > 0. { ORANGE } else { INK })
                .a11y_hidden(),
        )
    }
}

pub(super) fn notice(s: &State, w: f32, h: f32) -> El {
    let ink = if s.error { DANGER } else { INK };
    let mut bar = row()
        .key("notice")
        .role("region")
        .label("Messages")
        .on_focus_within_change(|s: &mut State, inside, _| s.focus_notice(inside))
        .w_full()
        .h(h)
        .px(12.)
        .gap(12.)
        .center_y()
        .fill(PANEL)
        .child(
            el().w(3.)
                .h(h - 16.)
                .fill(if s.error { DANGER } else { ORANGE })
                .a11y_hidden(),
        )
        .child(
            col()
                .key("notice-text")
                .min_w(0.)
                .grow(1.)
                .max_h(h - 4.)
                .scroll(ScrollSpec::default())
                .child(
                    label(s.message.clone())
                        .w_full()
                        .wrap()
                        .selectable(true)
                        .color(ink),
                ),
        );
    if s.show_startup_settings {
        bar = bar.child(button("startup-settings", "preferences", |s| {
            s.clear_notice();
            s.open(Dialog::Preferences);
        }));
    } else if let Some(n) = s.faults.offer().and_then(|id| s.editor.graph.node(id)) {
        // Before the words below, which the name of an effect can contain.
        let id = n.id.clone();
        bar = bar.child(
            button("reload-stopped", "reload", |_| {})
                .label(format!("Reload {}", n.name))
                .pending(s.busy() || s.session.changed)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    s.plugin_window(&id, true);
                    if tx.by_keys() {
                        // This button goes away. The next message stays here.
                        tx.focus("dismiss-notice", true);
                    }
                }),
        );
    } else if s.error && w >= 600. {
        let msg = s.message.to_lowercase();
        if s.session.stop_unconfirmed() {
            bar = bar.child(button("retry-stop", "retry stop", State::stop));
        } else if msg.contains("blocked") || msg.contains("quarantin") {
            bar = bar.child(button("review-blocked", "blocked plug-ins", |s| {
                s.open(Dialog::Quarantine)
            }));
        } else if msg.contains("pro license")
            || msg.contains("patchtray pro")
            || msg.contains("free ")
        {
            bar = bar.child(button("review-license", "license", |s| {
                s.open(Dialog::License)
            }));
        } else if msg.contains("device")
            || msg.contains("driver")
            || s.session.status == Status::Lost
        {
            bar = bar.child(button("review-devices", "devices", |s| {
                s.open(Dialog::Devices)
            }));
        }
    }
    bar.child(
        tool(
            "dismiss-notice",
            "Dismiss message",
            CLOSE,
            State::clear_notice,
        )
        .fill(PANEL),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec, ElementInfo, Env, Runtime};

    /// Both sides of each threshold, and 800, 860 and 1280 at 150%.
    const WIDTHS: [f32; 21] = [
        533., 573., 640., 699., 700., 724., 759., 760., 789., 790., 800., 853., 900., 959., 1024.,
        1109., 1110., 1123., 1200., 1280., 1450.,
    ];

    /// The strip alone, so a check of many widths stays quick.
    fn stage(s: &State, cx: &mut Cx<State>) -> El {
        let (w, _) = cx.window_size();
        status(s, w, 40.)
    }
    fn driver(scene: fn(&mut State)) -> Runtime<State> {
        let size = (1280., 40.);
        let app = App::new(AppSpec::new(
            "PatchTray status tests",
            size,
            State::default,
            stage,
        ))
        .init(move || {
            let mut s = State::default();
            scene(&mut s);
            s
        });
        let mut rt = app.headless_runtime(size, Env::new(true, 1.));
        rt.frame(0.);
        rt
    }
    fn at(rt: &mut Runtime<State>, w: f32) -> Vec<ElementInfo> {
        rt.set_viewport((w, 40.), 1.);
        rt.frame(0.016);
        rt.frame(0.016);
        let mut all = rt.elements();
        all.retain(|e| !e.exiting);
        all
    }
    fn find<'a>(all: &'a [ElementInfo], key: &str) -> Option<&'a ElementInfo> {
        all.iter().find(|e| e.key.as_deref() == Some(key))
    }
    fn shown(all: &[ElementInfo]) -> &str {
        let e = find(all, "status-message").expect("message");
        e.text.as_deref().unwrap_or_default()
    }
    fn right(e: &ElementInfo) -> f32 {
        e.rect[0] + e.rect[2]
    }

    fn live(s: &mut State) {
        s.session.status = Status::Live;
        s.session.running = true;
        s.session.rate = 48_000;
        s.session.buffer = 256;
        s.session.latency = Some(14.7);
        s.levels.ingest(3, r#"{"cpu_load":0.047,"peak_load":0.11,"headroom_us":1200,"xrun_count":0,"device_xrun_count":0,"dsp_xrun_count":0,"callback_count":200,"xrun":false}"#);
        s.levels.ingest(18, r#"{"generation":1,"inputs":[{"channel":0,"peak":0.25,"rms":0.1,"clipped":false}],"outputs":[{"channel":0,"peak":0.15,"rms":0.09,"clipped":false}]}"#);
    }
    fn edited(s: &mut State) {
        live(s);
        s.session.changed = true;
    }
    fn warned(s: &mut State) {
        edited(s);
        s.insert_warnings = vec!["Insert is off".into()];
    }
    fn clipped(s: &mut State) {
        edited(s);
        s.levels.ingest(18, r#"{"generation":2,"inputs":[{"channel":0,"peak":1.2,"rms":0.6,"clipped":true}],"outputs":[{"channel":0,"peak":1.1,"rms":0.6,"clipped":true}]}"#);
    }
    fn clipped_and_warned(s: &mut State) {
        clipped(s);
        s.insert_warnings = vec!["Insert is off".into()];
    }
    fn chosen(s: &mut State) {
        s.settings.audio_device = serde_json::from_value(serde_json::json!({
            "backend": "wasapi_shared",
            "juce_type_name": "Windows Audio",
            "display_name": "Microphone to Headphones",
            "input_endpoint_id": "in",
            "output_endpoint_id": "out",
            "container_id": null,
            "input_endpoint_name": "Microphone (USB PnP Sound Device)",
            "output_endpoint_name": "Headphones (USB PnP Sound Device)",
            "sample_rate_hz": null,
            "buffer_size_samples": null,
            "auto_reconnect": true,
            "last_layout_fingerprint": null,
        }))
        .expect("device");
    }
    fn waiting(s: &mut State) {
        chosen(s);
        s.session.status = Status::Lost;
        s.session.device = s.settings.audio_device.clone();
    }

    #[test]
    fn short_metrics_stay_exact() {
        assert_eq!(
            metrics(44_100, 512, Some(11.64)),
            [
                "44100 Hz  /  512 samples  /  11.6 ms",
                "44.1 kHz / 512 / 11.6 ms",
                "512 / 11.6 ms",
                "11.6 ms",
            ]
        );
        assert_eq!(
            metrics(11_025, 64, None),
            ["11025 Hz  /  64 samples", "11.025 kHz / 64"]
        );
        for (rate, text) in [
            (22_050, "22.05 kHz / 1"),
            (48_000, "48 kHz / 1"),
            (88_200, "88.2 kHz / 1"),
            (176_400, "176.4 kHz / 1"),
            (192_000, "192 kHz / 1"),
        ] {
            assert_eq!(metrics(rate, 1, None)[1], text);
        }
    }

    #[test]
    fn the_strip_says_something_whole_at_every_width() {
        let scenes = [
            ("live", live as fn(&mut State)),
            ("edited", edited),
            ("warned", warned),
            ("clipped", clipped),
            ("unset", |_| {}),
            ("ready", chosen),
            ("waiting", waiting),
            ("lost", |s| s.session.status = Status::Lost),
            ("stuck", |s| s.session.status = Status::Stopping),
        ];
        let mut issues = vec![];
        for (name, scene) in scenes {
            let mut rt = driver(scene);
            let (texts, open) = message(&rt.state);
            for w in WIDTHS {
                let all = at(&mut rt, w);
                let text = find(&all, "status-message").expect("message");
                let mut check = |ok: bool, what: &str| {
                    if !ok {
                        issues.push(format!("{name}/{w}: {what}, shows {:?}", text.text));
                    }
                };
                // A name may be cut, but only once it has said enough.
                check(
                    !text.text_cut || (open && text.rect[2] >= 200.),
                    "the message is cut",
                );
                check(
                    text.label.as_ref() == Some(&texts[0]),
                    "the label is not the full message",
                );
                // The tooltip has the full message whenever the strip does not.
                let partial = text.text_cut || text.text.as_ref() != Some(&texts[0]);
                check(
                    text.help.as_ref() == partial.then_some(&texts[0]),
                    "the tooltip does not match what is missing",
                );
                let state = all.iter().find(|e| e.role == "status").expect("state");
                check(!state.text_cut && state.label.is_some(), "the state is cut");

                // The items keep clear of each other and inside the window.
                let bar = find(&all, "status-bar").expect("strip");
                let inside = format!("{}/", bar.path);
                let mut items: Vec<_> = all
                    .iter()
                    .filter(|e| {
                        let rest = e.path.strip_prefix(&inside);
                        rest.is_some_and(|rest| !rest.contains('/'))
                    })
                    .collect();
                items.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
                let clear = |e: &[&ElementInfo]| right(e[0]) <= e[1].rect[0] + 0.6;
                check(items.windows(2).all(clear), "items overlap");
                let last = find(&all, "volume-up").expect("gain control");
                check(right(last) <= w - GAP + 0.6, "the gain does not fit");
            }
        }
        assert!(issues.is_empty(), "{}", issues.join("\n"));
    }

    #[test]
    fn running_metrics_are_brief_before_they_are_dropped() {
        const FULL: &str = "48000 Hz  /  256 samples  /  14.7 ms";
        const BRIEF: &str = "48 kHz / 256 / 14.7 ms";
        let mut rt = driver(live);
        for w in WIDTHS {
            let all = at(&mut rt, w);
            let text = shown(&all);
            assert!([FULL, BRIEF].contains(&text), "{w}: {text}");
        }
        // Pending edits shorten the message. They never hide the levels.
        for scene in [live as fn(&mut State), edited] {
            let mut rt = driver(scene);
            for w in WIDTHS {
                let all = at(&mut rt, w);
                for key in ["meter-in", "meter-out"] {
                    assert_eq!(find(&all, key).is_some(), w >= 700., "{w}: {key}");
                }
                assert!(shown(&all).ends_with("14.7 ms"), "{w}");
            }
        }
        // 1280 pixels at 150%, then the full design.
        let all = at(&mut rt, 853.);
        assert_eq!(shown(&all), BRIEF);
        for w in [1200., 1280., 1450.] {
            let all = at(&mut rt, w);
            assert_eq!(shown(&all), FULL, "{w}");
            for wanted in ["output", "cpu 4.7%   xruns 0"] {
                let found = all.iter().any(|e| e.text.as_deref() == Some(wanted));
                assert!(found, "{w}: no {wanted}");
            }
        }
        let mut rt = driver(chosen);
        for w in WIDTHS {
            assert_eq!(shown(&at(&mut rt, w)), "ready to start", "{w}");
        }
    }

    #[test]
    fn a_clipped_level_can_be_cleared_wherever_levels_show() {
        for w in WIDTHS.into_iter().filter(|w| *w >= 700.) {
            for scene in [clipped as fn(&mut State), clipped_and_warned] {
                let mut rt = driver(scene);
                let all = at(&mut rt, w);
                for key in ["meter-in", "meter-out"] {
                    let e = find(&all, key).expect(key);
                    assert!(e.role == "button" && e.focusable, "{w}: {key}");
                }
                let (x, y) = rt.find("meter-out").expect("reset");
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.016);
                assert!(!rt.state.levels.clipped(Direction::Input), "{w}");
                assert!(!rt.state.levels.clipped(Direction::Output), "{w}");
            }
        }
    }
}
