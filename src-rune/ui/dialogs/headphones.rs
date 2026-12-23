use super::*;
use crate::app::headphones::Phase;
use crate::ui::chrome::Gain;

pub(super) fn panel(s: &State) -> El {
    let h = &s.headphones;
    let report = &h.report;
    let locked = h.active() || h.pending() || h.stop_unconfirmed;
    let (status, color) = match report.status {
        Phase::Starting => ("starting…", ORANGE),
        Phase::Stopping => ("stopping…", ORANGE),
        Phase::Running if h.muted => ("muted", ORANGE),
        Phase::Running => ("on", GREEN),
        Phase::Stopped => ("off", MUTED),
        Phase::Error => ("error", DANGER),
        Phase::Disconnected => ("disconnected", DANGER),
    };
    let mut pane = col().w_full().gap(12.)
        .child(row().w_full().center_y().gap(8.)
            .child(heading("processed mix")).child(spacer())
            .child(mono(status).label(format!("Extra output {status}")).color(color).role("status")))
        .child(para("Send a copy to headphones or a virtual cable. It follows effects and master gain. The controls here only change the copy.").key(MESSAGE));
    if !locked
        && s.session
            .device
            .as_ref()
            .is_some_and(|d| d.backend == crate::audio_config::DeviceBackend::Asio)
    {
        pane = pane.child(para("Use a separate device or virtual cable. Opening the ASIO interface a second time in Windows can interrupt the main route."));
    }
    if h.stop_unconfirmed {
        return pane.child(
            label("Extra output status is unknown. Stop main audio before starting another copy.")
                .w_full()
                .wrap()
                .color(DANGER),
        );
    }
    if h.running() {
        pane = pane.child(
            mono(format!(
                "{} Hz   ·   {} samples   ·   +{:.1} ms   ·   {} gaps",
                report.sample_rate, report.buffer_size, report.latency_ms, report.xruns
            ))
            .w_full()
            .wrap(),
        );
    }
    if h.running() && report.xruns > 0 && !h.safe {
        pane = pane.child(para(
            "If you hear gaps, stop monitoring and try Extra buffering.",
        ));
    }
    if !report.message.is_empty() && !s.error && report.status != Phase::Stopped {
        pane = pane.child(label(&report.message).color(color).wrap().w_full());
    }
    let sources: Vec<_> = s.headphone_sources().collect();
    let mut src = row()
        .w_full()
        .gap(6.)
        .flex_wrap()
        .center_y()
        .child(mono("copy from"));
    if sources.is_empty() {
        src = src.child(label("No connected output."));
    }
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
        let text = format!("{title}  ·  {ch}");
        if locked && h.source != n.id {
            continue;
        }
        src = src.child(
            control(format!("copy-{ix}"), text.clone(), move |s| {
                s.headphones.source = id.clone()
            })
            .checked(h.source == n.id)
            .border(
                1.,
                if h.source == n.id {
                    ORANGE
                } else {
                    border_color(LINE)
                },
            )
            .disabled(locked)
            .max_w(305.)
            .child(
                label(text)
                    .color(if h.source == n.id { ORANGE } else { INK })
                    .truncate()
                    .a11y_hidden(),
            ),
        );
    }
    let devices = s.headphone_choices();
    pane = pane.child(src).child(rule()).child(
        row()
            .center_y()
            .w_full()
            .gap(8.)
            .child(label("Windows playback device"))
            .child(spacer())
            .child(
                button(
                    "refresh-phones",
                    if s.picker.scanning {
                        "scanning…"
                    } else {
                        "refresh"
                    },
                    State::rescan,
                )
                .pending(s.picker.probing || s.picker.scanning || s.busy()),
            ),
    );
    let searchable = devices.len() > 5 && !locked;
    let query = if searchable {
        pane = pane.child(
            field(
                "field-monitor",
                "Find headphones or a cable",
                &s.output_search,
                |s| &mut s.output_search,
            )
            .w_full()
            .autofocus(),
        );
        s.output_search.text.trim().to_lowercase()
    } else {
        String::new()
    };
    let mut found = 0;
    let mut list = col()
        .key("monitor-devices")
        .role("radiogroup")
        .label("Extra Windows playback device")
        .focus_group()
        .no_focus_follows()
        .w_full()
        .max_h(142.)
        .gap(5.)
        .scroll(ScrollSpec::default());
    if devices.is_empty() {
        list = list.child(para(
            "Connect a second Windows playback device, then refresh.",
        ));
    }
    let mut selected = None;
    // Focus starts on the selected device. While the copy runs this list is
    // locked, and focus starts on the level instead.
    let first = devices
        .iter()
        .position(|d| d.output_endpoint_id.as_ref() == Some(&h.selected))
        .unwrap_or_default();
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
        if !query.is_empty() && !name.to_lowercase().contains(&query) {
            // A filter is not consent to change a remembered destination.
            // Its name remains visible above the filtered list.
            continue;
        }
        found += 1;
        let choice = super::device::choice(format!("phones-{i}"), &name, current, move |s| {
            s.headphones.selected = id.clone();
            s.clear_notice();
            s.headphones.report = Default::default();
        })
        .disabled(locked)
        .aria_disabled(locked || s.picker.scanning);
        list = list.child(if !searchable && i == first {
            choice.autofocus()
        } else {
            choice
        });
    }
    if !h.selected.is_empty() && !locked {
        let last = &s.settings.preferences.native;
        if let Some(name) = selected {
            pane = pane.child(
                mono(format!("selected  ·  {name}"))
                    .color(ORANGE)
                    .w_full()
                    .wrap(),
            );
        } else if h.selected == last.headphone_endpoint && !last.headphone_name.is_empty() {
            pane = pane.child(
                mono(format!("unavailable  ·  {}", last.headphone_name))
                    .color(DANGER)
                    .w_full()
                    .wrap(),
            );
        }
    }
    if !query.is_empty() {
        pane = pane.child(
            mono(if found == 0 {
                "No matching playback device".into()
            } else {
                format!("{found} found")
            })
            .role("status"),
        );
    }
    if devices.is_empty() || found > 0 {
        pane = pane.child(list);
    }
    if !locked {
        pane = pane.child(toggle(
            "safe-headphones",
            "Extra buffering (higher latency)",
            h.safe,
            |s| s.headphones.safe = !s.headphones.safe,
        ));
    }
    if h.running() {
        pane = pane.child(
            row()
                .w_full()
                .center_y()
                .gap(6.)
                .flex_wrap()
                .child(mono("level"))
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
                )
                .child(spacer())
                .child(
                    chip("phones-mute", "mute", h.muted, |s| {
                        s.set_headphone_level(0., true)
                    })
                    .label("Mute extra output"),
                ),
        );
    } else if !locked {
        pane = pane.child(para(s.headphone_hint().unwrap_or(
            "Starts at −24 dB or quieter. Avoid speakers near a microphone. Restart this copy manually if the main route stops.",
        )));
    }
    pane
}

pub(super) fn actions(s: &State) -> El {
    let h = &s.headphones;
    let mut actions = row().w_full().px(18.).py(12.).center_y().gap(8.);
    if !h.active() && !s.running() && !h.pending() {
        actions = actions.child(button("main-device", "devices", |s| {
            s.open(Dialog::Devices)
        }));
    }
    actions
        .child(spacer())
        .child(button("phones-close", "done", State::cancel_dialog).autofocus())
        .child(if h.stop_unconfirmed {
            primary("phones-toggle", "stop main audio", State::stop)
        } else if h.active() {
            button("phones-toggle", "stop copy", State::stop_headphones).border(1., ORANGE)
        } else {
            primary(
                "phones-toggle",
                if h.pending() {
                    "stopping…"
                } else {
                    "start copy"
                },
                State::start_headphones,
            )
            .pending(h.pending() || s.picker.scanning)
            .off(!h.pending() && !s.picker.scanning && s.headphone_hint().is_some())
        })
}
