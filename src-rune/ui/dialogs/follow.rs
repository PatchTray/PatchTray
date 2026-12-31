//! With another size of the window the text of a page has other lines, and what
//! has focus is somewhere else in it. The page goes along, so that a ring which
//! was in sight stays in sight.
use super::*;
use rune::ScrollSource;
use std::collections::HashSet;

/// The dialog that was laid out last, and in what window.
#[derive(Default)]
pub(crate) struct Page {
    at: (Dialog, [f32; 2]),
    /// The same dialog was in a window of another size before.
    resized: bool,
    /// What of it that scrolls has been laid out in this one.
    done: HashSet<&'static str>,
    /// What has focus, if somebody has scrolled away from it to read on.
    left: Option<String>,
}
impl Page {
    /// Whether this dialog is on screen, and does not only open now.
    pub(super) fn is(&self, dialog: Dialog) -> bool {
        self.at.0 == dialog
    }
}

/// For the `area` with the key `key` that scrolls. Only a window that changes its
/// size moves it, and only for the keyboard: what is under a pointer stays there.
pub(super) fn follows(area: El, key: &'static str, window: [f32; 2]) -> El {
    area.on_scroll_offset_state(move |s: &mut State, at, tx| {
        tx.live_only();
        // An element has one handler for this, so the rule about presses is told here.
        if steady::PAGES.contains(&key) {
            s.steady.follow_page(s.dialog, at, tx);
        }
        let now = (s.dialog, window);
        if s.page.at != now {
            let resized = s.page.at.0 == s.dialog;
            s.page = Page {
                at: now,
                resized,
                left: s.page.left.take().filter(|_| resized),
                ..Default::default()
            };
        }
        let resized = s.page.done.insert(key) && s.page.resized;
        let inside = |path: &&str| path.contains(&format!("/{key}/"));
        let Some(path) = tx.focused_path().filter(inside).map(str::to_owned) else {
            return;
        };
        let by_hand = matches!(at.source, ScrollSource::Direct | ScrollSource::Momentum);
        let kept = tx.focus_visible() && s.page.left.as_ref() != Some(&path);
        if !by_hand && !(resized && kept) {
            return;
        }
        // An element is found by the names above it. A part without one, as `#2`, is none.
        let named = |part: &&str| !part.starts_with('#') || part.starts_with("#!");
        let on = path.split('/').filter(named).collect::<Vec<_>>().join("/");
        if !by_hand {
            // It can be in a list of its own, which is lower now.
            tx.scroll_into_view(on.clone());
        }
        hidden(tx, key, on, RING, move |s, more, to, tx| {
            if by_hand {
                s.page.left = (more != 0.).then_some(path);
            } else if more != 0. {
                tx.scroll_to_y(key, to);
                // Only the page waits for that, so only when it is the page that went.
                if steady::PAGES.contains(&key) {
                    s.steady.page_moves(tx);
                }
            }
        });
    })
}

/// Moves the page `key` as far as it takes for all of `on` to be in sight. That is
/// asked in the next frame, because a list that comes up now still moves the page.
pub(super) fn shows(tx: &mut Tx, key: &'static str, on: String) {
    tx.read_layout(key, move |_: &mut State, _, tx| {
        tx.live_only();
        hidden(tx, key, on, RING, move |s, more, to, tx| {
            if more != 0. {
                tx.scroll_to_y(key, to);
                s.steady.page_moves(tx);
            }
        });
    });
}

/// The same for a row that the keyboard comes to, in a list that has just come into
/// view. In the least window the list can be higher than the page, and its last row is
/// cut off then. A row has its ring inside.
pub(super) fn reaches(tx: &mut Tx, key: &'static str, row: String) {
    tx.read_layout(key, move |_: &mut State, _, tx| {
        tx.live_only();
        hidden(tx, key, row, 0., move |_, more, to, tx| {
            if more.abs() > 0.5 {
                tx.scroll_to_y(key, to);
            }
        });
    });
}

/// How much is left free around a control for its ring.
const RING: f32 = 5.;
/// How far the page `key` has to go for all of `on`, and where it is then.
fn hidden(
    tx: &mut Tx,
    key: &'static str,
    on: String,
    ring: f32,
    then: impl FnOnce(&mut State, f32, f32, &mut Tx) + 'static,
) {
    let shown = std::rc::Rc::new(std::cell::Cell::new([0.; 3]));
    let (first, second) = (shown.clone(), shown.clone());
    tx.read_layout(key, move |_: &mut State, area, tx| {
        tx.live_only();
        let [_, top, _, height] = area.unwrap_or_default();
        first.set([top, height, 0.]);
    });
    tx.read_scroll_offset(key, move |_: &mut State, pos, tx| {
        tx.live_only();
        let [top, height, _] = second.get();
        second.set([top, height, pos.map_or(0., |pos| pos.offset[1])]);
    });
    tx.read_layout(on, move |s: &mut State, on, tx| {
        tx.live_only();
        let Some([_, y, _, h]) = on else { return };
        // With its ring. Of what is higher than the page, the top.
        let [top, height, offset] = shown.get();
        let above = y - ring - top;
        let below = above + h + 2. * ring - height;
        let more = below.max(0.).min(above);
        then(s, more, offset + more, tx);
    });
}
