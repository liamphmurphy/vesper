//! A failed stage has no approval to replay. A new chat turn can request
//! fresh staging in the checkout that owns the work.
use super::*;
use gpui_base::SelectableText;

fn missing_scope(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("refusing to allow")
        && lower.contains("create or update workflow")
        && lower.contains("without `workflow` scope")
}

pub(in crate::shell) fn interrupted(request: &Value) -> bool {
    request["state"] == "failed" && request["gate_report"]["status"] == "running"
}

fn latest_failure<'a>(rows: &'a [Value], request: &Value) -> Option<&'a Value> {
    let row = rows
        .iter()
        .rev()
        .find(|r| r["repository"] == request["repository"] && r["branch"] == request["branch"])?;
    (row["id"] == request["id"] && row["state"] == "failed").then_some(row)
}

fn retry_message(request: &Value) -> Option<String> {
    // Do not forward the diagnostic, PR body or credentials to the model.
    let branch = field(request, "branch");
    let repo = field(request, "repository")
        .strip_prefix("https://github.com/")
        .or_else(|| field(request, "repository").strip_prefix("git@github.com:"))
        .unwrap_or(field(request, "repository"));
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if repo.split('/').count() != 2 {
        return None;
    }
    if !valid(field(request, "id"))
        || [branch, repo].iter().any(|s| {
            s.is_empty()
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
        })
    {
        return None;
    }
    let kind = if request["draft"] == true {
        "draft PR"
    } else {
        "PR"
    };
    Some(format!(
        "Retry the failed push of `{branch}` to `{repo}` and request the same {kind}. Verify the original commits first. If the branch is missing or has changed, stop and tell me. Keep the usual checks and approvals."
    ))
}

fn confirm_retry(chat: String, id: String, text: String) -> hub::Sheet {
    hub::Sheet::new(
        "Ask this chat to retry?",
        format!("This sends a new message. The repository’s push policy still applies.\n\n{text}"),
    )
    .action("Send retry request", move |ws, _, w, cx| {
        let tab = &mut ws.pages[ws.nav.current()];
        if tab.existing.as_deref() != Some(&chat)
            || tab.deleted
            || tab.archived
            || !tab.pushes.iter().any(|r| {
                r["id"] == id
                    && latest_failure(&tab.pushes, r).is_some()
                    && retry_message(r).as_deref() == Some(text.as_str())
            })
        {
            return Err("This push is no longer current. Reopen Push review.".into());
        }
        if !tab.editor.read(cx).value().is_empty()
            || !tab.options.files.is_empty()
            || !tab.options.context_refs.is_empty()
            || tab.editing
            || tab.pasting > 0
            || tab.outgoing.is_some()
            || tab.options.research
        {
            return Err(
                "Finish your current draft or upload first. It’s still in the composer.".into(),
            );
        }
        if tab.mutating
            || tab.dock_send.is_some()
            || !tab
                .session
                .as_ref()
                .is_some_and(|s| s.ready() && s.proposal.is_none())
        {
            return Err("Wait for this chat to be ready, then try again.".into());
        }
        tab.begin_send(text.clone(), text.clone(), w, cx);
        ws.close_sheet(cx);
        Ok(())
    })
}

pub(in crate::shell) fn failure(
    request: &Value,
    chat: &str,
    rows: &[Value],
    inspector: bool,
    cx: &mut Context<Workspace>,
) -> Div {
    let key = format!("push-failure-{inspector}-{}", field(request, "id"));
    let error = field(request, "error").trim();
    let workflow = missing_scope(error);
    let current = latest_failure(rows, request).is_some();
    let mut panel = style::review_panel(style::RED)
        .text_sm()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .child(
            div()
                .text_color(rgb(style::RED))
                .font_weight(FontWeight::SEMIBOLD)
                .child(if workflow {
                    "GitHub blocked the workflow change"
                } else {
                    "Push failed"
                }),
        )
        .child(SelectableText::new(
            format!("{key}-branch"),
            branches(request),
        ));
    if workflow {
        panel = panel.child(SelectableText::new(format!("{key}-reason"),
            "The GitHub credential lacks workflow access. Reconnect to allow changes to GitHub Actions files."));
    }
    if inspector && !workflow && !error.is_empty() {
        panel = panel.child(SelectableText::new(
            format!("{key}-summary"),
            error
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(180)
                .collect::<String>(),
        ));
    }
    if !error.is_empty() && !inspector && !workflow {
        panel = panel.child(SelectableText::new(
            format!("{key}-error"),
            error.to_owned(),
        ));
    }
    if interrupted(request) {
        panel = panel.child(
            div()
                .text_color(rgb(MUTED))
                .child("Staging failed before checks finished."),
        );
    }
    let mut actions = div().flex().flex_wrap().gap_2();
    if workflow && current {
        actions = actions.child(
            Button::new(format!("{key}-connect"))
                .small()
                .label("Reconnect GitHub…")
                .debug_selector(|| "push-reconnect".into())
                .on_click(cx.listener(|ws, _, w, cx| ws.reconnect_github(w, cx))),
        );
    }
    if current
        && valid(chat)
        && let Some(text) = retry_message(request)
    {
        let chat = chat.to_owned();
        let id = field(request, "id").to_owned();
        actions = actions.child(
            Button::new(format!("{key}-retry"))
                .small()
                .label("Ask to retry…")
                .debug_selector(|| "push-retry".into())
                .on_click(cx.listener(move |ws, _, w, cx| {
                    ws.show_sheet(confirm_retry(chat.clone(), id.clone(), text.clone()), w, cx);
                })),
        );
    }
    if !error.is_empty() {
        let error = error.to_owned();
        actions = actions.child(
            Button::new(format!("{key}-copy"))
                .small()
                .ghost()
                .label("Copy error")
                .debug_selector(|| "push-copy-error".into())
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(error.clone()))
                }),
        );
    }
    if !inspector {
        actions = actions.child(
            Button::new(format!("{key}-view"))
                .small()
                .ghost()
                .label("Push review")
                .on_click(cx.listener(|ws, _, w, cx| ws.inspect_chat(true, w, cx))),
        );
    }
    panel.child(actions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_current_failures_offer_recovery_and_only_scope_rejections_offer_reconnect() {
        assert!(!missing_scope("workflow failed to push some refs"));
        assert!(!missing_scope("branch protection rejected a workflow file"));
        let mut failed = json!({"id":"a","repository":"example/repo","branch":"fix/check","state":"failed",
            "error":"private diagnostic","gate_report":{"status":"running"}});
        assert!(interrupted(&failed));
        assert!(
            !retry_message(&failed)
                .unwrap()
                .contains("private diagnostic")
        );
        let mut newer = failed.clone();
        newer["id"] = json!("b");
        newer["state"] = json!("pending");
        assert!(latest_failure(&[failed.clone(), newer], &failed).is_none());
        failed["branch"] = json!("bad\nbranch");
        assert!(retry_message(&failed).is_none());
    }
}
