//! The quick guide: five steps on the real window, one at a time. It points at a
//! control and says what that is for. It never does anything itself: a step is passed
//! when somebody has done what it is about, whichever way they did it, and one whose
//! aim is met when it comes up is passed without being shown.
//!
//! Where it stands is in the settings, beside what versions up to 0.5.7 kept there. Those
//! had other steps, so only whether it was finished or turned down counts here.
use super::*;
use crate::audio_config::DeviceBackend;
use crate::settings::GuideState;
use std::cell::{Cell, RefCell};

/// What is known by one control each, in the order in which a newcomer needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Start,
    Add,
    Compare,
    Save,
    Share,
}
impl Step {
    pub(crate) const ALL: [Self; 5] = [
        Self::Start,
        Self::Add,
        Self::Compare,
        Self::Save,
        Self::Share,
    ];
    /// From 1, as it is shown and saved.
    pub(crate) fn number(self) -> usize {
        self as usize + 1
    }
    fn next(self) -> Option<Self> {
        Self::ALL.get(self.number()).copied()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Stage {
    #[default]
    Away,
    /// The strip asks a newcomer whether to run it.
    Offered,
    At(Step),
    Complete,
}

#[derive(Default)]
pub(crate) struct Guide {
    pub(crate) stage: Stage,
    /// The effect that was switched off or on since this step came up.
    switched: Option<String>,
    /// A preset was saved since then.
    saved: bool,
    /// The offer was announced.
    told: bool,
    pub(crate) shown: Shown,
}
/// What the window and the guide know of each other.
#[derive(Default)]
pub(crate) struct Shown {
    /// The step on screen, as a screen reader hears it. Where its control is depends on
    /// the window, so this is known when that has been drawn.
    pub(crate) words: RefCell<String>,
    /// Whether the card is on screen, as it was drawn last.
    pub(crate) away: Cell<Away>,
    /// The path of what has the keyboard, while that can be seen. The card keeps clear of it.
    pub(crate) focus: Option<String>,
    /// The part of the window that the card has left to the keyboard. It stays away until
    /// that leaves it, or it would come and go at every other control there.
    pub(crate) left: Option<&'static str>,
    /// Somebody wants the keyboard on the card, and it is not there yet.
    pub(crate) asked: bool,
    tell: Tell,
}
/// Why the card is not on screen. The strip has the guide alone then.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Away {
    #[default]
    No,
    /// It would lie over what has the keyboard.
    ForKeys,
    /// There is no room for it, or something else has that.
    NoRoom,
}
/// The part of the window that a path is in.
fn part(path: &str) -> Option<&'static str> {
    const PARTS: [&str; 7] = [
        "title-bar",
        "commands",
        "sidebar-",
        "board",
        "inspector",
        "notice",
        "status-bar",
    ];
    let mut keys = path.split('/');
    // The name of a panel is a part of its key.
    keys.find_map(|key| PARTS.into_iter().find(|part| key.starts_with(part)))
}
impl Shown {
    /// The strip has the guide alone.
    pub(crate) fn alone(&self) -> bool {
        self.away.get() != Away::No
    }
    /// The card is drawn again as soon as there is a place for it.
    pub(crate) fn come_back(&mut self) {
        self.left = None;
        self.away.set(Away::No);
    }
}
/// Whether the words of a step are still to be told.
#[derive(Clone, Copy, Default)]
enum Tell {
    #[default]
    No,
    Soon,
    At(f64),
}
/// How long the window has to be the one that the step stays in. An effect that was added
/// brings the inspector up a frame later.
const SETTLES: f64 = 0.2;

impl State {
    /// The first start with sound offers it to a new profile: see `Profile::load`. An
    /// answer ends the offer for good. Without one it goes with the program, and comes
    /// with the next sound.
    pub(crate) fn offer_guide(&mut self) {
        let before = &self.settings.tutorial;
        let new = before.guide.as_ref().is_some_and(|guide| guide.offer);
        if self.guide.stage == Stage::Away && new && !before.completed && !before.skipped {
            self.guide.stage = Stage::Offered;
        }
    }
    /// The way to answer the offer has come up in the strip, or nothing lies over it any
    /// more. In the smallest window a warning can have its place until now.
    pub(crate) fn tell_offer(&mut self, tx: &mut Tx) {
        if !std::mem::replace(&mut self.guide.told, true) {
            let words = "New to PatchTray? Run guide is in the engine status, below the board.";
            tx.announce(words, LiveRegion::Polite);
        }
    }
    /// Whether somebody can answer it: it is on screen, and nothing lies over that.
    pub(crate) fn offer_in_reach(&self) -> bool {
        self.guide.stage == Stage::Offered && self.nothing_over()
    }
    /// Whether it asks for an effect in the signal path.
    pub(super) fn guide_adds(&self) -> bool {
        self.guide.stage == Stage::At(Step::Add)
    }
    /// Whether it is on the window, its end as well.
    pub(crate) fn guiding(&self) -> bool {
        matches!(self.guide.stage, Stage::At(_) | Stage::Complete)
    }
    /// Starts it, or goes on where somebody has left it. Whoever asks for it while it
    /// runs only wants to be brought to it, as `ui::guide::bring` does.
    pub(crate) fn run_guide(&mut self) {
        if !matches!(self.guide.stage, Stage::At(_)) {
            self.guide_from(Some(self.goes_on_from()));
        }
    }
    /// The step at which somebody has left it.
    fn left_at(&self) -> Option<Step> {
        let left = self.settings.tutorial.guide.as_ref()?.step as usize;
        Step::ALL.get(left.checked_sub(1)?).copied()
    }
    /// The step that it would begin with.
    fn goes_on_from(&self) -> Step {
        let left = match self.left_at() {
            // There is nothing to compare any more without an effect, or without sound.
            Some(Step::Compare) => Some(Step::Start),
            left => left,
        };
        let from = |step| self.still_to_do(Some(step));
        // It would be over at once.
        let left = left.and_then(from).or_else(|| from(Step::Start));
        left.unwrap_or(Step::Start)
    }
    /// This step, or the first one after it that is still to be done.
    fn still_to_do(&self, mut step: Option<Step>) -> Option<Step> {
        while let Some(met) = step.filter(|step| self.is_met(*step)) {
            step = met.next();
        }
        step
    }
    /// Whether somebody has left it, and it goes on at a later step than the first.
    pub(crate) fn resumes_guide(&self) -> bool {
        let left = self.left_at().is_some_and(|step| step != Step::Start);
        self.guide.stage == Stage::Away && left && self.goes_on_from() != Step::Start
    }
    /// The next step, or the end after the last one.
    pub(crate) fn skip_step(&mut self) {
        if let Stage::At(step) = self.guide.stage {
            self.guide_from(step.next());
            self.tell_step();
        }
    }
    /// Ends it, or turns the offer down. It is not offered again, and goes on from here
    /// when somebody asks for it.
    pub(crate) fn leave_guide(&mut self, tx: &mut Tx) {
        let before = std::mem::take(&mut self.guide).stage;
        if matches!(before, Stage::Offered | Stage::At(_)) {
            let kept = &mut self.settings.tutorial;
            kept.skipped = true;
            kept.guide.get_or_insert_default().offer = false;
            self.persist();
        }
        // What the keyboard was on goes away with it.
        if tx.focus_within(crate::ui::GUIDE_CARD) {
            tx.focus(crate::ui::REST, tx.by_keys());
        }
    }

    /// Comes to `step`, or to the first one after it that is still to be done.
    fn guide_from(&mut self, step: Option<Step>) {
        let step = self.still_to_do(step);
        self.guide = Guide {
            stage: step.map_or(Stage::Complete, Stage::At),
            shown: std::mem::take(&mut self.guide.shown),
            ..Guide::default()
        };
        self.guide.shown.come_back();
        let kept = &mut self.settings.tutorial;
        kept.completed = step.is_none();
        kept.skipped = false;
        kept.guide = Some(GuideState {
            offer: false,
            step: step.map_or(0, |step| step.number() as u32),
        });
        self.persist();
    }
    /// How many steps there are for the devices of now. The last one is only there if it
    /// has somewhere to lead.
    pub(crate) fn guide_steps(&self) -> usize {
        Step::ALL.len() - usize::from(self.way_to_other_apps().is_none())
    }
    /// Whether there is nothing left to do in a step that comes up now. To compare, and
    /// to find the way to other programs, is always worth doing once more.
    fn is_met(&self, step: Step) -> bool {
        match step {
            Step::Start => self.running(),
            // One that nothing goes through is not heard.
            Step::Add => !self.editor.treating().is_empty(),
            Step::Save => self.files.current.is_some() && !self.editor.dirty,
            Step::Compare => false,
            Step::Share => self.way_to_other_apps().is_none(),
        }
    }
    /// Whether somebody has done what the step on screen is about.
    pub(crate) fn step_done(&self) -> bool {
        let Stage::At(step) = self.guide.stage else {
            return false;
        };
        match step {
            Step::Start | Step::Add => self.is_met(step),
            // One that stays off would be saved like that in the next step.
            Step::Compare => {
                let switched = self.guide.switched.as_deref();
                let on = |graph: &Graph| {
                    let node = switched.and_then(|id| graph.node(id));
                    node.is_some_and(|node| !node.bypassed)
                };
                // The engine can still have it off, until a change of the route is there.
                let live = self.session.committed.as_ref();
                self.running() && on(&self.editor.graph) && live.is_none_or(on)
            }
            Step::Save => self.guide.saved,
            Step::Share => self
                .way_to_other_apps()
                .is_none_or(|way| self.dialog == way),
        }
    }
    /// The page that lets other programs hear this, if there is one for the devices of
    /// now. ASIO has no output that they could record from, so there it is the extra
    /// output, which goes to Windows. The steps for a cable are for Windows Audio, and
    /// neither takes a VoiceMeeter Insert or one of the other systems: see `copy_route`.
    pub(crate) fn way_to_other_apps(&self) -> Option<Dialog> {
        let Some(device) = &self.settings.audio_device else {
            return Some(Dialog::OtherApps);
        };
        match device.backend {
            DeviceBackend::WasapiShared => Some(Dialog::OtherApps),
            DeviceBackend::Asio => (!self.is_insert(device)).then_some(Dialog::Headphones),
            _ => None,
        }
    }
    /// The window that shows this step is on screen, and it is done. Nobody has asked for
    /// what comes now, so focus stays, and a screen reader is told.
    pub(crate) fn step_passed(&mut self, _: &mut Tx) {
        if let (Stage::At(step), true) = (self.guide.stage, self.step_done()) {
            self.guide_from(step.next());
            self.tell_step();
        }
    }
    pub(crate) fn tell_step(&mut self) {
        self.guide.shown.tell = Tell::Soon;
    }
    /// The strip has the guide alone. Whoever asked for it does not wait for a card that
    /// can come up much later.
    pub(crate) fn guide_came_alone(&mut self, tx: &mut Tx) {
        if std::mem::take(&mut self.guide.shown.asked) {
            tx.focus(crate::ui::REST, tx.focus_visible());
            self.tell_step();
        }
    }
    /// A key or a press comes in. What somebody asked for before that is over, and the
    /// card is not drawn before it is known where this one brings the keyboard.
    pub(crate) fn guide_hears(&mut self, tx: &mut Tx) {
        self.guide.shown.asked = false;
        if self.guiding() {
            tx.request_poll();
        }
    }
    /// The keyboard has come to another part of the window.
    pub(crate) fn guide_follows(&mut self, tx: &Tx) {
        self.follow_focus(tx);
    }
    /// Follows the keyboard for the card. Says whether that changes what is drawn.
    fn follow_focus(&mut self, tx: &Tx) -> bool {
        // What lies over the window gives the keyboard back when it goes. And what the
        // strip has for the card is there until it is left, or a press on it would find
        // the card in its place.
        let instead = |key| crate::ui::GUIDE_INSTEAD.contains(&key);
        if !self.nothing_over() || tx.focused().is_some_and(instead) {
            return false;
        }
        let guiding = self.guiding();
        let shown = &mut self.guide.shown;
        let on_card = tx.focus_within(crate::ui::GUIDE_CARD);
        shown.asked &= !on_card;
        if shown.away.get() == Away::ForKeys {
            shown.left = shown.focus.as_deref().and_then(part);
        }
        let seen = guiding && tx.focus_visible() && !on_card && !shown.asked;
        let focus = tx.focused_path().filter(|_| seen);
        // What stands for a card that is out of view hands the keyboard on to that.
        let focus = focus.map(|path| path.replacen("/away-", "/node-", 1));
        let moved = focus != shown.focus;
        if moved {
            if shown.left != focus.as_deref().and_then(part) {
                shown.come_back();
            }
            shown.focus = focus;
        }
        moved
    }
    /// Tells a step that has come up, and follows the keyboard for the card. Says whether
    /// that changes what is drawn.
    pub(super) fn poll_guide(&mut self, tx: &mut Tx) -> bool {
        let moved = self.follow_focus(tx);
        let now = tx.clock();
        let at = match self.guide.shown.tell {
            Tell::No => return moved,
            Tell::Soon => now + SETTLES,
            Tell::At(at) => at,
        };
        self.guide.shown.tell = if at > now {
            tx.wake_after_key(wake::GUIDE, Duration::from_secs_f64(at - now));
            Tell::At(at)
        } else {
            let words = self.guide.shown.words.take();
            self.say(words, LiveRegion::Polite);
            Tell::No
        };
        moved
    }

    /// For a scene, wherever it stands.
    #[cfg(feature = "inspection")]
    pub(crate) fn show_guide(&mut self, stage: Stage) {
        self.guide.stage = stage;
    }

    /// Somebody has switched this effect off or on, in the window or with a controller,
    /// and that was sent to the engine. Without sound, if nothing goes through it, or if
    /// it is muted, there was nothing to compare.
    pub(super) fn guide_switched(&mut self, id: &str) {
        let heard = self.running() && self.editor.heard().contains(id);
        self.guide.switched = heard.then(|| id.to_owned());
    }
    pub(crate) fn guide_saved(&mut self) {
        self.guide.saved = true;
    }
}
