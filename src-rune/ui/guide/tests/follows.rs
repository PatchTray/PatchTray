//! The frame, the words and the voice of a step are about the same control, in every
//! window, and they follow what there is to do now. A step is passed by what it is about
//! and by nothing else.
use super::*;
use crate::app::Overwrite;

/// What the card reads below its head.
pub(super) fn reads(rt: &Runtime<State>) -> Vec<String> {
    let inside = format!("{}/", get(rt, WORDS).path);
    let all = rt.elements().into_iter();
    let texts = all.filter(|e| e.path.starts_with(&inside) && !e.exiting);
    let texts = texts.filter_map(|e| e.text);
    let texts = texts.map(|text| text.replace('\u{a0}', " "));
    texts.skip_while(|text| text != "coach").skip(1).collect()
}
/// What a screen reader hears of it after its title.
pub(super) fn says(rt: &Runtime<State>) -> String {
    let all = heard::hear(rt, WORDS).name;
    let (_, words) = all.split_once(". ").expect("a title");
    words.to_owned()
}
/// The control that a pointer finds in the frame, and where. A list has it in its first row.
pub(super) fn in_frame(rt: &Runtime<State>) -> Option<(ElementInfo, (f32, f32))> {
    let [x, y, w, h] = find(rt, FRAME)?.rect;
    let across = x + w / 2.;
    let all = rt.elements();
    [y + h / 2., y + AIR + ROW / 2.]
        .into_iter()
        .find_map(|down| {
            let pressed = rune::Pick::new().interactive(true);
            let hit = rt.element_at_with(across, down, pressed)?;
            let mut all = all.iter();
            let hit = all.find(|e| e.path == hit.path.as_str())?;
            hit.focusable.then(|| (hit.clone(), (across, down)))
        })
}
pub(super) fn press(rt: &mut Runtime<State>, (x, y): (f32, f32)) {
    rt.pointer_move(x, y);
    settle(rt);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}
/// What only leads to the control that a step is about.
const LEADS: [&str; 10] = [
    "dismiss-notice",
    "library",
    "toggle-library",
    "field-plugins",
    "add-plugin-folder",
    "fit",
    "hide-side",
    "close-inspector",
    "active-preset",
    "settings",
];
/// The control in the frame is the one that the card and the voice name, and it is where
/// the voice says that it is.
#[track_caller]
fn agrees(rt: &Runtime<State>, (_, high): (f32, f32), case: &str) {
    let (control, _) = in_frame(rt).unwrap_or_else(|| {
        let [frame, card] = [FRAME, CARD].map(|key| find(rt, key).map(|e| e.rect));
        panic!(
            "{case}: nothing to press in {frame:?}, {card:?} {:?}",
            reads(rt)
        )
    });
    let key = control.key.clone().unwrap_or_default();
    let case = format!("{case}, {key}");
    let inside = format!("{}/", control.path);
    let all = rt.elements();
    let texts = all.iter().filter(|e| e.path.starts_with(&inside));
    let drawn: Vec<_> = texts.filter_map(|e| e.text.as_deref()).collect();
    // The star of a patch that is not saved is a text of its own.
    let drawn = drawn.join(" ").replace('\u{a0}', " ").replace(" *", "*");
    let drawn = drawn.to_lowercase();
    let name = heard::hear(rt, &key).name.to_lowercase();

    let lines = reads(rt);
    let first = lines.iter().find(|line| line.starts_with("// first "));
    // The effect's own card leads to its switches where it is too small for them.
    let leads = LEADS.contains(&&*key) || key.starts_with("node-");
    assert_eq!(first.is_some(), leads, "{case}: {lines:?}");
    // The way to other apps is named by its end. Its start is what it says it is.
    let line = first.unwrap_or(&lines[0]);
    // What is in a field is to go, and what it reads otherwise is not there to be read.
    let line = match key.as_str() {
        "field-plugins" => {
            assert_eq!(line, CLEAR_SEARCH, "{case}");
            "[ find a plugin ]"
        }
        _ => line,
    };
    let (_, rest) = line.split_once("[ ").unwrap();
    let (word, _) = rest.split_once(" ]").unwrap();
    assert!(!word.contains(['[', ']']), "{case}: {line}");
    if key != "devices" {
        // A sign has its name in the voice, and where the pointer rests.
        let sign = name.replace("plug-in", "plugin");
        // A long name of a patch has its start on the card.
        let word = word.split('…').next().unwrap();
        let there = drawn.contains(word) || drawn.is_empty() && sign.contains(word);
        assert!(there, "{case}: {word:?} is not in {drawn:?}");
    }

    let said = says(rt);
    let now = match first {
        Some(_) => said.split(". Then ").next().unwrap(),
        None => &*said,
    };
    let now = now.to_lowercase();
    let called = match &*key {
        "run" => "start audio",
        "save" => "save preset",
        "save-patch" => "save patch",
        "devices" => "devices",
        "headphones" => "extra output",
        // The name of the field is an instruction itself, and hard to tell from this one.
        "field-plugins" => "the plug-in search",
        key if key.contains("bypass") => "bypass",
        key if key.starts_with("plugin-") => "effect",
        // The effect by its name. What a press on its card does is said there.
        key if key.starts_with("node-") => word,
        _ => &*name,
    };
    assert!(now.contains(called), "{case}: {called:?} is not in {now:?}");
    let known = key.starts_with("plugin-") || key == "field-plugins" || name.contains(called);
    assert!(known, "{case}: {name:?} is not {called:?}");

    let [_, top, _, down] = control.visible;
    let within = |part: &str| control.path.split('/').any(|at| at.starts_with(part));
    let places = [
        ("in the title bar", top + down <= HEAD_ROOM),
        ("in the strip at the bottom", top >= high - FOOT_ROOM),
        ("in the message below the board", within("notice")),
        ("on the board", within("board")),
        ("in the inspector", within("inspector")),
        ("in the sidebar", within("sidebar")),
        ("in the plug-in library", within("sidebar")),
        ("the plug-in search", within("sidebar")),
        ("at the edge of the sidebar", within("sidebar")),
        ("at the left edge", control.visible[0] < 60.),
    ];
    let mut named = places.iter().filter(|(words, _)| now.contains(words));
    let mut some = false;
    assert!(
        named.all(|(_, there)| {
            some = true;
            *there
        }),
        "{case}: {now:?}, but it is at {:?} in {}",
        control.visible,
        control.path
    );
    assert!(some, "{case}: {now:?} has no place");
}

/// Whoever only follows the frame gets there, however small the window is, and at every
/// press the card and the voice are about what is in it.
#[test]
fn what_is_in_the_frame_gets_the_step_done() {
    let through = |scene: &str| {
        let named = scene == "coach-save-named";
        for size in SIZES {
            let mut rt = driver(scene, size);
            let from = at(&rt);
            for presses in 0.. {
                let case = format!("{scene} {size:?} after {presses}");
                assert!(presses < 6, "{case}");
                agrees(&rt, size, &case);
                let (control, place) = in_frame(&rt).unwrap();
                let key = control.key.clone().unwrap_or_default();
                if key == "run" {
                    // That it is this button is all there is to see without a device.
                    assert_eq!(heard::hear(&rt, "run").name, "Start audio");
                    break;
                }
                let (said, read) = (says(&rt), reads(&rt));
                press(&mut rt, place);
                if key == "active-preset" {
                    // The card and the voice name the line that does it.
                    let own = if named { "menu-save" } else { "menu-save-as" };
                    let line = get(&rt, own);
                    assert!(whole(&line), "{case}");
                    let name = heard::hear(&rt, own).name;
                    assert!(said.contains(name.trim_end_matches('…')), "{name}: {said}");
                    let word = format!("[ {} ]", name.to_lowercase());
                    assert!(read[0].contains(&word), "{word}: {read:?}");
                    click(&mut rt, own);
                }
                let saves = ["active-preset", "save", "save-patch"].contains(&&*key);
                if at(&rt) != from || rt.state.dialog != Dialog::None || named && saves {
                    break;
                }
            }
            if named {
                // It has a name, so nothing is asked, and it goes over that preset.
                assert_eq!(rt.state.dialog, Dialog::None, "{size:?}");
                saved(&mut rt, "Call", Overwrite::OwnVersion);
                continue;
            }
            let dialog = rt.state.dialog;
            let wanted = match from {
                Some(1) | Some(3) if !rt.state.running() => vec![Dialog::None],
                Some(4) => vec![Dialog::Save],
                Some(5) => vec![Dialog::Devices, Dialog::Headphones, Dialog::Preferences],
                _ => {
                    assert_eq!(at(&rt), from.map(|step| step + 1), "{scene} {size:?}");
                    continue;
                }
            };
            assert!(wanted.contains(&dialog), "{scene} {size:?}: {dialog:?}");
        }
    };
    std::thread::scope(|threads| {
        let more = ["coach-compare-stopped", "coach-save-named"];
        for scene in STEPS.into_iter().chain(more) {
            threads.spawn(move || through(scene));
        }
    });
}

/// What somebody has closed, switched or scrolled away is named on the way back.
#[test]
fn what_only_leads_to_the_control_is_named_first() {
    type Change = fn(&mut State);
    let cases: [(&str, &str, &str, Change); 9] = [
        ("coach-add", "library", "// first [ plugins ]", |s| {
            s.panel = Panel::Routing
        }),
        ("coach-add", "library", "// first [ plugins ]", |s| {
            s.sidebar = false
        }),
        ("coach-add", "toggle-library", "// first [ plugins ]", |s| {
            s.plugins = false
        }),
        ("coach-add", "field-plugins", CLEAR_SEARCH, |s| {
            s.files.filter = rune::TextEdit::new("no such effect")
        }),
        (
            "coach-add",
            "add-plugin-folder",
            "// first [ + add folder ]",
            |s| s.files.plugins = Vec::new(),
        ),
        ("coach-compare", "fit", "// first [ fit ]", |s| {
            s.inspector = false;
            s.editor.camera = s.editor.resolved();
            s.editor.camera.x -= 4000.;
        }),
        (
            "coach-compare",
            "node-",
            "// first [ patchtray voice ]",
            |s| {
                s.inspector = false;
                s.editor.camera = s.editor.resolved();
                s.editor.camera.zoom = 0.2;
            },
        ),
        (
            "coach-save",
            "active-preset",
            "// first [ untitled* ]",
            |_| {},
        ),
        (
            "coach-save",
            "active-preset",
            "// first [ a preset with a lon…* ]",
            |s| s.files.current = Some("A preset with a long name".into()),
        ),
    ];
    for (scene, key, first, change) in cases {
        let mut seen = 0;
        for size in SIZES {
            let mut rt = driver(scene, size);
            rt.update(move |s, _| change(s));
            settle(&mut rt);
            let case = format!("{scene} {size:?} {first}");
            // Without a card the strip has the guide, and in a low window the control can
            // be further down.
            if find(&rt, FRAME).is_none() {
                assert!(size.1 < 300., "{case}");
                continue;
            }
            agrees(&rt, size, &case);
            let (control, _) = in_frame(&rt).unwrap();
            let found = control.key.unwrap_or_default();
            if found != key && !(key.ends_with('-') && found.starts_with(key)) {
                continue;
            }
            // A wide sidebar has the whole name for the head of its library.
            let line = reads(&rt)[1].replace("vst3 plugins", "plugins");
            assert_eq!(line, first, "{case}");
            assert!(issues(&rt).is_empty(), "{case}: {:?}", issues(&rt));
            seen += 1;
        }
        assert!(seen > 0, "{first} is in no window");
    }
}

/// A search that finds nothing has the frame, and without the search there is the list.
#[test]
fn a_search_without_a_match_is_what_to_change_first() {
    let mut rt = driver("coach-add", SIZES[1]);
    rt.update(|s, _| s.files.filter = rune::TextEdit::new("no such effect"));
    settle(&mut rt);
    let field = get(&rt, "field-plugins").rect;
    assert!(overlaps(get(&rt, FRAME).rect, field));
    assert!(says(&rt).starts_with("First clear the plug-in search. Then choose "));
    rt.update(|s, _| s.files.filter = Default::default());
    settle(&mut rt);
    assert!(!reads(&rt).iter().any(|line| line.starts_with("//")));
    assert!(overlaps(get(&rt, FRAME).rect, get(&rt, "plugin-0").rect));

    // The first scan finds something by itself, so there is nothing to press.
    rt.update(|s, _| {
        s.files.plugins = Vec::new();
        s.files.scanning = true;
    });
    settle(&mut rt);
    assert!(find(&rt, FRAME).is_none());
    assert_eq!(reads(&rt)[1..], ["// scanning folders"]);
    assert!(says(&rt).ends_with(" Scanning folders."));
}

/// The button to start is the one that ends a wait as well. While it would do that the
/// step has no frame, and says what everybody waits for.
#[test]
fn a_step_never_points_at_what_would_end_the_wait_for_the_sound() {
    type Change = fn(&mut State);
    fn lost(s: &mut State) {
        s.session.running = false;
        s.session.status = Status::Lost;
    }
    fn applying(s: &mut State) {
        s.session.running = false;
        s.session.pending = true;
        s.session.status = Status::Applying;
    }
    fn stopping(s: &mut State) {
        s.session.running = false;
        s.session.status = Status::Stopping;
    }
    let states: [(&str, Change); 3] = [
        ("lost", lost),
        ("applying", applying),
        ("stopping", stopping),
    ];
    for scene in ["coach-start", "coach-compare"] {
        for (state, change) in states {
            for size in SIZES {
                let mut rt = driver(scene, size);
                rt.take_announcements();
                rt.update(move |s, _| change(s));
                settle(&mut rt);
                let case = format!("{scene} {state} {size:?}");
                assert_ne!(heard::hear(&rt, "run").name, "Start audio", "{case}");
                assert!(find(&rt, FRAME).is_none(), "{case}");
                let lines = reads(&rt);
                let [line] = &lines[..] else {
                    panic!("{case}: {lines:?}")
                };
                let words = line.strip_prefix("// ").expect("a state");
                assert!(!words.contains(['[', '.']), "{case}: {words}");
                // It is the one that the strip has, where that has the room to say it.
                let (_, full) = chrome::waits(&rt.state).expect("a wait");
                let mut all = rt.elements().into_iter();
                let there = all.any(|e| {
                    let text = e.text.unwrap_or_default().to_lowercase();
                    let full = !text.is_empty() && full.to_lowercase() == text;
                    e.path.contains("/status-bar/") && (full || text.contains(words))
                });
                assert!(there || size.0 < 1920., "{case}: {words}");
                let said = says(&rt).to_lowercase();
                assert!(
                    said.starts_with(&full.to_lowercase()),
                    "{case}: {said} {full}"
                );
                assert!(!says(&rt).contains("Start audio"), "{case}");
                let issues = issues(&rt);
                assert!(issues.is_empty(), "{case}: {issues:?}");
                // It is still the same step, and goes on with the sound or without it.
                rt.update(|s, _| {
                    s.session.pending = false;
                    s.session.status = Status::Stopped;
                });
                settle(&mut rt);
                let (control, _) = in_frame(&rt).unwrap();
                assert_eq!(control.key.as_deref(), Some("run"), "{case}");
                agrees(&rt, size, &case);
            }
        }
    }
}

/// It is switched off, so the next press is the one that brings it back.
#[test]
fn the_step_to_compare_follows_the_effect() {
    for size in SIZES {
        let mut rt = driver("coach-compare", size);
        let case = format!("{size:?}");
        // To the switch, wherever this window has it.
        for _ in 0..3 {
            let (control, place) = in_frame(&rt).unwrap();
            if control.key.unwrap().contains("bypass") {
                break;
            }
            press(&mut rt, place);
        }
        agrees(&rt, size, &case);
        assert!(
            reads(&rt)[0].ends_with("to hear it without the effect, and again to bring it back.")
        );
        let (_, place) = in_frame(&rt).unwrap();
        press(&mut rt, place);
        assert_eq!(at(&rt), Some(3), "{case}");
        agrees(&rt, size, &case);
        // The card on the board has its own word for it, and the inspector has another.
        let line = &reads(&rt)[0];
        let words = ["byp", "b", "bypass"];
        assert!(
            words
                .iter()
                .any(|word| *line == format!("click [ {word} ] to bring the effect back.")),
            "{case}: {line}"
        );
        assert!(says(&rt).ends_with(" to bring the effect back."), "{case}");
        let (_, place) = in_frame(&rt).unwrap();
        press(&mut rt, place);
        assert_eq!(at(&rt), Some(4), "{case}");
    }
}

/// Without a name `[ save ]` asks for one. With one it writes over that preset, and the
/// step says so.
#[test]
fn the_step_to_save_says_what_the_button_will_do() {
    const FREE: &str = " // free includes 1 preset — upgrade for unlimited.";
    let texts = |rt: &Runtime<State>, line: &str, pro: bool| {
        let free = if pro { "" } else { FREE };
        assert_eq!(reads(rt)[0], format!("{line}{free}"));
    };
    for pro in [false, true] {
        let start = |name: Option<&'static str>| {
            let mut rt = driver("coach-save", SIZES[1]);
            rt.update(move |s, _| {
                s.license.is_pro = pro;
                s.files.current = name.map(Into::into);
            });
            settle(&mut rt);
            rt
        };
        let mut rt = start(None);
        texts(&rt, "name this patch with [ save ].", pro);
        assert!(says(&rt).starts_with("Choose Save preset in the title bar and name the patch."));
        click(&mut rt, "save");
        assert_eq!((rt.state.dialog, at(&rt)), (Dialog::Save, Some(4)));
        save_as(&mut rt, "Voice");
        assert_eq!(rt.state.dialog, Dialog::None);

        // The name is kept, and nothing is asked.
        let mut rt = start(Some("Call"));
        texts(&rt, "keep these changes with [ save ].", pro);
        let words = "Choose Save preset in the title bar to keep the changes to Call.";
        assert!(says(&rt).starts_with(words), "{}", says(&rt));
        click(&mut rt, "save");
        assert_eq!(rt.state.dialog, Dialog::None);
        saved(&mut rt, "Call", Overwrite::OwnVersion);
        assert_eq!(rt.state.files.current.as_deref(), Some("Call"));
    }
}
/// Gives the patch a name in the dialog for that.
#[track_caller]
pub(super) fn save_as(rt: &mut Runtime<State>, name: &'static str) {
    rt.update(move |s, _| s.files.name = rune::TextEdit::new(name));
    settle(rt);
    click(rt, "submit-name");
    saved(rt, name, Overwrite::Never);
}
/// The save of this preset, and of no other, got as far as it can without any storage,
/// and then its file is there.
#[track_caller]
fn saved(rt: &mut Runtime<State>, name: &'static str, over: Overwrite) {
    assert_eq!(State::asked_to_write(), Some((name.to_owned(), over)));
    assert_eq!(at(rt), Some(4), "nothing is saved yet");
    rt.update(move |s, _| s.written(name));
    settle(rt);
    assert_eq!(at(rt), Some(5));
}

/// An effect that no sound goes through is on the board and is not heard.
#[test]
fn an_effect_beside_the_path_does_not_add_one() {
    for size in [SIZES[1], SIZES[5]] {
        let mut rt = driver("coach-add", size);
        rt.update(|s, _| {
            let voice = s.files.plugins[0].clone();
            s.drop_effect(&voice, Some((275., 100.)), None);
        });
        settle(&mut rt);
        let nodes = |rt: &Runtime<State>| {
            let nodes = rt.state.editor.graph.nodes.iter();
            nodes.filter(|n| n.kind == Kind::Plugin).count()
        };
        assert_eq!((nodes(&rt), at(&rt)), (1, Some(2)), "{size:?}");
        assert!(effect(&rt.state).is_none());
        // The inspector of it can lie over the library, and the frame leads back there.
        for _ in 0..3 {
            if at(&rt) != Some(2) {
                break;
            }
            agrees(&rt, size, "beside the path");
            let (_, place) = in_frame(&rt).unwrap();
            press(&mut rt, place);
        }
        assert_eq!((nodes(&rt), at(&rt)), (2, Some(3)), "{size:?}");
        assert!(effect(&rt.state).is_some());

        // To switch the one that nobody hears compares nothing.
        let beside = rt.state.editor.graph.nodes.iter();
        let treating = rt.state.editor.treating();
        let beside = beside.filter(|n| n.kind == Kind::Plugin && !treating.contains(&n.id));
        let id = beside.map(|n| n.id.clone()).next().expect("the first one");
        for _ in 0..2 {
            let id = id.clone();
            rt.update(move |s, _| s.runtime_toggle(&id, true));
            settle(&mut rt);
        }
        assert_eq!(at(&rt), Some(3), "{size:?}");
    }
    // Once a cable is there it is one like any other.
    let mut rt = driver("coach-add", SIZES[1]);
    rt.update(|s, _| {
        let voice = s.files.plugins[0].clone();
        s.drop_effect(&voice, Some((275., 100.)), None);
        let mut graph = s.editor.graph.clone();
        let id = graph.nodes.iter().find(|n| n.kind == Kind::Plugin);
        let id = id.unwrap().id.clone();
        let (from, to) = (
            graph.connections[0].source.clone(),
            graph.connections[0].target.clone(),
        );
        graph.connect(&from, &id).unwrap();
        s.editor.commit(graph.clone(), true);
        assert!(!s.step_done(), "it has no way out yet");
        graph.connect(&id, &to).unwrap();
        s.editor.commit(graph, true);
    });
    settle(&mut rt);
    assert_eq!(at(&rt), Some(3));
}

/// While a change of the route is on its way the engine gets no switch, so nobody has
/// heard one.
#[test]
fn a_switch_that_the_engine_has_not_got_compares_nothing() {
    let mut rt = driver("coach-compare", (1440., 900.));
    let id = effect(&rt.state).unwrap().id.clone();
    let key = format!("bypass-{id}");
    rt.update(|s, _| {
        s.session.changed = true;
        s.session.pending = true;
        s.session.status = Status::Applying;
    });
    settle(&mut rt);
    assert!(rt.state.running());
    for off in [true, false] {
        click(&mut rt, &key);
        assert_eq!(rt.state.editor.graph.node(&id).unwrap().bypassed, off);
        assert_eq!(at(&rt), Some(3));
    }
    // The route is there, and from now on it is heard.
    rt.update(|s, _| {
        s.session.committed = Some(s.editor.graph.clone());
        s.session.changed = false;
        s.session.pending = false;
        s.session.status = Status::Live;
    });
    settle(&mut rt);
    for passed in [3, 3, 4] {
        assert_eq!(at(&rt), Some(passed));
        click(&mut rt, &key);
    }
}

/// `[ resume guide ]` goes on from a later step. A newcomer, and whoever has finished it,
/// has `[ guide ]`.
#[test]
fn the_way_back_says_that_it_goes_on() {
    let mut rt = driver("editor", SIZES[0]);
    let button = |rt: &Runtime<State>| {
        let help = get(rt, "help");
        assert!(whole(&help));
        let inside = format!("{}/", help.path);
        let all = rt.elements().into_iter();
        let texts = all.filter(|e| e.path.starts_with(&inside));
        let texts: Vec<_> = texts.filter_map(|e| e.text).collect();
        (texts.join(" "), heard::hear(rt, "help").name)
    };
    let usual = || ("[ guide ]".to_owned(), "Quick guide".to_owned());
    assert_eq!(button(&rt), usual());
    click(&mut rt, "help");
    click(&mut rt, "guide-skip");
    assert_eq!(at(&rt), Some(5));
    click(&mut rt, "guide-exit");
    let (word, name) = button(&rt);
    assert_eq!((&*word, &*name), ("[ resume guide ]", "Resume guide"));
    // It has no room everywhere, and keeps its name.
    for size in SIZES {
        rt.set_viewport(size, 1.);
        settle(&mut rt);
        if find(&rt, "help").is_none() {
            continue;
        }
        let (word, name) = button(&rt);
        assert_eq!(name, "Resume guide", "{size:?}");
        assert!(
            ["[ resume guide ]", "[ guide ]"].contains(&&*word),
            "{size:?}: {word}"
        );
        let issues = issues(&rt);
        assert!(issues.is_empty(), "{size:?}: {issues:?}");
    }
    rt.set_viewport(SIZES[0], 1.);
    settle(&mut rt);
    click(&mut rt, "help");
    assert_eq!(at(&rt), Some(5));
    click(&mut rt, "guide-skip");
    click(&mut rt, CLOSE_CARD);
    assert_eq!(button(&rt), usual());
}
