use super::*;
use crate::audio_config::{DeviceBackend, DeviceCapabilities, DeviceDescriptor};
use crate::devices::virtual_cable::Note;
use crate::devices::Picker;

/// `01. input`, one step of a choice, as in the setup wizard. A screen reader hears
/// the title alone, as it is written.
pub(super) fn step(number: u8, title: &str) -> El {
    heading(format!("{number:02}. {}", title.to_lowercase()))
        .label(title)
        .level(2)
}
/// `sample rate` over `48000 hz`.
pub(super) fn measure(name: &str, value: impl Into<String>) -> El {
    fact(name, readout(value).text_case(TextCase::Lowercase))
}
/// The name of a device for whoever does not see the flags in its row.
fn spoken(title: &str, default: bool) -> String {
    if default {
        format!("{title}, default")
    } else {
        title.to_owned()
    }
}
/// The border of a row. The chosen one has the half-strength orange that every
/// chosen thing has.
pub(super) fn edge(chosen: bool) -> Color {
    if chosen {
        ORANGE.alpha(if STRONG.get() { 1. } else { 0.5 })
    } else {
        border_color(LINE)
    }
}
/// Where the flags of a device are in its row.
#[derive(Clone, Copy)]
pub(super) enum Flags {
    /// Under its name, in a narrow list.
    Below,
    /// Beside its name, in a row this wide.
    Beside(f32),
}
/// How much of a row is not for its words: its edges and the space inside them, and
/// the flags with the space before them where there is one for a virtual cable.
const SIDES: f32 = 26.;
const MARKED: f32 = 106.;
impl Flags {
    /// Whether `line` has room beside them, or needs the whole row below them.
    fn leave(self, line: &str) -> bool {
        match self {
            Self::Below => false,
            Self::Beside(width) => chrome::columns(line) <= width - SIDES - MARKED - 10.,
        }
    }
}
/// One device of a list. Its name wraps, because two devices often differ only
/// in how their names end, and also inside a word, or it would be drawn over the
/// flags. These always have the same room, so choosing a device never moves the
/// rows below it.
///
/// An end of a virtual cable has a `note`: a flag of its own, and the sentence that a
/// screen reader and the help of the row have about it. While the other end is in use,
/// that sentence says why this one cannot be chosen. The row keeps its place then, and
/// `action` has to say it to whoever presses it.
pub(super) fn choice(
    list: &str,
    key: String,
    title: &str,
    (default, selected): (bool, bool),
    place: Flags,
    note: Option<Note>,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let blocked = note.as_ref().is_some_and(|note| note.blocked);
    let lit = selected && !blocked;
    let mut name = spoken(title, default);
    let mut help = name.clone();
    if let Some(note) = &note {
        name = format!("{name}, {}", note.flag);
        help = format!("{help}. {}", note.words);
    }
    let default = default.then(|| flag("default", MUTED));
    let state = if blocked {
        // The row is faint already.
        flag("unavailable", MUTED)
    } else if selected {
        flag("selected", ORANGE)
    } else {
        flag("standby", DIM)
    };
    let mark = note.as_ref().map(|note| flag(note.flag, MUTED));
    let heard_as = note.as_ref().and_then(|note| note.heard_as.as_deref());
    let heard_as = heard_as.map(heard_line);
    let title = label(title).w_full().min_w(0.).wrap_anywhere();
    let inside = if matches!(place, Flags::Below) {
        let flags = row().gap(8.).center_y().child(state).children(default);
        // What other programs record takes the place of the flag that says that they can.
        let mark = match (heard_as, mark) {
            (Some(line), Some(mark)) => Some(
                el().w_full()
                    .equal_columns(1)
                    .child(records(line, lit).grid_cell(0))
                    .children((!lit).then(|| mark.grid_cell(0))),
            ),
            (_, mark) => mark,
        };
        col()
            .w_full()
            .gap(2.)
            .child(title)
            .child(flags)
            .children(mark)
    } else {
        // Wide enough for the longest word that the row can have.
        let room = if note.is_some() { MARKED } else { 92. };
        let flags = col().w(room).shrink_by(0.).gap(1.).items_end();
        let flags = flags.children(default).children(mark).child(state);
        let beside = heard_as.as_ref().is_some_and(|line| place.leave(line));
        let mut line = heard_as.map(|line| records(line, lit));
        let words = col().grow(1.).min_w(0.).gap(2.).child(title);
        let words = words.children(line.take_if(|_| beside));
        let first = row().w_full().gap(10.).center_y();
        let first = first.child(words).child(flags);
        col().w_full().gap(2.).child(first).children(line)
    };
    let row = listed(control(key.clone(), name.clone(), |_| {}), list, &key)
        // By its name as well: when a device goes away, the next one takes over
        // its place and its key.
        .on_press(steady(format!("{key} {name}"), move |s, _| action(s)))
        .role("radio")
        .no_focus_follows()
        .help(help)
        .checked(selected)
        .w_full()
        .h_fit()
        .min_h(38.)
        .shrink_by(0.)
        .px(12.)
        .py(4.)
        .fill(if lit { BG } else { SURFACE })
        .border(1., edge(lit))
        .child(
            inside
                .opacity(if blocked { 0.54 } else { 1. })
                .a11y_hidden(),
        );
    let Some(note) = note else {
        return row;
    };
    let row = row.description(note.words);
    if blocked {
        // It chooses nothing, and a press on it is answered all the same.
        row.aria_disabled(true)
            .aria_disabled_pressable(true)
            .hover_fill(SURFACE)
            .hover_border(edge(false))
    } else {
        row
    }
}
/// `other apps record CABLE Output`, on the output that they can hear. It shows while
/// that is the chosen one, and has its room all the time, so that no row moves.
fn records(line: String, lit: bool) -> El {
    let line = mono(line).font(RECORDS).w_full().wrap_anywhere();
    if lit {
        line
    } else {
        line.opacity(0.).inert()
    }
}
fn heard_line(name: &str) -> String {
    format!("other apps record {name}")
}
const RECORDS: TextStyle = LABEL.lh(15.);
/// How much of its neighbour shows when a list scrolls to a row, with the space
/// between them. A list that ended with that row would look as if it were all.
pub(super) const PEEK: f32 = 18.;
/// The room for the sentence in the head of the page. The audio systems are at
/// its right, or below it.
const INTRO: f32 = 212.;
/// How the dialog fits its pane.
#[derive(Clone, Copy)]
struct Fit {
    /// The page is the first run, whose lists are steps.
    setup: bool,
    /// Nothing but the lists is in it. A button shows the rest.
    closed: bool,
    /// Input and output are beside each other.
    beside: bool,
    /// They are so narrow that a device has its flags under its name.
    narrow: bool,
    /// The lists do not fit below the audio systems, so the dialog opens scrolled
    /// down to them.
    low: bool,
    /// How high the head of a list is, and whether its button has a line of its own.
    head: f32,
    two: bool,
    /// How high the lists are with their heads where they are all of the page.
    lists: f32,
    /// The most height for a list, so that all it shows of itself is in sight.
    list: f32,
    /// The height of a list of more than five devices, where there is room.
    long: f32,
    /// How wide a list is.
    column: f32,
    /// How much of the page is in sight below the heads of the lists.
    below: f32,
}
/// How high a search is with the space below it, and what it found.
const SEARCH: f32 = 38.;
const FOUND: f32 = 20.;
/// The least that the first run shows of a list: a row and a part of the next one.
const LEAST: f32 = 60.;
/// The space below the lists where they are all of the page.
const UNDER: f32 = 8.;
impl Fit {
    fn flags(self) -> Flags {
        if self.narrow {
            Flags::Below
        } else {
            Flags::Beside(self.column)
        }
    }
    /// In a page this wide, with this much `room` between the head or the tabs
    /// and the foot.
    fn new(s: &State, width: f32, room: f32, setup: bool) -> Self {
        let backend = s.picker.backend;
        let shared = backend == DeviceBackend::WasapiShared;
        let closed = setup && !s.details_shown();
        let beside = width >= 440.;
        let narrow = beside && width < 570.;
        let column = match (beside && backend.is_split(), narrow) {
            (true, true) => (width - 2. * EDGE_SPACE - 12.) / 2.,
            (true, false) => (width - 2. * EDGE_SPACE - 16.) / 2.,
            (false, _) => width - 2. * EDGE_SPACE,
        };
        // The title of a list and its button need as much for one line: the steps of
        // the first run, or a legend, which has the count of a long list as well.
        let most = [true, false].map(|input| choices(&s.picker, input).len());
        let most = most[0].max(most[1]);
        let line = match (setup, most > 4) {
            (true, _) => 261.,
            (false, false) => 240.,
            (false, true) => 316.,
        };
        let two = shared && column < line;
        // As high as with Windows Audio, or choosing another audio system would move
        // what is below the lists.
        let tall = beside && (width - 2. * EDGE_SPACE - if narrow { 12. } else { 16. }) / 2. < line;
        let tall = if tall { 48. } else { 28. };
        let head = match (two, setup || shared) {
            (true, _) => 48.,
            (_, true) => 28.,
            _ => 16.,
        };
        // In the settings the title above the lists is as much lower where there are
        // buttons: see `route`. The first run has no such title, and its heads are the
        // same with every audio system.
        let more = head - if shared || setup { 28. } else { 16. };
        // The audio systems are beside their title with a line on what they are
        // for, or below it with two. The title of the lists is below that. In the
        // settings their title is the head of the page, with its sentence.
        let system = match (width, setup) {
            (690.0.., false) => 60.,
            (690.0.., true) => 53.,
            (590.0.., false) => 94.,
            (590.0.., true) => 87.,
            _ => 113.,
        };
        let above = EDGE_SPACE + system + if setup { 28. } else { 54. };
        // More than four rows, and it ends inside one, to show it goes on.
        let long = if width < 690. { 186. } else { 181. };
        // Where the page ends, from the first line below the title of the
        // format. In the space between two lines it would look as if that were
        // all, so the lists push what is below them down by a part of a line.
        let end = room - above - 112. - more - long;
        let gaps = [-12.0..6., 28.0..46., 67.0..82.];
        let between = gaps.iter().any(|gap| gap.contains(&end));
        // The least is two rows and a part of the next one. That is all in sight in the
        // least window, also above the words for what went wrong.
        let least = 96.;
        // From below the heads of the lists to the end of the room, where they are
        // below the audio systems.
        let below = room - above - more - 22.;
        // What is left of that for the rows of a list, with some space to the end.
        let search = if most > 5 { SEARCH } else { 0. };
        let rows = below - search - 4.;
        // In the settings five rows are in sight then. The first run has the audio
        // systems in sight with the lists that they change, if that leaves two rows.
        let low = if setup {
            rows < 84.
        } else {
            room < above + 246. + more
        };
        let low = !closed && (!beside || low);
        let both = setup && !closed && !low;
        let long = if both {
            // Below a long list the title of the format says that the page goes on.
            rows - if most > 5 && rows > 134. { 34. } else { 0. }
        } else if between {
            long + 14.
        } else {
            long
        };
        Self {
            setup,
            closed,
            below,
            beside,
            narrow: narrow && backend.is_split(),
            low,
            head,
            two,
            lists: (room - EDGE_SPACE - UNDER).max(tall + 6. + SEARCH + LEAST),
            long,
            // Without the list's title and its search, and what it found.
            list: if closed {
                let most = room - EDGE_SPACE - head - 6. - search;
                // Below each other, what went wrong can take a part of the room as well.
                let least = (room - 77.).max(least);
                let most = if beside { most } else { most.min(least) };
                most.max(LEAST)
            } else if both {
                long
            } else {
                (room - 77. - more).max(least)
            },
            column,
        }
    }
}
/// How high a flag is.
const FLAG: f32 = 13.75;
/// How high `words` are in this much `room`, where they break as in a row.
fn high(words: &str, style: TextStyle, room: f32) -> f32 {
    let options = rune::text::RichLayoutOptions::new().wrap_anywhere();
    // Rows are laid out in whole pixels, so the last one of a line can be a part more.
    rune::text::measure_with(words, &[], style, Some(room + 0.5), options).1
}
/// How high the rows of a list are. An end of a virtual cable is higher than the other
/// devices.
fn row_heights(s: &State, input: bool, fit: Fit) -> Vec<f32> {
    let choices = choices(&s.picker, input);
    let room = fit.column - SIDES;
    let row = |row: &&DeviceDescriptor| {
        let name = devices::endpoint_label(row, &choices, input);
        let note = s.picker.note(row, input, s.copy_plays_to());
        let taken = match (fit.narrow, &note) {
            (true, _) => 0.,
            (false, Some(_)) => MARKED + 10.,
            (false, None) => 102.,
        };
        let name = high(&name, BODY, room - taken);
        let line = note.as_ref().and_then(|note| note.heard_as.as_deref());
        let line = line.map(heard_line);
        let beside = line.as_ref().is_some_and(|line| fit.flags().leave(line));
        let within = if beside { room - taken } else { room };
        let line = line.map(|line| 2. + high(&line, RECORDS, within));
        let flags = 1. + f32::from(note.is_some()) + f32::from(is_default(&s.picker, row, input));
        let flags = (FLAG + 1.) * flags - 1.;
        let below = 2. + FLAG;
        let inside = match (fit.narrow, line) {
            (true, Some(line)) => name + below + line,
            (true, None) if note.is_some() => name + 2. * below,
            (true, None) => name + below,
            (false, Some(line)) if beside => (name + line).max(flags),
            (false, line) => name.max(flags) + line.unwrap_or_default(),
        };
        (inside + 8.).max(38.)
    };
    choices.iter().map(row).collect()
}
/// The most height for the rows of a list. It ends inside a row where there are more,
/// to show that it goes on. In the settings that is so for devices that are all alike,
/// and an end of a virtual cable is not like them. In the first run they are as high as
/// the pane allows, or as the audio systems above them leave, whatever is in them.
fn list_room(s: &State, input: bool, fit: Fit) -> f32 {
    let choices = choices(&s.picker, input);
    let long = choices.len() > 5;
    let whole = fit.closed && fit.beside;
    let most = if whole {
        let search = if input {
            &s.input_search
        } else {
            &s.output_search
        };
        let above = match (long, search.text.trim().is_empty()) {
            (true, true) => SEARCH,
            (true, false) => SEARCH + FOUND,
            _ => 0.,
        };
        // A driver has the button for its check below the list.
        let split = s.picker.backend.is_split();
        let below = if split { 0. } else { 38. };
        let all = fit.lists - fit.head - 6. - above - below;
        all.min(fit.list).max(LEAST)
    } else {
        // Five rows fit.
        fit.list.min(if long { fit.long } else { 206. })
    };
    let copy = s.copy_plays_to();
    let cable = |row: &&DeviceDescriptor| s.picker.note(row, input, copy).is_some();
    let alike = !whole && !fit.two && !choices.iter().any(cable);
    if !fit.setup && alike {
        return most;
    }
    let rows = row_heights(s, input, fit);
    // Less than that, and an end of the cable could never be whole.
    let least = if alike {
        LEAST
    } else {
        rows.iter().copied().fold(0., f32::max) + 4.
    };
    let most = most.max(least);
    let mut end = 0.;
    let Some((_, before)) = rows.split_last() else {
        return most;
    };
    for row in before {
        end += row;
        // Just before the next row, or so little of it that nobody would see it.
        if most > end - 4. && most < end + 14. && end - 10. >= least {
            return end - 10.;
        }
        end += 4.;
    }
    most
}
/// The space that lists need below them where the format is out of sight in part. The
/// page can be cut off in the space between two things, and it would look as if that
/// were all. With a little more, that is inside of one of them: the title of the format,
/// what is chosen in long lists, or a value. The settings have the room for lists whose
/// rows are all alike, so there it is only for those with an end of a virtual cable.
fn lower(s: &State, fit: Fit) -> f32 {
    if fit.closed || fit.low || !fit.beside {
        return 0.;
    }
    let copy = s.copy_plays_to();
    let sides = [true, false].map(|input| {
        let choices = choices(&s.picker, input);
        let mut rows = choices.iter();
        let cable = rows.any(|row| s.picker.note(row, input, copy).is_some());
        let rows = row_heights(s, input, fit);
        let all = rows.iter().sum::<f32>() + 4. * rows.len().saturating_sub(1) as f32;
        let long = rows.len() > 5;
        let search = if long { SEARCH } else { 0. };
        (cable, long, search + all.min(list_room(s, input, fit)))
    });
    let [input, output] = sides;
    if !(fit.setup || input.0 || output.0) {
        return 0.;
    }
    let left = fit.below - input.2.max(output.2);
    // From where to where something is drawn below the lists.
    let title = (16., 44.);
    let drawn: &[_] = if input.1 || output.1 {
        &[
            title,
            (52., 64.5),
            (67.5, 83.5),
            (91.5, 104.),
            (107., 122.),
            (142., 177.),
        ]
    } else {
        &[title, (52., 64.5), (67.5, 82.5), (102.5, 137.5)]
    };
    let end = drawn[drawn.len() - 1].1;
    let shows = |by: &f32| {
        let left = left - by;
        left > end
            || drawn
                .iter()
                .any(|(from, to)| left > from + 4. && left < to - 4.)
    };
    let most = (left - 20.).clamp(0., 24.);
    let mut steps = (0..=24).map(|by| by as f32).take_while(|by| *by <= most);
    steps.find(shows).unwrap_or_default()
}
/// Whether Windows uses this device, if nobody says which one.
fn is_default(picker: &Picker, row: &DeviceDescriptor, input: bool) -> bool {
    let default = |defaults: &devices::WindowsPair| {
        if input {
            row.input_endpoint_id.as_ref() == Some(&defaults.input)
        } else {
            row.output_endpoint_id.as_ref() == Some(&defaults.output)
        }
    };
    let shared = picker.backend == DeviceBackend::WasapiShared;
    shared && picker.defaults.as_ref().is_some_and(default)
}
/// The devices of a list, in its order.
fn choices(picker: &Picker, input: bool) -> Vec<&DeviceDescriptor> {
    if !picker.backend.is_split() {
        picker.rows().collect()
    } else if input {
        picker.inputs()
    } else {
        picker.outputs()
    }
}
fn is_chosen(picker: &Picker, row: &DeviceDescriptor, input: bool) -> bool {
    if picker.backend.is_split() && input {
        picker.input == row.input_endpoint_id
    } else {
        picker.selected.as_ref() == Some(&row.catalog_id)
    }
}
fn caption(split: bool, input: bool) -> &'static str {
    match (split, input) {
        (false, _) => "ASIO driver",
        (true, true) => "input",
        (true, false) => "output",
    }
}
/// The devices that a list shows, by their number, and whether they are what its search
/// is for. The chosen one is there in any case.
fn matching(s: &State, input: bool) -> Vec<(usize, bool)> {
    let picker = &s.picker;
    let choices = choices(picker, input);
    let search = if input {
        &s.input_search
    } else {
        &s.output_search
    };
    let mut query = search.text.trim().to_lowercase();
    if choices.len() <= 5 {
        query.clear();
    }
    let found = |row: &DeviceDescriptor| {
        // By what the row reads, and somebody can have renamed the device.
        let name = devices::endpoint_label(row, &choices, input);
        let mut read = spoken(&name, is_default(picker, row, input));
        if let Some(note) = note(s, row, input) {
            read = format!("{read} {} {}", note.flag, note.words);
        }
        read.to_lowercase().contains(&query)
    };
    let all = choices.iter().enumerate();
    let all = all.map(|(ix, row)| (ix, row, query.is_empty() || found(row)));
    all.filter(|(_, row, found)| *found || is_chosen(picker, row, input))
        .map(|(ix, _, found)| (ix, found))
        .collect()
}
fn note(s: &State, row: &DeviceDescriptor, input: bool) -> Option<Note> {
    let split = s.picker.backend.is_split();
    split
        .then(|| s.picker.note(row, input, s.copy_plays_to()))
        .flatten()
}
/// The key of a list, and of the chosen device in it, or else of the first one that it
/// shows. Where a search leaves none, it is the search.
pub(super) fn place(s: &State, input: bool) -> Option<[String; 2]> {
    let picker = &s.picker;
    let split = picker.backend.is_split();
    let rows = choices(picker, input);
    let shown = matching(s, input);
    let chosen = |(ix, _): &&(usize, bool)| is_chosen(picker, rows[*ix], input);
    let row = shown.iter().find(chosen).or(shown.first());
    let side = if split && input { "input" } else { "output" };
    let row = match row {
        Some((ix, _)) => format!("{side}-{ix}"),
        None => format!("field-{side}s"),
    };
    (!rows.is_empty()).then(|| [format!("{}-list", caption(split, input)), row])
}
/// Brings the chosen device of each list into view, and with `all` the lists as
/// well. A small window shows only a part of the dialog, and a list only a part
/// of itself.
fn reveal(s: &State, tx: &mut Tx, all: bool) {
    // The input comes last. It is what shows where there is no room for both.
    for input in [false, true] {
        let Some([list, row]) = place(s, input) else {
            continue;
        };
        // A search can have put the chosen one below its list, and the page would
        // go down to it. What was found begins at the top.
        let search = if input {
            &s.input_search
        } else {
            &s.output_search
        };
        let searched = !search.text.trim().is_empty() && choices(&s.picker, input).len() > 5;
        if all {
            tx.scroll_into_view(list);
        } else if searched {
            continue;
        }
        tx.scroll_into_view(row);
    }
}
/// The button that opens the steps for other apps.
pub(super) const OTHER_APPS: &str = "other-apps";
/// Whether the page starts on that button: somebody comes back to it from the steps, or
/// the quick guide leads there.
pub(super) fn starts_on_apps(s: &State) -> bool {
    s.comes_back() || guided(s)
}
fn guided(s: &State) -> bool {
    guide::leads_to(s, 0.) == Some(OTHER_APPS)
}
/// Whether the devices are being looked for.
fn looking(s: &State) -> bool {
    s.picker.scanning || !s.ready
}
/// Whether there is no device to choose, yet or at all.
fn nothing(s: &State) -> bool {
    looking(s) || s.picker.rows().next().is_none()
}
/// The first step, which has only its name until there are devices. The first run waits
/// for them there, because it does nothing when it is pressed, and focus goes on from it
/// by itself: see `once`.
const WAIT: &str = "input-choices";
/// The way to look once more, below the words for that, and the one in the dialog's head.
const RESCAN: &str = "rescan-list";
pub(super) const HEAD_RESCAN: &str = "rescan";
/// Which of the two the first run starts on where nothing was found: the one below the
/// words, if it is in sight in a page of this width with this much `room`.
pub(super) fn look_again(s: &State, width: f32, room: f32) -> Option<&'static str> {
    let closed = first_run(s) && !s.details_shown() && !starts_on_apps(s);
    if !closed || looking(s) || !nothing(s) {
        return None;
    }
    let fit = Fit::new(s, width, room, true);
    // The heads of the steps are beside each other, or they are two lines and the words
    // are one line more. What went wrong takes a part of the room.
    let words = if fit.beside { 142. } else { 199. };
    let failed = if s.device_trouble().is_some() {
        100.
    } else {
        0.
    };
    let fits = fit.head + words + failed <= room;
    Some(if fits { RESCAN } else { HEAD_RESCAN })
}
/// In the head of the outputs, whatever they are. Focus comes back to it from there.
fn to_other_apps(s: &State) -> El {
    let button = button(OTHER_APPS, "send to other apps", |_| {})
        .on_press(steady(OTHER_APPS, |s, _| s.open_other_apps()))
        .shrink_by(0.)
        .on_mount(|s: &mut State, tx: &mut Tx| {
            if s.came_back() {
                focus_in_view(tx, OTHER_APPS, &[], tx.focus_visible());
            }
        });
    if starts_on_apps(s) {
        button.autofocus()
    } else {
        button
    }
}
/// Where Windows has a default input and output, the way to take both.
fn to_defaults(s: &State) -> Option<El> {
    let picker = &s.picker;
    let shared = picker.backend == DeviceBackend::WasapiShared;
    (shared && !picker.scanning && picker.windows_default().is_some()).then(|| {
        button("default-pair", "use Windows defaults", |_| {})
            .on_press(steady("default-pair", |s, tx| {
                s.keep_details();
                s.use_windows_devices();
                settle(s, [true, true]);
                reveal(s, tx, true);
            }))
            .help("Select the default input and output from the last scan. This does not start audio.")
            .pending(s.busy())
            .shrink_by(0.)
    })
}
/// The head of a list: a step of the first run, or a legend with a line in the
/// settings. Both lists have it as high, or they would not be level.
fn list_head(s: &State, input: bool, fit: Fit) -> El {
    let picker = &s.picker;
    let split = picker.backend.is_split();
    let shared = picker.backend == DeviceBackend::WasapiShared;
    let title = match (split, input) {
        (false, _) => "ASIO driver",
        (true, true) => "Input",
        (true, false) => "Output",
    };
    let key = if input { "input-head" } else { "output-head" };
    let head = if fit.two {
        col().gap(4.)
    } else {
        row().gap(8.)
    };
    let head = head.key(key).w_full().h(fit.head).shrink_by(0.);
    // There is room for one button in each head.
    let button = if input {
        to_defaults(s)
    } else {
        shared.then(|| to_other_apps(s))
    };
    if fit.setup {
        let title = step(if input { 1 } else { 2 }, title).shrink_by(0.);
        return if fit.two {
            head.items_start().child(title).children(button)
        } else {
            head.center_y()
                .child(title)
                .child(spacer())
                .children(button)
        };
    }
    let all = choices(picker, input).len();
    let count = (all > 4 && !picker.scanning).then(|| tiny(format!("{all} devices")));
    // The title above has named the only list there is.
    let legend = (split || count.is_some()).then(|| legend(title).children(count));
    if fit.two {
        // The legends are beside each other, right above the lists.
        head.justify_end()
            .items_end()
            .children(button)
            .children(legend)
    } else {
        let legend = legend.map(|legend| legend.grow(1.).min_w(0.));
        head.center_y().children(legend).children(button)
    }
}
/// A list with its head, and only that while there is nothing to `list`. Focus starts
/// on the row with the key `first`, if there is one.
fn endpoints(s: &State, input: bool, fit: Fit, list: bool, first: Option<&str>) -> El {
    let picker = &s.picker;
    let split = picker.backend.is_split();
    let caption = caption(split, input);
    let choices = choices(picker, input);
    let mut stack = col().key(format!("{caption}-choices")).min_w(0.).gap(6.);
    // Below each other they would share the height, whatever each one needs.
    if fit.beside && split {
        stack = stack.grow(1.);
    }
    // A head without anything in it has no place either.
    if split || fit.setup || choices.len() > 4 {
        stack = stack.child(list_head(s, input, fit));
    }
    if input && split && fit.setup && (looking(s) || s.waited_for_devices()) {
        let words = format!("Choose {caption}");
        stack = stack.role("radiogroup").label(words).focusable(true);
        if looking(s) && !s.details_shown() && !starts_on_apps(s) {
            stack = stack.autofocus();
        }
    }
    if !list {
        return stack;
    }
    if choices.is_empty() {
        let words = if input {
            "No available input."
        } else if picker.input.is_none() {
            "Choose an input to see matching outputs."
        } else {
            "No available output for this input."
        };
        return stack.child(para(words).key(format!("{caption}-none")));
    }
    let long = choices.len() > 5;
    let scroller = format!("{caption}-list");
    let mut list = col()
        .key(scroller.clone())
        .gap(4.)
        .w_full()
        .max_h(list_room(s, input, fit))
        .scroll(ScrollSpec::default())
        .scroll_margin(PEEK);
    let all = if long {
        let search = if input {
            field("field-inputs", "Find an input", &s.input_search, |s| {
                &mut s.input_search
            })
        } else {
            field("field-outputs", "Find an output", &s.output_search, |s| {
                &mut s.output_search
            })
        };
        // Where a search can hide the chosen device, focus starts on what does that.
        let searched = input && fit.setup && !s.input_search.text.trim().is_empty();
        let search = if searched && !starts_on_apps(s) {
            search.autofocus()
        } else {
            search
        };
        stack = stack.child(search.w_full());
        if input {
            &s.input_search.text
        } else {
            &s.output_search.text
        }
        .trim()
        .is_empty()
    } else {
        true
    };
    let mut found = 0;
    let mut kept = None;
    for (ix, wanted) in matching(s, input) {
        let row = choices[ix];
        let name = devices::endpoint_label(row, &choices, input);
        let default = is_default(picker, row, input);
        let looks = (default, is_chosen(picker, row, input));
        let note = note(s, row, input);
        let id = row.catalog_id.clone();
        // Of two with one name, the list has the one in the place of the other sometimes.
        let ends = (&row.input_endpoint_id, &row.output_endpoint_id);
        let stands = steady::For::the((&id, ends));
        let blocked = note.as_ref().is_some_and(|note| note.blocked);
        let choice = if split && input {
            let Some(endpoint) = row.input_endpoint_id.clone() else {
                continue;
            };
            let key = format!("input-{ix}");
            choice(&scroller, key, &name, looks, fit.flags(), note, move |s| {
                if blocked {
                    return s.refuse(true, &endpoint);
                }
                s.keep_details();
                // Focus can start on the chosen one, so pressing it again keeps
                // the format that goes with it.
                let same = s.picker.input.as_ref() == Some(&endpoint);
                if !(same && (s.picker.caps.is_some() || s.picker.probing)) {
                    s.picker.select_input(endpoint.clone());
                    if s.picker.selected.is_some() {
                        s.probe();
                    }
                }
                settle(s, [true, false]);
            })
        } else {
            let key = format!("output-{ix}");
            let endpoint = row.output_endpoint_id.clone().unwrap_or_default();
            choice(&scroller, key, &name, looks, fit.flags(), note, move |s| {
                if blocked {
                    return s.refuse(false, &endpoint);
                }
                s.keep_details();
                s.choose_device(&id);
                settle(s, [!split, true]);
            })
        };
        let choice = choice.data(stands);
        let side = if split && input { "input" } else { "output" };
        let choice = if first == Some(&*format!("{side}-{ix}")) {
            choice.autofocus()
        } else {
            choice
        };
        if wanted {
            found += 1;
            list = list.child(choice);
        } else {
            kept = Some(choice);
        }
    }
    if !all {
        let retained = if kept.is_some() {
            " · selection kept"
        } else {
            ""
        };
        stack = stack.child(tiny(format!("{found} found{retained}")).role("status"));
    }
    if found == 0 && kept.is_none() {
        // The keys that `{caption}-none` gives where a list has no device at all.
        let key = match (split, input) {
            (false, _) => "ASIO driver-none",
            (true, true) => "input-none",
            (true, false) => "output-none",
        };
        return stack.child(instead(s, key, para("No matching device.")));
    }
    // The selected device goes away once another is chosen. It is below what
    // was found, because the rows would move up under the pointer otherwise.
    let stop = place(s, input).map(|[_, row]| row);
    stack.child(
        col()
            .role("radiogroup")
            .label(format!("Choose {caption}"))
            .focus_group()
            .focus_group_active(stop.unwrap_or_default())
            .no_focus_follows()
            .w_full()
            .gap(4.)
            .children((found > 0).then(|| thumb_beside(list)))
            .children(kept),
    )
}
/// The selected audio system. The settings always show it, and pressing it changes
/// nothing, so focus can start there and return when a pressed button goes away.
fn mode_key(backend: DeviceBackend) -> String {
    let at = devices::MODES.iter().position(|mode| *mode == backend);
    format!("mode-{}", at.unwrap_or_default())
}
/// The same for any page: the first run can have something else in its place.
fn resting(s: &State) -> String {
    if !super::first_run(s) || s.details_shown() {
        mode_key(s.picker.backend)
    } else if looking(s) {
        WAIT.into()
    } else {
        DETAILS.into()
    }
}
fn use_mode(s: &mut State, backend: DeviceBackend) {
    s.picker.set_mode(backend);
    s.clear_device_filters();
    s.advanced = false;
}
// ---- The first run ----

pub(super) const SETUP: &str = "Setup";
/// Whether the dialog is the setup of a new profile, which opens by itself.
pub(super) fn first_run(s: &State) -> bool {
    s.settings.audio_device.is_none() && !s.settings.setup.completed
}
/// The button that shows the rest of the page: the audio systems, the format and the
/// switch to reconnect, which most people never need for a first start.
pub(super) const DETAILS: &str = "setup-details";
/// What the button is called, and the first of what it shows.
const REST: &str = "audio system and format";
const SYSTEMS: &str = "audio-systems";
/// How high the strip above the foot is that has the button. It is no part of what
/// scrolls, so the button stays under the pointer whatever it shows, and no message
/// covers it.
const STRIP: f32 = 56.;
/// The same in a page with this much room. A low one needs all of it for a row of each
/// list, so the button is a sign in the head there.
pub(super) fn strip_room(room: f32) -> f32 {
    if room < 250. {
        0.
    } else {
        STRIP
    }
}
/// How high the line with the chosen route is, with the rule above it. It is as low as
/// something to press can be.
const CHOSEN: f32 = 25.;
/// The room for that line.
#[derive(Clone, Copy)]
pub(super) struct Chosen {
    /// Whether it is one with the answers below it, in a window that is too low for the
    /// strip. They are closer around each other then, and no rule is between them.
    pub close: bool,
    /// How much of the height it takes.
    pub taken: f32,
    /// How much of that the space above the lists gives.
    pub given: f32,
}
impl Chosen {
    pub fn new(close: bool) -> Self {
        // The answers have 28 around them, and a rule. See `foot`.
        let (taken, given) = if close {
            (CHOSEN + 8. - 29., 4.)
        } else {
            (CHOSEN, 0.)
        };
        Self {
            close,
            taken,
            given,
        }
    }
}
/// Whether a page of this width with this much `room` has it. The first run does where
/// its two lists are not in sight together, so that the other half of the route is.
pub(super) fn has_chosen(s: &State, width: f32, room: f32) -> bool {
    let lists = s.dialog == Dialog::Devices && first_run(s) && s.picker.backend.is_split();
    lists && !nothing(s) && !both_in_sight(s, width, room)
}
fn both_in_sight(s: &State, width: f32, room: f32) -> bool {
    let fit = Fit::new(s, width, room, true);
    if fit.beside || !fit.closed {
        return fit.beside;
    }
    let list = |input: bool| {
        let rows = row_heights(s, input, fit);
        let gaps = 4. * rows.len().saturating_sub(1) as f32;
        let search = if rows.len() > 5 { SEARCH } else { 0. };
        let all = rows.iter().sum::<f32>() + gaps;
        fit.head + 6. + search + all.min(list_room(s, input, fit))
    };
    EDGE_SPACE + list(true) + 10. + list(false) + UNDER <= room
}
/// `in: usb microphone  out: headphones`, above the answers. Each half leads to its list.
/// Where it is `close` to the answers, it stands on the same ground as they do.
pub(super) fn chosen(s: &State, close: bool) -> El {
    let picker = &s.picker;
    let half = |input: bool| {
        let (mark, side) = if input {
            ("in:", "input")
        } else {
            ("out:", "output")
        };
        let choices = choices(picker, input);
        let one = choices.iter().find(|row| is_chosen(picker, row, input));
        let name = one.map(|row| devices::endpoint_label(row, &choices, input));
        let label = match &name {
            Some(name) => format!("{}: {name}", sentence(side)),
            None => format!("Choose an {side}"),
        };
        let words = match &name {
            Some(name) => chrome::device_name(name),
            None => mono("choose").color(ORANGE),
        };
        let key = format!("chosen-{side}");
        let button = ring_inside(control(key.clone(), label, |_| {}))
            .on_press(steady(key, move |s, tx| {
                let list = format!("{side}-choices");
                match place(s, input) {
                    Some([rows, row]) => focus_in_view(tx, row, &[&list, &rows], tx.by_keys()),
                    None => tx.scroll_into_view(list),
                }
                s.steady.page_moves(tx);
            }))
            .h_full()
            .w_full()
            .min_w(0.)
            .px(4.)
            .border(1., Color::TRANSPARENT)
            .child(
                row()
                    .w_full()
                    .min_w(0.)
                    .gap(COLUMN)
                    .center_y()
                    .a11y_hidden()
                    .child(mono(mark).color(DIM).shrink_by(0.))
                    .child(row().grow(1.).min_w(0.).child(words)),
            );
        match name {
            Some(name) => button.help(name).description(""),
            None => button,
        }
    };
    let line = if close { row() } else { row().fill(BG) };
    line.key("chosen-route")
        .role("group")
        .label("Chosen devices")
        .w_full()
        .h(CHOSEN)
        .shrink_by(0.)
        .px(EDGE_SPACE - 5.)
        .pt(1.)
        .equal_columns(2)
        .gap(4.)
        .child(rule().absolute(0., 0.))
        .child(half(true))
        .child(half(false))
}
/// The space below the page of the first run.
pub(super) fn space_below(s: &State) -> f32 {
    if s.details_shown() {
        EDGE_SPACE
    } else {
        UNDER
    }
}
/// What both of its forms have in common.
fn details(s: &State, button: El) -> El {
    let open = s.details_shown();
    let button = button
        // A double click would close again what it has opened.
        .data(steady::Once)
        .on_press(steady(DETAILS, |s, tx| {
            s.show_details(!s.details_shown());
            // The audio systems come in above the lists, or go from there. Either way
            // the page starts with what it is about.
            tx.scroll_to_y("dialog-scroll", 0.);
            s.steady.page_moves(tx);
        }))
        .expanded(open);
    let button = if open {
        button.controls(SYSTEMS)
    } else {
        button
    };
    // Focus starts on it where there are devices, and none to start on. Without any it
    // starts on the way to look for them, and with the audio systems in sight on them.
    let all = s.input_search.text.trim().is_empty();
    let row = place(s, true).filter(|_| all);
    if row.is_none() && !open && !nothing(s) && !starts_on_apps(s) {
        button.autofocus()
    } else {
        button
    }
}
/// The strip with the button. A line is above it where the page goes on behind it.
pub(super) fn strip(s: &State, (width, room): (f32, f32), error: bool) -> El {
    let open = s.details_shown();
    let turn = if open { Turn::Up } else { Turn::Down };
    let words = |words: String| mono(words).color(MUTED).group_color(INK);
    let button = control(DETAILS, sentence(REST), |_| {}).child(
        row()
            .gap(6.)
            .center_y()
            .a11y_hidden()
            .child(words(format!("[ {REST}")))
            .child(arrowhead(turn, 10., MUTED))
            .child(words("]".into())),
    );
    let fit = Fit::new(s, width, room, true);
    let whole = fit.closed && fit.beside && fit.lists + EDGE_SPACE + UNDER <= room;
    let line = (error || !whole).then(|| rule().absolute(0., 0.));
    row()
        .key("setup-strip")
        .w_full()
        .h(STRIP)
        .shrink_by(0.)
        .px(EDGE_SPACE)
        .pt(8.)
        .gap(12.)
        .items_start()
        .children(line)
        .child(details(s, button).shrink_by(0.))
        .children(unseen_check(s).then(|| {
            let words = width >= 470.;
            row()
                .h(28.)
                .center_y()
                .child(if words { checking() } else { checking_sign() })
        }))
}
/// Whether the format is checked while nobody sees that.
fn unseen_check(s: &State) -> bool {
    !s.details_shown() && s.picker.probing && !checkable(&s.picker)
}
/// The audio system, the input and the output as the dialog shows them. A driver
/// is both of its ends.
fn shown(picker: &Picker) -> [Option<String>; 3] {
    let device = picker.device();
    let [input, output] = if picker.backend.is_split() {
        let output = device.and_then(|d| d.output_endpoint_id.clone());
        [picker.input.clone(), output]
    } else {
        let driver = device.map(|d| d.catalog_id.clone());
        [driver.clone(), driver]
    };
    [Some(mode_key(picker.backend)), input, output]
}
/// Notes what the user has just chosen: the input, the output, or only the audio
/// system, which they belong to. The Windows defaults that the setup fills in are
/// a suggestion, and the dialog shows both alike.
pub(super) fn settle(s: &mut State, ends: [bool; 2]) {
    s.forget_refusal();
    let [system, input, output] = shown(&s.picker);
    s.setup_chosen[0] = system;
    for (at, end) in [(1, input), (2, output)] {
        if ends[at - 1] {
            s.setup_chosen[at] = end;
        }
    }
}
/// How many of the steps on the page are settled, from the first one on, and how many
/// there are. Those are that have a device, whether the user chose it or Windows
/// suggested it, and the last one is once both were checked. So the head says what the
/// foot does. A driver is one step for both ends.
fn settled(s: &State) -> (usize, usize) {
    let picker = &s.picker;
    let [_, input, output] = shown(picker);
    let found = s.ready && !picker.scanning && picker.rows().next().is_some();
    let checked = picker.config().is_some() && picker.error.is_none() && !s.error;
    let input = found && input.is_some();
    let output = output.is_some() && checked;
    if picker.backend.is_split() {
        ([input, output].iter().take_while(|done| **done).count(), 2)
    } else {
        (usize::from(input && output), 1)
    }
}
/// The head of the first run, as the old setup had it: the sign, the title, one
/// segment for each step, and what this is. In a low window the button for the rest of
/// the page is in it as well: see `strip_room`.
pub(super) fn setup_head(s: &State, width: f32, low: bool) -> El {
    let (done, all) = settled(s);
    let segment = |at: usize| {
        let lit = at < done;
        el().size(if width < 360. { 12. } else { 24. }, 6.)
            .border(1., if lit { ORANGE } else { border_color(EDGE) })
            .fill(if lit { ORANGE } else { BG })
    };
    row()
        .w_full()
        .h(HEAD)
        .shrink_by(0.)
        .pl(EDGE_SPACE)
        .pr(9.)
        .gap(8.)
        .center_y()
        .fill(BG)
        .window_drag()
        .child(emblem(14., BG))
        .child(
            heading(SETUP)
                .text_case(TextCase::Lowercase)
                .level(1)
                .shrink_by(0.),
        )
        .child(
            row()
                .key("setup-progress")
                .role("progressbar")
                .label("Setup progress")
                .a11y_value(format!("{done} of {all} settled"))
                .range_value(done as f64, 0., all as f64)
                .shrink_by(0.)
                .ml(4.)
                .gap(4.)
                .children((0..all).map(segment)),
        )
        .child(spacer())
        .children((width >= 460.).then(|| {
            // The boot screen has the key `first-run`.
            let flag = flag("first run", ORANGE).key("setup-first-run");
            flag.shrink_by(0.).mr(4.)
        }))
        .children(low.then(|| {
            let sign = tool(DETAILS, &sentence(REST), PREFERENCES, |_| {});
            let sign = details(s, sign.border(1., edge(s.details_shown())));
            // There is no room beside it.
            let checks = unseen_check(s).then(|| checking_sign().absolute(19., 2.));
            el().size(28., 28.)
                .shrink_by(0.)
                .child(sign)
                .children(checks)
        }))
}

/// The same as Rescan in the dialog's head, next to what it is the answer to. Focus can
/// `start` on it. It leaves with that as soon as the scan starts, so focus moves on.
fn rescan(s: &State, start: bool) -> El {
    let button = button(RESCAN, "rescan", |_| {})
        .label("Rescan for devices")
        .on_press(steady(RESCAN, |s, tx| {
            s.rescan();
            if s.picker.scanning {
                focus_in_view(tx, resting(s), &[], tx.by_keys());
            }
        }))
        .pending(s.picker.scanning || s.picker.probing || s.busy());
    row()
        .key("list-actions")
        .child(if start { button.autofocus() } else { button })
}
/// What the dialog does once, when its lists come up: as it opens, when a scan is
/// done, and when the setup fills in the Windows defaults. It has no size. The
/// dialog scrolls to them if they are `far` from its top. Somebody can also come
/// `back` to them.
fn once(key: &str, far: bool, back: bool, again: Option<&'static str>) -> El {
    el().key(key.to_owned())
        .absolute(0., 0.)
        .size(0., 0.)
        .a11y_hidden()
        .on_mount(move |s: &mut State, tx: &mut Tx| {
            s.has_devices();
            reveal(s, tx, far);
            // Focus waited on the audio systems, or on the first device, and they are
            // out of sight now. In the first run it waited on the step itself.
            let setup = super::first_run(s) && s.details_untouched() && !back;
            let step = tx.focused().is_some_and(|on| on == WAIT);
            let waited = tx.focused().is_some_and(|on| {
                on == "input-0" || far && on.starts_with("mode-") || setup && on == DETAILS
            });
            let place = place(s, true);
            if let Some([list, row]) = place.filter(|_| (far || setup) && waited || step) {
                focus_in_view(tx, row, &[&list], tx.focus_visible());
            } else if step {
                let to = again.map_or_else(|| resting(s), Into::into);
                focus_in_view(tx, to, &[], tx.focus_visible());
            } else if tx.focused().is_some_and(|on| on == OTHER_APPS)
                || guided(s) && !tx.focus_visible()
            {
                // It is where somebody has left the steps, or goes to them with the quick
                // guide, and stays in sight.
                tx.scroll_into_view(OTHER_APPS);
            }
        })
}
/// The dialog's page, with this much `room` for it. It starts at its top where
/// the tabs scroll with it, or nobody would see that there are any.
pub(super) fn panel(s: &State, width: f32, room: f32, with_tabs: bool) -> El {
    let setup = super::first_run(s);
    let fit = Fit::new(s, width, room, setup);
    let picker = &s.picker;
    let looking = looking(s);
    // So does one that opens with something that has gone wrong.
    let far = fit.low && !with_tabs && s.device_failure().is_none();
    // A search can have hidden the row.
    let all = s.input_search.text.trim().is_empty();
    let start = place(s, true).filter(|_| (far || setup) && !looking && all);
    // Or on the button that led away from here, or that the quick guide leads to.
    let back = starts_on_apps(s);
    let first_row = start.as_ref().map(|[_, row]| row.as_str());
    let first_row = first_row.filter(|_| !back);
    let first = start.is_none() && !back;
    let again = look_again(s, width, room);
    let route = route(s, fit, looking, first_row.or(again));
    // The format keeps its place while the channels of another device come in.
    let format = (picker.caps.is_some() || picker.probing && !checkable(picker))
        .then(|| format(s, picker.caps.as_ref(), fit));
    // The defaults come a moment after the lists.
    let suggested = first_run(s) && picker.selected.is_some() && s.setup_chosen[2].is_none();
    // Where the audio systems are out of sight, focus starts on a device.
    // The first run is the lists alone, until somebody needs the rest: see `details`.
    let page = col()
        .w_full()
        .gap(16.)
        .children((!fit.closed).then(|| systems(s, setup, first)))
        .child(route.key("device-route"))
        .children(format.filter(|_| !fit.closed));
    let once = |key| once(key, far, back, again);
    page.children((!looking).then(|| once("devices-shown")))
        .children((!looking && suggested).then(|| once("devices-suggested")))
}
/// The audio systems, with a line on what the selected one is for. In the settings
/// they are the head of the page. Focus can `start` on the selected one.
fn systems(s: &State, setup: bool, start: bool) -> El {
    let picker = &s.picker;
    let modes = devices::MODES.into_iter().map(|backend| {
        let current = picker.backend == backend;
        let title = devices::title(backend);
        let mode = segment(mode_key(backend), title, current, |_| {})
            .on_press(steady(mode_key(backend), move |s, _| {
                if s.picker.backend != backend {
                    use_mode(s, backend);
                }
                settle(s, [false, false]);
                // Whatever this choice opens or closes, it is not itself. The settings
                // have nothing to close.
                s.show_details(true);
            }))
            .no_focus_follows();
        if current && start {
            mode.autofocus()
        } else {
            mode
        }
    });
    let modes = segmented("Audio system", modes)
        .focus_group_active(mode_key(picker.backend))
        .no_focus_follows();
    col()
        .key(SYSTEMS)
        .w_full()
        .gap(6.)
        .child(
            row()
                .w_full()
                .gap(6.)
                .flex_wrap()
                .center_y()
                .child(if setup {
                    lead("Audio system")
                } else {
                    intro("Audio device", "Configure driver inputs and outputs.").w(INTRO)
                })
                .child(spacer())
                .child(modes),
        )
        .child(description(picker.backend))
}
/// The lists of the devices, or what there is to say while there are none, and what
/// can be done about that. Focus starts on the row with the key `first_row`, or on the
/// button that has the place of the rows.
fn route(s: &State, fit: Fit, looking: bool, first_row: Option<&str>) -> El {
    let picker = &s.picker;
    let shared = picker.backend == DeviceBackend::WasapiShared;
    let split = picker.backend.is_split();
    let empty = picker.rows().next().is_none();
    let list = !looking && !empty;
    let mut route = col().w_full().gap(10.);
    if !fit.setup {
        let title = lead(if split {
            "Input and output"
        } else {
            "ASIO driver"
        });
        // Where the heads below have buttons, they are higher by as much.
        let high = if shared { 16. } else { 28. };
        route = route.child(row().w_full().h(high).shrink_by(0.).center_y().child(title));
    }
    // The heads have the steps of the first run and the way to the other apps, which
    // are there with or without a device.
    if split && (list || shared || fit.setup) {
        let inputs = endpoints(s, true, fit, list, first_row);
        let outputs = endpoints(s, false, fit, list, None);
        // One place for both, or a row that has focus would be another one where
        // the window crosses the width between the two.
        let both = if fit.beside {
            let gap = if fit.narrow { 12. } else { 16. };
            row().gap(gap).child(inputs).child(outputs)
        } else {
            col()
                .gap(10.)
                .child(inputs.w_full())
                .child(outputs.w_full())
        };
        let lower = if list { lower(s, fit) } else { 0. };
        route = route.child(both.key("endpoints").w_full().pb(lower));
    } else if list || fit.setup {
        route = route.child(endpoints(s, true, fit, list, first_row).w_full());
    }
    if looking {
        route = route.child(instead(
            s,
            "devices-scanning",
            scanning("scanning").child(
                para("Looking for audio devices…")
                    .text_case(TextCase::Lowercase)
                    .role("status")
                    .on_mount(|s: &mut State, _: &mut Tx| s.waits_for_devices()),
            ),
        ));
    } else if empty && shared {
        let message = para("No capture and playback pair is available. Connect an input and headphones, then rescan. You can edit your patch offline.");
        route = route.child(
            state("empty", MUTED)
                .child(instead(s, "devices-empty", message))
                .child(rescan(s, first_row == Some(RESCAN))),
        );
    } else if empty {
        let message = para("No compatible pair in this mode. Select Windows Audio or connect a compatible interface.");
        route = route.child(
            state("empty", MUTED)
                .child(instead(s, "devices-empty", message))
                .child(row().child(
                    button("use-windows-audio", "use Windows Audio", |_| {}).on_press(steady(
                        "use-windows-audio",
                        |s, tx| {
                            use_mode(s, DeviceBackend::WasapiShared);
                            settle(s, [false, false]);
                            focus_in_view(tx, resting(s), &[], tx.by_keys());
                        },
                    )),
                )),
        );
    }
    if checkable(picker) {
        // It stays during the check and keeps focus, also if the check fails.
        // Then the settings that the check brings up take its place. What the
        // check says is beside it, so it never moves.
        let check = button("check-driver", "check selected driver", |_| {})
            .on_press(steady("check-driver", |s, tx| {
                s.probe();
                if !super::first_run(s) || s.details_shown() {
                    tx.focus_when_shown("format", tx.by_keys());
                }
            }))
            .pending(picker.probing);
        // The first run can have closed what comes up in its place.
        let check = if fit.closed {
            check.focus_return(DETAILS)
        } else {
            check
        };
        route = route.child(
            row()
                .key("driver-check")
                .w_full()
                .gaps(6., 12.)
                .flex_wrap()
                .center_y()
                .child(check)
                .children(picker.probing.then(checking)),
        );
    }
    route
}
/// Whether the chosen driver waits for a check of its channels.
fn checkable(picker: &Picker) -> bool {
    !picker.scanning
        && picker.backend == DeviceBackend::Asio
        && picker.device().is_some()
        && picker.caps.is_none()
}
/// What went wrong with the devices, above the answers. No row moves when it
/// comes or goes, and it is in sight wherever the lists are scrolled to.
pub(super) fn trouble(s: &State, width: f32, height: f32) -> Option<El> {
    let lost = s.session.status == Status::Lost;
    let size = (width, height);
    // The way to end the wait for a lost device. Another look is in the head too.
    let stop = lost.then(|| {
        let word = if width < ROOMY { "stop" } else { "stop audio" };
        button("stop-disconnected", word, |_| {})
            .label("Stop audio")
            .on_press(steady("stop-disconnected", |s, tx| {
                s.stop();
                focus_in_view(tx, resting(s), &[], tx.by_keys());
            }))
    });
    // The answer to the last press comes first. What it covers is back with the next, and
    // what goes wrong after it takes its place.
    if let Some(reason) = s.refusal() {
        return Some(refused(&reason, size, stop));
    }
    let Some(error) = s.device_trouble() else {
        // An effect that nobody hears is no failure, but as good a reason to look.
        let words = inserts(s)?;
        let (word, said) = (("check inserts", ORANGE), (&*words, Some("status")));
        return Some(super::trouble("devices-inserts", word, said, size, None));
    };
    let picker = &s.picker;
    let shared = picker.backend == DeviceBackend::WasapiShared;
    let empty = picker.rows().next().is_none();
    // State::fail announces the same error, including after a failed switch.
    // Only picker-local errors need another live region.
    let role = (!s.error || error != s.message).then_some("status");
    // Without channels no device is ready, and another look can find it. A
    // driver has its own check in the page, and the empty list its own rescan. In
    // the least window only the head has it, or the words would take all the room.
    // The steps for other apps have their own as well.
    let look = width >= 340.
        && s.dialog == Dialog::Devices
        && picker.caps.is_none()
        && !checkable(picker)
        && !picker.scanning
        && s.ready
        && !(empty && shared);
    let way_on = stop.or_else(|| look.then(|| rescan(s, false)));
    let word = (if lost { "disconnected" } else { "error" }, DANGER);
    let trouble = super::trouble("devices-error", word, (error, role), size, way_on);
    // What it has taken the place of does not come back when it goes.
    Some(trouble.on_mount(|s: &mut State, _: &mut Tx| s.forget_refusal()))
}
/// Why the row that was pressed cannot be chosen, where every refusal is. It is no
/// failure. The press itself has had it announced, each time.
pub(super) fn refused(reason: &str, size: (f32, f32), way_on: Option<El>) -> El {
    let word = ("unavailable", ORANGE);
    super::trouble("device-refused", word, (reason, None), size, way_on)
}
/// What VoiceMeeter does not pass on of the route that runs, while that is the
/// one the page shows.
fn inserts(s: &State) -> Option<String> {
    let caps = s.picker.caps.as_ref()?;
    let device = s.session.device.as_ref()?;
    let shown =
        caps.vm_profile.is_some() && crate::controls::session_catalog_id(device) == caps.catalog_id;
    (shown && !s.insert_warnings.is_empty()).then(|| s.insert_warnings.join(" "))
}
/// What the selected audio system is for. It has the room of the longest text
/// of them all, so that what is below it stays in place when another one shows.
/// So all of them are short enough for one line where the systems share one.
fn description(backend: DeviceBackend) -> El {
    let shown = about(backend);
    let others = devices::MODES.iter().map(|mode| about(*mode));
    let room = others.filter(|other| *other != shown).map(|text| {
        let line = para(text).grid_cell(0).opacity(0.);
        line.a11y_hidden().inert()
    });
    el().w_full()
        .equal_columns(1)
        .child(para(shown).key(MESSAGE).grid_cell(0))
        .children(room)
}
/// The words for that. Where the first run does not show them, the dialog still tells
/// them to a screen reader when it opens.
pub(super) fn about(backend: DeviceBackend) -> &'static str {
    match backend {
        DeviceBackend::WasapiShared => {
            "Choose a microphone and headphones. Windows Audio can use two different devices."
        }
        DeviceBackend::Asio => {
            "Choose a driver to check its channels. This can briefly initialize the interface."
        }
        DeviceBackend::WasapiExclusive => {
            "This can interrupt other apps. Choose a matched input and output on one interface."
        }
        DeviceBackend::WasapiLowLatency => {
            "Choose a matching pair on one device. For separate USB devices, use Windows Audio."
        }
        DeviceBackend::DirectSound => {
            "Use a matching recording and playback device. Windows Audio supports separate devices."
        }
    }
}
/// A device is asked for its channels.
fn checking() -> El {
    row().gap(8.).center_y().child(led(7., ORANGE)).child(
        mono("Checking channel layout…")
            .text_case(TextCase::Lowercase)
            .role("status"),
    )
}
/// The same where there is no room for the words.
fn checking_sign() -> El {
    el().size(7., 7.)
        .shrink_by(0.)
        .fill(ORANGE)
        .role("status")
        .label("Checking channel layout…")
}
/// What is selected, by name. A long list can scroll it out of sight. Each name
/// has the room of the longest one in its list, so that what is below stays in
/// place when another device is chosen.
fn selected(s: &State, beside: bool) -> El {
    let picker = &s.picker;
    let split = picker.backend.is_split();
    let mut names = Vec::new();
    let mut sides = Vec::new();
    for input in if split { &[true, false][..] } else { &[true] } {
        let all = choices(picker, *input);
        let mut room = el().w_full().equal_columns(1);
        for row in &all {
            let name = devices::endpoint_label(row, &all, *input);
            let line = label(name.clone()).w_full().wrap_anywhere().grid_cell(0);
            room = room.child(if is_chosen(picker, row, *input) {
                names.push(name);
                line
            } else {
                line.opacity(0.).inert()
            });
        }
        let title = match (split, input) {
            (false, _) => "Selected driver",
            (true, true) => "Selected input",
            (true, false) => "Selected output",
        };
        sides.push(fact(title, room).w_full());
    }
    el().key("selected-pair")
        .role("status")
        .label(format!("Selected: {}", names.join(" → ")))
        .w_full()
        .equal_columns(if beside { sides.len() } else { 1 })
        .gaps(8., 16.)
        .children(sides.into_iter().map(|side| side.a11y_hidden()))
}
/// The format of the selected device, or the place it will have once the check
/// of its channels ends.
fn format(s: &State, caps: Option<&DeviceCapabilities>, fit: Fit) -> El {
    let picker = &s.picker;
    let mut pane = col().w_full().gap(8.).child(
        row()
            .w_full()
            .gap(8.)
            .center_y()
            .child(lead("Format"))
            .child(spacer())
            .child(
                button(
                    "format",
                    if s.advanced { "less" } else { "advanced" },
                    |_| {},
                )
                .on_press(steady("format", |s, _| s.advanced = !s.advanced))
                // It gets focus when a driver was checked, wherever it is then.
                .on_focus_change(|_: &mut State, here, tx| {
                    if here && tx.press_point().is_none() {
                        tx.scroll_into_view("format");
                    }
                })
                .label(if s.advanced {
                    "Show less of the advanced audio settings"
                } else {
                    "Advanced audio settings"
                })
                .expanded(s.advanced)
                .pending(caps.is_none()),
            ),
    );
    // A press that brings the dialog back can have this under the pointer.
    let reconnect = toggle(
        "reconnect",
        "Reconnect these devices automatically",
        "Starts the route again when a device that was unplugged comes back.",
        picker.reconnect,
        |_| {},
    )
    .on_press(steady("reconnect", |s, _| {
        s.picker.reconnect = !s.picker.reconnect
    }));
    // Above everything that depends on the device, so that it stays in place.
    let reconnect = card().padding(12.).child(reconnect);
    if picker.inputs().len() > 5 || picker.outputs().len() > 5 {
        pane = pane.child(selected(s, fit.beside));
    }
    // Each value has the room of the longest one, so they take as many lines
    // whatever they are, and while they are not known yet.
    let known = |all: [String; 3]| {
        let [channels, rate, buffer] = all;
        row()
            .w_full()
            .flex_wrap()
            .gaps(10., 24.)
            .child(measure("Channels", channels).min_w(116.))
            .child(measure("Sample rate", rate).min_w(75.))
            .child(measure("Buffer size", buffer).min_w(94.))
    };
    let Some(c) = caps else {
        let unknown = known([(); 3].map(|()| "0".into()));
        let unknown = unknown.opacity(0.).a11y_hidden().inert();
        let checking = checking().h(fact_height(CODE));
        let room = el().w_full().equal_columns(1);
        let room = room.child(unknown.grid_cell(0));
        return pane
            .child(room.child(checking.grid_cell(0)))
            .child(reconnect);
    };
    let value = |chosen: Option<u32>, default: Option<u32>, unit: &str| {
        chosen
            .or(default)
            .map_or("Auto".into(), |v| format!("{v} {unit}"))
    };
    let (ins, outs) = (c.input_channel_names.len(), c.output_channel_names.len());
    pane = pane
        .child(known([
            format!("{ins} in / {outs} out"),
            value(picker.rate, c.default_sample_rate_hz, "hz"),
            value(picker.buffer, c.default_buffer_size_samples, "samples"),
        ]))
        .child(reconnect);
    if s.advanced {
        pane = pane
            .child(legend("Sample rate · Hz"))
            .child(values(&c.sample_rates_hz, picker.rate, true))
            .child(legend("Buffer size · samples"))
            .child(values(&c.buffer_sizes_samples, picker.buffer, false));
        if picker.device().is_some_and(|d| {
            crate::audio_config::is_independent(d.backend, d.container_id.as_deref())
        }) {
            let safer = toggle(
                "safe-buffer",
                "Extra buffering for separate devices (higher latency)",
                "Two devices never run at quite the same speed. More room between them keeps the sound free of gaps.",
                picker.safer_buffer,
                |_| {},
            );
            pane = pane.child(card().child(safer.on_press(steady("safe-buffer", |s, _| {
                s.picker.safer_buffer = !s.picker.safer_buffer
            }))));
        }
    }
    if c.vm_profile.is_some() {
        pane = pane.child(hint(
            "Check Insert patching in VoiceMeeter and use the same sample rate in both apps.",
        ));
        // Above the answers, unless something has gone wrong as well: `trouble`.
        if let Some(words) = inserts(s).filter(|_| s.device_failure().is_some()) {
            pane = pane.child(
                state("check inserts", ORANGE)
                    .key("devices-inserts")
                    .child(label(words).role("status").w_full().wrap()),
            );
        }
    }
    pane
}
fn values(list: &[u32], current: Option<u32>, rate: bool) -> El {
    let group = if rate { "Sample rate" } else { "Buffer size" };
    let values = std::iter::once(None).chain(list.iter().copied().map(Some));
    let named = |value: Option<u32>| {
        let name = value.map_or_else(|| "auto".into(), |n| n.to_string());
        let key = format!("{}-{name}", if rate { "hz" } else { "samples" });
        (name, key)
    };
    let values = values.map(|value| {
        let (name, key) = named(value);
        segment(key.clone(), name.clone(), current == value, |_| {})
            .on_press(steady(key, move |s, _| {
                if rate {
                    s.picker.rate = value;
                } else {
                    s.picker.buffer = value;
                }
            }))
            .no_focus_follows()
            .label(format!("{group}, {name}"))
    });
    segmented(group, values)
        .focus_group_active(named(current).1)
        .no_focus_follows()
}
pub(super) fn actions(s: &State, width: f32) -> El {
    let held = s.picker.probing || s.picker.scanning || s.busy() || s.files.pending;
    let missing = !held && s.picker.config().is_none();
    let other = |key, name, short| reply(width, plain, key, name, short);
    let main = |key, name, short| reply(width, main_one, key, name, short);
    // Canceling what comes next leads back here, with this under the pointer.
    let out = if s.settings.audio_device.is_none() {
        other("offline", "edit offline", "offline").on_press(steady("offline", |s, _| {
            s.settings.setup.completed = true;
            s.settings.setup.skipped = true;
            s.dismiss();
            s.persist();
            s.notice("Editing offline. Choose devices when you’re ready to listen.");
        }))
    } else {
        other("cancel-devices", "cancel", "cancel")
            .on_press(steady("cancel-devices", |s, _| s.cancel_dialog()))
    };
    // They take what is on screen, whoever filled it in.
    let take = |key: &'static str, start: bool| {
        steady(key, move |s, _| {
            settle(s, [true, true]);
            s.set_device(start);
        })
    };
    // Each has a place of its own, whether it can be used or not: the audio can
    // end by itself, and the engine gives up a lost device by itself. A press
    // that was meant for one of them is never the other's then. What stops the
    // wait for a lost device is beside what says that it is lost: see `trouble`.
    let lost = s.session.status == Status::Lost;
    let (start, short) = if lost {
        ("switch devices", "switch")
    } else if s.running() {
        ("apply changes", "apply")
    } else {
        ("start audio", "start")
    };
    let last = main("choose-start", start, short).on_press(take("choose-start", true));
    let mut last = super::held(last, held).off(missing);
    if s.settings.audio_device.is_some() {
        // As wide as the longest of its names, or the one before it would move.
        let (longest, space) = if width < ROOMY {
            (10., 2. * 9.)
        } else {
            (18., 2. * ANSWER_SPACE)
        };
        last = last.min_w(COLUMN * longest + space + 2.);
    }
    let save = other("choose", "save route", "save").on_press(take("choose", false));
    let save = super::held(save, held || lost || s.running()).off(missing);
    foot_with(width, Some(out)).child(save).child(last)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{devices::fixture, scenes::SCENES};
    use rune::{App, AppSpec, ElementInfo, Env, Key, KeyEvent, Mods, Runtime};

    /// One of the inspection scenes with a change, and no window or engine.
    pub fn show(
        scene: &str,
        change: impl Fn(&mut State) + 'static,
        (scale, size): (u32, (f32, f32)),
    ) -> Runtime<State> {
        let open = SCENES.iter().find(|(name, _)| *name == scene).unwrap().1;
        let spec = AppSpec {
            // It lifts the shield over what a press has brought up.
            poll: Some(State::poll),
            ..AppSpec::new("Device dialogs", size, State::default, crate::ui::view)
        };
        let mut rt = App::new(spec)
            .init(move || {
                let mut s = State::default();
                open(&mut s);
                change(&mut s);
                s.settings.preferences.ui_scale = scale;
                s
            })
            .on_key_capture(State::key_first)
            .headless_runtime(size, Env::new(true, 1.));
        rt.frame(0.);
        rt.frame(0.016);
        rt
    }
    pub const ROOM: (u32, (f32, f32)) = (100, (1280., 800.));
    /// What is wrong with the dialog on screen: the audit's findings, and
    /// anything that sticks out of the dialog or of the control it is in.
    pub fn faults(rt: &Runtime<State>) -> Vec<String> {
        let mut faults: Vec<_> = crate::ui::heard::audit(&rt)
            .iter()
            .map(|i| format!("{i:?}"))
            .collect();
        let all = rt.elements();
        let pane = all
            .iter()
            .find(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("dialog-") && k != "dialog-scroll")
            })
            .expect("a dialog");
        let boxes = all.iter().filter(|e| {
            e.path == pane.path
                || matches!(e.role, "radio" | "button") && e.path.starts_with(&pane.path)
        });
        for frame in boxes {
            let inside = format!("{}/", frame.path);
            let [x, y, w, h] = frame.rect;
            for e in all.iter().filter(|e| e.path.starts_with(&inside)) {
                let [ex, ey, ew, eh] = e.rect;
                let wide = ex < x - 0.6 || ex + ew > x + w + 0.6;
                // The dialog itself scrolls down.
                let tall = frame.path != pane.path && (ey < y - 0.6 || ey + eh > y + h + 0.6);
                if wide || tall {
                    faults.push(format!("{} sticks out of {:?}", e.path, frame.key));
                }
            }
        }
        faults
    }
    pub fn focused(rt: &Runtime<State>) -> Option<String> {
        rt.elements().into_iter().find(|e| e.focused)?.key
    }
    fn enter(rt: &mut Runtime<State>, key: &str) {
        rt.update(|s, tx| s.steady.tab_to(tx, key, true));
        rt.frame(0.016);
        assert_eq!(focused(rt).as_deref(), Some(key));
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.016);
        rt.frame(0.016);
    }
    fn rects(rt: &Runtime<State>, prefix: &str) -> Vec<[f32; 4]> {
        let rows = rt.elements().into_iter();
        rows.filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with(prefix)))
            .map(|e| e.rect)
            .collect()
    }
    /// Scrolls the dialog down from its top by this many points.
    pub fn scroll_to(rt: &mut Runtime<State>, down: f32) {
        let all = rt.elements();
        let area = all
            .iter()
            .find(|e| e.key.as_deref() == Some("dialog-scroll"));
        let [x, y, ..] = area.unwrap().rect;
        for by in [5000., -down] {
            rt.wheel(x + 6., y + 10., by);
            for _ in 0..4 {
                rt.frame(0.2);
            }
        }
    }
    pub fn press_at(rt: &mut Runtime<State>, (x, y): (f32, f32)) {
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.05);
    }
    /// The control that a press at this point is for.
    pub fn under(rt: &Runtime<State>, (x, y): (f32, f32)) -> Option<String> {
        let controls: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| e.focusable && e.key.as_deref() != Some("dialog-scroll"))
            .filter_map(|e| e.key)
            .collect();
        let hit = rt.elements_at(x, y).into_iter();
        hit.filter_map(|e| e.key().map(str::to_owned))
            .find(|key| controls.contains(key))
    }
    /// The controls in the dialog that a pointer reaches, each at a point in it.
    pub fn in_reach(rt: &Runtime<State>, starts: &[&str]) -> Vec<(String, (f32, f32))> {
        let named = rt
            .elements()
            .into_iter()
            .filter_map(|e| Some((e.key?, e.rect)));
        let named = named.filter(|(key, _)| starts.iter().any(|start| key.starts_with(start)));
        named
            .map(|(key, [x, y, w, h])| (key, (x + w * 0.4, y + h / 2.)))
            .filter(|(key, at)| under(rt, *at).as_ref() == Some(key))
            .collect()
    }
    fn drivers(s: &mut State) {
        for name in ["Studio USB ASIO", "Voicemeeter Potato Insert Virtual ASIO"] {
            let mut row = fixture::pair(name, name);
            row.backend = DeviceBackend::Asio;
            row.display_name = name.into();
            row.input_endpoint_name = None;
            row.output_endpoint_name = None;
            row.catalog_id = crate::audio_config::descriptor_catalog_id(&row);
            s.picker.catalog.descriptors.push(row);
        }
        s.picker.set_mode(DeviceBackend::Asio);
        let id = s.picker.rows().last().unwrap().catalog_id.clone();
        s.picker.choose(&id);
    }

    #[test]
    fn every_state_is_accessible_and_stays_inside_the_dialog() {
        type Change = fn(&mut State);
        let states: [(&str, &str, Change); 14] = [
            ("chosen", "devices", |_| {}),
            ("many", "studio", |_| {}),
            ("opened", "studio", |s| {
                s.show_details(true);
                s.advanced = true;
            }),
            ("suggested", "welcome", |_| {}),
            ("closed check", "welcome", probing),
            ("closed driver", "setup", |s| {
                drivers(s);
                s.show_details(false);
            }),
            ("format", "welcome", |s| {
                s.picker.error = Some(devices::FORMAT_CHANGED.into())
            }),
            ("scanning", "setup", |s| s.picker.scanning = true),
            ("empty", "setup", |s| s.picker.catalog.descriptors.clear()),
            ("no pair", "setup", |s| {
                s.picker.set_mode(DeviceBackend::DirectSound)
            }),
            ("lost", "devices", |s| {
                s.picker.caps = None;
                s.picker.error = Some("Device not found. Reconnect it and rescan.".into());
            }),
            ("checking", "devices", |s| {
                s.picker.caps = None;
                s.picker.probing = true;
            }),
            ("driver", "setup", |s| {
                drivers(s);
                s.picker.error = Some("The driver did not answer.".into());
            }),
            ("inserts", "setup", |s| {
                drivers(s);
                s.probe();
                let caps = s.picker.caps.as_mut().unwrap();
                caps.vm_profile = Some(crate::audio_config::VmProfile::PotatoInsert);
                s.session.device = s.picker.config();
                s.insert_warnings = vec!["PATCH INSERT is on for channel 3.".into()];
            }),
        ];
        for (name, scene, change) in states {
            for view in [ROOM, (100, (533., 400.)), (150, (800., 600.))] {
                let rt = show(scene, change, view);
                let faults = faults(&rt);
                assert!(faults.is_empty(), "{name} {view:?}\n{}", faults.join("\n"));
            }
        }
    }

    #[test]
    fn choosing_a_device_never_moves_a_row() {
        let mut rt = show("studio", |_| {}, ROOM);
        let before = (rects(&rt, "input-"), rects(&rt, "output-"));
        assert!(!before.0.is_empty() && !before.1.is_empty());
        rt.update(|s, _| {
            let row = s.picker.catalog.descriptors[0].catalog_id.clone();
            s.choose_device(&row);
        });
        rt.frame(0.016);
        assert_eq!((rects(&rt, "input-"), rects(&rt, "output-")), before);
    }

    /// Presses every row in sight, and again at the same point while the choice
    /// is `checked`, and in a dialog that is scrolled by any amount. No row may
    /// move, and the second press may choose nothing else.
    pub fn rows_hold(scene: &str, change: fn(&mut State), rows: &[&str], checked: fn(&mut State)) {
        std::thread::scope(|threads| {
            for view in VIEWS {
                threads.spawn(move || rows_hold_in(view, scene, change, rows, checked));
            }
        });
    }
    fn rows_hold_in(
        view: (u32, (f32, f32)),
        scene: &str,
        change: fn(&mut State),
        rows: &[&str],
        checked: fn(&mut State),
    ) {
        let places = |rt: &Runtime<State>| -> Vec<_> {
            let all = rt.elements().into_iter();
            all.filter(|e| e.role == "radio")
                .filter_map(|e| Some((e.key?, e.rect)))
                .filter(|(key, _)| rows.iter().any(|start| key.starts_with(start)))
                .collect()
        };
        let choice = |s: &State| {
            let plan = s
                .session
                .start
                .as_ref()
                .and_then(|start| start.plan.as_ref());
            (
                s.picker.input.clone(),
                s.picker.selected.clone(),
                s.headphones.selected.clone(),
                plan.map(|p| p.rows().iter().map(|r| r.selected).collect::<Vec<_>>()),
            )
        };
        let mut pressed = 0;
        let mut rt = show(scene, change, view);
        for down in [0., 40., 200., 5000.] {
            // What a press takes away is back before the next one, and what is
            // scrolled to the end then is at the end with it.
            let again = |rt: &mut Runtime<State>| {
                rt.update(move |s, _| change(s));
                rt.frame(0.016);
                scroll_to(rt, down);
            };
            again(&mut rt);
            let known = places(&rt);
            let mut reach = in_reach(&rt, rows);
            reach.retain(|(key, _)| known.iter().any(|(row, _)| row == key));
            // The first, the last and some between, or it takes too long.
            let step = (reach.len() / 3).max(1);
            for (key, _) in reach.into_iter().rev().step_by(step) {
                let case = format!("{scene} {view:?}, {down} down, {key}");
                again(&mut rt);
                let now = in_reach(&rt, rows).into_iter().find(|(row, _)| *row == key);
                let Some((_, at)) = now else {
                    continue;
                };
                let before = places(&rt);
                press_at(&mut rt, at);
                assert_eq!(places(&rt), before, "{case}: pressed");
                let chosen = choice(&rt.state);
                rt.update(move |s, _| checked(s));
                rt.frame(0.05);
                assert_eq!(places(&rt), before, "{case}: checked");
                press_at(&mut rt, at);
                assert_eq!(choice(&rt.state), chosen, "{case}: pressed again");
                rt.update(|s, _| s.probe());
                rt.frame(0.6);
                assert_eq!(places(&rt), before, "{case}: done");
                pressed += 1;
            }
        }
        assert!(pressed > 2, "{scene} {view:?}: {pressed} rows");
    }
    fn probing(s: &mut State) {
        s.picker.caps = None;
        s.picker.probing = true;
    }
    const VIEWS: [(u32, (f32, f32)); 4] = [
        (100, (1280., 768.)),
        (100, (860., 560.)),
        (100, (533., 400.)),
        (150, (860., 560.)),
    ];

    #[test]
    fn no_device_moves_while_one_is_checked() {
        rows_hold("studio", |_| {}, &["input-", "output-"], probing);
    }

    /// As when the check fails, and as after an error that a choice takes away.
    #[test]
    fn no_device_moves_when_an_error_comes_or_goes() {
        let failed = |s: &mut State| {
            s.picker.caps = None;
            s.picker.error = Some("The device did not respond. Reconnect it.".into());
        };
        rows_hold("studio", failed, &["input-", "output-"], failed);
    }

    #[test]
    fn choosing_what_a_search_found_moves_no_row() {
        let search = |s: &mut State| {
            s.picker.select_input("Line 3".into());
            s.input_search = rune::TextEdit::new("mic");
        };
        let mut rt = show("studio", search, ROOM);
        let kept = rects(&rt, "input-6");
        let found = in_reach(&rt, &["input-"]);
        let keys: Vec<_> = found.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(
            keys,
            ["input-0", "input-1", "input-2", "input-4", "input-6"]
        );
        assert_eq!(rects(&rt, "input-").last(), kept.last(), "it is last");
        press_at(&mut rt, found[1].1);
        assert_eq!(under(&rt, found[1].1).as_deref(), Some("input-1"));
        assert_eq!(in_reach(&rt, &["input-"]), found[..4]);
        // The kept one is a part of the same choice.
        let rt = show("studio", search, ROOM);
        let all = rt.elements();
        let group = all
            .iter()
            .find(|e| e.label.as_deref() == Some("Choose input"));
        let path = format!("{}/", group.unwrap().path);
        let kept = all.iter().find(|e| e.key.as_deref() == Some("input-6"));
        assert!(kept.unwrap().path.starts_with(&path));
    }

    /// As wide as any value of the format gets.
    fn large(s: &mut State) {
        let caps = s.picker.caps.as_mut().unwrap();
        caps.input_channel_names = vec!["In".into(); 64];
        caps.output_channel_names = vec!["Out".into(); 64];
        caps.default_sample_rate_hz = Some(192_000);
        caps.default_buffer_size_samples = Some(4096);
    }
    /// All of the page: the first run has the rest of it behind a button.
    fn opened(s: &mut State) {
        s.show_details(true);
        s.advanced = true;
    }
    /// The heading of the format, its button and the switch below its values.
    fn format_places(rt: &Runtime<State>) -> Vec<Vec<[f32; 4]>> {
        let keys = ["format", "selected-pair", "reconnect"];
        // At 150 % the last digits of a place come and go.
        let round = |r: [f32; 4]| r.map(|v| (v * 50.).round() / 50.);
        let places = |key| rects(rt, key).into_iter().map(round).collect();
        keys.map(places).to_vec()
    }
    #[test]
    fn the_format_keeps_its_place_during_a_check() {
        let narrow = [(150, (533., 400.)), (100, (700., 560.)), ROOM];
        for (scene, change) in [("devices", large as fn(&mut State)), ("studio", opened)] {
            for view in VIEWS.into_iter().chain(narrow) {
                let case = format!("{scene} {view:?}");
                let mut rt = show(scene, change, view);
                let before = format_places(&rt);
                assert!(before[0].len() == 1 && before[2].len() == 1, "{case}");
                rt.update(|s, _| probing(s));
                rt.frame(0.05);
                assert_eq!(format_places(&rt), before, "{case}: checking");
                let faults = faults(&rt);
                assert!(faults.is_empty(), "{case}\n{}", faults.join("\n"));
                rt.update(|s, _| s.probe());
                rt.frame(0.05);
                assert_eq!(format_places(&rt), before, "{case}: done");
            }
        }
    }

    /// The names that are selected can need another line than the last ones did.
    #[test]
    fn the_format_keeps_its_place_when_another_device_is_chosen() {
        for view in VIEWS.into_iter().chain([(150, (533., 400.)), ROOM]) {
            const LONG: &str = "Microphone (USB PnP Sound Device with a very long name, port 2)";
            let named = |s: &mut State| {
                let rows = &mut s.picker.catalog.descriptors;
                for row in rows.iter_mut().take(8) {
                    *row = pair_of(LONG, row.output_endpoint_id.as_ref().unwrap());
                }
                s.show_details(true);
            };
            let mut rt = show("studio", named, view);
            let before = format_places(&rt);
            assert_eq!(before[1].len(), 1, "{view:?}");
            for output in ["Bluetooth headset", "Speakers (Realtek Audio)"] {
                rt.update(move |s, _| {
                    let row = pair_of(LONG, output);
                    s.choose_device(&row.catalog_id);
                    assert!(s.picker.caps.is_some());
                });
                rt.frame(0.05);
                assert_eq!(format_places(&rt), before, "{view:?} {output}");
            }
        }
    }

    #[test]
    fn a_checked_driver_brings_its_format_into_view_with_the_focus() {
        for view in SMALL.into_iter().chain([VIEWS[0], VIEWS[1]]) {
            let mut rt = show("setup", drivers, view);
            enter(&mut rt, "check-driver");
            rt.frame(0.6);
            assert!(rt.state.picker.caps.is_some());
            assert_eq!(focused(&rt).as_deref(), Some("format"), "{view:?}");
            assert!(whole(&found(&rt, "format").unwrap()), "{view:?}");
            // Where somebody has closed them there is no format to go to.
            let closed = |s: &mut State| {
                drivers(s);
                s.show_details(false);
            };
            let mut rt = show("setup", closed, view);
            enter(&mut rt, "check-driver");
            rt.frame(0.6);
            assert!(rt.state.picker.caps.is_some() && found(&rt, "format").is_none());
            assert_eq!(focused(&rt).as_deref(), Some(DETAILS), "{view:?}");
            assert!(whole(&found(&rt, DETAILS).unwrap()), "{view:?}");
        }
    }

    #[test]
    fn checking_a_driver_leaves_its_button_in_place() {
        for view in VIEWS.into_iter().chain([(150, (533., 400.)), ROOM]) {
            for failed in [false, true] {
                let mut rt = show(
                    "setup",
                    move |s| {
                        drivers(s);
                        s.picker.error = failed.then(|| "The driver did not answer.".into());
                    },
                    view,
                );
                // At 150 % the last digit of a place can differ.
                let rects = |rt: &Runtime<State>, key: &str| -> Vec<[f32; 4]> {
                    let all = rects(rt, key).into_iter();
                    all.map(|rect| rect.map(|v| (v * 100.).round())).collect()
                };
                let before = rects(&rt, "check-driver");
                assert_eq!(before.len(), 1, "{view:?}");
                rt.update(|s, _| {
                    s.picker.error = None;
                    s.picker.probing = true;
                });
                rt.frame(0.05);
                assert_eq!(rects(&rt, "check-driver"), before, "{view:?}: checking");
                rt.update(|s, _| {
                    s.picker.probing = false;
                    s.picker.error = Some("The driver did not answer.".into());
                });
                rt.frame(0.05);
                assert_eq!(rects(&rt, "check-driver"), before, "{view:?}: failed");
            }
        }
    }

    #[test]
    fn choosing_an_audio_system_leaves_all_of_them_in_place() {
        // In some widths only some of the descriptions need a second line.
        let narrow = [(100, (640., 480.)), (100, (700., 560.))];
        let mut moved = 0;
        for view in VIEWS.into_iter().chain(narrow) {
            for tab in [false, true] {
                let set = move |s: &mut State| s.settings.setup.completed = tab;
                let mut rt = show("studio", set, view);
                if !tab {
                    enter(&mut rt, DETAILS);
                    rt.frame(0.6);
                }
                let mut pressed = 0;
                for ix in (0..devices::MODES.len()).chain([0]) {
                    let key = format!("mode-{ix}");
                    let tops = |rt: &Runtime<State>| -> Vec<_> {
                        rects(rt, "mode-").iter().map(|r| r[1]).collect()
                    };
                    // What a system without devices says shows when it comes. With another
                    // one it stays, and has been read.
                    let known = found(&rt, "devices-empty").is_some();
                    if !tab {
                        // It can have led away from them.
                        let on = key.clone();
                        rt.update(|_, tx| tx.scroll_into_view(on));
                        rt.frame(0.6);
                        rt.frame(0.6);
                    }
                    let before = tops(&rt);
                    let Some((_, at)) = in_reach(&rt, &[&key]).pop() else {
                        continue;
                    };
                    rt.frame(0.6);
                    press_at(&mut rt, at);
                    let case = format!("{view:?}, tab {tab}, {key}");
                    assert_eq!(rt.state.picker.backend, devices::MODES[ix], "{case}");
                    rt.frame(0.6);
                    rt.frame(0.6);
                    pressed += 1;
                    // If there is nothing to list, that is what somebody has to read now.
                    let page = found(&rt, "dialog-scroll").unwrap().rect;
                    let empty = found(&rt, "devices-empty").map(|e| e.rect);
                    if let Some([_, y, _, h]) = empty.filter(|_| !tab && !known) {
                        let whole = y >= page[1] && y + h <= page[1] + page[3];
                        assert!(whole, "{case}: {y} {h} in {page:?}");
                        if tops(&rt) != before {
                            moved += 1;
                            continue;
                        }
                    }
                    assert_eq!(tops(&rt), before, "{case}");
                    assert_eq!(under(&rt, at), Some(key), "{case}");
                }
                assert!(tab || pressed == 6, "{view:?}: {pressed} in reach");
            }
        }
        assert!(moved > 0);
    }

    #[test]
    fn a_double_click_chooses_nothing_in_the_list_it_brings_up() {
        let mut hit = 0;
        for view in VIEWS {
            let mut rt = show(
                "studio",
                |s| s.picker.set_mode(DeviceBackend::WasapiExclusive),
                view,
            );
            rt.frame(0.6);
            let Some((_, at)) = in_reach(&rt, &["use-windows-audio"]).pop() else {
                continue;
            };
            press_at(&mut rt, at);
            assert_eq!(rt.state.picker.backend, DeviceBackend::WasapiShared);
            let before = (
                rt.state.picker.input.clone(),
                rt.state.picker.selected.clone(),
            );
            let row = under(&rt, at).filter(|key| key.contains("put-"));
            press_at(&mut rt, at);
            let after = (
                rt.state.picker.input.clone(),
                rt.state.picker.selected.clone(),
            );
            assert_eq!(after, before, "{view:?} {row:?}");
            if row.is_some() {
                hit += 1;
                rt.frame(0.6);
                press_at(&mut rt, at);
                let last = (
                    rt.state.picker.input.clone(),
                    rt.state.picker.selected.clone(),
                );
                assert_ne!(last, before, "{view:?} {row:?}");
            }
        }
        assert!(hit > 0, "no row came up under the pointer");
    }

    #[test]
    fn a_way_out_of_an_empty_mode_hands_focus_to_the_mode_it_leads_to() {
        // The first run closes the audio systems again. It had them open for this one.
        for (tab, rest) in [(false, DETAILS), (true, "mode-0")] {
            let set = move |s: &mut State| {
                s.settings.setup.completed = tab;
                s.picker.set_mode(DeviceBackend::WasapiExclusive);
            };
            let mut rt = show("setup", set, ROOM);
            assert!(rt.find("mode-2").is_some());
            enter(&mut rt, "use-windows-audio");
            assert_eq!(rt.state.picker.backend, DeviceBackend::WasapiShared);
            assert_eq!(focused(&rt).as_deref(), Some(rest));
            assert!(rt.find("input-0").is_some() && rt.find("use-windows-audio").is_none());
            assert_eq!(rt.find("mode-0").is_some(), tab);
        }
    }

    #[test]
    fn a_missing_device_offers_one_way_to_look_again() {
        let find = |s: &str, change: fn(&mut State)| {
            let rt = show(s, change, ROOM);
            let keys = rt.elements().into_iter().filter_map(|e| e.key);
            keys.filter(|k| k == "rescan-list" || k == "check-driver")
                .collect::<Vec<_>>()
        };
        let lost = |s: &mut State| {
            s.picker.caps = None;
            s.picker.error = Some("Device not found.".into());
        };
        assert_eq!(find("devices", lost), ["rescan-list"]);
        let gone = |s: &mut State| {
            s.picker.catalog.descriptors.clear();
            s.picker.error = Some("Studio USB is unavailable.".into());
        };
        assert_eq!(find("setup", gone), ["rescan-list"]);
        // The dialog's head has another button for it, which is only "rescan".
        let rt = show("setup", gone, ROOM);
        let all = rt.elements();
        let name = |key: &str| {
            let found = all.iter().find(|e| e.key.as_deref() == Some(key));
            found.unwrap().accessible_name.clone()
        };
        assert_eq!(name("rescan-list").as_deref(), Some("Rescan for devices"));
        assert_ne!(name("rescan"), name("rescan-list"));
        // A driver that failed its check is there. Check it again instead.
        let failed = |s: &mut State| {
            drivers(s);
            s.picker.error = Some("The driver did not answer.".into());
        };
        assert_eq!(find("setup", failed), ["check-driver"]);
        // With its channels known, the error is about something else.
        let other = |s: &mut State| s.picker.error = Some("The saved format has changed.".into());
        assert!(find("devices", other).is_empty());
    }

    fn pair_of(input: &str, output: &str) -> DeviceDescriptor {
        fixture::pair(input, output)
    }
    fn found(rt: &Runtime<State>, key: &str) -> Option<ElementInfo> {
        let mut all = rt.elements().into_iter();
        all.find(|e| e.key.as_deref() == Some(key))
    }
    /// All that a click in the dialog can change.
    fn answers(s: &State) -> String {
        let p = &s.picker;
        format!(
            "{:?} {:?} {:?} {} {} {:?} {:?} {} {:?}",
            p.backend,
            p.input,
            p.selected,
            p.reconnect,
            p.safer_buffer,
            p.rate,
            p.buffer,
            s.advanced,
            s.dialog,
        )
    }

    /// The question is over the devices, and its answer brings them back.
    #[test]
    fn a_double_click_on_a_way_out_of_the_question_changes_no_device() {
        let mut hit = std::collections::BTreeSet::new();
        // How many devices there are decides what the question is over.
        let plain = [1, 3, 6].map(|rows| ("devices", rows, VIEWS[0]));
        let long = VIEWS.map(|view| ("studio", 64, view));
        for (scene, rows, view) in plain.into_iter().chain(long) {
            let mut rt = show(
                scene,
                move |s| {
                    s.picker.catalog.descriptors.truncate(rows);
                    if rows > 6 {
                        opened(s);
                    }
                },
                view,
            );
            for (key, right, down) in [
                ("cancel", 0.1, 0.9),
                ("cancel", 0.5, 0.5),
                ("cancel", 0.9, 0.1),
                ("dismiss", 0.5, 0.5),
            ] {
                let case = format!("{scene} {rows} {view:?} {key} {right} {down}");
                rt.update(|s, _| s.set_device(true));
                rt.frame(0.05);
                rt.frame(0.6);
                assert_eq!(rt.state.dialog, Dialog::Start, "{case}");
                let [x, y, w, h] = found(&rt, key).unwrap().rect;
                let at = (x + w * right, y + h * down);
                press_at(&mut rt, at);
                assert_eq!(rt.state.dialog, Dialog::Devices, "{case}");
                let before = answers(&rt.state);
                let below = under(&rt, at);
                press_at(&mut rt, at);
                assert_eq!(answers(&rt.state), before, "{case}: {below:?}");
                if below.as_deref() == Some("reconnect") {
                    rt.frame(0.6);
                    press_at(&mut rt, at);
                    assert_ne!(answers(&rt.state), before, "{case}: a later click");
                }
                hit.extend(below);
                rt.frame(0.6);
            }
        }
        assert!(hit.contains("reconnect"), "only {hit:?} came up");
    }

    /// Clicks a row, takes what it holds away as when a device is unplugged, and
    /// clicks the row that has its place and its key now.
    pub fn no_next_row(
        (scene, change): (&str, fn(&mut State)),
        key: &str,
        leave: fn(&mut State),
        chosen: fn(&State) -> String,
    ) {
        let mut hit = 0;
        for view in VIEWS {
            let mut rt = show(scene, change, view);
            rt.frame(0.6);
            let Some((_, at)) = in_reach(&rt, &[key]).pop() else {
                continue;
            };
            let name = found(&rt, key).unwrap().accessible_name;
            press_at(&mut rt, at);
            rt.update(move |s, _| leave(s));
            rt.frame(0.05);
            if under(&rt, at).as_deref() != Some(key) {
                continue;
            }
            assert_ne!(found(&rt, key).unwrap().accessible_name, name, "{view:?}");
            let before = chosen(&rt.state);
            press_at(&mut rt, at);
            assert_eq!(chosen(&rt.state), before, "{scene} {view:?} {key}");
            rt.frame(0.6);
            press_at(&mut rt, at);
            assert_ne!(chosen(&rt.state), before, "{view:?}: a later click");
            hit += 1;
        }
        assert!(hit > 0, "{key} was never in reach");
    }
    #[test]
    fn a_double_click_never_chooses_the_device_that_took_a_place() {
        let chosen = |s: &State| format!("{:?} {:?}", s.picker.input, s.picker.selected);
        let input = |s: &mut State| {
            let gone = Some("Microphone array (USB Audio)");
            let rows = &mut s.picker.catalog.descriptors;
            rows.retain(|row| row.input_endpoint_id.as_deref() != gone);
        };
        no_next_row(("studio", |_| {}), "input-1", input, chosen);
        let output = |s: &mut State| {
            let gone = Some("Speakers (USB Audio)");
            let rows = &mut s.picker.catalog.descriptors;
            rows.retain(|row| row.output_endpoint_id.as_deref() != gone);
        };
        no_next_row(("studio", |_| {}), "output-0", output, chosen);
    }

    fn progress(rt: &Runtime<State>) -> Vec<String> {
        let all = crate::ui::heard::heard(rt).into_iter();
        let bars = all.filter(|node| node.name.contains("progress") || node.kind == "ProgressBar");
        bars.map(|node| format!("{}: {}", node.name, node.value.unwrap_or_default()))
            .collect()
    }
    /// How many of the segments are filled, from the first one on.
    fn lit(rt: &Runtime<State>) -> usize {
        let all = rt.elements();
        let path = format!("{}/", found(rt, "setup-progress").unwrap().path);
        let segments: Vec<_> = all.iter().filter(|e| e.path.starts_with(&path)).collect();
        assert_eq!(segments.len(), numbered(rt).len());
        let full: Vec<_> = segments.iter().map(|e| e.fill == ORANGE).collect();
        assert!(full.is_sorted_by(|a, b| a >= b), "{full:?}");
        full.iter().filter(|full| **full).count()
    }
    /// The numbered steps on the page, as they are drawn.
    pub fn numbered(rt: &Runtime<State>) -> Vec<String> {
        let texts = rt.elements().into_iter().filter_map(|e| e.text);
        let number = |text: &String| {
            let mut all = text.chars();
            all.next() == Some('0')
                && all.next().is_some_and(|c| c.is_ascii_digit())
                && all.next() == Some('.')
        };
        texts.filter(number).collect()
    }
    fn stands_at(rt: &mut Runtime<State>, done: usize, case: &str) {
        // A segment lights up slowly.
        rt.frame(0.6);
        let all = numbered(rt).len();
        let told = format!("Setup progress: {done} of {all} settled");
        assert_eq!(progress(rt), [told], "{case}");
        assert_eq!(lit(rt), done, "{case}");
    }
    fn click(rt: &mut Runtime<State>, key: &str) {
        // What the last press has scrolled takes a press once it could be read.
        rt.frame(0.6);
        rt.frame(0.6);
        let (_, at) = in_reach(rt, &[key])
            .pop()
            .unwrap_or_else(|| panic!("no {key}"));
        press_at(rt, at);
    }

    #[test]
    fn the_first_run_is_a_setup_that_says_how_far_it_is() {
        let mut rt = show("setup", |_| {}, ROOM);
        assert_eq!(
            found(&rt, "dialog-Devices").unwrap().label.as_deref(),
            Some(SETUP)
        );
        assert!(found(&rt, "setup-first-run").is_some());
        assert_eq!(numbered(&rt), ["01. input", "02. output"]);
        stands_at(&mut rt, 0, "nothing is chosen");
        click(&mut rt, "input-1");
        stands_at(&mut rt, 1, "the input, and no output yet");
        click(&mut rt, "output-0");
        stands_at(&mut rt, 2, "the output, and its format was checked");
        rt.update(|s, _| probing(s));
        rt.frame(0.05);
        stands_at(&mut rt, 1, "the check is not done");
        rt.update(|s, _| {
            s.picker.probing = false;
            s.picker.error = Some("The device did not respond.".into());
        });
        rt.frame(0.05);
        stands_at(&mut rt, 1, "the check failed");
        rt.update(|s, _| s.picker.scanning = true);
        rt.frame(0.05);
        stands_at(&mut rt, 0, "a scan is looking for them again");
        rt.update(|s, _| {
            s.picker.scanning = false;
            s.picker.error = None;
            s.picker.catalog.descriptors.clear();
        });
        rt.frame(0.05);
        stands_at(&mut rt, 0, "no device is left");
        // A driver is one step for both ends.
        let mut rt = show("setup", drivers, ROOM);
        assert_eq!(numbered(&rt), ["01. asio driver"]);
        stands_at(&mut rt, 0, "the driver was not checked");
        rt.update(|s, _| s.probe());
        rt.frame(0.05);
        stands_at(&mut rt, 1, "it was");
    }

    /// What the setup fills in works as well as what somebody chose, and the head
    /// says what the foot does: that the audio can start.
    #[test]
    fn a_suggestion_that_can_start_lights_every_bar() {
        let ready = |rt: &Runtime<State>| {
            let all = rt.elements();
            let start = all
                .iter()
                .find(|e| e.key.as_deref() == Some("choose-start"));
            !start.unwrap().disabled
        };
        for key in ["default-pair", "input-0", DETAILS, "mode-0"] {
            let mut rt = show("welcome", |_| {}, ROOM);
            assert!(ready(&rt));
            stands_at(&mut rt, 2, "filled in");
            if key == "mode-0" {
                click(&mut rt, DETAILS);
            }
            click(&mut rt, key);
            assert!(ready(&rt), "{key}");
            stands_at(&mut rt, 2, key);
        }
        let mut rt = show("welcome", |_| {}, ROOM);
        click(&mut rt, DETAILS);
        click(&mut rt, "mode-1");
        assert!(!ready(&rt));
        stands_at(&mut rt, 0, "there is no driver");
    }

    #[test]
    fn only_a_new_profile_has_a_setup() {
        for (scene, change) in [
            ("devices", (|_| {}) as fn(&mut State)),
            ("setup", |s| s.settings.setup.completed = true),
            ("welcome", |s| s.settings.audio_device = s.picker.config()),
        ] {
            let rt = show(scene, change, ROOM);
            let title = found(&rt, "dialog-Devices").unwrap().label;
            assert_eq!(title.as_deref(), Some("Audio devices"));
            assert!(found(&rt, "setup-first-run").is_none() && progress(&rt).is_empty());
        }
    }

    /// All of the element that the lists and the dialog do not cut off is all of it.
    pub fn whole(e: &ElementInfo) -> bool {
        let near = |a: f32, b: f32| (a - b).abs() < 0.6;
        e.visible.iter().zip(e.rect).all(|(a, b)| near(*a, b))
    }
    /// One whole row of each list is in sight, and the chosen one if there is.
    fn lists_in_sight(rt: &Runtime<State>, sides: &[&str], case: &str) {
        for side in sides {
            let all = rt.elements().into_iter();
            let rows = all.filter(|e| {
                e.role == "radio" && e.key.as_deref().is_some_and(|k| k.starts_with(side))
            });
            let whole: Vec<_> = rows.filter(whole).filter_map(|e| e.key).collect();
            assert!(!whole.is_empty(), "{case}: no whole {side} row");
            let [_, row] = place(&rt.state, *side == "input-").unwrap();
            assert!(
                whole.contains(&row),
                "{case}: {row} is not in sight, only {whole:?}"
            );
        }
    }
    const SMALL: [(u32, (f32, f32)); 3] = [
        (100, (533., 400.)),
        (150, (860., 560.)),
        (150, (800., 600.)),
    ];
    #[test]
    fn the_dialog_opens_with_a_device_of_each_list_in_sight() {
        let last = |s: &mut State| {
            s.choose_device(&pair_of("Digital audio in", "Monitor speakers").catalog_id);
        };
        let both = ["input-", "output-"];
        for view in SMALL.into_iter().chain([VIEWS[0], VIEWS[1]]) {
            for (scene, change) in [
                ("welcome", (|_| {}) as fn(&mut State)),
                ("studio", |_| {}),
                ("studio", last),
            ] {
                let mut rt = show(scene, change, view);
                rt.frame(0.6);
                let case = format!("{scene} {view:?}");
                lists_in_sight(&rt, &both, &case);
                let on = rt.elements().into_iter().find(|e| e.focused).unwrap();
                assert!(whole(&on), "{case}: focus is on {:?}, out of sight", on.key);
                // As when the scan that runs while it opens ends.
                rt.update(|s, _| s.picker.scanning = true);
                rt.frame(0.6);
                rt.update(|s, _| s.picker.scanning = false);
                rt.frame(0.05);
                rt.frame(0.6);
                lists_in_sight(&rt, &both, &format!("{case}, scanned"));
            }
            // Without a choice there are no outputs yet. The defaults come later.
            let mut rt = show("setup", |_| {}, view);
            rt.frame(0.6);
            lists_in_sight(&rt, &["input-"], &format!("setup {view:?}"));
            rt.update(|s, _| s.prefill_setup());
            rt.frame(0.05);
            rt.frame(0.6);
            lists_in_sight(&rt, &both, &format!("filled in {view:?}"));
        }
    }

    /// Every size of the window, with few and with many devices, of Windows and
    /// of ASIO, in the setup and as a page of the settings.
    fn in_every_list(
        sizes: &[(u32, (f32, f32))],
        check: impl Fn(&mut Runtime<State>, bool, &[&str], &str) + Sync,
    ) {
        fn asio(s: &mut State) {
            let many = s.picker.inputs().len() > 5;
            s.picker.catalog.descriptors.clear();
            drivers(s);
            for ix in 3..=if many { 8 } else { 3 } {
                let mut row = s.picker.catalog.descriptors[0].clone();
                row.display_name = format!("Studio USB ASIO {ix}");
                row.input_endpoint_id = Some(row.display_name.clone());
                row.catalog_id = crate::audio_config::descriptor_catalog_id(&row);
                s.picker.catalog.descriptors.push(row);
            }
            s.probe();
            assert_eq!(s.picker.rows().count(), if many { 8 } else { 3 });
            assert!(s.picker.caps.is_some());
        }
        /// Its rows are higher than all others.
        fn virtual_cable(s: &mut State) {
            use crate::devices::virtual_cable::fixture::{catalog, PLAYS, RECORDS};
            let names = |all: Vec<String>, end: &str| {
                let mut all = all;
                all.insert(1, end.to_owned());
                all
            };
            let rows = &s.picker.catalog.descriptors;
            let mut found = [vec![], vec![]];
            for row in rows {
                let ends = [&row.input_endpoint_id, &row.output_endpoint_id];
                for (all, end) in found.iter_mut().zip(ends) {
                    let end = end.clone().unwrap();
                    if !all.contains(&end) {
                        all.push(end);
                    }
                }
            }
            let [inputs, outputs] = found;
            let (inputs, outputs) = (names(inputs, RECORDS), names(outputs, PLAYS));
            let [inputs, outputs] =
                [&inputs, &outputs].map(|all| all.iter().map(String::as_str).collect::<Vec<_>>());
            let known = catalog(&inputs, &outputs, &[[RECORDS, PLAYS]]);
            s.picker.catalog.descriptors = known.descriptors;
            assert!(s.virtual_cable().is_some());
        }
        let check = &check;
        std::thread::scope(|threads| {
            for view in sizes {
                threads.spawn(move || {
                    // The first run of a new profile can have its details open.
                    for (scene, tab, driver, cable) in [
                        ("setup", false, false, false),
                        ("welcome", false, false, false),
                        ("opened welcome", false, false, false),
                        ("devices", true, false, false),
                        ("devices", true, true, false),
                        ("studio", false, false, false),
                        ("opened studio", false, false, false),
                        ("studio", true, false, false),
                        ("studio", false, true, false),
                        ("studio", true, true, false),
                        ("welcome", false, false, true),
                        ("opened welcome", false, false, true),
                        ("devices", true, false, true),
                        ("studio", false, false, true),
                        ("opened studio", false, false, true),
                        ("studio", true, false, true),
                    ] {
                        let known = scene.trim_start_matches("opened ");
                        let change = move |s: &mut State| {
                            s.settings.setup.completed = tab;
                            if known != scene {
                                s.show_details(true);
                            }
                            if driver {
                                asio(s);
                            }
                            if cable {
                                virtual_cable(s);
                            }
                        };
                        let mut rt = show(known, change, *view);
                        rt.frame(0.6);
                        assert_eq!(super::first_run(&rt.state), !tab, "{scene}");
                        let at =
                            format!("{scene} {view:?}, tab {tab}, driver {driver}, cable {cable}");
                        let lists: &[&str] = match (driver, scene) {
                            (true, _) => &["ASIO driver-list"],
                            // There is no output before an input is chosen.
                            (_, "setup") => &["input-list"],
                            _ => &["input-list", "output-list"],
                        };
                        check(&mut rt, tab, lists, &at);
                    }
                });
            }
        });
    }
    fn rows_of(rt: &Runtime<State>, list: &str) -> Vec<ElementInfo> {
        let path = format!("{}/", found(rt, list).unwrap().path);
        let all = rt.elements().into_iter();
        all.filter(|e| e.role == "radio" && e.path.starts_with(&path))
            .collect()
    }

    #[test]
    fn all_that_a_list_shows_of_itself_is_in_sight() {
        let sizes = [(533., 400.), (640., 480.), (860., 560.), (1280., 768.)];
        let sizes: Vec<_> = sizes.iter().flat_map(|s| [(100, *s), (150, *s)]).collect();
        in_every_list(&sizes, |rt, tab, lists, at| {
            // Where they are under each other, the first one is.
            let tops: Vec<_> = lists.iter().map(|l| found(rt, l).unwrap().rect).collect();
            let beside = tops.iter().all(|rect| rect[1] == tops[0][1]);
            let lists = if beside { lists } else { &lists[..1] };
            let tabs = found(rt, "settings-tabs");
            if let Some(tabs) = &tabs {
                assert!(tab && whole(tabs), "{at}: the tabs are out of sight");
            }
            // The least window has no room for the tabs and a list at once.
            if tabs.is_some_and(|tabs| tabs.path.contains("dialog-scroll")) {
                rt.update(|_, tx| tx.scroll_into_view("ASIO driver-list"));
                rt.update(|_, tx| tx.scroll_into_view("input-list"));
                rt.frame(0.016);
                rt.frame(1.);
            }
            for key in lists {
                let list = found(rt, key).unwrap();
                let (seen, all) = (list.visible, list.rect);
                assert!(whole(&list), "{at}: {key}, {seen:?} of {all:?}");
                // It ends with a row or inside of one, never between two.
                let end = all[1] + all[3];
                let rows = rows_of(rt, key);
                let last = rows.last().unwrap().rect;
                if last[1] + last[3] > end + 0.6 {
                    let cut = rows.iter().map(|row| row.rect);
                    let into = cut
                        .filter(|row| row[1] < end && row[1] + row[3] > end)
                        .map(|row| end - row[1])
                        .next();
                    assert!(into.is_some_and(|by| by > 5.), "{at}: {key}, {into:?}");
                }
            }
        });
    }

    #[test]
    fn every_row_of_a_list_can_be_brought_into_sight() {
        // The lowest lists, and the narrowest ones.
        let sizes = [
            (100, (533., 400.)),
            (150, (533., 400.)),
            (150, (860., 560.)),
        ];
        in_every_list(&sizes, |rt, _, lists, at| {
            for list in lists {
                for row in rows_of(rt, list) {
                    let key = row.key.unwrap();
                    let to = key.clone();
                    // As the arrow keys do.
                    rt.update(move |s, tx| s.steady.tab_to(tx, to.clone(), true));
                    rt.frame(0.016);
                    rt.frame(1.);
                    let row = found(rt, &key).unwrap();
                    // A page can rest between two pixels, which takes one off.
                    let cut = row.rect.iter().zip(row.visible);
                    let cut = cut.map(|(a, b)| (a - b).abs()).fold(0., f32::max);
                    assert!(
                        row.focused && cut <= 1.,
                        "{at}: {key}, {:?} of {:?} in {:?}",
                        row.visible,
                        row.rect,
                        found(rt, list).map(|list| (list.rect, list.visible, list.scrolled))
                    );
                }
            }
        });
    }

    /// The lists are above each other in a narrow page, and one can be longer.
    #[test]
    fn no_list_lies_on_what_is_below_it() {
        for view in [(150, (533., 400.)), (100, (420., 700.)), VIEWS[0]] {
            for scene in ["setup", "devices", "studio"] {
                let mut rt = show(scene, |_| {}, view);
                rt.frame(0.6);
                let end = |key: &str| {
                    let [_, y, _, h] = found(&rt, key)?.rect;
                    Some((y, y + h))
                };
                let at = format!("{scene} {view:?}");
                let (input, output) = (
                    end("input-choices").unwrap(),
                    end("output-choices").unwrap(),
                );
                let lists = [
                    ("input-list", input),
                    ("output-list", output),
                    ("output-none", output),
                ];
                for (key, room) in lists {
                    let last = end(key).map_or(0., |list| list.1);
                    assert!(last <= room.1 + 0.6, "{at}: {key} ends at {last}, {room:?}");
                }
                let below = output.0 >= input.1 || output.0 == input.0;
                assert!(below, "{at}: {input:?}, {output:?}");
                if let Some(format) = end("format") {
                    assert!(format.0 >= input.1.max(output.1), "{at}: {format:?}");
                }
            }
        }
    }

    /// The last thing of the page is a switch, or the button for the rest of it, and
    /// nothing would say that it is there if the page ended before it.
    #[test]
    fn the_usual_window_shows_all_of_the_page_with_eight_devices() {
        let tab: &[_] = &["mode-0", "input-list", "output-list", "format", "reconnect"];
        let setup = &["mode-0", DETAILS, "input-list", "output-list"];
        for (tab, keys, last) in [(false, &setup[1..], UNDER), (true, tab, 13. + EDGE_SPACE)] {
            let mut rt = show(
                "studio",
                move |s| s.settings.setup.completed = tab,
                VIEWS[0],
            );
            rt.frame(0.6);
            for key in keys {
                let e = found(&rt, key).unwrap();
                assert!(
                    whole(&e),
                    "{key}, tab {tab}: {:?} of {:?}",
                    e.visible,
                    e.rect
                );
            }
            for list in ["input-list", "output-list"] {
                let rows = rows_of(&rt, list);
                let whole = rows.iter().filter(|row| whole(row)).count();
                assert!(whole >= 4, "{list}, tab {tab}: {whole} rows");
            }
            let area = found(&rt, "dialog-scroll").unwrap().rect;
            let [_, y, _, h] = found(&rt, keys[keys.len() - 1]).unwrap().rect;
            // The border and the space of its card, and the space below that.
            let end = y + h + last;
            assert!(end <= area[1] + area[3], "tab {tab}: {end} of {area:?}");
        }
        // With its details open the first run still has all of its lists in sight, and
        // the audio systems that change them. What is below goes on.
        for scene in ["studio", "welcome", "virtual-cable-setup"] {
            let mut rt = show(scene, |s| s.show_details(true), VIEWS[0]);
            rt.frame(0.6);
            for key in setup {
                let e = found(&rt, key).unwrap();
                assert!(whole(&e), "{scene}, {key}: {:?} of {:?}", e.visible, e.rect);
            }
            for list in ["input-list", "output-list"] {
                let rows = rows_of(&rt, list);
                let whole = rows.iter().filter(|row| whole(row)).count();
                assert!(whole >= 2, "{scene}, {list}: {whole} rows");
            }
        }
    }

    /// The first run is the two steps and a button. The button is in sight without
    /// scrolling, and in the same place whatever the lists have, whether it has opened
    /// the rest or not, and whatever has gone wrong. Nothing covers a part of it.
    #[test]
    fn the_first_run_shows_two_choices_and_a_button_in_one_place() {
        let low = (150, (533., 400.));
        let all = VIEWS.into_iter().chain([(150, (1280., 768.)), low]);
        for view in all {
            let mut places = Vec::new();
            for (scene, change) in [
                ("setup", (|_| {}) as fn(&mut State)),
                ("setup", |s| s.picker.scanning = true),
                ("setup", |s| s.picker.catalog.descriptors.clear()),
                ("welcome", |_| {}),
                ("welcome", probing),
                ("studio", |_| {}),
                ("virtual-cable-setup", |_| {}),
                ("virtual-cable-refused", |_| {}),
                ("setup-error", |_| {}),
            ] {
                let mut rt = show(scene, change, view);
                rt.frame(0.6);
                let button = found(&rt, DETAILS).unwrap();
                assert!(whole(&button), "{scene} {view:?}: {:?}", button.rect);
                assert_eq!(numbered(&rt), ["01. input", "02. output"], "{scene}");
                for key in ["mode-0", "format", "reconnect", MESSAGE] {
                    assert!(found(&rt, key).is_none(), "{scene}: {key}");
                }
                places.push(button.rect);
                // Down in the page as well, and with the rest open.
                for _ in 0..2 {
                    scroll_to(&mut rt, 5000.);
                    let button = found(&rt, DETAILS).unwrap();
                    assert!(whole(&button), "{scene} {view:?}: {:?}", button.rect);
                    places.push(button.rect);
                    let at = in_reach(&rt, &[DETAILS]).pop().unwrap().1;
                    press_at(&mut rt, at);
                    rt.frame(0.6);
                    rt.frame(0.6);
                    assert!(found(&rt, "mode-0").is_some() || button.expanded == Some(true));
                }
            }
            places.dedup();
            assert_eq!(places.len(), 1, "{view:?}: {places:?}");
        }
    }

    /// The settings have all of the page, and no button for a part of it.
    #[test]
    fn nothing_of_the_settings_is_behind_a_button() {
        for (scene, change) in [
            ("devices", (|_| {}) as fn(&mut State)),
            ("devices", |s| s.show_details(false)),
            ("studio", |s| s.settings.setup.completed = true),
        ] {
            let rt = show(scene, change, ROOM);
            assert!(found(&rt, DETAILS).is_none(), "{scene}");
            assert!(numbered(&rt).is_empty(), "{scene}");
            for key in ["mode-0", "format", "reconnect", MESSAGE] {
                assert!(found(&rt, key).is_some(), "{scene}: {key}");
            }
        }
    }

    fn expanded(rt: &Runtime<State>) -> Option<bool> {
        found(rt, DETAILS)?.expanded
    }
    /// Another format is news on every audio system, also for somebody who has closed the
    /// details before. Closed after it, they stay closed, whatever goes away again.
    #[test]
    fn a_changed_format_opens_the_details_on_every_audio_system() {
        for backend in devices::MODES {
            let change = move |s: &mut State| {
                if backend == DeviceBackend::Asio {
                    drivers(s);
                } else {
                    s.picker.set_mode(backend);
                }
            };
            let mut rt = show("setup", change, ROOM);
            let press = |rt: &mut Runtime<State>| {
                rt.update(|_, tx| tx.scroll_into_view(DETAILS));
                rt.frame(0.016);
                click(rt, DETAILS);
                rt.frame(0.6);
            };
            if expanded(&rt) == Some(false) {
                press(&mut rt);
            }
            press(&mut rt);
            assert_eq!(expanded(&rt), Some(false), "{backend:?}");
            rt.update(|s, _| s.picker.error = Some(devices::FORMAT_CHANGED.into()));
            rt.frame(0.6);
            assert_eq!(expanded(&rt), Some(true), "{backend:?}");
            assert!(found(&rt, "mode-0").is_some(), "{backend:?}");
            // The message goes with the next check, and the page stays as it is.
            let mut later = rt;
            later.update(|s, _| {
                s.keep_details();
                s.picker.error = None;
            });
            later.frame(0.6);
            assert_eq!(expanded(&later), Some(true), "{backend:?}");
            press(&mut later);
            assert_eq!(expanded(&later), Some(false), "{backend:?}");
            later.update(|s, _| s.picker.error = Some(devices::FORMAT_CHANGED.into()));
            later.frame(0.6);
            assert_eq!(expanded(&later), Some(true), "{backend:?}: once more");
            press(&mut later);
            later.update(|s, _| s.picker.error = None);
            later.frame(0.6);
            assert_eq!(
                expanded(&later),
                Some(false),
                "{backend:?}: closed after it"
            );
        }
    }
    #[test]
    fn the_details_open_by_themselves_for_what_needs_them() {
        let asio_only = |s: &mut State| {
            drivers(s);
            let rows = &mut s.picker.catalog.descriptors;
            rows.retain(|row| row.backend == DeviceBackend::Asio);
            s.picker.set_mode(DeviceBackend::WasapiShared);
        };
        let states: [(&str, bool, &str, fn(&mut State)); 9] = [
            ("nothing chosen", false, "setup", |_| {}),
            ("suggested", false, "welcome", |_| {}),
            ("scanning", false, "setup", |s| s.picker.scanning = true),
            ("no device at all", false, "setup", |s| {
                s.picker.catalog.descriptors.clear()
            }),
            ("a failed check", false, "welcome", |s| {
                s.picker.caps = None;
                s.picker.error = Some("Device not found.".into());
            }),
            ("a driver", true, "setup", drivers),
            ("another audio system", true, "setup", |s| {
                s.picker.set_mode(DeviceBackend::DirectSound)
            }),
            ("another format", true, "welcome", |s| {
                s.picker.error = Some(devices::FORMAT_CHANGED.into())
            }),
            (
                "only other audio systems have devices",
                true,
                "setup",
                asio_only,
            ),
        ];
        for (name, open, scene, change) in states {
            let mut rt = show(scene, change, ROOM);
            assert_eq!(expanded(&rt), Some(open), "{name}");
            assert_eq!(found(&rt, "mode-0").is_some(), open, "{name}");
            // It is a button all the same, both ways.
            for now in [!open, open] {
                rt.update(|_, tx| tx.scroll_into_view(DETAILS));
                rt.frame(0.016);
                click(&mut rt, DETAILS);
                rt.frame(0.6);
                assert_eq!(expanded(&rt), Some(now), "{name}");
                assert_eq!(found(&rt, "mode-0").is_some(), now, "{name}");
            }
        }
    }
    #[test]
    fn the_button_for_the_details_says_what_they_are_and_brings_them_into_sight() {
        let views = VIEWS.into_iter().chain([(150, (533., 400.))]);
        for view in views {
            for keys in [false, true] {
                let mut rt = show("welcome", |_| {}, view);
                // They come in above the lists, wherever these are scrolled to.
                scroll_to(&mut rt, 5000.);
                rt.frame(0.6);
                let button = found(&rt, DETAILS).unwrap();
                assert_eq!(
                    button.accessible_name.as_deref(),
                    Some("Audio system and format")
                );
                let at = in_reach(&rt, &[DETAILS]).pop().unwrap().1;
                if keys {
                    enter(&mut rt, DETAILS);
                } else {
                    press_at(&mut rt, at);
                }
                rt.frame(0.6);
                rt.frame(0.6);
                assert_eq!(expanded(&rt), Some(true), "{view:?}");
                let first = found(&rt, "mode-0").unwrap();
                assert!(whole(&first), "{view:?}: {:?}", first.visible);
                assert!(whole(&found(&rt, DETAILS).unwrap()), "{view:?}");
                if keys {
                    assert_eq!(focused(&rt).as_deref(), Some(DETAILS));
                    enter(&mut rt, DETAILS);
                } else {
                    let at = in_reach(&rt, &[DETAILS]).pop().unwrap().1;
                    press_at(&mut rt, at);
                }
                rt.frame(0.6);
                rt.frame(0.6);
                assert_eq!(expanded(&rt), Some(false), "{view:?}");
                if keys {
                    let on = found(&rt, DETAILS).unwrap();
                    assert!(on.focused && whole(&on), "{view:?}: {:?}", on.visible);
                } else {
                    // The steps are what the page is about.
                    let row = found(&rt, "input-0").unwrap();
                    assert!(row.visible[3] > 0., "{view:?}: {:?}", row.rect);
                }
            }
        }
    }
    /// The button stays under the pointer, and the second click would close them again.
    #[test]
    fn a_double_click_on_the_button_for_the_details_only_opens_them() {
        for view in VIEWS.into_iter().chain([(150, (533., 400.))]) {
            for scene in ["welcome", "studio"] {
                let mut rt = show(scene, |_| {}, view);
                rt.frame(0.6);
                let at = in_reach(&rt, &[DETAILS]).pop().unwrap().1;
                let before = answers(&rt.state);
                press_at(&mut rt, at);
                rt.frame(0.1);
                press_at(&mut rt, at);
                rt.frame(0.1);
                press_at(&mut rt, at);
                assert_eq!(answers(&rt.state), before, "{scene} {view:?}");
                assert_eq!(expanded(&rt), Some(true), "{scene} {view:?}");
                // A click later on is meant.
                rt.frame(0.6);
                press_at(&mut rt, at);
                assert_eq!(expanded(&rt), Some(false), "{scene} {view:?}");
            }
        }
    }
    /// Somebody who opens them and presses another audio system sees the lists change.
    #[test]
    fn the_lists_change_in_sight_of_the_audio_system() {
        let sizes = [(1280., 768.), (853., 512.)];
        for view in sizes.map(|size| (100, size)) {
            let asio = |s: &mut State| {
                drivers(s);
                s.picker.set_mode(DeviceBackend::WasapiShared);
                s.prefill_setup();
            };
            let mut rt = show("welcome", asio, view);
            rt.frame(0.6);
            click(&mut rt, DETAILS);
            rt.frame(0.6);
            let [tab, list] = ["mode-1", "input-list"].map(|key| found(&rt, key).unwrap());
            assert!(whole(&tab) && whole(&list), "{view:?}");
            assert!(tab.rect[1] < list.rect[1]);
            click(&mut rt, "mode-1");
            rt.frame(0.6);
            assert_eq!(rt.state.picker.backend, DeviceBackend::Asio);
            assert_eq!(found(&rt, "mode-1").unwrap().rect, tab.rect, "{view:?}");
            let list = found(&rt, "ASIO driver-list").unwrap();
            assert!(whole(&list), "{view:?}: {:?}", list.visible);
            assert_eq!(rows_of(&rt, "ASIO driver-list").len(), 2);
        }
    }
    /// What the details are open for can end with a choice in the lists.
    #[test]
    fn a_choice_leaves_the_details_as_they_are() {
        let changed = |s: &mut State| s.picker.error = Some(devices::FORMAT_CHANGED.into());
        for key in ["input-1", "output-1", "default-pair"] {
            let mut rt = show("welcome", changed, ROOM);
            let before = [found(&rt, DETAILS), found(&rt, "mode-0")].map(|e| e.unwrap().rect);
            click(&mut rt, key);
            rt.frame(0.6);
            assert!(rt.state.picker.error.is_none(), "{key}");
            let after = [found(&rt, DETAILS), found(&rt, "mode-0")].map(|e| e.unwrap().rect);
            assert_eq!(after, before, "{key}");
        }
    }

    /// What the height of a list is reckoned with is what its rows have, in every
    /// width, with and without the line on what other apps record.
    #[test]
    fn the_rows_are_as_high_as_the_page_expects() {
        let mut wrong = Vec::new();
        for (scene, tab) in [
            ("virtual-cable-setup", false),
            ("virtual-cable-output", true),
            ("studio", true),
        ] {
            for wide in (420..=1280).step_by(43) {
                let change = move |s: &mut State| s.settings.setup.completed = tab;
                let rt = show(scene, change, (100, (wide as f32, 700.)));
                let area = found(&rt, "dialog-scroll").unwrap().rect;
                let fit = Fit::new(&rt.state, area[2], area[3], !tab);
                for (input, list) in [(true, "input-list"), (false, "output-list")] {
                    let rows = rows_of(&rt, list);
                    let drawn = rows.iter().map(|row| row.rect[3]);
                    let expected = row_heights(&rt.state, input, fit);
                    for (at, (drawn, expected)) in drawn.zip(expected).enumerate() {
                        if (drawn - expected).abs() > 0.6 {
                            let row = format!("{scene} {wide}, {list} {at}");
                            wrong.push(format!("{row}: {drawn}, not {expected}"));
                        }
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// A page that is longer than its room ends inside a text or a control.
    /// Space, or a title with nothing below it, would look like its end.
    #[test]
    fn a_page_that_goes_on_shows_it() {
        let sizes = [
            (100, (1280., 768.)),
            (100, (1024., 640.)),
            (100, (860., 560.)),
        ];
        let wrong = std::sync::Mutex::new(vec![]);
        in_every_list(&sizes, |rt, _, _, at| {
            let area = found(rt, "dialog-scroll").unwrap();
            let end = area.rect[1] + area.rect[3];
            let path = format!("{}/", area.path);
            let all = rt.elements();
            let inside = all.iter().filter(|e| e.path.starts_with(&path));
            let low = inside.clone().filter(|e| e.focusable || e.text.is_some());
            let low = low.filter(|e| e.opacity > 0. && e.visible[3] > 0.);
            let last = low.clone().map(|e| e.visible[1] + e.visible[3]);
            let below = inside
                .filter(|e| e.focusable && !e.path.contains("-list/"))
                .any(|e| e.rect[1] >= end);
            let cut = low.clone().any(|e| {
                let [_, y, _, h] = e.rect;
                e.visible[2] > 0. && y < end - 3. && y + h > end + 3.
            });
            let last = last.fold(0., f32::max);
            if below && !cut {
                let ends = format!("{at}: it ends at {last}, the foot is at {end}");
                wrong.lock().unwrap().push(ends);
            }
        });
        let wrong = wrong.into_inner().unwrap();
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// As when the channels are not what they were, and when the start fails.
    #[test]
    fn an_error_after_a_finished_check_moves_nothing() {
        let changed: [fn(&mut State); 2] = [
            |s| {
                s.probe();
                s.picker.error = Some("Channel names or positions changed.".into());
            },
            |s| {
                s.probe();
                s.fail("The audio device could not start. Close other apps using it.");
            },
        ];
        let check = |view: (u32, (f32, f32))| {
            for tab in [false, true] {
                let set = move |s: &mut State| s.settings.setup.completed = tab;
                let mut rt = show("studio", set, view);
                for (ix, change) in changed.into_iter().enumerate() {
                    for down in [0., 120., 5000.] {
                        rt.update(|s, _| {
                            s.clear_notice();
                            probing(s);
                            s.picker.error = None;
                        });
                        rt.frame(0.05);
                        scroll_to(&mut rt, down);
                        let places = |rt: &Runtime<State>| {
                            let rows = [rects(rt, "input-"), rects(rt, "output-")];
                            (rows, format_places(rt))
                        };
                        let before = places(&rt);
                        rt.update(move |s, _| change(s));
                        rt.frame(0.05);
                        let at = format!("{view:?}, tab {tab}, error {ix}, {down} down");
                        assert!(whole(&found(&rt, "devices-error").unwrap()), "{at}");
                        assert_eq!(places(&rt), before, "{at}");
                    }
                }
            }
        };
        std::thread::scope(|threads| {
            for view in VIEWS.into_iter().chain([(150, (533., 400.))]) {
                threads.spawn(move || check(view));
            }
        });
    }

    /// The flags of the rows say that the setup has filled in the devices of Windows,
    /// and no sentence does. The page of a first run has none at all.
    #[test]
    fn the_first_run_shows_what_was_filled_in_and_says_nothing() {
        let mut rt = show("setup", |_| {}, ROOM);
        rt.update(|s, _| s.prefill_setup());
        rt.frame(0.05);
        let flags = |rt: &Runtime<State>, key: &str| -> Vec<String> {
            let path = format!("{}/", found(rt, key).unwrap().path);
            let all = rt
                .elements()
                .into_iter()
                .filter(|e| e.path.starts_with(&path));
            let texts = all.filter_map(|e| e.text);
            texts.filter(|text| text.starts_with('[')).collect()
        };
        for key in ["input-0", "output-0"] {
            assert_eq!(flags(&rt, key), ["[ default ]", "[ selected ]"], "{key}");
        }
        for scene in ["setup", "welcome", "studio", "virtual-cable-setup"] {
            let rt = show(scene, |_| {}, ROOM);
            let area = format!("{}/", found(&rt, "dialog-scroll").unwrap().path);
            let all = rt
                .elements()
                .into_iter()
                .filter(|e| e.path.starts_with(&area));
            // An empty list keeps its words, and so does the button for it.
            let said = all.filter_map(|e| e.text.filter(|_| e.opacity > 0.));
            let said: Vec<_> = said.filter(|text| text.ends_with('.')).collect();
            let expected: &[&str] = match scene {
                "setup" => &["Choose an input to see matching outputs."],
                _ => &[],
            };
            assert_eq!(said, expected, "{scene}");
        }
        // Whoever hears the dialog is still told what the audio system is for.
        let rt = show("welcome", |_| {}, ROOM);
        let dialog = crate::ui::heard::hear(&rt, "dialog-Devices");
        assert_eq!(dialog.name, SETUP);
        assert_eq!(dialog.description, about(DeviceBackend::WasapiShared));
    }

    #[test]
    fn every_state_of_the_devices_is_one_element_with_a_key() {
        let states: [(&str, &str, fn(&mut State)); 6] = [
            ("devices-scanning", "setup", |s| s.picker.scanning = true),
            ("devices-empty", "setup", |s| {
                s.picker.catalog.descriptors.clear()
            }),
            ("devices-empty", "setup", |s| {
                s.picker.set_mode(DeviceBackend::WasapiExclusive)
            }),
            ("devices-error", "devices", |s| {
                s.picker.caps = None;
                s.picker.error = Some("Device not found.".into());
            }),
            ("output-none", "setup", |_| {}),
            ("input-none", "studio", |s| {
                s.picker.input = None;
                s.input_search = rune::TextEdit::new("no such name");
            }),
        ];
        for (key, scene, change) in states {
            let rt = show(scene, change, ROOM);
            assert_eq!(rects(&rt, key).len(), 1, "{key} in {scene}");
        }
    }

    /// A driver can give any name. This one has no place to break it.
    #[test]
    fn a_name_without_spaces_stays_clear_of_what_is_beside_it() {
        const LONG: &str = "Loopback_Capture_Endpoint_0123456789_0123456789_0123456789_0123456789";
        let named = |s: &mut State| {
            s.picker.catalog.descriptors = vec![pair_of(LONG, LONG), pair_of("Mic", LONG)];
            s.choose_device(&pair_of(LONG, LONG).catalog_id);
        };
        for view in SMALL.into_iter().chain([VIEWS[0], VIEWS[1]]) {
            let rt = show("setup", named, view);
            let all = rt.elements();
            for key in ["input-0", "output-0"] {
                let row = found(&rt, key).unwrap();
                assert_eq!(row.accessible_name.as_deref(), Some(LONG));
                let path = format!("{}/", row.path);
                let texts: Vec<_> = all
                    .iter()
                    .filter(|e| e.path.starts_with(&path) && e.text.is_some())
                    .collect();
                assert_eq!(texts.len(), 2, "{view:?} {key}");
                for e in &texts {
                    let [w, h] = e.text_size.unwrap();
                    let fits = w <= e.rect[2] + 0.6 && h <= e.rect[3] + 0.6;
                    assert!(fits && !e.text_cut, "{view:?} {key}: {:?}", e.text);
                }
                let [a, b] = [texts[0].rect, texts[1].rect];
                let apart = a[0] + a[2] <= b[0] + 0.1 || a[1] + a[3] <= b[1] + 0.1;
                assert!(apart, "{view:?} {key}: {a:?} {b:?}");
            }
            let faults = faults(&rt);
            assert!(faults.is_empty(), "{view:?}\n{}", faults.join("\n"));
        }
    }
}
