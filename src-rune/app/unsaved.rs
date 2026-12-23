//! Some plug-in edits never reach the host as a parameter, such as a sample,
//! impulse response or model chosen in the vendor's window. They only show in
//! the state the plug-in returns. Read it before a document that looks saved
//! is replaced or closed.
use super::*;

/// What the current document is still owed when another one replaces it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Edits {
    /// The user has not been asked. Look for every kind of edit.
    Protect,
    /// Just saved with the state its plug-ins returned. Only a newer edit
    /// counts: a plug-in that never returns the same state twice would
    /// otherwise ask for another save after each one.
    Saved,
    /// The user chose to discard them.
    Discard,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Check {
    Saved,
    /// There are edits or, with the reason, a plug-in that could not tell.
    Unsaved(Option<String>),
    /// No edits were found, but the patch or the session has changed since.
    Stale,
}

fn settings(node: &graph::Node) -> Option<&str> {
    node.metadata("state").and_then(Value::as_str)
}

/// Captures the plug-ins of `live`, and returns it if one of them differs from
/// `saved`. Those in `loaded` have to answer. Others never had an instance
/// that could be edited, such as one added while audio was stopped.
fn read_edits(
    saved: &Graph,
    mut live: Graph,
    loaded: &[String],
    capture: impl FnOnce(&mut Graph) -> Result<(), String>,
) -> Result<Option<Graph>, String> {
    // What is known so far must not pass for an answer.
    for node in live.nodes.iter_mut().filter(|n| n.kind == Kind::Plugin) {
        node.set_metadata("state", None);
    }
    capture(&mut live)?;
    let mut edited = false;
    for node in live.nodes.iter().filter(|n| n.kind == Kind::Plugin) {
        match settings(node) {
            Some(now) => {
                let before = saved.node(&node.id).and_then(settings);
                edited |= now != before.unwrap_or_default();
            }
            None if loaded.contains(&node.id) => {
                return Err(format!("“{}” did not return its settings.", node.name));
            }
            None => {}
        }
    }
    Ok(edited.then_some(live))
}

impl State {
    /// Only the latest request to leave the document may act on its check.
    pub(super) fn supersede_check(&mut self) -> u64 {
        self.files.leaving += 1;
        self.files.leaving
    }

    fn check_ticket(&self) -> (u64, u64) {
        (self.editor.revision, self.session.generation)
    }

    /// Finds out whether the document can go without losing anything. The
    /// plug-ins are read on a worker. Without any, `then` runs immediately.
    /// Do not call this while the session is busy.
    pub(super) fn check_edits(&mut self, then: impl FnOnce(&mut State, Check) + Send + 'static) {
        let request = self.supersede_check();
        if self.editor.dirty {
            then(self, Check::Unsaved(None));
            return;
        }
        let nodes = &self.editor.graph.nodes;
        if !self.session.hosted || !nodes.iter().any(|n| n.kind == Kind::Plugin) {
            then(self, Check::Saved);
            return;
        }
        let loaded: Vec<String> = nodes
            .iter()
            .filter(|n| n.kind == Kind::Plugin)
            .filter(|n| self.params.phase(&n.id) != crate::parameters::Phase::Idle)
            .map(|n| n.id.clone())
            .collect();
        let ticket = self.check_ticket();
        let flushed = self.flush_commands();
        let engine = self
            .host
            .as_ref()
            .map(|host| host.state.clone())
            .zip(self.handle.clone());
        let Some((state, handle)) = engine.filter(|_| flushed.is_ok()) else {
            let reason = flushed
                .err()
                .unwrap_or_else(|| "The audio engine is unavailable.".into());
            self.finish_check(request, ticket, Err(reason), then);
            return;
        };
        let saved = self.editor.saved().clone();
        let live = self.editor.graph.clone();
        self.session.capturing = true;
        runtime::pool().spawn_blocking(move || {
            let result = read_edits(&saved, live, &loaded, |graph| {
                engine::capture(&state, graph)
            });
            handle.update(move |s, _| s.finish_check(request, ticket, result, then));
        });
    }

    fn finish_check(
        &mut self,
        request: u64,
        ticket: (u64, u64),
        result: Result<Option<Graph>, String>,
        then: impl FnOnce(&mut State, Check),
    ) {
        self.session.capturing = false;
        if self.closing {
            return;
        }
        // The document cannot be replaced during a check, only edited. What was
        // found belongs to it even if nobody waits for the answer any more.
        let problem = match result {
            Ok(None) => None,
            Ok(Some(live)) => {
                self.editor.graph.inherit_plugin_states(&live);
                self.editor.touch_plugin();
                None
            }
            Err(reason) => {
                self.editor.touch_plugin();
                Some(reason)
            }
        };
        if self.files.leaving != request {
            self.continue_held_edit();
            return;
        }
        let check = if self.editor.dirty {
            Check::Unsaved(problem)
        } else if self.check_ticket() != ticket {
            Check::Stale
        } else {
            Check::Saved
        };
        // Saving is refused while an edit waits, so continue it before asking.
        // If the document can go, applying it would only be in the way.
        if check != Check::Saved {
            self.continue_held_edit();
        }
        then(self, check);
    }

    /// Discard or Quit, both of which offer to save first.
    pub(super) fn offer_save(&mut self, dialog: Dialog, problem: Option<String>) {
        self.open(dialog);
        if let Some(reason) = problem {
            self.fail(format!(
                "PatchTray could not check the plug-in settings for unsaved changes. {}",
                graph::error_message(&reason)
            ));
        }
        self.reveal_failure();
    }

    pub(super) fn finish_quit(&mut self, check: Check) {
        let idle = !self.running()
            && !self.busy()
            && !self.files.pending
            && self.session.status != Status::Lost;
        if idle && check == Check::Saved {
            if let Some(sh) = &self.shell {
                sh.exit();
            }
            return;
        }
        let problem = match check {
            Check::Unsaved(problem) => problem,
            Check::Saved | Check::Stale => None,
        };
        self.offer_save(Dialog::Quit, problem);
    }
}

/// A preset can wait for its channels or a low start to be confirmed. Plug-in
/// windows stay open behind those dialogs, so confirming has to check again.
impl State {
    /// Whether the user has already given up every edit made so far.
    pub(super) fn discard_agreed(&self) -> bool {
        self.files.discarded == Some((self.editor.revision, self.editor.plugin_revision))
    }

    /// Offers to save before `name` replaces the document. With `staged`, the
    /// answer continues that replacement instead of preparing a new one.
    pub(super) fn offer_replace(
        &mut self,
        name: Option<String>,
        staged: Option<(StartRequest, bool)>,
        problem: Option<String>,
    ) {
        self.after_discard = name;
        self.files.staged = staged;
        self.offer_save(Dialog::Discard, problem);
    }

    pub(super) fn confirm_replacement(&mut self, consent: bool) {
        let dialog = self.dialog;
        self.check_edits(move |s, check| s.replacement_checked(dialog, consent, check));
    }

    fn replacement_checked(&mut self, dialog: Dialog, consent: bool, check: Check) {
        // The dialog can be cancelled during the check. Otherwise use the
        // channels it shows now, which may not be the ones it had before.
        let request = self.session.start.clone();
        let Some(request) = request.filter(|_| self.dialog == dialog) else {
            return;
        };
        match check {
            Check::Saved => {
                if consent || self.running() {
                    self.finish_route(request, consent);
                }
            }
            Check::Unsaved(problem) => {
                let name = request.incoming.as_ref().map(|(name, _)| name.clone());
                self.offer_replace(name, Some((request, consent)), problem);
            }
            Check::Stale => {
                self.fail("The patch changed before it could be replaced. Try again.");
            }
        }
    }

    /// Applies what was confirmed before the save prompt right away. Another
    /// review would leave time for more edits, and a control that never rests
    /// could then ask forever.
    pub(super) fn resume_staged(&mut self, edits: Edits) -> bool {
        let Some((request, consent)) = self.files.staged.take() else {
            return false;
        };
        // The save may have overwritten the very preset that was staged.
        let current = self.files.current.as_deref().map(str::to_lowercase);
        let staged = request.incoming.as_ref().map(|(n, _)| n.to_lowercase());
        let outdated = edits == Edits::Saved && current == staged;
        edits != Edits::Protect && !outdated && self.resume_replacement(request, consent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::audio::live_apply_tests::{self, reached_the_engine};
    use serde_json::json;

    const OLD: &str = "QUJD";
    const NEW: &str = "TkVX";

    /// A clean document whose plug-in was loaded by an engine that has stopped.
    fn hosted() -> (State, String) {
        let mut s = State::default();
        crate::pages::fixture::open_with(&mut s, 3, json!({ "state": OLD }));
        s.dismiss();
        s.session.hosted = true;
        s.files.current = Some("Show".into());
        let id = s.editor.selected[0].clone();
        assert!(!s.editor.dirty && !s.running());
        (s, id)
    }
    fn with_state(graph: &Graph, id: &str, state: &str) -> Graph {
        let mut graph = graph.clone();
        let node = graph.node_mut(id).unwrap();
        node.set_metadata("state", Some(json!(state)));
        graph
    }
    /// Starts a check of a live patch, as if its plug-ins answered slowly.
    fn checking() -> (State, String, u64, (u64, u64)) {
        let (mut s, id) = live_apply_tests::live();
        let (request, ticket) = (s.supersede_check(), s.check_ticket());
        s.session.capturing = true;
        (s, id, request, ticket)
    }
    fn turn(s: &mut State, id: &str, value: f64) -> bool {
        let message = json!({ "node_id": id, "param_id": 1, "plugin_generation": "5",
            "catalog_revision": 1, "value_norm": value, "plain": "" });
        s.ingest(engine::Event {
            channel: "engine-event",
            data: json!({ "kind": 14, "code": 0, "message": message.to_string() }),
        })
    }
    /// Delivers the result of a check that was started just now.
    fn answer(s: &mut State, result: Result<Option<Graph>, String>) -> Check {
        let (request, ticket) = (s.supersede_check(), s.check_ticket());
        let (send, receive) = std::sync::mpsc::channel();
        s.finish_check(request, ticket, result, move |_, check| {
            send.send(check).unwrap();
        });
        receive.try_recv().unwrap()
    }

    #[test]
    fn a_vendor_window_left_open_after_stop_still_marks_its_document() {
        for status in [Status::Stopped, Status::Stopping, Status::Lost] {
            let (mut s, id) = hosted();
            s.session.status = status;
            assert!(turn(&mut s, &id, 0.9));
            assert!(s.editor.dirty);
        }
        // The engine may still hold the plug-ins of a replaced document.
        let (mut s, id) = hosted();
        s.session.hosted = false;
        turn(&mut s, &id, 0.9);
        assert!(!s.editor.dirty);
    }

    #[test]
    fn only_a_different_answer_is_an_edit() {
        let (s, id) = hosted();
        let saved = s.editor.saved();
        let loaded = [id.clone()];
        let read = |state: &'static str| {
            let live = saved.clone();
            read_edits(saved, live, &loaded, |g| {
                *g = with_state(g, &id, state);
                Ok(())
            })
        };
        assert_eq!(read(OLD), Ok(None));
        let edited = read(NEW).unwrap().unwrap();
        assert_eq!(settings(edited.node(&id).unwrap()), Some(NEW));
        // State that a preset never had is not silently assumed to be saved.
        let mut bare = saved.clone();
        bare.node_mut(&id).unwrap().set_metadata("state", None);
        let live = bare.clone();
        let result = read_edits(&bare, live, &loaded, |g| {
            *g = with_state(g, &id, NEW);
            Ok(())
        });
        assert!(result.unwrap().is_some());
    }

    #[test]
    fn a_missing_answer_never_counts_as_unchanged() {
        let (s, id) = hosted();
        let saved = s.editor.saved();
        let loaded = [id];
        let silent = read_edits(saved, saved.clone(), &loaded, |_| Ok(()));
        assert!(silent.unwrap_err().contains("Amp"));
        let failed = read_edits(saved, saved.clone(), &loaded, |_| Err("timed out".into()));
        assert_eq!(failed, Err("timed out".into()));
        // A plug-in that was never loaded has no window to edit it in.
        assert_eq!(read_edits(saved, saved.clone(), &[], |_| Ok(())), Ok(None));
    }

    #[test]
    fn found_edits_are_kept_for_the_save_that_is_offered() {
        let (mut s, id) = hosted();
        assert_eq!(answer(&mut s, Ok(None)), Check::Saved);
        assert!(!s.editor.dirty);
        let live = with_state(&s.editor.graph, &id, NEW);
        assert_eq!(answer(&mut s, Ok(Some(live))), Check::Unsaved(None));
        assert!(s.editor.dirty);
        assert_eq!(settings(s.editor.graph.node(&id).unwrap()), Some(NEW));
        assert_eq!(settings(s.editor.saved().node(&id).unwrap()), Some(OLD));
    }

    #[test]
    fn edits_during_a_check_are_not_lost() {
        let (mut s, id) = hosted();
        let (request, ticket) = (s.supersede_check(), s.check_ticket());
        turn(&mut s, &id, 0.9);
        s.finish_check(request, ticket, Ok(None), |s, check| {
            assert_eq!(check, Check::Unsaved(None));
            s.finish_quit(check);
        });
        assert_eq!(s.dialog, Dialog::Quit);

        // Stop invalidates the answer without being an edit.
        let (mut s, _) = hosted();
        let (request, ticket) = (s.supersede_check(), s.check_ticket());
        s.session.generation += 1;
        s.finish_check(request, ticket, Ok(None), |s, check| {
            assert_eq!(check, Check::Stale);
            s.finish_quit(check);
        });
        assert_eq!(s.dialog, Dialog::Quit);
    }

    #[test]
    fn a_superseded_or_closing_check_cannot_quit_or_replace_anything() {
        let (mut s, id) = hosted();
        let (request, ticket) = (s.supersede_check(), s.check_ticket());
        // Closing the window again asks at once instead of waiting.
        s.session.capturing = true;
        s.close_window(true);
        assert_eq!(s.dialog, Dialog::Quit);
        s.cancel_dialog();
        let live = with_state(&s.editor.graph, &id, NEW);
        s.finish_check(request, ticket, Ok(Some(live)), |_, _| {
            panic!("the user has cancelled")
        });
        assert_eq!(s.dialog, Dialog::None);
        assert!(s.editor.dirty && !s.busy());

        let (mut s, _) = hosted();
        let (request, ticket) = (s.supersede_check(), s.check_ticket());
        s.closing = true;
        s.finish_check(request, ticket, Err("engine closed".into()), |_, _| {
            panic!("the app is closing")
        });
        assert!(!s.editor.dirty && !s.error);
    }

    #[test]
    fn an_edit_held_by_a_check_applies_before_the_save_is_offered() {
        let (mut s, id, request, ticket) = checking();
        live_apply_tests::edit(&mut s, &id);
        assert!(s.session.changed && s.session.deferred_edit);
        s.finish_check(request, ticket, Ok(None), |s, check| {
            assert_eq!(check, Check::Unsaved(None));
            assert!(reached_the_engine(s), "{}", s.message);
            s.offer_replace(None, None, None);
        });
        assert_eq!(s.dialog, Dialog::Discard);
        assert!(!s.session.deferred_edit);

        // Nobody waits for the check any more, but the edit still does.
        let (mut s, id, request, ticket) = checking();
        live_apply_tests::edit(&mut s, &id);
        s.supersede_check();
        s.finish_check(request, ticket, Ok(None), |_, _| panic!("superseded"));
        assert!(reached_the_engine(&s), "{}", s.message);

        let (mut s, id, request, ticket) = checking();
        live_apply_tests::edit(&mut s, &id);
        s.closing = true;
        s.finish_check(request, ticket, Ok(None), |_, _| panic!("closing"));
        assert!(!reached_the_engine(&s));
    }

    #[test]
    fn an_edit_undone_during_a_check_leaves_nothing_pending() {
        let (mut s, id, request, ticket) = checking();
        live_apply_tests::edit(&mut s, &id);
        let live = s.session.committed.clone().unwrap();
        s.editor.commit(live, true);
        s.update_live();
        assert!(s.session.changed);
        s.finish_check(request, ticket, Ok(None), |_, check| {
            assert_ne!(check, Check::Saved);
        });
        assert!(!s.session.changed && !s.session.deferred_edit);
        assert!(!reached_the_engine(&s));
    }

    #[test]
    fn a_held_edit_does_not_get_in_the_way_of_the_next_document() {
        let (mut s, id, request, ticket) = checking();
        // The board is saved, but the engine still has an older version.
        let live = s.session.committed.as_mut().unwrap();
        live.node_mut(&id).unwrap().name.push('-');
        s.session.changed = true;
        s.session.deferred_edit = true;
        s.finish_check(request, ticket, Ok(None), |s, check| {
            assert_eq!(check, Check::Saved);
            assert!(s.session.deferred_edit && s.message.is_empty());
            s.switch_document(Graph::starter(1, 1), None);
        });
        // As far as a document gets without an engine.
        assert!(reached_the_engine(&s), "{}", s.message);
    }

    #[test]
    fn quitting_asks_when_the_plug_ins_cannot_be_read() {
        // No engine is present, so the check of a hosted patch has to fail.
        let (mut s, _) = hosted();
        s.close_window(true);
        assert_eq!(s.dialog, Dialog::Quit);
        assert!(s.editor.dirty && s.error && !s.busy());
        s.cancel_dialog();
        assert_eq!(s.dialog, Dialog::None);
        assert!(s.editor.dirty, "cancelled, not saved");

        // With nothing hosted there is nothing to read.
        let (mut s, _) = hosted();
        s.session.hosted = false;
        s.close_window(true);
        assert_eq!(s.dialog, Dialog::None);
        assert!(!s.editor.dirty);
        let mut s = State::default();
        s.session.hosted = true;
        s.close_window(true);
        assert_eq!(s.dialog, Dialog::None);
    }

    #[test]
    fn a_new_patch_asks_once_and_an_explicit_discard_is_final() {
        let (mut s, id) = hosted();
        s.request_document(None);
        assert_eq!(s.dialog, Dialog::Discard);
        assert!(s.error && s.editor.graph.node(&id).is_some());
        s.cancel_dialog();
        assert_eq!(s.dialog, Dialog::None);
        assert!(s.editor.graph.node(&id).is_some());
        s.request_document(None);
        assert_eq!(s.dialog, Dialog::Discard);
        s.replace_document(None);
        assert_eq!(s.dialog, Dialog::None);
        assert!(s.editor.graph.node(&id).is_none());
        assert!(!s.editor.dirty && s.files.current.is_none());
    }

    #[test]
    fn a_discard_outlives_a_failed_load_but_not_a_newer_edit() {
        let next = || Graph::starter(1, 2);
        let discarded = |s: &mut State| {
            s.editor.touch_plugin();
            s.files.discarded = Some((s.editor.revision, s.editor.plugin_revision));
        };
        // "Stop and open offline" loads the preset the discard was meant for.
        let (mut s, id) = hosted();
        discarded(&mut s);
        s.replace_with(next(), None, Edits::Protect);
        assert_eq!(s.dialog, Dialog::None);
        assert!(s.editor.graph.node(&id).is_none());

        let (mut s, id) = hosted();
        discarded(&mut s);
        turn(&mut s, &id, 0.9);
        s.replace_with(next(), Some("Next".into()), Edits::Protect);
        assert_eq!(s.dialog, Dialog::Discard);
        assert_eq!(s.after_discard.as_deref(), Some("Next"));
        assert!(s.editor.graph.node(&id).is_some());
    }

    #[test]
    fn save_first_does_not_read_the_plug_ins_again() {
        // Reading them would fail here, and ask again.
        let (mut s, id) = hosted();
        s.replace_with(Graph::starter(1, 2), None, Edits::Saved);
        assert_eq!(s.dialog, Dialog::None);
        assert!(s.editor.graph.node(&id).is_none());

        let (mut s, id) = hosted();
        turn(&mut s, &id, 0.9);
        s.replace_with(Graph::starter(1, 2), None, Edits::Saved);
        assert_eq!(s.dialog, Dialog::Discard);
        assert!(s.editor.graph.node(&id).is_some());
    }

    /// A live document, and a preset for other channels waiting for review.
    fn matching() -> (State, String) {
        use crate::{audio_config::DeviceBinding, devices::fixture, state::DeviceCatalogCache};
        let (mut s, id) = hosted();
        let row = fixture::pair("Microphone", "Headphones");
        let catalog = DeviceCatalogCache {
            revision: 1,
            descriptors: vec![row.clone()],
        };
        s.picker.set_catalog(catalog, None);
        s.picker.choose(&row.catalog_id);
        assert!(s.picker.accept(fixture::caps(&row)));
        let device = s.picker.config().unwrap();
        s.session.caps = s.picker.caps.clone();
        s.settings.audio_device = Some(device.clone());
        s.remember_route(&device);
        s.session.device = Some(device);
        s.session.running = true;
        s.session.status = Status::Live;
        let mut next = Graph::starter(2, 2);
        let output = next.nodes.iter_mut().find(|n| n.kind == Kind::Output);
        output.unwrap().binding = Some(DeviceBinding::stereo([2, 3]));
        s.switch_document(next, Some("Next".into()));
        assert_eq!(s.dialog, Dialog::MatchChannels);
        (s, id)
    }
    /// Without an engine, an accepted replacement gets exactly this far.
    fn submitted(s: &State) -> bool {
        s.message.contains("unavailable in this view")
    }

    #[test]
    fn edits_made_while_matching_channels_are_offered_for_saving() {
        let (mut s, id) = matching();
        let before = s.editor.graph.clone();
        turn(&mut s, &id, 0.9);
        s.confirm_channels();
        assert_eq!(s.dialog, Dialog::Discard);
        assert_eq!(s.after_discard.as_deref(), Some("Next"));
        assert!(s.editor.dirty && s.running() && !submitted(&s));
        // Cancelling gives up the switch and keeps the document.
        s.cancel_dialog();
        assert_eq!(s.dialog, Dialog::None);
        assert!(s.editor.dirty && s.editor.graph == before);
        assert_eq!(s.files.current.as_deref(), Some("Show"));
        // Another request must not pick up the abandoned channels.
        s.request_document(Some("Next".into()));
        assert_eq!(s.dialog, Dialog::Discard);
        assert!(s.files.staged.is_none());

        // An edit without a parameter can only be found by asking the engine.
        let (mut s, _) = matching();
        s.confirm_channels();
        assert_eq!(s.dialog, Dialog::Discard);
        assert!(s.error && s.editor.dirty && !submitted(&s));
    }

    #[test]
    fn discarding_applies_the_reviewed_channels_without_asking_again() {
        let (mut s, id) = matching();
        turn(&mut s, &id, 0.9);
        s.confirm_channels();
        // This control never rests.
        turn(&mut s, &id, 0.2);
        let name = s.after_discard.take();
        s.replace_document(name);
        assert_eq!(s.dialog, Dialog::None);
        assert!(submitted(&s), "{}", s.message);

        // Discarded before the channels were reviewed, and not edited since.
        let (mut s, id) = matching();
        turn(&mut s, &id, 0.9);
        s.files.discarded = Some((s.editor.revision, s.editor.plugin_revision));
        s.confirm_channels();
        assert!(submitted(&s), "{}", s.message);
    }

    #[test]
    fn a_staged_replacement_is_dropped_when_it_no_longer_fits() {
        let after_save = |change: fn(&mut State)| {
            let (mut s, id) = matching();
            turn(&mut s, &id, 0.9);
            s.confirm_channels();
            s.dismiss();
            change(&mut s);
            let resumed = s.resume_staged(Edits::Saved);
            assert!(s.files.staged.is_none());
            assert_eq!(resumed, submitted(&s));
            resumed
        };
        assert!(after_save(|_| {}));
        // Saved over the preset it was read from, edited, rescanned, stopped.
        assert!(!after_save(|s| s.files.current = Some("NEXT".into())));
        assert!(!after_save(|s| s.editor.revision += 1));
        assert!(!after_save(|s| s.picker.catalog.revision += 1));
        assert!(!after_save(|s| s.session.running = false));
    }

    #[test]
    fn a_checked_replacement_still_needs_its_dialog_and_a_live_route() {
        let review = Dialog::MatchChannels;
        let (mut s, _) = matching();
        s.replacement_checked(review, false, Check::Saved);
        assert!(submitted(&s), "{}", s.message);

        for check in [Check::Saved, Check::Unsaved(None), Check::Stale] {
            let (mut s, _) = matching();
            s.cancel_dialog();
            s.replacement_checked(review, false, check);
            assert_eq!(s.dialog, Dialog::None);
            assert!(!submitted(&s) && !s.error);
        }
        let (mut s, _) = matching();
        s.session.running = false;
        s.replacement_checked(review, false, Check::Saved);
        assert!(!submitted(&s));
    }

    #[test]
    fn matching_the_open_document_to_a_device_never_offers_a_save() {
        let (mut s, id) = matching();
        turn(&mut s, &id, 0.9);
        s.session.start.as_mut().unwrap().incoming = None;
        s.confirm_channels();
        assert_ne!(s.dialog, Dialog::Discard);
        assert!(s.files.staged.is_none());
    }
}
