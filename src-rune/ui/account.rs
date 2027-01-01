//! License and account panel. One task shows at a time: the current plan, a
//! deactivation prompt, or email recovery. Its dialog supplies the scrolling,
//! and has the `actions` of the task at its foot.
use super::dialogs::{answer, badge, foot, large, ANSWER_GAP, MESSAGE, ROOMY};
use super::*;
use crate::{graph_policy, license_manager};
use rune::{Autofill, TxHandler};

pub(super) fn panel(s: &State) -> El {
    let panel = col().key("license-panel").w_full().gap(16.);
    if s.recovering {
        // One task of its own, which its card names. Where the plan stood is the
        // room that a low window needs for the field.
        panel.children(note(s)).child(recovery(s))
    } else if s.account.confirming && s.license.is_pro {
        // The dialog is only this question now, with its title.
        panel.child(confirm()).children(note(s))
    } else {
        panel.child(header(s)).children(note(s)).child(plan(s))
    }
}
/// The foot of the dialog. The page of a free license has none: what it offers
/// is beside what it is about. In a foot that is not `width` enough for all the
/// words two answers share a line in fewer, and their names say the rest.
pub(super) fn actions(s: &State, width: f32) -> Option<El> {
    let foot = foot();
    let narrow = width < ROOMY;
    if s.recovering {
        // As close as the four of them have to be for one line at 533 x 400, or a
        // second line would push the last words of the page out of sight.
        let close = |button: El| if width < 570. { button.px(8.) } else { button };
        let foot = if width < 570. { foot.gap(8.) } else { foot };
        let foot = foot.child(close(step(
            s,
            "license-recovery-cancel",
            "Cancel",
            Look::Plain,
            State::cancel_recovery,
        )));
        if s.account.sent.is_none() {
            return Some(foot.child(close(request(
                s,
                "license-send",
                "Email me a code",
                "Sending…",
                Look::Main,
                State::send_recovery_code,
            ))));
        }
        // Short, so that all four are side by side. Their names say the rest.
        let named = |button: El, key, name: &str| {
            let button = close(button);
            if s.account.work == Some(key) {
                button
            } else {
                button.label(name.to_owned())
            }
        };
        let email = step(
            s,
            "license-other-email",
            "Other email",
            Look::Plain,
            State::change_recovery_email,
        );
        let code = request(
            s,
            "license-resend",
            "New code",
            "Sending…",
            Look::Plain,
            State::send_recovery_code,
        );
        let replace = request(
            s,
            "license-replace",
            "Replace key",
            "Replacing…",
            Look::Main,
            State::recover_license,
        );
        return Some(
            foot.child(named(email, "license-other-email", "Use another email"))
                .child(named(code, "license-resend", "Send a new code"))
                .child(named(
                    replace,
                    "license-replace",
                    "Replace key and activate",
                )),
        );
    }
    if s.license.is_pro && s.account.confirming {
        let keep = step(
            s,
            "license-keep",
            "Keep Pro",
            Look::Plain,
            State::keep_license,
        );
        let give_up = request(
            s,
            "license-deactivate-now",
            "Deactivate",
            "Deactivating…",
            Look::Loss,
            State::deactivate_license,
        );
        return Some(
            foot.child(
                keep.on_press(answer("license-keep", State::keep_license))
                    .autofocus(),
            )
            .child(give_up.on_press(answer("license-deactivate-now", State::deactivate_license))),
        );
    }
    if s.license.is_pro {
        let short = "Deactivate…";
        let whole = "Deactivate this device…";
        let give_up = step(
            s,
            "license-deactivate",
            if narrow { short } else { whole },
            Look::Loss,
            State::ask_deactivate,
        );
        return Some(
            foot.child(refresh(s, Look::Plain, narrow))
                .child(give_up.label(whole)),
        );
    }
    // A stored license that is not active: another check may be all it needs.
    let look = if typed(s) { Look::Plain } else { Look::Main };
    let stored = s.license_managed() || s.license.status.is_some();
    stored.then(|| foot.child(refresh(s, look, false)))
}
/// Whether there is a key to activate, which is then what the page asks for.
fn typed(s: &State) -> bool {
    !s.key.text.trim().is_empty()
}

// The parts that this dialog shares with updates and about.

/// A `fact` of a `fact_list`, which is one item for a screen reader.
pub(super) fn item(name: &str, value: String) -> El {
    let shown = readout(value.clone()).w_full().wrap_anywhere();
    item_with(name, &value, shown)
}
pub(super) fn item_with(name: &str, said: &str, shown: El) -> El {
    el().key(name.to_owned())
        .role("listitem")
        .label(format!("{name}: {said}"))
        .min_w(0.)
        .child(fact(name, shown).w_full().a11y_hidden())
}
/// Facts side by side, or under each other where that would cut them short.
pub(super) fn fact_list(name: &str) -> El {
    el().role("list")
        .label(name.to_owned())
        .w_full()
        .auto_fit_columns(180.)
        .gap(12.)
}
/// What an action came to: the state first, then the words for it. The handlers
/// announce the words themselves, so this is not a live region too.
pub(super) fn report(key: &str, name: &str, ink: Color, message: &str) -> El {
    outcome(key, name, ink, label(message))
}
/// The same with the text itself, for one that nothing else announces.
pub(super) fn outcome(key: &str, name: &str, ink: Color, words: El) -> El {
    state(name, ink)
        .key(key.to_owned())
        .child(words.w_full().wrap().selectable(true))
}
/// The answers at the foot of a part, the one it asks for last. They wrap
/// where they do not fit side by side.
pub(super) fn answers() -> El {
    row().w_full().gap(ANSWER_GAP).flex_wrap().justify_end()
}
/// What a card is about, inside it: `patchtray pro`. The head of the page is above.
pub(super) fn title(words: impl Into<String>) -> El {
    heading(words)
        .font(HEAD)
        .level(3)
        .text_case(TextCase::Lowercase)
        .w_full()
        .wrap()
}
/// Something to read with a control at its right, or below it in a narrow dialog.
pub(super) fn beside(words: El, control: El) -> El {
    row()
        .w_full()
        .gap(12.)
        .flex_wrap()
        .center_y()
        .child(words.grow(1.).flex_basis(230.).min_w(0.))
        .child(control)
}

fn header(s: &State) -> El {
    // The card below names the plan, so the badge is only for the eye.
    row()
        .w_full()
        .gap(12.)
        .center_y()
        .child(lead("License management").grow(1.))
        .child(badge(s.license.is_pro))
}

fn note(s: &State) -> Option<El> {
    if s.account.note.is_empty() {
        return None;
    }
    let (name, ink) = if s.account.error {
        ("error", DANGER)
    } else if s.licensing {
        ("working", ORANGE)
    } else {
        ("done", GREEN)
    };
    Some(report("license-note", name, ink, &s.account.note))
}

fn plan(s: &State) -> El {
    let managed = s.license_managed();
    let page = |key: &str| col().key(key.to_owned()).w_full().gap(12.);
    let card = || card().child(title(s.license.edition.clone()));
    if s.license.is_pro {
        let page = page("license-pro").child(card().child(facts(s)));
        return if managed {
            page
        } else {
            page.child(lost_key(s))
        };
    }
    if managed {
        return page("license-managed").child(card().child(facts(s)));
    }
    if s.license.status.is_some() {
        return page("license-lapsed")
            .child(
                card()
                    .child(fact_list("License details").children(status(s)))
                    .child(answers().child(buy(s, "Renew PatchTray Pro", Look::Plain))),
            )
            .child(key_entry(s, false))
            .child(lost_key(s));
    }
    page("license-free")
        .child(
            card().child(limits()).child(
                buy(
                    s,
                    "Get PatchTray Pro",
                    if typed(s) { Look::Plain } else { Look::Main },
                )
                .w_full(),
            ),
        )
        .child(key_entry(s, true))
        .child(lost_key(s))
}

fn limits() -> El {
    // The two amounts move under the name together in a narrow dialog.
    let cells = |name: El, free: El, pro: El| {
        row()
            .w_full()
            .gap(8.)
            .flex_wrap()
            .center_y()
            .child(name.grow(1.).flex_basis(170.).min_w(0.))
            .child(
                row()
                    .gap(8.)
                    .child(row().w(92.).child(free))
                    .child(row().w(108.).child(pro)),
            )
            .a11y_hidden()
    };
    let line = |name: &str, free: String, pro: &str| {
        col()
            .role("listitem")
            .label(format!("{name}: {free} on Free, {pro} on Pro"))
            .w_full()
            .child(rule())
            .child(
                cells(
                    // Read from the name of the row.
                    label(name.replace("plug-in", "plugin")).wrap(),
                    mono(free),
                    flag(&pro.to_lowercase(), INK),
                )
                .py(7.),
            )
    };
    let ports = graph_policy::FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION;
    col()
        .role("list")
        .label("Free and Pro limits")
        .w_full()
        .child(cells(el(), tiny("free").color(MUTED), tiny("pro").color(ORANGE)).pb(6.))
        .child(line(
            "VST3 plug-ins in a patch",
            graph_policy::FREE_TIER_VST3_NODE_LIMIT.to_string(),
            "Unlimited",
        ))
        .child(line(
            "Device inputs and outputs",
            format!("{ports} of each"),
            "Unlimited",
        ))
        .child(line("Saved presets", "1".into(), "Unlimited"))
}

fn key_entry(s: &State, first: bool) -> El {
    let shown = s.key.is_revealed();
    let input = field("license-key", "License key", &s.key, |s| &mut s.key)
        .placeholder("PT-XXXX-XXXX-XXXX-XXXX", DIM)
        .autofill(Autofill::Off)
        .description("Paste it from your purchase email. It activates Pro on this device.")
        .read_only(s.licensing)
        .on_submit(State::activate_license);
    // A page asks for one thing: Pro or a refresh, until there is a key. Where that is a
    // refresh, the keyboard starts there.
    let input = if first || typed(s) {
        input.autofocus()
    } else {
        input
    };
    let look = if typed(s) { Look::Main } else { Look::Plain };
    card()
        .child(lead(if first {
            "Have a license key?"
        } else {
            "Use a different key"
        }))
        .child(entry(
            "License key",
            input,
            [
                reveal("license-key-show", "license key", shown, State::toggle_key),
                request(
                    s,
                    "license-activate",
                    "Activate",
                    "Activating…",
                    look,
                    State::activate_license,
                ),
            ],
        ))
}

fn facts(s: &State) -> El {
    let info = &s.license;
    let mut rows: Vec<(&str, String)> = Vec::new();
    if let Some(name) = &info.customer_name {
        rows.push(("Name", name.clone()));
    }
    if let Some(email) = &info.customer_email {
        rows.push(("Email", email.clone()));
    }
    if let Some(count) = info.max_activations {
        rows.push(("Devices", format!("Up to {count}")));
    }
    if s.license_managed() {
        rows.push(("Managed by", "Your administrator".into()));
    }
    if let Some(until) = info.valid_until.filter(|_| info.is_pro) {
        rows.push(("Offline use", offline(until, license_manager::now_unix())));
    }
    fact_list("License details")
        .children(status(s))
        .children(rows.into_iter().map(|(name, value)| item(name, value)))
}
/// Whether Pro is active here, and what stands against it.
fn status(s: &State) -> Vec<El> {
    let (word, ink) = if s.license.is_pro {
        ("active", GREEN)
    } else {
        ("pro inactive", ORANGE)
    };
    let why = s.license.status.as_deref().filter(|_| !s.license.is_pro);
    let why = why.map(|status| item("Reason", standing(status)));
    let status = item_with("Status", word, lamp(word, ink));
    std::iter::once(status).chain(why).collect()
}

fn refresh(s: &State, look: Look, short: bool) -> El {
    let whole = "Refresh license";
    let button = request(
        s,
        "license-refresh",
        if short { "Refresh" } else { whole },
        "Checking…",
        look,
        State::refresh_license,
    )
    .autofocus();
    if s.account.work == Some("license-refresh") {
        button
    } else {
        button.label(whole)
    }
}

fn confirm() -> El {
    let text = [
        "This frees the activation for another computer and returns this one to Free. It needs an internet connection.",
        "Your presets stay on disk. Free can use one of them, and larger patches need Pro before they can be applied again.",
        "Keep your license key handy: you'll need it to activate this device again.",
    ];
    col().key("license-confirm").w_full().child(
        col()
            .key(MESSAGE)
            .w_full()
            .gap(12.)
            .children(text.map(para)),
    )
}

fn lost_key(s: &State) -> El {
    let title = if s.license.is_pro {
        "Lost or shared your key?"
    } else {
        "Lost your key?"
    };
    card().child(beside(
        lead(title),
        step(
            s,
            "license-recover",
            "Recover by email",
            Look::Plain,
            State::start_recovery,
        ),
    ))
}

fn recovery(s: &State) -> El {
    let page = |key: &str| {
        card()
            .key(key.to_owned())
            .role("group")
            .label("Recover your license")
    };
    // Focus goes to the field, which can be below what a low window shows.
    let shows = |page: El, field: &'static str| {
        page.on_mount(move |_: &mut State, tx: &mut Tx| tx.scroll_into_view(field))
    };
    let Some(sent) = &s.account.sent else {
        return shows(page("license-recovery-email"),"license-email").child(lead("Recover your license"))
            .child(entry("Purchase email",
                field("license-email","Purchase email",&s.email,|s|&mut s.email)
                    .placeholder("you@example.com",DIM).autofill(Autofill::Email)
                    .description("We'll email a code. For privacy, the reply is the same whether or not we find a license.")
                    .read_only(s.licensing).autofocus()
                    .on_submit(State::send_recovery_code),[]));
    };
    shows(page("license-recovery-code"), "license-code")
        .child(lead("Enter your recovery code"))
        .child(para(sent.clone()))
        .child(entry(
            "Recovery code",
            field("license-code", "Recovery code", &s.code, |s| &mut s.code)
                .placeholder("XXXXX-XXXXX", DIM)
                .autofill(Autofill::OneTimeCode)
                .described_by("license-code-help")
                .read_only(s.licensing)
                .autofocus()
                .on_submit(State::recover_license),
            [reveal(
                "license-code-show",
                "recovery code",
                s.code.is_revealed(),
                State::toggle_code,
            )],
        ))
        // It costs the other devices their activation, so it reads as a sentence.
        .child(
            para("Replaces your key and signs out your other devices.")
                .key("license-code-help")
                .color(INK),
        )
}

/// A field under its small label, with its controls beside it, or below it in
/// a narrow dialog. The field carries the same name for a screen reader.
fn entry<const N: usize>(name: &str, input: El, controls: [El; N]) -> El {
    col()
        .w_full()
        .gap(6.)
        .child(tiny(name.to_lowercase()).a11y_hidden())
        .child(
            row()
                .w_full()
                .gap(8.)
                .flex_wrap()
                .child(input.grow(1.).flex_basis(200.).min_w(0.))
                .children(controls),
        )
}

/// How much an action asks for attention.
#[derive(Clone, Copy)]
enum Look {
    Plain,
    /// The one a page asks for. There is never a second.
    Main,
    /// It gives something up.
    Loss,
}

/// License actions move focus, so they take the transaction. While one runs
/// they all stay in the Tab order, and the pressed one keeps its focus.
fn step(s: &State, key: &str, name: &str, look: Look, action: fn(&mut State, &mut Tx)) -> El {
    let base = match look {
        Look::Plain => button(key, name, |_| {}),
        Look::Main => primary(key, name, |_| {}),
        Look::Loss => danger(key, name, |_| {}),
    };
    large(base)
        .on_press(TxHandler::new(action))
        .pending(s.licensing)
}

/// A step that waits for the license service, and says so while it does.
fn request(
    s: &State,
    key: &str,
    name: &str,
    pending: &str,
    look: Look,
    action: fn(&mut State, &mut Tx),
) -> El {
    step(
        s,
        key,
        if s.account.work == Some(key) {
            pending
        } else {
            name
        },
        look,
        action,
    )
}

fn buy(s: &State, name: &str, look: Look) -> El {
    // The arrow says to the eye what the name says in words.
    let drawn = format!("{name} ↗");
    step(s, "license-buy", &drawn, look, State::open_pricing)
        .role("link")
        .label(format!("{name}, opens patchtray.io in your browser"))
        .data(crate::app::steady::Once)
}

/// Shows what is typed in a field, or hides it again. Its name changes with its word, so it
/// is not a switch: `hide` that is on would say that it is hidden.
fn reveal(key: &str, what: &str, shown: bool, action: fn(&mut State)) -> El {
    let word = if shown { "Hide" } else { "Show" };
    large(button(key, word, action)).label(format!("{word} {what}"))
}

/// Why a stored license isn't active, in a few words.
fn standing(status: &str) -> String {
    match status {
        "offline_grace_expired" => "Online check needed".into(),
        "expired" => "Expired".into(),
        "revoked" => "Key replaced or revoked".into(),
        "invalid" | "invalid_lease" => "Not confirmed on this device".into(),
        other => sentence(&other.replace('_', " ")),
    }
}

fn offline(until: i64, now: i64) -> String {
    match until.saturating_sub(now) {
        left if left <= 0 => "Refresh needed".into(),
        left if left < 86_400 => "Less than a day left".into(),
        left if left < 172_800 => "1 day left".into(),
        left => format!("{} days left", left / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec, Env, Key, KeyEvent, Runtime};
    #[test]
    fn offline_time_is_plain_and_never_overstated() {
        assert_eq!(offline(100, 100), "Refresh needed");
        assert_eq!(offline(86_399, 0), "Less than a day left");
        assert_eq!(offline(86_400, 0), "1 day left");
        assert_eq!(offline(3 * 86_400 - 1, 0), "2 days left");
        assert_eq!(offline(3 * 86_400, 0), "3 days left");
    }
    #[test]
    fn every_stored_status_reads_as_a_few_words() {
        for status in [
            "offline_grace_expired",
            "expired",
            "revoked",
            "invalid_lease",
            "payment_failed",
        ] {
            let text = standing(status);
            assert!(text.starts_with(char::is_uppercase), "{text}");
            assert!(!text.contains(['.', '_']) && text.len() < 32, "{text}");
        }
    }

    /// Every page the panel can show, each with its longest usual text.
    const PAGES: [&str; 9] = [
        "free",
        "lapsed",
        "managed",
        "pro",
        "pro managed",
        "confirm",
        "email",
        "code",
        "working",
    ];
    fn page(s: &mut State, name: &str) {
        let info = &mut s.license;
        if name != "free" {
            info.status = Some("offline_grace_expired".into());
            info.customer_name = Some("An example of a rather long customer name".into());
            info.customer_email = Some(format!("{}@example.com", "long".repeat(16)));
            info.max_activations = Some(3);
            info.valid_until = Some(license_manager::now_unix() + 9 * 86_400);
        }
        if matches!(name, "managed" | "pro managed") {
            info.management_mode = Some("admin".into());
        }
        if matches!(name, "pro" | "pro managed" | "confirm") {
            info.is_pro = true;
            info.edition = "PatchTray Pro".into();
        }
        s.account.confirming = name == "confirm";
        s.recovering = matches!(name, "email" | "code");
        if name == "code" {
            s.account.sent = Some("If that address has a license, a code is on its way.".into());
        }
        if name == "working" {
            s.licensing = true;
            s.account.work = Some("license-activate");
        }
    }
    /// The real view with no window, network, stored license or engine.
    fn show(name: &'static str, note: bool, scale: u32, size: (f32, f32)) -> Runtime<State> {
        let app = App::new(AppSpec::new(
            "PatchTray license panel tests",
            size,
            State::default,
            crate::ui::view,
        ));
        let mut rt = app
            .init(move || {
                let mut s = State {
                    dialog: Dialog::License,
                    ..State::default()
                };
                s.settings.preferences.ui_scale = scale;
                page(&mut s, name);
                if note {
                    s.account.error = true;
                    s.account.note = "A long example of a problem that has to wrap inside the panel instead of running past its edge.".into();
                }
                s
            })
            .on_key_capture(State::key_first).headless_runtime(size, Env::new(true, 1.));
        rt.frame(0.);
        rt
    }

    #[test]
    fn every_page_is_named_and_stays_inside_the_panel() {
        let mut issues = vec![];
        for name in PAGES {
            for (note, scale, size) in [
                (false, 100, (1280., 800.)),
                (true, 100, (533., 400.)),
                (true, 150, (533., 400.)),
            ] {
                let rt = show(name, note, scale, size);
                let at = format!("{name}/{}/{scale}", size.0);
                issues.extend(
                    crate::ui::heard::audit(&rt)
                        .iter()
                        .map(|i| format!("{at}: {i:?}")),
                );
                let all = rt.elements();
                let [left, _, width, _] = all
                    .iter()
                    .find(|e| e.key.as_deref() == Some("license-panel"))
                    .expect("panel")
                    .rect;
                for e in all.iter().filter(|e| e.path.contains("license-panel/")) {
                    if e.rect[0] < left - 0.6 || e.rect[0] + e.rect[2] > left + width + 0.6 {
                        issues.push(format!("{at}: {} is too wide", e.path));
                    }
                }
            }
        }
        assert!(issues.is_empty(), "{}", issues.join("\n"));
    }

    /// The badge, the light and the colours only repeat this.
    #[test]
    fn a_screen_reader_hears_the_plan_and_whether_it_is_active() {
        for (name, title, status) in [
            ("free", "PatchTray Free", None),
            ("managed", "PatchTray Free", Some("Status: pro inactive")),
            ("pro", "PatchTray Pro", Some("Status: active")),
        ] {
            let all = show(name, false, 100, (1280., 800.)).elements();
            assert!(
                all.iter()
                    .any(|e| e.role == "heading" && e.text.as_deref() == Some(title)),
                "{name} has no title"
            );
            let said = all.iter().filter_map(|e| e.label.as_deref());
            let said = said.into_iter().find(|label| label.starts_with("Status:"));
            assert_eq!(said, status, "{name}");
        }
    }

    fn focused(rt: &Runtime<State>) -> Option<String> {
        rt.elements().into_iter().find(|e| e.focused)?.key
    }

    /// Return does what the page asks for, or a key can be pasted at once.
    #[test]
    fn every_page_starts_on_what_it_asks_for() {
        for (name, first) in [
            ("free", "license-key"),
            ("lapsed", "license-refresh"),
            ("managed", "license-refresh"),
            ("pro", "license-refresh"),
            ("confirm", "license-keep"),
            ("email", "license-email"),
            ("code", "license-code"),
        ] {
            for size in [(1280., 800.), (533., 400.)] {
                let mut rt = show(name, false, 100, size);
                rt.frame(0.02);
                assert_eq!(focused(&rt).as_deref(), Some(first), "{name} {size:?}");
            }
        }
        // Without a host, a request leaves a note that it can't run.
        let mut rt = show("lapsed", false, 100, (1280., 800.));
        rt.key(KeyEvent::from(Key::Enter));
        rt.frame(0.02);
        let note = &rt.state.account.note;
        assert!(!note.is_empty() && !note.contains("key"), "{note}");
        // With a key in the field, that is what it asks for. To type one, or to take it out
        // again, leaves the keyboard there.
        let mut rt = show("lapsed", false, 100, (1280., 800.));
        rt.update(|s, tx| s.steady.tab_to(tx, "license-key", true));
        for key in [Key::Text("P".into()), Key::Text("T".into()), Key::Backspace] {
            rt.key(KeyEvent::from(key));
            rt.frame(0.02);
            rt.frame(0.02);
            assert_eq!(focused(&rt).as_deref(), Some("license-key"));
        }
        assert_eq!(rt.state.key.text, "P");
        rt.update(|s, _| s.dialog = Dialog::None);
        rt.frame(0.02);
        rt.update(|s, _| s.dialog = Dialog::License);
        rt.frame(0.02);
        rt.frame(0.02);
        assert_eq!(focused(&rt).as_deref(), Some("license-key"));
    }

    /// The button beside a key or a code reads `show` or `hide`. A voice command says that.
    #[test]
    fn what_hides_a_key_again_is_named_so() {
        for (name, key, what) in [
            ("free", "license-key-show", "license key"),
            ("lapsed", "license-key-show", "license key"),
            ("code", "license-code-show", "recovery code"),
        ] {
            let mut rt = show(name, false, 100, (1280., 800.));
            for word in ["Show", "Hide", "Show"] {
                let heard = crate::ui::heard::hear(&rt, key);
                assert_eq!(heard.name, format!("{word} {what}"), "{name}");
                assert_eq!(heard.kind, "Button", "{name}, {word}");
                let issues = crate::ui::heard::audit(&rt);
                assert!(issues.is_empty(), "{name}, {word}: {issues:?}");
                let tree = rt.accessibility_tree();
                let mut nodes = tree.nodes.iter();
                let (_, node) = nodes.find(|(_, n)| n.author_id() == Some(key)).unwrap();
                assert_eq!(node.toggled(), None, "{name}, {word}");
                rt.update(move |s, tx| s.steady.tab_to(tx, key, true));
                rt.frame(0.02);
                rt.key(KeyEvent::from(Key::Enter));
                rt.frame(0.02);
                rt.frame(0.02);
            }
        }
    }

    #[test]
    fn a_double_click_never_gives_up_the_activation() {
        for (scale, size) in [
            (100, (1280., 800.)),
            (100, (800., 600.)),
            (100, (533., 400.)),
            (150, (860., 560.)),
        ] {
            let mut rt = show("pro", false, scale, size);
            let click = |rt: &mut Runtime<State>, (x, y)| {
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.02);
            };
            let shown = |rt: &mut Runtime<State>, key: &str| {
                rt.update(|s, tx| s.steady.tab_to(tx, key, true));
                rt.frame(0.02);
                rt.frame(0.02);
                rt.find(key).unwrap()
            };
            let at = shown(&mut rt, "license-deactivate");
            click(&mut rt, at);
            click(&mut rt, at);
            // Wherever the answers are drawn, a click this soon is no answer.
            for key in ["license-deactivate-now", "license-keep"] {
                let at = shown(&mut rt, key);
                click(&mut rt, at);
                assert!(rt.state.account.confirming, "{key} {size:?}");
                assert!(rt.state.account.note.is_empty(), "{key} {size:?}");
            }
            for _ in 0..30 {
                rt.frame(0.02);
            }
            // Without a host, a request leaves a note that it can't run.
            let at = shown(&mut rt, "license-deactivate-now");
            click(&mut rt, at);
            assert!(!rt.state.account.note.is_empty(), "{size:?}");
        }
    }
}
