//! How the dialogs look: the heads of their pages, what says that a page goes on,
//! and what the least window still shows. The scenes set up what they show.
use super::frame::{element, in_every, known, window, View, VIEWS};
use super::*;
use rune::ElementInfo;

/// The window of every finding, from the usual one to the least.
const FOUR: [View; 4] = [
    ((1280., 768.), 100),
    ((860., 560.), 100),
    ((533., 400.), 100),
    ((533., 400.), 150),
];
const LEAST: [View; 1] = [((533., 400.), 150)];

/// A window for scenes, one after the other.
fn scene(rt: &mut Runtime<State>, name: &'static str) {
    rt.update(|s, _| {
        let scale = s.settings.preferences.ui_scale;
        *s = State::default();
        s.settings.preferences.ui_scale = scale;
    });
    rt.frame(0.6);
    rt.update(move |s, _| {
        let scale = s.settings.preferences.ui_scale;
        open_scene(s, name);
        s.settings.preferences.ui_scale = scale;
    });
    rt.frame(0.016);
    rt.frame(0.6);
    rt.frame(0.6);
}
fn shown(rt: &Runtime<State>) -> Vec<ElementInfo> {
    let mut all = rt.elements();
    all.retain(|e| !e.exiting);
    all
}
fn said(rt: &Runtime<State>, words: &str) -> bool {
    let all = shown(rt);
    all.iter()
        .any(|e| e.text.as_deref().is_some_and(|text| text.contains(words)))
}
/// The text with these words, all of it in sight.
fn whole(rt: &Runtime<State>, words: &str) -> bool {
    let near = |(a, b): (&f32, f32)| (a - b).abs() < 0.6;
    shown(rt).iter().any(|e| {
        e.text.as_deref().is_some_and(|text| text.contains(words))
            && e.rect.iter().zip(e.visible).all(near)
    })
}

/// FD1. A page can end between two lines and look as if that were all.
#[test]
fn what_hides_something_shows_its_thumb_and_nothing_else_does() {
    const PAGES: [&str; 13] = [
        "preferences",
        "devices",
        "studio",
        "blocked-files",
        "account",
        "account-pro",
        "updates",
        "about",
        "shortcuts",
        "headphones",
        "asio-copy",
        "open-offline",
        "start",
    ];
    // Lists that scroll by themselves. The last one is that of the extra output.
    let lists = |key: &str| key.ends_with("-list") || key == "monitor-devices";
    in_every(&FOUR, |view| {
        let mut rt = window(view, |_| ());
        let mut seen = 0;
        for name in PAGES {
            scene(&mut rt, name);
            let all = shown(&rt);
            for area in all.iter().filter(|e| {
                e.key.as_deref().is_some_and(|key| {
                    matches!(key, "dialog-scroll" | "dialog-error") || lists(key)
                }) && e.path.contains("/dialog-")
            }) {
                let at = format!("{name} in {view:?}: {:?}", area.key);
                let inside = format!("{}/", area.path);
                let [_, top, _, high] = area.rect;
                // Whether some of it is out of sight, or is with this much `space`.
                let hides = |space: f32| {
                    all.iter().any(|e| {
                        let [_, y, _, h] = e.rect;
                        let (above, below) = (top + space, top + high - space);
                        let out = y < above - 1. || y + h > below + 1.;
                        let within = e.path.strip_prefix(&inside);
                        // What a list in the page hides has a thumb of the list.
                        let page = |path: &str| {
                            let (around, _) = path.rsplit_once('/').unwrap_or_default();
                            !around.split('/').any(lists)
                        };
                        within.is_some_and(page) && h > 0. && out
                    })
                };
                let hidden = hides(0.);
                // A list has it beside its rows, and a page at its own edge.
                let beside = area.path.rsplit_once('/').unwrap().0;
                let own = [format!("{inside}thumb"), format!("{beside}/thumb")];
                let thumb = all.iter().find(|e| own.contains(&e.path) && e.rect[2] > 0.);
                assert!(thumb.is_some() || !hidden, "{at}: no thumb");
                let Some(thumb) = thumb else {
                    continue;
                };
                // Only the space around a page can be what is hidden.
                assert!(hides(EDGE_SPACE), "{at}: a thumb for nothing");
                let [x, y, w, h] = thumb.rect;
                assert!(w == 6. && h >= 24., "{at}: {:?}", thumb.rect);
                assert!(y >= top - 0.6 && y + h <= top + high + 0.6, "{at}");
                assert!(x >= area.rect[0] + area.rect[2] - 6.6, "{at}");
                assert!(thumb.visible[2] > 0., "{at}: it cannot be seen");
                seen += 1;
            }
            // It is there at rest, and asks for nothing to stay there.
            rt.set_system_reduced_motion(true);
            rt.frame(1.);
            rt.frame(1.);
            assert!(!rt.animating(), "{name} in {view:?}");
            rt.set_system_reduced_motion(false);
        }
        assert!(seen >= 1, "{view:?}: nothing was hidden anywhere");
    });
}

/// FD4. Each page of the settings opens with its name, and goes on with what is there
/// to set, not with a sentence about it.
#[test]
fn every_page_of_the_settings_opens_with_its_head() {
    in_every(&FOUR[..3], |view| {
        let mut rt = window(view, known);
        for (dialog, head) in [
            (Dialog::Devices, "Audio device"),
            (Dialog::Preferences, "Interface"),
            (Dialog::Shortcuts, "Keyboard shortcuts"),
            (Dialog::Quarantine, "VST3 folders"),
            (Dialog::License, "License management"),
            (Dialog::Updates, "Application updates"),
            (Dialog::About, "About PatchTray"),
        ] {
            rt.update(move |s, _| s.open(dialog));
            rt.frame(0.6);
            rt.frame(0.6);
            let all = shown(&rt);
            let page = all
                .iter()
                .filter(|e| e.path.contains("dialog-scroll/") && e.text.is_some());
            let mut words = page.filter(|e| e.text.as_deref() != Some("▸"));
            let first = words.next().unwrap();
            let at = format!("{dialog:?} in {view:?}");
            assert_eq!(first.role, "heading", "{at}: {:?}", first.text);
            assert_eq!(first.text.as_deref(), Some(head), "{at}");
            let next = words.next().unwrap().text.clone().unwrap();
            assert!(!next.ends_with('.'), "{at}: {next}");
        }
    });
}

/// FD3. The folders are where the plug-ins are, above the files that are blocked.
#[test]
fn the_folders_are_on_the_page_of_the_plug_ins() {
    let mut rt = window(VIEWS[0], |s| open_scene(s, "folders"));
    rt.frame(0.6);
    let folder = rect(&rt, "folder");
    let blocked = shown(&rt)
        .into_iter()
        .find(|e| e.role == "heading" && e.text.as_deref() == Some("Blocked files"));
    assert!(blocked.unwrap().rect[1] > folder[1] + folder[3]);
    rt.update(|s, _| s.open(Dialog::Preferences));
    rt.frame(0.6);
    assert!(element(&rt, "folder").is_none());
}

/// Scene 9. The dashes go first, then the words before the title, and no letter
/// of the title. What is left of them is whole.
#[test]
fn no_title_is_cut_beside_its_dashes() {
    const ASKED: [&str; 9] = [
        "account-deactivate",
        "replace",
        "file-unreadable",
        "discard",
        "partial-save",
        "partial-edit",
        "open-offline",
        "start",
        "devices",
    ];
    in_every(&[FOUR[2], FOUR[3], ((640., 480.), 150)], |view| {
        let mut rt = window(view, |_| ());
        for name in ASKED {
            scene(&mut rt, name);
            let all = shown(&rt);
            let head = all.iter().filter(|e| {
                e.path.contains("/dialog-") && !e.path.contains("scroll") && e.text.is_some()
            });
            let at = format!("{name} in {view:?}");
            let mut titled = false;
            for e in head {
                let words = e.text.as_deref().unwrap();
                titled |= e.role == "heading";
                if e.role == "heading" || words == "————" || words.contains("//") {
                    assert!(!e.text_cut, "{at}: {words} is cut");
                    assert!((e.rect[2] - e.visible[2]).abs() < 0.6, "{at}: {words}");
                }
            }
            assert!(titled, "{at}");
        }
    });
}

/// Scene 5. The logo, the lines below it and `[ quit ]` each have their place.
#[test]
fn nothing_lies_on_anything_else_while_the_application_starts() {
    in_every(&FOUR, |view| {
        let mut rt = window(view, |_| ());
        for name in ["boot", "first-start"] {
            scene(&mut rt, name);
            let all = shown(&rt);
            let texts: Vec<_> = all
                .iter()
                .filter(|e| e.text.is_some() || e.key.as_deref() == Some("cancel-startup"))
                .filter(|e| e.opacity > 0. && e.rect[2] > 0.)
                .collect();
            for (ix, a) in texts.iter().enumerate() {
                for b in &texts[ix + 1..] {
                    if b.path.starts_with(&a.path) || a.path.starts_with(&b.path) {
                        continue;
                    }
                    let over = |i: usize| {
                        (a.rect[i] + a.rect[i + 2]).min(b.rect[i] + b.rect[i + 2])
                            - a.rect[i].max(b.rect[i])
                    };
                    assert!(
                        over(0) < 1. || over(1) < 1.,
                        "{name} in {view:?}: {:?} on {:?}",
                        a.text,
                        b.text
                    );
                }
                let least = 100. / view.1 as f32;
                let [_, y, _, h] = a.rect;
                assert!(
                    y >= 0. && y + h <= view.0 .1 * least + 0.6,
                    "{name} {view:?}"
                );
            }
        }
    });
}

/// Scenes 6 and 8, and FD1: what a question comes to is in sight in the least
/// window, and what the settings are asked for as well.
#[test]
fn the_least_window_shows_what_each_dialog_is_about() {
    in_every(&LEAST, |view| {
        let mut rt = window(view, |_| ());
        for (name, words) in [
            ("open-offline", "This stops monitoring."),
            ("start", "Your input will play through this output."),
            ("partial-save", "changes will remain unsaved."),
            ("partial-edit", "This uses the last known"),
            ("file-unreadable", "Replace overwrites the file"),
            ("account-pro", "PatchTray Pro"),
            ("account-managed-pro", "PatchTray Pro"),
            ("devices-error", "The driver did not respond."),
            ("setup-error", "The driver did not respond."),
            ("copy-error", "could not be opened"),
            ("copy-unconfirmed", "did not respond"),
            ("update-failed", "[ check failed ]"),
        ] {
            scene(&mut rt, name);
            assert!(whole(&rt, words), "{name}: {words}");
        }
        for (name, key) in [
            ("account-recover", "license-email"),
            ("account-code", "license-code"),
        ] {
            scene(&mut rt, name);
            let field = element(&rt, key).unwrap();
            let sight = field.visible;
            assert!(inside(field.rect, sight), "{name}: {sight:?}");
        }
    });
}

/// Scenes 16 and 17.
#[test]
fn a_warning_and_the_last_words_of_a_page_are_above_the_fold() {
    in_every(&FOUR[1..3], |view| {
        let mut rt = window(view, |_| ());
        scene(&mut rt, "devices-inserts");
        assert!(whole(&rt, "PATCH INSERT is off there"), "{view:?}");
        scene(&mut rt, "account-code");
        assert!(whole(&rt, "signs out your other devices."), "{view:?}");
    });
}

/// Scenes 19 and 20.
#[test]
fn an_update_says_where_it_stands() {
    let mut rt = window(VIEWS[0], |s| open_scene(s, "update-failed"));
    assert!(said(&rt, "[ check failed ]") && !said(&rt, "[ not checked ]"));
    scene(&mut rt, "update-saving");
    assert!(said(&rt, "[ saving ]"));
    assert!(!said(&rt, "Choose where"), "it still asks for a place");
}

/// FD10. The page turns, and what turns it stays under the pointer.
#[test]
fn the_pager_of_the_notices_stays_in_place() {
    in_every(&FOUR, |view| {
        let mut rt = window(view, |s| open_scene(s, "notices"));
        rt.frame(0.6);
        let places = |rt: &Runtime<State>| ["credits-prev", "credits-next"].map(|k| rect(rt, k));
        let before = places(&rt);
        assert_eq!(before[0][1], before[1][1], "{view:?}: it wraps");
        for _ in 0..3 {
            let [x, y, w, h] = before[1];
            click(&mut rt, (x + w / 2., y + h / 2.));
            rt.frame(0.6);
            assert_eq!(places(&rt), before, "{view:?}");
        }
        assert!(element(&rt, "credits-text-3").is_some(), "{view:?}");
        let name = |key: &str| element(&rt, key).unwrap().accessible_name;
        assert_eq!(name("credits-prev").as_deref(), Some("Previous page"));
        assert_eq!(name("credits-next").as_deref(), Some("Next page"));
    });
}

/// FD8. The first word of the tabs is below that of the head and above the page.
#[test]
fn the_line_of_tabs_begins_where_the_page_does() {
    let mut rt = window(VIEWS[3], known);
    rt.update(|s, _| s.open(Dialog::Preferences));
    rt.frame(0.6);
    rt.frame(0.6);
    let all = shown(&rt);
    let left = |inside: &str, words: &str| {
        let mut texts = all.iter().filter(|e| e.path.contains(inside));
        let text = texts.find(|e| e.text.as_deref() == Some(words));
        text.unwrap_or_else(|| panic!("no {words}")).rect[0]
    };
    let head = left("/dialog-Preferences/", "system //");
    let tab = left("tab-devices/", "audio");
    assert!((head - tab).abs() < 1., "{head} and {tab}");
}

/// FD36. The pane comes up as the old one did, in 150 ms from 4 below its place and
/// a little smaller, and is at rest from then on. It can be read from its first
/// frame on, which the shield counts from. A tab changes the page and not the pane,
/// so the page is there at once.
#[test]
fn a_dialog_comes_up_in_no_time_and_rests() {
    // Where the pane is drawn, and how much of it shows, each 10 ms after a click.
    let comes = |rt: &mut Runtime<State>, key: &str, pane: &str| {
        let [x, y, w, h] = rect(rt, key);
        let at = (x + w / 2., y + h / 2.);
        // The pointer is there already, so nothing lights up under it later.
        rt.pointer_move(at.0, at.1);
        rt.frame(1.);
        rt.frame(1.);
        rt.pointer_down(at.0, at.1);
        rt.pointer_up(at.0, at.1);
        let next = |_| {
            rt.frame(0.01);
            let ([_, y, w, _], pane) = rt.presented(pane).unwrap();
            let parts = ["backdrop", "dialog-scroll"].map(|key| rt.presented(key).unwrap().1);
            let shows = parts.into_iter().fold(pane, f32::min);
            (y, w, shows, rt.animating())
        };
        (0..60).map(next).collect::<Vec<_>>()
    };
    for still in [false, true] {
        let mut rt = window(VIEWS[0], known);
        rt.update(|s, _| s.dialog = Dialog::None);
        rt.set_system_reduced_motion(still);
        let seen = comes(&mut rt, "settings", "dialog-Preferences");
        assert_eq!(rt.state.dialog, Dialog::Preferences);
        let [_, y, w, _] = rect(&rt, "dialog-Preferences");
        let there = |(at, wide, shows, _): &(f32, f32, f32, bool)| {
            (at - y).abs() < 0.05 && (wide - w).abs() < 0.05 && *shows > 0.99
        };
        assert!(seen.iter().all(|at| at.2 > 0.99), "still {still}: {seen:?}");
        assert!(seen[17..].iter().all(there), "still {still}: {seen:?}");
        assert!(!seen[20..].iter().any(|at| at.3), "still {still}: {seen:?}");
        let moved = seen.iter().any(|(_, wide, ..)| w - wide > 1.);
        assert_eq!(moved, !still, "{seen:?}");
        let seen = comes(&mut rt, "tab-about", "dialog-About");
        assert!(seen.iter().all(there), "still {still}: {seen:?}");
    }
}

#[test]
fn a_reason_is_what_the_system_says_alone() {
    let denied = "could not read preset Hall: Access is denied. (os error 5)";
    assert_eq!(cause(denied), "Access is denied.");
    assert_eq!(cause("the disk is full"), "The disk is full");
}

/// FD12. The eye reads the old spelling, and a screen reader the word.
#[test]
fn the_old_spelling_is_only_drawn() {
    let (drawn, said) = spelled("Plug-ins start at -24 dB. A plug-in");
    assert_eq!(drawn, "Plugins start at -24 db. A plugin");
    let mut heard = drawn.clone();
    for (at, word) in said.into_iter().rev() {
        heard.replace_range(at, word);
    }
    assert_eq!(heard, "Plug-ins start at -24 dB. A plug-in");
}
