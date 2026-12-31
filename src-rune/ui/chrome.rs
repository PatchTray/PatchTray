use super::*;
use crate::app::guide::{Stage, Step};
use crate::levels::Direction;
use std::collections::VecDeque;
mod device_label;
pub(super) use device_label::name as device_name;

fn mark() -> El {
    let mut design = Shape::new();
    for (x, y) in [(6., 6.), (17., 6.), (6., 17.)] {
        design = design
            .line([x, y], [x, y + 0.02], 9., LineCap::Round, INK)
            .line([x, y], [x, y + 0.02], 6., LineCap::Round, SURFACE)
            .line([x, y], [x, y + 0.02], 2., LineCap::Round, INK);
    }
    canvas(
        design
            .line([17., 17.], [17., 17.02], 10., LineCap::Round, ORANGE)
            .line([17., 17.], [17., 26.], 2.6, LineCap::Round, ORANGE)
            .line([17., 17.], [17., 17.02], 3., LineCap::Round, SURFACE)
            .view_box(24., 28.),
    )
    .size(20., 23.3)
    .a11y_hidden()
}
/// Below this width the header's controls stand closer together. It is where
/// the wider gaps cost none of the parts that the smaller ones had room for.
const TIGHT: f32 = 700.;

fn window_control(key: &str, name: &str, w: f32, path: &str, f: fn(&mut Tx)) -> El {
    el().key(key.to_owned())
        .size(w, 28.)
        .focusable(true)
        .role("button")
        .label(name.to_owned())
        .help(name.to_lowercase())
        // The same word as its name.
        .description("")
        .center()
        .hover_fill(if key == "close" {
            color(0x9e2424)
        } else {
            RAISED
        })
        .press_fill(LINE)
        .on_press(move |_: &mut State, tx: &mut Tx| f(tx))
        .child(glyph(path, 14., MUTED))
}

/// What asks for a name first.
pub(super) const SAVE_AS: &str = "Save as…";
/// What saves an open preset under its own name.
pub(super) fn save_to(name: &str) -> String {
    format!("Save to {name}")
}
/// The saved presets, and what else there is to do with one. `edit` and `save` are for a
/// header with no room for the buttons that do it.
fn open_presets(s: &mut State, tx: &mut Tx, [edit, save]: [bool; 2]) {
    use crate::shortcuts::{hint, Command};
    use rune::PopupItem;
    let hint = |command| hint(&s.settings, command).unwrap_or_default();
    // The list can change while the menu is open, so a pick is a name.
    let names = s.files.presets.clone();
    let open = s.files.current.clone();
    let mut menu = menu::titled("Presets");
    for (i, name) in names.iter().enumerate() {
        let item = PopupItem::new(format!("preset-{i}"), name.clone());
        menu = menu.item(item.checked(s.files.current.as_ref() == Some(name)));
    }
    if !names.is_empty() {
        menu = menu.separator();
    }
    menu = menu.item(PopupItem::new("new", "New patch").badge(hint(Command::New)));
    if let Some(name) = open.as_ref().filter(|_| save) {
        menu = menu.item(PopupItem::new("save", save_to(name)).badge(hint(Command::Save)));
    }
    menu = menu.item(PopupItem::new("save-as", SAVE_AS).badge(hint(Command::SaveAs)));
    let edit = edit && s.files.current.is_some();
    if edit {
        menu = menu.item(PopupItem::new("rename", "Rename…"));
    }
    menu = menu.item(PopupItem::new("browse", "Manage presets…"));
    if edit {
        let delete = PopupItem::new("delete", "Delete…").destructive(true);
        menu = menu.separator().item(delete);
    }
    menu::offer(
        tx,
        menu,
        "active-preset",
        move |s: &mut State, pick, tx| match pick {
            Some("new") => s.request_document_here(None),
            // The name in the menu is the only one that this may write.
            Some("save") if s.files.current == open => s.save(),
            Some("save-as") => s.open(Dialog::Save),
            Some("rename") => rename(s),
            Some("delete") => delete(s),
            Some("browse") => {
                s.inspector = false;
                s.switch_panel(tx, |s| s.panel(Panel::Presets));
            }
            Some(id) => {
                let at = id.strip_prefix("preset-").and_then(|i| i.parse().ok());
                if let Some(name) = at.and_then(|i: usize| names.get(i)) {
                    s.request_document_here(Some(name.clone()));
                }
            }
            None => {}
        },
    );
}
/// The other ways to save, as the old header had them beside the first one.
fn open_saving(s: &mut State, tx: &mut Tx, at: impl Into<rune::PopupAnchor>) {
    use crate::shortcuts::{hint, Command};
    use rune::PopupItem;
    let hint = |command| hint(&s.settings, command).unwrap_or_default();
    // Another preset can be open by the time of the pick. The name in the menu
    // is the only one that this may write.
    let open = s.files.current.clone();
    let save = open
        .as_ref()
        .map_or_else(|| "Save…".into(), |name| save_to(name));
    let menu = menu::titled("Preset")
        .item(PopupItem::new("save", save).badge(hint(Command::Save)))
        .item(PopupItem::new("save-as", SAVE_AS).badge(hint(Command::SaveAs)));
    menu::offer(tx, menu, at, move |s: &mut State, pick, _| match pick {
        Some("save") if s.files.current == open => s.save(),
        Some("save-as") => s.open(Dialog::Save),
        _ => {}
    });
}
fn rename(s: &mut State) {
    if let Some(name) = s.files.current.clone() {
        s.files.name = TextEdit::new(name.clone());
        s.files.target = name;
        s.open(Dialog::Rename);
    }
}
fn delete(s: &mut State) {
    if let Some(name) = s.files.current.clone() {
        s.files.target = name;
        s.open(Dialog::Delete);
    }
}

/// What the button with the patch's name is called.
pub(super) fn preset_name(s: &State) -> String {
    let name = s.files.current.as_deref().unwrap_or("untitled");
    let unsaved = if s.editor.dirty { ", unsaved" } else { "" };
    format!("Preset {name}{unsaved}")
}
/// The patch's name. It opens the saved ones, as the old select did. `more` is what its
/// menu has in place of a button.
fn preset(s: &State, w: f32, more: [bool; 2]) -> El {
    let name = s.files.current.as_deref().unwrap_or("untitled");
    let unsaved = s.editor.dirty;
    row()
        .key("active-preset")
        .role("button")
        .label(preset_name(s))
        .help(format!("{name} · open a saved preset"))
        .has_popup(rune::HasPopup::Menu)
        .focusable(true)
        .h(28.)
        .w(w)
        .px(8.)
        .gap(5.)
        .center_y()
        .fill(SURFACE)
        .border(1., border_color(EDGE))
        .hover_border(if STRONG.get() { INK } else { MUTED })
        .on_press(move |s: &mut State, tx: &mut Tx| open_presets(s, tx, more))
        // Down opens a select on Windows. Here it would nudge the patch.
        .on_key(move |s: &mut State, e, tx| {
            let down = e.key == rune::Key::Down;
            if down {
                open_presets(s, tx, more);
            }
            down
        })
        .child(
            row()
                .grow(1.)
                .min_w(0.)
                .gap(3.)
                .child(
                    label(name)
                        .font(HEAD)
                        // As the old select drew it. Its name is as it was typed.
                        .text_case(TextCase::Lowercase)
                        .truncate()
                        .min_w(0.),
                )
                // By itself, so that a long name cannot push it out.
                .children(unsaved.then(|| label("*").key("unsaved")))
                .a11y_hidden(),
        )
        .child(arrowhead(Turn::Down, 12., MUTED))
}

/// A second output for headphones or a virtual cable, and what it is doing.
fn copy(
    unconfirmed: bool,
    pending: bool,
    running: bool,
    muted: bool,
) -> (&'static str, &'static str, Color) {
    if unconfirmed {
        ("check output", "M12 12 V16 M12 20 V20.5", DANGER)
    } else if pending {
        (
            "switching…",
            "M12 12 V12.5 M12 16 V16.5 M12 20 V20.5",
            ORANGE,
        )
    } else if running && muted {
        ("copy muted", "M3 3 L21 22", ORANGE)
    } else if running {
        ("copy on", "M11 16 H13 V18 H11 Z", GREEN)
    } else {
        ("extra output", "", MUTED)
    }
}
fn copy_now(s: &State) -> (&'static str, &'static str, Color) {
    let h = &s.headphones;
    copy(h.stop_unconfirmed, h.pending(), h.running(), h.muted)
}
/// What the button of the extra output reads now.
pub(super) fn copy_word(s: &State) -> &'static str {
    copy_now(s).0
}
fn extra_output(s: &State, words: bool) -> El {
    let h = &s.headphones;
    let (copy, sign, ink) = copy_now(s);
    // It always contains what the button reads.
    let description = if h.running() {
        format!(
            "Extra output · {copy} · {}",
            s.settings.preferences.native.headphone_name
        )
    } else if ink == MUTED {
        "Extra output for headphones or a virtual cable".into()
    } else {
        format!("Extra output · {copy}")
    };
    let edge = if ink == MUTED {
        border_color(LINE)
    } else {
        ink.alpha(if STRONG.get() { 1. } else { 0.55 })
    };
    control("headphones", description.clone(), |s| {
        s.open(Dialog::Headphones)
    })
    .help(description)
    .checked(h.active())
    .px(0.)
    .w(if words { boxed("extra output") } else { ICON })
    .border(1., edge)
    .child(if words {
        caption(copy, ink)
    } else {
        const HEADPHONES: &str = "M3 16 V12 A9 9 0 0 1 21 12 V16 M3 14 H8 V21 H5 Q3 21 3 19 Z M21 14 H16 V21 H19 Q21 21 21 19 Z";
        glyph(&format!("{HEADPHONES} {sign}"), 16., ink)
    })
}

/// Starts the audio, or stops it. The only filled control in the window. In a
/// very narrow one it reads a single word, and keeps its whole name.
fn run(s: &State, words: bool) -> El {
    let (cmd, brief, stop) = match s.session.status {
        Status::Live => ("stop audio", "stop", true),
        Status::Applying => ("cancel", "cancel", true),
        Status::Stopping if s.session.stop_unconfirmed() => ("retry stop", "retry", true),
        Status::Stopping => ("stopping…", "stopping…", true),
        Status::Lost => ("stop audio", "stop", true),
        Status::Stopped if s.waiting_to_start() => ("cancel", "cancel", true),
        // The start that was taken back is still on its way.
        Status::Stopped if s.started() => ("stopping…", "stopping…", true),
        Status::Stopped => ("start audio", "start", false),
    };
    let live = s.running();
    s.steady.draws_audio(stop);
    // The audio can change by itself before this is drawn again. What reads stop never
    // starts, and what reads start never stops, whatever is pressed and by what.
    let press = move |s: &mut State, tx: &mut Tx| {
        match s.steady.audio_stops(tx) {
            _ if s.audio_waits(tx) => tx.live_only(),
            true if stop => s.stop_audio(),
            false if !stop => s.start_audio(),
            // It read something else, and that has happened already.
            _ => {}
        }
    };
    let button = if stop {
        let stopping = cmd == "stopping…";
        let ink = if live { GREEN } else { MUTED };
        control("run", sentence(cmd), |_| {})
            // Its words change when the audio does. Not on the one that starts it:
            // a click that was meant to stop must never start.
            .data(steady::Does("stop"))
            .border(
                1.,
                if live {
                    GREEN.alpha(if STRONG.get() { 1. } else { 0.55 })
                } else {
                    border_color(EDGE)
                },
            )
            .child(match (words, stopping) {
                (true, _) => caption(cmd, ink),
                (false, false) => caption(brief, ink),
                // Its brackets would not fit.
                (false, true) => mono(brief).color(ink).a11y_hidden(),
            })
            .pending(stopping)
    } else {
        solid("run", if words { cmd } else { brief }, |_| {})
            .label(sentence(cmd))
            // It starts this patch.
            .data(steady::For::the(s.editor.patch))
    };
    // As wide as its longest name. It must not move away under the pointer.
    button
        .on_press(press)
        .px(0.)
        .w(boxed(if words { "retry stop" } else { "cancel" }))
}

/// What the button that starts the audio reads in a window of this width.
pub(super) fn run_word(w: f32) -> &'static str {
    if Header::fit(w).run_words {
        "start audio"
    } else {
        "start"
    }
}

/// What there is to wait for while that button would end the wait instead of starting
/// anything: as briefly as the strip has it for a small window, and in full.
pub(super) fn waits(s: &State) -> Option<(String, String)> {
    if !s.started() || s.running() {
        return None;
    }
    let Message { full, texts, .. } = message(s, false);
    Some((drawn(texts.get(1).unwrap_or(&texts[0])), full))
}

/// Whether a header of this width has the button for the extra output.
pub(super) fn has_copy(w: f32) -> bool {
    Header::fit(w).copy
}

/// The width of a button of the header that only has a sign.
const ICON: f32 = 28.;
/// The width of a bracketed button.
fn boxed(name: &str) -> f32 {
    columns(name) + columns("[  ]") + 18.
}

/// What the header shows, by the width of the window alone. None of it depends
/// on the patch or the audio, so nothing moves when their state changes.
struct Header {
    /// The gap between items, and the air at each side of a divider.
    gap: f32,
    air: f32,
    /// The widths of a control of the window and of the preset.
    key: f32,
    name: f32,
    /// The app's mark at the left, and the hairlines between the groups.
    mark: bool,
    /// Buttons that a very narrow window has no room for, and the whole name of
    /// the one that starts the audio.
    save: bool,
    copy: bool,
    run_words: bool,
    /// Words instead of signs, and what is only convenient.
    save_words: bool,
    word: bool,
    settings_words: bool,
    plan: bool,
    tray: bool,
    copy_words: bool,
    edit: bool,
    tray_words: bool,
    /// The arrow beside the button that saves, with the other ways to do it.
    save_more: bool,
}
impl Header {
    /// The sign that hides the window is a little narrower than the others. A
    /// window of 1280 pixels at 150% has room for it then.
    const TRAY: f32 = 24.;
    /// What the preset takes to show a name of an ordinary length whole, also
    /// with the star of unsaved edits.
    const NAME: f32 = 114.;
    /// The arrow beside a button, with no gap between.
    const ARROW: f32 = 24.;
    fn fit(w: f32) -> Self {
        let tight = w < TIGHT;
        let (gap, air, key) = if tight { (6., 0., 28.) } else { (8., 4., 32.) };
        let name = (w * 0.12).clamp(102., 220.);
        // Takes the width of each part from the room, until one does not fit.
        let take = |room: &mut f32, parts: &[f32]| -> Vec<bool> {
            let mut more = true;
            let all = parts.iter().map(|width| {
                more &= *room >= *width;
                if more {
                    *room -= width;
                }
                more
            });
            all.collect()
        };
        // The mark, three dividers, the preset, four signs of buttons in their
        // place, the button that starts the audio and the window's own.
        let least = 36.
            + 3. * (1. + 2. * (gap + air))
            + name
            + 3. * (ICON + gap)
            + 2. * gap
            + boxed("retry stop")
            + 3. * key
            + 12.;
        let mut room = w - least;
        let small = room < 0.;
        // What more there is room for, the most useful first.
        let more = take(
            &mut room,
            &[
                (Self::NAME - name).max(0.),
                boxed("save") - ICON,
                8. + 68.,
                boxed("settings") - ICON,
                gap + 42.,
                Self::TRAY + gap,
                boxed("extra output") - ICON,
                boxed("rename") + boxed("del") + 2. * gap,
                boxed("to tray") - Self::TRAY,
                Self::ARROW,
            ],
        );
        // Too narrow for all of that, as the smallest window is with a large
        // interface. The settings and the window's own controls always stay:
        // they are the way out of it. The menu of the preset can save too, and
        // the settings have the extra output.
        let words = boxed("retry stop") - boxed("cancel");
        let mut left = w - (8. + name + boxed("cancel") + ICON + 3. * key + 8. + 4. * gap);
        let fewer = take(&mut left, &[words, ICON + gap, ICON + gap]);
        let name = if small {
            (name + left.min(0.)).max(48.)
        } else {
            // What is over goes to the name while that is short.
            let name = if more[0] { name.max(Self::NAME) } else { name };
            name.max((name + room).min(160.))
        };
        Self {
            gap,
            air,
            key,
            name,
            mark: !small,
            run_words: !small || fewer[0],
            save: !small || fewer[1],
            copy: !small || fewer[2],
            save_words: more[1],
            word: more[2],
            settings_words: more[3],
            plan: more[4],
            tray: more[5],
            copy_words: more[6],
            edit: more[7],
            tray_words: more[8],
            save_more: more[9],
        }
    }
}

/// One row, as the app always had: the patch at the left, the engine and the
/// window at the right. What a narrow window has no room for is in the
/// panels, in the menu of the preset, or keeps a sign instead of words.
pub(super) fn title(s: &State, w: f32, h: f32) -> El {
    let fit = Header::fit(w);
    let (gap, key, edit) = (fit.gap, fit.key, fit.edit);
    let save_help = crate::shortcuts::hint(&s.settings, crate::shortcuts::Command::Save)
        .map_or_else(
            || "save preset".to_string(),
            |hint| format!("save preset · {hint}"),
        );
    let between = || fit.mark.then(|| divider().mx(fit.air));
    let mut head = row()
        .key("title-bar")
        .role("banner")
        .label("PatchTray window and audio controls")
        .w_full()
        .h(h)
        .pl(if fit.mark { 0. } else { 8. })
        .pr(if key < 32. { 4. } else { 8. })
        .gap(gap)
        .center_y()
        .fill(BG);
    if fit.mark {
        head = head.child(
            // The mark is centred over the rail.
            row()
                .h_full()
                .pl(16.)
                .gap(8.)
                .center_y()
                .window_drag()
                .child(mark())
                .children(
                    fit.word
                        .then(|| label("patchtray").a11y_value("PatchTray").font(HEAD)),
                ),
        );
    }
    if fit.plan {
        head = head.child(license(s.license.is_pro));
    }
    let more = [!edit, !fit.save];
    head = head.children(between()).child(preset(s, fit.name, more));
    if fit.save {
        let button = if fit.save_words {
            command("save", "Save preset", "save", State::save).help(save_help)
        } else {
            tool("save", "Save preset", SAVE, State::save)
                .description(save_help.clone())
                .help(save_help)
        };
        // In a narrow window this is how to get at the menu.
        head = head.child(button.on_secondary_press(|s: &mut State, at, tx| {
            open_saving(s, tx, at);
        }));
    }
    if fit.save_more {
        let arrow = control("save-menu", "More ways to save", |_| {})
            .help("more ways to save")
            .description("")
            .has_popup(rune::HasPopup::Menu)
            .px(0.)
            .w(Header::ARROW)
            // The two are one control to look at, with one hairline between.
            .ml(-gap)
            .border_sides([1., 1., 1., 0.], border_color(LINE))
            .on_press(|s: &mut State, tx: &mut Tx| open_saving(s, tx, "save-menu"))
            .child(arrowhead(Turn::Down, 12., MUTED));
        head = head.child(arrow);
    }
    if edit {
        let none = s.files.current.is_none();
        head = head
            .child(command("rename-current", "Rename preset", "rename", rename).off(none))
            .child(
                control("delete-current", "Delete preset", delete)
                    .hover_border(DANGER.alpha(if STRONG.get() { 1. } else { 0.55 }))
                    .child(caption("del", MUTED).group_color(DANGER))
                    .off(none),
            );
    }
    head = head
        .child(el().h_full().grow(1.).min_w(0.).window_drag())
        .children(fit.copy.then(|| extra_output(s, fit.copy_words)))
        .child(run(s, fit.run_words))
        .children(between())
        .child(if fit.settings_words {
            control("settings", "Settings", |s| s.open(Dialog::Preferences))
                .hover_border(ORANGE.alpha(if STRONG.get() { 1. } else { 0.55 }))
                .child(caption("settings", MUTED).group_color(ORANGE))
        } else {
            tool("settings", "Settings", PREFERENCES, |s| {
                s.open(Dialog::Preferences)
            })
        });
    if fit.tray {
        const TRAY: &str = "M12 4 V14 M8 10 L12 14 L16 10 M4 14 V20 H20 V14";
        // Without an icon in the tray the window is minimised instead, so this
        // says what is true either way.
        let help = "Audio keeps running while the window is away.";
        head = head.child(if fit.tray_words {
            command("to-tray", "Hide to tray", "to tray", State::hide_to_tray).help(help)
        } else {
            tool("to-tray", "Hide to tray", TRAY, State::hide_to_tray)
                .w(Header::TRAY)
                .help(format!("Hide to tray. {help}"))
                .description(help)
        });
    }
    head.children(between()).child(
        row()
            .gap(2.)
            .child(window_control(
                "minimize",
                "Minimize",
                key,
                "M5 12 H19",
                Tx::minimize,
            ))
            .child(window_control(
                "maximize",
                "Maximize or restore",
                key,
                "M6 6 H18 V18 H6 Z",
                Tx::toggle_maximized,
            ))
            .child(window_control(
                "close",
                "Close window",
                key,
                CLOSE,
                Tx::request_user_close,
            )),
    )
}

/// The badge beside the app's name, which opens the licence.
fn license(pro: bool) -> El {
    let (plan, ink, edge) = if pro {
        ("pro", ORANGE, border_color(ORANGE.alpha(0.6)))
    } else {
        // As quiet as the frames of the buttons. The word says what it is.
        ("free", MUTED, border_color(LINE))
    };
    let name = if pro {
        "Pro license and account"
    } else {
        "Free license and account"
    };
    control("license", name, |s| s.open(Dialog::License))
        .h(24.)
        .px(2.)
        .border(1., Color::TRANSPARENT)
        .hover_fill(Color::TRANSPARENT)
        .hover_border(Color::TRANSPARENT)
        .child(
            el().h(17.)
                .px(5.)
                .center()
                .border(1., edge)
                .group_border(if pro { ORANGE } else { INK })
                .child(tiny(plan).color(ink))
                .a11y_hidden(),
        )
}

/// The space between the strip's items. A column of its font is `COLUMN`.
const GAP: f32 = 12.;
/// Room inside a button of the strip, at each side.
const PAD: f32 = 6.;
/// The volume block: the width of its two buttons, the gap beside them, and the
/// width of the level. It is the same in every state and in every window, so
/// that nothing in it moves away under the pointer.
const VOLUME: (f32, f32, f32) = (SIGN, 2., 66.);
/// What the devices button asks for before details give way to it, before other
/// controls do, and the most it takes. The least still shows both ends of two
/// long names.
const ROUTE_ROOM: [f32; 3] = [330., 250., 428.];

/// How wide a text in the columns of the mono font is. East Asian scripts take two
/// columns for a character.
pub(super) fn columns(text: &str) -> f32 {
    let wide = |c: char| {
        if c >= '\u{1100}' && c != '…' {
            2.
        } else {
            1.
        }
    };
    text.chars().map(wide).sum::<f32>() * COLUMN
}

/// A control of the strip, which is at the window's edge. The wide ring of the
/// stronger borders only has room there right around it.
fn edged(control: El) -> El {
    if STRONG.get() {
        control.focus_ring(3., 0., Color::WHITE)
    } else {
        control
    }
}

/// How the delay through PatchTray reads.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Delay {
    /// With what the plug-ins add and what the device does.
    Full,
    Samples,
    Brief,
    /// Only in the message.
    Merged,
}
/// How the engine's state reads. It is shorter in a small window, but whole.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Word {
    Full,
    Short,
    Least,
}
/// What becomes of a warning and an update.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Flags {
    Apart,
    /// One flag for both of them.
    Merged,
    /// Only a `!` for either.
    Sign,
    /// For a stop that is not confirmed, with all else there is to say as well.
    Gone,
}
/// How close together the strip stands.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
enum Space {
    Wide,
    Tight,
    /// Without brackets too. A frame says what can be pressed.
    Bare,
    /// For the smallest window with the largest interface.
    Tiny,
}
/// What the strip shows beside its message.
#[derive(Clone, Copy, Debug)]
struct Strip {
    /// The devices by name. Otherwise the button says "devices".
    route: bool,
    delay: Delay,
    /// The version of an update, `drv:` and `fmt:`, `out` before the volume,
    /// which stands beside a meter with that name, and hairlines.
    version: bool,
    captions: bool,
    out: bool,
    rules: bool,
    /// A light for each side that clipped. Otherwise one for both.
    sides: bool,
    guide: bool,
    flags: Flags,
    word: Word,
    space: Space,
    /// Those of the state. They stay after those of the buttons.
    brackets: bool,
    /// The ways to answer the offer of the guide.
    answers: Answers,
    /// What there is of the guide where its card is not drawn.
    alone: Alone,
    /// The count of dropouts. It has its place in every window, but for the least one with
    /// the guide in the strip, an overload and a stop that nobody has confirmed.
    count: bool,
}
/// How somebody can answer the offer of the guide.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Answers {
    Both,
    /// Only what runs it, with a sign for its word.
    Run,
    /// A warning or an update is worth more than that and has the place.
    Spare,
    Gone,
}
/// The strip always has the count of the steps where the card is not drawn, and the ways
/// to pass a step and to leave the guide.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Alone {
    /// Both beside the count.
    Apart,
    /// The count opens a menu with both.
    Menu,
    /// `2/5`
    Least,
}
impl Strip {
    /// From the full design down. Each field says at which step it goes.
    fn step(route: bool, n: u8) -> Self {
        Self {
            route,
            delay: match n {
                0 => Delay::Full,
                1 => Delay::Samples,
                2..=4 => Delay::Brief,
                _ => Delay::Merged,
            },
            version: n < 1,
            captions: n < 3,
            out: n < 8,
            sides: n < 3,
            guide: n < 4,
            rules: n < 6,
            word: match n {
                0..=Self::WORDY => Word::Full,
                7..=8 => Word::Short,
                _ => Word::Least,
            },
            space: match n {
                0..=7 => Space::Wide,
                8..=10 => Space::Tight,
                11 => Space::Bare,
                _ => Space::Tiny,
            },
            flags: match n {
                0..=9 => Flags::Apart,
                10..=12 => Flags::Merged,
                13..=17 => Flags::Sign,
                _ => Flags::Gone,
            },
            brackets: n < 14,
            answers: match n {
                0..=14 => Answers::Both,
                15 => Answers::Run,
                16..=18 => Answers::Spare,
                _ => Answers::Gone,
            },
            alone: match n {
                0..=7 => Alone::Apart,
                8..=14 => Alone::Menu,
                _ => Alone::Least,
            },
            count: n < 20,
        }
    }
    /// The last step that has the names of the devices, the last one with a word
    /// for a warning and an update, and the last one of all.
    const NAMED: u8 = 8;
    const WARNED: u8 = 12;
    const LAST: u8 = 20;
    /// The last one that has the state in full.
    const WORDY: u8 = 6;
    /// The names of the devices outlast everything that is only convenient.
    /// Without them there is room for some of that again.
    fn all() -> impl Iterator<Item = (u8, Self)> {
        let named = (0..=Self::NAMED).map(|n| (n, Self::step(true, n)));
        named.chain((2..=Self::LAST).map(|n| (n, Self::step(false, n))))
    }
    fn bare(self) -> bool {
        self.space >= Space::Bare
    }
    /// Between two items.
    fn gap(self) -> f32 {
        match self.space {
            Space::Wide => GAP,
            Space::Tight | Space::Bare => GAP / 2.,
            Space::Tiny if self.flags == Flags::Gone => GAP / 8.,
            Space::Tiny => GAP / 4.,
        }
    }
    /// Inside a button, at each side.
    fn pad(self) -> f32 {
        if self.space == Space::Tiny {
            4.
        } else {
            PAD
        }
    }
    /// At each end of the strip.
    fn edge(self) -> f32 {
        match self.space {
            Space::Wide => GAP,
            Space::Tight | Space::Bare => 10.,
            Space::Tiny => 4.,
        }
    }
    /// The width of a button that reads this.
    fn button(self, text: &str) -> f32 {
        let brackets = if self.bare() { "" } else { "[  ]" };
        columns(text) + columns(brackets) + 2. * self.pad()
    }
    /// Between `drv:` and the button after it, whose margin is a part of the
    /// space that every caption has. Its frame needs some for itself.
    fn before_button(self) -> f32 {
        if STRONG.get() {
            PAD
        } else {
            COLUMN - self.pad()
        }
    }
}

/// A side of the master levels: its key, its name and where it is measured.
type Side = (&'static str, &'static str, Direction);
const SIDES: [Side; 2] = [
    ("in", "Input", Direction::Input),
    ("out", "Output", Direction::Output),
];

/// How the strip shows the levels while the sidebar does not have them.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Meters {
    /// The width of the bar of a meter, or nothing without the meters.
    bar: f32,
    /// The peak in figures beside each bar.
    figures: bool,
    /// The engine's load.
    load: bool,
    /// Both in one place, one over the other.
    stacked: bool,
    /// Also the sides that clipped, which have a reset as well.
    all: bool,
}
impl Meters {
    const NONE: Self = Self {
        bar: 0.,
        figures: false,
        load: false,
        stacked: false,
        all: false,
    };
    /// The least that still shows both levels.
    const STACKED: Self = Self {
        bar: 40.,
        stacked: true,
        all: true,
        ..Self::NONE
    };
    /// The best first, each with the most that it may shorten the format to. The
    /// level of a side that clipped matters more than how it is written.
    fn choices(c: &Contents) -> impl Iterator<Item = (Self, Brief)> {
        let (load, over) = (c.load, c.over.len());
        let kinds = [
            (64., true, true, false, Brief::Same),
            (40., true, true, false, Brief::Whole),
            (40., true, false, false, Brief::Whole),
            (40., false, false, false, Brief::Whole),
            (40., false, false, true, Brief::Whole),
            (40., false, false, false, Brief::Least),
            (40., false, false, true, Brief::Least),
        ];
        // Without a side that clipped both of these are the same. With two
        // of them the second one has nothing to show.
        let sets = [true, false].into_iter().filter(move |all| match over {
            0 => *all,
            1 => true,
            _ => *all,
        });
        sets.flat_map(move |all| {
            kinds.map(|(bar, figures, load, stacked, brief)| {
                let meters = Self {
                    bar,
                    figures,
                    load,
                    stacked,
                    all,
                };
                (meters, brief)
            })
        })
        .filter(move |(it, _)| load || !it.load)
        // One side has nothing to stand over.
        .filter(move |(it, _)| it.all || !it.stacked)
    }
    fn shows(self, c: &Contents, side: Side) -> bool {
        self.bar > 0. && (self.all || !c.over.contains(&side))
    }
    /// The name of a side, in the space that it has here.
    fn label(self, name: &str) -> f32 {
        if self.stacked {
            21.
        } else {
            columns(name)
        }
    }
    fn width(self, name: &str) -> f32 {
        let figures = if self.figures {
            PAD + columns(FIGURES)
        } else {
            0.
        };
        self.label(name) + PAD + self.bar + figures
    }
}
/// What the levels may cost the message.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Brief {
    /// Nothing, and no other part of the strip either.
    Same,
    /// Its longer way to say the same.
    Whole,
    /// All but the last thing it has to say.
    Least,
}
/// The longest figures of a meter and of the load. Their room is the same
/// whatever they read, so nothing moves with the sound.
const FIGURES: &str = "-60.0";
const LOAD: &str = "100.0%";

/// `in ▮▮▮▮ -12.0`
fn strip_meter(s: &State, meters: Meters, side: Side, clipped: bool) -> El {
    let (short, name, direction) = side;
    let level = if meters.figures {
        s.levels.master(direction)
    } else {
        s.levels.said(direction)
    };
    let level = level.map(|level| level.peak_db());
    let figures = match level {
        Some(db) if db >= -60. => format!("{db:.1}"),
        Some(_) => "-∞".into(),
        None => "—".into(),
    };
    let label = if meters.stacked { tiny } else { mono };
    row()
        // The reset beside it has the usual key then.
        .key(if clipped {
            format!("strip-level-{short}")
        } else {
            format!("meter-{short}")
        })
        .role("meter")
        .label(format!("{name} peak"))
        .range_value(f64::from(level.unwrap_or(-60.).clamp(-60., 0.)), -60., 0.)
        .a11y_value(match level {
            Some(_) => board::db_text(level),
            None => "No signal".into(),
        })
        .w(meters.width(short))
        .gap(PAD)
        .center_y()
        .shrink_by(0.)
        .child(
            label(short.to_owned())
                .color(DIM)
                .w(meters.label(short))
                .a11y_hidden(),
        )
        .child(board::meter(
            meters.bar,
            8.,
            s.levels.side(direction, board::segments(meters.bar)),
            clipped,
        ))
        .children(meters.figures.then(|| {
            mono(figures)
                .color(INK)
                .align(rune::Align::End)
                .w(columns(FIGURES))
                .a11y_hidden()
        }))
}

/// The most that the count of dropouts reads, with room to say it and without.
/// The room for it is always this wide, so the first one moves nothing.
const DROPOUTS: [&str; 2] = ["999+ xruns", "999+ xr"];
fn dropouts(count: u64, long: bool) -> String {
    match count {
        _ if long => sidebar::xruns(count),
        0..=999 => format!("{count} xr"),
        _ => DROPOUTS[1].into(),
    }
}

/// The delay from input to output, as the old strip put it.
struct Latency {
    total: String,
    samples: String,
    parts: String,
}
fn latency(s: &State) -> Option<Latency> {
    let session = &s.session;
    let total = session.total_latency().filter(|_| s.running())?;
    let rate = f64::from(session.rate);
    let plugins = 1000. * f64::from(session.plugin_latency) / rate;
    let device = session.latency.unwrap_or(total);
    Some(Latency {
        total: format!("{total:.1} ms"),
        samples: format!("({:.0} smp)", total * rate / 1000.),
        parts: format!("plg {plugins:.1} ms · hw {device:.1} ms"),
    })
}
/// The running format, complete first. A rate in kHz is exact, not rounded.
/// The delay is only here when the strip has no room to give it its own place.
fn metrics(rate: u32, buffer: u32, latency: Option<f64>) -> Vec<String> {
    let full = format!("{rate} hz @ {buffer} smp");
    let brief = format!("{} khz @ {buffer}", f64::from(rate) / 1000.);
    let Some(ms) = latency else {
        return vec![full, brief];
    };
    vec![
        format!("{full} / {ms:.1} ms"),
        format!("{brief} / {ms:.1} ms"),
        format!("{buffer} / {ms:.1} ms"),
        format!("{ms:.1} ms"),
    ]
}

/// What the strip has to say.
struct Message {
    /// For assistive technology and the tooltip, whatever the strip shows.
    full: String,
    /// Complete first, then shorter ways to say it.
    texts: Vec<String>,
    /// A name or an error, whose start is still useful when it is cut.
    open: bool,
}

/// `merged` is for a strip that does not show the delay by itself.
fn message(s: &State, merged: bool) -> Message {
    let texts: &[&str] = if s.running() {
        let session = &s.session;
        let latency = session.total_latency();
        let mut full = format!("{} Hz / {} samples", session.rate, session.buffer);
        if let Some(ms) = latency {
            full += &format!(" / {ms:.1} ms");
        }
        return Message {
            full,
            texts: metrics(session.rate, session.buffer, latency.filter(|_| merged)),
            open: false,
        };
    } else if s.session.stop_unconfirmed() {
        &[
            "Audio may still be active. Retry stop or quit PatchTray.",
            "retry stop or quit",
            "retry or quit",
        ]
    } else if s.lost() == Some(false) {
        &[
            RECONNECT_OFF,
            "automatic reconnect is off",
            "reconnect is off",
        ]
    } else if s.waiting_to_start() || s.session.status == Status::Lost {
        let device = s.settings.audio_device.as_ref();
        let device = device.map_or_else(|| String::from("device"), crate::devices::describe);
        let full = format!("waiting for {device}");
        return Message {
            texts: vec![full.clone(), "waiting for device".into(), "waiting…".into()],
            full,
            open: true,
        };
    } else if s.session.capturing {
        &["reading plug-in settings…", "reading settings…"]
    } else if s.session.status == Status::Applying {
        &["starting audio…"]
    } else if s.session.status == Status::Stopping {
        &["stopping audio…"]
    } else if s.files.pending {
        &["working on preset…", "working…"]
    } else if s.picker.scanning || s.picker.probing {
        &["checking devices…"]
    } else if let Some(error) = &s.picker.error {
        return Message {
            full: error.clone(),
            texts: vec![error.clone(), "check devices".into()],
            open: true,
        };
    } else if s.settings.audio_device.is_none() {
        &["select devices to start audio", "select devices"]
    } else {
        // The second one is what the strip gives up the guide for. The last is
        // for the smallest window with a warning and an update.
        &["ready to start", "ready to start", "ready"]
    };
    Message {
        full: texts[0].into(),
        texts: texts.iter().map(|text| String::from(*text)).collect(),
        open: false,
    }
}

/// All of the strip, where a press does nothing. The keyboard goes there from what
/// leaves the strip or the card of the guide. Tab goes on to its first control.
pub(crate) const REST: &str = "strip-rest";
/// It lies under everything in the strip, and is for the keyboard alone.
fn rest_place(w: f32, h: f32) -> El {
    ring_inside(el())
        .key(REST)
        .absolute(0., 0.)
        .size(w, h)
        .role("document")
        .label("Engine status and levels")
        .focusable(true)
        .tab_index(-1)
        .keyboard_focus_only()
}

/// What the quick guide has in the strip.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Guided {
    /// The way to it, or back to where somebody has left it.
    Rests { resumes: bool },
    /// A newcomer is asked whether to run it.
    Offered,
    /// The step that it is at, and how many there are.
    Runs(Step, usize),
}
const OFFER: &str = "new to patchtray?";
/// What stands before `guide` where it goes on from a later step.
const RESUME: &str = "resume ";

/// One item of the strip, from left to right.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Item {
    Devices,
    Rule(&'static str),
    Message,
    /// The place of the count of dropouts, which is there before the first one.
    Dropouts,
    Meter(Side),
    Stack,
    /// The reset of the overload lights, for one side by itself or for all.
    Reset(Side, bool),
    Load,
    Advice,
    Offer,
    /// A warning and an update in one.
    Review,
    Guide,
    /// The question to a newcomer, the answer to it, and the one that turns it down.
    Newcomer,
    RunGuide,
    NoGuide,
    /// The step of the guide that runs, and the way out of it.
    Step,
    ExitGuide,
    /// Without its card also the way to the next one, or all of this in one.
    PassStep,
    GuideMenu,
    Delay,
    State,
    Volume,
}

/// What the engine does, in full, short, and for the smallest window, and its
/// ink. The sidebar has it from here too, so that a state has one name.
pub(super) fn engine(s: &State) -> ([&'static str; 3], Color) {
    match s.session.status {
        Status::Live if s.session.changed => {
            (["live · edits pending", "live · edited", "edited"], ORANGE)
        }
        Status::Live => (["live"; 3], GREEN),
        Status::Applying => (["applying", "applying", "busy"], ORANGE),
        Status::Stopping if s.session.stop_unconfirmed() => (["not stopped"; 3], DANGER),
        Status::Stopping => (["stopping", "stopping", "busy"], ORANGE),
        Status::Lost => (["disconnected", "lost", "lost"], DANGER),
        Status::Stopped => (["stopped"; 3], DANGER),
    }
}

/// Everything that decides how wide the strip's items are. How many dropouts
/// there were is not here: nothing makes room for the first one.
struct Contents {
    word: [&'static str; 3],
    ink: Color,
    running: bool,
    /// The levels, the dropouts and the overload reset are here, and not in the
    /// sidebar.
    own: bool,
    /// The engine reports its load.
    load: bool,
    /// The sides whose overload reset is here.
    over: Vec<Side>,
    warned: bool,
    /// How an update reads, with its version and without.
    offer: Option<[String; 2]>,
    guide: Guided,
    /// The card of the guide is not drawn, so all of it is here.
    alone: bool,
    wait: Option<Latency>,
    /// The names of the devices, once there are some, and how wide they are.
    route: Option<(String, f32)>,
}
impl Contents {
    fn read(s: &State, faders: bool, alone: bool) -> Self {
        let (word, ink) = engine(s);
        let mut over = SIDES.to_vec();
        over.retain(|(.., side)| !faders && s.levels.clipped(*side));
        Self {
            word,
            ink,
            running: s.running(),
            own: s.running() && !faders,
            load: s.levels.stats().is_some(),
            over,
            warned: !s.insert_warnings.is_empty(),
            offer: s.updates.has_offer().then(|| {
                let brief = "update".to_owned();
                match &s.updates.step {
                    crate::updates::Step::Available(new) => {
                        [format!("update {} available", new.version), brief]
                    }
                    _ => [brief.clone(), brief],
                }
            }),
            guide: match s.guide.stage {
                Stage::Offered => Guided::Offered,
                Stage::At(step) => Guided::Runs(step, s.guide_steps()),
                Stage::Away | Stage::Complete => Guided::Rests {
                    resumes: s.resumes_guide(),
                },
            },
            alone,
            wait: latency(s),
            route: s.settings.audio_device.as_ref().map(|device| {
                let names = crate::devices::describe(device);
                let width = columns(&names);
                (names, width)
            }),
        }
    }
    fn word(&self, plan: Strip) -> &'static str {
        self.word[plan.word as usize]
    }
    /// Whether the warning, the update and both in one are there.
    fn flags(&self, plan: Strip) -> [bool; 3] {
        let (warned, offer) = (self.warned, self.offer.is_some());
        match plan.flags {
            Flags::Merged if warned && offer => [false, false, true],
            Flags::Sign => [false, false, warned || offer],
            Flags::Gone => [false; 3],
            _ => [warned, offer, false],
        }
    }
    fn review(&self, plan: Strip) -> &'static str {
        if plan.flags == Flags::Sign {
            "!"
        } else {
            "review"
        }
    }
    fn advice(&self, plan: Strip) -> &'static str {
        if plan.captions {
            "check inserts"
        } else {
            "inserts"
        }
    }
    fn offer(&self, plan: Strip) -> &str {
        self.offer
            .as_ref()
            .map_or("", |texts| &texts[usize::from(!plan.version)])
    }
    /// Whether there is a way to answer the offer of the guide, or out of the guide while
    /// its card has one as well. A stop that is not confirmed is worth more than either,
    /// and so is a warning or an update where only one more sign fits beside the offer's.
    fn guiding(&self, plan: Strip) -> bool {
        if matches!(self.guide, Guided::Rests { .. }) {
            return false;
        }
        match plan.answers {
            Answers::Both | Answers::Run => true,
            Answers::Spare => self.quiet(),
            Answers::Gone => false,
        }
    }
    /// Neither a warning nor an update.
    fn quiet(&self) -> bool {
        !self.warned && self.offer.is_none()
    }
    /// What the guide has here instead of its card.
    fn alone(&self, plan: Strip) -> Option<Alone> {
        let runs = matches!(self.guide, Guided::Runs(..));
        (runs && self.alone).then_some(plan.alone)
    }
    fn pass(plan: Strip) -> &'static str {
        if plan.captions {
            "skip step"
        } else {
            "skip"
        }
    }
    fn run_guide(plan: Strip) -> &'static str {
        if plan.answers != Answers::Both {
            "?"
        } else if plan.captions {
            "run guide"
        } else {
            "guide"
        }
    }
    /// `guide · 02/05`
    fn step(&self, plan: Strip) -> String {
        let Guided::Runs(step, all) = self.guide else {
            return String::new();
        };
        match self.alone(plan) {
            Some(Alone::Least) => format!("{}/{all}", step.number()),
            _ if plan.captions => format!("guide · {}", guide::count(step, all)),
            _ => guide::count(step, all),
        }
    }
    fn reset(&self, side: Side, both: bool) -> &'static str {
        match side.0 {
            _ if both => "clip",
            "in" => "in clip",
            _ => "out clip",
        }
    }

    /// What the strip shows, from left to right. The one list for what is drawn
    /// and for how wide it is.
    fn each(&self, plan: Strip, meters: Meters, mut add: impl FnMut(Item)) {
        let [advice, offer, review] = self.flags(plan);
        let delay = self.wait.is_some() && plan.delay != Delay::Merged;
        let mut when = |shown: bool, item: Item| {
            if shown {
                add(item);
            }
        };
        when(true, Item::Devices);
        when(plan.rules, Item::Rule("rule-driver"));
        when(true, Item::Message);
        when(self.own && plan.count, Item::Dropouts);
        when(meters.stacked, Item::Stack);
        for side in SIDES {
            let meter = !meters.stacked && meters.shows(self, side);
            when(meter, Item::Meter(side));
            let reset = plan.sides && self.over.contains(&side);
            when(reset, Item::Reset(side, false));
        }
        if let Some(first) = self.over.first() {
            when(!plan.sides, Item::Reset(*first, true));
        }
        when(meters.load, Item::Load);
        when(advice, Item::Advice);
        when(offer, Item::Offer);
        when(review, Item::Review);
        let guiding = self.guiding(plan);
        match self.guide {
            Guided::Rests { .. } => when(plan.guide, Item::Guide),
            Guided::Offered => {
                when(plan.captions, Item::Newcomer);
                when(guiding, Item::RunGuide);
                when(plan.answers == Answers::Both, Item::NoGuide);
            }
            Guided::Runs(..) => {
                let apart = self.alone(plan) == Some(Alone::Apart);
                let menu = !apart && self.alone(plan).is_some();
                when(menu, Item::GuideMenu);
                when(apart || !menu && plan.out, Item::Step);
                when(apart, Item::PassStep);
                when(apart || !menu && guiding, Item::ExitGuide);
            }
        }
        when(delay, Item::Delay);
        when(plan.rules, Item::Rule("rule-state"));
        when(true, Item::State);
        when(plan.rules, Item::Rule("rule-output"));
        when(true, Item::Volume);
    }
    fn items(&self, plan: Strip, meters: Meters) -> Vec<Item> {
        let mut all = vec![];
        self.each(plan, meters, |item| all.push(item));
        all
    }
    /// How wide an item is. For the devices and the message this is what stands
    /// before them, because they share the room that is left.
    fn size(&self, item: Item, plan: Strip, meters: Meters, long: bool) -> f32 {
        match item {
            // The button's own margin stands in for a caption.
            Item::Devices if !plan.captions => -plan.pad(),
            Item::Devices => columns("drv:") + plan.before_button(),
            Item::Message if self.running && plan.captions => columns("fmt: "),
            Item::Message => 0.,
            Item::Rule(_) => 1.,
            Item::Dropouts => plan.button(DROPOUTS[usize::from(!long)]),
            Item::Meter((name, ..)) => meters.width(name),
            Item::Stack => meters.width("out"),
            Item::Reset(side, both) => plan.button(self.reset(side, both)),
            Item::Load => columns("cpu: ") + columns(LOAD),
            Item::Advice => plan.button(self.advice(plan)),
            Item::Offer => plan.button(self.offer(plan)),
            // A sign by itself is too small to hit.
            Item::Review => plan.button(self.review(plan)).max(24.),
            // The word before it takes what the rest of the strip leaves.
            Item::Guide => plan.button("guide"),
            Item::Newcomer => columns(OFFER),
            Item::RunGuide => plan.button(Self::run_guide(plan)).max(24.),
            Item::NoGuide => plan.button("×").max(24.),
            Item::Step => columns(&self.step(plan)),
            Item::ExitGuide => plan.button("exit"),
            Item::PassStep => plan.button(Self::pass(plan)),
            Item::GuideMenu => plan.button(&self.step(plan)),
            Item::Delay => self.wait.as_ref().map_or(0., |wait| {
                let of = |parts: &[&str]| -> f32 {
                    let all: f32 = parts.iter().map(|part| columns(part) + COLUMN).sum();
                    all - COLUMN
                };
                let (total, samples) = (wait.total.as_str(), wait.samples.as_str());
                match plan.delay {
                    Delay::Full => of(&["rtl:", total, samples, &wait.parts]),
                    Delay::Samples => of(&["rtl:", total, samples]),
                    _ => of(&["rtl:", total]),
                }
            }),
            Item::State => {
                let brackets = if plan.brackets { "[  ]" } else { "" };
                columns(self.word(plan)) + columns(brackets)
            }
            Item::Volume => {
                let (key, gap, value) = VOLUME;
                columns(if plan.out { "out " } else { "" }) + 2. * (key + gap) + value
            }
        }
    }
    /// The width of the whole strip but for the devices and the message.
    fn around(&self, plan: Strip, meters: Meters, long: bool) -> f32 {
        // One gap less than there are items.
        let mut all = 2. * plan.edge() - plan.gap();
        self.each(plan, meters, |item| {
            all += self.size(item, plan, meters, long) + plan.gap();
        });
        all
    }
    /// The devices button with its names whole, if it has some.
    fn whole(&self, plan: Strip) -> Option<f32> {
        let (_, width) = self.route.as_ref().filter(|_| plan.route)?;
        Some(width + 2. * plan.pad())
    }
    /// What the devices button reads without names.
    fn choose(&self, plan: Strip) -> &'static str {
        if self.route.is_none() && plan.rules {
            "choose devices"
        } else if matches!(plan.flags, Flags::Sign | Flags::Gone) {
            // What it gives up is for the sign of a warning.
            "dev"
        } else {
            "devices"
        }
    }
    /// The least the devices button can do with, at this step.
    fn least(&self, n: u8, plan: Strip) -> f32 {
        match self.whole(plan) {
            Some(whole) => whole.min(ROUTE_ROOM[usize::from(n > 1)]),
            None => columns(self.choose(plan)) + 2. * plan.pad(),
        }
    }
    /// The most that it takes.
    fn most(&self, n: u8, plan: Strip) -> f32 {
        let whole = self.whole(plan);
        whole.map_or_else(|| self.least(n, plan), |whole| whole.min(ROUTE_ROOM[2]))
    }
}

/// What the strip shows in a window of one width.
#[derive(Clone, Copy, Debug)]
struct Layout {
    plan: Strip,
    meters: Meters,
    /// The count of dropouts says `xruns`, and not `xr`.
    long: bool,
    /// The way back to the guide says `resume guide`, and not `guide`.
    resume: bool,
    /// Which of the message's texts, or none of them.
    text: Option<usize>,
    /// The most that the devices button takes.
    devices: f32,
}
/// The strip without the levels, and the step that it is at. `said` is the
/// message without the delay, and with it.
fn plain_layout(c: &Contents, said: &[Message; 2], w: f32) -> (u8, Layout) {
    const ANY: usize = usize::MAX;
    let say = |plan: Strip| &said[usize::from(plan.delay == Delay::Merged)];
    // Every step, with the room that it leaves to the message.
    let steps: Vec<(u8, Strip, f32)> = Strip::all()
        .map(|(n, at)| {
            let room = w - c.around(at, Meters::NONE, false) - c.least(n, at);
            (n, at, room)
        })
        .collect();
    // The names never push the levels out of the strip.
    let levels = |at: Strip| {
        if c.own && at.route {
            Meters::STACKED.width("out") + at.gap()
        } else {
            0.
        }
    };
    // Each time: which text must fit, whether only a strip with the names of the
    // devices will do, and the last step to try. The delay gives up its details
    // for the complete text. A strip with room for the second text, which is
    // complete but brief, is better than one that only fits the last. While
    // audio runs the names come before the format, as the count of dropouts has
    // a place here too. Then the text goes, and a warning or an update last.
    let tries: &[(Option<usize>, bool, u8)] = if c.running {
        &[
            (Some(0), false, 1),
            (Some(1), true, Strip::NAMED),
            (Some(ANY), true, Strip::NAMED),
            (Some(1), false, Strip::NAMED),
            (Some(ANY), false, Strip::WARNED),
            (None, false, Strip::WARNED),
            (None, false, Strip::LAST),
        ]
    } else {
        &[
            (Some(0), false, 1),
            (Some(1), false, Strip::NAMED - 1),
            (Some(ANY), false, Strip::WARNED),
            (None, false, Strip::WARNED),
            (None, false, Strip::LAST),
        ]
    };
    let (n, plan, room) = tries
        .iter()
        .find_map(|(text, named, last)| {
            let mut steps = steps.iter();
            steps.find(|(n, at, room)| {
                let texts = &say(*at).texts;
                n <= last
                    && (at.route || !named)
                    && *room - levels(*at)
                        >= text.map_or(0., |i| columns(&texts[i.min(texts.len() - 1)]))
            })
        })
        .copied()
        .unwrap_or(steps[steps.len() - 1]);

    let Message { texts, open, .. } = say(plan);
    let (least, most) = (c.least(n, plan), c.most(n, plan));
    let free = room + least;
    let first = |room: f32, count: usize| {
        let mut texts = texts.iter().take(count);
        texts.position(|text| columns(text) <= room)
    };
    let text = if *open && room >= 240. {
        // Cut at its end, where there is no room for all of it.
        Some(0)
    } else {
        // Whole names come before a longer way to write the format. Names that
        // are cut anyway only do so while the text stays complete.
        let names = c.whole(plan).filter(|_| c.running);
        let count = if names == Some(most) { ANY } else { 2 };
        names
            .and_then(|_| first(free - most, count))
            .or_else(|| first(room, ANY))
    };
    // The devices take what the message leaves.
    let said = text.map_or(0., |i| columns(&texts[i]).min(room));
    let layout = Layout {
        plan,
        meters: Meters::NONE,
        long: false,
        resume: false,
        text,
        devices: (free - said).max(least).min(most),
    };
    (n, layout)
}
fn lay_out(c: &Contents, said: &[Message; 2], w: f32) -> Layout {
    let say = |plan: Strip| &said[usize::from(plan.delay == Delay::Merged)];
    let (n, base) = plain_layout(c, said, w);
    let (plan, text) = (base.plan, base.text);
    // The levels only take what is convenient: the guide, the details of the
    // delay and the longer ways to write the format. The state, the devices, a
    // warning and an update stay as they are without them.
    // Side by side only from the width where that has room beside whole names and
    // the state in full. Below it each part that goes would leave room for that
    // again, and the levels would change places back and forth while the window
    // gets narrower.
    let apart = {
        let at = Strip::step(true, Strip::WORDY);
        let texts = &say(at).texts;
        let brief = columns(&texts[1.min(texts.len() - 1)]);
        let pair = Meters {
            stacked: false,
            ..Meters::STACKED
        };
        w >= c.around(at, pair, false) + c.most(Strip::WORDY, at) + brief
    };
    let levels = |(meters, brief): (Meters, Brief)| {
        if meters.all && !meters.stacked && !apart {
            return None;
        }
        let same = |at: Strip| {
            at.route == plan.route
                && c.word(at) == c.word(plan)
                && at.bare() == plan.bare()
                && at.brackets == plan.brackets
                && c.guiding(at) == c.guiding(plan)
                && c.alone(at) == c.alone(plan)
                && c.review(at) == c.review(plan)
                && c.flags(at) == c.flags(plan)
                && (at.space <= Space::Tight || at.space == plan.space)
                // The name of the volume only goes where both levels need its room,
                // and not for the load or for figures.
                && (at.out == plan.out || meters.stacked || !meters.all)
        };
        let mut steps = Strip::all().filter(|(m, at)| match brief {
            Brief::Same => *m == n && at.route == plan.route,
            _ => *m >= n && same(*at),
        });
        steps.find_map(|(m, at)| {
            let texts = &say(at).texts;
            let last = match brief {
                Brief::Same => text?,
                Brief::Whole => text?.max(1),
                Brief::Least => texts.len() - 1,
            };
            let fit = |devices: f32| {
                let room = w - c.around(at, meters, false) - devices;
                let mut texts = texts.iter().take(last + 1);
                let text = texts.position(|text| columns(text) <= room)?;
                Some(Layout {
                    plan: at,
                    meters,
                    text: Some(text),
                    devices,
                    ..base
                })
            };
            // Whole names come before a longer way to write the format here too.
            let whole = c.whole(at).filter(|all| *all <= ROUTE_ROOM[2]);
            let names = c.most(m, at).min(base.devices);
            whole.and_then(&fit).or_else(|| fit(names))
        })
    };
    let mut found = (c.own && text.is_some())
        .then(|| Meters::choices(c).find_map(levels))
        .flatten()
        .unwrap_or(base);
    // What is left is for the word of the dropouts, and then for the names. It
    // does not go by the count, so that nothing moves with it.
    let texts = &say(found.plan).texts;
    let long = |text: Option<usize>| text.map_or(0., |i| columns(&texts[i]));
    // Both ways on from a step of the guide are beside its count wherever that has room.
    // That comes before a longer way to write the format, though not before all of it, and
    // before more of long names than they need.
    let brief = found.text.map(|i| i.max(texts.len().saturating_sub(2)));
    let least = c.least(n, found.plan).min(found.devices);
    let mut better = [
        (Alone::Apart, found.text),
        (Alone::Apart, brief),
        (Alone::Menu, found.text),
    ]
    .into_iter()
    .map(|(alone, text)| {
        let plan = Strip {
            alone,
            ..found.plan
        };
        let room = w - c.around(plan, found.meters, false) - long(text);
        (plan, text, room)
    });
    let better = better.find(|(plan, _, room)| c.alone(*plan).is_some() && *room >= least);
    if let Some((plan, text, room)) = better {
        (found.plan, found.text) = (plan, text);
        found.devices = found.devices.min(room);
    }
    let said = long(found.text);
    let rest = |long: bool| w - c.around(found.plan, found.meters, long) - said;
    let long = c.own && rest(true) >= found.devices;
    let most = c.most(n, found.plan);
    let devices = rest(long).min(most).max(found.devices);
    (found.long, found.devices) = (long, devices);
    found.resume = c.guide == Guided::Rests { resumes: true }
        && found.plan.guide
        && rest(long) - devices >= columns(RESUME);
    found
}

/// The strip under the patch: the device and its format at the left, the
/// delay and the engine's state at the right. `faders` says that the master
/// levels are in sight in the sidebar, which then also has the overload lights
/// and the count of dropouts. Otherwise they are here, as far as there is room.
/// The dropouts always have theirs. `alone` says that the guide is only here.
pub(super) fn status(s: &State, w: f32, h: f32, faders: bool, alone: bool) -> El {
    let c = Contents::read(s, faders, alone);
    let said = [false, true].map(|merged| message(s, merged));
    let at = lay_out(&c, &said, w);
    let plan = at.plan;
    let strip = row()
        .key("status-bar")
        .role("region")
        .label("Engine status and levels")
        .w_full()
        .h(h)
        .px(plan.edge())
        .gap(plan.gap())
        .center_y()
        .fill(BG)
        .on_secondary_press(|_: &mut State, at, tx| device_menu(tx, at))
        .child(rest_place(w, h));
    let message = &said[usize::from(plan.delay == Delay::Merged)];
    let items = c.items(plan, at.meters);
    strip.children(
        items
            .into_iter()
            .map(|item| draw(s, &c, &at, message, item)),
    )
}
/// What the old strip had under the secondary button, and the devices.
fn device_menu(tx: &mut Tx, at: rune::PointerPress) {
    use rune::PopupItem;
    let menu = menu::titled("Device status")
        .item(PopupItem::new("devices", "Audio devices…"))
        .item(PopupItem::new("settings", "Open settings"));
    menu::offer(tx, menu, at, |s: &mut State, pick, _| match pick {
        Some("devices") => s.open(Dialog::Devices),
        Some("settings") => s.open(Dialog::Preferences),
        _ => {}
    });
}
/// A warning and an update share one flag where there is no room for both.
fn open_review(s: &mut State, tx: &mut Tx) {
    use rune::PopupItem;
    let update = match &s.updates.step {
        crate::updates::Step::Available(new) => format!("Update {} available…", new.version),
        _ => "Update…".into(),
    };
    let menu = menu::titled("Review")
        .item(PopupItem::new("inserts", "Check inserts…"))
        .item(PopupItem::new("update", update));
    menu::offer(
        tx,
        menu,
        "strip-review",
        |s: &mut State, pick, _| match pick {
            Some("inserts") => s.open(Dialog::Devices),
            Some("update") => s.open(Dialog::Updates),
            _ => {}
        },
    );
}

/// Starts the guide, or goes on with it, and brings the keyboard to it.
fn run_guide(s: &mut State, tx: &mut Tx) {
    s.run_guide();
    guide::bring(s, tx, tx.by_keys());
}
/// Brings the keyboard to the strip, where a press does nothing.
fn rest(tx: &mut Tx) {
    tx.focus(REST, tx.by_keys());
}
/// Ends it, or its offer. The button for that goes away.
fn leave_guide(s: &mut State, tx: &mut Tx) {
    s.leave_guide(tx);
    rest(tx);
}
/// The next step can have room for its card, and this goes away.
fn pass_step(s: &mut State, tx: &mut Tx) {
    s.skip_step();
    rest(tx);
}
/// Both ways on, where the strip has no room for them beside each other.
fn guide_menu(step: Step, tx: &mut Tx) {
    use rune::PopupItem;
    let menu = menu::titled(format!("Guide: {}", step.title()))
        .item(PopupItem::new("skip", "Skip step"))
        .item(PopupItem::new("exit", "Exit guide"));
    menu::offer(tx, menu, "guide-menu", move |s: &mut State, pick, tx| {
        match pick {
            // It is about the step that it was opened at.
            Some("skip") if s.guide.stage == Stage::At(step) => pass_step(s, tx),
            Some("exit") => leave_guide(s, tx),
            _ => {}
        }
    });
}

fn draw(s: &State, c: &Contents, at: &Layout, message: &Message, item: Item) -> El {
    let (plan, meters) = (at.plan, at.meters);
    let caption = |text: &str, shown: bool| shown.then(|| mono(text).color(DIM).a11y_hidden());
    // Bracketed text without a box, as everything in the old strip. In the
    // smallest window it is the other way around.
    let command = |key: &str, name: &str, text: &str, ink: Color| {
        // Each of these can go away by itself. The next control would have the keyboard
        // then, which can be the one of the output's level.
        let button = edged(control(key, name, |_| {}))
            .focus_return(REST)
            .h(24.)
            .px(plan.pad())
            .shrink_by(0.);
        if plan.bare() {
            let edge = ink.alpha(if STRONG.get() { 1. } else { 0.6 });
            let text = mono(text.to_lowercase()).color(ink).a11y_hidden();
            button.border(1., edge).child(text)
        } else {
            let button = button.border(1., Color::TRANSPARENT);
            button.child(self::caption(text, ink))
        }
    };
    // A button that goes away when it is pressed.
    let clearing = |button: El, act: fn(&mut State)| {
        button.on_press(move |s: &mut State, tx: &mut Tx| {
            act(s);
            rest(tx);
        })
    };
    match item {
        Item::Rule(key) => divider().key(key),
        Item::Devices => {
            let device = s.settings.audio_device.as_ref();
            let route = match &c.route {
                Some((names, _)) => names.clone(),
                None => "Choose audio devices".into(),
            };
            let name = match device {
                Some(_) => format!("Devices: {route}"),
                None => "Choose devices".into(),
            };
            // The names alone do not say that other programs hear this.
            let purpose = device.and_then(|device| {
                let rows = &s.picker.catalog.descriptors;
                crate::devices::virtual_cable::purpose(rows, device)
            });
            let button = control("devices", name, |s| s.open(Dialog::Devices));
            let button = match purpose {
                Some(purpose) => button
                    .help(format!("{route}. {purpose}"))
                    .description(purpose),
                None => button.help(route),
            };
            // It reaches the edge of the smallest window.
            let button = if plan.space == Space::Tiny {
                ring_inside(button)
            } else {
                edged(button)
            };
            // F6 goes to the first control, and not to the strip around it.
            let button = button.landmark_entry();
            row()
                .key("strip-route")
                .gap(plan.before_button())
                .center_y()
                .shrink_by(0.)
                // The button's own margin stands in for a caption.
                .ml(if plan.captions { 0. } else { -plan.pad() })
                .children(caption("drv:", plan.captions))
                .child(
                    button
                        .h(24.)
                        .px(plan.pad())
                        .max_w(at.devices)
                        // It has no brackets. The frame says what it is.
                        .border(
                            1.,
                            if STRONG.get() {
                                MUTED
                            } else {
                                Color::TRANSPARENT
                            },
                        )
                        .child(
                            match device {
                                Some(device) if plan.route => device_label::caption(device),
                                Some(_) => mono(c.choose(plan)).color(INK),
                                None => mono(c.choose(plan)).color(ORANGE),
                            }
                            .a11y_hidden(),
                        ),
                )
        }
        Item::Message => {
            // Without room for any of its texts the state is still there, and
            // the tooltip and the name still have all of it. A few characters
            // and an ellipsis would be worse than nothing.
            let shown = at.text.map(|i| drawn(&message.texts[i]));
            let whole = at.text == Some(0);
            let full = message.full.clone();
            let text = mono(shown.unwrap_or_default())
                .key("status-message")
                .a11y_value(sentence(&full))
                // Its tooltip has the same words.
                .description("")
                .text_case(TextCase::Lowercase)
                .color(if c.running { INK } else { MUTED })
                .grow(1.)
                .min_w(0.)
                .truncate();
            row()
                .key("strip-format")
                .gap(COLUMN)
                .center_y()
                .grow(1.)
                .min_w(0.)
                .children(caption("fmt:", plan.captions && c.running))
                .child(if whole {
                    text.help_when_truncated(drawn(&full))
                } else {
                    text.help(drawn(&full))
                })
        }
        Item::Dropouts => {
            let count = s.levels.dropouts();
            let flag = (count > 0).then(|| {
                // What it shows is always the start of its name.
                let name = format!("{}. Clear the dropout count", sidebar::xruns(count));
                let flag = command("xruns", &name, &dropouts(count, at.long), DANGER)
                    .data(steady::Measures);
                clearing(flag, |s| s.levels.clear_dropouts()).help("Clear the count of dropouts")
            });
            // Its right side stays where it is while the count grows.
            row()
                .key("strip-xruns")
                .w(c.size(item, plan, meters, at.long))
                .h(24.)
                .shrink_by(0.)
                .center_y()
                .justify_end()
                .children(flag)
        }
        Item::Meter(side) => strip_meter(s, meters, side, c.over.contains(&side)),
        Item::Stack => {
            let meter = |side: Side| strip_meter(s, meters, side, c.over.contains(&side));
            col()
                .key("strip-meters")
                .shrink_by(0.)
                .children(SIDES.map(meter))
        }
        Item::Reset(side, both) => {
            let text = c.reset(side, both);
            let named = match (both, c.over.len()) {
                (true, 2) => "Input and output",
                _ => side.1,
            };
            let mut name = format!("{named} clipped. Clear overload indicators");
            // `in clip` is not in `Input clipped`, so what it shows comes first.
            if !both {
                name = format!("{}: {name}", sentence(text));
            }
            let reset = command(&format!("meter-{}", side.0), &name, text, DANGER);
            clearing(reset, |s| s.levels.clear_clipped()).border(1., DANGER)
        }
        Item::Load => {
            let load = s.levels.stats().map_or(0., |stats| stats.cpu_load);
            let load = format!("{:.1}%", load * 100.);
            row()
                .key("strip-load")
                .role("group")
                .label(format!("Engine load {load}"))
                .gap(COLUMN)
                .center_y()
                .shrink_by(0.)
                .child(mono("cpu:").color(DIM).a11y_hidden())
                .child(mono(load).color(INK).w(columns(LOAD)).a11y_hidden())
        }
        Item::Advice => {
            let name = "Check inserts. Review VoiceMeeter Insert warnings";
            command("insert-advice", name, c.advice(plan), ORANGE)
                .on_press(|s: &mut State| s.open(Dialog::Devices))
        }
        Item::Offer => {
            let name = match &s.updates.step {
                crate::updates::Step::Available(new) => {
                    format!("Update {} available. Review it", new.version)
                }
                _ => "Update. Review the PatchTray update".into(),
            };
            command("available-update", &name, c.offer(plan), ORANGE)
                .on_press(|s: &mut State| s.open(Dialog::Updates))
                .help("View release notes and download options")
        }
        Item::Review => {
            let word = c.review(plan);
            let (name, help) = match (c.warned, c.offer.is_some()) {
                (true, false) => ("Check inserts. Review the warning", "Check inserts"),
                (false, _) => ("Update. Review the PatchTray update", "Update"),
                _ => (
                    "Review. Check inserts, and an update is available",
                    "An insert to check, and an update",
                ),
            };
            let flag = command("strip-review", name, word, ORANGE)
                .min_w(24.)
                .help(help);
            match (c.warned, c.offer.is_some()) {
                (true, false) => flag.on_press(|s: &mut State| s.open(Dialog::Devices)),
                (false, _) => flag.on_press(|s: &mut State| s.open(Dialog::Updates)),
                _ => flag.has_popup(rune::HasPopup::Menu).on_press(open_review),
            }
        }
        Item::Guide => {
            let resumes = c.guide == Guided::Rests { resumes: true };
            let name = if resumes {
                "Resume guide"
            } else {
                "Quick guide"
            };
            let word = if at.resume {
                [RESUME, "guide"].concat()
            } else {
                "guide".into()
            };
            command("help", name, &word, MUTED).on_press(run_guide)
        }
        Item::Newcomer => mono(OFFER)
            .key("guide-offer")
            .a11y_value("New to PatchTray?")
            .color(MUTED)
            .shrink_by(0.),
        Item::RunGuide => {
            let word = Contents::run_guide(plan);
            let run = command("guide-run", "Run guide", word, ORANGE).min_w(24.);
            // The offer is announced with this, because without it nobody could answer, and
            // nobody can while something lies over it.
            let asks = s.offer_in_reach().then(|| {
                let asks = el().key("guide-asks").absolute(0., 0.).size(0., 0.);
                asks.a11y_hidden().on_mount(State::tell_offer)
            });
            run.on_press(run_guide).children(asks)
        }
        Item::NoGuide => command("guide-dismiss", "Dismiss the guide", "×", MUTED)
            .min_w(24.)
            .help("dismiss the guide")
            .description("")
            .on_press(leave_guide),
        Item::Step => {
            let text = mono(c.step(plan)).key("guide-count").color(ORANGE);
            text.shrink_by(0.).a11y_hidden()
        }
        Item::ExitGuide => {
            command("guide-leave", "Exit the guide", "exit", MUTED).on_press(leave_guide)
        }
        Item::PassStep => command("guide-pass", "Skip the step", Contents::pass(plan), ORANGE)
            .data(steady::Once)
            .data(steady::For::the(c.step(plan)))
            .on_press(pass_step),
        Item::GuideMenu => {
            let Guided::Runs(step, _) = c.guide else {
                return el();
            };
            // What it shows is the start of its name, and what the step is about the end.
            let word = c.step(plan);
            let name = format!("{word}. {}", guide::name(s, step));
            command("guide-menu", &name, &word, ORANGE)
                .help(format!("guide: {}", step.title()))
                .description("")
                .has_popup(rune::HasPopup::Menu)
                .on_press(move |_: &mut State, tx: &mut Tx| guide_menu(step, tx))
        }
        Item::Delay => {
            let Some(wait) = &c.wait else {
                return el();
            };
            let samples = plan.delay != Delay::Brief;
            let parts = plan.delay == Delay::Full;
            let (total, made) = (wait.total.clone(), wait.parts.clone());
            let of = made.replace("plg", "Plug-ins").replace("hw", "device");
            let about = format!("Delay from input to output {total}. {of}");
            let delay = row()
                .key("delay")
                .role("status")
                .label(about.clone())
                .gap(COLUMN)
                .center_y()
                .shrink_by(0.)
                .child(mono("rtl:").color(DIM).a11y_hidden())
                .child(mono(total).color(INK).a11y_hidden())
                .children(samples.then(|| mono(wait.samples.clone()).color(INK).a11y_hidden()))
                .children(parts.then(|| mono(made).color(DIM).a11y_hidden()));
            if parts {
                delay
            } else {
                // The same words as its name.
                delay.help(drawn(&about)).description("")
            }
        }
        Item::State => {
            let word = c.word(plan);
            let word = if plan.brackets {
                format!("[ {word} ]")
            } else {
                word.into()
            };
            mono(word)
                .key("engine-state")
                .label(sentence(c.word[0]))
                .color(c.ink)
                .shrink_by(0.)
                .role("status")
        }
        Item::Volume => {
            let (key, gap, value) = VOLUME;
            let level = s.session.output_gain;
            let step = |id: &str, name: &str, path: &str, by: f64, end: bool| {
                let press = move |s: &mut State| Gain::Output.press(s, by);
                edged(tool(id, name, path, press))
                    .size(key, 24.)
                    .pending(end)
            };
            row()
                .key("master-output")
                .center_y()
                .gap(gap)
                .shrink_by(0.)
                .children(caption("out", plan.out).map(|text| text.mr(COLUMN - gap)))
                .child(step(
                    "volume-down",
                    "Lower master output by one decibel",
                    MINUS,
                    -1.,
                    level <= -60.,
                ))
                .child(edged(gain_readout("master-level", false, level)).size(value, 24.))
                .child(step(
                    "volume-up",
                    "Raise master output by one decibel",
                    PLUS,
                    1.,
                    level >= 12.,
                ))
        }
    }
}
pub(super) fn gain_readout(key: &str, input: bool, value: f64) -> El {
    Gain::master(input).readout(key, value)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Gain {
    Input,
    Output,
    Copy,
}

/// The most that a level rises within `SPAN` seconds, in dB, whatever asks for
/// it: keys, a value from assistive technology, or the pointer, however often it
/// reports. A new route starts low, and a single slip must not undo that.
/// Anything may turn a level down at once.
const RISE: f64 = 3.;
const SPAN: f64 = 0.1;

/// What keeps each level from rising faster than that.
#[derive(Default)]
pub(crate) struct Rises {
    /// For each level, those it had within the last `SPAN` before it rose, and
    /// until when. Both go up from one to the next, so the first one counts.
    before: [VecDeque<(f64, f64)>; 3],
    grip: Option<Grip>,
    /// Where a level is going by itself: after a switch of the route, or once the
    /// copy is heard again that was turned up in silence.
    climbs: [Option<f64>; 3],
    /// Where a person has turned a level down to while a switch was on its way.
    /// Once that is over, the level does not go up from there by itself.
    held: [Option<f64>; 3],
    /// All levels as the engine has them from a time on, and which of them can be
    /// heard, for the tests.
    #[cfg(test)]
    pub(crate) told: Vec<(f64, [f64; 3], [bool; 3])>,
}
/// A level whose control the pointer holds.
struct Grip {
    gain: Gain,
    /// Where it was when the pointer went down, and where the pointer counts
    /// from. They differ once something else has set the level meanwhile.
    start: f64,
    from: f64,
    /// What this drag last left it at, and where the pointer wants it.
    left: f64,
    target: f64,
}
impl Rises {
    /// Where a level is going by itself, or else where it is.
    pub(crate) fn heading(&self, gain: Gain, level: f64) -> f64 {
        self.climbs[gain as usize].unwrap_or(level)
    }
    /// Sends a level on its way (see `follow_levels`), or lets it stay.
    pub(crate) fn climb(&mut self, gain: Gain, to: Option<f64>) {
        self.climbs[gain as usize] = to;
    }
    /// A switch of the route begins. Nobody has turned anything down during it.
    pub(crate) fn switching(&mut self) {
        self.held = [None; 3];
    }
    /// A person has turned a level down to here during a switch.
    pub(crate) fn hold(&mut self, gain: Gain, level: f64) {
        self.held[gain as usize] = Some(level);
    }
    /// The levels for the end of a switch, no louder than a person made them.
    pub(crate) fn within(&self, (input, output): (f64, f64)) -> (f64, f64) {
        let [i, o, _] = self.held.map(|held| held.unwrap_or(f64::INFINITY));
        (input.min(i), output.min(o))
    }
    /// How far a level goes up at once that can be heard. It climbs the rest.
    pub(crate) fn rise(&mut self, gain: Gain, from: f64, to: f64, time: f64) -> f64 {
        let most = self.most(gain, from, time).max(from);
        if to > most {
            self.climb(gain, Some(to));
        }
        if most > from {
            self.rose(gain, from, time);
        }
        to.min(most)
    }
    /// The highest that a level may be now.
    fn most(&mut self, gain: Gain, level: f64, time: f64) -> f64 {
        let before = &mut self.before[gain as usize];
        while before
            .front()
            .is_some_and(|(until, _)| time - until >= SPAN - 1e-6)
        {
            before.pop_front();
        }
        let low = before.front().map_or(level, |(_, low)| low.min(level));
        // Levels go by tenths, and this must not be rounded up.
        ((low + RISE) * 10. + 1e-6).floor() / 10.
    }
    /// It just rose from `level`.
    fn rose(&mut self, gain: Gain, level: f64, time: f64) {
        let before = &mut self.before[gain as usize];
        while before.back().is_some_and(|(_, other)| *other >= level) {
            before.pop_back();
        }
        before.push_back((time, level));
    }
    /// When it may rise again.
    fn due(&self, gain: Gain) -> Option<f64> {
        let first = self.before[gain as usize].front();
        first.map(|(until, _)| until + SPAN)
    }
    /// Until when a level that goes up by itself has to wait for another. The
    /// sound goes through both master levels, so the two of them take turns.
    fn turn(&self, gain: Gain) -> Option<f64> {
        let other = match gain {
            Gain::Input => Gain::Output,
            Gain::Output => Gain::Input,
            Gain::Copy => return None,
        };
        let last = self.before[other as usize].back();
        last.map(|(until, _)| until + SPAN)
    }
}
/// Lets a level go on to where the pointer holds it, or to where it goes by
/// itself. `State::poll` calls this, with every frame that is drawn anyway. It
/// asks for one of its own only while a level is on its way, and not before that
/// could take it further.
pub(crate) fn follow_levels(s: &mut State, tx: &mut Tx) -> bool {
    follow_focus(s, tx);
    let (held, mut next) = follow_pointer(s);
    let mut changed = held;
    for gain in [Gain::Input, Gain::Output, Gain::Copy] {
        let Some(target) = s.rises.climbs[gain as usize] else {
            continue;
        };
        let now = gain.current(s);
        // A copy that has stopped starts low again.
        let ended = gain == Gain::Copy && !s.headphones.running();
        if ended || target <= now {
            s.rises.climb(gain, None);
            continue;
        }
        let waits = s.rises.turn(gain).filter(|at| s.time < at - 1e-6);
        if waits.is_none() {
            gain.set(s, target);
        }
        let level = gain.current(s);
        changed |= level != now;
        let due = waits.or_else(|| s.rises.due(gain));
        if let Some(due) = due.filter(|_| level < target) {
            next = Some(next.map_or(due, |at: f64| at.min(due)));
        }
    }
    if let Some(at) = next {
        tx.wake_at_key(crate::app::wake::LEVEL, at);
    }
    changed
}
/// The part of it for the pointer: whether the level moved, and when it can move
/// again, if it has to.
fn follow_pointer(s: &mut State) -> (bool, Option<f64>) {
    let Some(grip) = &s.rises.grip else {
        return (false, None);
    };
    let (gain, target) = (grip.gain, grip.target);
    let now = gain.current(s);
    if now != grip.left || target <= now {
        return (false, None);
    }
    gain.set(s, target);
    let level = gain.current(s);
    if let Some(grip) = &mut s.rises.grip {
        grip.left = level;
    }
    // Without a time nothing holds it back, and it does not move anyway.
    let due = s.rises.due(gain).filter(|_| level < target);
    (level != now, due)
}

impl Gain {
    pub(crate) fn master(input: bool) -> Self {
        if input {
            Self::Input
        } else {
            Self::Output
        }
    }
    fn title(self) -> &'static str {
        match self {
            Self::Input => "Master input gain",
            Self::Output => "Master output gain",
            Self::Copy => "Extra output gain",
        }
    }
    /// The highest there is.
    fn highest(self) -> f64 {
        if self == Self::Copy {
            0.
        } else {
            12.
        }
    }
    pub(crate) fn current(self, s: &State) -> f64 {
        match self {
            Self::Input => s.session.input_gain,
            Self::Output => s.session.output_gain,
            Self::Copy => s.headphones.gain,
        }
    }
    /// Every control of a level goes through here, so that none can get around
    /// the limit. A value further up gets as near as the time allows.
    pub(super) fn set(self, s: &mut State, value: f64) {
        if !value.is_finite() {
            return;
        }
        let (now, time) = (self.current(s), s.time);
        if value <= now.min(-60.) {
            // There is nothing to turn down, but silence was asked for.
            s.hold_level(self);
        }
        let next = if value > now {
            value.min(s.rises.most(self, now, time)).max(now)
        } else {
            value
        };
        let delta = next - now;
        match self {
            Self::Input => s.gain(true, delta),
            Self::Output => s.gain(false, delta),
            Self::Copy => s.set_headphone_level(delta, false),
        }
        if self.current(s) > now {
            s.rises.rose(self, now, time);
        }
    }
    pub(super) fn step(self, s: &mut State, delta: f64) {
        self.set(s, self.current(s) + delta);
    }
    /// A step that is said aloud, for a button beside the level.
    pub(super) fn press(self, s: &mut State, delta: f64) {
        let before = self.current(s);
        self.step(s, delta);
        let value = self.current(s);
        if before != value {
            s.say(
                format!("{} {value:+.1} dB", self.title()),
                rune::LiveRegion::Polite,
            );
        }
    }
    /// The keys of a level. End does nothing: it would be the loudest there is.
    pub(super) fn key(self, s: &mut State, key: &rune::Key) -> bool {
        use rune::Key;
        let step = match key {
            Key::Left | Key::Down => -1.,
            Key::Right | Key::Up => 1.,
            Key::PageDown => -3.,
            Key::PageUp => 3.,
            Key::Home => -60. - self.current(s),
            _ => return false,
        };
        self.step(s, step);
        true
    }
    /// Follows the pointer, `turn` dB for each point. A press alone changes
    /// nothing. After a jerk upwards the level is behind the pointer, and goes
    /// on to it by itself while the pointer is held (see `follow_levels`).
    pub(super) fn drag(self, s: &mut State, d: &mut rune::Drag, turn: f32) {
        let now = self.current(s);
        if s.rises.heading(self, now) > now {
            // A hand on it stops a level that goes up by itself.
            s.hold_level(self);
        }
        if d.phase == rune::Phase::Down {
            s.rises.grip = Some(Grip {
                gain: self,
                start: now,
                from: now,
                left: now,
                target: now,
            });
            return;
        }
        let down = f64::from((d.dy * turn).round());
        let own = |grip: &Grip| grip.gain == self && grip.left == now;
        let mut grip = s.rises.grip.take().filter(own).unwrap_or(Grip {
            // Something else set it, as a double press does. From here on the
            // pointer goes by that.
            gain: self,
            start: now,
            from: now + down,
            left: now,
            target: now,
        });
        if d.cancelled() {
            // The window lost focus, or the control went away. Back to where
            // it was, but not if that is louder.
            self.set(s, grip.start.min(now));
            return;
        }
        grip.target = (grip.from - down).clamp(-60., self.highest());
        self.set(s, grip.target);
        grip.left = self.current(s);
        if d.phase != rune::Phase::Up {
            s.rises.grip = Some(grip);
        }
    }
    pub(super) fn readout(self, key: &str, value: f64) -> El {
        const HELP: &str = "Drag vertically or use arrows to adjust. Page Up and Page Down change 3 dB. Home turns down to −60 dB.";
        tip(el(), HELP)
            .key(key.to_owned())
            .role("slider")
            .focusable(true)
            .label(self.title())
            .range_value(value, -60., self.highest())
            .range_step(1.)
            .a11y_value(format!("{value:+.1} dB"))
            .w(84.)
            .h(28.)
            .center()
            .border(1., border_color(LINE))
            .hover_border(if STRONG.get() { INK } else { EDGE })
            .fill(BG)
            .on_step(move |s: &mut State, n, _| self.step(s, f64::from(n)))
            .on_set_value(move |s: &mut State, v, _| self.set(s, v))
            .on_key(move |s: &mut State, e, _| self.key(s, &e.key))
            .on_drag(move |s: &mut State, d: &mut rune::Drag, _| self.drag(s, d, 0.1))
            .child(
                mono(decibels(value))
                    .color(if value > 0. { ORANGE } else { INK })
                    .a11y_hidden(),
            )
    }
}
/// How a level reads, as the old app put it: `+3.0 db`, `0.0 db`, `-24.0 db`.
pub(super) fn decibels(value: f64) -> String {
    let sign = if value > 0. { "+" } else { "" };
    // Not `-0.0`.
    format!("{sign}{:.1} db", value + 0.)
}

/// What kind of message this is, as the old toasts put it.
fn tone(s: &State) -> (&'static str, Color) {
    if s.error {
        ("error", DANGER)
    } else if s.show_startup_settings || s.faults.offer().is_some() {
        ("warning", ORANGE)
    } else {
        ("info", LED_OFF)
    }
}

/// A line of a message. The bar shows as many of them as it has room for, and
/// always whole ones.
const LINE_HEIGHT: f32 = 16.;

/// How far a message that is longer than its bar is scrolled, how far it goes,
/// and how much of it shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct NoticeScroll {
    at: f32,
    end: f32,
    page: f32,
    body: Body,
}
/// The body of a small window, which a message covers a part of: where it begins,
/// how far it is scrolled, how much of it shows, and what the keyboard went to
/// last, and when.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Body {
    top: f32,
    at: f32,
    page: f32,
    focus: u64,
    since: f64,
}
impl NoticeScroll {
    fn over(self) -> bool {
        self.end > 1.
    }
    fn done(self) -> bool {
        self.at >= self.end - 1.
    }
    /// The body, which begins this far down in the window, was scrolled.
    pub(super) fn body(&mut self, top: f32, at: f32, page: f32) {
        self.body = Body {
            top,
            at,
            page,
            ..self.body
        };
    }
}
/// Rune scrolls only the nearest list to what the keyboard goes to. In a list of
/// a panel that can still be below the message, so the body follows too.
fn follow_focus(s: &mut State, tx: &mut Tx) {
    let inside = |path: &&str| path.contains("body-scroll/") && tx.focus_visible();
    let Some(path) = tx.focused_path().filter(inside).map(str::to_owned) else {
        s.notice_scroll.body.focus = 0;
        return;
    };
    let mut hash = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(&path, &mut hash);
    let focus = std::hash::Hasher::finish(&hash);
    let body = &mut s.notice_scroll.body;
    if body.focus != focus {
        (body.focus, body.since) = (focus, s.time);
    }
    // The list may glide to it. Later the wheel can take the body elsewhere.
    if s.time > body.since + 0.4 {
        return;
    }
    // An element is found by the names above it. A part without one, as `#2`, is none.
    let named = |part: &&str| !part.starts_with('#') || part.starts_with("#!");
    let path = path.split('/').filter(named).collect::<Vec<_>>().join("/");
    tx.read_layout(path, |s: &mut State, rect, tx| {
        let (body, Some([_, y, _, h])) = (s.notice_scroll.body, rect) else {
            return;
        };
        // With its ring. Of something higher than the body, the top.
        let top = y - body.top + body.at - 4.;
        let next = body.at.max(top + h + 8. - body.page).min(top).max(0.);
        if (next - body.at).abs() > 0.5 {
            tx.scroll_to_y("body-scroll", next);
        }
    });
}

/// Where a message lies on a board of this size: its left, its top, its width
/// and the most that it may be high. It ends above the buttons at the foot of the
/// board and beside the overview, and nothing gives way to it. None if the board
/// has no room for one.
pub(super) fn notice_place(s: &State, w: f32, h: f32) -> Option<[f32; 4]> {
    let cover = s.editor.cover.get();
    let side = if w < 300. { 8. } else { 16. };
    // Both have some air in them that a fitted patch keeps.
    let (top, end) = (cover.head - 8., h - cover.foot + 6.);
    let right = cover.corner.map_or(w - side, |(x, _)| x + 10.);
    let (width, height) = ((right - side).min(880.), end - top);
    (width >= 200. && height >= 96.).then_some([side, top, width, height])
}
/// What can be done about a message, and the word on that button. The state
/// decides, not the message: a driver or an effect writes what it likes.
fn answer(s: &State, short: bool) -> Option<(El, &'static str)> {
    let word = |long, brief| if short { brief } else { long };
    if s.show_startup_settings {
        let open = command("startup-settings", "Settings", "settings", |s| {
            s.clear_notice();
            s.open(Dialog::Preferences);
        });
        return Some((open, "settings"));
    }
    if let Some(n) = s.faults.offer().and_then(|id| s.editor.graph.node(id)) {
        let id = n.id.clone();
        let reload = command(
            "reload-stopped",
            &format!("Reload {}", n.name),
            "reload",
            |_| {},
        )
        .pending(s.busy() || s.session.changed)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.plugin_window(&id, true);
            if tx.by_keys() {
                // This button goes away. The next message stays here.
                tx.focus("dismiss-notice", true);
            }
        });
        return Some((reload, "reload"));
    }
    if !s.error {
        return None;
    }
    if s.session.stop_unconfirmed() {
        let word = word("retry stop", "retry");
        return Some((command("retry-stop", "Retry stop", word, State::stop), word));
    }
    let open = |key, name, word, dialog| {
        let open = command(key, name, word, move |s| s.open(dialog));
        Some((open, word))
    };
    let msg = s.message.to_lowercase();
    // How this program words what a license is needed for. "free " alone would also
    // be in a message about disk space.
    const LICENSE: [&str; 4] = ["pro license", "patchtray pro", "free tier", "free includes"];
    // An effect that crashed is not tried again. What it wrote is in the message.
    let failed = s.session.failed_plugin.as_ref();
    let crashed = failed.is_some_and(|(_, path, error)| {
        s.blocked(path).is_some() && s.message.contains(error.as_str())
    });
    if crashed || msg.contains("is blocked") {
        open(
            "review-blocked",
            "Blocked plug-ins",
            "blocked",
            Dialog::Quarantine,
        )
    } else if LICENSE.iter().any(|words| msg.contains(words)) {
        open("review-license", "License", "license", Dialog::License)
    } else if s.session.status == Status::Lost || msg.contains("device") || msg.contains("driver") {
        open("review-devices", "Devices", "devices", Dialog::Devices)
    } else {
        None
    }
}
/// The head of an old toast, its words and what can be done about them, in a box
/// of this width and at most this height. The words come first: in a narrow box
/// they stand under the head, and the buttons under them, unless the head has
/// room for those.
pub(super) fn notice(s: &State, w: f32, most: f32, floats: bool) -> El {
    const SIDE: f32 = 12.;
    const GAP: f32 = 8.;
    let (kind, light) = tone(s);
    let wide = w >= 620.;
    let inner = w - 2. * SIDE - 2.;
    let answer = answer(s, w < 400.);
    let words = answer.as_ref().map(|(_, word)| *word).into_iter();
    // Closer than elsewhere where there is little room.
    let pad = match w {
        w if w >= 620. => 9.,
        w if w >= 240. => 5.,
        _ => 3.,
    };
    let one = |word: &str| boxed(word) - 18. + 2. * pad + 2.;
    let buttons: f32 = words.chain(["dismiss"]).map(|word| one(word) + GAP).sum();
    // Two lines and the buttons need 76. In less than that all of it is closer.
    let tight = !wide && !floats && most < 76.;
    let around = match tight {
        true => 8.,
        false if wide || floats => 18.,
        false => 12.,
    };
    let top = if tight { 24. } else { 28. };
    // How many lines there are, whole, beside what else is in the box.
    let room = |taken: f32, end: f32| {
        ((most - around - taken) / LINE_HEIGHT)
            .floor()
            .clamp(1., end)
    };
    // The light and the word, at the size of a plate, and `more` for a message
    // that will hardly fit.
    let plate = |word: &str| 14. + GAP + 6.8 * word.len() as f32;
    let long = s.message.chars().count() as f32 * 6.5 > inner * room(top + 4., 6.);
    let long = long || s.notice_scroll.over();
    let more = if long { one("more") + GAP } else { 0. };
    // The buttons have no line of their own there. The word gives way to them.
    let bare = tight && plate(kind) + buttons + more > inner;
    let beside = !wide && (bare || plate(kind) + buttons + more <= inner);
    let full = format!("system // {kind}");
    let taken = more + if beside { buttons } else { 0. };
    let shown = match plate(&full) + taken > inner {
        true if bare => "",
        true if !wide => kind,
        _ => &full,
    };
    let mut head = row()
        .gap(GAP)
        .center_y()
        .shrink_by(0.)
        .child(led(6., light))
        .child(
            tiny(shown.to_owned())
                .key("notice-kind")
                .a11y_value(sentence(kind))
                .color(if s.error { DANGER } else { MUTED })
                .min_w(0.)
                .truncate(),
        );
    let lines = match (wide, beside) {
        (true, _) => room(0., 4.),
        (_, true) => room(top + 4., 6.),
        // `more` stands in the head.
        _ => room(24. + 4. + GAP + 28., 6.),
    };
    let text = if wide {
        col().shrink_by(1.)
    } else {
        col().w_full()
    };
    let text = text
        .key("notice-text")
        .min_w(0.)
        .max_h(lines * LINE_HEIGHT)
        .scroll(ScrollSpec::default())
        .on_scroll_offset_state(|s: &mut State, pos, tx| {
            let now = NoticeScroll {
                at: pos.offset[1],
                end: pos.max[1],
                page: pos.viewport[1],
                ..s.notice_scroll
            };
            let before = std::mem::replace(&mut s.notice_scroll, now);
            // Only the button below shows any of this.
            if (before.over(), before.done()) == (now.over(), now.done()) {
                tx.live_only();
            }
        })
        .child(
            label(drawn(&s.message))
                .a11y_value(s.message.clone())
                .font(BODY.lh(LINE_HEIGHT))
                .w_full()
                .wrap()
                .selectable(true)
                .color(INK),
        );
    let small = |button: El| {
        let button = button.px(pad).shrink_by(0.);
        if tight {
            button.h(top)
        } else {
            button
        }
    };
    let mut more = None;
    if s.notice_scroll.over() {
        // It says that there is more, and gets there without a wheel.
        let done = s.notice_scroll.done();
        let (word, name) = if done {
            ("top", "Back to the top of the message")
        } else {
            ("more", "More of the message")
        };
        let button = command("notice-more", name, word, |_| {});
        let button = small(button)
            .px(0.)
            .w(one("more"))
            .on_press(|s: &mut State, tx: &mut Tx| {
                let scroll = s.notice_scroll;
                let next = if scroll.done() {
                    0.
                } else {
                    (scroll.at + scroll.page).min(scroll.end)
                };
                tx.scroll_to_y("notice-text", next);
            });
        more = Some(if wide { button } else { button.h(24.) });
    }
    let dismiss = button("dismiss-notice", "dismiss", State::clear_notice)
        .label("Dismiss message")
        .help("dismiss message")
        .description("");
    let answers = answer
        .map(|(button, _)| small(button))
        .into_iter()
        .chain([small(dismiss)]);
    let bar = if wide {
        row().gap(12.).center_y()
    } else {
        col().gap(4.)
    };
    let bar = bar
        .key("notice")
        .data(steady::For::the(&s.message))
        .role("region")
        .label("Messages")
        .on_focus_within_change(|s: &mut State, inside, _| s.focus_notice(inside))
        .px(SIDE)
        .py((around - 2.) / 2.)
        .shrink_by(0.)
        .fill(PANEL);
    let bar = if floats {
        // What it lies on takes no press through it, but the wheel goes on. A
        // short message leaves the rest of a wide board alone.
        let bar = if wide { bar.max_w(w) } else { bar.w(w) };
        bar.border(1., border_color(EDGE))
            .on_hover(|_: &mut State| {})
            .wheel_passes_below()
    } else {
        bar.w_full()
    };
    if wide {
        return bar.child(head).child(text).children(more).children(answers);
    }
    head = head.child(spacer()).children(more);
    if beside {
        return bar
            .child(head.w_full().h(top).children(answers))
            .child(text);
    }
    let gap = if w < 240. { 4. } else { GAP };
    let answers = row()
        .w_full()
        .justify_end()
        .gap(gap)
        .pt(4.)
        .children(answers);
    bar.child(head.w_full()).child(text).child(answers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updates::{fixture, Step};
    use rune::{App, AppSpec, ElementInfo, Env, Key, KeyEvent, Mods, Runtime};

    type Scene = fn(&mut State);

    /// The smallest window to a wide one, with the common sizes at 150% too.
    /// Each `part` takes other widths between those, so that many states can be
    /// checked without drawing every one of them at every width.
    fn widths(part: usize) -> impl Iterator<Item = f32> {
        let common = [
            533., 640., 700., 800., 853.34, 1024., 1066.67, 1280., 1600., 1920.,
        ];
        let first = 534 + part * 11 % 53;
        let between = (first..1920).step_by(53).map(|w| w as f32);
        between.chain(common)
    }
    /// One part of the window alone, so a check of many widths stays quick.
    fn driver(h: f32, view: fn(&State, &mut Cx<State>) -> El, scenes: &[Scene]) -> Runtime<State> {
        let scenes = scenes.to_vec();
        let app = App::new(AppSpec::new(
            "PatchTray chrome tests",
            (1280., h),
            State::default,
            view,
        ))
        .init(move || {
            let mut s = State::default();
            scenes.iter().for_each(|scene| scene(&mut s));
            s
        });
        let mut rt = app
            .on_key_capture(State::key_first)
            .headless_runtime((1280., h), Env::new(true, 1.));
        rt.frame(0.);
        rt
    }
    /// Starts over with other scenes. Much faster than another runtime.
    fn restage(rt: &mut Runtime<State>, scenes: &[Scene]) {
        rt.update(|s, _| {
            *s = State::default();
            scenes.iter().for_each(|scene| scene(s));
        });
    }
    /// The strip while the sidebar shows the levels.
    fn plain(scenes: &[Scene]) -> Runtime<State> {
        driver(
            30.,
            |s, cx| status(s, cx.window_size().0, 30., true, false),
            scenes,
        )
    }
    /// The strip, with the levels and the overload lights that it has otherwise.
    fn strip(scenes: &[Scene]) -> Runtime<State> {
        driver(
            30.,
            |s, cx| status(s, cx.window_size().0, 30., false, s.guide.shown.alone()),
            scenes,
        )
    }
    fn header(scenes: &[Scene]) -> Runtime<State> {
        let view = |s: &State, cx: &mut Cx<State>| {
            // As the real view does. Enter presses the focused control.
            cx.press_on_return();
            title(s, cx.window_size().0, 44.)
        };
        driver(44., view, scenes)
    }
    fn now(rt: &Runtime<State>) -> Vec<ElementInfo> {
        let mut all = rt.elements();
        all.retain(|e| !e.exiting);
        all
    }
    fn at(rt: &mut Runtime<State>, w: f32) -> Vec<ElementInfo> {
        let h = rt.elements()[0].rect[3];
        rt.set_viewport((w, h), 1.);
        rt.frame(0.016);
        now(rt)
    }
    fn find<'a>(all: &'a [ElementInfo], key: &str) -> Option<&'a ElementInfo> {
        all.iter().find(|e| e.key.as_deref() == Some(key))
    }
    fn words(e: &ElementInfo) -> &str {
        e.text.as_deref().unwrap_or_default()
    }
    fn shown(all: &[ElementInfo]) -> &str {
        words(find(all, "status-message").expect("message"))
    }
    fn right(e: &ElementInfo) -> f32 {
        e.rect[0] + e.rect[2]
    }
    /// What is wrong with a row of controls: something over something else,
    /// outside of the row, cut short, or too small to hit.
    fn faults(all: &[ElementInfo], bar: &str, open: &[&str]) -> Vec<String> {
        let bar = find(all, bar).expect("row");
        let inside = format!("{}/", bar.path);
        // What lies under all of the strip is for the keyboard alone.
        let under = |e: &&ElementInfo| e.key.as_deref() == Some(REST);
        let within = |e: &&ElementInfo| e.path.starts_with(&inside) && !under(e);
        let mut issues = vec![];
        let mut clear = |items: Vec<&ElementInfo>, what: &str| {
            let over = |a: &ElementInfo, b: &ElementInfo| {
                (0..2).all(|i| {
                    // What is scrolled out of sight lies on nothing.
                    let (a, b) = (a.visible, b.visible);
                    (a[i] + a[i + 2]).min(b[i] + b[i + 2]) - a[i].max(b[i]) > 0.6
                })
            };
            for (i, a) in items.iter().enumerate() {
                for b in items[..i].iter().filter(|b| over(a, b)) {
                    issues.push(format!("{} covers {} ({what})", a.path, b.path));
                }
            }
            for e in items {
                if e.rect[0] < bar.rect[0] || right(e) > right(bar) + 0.1 {
                    issues.push(format!("{} leaves the window", e.path));
                }
            }
        };
        let child = |e: &&ElementInfo| within(e) && !e.path[inside.len()..].contains('/');
        clear(all.iter().filter(child).collect(), "items");
        clear(
            all.iter().filter(within).filter(|e| e.focusable).collect(),
            "controls",
        );
        clear(
            all.iter()
                .filter(within)
                .filter(|e| !words(e).is_empty())
                .collect(),
            "texts",
        );
        for e in all.iter().filter(within) {
            if e.text_cut && !open.iter().any(|key| e.path.contains(key)) {
                issues.push(format!("{:?} is cut", words(e)));
            }
            if e.focusable && (e.rect[2] < 24. || e.rect[3] < 24.) {
                issues.push(format!("{} is only {:?}", e.path, &e.rect[2..]));
            }
            if e.focusable && (e.rect[1] < 0. || e.rect[1] + e.rect[3] > bar.rect[3]) {
                issues.push(format!("{} is taller than its row", e.path));
            }
        }
        issues
    }
    fn stroke(rt: &mut Runtime<State>, key: Key) {
        rt.key(KeyEvent {
            key,
            mods: Mods::default(),
        });
        rt.frame(0.016);
    }
    fn press(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
    }

    // ---- States ----

    fn live(s: &mut State) {
        s.session.status = Status::Live;
        s.session.running = true;
        s.session.rate = 48_000;
        s.session.buffer = 256;
        s.session.latency = Some(14.7);
    }
    fn edited(s: &mut State) {
        live(s);
        s.session.changed = true;
    }
    /// The longest figures a device gives.
    fn slow(s: &mut State) {
        edited(s);
        s.session.rate = 176_400;
        s.session.buffer = 4096;
        s.session.latency = Some(182.4);
        s.session.plugin_latency = 48_000;
        s.session.output_gain = -60.;
    }
    fn starting(s: &mut State) {
        s.session.status = Status::Applying;
    }
    fn stuck(s: &mut State) {
        s.session.status = Status::Stopping;
    }
    /// Asked to stop, with time left for the driver to do so.
    fn stopping(s: &mut State) {
        stuck(s);
        s.session.stop_deadline =
            Some(std::time::Instant::now() + std::time::Duration::from_secs(60));
    }
    fn lost(s: &mut State) {
        s.session.status = Status::Lost;
    }
    fn waiting(s: &mut State) {
        s.session.status = Status::Lost;
        s.session.device = s.settings.audio_device.clone();
        if let Some(device) = &mut s.session.device {
            device.auto_reconnect = true;
        }
    }
    fn failed(s: &mut State) {
        s.picker.error = Some("The audio device could not be opened by the driver.".into());
    }
    fn reading(s: &mut State) {
        s.session.capturing = true;
    }

    fn device(s: &mut State, input: &str, output: &str) {
        s.settings.audio_device = serde_json::from_value(serde_json::json!({
            "backend": "wasapi_shared",
            "juce_type_name": "Windows Audio",
            "display_name": format!("{input} to {output}"),
            "input_endpoint_id": "in",
            "output_endpoint_id": "out",
            "container_id": null,
            "input_endpoint_name": input,
            "output_endpoint_name": output,
            "sample_rate_hz": null,
            "buffer_size_samples": null,
            "auto_reconnect": true,
            "last_layout_fingerprint": null,
        }))
        .expect("device");
    }
    fn short(s: &mut State) {
        device(s, "USB microphone", "Headphones (USB DAC)");
    }
    fn long(s: &mut State) {
        let name = "A device with a name that is much too long (Studio USB Audio Interface)";
        device(s, name, &name.to_uppercase());
    }
    fn kanji(s: &mut State) {
        device(
            s,
            "マイク配列 (インテル® スマート・サウンド・テクノロジー)",
            "スピーカー (高品位オーディオ・デバイス)",
        );
    }

    fn warned(s: &mut State) {
        s.insert_warnings = vec!["Insert is off".into()];
    }
    fn offered(s: &mut State) {
        s.toggle_update_checks();
        s.updates.step = Step::Available(fixture::release(fixture::SIGNATURE));
        assert!(s.updates.has_offer());
    }
    fn clip(s: &mut State, input: bool, output: bool) {
        let level = |clipped: bool| {
            let peak = if clipped { 1.2 } else { 0.2 };
            format!(r#"[{{"channel":0,"peak":{peak},"rms":0.1,"clipped":{clipped}}}]"#)
        };
        let (input, output) = (level(input), level(output));
        let levels = format!(r#"{{"generation":2,"inputs":{input},"outputs":{output}}}"#);
        s.levels.ingest(18, &levels);
    }
    fn clipped(s: &mut State) {
        clip(s, true, true);
        assert!(s.levels.clipped(Direction::Input) && s.levels.clipped(Direction::Output));
    }
    fn everything(s: &mut State) {
        warned(s);
        offered(s);
        clipped(s);
    }
    fn nothing(_: &mut State) {}

    // ---- Status strip ----

    #[test]
    fn short_metrics_stay_exact() {
        assert_eq!(
            metrics(44_100, 512, Some(11.64)),
            [
                "44100 hz @ 512 smp / 11.6 ms",
                "44.1 khz @ 512 / 11.6 ms",
                "512 / 11.6 ms",
                "11.6 ms",
            ]
        );
        assert_eq!(
            metrics(11_025, 64, None),
            ["11025 hz @ 64 smp", "11.025 khz @ 64"]
        );
        for (rate, text) in [
            (22_050, "22.05 khz @ 1"),
            (48_000, "48 khz @ 1"),
            (88_200, "88.2 khz @ 1"),
            (176_400, "176.4 khz @ 1"),
            (192_000, "192 khz @ 1"),
        ] {
            assert_eq!(metrics(rate, 1, None)[1], text);
        }
    }

    /// Every state of the engine with one device and one set of buttons.
    fn whole_at_every_width(route: Scene, extra: Scene) {
        let states: [(&str, Scene); 12] = [
            ("stopped", nothing),
            ("starting", starting),
            ("live", live),
            ("edited", edited),
            ("slow", slow),
            ("stuck", stuck),
            ("lost", lost),
            ("waiting", waiting),
            ("failed", failed),
            ("reading", reading),
            ("scanning", |s| s.picker.scanning = true),
            ("saving", |s| s.files.pending = true),
        ];
        let mut issues = vec![];
        let mut rt = strip(&[]);
        for (part, (name, state)) in states.into_iter().enumerate() {
            restage(&mut rt, &[route, state, extra]);
            for w in widths(part) {
                let all = at(&mut rt, w);
                let text = find(&all, "status-message").expect("message");
                let delay = find(&all, "delay");
                let Message { full, texts, open } = message(&rt.state, delay.is_none());
                let mut check = |ok: bool, what: &str| {
                    if !ok {
                        issues.push(format!("{name}/{w}: {what}, shows {:?}", text.text));
                    }
                };
                // A name may be cut, but only once it has said enough.
                check(
                    !text.text_cut || (open && text.rect[2] >= 200.),
                    "the message is cut",
                );
                check(
                    heard::hear(&rt, "status-message").name == sentence(&full),
                    "the name is not the full message",
                );
                // The tooltip has the full message whenever the strip does not,
                // and is written as the strip is.
                let whole = drawn(&texts[0]);
                let partial = text.text_cut || text.text.as_ref() != Some(&whole);
                check(
                    text.help == partial.then(|| drawn(&full)),
                    "the tooltip does not match what is missing",
                );
                let state = find(&all, "engine-state").expect("state");
                check(
                    !state.text_cut && state.role == "status" && state.label.is_some(),
                    "the state is cut",
                );
                if let Some(ms) = rt.state.session.total_latency() {
                    let ms = format!("{ms:.1} ms");
                    let own = delay.is_some_and(|e| e.label.as_deref().unwrap().contains(&ms));
                    check(own || words(text).ends_with(&ms), "the delay is missing");
                    check(full.ends_with(&ms), "the message has no delay");
                }
                for key in ["devices", "volume-down", "master-level", "volume-up"] {
                    check(find(&all, key).is_some(), key);
                }
                let clipped = rt.state.levels.clipped(Direction::Output);
                let light = all.iter().any(|e| {
                    let key = e.key.as_deref().unwrap_or_default();
                    key.starts_with("meter-") && e.focusable
                });
                check(clipped == light, "an overload has no reset");
                for fault in faults(&all, "status-bar", &["devices", "status-message"]) {
                    check(false, &fault);
                }
            }
        }
        let count = issues.len();
        issues.truncate(30);
        assert!(count == 0, "{count} issues\n{}", issues.join("\n"));
    }
    #[test]
    fn the_strip_says_something_whole_without_a_device() {
        whole_at_every_width(nothing, nothing);
        whole_at_every_width(nothing, everything);
    }
    #[test]
    fn the_strip_says_something_whole_with_short_names() {
        whole_at_every_width(short, nothing);
        whole_at_every_width(short, everything);
    }
    #[test]
    fn the_strip_says_something_whole_with_long_names() {
        whole_at_every_width(long, nothing);
        whole_at_every_width(long, everything);
    }
    #[test]
    fn the_strip_says_something_whole_with_wide_letters() {
        whole_at_every_width(kanji, nothing);
        whole_at_every_width(kanji, everything);
    }
    #[test]
    fn the_strip_says_something_whole_with_one_more_button() {
        for extra in [warned, offered, clipped] {
            whole_at_every_width(short, extra);
        }
    }

    #[test]
    fn running_details_are_brief_before_they_are_dropped() {
        const FULL: &str = "48000 hz @ 256 smp";
        let reads = |all: &[ElementInfo], key: &str| -> Option<String> {
            let inside = format!("{}/", find(all, key)?.path);
            let texts = all.iter().filter(|e| e.path.starts_with(&inside));
            Some(texts.map(words).collect::<Vec<_>>().join(" ").trim().into())
        };
        // The full design, as the old strip had it.
        let mut rt = plain(&[short, live]);
        for w in [1280., 1440., 1920.] {
            let all = at(&mut rt, w);
            assert_eq!(shown(&all), FULL, "{w}");
            assert_eq!(
                reads(&all, "delay").as_deref(),
                Some("rtl: 14.7 ms (706 smp) plg 0.0 ms · hw 14.7 ms"),
                "{w}"
            );
            for wanted in ["drv:", "fmt:", "out", "[ guide ]", "[ live ]"] {
                let found = all.iter().any(|e| e.text.as_deref() == Some(wanted));
                assert!(found, "{w}: no {wanted}");
            }
        }
        // The brief format comes before names that are cut.
        assert_eq!(shown(&at(&mut rt, 830.)), FULL);
        let all = at(&mut rt, 805.);
        assert_eq!(shown(&all), "48 khz @ 256");
        assert!(all.iter().all(|e| !e.text_cut));
        // 1280 pixels at 150% keep the devices, the format, the delay and help.
        let all = at(&mut rt, 853.34);
        assert_eq!(shown(&all), "48 khz @ 256");
        assert!(find(&all, "help").is_some());
        assert_eq!(reads(&all, "delay").as_deref(), Some("rtl: 14.7 ms"));
        assert!(find(&all, "devices-output").is_some());
        // The delay never goes, and what is there says the same everywhere.
        for scene in [live as Scene, edited] {
            let mut rt = strip(&[short, scene]);
            for w in widths(0) {
                let all = at(&mut rt, w);
                assert!(find(&all, "status-message").is_some(), "{w}");
                let name = heard::hear(&rt, "status-message").name;
                assert_eq!(name, "48000 Hz / 256 samples / 14.7 ms", "{w}");
            }
        }
        for scenes in [[short, nothing], [long, nothing]] {
            let mut rt = strip(&scenes);
            for w in widths(0) {
                assert_eq!(shown(&at(&mut rt, w)), "ready to start", "{w}");
            }
        }
    }

    #[test]
    fn the_state_and_the_message_agree() {
        for (scene, state, text) in [
            (starting as Scene, "[ applying ]", "starting audio…"),
            (nothing, "[ stopped ]", "ready to start"),
            (waiting, "[ disconnected ]", "waiting for mic → phones"),
            (stopping, "[ stopping ]", "stopping audio…"),
        ] {
            let mut rt = strip(&[|s| device(s, "mic", "phones"), scene]);
            let all = at(&mut rt, 1280.);
            assert_eq!(words(find(&all, "engine-state").unwrap()), state);
            assert_eq!(shown(&all), text);
        }
    }

    #[test]
    fn a_clipped_level_can_be_cleared_at_every_width() {
        let sides = [(true, false), (false, true), (true, true)];
        for w in [533., 640., 699., 700., 853.34, 1024., 1280., 1920.] {
            for (input, output) in sides {
                let mut rt = strip(&[long, edited, warned, offered]);
                rt.update(|s, _| clip(s, input, output));
                let all = at(&mut rt, w);
                // The other side may have a meter with the same kind of key.
                let resets: Vec<_> = ["meter-in", "meter-out"]
                    .into_iter()
                    .filter_map(|key| find(&all, key))
                    .filter(|e| e.role == "button")
                    .collect();
                assert!(!resets.is_empty(), "{w}: no reset");
                // Between them they name every side that clipped.
                let names: String = resets.iter().filter_map(|e| e.label.clone()).collect();
                let names = names.to_lowercase();
                assert_eq!(names.contains("input"), input, "{w}: {names}");
                assert_eq!(names.contains("output"), output, "{w}: {names}");
                assert!(resets.iter().all(|e| e.role == "button" && e.focusable));
                let key = resets[0].key.clone().unwrap();
                press(&mut rt, &key);
                rt.frame(0.016);
                assert!(!rt.state.levels.clipped(Direction::Input), "{w}");
                assert!(!rt.state.levels.clipped(Direction::Output), "{w}");
                assert!(find(&now(&rt), &key).is_none_or(|e| e.role == "meter"));
            }
        }
    }

    fn count(s: &mut State, dropouts: u64) {
        let stats = format!(
            r#"{{"cpu_load":0.047,"peak_load":0.11,"headroom_us":1200,"xrun_count":{dropouts},"device_xrun_count":0,"dsp_xrun_count":{dropouts},"callback_count":300,"xrun":true}}"#
        );
        s.levels.ingest(3, &stats);
    }
    fn dropped(s: &mut State) {
        count(s, 12);
    }
    fn quiet(s: &mut State) {
        clip(s, false, false);
    }
    /// Audio goes on while the engine changes to other settings, and until the
    /// driver has stopped or was lost.
    fn changing(s: &mut State) {
        live(s);
        s.session.status = Status::Applying;
    }
    fn ending(s: &mut State) {
        live(s);
        stopping(s);
    }
    fn going(s: &mut State) {
        live(s);
        s.session.status = Status::Lost;
    }
    /// Audio may still be active after a stop that nothing confirmed.
    fn unconfirmed(s: &mut State) {
        live(s);
        stuck(s);
        assert!(s.session.stop_unconfirmed());
    }
    /// Every state in which audio runs, with every set of what else the strip
    /// has to say. The number is unlike for each of them.
    fn running_states(mut each: impl FnMut(usize, &str, &[Scene])) {
        let engine: [(&str, Scene); 7] = [
            ("unconfirmed", unconfirmed),
            ("live", live),
            ("edited", edited),
            ("slow", slow),
            ("changing", changing),
            ("ending", ending),
            ("going", going),
        ];
        let routes: [(&str, Scene); 4] = [
            ("no device", nothing),
            ("short", short),
            ("long", long),
            ("wide", kanji),
        ];
        let clips: [(&str, Scene); 4] = [
            ("", quiet),
            (", in", |s| clip(s, true, false)),
            (", out", |s| clip(s, false, true)),
            (", both", clipped),
        ];
        let more: [(&str, &[Scene]); 4] = [
            ("", &[]),
            (", warned", &[warned]),
            (", offered", &[offered]),
            (", warned, offered", &[warned, offered]),
        ];
        let mut i = 0;
        for (engine, a) in engine {
            for (route, b) in routes {
                for (clip, c) in clips {
                    for (more, d) in more {
                        let scenes = [&[b, a, c, dropped], d].concat();
                        each(i, &format!("{engine}, {route}{clip}{more}"), &scenes);
                        i += 1;
                    }
                }
            }
        }
    }
    /// What the strip is made of at one width.
    fn laid(s: &State, w: f32) -> (Contents, [Message; 2], Layout) {
        let c = Contents::read(s, false, s.guide.shown.alone());
        let said = [false, true].map(|merged| message(s, merged));
        let at = lay_out(&c, &said, w);
        (c, said, at)
    }
    /// The width that a layout adds up to. Names that are cut take all of theirs.
    fn total(c: &Contents, said: &[Message; 2], at: &Layout) -> f32 {
        let texts = &said[usize::from(at.plan.delay == Delay::Merged)].texts;
        let text = at.text.map_or(0., |i| columns(&texts[i]));
        c.around(at.plan, at.meters, at.long) + c.least(0, at.plan).max(0.).min(at.devices) + text
    }

    /// The reviewer's sweep. No window that the app can have, and nothing else
    /// that the strip has to say, takes the place of the dropouts.
    #[test]
    fn the_dropouts_have_a_place_at_every_width_and_in_every_state() {
        let mut issues = vec![];
        let mut seen = 0;
        running_states(|_, name, scenes| {
            let mut s = State::default();
            scenes.iter().for_each(|scene| scene(&mut s));
            for w in (355..=1920).step_by(10).map(|w| w as f32) {
                let (c, said, at) = laid(&s, w);
                let items = c.items(at.plan, at.meters);
                let place = c.size(Item::Dropouts, at.plan, at.meters, at.long);
                let mut check = |ok: bool, what: &str| {
                    if !ok {
                        issues.push(format!("{name}/{w}: {what}, {at:?}"));
                    }
                };
                for kept in [Item::Dropouts, Item::State, Item::Volume] {
                    check(items.contains(&kept), &format!("no {kept:?}"));
                }
                for count in [1, 7, 1500] {
                    let text = dropouts(count, at.long);
                    check(at.plan.button(&text) <= place, &text);
                    // The word it shows starts the name of the button.
                    check(sidebar::xruns(count).starts_with(&text), &text);
                }
                let width = total(&c, &said, &at);
                check(width <= w + 0.01, &format!("takes {width}"));
                seen += 1;
            }
        });
        assert_eq!(seen, 7 * 4 * 4 * 4 * 157);
        let count = issues.len();
        issues.truncate(20);
        assert!(count == 0, "{count} of {seen}\n{}", issues.join("\n"));
    }

    /// The same as it is drawn, at other widths for each state and scale. Every
    /// item is as wide as the strip counted on.
    #[test]
    fn the_strip_is_laid_out_as_it_was_planned() {
        let mut issues = vec![];
        let mut seen = 0;
        let mut rt = strip(&[]);
        running_states(|i, name, scenes| {
            restage(&mut rt, scenes);
            for (j, scale) in [1., 1.25, 1.5].into_iter().enumerate() {
                // The narrow ones, where there is the least room, three times as often.
                let first = 355 + 10 * ((i + 5 * j) % 40);
                let w = (first + 400 * [0, 1, 0, 2, 0, 3][(i / 2 + j) % 6]) as f32;
                rt.update(|s, _| count(s, [7, 1500][i % 2]));
                rt.set_viewport((w, 30.), scale);
                rt.frame(0.016);
                let all = now(&rt);
                let (c, said, at) = laid(&rt.state, w);
                let mut check = |ok: bool, what: String| {
                    if !ok {
                        issues.push(format!("{name}/{w} at {scale}: {what}, {at:?}"));
                    }
                };
                for key in ["xruns", "engine-state", "volume-up", "devices"] {
                    let whole = find(&all, key).is_some_and(|e| {
                        (0..4).all(|i| (e.rect[i] - e.visible[i]).abs() < 0.1)
                            && e.rect[0] >= 0.
                            && right(e) <= w + 0.1
                    });
                    check(whole, format!("{key} is not whole"));
                }
                for fault in faults(&all, "status-bar", &["devices"]) {
                    check(false, fault);
                }
                // From left to right, what was planned is what is there.
                let bar = find(&all, "status-bar").expect("strip");
                let inside = format!("{}/", bar.path);
                let drawn: Vec<_> = all
                    .iter()
                    .filter(|e| {
                        let path = e.path.strip_prefix(&inside);
                        path.is_some_and(|rest| !rest.contains('/') && rest != REST)
                    })
                    .collect();
                let items = c.items(at.plan, at.meters);
                check(
                    drawn.len() == items.len(),
                    format!("{} items, not {}", drawn.len(), items.len()),
                );
                let texts = &said[usize::from(at.plan.delay == Delay::Merged)].texts;
                let mut sum = 0.;
                for (e, item) in drawn.iter().zip(&items) {
                    let planned = c.size(*item, at.plan, at.meters, at.long);
                    match item {
                        Item::Devices => sum += e.rect[2] - at.plan.pad(),
                        Item::Message => {
                            let text = at.text.map_or(0., |i| columns(&texts[i]));
                            sum += planned + text;
                            check(
                                e.rect[2] >= planned + text - 0.5,
                                format!("{item:?} has {} of {planned}", e.rect[2]),
                            );
                        }
                        _ => {
                            sum += planned;
                            check(
                                (e.rect[2] - planned).abs() < 0.5,
                                format!("{item:?} is {}, not {planned}", e.rect[2]),
                            );
                        }
                    }
                }
                // The width that the plan counts on is that of the window,
                // with what the message has over.
                let button = find(&all, "devices").map_or(0., |e| e.rect[2]);
                let message = find(&all, "strip-format").map_or(0., |e| e.rect[2]);
                let before = c.size(Item::Message, at.plan, at.meters, at.long);
                let counted = c.around(at.plan, at.meters, at.long) + button + message;
                check(
                    (counted - before - w).abs() < 1.,
                    format!("counts on {}", counted - before),
                );
                // With its gaps, what is left over is in the message.
                let gaps = at.plan.gap() * (items.len() - 1) as f32;
                let sum = sum + gaps + 2. * at.plan.edge();
                check(sum <= w + 0.5, format!("adds up to {sum}"));
                seen += 1;
            }
        });
        assert_eq!(seen, 7 * 4 * 4 * 4 * 3);
        let count = issues.len();
        issues.truncate(20);
        assert!(count == 0, "{count} of {seen}\n{}", issues.join("\n"));
    }

    /// Where the card of the guide is not drawn, the strip has the count of its steps, the
    /// way on and the way out of it, whatever else there is to say: beside each other, or
    /// in the menu of the count.
    #[test]
    fn the_guide_fits_alone_at_every_width_and_in_every_state() {
        fn guided(s: &mut State) {
            s.guide.stage = Stage::At(crate::app::guide::Step::Compare);
            s.guide.shown.away.set(crate::app::guide::Away::NoRoom);
        }
        let mut forms = [0; 3];
        let mut issues = vec![];
        let mut seen = 0;
        let mut check = |name: &str, scenes: &[Scene]| {
            let mut s = State::default();
            scenes.iter().for_each(|scene| scene(&mut s));
            guided(&mut s);
            for w in (355..=700).step_by(5).chain([853, 1000, 1280]) {
                let (c, _, at) = laid(&s, w as f32);
                let items = c.items(at.plan, at.meters);
                let devices = c.least(0, at.plan).min(at.devices);
                let sum = c.around(at.plan, at.meters, at.long) + devices;
                if sum > w as f32 + 0.5 {
                    let parts: Vec<_> = items
                        .iter()
                        .map(|i| (i, c.size(*i, at.plan, at.meters, at.long)))
                        .collect();
                    issues.insert(0, format!("{name}/{w}: {sum}, {parts:?}"));
                }
                let guide: Vec<_> = items
                    .iter()
                    .filter(|item| {
                        let own = [Item::Step, Item::PassStep, Item::ExitGuide, Item::GuideMenu];
                        own.contains(item)
                    })
                    .collect();
                let form = match &guide[..] {
                    [Item::Step, Item::PassStep, Item::ExitGuide] => 0,
                    [Item::GuideMenu] if c.step(at.plan) == "03/05" => 1,
                    [Item::GuideMenu] if c.step(at.plan) == "3/5" => 2,
                    _ => {
                        issues.push(format!("{name}/{w}: {guide:?}, {at:?}"));
                        continue;
                    }
                };
                // Side by side wherever there is room for that.
                let beside = Strip {
                    alone: Alone::Apart,
                    ..at.plan
                };
                let beside = c.around(beside, at.meters, at.long) + devices;
                // The format can be brief for that.
                let text = at.text.map_or(0., |i| {
                    let texts = message(&s, at.plan.delay == Delay::Merged).texts;
                    columns(&texts[i.max(texts.len().saturating_sub(2))])
                });
                if form > 0 && beside + text <= w as f32 {
                    issues.push(format!("{name}/{w}: only a menu, {at:?}"));
                }
                // The count of dropouts is the last thing to go for it.
                let least = w < 400 && !c.over.is_empty() && name.starts_with("unconfirmed");
                if !at.plan.count && !least {
                    issues.push(format!("{name}/{w}: no count of dropouts"));
                }
                forms[form] += 1;
                seen += 1;
            }
        };
        let states: [(&str, Scene); 5] = [
            ("stopped", nothing),
            ("starting", starting),
            ("lost", lost),
            ("waiting", waiting),
            ("stuck", stuck),
        ];
        let extras: [(&str, Scene); 3] = [
            ("alone", nothing),
            ("warned", warned),
            ("everything", everything),
        ];
        for (name, state) in states {
            for (more, extra) in extras {
                check(&format!("{name}, {more}"), &[long, state, extra]);
            }
        }
        running_states(|_, name, scenes| check(name, scenes));
        let count = issues.len();
        issues.truncate(20);
        assert!(
            count == 0,
            "{count} of {seen}, {forms:?}\n{}",
            issues.join("\n")
        );
        assert!(forms.iter().all(|seen| *seen > 0), "{forms:?}");
    }

    #[test]
    fn the_first_dropout_moves_nothing() {
        let mut rt = strip(&[]);
        for engine in [live as Scene, edited] {
            for extra in [quiet as Scene, clipped, warned, everything] {
                restage(&mut rt, &[short, engine, quiet, extra, |s| count(s, 0)]);
                for w in widths(2).chain(NARROW) {
                    rt.update(|s, _| count(s, 0));
                    let before = at(&mut rt, w);
                    assert!(find(&before, "xruns").is_none());
                    for dropouts in [1, 7, 120, 5000] {
                        rt.update(|s, _| count(s, dropouts));
                        let mut after = at(&mut rt, w);
                        let flag = find(&after, "xruns").expect("flag").clone();
                        let place = find(&after, "strip-xruns").expect("place").rect;
                        assert!(flag.rect[0] >= place[0] - 0.1, "{w}: {dropouts}");
                        assert!((right(&flag) - place[0] - place[2]).abs() < 0.1, "{w}");
                        after.retain(|e| !e.path.contains("strip-xruns/"));
                        let places = |all: &[ElementInfo]| -> Vec<_> {
                            all.iter().map(|e| (e.path.clone(), e.rect)).collect()
                        };
                        assert_eq!(places(&before), places(&after), "{w}: {dropouts}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_volume_has_one_size_in_every_state_and_window() {
        let mut size = None;
        for faders in [false, true] {
            let mut rt = if faders { plain(&[]) } else { strip(&[]) };
            for state in [nothing as Scene, live, slow, changing, lost] {
                for extra in [quiet as Scene, everything] {
                    restage(&mut rt, &[short, state, extra]);
                    for w in widths(3).chain(NARROW) {
                        let all = at(&mut rt, w);
                        let sizes = ["volume-down", "master-level", "volume-up"]
                            .map(|key| find(&all, key).expect(key).rect[2]);
                        assert_eq!(*size.get_or_insert(sizes), sizes, "{w}");
                    }
                }
            }
        }
    }

    /// Whether the levels show or not, the state, the devices, a warning and an
    /// update are the same.
    #[test]
    fn the_levels_never_cost_the_state_the_devices_or_a_warning() {
        let mut issues = vec![];
        let mut seen = 0;
        running_states(|_, name, scenes| {
            let mut s = State::default();
            scenes.iter().for_each(|scene| scene(&mut s));
            for w in (355..=1920).step_by(35).map(|w| w as f32) {
                let (c, said, with) = laid(&s, w);
                let (_, without) = plain_layout(&c, &said, w);
                seen += usize::from(with.meters != Meters::NONE);
                let mut check = |ok: bool, what: &str| {
                    if !ok {
                        issues.push(format!("{name}/{w}: {what}, {with:?}, {without:?}"));
                    }
                };
                let (a, b) = (with.plan, without.plan);
                check(c.word(a) == c.word(b), "the state is not the same");
                check(c.flags(a) == c.flags(b), "a flag is gone");
                check(a.route == b.route, "the names are gone");
                // Without a device the button says less, not a name.
                let kept = c.route.is_none() || with.devices >= without.devices - 0.1;
                check(kept, "the names are cut");
                check(with.text.is_some() == without.text.is_some(), "no format");
            }
        });
        issues.truncate(20);
        assert!(issues.is_empty(), "{}", issues.join("\n"));
        assert!(seen > 5000, "only {seen} with levels");
    }

    #[test]
    fn the_strip_has_the_levels_and_dropouts_that_it_has_room_for() {
        let mut rt = strip(&[short, live, quiet, |s| {
            dropped(s);
            s.levels.clear_dropouts();
        }]);
        for (w, load) in [(533., false), (800., false), (1280., true), (1600., true)] {
            let all = at(&mut rt, w);
            for (key, name) in [("meter-in", "Input peak"), ("meter-out", "Output peak")] {
                let meter = find(&all, key).unwrap_or_else(|| panic!("{w}: no {key}"));
                assert_eq!((meter.role, meter.focusable), ("meter", false));
                assert_eq!(meter.label.as_deref(), Some(name));
            }
            assert!(find(&all, "xruns").is_none());
            assert!(!load || find(&all, "strip-load").is_some(), "{w}");
        }
        rt.update(|s, _| {
            *s = State::default();
            [short, live, quiet, dropped].iter().for_each(|it| it(s));
        });
        for w in widths(0) {
            let all = at(&mut rt, w);
            let flag = find(&all, "xruns").unwrap_or_else(|| panic!("{w}: no flag"));
            assert_eq!(
                flag.label.as_deref(),
                Some("12 xruns. Clear the dropout count")
            );
            // A count of twelve costs the levels nothing.
            let levels = find(&all, "meter-in").is_some();
            assert!(w < 1000. || levels, "{w}");
            rt.update(|s, _| s.levels.clear_dropouts());
            let without = at(&mut rt, w);
            assert!(find(&without, "xruns").is_none());
            assert_eq!(find(&without, "meter-in").is_some(), levels, "{w}");
            restage(&mut rt, &[short, live, quiet, dropped]);
        }
        at(&mut rt, 1920.);
        press(&mut rt, "xruns");
        assert!(rt.state.levels.dropouts() == 0 && find(&now(&rt), "xruns").is_none());
        // Without audio there is nothing to measure.
        rt.update(|s, _| {
            dropped(s);
            s.session.running = false;
            s.session.status = Status::Stopped;
        });
        for w in [533., 1600.] {
            let all = at(&mut rt, w);
            for key in [
                "meter-in",
                "meter-out",
                "xruns",
                "strip-xruns",
                "strip-load",
            ] {
                assert!(find(&all, key).is_none(), "{w}: {key}");
            }
        }
    }

    /// A side that clipped shows its level too, beside the way to clear it.
    #[test]
    fn a_side_that_clipped_keeps_its_meter() {
        for (input, output) in [(true, false), (false, true), (true, true)] {
            let mut rt = strip(&[short, live]);
            rt.update(|s, _| clip(s, input, output));
            for w in [700., 853.34, 1024., 1280., 1330., 1920.] {
                let all = at(&mut rt, w);
                let meters: Vec<_> = all.iter().filter(|e| e.role == "meter").collect();
                let names: Vec<_> = meters.iter().filter_map(|e| e.label.as_deref()).collect();
                assert_eq!(names, ["Input peak", "Output peak"], "{w}");
                assert!(meters.iter().all(|e| e.rect == e.visible), "{w}");
                // The reset has the key that a side has by itself.
                for (key, clipped) in [("in", input), ("out", output)] {
                    let own = find(&all, &format!("strip-level-{key}"));
                    assert_eq!(own.is_some(), clipped, "{w}: {key}");
                }
                let mut keys: Vec<_> = all.iter().filter_map(|e| e.key.clone()).collect();
                keys.retain(|key| key.starts_with("meter-") || key.starts_with("strip-"));
                let count = keys.len();
                keys.sort();
                keys.dedup();
                assert_eq!(keys.len(), count, "{w}: a key is there twice");
            }
        }
    }

    #[test]
    fn a_warning_and_an_update_outlast_the_guide_and_the_delay() {
        for (scenes, name) in [
            (&[short as Scene, live, quiet] as &[Scene], "live"),
            (&[long, live, quiet], "a long route"),
            (&[short, live, dropped], "dropouts"),
            (&[short, live, clipped], "clipped"),
            (&[short, edited, clipped, dropped], "everything"),
            (&[short, starting, clipped], "starting"),
            (&[short, stopping, clipped], "stopping"),
            (&[short], "stopped"),
            (&[], "no device"),
        ] {
            let mut seen = 0;
            for flags in [
                &[warned as Scene] as &[Scene],
                &[offered],
                &[warned, offered],
            ] {
                let mut rt = strip(&[flags, scenes].concat());
                for w in widths(0) {
                    let all = at(&mut rt, w);
                    // One flag for both is the last form that they have.
                    let both = find(&all, "strip-review").is_some();
                    let has = |key: &str| both || find(&all, key).is_some();
                    let at = format!("{name} at {w}");
                    assert!(!both || flags.len() == 2, "{at}");
                    assert!(flags.len() == 1 || has("insert-advice"), "{at}");
                    assert!(flags.len() == 1 || has("available-update"), "{at}");
                    let one = has("insert-advice") || has("available-update");
                    assert!(one, "{at}");
                    seen += usize::from(both);
                    // The guide goes first. The keyboard still has it.
                    assert!(!both || find(&all, "help").is_none(), "{at}");
                }
            }
            assert!(seen > 0 || name != "everything", "{name}: never merged");
        }
    }

    #[test]
    fn one_flag_leads_to_the_warning_and_to_the_update() {
        for (id, dialog) in [("inserts", Dialog::Devices), ("update", Dialog::Updates)] {
            let mut rt = strip(&[short, edited, everything, dropped]);
            let all = at(&mut rt, 533.);
            let flag = find(&all, "strip-review").expect("one flag");
            let name = flag.label.clone().unwrap();
            assert!(
                name.starts_with("Review") && name.contains("inserts"),
                "{name}"
            );
            press(&mut rt, "strip-review");
            let open = rt.popup_menu().expect("menu");
            assert!(open.find("inserts").is_some() && open.find("update").is_some());
            rt.resolve_popup(Some(id)).unwrap();
            rt.frame(0.016);
            assert_eq!(rt.state.dialog, dialog);
        }
    }

    /// Not even the smallest window leaves out that there is something to see to, or
    /// that a state is one. The format goes before the brackets do.
    #[test]
    fn a_warning_and_the_brackets_of_the_state_stay_in_the_smallest_window() {
        let mut issues = vec![];
        let mut bare = 0;
        running_states(|_, name, scenes| {
            let mut s = State::default();
            scenes.iter().for_each(|scene| scene(&mut s));
            for w in (355..=640).step_by(5).map(|w| w as f32) {
                let (c, _, at) = laid(&s, w);
                let [advice, offer, both] = c.flags(at.plan);
                // But for a stop that is not confirmed, with an overload as well.
                let urgent = name.starts_with("unconfirmed") && !c.over.is_empty() && w < 390.;
                if c.warned && !advice && !both || c.offer.is_some() && !offer && !both {
                    if !urgent {
                        issues.push(format!("{name}/{w}: nothing says it"));
                    }
                }
                if !at.plan.brackets {
                    bare += 1;
                    if at.text.is_some() || w >= 427. {
                        issues.push(format!("{name}/{w}: a state without brackets"));
                    }
                }
            }
        });
        issues.truncate(20);
        assert!(issues.is_empty(), "{bare}, {}", issues.join("\n"));
        for (what, extra, dialog) in [
            ("inserts", warned as Scene, Some(Dialog::Devices)),
            ("update", offered, Some(Dialog::Updates)),
            ("both", everything, None),
        ] {
            let mut rt = strip(&[short, live, clipped, dropped, extra, |s| {
                clip(s, true, true)
            }]);
            let all = at(&mut rt, 355.);
            let flag = find(&all, "strip-review").unwrap_or_else(|| panic!("{what}"));
            let inside = format!("{}/", flag.path);
            let sign = all.iter().find(|e| e.path.starts_with(&inside)).map(words);
            assert_eq!(sign, Some("!"), "{what}");
            assert!(
                flag.rect == flag.visible && flag.rect[2] >= 24.,
                "{what}: {flag:?}"
            );
            assert!(crate::ui::heard::audit(&rt).is_empty(), "{what}");
            press(&mut rt, "strip-review");
            match dialog {
                Some(dialog) => assert_eq!(rt.state.dialog, dialog, "{what}"),
                None => assert!(rt.popup_menu().is_some(), "{what}"),
            }
        }
    }

    /// The levels go from one place to another only once.
    #[test]
    fn the_levels_stay_stacked_while_the_window_narrows() {
        let mut issues = vec![];
        let mut seen = 0;
        running_states(|_, name, scenes| {
            let mut s = State::default();
            scenes.iter().for_each(|scene| scene(&mut s));
            let mut stacked = None;
            for w in (355..=1920).rev().step_by(9).map(|w| w as f32) {
                let (.., at) = laid(&s, w);
                let meters = at.meters;
                if meters.stacked {
                    stacked.get_or_insert(w);
                    seen += 1;
                } else if let Some(from) = stacked.filter(|_| meters.bar > 0. && meters.all) {
                    issues.push(format!("{name}: stacked at {from}, side by side at {w}"));
                }
            }
        });
        let count = issues.len();
        issues.truncate(20);
        assert!(
            count == 0 && seen > 5000,
            "{count}, {seen}\n{}",
            issues.join("\n")
        );
    }

    #[test]
    fn every_caption_of_the_strip_has_the_same_space_after_it() {
        let mut rt = strip(&[short, live, quiet, |s| count(s, 0)]);
        let gap = |all: &[ElementInfo], caption: &str| {
            let texts = || all.iter().filter(|e| e.text.is_some() && e.rect[2] > 0.);
            // The last one, because a meter has the name `out` too.
            let own = texts()
                .filter(|e| e.text.as_deref() == Some(caption))
                .last()?;
            let after = texts().filter(|e| e.rect[0] > own.rect[0]);
            let next = after.map(|e| e.rect[0]).fold(f32::MAX, f32::min);
            Some(next - right(own))
        };
        let all = at(&mut rt, 1920.);
        for caption in ["drv:", "fmt:", "cpu:", "rtl:", "out"] {
            let gap = gap(&all, caption).unwrap_or_else(|| panic!("no {caption}"));
            assert!((gap - COLUMN).abs() < 0.6, "{caption}: {gap}");
        }
        // The name of the volume outlasts those of the rest.
        for w in widths(1) {
            let all = at(&mut rt, w);
            let volume = format!("{}/", find(&all, "master-output").unwrap().path);
            let has = |text: &str| all.iter().any(|e| e.text.as_deref() == Some(text));
            let out = all
                .iter()
                .any(|e| e.path.starts_with(&volume) && e.text.as_deref() == Some("out"));
            let more = ["drv:", "fmt:", "rtl:", "[ guide ]"]
                .iter()
                .any(|it| has(it));
            assert!(out || !more, "{w}");
            assert!(out || w < 900., "{w}");
        }
    }

    #[test]
    fn the_strip_has_the_menu_that_it_always_had() {
        for (id, dialog) in [
            ("devices", Dialog::Devices),
            ("settings", Dialog::Preferences),
        ] {
            let mut rt = strip(&[short, live]);
            at(&mut rt, 1280.);
            rt.secondary_down(500., 15.);
            rt.secondary_up(500., 15.);
            rt.frame(0.016);
            assert!(rt.popup_menu().expect("menu").find(id).is_some());
            rt.resolve_popup(Some(id)).unwrap();
            rt.frame(0.016);
            assert_eq!(rt.state.dialog, dialog);
        }
    }

    /// The names of ordinary devices are whole before the format says more, and
    /// before any of the strip is empty.
    #[test]
    fn names_are_not_cut_beside_empty_space() {
        // Nearly as long as the button ever gets.
        let middling: Scene = |s| {
            device(s, "Line 1 (USB Audio CODEC)", "Speakers (USB Audio CODEC)");
        };
        let mut rt = strip(&[]);
        // Other widths for each of them.
        let mut first = 640;
        for names in [short as Scene, middling] {
            for state in [live as Scene, edited, slow, nothing] {
                for extra in [quiet as Scene, clipped, warned] {
                    restage(&mut rt, &[names, state, extra]);
                    first = 640 + (first - 640 + 7) % 37;
                    for w in (first..=1920).step_by(37).map(|w| w as f32) {
                        let all = at(&mut rt, w);
                        let cut = all
                            .iter()
                            .any(|e| e.text_cut && e.path.contains("strip-route"));
                        let text = find(&all, "status-message").unwrap();
                        let spare = text.rect[2] - columns(words(text));
                        assert!(!cut || spare < 1., "{w}: {spare} points are empty");
                        // Nor does the format say more where a brief one would
                        // leave enough for all of the names.
                        let (c, said, at) = laid(&rt.state, w);
                        let missing = c.whole(at.plan).map_or(0., |all| all - at.devices);
                        let [full, brief, ..] = &said[0].texts[..] else {
                            continue;
                        };
                        let over = columns(full) - columns(brief);
                        let brief = !words(text).contains("smp");
                        assert!(!cut || brief || missing > over, "{w}: {missing}");
                    }
                }
            }
        }
        // 1280 by 768 at 150%, with the levels here.
        restage(&mut rt, &[short, live, quiet]);
        let all = at(&mut rt, 853.34);
        assert!(all.iter().all(|e| !e.text_cut));
        assert!(find(&all, "devices-output").is_some() && find(&all, "meter-in").is_some());
    }

    /// Lowercase in the strip's face, and as Windows has it for everyone else.
    #[test]
    fn the_strip_draws_names_in_lowercase_and_says_them_as_they_are() {
        let mut rt = strip(&[short, live]);
        at(&mut rt, 1280.);
        assert_eq!(
            heard::hear(&rt, "devices").name,
            "Devices: USB microphone → Headphones (USB DAC)"
        );
        // What is painted is the same as for names typed in lowercase.
        let paint = |rt: &Runtime<State>| -> Vec<String> {
            rt.instances().iter().map(|it| format!("{it:?}")).collect()
        };
        let mut same = |a: &[Scene], b: &[Scene]| {
            let both = [a, b].map(|scenes| {
                restage(&mut rt, scenes);
                at(&mut rt, 1280.);
                paint(&rt)
            });
            assert!(both[0].len() > 20);
            both[0] == both[1]
        };
        let small: Scene = |s| device(s, "usb microphone", "headphones (usb dac)");
        assert!(same(&[short, live], &[small, live]));
        assert!(same(&[short, waiting], &[small, waiting]));
        assert!(!same(
            &[short, live],
            &[|s| device(s, "usb line", "tv"), live]
        ));
        let mut rt = header(&[saved]);
        at(&mut rt, 1280.);
        let before = paint(&rt);
        rt.update(|s, _| s.files.current = Some("podcast".into()));
        rt.frame(0.016);
        assert_eq!(paint(&rt), before);
        rt.update(|s, _| s.files.current = Some("Podcast".into()));
        rt.frame(0.016);
        assert_eq!(heard::hear(&rt, "active-preset").name, "Preset Podcast");
    }

    #[test]
    fn the_faders_own_the_overload_lights_while_they_show() {
        let mut rt = plain(&[short, live, clipped]);
        for w in widths(0) {
            let all = at(&mut rt, w);
            assert!(find(&all, "meter-in").is_none() && find(&all, "meter-out").is_none());
        }
    }

    #[test]
    fn the_strip_has_named_accessible_controls() {
        for w in [533., 853.34, 1280., 1920.] {
            for state in [nothing as Scene, live, stuck] {
                let mut rt = strip(&[short, state, everything]);
                at(&mut rt, w);
                let issues = crate::ui::heard::audit(&rt);
                assert!(issues.is_empty(), "{w} {:?}", issues.first());
            }
        }
    }

    // ---- Header ----

    fn saved(s: &mut State) {
        s.files.presets = vec!["Broadcast".into(), "Podcast".into(), "Stage left".into()];
        s.files.current = Some("Podcast".into());
    }
    fn lengthy(s: &mut State) {
        s.files.current =
            Some("Sunday service - main hall, two vocals, acoustic guitar and stream mix".into());
    }
    fn unsaved(s: &mut State) {
        s.editor.dirty = true;
    }

    #[test]
    fn the_header_fits_and_holds_still_at_every_width() {
        let engine: [Scene; 6] = [nothing, starting, live, edited, stuck, lost];
        let patch: [&[Scene]; 5] = [
            &[],
            &[unsaved],
            &[saved],
            &[lengthy, unsaved],
            &[lengthy, |s| s.license.is_pro = true],
        ];
        let mut issues = vec![];
        // Where each control is with nothing open and the audio stopped.
        let mut places: Vec<Vec<(String, [f32; 4])>> = vec![];
        let mut rt = header(&[]);
        for (i, engine) in engine.into_iter().enumerate() {
            for (j, patch) in patch.into_iter().enumerate() {
                let mut scenes = patch.to_vec();
                scenes.push(engine);
                restage(&mut rt, &scenes);
                for (k, w) in widths(0).enumerate() {
                    let all = at(&mut rt, w);
                    let mut found = faults(&all, "title-bar", &["active-preset"]);
                    for key in [
                        "active-preset",
                        "save",
                        "headphones",
                        "run",
                        "settings",
                        "minimize",
                        "maximize",
                        "close",
                    ] {
                        if find(&all, key).is_none() {
                            found.push(format!("no {key}"));
                        }
                    }
                    if rt.state.editor.dirty {
                        let button = find(&all, "active-preset").unwrap();
                        let star = find(&all, "unsaved").expect("star");
                        if right(star) > right(button) - 20. || star.visible[2] < star.rect[2] {
                            found.push("a long name hides that it is unsaved".into());
                        }
                    }
                    // Also those that are off. The licence is as wide as its plan.
                    let controls = all.iter().filter(|e| e.role == "button");
                    let place: Vec<_> = controls
                        .filter(|e| e.key.as_deref() != Some("license"))
                        .map(|e| (e.key.clone().unwrap_or_default(), e.rect))
                        .collect();
                    if places.len() <= k {
                        places.push(place);
                    } else if !rt.state.license.is_pro && places[k] != place {
                        found.push("a control moved".into());
                    }
                    issues.extend(found.into_iter().map(|it| format!("{i}.{j}/{w}: {it}")));
                }
            }
        }
        let count = issues.len();
        issues.truncate(30);
        assert!(count == 0, "{count} issues\n{}", issues.join("\n"));
    }

    /// The widths of the smallest windows with a large interface.
    const NARROW: [f32; 12] = [
        355., 366., 375., 400., 409., 426.67, 443., 455., 480., 503., 508., 520.,
    ];

    #[test]
    fn a_very_narrow_strip_cuts_nothing() {
        let states: [(&str, Scene); 10] = [
            ("stopped", nothing),
            ("starting", starting),
            ("live", live),
            ("edited", edited),
            ("slow", slow),
            ("stuck", stuck),
            ("lost", lost),
            ("waiting", waiting),
            ("failed", failed),
            ("reading", reading),
        ];
        let mut issues = vec![];
        let mut rt = strip(&[]);
        for (name, state) in states {
            for extra in [nothing, clipped, everything] {
                restage(&mut rt, &[short, state, extra]);
                for w in NARROW {
                    let all = at(&mut rt, w);
                    for fault in faults(&all, "status-bar", &["devices"]) {
                        issues.push(format!("{name}/{w}: {fault}"));
                    }
                    let text = find(&all, "status-message").expect("message");
                    let name = heard::hear(&rt, "status-message").name;
                    assert!(!name.is_empty(), "{name}/{w}");
                    let help = text.help.as_deref().map(sentence);
                    assert!(!words(text).is_empty() || help == Some(drawn(&name)), "{w}");
                }
            }
        }
        assert!(issues.is_empty(), "{}", issues.join("\n"));
    }

    #[test]
    fn a_very_narrow_header_keeps_the_settings_and_the_controls_of_the_window() {
        let engine: [Scene; 6] = [nothing, starting, live, stuck, lost, |s| {
            stuck(s);
            s.session.device = None;
        }];
        for engine in engine {
            let mut rt = header(&[lengthy, unsaved, engine]);
            let mut count = 0;
            for w in NARROW {
                let all = at(&mut rt, w);
                let issues = faults(&all, "title-bar", &["active-preset"]);
                assert!(issues.is_empty(), "{w}: {issues:?}");
                for key in ["run", "settings", "minimize", "maximize", "close"] {
                    let e = find(&all, key).unwrap_or_else(|| panic!("{w}: no {key}"));
                    assert!(e.rect[0] >= 0. && right(e) <= w, "{w}: {key} {:?}", e.rect);
                    assert_eq!(e.rect, e.visible, "{w}: {key}");
                }
                assert!(find(&all, "active-preset").unwrap().rect[2] >= 100., "{w}");
                // Its name is the whole one, whatever it reads.
                let run = find(&all, "run").unwrap().label.clone().unwrap();
                assert!(run.contains("audio") || !run.contains("Stop ") || run == "Retry stop");
                // The wider, the more there is.
                let shown = all.iter().filter(|e| e.role == "button").count();
                assert!(shown >= count, "{w}: {shown} after {count}");
                count = shown;
                assert!(w < 443. || find(&all, "headphones").is_some(), "{w}");
            }
        }
    }

    #[test]
    fn a_narrower_header_drops_the_least_useful_first() {
        // With unsaved edits too, whose star takes some of its room.
        let mut rt = header(&[saved, unsaved, |s| {
            s.files.current = Some("Broadcast".into())
        }]);
        let mut wide: Vec<f32> = (0..3).flat_map(widths).collect();
        wide.sort_by(f32::total_cmp);
        let mut before = 0;
        for w in wide {
            let all = at(&mut rt, w);
            let text = |text: &str| all.iter().any(|e| words(e) == text);
            // A name of an ordinary length is whole in any window.
            assert!(all.iter().all(|e| !e.text_cut), "{w}");
            // From what stays longest to what goes first.
            let parts = [
                text("[ save ]"),
                text("patchtray"),
                text("[ settings ]"),
                find(&all, "license").is_some(),
                find(&all, "to-tray").is_some(),
                text("[ extra output ]"),
                text("[ rename ]") && text("[ del ]"),
                text("[ to tray ]"),
                find(&all, "save-menu").is_some(),
            ];
            let count = parts.iter().filter(|shown| **shown).count();
            assert!(parts[..count].iter().all(|shown| *shown), "{w}: {parts:?}");
            assert!(count >= before, "{w}: {parts:?}");
            before = count;
            assert!(w < 853. || count >= 5, "{w}: {parts:?}");
            assert!(w < 1280. || count == 9, "{w}: {parts:?}");
            if let Some(tray) = find(&all, "to-tray") {
                assert_eq!(tray.label.as_deref(), Some("Hide to tray"));
                // Without a tray icon the window is minimised, not hidden.
                let help = tray.help.as_deref().unwrap();
                assert!(help.ends_with("Audio keeps running while the window is away."));
            }
        }
    }

    #[test]
    fn the_extra_output_says_its_state_without_words_too() {
        let states = [
            copy(false, false, false, false),
            copy(false, false, true, false),
            copy(false, false, true, true),
            copy(false, true, false, false),
            copy(true, false, false, false),
        ];
        for (i, a) in states.iter().enumerate() {
            // The words fit the button, and the signs differ by more than colour.
            assert!(columns(a.0) <= columns("extra output"), "{}", a.0);
            assert!(states[..i].iter().all(|b| a.0 != b.0 && a.1 != b.1));
        }
    }

    #[test]
    fn rename_and_delete_need_a_preset_and_act_on_the_open_one() {
        let mut rt = header(&[]);
        let all = at(&mut rt, 1280.);
        for key in ["rename-current", "delete-current"] {
            assert!(find(&all, key).unwrap().disabled, "{key}");
            press(&mut rt, key);
            assert_eq!(rt.state.dialog, Dialog::None);
        }
        for (key, dialog) in [
            ("rename-current", Dialog::Rename),
            ("delete-current", Dialog::Delete),
        ] {
            let mut rt = header(&[saved]);
            at(&mut rt, 1280.);
            press(&mut rt, key);
            assert_eq!(rt.state.dialog, dialog);
            assert_eq!(rt.state.files.target, "Podcast");
        }
        assert!(crate::ui::heard::audit(&rt).is_empty());
    }

    /// Opens the menu of the presets, as a pointer or the keyboard does.
    fn menu(rt: &mut Runtime<State>, key: Option<Key>) {
        if let Some(key) = key.clone() {
            rt.update(|s, tx| s.steady.tab_to(tx, "active-preset", true));
            rt.frame(0.016);
            stroke(rt, key);
        } else {
            press(rt, "active-preset");
        }
        assert!(rt.popup_menu().is_some(), "{key:?}");
    }

    #[test]
    fn the_preset_menu_opens_with_the_pointer_and_with_keys() {
        for key in [
            None,
            Some(Key::Enter),
            Some(Key::Text(" ".into())),
            Some(Key::Down),
        ] {
            let mut rt = header(&[saved, unsaved]);
            at(&mut rt, 1280.);
            menu(&mut rt, key.clone());
            let open = rt.popup_menu().unwrap();
            for (id, name) in [("preset-0", "Broadcast"), ("preset-1", "Podcast")] {
                let item = open.find(id).expect(name);
                assert_eq!(item.title(), name);
                assert_eq!(item.is_checked(), name == "Podcast");
            }
            // The header has buttons for these.
            assert!(open.find("rename").is_none() && open.find("delete").is_none());
            // Unsaved changes are never dropped without a question.
            rt.resolve_popup(Some("preset-2")).unwrap();
            rt.frame(0.016);
            assert_eq!(rt.state.dialog, Dialog::Discard, "{key:?}");
            assert_eq!(rt.state.after_discard.as_deref(), Some("Stage left"));

            // Closing the menu does nothing and leaves focus where it was.
            let mut rt = header(&[saved, unsaved]);
            at(&mut rt, 1280.);
            menu(&mut rt, key.clone());
            rt.resolve_popup(None).unwrap();
            rt.frame(0.016);
            assert_eq!(rt.state.dialog, Dialog::None);
            if key.is_some() {
                let all = now(&rt);
                assert!(find(&all, "active-preset").unwrap().focused, "{key:?}");
            }
        }
    }

    #[test]
    fn the_preset_menus_say_what_they_are_about_and_have_the_hints() {
        let mut rt = header(&[saved]);
        at(&mut rt, 640.);
        menu(&mut rt, None);
        let open = rt.popup_menu().unwrap();
        let badge = |id: &str| open.find(id).expect(id).badge_text().map(str::to_owned);
        let hint = |command| crate::shortcuts::hint(&rt.state.settings, command);
        assert_eq!(badge("new"), hint(crate::shortcuts::Command::New));
        assert_eq!(badge("save-as"), hint(crate::shortcuts::Command::SaveAs));
        assert!(open.find("delete").unwrap().is_destructive());
        assert!(!open.find("rename").unwrap().is_destructive());
        rt.resolve_popup(None).unwrap();
        rt.frame(0.016);
    }

    /// Next to the button that saves, or with the secondary button on it.
    #[test]
    fn the_other_ways_to_save_are_beside_the_first_one() {
        type Open = fn(&mut Runtime<State>);
        let ways: [(f32, Open); 3] = [
            (1280., |rt| press(rt, "save-menu")),
            (1280., |rt| {
                rt.update(|s, tx| s.steady.tab_to(tx, "save-menu", true));
                rt.frame(0.016);
                stroke(rt, Key::Enter);
            }),
            (640., |rt| {
                let (x, y) = rt.find("save").unwrap();
                rt.secondary_down(x, y);
                rt.secondary_up(x, y);
                rt.frame(0.016);
            }),
        ];
        for (w, open) in ways {
            // Without a preset, saving asks for a name.
            let mut rt = header(&[]);
            at(&mut rt, w);
            open(&mut rt);
            let title = |rt: &Runtime<State>, id: &str| {
                let menu = rt.popup_menu().expect("menu");
                menu.find(id).map(|item| item.title().to_owned())
            };
            assert_eq!(title(&rt, "save").as_deref(), Some("Save…"));
            rt.resolve_popup(Some("save")).unwrap();
            rt.frame(0.016);
            assert_eq!(rt.state.dialog, Dialog::Save);

            let mut rt = header(&[saved]);
            at(&mut rt, w);
            open(&mut rt);
            assert_eq!(title(&rt, "save").as_deref(), Some("Save to Podcast"));
            rt.resolve_popup(Some("save-as")).unwrap();
            rt.frame(0.016);
            assert_eq!(rt.state.dialog, Dialog::Save);

            // The menu named one preset. It never writes another.
            let mut rt = header(&[saved]);
            at(&mut rt, w);
            open(&mut rt);
            rt.update(|s, _| s.files.current = Some("Broadcast".into()));
            rt.resolve_popup(Some("save")).unwrap();
            rt.frame(0.016);
            assert!(!rt.state.files.pending && rt.state.message.is_empty());
        }
    }

    #[test]
    fn a_pick_opens_the_preset_that_the_menu_named() {
        let mut rt = header(&[saved, unsaved]);
        menu(&mut rt, None);
        // A preset saved or deleted meanwhile moves the others.
        rt.update(|s, _| {
            s.files.presets.remove(0);
        });
        rt.resolve_popup(Some("preset-1")).unwrap();
        rt.frame(0.016);
        assert_eq!(rt.state.after_discard.as_deref(), Some("Podcast"));
    }

    #[test]
    fn the_preset_menu_has_what_a_narrow_header_drops() {
        for (id, dialog) in [
            ("save-as", Dialog::Save),
            ("rename", Dialog::Rename),
            ("delete", Dialog::Delete),
        ] {
            let mut rt = header(&[saved]);
            assert!(find(&at(&mut rt, 640.), "rename-current").is_none());
            menu(&mut rt, Some(Key::Enter));
            rt.resolve_popup(Some(id)).unwrap();
            rt.frame(0.016);
            assert_eq!(rt.state.dialog, dialog, "{id}");
            assert!(id == "save-as" || rt.state.files.target == "Podcast");
        }
        let mut rt = header(&[saved]);
        rt.update(|s, _| s.inspector = true);
        menu(&mut rt, None);
        rt.resolve_popup(Some("browse")).unwrap();
        rt.frame(0.016);
        assert!(rt.state.panel == Panel::Presets && rt.state.sidebar && !rt.state.inspector);

        // Without a saved preset there is still something to do.
        let mut rt = header(&[]);
        at(&mut rt, 640.);
        menu(&mut rt, None);
        let open = rt.popup_menu().unwrap();
        assert!(open.find("new").is_some() && open.find("save-as").is_some());
        assert!(open.find("rename").is_none() && open.find("delete").is_none());
    }

    #[test]
    fn the_header_has_named_accessible_controls() {
        for w in [533., 853.34, 1280., 1920.] {
            for scenes in [&[] as &[Scene], &[saved, live], &[lengthy, unsaved, stuck]] {
                let mut rt = header(scenes);
                at(&mut rt, w);
                let issues = crate::ui::heard::audit(&rt);
                assert!(issues.is_empty(), "{w} {:?}", issues.first());
            }
        }
    }

    // ---- Notice and gain ----

    type Form = (f32, fn(&State, &mut Cx<State>) -> El, &'static [f32]);
    /// The message below the body of a small window, and on a board. Each with the
    /// least height that it may have, and with widths from the least on.
    const FORMS: [Form; 2] = [
        (
            105.,
            |s, cx| told(s, cx, false),
            &[355., 380., 427., 480., 514.],
        ),
        (
            160.,
            |s, cx| told(s, cx, true),
            &[
                209., 227., 243., 285., 350., 399., 420., 486., 560., 619., 620., 700., 880.,
            ],
        ),
    ];
    fn told(s: &State, cx: &mut Cx<State>, floats: bool) -> El {
        let (w, h) = cx.window_size();
        col()
            .size(w, h)
            .items_start()
            .child(notice(s, w, h, floats))
    }
    fn below(e: &ElementInfo) -> f32 {
        e.rect[1] + e.rect[3]
    }
    /// What the message is about is known. The words of a driver are not asked.
    #[test]
    fn the_answer_to_a_message_goes_by_the_state() {
        let at = |scene: &str| {
            let scenes = crate::scenes::SCENES.iter();
            let (_, fill) = scenes.clone().find(|(name, _)| *name == scene).unwrap();
            let mut s = State::default();
            fill(&mut s);
            s
        };
        let key = |s: &State| answer(s, true).map(|(_, word)| word);
        let mut s = at("blocked");
        assert!(!s.message.contains("blocked"));
        assert_eq!(key(&s), Some("blocked"));
        // The same failure, but nothing was blocked for it.
        s.files.quarantine.clear();
        assert_eq!(key(&s), None);
        // Another message has nothing to do with it.
        let mut s = at("blocked");
        s.fail("The preset could not be saved.");
        assert_eq!(key(&s), None);
        assert_eq!(key(&at("failed")), None);
        assert_eq!(key(&at("stopped-plugin")), Some("reload"));
        assert_eq!(key(&at("stop-unconfirmed")), Some("retry"));
        assert_eq!(key(&at("lost")), Some("devices"));
        assert_eq!(key(&at("settings-offer")), Some("settings"));
        // A license helps with its limits. The word "free" alone is not about one.
        let io = crate::graph_policy::FREE_TIER_IO_UPSELL_MESSAGE;
        for (message, word) in [
            (
                "Free includes one preset. Upgrade for more.",
                Some("license"),
            ),
            (io, Some("license")),
            ("This preset needs PatchTray Pro.", Some("license")),
            (
                "Check that folder's permissions and free space, then try again.",
                None,
            ),
        ] {
            let mut s = at("editor");
            s.fail(message);
            assert_eq!(key(&s), word, "{message}");
        }
    }

    #[test]
    fn a_notice_has_room_for_its_words_and_its_answer_at_every_width() {
        const LONG: &str = "The driver of the audio device did not answer in time. Another app may be using the device in exclusive mode. Close it, or choose another device, and start again.";
        let cases: [(&str, Option<&str>, Scene); 7] = [
            ("system // info", None, |s| s.notice("Preset saved.")),
            ("system // warning", Some("startup-settings"), |s| {
                s.notice("Settings imported. Audio starts manually.");
                s.show_startup_settings = true;
            }),
            ("system // error", None, |s| s.fail("Something went wrong.")),
            ("system // error", Some("retry-stop"), |s| {
                stuck(s);
                s.fail("The driver did not stop.");
            }),
            ("system // error", Some("review-blocked"), |s| {
                s.fail("The plug-in is blocked.")
            }),
            ("system // error", Some("review-license"), |s| {
                s.fail("This needs PatchTray Pro.")
            }),
            ("system // error", Some("review-devices"), |s| s.fail(LONG)),
        ];
        for (kind, action, scene) in cases {
            for (h, view, widths) in FORMS {
                let mut rt = driver(h, view, &[scene]);
                for w in widths {
                    at(&mut rt, *w);
                    // The size is reported after the frame that has it.
                    let all = at(&mut rt, *w);
                    let issues = faults(&all, "notice", &[]);
                    assert!(issues.is_empty(), "{w} {kind}: {issues:?}");
                    let kinds = find(&all, "notice-kind").expect("kind");
                    assert!(kind.ends_with(words(kinds)), "{w}: {}", words(kinds));
                    let text = find(&all, "notice-text").expect("text");
                    // Three lines, or all there are.
                    let more = find(&all, "notice-more").is_some();
                    assert!(
                        text.rect[3] >= if more { 48. } else { 16. },
                        "{w}: {}",
                        text.rect[3]
                    );
                    assert!(
                        text.rect[2] >= if more { 180. } else { 60. },
                        "{w}: {}",
                        text.rect[2]
                    );
                    assert!(below(find(&all, "notice").unwrap()) <= h, "{w} {kind}");
                    let dismiss = find(&all, "dismiss-notice").expect("dismiss");
                    assert_eq!(dismiss.label.as_deref(), Some("Dismiss message"));
                    if let Some(action) = action {
                        assert!(find(&all, action).is_some(), "{w}: no {action}");
                    }
                }
                let issues = crate::ui::heard::audit(&rt);
                assert!(issues.is_empty(), "{kind} {:?}", issues.first());
                press(&mut rt, "dismiss-notice");
                assert!(rt.state.message.is_empty());
            }
        }
    }

    /// About 300 characters, as the engine writes them.
    const LENGTHY: &str = "The audio device could not be opened with these settings. The driver reported that another application has exclusive control of the input. Close that application, or turn off exclusive mode for this device in the Windows sound settings, and then start the audio again. Your patch and its settings are not changed.";

    fn bar((h, view, _): Form, message: &'static str) -> Runtime<State> {
        let mut rt = driver(h, view, &[]);
        rt.update(|s, _| s.fail(message));
        rt.frame(0.016);
        rt
    }

    #[test]
    fn a_long_notice_shows_whole_lines_and_says_when_there_are_more() {
        assert!((290..330).contains(&LENGTHY.len()));
        let (mut fitted, mut scrolled) = (0, 0);
        for form in FORMS {
            let mut rt = bar(form, LENGTHY);
            for w in form.2 {
                at(&mut rt, *w);
                // The size is reported after the frame that has it.
                let all = at(&mut rt, *w);
                let text = find(&all, "notice-text").expect("text");
                let inside = format!("{}/", text.path);
                let words = all.iter().find(|e| e.path.starts_with(&inside)).unwrap();
                let (shown, whole) = (text.rect[3], words.rect[3]);
                // Lines are never cut, at the top or at the bottom.
                assert!((shown / LINE_HEIGHT).fract() < 0.01, "{w}: {shown}");
                assert!(shown >= 3. * LINE_HEIGHT || whole <= shown, "{w}: {shown}");
                assert!(text.rect[1] >= 0. && text.rect[1] + shown <= form.0, "{w}");
                let more = find(&all, "notice-more");
                assert_eq!(
                    more.is_some(),
                    whole > shown + 1.,
                    "{w}: {shown} of {whole}"
                );
                if more.is_some() {
                    scrolled += 1;
                } else {
                    fitted += 1;
                }
                let issues = faults(&all, "notice", &[]);
                assert!(issues.is_empty(), "{w}: {issues:?}");
            }
        }
        assert!(fitted > 3 && scrolled > 3, "{fitted} {scrolled}");
    }

    #[test]
    fn the_rest_of_a_long_notice_is_one_press_away() {
        for by_keys in [false, true] {
            let mut rt = bar(FORMS[0], LENGTHY);
            at(&mut rt, 427.);
            at(&mut rt, 427.);
            let mut pages = 0;
            loop {
                let more = find(&now(&rt), "notice-more").expect("more").clone();
                let name = more.label.unwrap();
                if name == "Back to the top of the message" {
                    break;
                }
                assert_eq!(name, "More of the message");
                let before = rt.state.notice_scroll.at;
                if by_keys {
                    rt.update(|s, tx| s.steady.tab_to(tx, "notice-more", true));
                    rt.frame(0.016);
                    stroke(&mut rt, Key::Text(" ".into()));
                } else {
                    press(&mut rt, "notice-more");
                }
                for _ in 0..60 {
                    rt.frame(0.016);
                }
                assert!(rt.state.notice_scroll.at > before, "{by_keys}");
                pages += 1;
                assert!(pages < 9);
            }
            // Again a whole line at the top.
            let at = rt.state.notice_scroll.at / LINE_HEIGHT;
            assert!((at - at.round()).abs() < 0.05, "{at}");
            press(&mut rt, "notice-more");
            for _ in 0..60 {
                rt.frame(0.016);
            }
            assert!(rt.state.notice_scroll.at < 1.);
            assert!(crate::ui::heard::audit(&rt).is_empty());
            // A short one that comes after it needs none of this.
            rt.update(|s, _| s.notice("Saved."));
            rt.frame(0.016);
            rt.frame(0.016);
            assert!(find(&now(&rt), "notice-more").is_none());
        }
    }

    #[test]
    fn a_gain_keeps_its_size_whatever_it_reads() {
        let mut rt = strip(&[short]);
        let mut size = None;
        for (gain, text) in [(-60., "-60.0 db"), (0., "0.0 db"), (12., "+12.0 db")] {
            rt.update(|s, _| s.session.output_gain = gain);
            for w in [533., 1280.] {
                let all = at(&mut rt, w);
                let box_ = find(&all, "master-level").expect("gain");
                assert!(box_.rect[3] >= 24.);
                let inside = format!("{}/", box_.path);
                let value = all.iter().find(|e| e.path.starts_with(&inside)).unwrap();
                assert_eq!(words(value), text);
                assert!(!value.text_cut && value.rect[2] <= box_.rect[2] - 2.);
                let ink = value.text_color.expect("ink");
                assert_eq!(ink == ORANGE, gain > 0., "{gain}");
                if w == 1280. {
                    assert_eq!(*size.get_or_insert(box_.rect), box_.rect);
                }
            }
        }
    }
}
