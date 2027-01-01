//! How much of its stack the window takes. Windows gives the thread of the window 1 MiB,
//! where a test has 2. When it is over the program ends, and nothing can catch that.
//!
//! What the window needs goes by how deep its elements are inside of each other, and that
//! is written in the views. A longer patch or a longer list only has more of them side by
//! side.
//!
//! A build for tests optimizes nothing, and takes half as much again as the shipped one. In
//! that a fifth of the stack has to stay free.
use super::keys::{ctrl, every_command, load, walk, with, WIDE};
use super::presses::{real, rest, scene, Stage};
use super::*;
use std::sync::Mutex;

/// What `PatchTray.exe` asks Windows for, in KiB: the linker writes that into it unless
/// somebody tells it otherwise.
const THERE: usize = 1024;

mod os {
    /// `MEMORY_BASIC_INFORMATION`.
    #[repr(C)]
    #[derive(Default)]
    pub struct Region {
        pub base: usize,
        pub allocation: usize,
        pub allocation_protect: u32,
        pub partition: u16,
        pub size: usize,
        pub state: u32,
        pub protect: u32,
        pub kind: u32,
    }
    pub const RESERVED: u32 = 0x2000;
    pub const GUARD: u32 = 0x100;
    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetCurrentThreadStackLimits(low: *mut usize, high: *mut usize);
        pub fn VirtualQuery(at: usize, region: *mut Region, size: usize) -> usize;
    }
}
/// The most that this thread has had on its stack until now, in KiB. Windows gives a thread
/// its pages as it comes to them, and never takes one back.
fn most() -> usize {
    let (mut low, mut high) = (0, 0);
    // SAFETY: it only writes to these two.
    unsafe { os::GetCurrentThreadStackLimits(&mut low, &mut high) };
    let mut at = low;
    while at < high {
        let mut region = os::Region::default();
        let size = std::mem::size_of::<os::Region>();
        // SAFETY: it only writes to `region`, and is told how large that is.
        assert_ne!(unsafe { os::VirtualQuery(at, &mut region, size) }, 0);
        if region.state != os::RESERVED && region.protect & os::GUARD == 0 {
            return (high - region.base) / 1024;
        }
        at = region.base + region.size;
    }
    0
}
/// How much this takes, in KiB, on a thread that has done nothing before.
fn taken(what: impl FnOnce() + Send) -> usize {
    std::thread::scope(|threads| {
        let thread = std::thread::Builder::new().stack_size(16 << 20);
        let all = thread.spawn_scoped(threads, || {
            what();
            most()
        });
        all.unwrap().join().unwrap()
    })
}

/// Every scene, as large and as small as the window can be, and every command.
#[test]
fn the_window_takes_far_less_than_its_stack() {
    let all = Mutex::new(vec![]);
    let sizes = [WIDE, (355.33, 266.67)];
    std::thread::scope(|threads| {
        for part in 0..4 {
            let all = &all;
            threads.spawn(move || {
                let scenes = crate::scenes::SCENES.iter();
                let cases = scenes.flat_map(|scene| sizes.map(|size| (scene, size)));
                for ((name, stage), size) in cases.skip(part).step_by(4) {
                    let kib = taken(|| drop(real(*stage, size)));
                    all.lock().unwrap().push((kib, format!("{name} {size:?}")));
                }
            });
        }
        for from in ["library", "run"] {
            let all = &all;
            threads.spawn(move || {
                let kib = taken(|| {
                    let mut rt = real(scene("editor"), WIDE);
                    for (_, press, mods) in every_command() {
                        with(&mut rt, press, mods);
                        rt.resolve_popup(None).ok();
                        rest(&mut rt);
                        rt.update(|s, _| s.dialog = Dialog::None);
                        rest(&mut rt);
                    }
                    walk(&mut rt, from);
                    with(&mut rt, Key::Command('s'), ctrl(true));
                    load(&mut rt, true, |_| {});
                    rest(&mut rt);
                });
                all.lock()
                    .unwrap()
                    .push((kib, format!("every command, then {from}")));
            });
        }
    });
    let mut all = all.into_inner().unwrap();
    all.sort_by(|a, b| b.cmp(a));
    println!("{:?}", &all[..8]);
    let (kib, case) = &all[0];
    assert!(*kib < THERE * 4 / 5, "{case} takes {kib} KiB");
}

/// However many effects there are.
#[test]
fn a_long_patch_takes_no_more_of_the_stack() {
    fn some(s: &mut State, count: usize) {
        scene("editor")(s);
        let voice = s.files.plugins[0].clone();
        for _ in 0..count {
            s.insert(&voice.path, &voice.name, true);
        }
    }
    let stages: [Stage; 2] = [|s| some(s, 2), |s| some(s, 80)];
    let [short, long] = stages.map(|stage| taken(|| drop(real(stage, WIDE))));
    println!("{short} and {long}");
    assert!(long < short + 64, "{long} KiB, and {short} for a short one");
}
