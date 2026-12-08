//! Port of `server/internal/runs/workflow_graph.go`: the workflow graph (plain
//! data that the editor, a persona's proposed edits and the engine all
//! validate the same way), its validation, edit ops, layout, scheduling and
//! template rendering.
//!
//! Go's `ValidImageEngine` (`image_engine.go`, not ported yet) is mirrored by
//! the private [`valid_image_engine`] until that file lands.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use vesper_core::error::AppError;
use vesper_harness::gocompat::{go_quote, is_false, is_zero_f64, null_default};

use super::workflow_actions::{is_dangerous_action_kind, validate_action_webhook_url};

pub const NODE_TRIGGER: &str = "trigger";
pub const NODE_ENRICH: &str = "enrich";
pub const NODE_AGENT: &str = "agent";
pub const NODE_GATE: &str = "gate";
pub const NODE_BRANCH: &str = "branch";
pub const NODE_ACTION: &str = "action";
pub const NODE_WIKI: &str = "wiki";
pub const NODE_LIBRARY: &str = "library";
pub const NODE_TICKET: &str = "ticket";
pub const NODE_CHAT: &str = "chat";

const WORKFLOW_MAX_NODES: usize = 50;
const WORKFLOW_MAX_EDGES: usize = 200;
const WORKFLOW_MAX_CONFIG: usize = 20000;
pub(super) const WORKFLOW_MAX_ATTEMPTS: i64 = 5;

pub(super) const WORKFLOW_CHECK_PASSED: &str = "passed";
pub(super) const WORKFLOW_CHECK_FAILED: &str = "failed";

/// Go's `TriggerMailMatched` and `TriggerWebhook` (`automations.go`, not
/// ported yet): the triggers whose input is untrusted.
const TRIGGER_MAIL_MATCHED: &str = "mail_matched";
const TRIGGER_WEBHOOK: &str = "webhook";

const WORKFLOW_OUTPUT_TYPES: [&str; 4] = [NODE_WIKI, NODE_LIBRARY, NODE_TICKET, NODE_CHAT];
const WORKFLOW_NODE_TYPES: [&str; 10] = [
    NODE_TRIGGER,
    NODE_ENRICH,
    NODE_AGENT,
    NODE_GATE,
    NODE_BRANCH,
    NODE_ACTION,
    NODE_WIKI,
    NODE_LIBRARY,
    NODE_TICKET,
    NODE_CHAT,
];

/// Every supported `trigger_kind` on a workflow trigger node.
pub const VALID_TRIGGER_KINDS: [&str; 9] = [
    "chat",
    "schedule",
    "recording_finished",
    "calendar_upcoming",
    "calendar_ended",
    "mail_matched",
    "pr_event",
    "knowledge_updated",
    "webhook",
];

/// Every supported `condition_op` on a branch node.
pub const VALID_CONDITION_OPS: [&str; 6] = [
    "contains",
    "not_contains",
    "equals",
    "matches",
    "json_field",
    "check_passed",
];

/// Every supported deterministic `action_kind` on an action node.
pub const VALID_ACTION_KINDS: [&str; 7] = [
    "create_reminder",
    "append_sheet_row",
    "propose_mail_draft",
    "propose_calendar_event",
    "export_knowledge",
    "custom_app_sql",
    "http_webhook",
];

/// Opt-in cross-app tool scopes available to workflow agent steps.
pub const VALID_WORKFLOW_TOOL_SCOPES: [&str; 9] = [
    "knowledge",
    "workspace_search",
    "calendar",
    "reminders",
    "mail_read",
    "recordings",
    "sheets",
    "custom_apps",
    "connectors",
];

/// Go's `ValidImageEngine` (`image_engine.go`): an engine or `auto`.
fn valid_image_engine(s: &str) -> bool {
    matches!(s, "auto" | "codex" | "antigravity" | "gemini")
}

/// Go's `strings.EqualFold`, up to simple case folding.
pub(super) fn equal_fold(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

/// Every node type's settings; each type reads only its own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkflowConfig {
    /// An enrich or agent step's instructions, a gate's message, or an
    /// output's body. An empty output body uses what the node's parents
    /// produced.
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub prompt: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub persona_id: String,
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub web: bool,
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub images: bool,
    /// Picks the engine an images step runs on.
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub image_engine: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub show: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub check: bool,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub retry_from: String,
    #[serde(
        default,
        skip_serializing_if = "is_zero_int",
        deserialize_with = "null_default"
    )]
    pub max_attempts: i64,
    /// Leaves the gate open to Request changes and Reject while the check has
    /// failed.
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub requires_check: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub path: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub mode: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub title: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub trigger_kind: String,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "null_default"
    )]
    pub trigger_filter: BTreeMap<String, String>,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub condition_op: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub condition_field: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub condition_value: String,
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub case_sensitive: bool,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub action_kind: String,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "null_default"
    )]
    pub action_params: BTreeMap<String, String>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub tool_scopes: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub harness_override: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub model_override: String,
}

fn is_zero_int(v: &i64) -> bool {
    *v == 0
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkflowNode {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    /// trigger, enrich, agent, gate, branch, action, wiki, library, ticket or chat.
    #[serde(rename = "type", default, deserialize_with = "null_default")]
    pub typ: String,
    #[serde(default, deserialize_with = "null_default")]
    pub title: String,
    #[serde(
        default,
        skip_serializing_if = "is_zero_f64",
        deserialize_with = "null_default"
    )]
    pub x: f64,
    #[serde(
        default,
        skip_serializing_if = "is_zero_f64",
        deserialize_with = "null_default"
    )]
    pub y: f64,
    #[serde(default, deserialize_with = "null_default")]
    pub config: WorkflowConfig,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkflowEdge {
    #[serde(default, deserialize_with = "null_default")]
    pub from: String,
    #[serde(default, deserialize_with = "null_default")]
    pub to: String,
    /// Optional branch condition: true, false, default, or `match:<value>`.
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub condition: String,
    /// Optional label drawn on the connection.
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkflowGraph {
    #[serde(default, deserialize_with = "null_default")]
    pub nodes: Vec<WorkflowNode>,
    #[serde(default, deserialize_with = "null_default")]
    pub edges: Vec<WorkflowEdge>,
}

/// One reason a graph can't be published. `node` is empty for the graph as a
/// whole.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowIssue {
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub node: String,
    #[serde(default, deserialize_with = "null_default")]
    pub message: String,
}

/// One edit in a persona's proposal.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkflowOp {
    /// add_node, update_node, remove_node, add_edge or remove_edge.
    #[serde(default, deserialize_with = "null_default")]
    pub op: String,
    /// The whole node, for add_node and update_node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<WorkflowNode>,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub node_id: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub from: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub to: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub condition: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub label: String,
}

// The patterns are literals that compile.
#[allow(clippy::expect_used)]
static WORKFLOW_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9_]{0,39}$").expect("workflow id pattern"));
#[allow(clippy::expect_used)]
static WORKFLOW_VAR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{\{\s*([a-z][a-z0-9_]*)(?:\.output)?\s*\}\}").expect("workflow var pattern")
});

/// Where every new workflow starts.
pub fn new_workflow_graph() -> WorkflowGraph {
    WorkflowGraph {
        nodes: vec![WorkflowNode {
            id: "trigger".to_owned(),
            typ: NODE_TRIGGER.to_owned(),
            title: "Chat message".to_owned(),
            x: 40.0,
            y: 200.0,
            config: WorkflowConfig::default(),
        }],
        edges: Vec::new(),
    }
}

/// Reads a stored or submitted graph. Go's `json.Unmarshal` leaves the zero
/// graph for a JSON `null`.
pub fn parse_workflow_graph(raw: &Value) -> Result<WorkflowGraph, AppError> {
    if raw.is_null() {
        return Ok(WorkflowGraph::default());
    }
    serde_json::from_value(raw.clone())
        .map_err(|_| AppError::invalid("graph", "isn't a valid workflow graph"))
}

/// Keeps even a draft a sane size; [`validate_workflow`] is the full check.
pub(super) fn check_workflow_bounds(g: &WorkflowGraph) -> Result<(), AppError> {
    if g.nodes.len() > WORKFLOW_MAX_NODES {
        return Err(AppError::invalid(
            "graph",
            format!("a workflow can have at most {WORKFLOW_MAX_NODES} nodes"),
        ));
    }
    if g.edges.len() > WORKFLOW_MAX_EDGES {
        return Err(AppError::invalid(
            "graph",
            format!("a workflow can have at most {WORKFLOW_MAX_EDGES} connections"),
        ));
    }
    for n in &g.nodes {
        let c = &n.config;
        if n.title.chars().count() > 80
            || c.prompt.chars().count() > WORKFLOW_MAX_CONFIG
            || c.path.len() > 500
            || c.title.len() > 300
            || n.id.len() > 40
            || c.show.len() > WORKFLOW_MAX_NODES
        {
            return Err(AppError::invalid(
                "graph",
                format!("node {} has a field that is too long", go_quote(&n.id)),
            ));
        }
    }
    Ok(())
}

pub(super) type Adjacency = HashMap<String, Vec<String>>;

pub(super) fn workflow_parents(g: &WorkflowGraph) -> Adjacency {
    let mut p: Adjacency = HashMap::new();
    for e in &g.edges {
        p.entry(e.to.clone()).or_default().push(e.from.clone());
    }
    p
}

pub(super) fn workflow_children(g: &WorkflowGraph) -> Adjacency {
    let mut c: Adjacency = HashMap::new();
    for e in &g.edges {
        c.entry(e.from.clone()).or_default().push(e.to.clone());
    }
    c
}

/// Every node reachable from `start` through `next`, excluding `start`
/// (unless a cycle leads back to it).
pub(super) fn walk_workflow(next: &Adjacency, start: &str) -> HashSet<String> {
    let mut seen = HashSet::new();
    let mut stack: Vec<String> = next.get(start).cloned().unwrap_or_default();
    while let Some(id) = stack.pop() {
        if seen.insert(id.clone())
            && let Some(more) = next.get(&id)
        {
            stack.extend(more.iter().cloned());
        }
    }
    seen
}

/// A stable topological order (declared order breaks ties). The flag is false
/// when the edges among known nodes contain a cycle.
pub(super) fn workflow_order(g: &WorkflowGraph) -> (Vec<WorkflowNode>, bool) {
    let known: HashSet<&str> = g.nodes.iter().map(|n| n.id.as_str()).collect();
    let mut degree: HashMap<&str, i64> = HashMap::new();
    let mut seen: HashSet<(&str, &str)> = HashSet::new();
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for e in &g.edges {
        let ek = (e.from.as_str(), e.to.as_str());
        if known.contains(ek.0) && known.contains(ek.1) && seen.insert(ek) {
            *degree.entry(ek.1).or_default() += 1;
            children.entry(ek.0).or_default().push(ek.1);
        }
    }
    let mut placed: HashSet<&str> = HashSet::new();
    let mut order: Vec<WorkflowNode> = Vec::new();
    while order.len() < g.nodes.len() {
        let mut progress = false;
        for n in &g.nodes {
            if !placed.contains(n.id.as_str())
                && degree.get(n.id.as_str()).copied().unwrap_or(0) == 0
            {
                placed.insert(n.id.as_str());
                order.push(n.clone());
                if let Some(cs) = children.get(n.id.as_str()) {
                    for c in cs {
                        *degree.entry(c).or_default() -= 1;
                    }
                }
                progress = true;
            }
        }
        if !progress {
            return (order, false);
        }
    }
    (order, true)
}

fn issue(issues: &mut Vec<WorkflowIssue>, node: &str, message: String) {
    issues.push(WorkflowIssue {
        node: node.to_owned(),
        message,
    });
}

fn has_gate_ancestor(g: &WorkflowGraph, ancestors: &HashSet<String>) -> bool {
    g.nodes
        .iter()
        .any(|o| o.typ == NODE_GATE && ancestors.contains(&o.id))
}

/// Lists everything that stops a graph being published.
pub fn validate_workflow(g: &WorkflowGraph) -> Vec<WorkflowIssue> {
    let mut issues: Vec<WorkflowIssue> = Vec::new();
    if let Err(e) = check_workflow_bounds(g) {
        issue(&mut issues, "", e.to_string());
        return issues;
    }
    let mut by_id: HashMap<&str, &WorkflowNode> = HashMap::new();
    let mut triggers = 0;
    for n in &g.nodes {
        if !WORKFLOW_ID_RE.is_match(&n.id) {
            issue(
                &mut issues,
                &n.id,
                format!(
                    "Node id {} must be lowercase letters, digits or underscores",
                    go_quote(&n.id)
                ),
            );
        }
        if by_id.contains_key(n.id.as_str()) {
            issue(
                &mut issues,
                &n.id,
                format!("Node id {} is used twice", go_quote(&n.id)),
            );
        }
        by_id.insert(&n.id, n);
        if !WORKFLOW_NODE_TYPES.contains(&n.typ.as_str()) {
            issue(
                &mut issues,
                &n.id,
                format!("Unknown node type {}", go_quote(&n.typ)),
            );
        }
        if n.title.trim().is_empty() {
            issue(&mut issues, &n.id, "Give this node a title".to_owned());
        }
        if n.typ == NODE_TRIGGER {
            triggers += 1;
        }
    }
    if triggers != 1 {
        issue(
            &mut issues,
            "",
            "A workflow needs exactly one trigger".to_owned(),
        );
    }
    if g.nodes.len() < 2 {
        issue(
            &mut issues,
            "",
            "Add at least one step after the trigger".to_owned(),
        );
    }
    let mut seen: HashSet<(&str, &str)> = HashSet::new();
    for e in &g.edges {
        let from = by_id.get(e.from.as_str()).copied();
        let to = by_id.get(e.to.as_str()).copied();
        let ep = (e.from.as_str(), e.to.as_str());
        match (from, to) {
            (None, _) | (_, None) => issue(
                &mut issues,
                "",
                format!(
                    "A connection points at a node that doesn't exist ({} → {})",
                    e.from, e.to
                ),
            ),
            (Some(from), Some(to)) => {
                if e.from == e.to {
                    issue(
                        &mut issues,
                        &e.from,
                        "A node can't connect to itself".to_owned(),
                    );
                } else if seen.contains(&ep) {
                    issue(
                        &mut issues,
                        &e.from,
                        format!("Duplicate connection to {}", to.title),
                    );
                } else if to.typ == NODE_TRIGGER {
                    issue(
                        &mut issues,
                        &e.to,
                        "Nothing can run before the trigger".to_owned(),
                    );
                } else if WORKFLOW_OUTPUT_TYPES.contains(&from.typ.as_str()) {
                    issue(
                        &mut issues,
                        &e.from,
                        "Outputs end a branch: nothing can follow them".to_owned(),
                    );
                }
            }
        }
        let cond = e.condition.trim();
        if !cond.is_empty() {
            if let Some(from) = from
                && from.typ != NODE_BRANCH
            {
                issue(
                    &mut issues,
                    &e.from,
                    "Only branch nodes can have conditional outgoing edges".to_owned(),
                );
            } else if cond != "true"
                && cond != "false"
                && cond != "default"
                && !cond.starts_with("match:")
            {
                issue(
                    &mut issues,
                    &e.from,
                    format!(
                        "Branch edge condition {} must be true, false, default, or match:<value>",
                        go_quote(cond)
                    ),
                );
            }
        }
        seen.insert(ep);
    }
    if !workflow_order(g).1 {
        issue(
            &mut issues,
            "",
            "The connections form a cycle. Use a gate's Request changes to loop back".to_owned(),
        );
        return issues;
    }
    let parents = workflow_parents(g);
    let children = workflow_children(g);
    let no_nodes: Vec<String> = Vec::new();
    let untrusted_trigger = g.nodes.iter().any(|n| {
        n.typ == NODE_TRIGGER
            && (n.config.trigger_kind == TRIGGER_MAIL_MATCHED
                || n.config.trigger_kind == TRIGGER_WEBHOOK)
    });
    for n in &g.nodes {
        let ancestors = walk_workflow(&parents, &n.id);
        let my_parents = parents.get(&n.id).unwrap_or(&no_nodes);
        if n.typ != NODE_TRIGGER && my_parents.is_empty() {
            issue(
                &mut issues,
                &n.id,
                "Connect something into this node".to_owned(),
            );
        }
        if n.typ != NODE_TRIGGER
            && n.typ != NODE_ACTION
            && !WORKFLOW_OUTPUT_TYPES.contains(&n.typ.as_str())
            && children.get(&n.id).is_none_or(Vec::is_empty)
        {
            issue(
                &mut issues,
                &n.id,
                "Connect this node to a next step or an output".to_owned(),
            );
        }
        let c = &n.config;
        if c.check && n.typ != NODE_AGENT {
            issue(
                &mut issues,
                &n.id,
                "Only agent steps can be checks".to_owned(),
            );
        }
        if !c.requires_check.is_empty() && n.typ != NODE_GATE {
            issue(
                &mut issues,
                &n.id,
                "Only gates can be tied to a check".to_owned(),
            );
        }
        let retryable = |id: &str| {
            by_id.get(id).is_some_and(|t| {
                ancestors.contains(id) && (t.typ == NODE_ENRICH || t.typ == NODE_AGENT)
            })
        };
        match n.typ.as_str() {
            NODE_TRIGGER => {
                if !c.trigger_kind.is_empty()
                    && !VALID_TRIGGER_KINDS.contains(&c.trigger_kind.as_str())
                {
                    issue(
                        &mut issues,
                        &n.id,
                        format!("Unknown trigger kind {}", go_quote(&c.trigger_kind)),
                    );
                }
            }
            NODE_AGENT => {
                if c.prompt.trim().is_empty() {
                    issue(
                        &mut issues,
                        &n.id,
                        "Say what this step should do".to_owned(),
                    );
                }
                if !c.image_engine.is_empty() && !valid_image_engine(&c.image_engine) {
                    issue(
                        &mut issues,
                        &n.id,
                        "Image engine must be auto, codex or antigravity".to_owned(),
                    );
                }
                for sc in &c.tool_scopes {
                    if !VALID_WORKFLOW_TOOL_SCOPES.contains(&sc.as_str()) {
                        issue(
                            &mut issues,
                            &n.id,
                            format!("Unknown tool scope {}", go_quote(sc)),
                        );
                    }
                }
                if c.web && !c.tool_scopes.is_empty() {
                    issue(
                        &mut issues,
                        &n.id,
                        "A web step can't also enable workspace tool scopes".to_owned(),
                    );
                }
                if !c.harness_override.is_empty()
                    && !matches!(
                        c.harness_override.as_str(),
                        "local" | "claude" | "codex" | "antigravity"
                    )
                {
                    issue(
                        &mut issues,
                        &n.id,
                        format!("Unknown harness override {}", go_quote(&c.harness_override)),
                    );
                }
                if c.check {
                    if c.images {
                        issue(
                            &mut issues,
                            &n.id,
                            "A check can't also generate images: check them in a step after this one"
                                .to_owned(),
                        );
                    }
                    if !c.retry_from.is_empty() && !retryable(&c.retry_from) {
                        issue(
                            &mut issues,
                            &n.id,
                            "A failed check must re-run an enrich or agent step before it"
                                .to_owned(),
                        );
                    }
                    if c.max_attempts < 0 || c.max_attempts > WORKFLOW_MAX_ATTEMPTS {
                        issue(
                            &mut issues,
                            &n.id,
                            format!("Attempts must be between 1 and {WORKFLOW_MAX_ATTEMPTS}"),
                        );
                    }
                }
            }
            NODE_BRANCH => {
                let mut op = c.condition_op.trim();
                if op.is_empty() {
                    op = "contains";
                }
                if !VALID_CONDITION_OPS.contains(&op) {
                    issue(
                        &mut issues,
                        &n.id,
                        format!("Unknown branch condition operator {}", go_quote(op)),
                    );
                }
                if op == "matches"
                    && !c.condition_value.trim().is_empty()
                    && let Err(rerr) = Regex::new(&c.condition_value)
                {
                    // Go prints RE2's message; the regex crate words it differently.
                    issue(
                        &mut issues,
                        &n.id,
                        format!(
                            "Branch regex {} isn't valid: {}",
                            go_quote(&c.condition_value),
                            rerr
                        ),
                    );
                }
                if op == "json_field" && c.condition_field.trim().is_empty() {
                    issue(
                        &mut issues,
                        &n.id,
                        "Specify the JSON field path to check".to_owned(),
                    );
                }
            }
            NODE_ACTION => validate_action_node(&mut issues, g, n, &ancestors, untrusted_trigger),
            NODE_GATE => {
                if !c.retry_from.is_empty() && !retryable(&c.retry_from) {
                    issue(
                        &mut issues,
                        &n.id,
                        "Request changes must re-run an enrich or agent step before this gate"
                            .to_owned(),
                    );
                }
                if c.max_attempts < 0 || c.max_attempts > WORKFLOW_MAX_ATTEMPTS {
                    issue(
                        &mut issues,
                        &n.id,
                        format!("Reviews must be between 1 and {WORKFLOW_MAX_ATTEMPTS}"),
                    );
                }
                if !c.requires_check.is_empty() {
                    let check = by_id.get(c.requires_check.as_str()).copied();
                    match check {
                        Some(check)
                            if check.typ == NODE_AGENT
                                && check.config.check
                                && my_parents.contains(&c.requires_check) =>
                        {
                            if !c.retry_from.is_empty()
                                && c.retry_from != c.requires_check
                                && !walk_workflow(&children, &c.retry_from)
                                    .contains(&c.requires_check)
                            {
                                issue(
                                    &mut issues,
                                    &n.id,
                                    format!(
                                        "Request changes must re-run {}, or Approve could never unlock",
                                        check.title
                                    ),
                                );
                            }
                        }
                        _ => issue(
                            &mut issues,
                            &n.id,
                            "This gate must be tied to a check connected directly into it"
                                .to_owned(),
                        ),
                    }
                }
                for id in &c.show {
                    if !ancestors.contains(id) {
                        issue(
                            &mut issues,
                            &n.id,
                            format!(
                                "This gate shows {}, which doesn't run before it",
                                go_quote(id)
                            ),
                        );
                    }
                }
            }
            NODE_WIKI => {
                if c.path.trim().is_empty() {
                    issue(&mut issues, &n.id, "Give the wiki page a path".to_owned());
                }
                if !c.mode.is_empty() && c.mode != "replace" && c.mode != "append" {
                    issue(
                        &mut issues,
                        &n.id,
                        "Wiki mode must be replace or append".to_owned(),
                    );
                }
                if !has_gate_ancestor(g, &ancestors) {
                    issue(
                        &mut issues,
                        &n.id,
                        "Wiki writes need a human gate before them".to_owned(),
                    );
                }
            }
            NODE_LIBRARY | NODE_TICKET if c.title.trim().is_empty() => {
                issue(&mut issues, &n.id, "Give the item a title".to_owned());
            }
            _ => {}
        }
        let mut fields: Vec<&str> = vec![&c.prompt, &c.path, &c.title];
        fields.extend(c.action_params.values().map(String::as_str));
        for field in fields {
            for m in WORKFLOW_VAR_RE.captures_iter(field) {
                let name = &m[1];
                if name != "input" && !ancestors.contains(name) {
                    issue(
                        &mut issues,
                        &n.id,
                        format!("{{{{{name}}}}} doesn't run before this node"),
                    );
                }
            }
        }
    }
    issues
}

/// The action-node arm of [`validate_workflow`].
fn validate_action_node(
    issues: &mut Vec<WorkflowIssue>,
    g: &WorkflowGraph,
    n: &WorkflowNode,
    ancestors: &HashSet<String>,
    untrusted_trigger: bool,
) {
    let c = &n.config;
    let ak = c.action_kind.trim();
    let param = |k: &str| c.action_params.get(k).map_or("", |v| v.trim());
    if !VALID_ACTION_KINDS.contains(&ak) {
        issue(
            issues,
            &n.id,
            format!(
                "Choose a valid action kind ({})",
                VALID_ACTION_KINDS.join(", ")
            ),
        );
    }
    match ak {
        "create_reminder" => {
            if param("title").is_empty() && c.title.trim().is_empty() {
                issue(issues, &n.id, "Give the reminder a title".to_owned());
            }
        }
        "append_sheet_row" => {
            if param("workbook_id").is_empty() && param("workbook_title").is_empty() {
                issue(
                    issues,
                    &n.id,
                    "Specify workbook_id or workbook_title for append_sheet_row".to_owned(),
                );
            }
        }
        "propose_mail_draft" => {
            if param("subject").is_empty() && c.title.trim().is_empty() {
                issue(issues, &n.id, "Give the mail draft a subject".to_owned());
            }
        }
        "propose_calendar_event" => {
            if param("title").is_empty() && c.title.trim().is_empty() {
                issue(
                    issues,
                    &n.id,
                    "Give the proposed calendar event a title".to_owned(),
                );
            }
        }
        "export_knowledge" => {
            if param("path").is_empty() && c.path.trim().is_empty() {
                issue(issues, &n.id, "Give the Knowledge page a path".to_owned());
            }
        }
        "custom_app_sql" => {
            if param("slug").is_empty() || param("sql").is_empty() {
                issue(
                    issues,
                    &n.id,
                    "Give custom_app_sql both a custom app slug and SQL statement".to_owned(),
                );
            }
        }
        "http_webhook" => {
            let raw_url = param("url");
            if raw_url.is_empty() {
                issue(
                    issues,
                    &n.id,
                    "Give http_webhook a destination URL".to_owned(),
                );
            } else if !raw_url.contains("{{")
                && let Err(msg) = validate_action_webhook_url(raw_url)
            {
                issue(issues, &n.id, msg);
            }
        }
        _ => {}
    }
    if untrusted_trigger && is_dangerous_action_kind(ak) && !has_gate_ancestor(g, ancestors) {
        issue(
            issues,
            &n.id,
            format!(
                "Action {} on an untrusted trigger needs a human gate before it",
                go_quote(ak)
            ),
        );
    }
}

/// The graph after a persona's edits. New nodes without a position are laid
/// out by depth.
pub fn apply_workflow_ops(
    g: &WorkflowGraph,
    ops: &[WorkflowOp],
) -> Result<WorkflowGraph, AppError> {
    let mut out = g.clone();
    for (i, op) in ops.iter().enumerate() {
        let find = |out: &WorkflowGraph, id: &str| out.nodes.iter().position(|n| n.id == id);
        match op.op.as_str() {
            "add_node" => {
                let Some(node) = &op.node else {
                    return Err(AppError::invalid(
                        "ops",
                        format!("op {i}: add_node needs a node"),
                    ));
                };
                if find(&out, &node.id).is_some() {
                    return Err(AppError::invalid(
                        "ops",
                        format!("op {i}: node {} already exists", go_quote(&node.id)),
                    ));
                }
                out.nodes.push(node.clone());
            }
            "update_node" => {
                let Some(node) = &op.node else {
                    return Err(AppError::invalid(
                        "ops",
                        format!("op {i}: update_node needs a node"),
                    ));
                };
                let Some(at) = find(&out, &node.id) else {
                    return Err(AppError::invalid(
                        "ops",
                        format!("op {i}: no node {}", go_quote(&node.id)),
                    ));
                };
                let mut next = node.clone();
                next.x = out.nodes[at].x;
                next.y = out.nodes[at].y;
                out.nodes[at] = next;
            }
            "remove_node" => {
                let Some(at) = find(&out, &op.node_id) else {
                    return Err(AppError::invalid(
                        "ops",
                        format!("op {i}: no node {}", go_quote(&op.node_id)),
                    ));
                };
                out.nodes.remove(at);
                out.edges
                    .retain(|e| e.from != op.node_id && e.to != op.node_id);
            }
            "add_edge" => {
                let e = WorkflowEdge {
                    from: op.from.clone(),
                    to: op.to.clone(),
                    condition: op.condition.trim().to_owned(),
                    label: op.label.trim().to_owned(),
                };
                match out
                    .edges
                    .iter()
                    .position(|cur| cur.from == e.from && cur.to == e.to)
                {
                    Some(at) => out.edges[at] = e,
                    None => out.edges.push(e),
                }
            }
            "remove_edge" => {
                let Some(at) = out
                    .edges
                    .iter()
                    .position(|cur| cur.from == op.from && cur.to == op.to)
                else {
                    return Err(AppError::invalid(
                        "ops",
                        format!("op {i}: no connection {} → {}", op.from, op.to),
                    ));
                };
                out.edges.remove(at);
            }
            other => {
                return Err(AppError::invalid(
                    "ops",
                    format!("op {i}: unknown op {}", go_quote(other)),
                ));
            }
        }
    }
    layout_new_workflow_nodes(&mut out);
    Ok(out)
}

fn layout_new_workflow_nodes(g: &mut WorkflowGraph) {
    let (order, ok) = workflow_order(g);
    if !ok {
        return;
    }
    let mut depth: HashMap<String, i64> = HashMap::new();
    let parents = workflow_parents(g);
    let mut rows: HashMap<i64, i64> = HashMap::new();
    let mut positions: HashMap<String, (f64, f64)> = HashMap::new();
    for n in &order {
        for p in parents.get(&n.id).into_iter().flatten() {
            let pd = depth.get(p).copied().unwrap_or(0);
            let cur = depth.entry(n.id.clone()).or_default();
            *cur = (*cur).max(pd + 1);
        }
        let d = depth.get(&n.id).copied().unwrap_or(0);
        if n.x == 0.0 && n.y == 0.0 {
            let row = rows.get(&d).copied().unwrap_or(0);
            positions.insert(
                n.id.clone(),
                (40.0 + d as f64 * 240.0, 200.0 + row as f64 * 130.0),
            );
        }
        *rows.entry(d).or_default() += 1;
    }
    for n in &mut g.nodes {
        if let Some((x, y)) = positions.get(&n.id) {
            n.x = *x;
            n.y = *y;
        }
    }
}

/// Fills `{{input}}` and `{{node.output}}`.
pub(super) fn render_workflow_template(t: &str, vars: &HashMap<String, String>) -> String {
    WORKFLOW_VAR_RE
        .replace_all(t, |c: &regex::Captures<'_>| {
            vars.get(&c[1]).cloned().unwrap_or_default()
        })
        .into_owned()
}

/// What the scheduler knows of a node's newest attempt.
#[derive(Clone, Debug, Default)]
pub(super) struct WorkflowStepView {
    pub state: String,
    pub check: String,
    pub output: String,
}

fn workflow_branch_outcome(output: &str) -> String {
    let t = output.trim();
    let line = t.split_once('\n').map_or(t, |(l, _)| l);
    line.trim().to_owned()
}

fn workflow_edge_matches(
    g: &WorkflowGraph,
    e: &WorkflowEdge,
    parent: Option<&WorkflowNode>,
    p_step: &WorkflowStepView,
) -> bool {
    if p_step.state != "done" {
        return false;
    }
    let cond = e.condition.trim();
    if cond.is_empty() {
        return true;
    }
    // Go's zero-value parent has an empty type, which isn't a branch.
    if parent.is_none_or(|p| p.typ != NODE_BRANCH) {
        return true;
    }
    let outcome = workflow_branch_outcome(&p_step.output);
    if cond == "true" {
        equal_fold(&outcome, "true")
    } else if cond == "false" {
        equal_fold(&outcome, "false")
    } else if let Some(rest) = cond.strip_prefix("match:") {
        equal_fold(&outcome, rest.trim())
    } else if cond == "default" {
        // Matches only when no sibling non-default outgoing edge from parent matched.
        for sib in &g.edges {
            if sib.from != e.from || sib.to == e.to {
                continue;
            }
            let sc = sib.condition.trim();
            if sc.is_empty() || sc == "default" {
                continue;
            }
            if workflow_edge_matches(g, sib, parent, p_step) {
                return false;
            }
        }
        true
    } else {
        false
    }
}

/// The nodes to start now, in order: their newest attempt is missing or
/// stale, and their incoming edges are satisfied.
#[cfg(test)]
pub(super) fn workflow_ready(
    g: &WorkflowGraph,
    latest: &HashMap<String, WorkflowStepView>,
) -> Vec<WorkflowNode> {
    workflow_schedule(g, latest).0
}

/// Partitions pending nodes whose parents have all settled into:
///   - ready: nodes with at least one active matching incoming edge (or root
///     triggers)
///   - skippable: nodes whose parents all settled ("done" or "skipped"), with
///     zero active matching incoming edges (untaken conditional branch).
pub(super) fn workflow_schedule(
    g: &WorkflowGraph,
    latest: &HashMap<String, WorkflowStepView>,
) -> (Vec<WorkflowNode>, Vec<WorkflowNode>) {
    let (order, ok) = workflow_order(g);
    if !ok {
        return (Vec::new(), Vec::new());
    }
    let mut by_id: HashMap<&str, &WorkflowNode> = HashMap::new();
    let mut checks: HashMap<&str, bool> = HashMap::new();
    for n in &g.nodes {
        by_id.insert(&n.id, n);
        checks.insert(&n.id, n.typ == NODE_AGENT && n.config.check);
    }
    let mut in_edges: HashMap<&str, Vec<&WorkflowEdge>> = HashMap::new();
    for e in &g.edges {
        in_edges.entry(&e.to).or_default().push(e);
    }
    let zero = WorkflowStepView::default();
    let (mut ready, mut skippable) = (Vec::new(), Vec::new());
    for n in order {
        if let Some(s) = latest.get(&n.id)
            && s.state != "stale"
        {
            continue;
        }
        let edges = in_edges.get(n.id.as_str()).cloned().unwrap_or_default();
        if edges.is_empty() {
            ready.push(n);
            continue;
        }
        let mut all_settled = true;
        let mut blocked_by_failed_check = false;
        let mut has_active_edge = false;
        let tied = |p: &str| n.typ == NODE_GATE && n.config.requires_check == p;
        for e in edges {
            let ps = latest.get(&e.from).unwrap_or(&zero);
            if ps.state != "done" && ps.state != "skipped" {
                all_settled = false;
                break;
            }
            if ps.state == "done"
                && checks.get(e.from.as_str()).copied().unwrap_or(false)
                && ps.check != WORKFLOW_CHECK_PASSED
                && !tied(&e.from)
            {
                blocked_by_failed_check = true;
                break;
            }
            if workflow_edge_matches(g, e, by_id.get(e.from.as_str()).copied(), ps) {
                has_active_edge = true;
            }
        }
        if !all_settled || blocked_by_failed_check {
            continue;
        }
        if has_active_edge {
            ready.push(n);
        } else {
            skippable.push(n);
        }
    }
    (ready, skippable)
}

#[cfg(test)]
#[path = "workflow_graph_tests.rs"]
mod tests;
