use super::device::measure;
use super::*;
use crate::app::headphones::Phase;
use crate::devices::virtual_cable::COPY_LOOP;
use crate::ui::chrome::Gain;

const LIST: &str = "monitor-devices";

/// Whether the devices cannot be chosen now.
fn locked(s: &State) -> bool {
    let h = &s.headphones;
    h.active() || h.pending() || h.stop_unconfirmed
}
fn status(s: &State) -> (&'static str, Color) {
    let h = &s.headphones;
    match h.report.status {
        Phase::Starting => ("starting…", ORANGE),
        Phase::Stopping => ("stopping…", ORANGE),
        Phase::Running if h.muted => ("muted", ORANGE),
        Phase::Running => ("on", GREEN),
        Phase::Stopped => ("off", MUTED),
        Phase::Error => ("error", DANGER),
        Phase::Disconnected => ("disconnected", DANGER),
    }
}
/// What the copy says about itself, unless something newer went wrong.
fn told(s: &State) -> Option<&str> {
    s.copy_trouble().filter(|_| !s.error)
}
/// Why the last copy ended, above the answers while the devices can be chosen.
/// Choosing another one takes it away, and no row moves then.
pub(super) fn trouble(s: &State, width: f32, height: f32) -> Option<El> {
    let size = (width, height);
    if let Some(reason) = s.refusal().filter(|_| !locked(s)) {
        return Some(super::device::refused(&reason, size, None));
    }
    let message = told(s).filter(|_| !locked(s))?;
    let word = (status(s).0, DANGER);
    let trouble = super::trouble("phones-error", word, (message, None), size, None);
    Some(trouble)
}
/// Brings the chosen device `to` into view when the dialog comes up. The dialog
/// scrolls to the list as well if that is `far` from its top.
fn once(key: &str, to: String, far: bool) -> El {
    el().key(key.to_owned())
        .absolute(0., 0.)
        .size(0., 0.)
        .a11y_hidden()
        .on_mount(move |_: &mut State, tx: &mut Tx| {
            if far {
                tx.scroll_into_view(LIST);
            }
            tx.scroll_into_view(to.clone());
        })
}

/// Where focus goes when the copy ends under it, by itself or with the main audio.
/// A key meant for the level can still come, so it does nothing there: the chosen
/// device is chosen already. One that has gone can be looked for again. While the
/// copy still stops, or nobody knows whether it has, focus stays on the way to stop
/// it, where it is by then: see `level`.
fn ended(s: &mut State, tx: &mut Tx) {
    let h = &s.headphones;
    if h.running() || locked(s) || s.dialog != Dialog::Headphones {
        return;
    }
    let devices = s.headphone_choices();
    let mut ids = devices.iter().map(|d| d.output_endpoint_id.as_ref());
    let to = match ids.position(|id| id == Some(&h.selected)) {
        Some(i) if h.report.status != Phase::Disconnected => format!("phones-{i}"),
        _ => REFRESH.to_owned(),
    };
    // Nothing goes away under a pointer.
    if tx.focus_visible() {
        focus_in_view(tx, to.clone(), &[], true);
        // A message can come with the end and take some of the page.
        super::follow::shows(tx, "dialog-scroll", to);
    } else {
        tx.focus(to, false);
    }
}
const REFRESH: &str = "refresh-phones";
const STOP: &str = "phones-stop";

pub(super) fn panel(s: &State, room: f32, width: f32) -> El {
    let h = &s.headphones;
    let report = &h.report;
    let locked = locked(s);
    // What ended the last copy is said once, above the answers: see `trouble`.
    let ended = !locked && told(s).is_some();
    let (status, color) = if ended { ("off", MUTED) } else { status(s) };
    let light = if color == MUTED { LED_OFF } else { color };
    let mut pane = col().w_full().gap(14.);
    let head = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(lead("Processed mix").grow(1.))
        .child(led(7., light))
        .child(
            flag(status, color)
                .label(format!("Extra output {status}"))
                .role("status"),
        );
    if h.stop_unconfirmed {
        // Nothing can be sent now, so this is what the dialog has to say, and the
        // only way on is beside it. It comes first, or it would be out of sight
        // in a low window, and it is nowhere near the answers.
        let roomy = width >= ROOMY;
        let (word, short) = if roomy {
            ("status unknown", "stop main audio")
        } else {
            ("unknown", "stop main")
        };
        let stop = primary("phones-stop-main", short, State::stop)
            .label("Stop main audio")
            .focus_return(STOP);
        let words = label("Stop main audio before starting another copy.");
        let unknown = instead(
            s,
            "phones-unknown",
            framed(DANGER)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .child(lamp(word, DANGER))
                        .child(spacer())
                        .child(stop),
                )
                .child(words.w_full().wrap()),
        );
        return pane.child(unknown).child(head);
    }
    pane = pane.child(head);
    if h.running() {
        pane = pane.child(
            row()
                .w_full()
                .flex_wrap()
                .gap(24.)
                .child(measure("Sample rate", format!("{} hz", report.sample_rate)))
                .child(measure(
                    "Buffer size",
                    format!("{} samples", report.buffer_size),
                ))
                .child(measure(
                    "Added latency",
                    format!("+{:.1} ms", report.latency_ms),
                ))
                .child(measure("Gaps", report.xruns.to_string())),
        );
    }
    // While the devices can be chosen, it is above the answers: see `trouble`.
    if locked {
        pane = pane.children(told(s).map(|message| {
            let message = as_sentence(message).wrap_anywhere().w_full();
            if color == DANGER {
                state(status, DANGER).key("phones-error").child(message)
            } else {
                message.color(color)
            }
        }));
    }
    let sources: Vec<_> = s.headphone_sources().collect();
    let none = sources
        .is_empty()
        .then(|| flag("no connected output", MUTED));
    let alone = sources.len() == 1;
    let mut only = None;
    let mut src = Vec::new();
    for (ix, n) in sources.into_iter().enumerate() {
        let title = if n.name.is_empty() { "output" } else { &n.name };
        let ch = n
            .binding
            .as_ref()
            .map(|b| {
                b.channels
                    .iter()
                    .map(|c| c.saturating_add(1).to_string())
                    .collect::<Vec<_>>()
                    .join(" + ")
            })
            .unwrap_or_default();
        let id = n.id.clone();
        let chosen = h.source == n.id;
        if locked && !chosen {
            continue;
        }
        let name = format!("{title}  ·  {ch}");
        // Drawn with a sign between them, and read without it.
        let said = format!("{}, {ch}", sentence(title));
        if alone && chosen {
            // Nothing else can be copied, so there is nothing to press.
            let words = label(name).a11y_value(said).key(format!("copy-{ix}"));
            let words = words.grow(1.).min_w(0.).wrap_anywhere();
            only = Some(row().w_full().min_h(28.).center_y().child(words));
            continue;
        }
        src.push(
            segment(format!("copy-{ix}"), name.clone(), chosen, move |s| {
                s.headphones.source = id.clone()
            })
            .label(said)
            // A long one is cut in the middle.
            .help(name)
            .description("")
            .role("button")
            .disabled(locked)
            .max_w(305.),
        );
    }
    let devices = s.headphone_choices();
    pane = pane.child(
        col()
            .key("copy-from")
            .w_full()
            .gap(6.)
            .child(legend("Copy from"))
            .children(none)
            .children(only)
            .children((!src.is_empty()).then(|| segments(src))),
    );
    // With a name, because what is above it goes when the copy ends.
    let mut target = col().key("copy-to").w_full().gap(6.).child(
        legend("Windows playback device").child(
            button(
                REFRESH,
                if s.picker.scanning {
                    "scanning…"
                } else {
                    "refresh"
                },
                State::rescan,
            )
            .pending(s.picker.probing || s.picker.scanning || s.busy())
            .focus_return(STOP),
        ),
    );
    // Beside what it is about, so that it is in sight with the devices.
    if !locked
        && s.session
            .device
            .as_ref()
            .is_some_and(|d| d.backend == crate::audio_config::DeviceBackend::Asio)
    {
        target = target.child(hint(
            "A copy to the ASIO interface itself can interrupt the main route.",
        ));
    }
    // What has gone wrong is read first, from the top of the page, so focus starts
    // on the way out then. Later on nothing moves by itself.
    let calm = !s.error && told(s).is_none();
    let low = room < 400.;
    let far = low && calm && !s.steady.shows(s.dialog);
    let searchable = devices.len() > 5 && !locked;
    let query = if searchable {
        let search = field(
            "field-monitor",
            "Find headphones or a cable",
            &s.output_search,
            |s| &mut s.output_search,
        );
        let query = s.output_search.text.trim().to_lowercase();
        // In a low window there is no room for it beside the devices.
        target = target.child(if calm && !low && query.is_empty() {
            search.w_full().autofocus()
        } else {
            search.w_full()
        });
        query
    } else {
        String::new()
    };
    let mut found = 0;
    // Focus starts on the selected device, and Tab stops there. While the copy
    // runs this list is locked, and focus starts on the level instead.
    let first = devices
        .iter()
        .position(|d| d.output_endpoint_id.as_ref() == Some(&h.selected))
        .unwrap_or_default();
    let mut list = col()
        .key(LIST)
        .role("radiogroup")
        .label("Extra Windows playback device")
        .focus_group()
        .focus_group_active(format!("phones-{first}"))
        .no_focus_follows()
        .w_full()
        // Five rows fit. A longer list ends inside a row, to show it goes on. In
        // a low window all it shows of itself is in sight: in the least one, a
        // row and a part of the next.
        .max_h(
            (room - 34.)
                .max(60.)
                .min(if searchable { 144. } else { 206. }),
        )
        .gap(4.)
        .scroll(ScrollSpec::default())
        .scroll_margin(super::device::PEEK);
    if devices.is_empty() {
        list = list.child(state("no second playback device", MUTED).key("phones-empty"));
    }
    let mut selected = None;
    for (i, d) in devices.iter().enumerate() {
        let Some(id) = d.output_endpoint_id.clone() else {
            continue;
        };
        let current = id == h.selected;
        let name = devices::endpoint_label(d, &devices, false);
        if current {
            selected = Some(name.clone());
        }
        if locked && !current {
            continue;
        }
        let note = s.copy_note(d);
        let blocked = note.as_ref().is_some_and(|note| note.blocked);
        // By what the row reads, and somebody can have renamed the device.
        let marks = note
            .as_ref()
            .map(|note| format!("{} {}", note.flag, note.words));
        let read = format!("{name} {}", marks.unwrap_or_default());
        if !query.is_empty() && !read.to_lowercase().contains(&query) {
            // A filter is not consent to change a remembered destination.
            // Its name remains visible below the filtered list.
            continue;
        }
        found += 1;
        let key = format!("phones-{i}");
        let looks = (false, current);
        let place = super::device::Flags::Beside(width - 2. * EDGE_SPACE);
        let stands = steady::For::the(&id);
        let choice = super::device::choice(LIST, key, &name, looks, place, note, move |s| {
            if blocked {
                return s.refuse(false, &id);
            }
            s.forget_refusal();
            // Why the copy ended stays until something else is chosen.
            if s.headphones.selected != id {
                s.headphones.selected = id.clone();
                s.clear_notice();
                s.headphones.report = Default::default();
            }
        })
        .data(stands)
        .focus_return(REFRESH)
        .disabled(locked)
        .aria_disabled(locked || blocked || s.picker.scanning);
        list = list.child(if calm && (low || !searchable) && i == first {
            choice.autofocus()
        } else {
            choice
        });
    }
    if !query.is_empty() {
        let count = tiny(if found == 0 {
            "No matching playback device".into()
        } else {
            format!("{found} found")
        })
        .role("status");
        target = target.child(if found == 0 {
            instead(s, "no-phones", count)
        } else {
            count
        });
    }
    if devices.is_empty() || found > 0 {
        target = target.child(thumb_beside(list));
    }
    // Below the list, so that its rows stay in place when one is chosen.
    if !h.selected.is_empty() && !locked {
        let last = &s.settings.preferences.native;
        let line = |state: &str, ink, name: &str| {
            row()
                .w_full()
                .min_h(28.)
                .gap(10.)
                .center_y()
                .child(flag(state, ink).shrink_by(0.))
                .child(label(name).grow(1.).min_w(0.).wrap_anywhere())
        };
        if let Some(name) = selected {
            target = target.child(line("Selected", ORANGE, &name));
        } else if h.selected == last.headphone_endpoint && !last.headphone_name.is_empty() {
            target = target.child(line("Unavailable", DANGER, &last.headphone_name));
        }
    }
    pane = pane.child(target);
    if !locked {
        pane = pane.child(
            card().child(
                toggle(
                    "safe-headphones",
                    "Extra buffering (fewer gaps, higher latency)",
                    "Gives the copy more room before a late moment becomes a gap.",
                    h.safe,
                    |_| {},
                )
                .on_press(steady("safe-headphones", |s, _| {
                    s.headphones.safe = !s.headphones.safe
                })),
            ),
        );
    }
    // These come and go, and what is after them would lose focus with that.
    let listed = devices
        .iter()
        .any(|d| d.output_endpoint_id.as_ref() == Some(&h.selected));
    let lost = !locked && !listed && !h.selected.is_empty();
    let shown = !locked && !devices.is_empty();
    pane.children(shown.then(|| once("phones-shown", format!("phones-{first}"), far)))
        .children((lost && s.steady.shows(s.dialog)).then(device_gone))
}
/// The chosen device is listed no more, and the next one has its place and its key.
/// Focus does not stay there, or Enter would choose a device that nobody meant.
fn device_gone() -> El {
    el().key("phones-gone")
        .absolute(0., 0.)
        .size(0., 0.)
        .a11y_hidden()
        .on_mount(|s: &mut State, tx: &mut Tx| {
            let on = tx.focused_path().unwrap_or_default();
            if on.contains(&format!("/{LIST}/")) {
                focus_in_view(tx, REFRESH, &[], tx.focus_visible());
                // The list is shorter and the page may go to "refresh": what comes
                // under a pointer by that takes no press yet.
                s.steady.page_moves(tx);
            }
        })
}

/// What the dialog is for. It shows that by itself, and tells it to a screen reader.
pub(super) const ABOUT: &str = "Send a copy to headphones or a virtual cable. It follows effects and master gain. The controls here only change the copy. Start it again if the main route stops.";
/// How high `strip` is, with the line above it. In the least window this leaves just
/// enough of the page for a row of three lines above a message.
pub(super) const NOTE: f32 = 42.;
/// What is above the answers wherever the page is scrolled to: the level of a copy
/// that runs, or else a note. It is as high whatever it holds, so that nothing
/// moves when that changes, and a message takes its room from the page.
pub(super) fn strip(s: &State, width: f32) -> El {
    let h = &s.headphones;
    let strip = if h.running() && !h.stop_unconfirmed {
        level(s, width)
    } else {
        note(s)
    };
    strip
        .w_full()
        .h(NOTE - 1.)
        .shrink_by(0.)
        .px(EDGE_SPACE)
        .center_y()
}
/// The level and the mute of the copy. One reaches for them when something has
/// gone wrong, so they are not in the page, where a message could push them out
/// of sight.
fn level(s: &State, width: f32) -> El {
    let h = &s.headphones;
    // In the least window the controls need the whole line.
    let named = width >= 400.;
    let title = tiny("Level").color(MUTED).text_case(TextCase::Lowercase);
    let level = row()
        .shrink_by(0.)
        .center_y()
        .gap(if named { 6. } else { 4. })
        .children(named.then(|| title.shrink_by(0.).mr(6.)))
        .child(
            button("phones-down", "−", |s| Gain::Copy.press(s, -1.))
                .label("Lower extra output by one decibel")
                .pending(h.gain <= -60.),
        )
        .child(Gain::Copy.readout("phones-level", h.gain).autofocus())
        .child(
            button("phones-up", "+", |s| Gain::Copy.press(s, 1.))
                .label("Raise extra output by one decibel")
                .pending(h.gain >= 0.),
        );
    let mute = chip("phones-mute", "mute", h.muted, |s| {
        s.set_headphone_level(0., true)
    });
    row()
        // It goes when the copy ends. Without this the keyboard would be on the
        // way out of the dialog then, with nobody having read why.
        .key("extra-level")
        .focus_return(STOP)
        .on_focus_within_change(|s: &mut State, here, tx| {
            if !here {
                ended(s, tx);
            }
        })
        .child(level)
        .child(spacer())
        .child(mute.label("Mute extra output"))
}
/// What a copy does when it starts, or the state that stands against one: its button
/// tells a screen reader what helps. Starting a copy asks nothing further, so this is
/// all the warning there is, and that of a loop is a sentence.
fn note(s: &State) -> El {
    let h = &s.headphones;
    let idle = !h.active() && !s.running() && !h.pending();
    let warns = |words: &str, ink| label(words).font(CAPTION).color(ink);
    let words = if h.active() && !h.stop_unconfirmed {
        let (state, ink) = status(s);
        flag(state, ink)
    } else if let Some(missing) = s.headphone_missing() {
        if missing.helps == COPY_LOOP {
            warns(COPY_LOOP, ORANGE)
        } else {
            flag(missing.state, MUTED)
        }
    } else if s.copy_feeds_back() {
        // It is a warning and no refusal: the names are all there is to go by.
        warns(
            "Your main input records what this device plays. The copy would feed back.",
            ORANGE,
        )
    } else {
        warns(
            "Avoid speakers near a microphone. Starts at −24 db or quieter.",
            INK,
        )
        .a11y_value("Avoid speakers near a microphone. Starts at −24 dB or quieter.")
    };
    let words = words.key("phones-note").grow(1.).min_w(0.).wrap();
    row().gap(12.).child(words).children(idle.then(|| {
        button("main-device", "devices", |s| s.open(Dialog::Devices))
            .shrink_by(0.)
            .focus_return(STOP)
    }))
}

/// Each answer has a key and a place of its own, whether it can be used or not.
/// The engine can end or refuse a copy at any time, and a press that was to stop
/// it must never start it again. The way to stop all audio is in the page.
pub(super) fn actions(s: &State, width: f32) -> El {
    let h = &s.headphones;
    let look = |main| if main { main_one } else { plain };
    let stopping = h.pending() && !h.active();
    let stop = if stopping { "stopping…" } else { "stop copy" };
    let can_start = !h.active() && !h.pending() && !s.picker.scanning;
    let missing = s.headphone_missing();
    let can_start = can_start && missing.is_none();
    // What the note above says in a few words, unless it has all of it.
    let helps = missing.map_or("", |missing| missing.helps);
    let helps = if h.active() || helps == COPY_LOOP {
        ""
    } else {
        helps
    };
    // The copy goes on without this dialog, so its way out is alone at the left.
    let mut done =
        reply(width, plain, "phones-close", "done", "done").on_press(State::cancel_dialog);
    if h.active() {
        done = done.description("The copy goes on when you close this dialog.");
    }
    // They keep focus when they have done what they can.
    foot_with(width, Some(done.autofocus()))
        .child(held(
            reply(width, look(h.active()), STOP, stop, "stop").on_press(State::stop_headphones),
            !h.active(),
        ))
        .child(held(
            reply(
                width,
                look(!h.active()),
                "phones-start",
                "start copy",
                "start",
            )
            .description(helps)
            .on_press(State::start_headphones),
            !can_start,
        ))
}

#[cfg(test)]
mod tests {
    use super::super::device::tests::{faults, no_next_row, rows_hold, show, whole, ROOM};
    use super::*;

    /// The error of the last copy, the name of the chosen device and an error
    /// at the foot all change with the choice.
    #[test]
    fn choosing_a_device_moves_none() {
        let failed = |s: &mut State| {
            s.headphones.selected = String::new();
            s.headphones.report.status = Phase::Error;
            s.headphones.report.message = "The device is in use by another app.".into();
        };
        let refused = |s: &mut State| {
            s.headphones.selected = "Gone".into();
            let last = &mut s.settings.preferences.native;
            last.headphone_endpoint = "Gone".into();
            last.headphone_name = "Bluetooth headset (Living room)".into();
            s.fail("The extra output could not start. Choose another device.");
        };
        for change in [failed as fn(&mut State), refused] {
            rows_hold("asio-copy", change, &["phones-"], |_| ());
        }
    }

    #[test]
    fn every_state_is_accessible_and_stays_inside_the_dialog() {
        type Change = fn(&mut State);
        let states: [(&str, &str, Change); 6] = [
            ("off", "headphones", |_| {}),
            ("running", "monitoring", |s| s.headphones.report.xruns = 4),
            ("asio", "asio-copy", |s| {
                s.headphones.selected = "CABLE Input".into()
            }),
            ("disconnected", "headphones", |s| {
                s.headphones.selected = "Gone".into();
                let last = &mut s.settings.preferences.native;
                last.headphone_endpoint = "Gone".into();
                last.headphone_name = "Bluetooth headset (Living room)".into();
                s.headphones.report.status = Phase::Disconnected;
                s.headphones.report.message = "The extra output was disconnected.".into();
            }),
            ("unknown", "headphones", |s| {
                s.headphones.stop_unconfirmed = true
            }),
            ("no device", "headphones", |s| {
                s.picker.catalog.descriptors.clear()
            }),
        ];
        for (name, scene, change) in states {
            for view in [ROOM, (100, (533., 400.)), (150, (800., 600.))] {
                let faults = faults(&show(scene, change, view));
                assert!(faults.is_empty(), "{name} {view:?}\n{}", faults.join("\n"));
            }
        }
    }

    /// The device that is chosen, or the first one, however low the window is.
    #[test]
    fn it_opens_with_a_device_in_sight() {
        let chosen = |s: &mut State| s.headphones.selected = "Optical".into();
        for (scale, size) in [
            (100, (533., 400.)),
            (100, (640., 480.)),
            (100, (860., 560.)),
            (100, (1280., 768.)),
            (150, (533., 400.)),
            (150, (860., 560.)),
        ] {
            for (change, key) in [
                ((|_| {}) as fn(&mut State), "phones-0"),
                (chosen, "phones-6"),
            ] {
                let mut rt = show("asio-copy", change, (scale, size));
                rt.frame(0.6);
                let at = format!("{key} in {size:?} at {scale}%");
                let all = rt.elements();
                let row = all.iter().find(|e| e.key.as_deref() == Some(key)).unwrap();
                assert!(whole(row), "{at}: {:?} of {:?}", row.visible, row.rect);
                // All the list shows of itself, in a window with room for that.
                let list = all.iter().find(|e| e.key.as_deref() == Some(LIST));
                let list = list.unwrap();
                assert!(whole(list), "{at}: {:?} of {:?}", list.visible, list.rect);
            }
        }
    }

    #[test]
    fn a_running_copy_opens_with_its_level_in_sight() {
        for view in [ROOM, (100, (533., 400.)), (150, (533., 400.))] {
            let mut rt = show("monitoring", |_| {}, view);
            rt.frame(0.6);
            let on = rt.elements().into_iter().find(|e| e.focused).unwrap();
            assert_eq!(on.key.as_deref(), Some("phones-level"), "{view:?}");
            assert!(whole(&on), "{view:?}: {:?} of {:?}", on.visible, on.rect);
        }
    }

    /// Whatever else is in the dialog, and nothing has to be scrolled for it.
    #[test]
    fn an_error_that_is_there_from_the_start_is_in_sight() {
        let failed = |s: &mut State| {
            s.headphones.report.status = Phase::Error;
            s.headphones.report.message = "The device is in use by another app.".into();
        };
        let unknown = |s: &mut State| s.headphones.stop_unconfirmed = true;
        for (change, words) in [
            (failed as fn(&mut State), "The device is in use"),
            (unknown, "Stop main audio before starting another copy."),
        ] {
            for view in [
                ROOM,
                (100, (533., 400.)),
                (150, (533., 400.)),
                (150, (860., 560.)),
            ] {
                let mut rt = show("asio-copy", change, view);
                rt.frame(0.6);
                let all = rt.elements();
                let text = all
                    .iter()
                    .find(|e| e.text.as_deref().is_some_and(|text| text.contains(words)));
                let text = text.unwrap();
                assert!(
                    whole(text),
                    "{view:?}: {:?} of {:?}",
                    text.visible,
                    text.rect
                );
                let inner = all.iter().find(|e| e.path.contains("dialog-scroll/"));
                assert_eq!(inner.unwrap().scrolled[1], 0., "{view:?}");
            }
        }
    }

    /// Above the answers is a state in a few words, and the button that waits for it tells
    /// a screen reader what helps. A loop is said in full, and only once.
    #[test]
    fn what_stands_against_a_copy_is_a_state_and_a_loop_is_a_sentence() {
        type Change = fn(&mut State);
        let states: [(&str, Change, &str, &str); 6] = [
            (
                "headphones",
                |_| {},
                "[ no device chosen ]",
                "Choose headphones or a virtual cable for the extra output.",
            ),
            (
                "headphones",
                |s| s.headphones.selected = "Gone".into(),
                "[ chosen device is unavailable ]",
                "The extra output is unavailable. Reconnect it or choose another device.",
            ),
            (
                "headphones",
                |s| s.session.running = false,
                "[ main audio is not running ]",
                "Start a Windows Audio or ASIO route first.",
            ),
            (
                "headphones",
                |s| s.headphones.stop_unconfirmed = true,
                "[ main audio must stop first ]",
                "Extra output status is unknown. Stop main audio before starting another copy.",
            ),
            (
                "virtual-cable-copy-loop",
                |s| {
                    let mut rows = s.headphone_choices().into_iter();
                    let howls = rows.find(|row| s.copy_note(row).is_some_and(|note| note.blocked));
                    s.headphones.selected = howls.unwrap().output_endpoint_id.clone().unwrap();
                },
                COPY_LOOP,
                "",
            ),
            (
                "headphones",
                |s| {
                    s.headphones.selected = "CABLE Input".into();
                    let device = s.session.device.as_mut().unwrap();
                    device.input_endpoint_id = Some("CABLE Output".into());
                    device.output_endpoint_id = Some("Headphones (USB DAC)".into());
                },
                "Your main input records what this device plays. The copy would feed back.",
                "",
            ),
        ];
        for (scene, change, shown, helps) in states {
            for view in [ROOM, (100, (533., 400.)), (150, (533., 400.))] {
                let mut rt = show(scene, change, view);
                rt.frame(0.6);
                let at = format!("{shown} in {view:?}");
                let all = rt.elements();
                let note = all.iter().find(|e| e.key.as_deref() == Some("phones-note"));
                let note = note.unwrap();
                assert_eq!(note.text.as_deref(), Some(shown), "{at}");
                assert!(whole(note) && !note.text_cut, "{at}: {:?}", note.rect);
                let start = crate::ui::heard::hear(&rt, "phones-start");
                assert_eq!(start.description, helps, "{at}");
                let told = crate::ui::heard::heard(&rt);
                let twice = told.iter().filter(|h| h.name == shown).count();
                assert!(twice <= 1, "{at}: heard {twice} times");
                let dialog = crate::ui::heard::hear(&rt, "dialog-Headphones");
                assert_eq!(dialog.description, ABOUT, "{at}");
            }
        }
    }

    #[test]
    fn a_device_that_is_gone_is_named_in_words() {
        let rt = show(
            "headphones",
            |s| {
                s.headphones.selected = "Gone".into();
                let last = &mut s.settings.preferences.native;
                last.headphone_endpoint = "Gone".into();
                last.headphone_name = "Bluetooth headset".into();
            },
            ROOM,
        );
        let all = rt.elements();
        let has = |text: &str| all.iter().any(|e| e.text.as_deref() == Some(text));
        assert!(has("[ unavailable ]") && has("Bluetooth headset"));
    }

    #[test]
    fn a_double_click_never_chooses_the_device_that_took_a_place() {
        let gone = |s: &mut State| {
            let rows = &mut s.picker.catalog.descriptors;
            rows.retain(|row| row.output_endpoint_id.as_deref() != Some("Monitor"));
        };
        no_next_row(("asio-copy", |_| {}), "phones-1", gone, |s| {
            s.headphones.selected.clone()
        });
    }

    #[test]
    fn the_way_out_is_alone_at_the_left() {
        type Change = fn(&mut State);
        let states: [(&str, Change); 4] = [
            ("headphones", |_| {}),
            ("monitoring", |_| {}),
            ("headphones", |s| s.session.running = false),
            ("headphones", |s| s.headphones.stop_unconfirmed = true),
        ];
        let others = ["phones-stop", "phones-start"];
        for (scene, change) in states {
            for view in [ROOM, (100, (533., 400.))] {
                let rt = show(scene, change, view);
                let all = rt.elements();
                let rect = |key: &str| {
                    let found = all.iter().find(|e| e.key.as_deref() == Some(key));
                    found.unwrap_or_else(|| panic!("no {key}")).rect
                };
                let [x, _, w, _] = rect("dialog-Headphones");
                let [left, top, wide, _] = rect("phones-close");
                assert_eq!(left, x + EDGE_SPACE + 1., "{scene} {view:?}");
                let mut from = left + wide + 40.;
                for key in others {
                    let [at, y, wide, _] = rect(key);
                    assert!(at >= from && y == top, "{scene} {view:?} {key}");
                    from = at + wide;
                }
                assert_eq!(from, x + w - EDGE_SPACE - 1., "{scene} {view:?}");
            }
        }
    }

    /// Whatever the engine does with the copy, no answer takes another's place,
    /// and the strip above them keeps its height.
    #[test]
    fn no_answer_of_the_copy_moves() {
        let steps: [(&str, fn(&mut State)); 6] = [
            ("off", |s| s.headphones.report = Default::default()),
            ("starting", |s| s.headphones.report.status = Phase::Starting),
            ("failed", |s| {
                s.headphones.report.status = Phase::Error;
                s.headphones.report.message = "The device is in use.".into();
            }),
            ("feeds back", |s| {
                s.headphones.report = Default::default();
                s.headphones.selected = "CABLE Input".into();
                let device = s.session.device.as_mut().unwrap();
                device.input_endpoint_id = Some("CABLE Output".into());
            }),
            ("not possible", |s| s.session.running = false),
            ("unknown", |s| s.headphones.stop_unconfirmed = true),
        ];
        for view in [ROOM, (100, (533., 400.)), (150, (533., 400.))] {
            let mut rt = show("monitoring", |_| {}, view);
            let places = |rt: &rune::Runtime<State>| {
                let all = rt.elements();
                [
                    "dialog-scroll",
                    "phones-close",
                    "phones-stop",
                    "phones-start",
                ]
                .map(|key| {
                    let found = all.iter().find(|e| e.key.as_deref() == Some(key));
                    found.unwrap_or_else(|| panic!("no {key}")).rect
                })
            };
            let before = places(&rt);
            for (name, change) in steps {
                rt.update(move |s, _| change(s));
                rt.frame(0.6);
                let now = places(&rt);
                assert_eq!(now[1..], before[1..], "{name} in {view:?}");
                let all = rt.elements();
                let note = all.iter().find(|e| e.key.as_deref() == Some("phones-note"));
                let note = note.unwrap();
                assert!(whole(note), "{name} in {view:?}: {:?}", note.rect);
                // The strip of an error takes its room from the page above it.
                if name != "failed" {
                    assert_eq!(now[0], before[0], "{name} in {view:?}");
                }
            }
        }
    }

    /// Nothing else can be copied then, so there is nothing to press.
    #[test]
    fn the_only_source_is_a_text() {
        let rt = show("headphones", |_| {}, ROOM);
        assert_eq!(rt.state.headphone_sources().count(), 1);
        let all = rt.elements();
        let source = all.iter().find(|e| e.key.as_deref() == Some("copy-0"));
        assert!(!source.unwrap().focusable);
    }

    #[test]
    fn the_chosen_device_has_the_border_of_every_chosen_row() {
        let chosen = |scene, change: fn(&mut State), prefix: &str| {
            let all = show(scene, change, ROOM).elements().into_iter();
            let mut rows = all.filter(|e| {
                e.role == "radio" && e.key.as_deref().is_some_and(|k| k.starts_with(prefix))
            });
            rows.find(|e| e.border_color == Some(ORANGE.alpha(0.5)))
                .and_then(|e| e.key)
        };
        let pick = |s: &mut State| s.headphones.selected = "Speakers (Realtek Audio)".into();
        assert_eq!(
            chosen("headphones", pick, "phones-").as_deref(),
            Some("phones-1")
        );
        assert_eq!(
            chosen("devices", |_| {}, "output-").as_deref(),
            Some("output-0")
        );
        assert_eq!(
            chosen("channels", |_| {}, "channel-").as_deref(),
            Some("channel-0-0")
        );
    }

    /// The name of an output is the user's own, and any length.
    #[test]
    fn a_source_with_a_cut_name_tells_all_of_it_on_hover_and_focus() {
        const LONG: &str = "Monitor send for the broadcast desk in the second studio upstairs";
        let named = |s: &mut State| {
            let mut graph = s.editor.graph.clone();
            let output = s.headphone_sources().next().unwrap().id.clone();
            // With another one there is something to choose.
            let mut other = graph.node(&output).unwrap().clone();
            other.id = "another".into();
            graph.nodes.push(other);
            let mut links = graph.connections.iter();
            let mut link = links.find(|link| link.target == output).unwrap().clone();
            link.target = "another".into();
            graph.connections.push(link);
            graph.node_mut(&output).unwrap().name = LONG.into();
            s.editor.load(graph);
            s.sync_graph();
        };
        for hover in [true, false] {
            let mut rt = show("headphones", named, ROOM);
            rt.frame(0.6);
            let all = rt.elements();
            let source = all.iter().find(|e| e.key.as_deref() == Some("copy-0"));
            let source = source.unwrap();
            let inside = format!("{}/", source.path);
            let cut = all
                .iter()
                .any(|e| e.path.starts_with(&inside) && e.text_cut);
            assert!(cut && source.label.as_ref().unwrap().starts_with(LONG));
            let boxes = |rt: &rune::Runtime<State>| -> Vec<[f32; 4]> {
                let all = rt.instances().iter().map(|it| it.rect);
                all.filter(|r| r[2] > 200. && r[3] > 14.).collect()
            };
            let before = boxes(&rt);
            let [x, y, w, h] = source.rect;
            if hover {
                rt.pointer_move(x + w / 2., y + h / 2.);
            } else {
                rt.update(|s, tx| s.steady.tab_to(tx, "copy-0", true));
            }
            for _ in 0..4 {
                rt.frame(0.5);
            }
            // The tooltip is wide enough for the name, on two lines at most.
            let mut tip = boxes(&rt);
            tip.retain(|r| !before.contains(r) && r[2] * r[3] > LONG.len() as f32 * 7. * 14.);
            assert!(!tip.is_empty(), "hover: {hover}");
        }
    }

    #[test]
    fn every_state_of_the_copy_is_one_element_with_a_key() {
        let states: [(&str, fn(&mut State)); 3] = [
            ("phones-unknown", |s| s.headphones.stop_unconfirmed = true),
            ("phones-empty", |s| s.picker.catalog.descriptors.clear()),
            ("phones-error", |s| {
                s.headphones.report.status = Phase::Error;
                s.headphones.report.message = "The device is in use.".into();
            }),
        ];
        for (key, change) in states {
            let all = show("headphones", change, ROOM).elements().into_iter();
            let found = all.filter(|e| e.key.as_deref() == Some(key)).count();
            assert_eq!(found, 1, "{key}");
        }
    }
}
