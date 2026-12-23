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
    core::Result as ComResult,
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
            CUIAutomation8, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationCondition,
            IUIAutomationElement, IUIAutomationRangeValuePattern, IUIAutomationValuePattern,
            IUIAutomationWindowPattern, TreeScope_Descendants, UIA_AutomationIdPropertyId,
            UIA_BoundingRectanglePropertyId, UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId,
            UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId, UIA_EditControlTypeId,
            UIA_FrameworkIdPropertyId, UIA_HyperlinkControlTypeId, UIA_IsEnabledPropertyId,
            UIA_IsKeyboardFocusablePropertyId, UIA_IsOffscreenPropertyId, UIA_NamePropertyId,
            UIA_RadioButtonControlTypeId, UIA_RangeValuePatternId, UIA_SliderControlTypeId,
            UIA_TabItemControlTypeId, UIA_ValuePatternId, UIA_WindowControlTypeId,
            UIA_WindowPatternId, UIA_CONTROLTYPE_ID,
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
const CONTROLS: [UIA_CONTROLTYPE_ID; 8] = [
    UIA_ButtonControlTypeId,
    UIA_CheckBoxControlTypeId,
    UIA_ComboBoxControlTypeId,
    UIA_EditControlTypeId,
    UIA_HyperlinkControlTypeId,
    UIA_RadioButtonControlTypeId,
    UIA_SliderControlTypeId,
    UIA_TabItemControlTypeId,
];
/// Buttons the main window shows at every size. A dialog has to hide them.
const BUTTONS: [(&str, &str); 3] = [
    ("save", "Save preset"),
    ("settings", "Preferences"),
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
            UIA_AutomationIdPropertyId,
            UIA_BoundingRectanglePropertyId,
            UIA_ControlTypePropertyId,
            UIA_FrameworkIdPropertyId,
            UIA_IsEnabledPropertyId,
            UIA_IsKeyboardFocusablePropertyId,
            UIA_IsOffscreenPropertyId,
            UIA_NamePropertyId,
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
    kind: UIA_CONTROLTYPE_ID,
    enabled: bool,
    focusable: bool,
    offscreen: bool,
    area: RECT,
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
            Ok(Self {
                id: element.CachedAutomationId()?.to_string(),
                name: element.CachedName()?.to_string(),
                kind,
                enabled: element.CachedIsEnabled()?.as_bool(),
                focusable: element.CachedIsKeyboardFocusable()?.as_bool(),
                offscreen: element.CachedIsOffscreen()?.as_bool(),
                area: element.CachedBoundingRectangle()?,
                range,
                modal,
            })
        }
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
        "audio devices",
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
    let mut facts = described(nodes)?;
    facts["modal"] = json!(dialog.name);
    Ok(facts)
}

/// Every control says what it is, and every slider also where it stands.
fn described(nodes: &[Node]) -> Result<Value, String> {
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
            kind,
            enabled: true,
            focusable: true,
            offscreen: false,
            area: RECT {
                left: 10,
                top: 10,
                right: 40,
                bottom: 40,
            },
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
        nodes
    }

    fn dialog() -> Vec<Node> {
        vec![
            Node {
                focusable: false,
                modal: Some(true),
                ..node("dialog-Devices", UIA_WindowControlTypeId, "audio devices")
            },
            node("dismiss", UIA_ButtonControlTypeId, "Close dialog"),
        ]
    }

    #[test]
    fn the_editor_needs_named_reachable_controls_and_current_values() {
        assert!(editor(&window()).is_ok());
        assert!(editor(&[]).is_err());
        assert!(main_window(&window(), -6.).is_err(), "an old value");
        let breaks: [fn(&mut Vec<Node>); 7] = [
            |nodes| nodes[0].name.clear(),
            |nodes| nodes[0].focusable = false,
            |nodes| nodes[1].offscreen = true,
            |nodes| nodes[3].range = None,
            |nodes| nodes[3].kind = UIA_ButtonControlTypeId,
            |nodes| nodes[4].range.as_mut().unwrap().max = 2.,
            |nodes| nodes.push(node("other", UIA_ButtonControlTypeId, " ")),
        ];
        for (index, change) in breaks.iter().enumerate() {
            let mut nodes = window();
            change(&mut nodes);
            assert!(editor(&nodes).is_err(), "change {index}");
        }
    }

    #[test]
    fn a_dialog_is_modal_and_hides_the_window_behind_it() {
        assert!(devices_dialog(&dialog()).is_ok());
        let mut open = dialog();
        open[0].modal = Some(false);
        assert!(devices_dialog(&open).is_err());
        let mut behind = window();
        behind.extend(dialog());
        assert!(devices_dialog(&behind).is_err());
        assert!(editor(&behind).is_err());
    }
}
