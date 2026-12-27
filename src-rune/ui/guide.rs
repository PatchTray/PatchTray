//! The quick guide on the window itself, as the older edition had it: a frame around the
//! control that the step is about, and a card in a corner with one line on what to do.
//! `app::guide` says which step it is and when it is passed.
//!
//! It is no dialog. The frame and the shade around it take nothing from the pointer, and
//! a dialog or a menu comes over all of it.
use super::*;
use crate::app::guide::{Away, Stage, Step};
use crate::audio_config::DeviceBackend;
#[cfg(all(test, feature = "inspection"))]
mod tests;

/// The words of the card, which F6 goes to and where the keyboard starts.
pub(crate) const WORDS: &str = "guide-step";
pub(crate) const CARD: &str = "guide-card";
/// What the strip has where the card is not drawn.
pub(crate) const INSTEAD: [&str; 3] = ["guide-menu", "guide-pass", "guide-leave"];
const FRAME: &str = "guide-frame";
const CLOSE_CARD: &str = "guide-close";

/// The card, as wide as the old one where there is room for that.
const WIDTH: f32 = 340.;
/// The least that holds its two commands side by side.
const LEAST: f32 = 222.;
const LINE_HEIGHT: f32 = 16.;
/// How far the frame is from what it is around, and what the card keeps clear of it.
const AIR: f32 = 4.;
const APART: f32 = 6.;
/// The head of the window and the strip at its foot, each with its line.
const HEAD_ROOM: f32 = 45.;
const FOOT_ROOM: f32 = 31.;
/// How high the first row of a list is, where there is no room for more of it.
const ROW: f32 = 30.;
const MISSING: &str = "// target unavailable";
const NO_PATH: &str = "// no signal path — skip step";
const NO_PATH_SAID: &str =
    "there is no signal path from an input to an output. Connect them in the routing, or skip \
     this step.";
/// A name that somebody has given is never longer than this on the card.
const NAME: usize = 20;
/// What is larger than this part of the window is an area and no control.
const AREA: f32 = 0.3;
/// One turn of the light in the frame.
const PULSE_MS: u128 = 2000;

type Rect = [f32; 4];

impl Step {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Start => "start audio",
            Self::Add => "add an effect",
            Self::Compare => "compare",
            Self::Save => "save",
            Self::Share => "send to other apps",
        }
    }
}
/// `02/05`, which the strip has as well. Where the last step leads nowhere, `all` is 4.
pub(super) fn count(step: Step, all: usize) -> String {
    format!("{:02}/{all:02}", step.number())
}
/// What the region of the card is called, and the strip while the guide runs.
pub(super) fn name(s: &State, step: Step) -> String {
    let (at, all) = (step.number(), s.guide_steps());
    format!("Guide, step {at} of {all}: {}", step.title())
}

/// The effect that the step to compare is about: the one that is selected, or else the
/// first. The sound goes through it, or there would be nothing to hear. Where a mute
/// keeps all of them from being heard, it is one that is muted, and that ends first.
fn effect(s: &State) -> Option<&crate::graph::Node> {
    let first = |all: std::collections::HashSet<String>, muted: bool| {
        let one = |n: &&crate::graph::Node| all.contains(&n.id) && (n.muted || !muted);
        let chosen = s.editor.current().filter(one);
        chosen.or_else(|| s.editor.graph.nodes.iter().find(one))
    };
    first(s.editor.heard(), false).or_else(|| first(s.editor.treating(), true))
}
/// Whether it is switched off, so that the step is about bringing it back.
fn is_off(s: &State) -> bool {
    effect(s).is_some_and(|node| node.bypassed)
}
impl Step {
    /// What its control reads where there is room for all of it.
    fn word(self, s: &State) -> &'static str {
        match self {
            Self::Start => "start audio",
            Self::Add => "+",
            Self::Compare if is_off(s) => "byp",
            Self::Compare => "on",
            Self::Save => "save",
            Self::Share => "send to other apps",
        }
    }
}
fn uses_copy(s: &State) -> bool {
    s.way_to_other_apps() == Some(Dialog::Headphones)
}
/// Whether the step to compare has to wait for the sound. It is about the start button
/// then, and says what the first step does.
fn silent(s: &State, step: Step) -> bool {
    step == Step::Compare && !s.running()
}
/// What there is to wait for in a step that is about that button, while the button would
/// end the wait: briefly, and in full.
fn waits(s: &State, step: Step) -> Option<(String, String)> {
    let starts = step == Step::Start || silent(s, step);
    starts.then(|| chrome::waits(s)).flatten()
}
/// Whether no sound can come through the patch. Then an effect is not in its path
/// wherever it goes, and where the cables go is not for the guide to say.
fn no_path(s: &State, step: Step) -> bool {
    step == Step::Add && s.editor.sounding().is_empty()
}

/// What the card says to the eye. `word` is what the control reads now.
fn line(s: &State, step: Step, word: &str) -> String {
    let step = if silent(s, step) { Step::Start } else { step };
    match step {
        Step::Start => format!("put headphones on, then click [ {word} ] to hear your input."),
        Step::Add => "click [ + ] on a plugin in the library to put it in the signal path.".into(),
        Step::Compare if is_off(s) => format!("click [ {word} ] to bring the effect back."),
        Step::Compare => {
            format!("click [ {word} ] to hear it without the effect, and again to bring it back.")
        }
        Step::Save => {
            // The same button writes over a preset that has a name.
            let line = if s.files.current.is_some() {
                format!("keep these changes with [ {word} ].")
            } else {
                format!("name this patch with [ {word} ].")
            };
            if s.license.is_pro {
                line
            } else {
                format!("{line} // free includes 1 preset — upgrade for unlimited.")
            }
        }
        Step::Share if uses_copy(s) => {
            let word = chrome::copy_word(s);
            format!("click [ {word} ] to send this to discord, obs or a call.")
        }
        Step::Share => {
            "click the devices below, then [ send to other apps ] for discord, obs or a call."
                .into()
        }
    }
}
/// The same for a screen reader, which also has to say where the control is: `at` is its
/// name and its place. Without one it is out of sight.
fn spoken(s: &State, step: Step, at: Option<&str>) -> String {
    let step = if silent(s, step) { Step::Start } else { step };
    let at = |usual: &'static str| at.unwrap_or(usual).to_owned();
    match step {
        Step::Start => {
            let at = at("Start audio in the title bar");
            format!("put headphones on, then choose {at} to hear your input.")
        }
        Step::Add => {
            let at = at("an effect in the plug-in library");
            format!("choose {at}. It goes into the signal path by itself.")
        }
        Step::Compare => {
            let at = at("Bypass on the card of the effect");
            if is_off(s) {
                format!("choose {at} to bring the effect back.")
            } else {
                format!(
                    "choose {at} to hear your input without the effect, and choose it again to \
                     bring the effect back."
                )
            }
        }
        Step::Save => {
            let at = at("Save preset");
            let line = match &s.files.current {
                Some(name) => format!("choose {at} to keep the changes to {name}."),
                None => format!("choose {at} and name the patch."),
            };
            if s.license.is_pro {
                line
            } else {
                format!("{line} Free includes one preset. Upgrade for unlimited.")
            }
        }
        Step::Share if uses_copy(s) => {
            let at = at("Extra output");
            format!("choose {at} to send this to Discord, OBS or a call.")
        }
        Step::Share => {
            "choose the devices in the strip at the bottom, then Send to other apps above the \
             outputs. The steps there are for Discord, OBS or a call."
                .into()
        }
    }
}
/// All that the card says, and what a screen reader hears of it.
struct Says {
    texts: Vec<(String, Color)>,
    words: String,
}
impl Says {
    fn new(s: &State, step: Step, found: Option<&Place>) -> Self {
        let words = |words: &str| format!("{}. {}", name(s, step), sentence(words));
        if let Some((brief, full)) = waits(s, step) {
            return Self {
                texts: vec![(format!("// {}", brief.to_lowercase()), ORANGE)],
                words: words(&full),
            };
        }
        if no_path(s, step) {
            return Self {
                texts: vec![(NO_PATH.into(), DANGER)],
                words: words(NO_PATH_SAID),
            };
        }
        let usual = if silent(s, step) { Step::Start } else { step }.word(s);
        let line = line(s, step, found.map_or(usual, |place| &place.word));
        let told = spoken(s, step, found.and_then(|place| place.at.as_deref()));
        let first = found.and_then(|place| place.first.as_ref());
        let (more, told) = match (found, first) {
            (_, Some(first)) => (
                Some((format!("// first {}", first.line), ORANGE)),
                format!("{} Then {told}", first.told),
            ),
            (Some(_), None) => (None, told),
            // The list fills by itself.
            _ if step == Step::Add && sidebar::listed(s) == sidebar::Listed::Fills => (
                Some((format!("// {}", sidebar::FILLS.to_lowercase()), ORANGE)),
                format!("{told} {}.", sidebar::FILLS),
            ),
            _ => (
                Some((MISSING.into(), DANGER)),
                format!("{told} The control is not in the window now."),
            ),
        };
        let texts = [(line, MUTED)].into_iter().chain(more);
        Self {
            texts: texts.map(|(text, ink)| (unbroken(&text), ink)).collect(),
            words: words(&told),
        }
    }
}

/// A control that a step can be about.
struct Place {
    key: String,
    /// What clips it.
    clips: &'static [&'static str],
    /// What the control of the step reads.
    word: String,
    /// What a screen reader calls that, and where it is.
    at: Option<String>,
    /// This one only leads to it.
    first: Option<First>,
    /// It is a list, and its first row will do.
    list: bool,
}
/// What is to be done there, as it is drawn after `// first`, and in a sentence of its
/// own for a screen reader.
struct First {
    line: String,
    told: String,
}
impl Place {
    fn new(
        key: impl Into<String>,
        clips: &'static [&'static str],
        word: impl Into<String>,
    ) -> Self {
        Self {
            key: key.into(),
            clips,
            word: word.into(),
            at: None,
            first: None,
            list: false,
        }
    }
    fn at(mut self, at: impl Into<String>) -> Self {
        self.at = Some(at.into());
        self
    }
    /// One that has the same words as its name.
    fn leads(self, name: &str, at: &'static str) -> Self {
        self.reads(drawn(name).to_lowercase(), name, at)
    }
    /// `reads` is what the control reads, `name` what a screen reader calls it.
    fn reads(self, reads: String, name: impl Into<String>, at: &'static str) -> Self {
        let told = format!("first choose {}, {at}.", name.into());
        self.first(format!("[ {reads} ]"), told)
    }
    fn first(mut self, line: impl Into<String>, told: impl Into<String>) -> Self {
        self.first = Some(First {
            line: line.into(),
            told: told.into(),
        });
        self
    }
    /// A mute hides what the step is about, and it is a switch.
    fn unmutes(self, reads: &str) -> Self {
        self.first(format!("[ {reads} ]"), "turn off Mute first.")
    }
}
const BODY_PART: &[&str] = &["body-scroll"];
/// What it reads is one word, so no line of the card breaks within the brackets.
fn unbroken(line: &str) -> String {
    let mut inside = false;
    let marks = line.chars().map(|mark| {
        inside = mark == '[' || inside && mark != ']';
        if inside && mark == ' ' {
            '\u{a0}'
        } else {
            mark
        }
    });
    marks.collect()
}

/// Where a step can be done, the best first. Where the control is out of sight, the one
/// that brings it into view comes next. None of these does anything else.
fn places(s: &State, step: Step, w: f32) -> Vec<Place> {
    let word = step.word(s);
    match step {
        _ if waits(s, step).is_some() || no_path(s, step) => vec![],
        _ if silent(s, step) => places(s, Step::Start, w),
        Step::Start => vec![Place::new("run", &[], chrome::run_word(w))],
        Step::Add => {
            const LIBRARY: &str = "in the plug-in library";
            let part = |key: &str| Place::new(key, BODY_PART, word);
            let side = panels(s, w)[0].filter(|_| s.panel == Panel::Library);
            let Some(side) = side else {
                let edge = "among the patch tools at the left edge";
                return vec![part("library").leads("Plug-ins", edge)];
            };
            if !s.plugins {
                let title = sidebar::library_title(side).to_lowercase();
                let place = "in the sidebar at the left";
                return vec![part("toggle-library").reads(title, "VST3 plug-ins", place)];
            }
            match sidebar::listed(s) {
                sidebar::Listed::Some => vec![
                    match sidebar::turns_to_add(s) {
                        // No row of this page adds anything.
                        Some((key, name)) => part(key).leads(name, LIBRARY),
                        None => Place {
                            list: true,
                            ..part("plugin-list").at("an effect in the plug-in library at the left")
                        },
                    },
                    // A long message can leave no room for a row of it.
                    Place::new("dismiss-notice", &[], word).reads(
                        "dismiss".into(),
                        "Dismiss message",
                        "in the message below the board",
                    ),
                ],
                sidebar::Listed::NoMatch => {
                    let field = part("field-plugins");
                    vec![field.first("clear the search", "first clear the plug-in search.")]
                }
                sidebar::Listed::Nothing => {
                    let clips: &[&str] = &["plugin-help", "body-scroll"];
                    let add = Place::new("add-plugin-folder", clips, word);
                    vec![add.reads("+ add folder".into(), "Add folder", LIBRARY)]
                }
                sidebar::Listed::Fills | sidebar::Listed::Blocked => vec![],
            }
        }
        Step::Compare => {
            let Some(node) = effect(s) else {
                return vec![];
            };
            let mut all = Vec::new();
            let board: &[&str] = &["board", "body-scroll"];
            let inspector: &[&str] = &["inspector-body", "body-scroll"];
            let words = board::switch_words(s, node);
            let id = &node.id;
            if let Some([_, mute]) = words.filter(|_| node.muted) {
                let card = Place::new(format!("mute-{id}"), board, word);
                all.push(card.unmutes(mute));
            }
            if s.inspects(id) && node.muted {
                let button = Place::new("inspector-actions/mute", inspector, word);
                all.push(button.unmutes("mute"));
            }
            if let Some([word, _]) = words.filter(|_| !node.muted) {
                let card = Place::new(format!("bypass-{id}"), board, word);
                all.push(card.at("Bypass on the card of the effect on the board"));
            }
            if s.inspects(id) && !node.muted {
                let button = Place::new("inspector-actions/bypass", inspector, "bypass");
                all.push(button.at("Bypass in the inspector"));
            }
            // The card is too small for its switches. A press on it brings the inspector.
            if words.is_none() && !s.inspects(id) && s.selection_opens() {
                let card = Place::new(format!("node-{id}"), board, word);
                all.push(card.reads(short(&node.name), node.name.as_str(), "on the board"));
            }
            // Somebody has moved the card out of the board. If nobody has, there is no
            // room for it beside a panel.
            if s.editor.camera.zoom > 0. {
                // A board that is too narrow for the button has something else of that key.
                let fit = Place::new("dock-commands/fit", board, word);
                all.push(fit.reads("fit".into(), "Fit patch in window", "on the board"));
            }
            let side = Place::new("hide-side", BODY_PART, word);
            all.push(side.leads("Hide sidebar", "at the edge of the sidebar"));
            let close = Place::new("close-inspector", BODY_PART, word);
            all.push(close.leads("Close inspector", "in the inspector"));
            all
        }
        Step::Save => {
            let mut all = vec![
                Place::new("save", &[], word).at("Save preset in the title bar"),
                Place::new("save-patch", BODY_PART, "save patch").at("Save patch in the sidebar"),
            ];
            // Its menu has what a narrow window has no button for.
            let (name, chosen, reads) = match &s.files.current {
                Some(name) => (
                    name.as_str(),
                    chrome::save_to(name),
                    chrome::save_to(&short(name)),
                ),
                None => ("untitled", "Save as".into(), chrome::SAVE_AS.into()),
            };
            let mark = if s.editor.dirty { "*" } else { "" };
            let menu = Place::new("active-preset", &[], reads.to_lowercase());
            let menu = menu.at(format!("{chosen} in its menu"));
            all.push(menu.reads(
                format!("{}{mark}", short(name)),
                chrome::preset_name(s),
                "in the title bar",
            ));
            all
        }
        Step::Share if uses_copy(s) => vec![
            Place::new("headphones", &[], word).at("Extra output in the title bar"),
            Place::new("settings", &[], word)
                .at("Extra output there")
                .leads("Settings", "in the title bar"),
        ],
        Step::Share => vec![Place::new("devices", &[], word)],
    }
}
/// A name as it stands in brackets on the card.
fn short(name: &str) -> String {
    let name = name.to_lowercase();
    if name.chars().count() <= NAME {
        return name;
    }
    let start: String = name.chars().take(NAME - 1).collect();
    format!("{}…", start.trim_end())
}
/// The control for the second press of the last step, if the page on screen has it. It
/// can be below the fold, so the page starts there. A window of the width `w` can have
/// no room for `[ extra output ]` in its head, and the settings have it too.
pub(super) fn leads_to(s: &State, w: f32) -> Option<&'static str> {
    if s.guide.stage != Stage::At(Step::Share) || dialogs::first_run(s) {
        return None;
    }
    match (s.dialog, uses_copy(s)) {
        // Another audio system is being looked at, and this one has the button.
        (Dialog::Devices, false) if s.picker.backend != DeviceBackend::WasapiShared => {
            Some("mode-0")
        }
        (Dialog::Devices, false) => Some("other-apps"),
        (Dialog::Preferences, true) if !chrome::has_copy(w) => Some("preferences-headphones"),
        _ => None,
    }
}
/// Where the frame goes in a dialog: around that control, or around the tab that has it.
fn within(s: &State, w: f32, h: f32) -> Option<Place> {
    if let Some(key) = leads_to(s, w) {
        return Some(Place::new(key, &["dialog-scroll"], ""));
    }
    let leads = s.guide.stage == Stage::At(Step::Share) && dialogs::is_settings(s);
    let tab = match uses_copy(s) {
        false => "tab-devices",
        true if !chrome::has_copy(w) => "tab-preferences",
        true => return None,
    };
    let clips: &[&str] = if dialogs::tabs_scroll(w, h) {
        &["dialog-scroll"]
    } else {
        &[]
    };
    leads.then(|| Place::new(tab, clips, ""))
}

fn overlaps(a: Rect, b: Rect) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}
fn around([x, y, w, h]: Rect, by: f32) -> Rect {
    [x - by, y - by, w + 2. * by, h + 2. * by]
}
/// What is left of this within all of these. Nothing has no width or no height.
fn clip<'a>(cx: &Cx<State>, [x, y, w, h]: Rect, clips: impl IntoIterator<Item = &'a str>) -> Rect {
    let [mut left, mut top, mut right, mut end] = [x, y, x + w, y + h];
    for clip in clips {
        if let Some([x, y, w, h]) = cx.window_layout(clip) {
            (left, top) = (left.max(x), top.max(y));
            (right, end) = (right.min(x + w), end.min(y + h));
        }
    }
    [left, top, right - left, end - top]
}
/// What can be seen of a control in the window, if that is most of it.
fn seen(cx: &Cx<State>, place: &Place) -> Option<Rect> {
    let all = cx.window_layout(&place.key)?;
    let [x, y, across, down] = clip(cx, all, place.clips.iter().copied());
    let least = if place.list { ROW } else { all[3] } * 0.6;
    let most = across >= all[2] * 0.6 && down >= least && across > 0.;
    most.then_some([x, y, across, down])
}

/// The size of the card in one of its widths. Its text is in columns, so what it takes is
/// known before it is drawn, and nothing moves once it is there.
struct Shape {
    size: [f32; 2],
    pad: f32,
    /// The window is so low that the card is closer.
    low: bool,
}
impl Shape {
    fn new(width: f32, texts: &[&str], low: bool) -> Self {
        let pad = if low { 9. } else { 16. };
        let columns = ((width - 2. * pad - 2.) / COLUMN).floor().max(1.) as usize;
        let lines: usize = texts.iter().map(|text| board::lines(text, columns)).sum();
        let mut shape = Self {
            size: [width, 0.],
            pad,
            low,
        };
        let gaps = texts.len().saturating_sub(1) as f32 * shape.gap();
        let middle = match lines {
            0 => 0.,
            lines => lines as f32 * LINE_HEIGHT + gaps + 2. * shape.gap(),
        };
        shape.size[1] = 2. * pad + 2. + shape.head() + middle + shape.foot();
        shape
    }
    /// Each with the line that parts it from the text.
    fn head(&self) -> f32 {
        if self.low {
            17.
        } else {
            26.
        }
    }
    fn foot(&self) -> f32 {
        if self.low {
            27.
        } else {
            33.
        }
    }
    fn gap(&self) -> f32 {
        if self.low {
            5.
        } else {
            10.
        }
    }
}
/// A part of the window that the card can be in: the whole of it, or the board.
struct Room {
    /// The left, the top, the right and the lower edge.
    edges: [f32; 4],
    /// How far it stays above what is at the foot.
    gap: f32,
    widths: Vec<f32>,
    low: bool,
}
impl Room {
    fn new([x, y, across, down]: Rect, margin: f32) -> Self {
        Self {
            edges: [
                x + margin,
                y + margin,
                x + across - margin,
                y + down - margin,
            ],
            gap: 16.,
            widths: Vec::new(),
            low: false,
        }
    }
    /// The one to look in first is first. An open inspector is what somebody works in, so
    /// beside it there is only the board. The patch is in the middle of that, and a card
    /// that is wider and closer goes between it and the commands at the foot.
    fn all(cx: &Cx<State>, w: f32, h: f32) -> Vec<Self> {
        let margin = match (w, h) {
            (w, h) if w >= 1000. && h >= 600. => 24.,
            (w, h) if w >= 640. && h >= 400. => 12.,
            _ => 4.,
        };
        let mut window = Self::new([0., HEAD_ROOM, w, h - HEAD_ROOM - FOOT_ROOM], margin);
        window.low = h < 460.;
        window.fill([WIDTH, 300., 260., LEAST]);
        if window.widths.is_empty() {
            window.widths.push((w - 2. * margin).max(0.));
        }
        let board = cx.window_layout("inspector").and(cx.window_layout("board"));
        let board = board.map(|board| {
            let mut room = Self::new(board, margin);
            room.gap = margin / 1.5;
            room.low = h < 900.;
            room.fill([WIDTH + 40., WIDTH]);
            room
        });
        board.into_iter().chain([window]).collect()
    }
    /// The widths of these that there is room for.
    fn fill<const N: usize>(&mut self, widths: [f32; N]) {
        let most = self.edges[2] - self.edges[0];
        self.widths = widths.into_iter().filter(|w| *w <= most).collect();
    }
    /// The first corner in which the card covers nothing of the target and of what is in
    /// `keep`, or else right beside one of them. If there is no such place, there is none.
    fn spot(
        &self,
        texts: &[&str],
        target: Option<Rect>,
        keep: &[Rect],
    ) -> Option<(Shape, [f32; 2])> {
        let [left, top, right, end] = self.edges;
        let target = target.map(|target| around(target, AIR + APART));
        for width in &self.widths {
            let shape = Shape::new(*width, texts, self.low);
            let [across, down] = shape.size;
            let right = right - across;
            let mut spots = vec![[right, end - down]];
            // Above what is at the foot of the window, rather than in another corner.
            spots.extend(keep.iter().map(|part| [right, part[1] - self.gap - down]));
            spots.extend([[left, end - down], [right, top], [left, top]]);
            if let Some([x, y, wide, high]) = target {
                for side in [right, left] {
                    spots.extend([[side, y - down], [side, y + high]]);
                }
                for level in [end - down, top] {
                    spots.extend([[x + wide, level], [x - across, level]]);
                }
            }
            // What fits anywhere also fits where each of its sides touches one of these.
            let all = || target.iter().chain(keep);
            let sides = all().flat_map(|[x, _, wide, _]| [x - across, x + wide]);
            let sides: Vec<_> = [right, left].into_iter().chain(sides).collect();
            let levels = all().flat_map(|[_, y, _, high]| [y - down, y + high]);
            for level in [end - down, top].into_iter().chain(levels) {
                spots.extend(sides.iter().map(|side| [*side, level]));
            }
            let free = |spot: &[f32; 2]| {
                let card = [spot[0], spot[1], across, down];
                let inside = spot[0] >= left - 0.5
                    && spot[0] <= right + 0.5
                    && spot[1] >= top - 0.5
                    && spot[1] + down <= end + 0.5;
                inside && !all().any(|part| overlaps(card, *part))
            };
            if let Some(spot) = spots.into_iter().find(free) {
                return Some((shape, spot));
            }
        }
        None
    }
}
/// Where the card goes, if there is a place where it covers nothing of what is in `keep`.
/// It leaves the commands in `better` alone as well as long as there is one for that.
fn put(
    rooms: &[Room],
    texts: &[&str],
    target: Option<Rect>,
    [keep, better]: &[Vec<Rect>; 2],
) -> Option<Spot> {
    let all = [keep.as_slice(), better].concat();
    let mut best = rooms.iter().map(|room| (room, &all));
    let rest = rooms.last().into_iter().chain(rooms);
    let mut rest = rest.map(|room| (room, keep));
    let mut spot = |(room, keep): (&Room, &Vec<Rect>)| room.spot(texts, target, keep);
    let (shape, at) = best.find_map(&mut spot).or_else(|| rest.find_map(spot))?;
    Some(Spot { shape, at, target })
}

/// A part of the window that a command can hand the keyboard to, or a control that leaves.
/// No key is on its way there then, and the card gets out of the way in the same frame.
pub(super) fn follows(s: &State, part: El) -> El {
    if !s.guiding() {
        return part;
    }
    part.chain_on_focus_within_change(|s: &mut State, here, tx| {
        if here {
            s.guide_follows(tx);
        }
    })
}
/// The guide over the window, and below any dialog. Notes why the card is not there, if
/// it is not. The strip has the guide by itself then.
pub(super) fn layer(s: &State, cx: &Cx<State>, w: f32, h: f32) -> Vec<El> {
    let (parts, away) = drawn_over(s, cx, w, h);
    s.guide.shown.away.set(away);
    parts
}
/// The place that `find` has for the card, or why there is none. It only goes to another
/// one while it would cover what has the keyboard in its usual one. Once there was none in
/// a part of the window, there is none until the keyboard has left that.
fn place(
    s: &State,
    cx: &Cx<State>,
    [w, h]: [f32; 2],
    find: impl Fn(&[Vec<Rect>; 2]) -> Option<Spot>,
) -> Result<Spot, Away> {
    let mut keep = kept(cx);
    let usual = find(&keep).ok_or(Away::NoRoom)?;
    if s.guide.shown.left.is_some() {
        return Err(Away::ForKeys);
    }
    let focus = focused(s, cx, w, h).map(|rect| around(rect, AIR));
    match focus.filter(|focus| overlaps(usual.rect(), *focus)) {
        Some(focus) => {
            keep[0].push(focus);
            find(&keep).ok_or(Away::ForKeys)
        }
        None => Ok(usual),
    }
}
/// Where the card is, and what its frame is around then.
struct Spot {
    shape: Shape,
    at: [f32; 2],
    target: Option<Rect>,
}
impl Spot {
    fn rect(&self) -> Rect {
        let ([x, y], [w, h]) = (self.at, self.shape.size);
        [x, y, w, h]
    }
}
fn drawn_over(s: &State, cx: &Cx<State>, w: f32, h: f32) -> (Vec<El>, Away) {
    let rooms = Room::all(cx, w, h);
    let step = match s.guide.stage {
        Stage::Away | Stage::Offered => return (vec![], Away::No),
        Stage::Complete => {
            s.guide.shown.words.replace("Guide complete.".into());
            let there = place(s, cx, [w, h], |keep| put(&rooms, &[], None, keep));
            return match there {
                Ok(spot) => (vec![complete(&spot.shape, spot.at)], Away::No),
                Err(why) => (vec![], why),
            };
        }
        Stage::At(step) => step,
    };
    let passed = s.step_done().then(|| {
        el().key(format!("guide-passed-{}", step.number()))
            .absolute(0., 0.)
            .size(0., 0.)
            .a11y_hidden()
            .on_mount(State::step_passed)
    });
    let mut places = places(s, step, w).into_iter();
    let mut found = places.find_map(|place| seen(cx, &place).map(|rect| (place, rect)));
    let mut target = found.as_ref().map(|(_, rect)| *rect);
    // A list that leaves no room for the card has a frame around a row of it, and so has
    // one with a row in it that adds nothing.
    let list = found.as_mut().filter(|(place, _)| place.list);
    let (rows, all) = list.as_ref().map_or((vec![], true), |_| sidebar::adding(s));
    let row = rows.iter().find_map(|key| {
        let row = Place::new(key, &["plugin-list", "body-scroll"], "");
        seen(cx, &row)
    });
    if !all {
        target = row.or(target);
    }
    if let (Some((place, [_, top, ..])), None, Some(first)) = (list, row, rows.first()) {
        // What can be seen of the list adds nothing.
        if let Some([_, y, ..]) = cx.window_layout(first) {
            let way = if y < *top { "up" } else { "down" };
            place.first = Some(First {
                line: format!("scroll {way}"),
                told: format!("first scroll {way} in the plug-in library."),
            });
        }
    }
    let says = Says::new(s, step, found.as_ref().map(|(place, _)| place));
    s.guide.shown.words.replace(says.words.clone());
    let texts: Vec<_> = says.texts.iter().map(|(text, _)| text.as_str()).collect();
    let there = place(s, cx, [w, h], |keep| {
        let one = || put(&rooms, &texts, Some(row?), keep);
        put(&rooms, &texts, target, keep).or_else(one)
    });
    // What is learned has the window to itself, and a bar where the card would be.
    let there = there.and_then(|there| match s.learning() {
        true => Err(Away::NoRoom),
        false => Ok(there),
    });
    let spot = match there {
        Ok(there) => there,
        Err(why) => {
            let alone = el().key("guide-alone").absolute(0., 0.).size(0., 0.);
            let alone = alone.a11y_hidden().on_mount(State::guide_came_alone);
            return (passed.into_iter().chain([alone]).collect(), why);
        }
    };
    let light = light(s, cx);
    let target = spot.target.filter(|_| s.dialog == Dialog::None);
    let mut all: Vec<El> = Vec::new();
    all.extend(target.map(|target| shade(target, w, h)));
    all.extend(target.map(|target| frame(target, w, h, light)));
    all.push(card(s, step, &says, &spot.shape, spot.at));
    all.extend(passed);
    (all, Away::No)
}
/// Brings the keyboard to the guide: to the words of its card, or to the strip where that
/// has it alone. A card that has left its place to the keyboard has that again then.
pub(crate) fn bring(s: &mut State, tx: &mut Tx, ring: bool) {
    s.guide.shown.asked = true;
    if s.guide.shown.away.get() == Away::NoRoom {
        s.guide_came_alone(tx);
    } else {
        s.guide.shown.come_back();
        s.guide.shown.focus = None;
        tx.focus_when_shown(WORDS, ring);
    }
}
/// The frame for the second press of the last step, over the dialog that has it.
pub(super) fn over(s: &State, cx: &Cx<State>, w: f32, h: f32) -> Option<El> {
    let target = seen(cx, &within(s, w, h)?)?;
    Some(frame(target, w, h, light(s, cx)))
}
/// What the card never covers beside its target and what has the keyboard: a message with
/// its answers. And what it had better not: the commands at the foot of the board and of
/// the inspector.
fn kept(cx: &Cx<State>) -> [Vec<Rect>; 2] {
    let all = |keys: &[&str]| -> Vec<Rect> {
        let all = keys.iter().filter_map(|key| cx.window_layout(key));
        all.collect()
    };
    [
        all(&["notice"]),
        all(&["remove", "connect", "zoom-controls"]),
    ]
}
/// Where the control that has the keyboard can be seen. The frame that brings it there
/// draws the card first and then scrolls to it, no further than it has to, so this is
/// where that ends.
fn focused(s: &State, cx: &Cx<State>, w: f32, h: f32) -> Option<Rect> {
    const CLIPS: [&str; 9] = [
        "body-scroll",
        "board",
        "sidebar-body",
        "plugin-list",
        "plugin-help",
        "presets-list",
        "routing-list",
        "midi-panel",
        "inspector-body",
    ];
    let path = s.guide.shown.focus.as_deref()?;
    // What has no key of its own is only counted, and is not looked up by that.
    let keys = path.split('/').filter(|part| !part.starts_with('#'));
    let all = cx.window_layout(&keys.collect::<Vec<_>>().join("/"))?;
    let within = |clip: &&&str| path.split('/').any(|part| part == **clip);
    let clips = CLIPS.iter().filter(within);
    let [left, top, wide, high] = clip(cx, [0., 0., w, h], clips.copied());
    let [x, y, across, down] = all;
    let into = |at: f32, size: f32, start: f32, room: f32| {
        let size = size.min(room);
        (at.min(start + room - size).max(start), size)
    };
    let (x, across) = into(x, across, left, wide);
    let (y, down) = into(y, down, top, high);
    let control = all[2] * all[3] <= AREA * w * h;
    (control && across > 0. && down > 0.).then_some([x, y, across, down])
}

/// How bright the frame is now. It breathes at the pace of the moving cables, and holds
/// still where they would.
fn light(s: &State, cx: &Cx<State>) -> f32 {
    let still = cx.is_reduced_motion()
        || s.settings.preferences.native.still_cables
        || !cx.window_focused();
    if still {
        return 1.;
    }
    let now = cx.wall_time();
    let since = now.duration_since(std::time::UNIX_EPOCH);
    let at = since.map_or(0, |time| time.as_millis()) % PULSE_MS;
    cx.wake_at_wall_time(now + DASH_REST);
    let turn = at as f32 / PULSE_MS as f32 * std::f32::consts::TAU;
    0.75 - 0.25 * turn.cos()
}
/// The frame has some air around its target, but stays within the edge of the window.
fn framed([x, y, across, down]: Rect, w: f32, h: f32) -> Rect {
    let [left, top] = [x, y].map(|side| (side - AIR).max(1.));
    let right = (x + across + AIR).min(w - 1.);
    let end = (y + down + AIR).min(h - 1.);
    [left, top, right - left, end - top]
}
/// The rest of the window is a little darker. The stronger borders are for who needs all
/// the contrast there is, and have no shade.
fn shade(target: Rect, w: f32, h: f32) -> El {
    let [left, top, across, down] = framed(target, w, h);
    let [right, end] = [left + across, top + down];
    let part = |x: f32, y: f32, across: f32, down: f32| {
        el().absolute(x, y)
            .size(across.max(0.), down.max(0.))
            .fill(BG.alpha(0.3))
    };
    let parts = [
        part(0., 0., w, top),
        part(0., end, w, h - end),
        part(0., top, left, end - top),
        part(right, top, w - right, end - top),
    ];
    el().key("guide-shade")
        .absolute(0., 0.)
        .size(w, h)
        .inert()
        .a11y_hidden()
        .children((!STRONG.get()).then_some(parts).into_iter().flatten())
}
/// Dashes around the control, and the marks of a viewfinder at the corners.
fn frame(target: Rect, w: f32, h: f32, light: f32) -> El {
    let [x, y, across, down] = framed(target, w, h);
    let soft = if STRONG.get() { 1. } else { 0.75 * light };
    el().key(FRAME)
        .absolute(x, y)
        .size(across, down)
        .inert()
        .a11y_hidden()
        .child(
            el().absolute(0., 0.)
                .size(across, down)
                .border(1., ORANGE.alpha(soft))
                .border_dash(DASH[0], DASH[1]),
        )
        .children(marks([across, down], 10., ORANGE, true))
}
/// Two hairlines at each corner of a box, inside its edge. Only at the upper two, unless
/// it is `all` of them.
fn marks([w, h]: [f32; 2], long: f32, ink: Color, all: bool) -> Vec<El> {
    let line = |x: f32, y: f32, across: f32, down: f32| {
        el().absolute(x, y)
            .size(across, down)
            .fill(ink)
            .a11y_hidden()
    };
    let mut lines = Vec::new();
    for y in [0., h - 1.].into_iter().take(if all { 2 } else { 1 }) {
        let from = if y > 0. { h - long } else { 0. };
        for x in [0., w - 1.] {
            let left = if x > 0. { w - long } else { 0. };
            lines.push(line(left, y, long, 1.));
            lines.push(line(x, from, 1., long));
        }
    }
    lines
}

/// The box of the card. What it lies on takes no press through it, and the wheel goes on.
fn pane(shape: &Shape, [x, y]: [f32; 2], ink: Color, name: String) -> El {
    let [w, h] = shape.size;
    col()
        .key(CARD)
        .role("region")
        .label(name)
        .absolute(x, y)
        .size(w, h)
        .padding(shape.pad + 1.)
        .fill(PANEL)
        .border(1., border_color(EDGE))
        .on_hover(|_: &mut State| {})
        .wheel_passes_below()
        // Whatever takes the card away. A control would be pressed by a key on its way.
        .focus_return(chrome::REST)
        .children(marks([w, h], 8., ink, false))
}
fn card(s: &State, step: Step, says: &Says, shape: &Shape, spot: [f32; 2]) -> El {
    let title = mono(step.title()).text_case(TextCase::Lowercase);
    let head = row()
        .w_full()
        .h(shape.head())
        .shrink_by(0.)
        .items_start()
        .border_sides([0., 0., 1., 0.], border_color(LINE))
        .child(
            row()
                .grow(1.)
                .min_w(0.)
                .h(LINE_HEIGHT)
                .center_y()
                .gap(COLUMN)
                .child(
                    mono(format!("step {}", count(step, s.guide_steps())))
                        .color(ORANGE)
                        .shrink_by(0.),
                )
                .child(mono("·").color(DIM).shrink_by(0.))
                .child(title.truncate().min_w(0.)),
        )
        .child(
            el().h(if shape.low { 13. } else { LINE_HEIGHT })
                .px(5.)
                .center()
                .shrink_by(0.)
                .fill(ORANGE.alpha(0.05))
                .border(1., ORANGE.alpha(if STRONG.get() { 1. } else { 0.3 }))
                .child(tiny("coach").color(ORANGE)),
        );
    let body = col()
        .w_full()
        .py(shape.gap())
        .gap(shape.gap())
        .children(says.texts.iter().map(|(text, ink)| {
            mono(text.clone())
                .font(LABEL.lh(LINE_HEIGHT))
                .color(*ink)
                .w_full()
                .wrap()
        }));
    // F6 comes here, and Tab goes on to the two commands. All of it is said at once.
    let words = ring_inside(col())
        .key(WORDS)
        .role("document")
        .label(says.words.clone())
        .focusable(true)
        .landmark_entry()
        .w_full()
        .grow(1.)
        .child(head.a11y_hidden())
        .child(body.a11y_hidden());
    let foot = foot(shape)
        .child(
            small("guide-exit", "Exit guide", "exit guide", MUTED)
                .hover_border(DANGER.alpha(if STRONG.get() { 1. } else { 0.55 }))
                .on_press(State::leave_guide),
        )
        .child(spacer())
        .child(
            small("guide-skip", "Skip step", "skip step", ORANGE)
                // The second click of a pair would skip the next one unread.
                .data(steady::Once)
                .data(steady::For::the(step.title()))
                .on_press(|s: &mut State, tx: &mut Tx| {
                    s.skip_step();
                    if s.guide.stage == Stage::Complete {
                        tx.focus_when_shown(CLOSE_CARD, tx.by_keys());
                    }
                }),
        );
    pane(shape, spot, ORANGE, name(s, step))
        .child(words)
        .child(foot)
}
fn complete(shape: &Shape, spot: [f32; 2]) -> El {
    let head = row()
        .key("guide-complete")
        .w_full()
        .h(shape.head())
        .shrink_by(0.)
        .items_start()
        .border_sides([0., 0., 1., 0.], border_color(LINE))
        .child(
            mono("// guide complete")
                .a11y_value("Guide complete")
                .font(LABEL.lh(LINE_HEIGHT))
                .color(GREEN),
        );
    let close = small(CLOSE_CARD, "Close guide", "close", GREEN).on_press(State::leave_guide);
    pane(shape, spot, GREEN, "Guide complete".into())
        .child(head)
        .child(foot(shape).child(spacer()).child(close.landmark_entry()))
}
fn foot(shape: &Shape) -> El {
    row().w_full().h(shape.foot()).shrink_by(0.).items_end()
}
/// `[ skip step ]`, without a box. The bracket stands on the edge of the text.
fn small(key: &str, name: &str, word: &str, ink: Color) -> El {
    control(key, name, |_| {})
        .h(24.)
        .px(3.)
        .border(1., Color::TRANSPARENT)
        .shrink_by(0.)
        .child(caption(word, ink))
}
