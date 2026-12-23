//! License and account panel. One task shows at a time: the current plan, a
//! deactivation prompt, or email recovery. Its dialog supplies the scrolling.
use super::*;
use crate::{graph_policy, license_manager};
use rune::{Autofill, TxHandler};

const NAME: TextStyle = TextStyle::new(13., 560.);

pub(super) fn panel(s: &State) -> El {
    let body = if s.recovering {
        recovery(s)
    } else if s.account.confirming && s.license.is_pro {
        confirm(s)
    } else {
        plan(s)
    };
    col()
        .key("license-panel")
        .w(560.)
        .max_w_full()
        .gap(18.)
        .child(header(s))
        .children(note(s))
        .child(body)
}

fn header(s: &State) -> El {
    // The edition already names the plan. This adds only what it leaves out.
    let state = if s.license.is_pro {
        Some(("[ ACTIVE ]", ORANGE))
    } else if s.license.status.is_some() {
        Some(("[ PRO INACTIVE ]", MUTED))
    } else {
        None
    };
    row()
        .w_full()
        .gap(12.)
        .items_center()
        .child(section(s.license.edition.clone()))
        .child(spacer())
        .children(state.map(|(name, ink)| mono(name).color(ink)))
}

// Handlers announce these words themselves, so this isn't a live region too.
fn note(s: &State) -> Option<El> {
    if s.account.note.is_empty() {
        return None;
    }
    let (ink, edge) = if s.account.error {
        (DANGER, DANGER)
    } else {
        (INK, EDGE)
    };
    Some(
        row()
            .key("license-note")
            .w_full()
            .gap(10.)
            .px(12.)
            .py(10.)
            .fill(SURFACE)
            .border(1., edge)
            .children(s.account.error.then(|| mono("!").color(ink).a11y_hidden()))
            .child(
                text(s.account.note.clone())
                    .font(BODY)
                    .color(ink)
                    .wrap()
                    .grow(1.)
                    .min_w(0.)
                    .selectable(true),
            ),
    )
}

fn plan(s: &State) -> El {
    let managed = s.license_managed();
    let page = |key: &str| col().key(key.to_owned()).w_full().gap(18.);
    if s.license.is_pro {
        let page = page("license-pro").child(facts(s)).child(manage(s));
        return if managed {
            page
        } else {
            page.child(rule()).child(lost_key(s))
        };
    }
    if managed {
        return page("license-managed").child(para(format!(
            "{} Your administrator can renew it. The protected key stays on this device, so refresh here once they have.",
            standing(s.license.status.as_deref()))))
            .child(facts(s))
            .child(row().child(refresh(s,true)));
    }
    if s.license.status.is_some() {
        return page("license-lapsed")
            .child(para(standing(s.license.status.as_deref())))
            .child(
                row()
                    .w_full()
                    .gap(8.)
                    .flex_wrap()
                    .child(refresh(s, true))
                    .child(buy(s, "Renew PatchTray Pro")),
            )
            .child(rule())
            .child(key_entry(s, false))
            .child(rule())
            .child(lost_key(s));
    }
    page("license-free")
        .child(para(
            "Free is yours to keep, with no time limit. Pro raises these limits:",
        ))
        .child(limits())
        .child(row().child(buy(s, "Get PatchTray Pro")))
        .child(rule())
        .child(key_entry(s, true))
        .child(rule())
        .child(lost_key(s))
}

fn limits() -> El {
    let line = |name: &str, free: String, pro: &str| {
        row()
            .role("listitem")
            .label(format!("{name}: {free} on Free, {pro} on Pro"))
            .w_full()
            .gap(12.)
            .py(7.)
            .child(label(name).grow(1.).min_w(0.).a11y_hidden())
            .child(mono(free).w(110.).a11y_hidden())
            .child(mono(pro).color(INK).w(110.).a11y_hidden())
    };
    let ports = graph_policy::FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION;
    col()
        .role("list")
        .label("Free and Pro limits")
        .w_full()
        .child(
            row()
                .w_full()
                .gap(12.)
                .py(7.)
                .a11y_hidden()
                .child(spacer())
                .child(mono("Free").w(110.))
                .child(mono("Pro").w(110.)),
        )
        .child(rule())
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
        .placeholder("PT-XXXX-XXXX-XXXX-XXXX", MUTED)
        .autofill(Autofill::Off)
        .described_by("license-key-help")
        .read_only(s.licensing)
        .autofocus()
        .on_submit(State::activate_license)
        .grow(1.)
        .min_w(0.);
    col()
        .w_full()
        .gap(8.)
        .child(section(if first {
            "Have a license key?"
        } else {
            "Use a different key"
        }))
        .child(caption("License key"))
        .child(
            row()
                .w_full()
                .gap(8.)
                .items_center()
                .child(input)
                .child(reveal(
                    "license-key-show",
                    "Show license key",
                    shown,
                    State::toggle_key,
                ))
                .child(request(
                    s,
                    "license-activate",
                    "Activate",
                    "Activating…",
                    true,
                    State::activate_license,
                )),
        )
        .child(help(
            "license-key-help",
            "Paste it from your purchase email. It activates Pro on this device.",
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
    col()
        .role("list")
        .label("License details")
        .w_full()
        .gap(8.)
        .children(rows.into_iter().map(|(name, value)| {
            row()
                .key(name)
                .role("listitem")
                .label(format!("{name}: {value}"))
                .w_full()
                .gap(12.)
                .child(mono(name).w(110.).a11y_hidden())
                .child(label(value).wrap().grow(1.).min_w(0.).a11y_hidden())
        }))
}

fn manage(s: &State) -> El {
    row()
        .w_full()
        .gap(8.)
        .flex_wrap()
        .child(refresh(s, false))
        .child(step(
            s,
            "license-deactivate",
            "Deactivate this device…",
            false,
            State::ask_deactivate,
        ))
}

fn refresh(s: &State, main: bool) -> El {
    request(
        s,
        "license-refresh",
        "Refresh license",
        "Checking…",
        main,
        State::refresh_license,
    )
    .autofocus()
}

fn confirm(s: &State) -> El {
    col().key("license-confirm").role("group").label("Deactivate this device").w_full().gap(14.)
        .child(section("Deactivate this device?"))
        .child(para("This frees the activation for another computer and returns this one to Free. It needs an internet connection."))
        .child(para("Your presets stay on disk. Free can use one of them, and larger patches need Pro before they can be applied again."))
        .child(para("Keep your license key handy: you'll need it to activate this device again."))
        .child(row().w_full().gap(8.).flex_wrap()
            .child(step(s,"license-keep","Keep Pro",false,State::keep_license).autofocus())
            .child(request(s,"license-deactivate-now","Deactivate","Deactivating…",false,State::deactivate_license)
                .border(1.,DANGER)))
}

fn lost_key(s: &State) -> El {
    let pro = s.license.is_pro;
    col()
        .w_full()
        .gap(8.)
        .child(section(if pro {
            "Lost or shared your key?"
        } else {
            "Lost your key?"
        }))
        .child(para(
            "Confirm your purchase email to get a replacement and activate this device.",
        ))
        .child(row().child(step(
            s,
            "license-recover",
            "Recover by email",
            false,
            State::start_recovery,
        )))
}

fn recovery(s: &State) -> El {
    let page = |key: &str| {
        col()
            .key(key.to_owned())
            .role("group")
            .label("Recover your license")
            .w_full()
            .gap(8.)
    };
    let Some(sent) = &s.account.sent else {
        return page("license-recovery-email").child(section("Recover your license"))
            .child(caption("Purchase email"))
            .child(field("license-email","Purchase email",&s.email,|s|&mut s.email)
                .placeholder("you@example.com",MUTED).autofill(Autofill::Email).w_full()
                .described_by("license-email-help").read_only(s.licensing).on_submit(State::send_recovery_code))
            .child(help("license-email-help","We'll email a code. For privacy, the reply is the same whether or not we find a license."))
            .child(row().w_full().gap(8.).flex_wrap().pt(6.)
                .child(request(s,"license-send","Email me a code","Sending…",true,State::send_recovery_code))
                .child(step(s,"license-recovery-cancel","Cancel",false,State::cancel_recovery)));
    };
    page("license-recovery-code").child(section("Enter your recovery code"))
        .child(para(sent.clone()))
        .child(caption("Recovery code"))
        .child(row().w_full().gap(8.).items_center()
            .child(field("license-code","Recovery code",&s.code,|s|&mut s.code)
                .placeholder("XXXXX-XXXXX",MUTED).autofill(Autofill::OneTimeCode).grow(1.).min_w(0.)
                .described_by("license-code-help").read_only(s.licensing).on_submit(State::recover_license))
            .child(reveal("license-code-show","Show recovery code",s.code.is_revealed(),State::toggle_code)))
        .child(help("license-code-help","Continuing replaces your current key, signs out your other devices and activates this one."))
        .child(row().w_full().gap(8.).flex_wrap().pt(6.)
            .child(request(s,"license-replace","Replace key and activate","Replacing…",true,State::recover_license))
            .child(request(s,"license-resend","Send a new code","Sending…",false,State::send_recovery_code))
            .child(step(s,"license-other-email","Use another email",false,State::change_recovery_email))
            .child(step(s,"license-recovery-cancel","Cancel",false,State::cancel_recovery)))
}

fn section(value: impl Into<String>) -> El {
    heading(value).level(2)
}
fn para(value: impl Into<String>) -> El {
    label(value).color(MUTED).wrap().w_full()
}
fn help(key: &str, value: &str) -> El {
    para(value)
        .key(key.to_owned())
        .font(TextStyle::new(13., 450.))
}
// The field carries the same name for a screen reader.
fn caption(value: &str) -> El {
    label(value).font(NAME).a11y_hidden()
}

/// License actions move focus, so they take the transaction. While one runs
/// they all stay in the Tab order, and the pressed one keeps its focus.
fn step(s: &State, key: &str, name: &str, main: bool, action: fn(&mut State, &mut Tx)) -> El {
    let base = if main {
        primary(key, name, |_| {})
    } else {
        button(key, name, |_| {})
    };
    let base = base.h(36.).on_press(TxHandler::new(action));
    if s.licensing {
        base.aria_disabled(true).opacity(0.55)
    } else {
        base
    }
}

/// A step that waits for the license service, and says so while it does.
fn request(
    s: &State,
    key: &str,
    name: &str,
    pending: &str,
    main: bool,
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
        main,
        action,
    )
}

fn buy(s: &State, name: &str) -> El {
    step(s, "license-buy", name, false, State::open_pricing)
        .role("link")
        .label(format!("{name}, opens patchtray.io in your browser"))
}

fn reveal(key: &str, name: &str, shown: bool, action: fn(&mut State)) -> El {
    button(key, if shown { "Hide" } else { "Show" }, action)
        .label(name.to_owned())
        .checked(shown)
        .h(36.)
}

/// Why a stored license isn't active, and what helps.
fn standing(status: Option<&str>) -> String {
    match status.unwrap_or("inactive") {
        "offline_grace_expired"=>"Pro needs a quick online check after a while offline. Connect and refresh to pick up where you left off.".into(),
        "expired"=>"This Pro license has expired.".into(),
        "revoked"=>"This license key was replaced or revoked.".into(),
        "invalid"|"invalid_lease"=>"The saved license could not be confirmed on this device. Refreshing usually fixes it.".into(),
        other=>format!("This license is {}.",other.replace('_'," ")),
    }
}

fn offline(until: i64, now: i64) -> String {
    match until.saturating_sub(now) {
        left if left <= 0 => "Refresh to keep using Pro offline".into(),
        left if left < 86_400 => "Less than a day before the next online check".into(),
        left if left < 172_800 => "1 day before the next online check".into(),
        left => format!("{} days before the next online check", left / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_time_is_plain_and_never_overstated() {
        assert_eq!(offline(100, 100), "Refresh to keep using Pro offline");
        assert_eq!(
            offline(86_399, 0),
            "Less than a day before the next online check"
        );
        assert_eq!(offline(86_400, 0), "1 day before the next online check");
        assert_eq!(
            offline(3 * 86_400 - 1, 0),
            "2 days before the next online check"
        );
        assert_eq!(
            offline(3 * 86_400, 0),
            "3 days before the next online check"
        );
    }
    #[test]
    fn every_stored_status_reads_as_a_sentence() {
        for status in [
            None,
            Some("expired"),
            Some("revoked"),
            Some("invalid_lease"),
            Some("payment_failed"),
        ] {
            let text = standing(status);
            assert!(text.ends_with('.') && !text.contains('_'), "{text}");
        }
    }
}
