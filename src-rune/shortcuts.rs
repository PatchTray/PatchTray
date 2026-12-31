//! Keyboard shortcuts: the command table, matching and rebinding.
//!
//! Overrides live in `AppSettings::keybindings`, in the format earlier
//! PatchTray versions wrote. A command without an entry keeps its defaults and
//! an empty entry unbinds it. An override always beats another command's
//! default, so defaults added here never take a key the user already assigned.
//!
//! A shortcut is Ctrl, or Ctrl+Shift, with a character key, or a named key such
//! as Delete or F2 on its own. Alt is never used: Ctrl+Alt is AltGr, which
//! types characters on many layouts.
//!
//! Nothing here looks at focus. The caller leaves keys to a focused text field
//! and checks [`Command::needs_canvas_focus`].

use crate::settings::{
    AppSettings, KeyBinding, KEYBINDINGS_PER_COMMAND_MAX, KEYBINDING_MOD_ALL, KEYBINDING_MOD_CTRL,
    KEYBINDING_MOD_SHIFT,
};
use rune::{Key, KeyEvent, PhysicalKeyCode};
use std::fmt;

const CTRL: u32 = KEYBINDING_MOD_CTRL;
const CTRL_SHIFT: u32 = KEYBINDING_MOD_CTRL | KEYBINDING_MOD_SHIFT;

/// Everything a shortcut can trigger, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    // Presets
    Save,
    SaveAs,
    Open,
    New,
    // Editing
    Undo,
    Redo,
    Copy,
    Cut,
    Paste,
    Duplicate,
    Delete,
    SelectAll,
    ClearGraph,
    // Nodes
    Insert,
    FindPlugin,
    Input,
    Output,
    Midi,
    Connect,
    Bypass,
    Mute,
    Editor,
    Rename,
    ConfigureParameters,
    PreviousParameterPage,
    NextParameterPage,
    NudgeLeft,
    NudgeRight,
    NudgeUp,
    NudgeDown,
    // View
    Fit,
    ResetZoom,
    ZoomIn,
    ZoomOut,
    AutoLayout,
    Minimap,
    Inspector,
    Theme,
    // Application
    ToggleAudio,
    Panic,
    Devices,
    Settings,
    Help,
}

/// A section of the shortcut panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Presets,
    Editing,
    Nodes,
    View,
    Application,
}

impl Group {
    pub const ALL: [Self; 5] = [
        Self::Presets,
        Self::Editing,
        Self::Nodes,
        Self::View,
        Self::Application,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Presets => "Presets",
            Self::Editing => "Editing",
            Self::Nodes => "Nodes",
            Self::View => "View",
            Self::Application => "Application and devices",
        }
    }

    /// The commands in this section, in display order.
    pub fn commands(self) -> impl Iterator<Item = Command> {
        Command::all().filter(move |command| command.group() == self)
    }
}

/// A supported key with its modifiers. `key` is the DOM name that settings
/// files use: a `code` for character keys, a `key` for named ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chord {
    key: &'static str,
    modifier: u32,
}

const fn bare(key: &'static str) -> Chord {
    Chord { key, modifier: 0 }
}

const fn ctrl(key: &'static str) -> Chord {
    Chord {
        key,
        modifier: CTRL,
    }
}

const fn ctrl_shift(key: &'static str) -> Chord {
    Chord {
        key,
        modifier: CTRL_SHIFT,
    }
}

struct Spec {
    command: Command,
    /// The key in `AppSettings::keybindings`. Never rename one.
    id: &'static str,
    group: Group,
    label: &'static str,
    description: &'static str,
    defaults: &'static [Chord],
}

const fn spec(
    command: Command,
    id: &'static str,
    group: Group,
    label: &'static str,
    description: &'static str,
    defaults: &'static [Chord],
) -> Spec {
    Spec {
        command,
        id,
        group,
        label,
        description,
        defaults,
    }
}

/// One entry per command, in the order of the enum.
#[rustfmt::skip]
static SPECS: [Spec; 43] = [
    spec(Command::Save, "save-preset", Group::Presets, "Save preset",
        "Save the current graph as a preset.", &[ctrl("KeyS")]),
    spec(Command::SaveAs, "save-preset-as", Group::Presets, "Save preset as",
        "Save the current graph under a new name.", &[ctrl_shift("KeyS")]),
    spec(Command::Open, "open-preset", Group::Presets, "Open preset",
        "Choose a preset to load.", &[ctrl("KeyO")]),
    spec(Command::New, "new-preset", Group::Presets, "New preset",
        "Start a new preset.", &[ctrl("KeyN")]),

    spec(Command::Undo, "undo", Group::Editing, "Undo",
        "Undo the last graph edit.", &[ctrl("KeyZ")]),
    spec(Command::Redo, "redo", Group::Editing, "Redo",
        "Redo the last undone graph edit.", &[ctrl_shift("KeyZ"), ctrl("KeyY")]),
    spec(Command::Copy, "copy", Group::Editing, "Copy",
        "Copy the selected nodes to the clipboard.", &[ctrl("KeyC")]),
    spec(Command::Cut, "cut", Group::Editing, "Cut",
        "Cut the selected nodes to the clipboard.", &[ctrl("KeyX")]),
    spec(Command::Paste, "paste", Group::Editing, "Paste",
        "Paste nodes from the clipboard into the graph.", &[ctrl("KeyV")]),
    spec(Command::Duplicate, "duplicate", Group::Editing, "Duplicate",
        "Duplicate the selected nodes in place.", &[ctrl("KeyD")]),
    spec(Command::Delete, "delete-selection", Group::Editing, "Delete selection",
        "Delete the selected nodes and cables.", &[bare("Delete"), bare("Backspace")]),
    spec(Command::SelectAll, "select-all", Group::Editing, "Select all",
        "Select every node and cable in the graph.", &[ctrl("KeyA")]),
    spec(Command::ClearGraph, "clear-graph", Group::Editing, "Clear graph",
        "Start over with one input and one output that are not connected.", &[ctrl_shift("KeyN")]),

    spec(Command::Insert, "insert-plugin", Group::Nodes, "Insert plug-in",
        "Choose a plug-in to add to the graph.", &[bare("Insert"), ctrl_shift("KeyA")]),
    spec(Command::FindPlugin, "focus-plugin-search", Group::Nodes, "Focus plug-in search",
        "Move focus to the plug-in search field.", &[ctrl("KeyF")]),
    spec(Command::Input, "add-device-input", Group::Nodes, "Add device input",
        "Add an audio device input node to the graph.", &[ctrl_shift("KeyI")]),
    spec(Command::Output, "add-device-output", Group::Nodes, "Add device output",
        "Add an audio device output node to the graph.", &[ctrl_shift("KeyO")]),
    spec(Command::Midi, "add-midi-input", Group::Nodes, "Open MIDI panel",
        "Open the MIDI panel to map a controller.", &[ctrl_shift("KeyK")]),
    spec(Command::Connect, "connect-selection", Group::Nodes, "Connect selection",
        "Connect the selected node to another node.", &[ctrl("KeyL")]),
    spec(Command::Bypass, "toggle-bypass", Group::Nodes, "Toggle bypass",
        "Bypass or re-enable the selected plug-in nodes.", &[ctrl("KeyB")]),
    spec(Command::Mute, "toggle-mute", Group::Nodes, "Toggle mute",
        "Mute or unmute the selected plug-in nodes.", &[ctrl_shift("KeyM")]),
    spec(Command::Editor, "toggle-plugin-editor", Group::Nodes, "Toggle plug-in editor",
        "Open or close the editor window of the selected plug-in.", &[ctrl_shift("KeyE")]),
    spec(Command::Rename, "rename-selection", Group::Nodes, "Rename selection",
        "Rename the selected node.", &[bare("F2")]),
    spec(Command::ConfigureParameters, "toggle-param-config", Group::Nodes, "Open parameter pages",
        "Open the parameter pages of the selected plug-in.", &[ctrl("KeyE")]),
    spec(Command::PreviousParameterPage, "previous-param-page", Group::Nodes, "Previous parameter page",
        "Show the previous parameter page on the selected node.", &[bare("PageUp")]),
    spec(Command::NextParameterPage, "next-param-page", Group::Nodes, "Next parameter page",
        "Show the next parameter page on the selected node.", &[bare("PageDown")]),
    spec(Command::NudgeLeft, "nudge-left", Group::Nodes, "Nudge left",
        "Move the selected nodes one step to the left.", &[bare("ArrowLeft")]),
    spec(Command::NudgeRight, "nudge-right", Group::Nodes, "Nudge right",
        "Move the selected nodes one step to the right.", &[bare("ArrowRight")]),
    spec(Command::NudgeUp, "nudge-up", Group::Nodes, "Nudge up",
        "Move the selected nodes one step upward.", &[bare("ArrowUp")]),
    spec(Command::NudgeDown, "nudge-down", Group::Nodes, "Nudge down",
        "Move the selected nodes one step downward.", &[bare("ArrowDown")]),

    spec(Command::Fit, "fit-view", Group::View, "Fit view",
        "Zoom and pan the canvas so every node fits.", &[ctrl("Digit0")]),
    spec(Command::ResetZoom, "reset-zoom", Group::View, "Reset zoom",
        "Return the canvas zoom to 100%.", &[ctrl_shift("Digit0")]),
    spec(Command::ZoomIn, "zoom-in", Group::View, "Zoom in",
        "Zoom the canvas in one step.", &[ctrl("Equal"), ctrl_shift("Equal")]),
    spec(Command::ZoomOut, "zoom-out", Group::View, "Zoom out",
        "Zoom the canvas out one step.", &[ctrl("Minus")]),
    spec(Command::AutoLayout, "auto-layout", Group::View, "Auto layout",
        "Arrange the nodes automatically.", &[ctrl_shift("KeyL")]),
    spec(Command::Minimap, "toggle-minimap", Group::View, "Toggle minimap",
        "Show or hide the canvas minimap.", &[ctrl("KeyM")]),
    spec(Command::Inspector, "toggle-inspector", Group::View, "Toggle inspector",
        "Open or close the inspector of the selected node or cable.", &[ctrl("KeyI")]),
    spec(Command::Theme, "toggle-theme", Group::View, "Toggle high contrast",
        "Turn stronger borders and focus rings on or off.", &[ctrl_shift("KeyD")]),

    spec(Command::ToggleAudio, "toggle-audio", Group::Application, "Toggle audio",
        "Start or stop the audio engine.", &[ctrl_shift("KeyP")]),
    spec(Command::Panic, "midi-panic", Group::Application, "All notes off",
        "Silence stuck notes on every plug-in.", &[ctrl("Period")]),
    spec(Command::Devices, "open-devices", Group::Application, "Open audio devices",
        "Open the audio device settings.", &[ctrl_shift("Comma")]),
    spec(Command::Settings, "open-settings", Group::Application, "Open settings",
        "Open the settings dialog.", &[ctrl("Comma")]),
    spec(Command::Help, "open-shortcuts", Group::Application, "Quick guide",
        "Open the quick guide.", &[bare("F1")]),
];

impl Command {
    /// Every command, in display order.
    pub fn all() -> impl Iterator<Item = Self> {
        SPECS.iter().map(|spec| spec.command)
    }

    fn spec(self) -> &'static Spec {
        &SPECS[self as usize]
    }

    /// The command's key in `AppSettings::keybindings`.
    pub fn id(self) -> &'static str {
        self.spec().id
    }

    pub fn group(self) -> Group {
        self.spec().group
    }

    pub fn label(self) -> &'static str {
        self.spec().label
    }

    pub fn description(self) -> &'static str {
        self.spec().description
    }

    /// Whether holding the keys down repeats the command. Others run once per
    /// press.
    pub fn repeats(self) -> bool {
        matches!(
            self,
            Self::Undo
                | Self::Redo
                | Self::PreviousParameterPage
                | Self::NextParameterPage
                | Self::NudgeLeft
                | Self::NudgeRight
                | Self::NudgeUp
                | Self::NudgeDown
                | Self::ZoomIn
                | Self::ZoomOut
        )
    }

    /// Whether a focused control may need the command's keys itself, as a knob
    /// needs the arrows. Run these only while the canvas has focus.
    pub fn needs_canvas_focus(self) -> bool {
        matches!(
            self,
            Self::Delete
                | Self::Rename
                | Self::PreviousParameterPage
                | Self::NextParameterPage
                | Self::NudgeLeft
                | Self::NudgeRight
                | Self::NudgeUp
                | Self::NudgeDown
        )
    }

    /// Whether it does something to what has focus, or to what is selected. What only
    /// shows more of that is not meant.
    pub fn acts_on_focus(self) -> bool {
        self.needs_canvas_focus()
            || matches!(
                self,
                Self::Copy
                    | Self::Cut
                    | Self::Duplicate
                    | Self::Connect
                    | Self::Bypass
                    | Self::Mute
                    | Self::Editor
                    | Self::ConfigureParameters
            )
    }

    /// Whether it changes the patch, or puts another one in its place. In a patch that has
    /// just come it would do that to something else than it was meant for.
    pub fn changes_patch(self) -> bool {
        matches!(
            self,
            Self::New
                | Self::ClearGraph
                | Self::Undo
                | Self::Redo
                | Self::Cut
                | Self::Paste
                | Self::Duplicate
                | Self::Delete
                | Self::Input
                | Self::Output
                | Self::Connect
                | Self::Bypass
                | Self::Mute
                | Self::Rename
                | Self::PreviousParameterPage
                | Self::NextParameterPage
                | Self::NudgeLeft
                | Self::NudgeRight
                | Self::NudgeUp
                | Self::NudgeDown
                | Self::AutoLayout
        )
    }

    /// Whether the same keys are for the text while a field has focus.
    pub fn edits_text(self) -> bool {
        matches!(
            self,
            Self::Copy
                | Self::Cut
                | Self::Paste
                | Self::Undo
                | Self::Redo
                | Self::Delete
                | Self::SelectAll
                | Self::NudgeLeft
                | Self::NudgeRight
                | Self::NudgeUp
                | Self::NudgeDown
        )
    }
}

/// The command `event` triggers, judging character keys by what they type.
/// Prefer [`resolve_at`] in a key handler.
#[cfg(test)]
pub fn resolve(settings: &AppSettings, event: &KeyEvent) -> Option<Command> {
    resolve_at(settings, event, None)
}

/// Resolve character keys by position as settings files do. Pass
/// `tx.physical_key()`. Without it, Ctrl+Shift+7 on a German layout reads as
/// Ctrl+Shift+/, the character it types.
pub fn resolve_at(
    settings: &AppSettings,
    event: &KeyEvent,
    physical: Option<PhysicalKeyCode>,
) -> Option<Command> {
    owner(settings, pressed(event, physical).ok()?)
}

/// The shortcuts that trigger `command` now, at most two.
pub fn bindings(settings: &AppSettings, command: Command) -> Vec<KeyBinding> {
    active(settings, command).into_iter().map(binding).collect()
}

/// The command's shortcuts that do nothing because another command uses the
/// same keys. A default shows up here after the user assigns it elsewhere.
pub fn shadowed(settings: &AppSettings, command: Command) -> Vec<(KeyBinding, Command)> {
    row(settings, command)
        .into_iter()
        .filter_map(|chord| {
            let other = owner(settings, chord).filter(|other| *other != command)?;
            Some((binding(chord), other))
        })
        .collect()
}

/// Whether the user changed the command's shortcuts.
pub fn is_modified(settings: &AppSettings, command: Command) -> bool {
    settings.keybindings.contains_key(command.id())
        && row(settings, command) != command.spec().defaults
}

/// The first shortcut as text for menus and tooltips, if there is one.
pub fn hint(settings: &AppSettings, command: Command) -> Option<String> {
    active(settings, command)
        .first()
        .map(|chord| chord.text("Ctrl+", "Shift+", key_label(chord.key)))
}

/// A shortcut as shown on screen, such as "Ctrl+Shift+Z" or "Page Up".
pub fn label(binding: &KeyBinding) -> String {
    match parse(binding) {
        Ok(chord) => chord.text("Ctrl+", "Shift+", key_label(chord.key)),
        Err(_) => raw_key(binding),
    }
}

/// A shortcut in words for screen readers, which often skip punctuation:
/// "control shift comma".
pub fn spoken_label(binding: &KeyBinding) -> String {
    match parse(binding) {
        Ok(chord) => chord.text("control ", "shift ", &key_name(chord.key)),
        Err(_) => raw_key(binding),
    }
}

/// What a key press means while a shortcut is being recorded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Capture {
    /// Only modifiers or lock keys so far. Keep listening.
    Waiting,
    /// Escape or Tab. Stop listening, and let Tab move focus as usual.
    Cancelled,
    /// Not usable as a shortcut, with the reason. Keep listening.
    Rejected(&'static str),
    /// A usable shortcut. Pass it to [`assign`].
    Captured(KeyBinding),
}

/// Reads a key press as a new shortcut. `physical` is `tx.physical_key()`.
pub fn capture(event: &KeyEvent, physical: Option<PhysicalKeyCode>) -> Capture {
    match event.key {
        Key::Escape | Key::Tab => Capture::Cancelled,
        Key::Modifier { .. } | Key::CapsLock | Key::NumLock | Key::ScrollLock => Capture::Waiting,
        _ => match pressed(event, physical) {
            Ok(chord) => Capture::Captured(binding(chord)),
            Err(reason) => Capture::Rejected(reason),
        },
    }
}

/// Why a shortcut could not be assigned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssignError {
    /// The binding is not a usable shortcut.
    Invalid(&'static str),
    /// The command already has this shortcut in its other slot.
    Duplicate,
    /// Another command uses it. Clear or reassign that one first.
    Taken(Command),
    /// The settings have it for a command that is not in this version. They are only
    /// saved if no two commands have the same shortcut.
    Unknown(KeyBinding),
    /// The command has no free slot.
    Full,
}

impl fmt::Display for AssignError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(reason) => f.write_str(reason),
            Self::Duplicate => f.write_str("This command already uses that shortcut."),
            Self::Taken(command) => write!(
                f,
                "{} already uses that shortcut. Unbind it there first, or press another.",
                command.label()
            ),
            Self::Unknown(binding) => write!(
                f,
                "Your settings have {} for a command that this version of PatchTray does not \
                 know. Use another shortcut instead of it.",
                label(binding)
            ),
            Self::Full => write!(
                f,
                "A command can have at most {KEYBINDINGS_PER_COMMAND_MAX} shortcuts."
            ),
        }
    }
}

impl std::error::Error for AssignError {}

/// The other command that uses `binding`, if any.
pub fn conflict(settings: &AppSettings, command: Command, binding: &KeyBinding) -> Option<Command> {
    owner(settings, parse(binding).ok()?).filter(|other| *other != command)
}

/// Replaces the shortcut at `slot`, an index into [`bindings`], or adds one if
/// the slot is empty. Leaves `settings` unchanged on error.
///
/// Like [`clear`], [`reset`] and [`reset_all`], this edits only
/// `settings.keybindings`. The caller saves it.
pub fn assign(
    settings: &mut AppSettings,
    command: Command,
    slot: usize,
    binding: &KeyBinding,
) -> Result<(), AssignError> {
    let chord = parse(binding).map_err(AssignError::Invalid)?;
    let mut chords = active(settings, command);
    if chords
        .iter()
        .enumerate()
        .any(|(index, other)| index != slot && *other == chord)
    {
        return Err(AssignError::Duplicate);
    }
    if let Some(other) = conflict(settings, command, binding) {
        return Err(AssignError::Taken(other));
    }
    if let Some(current) = chords.get_mut(slot) {
        *current = chord;
    } else if chords.len() < KEYBINDINGS_PER_COMMAND_MAX {
        chords.push(chord);
    } else {
        return Err(AssignError::Full);
    }

    if chords == command.spec().defaults {
        reset(settings, command);
        return Ok(());
    }
    if let Some(chord) = chords.iter().find(|chord| is_unknown(settings, **chord)) {
        return Err(AssignError::Unknown(self::binding(*chord)));
    }
    let row = chords.into_iter().map(self::binding).collect();
    settings.keybindings.insert(command.id().to_owned(), row);
    Ok(())
}

/// Whether the settings have `chord` for a command that this version does not know, as
/// those of a newer one can.
fn is_unknown(settings: &AppSettings, chord: Chord) -> bool {
    let rows = settings.keybindings.iter();
    let mut rows = rows.filter(|(id, _)| SPECS.iter().all(|spec| spec.id != id.as_str()));
    rows.any(|(_, row)| row.iter().any(|binding| parse(binding) == Ok(chord)))
}

/// Leaves the command without a shortcut.
pub fn clear(settings: &mut AppSettings, command: Command) {
    settings
        .keybindings
        .insert(command.id().to_owned(), Vec::new());
}

/// Restores the command's defaults. One that the user assigned elsewhere stays
/// there; [`shadowed`] reports it.
pub fn reset(settings: &mut AppSettings, command: Command) {
    settings.keybindings.remove(command.id());
}

/// Restores every command's defaults.
pub fn reset_all(settings: &mut AppSettings) {
    settings.keybindings.clear();
}

/// The one command `chord` triggers. Overrides come before defaults, and the
/// earlier command wins a tie.
fn owner(settings: &AppSettings, chord: Chord) -> Option<Command> {
    let overridden = SPECS.iter().find(|spec| {
        settings
            .keybindings
            .get(spec.id)
            .is_some_and(|row| row.iter().any(|binding| parse(binding) == Ok(chord)))
    });
    overridden
        .or_else(|| {
            SPECS.iter().find(|spec| {
                spec.defaults.contains(&chord) && !settings.keybindings.contains_key(spec.id)
            })
        })
        .map(|spec| spec.command)
}

/// The command's own shortcuts, whether or not another command has taken them.
/// Unusable entries are left out. They never bring the defaults back.
fn row(settings: &AppSettings, command: Command) -> Vec<Chord> {
    let Some(saved) = settings.keybindings.get(command.id()) else {
        return command.spec().defaults.to_vec();
    };
    let mut chords = Vec::new();
    for chord in saved.iter().filter_map(|binding| parse(binding).ok()) {
        if !chords.contains(&chord) {
            chords.push(chord);
        }
    }
    chords
}

fn active(settings: &AppSettings, command: Command) -> Vec<Chord> {
    let mut chords = row(settings, command);
    chords.retain(|chord| owner(settings, *chord) == Some(command));
    chords
}

/// The character keys by `KeyboardEvent.code`, alongside what each types on a
/// US layout without and with Shift.
#[rustfmt::skip]
const CHARACTER_KEYS: [&str; 47] = [
    "KeyA", "KeyB", "KeyC", "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI", "KeyJ", "KeyK", "KeyL",
    "KeyM", "KeyN", "KeyO", "KeyP", "KeyQ", "KeyR", "KeyS", "KeyT", "KeyU", "KeyV", "KeyW", "KeyX",
    "KeyY", "KeyZ",
    "Digit0", "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8", "Digit9",
    "Comma", "Period", "Slash", "Semicolon", "Quote", "BracketLeft", "BracketRight", "Backslash",
    "Minus", "Equal", "Backquote",
];
const PLAIN: &str = "abcdefghijklmnopqrstuvwxyz0123456789,./;'[]\\-=`";
const SHIFTED: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ)!@#$%^&*(<>?:\"{}|_+~";

/// The named keys by `KeyboardEvent.key`, with their labels.
const NAMED_KEYS: [(&str, &str); 23] = [
    ("Delete", "Delete"),
    ("Backspace", "Backspace"),
    ("Insert", "Insert"),
    ("Home", "Home"),
    ("End", "End"),
    ("PageUp", "Page Up"),
    ("PageDown", "Page Down"),
    ("ArrowLeft", "Left"),
    ("ArrowRight", "Right"),
    ("ArrowUp", "Up"),
    ("ArrowDown", "Down"),
    ("F1", "F1"),
    ("F2", "F2"),
    ("F3", "F3"),
    ("F4", "F4"),
    ("F5", "F5"),
    ("F6", "F6"),
    ("F7", "F7"),
    ("F8", "F8"),
    ("F9", "F9"),
    ("F10", "F10"),
    ("F11", "F11"),
    ("F12", "F12"),
];

const UNSUPPORTED_KEY: &str = "That key cannot be used as a shortcut.";
const UNSUPPORTED_MODIFIER: &str = "Shortcuts can only use Ctrl and Shift.";
const NEEDS_CTRL: &str = "Hold Ctrl with that key.";
const NO_MODIFIERS: &str = "That key only works without Ctrl or Shift.";

fn character_index(key: &str) -> Option<usize> {
    CHARACTER_KEYS.iter().position(|code| *code == key)
}

/// The key that types `typed`. A plus without Shift comes from the number pad
/// or a layout with its own plus key, and means the same as the US one.
fn character_key(typed: char, shift: bool) -> Option<&'static str> {
    let find = |characters: &str, c| characters.chars().position(|other| other == c);
    let index = find(PLAIN, typed.to_ascii_lowercase()).or_else(|| {
        (shift || typed == '+')
            .then(|| find(SHIFTED, typed))
            .flatten()
    })?;
    Some(CHARACTER_KEYS[index])
}

fn named_key(name: &str) -> Option<&'static str> {
    NAMED_KEYS
        .iter()
        .map(|(key, _)| *key)
        .find(|key| *key == name)
}

/// Applies the rules shared by saved and pressed shortcuts.
fn chord(key: &'static str, modifier: u32) -> Result<Chord, &'static str> {
    if modifier & !CTRL_SHIFT != 0 {
        return Err(UNSUPPORTED_MODIFIER);
    }
    match (character_index(key).is_some(), modifier) {
        (true, modifier) if modifier & CTRL == 0 => Err(NEEDS_CTRL),
        (false, modifier) if modifier != 0 => Err(NO_MODIFIERS),
        _ => Ok(Chord { key, modifier }),
    }
}

/// Reads a saved shortcut. The schema lets hand-written files name a character
/// key by what it types, so `key: "z"` is accepted for `code: "KeyZ"`.
fn parse(binding: &KeyBinding) -> Result<Chord, &'static str> {
    let key = match (binding.code.as_deref(), binding.key.as_deref()) {
        (Some(code), None) => character_index(code)
            .map(|index| CHARACTER_KEYS[index])
            .or_else(|| named_key(code)),
        (None, Some(key)) => named_key(key).or_else(|| {
            let mut characters = key.chars();
            let typed = characters.next()?;
            characters.next().is_none().then_some(())?;
            character_key(typed, false)
        }),
        _ => None,
    }
    .ok_or(UNSUPPORTED_KEY)?;

    let modifier = binding.modifier.unwrap_or(0);
    let shift = modifier & KEYBINDING_MOD_SHIFT != 0;
    match binding.shift {
        Some(explicit) if binding.modifier.is_some() && explicit != shift => {
            Err(UNSUPPORTED_MODIFIER)
        }
        Some(true) => chord(key, modifier | KEYBINDING_MOD_SHIFT),
        _ => chord(key, modifier),
    }
}

/// Reads a key press.
fn pressed(event: &KeyEvent, physical: Option<PhysicalKeyCode>) -> Result<Chord, &'static str> {
    let mods = event.mods;
    let typed = match &event.key {
        Key::Command(c) => Some(*c),
        Key::Text(text) => {
            let mut characters = text.chars();
            characters.next().filter(|_| characters.next().is_none())
        }
        _ => None,
    };
    let key = match (&event.key, typed) {
        (_, Some(typed)) => physical
            .and_then(rune::dom_code)
            .and_then(character_index)
            .map(|index| CHARACTER_KEYS[index])
            .or_else(|| character_key(typed, mods.shift)),
        (Key::Delete, _) => Some("Delete"),
        (Key::Backspace, _) => Some("Backspace"),
        (Key::Insert, _) => Some("Insert"),
        (Key::Home, _) => Some("Home"),
        (Key::End, _) => Some("End"),
        (Key::PageUp, _) => Some("PageUp"),
        (Key::PageDown, _) => Some("PageDown"),
        (Key::Left, _) => Some("ArrowLeft"),
        (Key::Right, _) => Some("ArrowRight"),
        (Key::Up, _) => Some("ArrowUp"),
        (Key::Down, _) => Some("ArrowDown"),
        (Key::Function(number), _) => named_key(&format!("F{number}")),
        _ => None,
    }
    .ok_or(UNSUPPORTED_KEY)?;

    let mut modifier = 0;
    if mods.alt || mods.logo {
        modifier |= KEYBINDING_MOD_ALL & !CTRL_SHIFT;
    }
    // Rune reports Ctrl as both on Windows, and scripted events set only `cmd`.
    if mods.ctrl || mods.cmd {
        modifier |= CTRL;
    }
    if mods.shift {
        modifier |= KEYBINDING_MOD_SHIFT;
    }
    chord(key, modifier)
}

fn binding(chord: Chord) -> KeyBinding {
    let character = character_index(chord.key).is_some();
    KeyBinding {
        code: character.then(|| chord.key.to_owned()),
        key: (!character).then(|| chord.key.to_owned()),
        modifier: Some(chord.modifier),
        shift: None,
    }
}

impl Chord {
    fn text(self, ctrl: &str, shift: &str, key: &str) -> String {
        let mut text = String::new();
        if self.modifier & CTRL != 0 {
            text.push_str(ctrl);
        }
        if self.modifier & KEYBINDING_MOD_SHIFT != 0 {
            text.push_str(shift);
        }
        text.push_str(key);
        text
    }
}

fn key_label(key: &'static str) -> &'static str {
    if let Some(letter) = key.strip_prefix("Key") {
        return letter;
    }
    if let Some(index) = character_index(key) {
        return &PLAIN[index..=index];
    }
    NAMED_KEYS
        .iter()
        .find(|(name, _)| *name == key)
        .map_or(key, |(_, label)| label)
}

fn key_name(key: &'static str) -> String {
    match key {
        "BracketLeft" => "left bracket".to_owned(),
        "BracketRight" => "right bracket".to_owned(),
        "Equal" => "equals".to_owned(),
        "Comma" | "Period" | "Slash" | "Semicolon" | "Quote" | "Backslash" | "Minus"
        | "Backquote" => key.to_lowercase(),
        "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" => {
            format!("{} arrow", key_label(key).to_lowercase())
        }
        _ => key_label(key).to_lowercase(),
    }
}

fn raw_key(binding: &KeyBinding) -> String {
    let key = binding.code.as_ref().or(binding.key.as_ref());
    key.cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{
        validate_settings, KEYBINDING_MOD_ALT, KEYBINDING_MOD_META, KEYBINDING_TOKEN_MAX_LEN,
    };
    use rune::{Modifier, Mods};
    use std::collections::HashSet;

    const NONE: Mods = Mods::NONE;
    const SHIFT: Mods = Mods::SHIFT;
    /// Ctrl as Rune reports it on Windows.
    const CTRL_HELD: Mods = Mods {
        cmd: true,
        ctrl: true,
        ..Mods::NONE
    };
    const CTRL_SHIFT_HELD: Mods = Mods {
        shift: true,
        ..CTRL_HELD
    };

    fn event(key: Key, mods: Mods) -> KeyEvent {
        KeyEvent { key, mods }
    }

    fn press(c: char, mods: Mods) -> KeyEvent {
        event(Key::Command(c), mods)
    }

    fn code(code: &str, modifier: u32) -> KeyBinding {
        KeyBinding {
            code: Some(code.into()),
            key: None,
            modifier: Some(modifier),
            shift: None,
        }
    }

    fn key(key: &str, modifier: u32) -> KeyBinding {
        KeyBinding {
            code: None,
            key: Some(key.into()),
            modifier: Some(modifier),
            shift: None,
        }
    }

    fn settings(rows: &[(&str, &[KeyBinding])]) -> AppSettings {
        AppSettings {
            keybindings: rows
                .iter()
                .map(|(id, row)| (id.to_string(), row.to_vec()))
                .collect(),
            ..AppSettings::default()
        }
    }

    #[test]
    fn table_follows_the_enum_and_has_no_repeats() {
        let mut ids = HashSet::new();
        for (index, spec) in SPECS.iter().enumerate() {
            assert_eq!(spec.command as usize, index, "{}", spec.id);
            assert!(ids.insert(spec.id), "{} repeats", spec.id);
        }
        assert_eq!(Command::Help as usize + 1, SPECS.len());
        let grouped: Vec<_> = Group::ALL.into_iter().flat_map(Group::commands).collect();
        assert_eq!(grouped, Command::all().collect::<Vec<_>>());
    }

    #[test]
    fn defaults_are_valid_unique_and_savable() {
        let mut every = AppSettings::default();
        for command in Command::all() {
            let row = bindings(&every, command);
            assert_eq!(row.len(), command.spec().defaults.len(), "{command:?}");
            assert!(!row.is_empty() && row.len() <= KEYBINDINGS_PER_COMMAND_MAX);
            assert!(shadowed(&every, command).is_empty(), "{command:?}");
            assert!(!is_modified(&every, command));
        }
        // Written out in full, the backend accepts them as well.
        for command in Command::all() {
            let row = bindings(&every, command);
            every.keybindings.insert(command.id().into(), row);
        }
        validate_settings(&every).unwrap();
        assert!(!Command::all().any(|command| is_modified(&every, command)));
    }

    #[test]
    fn key_tables_line_up() {
        assert_eq!(PLAIN.len(), CHARACTER_KEYS.len());
        assert_eq!(SHIFTED.len(), CHARACTER_KEYS.len());
        assert!(PLAIN.is_ascii() && SHIFTED.is_ascii());
        for (index, code) in CHARACTER_KEYS.iter().enumerate() {
            assert!(code.len() <= KEYBINDING_TOKEN_MAX_LEN);
            let plain = PLAIN.as_bytes()[index] as char;
            let shifted = SHIFTED.as_bytes()[index] as char;
            assert_eq!(character_key(plain, false), Some(*code));
            assert_eq!(character_key(shifted, true), Some(*code));
        }
    }

    #[test]
    fn earlier_defaults_still_work() {
        let settings = AppSettings::default();
        for (event, command) in [
            (press('z', CTRL_HELD), Command::Undo),
            (press('z', CTRL_SHIFT_HELD), Command::Redo),
            (press('y', CTRL_HELD), Command::Redo),
            (press('c', CTRL_HELD), Command::Copy),
            (press('x', CTRL_HELD), Command::Cut),
            (press('v', CTRL_HELD), Command::Paste),
            (press('d', CTRL_HELD), Command::Duplicate),
            (event(Key::Delete, NONE), Command::Delete),
            (event(Key::Backspace, NONE), Command::Delete),
            (press('a', CTRL_HELD), Command::SelectAll),
            (press('s', CTRL_HELD), Command::Save),
            (press('0', CTRL_HELD), Command::Fit),
            (press(')', CTRL_SHIFT_HELD), Command::ResetZoom),
            (press('b', CTRL_HELD), Command::Bypass),
            (press('f', CTRL_HELD), Command::FindPlugin),
            (press('m', CTRL_HELD), Command::Minimap),
            (press('e', CTRL_HELD), Command::ConfigureParameters),
            (press('e', CTRL_SHIFT_HELD), Command::Editor),
            (press(',', CTRL_HELD), Command::Settings),
            (press('i', CTRL_SHIFT_HELD), Command::Input),
            (press('o', CTRL_SHIFT_HELD), Command::Output),
            (press('d', CTRL_SHIFT_HELD), Command::Theme),
            (press('n', CTRL_SHIFT_HELD), Command::ClearGraph),
            (event(Key::Left, NONE), Command::NudgeLeft),
            (event(Key::Right, NONE), Command::NudgeRight),
            (event(Key::Up, NONE), Command::NudgeUp),
            (event(Key::Down, NONE), Command::NudgeDown),
            (event(Key::Function(2), NONE), Command::Rename),
            (event(Key::PageUp, NONE), Command::PreviousParameterPage),
            (event(Key::PageDown, NONE), Command::NextParameterPage),
        ] {
            assert_eq!(resolve(&settings, &event), Some(command), "{event:?}");
        }
    }

    #[test]
    fn new_defaults_resolve() {
        let settings = AppSettings::default();
        for (event, command) in [
            (press('s', CTRL_SHIFT_HELD), Command::SaveAs),
            (press('o', CTRL_HELD), Command::Open),
            (press('n', CTRL_HELD), Command::New),
            (event(Key::Insert, NONE), Command::Insert),
            (press('a', CTRL_SHIFT_HELD), Command::Insert),
            (press('k', CTRL_SHIFT_HELD), Command::Midi),
            (press('l', CTRL_HELD), Command::Connect),
            (press('m', CTRL_SHIFT_HELD), Command::Mute),
            (press('=', CTRL_HELD), Command::ZoomIn),
            (press('+', CTRL_SHIFT_HELD), Command::ZoomIn),
            (press('+', CTRL_HELD), Command::ZoomIn),
            (press('-', CTRL_HELD), Command::ZoomOut),
            (press('l', CTRL_SHIFT_HELD), Command::AutoLayout),
            (press('p', CTRL_SHIFT_HELD), Command::ToggleAudio),
            (press('.', CTRL_HELD), Command::Panic),
            (press('<', CTRL_SHIFT_HELD), Command::Devices),
            (event(Key::Function(1), NONE), Command::Help),
        ] {
            assert_eq!(resolve(&settings, &event), Some(command), "{event:?}");
        }
    }

    #[test]
    fn modifiers_must_match_exactly() {
        let settings = AppSettings::default();
        let alt = Mods {
            alt: true,
            ..CTRL_HELD
        };
        let logo = Mods {
            logo: true,
            ..CTRL_HELD
        };
        for event in [
            press('z', alt),
            press('z', logo),
            event(Key::Text("@".into()), alt),
            event(Key::Text("z".into()), NONE),
            event(Key::Text("Z".into()), SHIFT),
            event(Key::Delete, CTRL_HELD),
            event(Key::Insert, SHIFT),
            event(Key::Left, SHIFT),
            event(Key::Escape, NONE),
            event(Key::Enter, CTRL_HELD),
        ] {
            assert_eq!(resolve(&settings, &event), None, "{event:?}");
        }
        // A scripted event sets only the primary modifier.
        assert_eq!(
            resolve(&settings, &press('z', Mods::CMD)),
            Some(Command::Undo)
        );
    }

    #[test]
    fn physical_position_decides_character_keys() {
        let settings = AppSettings::default();
        let at = |event: KeyEvent, key| resolve_at(&settings, &event, Some(key));
        // German: the key in the US Z position types "y".
        assert_eq!(
            at(press('y', CTRL_HELD), PhysicalKeyCode::KeyZ),
            Some(Command::Undo)
        );
        // German: Shift+0 types "=".
        assert_eq!(
            at(press('=', CTRL_SHIFT_HELD), PhysicalKeyCode::Digit0),
            Some(Command::ResetZoom)
        );
        // The number pad has no position of its own here.
        assert_eq!(
            at(press('0', CTRL_HELD), PhysicalKeyCode::Numpad0),
            Some(Command::Fit)
        );
        // Named keys go by meaning: this is Delete with Num Lock off.
        assert_eq!(
            at(event(Key::Delete, NONE), PhysicalKeyCode::NumpadDecimal),
            Some(Command::Delete)
        );
    }

    #[test]
    fn overrides_replace_defaults_and_empty_rows_unbind() {
        let settings = settings(&[("undo", &[code("KeyU", CTRL)]), ("redo", &[])]);
        assert_eq!(
            resolve(&settings, &press('u', CTRL_HELD)),
            Some(Command::Undo)
        );
        assert_eq!(resolve(&settings, &press('z', CTRL_HELD)), None);
        assert_eq!(resolve(&settings, &press('y', CTRL_HELD)), None);
        assert!(bindings(&settings, Command::Redo).is_empty());
        assert_eq!(hint(&settings, Command::Redo), None);
        assert!(is_modified(&settings, Command::Redo));
        assert!(!is_modified(&settings, Command::Save));
    }

    #[test]
    fn an_override_beats_another_commands_default() {
        // Free to assign before "new preset" had a shortcut.
        let settings = settings(&[("undo", &[code("KeyN", CTRL)])]);
        assert_eq!(
            resolve(&settings, &press('n', CTRL_HELD)),
            Some(Command::Undo)
        );
        assert!(bindings(&settings, Command::New).is_empty());
        assert_eq!(
            shadowed(&settings, Command::New),
            [(code("KeyN", CTRL), Command::Undo)]
        );
        assert!(!is_modified(&settings, Command::New));
    }

    #[test]
    fn unusable_entries_are_skipped_without_restoring_defaults() {
        let both = KeyBinding {
            key: Some("z".into()),
            ..code("KeyZ", CTRL)
        };
        let contradiction = KeyBinding {
            shift: Some(true),
            ..code("KeyZ", CTRL)
        };
        for bad in [
            both,
            contradiction,
            code("KeyZ", 0),
            code("KeyZ", KEYBINDING_MOD_SHIFT),
            code("KeyZ", CTRL | KEYBINDING_MOD_ALT),
            code("KeyZ", CTRL | KEYBINDING_MOD_META),
            code("Space", CTRL),
            key("Enter", 0),
            key("Delete", CTRL),
        ] {
            let settings = settings(&[("undo", &[bad.clone(), code("KeyU", CTRL)])]);
            assert_eq!(
                bindings(&settings, Command::Undo),
                [code("KeyU", CTRL)],
                "{bad:?}"
            );
            assert_eq!(resolve(&settings, &press('z', CTRL_HELD)), None, "{bad:?}");
        }
    }

    #[test]
    fn hand_written_forms_are_understood() {
        let shift_flag = KeyBinding {
            code: None,
            key: Some("Z".into()),
            modifier: Some(CTRL_SHIFT),
            shift: Some(true),
        };
        let settings = settings(&[
            ("undo", &[key("u", CTRL)]),
            ("redo", &[shift_flag]),
            ("rename-selection", &[code("F3", 0)]),
        ]);
        assert_eq!(bindings(&settings, Command::Undo), [code("KeyU", CTRL)]);
        assert_eq!(
            resolve(&settings, &press('z', CTRL_SHIFT_HELD)),
            Some(Command::Redo)
        );
        assert_eq!(
            resolve(&settings, &event(Key::Function(3), NONE)),
            Some(Command::Rename)
        );
    }

    #[test]
    fn capture_reports_what_was_pressed() {
        let shift = Modifier::ShiftLeft;
        let modifier = Key::Modifier {
            modifier: shift,
            pressed: true,
        };
        assert_eq!(capture(&event(modifier, SHIFT), None), Capture::Waiting);
        assert_eq!(capture(&event(Key::Escape, NONE), None), Capture::Cancelled);
        assert_eq!(capture(&event(Key::Tab, SHIFT), None), Capture::Cancelled);
        assert_eq!(
            capture(&press(')', CTRL_SHIFT_HELD), None),
            Capture::Captured(code("Digit0", CTRL_SHIFT))
        );
        assert_eq!(
            capture(&press('y', CTRL_HELD), Some(PhysicalKeyCode::KeyZ)),
            Capture::Captured(code("KeyZ", CTRL))
        );
        assert_eq!(
            capture(&event(Key::Function(5), NONE), None),
            Capture::Captured(key("F5", 0))
        );
        for (event, reason) in [
            (event(Key::Text("q".into()), NONE), NEEDS_CTRL),
            (event(Key::Left, CTRL_HELD), NO_MODIFIERS),
            (event(Key::Text(" ".into()), CTRL_HELD), UNSUPPORTED_KEY),
            (event(Key::Function(13), NONE), UNSUPPORTED_KEY),
            (press('q', Mods::ALT), UNSUPPORTED_MODIFIER),
        ] {
            assert_eq!(capture(&event, None), Capture::Rejected(reason));
        }
    }

    #[test]
    fn assign_replaces_adds_and_reports_conflicts() {
        let mut settings = AppSettings::default();
        let free = code("KeyU", CTRL);
        assert_eq!(
            assign(&mut settings, Command::Undo, 0, &code("KeyS", CTRL)),
            Err(AssignError::Taken(Command::Save))
        );
        assert_eq!(
            assign(&mut settings, Command::Redo, 1, &code("KeyZ", CTRL_SHIFT)),
            Err(AssignError::Duplicate)
        );
        assert_eq!(
            assign(&mut settings, Command::Redo, 2, &free),
            Err(AssignError::Full)
        );
        assert_eq!(
            assign(&mut settings, Command::Undo, 0, &key("Enter", 0)),
            Err(AssignError::Invalid(UNSUPPORTED_KEY))
        );
        assert!(settings.keybindings.is_empty());

        assign(&mut settings, Command::Undo, 1, &free).unwrap();
        assert_eq!(
            bindings(&settings, Command::Undo),
            [code("KeyZ", CTRL), free.clone()]
        );
        assert_eq!(
            conflict(&settings, Command::Save, &free),
            Some(Command::Undo)
        );
        assert_eq!(conflict(&settings, Command::Undo, &free), None);
        validate_settings(&settings).unwrap();
    }

    /// Two commands with the same shortcut would keep all settings from being saved.
    #[test]
    fn a_shortcut_of_a_command_that_this_version_does_not_know_is_refused() {
        let id = "command-of-a-newer-version";
        // The second one is a default of Redo. That is not in the file before Redo gets
        // another one.
        let theirs = [code("KeyU", CTRL), code("KeyY", CTRL)];
        let mut settings = settings(&[(id, &theirs)]);
        assert_eq!(bindings(&settings, Command::Redo)[1], theirs[1]);
        let (before, free) = (settings.keybindings.clone(), code("KeyJ", CTRL));
        for (command, wanted, unknown) in [
            (Command::Undo, &theirs[0], &theirs[0]),
            (Command::Redo, &free, &theirs[1]),
        ] {
            let error = assign(&mut settings, command, 0, wanted).unwrap_err();
            assert_eq!(error, AssignError::Unknown(unknown.clone()));
            assert!(error.to_string().contains(&label(unknown)), "{error}");
            assert_eq!(settings.keybindings, before);
        }

        assign(&mut settings, Command::Redo, 1, &free).unwrap();
        validate_settings(&settings).unwrap();
        assert_eq!(settings.keybindings.get(id), before.get(id));
    }

    #[test]
    fn restoring_the_default_by_hand_drops_the_override() {
        let mut settings = AppSettings::default();
        assign(&mut settings, Command::Undo, 0, &code("KeyU", CTRL)).unwrap();
        assert!(is_modified(&settings, Command::Undo));
        assign(&mut settings, Command::Undo, 0, &code("KeyZ", CTRL)).unwrap();
        assert!(settings.keybindings.is_empty());
    }

    #[test]
    fn a_cleared_shortcut_can_move_and_reset_leaves_it_there() {
        let mut settings = AppSettings::default();
        let save = code("KeyS", CTRL);
        clear(&mut settings, Command::Save);
        assign(&mut settings, Command::Undo, 0, &save).unwrap();
        validate_settings(&settings).unwrap();

        reset(&mut settings, Command::Save);
        assert_eq!(
            resolve(&settings, &press('s', CTRL_HELD)),
            Some(Command::Undo)
        );
        assert_eq!(
            shadowed(&settings, Command::Save),
            [(save.clone(), Command::Undo)]
        );
        validate_settings(&settings).unwrap();

        reset(&mut settings, Command::Undo);
        assert_eq!(bindings(&settings, Command::Save), [save]);

        clear(&mut settings, Command::Help);
        reset_all(&mut settings);
        assert!(settings.keybindings.is_empty());
    }

    #[test]
    fn labels_read_well_on_screen_and_aloud() {
        for (binding, shown, spoken) in [
            (code("KeyZ", CTRL_SHIFT), "Ctrl+Shift+Z", "control shift z"),
            (code("Digit0", CTRL), "Ctrl+0", "control 0"),
            (code("Comma", CTRL), "Ctrl+,", "control comma"),
            (code("Equal", CTRL), "Ctrl+=", "control equals"),
            (key("ArrowLeft", 0), "Left", "left arrow"),
            (key("PageUp", 0), "Page Up", "page up"),
            (key("F1", 0), "F1", "f1"),
            (key("MediaPlay", 0), "MediaPlay", "MediaPlay"),
        ] {
            assert_eq!(label(&binding), shown);
            assert_eq!(spoken_label(&binding), spoken);
        }
        let settings = AppSettings::default();
        assert_eq!(
            hint(&settings, Command::Redo).as_deref(),
            Some("Ctrl+Shift+Z")
        );
        assert_eq!(
            AssignError::Taken(Command::Save).to_string(),
            "Save preset already uses that shortcut. Unbind it there first, or press another."
        );
    }
}
