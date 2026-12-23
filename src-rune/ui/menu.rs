//! Secondary press and Shift+F10 use the same commands as the toolbar.
//! Rune presents these as native menus on Windows.
use super::*;
use crate::graph::{Connection, Node};
use crate::shortcuts::Command;
use rune::{PointerPress, PopupItem, PopupMenu};

pub(super) fn background(el: El, s: &State) -> El {
    let paste = s.clipboard.is_some();
    el.on_secondary_press(move |_: &mut State, at, tx| {
        let menu = PopupMenu::new()
            .item(PopupItem::new("insert", "Find a plug-in…"))
            .item(PopupItem::new("paste", "Paste plug-ins").enabled(paste))
            .separator()
            .item(PopupItem::new("input", "Add input"))
            .item(PopupItem::new("output", "Add output"))
            .item(PopupItem::new("midi", "MIDI inputs…"))
            .separator()
            .item(PopupItem::new("fit", "Fit patch"))
            .item(PopupItem::new("arrange", "Arrange nodes"))
            .item(PopupItem::new("devices", "Audio devices…"));
        tx.popup_menu(menu, at, |s: &mut State, pick, tx| {
            let action = match pick {
                Some("insert") => {
                    s.inspector = false;
                    tx.focus_when_shown("field-plugins", true);
                    Command::FindPlugin
                }
                Some("paste") => Command::Paste,
                Some("input") => Command::Input,
                Some("output") => Command::Output,
                Some("midi") => {
                    s.switch_panel(tx, |s| s.command(Command::Midi));
                    return;
                }
                Some("fit") => Command::Fit,
                Some("arrange") => Command::AutoLayout,
                Some("devices") => Command::Devices,
                _ => return,
            };
            s.command(action);
        });
    })
}

pub(super) fn node(el: El, s: &State, n: &Node) -> El {
    let id = n.id.clone();
    let plugin = n.kind == Kind::Plugin;
    let can_patch = n.kind != Kind::Output;
    let can_remove = !s.editor.graph.is_last_io(&id);
    let (muted, bypassed) = (n.muted, n.bypassed);
    el.on_secondary_press(move |s: &mut State, at: PointerPress, tx| {
        let id = id.clone();
        let mut menu = PopupMenu::new().item(PopupItem::new("inspect", "Inspect"));
        if plugin {
            menu = menu
                .item(if s.controls_in_inspector(&id) {
                    PopupItem::new("editor", "Show controls")
                } else {
                    PopupItem::new("editor", "Plug-in editor…")
                        .enabled(s.running() && !s.busy() && !s.session.changed)
                })
                .item(PopupItem::new("pages", "Parameter pages…"))
                .item(PopupItem::new("learn", "MIDI learn…"))
                .separator()
                .item(PopupItem::new("bypass", "Bypass").checked(bypassed))
                .item(PopupItem::new("mute", "Mute").checked(muted))
                .separator()
                .item(PopupItem::new("copy", "Copy"))
                .item(PopupItem::new("duplicate", "Duplicate"));
        }
        if can_patch {
            menu = menu.item(PopupItem::new("connect", "Start cable"));
        }
        menu = menu
            .item(PopupItem::new("rename", "Rename…"))
            .item(PopupItem::new("remove", "Remove").enabled(can_remove));
        tx.popup_menu(menu, at, move |s: &mut State, pick, tx| {
            let Some(pick) = pick else {
                return;
            };
            if s.editor.graph.node(&id).is_none() {
                return;
            }
            s.editor.clear_selection();
            s.select(&id, false);
            // Ask first, so that a command can still move focus elsewhere.
            s.focus_selected(tx);
            let command = match pick {
                "editor" => Command::Editor,
                "pages" => Command::ConfigureParameters,
                "learn" => {
                    s.learn_control();
                    return;
                }
                "bypass" => Command::Bypass,
                "mute" => Command::Mute,
                "copy" => Command::Copy,
                "duplicate" => Command::Duplicate,
                "connect" => {
                    s.inspector = false;
                    Command::Connect
                }
                "rename" => Command::Rename,
                "remove" => Command::Delete,
                _ => return,
            };
            s.command(command);
        });
    })
}

pub(super) fn cable(el: El, link: &Connection) -> El {
    let (a, b) = (link.source.clone(), link.target.clone());
    let edit = if link.midi {
        "Choose MIDI channels…"
    } else {
        "Edit channel map…"
    };
    el.on_secondary_press(move |_: &mut State, at, tx| {
        let (a, b) = (a.clone(), b.clone());
        let menu = PopupMenu::new()
            .item(PopupItem::new("map", edit))
            .item(PopupItem::new("remove", "Disconnect cable"));
        tx.popup_menu(menu, at, move |s: &mut State, pick, tx| match pick {
            Some("map") => {
                s.select_wire(&a, &b);
                s.focus_selected(tx);
            }
            Some("remove") => s.unpatch(&a, &b),
            _ => {}
        });
    })
}

pub(super) fn library(el: El, p: &crate::library::Plugin, blocked: bool) -> El {
    let path = p.path.clone();
    let name = p.name.clone();
    el.on_secondary_press(move |_: &mut State, at, tx| {
        let (path, name) = (path.clone(), name.clone());
        let menu = PopupMenu::new()
            .item(PopupItem::new("insert", "Insert into route").enabled(!blocked))
            .item(PopupItem::new("add", "Add without cables").enabled(!blocked))
            .separator()
            .item(PopupItem::new("file", "Show file path"))
            .item(PopupItem::new(
                "block",
                if blocked {
                    "Review blocked plug-ins…"
                } else {
                    "Block this plug-in"
                },
            ));
        tx.popup_menu(menu, at, move |s: &mut State, pick, _| match pick {
            Some("insert") => s.insert(&path, &name, true),
            Some("add") => s.insert(&path, &name, false),
            Some("file") => s.files.selected_plugin = Some(path),
            Some("block") if blocked => s.open(Dialog::Quarantine),
            Some("block") => s.block(path, true),
            _ => {}
        });
    })
}
