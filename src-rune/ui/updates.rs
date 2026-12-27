//! Updates panel, one step at a time. Its dialog supplies width and scrolling.
use super::account::{answers, beside, fact_list, item, report, title};
use super::dialogs::large;
use super::*;
use crate::updates::{Step, CHECK, CURRENT, DOWNLOAD, SAVE};
use rune::TxHandler;

const AUTOMATIC: &str = "update-automatic";

pub(super) fn panel(s: &State) -> El {
    let u = &s.updates;
    // A check that failed leaves nothing else to say about the version.
    let unchecked = u.problem.is_some() && matches!(u.step, Step::Idle);
    let (name, ink) = if unchecked {
        ("check failed", DANGER)
    } else {
        standing(&u.step)
    };
    col()
        .key("updates-panel")
        .w_full()
        .gap(16.)
        .child(intro(
            "Application updates",
            "Check for new PatchTray releases and install them when you are ready.",
        ))
        .child(
            card()
                // The state goes below the headline where both have no room.
                .child(beside(title(u.headline()), lamp(name, ink)))
                .child(rule())
                .child(versions(&u.step))
                .children(progress(&u.step)),
        )
        .child(detail(s))
        // Next to the action that tries again, which is also where focus goes.
        .children(u.problem.as_deref().map(|problem| {
            if unchecked {
                // The head has the word for it.
                let words = label(problem).w_full().wrap().selectable(true);
                framed(DANGER).key("update-problem").child(words)
            } else {
                report("update-problem", "failed", DANGER, problem)
            }
        }))
        .child(actions(&u.step))
        .child(rule())
        .child(automatic(s.settings.preferences.native.check_for_updates))
}

/// The step in a word or two. The headline beside it says it in full.
fn standing(step: &Step) -> (&'static str, Color) {
    match step {
        Step::Idle => ("not checked", MUTED),
        Step::Checking => ("checking", ORANGE),
        Step::Unpublished => ("no release", MUTED),
        Step::Current => ("up to date", GREEN),
        Step::Available(_) => ("available", ORANGE),
        Step::Downloading { .. } => ("downloading", ORANGE),
        Step::Ready(_) => ("verified", GREEN),
        Step::Saving(_) => ("saving", ORANGE),
        Step::Saved { .. } => ("saved", GREEN),
    }
}

fn versions(step: &Step) -> El {
    let newer = match step {
        Step::Available(release) | Step::Downloading { release, .. } => Some(&release.version),
        Step::Ready(package) | Step::Saving(package) => Some(&package.release.version),
        Step::Saved { version, .. } => Some(version),
        _ => None,
    };
    fact_list("Versions")
        .child(item("Installed", CURRENT.into()))
        .children(newer.map(|version| item("Available", version.to_string())))
}

/// The preference and what it means, shown before anyone turns it on.
fn automatic(on: bool) -> El {
    card()
        .child(toggle(
            AUTOMATIC,
            "Check for updates automatically",
            "Asks GitHub for the newest version after PatchTray opens and about every four hours.",
            on,
            State::toggle_update_checks,
        ))
        .child(rule())
        .child(para("GitHub sees your IP address, but no account or patch details are sent. A new version only adds a small link to the status bar."))
}

fn detail(s: &State) -> El {
    let page = || col().w_full().gap(12.);
    match &s.updates.step {
        Step::Idle|Step::Checking=>page()
            .child(para(if s.settings.preferences.native.check_for_updates {
                "You can check GitHub now or leave it to the automatic checks. PatchTray never downloads or installs anything by itself."
            }else{"PatchTray contacts GitHub for updates only when you check. It never downloads or installs anything by itself."})),
        Step::Unpublished=>page()
            .child(para("This edition of PatchTray has no public download yet. There is nothing you need to do.")),
        Step::Current=>page().child(para("You have the newest release of this edition.")),
        Step::Available(release)=>page()
            .children((!release.notes.is_empty()).then(||notes(&release.notes)))
            .child(para("PatchTray checks the publisher's signature before you can save the installer. Audio keeps running while it downloads.")),
        Step::Downloading{..}=>page()
            .child(para("You can close this dialog. The download continues.")),
        Step::Ready(_)=>page()
            .child(para("The signature is valid. Choose where to keep the installer. PatchTray will not open it.")),
        // The place has been chosen by now.
        Step::Saving(_)=>page()
            .child(para("The signature is valid. PatchTray writes the installer and will not open it.")),
        Step::Saved{path,..}=>page()
            .child(card().gap(3.).px(12.).py(10.)
                .child(fact("Installer",readout(path.display().to_string()).key("update-path").selectable(true).w_full().wrap_anywhere()).w_full()))
            .child(para(if s.running()||s.editor.dirty {
                "Save your patch first. When you can stop the audio, open this file to update. Your presets and settings stay in place."
            }else{"Open this file when you are ready to update. Your presets and settings stay in place."}))
            .child(para("The file is marked as downloaded, so Windows may check it or ask before it opens.")),
    }
}

fn notes(text: &str) -> El {
    col()
        .key("update-notes")
        .role("group")
        .label("Release notes")
        .w_full()
        .gap(8.)
        .child(lead("Release notes"))
        // What somebody else wrote, with the orange line of the old page beside it.
        .child(
            mono(text)
                .font(LABEL.lh(18.))
                .selectable(true)
                .w_full()
                .wrap()
                .pl(12.)
                .border_sides([0., 0., 0., 1.], ORANGE.alpha(0.5)),
        )
}

fn progress(step: &Step) -> Option<El> {
    let Step::Downloading {
        received, total, ..
    } = step
    else {
        return None;
    };
    let part = total
        .filter(|t| *t > 0)
        .map(|t| (*received as f64 / t as f64).min(1.));
    let words = amount(*received, *total);
    let bar = row()
        .key("update-progress")
        .role("progressbar")
        .label("Download")
        .w_full()
        .h(4.)
        .fill(LED_OFF)
        .range_value(part.unwrap_or(f64::NAN), 0., 1.)
        .a11y_value(words.clone())
        .child(
            el().h_full()
                .w_frac(part.unwrap_or(0.) as f32)
                .fill(ORANGE)
                .a11y_hidden(),
        );
    Some(
        col().w_full().gap(6.).child(bar).child(
            row()
                .w_full()
                .a11y_hidden()
                .child(mono(words))
                .child(spacer())
                .children(part.map(|part| mono(format!("{:.0}%", (part * 100.).floor())))),
        ),
    )
}

// Focus starts on the main action of a step, or on the only one. The main one
// is last, as at the foot of every dialog.
fn actions(step: &Step) -> El {
    let pane = answers();
    let again = || act(CHECK, "check again", false, false, State::check_updates);
    match step {
        Step::Idle => pane.child(act(
            CHECK,
            "check for updates",
            true,
            false,
            State::check_updates,
        )),
        Step::Checking => pane.child(act(CHECK, "checking…", true, true, State::check_updates)),
        Step::Unpublished | Step::Current | Step::Saved { .. } => pane.child(again().autofocus()),
        Step::Available(_) => pane.child(again()).child(act(
            DOWNLOAD,
            "download",
            true,
            false,
            State::download_update,
        )),
        // The row ends with the pressed button, which only grows. So cancel never
        // takes its place, and a second click can't hit it.
        Step::Downloading { .. } => pane
            .child(act(
                "update-cancel",
                "cancel",
                false,
                false,
                State::cancel_update,
            ))
            .child(act(
                DOWNLOAD,
                "downloading…",
                true,
                true,
                State::download_update,
            )),
        Step::Ready(_) => pane.child(again()).child(act(
            SAVE,
            "save installer…",
            true,
            false,
            State::save_update,
        )),
        Step::Saving(_) => pane.child(act(SAVE, "saving…", true, true, State::save_update)),
    }
}

/// These actions announce and move focus, so they take the transaction. A
/// pending one stays in the Tab order and keeps its focus.
fn act(key: &str, name: &str, main: bool, pending: bool, action: fn(&mut State, &mut Tx)) -> El {
    let base = if main {
        primary(key, name, |_| {}).autofocus()
    } else {
        button(key, name, |_| {})
    };
    large(base)
        .on_press(TxHandler::new(action))
        .pending(pending)
}

fn amount(received: u64, total: Option<u64>) -> String {
    let size = |bytes: u64| format!("{:.1}", bytes as f64 / 1_000_000.);
    match total {
        Some(total) => format!("{} of {} MB", size(received), size(total)),
        None => format!("{} MB", size(received)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updates::fixture::{package, release, SIGNATURE};
    use rune::{App, AppSpec, Env, Key, KeyEvent, Mods, Runtime};

    const STEPS: usize = 10;
    fn step(index: usize) -> Step {
        let release = release(SIGNATURE);
        match index {
            0 => Step::Idle,
            1 => Step::Checking,
            2 => Step::Unpublished,
            3 => Step::Current,
            4 => Step::Available(release),
            5 => Step::Downloading {
                release,
                received: 12_449_000,
                total: Some(38_000_000),
            },
            6 => Step::Downloading {
                release,
                received: 9_000_000,
                total: None,
            },
            7 => Step::Ready(package(b"test")),
            8 => Step::Saving(package(b"test")),
            _ => Step::Saved {
                version: release.version.clone(),
                path: format!("C:\\Example\\{}setup.exe", "a long folder name\\".repeat(8)).into(),
            },
        }
    }
    /// The real view with no window, network, settings or engine.
    fn show(index: usize, problem: bool, scale: u32, (w, h): (f32, f32)) -> Runtime<State> {
        let app = App::new(AppSpec::new(
            "PatchTray update panel tests",
            (w, h),
            State::default,
            crate::ui::view,
        ));
        let mut rt=app.init(move||{
            let mut s=State{dialog:Dialog::Updates,..State::default()};
            s.settings.preferences.ui_scale=scale;
            // The crowded variant shows the longer text of the opt-in too.
            s.settings.preferences.native.check_for_updates=problem;
            s.updates.step=step(index);
            s.updates.problem=problem.then(||"A long example of a problem that has to wrap inside the panel instead of running past its edge.".into());
            s
        }).on_key_capture(State::key_first).headless_runtime((w,h),Env::new(true,1.));
        rt.frame(0.);
        rt
    }
    fn click(rt: &mut Runtime<State>, (x, y): (f32, f32)) {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
    }
    fn focused(rt: &Runtime<State>) -> Option<String> {
        rt.elements().into_iter().find(|e| e.focused)?.key
    }

    #[test]
    fn progress_reads_as_plain_amounts() {
        assert_eq!(amount(0, None), "0.0 MB");
        assert_eq!(amount(12_449_000, Some(38_000_000)), "12.4 of 38.0 MB");
    }

    #[test]
    fn every_step_is_named_and_stays_inside_the_panel() {
        let mut issues = vec![];
        for index in 0..STEPS {
            for (problem, scale, size) in [
                (false, 100, (1280., 800.)),
                (true, 150, (860., 560.)),
                (true, 150, (533., 400.)),
            ] {
                let rt = show(index, problem, scale, size);
                issues.extend(
                    crate::ui::heard::audit(&rt)
                        .iter()
                        .map(|issue| format!("{index}/{scale}: {issue:?}")),
                );
                let all = rt.elements();
                let [left, _, width, _] = all
                    .iter()
                    .find(|e| e.key.as_deref() == Some("updates-panel"))
                    .expect("panel")
                    .rect;
                for e in all.iter().filter(|e| e.path.contains("updates-panel/")) {
                    if e.rect[0] < left - 0.6 || e.rect[0] + e.rect[2] > left + width + 0.6 {
                        issues.push(format!("{index}/{scale}: {} is too wide", e.path));
                    }
                }
            }
        }
        assert!(issues.is_empty(), "{}", issues.join("\n"));
    }

    #[test]
    fn the_headline_has_the_room_that_the_state_would_take() {
        for index in 0..STEPS {
            let rt = show(index, false, 150, (533., 400.));
            let all = rt.elements();
            let headline = all
                .iter()
                .find(|e| e.role == "heading" && e.level == Some(3));
            let headline = headline.unwrap();
            let lines = (headline.rect[3] / 17.).round();
            assert!(lines < 3., "{:?}: {:?}", headline.text, headline.rect);
        }
    }

    #[test]
    fn a_view_without_a_window_starts_nothing() {
        let mut rt = show(0, false, 100, (1280., 800.));
        let at = rt.find(CHECK).unwrap();
        click(&mut rt, at);
        assert!(
            matches!(rt.state.updates.step, Step::Idle)
                && rt.state.updates.problem.is_some()
                && !rt.state.error
        );
        assert_eq!(focused(&rt).as_deref(), Some(CHECK));
    }

    #[test]
    fn automatic_checks_are_off_until_chosen_and_the_choice_is_saved() {
        let mut rt = show(3, false, 100, (1280., 800.));
        assert!(!rt.state.settings.preferences.native.check_for_updates);
        for (version, on) in [(1, true), (2, false)] {
            let at = rt.find(AUTOMATIC).unwrap();
            click(&mut rt, at);
            let s = &rt.state;
            assert_eq!(s.settings.preferences.native.check_for_updates, on);
            assert_eq!(s.files.save_version, version);
            assert!(matches!(s.updates.step, Step::Current) && s.updates.problem.is_none());
            assert!(s.dialog == Dialog::Updates && !s.updates.has_offer());
        }
    }

    #[test]
    fn a_double_click_cannot_cancel_and_closing_keeps_the_download() {
        let mut rt = show(4, false, 100, (1280., 800.));
        let at = rt.find(DOWNLOAD).unwrap();
        rt.update(|s, _| s.updates.step = step(5));
        rt.frame(0.016);
        let pending = rt.find(DOWNLOAD).unwrap();
        click(&mut rt, at);
        click(&mut rt, pending);
        assert!(matches!(rt.state.updates.step, Step::Downloading { .. }));

        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.032);
        assert!(
            rt.state.dialog == Dialog::None
                && matches!(rt.state.updates.step, Step::Downloading { .. })
        );

        rt.update(|s, _| s.open(Dialog::Updates));
        rt.frame(0.048);
        let cancel = rt.find("update-cancel").unwrap();
        click(&mut rt, cancel);
        rt.frame(0.064);
        assert!(matches!(rt.state.updates.step, Step::Available(_)));
        assert_eq!(focused(&rt).as_deref(), Some(DOWNLOAD));
    }
}
