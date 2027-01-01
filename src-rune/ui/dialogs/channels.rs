//! Review just the ports that do not fit the new device. This view edits
//! the pending proposal only. No graph, preset or driver changes on focus.
use super::*;
use crate::remap::{Choice, Plan};
use rune::FocusGroupAxis;

/// A socket of the device. A plugged one has a pin, so its colour only repeats
/// that.
fn socket(side: Option<&str>, pin: Option<Color>) -> El {
    col()
        .gap(3.)
        .items_center()
        .child(
            el().size(18., 18.)
                .center()
                .fill(BG)
                .border(1., pin.unwrap_or(border_color(EDGE)))
                .children(pin.map(|ink| led(6., ink))),
        )
        .children(side.map(tiny))
}
/// One place a port can move to: its sockets, their numbers and what the
/// driver calls them. The names wrap, they are often all that tells two apart.
fn place(
    list: &str,
    key: String,
    holds: &str,
    entry: &Choice,
    selected: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let channels = &entry.binding.channels;
    let pin = |ink| selected.then_some(ink);
    let sockets = if channels.len() == 2 {
        row()
            .gap(4.)
            .child(socket(Some("l"), pin(INK)))
            .child(socket(Some("r"), pin(ORANGE)))
    } else {
        row().child(socket(None, pin(ORANGE)))
    };
    let (port, names) = entry.label.split_once("  ").unwrap_or((&entry.label, ""));
    // By what it holds as well: when a port goes, the next one takes its place.
    let holds = format!("{key} {holds} {}", entry.label);
    // Without a height, so that a row of them is as high as its highest.
    listed(row().key(key.clone()), list, &key)
        .role("radio")
        .label(sentence(&entry.label))
        .help(entry.label.clone())
        // The tooltip has the same words in lowercase.
        .description("")
        .focusable(true)
        .no_focus_follows()
        .checked(selected)
        .min_h(50.)
        .px(10.)
        .py(8.)
        .gap(10.)
        .fill(if selected { BG } else { SURFACE })
        .border(1., super::device::edge(selected))
        .hover_fill(RAISED)
        .press_fill(LINE)
        .on_press(answer(holds, move |s, _| action(s)))
        .child(sockets.shrink_by(0.).a11y_hidden())
        .child(
            col()
                .grow(1.)
                .min_w(0.)
                .gap(3.)
                .a11y_hidden()
                .child(mono(port).color(if selected { ORANGE } else { INK }))
                .child(tiny(names).color(MUTED).w_full().wrap_anywhere()),
        )
}
/// Where every port in the list ends up. The choices above have said it all to
/// a screen reader, so this is only for the eye.
fn readout(plan: &Plan) -> El {
    let mut lines = col()
        .w_full()
        .gap(6.)
        .padding(16.)
        .fill(BG)
        .border(1., border_color(LINE));
    for item in plan.rows() {
        let chosen = item.selected.and_then(|at| item.choices.get(at));
        let (text, ink) = match (chosen, plan.conflict(item)) {
            (None, _) => ("no channel chosen".into(), DANGER),
            (Some(choice), Some(other)) => {
                (format!("{} · also “{}”", choice.label, other.name), DANGER)
            }
            (Some(choice), None) => (choice.label.clone(), GREEN),
        };
        // The green can recede. The red could not be read any fainter.
        let name = if ink == DANGER { ink } else { ink.alpha(0.7) };
        lines = lines.child(
            row()
                .w_full()
                .gap(8.)
                .child(
                    mono(format!("{}:", item.name))
                        .color(name)
                        .max_w_frac(0.4)
                        .shrink_by(0.)
                        .truncate()
                        .help_when_truncated(item.name.clone()),
                )
                .child(mono(text).color(ink).grow(1.).min_w(0.).wrap_anywhere()),
        );
    }
    col()
        .w_full()
        .gap(6.)
        .a11y_hidden()
        .child(legend("Readout"))
        .child(lines)
}
fn named(title: &str, value: String) -> El {
    fact(title, label(value).wrap_anywhere()).w_full()
}

/// The dialog's page, with this much `room` for it.
pub(super) fn panel(s: &State, room: f32) -> El {
    let mut body = col().w_full().gap(16.);
    let Some(request) = &s.session.start else {
        return body;
    };
    let Some(plan) = &request.plan else {
        return body;
    };
    let blocked = plan.blocked();
    if let Some(reason) = blocked {
        // Nothing can be matched, so this is what the dialog has to say.
        let reason = label(reason).w_full().wrap_anywhere().role("status");
        body = body.child(
            state("blocked", DANGER)
                .key("channels-blocked")
                .child(reason),
        );
    }
    if let Some((name, _)) = &request.incoming {
        body = body.child(named("Preset to open", name.clone()));
    }
    body = body
        .child(fact("Device", super::route(s, &request.device)).w_full())
        .child(para("Review the channels that need attention on this device. The other connections stay in place. Your saved preset will not change until you save it.").key(MESSAGE));
    if blocked.is_some() {
        return body;
    }
    for (i, item) in plan.rows().iter().enumerate() {
        let kind = if item.kind == crate::graph::Kind::Input {
            "Input"
        } else {
            "Output"
        };
        let line = el().h(1.).min_w(8.).grow(1.).fill(border_color(LINE));
        let mut section = col().w_full().gap(8.).child(
            row()
                .w_full()
                .gap(8.)
                .flex_wrap()
                .center_y()
                .child(label(&item.name).min_w(0.).wrap_anywhere())
                .child(tiny(kind).color(MUTED).text_case(TextCase::Lowercase))
                .child(line.a11y_hidden())
                .child(
                    tiny(format!("Was channel {}", item.current)).text_case(TextCase::Lowercase),
                ),
        );
        if !item.choices.is_empty() {
            // The grid is inside what scrolls. As one element, the height limit
            // would squeeze its rows and names would run out of their cells.
            let mut bay = el().w_full().gap(6.).auto_fill_columns(168.);
            let list = format!("channels-{i}");
            for (j, entry) in item.choices.iter().enumerate() {
                let id = item.id.clone();
                let choice = place(
                    &list,
                    format!("channel-{i}-{j}"),
                    &item.id,
                    entry,
                    item.selected == Some(j),
                    move |s| {
                        if let Some(plan) = s.session.start.as_mut().and_then(|r| r.plan.as_mut()) {
                            plan.select(&id, j);
                            s.clear_notice();
                        }
                    },
                );
                let first = item.selected.unwrap_or_default() == j;
                bay = bay.child(if first { choice.autofocus() } else { choice });
            }
            section = section.child(thumb_beside(
                col()
                    .w_full()
                    // In a low window all it shows of itself is in sight.
                    .max_h((room - 34.).clamp(95., 222.))
                    .scroll(ScrollSpec::default())
                    .key(list)
                    .role("radiogroup")
                    .label(item.title())
                    // Left and Right go through the places as they are listed.
                    // Up and Down go to the one that is drawn there.
                    .focus_group()
                    .focus_group_active(format!(
                        "channel-{i}-{}",
                        item.selected.unwrap_or_default()
                    ))
                    .focus_group_axis(FocusGroupAxis::Horizontal)
                    .directional_focus()
                    .no_focus_follows()
                    .child(bay),
            ));
        }
        if let Some(note) = item.note() {
            section = section.child(para(note).role("status"));
        }
        body = body.child(section);
    }
    body = body.child(readout(plan));
    if let Some(problem) = plan.problem() {
        body = body.child(
            label(problem)
                .key("channels-problem")
                .color(DANGER)
                .role("status")
                .w_full()
                .wrap_anywhere(),
        );
    }
    body
}

pub(super) fn actions(s: &State, width: f32) -> El {
    let ready = s
        .session
        .start
        .as_ref()
        .and_then(|r| r.plan.as_ref())
        .is_some_and(|p| p.problem().is_none());
    let listen = s.session.start.as_ref().is_some_and(|r| r.listen);
    let held = s.busy() || s.picker.scanning || s.picker.probing;
    let cancel = reply(width, plain, "channels-cancel", "cancel", "cancel")
        .on_press(answer("channels-cancel", |s, _| s.cancel_dialog()))
        .autofocus();
    let (name, short) = if !listen {
        ("match and save route", "match and save")
    } else if s.running() {
        ("apply changes", "apply changes")
    } else {
        ("continue", "continue")
    };
    foot_with(width, Some(cancel)).child(
        reply(width, main_one, "channels-apply", name, short)
            .on_press(answer("channels-apply", |s, _| s.confirm_channels()))
            .pending(held)
            .off(!held && !ready),
    )
}

#[cfg(test)]
mod tests {
    use super::super::device::tests::{faults, focused, no_next_row, rows_hold, show, ROOM};
    use super::*;
    use crate::{audio_config::DeviceBinding, graph::Graph};
    use rune::{Key, KeyEvent, Mods};

    /// A patch from a larger interface, on a driver with many long names.
    fn crowded(s: &mut State) {
        crowded_patch(s);
        let names: Vec<_> = (1..=34)
            .map(|i| format!("Voicemeeter Insert {i} (strip input, left or right)"))
            .collect();
        let caps = s.picker.caps.as_mut().unwrap();
        caps.input_channel_names.clone_from(&names);
        caps.output_channel_names = names;
        s.set_device(false);
        assert_eq!(s.dialog, Dialog::MatchChannels);
    }
    fn crowded_patch(s: &mut State) {
        let mut graph = Graph::default();
        let input = graph.add_io(true, DeviceBinding::stereo([40, 41])).unwrap();
        for binding in [DeviceBinding::stereo([42, 43]), DeviceBinding::mono(50)] {
            let output = graph.add_io(false, binding).unwrap();
            graph.connect(&input, &output).unwrap();
        }
        s.editor.load(graph);
        s.sync_graph();
    }

    #[test]
    fn long_channel_names_stay_in_their_cells() {
        for view in [ROOM, (100, (533., 400.)), (150, (800., 600.))] {
            for (scene, change) in [
                ("channels", (|_| {}) as fn(&mut State)),
                ("devices", crowded),
            ] {
                let faults = faults(&show(scene, change, view));
                assert!(faults.is_empty(), "{scene} {view:?}\n{}", faults.join("\n"));
            }
        }
    }

    #[test]
    fn choosing_a_channel_moves_none() {
        let refused = |s: &mut State| s.fail("The patch or the device changed.");
        rows_hold("channels", refused, &["channel-"], |_| ());
    }

    /// Up and Down stay in the column, and stop at the edges.
    #[test]
    fn arrows_follow_the_grid_as_it_is_drawn() {
        for view in [ROOM, (100, (533., 400.))] {
            let mut rt = show("devices", crowded, view);
            let plan = rt.state.session.start.as_ref().unwrap().plan.as_ref();
            let places = plan.unwrap().rows()[0].choices.len();
            let mut go = |from: &str, key| {
                let from = from.to_owned();
                rt.update(move |s, tx| s.steady.tab_to(tx, from.clone(), true));
                rt.frame(0.016);
                rt.key(KeyEvent {
                    key,
                    mods: Mods::default(),
                });
                rt.frame(0.016);
                let key = focused(&rt).unwrap();
                let all = rt.elements();
                let e = all.iter().find(|e| e.key.as_deref() == Some(&key));
                (key.clone(), e.unwrap().rect)
            };
            let last = places - 1;
            let place = |ix: usize| format!("channel-0-{ix}");
            // As many as are beside the first one.
            let top = go(&place(1), Key::Left).1[1];
            let wide = (1..last).find(|ix| go(&place(ix - 1), Key::Right).1[1] != top);
            let wide = wide.unwrap();
            assert!(wide > 1, "{view:?}");
            // Both ends of the first two rows, and of the last one.
            let short = last / wide * wide;
            for ix in [0, 1, wide - 1, wide, 2 * wide - 1, short, last] {
                let below = if ix + wide <= last { ix + wide } else { ix };
                let above = ix.checked_sub(wide).unwrap_or(ix);
                // The last row can be short. Then there is nothing right below.
                if ix + wide <= last || ix / wide == last / wide {
                    assert_eq!(go(&place(ix), Key::Down).0, place(below), "{view:?}");
                }
                assert_eq!(go(&place(ix), Key::Up).0, place(above), "{view:?}");
                if ix < last {
                    assert_eq!(go(&place(ix), Key::Right).0, place(ix + 1), "{view:?}");
                }
                if ix > 0 {
                    assert_eq!(go(&place(ix), Key::Left).0, place(ix - 1), "{view:?}");
                }
            }
        }
    }

    #[test]
    fn a_red_name_in_the_readout_can_be_read() {
        // The first output is on the channels of the second.
        let clash = |s: &mut State| {
            crowded(s);
            let plan = s.session.start.as_mut().unwrap().plan.as_mut().unwrap();
            for row in 1..3 {
                let id = plan.rows()[row].id.clone();
                plan.select(&id, 0);
            }
            assert!(plan.problem().is_some());
        };
        let rt = show("devices", clash, ROOM);
        let light = |c: Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
        let names: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| e.text.as_deref().is_some_and(|t| t.ends_with(':')))
            .collect();
        assert!(names.len() > 2);
        for name in names {
            let ink = name.text_color.unwrap();
            // What is drawn is at least this light. The rest shows the ground.
            let ratio = (light(ink) * ink.a + 0.05) / (light(BG) + 0.05);
            assert!(ratio >= 4.5, "{:?}: {ratio}", name.text);
        }
    }

    #[test]
    fn arrows_reach_every_place_and_choose_none() {
        let mut rt = show("channels", |_| {}, ROOM);
        rt.update(|s, tx| s.steady.tab_to(tx, "channel-1-0", true));
        rt.frame(0.016);
        let chosen = |s: &State| {
            let plan = s.session.start.as_ref().unwrap().plan.as_ref().unwrap();
            plan.rows()[1].selected
        };
        let press = |rt: &mut rune::Runtime<State>, key| {
            rt.key(KeyEvent {
                key,
                mods: Mods::default(),
            });
            rt.frame(0.016);
        };
        for next in ["channel-1-1", "channel-1-2"] {
            press(&mut rt, Key::Right);
            assert_eq!(focused(&rt).as_deref(), Some(next));
            assert_eq!(chosen(&rt.state), Some(0));
        }
        press(&mut rt, Key::Enter);
        assert_eq!(chosen(&rt.state), Some(2));
    }

    #[test]
    fn a_double_click_never_chooses_the_channel_that_took_a_place() {
        // As when the driver has one channel less on the next look.
        let fewer = |s: &mut State| {
            let caps = s.picker.caps.as_mut().unwrap();
            caps.input_channel_names.remove(0);
            s.set_device(false);
            assert_eq!(s.dialog, Dialog::MatchChannels);
        };
        no_next_row(("devices", crowded), "channel-0-1", fewer, |s| {
            let plan = s.session.start.as_ref().unwrap().plan.as_ref().unwrap();
            format!("{:?}", plan.rows()[0].selected)
        });
    }

    #[test]
    fn every_state_of_the_channels_is_one_element_with_a_key() {
        let clash = |s: &mut State| {
            crowded(s);
            let plan = s.session.start.as_mut().unwrap().plan.as_mut().unwrap();
            for row in 1..3 {
                let id = plan.rows()[row].id.clone();
                plan.select(&id, 0);
            }
        };
        let rt = show("devices", clash, ROOM);
        let all = rt.elements();
        let keys = all.iter().filter_map(|e| e.key.as_deref());
        assert_eq!(keys.filter(|key| *key == "channels-problem").count(), 1);
        // A device without outputs.
        let none = |s: &mut State| {
            s.picker.caps.as_mut().unwrap().output_channel_names.clear();
            crowded_patch(s);
            s.set_device(false);
            assert_eq!(s.dialog, Dialog::MatchChannels);
        };
        let rt = show("devices", none, ROOM);
        let all = rt.elements();
        let keys = all.iter().filter_map(|e| e.key.as_deref());
        assert_eq!(keys.filter(|key| *key == "channels-blocked").count(), 1);
    }
}
