use super::*;

pub(super) fn about(s: &State) -> El {
    let copy = button("copy-diagnostics", "copy diagnostics", |_| {}).on_press(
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
    col().w_full().gap(12.)
        .child(heading(concat!("PatchTray  ", env!("CARGO_PKG_VERSION"))))
        .child(mono("Windows   /   Rune   /   JUCE   /   VST3"))
        .child(para("VST is a registered trademark of Steinberg Media Technologies GmbH."))
        .child(row().w_full().gap(8.).flex_wrap()
            .child(button("credits", "third-party notices", State::read_credits))
            .child(button("about-updates", "updates", |s| s.open(Dialog::Updates)))
            .child(button("about-prefs", "preferences", |s| s.open(Dialog::Preferences))))
        .child(rule())
        .child(label("diagnostic snapshot"))
        .child(para("This report omits names, file paths and account details. It stays on this computer until you choose to share it."))
        .child(row().w_full().gap(8.).center_y().flex_wrap().child(copy)
            .child(button("refresh-report", "refresh", State::refresh_report))
            .children(s.support.copied.then(||mono("copied").role("status").color(GREEN))))
        .child(mono(&s.support.report).color(INK).selectable(true).w_full().wrap())
}

pub(super) fn notices(s: &State) -> El {
    let mut body = col().w_full().grow(1.).min_h(0.).padding(16.).gap(12.);
    let back = button("credits-back", "about", |s| s.open(Dialog::About)).autofocus();
    let book = match &s.support.notices {
        Some(Ok(book)) => book,
        Some(Err(reason)) => return body.child(para(reason).role("status")).child(back),
        None => {
            return body
                .child(para("Reading bundled notices…").role("status"))
                .child(back)
        }
    };
    let matches = book.results();
    let count = matches.len();
    let index = book.page.min(count.saturating_sub(1));
    let number = matches.get(index).copied();
    body = body
        .child(
            field(
                "field-credits",
                "Find a library or license",
                &book.query,
                |s| {
                    let book = s.support.notices.as_mut().unwrap().as_mut().unwrap();
                    book.page = 0;
                    &mut book.query
                },
            )
            .w_full()
            .autofocus()
            // The notices load after the dialog opens, and that moves "about".
            .on_mount(|_: &mut State, tx: &mut Tx| {
                tx.focus("field-credits", tx.focus_visible());
            }),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .flex_wrap()
                .child(back)
                .child(spacer())
                .child(
                    mono(if count == 0 {
                        "no matches".into()
                    } else {
                        format!("page {} of {count}", index + 1)
                    })
                    .role("status"),
                )
                .child(
                    button("credits-prev", "previous", |s| {
                        if let Some(Ok(book)) = s.support.notices.as_mut() {
                            book.page = book.page.saturating_sub(1);
                        }
                    })
                    .pending(index == 0),
                )
                .child(
                    button("credits-next", "next", |s| {
                        if let Some(Ok(book)) = s.support.notices.as_mut() {
                            book.page += 1;
                        }
                    })
                    .pending(index + 1 >= count),
                ),
        )
        .child(rule());
    if let Some(ix) = number {
        body = body.child(
            scroll(&format!("credits-text-{ix}"))
                .label(format!("Notice page {}", ix + 1))
                .focusable(true)
                .child(
                    mono(&book.pages[ix as usize])
                        .color(INK)
                        .w_full()
                        .wrap()
                        .selectable(true),
                ),
        );
    }
    body
}
