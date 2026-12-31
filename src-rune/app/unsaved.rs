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
    /// The user chose to discard those made so far. `State::discard_agreed`
    /// tells whether there are newer ones.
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

/// Captures the plug-ins of `live`. Those in `loaded` have to answer. Others
/// never had an instance that could be edited, such as one added while audio
/// was stopped.
fn read_settings(
    mut live: Graph,
    loaded: &[String],
    capture: impl FnOnce(&mut Graph) -> Result<(), String>,
) -> Result<Graph, String> {
    // What is known so far must not pass for an answer.
    for node in live.nodes.iter_mut().filter(|n| n.kind == Kind::Plugin) {
        node.set_metadata("state", None);
    }
    capture(&mut live)?;
    let mut plugins = live.nodes.iter().filter(|n| n.kind == Kind::Plugin);
    match plugins.find(|n| settings(n).is_none() && loaded.contains(&n.id)) {
        Some(silent) => Err(format!("“{}” did not return its settings.", silent.name)),
        None => Ok(live),
    }
}

/// Captures the plug-ins of `live`, and returns it if one of them differs from
/// `saved`.
pub(super) fn read_edits(
    saved: &Graph,
    live: Graph,
    loaded: &[String],
    capture: impl FnOnce(&mut Graph) -> Result<(), String>,
) -> Result<Option<Graph>, String> {
    let live = read_settings(live, loaded, capture)?;
    let edited = live
        .nodes
        .iter()
        .filter(|n| n.kind == Kind::Plugin)
        .any(|node| {
            let before = saved.node(&node.id).and_then(settings);
            settings(node).is_some_and(|now| now != before.unwrap_or_default())
        });
    Ok(edited.then_some(live))
}

/// Whether a plug-in of `graph` still has a window. `answered` says that they
/// were read after their windows had been told to close. Both happen on one
/// thread and in this order, so none is left then. The engine does not report
/// every window that it closes.
fn windows_left(
    open: &mut std::collections::HashSet<String>,
    graph: &Graph,
    answered: bool,
) -> bool {
    if answered {
        for node in &graph.nodes {
            open.remove(&node.id);
        }
    }
    graph.nodes.iter().any(|node| open.contains(&node.id))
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

    /// The plug-ins that have an instance, so that they can return settings.
    pub(super) fn loaded_plugins(&self) -> Vec<String> {
        let nodes = self.editor.graph.nodes.iter();
        nodes
            .filter(|n| n.kind == Kind::Plugin)
            .filter(|n| self.params.phase(&n.id) != crate::parameters::Phase::Idle)
            .map(|n| n.id.clone())
            .collect()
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
        let loaded = self.loaded_plugins();
        let ticket = self.check_ticket();
        let flushed = self.flush_commands();
        let engine = self
            .host
            .as_ref()
            .map(|host| host.state.clone())
            .zip(self.reply());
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

    /// Ends a wait for the plug-ins. Returns whether the app is still in use.
    pub(super) fn finish_reading(&mut self) -> bool {
        if !self.closing {
            // What has been reported by now still belongs to this document. The
            // session counts as busy meanwhile, so that no edit is applied.
            self.drain_engine_events();
        }
        self.session.capturing = false;
        !self.closing
    }

    fn finish_check(
        &mut self,
        request: u64,
        ticket: (u64, u64),
        result: Result<Option<Graph>, String>,
        then: impl FnOnce(&mut State, Check),
    ) {
        if !self.finish_reading() {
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
                self.plugin_edited();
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

/// The windows of the plug-ins could still be used while the next document
/// loads, which can take many seconds. Those edits would go with the old one, so
/// the windows close first.
impl State {
    fn revisions(&self) -> (u64, u64) {
        (self.editor.revision, self.editor.plugin_revision)
    }

    /// Call this once the user has decided that the document goes, or right
    /// before its plug-ins are read for the last time. The engine keeps that
    /// order, so what it reads includes the last edit made in a window.
    pub(super) fn close_plugin_windows(&self) {
        let Some(host) = self.host.as_ref().filter(|_| self.session.hosted) else {
            return;
        };
        let nodes = self.editor.graph.nodes.iter();
        for node in nodes.filter(|n| n.kind == Kind::Plugin) {
            // Not only those known to be open: one may be opening just now. If
            // this fails, `windows_open` still finds the window.
            let _ = controls::close_plugin_editor(node.id.clone(), &host.state);
        }
    }

    /// Whether edits could still be made in a window of this document.
    fn windows_open(&self) -> bool {
        let hosted = self.session.hosted && self.handle.is_some();
        self.host.as_ref().filter(|_| hosted).is_some_and(|host| {
            let open = host.state.open_editors.lock();
            open.is_ok_and(|mut open| windows_left(&mut open, &self.editor.graph, false))
        })
    }

    /// Whether the plug-ins have, or may have, edits that the board does not
    /// have yet. `unread` alone cannot tell, because some are never reported.
    /// `check_edits` finds those in a patch that looks saved, but does not look
    /// into one that is known to have edits. A replacement asks only once, even
    /// if that failed.
    fn settings_unread(&self) -> bool {
        let edited = self.session.unread || self.editor.dirty;
        let mut nodes = self.editor.graph.nodes.iter();
        self.session.hosted
            && edited
            && !self.files.plugins_read
            && nodes.any(|n| n.kind == Kind::Plugin)
    }

    /// Whether `close_windows_first` has to run before the document is replaced.
    /// The user may have agreed to discard its edits, but keeps the document if
    /// Stop interrupts the replacement. By then it is too late to read them.
    pub(super) fn must_read_first(&self) -> bool {
        let engine = self.host.is_some() && self.handle.is_some();
        self.windows_open() || (engine && self.settings_unread())
    }

    /// Runs `then` once no window of this document is left, and tells it whether
    /// there were edits until then. If one stays open, so does the document.
    /// The settings that the plug-ins return on this occasion go on the board.
    pub(super) fn close_windows_first(
        &mut self,
        then: impl FnOnce(&mut State, bool) + Send + 'static,
    ) {
        let engine = self.host.as_ref().map(|host| host.state.clone());
        let Some((state, handle)) = engine.zip(self.reply()) else {
            then(self, false);
            return;
        };
        let request = self.supersede_check();
        let (before, generation) = (self.revisions(), self.session.generation);
        let windows = self.windows_open();
        let loaded = self.loaded_plugins();
        let board = self.editor.graph.clone();
        // A value that was not sent is missing from what they return.
        let sent = self.flush_commands().is_ok();
        self.close_plugin_windows();
        self.session.capturing = true;
        runtime::pool().spawn_blocking(move || {
            let mut answered = false;
            let live = read_settings(board.clone(), &loaded, |graph| {
                let result = engine::capture(&state, graph);
                answered = result.is_ok();
                result
            });
            let live = live.ok().filter(|_| sent);
            let open = state.open_editors.lock();
            let closed = open.is_ok_and(|mut open| !windows_left(&mut open, &board, answered));
            handle.update(move |s, _| {
                let before = s.settings_read(live.as_ref(), windows, before);
                s.windows_closed(request, (before, generation), closed, then);
            });
        });
    }

    /// Keeps the settings in `live`, if every plug-in returned them. If not, a
    /// save has to say so once they are gone. Returns the revisions that tell
    /// `windows_closed` whether there was an edit since `before`. Without a
    /// window, only one of the patch itself counts: the user has decided about
    /// the others, and a control that never rests could otherwise ask forever.
    fn settings_read(
        &mut self,
        live: Option<&Graph>,
        windows: bool,
        before: (u64, u64),
    ) -> (u64, u64) {
        if let Some(live) = live {
            self.keep_settings(live, before.1);
        } else {
            self.session.unread = true;
        }
        if windows || self.closing {
            return before;
        }
        self.drain_engine_events();
        (before.0, self.editor.plugin_revision)
    }

    fn windows_closed(
        &mut self,
        request: u64,
        (revisions, generation): ((u64, u64), u64),
        closed: bool,
        then: impl FnOnce(&mut State, bool),
    ) {
        if !self.finish_reading() {
            return;
        }
        let superseded = self.files.leaving != request;
        let stale = self.session.generation != generation;
        let edited = self.revisions() != revisions;
        // As in `finish_check`.
        if superseded || stale || edited || !closed {
            self.continue_held_edit();
        }
        if superseded {
            return;
        }
        if !closed {
            self.fail("A plug-in window did not close, so your patch is still open. Close the window and try again, or stop audio first.");
        } else if stale {
            self.notice("The patch changed before it could be replaced. Try again.");
        } else {
            self.files.plugins_read = true;
            then(self, edited);
            self.files.plugins_read = false;
        }
    }
}

/// A preset can wait for its channels or a low start to be confirmed. Plug-in
/// windows stay open behind those dialogs, so confirming has to check again.
impl State {
    /// Whether the user has already given up every edit made so far.
    pub(super) fn discard_agreed(&self) -> bool {
        self.files.discarded == Some((self.editor.revision, self.editor.plugin_revision))
    }

    /// Whether the user chose to discard, but the patch has changed since.
    pub(crate) fn discard_outdated(&self) -> bool {
        self.files.discarded.is_some() && !self.discard_agreed()
    }

    /// Offers to save before `name` replaces the document. With `staged`, the
    /// answer continues that replacement instead of preparing a new one.
    pub(super) fn offer_replace(
        &mut self,
        name: Option<String>,
        staged: Option<Staged>,
        problem: Option<String>,
    ) {
        self.after_discard = name;
        self.files.staged = staged;
        self.offer_save(Dialog::Discard, problem);
    }

    /// The save prompt was cancelled, or another dialog has taken its place.
    /// Its answers do not come here: they close it with `dismiss` and go on.
    pub(super) fn forget_replacement(&mut self) {
        self.after_discard = None;
        self.files.staged = None;
        self.files.discarded = None;
    }

    /// Offers to save before a document that is ready to open, and keeps it for
    /// the answer. Reading it again would leave time for more edits, and a
    /// control that never rests could then ask forever.
    pub(super) fn offer_loaded(
        &mut self,
        graph: Graph,
        name: Option<String>,
        problem: Option<String>,
    ) {
        let staged = name.clone().map(|name| Staged::Loaded(name, graph));
        self.offer_replace(name, staged, problem);
    }

    /// Continues a confirmed route once the lost one has stopped. Plug-ins can
    /// still be edited until then. If they were, the answer to the save prompt
    /// only opens the preset. Audio must not start by itself after that.
    pub(super) fn resume_after_stop(&mut self, request: StartRequest) {
        if self.editor.dirty && !self.discard_agreed() {
            if let Some((name, graph)) = request.incoming {
                self.offer_loaded(graph, Some(name), None);
                return;
            }
        }
        self.finish_route(request, true);
    }

    /// The audio has ended while the channels of a preset were reviewed. There is no route
    /// left that it could go on, so it opens without one, as any preset does then.
    pub(super) fn open_unrouted(&mut self, request: StartRequest, edits: Edits) {
        if self.busy() || self.files.pending {
            self.fail("Wait for the current operation to finish.");
        } else if let Some((name, graph)) = request.incoming {
            self.dismiss();
            self.replace_with(graph, Some(name), edits);
        }
    }

    /// Offers to save before a preset that is ready to open on a confirmed route,
    /// and keeps both for the answer.
    pub(super) fn offer_route(
        &mut self,
        request: StartRequest,
        consent: bool,
        problem: Option<String>,
    ) {
        let name = request.incoming.as_ref().map(|(name, _)| name.clone());
        let staged = Staged::Route(Box::new(request), consent);
        self.offer_replace(name, Some(staged), problem);
    }

    pub(super) fn confirm_replacement(&mut self, consent: bool) {
        let dialog = self.dialog;
        if !self.editor.dirty {
            // Otherwise the save prompt comes first, and can be cancelled.
            self.close_plugin_windows();
        }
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
                } else {
                    self.open_unrouted(request, Edits::Saved);
                }
            }
            Check::Unsaved(problem) => self.offer_route(request, consent, problem),
            Check::Stale => {
                self.fail("The patch changed before it could be replaced. Try again.");
            }
        }
    }

    /// Applies what was confirmed or read before the save prompt right away.
    /// Another review would leave time for more edits, and a control that never
    /// rests could then ask forever.
    pub(super) fn resume_staged(&mut self, edits: Edits) -> bool {
        let staged = self.files.staged.take();
        let Some(staged) = staged.filter(|_| edits != Edits::Protect) else {
            return false;
        };
        // The save may have overwritten the very preset that was staged.
        let name = match &staged {
            Staged::Loaded(name, _) => Some(name),
            Staged::Route(request, _) => request.incoming.as_ref().map(|(name, _)| name),
        };
        let current = self.files.current.as_deref().map(str::to_lowercase);
        if edits == Edits::Saved && current == name.map(|name| name.to_lowercase()) {
            return false;
        }
        match staged {
            Staged::Route(request, consent) => self.resume_replacement(*request, consent),
            Staged::Loaded(..) if self.files.pending => false,
            Staged::Loaded(name, graph) => {
                self.replace_with(graph, Some(name), edits);
                true
            }
        }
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
    fn a_window_counts_as_open_until_the_engine_has_looked() {
        let (s, id) = hosted();
        let graph = &s.editor.graph;
        let mut open = std::collections::HashSet::from(["other".to_string()]);
        assert!(!windows_left(&mut open, graph, false));
        open.insert(id);
        assert!(windows_left(&mut open, graph, false));
        // It closed without a report. That must not block every later preset.
        assert!(!windows_left(&mut open, graph, true));
        assert!(!windows_left(&mut open, graph, false));
        assert!(open.contains("other"));
    }

    #[test]
    fn a_document_goes_only_after_its_windows_and_with_no_edit_unnoticed() {
        // What the replacement is told, or nothing if it must not go on.
        let wait = |closed: bool, meanwhile: fn(&mut State, &str)| {
            let (mut s, id) = routed();
            let request = s.supersede_check();
            let before = (s.revisions(), s.session.generation);
            s.session.capturing = true;
            meanwhile(&mut s, &id);
            let mut told = None;
            s.windows_closed(request, before, closed, |_, edited| told = Some(edited));
            assert!(!s.session.capturing && s.editor.graph.node(&id).is_some());
            (told, s.error)
        };
        assert_eq!(wait(true, |_, _| {}), (Some(false), false));
        assert_eq!(
            wait(true, |s, id| assert!(turn(s, id, 0.9))),
            (Some(true), false)
        );
        let renamed = wait(true, |s, id| {
            let mut graph = s.editor.graph.clone();
            graph.node_mut(id).unwrap().name.push('+');
            s.editor.commit(graph, true);
        });
        assert_eq!(renamed, (Some(true), false));
        // A window that is still open keeps the document.
        assert_eq!(wait(false, |_, _| {}), (None, true));
        // Stopped, quitting was requested, or the app is closing.
        assert_eq!(wait(true, |s, _| s.session.generation += 1), (None, false));
        let asked = wait(true, |s, _| {
            s.supersede_check();
        });
        assert_eq!(asked, (None, false));
        assert_eq!(wait(true, |s, _| s.closing = true), (None, false));
    }

    #[test]
    fn unread_settings_are_asked_for_once_per_replacement() {
        let (mut s, id) = routed();
        assert!(!s.settings_unread(), "nothing was edited");
        turn(&mut s, &id, 0.9);
        assert!(s.settings_unread());
        // There is no engine here that could answer.
        assert!(!s.must_read_first());

        // They did not answer. This replacement goes on, and says what is
        // missing if it is interrupted. The next one asks again.
        let request = s.supersede_check();
        let before = (s.revisions(), s.session.generation);
        s.session.capturing = true;
        let mut told = None;
        s.windows_closed(request, before, true, |s, edited| {
            told = Some((edited, s.settings_unread()));
        });
        assert_eq!(told, Some((false, false)));
        assert!(s.session.unread && s.settings_unread());
        s.session.hosted = false;
        assert!(!s.settings_unread(), "too late");
    }

    /// A sample was loaded in a window that is closed again. The plug-in did not
    /// report that. Then the user renamed a card, which is all the app knows.
    fn silently_edited() -> (State, String) {
        let (mut s, id) = routed();
        assert!(!s.settings_unread(), "`check_edits` looks into this one");
        let mut graph = s.editor.graph.clone();
        graph.node_mut(&id).unwrap().name.push('+');
        s.editor.commit(graph, true);
        assert!(s.editor.dirty && !s.session.unread);
        (s, id)
    }

    #[test]
    fn a_discard_does_not_hide_an_edit_that_was_never_reported() {
        for answers in [true, false] {
            let (mut s, id) = silently_edited();
            s.request_document(Some("Next".into()));
            discard(&mut s);
            assert!(s.discard_agreed() && !s.session.unread);
            assert!(s.settings_unread(), "replaced without a look");

            // What the worker of `close_windows_first` found.
            let live = with_state(&s.editor.graph, &id, NEW);
            let request = s.supersede_check();
            let generation = s.session.generation;
            s.session.capturing = true;
            let before = s.revisions();
            let before = s.settings_read(answers.then_some(&live), false, before);
            let mut told = None;
            s.windows_closed(request, (before, generation), true, |s, edited| {
                told = Some((edited, s.settings_unread()));
            });
            assert_eq!(told, Some((false, false)), "asked or read again");
            assert!(s.discard_agreed(), "the user has answered already");

            // Stop interrupts the apply. See `apply_interrupted`.
            s.session.generation += 1;
            s.session.hosted = false;
            s.session.running = false;
            s.session.status = Status::Stopped;
            s.save();
            let state = settings(s.editor.graph.node(&id).unwrap());
            if answers {
                assert_eq!((state, s.dialog), (Some(NEW), Dialog::None));
                assert!(s.message.contains("storage is unavailable"));
            } else {
                assert_eq!((state, s.dialog), (Some(OLD), Dialog::PartialSave));
            }
            assert!(s.editor.dirty);
        }
    }

    #[test]
    fn only_a_loaded_patch_with_edits_is_read_before_it_goes() {
        // The channels are reviewed after Discard, with time for more edits.
        let (mut s, id) = silently_edited();
        s.files.discarded = Some(s.revisions());
        s.replace_with(unmatched(), Some("Next".into()), Edits::Discard);
        assert_eq!(s.dialog, Dialog::MatchChannels);
        assert!(s.discard_agreed() && s.settings_unread());

        // A save has read them already.
        let (revision, plugin_revision) = s.revisions();
        let saved = with_state(&s.editor.graph, &id, NEW);
        s.editor.mark_saved(saved, revision, plugin_revision);
        assert!(!s.editor.dirty && !s.settings_unread());

        // The engine has none of them, or there are none.
        let (mut s, _) = silently_edited();
        s.session.hosted = false;
        assert!(!s.settings_unread());
        let mut s = State::default();
        s.session.hosted = true;
        s.editor.lose_file();
        assert!(s.editor.dirty && !s.settings_unread());
    }

    #[test]
    fn a_read_before_a_replacement_keeps_the_edits_without_asking_again() {
        let (mut s, id) = hosted();
        turn(&mut s, &id, 0.9);
        let live = with_state(&s.editor.graph, &id, NEW);
        let before = s.revisions();
        assert_eq!(s.settings_read(Some(&live), false, before), before);
        assert_eq!(settings(s.editor.graph.node(&id).unwrap()), Some(NEW));
        assert!(!s.session.unread && s.editor.dirty);

        // This control never rests, so its last value may be missing.
        turn(&mut s, &id, 0.2);
        let now = s.revisions();
        assert_ne!(now, before);
        assert_eq!(s.settings_read(Some(&live), false, before), now);
        assert!(s.session.unread);
        // In a window, it can be the user who still turns it.
        assert_eq!(s.settings_read(Some(&live), true, before), before);

        // An edit of the patch counts in any case.
        let mut graph = s.editor.graph.clone();
        graph.node_mut(&id).unwrap().name.push('+');
        s.editor.commit(graph, true);
        assert_ne!(s.settings_read(None, false, now), s.revisions());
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

    /// A live document on a confirmed route.
    fn routed() -> (State, String) {
        use crate::{devices::fixture, state::DeviceCatalogCache};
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
        (s, id)
    }
    /// A preset for channels that the route does not have.
    fn unmatched() -> Graph {
        let mut next = Graph::starter(2, 2);
        let output = next.nodes.iter_mut().find(|n| n.kind == Kind::Output);
        let binding = crate::audio_config::DeviceBinding::stereo([2, 3]);
        output.unwrap().binding = Some(binding);
        next
    }
    /// A live document, and a preset for other channels waiting for review.
    fn matching() -> (State, String) {
        let (mut s, id) = routed();
        s.switch_document(unmatched(), Some("Next".into()));
        assert_eq!(s.dialog, Dialog::MatchChannels);
        (s, id)
    }
    /// Without an engine, an accepted replacement gets exactly this far.
    fn submitted(s: &State) -> bool {
        s.message.contains("unavailable in this view")
    }
    /// Answers the save prompt as its Discard button does. There is no storage
    /// here, so a preset that has to be read never opens.
    fn discard(s: &mut State) {
        assert_eq!(s.dialog, Dialog::Discard);
        let name = s.after_discard.take();
        s.replace_document(name);
    }
    /// Whether "Next" has replaced the document, as far as that is possible.
    fn opened(s: &State, id: &str) -> bool {
        if s.running() {
            return submitted(s);
        }
        let current = s.files.current.as_deref() == Some("Next");
        assert_eq!(current, s.editor.graph.node(id).is_none());
        current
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

    /// The menu of the tray can stop the audio while the channels are reviewed. What
    /// "continue" is about is the preset, and it opens like any other without audio.
    #[test]
    fn a_reviewed_preset_opens_after_the_audio_has_stopped() {
        let stopped = |status| {
            let (mut s, id) = matching();
            if status == Status::Live {
                turn(&mut s, &id, 0.9);
                assert!(s.editor.dirty);
            }
            s.session.running = false;
            s.session.status = status;
            // Nothing that only an engine could know.
            s.session.hosted = false;
            (s, id)
        };
        let (mut s, id) = stopped(Status::Stopped);
        s.confirm_channels();
        assert_eq!(s.dialog, Dialog::None);
        assert!(opened(&s, &id) && !s.running() && !s.error);
        assert_eq!(s.message, "Loaded Next.");
        // It stops after "continue", while the plug-ins are read.
        let (mut s, id) = stopped(Status::Stopped);
        s.replacement_checked(Dialog::MatchChannels, false, Check::Saved);
        assert_eq!(s.dialog, Dialog::None);
        assert!(opened(&s, &id), "{}", s.message);
        // What is not saved is asked about first, as with audio.
        let (mut s, id) = stopped(Status::Live);
        s.session.status = Status::Stopped;
        s.confirm_channels();
        assert_eq!(s.dialog, Dialog::Discard);
        assert!(!opened(&s, &id) && s.editor.dirty);
        discard(&mut s);
        assert_eq!(s.dialog, Dialog::None);
        assert!(opened(&s, &id), "{}", s.message);
        // It has not stopped yet, and nothing can be opened before that. The review stays.
        let (mut s, id) = stopped(Status::Stopping);
        s.confirm_channels();
        assert_eq!(s.dialog, Dialog::MatchChannels);
        assert!(s.error && s.message.starts_with("Wait"), "{}", s.message);
        s.session.status = Status::Stopped;
        s.confirm_channels();
        assert!(opened(&s, &id), "{}", s.message);
        // The device has gone. That takes an answer of its own.
        let (mut s, id) = stopped(Status::Lost);
        s.confirm_channels();
        assert!(!opened(&s, &id) && s.error && !s.message.is_empty());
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

    /// A live document, and one that has stopped and has no device any more.
    fn live_and_stopped() -> [(State, String); 2] {
        [routed(), hosted()]
    }

    #[test]
    fn a_discard_is_final_for_the_edits_it_was_made_for() {
        for (mut s, id) in live_and_stopped() {
            turn(&mut s, &id, 0.9);
            s.request_document(Some("Next".into()));
            discard(&mut s);
            assert!(!opened(&s, &id), "not read yet");
            s.replace_with(Graph::starter(1, 2), Some("Next".into()), Edits::Discard);
            assert_eq!(s.dialog, Dialog::None);
            assert!(opened(&s, &id), "{}", s.message);
        }
    }

    #[test]
    fn a_discard_covers_neither_a_newer_layout_nor_a_newer_plug_in_edit() {
        let edits: [fn(&mut State, &str); 2] = [
            |s, id| assert!(turn(s, id, 0.2)),
            |s, id| {
                let mut graph = s.editor.graph.clone();
                graph.node_mut(id).unwrap().name.push('+');
                s.editor.commit(graph, true);
            },
        ];
        for edit in edits {
            for (mut s, id) in live_and_stopped() {
                turn(&mut s, &id, 0.9);
                s.request_document(Some("Next".into()));
                discard(&mut s);
                edit(&mut s, &id);
                let edited = s.editor.graph.clone();
                s.replace_with(Graph::starter(1, 2), Some("Next".into()), Edits::Discard);
                assert_eq!(s.dialog, Dialog::Discard);
                assert_eq!(s.after_discard.as_deref(), Some("Next"));
                assert!(s.discard_outdated() && !s.error);
                assert!(!opened(&s, &id));
                s.cancel_dialog();
                assert!(s.editor.dirty && s.editor.graph == edited);
            }
        }
    }

    #[test]
    fn a_cancelled_replacement_is_not_continued_by_another_request() {
        let cancelled = || {
            let (mut s, id) = hosted();
            turn(&mut s, &id, 0.9);
            s.request_document(Some("Next".into()));
            discard(&mut s);
            turn(&mut s, &id, 0.2);
            s.replace_with(Graph::starter(1, 2), Some("Next".into()), Edits::Discard);
            assert!(s.files.staged.is_some() && s.discard_outdated());
            s.cancel_dialog();
            assert!(s.files.staged.is_none() && s.files.discarded.is_none());
            assert!(s.after_discard.is_none() && s.editor.dirty);
            s
        };
        for name in [None, Some("Next"), Some("Other")] {
            let mut s = cancelled();
            s.request_document(name.map(str::to_owned));
            assert!(s.files.staged.is_none() && !s.discard_outdated());
            discard(&mut s);
            assert_ne!(s.files.current.as_deref(), Some("Next"));

            let mut s = cancelled();
            s.replace_document(name.map(str::to_owned));
            assert!(s.files.staged.is_none());
            assert_ne!(s.files.current.as_deref(), Some("Next"));
        }
    }

    #[test]
    fn the_prompt_says_when_the_patch_changed_after_the_discard() {
        use rune::{App, AppSpec, Env, Runtime};
        let size = (1280., 800.);
        let app = App::new(AppSpec::new(
            "PatchTray discard tests",
            size,
            State::default,
            crate::ui::view,
        ));
        let mut rt = app
            .init(|| hosted().0)
            .on_key_capture(State::key_first)
            .headless_runtime(size, Env::new(true, 1.));
        rt.frame(0.);
        let id = rt.state.editor.selected[0].clone();
        let explained = |rt: &mut Runtime<State>| {
            assert_eq!(rt.state.dialog, Dialog::Discard);
            rt.frame(0.016);
            let shown = rt.elements().into_iter().filter(|e| !e.exiting);
            let mut texts = shown.filter_map(|e| e.text);
            texts.any(|t| t.contains("changed after you chose to discard"))
        };
        let next = || Some("Next".to_string());

        let node = id.clone();
        rt.update(move |s, _| {
            turn(s, &node, 0.9);
            s.request_document(next());
        });
        assert!(!explained(&mut rt), "nothing was discarded yet");
        rt.update(move |s, _| {
            discard(s);
            turn(s, &id, 0.2);
            s.replace_with(Graph::starter(1, 2), next(), Edits::Discard);
        });
        assert!(explained(&mut rt));
        // Saving first is another decision. Later edits do not outdate that.
        rt.update(move |s, _| {
            s.save_and_continue();
            s.replace_with(Graph::starter(1, 2), next(), Edits::Saved);
        });
        assert!(!explained(&mut rt));
    }

    #[test]
    fn edits_made_while_a_lost_route_stops_are_offered_for_saving() {
        // A preset was confirmed, and waits for the driver to stop.
        let stopping = |discarded: bool| {
            let (mut s, id) = matching();
            if discarded {
                turn(&mut s, &id, 0.9);
                s.files.discarded = Some((s.editor.revision, s.editor.plugin_revision));
            }
            let request = s.session.start.clone();
            s.dismiss();
            s.session.running = false;
            s.session.status = Status::Stopping;
            s.session.switch_after_stop = request;
            (s, id)
        };
        let stopped = |s: &mut State| s.device_state(&json!({ "status": "Stopped" }));
        for discarded in [false, true] {
            let (mut s, _) = stopping(discarded);
            stopped(&mut s);
            assert_eq!(s.dialog, Dialog::None);
            assert!(submitted(&s), "{}", s.message);

            let (mut s, id) = stopping(discarded);
            turn(&mut s, &id, 0.2);
            stopped(&mut s);
            assert_eq!(s.dialog, Dialog::Discard);
            assert_eq!(s.discard_outdated(), discarded);
            assert!(!submitted(&s) && !opened(&s, &id));
            // The preset opens, but nothing starts to play after the prompt.
            turn(&mut s, &id, 0.4);
            discard(&mut s);
            assert_eq!(s.dialog, Dialog::None);
            assert!(opened(&s, &id) && !submitted(&s), "{}", s.message);
            assert!(!s.session.pending && s.session.status == Status::Stopped);
        }

        // Other channels for the open document do not replace its edits.
        let (mut s, id) = stopping(false);
        let request = s.session.switch_after_stop.as_mut().unwrap();
        request.incoming = None;
        request.plan = None;
        turn(&mut s, &id, 0.2);
        stopped(&mut s);
        assert_ne!(s.dialog, Dialog::Discard);
        assert!(s.editor.dirty && s.editor.graph.node(&id).is_some());
    }

    #[test]
    fn a_control_that_never_rests_is_asked_about_once_per_read() {
        for (mut s, id) in live_and_stopped() {
            turn(&mut s, &id, 0.9);
            s.request_document(Some("Next".into()));
            discard(&mut s);
            turn(&mut s, &id, 0.2);
            s.replace_with(Graph::starter(1, 2), Some("Next".into()), Edits::Discard);
            // It moves on behind the prompt, but there is nothing left to read.
            turn(&mut s, &id, 0.4);
            discard(&mut s);
            assert_eq!(s.dialog, Dialog::None);
            assert!(opened(&s, &id), "{}", s.message);
        }
        // The same for edits that were only found by asking the plug-ins,
        // which fails here.
        for (mut s, id) in live_and_stopped() {
            s.replace_with(Graph::starter(1, 2), Some("Next".into()), Edits::Protect);
            assert!(s.error && s.editor.dirty);
            turn(&mut s, &id, 0.4);
            discard(&mut s);
            assert_eq!(s.dialog, Dialog::None);
            assert!(opened(&s, &id), "{}", s.message);
        }
    }

    #[test]
    fn a_preset_kept_for_the_answer_still_gets_its_channels_reviewed() {
        let (mut s, id) = routed();
        turn(&mut s, &id, 0.9);
        s.replace_with(unmatched(), Some("Next".into()), Edits::Discard);
        discard(&mut s);
        assert_eq!(s.dialog, Dialog::MatchChannels);
        assert!(!submitted(&s));
        // The discard does not cover an edit made during the review either.
        turn(&mut s, &id, 0.2);
        s.confirm_channels();
        assert!(!submitted(&s));
        turn(&mut s, &id, 0.4);
        discard(&mut s);
        assert_eq!(s.dialog, Dialog::None);
        assert!(submitted(&s), "{}", s.message);
    }

    #[test]
    fn saving_first_opens_the_preset_that_was_kept_only_if_it_is_still_right() {
        let after_save = |change: fn(&mut State, &str)| {
            let (mut s, id) = hosted();
            turn(&mut s, &id, 0.9);
            // Edited after the save, while the preset was read.
            s.replace_with(Graph::starter(1, 2), Some("Next".into()), Edits::Saved);
            assert_eq!(s.dialog, Dialog::Discard);
            s.dismiss();
            let (revision, plugin_revision) = (s.editor.revision, s.editor.plugin_revision);
            let graph = s.editor.graph.clone();
            s.editor.mark_saved(graph, revision, plugin_revision);
            assert!(!s.editor.dirty);
            change(&mut s, &id);
            let resumed = s.resume_staged(Edits::Saved);
            assert!(resumed || s.files.staged.is_none());
            (resumed, opened(&s, &id), s.dialog)
        };
        assert_eq!(after_save(|_, _| {}), (true, true, Dialog::None));
        // Saved over the preset itself, or another file is still being written.
        let again = (false, false, Dialog::None);
        let saved_over = after_save(|s, _| s.files.current = Some("NEXT".into()));
        assert_eq!(saved_over, again);
        assert_eq!(after_save(|s, _| s.files.pending = true), again);
        // Edited once more.
        let edited = after_save(|s, id| assert!(turn(s, id, 0.2)));
        assert_eq!(edited, (true, false, Dialog::Discard));
    }

    #[test]
    fn review_discard_cannot_drop_new_knob_turn_during_preset_read() {
        let (mut s, id) = hosted();
        assert!(turn(&mut s, &id, 0.65));
        s.request_document(Some("Next".into()));
        assert_eq!(s.dialog, Dialog::Discard);
        s.replace_document(Some("Next".into()));
        assert!(s.discard_agreed());
        // No file worker in this fixture. Resume the same code as open_preset's
        // successful read callback, with one real parameter event in between.
        let rev = s.editor.revision;
        s.files.pending = true;
        assert!(turn(&mut s, &id, 0.9));
        assert!(!s.discard_agreed());
        assert_eq!(rev, s.editor.revision);
        assert!(s.editor.dirty);
        s.files.pending = false;
        s.replace_with(Graph::starter(1, 2), Some("Next".into()), Edits::Discard);
        assert_eq!(
            s.dialog,
            Dialog::Discard,
            "open={:?} dirty={} original_present={}",
            s.files.current,
            s.editor.dirty,
            s.editor.graph.node(&id).is_some()
        );
    }
}
