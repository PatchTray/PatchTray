//! Pick a usable first frame before Rune creates a window. Desktop coordinates
//! on Windows are physical pixels. Do not carry the previous display's scale
//! or a maximized/minimized rectangle onto a smaller screen.
use rune::WindowPlacement;
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};
use windows::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONULL,
        MONITOR_DEFAULTTOPRIMARY,
    },
    UI::HiDpi::{
        GetDpiForMonitor, GetDpiForSystem, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
    },
};

pub const NORMAL: (f32, f32) = (1280., 800.);
pub const MINIMUM: (f32, f32) = (860., 560.);
const FILE: &str = "rune-window.json";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Frame {
    position: (i32, i32),
    size: (u32, u32),
    scale: f64,
    maximized: bool,
}

impl Frame {
    pub fn capture(p: WindowPlacement) -> Option<Self> {
        if p.full_screen {
            return None;
        }
        let (position, size) = if p.minimized || p.maximized {
            p.restore?
        } else {
            (p.position, p.content_size)
        };
        Self {
            position,
            size,
            scale: p.scale,
            maximized: p.maximized,
        }
        .validated()
    }
    fn validated(self) -> Option<Self> {
        let range = 1..=65_536;
        (range.contains(&self.size.0)
            && range.contains(&self.size.1)
            && (0.5..=8.).contains(&self.scale)
            && self.position.0.unsigned_abs() <= 1_000_000
            && self.position.1.unsigned_abs() <= 1_000_000)
            .then_some(self)
    }
    fn read(dir: &Path) -> Option<Self> {
        let path = dir.join(FILE);
        if fs::metadata(&path).ok()?.len() > 4096 {
            return None;
        }
        serde_json::from_slice::<Self>(&fs::read(path).ok()?)
            .ok()?
            .validated()
    }
    pub fn save(self, dir: &Path) -> std::io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut file, &self)?;
        file.persist(dir.join(FILE))?;
        Ok(())
    }
    pub fn minimum(self) -> (f32, f32) {
        (
            MINIMUM
                .0
                .min((self.size.0 as f64 / self.scale).floor() as f32),
            MINIMUM
                .1
                .min((self.size.1 as f64 / self.scale).floor() as f32),
        )
    }
    pub fn placement(self) -> WindowPlacement {
        WindowPlacement {
            position: self.position,
            content_position: self.position,
            content_size: self.size,
            scale: self.scale,
            maximized: self.maximized,
            ..WindowPlacement::default()
        }
    }
}

fn fit(saved: Option<Frame>, area: RECT, scale: f64) -> Option<Frame> {
    fn dimension(
        origin: i32,
        end: i32,
        scale: f64,
        min: f32,
        normal: f32,
        saved: Option<(i32, u32, f64)>,
    ) -> Option<(i32, u32)> {
        let available = end.checked_sub(origin)?;
        if available <= 0 {
            return None;
        }
        let min = ((min as f64 * scale).ceil() as i32).min(available);
        let normal = ((normal as f64 * scale).round() as i32)
            .min(available - (32. * scale) as i32)
            .clamp(min, available);
        let (position, size) = if let Some((position, pixels, previous)) = saved {
            let size = ((pixels as f64 * scale / previous).round() as i32).clamp(min, available);
            (position.clamp(origin, end - size), size)
        } else {
            (origin + (available - normal) / 2, normal)
        };
        Some((position, size as u32))
    }
    let (left, width) = dimension(
        area.left,
        area.right,
        scale,
        MINIMUM.0,
        NORMAL.0,
        saved.map(|s| (s.position.0, s.size.0, s.scale)),
    )?;
    let (top, height) = dimension(
        area.top,
        area.bottom,
        scale,
        MINIMUM.1,
        NORMAL.1,
        saved.map(|s| (s.position.1, s.size.1, s.scale)),
    )?;
    Some(Frame {
        position: (left, top),
        size: (width, height),
        scale,
        maximized: saved.is_some_and(|s| s.maximized),
    })
}

pub fn initial() -> Option<Frame> {
    if rune::is_headless() {
        return None;
    }
    let mut saved = crate::engine::Profile::user()
        .ok()
        .and_then(|p| Frame::read(&p.local));
    struct Restore(DPI_AWARENESS_CONTEXT);
    impl Drop for Restore {
        fn drop(&mut self) {
            // SAFETY: Windows returned this context on this same thread.
            if !self.0 .0.is_null() {
                unsafe {
                    let _ = SetThreadDpiAwarenessContext(self.0);
                }
            }
        }
    }
    // SAFETY: only this thread's DPI context is temporarily changed. Each
    // monitor handle is borrowed, and all output pointers are valid here.
    unsafe {
        let _restore = Restore(SetThreadDpiAwarenessContext(
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        ));
        let display = saved
            .and_then(|frame| {
                let (left, top) = frame.position;
                let rect = RECT {
                    left,
                    top,
                    right: left + frame.size.0 as i32,
                    bottom: top + frame.size.1 as i32,
                };
                let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONULL);
                (!monitor.is_invalid()).then_some(monitor)
            })
            .unwrap_or_else(|| {
                saved = None;
                MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY)
            });
        if display.is_invalid() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(display, &mut info).as_bool() {
            return None;
        }
        let (mut dx, mut dy) = (0, 0);
        if GetDpiForMonitor(display, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_err() {
            dx = GetDpiForSystem();
        }
        fit(saved, info.rcWork, (dx as f64 / 96.).clamp(1., 8.))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn laptop_at_150_percent_keeps_the_status_strip_above_the_taskbar() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1020,
        };
        let frame = fit(None, area, 1.5).unwrap();
        assert_eq!(frame.minimum(), MINIMUM);
        assert_eq!(frame.position, (24, 24));
        assert_eq!(frame.size, (1872, 972));
    }
    #[test]
    fn the_restored_frame_is_scaled_and_clamped_on_a_left_hand_display() {
        let area = RECT {
            left: -1440,
            top: 72,
            right: 0,
            bottom: 900,
        };
        let saved = Frame {
            position: (-1770, -200),
            size: (1050, 700),
            scale: 1.,
            maximized: true,
        };
        let frame = fit(Some(saved), area, 1.25).unwrap();
        assert_eq!(frame.position, (-1440, 72));
        assert_eq!(frame.size, (1313, 828));
        assert!(frame.maximized);
        assert_eq!(
            Frame::capture(WindowPlacement {
                minimized: true,
                ..Default::default()
            }),
            None
        );
        assert_eq!(
            Frame::capture(WindowPlacement {
                restore: Some((frame.position, frame.size)),
                ..frame.placement()
            }),
            Some(frame)
        );
    }
    #[test]
    fn compact_displays_can_fit_below_the_usual_minimum() {
        let frame = fit(
            None,
            RECT {
                left: 0,
                top: 0,
                right: 1280,
                bottom: 672,
            },
            1.5,
        )
        .unwrap();
        assert_eq!(frame.size, (1280, 672));
        assert_eq!(frame.minimum(), (853., 448.));
    }
    #[test]
    fn store_replaces_position_and_ignores_corruption() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let mut f = Frame {
            position: (90, 0),
            size: (900, 600),
            scale: 1.,
            maximized: false,
        };
        f.save(dir).unwrap();
        f.maximized = true;
        f.save(dir).unwrap();
        assert_eq!(Frame::read(dir), Some(f));
        f.position.0 = i32::MAX;
        f.save(dir).unwrap();
        assert_eq!(Frame::read(dir), None);
        fs::write(dir.join(FILE), b"invalid").unwrap();
        assert_eq!(Frame::read(dir), None);
    }
}
