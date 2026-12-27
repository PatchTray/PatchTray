//! Offered in Preferences while Windows opens another copy of PatchTray at
//! sign-in. Nothing changes that until the user chooses it here.
use super::account::answers;
use super::*;
use crate::shell::startup::Login;

const MOVE: &str = "login-move";

pub(super) fn offer(s: &State) -> Option<El> {
    if s.files.login != Login::OtherCopy {
        return None;
    }
    let switch = button(MOVE, "start this copy instead", |_| {})
        .pending(s.files.changing_startup)
        .on_press(|s: &mut State, tx: &mut Tx| {
            s.move_login();
            // This button goes away when Windows has switched. The setting
            // below stays, and shows the result.
            tx.focus("startup", tx.by_keys());
        });
    Some(
        card()
            .key("login-offer")
            .border(1., border_color(EDGE))
            .child(
                label("Windows opens another copy of PatchTray when you sign in.")
                    .w_full()
                    .wrap(),
            )
            .child(para(
                "Only one copy can run at a time, and each version keeps its own settings.",
            ))
            .child(answers().child(switch)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec, Env, Runtime};

    /// The real view with no window, registry, settings or engine.
    fn show(login: Login, scale: u32, size: (f32, f32)) -> Runtime<State> {
        let app = App::new(AppSpec::new(
            "PatchTray sign-in offer tests",
            size,
            State::default,
            crate::ui::view,
        ));
        let mut rt = app
            .init(move || {
                let mut s = State::default();
                s.settings.preferences.ui_scale = scale;
                s.files.login = login;
                s.open(Dialog::Preferences);
                s
            })
            .on_key_capture(State::key_first)
            .headless_runtime(size, Env::new(true, 1.));
        rt.frame(0.);
        rt
    }
    fn has(rt: &Runtime<State>, key: &str) -> bool {
        rt.elements().iter().any(|e| e.key.as_deref() == Some(key))
    }

    #[test]
    fn only_a_login_that_opens_another_copy_is_offered() {
        for login in [Login::Nothing, Login::ThisCopy] {
            assert!(!has(&show(login, 100, (1280., 800.)), MOVE), "{login:?}");
        }
        for (scale, size) in [(100, (1280., 800.)), (150, (860., 560.))] {
            let rt = show(Login::OtherCopy, scale, size);
            let issues = crate::ui::heard::audit(&rt);
            assert!(issues.is_empty(), "{scale}: {issues:?}");
            assert!(has(&rt, MOVE) && has(&rt, "startup"));
        }
    }

    #[test]
    fn choosing_it_moves_on_to_the_setting_that_stays() {
        let mut rt = show(Login::OtherCopy, 100, (1280., 800.));
        rt.update(|_, tx| tx.scroll_into_view(MOVE));
        rt.frame(0.016);
        rt.frame(0.016);
        let (x, y) = rt.find(MOVE).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
        // Without a host there is nothing to change, so the offer stands.
        assert_eq!(rt.state.files.login, Login::OtherCopy);
        assert!(!rt.state.settings.preferences.start_with_windows);
        assert_eq!(rt.state.files.save_version, 0);
        let focused = rt.elements().into_iter().find(|e| e.focused);
        assert_eq!(focused.unwrap().key.as_deref(), Some("startup"));

        // Dismissing notices or starting audio does not use the offer up.
        rt.update(|s, _| {
            s.dismiss();
            s.clear_notice();
            s.notice("Audio started.");
        });
        rt.frame(0.032);
        assert!(!has(&rt, MOVE));
        rt.update(|s, _| s.open(Dialog::Preferences));
        rt.frame(0.048);
        assert!(has(&rt, MOVE));

        rt.update(|s, _| s.files.login = Login::ThisCopy);
        rt.frame(0.064);
        assert!(!has(&rt, MOVE) && has(&rt, "startup"));
    }
}
