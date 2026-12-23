use super::*;
use crate::{devices, graph::error_message, storage::Conflict};
mod channels;
mod device;
mod headphones;
mod login;
mod support;

/// What a dialog says or asks. A screen reader reads it with the title.
const MESSAGE: &str = "dialog-message";

pub(super) fn overlay(s: &State, w: f32, h: f32) -> El {
    let (title, width, height) = match s.dialog {
        Dialog::None => return el(),
        Dialog::Devices => ("audio devices", 704., 632.),
        Dialog::MatchChannels => ("match channels", 624., 606.),
        Dialog::Headphones => (
            "extra output",
            580.,
            if s.headphones.running() { 486. } else { 640. },
        ),
        Dialog::Preferences => ("preferences", 624., 664.),
        Dialog::Save => ("save preset", 484., 288.),
        Dialog::Rename => {
            if s.renaming_node {
                ("rename node", 484., 262.)
            } else {
                ("rename preset", 484., 262.)
            }
        }
        Dialog::Delete => ("delete preset?", 456., 256.),
        Dialog::Overwrite if s.files.held_save.is_some() => {
            ("replace the version on disk?", 496., 336.)
        }
        Dialog::Overwrite => ("replace existing preset?", 480., 274.),
        Dialog::PartialSave => ("save without live settings?", 496., 320.),
        Dialog::OpenOffline => ("open the preset offline?", 528., 334.),
        Dialog::Discard => ("discard unsaved changes?", 484., 268.),
        Dialog::Quit => ("quit PatchTray?", 530., 290.),
        Dialog::Help => ("quick guide", 610., 616.),
        Dialog::License => ("license", 604., 648.),
        Dialog::Quarantine => ("blocked plug-ins", 620., 488.),
        Dialog::Shortcuts => ("keyboard shortcuts", 664., 690.),
        Dialog::Pages => ("parameter pages", 646., 742.),
        Dialog::Updates => ("updates", 600., 520.),
        Dialog::About => ("about & diagnostics", 624., 640.),
        Dialog::Notices => ("third-party notices", 760., 684.),
        Dialog::Learn => ("MIDI controls", 614., 622.),
        Dialog::Start => ("start monitoring?", 502., 338.),
    };
    let (width, height) = ((w - 34.).min(width), (h - 34.).min(height));
    let compact = width < 570.;
    let body = match s.dialog {
        Dialog::Devices => device::panel(s, compact),
        Dialog::MatchChannels => channels::panel(s),
        Dialog::Headphones => headphones::panel(s),
        Dialog::Preferences => preferences(s),
        Dialog::License => account::panel(s),
        Dialog::Quarantine => quarantine(s),
        Dialog::Shortcuts => shortcuts::panel(s),
        Dialog::Pages => pages::panel(s),
        Dialog::Updates => updates::panel(s),
        Dialog::About => support::about(s),
        Dialog::Notices => support::notices(s),
        Dialog::Help => help(),
        Dialog::Learn => midi::learn(s),
        _ => simple(s),
    };
    // Every dialog marks where focus starts with `autofocus`, and the first
    // mark that can take focus wins. Without one, it would start on Close.
    let mut area = scroll("dialog-scroll").padding(20.);
    // These are for reading: start on the text, where the arrow keys scroll it.
    let reading = match s.dialog {
        Dialog::Help => Some("Quick guide"),
        Dialog::About => Some("Version and diagnostics"),
        Dialog::Quarantine => Some("Blocked plug-ins"),
        _ => None,
    };
    if let Some(name) = reading {
        area = area.label(name).focusable(true).autofocus();
    }
    let asks = matches!(
        s.dialog,
        Dialog::Start
            | Dialog::Delete
            | Dialog::Overwrite
            | Dialog::PartialSave
            | Dialog::OpenOffline
            | Dialog::Discard
            | Dialog::Quit
    );
    let mut pane = col()
        .key(format!("dialog-{:?}", s.dialog))
        .role(if asks { "alertdialog" } else { "dialog" })
        .label(title)
        .described_by(MESSAGE)
        .modal(true, State::cancel_dialog)
        .size(width, height)
        .fill(PANEL)
        .border(1., border_color(EDGE))
        .child(
            row()
                .w_full()
                .h(54.)
                .px(18.)
                .center_y()
                .gap(12.)
                .window_drag()
                .child(heading(title).level(1).font(TextStyle::new(20., 620.)))
                .child(spacer())
                .children((s.dialog == Dialog::Devices).then(|| {
                    button(
                        "rescan",
                        if s.picker.scanning {
                            "scanning…"
                        } else {
                            "rescan"
                        },
                        State::rescan,
                    )
                    .pending(s.picker.scanning || s.picker.probing || s.busy())
                }))
                .child(tool("dismiss", "Close dialog", CLOSE, State::cancel_dialog).fill(PANEL)),
        )
        .child(rule())
        .child(if s.dialog == Dialog::Notices {
            body
        } else {
            area.child(body)
        });
    if s.error && !matches!(s.dialog, Dialog::Devices | Dialog::License | Dialog::Learn) {
        pane = pane.child(
            label(s.message.clone())
                .key("dialog-error")
                .color(DANGER)
                .wrap()
                .max_h(74.)
                .w_full()
                .px(20.)
                .py(8.),
        );
    }
    if s.dialog == Dialog::Devices {
        pane = pane.child(rule()).child(device::actions(s, compact));
    } else if s.dialog == Dialog::MatchChannels {
        pane = pane.child(rule()).child(channels::actions(s));
    } else if s.dialog == Dialog::Headphones {
        pane = pane.child(rule()).child(headphones::actions(s));
    } else if let Some(actions) = simple_actions(s) {
        pane = pane.child(rule()).child(actions);
    }
    el().key("backdrop")
        .absolute(0., 0.)
        .size(w, h)
        .center()
        .fill(Color::BLACK.alpha(0.60))
        .child(pane)
}
fn para(t: impl Into<String>) -> El {
    label(t).color(MUTED).w_full().wrap()
}
fn simple(s: &State) -> El {
    let body = col().w_full().gap(12.);
    if matches!(s.dialog, Dialog::Save | Dialog::Rename) {
        let title = if s.renaming_node {
            "Node name"
        } else {
            "Preset name"
        };
        let name = field("field-name", title, &s.files.name, |s| &mut s.files.name);
        return body
            .child(
                name.w_full()
                    .autofocus()
                    .on_submit(|s: &mut State, _| submit_name(s)),
            )
            .children((s.dialog == Dialog::Save).then(|| {
                para("Enter a name or choose an existing preset to replace it.").key(MESSAGE)
            }));
    }
    let body = body.key(MESSAGE);
    match s.dialog {
        Dialog::Delete=>body.child(para(format!("Delete “{}” from this computer? This cannot be undone.",s.files.target))),
        Dialog::Overwrite=>body.children(overwrite_question(s).into_iter().map(para)),
        Dialog::PartialSave=>body.child(para("You can still save the layout, cables and MIDI mappings with the last known plug-in settings. The most recent plug-in changes will remain unsaved.")),
        Dialog::OpenOffline=>body.child(para(format!("“{}” could not start. You can stop monitoring and open the preset to fix the route or remove unavailable plug-ins.",s.files.failed_load.as_deref().unwrap_or("Preset")))),
        Dialog::Discard|Dialog::Quit=>body.child(para(if s.dialog==Dialog::Quit{
            "Quitting stops audio and discards unsaved changes. You can keep PatchTray running in the tray instead."
        }else if s.discard_outdated(){
            "The patch changed after you chose to discard it, so it is still open. Save it first to keep this version, or discard the new changes as well."
        }else{"You have unsaved changes. Save the patch first to keep this version."})),
        Dialog::Start=>{
            let device=s.session.start.as_ref().map(|req|&req.device);
            body.child(label(device.map(devices::describe).unwrap_or_default()).wrap().w_full())
                .child(para("Your input will play through this output. Use headphones to avoid microphone feedback. Lower the volume on your headphones or speakers first."))
                .child(mono(format!("initial output  /  {:.1} dB",s.initial_levels().1)).color(ORANGE))
        }
        _=>body,
    }
}
/// Why a save needs an answer, and what each answer does.
fn overwrite_question(s: &State) -> Vec<String> {
    let name = &s.files.target;
    let Some(held) = &s.files.held_save else {
        return vec![format!(
            "Replace “{name}” with this patch? The previous saved version will be lost."
        )];
    };
    let mut text = match &held.conflict {
        Conflict::Changed => vec![format!(
            "“{name}” is no longer the version you opened or last saved. Another app or sync service may have changed it."
        )],
        Conflict::Unreadable(reason) => vec![
            format!("PatchTray couldn’t check for changes to “{name}”."),
            error_message(reason),
        ],
    };
    text.push("Replace overwrites the file with your patch. Cancel keeps the file and leaves your unsaved patch open.".into());
    text
}
fn submit_name(s: &mut State) {
    // The field keeps focus while it saves. A second Enter would report an
    // error and forget what should happen after the save.
    if s.files.pending {
        return;
    }
    if s.dialog == Dialog::Rename {
        s.finish_rename();
    } else {
        s.save_as(s.files.name.text.clone(), false);
    }
}
fn simple_actions(s: &State) -> Option<El> {
    // Focus starts on the answer that changes nothing, except in Save and
    // Rename, where the name comes first.
    let pane = row()
        .h(60.)
        .w_full()
        .gap(8.)
        .px(18.)
        .center_y()
        .child(button("cancel", "cancel", State::cancel_dialog).autofocus())
        .child(spacer());
    let starting = s.busy() || s.picker.scanning;
    let action = match s.dialog {
        Dialog::Start => primary("start-monitor", "start at low gain", State::confirm_start)
            .pending(starting)
            .off(!starting && s.session.start.is_none()),
        Dialog::Save | Dialog::Rename => primary(
            "submit-name",
            if s.dialog == Dialog::Save {
                "save"
            } else {
                "rename"
            },
            submit_name,
        )
        .pending(s.files.pending)
        .off(!s.files.pending && s.files.name.text.trim().is_empty()),
        Dialog::Delete => button("delete-preset", "delete", |s| s.rename_or_delete(false))
            .border(1., DANGER)
            .pending(s.files.pending),
        Dialog::Overwrite => {
            primary("overwrite", "replace", State::replace_preset).pending(s.files.pending)
        }
        Dialog::PartialSave => button(
            "save-partial",
            "save last known settings",
            State::save_without_capture,
        )
        .pending(s.files.pending),
        Dialog::OpenOffline => {
            primary("open-stopped", "stop and open offline", State::open_offline)
        }
        Dialog::Discard => row()
            .gap(8.)
            .child(
                button("discard", "discard changes", |s| {
                    let name = s.after_discard.take();
                    s.replace_document(name);
                })
                .border(1., DANGER),
            )
            .child(primary(
                "save-changes",
                "save first",
                State::save_and_continue,
            )),
        Dialog::Quit => row()
            .gap(8.)
            .child(button("keep-tray", "keep in tray", |s| {
                s.dismiss();
                if let Some(sh) = &s.shell {
                    sh.hide_to_tray();
                }
            }))
            .child(
                button("exit", "quit", |s| {
                    if let Some(sh) = &s.shell {
                        sh.exit();
                    }
                })
                .border(1., DANGER),
            )
            .children(
                s.editor
                    .dirty
                    .then(|| primary("save-quit", "save and quit", State::save_and_continue)),
            ),
        _ => return None,
    };
    Some(pane.child(action))
}

fn toggle(key: &str, name: &str, value: bool, action: impl Fn(&mut State) + 'static) -> El {
    row()
        .key(key.to_owned())
        .role("checkbox")
        .checked(value)
        .label(name.to_owned())
        .focusable(true)
        .w_full()
        .min_h(37.)
        .border(1., border_color(PANEL))
        .px(8.)
        .py(5.)
        .gap(10.)
        .center_y()
        .hover_fill(RAISED)
        .on_press(action)
        .child(
            mono(if value { "[x]" } else { "[ ]" })
                .color(if value { ORANGE } else { INK })
                .a11y_hidden(),
        )
        .child(label(name).min_w(0.).grow(1.).wrap().a11y_hidden())
}
fn preferences(s: &State) -> El {
    let prefs = &s.settings.preferences;
    let mut choices = row().w_full().flex_wrap().gap(6.);
    let mut scales = vec![85, 90, 100, 110, 125, 150];
    if !scales.contains(&prefs.ui_scale) {
        scales.push(prefs.ui_scale);
        scales.sort_unstable();
    }
    for scale in scales {
        let current = prefs.ui_scale == scale;
        let choice = chip(
            format!("scale-{scale}"),
            format!("{scale}%"),
            current,
            move |s| {
                s.settings.preferences.ui_scale = scale;
                s.persist();
            },
        )
        .px(9.);
        choices = choices.child(if current { choice.autofocus() } else { choice });
    }
    let mut body = col()
        .w_full()
        .gap(12.)
        .child(label("interface size"))
        .child(choices)
        .child(toggle(
            "contrast",
            "Stronger borders and focus rings",
            s.contrast,
            |s| s.appearance(!s.contrast, s.minimap),
        ))
        .child(toggle(
            "minimap",
            "Show overview on wide canvases",
            s.minimap,
            |s| s.appearance(s.contrast, !s.minimap),
        ))
        .child(toggle(
            "graphics",
            "Use graphics acceleration after restart",
            prefs.hardware_acceleration,
            |s| {
                let prefs = &mut s.settings.preferences;
                prefs.hardware_acceleration = !prefs.hardware_acceleration;
                s.persist();
            },
        ))
        .child(button("preferences-headphones", "extra output", |s| {
            s.open(Dialog::Headphones)
        }))
        .child(rule())
        .child(label("Windows"))
        .children(login::offer(s))
        .child(toggle(
            "tray",
            "Keep audio running in the tray when closing",
            prefs.minimize_to_system_tray,
            |s| {
                let next = !s.settings.preferences.minimize_to_system_tray;
                s.settings.preferences.minimize_to_system_tray = next;
                if let Some(sh) = &s.shell {
                    sh.set_close_to_tray(next);
                }
                s.persist();
            },
        ))
        .child(
            toggle(
                "startup",
                "Start PatchTray with Windows",
                prefs.start_with_windows,
                State::toggle_startup,
            )
            .pending(s.files.changing_startup),
        )
        .child(
            toggle(
                "resume",
                "Start audio with my saved preset when PatchTray opens",
                prefs.native.resume_audio,
                |s| {
                    let enabled = !s.settings.preferences.native.resume_audio;
                    s.settings.preferences.native.resume_audio = enabled;
                    s.persist();
                },
            )
            .pending(!prefs.native.resume_audio && !s.can_resume()),
        )
        .children(s.resume_hint().map(para))
        .child(toggle(
            "follow-device-rate",
            "Match the device sample rate on startup",
            prefs.match_device_sample_rate_on_startup,
            |s| {
                let p = &mut s.settings.preferences;
                p.match_device_sample_rate_on_startup = !p.match_device_sample_rate_on_startup;
                s.persist();
            },
        ))
        .child(rule())
        .child(
            row()
                .w_full()
                .center_y()
                .gap(6.)
                .child(label("VST3 folders"))
                .child(spacer())
                .child(
                    button("folder", "+ folder", State::add_folder)
                        .label("Add a VST3 folder")
                        .pending(s.files.choosing_folder),
                )
                .child(button("block-list", "blocked", |s| {
                    s.refresh_blocked();
                    s.open(Dialog::Quarantine);
                })),
        );
    if s.settings.plugin_directories.is_empty() {
        body = body.child(para("Searching standard VST3 locations."));
    }
    for (i, dir) in s.settings.plugin_directories.iter().enumerate() {
        let key = dir.clone();
        body = body.child(
            row()
                .w_full()
                .gap(10.)
                .center_y()
                .child(mono(dir.clone()).selectable(true).wrap().grow(1.).min_w(0.))
                .child(
                    tool(
                        &format!("forget-{i}"),
                        &format!("Remove {dir} from scan"),
                        CLOSE,
                        |_| {},
                    )
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        s.settings.plugin_directories.retain(|p| p != &key);
                        s.persist();
                        s.scan();
                        // The next folder takes this row and its key. Leave it,
                        // or a second press would remove that folder as well.
                        tx.focus("folder", tx.by_keys());
                    }),
                ),
        );
    }
    body.child(rule())
        .child(
            row()
                .w_full()
                .gap(8.)
                .flex_wrap()
                .child(button("prefs-keys", "keyboard shortcuts", |s| {
                    s.open(Dialog::Shortcuts)
                }))
                .child(button("prefs-license", "license", |s| {
                    s.open(Dialog::License)
                }))
                .child(button("prefs-guide", "quick guide", |s| {
                    s.open(Dialog::Help)
                }))
                .child(button("prefs-about", "about & diagnostics", |s| {
                    s.open(Dialog::About)
                })),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(mono(concat!("PatchTray  ", env!("CARGO_PKG_VERSION"))))
                .child(spacer())
                .child(button("prefs-updates", "updates", |s| {
                    s.open(Dialog::Updates)
                }))
                .child(button("quit", "quit", |s| s.close_window(true))),
        )
}
fn quarantine(s: &State) -> El {
    let mut body = col().w_full().gap(12.).child(
        para("Blocked plug-ins stay on disk. Remove them from your patch to start audio, or unblock files you trust.")
            .key(MESSAGE),
    );
    if s.files.quarantine.is_empty() {
        body = body.child(mono("no blocked plug-ins"));
    }
    for (i, p) in s.files.quarantine.iter().enumerate() {
        let path = p.path.clone();
        body = body
            .child(rule())
            .child(label(p.path.clone()).selectable(true).w_full().wrap())
            .child(mono(p.reason.clone()).w_full().wrap())
            .child(
                button(format!("unblock-{i}"), "unblock", |_| {})
                    .label(format!("Unblock {}", p.path))
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        s.block(path.clone(), false);
                        // The next file takes this row and its key. Leave it, or
                        // a second press would unblock that file as well.
                        tx.focus("dialog-scroll", tx.by_keys());
                    }),
            );
    }
    body
}
fn help() -> El {
    let mut body = col().w_full().gap(12.);
    for (title,message) in [
        ("choose a route","Open devices. Windows Audio lets you use a microphone and a different pair of headphones. Choose ASIO for an interface with its own driver or for VoiceMeeter Insert."),
        ("monitor safely","Keep the volume low. A microphone near speakers can feed back. New hardware routes start at −24 dB or lower. Use the output controls beside the meters to raise the level gradually."),
        ("use a microphone in another app","If a virtual cable is already installed, choose its playback device as the output here. In the other app, select the matching recording device as the microphone. For VB-CABLE these are CABLE Input and CABLE Output respectively."),
        ("hear your own mix","Start a Windows Audio route. Select extra output and choose your headphones. Volume and mute here only affect the copy. Start it again after stopping or changing your main devices."),
        ("send ASIO audio to a call","Keep your ASIO interface as the main route. Open extra output, select a separate Windows playback device such as CABLE Input and start the copy. Raise its level gradually. Use the cable’s recording end in your call. VoiceMeeter Insert routes use VoiceMeeter’s own monitor controls."),
        ("try an effect","Select PatchTray Voice in the library. Low cut reduces rumble. Gate quiets gaps in speech. Compress evens out loud syllables. Use Mix to blend, or bypass to compare."),
        ("edit the route","Choose a plug-in to insert it in the path. Select a node to insert after it, or a cable to change only that branch. You can also drag a plug-in to a cable arrow or place it on empty canvas."),
        ("patch by hand","Drag from a right socket to the next node. Or open routing, start a cable and select its destination. Select the cable arrow to edit its channels or disconnect it."),
        ("use the keyboard","F6 switches panes. Shift+F6 goes back. Tab moves between controls. Use arrows to browse a list, move a focused node or adjust a slider. Enter or Space selects. Shift+F10 opens an item’s menu. Escape cancels a cable or closes a dialog. Ctrl+S saves a preset."),
        ("recover a device","Stop cancels automatic recovery. Rescan in devices after reconnecting a headset. The saved route never switches to a different device with the same name."),
    ]{body=body.child(label(title)).child(para(message));}
    body.child(rule())
        .child(button("guide-keys", "keyboard shortcuts", |s| {
            s.open(Dialog::Shortcuts)
        }))
}
