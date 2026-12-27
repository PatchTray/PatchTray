//! A virtual cable, as the lists show it. It is one device with two sides: what is
//! played into a playback end comes out of its recording end, where other programs
//! pick it up. The engine says which endpoints these are, by the hardware ID of
//! their driver. A name never does: one driver is sold under several of them, and
//! the user can change them all. VB-CABLE by VB-Audio is the one that is known.
//!
//! Nothing here compares two ends either. There can be two cables, and only the
//! engine knows which ends belong together. Where they would be a loop, it lists a
//! row for them that says so. That row is also where the name of the other end comes
//! from, and without one there is none that could be found.
use super::*;
use crate::audio_config::{is_virtual_cable_loop, UnavailableReason};
use std::borrow::Cow;

type Words = Cow<'static, str>;

/// What an end is for while the other one was not found: somebody can have disabled
/// it in Windows. Nothing is promised then, and no name is given.
const UNHEARD: &str =
    "The recording end of this virtual cable was not found. Other programs may not hear it.";
const SILENT: &str = "The playback end of this virtual cable was not found. It may stay silent.";
/// Why an end cannot be chosen, and what to do first. Each says what the end is
/// for as well, because it stands in the place of the sentence that does.
const BY_OUTPUT: &str =
    "Carries what your output sends to it, so it would howl. Choose another output first.";
const BY_COPY: &str =
    "Carries what your extra output sends to it, so it would howl. Stop the extra output first.";
const BY_INPUT: &str =
    "Your input carries what is sent here, so it would howl. Choose another input first.";
const COPY_BY_INPUT: &str =
    "Your main input carries what is sent here, so it would howl. Choose another main input first.";
/// Why the copy of the main output does not start, or has stopped.
pub const COPY_LOOP: &str =
    "Your main input would bring this back and howl. Choose another input or extra output.";

/// The part of a Windows name that tells the ends of one device apart: "CABLE
/// Output" of "CABLE Output (VB-Audio Virtual Cable)".
fn short(name: &str) -> &str {
    let end = name.split_once(" (").map_or(name, |(end, _)| end).trim();
    if end.is_empty() {
        name.trim()
    } else {
        end
    }
}
/// The other part, which is what Windows calls the device of both ends. A name
/// without one is all there is to call it by.
fn device_of(name: &str) -> &str {
    let rest = name.split_once(" (").map_or("", |(_, rest)| rest);
    let device = rest.split_once(')').map_or("", |(device, _)| device).trim();
    if device.is_empty() {
        name.trim()
    } else {
        device
    }
}
/// "CABLE Input", or "CABLE Input or CABLE In 16ch".
fn either(names: &[&str]) -> Option<String> {
    let (last, first) = names.split_last()?;
    Some(if first.is_empty() {
        (*last).to_owned()
    } else {
        format!("{} or {last}", first.join(", "))
    })
}
fn id(row: &Device, input: bool) -> &Option<String> {
    if input {
        &row.input_endpoint_id
    } else {
        &row.output_endpoint_id
    }
}
fn is_end(row: &Device, input: bool) -> bool {
    if input {
        row.input_virtual_cable
    } else {
        row.output_virtual_cable
    }
}
fn is_loop(row: &Device) -> bool {
    row.unavailable_reason == Some(UnavailableReason::VirtualCableLoop)
}
fn plays_into(row: &Device, id: &str) -> bool {
    let end = row.output_endpoint_id.as_deref();
    end.is_some_and(|end| end.eq_ignore_ascii_case(id))
}
/// What the ends on the other side of this one are called, if any was found.
fn others(rows: &[Device], end: &Device, input: bool, named: fn(&str) -> &str) -> Option<String> {
    let mut names = Vec::new();
    for row in rows.iter().filter(|row| is_loop(row)) {
        let name = named(endpoint(row, !input));
        if id(row, input) == id(end, input) && !names.contains(&name) {
            names.push(name);
        }
    }
    either(&names)
}
/// What this end is for.
fn use_of(others: Option<&str>, input: bool) -> Words {
    match (others, input) {
        (Some(names), false) => format!("Other programs hear this as {names}.").into(),
        (Some(names), true) => format!("Carries the sound that is sent to {names}.").into(),
        (None, false) => UNHEARD.into(),
        (None, true) => SILENT.into(),
    }
}

/// What an end is marked with in a list, and what a screen reader and the help of its
/// row say about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    /// The flag beside its name. Only what other programs can hear is called theirs.
    pub flag: &'static str,
    /// What it is for, or why it cannot be chosen now.
    pub words: Words,
    /// It is there, and cannot be chosen now.
    pub blocked: bool,
    /// What the other programs have to record, on an end that they can hear.
    pub heard_as: Option<String>,
}
impl Note {
    fn new(rows: &[Device], row: &Device, input: bool, blocked: Option<&'static str>) -> Self {
        let others = others(rows, row, input, short);
        Self {
            words: blocked.map_or_else(|| use_of(others.as_deref(), input), Words::from),
            blocked: blocked.is_some(),
            flag: if !input && others.is_some() {
                "other apps"
            } else {
                "cable"
            },
            heard_as: others.filter(|_| !input),
        }
    }
    /// For a playback end among the extra outputs.
    pub fn extra(rows: &[Device], row: &Device, howls: bool) -> Option<Self> {
        let blocked = howls.then_some(COPY_BY_INPUT);
        (row.output_virtual_cable).then(|| Self::new(rows, row, false, blocked))
    }
}

/// What a route has to do with a virtual cable, for the places that name both of its
/// devices. Only the catalog can say it, so nothing is said of a device that is gone.
pub fn purpose(rows: &[Device], device: &AudioDeviceConfig) -> Option<Words> {
    let of = |input: bool, wanted: &Option<String>| {
        let mut ends = rows.iter().filter(|row| is_end(row, input));
        let end = ends.find(|row| wanted.is_some() && id(row, input) == wanted)?;
        Some(use_of(others(rows, end, input, short).as_deref(), input))
    };
    of(false, &device.output_endpoint_id).or_else(|| of(true, &device.input_endpoint_id))
}

/// The route that lets other programs hear PatchTray.
#[derive(Debug, PartialEq, Eq)]
pub struct Offer<'a> {
    pub route: &'a Device,
    /// What the other programs have to pick.
    pub recording: String,
    pub playback: &'a str,
    /// The draft goes to this cable already.
    pub taken: bool,
}

/// The cable that the steps to send to other apps are about. Its ends have the names
/// that Windows gives them, as every other list shows them too.
#[derive(Debug, PartialEq, Eq)]
pub struct Cable<'a> {
    /// What Windows calls the device of both ends.
    pub name: &'a str,
    /// Where PatchTray plays into it, and where other programs record from it, as far
    /// as they were found.
    pub playback: Option<&'a str>,
    pub recording: Option<String>,
    pub sends: Sends<'a>,
}
/// What PatchTray has to do with the cable.
#[derive(Debug, PartialEq, Eq)]
pub enum Sends<'a> {
    /// The draft of the main route plays into it.
    Chosen,
    /// The extra output does so now.
    Copy,
    /// The draft can. The route needs another input than the chosen one if the cable
    /// itself is that, or if none is chosen, and this is its name then.
    Can(Option<&'a str>),
    /// No input is left that the cable does not feed.
    NoInput,
    /// One of its ends is missing.
    Cannot,
}

impl Picker {
    /// The rows of the audio system, with those that are only there to say why
    /// they cannot be chosen.
    pub(super) fn listed(&self) -> impl Iterator<Item = &Device> {
        self.catalog
            .descriptors
            .iter()
            .filter(|row| row.backend == self.backend && (row.duplex || is_loop(row)))
    }

    /// What marks a device in the list of the inputs or of the outputs as an end of a
    /// cable. `copy` is where the extra output plays, while it does.
    pub fn note(&self, row: &Device, input: bool, copy: Option<&str>) -> Option<Note> {
        if !is_end(row, input) {
            return None;
        }
        let rows = &self.catalog.descriptors;
        let blocked = if input {
            let hears =
                |output| is_virtual_cable_loop(rows, row.input_endpoint_id.as_deref(), output);
            if hears(self.plays_to()) {
                Some(BY_OUTPUT)
            } else {
                hears(copy).then_some(BY_COPY)
            }
        } else {
            is_loop(row).then_some(BY_INPUT)
        };
        Some(Note::new(rows, row, input, blocked))
    }
    /// The output of the draft.
    fn plays_to(&self) -> Option<&str> {
        self.device()?.output_endpoint_id.as_deref()
    }

    /// The route that sends to a virtual cable: with the input that is chosen, or
    /// else the one of Windows, or else the first one. Never with an end of a cable
    /// as the input. Nothing, if there is no cable, or none whose recording end was
    /// found: no other program could be told what to pick.
    ///
    /// There can be two cables, and one can have two playback ends. An end that is in
    /// use comes first: see `in_use`.
    pub fn virtual_cable_offer(&self, copy: Option<&str>) -> Option<Offer<'_>> {
        if self.backend != Backend::WasapiShared {
            return None;
        }
        let all = &self.catalog.descriptors;
        let ends = || {
            let ends = self
                .rows()
                .filter(|row| row.output_virtual_cable && !row.input_virtual_cable);
            ends.filter_map(|row| Some((row, others(all, row, false, str::trim)?)))
        };
        let used = self.in_use(copy, |id| ends().any(|(row, _)| plays_into(row, id)));
        let rows = || ends().filter(|(row, _)| used.is_none_or(|id| plays_into(row, id)));
        let with = |input: Option<&String>| {
            let input = input?;
            rows().find(|(row, _)| row.input_endpoint_id.as_ref() == Some(input))
        };
        let (route, recording) = with(self.input.as_ref())
            .or_else(|| with(self.defaults.as_ref().map(|pair| &pair.input)))
            .or_else(|| rows().next())?;
        Some(Offer {
            route,
            recording,
            playback: endpoint(route, false),
            taken: self.carries(route, self.plays_to()),
        })
    }
    /// The playback end that PatchTray sends to, among those that `is` allows: the
    /// output of the draft, or else where the extra output plays.
    fn in_use<'a>(&'a self, copy: Option<&'a str>, is: impl Fn(&str) -> bool) -> Option<&'a str> {
        let ends = [self.plays_to(), copy].into_iter().flatten();
        ends.into_iter().find(|id| is(id))
    }
    /// Whether what is played `to` this output comes out where the playback end of
    /// `route` does. The cable can have another playback end, which is as good.
    fn carries(&self, route: &Device, to: Option<&str>) -> bool {
        let all = &self.catalog.descriptors;
        let mut same = all
            .iter()
            .filter(|row| is_loop(row) && row.output_endpoint_id == route.output_endpoint_id);
        same.any(|row| is_virtual_cable_loop(all, row.input_endpoint_id.as_deref(), to))
    }

    /// The cable among the devices of Windows Audio: the one that can be sent to, or
    /// else one that is there and cannot be used yet. Nothing, if none is known: a
    /// cable that is not counts for nothing, as only its name could tell. `copy` is
    /// where the extra output plays, while it does.
    pub fn virtual_cable(&self, copy: Option<&str>) -> Option<Cable<'_>> {
        if let Some(offer) = self.virtual_cable_offer(copy) {
            let route = offer.route;
            let input = Some(route).filter(|row| row.input_endpoint_id != self.input);
            return Some(Cable {
                name: device_of(offer.playback),
                playback: Some(offer.playback),
                recording: Some(offer.recording),
                sends: if offer.taken {
                    Sends::Chosen
                } else if self.carries(route, copy) {
                    Sends::Copy
                } else {
                    Sends::Can(input.map(|row| endpoint(row, true)))
                },
            });
        }
        let all = &self.catalog.descriptors;
        let rows = |is: fn(&Device) -> bool| {
            all.iter()
                .filter(move |row| row.backend == Backend::WasapiShared && is(row))
        };
        let best = |is: fn(&Device) -> bool| {
            let used = self.in_use(copy, |id| rows(is).any(|row| plays_into(row, id)));
            rows(is).find(|row| used.is_none_or(|id| plays_into(row, id)))
        };
        // The two ends of one cable, or else either of them.
        let row = best(is_loop)
            .or_else(|| best(|row| row.output_virtual_cable))
            .or_else(|| rows(|row| row.input_virtual_cable).next())?;
        let name = |input: bool| is_end(row, input).then(|| endpoint(row, input).trim());
        // Without the row of a loop these would be the ends of two cables.
        let playback = name(false);
        let recording = name(true).filter(|_| is_loop(row) || playback.is_none());
        let sends =
            |to: Option<&str>| playback.is_some() && to.is_some_and(|id| plays_into(row, id));
        Some(Cable {
            name: device_of(playback.or(recording)?),
            playback,
            recording: recording.map(str::to_owned),
            sends: if sends(self.plays_to()) {
                Sends::Chosen
            } else if sends(copy) {
                Sends::Copy
            } else if is_loop(row) {
                Sends::NoInput
            } else {
                Sends::Cannot
            },
        })
    }
}

#[cfg(any(test, feature = "inspection"))]
pub mod fixture {
    use super::*;
    use crate::devices::fixture::pair;

    /// What Windows calls the two ends of VB-CABLE, until somebody renames them.
    pub const RECORDS: &str = "CABLE Output (VB-Audio Virtual Cable)";
    pub const PLAYS: &str = "CABLE Input (VB-Audio Virtual Cable)";

    /// Every input with every output. An `ends` is the names of a recording and a
    /// playback end of one cable, which are its endpoint IDs here as well. An empty
    /// name stands for an end that was not found.
    pub fn catalog(
        inputs: &[&str],
        outputs: &[&str],
        ends: &[[&str; 2]],
    ) -> crate::state::DeviceCatalogCache {
        let mut descriptors = Vec::new();
        for input in inputs {
            for output in outputs {
                let mut row = pair(input, output);
                row.input_virtual_cable = ends.iter().any(|end| end[0] == *input);
                row.output_virtual_cable = ends.iter().any(|end| end[1] == *output);
                if ends.contains(&[*input, *output]) {
                    row.duplex = false;
                    row.unavailable_reason = Some(UnavailableReason::VirtualCableLoop);
                }
                descriptors.push(row);
            }
        }
        crate::state::DeviceCatalogCache {
            revision: 1,
            descriptors,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{fixture::*, *};
    use crate::devices::fixture::{caps, pair};

    const HEARD: &str = "Other programs hear this as CABLE Output.";
    const CARRIES: &str = "Carries the sound that is sent to CABLE Input.";

    fn picker(catalog: DeviceCatalogCache) -> Picker {
        let mut p = Picker::default();
        p.set_catalog(catalog, None);
        p
    }
    fn usual() -> Picker {
        picker(fixture::catalog(
            &["USB", RECORDS],
            &["Headphones", PLAYS],
            &[[RECORDS, PLAYS]],
        ))
    }
    /// What marks a device in one of the two lists.
    fn note(p: &Picker, name: &str, copy: Option<&str>) -> Option<Note> {
        let input = p.inputs().into_iter().map(|row| (row, true));
        let output = p.outputs().into_iter().map(|row| (row, false));
        let (row, input) = input
            .chain(output)
            .find(|(row, input)| endpoint(row, *input) == name)
            .unwrap_or_else(|| panic!("{name} is not listed"));
        p.note(row, input, copy)
    }
    /// What it says, and whether it is blocked.
    fn line(p: &Picker, name: &str, copy: Option<&str>) -> Option<(String, bool)> {
        note(p, name, copy).map(|note| (note.words.into_owned(), note.blocked))
    }
    fn says(words: &str) -> Option<(String, bool)> {
        Some((words.into(), false))
    }
    fn blocks(words: &str) -> Option<(String, bool)> {
        Some((words.into(), true))
    }
    fn choose(p: &mut Picker, input: &str, output: &str) {
        p.choose(&pair(input, output).catalog_id);
    }

    #[test]
    fn both_ends_are_listed_and_never_as_one_device() {
        let mut p = usual();
        let names = |rows: Vec<&Device>, input| -> Vec<String> {
            let names = rows.into_iter().map(|row| endpoint(row, input).to_owned());
            names.collect()
        };
        assert_eq!(names(p.inputs(), true), ["USB", RECORDS]);
        for input in ["USB", RECORDS] {
            p.select_input(input.into());
            assert_eq!(names(p.outputs(), false), ["Headphones", PLAYS]);
        }
        assert!(p
            .rows()
            .all(|row| !(row.input_virtual_cable && row.output_virtual_cable)));
        assert_eq!(line(&p, "USB", None), None);
        assert_eq!(line(&p, "Headphones", None), None);
    }

    #[test]
    fn neither_end_can_be_chosen_after_the_other() {
        // The output first. The input that would hear it stays in the list.
        let mut p = usual();
        assert_eq!(line(&p, RECORDS, None), says(CARRIES));
        choose(&mut p, "USB", PLAYS);
        assert_eq!(line(&p, PLAYS, None), says(HEARD));
        assert_eq!(line(&p, RECORDS, None), blocks(BY_OUTPUT));
        choose(&mut p, "USB", "Headphones");
        assert_eq!(line(&p, RECORDS, None), says(CARRIES));

        // The input first. Choosing the loop leaves all as it was.
        choose(&mut p, RECORDS, "Headphones");
        let before = p.selected.clone();
        assert!(before.is_some());
        assert_eq!(line(&p, PLAYS, None), blocks(BY_INPUT));
        choose(&mut p, RECORDS, PLAYS);
        assert_eq!(p.selected, before);
        p.select_input("USB".into());
        assert_eq!(line(&p, PLAYS, None), says(HEARD));
        // An output that the new input would hear is not taken along.
        choose(&mut p, "USB", PLAYS);
        p.select_input(RECORDS.into());
        assert!(p.device().is_none());
    }

    #[test]
    fn an_extra_output_blocks_the_input_that_would_hear_it() {
        let mut p = usual();
        choose(&mut p, "USB", "Headphones");
        assert_eq!(line(&p, RECORDS, Some(PLAYS)), blocks(BY_COPY));
        assert_eq!(line(&p, RECORDS, Some("Headphones")), says(CARRIES));
        assert_eq!(line(&p, "USB", Some(PLAYS)), None);
        let rows = p.catalog.descriptors.clone();
        let end = rows.iter().find(|row| row.output_virtual_cable).unwrap();
        let extra = |howls| {
            let note = Note::extra(&rows, end, howls);
            note.map(|note| (note.words.into_owned(), note.blocked))
        };
        assert_eq!(extra(false), says(HEARD));
        assert_eq!(extra(true), blocks(COPY_BY_INPUT));
        assert_eq!(Note::extra(&rows, &rows[0], true), None);
    }

    /// The ends of two of them are four devices, and only two of the four routes
    /// between them are loops.
    #[test]
    fn two_cables_only_block_and_name_their_own_ends() {
        let mut p = picker(fixture::catalog(
            &["out a (One)", "out b (Two)"],
            &["in a (One)", "in b (Two)"],
            &[["out a (One)", "in a (One)"], ["out b (Two)", "in b (Two)"]],
        ));
        choose(&mut p, "out a (One)", "in b (Two)");
        assert!(p.device().is_some());
        assert_eq!(line(&p, "in a (One)", None), blocks(BY_INPUT));
        let heard = says("Other programs hear this as out b.");
        assert_eq!(line(&p, "in b (Two)", None), heard);
        let carries = says("Carries the sound that is sent to in a.");
        assert_eq!(line(&p, "out a (One)", None), carries);
        assert_eq!(line(&p, "out b (Two)", None), blocks(BY_OUTPUT));
        // An offer never makes a route from one of them into the other.
        assert_eq!(p.virtual_cable_offer(None), None);
    }

    /// The names say nothing. Other devices can have them, and these can lose them.
    /// The lines have the names that Windows gives now.
    #[test]
    fn a_name_neither_makes_nor_hides_an_end() {
        let named = picker(fixture::catalog(
            &["USB", RECORDS],
            &["Headphones", PLAYS],
            &[],
        ));
        assert_eq!(line(&named, RECORDS, None), None);
        assert_eq!(named.virtual_cable_offer(None), None);
        let mut renamed = picker(fixture::catalog(
            &["USB", "マイク"],
            &["Headphones", "Ligne (Une marque)"],
            &[["マイク", "Ligne (Une marque)"]],
        ));
        assert_eq!(
            line(&renamed, "マイク", None),
            says("Carries the sound that is sent to Ligne.")
        );
        choose(&mut renamed, "USB", "Ligne (Une marque)");
        assert_eq!(
            line(&renamed, "Ligne (Une marque)", None),
            says("Other programs hear this as マイク.")
        );
        assert_eq!(line(&renamed, "マイク", None), blocks(BY_OUTPUT));
        let cable = renamed.virtual_cable(None).unwrap();
        assert_eq!(cable.name, "Une marque");
        assert_eq!(cable.playback, Some("Ligne (Une marque)"));
        assert_eq!(cable.recording.as_deref(), Some("マイク"));
        assert_eq!(cable.sends, Sends::Chosen);
    }

    #[test]
    fn a_name_is_shortened_only_where_something_is_left_of_it() {
        for (name, expected) in [
            (RECORDS, "CABLE Output"),
            ("CABLE In 16ch (VB-Audio Virtual Cable)", "CABLE In 16ch"),
            ("CABLE Input (VB-Audio Virtual Cable) (2)", "CABLE Input"),
            ("My cable", "My cable"),
            ("Cable(1)", "Cable(1)"),
            (" (VB-Audio Virtual Cable)", "(VB-Audio Virtual Cable)"),
            ("  Cable  ", "Cable"),
        ] {
            assert_eq!(short(name), expected, "{name:?}");
        }
        for (name, expected) in [
            (RECORDS, "VB-Audio Virtual Cable"),
            (
                "CABLE Input (VB-Audio Virtual Cable) (2)",
                "VB-Audio Virtual Cable",
            ),
            (" My cable ", "My cable"),
            ("Cable(1)", "Cable(1)"),
            ("Cable ()", "Cable ()"),
            ("Cable (open", "Cable (open"),
        ] {
            assert_eq!(device_of(name), expected, "{name:?}");
        }
    }

    /// The flag promises something only where there is an end that other programs can
    /// record, and it stays while the row cannot be chosen.
    #[test]
    fn only_an_end_that_others_can_hear_is_marked_as_theirs() {
        let mut p = usual();
        let marked = |p: &Picker, name| note(p, name, None).map(|n| (n.flag, n.heard_as));
        let theirs = Some(("other apps", Some("CABLE Output".to_owned())));
        p.select_input("USB".into());
        assert_eq!(marked(&p, PLAYS), theirs);
        assert_eq!(marked(&p, RECORDS), Some(("cable", None)));
        assert_eq!(marked(&p, "USB"), None);
        choose(&mut p, RECORDS, "Headphones");
        assert_eq!(marked(&p, PLAYS), theirs);
        choose(&mut p, "USB", PLAYS);
        assert_eq!(marked(&p, RECORDS), Some(("cable", None)));
        let alone = fixture::catalog(&["USB"], &["Headphones", PLAYS], &[["", PLAYS]]);
        let mut p = picker(alone);
        p.select_input("USB".into());
        assert_eq!(marked(&p, PLAYS), Some(("cable", None)));
    }

    /// Newer versions of VB-CABLE have a second playback end. What is sent to either
    /// one comes out of the same recording end.
    #[test]
    fn a_cable_with_two_playback_ends_names_both_and_blocks_both() {
        const WIDE: &str = "CABLE In 16ch (VB-Audio Virtual Cable)";
        let mut p = picker(fixture::catalog(
            &["USB", RECORDS],
            &["Headphones", PLAYS, WIDE],
            &[[RECORDS, PLAYS], [RECORDS, WIDE]],
        ));
        let both = "Carries the sound that is sent to CABLE Input or CABLE In 16ch.";
        assert_eq!(line(&p, RECORDS, None), says(both));
        p.select_input(RECORDS.into());
        assert_eq!(line(&p, PLAYS, None), blocks(BY_INPUT));
        assert_eq!(line(&p, WIDE, None), blocks(BY_INPUT));
        for output in [PLAYS, WIDE] {
            choose(&mut p, "USB", output);
            assert_eq!(line(&p, output, None), says(HEARD));
            assert_eq!(line(&p, RECORDS, None), blocks(BY_OUTPUT));
            // The steps are about the end that is chosen, whatever the copy does.
            for copy in [None, Some(PLAYS), Some(WIDE)] {
                let cable = p.virtual_cable(copy).unwrap();
                assert_eq!((cable.sends, cable.playback), (Sends::Chosen, Some(output)));
                assert_eq!(cable.recording.as_deref(), Some(RECORDS));
                assert!(p.virtual_cable_offer(copy).unwrap().taken);
            }
        }
        choose(&mut p, "USB", "Headphones");
        let cable = |copy| {
            let cable = p.virtual_cable(copy).unwrap();
            // What it would choose is what it names.
            let offer = p.virtual_cable_offer(copy).unwrap();
            assert_eq!(cable.playback, Some(offer.playback));
            (cable.sends, offer.playback)
        };
        assert_eq!(cable(None), (Sends::Can(None), PLAYS));
        assert_eq!(cable(Some("Headphones")), (Sends::Can(None), PLAYS));
        for output in [PLAYS, WIDE] {
            assert_eq!(cable(Some(output)), (Sends::Copy, output));
        }
    }

    /// With two cables, the one that something is sent to is the one to tell about, also
    /// where no input is left that it does not feed.
    #[test]
    fn of_two_cables_the_one_in_use_comes_first() {
        const B: [&str; 2] = ["CABLE-B Output (Cable B)", "CABLE-B Input (Cable B)"];
        let all = |inputs: &[&str]| {
            let inputs = [inputs, &[RECORDS, B[0]]].concat();
            let ends = [[RECORDS, PLAYS], B];
            picker(fixture::catalog(
                &inputs,
                &["Headphones", PLAYS, B[1]],
                &ends,
            ))
        };
        fn told<'a>(p: &'a Picker, copy: Option<&'a str>) -> (Sends<'a>, &'a str, String) {
            let cable = p.virtual_cable(copy).unwrap();
            (
                cable.sends,
                cable.playback.unwrap(),
                cable.recording.unwrap(),
            )
        }
        let mut p = all(&["USB"]);
        choose(&mut p, "USB", "Headphones");
        let first = |sends| (sends, PLAYS, RECORDS.to_owned());
        let second = |sends| (sends, B[1], B[0].to_owned());
        assert_eq!(told(&p, None), first(Sends::Can(None)));
        assert_eq!(told(&p, Some(B[1])), second(Sends::Copy));
        choose(&mut p, "USB", PLAYS);
        assert_eq!(told(&p, Some(B[1])), first(Sends::Chosen));
        choose(&mut p, "USB", B[1]);
        assert_eq!(told(&p, None), second(Sends::Chosen));
        assert_eq!(told(&p, Some(PLAYS)), second(Sends::Chosen));
        // One cable can still go into the other one.
        let mut p = all(&[]);
        choose(&mut p, RECORDS, B[1]);
        let cable = p.virtual_cable(None).unwrap();
        assert_eq!((cable.sends, cable.playback), (Sends::Chosen, Some(B[1])));
    }

    /// Somebody has disabled the other end in Windows. It has no name then, and
    /// nobody can say that other programs hear this.
    #[test]
    fn an_end_without_the_other_one_promises_nothing() {
        let mut p = picker(fixture::catalog(
            &["USB"],
            &["Headphones", PLAYS],
            &[["", PLAYS]],
        ));
        assert_eq!(p.virtual_cable_offer(None), None);
        let cable = |sends| Cable {
            name: "VB-Audio Virtual Cable",
            playback: Some(PLAYS),
            recording: None,
            sends,
        };
        assert_eq!(p.virtual_cable(None), Some(cable(Sends::Cannot)));
        choose(&mut p, "USB", PLAYS);
        assert_eq!(p.virtual_cable(None), Some(cable(Sends::Chosen)));
        assert_eq!(line(&p, PLAYS, None), says(UNHEARD));
        let row = pair("USB", PLAYS);
        assert!(p.accept(caps(&row)));
        let config = p.config().unwrap();
        let said = purpose(&p.catalog.descriptors, &config);
        assert_eq!(said.as_deref(), Some(UNHEARD));
        let extra = Note::extra(&p.catalog.descriptors, p.device().unwrap(), false).unwrap();
        assert_eq!(extra.words, UNHEARD);

        let p = picker(fixture::catalog(
            &["USB", RECORDS],
            &["Headphones"],
            &[[RECORDS, ""]],
        ));
        assert_eq!(line(&p, RECORDS, None), says(SILENT));
        assert!(p.virtual_cable_offer(None).is_none());
        let cable = p.virtual_cable(None).unwrap();
        assert_eq!((cable.playback, cable.sends), (None, Sends::Cannot));
        assert_eq!(cable.recording.as_deref(), Some(RECORDS));
        for words in [UNHEARD, SILENT] {
            assert!(!words.contains("CABLE") && !words.contains("hear this as"));
        }
    }

    /// Two halves of two cables are no cable, although one row has both of them.
    #[test]
    fn the_ends_of_two_cables_are_never_shown_as_one() {
        let p = picker(fixture::catalog(
            &["out a (One)"],
            &["in b (Two)"],
            &[["out a (One)", ""], ["", "in b (Two)"]],
        ));
        let cable = p.virtual_cable(None).unwrap();
        assert_eq!((cable.name, cable.recording), ("Two", None));
        assert_eq!(cable.playback, Some("in b (Two)"));
    }

    /// One cable has lost its recording end, and the other one is whole.
    #[test]
    fn the_steps_are_about_a_cable_that_other_programs_can_hear() {
        let mut p = picker(fixture::catalog(
            &["USB", "Whole out"],
            &["Lone in", "Whole in"],
            &[["", "Lone in"], ["Whole out", "Whole in"]],
        ));
        choose(&mut p, "USB", "Lone in");
        let cable = p.virtual_cable(None).unwrap();
        assert_eq!(cable.recording.as_deref(), Some("Whole out"));
        assert_eq!(cable.playback, Some("Whole in"));
        assert_eq!(cable.sends, Sends::Can(None));
    }

    #[test]
    fn old_settings_with_the_loop_say_why_instead_of_that_a_device_is_missing() {
        let mut p = usual();
        // As it was saved while both ends were taken for one device.
        let old = pair(RECORDS, PLAYS);
        let mut saved = picker(DeviceCatalogCache {
            revision: 1,
            descriptors: vec![old.clone()],
        });
        saved.choose(&old.catalog_id);
        assert!(saved.accept(caps(&old)));
        let config = saved.config().unwrap();
        p.restore(&config);
        assert!(p.device().is_none() && p.config().is_none());
        let words = crate::controls::messages::VIRTUAL_CABLE_LOOP;
        assert_eq!(p.error.as_deref(), Some(words));
        // The input stays, so that one more press makes a route of it.
        assert_eq!(line(&p, PLAYS, None), blocks(BY_INPUT));
        // Without the device it is missing like any other.
        let mut gone = picker(fixture::catalog(&["USB"], &["Headphones"], &[]));
        gone.restore(&config);
        assert!(gone.error.unwrap().contains("is unavailable"));
    }

    /// Windows can make an end the default device when a cable is installed.
    #[test]
    fn an_end_that_windows_made_a_default_is_never_suggested() {
        let mut p = usual();
        let defaults = |input: &str, output: &str| {
            Some(WindowsPair {
                input: input.into(),
                output: output.into(),
            })
        };
        for (input, output) in [("USB", PLAYS), (RECORDS, "Headphones"), (RECORDS, PLAYS)] {
            p.defaults = defaults(input, output);
            assert_eq!(p.windows_default(), None, "{input} {output}");
        }
        p.defaults = defaults("USB", "Headphones");
        assert!(p.windows_default().is_some());
    }

    #[test]
    fn the_offered_route_keeps_the_input_unless_it_is_the_cable_itself() {
        let mut p = picker(fixture::catalog(
            &["Line", "USB", RECORDS],
            &["Headphones", PLAYS],
            &[[RECORDS, PLAYS]],
        ));
        let offered = |p: &Picker| {
            let offer = p.virtual_cable_offer(None).expect("an offer");
            assert_eq!(offer.route.output_endpoint_id.as_deref(), Some(PLAYS));
            assert_eq!((&*offer.recording, offer.playback), (RECORDS, PLAYS));
            let input = offer.route.input_endpoint_id.clone().unwrap();
            // The steps name it where it is another one than the chosen one.
            let other = Some(&*input).filter(|input| p.input.as_deref() != Some(input));
            assert_eq!(p.virtual_cable(None).unwrap().sends, Sends::Can(other));
            input
        };
        assert_eq!(offered(&p), "Line");
        p.defaults = Some(WindowsPair {
            input: "USB".into(),
            output: "Headphones".into(),
        });
        assert_eq!(offered(&p), "USB");
        p.select_input("Line".into());
        assert_eq!(offered(&p), "Line");
        p.select_input(RECORDS.into());
        assert_eq!(offered(&p), "USB");
        p.defaults.as_mut().unwrap().input = RECORDS.into();
        assert_eq!(offered(&p), "Line");
        p.set_mode(Backend::WasapiExclusive);
        assert_eq!(p.virtual_cable_offer(None), None);
        // There is nothing to send, or nowhere to send it.
        let alone = picker(fixture::catalog(&[RECORDS], &[PLAYS], &[[RECORDS, PLAYS]]));
        assert_eq!(alone.virtual_cable_offer(None), None);
        let cable = alone.virtual_cable(None).unwrap();
        assert_eq!(cable.sends, Sends::NoInput);
        assert_eq!(
            (cable.playback, cable.recording.as_deref()),
            (Some(PLAYS), Some(RECORDS))
        );
        let absent = picker(fixture::catalog(&["USB"], &["Headphones"], &[]));
        assert_eq!(absent.virtual_cable_offer(None), None);
        assert_eq!(absent.virtual_cable(None), None);
        // The names of one are not enough.
        let named = picker(fixture::catalog(
            &["USB", RECORDS],
            &["Headphones", PLAYS],
            &[],
        ));
        assert_eq!(named.virtual_cable(None), None);
        assert_eq!(Picker::default().virtual_cable(None), None);
    }

    #[test]
    fn a_route_says_what_it_has_to_do_with_the_cable() {
        let mut p = usual();
        let mut said = |input: &str, output: &str| {
            let row = pair(input, output);
            p.choose(&row.catalog_id);
            assert!(p.accept(caps(&row)));
            purpose(&p.catalog.descriptors, &p.config().unwrap())
        };
        assert_eq!(said("USB", PLAYS).as_deref(), Some(HEARD));
        assert_eq!(said(RECORDS, "Headphones").as_deref(), Some(CARRIES));
        assert_eq!(said("USB", "Headphones"), None);
    }
}
