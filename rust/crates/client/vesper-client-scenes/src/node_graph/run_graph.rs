//! Portable RunGraph construction, folding/grouping layout, status/flag classification,
//! and conversion to `NgDocument`.

use std::collections::{HashMap, HashSet};

use super::model::{NgDocument, NgEdge, NgNode, NgPoint, NgRect, NgShape, NgTone};
use super::time::{epoch, format_duration};

pub const NG_RUN_GROUP_THRESHOLD: i64 = 12;
pub const NG_RUN_MIN_GROUP: usize = 3;

pub const NG_RUN_COLUMN_STEP: f64 = 168.0;
pub const NG_RUN_NODE_WIDTH: f64 = 148.0;
pub const NG_RUN_NODE_HEIGHT: f64 = 54.0;
pub const NG_RUN_MORE_HEIGHT: f64 = 36.0;
pub const NG_RUN_MAIN_Y: f64 = 24.0;
pub const NG_RUN_BRANCH_Y: f64 = NG_RUN_MAIN_Y + NG_RUN_NODE_HEIGHT + 36.0;
pub const NG_RUN_ROW_STEP: f64 = 66.0;
pub const NG_RUN_BRANCH_INDENT: f64 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum NgNodeStatus {
    Pending,
    Running,
    Waiting,
    Done,
    Failed,
    Cancelled,
}

impl NgNodeStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn tone(self) -> NgTone {
        match self {
            Self::Done => NgTone::Done,
            Self::Running => NgTone::Accent,
            Self::Waiting => NgTone::Human,
            Self::Failed => NgTone::Blocked,
            Self::Pending | Self::Cancelled => NgTone::Neutral,
        }
    }

    fn is_active(self) -> bool {
        matches!(self, Self::Running | Self::Waiting | Self::Pending)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum NgGateKind {
    Approval,
    HumanReply,
    MockupReview,
}

impl NgGateKind {
    fn from_raw(raw: &str) -> Option<Self> {
        match raw {
            "approval" => Some(Self::Approval),
            "human_reply" => Some(Self::HumanReply),
            "mockup_review" => Some(Self::MockupReview),
            _ => None,
        }
    }

    fn raw_value(self) -> &'static str {
        match self {
            Self::Approval => "approval",
            Self::HumanReply => "human_reply",
            Self::MockupReview => "mockup_review",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Approval => "Approval",
            Self::HumanReply => "Reply",
            Self::MockupReview => "Mockup review",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum NgGateState {
    Pending,
    Resolved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum NgSubagentFlag {
    Capped,
    Spinning,
    QueueBound,
    Serial,
    Failed,
}

impl NgSubagentFlag {
    pub fn label(self) -> &'static str {
        match self {
            Self::Capped => "capped ↓",
            Self::Spinning => "spinning",
            Self::QueueBound => "queue",
            Self::Serial => "serial!",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgTurnNode {
    pub id: String,
    pub turn: i64,
    pub trigger: String,
    pub status: NgNodeStatus,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub duration_ms: Option<f64>,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgSubagentNode {
    pub id: String,
    pub run_id: String,
    pub agent: String,
    pub status: NgNodeStatus,
    pub cost_usd: f64,
    pub depth: i64,
    pub child_count: i64,
    pub expanded: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgSubagentJobNode {
    pub id: String,
    pub job_id: String,
    pub turn: i64,
    pub batch_id: Option<String>,
    pub batch_size: i64,
    pub agent_type: String,
    pub role: String,
    pub reason: String,
    pub requested_tier: String,
    pub tier: String,
    pub model: String,
    pub effort: String,
    pub status: NgNodeStatus,
    pub tool_calls: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
    pub cost_usd: Option<f64>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub queued_ms: Option<f64>,
    pub duration_ms: Option<f64>,
    pub prompt: String,
    pub result_text: String,
    pub error: String,
    pub flags: Vec<NgSubagentFlag>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgGateNode {
    pub id: String,
    pub gate: NgGateKind,
    pub state: NgGateState,
    pub after_turn: i64,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgErrorNode {
    pub id: String,
    pub turn: i64,
    pub seq: i64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgOutcomeNode {
    pub id: String,
    pub status: NgNodeStatus,
    pub text: String,
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum NgRunGraphNode {
    Turn { node: NgTurnNode },
    SubagentRun { node: NgSubagentNode },
    SubagentJob { node: NgSubagentJobNode },
    Gate { node: NgGateNode },
    Error { node: NgErrorNode },
    Outcome { node: NgOutcomeNode },
}

impl NgRunGraphNode {
    pub fn id(&self) -> &str {
        match self {
            Self::Turn { node } => &node.id,
            Self::SubagentRun { node } => &node.id,
            Self::SubagentJob { node } => &node.id,
            Self::Gate { node } => &node.id,
            Self::Error { node } => &node.id,
            Self::Outcome { node } => &node.id,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum NgEdgeKind {
    Sequence,
    Delegation,
    Resume,
}

impl NgEdgeKind {
    fn raw_value(self) -> &'static str {
        match self {
            Self::Sequence => "sequence",
            Self::Delegation => "delegation",
            Self::Resume => "resume",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NgRunGraphEdge {
    pub id: String,
    pub kind: NgEdgeKind,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgRunGraph {
    pub nodes: Vec<NgRunGraphNode>,
    pub edges: Vec<NgRunGraphEdge>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgGroupItem {
    pub id: String,
    pub turns: Vec<NgTurnNode>,
    pub status: NgNodeStatus,
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum NgMainItem {
    Node { node: NgRunGraphNode },
    Group { group: NgGroupItem },
}

impl NgMainItem {
    pub fn id(&self) -> &str {
        match self {
            Self::Node { node } => node.id(),
            Self::Group { group } => &group.id,
        }
    }
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum NgBranchItem {
    Node {
        node: NgRunGraphNode,
        depth: i64,
    },
    More {
        id: String,
        parent: String,
        count: i64,
        depth: i64,
    },
}

impl NgBranchItem {
    pub fn id(&self) -> &str {
        match self {
            Self::Node { node, .. } => node.id(),
            Self::More { id, .. } => id,
        }
    }

    pub fn depth(&self) -> i64 {
        match self {
            Self::Node { depth, .. } | Self::More { depth, .. } => *depth,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgColumn {
    pub main: NgMainItem,
    pub branch: Vec<NgBranchItem>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgRunGraphLayout {
    pub columns: Vec<NgColumn>,
    pub turn_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NgItemLabels {
    pub title: String,
    pub subtitle: String,
    pub status: NgNodeStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NgSeqTurn {
    pub seq: i64,
    pub turn: i64,
}

// MARK: - Projected Inputs from API.RunDetail

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgRunInput {
    pub state: String,
    pub wait_reason: Option<String>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub outcome: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgRunTurnInput {
    pub seq: i64,
    pub trigger: String,
    pub status: String,
    pub exit_code: Option<i64>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgRunEventInput {
    pub seq: i64,
    pub event_type: String,
    pub at: String,
    pub state: Option<String>,
    pub turn: Option<i64>,
    pub reason: Option<String>,
    pub scope: Option<String>,
    pub artifact_id: Option<String>,
    pub message: Option<String>,
    pub error: Option<String>,
    pub subagent_id: Option<String>,
    pub has_kind: bool,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgSubagentJobInput {
    pub id: String,
    pub batch_id: Option<String>,
    pub agent_type: String,
    pub role: String,
    pub reason: String,
    pub requested_tier: String,
    pub tier: String,
    pub model: String,
    pub effort: String,
    pub status: String,
    pub tool_calls: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
    pub cost_usd: Option<f64>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub prompt: String,
    pub result_text: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgRunDetailInput {
    pub run: NgRunInput,
    pub turns: Vec<NgRunTurnInput>,
    pub events: Vec<NgRunEventInput>,
    pub subagent_jobs: Vec<NgSubagentJobInput>,
}

fn is_ended_state(state: &str) -> bool {
    matches!(state, "completed" | "failed" | "cancelled")
}

#[uniffi::export]
pub fn ng_run_status(state: String) -> NgNodeStatus {
    match state.as_str() {
        "queued" | "starting" => NgNodeStatus::Pending,
        "running" => NgNodeStatus::Running,
        "completed" => NgNodeStatus::Done,
        "failed" => NgNodeStatus::Failed,
        "cancelled" => NgNodeStatus::Cancelled,
        _ => NgNodeStatus::Waiting,
    }
}

#[uniffi::export]
pub fn ng_subagent_job_status(status: String) -> NgNodeStatus {
    match status.as_str() {
        "queued" => NgNodeStatus::Pending,
        "running" => NgNodeStatus::Running,
        "completed" => NgNodeStatus::Done,
        "failed" => NgNodeStatus::Failed,
        "canceled" | "cancelled" => NgNodeStatus::Cancelled,
        _ => NgNodeStatus::Pending,
    }
}

#[uniffi::export]
pub fn ng_subagent_flags(
    requested_tier: String,
    tier: String,
    status: String,
    tool_calls: i64,
    queued_ms: Option<f64>,
    duration_ms: Option<f64>,
    serial_in_turn: bool,
) -> Vec<NgSubagentFlag> {
    let mut flags = Vec::new();
    if !requested_tier.is_empty() && !tier.is_empty() && requested_tier != tier {
        flags.push(NgSubagentFlag::Capped);
    }
    if status == "failed" {
        flags.push(NgSubagentFlag::Failed);
    }
    if tool_calls >= 20 {
        flags.push(NgSubagentFlag::Spinning);
    }
    if let Some(q) = queued_ms
        && q >= 5_000.0
        && (duration_ms.is_none() || q > duration_ms.unwrap_or(0.0))
    {
        flags.push(NgSubagentFlag::QueueBound);
    }
    if serial_in_turn {
        flags.push(NgSubagentFlag::Serial);
    }
    flags
}

fn turn_status(turn: &NgRunTurnInput, run: &NgRunInput, is_last: bool) -> NgNodeStatus {
    if turn.status == "done" {
        if let Some(exit) = turn.exit_code
            && exit != 0
        {
            return NgNodeStatus::Failed;
        }
        return if is_last && run.state == "failed" {
            NgNodeStatus::Failed
        } else {
            NgNodeStatus::Done
        };
    }
    if is_ended_state(&run.state) {
        return if run.state == "completed" {
            NgNodeStatus::Done
        } else {
            ng_run_status(run.state.clone())
        };
    }
    if turn.status == "pending" {
        NgNodeStatus::Pending
    } else {
        NgNodeStatus::Running
    }
}

#[uniffi::export]
pub fn ng_turn_by_event(mut events: Vec<NgRunEventInput>) -> Vec<NgSeqTurn> {
    events.sort_by_key(|e| e.seq);
    let mut out = Vec::with_capacity(events.len());
    let mut turn = 0i64;
    for e in &events {
        if e.event_type == "lifecycle"
            && e.state.as_deref() == Some("turn_started")
            && let Some(t) = e.turn
        {
            turn = t;
        }
        out.push(NgSeqTurn { seq: e.seq, turn });
    }
    out
}

#[uniffi::export]
pub fn ng_final_message(mut events: Vec<NgRunEventInput>) -> Option<String> {
    events.sort_by_key(|a| std::cmp::Reverse(a.seq));
    for e in &events {
        if e.event_type == "message"
            && !e.has_kind
            && let Some(text) = &e.text
        {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn turn_starts(events: &[NgRunEventInput]) -> Vec<(i64, f64)> {
    events
        .iter()
        .filter_map(|e| {
            if e.event_type == "lifecycle" && e.state.as_deref() == Some("turn_started") {
                Some((e.turn?, epoch(&e.at)))
            } else {
                None
            }
        })
        .collect()
}

fn turn_at(starts: &[(i64, f64)], iso: &str) -> i64 {
    let t = epoch(iso);
    let mut turn = 0i64;
    for &(s_turn, s_at) in starts {
        if s_at <= t && s_turn >= turn {
            turn = s_turn;
        }
    }
    turn
}

#[uniffi::export]
pub fn ng_build_run_graph(detail: NgRunDetailInput) -> NgRunGraph {
    let mut nodes: Vec<NgRunGraphNode> = Vec::new();
    let mut edges: Vec<NgRunGraphEdge> = Vec::new();

    let add_edge = |edges: &mut Vec<NgRunGraphEdge>, kind: NgEdgeKind, from: String, to: String| {
        let id = format!("{}:{}->{}", kind.raw_value(), from, to);
        edges.push(NgRunGraphEdge { id, kind, from, to });
    };

    let run = &detail.run;
    let mut events = detail.events.clone();
    events.sort_by_key(|e| e.seq);

    let by_event_vec = ng_turn_by_event(events.clone());
    let by_event: HashMap<i64, i64> = by_event_vec.into_iter().map(|p| (p.seq, p.turn)).collect();

    let mut turns = detail.turns.clone();
    turns.sort_by_key(|t| t.seq);
    if turns.is_empty() && (!events.is_empty() || !detail.subagent_jobs.is_empty()) {
        turns.push(NgRunTurnInput {
            seq: 0,
            trigger: "start".to_string(),
            status: if is_ended_state(&run.state) {
                "done".to_string()
            } else {
                "running".to_string()
            },
            exit_code: None,
            started_at: run.started_at.clone(),
            ended_at: run.ended_at.clone(),
            cost_usd: None,
        });
    }

    let turn_ids: HashSet<i64> = turns.iter().map(|t| t.seq).collect();
    let turn_of = |n: i64| -> Option<i64> {
        if turn_ids.contains(&n) {
            return Some(n);
        }
        let mut best = turns.first().map(|t| t.seq);
        for t in &turns {
            if t.seq <= n {
                best = Some(t.seq);
            }
        }
        best
    };

    let mut waits: HashMap<i64, &NgRunEventInput> = HashMap::new();
    for e in &events {
        if e.event_type == "lifecycle" && e.state.as_deref() == Some("waiting") {
            let t = *by_event.get(&e.seq).unwrap_or(&0);
            waits.insert(t, e);
        }
    }

    let add_gate = |nodes: &mut Vec<NgRunGraphNode>,
                    prev: i64,
                    kind: NgGateKind,
                    state: NgGateState|
     -> String {
        let mut detail_str = None;
        if let Some(w) = waits.get(&prev)
            && w.reason.as_deref() == Some(kind.raw_value())
        {
            let s = w
                .scope
                .as_deref()
                .filter(|s| !s.is_empty())
                .or_else(|| w.artifact_id.as_deref().filter(|s| !s.is_empty()));
            if let Some(val) = s {
                detail_str = Some(val.to_string());
            }
        }
        let id = format!("gate:{prev}");
        nodes.push(NgRunGraphNode::Gate {
            node: NgGateNode {
                id: id.clone(),
                gate: kind,
                state,
                after_turn: prev,
                detail: detail_str,
            },
        });
        id
    };

    let mut prev_id: Option<String> = None;
    for (i, t) in turns.iter().enumerate() {
        let id = format!("turn:{}", t.seq);
        let duration_ms = t
            .ended_at
            .as_deref()
            .map(|end| (epoch(end) - epoch(&t.started_at)) * 1000.0);
        nodes.push(NgRunGraphNode::Turn {
            node: NgTurnNode {
                id: id.clone(),
                turn: t.seq,
                trigger: t.trigger.clone(),
                status: turn_status(t, run, i == turns.len() - 1),
                started_at: t.started_at.clone(),
                ended_at: t.ended_at.clone(),
                duration_ms,
                cost_usd: t.cost_usd,
            },
        });
        if let Some(prev) = prev_id {
            let prev_seq = turns[i - 1].seq;
            let gate_kind = if t.trigger == "comment" {
                Some(NgGateKind::HumanReply)
            } else if t.trigger == "approval" {
                if waits.get(&prev_seq).and_then(|w| w.reason.as_deref()) == Some("mockup_review") {
                    Some(NgGateKind::MockupReview)
                } else {
                    Some(NgGateKind::Approval)
                }
            } else {
                None
            };
            if let Some(kind) = gate_kind {
                let g_id = add_gate(&mut nodes, prev_seq, kind, NgGateState::Resolved);
                add_edge(&mut edges, NgEdgeKind::Sequence, prev, g_id.clone());
                add_edge(&mut edges, NgEdgeKind::Resume, g_id, id.clone());
            } else {
                add_edge(&mut edges, NgEdgeKind::Sequence, prev, id.clone());
            }
        }
        prev_id = Some(id);
    }

    if let Some(last) = turns.last()
        && run.state == "waiting"
        && let Some(kind) = run.wait_reason.as_deref().and_then(NgGateKind::from_raw)
    {
        let g_id = add_gate(&mut nodes, last.seq, kind, NgGateState::Pending);
        add_edge(
            &mut edges,
            NgEdgeKind::Sequence,
            format!("turn:{}", last.seq),
            g_id,
        );
    }

    for e in &events {
        if e.event_type == "error" {
            let turn = turn_of(*by_event.get(&e.seq).unwrap_or(&0)).unwrap_or(0);
            let msg = e
                .message
                .as_deref()
                .filter(|s| !s.is_empty())
                .or_else(|| e.error.as_deref().filter(|s| !s.is_empty()))
                .unwrap_or("error")
                .to_string();
            let id = format!("error:{}", e.seq);
            nodes.push(NgRunGraphNode::Error {
                node: NgErrorNode {
                    id: id.clone(),
                    turn,
                    seq: e.seq,
                    message: msg,
                },
            });
            if turn_ids.contains(&turn) {
                add_edge(&mut edges, NgEdgeKind::Sequence, format!("turn:{turn}"), id);
            }
        }
    }

    let starts = turn_starts(&events);

    let mut job_turn: HashMap<String, i64> = HashMap::new();
    for e in &events {
        if e.event_type == "lifecycle" {
            let state = e.state.as_deref().unwrap_or("");
            if state != "subagent_queued" && state != "subagent_started" {
                continue;
            }
            if let Some(sid) = e.subagent_id.as_deref().filter(|s| !s.is_empty()) {
                job_turn
                    .entry(sid.to_string())
                    .or_insert_with(|| *by_event.get(&e.seq).unwrap_or(&0));
            }
        }
    }

    let mut sorted_jobs = detail.subagent_jobs.clone();
    sorted_jobs.sort_by(|a, b| {
        let ta = epoch(&a.created_at);
        let tb = epoch(&b.created_at);
        if ta == tb {
            a.id.cmp(&b.id)
        } else {
            ta.partial_cmp(&tb).unwrap_or(std::cmp::Ordering::Equal)
        }
    });

    let mut batch_count: HashMap<String, i64> = HashMap::new();
    for j in &sorted_jobs {
        if let Some(bid) = j.batch_id.as_deref().filter(|s| !s.is_empty()) {
            *batch_count.entry(bid.to_string()).or_insert(0) += 1;
        }
    }

    let resolved_jobs: Vec<(&NgSubagentJobInput, i64)> = sorted_jobs
        .iter()
        .filter_map(|j| {
            let raw_turn = job_turn
                .get(&j.id)
                .copied()
                .unwrap_or_else(|| turn_at(&starts, &j.created_at));
            turn_of(raw_turn).map(|turn| (j, turn))
        })
        .collect();

    let mut unbatched_per_turn: HashMap<i64, i64> = HashMap::new();
    for &(j, turn) in &resolved_jobs {
        if j.batch_id.as_deref().is_none_or(str::is_empty) {
            *unbatched_per_turn.entry(turn).or_insert(0) += 1;
        }
    }

    for (j, turn) in resolved_jobs {
        let id = format!("job:{}", j.id);
        let created_epoch = epoch(&j.created_at);
        let queued_ms = j
            .started_at
            .as_deref()
            .map(|s| ((epoch(s) - created_epoch) * 1000.0).max(0.0));
        let duration_ms = match (j.started_at.as_deref(), j.completed_at.as_deref()) {
            (Some(s), Some(c)) => Some(((epoch(c) - epoch(s)) * 1000.0).max(0.0)),
            _ => None,
        };
        let batch_id = j
            .batch_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let batch_size = batch_id
            .as_deref()
            .and_then(|bid| batch_count.get(bid).copied())
            .unwrap_or(1);
        let status = ng_subagent_job_status(j.status.clone());
        let serial_in_turn =
            batch_id.is_none() && unbatched_per_turn.get(&turn).copied().unwrap_or(0) >= 3;
        let flags = ng_subagent_flags(
            j.requested_tier.clone(),
            j.tier.clone(),
            j.status.clone(),
            j.tool_calls,
            queued_ms,
            duration_ms,
            serial_in_turn,
        );
        nodes.push(NgRunGraphNode::SubagentJob {
            node: NgSubagentJobNode {
                id: id.clone(),
                job_id: j.id.clone(),
                turn,
                batch_id,
                batch_size,
                agent_type: j.agent_type.clone(),
                role: j.role.clone(),
                reason: j.reason.clone(),
                requested_tier: j.requested_tier.clone(),
                tier: j.tier.clone(),
                model: j.model.clone(),
                effort: j.effort.clone(),
                status,
                tool_calls: j.tool_calls,
                input_tokens: j.input_tokens,
                output_tokens: j.output_tokens,
                cached_tokens: j.cached_tokens,
                cost_usd: j.cost_usd,
                created_at: j.created_at.clone(),
                started_at: j.started_at.clone(),
                completed_at: j.completed_at.clone(),
                queued_ms,
                duration_ms,
                prompt: j.prompt.clone(),
                result_text: j.result_text.clone(),
                error: j.error.clone(),
                flags,
            },
        });
        add_edge(
            &mut edges,
            NgEdgeKind::Delegation,
            format!("turn:{turn}"),
            id,
        );
    }

    if is_ended_state(&run.state) {
        nodes.push(NgRunGraphNode::Outcome {
            node: NgOutcomeNode {
                id: "outcome".to_string(),
                status: ng_run_status(run.state.clone()),
                text: run.outcome.clone().unwrap_or_default(),
            },
        });
        if let Some(last) = turns.last() {
            add_edge(
                &mut edges,
                NgEdgeKind::Sequence,
                format!("turn:{}", last.seq),
                "outcome".to_string(),
            );
        }
    }

    NgRunGraph { nodes, edges }
}

#[uniffi::export]
pub fn ng_group_status(turns: Vec<NgTurnNode>) -> NgNodeStatus {
    for s in [
        NgNodeStatus::Failed,
        NgNodeStatus::Running,
        NgNodeStatus::Waiting,
        NgNodeStatus::Pending,
        NgNodeStatus::Cancelled,
    ] {
        if turns.iter().any(|t| t.status == s) {
            return s;
        }
    }
    NgNodeStatus::Done
}

#[uniffi::export]
pub fn ng_layout_run_graph(
    graph: NgRunGraph,
    expanded: Vec<String>,
    keep: Vec<String>,
    threshold: i64,
) -> NgRunGraphLayout {
    let expanded_set: HashSet<&str> = expanded.iter().map(String::as_str).collect();
    let keep_set: HashSet<&str> = keep.iter().map(String::as_str).collect();

    let mut by_id: HashMap<&str, &NgRunGraphNode> = HashMap::new();
    for n in &graph.nodes {
        by_id.insert(n.id(), n);
    }

    let mut out: HashMap<&str, Vec<&str>> = HashMap::new();
    for e in &graph.edges {
        out.entry(e.from.as_str()).or_default().push(e.to.as_str());
    }

    fn count_runs<'a>(
        ids: &[&'a str],
        by_id: &HashMap<&'a str, &'a NgRunGraphNode>,
        out: &HashMap<&'a str, Vec<&'a str>>,
    ) -> i64 {
        ids.iter().fold(0i64, |sum, &kid| {
            let sub_kids: Vec<&str> = out
                .get(kid)
                .map(|v| {
                    v.iter()
                        .copied()
                        .filter(|id| {
                            matches!(by_id.get(id), Some(NgRunGraphNode::SubagentRun { .. }))
                        })
                        .collect()
                })
                .unwrap_or_default();
            sum + 1 + count_runs(&sub_kids, by_id, out)
        })
    }

    fn walk_subagent<'a>(
        run_node_id: &'a str,
        depth: i64,
        by_id: &HashMap<&'a str, &'a NgRunGraphNode>,
        out: &HashMap<&'a str, Vec<&'a str>>,
        expanded: &HashSet<&str>,
        items: &mut Vec<NgBranchItem>,
    ) {
        let Some(&node) = by_id.get(run_node_id) else {
            return;
        };
        items.push(NgBranchItem::Node {
            node: node.clone(),
            depth,
        });
        let kids: Vec<&str> = out
            .get(run_node_id)
            .map(|v| {
                v.iter()
                    .copied()
                    .filter(|id| matches!(by_id.get(id), Some(NgRunGraphNode::SubagentRun { .. })))
                    .collect()
            })
            .unwrap_or_default();
        if kids.is_empty() {
            return;
        }
        if depth >= 1 && !expanded.contains(run_node_id) {
            items.push(NgBranchItem::More {
                id: format!("more:{run_node_id}"),
                parent: run_node_id.to_string(),
                count: count_runs(&kids, by_id, out),
                depth: depth + 1,
            });
            return;
        }
        for kid in kids {
            walk_subagent(kid, depth + 1, by_id, out, expanded, items);
        }
    }

    let branch_of = |turn_id: &str| -> Vec<NgBranchItem> {
        let mut items = Vec::new();
        let targets = out.get(turn_id).map(Vec::as_slice).unwrap_or(&[]);
        for &k in targets {
            if matches!(by_id.get(k), Some(NgRunGraphNode::SubagentRun { .. })) {
                walk_subagent(k, 1, &by_id, &out, &expanded_set, &mut items);
            }
        }
        for &k in targets {
            if let Some(&n) = by_id.get(k)
                && matches!(n, NgRunGraphNode::SubagentJob { .. })
            {
                items.push(NgBranchItem::Node {
                    node: n.clone(),
                    depth: 1,
                });
            }
        }
        for &k in targets {
            if let Some(&n) = by_id.get(k)
                && matches!(n, NgRunGraphNode::Error { .. })
            {
                items.push(NgBranchItem::Node {
                    node: n.clone(),
                    depth: 1,
                });
            }
        }
        items
    };

    let mut turns: Vec<NgTurnNode> = graph
        .nodes
        .iter()
        .filter_map(|n| match n {
            NgRunGraphNode::Turn { node } => Some(node.clone()),
            _ => None,
        })
        .collect();
    turns.sort_by_key(|t| t.turn);

    let mut gate_after: HashMap<i64, NgRunGraphNode> = HashMap::new();
    for n in &graph.nodes {
        if let NgRunGraphNode::Gate { node } = n {
            gate_after.insert(node.after_turn, n.clone());
        }
    }

    let grouping = (turns.len() as i64) > threshold;
    let mut columns: Vec<NgColumn> = Vec::new();
    let mut pending_quiet: Vec<NgTurnNode> = Vec::new();

    let flush = |pending: &mut Vec<NgTurnNode>, columns: &mut Vec<NgColumn>| {
        let Some(first) = pending.first() else {
            return;
        };
        let g_id = format!("group:{}", first.turn);
        if pending.len() >= NG_RUN_MIN_GROUP && !expanded_set.contains(g_id.as_str()) {
            let status = ng_group_status(pending.clone());
            columns.push(NgColumn {
                main: NgMainItem::Group {
                    group: NgGroupItem {
                        id: g_id,
                        turns: std::mem::take(pending),
                        status,
                    },
                },
                branch: Vec::new(),
            });
        } else {
            for t in pending.drain(..) {
                columns.push(NgColumn {
                    main: NgMainItem::Node {
                        node: NgRunGraphNode::Turn { node: t },
                    },
                    branch: Vec::new(),
                });
            }
        }
    };

    for (i, t) in turns.iter().enumerate() {
        let branch = branch_of(&t.id);
        let quiet = grouping
            && i + 1 < turns.len()
            && branch.is_empty()
            && !t.status.is_active()
            && !keep_set.contains(t.id.as_str());
        if quiet {
            pending_quiet.push(t.clone());
        } else {
            flush(&mut pending_quiet, &mut columns);
            columns.push(NgColumn {
                main: NgMainItem::Node {
                    node: NgRunGraphNode::Turn { node: t.clone() },
                },
                branch,
            });
        }
        if let Some(gate) = gate_after.get(&t.turn) {
            flush(&mut pending_quiet, &mut columns);
            columns.push(NgColumn {
                main: NgMainItem::Node { node: gate.clone() },
                branch: Vec::new(),
            });
        }
    }
    flush(&mut pending_quiet, &mut columns);

    if let Some(outcome) = graph
        .nodes
        .iter()
        .find(|n| matches!(n, NgRunGraphNode::Outcome { .. }))
    {
        columns.push(NgColumn {
            main: NgMainItem::Node {
                node: outcome.clone(),
            },
            branch: Vec::new(),
        });
    }

    let placed: HashSet<String> = columns
        .iter()
        .flat_map(|c| {
            std::iter::once(c.main.id().to_string())
                .chain(c.branch.iter().map(|b| b.id().to_string()))
        })
        .collect();

    let mut stray: Vec<NgRunGraphNode> = graph
        .nodes
        .iter()
        .filter(|n| matches!(n, NgRunGraphNode::Error { .. }) && !placed.contains(n.id()))
        .cloned()
        .collect();

    if !stray.is_empty() {
        if columns.is_empty() {
            let first = stray.remove(0);
            columns.push(NgColumn {
                main: NgMainItem::Node { node: first },
                branch: Vec::new(),
            });
        }
        for s in stray {
            columns[0]
                .branch
                .push(NgBranchItem::Node { node: s, depth: 1 });
        }
    }

    NgRunGraphLayout {
        columns,
        turn_count: turns.len() as i64,
    }
}

#[uniffi::export]
pub fn ng_run_graph_node_labels(node: NgRunGraphNode) -> NgItemLabels {
    match node {
        NgRunGraphNode::Turn { node: n } => {
            let timing = if n.status == NgNodeStatus::Running {
                "live".to_string()
            } else if n.duration_ms.is_some() {
                format_duration(&n.started_at, n.ended_at.as_deref())
            } else {
                n.status.label().to_string()
            };
            NgItemLabels {
                title: format!("Turn {}", n.turn),
                subtitle: format!("{} · {}", n.trigger, timing),
                status: n.status,
            }
        }
        NgRunGraphNode::SubagentRun { node: n } => NgItemLabels {
            title: format!("↳ {}", n.agent),
            subtitle: format!("{} · ${:.2}", n.status.label(), n.cost_usd),
            status: n.status,
        },
        NgRunGraphNode::SubagentJob { node: n } => {
            let name = if n.role.is_empty() {
                &n.agent_type
            } else {
                &n.role
            };
            let timing = if n.status == NgNodeStatus::Running {
                "live".to_string()
            } else if n.duration_ms.is_some() {
                let start = n.started_at.as_deref().unwrap_or(&n.created_at);
                format_duration(start, n.completed_at.as_deref())
            } else {
                n.status.label().to_string()
            };
            let tier_part = if n.tier.is_empty() {
                &n.agent_type
            } else {
                &n.tier
            };
            let flag_suffix = if n.flags.is_empty() {
                String::new()
            } else {
                let joined: Vec<&str> = n.flags.iter().map(|f| f.label()).collect();
                format!(" · {}", joined.join(" "))
            };
            NgItemLabels {
                title: format!("↳ {name}"),
                subtitle: format!("{tier_part} · {timing}{flag_suffix}"),
                status: n.status,
            }
        }
        NgRunGraphNode::Gate { node: n } => {
            let suffix = if n.state == NgGateState::Pending {
                "?"
            } else {
                " ✓"
            };
            NgItemLabels {
                title: format!("{}{suffix}", n.gate.label()),
                subtitle: if n.state == NgGateState::Pending {
                    "waiting on you".to_string()
                } else {
                    "resolved".to_string()
                },
                status: if n.state == NgGateState::Pending {
                    NgNodeStatus::Waiting
                } else {
                    NgNodeStatus::Pending
                },
            }
        }
        NgRunGraphNode::Error { node: n } => NgItemLabels {
            title: "Error".to_string(),
            subtitle: n.message,
            status: NgNodeStatus::Failed,
        },
        NgRunGraphNode::Outcome { node: n } => NgItemLabels {
            title: "Outcome".to_string(),
            subtitle: n.status.label().to_string(),
            status: n.status,
        },
    }
}

#[uniffi::export]
pub fn ng_run_graph_main_labels(item: NgMainItem) -> NgItemLabels {
    match item {
        NgMainItem::Group { group: g } => {
            let first = g.turns.first().map(|t| t.turn).unwrap_or(0);
            let last = g.turns.last().map(|t| t.turn).unwrap_or(first);
            NgItemLabels {
                title: format!("Turns {first}–{last}"),
                subtitle: format!("{} {} · expand", g.turns.len(), g.status.label()),
                status: g.status,
            }
        }
        NgMainItem::Node { node } => ng_run_graph_node_labels(node),
    }
}

#[uniffi::export]
pub fn ng_run_graph_branch_labels(item: NgBranchItem) -> NgItemLabels {
    match item {
        NgBranchItem::More { count, .. } => NgItemLabels {
            title: format!("+{count} nested run{}", if count == 1 { "" } else { "s" }),
            subtitle: "expand".to_string(),
            status: NgNodeStatus::Pending,
        },
        NgBranchItem::Node { node, .. } => ng_run_graph_node_labels(node),
    }
}

#[uniffi::export(default(selected_id = None))]
pub fn ng_run_graph_build_document(
    layout: NgRunGraphLayout,
    selected_id: Option<String>,
) -> NgDocument {
    let mut nodes: Vec<NgNode> = Vec::new();
    let mut edges: Vec<NgEdge> = Vec::new();

    let col_x = |col: usize| 16.0 + (col as f64) * NG_RUN_COLUMN_STEP;
    let branch_x = |col: usize, depth: i64| {
        col_x(col) + 16.0 + ((depth - 1).max(0) as f64) * NG_RUN_BRANCH_INDENT
    };
    let row_y = |row: usize| NG_RUN_BRANCH_Y + (row as f64) * NG_RUN_ROW_STEP;

    for (col_idx, col) in layout.columns.iter().enumerate() {
        let lbl = ng_run_graph_main_labels(col.main.clone());
        let (shape, is_dashed) = match &col.main {
            NgMainItem::Group { .. } => (NgShape::Card, true),
            NgMainItem::Node {
                node: NgRunGraphNode::Gate { .. },
            } => (NgShape::Diamond, false),
            NgMainItem::Node {
                node: NgRunGraphNode::Outcome { .. },
            } => (NgShape::Pill, false),
            _ => (NgShape::Card, lbl.status == NgNodeStatus::Cancelled),
        };
        let x = col_x(col_idx);
        nodes.push(NgNode {
            id: col.main.id().to_string(),
            eyebrow: None,
            title: lbl.title,
            subtitle: lbl.subtitle,
            frame: NgRect::new(x, NG_RUN_MAIN_Y, NG_RUN_NODE_WIDTH, NG_RUN_NODE_HEIGHT),
            shape,
            tone: lbl.status.tone(),
            is_live: lbl.status == NgNodeStatus::Running,
            is_dashed,
            diff: None,
            has_input_port: col_idx > 0,
            has_output_port: col_idx + 1 < layout.columns.len(),
            deletable: false,
        });

        if col_idx > 0 {
            let prev = layout.columns[col_idx - 1].main.id().to_string();
            let p0 = NgPoint::new(
                col_x(col_idx - 1) + NG_RUN_NODE_WIDTH,
                NG_RUN_MAIN_Y + NG_RUN_NODE_HEIGHT * 0.5,
            );
            let p1 = NgPoint::new(x, NG_RUN_MAIN_Y + NG_RUN_NODE_HEIGHT * 0.5);
            let to = col.main.id().to_string();
            edges.push(NgEdge {
                id: format!("seq:{prev}->{to}"),
                from: prev,
                to,
                label: None,
                tone: NgTone::Neutral,
                is_dashed: false,
                points: vec![p0, p1],
            });
        }

        for (row_idx, b) in col.branch.iter().enumerate() {
            let b_lbl = ng_run_graph_branch_labels(b.clone());
            let bx = branch_x(col_idx, b.depth());
            let by = row_y(row_idx);
            let is_more = matches!(b, NgBranchItem::More { .. });
            let is_err = matches!(
                b,
                NgBranchItem::Node {
                    node: NgRunGraphNode::Error { .. },
                    ..
                }
            );
            let h = if is_more {
                NG_RUN_MORE_HEIGHT
            } else {
                NG_RUN_NODE_HEIGHT
            };
            nodes.push(NgNode {
                id: b.id().to_string(),
                eyebrow: None,
                title: b_lbl.title,
                subtitle: b_lbl.subtitle,
                frame: NgRect::new(bx, by, NG_RUN_NODE_WIDTH, h),
                shape: NgShape::Card,
                tone: b_lbl.status.tone(),
                is_live: b_lbl.status == NgNodeStatus::Running,
                is_dashed: is_more || b_lbl.status == NgNodeStatus::Cancelled,
                diff: None,
                has_input_port: true,
                has_output_port: false,
                deletable: false,
            });
            let stem_x = x + 10.0;
            let mid_y = by + h * 0.5;
            let from = col.main.id().to_string();
            let to = b.id().to_string();
            edges.push(NgEdge {
                id: format!("br:{from}->{to}"),
                from,
                to,
                label: None,
                tone: if is_err {
                    NgTone::Blocked
                } else {
                    NgTone::Neutral
                },
                is_dashed: !is_err,
                points: vec![
                    NgPoint::new(stem_x, NG_RUN_MAIN_Y + NG_RUN_NODE_HEIGHT),
                    NgPoint::new(stem_x, mid_y),
                    NgPoint::new(bx, mid_y),
                ],
            });
        }
    }

    NgDocument {
        nodes,
        edges,
        selected_node_id: selected_id,
        selected_edge_id: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouping_and_nested_runs() {
        let mut nodes: Vec<NgRunGraphNode> = (1..=20)
            .map(|i| NgRunGraphNode::Turn {
                node: NgTurnNode {
                    id: format!("turn:{i}"),
                    turn: i,
                    trigger: if i == 1 { "start" } else { "resume" }.into(),
                    status: if i == 20 {
                        NgNodeStatus::Running
                    } else {
                        NgNodeStatus::Done
                    },
                    started_at: String::new(),
                    ended_at: None,
                    duration_ms: None,
                    cost_usd: None,
                },
            })
            .collect();
        let mut edges: Vec<NgRunGraphEdge> = (1..20)
            .map(|i| NgRunGraphEdge {
                id: format!("seq:{i}"),
                kind: NgEdgeKind::Sequence,
                from: format!("turn:{i}"),
                to: format!("turn:{}", i + 1),
            })
            .collect();
        nodes.push(NgRunGraphNode::SubagentRun {
            node: NgSubagentNode {
                id: "run:a".into(),
                run_id: "a".into(),
                agent: "coder".into(),
                status: NgNodeStatus::Done,
                cost_usd: 0.12,
                depth: 1,
                child_count: 1,
                expanded: true,
            },
        });
        nodes.push(NgRunGraphNode::SubagentRun {
            node: NgSubagentNode {
                id: "run:b".into(),
                run_id: "b".into(),
                agent: "reviewer".into(),
                status: NgNodeStatus::Done,
                cost_usd: 0.05,
                depth: 2,
                child_count: 0,
                expanded: false,
            },
        });
        edges.push(NgRunGraphEdge {
            id: "del:1".into(),
            kind: NgEdgeKind::Delegation,
            from: "turn:10".into(),
            to: "run:a".into(),
        });
        edges.push(NgRunGraphEdge {
            id: "del:2".into(),
            kind: NgEdgeKind::Delegation,
            from: "run:a".into(),
            to: "run:b".into(),
        });

        let graph = NgRunGraph { nodes, edges };
        let layout = ng_layout_run_graph(
            graph.clone(),
            vec![],
            vec!["turn:15".into()],
            NG_RUN_GROUP_THRESHOLD,
        );
        let main_ids: Vec<&str> = layout.columns.iter().map(|c| c.main.id()).collect();
        assert_eq!(main_ids.first().copied(), Some("group:1"));
        assert!(main_ids.contains(&"turn:10"));
        assert!(main_ids.contains(&"turn:15"));
        assert_eq!(main_ids.last().copied(), Some("turn:20"));

        let col10 = layout
            .columns
            .iter()
            .find(|c| c.main.id() == "turn:10")
            .unwrap();
        let branch_ids: Vec<&str> = col10.branch.iter().map(NgBranchItem::id).collect();
        assert_eq!(branch_ids, vec!["run:a", "more:run:a"]);

        let expanded =
            ng_layout_run_graph(graph, vec!["run:a".into()], vec![], NG_RUN_GROUP_THRESHOLD);
        let exp_col10 = expanded
            .columns
            .iter()
            .find(|c| c.main.id() == "turn:10")
            .unwrap();
        let exp_ids: Vec<&str> = exp_col10.branch.iter().map(NgBranchItem::id).collect();
        assert_eq!(exp_ids, vec!["run:a", "run:b"]);
    }

    #[test]
    fn builds_subagent_jobs_and_document() {
        let detail = NgRunDetailInput {
            run: NgRunInput {
                state: "running".into(),
                wait_reason: None,
                started_at: "2026-11-24T20:00:00Z".into(),
                ended_at: None,
                outcome: None,
            },
            turns: vec![NgRunTurnInput {
                seq: 1,
                trigger: "start".into(),
                status: "running".into(),
                exit_code: None,
                started_at: "2026-11-24T20:00:00Z".into(),
                ended_at: None,
                cost_usd: None,
            }],
            events: vec![
                NgRunEventInput {
                    seq: 1,
                    event_type: "lifecycle".into(),
                    at: "2026-11-24T20:00:00Z".into(),
                    state: Some("turn_started".into()),
                    turn: Some(1),
                    reason: None,
                    scope: None,
                    artifact_id: None,
                    message: None,
                    error: None,
                    subagent_id: None,
                    has_kind: false,
                    text: None,
                },
                NgRunEventInput {
                    seq: 2,
                    event_type: "lifecycle".into(),
                    at: "2026-11-24T20:00:02Z".into(),
                    state: Some("subagent_started".into()),
                    turn: None,
                    reason: None,
                    scope: None,
                    artifact_id: None,
                    message: None,
                    error: None,
                    subagent_id: Some("job-1".into()),
                    has_kind: false,
                    text: None,
                },
            ],
            subagent_jobs: vec![NgSubagentJobInput {
                id: "job-1".into(),
                batch_id: Some("batch-1".into()),
                agent_type: "explorer".into(),
                role: "Codebase Researcher".into(),
                reason: "Fast search".into(),
                requested_tier: "deep".into(),
                tier: "fast".into(),
                model: "haiku".into(),
                effort: "low".into(),
                status: "completed".into(),
                tool_calls: 4,
                input_tokens: 500,
                output_tokens: 120,
                cached_tokens: 100,
                cost_usd: Some(0.015),
                created_at: "2026-11-24T20:00:02Z".into(),
                started_at: Some("2026-11-24T20:00:03Z".into()),
                completed_at: Some("2026-11-24T20:00:12Z".into()),
                prompt: "Find files".into(),
                result_text: "Found it".into(),
                error: String::new(),
            }],
        };

        let graph = ng_build_run_graph(detail);
        let layout = ng_layout_run_graph(graph, vec![], vec![], NG_RUN_GROUP_THRESHOLD);
        let doc = ng_run_graph_build_document(layout, None);
        let job_node = doc.nodes.iter().find(|n| n.id == "job:job-1").unwrap();
        assert_eq!(job_node.title, "↳ Codebase Researcher");
        assert!(job_node.subtitle.contains("capped ↓"));
        assert!(
            doc.edges
                .iter()
                .any(|e| e.from == "turn:1" && e.to == "job:job-1")
        );
    }
}
