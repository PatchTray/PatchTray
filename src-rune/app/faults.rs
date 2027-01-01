//! Plug-ins that failed while audio was running. The engine then passes their
//! input through, so audio goes on and nothing else shows that one is missing.
//! A graph that could not be applied is another matter: see `State::fault`.
use super::*;
use serde::Deserialize;

#[derive(Default)]
pub struct Faults {
    /// Node id and number of every fault. Only the engine changes this, because
    /// it does not repeat a set that it has already sent.
    live: Vec<(String, u64)>,
    /// One of them has not been on screen yet.
    unseen: bool,
    /// It has been spoken in the meantime.
    spoken: bool,
    /// The plug-ins the visible message is about, none for any other message.
    shown: Vec<String>,
}

impl Faults {
    pub(super) fn message_replaced(&mut self) {
        self.shown.clear();
    }
    /// The plug-in the visible message can offer to reload.
    pub(crate) fn offer(&self) -> Option<&str> {
        match self.shown.as_slice() {
            [id] => Some(id),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct Report {
    nodes: Vec<Fault>,
}
#[derive(Deserialize)]
struct Fault {
    node_id: String,
    fault: u64,
}

fn quoted(names: &[String]) -> String {
    let names: Vec<_> = names.iter().map(|name| format!("“{name}”")).collect();
    names.join(", ")
}

/// `selects` is whether a selection shows the button that reloads the effect.
fn explain(names: &[String], selects: bool) -> String {
    let who = quoted(names);
    let reload = if selects {
        "Select each one to reload it."
    } else {
        "Reload each one from its menu."
    };
    if names.len() == 1 {
        format!("{who} stopped working, so PatchTray took it out of the signal path. Audio continues without it. Reload it to try again.")
    } else {
        format!("{who} stopped working, so PatchTray took them out of the signal path. Audio continues without them. {reload}")
    }
}

impl State {
    /// The engine skips this plug-in, because it failed in the live graph.
    pub fn dropped_out(&self, n: &graph::Node) -> bool {
        n.kind == Kind::Plugin
            && self.running()
            && self.faults.live.iter().any(|(id, _)| *id == n.id)
            && self
                .session
                .committed
                .as_ref()
                .and_then(|live| live.node(&n.id))
                .is_some_and(|live| live.path.eq_ignore_ascii_case(&n.path))
    }
    /// Takes the engine's complete set of faults.
    pub(crate) fn plugin_faults(&mut self, message: &str) -> bool {
        let Ok(report) = serde_json::from_str::<Report>(message) else {
            return false;
        };
        let now = report.nodes.into_iter().map(|n| (n.node_id, n.fault));
        let before = std::mem::replace(&mut self.faults.live, now.collect());
        if self.faults.live.iter().any(|fault| !before.contains(fault)) {
            self.faults.unseen = true;
            self.faults.spoken = false;
        }
        // An apply tries every plug-in again and reports its own result.
        if self.running() && !self.session.pending {
            let back: Vec<_> = before
                .iter()
                .filter(|(id, _)| self.faults.live.iter().all(|(live, _)| live != id))
                .filter_map(|(id, _)| Some(self.editor.graph.node(id)?.name.clone()))
                .collect();
            if !back.is_empty() {
                let verb = if back.len() == 1 { "is" } else { "are" };
                let text = format!("{} {verb} back in the signal path.", quoted(&back));
                if self.error && self.faults.shown.is_empty() {
                    self.say(text, LiveRegion::Polite);
                } else {
                    self.notice(text);
                }
            }
        }
        self.show_faults();
        true
    }
    /// Shows a new fault when nothing else needs the screen: an apply, whose
    /// result comes first, an open dialog, or a problem not yet dismissed.
    pub(super) fn show_faults(&mut self) -> bool {
        if !self.faults.unseen || self.session.pending || !self.running() {
            return false;
        }
        let nodes = self.editor.graph.nodes.iter();
        let (ids, names): (Vec<_>, Vec<_>) = nodes
            .filter(|n| self.dropped_out(n))
            .map(|n| (n.id.clone(), n.name.clone()))
            .unzip();
        if ids.is_empty() {
            self.faults.unseen = false;
            return false;
        }
        let text = explain(&names, self.selection_opens());
        if self.dialog != Dialog::None || (self.error && self.faults.shown.is_empty()) {
            if std::mem::replace(&mut self.faults.spoken, true) {
                return false;
            }
            self.say(text, LiveRegion::Assertive);
            return true;
        }
        self.fail(text);
        self.faults.shown = ids;
        self.faults.unseen = false;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Event;
    use serde_json::json;

    /// Two effects in a live route. The names contain words that other
    /// messages use to choose their button.
    fn live() -> (State, String, String) {
        let mut s = State::default();
        let mut graph = Graph::starter(1, 2);
        let a = graph
            .insert_plugin("D:/user/reverb.vst3", "Free Device", None)
            .unwrap();
        let b = graph
            .insert_plugin("D:/user/gate.vst3", "Gate", None)
            .unwrap();
        s.editor.load(graph.clone());
        s.session.committed = Some(graph);
        s.session.status = Status::Live;
        s.session.running = true;
        (s, a, b)
    }
    fn report(s: &mut State, faults: &[(&str, u64)]) {
        let nodes: Vec<_> = faults
            .iter()
            .map(|(id, fault)| json!({ "node_id": id, "fault": fault }))
            .collect();
        send(s, &json!({ "nodes": nodes }).to_string());
    }
    fn send(s: &mut State, message: &str) -> bool {
        s.ingest(Event {
            channel: "engine-event",
            data: json!({ "kind": 31, "code": 0, "message": message }),
        })
    }
    fn out(s: &State, id: &str) -> bool {
        s.dropped_out(s.editor.graph.node(id).unwrap())
    }

    #[test]
    fn a_fault_names_its_effect_and_offers_a_reload() {
        let (mut s, a, b) = live();
        report(&mut s, &[(&a, 1)]);
        assert!(out(&s, &a) && !out(&s, &b));
        assert!(s.error && s.message.contains("“Free Device”"));
        assert!(!s.message.contains("Gate") && !s.message.contains("D:/"));
        assert_eq!(s.faults.offer(), Some(a.as_str()));
        assert_eq!(
            s.announcements,
            [(s.message.clone(), LiveRegion::Assertive)]
        );
        // The graph was applied. Only this effect has failed in it.
        assert!(s.running() && s.session.failed_plugin.is_none());
        assert!(s.fault(s.editor.graph.node(&a).unwrap()).is_none());
    }
    #[test]
    fn several_faults_say_where_each_effect_is_reloaded() {
        for (quiet, way) in [
            (false, "Select each one to reload it."),
            (true, "Reload each one from its menu."),
        ] {
            let (mut s, a, b) = live();
            s.settings.preferences.native.quiet_selection = quiet;
            report(&mut s, &[(&a, 1), (&b, 2)]);
            assert!(s.message.ends_with(way), "{}", s.message);
        }
    }
    #[test]
    fn a_dismissed_fault_stays_on_its_card_and_is_not_repeated() {
        let (mut s, a, b) = live();
        report(&mut s, &[(&a, 1)]);
        s.clear_notice();
        s.announcements.clear();
        report(&mut s, &[(&a, 1)]);
        assert!(!s.show_faults() && s.message.is_empty() && s.announcements.is_empty());
        assert!(out(&s, &a) && s.faults.offer().is_none());
        // Another effect is news. Both are named, so neither can be offered.
        report(&mut s, &[(&a, 1), (&b, 2)]);
        assert!(s.message.contains("“Free Device”") && s.message.contains("“Gate”"));
        assert!(s.faults.offer().is_none());
        // The same effect failing again after a reload is news as well.
        s.clear_notice();
        report(&mut s, &[(&a, 3), (&b, 2)]);
        assert!(s.error && s.message.contains("“Free Device”"));
    }
    #[test]
    fn a_reload_replaces_the_fault_with_its_recovery() {
        let (mut s, a, _) = live();
        report(&mut s, &[(&a, 1)]);
        report(&mut s, &[]);
        assert!(!out(&s, &a) && !s.error && s.faults.offer().is_none());
        assert_eq!(s.message, "“Free Device” is back in the signal path.");
        // Another problem on screen is left alone.
        report(&mut s, &[(&a, 2)]);
        s.fail("The preset could not be saved.");
        assert!(s.faults.offer().is_none());
        s.announcements.clear();
        report(&mut s, &[]);
        assert_eq!(s.message, "The preset could not be saved.");
        assert_eq!(s.announcements.len(), 1);
        assert!(s.announcements[0].0.contains("is back"));
        assert_eq!(s.announcements[0].1, LiveRegion::Polite);
    }
    #[test]
    fn an_apply_is_reported_before_the_faults_of_its_graph() {
        let (mut s, a, _) = live();
        report(&mut s, &[(&a, 1)]);
        s.session.pending = true;
        s.notice("Applying the route…");
        // The old graph is gone, then the new one fails at once.
        report(&mut s, &[]);
        assert_eq!(s.message, "Applying the route…");
        report(&mut s, &[(&a, 2)]);
        assert_eq!(s.message, "Applying the route…");
        s.session.pending = false;
        s.notice("Audio is running.");
        assert!(s.show_faults());
        assert!(s.error && s.message.contains("“Free Device”"));
        // Without a new fault, nothing follows the result of an apply.
        s.notice("Audio is running.");
        assert!(!s.show_faults() && s.message == "Audio is running.");
    }
    #[test]
    fn a_fault_waits_for_a_dialog_or_an_undismissed_problem() {
        type Step = fn(&mut State);
        let holds: [(Step, Step); 2] = [
            (
                |s| s.fail("The preset could not be saved."),
                State::clear_notice,
            ),
            (|s| s.open(Dialog::Preferences), State::dismiss),
        ];
        for (hold, release) in holds {
            let (mut s, a, _) = live();
            hold(&mut s);
            let before = s.message.clone();
            s.announcements.clear();
            report(&mut s, &[(&a, 1)]);
            assert_eq!(s.message, before);
            assert!(out(&s, &a));
            // It is spoken at once, and only once while it waits.
            assert!(!s.show_faults());
            assert_eq!(s.announcements.len(), 1);
            assert_eq!(s.announcements[0].1, LiveRegion::Assertive);
            release(&mut s);
            assert!(s.show_faults());
            assert_eq!(s.faults.offer(), Some(a.as_str()));
        }
    }
    #[test]
    fn only_the_plugin_in_the_live_graph_is_marked() {
        let (mut s, a, _) = live();
        report(&mut s, &[(&a, 1)]);
        s.editor.graph.node_mut(&a).unwrap().path = "D:/user/other.vst3".into();
        assert!(!out(&s, &a));
        s.editor.graph.node_mut(&a).unwrap().path = "d:/USER/reverb.vst3".into();
        assert!(out(&s, &a));
        s.session.running = false;
        assert!(!out(&s, &a));
    }
    #[test]
    fn unknown_nodes_and_unreadable_reports_change_nothing() {
        let (mut s, a, _) = live();
        report(&mut s, &[("gone", 1)]);
        assert!(s.message.is_empty() && s.announcements.is_empty());
        report(&mut s, &[(&a, 2)]);
        for text in ["", "{}", "[]", r#"{"nodes":[{"node_id":1}]}"#] {
            assert!(!send(&mut s, text));
            assert!(out(&s, &a));
        }
    }
}
