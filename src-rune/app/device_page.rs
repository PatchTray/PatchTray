//! What the page of the devices shows beside what is chosen on it: whether the first
//! run has its details open, why the last row that was pressed cannot be chosen, and
//! the way to the steps for other apps and back.
use super::*;
use crate::audio_config::{DeviceBackend, LatencyProfile};
use crate::devices::{virtual_cable::Cable, FORMAT_CHANGED};
use std::borrow::Cow;

#[derive(Default)]
pub(crate) struct DevicePage {
    /// Whether somebody has opened the details or closed them, and what asked for them
    /// then.
    details: Option<(bool, Needs)>,
    refused: Option<Refused>,
    /// The page was one of the settings when the steps were opened.
    by_tab: bool,
    /// The page has come up again after them.
    back: bool,
    /// The devices were being looked for a moment ago, and the page has not said yet where
    /// the focus goes that waited for them.
    waits: bool,
    /// The extra output was opened from the steps for other apps, which are gone with the
    /// page that led to them.
    from_steps: bool,
}
/// The end of a virtual cable that was pressed and cannot be chosen: whether it is an
/// input, and its ID. Why is asked each time, because it can end by itself.
struct Refused {
    input: bool,
    endpoint: String,
    /// What had gone wrong before that press. Anything else is newer, and says more.
    then: Option<String>,
}
/// What the first run shows its details for, although nobody has opened them.
#[derive(Clone, Copy)]
struct Needs {
    /// The devices belong to an audio system that has to be named.
    system: bool,
    /// The format is not the one that was chosen.
    format: bool,
    /// Windows Audio has no devices, and another audio system has.
    elsewhere: bool,
}
impl Needs {
    /// Whether there is one that was not there `then`.
    fn more_than(self, then: Self) -> bool {
        self.system && !then.system
            || self.format && !then.format
            || self.elsewhere && !then.elsewhere
    }
}

impl State {
    fn details_need(&self) -> Needs {
        let picker = &self.picker;
        let system = picker.backend != DeviceBackend::WasapiShared;
        let mut others = picker.catalog.descriptors.iter();
        Needs {
            system,
            format: picker.error.as_deref() == Some(FORMAT_CHANGED),
            elsewhere: !system && picker.rows().next().is_none() && others.any(|row| row.duplex),
        }
    }
    /// Whether the first run shows the audio systems, the format and the switch to
    /// reconnect. They open by themselves for what needs them, and stay as somebody
    /// has left them until something else does.
    pub(crate) fn details_shown(&self) -> bool {
        let needs = self.details_need();
        let none = Needs {
            system: false,
            format: false,
            elsewhere: false,
        };
        match self.device_page.details {
            Some((open, then)) => open || needs.more_than(then),
            None => needs.more_than(none),
        }
    }
    pub(crate) fn show_details(&mut self, open: bool) {
        self.device_page.details = Some((open, self.details_need()));
    }
    /// A device is chosen, and what the details are open for can end with that. They
    /// stay, or the page would move under the pointer.
    pub(crate) fn keep_details(&mut self) {
        if self.details_shown() {
            self.show_details(true);
        }
    }
    /// Whether nobody has opened the details yet, and nothing has asked for them.
    pub(crate) fn details_untouched(&self) -> bool {
        self.device_page.details.is_none() && !self.details_shown()
    }

    /// Somebody has pressed an end of a virtual cable that cannot be chosen. It
    /// changes nothing that is chosen, and the dialog says why.
    pub(crate) fn refuse(&mut self, input: bool, endpoint: &str) {
        self.device_page.refused = Some(Refused {
            input,
            endpoint: endpoint.to_owned(),
            then: self.device_trouble().map(str::to_owned),
        });
        if let Some(reason) = self.refusal() {
            self.say(reason.into_owned(), LiveRegion::Polite);
        }
    }
    /// What went wrong on the page of the devices or of the extra output, if something
    /// did. The picker's own reason comes first, but in the steps for other apps nothing
    /// else goes wrong than what was pressed there.
    pub(crate) fn device_failure(&self) -> Option<&str> {
        let last = self.error.then_some(&*self.message);
        let picker = self.picker.error.as_deref();
        match self.dialog {
            Dialog::Headphones => last.or_else(|| self.copy_trouble()),
            Dialog::OtherApps => last.or(picker),
            _ => picker.or(last),
        }
    }
    /// The same, or that the device is lost. Somebody can have closed the message by
    /// then.
    pub(crate) fn device_trouble(&self) -> Option<&str> {
        const LOST: &str = "Audio disconnected. Check the devices and reconnect.";
        let lost = self.session.status == Status::Lost && self.dialog != Dialog::Headphones;
        self.device_failure().or(lost.then_some(LOST))
    }
    /// Why the row that was pressed last cannot be chosen, as long as that is so and
    /// nothing has gone wrong since.
    pub(crate) fn refusal(&self) -> Option<Cow<'static, str>> {
        let refused = self.device_page.refused.as_ref()?;
        let now = self.device_trouble();
        if now.is_some() && now != refused.then.as_deref() {
            return None;
        }
        let (input, endpoint) = (&refused.input, &refused.endpoint);
        let note = match self.dialog {
            Dialog::Devices => {
                let picker = &self.picker;
                let mut rows = if *input {
                    picker.inputs().into_iter()
                } else {
                    picker.outputs().into_iter()
                };
                let row = rows.find(|row| {
                    let id = if *input {
                        &row.input_endpoint_id
                    } else {
                        &row.output_endpoint_id
                    };
                    id.as_ref() == Some(endpoint)
                })?;
                picker.note(row, *input, self.copy_plays_to())
            }
            Dialog::Headphones => {
                let mut rows = self.headphone_choices().into_iter();
                let row = rows.find(|row| row.output_endpoint_id.as_ref() == Some(endpoint))?;
                self.copy_note(row)
            }
            _ => None,
        }?;
        note.blocked.then_some(note.words)
    }
    /// Something else was chosen or asked for since, or something has gone wrong.
    pub(crate) fn forget_refusal(&mut self) {
        self.device_page.refused = None;
    }

    /// The dialog on screen goes away, whichever it is.
    pub(super) fn leave_devices(&mut self) {
        self.device_page.refused = None;
        self.device_page.back = false;
        self.device_page.from_steps = false;
    }

    /// The virtual cable that the steps for other apps are about, if one is known.
    pub(crate) fn virtual_cable(&self) -> Option<Cable<'_>> {
        self.picker.virtual_cable(self.copy_plays_to())
    }
    /// Whether the devices are being chosen: on their page, or in the steps that it
    /// opens. What concerns the draft is said there, and nothing replaces it.
    pub(super) fn choosing(&self) -> bool {
        matches!(self.dialog, Dialog::Devices | Dialog::OtherApps)
    }
    /// From the page of the devices to the steps for other apps. The draft stays.
    pub(crate) fn open_other_apps(&mut self) {
        let by_tab = self.steady.by_tab;
        self.open(Dialog::OtherApps);
        self.device_page.by_tab = by_tab;
    }
    /// And back to the page as it was, with what was looked for in its lists and focus
    /// where it came from.
    pub(super) fn close_other_apps(&mut self) {
        let searches = [&mut self.input_search, &mut self.output_search].map(std::mem::take);
        self.dismiss();
        self.open(Dialog::Devices);
        [self.input_search, self.output_search] = searches;
        self.steady.by_tab = self.device_page.by_tab;
        self.device_page.back = true;
    }
    /// Whether the sound goes to the output that is chosen on the page already.
    pub(crate) fn plays_to_chosen(&self) -> bool {
        let running = self.session.device.as_ref().filter(|_| self.running());
        let chosen = self.picker.device();
        let same = running.zip(chosen).map(|(running, chosen)| {
            running.backend == chosen.backend
                && running.output_endpoint_id == chosen.output_endpoint_id
        });
        same == Some(true)
    }
    /// Whether the audio runs with what is on the page, so that nothing chosen there is
    /// lost with it.
    pub(crate) fn runs_as_chosen(&self) -> bool {
        let live = self.running() && self.session.status == Status::Live;
        let running = self.session.device.as_ref().filter(|_| live);
        let (Some(running), Some(saved)) = (running, &self.settings.audio_device) else {
            return false;
        };
        // The one that runs has the format that came of it, and not what was chosen.
        let ends = |device: &AudioDeviceConfig| {
            let ends = [&device.input_endpoint_id, &device.output_endpoint_id];
            (device.backend, ends.map(Clone::clone))
        };
        let picker = &self.picker;
        let Some(row) = picker.device() else {
            return false;
        };
        // The switch for more buffering only counts for two separate devices.
        let safer = picker.safer_buffer
            && crate::audio_config::is_independent(row.backend, row.container_id.as_deref());
        ends(running) == ends(saved)
            && controls::descriptor_matches_config(row, saved)
            && (picker.rate, picker.buffer) == (saved.sample_rate_hz, saved.buffer_size_samples)
            && picker.reconnect == saved.auto_reconnect
            && safer == (saved.latency_profile == Some(LatencyProfile::Safe))
    }
    /// From the steps to the extra output. The page of the devices is left with that.
    pub(crate) fn open_extra_output(&mut self) {
        if self.runs_as_chosen() {
            self.open(Dialog::Headphones);
            self.device_page.from_steps = true;
        }
    }
    /// Whether it is open because of that.
    pub(crate) fn came_from_steps(&self) -> bool {
        self.device_page.from_steps
    }
    /// The page shows that the devices are being looked for.
    pub(crate) fn waits_for_devices(&mut self) {
        self.device_page.waits = true;
    }
    /// Whether it did so until now.
    pub(crate) fn waited_for_devices(&self) -> bool {
        self.device_page.waits
    }
    /// And focus has gone on from there.
    pub(crate) fn has_devices(&mut self) {
        self.device_page.waits = false;
    }
    /// Whether the page comes up again after the steps, with focus on what led there.
    pub(crate) fn comes_back(&self) -> bool {
        self.device_page.back
    }
    /// Whether it has just done so. It asks once.
    pub(crate) fn came_back(&mut self) -> bool {
        std::mem::take(&mut self.device_page.back)
    }
}
