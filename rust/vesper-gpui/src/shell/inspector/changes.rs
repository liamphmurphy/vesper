use super::*;
use crate::shell::proposals::push;

pub(super) fn live_files<'a>(
    messages: &'a [Value],
    repos: &'a [Value],
) -> Vec<(&'a str, &'a Value)> {
    let mut files = Vec::new();
    let latest = messages
        .iter()
        .rev()
        .map(|m| list(m, "code_changes"))
        .find(|v| !v.is_empty())
        .unwrap_or_default();
    for file in latest {
        let mut repo = field(file, "repository");
        if repo.is_empty() && repos.len() == 1 {
            repo = field(&repos[0], "repository");
        }
        files.push((repo, file));
    }
    for repo in repos {
        let name = field(repo, "repository");
        for change in list(repo, "files") {
            if let Some((_, old)) = files
                .iter_mut()
                .find(|(r, f)| *r == name && field(f, "path") == field(change, "path"))
            {
                if field(old, "patch").is_empty() && !field(change, "patch").is_empty() {
                    *old = change;
                }
            } else {
                files.push((name, change));
            }
        }
    }
    files
}

// Unified patches are anchored on the new side. Removed lines have no target.
pub(super) fn numbered(patch: &str) -> impl Iterator<Item = (Option<usize>, &str)> {
    let mut next = None;
    patch.lines().map(move |line| {
        if line.starts_with("@@ ") {
            next = line
                .split_whitespace()
                .nth(2)
                .and_then(|s| s.strip_prefix('+'))
                .and_then(|s| s.split(',').next())
                .and_then(|s| s.parse::<usize>().ok());
        } else if line.starts_with(['+', ' ']) {
            let number = next;
            next = next.and_then(|n| n.checked_add(1));
            return (number.filter(|n| *n > 0), line);
        }
        (None, line)
    })
}

pub(in crate::shell) fn push_allowed(req: &Value) -> bool {
    let gate = &req["gate_report"];
    // Gates the person asked to skip never auto-ship, so the server waits for
    // approval here whatever `require_override` says. A failed secrets scan
    // still reports `failed` and stays blocked.
    let skipped_on_request = gate["gates_skipped"] == true && field(gate, "status") == "skipped";
    // A workflow change needs a one-time human decision even on green
    // checks. require_override applies to a failure, never a passed check.
    let workflow_passed = gate["workflows_modified"] == true && gate["status"] == "passed";
    field(req, "state") == "pending"
        && valid(field(req, "id"))
        && (gate.is_null()
            || (matches!(field(gate, "status"), "passed" | "skipped")
                && (gate["require_override"] == false || skipped_on_request || workflow_passed)
                && (field(gate, "head_sha").is_empty()
                    || field(gate, "head_sha") == field(req, "head_sha"))))
}

impl Review {
    pub(super) fn changes(&self, doc: &Document, still: bool, cx: &mut Context<Workspace>) -> Div {
        let repos = list(self.get("code-review"), "repositories");
        let requests = list(self.get("push-requests"), "requests");
        let mut body = stack().gap_3();
        let calls = timeline::group(list(self.get("run"), "events"));
        if self.panel == Live {
            let count = calls.iter().filter(|c| c.is_call()).count();
            body = body.child(self.live_header(doc, count, cx));
        }
        if self.panel == Live {
            let chat = self.get("chat");
            let who = doc.speaker(false);
            let identity = [
                who.as_str(),
                field(chat, "harness"),
                field(chat, "execution_backend"),
            ]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
            body = body
                .child(heading(doc.page.title.clone()))
                .child(
                    row()
                        .gap_2()
                        .child(character::badge(&who, &chat["persona"]))
                        .child(muted(identity)),
                )
                .child(self.live_events(calls, still, cx));
            let files = live_files(list(self.get("messages?limit=200"), "messages"), repos);
            let sum = |key: &str| {
                files
                    .iter()
                    .map(|(_, f)| f[key].as_u64().unwrap_or_default() as u128)
                    .sum::<u128>()
            };
            if !files.is_empty() {
                body = body.child(stats(files.len(), sum("additions"), sum("deletions")));
            }
            for steer in list(self.get("steers"), "steers").iter().rev().take(5) {
                body = body.child(
                    card()
                        .child(muted(format!(
                            "Steer · {}  {}",
                            field(steer, "state"),
                            field(steer, "file_path")
                        )))
                        .child(field(steer, "body").to_owned()),
                );
            }
            for (repo, file) in files {
                let path = field(file, "path");
                body = body.child(self.file(format!("live-{repo}/{path}"), repo, file, cx));
            }
            return body;
        }
        if self.panel == Push {
            if requests.is_empty() && self.data.contains_key("push-requests") {
                body = body.child(muted("No push requests for this chat."));
            }
            for req in requests {
                body = body.child(self.push_card(req, doc, cx));
            }
            return body;
        }
        if repos.is_empty() && self.data.contains_key("code-review") {
            body = body.child(muted("No branch snapshots yet."));
        }
        for (i, repo) in repos.iter().enumerate() {
            let mut info = stack()
                .when(!field(repo, "repository").is_empty(), |v| {
                    v.child(muted(field(repo, "repository").to_owned()))
                })
                .child(
                    row()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .gap_2()
                        .child(style::icon(
                            gpui_kit_assets::IconName::GitBranch,
                            MUTED,
                            15.,
                        ))
                        .child(format!(
                            "{}  {} {}",
                            field(repo, "branch"),
                            if repo["live"] == true { "· live" } else { "" },
                            if repo["dirty"] == true {
                                "· uncommitted changes"
                            } else {
                                ""
                            }
                        )),
                )
                .when(!field(repo, "repository").is_empty(), |v| {
                    v.child(muted(format!(
                        "{} → {}  ·  {}",
                        short(field(repo, "base_sha"), 8),
                        short(field(repo, "head_sha"), 8),
                        field(repo, "updated_at")
                    )))
                });
            info = info.child(self.snapshot(&format!("repo-{i}"), repo, cx));
            let tree = list(repo, "tree");
            if !tree.is_empty() {
                let k = format!("tree-{i}");
                info = info.child(self.toggle(k.clone(), format!("Files ({})", tree.len()), cx));
                if self.expanded.contains(&k) {
                    for (j, file) in tree.iter().enumerate() {
                        let key = format!("{k}-{j}");
                        info = info.child(self.toggle(
                            key.clone(),
                            field(file, "path").to_owned(),
                            cx,
                        ));
                        if self.expanded.contains(&key) {
                            info =
                                info.child(div().font_family("Menlo").text_size(rems(0.76)).child(
                                    if file["binary"] == true {
                                        "Binary file".to_owned()
                                    } else {
                                        field(file, "content").to_owned()
                                    },
                                ));
                            if file["truncated"] == true {
                                info = info.child(muted("File truncated."));
                            }
                        }
                    }
                }
            }
            if repo["tree_truncated"] == true {
                info = info.child(muted("File tree truncated by the server."));
            }
            body = body.child(info);
        }
        body
    }

    fn snapshot(&self, prefix: &str, repo: &Value, cx: &mut Context<Workspace>) -> Div {
        let mut v = stack().gap_1();
        let files = list(repo, "files");
        let sum = |key: &str| {
            files
                .iter()
                .map(|f| f[key].as_u64().unwrap_or_default() as u128)
                .sum()
        };
        if self.panel != Push {
            v = v.child(stats(files.len(), sum("additions"), sum("deletions")));
        }
        for (i, f) in files.iter().enumerate() {
            v = v.child(self.file(format!("{prefix}-file-{i}"), "", f, cx));
        }
        let commits = list(repo, "commits");
        let key = format!("{prefix}-commits");
        if !commits.is_empty() {
            v = v.child(section("Snapshot"));
            v = v.child(self.toggle(
                key.clone(),
                format!(
                    "{} commit{}",
                    commits.len(),
                    if commits.len() == 1 { "" } else { "s" }
                ),
                cx,
            ));
            if self.expanded.contains(&key) {
                for c in commits {
                    v = v.child(muted(format!(
                        "{}  {}",
                        short(field(c, "sha"), 8),
                        field(c, "subject")
                    )));
                }
            }
        }
        v
    }

    fn file(&self, key: String, repo: &str, f: &Value, cx: &mut Context<Workspace>) -> Div {
        let path = field(f, "path");
        let mut v = entry().py_0().child(
            self.disclosure(
                key.clone(),
                path.to_owned(),
                Glyph::FileCode,
                MUTED,
                false,
                cx,
            )
            .child(
                div()
                    .text_color(rgb(hig::GREEN))
                    .child(format!("+{}", f["additions"].as_u64().unwrap_or_default())),
            )
            .child(
                div()
                    .text_color(rgb(hig::RED))
                    .child(format!("−{}", f["deletions"].as_u64().unwrap_or_default())),
            ),
        );
        if !self.expanded.contains(&key) {
            return v;
        }
        if !field(f, "status").is_empty() || !repo.is_empty() {
            v = v.child(muted(format!(
                "{}  {}  {}",
                field(f, "status"),
                field(f, "old_path"),
                repo
            )));
        }
        if f["binary"] == true {
            return v.child(muted("Binary file"));
        }
        if f["truncated"] == true {
            v = v.child(muted("Patch truncated by the server."));
        }
        let patch = field(f, "patch");
        if patch.is_empty() {
            return v.child(muted("No patch available."));
        }
        let run = field(self.get("chat"), "current_run_id");
        let steer = matches!(self.panel, Live | Branch)
            && self.running()
            && valid(run)
            && self.prompt.is_none()
            && !self.sending;
        if steer {
            v = v.child(muted("Select a new line number to draft a steer."));
        }
        let mut diff = stack()
            .gap_0()
            .font_family("Menlo")
            .text_size(rems(0.76))
            .bg(rgb(crate::shell::SURFACE))
            .p_2()
            .line_height(rems(1.2))
            .border_t_1()
            .border_color(rgb(style::LINE));
        for (i, (n, line)) in numbered(patch).enumerate() {
            let color = match line.as_bytes().first() {
                Some(b'+') => style::GREEN,
                Some(b'-') => style::RED,
                Some(b'@') => style::BLUE,
                _ => MUTED,
            };
            let label = {
                n.map(|n| format!("{n:>4} "))
                    .unwrap_or_else(|| "     ".into())
            };
            let text = div().text_color(rgb(color)).child(format!("{label}{line}"));
            if let Some(line) = n.filter(|_| steer) {
                let target = Target::Steer {
                    run: run.into(),
                    path: path.into(),
                    line,
                };
                diff = diff.child(
                    text.id((SharedString::from(key.clone()), i))
                        .role(Role::Button)
                        .aria_label(format!("Steer on line {line}"))
                        .tab_index(0)
                        .focus(|v| v.bg(rgb(hig::SELECTED)))
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(BORDER)))
                        .on_click(
                            cx.listener(move |ws, _, w, cx| ws.start_prompt(target.clone(), w, cx)),
                        ),
                );
            } else {
                diff = diff.child(text);
            }
        }
        v.child(diff)
    }

    fn push_card(&self, q: &Value, doc: &Document, cx: &mut Context<Workspace>) -> Div {
        let id = field(q, "id").to_owned();
        let pending = q["state"] == "pending";
        let mut v =
            entry()
                .gap_2()
                .child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .child(hig::badge(
                            if pending {
                                "Needs review".to_owned()
                            } else {
                                field(q, "state").replace('_', " ")
                            },
                            if pending {
                                hig::ORANGE
                            } else if q["state"] == "failed" {
                                hig::RED
                            } else {
                                MUTED
                            },
                            Glyph::GitBranch,
                        ))
                        .child(muted(
                            [
                                push::actor(q, &doc.meta).to_owned(),
                                when(field(q, "created_at")),
                            ]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · "),
                        )),
                )
                .child(heading(field(q, "title").to_owned()))
                .child(muted(field(q, "repository").to_owned()))
                .child(card().child(title(push::branches(q))).child(
                    gpui_base::SelectableText::new(
                        format!("sha-{id}"),
                        field(q, "head_sha").to_owned(),
                    ),
                ));
        if q["state"] == "failed" {
            v = v.child(push::failure(
                q,
                &self.chat,
                list(self.get("push-requests"), "requests"),
                true,
                cx,
            ));
        } else if pending {
            v = v.child(muted(push::effect(q)));
        }
        let files = list(q, "files");
        let commits = list(q, "commits");
        if !files.is_empty() || !commits.is_empty() {
            let key = format!("push-{id}-snapshot");
            let n = files.len();
            let summary = if n == 0 {
                "Review commits".into()
            } else {
                format!("{n} changed file{}", if n == 1 { "" } else { "s" })
            };
            let total = |key: &str| {
                files
                    .iter()
                    .filter_map(|f| f[key].as_u64())
                    .map(u128::from)
                    .sum::<u128>()
            };
            v = v.child(
                self.disclosure(key.clone(), summary, Glyph::FileCode, MUTED, false, cx)
                    .when(n > 0, |v| {
                        v.child(
                            div()
                                .text_color(rgb(hig::GREEN))
                                .child(format!("+{}", total("additions"))),
                        )
                        .child(
                            div()
                                .text_color(rgb(hig::RED))
                                .child(format!("−{}", total("deletions"))),
                        )
                    }),
            );
            if self.expanded.contains(&key) {
                v = v.child(self.snapshot(&format!("push-{id}"), q, cx));
            }
        }
        for (k, label) in [
            ("body", "PR description"),
            ("pr_url", "Pull request"),
            ("error", "Error details"),
        ] {
            let val = field(q, k);
            if val.is_empty() {
                continue;
            }
            let key = format!("push-{id}-{k}");
            if k == "body" || k == "error" {
                v = v.child(self.disclosure(
                    key.clone(),
                    label.into(),
                    Glyph::FileText,
                    MUTED,
                    false,
                    cx,
                ));
                if !self.expanded.contains(&key) {
                    continue;
                }
            }
            v = v.child(gpui_base::SelectableText::new(key, val.to_owned()));
        }
        let gate = &q["gate_report"];
        if gate.is_null() && pending {
            v = v.child(muted("No gate report available."));
        }
        if !gate.is_null() && !push::interrupted(q) {
            if gate["workflows_modified"] == true {
                v = v.child(
                    title("GitHub Actions changes can run when pushed.")
                        .text_color(rgb(hig::ORANGE)),
                );
            }
            let checks = list(gate, "checks");
            let key = format!("checks-{id}");
            let show = gate["status"] != "passed";
            v = v.child(section("Quality gates")).child(self.disclosure(
                key.clone(),
                format!(
                    "{} {} · {}",
                    checks.len(),
                    if checks.len() == 1 { "check" } else { "checks" },
                    field(gate, "status")
                ),
                Glyph::ShieldCheck,
                if show { hig::ORANGE } else { hig::GREEN },
                show,
                cx,
            ));
            if show ^ self.expanded.contains(&key) {
                for check in list(gate, "checks") {
                    let key = format!("gate-{id}-{}", field(check, "id"));
                    v = v.child(self.toggle(
                        key.clone(),
                        format!("{} · {}", field(check, "status"), field(check, "name")),
                        cx,
                    ));
                    if self.expanded.contains(&key) {
                        v = v.child(muted(format!(
                            "{}\n{}",
                            field(check, "summary"),
                            field(check, "detail")
                        )));
                    }
                }
            }
        }
        if q["state"] != "pending" || !valid(&id) || self.pending > 0 || self.sending {
            return v;
        }
        if !push_allowed(q) {
            v = v.child(muted(
                "Push unavailable. Check the gate report and refresh.",
            ));
        }
        if push_allowed(q) {
            v = v
                .child(section("Approval scope"))
                .child(muted("Push once applies only to this branch and commit."));
        }
        if self.push_confirm.is_none() && push::can_remember(q) {
            let reviewed = q.clone();
            v = v.child(
                button(
                    format!("review-{id}-always"),
                    "Always allow for this repository…",
                )
                .ghost()
                .text_color(rgb(hig::BLUE))
                .on_click(cx.listener(move |ws, _, _, cx| {
                    ws.pages[ws.nav.current()].review.push_confirm =
                        Some((reviewed.clone(), "always"));
                    cx.notify()
                })),
            );
        }
        if list(self.get("push-requests"), "requests").len() == 1 {
            return v;
        }
        v.child(self.push_actions(q, cx))
    }

    pub(super) fn push_actions(&self, q: &Value, cx: &mut Context<Workspace>) -> Div {
        let id = field(q, "id");
        let mut v = stack();
        let mut actions = row().flex_wrap().gap_2();
        if let Some((_, choice)) = self
            .push_confirm
            .as_ref()
            .filter(|(reviewed, _)| reviewed == q)
            && let Some(summary) = push::review(q, choice)
        {
            let choice = *choice;
            let reviewed = q.clone();
            v = v.child(card().child(summary));
            actions = actions
                .child(
                    button(format!("cancel-{id}"), "Cancel").on_click(cx.listener(
                        |ws, _, _, cx| {
                            ws.pages[ws.nav.current()].review.push_confirm = None;
                            cx.notify();
                        },
                    )),
                )
                .child(
                    button(
                        format!("confirm-{id}"),
                        match choice {
                            "always" => "Confirm repository access",
                            "push" => "Confirm push once",
                            _ => "Confirm decline",
                        },
                    )
                    .on_click(
                        cx.listener(move |ws, _, w, cx| ws.decide_push(&reviewed, choice, w, cx)),
                    ),
                );
        } else {
            for (choice, caption) in [("deny", "Decline…"), ("push", "Push once…")] {
                if push::review(q, choice).is_none() {
                    continue;
                }
                let reviewed = q.clone();
                actions = actions.child(
                    button(format!("review-{id}-{choice}"), caption)
                        .flex_1()
                        .when(choice == "deny", |v| v.text_color(rgb(hig::RED)))
                        .when(choice == "push", |v| v.primary())
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            ws.pages[ws.nav.current()].review.push_confirm =
                                Some((reviewed.clone(), choice));
                            cx.notify();
                        })),
                );
            }
        }
        v.child(actions)
    }
}

impl Workspace {
    pub(super) fn decide_push(
        &mut self,
        reviewed: &Value,
        choice: &'static str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let r = &mut self.pages[self.nav.current()].review;
        if r.panel != Push
            || r.pending != 0
            || r.sending
            || r.push_confirm.take() != Some((reviewed.clone(), choice))
            || !list(r.get("push-requests"), "requests").contains(reviewed)
            || push::review(reviewed, choice).is_none()
        {
            return;
        }
        let id = field(reviewed, "id");
        self.inspector_post(
            format!("/api/v1/push-requests/{id}"),
            json!({"decision":choice}),
            None,
            w,
            cx,
        );
    }
}

fn stats(n: usize, added: u128, removed: u128) -> Div {
    row()
        .gap_3()
        .text_color(rgb(MUTED))
        .child(format!("{n} file{} changed", if n == 1 { "" } else { "s" }))
        .child(
            div()
                .text_color(rgb(style::GREEN))
                .child(format!("+{added}")),
        )
        .child(
            div()
                .text_color(rgb(style::RED))
                .child(format!("−{removed}")),
        )
}
