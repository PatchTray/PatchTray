//! What the devices button reads. Windows names are often longer than the
//! toolbar has room for, and one cut at the right end would hide the output.
//! Rune measures the text and cuts it between graphemes. This only lays the
//! names out so that the part that tells two devices apart gives way last.
use super::*;
use crate::audio_config::AudioDeviceConfig;
use rune::GridTrack;

/// A space in the button's font.
const SPACE: f32 = 7.5;
/// An adapter name never shrinks past its ellipsis, so a cut always shows.
const ELLIPSIS: f32 = 8.;

/// The names `devices::describe` gives, on one line that fits its parent.
pub(super) fn caption(device: &AudioDeviceConfig) -> El {
    let (input, output) = match (
        device.input_endpoint_name.as_deref(),
        device.output_endpoint_name.as_deref(),
    ) {
        (Some(input), Some(output)) if input != output => (input, output),
        _ => return name(&device.display_name),
    };
    // Both sides grow together and stop at their full name. A short name
    // leaves the rest of its half to a long one.
    let side = GridTrack::minmax(GridTrack::fixed(0.), GridTrack::max_content());
    row()
        .shrink()
        .center_y()
        .gap(SPACE)
        .grid_columns(&[side, GridTrack::max_content(), side])
        .child(name(input).key("devices-input"))
        .child(mono("→").color(INK))
        .child(name(output).key("devices-output"))
}

/// The adapter gives up its room first. Many endpoints share one adapter, and
/// identical adapters are numbered at the start: "(2- USB Audio Device)". Each
/// part keeps both of its ends, because either can be the one that differs.
fn name(full: &str) -> El {
    let part = |text: &str| mono(text).color(INK).truncate_middle();
    let (endpoint, adapter) = split(full);
    let endpoint = part(endpoint).key("endpoint");
    let adapter =
        (!adapter.is_empty()).then(|| part(adapter).key("adapter").shrink_by(1e5).min_w(ELLIPSIS));
    row().shrink().child(endpoint).children(adapter)
}

/// Windows calls an endpoint "Headphones (USB Audio)". Splits before the space
/// that leads the last bracketed part, or returns the whole name.
fn split(name: &str) -> (&str, &str) {
    let mut depth = 0;
    for (at, c) in name.char_indices().rev() {
        match c {
            ')' => depth += 1,
            // The name does not end with a bracketed part.
            _ if depth == 0 => break,
            '(' => depth -= 1,
            _ => continue,
        }
        if depth == 0 {
            let endpoint = name[..at].trim_end();
            if endpoint.is_empty() || endpoint.len() == at {
                break;
            }
            return name.split_at(endpoint.len());
        }
    }
    (name, "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_config::DeviceBackend;
    use crate::devices::describe;
    use rune::{App, AppSpec, ElementInfo, Env, Runtime};

    /// Both sides of every change in the toolbar's layout.
    const WIDTHS: [f32; 10] = [
        788., 804., 805., 919., 920., 1000., 1099., 1100., 1280., 1450.,
    ];
    /// Room for "Microphone…", the least that says what a device is.
    const READABLE: f32 = 12. * SPACE;

    fn route(input: &str, output: &str) -> AudioDeviceConfig {
        let backend = DeviceBackend::WasapiShared;
        AudioDeviceConfig {
            backend,
            juce_type_name: backend.juce_type_name().into(),
            display_name: format!("{input} to {output}"),
            input_endpoint_id: Some("input".into()),
            output_endpoint_id: Some("output".into()),
            container_id: None,
            input_endpoint_name: Some(input.into()),
            output_endpoint_name: Some(output.into()),
            sample_rate_hz: None,
            buffer_size_samples: None,
            auto_reconnect: true,
            last_layout_fingerprint: None,
            latency_profile: None,
        }
    }
    /// The real view with no window, network, settings or engine.
    fn show(device: Option<&AudioDeviceConfig>, w: f32) -> Runtime<State> {
        let device = device.cloned();
        let app = App::new(AppSpec::new(
            "PatchTray device label tests",
            (w, 720.),
            State::default,
            crate::ui::view,
        ))
        .init(move || {
            let mut s = State::default();
            s.settings.audio_device = device;
            s
        });
        let mut rt = app.headless_runtime((w, 720.), Env::new(true, 1.));
        rt.frame(0.);
        rt
    }
    fn words(e: &ElementInfo) -> &str {
        e.text.as_deref().unwrap_or_default()
    }
    fn right(e: &ElementInfo) -> f32 {
        e.rect[0] + e.rect[2]
    }
    /// The devices button and the texts in it, from left to right.
    fn shown(rt: &Runtime<State>) -> (ElementInfo, Vec<ElementInfo>) {
        let mut all = rt.elements();
        let at = all
            .iter()
            .position(|e| e.key.as_deref() == Some("devices"))
            .expect("devices button");
        let button = all.remove(at);
        let inside = format!("{}/", button.path);
        all.retain(|e| e.path.starts_with(&inside) && e.text.is_some());
        all.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
        (button, all)
    }
    fn reads(texts: &[ElementInfo]) -> String {
        texts
            .iter()
            .map(|e| match words(e) {
                "→" => " → ",
                part => part,
            })
            .collect()
    }
    /// Checks what holds for any pair at any width, and returns its two sides.
    #[track_caller]
    fn sides(device: &AudioDeviceConfig, w: f32) -> [Vec<ElementInfo>; 2] {
        let full = describe(device);
        let (button, texts) = shown(&show(Some(device), w));
        // Assistive technology and the tooltip always get the whole route.
        assert_eq!(button.label.as_deref(), Some(full.as_str()), "{w}");
        assert_eq!(button.help.as_deref(), Some(full.as_str()), "{w}");
        assert_eq!(reads(&texts), full, "{w}");
        assert!(texts[0].rect[0] >= button.rect[0], "{w}");
        assert!(right(texts.last().unwrap()) <= right(&button) + 0.6, "{w}");
        assert!(
            texts.windows(2).all(|e| right(&e[0]) <= e[1].rect[0] + 0.6),
            "{w}: names overlap"
        );
        let arrow = texts.iter().position(|e| words(e) == "→").expect("arrow");
        assert!(!texts[arrow].text_cut, "{w}");
        let sides = [texts[..arrow].to_vec(), texts[arrow + 1..].to_vec()];
        for side in &sides {
            // An endpoint is only cut once its adapter is down to an ellipsis.
            if let [endpoint, adapter] = &side[..] {
                assert!(
                    !endpoint.text_cut || adapter.rect[2] <= ELLIPSIS + 1.,
                    "{w}: {}",
                    words(endpoint)
                );
            }
        }
        sides
    }
    fn width(side: &[ElementInfo]) -> f32 {
        right(side.last().unwrap()) - side[0].rect[0]
    }

    #[test]
    fn both_ends_of_a_long_route_stay_readable_at_every_width() {
        let device = route(
            "Fixture Microphone (PatchTray Session Fixture)",
            "Fixture Cable (PatchTray Cable)",
        );
        for w in WIDTHS {
            let sides = sides(&device, w);
            assert!(sides.iter().flatten().any(|e| e.text_cut), "{w}");
            for side in &sides {
                assert!(width(side) >= READABLE, "{w}: {}", width(side));
                assert!(w < 1280. || !side[0].text_cut, "{w}: {}", words(&side[0]));
            }
        }
    }

    #[test]
    fn names_that_fit_read_as_they_did_before() {
        for device in [
            route("mic", "phones"),
            route("USB microphone", "CABLE Input"),
            route("Mic (USB Audio)", "Line 1 (VAC)"),
        ] {
            for w in WIDTHS {
                let sides = sides(&device, w);
                let cut = sides.iter().flatten().find(|e| e.text_cut);
                assert!(cut.is_none(), "{w} cuts {:?}", cut.map(words));
            }
        }
    }

    #[test]
    fn a_short_name_leaves_its_room_to_a_long_one() {
        let long = "Headphones (2- Studio Reference USB Audio Interface)";
        for w in WIDTHS {
            let [short, wide] = sides(&route("Line 3", long), w);
            assert!(!short[0].text_cut, "{w}");
            let [wide_first, _] = sides(&route(long, "Line 3"), w);
            for side in [wide, wide_first] {
                assert!(width(&side) > 2. * width(&short), "{w}");
                assert!(!side[0].text_cut, "{w}");
            }
        }
    }

    #[test]
    fn a_shared_prefix_or_adapter_never_hides_what_differs() {
        let device = route(
            "Voicemeeter Out B1 (VB-Audio Voicemeeter VAIO)",
            "Voicemeeter Out A3 (VB-Audio Voicemeeter VAIO)",
        );
        for w in [1280., 1450.] {
            for side in sides(&device, w) {
                assert!(!side[0].text_cut && side[1].text_cut, "{w}");
            }
        }
        // Without an adapter to drop, both ends of the name itself are kept.
        let names = [
            "Focusrite Scarlett 18i20 USB Playback Channel 1",
            "Focusrite Scarlett 18i20 USB Playback Channel 7",
        ];
        let device = route(names[0], names[1]);
        for w in WIDTHS {
            let sides = sides(&device, w);
            let rt = show(Some(&device), w);
            let keys = ["devices-input/endpoint", "devices-output/endpoint"];
            for ((key, name), side) in keys.into_iter().zip(names).zip(&sides) {
                let [x, y, width, height] = side[0].rect;
                let at = |x| rt.text_offset_at(key, x, y + height / 2.).expect("text");
                assert!(side[0].text_cut, "{w}");
                assert!(at(x + SPACE) <= 2, "{w}: the start is hidden");
                assert!(
                    at(x + width - 4.5 * SPACE) >= name.len() - 6,
                    "{w}: the end is hidden"
                );
            }
        }
    }

    #[test]
    fn names_in_other_scripts_keep_both_ends() {
        let device = route(
            "マイク配列 (インテル® スマート・サウンド・テクノロジー)",
            "E\u{301}couteurs 👩🏽\u{200d}💻 de la re\u{301}gie (Carte son intégrée)",
        );
        for w in WIDTHS {
            for side in sides(&device, w) {
                assert!(width(&side) >= READABLE, "{w}: {}", width(&side));
            }
        }
        let device = route("מיקרופון (שמע USB)", "سماعات الرأس (USB)");
        for w in WIDTHS {
            sides(&device, w);
        }
    }

    #[test]
    fn one_driver_keeps_one_label() {
        let driver = "Voicemeeter AUX Virtual ASIO";
        let mut unnamed = route(driver, driver);
        unnamed.backend = DeviceBackend::Asio;
        unnamed.juce_type_name = unnamed.backend.juce_type_name().into();
        unnamed.display_name = driver.into();
        let named = unnamed.clone();
        unnamed.input_endpoint_name = None;
        unnamed.output_endpoint_name = None;
        for device in [unnamed, named] {
            for w in WIDTHS {
                let (button, texts) = shown(&show(Some(&device), w));
                assert_eq!(reads(&texts), driver, "{w}");
                assert!(texts.iter().all(|e| !e.text_cut), "{w}");
                assert_eq!(button.label.as_deref(), Some(driver), "{w}");
                assert_eq!(button.help.as_deref(), Some(driver), "{w}");
            }
        }
    }

    #[test]
    fn a_compact_toolbar_says_devices_and_still_names_the_route() {
        let device = route("Microphone (USB Audio)", "Headphones (USB Audio)");
        let full = describe(&device);
        for w in [640., 787.] {
            let (button, texts) = shown(&show(Some(&device), w));
            assert_eq!(reads(&texts), "devices", "{w}");
            assert!(!texts[0].text_cut, "{w}");
            assert_eq!(button.label.as_deref(), Some(full.as_str()), "{w}");
            assert_eq!(button.help.as_deref(), Some(full.as_str()), "{w}");
        }
        for w in WIDTHS {
            let (button, texts) = shown(&show(None, w));
            assert_eq!(reads(&texts), "choose devices", "{w}");
            assert!(!texts[0].text_cut, "{w}");
            assert_eq!(button.label.as_deref(), Some("Choose audio devices"));
        }
    }

    #[test]
    fn a_long_route_never_pushes_another_control_out() {
        let long = "A device with a name that is much too long (Studio USB Audio Interface)";
        let device = route(long, &long.to_uppercase());
        for w in WIDTHS {
            let all = show(Some(&device), w).elements();
            let bar = all
                .iter()
                .find(|e| e.key.as_deref() == Some("commands"))
                .expect("toolbar");
            let at = |key: &str| {
                let path = format!("{}/{key}", bar.path);
                all.iter().find(|e| e.path == path)
            };
            let controls: Vec<_> = [
                "library",
                "routing",
                "presets",
                "midi",
                "undo",
                "redo",
                "headphones",
                "devices",
                "run",
            ]
            .into_iter()
            .filter_map(at)
            .collect();
            assert_eq!(controls.len(), if w < 805. { 7 } else { 9 }, "{w}");
            for pair in controls.windows(2) {
                assert!(
                    right(pair[0]) <= pair[1].rect[0] + 0.6,
                    "{w}: {} covers {}",
                    pair[0].path,
                    pair[1].path
                );
            }
            assert!(right(controls[controls.len() - 1]) <= w - 9., "{w}");
        }
    }

    #[test]
    fn only_a_trailing_adapter_is_split_off() {
        for (endpoint, adapter) in [
            ("Microphone", " (USB PnP Sound Device)"),
            ("Headphones", " (2- Realtek(R) Audio)"),
            ("Speakers (Front)", " (USB Audio)"),
            ("マイク配列", " (インテル® サウンド)"),
            ("E\u{301}couteurs 👩🏽\u{200d}💻", "  (Carte son)"),
        ] {
            assert_eq!(split(&format!("{endpoint}{adapter}")), (endpoint, adapter));
        }
        for whole in [
            "",
            ")",
            "Line 3",
            "Studio(R)",
            "Realtek (R) ASIO",
            "(USB Audio)",
            " (USB Audio)",
            "Cable (left",
            "Cable )(",
            "Cable left))",
        ] {
            assert_eq!(split(whole), (whole, ""));
        }
    }
}
