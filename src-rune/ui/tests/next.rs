//! What the next key does, after whatever somebody has done in this window: at once, one
//! frame later and two. It has to do the same as for somebody who has waited and read it
//! all, and that is looked at in the whole window and in what it keeps.
use super::keys::{ctrl, WIDE};
use super::keys::{effect, every_command, every_scene, focused, key, on, patch, walk, with};
use super::presses::{place, real, rest, right_tap, scene, show, stopped, tap};
use super::*;
use std::collections::{BTreeSet, HashSet};
use std::sync::Mutex;

/// All that this window shows and keeps, and what it has asked for. A card that is added
/// gets another number each time, so its place in the patch stands for that.
fn picture(rt: &Runtime<State>) -> BTreeSet<String> {
    let s = &rt.state;
    let (graph, input, output) = patch(s);
    let picks = (&s.picker.selected, &s.picker.input);
    // Its maps have another order each time, and this sorts them.
    let settings = serde_json::to_value(&s.settings).unwrap();
    let kept = [
        format!("dialog: {:?}", s.dialog),
        format!("menu: {}", rt.popup_menu().is_some()),
        format!("focus: {:?}", on(rt).map(|e| (e.accessible_name, e.role))),
        format!("patch: {graph}, {input}, {output}"),
        format!("chosen: {:?}, {:?}", s.editor.selected, s.editor.cable),
        format!("devices: {picks:?}"),
        format!("starts: {}, stopped: {}", s.waiting_to_start(), stopped(rt)),
        format!("copied: {:?}", s.clipboard.as_ref().map(|g| g.to_json())),
        format!("guide: {:?}", s.guide.stage),
        format!("settings: {settings}"),
    ];
    // Not where it is: some keys are numbers that are new in every window.
    let shown = now(rt).into_iter().filter_map(|e| {
        let name = e.accessible_name.or(e.label).or(e.text.clone())?;
        let off = if e.disabled { "off" } else { "on" };
        Some(format!("{} {off}: {name} {:?}", e.role, e.text))
    });
    let copied = s.clipboard.iter().flat_map(|g| &g.nodes);
    let nodes = s.editor.graph.nodes.iter().chain(copied);
    let mut ids: Vec<_> = nodes.map(|node| node.id.as_str()).enumerate().collect();
    // That of a new input can begin with the whole of another.
    ids.sort_by_key(|(_, id)| std::cmp::Reverse(id.len()));
    let named = |line: String| {
        let mut line = line;
        for (i, id) in &ids {
            line = line.replace(id, &format!("#{i}"));
        }
        // A mapping has one that is new each time as well.
        while let Some(at) = line.find("\"mb-") {
            line.replace_range(at..at + "\"mb-".len() + 32, "\"mapping");
        }
        line
    };
    kept.into_iter().chain(shown).map(named).collect()
}
/// Shows this in a window where nothing has had the keyboard. A dialog gives it back to
/// what had it before, which can be of the last scene.
fn fresh(rt: &mut Runtime<State>, stage: fn(&mut State)) {
    rt.resolve_popup(None).ok();
    rt.frame(0.016);
    rt.update(|s, tx| {
        s.dialog = Dialog::None;
        s.session.replacing = false;
        tx.blur();
    });
    rt.frame(0.016);
    show(rt, stage);
}
fn pass(rt: &mut Runtime<State>, frames: usize) {
    for _ in 0..frames {
        rt.frame(0.016);
    }
}
/// What is pasted into a field comes from the system. Until that has answered, Rune keeps
/// what is typed after it. It also says whether it has taken what is copied. Nobody else
/// does either here.
fn system_answers(rt: &mut Runtime<State>) {
    for ask in rt.take_paste_requests() {
        rt.complete_paste(ask.id, None);
    }
    if let Some(id) = rt.take_copy_request().and_then(|write| write.id()) {
        rt.complete_copy(id, Ok(()));
    }
    // A message goes by the clock on the wall, and a busy computer can take as long for a
    // few frames.
    rt.state.notice_expiry = None;
}
/// Keys that do something where the keyboard is now.
fn next(rt: &Runtime<State>) -> Vec<Key> {
    let Some(e) = on(rt) else {
        return vec![Key::Tab, Key::Enter];
    };
    match e.role {
        // It moves the card, and Enter selects it then.
        _ if e.key.as_deref().is_some_and(|k| k.starts_with("node-")) => {
            vec![Key::Right, Key::Enter]
        }
        "menuitem" => vec![Key::Down, Key::Enter],
        "textbox" | "searchbox" | "textarea" => vec![Key::Text("Q".into()), Key::Enter],
        "slider" => vec![Key::Up],
        // The board, a list and what else only scrolls.
        "group" | "region" | "document" => vec![Key::Down],
        _ => vec![Key::Enter],
    }
}
/// What a sweep has found.
#[derive(Default)]
struct Found {
    /// The keys that did something else for somebody who had not waited.
    wrong: Vec<String>,
    /// How many there were, and how many of them did something.
    keys: usize,
    acted: usize,
}
impl Found {
    fn add(&mut self, other: Self) {
        self.wrong.extend(other.wrong);
        self.keys += other.keys;
        self.acted += other.acted;
    }
    /// Does the same four times: the next key comes at once, later, and after a rest.
    fn after(
        &mut self,
        rt: &mut Runtime<State>,
        stage: fn(&mut State),
        case: &str,
        act: impl Fn(&mut Runtime<State>) -> bool,
    ) {
        self.after_with(rt, stage, case, act, next);
    }
    fn after_with(
        &mut self,
        rt: &mut Runtime<State>,
        stage: fn(&mut State),
        case: &str,
        act: impl Fn(&mut Runtime<State>) -> bool,
        next: impl Fn(&Runtime<State>) -> Vec<Key>,
    ) {
        let mut run = |frames: Option<usize>, keys: Option<&[Key]>| {
            fresh(rt, stage);
            if !act(rt) {
                return None;
            }
            system_answers(rt);
            match frames {
                Some(frames) => pass(rt, frames),
                None => rest(rt),
            }
            let keys = keys.map_or_else(|| next(rt), <[Key]>::to_vec);
            let on = focused(rt);
            let before = keys.first().filter(|_| frames.is_none());
            let before = before.map(|_| picture(rt));
            State::asked_to_write();
            for press in &keys {
                rt.key(KeyEvent {
                    key: press.clone(),
                    mods: Mods::default(),
                });
                // Somebody who is quick has them all in one.
                if frames != Some(0) {
                    rt.frame(0.016);
                }
            }
            for wait in [0.016, 0.016, 0.1] {
                system_answers(rt);
                rt.frame(wait);
            }
            let mut after = picture(rt);
            after.insert(format!("writes: {:?}", State::asked_to_write()));
            Some((keys, on, before, after))
        };
        let Some((keys, at, before, wanted)) = run(None, None) else {
            return;
        };
        self.keys += 1;
        let new = |before: BTreeSet<String>| wanted.difference(&before).count() > 1;
        self.acted += usize::from(before.is_some_and(new));
        for frames in 0..3 {
            let (_, on, _, did) = run(Some(frames), Some(&keys)).expect("the same as before");
            if did != wanted {
                let lost = wanted.difference(&did).map(|l| format!("not {l}"));
                let all = did.difference(&wanted).cloned().chain(lost).take(8);
                let some: Vec<_> = all
                    .map(|l| l.chars().take(200).collect::<String>())
                    .collect();
                let some = some.join("\n    ");
                self.wrong.push(format!(
                    "{case}, {frames} frames, on {on:?} ({at:?}), {keys:?}:\n    {some}"
                ));
            }
        }
    }
    #[track_caller]
    fn check(self, least: usize) {
        let Self { wrong, keys, acted } = self;
        println!("{acted} of {keys} did something");
        let count = wrong.len();
        assert!(wrong.is_empty(), "{count} are wrong:\n{}", wrong.join("\n"));
        assert!(acted >= least, "only {acted} of {keys} did something");
    }
}

/// Goes to each control that Tab reaches in any scene, once, and does something there.
/// `every`: only each of so many.
fn sweep(every: usize, act: impl Fn(&mut Runtime<State>) + Sync) -> Found {
    let (met, found) = (Mutex::new(HashSet::new()), Mutex::new(Found::default()));
    every_scene(|rt, name, stage, _| {
        // It records a key on a control that has no focus, which nobody can do.
        if name == "shortcut-recording" {
            return;
        }
        show(rt, stage);
        let mut stops: Vec<(String, String)> = vec![];
        for _ in 0..200 {
            key(rt, Key::Tab);
            let at = on(rt).map(|e| (e.key.unwrap_or_default(), e.path));
            let Some(at) = at.filter(|at| !stops.contains(at)) else {
                break;
            };
            stops.push(at);
        }
        let mut own = Found::default();
        for (i, (_, path)) in stops.iter().enumerate() {
            let new = {
                let mut met = met.lock().unwrap();
                met.insert(path.clone()) && met.len() % every == 0
            };
            if !new {
                continue;
            }
            let from = i.checked_sub(1).map(|i| stops[i].0.clone());
            own.after(rt, stage, &format!("{name}: {path}"), |rt| {
                if let Some(from) = from.clone() {
                    rt.update(|s, tx| s.steady.tab_to(tx, from, true));
                    rest(rt);
                }
                key(rt, Key::Tab);
                // Two can have the same key, and then it is not this one.
                if on(rt).is_none_or(|e| e.path != *path) {
                    return false;
                }
                act(rt);
                true
            });
        }
        found.lock().unwrap().add(own);
    });
    found.into_inner().unwrap()
}
/// Tab to a control, and at once what that is for.
#[test]
fn the_key_after_tab_acts_at_once() {
    sweep(12, |_| {}).check(30);
}
#[test]
#[ignore = "takes minutes: every control of every scene"]
fn the_key_after_tab_acts_at_once_everywhere() {
    sweep(1, |_| {}).check(400);
}
/// Enter on a control, and at once the next key where the keyboard is then.
#[test]
fn the_key_after_enter_acts_at_once() {
    let enter = |rt: &mut Runtime<State>| {
        rest(rt);
        key(rt, Key::Enter);
    };
    sweep(12, enter).check(30);
}
#[test]
#[ignore = "takes minutes: every control of every scene"]
fn the_key_after_enter_acts_at_once_everywhere() {
    let enter = |rt: &mut Runtime<State>| {
        rest(rt);
        key(rt, Key::Enter);
    };
    sweep(1, enter).check(350);
}

/// Every shortcut, from an effect, from a control and from nothing.
#[test]
fn the_key_after_a_shortcut_acts_at_once() {
    let met = every_command();
    let found = Mutex::new(Found::default());
    std::thread::scope(|threads| {
        for (from, part) in ["", "node-", "library"].into_iter().flat_map(|from| {
            let parts = met.chunks(met.len().div_ceil(2));
            parts.map(move |part| (from, part))
        }) {
            let found = &found;
            threads.spawn(move || {
                let mut rt = real(scene("editor"), WIDE);
                let mut own = Found::default();
                for (command, press, mods) in part {
                    let case = format!("{command:?} from {from:?}");
                    own.after(&mut rt, scene("editor"), &case, |rt| {
                        match from {
                            "" => {
                                rt.update(|_, tx| tx.blur());
                                rest(rt);
                            }
                            "node-" => {
                                let to = format!("node-{}", effect(&rt.state));
                                walk(rt, &to);
                            }
                            _ => walk(rt, from),
                        }
                        with(rt, press.clone(), *mods);
                        true
                    });
                }
                found.lock().unwrap().add(own);
            });
        }
    });
    found.into_inner().unwrap().check(60);
}

// ---- Menus ----

/// A menu of the window: where it is, and how it comes with a key and with the pointer.
struct Menu {
    scene: &'static str,
    size: (f32, f32),
    /// What it is about. A `-` at the end stands for the first whose key begins so.
    on: &'static str,
    /// It is a button. The others come with the Menu key and the secondary button.
    button: bool,
}
const fn button(scene: &'static str, size: (f32, f32), on: &'static str) -> Menu {
    Menu {
        scene,
        size,
        on,
        button: true,
    }
}
const fn context(scene: &'static str, on: &'static str) -> Menu {
    Menu {
        scene,
        size: WIDE,
        on,
        button: false,
    }
}
const SMALL: (f32, f32) = (355.33, 266.67);
const MENUS: [Menu; 18] = [
    button("editor", WIDE, "active-preset"),
    button("coach-save-named", WIDE, "active-preset"),
    button("editor", WIDE, "save-menu"),
    context("editor", "save"),
    context("editor", "blank"),
    context("editor", "node-plugin-"),
    context("editor", "node-device-input-1"),
    context("editor", "node-device-output-1"),
    context("editor", "cable-"),
    context("editor", "plugin-0"),
    context("library-blocked", "plugin-1"),
    context("editor", "status-bar"),
    button("clipped", SMALL, "strip-review"),
    button("coach-add-error", SMALL, "guide-menu"),
    context("effect", "knob-"),
    context("editor", "field-plugins"),
    button("choices", WIDE, "knob-"),
    button("choices", WIDE, "value-"),
];
/// An effect with a control that has a list, on its card and in the inspector.
fn choices(s: &mut State) {
    scene("effect")(s);
    let id = effect(s);
    let list = serde_json::json!({"schema_version": 1, "node_id": id, "plugin_generation": "5",
        "catalog_revision": 1, "patches": [
            {"id": 0, "widgetType": "Dropdown", "discreteOptions": ["Low", "Mid", "High"]}]});
    assert!(s.params.ingest(24, &list.to_string()));
}
/// How a menu ends.
#[derive(Clone, Debug)]
enum End {
    Chosen(String),
    Escape,
    Tab,
    /// A press beside it.
    Beside,
}
impl Menu {
    fn at(&self, rt: &Runtime<State>) -> Vec<String> {
        let is = |key: &str| match self.on.strip_suffix('-') {
            Some(_) => key.starts_with(self.on),
            None => key == self.on,
        };
        let all = now(rt).into_iter().filter_map(|e| e.key);
        all.filter(|k| is(k)).collect()
    }
    /// Whether it is open then.
    fn open(&self, rt: &mut Runtime<State>, keys: bool) -> bool {
        // Not every knob has a menu.
        let mut all = self.at(rt).into_iter();
        all.any(|on| self.open_at(rt, on, keys))
    }
    fn open_at(&self, rt: &mut Runtime<State>, on: String, keys: bool) -> bool {
        if keys {
            let to = on.clone();
            rt.update(|s, tx| s.steady.tab_to(tx, to, true));
            rest(rt);
            if focused(rt) != on {
                return false;
            }
            key(
                rt,
                if self.button {
                    Key::Enter
                } else {
                    Key::ContextMenu
                },
            );
        } else if self.button {
            let at = place(rt, &on);
            tap(rt, at);
        } else {
            // On a card there are controls in the middle.
            let [x, y, w, h] = get(rt, &on).visible;
            right_tap(rt, (x + w / 2., y + (h / 2.).min(8.)));
        }
        rt.popup_menu().is_some()
    }
    /// The lines of it that can be chosen.
    fn lines(rt: &Runtime<State>) -> Vec<String> {
        let line = |e: &ElementInfo| e.role == "menuitem" && !e.disabled;
        let all = now(rt).into_iter().filter(line);
        all.filter_map(|e| e.key).collect()
    }
}
impl End {
    fn come(&self, rt: &mut Runtime<State>, keys: bool, size: (f32, f32)) {
        match self {
            Self::Chosen(line) if keys => {
                for _ in 0..60 {
                    if focused(rt) == *line {
                        break;
                    }
                    key(rt, Key::Down);
                }
                assert_eq!(focused(rt), *line);
                key(rt, Key::Enter);
            }
            Self::Chosen(line) => {
                let at = place(rt, line);
                tap(rt, at);
            }
            Self::Escape => key(rt, Key::Escape),
            Self::Tab => key(rt, Key::Tab),
            Self::Beside => tap(rt, (size.0 - 3., size.1 - 3.)),
        }
    }
}
/// Every menu that the window has, opened and ended in each way, and at once the next key.
#[test]
fn the_key_after_a_menu_acts_at_once() {
    let found = Mutex::new(Found::default());
    std::thread::scope(|threads| {
        for part in 0..4 {
            let found = &found;
            threads.spawn(move || {
                let mut own = Found::default();
                for menu in MENUS.iter().skip(part).step_by(4) {
                    let stage = match menu.scene {
                        "choices" => choices,
                        name => scene(name),
                    };
                    let mut rt = real(stage, menu.size);
                    for keys in [true, false] {
                        fresh(&mut rt, stage);
                        let name = format!("{} in {}, keys: {keys}", menu.on, menu.scene);
                        if !menu.open(&mut rt, keys) {
                            // Nothing on the free floor of the board can have focus.
                            assert!(keys && ["blank", "status-bar"].contains(&menu.on), "{name}");
                            continue;
                        }
                        let lines = Menu::lines(&rt);
                        assert!(!lines.is_empty(), "{name}");
                        // The pointer goes to a line, and Enter chooses that.
                        for line in &lines {
                            let case = format!("{name}, over {line}");
                            let over = |rt: &mut Runtime<State>| {
                                assert!(menu.open(rt, keys), "{case}");
                                let at = place(rt, line);
                                rt.pointer_move(at.0, at.1);
                                rt.frame(0.016);
                                assert_eq!(focused(rt), *line, "{case}");
                                true
                            };
                            let enter = |_: &Runtime<State>| vec![Key::Enter];
                            own.after_with(&mut rt, stage, &case, over, enter);
                        }
                        let ends = lines.into_iter().map(End::Chosen);
                        let other = if keys { End::Tab } else { End::Beside };
                        for end in ends.chain([End::Escape, other]) {
                            own.after(&mut rt, stage, &format!("{name}, {end:?}"), |rt| {
                                assert!(menu.open(rt, keys), "{name}");
                                end.come(rt, keys, menu.size);
                                true
                            });
                        }
                    }
                }
                found.lock().unwrap().add(own);
            });
        }
    });
    found.into_inner().unwrap().check(100);
}

/// A name for the patch, from the menu, with keys and with the pointer.
#[test]
fn a_name_from_the_menu_is_written_at_once() {
    for (stage, menu) in [("editor", "active-preset"), ("editor", "save-menu")] {
        for how in ["keys", "pointer", "shortcut"] {
            for frames in [0, 1, 2, 12, 40] {
                let case = format!("{menu}, {how}, {frames} frames");
                let mut rt = real(scene(stage), WIDE);
                walk(&mut rt, menu);
                match how {
                    "shortcut" => with(&mut rt, Key::Command('s'), ctrl(true)),
                    "keys" => {
                        key(&mut rt, Key::Enter);
                        let chosen = End::Chosen("menu-save-as".into());
                        chosen.come(&mut rt, true, WIDE);
                    }
                    _ => {
                        let at = place(&rt, menu);
                        tap(&mut rt, at);
                        let chosen = End::Chosen("menu-save-as".into());
                        chosen.come(&mut rt, false, WIDE);
                    }
                }
                assert_eq!(rt.state.dialog, Dialog::Save, "{case}");
                pass(&mut rt, frames);
                State::asked_to_write();
                // What is in the field is selected at first, or goes on from there.
                for letter in ["R", "2"] {
                    key(&mut rt, Key::Text(letter.into()));
                }
                let name = rt.state.files.name.text.clone();
                assert!(name.ends_with("R2"), "{case}: {name}");
                key(&mut rt, Key::Enter);
                let asked = State::asked_to_write().map(|(name, _)| name);
                assert_eq!(asked, Some(name), "{case}");
            }
        }
    }
}
