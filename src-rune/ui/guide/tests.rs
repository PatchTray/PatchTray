//! What the quick guide has to keep to: it never covers what it is about, never takes a
//! press or the focus, and goes on when somebody has done the step, however they did it.
use super::*;
use crate::ui::heard;
use rune::{App, AppSpec, ElementInfo, Env, Key, KeyEvent, Mods, Runtime};
mod clear;
mod follows;
mod keyboard;
mod route;

const CLEAR_SEARCH: &str = "// first clear the search";
/// Points, at the scale of the computer. The last one is the smallest at 150 %.
const SIZES: [(f32, f32); 8] = [
    (1920., 1040.),
    (1280., 768.),
    (1000., 650.),
    (853.33, 512.),
    (640., 400.),
    (533., 400.),
    (640., 267.),
    (355.33, 266.67),
];
const STEPS: [&str; 6] = [
    "coach-start",
    "coach-add",
    "coach-compare",
    "coach-save",
    "coach-share",
    "coach-share-asio",
];

fn driver(scene: &str, (w, h): (f32, f32)) -> Runtime<State> {
    let mut scenes = crate::scenes::SCENES.iter();
    let (_, scene) = scenes.find(|(name, _)| *name == scene).expect("a scene");
    // With its menus in the window, as `main` has them.
    let app = menu::wire(App::new(AppSpec {
        poll: Some(crate::ui::midi::tests::poll),
        on_key: Some(State::key_down),
        ..AppSpec::new("PatchTray guide tests", (w, h), State::default, view)
    }))
    .init(move || {
        let mut s = State::default();
        scene(&mut s);
        s
    });
    let mut rt = app.headless_runtime((w, h), Env::new(true, 1.));
    rt.set_wall_time(std::time::UNIX_EPOCH);
    rt.window_focus(true);
    rt.frame(0.);
    settle(&mut rt);
    rt
}
/// Past every transition, and past the time that makes two clicks a pair.
fn settle(rt: &mut Runtime<State>) {
    for _ in 0..3 {
        rt.frame(0.4);
    }
}
fn find(rt: &Runtime<State>, key: &str) -> Option<ElementInfo> {
    let mut all = rt.elements().into_iter().filter(|e| !e.exiting);
    all.find(|e| e.key.as_deref() == Some(key))
}
#[track_caller]
fn get(rt: &Runtime<State>, key: &str) -> ElementInfo {
    find(rt, key).unwrap_or_else(|| panic!("no {key}"))
}
#[track_caller]
fn click(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_move(x, y);
    settle(rt);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}
fn stroke(rt: &mut Runtime<State>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    settle(rt);
}
/// One press of Tab, and the first frame after it.
fn tab(rt: &mut Runtime<State>) {
    rt.key(KeyEvent {
        key: Key::Tab,
        mods: Mods::default(),
    });
    rt.frame(0.016);
}
/// Goes to a control as somebody does without a pointer.
#[track_caller]
fn walk(rt: &mut Runtime<State>, to: &str) {
    for _ in 0..150 {
        if focused(rt).as_deref() == Some(to) {
            return;
        }
        tab(rt);
    }
    panic!("Tab does not get to {to}");
}
fn focused(rt: &Runtime<State>) -> Option<String> {
    let mut all = rt.elements().into_iter();
    all.find(|e| e.focused).and_then(|e| e.key)
}
fn focus(rt: &mut Runtime<State>, key: &str) {
    rt.update(|s, tx| s.steady.tab_to(tx, key, true));
    settle(rt);
    assert_eq!(focused(rt).as_deref(), Some(key));
}
/// What is wrong with the guide itself. In the smallest window the cards on the board are
/// too small to hit, which is not about it.
fn issues(rt: &Runtime<State>) -> Vec<String> {
    let mut all = heard::audit(rt);
    all.retain(|issue| !issue.contains("\"node-"));
    all
}
fn whole(e: &ElementInfo) -> bool {
    e.rect[2] > 0. && (0..4).all(|i| (e.visible[i] - e.rect[i]).abs() < 0.6)
}
/// What the settings keep of the guide.
fn mark(offer: bool, step: u32) -> Option<crate::settings::GuideState> {
    Some(crate::settings::GuideState { offer, step })
}
fn at(rt: &Runtime<State>) -> Option<usize> {
    match rt.state.guide.stage {
        Stage::At(step) => Some(step.number()),
        _ => None,
    }
}

#[test]
fn the_card_is_whole_and_leaves_its_target_and_the_strip_alone() {
    for scene in STEPS {
        let mut rt = driver(scene, SIZES[0]);
        for size in SIZES {
            rt.set_viewport(size, 1.);
            settle(&mut rt);
            let case = format!("{scene} {size:?}");
            let card = get(&rt, CARD);
            assert!(whole(&card), "{case}: {:?} {:?}", card.rect, card.visible);
            // Around a control at the edge of the window the frame is there as well.
            assert!(whole(&get(&rt, FRAME)), "{case}");
            let target = get(&rt, FRAME).rect;
            assert!(target[2] > 12. && target[3] > 12., "{case}: {target:?}");
            assert!(!overlaps(card.rect, target), "{case}: {card:?} {target:?}");
            // Its own parts are in it, and none of its words is cut.
            for key in [WORDS, "guide-exit", "guide-skip"] {
                assert!(whole(&get(&rt, key)), "{case}: {key}");
            }
            let own = format!("{}/", card.path);
            let all = rt.elements();
            for e in all.iter().filter(|e| e.path.starts_with(&own)) {
                assert!(!e.text_cut, "{case}: {:?}", e.text);
                let inside = [0, 1].map(|i| {
                    let end = card.rect[i] + card.rect[i + 2];
                    e.rect[i] >= card.rect[i] - 0.6 && e.rect[i] + e.rect[i + 2] <= end + 0.6
                });
                assert_eq!(inside, [true; 2], "{case}: {e:?} in {:?}", card.rect);
            }
            assert!(
                !all.iter().any(|e| e.text.as_deref() == Some(MISSING)),
                "{case}"
            );
            let exit = get(&rt, "guide-leave");
            assert!(whole(&exit) && !overlaps(card.rect, exit.rect), "{case}");
            let issues = issues(&rt);
            assert!(issues.is_empty(), "{case}: {issues:?}");
        }
    }
}

/// The shade lies over the window, and a press goes to what is under it. What is in the
/// frame is pressed in `follows::what_is_in_the_frame_gets_the_step_done`.
#[test]
fn a_press_reaches_any_other_control() {
    let mut rt = driver("coach-save", SIZES[1]);
    click(&mut rt, "routing");
    assert_eq!(rt.state.panel, Panel::Routing);
    assert_eq!(at(&rt), Some(4));
}

#[test]
fn each_step_is_passed_by_what_it_asks_for() {
    let mut rt = driver("coach-start", (1440., 900.));
    assert_eq!(at(&rt), Some(1));
    // The guide starts nothing itself, however long it is there.
    settle(&mut rt);
    assert!(!rt.state.running());
    rt.update(|s, _| {
        s.session.running = true;
        s.session.status = Status::Live;
    });
    settle(&mut rt);
    assert_eq!(at(&rt), Some(2));

    click(&mut rt, "plugin-0");
    assert_eq!(at(&rt), Some(3));
    let on = effect(&rt.state).unwrap().id.clone();
    let key = format!("bypass-{on}");
    // Switched off it would be saved like that in the next step.
    click(&mut rt, &key);
    assert!(rt.state.editor.graph.node(&on).unwrap().bypassed);
    assert_eq!(at(&rt), Some(3));
    click(&mut rt, &key);
    assert!(!rt.state.editor.graph.node(&on).unwrap().bypassed);
    assert_eq!(at(&rt), Some(4));

    // The patch has no name yet, so the button asks for one.
    click(&mut rt, "save");
    assert_eq!(rt.state.dialog, Dialog::Save);
    follows::save_as(&mut rt, "Voice");
    click(&mut rt, "devices");
    assert_eq!((rt.state.dialog, at(&rt)), (Dialog::Devices, Some(5)));
    // The second press has a frame too, over the dialog.
    let [frame, button] = [FRAME, "other-apps"].map(|key| get(&rt, key).rect);
    assert_eq!(frame, around(button, AIR));
    click(&mut rt, "other-apps");
    assert_eq!(rt.state.guide.stage, Stage::Complete);
    assert!(rt.state.settings.tutorial.completed);
    // The end is there when the dialogs are gone.
    stroke(&mut rt, Key::Escape);
    while rt.state.dialog != Dialog::None {
        stroke(&mut rt, Key::Escape);
    }
    assert!(whole(&get(&rt, CLOSE_CARD)));
    click(&mut rt, CLOSE_CARD);
    assert_eq!(rt.state.guide.stage, Stage::Away);
    assert!(find(&rt, CARD).is_none() && find(&rt, "help").is_some());
    assert!(rt.state.settings.tutorial.completed);
}

/// Where there is room for that, the card covers neither the inspector and the commands at
/// the foot nor a part of the patch. It is on the board then, between the patch and the
/// commands.
#[test]
fn the_card_leaves_the_inspector_the_patch_and_the_commands_alone() {
    for scene in [
        "coach-compare",
        "coach-save",
        "coach-share",
        "coach-complete",
    ] {
        for size in &SIZES[..4] {
            let rt = driver(scene, *size);
            let card = get(&rt, CARD).rect;
            for key in ["inspector", "zoom-controls"] {
                let part = get(&rt, key).rect;
                assert!(!overlaps(card, part), "{scene} {size:?}: {key}");
            }
            let nodes = rt.elements().into_iter().filter(|e| {
                let key = e.key.as_deref().unwrap_or_default();
                key.starts_with("node-")
            });
            let nodes: Vec<Rect> = nodes.map(|e| e.rect).collect();
            assert!(nodes.len() >= 3, "{scene}: {nodes:?}");
            for node in nodes {
                assert!(!overlaps(card, node), "{scene} {size:?}: {card:?} {node:?}");
                assert!(node[1] + node[3] <= card[1], "{scene} {size:?}");
            }
        }
    }
}

/// It does not follow the patch about: only what the step is about moves it.
#[test]
fn the_card_stays_where_it_is_while_the_board_is_moved() {
    let mut rt = driver("coach-save", SIZES[1]);
    let before = get(&rt, CARD).rect;
    for (x, y) in [(0., 90.), (60., 160.), (-200., 40.)] {
        rt.update(|s, _| {
            let mut view = s.editor.resolved();
            (view.x, view.y) = (view.x + x, view.y + y);
            s.editor.camera = view;
        });
        settle(&mut rt);
        assert_eq!(get(&rt, CARD).rect, before);
    }
}

/// What a click brings up under the pointer is not pressed by the second one of a pair.
#[test]
fn a_double_click_starts_the_guide_and_does_not_leave_it() {
    for size in SIZES {
        for (scene, key) in [("editor", "help"), ("coach-offer", "guide-run")] {
            let mut rt = driver(scene, size);
            // The least window has no room for the first one.
            let Some((x, y)) = rt.find(key) else { continue };
            rt.pointer_move(x, y);
            settle(&mut rt);
            for _ in 0..2 {
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.05);
            }
            settle(&mut rt);
            assert!(at(&rt).is_some(), "{scene} {size:?}");
        }
        // Nor does it skip a step that nobody has read.
        let mut rt = driver("coach-start", size);
        let (x, y) = rt.find("guide-skip").unwrap();
        rt.pointer_move(x, y);
        settle(&mut rt);
        for _ in 0..2 {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.05);
        }
        settle(&mut rt);
        assert_eq!(at(&rt), Some(2), "{size:?}");
    }
}

/// The way to other apps takes two presses, and each has its frame, however small the
/// window is and whichever way somebody goes.
#[test]
fn the_second_press_of_the_last_step_is_in_sight() {
    for size in SIZES {
        let copy = if chrome::has_copy(size.0) {
            None
        } else {
            Some(("settings", "preferences-headphones", "tab-preferences"))
        };
        let ways = [
            (
                "coach-share",
                Some(("devices", "other-apps", "tab-devices")),
            ),
            ("coach-share-asio", copy),
        ];
        for (scene, way) in ways {
            let case = format!("{scene} {size:?}");
            let mut rt = driver(scene, size);
            let Some((first, second, tab)) = way else {
                let [frame, copy] = [FRAME, "headphones"].map(|key| get(&rt, key).rect);
                assert_eq!(frame, framed(copy, size.0, size.1), "{case}");
                continue;
            };
            let framed_now = |rt: &Runtime<State>, key: &str| {
                let sign = get(rt, key);
                assert!(whole(&sign), "{case}: {key} {sign:?}");
                let frame = find(rt, FRAME).unwrap_or_else(|| panic!("{case}: {key}"));
                let wanted = framed(sign.rect, size.0, size.1);
                let near = (0..4).all(|i| (frame.rect[i] - wanted[i]).abs() < 0.6);
                assert!(near, "{case}: {:?} {wanted:?}", frame.rect);
            };
            framed_now(&rt, first);
            click(&mut rt, first);
            framed_now(&rt, second);
            // Enter does what the frame is around.
            assert_eq!(focused(&rt).as_deref(), Some(second), "{case}");

            // Another page of the settings leads back to the one that has it.
            stroke(&mut rt, Key::Escape);
            rt.update(|s, _| s.open(Dialog::About));
            settle(&mut rt);
            framed_now(&rt, tab);
            click(&mut rt, tab);
            framed_now(&rt, second);
            click(&mut rt, second);
            assert_eq!(rt.state.guide.stage, Stage::Complete, "{case}");
        }
    }
}

#[test]
fn a_step_that_is_done_already_is_not_shown() {
    // The sound runs, and an effect is in the path of a saved patch.
    let mut rt = driver("editor", SIZES[1]);
    click(&mut rt, "help");
    assert_eq!(at(&rt), Some(3));
    click(&mut rt, "guide-skip");
    // There is nothing to save.
    assert_eq!(at(&rt), Some(5));
    click(&mut rt, "guide-skip");
    assert_eq!(rt.state.guide.stage, Stage::Complete);
    let kept = &rt.state.settings.tutorial;
    assert!(kept.completed && !kept.skipped);
}

#[test]
fn leaving_it_keeps_the_place_and_the_guide_goes_on_from_there() {
    for way in ["guide-exit", "guide-leave", "escape"] {
        let mut rt = driver("editor", SIZES[1]);
        click(&mut rt, "help");
        click(&mut rt, "guide-skip");
        assert_eq!(at(&rt), Some(5));
        match way {
            "escape" => stroke(&mut rt, Key::Escape),
            key => click(&mut rt, key),
        }
        assert_eq!(rt.state.guide.stage, Stage::Away, "{way}");
        let kept = &rt.state.settings.tutorial;
        assert!(kept.skipped && !kept.completed);
        assert_eq!(kept.guide.as_ref().unwrap().step, 5);
        assert!(find(&rt, CARD).is_none() && find(&rt, FRAME).is_none());
        stroke(&mut rt, Key::Function(1));
        assert_eq!(at(&rt), Some(5), "{way}");
        assert_eq!(focused(&rt).as_deref(), Some(WORDS));
    }
    // To compare takes an effect and sound, so these come first again.
    let mut rt = driver("first-use", SIZES[1]);
    rt.update(|s, _| s.settings.tutorial.guide = mark(false, 3));
    stroke(&mut rt, Key::Function(1));
    assert_eq!(at(&rt), Some(1));
}

/// The older edition had five other steps. Where somebody stopped there is no place here,
/// but whoever finished it or turned it down is not asked again.
#[test]
fn a_place_that_the_older_edition_left_starts_at_the_first_step() {
    for left in 0..=5 {
        let mut rt = driver("first-use", SIZES[1]);
        rt.update(move |s, _| s.settings.tutorial.current_step = left);
        stroke(&mut rt, Key::Function(1));
        assert_eq!(at(&rt), Some(1), "{left}");
        // What it left stays as it is for it.
        assert_eq!(rt.state.settings.tutorial.current_step, left);
    }
    for (completed, skipped) in [(true, false), (false, true)] {
        let mut rt = driver("coach-start", SIZES[1]);
        rt.update(move |s, _| {
            s.guide = Default::default();
            let kept = &mut s.settings.tutorial;
            (kept.completed, kept.skipped) = (completed, skipped);
            kept.guide = mark(true, 0);
            s.announce_start(None);
        });
        assert_eq!(rt.state.guide.stage, Stage::Away);
    }
}

#[test]
fn escape_closes_a_dialog_first_and_is_left_alone_in_a_field() {
    let mut rt = driver("coach-dialog", SIZES[1]);
    stroke(&mut rt, Key::Escape);
    assert_eq!((rt.state.dialog, at(&rt)), (Dialog::None, Some(4)));
    focus(&mut rt, "field-plugins");
    stroke(&mut rt, Key::Escape);
    assert_eq!(at(&rt), Some(4));
    focus(&mut rt, "save");
    // What is selected on the board goes first, and is not the end of the guide.
    assert!(!rt.state.editor.selected.is_empty());
    stroke(&mut rt, Key::Escape);
    assert_eq!(at(&rt), Some(4));
    assert!(rt.state.editor.selected.is_empty() && !rt.state.settings.tutorial.skipped);
    let cable = &rt.state.editor.graph.connections[0];
    let cable = (cable.source.clone(), cable.target.clone());
    rt.update(move |s, _| s.editor.cable = Some(cable));
    stroke(&mut rt, Key::Escape);
    assert_eq!((at(&rt), &rt.state.editor.cable), (Some(4), &None));
    stroke(&mut rt, Key::Escape);
    assert_eq!(at(&rt), None);
    assert!(rt.state.settings.tutorial.skipped);
    // The keyboard was not in the card, so it stays where it is.
    assert_eq!(focused(&rt).as_deref(), Some("save"));
}

#[test]
fn a_dialog_comes_over_all_of_it() {
    for size in SIZES {
        let rt = driver("coach-dialog", size);
        assert!(find(&rt, FRAME).is_none(), "{size:?}");
        let all = rt.elements();
        let buttons = all.iter().filter(|e| {
            e.path.contains("dialog-Save") && e.focusable && e.opacity > 0. && e.visible[2] > 0.
        });
        let mut seen = 0;
        for e in buttons {
            let [x, y, w, h] = e.visible;
            let pressed = rune::Pick::new().interactive(true);
            let hit = rt.element_at_with(x + w / 2., y + h / 2., pressed);
            let path = hit.map(|e| e.path.as_str().to_owned()).unwrap_or_default();
            assert!(!path.contains("guide-"), "{size:?}: {path}");
            seen += 1;
        }
        assert!(seen > 1, "{size:?}");
    }
}

/// A step that changes by itself must not take the keyboard from what is in hand.
#[test]
fn the_keyboard_comes_to_the_card_only_when_asked() {
    let mut rt = driver("coach-start", SIZES[1]);
    focus(&mut rt, "field-plugins");
    rt.take_announcements();
    rt.update(|s, _| {
        s.session.running = true;
        s.session.status = Status::Live;
    });
    settle(&mut rt);
    assert_eq!(at(&rt), Some(2));
    assert_eq!(focused(&rt).as_deref(), Some("field-plugins"));
    let said = rt.take_announcements();
    let (words, how) = said.last().expect("the next step");
    assert!(words.starts_with("Guide, step 2 of 5: add an effect. "));
    assert_eq!(*how, rune::LiveRegion::Polite);

    // F1 brings it, and F6 as well.
    stroke(&mut rt, Key::Function(1));
    assert_eq!(focused(&rt).as_deref(), Some(WORDS));
    focus(&mut rt, "field-plugins");
    let mut panes = vec![];
    for _ in 0..12 {
        stroke(&mut rt, Key::Function(6));
        panes.extend(focused(&rt));
    }
    assert!(panes.iter().any(|key| key == WORDS), "{panes:?}");

    focus(&mut rt, WORDS);
    stroke(&mut rt, Key::Tab);
    assert_eq!(focused(&rt).as_deref(), Some("guide-exit"));
    stroke(&mut rt, Key::Tab);
    assert_eq!(focused(&rt).as_deref(), Some("guide-skip"));
    // The button stays under the keyboard from step to step.
    stroke(&mut rt, Key::Enter);
    assert_eq!(at(&rt), Some(3));
    assert_eq!(focused(&rt).as_deref(), Some("guide-skip"));
    focus(&mut rt, "guide-exit");
    stroke(&mut rt, Key::Enter);
    assert_eq!(at(&rt), None);
    assert_eq!(focused(&rt).as_deref(), Some(REST));
}

/// What it says of its control, and where that is, is in `follows`, for every window.
#[test]
fn it_is_heard_as_what_it_is() {
    let titles = [
        ("coach-start", "Guide, step 1 of 5: start audio"),
        ("coach-add", "Guide, step 2 of 5: add an effect"),
        ("coach-compare", "Guide, step 3 of 5: compare"),
        ("coach-save", "Guide, step 4 of 5: save"),
        ("coach-share", "Guide, step 5 of 5: send to other apps"),
        ("coach-share-asio", "Guide, step 5 of 5: send to other apps"),
    ];
    for (scene, name) in titles {
        for size in SIZES {
            let rt = driver(scene, size);
            assert_eq!(get(&rt, CARD).role, "region");
            assert_eq!(get(&rt, CARD).label.as_deref(), Some(name));
            let words = heard::hear(&rt, WORDS).name;
            assert!(words.starts_with(&format!("{name}. ")), "{words}");
            for key in ["guide-exit", "guide-skip"] {
                assert_eq!(heard::hear(&rt, key).kind, "Button");
            }
            // The frame is only for the eye.
            let names = heard::names(&rt).join("\n");
            assert!(!names.contains("coach") && !names.contains(FRAME));
        }
    }
    let rt = driver("coach-missing", SIZES[1]);
    assert!(heard::hear(&rt, WORDS).name.contains("not in the window"));
}

#[test]
fn a_target_that_is_not_there_is_said_in_every_window() {
    for size in SIZES {
        let rt = driver("coach-missing", size);
        assert!(find(&rt, FRAME).is_none());
        assert!(whole(&get(&rt, CARD)), "{size:?}");
        let mut all = rt.elements().into_iter();
        let line = all.find(|e| e.text.as_deref() == Some(MISSING));
        assert!(line.is_some_and(|e| whole(&e) && !e.text_cut), "{size:?}");
    }
}

/// The frame follows a card that is moved, and a list that is scrolled.
#[test]
fn the_frame_follows_its_target() {
    let mut rt = driver("coach-compare", (1440., 900.));
    let key = format!("bypass-{}", effect(&rt.state).unwrap().id);
    let near = |rt: &Runtime<State>| {
        let [frame, sign] = [FRAME, key.as_str()].map(|key| get(rt, key).rect);
        let wanted = around(sign, AIR);
        frame.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 0.6)
    };
    assert!(near(&rt));
    rt.update(|s, _| s.editor.zoom(1.18));
    rt.frame(0.016);
    assert!(near(&rt));
    rt.update(|s, _| {
        s.editor.camera = s.editor.resolved();
        s.editor.camera.x -= 40.;
        s.editor.camera.y += 25.;
    });
    rt.frame(0.016);
    assert!(near(&rt));
    // Out of the board the inspector has the same, and without that there is a way to
    // bring it back.
    rt.update(|s, _| s.editor.camera.x -= 4000.);
    settle(&mut rt);
    let [frame, chip] = [FRAME, "bypass"].map(|key| get(&rt, key).rect);
    assert_eq!(frame, around(chip, AIR));
    rt.update(|s, _| s.inspector = false);
    settle(&mut rt);
    let [frame, fit] = [FRAME, "fit"].map(|key| get(&rt, key).rect);
    assert_eq!(frame, around(fit, AIR));
    click(&mut rt, "fit");
    assert!(near(&rt));
}

/// It holds still where the cables do, and then costs no frame.
#[test]
fn the_frame_only_breathes_where_motion_is_welcome() {
    type Change = fn(&mut Runtime<State>);
    let still: [(&str, Change); 3] = [
        ("less motion", |rt| rt.set_system_reduced_motion(true)),
        ("another window", |rt| rt.window_focus(false)),
        ("still cables", |rt| {
            rt.update(|s, _| s.settings.preferences.native.still_cables = true)
        }),
    ];
    let soon = |rt: &Runtime<State>| {
        let wake = rt.next_wake();
        wake.is_some_and(|wake| wake <= std::time::Duration::from_millis(200))
    };
    // Without sound nothing else moves.
    assert!(soon(&driver("coach-start", SIZES[1])));
    for (name, change) in still {
        let mut rt = driver("coach-start", SIZES[1]);
        change(&mut rt);
        settle(&mut rt);
        assert!(!soon(&rt), "{name}");
        assert!(find(&rt, FRAME).is_some(), "{name}");
    }
}

#[test]
fn the_offer_ends_with_an_answer_and_does_not_come_back() {
    for size in [SIZES[1], SIZES[5], SIZES[7]] {
        for (key, runs) in [("guide-run", true), ("guide-dismiss", false)] {
            let mut rt = driver("coach-offer", size);
            assert!(whole(&get(&rt, key)), "{size:?} {key}");
            assert!(find(&rt, CARD).is_none() && find(&rt, "help").is_none());
            let mut all = rt.elements().into_iter();
            let asked = all.any(|e| e.text.as_deref() == Some("new to patchtray?"));
            assert!(asked || size.0 < 1000.);
            let issues = issues(&rt);
            assert!(issues.is_empty(), "{size:?} {issues:?}");
            click(&mut rt, key);
            assert_eq!(at(&rt).is_some(), runs);
            assert_eq!(rt.state.settings.tutorial.skipped, !runs);
            assert!(find(&rt, "guide-run").is_none());
            // Another start with sound asks nobody again.
            rt.update(|s, tx| {
                s.leave_guide(tx);
                s.offer_guide();
            });
            assert_eq!(rt.state.guide.stage, Stage::Away);
        }
    }
    // Somebody who has been through it is not asked.
    let mut rt = driver("editor", SIZES[1]);
    rt.update(|s, _| {
        s.settings.tutorial.completed = true;
        s.settings.tutorial.guide = mark(true, 0);
        s.offer_guide();
    });
    assert_eq!(rt.state.guide.stage, Stage::Away);
}

/// How often the offer was announced since somebody asked last.
fn told(rt: &mut Runtime<State>) -> usize {
    let words = "New to PatchTray? Run guide is in the engine status, below the board.";
    let all = rt.take_announcements().into_iter();
    all.filter(|(text, _)| text == words).count()
}
/// The strip with everything that it can have to say at once, and then the offer. With
/// `quiet` there is neither a warning nor an update.
fn full(scene: &str, size: (f32, f32), quiet: bool) -> Runtime<State> {
    let mut rt = driver(scene, size);
    rt.update(move |s, _| {
        if quiet {
            s.insert_warnings.clear();
            s.updates.step = Default::default();
        }
        s.settings.tutorial.guide = mark(true, 0);
        s.offer_guide();
    });
    settle(&mut rt);
    assert_eq!(rt.state.guide.stage, Stage::Offered);
    rt
}
/// The flags of the strip that are there, for a warning and an update.
fn flags(rt: &Runtime<State>) -> usize {
    let keys = ["insert-advice", "available-update", "strip-review"];
    let all = keys.iter().filter_map(|key| find(rt, key));
    all.inspect(|flag| assert!(whole(flag), "{:?}", flag.key))
        .count()
}

/// The offer is announced where there is a way to answer it, which is in every window but
/// the smallest one: there the sign of a warning or an update has the place.
#[test]
fn a_full_strip_has_the_warning_before_the_offer() {
    // The second one has neither a warning nor an update.
    for (scene, quiet) in [
        ("clipped", false),
        ("clipped-sidebar", true),
        ("clipped", true),
    ] {
        for size in SIZES {
            let mut rt = full(scene, size, quiet);
            let case = format!("{scene} {size:?} {quiet}");
            let gone = size == SIZES[7] && !quiet;
            assert_eq!(flags(&rt) == 0, quiet, "{case}");
            assert_eq!(find(&rt, "guide-run").is_none(), gone, "{case}");
            assert_eq!(told(&mut rt), usize::from(!gone), "{case}");
            let issues = issues(&rt);
            assert!(issues.is_empty(), "{case} {issues:?}");
            if gone {
                assert!(find(&rt, "guide-dismiss").is_none(), "{case}");
                stroke(&mut rt, Key::Function(1));
                assert!(at(&rt).is_some(), "{case}");
                continue;
            }
            assert!(whole(&get(&rt, "guide-run")), "{case}");
            let no = find(&rt, "guide-dismiss");
            assert!(no.is_none_or(|no| whole(&no)), "{case}");
            // It keeps its name, whatever it reads.
            assert_eq!(heard::hear(&rt, "guide-run").name, "Run guide", "{case}");
            click(&mut rt, "guide-run");
            assert!(at(&rt).is_some(), "{case}");
        }
    }
}

/// As soon as there is room for it the offer is there and is announced, once. A key that
/// was on its way to the warning before it, with a frame in between or without one, is no
/// answer to it.
#[test]
fn the_offer_comes_when_the_strip_has_room_for_it() {
    for frames in 0..3 {
        let mut rt = full("clipped", SIZES[7], false);
        assert_eq!((told(&mut rt), flags(&rt)), (0, 1));
        focus(&mut rt, "strip-review");
        rt.update(|s, _| s.levels.clear_clipped());
        for _ in 0..frames {
            rt.frame(0.016);
        }
        stroke(&mut rt, Key::Enter);
        assert_eq!(rt.state.guide.stage, Stage::Offered, "{frames}");
        assert!(!rt.state.settings.tutorial.skipped, "{frames}");
        assert_eq!(rt.state.dialog, Dialog::None, "{frames}");
        assert!(whole(&get(&rt, "guide-run")), "{frames}");
        assert!(![Some("guide-run"), Some("guide-dismiss")].contains(&focused(&rt).as_deref()));
    }
    let mut rt = full("clipped", SIZES[7], false);
    assert_eq!((told(&mut rt), flags(&rt)), (0, 1));
    rt.update(|s, _| s.levels.clear_clipped());
    settle(&mut rt);
    assert_eq!((told(&mut rt), flags(&rt)), (1, 1));
    assert!(whole(&get(&rt, "guide-run")));

    let mut rt = full("clipped", SIZES[1], false);
    assert_eq!(told(&mut rt), 1);
    for (size, there) in [(SIZES[7], false), (SIZES[1], true)] {
        rt.set_viewport(size, 1.);
        settle(&mut rt);
        assert_eq!(find(&rt, "guide-run").is_some(), there);
        assert_eq!(told(&mut rt), 0);
    }
}

/// The route can be saved in the setup and started days later. The offer is for that
/// start, and one with a problem that stays on screen is a start as well.
#[test]
fn the_offer_comes_with_the_first_start_whatever_came_before() {
    for (completed, skipped) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut rt = driver("coach-start", SIZES[1]);
        rt.update(|s, _| {
            s.guide = Default::default();
            s.settings.tutorial.guide = mark(true, 0);
            s.settings.setup.completed = completed;
            s.settings.setup.skipped = skipped;
        });
        settle(&mut rt);
        assert!(find(&rt, "guide-run").is_none());
        const LEVELS: &str = "The levels could not be restored.";
        rt.update(|s, _| {
            s.fail(LEVELS);
            s.announce_start(None);
        });
        settle(&mut rt);
        assert_eq!(rt.state.guide.stage, Stage::Offered);
        assert_eq!((rt.state.error, &*rt.state.message), (true, LEVELS));
        assert!(whole(&get(&rt, "guide-run")));
        // It can be taken with the failure still there, which stays to be read. In every
        // window: `clear::the_guide_starts_beside_the_message_of_the_start`.
        if completed {
            click(&mut rt, "guide-run");
            // Nothing runs in this test, so it is at the first step.
            assert_eq!(at(&rt), Some(1));
            assert!(whole(&get(&rt, CARD)) && whole(&get(&rt, "dismiss-notice")));
            assert_eq!(rt.state.message, LEVELS);
            continue;
        }
        // It is one offer, however often audio starts, and none once it is answered.
        rt.update(|s, _| s.announce_start(Some("Audio is running.".into())));
        settle(&mut rt);
        assert_eq!(rt.state.message, "Audio is running.");
        click(&mut rt, "guide-dismiss");
        rt.update(|s, _| s.announce_start(Some("Audio is running.".into())));
        assert_eq!(rt.state.guide.stage, Stage::Away);
    }
}

/// A folder for the settings, and the state of a program that starts with it.
struct Started {
    profile: crate::engine::Profile,
    state: State,
}
fn start(dir: &std::path::Path) -> Started {
    let profile = crate::engine::Profile::isolated(dir);
    let mut state = State::default();
    let report = profile.load();
    assert!(report.issues.is_empty());
    state.settings = report.settings;
    Started { profile, state }
}
/// What the first sound brings to whoever starts the program in this folder.
fn first_sound(dir: &std::path::Path) -> Stage {
    let mut s = start(dir).state;
    s.announce_start(Some("Audio is running.".into()));
    s.guide.stage
}

/// Whoever is new has the offer coming, also after a setup that ended without any sound
/// and a restart. An answer is for good.
#[test]
fn a_new_profile_is_offered_the_guide_after_a_restart_too() {
    // `save route`, `edit offline`, and a start that failed after the route was kept.
    for (completed, skipped) in [(true, false), (true, true), (false, false)] {
        let dir = tempfile::tempdir().unwrap();
        let Started { profile, mut state } = start(dir.path());
        assert_eq!(state.settings.tutorial.guide, mark(true, 0));
        state.settings.setup.completed = completed;
        state.settings.setup.skipped = skipped;
        profile.save(&state.settings, 1).unwrap();
        assert_eq!(first_sound(dir.path()), Stage::Offered);

        let Started { profile, state } = start(dir.path());
        let mut rt = driver("coach-offer", SIZES[1]);
        rt.update(move |s, tx| {
            s.settings = state.settings;
            s.leave_guide(tx);
        });
        profile.save(&rt.state.settings, 1).unwrap();
        assert_eq!(first_sound(dir.path()), Stage::Away);
    }
}

/// Settings that were there before this edition, or that it copies from an earlier
/// release, belong to somebody who knows the program. The guide is there when they ask.
#[test]
fn an_existing_profile_is_not_offered_the_guide() {
    // As the earlier release writes them, and as this one did before it had the offer.
    for own in [false, true] {
        for step in [0, 4] {
            let dir = tempfile::tempdir().unwrap();
            let profile = crate::engine::Profile::isolated(dir.path());
            let mut before = crate::settings::AppSettings::default();
            before.setup.completed = true;
            before.tutorial.current_step = step;
            let path = if own {
                profile.settings_path()
            } else {
                crate::settings::settings_path(profile.settings_path().parent().unwrap())
            };
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let words = serde_json::to_string(&before).unwrap();
            assert!(!words.contains("\"guide\""));
            std::fs::write(&path, words).unwrap();
            assert_eq!(profile.settings_source(), path);
            assert_eq!(first_sound(dir.path()), Stage::Away);
            // The first save of this edition does not make them new either.
            let Started { profile, state } = start(dir.path());
            profile.save(&state.settings, 1).unwrap();
            assert_eq!(first_sound(dir.path()), Stage::Away);

            let mut rt = driver("first-use", SIZES[1]);
            rt.update(move |s, _| s.settings = state.settings);
            stroke(&mut rt, Key::Function(1));
            assert_eq!(at(&rt), Some(1));
        }
    }
}

/// What nobody can read there costs the place in the guide and no other setting, whether
/// the file is ours or comes from the earlier release.
#[test]
fn a_damaged_place_in_the_guide_costs_nothing_else() {
    for own in [false, true] {
        for guide in ["\"x\"", "3", r#"{"offer":"yes"}"#, r#"{"step":-1}"#] {
            let dir = tempfile::tempdir().unwrap();
            let profile = crate::engine::Profile::isolated(dir.path());
            let mut before = crate::settings::AppSettings::default();
            before.setup.completed = true;
            before.preferences.ui_scale = 125;
            before.plugin_directories = vec!["D:/Effects".into()];
            let mut words = serde_json::to_value(&before).unwrap();
            words["tutorial"]["guide"] = serde_json::from_str(guide).unwrap();
            let path = if own {
                profile.settings_path()
            } else {
                crate::settings::settings_path(profile.settings_path().parent().unwrap())
            };
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, words.to_string()).unwrap();
            assert_eq!(first_sound(dir.path()), Stage::Away, "{own} {guide}");
            // Also from what is written over it.
            for _ in 0..2 {
                let Started { profile, state } = start(dir.path());
                let now = &state.settings;
                assert!(now.setup.completed, "{own} {guide}");
                assert_eq!(now.preferences.ui_scale, 125, "{own} {guide}");
                assert_eq!(now.plugin_directories, before.plugin_directories);
                profile.save(now, 1).unwrap();
            }
        }
    }
}

/// The saved route, the running one and the page are on this audio system, as after
/// somebody has chosen it in the settings and started it.
fn on_system(s: &mut State, backend: DeviceBackend) {
    let mut rows = s.picker.catalog.descriptors.clone();
    for row in &mut rows {
        row.backend = backend;
        row.juce_type_name = backend.juce_type_name().into();
        row.catalog_id = crate::audio_config::descriptor_catalog_id(row);
    }
    s.picker.catalog.descriptors.extend(rows);
    s.picker.set_mode(backend);
    let row = s.picker.rows().next().unwrap().clone();
    s.picker.choose(&row.catalog_id);
    assert!(s.picker.accept(crate::devices::fixture::caps(&row)));
    s.settings.audio_device = s.picker.config();
    s.session.device = s.settings.audio_device.clone();
    assert!(s.session.device.is_some());
}
/// The route goes over the Insert driver of VoiceMeeter.
fn on_insert(s: &mut State) {
    let mut device = s.session.device.clone().unwrap();
    device.display_name = "Voicemeeter Insert Virtual ASIO".into();
    assert!(crate::insert_advice::is_insert_driver(&device.display_name));
    s.settings.audio_device = Some(device.clone());
    s.session.device = Some(device);
}

/// With these devices there is neither the button for a cable nor an extra output that
/// takes the route, so there are four steps and saving is the last one.
#[test]
fn the_last_step_is_only_there_where_it_leads_somewhere() {
    use DeviceBackend::*;
    let systems = [WasapiExclusive, WasapiLowLatency, DirectSound];
    let others = systems.map(|system| ("coach-save", Some(system)));
    for (scene, system) in others.into_iter().chain([("coach-share-asio", None)]) {
        for size in [SIZES[1], SIZES[7]] {
            let mut rt = driver(scene, size);
            rt.update(move |s, _| {
                match system {
                    Some(system) => on_system(s, system),
                    None => on_insert(s),
                }
                s.guide.stage = Stage::At(Step::Save);
            });
            settle(&mut rt);
            let case = format!("{system:?} {size:?}");
            assert_eq!(rt.state.way_to_other_apps(), None, "{case}");
            assert_eq!(rt.state.guide_steps(), 4, "{case}");
            let words = heard::hear(&rt, WORDS);
            assert!(words.name.contains("step 4 of 4"), "{case}: {}", words.name);
            let mut texts = rt.elements().into_iter().filter_map(|e| e.text);
            assert!(!texts.any(|text| text.contains("/05")), "{case}");
            rt.update(|s, _| s.written("Voice"));
            settle(&mut rt);
            assert_eq!(rt.state.guide.stage, Stage::Complete, "{case}");
            assert!(rt.state.settings.tutorial.completed, "{case}");
            // Where somebody stood on it before the devices changed, it goes by itself,
            // and nobody is brought back to it.
            rt.update(|s, _| {
                s.guide.stage = Stage::At(Step::Share);
                s.settings.tutorial.guide = mark(false, 5);
            });
            settle(&mut rt);
            assert_eq!(rt.state.guide.stage, Stage::Complete, "{case}");
            rt.update(|s, tx| {
                s.leave_guide(tx);
                s.settings.tutorial.guide = mark(false, 5);
                s.run_guide();
            });
            assert_ne!(rt.state.guide.stage, Stage::At(Step::Share), "{case}");
            assert_ne!(rt.state.guide.stage, Stage::Complete, "{case}");
        }
    }
    // Where it leads somewhere, there are five.
    for scene in ["coach-share", "coach-share-asio"] {
        let rt = driver(scene, SIZES[1]);
        assert_eq!((at(&rt), rt.state.guide_steps()), (Some(5), 5));
    }
}

/// Without sound there is nothing to compare: the switch counts nothing then, and the
/// frame is around what starts the audio.
#[test]
fn to_compare_takes_sound() {
    let mut rt = driver("coach-compare", (1440., 900.));
    let on = effect(&rt.state).unwrap().id.clone();
    let key = format!("bypass-{on}");
    assert_eq!(get(&rt, FRAME).rect, around(get(&rt, &key).rect, AIR));
    // Pressed with sound and once more without it is not passed either.
    click(&mut rt, &key);
    rt.update(|s, _| {
        s.session.running = false;
        s.session.status = Status::Stopped;
    });
    settle(&mut rt);
    for _ in 0..3 {
        assert_eq!(at(&rt), Some(3));
        assert_eq!(get(&rt, FRAME).rect, around(get(&rt, "run").rect, AIR));
        assert!(heard::hear(&rt, WORDS).name.contains("Start"));
        click(&mut rt, &key);
    }
    rt.update(|s, _| {
        s.session.running = true;
        s.session.status = Status::Live;
    });
    settle(&mut rt);
    assert_eq!(at(&rt), Some(3));
    assert_eq!(get(&rt, FRAME).rect, around(get(&rt, &key).rect, AIR));
    click(&mut rt, &key);
    if at(&rt) == Some(3) {
        click(&mut rt, &key);
    }
    assert_eq!(at(&rt), Some(4));
}

/// The lines are of the length that the owner set, and name their control.
#[test]
fn every_line_is_one_line() {
    let mut s = State::default();
    let cases = [(false, false), (false, true), (true, false), (true, true)];
    for step in Step::ALL {
        for (pro, runs) in cases {
            s.license.is_pro = pro;
            s.session.running = runs;
            let line = line(&s, step, step.word(&s));
            assert!(line.chars().count() <= 81, "{line}");
            assert!(line.contains("[ ") && line.contains(" ]"), "{line}");
            assert_eq!(line, line.to_lowercase());
            let said = line.split(" // ").next().unwrap();
            assert_eq!(said.matches('.').count(), 1, "{line}");
            // What a control reads stays on one line of the card.
            let drawn = unbroken(&line);
            assert_eq!(drawn.replace('\u{a0}', " "), line);
            let words = drawn.split(' ').filter(|word| word.contains(['[', ']']));
            assert!(words
                .into_iter()
                .all(|word| word.contains('[') && word.contains(']')));
        }
    }
}

/// The settings open the guide on the window, so they go away for it.
#[test]
fn the_preferences_bring_it_too() {
    let mut rt = driver("preferences", SIZES[1]);
    rt.update(|_, tx| tx.scroll_into_view("prefs-guide"));
    settle(&mut rt);
    click(&mut rt, "prefs-guide");
    assert_eq!(rt.state.dialog, Dialog::None);
    assert!(at(&rt).is_some());
    assert_eq!(focused(&rt).as_deref(), Some(WORDS));
}
