//! The only mocked component here is the OS audio device. Run through
//! testing/rune-checks/verify.ps1 -Check Session, which supplies the VST3.
use super::*;
use crate::{
    app::Status,
    audio_config::DeviceBinding,
    engine::{Host, Profile},
    graph::{Graph, Kind},
    levels::Direction,
    parameters::{Detail, Param, Phase},
    storage,
};
use std::{
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tempfile::TempDir;

const SIZE: (f32, f32) = (1450., 860.);
/// The preset that the sessions save and open again.
const NAME: &str = "In-memory rehearsal";
/// How long a step may take.
const LIMIT: Duration = Duration::from_secs(18);

/// One session at a time: the JUCE message thread and the sink trace belong to
/// the whole process.
static SESSION: Mutex<()> = Mutex::new(());

/// Drops its fields in this order: the engine stops before its profile is
/// deleted, and only then may the next session start.
struct TestApp {
    ui: Runtime<State>,
    signal: mpsc::Receiver<()>,
    profile: TempDir,
    _turn: MutexGuard<'static, ()>,
}

impl TestApp {
    fn host(&self) -> &Host {
        self.ui.state.host.as_ref().unwrap()
    }
    fn until(&mut self, step: &str, ready: impl Fn(&State) -> bool) {
        self.until_or(step, ready, |_| String::new());
    }
    /// Like `until`. `explain` completes the message of a wait that failed.
    fn until_or(
        &mut self,
        step: &str,
        ready: impl Fn(&State) -> bool,
        explain: impl Fn(&State) -> String,
    ) {
        let deadline = Instant::now() + LIMIT;
        loop {
            self.ui.frame(0.016);
            let s = &self.ui.state;
            if !s.error && ready(s) {
                return;
            }
            assert!(
                !s.error && Instant::now() < deadline,
                "{step}: {:?}, {:?}, {:?}, {}, input {:?}, output {:?}{}",
                s.session.status,
                s.dialog,
                s.picker.error,
                s.message,
                s.levels.master(Direction::Input),
                s.levels.master(Direction::Output),
                explain(s)
            );
            let _ = self.signal.recv_timeout(Duration::from_millis(15));
        }
    }
    /// A click of a hand that has read what it clicks. What a press or the
    /// application brought up takes no press of the pointer for as long as a
    /// double click, so this lets that time go by on the window's clock first.
    fn click(&mut self, key: &str) {
        for _ in 0..40 {
            self.until(key, |_| true);
        }
        press(&mut self.ui, key);
    }
    /// Ends the audio session with the Run button, and waits for its last save.
    fn stop(&mut self, step: &str) {
        self.click("run");
        self.stopped(step);
    }
    fn stopped(&mut self, step: &str) {
        self.until(step, |s| {
            s.session.status == Status::Stopped && !s.busy() && !s.files.saving
        });
    }
    /// Chooses Discard to reopen the saved preset, but stops audio before that
    /// has replaced the patch. With `loaded`, the engine runs the preset by then
    /// and only the app has not heard. Otherwise the engine is never told of it.
    /// Returns the document and plug-in revision that Discard was for.
    fn cancel_swap(&mut self, loaded: bool) -> Option<(u64, u64)> {
        self.settle("before the swap");
        let engine = self.host().state.clone();
        let live = engine.session_request.read().unwrap().clone().unwrap();
        // The worker reads this before it turns to the engine. Stop does not
        // need it, so the order is certain.
        let mut hold = Some(engine.voicemeeter_observation.write().unwrap());
        self.ui.update(|s, _| s.request_document(Some(NAME.into())));
        assert_eq!(self.ui.state.dialog, Dialog::Discard);
        self.click("discard");
        let discarded = self.ui.state.files.discarded;
        self.until("submit the swap", |s| s.session.pending);
        if loaded {
            hold = None;
            let swapped = || {
                let request = engine.session_request.read().unwrap();
                request.as_ref().is_some_and(|now| !Arc::ptr_eq(now, &live))
            };
            // The app hears of it with the next frame, so draw none before Stop.
            let deadline = Instant::now() + LIMIT;
            while !swapped() {
                assert!(Instant::now() < deadline, "the swap did not finish");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        // What the Run button does. A click would draw a frame first.
        self.ui.update(|s, _| s.toggle_audio());
        drop(hold);
        self.stopped("cancel the swap");
        let s = &self.ui.state;
        assert_eq!(s.files.current.as_deref(), Some(NAME));
        assert!(
            s.editor.dirty,
            "the patch was replaced, or its edit forgotten"
        );
        discarded
    }
    /// Clicks Save and waits for the result, which can also be a question.
    fn save(&mut self) {
        self.click("save");
        let deadline = Instant::now() + LIMIT;
        while self.ui.state.files.pending || self.ui.state.busy() {
            assert!(Instant::now() < deadline, "save: {}", self.ui.state.message);
            let _ = self.signal.recv_timeout(Duration::from_millis(15));
            self.ui.frame(0.016);
        }
    }
    /// The settings that the saved preset has for a plug-in.
    fn stored(&self, node: &str) -> String {
        let saved = storage::load(&self.host().state.presets_dir, NAME).unwrap();
        state_of(&Graph::from_json(&saved).unwrap(), node)
    }
    /// Checks that Save took `edit`, then opens the file again and plays it.
    fn replay_saved(&mut self, node: &str, edit: &str, ratio: f32) {
        let s = &self.ui.state;
        assert_eq!(s.dialog, Dialog::None, "{}", s.message);
        assert!(!s.error && !s.editor.dirty, "{}", s.message);
        let stored = self.stored(node);
        assert_eq!(stored, edit, "saved without a warning, but not the edit");
        let path = s.editor.graph.node(node).unwrap().path.clone();
        let before = s.editor.revision;
        self.ui.update(|s, _| s.load_preset(NAME.into()));
        self.until("reopen the saved edit", |s| {
            s.editor.revision > before && !s.files.pending && !s.busy()
        });
        self.click("run");
        self.until("restart the saved edit", |s| {
            s.running() && !s.busy() && !s.params.for_node(node).is_empty()
        });
        self.master_unity();
        // The meters still show the last session until the engine reports again.
        self.settle("restart the saved edit");
        self.ratio("saved edit after a restart", ratio);
        assert_eq!(self.captured(node, &path).as_deref(), Some(edit));
    }
    fn choose_output(&mut self, name: &str) {
        self.until("device list", |s| !s.picker.scanning && !s.picker.probing);
        let outputs = self.ui.state.picker.outputs();
        let ix = outputs
            .iter()
            .position(|d| {
                d.output_endpoint_name
                    .as_ref()
                    .is_some_and(|id| id.starts_with(name))
            })
            .expect("fixture output missing");
        self.click(&format!("output-{ix}"));
        self.until("device capabilities", |s| s.picker.config().is_some());
    }
    fn play_copy(&mut self, muted: bool) {
        // The sink records each 16-block interval. Allow time for two
        // asynchronous queues and a gain ramp, then several steady blocks.
        let start = Instant::now();
        self.until("monitor and main active", |s| {
            s.running()
                && s.headphones.running()
                && s.headphones.muted == muted
                && start.elapsed() >= Duration::from_millis(830)
        });
    }
    fn ratio(&mut self, label: &str, expected: f32) {
        const TOLERANCE: f32 = 0.015;
        self.until_or(
            label,
            |s| {
                s.running()
                    && !s.busy()
                    && output_ratio(s).is_some_and(|ratio| (ratio - expected).abs() < TOLERANCE)
            },
            |s| {
                let ratio =
                    output_ratio(s).map_or("none".to_owned(), |ratio| format!("{ratio:.4}"));
                format!(
                    "; output/input ratio {ratio}, expected {expected:.4} within {TOLERANCE}, \
                     running {}, busy {}, master gains {} and {} dB{}",
                    s.running(),
                    s.busy(),
                    s.session.input_gain,
                    s.session.output_gain,
                    effects(s)
                )
            },
        );
    }
    fn master_unity(&mut self) {
        self.ui.update(|s, _| {
            s.gain(true, -s.session.input_gain);
            s.gain(false, -s.session.output_gain);
        });
    }
    fn parameter(&mut self, node: &str, parameter: &'static str, value: f64) {
        let id = node.to_owned();
        self.until(parameter, |s| control(s, &id, parameter).is_some());
        self.ui.update(move |s, _| {
            let key = control(s, &id, parameter).unwrap().id;
            s.adjust(&id, key, value);
            let displayed = s.params.param(&id, key).unwrap();
            assert!(!displayed.read_only(), "{parameter} unexpectedly read-only");
            assert!(
                (displayed.value - value).abs() < 0.0001,
                "could not set {parameter} to {value}, got {} (busy {}, changing {})",
                displayed.value,
                s.busy(),
                s.session.changed
            );
        });
    }
    fn check_voice_timing(&mut self, id: &str) {
        if env!("PATCHTRAY_VOICE_AI") == "OFF" {
            assert!(control(&self.ui.state, id, "AI noise reduction").is_none());
            return;
        }
        let delay = |s: &State| s.session.latencies.get(id).copied();
        self.until("Voice AI by default", |s| {
            delay(s) == Some(1440) && s.session.plugin_latency == 1440
        });
        let switch = control(&self.ui.state, id, "AI noise reduction").unwrap();
        assert_eq!((switch.id, switch.value), (8, 1.));
        assert!(!switch.automatable() && !switch.read_only());
        let amount = control(&self.ui.state, id, "AI amount").unwrap();
        assert_eq!((amount.id, amount.value), (9, 0.75));
        assert!(amount.automatable());

        self.ui.update(|s, _| {
            s.select_in_place(id);
            s.set_inspector(true);
        });
        // The base catalog and its first six labels may arrive before the inspector
        // has requested the extra controls. Both requests must settle.
        self.until("Voice AI control labels", |s| {
            ["AI noise reduction", "AI amount"].iter().all(|name| {
                control(s, id, name)
                    .is_some_and(|p| p.detail == Detail::Ready && p.text().is_some())
            })
        });
        if let Some(out) = std::env::var_os("PATCHTRAY_TEST_DOCUMENTS") {
            self.picture(id, SIZE, &PathBuf::from(out).join("voice-ai.png"));
        }
        self.parameter(id, "AI amount", 0.35);
        for (from, to, value) in [(1440, 0, 0.), (0, 1440, 1.)] {
            self.click("voice-ai");
            self.until("Voice request", |s| {
                control(s, id, "AI noise reduction").is_some_and(|p| p.value == value)
            });
            assert_eq!(delay(&self.ui.state), Some(from));
            if from == 1440 {
                if let Some(out) = std::env::var_os("PATCHTRAY_TEST_DOCUMENTS") {
                    self.picture(id, SIZE, &PathBuf::from(out).join("voice-ai-pending.png"));
                }
            }
            self.click("apply-voice-timing");
            self.until("Voice latency applied", |s| {
                !s.busy() && delay(s) == Some(to) && s.session.plugin_latency == to
            });
            self.until("Voice keeps amount", |s| {
                control(s, id, "AI amount").is_some_and(|p| (p.value - 0.35).abs() < 1e-5)
            });
            if let Some(out) = std::env::var_os("PATCHTRAY_TEST_DOCUMENTS").filter(|_| to == 0) {
                let out = PathBuf::from(out);
                self.picture(id, SIZE, &out.join("voice-ai-off.png"));
                // Only for their pictures: another rate, and a delay that is not known yet.
                let rate = self.ui.state.session.rate;
                self.ui.update(|s, _| s.session.rate = 88_200);
                self.picture(id, SIZE, &out.join("voice-ai-rate.png"));
                let known = self.ui.state.session.latencies.clone();
                self.ui.update(|s, _| {
                    s.session.rate = rate;
                    s.session.latencies.clear();
                });
                self.picture(id, SIZE, &out.join("voice-ai-checking.png"));
                self.ui.update(|s, _| s.session.latencies = known);
            }
        }
        self.parameter(id, "AI amount", 0.75);
        self.ui.update(|s, _| s.set_inspector(false));
    }

    /// Asks the native engine, not the document, which file a live plug-in came
    /// from.
    fn loaded_from(&self, node: &str, path: &str) -> bool {
        self.captured(node, path).is_some()
    }
    /// The state the live plug-in returns now. The engine gives it only for the
    /// node ID and path it loaded.
    fn captured(&self, node: &str, path: &str) -> Option<String> {
        let s = &self.ui.state;
        let mut graph = s.editor.graph.clone();
        let plugin = graph.node_mut(node).unwrap();
        plugin.path = path.to_owned();
        plugin.set_metadata("state", None);
        crate::engine::capture(&s.host.as_ref().unwrap().state, &mut graph).unwrap();
        let state = graph.node(node).unwrap().metadata("state")?;
        Some(state.as_str().unwrap().to_owned())
    }
    /// Changes the live plug-in without going through the app, which hears of
    /// it only if the engine reports this parameter.
    fn change_in_engine(&self, node: &str, parameter: u32, value: f64) {
        use crate::state::{cmd_kind, enqueue_engine_command};
        let change = serde_json::json!({
            "node_id": node, "param_id": parameter, "value_norm": value
        });
        let engine = &self.ui.state.host.as_ref().unwrap().state;
        enqueue_engine_command(engine, cmd_kind::SET_PARAM, change.to_string()).unwrap();
    }
    /// Waits for late engine reports, which come 30 times a second.
    fn settle(&mut self, step: &str) {
        let start = Instant::now();
        self.until(step, |s| {
            !s.busy()
                && !s.files.pending
                && !s.files.saving
                && start.elapsed() >= Duration::from_millis(250)
        });
    }
    /// Asks for a new patch, as the New button does. The document must still
    /// look saved, and the answer has to come from its plug-ins.
    fn leave(&mut self, step: &str) {
        self.settle(step);
        self.ui.update(|s, _| {
            assert!(!s.editor.dirty, "{step}: already marked as edited");
            s.request_document(None);
            assert!(s.session.capturing, "{step}: the plug-ins were not read");
        });
        self.until(step, |s| !s.busy());
    }
    /// Opens a preset whose channels need a review, and sets Voice's own bypass
    /// while that dialog is open. The app is not told, so confirming has to find
    /// the edit and offer to save it. `heard` proves that the engine took it.
    /// Returns the state that was found.
    fn edit_behind_review(
        &mut self,
        preset: &str,
        node: &str,
        (bypass, value): (u32, f64),
        heard: f32,
    ) -> String {
        let source = self.ui.state.files.current.clone();
        self.ui
            .update(|s, _| s.request_document(Some(preset.into())));
        self.until("review the channels", |s| {
            s.dialog == Dialog::MatchChannels && !s.busy()
        });
        // Take the input that is not preselected: channels that were worked out
        // again later would not pass for the reviewed ones.
        let input = |s: &State| {
            let plan = s.session.start.as_ref().unwrap().plan.as_ref();
            plan.unwrap().rows()[0].selected
        };
        assert_eq!(input(&self.ui.state), Some(0));
        self.click("channel-0-1");
        assert_eq!(input(&self.ui.state), Some(1));

        self.change_in_engine(node, bypass, value);
        self.ratio("edit behind the review", heard);
        self.settle("edit behind the review");
        let s = &self.ui.state;
        assert!(s.dialog == Dialog::MatchChannels && !s.editor.dirty);
        self.click("channels-apply");
        self.until("check before replacing", |s| !s.busy());
        let s = &self.ui.state;
        assert_eq!(s.dialog, Dialog::Discard);
        assert!(s.running() && s.editor.dirty && s.files.current == source);
        state_of(&s.editor.graph, node)
    }
    /// Saves the current frame for visual review, drawn by Rune's CPU painter
    /// without a window or GPU. Waits until the plug-in has described every
    /// control on its card, and fails if one of them is not on screen.
    fn picture(&mut self, node: &str, size: (f32, f32), file: &Path) {
        use rune::render::{
            cpu_boot::{CpuPainter, Scene, Target},
            write_png,
        };
        fn card(s: &State, node: &str) -> Vec<(usize, u32)> {
            let view = crate::pages::View::new(s.editor.graph.node(node).unwrap(), &s.params);
            let slots = view.grid().iter().enumerate();
            slots
                .filter_map(|(slot, id)| Some((slot, (*id)?)))
                .collect()
        }
        self.until("controls on the card", |s| {
            let shown = card(s, node);
            !s.busy()
                && !shown.is_empty()
                && shown.iter().all(|&(_, id)| {
                    s.params
                        .param(node, id)
                        .is_some_and(|p| p.detail == Detail::Ready && p.text().is_some())
                })
                && s.params
                    .for_node(node)
                    .iter()
                    .all(|p| p.detail != Detail::Loading)
        });
        self.ui.settle_all();
        self.ui.frame(0.016);
        for (slot, id) in card(&self.ui.state, node) {
            let knob = format!("knob-{node}-{slot}-{id}");
            assert!(self.ui.find(&knob).is_some(), "{knob} is not on screen");
        }

        let (w, h) = (size.0 as u32, size.1 as u32);
        let rt = &mut self.ui;
        let mut painter = CpuPainter::new(2);
        painter.fill_masks(&mut rt.text.atlas);
        let scene = Scene::new(
            &rt.instances,
            &rt.text.atlas,
            &rt.images,
            (w, h),
            rt.clear_color(),
        )
        .fade_stops(rt.fade_stops())
        .spatial_nodes(rt.spatial_nodes());
        let mut pixels = vec![0u8; w as usize * h as usize * 4];
        painter
            .paint(&scene, &mut Target::new(&mut pixels, w, h))
            .expect("the CPU painter cannot draw this frame");
        // The painter writes BGRA, a PNG holds RGBA.
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        write_png(file, w, h, &pixels).unwrap();
    }
}

/// The metered output peak as a fraction of the input peak.
fn output_ratio(s: &State) -> Option<f32> {
    let input = s.levels.master(Direction::Input)?;
    let output = s.levels.master(Direction::Output)?;
    (input.peak > 0.001).then_some(output.peak / input.peak)
}

fn control<'a>(s: &'a State, node: &str, name: &str) -> Option<&'a Param> {
    s.params.for_node(node).iter().find(|p| p.name == name)
}

fn state_of(graph: &Graph, node: &str) -> String {
    let state = graph.node(node).unwrap().metadata("state");
    state.unwrap().as_str().unwrap().to_owned()
}

/// Each plug-in's switches and the values of the controls on its card, for a
/// failure message.
fn effects(s: &State) -> String {
    s.editor
        .graph
        .nodes
        .iter()
        .filter(|n| n.kind == Kind::Plugin)
        .map(|n| {
            let controls: Vec<String> = crate::pages::visible(n, &s.params)
                .into_iter()
                .filter_map(|id| s.params.param(&n.id, id))
                .map(|p| format!("{} {:.4}", p.name, p.value))
                .collect();
            format!(
                "; {} (bypassed {}, muted {}): {}",
                n.name,
                n.bypassed,
                n.muted,
                controls.join(", ")
            )
        })
        .collect()
}

/// Leaves a preset as it looks after a portable update went into a new folder:
/// the path of the included effect no longer exists, and only its marker still
/// identifies it. Returns that path. Refuses a file outside the test's profile.
fn lose_install(preset: &Path, profile: &Path, node: &str) -> String {
    let real = |path: &Path| path.canonicalize().unwrap();
    assert!(
        real(preset).starts_with(real(profile)),
        "{} is not in the test profile",
        preset.display()
    );
    let mut doc: serde_json::Value =
        serde_json::from_slice(&std::fs::read(preset).unwrap()).unwrap();
    let nodes = doc["nodes"].as_array_mut().unwrap();
    let effect = nodes.iter_mut().find(|n| n["id"] == node).unwrap();
    assert_eq!(effect["patchtray_effect"], "voice-v1");
    let current = PathBuf::from(effect["path"].as_str().unwrap());
    let old = profile
        .join("previous install")
        .join(current.file_name().unwrap());
    assert!(current.is_file() && !old.exists());
    let old = old.to_str().unwrap().to_owned();
    effect["path"] = old.as_str().into();
    std::fs::write(preset, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    old
}

/// Opens the app on a profile of its own, plays the microphone through the
/// fixture speakers and inserts the test gain at half level. Returns its ID.
fn start_session() -> (TestApp, String) {
    let turn = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let path = PathBuf::from(
        std::env::var_os("PATCHTRAY_TEST_GAIN_VST3").expect("run verify.ps1 -Check Session"),
    );
    assert!(path.is_absolute() && path.is_file());
    assert_eq!(path.file_name().unwrap(), "PatchTrayTestGain.vst3");
    let profile = tempfile::tempdir().unwrap();
    let (notify, signal) = mpsc::sync_channel(1);
    let host = Host::open(
        Profile::isolated(profile.path()),
        Arc::new(move || {
            let _ = notify.try_send(());
        }),
    )
    .unwrap();
    let app = App::new(AppSpec {
        poll: Some(State::poll),
        on_key: Some(State::key_down),
        ..AppSpec::new(
            "PatchTray audio integration",
            SIZE,
            State::default,
            crate::ui::view,
        )
    });
    let handle = app.handle();
    let ui = app
        .init(move || {
            let mut s = State {
                host: Some(host),
                handle: Some(handle.into()),
                ready: true,
                ..State::default()
            };
            let local = s.host.as_ref().unwrap().profile.local.clone();
            s.keep_copies_in(&local);
            s.picker.scanning = true;
            s.files.plugins.push(Plugin {
                name: "PatchTray Test Gain".into(),
                vendor: None,
                path: path.to_str().unwrap().to_owned(),
            });
            s.sync_graph();
            s.open(Dialog::Devices);
            s
        })
        .on_key_capture(State::key_first)
        .headless_runtime(SIZE, Env::new(true, 1.));
    let mut rig = TestApp {
        ui,
        signal,
        profile,
        _turn: turn,
    };
    rig.until("test catalog", |s| !s.picker.scanning);
    assert_eq!(rig.ui.state.picker.inputs().len(), 1);
    rig.click("input-0");
    rig.choose_output("Fixture Speakers");
    rig.click("choose-start");
    assert_eq!(rig.ui.state.dialog, Dialog::Start);
    assert!(!rig.ui.state.running());
    rig.click("start-monitor");
    rig.until("first callback", |s| {
        s.running() && !s.busy() && s.levels.stats().is_some()
    });
    assert_eq!(rig.ui.state.session.rate, 48_000);
    assert_eq!(rig.ui.state.session.buffer, 256);
    assert!(rig.ui.state.session.output_gain < 0.);
    rig.master_unity();
    rig.ratio("direct pass-through", 1.);

    rig.click("plugin-0");
    let id = effect_id(&rig.ui);
    rig.until("insert effect", |s| {
        s.running() && !s.busy() && !s.session.changed
    });
    rig.parameter(&id, "Gain", 0.25);
    rig.ratio("plug-in gain 0.5", 0.5);
    (rig, id)
}

/// Checks bypass and the master level, saves the patch as `NAME` with the gain
/// at 0.25, then turns the live gain to 0.75. Returns the saved document.
fn save_rehearsal(rig: &mut TestApp, id: &str) -> Graph {
    let key = format!("bypass-{id}");
    rig.click(&key);
    rig.ratio("bypass", 1.);
    rig.click(&key);
    rig.ratio("restore gain after bypass", 0.5);
    rig.ui.update(|s, _| s.gain(false, -6.));
    rig.ratio("combined gain", 0.5 * 10f32.powf(-6. / 20.));
    rig.master_unity();

    rig.click("save");
    assert_eq!(rig.ui.state.dialog, Dialog::Save);
    rig.ui
        .update(|s, _| s.files.name = rune::TextEdit::new(NAME));
    rig.click("submit-name");
    rig.until("capture and save", |s| {
        !s.files.pending && !s.editor.dirty && s.files.current.as_deref() == Some(NAME)
    });
    let saved = storage::load(&rig.host().state.presets_dir, NAME).unwrap();
    let doc = Graph::from_json(&saved).unwrap();
    assert!(doc
        .node(id)
        .unwrap()
        .metadata("state")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|s| !s.is_empty()));

    // Change the live instance to prove that the saved value really comes
    // from the file. Replacing the patch also tears down the previous graph.
    rig.parameter(id, "Gain", 0.75);
    rig.ratio("gain before replacement", 1.5);
    doc
}

#[test]
#[ignore = "requires the in-memory audio backend and the local TestGain VST3"]
fn native_signal_roundtrip() {
    let (mut rig, id) = start_session();
    let settings_path = rig.host().profile.settings_path();
    let presets = rig.host().state.presets_dir.clone();
    let doc = save_rehearsal(&mut rig, &id);
    rig.ui.update(|s, _| s.replace_document(None));
    rig.until("empty document", |s| {
        !s.busy() && s.files.current.is_none() && s.editor.graph.node(&id).is_none()
    });
    rig.ratio("nothing is connected", 0.);
    rig.ui.update(|s, _| s.load_preset(NAME.into()));
    rig.until("load saved document", |s| {
        !s.files.pending && !s.busy() && s.files.current.as_deref() == Some(NAME)
    });
    rig.ratio("restored plug-in state", 0.5);
    rig.click("run");
    rig.until("stop", |s| s.session.status == Status::Stopped && !s.busy());
    assert!(!rig.ui.state.running());
    rig.click("run");
    rig.ratio("restart saved route", 0.5);
    rig.stop("stop after restart");

    // Reuse the saved plug-in while crossing separate device clocks. The
    // cable is the primary destination. Its end cannot be opened as one
    // duplex device with the mic, even though the sample rates are equal.
    rig.click("devices");
    rig.choose_output("Fixture Cable");
    rig.click("choose-start");
    if rig.ui.state.dialog == Dialog::MatchChannels {
        rig.click("channels-apply");
    }
    assert_eq!(rig.ui.state.dialog, Dialog::Start);
    rig.click("start-monitor");
    rig.until("independent route", |s| s.running() && !s.busy());
    assert!(rig.ui.state.session.output_gain < 0.);
    rig.master_unity();
    rig.ratio("saved plug-in to cable", 0.5);
    rig.click("headphones");
    assert_eq!(rig.ui.state.headphone_choices().len(), 1);
    rig.click("phones-0");
    rig.click("phones-start");
    rig.play_copy(false);
    assert_eq!(rig.ui.state.headphones.gain, -24.);
    rig.click("phones-mute");
    rig.play_copy(true);
    rig.ratio("monitor mute must not mute the cable", 0.5);
    rig.click("phones-mute");
    focus(&mut rig.ui, "phones-level");
    for _ in 0..4 {
        stroke(&mut rig.ui, Key::PageUp, false);
        // A level rises by 3 dB in a tenth of a second at most.
        rig.ui.frame(0.1);
    }
    assert_eq!(rig.ui.state.headphones.gain, -12.);
    rig.play_copy(false);
    rig.click("phones-stop");
    rig.until("stop monitor", |s| {
        !s.headphones.active() && !s.headphones.pending()
    });
    rig.click("phones-close");
    rig.ratio("stopping the copy must not stop the cable", 0.5);
    rig.stop("stop cable");
    check_sinks();
    // Validate the actual bytes written by the native app, including the
    // state of a hosted plug-in. Never use a real profile as a test input.
    if let Some(out) = std::env::var_os("PATCHTRAY_TEST_DOCUMENTS") {
        let out = PathBuf::from(out);
        std::fs::copy(settings_path, out.join("settings.json")).unwrap();
        std::fs::copy(
            crate::presets::preset_path(&presets, NAME),
            out.join("preset.json"),
        )
        .unwrap();
    }

    // A clean installation already has an effect. Discover it from the
    // package, add it using the actual library button and exercise the
    // parameters through the same path as the card.
    rig.ui.update(|s, _| {
        s.replace_document(None);
        crate::library::voice::include(&mut s.files.plugins);
        s.files.index = Default::default();
    });
    rig.until("new document for Voice", |s| {
        s.files.current.is_none() && !s.busy()
    });
    assert_eq!(rig.ui.state.files.plugins[0].name, "PatchTray Voice");
    let companion = rig.ui.state.files.plugins[0].path.clone();
    rig.click("plugin-0");
    let id = effect_id(&rig.ui);
    rig.click("run");
    rig.until("load PatchTray Voice", |s| {
        s.running()
            && !s.busy()
            && ["Low cut", "Gate", "Compress", "Presence", "Mix", "Output"]
                .iter()
                .all(|name| s.params.for_node(&id).iter().any(|p| p.name == *name))
    });
    rig.check_voice_timing(&id);
    rig.master_unity();
    if let Some(out) = std::env::var_os("PATCHTRAY_TEST_DOCUMENTS") {
        // The factory settings, before the checks below change them.
        rig.picture(&id, SIZE, &PathBuf::from(out).join("voice.png"));
    }
    // With a dry mix the output trim is independent of filter history.
    rig.parameter(&id, "Mix", 0.);
    rig.parameter(&id, "Output", 0.6); // -6 dB on a -24 to +6 dB scale
    let gain = 10f32.powf(-6. / 20.);
    rig.ratio("Voice output trim", gain);
    let key = format!("bypass-{id}");
    rig.click(&key);
    rig.ratio("Voice bypass", 1.);
    rig.click(&key);
    rig.ratio("Voice resumes", gain);

    // A request belongs in the preset even when saved before applying the live change.
    if env!("PATCHTRAY_VOICE_AI") == "ON" {
        rig.parameter(&id, "AI noise reduction", 0.);
        assert_eq!(rig.ui.state.session.plugin_latency, 1440);
    }
    rig.ui.update(|s, _| s.save_as(NAME.into(), true));
    rig.until("save Voice", |s| {
        !s.files.pending && s.files.current.as_deref() == Some(NAME)
    });
    rig.settle("Voice switch confirmation");
    assert!(
        !rig.ui.state.editor.dirty,
        "a saved opt-out must stay saved"
    );
    let saved = Graph::from_json(&storage::load(&presets, NAME).unwrap()).unwrap();
    let voice = saved.node(&id).unwrap();
    assert_eq!(voice.metadata("patchtray_effect").unwrap(), "voice-v1");
    assert!(voice
        .metadata("state")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|s| !s.is_empty()));
    rig.parameter(&id, "Output", 0.8);
    rig.ratio("Voice unity", 1.);
    rig.ui.update(|s, _| s.replace_document(None));
    rig.until("unload Voice", |s| {
        !s.busy() && s.files.current.is_none() && s.editor.graph.node(&id).is_none()
    });
    rig.ui.update(|s, _| s.load_preset(NAME.into()));
    rig.until("restore Voice", |s| {
        !s.files.pending && !s.busy() && s.files.current.as_deref() == Some(NAME)
    });
    rig.ratio("Voice restored settings", gain);
    if env!("PATCHTRAY_VOICE_AI") == "ON" {
        rig.until("Voice remembers opt-out", |s| {
            s.session.plugin_latency == 0
                && s.session.latencies.get(&id) == Some(&0)
                && control(s, &id, "AI noise reduction").is_some_and(|p| p.value == 0.)
        });
    }

    // The same preset after the app has moved. Silence without the effect first,
    // so that an old meter reading cannot pass for the restored trim.
    let saved_path = || {
        let saved = Graph::from_json(&storage::load(&presets, NAME).unwrap()).unwrap();
        saved.node(&id).unwrap().path.clone()
    };
    rig.ui.update(|s, _| s.replace_document(None));
    rig.until("unload Voice before the move", |s| {
        !s.busy() && s.files.current.is_none() && s.editor.graph.node(&id).is_none()
    });
    rig.ratio("no Voice", 0.);
    let preset = crate::presets::preset_path(&presets, NAME);
    let old = lose_install(&preset, rig.profile.path(), &id);
    assert_eq!(saved_path(), old);
    rig.ui.update(|s, _| s.load_preset(NAME.into()));
    rig.until("load Voice from its new folder", |s| {
        !s.files.pending && !s.busy() && s.files.current.as_deref() == Some(NAME)
    });
    let s = &rig.ui.state;
    for graph in [Some(&s.editor.graph), s.session.committed.as_ref()] {
        assert_eq!(graph.unwrap().node(&id).unwrap().path, companion);
    }
    assert!(rig.loaded_from(&id, &companion));
    assert!(!rig.loaded_from(&id, &old));
    rig.ratio("moved Voice keeps its settings", gain);
    // Loading must not rewrite the file. The next save records the new folder.
    assert_eq!(saved_path(), old);
    rig.ui.update(|s, _| s.save_as(NAME.into(), true));
    rig.until("save moved Voice", |s| {
        !s.files.pending && !s.editor.dirty && s.files.current.as_deref() == Some(NAME)
    });
    assert_eq!(saved_path(), companion);
    rig.stop("final shutdown");
    if let Some(out) = std::env::var_os("PATCHTRAY_TEST_DOCUMENTS") {
        std::fs::copy(
            crate::presets::preset_path(&presets, NAME),
            PathBuf::from(out).join("voice.json"),
        )
        .unwrap();
    }

    // Leaving a stopped document reads its plug-ins again. Nothing changed
    // since the last save, so there is nothing to ask.
    let file = std::fs::read(&preset).unwrap();
    let stored = || {
        let saved = Graph::from_json(&storage::load(&presets, NAME).unwrap()).unwrap();
        state_of(&saved, &id)
    };
    let clean = stored();
    rig.leave("leave saved Voice");
    let s = &rig.ui.state;
    assert_eq!(s.dialog, Dialog::None);
    assert!(s.files.current.is_none() && s.editor.graph.node(&id).is_none());
    assert_eq!(std::fs::read(&preset).unwrap(), file);

    // The preserved file restores the same plug-in.
    rig.ui.update(|s, _| s.load_preset(NAME.into()));
    rig.until("reopen Voice", |s| {
        !s.files.pending && !s.busy() && s.files.current.as_deref() == Some(NAME)
    });
    rig.click("run");
    rig.until("restart Voice", |s| {
        s.running() && !s.busy() && s.params.phase(&id) == Phase::Ready
    });
    rig.click("run");
    rig.until("stop reopened Voice", |s| {
        s.session.status == Status::Stopped && !s.busy()
    });
    assert_eq!(rig.captured(&id, &companion), Some(clean.clone()));

    // Now change something the engine does not report. Voice's own bypass
    // switch stands in for a sample or model chosen in a vendor's window: it is
    // part of the saved state, but without an open window the engine follows
    // only curated controls and those on the card.
    let params = rig.ui.state.params.for_node(&id);
    let bypass = params.iter().find(|p| p.name == "Bypass").unwrap();
    assert!(!bypass.curated && bypass.value == 0.);
    let bypass = bypass.id;
    rig.change_in_engine(&id, bypass, 1.);
    rig.leave("leave edited Voice");
    let s = &rig.ui.state;
    assert_eq!(s.dialog, Dialog::Discard);
    assert_eq!(s.files.current.as_deref(), Some(NAME));
    assert!(s.editor.dirty);
    let edited = state_of(&s.editor.graph, &id);
    assert_ne!(edited, clean);
    assert_eq!(state_of(s.editor.saved(), &id), clean);
    assert_eq!(rig.captured(&id, &companion).as_ref(), Some(&edited));
    assert_eq!(std::fs::read(&preset).unwrap(), file);

    // "Save first" keeps the edit that was found, then leaves.
    rig.click("save-changes");
    rig.until("save the found edit and leave", |s| {
        !s.files.pending && !s.busy() && s.files.current.is_none()
    });
    let s = &rig.ui.state;
    assert_eq!(s.dialog, Dialog::None);
    assert!(s.editor.graph.node(&id).is_none());
    assert_eq!(stored(), edited);

    // The same kind of edit while another patch waits for its channels: the
    // test gain, from an interface where it used channels 3 and up.
    let mut incoming = doc.clone();
    for binding in incoming.nodes.iter_mut().filter_map(|n| n.binding.as_mut()) {
        binding.channels.iter_mut().for_each(|c| *c += 2);
    }
    let incoming = incoming.to_json();
    rig.ui.update(|s, _| s.load_preset(NAME.into()));
    rig.until("reopen edited Voice", |s| {
        !s.files.pending && !s.busy() && s.files.current.as_deref() == Some(NAME)
    });
    rig.click("run");
    rig.until("run edited Voice", |s| {
        s.running() && !s.busy() && s.params.phase(&id) == Phase::Ready
    });
    rig.master_unity();
    rig.ratio("Voice bypassed by its saved state", 1.);

    // Save first. Here the other patch replaced the open one on disk, as a
    // synced folder would. The save takes that file only once this is agreed.
    // What continues then is the saved Voice, not the old review.
    storage::save(&presets, NAME, &incoming, true).unwrap();
    let file = std::fs::read(&preset).unwrap();
    let found = rig.edit_behind_review(NAME, &id, (bypass, 0.), gain);
    assert_eq!(found, clean);
    assert_eq!(std::fs::read(&preset).unwrap(), file);
    let before = rig.ui.state.editor.revision;
    rig.click("save-changes");
    rig.until("ask before replacing the synced file", |s| {
        s.dialog == Dialog::Overwrite && !s.files.pending && !s.busy()
    });
    let s = &rig.ui.state;
    let held = s.files.held_save.as_ref().unwrap();
    assert_eq!(held.conflict, storage::Conflict::Changed);
    assert!(s.running() && s.editor.dirty && s.editor.revision == before);
    assert_eq!(s.files.current.as_deref(), Some(NAME));
    assert_eq!(std::fs::read(&preset).unwrap(), file);
    rig.click("overwrite");
    rig.until("save Voice and continue", |s| {
        s.editor.revision > before && !s.files.pending && !s.busy()
    });
    let s = &rig.ui.state;
    assert_eq!(s.dialog, Dialog::None);
    assert!(s.running() && !s.editor.dirty);
    assert_eq!(s.files.current.as_deref(), Some(NAME));
    assert_eq!(state_of(&s.editor.graph, &id), found);
    assert_eq!(stored(), found);
    assert_eq!(rig.captured(&id, &companion).as_ref(), Some(&found));
    rig.ratio("saved Voice continues", gain);

    // The same happens to a plain save. Cancel keeps both versions: the file
    // as it is, and the patch as an unsaved one.
    storage::save(&presets, NAME, &incoming, true).unwrap();
    assert!(!rig.ui.state.editor.dirty);
    for answer in ["cancel", "overwrite"] {
        rig.click("save");
        rig.until("ask again before replacing the file", |s| {
            s.dialog == Dialog::Overwrite && !s.files.pending && !s.busy()
        });
        assert_eq!(std::fs::read(&preset).unwrap(), file);
        rig.click(answer);
        rig.until(answer, |s| {
            s.dialog == Dialog::None && !s.files.pending && !s.busy()
        });
        let s = &rig.ui.state;
        let cancelled = answer == "cancel";
        assert_eq!(s.editor.dirty, cancelled);
        assert_eq!(std::fs::read(&preset).unwrap() == file, cancelled);
        assert!(s.running() && s.files.current.as_deref() == Some(NAME));
    }
    assert_eq!(stored(), found);

    // Discard, with a different preset as the destination, in a file next to Voice.
    const OTHER: &str = "Studio interface";
    storage::save(&presets, OTHER, &incoming, false).unwrap();
    let other = crate::presets::preset_path(&presets, OTHER);
    let file = std::fs::read(&other).unwrap();
    let found = rig.edit_behind_review(OTHER, &id, (bypass, 1.), 1.);
    assert_eq!(found, edited);
    let before = rig.ui.state.editor.revision;
    rig.click("discard");
    rig.until("open the reviewed patch", |s| {
        s.editor.revision > before && s.running() && !s.busy()
    });
    let s = &rig.ui.state;
    assert_eq!(s.dialog, Dialog::None);
    assert_eq!(s.files.current.as_deref(), Some(OTHER));
    assert!(s.editor.graph.node(&id).is_none());
    for graph in [Some(&s.editor.graph), s.session.committed.as_ref()] {
        let nodes = &graph.unwrap().nodes;
        let binding = |kind: Kind| {
            let node = nodes.iter().find(|n| n.kind == kind);
            node.unwrap().binding.clone()
        };
        assert_eq!(binding(Kind::Input), Some(DeviceBinding::mono(1)));
        assert_eq!(binding(Kind::Output), Some(DeviceBinding::stereo([0, 1])));
    }
    // The new channels are an edit. The file changes only when it is saved.
    assert!(s.editor.dirty);
    assert_eq!(std::fs::read(&other).unwrap(), file);
    rig.ratio("reviewed patch with its own gain", 0.5);

    // Once it is saved, both are in the list, and Voice is as it was.
    rig.save();
    rig.until("list both presets", |s| {
        !s.editor.dirty && s.files.presets == [NAME, OTHER]
    });
    assert_ne!(std::fs::read(&other).unwrap(), file);
    assert_eq!(stored(), clean);
    rig.stop("last shutdown");
}

/// The loudest sample that an output device received in about 85 ms.
#[derive(Debug, serde::Deserialize)]
struct Block {
    run: u64,
    sink: String,
    unix_ms: u64,
    peak_l: f64,
    peak_r: f64,
}

/// What the output devices received. Each adds its part when it stops.
fn sink_trace() -> Vec<Block> {
    let trace = std::fs::read_to_string(
        std::env::var_os("PATCHTRAY_TEST_SINK_TRACE").expect("run verify.ps1 -Check Session"),
    )
    .unwrap();
    trace
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// Now, on the clock of the sink trace.
fn unix_ms() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    now.as_millis() as u64
}

fn check_sinks() {
    let blocks = sink_trace();
    let peaks = |name: &str| -> Vec<[f64; 2]> {
        let run = blocks
            .iter()
            .filter(|b| b.sink == name)
            .map(|b| b.run)
            .max()
            .expect("output never opened");
        blocks
            .iter()
            .filter(|b| b.run == run)
            .map(|b| [b.peak_l, b.peak_r])
            .collect()
    };
    let cable = peaks("cable");
    let monitor = peaks("speakers");
    let near = |p: &[f64; 2], target: f64| {
        p.iter()
            .all(|v| (v - target).abs() < (target * 0.025).max(0.00001))
    };
    // Compare samples delivered to both devices, independently of UI meters.
    // Avoid assumptions about the exact block in which a command arrived.
    let matches = |p: &[[f64; 2]], target| p.iter().filter(|v| near(v, target)).count();
    let expected = 0.25 * 0.5;
    assert!(matches(&cable, expected) >= 12, "cable: {cable:?}");
    // Require normal cable samples *during* the muted monitor interval.
    // First/last blocks can be silent during start and stop ramps.
    let monitor_run = blocks
        .iter()
        .filter(|b| b.sink == "speakers")
        .map(|b| b.run)
        .max()
        .unwrap();
    let simultaneous = blocks
        .iter()
        .filter(|b| {
            b.run == monitor_run
                && near(&[b.peak_l, b.peak_r], 0.)
                && blocks.iter().any(|m| {
                    m.sink == "cable"
                        && b.unix_ms.abs_diff(m.unix_ms) <= 65
                        && near(&[m.peak_l, m.peak_r], expected)
                })
        })
        .count();
    assert!(
        simultaneous >= 3,
        "no independent mute interval: {monitor:?}, cable: {cable:?}"
    );
    let mut rest = monitor.as_slice();
    for level in [
        expected * 10f64.powf(-24. / 20.),
        0.,
        expected * 10f64.powf(-12. / 20.),
    ] {
        let pos = rest
            .windows(3)
            .position(|w| matches(w, level) == w.len())
            .unwrap_or_else(|| panic!("no stereo monitor interval at {level}: {monitor:?}"));
        rest = &rest[pos + 3..];
    }
}

#[test]
#[ignore = "requires the in-memory audio backend and the local TestGain VST3"]
fn review_disk_discard_race() {
    let (mut rig, id) = start_session();
    save_rehearsal(&mut rig, &id);
    let preset = crate::presets::preset_path(&rig.host().state.presets_dir, NAME);
    let file = std::fs::read(&preset).unwrap();

    // Choose Discard, then turn the gain while the preset is being read. The
    // result of that read waits for the next frame, so the order is certain.
    rig.settle("before discard");
    rig.ui.update(|s, _| {
        s.request_document(Some(NAME.into()));
        assert_eq!(s.dialog, Dialog::Discard);
        let name = s.after_discard.take();
        s.replace_document(name);
        assert!(s.files.pending);
        let before = (s.editor.revision, s.editor.plugin_revision);
        let knob = control(s, &id, "Gain").unwrap().id;
        s.adjust(&id, knob, 0.85);
        let after = (s.editor.revision, s.editor.plugin_revision);
        assert_eq!(before.0, after.0);
        assert!(before.1 < after.1);
    });
    rig.until("preset read completed", |s| !s.files.pending && !s.busy());
    rig.settle("after replacement");
    assert_eq!(
        (rig.ui.state.dialog, rig.ui.state.editor.dirty),
        (Dialog::Discard, true),
        "must not silently discard a new parameter edit"
    );

    // The new edit is on screen, in the audio and still unsaved, both behind
    // the question and after Cancel.
    let gain = |s: &State, value: f64| {
        control(s, &id, "Gain").is_some_and(|p| (p.value - value).abs() < 0.0001)
    };
    let kept = |rig: &mut TestApp, step: &str| {
        rig.ratio(step, 1.7);
        let s = &rig.ui.state;
        assert!(gain(s, 0.85) && s.editor.dirty, "{step}");
        assert_eq!(s.files.current.as_deref(), Some(NAME));
        assert_eq!(std::fs::read(&preset).unwrap(), file);
    };
    kept(&mut rig, "new edit behind the question");
    rig.click("cancel");
    rig.settle("cancel the replacement");
    assert_eq!(rig.ui.state.dialog, Dialog::None);
    kept(&mut rig, "new edit after Cancel");

    // The earlier Discard no longer counts, so leaving asks again. This time
    // nothing changes afterwards, and the saved settings return.
    rig.ui.update(|s, _| s.request_document(Some(NAME.into())));
    assert_eq!(rig.ui.state.dialog, Dialog::Discard);
    rig.click("discard");
    rig.until("discard the new edit", |s| {
        !s.files.pending && !s.busy() && !s.editor.dirty && gain(s, 0.25)
    });
    assert_eq!(rig.ui.state.dialog, Dialog::None);
    rig.ratio("audio now matches saved level", 0.5);
    assert_eq!(std::fs::read(&preset).unwrap(), file);
    rig.stop("end session");
}

/// Stop can come while the next patch loads. The unsaved edit must then reach
/// the file, or PatchTray must say that it cannot and leave the file alone.
#[test]
#[ignore = "requires the in-memory audio backend and the local TestGain VST3"]
fn cancelled_swap_never_saves_old_settings() {
    let (mut rig, id) = start_session();
    save_rehearsal(&mut rig, &id);
    let preset = crate::presets::preset_path(&rig.host().state.presets_dir, NAME);

    // The engine was not told of the swap, so its plug-in still has the edit.
    let path = rig.ui.state.editor.graph.node(&id).unwrap().path.clone();
    let edit = rig.captured(&id, &path).unwrap();
    assert_ne!(rig.stored(&id), edit);
    rig.cancel_swap(false);
    rig.save();
    rig.replay_saved(&id, &edit, 1.5);

    // From here on it has loaded the preset: the same plug-in under the same ID,
    // but with the settings in the file. Those must not pass for the edit.
    // Returns the revisions that were discarded. Audio is stopped after it.
    let save_after_swap = |rig: &mut TestApp, id: &str, edit: &str, ratio: f32| {
        assert_ne!(rig.stored(id), edit);
        let file = std::fs::read(&preset).unwrap();
        let discarded = rig.cancel_swap(true);
        rig.save();
        if rig.ui.state.dialog == Dialog::PartialSave {
            let unsaved = |rig: &TestApp| {
                assert!(rig.ui.state.editor.dirty);
                assert_eq!(std::fs::read(&preset).unwrap(), file);
            };
            assert!(rig.ui.state.error, "no reason was given");
            unsaved(rig);
            press(&mut rig.ui, "cancel");
            rig.settle("cancel the save");
            assert_eq!(rig.ui.state.dialog, Dialog::None);
            unsaved(rig);
        } else {
            // Also right, if the edit was read before the swap.
            rig.replay_saved(id, edit, ratio);
            rig.stop("stop the saved edit");
        }
        discarded
    };
    rig.parameter(&id, "Gain", 0.25);
    rig.ratio("edit before the second swap", 0.5);
    let edit = rig.captured(&id, &path).unwrap();
    save_after_swap(&mut rig, &id, &edit, 0.5);

    // The same with an edit that the app is not told of, as when a sample is
    // chosen in a vendor's window. Voice's own bypass switch stands in for it
    // here too: the engine reports it only while the plug-in's window is open.
    rig.ui.update(|s, _| {
        s.replace_document(None);
        crate::library::voice::include(&mut s.files.plugins);
        s.files.index = Default::default();
    });
    rig.until("new patch for Voice", |s| {
        s.files.current.is_none() && !s.busy()
    });
    assert_eq!(rig.ui.state.files.plugins[0].name, "PatchTray Voice");
    rig.click("plugin-0");
    let id = effect_id(&rig.ui);
    rig.click("run");
    rig.until("load Voice", |s| {
        s.running() && !s.busy() && s.params.phase(&id) == Phase::Ready
    });
    rig.master_unity();
    rig.parameter(&id, "Mix", 0.);
    rig.parameter(&id, "Output", 0.6); // -6 dB on a -24 to +6 dB scale
    let trim = 10f32.powf(-6. / 20.);
    rig.ratio("Voice output trim", trim);
    rig.ui.update(|s, _| s.save_as(NAME.into(), true));
    rig.until("save Voice", |s| {
        !s.files.pending && !s.editor.dirty && s.files.current.as_deref() == Some(NAME)
    });
    rig.stop("stop saved Voice");
    // Opened from the file, it has no other edit that would have to be read.
    let clean = rig.stored(&id);
    rig.replay_saved(&id, &clean, trim);

    // Only this makes the patch unsaved, so nothing asks the plug-in.
    rig.ui.update(|s, _| {
        assert!(!s.editor.dirty);
        s.select(&id, false);
        s.rename_node();
        s.files.name = rune::TextEdit::new("Lead vocal");
        s.finish_rename();
        assert!(s.editor.dirty && s.dialog == Dialog::None);
    });
    let s = &rig.ui.state;
    let known = (s.editor.revision, s.editor.plugin_revision);
    let bypass = control(s, &id, "Bypass").unwrap();
    assert!(!bypass.curated && bypass.value == 0.);
    let bypass = bypass.id;
    rig.change_in_engine(&id, bypass, 1.);
    rig.ratio("edit that is not reported", 1.);
    let path = rig.ui.state.editor.graph.node(&id).unwrap().path.clone();
    let edit = rig.captured(&id, &path).unwrap();
    let discarded = save_after_swap(&mut rig, &id, &edit, 1.);
    // Had the app heard of it, this would only repeat the case above.
    assert_eq!(discarded, Some(known), "the app was told of the edit");
}

/// The board does not have the last settings of a live plug-in until something reads them.
/// When Windows ends the session, that has to happen on the spot.
#[test]
#[ignore = "requires the in-memory audio backend and the local TestGain VST3"]
fn windows_closing_keeps_what_only_the_plugins_have() {
    let (mut rig, id) = start_session();
    save_rehearsal(&mut rig, &id);
    let node = rig.ui.state.editor.graph.node(&id).unwrap();
    let edit = rig.captured(&id, &node.path).unwrap();
    assert_ne!(state_of(&rig.ui.state.editor.graph, &id), edit);
    let folder = rig.host().profile.local.clone();
    rig.ui.update(|s, _| s.session_ends());

    let file = storage::load(&rig.host().state.presets_dir, NAME).unwrap();
    let file = Graph::from_json(&file).unwrap();
    let (next, live) = State::after_session_end(&folder, NAME, Some(file)).unwrap();
    assert_eq!(state_of(&next.editor.graph, &id), edit);
    assert_eq!(state_of(next.editor.saved(), &id), rig.stored(&id));
    assert!(live && next.editor.dirty);
    assert_eq!(next.files.current.as_deref(), Some(NAME));

    // Another program can keep Windows from closing, and then all goes on as before.
    rig.ratio("after a cancelled shutdown", 1.5);
    rig.save();
    let s = &rig.ui.state;
    assert!(!s.error && !s.editor.dirty, "{}", s.message);
    assert_eq!(rig.stored(&id), edit);
    assert!(State::after_session_end(&folder, NAME, None).is_none());
}

/// A blank patch takes the place of what plays. Its first cable must not send out the
/// microphone, which until then only an effect at half level was heard of.
#[test]
#[ignore = "requires the in-memory audio backend and the local TestGain VST3"]
fn a_blank_patch_is_silent_until_it_is_connected() {
    use crate::shortcuts::Command;
    let (mut rig, id) = start_session();
    let mut quiet = vec![];
    let from = unix_ms();
    for command in [Command::New, Command::ClearGraph] {
        rig.ui.update(|s, _| s.command(command));
        assert_eq!(rig.ui.state.dialog, Dialog::Discard);
        rig.click("discard");
        rig.until("blank patch", |s| {
            !s.busy() && !s.editor.dirty && s.editor.graph.nodes.len() == 2
        });
        let s = &rig.ui.state;
        assert!(s.editor.graph.node(&id).is_none() && s.running());
        assert!(s.message.contains("no input is connected"), "{}", s.message);
        rig.settle("after the switch");
        let since = unix_ms();
        rig.ratio("nothing is connected", 0.);
        rig.settle("silence");
        quiet.push(since..=unix_ms());
        if command == Command::New {
            // The level that was heard before, for the second round.
            rig.click("plugin-0");
            let id = effect_id(&rig.ui);
            rig.ui.update(|s, _| {
                s.connect("device-input-1", &id);
                assert!(!s.error, "{}", s.message);
            });
            rig.until("insert effect", |s| !s.busy() && !s.session.changed);
            rig.parameter(&id, "Gain", 0.25);
            rig.ratio("plug-in gain 0.5", 0.5);
        }
    }
    let to = unix_ms();
    // A cable that is made by hand is heard. So the output was silent, not stalled.
    rig.ui
        .update(|s, _| s.connect("device-input-1", "device-output-1"));
    rig.ratio("connected by hand", 1.);
    rig.stop("stop test");

    let mut heard = sink_trace();
    heard.retain(|b| b.sink == "speakers" && (from..=to).contains(&b.unix_ms));
    let peak = |b: &Block| b.peak_l.max(b.peak_r);
    for span in quiet {
        let mut blocks = heard.iter().filter(|b| span.contains(&b.unix_ms));
        assert!(blocks.clone().count() >= 3, "{span:?}: {heard:?}");
        assert!(blocks.all(|b| peak(b) < 0.00001), "{span:?}: {heard:?}");
    }
}

/// The engine has refused an edit, and the route from before it plays on. Its effects
/// must still be muted at once.
#[test]
#[ignore = "requires the in-memory audio backend and the local TestGain VST3"]
fn a_mute_is_heard_after_a_refused_edit() {
    let (mut rig, id) = start_session();
    let refused = |rig: &mut TestApp, toggle: bool| {
        rig.ui.update(|s, _| {
            let gone = s.host.as_ref().unwrap().profile.local.join("Gone.vst3");
            s.insert(gone.to_str().unwrap(), "Gone", true);
            assert!(s.session.pending, "{}", s.message);
            if toggle {
                // It comes with the edit, which does not come.
                s.runtime_toggle(&id, false);
            }
        });
        let deadline = Instant::now() + LIMIT;
        while rig.ui.state.busy() {
            assert!(Instant::now() < deadline, "{}", rig.ui.state.message);
            let _ = rig.signal.recv_timeout(Duration::from_millis(15));
            rig.ui.frame(0.016);
        }
        let s = &rig.ui.state;
        assert!(s.error && s.running() && s.session.changed);
        assert!(s.message.contains("still live"), "{}", s.message);
        rig.ui.update(|s, _| s.clear_notice());
    };
    refused(&mut rig, false);
    rig.ratio("the previous route", 0.5);
    for (muted, ratio) in [(true, 0.), (false, 0.5)] {
        rig.ui.update(|s, _| s.runtime_toggle(&id, false));
        assert_eq!(rig.ui.state.editor.graph.node(&id).unwrap().muted, muted);
        rig.ratio("switched after the edit", ratio);
    }
    refused(&mut rig, true);
    assert!(rig.ui.state.editor.graph.node(&id).unwrap().muted);
    rig.ratio("switched during the edit", 0.);
    rig.stop("stop test");
}

#[test]
#[ignore = "requires the in-memory audio backend and the local TestGain VST3"]
fn review_mute_then_remove() {
    let (mut rig, id) = start_session();
    rig.click("mute");
    rig.ratio("muted", 0.);
    assert!(rig.ui.state.editor.graph.node(&id).unwrap().muted);
    rig.settle("before removal");
    let from = unix_ms();
    rig.click("remove");
    rig.until("effect removed", |s| {
        s.editor.graph.node(&id).is_none() && !s.busy()
    });
    rig.settle("after removal");
    let after = output_ratio(&rig.ui.state).expect("the microphone is no longer measured");
    assert!(
        after < 0.015,
        "removing the muted effect put dry audio on the output"
    );

    // Undo brings the effect back, still muted.
    rig.click("undo");
    rig.until("effect restored", |s| {
        s.editor.graph.node(&id).is_some() && !s.busy()
    });
    rig.ui.update(|s, _| s.select(&id, false));
    rig.settle("after undo");
    assert!(rig.ui.state.editor.graph.node(&id).unwrap().muted);
    rig.ratio("muted after undo", 0.);
    let to = unix_ms();

    // Without the mute, removal joins the cables around the effect. It also
    // shows that the output was silent above, not stalled.
    rig.click("mute");
    rig.ratio("unmuted", 0.5);
    rig.click("remove");
    rig.until("unmuted effect removed", |s| {
        s.editor.graph.node(&id).is_none() && !s.busy()
    });
    rig.ratio("direct signal", 1.);
    assert!(rig.ui.state.editor.has_path());
    rig.stop("stop test");

    // The meters can miss a short burst. The speakers got every sample.
    let mut heard = sink_trace();
    heard.retain(|b| b.sink == "speakers" && (from..=to).contains(&b.unix_ms));
    assert!(
        heard.len() >= 3 && heard.iter().all(|b| b.peak_l.max(b.peak_r) < 0.00001),
        "the muted signal reached the speakers: {heard:?}"
    );
}
