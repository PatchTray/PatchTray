//! Saving the open preset replaces its file without asking. That must not take
//! a version that a synced folder or another program has put there meanwhile.
use super::*;

/// Writes `graph` as far as `overwrite` allows. `known` is the version the
/// editor last loaded or saved, which includes the plug-in settings.
pub(super) fn store(
    dir: &std::path::Path,
    name: &str,
    graph: &Graph,
    known: &Graph,
    overwrite: Overwrite,
) -> Result<Option<storage::Conflict>, String> {
    let document = graph.to_json();
    if overwrite != Overwrite::OwnVersion {
        let agreed = overwrite == Overwrite::Agreed;
        return storage::save(dir, name, &document, agreed).map(|()| None);
    }
    // Loading migrates old presets, moves the included effect, and spreads cards
    // of the application before this one, all in memory only. A file that differs
    // in nothing else has not changed.
    let known = known.to_json();
    storage::save_over(dir, name, &document, &known, |found| {
        let shown = shown(found)?.to_json();
        // The user can also have put the cards there, and saved them like that.
        Ok(if shown == known {
            shown
        } else {
            decode(found)?.to_json()
        })
    })
}

impl State {
    /// Asks before replacing a file that is not the version this patch came
    /// from. What was meant to follow the save waits for the answer.
    pub(super) fn hold_save(&mut self, write: Write, conflict: storage::Conflict) {
        self.files.pending = false;
        let intent = self.files.after_save.take();
        // Without this, a patch that looked saved could be closed unasked
        // after Cancel, although no file holds it any more.
        self.editor.lose_file();
        self.dismiss();
        self.files.after_save = intent;
        self.files.target = write.name;
        self.files.held_save = Some(HeldSave {
            conflict,
            with_capture: write.with_capture,
            switch_held: write.switch_held,
        });
        self.dialog = Dialog::Overwrite;
        self.reveal_failure();
    }

    /// The user agreed to replace the preset that `Dialog::Overwrite` names.
    pub fn replace_preset(&mut self) {
        let held = self.files.held_save.as_ref();
        let with_capture = held.is_none_or(|held| held.with_capture);
        self.write_preset(self.files.target.clone(), Overwrite::Agreed, with_capture);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Conflict;
    use serde_json::json;

    const OLD_FOLDER: &str = "C:/Old/PatchTray Voice.vst3";

    /// As an early version saved it: untyped cables, no positions, and the
    /// included effect in a folder that is gone.
    fn old_preset() -> Value {
        json!({
            "nodes": [
                { "id": "in", "type": "input", "portType": "mono" },
                { "id": "fx", "type": "plugin", "path": OLD_FOLDER,
                  "patchtray_effect": "voice-v1", "state": "QUJD" },
                { "id": "out", "type": "output" },
            ],
            "connections": [
                { "source": "in", "source_channel": 0, "target": "fx", "target_channel": 0 },
                { "source": "fx", "source_channel": 0, "target": "out", "target_channel": 0 },
            ],
        })
    }
    fn with_state(graph: &Graph, state: &str) -> Graph {
        let mut graph = graph.clone();
        let node = graph.node_mut("fx").unwrap();
        node.set_metadata("state", Some(json!(state)));
        graph
    }

    #[test]
    fn ordinary_edits_and_saves_never_ask() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("Show.json"), old_preset().to_string()).unwrap();
        let mut known = read_patch(dir, "Show", false).unwrap();
        assert_ne!(known.node("fx").unwrap().path, OLD_FOLDER);

        // Migrated in memory, then rebound and edited, saved, and edited again.
        // Values the app adds itself have to survive the comparison as well.
        for step in 0..3 {
            let mut next = with_state(&known, &format!("STATE{step}"));
            let binding = crate::audio_config::DeviceBinding::mono(step);
            next.set_binding("in", binding).unwrap();
            let node = next.node_mut("fx").unwrap();
            node.accepts_midi = Some(true);
            node.x += 1. / 3.;
            let values = json!([0.1 + 0.2, 1. / 3., 5e-324, 1e23, step]);
            next.set_metadata("device_affinity", Some(values));
            library::voice::for_save(&mut next);
            let stored = store(dir, "Show", &next, &known, Overwrite::OwnVersion);
            assert_eq!(stored, Ok(None), "step {step}");
            known = next;
        }
    }

    /// Two effects beside each other, as they were saved while cards were narrow.
    fn narrow_preset() -> Value {
        let mut graph = decode(&old_preset()).unwrap();
        graph.insert_plugin("C:/Fx/EQ.vst3", "EQ", None).unwrap();
        for (i, id) in ["in", "fx", "out"].into_iter().enumerate() {
            let node = graph.node_mut(id).unwrap();
            // The new one is between the other effect and the output.
            (node.x, node.y) = ([80., 370., 950.][i], 180.);
        }
        let mut nodes = graph.nodes.iter_mut();
        let new = nodes.find(|n| n.name == "EQ").unwrap();
        (new.x, new.y) = (660., 180.);
        let mut document = graph.to_json();
        // Nothing marked the places then.
        document
            .as_object_mut()
            .unwrap()
            .remove("layout_version")
            .unwrap();
        document
    }

    /// Every way from the editor to a file and back, for cards that lie on each
    /// other because somebody put them there.
    #[test]
    fn places_that_were_saved_here_are_the_places_that_open() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let places = |graph: &Graph| -> Vec<_> { graph.nodes.iter().map(|n| (n.x, n.y)).collect() };
        storage::save(dir, "Show", &narrow_preset(), false).unwrap();
        // The first opening spreads the narrow layout. A pile is made after it.
        let known = read_patch(dir, "Show", false).unwrap();
        let mut piled = known.clone();
        let at = piled.node("fx").map(|n| (n.x + 20., n.y + 30.)).unwrap();
        let eq = piled.nodes.iter_mut().find(|n| n.name == "EQ").unwrap();
        (eq.x, eq.y) = at;
        let mut apart = piled.clone();
        apart.spread();
        assert_ne!(
            places(&apart),
            places(&piled),
            "nothing lies on anything here"
        );

        // Save, save as, and replacing after a question.
        assert_eq!(
            store(dir, "Show", &piled, &known, Overwrite::OwnVersion),
            Ok(None)
        );
        assert_eq!(
            store(dir, "Other", &piled, &known, Overwrite::Never),
            Ok(None)
        );
        assert_eq!(
            store(dir, "Other", &piled, &known, Overwrite::Agreed),
            Ok(None)
        );
        for name in ["Show", "Other"] {
            let opened = read_patch(dir, name, false).unwrap();
            assert_eq!(places(&opened), places(&piled), "{name}");
            // Opened and saved again, by somebody who moved nothing, twice.
            let mut known = opened;
            for state in ["ONE", "TWO"] {
                let next = with_state(&known, state);
                assert_eq!(
                    store(dir, name, &next, &known, Overwrite::OwnVersion),
                    Ok(None)
                );
                known = read_patch(dir, name, false).unwrap();
                assert_eq!(places(&known), places(&piled), "{name} {state}");
            }
        }

        // The application before this one drops the mark. What it saved is apart
        // again when it opens here, and is still a version somebody else wrote.
        let known = read_patch(dir, "Show", false).unwrap();
        let mut theirs = known.to_json();
        theirs
            .as_object_mut()
            .unwrap()
            .remove("layout_version")
            .unwrap();
        theirs["nodes"][0]["label"] = json!("Theirs");
        storage::save(dir, "Show", &theirs, true).unwrap();
        assert_ne!(
            places(&read_patch(dir, "Show", false).unwrap()),
            places(&piled)
        );
        let stored = store(dir, "Show", &known, &known, Overwrite::OwnVersion);
        assert_eq!(stored, Ok(Some(Conflict::Changed)));
    }

    #[test]
    fn a_layout_that_was_spread_is_no_edit_and_no_other_version() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let file = || std::fs::read(dir.join("Show.json")).unwrap();
        let narrow = narrow_preset();
        storage::save(dir, "Show", &narrow, false).unwrap();
        let before = file();
        let known = read_patch(dir, "Show", false).unwrap();
        let places = |graph: &Graph| -> Vec<_> { graph.nodes.iter().map(|n| n.x).collect() };
        let written = decode(&narrow).unwrap();
        assert_ne!(places(&known), places(&written));
        assert_eq!(known.connections, written.connections);
        // Opening it writes nothing, and leaves nothing to save.
        assert_eq!(file(), before);
        let mut s = State::default();
        s.replace_with(known.clone(), Some("Show".into()), Edits::Discard);
        assert_eq!(s.files.current.as_deref(), Some("Show"));
        assert!(!s.editor.dirty && s.editor.graph.same_document(&known));

        // The first save is over the narrow layout, the next over the wide one.
        let mut known = known;
        for state in ["ONE", "TWO"] {
            let next = with_state(&known, state);
            let stored = store(dir, "Show", &next, &known, Overwrite::OwnVersion);
            assert_eq!(stored, Ok(None), "{state}");
            assert_eq!(
                places(&read_patch(dir, "Show", false).unwrap()),
                places(&known)
            );
            known = next;
        }
        // Cards that the user has put on each other are the same version too.
        let mut piled = known.clone();
        piled.node_mut("fx").unwrap().x = 100.;
        let stored = store(dir, "Show", &piled, &known, Overwrite::OwnVersion);
        assert_eq!(stored, Ok(None));
        let next = with_state(&piled, "THREE");
        let stored = store(dir, "Show", &next, &piled, Overwrite::OwnVersion);
        assert_eq!(stored, Ok(None));
        // One that somebody else has moved a card in is not.
        let mut theirs = next.clone();
        theirs.node_mut("out").unwrap().x += 500.;
        storage::save(dir, "Show", &theirs.to_json(), true).unwrap();
        let stored = store(dir, "Show", &next, &next, Overwrite::OwnVersion);
        assert_eq!(stored, Ok(Some(Conflict::Changed)));
    }

    #[test]
    fn another_version_is_replaced_only_after_consent() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let known = decode(&old_preset()).unwrap();
        let mine = with_state(&known, "MINE");
        // They differ in nothing but the settings inside the plug-in.
        let theirs = with_state(&known, "THEIRS");
        storage::save(dir, "Show", &theirs.to_json(), false).unwrap();
        let file = || std::fs::read(dir.join("Show.json")).unwrap();
        let before = file();

        let save = |overwrite| store(dir, "Show", &mine, &known, overwrite);
        assert_eq!(save(Overwrite::OwnVersion), Ok(Some(Conflict::Changed)));
        assert!(save(Overwrite::Never).is_err());
        assert_eq!(file(), before);
        assert_eq!(save(Overwrite::Agreed), Ok(None));
        let saved = read_patch(dir, "Show", false).unwrap();
        assert_eq!(saved.node("fx").unwrap().metadata("state").unwrap(), "MINE");
    }

    /// A saved patch whose file turns out to have changed during a save.
    fn held(with_capture: bool, intent: Option<AfterSave>) -> State {
        let mut s = State::default();
        crate::pages::fixture::open_with(&mut s, 3, json!({ "state": "QUJD" }));
        s.dismiss();
        s.files.current = Some("Show".into());
        s.files.pending = true;
        s.files.after_save = intent;
        assert!(!s.editor.dirty);
        let write = Write {
            name: "Show".into(),
            overwrite: Overwrite::OwnVersion,
            with_capture,
            switch_held: false,
            revision: s.editor.revision,
            plugin_revision: s.editor.plugin_revision,
        };
        s.hold_save(write, Conflict::Changed);
        assert_eq!(s.dialog, Dialog::Overwrite);
        assert_eq!(s.files.target, "Show");
        assert!(!s.files.pending && !s.error);
        s
    }

    #[test]
    fn the_answer_decides_what_follows_the_save() {
        // Replace still has the intention to continue with.
        let mut s = held(true, Some(AfterSave::Quit));
        let intent = s.take_save_intent();
        assert!(matches!(intent, (Some(AfterSave::Quit), false)));
        let next = || Some(AfterSave::Switch(Some("Next".into())));
        let mut s = held(true, next());
        let intent = s.take_save_intent();
        assert!(matches!(intent, (Some(AfterSave::Switch(Some(name))), false) if name == "Next"));

        // Cancel drops it. The patch is unsaved now, so leaving it asks first.
        for intent in [None, Some(AfterSave::Quit), next()] {
            let mut s = held(true, intent);
            s.cancel_dialog();
            assert_eq!(s.dialog, Dialog::None);
            assert!(s.files.after_save.is_none() && s.files.held_save.is_none());
            assert_eq!(s.files.current.as_deref(), Some("Show"));
            assert!(s.editor.dirty);
            s.request_document(None);
            assert_eq!(s.dialog, Dialog::Discard);
        }
    }

    #[test]
    fn agreeing_to_replace_keeps_the_choice_made_about_live_settings() {
        for with_capture in [true, false] {
            let mut s = held(with_capture, Some(AfterSave::Quit));
            // An unconfirmed stop, after which the plug-ins cannot be read.
            s.session.hosted = true;
            s.session.changed = true;
            s.session.status = Status::Stopping;
            assert!(s.session.stop_unconfirmed());
            s.replace_preset();
            if with_capture {
                assert_eq!(s.dialog, Dialog::PartialSave);
                let retry = Some(("Show".into(), Overwrite::Agreed));
                assert_eq!(s.files.retry, retry);
            } else {
                // There is no storage here, and nothing more was asked.
                assert_eq!(s.dialog, Dialog::Overwrite);
                assert!(s.message.contains("storage is unavailable"));
            }
            assert!(s.files.after_save.is_none());
        }
    }
}
