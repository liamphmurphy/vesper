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
    let gate = &v["gate_report"];
    let inconclusive = inspector::gate_inconclusive(gate);
    let scope = match action {
        AlwaysPush => {
            "This also approves the current push. Future eligible pushes to this repository won’t ask again until you revoke access in Settings → Repositories."
        }
        Approve => "This push only. Future requests keep their current policy.",
        OverridePush if inconclusive => {
            "This push only. Local gate checks were inconclusive (environment or probe error); CI will still verify the PR. Future requests keep their current policy."
        }
        OverridePush => {
            "This push only. Overrides failed PR quality gates for this commit. Future requests keep their current policy."
        }
        Reject => "Decline this request without publishing the branch.",
        _ => unreachable!(),
    };
    let mut lines = vec![scope.to_owned()];
    if action == OverridePush {
        if inspector::secrets_failed(gate) {
            lines.push(
                "Secrets scan failed. Verify no credentials or tokens are in this diff before pushing."
                    .into(),
            );
        }
        let flagged: Vec<&str> = array(gate, "checks")
            .iter()
            .filter(|c| field(c, "status") == "failed")
            .map(|c| {
                let name = field(c, "name");
                if name.is_empty() {
                    field(c, "id")
                } else {
                    name
                }
            })
            .filter(|s| !s.is_empty())
            .collect();
        if !flagged.is_empty() {
            let label = if inconclusive {
                "Inconclusive checks"
            } else {
                "Failed checks"
            };
            lines.push(format!("{label}: {}", flagged.join(", ")));
        }
    }
    if action != Reject {
        lines.push(effect(v));
    }
    if action != Reject && gate["workflows_modified"] == true {
        lines.push(
            "Changes GitHub Actions workflows. They can run when the branch is pushed.".into(),
        );
    }
    lines.push(format!("{} · {}", actor(v, meta), field(v, "title")));
    lines.push(format!("{} · {}", field(v, "repository"), branches(v)));
    let files = array(v, "files").len();
    lines.push(format!(
        "{} · {files} file{} changed",
        field(v, "head_sha"),
        if files == 1 { "" } else { "s" }
    ));
    lines.join("\n")
}

pub(in crate::shell) fn review(v: &Value, choice: &str) -> Option<String> {
    if v["state"] != "pending" || !valid(field(v, "id")) {
        return None;
    }
    let decision = match choice {
        "push" if inspector::push_allowed(v) => Approve,
        "override" if inspector::push_overridable(v) => OverridePush,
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
            } else if inspector::push_overridable(v) {
                "This push only (gate override)".into()
            } else {
                "Review incomplete. Decline and request a fresh push with an updated runner.".into()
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
            Some(AlwaysPush) if self.confirmed_grants.contains(field(v, "id")) => {
                ("Repository allowed", "repository")
            }
            Some(AlwaysPush) => ("Repository permission unverified", "repository"),
            Some(Approve) => ("Once", "branch"),
            Some(OverridePush) => ("Once (gates overridden)", "branch"),
            Some(Reject) => ("Denied", "branch"),
            _ if v["auto"] == true => ("Automatic", "repository"),
            _ => ("Decision", "branch"),
        };
        Some(format!("{choice} · {} · {at}", field(v, target)))
    }
}

mod recovery;
pub(in crate::shell) use recovery::{failure, interrupted};

impl Cards {
    pub(in crate::shell) fn push_failed(&self) -> bool {
        self.failures.contains(&Kind::Push)
    }

    pub(in crate::shell) fn expired_push(&self, q: &Value) -> Option<String> {
        if !pending(Kind::Push, q) {
            return None;
        }
        let old = self.expired_pushes.get(field(q, "id"))?;
        let current = field(q, "head_sha");
        Some(
            if !old.is_empty() && !current.is_empty() && old != current {
                format!(
                    "{} was replaced by {}. Review the new commit before deciding.",
                    short_sha(old),
                    short_sha(current)
                )
            } else {
                "The previous review no longer applies. Check the latest request before deciding."
                    .into()
            },
        )
    }
}

pub(super) fn short_sha(value: &str) -> String {
    value.chars().take(7).collect()
}

impl Document {
    pub(in crate::shell) fn has_push(&self, mid: &str) -> bool {
        !mid.is_empty()
            && self
                .proposals
                .rows
                .get(&Kind::Push)
                .into_iter()
                .flatten()
                .any(|v| {
                    self.proposals
                        .anchors
                        .get(field(v, "id"))
                        .is_some_and(|id| id == mid)
                })
    }

    fn push_locked(&self, q: &Value) -> bool {
        let p = &self.proposals;
        p.busy
            || self.archived
            || p.push_failed()
            || self.existing.as_ref() != Some(&p.chat)
            || !p.rows.get(&Kind::Push).is_some_and(|rows| rows.contains(q))
    }

    fn push_button(
        &self,
        q: &Value,
        a: Decision,
        rail: bool,
        cx: &mut Context<Workspace>,
    ) -> Option<Button> {
        let t = Ticket {
            kind: Kind::Push,
            rows: vec![q.clone()],
        };
        t.post(&self.proposals.chat, a, "")?;
        let inconclusive = inspector::gate_inconclusive(&q["gate_report"]);
        let label = match a {
            Approve => "Push once…",
            OverridePush if inconclusive => "Proceed (CI verifies)…",
            OverridePush => "Override gates & push…",
            Reject => "Decline…",
            AlwaysPush if rail => "Always allow for this repository…",
            AlwaysPush => "Always for this repo…",
            _ => return None,
        };
        let chat = self.proposals.chat.clone();
        let prefix = if rail { "inspector" } else { "Push" };
        Some(
            Button::new(format!("{prefix}-{}-{a:?}", field(q, "id")))
                .debug_selector(move || format!("{prefix}-{a:?}"))
                .small()
                .label(label)
                .when(a == Approve, |b| b.primary())
                .when(a == OverridePush && !inconclusive, |b| b.danger())
                .when(a == OverridePush && inconclusive, |b| {
                    b.text_color(rgb(style::ORANGE))
                })
                .when(rail && a != AlwaysPush, |b| b.flex_1())
                .when(a == AlwaysPush, |b| b.ghost().text_color(rgb(style::BLUE)))
                .disabled(self.push_locked(q))
                .on_click(cx.listener(move |ws, _, w, cx| {
                    let i = ws.visible_chat();
                    if ws.pages[i].proposals.chat == chat {
                        ws.decide_card(i, t.clone(), a, w, cx);
                    }
                })),
        )
    }

    pub(in crate::shell) fn repo_grant_button(
        &self,
        q: &Value,
        rail: bool,
        cx: &mut Context<Workspace>,
    ) -> Option<Button> {
        if self.proposals.expired_push(q).is_some() {
            return None;
        }
        self.push_button(q, AlwaysPush, rail, cx)
    }

    pub(in crate::shell) fn push_buttons(
        &self,
        q: &Value,
        rail: bool,
        cx: &mut Context<Workspace>,
    ) -> Div {
        let bar = div().flex().items_center().w_full().flex_wrap().gap_2();
        if self.proposals.expired_push(q).is_some() {
            let reviewed = q.clone();
            let chat = self.proposals.chat.clone();
            return bar.child(
                Button::new(format!("latest-{rail}-{}", field(q, "id")))
                    .debug_selector(move || {
                        if rail {
                            "inspector-latest".into()
                        } else {
                            "Push-details".into()
                        }
                    })
                    .small()
                    .label("Review latest changes")
                    .disabled(self.push_locked(q))
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        let i = ws.visible_chat();
                        let d = &mut ws.pages[i];
                        if d.proposals.chat != chat || d.push_locked(&reviewed) {
                            return;
                        }
                        let id = field(&reviewed, "id");
                        d.proposals.expired_pushes.remove(id);
                        d.scroll.invalidate();
                        ws.inspect_chat(true, w, cx);
                        ws.pages[i]
                            .review
                            .expanded
                            .insert(format!("push-{id}-snapshot"));
                        cx.notify();
                    })),
            );
        }
        let order = if rail {
            [Reject, Approve, OverridePush]
        } else {
            [Approve, OverridePush, Reject]
        };
        bar.children(
            order
                .into_iter()
                .filter_map(|a| self.push_button(q, a, rail, cx)),
        )
        .when(!rail, |v| v.children(self.repo_grant_button(q, false, cx)))
    }
}

// A successful push does not guarantee the policy write succeeded. Only affirm
// a repository-wide grant after reading it back for this exact repository.
impl Workspace {
    pub(super) fn verify_push_policy(
        &self,
        i: usize,
        q: Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chat = self.pages[i].proposals.chat.clone();
        self.request(
            Method::GET,
            "/api/v1/repository-push-policies".into(),
            None,
            w,
            cx,
            move |ws, res, _, cx| {
                if let Some(doc) = ws.pages.get_mut(i)
                    && doc.existing.as_ref() == Some(&chat)
                    && let Ok(data) = res
                    && doc.proposals.record_policy(&q, &data)
                {
                    doc.scroll.invalidate();
                    cx.notify();
                }
            },
        );
    }
}

impl Cards {
    pub(super) fn record_policy(&mut self, q: &Value, data: &Value) -> bool {
        let repo = field(q, "repository");
        !repo.is_empty()
            && array(data, "policies")
                .iter()
                .any(|row| row["repository"] == repo && row["auto_push"] == true)
            && self.confirmed_grants.insert(field(q, "id").into())
    }

    pub(in crate::shell) fn decision_summary(
        &self,
        q: &Value,
    ) -> Option<(&'static str, &'static str)> {
        if q["state"] == "declined" {
            return Some(("Push declined", "No permission was granted."));
        }
        if !matches!(field(q, "state"), "pushed" | "pushing" | "failed") {
            return None;
        }
        let id = field(q, "id");
        match self.push_choices.get(id)? {
            AlwaysPush if self.confirmed_grants.contains(id) => Some((
                "Repository allowed",
                "Future eligible pushes to this repository can proceed without asking.",
            )),
            AlwaysPush => Some((
                "Push approved",
                "Couldn’t verify future access. Check the repository in Settings.",
            )),
            Approve => Some(("Allowed once", "Only this branch and commit were approved.")),
            OverridePush => Some((
                "Allowed once (override)",
                "Gates were overridden for this branch and commit only.",
            )),
            _ => None,
        }
    }
}
