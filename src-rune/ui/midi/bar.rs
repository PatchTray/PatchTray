//! The bar at the foot of the window while a control is learned, as in the old
//! application. The window stays in sight above it, because one learns a control
//! by looking at what it is to move. None of that takes a press meanwhile.
//!
//! `State::learning` says when it is there. The settings are open instead where
//! there is a choice among many: what to control, and which devices to listen to.

use super::*;
use crate::mapping::{Action, Target};
use rune::{rich, Span, Transition};

/// The bar. It is the same one from the first step of learning to the last.
const BAR: &str = "learn-bar";
/// What scrolls in it where the window has no room for all of it.
const TEXT: &str = "learn-text";
const ACCEPT: &str = "midi-accept";
const CONFIRM: &str = "midi-confirm";
/// The head of the window and the strip at its foot, each with its line.
const HEAD_ROOM: f32 = 45.;
const FOOT_ROOM: f32 = 31.;
/// How much of what is between those two the bar always leaves in sight.
const KEPT: f32 = 54.;
/// How wide `[ cancel ]` is, whole. `[ close ]` and `[ back ]` take its place.
const WAY_OUT: f32 = 89.;
/// What the target has around it at the least.
const AIR: f32 = 8.;
const TYPE: TextStyle = LABEL.lh(16.);

/// The bar in a window of one size.
struct Room {
    width: f32,
    /// Where it ends, from the top of the window.
    end: f32,
    most: f32,
    /// The text and the answers are side by side.
    wide: bool,
}

impl Room {
    fn new(w: f32, h: f32) -> Self {
        let wide = w >= 640. && h >= 340.;
        let end = h - FOOT_ROOM - if wide { 6. } else { 4. };
        Self {
            width: (w - 32.).min(720.),
            end,
            most: (end - HEAD_ROOM - KEPT).clamp(96., 260.),
            wide,
        }
    }
}

/// Keeps where the bar lies, for the board and the inspector: they hold the
/// target clear of it. Before it was drawn once, that is where it is likely to be.
pub(in crate::ui) fn measure(s: &State, cx: &Cx<State>) {
    let at = s.learning().then(|| {
        let (w, h) = cx.window_size();
        let room = Room::new(w, h);
        let height = if room.wide { 95. } else { 108. };
        let usual = [(w - room.width) / 2., room.end - height, room.width, height];
        cx.window_layout(BAR).unwrap_or(usual)
    });
    s.midi.bar.set(at);
}

/// Where the bar begins, from the top of the window, if it covers any of what is
/// between `left` and `right`.
pub(in crate::ui) fn over(s: &State, left: f32, right: f32) -> Option<f32> {
    let [x, y, width, _] = s.midi.bar.get()?;
    (left < x + width && x < right).then_some(y)
}

/// How far a list at the side of the window, which ends above the strip at the
/// foot, has to go on for its last row to come out from under the bar.
pub(in crate::ui) fn below(s: &State, left: f32, right: f32) -> f32 {
    let end = s.editor.room.get().window.1 - FOOT_ROOM;
    over(s, left, right).map_or(0., |top| (end - top).max(0.) + AIR)
}

/// The view of a board of this size while a control is learned: moved no further
/// than it takes to have the target in sight beside the bar. The board itself
/// stays where it is, and is there again afterwards. `places` are those of the
/// target, the whole card first. The first that fits counts.
pub(in crate::ui) fn sight(s: &State, w: f32, h: f32, places: &[[f32; 4]]) -> [f32; 2] {
    let panel = s.editor.room.get().panels[0];
    let start = sidebar::RAIL + 1. + panel.map_or(0., |width| width + 1.);
    let shift = |[x, y, across, down]: [f32; 4]| {
        let aside = crate::editor::nearest(x, x + across, w, AIR);
        let left = start + x + aside;
        let free = over(s, left - AIR, left + across + AIR);
        let free = free.map_or(h, |top| (top - HEAD_ROOM).min(h));
        let fits = across <= w && down + 2. * AIR <= free;
        // With some air to the bar. Beside it there is nothing to keep clear of.
        let end = if free < h { free - AIR } else { h };
        let up = crate::editor::nearest(y, y + down, end, AIR);
        (fits, [aside, up])
    };
    let mut shifts = places.iter().map(|place| shift(*place));
    let last = places.last().map_or([0.; 2], |place| shift(*place).1);
    shifts.find(|(fits, _)| *fits).map_or(last, |(_, by)| by)
}

/// Marks what is being learned, wherever it is drawn: a line around it that takes
/// no room and does not move.
pub(in crate::ui) fn marked(s: &State, it: El, target: &Target) -> El {
    if s.learning() && s.midi.learn.target() == Some(target) {
        it.outline(1., 3., border_ink(ORANGE))
    } else {
        it
    }
}

fn border_ink(ink: Color) -> Color {
    ink.alpha(if STRONG.get() { 1. } else { 0.7 })
}

/// What the bar says, in the words of the dialog that it took the place of.
struct Said<'a> {
    word: &'static str,
    ink: Color,
    /// What to do now, with the target by name.
    asks: String,
    /// The control that was moved.
    heard: Option<String>,
    /// Why there is none, or why it cannot be used.
    error: Option<&'a str>,
    /// The question about the mappings that this one would replace.
    replaces: Option<&'a str>,
    /// Something else that failed. The bar has the place of the message.
    other: Option<&'a str>,
    /// All of it, once, for assistive technology.
    status: String,
}

impl<'a> Said<'a> {
    fn new(s: &'a State) -> Self {
        let learn = &s.midi.learn;
        let change = s.midi.confirm.as_ref();
        let error = learn.error();
        let (word, ink) = match learn.phase() {
            _ if change.is_some() => ("Already mapped", ORANGE),
            Phase::Failed => ("Not listening", DANGER),
            Phase::Confirming if error.is_some() => ("Not mapped", DANGER),
            Phase::Confirming => ("Found", GREEN),
            _ => ("Listening", ORANGE),
        };
        let mut asks = learn.instruction();
        if let Some(change) = change {
            // "Use this control for …?" and "Replace this mapping?" are one question.
            let also = super::asks(change).0.replacen('R', "r", 1);
            asks = format!("{} and {also}", asks.trim_end_matches('?'));
        }
        let status = if change.is_some() {
            format!("{word}. {asks}")
        } else if error.is_some() {
            // The alert has the reason.
            asks.clone()
        } else {
            learn.announcement().to_owned()
        };
        Self {
            word,
            ink,
            asks,
            heard: learn.candidate(),
            error,
            replaces: change.and_then(|change| change.question()),
            other: (s.error && error != Some(&s.message)).then_some(s.message.as_str()),
            status,
        }
    }

    /// Its parts are not said again by themselves.
    fn once(&self, text: El, words: &str) -> El {
        if self.status.contains(words) {
            text.a11y_hidden()
        } else {
            text.a11y_value(words)
        }
    }

    /// What is wrong, or what would be lost, between what to do and the answers.
    /// `error` is not among it where it has the place of the control. A bar that is
    /// not `wide` only has the list of the mappings, without the line over it.
    fn details(&self, wide: bool) -> Vec<El> {
        let placed = self.heard.is_none();
        let error = self.error.filter(|_| !placed).map(refusal);
        let replaces = self.replaces.map(|question| {
            let list = question.split_once("\n\n").map(|(_, list)| list);
            let list = list.filter(|_| !wide).map(str::to_owned);
            low(list.unwrap_or_else(|| question.replace("\n\n", "\n")))
                .key("learn-replaces")
                .label(question)
                .role("alert")
        });
        let other = self.other.map(|words| {
            low(format!("// {}", drawn(words)))
                .key("learn-message")
                .a11y_value(sentence(words))
                .color(DANGER)
        });
        [replaces, error, other].into_iter().flatten().collect()
    }

    /// The control that was found, or what there is in place of one.
    fn source(&self) -> El {
        let refused = self.error.is_some() || self.replaces.is_some();
        match (&self.heard, self.error) {
            (Some(heard), _) => {
                let ink = if refused || self.ink != GREEN {
                    INK
                } else {
                    GREEN
                };
                self.once(low(heard), heard).color(ink).key("learn-source")
            }
            (None, Some(error)) => refusal(error),
            // "Listening" is said beside it. This says what for.
            (None, None) => low("Waiting for a control…").key("learn-source"),
        }
    }
}

/// Lowercase is for the eye, also in the names of others.
fn low(words: impl Into<String>) -> El {
    mono(words)
        .font(TYPE)
        .text_case(TextCase::Lowercase)
        .w_full()
        .wrap()
}

fn refusal(error: &str) -> El {
    low(format!("// {}", drawn(error)))
        .key("midi-error")
        .label(error)
        .role("alert")
        .color(DANGER)
}

/// The bar, over a window that takes no press while it is there.
pub(in crate::ui) fn layer(s: &State, w: f32, h: f32) -> El {
    let room = Room::new(w, h);
    let said = Said::new(s);
    let bar = if room.wide {
        wide(s, &said)
    } else {
        narrow(s, &said, room.width)
    };
    let bar = bar
        .key(BAR)
        .role("dialog")
        .label("MIDI learn")
        .on_mount(State::dialog_opened)
        .on_any_press(State::pointer_down)
        // Only Escape. A press beside it does nothing, or a hand that is on its
        // way to what is learned would end it.
        .modal_tx(false, |s: &mut State, tx| {
            if s.dismisses(tx) {
                s.cancel_dialog();
            }
        })
        .w(room.width)
        .max_h(room.most)
        .shrink_by(0.)
        .fill(BG)
        .border(1., border_ink(ORANGE))
        .transition(Transition::none())
        .children([step(&said), uncover(s)]);
    let place = col()
        .absolute(0., 0.)
        .size(w, room.end)
        .justify_end()
        .items_center()
        .child(bar);
    el().key("learn-layer")
        .absolute(0., 0.)
        .size(w, h)
        .child(place)
        .children(dialogs::shield(s, w, h))
}

/// `[ listening ] what to do   [ cancel ]`, and below a line the control that was
/// found with its answers. The second row is always there, so that nothing moves
/// when a control is found.
fn wide(s: &State, said: &Said) -> El {
    let ground = |text: El| text.grow(1.).min_w(0.).pt(6.);
    let details = said.details(true);
    let first = row()
        .w_full()
        .shrink_by(0.)
        .gap(12.)
        .items_start()
        .child(
            ground(row())
                .key(SESSION)
                .role("status")
                .label(said.status.clone())
                .gap(12.)
                .items_start()
                .child(
                    flag(said.word, said.ink)
                        .font(TYPE)
                        .shrink_by(0.)
                        .a11y_hidden(),
                )
                .child(
                    col()
                        .grow(1.)
                        .min_w(0.)
                        .child(said.once(low(&said.asks), &said.asks).color(INK)),
                ),
        )
        .child(cancel(s).min_w(WAY_OUT));
    let second = row()
        .w_full()
        .shrink_by(0.)
        .gap(8.)
        .items_start()
        .border_sides([1., 0., 0., 0.], border_color(LINE))
        .pt(8.)
        // As high as with the answers, which come later.
        .child(ground(col()).min_h(28.).child(said.source()))
        .children(answers(s, false))
        .data(steady::Answers);
    col()
        .px(16.)
        .py(10.)
        .gap(8.)
        .child(first)
        .children((!details.is_empty()).then(|| scrolls(s, col().gap(4.).children(details))))
        .child(second)
}

/// The same in a window that has no room for that: the text, and below it all of
/// the buttons.
fn narrow(s: &State, said: &Said, width: f32) -> El {
    let head = format!("[ {} ] {}", said.word, said.asks);
    let word = said.word.len() + 4;
    let head = rich(
        head,
        vec![
            Span::new(0, word).color(said.ink),
            Span::new(word, word + 1 + said.asks.len()).color(INK),
        ],
    )
    .font(TYPE)
    .text_case(TextCase::Lowercase)
    .w_full()
    .wrap();
    let waits = said.heard.is_none() && said.error.is_none();
    let text = col()
        .gap(2.)
        .child(
            col()
                .key(SESSION)
                .role("status")
                .label(said.status.clone())
                .w_full()
                .child(said.once(head, &said.asks)),
        )
        .children(said.details(false))
        // The word before the first line says the same.
        .children((!waits).then(|| said.source()));
    // Half of a button's air in the smallest window, and short words.
    let short = width < 440.;
    let small = |button: El| button.h(24.).px(if short { 6. } else { 9. });
    let foot = row()
        .w_full()
        .shrink_by(0.)
        .gap(if short { 5. } else { 8. })
        .center_y()
        .child(small(cancel(s)))
        .child(spacer())
        .children(answers(s, short).into_iter().map(small))
        .data(steady::Answers);
    col()
        .px(9.)
        .py(8.)
        .gap(6.)
        .child(scrolls(s, text))
        .child(foot)
}

/// Text that gives way to the rest of the bar, and scrolls then.
fn scrolls(s: &State, text: El) -> El {
    let area = thumbed(
        text.key(TEXT)
            .w_full()
            .min_h(0.)
            .shrink_by(1.)
            .scroll(ScrollSpec::default())
            .scroll_margin(4.)
            .on_scroll_offset_state(|s: &mut State, at, tx: &mut Tx| {
                let more = at.max[1] > 1.;
                if s.midi.bar_scrolls == more {
                    tx.live_only();
                }
                s.midi.bar_scrolls = more;
            }),
    );
    if s.midi.bar_scrolls {
        // The arrow keys scroll it from there.
        ring_inside(area.label("What is being learned").focusable(true)).focus_return(CANCEL)
    } else {
        area
    }
}

/// Ends it, and has focus from the first step to the last: a control that is found
/// must not put an answer under a key that is on its way. It also stays at its
/// place, whatever else comes and goes, and keeps its size with a shorter word.
fn cancel(s: &State) -> El {
    let learn = &s.midi.learn;
    let name = match learn.phase() {
        // It has ended already.
        Phase::Failed if learn.view.editing.is_some() || learn.view.listed => "Back",
        Phase::Failed => "Close",
        _ => "Cancel",
    };
    guarded(button(CANCEL, name, nothing), |s, _| s.cancel_learn())
        .autofocus()
        .shrink_by(0.)
}

/// What can be done about the control that was found, or about there being none.
fn answers(s: &State, short: bool) -> Vec<El> {
    let learn = &s.midi.learn;
    let word = |long, brief| if short { brief } else { long };
    let does = |button: El, action: fn(&mut State)| {
        guarded(button, move |s, tx| {
            action(s);
            // The one that was pressed can be gone. What comes next is a question,
            // which starts on the answer that changes nothing, or a refusal.
            if s.learning() {
                let refused =
                    s.midi.learn.phase() == Phase::Confirming && s.midi.learn.error().is_some();
                tx.focus(if refused { RETRY } else { CANCEL }, tx.by_keys());
            }
        })
        .focus_return(CANCEL)
        .shrink_by(0.)
    };
    let main = match (&s.midi.confirm, learn.phase()) {
        (Some(change), _) => {
            let name = super::asks(change).1;
            let replace = danger(CONFIRM, word(name, "Replace"), nothing).label(name);
            Some(does(replace, State::confirm_mapping))
        }
        (None, Phase::Confirming) if learn.error().is_none() => {
            let name = "Use this control";
            let accept = primary(ACCEPT, word(name, "Use"), nothing).label(name);
            Some(does(accept, State::accept_learned))
        }
        _ => None,
    };
    let again = matches!(learn.phase(), Phase::Confirming | Phase::Failed).then(|| {
        let again = command(RETRY, "Try again", word("try again", "again"), nothing);
        does(again, State::retry_learn)
    });
    main.into_iter().chain(again).collect()
}

/// Starts the guard's wait with every step, as `waits` does in the dialog: what
/// was found comes up by itself.
fn step(said: &Said) -> El {
    let mut now = DefaultHasher::new();
    (said.word, &said.heard, said.error, said.replaces).hash(&mut now);
    el().key(format!("learn-step-{:x}", now.finish()))
        .absolute(0., 0.)
        .a11y_hidden()
        .on_mount(State::question_opened)
}

/// Scrolls the row of the target in the inspector out from under the bar, when
/// that comes up and whenever the two have another place.
fn uncover(s: &State) -> El {
    let mut now = DefaultHasher::new();
    let part = s.editor.room.get();
    let rounded = s
        .midi
        .bar
        .get()
        .map(|at| at.map(|part| part.round() as i32));
    let window = [part.window.0, part.window.1].map(|part| part.round() as i32);
    (rounded, window, s.midi.learn.target()).hash(&mut now);
    el().key(format!("learn-place-{:x}", now.finish()))
        .absolute(0., 0.)
        .a11y_hidden()
        .on_mount(|s: &mut State, tx: &mut Tx| {
            let target = s.midi.learn.target();
            // The inspector shows one node at a time.
            let here = |target: &&Target| {
                let current = s.editor.current();
                current.is_some_and(|node| node.id == target.node_id())
            };
            let row = match target.filter(here) {
                Some(Target::Param { id, .. }) => format!("parameter-list/parameter-{id}"),
                Some(Target::Action { action, .. }) => {
                    let chip = match action {
                        Action::Bypass => "bypass",
                        Action::Mute => "mute",
                    };
                    format!("inspector-actions/{chip}")
                }
                None => return,
            };
            tx.read_layout("inspector-body", move |s: &mut State, area, tx| {
                let Some([left, top, width, height]) = area else {
                    return;
                };
                let end = over(s, left, left + width).unwrap_or(f32::MAX);
                let end = end.min(top + height);
                tx.read_layout(row.clone(), move |_: &mut State, at, tx| {
                    let Some([_, y, _, high]) = at else {
                        return;
                    };
                    if y < top || y + high + 4. > end {
                        // Where there is no room for all of it, its name comes first.
                        let last = (end - AIR - high - top).max(0.);
                        let at = if y < top { last.min(AIR) } else { last };
                        tx.scroll_key_to(row, at);
                    }
                });
            });
        })
}
