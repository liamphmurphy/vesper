//! Decision copy for a specific push. The card and the native prompt share
//! the same scope and consequence. The ticket and server authorize the action.
use super::*;
use Decision::*;

pub(in crate::shell) fn can_remember(v: &Value) -> bool {
    inspector::push_allowed(v)
        && !field(v, "repository").trim().is_empty()
        && v["gate_report"]["config_modified"] != true
        && v["gate_report"]["workflows_modified"] != true
}

pub(in crate::shell) fn actor<'a>(v: &'a Value, meta: &'a [Value]) -> &'a str {
    v["persona"]["name"]
        .as_str()
        .or_else(|| {
            let id = v["message_id"].as_str()?;
            meta.iter()
                .find(|m| m["id"] == id && m["role"] == "assistant")?["persona"]["name"]
                .as_str()
        })
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Agent in this chat")
}

pub(in crate::shell) fn effect(v: &Value) -> String {
    let target = if v["draft"] == true {
        "a draft PR"
    } else {
        "a PR"
    };
    let n = array(v, "commits").len();
    let unit = if n == 1 { "commit" } else { "commits" };
    format!("Publish {n} {unit} and open or update {target}")
}

const STANDING: &str =
    "Future eligible pushes to this repository won’t ask again until you revoke access.";

pub(super) fn confirmation(v: &Value, meta: &[Value], action: Decision) -> String {
    let scope = match action {
        AlwaysPush => STANDING,
        Approve => "This push only. Future requests keep their current policy.",
        Reject => "Decline this request without publishing the branch.",
        _ => unreachable!(),
    };
    let mut lines = vec![scope.to_owned()];
    if action != Reject {
        lines.push(effect(v));
    }
    if action != Reject && v["gate_report"]["workflows_modified"] == true {
        lines.push(
            "Changes GitHub Actions workflows. They can run when the branch is pushed.".into(),
        );
    }
    lines.push(format!("{} · {}", actor(v, meta), field(v, "title")));
    lines.push(format!("{} · {}", field(v, "repository"), branches(v)));
    lines.push(field(v, "head_sha").into());
    lines.join("\n")
}

pub(in crate::shell) fn review(v: &Value, choice: &str) -> Option<String> {
    if v["state"] != "pending" || !valid(field(v, "id")) {
        return None;
    }
    let decision = match choice {
        "push" if inspector::push_allowed(v) => Approve,
        "always" if can_remember(v) => AlwaysPush,
        "deny" => Reject,
        _ => return None,
    };
    Some(confirmation(v, &[], decision))
}

pub(in crate::shell) fn branches(v: &Value) -> String {
    let branch = field(v, "branch");
    match field(v, "base_branch") {
        "" => branch.into(),
        base => format!("{branch} → {base}"),
    }
}

pub(in crate::shell) fn details(v: &Value, meta: &[Value]) -> Div {
    let gate = &v["gate_report"];
    let report = match field(gate, "status") {
        "" => "No gate report".into(),
        status => format!("Gates {status}"),
    };
    let count = array(v, "files").len();
    let unit = if count == 1 { "file" } else { "files" };
    let review = format!("{count} {unit} · {report}");
    let mut body = div().flex().flex_col().gap(px(6.)).w_full();
    if gate["workflows_modified"] == true {
        body = body.child(div().text_color(rgb(style::ORANGE)).child(
            "Review the GitHub Actions changes. Workflows can run when this branch is pushed.",
        ));
    }
    for (key, value) in [
        ("Who", actor(v, meta).to_owned()),
        ("Target", field(v, "repository").to_owned()),
        ("Branch", branches(v)),
        ("Commit", field(v, "head_sha").to_owned()),
        ("Review", review),
        ("Effect", effect(v)),
        (
            "Scope",
            if can_remember(v) {
                format!("Once, or always for this repository. {STANDING}")
            } else if inspector::push_allowed(v) {
                "This push only".into()
            } else {
                "Approval unavailable".into()
            },
        ),
    ] {
        if value.is_empty() {
            continue;
        }
        body = body.child(
            div()
                .flex()
                .gap_2()
                .child(
                    div()
                        .w(px(66.))
                        .flex_none()
                        .text_color(rgb(MUTED))
                        .child(key),
                )
                .child(div().flex_1().min_w_0().child(value)),
        );
    }
    body
}

impl Cards {
    pub(in crate::shell) fn push_receipt(&self, v: &Value) -> Option<String> {
        let at = field(v, "decided_at")
            .parse::<jiff::Timestamp>()
            .ok()?
            .to_zoned(jiff::tz::TimeZone::system())
            .strftime("%b %-d, %-I:%M %p");
        let (choice, target) = match self.push_choices.get(field(v, "id")) {
            Some(AlwaysPush) => ("Requested always", "repository"),
            Some(Approve) => ("Once", "branch"),
            Some(Reject) => ("Denied", "branch"),
            _ if v["auto"] == true => ("Automatic", "repository"),
            _ => ("Decision", "branch"),
        };
        Some(format!("{choice} · {} · {at}", field(v, target)))
    }
}

mod recovery;
pub(in crate::shell) use recovery::{failure, interrupted};
