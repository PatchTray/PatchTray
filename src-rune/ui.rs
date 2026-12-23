//! PatchTray's native Rune controls and window composition.
use crate::app::{Dialog, Panel, State, Status};
use crate::graph::Kind;
use rune::tok::TextStyle;
use rune::{
    canvas, col, el, row, text, text_input, Color, Cx, El, LineCap, Path, ScrollSpec, Shape,
    TextEdit, Tx,
};
mod account;
mod board;
mod chrome;
mod dialogs;
mod inspector;
mod knobs;
mod menu;
mod midi;
mod pages;
pub(crate) mod shortcuts;
mod sidebar;
mod updates;
pub(crate) use board::FirstPress;

// The design tokens are sRGB. Rune composites in linear light. A const
// fifth root gives x^2.4 without doing any conversion in the frame loop.
const fn linear(v: u32) -> f32 {
    let c = (v & 255) as f64 / 255.;
    if c <= 0.04045 {
        return (c / 12.92) as f32;
    }
    let x = (c + 0.055) / 1.055;
    let (mut root, mut i) = (1., 0);
    while i < 24 {
        root = (4. * root + x / (root * root * root * root)) / 5.;
        i += 1;
    }
    (x * x * root * root) as f32
}
const fn color(rgb: u32) -> Color {
    Color {
        r: linear(rgb >> 16),
        g: linear(rgb >> 8),
        b: linear(rgb),
        a: 1.,
    }
}
const BG: Color = color(0x0f0e12);
const SURFACE: Color = color(0x151419);
const PANEL: Color = color(0x1b1a20);
const RAISED: Color = color(0x28272e);
const LINE: Color = color(0x3a393f);
const EDGE: Color = color(0x66656e);
const INK: Color = color(0xe9e9ec);
const MUTED: Color = color(0xb2b2ba);
const ORANGE: Color = color(0xff711f);
const GREEN: Color = color(0x00ff66);
const DANGER: Color = color(0xff877c);
// Rune constructs a tree synchronously. Scope the palette to that build, including
// nested views, so window and OS preferences never leak into another window.
thread_local! {
    static STRONG: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
struct ContrastScope(bool);
impl ContrastScope {
    fn enter(strong: bool) -> Self {
        Self(STRONG.replace(strong))
    }
}
impl Drop for ContrastScope {
    fn drop(&mut self) {
        STRONG.set(self.0);
    }
}
fn border_color(regular: Color) -> Color {
    if STRONG.get() {
        MUTED
    } else {
        regular
    }
}
const BODY: TextStyle = TextStyle::new(14., 450.);
const CODE: TextStyle = TextStyle::new(12.5, 500.).mono();
const TITLE: TextStyle = TextStyle::new(18., 610.);

trait Off {
    fn off(self, off: bool) -> Self;
    fn pending(self, busy: bool) -> Self;
}
impl Off for El {
    /// Keep focus on a control while a short request is in flight, or while it
    /// is at its limit. Rune suppresses pointer, keyboard and accessibility
    /// activation. `off` would hand focus to a neighbour, which the next key
    /// press would then activate, so it is for controls that cannot apply.
    fn pending(self, busy: bool) -> Self {
        if busy {
            self.aria_disabled(true).opacity(0.65)
        } else {
            self
        }
    }
    fn off(self, off: bool) -> Self {
        if off {
            self.disabled(true).opacity(0.54)
        } else {
            self
        }
    }
}

fn label(value: impl Into<String>) -> El {
    text(value.into()).font(BODY).color(INK)
}
fn mono(value: impl Into<String>) -> El {
    text(value.into()).font(CODE).color(MUTED)
}
fn heading(value: impl Into<String>) -> El {
    text(value.into()).font(TITLE).color(INK).role("heading")
}
fn rule() -> El {
    el().h(1.).w_full().fill(border_color(LINE)).a11y_hidden()
}
fn spacer() -> El {
    el().grow(1.).a11y_hidden()
}
fn control(
    key: impl Into<String>,
    name: impl Into<String>,
    action: impl Fn(&mut State) + 'static,
) -> El {
    el().key(key.into())
        .role("button")
        .label(name.into())
        .focusable(true)
        .h(34.)
        .px(11.)
        .center()
        .fill(RAISED)
        .border(1., border_color(LINE))
        .hover_fill(color(0x393840))
        .hover_border(if STRONG.get() { INK } else { EDGE })
        .press_fill(LINE)
        .on_press(action)
}
fn button(
    key: impl Into<String>,
    name: impl Into<String>,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let name = name.into();
    control(key, name.clone(), action)
        .child(label(name).font(TextStyle::new(13., 540.)).a11y_hidden())
}
fn primary(
    key: impl Into<String>,
    name: impl Into<String>,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let name = name.into();
    control(key, name.clone(), action)
        .fill(ORANGE)
        .border(1., ORANGE)
        .hover_fill(color(0xff914f))
        .hover_border(ORANGE)
        .press_fill(color(0xeb660d))
        .child(
            label(name)
                .font(TextStyle::new(13.5, 650.))
                .color(BG)
                .a11y_hidden(),
        )
}
fn chip(
    key: impl Into<String>,
    name: impl Into<String>,
    active: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let name = name.into();
    control(key, name.clone(), action)
        .checked(active)
        .fill(if active { RAISED } else { SURFACE })
        .border(1., if active { ORANGE } else { border_color(LINE) })
        .child(
            mono(if active { format!("[ {name} ]") } else { name })
                .color(if active { ORANGE } else { INK })
                .a11y_hidden(),
        )
}
fn field(key: &str, title: &str, model: &TextEdit, edit: fn(&mut State) -> &mut TextEdit) -> El {
    text_input(model, BODY)
        .key(key.to_owned())
        .label(title.to_owned())
        .single_line()
        .placeholder(title.to_owned(), MUTED)
        .color(INK)
        .fill(BG)
        .h(36.)
        .px(10.)
        .py(8.)
        .border(1., border_color(EDGE))
        .on_edit(edit)
}
fn scroll(key: &str) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .grow(1.)
        .min_h(0.)
        .scroll(ScrollSpec::default())
}

// The canvas gets the remaining space. At large text sizes the inspector
// takes the same column as the library, so neither panel covers a node.
pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let strong = s.contrast || cx.system_increased_contrast();
    let _palette = ContrastScope::enter(strong);
    cx.focus_ring(
        if strong { 3. } else { 2. },
        1.,
        if strong { Color::WHITE } else { ORANGE },
    );
    cx.tab_into_view();
    cx.press_on_return();
    cx.reduced_motion(cx.system_reduced_motion());
    cx.zoom(s.settings.preferences.ui_scale as f32 / 100.);
    let (w, h) = cx.window_size();
    if s.opening.is_some() {
        return col()
            .size(w, h)
            .fill(BG)
            .window_drag()
            .center()
            .gap(16.)
            .child(heading("patchtray").font(TextStyle::new(24., 650.).mono()))
            .child(mono("opening the audio engine…").role("status"))
            .child(button("cancel-startup", "quit", |s| s.close_window(true)));
    }
    let narrow = w < 1320.;
    let compact = w < 770.;
    let inspect = s.inspector && (s.editor.current().is_some() || s.editor.cable.is_some());
    let left = s.sidebar && !(narrow && inspect);
    let side = if compact { 252. } else { 292. };
    let right = if compact { 254. } else { 304. };
    let title = if compact { 42. } else { 50. };
    let top = 44.;
    let bottom = if compact { 42. } else { 40. };
    let notice_height = if !s.message.is_empty() && s.dialog == Dialog::None {
        if w < 815. || s.message.chars().count() > 95 {
            66.
        } else {
            46.
        }
    } else {
        0.
    };
    let height = (h - title - top - bottom - 2. - notice_height).max(120.);
    let width =
        (w - if left { side + 1. } else { 0. } - if inspect { right + 1. } else { 0. }).max(160.);
    let bar = || el().w(1.).h_full().fill(border_color(LINE)).a11y_hidden();
    // In-flight panel transitions can cover an already clickable row.
    // Preserve hover states, but never tween the canvas or its hit targets.
    let mut body = row()
        .key("workspace")
        .instant_changes()
        .w_full()
        .h(height)
        .min_h(0.);
    if left {
        body = body.child(sidebar::panel(s, side, height)).child(bar());
    }
    body = body.child(board::patch(s, width, height));
    if inspect {
        body = body.child(bar()).child(inspector::panel(s, right, height));
    }
    let root = col()
        .key("patchtray")
        .size(w, h)
        .fill(BG)
        .instant_changes()
        .child(chrome::title(s, w, title))
        .child(rule())
        .child(chrome::toolbar(s, w, top))
        .child(body)
        .child(rule())
        .children((notice_height > 0.).then(|| chrome::notice(s, w, notice_height)))
        .child(chrome::status(s, w, bottom));
    if s.session.replacing {
        // This opens by itself, so a key or click meant for the patch can land
        // here. Only the button may stop the audio. Focus starts on the text.
        const WAIT: &str = "Your current patch stays in place until the new one is ready.";
        let stopping = s.session.status == Status::Stopping && !s.session.stop_unconfirmed();
        return root.child(
            el().absolute(0., 0.)
                .size(w, h)
                .fill(Color::BLACK.alpha(0.64))
                .center()
                .child(
                    col()
                        .key("loading")
                        .role("dialog")
                        .label("Opening patch")
                        .modal_trap()
                        // Any Escape, also with Shift or without focus, would
                        // otherwise reach State::key_down, which stops.
                        .key_layer(|_: &mut State, event: &rune::KeyEvent, _: &mut Tx| {
                            event.key == rune::Key::Escape
                        })
                        .w(328.)
                        .gap(16.)
                        .padding(20.)
                        .fill(PANEL)
                        .border(1., EDGE)
                        .child(heading("opening patch…"))
                        .child(
                            col()
                                .key("loading-message")
                                .role("document")
                                .label(WAIT)
                                .focusable(true)
                                .autofocus()
                                .w_full()
                                .child(label(WAIT).w_full().wrap()),
                        )
                        .child(
                            button(
                                "cancel-load",
                                if stopping {
                                    "stopping audio…"
                                } else {
                                    "cancel and stop audio"
                                },
                                State::stop,
                            )
                            .pending(stopping),
                        ),
                ),
        );
    }
    if s.dialog != Dialog::None {
        root.child(dialogs::overlay(s, w, h))
    } else {
        let left = if left { side + 1. } else { 0. };
        root.children(board::second_press(s, cx, [left, title + 1. + top], width))
    }
}

fn glyph(path: &str, size: f32, ink: Color) -> El {
    canvas(
        Shape::new()
            .stroke_svg(path, 1.7, LineCap::Round, ink)
            .view_box(24., 24.),
    )
    .size(size, size)
    .a11y_hidden()
}
fn tool(key: &str, name: &str, path: &str, action: impl Fn(&mut State) + 'static) -> El {
    control(key, name, action)
        .help(name.to_owned())
        .size(34., 34.)
        .px(0.)
        .fill(SURFACE)
        .border(0., SURFACE)
        .child(glyph(path, 18., INK))
}
fn divider() -> El {
    el().w(1.).h(21.).fill(border_color(LINE)).a11y_hidden()
}
const CLOSE: &str = "M6 6 L18 18 M18 6 L6 18";
const REMOVE: &str = "M4 7 H20 M9 7 V4 H15 V7 M6 7 L7 20 H17 L18 7 M10 10 V17 M14 10 V17";
const PLUS: &str = "M5 12 H19 M12 5 V19";
const MINUS: &str = "M5 12 H19";
const EDIT: &str = "M4 20 L5 15 L16 4 L20 8 L9 19 Z M13 7 L17 11";
const SAVE: &str = "M4 4 H16 L20 8 V20 H4 Z M8 4 V10 H15 V4 M8 20 V14 H16 V20";
const PLUG: &str = "M5 4 V10 M13 4 V10 M3 10 H15 V12 Q15 17 9 17 Q3 17 3 12 Z M9 17 V20 H21 V16";
const ROUTE: &str =
    "M5 5 H13 Q18 5 18 11 V19 M14 15 L18 19 L22 15 M3 3 H7 V7 H3 Z M6 13 V20 M3 17 H9";
const PREFERENCES:&str="M4 6 H8 M12 6 H20 M4 12 H14 M18 12 H20 M4 18 H6 M10 18 H20 M8 4 H12 V8 H8 Z M14 10 H18 V14 H14 Z M6 16 H10 V20 H6 Z";
