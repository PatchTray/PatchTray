//! Updates panel, one step at a time. Its dialog supplies width and scrolling.
use super::*;
use crate::updates::{Step, CHECK, CURRENT, DOWNLOAD, SAVE};
use rune::TxHandler;

const AUTOMATIC: &str = "update-automatic";

pub(super) fn panel(s: &State) -> El {
    let u = &s.updates;
    col()
        .key("updates-panel")
        .w_full()
        .gap(16.)
        .child(
            col()
                .w_full()
                .gap(5.)
                .child(heading(u.headline()).level(2).w_full().wrap())
                .child(mono(format!("installed  /  {CURRENT}")).w_full().wrap()),
        )
        .children(u.problem.as_deref().map(problem))
        .child(detail(s))
        .child(actions(&u.step))
        .child(rule())
        .child(automatic(s.settings.preferences.native.check_for_updates))
}

/// The preference and what it means, shown before anyone turns it on.
fn automatic(on: bool) -> El {
    let name = "Check for updates automatically";
    col()
        .w_full()
        .gap(6.)
        .child(
            row()
                .key(AUTOMATIC)
                .role("checkbox")
                .checked(on)
                .label(name)
                .focusable(true)
                .w_full()
                .min_h(37.)
                .border(1., border_color(PANEL))
                .px(8.)
                .py(5.)
                .gap(10.)
                .center_y()
                .hover_fill(RAISED)
                .on_press(State::toggle_update_checks)
                .child(
                    mono(if on { "[x]" } else { "[ ]" })
                        .color(if on { ORANGE } else { INK })
                        .a11y_hidden(),
                )
                .child(label(name).min_w(0.).grow(1.).wrap().a11y_hidden()),
        )
        .child(para("When this is on, PatchTray asks GitHub for the newest version after it opens and about every four hours. GitHub sees your IP address, but no account or patch details are sent. A new version only adds a small link to the status bar."))
}

// The handlers announce outcomes themselves, so this isn't a live region too.
fn problem(message: &str) -> El {
    row()
        .key("update-problem")
        .w_full()
        .gap(10.)
        .px(12.)
        .py(10.)
        .fill(SURFACE)
        .border(1., DANGER)
        .child(mono("!").color(DANGER).a11y_hidden())
        .child(
            label(message)
                .color(DANGER)
                .wrap()
                .grow(1.)
                .min_w(0.)
                .selectable(true),
        )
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
        Step::Downloading{received,total,..}=>page().child(progress(*received,*total))
            .child(para("You can close this dialog. The download continues.")),
        Step::Ready(_)|Step::Saving(_)=>page()
            .child(para("The signature is valid. Choose where to keep the installer. PatchTray will not open it.")),
        Step::Saved{path,..}=>page()
            .child(mono(path.display().to_string()).key("update-path").color(INK).selectable(true).w_full().wrap())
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
        .padding(12.)
        .fill(SURFACE)
        .border(1., border_color(LINE))
        .child(mono("release notes"))
        .child(label(text).w_full().wrap().selectable(true))
}

fn progress(received: u64, total: Option<u64>) -> El {
    let part = total
        .filter(|t| *t > 0)
        .map(|t| (received as f64 / t as f64).min(1.));
    let words = amount(received, total);
    col()
        .w_full()
        .gap(8.)
        .child(
            row()
                .key("update-progress")
                .role("progressbar")
                .label("Download")
                .w_full()
                .h(6.)
                .fill(RAISED)
                .range_value(part.unwrap_or(f64::NAN), 0., 1.)
                .a11y_value(words.clone())
                .child(
                    el().h_full()
                        .w_frac(part.unwrap_or(0.) as f32)
                        .fill(ORANGE)
                        .a11y_hidden(),
                ),
        )
        .child(mono(words).a11y_hidden())
}

// Focus starts on the main action of a step, or on the only one.
fn actions(step: &Step) -> El {
    let pane = row().w_full().gap(8.).flex_wrap();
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
        Step::Available(_) => pane
            .child(act(
                DOWNLOAD,
                "download",
                true,
                false,
                State::download_update,
            ))
            .child(again()),
        // Cancel never takes the pressed button's place, so a second click can't hit it.
        Step::Downloading { .. } => pane
            .child(act(
                DOWNLOAD,
                "downloading…",
                true,
                true,
                State::download_update,
            ))
            .child(act(
                "update-cancel",
                "cancel",
                false,
                false,
                State::cancel_update,
            )),
        Step::Ready(_) => pane
            .child(act(
                SAVE,
                "save installer…",
                true,
                false,
                State::save_update,
            ))
            .child(again()),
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
    let base = base.h(36.).on_press(TxHandler::new(action));
    if pending {
        base.aria_disabled(true).opacity(0.55)
    } else {
        base
    }
}

fn para(value: &str) -> El {
    label(value).color(MUTED).w_full().wrap()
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
        }).headless_runtime((w,h),Env::new(true,1.));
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
            for (problem, scale, size) in [(false, 100, (1280., 800.)), (true, 150, (860., 560.))] {
                let rt = show(index, problem, scale, size);
                issues.extend(
                    rt.a11y_audit()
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
