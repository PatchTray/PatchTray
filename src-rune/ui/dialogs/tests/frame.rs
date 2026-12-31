//! The settings as one place, how a question is laid out, and what stays in
//! sight when a dialog has less to show.
use super::*;

pub(super) type View = ((f32, f32), u32);
/// The windows that the layout has to work in, from the usual one to the least.
pub(super) const VIEWS: [View; 7] = [
    ((1280., 768.), 100),
    ((860., 560.), 100),
    ((640., 480.), 100),
    ((533., 400.), 100),
    ((1280., 768.), 150),
    ((860., 560.), 150),
    ((533., 400.), 150),
];

/// Every view in a thread of its own, because a window takes a while to build.
pub(super) fn in_every(views: &[View], check: impl Fn(View) + Sync) {
    let check = &check;
    std::thread::scope(|threads| {
        for view in views {
            threads.spawn(move || check(*view));
        }
    });
}
pub(super) fn window((size, scale): View, setup: fn(&mut State)) -> Runtime<State> {
    let mut rt = asked(setup, size, scale);
    rt.window_focus(true);
    rt.frame(0.016);
    rt
}
pub(super) fn blocked(path: String) -> crate::plugin_probe::PluginQuarantineRecord {
    crate::plugin_probe::PluginQuarantineRecord {
        path,
        fingerprint: String::new(),
        probe_status: "crashed".into(),
        stage: String::new(),
        reason: "It stopped.".into(),
        updated_at_ms: 0,
        manual: false,
    }
}
/// Not the first start, so that the devices are one of the settings.
pub(super) fn known(s: &mut State) {
    open_scene(s, "studio");
    s.settings.setup.completed = true;
}
pub(super) fn element(rt: &Runtime<State>, key: &str) -> Option<rune::ElementInfo> {
    let mut all = rt.elements().into_iter();
    all.find(|e| e.key.as_deref() == Some(key) && !e.exiting)
}
fn chosen(rt: &Runtime<State>) -> Vec<String> {
    let mut chosen = vec![];
    for (_, key, ..) in &TABS {
        let node = rt
            .accessibility_tree()
            .nodes
            .iter()
            .find_map(|(_, node)| (node.author_id() == Some(*key)).then(|| node.is_selected()));
        if node.flatten() == Some(true) {
            chosen.push(key.to_string());
        }
    }
    chosen
}
pub(super) fn focus(rt: &Runtime<State>) -> (Option<String>, bool) {
    let on = rt.elements().into_iter().find(|e| e.focused);
    on.map_or((None, false), |e| (e.key, e.focus_visible))
}
/// A text of the dialog, and whether all of it can be seen.
fn in_sight(rt: &Runtime<State>, words: &str) -> Option<bool> {
    let all = rt.elements();
    let text = all
        .iter()
        .find(|e| e.text.as_deref().is_some_and(|text| text.contains(words)) && !e.exiting)?;
    let cut = text
        .rect
        .iter()
        .zip(text.visible)
        .any(|(a, b)| (a - b).abs() > 0.6);
    Some(!cut)
}

// ---- The settings are one place ----

#[test]
fn every_setting_is_under_its_tab_and_no_tab_moves() {
    in_every(&VIEWS, |view| {
        let mut rt = window(view, known);
        let mut places: Option<Vec<[f32; 4]>> = None;
        for (dialog, key, ..) in &TABS {
            rt.update(|s, _| s.open(*dialog));
            rt.frame(0.6);
            rt.frame(0.6);
            let at = format!("{dialog:?} in {view:?}");
            assert_eq!(chosen(&rt), [key.to_string()], "{at}");
            let pane = rect(&rt, &format!("dialog-{dialog:?}"));
            let tabs: Vec<_> = TABS.iter().map(|tab| rect(&rt, tab.1)).collect();
            for (tab, place) in TABS.iter().zip(&tabs) {
                assert!(inside(*place, pane), "{at}: {} {place:?}", tab.1);
                assert!(place[2] >= 24. && place[3] >= 24., "{at}: {place:?}");
            }
            assert_eq!(&tabs, places.get_or_insert(tabs.clone()), "{at}");
            let issues = heard::audit(&rt);
            assert!(issues.is_empty(), "{at}: {issues:#?}");
        }
        let tabs = places.unwrap();
        let ((w, h), scale) = view;
        let least = 100. / scale as f32;
        // At the left where there is room for both, and in one line if they fit.
        if w * least >= 830. {
            assert!(tabs.windows(2).all(|t| t[0][0] == t[1][0]), "{view:?}");
        } else if w * least >= 533. {
            assert!(tabs.windows(2).all(|t| t[0][1] == t[1][1]), "{view:?}, {h}");
        }
    });
}

#[test]
fn the_notices_are_a_page_of_about() {
    let mut rt = window(VIEWS[0], |s| open_scene(s, "notices"));
    assert_eq!(chosen(&rt), ["tab-about"]);
    let at = rt.find("tab-about").unwrap();
    click(&mut rt, at);
    assert_eq!(rt.state.dialog, Dialog::About);
}

#[test]
fn the_arrow_keys_go_through_the_tabs() {
    for (view, on, back) in [
        (VIEWS[0], Key::Down, Key::Up),
        (VIEWS[3], Key::Right, Key::Left),
    ] {
        let mut rt = window(view, |s| {
            known(s);
            s.open(Dialog::Devices);
        });
        rt.update(|s, tx| s.steady.tab_to(tx, "tab-devices", true));
        rt.frame(0.016);
        for (dialog, key, ..) in TABS.iter().skip(1).chain(TABS.iter().take(1)) {
            stroke(&mut rt, on.clone());
            rt.frame(0.016);
            assert_eq!(rt.state.dialog, *dialog, "{view:?}");
            assert_eq!(focus(&rt), (Some(key.to_string()), true), "{view:?}");
        }
        stroke(&mut rt, back);
        rt.frame(0.016);
        assert_eq!(rt.state.dialog, Dialog::About, "{view:?}");
        // One stop for Tab, and then what the tab shows.
        stroke(&mut rt, Key::Tab);
        assert_eq!(focus(&rt).0.as_deref(), Some("dialog-scroll"), "{view:?}");
    }
}

#[test]
fn a_pressed_tab_has_focus_and_closing_gives_it_back() {
    let mut rt = window(VIEWS[0], |s| open_scene(s, "editor"));
    let at = rt.find("settings").unwrap();
    click(&mut rt, at);
    rt.frame(0.6);
    assert_eq!(rt.state.dialog, Dialog::Preferences);
    assert_eq!(focus(&rt).0.as_deref(), Some("scale-100"));
    for tab in ["tab-keyboard", "tab-license", "tab-about"] {
        let at = rt.find(tab).unwrap();
        click(&mut rt, at);
        rt.frame(0.016);
        assert_eq!(focus(&rt), (Some(tab.to_owned()), false));
    }
    stroke(&mut rt, Key::Escape);
    rt.frame(0.4);
    assert_eq!(rt.state.dialog, Dialog::None);
    assert_eq!(focus(&rt).0.as_deref(), Some("settings"));
}

#[test]
fn leaving_the_devices_by_a_tab_forgets_what_was_only_chosen_there() {
    let mut rt = window(VIEWS[0], |s| {
        open_scene(s, "editor");
        s.open(Dialog::Devices);
    });
    let saved = rt.state.picker.selected.clone();
    rt.update(|s, _| s.picker.selected = Some("another".into()));
    rt.frame(0.016);
    let at = rt.find("tab-preferences").unwrap();
    click(&mut rt, at);
    assert_eq!(rt.state.dialog, Dialog::Preferences);
    assert_ne!(rt.state.picker.selected.as_deref(), Some("another"));
    let _ = saved;
}

#[test]
fn the_first_run_and_every_question_stand_alone() {
    let mut rt = window(VIEWS[0], |s| open_scene(s, "setup"));
    assert!(element(&rt, "settings-tabs").is_none(), "the first run");
    for (name, open, _) in QUESTIONS {
        ask(&mut rt, open);
        assert!(element(&rt, "settings-tabs").is_none(), "{name}");
    }
    // But the same dialog has them once somebody came to it by its tab.
    ask(&mut rt, |s| s.open(Dialog::Preferences));
    rt.frame(0.6);
    let at = rt.find("tab-devices").unwrap();
    click(&mut rt, at);
    assert_eq!(rt.state.dialog, Dialog::Devices);
    assert_eq!(chosen(&rt), ["tab-devices"]);
}

/// The least window there is: what is in a dialog can be brought into view.
#[test]
fn every_control_of_the_settings_can_be_reached() {
    in_every(&[VIEWS[3], VIEWS[6]], |view| {
        let mut rt = window(view, |s| {
            known(s);
            s.settings.plugin_directories = vec![format!("C:/{}", "folder".repeat(20))];
            s.files.quarantine = vec![blocked(format!("C:/{}.vst3", "plug-in".repeat(20)))];
        });
        for (dialog, ..) in &TABS {
            if matches!(dialog, Dialog::Shortcuts | Dialog::Devices) {
                // These belong to others, and scroll by themselves.
                continue;
            }
            rt.update(|s, _| s.open(*dialog));
            rt.frame(0.6);
            rt.frame(0.6);
            // What the page has of the pane as it opens: from the lower edge of the
            // tabs, which can scroll with it, down to its own lower edge.
            let [_, y, _, high] = rect(&rt, "dialog-scroll");
            let [_, top, _, tabs] = rect(&rt, "settings-tabs");
            let room = y + high - (top + tabs).max(y);
            let whole = rect(&rt, &format!("dialog-{dialog:?}"))[3];
            // The MIDI page ends in a foot of answers, which is in sight at all
            // times and takes its line from the text.
            // In the least window two lines of tabs are in the page at first.
            let least = match (*dialog == Dialog::Learn, view == VIEWS[6]) {
                (false, false) => 0.75,
                (true, false) => 0.55,
                (false, true) => 0.6,
                (true, true) => 0.36,
            };
            assert!(
                room > whole * least,
                "{dialog:?} in {view:?}: {room} of {whole}"
            );
            let pane = format!("dialog-{dialog:?}/");
            let all = rt.elements().into_iter();
            let all = all.filter(|e| e.focusable && e.path.contains(&pane));
            let all: Vec<_> = all.filter_map(|e| e.key).collect();
            assert!(all.len() > 9, "{all:?}");
            for key in all.iter().filter(|key| *key != "dialog-scroll") {
                let to = key.clone();
                rt.update(move |_, tx| focus_in_view(tx, to, &[], true));
                rt.frame(0.016);
                rt.frame(1.);
                let e = element(&rt, key).unwrap();
                let hidden = (e.rect[0] - e.visible[0]).abs() + (e.rect[2] - e.visible[2]).abs();
                assert!(
                    hidden < 0.6,
                    "{key} in {view:?}: {:?} of {:?}",
                    e.visible,
                    e.rect
                );
                assert!(e.visible[3] >= 24., "{key} in {view:?}: {:?}", e.visible);
            }
        }
    });
}

// ---- Questions ----

const ASKED: [(&str, fn(&mut State)); 11] = [
    ("Save", |s| s.open(Dialog::Save)),
    ("Rename", |s| s.open(Dialog::Rename)),
    ("Delete", |s| s.open(Dialog::Delete)),
    ("Overwrite", |s| s.open(Dialog::Overwrite)),
    ("PartialSave", |s| s.open(Dialog::PartialSave)),
    ("OpenOffline", |s| s.open(Dialog::OpenOffline)),
    ("Discard", |s| s.open(Dialog::Discard)),
    ("Quit", |s| s.open(Dialog::Quit)),
    ("License", |s| {
        s.license.is_pro = true;
        s.open(Dialog::License);
        s.account.confirming = true;
    }),
    ("Overwrite", |s| open_scene(s, "file-changed")),
    ("PartialEdit", |s| s.open(Dialog::PartialEdit)),
];

#[test]
fn a_question_is_as_wide_as_its_answers_and_as_high_as_its_text() {
    let mut rt = window(VIEWS[0], |_| ());
    for (name, open) in ASKED {
        ask(&mut rt, open);
        let pane = rect(&rt, &format!("dialog-{name}"));
        let wide = match name {
            "Quit" => 560. ..590.,
            "Discard" => 400. ..420.,
            "PartialEdit" => 420. ..430.,
            "PartialSave" | "Overwrite" => 380. ..410.,
            _ => 380. ..381.,
        };
        assert!(wide.contains(&pane[2]), "{name}: {pane:?}");
        let all = rt.elements();
        let title = all
            .iter()
            .find(|e| e.role == "heading" && e.path.contains("dialog-"));
        let title = title.unwrap();
        assert!(!title.text_cut, "{name}: its title is cut");
        let button = |e: &&rune::ElementInfo| {
            e.role == "button" && e.path.contains("dialog-") && e.key.as_deref() != Some("dismiss")
        };
        let answers: Vec<_> = all.iter().filter(button).map(|e| e.rect).collect();
        assert!(answers.len() >= 2, "{name}");
        for pair in answers.windows(2) {
            assert_eq!(pair[0][1], pair[1][1], "{name}: an answer wraps");
            assert_eq!(pair[1][0] - pair[0][0] - pair[0][2], 12., "{name}");
        }
        assert!(answers.iter().all(|a| a[3] == 32.), "{name}: {answers:?}");
        // The space is that of the text, and no line crosses it.
        let texts = all.iter().filter(|e| e.path.contains("dialog-scroll/"));
        let low = texts.map(|e| e.rect[1] + e.rect[3]).fold(0., f32::max);
        let room = answers[0][1] - low;
        assert!((15. ..=21.).contains(&room), "{name}: {room}");
        let line = |e: &&rune::ElementInfo| {
            // From side to side. The field of a name has a line of its own.
            let inside = e.path.contains("dialog-") && e.rect[1] > pane[1] + 60.;
            inside && e.rect[3] == 1. && e.rect[2] > pane[2] - 10.
        };
        assert_eq!(all.iter().filter(line).count(), 0, "{name}");
    }
}

/// The question about a mapping, whose answers are still among its text.
#[test]
fn a_question_about_midi_is_as_high_as_its_text() {
    let mut rt = window(VIEWS[0], |_| ());
    ask(&mut rt, |s| {
        mapped(s);
        s.clear_mappings();
    });
    let [_, top, wide, high] = rect(&rt, "dialog-Learn");
    let [_, y, _, h] = rect(&rt, "midi-confirm");
    assert!(wide < 420. && high < 260., "{wide} x {high}");
    assert!(
        top + high - y - h < 24.,
        "there is nothing below its answers"
    );
}

#[test]
fn an_answer_that_loses_something_is_red() {
    let mut rt = window(VIEWS[0], |_| ());
    for (open, key) in [
        (ASKED[2].1, "delete-preset"),
        (ASKED[3].1, "overwrite"),
        (ASKED[4].1, "save-partial"),
        (ASKED[6].1, "discard"),
        (ASKED[7].1, "exit"),
        (ASKED[8].1, "license-deactivate-now"),
        (ASKED[10].1, "edit-partial"),
    ] {
        ask(&mut rt, open);
        let ink = element(&rt, key).unwrap().border_color.unwrap();
        assert_eq!(
            (ink.r, ink.g, ink.b),
            (DANGER.r, DANGER.g, DANGER.b),
            "{key}"
        );
    }
}

#[test]
fn a_long_name_stays_in_the_question_about_it() {
    in_every(&VIEWS, |view| {
        let mut rt = window(view, |_| ());
        for (name, open) in &ASKED[2..4] {
            ask(&mut rt, *open);
            rt.update(|s, _| s.files.target = "Broadcast".repeat(16));
            rt.frame(0.016);
            let pane = rect(&rt, &format!("dialog-{name}"));
            let all = rt.elements();
            let text = all.iter().find(|e| {
                let text = e.text.as_deref().unwrap_or_default();
                text.contains("BroadcastBroadcast")
            });
            let text = text.unwrap();
            let wide = text.text_size.unwrap()[0];
            assert!(
                wide <= text.rect[2] + 0.6,
                "{name}: {wide} of {:?}",
                text.rect
            );
            assert!(text.rect[0] + wide <= pane[0] + pane[2], "{name}: {pane:?}");
        }
    });
}

/// The same for paths and an address, each beside something else.
#[test]
fn a_long_path_or_address_stays_in_its_column() {
    in_every(&VIEWS, |view| {
        let mut rt = window(view, |s| {
            s.settings.plugin_directories = vec![format!("C:/{}", "folder".repeat(30))];
            s.files.quarantine = vec![blocked(format!("C:/{}.vst3", "plug-in".repeat(30)))];
            s.license.is_pro = true;
            s.license.customer_email = Some(format!("{}@example.com", "name".repeat(30)));
        });
        for (dialog, words) in [
            (Dialog::Quarantine, "folderfolder"),
            (Dialog::Quarantine, "plug-inplug-in"),
            (Dialog::License, "namename"),
        ] {
            rt.update(|s, _| s.open(dialog));
            rt.frame(0.016);
            let all = rt.elements();
            let text = all
                .iter()
                .find(|e| e.text.as_deref().is_some_and(|text| text.contains(words)));
            let text = text.unwrap();
            let wide = text.text_size.unwrap()[0];
            assert!(
                wide <= text.rect[2] + 0.6,
                "{dialog:?} in {view:?}: {wide} of {:?}",
                text.rect
            );
        }
    });
}

#[test]
fn all_of_a_long_error_can_be_read() {
    const LONG: usize = 8;
    in_every(&VIEWS, |view| {
        let mut rt = window(view, |_| ());
        for (name, open) in [ASKED[0], ASKED[6]] {
            ask(&mut rt, open);
            rt.update(|s, _| {
                s.fail("The preset folder is not available on this device. ".repeat(LONG))
            });
            rt.frame(0.6);
            let at = format!("{name} in {view:?}");
            let area = element(&rt, "dialog-error").unwrap();
            let text = element(&rt, "dialog-error-text").unwrap();
            let answer = rect(&rt, "cancel");
            assert!(area.clips, "{at}: nothing holds the text back");
            assert!(area.rect[1] + area.rect[3] <= answer[1], "{at}");
            assert!(area.rect[3] >= 74. - 0.6, "{at}: {:?}", area.rect);
            let over = text.rect[3] + 16. - area.rect[3];
            if over < 0.6 {
                assert_eq!(in_sight(&rt, "The preset folder"), Some(true), "{at}");
                continue;
            }
            // It does not fit, so the keyboard can scroll it to its end.
            assert!(area.focusable, "{at}: {over} points are out of reach");
            rt.update(|s, tx| s.steady.tab_to(tx, "dialog-error", true));
            rt.frame(0.016);
            stroke(&mut rt, Key::End);
            for _ in 0..4 {
                rt.frame(0.5);
            }
            let text = element(&rt, "dialog-error-text").unwrap().rect;
            let low = text[1] + text[3];
            assert!(
                low <= area.rect[1] + area.rect[3],
                "{at}: {low} in {:?}",
                area.rect
            );
        }
    });
}

// ---- What a license asks for ----

#[test]
fn a_free_license_offers_pro_until_a_key_is_typed() {
    let mut rt = window(VIEWS[0], |s| s.open(Dialog::License));
    let main = |rt: &Runtime<State>, key: &str| {
        let ink = element(rt, key).unwrap().border_color.unwrap();
        (ink.r, ink.g, ink.b) == (ORANGE.r, ORANGE.g, ORANGE.b)
    };
    assert_eq!(
        (main(&rt, "license-buy"), main(&rt, "license-activate")),
        (true, false)
    );
    // All of its card, but for the space around.
    let buy = rect(&rt, "license-buy");
    let panel = rect(&rt, "license-panel");
    assert_eq!(buy[2], panel[2] - 32.);
    rt.update(|s, _| s.key = TextEdit::new("PT-1234").secure());
    rt.frame(0.016);
    assert_eq!(
        (main(&rt, "license-buy"), main(&rt, "license-activate")),
        (false, true)
    );
}

#[test]
fn the_answers_of_a_license_are_in_the_foot_and_side_by_side() {
    for view in [VIEWS[0], VIEWS[1]] {
        let mut rt = window(view, |_| ());
        type Page = (fn(&mut State), &'static [&'static str]);
        let pages: [Page; 5] = [
            (
                |s| s.license.is_pro = true,
                &["license-refresh", "license-deactivate"],
            ),
            (
                |s| s.license.status = Some("expired".into()),
                &["license-refresh"],
            ),
            (
                |s| s.recovering = true,
                &["license-recovery-cancel", "license-send"],
            ),
            (
                |s| {
                    s.recovering = true;
                    s.account.sent = Some("A code is on its way.".into());
                },
                &[
                    "license-recovery-cancel",
                    "license-other-email",
                    "license-resend",
                    "license-replace",
                ],
            ),
            (ASKED[8].1, &["license-keep", "license-deactivate-now"]),
        ];
        for (ix, (open, answers)) in pages.into_iter().enumerate() {
            ask(&mut rt, |s| s.open(Dialog::License));
            rt.update(move |s, _| open(s));
            rt.frame(0.016);
            let pane = rect(&rt, "dialog-License");
            let text = rect(&rt, "dialog-scroll");
            let tops: Vec<_> = answers.iter().map(|key| rect(&rt, key)).collect();
            for answer in &tops {
                let below = pane[1] + pane[3] - answer[1] - answer[3];
                assert_eq!(below, 15., "page {ix} in {view:?}");
                assert!(answer[1] >= text[1] + text[3], "page {ix} in {view:?}");
            }
        }
    }
}

// ---- A dialog with less to show ----

fn to_the_end(rt: &mut Runtime<State>) -> f32 {
    rt.update(|_, tx| tx.scroll_to_bottom_instant("dialog-scroll"));
    rt.frame(0.016);
    rt.frame(0.5);
    let all = rt.elements();
    let inner = all.iter().find(|e| e.path.contains("dialog-scroll/"));
    -inner.unwrap().scrolled[1].abs()
}

type Less = (&'static str, &'static str, fn(&mut State), &'static str);
/// What comes in the place of a list, or below it, and has to be read.
const LESS: [Less; 6] = [
    (
        "a scan",
        "studio",
        |s| {
            s.picker.scanning = true;
            s.picker.caps = None;
        },
        "looking for audio devices",
    ),
    (
        "nothing found",
        "studio",
        |s| {
            s.picker.catalog.descriptors.clear();
            s.picker.caps = None;
        },
        "no input and output pair",
    ),
    (
        "a search",
        "studio",
        |s| {
            s.picker.input = None;
            s.picker.selected = None;
            s.input_search = TextEdit::new("zzz");
        },
        "No matching device.",
    ),
    (
        "an unknown copy",
        "asio-copy",
        |s| s.headphones.stop_unconfirmed = true,
        "Stop main audio before starting another copy.",
    ),
    (
        "a search for a copy",
        "asio-copy",
        |s| s.output_search = TextEdit::new("zzz"),
        "No matching playback device",
    ),
    (
        "an error",
        "studio",
        |s| {
            s.picker.caps = None;
            s.picker.error = Some("The device did not respond. Reconnect it.".into());
        },
        "The device did not respond.",
    ),
];

#[test]
fn a_message_in_the_place_of_a_list_is_in_sight() {
    in_every(&VIEWS, |view| {
        for first in [true, false] {
            let mut rt = window(view, |_| ());
            for (name, scene, change, words) in LESS {
                // Each of them in a dialog that has just come up.
                rt.update(|s, _| s.dismiss());
                rt.frame(0.016);
                rt.update(|s, _| {
                    let scale = s.settings.preferences.ui_scale;
                    *s = State::default();
                    open_scene(s, scene);
                    s.settings.preferences.ui_scale = scale;
                    s.settings.setup.completed |= !first;
                });
                rt.frame(0.6);
                to_the_end(&mut rt);
                // As after a press, which lets things move.
                rt.update(move |s, tx| {
                    change(s);
                    tx.animated();
                });
                for _ in 0..4 {
                    rt.frame(0.016);
                }
                let at = format!("{name} in {view:?}, first run {first}");
                let of = |key: &str| element(&rt, key).map(|e| (e.rect, e.visible, e.scrolled));
                let all = rt.elements();
                let text = all
                    .iter()
                    .find(|e| e.text.as_deref().is_some_and(|t| t.contains(words)));
                let text = text.map(|e| (&e.path, e.rect, e.visible, e.scrolled));
                assert_eq!(
                    in_sight(&rt, words),
                    Some(true),
                    "{at}: {text:?} in {:?}, {:?}",
                    of("dialog-scroll"),
                    rt.state.steady.last()
                );
            }
        }
    });
}

/// The text gets shorter while it scrolls back, down to its own height.
#[test]
fn a_dialog_with_less_to_show_still_scrolls_to_its_top() {
    in_every(&[VIEWS[1], VIEWS[3], VIEWS[5]], |view| {
        let mut rt = window(view, known);
        to_the_end(&mut rt);
        rt.update(|s, _| {
            s.input_search = TextEdit::new("usb");
            s.picker.caps = None;
        });
        rt.frame(0.6);
        rt.frame(0.6);
        let offset = |rt: &Runtime<State>| {
            let all = rt.elements();
            let inner = all.iter().find(|e| e.path.contains("dialog-scroll/"));
            inner.unwrap().scrolled[1]
        };
        assert!(offset(&rt).abs() > 20., "{view:?}: it stayed where it was");
        rt.update(|s, tx| s.steady.tab_to(tx, "dismiss", true));
        rt.frame(0.016);
        let [x, y, w, h] = rect(&rt, "dialog-scroll");
        for _ in 0..12 {
            rt.wheel(x + w - 6., y + h / 2., 120.);
            for _ in 0..8 {
                rt.frame(0.016);
            }
        }
        assert_eq!(offset(&rt), 0., "{view:?}");
    });
}

/// The same messages, when they are there from the start.
#[test]
fn a_dialog_that_opens_with_a_message_starts_at_its_top() {
    in_every(&VIEWS, |view| {
        for (name, scene, change, _) in LESS {
            let mut rt = window(view, |_| ());
            rt.update(|s, _| {
                let scale = s.settings.preferences.ui_scale;
                open_scene(s, scene);
                change(s);
                s.settings.preferences.ui_scale = scale;
            });
            rt.frame(0.6);
            rt.frame(0.6);
            let all = rt.elements();
            let inner = all.iter().find(|e| e.path.contains("dialog-scroll/"));
            assert_eq!(inner.unwrap().scrolled[1], 0., "{name} in {view:?}");
        }
    });
}

/// What went wrong is in sight as well, wherever it is in the dialog.
#[test]
fn a_dialog_that_opens_with_an_error_shows_it() {
    const WHY: &str = "The device did not respond. Reconnect it.";
    let shows: [(&str, &str, fn(&mut State), &str); 4] = [
        (
            "a device",
            "studio",
            |s| {
                s.picker.caps = None;
                s.picker.error = Some(WHY.into());
            },
            WHY,
        ),
        ("a start", "devices", |s| s.fail(WHY), WHY),
        ("a copy", "asio-copy", |s| s.fail(WHY), WHY),
        (
            "channels",
            "devices",
            |s| {
                s.picker.caps.as_mut().unwrap().output_channel_names.clear();
                s.set_device(false);
                assert_eq!(s.dialog, Dialog::MatchChannels);
            },
            "output channel",
        ),
    ];
    in_every(&VIEWS, |view| {
        for tab in [false, true] {
            for (name, scene, change, words) in shows {
                let mut rt = window(view, |_| ());
                rt.update(move |s, _| {
                    let scale = s.settings.preferences.ui_scale;
                    open_scene(s, scene);
                    s.settings.setup.completed = tab;
                    change(s);
                    s.settings.preferences.ui_scale = scale;
                });
                rt.frame(0.6);
                rt.frame(0.6);
                let at = format!("{name} in {view:?}, tab {tab}");
                assert_eq!(in_sight(&rt, words), Some(true), "{at}");
                let issues = heard::audit(&rt);
                assert!(issues.is_empty(), "{at}: {issues:#?}");
            }
        }
    });
}

/// It comes up above the answers, and somebody may be about to press one.
#[test]
fn an_error_that_comes_up_leaves_focus_on_the_answer_that_has_it() {
    in_every(&VIEWS, |view| {
        let shows: [(&str, fn(&mut State)); 3] = [
            ("choose-start", known),
            ("offline", |s| open_scene(s, "studio")),
            ("phones-close", |s| open_scene(s, "asio-copy")),
        ];
        for (key, open) in shows {
            let mut rt = window(view, |_| ());
            ask(&mut rt, open);
            rt.frame(0.6);
            rt.update(move |s, tx| s.steady.tab_to(tx, key, true));
            rt.frame(0.6);
            let on = |rt: &Runtime<State>| {
                let on = rt.elements().into_iter().find(|e| e.focused);
                on.and_then(|e| e.key)
            };
            assert_eq!(on(&rt).as_deref(), Some(key), "{view:?}");
            rt.update(|s, _| s.fail("The device did not respond."));
            rt.frame(0.6);
            assert_eq!(in_sight(&rt, "did not respond"), Some(true), "{view:?}");
            assert_eq!(on(&rt).as_deref(), Some(key), "{view:?}");
        }
    });
}

/// The scan that runs while the devices open is done after they are drawn.
#[test]
fn the_tabs_stay_in_sight_when_the_devices_have_been_found() {
    in_every(&VIEWS, |view| {
        let mut rt = window(view, |s| {
            known(s);
            s.picker.scanning = true;
        });
        rt.frame(0.6);
        rt.update(|s, _| s.picker.scanning = false);
        rt.frame(0.016);
        rt.frame(0.6);
        let pane = rect(&rt, "dialog-Devices");
        for (_, key, ..) in &TABS {
            let tab = element(&rt, key).unwrap();
            assert!(inside(tab.rect, pane), "{key} in {view:?}: {:?}", tab.rect);
            assert_eq!(tab.rect[3], tab.visible[3], "{key} in {view:?}");
        }
        assert!(element(&rt, "input-0").is_some());
        let all = rt.elements();
        let title = all
            .iter()
            .find(|e| e.role == "heading" && e.path.contains("dialog-"));
        assert!(!title.unwrap().text_cut, "{view:?}: its title is cut");
    });
}

/// `overlay` tells the lists how much room they have from these.
#[test]
fn the_tabs_and_the_foot_are_as_high_as_the_lists_take_them_for() {
    let widths: Vec<View> = (0..14)
        .map(|ix| ((356. + 34. * ix as f32, 700.), 100))
        .collect();
    in_every(&widths, |view| {
        let mut rt = window(view, known);
        let ends = |rt: &Runtime<State>, dialog: &str| {
            let [_, y, _, h] = rect(rt, &format!("dialog-{dialog}"));
            let [_, top, _, room] = rect(rt, "dialog-scroll");
            (top - y, y + h - top - room)
        };
        let inner = view.0 .0 - 36.;
        let (above, below) = ends(&rt, "Devices");
        assert_eq!(above, 2. + HEAD + tab_lines(inner), "{view:?}");
        assert_eq!(below, 1. + FOOT, "{view:?}");
        rt.update(|s, _| open_scene(s, "asio-copy"));
        rt.frame(0.6);
        let below = 1. + headphones::NOTE + FOOT;
        assert_eq!(ends(&rt, "Headphones"), (2. + HEAD, below), "{view:?}");
    });
}

/// A second line of answers would leave a list no room in the least window.
#[test]
fn the_answers_below_a_list_share_a_line_and_are_as_high_as_any() {
    let lost = |s: &mut State| {
        open_scene(s, "devices");
        s.settings.audio_device = s.picker.config();
        s.session.status = Status::Lost;
    };
    let running = |s: &mut State| {
        open_scene(s, "editor");
        s.open(Dialog::Devices);
    };
    let idle = |s: &mut State| {
        open_scene(s, "headphones");
        s.session.running = false;
    };
    // The answers, and before them the buttons between them and the page.
    type Show = (
        fn(&mut State),
        &'static [&'static str],
        &'static [&'static str],
    );
    const ABOVE: [&str; 3] = ["setup-details", "chosen-input", "chosen-output"];
    const COPY: &[&str] = &["Done", "Stop copy", "Start copy"];
    const LEVEL: &[&str] = &[
        "Lower extra output by one decibel",
        "Raise extra output by one decibel",
        "Mute extra output",
    ];
    let shows: [Show; 8] = [
        (
            |s| open_scene(s, "setup"),
            &[],
            &["Edit offline", "Save route", "Start audio"],
        ),
        (known, &[], &["Edit offline", "Save route", "Start audio"]),
        (
            lost,
            &["Stop audio"],
            &["Cancel", "Save route", "Switch devices"],
        ),
        (running, &[], &["Cancel", "Save route", "Apply changes"]),
        (idle, &["Devices"], COPY),
        (|s| open_scene(s, "monitoring"), LEVEL, COPY),
        (
            |s| {
                open_scene(s, "headphones");
                s.headphones.stop_unconfirmed = true;
            },
            &[],
            COPY,
        ),
        (
            |s| open_scene(s, "channels"),
            &[],
            &["Cancel", "Match and save route"],
        ),
    ];
    let lines = std::sync::atomic::AtomicUsize::new(0);
    in_every(&VIEWS, |view| {
        let mut rt = window(view, |_| ());
        for (open, between, names) in shows {
            ask(&mut rt, open);
            rt.frame(0.6);
            let at = format!("{names:?} in {view:?}");
            let all = rt.elements();
            let area = rect(&rt, "dialog-scroll");
            let mut foot: Vec<_> = all
                .iter()
                .filter(|e| e.role == "button" && e.path.contains("/dialog-"))
                .filter(|e| !e.path.contains("/dialog-scroll/"))
                .filter(|e| e.rect[1] >= area[1] + area[3])
                .collect();
            // These are in a strip or a line of their own above the answers: see
            // `device::strip` and `device::chosen`.
            let own = |e: &&rune::ElementInfo| {
                let key = e.key.as_deref().unwrap_or_default();
                ABOVE.contains(&key)
            };
            let (above, rest): (Vec<_>, Vec<_>) = foot.into_iter().partition(own);
            foot = rest;
            for e in &above {
                let cut = e.rect.iter().zip(e.visible).map(|(a, b)| (a - b).abs());
                assert!(
                    cut.fold(0., f32::max) < 0.1,
                    "{at}: {:?} of {:?}",
                    e.visible,
                    e.rect
                );
                assert!(e.rect[3] >= 24., "{at}: {:?} is {:?}", e.key, e.rect);
                let low = e.rect[1] + e.rect[3];
                let answers = foot.iter().map(|e| e.rect[1]);
                assert!(answers.fold(f32::MAX, f32::min) >= low, "{at}: {:?}", e.key);
            }
            // Both halves of the route, or neither, and beside each other.
            let mut halves = above.iter().filter(|e| e.key.as_deref() != Some(ABOVE[0]));
            if let Some(input) = halves.next() {
                let output = halves.next().unwrap_or_else(|| panic!("{at}: one half"));
                assert_eq!(input.key.as_deref(), Some(ABOVE[1]), "{at}");
                assert_eq!(input.rect[1], output.rect[1], "{at}");
                assert!(input.rect[0] + input.rect[2] <= output.rect[0], "{at}");
                lines.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            let answers = foot.split_off(between.len());
            for (first, name) in foot.iter().zip(between) {
                assert_eq!(first.accessible_name.as_deref(), Some(*name), "{at}");
                let low = first.rect[1] + first.rect[3];
                assert!(low <= answers[0].rect[1] - 14., "{at}: {:?}", first.rect);
            }
            let foot = answers;
            let named: Vec<_> = foot
                .iter()
                .map(|e| e.accessible_name.as_deref().unwrap_or_default())
                .collect();
            assert_eq!(named, names, "{at}");
            for e in &foot {
                assert_eq!((e.rect[3], e.rect[1]), (32., foot[0].rect[1]), "{at}");
                let cut = e.rect.iter().zip(e.visible).map(|(a, b)| (a - b).abs());
                assert!(cut.fold(0., f32::max) < 0.1, "{at}: {:?}", e.visible);
            }
            let issues = heard::audit(&rt);
            assert!(issues.is_empty(), "{at}: {issues:#?}");
        }
    });
    // Two of them choose devices, and a small window has the line then.
    assert!(lines.into_inner() > 0, "no line with the route");
}

#[test]
fn the_next_dialog_has_no_room_left_from_the_last_one() {
    let mut rt = window(VIEWS[3], known);
    let pane = rect(&rt, "dialog-Devices")[3];
    to_the_end(&mut rt);
    let left = |s: &State| s.steady.reach(Dialog::Devices, pane, false);
    assert!(left(&rt.state) > pane, "{}", left(&rt.state));
    rt.update(|s, _| s.dismiss());
    rt.frame(0.6);
    // Before its first frame, which would be drawn with that room.
    rt.update(|s, _| s.open(Dialog::Devices));
    assert_eq!(left(&rt.state), 0.);
}

#[test]
fn the_devices_stay_where_they_are_without_the_button_beside_their_title() {
    let mut rt = window(VIEWS[0], known);
    let row = |rt: &Runtime<State>| {
        (
            rect(rt, "input-0")[1],
            element(rt, "default-pair").is_some(),
        )
    };
    let (with, there) = row(&rt);
    assert!(there);
    rt.update(|s, _| s.picker.defaults = None);
    rt.frame(0.016);
    assert_eq!(row(&rt), (with, false));
}
