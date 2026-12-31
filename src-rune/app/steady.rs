//! What keeps a press from doing something that nobody has read. A press can put
//! something else under the pointer: a question, a list, or the next row of one.
//! And things come up under a pointer that rests.
//!
//! The pointer waits for whatever comes up under it, and it does not matter who brought
//! that. A click is aimed with the eyes at what was there when the hand started.
//!
//! A key acts on what has focus. So it waits when a result has made that another thing:
//! it was on its way to what was there before. How long ago the last key was says nothing
//! about that. No key waits for what the person did themselves, and nothing has to say
//! that it was them. Only what comes in through `State::result` is anything else: see
//! `door`. Once that is on screen, it is over as soon as they aim anew, with a press or
//! with a key that goes to another control: see `Guard::aimed`. A screen reader says what
//! it is on, and never waits.
//!
//! The rule for all of the window is `guard`, further down. No control has to do
//! anything for it.
//!
//! Beside it, all of a question waits, wherever the click is. Of any other dialog
//! only the place of the last press does, under a `Shield`: a click there is the
//! second of a double click, and one beside it is not. A dialog that nobody asked
//! for has a shield over all of the window. And when the page of a dialog moves by
//! itself, all of that page waits: see `Steady::page_moves`.
use super::door::{Acts, Top};
use super::*;
use crate::shortcuts::Command;
use rune::{
    El, Key, KeyEvent, Phase, Pick, Picked, PointerButton, PointerEvent, ScrollPos, ScrollSource,
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    hash::{BuildHasherDefault, Hasher},
    rc::Rc,
};

/// How far the pointer can stray between the two clicks, in points. Windows
/// itself allows less.
const STRAY: f32 = 8.;
/// The least height of a pane that has room for a message and a button.
const LEAST: f32 = 120.;
/// What shows the patch itself. Another one has other cards there.
const AREAS: [&str; 2] = ["board", "inspector"];
/// The keys of what a dialog scrolls as a whole. A dialog has one of them.
pub(crate) const PAGES: [&str; 2] = ["dialog-scroll", "credits-page"];

#[derive(Default)]
pub struct Steady {
    /// The question on screen.
    asked: Option<Wait>,
    pressed: Option<Press>,
    /// When a button of the pointer last went down in the window, and where.
    down: Option<(f64, [f32; 2])>,
    shield: Option<Shield>,
    /// The dialog that is about to be drawn came up by itself.
    unasked: bool,
    /// The dialog on screen was chosen among the tabs of the settings.
    pub(crate) by_tab: bool,
    scrolled: Rc<Cell<Scrolled>>,
    page: Page,
    guard: Rc<RefCell<Guard>>,
    /// What the next key would do, as it was last looked at.
    acts: Option<Acts>,
    audio: Cell<Audio>,
    /// Since when a result has made the audio start with what would have ended it, or the
    /// other way round. See `State::audio_waits`.
    turned: Option<Wait>,
    /// The same for another patch, and for something else that is selected in it.
    replaced: Option<Wait>,
    chose: Option<Wait>,
    /// The last results have waited for a redraw. The next ones do not.
    let_go: bool,
    /// How often somebody has pressed a key or a button of the pointer.
    presses: u64,
    /// How often they had when they asked for the result that is being handled now.
    asking: Option<u64>,
    /// What had focus when nothing lay over the window, and the control among those that a
    /// patch was asked for with. See `State::loaded`.
    under: Option<String>,
    asked_from: Option<String>,
    /// Another patch is there, and focus has not been looked at since.
    loaded: bool,
}

/// The page of the dialog on screen.
#[derive(Clone, Copy, Default)]
struct Page {
    dialog: Dialog,
    offset: f32,
    /// How far it can be scrolled.
    most: f32,
    /// How high it is, since which frame, and how high it was before that. Nothing is
    /// no height, but not known: it can have been there before anything told of it.
    height: f32,
    frame: u64,
    before: Option<f32>,
}

/// What the button for the audio reads: that it stops it, or else that it starts it.
#[derive(Clone, Copy, Default)]
struct Audio {
    stops: bool,
    /// The frame that draws it that way first, and what it read before that.
    frame: u64,
    before: bool,
}

/// A wait that begins when what it is for is on screen.
struct Wait {
    /// When it came up, on the window's clock.
    at: f64,
    /// The frame that draws it, until the next one has begun. What comes between two of
    /// them is in none, and that is 0.
    drawing: Option<u64>,
    /// The same frame, for good.
    drawn: u64,
}

/// What takes the clicks that were meant for what was there before.
struct Shield {
    wait: Wait,
    /// The place of the last press, or nothing for all of the window.
    over: Option<[f32; 2]>,
}

/// The last press that counted in a list.
struct Press {
    at: f64,
    point: (f32, f32),
    on: String,
}

/// How the dialog on screen is scrolled.
#[derive(Clone, Copy, Default)]
struct Scrolled {
    dialog: Dialog,
    /// The height of its pane. Another one means another size of the window.
    pane: f32,
    offset: f32,
    /// The room for its text and for an error below that.
    room: f32,
    /// What an error takes of that now.
    error: f32,
    /// How high its text is by itself, with the space around it.
    text: f32,
}

impl Scrolled {
    /// See `Steady::reach`. An empty pane is worse than a jump, so at least half
    /// of the pane always has text in it, and a low one has nothing else.
    fn held(&self) -> f32 {
        if self.offset > 0.5 {
            let empty = (self.room / 2.).min((self.room - LEAST).max(0.));
            // The text gets the room of an error back when that goes. With it already
            // somebody could scroll on into nothing, and all would jump back then.
            (self.offset + self.room - self.error).min(self.text + empty)
        } else {
            0.
        }
    }
}

/// Whether `at` is less than a double click ago. The clock never runs backwards,
/// but if it did, nothing could stay dead because of it.
fn recent(at: f64, tx: &Tx) -> bool {
    (0. ..tx.double_click_interval()).contains(&(tx.clock() - at))
}

impl Wait {
    fn begin(key: rune::WakeKey, tx: &mut Tx) -> Self {
        tx.wake_after_key(key, Duration::ZERO);
        Self {
            at: tx.clock(),
            drawing: Some(tx.frame_id()),
            drawn: tx.frame_id(),
        }
    }

    /// Nobody can read a thing before it is on screen, and that can take longer
    /// than a double click. The next frame begins when it is, and polls before
    /// it hands out the clicks that came in meanwhile.
    fn poll(&mut self, key: rune::WakeKey, tx: &mut Tx) {
        match self.drawing {
            Some(frame) if frame == tx.frame_id() => {
                tx.wake_after_key(key, Duration::ZERO);
            }
            Some(0) => *self = Self::begin(key, tx),
            Some(_) => {
                self.at = tx.clock();
                self.drawing = None;
            }
            None => {}
        }
    }
}

impl State {
    /// A question has come up, whoever opened it. The dialog that shows it calls
    /// this once, in the frame that draws it.
    pub(crate) fn question_opened(&mut self, tx: &mut Tx) {
        self.steady.asked = Some(Wait::begin(wake::QUESTION, tx));
    }

    /// The same for every dialog, whether it asks something or not.
    pub(crate) fn dialog_opened(&mut self, tx: &mut Tx) {
        let all = std::mem::take(&mut self.steady.unasked);
        let last = self.steady.down.filter(|(at, _)| recent(*at, tx));
        if all || last.is_some() {
            self.steady.shield = Some(Shield {
                wait: Wait::begin(wake::SHIELD, tx),
                over: last.filter(|_| !all).map(|(_, point)| point),
            });
        }
    }

    /// Opens a dialog that nobody asked for just now, as when a device fails. A
    /// click that lands on it was meant for what it covers.
    pub(crate) fn open_unasked(&mut self, dialog: Dialog) {
        let new = self.dialog != dialog;
        self.open(dialog);
        self.steady.unasked = new;
    }

    /// The same for one that is open already, and now takes the place of a bar.
    pub(super) fn shown_unasked(&mut self) {
        self.steady.unasked = true;
    }

    /// A button of the pointer went down, wherever that is in the window. What is
    /// behind a dialog or a menu does not hear of it, so each of them says so.
    pub(crate) fn pointer_down(&mut self, _: PointerButton, at: PointerEvent, tx: &mut Tx) {
        self.steady.down = Some((tx.clock(), [at.window_x, at.window_y]));
        self.guide_hears(tx);
        tx.live_only();
    }

    /// The press that calls this moves what is around it, and the next click of
    /// a double click would land on something else. `scale` is how many times
    /// larger everything in the window is after it.
    pub(crate) fn shield_press(&mut self, scale: f32, tx: &mut Tx) {
        if let Some(press) = tx.press_point() {
            self.steady.shield = Some(Shield {
                wait: Wait::begin(wake::SHIELD, tx),
                over: Some([press.window_x / scale, press.window_y / scale]),
            });
        }
    }

    /// Whether a shield went away, and the window has to be drawn without it.
    pub(super) fn poll_question(&mut self, tx: &mut Tx) -> bool {
        let steady = &mut self.steady;
        let waits = [&mut steady.turned, &mut steady.replaced, &mut steady.chose];
        for wait in waits.into_iter().flatten() {
            wait.poll(wake::RESULT, tx);
        }
        let lifted = Guard::poll(&self.steady.guard, tx) | self.poll_shield(tx);
        self.steady.settle(self.acts(), tx);
        lifted
    }
    /// The message that covers the window while a patch comes has gone. The keyboard is
    /// where it was before that, which can be a card, and the next Delete was not meant for
    /// the one that is there now. So it only stays on the control that asked for the patch.
    /// Otherwise it goes to where a press does nothing.
    pub(crate) fn loaded(&mut self, tx: &mut Tx) {
        self.steady.loaded = false;
        let from = self.steady.asked_from.take();
        if !self.nothing_over() {
            // What came up instead has it.
            return;
        }
        let back = self.steady.goes_back();
        if back || from.is_none() || tx.focused() != from.as_deref() {
            tx.focus(crate::ui::REST, tx.focus_visible());
        }
    }
    /// The same where nothing has covered the window. Nobody has moved the keyboard then,
    /// and it only leaves what is another thing by now.
    pub(super) fn patch_loaded(&mut self, tx: &mut Tx) {
        // What lies over the window gives focus back when it goes, and that can be to a
        // card.
        if self.session.replacing || !self.nothing_over() {
            return;
        }
        if std::mem::take(&mut self.steady.loaded) {
            self.steady.asked_from = None;
            let back = self.steady.goes_back();
            if back || AREAS.iter().any(|area| tx.focus_within(area)) {
                tx.focus(crate::ui::REST, tx.focus_visible());
            }
        }
    }
    /// Whether a result has just turned round what the button for the audio does. Then no key
    /// starts or stops the audio, on it or as a shortcut: that was meant for what it did
    /// before. The pointer has the shield for that, and a screen reader says what it is on.
    pub(crate) fn audio_waits(&self, tx: &Tx) -> bool {
        tx.by_keys() && self.steady.waits(&self.steady.turned, tx)
    }
    /// Whether a result has just made something else of what this command acts on: the
    /// audio, the patch, or what is selected in it.
    fn command_waits(&self, command: Command, tx: &Tx) -> bool {
        let steady = &self.steady;
        // To end the audio is the same in every patch.
        let audio = command == Command::ToggleAudio;
        let replaced = command.changes_patch() || audio && !self.started();
        audio && self.audio_waits(tx)
            || steady.waits(&steady.replaced, tx) && replaced
            || steady.waits(&steady.chose, tx) && command.acts_on_focus() && !self.aims_at_one(tx)
    }
    /// Whether a card or a cable has focus and a command is only about that, whatever is
    /// selected.
    fn aims_at_one(&self, tx: &Tx) -> bool {
        let key = tx.focused().filter(|_| tx.focus_within("board"));
        let Some(key) = key else {
            return false;
        };
        let many = |id: &str| self.editor.selected.iter().any(|other| other == id);
        match key.strip_prefix("node-") {
            Some(id) => self.editor.selected.len() < 2 || !many(id),
            None => key.starts_with("cable-"),
        }
    }

    /// Hears every key before anything else does, also when nothing has focus. Says
    /// whether it does nothing: see `Guard::key`.
    pub(crate) fn key_first(&mut self, key: &KeyEvent, tx: &mut Tx) -> bool {
        self.steady.settle(self.acts(), tx);
        self.steady.presses += u64::from(!tx.key_repeat());
        if self.recording.is_some() && crate::ui::shortcuts::record(self, key, tx) {
            return true;
        }
        self.guide_hears(tx);
        let command = crate::shortcuts::resolve_at(&self.settings, key, tx.physical_key());
        // The board has some to itself, and a field others. The same keys are for the
        // control there.
        let here = |command: &Command| {
            let board = !command.needs_canvas_focus() || tx.focus_within("board");
            board && !(command.edits_text() && tx.text_focused())
        };
        let command = command.filter(here);
        let acts = command.is_some_and(Command::acts_on_focus);
        let waits = command.is_some_and(|command| self.command_waits(command, tx));
        Guard::key(&self.steady.guard, key, acts, waits, tx)
    }
    fn poll_shield(&mut self, tx: &mut Tx) -> bool {
        if let Some(asked) = &mut self.steady.asked {
            asked.poll(wake::QUESTION, tx);
        }
        let Some(shield) = &mut self.steady.shield else {
            return false;
        };
        shield.wait.poll(wake::SHIELD, tx);
        if shield.wait.drawing.is_some() {
            return false;
        }
        if recent(shield.wait.at, tx) {
            let left = shield.wait.at + tx.double_click_interval() - tx.clock();
            tx.wake_after_key(wake::SHIELD, Duration::from_secs_f64(left.max(0.)));
            return false;
        }
        self.steady.shield = None;
        true
    }

    /// Whether this press on `on` answers the question on screen, and is not a
    /// click that was meant for what was there before.
    pub(crate) fn answers(&mut self, on: &str, tx: &Tx) -> bool {
        // Keys and screen readers press without a point.
        tx.press_point().is_none() || self.question_read(tx) && self.takes(on, tx)
    }

    /// The same for a press outside the dialog, which has no point to tell.
    pub(crate) fn dismisses(&self, tx: &Tx) -> bool {
        tx.by_keys() || self.question_read(tx)
    }

    fn question_read(&self, tx: &Tx) -> bool {
        !self
            .steady
            .asked
            .as_ref()
            .is_some_and(|asked| recent(asked.at, tx))
    }

    /// Whether a press on `on` counts. The second click of a double click only
    /// does on what had the first, because a list can move under the pointer or
    /// come up there in between.
    pub(crate) fn takes(&mut self, on: &str, tx: &Tx) -> bool {
        let Some(press) = tx.press_point() else {
            return true;
        };
        let point = (press.window_x, press.window_y);
        let again = self.steady.pressed.as_ref().is_some_and(|last| {
            let stray = (point.0 - last.point.0)
                .abs()
                .max((point.1 - last.point.1).abs());
            recent(last.at, tx) && stray < STRAY && last.on != on
        });
        if !again {
            self.steady.pressed = Some(Press {
                at: tx.clock(),
                point,
                on: on.to_owned(),
            });
        }
        !again
    }
}

impl Steady {
    /// The button for the audio is about to be drawn, and stops it or starts it.
    pub(crate) fn draws_audio(&self, stops: bool) {
        let mut audio = self.audio.get();
        if audio.stops != stops {
            let frame = self.guard.borrow().frame;
            if audio.frame != frame {
                (audio.frame, audio.before) = (frame, audio.stops);
            }
            audio.stops = stops;
            self.audio.set(audio);
        }
    }
    /// Whether that button reads on screen that it stops the audio. A key goes to the
    /// window as it is about to be drawn, where the button can be another one already,
    /// whoever has turned it round. This says what can have been read, and so what the key
    /// was for.
    pub(crate) fn audio_stops(&self, tx: &Tx) -> bool {
        let audio = self.audio.get();
        if audio.frame == tx.frame_id() {
            audio.before
        } else {
            audio.stops
        }
    }

    /// Whether a key waits for this, because it cannot have been read yet. Once it is on
    /// screen, whoever goes somewhere has seen it: see `Guard::aimed`.
    fn waits(&self, wait: &Option<Wait>, tx: &Tx) -> bool {
        let aimed = self.guard.borrow().aimed;
        let seen = |wait: &Wait| wait.drawing.is_none() && wait.drawn < aimed;
        wait.as_ref()
            .is_some_and(|wait| recent(wait.at, tx) && !seen(wait))
    }

    /// Looks at what the next key would do, before a result or a key can change it. What is
    /// another thing since the last time is the person's own doing, and no key waits for it.
    pub(super) fn settle(&mut self, now: Acts, tx: &Tx) {
        if now.top == Top::default() && self.under.as_deref() != tx.focused() {
            self.under = tx.focused().map(str::to_owned);
        }
        self.guard.borrow_mut().settle(tx);
        let Some(was) = self.acts.replace(now) else {
            return;
        };
        if was.audio != now.audio {
            self.turned = None;
        }
        if was.patch != now.patch {
            self.replaced = None;
        }
        if was.chosen != now.chosen {
            self.chose = None;
        }
    }
    /// A result was handled, and this is what the next key would have done before it and
    /// what it would do now. `focus` is whether it has asked for that.
    pub(super) fn came(&mut self, was: Acts, now: Acts, focus: bool, tx: &mut Tx) {
        self.acts = Some(now);
        if was.audio != now.audio {
            // Whatever ends the audio may do it at once, unless it was there to start it.
            let turned = match now.audio {
                Some(true) => was.audio == Some(false),
                Some(false) => true,
                None => false,
            };
            self.turned = turned.then(|| Wait::begin(wake::RESULT, tx));
        }
        if was.patch != now.patch {
            self.replaced = Some(Wait::begin(wake::RESULT, tx));
        }
        if was.chosen != now.chosen {
            self.chose = Some(Wait::begin(wake::RESULT, tx));
        }
        let other = was.top != now.top || was.patch != now.patch;
        self.guard.borrow_mut().came(other, focus, tx);
    }
    /// Focus leaves the patch that was there before. A press that does not count may not
    /// give it back to that. Says whether one just has.
    fn goes_back(&self) -> bool {
        let mut guard = self.guard.borrow_mut();
        let guard = &mut *guard;
        guard.left = Some(guard.frame);
        // Nobody may have looked yet at what the last one was on.
        for focus in guard.refocus.iter_mut().chain([&mut guard.press.focus]) {
            focus.leaves_patch();
        }
        guard
            .gave
            .take()
            .is_some_and(|mut focus| focus.leaves_patch())
    }
    /// Whether results wait for the next frame, because somebody has done something in this
    /// one. `changed` is whether what comes of the last one changes the window now.
    pub(super) fn results_wait(&mut self, changed: bool) -> bool {
        self.let_go = changed && !self.let_go;
        let guard = self.guard.borrow();
        self.let_go || guard.own == Some(guard.frame)
    }
    /// How often somebody has pressed something.
    pub(super) fn presses(&self) -> u64 {
        let guard = self.guard.borrow();
        self.presses + guard.press.number + guard.told
    }
    /// The same when they asked for the result that is being handled now, if they did.
    pub(super) fn asking(&self) -> Option<u64> {
        self.asking
    }
    /// A result is about to be handled that was asked for then. Returns what was there.
    pub(super) fn asking_for(&mut self, asked: Option<u64>) -> Option<u64> {
        std::mem::replace(&mut self.asking, asked)
    }

    /// The place of the shield in a window of this size, while there is one: its
    /// left, top, width and height.
    pub(crate) fn shielded(&self, w: f32, h: f32) -> Option<[f32; 4]> {
        let over = match &self.shield {
            Some(shield) => shield.over,
            None => Some(self.guard.borrow().held_at()?),
        };
        Some(match over {
            Some([x, y]) => [x - STRAY, y - STRAY, 2. * STRAY, 2. * STRAY],
            None => [0., 0., w, h],
        })
    }

    /// Follows how the text of a dialog is scrolled in a pane of this height.
    pub(crate) fn follow(&self, dialog: Dialog, pane: f32) -> impl Fn(ScrollPos) + 'static {
        let note = self.note(dialog, pane);
        move |at| note(&|scrolled| scrolled.offset = at.offset[1])
    }
    /// The same for the room that the text has when there is no error.
    pub(crate) fn measure(
        &self,
        dialog: Dialog,
        pane: f32,
    ) -> impl Fn([f32; 4], &mut Tx) + 'static {
        let note = self.note(dialog, pane);
        move |[_, _, _, height], tx| {
            note(&|scrolled| scrolled.room = height);
            tx.live_only();
        }
    }
    /// The same for the text itself, which has the height `space` around it. The
    /// window is drawn again if the text became too short to stay where it is.
    pub(crate) fn fit(
        &self,
        dialog: Dialog,
        pane: f32,
        space: f32,
    ) -> impl Fn([f32; 4], &mut Tx) + 'static {
        let note = self.note(dialog, pane);
        let scrolled = self.scrolled.clone();
        move |[_, _, _, height], tx| {
            let before = scrolled.get().held();
            note(&|scrolled| scrolled.text = height + space);
            if scrolled.get().held() == before {
                tx.live_only();
            }
        }
    }
    /// The same for an error below the text.
    pub(crate) fn covers(&self, dialog: Dialog, pane: f32) -> impl Fn([f32; 4], &mut Tx) + 'static {
        let note = self.note(dialog, pane);
        let scrolled = self.scrolled.clone();
        move |[_, _, _, height], tx| {
            let before = scrolled.get().held();
            note(&|scrolled| scrolled.error = height);
            if scrolled.get().held() == before {
                tx.live_only();
            }
        }
    }
    fn note(&self, dialog: Dialog, pane: f32) -> impl Fn(&dyn Fn(&mut Scrolled)) + 'static {
        let scrolled = self.scrolled.clone();
        move |change| {
            let mut now = scrolled.get();
            if (now.dialog, now.pane) != (dialog, pane) {
                now = Scrolled {
                    dialog,
                    pane,
                    ..Default::default()
                };
            }
            change(&mut now);
            scrolled.set(now);
        }
    }

    /// The least height of the text that keeps it where it is scrolled to. If it
    /// got shorter than that, everything in it would jump down. There can be an `error`
    /// below it now.
    pub(crate) fn reach(&self, dialog: Dialog, pane: f32, error: bool) -> f32 {
        let mut at = self.scrolled.get();
        if (at.dialog, at.pane) == (dialog, pane) {
            if !error {
                at.error = 0.;
                self.scrolled.set(at);
            }
            at.held()
        } else {
            0.
        }
    }
    /// Whether this dialog is on screen already, so that what comes into it now
    /// takes the place of something else.
    pub(crate) fn shows(&self, dialog: Dialog) -> bool {
        let at = self.scrolled.get();
        at.dialog == dialog && at.room > 0.
    }

    /// The page of this dialog is scrolled to another place, or got another size.
    pub(crate) fn follow_page(&mut self, dialog: Dialog, at: ScrollPos, tx: &mut Tx) {
        tx.live_only();
        let mut guard = self.guard.borrow_mut();
        let [offset, most, height] = [at.offset[1], at.max[1], at.viewport[1]];
        if self.page.dialog != dialog || self.page.height == 0. {
            self.page = Page {
                dialog,
                offset,
                most,
                height,
                frame: guard.frame,
                before: None,
            };
            return;
        }
        let page = &mut self.page;
        // There is less to scroll, and it was farther down than that. What a press
        // brings is for the rule about pairs.
        let fell = most < page.most && offset >= most - 0.5 && offset < page.offset - 0.5;
        if height != page.height {
            if page.frame != guard.frame {
                (page.frame, page.before) = (guard.frame, Some(page.height));
            }
            page.height = height;
        }
        (page.offset, page.most) = (offset, most);
        if fell && guard.acted_in != Some(guard.frame) {
            guard.page_moves(tx);
        }
    }
    /// How high the page was before what has just come below it, if that is known. It
    /// is asked a frame after the one that draws it.
    pub(crate) fn page_was(&self) -> Option<f32> {
        if self.guard.borrow().frame <= self.page.frame + 1 {
            self.page.before
        } else {
            Some(self.page.height).filter(|height| *height > 0.)
        }
    }
    /// Whether the hand has moved the pointer, or pressed, dragged or scrolled
    /// something, until just now. Nothing may move by itself then.
    pub(crate) fn hand_at_work(&self) -> bool {
        let guard = self.guard.borrow();
        let soon = |at| guard.soon(at, guard.now);
        let hands = [guard.scrolled, guard.moved].into_iter().flatten();
        guard.went.is_some_and(soon)
            || soon(guard.press.at)
            || hands
                .into_iter()
                .any(|hand| guard.in_hand(hand) || soon(hand.at))
    }
    /// The page of the dialog moves by itself in this frame. No press in it counts
    /// until that can have been read, wherever the pointer was and whether it is one:
    /// a finger comes from nowhere, and a pointer can be on its way.
    pub(crate) fn page_moves(&self, tx: &mut Tx) {
        self.guard.borrow_mut().page_moves(tx);
    }

    /// What the last press that counted was on.
    #[cfg(test)]
    pub(crate) fn last(&self) -> Option<&str> {
        self.pressed.as_ref().map(|press| press.on.as_str())
    }

    /// Which control the rule takes the element at this path of the window for, if
    /// a press on it is a press on that control and not on one around it.
    #[cfg(test)]
    pub(crate) fn control(&self, path: &str) -> Option<u64> {
        let guard = self.guard.borrow();
        let around = path
            .rsplit_once('/')
            .map_or(0, |(around, _)| guard.along(around).len());
        let along = guard.along(path);
        along.get(around).map(|(_, on)| *on)
    }
    /// Whether the last press was held back.
    #[cfg(test)]
    pub(crate) fn refused(&self) -> bool {
        self.guard.borrow().press.refused
    }

    /// A patch was asked for with the control that has focus, or with a menu of it.
    pub(crate) fn asks(&mut self) {
        self.asked_from = self.under.clone();
    }
    /// A patch was asked for in another way, or it is there.
    pub(crate) fn asks_nowhere(&mut self) {
        self.asked_from = None;
    }
    /// Another patch is there. What was dragged in the one before has gone with it, and the
    /// rest of that press is for nothing in this one.
    pub(crate) fn patch_came(&mut self) {
        self.loaded = true;
        let mut guard = self.guard.borrow_mut();
        for drag in guard.drags.iter_mut().filter(|drag| drag.bound) {
            drag.takes = false;
        }
    }
    /// The message that covered the window while the patch came says it.
    pub(super) fn patch_was_told(&mut self) {
        self.loaded = false;
    }

    /// Moves focus as somebody does with Tab, for the tests and the pictures.
    #[cfg(any(test, feature = "inspection"))]
    pub(crate) fn tab_to(&self, tx: &mut Tx, key: impl Into<String>, ring: bool) {
        // The next frame brings it there.
        let mut guard = self.guard.borrow_mut();
        guard.own = Some(guard.frame + 1);
        tx.focus(key, ring);
    }
    /// Whether a key waits that would act on what has focus.
    #[cfg(test)]
    pub(crate) fn key_waits(&self) -> bool {
        let guard = self.guard.borrow();
        guard.brought.is_some_and(|it| guard.waits(it, guard.now))
    }

    /// The next dialog starts at its top, and somebody asked for it.
    pub(super) fn rewind(&mut self) {
        self.scrolled.set(Scrolled::default());
        self.page = Page::default();
        self.guard.borrow_mut().page = None;
        self.unasked = false;
        self.by_tab = false;
    }
}

// ---- The rule about presses ----

/// The key of what takes the presses that were not meant for what is under it.
pub(crate) const SHIELD: &str = "shield";
/// Marks the answers of a dialog. When one of them changes by itself, a press
/// that did not come with the pointer waits, wherever among them it lands.
pub(crate) struct Answers;
/// Marks what stands under the pointer for the control that was pressed last,
/// because that has moved away.
pub(crate) struct StandIn;
/// Marks what a double click means only once.
pub(crate) struct Once;
/// Says what a control stands for: the thing that a press on it acts on, as the file of
/// a plug-in or the ID of a device. What is in a row stands for the same as the row. With
/// another thing in its place it is another control, whatever it reads.
pub(crate) struct For(u64);
impl For {
    pub(crate) fn the(thing: impl std::hash::Hash) -> Self {
        let mut hash = Quick::default();
        thing.hash(&mut hash);
        Self(hash.finish())
    }
}
/// Marks what measures something: a level, a count, a percentage, a time. Its numbers
/// can change, and it is still the same control. All other numbers are a name.
pub(crate) struct Measures;
/// Says what a control does, where its words change by themselves and it still does
/// the same. So a press on its way counts, whatever the control reads by now. Only
/// for what is always safe to do, as to stop the audio. A reading that does
/// something else, as to start it, must not have the same mark.
pub(crate) struct Does(pub(crate) &'static str);

/// The rule about presses, for every control in the window.
///
/// - The second press of a pair acts only on the control that the first acted
///   on. Whatever the first one brought, moved or uncovered under the pointer
///   takes no press until a double click is over.
/// - What comes up or changes under a pointer that rests, whoever did it, takes no press
///   there for the same time after it can be read.
///
/// The view hands over the finished window, and this puts the question whether a
/// press counts before every handler of the pointer in it. So a new control has
/// to do nothing. Screen readers are never asked, and keys only by `Guard::key`.
///
/// A control is the same one as before if it has the same keys around it, stands `For`
/// the same thing and has the same words. The numbers of what `Measures` something may
/// change, and so may the words of what is dragged or double clicked: a card says that it
/// is selected after the first click. One that is marked with what it `Does` is known by
/// that in place of its words.
///
/// The second press on the same control counts, unless it is marked `Once`: a
/// double click on a plug-in of the library means one, and the sound is live.
///
/// `shield` is asked last, so that it is there in the same frame that uncovers
/// something.
pub(crate) fn guard(
    mut root: El,
    steady: &Steady,
    zoom: f32,
    shield: impl FnOnce() -> Option<El>,
) -> El {
    let mut walk = Walk::new(&steady.guard, false);
    walk.listen(&mut root);
    walk.visit(&mut root, 0, 0, None, None);
    let stamp = steady.guard.borrow_mut().drawn(walk, zoom);
    let shield = shield();
    steady.guard.borrow_mut().shielded |= shield.is_some();
    // Mounts anew whenever there are other controls, in the frame that draws them.
    let guard = steady.guard.clone();
    root.child(
        rune::el()
            .key(format!("controls-{stamp:x}"))
            .absolute(0., 0.)
            .size(0., 0.)
            .a11y_hidden()
            .on_mount_any(move |tx| guard.borrow_mut().drawing(tx)),
    )
    .children(shield)
}

thread_local! {
    /// The window that is being drawn.
    static DRAWN: RefCell<Rc<RefCell<Guard>>> = RefCell::default();
}
/// The view of this window begins.
pub(crate) fn begin(steady: &Steady) {
    DRAWN.set(steady.guard.clone());
}
/// `guard` for controls that a `memo` holds, which it cannot look into. They have
/// to go through this inside of the memo.
pub(crate) fn inside(mut held: El) -> El {
    let guard = DRAWN.with_borrow(Rc::clone);
    let mut walk = Walk::new(&guard, true);
    walk.visit(&mut held, INSIDE, 0, None, None);
    let mut now = guard.borrow_mut();
    let stamp = walk.stamp.finish();
    if stamp != now.stamp_inside {
        now.stamp_inside = stamp;
        let new = walk.hears.into_iter().collect();
        let had = std::mem::replace(&mut now.hears_inside, new);
        let new = walk.controls.into_iter().collect();
        let old = std::mem::replace(&mut now.inside, new);
        now.was_inside = Some((had, old));
    }
    drop(now);
    held
}

/// What the rule knows. Handlers and the view share it. Points are in pixels as
/// they are before the scale of the screen, so that they stay where they are when
/// the interface gets another size.
#[derive(Default)]
struct Guard {
    /// The size of the interface: how many of these pixels a point has.
    zoom: f32,
    /// What can be pressed: its place in the tree, and which control it is.
    controls: Controls,
    /// The places of the text fields among them.
    fields: Vec<u64>,
    /// What hears a key while it has focus, by its place.
    hears: Listeners,
    /// The same inside a `memo`, by its own key, and one number for all of them.
    inside: Controls,
    hears_inside: Listeners,
    stamp_inside: u64,
    /// The two as they were in the last redraw, if they are others in this one.
    was_inside: Option<(Listeners, Controls)>,
    /// The answers of dialogs: their place, their words, and which they are.
    answers: HashMap<u64, (u64, Vec<u64>)>,
    /// The dialogs and menus that are open, and whether each is a menu.
    surfaces: Vec<(u64, bool)>,
    /// Whether a shield lies over something in the window.
    shielded: bool,
    /// One number for all controls and their words, and how often they were drawn.
    stamp: u64,
    drawn: u64,
    /// The frame that has begun, and its time on the window's clock. What a hit
    /// calls has a clock that stands still, and goes by these.
    frame: u64,
    now: f64,
    /// How long after a press another one is the second of a pair.
    pair: f64,
    /// Since when what is drawn can be read.
    since: f64,
    /// The frame that draws other controls, until the next one has begun.
    drawing: Option<u64>,

    /// Where the pointer is, as far as the window was told.
    pointer: Option<[f32; 2]>,
    /// When it last went from one point to another.
    went: Option<f64>,
    /// It may be somewhere else, because a dialog was open until now, and where it
    /// turned up then.
    lost: bool,
    found: Option<[f32; 2]>,
    seen: Option<Seen>,
    /// When the hand itself last moved what is under the pointer, with a drag or
    /// the wheel, or by scrolling.
    moved: Option<Hand>,
    scrolled: Option<Hand>,
    /// Something else came under the resting pointer.
    held: Option<Held>,
    /// When a dialog closed, and the last press before that.
    uncovered: Option<(f64, u64)>,
    /// When answers changed without a press, and which they are now.
    changed: Option<(f64, Vec<u64>)>,
    /// When the page of a dialog moved by itself.
    page: Option<Wait>,
    /// The controls that no press has brought, and since when they can be read.
    came: HashMap<u64, f64>,
    /// When the window was drawn for the first time.
    opened: Option<f64>,

    press: Pressed,
    /// The last press that did something, and the frame in which it did.
    acted: Option<Acted>,
    acted_in: Option<u64>,
    /// The drags that are under way.
    drags: Vec<Dragged>,
    /// Where focus was before a press that does not count, and whether it has just been
    /// asked to go back there.
    refocus: Option<Focus>,
    gave: Option<Focus>,
    /// The frame in which focus left the patch before. A press in that still finds it there.
    left: Option<u64>,

    /// A result was handled, and what it did is not drawn yet.
    result: bool,
    /// The last redraw that shows what a result did, and the frame of it.
    showed: (u64, u64),
    /// Another patch lies there, or something else on top, and that is not drawn yet.
    other: bool,
    /// A result has moved focus in this frame, or has changed what lies on top and so what
    /// has it.
    steers: Option<u64>,
    /// What a result has put in the place of something else or has brought, by its place,
    /// and since when it can be read.
    fresh: HashMap<u64, (Hears, Shown)>,
    /// The last frame in which the person did something, until what came of it was seen.
    own: Option<u64>,
    /// The last frame in which a key was pressed that can take focus to another control, and
    /// does nothing else. Until that was seen as well.
    goes: Option<u64>,
    /// The last frame in which it did, or in which a press counted. Whoever did that had
    /// seen what was on screen by then, so no key waits any longer for what an earlier
    /// frame has drawn.
    aimed: u64,

    /// What has keyboard focus, as it was last looked at.
    stands: Option<Stand>,
    /// Since when it can be read there, if a result has brought focus to it, or it to where
    /// focus is.
    brought: Option<Shown>,
    /// That is only drawn in this frame, and can be read when the next one begins.
    unread: bool,
    /// Where focus was before a press that does not count, what `brought` was then, and the
    /// frame that brings it back there.
    returns: Option<(Option<Stand>, Option<Shown>, u64)>,
    /// How often assistive technology has pressed something.
    told: u64,
    /// The key that is down.
    down: Option<Down>,
}
/// Since when something can be read, and the frame that has drawn it.
#[derive(Clone, Copy, PartialEq)]
struct Shown {
    at: f64,
    frame: u64,
}
/// A drag, by the place where it began. Another control can have that by now, and it is
/// still the same press.
struct Dragged {
    place: u64,
    /// What it is on stands for something, and so belongs to the patch.
    bound: bool,
    takes: bool,
}
/// What has keyboard focus: its place, and what there is at that.
#[derive(Clone, Copy, Default, PartialEq)]
struct Stand {
    place: u64,
    hears: Hears,
}
/// Something that can have focus, and what the keys do there.
#[derive(Clone, Copy, Default, PartialEq)]
struct Hears {
    /// What it stands for, at its place.
    who: u64,
    /// What it reads and does as well.
    reads: u64,
    /// The arrows and the like change its value, and do not only go on from it.
    turns: bool,
    /// It hears other keys itself, as a knob does digits.
    keys: bool,
}
type Listeners = HashMap<u64, Hears, BuildHasherDefault<Quick>>;
/// A key that went down: what had focus then, and whether it does nothing until it goes
/// down again.
struct Down {
    key: Key,
    on: Option<(u64, u64)>,
    dead: bool,
}

/// What was under the pointer when it was last looked at.
#[derive(Clone, Copy)]
struct Seen {
    point: [f32; 2],
    on: Option<u64>,
    stamp: u64,
    drawn: u64,
}
struct Held {
    at: f64,
    point: [f32; 2],
    /// The press that uncovered it, if one did. It can go on to act.
    by: Option<u64>,
}
#[derive(Clone, Copy)]
struct Hand {
    at: f64,
    frame: u64,
    /// How often the window had been drawn before that.
    drawn: u64,
}
/// A press that did something, and on which controls.
#[derive(Clone)]
struct Acted {
    press: u64,
    at: f64,
    point: [f32; 2],
    on: Vec<u64>,
}
/// The last press, whether it counts or not.
#[derive(Default)]
struct Pressed {
    number: u64,
    at: f64,
    point: [f32; 2],
    /// It is where the pointer was not known to be. Outside of an open dialog
    /// the window is not told where the pointer goes, and a finger has no way.
    leapt: bool,
    /// The controls it landed on, from the outside to the inside.
    on: Vec<(u64, u64)>,
    refused: bool,
    /// What had done something before it.
    before: Option<Acted>,
    /// What had focus before it, for `Guard::returns` and for the window.
    stood: (Option<Stand>, Option<Shown>),
    focus: Focus,
}
#[derive(Clone, Default)]
struct Focus {
    path: Option<String>,
    key: Option<String>,
    ring: bool,
}

/// Whether two points are as near to each other as those of a double click.
fn near(a: [f32; 2], b: [f32; 2], zoom: f32) -> bool {
    let stray = (a[0] - b[0]).abs().max((a[1] - b[1]).abs());
    stray < STRAY * zoom
}

/// Makes the numbers of places and controls, for each of them in every redraw. The
/// hash of the standard library also withstands input that was chosen to harm it,
/// which costs more than all the rest here.
#[derive(Clone, Copy, Default)]
struct Quick(u64);
impl Quick {
    fn add(&mut self, word: u64) {
        // Both halves of the product, so that every bit reaches all the others.
        let all = u128::from(self.0 ^ word ^ 0x9e37_79b9_7f4a_7c15) * 0xd6e8_feb8_6659_fd93;
        self.0 = all as u64 ^ (all >> 64) as u64;
    }
}
impl Hasher for Quick {
    fn write(&mut self, bytes: &[u8]) {
        for part in bytes.chunks(8) {
            let mut word = [0; 8];
            word[..part.len()].copy_from_slice(part);
            self.add(u64::from_le_bytes(word));
        }
        self.add(bytes.len() as u64);
    }
    fn write_u64(&mut self, word: u64) {
        self.add(word);
    }
    fn finish(&self) -> u64 {
        self.0
    }
}
/// Which control is at which place.
type Controls = HashMap<u64, u64, BuildHasherDefault<Quick>>;

/// The number of the place `part` inside of `place`.
fn step(place: u64, part: &str) -> u64 {
    let mut hash = Quick(place);
    hash.write(part.as_bytes());
    hash.finish()
}
/// The same for an element with this key, or for the one at `index` among its
/// neighbours if it has none. Rune leaves most keys as they are, and the path of
/// the others is `#` with their index.
fn own(place: u64, key: Option<&str>, index: usize) -> u64 {
    match key {
        Some(key) if key.is_empty() || key.starts_with('#') || key.contains('/') => {
            step(place, &rune::path_segment(key))
        }
        Some(key) => step(place, key),
        None => {
            let mut hash = Quick(place);
            hash.add(index as u64);
            hash.finish()
        }
    }
}
/// The same for a part of a path that Rune has made.
fn found(place: u64, part: &str) -> u64 {
    match part.strip_prefix('#').and_then(|index| index.parse().ok()) {
        Some(index) => own(place, None, index),
        None => step(place, part),
    }
}
/// What is in a `memo` is known by its last part alone, inside of this place.
const INSIDE: u64 = 1;

/// Adds what a control says. Of what `Measures` something only the letters count.
fn words(el: &El, measures: bool, to: &mut Quick) {
    let measures = measures || marked::<Measures>(el);
    let cold = el.cold.get_cold_only();
    let label = cold.and_then(|cold| cold.label.as_deref());
    let text = label.or_else(|| el.text.as_ref().map(|text| &*text.content));
    if let Some(text) = text {
        let counts = |c: &char| c.is_alphabetic() || !measures && !c.is_whitespace();
        // Three letters go into one number.
        let mut some = 0;
        for letter in text.chars().filter(counts) {
            if some >> 42 != 0 {
                to.add(some);
                some = 0;
            }
            some = some << 21 | u64::from(letter);
        }
        if some != 0 {
            to.add(some);
        }
    }
    if label.is_none() {
        let children = el.children.iter();
        children.for_each(|child| words(child, measures, to));
    }
}

fn mark<T: 'static>(el: &El) -> Option<&T> {
    let cold = el.cold.get_cold_only()?;
    cold.data.iter().find_map(|data| (**data).downcast_ref())
}
fn marked<T: 'static>(el: &El) -> bool {
    mark::<T>(el).is_some()
}

/// Goes through the window that is about to be drawn.
struct Walk<'a> {
    guard: &'a Rc<RefCell<Guard>>,
    /// It goes through what a `memo` holds, and not through the window.
    inside: bool,
    /// The control that was pressed last.
    last: Option<u64>,
    /// As in `Guard`, which only makes a map of them when they are others.
    controls: Vec<(u64, u64)>,
    hears: Vec<(u64, Hears)>,
    fields: Vec<u64>,
    answers: Vec<(u64, Quick, Vec<u64>)>,
    surfaces: Vec<(u64, bool)>,
    shielded: bool,
    stamp: Quick,
}

impl<'a> Walk<'a> {
    fn new(guard: &'a Rc<RefCell<Guard>>, inside: bool) -> Self {
        let now = guard.borrow();
        let last = now.acted.as_ref().and_then(|acted| acted.on.last());
        let (before, heard) = if inside {
            (&now.inside, &now.hears_inside)
        } else {
            (&now.controls, &now.hears)
        };
        Self {
            guard,
            inside,
            last: last.copied(),
            controls: Vec::with_capacity(before.len()),
            hears: Vec::with_capacity(heard.len()),
            fields: vec![],
            answers: vec![],
            surfaces: vec![],
            shielded: false,
            // Not the one that `Guard` begins with, even if there are no controls.
            stamp: Quick(1),
        }
    }

    /// `around` is the place of the nearest element with a key that `el` is in, `index`
    /// its place among its neighbours, `among` the answers it is in, and `thing` what that
    /// stands for.
    fn visit(
        &mut self,
        el: &mut El,
        around: u64,
        index: usize,
        among: Option<usize>,
        thing: Option<u64>,
    ) {
        // As Rune writes the path of an element, which is all that a hit tells.
        let place = match el.key.as_deref() {
            Some(SHIELD) => {
                self.shielded = true;
                return;
            }
            None => around,
            key => own(around, key, index),
        };
        // The row of a patch is another one in another patch.
        let own_thing = mark(el).map(|For(thing)| *thing);
        let thing = match (thing, own_thing) {
            (Some(around), Some(own)) => {
                let mut both = Quick(around);
                both.add(own);
                Some(both.finish())
            }
            (around, own) => own.or(around),
        };
        let mut among = among;
        if marked::<Answers>(el) {
            among = Some(self.answers.len());
            self.answers.push((place, Quick::default(), vec![]));
        }
        let at = own(around, el.key.as_deref(), index);
        // What it stands for, at its place.
        let mut who = Quick(at);
        if let Some(thing) = thing {
            who.add(thing);
        }
        let who = who.finish();
        let control = el.handlers.get().is_some();
        let control = control.then(|| self.control(el, at, who, index, among));
        let cold = el.cold.get_cold_only();
        let field = cold.is_some_and(|cold| cold.input.is_some());
        let scrolls = cold.is_some_and(|cold| cold.scroll.is_some());
        let focus = cold.map(|cold| &cold.focus);
        let keys = focus.is_some_and(|focus| focus.key.is_some());
        let turns = focus.is_some_and(|focus| focus.step.is_some());
        // A press in a field has no handler. It moves focus and the caret.
        if field {
            self.stamp.add(place);
            self.controls.push((place, place));
            self.fields.push(place);
        }
        if field || keys || turns || control.flatten().is_some() {
            let mut reads = Quick(control.flatten().unwrap_or(who));
            if let Some(checked) = cold.and_then(|cold| cold.a11y.checked) {
                reads.add(checked as u64);
            }
            // Not whether it is grey. Who presses it then waits for just this control.
            let hears = Hears {
                who,
                reads: reads.finish(),
                turns,
                keys: keys && !field,
            };
            // Whether something is on is no other control for a press, but it is for a key.
            self.stamp.add(hears.reads);
            self.hears.push((self.at(el, at, index), hears));
        }
        if scrolls {
            let guard = self.guard.clone();
            let before = el.handlers.on_scroll_offset.take();
            el.handlers.on_scroll_offset = Some(Rc::new(move |at: ScrollPos| {
                if let Some(before) = &before {
                    before(at);
                }
                if !matches!(at.source, ScrollSource::None | ScrollSource::Programmatic) {
                    let mut guard = guard.borrow_mut();
                    guard.scrolled = guard.by_hand();
                }
            }));
        }
        for (index, child) in el.children.iter_mut().enumerate() {
            self.visit(child, place, index, among, thing);
        }
    }
    /// Nothing in a `memo` knows what is around that.
    fn at(&self, el: &El, place: u64, index: usize) -> u64 {
        if self.inside {
            own(INSIDE, el.key.as_deref(), index)
        } else {
            place
        }
    }

    /// Puts the rule before every handler of the pointer that this element has. Returns
    /// which control it is, if it can be pressed or dragged.
    fn control(
        &mut self,
        el: &mut El,
        place: u64,
        who: u64,
        index: usize,
        among: Option<usize>,
    ) -> Option<u64> {
        let mut is = None;
        let has = &el.handlers;
        let presses = has.on_press.is_some()
            || has.on_double_press.is_some()
            || has.on_middle_press.is_some()
            || has.on_secondary_press.is_some()
            || has.modified_presses.is_some()
            || has.long_press.is_some();
        let drags = has.on_drag.is_some();
        let modal = has.modal.is_some();
        let wheel = has.gestures.as_ref().is_some_and(|g| g.wheel.is_some());
        // The words of what is dragged or double clicked can change.
        let stays = drags || has.on_double_press.is_some();
        if presses || drags {
            let on = if let Some(last) = self.last.filter(|_| marked::<StandIn>(el)) {
                last
            } else if stays {
                who
            } else if let Some(Does(what)) = mark(el) {
                step(who, what)
            } else {
                let mut all = Quick(who);
                words(el, false, &mut all);
                all.finish()
            };
            is = Some(on);
            self.stamp.add(place);
            self.stamp.add(on);
            if let Some((_, all, which)) = among.map(|i| &mut self.answers[i]) {
                all.add(on);
                which.push(on);
            }
            self.controls.push((self.at(el, place, index), on));
            let it = Control {
                guard: self.guard.clone(),
                place,
                on,
                bound: who != place,
                once: marked::<Once>(el),
                presses,
            };
            it.wrap(el);
        }
        if wheel {
            let guard = self.guard.clone();
            if let Some(gestures) = &mut el.handlers.gestures {
                if let Some(act) = gestures.wheel.take() {
                    gestures.wheel = Some(Rc::new(move |s, at, tx| {
                        let mut now = guard.borrow_mut();
                        now.moved = now.by_hand();
                        drop(now);
                        act(s, at, tx)
                    }));
                }
            }
        }
        if modal {
            self.surfaces.push((place, el.role_name() == "menu"));
            self.stamp.add(place);
            self.listen(el);
            let outside = step(place, "outside");
            let it = Control {
                guard: self.guard.clone(),
                place: outside,
                on: outside,
                bound: false,
                once: false,
                presses: true,
            };
            if let Some(modal) = &mut el.handlers.modal {
                if let Some(act) = modal.dismiss.take() {
                    modal.dismiss = Some(Rc::new(move |s, tx| it.outside(tx, |tx| act(s, tx))));
                }
            }
        }
        is
    }

    /// Hears where the pointer goes and is pressed. What is behind a dialog or a
    /// menu does not, so each of them listens for itself.
    fn listen(&self, el: &mut El) {
        let guard = self.guard.clone();
        let before = el.handlers.on_any_press.take();
        el.handlers.on_any_press = Some(Rc::new(move |s, button, at, tx| {
            if let Some(before) = &before {
                before(s, button, at, tx);
            } else {
                tx.live_only();
            }
            Guard::pressed(&guard, at, tx);
        }));
        let guard = self.guard.clone();
        let before = el.handlers.on_pointer_move.take();
        el.handlers.on_pointer_move = Some(Rc::new(move |s, at, tx| {
            if let Some(before) = &before {
                before(s, at, tx);
            } else {
                tx.live_only();
            }
            let mut guard = guard.borrow_mut();
            let point = [at.window_x * guard.zoom, at.window_y * guard.zoom];
            guard.moves(point, tx.clock());
        }));
    }
}

/// One control as it is drawn now.
#[derive(Clone)]
struct Control {
    guard: Rc<RefCell<Guard>>,
    place: u64,
    on: u64,
    /// See `Dragged`.
    bound: bool,
    once: bool,
    /// It does something when it is pressed, and not only when it is dragged.
    presses: bool,
}

impl Control {
    /// Only touches the handlers that there are. Rune keeps the rare ones aside, and
    /// the first change there, even to nothing, makes room for all of them.
    fn wrap(self, el: &mut El) {
        let has = &mut *el.handlers;
        if let Some(act) = has.on_press.clone() {
            let it = self.clone();
            has.on_press = Some(Rc::new(move |s, tx| it.pressed(tx, |tx| act(s, tx))));
        }
        if let Some(act) = has.on_secondary_press.clone() {
            let it = self.clone();
            has.on_secondary_press = Some(Rc::new(move |s, at, tx| {
                // A screen reader asks for a menu without a click.
                if tx.by_keys() || tx.press_clicks() == 0 {
                    it.told(tx);
                    act(s, at, tx);
                } else {
                    it.takes(tx, |tx| act(s, at, tx));
                }
            }));
        }
        if let Some(act) = has.on_double_press.clone() {
            let it = self.clone();
            has.on_double_press = Some(Rc::new(move |s, tx| it.pressed(tx, |tx| act(s, tx))));
        }
        if let Some(act) = has.on_middle_press.clone() {
            let it = self.clone();
            has.on_middle_press = Some(Rc::new(move |s, tx| it.pressed(tx, |tx| act(s, tx))));
        }
        if has.modified_presses.is_some() {
            for press in has
                .modified_presses
                .iter_mut()
                .flat_map(|all| all.iter_mut())
            {
                let (it, act) = (self.clone(), press.handler.clone());
                press.handler = Rc::new(move |s, tx| it.pressed(tx, |tx| act(s, tx)));
            }
        }
        if let Some(mut held) = has.long_press.clone() {
            if let Some(act) = held.on_press.take() {
                let it = self.clone();
                held.on_press = Some(Rc::new(move |s, at, tx| {
                    it.takes(tx, |tx| act(s, at, tx));
                }));
            }
            has.long_press = Some(held);
        }
        if let Some(mut source) = has.app_drag.clone() {
            if let Some(give) = source.payload.take() {
                let guard = self.guard.clone();
                source.payload = Some(Rc::new(move |s| {
                    let refused = guard.borrow().press.refused;
                    (!refused).then(|| give(s)).flatten()
                }));
            }
            has.app_drag = Some(source);
        }
        if let Some(act) = has.on_drag.clone() {
            has.on_drag = Some(Rc::new(move |s, drag, tx| {
                if self.drags(drag.phase, tx) {
                    act(s, drag, tx);
                }
            }));
        }
    }

    /// Keys and screen readers press without a point.
    fn pressed(&self, tx: &mut Tx, act: impl FnOnce(&mut Tx)) {
        if tx.press_point().is_none() {
            self.told(tx);
            act(tx);
        } else {
            self.takes(tx, act);
        }
    }

    /// A press outside of a dialog or a menu has no point to tell either.
    fn outside(&self, tx: &mut Tx, act: impl FnOnce(&mut Tx)) {
        let pointed = !tx.by_keys() && self.guard.borrow().press.at == tx.clock();
        if pointed {
            self.takes(tx, act);
        } else {
            self.told(tx);
            act(tx);
        }
    }
    /// A key was heard before it came here.
    fn told(&self, tx: &mut Tx) {
        if !tx.by_keys() {
            let mut guard = self.guard.borrow_mut();
            guard.hear(tx);
            guard.told += 1;
        }
    }

    fn takes(&self, tx: &mut Tx, act: impl FnOnce(&mut Tx)) {
        if !self.guard.borrow_mut().takes(self, tx) {
            return;
        }
        act(tx);
        let mut guard = self.guard.borrow_mut();
        let stands = guard.stands.map(|stand| stand.place);
        if guard.press.on.iter().any(|(at, _)| Some(*at) == stands) {
            // It was meant for what has focus, so that is known by now.
            guard.brought = None;
        }
        // A press that did nothing is not the first of a pair.
        if !tx.live_only {
            guard.acted(self.on);
        }
    }

    /// Whether this phase of a drag counts. All of them do, or none, unless another patch
    /// has come: see `Steady::patch_came`.
    fn drags(&self, phase: Phase, tx: &mut Tx) -> bool {
        let mut guard = self.guard.borrow_mut();
        let place = self.place;
        if phase == Phase::Down {
            let takes = guard.takes(self, tx);
            guard.drags.retain(|drag| drag.place != place);
            guard.drags.push(Dragged {
                place,
                bound: self.bound,
                takes,
            });
            // Of what can be pressed as well, the press says it.
            if takes && !self.presses {
                guard.acted(self.on);
            }
            return takes;
        }
        let drag = guard.drags.iter().find(|drag| drag.place == place);
        // Where nothing could be dragged when the button went down, the press says it.
        let takes = drag.map_or(!guard.press.refused, |drag| drag.takes);
        if phase == Phase::Up {
            guard.drags.retain(|drag| drag.place != place);
        } else if takes {
            guard.moved = guard.by_hand();
        }
        if !takes {
            tx.live_only();
        }
        takes
    }
}

impl Guard {
    /// Whether `at` is less than a double click before `then`.
    fn soon(&self, at: f64, then: f64) -> bool {
        (0. ..self.pair).contains(&(then - at))
    }
    fn near(&self, a: [f32; 2], b: [f32; 2]) -> bool {
        near(a, b, self.zoom)
    }

    fn held_at(&self) -> Option<[f32; 2]> {
        let held = self.held.as_ref()?;
        Some(held.point.map(|part| part / self.zoom))
    }

    /// The window as it is about to be drawn. Returns one number for its controls.
    fn drawn(&mut self, walk: Walk, zoom: f32) -> u64 {
        self.zoom = zoom;
        self.drawn += 1;
        self.since = self.now;
        self.other = false;
        // What comes of it in the same frame is of the result as well, until somebody does
        // something in that.
        let again = self.showed.1 == self.frame && self.own != Some(self.frame);
        let result = std::mem::take(&mut self.result) || again && self.showed.0 > 0;
        if result {
            self.showed = (self.drawn, self.frame);
        }
        let come = walk.surfaces.iter().any(|at| !self.surfaces.contains(at));
        let old = std::mem::replace(&mut self.surfaces, walk.surfaces);
        let gone = |at: &&(u64, bool)| !self.surfaces.contains(at);
        let gone: Vec<_> = old.iter().filter(gone).copied().collect();
        if !gone.is_empty() && self.acted_in == Some(self.frame) {
            // The pointer is where it was pressed. A press beside a menu goes on to
            // what it is on, and nothing may lie over that.
            let had = self.acted.as_ref().map_or(&[][..], |had| &had.on);
            let beside = |(at, menu)| menu && had.contains(&step(at, "outside"));
            if !gone.into_iter().all(beside) {
                self.held = Some(Held {
                    at: self.since,
                    point: self.press.point,
                    by: Some(self.press.number),
                });
            }
        } else if gone.iter().any(|(_, menu)| !menu) {
            // A menu covers nothing but its own place.
            self.uncovered = Some((self.since, self.press.number));
            self.lost = true;
        } else if come {
            self.uncovered = None;
        }
        let before = std::mem::take(&mut self.answers);
        for (place, words, which) in walk.answers {
            let words = words.finish();
            let other = before.get(&place).is_some_and(|(old, _)| *old != words);
            // Not after a press, which the rule about pairs is for.
            if other && (result || self.acted_in != Some(self.frame)) {
                self.changed = Some((self.since, which.clone()));
            }
            self.answers.insert(place, (words, which));
        }
        self.shielded = walk.shielded;
        // Most redraws show the same controls, and nothing is new with them.
        let stamp = walk.stamp.finish();
        if stamp != self.stamp {
            self.stamp = stamp;
            self.fields = walk.fields;
            let new = walk.hears.into_iter().collect();
            let had = std::mem::replace(&mut self.hears, new);
            let new = walk.controls.into_iter().collect();
            let old = std::mem::replace(&mut self.controls, new);
            self.come(&had, &old, false, result);
            // What has focus is gone, and so that goes somewhere else.
            let on = self.stands.map(|stand| stand.place);
            let gone = |on| had.contains_key(&on) && !self.hears.contains_key(&on);
            if result && on.is_some_and(gone) {
                self.steers = Some(self.frame);
            }
        }
        if let Some((had, old)) = self.was_inside.take() {
            self.come(&had, &old, true, result);
        }
        self.stamp
    }
    /// Notes what was not there before. For the keys that is only what a result has brought
    /// or put in the place of something else. For the pointer it is every control. Where
    /// nobody knows where that is, nothing else tells that one of them came up under it.
    fn come(&mut self, had: &Listeners, old: &Controls, inside: bool, result: bool) {
        // While the window itself comes up, all of it is new.
        if self.pair == 0. || self.drawn == 1 {
            return;
        }
        let now = self.now;
        let mut fresh = std::mem::take(&mut self.fresh);
        let mut came = std::mem::take(&mut self.came);
        fresh.retain(|_, (_, shown)| self.waits(*shown, now));
        came.retain(|_, at| self.soon(*at, now));
        let (hears, controls) = if inside {
            (&self.hears_inside, &self.inside)
        } else {
            (&self.hears, &self.controls)
        };
        if result {
            // A press comes before the redraw of its frame, and what it did is drawn with
            // the result. What it was on is theirs if it is still the same control, and only
            // selected or switched on by now.
            let acted = self.acted.as_ref();
            let acted = acted.filter(|_| self.acted_in == Some(self.frame));
            let theirs = |place| {
                let on = controls.get(place);
                on.is_some_and(|on| acted.is_some_and(|acted| acted.on.contains(on)))
            };
            let new = hears.iter();
            let new = new.filter(|(place, hears)| had.get(place) != Some(hears) && !theirs(*place));
            let shown = Shown {
                at: now,
                frame: self.frame,
            };
            fresh.extend(new.map(|(place, hears)| (*place, (*hears, shown))));
        }
        // The rule about pairs is for what a press brings.
        let pressed = |had: &Acted| self.soon(had.at, now);
        let pressed = !result && self.acted.as_ref().is_some_and(pressed);
        if !pressed && self.opened.is_some_and(|at| !self.soon(at, now)) {
            let old: HashSet<_> = old.values().collect();
            let new = controls.values().filter(|on| !old.contains(on));
            came.extend(new.map(|on| (*on, now)));
        }
        (self.fresh, self.came) = (fresh, came);
    }

    /// A result was handled. `other` is whether another patch is there or something else
    /// lies on top, and `focus` whether it has moved that.
    fn came(&mut self, other: bool, focus: bool, tx: &Tx) {
        self.result = true;
        self.other |= other;
        // What somebody did before that has been looked at.
        self.own = None;
        if other || focus {
            // Between two frames, the next one shows it.
            self.steers = Some(self.frame + u64::from(tx.frame_id() == 0));
        }
    }

    /// The pointer went to this point. While a dialog is open, nothing says where
    /// it goes outside of that. So the first move after it tells where it was.
    fn moves(&mut self, point: [f32; 2], at: f64) {
        if std::mem::take(&mut self.lost) {
            let known = self.pointer.is_some_and(|at| self.near(at, point));
            self.found = (!known).then_some(point);
        }
        if self.pointer != Some(point) {
            self.went = Some(at);
        }
        self.pointer = Some(point);
    }

    /// Other controls are drawn in this frame. The next one begins when they are
    /// on screen, which can take longer than a double click.
    fn drawing(&mut self, tx: &mut Tx) {
        tx.live_only();
        // What a drag changes is in the hand, and every frame counts there. But no
        // place may stay held because nothing looked at it again.
        if self.drags.is_empty() || self.held.is_some() {
            self.drawing = Some(tx.frame_id());
            tx.wake_after_key(wake::CONTROLS, Duration::ZERO);
        }
    }

    /// Whether the window has to be drawn again, without the shield.
    fn poll(guard: &Rc<RefCell<Self>>, tx: &mut Tx) -> bool {
        let mut now = guard.borrow_mut();
        // The last frame can have moved focus and nothing else. That is in sight since
        // then, or since now if there is more to see.
        let at = if now.drawing.is_some() {
            tx.clock()
        } else {
            now.now
        };
        let frame = now.frame;
        let shown = Shown { at, frame };
        let again = frame == tx.frame_id();
        (now.frame, now.now) = (tx.frame_id(), tx.clock());
        now.pair = tx.double_click_interval();
        if now.opened.is_none() {
            now.opened = Some(tx.clock());
        }
        match now.drawing {
            Some(frame) if frame == now.frame => {
                tx.wake_after_key(wake::CONTROLS, Duration::ZERO);
            }
            Some(_) => {
                now.drawing = None;
                let before = now.since;
                now.since = now.now;
                let clock = now.now;
                if let Some((at, _)) = now.uncovered.as_mut().filter(|(at, _)| *at == before) {
                    *at = clock;
                }
                if let Some((at, _)) = now.changed.as_mut().filter(|(at, _)| *at == before) {
                    *at = clock;
                }
                if let Some(held) = now.held.as_mut().filter(|held| held.at == before) {
                    held.at = clock;
                }
                let fresh = now.fresh.values_mut().map(|(_, shown)| &mut shown.at);
                for at in fresh.filter(|at| **at == before) {
                    *at = clock;
                }
                for at in now.came.values_mut().filter(|at| **at == before) {
                    *at = clock;
                }
            }
            None => {}
        }
        now.follow(shown, tx);
        if !again && std::mem::take(&mut now.unread) {
            let clock = now.now;
            if let Some(brought) = &mut now.brought {
                brought.at = clock;
            }
        }
        if let Some(page) = &mut now.page {
            page.poll(wake::CONTROLS, tx);
        }
        now.gave = now.refocus.clone();
        if let Some(focus) = now.refocus.take() {
            let (stands, brought) = now.press.stood;
            now.returns = Some((stands, brought, now.frame));
            focus.back(tx);
        }
        let mut lifted = false;
        if let Some(at) = now.held.as_ref().map(|held| held.at) {
            if now.soon(at, now.now) {
                let left = at + now.pair - now.now;
                tx.wake_after_key(wake::HELD, Duration::from_secs_f64(left.max(0.)));
            } else {
                now.held = None;
                lifted = true;
            }
        }
        drop(now);
        Self::look(guard, tx);
        lifted
    }

    /// Looks at what is under the pointer, first where that was before.
    fn look(guard: &Rc<RefCell<Self>>, tx: &mut Tx) {
        let now = guard.borrow();
        let Some(pointer) = now.pointer else {
            return;
        };
        let before = now.seen.map(|seen| seen.point);
        let (zoom, shielded) = (now.zoom, now.shielded);
        drop(now);
        for point in before
            .into_iter()
            .filter(|at| *at != pointer)
            .chain([pointer])
        {
            let guard = guard.clone();
            let [x, y] = point.map(|part| part / zoom);
            let pick = Pick::new().interactive(true);
            let look = move |hits: &[Picked], tx: &mut Tx| {
                let mut now = guard.borrow_mut();
                let on = now.on(hits).last().map(|(_, on)| *on);
                if now.saw(point, on) {
                    tx.wake_after_key(wake::HELD, Duration::from_secs_f64(now.pair));
                } else {
                    tx.live_only();
                }
            };
            // This runs in every frame, and to ask for one element costs far less.
            // Only the shield lies over what is meant.
            if shielded {
                tx.elements_at_with_any(x, y, pick, move |hits, tx| look(&hits, tx));
            } else {
                tx.element_at_with_erased(x, y, pick, move |_, hit, tx| look(hit.as_slice(), tx));
            }
        }
    }

    /// Whether something else has come under the pointer, which rests there.
    fn saw(&mut self, point: [f32; 2], on: Option<u64>) -> bool {
        let (stamp, drawn) = (self.stamp, self.drawn);
        let now = Seen {
            point,
            on,
            stamp,
            drawn,
        };
        let before = self.seen.replace(now);
        let Some(before) = before.filter(|before| before.point == point) else {
            return false;
        };
        // What a drag moves can go on for a while after it, on a spring. A list that is
        // scrolled tells of every frame in which it still moves.
        let dragged = self.moved.is_some_and(|hand| {
            let its_own = self.drawn <= hand.drawn + 1;
            self.in_hand(hand) || its_own && self.soon(hand.at, self.now)
        });
        let scrolled = self.scrolled.is_some_and(|hand| self.in_hand(hand));
        let by_hand = dragged || stamp == before.stamp && scrolled;
        // Where a control was pressed, nothing is something else as well: a press
        // there would take focus away.
        let press = &self.press;
        let had = self
            .acted
            .as_ref()
            .is_some_and(|had| had.press == press.number);
        let pressed = had && self.soon(press.at, self.now) && self.near(press.point, point);
        let other = on != before.on && (on.is_some() || pressed);
        let rests = self.pointer.is_some_and(|at| self.near(at, point));
        if !other || by_hand || !rests || !self.soon(self.since, self.now) {
            return false;
        }
        // It can also come there later than it was drawn.
        let at = if drawn == before.drawn {
            self.now
        } else {
            self.since
        };
        self.held = Some(Held {
            at,
            point,
            by: None,
        });
        true
    }
    /// Whether what the hand did then can still be what moves in this frame.
    fn in_hand(&self, hand: Hand) -> bool {
        self.frame <= hand.frame + 2
    }
    /// See `Steady::page_moves`.
    fn page_moves(&mut self, tx: &mut Tx) {
        self.page = Some(Wait {
            at: self.now,
            drawing: Some(self.frame),
            drawn: self.frame,
        });
        tx.wake_after_key(wake::CONTROLS, Duration::ZERO);
    }
    fn by_hand(&self) -> Option<Hand> {
        Some(Hand {
            at: self.now,
            frame: self.frame,
            drawn: self.drawn,
        })
    }

    /// The controls that a press on these elements lands on, which are in the
    /// order in which they lie over each other.
    fn on(&self, hits: &[Picked]) -> Vec<(u64, u64)> {
        let hit = hits.iter().find(|hit| hit.key() != Some(SHIELD));
        hit.map_or_else(Vec::new, |hit| self.along(hit.path()))
    }
    /// The controls on the way to the element at this path.
    fn along(&self, path: &str) -> Vec<(u64, u64)> {
        let places = self.places(path).into_iter();
        places.filter_map(|(at, on)| Some((at, on?))).collect()
    }
    /// The same with the places that have no control.
    fn places(&self, path: &str) -> Vec<(u64, Option<u64>)> {
        let mut place = 0;
        let mut all = vec![];
        for part in path.split('/') {
            let at = found(place, part);
            let control = self.controls.get(&at);
            let control = control.or_else(|| self.inside.get(&found(INSIDE, part)));
            all.push((at, control.copied()));
            // Not those without a key. `#!` is one that Rune had to write anew.
            if !part.starts_with('#') || part.starts_with("#!") {
                place = at;
            }
        }
        all
    }

    /// What has keyboard focus now, and what there is at that.
    fn standing(&self, tx: &Tx) -> Option<Stand> {
        let path = tx.focused_path()?;
        let place = self.places(path).last()?.0;
        let last = path.rsplit('/').next().unwrap_or_default();
        let inside = || self.hears_inside.get(&found(INSIDE, last));
        let hears = self.hears.get(&place).or_else(inside).copied();
        Some(Stand {
            place,
            hears: hears.unwrap_or_default(),
        })
    }
    /// Looks at what has keyboard focus, and whether a result did it if that is something
    /// else than before. `shown` is since when that is in sight.
    ///
    /// A result and what a key does are never drawn together. A result is handled when a
    /// frame begins, after a look at what was there, and drawn before the first key of the
    /// frame, which looks as well. So what is another thing at a look is of a result only if
    /// that has moved focus, or has put this where focus is. A press can come before that is
    /// drawn, and `come` tells the two apart.
    fn follow(&mut self, shown: Shown, tx: &Tx) {
        let now = self.standing(tx);
        let before = std::mem::replace(&mut self.stands, now);
        let frame = self.frame;
        // What somebody has done in one frame is seen at the latest when the next begins.
        let (own, goes) = (self.own.is_some(), self.goes);
        self.own.take_if(|at| *at != frame);
        self.goes.take_if(|at| *at != frame);
        self.steers.take_if(|at| frame > *at + 2);
        let Some(to) = now.filter(|_| now != before) else {
            if now.is_none() {
                self.brought = None;
            }
            return;
        };
        // Where it was before a press that does not count.
        self.returns.take_if(|(.., at)| frame > *at + 2);
        let back = self.returns.take_if(|(was, ..)| *was == now);
        if let Some((_, brought, _)) = back {
            self.brought = brought;
            return;
        }
        let inside = tx.focused_path().and_then(|path| path.rsplit('/').next());
        let inside = inside.and_then(|last| self.fresh.get(&found(INSIDE, last)));
        let new = self.fresh.get(&to.place).or(inside);
        let new =
            new.is_some_and(|(hears, shown)| *hears == to.hears && self.waits(*shown, tx.clock()));
        if before.is_some_and(|before| before.place == to.place) {
            self.brought = new.then_some(shown);
        } else if own {
            // They went there.
            self.brought = None;
            self.aimed = goes.unwrap_or(self.aimed);
        } else if self.steers.take().is_some() || new {
            self.brought = Some(shown);
        }
        // Otherwise it goes on from where it was, as what stands for a card that is out of
        // view hands it on. That does not change whose doing it is.
    }
    fn settle(&mut self, tx: &Tx) {
        let shown = Shown {
            at: tx.clock(),
            frame: self.frame,
        };
        self.follow(shown, tx);
    }
    /// The same when somebody does something. The window is drawn before that with what a
    /// result has changed.
    fn hear(&mut self, tx: &mut Tx) {
        let before = self.brought;
        self.settle(tx);
        if self.brought != before && self.brought.is_some() {
            self.unread = true;
            tx.wake_after_key(wake::CONTROLS, Duration::ZERO);
        }
        self.own = Some(self.frame);
        self.goes = None;
    }
    /// Whether what a result has brought still waits then: until it can have been read, or
    /// until somebody has gone anywhere since it is on screen. See `aimed`.
    fn waits(&self, shown: Shown, then: f64) -> bool {
        self.soon(shown.at, then) && shown.frame >= self.aimed
    }
    /// A key is about to go to what has focus, or to nothing. Says whether it does nothing,
    /// because it was meant for something else. What only moves focus always goes on, and
    /// so does what is typed. `acts` is whether the key is a shortcut that acts on what has
    /// focus or is selected, and `waits` whether it is one that waits by itself.
    ///
    /// - What a result has brought to where focus is, or focus to, takes no key that
    ///   changes anything, for as long as a press waits. That ends as soon as somebody
    ///   goes to another control or presses one, once it is on screen.
    /// - The repeats of a key act only where it went down. After that they do nothing
    ///   until it goes down again.
    fn key(
        guard: &Rc<RefCell<Self>>,
        key: &KeyEvent,
        acts: bool,
        waits: bool,
        tx: &mut Tx,
    ) -> bool {
        let mut now = guard.borrow_mut();
        if now.drawn == 0 {
            // A part of the window by itself, which is not drawn with the rule.
            return false;
        }
        now.pair = tx.double_click_interval();
        now.hear(tx);
        let stand = now.stands;
        let hears = stand.map(|stand| stand.hears).unwrap_or_default();
        let field = tx.text_focused();
        let types = field && !matches!(key.key, Key::Tab | Key::Escape | Key::Function(_));
        let changes = acts
            || match &key.key {
                Key::Enter | Key::Backspace | Key::Delete => true,
                Key::Text(text) if text == " " => !field,
                Key::Text(_) => hears.keys && !field,
                // With Ctrl they carry something along.
                Key::Left | Key::Right | Key::Up | Key::Down => {
                    hears.turns || hears.keys && key.mods.ctrl
                }
                Key::PageUp | Key::PageDown | Key::Home | Key::End => hears.turns,
                _ => false,
            };
        let on = stand.map(|stand| (stand.place, stand.hears.who));
        let mut dead = false;
        if tx.key_repeat() {
            let down = now.down.as_ref().filter(|down| down.key == key.key);
            dead = down.is_none_or(|down| down.dead || down.on != on);
        }
        let brought = now.brought.is_some_and(|it| now.waits(it, tx.clock()));
        let held = waits || changes && (brought || dead) || types && dead;
        let goes = match &key.key {
            Key::Tab | Key::Function(6) => true,
            Key::Left | Key::Right | Key::Up | Key::Down => !changes,
            Key::PageUp | Key::PageDown | Key::Home | Key::End => !changes,
            _ => false,
        };
        now.goes = (goes && !held).then_some(now.frame);
        if held || !tx.key_repeat() {
            now.down = Some(Down {
                key: key.key.clone(),
                on,
                dead: held,
            });
        }
        if held {
            tx.live_only();
        }
        held
    }

    /// A button of the pointer went down. This runs before all that the press
    /// does, and before it moves focus.
    fn pressed(guard: &Rc<RefCell<Self>>, at: PointerEvent, tx: &mut Tx) {
        let mut now = guard.borrow_mut();
        now.hear(tx);
        // What it brings has to be looked at before the next one, however late that frame is.
        tx.request_poll();
        let point = [at.window_x * now.zoom, at.window_y * now.zoom];
        // More than one of those that listen can hear the same press.
        let same = now.press.at == tx.clock() && now.press.point == point;
        let known = now.pointer.is_some_and(|at| now.near(at, point))
            && !now.found.is_some_and(|at| now.near(at, point));
        now.pointer = Some(point);
        now.lost = false;
        now.pair = tx.double_click_interval();
        // The hand has been somewhere else since then. If it goes back, it means it.
        let zoom = now.zoom;
        let far = |held: &&mut Held| !near(held.point, point, zoom);
        if let Some(held) = now.held.as_mut().filter(far) {
            held.at = f64::NEG_INFINITY;
            tx.request_poll();
        }
        now.press = Pressed {
            number: now.press.number + 1,
            at: tx.clock(),
            point,
            leapt: !known || same && now.press.leapt,
            on: vec![],
            refused: false,
            stood: (now.stands, now.brought),
            before: now.acted.clone(),
            focus: Focus {
                path: tx.focused_path().map(str::to_owned),
                key: tx.focused().map(str::to_owned),
                ring: tx.focus_visible(),
            },
        };
        if now.left == Some(now.frame) {
            now.press.focus.leaves_patch();
        }
        let page = now.page.as_ref();
        let moved = page.is_some_and(|page| now.soon(page.at, now.press.at));
        if now.other {
            // It was meant for what is still on screen, and that is gone.
            now.refuse(tx);
        }
        drop(now);
        if moved {
            // All of the page waits, also where there is nothing to press.
            let guard = guard.clone();
            let look = move |hits: Vec<Picked>, tx: &mut Tx| {
                let mut hits = hits.iter().filter(|hit| hit.key() != Some(SHIELD));
                let on = hits.next().map_or("", |hit| hit.path());
                if on.split('/').any(|part| PAGES.contains(&part)) {
                    guard.borrow_mut().refuse(tx);
                } else {
                    tx.live_only();
                }
            };
            tx.elements_at_with_any(at.window_x, at.window_y, Pick::new(), look);
        }
        let guard = guard.clone();
        let pick = Pick::new().interactive(true);
        tx.elements_at_with_any(at.window_x, at.window_y, pick, move |hits, tx| {
            let mut now = guard.borrow_mut();
            now.press.on = now.on(&hits);
            let last = now.press.on.last().copied();
            let on = last.map(|(_, on)| on);
            // A result can be drawn that no frame has looked at.
            if now.seen.is_some_and(|seen| now.showed.0 > seen.drawn) && now.saw(point, on) {
                tx.wake_after_key(wake::HELD, Duration::from_secs_f64(now.pair));
            }
            // What the next frame compares with. It can be long in coming.
            now.seen = Some(Seen {
                point,
                on,
                drawn: now.drawn,
                stamp: now.stamp,
            });
            // One that lands on nothing would still take focus away.
            if now.press.refused || !now.admits(last.map_or(0, |(_, on)| on)) {
                now.refuse(tx);
                return;
            }
            if let Some((_, on)) = last.filter(|(place, _)| now.fields.contains(place)) {
                now.acted(on);
            }
            // Whoever presses something has seen what is there. Not if a shield took it.
            if !hits.iter().any(|hit| hit.key() == Some(SHIELD)) {
                now.aimed = now.frame;
            }
            tx.live_only();
        });
    }

    /// Whether the last press may do something on this control.
    fn admits(&self, on: u64) -> bool {
        let press = &self.press;
        let soon = |at: f64| self.soon(at, press.at);
        let held = self
            .held
            .as_ref()
            .filter(|held| held.by != Some(press.number));
        if held.is_some_and(|held| soon(held.at) && self.near(held.point, press.point)) {
            return false;
        }
        let changed = self.changed.as_ref();
        let changed = changed.is_some_and(|(at, which)| soon(*at) && which.contains(&on));
        // The press that closes a menu can go on to what it is on.
        let uncovered = self
            .uncovered
            .is_some_and(|(at, by)| soon(at) && by != press.number);
        let came = self.came.get(&on).is_some_and(|at| soon(*at));
        if press.leapt && (changed || uncovered || came) {
            return false;
        }
        let first = press.before.as_ref();
        let first = first.filter(|first| soon(first.at) && self.near(first.point, press.point));
        first.is_none_or(|first| first.on.contains(&on))
    }

    fn takes(&mut self, it: &Control, tx: &mut Tx) -> bool {
        // Its words changed while the button was down.
        let other = |(place, on): &(u64, u64)| *place == it.place && *on != it.on;
        let press = &self.press;
        let before = press.before.as_ref();
        let again = it.once
            && before.is_some_and(|first| {
                first.on.contains(&it.on)
                    && self.soon(first.at, press.at)
                    && self.near(first.point, press.point)
            });
        if press.refused || again || press.on.iter().any(other) || !self.admits(it.on) {
            self.refuse(tx);
            return false;
        }
        true
    }

    /// The press does nothing, and does not move focus either: Delete would act
    /// on what has it.
    fn refuse(&mut self, tx: &mut Tx) {
        self.press.refused = true;
        self.refocus = Some(self.press.focus.clone());
        tx.request_poll();
        tx.live_only();
    }

    fn acted(&mut self, on: u64) {
        let press = &self.press;
        match &mut self.acted {
            Some(acted) if acted.press == press.number => acted.on.push(on),
            acted => {
                *acted = Some(Acted {
                    press: press.number,
                    at: press.at,
                    point: press.point,
                    on: vec![on],
                });
            }
        }
        self.acted_in = Some(self.frame);
    }
}

impl Focus {
    /// What lies on the patch before is no place to go back to. Says whether it was that.
    fn leaves_patch(&mut self) -> bool {
        let mut path = self.path.as_deref().unwrap_or_default().split('/');
        let there = path.any(|key| AREAS.contains(&key));
        if there {
            (self.path, self.key) = (None, Some(crate::ui::REST.into()));
        }
        there
    }
    fn back(self, tx: &mut Tx) {
        if tx.focused_path() == self.path.as_deref() {
            return;
        }
        match (self.path, self.key) {
            (Some(path), Some(key)) => {
                let around = path.rsplit_once('/').map_or("", |(around, _)| around);
                tx.focus_in_path(around, key, self.ring);
            }
            (None, Some(key)) => tx.focus(key, self.ring),
            _ => tx.blur(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec, Env};

    /// A frame can take longer than a double click. The poll of this app looks
    /// at the question two seconds late, as the one after such a frame would.
    #[test]
    fn the_wait_starts_when_the_question_is_on_screen() {
        let size = (300., 200.);
        let spec = AppSpec {
            poll: Some(|s: &mut State, _, tx| tx.clock() > 2. && s.poll_question(tx)),
            ..AppSpec::new("Question tests", size, State::default, |_, _| rune::el())
        };
        let mut rt = App::new(spec).headless_runtime(size, Env::new(true, 1.));
        rt.frame(0.016);
        rt.update(|s, tx| s.question_opened(tx));
        let mut read = |dt| {
            rt.frame(dt);
            let mut read = false;
            rt.update(|s, tx| read = s.dismisses(tx));
            read
        };
        assert!(read(1.9), "it came up two seconds ago");
        assert!(!read(0.2), "it is on screen only now");
        assert!(!read(0.4));
        // It waits once. Later frames do not put it off.
        assert!(read(0.2));
    }

    // ---- The rule about presses ----

    /// A window with a few controls, side by side or in each other's place. None of
    /// them knows of the rule.
    #[derive(Default)]
    struct Mini {
        steady: Steady,
        zoom: f32,
        /// The key of each control, its words and its left edge.
        has: Vec<(&'static str, &'static str, f32)>,
        /// How far everything is scrolled.
        down: f32,
        /// A dialog with one control in it.
        dialog: Option<&'static str>,
        text: rune::TextEdit,
        /// Until then no frame begins, as after one that takes long.
        late: f64,
        did: Vec<String>,
        /// What a press on a control does to the others.
        then: Option<fn(&mut Mini, &str)>,
    }
    const SIDE: f32 = 40.;
    const TOP: f32 = 100.;

    impl Mini {
        fn did(&mut self, what: impl Into<String>) {
            let what = what.into();
            self.did.push(what.clone());
            if let Some(then) = self.then {
                then(self, &what);
            }
        }
    }
    fn one(key: &'static str, words: &str) -> El {
        rune::el()
            .key(key)
            .role("button")
            .focusable(true)
            .size(SIDE, SIDE)
            .child(rune::text(words.to_owned()))
            .on_press(move |s: &mut Mini| s.did(key))
    }
    fn mini(s: &Mini, cx: &mut rune::Cx<Mini>) -> El {
        cx.press_on_return();
        begin(&s.steady);
        let mut root = rune::el().key("root").size(400., 300.);
        for &(key, words, x) in &s.has {
            let mut it = one(key, words);
            if key == "run" && words != "start" {
                it = it.data(Does("stop"));
            }
            if key.starts_with("bar") {
                it = it.on_drag(move |s: &mut Mini, drag: &mut rune::Drag, _| {
                    s.did.push(format!("{key} {:?}", drag.phase));
                });
            }
            if key.starts_with("menu") {
                it = it.on_secondary_press(move |s: &mut Mini, _, _| s.did(format!("{key} menu")));
            }
            if key.starts_with("card") {
                it = it.on_double_press(move |s: &mut Mini| s.did(format!("{key} twice")));
            }
            if key.starts_with("plus") {
                it = it.data(Measures);
            }
            if key.starts_with("check") {
                it = it.checked(s.did.len() % 2 == 1);
            }
            // Its words say nothing about what it stands for.
            if key.starts_with("row") {
                it = one(key, "Gate").data(For::the(words));
            }
            if key.starts_with("fader") {
                it = it.on_step(move |s: &mut Mini, steps, _: &mut Tx| {
                    s.did(format!("{key} {steps}"));
                });
            }
            if key.starts_with("knob") {
                it = it.on_key(move |s: &mut Mini, e: &KeyEvent, _: &mut Tx| {
                    let digit = matches!(&e.key, Key::Text(text) if text == "7");
                    if digit {
                        s.did(format!("{key} 7"));
                    }
                    digit
                });
            }
            // What stands for another one brings that in, and hands the keyboard on to it.
            if key.starts_with("stand") {
                it = it.on_focus_change(|s: &mut Mini, here, tx: &mut Tx| {
                    if here {
                        s.has.push(("other", "c", 200.));
                        tx.focus_when_shown("other", true);
                    }
                });
            }
            if key.starts_with("field") {
                it = rune::text_input(&s.text, rune::tok::TextStyle::new(12., 400.))
                    .key(key)
                    .size(SIDE, SIDE)
                    .on_edit(|s: &mut Mini| &mut s.text);
            }
            root = root.child(it.absolute(x, TOP - s.down));
        }
        root = root.on_wheel(|s: &mut Mini, wheel, _| {
            s.down -= wheel.dy;
            true
        });
        if let Some(key) = s.dialog {
            let role = if key.starts_with("line") {
                "menu"
            } else {
                "dialog"
            };
            let pane = rune::el()
                .key("pane")
                .role(role)
                .absolute(200., 0.)
                .size(200., 300.)
                .modal(true, |s: &mut Mini| {
                    s.dialog = None;
                    s.did("outside");
                });
            let answers = rune::el().key("answers").data(Answers);
            root = root.child(pane.child(answers.child(one(key, key))));
        }
        let shield = || {
            let [x, y, w, h] = s.steady.shielded(400., 300.)?;
            Some(rune::el().key(SHIELD).absolute(x, y).size(w, h))
        };
        guard(root, &s.steady, s.zoom, shield)
    }
    type Window = rune::Runtime<Mini>;
    fn open(has: &[(&'static str, &'static str, f32)]) -> Window {
        let mut rt = start(has);
        rt.frame(0.6);
        rt
    }
    fn start(has: &[(&'static str, &'static str, f32)]) -> Window {
        let size = (400., 300.);
        let spec = AppSpec {
            poll: Some(|s: &mut Mini, _, tx| {
                tx.clock() >= s.late && Guard::poll(&s.steady.guard, tx)
            }),
            ..AppSpec::new("Press tests", size, Mini::default, mini)
        };
        let has = has.to_vec();
        let app = App::new(spec).init(move || Mini {
            has,
            zoom: 1.,
            ..Default::default()
        });
        // As `State::key_first` does it.
        let app = app.on_key_capture(|s: &mut Mini, key, tx| {
            Guard::key(&s.steady.guard, key, false, false, tx)
        });
        let mut rt = app.headless_runtime(size, Env::new(true, 1.));
        rt.window_focus(true);
        rt.frame(0.);
        rt
    }
    /// The middle of a control whose left edge is at `x`.
    fn mid(x: f32) -> (f32, f32) {
        (x + SIDE / 2., TOP + SIDE / 2.)
    }
    fn tap(rt: &mut Window, (x, y): (f32, f32)) {
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
    }
    thread_local! {
        /// Whether `does` is of a result. Otherwise somebody does it with a key.
        static RESULTS: Cell<bool> = const { Cell::new(false) };
    }
    fn does(rt: &mut Window, act: impl FnOnce(&mut Mini)) {
        if RESULTS.get() {
            comes(rt, |s, _| act(s));
        } else {
            rt.update(|s, _| act(s));
        }
    }
    /// A result, as `State::result` lets it in. A plain `update` is the person's own.
    fn comes(rt: &mut Window, act: impl FnOnce(&mut Mini, &mut Tx)) {
        rt.update(|s, tx| {
            s.steady.guard.borrow_mut().settle(tx);
            let dialog = s.dialog;
            act(s, tx);
            let focus = tx.cold().is_some_and(|asks| asks.focus_to.is_some());
            let mut guard = s.steady.guard.borrow_mut();
            guard.came(s.dialog != dialog, focus, tx);
        });
    }
    fn change(rt: &mut Window, act: impl FnOnce(&mut Mini)) {
        does(rt, act);
        rt.frame(0.016);
        rt.frame(0.016);
    }
    #[track_caller]
    fn did(rt: &mut Window, expected: &[&str]) {
        assert_eq!(rt.state.did, expected);
        rt.state.did.clear();
    }

    #[test]
    fn the_second_press_of_a_pair_acts_only_on_what_had_the_first() {
        let mut rt = open(&[("first", "remove", 0.), ("other", "stop", SIDE)]);
        rt.state.then = Some(|s, what| {
            if what == "first" {
                s.has = vec![("other", "stop", 0.)];
            }
        });
        tap(&mut rt, mid(0.));
        rt.frame(0.1);
        tap(&mut rt, mid(0.));
        // A third click comes as fast as the second one.
        rt.frame(0.1);
        tap(&mut rt, mid(0.));
        did(&mut rt, &["first"]);
        // When the time is over, the first press counts.
        rt.frame(0.5);
        tap(&mut rt, mid(0.));
        did(&mut rt, &["other"]);
    }

    #[test]
    fn a_press_beside_the_first_is_no_second_one() {
        let mut rt = open(&[("first", "a", 0.), ("other", "b", SIDE)]);
        tap(&mut rt, mid(0.));
        tap(&mut rt, mid(SIDE));
        did(&mut rt, &["first", "other"]);
        // Less than eight points apart, but on two controls.
        rt.frame(0.6);
        let (x, y) = (SIDE, TOP + 20.);
        tap(&mut rt, (x - 3., y));
        tap(&mut rt, (x + 3., y));
        did(&mut rt, &["first"]);
    }

    #[test]
    fn the_same_control_takes_every_press() {
        // The number that it shows goes on, and it moves a little.
        let mut rt = open(&[("plus", "Copies: 1", 0.)]);
        rt.state.then = Some(|s, _| {
            let words = ["Copies: 2", "Copies: 3", "Copies: 4"];
            s.has = vec![("plus", words[s.did.len() - 1], s.did.len() as f32)];
        });
        for _ in 0..3 {
            tap(&mut rt, mid(0.));
        }
        did(&mut rt, &["plus"; 3]);
    }

    #[test]
    fn a_button_that_says_something_else_is_another_one() {
        let mut rt = open(&[("audio", "stop copy", 0.)]);
        rt.state.then = Some(|s, _| s.has = vec![("audio", "stop main audio", 0.)]);
        tap(&mut rt, mid(0.));
        tap(&mut rt, mid(0.));
        did(&mut rt, &["audio"]);
        rt.frame(0.6);
        tap(&mut rt, mid(0.));
        did(&mut rt, &["audio"]);
    }

    #[test]
    fn what_can_be_double_clicked_may_change_its_words() {
        let mut rt = open(&[("card", "Reverb", 0.)]);
        rt.state.then = Some(|s, _| s.has = vec![("card", "Reverb, selected", 0.)]);
        tap(&mut rt, mid(0.));
        tap(&mut rt, mid(0.));
        assert_eq!(rt.state.did.last().unwrap(), "card twice");
    }

    #[test]
    fn a_press_that_did_nothing_is_not_the_first_of_a_pair() {
        // On both sides of its edge, and near enough for a pair.
        let mut rt = open(&[("near", "a", 100.)]);
        let (edge, y) = (100., TOP + 20.);
        tap(&mut rt, (edge - 3., y));
        did(&mut rt, &[]);
        tap(&mut rt, (edge + 3., y));
        did(&mut rt, &["near"]);
    }

    /// Something comes up at the pointer, which rests there and has never pressed.
    fn come_up(rt: &mut Window) {
        let (x, y) = mid(0.);
        rt.pointer_move(x, y);
        rt.frame(0.016);
        rt.frame(0.6);
        change(rt, |s| s.has = vec![("new", "remove", 0.)]);
    }

    #[test]
    fn what_comes_up_under_a_resting_pointer_waits() {
        for before in [vec![], vec![("old", "open", 0.)], vec![("new", "open", 0.)]] {
            let mut rt = open(&before);
            come_up(&mut rt);
            rt.frame(0.3);
            tap(&mut rt, mid(0.));
            did(&mut rt, &[]);
            rt.frame(0.6);
            tap(&mut rt, mid(0.));
            did(&mut rt, &["new"]);
        }
    }

    #[test]
    fn it_waits_from_the_first_frame_that_shows_it() {
        let mut rt = open(&[("first", "a", 200.)]);
        // The last press was somewhere else.
        tap(&mut rt, mid(200.));
        let (x, y) = mid(0.);
        rt.pointer_move(x, y);
        rt.frame(0.6);
        does(&mut rt, |s| s.has = vec![("new", "remove", 0.)]);
        rt.frame(0.016);
        tap(&mut rt, (x, y));
        did(&mut rt, &["first"]);
        rt.frame(0.6);
        tap(&mut rt, (x, y));
        did(&mut rt, &["new"]);
    }

    #[test]
    fn a_pointer_that_comes_to_it_does_not_wait() {
        let mut rt = open(&[]);
        rt.pointer_move(300., 20.);
        rt.frame(0.6);
        change(&mut rt, |s| s.has = vec![("new", "remove", 0.)]);
        tap(&mut rt, mid(0.));
        did(&mut rt, &["new"]);
        // Nor does one that leaves the place where it rested.
        let mut rt = open(&[]);
        come_up(&mut rt);
        let (x, y) = mid(0.);
        tap(&mut rt, (x + 12., y));
        did(&mut rt, &["new"]);
    }

    #[test]
    fn what_changes_while_the_button_is_down_takes_no_press() {
        let mut rt = open(&[("audio", "stop copy", 0.)]);
        let (x, y) = mid(0.);
        rt.pointer_move(x, y);
        rt.frame(0.6);
        rt.pointer_down(x, y);
        rt.frame(0.016);
        change(&mut rt, |s| s.has = vec![("audio", "stop main audio", 0.)]);
        // However long the button stays down.
        rt.frame(0.8);
        rt.pointer_up(x, y);
        rt.frame(0.016);
        did(&mut rt, &[]);
    }

    /// One that says what it does is the same in other words, and only then.
    #[test]
    fn a_control_is_known_by_what_it_does() {
        for (was, is, same) in [
            ("cancel", "stop", true),
            ("stop", "retry", true),
            ("stop", "start", false),
            ("start", "cancel", false),
        ] {
            let at = mid(0.);
            let new = |rt: &mut Window| change(rt, |s| s.has = vec![("run", is, 0.)]);
            let count = |rt: &mut Window, before: usize, how: &str| {
                let did = rt.state.did.len();
                assert_eq!(did, before + usize::from(same), "{was} to {is}, {how}");
            };
            // It changes by itself, under a pointer that rests.
            let mut rt = open(&[("run", was, 0.)]);
            rt.pointer_move(at.0, at.1);
            rt.frame(0.6);
            new(&mut rt);
            tap(&mut rt, at);
            count(&mut rt, 0, "at rest");
            // Under a finger, which nobody saw coming.
            let mut rt = open(&[("run", was, 0.)]);
            rt.frame(0.6);
            new(&mut rt);
            rt.pointer_down(at.0, at.1);
            rt.pointer_up(at.0, at.1);
            rt.frame(0.016);
            count(&mut rt, 0, "under a finger");
            // While the button is down.
            let mut rt = open(&[("run", was, 0.)]);
            rt.pointer_move(at.0, at.1);
            rt.frame(0.6);
            rt.pointer_down(at.0, at.1);
            rt.frame(0.016);
            new(&mut rt);
            rt.pointer_up(at.0, at.1);
            rt.frame(0.016);
            count(&mut rt, 0, "while it is pressed");
            // Between the two presses of a double click.
            let mut rt = open(&[("run", was, 0.)]);
            tap(&mut rt, at);
            new(&mut rt);
            tap(&mut rt, at);
            count(&mut rt, 1, "after a press");
        }
    }

    #[test]
    fn a_key_counts_where_somebody_went_and_a_screen_reader_always() {
        let mut rt = open(&[]);
        come_up(&mut rt);
        rt.update(|s, tx| s.steady.tab_to(tx, "new", true));
        rt.frame(0.016);
        rt.key(rune::KeyEvent {
            key: rune::Key::Text(" ".into()),
            mods: Default::default(),
        });
        rt.frame(0.016);
        did(&mut rt, &["new"]);
        rt.accessibility_action("new", rune::rune_a11y::Action::Click, None);
        rt.frame(0.016);
        did(&mut rt, &["new"]);
        // The pointer still does.
        tap(&mut rt, mid(0.));
        did(&mut rt, &[]);
    }

    fn key(rt: &mut Window, key: rune::Key) {
        rt.key(KeyEvent {
            key,
            mods: Default::default(),
        });
        rt.frame(0.);
    }
    fn repeat(rt: &mut Window, key: rune::Key) {
        rt.repeat_key(KeyEvent {
            key,
            mods: Default::default(),
        });
        rt.frame(0.016);
    }
    fn focused(rt: &Window) -> String {
        let mut all = rt.elements().into_iter();
        let on = all.find(|e| e.focused).and_then(|e| e.key);
        on.unwrap_or_default().to_string()
    }

    /// It makes no difference what the person did just before. A result is a result.
    #[test]
    fn no_key_before_it_makes_a_change_the_persons_own() {
        type Change = fn(&mut Mini, &mut Tx);
        let changes: [(&str, &str, Change); 3] = [
            ("another word", "first", |s, _| s.has[0].1 = "start"),
            ("focus goes on", "other", |_, tx| tx.focus("other", true)),
            ("what had it is gone", "", |s, _| {
                s.has.remove(0);
            }),
        ];
        for before in [Key::Tab, Key::Left, Key::Enter, Key::Function(9)] {
            for frames in 0..3 {
                for (what, to, change) in changes {
                    let case = format!("{before:?}, {frames} frames, {what}");
                    let mut rt = open(&[("first", "a", 0.), ("other", "b", 200.)]);
                    if before != Key::Tab {
                        key(&mut rt, Key::Tab);
                    }
                    key(&mut rt, before.clone());
                    rt.state.did.clear();
                    assert_eq!(focused(&rt), "first", "{case}");
                    comes(&mut rt, change);
                    for _ in 0..frames {
                        rt.frame(0.016);
                    }
                    key(&mut rt, Key::Enter);
                    assert_eq!(rt.state.did, [""; 0], "{case}");
                    rt.frame(0.6);
                    if !to.is_empty() {
                        assert_eq!(focused(&rt), to, "{case}");
                        key(&mut rt, Key::Enter);
                        assert_eq!(rt.state.did, [to], "{case}");
                    }
                }
            }
        }
    }
    /// And what did not come through the door is theirs, whatever it is and whoever says so.
    /// Only the pointer waits for that as well.
    #[test]
    fn no_key_waits_for_what_no_result_has_done() {
        type Change = fn(&mut Mini, &mut Tx);
        let changes: [(&str, &str, Change); 3] = [
            ("another word", "first", |s, _| s.has[0].1 = "start"),
            ("focus goes on", "other", |_, tx| tx.focus("other", true)),
            ("a question", "answer", |s, tx| {
                s.dialog = Some("answer");
                tx.focus("answer", true);
            }),
        ];
        for late in [false, true] {
            for frames in 0..3 {
                for (what, to, change) in changes {
                    let case = format!("{what}, late: {late}, {frames} frames");
                    let mut rt = open(&[("first", "a", 0.), ("other", "b", 200.)]);
                    key(&mut rt, Key::Tab);
                    if late {
                        // It was put off for longer than any key goes back.
                        rt.frame(3.);
                    }
                    rt.update(change);
                    for _ in 0..frames {
                        rt.frame(0.016);
                    }
                    key(&mut rt, Key::Enter);
                    assert_eq!(rt.state.did, [to], "{case}");
                }
            }
        }
    }
    /// The first key of all is one, and so is the first after focus was lost.
    #[test]
    fn a_key_with_nothing_focused_is_a_key() {
        for lost in [false, true] {
            let mut rt = open(&[("first", "a", 0.), ("other", "b", 200.)]);
            if lost {
                key(&mut rt, Key::Tab);
                rt.update(|_, tx| tx.blur());
                rt.frame(0.016);
            }
            assert_eq!(focused(&rt), "");
            // Both are there before the next frame.
            for key in [Key::Tab, Key::Enter] {
                rt.key(KeyEvent {
                    key,
                    mods: Default::default(),
                });
            }
            rt.frame(0.016);
            did(&mut rt, &["first"]);
        }
    }
    /// All that changes something waits, and nothing else does.
    #[test]
    fn only_keys_that_change_something_wait() {
        let text = |text: &str| Key::Text(text.into());
        let has = [
            ("fader", "a", 0.),
            ("knob", "b", 100.),
            ("first", "c", 200.),
        ];
        let bring = |on: &'static str| {
            let mut rt = open(&has);
            comes(&mut rt, move |_, tx| tx.focus(on, true));
            rt.frame(0.016);
            rt.frame(0.016);
            assert_eq!(focused(&rt), on);
            assert!(rt.state.steady.key_waits());
            rt
        };
        for (on, press, waits) in [
            ("fader", Key::Up, true),
            ("fader", Key::Right, true),
            ("fader", Key::PageUp, true),
            ("fader", Key::PageDown, true),
            ("knob", text("7"), true),
            ("knob", Key::Enter, true),
            ("first", Key::Enter, true),
            ("first", text(" "), true),
        ] {
            let mut rt = bring(on);
            key(&mut rt, press.clone());
            assert_eq!(rt.state.did.is_empty(), waits, "{press:?} on {on}");
            rt.frame(0.6);
            key(&mut rt, press.clone());
            assert!(!rt.state.did.is_empty(), "{press:?} on {on} later");
        }
        // Tab goes on, and where it goes was meant.
        let mut rt = bring("fader");
        key(&mut rt, Key::Tab);
        assert_eq!(focused(&rt), "knob");
        key(&mut rt, text("7"));
        did(&mut rt, &["knob 7"]);
        // Escape closes what came up by itself.
        let mut rt = open(&has);
        comes(&mut rt, |s, tx| {
            s.dialog = Some("answer");
            tx.focus("answer", true);
        });
        rt.frame(0.016);
        key(&mut rt, Key::Enter);
        did(&mut rt, &[]);
        key(&mut rt, Key::Escape);
        did(&mut rt, &["outside"]);
    }
    /// The repeats of a key act where it went down, and nowhere else until it is let go.
    #[test]
    fn a_held_key_acts_only_where_it_went_down() {
        let mut rt = open(&[("fader", "a", 0.), ("fader-2", "b", 200.)]);
        key(&mut rt, Key::Tab);
        key(&mut rt, Key::Up);
        repeat(&mut rt, Key::Up);
        assert_eq!(rt.state.did.len(), 2);
        rt.state.did.clear();
        // A result moves focus, and after the wait the key is still down.
        comes(&mut rt, |_, tx| tx.focus("fader-2", true));
        rt.frame(0.016);
        for _ in 0..12 {
            repeat(&mut rt, Key::Up);
            rt.frame(0.07);
        }
        assert_eq!(focused(&rt), "fader-2");
        did(&mut rt, &[]);
        // Not when focus comes back to it either.
        comes(&mut rt, |_, tx| tx.focus("fader", true));
        rt.frame(0.6);
        repeat(&mut rt, Key::Up);
        did(&mut rt, &[]);
        rt.frame(0.6);
        key(&mut rt, Key::Up);
        assert_eq!(rt.state.did.len(), 1);
        // Nor where the person's own key has moved it.
        let mut rt = open(&[("first", "a", 0.), ("fader", "b", 200.)]);
        rt.state.then = Some(|s, what| {
            if what == "first" {
                s.has.remove(0);
            }
        });
        key(&mut rt, Key::Tab);
        key(&mut rt, Key::Enter);
        rt.state.did.clear();
        key(&mut rt, Key::Tab);
        for _ in 0..12 {
            repeat(&mut rt, Key::Up);
            rt.frame(0.07);
        }
        did(&mut rt, &[]);
        key(&mut rt, Key::Up);
        assert_eq!(rt.state.did.len(), 1);
    }
    /// Where a control stands for something, that is what tells it from another one, and
    /// otherwise all that it reads does. Only what measures something may count on.
    #[test]
    fn a_control_is_what_it_stands_for() {
        for (name, was, is, same) in [
            ("row", "C:/Gate.vst3", "D:/Gate.vst3", false),
            ("first", "Gate 1", "Gate 2", false),
            ("first", "Mic (1)", "Mic (2)", false),
            ("first", "Gate", "Gate ", true),
            ("plus", "3 dropouts", "4 dropouts", true),
            ("plus", "3 dropouts", "3 clips", false),
        ] {
            let case = format!("{name}: {was} to {is}");
            let has = |words| vec![(name, words, 0.)];
            // For a key.
            let mut rt = open(&has(was));
            key(&mut rt, Key::Tab);
            comes(&mut rt, |s, _| s.has = has(is));
            rt.frame(0.016);
            rt.frame(0.016);
            key(&mut rt, Key::Enter);
            assert_eq!(!rt.state.did.is_empty(), same, "{case}, a key");
            // For a pointer that rests.
            let mut rt = open(&has(was));
            let at = mid(0.);
            rt.pointer_move(at.0, at.1);
            rt.frame(0.6);
            change(&mut rt, |s| s.has = has(is));
            tap(&mut rt, at);
            assert_eq!(!rt.state.did.is_empty(), same, "{case}, a press");
        }
    }
    /// What only hands the keyboard on makes nobody's change the person's, and no change
    /// of the person's another's. `ui\tests\keys.rs` has it over more than one frame.
    #[test]
    fn what_hands_the_keyboard_on_leaves_whose_doing_it_is() {
        for by_key in [true, false] {
            let mut rt = open(&[("first", "a", 0.), ("stand", "b", 100.)]);
            key(&mut rt, Key::Tab);
            if by_key {
                key(&mut rt, Key::Tab);
            } else {
                comes(&mut rt, |_, tx| tx.focus("stand", true));
            }
            // Focus goes there with the first of them, and is looked at in the next.
            for _ in 0..3 {
                rt.frame(0.016);
            }
            assert_eq!(focused(&rt), "other");
            assert_eq!(rt.state.steady.key_waits(), !by_key);
        }
    }
    /// What waits begins when it is on screen, and at rest there is no frame for that.
    #[test]
    fn a_window_at_rest_reads_what_the_last_key_was_held_for() {
        let mut rt = open(&[("first", "a", 0.), ("other", "b", 200.)]);
        key(&mut rt, Key::Tab);
        comes(&mut rt, |_, tx| tx.focus("other", true));
        key(&mut rt, Key::Enter);
        did(&mut rt, &[]);
        while let Some(wake) = rt.next_wake() {
            rt.frame(wake.as_secs_f64());
        }
        rt.frame(5.);
        key(&mut rt, Key::Enter);
        did(&mut rt, &["other"]);
    }
    /// Enter and Space do nothing for the time of a double click, and then they do.
    fn waits(rt: &mut Window, on: &str) {
        let space = || rune::Key::Text(" ".into());
        key(rt, rune::Key::Enter);
        key(rt, space());
        did(rt, &[]);
        rt.frame(0.016);
        key(rt, rune::Key::Enter);
        rt.frame(0.3);
        key(rt, space());
        did(rt, &[]);
        rt.frame(0.3);
        key(rt, rune::Key::Enter);
        rt.frame(0.016);
        key(rt, space());
        did(rt, &[on, on]);
    }

    /// The key was on its way to what had focus before. It can come before the next
    /// frame, too.
    #[test]
    fn a_key_waits_where_a_result_brought_focus() {
        for frames in 0..3 {
            let mut rt = open(&[("first", "a", 0.), ("other", "b", 200.)]);
            rt.update(|s, tx| s.steady.tab_to(tx, "first", true));
            rt.frame(0.016);
            key(&mut rt, rune::Key::Enter);
            did(&mut rt, &["first"]);
            for _ in 0..4 {
                rt.frame(0.016);
            }
            comes(&mut rt, |_, tx| tx.focus("other", true));
            for _ in 0..frames {
                rt.frame(0.016);
            }
            waits(&mut rt, "other");
        }
    }

    #[test]
    fn a_key_waits_on_what_came_to_stand_where_focus_is() {
        for frames in 0..3 {
            let mut rt = open(&[("first", "a", 0.)]);
            rt.update(|s, tx| s.steady.tab_to(tx, "first", true));
            for _ in 0..4 {
                rt.frame(0.016);
            }
            comes(&mut rt, |s, _| s.has = vec![("first", "b", 0.)]);
            for _ in 0..frames {
                rt.frame(0.016);
            }
            waits(&mut rt, "first");
        }
    }

    /// What a key does itself makes nobody wait, as when `on` reads `off` after it.
    #[test]
    fn a_key_never_waits_for_what_the_key_before_it_did() {
        let mut rt = open(&[("first", "on", 0.)]);
        rt.state.then = Some(|s, _| {
            let other = if s.has[0].1 == "on" { "off" } else { "on" };
            s.has[0].1 = other;
        });
        rt.update(|s, tx| s.steady.tab_to(tx, "first", true));
        rt.frame(0.016);
        for _ in 0..4 {
            key(&mut rt, rune::Key::Enter);
            did(&mut rt, &["first"]);
            rt.frame(0.016);
            rt.frame(0.016);
        }
    }

    /// A window at rest has no frames. The next one can be long after the last key, and
    /// what comes in it is not of that key.
    #[test]
    fn a_window_at_rest_does_not_take_a_change_for_that_of_the_last_key() {
        let mut rt = open(&[("first", "a", 0.)]);
        rt.update(|s, tx| s.steady.tab_to(tx, "first", true));
        rt.frame(0.016);
        key(&mut rt, rune::Key::Enter);
        did(&mut rt, &["first"]);
        // Only the frames that the window asks for.
        for _ in 0..9 {
            if let Some(wake) = rt.next_wake() {
                rt.frame(wake.as_secs_f64());
            }
        }
        assert_eq!(rt.next_wake(), None);
        comes(&mut rt, |s, _| s.has = vec![("first", "b", 0.)]);
        waits(&mut rt, "first");
    }

    /// The two are drawn together. That a press has switched something on is no doing of the
    /// result, and what the result has made another control of is no doing of the press.
    #[test]
    fn a_key_after_a_press_waits_for_what_a_result_did_in_the_same_frame() {
        for (words, held) in [("a", false), ("b", true)] {
            let mut rt = open(&[("check", "a", 0.)]);
            let at = mid(0.);
            rt.pointer_move(at.0, at.1);
            rt.frame(0.6);
            comes(&mut rt, |s, _| s.has = vec![("check", words, 0.)]);
            tap(&mut rt, at);
            assert_eq!(rt.state.did, ["check"]);
            assert_eq!(focused(&rt), "check");
            rt.frame(0.016);
            key(&mut rt, rune::Key::Enter);
            assert_eq!(rt.state.did.len() == 1, held, "{words}");
        }
    }

    #[test]
    fn a_press_that_does_not_count_moves_no_focus() {
        let mut rt = open(&[("first", "a", 0.), ("safe", "b", 200.)]);
        rt.state.then = Some(|s, what| {
            if what == "first" {
                s.has = vec![("other", "c", 0.), ("safe", "b", 200.)];
            }
        });
        tap(&mut rt, mid(0.));
        rt.update(|s, tx| s.steady.tab_to(tx, "safe", true));
        rt.frame(0.016);
        tap(&mut rt, mid(0.));
        rt.frame(0.016);
        did(&mut rt, &["first"]);
        let mut all = rt.elements().into_iter();
        let focused = all.find(|e| e.focused).and_then(|e| e.key);
        assert_eq!(focused.as_deref(), Some("safe"));
    }

    /// A press in a field has no handler that could be asked.
    #[test]
    fn a_field_that_came_up_takes_no_focus_from_a_second_press() {
        let mut rt = open(&[("first", "a", 0.)]);
        rt.state.then = Some(|s, _| s.has = vec![("field", "", 0.)]);
        let focused = |rt: &Window| rt.elements().iter().any(|e| e.focused);
        tap(&mut rt, mid(0.));
        rt.update(|_, tx| tx.blur());
        rt.frame(0.016);
        tap(&mut rt, mid(0.));
        rt.frame(0.016);
        assert!(!focused(&rt));
        rt.frame(0.6);
        tap(&mut rt, mid(0.));
        assert!(focused(&rt));
    }

    #[test]
    fn a_menu_opens_for_a_screen_reader_at_once_and_waits_for_the_pointer() {
        let mut rt = open(&[]);
        let (x, y) = mid(0.);
        rt.pointer_move(x, y);
        rt.frame(0.6);
        change(&mut rt, |s| s.has = vec![("menu", "a", 0.)]);
        let right = |rt: &mut Window| {
            rt.secondary_down(x, y);
            rt.secondary_up(x, y);
            rt.frame(0.016);
        };
        right(&mut rt);
        did(&mut rt, &[]);
        let ask = rune::rune_a11y::Action::ShowContextMenu;
        rt.accessibility_action("menu", ask, None);
        rt.frame(0.016);
        did(&mut rt, &["menu menu"]);
        rt.frame(0.6);
        right(&mut rt);
        did(&mut rt, &["menu menu"]);
    }

    /// The second click is there before the window has shown what the first did.
    #[test]
    fn a_slow_frame_does_not_use_up_the_wait() {
        let mut rt = open(&[("first", "a", 0.)]);
        rt.state.then = Some(|s, what| {
            if what == "first" {
                s.has = vec![("other", "b", 0.)];
            }
        });
        tap(&mut rt, mid(0.));
        let (x, y) = mid(0.);
        rt.state.late = 1.5;
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.9);
        did(&mut rt, &["first"]);
        rt.frame(0.6);
        tap(&mut rt, mid(0.));
        did(&mut rt, &["other"]);
    }

    /// What the wheel did is over. The next change is not the hand's.
    #[test]
    fn what_comes_up_long_after_the_wheel_waits() {
        let mut rt = open(&[]);
        let (x, y) = mid(0.);
        rt.pointer_move(x, y);
        rt.wheel_event(rune::WheelEvent::new(0., -10.).at(x, y));
        rt.frame(0.016);
        rt.frame(0.6);
        rt.frame(3.);
        rt.state.down = 0.;
        change(&mut rt, |s| s.has = vec![("new", "remove", 0.)]);
        tap(&mut rt, (x, y));
        did(&mut rt, &[]);
    }

    /// A list tells of every frame in which it is still scrolled. What moves after that
    /// is not the hand's, although the same controls are drawn.
    #[test]
    fn what_moves_by_itself_right_after_a_list_was_scrolled_waits() {
        #[derive(Default)]
        struct List {
            steady: Steady,
            above: f32,
            did: Vec<usize>,
        }
        fn view(s: &List, _: &mut rune::Cx<List>) -> El {
            begin(&s.steady);
            let row = |i: usize| {
                rune::el()
                    .key(format!("row-{i}"))
                    .role("button")
                    .focusable(true)
                    .size(200., SIDE)
                    .shrink_by(0.)
                    .child(rune::text(format!("row {i}")))
                    .on_press(move |s: &mut List| s.did.push(i))
            };
            let list = rune::col()
                .key("list")
                .size(200., 200.)
                .scroll(rune::ScrollSpec::default())
                .child(rune::el().size(200., s.above).shrink_by(0.))
                .children((0..20).map(row));
            let root = rune::el().key("root").size(200., 200.).child(list);
            guard(root, &s.steady, 1., || None)
        }
        for wait in [0., 0.1, 0.3] {
            let spec = AppSpec {
                poll: Some(|s: &mut List, _, tx| Guard::poll(&s.steady.guard, tx)),
                ..AppSpec::new("List tests", (200., 200.), List::default, view)
            };
            let mut rt = App::new(spec).headless_runtime((200., 200.), Env::new(true, 1.));
            rt.window_focus(true);
            rt.frame(0.);
            rt.frame(0.6);
            let mut press = |moves: bool| {
                rt.pointer_move(100., 100.);
                rt.frame(0.6);
                rt.wheel(100., 100., -2. * SIDE);
                for _ in 0..20 {
                    rt.frame(0.016);
                }
                rt.frame(wait);
                if moves {
                    rt.update(|s, tx| {
                        s.above += SIDE;
                        if RESULTS.get() {
                            s.steady.guard.borrow_mut().came(false, false, tx);
                        }
                    });
                    rt.frame(0.016);
                    rt.frame(0.016);
                }
                rt.pointer_down(100., 100.);
                rt.pointer_up(100., 100.);
                rt.frame(0.016);
                std::mem::take(&mut rt.state.did)
            };
            // What the wheel brought itself takes the press.
            assert_eq!(press(false), [4], "after {wait} s");
            assert_eq!(press(true), [0; 0], "after {wait} s");
        }
    }

    #[test]
    fn a_press_that_does_not_count_drags_nothing() {
        let mut rt = open(&[("first", "a", 0.)]);
        rt.state.then = Some(|s, what| {
            if what == "first" {
                s.has = vec![("bar", "level", 0.)];
            }
        });
        let drag = |rt: &mut Window| {
            let (x, y) = mid(0.);
            rt.pointer_down(x, y);
            rt.frame(0.016);
            rt.pointer_move(x, y - 60.);
            rt.frame(0.016);
            rt.pointer_up(x, y - 60.);
            rt.frame(0.016);
        };
        tap(&mut rt, mid(0.));
        drag(&mut rt);
        did(&mut rt, &["first"]);
        rt.pointer_move(mid(0.).0, mid(0.).1);
        rt.frame(0.6);
        drag(&mut rt);
        let all = rt.state.did.join(", ");
        assert!(all.contains("Down") && all.contains("Up"), "{all}");
    }

    #[test]
    fn what_the_wheel_brings_takes_the_next_press() {
        let mut rt = open(&[("low", "low", 0.)]);
        rt.state.down = -SIDE - 30.;
        rt.update(|_, _| {});
        let (x, y) = mid(0.);
        rt.pointer_move(x, y);
        rt.frame(0.6);
        rt.wheel_event(rune::WheelEvent::new(0., -SIDE - 30.).at(x, y));
        // It gets there on a spring.
        for _ in 0..40 {
            rt.frame(0.016);
        }
        assert_eq!(rt.state.down, 0.);
        tap(&mut rt, (x, y));
        did(&mut rt, &["low"]);
    }

    #[test]
    fn what_a_dialog_uncovers_waits() {
        // The one at the back is under the pointer when the dialog closes, and the
        // window was not told where the pointer went meanwhile.
        for elsewhere in [false, true] {
            let mut rt = open(&[("back", "back", 240.)]);
            change(&mut rt, |s| s.dialog = Some("answer"));
            rt.frame(0.6);
            let at = mid(240.);
            if !elsewhere {
                rt.pointer_move(at.0, at.1);
            }
            rt.frame(0.6);
            change(&mut rt, |s| s.dialog = None);
            rt.pointer_down(at.0, at.1);
            rt.pointer_up(at.0, at.1);
            rt.frame(0.016);
            did(&mut rt, &[]);
            rt.frame(0.6);
            tap(&mut rt, at);
            did(&mut rt, &["back"]);
        }
    }

    /// Outside of an open dialog, nothing says where the pointer goes. So a press
    /// can come from where nobody knew it was.
    #[test]
    fn what_a_key_opens_waits_for_a_pointer_that_was_lost() {
        let mut rt = open(&[]);
        let press = |rt: &mut Window| {
            rt.pointer_down(220., 20.);
            rt.pointer_up(220., 20.);
            rt.frame(0.016);
        };
        change(&mut rt, |s| s.dialog = Some("answer"));
        rt.frame(0.3);
        press(&mut rt);
        did(&mut rt, &[]);
        rt.frame(0.6);
        press(&mut rt);
        did(&mut rt, &["answer"]);
    }

    /// The key and the click are there before the next frame. The click is for what is on
    /// screen then, and never for what the key brings. Nor is the next one.
    #[test]
    fn no_click_is_for_what_a_key_brings_in_the_same_frame() {
        type Then = fn(&mut Mini, &str);
        let brings: [(&[&str], &str, (f32, f32), Then); 3] = [
            (&["first", "under"], "new", mid(0.), |s, _| {
                s.has[1] = ("new", "b", 0.);
            }),
            (&["first", "under"], "under", mid(0.), |s, _| {
                s.has[1].1 = "remove";
            }),
            (&["first"], "answer", (220., 20.), |s, _| {
                s.dialog = Some("answer");
            }),
        ];
        for (was, is, at, then) in brings {
            for finger in [false, true] {
                let mut rt = open(&[("first", "a", 300.), ("under", "b", 0.)]);
                let (x, y) = if finger { (1., 200.) } else { at };
                rt.pointer_move(x, y);
                rt.frame(0.6);
                key(&mut rt, Key::Tab);
                rt.frame(0.6);
                assert_eq!(focused(&rt), "first");
                rt.state.then = Some(then);
                rt.key(KeyEvent {
                    key: Key::Enter,
                    mods: Default::default(),
                });
                rt.pointer_down(at.0, at.1);
                rt.pointer_up(at.0, at.1);
                rt.frame(0.016);
                tap(&mut rt, at);
                did(&mut rt, was);
                rt.frame(0.6);
                tap(&mut rt, at);
                did(&mut rt, &[is]);
            }
        }
    }

    /// Whoever brings, changes or uncovers something, the pointer waits for it.
    #[test]
    fn a_result_is_no_other_thing_for_the_pointer() {
        type Test = (&'static str, fn());
        let all: [Test; 14] = [
            ("comes up", what_comes_up_under_a_resting_pointer_waits),
            ("first frame", it_waits_from_the_first_frame_that_shows_it),
            ("goes to it", a_pointer_that_comes_to_it_does_not_wait),
            (
                "is down",
                what_changes_while_the_button_is_down_takes_no_press,
            ),
            ("does", a_control_is_known_by_what_it_does),
            ("stands for", a_control_is_what_it_stands_for),
            ("the wheel", what_comes_up_long_after_the_wheel_waits),
            (
                "a list",
                what_moves_by_itself_right_after_a_list_was_scrolled_waits,
            ),
            ("uncovers", what_a_dialog_uncovers_waits),
            ("lost", what_a_key_opens_waits_for_a_pointer_that_was_lost),
            ("the window", a_window_that_opens_takes_the_first_press),
            (
                "a menu",
                a_menu_opens_for_a_screen_reader_at_once_and_waits_for_the_pointer,
            ),
            ("beside", a_menu_that_closes_holds_nothing_beside_it),
            (
                "another size",
                the_wait_is_the_same_at_another_size_of_the_interface,
            ),
        ];
        for (name, test) in all {
            let run = move || {
                RESULTS.set(true);
                test();
            };
            assert!(std::thread::spawn(run).join().is_ok(), "{name}");
        }
    }

    /// All of a window that opens is new, and not all of it is in its first frame.
    #[test]
    fn a_window_that_opens_takes_the_first_press() {
        let mut rt = start(&[]);
        change(&mut rt, |s| s.has = vec![("late", "late", 0.)]);
        let (x, y) = mid(0.);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
        did(&mut rt, &["late"]);
    }

    /// A finger has no way between two places. It opened this itself.
    #[test]
    fn a_finger_can_go_on_at_once_in_what_it_opened() {
        let mut rt = open(&[("opens", "open", 0.)]);
        rt.state.then = Some(|s, _| s.dialog = Some("answer"));
        for (x, y) in [mid(0.), (220., 20.)] {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.016);
            rt.frame(0.1);
        }
        did(&mut rt, &["opens", "answer"]);
    }

    /// Nobody presses three times in three places without looking.
    #[test]
    fn a_press_somewhere_else_ends_the_wait() {
        let mut rt = open(&[("far", "far", 0.), ("back", "back", 200.)]);
        change(&mut rt, |s| {
            s.down = TOP;
            s.dialog = Some("answer");
        });
        rt.frame(3.);
        rt.state.then = Some(|s, _| s.dialog = None);
        let [answer, far] = [220., 20.].map(|x| (x, 20.));
        tap(&mut rt, answer);
        tap(&mut rt, answer);
        did(&mut rt, &["answer"]);
        tap(&mut rt, far);
        tap(&mut rt, answer);
        did(&mut rt, &["far", "back"]);
    }

    /// It hides nothing but what is at its own place.
    #[test]
    fn a_menu_that_closes_holds_nothing_beside_it() {
        let mut rt = open(&[("far", "far", 0.)]);
        change(&mut rt, |s| s.dialog = Some("line"));
        rt.frame(0.6);
        change(&mut rt, |s| s.dialog = None);
        let (x, y) = mid(0.);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
        did(&mut rt, &["far"]);
    }

    /// The control that was pressed is gone, or it has moved away. Some things end
    /// when they lose focus.
    #[test]
    fn a_second_press_on_nothing_takes_no_focus_away() {
        for slow in [false, true] {
            let mut rt = open(&[("first", "a", 0.)]);
            rt.state.then = Some(|s, _| s.has = vec![("first", "b", 200.)]);
            tap(&mut rt, mid(0.));
            rt.update(|s, tx| s.steady.tab_to(tx, "first", true));
            if slow {
                rt.state.late = 1.5;
            }
            rt.frame(0.1);
            tap(&mut rt, mid(0.));
            rt.state.late = 0.;
            rt.frame(0.016);
            let focused = |rt: &Window| rt.elements().iter().any(|e| e.focused);
            assert!(focused(&rt), "{slow}");
            did(&mut rt, &["first"]);
            rt.frame(0.6);
            tap(&mut rt, mid(0.));
            assert!(!focused(&rt), "{slow}");
        }
    }

    /// The press that closes a menu goes on to what it is on. A second one there
    /// is another press on the same control.
    #[test]
    fn a_press_beside_a_menu_goes_on() {
        let mut rt = open(&[("menu", "a", 0.)]);
        change(&mut rt, |s| s.dialog = Some("line"));
        rt.frame(0.6);
        let (x, y) = mid(0.);
        rt.pointer_move(x, y);
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(0.016);
        did(&mut rt, &["outside", "menu menu"]);
    }

    /// The system itself acts on the title of a window, where no control can be
    /// asked. So something has to lie over it before the next click comes.
    #[test]
    fn the_shield_is_there_in_the_frame_that_closes_a_dialog() {
        let mut rt = open(&[]);
        change(&mut rt, |s| s.dialog = Some("answer"));
        rt.frame(0.6);
        rt.state.then = Some(|s, _| s.dialog = None);
        let (x, y) = rt.find("answer").unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        // No other frame has begun since then.
        rt.state.late = 9.;
        rt.frame(0.);
        did(&mut rt, &["answer"]);
        let shield = rt.state.steady.shielded(400., 300.);
        assert_eq!(shield, Some([x - 8., y - 8., 16., 16.]));
        assert!(rt.find(SHIELD).is_some());
        rt.state.late = 0.;
        rt.frame(0.1);
        rt.frame(0.6);
        assert!(rt.find(SHIELD).is_none());
    }

    #[test]
    fn the_second_press_after_one_outside_a_dialog_waits() {
        let mut rt = open(&[("back", "back", 0.)]);
        change(&mut rt, |s| s.dialog = Some("answer"));
        rt.frame(0.6);
        for _ in 0..2 {
            let (x, y) = mid(0.);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.016);
        }
        did(&mut rt, &["outside"]);
        rt.frame(0.6);
        tap(&mut rt, mid(0.));
        did(&mut rt, &["back"]);
    }

    #[test]
    fn the_wait_is_the_same_at_another_size_of_the_interface() {
        for zoom in [0.5, 1.5, 2.] {
            let mut rt = open(&[]);
            rt.state.zoom = zoom;
            rt.update(|_, _| {});
            rt.frame(0.6);
            come_up(&mut rt);
            tap(&mut rt, mid(0.));
            did(&mut rt, &[]);
            let shield = rt.state.steady.shielded(400., 300.).unwrap();
            let (x, y) = mid(0.);
            assert_eq!(shield, [x - 8., y - 8., 16., 16.], "{zoom}");
            rt.frame(0.6);
            tap(&mut rt, mid(0.));
            did(&mut rt, &["new"]);
        }
    }

    /// A hit tells no more than the path of what it is on, and Rune writes some of
    /// the keys anew for that.
    #[test]
    fn every_control_is_known_by_its_path() {
        const KEYS: [&str; 7] = ["plain", "a/b", "#3", "#p", "#p7", "50%/", "#!x"];
        let view = |s: &Mini, _: &mut rune::Cx<Mini>| {
            begin(&s.steady);
            let mut root = rune::el().key("root");
            for key in KEYS {
                let unnamed = rune::el()
                    .role("button")
                    .size(SIDE, SIDE)
                    .on_press(|s: &mut Mini| s.did("unnamed"));
                let both = rune::el().key(key).child(one(key, key)).child(unnamed);
                root = root.child(both);
            }
            guard(root, &s.steady, 1., || None)
        };
        let size = (400., 900.);
        let spec = AppSpec::new("Path tests", size, Mini::default, view);
        let mut rt = App::new(spec).headless_runtime(size, Env::new(true, 1.));
        rt.frame(0.);
        let all = rt.elements();
        let buttons = all.iter().filter(|e| e.role == "button");
        let known = buttons.filter_map(|e| rt.state.steady.control(&e.path));
        let known: HashSet<_> = known.collect();
        assert_eq!(known.len(), 2 * KEYS.len());
    }

    /// The window comes to rest after each wait, and nothing stays dead.
    #[test]
    fn a_wait_ends_by_itself_and_costs_no_frame_after_it() {
        let mut rt = open(&[]);
        assert_eq!(rt.next_wake(), None);
        come_up(&mut rt);
        assert!(rt.state.steady.shielded(400., 300.).is_some());
        let (mut time, mut frames) = (0., 0);
        while let Some(wake) = rt.next_wake().map(|wake| wake.as_secs_f64()) {
            rt.frame(wake);
            time += wake;
            frames += 1;
            assert!(time < 0.6 && frames < 6, "{frames} frames in {time} s");
        }
        assert_eq!(rt.state.steady.shielded(400., 300.), None);
        tap(&mut rt, mid(0.));
        did(&mut rt, &["new"]);
    }
}
