//! Map authenticated endpoint responses to the same queue and fleet as the Mac client.
use super::*;
fn opt(v: &Value, k: &str) -> Option<String> {
    v[k].as_str().map(str::to_owned)
}
pub(super) fn pending(v: &Value) -> impl Iterator<Item = i64> + '_ {
    array(v, "changes")
        .iter()
        .enumerate()
        .filter(|(_, c)| c["state"] == "pending")
        .map(|(i, c)| c["index"].as_i64().unwrap_or(i as i64))
}
impl Hub {
    pub(super) fn fleet(&self) -> Vec<ShWsMissionFleetItem> {
        let chats = self
            .rows("Chats", "chats")
            .iter()
            .map(|c| ShWsMissionFleetChatInput {
                id: string(c, "id"),
                title: string(c, "title"),
                state: string(c, "state"),
                archived: c["archived"] == true,
                persona_name: ["speaker", "persona", "agent"]
                    .into_iter()
                    .find_map(|k| opt(&c[k], "name"))
                    .unwrap_or_default(),
                repo_url: opt(c, "repo_url"),
                space_name: opt(&c["space"], "name"),
                space_color: opt(&c["space"], "color"),
                started_at: opt(c, "last_message_at").unwrap_or_else(|| string(c, "updated_at")),
                context_tokens: c["context_tokens"].as_i64(),
            })
            .collect();
        let workflows = self
            .rows("Workflows", "runs")
            .iter()
            .map(|v| {
                let step = array(v, "steps").last().unwrap_or(&Value::Null);
                ShWsMissionFleetWorkflowInput {
                    id: string(v, "id"),
                    name: string(v, "name"),
                    state: string(v, "state"),
                    created_at: string(v, "created_at"),
                    last_step_node_id: opt(step, "node_id"),
                    last_step_attempt: step["attempt"].as_i64(),
                }
            })
            .collect();
        sh_ws_mission_build_fleet(chats, workflows)
    }
    pub(in crate::shell::hub) fn queue(
        &self,
        filter: &str,
        lane: Option<&str>,
        mail: &str,
        query: String,
    ) -> ShWsMissionQueueResult {
        let inbox = self
            .rows("Inbox", "items")
            .iter()
            .map(|v| ShWsMissionInboxInput {
                id: string(v, "id"),
                kind: string(v, "kind"),
                title: string(v, "title"),
                summary: string(v, "summary"),
                agent_name: opt(&v["agent"], "name"),
                href: string(v, "href"),
                created_at: string(v, "created_at"),
                read: v["read"] == true,
                resolved: v["resolved"] == true,
                needs_you: v["needs_you"] == true,
            })
            .collect();
        let pushes = self
            .rows("Pushes", "requests")
            .iter()
            .map(|v| ShWsMissionPushInput {
                id: string(v, "id"),
                chat_id: string(v, "chat_id"),
                chat_title: string(v, "chat_title"),
                repository: string(v, "repository"),
                branch: string(v, "branch"),
                title: string(v, "title"),
                state: string(v, "state"),
                created_at: string(v, "created_at"),
                file_count: array(v, "files").len() as i64,
                persona_name: opt(&v["persona"], "name"),
            })
            .collect();
        let reviews = self
            .rows("Reviews", "reviews")
            .iter()
            .map(|v| ShWsMissionKnowledgeInput {
                id: string(v, "id"),
                page_id: string(v, "page_id"),
                page_title: string(v, "page_title"),
                page_path: string(v, "page_path"),
                state: string(v, "state"),
                note: string(v, "note"),
                created_at: string(v, "created_at"),
                pending_change_count: pending(v).count() as i64,
                total_change_count: array(v, "changes").len() as i64,
            })
            .collect();
        let entries = self
            .rows("Mail", "entries")
            .iter()
            .map(|v| ShWsMissionMailInput {
                id: string(v, "id"),
                action: string(v, "action"),
                dry_run: v["dry_run"] == true,
                undone: !v["undone_at"].is_null(),
                source_folder: string(v, "source_folder"),
                target_folder: string(v, "target_folder"),
                from_name: string(v, "from_name"),
                from_email: string(v, "from_email"),
                subject: string(v, "subject"),
                reason: string(v, "reason"),
                tier: string(v, "tier"),
                created_at: string(v, "created_at"),
            })
            .collect();
        let followups = self
            .rows("Follow-ups", "followups")
            .iter()
            .map(|v| {
                let wait = v["kind"] == "waiting_for";
                ShWsMissionFollowupInput {
                    id: string(v, "id"),
                    kind_label: if wait { "Waiting for" } else { "Follow up" }.into(),
                    subject: string(v, "subject"),
                    display_counterparty: opt(v, "counterparty_name")
                        .filter(|x| !x.is_empty())
                        .unwrap_or_else(|| string(v, "counterparty_email")),
                    note: string(v, "note"),
                    folder: string(v, "folder"),
                    created_at: string(v, "created_at"),
                    due_at: string(v, "due_at"),
                    is_waiting_for: wait,
                }
            })
            .collect();
        sh_ws_mission_build_queue(
            inbox,
            pushes,
            reviews,
            entries,
            followups,
            filter.into(),
            lane.map(String::from),
            mail.into(),
            query,
        )
    }
    pub(in crate::shell::hub) fn payload(&self, item: &Item) -> &Value {
        let (key, list) = match item.payload_kind.as_str() {
            "inbox" => ("Inbox", "items"),
            "knowledgeReview" => ("Reviews", "reviews"),
            "pushRequest" => ("Pushes", "requests"),
            "mailTriage" => ("Mail", "entries"),
            _ => ("Follow-ups", "followups"),
        };
        self.rows(key, list)
            .iter()
            .find(|v| v["id"] == item.payload_id)
            .unwrap_or(&Value::Null)
    }
    pub(super) fn plan(&self, items: &[Item]) -> Option<(String, Value)> {
        let ids = sh_ws_mission_clear_ids(
            items
                .iter()
                .map(|it| ShWsMissionClearInput {
                    payload_kind: it.payload_kind.clone(),
                    id: it.payload_id.clone(),
                    push_state: opt(self.payload(it), "state"),
                })
                .collect(),
        );
        let counts = [
            ids.inbox_ids.len(),
            ids.push_request_ids.len(),
            ids.knowledge_review_ids.len(),
            ids.mail_triage_ids.len(),
        ];
        if counts.iter().sum::<usize>() == 0 || counts.iter().any(|&n| n > 500) {
            return None;
        }
        let [a, b, c, d] = counts.map(|n| n as i64);
        // An omitted array can authorize an entire category on the server.
        Some((
            sh_ws_mission_clear_confirmation_message(a, b, c, d),
            json!({"scope":"all","inbox_ids":ids.inbox_ids,"push_request_ids":ids.push_request_ids,"knowledge_review_ids":ids.knowledge_review_ids,"mail_triage_ids":ids.mail_triage_ids}),
        ))
    }
    pub(super) fn decision(&self, item: &Item, yes: bool) -> Option<(String, Option<Value>)> {
        let id = &item.payload_id;
        let v = self.payload(item);
        if v.is_null() {
            return None;
        }
        match item.payload_kind.as_str() {
            "inbox" if v["kind"] == "approval" => {
                let id =
                    vesper_client_shell::workspace::inbox::sh_ws_inbox_approval_id(id.clone())?;
                valid(&id).then(|| {
                    (
                        format!("approvals/{id}/{}", if yes { "approve" } else { "deny" }),
                        None,
                    )
                })
            }
            "pushRequest"
                if valid(id) && v["state"] == "pending" && (!yes || inspector::push_allowed(v)) =>
            {
                Some((
                    format!("push-requests/{id}"),
                    Some(json!({"decision":if yes{"push"}else{"deny"}})),
                ))
            }
            "knowledgeReview" if valid(id) && valid(field(v, "page_id")) => {
                let decisions = data::pending(v)
                    .map(|index| json!({"index":index,"accept":yes}))
                    .collect::<Vec<_>>();
                if !decisions.is_empty() {
                    Some((
                        format!(
                            "knowledge/pages/{}/reviews/{id}/resolve",
                            field(v, "page_id")
                        ),
                        Some(json!({"decisions":decisions})),
                    ))
                } else if v["state"] == "suggested" && array(v, "changes").is_empty() {
                    Some((
                        format!(
                            "wiki/suggestions/{id}/{}",
                            if yes { "accept" } else { "reject" }
                        ),
                        None,
                    ))
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}
