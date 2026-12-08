//! Tests of `workflow_graph.go` (Go `workflow_graph_test.go`).

use std::collections::HashMap;

use super::*;

fn node(id: &str, typ: &str, title: &str, config: WorkflowConfig) -> WorkflowNode {
    WorkflowNode {
        id: id.to_owned(),
        typ: typ.to_owned(),
        title: title.to_owned(),
        config,
        ..WorkflowNode::default()
    }
}

fn edge(from: &str, to: &str) -> WorkflowEdge {
    WorkflowEdge {
        from: from.to_owned(),
        to: to.to_owned(),
        ..WorkflowEdge::default()
    }
}

fn test_workflow() -> WorkflowGraph {
    WorkflowGraph {
        nodes: vec![
            node("start", NODE_TRIGGER, "Start", WorkflowConfig::default()),
            node("brief", NODE_ENRICH, "Brief", WorkflowConfig::default()),
            node(
                "work",
                NODE_AGENT,
                "Work",
                WorkflowConfig {
                    prompt: "Do {{brief.output}} for {{input}}".to_owned(),
                    ..Default::default()
                },
            ),
            node(
                "ok",
                NODE_GATE,
                "OK",
                WorkflowConfig {
                    retry_from: "brief".to_owned(),
                    show: vec!["work".to_owned()],
                    ..Default::default()
                },
            ),
            node(
                "page",
                NODE_WIKI,
                "Page",
                WorkflowConfig {
                    path: "Notes/Result".to_owned(),
                    ..Default::default()
                },
            ),
        ],
        edges: vec![
            edge("start", "brief"),
            edge("brief", "work"),
            edge("work", "ok"),
            edge("ok", "page"),
        ],
    }
}

fn has_issue(issues: &[WorkflowIssue], want: &str) -> bool {
    issues.iter().any(|i| i.message.contains(want))
}

#[test]
fn validate_workflow_accepts_a_gated_dag() {
    let issues = validate_workflow(&test_workflow());
    assert!(issues.is_empty(), "issues = {issues:?}");
}

#[test]
fn validate_workflow_rejects() {
    type Edit = Box<dyn Fn(&mut WorkflowGraph)>;
    let cases: Vec<(&str, Edit, &str)> = vec![
        (
            "cycle",
            Box::new(|g| g.edges.push(edge("work", "brief"))),
            "cycle",
        ),
        (
            "no gate before wiki",
            Box::new(|g| {
                g.nodes.retain(|n| n.typ != NODE_GATE);
                g.edges = vec![
                    edge("start", "brief"),
                    edge("brief", "work"),
                    edge("work", "page"),
                ];
            }),
            "human gate",
        ),
        (
            "unknown variable",
            Box::new(|g| g.nodes[2].config.prompt = "{{ghost.output}}".to_owned()),
            "{{ghost}}",
        ),
        (
            "downstream variable",
            Box::new(|g| g.nodes[1].config.prompt = "{{work.output}}".to_owned()),
            "{{work}}",
        ),
        (
            "two triggers",
            Box::new(|g| {
                g.nodes.push(node(
                    "again",
                    NODE_TRIGGER,
                    "Again",
                    WorkflowConfig::default(),
                ));
            }),
            "exactly one trigger",
        ),
        (
            "retry target after gate",
            Box::new(|g| g.nodes[3].config.retry_from = "page".to_owned()),
            "re-run",
        ),
        (
            "output has a child",
            Box::new(|g| g.edges.push(edge("page", "ok"))),
            "cycle",
        ),
        ("disconnected", Box::new(|g| g.edges.truncate(3)), "Connect"),
    ];
    for (name, edit, want) in cases {
        let mut g = test_workflow();
        edit(&mut g);
        let issues = validate_workflow(&g);
        assert!(
            has_issue(&issues, want),
            "{name}: want {want:?} in {issues:?}"
        );
    }
}

#[test]
fn apply_workflow_ops_edits_and_lays_out() {
    let g = test_workflow();
    let out = apply_workflow_ops(
        &g,
        &[
            WorkflowOp {
                op: "add_node".to_owned(),
                node: Some(node(
                    "check",
                    NODE_AGENT,
                    "Check",
                    WorkflowConfig {
                        prompt: "Check".to_owned(),
                        ..Default::default()
                    },
                )),
                ..Default::default()
            },
            WorkflowOp {
                op: "remove_edge".to_owned(),
                from: "work".to_owned(),
                to: "ok".to_owned(),
                ..Default::default()
            },
            WorkflowOp {
                op: "add_edge".to_owned(),
                from: "work".to_owned(),
                to: "check".to_owned(),
                ..Default::default()
            },
            WorkflowOp {
                op: "add_edge".to_owned(),
                from: "check".to_owned(),
                to: "ok".to_owned(),
                ..Default::default()
            },
        ],
    )
    .unwrap();
    let issues = validate_workflow(&out);
    assert!(issues.is_empty(), "issues = {issues:?}");
    assert_ne!(out.nodes.last().unwrap().x, 0.0, "new node wasn't placed");
    assert_eq!(g.nodes.len(), 5, "the original graph changed");
    let err = apply_workflow_ops(
        &g,
        &[WorkflowOp {
            op: "remove_node".to_owned(),
            node_id: "ghost".to_owned(),
            ..Default::default()
        }],
    );
    assert!(err.is_err(), "removing an unknown node should fail");
}

fn view(state: &str) -> WorkflowStepView {
    WorkflowStepView {
        state: state.to_owned(),
        ..Default::default()
    }
}

fn ready_ids(g: &WorkflowGraph, latest: &[(&str, WorkflowStepView)]) -> Vec<String> {
    let latest: HashMap<String, WorkflowStepView> = latest
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect();
    workflow_ready(g, &latest)
        .into_iter()
        .map(|n| n.id)
        .collect()
}

#[test]
fn workflow_ready_follows_settled_parents() {
    let g = test_workflow();
    assert_eq!(ready_ids(&g, &[]), vec!["start"], "empty");
    let got = ready_ids(
        &g,
        &[
            ("start", view("done")),
            ("brief", view("done")),
            ("work", view("running")),
        ],
    );
    assert!(got.is_empty(), "running parent: {got:?}");
    let got = ready_ids(
        &g,
        &[
            ("start", view("done")),
            ("brief", view("stale")),
            ("work", view("stale")),
            ("ok", view("stale")),
        ],
    );
    assert_eq!(got, vec!["brief"], "after request changes");
}

// The shape DnD Map Generator migrates to: verify is the check, approve is tied to it.
fn checked_workflow() -> WorkflowGraph {
    WorkflowGraph {
        nodes: vec![
            node("start", NODE_TRIGGER, "Start", WorkflowConfig::default()),
            node(
                "generate",
                NODE_AGENT,
                "Generate",
                WorkflowConfig {
                    prompt: "Draw".to_owned(),
                    images: true,
                    ..Default::default()
                },
            ),
            node(
                "verify",
                NODE_AGENT,
                "Verify",
                WorkflowConfig {
                    prompt: "Check".to_owned(),
                    check: true,
                    retry_from: "generate".to_owned(),
                    max_attempts: 2,
                    ..Default::default()
                },
            ),
            node(
                "approve",
                NODE_GATE,
                "Approve",
                WorkflowConfig {
                    retry_from: "generate".to_owned(),
                    requires_check: "verify".to_owned(),
                    ..Default::default()
                },
            ),
            node(
                "library",
                NODE_LIBRARY,
                "Save",
                WorkflowConfig {
                    title: "Map".to_owned(),
                    ..Default::default()
                },
            ),
        ],
        edges: vec![
            edge("start", "generate"),
            edge("generate", "verify"),
            edge("verify", "approve"),
            edge("approve", "library"),
        ],
    }
}

#[test]
fn validate_workflow_checks() {
    let issues = validate_workflow(&checked_workflow());
    assert!(issues.is_empty(), "issues = {issues:?}");
    type Edit = Box<dyn Fn(&mut WorkflowGraph)>;
    let cases: Vec<(&str, Edit, &str)> = vec![
        (
            "check on a gate",
            Box::new(|g| g.nodes[3].config.check = true),
            "Only agent steps",
        ),
        (
            "check generates images",
            Box::new(|g| g.nodes[2].config.images = true),
            "can't also generate",
        ),
        (
            "retry from itself",
            Box::new(|g| g.nodes[2].config.retry_from = "verify".to_owned()),
            "failed check must re-run",
        ),
        (
            "retry from a later node",
            Box::new(|g| g.nodes[2].config.retry_from = "approve".to_owned()),
            "failed check must re-run",
        ),
        (
            "too many attempts",
            Box::new(|g| g.nodes[2].config.max_attempts = 6),
            "Attempts must be",
        ),
        (
            "tied to a plain step",
            Box::new(|g| g.nodes[3].config.requires_check = "generate".to_owned()),
            "tied to a check",
        ),
        (
            "tied to no such node",
            Box::new(|g| g.nodes[3].config.requires_check = "ghost".to_owned()),
            "tied to a check",
        ),
        (
            "tied on an agent",
            Box::new(|g| g.nodes[1].config.requires_check = "verify".to_owned()),
            "Only gates",
        ),
        (
            "tied check isn't a parent",
            Box::new(|g| {
                g.nodes.push(node(
                    "polish",
                    NODE_AGENT,
                    "Polish",
                    WorkflowConfig {
                        prompt: "Polish".to_owned(),
                        ..Default::default()
                    },
                ));
                g.edges = vec![
                    edge("start", "generate"),
                    edge("generate", "verify"),
                    edge("verify", "polish"),
                    edge("polish", "approve"),
                    edge("approve", "library"),
                ];
            }),
            "connected directly",
        ),
        (
            "changes skip the check",
            Box::new(|g| {
                g.nodes.push(node(
                    "extra",
                    NODE_AGENT,
                    "Extra",
                    WorkflowConfig {
                        prompt: "More".to_owned(),
                        ..Default::default()
                    },
                ));
                g.edges.push(edge("verify", "extra"));
                g.edges.push(edge("extra", "approve"));
                g.nodes[3].config.retry_from = "extra".to_owned();
            }),
            "could never unlock",
        ),
    ];
    for (name, edit, want) in cases {
        let mut g = checked_workflow();
        edit(&mut g);
        let issues = validate_workflow(&g);
        assert!(
            has_issue(&issues, want),
            "{name}: want {want:?} in {issues:?}"
        );
    }
}

#[test]
fn workflow_ready_holds_back_a_failed_check() {
    let ready = |g: &WorkflowGraph, check: &str| {
        let latest = HashMap::from([
            ("start".to_owned(), view("done")),
            ("generate".to_owned(), view("done")),
            (
                "verify".to_owned(),
                WorkflowStepView {
                    state: "done".to_owned(),
                    check: check.to_owned(),
                    ..Default::default()
                },
            ),
        ]);
        workflow_ready(g, &latest)
            .into_iter()
            .map(|n| n.id)
            .collect::<Vec<_>>()
    };
    let mut g = checked_workflow();
    for check in ["failed", ""] {
        assert_eq!(
            ready(&g, check),
            vec!["approve"],
            "{check:?}: a tied gate opens"
        );
    }
    // A gate not tied to the check, and any output, stays shut.
    g.nodes[3].config.requires_check = String::new();
    for check in ["failed", ""] {
        assert!(ready(&g, check).is_empty(), "{check:?}");
    }
    assert_eq!(ready(&g, "passed"), vec!["approve"], "passed");
    let mut g = checked_workflow();
    g.nodes
        .push(node("post", NODE_CHAT, "Post", WorkflowConfig::default()));
    g.edges.push(edge("verify", "post"));
    assert_eq!(
        ready(&g, "failed"),
        vec!["approve"],
        "an output after a failed check ran"
    );
}

#[test]
fn render_workflow_template_fills_vars() {
    let vars = HashMap::from([
        ("input".to_owned(), "i".to_owned()),
        ("a".to_owned(), "x".to_owned()),
    ]);
    assert_eq!(
        render_workflow_template("{{ input }}/{{a.output}}/{{b}}", &vars),
        "i/x/"
    );
}

#[test]
fn parse_workflow_graph_reads_stored_json() {
    // Go's nil slices (`null`) read as empty.
    let g = parse_workflow_graph(&serde_json::json!({"nodes": null, "edges": null})).unwrap();
    assert!(g.nodes.is_empty() && g.edges.is_empty());
    let err = parse_workflow_graph(&serde_json::json!("nope")).unwrap_err();
    assert_eq!(err.to_string(), "graph: isn't a valid workflow graph");
    // A graph round-trips through its stored JSON.
    let g = checked_workflow();
    let raw = serde_json::to_value(&g).unwrap();
    assert_eq!(parse_workflow_graph(&raw).unwrap(), g);
    // Zero values stay out of the stored JSON, as Go's omitempty has it.
    assert_eq!(
        serde_json::to_value(new_workflow_graph()).unwrap(),
        serde_json::json!({"nodes": [{"id": "trigger", "type": "trigger", "title": "Chat message", "x": 40.0, "y": 200.0, "config": {}}], "edges": []})
    );
}

#[test]
fn check_workflow_bounds_limits_a_draft() {
    let mut g = test_workflow();
    g.nodes[0].config.path = "p".repeat(501);
    let err = check_workflow_bounds(&g).unwrap_err();
    assert_eq!(
        err.to_string(),
        "graph: node \"start\" has a field that is too long"
    );
    let mut g = test_workflow();
    g.edges = vec![edge("start", "brief"); 201];
    assert!(check_workflow_bounds(&g).is_err());
    // validate_workflow reports it as its only issue.
    assert_eq!(validate_workflow(&g).len(), 1);
}

#[test]
fn branch_edges_follow_the_branch_outcome() {
    let mut g = WorkflowGraph {
        nodes: vec![
            node("start", NODE_TRIGGER, "Start", WorkflowConfig::default()),
            node("pick", NODE_BRANCH, "Pick", WorkflowConfig::default()),
            node("yes", NODE_CHAT, "Yes", WorkflowConfig::default()),
            node("no", NODE_CHAT, "No", WorkflowConfig::default()),
            node("other", NODE_CHAT, "Other", WorkflowConfig::default()),
        ],
        edges: vec![edge("start", "pick")],
    };
    for (to, cond) in [("yes", "true"), ("no", "false"), ("other", "default")] {
        g.edges.push(WorkflowEdge {
            from: "pick".to_owned(),
            to: to.to_owned(),
            condition: cond.to_owned(),
            ..Default::default()
        });
    }
    let schedule = |out: &str| {
        let latest = HashMap::from([
            ("start".to_owned(), view("done")),
            (
                "pick".to_owned(),
                WorkflowStepView {
                    state: "done".to_owned(),
                    output: out.to_owned(),
                    ..Default::default()
                },
            ),
        ]);
        let (ready, skip) = workflow_schedule(&g, &latest);
        (
            ready.into_iter().map(|n| n.id).collect::<Vec<_>>(),
            skip.into_iter().map(|n| n.id).collect::<Vec<_>>(),
        )
    };
    let (ready, skip) = schedule("true\nchecked contains(\"x\")");
    assert_eq!(ready, vec!["yes"]);
    assert_eq!(skip, vec!["no", "other"]);
    let (ready, skip) = schedule("False");
    assert_eq!(ready, vec!["no"]);
    assert_eq!(skip, vec!["yes", "other"]);
    // Neither true nor false: only the default edge matches.
    let (ready, skip) = schedule("maybe");
    assert_eq!(ready, vec!["other"]);
    assert_eq!(skip, vec!["yes", "no"]);
}
