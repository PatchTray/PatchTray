//! A driver may never confirm that audio has stopped. The session then stays
//! busy, so that nothing can open a stream next to one that may still run.
//! Saving opens none, and has to stay possible.
use super::*;

impl State {
    /// Whether a save has to wait for something that is going to finish.
    pub fn save_blocked(&self) -> bool {
        self.files.pending
            || if self.session.stop_unconfirmed() {
                self.session.capturing
            } else {
                self.busy()
            }
    }

    pub(super) fn save_refusal(&self) -> Option<&'static str> {
        let unconfirmed = self.session.stop_unconfirmed();
        if unconfirmed && self.save_blocked() {
            Some("Wait for the current preset or plug-in operation to finish.")
        } else if self.save_blocked() || (self.session.changed && !unconfirmed) {
            Some("Finish the current route or restore the live patch before saving.")
        } else {
            None
        }
    }

    /// Why a save would miss settings that only the plug-ins have.
    pub(super) fn plugins_unreadable(&self) -> Option<&'static str> {
        let nodes = &self.editor.graph.nodes;
        if !nodes.iter().any(|n| n.kind == Kind::Plugin) {
            return None;
        }
        if !self.session.hosted {
            return self.session.unread.then_some("Your latest plug-in changes can no longer be read, because audio was stopped while another patch was loading.");
        }
        // After an unconfirmed stop, the engine may still be loading the
        // plug-ins of another patch, or never have taken the last edits. What it
        // returns then must not pass for the settings of the patch on the board.
        let uncertain =
            self.session.stop_unconfirmed() && (self.session.pending || self.session.changed);
        uncertain.then_some("The plug-ins cannot be read until audio has stopped.")
    }

    /// Asks before saving without the current plug-in settings. What was meant
    /// to follow the save is dropped, because edits will remain unsaved.
    pub(super) fn offer_partial_save(&mut self, name: String, overwrite: Overwrite, reason: &str) {
        self.files.after_save = None;
        self.files.retry = Some((name, overwrite));
        self.dialog = Dialog::PartialSave;
        self.fail(reason);
    }

    /// What follows the save, and whether that would have been another
    /// document. None can open while the last stream may still be active.
    pub(super) fn take_save_intent(&mut self) -> (Option<AfterSave>, bool) {
        match self.files.after_save.take() {
            Some(AfterSave::Switch(_)) if self.session.stop_unconfirmed() => (None, true),
            intent => (intent, false),
        }
    }
}

/// An edit made in a plug-in stays there until something reads it. If Stop
/// interrupts the apply of another document, it may be too late for that.
impl State {
    /// A loaded plug-in was edited, or did not say whether it was. Other reasons
    /// to save, such as a lost file, only need `Editor::touch_plugin`.
    pub(in crate::app) fn plugin_edited(&mut self) {
        self.editor.touch_plugin();
        self.session.unread = true;
    }

    /// Puts the settings that the plug-ins returned on the board. An edit after
    /// `revision`, where the reading began, may have come too late for it.
    pub(in crate::app) fn keep_settings(&mut self, live: &Graph, revision: u64) {
        self.editor.graph.inherit_plugin_states(live);
        if self.editor.plugin_revision == revision {
            self.session.unread = false;
        }
    }

    /// An apply has succeeded. Unless it preserved the plug-ins, they start with
    /// the settings on the board. Returns whether that dropped newer ones.
    pub(in crate::app) fn settings_loaded(&mut self, preserved: bool) -> bool {
        !preserved && std::mem::take(&mut self.session.unread)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts::Command;
    use serde_json::json;

    const TIMEOUT: Duration = Duration::from_secs(12);
    const REFUSED: &str = "Finish the current route";
    /// There is no storage here. A save that is allowed gets exactly this far.
    const ALLOWED: &str = "Preset storage is unavailable";

    /// A patch with unsaved plug-in edits whose audio is being stopped.
    fn stopping() -> (State, Instant) {
        let mut s = State::default();
        crate::pages::fixture::open_with(&mut s, 3, json!({ "state": "QUJD" }));
        s.dismiss();
        s.files.current = Some("Show".into());
        s.editor.touch_plugin();
        s.session.hosted = true;
        let now = Instant::now();
        s.session.status = Status::Stopping;
        s.session.stop_deadline = Some(now + TIMEOUT);
        (s, now)
    }
    fn unconfirmed() -> State {
        let (mut s, now) = stopping();
        assert!(s.expire_stop(now + TIMEOUT));
        assert!(s.session.stop_unconfirmed() && s.busy());
        s
    }
    fn write(s: &State, with_capture: bool) -> Write {
        Write {
            name: "Show".into(),
            overwrite: Overwrite::OwnVersion,
            with_capture,
            switch_held: false,
            revision: s.editor.revision,
            plugin_revision: s.editor.plugin_revision,
        }
    }
    fn save_and_quit(s: &mut State) {
        s.open(Dialog::Quit);
        s.save_and_continue();
    }
    /// The save did not touch the session or leave anything to happen later.
    fn assert_idle(s: &State) {
        assert!(s.session.stop_unconfirmed() && s.busy() && !s.running());
        assert!(!s.files.pending && s.files.after_save.is_none());
        assert_eq!(s.files.current.as_deref(), Some("Show"));
    }

    #[test]
    fn a_stop_in_progress_still_blocks_saving() {
        let (mut s, now) = stopping();
        assert!(!s.expire_stop(now));
        assert!(s.save_blocked());
        let saves: [fn(&mut State); 2] = [State::save, save_and_quit];
        for save in saves {
            save(&mut s);
            assert!(s.error && s.message.starts_with(REFUSED), "{}", s.message);
            assert!(s.editor.dirty && !s.files.pending && s.files.after_save.is_none());
        }
        // Trying Stop again gives the driver time again.
        let mut s = unconfirmed();
        assert!(!s.save_blocked());
        s.session.stop_deadline = Some(now + TIMEOUT);
        s.save();
        assert!(s.save_blocked() && s.message.starts_with(REFUSED));
    }

    #[test]
    fn every_way_to_save_works_after_an_unconfirmed_stop() {
        let saves: [fn(&mut State); 4] = [
            |s| s.command(Command::Save),
            |s| s.save_as("Other".into(), false),
            |s| {
                s.files.presets = vec!["Other".into()];
                s.save_as("Other".into(), false);
                assert_eq!(s.dialog, Dialog::Overwrite);
                s.save_as("Other".into(), true);
            },
            save_and_quit,
        ];
        for save in saves {
            let mut s = unconfirmed();
            save(&mut s);
            // Without storage this fails visibly, and never quits later.
            assert!(s.error && s.message.contains(ALLOWED), "{}", s.message);
            assert!(s.editor.dirty);
            assert_idle(&s);
        }
        // A driver error ends the wait early.
        let (mut s, _) = stopping();
        s.device_state(&json!({ "status": "Error" }));
        s.save();
        assert!(s.message.contains(ALLOWED), "{}", s.message);
    }

    #[test]
    fn plug_ins_that_may_not_match_the_board_are_not_read() {
        for (pending, changed) in [(true, false), (false, true), (true, true)] {
            let mut s = unconfirmed();
            s.session.pending = pending;
            s.session.changed = changed;
            save_and_quit(&mut s);
            assert_eq!(s.dialog, Dialog::PartialSave);
            assert!(s.error);
            // The offer stays usable when the save itself fails.
            for _ in 0..2 {
                s.save_without_capture();
                assert_eq!(s.dialog, Dialog::PartialSave);
                assert!(s.message.contains(ALLOWED), "{}", s.message);
            }
            s.cancel_dialog();
            assert!(s.files.retry.is_none() && s.editor.dirty);
            assert_eq!(s.session.changed, changed);
            assert_idle(&s);
        }
        // Without loaded plug-ins there is nothing to ask about.
        let mut s = unconfirmed();
        s.session.hosted = false;
        s.session.changed = true;
        s.save();
        assert_eq!(s.dialog, Dialog::None);
        assert!(s.message.contains(ALLOWED), "{}", s.message);
    }

    #[test]
    fn plug_ins_that_do_not_answer_lead_to_the_last_known_settings() {
        let mut s = unconfirmed();
        s.session.changed = true;
        s.files.pending = true;
        s.files.after_save = Some(AfterSave::Quit);
        s.finish_write(write(&s, true), true, Err("timed out".into()));
        assert_eq!(s.dialog, Dialog::PartialSave);
        // Doing without live settings is no consent to replace another version.
        let retry = Some(("Show".into(), Overwrite::OwnVersion));
        assert_eq!(s.files.retry, retry);
        assert!(s.error && s.editor.dirty);
        assert_idle(&s);

        // Saved, but neither clean nor applied.
        let graph = s.editor.graph.clone();
        s.finish_write(write(&s, false), false, Ok(graph));
        assert_eq!(s.dialog, Dialog::None);
        assert!(s.message.contains("last known"), "{}", s.message);
        assert!(!s.error && s.files.retry.is_none());
        assert!(s.editor.dirty && s.session.changed);
        assert_idle(&s);
    }

    #[test]
    fn a_complete_save_leaves_the_stop_unconfirmed() {
        let mut s = unconfirmed();
        let graph = s.editor.graph.clone();
        s.finish_write(write(&s, true), false, Ok(graph));
        assert!(!s.editor.dirty && !s.error);
        assert_idle(&s);
        // Only the driver ends this state.
        s.device_state(&json!({ "status": "Stopped" }));
        assert!(!s.busy() && !s.save_blocked());
    }

    #[test]
    fn saving_first_does_not_open_another_preset_before_the_stop() {
        let switch = || Some(AfterSave::Switch(Some("Next".into())));
        let mut s = unconfirmed();
        s.files.after_save = switch();
        assert!(matches!(s.take_save_intent(), (None, true)));
        let graph = s.editor.graph.clone();
        let mut held = write(&s, true);
        held.switch_held = true;
        s.finish_write(held, false, Ok(graph));
        assert!(s.message.contains("Stop audio before"), "{}", s.message);
        assert_idle(&s);

        s.files.after_save = Some(AfterSave::Quit);
        let quit = s.take_save_intent();
        assert!(matches!(quit, (Some(AfterSave::Quit), false)));
        s.session.status = Status::Stopped;
        s.files.after_save = switch();
        let next = s.take_save_intent();
        assert!(matches!(next, (Some(AfterSave::Switch(_)), false)));
    }

    #[test]
    fn only_saving_is_allowed_before_the_stop_is_confirmed() {
        let mut s = unconfirmed();
        let graph = s.editor.graph.clone();
        s.request_document(None);
        assert_eq!(s.dialog, Dialog::None);
        assert!(s.editor.graph == graph && s.editor.dirty);
        assert_idle(&s);
        // Reading plug-ins or another file ends by itself.
        s.session.capturing = true;
        s.save();
        assert!(s.save_blocked() && s.message.starts_with("Wait for"));
        s.session.capturing = false;
        s.files.pending = true;
        s.save();
        assert!(s.save_blocked() && s.message.starts_with("Wait for"));

        // Edits that a live or lost route has not taken still have to be
        // applied or restored first.
        for status in [Status::Live, Status::Lost] {
            let (mut s, _) = stopping();
            s.session.stop_deadline = None;
            s.session.status = status;
            s.session.changed = true;
            s.save();
            assert_eq!(s.dialog, Dialog::None);
            assert!(s.message.starts_with(REFUSED), "{}", s.message);
        }
    }
}
