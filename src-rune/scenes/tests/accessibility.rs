//! Where keyboard focus starts, and that it stays on a control that waits, is
//! at its limit or goes away. Nothing here has an audio engine.
use super::*;
use crate::{
    app::{AfterSave, HeldSave},
    audio_config::DeviceBackend,
    plugin_probe::PluginQuarantineRecord,
    storage::Conflict,
};

/// Opens a scene and lets focus settle.
fn opened(scene: fn(&mut State)) -> Runtime<State> {
    let mut rt = driver(scene, 1280., 800.);
    rt.frame(0.016);
    rt
}
fn change(rt: &mut Runtime<State>, f: impl FnOnce(&mut State)) {
    rt.update(|s, _| f(s));
    rt.frame(0.016);
    rt.frame(0.016);
}
#[track_caller]
fn assert_focus(rt: &Runtime<State>, key: &str) {
    assert_eq!(focused(rt).as_deref(), Some(key));
}

#[test]
fn dialogs_start_on_a_useful_control() {
    type FirstControl = (fn(&mut State), &'static str);
    let first: [FirstControl; 12] = [
        (setup, "mode-0"),
        (save, "field-name"),
        (help, "dialog-scroll"),
        (about, "dialog-scroll"),
        (notices, "field-credits"),
        (account, "license-key"),
        (shortcuts, "field-shortcuts"),
        (updates, "update-download"),
        (headphones, "phones-0"),
        (monitoring, "phones-level"),
        (
            |s| {
                editor(s);
                s.open(Dialog::Rename);
            },
            "field-name",
        ),
        (
            |s| {
                effect(s);
                s.learn_control();
            },
            "midi-target-0",
        ),
    ];
    for (scene, key) in first {
        assert_focus(&opened(scene), key);
    }
    let rt = opened(preferences);
    let scale = rt.state.settings.preferences.ui_scale;
    assert_focus(&rt, &format!("scale-{scale}"));
    let rt = opened(pages);
    assert_focus(&rt, &format!("page-slot-{}", rt.state.pages.slot));
    let key = focused(&opened(channels)).unwrap();
    assert!(key.starts_with("channel-"), "{key}");
}

#[test]
fn no_dialog_starts_on_its_close_button() {
    for &(name, scene) in SCENES {
        for (w, h) in [(1280., 800.), (860., 560.)] {
            let mut rt = driver(scene, w, h);
            rt.frame(0.016);
            if rt.state.dialog == Dialog::None {
                continue;
            }
            let key = focused(&rt);
            assert!(
                key.as_deref()
                    .is_some_and(|key| !matches!(key, "dismiss" | "rescan")),
                "{name}/{w} starts on {key:?}"
            );
        }
    }
}

#[test]
fn a_question_starts_on_cancel_and_enter_changes_nothing() {
    for dialog in [
        Dialog::Start,
        Dialog::Delete,
        Dialog::Overwrite,
        Dialog::PartialSave,
        Dialog::OpenOffline,
        Dialog::Discard,
        Dialog::Quit,
    ] {
        let mut rt = opened(editor);
        let graph = rt.state.editor.graph.clone();
        change(&mut rt, |s| s.open(dialog));
        assert_eq!(focused(&rt).as_deref(), Some("cancel"), "{dialog:?}");
        let pane = format!("dialog-{dialog:?}");
        let role = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_ref() == Some(&pane))
            .map(|e| e.role);
        assert_eq!(role, Some("alertdialog"), "{dialog:?}");
        let issues = rt.a11y_audit();
        assert!(issues.is_empty(), "{dialog:?} {:?}", issues.first());
        stroke(&mut rt, Key::Enter, false);
        assert_eq!(rt.state.dialog, Dialog::None, "{dialog:?}");
        assert!(rt.state.running(), "{dialog:?}");
        assert_eq!(rt.state.editor.graph, graph, "{dialog:?}");
    }
}

#[test]
fn a_changed_file_is_explained_and_cancel_drops_what_would_follow() {
    let denied = "could not read preset Broadcast: Access is denied. (os error 5)";
    for (conflict, reason) in [
        (Conflict::Changed, "no longer the version you opened"),
        (Conflict::Unreadable(denied.into()), denied),
    ] {
        let mut rt = opened(editor);
        change(&mut rt, |s| {
            s.open(Dialog::Overwrite);
            s.files.target = "Broadcast".into();
            s.files.after_save = Some(AfterSave::Quit);
            s.files.held_save = Some(HeldSave {
                conflict,
                with_capture: true,
                switch_held: false,
            });
        });
        assert_focus(&rt, "cancel");
        let issues = rt.a11y_audit();
        assert!(issues.is_empty(), "{reason}: {:?}", issues.first());
        let texts = rt.elements().into_iter().filter_map(|e| e.text);
        assert_eq!(texts.filter(|t| t.contains(reason)).count(), 1, "{reason}");
        stroke(&mut rt, Key::Enter, false);
        assert_eq!(rt.state.dialog, Dialog::None);
        assert!(rt.state.files.after_save.is_none());
        assert!(rt.state.files.held_save.is_none());
    }
}

/// Keys someone may still be pressing when the loading dialog appears.
fn stray_keys(rt: &mut Runtime<State>) {
    for key in [Key::Enter, Key::Text(" ".into()), Key::Escape] {
        stroke(rt, key, false);
    }
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods {
            shift: true,
            ..Mods::default()
        },
    });
    rt.frame(0.016);
}

#[test]
fn only_the_button_stops_audio_while_a_patch_opens() {
    let mut rt = opened(editor);
    focus(&mut rt, "run");
    change(&mut rt, |s| {
        s.session.replacing = true;
        // State::stop drops this first, so it shows a stop without an engine.
        s.files.after_save = Some(AfterSave::Quit);
    });
    let stopped = |rt: &Runtime<State>| rt.state.files.after_save.is_none();
    assert_focus(&rt, "loading-message");
    let issues = rt.a11y_audit();
    assert!(issues.is_empty(), "{:?}", issues.first());
    stray_keys(&mut rt);
    assert!(!stopped(&rt));
    // A press outside takes focus away. Keys must still do nothing.
    rt.pointer_down(6., 400.);
    rt.pointer_up(6., 400.);
    rt.frame(0.016);
    stray_keys(&mut rt);
    assert!(!stopped(&rt) && rt.state.session.replacing);
    press(&mut rt, "cancel-load");
    assert!(stopped(&rt));
}

#[test]
fn a_control_keeps_focus_at_its_limit() {
    let mut rt = opened(editor);
    change(&mut rt, |s| s.session.output_gain = 11.);
    focus(&mut rt, "volume-up");
    for _ in 0..2 {
        stroke(&mut rt, Key::Enter, false);
        assert_eq!(rt.state.session.output_gain, 12.);
        assert_focus(&rt, "volume-up");
    }
    change(&mut rt, |s| s.session.output_gain = -60.);
    focus(&mut rt, "volume-down");
    stroke(&mut rt, Key::Enter, false);
    assert_eq!(rt.state.session.output_gain, -60.);
    assert_focus(&rt, "volume-down");
}

#[test]
fn a_control_keeps_focus_and_its_value_while_it_waits() {
    let mut rt = opened(effect);
    let id = effect_id(&rt);
    let value = |rt: &Runtime<State>| rt.state.params.param(&id, 0).unwrap().value;
    let before = value(&rt);
    focus(&mut rt, "value-0");
    change(&mut rt, |s| s.session.changed = true);
    assert_focus(&rt, "value-0");
    stroke(&mut rt, Key::Right, false);
    assert_eq!(value(&rt), before);
    assert_focus(&rt, "value-0");
    change(&mut rt, |s| s.session.changed = false);
    stroke(&mut rt, Key::Right, false);
    assert!(value(&rt) > before);

    let mut rt = opened(editor);
    change(&mut rt, |s| {
        s.files.target = "Broadcast".into();
        s.open(Dialog::Delete);
    });
    focus(&mut rt, "delete-preset");
    change(&mut rt, |s| s.files.pending = true);
    assert_focus(&rt, "delete-preset");
    stroke(&mut rt, Key::Enter, false);
    assert_eq!(rt.state.dialog, Dialog::Delete);
    assert_focus(&rt, "delete-preset");
}

#[test]
fn a_second_press_never_reaches_the_row_that_moved_up() {
    let mut rt = opened(|s| {
        preferences(s);
        s.settings.plugin_directories = vec!["C:/Fx".into(), "D:/Fx".into()];
    });
    focus(&mut rt, "forget-0");
    stroke(&mut rt, Key::Enter, false);
    assert_eq!(rt.state.settings.plugin_directories, ["D:/Fx"]);
    assert_focus(&rt, "folder");

    let mut rt = opened(|s| {
        editor(s);
        s.files.quarantine = ["Amp", "Delay"]
            .map(|name| PluginQuarantineRecord {
                path: format!("C:/Fx/{name}.vst3"),
                fingerprint: String::new(),
                probe_status: "crashed".into(),
                stage: "load".into(),
                reason: "It closed while loading.".into(),
                updated_at_ms: 0,
                manual: false,
            })
            .into();
        s.open(Dialog::Quarantine);
    });
    assert_focus(&rt, "dialog-scroll");
    let issues = rt.a11y_audit();
    assert!(issues.is_empty(), "{:?}", issues.first());
    focus(&mut rt, "unblock-0");
    stroke(&mut rt, Key::Enter, false);
    assert_focus(&rt, "dialog-scroll");
}

#[test]
fn checking_a_driver_moves_on_to_its_settings() {
    let mut rt = opened(|s| {
        setup(s);
        let mut driver = pair("Studio USB", "Studio USB");
        driver.backend = DeviceBackend::Asio;
        let id = driver.catalog_id.clone();
        s.picker.catalog.descriptors.push(driver);
        s.picker.set_mode(DeviceBackend::Asio);
        s.picker.choose(&id);
    });
    assert_focus(&rt, "mode-1");
    focus(&mut rt, "check-driver");
    change(&mut rt, |s| s.picker.probing = true);
    assert_focus(&rt, "check-driver");
    change(&mut rt, |s| s.picker.probing = false);
    stroke(&mut rt, Key::Enter, false);
    rt.frame(0.016);
    assert!(rt.state.picker.caps.is_some());
    assert_focus(&rt, "format");
}
