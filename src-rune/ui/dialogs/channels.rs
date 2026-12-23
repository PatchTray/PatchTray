//! Review just the ports that do not fit the new device. This view edits
//! the pending proposal only. No graph, preset or driver changes on focus.
use super::*;

pub(super) fn panel(s: &State) -> El {
    let mut body = col().w_full().gap(12.);
    let Some(request) = &s.session.start else {
        return body;
    };
    let Some(plan) = &request.plan else {
        return body;
    };
    if let Some((name, _)) = &request.incoming {
        body = body.child(label(format!("Open “{name}”")).w_full().wrap());
    }
    body = body
        .child(label(devices::describe(&request.device)).w_full().wrap())
        .child(para("Review the channels that need attention on this device. The other connections stay in place. Your saved preset will not change until you save it.").key(MESSAGE));
    if let Some(reason) = plan.blocked() {
        return body.child(label(reason).color(DANGER).w_full().wrap().role("status"));
    }
    for (i, item) in plan.rows().iter().enumerate() {
        let title = item.title();
        let mut section = col()
            .w_full()
            .gap(7.)
            .child(rule())
            .child(label(&title).w_full().wrap());
        if !item.choices.is_empty() {
            let mut choices = col()
                .w_full()
                .gap(4.)
                .max_h(180.)
                .scroll(ScrollSpec::default())
                .key(format!("channels-{i}"))
                .role("radiogroup")
                .label(title)
                .focus_group()
                .no_focus_follows();
            for (j, entry) in item.choices.iter().enumerate() {
                let id = item.id.clone();
                let choice = super::device::choice(
                    format!("channel-{i}-{j}"),
                    &entry.label,
                    item.selected == Some(j),
                    move |s| {
                        if let Some(plan) = s.session.start.as_mut().and_then(|r| r.plan.as_mut()) {
                            plan.select(&id, j);
                            s.clear_notice();
                        }
                    },
                );
                let first = item.selected.unwrap_or_default() == j;
                choices = choices.child(if first { choice.autofocus() } else { choice });
            }
            section = section.child(choices);
        }
        if let Some(note) = item.note() {
            section = section.child(para(note).role("status"));
        }
        body = body.child(section);
    }
    if let Some(problem) = plan.problem() {
        body = body.child(label(problem).color(DANGER).role("status").w_full().wrap());
    }
    body
}

pub(super) fn actions(s: &State) -> El {
    let ready = s
        .session
        .start
        .as_ref()
        .and_then(|r| r.plan.as_ref())
        .is_some_and(|p| p.problem().is_none());
    let listen = s.session.start.as_ref().is_some_and(|r| r.listen);
    let held = s.busy() || s.picker.scanning || s.picker.probing;
    row()
        .w_full()
        .px(18.)
        .py(12.)
        .center_y()
        .gap(8.)
        .child(button("channels-cancel", "cancel", State::cancel_dialog).autofocus())
        .child(spacer())
        .child(
            primary(
                "channels-apply",
                if !listen {
                    "match and save route"
                } else if s.running() {
                    "apply changes"
                } else {
                    "continue"
                },
                State::confirm_channels,
            )
            .pending(held)
            .off(!held && !ready),
        )
}
