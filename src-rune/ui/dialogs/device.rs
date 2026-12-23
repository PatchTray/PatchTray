use super::*;
use crate::audio_config::DeviceBackend;

pub(super) fn choice(
    key: String,
    title: &str,
    selected: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    control(key, title, action)
        .role("radio")
        .no_focus_follows()
        .help(title.to_owned())
        .checked(selected)
        .w_full()
        .px(10.)
        .h(42.)
        .fill(if selected { RAISED } else { SURFACE })
        .border(1., if selected { ORANGE } else { border_color(LINE) })
        .child(
            row()
                .w_full()
                .gap(10.)
                .center_y()
                .a11y_hidden()
                .child(
                    mono(if selected { "[x]" } else { "[ ]" }).color(if selected {
                        ORANGE
                    } else {
                        MUTED
                    }),
                )
                .child(label(title).grow(1.).min_w(0.).truncate()),
        )
}
fn endpoints(s: &State, input: bool) -> El {
    let picker = &s.picker;
    let split = picker.backend.is_split();
    let caption = if !split {
        "ASIO driver"
    } else if input {
        "input"
    } else {
        "output"
    };
    let choices = if !split {
        picker.rows().collect()
    } else if input {
        picker.inputs()
    } else {
        picker.outputs()
    };
    let mut stack = col()
        .key(format!("{caption}-choices"))
        .min_w(0.)
        .grow(1.)
        .gap(6.)
        .child(
            row()
                .w_full()
                .center_y()
                .child(label(caption).font(TextStyle::new(15., 600.)))
                .child(spacer())
                .children((choices.len() > 4).then(|| mono(format!("{} devices", choices.len())))),
        );
    if choices.is_empty() {
        return stack.child(para(if input {
            "No available input."
        } else if picker.input.is_none() {
            "Choose an input to see matching outputs."
        } else {
            "No available output for this input."
        }));
    }
    let mut list = col()
        .key(format!("{caption}-list"))
        .role("radiogroup")
        .label(format!("Choose {caption}"))
        .focus_group()
        .no_focus_follows()
        .gap(6.)
        .w_full()
        .max_h(186.)
        .scroll(ScrollSpec::default());
    let query = if choices.len() > 5 {
        let search = if input {
            field("field-inputs", "Find an input", &s.input_search, |s| {
                &mut s.input_search
            })
        } else {
            field("field-outputs", "Find an output", &s.output_search, |s| {
                &mut s.output_search
            })
        };
        stack = stack.child(search.w_full());
        if input {
            &s.input_search.text
        } else {
            &s.output_search.text
        }
        .trim()
        .to_lowercase()
    } else {
        String::new()
    };
    let mut found = 0;
    let mut pinned = false;
    for (ix, row) in choices.iter().enumerate() {
        let mut name = devices::endpoint_label(row, &choices, input);
        if picker.backend == DeviceBackend::WasapiShared
            && picker.defaults.as_ref().is_some_and(|defaults| {
                if input {
                    row.input_endpoint_id.as_ref() == Some(&defaults.input)
                } else {
                    row.output_endpoint_id.as_ref() == Some(&defaults.output)
                }
            })
        {
            name.push_str("  ·  default");
        }
        let selected = if split && input {
            picker.input == row.input_endpoint_id
        } else {
            picker.selected.as_ref() == Some(&row.catalog_id)
        };
        if !query.is_empty() && !name.to_lowercase().contains(&query) {
            if !selected {
                continue;
            }
            pinned = true;
        } else {
            found += 1;
        }
        let id = row.catalog_id.clone();
        if split && input {
            let Some(key) = row.input_endpoint_id.clone() else {
                continue;
            };
            list = list.child(choice(format!("input-{ix}"), &name, selected, move |s| {
                s.picker.select_input(key.clone());
                if s.picker.selected.is_some() {
                    s.probe();
                }
            }));
        } else {
            list = list.child(choice(format!("output-{ix}"), &name, selected, move |s| {
                s.choose_device(&id)
            }));
        }
    }
    if !query.is_empty() {
        let retained = if pinned { " · selection kept" } else { "" };
        stack = stack.child(mono(format!("{found} found{retained}")).role("status"));
    }
    if found > 0 || pinned {
        stack.child(list)
    } else {
        stack.child(para("No matching device."))
    }
}
/// The selected audio system. It always shows, and pressing it changes nothing,
/// so focus can start there and return when a pressed button goes away.
fn mode_key(backend: DeviceBackend) -> String {
    let at = devices::MODES.iter().position(|mode| *mode == backend);
    format!("mode-{}", at.unwrap_or_default())
}
pub(super) fn panel(s: &State, compact: bool) -> El {
    let picker = &s.picker;
    let mut pane = col().w_full().gap(14.);
    let mut modes = row()
        .w_full()
        .gap(6.)
        .flex_wrap()
        .role("radiogroup")
        .label("Audio system")
        .focus_group()
        .no_focus_follows();
    for backend in devices::MODES {
        let current = picker.backend == backend;
        let mode = chip(
            mode_key(backend),
            devices::title(backend),
            current,
            move |s| {
                if s.picker.backend != backend {
                    s.picker.set_mode(backend);
                    s.clear_device_filters();
                    s.advanced = false;
                }
            },
        )
        .role("radio")
        .no_focus_follows()
        .px(8.);
        modes = modes.child(if current { mode.autofocus() } else { mode });
    }
    if picker.backend == DeviceBackend::WasapiShared
        && !picker.scanning
        && picker.windows_default().is_some()
    {
        modes=modes.child(spacer()).child(button("default-pair","use Windows defaults",State::use_windows_devices)
            .help("Select the default input and output from the last scan. This does not start audio.").pending(s.busy()));
    }
    let description=match picker.backend {
        DeviceBackend::WasapiShared if !s.settings.setup.completed
            && picker.windows_default().is_some_and(|d| picker.selected.as_ref() == Some(&d.catalog_id)) =>
                "Windows defaults selected. Check the devices and use headphones to avoid feedback.",
        DeviceBackend::WasapiShared=>"Choose a microphone and headphones. Windows Audio can use two different devices.",
        DeviceBackend::Asio=>"Choose a driver to check its channels. This can briefly initialize the interface. VoiceMeeter Insert is optional.",
        DeviceBackend::WasapiExclusive=>"Exclusive access can interrupt other apps. Choose a matched input and output on one interface.",
        DeviceBackend::WasapiLowLatency=>"Choose a matching pair on one device. For separate USB devices, use Windows Audio.",
        DeviceBackend::DirectSound=>"Use a matching recording and playback device. Windows Audio supports separate devices.",
    };
    pane = pane
        .child(para(description).key(MESSAGE))
        .child(modes)
        .child(rule());
    if picker.scanning || !s.ready {
        pane = pane.child(label("looking for audio devices…").role("status"));
    } else if picker.rows().next().is_none() {
        let message = if picker.backend == DeviceBackend::WasapiShared {
            "No capture and playback pair is available. Connect an input and headphones, then rescan. You can edit your patch offline."
        } else {
            "No compatible pair in this mode. Select Windows Audio or connect a compatible interface."
        };
        pane = pane.child(para(message));
    } else if picker.backend.is_split() {
        let inputs = endpoints(s, true);
        let outputs = endpoints(s, false);
        if compact {
            pane = pane.child(inputs.w_full()).child(outputs.w_full());
        } else {
            pane = pane.child(row().w_full().gap(16.).child(inputs).child(outputs));
        }
    } else {
        pane = pane.child(endpoints(s, true).w_full());
    }
    if let Some(error) = picker
        .error
        .as_ref()
        .or_else(|| s.error.then_some(&s.message))
    {
        let message = label(error).color(DANGER).w_full().wrap();
        // State::fail announces the same error, including after a failed
        // switch. Only picker-local errors need another live region.
        pane = pane.child(if s.error && error == &s.message {
            message
        } else {
            message.role("status")
        });
    }
    if picker.probing {
        pane = pane.child(mono("checking channel layout…").role("status"));
    }
    if !picker.scanning
        && picker.backend == DeviceBackend::Asio
        && picker.device().is_some()
        && picker.caps.is_none()
    {
        // It stays during the check and keeps focus, also if the check fails.
        // Then the settings that the check brings up take its place.
        pane = pane.child(
            button("check-driver", "check selected driver", |_| {})
                .on_press(|s: &mut State, tx: &mut Tx| {
                    s.probe();
                    tx.focus_when_shown("format", tx.by_keys());
                })
                .pending(picker.probing),
        );
    }
    if let Some(c) = &picker.caps {
        if picker.inputs().len() > 5 || picker.outputs().len() > 5 {
            if let Some(device) = picker.config() {
                pane = pane.child(
                    label(devices::describe(&device))
                        .key("selected-pair")
                        .role("status")
                        .wrap()
                        .w_full(),
                );
            }
        }
        let rate = picker
            .rate
            .or(c.default_sample_rate_hz)
            .map_or("auto".into(), |v| v.to_string());
        let buffer = picker
            .buffer
            .or(c.default_buffer_size_samples)
            .map_or("auto".into(), |v| v.to_string());
        pane = pane.child(rule()).child(
            row()
                .w_full()
                .center_y()
                .gap(12.)
                .child(
                    mono(format!(
                        "{} in / {} out   ·   {rate} Hz   ·   {buffer} samples",
                        c.input_channel_names.len(),
                        c.output_channel_names.len()
                    ))
                    .wrap()
                    .min_w(0.)
                    .grow(1.),
                )
                .child(
                    button(
                        "format",
                        if s.advanced { "less" } else { "advanced" },
                        |s| s.advanced = !s.advanced,
                    )
                    .label("Advanced audio settings")
                    .expanded(s.advanced),
                ),
        );
        if s.advanced {
            pane = pane
                .child(label("sample rate · Hz"))
                .child(values(&c.sample_rates_hz, picker.rate, true))
                .child(label("buffer · samples"))
                .child(values(&c.buffer_sizes_samples, picker.buffer, false));
            if picker.device().is_some_and(|d| {
                crate::audio_config::is_independent(d.backend, d.container_id.as_deref())
            }) {
                pane = pane.child(toggle(
                    "safe-buffer",
                    "Extra buffering for separate devices (higher latency)",
                    picker.safer_buffer,
                    |s| s.picker.safer_buffer = !s.picker.safer_buffer,
                ));
            }
        }
        if c.vm_profile.is_some() {
            pane = pane.child(para(
                "Check Insert patching in VoiceMeeter and use the same sample rate in both apps.",
            ));
            if s.session
                .device
                .as_ref()
                .is_some_and(|d| crate::controls::session_catalog_id(d) == c.catalog_id)
            {
                for warning in &s.insert_warnings {
                    pane = pane.child(label(warning).role("status").color(ORANGE).w_full().wrap());
                }
            }
        }
        pane = pane.child(toggle(
            "reconnect",
            "Reconnect these devices automatically",
            picker.reconnect,
            |s| s.picker.reconnect = !s.picker.reconnect,
        ));
    }
    pane
}
fn values(list: &[u32], current: Option<u32>, rate: bool) -> El {
    let group = if rate { "Sample rate" } else { "Buffer size" };
    let mut line = row()
        .w_full()
        .flex_wrap()
        .gap(6.)
        .role("radiogroup")
        .label(group)
        .focus_group()
        .no_focus_follows();
    for value in std::iter::once(None).chain(list.iter().copied().map(Some)) {
        let name = value.map_or_else(|| "auto".into(), |n| n.to_string());
        line = line.child(
            chip(
                format!("{}-{name}", if rate { "hz" } else { "samples" }),
                name.clone(),
                current == value,
                move |s| {
                    if rate {
                        s.picker.rate = value;
                    } else {
                        s.picker.buffer = value;
                    }
                },
            )
            .role("radio")
            .no_focus_follows()
            .label(format!("{group}, {name}"))
            .px(8.),
        );
    }
    line
}
pub(super) fn actions(s: &State, compact: bool) -> El {
    let held = s.picker.probing || s.picker.scanning || s.busy() || s.files.pending;
    let missing = !held && s.picker.config().is_none();
    let mut footer = row()
        .w_full()
        .h(62.)
        .center_y()
        .px(if compact { 12. } else { 18. })
        .gap(8.);
    if s.settings.audio_device.is_none() {
        footer = footer.child(button("offline", "edit offline", |s| {
            s.settings.setup.completed = true;
            s.settings.setup.skipped = true;
            s.dismiss();
            s.persist();
            s.notice("Editing offline. Choose devices when you’re ready to listen.");
        }));
    } else {
        footer = footer.child(button("cancel-devices", "cancel", State::cancel_dialog));
    }
    footer = footer.child(spacer());
    if s.session.status == Status::Lost {
        return footer
            .child(button("stop-disconnected", "stop audio", |_| {}).on_press(
                |s: &mut State, tx: &mut Tx| {
                    s.stop();
                    tx.focus(mode_key(s.picker.backend), tx.by_keys());
                },
            ))
            .child(
                primary("replace-disconnected", "switch devices", |s| {
                    s.set_device(true)
                })
                .pending(held)
                .off(missing),
            );
    }
    if !s.running() {
        footer = footer.child(
            button("choose", "save route", |s| s.set_device(false))
                .pending(held)
                .off(missing),
        );
    }
    footer.child(
        primary(
            "choose-start",
            if s.running() {
                "apply changes"
            } else {
                "start audio"
            },
            |s| s.set_device(true),
        )
        .pending(held)
        .off(missing),
    )
}
