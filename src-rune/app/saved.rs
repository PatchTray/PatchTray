//! Starting an existing route may require a driver probe. A probe reply is
//! information, never permission to start some other document or device.
use super::*;
use crate::audio_config::{DeviceBackend, VmObservability};

pub(super) struct SavedStart {
    device: AudioDeviceConfig,
    revision: u64,
    preset: Option<String>,
    automatic: bool,
    /// The patch has changes that are not saved, and was live with them when Windows ended
    /// the last session. Otherwise only a saved one starts by itself.
    unsaved: bool,
    deadline: Instant,
    checked: Option<u64>,
    retry: Option<(Instant, u64)>,
    retries: u8,
    wait_for_a1: Option<Instant>,
}

impl State {
    pub fn waiting_to_start(&self) -> bool {
        self.session.queued.is_some()
    }
    pub(super) fn queue_start(&mut self, automatic: bool) {
        let Some(device) = self.settings.audio_device.clone() else {
            self.open_unasked(Dialog::Devices);
            return;
        };
        self.session.queued = Some(SavedStart {
            device,
            revision: self.editor.revision,
            preset: self.files.current.clone(),
            automatic,
            unsaved: self.editor.dirty,
            deadline: Instant::now() + Duration::from_secs(if automatic { 45 } else { 25 }),
            checked: None,
            retry: None,
            retries: 0,
            wait_for_a1: None,
        });
        if !automatic {
            self.clear_notice();
            self.advance_start(Instant::now());
        }
    }
    pub(super) fn poll_start(&mut self, now: Instant, tx: &mut Tx) -> bool {
        if self.session.queued.is_none() {
            return false;
        }
        let changed = self.advance_start(now);
        if let Some(q) = &self.session.queued {
            let wake = q
                .retry
                .map(|r| r.0)
                .or(q.wait_for_a1)
                .filter(|t| *t > now)
                .unwrap_or(q.deadline);
            tx.wake_after_key(
                wake::START,
                wake.min(q.deadline).saturating_duration_since(now),
            );
        }
        changed
    }

    fn start_problem(&mut self, reason: impl Into<String>) {
        self.session.queued = None;
        let reason = reason.into();
        if self.dialog == Dialog::None {
            self.open_unasked(Dialog::Devices);
            self.picker.error = Some(reason);
        } else {
            self.fail(reason);
        }
        self.reveal_failure();
    }

    /// Windows can sign in before a USB interface or its ASIO service is
    /// available. Only an opted-in launch retries and never past its deadline.
    /// An unsupported backend or changed channel layout must be reviewed.
    pub(super) fn retry_start(&mut self, now: Instant) -> bool {
        let Some(q) = self
            .session
            .queued
            .as_mut()
            .filter(|q| q.automatic && now < q.deadline)
        else {
            return false;
        };
        let delay = Duration::from_secs(2 << q.retries.min(2));
        q.retry = Some((now + delay, self.picker.catalog.revision));
        q.retries = q.retries.saturating_add(1);
        q.checked = None;
        self.session.caps = None;
        true
    }

    pub(super) fn advance_start(&mut self, now: Instant) -> bool {
        let Some(mut q) = self.session.queued.take() else {
            return false;
        };
        if self.dialog != Dialog::None
            || self.running()
            || self.session.status != Status::Stopped
            || self.editor.revision != q.revision
            || self.files.current != q.preset
            || self.settings.audio_device.as_ref() != Some(&q.device)
            || (q.automatic
                && (!self.settings.preferences.native.resume_audio
                    || (self.editor.dirty && !q.unsaved)))
        {
            return true;
        }
        if now >= q.deadline {
            if let Some(error) = self.picker.error.clone() {
                self.start_problem(error);
            } else {
                self.abandon_resume(
                    "The saved driver did not respond in time. Check the device and try again.",
                );
            }
            return true;
        }
        if self.files.pending || self.busy() || self.picker.scanning || self.picker.probing {
            self.session.queued = Some(q);
            return false;
        }
        // Settings from before can hold it, or the device has come since. Another
        // scan would not help, so nothing waits for one.
        if self.howls(&q.device) {
            self.start_problem(controls::messages::VIRTUAL_CABLE_LOOP);
            return true;
        }
        if q.automatic && (self.error || !self.can_resume()) {
            self.abandon_resume("Check your saved preset and devices before starting audio.");
            return true;
        }
        if let Some((at, revision)) = q.retry.take() {
            if revision == self.picker.catalog.revision {
                if at > now {
                    q.retry = Some((at, revision));
                    self.session.queued = Some(q);
                    return false;
                }
                self.session.queued = Some(q);
                self.rescan();
                // Even a failed or synchronously completed scan has to set a
                // new deadline. A driver that is not running may emit no event.
                if !self.picker.scanning {
                    self.retry_start(now);
                }
                return true;
            }
        }
        let Some(row) = self.current_row(&q.device).cloned() else {
            if q.automatic {
                self.session.queued = Some(q);
                self.retry_start(now);
                return true;
            }
            self.start_problem(self.picker.error.clone().unwrap_or_else(|| {
                "The saved device is no longer available. Choose a route to continue.".into()
            }));
            return true;
        };
        // Probe and open the endpoints as Windows groups them now, which may
        // not be how they were saved.
        let id = row.catalog_id.clone();
        let revision = self.picker.catalog.revision;
        let selected = self.picker.selected.as_ref() == Some(&id);
        if selected {
            if let Some(error) = self.picker.error.clone() {
                self.start_problem(error);
                return true;
            }
        }
        let current = |caps: &&DeviceCapabilities| {
            caps.catalog_id == id && caps.capability_revision == revision
        };
        let caps = self
            .session
            .caps
            .as_ref()
            .filter(current)
            .or_else(|| self.picker.caps.as_ref().filter(current))
            .cloned();
        let Some(caps) = caps else {
            if q.checked == Some(revision) {
                self.start_problem("The saved driver did not return a usable layout. Check it again or choose a different device.");
                return true;
            }
            q.checked = Some(revision);
            self.picker.restore(&q.device);
            self.probe();
            self.session.queued = Some(q);
            // An immediate error or a headless probe may not post another event.
            if !self.picker.probing {
                return self.advance_start(now);
            }
            return true;
        };
        if q.device
            .last_layout_fingerprint
            .as_ref()
            .is_some_and(|v| v != &caps.layout_fingerprint)
            || (q.automatic && q.device.last_layout_fingerprint.is_none())
        {
            self.start_problem(
                "Channel names or positions changed. Review the route before starting.",
            );
            return true;
        }
        let Some(saved) = crate::devices::config_for_row(&row, &q.device) else {
            self.start_problem(
                "Windows now pairs these devices, so extra buffering no longer applies. Review the route before starting.",
            );
            return true;
        };
        if self.session.startup_format
            && self
                .settings
                .preferences
                .match_device_sample_rate_on_startup
            && caps.vm_profile.is_some()
            && self.inserts.a1_rate().is_none()
            && !matches!(
                caps.vm_observability,
                VmObservability::Unavailable | VmObservability::Disconnected
            )
        {
            let until = *q
                .wait_for_a1
                .get_or_insert(now + Duration::from_millis(900));
            if now < until {
                self.session.queued = Some(q);
                return false;
            }
        }
        let mut device = self.launch_format(saved, &caps);
        if device
            .sample_rate_hz
            .is_some_and(|rate| !caps.sample_rates_hz.contains(&rate))
            || device
                .buffer_size_samples
                .is_some_and(|size| !caps.buffer_sizes_samples.contains(&size))
        {
            self.start_problem("The saved format is no longer available. Review the device defaults before starting.");
            return true;
        }
        device.last_layout_fingerprint = Some(caps.layout_fingerprint.clone());
        self.session.caps = Some(caps.clone());
        self.adapt_starter();
        self.request_route(device, caps, false, true);
        if self.error || self.dialog != Dialog::None {
            self.reveal_failure();
        }
        true
    }

    /// Repair a stale exclusive-mode buffer and follow the current hardware
    /// rate on launch, without rewriting settings until native apply succeeds.
    pub(super) fn launch_format(
        &self,
        mut device: AudioDeviceConfig,
        caps: &DeviceCapabilities,
    ) -> AudioDeviceConfig {
        if !self.session.startup_format || !self.caps_describe(caps, &device) {
            return device;
        }
        if device.backend == DeviceBackend::WasapiExclusive
            && device
                .buffer_size_samples
                .is_some_and(|v| !caps.buffer_sizes_samples.contains(&v))
        {
            device.buffer_size_samples = caps
                .default_buffer_size_samples
                .filter(|v| caps.buffer_sizes_samples.contains(v));
        }
        if self
            .settings
            .preferences
            .match_device_sample_rate_on_startup
        {
            let observed = caps
                .vm_profile
                .and_then(|_| self.inserts.a1_rate())
                .or(caps.default_sample_rate_hz);
            if let Some(rate) = observed.filter(|hz| caps.sample_rates_hz.contains(hz)) {
                if device.sample_rate_hz.is_some() || caps.vm_profile.is_some() {
                    device.sample_rate_hz = Some(rate);
                }
            }
        }
        device
    }
}
