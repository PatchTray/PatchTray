//! Optional VoiceMeeter Insert advice (rule V18).
//!
//! VoiceMeeter has one PATCH INSERT switch per Insert channel. While a switch
//! is on, that channel plays only what PatchTray returns. While it is off,
//! VoiceMeeter ignores what PatchTray returns. This compares the switches with
//! the routed outputs. It only reads: it never blocks a session, and it has
//! nothing to say about any other device.
//!
//! The shared event pump reads the switches through VoiceMeeter Remote and
//! emits `voicemeeter-observation` when they change. It does so only while an
//! Insert driver is probed or running, and only if VoiceMeeter is installed.

use crate::audio_config::{
    AudioDeviceConfig, DeviceBackend, VmObservability, VoiceMeeterObservation,
};
use crate::graph::{Graph, Kind};
use serde_json::Value;
use std::collections::BTreeSet;

/// The Insert drivers and their channel counts. The names must match
/// `vm_profile_for_asio_driver` in JsonUtils.cpp and the shared event pump.
const INSERT_DRIVERS: [(&str, usize); 2] = [
    ("Voicemeeter Insert Virtual ASIO", 22),
    ("Voicemeeter Potato Insert Virtual ASIO", 34),
];

pub(crate) fn is_insert_driver(name: &str) -> bool {
    INSERT_DRIVERS
        .iter()
        .any(|(driver, _)| name.eq_ignore_ascii_case(driver))
}

#[derive(Default)]
pub struct InsertAdvice {
    observation: Option<VoiceMeeterObservation>,
}

impl InsertAdvice {
    pub fn a1_rate(&self) -> Option<u32> {
        self.observation
            .as_ref()
            .filter(|o| o.status == VmObservability::Connected && o.option_sample_rate_hz > 0)
            .and_then(|o| o.a1_sample_rate_hz)
            .filter(|v| *v > 0)
    }

    /// Takes the payload of a `voicemeeter-observation` event and returns
    /// whether it changed anything.
    ///
    /// Events arrive in order, so the latest one wins. Do not compare
    /// `observation_generation`: it restarts at 1 whenever the pump reconnects
    /// after another device was used.
    pub fn ingest(&mut self, payload: Value) -> bool {
        serde_json::from_value::<VoiceMeeterObservation>(payload)
            .is_ok_and(|observation| self.set(Some(observation)))
    }

    /// Replaces the observation with the snapshot in
    /// `EngineState::voicemeeter_observation`, for when events were dropped.
    pub fn set(&mut self, observation: Option<VoiceMeeterObservation>) -> bool {
        let changed = self.observation != observation;
        self.observation = observation;
        changed
    }

    /// Warnings for the graph that is running on `device`. Empty unless the
    /// device is a VoiceMeeter Insert whose switches are known.
    pub fn warnings(&self, device: &AudioDeviceConfig, graph: &Graph) -> Vec<String> {
        let Some(switches) = self.switches(device) else {
            return Vec::new();
        };
        let mut returned: BTreeSet<u32> = BTreeSet::new();
        let mut warnings = Vec::new();
        for node in graph.nodes.iter().filter(|n| n.kind == Kind::Output) {
            let Some(binding) = &node.binding else {
                continue;
            };
            // A cable may feed only one side of a stereo output (rule V23).
            let fed: BTreeSet<u32> = graph
                .connections
                .iter()
                .filter(|cable| cable.target == node.id)
                .flat_map(|cable| graph.channel_pairs(cable))
                .filter_map(|(_, to)| binding.channels.get(to as usize).copied())
                .collect();
            let ignored: Vec<u32> = fed
                .iter()
                .copied()
                .filter(|&channel| switches.get(channel as usize) == Some(&false))
                .collect();
            if !ignored.is_empty() {
                warnings.push(format!(
                    "“{}” returns to {}, but VoiceMeeter PATCH INSERT is off there, so it is not heard. Turn it on in VoiceMeeter’s System Settings.",
                    node.name,
                    channel_list(&ignored)
                ));
            }
            returned.extend(fed);
        }
        let silent: Vec<u32> = (0_u32..)
            .zip(switches)
            .filter(|(channel, on)| **on && !returned.contains(channel))
            .map(|(channel, _)| channel)
            .collect();
        if !silent.is_empty() {
            warnings.insert(
                0,
                format!(
                    "VoiceMeeter PATCH INSERT is on for {}, but PatchTray returns nothing there, so VoiceMeeter plays silence. Connect an output or turn the insert off.",
                    channel_list(&silent)
                ),
            );
        }
        warnings
    }

    /// The PATCH INSERT switches by zero-based device channel. `None` if they
    /// are unknown, or if another VoiceMeeter edition is running than the
    /// driver belongs to: the channel numbers would not line up.
    fn switches(&self, device: &AudioDeviceConfig) -> Option<&[bool]> {
        if device.backend != DeviceBackend::Asio {
            return None;
        }
        let (_, width) = INSERT_DRIVERS
            .into_iter()
            .find(|(driver, _)| device.display_name.eq_ignore_ascii_case(driver))?;
        self.observation
            .as_ref()
            .filter(|seen| seen.status == VmObservability::Connected)
            .map(|seen| seen.patch_insert.as_slice())
            .filter(|switches| switches.len() == width)
    }
}

/// Names ascending zero-based channels by their one-based numbers, for example
/// `channel 3`, `channels 3+4` or `channels 1+2, 11 to 18`.
fn channel_list(channels: &[u32]) -> String {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for &channel in channels {
        match runs.last_mut() {
            Some((_, last)) if *last + 1 == channel => *last = channel,
            _ => runs.push((channel, channel)),
        }
    }
    let runs: Vec<String> = runs
        .into_iter()
        .map(|(first, last)| match last - first {
            0 => format!("{}", first + 1),
            1 => format!("{}+{}", first + 1, last + 1),
            _ => format!("{} to {}", first + 1, last + 1),
        })
        .collect();
    let noun = if channels.len() == 1 {
        "channel"
    } else {
        "channels"
    };
    format!("{noun} {}", runs.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_config::DeviceBinding;
    use crate::voicemeeter_remote::{RemoteApi, RemoteObserver};
    use serde_json::json;

    const BANANA: &str = "Voicemeeter Insert Virtual ASIO";
    const POTATO: &str = "Voicemeeter Potato Insert Virtual ASIO";

    /// Stands in for the VoiceMeeter DLL behind the real observer.
    struct Remote {
        edition: u8,
        rate: f32,
        on: Vec<usize>,
    }

    impl RemoteApi for Remote {
        fn login(&mut self) -> i32 {
            0
        }
        fn logout(&mut self) -> i32 {
            0
        }
        fn is_parameters_dirty(&mut self) -> i32 {
            1
        }
        fn voicemeeter_type(&mut self) -> Result<u8, i32> {
            Ok(self.edition)
        }
        fn get_float(&mut self, name: &str) -> Result<f32, i32> {
            if matches!(name, "Option.sr" | "Bus[0].device.sr") {
                return Ok(self.rate);
            }
            let channel: usize = name
                .strip_prefix("Patch.Insert[")
                .and_then(|rest| rest.strip_suffix(']'))
                .and_then(|index| index.parse().ok())
                .ok_or(-3)?;
            Ok(if self.on.contains(&channel) { 1.0 } else { 0.0 })
        }
        fn get_string(&mut self, _: &str) -> Result<String, i32> {
            Ok("Interface".into())
        }
    }

    /// The event payload the pump emits for this VoiceMeeter state.
    fn payload(edition: u8, rate: f32, on: &[usize]) -> Value {
        let on = on.to_vec();
        let seen = RemoteObserver::new(Remote { edition, rate, on }).poll();
        serde_json::to_value(seen.expect("the first poll always reports")).unwrap()
    }

    fn advice(edition: u8, on: &[usize]) -> InsertAdvice {
        let mut advice = InsertAdvice::default();
        assert!(advice.ingest(payload(edition, 48_000.0, on)));
        advice
    }

    /// `audio_device` as the settings file stores it.
    fn device(driver: &str) -> AudioDeviceConfig {
        serde_json::from_value(json!({
            "backend": "asio",
            "juce_type_name": "ASIO",
            "display_name": driver,
            "input_endpoint_id": null,
            "output_endpoint_id": null,
            "container_id": null,
            "input_endpoint_name": driver,
            "output_endpoint_name": driver,
            "sample_rate_hz": null,
            "buffer_size_samples": null,
            "auto_reconnect": true,
            "last_layout_fingerprint": "sha256:abc"
        }))
        .unwrap()
    }

    /// Adds a routed insert chain on one stereo pair and returns its node ids.
    fn chain(graph: &mut Graph, name: &str, first: u32) -> (String, String) {
        let pair = DeviceBinding::stereo([first, first + 1]);
        let input = graph.add_io(true, pair.clone()).unwrap();
        let output = graph.add_io(false, pair).unwrap();
        graph.node_mut(&output).unwrap().name = name.into();
        graph.connect(&input, &output).unwrap();
        (input, output)
    }

    #[test]
    fn the_observer_payload_has_the_documented_event_shape() {
        let event = json!({
            "status": "connected",
            "voicemeeter_type": 2,
            "option_sample_rate_hz": 48000,
            "a1_device_name": "Interface",
            "a1_sample_rate_hz": 48000,
            "patch_insert": [
                true, true, false, false, false, false, false, false, false, false, false,
                false, false, false, false, false, false, false, false, false, false, false
            ],
            "observation_generation": 1
        });
        assert_eq!(payload(2, 48_000.0, &[0, 1]), event);
        let mut advice = InsertAdvice::default();
        assert!(advice.ingest(event.clone()));
        assert!(!advice.ingest(event), "nothing new to draw");
        assert!(!advice.ingest(json!({ "status": "connected" })));
        assert_eq!(
            advice.warnings(&device(BANANA), &Graph::default()).len(),
            1,
            "a malformed event does not discard what is known"
        );
    }

    #[test]
    fn matching_switches_and_returns_need_no_advice() {
        let mut graph = Graph::default();
        chain(&mut graph, "Mic", 2);
        chain(&mut graph, "Music", 10);
        let advice = advice(3, &[2, 3, 10, 11]);
        assert!(advice.warnings(&device(POTATO), &graph).is_empty());
        let renamed = device("VOICEMEETER potato insert virtual asio");
        assert!(advice.warnings(&renamed, &graph).is_empty());
        assert_eq!(advice.warnings(&renamed, &Graph::default()).len(), 1);
    }

    #[test]
    fn an_enabled_insert_without_a_return_is_silent() {
        let mut graph = Graph::default();
        chain(&mut graph, "Mic", 0);
        let (input, output) = chain(&mut graph, "Music", 4);
        let advice = advice(2, &[0, 1, 4, 5]);
        assert!(advice.warnings(&device(BANANA), &graph).is_empty());
        assert!(graph.disconnect(&input, &output));
        assert_eq!(
            advice.warnings(&device(BANANA), &graph),
            ["VoiceMeeter PATCH INSERT is on for channels 5+6, but PatchTray returns nothing there, so VoiceMeeter plays silence. Connect an output or turn the insert off."]
        );
    }

    #[test]
    fn a_return_to_a_disabled_insert_is_named() {
        let mut graph = Graph::default();
        chain(&mut graph, "Mic", 0);
        chain(&mut graph, "Music", 4);
        assert_eq!(
            advice(2, &[0, 1]).warnings(&device(BANANA), &graph),
            ["“Music” returns to channels 5+6, but VoiceMeeter PATCH INSERT is off there, so it is not heard. Turn it on in VoiceMeeter’s System Settings."]
        );
        // Turning on the wrong pair is both mistakes at once.
        let both = advice(2, &[0, 1, 6, 7]).warnings(&device(BANANA), &graph);
        assert_eq!(both.len(), 2);
        assert!(both[0].contains("is on for channels 7+8"));
        assert!(both[1].contains("returns to channels 5+6"));
    }

    #[test]
    fn half_of_a_stereo_pair_is_reported_exactly() {
        let mut graph = Graph::default();
        chain(&mut graph, "Mic", 2);
        let half_on = advice(3, &[2]).warnings(&device(POTATO), &graph);
        assert_eq!(half_on.len(), 1);
        assert!(half_on[0].starts_with("“Mic” returns to channel 4,"));

        // A mono source fills only the left side of a stereo output.
        let mut graph = Graph::default();
        let input = graph.add_io(true, DeviceBinding::mono(2)).unwrap();
        let output = graph.add_io(false, DeviceBinding::stereo([2, 3])).unwrap();
        graph.connect(&input, &output).unwrap();
        let half_fed = advice(3, &[2, 3]).warnings(&device(POTATO), &graph);
        assert_eq!(half_fed.len(), 1);
        assert!(half_fed[0].contains("is on for channel 4,"));
        graph
            .set_channel_pairs(&input, &output, &[(0, 0), (0, 1)])
            .unwrap();
        assert!(advice(3, &[2, 3])
            .warnings(&device(POTATO), &graph)
            .is_empty());
    }

    #[test]
    fn other_devices_never_get_voicemeeter_advice() {
        let advice = advice(3, &[0, 1]);
        let mut graph = Graph::default();
        chain(&mut graph, "Mic", 4);
        assert_eq!(advice.warnings(&device(POTATO), &graph).len(), 2);
        for driver in [
            "Voicemeeter Virtual ASIO",
            "Voicemeeter Potato Insert Virtual ASIO 2",
            "Focusrite USB ASIO",
        ] {
            assert!(
                advice.warnings(&device(driver), &graph).is_empty(),
                "{driver}"
            );
        }
        let mut shared = device(POTATO);
        shared.backend = DeviceBackend::WasapiShared;
        assert!(advice.warnings(&shared, &graph).is_empty());
    }

    #[test]
    fn unknown_switches_are_not_guessed() {
        let mut graph = Graph::default();
        chain(&mut graph, "Mic", 4);
        let potato = device(POTATO);
        let mut unknown = InsertAdvice::default();
        assert!(unknown.warnings(&potato, &graph).is_empty());
        // A stopped VoiceMeeter engine already mutes the session and says so.
        assert!(unknown.ingest(payload(3, 0.0, &[0])));
        assert!(unknown.warnings(&potato, &graph).is_empty());
        // The Standard edition has no inserts; Banana numbers them differently.
        for edition in [1, 2] {
            assert!(advice(edition, &[0]).warnings(&potato, &graph).is_empty());
        }
    }

    #[test]
    fn a_reconnected_observer_may_restart_its_generation() {
        let mut advice = InsertAdvice::default();
        let mut old = payload(2, 48_000.0, &[0]);
        old["observation_generation"] = json!(9);
        assert!(advice.ingest(old));
        assert!(advice.ingest(payload(2, 48_000.0, &[])));
        let banana = device(BANANA);
        assert!(advice.warnings(&banana, &Graph::default()).is_empty());

        let snapshot = serde_json::from_value(payload(2, 48_000.0, &[0])).unwrap();
        assert!(advice.set(Some(snapshot)));
        assert_eq!(advice.warnings(&banana, &Graph::default()).len(), 1);
        assert!(advice.set(None));
        assert!(advice.warnings(&banana, &Graph::default()).is_empty());
    }

    #[test]
    fn channels_are_listed_as_the_user_counts_them() {
        assert_eq!(channel_list(&[2]), "channel 3");
        assert_eq!(channel_list(&[2, 3]), "channels 3+4");
        assert_eq!(channel_list(&[0, 3]), "channels 1, 4");
        assert_eq!(
            channel_list(&[0, 1, 10, 11, 12, 13, 14, 15, 16, 17]),
            "channels 1+2, 11 to 18"
        );
    }
}
