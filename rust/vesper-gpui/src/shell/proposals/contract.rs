use super::*;
use serde_json::json;
use vesper_client_scenes::node_graph::workflows::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) enum Kind {
    Skill,
    Mining,
    Vm,
    Connector,
    Secret,
    Character,
    Gate,
    Calendar,
    Workflow,
    Audio,
    Video,
    Learning,
    Goal,
    Persona,
    Push,
}
use Kind::*;
pub(super) const ALL: [Kind; 15] = [
    Audio, Video, Learning, Workflow, Vm, Goal, Push, Calendar, Connector, Secret, Character, Gate,
    Persona, Mining, Skill,
];

pub(super) fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
pub(super) fn array<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().map_or(&[], Vec::as_slice)
}

impl Kind {
    pub fn topic(self) -> &'static str {
        match self {
            Skill | Mining => "skill",
            Vm => "vm_dep",
            Connector => "connector",
            Secret => "api_secret",
            Persona | Character => "persona",
            Gate => "pr_gate",
            Calendar => "calendar",
            Workflow => "workflow",
            Audio => "chat_audio",
            Video => "chat_video",
            Learning => "learning",
            Push => "push",
            Goal => "goal",
        }
    }
    pub fn title(self) -> &'static str {
        match self {
            Skill => "Skill",
            Mining => "Skill learning",
            Vm => "VM dependencies",
            Connector => "Connector",
            Secret => "API secret",
            Character => "Persona character",
            Gate => "PR gates",
            Calendar => "Calendar",
            Workflow => "Workflow",
            Audio => "Audio",
            Video => "Video",
            Learning => "Learning module",
            Goal => "Goal",
            Persona => "Persona",
            Push => "Push request",
        }
    }
    pub fn list(self, chat: &str) -> String {
        let suffix = match self {
            Skill => return "/api/v1/skill-proposals?status=pending".into(),
            Mining => return format!("/api/v1/skill-mining-jobs?chat_id={chat}&limit=10"),
            Calendar => {
                return format!(
                    "/api/v1/calendar/proposals?status=pending&limit=50&session_id={chat}"
                );
            }
            Vm => "vm-dependencies",
            Connector => "connector-proposals",
            Secret => "api-secret-proposals",
            Character => "persona-character-proposals",
            Gate => "pr-gate-proposals",
            Workflow => "workflows",
            Audio => "audio",
            Video => "videos",
            Learning => "learning-modules",
            Goal => "goal",
            Persona => "persona-proposals",
            Push => "push-requests",
        };
        format!("/api/v1/chats/{chat}/{suffix}")
    }
    pub fn rows(self, chat: &str, mut value: Value) -> Option<Vec<Value>> {
        let key = match self {
            Mining => "jobs",
            Vm | Push => "requests",
            Workflow => "runs",
            Audio => "audio",
            Video => "videos",
            Learning => "modules",
            _ => "proposals",
        };
        let mut rows = std::mem::take(value.get_mut(key)?.as_array_mut()?);
        rows.retain(|v| {
            if !valid(field(v, "id")) || (!v["chat_id"].is_null() && v["chat_id"] != chat) {
                return false;
            }
            match self {
                Skill => v["status"] == "pending",
                Mining => {
                    v["chat_id"] == chat && matches!(field(v, "status"), "queued" | "running")
                }
                Calendar => v["session_id"] == chat && v["status"] == "pending",
                Character | Gate | Persona => v["chat_id"] == chat && v["state"] == "pending",
                Vm | Workflow | Learning => v["chat_id"] == chat,
                Connector | Secret => v["state"].is_null() || v["state"] == "pending",
                Goal => {
                    v["chat_id"] == chat && matches!(field(v, "status"), "pending" | "proposed")
                }
                Audio | Video => true,
                Push => v["state"] == "pending",
            }
        });
        if self == Goal {
            for row in &mut rows {
                let d = &mut row["draft_contract"];
                if !d.is_object() {
                    *d = json!({});
                }
                if !d["verifier"].is_object() {
                    d["verifier"] = value["default_verifier"].clone();
                }
                // Match GoalContractDraftSeed when the proposal only suggests a title.
                for (k, n) in [
                    ("max_tokens", 4000000),
                    (
                        "max_spend_usd",
                        if d["lifetime"] == "standing" { 2 } else { 25 },
                    ),
                    ("max_iterations", 8),
                    ("max_wall_clock_sec", 21600),
                    ("auto_continue_sec", 30),
                ] {
                    if d[k].is_null() {
                        d[k] = json!(n);
                    }
                }
                if d["protected_paths"].is_null() {
                    d["protected_paths"] = json!(["tests/**", ".vesper/gates.yaml"]);
                }
            }
        }
        if self == Goal && value["goal"]["chat_id"] == chat && valid(field(&value["goal"], "id")) {
            let mut goal = value["goal"].take();
            if let Some(iteration) = array(&value, "iterations").last() {
                goal["iteration"] = iteration.clone();
            }
            rows.push(goal);
        }
        Some(rows)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Decision {
    Approve,
    OverridePush,
    AlwaysPush,
    Reject,
    Scope(&'static str),
    Batch,
    Stop,
    GoalAction(&'static str),
    WorkflowChoice(&'static str),
}

#[derive(Clone, PartialEq)]
pub(super) struct Ticket {
    pub kind: Kind,
    pub rows: Vec<Value>,
}
impl Ticket {
    pub fn data(&self) -> &Value {
        &self.rows[0]
    }
    pub fn present(&self, rows: &[Value]) -> bool {
        !self.rows.is_empty() && self.rows.iter().all(|v| rows.contains(v))
    }
    pub fn managed(&self) -> bool {
        let v = self.data();
        matches!(field(v, "kind"), "desktop_stdio" | "server_stdio")
            || v["source_type"] == "scripted_bundle"
            || v["bundle_files"].as_object().is_some_and(|m| !m.is_empty())
    }
    pub fn needs_secret(&self) -> bool {
        self.kind == Secret
            || (self.kind == Connector && !self.managed() && self.data()["auth_kind"] == "token")
    }
    pub fn authenticate(&self, action: Decision) -> bool {
        action != Decision::Reject
            && ((self.kind == Vm && self.data()["kind"] == "capability")
                || (self.kind == Connector && self.data()["kind"] == "desktop_stdio"))
    }
    pub fn post(
        &self,
        chat: &str,
        action: Decision,
        input: &str,
    ) -> Option<(String, Option<Value>)> {
        use Decision::*;
        if !valid(chat) || self.rows.is_empty() || (self.rows.len() != 1 && action != Batch) {
            return None;
        }
        let v = self.data();
        let id = field(v, "id");
        let input = input.trim();
        let positive = action == Approve;
        let verb = match action {
            Approve => "approve",
            Reject => "decline",
            _ => "",
        };
        if self
            .rows
            .iter()
            .any(|r| !valid(field(r, "id")) || (!r["chat_id"].is_null() && r["chat_id"] != chat))
        {
            return None;
        }
        let (path, body) = match self.kind {
            Skill if v["status"] == "pending" && !verb.is_empty() => {
                if positive
                    && (v["guard_status"] != "clean"
                        || !v["guard_findings"].is_array()
                        || field(v, "name").trim().is_empty()
                        || !v["body"].is_string()
                        || !array(v, "guard_findings").is_empty())
                {
                    return None;
                }
                (
                    format!(
                        "skill-proposals/{id}/{}",
                        if positive { "approve" } else { "reject" }
                    ),
                    None,
                )
            }
            Calendar
                if self
                    .rows
                    .iter()
                    .all(|p| p["status"] == "pending" && p["session_id"] == chat) =>
            {
                if action != Reject && self.rows.iter().any(super::calendar_unresolved) {
                    return None;
                }
                if action == Batch {
                    (
                        "calendar/proposals/approve-batch".into(),
                        Some(
                            json!({"ids":self.rows.iter().map(|v|field(v,"id")).collect::<Vec<_>>()}),
                        ),
                    )
                } else if !verb.is_empty() {
                    (
                        format!(
                            "calendar/proposals/{id}/{}",
                            if positive { "approve" } else { "reject" }
                        ),
                        None,
                    )
                } else {
                    return None;
                }
            }
            Character | Gate | Persona
                if !verb.is_empty() && v["chat_id"] == chat && v["state"] == "pending" =>
            {
                return Some((
                    format!("{}/{id}", self.kind.list(chat)),
                    Some(json!({"decision":verb})),
                ));
            }
            Vm if v["state"] == "pending" && v["chat_id"] == chat => {
                let decision = match action {
                    Reject => json!({"decision":"deny"}),
                    Scope(s) if scopes(v).contains(&s) => json!({"decision":"approve","scope":s}),
                    _ => return None,
                };
                (
                    format!("vm-dependency-requests/{id}/decide"),
                    Some(decision),
                )
            }
            Connector | Secret if v["state"].is_null() || v["state"] == "pending" => {
                if action == Reject {
                    let resource = if self.kind == Connector {
                        "connector-proposals"
                    } else {
                        "api-secret-proposals"
                    };
                    (format!("{resource}/{id}/decline"), None)
                } else if !positive || (self.needs_secret() && input.is_empty()) {
                    return None;
                } else if self.kind == Secret {
                    if ["host", "name", "placement"]
                        .iter()
                        .any(|k| field(v, k).is_empty())
                    {
                        return None;
                    }
                    let mut data = json!({"allowed_hosts":[v["host"]],"name":v["name"],"placement":v["placement"],"proposal_id":id,"value":input});
                    if !field(v, "placement_key").is_empty() {
                        data["placement_key"] = v["placement_key"].clone()
                    }
                    ("api-secrets".into(), Some(data))
                } else {
                    let mut data = json!({});
                    if self.needs_secret() {
                        data["token"] = json!(input)
                    }
                    if !v["space_ids"].is_null() {
                        data["space_ids"] = v["space_ids"].clone()
                    }
                    if !field(v, "bundle_sha256").is_empty() {
                        data["expected_sha256"] = v["bundle_sha256"].clone()
                    } else if v["source_type"] == "scripted_bundle"
                        || v["bundle_files"].as_object().is_some_and(|m| !m.is_empty())
                    {
                        return None;
                    }
                    (format!("connector-proposals/{id}/approve"), Some(data))
                }
            }
            Audio if action == Stop && matches!(field(v, "state"), "running" | "queued") => {
                (format!("chats/{chat}/audio/{id}/stop"), None)
            }
            Workflow
                if v["chat_id"] == chat && matches!(field(v, "state"), "waiting" | "running") =>
            {
                if action == Stop {
                    (format!("workflow-runs/{id}/stop"), None)
                } else if let WorkflowChoice(decision) = action {
                    let (node, approve, changes) = gate(v)?;
                    if !match decision {
                        "approve" => approve,
                        "changes" => changes && !input.is_empty(),
                        "reject" => true,
                        _ => false,
                    } {
                        return None;
                    }
                    (
                        format!("workflow-runs/{id}/gate"),
                        Some(json!({"node_id":node["id"],"decision":decision,"note":input})),
                    )
                } else {
                    return None;
                }
            }
            Push if v["state"] == "pending" => {
                let body = match action {
                    Approve if inspector::push_allowed(v) => json!({"decision": "push"}),
                    OverridePush if inspector::push_overridable(v) => {
                        json!({"decision": "push", "override_gates": true})
                    }
                    AlwaysPush if push::can_remember(v) => json!({"decision": "always"}),
                    Reject => json!({"decision": "deny"}),
                    _ => return None,
                };
                (format!("push-requests/{id}"), Some(body))
            }
            Goal if positive
                && v["chat_id"] == chat
                && v["status"] == "pending"
                && v["draft_contract"]["updates_goal_id"].is_string() =>
            {
                let goal = v["draft_contract"]["updates_goal_id"].as_str()?;
                uuid::Uuid::parse_str(goal).ok()?;
                (
                    format!("persona-tasks/{goal}/contract"),
                    Some(json!({"proposal_id":id})),
                )
            }
            Goal if positive && v["chat_id"] == chat && v["status"] == "pending" => {
                let draft = &v["draft_contract"];
                let title = field(draft, "title");
                let standing = wisp::is_draft(v);
                if title.trim().is_empty()
                    || (!standing && array(draft, "criteria").is_empty())
                    || (standing
                        && (wisp::policy(draft).is_empty()
                            || !(draft["unlimited"] == true && draft["plan_eligible"] == true
                                || draft["max_spend_usd"].as_f64().is_some_and(|v| v > 0.))))
                {
                    return None;
                }
                let prompt = field(draft, "original_prompt").trim();
                let mut criteria = Vec::new();
                for (index, c) in array(draft, "criteria").iter().enumerate() {
                    let text = field(c, "text").trim();
                    if text.is_empty() {
                        return None;
                    }
                    let cid = field(c, "id");
                    let source = field(c, "source");
                    criteria.push(json!({"id":if cid.is_empty(){format!("c{}",index+1)} else {cid.to_owned()},
                        "text":text,"source":if source.is_empty() {"drafted"} else {source},"status":"pending","evidence":""}));
                }
                let mut body = json!({"proposal_id":id,"title":title,"original_prompt":if prompt.is_empty(){title}else{prompt},"criteria":criteria});
                for key in [
                    "protected_paths",
                    "max_iterations",
                    "max_tokens",
                    "max_spend_usd",
                    "max_wall_clock_sec",
                    "auto_continue_sec",
                    "lifetime",
                    "surface",
                    "budget_period",
                    "placement",
                    "allow_host",
                    "notify_policy",
                    "worker_speed",
                    "unlimited",
                    "read_only",
                    "worker_model",
                    "worker_effort",
                    "wake_sources",
                    "character_svg",
                    "side_effects",
                ] {
                    if !draft[key].is_null() {
                        body[key] = draft[key].clone()
                    }
                }
                for k in ["persona_id", "harness", "model", "effort"] {
                    if let Some(s) = draft["verifier"][k].as_str().filter(|s| !s.is_empty()) {
                        body[format!("verifier_{k}")] = json!(s)
                    }
                }
                (format!("chats/{chat}/goals"), Some(body))
            }
            Goal if v["chat_id"] == chat && goal_actions(v).contains(&action) => {
                let GoalAction(action) = action else {
                    return None;
                };
                let mut body = None;
                let route = match action {
                    "custom_reply" | "continue-edited" if input.is_empty() => return None,
                    "custom_reply" => {
                        body = Some(json!({"action":"custom_reply","message":input}));
                        "resolve-pause"
                    }
                    "continue-edited" => {
                        body = Some(json!({"edited_brief":input}));
                        "continue"
                    }
                    "retry_now" | "extend_budget" | "stop_and_draft_pr" => {
                        body = Some(if action == "extend_budget" {
                            json!({"action":action,"add_iterations":4,"add_tokens":2000000,"add_spend_usd":10})
                        } else {
                            json!({"action":action})
                        });
                        "resolve-pause"
                    }
                    _ => action,
                };
                (format!("goals/{id}/{route}"), body)
            }
            Goal if matches!(action, Reject | GoalAction("suppress"))
                && v["chat_id"] == chat
                && v["status"] == "pending" =>
            {
                (
                    format!("goal-proposals/{id}/dismiss"),
                    Some(json!({"suppress_future":action==GoalAction("suppress")})),
                )
            }
            _ => return None,
        };
        Some((format!("/api/v1/{path}"), body))
    }
}

pub(super) fn scopes(v: &Value) -> Vec<&'static str> {
    match field(v, "kind") {
        "capability" if !field(v, "capability").is_empty() => {
            let mut s = vec!["chat"];
            if v["persona"].is_object() || v["persona_id"].is_string() {
                s.push("persona")
            }
            s
        }
        "space_packages" | "space_resources" if v["space_id"].is_string() => vec!["space"],
        "nix_packages" if !array(v, "packages").is_empty() => {
            let mut s = vec!["once"];
            if v["space_id"].is_string() {
                s.push("space")
            }
            if !field(v, "repo_key").is_empty() {
                s.push("repo")
            }
            s.push("always");
            s
        }
        _ => vec![],
    }
}

pub(super) fn gate(run: &Value) -> Option<(&Value, bool, bool)> {
    let steps = array(run, "steps");
    let step = steps.iter().rev().find(|s| s["state"] == "waiting")?;
    let node = array(&run["graph"], "nodes")
        .iter()
        .find(|n| n["id"] == step["node_id"] && n["type"] == "gate" && n["id"].is_string())?;
    let cfg = &node["config"];
    let failed = ng_workflow_failed_gate_check(
        cfg["requires_check"].as_str().map(str::to_owned),
        steps
            .iter()
            .rev()
            .map(|s| NgWorkflowStepInput {
                node_id: field(s, "node_id").into(),
                state: field(s, "state").into(),
                check_result: field(s, "check_result").into(),
            })
            .collect(),
    );
    let changes = ng_workflow_can_request_changes(
        cfg["retry_from"].as_str().map(str::to_owned),
        cfg["max_attempts"].as_i64(),
        step["attempt"].as_i64().unwrap_or_default(),
    );
    Some((node, failed.is_none(), changes))
}

pub(super) fn payload(v: &Value) -> &Value {
    v.get("payload_json").unwrap_or(&v["payload"])
}

pub(super) fn goal_actions(v: &Value) -> Vec<Decision> {
    use Decision::GoalAction;
    let mut actions = match field(v, "status") {
        "countdown_next" | "verdict_countdown" | "awaiting_approval" => {
            vec!["accept-done", "continue", "continue-edited", "stop"]
        }
        "paused_needs_you" => vec!["custom_reply", "accept-done", "stop"],
        "paused_user" => vec!["continue", "stop"],
        "running_worker" | "running" | "verifying" => vec!["pause", "stop"],
        _ => vec![],
    };
    if v["status"] == "paused_needs_you" {
        for a in ["retry_now", "extend_budget", "stop_and_draft_pr"] {
            if array(v, "pause_options").iter().any(|o| o["action"] == a) {
                actions.push(a)
            }
        }
    }
    actions.into_iter().map(GoalAction).collect()
}
