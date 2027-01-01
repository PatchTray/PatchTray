//! What Windows tells a screen reader about the interface, read from Rune's headless tree.
//!
//! Rune's own `accessibility_json` and `ElementInfo::label` list what an element was given. That is
//! not what Narrator or NVDA gets: the name of a plain text is its text, and a `.label` on it is
//! ignored. So this asks the same code that answers UI Automation (`rune_a11y`), with the same
//! filter. `testing/rune-window` compares a few of these names with a real client.
use super::State;
use rune::rune_a11y::{common_filter, A11yTree, Live, NodeRef, Role};
use rune::{ElementInfo, Runtime};
use std::collections::HashSet;

/// One element as a UI Automation client sees it.
#[derive(Clone, Debug)]
pub(super) struct Heard {
    /// The key of the element, which is its automation id.
    pub key: String,
    /// The UI Automation control type.
    pub kind: &'static str,
    /// Only headings have one. There is no control type for them: they are texts.
    pub level: Option<usize>,
    pub name: String,
    /// `None` when the element has no value to ask for. A plain text never has one.
    pub value: Option<String>,
    /// UI Automation's full description.
    pub description: String,
    /// UI Automation's help text, which is the placeholder of an empty field.
    pub help: String,
    /// UI Automation's accelerator key.
    pub shortcut: String,
    pub focusable: bool,
    /// Not enabled for UI Automation, which is how a screen reader calls it unavailable.
    disabled: bool,
    parent: Option<usize>,
}

/// Every element in the order in which a screen reader walks them, without the window itself.
pub(super) fn heard(rt: &Runtime<State>) -> Vec<Heard> {
    fn visit(node: &NodeRef, parent: Option<usize>, all: &mut Vec<Heard>) {
        for child in node.filtered_children(common_filter) {
            let at = all.len();
            all.push(Heard::read(&child, parent));
            visit(&child, Some(at), all);
        }
    }
    let tree = A11yTree::new(rt.accessibility_tree(), true);
    let mut all = Vec::new();
    visit(&tree.root(), None, &mut all);
    all
}

/// The element with this key. Its name is what Windows gives, whatever `.label` says.
#[track_caller]
pub(super) fn hear(rt: &Runtime<State>, key: &str) -> Heard {
    let found = heard(rt).into_iter().find(|h| h.key == key);
    found.unwrap_or_else(|| panic!("a screen reader finds no {key}"))
}

/// The names of all elements that have one.
pub(super) fn names(rt: &Runtime<State>) -> Vec<String> {
    let names = heard(rt).into_iter().map(|h| h.name);
    names.filter(|name| !name.is_empty()).collect()
}

impl Heard {
    /// As in `rune-a11y/src/windows/wrapper.rs`.
    fn read(node: &NodeRef, parent: Option<usize>) -> Self {
        let role = node.role();
        let from_value = node.label_comes_from_value();
        let mut name = if from_value {
            node.value()
        } else {
            node.label()
        }
        .unwrap_or_default();
        if node.live() != Live::Off {
            // Rune's mark for the same words said again, which Windows does not get.
            name.truncate(name.trim_end_matches('\u{200b}').len());
        }
        let document = matches!(role, Role::Document | Role::RootWebArea | Role::Terminal);
        let value = if document || from_value {
            None
        } else if node.supports_url() {
            node.url().map(str::to_owned)
        } else {
            node.has_value().then(|| node.value().unwrap_or_default())
        };
        Self {
            key: node.author_id().unwrap_or_default().to_owned(),
            kind: kind(role),
            level: (role == Role::Heading)
                .then(|| node.level().map_or(2, |level| level + 1).clamp(1, 9)),
            name,
            value,
            description: node.description().unwrap_or_default(),
            help: node.placeholder().unwrap_or_default().to_owned(),
            shortcut: node.keyboard_shortcut().unwrap_or_default().to_owned(),
            focusable: node.is_focusable(&common_filter),
            disabled: node.is_disabled(),
            parent,
        }
    }

    fn is_control(&self) -> bool {
        matches!(
            self.kind,
            "Button"
                | "CheckBox"
                | "Edit"
                | "Hyperlink"
                | "ListItem"
                | "MenuItem"
                | "RadioButton"
                | "Slider"
                | "TabItem"
        )
    }

    /// Everything the element says about itself.
    fn words(&self) -> String {
        let value = self.value.as_deref().unwrap_or_default();
        let all = [
            &self.name,
            value,
            &self.description,
            &self.help,
            &self.shortcut,
        ];
        all.join("\n").to_lowercase()
    }
}

/// The control type for the roles that PatchTray uses.
fn kind(role: Role) -> &'static str {
    match role {
        Role::Label | Role::Heading | Role::Alert => "Text",
        Role::Button | Role::DefaultButton | Role::Switch => "Button",
        Role::CheckBox | Role::MenuItemCheckBox => "CheckBox",
        Role::RadioButton | Role::MenuItemRadio => "RadioButton",
        Role::Slider => "Slider",
        Role::TextInput | Role::SearchInput | Role::MultilineTextInput | Role::PasswordInput => {
            "Edit"
        }
        Role::Link => "Hyperlink",
        Role::Image | Role::Canvas => "Image",
        Role::Status => "StatusBar",
        Role::Meter | Role::ProgressIndicator => "ProgressBar",
        Role::List | Role::ListBox => "List",
        Role::ListItem | Role::ListBoxOption => "ListItem",
        Role::Menu => "Menu",
        Role::MenuItem => "MenuItem",
        Role::Tab => "TabItem",
        Role::TabList => "Tab",
        Role::Toolbar => "ToolBar",
        Role::Tooltip => "ToolTip",
        Role::Dialog | Role::AlertDialog | Role::Window => "Window",
        Role::ScrollView | Role::TabPanel | Role::Pane | Role::Application => "Pane",
        Role::Document => "Document",
        _ => "Group",
    }
}

// ---- What is wrong with it ----

/// Drawn states that Windows has a state of its own for: whether a control is
/// on, checked or selected. Its name does not have to say them too.
const STATES: [&str; 6] = ["on", "off", "x", "selected", "standby", "current"];

/// The words of a drawn text, as a name has to have them: without brackets and
/// signs, and with what is drawn short in full.
fn shown(drawn: &str) -> Vec<String> {
    let text = drawn.replace('\u{a0}', " ").to_lowercase();
    let signs = |c: char| c.is_whitespace() || "[]+/—→›×…↗◀▶".contains(c);
    let mut words = Vec::new();
    for part in text.split('·') {
        let part = part.trim_matches(signs);
        words.push(match part.split_once(' ') {
            Some(("ch", rest)) => format!("channel {rest}"),
            Some(("also", page)) => format!("also on page {}", page.trim_start_matches('p')),
            _ if part == "ctrl" => "control".into(),
            _ if part == "twice" => "also on this page".into(),
            _ => part.to_owned(),
        });
    }
    words.retain(|word| word.chars().any(char::is_alphabetic));
    words.retain(|word| !STATES.contains(&word.as_str()));
    words
}

/// Whether the element at `inner` is in the one at `outer`.
fn within(inner: &str, outer: &str) -> bool {
    let rest = inner.strip_prefix(outer);
    rest.is_some_and(|rest| rest.starts_with('/'))
}

/// Everything a screen reader would say badly in this window.
pub(super) fn faults(rt: &Runtime<State>) -> Vec<String> {
    let all = heard(rt);
    let mut drawn = rt.elements();
    drawn.retain(|e| !e.exiting);
    let mut found = Vec::new();
    // These show the words of others as they came: a message of the storage, a
    // license.
    let quotes = |e: &&ElementInfo| {
        let mut parts = e.path.split('/');
        parts.any(|part| part == "notice-text" || part.starts_with("credits-text-"))
    };
    let quoted: Vec<_> = drawn.iter().filter(quotes).collect();
    let quoted: Vec<_> = quoted.iter().filter_map(|e| e.text.as_deref()).collect();
    for (at, node) in all.iter().enumerate() {
        let here = format!("{} {:?}", node.kind, node.key);
        let name = node.name.trim();
        if node.focusable && name.is_empty() {
            found.push(format!("{here} has no name"));
        }
        let value = node.value.as_deref().unwrap_or_default();
        for (what, words) in [("name", name), ("value", value)] {
            let framed = words.starts_with('[') && words.ends_with(']');
            if framed
                || ["[ ", " ]", "————", "//"].iter().any(|s| words.contains(s))
                || ["+ ", "· "].iter().any(|s| words.starts_with(s))
            {
                found.push(format!("{here}: the {what} {words:?} has decoration"));
            }
        }
        if name.starts_with(char::is_lowercase) && !quoted.contains(&name) {
            found.push(format!("{here}: the name {name:?} is lowercase"));
        }
        for (what, words) in [("value", value), ("description", &node.description)] {
            if !name.is_empty() && words.eq_ignore_ascii_case(name) {
                found.push(format!("{here}: {name:?} is its name and its {what}"));
            }
        }
        // A window, a group or a list is named by the title in it or before it.
        // The last status is Rune's own, with what was announced last.
        let announcer = node.kind == "StatusBar" && node.key.is_empty() && node.parent.is_none();
        if let Some(before) = at.checked_sub(1).map(|at| &all[at]) {
            let named = [node, before]
                .iter()
                .any(|h| matches!(h.kind, "Window" | "Group" | "Pane" | "List"));
            if !named && !announcer && !name.is_empty() && before.name.eq_ignore_ascii_case(name) {
                let before = before.kind;
                found.push(format!("{here}: {name:?} comes twice, after a {before}"));
            }
        }
        let mut above = node.parent;
        while let Some(parent) = above.map(|at| &all[at]) {
            let own = name.to_lowercase();
            // A status can have the word of its state in a sentence as well.
            let whole = parent.is_control() || parent.kind == "StatusBar" && own.contains(' ');
            if whole && !own.is_empty() && parent.words().contains(&own) {
                let key = &parent.key;
                found.push(format!("{here}: {name:?} is also in the name of {key:?}"));
            }
            above = parent.parent;
        }
    }
    let controls: Vec<_> = all
        .iter()
        .filter(|h| h.is_control() && h.kind != "Edit" && !h.name.is_empty())
        .filter_map(|h| {
            let mut places = drawn.iter();
            let place = places.find(|e| e.key.as_deref() == Some(h.key.as_str()))?;
            Some((h, place.path.as_str(), place.opacity))
        })
        .collect();
    let mut begun = HashSet::new();
    for text in drawn.iter().filter(|e| e.text.is_some()) {
        // A button on a card shows its own words, not those of the card.
        let around = controls
            .iter()
            .filter(|(_, path, _)| within(&text.path, path));
        let Some((node, path, seen)) = around.max_by_key(|(_, path, _)| path.len()) else {
            continue;
        };
        // Words that only keep the room for others are not seen either.
        if text.opacity == 0. && *seen > 0. {
            continue;
        }
        let drawn = text.text.as_deref().unwrap_or_default();
        for word in shown(drawn) {
            // A state as well, as long as Windows really has it.
            if word == "unavailable" && node.disabled {
                continue;
            }
            // What a control is called is in its name. More about it can be in
            // its value or description, and a slider only shows its value. The
            // table on a card is in the inspector, because its levels would
            // rename the card all day.
            let called = begun.insert(path) || drawn.starts_with('[');
            let called = called && node.kind != "Slider";
            // The old design draws "plugin" for what the text calls a plug-in. And what
            // other programs hear is a sentence for whoever does not see it. The marks of
            // the chosen route are short, like those of the strip.
            let spelled = match word.as_str() {
                "in:" => "input".to_owned(),
                "out:" => "output".to_owned(),
                _ => word
                    .replace("plugin", "plug-in")
                    .replace("other apps record", "other programs hear this as"),
            };
            let says = |words: &str| words.contains(&word) || words.contains(&spelled);
            let fine = if called {
                says(&node.name.to_lowercase())
            } else {
                node.key.starts_with("node-") || says(&node.words())
            };
            if !fine {
                let (kind, key, name) = (node.kind, &node.key, &node.name);
                found.push(format!(
                    "{kind} {key:?} shows {drawn:?}, not said by {name:?}"
                ));
            }
        }
    }
    // The dashes run on from the title of a section or a dialog.
    let dashes = drawn.iter().filter(|e| e.text.as_deref() == Some("————"));
    for dashes in dashes {
        // Where they give way first, they are in a box of their own.
        let up = |path: &str| path.rsplit_once('/').map_or(0, |(above, _)| above.len());
        let mut row = &dashes.path[..up(&dashes.path)];
        let mut beside = drawn.iter().filter(|e| e.path != dashes.path);
        if !beside.any(|e| within(&e.path, row)) {
            row = &row[..up(row)];
        }
        let mut titles = drawn.iter().filter(|e| e.role == "heading");
        if !titles.any(|e| within(&e.path, row)) {
            found.push(format!(
                "the title before {:?} is not a heading",
                dashes.path
            ));
        }
    }
    found.sort();
    found.dedup();
    found
}

/// Rune's own audit and `faults`, for a state that a test has built.
pub(super) fn audit(rt: &Runtime<State>) -> Vec<String> {
    let mut all: Vec<_> = rt.a11y_audit().iter().map(|i| format!("{i:?}")).collect();
    all.extend(faults(rt));
    all
}

#[cfg(feature = "inspection")]
mod tests {
    use super::*;
    use crate::app::{Dialog, Panel, Status};
    use crate::ui::{button, col, control, flag, heading, mono, plate, row, INK, MUTED};
    use rune::{App, AppSpec, Cx, El, Env, TextCase};

    fn read(view: fn(&State, &mut Cx<State>) -> El) -> Runtime<State> {
        let spec = AppSpec::new("PatchTray names", (400., 600.), State::default, view);
        let mut rt = App::new(spec)
            .on_key_capture(State::key_first)
            .headless_runtime((400., 600.), Env::new(true, 1.));
        rt.frame(0.);
        rt.frame(0.016);
        rt
    }

    #[test]
    fn windows_names_a_plain_text_by_its_words_and_passes_over_its_label() {
        fn view(_: &State, _: &mut Cx<State>) -> El {
            col()
                .child(mono("[ drawn ]").key("label").label("Said"))
                .child(mono("[ drawn ]").key("value").a11y_value("Said"))
                .child(mono("[ drawn ]").key("status").role("status").label("Said"))
                .child(flag("drawn", INK).key("flag"))
                .child(flag("drawn", INK).key("flag-status").role("status"))
                .child(heading("Said").text_case(TextCase::Lowercase).key("title"))
                .child(control("hidden", "Said", |_| {}).child(mono("said").a11y_hidden()))
        }
        let rt = read(view);
        for (key, kind, name) in [
            ("label", "Text", "[ drawn ]"),
            ("value", "Text", "Said"),
            ("status", "StatusBar", "Said"),
            ("flag", "Text", "Drawn"),
            ("flag-status", "StatusBar", "Drawn"),
            ("title", "Text", "Said"),
            ("hidden", "Button", "Said"),
        ] {
            let heard = hear(&rt, key);
            assert_eq!((heard.kind, heard.name.as_str()), (kind, name), "{key}");
            assert_eq!(heard.level.is_some(), key == "title", "{key}");
            assert_eq!(heard.value, None, "{key}");
        }
        // The text inside the button is not heard as well.
        assert!(!names(&rt).contains(&"said".to_owned()));
    }

    /// Each of these is wrong in one way, and nothing else is.
    #[test]
    fn every_kind_of_fault_is_found() {
        fn view(_: &State, _: &mut Cx<State>) -> El {
            let press = |key: &str, name: &str| control(key, name, |_| {});
            col()
                .child(press("nameless", ""))
                .child(mono("[ Framed ]"))
                .child(mono("// Slashes"))
                .child(mono("+ Sign"))
                .child(mono("lowercase"))
                .child(press("echo", "Echo").description("echo"))
                .child(mono("Twice"))
                .child(mono("Twice"))
                .child(
                    press("parent", "Parent of it")
                        .role("checkbox")
                        .checked(true)
                        .child(mono("Of it")),
                )
                .child(
                    row()
                        .role("status")
                        .label("Found it. Press it")
                        .child(mono("Press it")),
                )
                .child(
                    press("other", "Something else")
                        .child(mono("shown").a11y_hidden())
                        .child(mono("unseen").opacity(0.).a11y_hidden()),
                )
                .child(
                    press("blocked", "Blocked")
                        .aria_disabled(true)
                        .child(flag("unavailable", MUTED).a11y_hidden()),
                )
                .child(press("free", "Free").child(flag("unavailable", MUTED).a11y_hidden()))
                .child(
                    row()
                        .child(mono("Untitled"))
                        .child(mono("————").a11y_hidden()),
                )
                .child(plate("Title"))
                .child(button("fine", "start audio", |_| {}))
                .child(flag("fine", MUTED))
        }
        let found = faults(&read(view));
        let wanted = [
            "\"nameless\" has no name",
            "\"[ Framed ]\" has decoration",
            "\"// Slashes\" has decoration",
            "\"+ Sign\" has decoration",
            "\"lowercase\" is lowercase",
            "\"Echo\" is its name and its description",
            "\"Twice\" comes twice",
            "\"Of it\" is also in the name of \"parent\"",
            "\"Press it\" is also in the name of",
            "shows \"shown\", not said by \"Something else\"",
            "shows \"[ unavailable ]\", not said by \"Free\"",
            "is not a heading",
        ];
        for fault in wanted {
            let times = found.iter().filter(|f| f.contains(fault)).count();
            assert_eq!(times, 1, "{fault} in {found:#?}");
        }
        assert_eq!(found.len(), wanted.len(), "{found:#?}");
    }

    fn window(scene: &str, size: (f32, f32), change: fn(&mut State)) -> Runtime<State> {
        let scene = crate::scenes::SCENES
            .iter()
            .find(|(name, _)| *name == scene)
            .expect("a scene")
            .1;
        let app = App::new(AppSpec {
            poll: Some(State::poll),
            on_key: Some(State::key_down),
            ..AppSpec::new("PatchTray names", size, State::default, super::super::view)
        })
        .init(move || {
            let mut s = State::default();
            scene(&mut s);
            change(&mut s);
            s
        });
        let mut rt = app
            .on_key_capture(State::key_first)
            .headless_runtime(size, Env::new(true, 1.));
        rt.window_focus(true);
        rt.frame(0.);
        rt.frame(0.016);
        rt.frame(0.4);
        rt
    }

    // Some names are shorter in a narrow window.
    const SIZES: [(f32, f32); 2] = [(1280., 768.), (533., 400.)];

    #[track_caller]
    fn sweep(cases: &[(&str, &str, fn(&mut State))]) {
        let mut found = std::collections::BTreeMap::<String, String>::new();
        for (name, scene, change) in cases {
            for size in SIZES {
                let rt = window(scene, size, *change);
                for fault in faults(&rt) {
                    found
                        .entry(fault)
                        .or_insert_with(|| format!("{scene} {name} at {} x {}", size.0, size.1));
                }
            }
        }
        let list: Vec<_> = found.iter().map(|(f, at)| format!("{f} ({at})")).collect();
        assert!(
            list.is_empty(),
            "{} faults\n{}",
            list.len(),
            list.join("\n")
        );
    }

    #[test]
    fn every_scene_reads_well() {
        let cases: Vec<_> = crate::scenes::SCENES
            .iter()
            .map(|(name, _)| ("as it is", *name, (|_| {}) as fn(&mut State)))
            .collect();
        sweep(&cases);
    }

    #[test]
    fn every_dialog_reads_well() {
        let open: [(&str, &str, fn(&mut State)); 24] = [
            ("Block", "editor", |s| {
                s.files.target = s.files.plugins[0].path.clone();
                s.open(Dialog::Block)
            }),
            ("Devices", "editor", |s| s.open(Dialog::Devices)),
            ("OtherApps", "editor", |s| s.open(Dialog::OtherApps)),
            ("MatchChannels", "editor", |s| s.open(Dialog::MatchChannels)),
            ("Preferences", "editor", |s| s.open(Dialog::Preferences)),
            ("Save", "editor", |s| s.open(Dialog::Save)),
            ("Rename", "editor", |s| s.open(Dialog::Rename)),
            ("Delete", "editor", |s| {
                s.files.target = "Broadcast".into();
                s.open(Dialog::Delete)
            }),
            ("Discard", "editor", |s| s.open(Dialog::Discard)),
            ("License", "editor", |s| s.open(Dialog::License)),
            ("Quarantine", "editor", |s| {
                s.files.quarantine = vec![blocked()];
                s.open(Dialog::Quarantine)
            }),
            ("Shortcuts", "editor", |s| s.open(Dialog::Shortcuts)),
            ("Learn", "editor", |s| s.open(Dialog::Learn)),
            ("Start", "editor", |s| s.open(Dialog::Start)),
            ("Quit", "editor", |s| s.open(Dialog::Quit)),
            ("Overwrite", "editor", |s| {
                s.files.target = "Broadcast".into();
                s.open(Dialog::Overwrite)
            }),
            ("PartialSave", "editor", |s| s.open(Dialog::PartialSave)),
            ("PartialEdit", "editor", |s| s.open(Dialog::PartialEdit)),
            ("OpenOffline", "editor", |s| s.open(Dialog::OpenOffline)),
            ("Pages", "effect", |s| s.open(Dialog::Pages)),
            ("Updates", "editor", |s| s.open(Dialog::Updates)),
            ("About", "editor", |s| s.open(Dialog::About)),
            ("Notices", "editor", |s| s.open(Dialog::Notices)),
            ("Headphones", "editor", |s| s.open(Dialog::Headphones)),
        ];
        sweep(&open);
    }

    fn blocked() -> crate::plugin_probe::PluginQuarantineRecord {
        crate::plugin_probe::PluginQuarantineRecord {
            path: "C:/Fx/Amp.vst3".into(),
            fingerprint: String::new(),
            probe_status: "crashed".into(),
            stage: "load".into(),
            reason: "It closed while loading.".into(),
            updated_at_ms: 0,
            manual: false,
        }
    }

    #[test]
    fn every_state_of_the_window_reads_well() {
        sweep(&[
            ("library", "editor", |s| s.panel(Panel::Library)),
            ("routing", "editor", |s| s.panel(Panel::Routing)),
            ("presets", "editor", |s| s.panel(Panel::Presets)),
            ("scanning", "editor", |s| {
                s.panel(Panel::Library);
                s.files.scanning = true;
            }),
            ("no device", "editor", |s| {
                s.session.running = false;
                s.session.status = Status::Stopped;
                s.settings.audio_device = None;
            }),
            ("offer", "editor", |s| {
                s.insert_warnings = vec!["Insert is off".into()];
                s.toggle_update_checks();
                let release = crate::updates::fixture::release(crate::updates::fixture::SIGNATURE);
                s.updates.step = crate::updates::Step::Available(release);
            }),
            ("stopped", "editor", |s| {
                s.session.running = false;
                s.session.status = Status::Stopped;
            }),
            ("applying", "editor", |s| {
                s.session.running = false;
                s.session.status = Status::Applying;
            }),
            ("stopping", "editor", |s| {
                s.session.running = false;
                s.session.status = Status::Stopping;
            }),
            ("lost", "editor", |s| {
                s.session.running = false;
                s.session.status = Status::Lost;
            }),
            ("changed", "editor", |s| s.session.changed = true),
            ("replacing", "editor", |s| s.session.replacing = true),
            ("saved", "editor", |s| s.notice("Preset saved.")),
            ("settings", "editor", |s| {
                s.notice("Settings imported. Audio starts manually.");
                s.show_startup_settings = true;
            }),
            ("failed", "editor", |s| s.fail("Something went wrong.")),
            ("not stopped", "editor", |s| {
                s.session.status = Status::Stopping;
                s.fail("The driver did not stop.");
            }),
            ("blocked", "editor", |s| s.fail("The plug-in is blocked.")),
            ("license", "editor", |s| s.fail("This needs PatchTray Pro.")),
            ("device", "editor", |s| {
                s.fail("The driver of the audio device did not answer.")
            }),
            ("telemetry", "editor", |s| {
                s.telemetry = true;
                s.faders = Some(true);
            }),
            ("overview", "editor", |s| s.minimap = !s.minimap),
            ("patching", "editor", |s| {
                let from = s.editor.graph.nodes[0].id.clone();
                s.editor.patching = Some(from);
                s.panel(Panel::Routing);
            }),
            ("cable", "editor", |s| {
                let link = s.editor.graph.connections[0].clone();
                s.select_wire(&link.source, &link.target);
            }),
            ("60%", "effect", |s| s.editor.camera.zoom = 0.6),
            ("40%", "effect", |s| s.editor.camera.zoom = 0.4),
            ("opening", "editor", |s| {
                // Nothing is ever sent, so it stays open.
                let (sender, opening) = std::sync::mpsc::channel();
                std::mem::forget(sender);
                s.opening = Some(opening);
            }),
        ]);
    }
}
