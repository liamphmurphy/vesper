//! A turn's checklist, in the one shape every harness's plan is turned into.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Event, EventType, Payload, claude_tool_name};
use crate::agentdef::re;
use crate::gocompat::{collapse_fields, null_default};

/// One step of a turn's checklist. Status is pending, in_progress, completed
/// or failed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub title: String,
    #[serde(default, deserialize_with = "null_default")]
    pub status: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub detail: String,
}

/// Vesper's own plan tool, for harnesses that have none.
pub const PLAN_TOOL_NAME: &str = "set_plan";

const PLAN_MAX_STEPS: usize = 50;
const PLAN_MAX_TITLE_RUNES: usize = 300;
const PLAN_MAX_DETAIL_RUNES: usize = 200;

/// The lifecycle event the chat's checklist reads: always the whole plan, so
/// a client never has to replay one harness's partial updates. An empty steps
/// list clears the plan.
pub fn plan_event(source: &str, steps: &[PlanStep]) -> Event {
    let steps = &steps[..steps.len().min(PLAN_MAX_STEPS)];
    let mut p = Payload::new();
    p.insert("state".into(), Value::from("plan"));
    p.insert("source".into(), Value::from(source));
    p.insert(
        "steps".into(),
        Value::Array(steps.iter().map(plan_step_value).collect()),
    );
    Event::new(EventType::Lifecycle, p)
}

fn plan_step_value(s: &PlanStep) -> Value {
    let mut m = Payload::new();
    m.insert("id".into(), Value::from(s.id.clone()));
    m.insert("title".into(), Value::from(s.title.clone()));
    m.insert("status".into(), Value::from(s.status.clone()));
    if !s.detail.is_empty() {
        m.insert("detail".into(), Value::from(s.detail.clone()));
    }
    Value::Object(m)
}

/// The steps of a plan event; empty for any other event.
pub fn plan_steps(e: &Event) -> Vec<PlanStep> {
    e.payload
        .get("steps")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

/// Maps each harness's step status onto `PlanStep`'s. `None` for a step that
/// left the plan (Claude's cancelled or deleted).
pub fn plan_status(s: &str) -> Option<&'static str> {
    match s {
        "completed" | "complete" | "done" => Some("completed"),
        "in_progress" | "inProgress" | "active" | "current" => Some("in_progress"),
        "failed" => Some("failed"),
        "cancelled" | "canceled" | "deleted" => None,
        _ => Some("pending"),
    }
}

fn clip_runes(s: String, max: usize) -> String {
    if s.chars().count() > max {
        s.chars().take(max).collect()
    } else {
        s
    }
}

/// A step title: one line, at most 300 runes.
pub fn plan_title(s: &str) -> String {
    clip_runes(collapse_fields(s), PLAN_MAX_TITLE_RUNES)
}

/// A step detail: one line, at most 200 runes.
pub fn plan_detail(s: &str) -> String {
    clip_runes(collapse_fields(s), PLAN_MAX_DETAIL_RUNES)
}

/// A sink for a turn's normalized events.
pub type EventSink = Arc<dyn Fn(Event) + Send + Sync>;

/// Wraps a turn's event sink so a plan written through a tool call also
/// arrives as a plan event, whichever harness wrote it: Claude Code's
/// TodoWrite, TaskCreate and TaskUpdate, and Vesper's set_plan (any harness).
/// Codex reports its plan outside tool calls and its parsers emit plan events
/// themselves; those pass through, minus repeats. Create one per turn:
/// Claude's tasks are numbered by its session, and a task this turn never saw
/// created is skipped.
pub fn track_plans(emit: EventSink) -> EventSink {
    let tracker = Mutex::new(PlanTracker::default());
    Arc::new(move |e: Event| {
        // Sessions emit from one read loop; the lock keeps the task list
        // sound and the order of plan events intact should another task emit
        // too. `emit` runs under it, as in Go, so it must not re-enter.
        let mut t = tracker.lock().unwrap_or_else(PoisonError::into_inner);
        t.observe(e, emit.as_ref());
    })
}

struct PlanCall {
    tool: &'static str,
    input: Value,
}

#[derive(Default)]
struct PlanTracker {
    /// tool call id → a plan call awaiting its result.
    pending: HashMap<String, PlanCall>,
    /// Claude Code's task list, from TaskCreate/TaskUpdate.
    tasks: Vec<PlanStep>,
    /// The plan last emitted, to drop repeats; `None` until one is.
    last: Option<Vec<PlanStep>>,
}

impl PlanTracker {
    fn observe(&mut self, e: Event, emit: &(dyn Fn(Event) + Send + Sync)) {
        if e.kind == EventType::Lifecycle
            && e.str_field("state") == "plan"
            && self.repeat(plan_steps(&e))
        {
            return;
        }
        let subagent = e.payload.get("subagent") == Some(&Value::Bool(true));
        let id = e.str_field("id").to_string();
        let tool = e.str_field("tool").to_string();
        let kind = e.kind;
        let input = e.payload.get("input").cloned().unwrap_or(Value::Null);
        let is_error = e
            .payload
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let output = e.str_field("output").to_string();
        emit(e);
        if subagent {
            // A sub agent's plan isn't the turn's.
            return;
        }
        match kind {
            EventType::ToolCall => {
                if let Some(tool) = plan_tool_of(&tool)
                    && !id.is_empty()
                {
                    self.pending.insert(id, PlanCall { tool, input });
                }
            }
            EventType::ToolResult => {
                let Some(call) = self.pending.remove(&id) else {
                    return;
                };
                // A refused or failed call changed nothing, set_plan's
                // validation errors included.
                if is_error {
                    return;
                }
                if let Some(steps) = self.apply(&call, &output)
                    && !self.repeat(steps.clone())
                {
                    emit(plan_event(call.tool, &steps));
                }
            }
            _ => {}
        }
    }

    /// Whether steps is the plan last emitted, recording it if not.
    fn repeat(&mut self, steps: Vec<PlanStep>) -> bool {
        if self.last.as_ref() == Some(&steps) {
            return true;
        }
        self.last = Some(steps);
        false
    }

    /// The plan after a successful plan call; `None` when the call doesn't
    /// change one this turn knows about.
    fn apply(&mut self, call: &PlanCall, output: &str) -> Option<Vec<PlanStep>> {
        match call.tool {
            PLAN_TOOL_NAME => {
                let input: SetPlanInput = decode(&call.input)?;
                let mut steps = Vec::with_capacity(input.steps.len());
                for s in input.steps {
                    let title = plan_title(&s.title);
                    if let Some(status) = plan_status(&s.status)
                        && !title.is_empty()
                    {
                        steps.push(PlanStep {
                            id: (steps.len() + 1).to_string(),
                            title,
                            status: status.into(),
                            detail: plan_detail(&s.detail),
                        });
                    }
                }
                Some(steps)
            }
            "TodoWrite" => {
                let input: TodoWriteInput = decode(&call.input)?;
                let mut steps = Vec::with_capacity(input.todos.len());
                for td in input.todos {
                    let title = plan_title(&td.content);
                    if let Some(status) = plan_status(&td.status)
                        && !title.is_empty()
                    {
                        steps.push(PlanStep {
                            id: (steps.len() + 1).to_string(),
                            title,
                            status: status.into(),
                            detail: String::new(),
                        });
                    }
                }
                Some(steps)
            }
            "TaskCreate" => {
                let input: TaskCreateInput = decode(&call.input)?;
                let title = plan_title(&input.subject);
                if title.is_empty() {
                    return None;
                }
                // Claude Code numbers the task in its result: "Task #3 created …".
                let id = CLAUDE_TASK_ID
                    .captures(output)
                    .map_or_else(|| (self.tasks.len() + 1).to_string(), |m| m[1].to_string());
                self.tasks.push(PlanStep {
                    id,
                    title,
                    status: "pending".into(),
                    detail: String::new(),
                });
                Some(self.tasks.clone())
            }
            "TaskUpdate" => {
                let input: TaskUpdateInput = decode(&call.input)?;
                let at = self.tasks.iter().rposition(|s| s.id == input.task_id)?;
                if !input.status.is_empty() {
                    match plan_status(&input.status) {
                        Some(status) => self.tasks[at].status = status.into(),
                        None => {
                            self.tasks.remove(at);
                            return Some(self.tasks.clone());
                        }
                    }
                }
                let title = plan_title(&input.subject);
                if !title.is_empty() {
                    self.tasks[at].title = title;
                }
                Some(self.tasks.clone())
            }
            _ => None,
        }
    }
}

/// Decodes a tool input as Go's json.Unmarshal would: `null` leaves the zero
/// value, a type mismatch fails.
fn decode<T: Default + DeserializeOwned>(v: &Value) -> Option<T> {
    if v.is_null() {
        return Some(T::default());
    }
    serde_json::from_value(v.clone()).ok()
}

fn plan_tool_of(tool: &str) -> Option<&'static str> {
    match claude_tool_name(tool) {
        "TodoWrite" => Some("TodoWrite"),
        "TaskCreate" => Some("TaskCreate"),
        "TaskUpdate" => Some("TaskUpdate"),
        PLAN_TOOL_NAME => Some(PLAN_TOOL_NAME),
        _ => None,
    }
}

static CLAUDE_TASK_ID: LazyLock<regex::Regex> = LazyLock::new(|| re(r"#([0-9]+)"));

/// set_plan's input; the MCP tool validates the same shape.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetPlanInput {
    #[serde(default, deserialize_with = "null_default")]
    pub steps: Vec<SetPlanStep>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetPlanStep {
    #[serde(default, deserialize_with = "null_default")]
    pub title: String,
    #[serde(default, deserialize_with = "null_default")]
    pub status: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub detail: String,
}

#[derive(Default, Deserialize)]
struct TodoWriteInput {
    #[serde(default, deserialize_with = "null_default")]
    todos: Vec<TodoItem>,
}

#[derive(Default, Deserialize)]
struct TodoItem {
    #[serde(default, deserialize_with = "null_default")]
    content: String,
    #[serde(default, deserialize_with = "null_default")]
    status: String,
}

#[derive(Default, Deserialize)]
struct TaskCreateInput {
    #[serde(default, deserialize_with = "null_default")]
    subject: String,
}

#[derive(Default, Deserialize)]
struct TaskUpdateInput {
    #[serde(default, rename = "taskId", deserialize_with = "null_default")]
    task_id: String,
    #[serde(default, deserialize_with = "null_default")]
    subject: String,
    #[serde(default, deserialize_with = "null_default")]
    status: String,
}

/// A step of Codex exec's todo_list item ({text, completed}) or of the
/// app-server's turn/plan/updated ({step, status}).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct CodexPlanItem {
    #[serde(default, deserialize_with = "null_default")]
    pub text: String,
    #[serde(default, deserialize_with = "null_default")]
    pub completed: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub step: String,
    #[serde(default, deserialize_with = "null_default")]
    pub status: String,
}

/// Turns Codex's plan into `PlanStep`s. Its app-server reports each step's
/// status; exec's todo_list only says whether a step is completed, so the
/// first open step is taken as the one under way, as Codex works in order.
pub fn codex_plan(items: &[CodexPlanItem]) -> Vec<PlanStep> {
    let mut steps = Vec::with_capacity(items.len());
    let mut open = false;
    for it in items {
        let title = plan_title(&format!("{}{}", it.step, it.text));
        if title.is_empty() {
            continue;
        }
        let Some(mut status) = plan_status(&it.status) else {
            continue;
        };
        if it.status.is_empty() {
            status = if it.completed {
                "completed"
            } else if !open {
                "in_progress"
            } else {
                "pending"
            };
        }
        if status == "in_progress" {
            open = true;
        }
        steps.push(PlanStep {
            id: (steps.len() + 1).to_string(),
            title,
            status: status.into(),
            detail: String::new(),
        });
    }
    steps
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::core::payload;

    fn plans(events: Vec<Event>) -> Vec<Vec<PlanStep>> {
        let out = Arc::new(Mutex::new(Vec::new()));
        let sink_out = out.clone();
        let sink = track_plans(Arc::new(move |e: Event| {
            if e.kind == EventType::Lifecycle && e.str_field("state") == "plan" {
                sink_out.lock().unwrap().push(plan_steps(&e));
            }
        }));
        for e in events {
            sink(e);
        }
        out.lock().unwrap().clone()
    }

    fn call(id: &str, tool: &str, input: Value) -> Event {
        Event::new(
            EventType::ToolCall,
            payload(json!({"id": id, "tool": tool, "input": input})),
        )
    }

    fn result(id: &str, output: &str, is_err: bool) -> Event {
        Event::new(
            EventType::ToolResult,
            payload(json!({"id": id, "is_error": is_err, "output": output})),
        )
    }

    fn steps(s: &[&str]) -> Vec<PlanStep> {
        s.chunks(2)
            .enumerate()
            .map(|(i, p)| PlanStep {
                id: (i + 1).to_string(),
                title: p[0].into(),
                status: p[1].into(),
                detail: String::new(),
            })
            .collect()
    }

    fn step(id: &str, title: &str, status: &str) -> PlanStep {
        PlanStep {
            id: id.into(),
            title: title.into(),
            status: status.into(),
            detail: String::new(),
        }
    }

    #[test]
    fn todo_write_sends_the_whole_list() {
        let got = plans(vec![
            call(
                "t1",
                "TodoWrite",
                json!({"todos": [
                    {"content": "Read the parser", "status": "in_progress"},
                    {"content": "Write tests", "status": "pending"},
                    {"content": "Dropped idea", "status": "cancelled"},
                ]}),
            ),
            result("t1", "ok", false),
        ]);
        assert_eq!(
            got,
            vec![steps(&[
                "Read the parser",
                "in_progress",
                "Write tests",
                "pending"
            ])]
        );
    }

    #[test]
    fn claude_task_updates_apply_to_the_whole_list() {
        let got = plans(vec![
            call("c1", "TaskCreate", json!({"subject": "Check status"})),
            result("c1", "Task #5 created successfully: Check status", false),
            call("c2", "TaskCreate", json!({"subject": "Count lines"})),
            result("c2", "Task #6 created successfully: Count lines", false),
            call(
                "u1",
                "TaskUpdate",
                json!({"taskId": "5", "status": "completed"}),
            ),
            result("u1", "Updated task #5 status", false),
            call(
                "u2",
                "TaskUpdate",
                json!({"taskId": "1", "status": "completed"}),
            ),
            result("u2", "Updated task #1 status", false),
            call(
                "u3",
                "TaskUpdate",
                json!({"taskId": "6", "status": "deleted"}),
            ),
            result("u3", "Updated task #6 status", false),
        ]);
        assert_eq!(
            got,
            vec![
                vec![step("5", "Check status", "pending")],
                vec![
                    step("5", "Check status", "pending"),
                    step("6", "Count lines", "pending")
                ],
                vec![
                    step("5", "Check status", "completed"),
                    step("6", "Count lines", "pending")
                ],
                vec![step("5", "Check status", "completed")],
            ]
        );
    }

    #[test]
    fn set_plan_from_every_harness_name() {
        let input = json!({"steps": [
            {"title": "Plan", "status": "completed"},
            {"title": "Build", "status": "in_progress", "detail": "Waiting on  internal/runner  tests"},
            {"title": "Ship", "status": "failed"},
            {"title": "  ", "status": "pending"},
        ]});
        let mut want = steps(&[
            "Plan",
            "completed",
            "Build",
            "in_progress",
            "Ship",
            "failed",
        ]);
        want[1].detail = "Waiting on internal/runner tests".into();
        for name in [
            "mcp__vesper__set_plan",
            "mcp__lazyagents__set_plan",
            "set_plan",
        ] {
            assert_eq!(
                plans(vec![
                    call("s", name, input.clone()),
                    result("s", "{}", false)
                ]),
                vec![want.clone()],
                "{name}"
            );
        }
    }

    #[test]
    fn emits_when_step_detail_changes() {
        let got = plans(vec![
            call(
                "1",
                "set_plan",
                json!({"steps": [{"title": "Run tests", "status": "in_progress", "detail": "Go server suite"}]}),
            ),
            result("1", "{}", false),
            call(
                "2",
                "set_plan",
                json!({"steps": [{"title": "Run tests", "status": "in_progress", "detail": "macOS Swift suite"}]}),
            ),
            result("2", "{}", false),
        ]);
        assert_eq!(got.len(), 2);
        assert_eq!(got[1][0].detail, "macOS Swift suite");
    }

    #[test]
    fn ignores_failed_subagent_and_other_servers_calls() {
        let input = json!({"steps": [{"title": "A", "status": "pending"}]});
        let mut sub = call("s2", "set_plan", input.clone());
        sub.payload.insert("subagent".into(), Value::Bool(true));
        let mut sub_res = result("s2", "{}", false);
        sub_res.payload.insert("subagent".into(), Value::Bool(true));
        let got = plans(vec![
            call("s1", "set_plan", input.clone()),
            result("s1", "steps: give 1–50 steps", true),
            sub,
            sub_res,
            call("s3", "github.set_plan", input),
            result("s3", "{}", false),
        ]);
        assert!(got.is_empty(), "{got:?}");
    }

    #[test]
    fn drops_a_repeated_plan() {
        let input = json!({"steps": [{"title": "A", "status": "pending"}]});
        let got = plans(vec![
            call("1", "set_plan", input.clone()),
            result("1", "{}", false),
            call("2", "set_plan", input),
            result("2", "{}", false),
            plan_event("codex", &steps(&["A", "pending"])),
            plan_event("codex", &steps(&["A", "completed"])),
        ]);
        assert_eq!(got.len(), 2);
    }

    #[test]
    fn clears_the_plan() {
        let got = plans(vec![
            call("1", "set_plan", json!({"steps": [{"title": "A"}]})),
            result("1", "{}", false),
            call("2", "set_plan", json!({"steps": []})),
            result("2", "{}", false),
            // Go's json.Unmarshal of null leaves the zero value: also a clear,
            // and a repeat of the empty plan.
            call("3", "set_plan", Value::Null),
            result("3", "{}", false),
        ]);
        assert_eq!(got.len(), 2);
        assert!(got[1].is_empty());
    }

    #[test]
    fn codex_todo_list_becomes_a_plan() {
        let items: Vec<CodexPlanItem> = serde_json::from_value(json!([
            {"text": "Read code", "completed": true},
            {"text": "Edit", "completed": false},
            {"text": "Test", "completed": false},
        ]))
        .unwrap();
        assert_eq!(
            codex_plan(&items),
            steps(&[
                "Read code",
                "completed",
                "Edit",
                "in_progress",
                "Test",
                "pending"
            ])
        );
        let items: Vec<CodexPlanItem> = serde_json::from_value(json!([
            {"step": "Read code", "status": "completed"},
            {"step": "Edit", "status": "inProgress"},
            {"step": "Test", "status": "pending"},
        ]))
        .unwrap();
        assert_eq!(
            codex_plan(&items),
            steps(&[
                "Read code",
                "completed",
                "Edit",
                "in_progress",
                "Test",
                "pending"
            ])
        );
    }

    #[test]
    fn plan_event_json_matches_go() {
        let golden: Vec<&str> = include_str!("../../testdata/golden/json.txt")
            .lines()
            .collect();
        let mut s = steps(&["A", "pending", "B", "in_progress"]);
        s[1].detail = "d".into();
        let e = plan_event("codex", &s);
        // Payloads are JSON maps, so step members come out in sorted order
        // where Go keeps PlanStep's field order; the documents are equal.
        let want: Value = serde_json::from_str(golden[3]).unwrap();
        assert_eq!(Value::Object(e.payload), want);
    }
}
