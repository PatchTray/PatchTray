use super::*;
use std::sync::atomic::Ordering;

fn header(title: &str, count: usize) -> El {
    row()
        .w_full()
        .h(46.)
        .px(14.)
        .center_y()
        .gap(8.)
        .child(heading(title))
        .child(
            mono(format!("{count:02}"))
                .role("status")
                .label(format!("{count} {title}")),
        )
        .child(spacer())
        .child(
            tool("hide-side", "Hide sidebar", CLOSE, |_| {})
                .on_press(|s: &mut State, tx: &mut Tx| s.switch_panel(tx, |s| s.sidebar = false)),
        )
}
/// In a small window the inspector takes this panel's place, along with the
/// control that opened it. Focus would move to the first cable, where Delete
/// cuts that cable. Focus what the inspector shows instead.
fn hand_over(s: &State, panel: Panel, tx: &mut Tx) {
    let replaced = s.sidebar && s.inspector && s.panel == panel;
    if replaced && s.dialog == Dialog::None && s.opening.is_none() {
        s.focus_selected(tx);
    }
}
pub(super) fn panel(s: &State, w: f32, h: f32) -> El {
    let shown = s.panel;
    let outer = col()
        .key(format!("sidebar-{:?}", s.panel))
        .role("region")
        .label(match s.panel {
            Panel::Library => "Plug-in library",
            Panel::Presets => "Presets",
            Panel::Routing => "Routing",
            Panel::Midi => "MIDI mappings",
        })
        .size(w, h)
        .clip_soft(0.)
        .fill(SURFACE)
        .on_unmount(move |s: &mut State, tx: &mut Tx| hand_over(s, shown, tx));
    match s.panel {
        Panel::Library => library(s, outer),
        Panel::Presets => presets(s, outer),
        Panel::Routing => routing(s, outer),
        Panel::Midi => outer.child(midi::panel(s)),
    }
}

fn add_folder(s: &State) -> El {
    // Windows returns focus here when its folder picker closes.
    button("add-plugin-folder", "+ add folder", State::add_folder).pending(s.files.choosing_folder)
}

fn note(title: &str, lines: &[&str]) -> El {
    col()
        .w_full()
        .gap(8.)
        .child(label(title).role("heading").level(2))
        .children(
            lines
                .iter()
                .map(|line| label(*line).color(MUTED).w_full().wrap()),
        )
}

/// Uses the space under the included effect while nothing else is installed.
/// It only explains. The row above inserts, and the toolbar starts audio.
fn guide(s: &State) -> El {
    let inserted = s.editor.graph.nodes.iter().any(|n| n.kind == Kind::Plugin);
    let saved = s.files.current.is_some() || !s.files.presets.is_empty();
    let stopped = s.session.status == Status::Stopped && !s.waiting_to_start();
    let step = if !inserted {
        Some(note(
            "try an effect",
            &[
                "Effects are optional. Choose PatchTray Voice above to reduce rumble and even out speech.",
                if stopped {
                    "Start audio when ready. Use bypass to compare."
                } else {
                    "Use bypass to compare."
                },
            ],
        ))
    } else if saved {
        // Anyone with a saved patch has already been through these steps.
        None
    } else if stopped {
        Some(note(
            "start listening",
            &["Start audio when ready, then adjust the effect on its card. Use bypass to compare."],
        ))
    } else {
        Some(note(
            "compare the sound",
            &[
                "Adjust the effect on its card. Bypass plays your input without it.",
                "Save the patch to keep your settings.",
            ],
        ))
    };
    col()
        .key("library-guide")
        .role("group")
        .label("Getting started with effects")
        .w_full()
        .px(6.)
        .py(9.)
        .gap(16.)
        .child(rule())
        .children(step)
        .child(
            note(
                "add your own",
                &["Install a VST3 and rescan. If it’s missing, add its folder."],
            )
            // Tab reaches this directly. Arrow keys stay with the plug-ins.
            .child(add_folder(s).focus_group_item(false)),
        )
}

fn library(s: &State, pane: El) -> El {
    let f = &s.files;
    let q = f.filter.text.trim();
    let found = f.index.get(
        "library",
        q,
        (f.scan_id, f.plugins.len() as u64),
        |filter| {
            f.plugins
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    filter.is_empty()
                        || p.name.to_lowercase().contains(filter)
                        || p.vendor
                            .as_ref()
                            .is_some_and(|v| v.to_lowercase().contains(filter))
                })
                .map(|(i, _)| i as u32)
                .collect()
        },
    );
    const PAGE: usize = 36;
    let page = f.page.min(found.len().saturating_sub(1) / PAGE);
    let mut list = scroll(if found.is_empty() {
        "plugin-help"
    } else {
        "plugin-list"
    })
    .role("group")
    .label("Available plug-ins")
    .focus_group()
    .no_focus_follows()
    .px(10.)
    .py(6.)
    .gap(3.);
    if found.is_empty() {
        let (title, body) = if f.scanning || !s.ready {
            (
                "scanning folders",
                format!("{} plug-ins found so far.", f.found),
            )
        } else if !q.is_empty() {
            (
                "no matches",
                "Try a shorter name or search for a vendor.".into(),
            )
        } else {
            ("no VST3 plug-ins found","You can still route your input directly to your output. Add a folder to use effects.".into())
        };
        list = list.child(
            col()
                .key("plugin-list-empty")
                .w_full()
                .px(6.)
                .py(12.)
                .gap(10.)
                .child(label(title))
                .child(label(body).color(MUTED).w_full().wrap())
                .children((!f.scanning && q.is_empty()).then(|| add_folder(s))),
        );
    }
    for i in found.iter().skip(page * PAGE).take(PAGE).copied() {
        let p = &f.plugins[i as usize];
        let blocked = f
            .quarantine
            .iter()
            .any(|row| row.path.eq_ignore_ascii_case(&p.path));
        let (path, name) = (p.path.clone(), p.name.clone());
        let extra = if blocked {
            "blocked"
        } else {
            p.vendor
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("VST3")
        };
        let expanded = f.selected_plugin.as_deref() == Some(&p.path);
        let folder = p.path.clone();
        let show = row()
            .key(format!("plugin-{i}"))
            .role("button")
            .label(format!(
                "{} {}, {}",
                if blocked {
                    "Review blocked plug-in"
                } else {
                    "Insert"
                },
                name,
                extra
            ))
            .focusable(true)
            .min_w(0.)
            .grow(1.)
            .h(48.)
            .px(6.)
            .gap(9.)
            .center_y()
            .hover_fill(RAISED)
            .on_press(move |s: &mut State| {
                if blocked {
                    s.open(Dialog::Quarantine);
                } else {
                    s.insert(&path, &name, true);
                }
            })
            .child(glyph(
                if blocked {
                    "M4 4 L20 20 M20 4 L4 20"
                } else {
                    PLUS
                },
                16.,
                if blocked { DANGER } else { MUTED },
            ))
            .child(
                col()
                    .grow(1.)
                    .min_w(0.)
                    .gap(2.)
                    .a11y_hidden()
                    .child(label(p.name.clone()).w_full().truncate())
                    .child(mono(extra).w_full().truncate()),
            );
        let show = if blocked {
            show
        } else {
            let scan = f.scan_id;
            show.on_drag_payload(move |s: &State| {
                if s.files.scan_id != scan { return None; }
                let entry = s.files.plugins.get(i as usize)?;
                Some(rune::DragPayload::tagged("patchtray/effect", entry.clone()))
            })
            .drag_threshold(6.)
            .drag_preview_label(p.name.clone())
            .help("Choose to insert. Drag onto a cable arrow to split it, or onto empty space to place an unconnected effect.")
        };
        list = list.child(
            row()
                .key(format!("library-row-{i}"))
                .w_full()
                .center_y()
                .child(menu::library(show, p, blocked))
                .child(
                    tool(
                        &format!("details-{i}"),
                        &format!("Options for {}", p.name),
                        "M5 12 H6 M11 12 H12 M17 12 H18",
                        move |s| {
                            s.files.selected_plugin = (!expanded).then(|| folder.clone());
                        },
                    )
                    .expanded(expanded),
                ),
        );
        if expanded {
            let (file, name, block) = (p.path.clone(), p.name.clone(), p.path.clone());
            list = list.child(
                col()
                    .key(format!("library-details-{i}"))
                    .w_full()
                    .gap(6.)
                    .padding(8.)
                    .fill(PANEL)
                    .child(mono(p.path.clone()).selectable(true).w_full().wrap())
                    .child(
                        row()
                            .w_full()
                            .gap(6.)
                            .children((!blocked).then(|| {
                                button(format!("unwired-{i}"), "add unwired", move |s| {
                                    s.insert(&file, &name, false)
                                })
                            }))
                            .child(button(
                                format!("block-{i}"),
                                if blocked { "unblock" } else { "block" },
                                move |s| s.block(block.clone(), !blocked),
                            )),
                    ),
            );
        }
    }
    if let [only] = f.plugins.as_slice() {
        if q.is_empty()
            && s.blocked(&only.path).is_none()
            && crate::library::voice::is_included(only)
        {
            list = list.child(guide(s));
        }
    }
    let scan = if f.scanning {
        button("stop-scan", "cancel scan", |s| {
            s.files.cancel.store(true, Ordering::Release)
        })
    } else {
        button("scan", "rescan", State::scan)
    };
    let mut pane = pane
        .child(header("plug-ins", found.len()))
        .child(
            row()
                .w_full()
                .px(14.)
                .gap(4.)
                .child(
                    field("field-plugins", "Find a plug-in", &f.filter, |s| {
                        s.files.page = 0;
                        &mut s.files.filter
                    })
                    .grow(1.)
                    .min_w(0.),
                )
                .children((!q.is_empty()).then(|| {
                    tool("clear-filter", "Clear search", CLOSE, |s| {
                        s.files.filter = TextEdit::new("")
                    })
                })),
        )
        .child(list);
    if found.len() > PAGE {
        pane = pane.child(
            row()
                .w_full()
                .px(12.)
                .justify_between()
                .center_y()
                .child(
                    button("prev-fx", "prev", move |s| {
                        s.files.page = page.saturating_sub(1)
                    })
                    .pending(page == 0),
                )
                .child(mono(format!(
                    "{} / {}",
                    page + 1,
                    found.len().div_ceil(PAGE)
                )))
                .child(
                    button("next-fx", "next", move |s| s.files.page = page + 1)
                        .pending((page + 1) * PAGE >= found.len()),
                ),
        );
    }
    pane.child(rule()).child(
        row()
            .w_full()
            .padding(10.)
            .gap(8.)
            .center_y()
            .child(scan)
            .child(button("folders", "folders", |s| {
                s.open(Dialog::Preferences)
            }))
            .child(spacer())
            .child(tool(
                "blocked",
                "Review blocked plug-ins",
                "M8 10 V7 Q8 3 12 3 Q16 3 16 7 V10 M5 10 H19 V21 H5 Z M12 14 V17",
                |s| {
                    s.refresh_blocked();
                    s.open(Dialog::Quarantine);
                },
            )),
    )
}

fn presets(s: &State, pane: El) -> El {
    let f = &s.files;
    let mut list = scroll("presets-list").padding(12.).gap(5.);
    if f.presets.is_empty() {
        list=list.child(label("Save your first patch here. A preset keeps the cables, plug-in settings and MIDI controls together.")
            .color(MUTED).wrap().w_full());
    }
    for (i, name) in f.presets.iter().enumerate() {
        let (a, b, c) = (name.clone(), name.clone(), name.clone());
        let selected = f.current.as_ref() == Some(name);
        list = list.child(
            row()
                .w_full()
                .center_y()
                .gap(4.)
                .child(
                    control(
                        format!("preset-{i}"),
                        format!("Open preset {name}"),
                        move |s| s.request_document(Some(a.clone())),
                    )
                    .fill(if selected { RAISED } else { SURFACE })
                    .border(1., if selected { ORANGE } else { border_color(LINE) })
                    .checked(selected)
                    .h(38.)
                    .min_w(0.)
                    .grow(1.)
                    .child(label(name.clone()).truncate().a11y_hidden()),
                )
                .child(tool(
                    &format!("rename-{i}"),
                    &format!("Rename {name}"),
                    EDIT,
                    move |s| {
                        s.files.name = TextEdit::new(b.clone());
                        s.files.target = b.clone();
                        s.open(Dialog::Rename);
                    },
                ))
                .child(tool(
                    &format!("delete-{i}"),
                    &format!("Delete {name}"),
                    REMOVE,
                    move |s| {
                        s.files.target = c.clone();
                        s.open(Dialog::Delete);
                    },
                )),
        );
    }
    pane.child(header("presets", f.presets.len()))
        .child(
            row()
                .w_full()
                .px(12.)
                .gap(6.)
                .child(button("new", "new patch", |s| s.request_document(None)))
                .child(button("save-as", "save as…", |s| s.open(Dialog::Save))),
        )
        .child(list)
        .child(rule())
        .child(
            col()
                .w_full()
                .gap(9.)
                .padding(12.)
                .children(
                    (!s.license.is_pro).then(|| mono("free · one saved preset").w_full().wrap()),
                )
                .child(
                    primary(
                        "save-patch",
                        if f.pending {
                            "working…"
                        } else {
                            "save patch"
                        },
                        State::save,
                    )
                    .off(s.save_blocked())
                    .w_full(),
                ),
        )
}
/// The next row moves up under the pointer, so the second click of a pair must
/// not disconnect it too. Focus leaves the rows, so a second Enter cannot either.
fn disconnect(s: &mut State, from: &str, to: &str, tx: &mut Tx) {
    // Keys and screen readers press without a point.
    let press = tx
        .press_point()
        .map(|p| (tx.clock(), p.window_x, p.window_y));
    let again = match (s.unpatched, press) {
        (Some((t, x, y)), Some((now, px, py))) => {
            now - t < tx.double_click_interval() && (px - x).abs().max((py - y).abs()) < 20.
        }
        _ => false,
    };
    s.unpatched = press;
    if !again {
        s.unpatch(from, to);
    }
    tx.focus("routing-list", tx.by_keys());
}
fn routing(s: &State, pane: El) -> El {
    let g = &s.editor.graph;
    let mut list = scroll("routing-list")
        .label("Nodes and cables")
        // Only `disconnect` puts focus here. Tab goes straight to the rows.
        .focusable(true)
        .tab_index(-1)
        .px(12.)
        .py(8.)
        .gap(7.);
    if let Some(from) = &s.editor.patching {
        if let Some(node) = g.node(from) {
            list = list
                .child(
                    mono(format!("connect from {}", node.name))
                        .wrap()
                        .w_full()
                        .color(ORANGE),
                )
                .child(button("cancel-wire", "cancel", |s| {
                    s.editor.clear_selection()
                }));
        }
    }
    for (i, n) in g.nodes.iter().enumerate() {
        let (a, b) = (n.id.clone(), n.id.clone());
        let selected = s.editor.selected.contains(&a);
        let target = s.editor.patching.is_some();
        let disabled = s
            .editor
            .patching
            .as_ref()
            .is_some_and(|from| g.candidate(from, &n.id).is_err());
        let entry = control(
            format!("route-{i}"),
            format!(
                "{} {}, {}",
                if target { "Connect to" } else { "Inspect" },
                n.name,
                board::kind(n)
            ),
            move |s| s.select(&a, false),
        )
        .h(48.)
        .grow(1.)
        .min_w(0.)
        .px(10.)
        .fill(PANEL)
        .border(1., if selected { ORANGE } else { border_color(LINE) })
        .off(disabled)
        .checked(selected)
        .child(
            col()
                .w_full()
                .a11y_hidden()
                .gap(3.)
                .child(label(n.name.clone()).w_full().truncate())
                .child(mono(format!("{} · {}", board::kind(n), board::binding(n))).truncate()),
        );
        list = list.child(
            row()
                .key(format!("route-row-{}", n.id))
                .w_full()
                .gap(5.)
                .center_y()
                .child(entry)
                .children((!target && n.kind != Kind::Output).then(|| {
                    tool(
                        &format!("start-{i}"),
                        &format!("Start a cable from {}", n.name),
                        ROUTE,
                        move |s| s.wire(&b),
                    )
                })),
        );
    }
    list = list
        .child(rule())
        .child(mono(format!("cables  /  {}", g.connections.len())).h(22.));
    for link in &g.connections {
        let (a, b) = (link.source.clone(), link.target.clone());
        let (c, d) = (a.clone(), b.clone());
        let key = State::cable_key(&a, &b);
        let name = format!(
            "{} → {}",
            g.node(&a).map_or("?", |n| n.name.as_str()),
            g.node(&b).map_or("?", |n| n.name.as_str())
        );
        list = list.child(
            row()
                .key(format!("row-{key}"))
                .w_full()
                .gap(5.)
                .center_y()
                .child(
                    control(
                        format!("edit-{key}"),
                        format!("Configure {name}"),
                        move |s| s.select_wire(&a, &b),
                    )
                    .px(7.)
                    .grow(1.)
                    .min_w(0.)
                    .child(mono(name.clone()).color(INK).truncate().a11y_hidden()),
                )
                .child(
                    tool(
                        &format!("disconnect-{key}"),
                        &format!("Disconnect {name}"),
                        CLOSE,
                        |_| {},
                    )
                    .on_press(move |s: &mut State, tx: &mut Tx| disconnect(s, &c, &d, tx)),
                ),
        );
    }
    pane.child(header("routing", g.nodes.len()))
        .child(list)
        .child(rule())
        .child(
            row()
                .w_full()
                .padding(10.)
                .gap(5.)
                .child(button("add-input", "+ in", |s| s.add_port(true)))
                .child(button("add-output", "+ out", |s| s.add_port(false)))
                .child(button("add-midi", "+ MIDI", |_| {}).on_press(
                    |s: &mut State, tx: &mut Tx| s.switch_panel(tx, State::mapping_panel),
                )),
        )
}
