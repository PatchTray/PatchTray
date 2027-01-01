//! The door for all that comes into the window otherwise than by a key, a press or an
//! action of assistive technology: what a worker gives back, an event of the engine or of
//! a device, MIDI, and a time that is over.
//!
//! What happens is the person's own, unless a result did it. So nothing that they do has
//! to say so. Only here is it asked what the next key or press would act on, before and
//! after, and what is another thing by then waits until it can have been read: see
//! `steady`. The pointer needs none of this. It waits for whatever comes up under it. There
//! are two ways in, and both go through `State::result`:
//!
//! - A `Reply` is the only way back into the window for what works beside it.
//! - `State::poll` lets in the engine, the devices and the times, once in a frame and
//!   before the first key or press of that is handled.
use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};

/// The window, for what works beside it. It only gives out a `Reply`.
#[derive(Clone)]
pub struct Door(AppHandle<State>);
impl From<AppHandle<State>> for Door {
    fn from(window: AppHandle<State>) -> Self {
        Self(window)
    }
}

/// How a worker gives back what it has found. It knows how often somebody had pressed
/// something when they asked for that.
#[derive(Clone)]
pub(crate) struct Reply {
    window: AppHandle<State>,
    asked: u64,
}
impl Reply {
    pub(crate) fn update(&self, act: impl FnOnce(&mut State, &mut Tx) + Send + 'static) {
        self.update_if(move |s, tx| {
            act(s, tx);
            true
        });
    }
    /// The same for what can change nothing, and says so.
    pub(crate) fn update_if(&self, act: impl FnOnce(&mut State, &mut Tx) -> bool + Send + 'static) {
        let asked = Some(self.asked);
        self.window.update_if(move |s, tx| s.result(asked, tx, act));
    }
}

/// What lies on top of the window and takes the keyboard with it.
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Top {
    dialog: Dialog,
    opening: bool,
    pub(super) replacing: bool,
    learning: bool,
    menu: Option<u64>,
}
/// What the next key or press would do, as far as the state knows. What has focus and what
/// is under the pointer is seen when it is drawn: see `steady`.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Acts {
    pub(super) top: Top,
    /// The patch that the commands act on, by its number.
    pub(super) patch: u64,
    /// What they act on in it.
    pub(super) chosen: u64,
    /// Whether the button and the key for the audio end it. Otherwise they start it, or
    /// they do nothing.
    pub(super) audio: Option<bool>,
}

impl State {
    /// For a worker that somebody sets to work now. What a result asks for in turn was
    /// asked for when that was.
    pub(crate) fn reply(&self) -> Option<Reply> {
        let window = self.handle.as_ref()?.0.clone();
        let asked = self.steady.asking().unwrap_or(self.steady.presses());
        Some(Reply { window, asked })
    }

    pub(super) fn top(&self) -> Top {
        Top {
            dialog: self.dialog,
            opening: self.opening.is_some(),
            replacing: self.session.replacing,
            learning: self.learning(),
            menu: self.menu.as_ref().and_then(crate::ui::menu::Open::turn),
        }
    }
    /// Whether the window can be used: neither a dialog nor a menu lies over it, nor a
    /// message that covers it.
    pub(crate) fn nothing_over(&self) -> bool {
        self.top() == Top::default()
    }
    pub(super) fn acts(&self) -> Acts {
        let editor = &self.editor;
        let mut chosen = DefaultHasher::new();
        (&editor.selected, &editor.cable, &editor.patching).hash(&mut chosen);
        Acts {
            top: self.top(),
            patch: editor.patch,
            chosen: chosen.finish(),
            // The message that covers the window while a patch comes stops it as well.
            audio: if self.session.replacing {
                Some(true)
            } else if self.opening.is_some() || self.dialog != Dialog::None {
                None
            } else {
                Some(self.started())
            },
        }
    }

    /// Everything that is not a key or a press comes in through this. `asked` is how often
    /// somebody had pressed something when they asked for it, if they did. `act` says
    /// whether it has changed anything, and so does this.
    ///
    /// - What the next key or press would act on is compared before and after. Where that is
    ///   something else now, it waits.
    /// - A result does not follow anybody about: focus stays with whoever has pressed
    ///   something since they asked.
    pub(crate) fn result(
        &mut self,
        asked: Option<u64>,
        tx: &mut Tx,
        act: impl FnOnce(&mut Self, &mut Tx) -> bool,
    ) -> bool {
        // What the person has done until now is theirs, with all that comes of it.
        let own = self.goes_on(tx);
        self.steady.settle(self.acts(), tx);
        let before = self.acts();
        let theirs = tx.take_cold(|asks| &mut asks.focus_to);
        let asking = self.steady.asking_for(asked);

        let mut changed = act(self, tx);
        // It has to go somewhere if what had it is gone.
        if self.gone_on() && self.top() == before.top && !self.took_focused(tx) {
            tx.take_cold(|asks| &mut asks.focus_to);
            self.focus_route = None;
        }
        if before.top.replacing {
            // The message says it when it goes: see `loaded`.
            self.steady.patch_was_told();
        }
        changed |= self.goes_on(tx);
        self.steady.asking_for(asking);

        let after = self.acts();
        let focus = tx.cold().is_some_and(|asks| asks.focus_to.is_some());
        if let Some(theirs) = theirs.filter(|_| !focus) {
            tx.cold_mut().focus_to = Some(theirs);
        }
        changed |= before != after;
        if changed {
            self.steady.came(before, after, focus, tx);
        }
        own | changed
    }
    /// Whether somebody has pressed something since they asked for the result that is being
    /// handled now. They are somewhere else by now: it does its work, and leaves focus and
    /// what is selected to them.
    pub(super) fn gone_on(&self) -> bool {
        let asked = self.steady.asking();
        asked.is_some_and(|asked| asked != self.steady.presses())
    }

    /// Whether what has focus is no longer in the patch, or was in an inspector that has
    /// closed. It is still in the window until that is drawn again.
    fn took_focused(&self, tx: &Tx) -> bool {
        let graph = &self.editor.graph;
        let mut path = tx.focused_path().unwrap_or_default().split('/');
        path.any(|key| {
            if let Some(id) = key.strip_prefix("node-") {
                return graph.node(id).is_none();
            }
            let is = |c: &crate::graph::Connection| key == Self::cable_key(&c.source, &c.target);
            key.starts_with("cable-") && !graph.connections.iter().any(is)
                || key == "inspector" && !self.inspecting()
        })
    }

    /// Does what a change leaves for a moment later, where it could not reach focus. It
    /// belongs to whoever made the change.
    pub(super) fn goes_on(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        self.settle_inspector();
        if let Some((key, reveal)) = self.controls_shown.take() {
            tx.focus_when_shown(key, true);
            tx.scroll_into_view(reveal);
            changed = true;
        }
        if let Some(key) = self.focus_route.take() {
            let connecting = self.editor.patching.is_some();
            // Other places keep focus after an edit. Delete does nothing there.
            let editing = tx.focus_within("board") || tx.focus_within("inspector");
            if self.dialog == Dialog::None && (connecting || editing) {
                tx.focus_when_shown(key, connecting || tx.focus_visible());
                changed = true;
            }
        }
        self.patch_loaded(tx);
        changed
    }
}

#[cfg(test)]
impl State {
    /// A result that changes this, for the tests. What they do without it is the person's
    /// own, as everything is.
    pub(crate) fn comes(&mut self, tx: &mut Tx, what: impl FnOnce(&mut Self)) {
        self.comes_late(None, tx, what);
    }
    /// The same for what somebody has asked for, when they had pressed something so often:
    /// see `asks_now`.
    pub(crate) fn comes_late(
        &mut self,
        asked: Option<u64>,
        tx: &mut Tx,
        what: impl FnOnce(&mut Self),
    ) {
        self.result(asked, tx, |s, _| {
            what(s);
            true
        });
    }
    /// What a `Reply` would note if somebody asked for something now.
    pub(crate) fn asks_now(&self) -> Option<u64> {
        Some(self.steady.presses())
    }
}
