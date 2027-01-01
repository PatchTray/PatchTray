//! A picker is a draft. Windows endpoint IDs, never names or list indices,
//! identify a selection. A disconnected pair is never silently substituted.
use crate::audio_config::{
    AudioDeviceConfig, DeviceBackend as Backend, DeviceCapabilities as Caps,
    DeviceDescriptor as Device,
};
use crate::state::DeviceCatalogCache;
use std::collections::HashSet;
pub mod virtual_cable;
mod windows_defaults;
pub use windows_defaults::WindowsPair;

pub const MODES: [Backend; 5] = [
    Backend::WasapiShared,
    Backend::Asio,
    Backend::WasapiLowLatency,
    Backend::WasapiExclusive,
    Backend::DirectSound,
];

pub fn title(backend: Backend) -> &'static str {
    match backend {
        Backend::WasapiShared => "Windows Audio",
        Backend::WasapiLowLatency => "low latency",
        Backend::WasapiExclusive => "exclusive",
        Backend::Asio => "ASIO",
        Backend::DirectSound => "DirectSound",
    }
}

pub fn endpoint(row: &Device, input: bool) -> &str {
    (if input {
        row.input_endpoint_name.as_deref()
    } else {
        row.output_endpoint_name.as_deref()
    })
    .filter(|name| !name.trim().is_empty())
    .unwrap_or(&row.display_name)
}

/// Friendly names can repeat, especially across identical USB interfaces.
/// A short tag only disambiguates the label. Selection always uses the full ID.
pub fn endpoint_label(row: &Device, choice: &[&Device], input: bool) -> String {
    let name = endpoint(row, input);
    let same: Vec<_> = choice
        .iter()
        .filter(|other| endpoint(other, input).eq_ignore_ascii_case(name))
        .collect();
    if same.len() <= 1 {
        return name.to_owned();
    }
    let id = if input {
        &row.input_endpoint_id
    } else {
        &row.output_endpoint_id
    };
    use sha2::{Digest, Sha256};
    let tag = Sha256::digest(id.as_deref().unwrap_or(&row.catalog_id).as_bytes());
    let index = same
        .iter()
        .position(|other| other.catalog_id == row.catalog_id)
        .unwrap_or_default()
        + 1;
    format!("{index} · {:02x}{:02x}  {name}", tag[0], tag[1])
}

pub fn describe(device: &AudioDeviceConfig) -> String {
    match (&device.input_endpoint_name, &device.output_endpoint_name) {
        (Some(i), Some(o)) if i != o => format!("{i} → {o}"),
        _ => device.display_name.clone(),
    }
}

/// Rewrites a saved config for the current row of the same endpoints. `None`
/// when that row cannot honor the chosen extra buffering: dropping it without
/// a review would change the latency the user picked.
pub fn config_for_row(row: &Device, saved: &AudioDeviceConfig) -> Option<AudioDeviceConfig> {
    let mut device = saved.clone();
    if row.container_id == saved.container_id {
        return Some(device);
    }
    if saved.latency_profile == Some(crate::audio_config::LatencyProfile::Safe)
        && !crate::audio_config::is_independent(row.backend, row.container_id.as_deref())
    {
        return None;
    }
    device.container_id.clone_from(&row.container_id);
    device.display_name.clone_from(&row.display_name);
    device
        .input_endpoint_name
        .clone_from(&row.input_endpoint_name);
    device
        .output_endpoint_name
        .clone_from(&row.output_endpoint_name);
    Some(device)
}

/// The driver does not have the sample rate or the buffer size of before any more.
pub const FORMAT_CHANGED: &str =
    "The saved format has changed. Review the device defaults before starting.";

#[derive(Clone, Debug)]
pub struct Picker {
    pub defaults: Option<WindowsPair>,
    pub backend: Backend,
    pub catalog: DeviceCatalogCache,
    pub selected: Option<String>,
    pub input: Option<String>,
    pub caps: Option<Caps>,
    pub probing: bool,
    pub scanning: bool,
    pub rate: Option<u32>,
    pub buffer: Option<u32>,
    pub reconnect: bool,
    pub safer_buffer: bool,
    pub error: Option<String>,
}

impl Default for Picker {
    fn default() -> Self {
        Self {
            defaults: None,
            backend: Backend::WasapiShared,
            catalog: Default::default(),
            selected: None,
            input: None,
            caps: None,
            scanning: false,
            probing: false,
            rate: None,
            buffer: None,
            reconnect: true,
            safer_buffer: false,
            error: None,
        }
    }
}

impl Picker {
    /// Never an end of a virtual cable, whatever Windows says. Nobody would have
    /// asked for the voice to go there, or to be taken from there.
    pub fn windows_default(&self) -> Option<&Device> {
        self.defaults
            .as_ref()?
            .find(&self.catalog)
            .filter(|row| !row.input_virtual_cable && !row.output_virtual_cable)
    }
    pub fn set_catalog(&mut self, catalog: DeviceCatalogCache, saved: Option<&AudioDeviceConfig>) {
        if self.catalog.revision > catalog.revision {
            return;
        }
        self.defaults = None;
        if catalog.revision != self.catalog.revision {
            self.caps = None;
            self.probing = false;
        }
        self.scanning = false;
        self.error = None;
        let chosen = self.device().cloned();
        self.catalog = catalog;
        if let Some(config) = saved {
            self.restore(config);
        } else if self.selected.is_some() && self.device().is_none() {
            self.probing = false;
            self.caps = None;
            // Another endpoint on the same interface can regroup this pair
            // while the user is choosing. It still needs a fresh probe.
            let regrouped = chosen
                .as_ref()
                .and_then(Device::shared_route)
                .and_then(|route| route.find(&self.catalog.descriptors))
                .map(|row| row.catalog_id.clone());
            if regrouped.is_some() {
                self.selected = regrouped;
            } else {
                self.error = Some(
                    "The selected device was disconnected. Reconnect it or choose another.".into(),
                );
            }
        }
    }

    pub fn restore(&mut self, config: &AudioDeviceConfig) {
        self.set_mode(config.backend);
        self.rate = config.sample_rate_hz;
        self.buffer = config.buffer_size_samples;
        self.reconnect = config.auto_reconnect;
        self.safer_buffer =
            config.latency_profile == Some(crate::audio_config::LatencyProfile::Safe);
        let device = crate::controls::resolve_descriptor(&self.catalog.descriptors, config)
            .filter(|row| row.duplex);
        if let Some(row) = device {
            self.input = row.input_endpoint_id.clone();
            self.selected = Some(row.catalog_id.clone());
        } else if crate::audio_config::is_virtual_cable_loop(
            &self.catalog.descriptors,
            config.input_endpoint_id.as_deref(),
            config.output_endpoint_id.as_deref(),
        ) {
            // Both are there. The input stays, so the list of the outputs shows
            // which one it cannot have.
            self.input = config
                .input_endpoint_id
                .clone()
                .filter(|_| self.backend == Backend::WasapiShared);
            self.error = Some(crate::controls::messages::VIRTUAL_CABLE_LOOP.into());
        } else {
            self.error = Some(format!(
                "{} is unavailable. Reconnect it or choose a different route.",
                config.display_name
            ));
        }
    }

    pub fn set_mode(&mut self, backend: Backend) {
        self.backend = backend;
        self.input = None;
        self.clear_pair();
    }

    fn clear_pair(&mut self) {
        self.selected = None;
        self.safer_buffer = false;
        self.caps = None;
        self.error = None;
        self.probing = false;
        self.rate = None;
        self.buffer = None;
    }

    pub fn select_input(&mut self, id: String) {
        let output = self.device().and_then(|d| d.output_endpoint_id.clone());
        self.clear_pair();
        self.input = Some(id);
        if let Some(output) = output {
            self.selected = self
                .outputs()
                .into_iter()
                .find(|row| row.duplex && row.output_endpoint_id.as_deref() == Some(&output))
                .map(|d| d.catalog_id.clone());
        }
    }

    pub fn choose(&mut self, id: &str) {
        // Some rows are only there to say why they cannot be chosen.
        if self.listed().any(|d| d.catalog_id == id && !d.duplex) {
            return;
        }
        if self.selected.as_deref() != Some(id) {
            self.clear_pair();
        }
        let chosen = self.rows().find(|d| d.catalog_id == id).cloned();
        if let Some(d) = chosen {
            self.input = d.input_endpoint_id;
            self.selected = Some(d.catalog_id);
        }
    }

    pub fn device(&self) -> Option<&Device> {
        let id = self.selected.as_deref()?;
        self.rows().find(|d| d.catalog_id == id)
    }

    /// What can be opened. The lists also have what cannot: see `listed`.
    pub fn rows(&self) -> impl Iterator<Item = &Device> {
        self.catalog
            .descriptors
            .iter()
            .filter(|d| d.duplex && d.backend == self.backend)
    }

    pub fn inputs(&self) -> Vec<&Device> {
        let mut seen = HashSet::new();
        self.listed()
            .filter(|d| {
                d.input_endpoint_id
                    .as_ref()
                    .is_some_and(|id| seen.insert(id))
            })
            .collect()
    }
    pub fn outputs(&self) -> Vec<&Device> {
        self.listed()
            .filter(|d| d.input_endpoint_id == self.input)
            .collect()
    }

    pub fn accept(&mut self, caps: Caps) -> bool {
        if self.scanning || self.catalog.revision != caps.capability_revision {
            return false;
        }
        if self.selected.as_ref() != Some(&caps.catalog_id) || self.device().is_none() {
            return false;
        }
        if self
            .caps
            .as_ref()
            .is_some_and(|c| c.capability_revision > caps.capability_revision)
        {
            return false;
        }
        self.probing = false;
        if caps.input_channel_names.is_empty() || caps.output_channel_names.is_empty() {
            self.caps = None;
            self.error = Some("This route needs at least one input and one output channel.".into());
            return true;
        }
        if self
            .rate
            .is_some_and(|v| !caps.sample_rates_hz.contains(&v))
            || self
                .buffer
                .is_some_and(|v| !caps.buffer_sizes_samples.contains(&v))
        {
            self.rate = None;
            self.buffer = None;
            self.error = Some(FORMAT_CHANGED.into());
        } else {
            self.error = None;
        }
        self.caps = Some(caps);
        true
    }

    pub fn config(&self) -> Option<AudioDeviceConfig> {
        let row = self.device()?;
        let caps = self
            .caps
            .as_ref()
            .filter(|c| c.catalog_id == row.catalog_id)?;
        Some(AudioDeviceConfig {
            backend: row.backend,
            juce_type_name: row.juce_type_name.clone(),
            display_name: row.display_name.clone(),
            input_endpoint_id: row.input_endpoint_id.clone(),
            output_endpoint_id: row.output_endpoint_id.clone(),
            input_endpoint_name: row.input_endpoint_name.clone(),
            output_endpoint_name: row.output_endpoint_name.clone(),
            container_id: row.container_id.clone(),
            sample_rate_hz: self.rate,
            buffer_size_samples: self.buffer,
            auto_reconnect: self.reconnect,
            last_layout_fingerprint: Some(caps.layout_fingerprint.clone()),
            latency_profile: (self.safer_buffer
                && crate::audio_config::is_independent(row.backend, row.container_id.as_deref()))
            .then_some(crate::audio_config::LatencyProfile::Safe),
        })
    }
}

#[cfg(any(test, feature = "inspection"))]
pub mod fixture {
    use super::*;
    pub fn pair(i: &str, o: &str) -> Device {
        let backend = Backend::WasapiShared;
        let juce = backend.juce_type_name();
        let container = format!("pair-{i}-{o}");
        Device {
            backend,
            juce_type_name: juce.into(),
            display_name: format!("{i} to {o}"),
            input_endpoint_id: Some(i.into()),
            output_endpoint_id: Some(o.into()),
            input_endpoint_name: Some(i.into()),
            output_endpoint_name: Some(o.into()),
            container_id: Some(container.clone()),
            duplex: true,
            unavailable_reason: None,
            input_direct_sound_guid: None,
            output_direct_sound_guid: None,
            input_virtual_cable: false,
            output_virtual_cable: false,
            catalog_id: crate::audio_config::split_catalog_id(backend, juce, i, o, &container),
        }
    }
    /// The same endpoints after Windows stops treating them as a pair.
    #[cfg(test)]
    pub fn independent(row: &Device) -> Device {
        use crate::audio_config::{descriptor_catalog_id, independent_route_container_id};
        let mut row = row.clone();
        let (i, o) = (&row.input_endpoint_id, &row.output_endpoint_id);
        row.container_id = Some(independent_route_container_id(
            i.as_deref().unwrap(),
            o.as_deref().unwrap(),
        ));
        row.display_name.push_str(" (separate)");
        row.catalog_id = descriptor_catalog_id(&row);
        row
    }
    pub fn caps(row: &Device) -> Caps {
        Caps {
            catalog_id: row.catalog_id.clone(),
            capability_revision: 1,
            input_channel_names: vec!["Mic".into(), "Line".into()],
            output_channel_names: vec!["Left".into(), "Right".into()],
            sample_rates_hz: vec![44100, 48000, 96000],
            buffer_sizes_samples: vec![64, 128, 256, 512],
            default_sample_rate_hz: Some(48000),
            default_buffer_size_samples: Some(256),
            has_control_panel: false,
            vm_profile: None,
            vm_observability: crate::audio_config::VmObservability::Unavailable,
            layout_fingerprint: "test-layout".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{fixture::*, *};
    #[test]
    fn group_inputs_and_only_accept_a_current_pair() {
        let a = pair("mic", "phones");
        let b = pair("mic", "line");
        let mut p = Picker::default();
        p.set_catalog(
            DeviceCatalogCache {
                revision: 1,
                descriptors: vec![a.clone(), b.clone()],
            },
            None,
        );
        assert_eq!(p.inputs().len(), 1);
        assert!(p.device().is_none());
        p.select_input("mic".into());
        assert_eq!(p.outputs().len(), 2);
        p.choose(&a.catalog_id);
        assert!(!p.accept(caps(&b)));
        assert!(p.config().is_none());
        assert!(p.accept(caps(&a)));
        let saved = p.config().unwrap();
        assert_eq!(crate::controls::session_catalog_id(&saved), a.catalog_id);
        let mut imposter = pair("mic", "other");
        imposter.output_endpoint_name = a.output_endpoint_name.clone();
        imposter.display_name = a.display_name;
        p.set_catalog(
            DeviceCatalogCache {
                revision: 5,
                descriptors: vec![imposter],
            },
            Some(&saved),
        );
        assert!(p.device().is_none() && p.error.is_some());
        assert!(p.caps.is_none());
    }

    fn catalog(revision: u64, rows: &[&Device]) -> DeviceCatalogCache {
        DeviceCatalogCache {
            revision,
            descriptors: rows.iter().map(|row| (*row).clone()).collect(),
        }
    }

    #[test]
    fn a_regrouped_selection_is_kept_but_needs_a_new_probe() {
        let paired = pair("mic", "phones");
        let separate = independent(&paired);
        let other = pair("mic", "line");
        for (before, now) in [(&paired, &separate), (&separate, &paired)] {
            let mut p = Picker::default();
            p.set_catalog(catalog(1, &[before, &other]), None);
            p.choose(&before.catalog_id);
            assert!(p.accept(caps(before)));
            p.buffer = Some(128);
            let saved = p.config().unwrap();

            // The open draft, then the saved route.
            for saved in [None, Some(&saved)] {
                let mut p = p.clone();
                p.set_catalog(catalog(2, &[&other, now]), saved);
                assert_eq!(p.device(), Some(now));
                assert_eq!(p.input.as_deref(), Some("mic"));
                assert!(p.error.is_none() && p.config().is_none());
                let mut old = caps(before);
                old.capability_revision = 2;
                assert!(!p.accept(old));
                let mut fresh = caps(now);
                fresh.capability_revision = 2;
                assert!(p.accept(fresh));
                let config = p.config().unwrap();
                assert_eq!(config.container_id, now.container_id);
                assert_eq!(config.buffer_size_samples, Some(128));
            }

            // Another endpoint with the same labels is a different device.
            let mut imposter = pair("mic", "phones 2");
            imposter.output_endpoint_name = before.output_endpoint_name.clone();
            imposter.display_name = before.display_name.clone();
            for saved in [None, Some(&saved)] {
                let mut p = p.clone();
                p.set_catalog(catalog(2, &[&other, &imposter]), saved);
                assert!(p.device().is_none() && p.error.is_some());
            }
        }
    }

    #[test]
    fn a_saved_config_follows_its_row_without_losing_the_chosen_latency() {
        let paired = pair("mic", "phones");
        let separate = independent(&paired);
        let mut p = Picker::default();
        p.set_catalog(catalog(1, &[&separate]), None);
        p.choose(&separate.catalog_id);
        assert!(p.accept(caps(&separate)));
        let balanced = p.config().unwrap();
        let moved = config_for_row(&paired, &balanced).unwrap();
        assert_eq!(
            crate::controls::session_catalog_id(&moved),
            paired.catalog_id
        );
        assert_eq!(moved.display_name, paired.display_name);
        assert_eq!(config_for_row(&separate, &moved), Some(balanced));
        p.safer_buffer = true;
        let safe = p.config().unwrap();
        assert!(safe.latency_profile.is_some());
        assert!(config_for_row(&paired, &safe).is_none());
        assert_eq!(config_for_row(&separate, &safe), Some(safe.clone()));
    }
}
