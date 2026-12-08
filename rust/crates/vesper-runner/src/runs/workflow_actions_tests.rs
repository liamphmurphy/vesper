//! Tests of `workflow_actions.go` (the Go suite has none of its own for the
//! pure helpers; the action nodes are covered in `workflow_tests.rs`).

use chrono::TimeZone;

use super::*;
use crate::runs::workflow_graph::{
    NODE_ACTION, NODE_AGENT, NODE_BRANCH, NODE_GATE, NODE_TRIGGER, WorkflowConfig, WorkflowEdge,
};
use crate::store::workflows::LatestWorkflowStepsRow;

fn row(node: &str, state: &str, output: &str) -> LatestWorkflowStepsRow {
    LatestWorkflowStepsRow {
        id: Uuid::new_v4(),
        run_id: Uuid::nil(),
        node_id: node.to_owned(),
        attempt: 1,
        state: state.to_owned(),
        output: output.to_owned(),
        agent_run_id: None,
        decision: String::new(),
        note: String::new(),
        created_at: Utc::now(),
        finished_at: None,
        image_calls: 0,
        check_result: String::new(),
        agent_run_state: String::new(),
        agent_run_outcome: String::new(),
    }
}

fn node(id: &str, typ: &str, config: WorkflowConfig) -> WorkflowNode {
    WorkflowNode {
        id: id.to_owned(),
        typ: typ.to_owned(),
        title: id.to_owned(),
        config,
        ..WorkflowNode::default()
    }
}

fn run(input: &str) -> WorkflowRun {
    WorkflowRun {
        id: Uuid::new_v4(),
        workspace_id: Uuid::nil(),
        user_id: Uuid::nil(),
        chat_id: Uuid::nil(),
        workflow_id: None,
        message_id: None,
        name: "wf".to_owned(),
        version: 1,
        graph: Value::Null,
        input: input.to_owned(),
        state: "running".to_owned(),
        revision_note: String::new(),
        error: String::new(),
        created_at: Utc::now(),
        finished_at: None,
        trigger_id: None,
        origin_workflow_run_id: None,
        causation_depth: 0,
        untrusted_input: false,
    }
}

/// start -> up (agent) -> branch; evaluates the branch over `up`'s output.
fn branch(config: WorkflowConfig, parent_output: &str, input: &str) -> (String, String) {
    let g = WorkflowGraph {
        nodes: vec![
            node("start", NODE_TRIGGER, WorkflowConfig::default()),
            node("up", NODE_AGENT, WorkflowConfig::default()),
            node("br", NODE_BRANCH, config),
        ],
        edges: vec![
            WorkflowEdge {
                from: "start".into(),
                to: "up".into(),
                ..Default::default()
            },
            WorkflowEdge {
                from: "up".into(),
                to: "br".into(),
                ..Default::default()
            },
        ],
    };
    let rows = vec![row("up", "done", parent_output)];
    let vars = HashMap::from([("input".to_owned(), input.to_owned())]);
    evaluate_branch_node(&run(input), &g, &g.nodes[2], &vars, &rows)
}

fn cond(op: &str, field: &str, value: &str) -> WorkflowConfig {
    WorkflowConfig {
        condition_op: op.to_owned(),
        condition_field: field.to_owned(),
        condition_value: value.to_owned(),
        ..Default::default()
    }
}

#[test]
fn branch_text_conditions() {
    let (out, reason) = branch(cond("", "", "Urgent"), "this is URGENT", "x");
    assert_eq!(
        (out.as_str(), reason.as_str()),
        ("true\nchecked contains(\"Urgent\")", "")
    );
    // An empty needle never matches `contains` but always passes `not_contains`.
    assert!(
        branch(cond("contains", "", ""), "abc", "x")
            .0
            .starts_with("false\n")
    );
    assert!(
        branch(cond("not_contains", "", ""), "abc", "x")
            .0
            .starts_with("true\n")
    );
    assert!(
        branch(cond("not_contains", "", "z"), "abc", "x")
            .0
            .starts_with("true\n")
    );
    assert!(
        branch(cond("equals", "", " abc "), " ABC\n", "x")
            .0
            .starts_with("true\n")
    );
    let mut c = cond("equals", "", "abc");
    c.case_sensitive = true;
    assert!(branch(c, "ABC", "x").0.starts_with("false\n"));
    // A named field reads another node's output (or the input).
    assert!(
        branch(cond("contains", "input", "go"), "nothing", "let's go")
            .0
            .starts_with("true\n")
    );
}

#[test]
fn branch_regex_conditions() {
    let (out, _) = branch(cond("matches", "", "^inv-\\d+$"), "INV-42", "x");
    assert_eq!(out, "true\nchecked matches(\"^inv-\\\\d+$\")");
    let (out, reason) = branch(cond("matches", "", "("), "x", "x");
    assert_eq!(out, "");
    assert!(reason.starts_with("Invalid regex \"(\": "), "{reason}");
}

#[test]
fn branch_json_field_conditions() {
    let json =
        "```json\n{\"receipt\": {\"category\": \"food\", \"total\": 12.5, \"paid\": false}}\n```";
    let (out, _) = branch(cond("json_field", "receipt.category", ""), json, "x");
    assert_eq!(out, "food\nfield receipt.category = \"food\"");
    let (out, _) = branch(cond("json_field", "receipt.paid", ""), json, "x");
    assert_eq!(out, "false\nfield receipt.paid = \"false\"");
    let (out, _) = branch(cond("json_field", "receipt.total", "12.5"), json, "x");
    assert_eq!(out, "true\nfield receipt.total = \"12.5\" (want \"12.5\")");
    // Falls back to the run's input.
    let (out, _) = branch(
        cond("json_field", "kind", "mail"),
        "plain text",
        "{\"kind\":\"Mail\"}",
    );
    assert!(out.starts_with("true\n"), "{out}");
    let (out, _) = branch(cond("json_field", "missing", ""), json, "x");
    assert_eq!(out, "false\nfield missing = \"\"");
}

#[test]
fn branch_check_passed_and_unknown_operator() {
    let g = WorkflowGraph {
        nodes: vec![node("br", NODE_BRANCH, cond("check_passed", "verify", ""))],
        edges: vec![],
    };
    let mut passed = row("verify", "done", "");
    passed.check_result = "passed".to_owned();
    let vars = HashMap::new();
    let (out, _) = evaluate_branch_node(&run("x"), &g, &g.nodes[0], &vars, &[passed.clone()]);
    assert_eq!(out, "true\nchecked verdict");
    let (out, _) = evaluate_branch_node(
        &run("x"),
        &g,
        &g.nodes[0],
        &vars,
        &[row("verify", "done", "")],
    );
    assert_eq!(out, "false\nchecked verdict");
    let mut other = g.nodes[0].clone();
    other.config.condition_field = "other".to_owned();
    let (out, _) = evaluate_branch_node(&run("x"), &g, &other, &vars, &[passed]);
    assert_eq!(out, "false\nchecked verdict");
    let (_, reason) = branch(cond("shrug", "", ""), "x", "x");
    assert_eq!(reason, "Unknown branch condition operator \"shrug\".");
}

#[test]
fn json_dot_paths() {
    let found = |raw: &str, path: &str| extract_json_dot_path(raw, path);
    assert_eq!(
        found(r#"{"a":{"b":[1,2]}}"#, "a.b"),
        ("[1,2]".to_owned(), true)
    );
    assert_eq!(found(r#"{"n": 5}"#, "n"), ("5".to_owned(), true));
    assert_eq!(
        found(r#"{"n": 1e21}"#, "n"),
        ("1000000000000000000000".to_owned(), true)
    );
    assert_eq!(
        found(r#"text {"a": "x"} more"#, "a"),
        ("x".to_owned(), true)
    );
    assert_eq!(found(r#"{"a": null}"#, "a"), (String::new(), false));
    assert_eq!(found(r#"{"a": "x"}"#, "a.b"), (String::new(), false));
    // A path of only blanks walks nowhere, so it reads the whole document.
    assert_eq!(
        found(r#"{"a": "x"}"#, " "),
        (r#"{"a":"x"}"#.to_owned(), true)
    );
    assert_eq!(found("no json", "a"), (String::new(), false));
    assert_eq!(found(r#"{"a": "x"}"#, ""), (String::new(), false));
    // Go's encoder escapes markup characters.
    assert_eq!(
        found(r#"{"a": ["<&>"]}"#, "a"),
        ("[\"\\u003c\\u0026\\u003e\"]".to_owned(), true)
    );
}

#[test]
fn dangerous_actions_and_approved_gates() {
    for k in [
        "export_knowledge",
        "custom_app_sql",
        "append_sheet_row",
        " http_webhook ",
    ] {
        assert!(is_dangerous_action_kind(k), "{k}");
    }
    for k in [
        "create_reminder",
        "propose_mail_draft",
        "propose_calendar_event",
        "",
    ] {
        assert!(!is_dangerous_action_kind(k), "{k}");
    }
    let g = WorkflowGraph {
        nodes: vec![
            node("start", NODE_TRIGGER, WorkflowConfig::default()),
            node("ok", NODE_GATE, WorkflowConfig::default()),
            node("hook", NODE_ACTION, WorkflowConfig::default()),
        ],
        edges: vec![
            WorkflowEdge {
                from: "start".into(),
                to: "ok".into(),
                ..Default::default()
            },
            WorkflowEdge {
                from: "ok".into(),
                to: "hook".into(),
                ..Default::default()
            },
        ],
    };
    let mut approved = row("ok", "done", "");
    approved.decision = "approved".to_owned();
    assert!(has_approved_ancestor_gate(&g, "hook", &[approved.clone()]));
    assert!(!has_approved_ancestor_gate(
        &g,
        "hook",
        &[row("ok", "waiting", "")]
    ));
    approved.decision = "rejected".to_owned();
    assert!(!has_approved_ancestor_gate(&g, "hook", &[approved]));
}

#[test]
fn row_values_and_sheet_cells() {
    assert_eq!(
        parse_action_row_values(r#"["a", null, 3, 2.5, true]"#, ""),
        ["a", "", "3", "2.5", "true"]
    );
    assert_eq!(
        parse_action_row_values("", " a | b,c |d "),
        ["a", "b,c", "d"]
    );
    assert_eq!(
        parse_action_row_values("a, b ,c", "ignored"),
        ["a", "b", "c"]
    );
    assert!(parse_action_row_values("  ", " ").is_empty());
    // A bad JSON array falls back to the delimited form.
    assert_eq!(parse_action_row_values("[a, b]", ""), ["[a", "b]"]);
    assert_eq!(
        parse_action_row_values("[[1,2],{\"k\":1}]", ""),
        ["[1 2]", "map[k:1]"]
    );
    assert_eq!(
        parse_action_row_values("[1e21, 0.00001]", ""),
        ["1e+21", "1e-05"]
    );

    let cols: Vec<String> = [0, 1, 25, 26, 27, 51, 52, 701, 702]
        .iter()
        .map(|i| sheet_col_name(*i))
        .collect();
    assert_eq!(cols, ["A", "B", "Z", "AA", "AB", "AZ", "BA", "ZZ", "AAA"]);
    let sh = WorkflowSheet {
        name: "S".into(),
        cell_refs: vec![
            "A1".into(),
            "B7".into(),
            "c3".into(),
            "bad".into(),
            "A".into(),
        ],
    };
    assert_eq!(next_empty_sheet_row(&sh), 8);
    assert_eq!(next_empty_sheet_row(&WorkflowSheet::default()), 1);
}

#[test]
fn addresses_split_on_commas_semicolons_and_lines() {
    assert_eq!(
        split_addresses("a@x.io, b@x.io;c@x.io\n d@x.io ,,"),
        ["a@x.io", "b@x.io", "c@x.io", "d@x.io"]
    );
    assert!(split_addresses("  ").is_empty());
}

#[test]
fn action_times() {
    let base = Utc.with_ymd_and_hms(2026, 3, 1, 10, 7, 30).unwrap();
    let at = |raw: &str| parse_action_time(raw, base);
    assert_eq!(at("+2d"), Some(base + TimeDelta::days(2)));
    assert_eq!(at("+90m"), Some(base + TimeDelta::minutes(90)));
    assert_eq!(at("+1h30m"), Some(base + TimeDelta::minutes(90)));
    assert_eq!(at("+1.5h"), Some(base + TimeDelta::minutes(90)));
    assert_eq!(at("+0"), Some(base));
    assert_eq!(at("+-5m"), Some(base - TimeDelta::minutes(5)));
    assert_eq!(at("+-1d"), None);
    assert_eq!(at("+soon"), None);
    assert_eq!(at("+5"), None);
    assert_eq!(
        at("2026-04-02T09:00:00+02:00"),
        Some(Utc.with_ymd_and_hms(2026, 4, 2, 7, 0, 0).unwrap())
    );
    assert_eq!(
        at("2026-04-02 09:30"),
        Some(Utc.with_ymd_and_hms(2026, 4, 2, 9, 30, 0).unwrap())
    );
    assert_eq!(
        at("2026-04-02"),
        Some(Utc.with_ymd_and_hms(2026, 4, 2, 0, 0, 0).unwrap())
    );
    assert_eq!(at("tomorrow"), None);
    assert_eq!(at("  "), None);
    assert_eq!(
        truncate_to(base, 15 * 60),
        Utc.with_ymd_and_hms(2026, 3, 1, 10, 0, 0).unwrap()
    );
}

#[test]
fn webhook_urls_must_be_public_https() {
    assert!(validate_action_webhook_url(" https://hooks.example.com/a?b=1 ").is_ok());
    let bad = |u: &str, want: &str| {
        let err = validate_action_webhook_url(u).unwrap_err();
        assert!(err.contains(want), "{u}: {err}");
    };
    bad("", "valid https:// URL");
    bad("/relative", "valid https:// URL");
    bad("http://example.com", "requires an https:// URL");
    bad(
        "https://user:pw@example.com",
        "must not contain credentials",
    );
    bad(
        "https://localhost/x",
        "cannot target local or private host \"localhost\"",
    );
    bad("https://app.localhost/x", "local or private host");
    bad("https://printer.local/", "local or private host");
    bad("https://db.internal/", "local or private host");
    bad("https://box.tail1234.ts.net/", "local or private host");
    bad("https://host.docker.internal/", "local or private host");
    bad("https://LOCALHOST./", "local or private host");
    bad(
        "https://127.0.0.1/",
        "private, loopback, or reserved IP \"127.0.0.1\"",
    );
    bad("https://10.1.2.3/", "reserved IP");
    bad("https://169.254.169.254/latest", "reserved IP");
    bad("https://[::1]/", "reserved IP");
    bad("https://[fd00::1]/", "reserved IP");
    bad("https://[::ffff:10.0.0.1]/", "reserved IP");
    bad("https://100.100.100.100/", "reserved IP");
}

#[test]
fn blocked_webhook_ips() {
    let blocked = |s: &str| is_blocked_webhook_ip(s.parse().unwrap());
    for ip in [
        "127.0.0.1",
        "10.0.0.1",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.1.1",
        "0.0.0.0",
        "0.1.2.3",
        "224.0.0.1",
        "100.64.0.1",
        "100.127.255.255",
        "192.0.0.8",
        "198.18.0.1",
        "198.19.255.255",
        "240.0.0.1",
        "255.255.255.255",
        "::1",
        "::",
        "fe80::1",
        "fc00::1",
        "ff02::1",
        "ff01::1",
        "::ffff:127.0.0.1",
    ] {
        assert!(blocked(ip), "{ip}");
    }
    for ip in [
        "8.8.8.8",
        "100.63.0.1",
        "100.128.0.1",
        "198.17.0.1",
        "192.0.2.1",
        "2606:4700::1111",
        "::ffff:8.8.8.8",
    ] {
        assert!(!blocked(ip), "{ip}");
    }
}

#[test]
fn go_formatting_helpers() {
    assert_eq!(go_float_v(5.0), "5");
    assert_eq!(go_float_v(2.5), "2.5");
    assert_eq!(go_float_v(1e20), "100000000000000000000");
    assert_eq!(go_float_v(1e21), "1e+21");
    assert_eq!(go_float_v(0.0001), "0.0001");
    assert_eq!(go_float_v(0.00001), "1e-05");
    assert_eq!(go_float_v(0.0), "0");
    assert_eq!(
        parse_go_duration("1h2m3s").unwrap(),
        TimeDelta::seconds(3723)
    );
    assert_eq!(
        parse_go_duration("1500ms").unwrap(),
        TimeDelta::milliseconds(1500)
    );
    assert!(parse_go_duration("5").is_none());
    assert!(parse_go_duration("m").is_none());
    assert!(parse_go_duration("").is_none());
}
