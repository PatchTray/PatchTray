//! The boot screen of the very first start assembles itself, as the old setup
//! did. The engine opens behind it all the while: this waits for nothing and
//! holds nothing up, and any key or press ends it.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{cell::Cell, path::Path, time::SystemTime};

/// How long it takes, in seconds.
pub(crate) const LENGTH: f32 = 2.1;
/// How long one of its pictures stays.
const STEP: Duration = Duration::from_millis(16);

/// Whether this start found no settings. Known before the first frame, from the
/// look at them that chooses the renderer.
static NOTHING_SAVED: AtomicBool = AtomicBool::new(false);
/// Looks for the saved settings. If the place cannot be read, it is no first start.
pub(super) fn look_for(settings: &Path) {
    let nothing = matches!(settings.try_exists(), Ok(false));
    NOTHING_SAVED.store(nothing, Ordering::Release);
}

#[derive(Default)]
pub struct FirstRun {
    /// This start is the first. It stays so until PatchTray closes.
    pub(crate) here: bool,
    /// The window that is drawn can end it, too.
    play: Cell<Play>,
}

#[derive(Default, Clone, Copy)]
enum Play {
    #[default]
    Over,
    /// Until it is on screen.
    Waiting,
    Since(SystemTime),
}

impl FirstRun {
    /// How far it is, in seconds, or nothing when it is over. It never plays
    /// where nothing else in the window would move, and it is over with that: it
    /// would come up over a live window if things may move later on.
    pub(crate) fn at(&self, now: SystemTime, still: bool) -> Option<f32> {
        if still {
            self.play.set(Play::Over);
        }
        let at = match self.play.get() {
            Play::Over => return None,
            Play::Waiting => 0.,
            // The clock of the computer can be set back meanwhile.
            Play::Since(start) => now.duration_since(start).ok()?.as_secs_f32(),
        };
        (at < LENGTH).then_some(at)
    }
}

impl State {
    pub(super) fn look_for_first_run(&mut self) {
        if NOTHING_SAVED.load(Ordering::Acquire) {
            self.begin_first_run();
        }
    }
    pub(crate) fn begin_first_run(&mut self) {
        self.first_run = FirstRun {
            here: true,
            play: Cell::new(Play::Waiting),
        };
    }
    /// It is on screen, so its time begins.
    pub(crate) fn first_run_shown(&mut self, tx: &mut Tx) {
        if let Play::Waiting = self.first_run.play.get() {
            self.first_run.play.set(Play::Since(tx.wall_time()));
        }
    }
    pub(crate) fn end_first_run(&mut self) {
        self.first_run.play.set(Play::Over);
    }

    /// The same for the window that is being drawn, which has to be drawn again
    /// for the next picture.
    pub(crate) fn first_run_at(&self, cx: &rune::Cx<State>) -> Option<f32> {
        let still = cx.is_reduced_motion() || self.settings.preferences.native.still_cables;
        let now = cx.wall_time();
        let at = self.first_run.at(now, still)?;
        cx.wake_at_wall_time(now + STEP);
        Some(at)
    }

    /// Whether it has just come to its end.
    pub(super) fn poll_first_run(&mut self, tx: &mut Tx) -> bool {
        if !matches!(self.first_run.play.get(), Play::Since(_)) {
            return false;
        }
        let Some(at) = self.first_run.at(tx.wall_time(), false) else {
            self.end_first_run();
            return true;
        };
        tx.wake_after_key(wake::FIRST_RUN, Duration::from_secs_f32(LENGTH - at));
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_start_without_settings_is_the_first() {
        let first = || {
            let mut s = State::default();
            s.look_for_first_run();
            s.first_run.here && s.first_run.at(SystemTime::now(), false) == Some(0.)
        };
        assert!(!first(), "nobody looked");
        let place = tempfile::tempdir().unwrap();
        let settings = place.path().join("settings.json");
        look_for(&settings);
        assert!(first());
        std::fs::write(&settings, "{}").unwrap();
        look_for(&settings);
        assert!(!first(), "there are settings");
    }
}
