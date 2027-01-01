use super::*;
use rune::TextCase;

pub(super) fn about(s: &State) -> El {
    let own = |words: &str| label(words).font(CAPTION).color(MUTED).w_full().wrap();
    col()
        .w_full()
        .gap(16.)
        .child(lead("About PatchTray"))
        .child(plate_of_origin())
        .child(
            col()
                .w_full()
                .gap(4.)
                .child(own(
                    "© 2026 CyR1en (Ethan Bacurio). Free and open source under the GNU AGPL v3, without warranty.",
                ))
                .child(own("Source code: github.com/PatchTray/PatchTray"))
                .child(own(
                    "VST is a registered trademark of Steinberg Media Technologies GmbH.",
                )),
        )
        .child(row().w_full().child(button(
            "credits",
            "third-party notices",
            State::read_credits,
        )))
        .child(intro(
            "Diagnostic snapshot",
            "No names or file paths. Nothing is sent.",
        ))
        .child(snapshot(s))
}

/// The mark, the name and the version, as the first start shows them.
fn plate_of_origin() -> El {
    card()
        .items_center()
        .py(22.)
        .child(emblem(66., BG))
        .child(
            row().gap(12.).center_y().child(led(8., ORANGE)).child(
                heading("PatchTray")
                    .label(concat!("PatchTray ", env!("CARGO_PKG_VERSION")))
                    .level(2)
                    .font(WORDMARK)
                    .text_case(TextCase::Lowercase),
            ),
        )
        .child(
            mono(concat!("v", env!("CARGO_PKG_VERSION")))
                .color(ORANGE)
                .a11y_hidden(),
        )
        .child(
            mono("Windows / Rune / JUCE / VST3")
                .color(DIM)
                .text_case(TextCase::Lowercase),
        )
}

fn snapshot(s: &State) -> El {
    let copy = command("copy-diagnostics", "Copy diagnostics", "copy", |_| {}).on_press(
        |s: &mut State, tx: &mut Tx| {
            tx.copy_then(s.support.report.clone(), |s: &mut State, result, _| {
                if s.dialog != Dialog::About {
                    return;
                }
                if result.is_ok() {
                    s.support.copied = true;
                } else {
                    s.fail("The clipboard is unavailable. Select and copy the report instead.");
                }
            });
        },
    );
    card()
        .gap(0.)
        .padding(0.)
        .child(
            row()
                .w_full()
                .px(16.)
                .py(8.)
                .gap(8.)
                .center_y()
                .child(tiny("report").a11y_hidden())
                .child(spacer())
                // Before the buttons, so that neither moves when it appears.
                .children(
                    s.support
                        .copied
                        .then(|| flag("copied", GREEN).label("Copied").role("status")),
                )
                .child(button("refresh-report", "refresh", State::refresh_report))
                .child(copy),
        )
        .child(rule())
        .child(
            readout(&s.support.report)
                .selectable(true)
                .w_full()
                .wrap()
                .padding(16.),
        )
}

pub(super) fn notices(s: &State) -> El {
    // The text takes the height that is left. Where that is too little to read
    // in, it keeps a useful height and the whole page scrolls instead.
    let back = button("credits-back", "about", |s| s.open(Dialog::About)).autofocus();
    let mut body = scroll("credits-page").padding(EDGE_SPACE).gap(12.).child(
        row()
            .w_full()
            .center_y()
            .gap(8.)
            .child(lead("Third-party notices").grow(1.))
            .child(back.shrink_by(0.)),
    );
    let book = match &s.support.notices {
        Some(Ok(book)) => book,
        Some(Err(reason)) => {
            return body.child(outcome(
                "credits-problem",
                "error",
                DANGER,
                label(reason).role("status"),
            ))
        }
        None => {
            return body
                .child(scanning("reading").child(para("Reading bundled notices…").role("status")))
        }
    };
    let matches = book.results();
    let count = matches.len();
    let index = book.page.min(count.saturating_sub(1));
    let number = matches.get(index).copied();
    let search = field(
        "field-credits",
        "Find a library or license",
        &book.query,
        |s| {
            let book = s.support.notices.as_mut().unwrap().as_mut().unwrap();
            &mut book.query
        },
    )
    .on_input_change(|s: &mut State, _| {
        if let Some(Ok(book)) = &mut s.support.notices {
            book.page = 0;
        }
    })
    .grow(1.)
    .min_w(0.)
    // The notices load after the dialog opens, and focus waited on "about".
    .on_mount(|_: &mut State, tx: &mut Tx| {
        tx.focus("field-credits", tx.focus_visible());
    });
    body = body.child(
        row()
            .w_full()
            .center_y()
            .gap(8.)
            .child(search)
            .child(pager(index, count)),
    );
    if let Some(ix) = number {
        let mut page = scroll(&format!("credits-text-{ix}"))
            .label(format!("Notice page {}", ix + 1))
            .min_h(150.)
            .focusable(true)
            .fill(BG)
            .border(1., border_color(LINE))
            .padding(1.)
            .selection_group(true);
        for (at, piece) in pieces(&book.pages[ix as usize]).into_iter().enumerate() {
            page = page.children((at > 0).then(rule)).child(piece.draw());
        }
        body = body.child(page);
    }
    body
}

/// `◀ 1/2 ▶`, the pager of the cards, with the page in orange. It never wraps, and
/// its signs stay in place while the pages turn.
fn pager(index: usize, count: usize) -> El {
    if count == 0 {
        return flag("no matches", MUTED).label("No matches").role("status");
    }
    let turn = |key: &str, name: &str, sign: &str, to: Option<usize>| {
        let turned = control(key, name, move |s: &mut State| {
            if let (Some(Ok(book)), Some(to)) = (s.support.notices.as_mut(), to) {
                book.page = to;
            }
        });
        held(turned, to.is_none())
            .help(name.to_lowercase())
            .description("")
            .size(28., 28.)
            .px(0.)
            .border(1., Color::TRANSPARENT)
            .child(mono(sign).group_color(INK).a11y_hidden())
    };
    let shown = (index + 1).to_string();
    let ink = vec![rune::Span::new(0, shown.len()).color(ORANGE)];
    let digits = COLUMN * (2 * count.to_string().len() + 1) as f32;
    let next = Some(index + 1).filter(|to| *to < count);
    row()
        .shrink_by(0.)
        .center_y()
        .child(turn(
            "credits-prev",
            "Previous page",
            "◀",
            index.checked_sub(1),
        ))
        .child(
            row().w(digits.max(24.)).center().child(
                rune::rich(format!("{shown}/{count}"), ink)
                    .font(LABEL)
                    .color(MUTED)
                    .a11y_value(format!("Page {shown} of {count}"))
                    .role("status"),
            ),
        )
        .child(turn("credits-next", "Next page", "▶", next))
}

/// A part of a page of notices, which is plain text. The rows only stand in
/// for its lines of `=` and `-` and for its blank lines. Every word is shown.
#[derive(Debug, PartialEq)]
enum Piece<'a> {
    /// A title between two lines of `=` or `-`.
    Title(&'a str),
    /// A component, and what is known about it.
    Entry(&'a str, Vec<&'a str>),
    /// License text, and whatever else a page may hold.
    Text(String),
}

impl Piece<'_> {
    fn draw(self) -> El {
        let pane = col().w_full().px(12.).py(9.).gap(3.);
        let words = |text: String| mono(text).w_full().wrap().selectable(true);
        match self {
            Self::Title(title) => pane.child(heading(title).w_full().wrap().selectable(true)),
            Self::Entry(name, fields) => pane
                .child(label(name).w_full().wrap().selectable(true))
                .child(words(fields.join("\n"))),
            Self::Text(text) => pane.child(words(text).color(INK)),
        }
    }
}

fn pieces(page: &str) -> Vec<Piece<'_>> {
    let edge = |line: &str| {
        line.len() >= 8 && (line.bytes().all(|b| b == b'=') || line.bytes().all(|b| b == b'-'))
    };
    // `  License:   MIT`, as the generator of the notices writes it.
    let field = |line: &str| {
        line.strip_prefix("  ")
            .and_then(|rest| rest.split_once(':'))
            .is_some_and(|(name, _)| {
                !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphabetic())
            })
    };
    let lines: Vec<&str> = page.lines().map(str::trim_end).collect();
    let (mut out, mut text) = (Vec::new(), Vec::new());
    let flush = |text: &mut Vec<&str>, out: &mut Vec<Piece>| {
        let whole = text.join("\n");
        text.clear();
        let whole = whole.trim_matches('\n');
        if !whole.is_empty() {
            out.push(Piece::Text(whole.to_owned()));
        }
    };
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at];
        let after = lines.get(at + 1).copied().unwrap_or_default();
        if edge(line) {
            flush(&mut text, &mut out);
            // A page can start or end inside a title. What is left of it is text.
            let titled = !after.is_empty() && lines.get(at + 2).is_some_and(|line| edge(line));
            if titled {
                out.push(Piece::Title(after.trim()));
            }
            at += if titled { 3 } else { 1 };
        } else if !line.is_empty() && !line.starts_with(' ') && field(after) {
            flush(&mut text, &mut out);
            let fields: Vec<&str> = lines[at + 1..]
                .iter()
                .take_while(|line| field(line))
                .map(|line| line.trim_start())
                .collect();
            at += 1 + fields.len();
            out.push(Piece::Entry(line, fields));
        } else {
            text.push(line);
            at += 1;
        }
    }
    flush(&mut text, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::support::Book;
    use rune::{App, AppSpec, Env, Runtime};

    /// The real view with no window, file, settings or engine.
    fn show(scale: u32, size: (f32, f32)) -> Runtime<State> {
        let app = App::new(AppSpec::new(
            "PatchTray notices tests",
            size,
            State::default,
            crate::ui::view,
        ));
        let mut rt = app
            .init(move || {
                let mut s = State {
                    dialog: Dialog::Notices,
                    ..State::default()
                };
                s.settings.preferences.ui_scale = scale;
                s.support.notices = Some(Ok(Book::from_text(&PAGE.repeat(30))));
                s
            })
            .on_key_capture(State::key_first)
            .headless_runtime(size, Env::new(true, 1.));
        rt.frame(0.);
        rt
    }

    #[test]
    fn a_notice_stays_readable_in_a_small_window() {
        for (scale, size) in [
            (100, (1280., 800.)),
            (100, (533., 400.)),
            (150, (533., 400.)),
        ] {
            let rt = show(scale, size);
            let issues = crate::ui::heard::audit(&rt);
            assert!(issues.is_empty(), "{size:?}/{scale}: {issues:?}");
            let all = rt.elements();
            let text = all
                .iter()
                .find(|e| e.key.as_deref() == Some("credits-text-0"));
            let [_, _, width, height] = text.expect("text").rect;
            assert!(
                width >= 250. && height >= 150.,
                "{size:?}/{scale}: {width} by {height}"
            );
        }
    }

    const PAGE: &str = "PatchTray for Windows\n\n\
        ================\n3. RUST CRATES\n================\n\n\
        serde 1.0.0\n  License:   MIT OR Apache-2.0\n  Texts:     [1] [2]\n\n\
        toml 0.8.0\n  License:   MIT\n\n\
        ----------------\n[1] LICENSE-MIT from serde 1.0.0\n----------------\n\n\
        Permission is hereby granted.\n\n  1. Keep: this notice.\n     - and this list\n";

    #[test]
    fn a_page_of_notices_becomes_rows() {
        assert_eq!(
            pieces(PAGE),
            [
                Piece::Text("PatchTray for Windows".into()),
                Piece::Title("3. RUST CRATES"),
                Piece::Entry(
                    "serde 1.0.0",
                    vec!["License:   MIT OR Apache-2.0", "Texts:     [1] [2]"]
                ),
                Piece::Entry("toml 0.8.0", vec!["License:   MIT"]),
                Piece::Title("[1] LICENSE-MIT from serde 1.0.0"),
                Piece::Text(
                    "Permission is hereby granted.\n\n  1. Keep: this notice.\n     - and this list"
                        .into()
                ),
            ]
        );
    }

    /// These are legal notices, and a page may be cut at any line.
    #[test]
    fn no_word_of_a_notice_is_lost_wherever_a_page_is_cut() {
        fn words(text: &str) -> Vec<String> {
            text.split_whitespace()
                .filter(|word| !word.bytes().all(|b| b == b'=' || b == b'-') || word.len() < 8)
                .map(str::to_owned)
                .collect()
        }
        let lines: Vec<&str> = PAGE.split_inclusive('\n').collect();
        for cut in 0..=lines.len() {
            for page in [lines[..cut].concat(), lines[cut..].concat()] {
                let mut shown = String::new();
                for piece in pieces(&page) {
                    match piece {
                        Piece::Title(title) => shown += title,
                        Piece::Entry(name, fields) => {
                            shown += &format!("{name}\n{}", fields.join("\n"))
                        }
                        Piece::Text(text) => shown += &text,
                    }
                    shown.push('\n');
                }
                assert_eq!(words(&shown), words(&page), "cut at line {cut}");
            }
        }
    }
}
