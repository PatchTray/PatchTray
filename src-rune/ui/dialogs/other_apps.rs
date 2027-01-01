//! The steps that let other programs hear PatchTray: `system // send to other apps`.
//! The outputs of the device page open them, and all ways out lead back there. Each
//! step has a title, what it is about, its state and at most one button. The eye gets
//! no sentence, and a screen reader hears what they are for when the dialog opens.
use super::device::{settle, step};
use super::*;
use crate::devices::virtual_cable::{Cable, Sends};

pub(super) const TITLE: &str = "Send to other apps";
pub(super) const ABOUT: &str =
    "Four steps let Discord, OBS or a call record what PatchTray plays, and you hear yourself.";
/// What there is to get where no cable is known. VB-Audio asks for the address and for
/// the word, and says that Windows has to be restarted.
const CABLE: &str = "VB-CABLE by VB-Audio";
const ADDRESS: &str = "www.vb-cable.com";
const SITE: &str = "https://www.vb-cable.com";
const PRICE: &str = "donationware";
const AFTER: &str = "Restart Windows after installing";

pub(super) const DONE: &str = "cable-done";
const SELECT: &str = "cable-select";
const RESCAN: &str = "cable-rescan";
const BROWSE: &str = "cable-page";
const HEAR: &str = "cable-hear";
/// From this width the state and the button of a step are beside its words.
const BESIDE: f32 = 440.;

/// One of the steps.
struct Step {
    number: u8,
    title: &'static str,
    value: El,
    state: Option<El>,
    button: Option<El>,
    /// It can be done now, or is done.
    ready: bool,
}
impl Step {
    fn show(self, width: f32) -> El {
        let head = step(self.number, self.title);
        // Below the title, past its number.
        let value = self.value.w_full().min_w(0.).pl(4. * COLUMN);
        let words = col().gap(4.).min_w(0.).child(head).child(value);
        // A change is told as it comes: what a scan has found, or that it is chosen.
        let state = self.state.map(|state| state.role("status"));
        let all = if width >= BESIDE {
            let side = col().shrink_by(0.).items_end().gap(6.);
            row()
                .gap(16.)
                .center_y()
                .child(words.grow(1.))
                .child(side.children(state).children(self.button))
        } else {
            let below = state.is_some() || self.button.is_some();
            let row = row().w_full().gaps(6., 12.).flex_wrap().center_y();
            let row = row.pl(4. * COLUMN).children(state).children(self.button);
            col()
                .gap(8.)
                .child(words.w_full())
                .children(below.then_some(row))
        };
        all.key(format!("step-{}", self.number))
            .w_full()
            .opacity(if self.ready { 1. } else { 0.54 })
    }
}
/// The name of an end. In a step that cannot be done yet a screen reader hears that too.
fn name(name: Option<&str>, ready: bool) -> El {
    let drawn = name.unwrap_or("–");
    let all = 0..drawn.len();
    let words = label(drawn).w_full().wrap_anywhere();
    match name {
        _ if ready => words,
        Some(name) => words.a11y_replace(all, format!("{name}, not available yet")),
        None => words.a11y_replace(all, "Not available yet"),
    }
}

pub(super) fn panel(s: &State, width: f32) -> El {
    let cable = s.virtual_cable();
    let cable = cable.as_ref();
    let steps = [
        found(s, cable, width),
        selected(s, cable),
        elsewhere(cable),
        heard(s, cable),
    ];
    let steps = steps.into_iter().enumerate().flat_map(|(at, step)| {
        let line = (at > 0).then(rule);
        line.into_iter().chain([step.show(width)])
    });
    col().w_full().gap(14.).children(steps)
}
/// The cable, or where to get one.
fn found(s: &State, cable: Option<&Cable>, width: f32) -> Step {
    let missing = |cable: &Cable| match (&cable.playback, &cable.recording) {
        (Some(_), Some(_)) => None,
        (None, _) => Some("playback end missing"),
        _ => Some("recording end missing"),
    };
    let missing = cable.map(missing);
    let (word, ink) = match missing {
        _ if s.picker.scanning => ("scanning…", ORANGE),
        None => ("not found", MUTED),
        Some(None) => ("found", ORANGE),
        Some(Some(end)) => (end, DANGER),
    };
    let value = if let Some(cable) = cable {
        name(Some(cable.name), true)
    } else {
        // As the button for the prices: the arrow says to the eye what its name says. The
        // smallest window has just the room for the two without their signs.
        let (drawn, price) = if width < BESIDE {
            (ADDRESS.to_owned(), PRICE.to_owned())
        } else {
            (format!("{ADDRESS} ↗"), format!("· {PRICE}"))
        };
        let address = button(BROWSE, drawn, |_| {})
            .on_press(|s: &mut State, tx: &mut Tx| s.browse(SITE, tx))
            .data(crate::app::steady::Once)
            .role("link")
            .label(format!("Open {ADDRESS} in your browser"));
        let all = 0..price.len();
        let line = |words: El| words.font(LABEL.lh(15.));
        col()
            .gap(4.)
            .child(label(CABLE).w_full().wrap())
            .child(
                row()
                    .w_full()
                    .gaps(4., 6.)
                    .flex_wrap()
                    .center_y()
                    .child(address.shrink_by(0.))
                    .child(line(mono(price).a11y_replace(all, sentence(PRICE)))),
            )
            .child(
                line(mono(AFTER).text_case(TextCase::Lowercase))
                    .w_full()
                    .wrap(),
            )
    };
    // It keeps focus during the scan, and goes when that has found the cable.
    let rescan = (missing != Some(None)).then(|| {
        button(RESCAN, "rescan", State::rescan)
            .label("Rescan for devices")
            .focus_return(DONE)
            .pending(s.picker.scanning || s.picker.probing || s.busy())
    });
    Step {
        number: 1,
        title: "Virtual cable",
        value,
        state: Some(flag(word, ink)),
        button: rescan,
        ready: true,
    }
}
/// The way to the extra output, which is always there. While it leads nowhere it says
/// what comes before it.
fn open(s: &State, sends: &Sends) -> El {
    let waits = match sends {
        Sends::Cannot => Some("Find a cable first"),
        Sends::Chosen | Sends::Copy => {
            // It opens another dialog, and what is only chosen in this one would be lost.
            let live = s.running() && s.session.status == Status::Live;
            (!s.runs_as_chosen()).then_some(if live {
                "Apply changes first"
            } else {
                "Start audio first"
            })
        }
        Sends::Can(_) | Sends::NoInput => Some("Select the cable first"),
    };
    let open = button(HEAR, "open", State::open_extra_output)
        .label("Open extra output")
        .pending(waits.is_some());
    match waits {
        Some(waits) => open.help(waits).description(waits),
        None => open,
    }
}
/// The output of PatchTray, which is the playback end of the cable then.
fn selected(s: &State, cable: Option<&Cable>) -> Step {
    let sends = cable.map_or(&Sends::Cannot, |cable| &cable.sends);
    let ready = !matches!(sends, Sends::NoInput | Sends::Cannot);
    let playback = cable.and_then(|cable| cable.playback);
    Step {
        number: 2,
        title: "PatchTray output",
        value: name(playback, ready),
        state: match sends {
            // As the card of the output has it on the board.
            Sends::Chosen if s.plays_to_chosen() => Some(flag("active", GREEN)),
            Sends::Chosen => Some(flag("selected", ORANGE)),
            // It goes there, and still there is nothing to hear.
            Sends::Copy if s.headphones.muted => Some(flag("muted", ORANGE)),
            Sends::Copy => Some(flag("on extra output", ORANGE)),
            Sends::NoInput => Some(flag("no input", MUTED)),
            Sends::Can(_) | Sends::Cannot => None,
        },
        button: match (sends, playback) {
            (Sends::Can(input), Some(playback)) => Some(select(s, playback, *input)),
            // What sends to the cable is what it opens, and not what one hears.
            (Sends::Copy, _) => Some(open(s, sends)),
            _ => None,
        },
        ready,
    }
}
/// Makes it the output of the draft. The route has another `input` where the chosen one
/// is the recording end of the cable itself, or where none is chosen.
fn select(s: &State, playback: &str, input: Option<&str>) -> El {
    let help = match input {
        Some(input) => format!(
            "Select {playback} as the output and {input} as the input. This does not start audio."
        ),
        None => format!("Select {playback} as the output. This does not start audio."),
    };
    let ends = s.virtual_cable_ends();
    primary(SELECT, "select", |_| {})
        .label(format!("Select {playback}"))
        .data(crate::app::steady::For::the(&ends))
        .on_press(steady(SELECT, move |s, tx| {
            if s.virtual_cable_ends() != ends {
                return;
            }
            s.send_to_virtual_cable();
            settle(s, [true, true]);
            // A word takes the place of the button. What is left is in the other program.
            if !can_select(s) {
                tx.focus(DONE, tx.by_keys());
                tx.scroll_into_view("step-3");
                let name = s.virtual_cable().and_then(|cable| cable.recording);
                if let Some(name) = name {
                    let words = format!("In the other app, choose {name} as the microphone.");
                    s.say(words, rune::LiveRegion::Polite);
                }
            }
        }))
        .description(help.clone())
        .help(help)
        .pending(s.busy() || s.picker.scanning)
}
fn can_select(s: &State) -> bool {
    s.virtual_cable()
        .is_some_and(|cable| matches!(cable.sends, Sends::Can(_)))
}
/// What to pick in the other program.
fn elsewhere(cable: Option<&Cable>) -> Step {
    let whole = cable.filter(|cable| cable.playback.is_some());
    let ready = whole.is_some_and(|cable| cable.recording.is_some());
    let recording = cable.and_then(|cable| cable.recording.as_deref());
    let microphone = mono("Microphone").text_case(TextCase::Lowercase);
    Step {
        number: 3,
        title: "In the other app",
        value: row()
            .gap(10.)
            .center_y()
            .child(microphone.shrink_by(0.))
            .child(name(recording, ready).grow(1.).min_w(0.)),
        state: None,
        button: None,
        ready,
    }
}
/// Where one hears oneself while the main output goes into the cable: a copy of it on
/// the headphones. If the copy is what goes there, the main output is still heard. The
/// other end of the cable is not a part of either.
fn heard(s: &State, cable: Option<&Cable>) -> Step {
    let copy = &s.headphones;
    let named = |name: &str| Some(name.trim().to_owned()).filter(|name| !name.is_empty());
    let sends = cable.map_or(&Sends::Cannot, |cable| &cable.sends);
    let copied = *sends == Sends::Copy;
    let opens = *sends == Sends::Chosen && s.runs_as_chosen();
    let (output, device, state, ready) = if copied {
        let main = s.session.device.as_ref();
        let device = main.and_then(|device| named(device.output_endpoint_name.as_ref()?));
        ("Main output", device, flag("on", ORANGE), true)
    } else {
        let plays = copy.running() && !copy.stop_unconfirmed;
        let device = named(&s.settings.preferences.native.headphone_name).filter(|_| plays);
        let now = match plays {
            // It is on, and still there is nothing to hear.
            true if copy.muted => flag("muted", ORANGE),
            true => flag("on", ORANGE),
            false => flag("off", MUTED),
        };
        ("Extra output", device, now, plays || opens)
    };
    let words = mono(output).text_case(TextCase::Lowercase);
    let words = if ready {
        words
    } else {
        words.a11y_replace(0..output.len(), format!("{output}, not available yet"))
    };
    let device = device.map(|name| label(name).grow(1.).min_w(0.).wrap_anywhere());
    Step {
        number: 4,
        title: "Hear yourself",
        value: row()
            .gap(10.)
            .center_y()
            .child(words.shrink_by(0.))
            .children(device),
        state: Some(state),
        // The step for the output has it while the extra output is that.
        button: (!copied).then(|| open(s, sends)),
        ready,
    }
}
/// The way back to the devices, whatever was done here. What is left to do has the look
/// of an answer as long as there is something.
pub(super) fn actions(s: &State, width: f32) -> El {
    let look = if can_select(s) { plain } else { main_one };
    let done = reply(width, look, DONE, "back", "back").label("Back to devices");
    foot_with(width, None).child(done.on_press(steady(DONE, |s, _| s.cancel_dialog())))
}
