//! Secondary press, the Menu key and Shift+F10 use the same commands as the
//! toolbar. `popup` draws these menus and every other one of the window.
use super::*;
use crate::graph::{Connection, Graph, Node};
use crate::library::Plugin;
use crate::shortcuts::{self, Command};
use rune::{memo, PointerEvent, PointerPress, PopupAnchor, PopupItem, PopupMenu};
mod popup;
#[cfg(all(test, feature = "inspection"))]
mod tests;
pub(super) use popup::layer;
pub(crate) use popup::{wire, Open};

/// A menu that says at its head what it is about. A plain `PopupMenu::new()`
/// has no head.
pub(super) fn titled(name: impl Into<String>) -> PopupMenu {
    PopupMenu::new().item(PopupItem::new(popup::HEAD, name).enabled(false))
}
/// Opens a menu. What is chosen in it is done once the menu is gone, and that is after
/// the key or the press that chose it. If another patch has come by then, it was about
/// something else.
pub(super) fn offer(
    tx: &mut Tx,
    menu: PopupMenu,
    at: impl Into<PopupAnchor>,
    pick: impl FnOnce(&mut State, Option<&str>, &mut Tx) + 'static,
) {
    tx.popup_menu(menu, at, move |s: &mut State, chosen, tx| {
        let old = s.menu.as_ref().is_some_and(|open| open.is_old(s));
        pick(s, chosen.filter(|_| !old), tx);
    });
}
/// An item that does what a command does, with the first of its shortcuts.
fn item(s: &State, id: &str, title: &str, command: Command) -> PopupItem {
    let hint = shortcuts::hint(&s.settings, command);
    PopupItem::new(id, title).badge(hint.unwrap_or_default())
}
/// An item that is on or off.
fn switch(item: PopupItem, on: bool) -> PopupItem {
    item.checked(on).symbol(popup::SWITCH)
}
/// The inspector of this card or cable, for the pointer. It is on while that is
/// what the inspector shows.
fn inspector(s: &State, shown: bool) -> PopupItem {
    switch(item(s, "inspect", "Inspector", Command::Inspector), shown)
}
fn blocking(blocked: bool) -> PopupItem {
    if blocked {
        return PopupItem::new("block", "Review blocked plug-ins…");
    }
    PopupItem::new("block", "Block this plug-in…").destructive(true)
}
/// No undo takes a block back, and it changes what can be applied. So it asks.
pub(super) fn ask_to_block(s: &mut State, path: String) {
    s.files.target = path;
    s.open(Dialog::Block);
}
/// What it asks, for the dialog. The engine plays what it has loaded.
pub(super) fn block_question(s: &State) -> String {
    let path = s.files.target.as_str();
    let same = |other: &str| other.eq_ignore_ascii_case(path);
    let card = s.editor.graph.nodes.iter().find(|n| same(&n.path));
    let listed = s.files.plugins.iter().find(|p| same(&p.path));
    let name = listed.map(|p| &p.name).or(card.map(|n| &n.name));
    let name = name.map_or(path, |name| name);
    let after = match (card.is_some(), s.running()) {
        (true, true) => format!("The sound goes on until the next change is applied. After that, this patch cannot be applied while “{name}” is in it."),
        (true, false) => format!("This patch cannot start while “{name}” is in it."),
        _ => format!("“{name}” cannot be added, and no patch that has it can start."),
    };
    format!("{after} You can unblock it in the library.")
}
pub(super) fn block_target(s: &mut State) {
    let path = std::mem::take(&mut s.files.target);
    s.dismiss();
    s.block(path, true);
}

pub(super) fn background(el: El, _: &State) -> El {
    el.on_secondary_press_local(|s: &mut State, at: PointerEvent, tx| {
        // The board begins where this surface does. A key has no place on it.
        let place = (tx.press_clicks() > 0).then_some((at.x, at.y));
        // A scan can change the list while the menu is open.
        let plugins = s.files.plugins.clone();
        let menu = canvas_menu(s);
        offer(tx, menu, at.window(), move |s: &mut State, pick, tx| {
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
                Some("zoom") => Command::ResetZoom,
                Some("minimap") => Command::Minimap,
                Some("arrange") => Command::AutoLayout,
                Some("panic") => Command::Panic,
                Some("devices") => Command::Devices,
                Some("clear") => Command::ClearGraph,
                Some(id) => {
                    let index = id.strip_prefix(PLUGIN).and_then(|i| i.parse().ok());
                    if let Some(plugin) = index.and_then(|i: usize| plugins.get(i)) {
                        s.drop_effect(plugin, place, None);
                    }
                    return;
                }
                None => return,
            };
            s.command(action);
        });
    })
}
const PLUGIN: &str = "plugin-";
fn canvas_menu(s: &State) -> PopupMenu {
    let plugins = s.files.plugins.iter().enumerate().map(|(i, p)| {
        let title = match p.vendor.as_deref().filter(|v| !v.is_empty()) {
            Some(vendor) => format!("{} ({vendor})", p.name),
            None => p.name.clone(),
        };
        PopupItem::new(format!("{PLUGIN}{i}"), title).enabled(s.blocked(&p.path).is_none())
    });
    let plugins = PopupMenu::new().items(plugins);
    let any = !s.files.plugins.is_empty();
    titled("Canvas controls")
        .item(item(s, "insert", "Find a plug-in…", Command::FindPlugin))
        .submenu_enabled("Add plug-in", plugins, any)
        .item(item(s, "paste", "Paste plug-ins", Command::Paste).enabled(s.clipboard.is_some()))
        .separator()
        .item(item(s, "input", "Add input", Command::Input))
        .item(item(s, "output", "Add output", Command::Output))
        .item(item(s, "midi", "MIDI inputs…", Command::Midi))
        .separator()
        .item(item(s, "fit", "Fit patch", Command::Fit))
        .item(item(s, "zoom", "Reset zoom", Command::ResetZoom))
        .item(switch(
            item(s, "minimap", "Minimap", Command::Minimap),
            s.minimap,
        ))
        .item(item(s, "arrange", "Arrange nodes", Command::AutoLayout))
        .separator()
        .item(item(s, "panic", "MIDI all notes off", Command::Panic))
        .item(item(s, "devices", "Audio devices…", Command::Devices))
        .separator()
        .item(item(s, "clear", "Clear patch", Command::ClearGraph).destructive(true))
}

/// Opens the menu of the board, for the window probe.
#[cfg(all(windows, feature = "inspection"))]
pub(crate) fn probe(s: &mut State, tx: &mut Tx) {
    offer(tx, canvas_menu(s), (400., 100.), |_: &mut State, _, _| {});
}

pub(super) fn node(el: El, _: &State, n: &Node) -> El {
    let id = n.id.clone();
    el.on_secondary_press(move |s: &mut State, at: PointerPress, tx| {
        let Some(n) = s.editor.graph.node(&id) else {
            return;
        };
        let (menu, id, path) = (node_menu(s, n), id.clone(), n.path.clone());
        let shown = s.inspects(&id);
        offer(tx, menu, at, move |s: &mut State, pick, tx| {
            let Some(pick) = pick else {
                return;
            };
            if s.editor.graph.node(&id).is_none() {
                return;
            }
            if pick == "inspect" && shown {
                s.set_inspector(false);
                return;
            }
            s.editor.clear_selection();
            s.select(&id, false);
            // Ask first, so that a command can still move focus elsewhere.
            s.focus_selected(tx);
            let command = match pick {
                "inspect" => {
                    s.set_inspector(true);
                    return;
                }
                "editor" => Command::Editor,
                "pages" => Command::ConfigureParameters,
                "learn" => {
                    s.learn_control();
                    return;
                }
                "reload" => {
                    s.plugin_window(&id, true);
                    return;
                }
                "block" => {
                    if s.blocked(&path).is_some() {
                        s.open(Dialog::Quarantine);
                    } else {
                        ask_to_block(s, path);
                    }
                    return;
                }
                "bypass" => Command::Bypass,
                "mute" => Command::Mute,
                "cut" => Command::Cut,
                "copy" => Command::Copy,
                "duplicate" => Command::Duplicate,
                "connect" => {
                    s.inspector = false;
                    Command::Connect
                }
                "rename" => Command::Rename,
                "devices" => Command::Devices,
                "remove" => Command::Delete,
                _ => return,
            };
            s.command(command);
        });
    })
}
fn node_menu(s: &State, n: &Node) -> PopupMenu {
    let mut menu = titled(&n.name).item(inspector(s, s.inspects(&n.id)));
    if n.kind == Kind::Plugin {
        let loaded = s.running() && !s.busy() && !s.session.changed;
        menu = menu
            .item(if s.controls_in_inspector(&n.id) {
                item(s, "editor", "Show controls", Command::Editor)
            } else {
                item(s, "editor", "Plug-in editor…", Command::Editor).enabled(loaded)
            })
            .item(item(
                s,
                "pages",
                "Parameter pages…",
                Command::ConfigureParameters,
            ))
            .item(PopupItem::new("learn", "MIDI learn…"))
            .item(PopupItem::new("reload", "Reload").enabled(loaded))
            .separator()
            .item(switch(
                item(s, "bypass", "Bypass", Command::Bypass),
                n.bypassed,
            ))
            .item(switch(item(s, "mute", "Mute", Command::Mute), n.muted))
            .separator()
            .item(item(s, "cut", "Cut", Command::Cut))
            .item(item(s, "copy", "Copy", Command::Copy))
            .item(item(s, "duplicate", "Duplicate", Command::Duplicate))
            .separator();
    }
    if n.kind != Kind::Output {
        menu = menu.item(item(s, "connect", "Start cable", Command::Connect));
    }
    menu = menu.item(item(s, "rename", "Rename…", Command::Rename));
    if matches!(n.kind, Kind::Input | Kind::Output) {
        menu = menu.item(item(s, "devices", "Audio devices…", Command::Devices));
    }
    if n.kind == Kind::Plugin {
        let blocked = s.blocked(&n.path).is_some();
        menu = menu.separator().item(blocking(blocked));
    }
    let remove = item(s, "remove", "Remove", Command::Delete)
        .destructive(true)
        .enabled(!s.editor.graph.is_last_io(&n.id));
    menu.separator().item(remove)
}

pub(super) fn cable(el: El, link: &Connection) -> El {
    let (a, b) = (link.source.clone(), link.target.clone());
    let edit = if link.midi {
        "Choose MIDI channels…"
    } else {
        "Edit channel map…"
    };
    el.on_secondary_press(move |s: &mut State, at, tx| {
        let (a, b) = (a.clone(), b.clone());
        let on = s.editor.cable.as_ref();
        let shown = s.inspecting() && on.is_some_and(|(from, to)| (from, to) == (&a, &b));
        let menu = titled(between(&s.editor.graph, &a, &b))
            .item(inspector(s, shown))
            .item(PopupItem::new("map", edit))
            .separator()
            .item(item(s, "remove", "Disconnect cable", Command::Delete).destructive(true));
        offer(tx, menu, at, move |s: &mut State, pick, tx| match pick {
            Some("inspect") if shown => s.set_inspector(false),
            Some("inspect" | "map") => {
                s.select_wire(&a, &b);
                s.set_inspector(true);
                s.focus_selected(tx);
            }
            Some("remove") => s.unpatch(&a, &b),
            _ => {}
        });
    })
}
/// What a cable is called: `Gain to Reverb`.
fn between(graph: &Graph, a: &str, b: &str) -> String {
    match (graph.node(a), graph.node(b)) {
        (Some(a), Some(b)) => format!("{} to {}", a.name, b.name),
        _ => "Connection".into(),
    }
}

pub(super) fn library(el: El, p: &Plugin, blocked: bool) -> El {
    let path = p.path.clone();
    let name = p.name.clone();
    el.on_secondary_press(move |_: &mut State, at, tx| {
        let (path, name) = (path.clone(), name.clone());
        let menu = titled(&name)
            .item(PopupItem::new("insert", "Insert into route").enabled(!blocked))
            .item(PopupItem::new("add", "Add without cables").enabled(!blocked))
            .separator()
            .item(PopupItem::new("file", "Show file path"))
            .separator()
            .item(blocking(blocked));
        offer(tx, menu, at, move |s: &mut State, pick, _| match pick {
            Some("insert") => s.insert(&path, &name, true),
            Some("add") => s.insert(&path, &name, false),
            Some("file") => s.files.selected_plugin = Some(path),
            Some("block") if blocked => s.open(Dialog::Quarantine),
            Some("block") => ask_to_block(s, path),
            _ => {}
        });
    })
}
