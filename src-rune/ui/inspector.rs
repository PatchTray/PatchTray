use super::*;
use crate::{
    app::PAGE,
    graph::{Connection, Node},
    mapping::Target,
    parameters::{Param, Phase as ParamPhase},
};
use rune::{Drag, Key, Phase};

pub(super) fn panel(s: &State, w: f32, h: f32) -> El {
    let mut pane = col()
        .key("inspector")
        .size(w, h)
        .role("complementary")
        .label("Inspector")
        .clip_soft(0.)
        .fill(SURFACE)
        .child(
            row()
                .w_full()
                .h(46.)
                .px(12.)
                .center_y()
                .justify_between()
                .child(heading("inspector"))
                .child(tool("close-inspector", "Close inspector", CLOSE, |s| {
                    s.inspector = false
                })),
        )
        .child(rule());
    let mut body = scroll("inspector-body").gap(12.).padding(14.);
    if let Some((a, b)) = &s.editor.cable {
        if let Some(c) = s
            .editor
            .graph
            .connections
            .iter()
            .find(|c| &c.source == a && &c.target == b)
        {
            body = wire(s, c, body);
        }
    } else if let Some(n) = s.editor.current() {
        body = body
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(5.)
                    .child(
                        label(n.name.clone())
                            .wrap()
                            .grow(1.)
                            .min_w(0.)
                            .font(TextStyle::new(16., 600.)),
                    )
                    .child(tool("rename-node", "Rename node", EDIT, State::rename_node)),
            )
            .child(mono(format!(
                "{}  /  {}",
                board::kind(n),
                board::binding(n)
            )));
        if !s.editor.routed(&n.id) {
            body = body.child(
                label("No complete route. Connect a source through this node to an output.")
                    .color(ORANGE)
                    .w_full()
                    .wrap(),
            );
        }
        body = match n.kind {
            Kind::Input | Kind::Output => io(s, n, body),
            Kind::Plugin => plugin(s, n, body, w - 30.),
            Kind::Midi => body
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
                .child(button("panic", "all notes off", State::panic_midi)),
        };
        let id = n.id.clone();
        pane = pane.child(body).child(rule()).child(
            row()
                .w_full()
                .padding(12.)
                .gap(8.)
                .children(
                    (n.kind != Kind::Output)
                        .then(|| button("connect", "connect", move |s| s.wire(&id))),
                )
                .child(spacer())
                .child(
                    button("remove", "remove", State::remove).off(s.editor.graph.is_last_io(&n.id)),
                ),
        );
        return pane;
    }
    pane.child(body)
}

fn io(s: &State, n: &Node, mut body: El) -> El {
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
    let rms = s
        .levels
        .level(&n.id)
        .filter(|_| s.running())
        .map(|l| l.rms_db());
    let (a, b) = (n.id.clone(), n.id.clone());
    body = body
        .child(board::meter(204., 13., db, db.is_some_and(|v| v >= 0.)))
        .child(mono(format!("peak  {}", board::db_text(db))).color(INK))
        .child(mono(format!("RMS   {}", board::db_text(rms))))
        .child(rule())
        .child(label(format!("master {name} gain")))
        .child(
            row()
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
                    .fill(RAISED),
                )
                .child(chrome::gain_readout("gain-value", input, gain))
                .child(
                    tool(
                        "gain-up",
                        &format!("Increase {name} gain by one decibel"),
                        PLUS,
                        move |s| chrome::Gain::master(input).press(s, 1.),
                    )
                    .fill(RAISED),
                ),
        )
        .child(rule())
        .child(label("device channels"))
        .child(
            row()
                .w_full()
                .gap(6.)
                .child(chip("mono", "mono", !stereo, move |s| {
                    s.bind(&a, channel, false)
                }))
                .child(
                    chip("stereo", "stereo", stereo, move |s| {
                        s.bind(&b, channel.min(count.saturating_sub(2) as u32) & !1, true)
                    })
                    .off(count < 2),
                ),
        );
    if channels.is_none() {
        body = body.child(
            mono("offline · choose a device to see its channels")
                .w_full()
                .wrap(),
        );
    }
    for i in (0..count.saturating_sub(stereo as usize)).step_by(if stereo { 2 } else { 1 }) {
        let id = n.id.clone();
        let name = if let Some(ch) = channels {
            if stereo {
                format!("{} + {}  {} / {}", i + 1, i + 2, ch[i], ch[i + 1])
            } else {
                format!("{}  {}", i + 1, ch[i])
            }
        } else if stereo {
            format!("channels {} + {}", i + 1, i + 2)
        } else {
            format!("channel {}", i + 1)
        };
        let selected = channel == i as u32;
        body = body.child(
            control(format!("channel-{i}"), name.clone(), move |s| {
                s.bind(&id, i as u32, stereo)
            })
            .checked(selected)
            .w_full()
            .px(8.)
            .border(1., if selected { ORANGE } else { border_color(LINE) })
            .fill(if selected { RAISED } else { SURFACE })
            .child(
                label(name)
                    .font(TextStyle::new(13., 500.))
                    .truncate()
                    .a11y_hidden(),
            ),
        );
    }
    if !input {
        let source = n.id.clone();
        body = body.child(button("monitor-output", "extra output", move |s| {
            if !s.headphones.active() {
                s.headphones.source = source.clone();
            }
            s.open(Dialog::Headphones);
        }));
    }
    body.child(button("change-device", "change devices", |s| {
        s.open(Dialog::Devices)
    }))
}

fn wire(s: &State, c: &Connection, mut list: El) -> El {
    let g = &s.editor.graph;
    let (Some(a), Some(b)) = (g.node(&c.source), g.node(&c.target)) else {
        return list;
    };
    list = list
        .child(mono(if c.midi { "MIDI cable" } else { "audio cable" }))
        .child(label(format!("{} → {}", a.name, b.name)).wrap().w_full())
        .child(rule());
    if c.midi {
        list = list.child(label("pass MIDI channels"));
        let (a1, b1) = (a.id.clone(), b.id.clone());
        list = list.child(chip(
            "all-channels",
            "all channels",
            c.midi_channels.is_empty(),
            move |s| s.midi_filter(&a1, &b1, &[]),
        ));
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
        list = list.child(label("channel map"));
        for from in 0..a.output_channels() {
            for to in 0..b.input_channels() {
                let (left, right) = (a.id.clone(), b.id.clone());
                let mut next = pairs.clone();
                let selected = pairs.contains(&(from, to));
                if selected {
                    next.retain(|pair| *pair != (from, to));
                } else {
                    next.push((from, to));
                }
                let title = format!("out {} → in {}", from + 1, to + 1);
                let disabled = next.is_empty();
                list = list.child(
                    chip(format!("pair-{from}-{to}"), title, selected, move |s| {
                        s.channel_map(&left, &right, &next)
                    })
                    .off(disabled),
                );
            }
        }
        let (a, b) = (a.id.clone(), b.id.clone());
        list = list.child(button("default-map", "reset channel map", move |s| {
            s.channel_map(&a, &b, &[])
        }));
    }
    list.child(rule())
        .child(button("disconnect", "disconnect cable", State::remove))
}

fn plugin(s: &State, n: &Node, mut body: El, width: f32) -> El {
    let id = &n.id;
    let (a, b, c, d) = (id.clone(), id.clone(), id.clone(), id.clone());
    if let Some(blocked) = s.blocked(&n.path) {
        let path = blocked.path.clone();
        body = body
            .child(label("This plug-in is blocked.").color(DANGER))
            .child(label(blocked.reason.clone()).w_full().wrap())
            .child(mono(n.path.clone()).selectable(true).wrap().w_full())
            .child(
                label("Only unblock a file you trust. Retrying can start monitoring.")
                    .w_full()
                    .wrap()
                    .color(MUTED),
            )
            .child(
                button("retry-blocked", "unblock and retry", move |s| {
                    s.unblock_and_retry(path.clone())
                })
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
        body = body.child(mono("not yet live").color(ORANGE));
    }
    // Route updates are brief and frequent. Hold the controls, so that a
    // focused one does not lose the keyboard on every edit.
    let held = s.busy() || s.session.changed;
    let editor = if s.controls_in_inspector(id) {
        // Works at any time. While stopped it says how to get the controls.
        button("open-editor", "controls", move |s| {
            s.plugin_window(&c, false)
        })
        .help("Go to this effect's controls below. It has no separate window.")
    } else {
        button("open-editor", "editor", move |s| s.plugin_window(&c, false))
            .pending(held)
            .off(!s.running())
    };
    body = body
        .child(
            row()
                .w_full()
                .gap(6.)
                .child(
                    chip("bypass", "bypass", n.bypassed, move |s| {
                        s.runtime_toggle(&a, true)
                    })
                    .grow(1.),
                )
                .child(
                    chip("mute", "mute", n.muted, move |s| {
                        s.runtime_toggle(&b, false)
                    })
                    .grow(1.),
                ),
        )
        .child(
            row().w_full().gap(6.).child(editor.grow(1.)).child(
                button("reload-plugin", "reload", move |s| {
                    s.plugin_window(&d, true)
                })
                .pending(held)
                .off(!s.running())
                .grow(1.),
            ),
        )
        .child(
            row()
                .w_full()
                .gap(6.)
                .child(button("learn-plugin", "MIDI learn", State::learn_control).grow(1.))
                .child(button("edit-pages", "edit pages", State::open_pages).grow(1.)),
        )
        .child(rule());
    if !s.running() {
        return body
            .child(
                label("Start audio to load the plug-in and its controls.")
                    .w_full()
                    .wrap()
                    .color(MUTED),
            )
            .child(
                primary("start-from-node", "start audio", State::toggle_audio).pending(s.busy()),
            );
    }
    let ids = s.param_ids(id);
    let page = s.param_page.min(ids.len().saturating_sub(1) / PAGE);
    let pages = ids.len().div_ceil(PAGE);
    if let Some(error) = s.params.error(id) {
        let id = id.clone();
        body = body
            .child(label(error).w_full().wrap().color(DANGER))
            .child(button("retry-params", "retry controls", |_| {}).on_press(
                move |s: &mut State, tx: &mut Tx| {
                    // The message and this button go away.
                    s.params.retry(&id);
                    tx.focus("field-params", tx.by_keys());
                },
            ));
    }
    let view = crate::pages::View::new(n, &s.params);
    if view.grids.len() > 1 {
        body = body.child(
            row()
                .w_full()
                .gap(6.)
                .center_y()
                .justify_between()
                .child(
                    tool(
                        "prev-page",
                        "Previous plug-in page",
                        "M15 5 L8 12 L15 19",
                        |s| s.change_plugin_page(-1),
                    )
                    .pending(view.page == 0),
                )
                .child(mono(format!("page {} / {}", view.page + 1, view.grids.len())).color(INK))
                .child(
                    tool("next-page", "Next plug-in page", "M9 5 L16 12 L9 19", |s| {
                        s.change_plugin_page(1)
                    })
                    .pending(view.page + 1 == view.grids.len()),
                ),
        );
    }
    body = body
        .child(
            row()
                .w_full()
                .center_y()
                .child(label("parameters"))
                .child(spacer())
                .child(
                    mono(format!("{}", ids.len()))
                        .role("status")
                        .label(format!("{} matching parameters", ids.len())),
                ),
        )
        .child(
            field("field-params", "Find a parameter", &s.param_search, |s| {
                s.param_page = 0;
                &mut s.param_search
            })
            .w_full(),
        );
    if pages > 1 {
        body = body.child(
            row()
                .center_y()
                .justify_between()
                .w_full()
                .child(button("prev-controls", "prev", |s| s.page(-1)).pending(page == 0))
                .child(mono(format!("{} / {pages}", page + 1)))
                .child(button("next-controls", "next", |s| s.page(1)).pending(page + 1 >= pages)),
        );
    }
    if ids.is_empty() {
        body = body.child(
            mono(match s.params.phase(id) {
                ParamPhase::Discovering | ParamPhase::Idle => "loading controls…",
                ParamPhase::Ready if !s.param_search.text.is_empty() => "no matching controls",
                ParamPhase::Ready => "no exposed controls",
                ParamPhase::Failed => "control list unavailable",
            })
            .w_full()
            .wrap(),
        );
    } else {
        let start = page * PAGE;
        let end = (start + PAGE).min(ids.len());
        for &key in &ids[start..end] {
            if let Some(p) = s.params.param(id, key) {
                let meter = s
                    .levels
                    .plugin_meters(id)
                    .iter()
                    .find(|m| m.param_id == p.id);
                body = body.child(param(id, p, width, held, meter));
            }
        }
    }
    body
}

fn param(
    id: &str,
    p: &Param,
    w: f32,
    held: bool,
    meter: Option<&crate::levels::PluginMeter>,
) -> El {
    let (value, key) = (meter.map_or(p.value, |m| m.value), p.id);
    let display = meter
        .filter(|m| !m.display.is_empty())
        .map(|m| m.display.clone())
        .or_else(|| p.text())
        .unwrap_or_else(|| format!("{:.1}%", value * 100.));
    let mut entry = col()
        .key(format!("parameter-{key}"))
        .w_full()
        .gap(2.)
        .child(
            row()
                .w_full()
                .gap(6.)
                .center_y()
                .child(label(p.name.clone()).min_w(0.).grow(1.).truncate())
                .child(mono(display.clone()).max_w(w * 0.45).truncate().color(INK)),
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
    let track = w - 76.;
    let slider = if p.options.len() >= 2 && p.options.len() <= 128 {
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
        el().key(format!("value-{key}"))
            .focusable(true)
            .role("button")
            .label(format!("{} · {}. Choose a value", p.name, current))
            .size(track, 34.)
            .px(8.)
            .fill(RAISED)
            .border(1., border_color(EDGE))
            .pending(held)
            .center_y()
            .on_press(move |_: &mut State, tx: &mut Tx| {
                let mut menu = rune::PopupMenu::new();
                let mut values = Vec::with_capacity(options.len());
                for (index, (caption, v)) in options.iter().enumerate() {
                    values.push(*v);
                    menu = menu.item(
                        rune::PopupItem::new(index.to_string(), caption.clone())
                            .checked(selected == Some(index)),
                    );
                }
                let id = node.clone();
                tx.popup_menu(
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
                    .child(label(current).min_w(0.).grow(1.).truncate())
                    .child(glyph("M5 9 L12 16 L19 9", 14., MUTED)),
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
            .child(el().size(track, 4.).fill(EDGE).a11y_hidden())
            .child(
                el().absolute(0., 15.)
                    .size(track * value as f32, 4.)
                    .fill(ORANGE)
                    .a11y_hidden(),
            )
            .child(
                el().absolute((track - 8.) * value as f32, 8.)
                    .size(8., 18.)
                    .fill(INK)
                    .a11y_hidden(),
            )
    };
    entry = entry.child(
        row()
            .gap(4.)
            .center_y()
            .child(slider)
            .child(
                tool(
                    &format!("reset-{key}"),
                    &format!("Reset {}", p.name),
                    "M5 4 V10 H11 M5 10 A8 8 0 1 1 5 16",
                    move |s| s.adjust(&d, key, default),
                )
                .pending(held),
            )
            .child(
                tool(
                    &format!("learn-{key}"),
                    &format!("MIDI learn {}", p.name),
                    ROUTE,
                    move |s| s.learn_target(Target::param(e.clone(), key)),
                )
                .pending(held)
                .off(!p.eligible() || !p.automatable()),
            ),
    );
    entry
}
