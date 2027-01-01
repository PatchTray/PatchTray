//! Windows can end the session while a patch has unsaved changes: somebody shuts the PC
//! down, or it restarts for an update at night. Nobody can be asked then. So the patch goes
//! into a file of its own, and the next launch puts it back on the board, as unsaved as it
//! was. No preset is ever written without being asked.
//!
//! The file stays until the patch has been saved, given up or replaced, so that a crash
//! after that launch does not take it either.
use super::{files::shown, unsaved::read_edits, *};
use serde_json::json;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const FILE: &str = "unsaved.json";
const UNREADABLE: &str = "unsaved.unreadable.json";
/// How long the plug-ins have to return their settings. What was known before is on disk by
/// then. After five seconds Windows says that a program holds up the shutdown.
const PATIENCE: Duration = Duration::from_millis(1500);

/// The file, and what it has to do with the patch on the board.
pub(crate) struct CopyFile {
    path: PathBuf,
    /// It has this patch. Any other is not ours to remove.
    ours: bool,
    /// The message that this patch is back has to be part of the next one about the start
    /// of audio, which takes its place.
    untold: bool,
}
impl CopyFile {
    pub(super) fn new(folder: &Path) -> Self {
        Self {
            path: folder.join(FILE),
            ours: false,
            untold: false,
        }
    }
}

/// A patch as it was when Windows ended the session.
#[derive(Debug, PartialEq)]
pub(super) struct Kept {
    /// The preset that was open, if the patch had been saved before.
    preset: Option<String>,
    /// What that preset held.
    saved: Graph,
    patch: Graph,
    /// Audio was on with exactly this patch.
    pub(super) live: bool,
}
impl Kept {
    fn to_json(&self) -> Value {
        json!({
            "preset": self.preset,
            "live": self.live,
            "saved": self.saved.to_json(),
            "patch": self.patch.to_json(),
        })
    }
    fn from_json(document: &Value) -> Result<Self, String> {
        Ok(Self {
            preset: document["preset"].as_str().map(str::to_owned),
            live: document["live"].as_bool().unwrap_or_default(),
            saved: shown(&document["saved"])?,
            patch: shown(&document["patch"])?,
        })
    }
    /// What the last session has left in `folder`, if anything. A file that cannot be read
    /// is moved aside, so that this is reported only once.
    pub(super) fn read(folder: &Path) -> Result<Option<Self>, String> {
        let path = folder.join(FILE);
        let bytes = match fs::read(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            read => read.map_err(|e| e.to_string()),
        };
        let kept = bytes
            .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
            .and_then(|document| Self::from_json(&document));
        kept.map(Some).map_err(|reason| {
            eprintln!("session end: could not read {}: {reason}", path.display());
            let aside = folder.join(UNREADABLE);
            let place = fs::rename(&path, &aside).map_or(path, |()| aside);
            format!("Windows closed PatchTray before your patch was saved, and the copy of it cannot be read. The file is {}.", place.display())
        })
    }
}

/// Whether the file of a preset still holds the version that a copy knows.
fn unchanged(file: &Graph, saved: &Graph) -> bool {
    let plain = |graph: &Graph| {
        let mut graph = graph.clone();
        graph.set_metadata("$schema", None);
        graph
    };
    let (file, saved) = (plain(file), plain(saved));
    // Reading a number back can change its last digit, and the copy may have been read once
    // more than the file.
    let again = serde_json::to_vec(&file.to_json())
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .and_then(|document| shown(&document).ok());
    file == saved || again == Some(saved)
}

impl State {
    /// PatchTray closes. If the user does that, they have been asked about unsaved changes.
    pub(super) fn quitting(&mut self, session_ends: bool) {
        if session_ends {
            self.keep_unsaved();
        } else {
            self.drop_copy();
        }
    }

    fn keep_unsaved(&mut self) {
        // Without it, nothing of the profile is on the board yet.
        if self.files.copy.is_none() {
            return;
        }
        // What has been reported by now counts as well.
        self.drain_engine_events();
        if self.editor.dirty {
            self.write_copy();
        }
        if self.read_last_settings() {
            self.write_copy();
        }
        if !self.editor.dirty {
            self.drop_copy();
        }
    }

    /// Takes over what the plug-ins have and the board has not. Some never report an edit,
    /// so this also tells whether a patch that looks saved is. Returns whether it found any.
    fn read_last_settings(&mut self) -> bool {
        // During a switch they can be those of another patch.
        let ready = self.session.hosted && !self.busy();
        let host = self.host.as_ref().filter(|_| ready);
        let Some(state) = host.map(|host| host.state.clone()) else {
            return false;
        };
        // A value that was not sent is missing from what they return.
        if self.flush_commands().is_err() {
            return false;
        }
        let board = &self.editor.graph;
        let read = read_edits(board, board.clone(), &self.loaded_plugins(), |graph| {
            engine::capture_within(&state, graph, PATIENCE)
        });
        let Ok(Some(live)) = read else {
            return false;
        };
        self.editor.graph.inherit_plugin_states(&live);
        self.editor.touch_plugin();
        true
    }

    fn write_copy(&mut self) {
        // A lost device takes its route along, and brings it back.
        let on = self.running() || self.session.status == Status::Lost;
        let mut kept = Kept {
            preset: self.files.current.clone(),
            saved: self.editor.saved().clone(),
            patch: self.editor.graph.clone(),
            live: on && !self.session.pending && !self.edits_unapplied(),
        };
        library::voice::for_save(&mut kept.patch);
        let Some(copy) = &mut self.files.copy else {
            return;
        };
        let written = serde_json::to_vec(&kept.to_json())
            .map_err(io::Error::from)
            .and_then(|bytes| engine::replace(&copy.path, &bytes));
        match written {
            Ok(()) => copy.ours = true,
            // Nobody is left to tell.
            Err(e) => eprintln!("session end: could not keep the unsaved patch: {e}"),
        }
    }

    /// The patch in the copy has been saved, given up or replaced.
    pub(super) fn drop_copy(&mut self) {
        let Some(copy) = self.files.copy.as_mut().filter(|copy| copy.ours) else {
            return;
        };
        copy.untold = false;
        // If that fails, the next occasion tries it again.
        copy.ours = fs::remove_file(&copy.path).is_err_and(|e| e.kind() != io::ErrorKind::NotFound);
    }

    /// Puts back what the last session has left. `file` is what the active preset holds now.
    pub(super) fn put_back(&mut self, kept: Kept, file: Option<Graph>) {
        let active = kept.preset.as_ref() == Some(&self.settings.active_preset);
        // With any other version there, the next save has to ask before it replaces that.
        let file = file.filter(|file| active && unchanged(file, &kept.saved));
        self.editor
            .load_unsaved(kept.patch, file.unwrap_or(kept.saved));
        self.files.current = kept.preset;
        if let Some(copy) = &mut self.files.copy {
            copy.ours = true;
            copy.untold = true;
        }
    }

    /// Says that a patch is back, next to anything else that the launch has to say. It stays
    /// until somebody has read it, because the window may be hidden.
    pub(super) fn tell_put_back(&mut self) {
        let Some(words) = self.put_back_words() else {
            return;
        };
        if self.message.is_empty() {
            self.notice(words);
        } else {
            self.say(words.clone(), LiveRegion::Polite);
            self.message = format!("{} {words}", self.message);
        }
        self.notice_expiry = None;
    }
    /// The same for a message that is about to take the place of the first.
    pub(super) fn take_put_back_words(&mut self) -> Option<String> {
        let words = self.put_back_words();
        if let Some(copy) = &mut self.files.copy {
            copy.untold = false;
        }
        words
    }
    fn put_back_words(&self) -> Option<String> {
        self.files.copy.as_ref().filter(|copy| copy.untold)?;
        Some(match &self.files.current {
            Some(name) => format!("Windows closed PatchTray before “{name}” was saved. Your changes are back, but still not saved."),
            None => "Windows closed PatchTray before your patch was saved. It is back, but still not saved.".into(),
        })
    }
}

#[cfg(test)]
impl State {
    /// The profile is open, and this is its folder for the copy.
    pub(crate) fn keep_copies_in(&mut self, folder: &Path) {
        self.files.copy = Some(CopyFile::new(folder));
    }
    /// Windows ends the session.
    pub(crate) fn session_ends(&mut self) {
        self.quitting(true);
    }
    /// The next launch, as far as the patch is concerned. `file` is what the preset `active`
    /// holds by then. Returns whether the patch was live as well.
    pub(crate) fn after_session_end(
        folder: &Path,
        active: &str,
        file: Option<Graph>,
    ) -> Option<(Self, bool)> {
        let mut s = Self::default();
        s.settings.active_preset = active.into();
        s.keep_copies_in(folder);
        let kept = Kept::read(folder).unwrap()?;
        let live = kept.live;
        s.put_back(kept, file);
        s.tell_put_back();
        Some((s, live))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::audio::live_apply_tests::live;

    /// “Show” with a change that is not saved.
    fn edited(folder: &Path) -> State {
        let mut s = State::default();
        crate::pages::fixture::open_with(&mut s, 3, json!({ "state": "QUJD" }));
        s.dismiss();
        s.files.current = Some("Show".into());
        s.keep_copies_in(folder);
        rename(&mut s, "Stage");
        s
    }
    fn rename(s: &mut State, name: &str) {
        let mut next = s.editor.graph.clone();
        next.nodes[0].name = name.into();
        s.editor.commit(next, false);
        assert!(s.editor.dirty);
    }
    fn relaunched(folder: &Path, file: Option<Graph>) -> State {
        State::after_session_end(folder, "Show", file).unwrap().0
    }

    #[test]
    fn unsaved_work_is_back_after_windows_has_ended_the_session() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = edited(tmp.path());
        let saved = s.editor.saved().clone();
        s.session_ends();

        let mut next = relaunched(tmp.path(), Some(saved.clone()));
        assert!(next.editor.graph.same_document(&s.editor.graph));
        assert!(next.editor.saved().same_document(&saved));
        assert!(next.editor.dirty && !next.editor.can_undo());
        assert_eq!(next.files.current.as_deref(), Some("Show"));
        // It stays on screen, because the window may be hidden.
        assert!(next.message.contains("“Show”") && next.message.contains("not saved"));
        assert!(!next.error && next.notice_expiry.is_none());
        // Even undoing all that comes after it does not make it look saved.
        rename(&mut next, "Booth");
        next.editor.history(false);
        assert!(next.editor.dirty);

        // A crash of that launch does not take it.
        let again = relaunched(tmp.path(), Some(saved));
        assert!(again.editor.graph.same_document(&s.editor.graph));
    }

    #[test]
    fn a_patch_that_was_never_saved_is_back_without_a_preset() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = edited(tmp.path());
        s.files.current = None;
        s.session_ends();
        // The preset that was open before it has nothing to do with it.
        let other = Graph::starter(1, 1);
        let next = relaunched(tmp.path(), Some(other.clone()));
        assert!(next.editor.graph.same_document(&s.editor.graph));
        assert!(next.files.current.is_none() && next.editor.dirty);
        assert!(!next.editor.saved().same_document(&other));
        assert!(next.message.contains("your patch"), "{}", next.message);
    }

    #[test]
    fn a_preset_that_was_changed_elsewhere_does_not_pass_for_the_one_that_was_open() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = edited(tmp.path());
        let saved = s.editor.saved().clone();
        s.session_ends();
        let mut synced = saved.clone();
        synced.nodes[0].name = "From the other PC".into();
        // A save compares its file with this version, and asks if it holds another.
        for file in [Some(synced), None] {
            let next = relaunched(tmp.path(), file);
            assert!(next.editor.saved().same_document(&saved));
        }
    }

    #[test]
    fn an_unchanged_file_is_recognized_whatever_reading_it_does_to_a_number() {
        let read = |graph: &Graph| {
            let bytes = serde_json::to_vec(&graph.to_json()).unwrap();
            shown(&serde_json::from_slice(&bytes).unwrap()).unwrap()
        };
        let mut written = Graph::starter(1, 2);
        let numbers: Vec<f64> = (1..400).map(|n| f64::from(n) / 7. + 1e-9).collect();
        written.set_metadata("numbers", Some(json!(numbers)));
        let file = read(&written);
        // The version is either the one that was read then, or the one that was written.
        for saved in [&file, &written] {
            assert!(unchanged(&file, &read(saved)));
        }
        let mut with_schema = file.clone();
        with_schema.set_metadata("$schema", Some(json!("https://example.com")));
        assert!(unchanged(&with_schema, &read(&file)));
        let mut other = file.clone();
        other.nodes[0].name = "Other".into();
        assert!(!unchanged(&other, &read(&file)));
    }

    #[test]
    fn the_copy_goes_with_the_work_that_it_keeps() {
        let ends: [fn(&mut State); 4] = [
            // The user has been asked, and does not want it.
            |s| s.quitting(false),
            |s| s.written("Show"),
            |s| s.install_document(Graph::starter(1, 2), Some("Other".into())),
            // The end of another session, with nothing left to save.
            |s| {
                s.editor.load(Graph::starter(1, 2));
                s.session_ends();
            },
        ];
        for end in ends {
            let tmp = tempfile::tempdir().unwrap();
            // Somebody may have cancelled the shutdown, or it is the launch after it.
            for relaunch in [false, true] {
                let mut s = edited(tmp.path());
                s.session_ends();
                assert!(tmp.path().join(FILE).is_file());
                if relaunch {
                    s = relaunched(tmp.path(), None);
                }
                end(&mut s);
                assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
            }
        }
    }

    #[test]
    fn a_copy_that_nobody_has_seen_yet_is_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        edited(tmp.path()).session_ends();
        let before = fs::read(tmp.path().join(FILE)).unwrap();
        for session_ends in [false, true] {
            // Still opening, so that the board only has the patch that it starts with.
            let mut s = State::default();
            s.quitting(session_ends);
            // Open, but without the copy: it could not be read.
            s.keep_copies_in(tmp.path());
            s.quitting(session_ends);
            assert_eq!(fs::read(tmp.path().join(FILE)).unwrap(), before);
        }
    }

    #[test]
    fn a_saved_patch_leaves_nothing_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = edited(tmp.path());
        s.written("Show");
        assert!(!s.editor.dirty);
        s.session_ends();
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
        assert!(State::after_session_end(tmp.path(), "Show", None).is_none());
    }

    #[test]
    fn a_damaged_copy_is_reported_once_and_kept() {
        let tmp = tempfile::tempdir().unwrap();
        for damaged in ["{", "{}", r#"{"patch":{"nodes":[]}}"#] {
            fs::write(tmp.path().join(FILE), damaged).unwrap();
            let reason = Kept::read(tmp.path()).unwrap_err();
            assert!(reason.contains(UNREADABLE), "{reason}");
            assert_eq!(Kept::read(tmp.path()), Ok(None));
            let aside = fs::read_to_string(tmp.path().join(UNREADABLE)).unwrap();
            assert_eq!(aside, damaged);
        }
    }

    #[test]
    fn only_exactly_what_was_live_counts_as_live() {
        let cases: [(&str, fn(&mut State, &str), bool); 6] = [
            ("live", |_, _| {}, true),
            // The route comes back with its device.
            ("lost", |s, _| s.session.status = Status::Lost, true),
            (
                "edited since",
                |s, id| {
                    let mut next = s.editor.graph.clone();
                    next.node_mut(id).unwrap().muted = true;
                    s.editor.commit(next, true);
                },
                false,
            ),
            ("applying", |s, _| s.session.pending = true, false),
            (
                "stopped",
                |s, _| {
                    s.session.running = false;
                    s.session.status = Status::Stopped;
                },
                false,
            ),
            (
                "another patch",
                |s, _| s.session.committed = Some(Graph::starter(1, 2)),
                false,
            ),
        ];
        for (name, change, was_live) in cases {
            let tmp = tempfile::tempdir().unwrap();
            let (mut s, id) = live();
            s.keep_copies_in(tmp.path());
            s.editor.touch_plugin();
            change(&mut s, &id);
            s.session_ends();
            let (_, live) = State::after_session_end(tmp.path(), "Show", None).unwrap();
            assert_eq!(live, was_live, "{name}");
        }
    }

    #[test]
    fn the_first_word_about_the_audio_still_says_that_the_patch_is_back() {
        let tmp = tempfile::tempdir().unwrap();
        edited(tmp.path()).session_ends();
        let starts: [(fn(&mut State), &str); 2] = [
            (
                |s| s.announce_start(Some("Audio is running.".into())),
                "Audio is running.",
            ),
            (|s| s.abandon_resume("It is paused."), "It is paused."),
        ];
        for (start, words) in starts {
            let mut s = relaunched(tmp.path(), None);
            start(&mut s);
            assert!(s.message.contains(words), "{}", s.message);
            assert!(s.message.contains("“Show”"), "{}", s.message);
            assert!(s.notice_expiry.is_none());
            s.clear_notice();
            start(&mut s);
            assert_eq!(s.message, words);
        }
        // Nothing hides a problem that comes first.
        let mut s = State::default();
        s.keep_copies_in(tmp.path());
        s.fail("Some settings could not be loaded.");
        s.put_back(Kept::read(tmp.path()).unwrap().unwrap(), None);
        s.tell_put_back();
        assert!(s.error && s.message.starts_with("Some settings"));
        assert!(s.message.contains("“Show”"), "{}", s.message);
    }
}
