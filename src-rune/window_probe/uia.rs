//! A real UI Automation client, the interface Narrator and automation tools use, for the probe's
//! own window only. It reads and never acts: no invoke, no new values, no focus and no input.
//!
//! A call into another thread's window can block, so the client has its own thread in the
//! contained child, apart from Rune's thread, which has to answer it. The probe waits for the
//! client up to a limit only, and a stuck call ends with the child.
use super::{object_name, receives_input, until, GetThreadDesktop, Window, STEP};
use serde_json::{json, Value};
use std::{
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::{
    core::{Result as ComResult, BSTR},
    Win32::{
        Foundation::RECT,
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
                COINIT_MULTITHREADED,
            },
            Threading::GetCurrentThreadId,
        },
        UI::Accessibility::{
            CUIAutomation8, ExpandCollapseState_Collapsed, HeadingLevel_None, IUIAutomation2,
            IUIAutomationCacheRequest, IUIAutomationCondition, IUIAutomationElement,
            IUIAutomationRangeValuePattern, IUIAutomationValuePattern, IUIAutomationWindowPattern,
            ToggleState_On, TreeScope_Descendants, UIA_AcceleratorKeyPropertyId,
            UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ButtonControlTypeId,
            UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId,
            UIA_EditControlTypeId, UIA_ExpandCollapseExpandCollapseStatePropertyId,
            UIA_FrameworkIdPropertyId, UIA_FullDescriptionPropertyId,
            UIA_HasKeyboardFocusPropertyId, UIA_HeadingLevelPropertyId, UIA_HelpTextPropertyId,
            UIA_HyperlinkControlTypeId, UIA_IsEnabledPropertyId,
            UIA_IsExpandCollapsePatternAvailablePropertyId, UIA_IsKeyboardFocusablePropertyId,
            UIA_IsOffscreenPropertyId, UIA_IsTogglePatternAvailablePropertyId,
            UIA_IsValuePatternAvailablePropertyId, UIA_MenuControlTypeId,
            UIA_MenuItemControlTypeId, UIA_NamePropertyId, UIA_RadioButtonControlTypeId,
            UIA_RangeValuePatternId, UIA_SliderControlTypeId, UIA_TabItemControlTypeId,
            UIA_TextControlTypeId, UIA_ToggleToggleStatePropertyId, UIA_ValuePatternId,
            UIA_ValueValuePropertyId, UIA_WindowControlTypeId, UIA_WindowPatternId,
            UIA_CONTROLTYPE_ID, UIA_PROPERTY_ID,
        },
    },
};

/// Rune builds its tree after the first request, so the first answers are incomplete.
const TREE: Duration = Duration::from_secs(8);
/// For the request that is still running when the time for a tree is up.
const GRACE: Duration = Duration::from_secs(4);
/// The limit of one UI Automation request, which is 20 seconds by default.
const REQUEST: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_millis(50);
/// What Rune's own elements report. The generic element Windows makes for any window does not,
/// and neither does the empty root Rune answers with before its tree is ready.
const RUNE: &str = "Rune";

/// Controls people operate, each of which needs a name.
const CONTROLS: [UIA_CONTROLTYPE_ID; 9] = [
    UIA_ButtonControlTypeId,
    UIA_CheckBoxControlTypeId,
    UIA_ComboBoxControlTypeId,
    UIA_EditControlTypeId,
    UIA_HyperlinkControlTypeId,
    UIA_MenuItemControlTypeId,
    UIA_RadioButtonControlTypeId,
    UIA_SliderControlTypeId,
    UIA_TabItemControlTypeId,
];
/// Buttons the main window shows at every size. A dialog has to hide them.
const BUTTONS: [(&str, &str); 3] = [
    ("save", "Save preset"),
    ("settings", "Settings"),
    ("close", "Close window"),
];
const GAIN: &str = "master-level";

// ---- The probe's side ----

type Check = Box<dyn Fn(&[Node]) -> Result<Value, String> + Send>;

struct Ask {
    window: Window,
    check: Check,
    until: Instant,
}

pub(super) struct Client {
    asks: Sender<Ask>,
    answers: Receiver<Result<Value, String>>,
    thread: JoinHandle<()>,
}

impl Client {
    pub(super) fn start(desktop: &str) -> Result<Self, String> {
        let (asks, inbox) = mpsc::channel::<Ask>();
        let (outbox, answers) = mpsc::channel();
        let desktop = desktop.to_owned();
        let thread = thread::Builder::new()
            .name("window-probe-uia".into())
            .spawn(move || match Session::open(desktop) {
                Ok(session) => {
                    let _ = outbox.send(Ok(Value::Null));
                    for ask in inbox {
                        let _ = outbox.send(session.wait(&ask));
                    }
                }
                Err(error) => {
                    let _ = outbox.send(Err(error));
                }
            })
            .map_err(|e| format!("start the client thread: {e}"))?;
        let client = Self {
            asks,
            answers,
            thread,
        };
        client.answer(TREE)?;
        Ok(client)
    }

    /// Reads the tree until it passes `check`, and returns what `check` found.
    pub(super) fn check(
        &self,
        window: &Window,
        check: impl Fn(&[Node]) -> Result<Value, String> + Send + 'static,
    ) -> Result<Value, String> {
        let ask = Ask {
            window: *window,
            check: Box::new(check),
            until: Instant::now() + TREE,
        };
        self.asks
            .send(ask)
            .map_err(|_| "the client has already ended".to_string())?;
        self.answer(TREE + GRACE)
    }

    fn answer(&self, limit: Duration) -> Result<Value, String> {
        match self.answers.recv_timeout(limit) {
            Ok(answer) => answer,
            Err(RecvTimeoutError::Timeout) => Err(format!(
                "the client gave no answer within {} seconds",
                limit.as_secs()
            )),
            Err(RecvTimeoutError::Disconnected) => {
                Err("the client ended early; see the log".into())
            }
        }
    }

    /// Lets go of UI Automation while Rune can still answer it.
    pub(super) fn finish(self) -> Result<(), String> {
        let Self { asks, thread, .. } = self;
        drop(asks);
        until("the UI Automation client has ended", STEP, || {
            thread.is_finished()
        })
    }
}

// ---- The client's thread ----

/// Fields drop in this order: every COM object has to go before its apartment.
struct Session {
    automation: IUIAutomation2,
    nodes: IUIAutomationCondition,
    fields: IUIAutomationCacheRequest,
    _apartment: Apartment,
    desktop: String,
}

struct Apartment;

impl Apartment {
    fn enter() -> Result<Self, String> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|e| format!("start COM: {e}"))?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

impl Session {
    fn open(desktop: String) -> Result<Self, String> {
        // Checked first, because UI Automation works on the desktop of the thread that uses it.
        let current = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
        if object_name(current)? != desktop || receives_input(current)? {
            return Err("the client is not on the private desktop".into());
        }
        let apartment = Apartment::enter()?;
        let (automation, nodes, fields) =
            connect().map_err(|e| format!("start UI Automation: {e}"))?;
        Ok(Self {
            automation,
            nodes,
            fields,
            _apartment: apartment,
            desktop,
        })
    }

    fn wait(&self, ask: &Ask) -> Result<Value, String> {
        if ask.window.desktop()? != self.desktop {
            return Err("the window is not on the private desktop".into());
        }
        loop {
            let error: String = match self.read(&ask.window) {
                Ok(nodes) if nodes.is_empty() => "Rune has not published any element".into(),
                Ok(nodes) => match (ask.check)(&nodes) {
                    Ok(facts) => return Ok(facts),
                    Err(error) => error,
                },
                Err(error) => format!("read the tree: {error}"),
            };
            if Instant::now() >= ask.until {
                return Err(error);
            }
            thread::sleep(RETRY);
        }
    }

    /// Starts from the window's handle and only goes down, so it never reaches another window.
    fn read(&self, window: &Window) -> ComResult<Vec<Node>> {
        let mut nodes = Vec::new();
        unsafe {
            let root = self.automation.ElementFromHandle(window.hwnd())?;
            let found = root.FindAllBuildCache(TreeScope_Descendants, &self.nodes, &self.fields)?;
            for index in 0..found.Length()? {
                let element = found.GetElement(index)?;
                if element.CachedFrameworkId()? == RUNE {
                    nodes.push(Node::read(&element)?);
                }
            }
        }
        Ok(nodes)
    }
}

fn connect() -> ComResult<(
    IUIAutomation2,
    IUIAutomationCondition,
    IUIAutomationCacheRequest,
)> {
    let limit = REQUEST.as_millis() as u32;
    unsafe {
        let automation: IUIAutomation2 =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        automation.SetAutoSetFocus(false)?;
        automation.SetConnectionTimeout(limit)?;
        automation.SetTransactionTimeout(limit)?;
        let nodes = automation.ControlViewCondition()?;
        let fields = automation.CreateCacheRequest()?;
        for property in [
            UIA_AcceleratorKeyPropertyId,
            UIA_AutomationIdPropertyId,
            UIA_BoundingRectanglePropertyId,
            UIA_ControlTypePropertyId,
            UIA_ExpandCollapseExpandCollapseStatePropertyId,
            UIA_FrameworkIdPropertyId,
            UIA_FullDescriptionPropertyId,
            UIA_HasKeyboardFocusPropertyId,
            UIA_HeadingLevelPropertyId,
            UIA_HelpTextPropertyId,
            UIA_IsEnabledPropertyId,
            UIA_IsExpandCollapsePatternAvailablePropertyId,
            UIA_IsKeyboardFocusablePropertyId,
            UIA_IsOffscreenPropertyId,
            UIA_IsTogglePatternAvailablePropertyId,
            UIA_IsValuePatternAvailablePropertyId,
            UIA_NamePropertyId,
            UIA_ToggleToggleStatePropertyId,
            UIA_ValueValuePropertyId,
        ] {
            fields.AddProperty(property)?;
        }
        Ok((automation, nodes, fields))
    }
}

/// UI Automation answers with nothing, not with an error, for a pattern an element lacks.
fn supported<T>(pattern: ComResult<T>) -> ComResult<Option<T>> {
    match pattern {
        Ok(pattern) => Ok(Some(pattern)),
        Err(error) if error.code().is_ok() => Ok(None),
        Err(error) => Err(error),
    }
}

/// What a client learns about one element. Plain data, so that no COM object outlives a read.
pub(super) struct Node {
    /// The key of the Rune element.
    id: String,
    name: String,
    /// `None` for an element without a value, such as a plain text.
    value: Option<String>,
    /// The placeholder of an empty field.
    help: String,
    /// What `El::help` and `El::description` add to a name.
    description: String,
    kind: UIA_CONTROLTYPE_ID,
    /// From 1. There is no control type for a heading: it is a text with a level.
    heading: Option<i32>,
    enabled: bool,
    focusable: bool,
    focused: bool,
    offscreen: bool,
    area: RECT,
    /// The shortcut of a menu item.
    shortcut: String,
    /// Whether it is on, for what is on or off.
    on: Option<bool>,
    /// Whether what it opens is open, for what opens something.
    open: Option<bool>,
    /// For sliders.
    range: Option<Range>,
    /// For dialogs.
    modal: Option<bool>,
}

struct Range {
    value: f64,
    min: f64,
    max: f64,
    step: f64,
    read_only: bool,
    /// The value as a screen reader says it.
    text: String,
}

impl Node {
    fn read(element: &IUIAutomationElement) -> ComResult<Self> {
        unsafe {
            let kind = element.CachedControlType()?;
            let range = if kind == UIA_SliderControlTypeId {
                Range::read(element)?
            } else {
                None
            };
            let modal = if kind == UIA_WindowControlTypeId {
                supported(
                    element.GetCurrentPatternAs::<IUIAutomationWindowPattern>(UIA_WindowPatternId),
                )?
                .map(|window| window.CurrentIsModal())
                .transpose()?
                .map(|modal| modal.as_bool())
            } else {
                None
            };
            let read = |property: UIA_PROPERTY_ID| element.GetCachedPropertyValue(property);
            let words = |property| {
                read(property).map(|v| BSTR::try_from(&v).unwrap_or_default().to_string())
            };
            let valued = bool::try_from(&read(UIA_IsValuePatternAvailablePropertyId)?)?;
            let state = |available, property| -> ComResult<Option<i32>> {
                if !bool::try_from(&read(available)?)? {
                    return Ok(None);
                }
                i32::try_from(&read(property)?).map(Some)
            };
            let level = i32::try_from(&read(UIA_HeadingLevelPropertyId)?)? - HeadingLevel_None.0;
            Ok(Self {
                id: element.CachedAutomationId()?.to_string(),
                name: element.CachedName()?.to_string(),
                value: valued
                    .then(|| words(UIA_ValueValuePropertyId))
                    .transpose()?,
                help: words(UIA_HelpTextPropertyId)?,
                description: words(UIA_FullDescriptionPropertyId)?,
                kind,
                heading: (level > 0).then_some(level),
                enabled: element.CachedIsEnabled()?.as_bool(),
                focusable: element.CachedIsKeyboardFocusable()?.as_bool(),
                focused: element.CachedHasKeyboardFocus()?.as_bool(),
                offscreen: element.CachedIsOffscreen()?.as_bool(),
                area: element.CachedBoundingRectangle()?,
                shortcut: words(UIA_AcceleratorKeyPropertyId)?,
                on: state(
                    UIA_IsTogglePatternAvailablePropertyId,
                    UIA_ToggleToggleStatePropertyId,
                )?
                .map(|state| state == ToggleState_On.0),
                open: state(
                    UIA_IsExpandCollapsePatternAvailablePropertyId,
                    UIA_ExpandCollapseExpandCollapseStatePropertyId,
                )?
                .map(|state| state != ExpandCollapseState_Collapsed.0),
                range,
                modal,
            })
        }
    }
}

impl Node {
    /// All that a screen reader can ask it, for the report.
    fn facts(&self) -> Value {
        json!({
            "id": self.id,
            "type": self.kind.0,
            "name": self.name,
            "value": self.value,
            "help": self.help,
            "description": self.description,
            "heading": self.heading,
            "shortcut": self.shortcut,
            "on": self.on,
            "open": self.open,
            "enabled": self.enabled,
            "focused": self.focused,
        })
    }
}

impl Range {
    /// Reads through the patterns themselves, as assistive technology does.
    fn read(element: &IUIAutomationElement) -> ComResult<Option<Self>> {
        unsafe {
            let Some(range) = supported(
                element
                    .GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId),
            )?
            else {
                return Ok(None);
            };
            let text = supported(
                element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId),
            )?
            .map(|value| value.CurrentValue())
            .transpose()?;
            Ok(Some(Self {
                value: range.CurrentValue()?,
                min: range.CurrentMinimum()?,
                max: range.CurrentMaximum()?,
                step: range.CurrentSmallChange()?,
                read_only: range.CurrentIsReadOnly()?.as_bool(),
                text: text.map(|text| text.to_string()).unwrap_or_default(),
            }))
        }
    }
}

// ---- What the scenes have to expose ----

/// The `editor` scene, with the first control on the effect's card.
pub(super) fn editor(nodes: &[Node]) -> Result<Value, String> {
    let mut facts = main_window(nodes, 0.)?;
    let knob = nodes
        .iter()
        .find(|node| node.id.starts_with("knob-") && node.name == "Threshold")
        .ok_or("the card has no Threshold control")?;
    let range = slider(nodes, &knob.id, "Threshold", 0.34, (0., 1.))?;
    facts["threshold"] = json!([range.value, range.text]);
    slider(nodes, "fader-in", "Input fader", 0., (-60., 12.))?;
    // It is drawn as `[ folders ]`.
    control(nodes, "folders", UIA_ButtonControlTypeId, "Folders")?;
    let search = control(
        nodes,
        "field-plugins",
        UIA_EditControlTypeId,
        "Find a plug-in",
    )?;
    if search.value.as_deref() != Some("") || search.help.is_empty() {
        return Err(format!("the empty search field is {}", search.facts()));
    }
    // The head of the section is the control that opens and closes it, and has
    // the title for its name. A heading beside it would be read twice.
    let title = control(
        nodes,
        "toggle-library",
        UIA_ButtonControlTypeId,
        "VST3 plug-ins",
    )?;
    if title.open != Some(true) {
        return Err(format!("the open section is {}", title.facts()));
    }
    let ids = [
        "run",
        "library",
        "folders",
        "field-plugins",
        "fader-in",
        "meter-in",
        "sidebar-Library",
        "plugin-list",
        "status-message",
        "engine-state",
    ];
    facts["heard"] = heard(nodes, &ids, &[title]);
    Ok(facts)
}

/// The `midi` scene, whose panel has titles and states and nothing in its lists.
pub(super) fn midi_panel(nodes: &[Node]) -> Result<Value, String> {
    let mut facts = main_window(nodes, 0.)?;
    // `mappings ————`, `[ empty ]`, `[ no device ]` and `0 / 128`.
    let texts = [
        text(nodes, "Mappings", true)?,
        text(nodes, "Empty", false)?,
        text(nodes, "MIDI: No device", false)?,
        text(nodes, "0 of 128 mappings", false)?,
    ];
    facts["heard"] = heard(nodes, &["midi-learn", "midi-panic"], &texts);
    Ok(facts)
}

/// The window at any size, without a dialog, and with this master output gain in dB.
pub(super) fn main_window(nodes: &[Node], gain: f64) -> Result<Value, String> {
    if let Some(dialog) = nodes.iter().find(|node| node.modal.is_some()) {
        return Err(format!("the dialog {:?} is still there", dialog.name));
    }
    for (id, name) in BUTTONS {
        control(nodes, id, UIA_ButtonControlTypeId, name)?;
    }
    let range = slider(nodes, GAIN, "Master output gain", gain, (-60., 12.))?;
    if range.step != 1. || range.text != format!("{gain:+.1} dB") {
        return Err(format!(
            "{GAIN} reads {:?} and moves by {}",
            range.text, range.step
        ));
    }
    let mut facts = described(nodes)?;
    facts["gain"] = json!([range.value, range.text]);
    Ok(facts)
}

/// The `devices` scene: a modal dialog, and nothing of the window behind it.
pub(super) fn devices_dialog(nodes: &[Node]) -> Result<Value, String> {
    let dialog = shown(
        nodes,
        "dialog-Devices",
        UIA_WindowControlTypeId,
        "Audio devices",
    )?;
    if dialog.modal != Some(true) {
        return Err("the dialog is not modal".into());
    }
    let (inner, outer) = (
        control(nodes, "dismiss", UIA_ButtonControlTypeId, "Close dialog")?.area,
        dialog.area,
    );
    if inner.left < outer.left
        || inner.top < outer.top
        || inner.right > outer.right
        || inner.bottom > outer.bottom
    {
        return Err("the button that closes the dialog is outside it".into());
    }
    for id in BUTTONS.iter().map(|(id, _)| *id).chain([GAIN]) {
        if nodes.iter().any(|node| node.id == id) {
            return Err(format!("{id} can still be reached behind the dialog"));
        }
    }
    // The frame of the settings has its own heading, and the page has one.
    text(nodes, "Settings", true)?;
    let title = text(nodes, "Audio device", true)?;
    control(nodes, "rescan", UIA_ButtonControlTypeId, "Rescan")?;
    // It can be below what a small window shows of the dialog.
    let reconnect = "Reconnect these devices automatically";
    let toggle = nodes.iter().find(|node| node.id == "reconnect");
    if !toggle.is_some_and(|it| it.kind == UIA_CheckBoxControlTypeId && it.name == reconnect) {
        return Err(format!("the toggle is {:?}", toggle.map(Node::facts)));
    }
    let mut facts = described(nodes)?;
    facts["modal"] = json!(dialog.name);
    let ids = [
        "dialog-Devices",
        "rescan",
        "mode-0",
        "reconnect",
        "dialog-message",
    ];
    facts["heard"] = heard(nodes, &ids, &[title]);
    Ok(facts)
}

/// The `editor` scene with the minimap shown and the menu of its board open.
pub(super) fn board_menu(nodes: &[Node]) -> Result<Value, String> {
    let menu = shown(nodes, "menu", UIA_MenuControlTypeId, "Canvas controls")?.area;
    let (item, check) = (UIA_MenuItemControlTypeId, UIA_CheckBoxControlTypeId);
    // The name, the shortcut, whether it is available, on and open.
    let lines = [
        (
            "menu-insert",
            item,
            "Find a plug-in…",
            "Ctrl+F",
            true,
            None,
            None,
        ),
        (
            "menu-more-2",
            item,
            "Add plug-in",
            "",
            true,
            None,
            Some(false),
        ),
        (
            "menu-paste",
            item,
            "Paste plug-ins",
            "Ctrl+V",
            false,
            None,
            None,
        ),
        (
            "menu-minimap",
            check,
            "Minimap",
            "Ctrl+M",
            true,
            Some(true),
            None,
        ),
        (
            "menu-clear",
            item,
            "Clear patch",
            "Ctrl+Shift+N",
            true,
            None,
            None,
        ),
    ];
    for (id, kind, name, shortcut, enabled, on, open) in lines {
        let node = nodes.iter().find(|node| node.id == id);
        let node = node.ok_or_else(|| format!("{id} is not in the menu"))?;
        let same = node.kind == kind
            && node.name == name
            && node.shortcut == shortcut
            && (node.enabled, node.on, node.open) == (enabled, on, open);
        if !same || !node.focusable || node.offscreen {
            return Err(format!("{id} is {}", node.facts()));
        }
        let area = node.area;
        let inside = area.left >= menu.left && area.right <= menu.right;
        if !inside || area.top < menu.top || area.bottom > menu.bottom {
            return Err(format!("{id} is outside the menu"));
        }
    }
    if let Some((id, _)) = BUTTONS
        .iter()
        .find(|(id, _)| nodes.iter().any(|n| n.id == *id))
    {
        return Err(format!("{id} can still be reached behind the menu"));
    }
    // The window is never the active one here, and then Rune names no focus.
    let stray = |node: &&Node| node.focused && node.id != "menu-insert";
    if let Some(node) = nodes.iter().find(stray) {
        return Err(format!("the focus is on {:?}", node.id));
    }
    let mut facts = described(nodes)?;
    let mut ids = vec!["menu"];
    ids.extend(lines.iter().map(|line| line.0));
    facts["heard"] = heard(nodes, &ids, &[]);
    Ok(facts)
}

/// What UI Automation says about these elements.
fn heard(nodes: &[Node], ids: &[&str], texts: &[&Node]) -> Value {
    let named = nodes.iter().filter(|node| ids.contains(&node.id.as_str()));
    named
        .chain(texts.iter().copied())
        .map(Node::facts)
        .collect()
}

/// A plain text with this name. A heading is one as well, with a level.
fn text<'a>(nodes: &'a [Node], name: &str, heading: bool) -> Result<&'a Node, String> {
    let mut texts = nodes.iter().filter(|it| it.kind == UIA_TextControlTypeId);
    texts
        .find(|it| it.name == name && it.heading.is_some() == heading)
        .ok_or_else(|| format!("no text is {name:?}, a heading {heading}"))
}

/// Every control says what it is, and every slider also where it stands. Nothing has the brackets,
/// slashes and dashes that are only drawn.
fn described(nodes: &[Node]) -> Result<Value, String> {
    for node in nodes {
        for words in std::iter::once(&node.name).chain(&node.value) {
            if ["[ ", " ]", "——", "//"]
                .iter()
                .any(|sign| words.contains(sign))
            {
                return Err(format!("{:?} is heard as {words:?}", node.id));
            }
        }
    }
    let (mut controls, mut sliders) = (0, 0);
    for node in nodes.iter().filter(|node| CONTROLS.contains(&node.kind)) {
        if node.name.trim().is_empty() {
            return Err(format!(
                "{:?}, of control type {}, has no name",
                node.id, node.kind.0
            ));
        }
        controls += 1;
        if node.kind == UIA_SliderControlTypeId {
            let placed = node.range.as_ref().is_some_and(|range| {
                range.min < range.max
                    && (range.min..=range.max).contains(&range.value)
                    && !range.text.trim().is_empty()
            });
            if !placed {
                return Err(format!("the slider {:?} has no usable value", node.name));
            }
            sliders += 1;
        }
    }
    Ok(json!({ "elements": nodes.len(), "controls": controls, "sliders": sliders }))
}

fn shown<'a>(
    nodes: &'a [Node],
    id: &str,
    kind: UIA_CONTROLTYPE_ID,
    name: &str,
) -> Result<&'a Node, String> {
    let mut found = nodes.iter().filter(|node| node.id == id);
    let node = match (found.next(), found.next()) {
        (Some(node), None) => node,
        (None, _) => return Err(format!("{id} is not among the {} elements", nodes.len())),
        _ => return Err(format!("{id} is there more than once")),
    };
    if node.kind != kind || node.name != name {
        return Err(format!(
            "{id} is {:?} of control type {}, expected {name:?} of {}",
            node.name, node.kind.0, kind.0
        ));
    }
    let area = node.area;
    if !node.enabled || node.offscreen || area.right <= area.left || area.bottom <= area.top {
        return Err(format!("{id} is disabled, off screen or without a size"));
    }
    Ok(node)
}

fn control<'a>(
    nodes: &'a [Node],
    id: &str,
    kind: UIA_CONTROLTYPE_ID,
    name: &str,
) -> Result<&'a Node, String> {
    let node = shown(nodes, id, kind, name)?;
    if !node.focusable {
        return Err(format!("the keyboard cannot reach {id}"));
    }
    Ok(node)
}

fn slider<'a>(
    nodes: &'a [Node],
    id: &str,
    name: &str,
    value: f64,
    (min, max): (f64, f64),
) -> Result<&'a Range, String> {
    let range = control(nodes, id, UIA_SliderControlTypeId, name)?
        .range
        .as_ref()
        .ok_or_else(|| format!("{id} has no range"))?;
    let same = |a: f64, b: f64| (a - b).abs() < 1e-4;
    if range.read_only
        || !same(range.value, value)
        || !same(range.min, min)
        || !same(range.max, max)
    {
        return Err(format!(
            "{id} is {} from {} to {}, read-only {}, expected {value} from {min} to {max}",
            range.value, range.min, range.max, range.read_only
        ));
    }
    Ok(range)
}

// These cover the rules only. They use no UI Automation, desktop or window.
#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, kind: UIA_CONTROLTYPE_ID, name: &str) -> Node {
        Node {
            id: id.into(),
            name: name.into(),
            value: None,
            help: String::new(),
            description: String::new(),
            kind,
            heading: None,
            enabled: true,
            focusable: true,
            focused: false,
            offscreen: false,
            area: RECT {
                left: 10,
                top: 10,
                right: 40,
                bottom: 40,
            },
            shortcut: String::new(),
            on: None,
            open: None,
            range: None,
            modal: None,
        }
    }

    fn at(id: &str, name: &str, (value, min, max): (f64, f64, f64), text: &str) -> Node {
        Node {
            range: Some(Range {
                value,
                min,
                max,
                step: 1.,
                read_only: false,
                text: text.into(),
            }),
            ..node(id, UIA_SliderControlTypeId, name)
        }
    }

    fn window() -> Vec<Node> {
        let mut nodes: Vec<Node> = BUTTONS
            .iter()
            .map(|(id, name)| node(id, UIA_ButtonControlTypeId, name))
            .collect();
        nodes.push(at(GAIN, "Master output gain", (0., -60., 12.), "+0.0 dB"));
        nodes.push(at("knob-a-0-0", "Threshold", (0.34, 0., 1.), "−18 dB"));
        nodes.push(at("fader-in", "Input fader", (0., -60., 12.), "+0.0 dB"));
        nodes.push(node("folders", UIA_ButtonControlTypeId, "Folders"));
        nodes.push(Node {
            value: Some(String::new()),
            help: "search...".into(),
            ..node("field-plugins", UIA_EditControlTypeId, "Find a plug-in")
        });
        nodes.push(Node {
            open: Some(true),
            ..node("toggle-library", UIA_ButtonControlTypeId, "VST3 plug-ins")
        });
        nodes
    }

    fn words(name: &str, heading: Option<i32>) -> Node {
        Node {
            focusable: false,
            heading,
            ..node("", UIA_TextControlTypeId, name)
        }
    }

    fn midi() -> Vec<Node> {
        let mut nodes = window();
        nodes.push(words("Mappings", Some(2)));
        let texts = ["Empty", "MIDI: No device", "0 of 128 mappings"];
        nodes.extend(texts.map(|name| words(name, None)));
        nodes
    }

    fn dialog() -> Vec<Node> {
        vec![
            Node {
                focusable: false,
                modal: Some(true),
                ..node("dialog-Devices", UIA_WindowControlTypeId, "Audio devices")
            },
            words("Settings", Some(1)),
            words("Audio device", Some(2)),
            node("rescan", UIA_ButtonControlTypeId, "Rescan"),
            node("dismiss", UIA_ButtonControlTypeId, "Close dialog"),
            Node {
                offscreen: true,
                ..node(
                    "reconnect",
                    UIA_CheckBoxControlTypeId,
                    "Reconnect these devices automatically",
                )
            },
        ]
    }

    #[test]
    fn the_editor_needs_named_reachable_controls_and_current_values() {
        assert!(editor(&window()).is_ok());
        assert!(editor(&[]).is_err());
        assert!(main_window(&window(), -6.).is_err(), "an old value");
        let breaks: [fn(&mut Vec<Node>); 12] = [
            |nodes| nodes[0].name.clear(),
            |nodes| nodes[0].focusable = false,
            |nodes| nodes[1].offscreen = true,
            |nodes| nodes[3].range = None,
            |nodes| nodes[3].kind = UIA_ButtonControlTypeId,
            |nodes| nodes[4].range.as_mut().unwrap().max = 2.,
            |nodes| nodes.push(node("other", UIA_ButtonControlTypeId, " ")),
            |nodes| nodes[6].name = "folders".into(),
            |nodes| nodes[7].help.clear(),
            |nodes| nodes[8].open = None,
            |nodes| nodes.push(words("[ idle ]", None)),
            |nodes| nodes.push(words("system // error", None)),
        ];
        for (index, change) in breaks.iter().enumerate() {
            let mut nodes = window();
            change(&mut nodes);
            assert!(editor(&nodes).is_err(), "change {index}");
        }
    }

    #[test]
    fn titles_and_states_are_heard_without_their_signs() {
        assert!(midi_panel(&midi()).is_ok());
        for index in window().len()..midi().len() {
            let mut nodes = midi();
            let name = nodes[index].name.to_lowercase();
            nodes[index].name = format!("[ {name} ]");
            assert!(midi_panel(&nodes).is_err(), "{name}");
            if name != midi()[index].name {
                nodes[index].name = name.clone();
                assert!(midi_panel(&nodes).is_err(), "{name} in lowercase");
            }
        }
        let mut plain = midi();
        plain[window().len()].heading = None;
        assert!(midi_panel(&plain).is_err(), "a title without a level");
    }

    #[test]
    fn a_dialog_is_modal_and_hides_the_window_behind_it() {
        assert!(devices_dialog(&dialog()).is_ok());
        let mut open = dialog();
        open[0].modal = Some(false);
        assert!(devices_dialog(&open).is_err());
        let lowercase = [
            (1, "settings"),
            (2, "audio device"),
            (3, "rescan"),
            (5, "reconnect"),
        ];
        for (index, name) in lowercase {
            let mut nodes = dialog();
            nodes[index].name = name.into();
            assert!(devices_dialog(&nodes).is_err(), "{name}");
        }
        let mut behind = window();
        behind.extend(dialog());
        assert!(devices_dialog(&behind).is_err());
        assert!(editor(&behind).is_err());
    }

    fn board() -> Vec<Node> {
        let line = |id: &str, kind, name: &str, shortcut: &str| Node {
            shortcut: shortcut.into(),
            ..node(id, kind, name)
        };
        let (item, check) = (UIA_MenuItemControlTypeId, UIA_CheckBoxControlTypeId);
        let mut nodes = vec![
            node("menu", UIA_MenuControlTypeId, "Canvas controls"),
            line("menu-insert", item, "Find a plug-in…", "Ctrl+F"),
            line("menu-more-2", item, "Add plug-in", ""),
            line("menu-paste", item, "Paste plug-ins", "Ctrl+V"),
            line("menu-minimap", check, "Minimap", "Ctrl+M"),
            line("menu-clear", item, "Clear patch", "Ctrl+Shift+N"),
        ];
        nodes[2].open = Some(false);
        nodes[3].enabled = false;
        nodes[4].on = Some(true);
        nodes
    }

    #[test]
    fn a_menu_needs_its_items_and_their_states() {
        assert!(board_menu(&board()).is_ok());
        assert!(board_menu(&window()).is_err());
        let breaks: [fn(&mut Vec<Node>); 9] = [
            |nodes| nodes[0].kind = UIA_WindowControlTypeId,
            |nodes| nodes[5].focused = true,
            |nodes| nodes[2].open = None,
            |nodes| nodes[3].enabled = true,
            |nodes| nodes[4].on = Some(false),
            |nodes| nodes[5].shortcut.clear(),
            |nodes| nodes[5].name = "clear patch".into(),
            |nodes| nodes[5].area.bottom = 60,
            |nodes| nodes.extend(window()),
        ];
        for (index, change) in breaks.iter().enumerate() {
            let mut nodes = board();
            change(&mut nodes);
            assert!(board_menu(&nodes).is_err(), "change {index}");
        }
    }
}
