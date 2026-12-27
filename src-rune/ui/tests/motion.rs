//! What makes the window draw while nobody touches it: the cables, and what the
//! engine reports.
use super::*;

/// The engine's reports in a second, as the event pump lets them through.
const REPORTS: f64 = 15.;
/// What the engine measures at its `i`th report: the peak and the average of the
/// input and of the output, and the load.
type Sound = fn(u32) -> ([f64; 4], f64);

/// The same numbers in every run, from 0 to 1.
fn chance(i: u32, salt: u32) -> f64 {
    let mut x = i.wrapping_mul(0x9E37_79B9) ^ salt.wrapping_mul(0x85EB_CA6B);
    x = (x ^ (x >> 15)).wrapping_mul(0x2C1B_3C6D);
    x = (x ^ (x >> 12)).wrapping_mul(0x297A_2D39);
    f64::from(x ^ (x >> 15)) / f64::from(u32::MAX)
}
const LOAD: f64 = 0.047;
fn silence(_: u32) -> ([f64; 4], f64) {
    ([0.; 4], LOAD)
}
/// The load of a real engine is never the same twice.
fn silence_under_load(i: u32) -> ([f64; 4], f64) {
    ([0.; 4], LOAD + 0.003 * (chance(i, 1) - 0.5))
}
/// A microphone in a quiet room, at about -72 dB.
fn quiet_room(i: u32) -> ([f64; 4], f64) {
    let at = |salt| 0.000_25 * (0.8 + 0.4 * chance(i, salt));
    ([at(2), at(3) / 4., at(2) / 2., at(3) / 8.], LOAD)
}
/// 1 kHz at -12 dB. Where the samples meet the wave moves its peak by a hair.
fn tone(i: u32) -> ([f64; 4], f64) {
    let peak = 0.2505 * (1. - 0.0007 * f64::from(i % 3));
    let average = 0.1771 * (1. + 0.0004 * (chance(i, 4) - 0.5));
    ([peak, average, peak / 2., average / 2.], LOAD)
}
/// Syllables, and a pause for breath every four seconds.
pub(in crate::ui) fn speech(i: u32) -> ([f64; 4], f64) {
    let t = f64::from(i) / REPORTS;
    let voice = if t % 4. < 3. {
        0.02 + 0.35 * (t * 7.2).sin().powi(2) * (0.7 + 0.3 * (t * 1.9).sin())
    } else {
        0.
    };
    ([voice, voice / 3., voice / 2., voice / 6.], LOAD)
}
/// One report, and whether it counts as a change.
fn hear(s: &mut State, i: u32, sound: Sound) -> bool {
    let ([peak, average, out, out_average], load) = sound(i);
    let one = |channel: u32, peak: f64, rms: f64| {
        let clipped = peak >= 1.;
        format!(r#"{{"channel":{channel},"peak":{peak},"rms":{rms},"clipped":{clipped}}}"#)
    };
    let levels = format!(
        r#"{{"generation":2,"inputs":[{}],"outputs":[{},{}]}}"#,
        one(0, peak, average),
        one(0, out, out_average),
        one(1, out, out_average)
    );
    let calls = 300 + 6 * u64::from(i);
    let stats = format!(
        r#"{{"cpu_load":{load},"peak_load":0.11,"headroom_us":1200,"xrun_count":0,"device_xrun_count":0,"dsp_xrun_count":0,"callback_count":{calls},"xrun":false}}"#
    );
    // Both, as one drain of the engine's events does.
    s.levels.ingest(18, &levels) | s.levels.ingest(3, &stats)
}
/// How often the window draws in ten seconds, as a host drives it: at every wake
/// it asked for, and at every report that counts as a change. `see` gets each
/// of these frames.
pub(in crate::ui) fn ten_seconds(
    rt: &mut Runtime<State>,
    sound: Option<Sound>,
    mut see: impl FnMut(&Runtime<State>),
) -> usize {
    let (mut last, mut i, mut count) = (0., 0, 0);
    loop {
        let wake = rt.next_wake().map(|wake| last + wake.as_secs_f64());
        let due = sound.map(|_| f64::from(i + 1) / REPORTS);
        let next = wake.unwrap_or(f64::MAX).min(due.unwrap_or(f64::MAX));
        if next > 10. + 1e-6 {
            return count;
        }
        let mut draw = wake.is_some_and(|wake| wake <= next + 1e-9);
        if let Some(sound) = sound.filter(|_| due.is_some_and(|due| due <= next + 1e-9)) {
            i += 1;
            rt.update_if(|s, _| {
                let changed = hear(s, i, sound);
                draw |= changed;
                changed
            });
        }
        if draw {
            rt.frame((next - last).max(0.));
            last = next;
            count += 1;
            see(rt);
        }
    }
}
/// Past the longest fall of a meter: its line rests for 1.2 s and takes 6 s for
/// 72 dB.
fn come_to_rest(rt: &mut Runtime<State>) {
    for _ in 0..20 {
        rt.frame(0.4);
    }
}
/// All that a renderer gets of one drawn shape, bit for bit.
fn words(it: &rune::render::Instance) -> [u32; 32] {
    let floats = [
        it.rect, it.radii, it.fill, it.border, it.params, it.uv, it.clip,
    ];
    let mut all = [0; 32];
    for (word, value) in all.iter_mut().zip(floats.as_flattened()) {
        *word = value.to_bits();
    }
    all[28..].copy_from_slice(&it.fade);
    all
}

#[test]
#[ignore = "prints a table"]
fn measure() {
    let sounds: [(&str, Option<Sound>); 6] = [
        ("silence", Some(silence)),
        ("silence, load moves", Some(silence_under_load)),
        ("quiet room", Some(quiet_room)),
        ("steady tone", Some(tone)),
        ("speech", Some(speech)),
        ("audio stopped", None),
    ];
    for (name, sound) in sounds {
        let mut row = format!("{name:22}");
        for still in [false, true] {
            let mut rt = driver("editor", 1280., 768.);
            rt.set_system_reduced_motion(still);
            if sound.is_none() {
                change(&mut rt, |s| {
                    s.session.running = false;
                    s.session.status = Status::Stopped;
                });
            }
            rt.update(|s, _| {
                hear(s, 0, sound.unwrap_or(silence));
            });
            settle(&mut rt);
            let drawn =
                |rt: &Runtime<State>| -> Vec<_> { rt.instances().iter().map(words).collect() };
            let (mut before, mut new) = (drawn(&rt), 0);
            let count = ten_seconds(&mut rt, sound, |rt| {
                let after = drawn(rt);
                new += usize::from(after != before);
                before = after;
            });
            row += &format!(" | {count:4} frames, {new:4} new, {} shapes", before.len());
        }
        println!("{row}");
    }
}

/// A scene in a small window, past its transitions, with its cables still.
fn still(scene: &str, w: f32, h: f32) -> Runtime<State> {
    let mut rt = driver(scene, w, h);
    change(&mut rt, |s| {
        s.settings.preferences.native.still_cables = true
    });
    settle(&mut rt);
    rt
}
/// The window in pixels, drawn by Rune's CPU painter without a GPU.
fn picture(rt: &mut Runtime<State>, w: u32, h: u32) -> Vec<u8> {
    use rune::render::cpu_boot::{CpuPainter, Scene, Target};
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
    let mut pixels = vec![0; w as usize * h as usize * 4];
    painter
        .paint(&scene, &mut Target::new(&mut pixels, w, h))
        .expect("a picture");
    pixels
}

// ---- Cables that hold still ----

#[test]
fn cables_told_to_hold_still_ask_for_no_frames() {
    // Ten seconds with audio running, with silent reports and without any.
    for sound in [Some(silence as Sound), None] {
        for (preference, system, expected) in [
            (false, false, 125),
            (true, false, 0),
            (false, true, 0),
            (true, true, 0),
        ] {
            if expected > 0 && sound.is_none() {
                // `the_dashes_cost_no_frames_of_their_own`
                continue;
            }
            let mut rt = driver("editor", 1280., 768.);
            rt.set_system_reduced_motion(system);
            rt.update(|s, _| {
                s.settings.preferences.native.still_cables = preference;
                hear(s, 0, silence);
            });
            come_to_rest(&mut rt);
            let count = ten_seconds(&mut rt, sound, |_| {});
            let at = format!("preference {preference}, system {system}");
            assert_eq!(count, expected, "{at}");
            assert!(rt.state.running(), "{at}");
            if expected == 0 {
                assert_eq!(MARCH.get(), 0., "{at}");
                assert!(rt.next_wake().is_none() && !rt.animating(), "{at}");
            }
        }
    }
}

#[test]
fn cables_told_to_hold_still_look_as_with_less_motion() {
    let (w, h) = (900, 600);
    let drawn = |preference, system| {
        let mut rt = driver("editor", w as f32, h as f32);
        rt.set_system_reduced_motion(system);
        change(&mut rt, |s| {
            s.settings.preferences.native.still_cables = preference
        });
        settle(&mut rt);
        // Not a whole number of dashes after the start.
        rt.update(|_, _| {});
        rt.frame(0.25);
        picture(&mut rt, w, h)
    };
    let still = drawn(true, false);
    assert!(still == drawn(false, true), "as the system asks for");
    assert!(still != drawn(false, false), "these move");
}

const MOVING: &str = "moving-cables";
const HINT: &str = "Animation effects are off in Windows, so cables stay still either way.";

#[test]
fn the_choice_to_move_the_cables_changes_nothing_else() {
    let ways: [fn(&mut Runtime<State>); 3] = [
        |rt| click(rt, MOVING),
        |rt| stroke(rt, Key::Enter),
        |rt| stroke(rt, Key::Text(" ".into())),
    ];
    for (w, h) in [(1280., 768.), (533., 400.)] {
        let mut rt = driver("preferences", w, h);
        settle(&mut rt);
        rt.update(|_, tx| focus_in_view(tx, MOVING, &[], true));
        settle(&mut rt);
        assert_eq!(focused(&rt).as_deref(), Some(MOVING));
        let toggle = get(&rt, MOVING);
        assert_eq!(toggle.role, "checkbox");
        let name = toggle.accessible_name.as_deref();
        assert_eq!(name, Some("Animate cables while audio runs"));
        assert!(whole(&toggle) && toggle.rect[2] >= 24. && toggle.rect[3] >= 24.);
        for (i, way) in ways.into_iter().enumerate() {
            for still in [true, false] {
                let mut expected = rt.state.settings.clone();
                expected.preferences.native.still_cables = still;
                let saves = rt.state.files.save_version;
                way(&mut rt);
                settle(&mut rt);
                assert!(rt.state.settings == expected, "{w} way {i} {still}");
                assert_eq!(rt.state.files.save_version, saves + 1, "saved once");
                assert_eq!(rt.state.dialog, Dialog::Preferences);
                assert_eq!(focused(&rt).as_deref(), Some(MOVING));
                let word = if still { "off" } else { "on" };
                let inside = format!("{}/", get(&rt, MOVING).path);
                assert!(
                    now(&rt)
                        .iter()
                        .any(|e| e.path.starts_with(&inside) && e.text.as_deref() == Some(word)),
                    "{word}"
                );
            }
        }
    }
}

#[test]
fn preferences_say_so_if_the_system_keeps_the_cables_still() {
    let hint = |rt: &Runtime<State>| {
        let all = now(rt).into_iter();
        let mut all = all.filter(|e| e.text.as_deref() == Some(HINT));
        let hint = all.next();
        assert!(all.next().is_none(), "once");
        hint
    };
    for (w, h) in [(1280., 768.), (533., 400.)] {
        let mut rt = driver("preferences", w, h);
        settle(&mut rt);
        for still in [false, true] {
            rt.update(|s, _| s.settings.preferences.native.still_cables = still);
            for system in [true, false] {
                rt.set_system_reduced_motion(system);
                settle(&mut rt);
                let at = format!("{w} still {still} system {system}");
                assert_eq!(hint(&rt).is_some(), system, "{at}");
                assert!(rt.a11y_audit().is_empty(), "{at} {:?}", rt.a11y_audit());
            }
        }
        rt.set_system_reduced_motion(true);
        rt.update(|_, tx| focus_in_view(tx, "graphics", &[], true));
        settle(&mut rt);
        // It is in the row of the choice that it overrules, below its name.
        let (row, hint, below) = (get(&rt, MOVING), hint(&rt).unwrap(), get(&rt, "graphics"));
        assert!(hint.path.starts_with(&format!("{}/", row.path)), "{w}");
        assert!(row.rect[1] + 12. < hint.rect[1], "{w}");
        assert!(row.rect[1] + row.rect[3] <= below.rect[1] + 0.5, "{w}");
        assert!(
            hint.rect[1] + hint.rect[3] <= row.rect[1] + row.rect[3] + 0.5,
            "{w}"
        );
        assert!(whole(&hint) && !hint.text_cut, "{w}");
    }
}

// ---- Reports that change nothing ----

/// The first shape that is not as it was. Only a bar beside a fader may be a
/// pixel late: it has no segments, and is drawn to the nearest pixel.
fn difference(rt: &Runtime<State>, before: &[rune::render::Instance]) -> Option<String> {
    let mut bars = now(rt);
    bars.retain(|e| e.role == "meter" && e.path.contains("master-io"));
    let bar = |[left, top, ..]: [f32; 4]| {
        bars.iter().any(|bar| {
            let [x, y, w, h] = bar.rect;
            left >= x - 1. && top >= y - 1. && left <= x + w + 1. && top <= y + h + 1.
        })
    };
    // Without a bar that is itself no higher than that pixel.
    let seen = |all: &[rune::render::Instance]| {
        let all = all.iter().filter(|it| !bar(it.rect) || it.rect[3] > 1.01);
        all.cloned().collect::<Vec<_>>()
    };
    let (before, after) = (seen(before), seen(rt.instances()));
    if before.len() != after.len() {
        return Some(format!("{} shapes, now {}", before.len(), after.len()));
    }
    let mut both = before.iter().zip(&after);
    let (a, b) = both.find(|(a, b)| {
        let (mut one, mut other) = (words(a), words(b));
        let near = a.rect.iter().zip(b.rect).all(|(a, b)| (a - b).abs() < 1.01);
        if near && bar(b.rect) {
            // The rectangle comes first.
            one[..4].fill(0);
            other[..4].fill(0);
        }
        one != other
    })?;
    Some(format!(
        "{:?} {:?}\n{:?} {:?}",
        a.rect,
        words(a),
        b.rect,
        words(b)
    ))
}
/// A level right beside which something is drawn differently: a figure, a segment
/// of a meter, or a sign.
fn edge(turn: u32, salt: u32) -> f64 {
    let at = |n: f64| (chance(turn, salt) * n).floor();
    // The meters in these windows have so many segments.
    let segment = |count: f64| at(count) * 60. / count - 60.;
    match turn % 5 {
        0 => -at(1100.) / 10. - 0.05,
        1 => segment(14.),
        2 => segment(12.),
        3 => segment(8.),
        _ => [-119., -60., 0.][at(3.) as usize],
    }
}
/// Draws what was left out after all, and compares.
fn nothing_is_left_out(scene: &str, w: f32, h: f32, salt: u32) {
    let mut rt = still(scene, w, h);
    let (mut skipped, mut drawn) = (0, 0);
    for i in 0..120 {
        // From one side of an edge to the other, in steps that are mostly too
        // small. One thing at a time, or it could hide behind another.
        let (turn, side) = (i / 4, [-0.03, -0.004, 0.004, 0.03][i as usize % 4]);
        let one = |channel: u32, which: u32| {
            let level = |which: u32| {
                let near = edge(turn, salt) + side;
                10f64.powf(if turn % 6 == which { near } else { -70. } / 20.)
            };
            let (peak, rms) = (level(which), level(which + 1));
            let clipped = peak >= 1.;
            format!(r#"{{"channel":{channel},"peak":{peak},"rms":{rms},"clipped":{clipped}}}"#)
        };
        let levels = format!(
            r#"{{"generation":2,"inputs":[{}],"outputs":[{},{}]}}"#,
            one(0, 0),
            one(0, 2),
            one(1, 4)
        );
        // Halfway between two figures, and as far beside that.
        let half = |which: u32, step: f64| {
            let near = (chance(turn, salt + 1) * 50.).floor() + 0.5 + side;
            step * if turn % 3 == which { near } else { 20. }
        };
        let (load, peak, headroom) = (half(0, 0.001), half(1, 0.001), half(2, 100.));
        let (dropouts, calls) = (i / 50, 300 + 6 * i);
        let stats = format!(
            r#"{{"cpu_load":{load},"peak_load":{peak},"headroom_us":{headroom},"xrun_count":{dropouts},"device_xrun_count":0,"dsp_xrun_count":{dropouts},"callback_count":{calls},"xrun":false}}"#
        );
        for (kind, report) in [(18, &levels), (3, &stats)] {
            let before = rt.instances().to_vec();
            let mut changed = false;
            rt.update_if(|s, _| {
                changed = s.levels.ingest(kind, report);
                changed
            });
            if changed {
                drawn += 1;
                rt.frame(0.4);
                continue;
            }
            skipped += 1;
            rt.update(|_, _| {});
            rt.frame(0.);
            let difference = difference(&rt, &before);
            assert_eq!(difference, None, "{scene} {w} {i} {report}");
        }
    }
    assert!(skipped >= 100 && drawn >= 50, "{skipped} {drawn}");
}

#[test]
fn a_report_that_draws_no_frame_would_have_changed_nothing() {
    nothing_is_left_out("editor", 1280., 768., 11);
}
#[test]
fn a_report_that_draws_no_frame_would_have_changed_nothing_in_the_inspector() {
    nothing_is_left_out("inspect", 1280., 768., 21);
}
#[test]
fn a_report_that_draws_no_frame_would_have_changed_nothing_in_a_small_window() {
    nothing_is_left_out("editor", 533., 400., 31);
}
/// Levels that wander by less than a pixel or by a few, each on its own. What was
/// left out is drawn after all, and is the same bit for bit.
#[test]
fn a_sound_that_wanders_is_drawn_whenever_it_can_be_seen() {
    let windows: [(&str, f32, Set); 4] = [
        ("the sidebar and the cards", 1., |_| {}),
        ("a finer screen", 1.5, |_| {}),
        ("the strip", 1., |rt| change(rt, |s| s.sidebar = false)),
        ("the inspector of an output", 1., |rt| {
            change(rt, |s| {
                let mut nodes = s.editor.graph.nodes.iter();
                let id = nodes.find(|n| n.kind == Kind::Output).unwrap().id.clone();
                s.editor.select(&id, false);
                s.inspector = true;
            });
            assert!(find(rt, "gain-row").is_some(), "its levels");
        }),
    ];
    let shapes = |rt: &Runtime<State>| -> Vec<_> { rt.instances().iter().map(words).collect() };
    for (name, scale, set) in windows {
        let mut rt = still("editor", 1280., 768.);
        rt.set_viewport((1280., 768.), scale);
        set(&mut rt);
        settle(&mut rt);
        // The peak and the average of the input, the left and the right.
        let mut db = [-20., -30., -12., -24., -40., -52.];
        let (mut skipped, mut drawn) = (0, 0);
        for i in 0..100 {
            let far = [0.02, 0.2, 1., 6.][i as usize / 5 % 4];
            for (salt, db) in (0..).zip(&mut db) {
                let wanted: f64 = *db + far * (2. * chance(i, salt + 50) - 1.);
                *db = wanted.clamp(-75., 3.);
            }
            let one = |channel: u32, at: usize| {
                let [peak, rms] = [db[at], db[at + 1]].map(|db| 10f64.powf(db / 20.));
                let clipped = peak >= 1.;
                format!(r#"{{"channel":{channel},"peak":{peak},"rms":{rms},"clipped":{clipped}}}"#)
            };
            let report = format!(
                r#"{{"generation":2,"inputs":[{}],"outputs":[{},{}]}}"#,
                one(0, 0),
                one(0, 2),
                one(1, 4)
            );
            let mut changed = false;
            rt.update_if(|s, _| {
                changed = s.levels.ingest(18, &report);
                changed
            });
            if changed {
                drawn += 1;
                rt.frame(0.067);
                continue;
            }
            skipped += 1;
            let before = shapes(&rt);
            rt.update(|_, _| {});
            rt.frame(0.);
            assert!(before == shapes(&rt), "{name}, {i}: {report}");
        }
        assert!(skipped >= 10 && drawn >= 30, "{name}: {skipped} {drawn}");
    }
}
/// Reports that move the levels, but nothing in the window.
#[test]
fn a_steady_sound_draws_nothing() {
    for (scene, w, h) in [("editor", 1280., 768.), ("editor", 533., 400.)] {
        for (name, sound) in [("a tone", tone as Sound), ("a quiet room", quiet_room)] {
            let mut rt = still(scene, w, h);
            change(&mut rt, |s| {
                hear(s, 0, sound);
            });
            come_to_rest(&mut rt);
            let count = ten_seconds(&mut rt, Some(sound), |_| {});
            assert_eq!(count, 0, "{name} at {w}");
        }
    }
}

#[test]
fn a_sound_is_drawn_as_often_as_it_looks_different() {
    let mut rt = still("editor", 1280., 768.);
    change(&mut rt, |s| {
        hear(s, 0, speech);
    });
    let mut before = rt.instances().to_vec();
    let mut idle = 0;
    let count = ten_seconds(&mut rt, Some(speech), |rt| {
        idle += usize::from(
            rt.instances()
                .iter()
                .map(words)
                .eq(before.iter().map(words)),
        );
        before = rt.instances().to_vec();
    });
    // It pauses for two and a half of the ten seconds. The meters fall then, in
    // no more frames than the sound takes itself.
    assert!((130..=150).contains(&count), "{count}");
    // Only the inspector has the level of a card in figures. A tenth of a dB that
    // moves no bar by a pixel is no reason for a frame, and the report that starts a
    // fall has its first step in it.
    assert!(idle * 50 <= count, "{idle} of {count}");
}

// ---- Meters that fall ----

fn loud(_: u32) -> ([f64; 4], f64) {
    ([0.5, 0.25, 0.5, 0.25], LOAD)
}
/// Pixels to a point, for a window in which the meters are measured.
const FINE: f32 = 4.;
/// What a meter of the sidebar shows, in dB: its peak, its average and its line.
fn bars(rt: &Runtime<State>, key: &str, scale: f32) -> [f32; 3] {
    let [x, y, w, h] = get(rt, key).rect;
    // The left one of its two, without the frame around it.
    let mut top = [None; 3];
    for it in rt.instances() {
        // They are in pixels.
        let [left, above, width, height] = it.rect.map(|at| at / scale);
        if left < x + 5.5 || left + width > x + w / 2. || above < y || above + height > y + h {
            continue;
        }
        let white = it.fill[0] > 0.9;
        let part = match (width < 7., white) {
            (true, _) => 0,
            (_, true) => 2,
            // The ground below them is there first.
            _ if height > h - 11. => continue,
            _ => 1,
        };
        top[part] = Some(above + if white { 1. } else { 0. });
    }
    // From 12 to -60 dB, with 5 points at either end.
    top.map(|top| top.map_or(-60., |top| 12. - (top - y - 5.) / (h - 10.) * 72.))
}
/// The window with this sound on its meters for as long as it takes, then with
/// another at the next report. Finer than the screen's pixels, to measure it.
fn after(first: Sound, then: Sound) -> Runtime<State> {
    let mut rt = still("editor", 1280., 768.);
    rt.set_viewport((1280., 768.), FINE);
    change(&mut rt, |s| {
        hear(s, 0, first);
    });
    come_to_rest(&mut rt);
    change(&mut rt, |s| {
        hear(s, 1, then);
    });
    rt
}
/// Every frame that the meters ask for: when it is, and what it shows.
fn fall(rt: &mut Runtime<State>) -> Vec<(f32, [f32; 3])> {
    let (mut t, mut all) = (0., vec![(0., bars(rt, "meter-in", FINE))]);
    while let Some(wake) = rt.next_wake() {
        assert!(wake.as_secs_f64() > 0.0799, "a wake after {wake:?}");
        rt.frame(wake.as_secs_f64());
        t += wake.as_secs_f32();
        all.push((t, bars(rt, "meter-in", FINE)));
        assert!(t < 20., "it never rests");
    }
    all
}

#[test]
fn a_meter_rises_at_once_and_falls_as_the_old_one_did() {
    let start = [-6.02, -12.04, -6.02];
    let rt = after(silence, loud);
    for (now, level) in bars(&rt, "meter-in", FINE).into_iter().zip(start) {
        assert!((now - level).abs() < 0.3, "{now} for {level}");
    }

    let mut rt = after(loud, silence);
    // What is written and said is the level itself, from the first frame.
    assert_eq!(heard::hear(&rt, "meter-in").value.as_deref(), Some("−∞ dB"));
    let all = fall(&mut rt);
    for (t, now) in &all {
        let wanted = [
            start[0] - 25. * t,
            start[1] - 35. * t,
            start[2] - 12. * (t - 1.2).max(0.),
        ];
        for (now, wanted) in now.iter().zip(wanted) {
            // The line is as thick as this at the floor.
            let wanted = wanted.max(-59.4);
            let now = now.max(-59.4);
            // A pixel is 0.15 dB. The last tenth is not worth a frame.
            assert!((now - wanted).abs() < 0.4, "{now} for {wanted} at {t}");
        }
    }
    // 1.2 seconds, and 54 dB at 12 dB a second.
    let (end, _) = all.last().unwrap();
    assert!((5.6..5.8).contains(end), "{end}");
    assert!((55..=75).contains(&all.len()), "{} frames", all.len());
}

#[test]
fn a_new_sound_catches_a_meter_on_its_way_down() {
    let mut rt = after(loud, silence);
    for _ in 0..25 {
        let wake = rt.next_wake().expect("it falls").as_secs_f64();
        rt.frame(wake);
    }
    // Two seconds later the line is on its way, and the bars are at the floor.
    let before = bars(&rt, "meter-in", FINE);
    assert!((-17. ..-14.).contains(&before[2]), "{before:?}");
    // Below the line, but above the bars.
    change(&mut rt, |s| {
        hear(s, 2, |_| ([0.1, 0.05, 0.1, 0.05], LOAD));
    });
    let now = bars(&rt, "meter-in", FINE);
    assert!(
        (now[0] + 20.).abs() < 0.3 && (now[1] + 26.).abs() < 0.3,
        "{now:?}"
    );
    assert!(now[2] > -18. && now[2] < before[2], "{now:?}");
    // It comes to rest on the sound, not below it.
    let all = fall(&mut rt);
    let (_, end) = all.last().unwrap();
    assert!((end[2] + 20.).abs() < 0.4, "{end:?}");
}

type Set = fn(&mut Runtime<State>);
/// What the window can be in, and how many frames ten seconds of silence take
/// after a sound: with cables that hold still, and with cables that move.
const STATES: [(&str, Set, [std::ops::RangeInclusive<usize>; 2]); 5] = [
    ("running", |_| {}, [60..=75, 125..=126]),
    (
        "stopped",
        |rt| {
            change(rt, |s| {
                s.session.running = false;
                s.session.status = Status::Stopped;
            })
        },
        // The report that the sound has ended.
        [0..=1, 0..=1],
    ),
    (
        "a dialog",
        |rt| change(rt, |s| s.open(Dialog::About)),
        [0..=1, 0..=1],
    ),
    (
        "another window",
        |rt| {
            rt.window_focus(false);
            rt.frame(0.016);
        },
        [0..=1, 0..=1],
    ),
    (
        "less motion",
        |rt| {
            rt.set_system_reduced_motion(true);
            rt.frame(0.016);
        },
        [0..=1, 0..=1],
    ),
];
fn in_state(set: Set, still: bool, from: Sound) -> Runtime<State> {
    let mut rt = driver("editor", 1280., 768.);
    change(&mut rt, |s| {
        s.settings.preferences.native.still_cables = still;
        hear(s, 0, from);
    });
    come_to_rest(&mut rt);
    set(&mut rt);
    come_to_rest(&mut rt);
    rt
}

#[test]
fn a_fall_is_only_drawn_where_it_can_be_seen() {
    for (name, set, expected) in STATES {
        for (still, expected) in [true, false].into_iter().zip(expected) {
            let mut rt = in_state(set, still, loud);
            let count = ten_seconds(&mut rt, Some(silence), |_| {});
            assert!(expected.contains(&count), "{name}, still {still}: {count}");
            // With a sound that stays, and with none, only the cables move.
            for sound in [loud as Sound, silence] {
                let mut rt = in_state(set, still, sound);
                let moves = !still && name == "running";
                let count = ten_seconds(&mut rt, Some(sound), |_| {});
                let expected = if moves { 125..=126 } else { 0..=0 };
                assert!(expected.contains(&count), "{name}, still {still}: {count}");
            }
            // One that has begun ends at once when nobody is there to see it.
            if name != "running" {
                let mut rt = in_state(|_| {}, still, loud);
                change(&mut rt, |s| {
                    hear(s, 1, silence);
                });
                rt.frame(0.3);
                set(&mut rt);
                settle(&mut rt);
                assert!(rt.next_wake().is_none(), "{name}, still {still}");
                if name != "a dialog" {
                    let now = bars(&rt, "meter-in", 1.);
                    // The line is as thick as this at the floor.
                    assert!(now.iter().all(|db| *db < -59.), "{name}: {now:?}");
                }
            }
        }
    }
}

#[test]
fn a_meter_out_of_sight_asks_for_nothing() {
    // Without the sidebar the strip and the cards still have theirs.
    let mut rt = after(loud, silence);
    change(&mut rt, |s| s.sidebar = false);
    let mut t = 0.;
    while let Some(wake) = rt.next_wake() {
        rt.frame(wake.as_secs_f64());
        t += wake.as_secs_f32();
    }
    // These have no line, so they rest after 54 dB at 25 dB a second.
    assert!((2.0..2.4).contains(&t), "{t}");
}

#[test]
#[ignore = "prints a table"]
fn measure_the_meters() {
    let mut rt = after(loud, silence);
    let all = fall(&mut rt);
    // The time from 1 to 31 dB below the start.
    let pace = |part: usize| {
        let start = all[0].1[part];
        let at = |down: f32| {
            let mut both = all.windows(2);
            let pair = both.find(|w| w[1].1[part] <= start - down).unwrap();
            let [(t, a), (u, b)] = [pair[0], pair[1]];
            t + (u - t) * (a[part] - start + down) / (a[part] - b[part])
        };
        (at(1.), 30. / (at(31.) - at(1.)))
    };
    for (part, name) in ["peak", "average", "line"].into_iter().enumerate() {
        let (starts, speed) = pace(part);
        println!("{name:8} 1 dB down after {starts:.2} s, {speed:.1} dB/s");
    }
    println!(
        "{} frames, at rest after {:.2} s",
        all.len(),
        all.last().unwrap().0
    );
    for (name, set, _) in STATES {
        for (from, then, sound) in [
            (loud as Sound, silence as Sound, "sound that stops"),
            (loud, loud, "steady sound"),
            (silence, silence, "silence"),
        ] {
            let count = [true, false].map(|still| {
                let mut rt = in_state(set, still, from);
                ten_seconds(&mut rt, Some(then), |_| {})
            });
            println!(
                "{name:16} {sound:18} still {:4}  moving {:4}",
                count[0], count[1]
            );
        }
    }
}

// ---- Cables that are kept ----

/// The version of the layer of cables, and whether the last build drew it anew.
fn layer(rt: &Runtime<State>) -> (u64, bool) {
    let layer = get(rt, "cables");
    let rebuilt = rt.frame_damage().rebuilt.contains(&layer.path);
    (layer.memo.expect("a kept layer").1, rebuilt)
}
fn effect(s: &mut State) -> &mut crate::graph::Node {
    let nodes = &mut s.editor.graph.nodes;
    nodes.iter_mut().find(|n| n.kind == Kind::Plugin).unwrap()
}

#[test]
fn a_cable_is_drawn_anew_whenever_it_looks_different() {
    type Step = (&'static str, fn(&mut Runtime<State>));
    // Each changes as little as it can, most of them one thing about one cable.
    let steps: [Step; 17] = [
        ("a view of its own", |rt| {
            change(rt, |s| {
                s.editor.camera = crate::editor::Camera {
                    zoom: 0.8,
                    x: 30.,
                    y: 60.,
                }
            })
        }),
        ("the first card moves", |rt| {
            change(rt, |s| s.editor.graph.nodes[0].y += 9.)
        }),
        ("the last card moves", |rt| {
            change(rt, |s| {
                let mut nodes = s.editor.graph.nodes.iter_mut();
                nodes.find(|n| n.kind == Kind::Output).unwrap().y -= 11.;
            })
        }),
        ("the effect moves", |rt| change(rt, |s| effect(s).x += 13.)),
        ("pan", |rt| change(rt, |s| s.editor.camera.x -= 21.)),
        ("zoom", |rt| change(rt, |s| s.editor.zoom(1.1))),
        ("a muted source", |rt| {
            change(rt, |s| {
                s.editor.graph.nodes[0].muted = true;
                // It is heard until the engine has it.
                s.session.committed = Some(s.editor.graph.clone());
            })
        }),
        ("a MIDI cable from it", |rt| {
            change(rt, |s| {
                let from = s.editor.graph.nodes[0].id.clone();
                let mut links = s.editor.graph.connections.iter_mut();
                links.find(|link| link.source == from).unwrap().midi = true;
                // Only a cable that the engine has is drawn as one that sounds.
                s.session.committed = Some(s.editor.graph.clone());
            })
        }),
        ("it sounds again", |rt| {
            change(rt, |s| {
                s.editor.graph.nodes[0].muted = false;
                s.session.committed = Some(s.editor.graph.clone());
            })
        }),
        ("stronger borders", |rt| {
            change(rt, |s| s.appearance(true, s.minimap))
        }),
        ("a card is selected", |rt| {
            change(rt, |s| {
                let id = s.editor.graph.nodes[0].id.clone();
                s.editor.select(&id, false);
            })
        }),
        ("a cable is selected", |rt| {
            change(rt, |s| {
                let link = s.editor.graph.connections.last().unwrap();
                let (from, to) = (link.source.clone(), link.target.clone());
                s.editor.select_cable(from, to);
            })
        }),
        ("nothing is selected", |rt| {
            change(rt, |s| {
                s.editor.cable = None;
                s.editor.selected.clear();
            })
        }),
        ("a cable goes", |rt| {
            change(rt, |s| drop(s.editor.graph.connections.pop()))
        }),
        ("the board grows", |rt| resize(rt, 1000., 700.)),
        ("the dashes move", |rt| {
            change(rt, |s| s.settings.preferences.native.still_cables = false);
            rt.frame(0.1);
        }),
        ("and move on", |rt| {
            rt.update(|_, _| {});
            rt.frame(0.1);
        }),
    ];
    let mut rt = still("editor", 960., 640.);
    let mut size = (960, 640);
    let mut seen = vec![layer(&rt).0];
    for (name, step) in steps {
        // The same again, whatever the meters say: kept.
        let kept = rt.state.settings.preferences.native.still_cables;
        for i in 0..if kept { 2 } else { 0 } {
            change(&mut rt, |s| {
                hear(s, i, speech);
            });
            assert_eq!(layer(&rt), (*seen.last().unwrap(), false), "before {name}");
        }
        step(&mut rt);
        settle(&mut rt);
        // At the time that it is now, or the dashes are a step behind.
        rt.update(|_, _| {});
        rt.frame(0.);
        if name == "the board grows" {
            size = (1000, 700);
        }
        let (version, _) = layer(&rt);
        assert_ne!(version, *seen.last().unwrap(), "{name}");
        seen.push(version);
        // As kept, and as drawn from nothing.
        let kept = picture(&mut rt, size.0, size.1);
        rt.invalidate_memos_by_prefix("cables");
        rt.frame(0.);
        assert_eq!(layer(&rt), (version, true), "{name}");
        let new = picture(&mut rt, size.0, size.1);
        assert!(kept == new, "{name}");
    }
}
