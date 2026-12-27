use serde_json::{Value, json};

use super::timing::parse_rfc3339;
use super::*;

fn ev(seq: i64, event_type: &str, at: &str, payload: Value) -> TaRunEvent {
    TaRunEvent {
        seq,
        event_type: event_type.to_string(),
        at: at.to_string(),
        payload_json: payload.to_string(),
    }
}

fn at_s(sec: u32) -> String {
    format!("2026-12-04T10:00:{sec:02}Z")
}

// MARK: - ShellCommandActivity tests

#[test]
fn shell_task_runners_by_words() {
    let cases = [
        ("make test", "tests"),
        ("make test-server-changed", "tests"),
        ("make -C macos mac-test", "tests"),
        ("make -j 8 lint", "tests"),
        ("make lint test", "tests"),
        ("make fmt", "writing-code"),
        ("make", "build"),
        ("make build", "build"),
        ("make db-migrate", "database"),
        ("just e2e", "tests"),
        ("task build", "build"),
        ("npm run build:prod", "build"),
        ("npm run test:unit -- --watch=false", "tests"),
        ("pnpm --filter web test", "tests"),
        ("pnpm typecheck", "tests"),
        ("yarn lint", "tests"),
        ("bun run dev", "terminal"),
        ("./gradlew :app:testDebugUnitTest", "tests"),
        ("./gradlew assembleRelease", "build"),
        ("mvn -q clean verify", "tests"),
        ("mix deps.get", "install"),
        ("nx run web:build", "build"),
        ("turbo run lint", "tests"),
    ];
    for (cmd, want) in cases {
        let got = ta_shell_command_status(cmd.to_string());
        assert_eq!(got.kind, want, "command: {cmd}");
        assert!(!got.phrase.is_empty(), "empty phrase for {cmd}");
    }
}

#[test]
fn shell_toolchains_and_installers() {
    let cases = [
        ("go test ./internal/...", "tests"),
        ("go vet ./...", "tests"),
        ("go build ./cmd/vesper", "build"),
        ("go mod tidy", "install"),
        ("cargo clippy --all-targets", "tests"),
        ("cargo check", "build"),
        ("cargo nextest run", "tests"),
        ("cargo fmt", "writing-code"),
        ("swift test --filter ShellCommandActivityTests", "tests"),
        ("swift package resolve", "install"),
        ("xcodebuild -scheme App test", "tests"),
        ("xcodebuild -scheme App build", "build"),
        ("dotnet test", "tests"),
        ("dotnet restore", "install"),
        ("flutter pub get", "install"),
        ("deno fmt", "writing-code"),
        ("python -m pytest -q", "tests"),
        ("python3.12 -m pip install -r requirements.txt", "install"),
        ("uv run pytest tests/", "tests"),
        ("poetry run mypy src", "tests"),
        ("bundle exec rspec spec/models", "tests"),
        ("npx eslint .", "tests"),
        ("npx tsc --noEmit", "tests"),
        ("tsc -p .", "build"),
        ("pytest -x", "tests"),
        ("vitest run", "tests"),
        ("ruff check .", "tests"),
        ("prettier --write .", "writing-code"),
        ("gofmt -l .", "writing-code"),
        ("swiftformat .", "writing-code"),
        ("cmake --build build -j", "build"),
        ("ctest --output-on-failure", "tests"),
        ("bazel test //...", "tests"),
        ("npm ci", "install"),
        ("pnpm install --frozen-lockfile", "install"),
        ("yarn", "install"),
        ("pip install -e .", "install"),
        ("brew install ripgrep", "install"),
        ("cargo add serde", "install"),
        ("bundle install", "install"),
    ];
    for (cmd, want) in cases {
        let got = ta_shell_command_status(cmd.to_string());
        assert_eq!(got.kind, want, "command: {cmd}");
    }
}

#[test]
fn shell_vcs_everyday_chains_wrappers_and_machines() {
    let cases = [
        ("git push -u origin feat/x", "push"),
        ("git add -A && git commit -m 'Fix it'", "commit"),
        ("gh pr create --fill", "pull-request"),
        ("gh pr view 870", "github"),
        ("gh run watch", "github"),
        ("git log --oneline -5", "repo-history"),
        ("git grep -n statusOf", "searching-code"),
        ("rg -n 'statusOf' macos", "searching-code"),
        ("fd Package.swift", "searching-code"),
        ("find . -name '*.go'", "searching-code"),
        ("sed -n '1,80p' main.go", "reading-code"),
        ("cat README.md", "reading-code"),
        ("ls -la", "reading-code"),
        ("sed -i 's/a/b/' x.go", "writing-code"),
        (
            "cat > notes.md <<'EOF'\ngo test ./...\ngit push\nEOF",
            "writing-code",
        ),
        ("curl -s https://example.com/api", "http"),
        ("psql \"$DATABASE_URL\" -c 'select 1'", "database"),
        ("sqlite3 app.db .tables", "database"),
        ("./scripts/release.sh", "terminal"),
        ("echo hi", "terminal"),
        ("cd server && go test ./... 2>&1 | tail -20", "tests"),
        ("go build ./... && go test ./...", "tests"),
        ("go test ./... | grep FAIL", "tests"),
        ("cd macos && rg -n foo Sources | head", "searching-code"),
        ("git status && git diff --stat", "repo-history"),
        ("go test ./... && git commit -am wip && git push", "push"),
        ("for f in *.go; do gofmt -l \"$f\"; done", "writing-code"),
        (
            "until curl -sf http://localhost:8000/health; do sleep 1; done",
            "http",
        ),
        ("rg -l foo | xargs sed -i 's/foo/bar/'", "writing-code"),
        ("FOO=1 timeout 120 go test ./...", "tests"),
        ("sudo -u postgres psql", "database"),
        ("nix develop -c make test", "tests"),
        ("bash -lc 'rg -n statusOf macos'", "searching-code"),
        (
            "/bin/bash -lc \"cd server && go test ./internal/runner\"",
            "tests",
        ),
        ("/bin/zsh -lc 'make lint'", "tests"),
        ("sh -c 'npm ci'", "install"),
        ("cp chart.png .vesper-run/outbox/chart.png", "image"),
        ("screenshot http://localhost:3000 -o shot.png", "web-page"),
        ("docker build -t app .", "machine"),
        ("docker image build -t app .", "machine"),
        ("docker buildx build .", "machine"),
        ("docker compose up -d postgres", "machine"),
        ("kubectl get pods", "machine"),
        ("vagrant up", "machine"),
        ("limactl start default", "machine"),
    ];
    for (cmd, want) in cases {
        let got = ta_shell_command_status(cmd.to_string());
        assert_eq!(got.kind, want, "command: {cmd}");
    }

    assert_eq!(
        ta_shell_command_unwrapped("bash -lc 'make test'".to_string()),
        "make test"
    );
    assert_eq!(
        ta_shell_command_status("mac swift test --package-path macos".to_string()).phrase,
        "running tests in the macOS sandbox"
    );
    assert_eq!(
        ta_shell_command_status("docker run --rm -w /src golang:1.23 go test ./...".to_string())
            .phrase,
        "running tests in a container"
    );
    assert_eq!(
        ta_shell_command_status("docker exec -it db psql -U vesper".to_string()).phrase,
        "querying the database in a container"
    );
    assert_eq!(
        ta_shell_command_status("ssh -p 2222 build-box make test".to_string()).phrase,
        "running tests on another machine"
    );
    assert_eq!(
        ta_shell_command_status("mac --no-sync --screenshot shot.png".to_string()).phrase,
        "taking a screenshot in macOS"
    );
}

// MARK: - ChatScriptActivity tests

#[test]
fn script_live_and_finished_folding() {
    let since = "2026-12-04T10:00:00Z";
    let events = vec![
        ev(
            1,
            "tool_call",
            &at_s(1),
            json!({"id": "t1", "tool": "mcp__vesper__run_script", "input": {"code": "return 1"}}),
        ),
        ev(
            2,
            "script",
            &at_s(1),
            json!({
                "script_id": "s1", "phase": "started",
                "code": "const [a, b] = await Promise.all([...]);",
                "timeout_ms": 15000, "max_tool_calls": 25, "max_parallel": 8
            }),
        ),
        ev(
            3,
            "script",
            &at_s(1),
            json!({
                "script_id": "s1", "phase": "call", "call_id": 0,
                "tool": "get_pr_diff", "done": false, "started_ms": 0, "args": "{\"pr\":806}"
            }),
        ),
        ev(
            4,
            "script",
            &at_s(1),
            json!({
                "script_id": "s1", "phase": "call", "call_id": 1,
                "tool": "list_pr_checks", "done": false, "started_ms": 10
            }),
        ),
        ev(
            5,
            "script",
            &at_s(2),
            json!({
                "script_id": "s1", "phase": "call", "call_id": 0,
                "tool": "get_pr_diff", "done": true, "ok": true, "duration_ms": 140
            }),
        ),
    ];

    let live = ta_fold_turn_activity(
        events,
        Some(since.to_string()),
        None,
        parse_rfc3339(&at_s(3)).unwrap(),
    );
    assert_eq!(live.status.kind, "script");
    assert_eq!(live.scripts.len(), 1);
    let s = &live.scripts[0];
    assert_eq!(s.id, "s1");
    assert_eq!(s.timeout_ms, Some(15000));
    assert_eq!(s.max_tool_calls, Some(25));
    assert_eq!(s.max_parallel, Some(8));
    assert_eq!(s.calls.len(), 2);
    assert!(s.calls[0].done && s.calls[0].ok && s.calls[0].duration_ms == Some(140));
    assert_eq!(s.calls[0].args.as_deref(), Some("{\"pr\":806}"));
    assert!(!s.calls[1].done);
    assert_eq!(s.summary(), "1 running · 1 done");
    assert_eq!(
        live.steps.last().and_then(|st| st.script_id.as_deref()),
        Some("s1")
    );
}

#[test]
fn script_error_line_taint_pairing_and_formatting() {
    let since = "2026-12-04T10:00:00Z";
    // Script event arrives before tool_call
    let events = vec![
        ev(
            1,
            "script",
            &at_s(1),
            json!({"script_id": "s1", "phase": "started", "code": "tools.bad({})"}),
        ),
        ev(
            2,
            "tool_call",
            &at_s(1),
            json!({"id": "t1", "tool": "mcp__vesper__run_script", "input": {}}),
        ),
        ev(
            3,
            "script",
            &at_s(1),
            json!({
                "script_id": "s1", "phase": "call", "call_id": 0,
                "tool": "fetch_url", "done": false, "started_ms": 0
            }),
        ),
        ev(
            4,
            "script",
            &at_s(2),
            json!({
                "script_id": "s1", "phase": "finished", "status": "runtime_error",
                "duration_ms": 38, "tainted": true, "taint_sources": ["fetch_url"],
                "error": "TypeError: bad (line 3)"
            }),
        ),
        ev(
            5,
            "tool_result",
            &at_s(2),
            json!({"id": "t1", "output": "{}"}),
        ),
    ];

    let finished = ta_fold_finished_turn(
        events,
        TaTurnOutcome::Done,
        Some(since.to_string()),
        None,
        None,
    );
    assert_eq!(finished.steps.len(), 1);
    assert_eq!(finished.steps[0].script_id.as_deref(), Some("s1"));
    assert_eq!(finished.steps[0].state, TaStepState::Failed);
    assert_eq!(
        finished.steps[0].detail.as_deref(),
        Some("runtime_error · line 3")
    );
    assert!(finished.scripts[0].calls[0].done);
    assert!(finished.scripts[0].tainted);
    let script = &finished.scripts[0];
    assert_eq!(script.error_message().as_deref(), Some("TypeError: bad"));
    assert_eq!(script.taint_sources, vec!["fetch_url"]);
    assert!(!script.is_running());
    assert_eq!(
        (script.done_call_count(), script.running_call_count()),
        (1, 0)
    );
    assert_eq!(script.elapsed_ms(0.0), Some(38));
    assert_eq!(script.code_lines(), vec!["tools.bad({})"]);
    assert_eq!(script.summary(), "runtime_error · line 3");
    assert_eq!(script.status.raw_value(), "runtime_error");
    assert!(script.status.failed());

    let split = script::split_error_line("TypeError: bad (line 3)");
    assert_eq!(split.message, "TypeError: bad");
    assert_eq!(split.line, Some(3));

    assert_eq!(ta_script_format_bytes(512), "512 B");
    assert_eq!(ta_script_format_bytes(2150), "2.1 KB");
    assert_eq!(ta_script_format_bytes(16 * 1024), "16 KB");
    assert_eq!(ta_script_format_ms(412), "412 ms");
    assert_eq!(
        script::clock_label(Some(400), None, Some(15000), 0.0).as_deref(),
        Some("0.4s / 15s")
    );
}

// MARK: - Tool Scene Coverage against shared protocol fixture

#[test]
fn every_protocol_chat_tool_has_scene() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture_path = manifest_dir.join("../../../../protocol/activity-scenes/chat-tools.json");
    let raw = std::fs::read_to_string(&fixture_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", fixture_path.display()));
    let val: Value = serde_json::from_str(&raw).expect("valid chat-tools.json");
    let tools = val["tools"].as_array().expect("tools array");
    assert!(tools.len() > 100);

    let mut generic = Vec::new();
    for t in tools {
        let tool = t.as_str().unwrap();
        if matches!(tool, "whoami" | "set_chat_title") {
            continue;
        }
        let claude = ta_status_of_tool(format!("mcp__vesper__{tool}"), "{}".to_string());
        let bare = ta_status_of_tool(tool.to_string(), "{}".to_string());
        assert_eq!(claude, bare, "mismatch for {tool}");
        assert!(!claude.phrase.is_empty(), "empty phrase for {tool}");
        if claude.kind == "thinking" {
            generic.push(tool.to_string());
        }
    }
    assert!(generic.is_empty(), "tools missing scene: {generic:?}");

    assert_eq!(
        ta_status_of_tool("mcp__github__create_pull_request".into(), "{}".into()).kind,
        "pull-request"
    );
    assert_eq!(
        ta_status_of_tool("mcp__github__list_issues".into(), "{}".into()).kind,
        "github"
    );
    assert_eq!(
        ta_status_of_tool("mcp__linear__list_issues".into(), "{}".into()).kind,
        "connector"
    );
    assert_eq!(
        ta_status_of_tool("mcp__vesper_secrets__http_request".into(), "{}".into()).kind,
        "secret"
    );
}

// MARK: - Target, Narration, Heading, Memory Diffs

#[test]
fn target_narration_heading_and_memory_diffs() {
    assert_eq!(
        ta_target_of_tool(
            "Bash".into(),
            json!({"command": "bash -lc 'make test'"}).to_string()
        )
        .as_deref(),
        Some("make test")
    );
    assert_eq!(
        ta_target_of_tool(
            "Read".into(),
            json!({"file_path": "/workspace/server/internal/runner/turn.go"}).to_string()
        )
        .as_deref(),
        Some("runner/turn.go")
    );
    assert_eq!(
        ta_target_of_tool(
            "WebFetch".into(),
            json!({"url": "https://docs.rs/uniffi/latest/uniffi/"}).to_string()
        )
        .as_deref(),
        Some("docs.rs/uniffi/latest/uniffi/")
    );
    assert_eq!(
        ta_target_of_tool(
            "run_subagents".into(),
            json!({"tasks": [{"a": 1}, {"b": 2}]}).to_string()
        )
        .as_deref(),
        Some("2 parallel workers")
    );

    let approach = ta_parse_narration("New approach: try SQLite WAL mode".into()).unwrap();
    assert_eq!(approach.tag, Some(TaIntentTag::Approach));
    assert_eq!(approach.text, "try SQLite WAL mode");

    let surprise = ta_parse_narration("Surprise: the test DB was empty".into()).unwrap();
    assert_eq!(surprise.tag, Some(TaIntentTag::Surprise));
    assert_eq!(surprise.text, "the test DB was empty");

    assert!(ta_parse_narration("```rust\nfn main() {}\n```".into()).is_none());

    assert_eq!(
        ta_thinking_heading("**Checking the `shell` parser:**\nmore text".into()).as_deref(),
        Some("Checking the shell parser")
    );
    assert_eq!(
        ta_thinking_heading(
            "## Step one\n### Checking https://example.com\n## Valid heading".into()
        )
        .as_deref(),
        Some("Valid heading")
    );

    let diffs = ta_extract_memory_diffs(vec![
        TaToolCall {
            key: 10,
            tool: "mcp__vesper__save_memory".into(),
            input_json: json!({"title": "Prefers Rust", "summary": "Uses cargo"}).to_string(),
            done: true,
            output: Some(json!({"id": "m1", "action": "created"}).to_string()),
            failed: false,
        },
        TaToolCall {
            key: 11,
            tool: "forget_memory".into(),
            input_json: json!({"id": "m2"}).to_string(),
            done: true,
            output: Some(json!({"forgotten": "m2", "title": "Old note"}).to_string()),
            failed: false,
        },
    ]);
    assert_eq!(diffs.len(), 2);
    assert_eq!(diffs[0].action, TaMemoryDiffAction::Created);
    assert_eq!(diffs[0].id, "mem:10:m1");
    assert_eq!(diffs[1].action, TaMemoryDiffAction::Forgotten);
    assert_eq!(diffs[1].title, "Old note");
}

// MARK: - Subagent Swimlanes

#[test]
fn subagent_swimlanes_worktree_and_conflicts() {
    let events = vec![
        ev(
            1,
            "lifecycle",
            "2026-11-29T06:01:00Z",
            json!({
                "subagent": true, "subagent_id": "sub-1", "subagent_type": "helper",
                "subagent_role": "Backend Builder", "state": "subagent_queued", "isolated": true
            }),
        ),
        ev(
            2,
            "lifecycle",
            "2026-11-29T06:01:01Z",
            json!({"subagent": true, "subagent_id": "sub-1", "state": "subagent_started"}),
        ),
        ev(
            3,
            "tool_call",
            "2026-11-29T06:01:05Z",
            json!({"subagent": true, "subagent_id": "sub-1", "tool": "Read", "input": {"file_path": "/workspace/a/b.go"}}),
        ),
        ev(
            4,
            "lifecycle",
            "2026-11-29T06:01:15Z",
            json!({
                "subagent": true, "subagent_id": "sub-1", "state": "subagent_finished",
                "status": "done", "merge_status": "conflict",
                "files_changed": 2, "lines_added": 18, "lines_removed": 4,
                "conflict_files": ["server/foo.go"]
            }),
        ),
    ];

    let act = ta_fold_turn_activity(
        events,
        Some("2026-11-29T06:00:59Z".into()),
        None,
        parse_rfc3339("2026-11-29T06:01:20Z").unwrap(),
    );
    assert_eq!(act.subagents.len(), 1);
    let lane = &act.subagents[0];
    assert_eq!(lane.id, "sub-1");
    assert_eq!(lane.role.as_deref(), Some("Backend Builder"));
    assert_eq!(lane.state, TaSubagentState::Done);
    assert!(lane.isolated);
    assert_eq!(lane.merge_status.as_deref(), Some("conflict"));
    assert_eq!(lane.files_changed, 2);
    assert_eq!(lane.lines_added, 18);
    assert_eq!(lane.lines_removed, 4);
    assert_eq!(lane.conflict_files, vec!["server/foo.go"]);
    assert_eq!(lane.tool_call_count, 1);
    assert_eq!(lane.duration_ms, Some(14_000));
}

// MARK: - Plans, Step Rails, Split-Phase Timing, Turn Windows

#[test]
fn card_status_follows_planning_step_once_thinking_resumes() {
    let since = "2026-12-04T10:00:00Z";
    let mut events = vec![
        ev(
            1,
            "tool_call",
            &at_s(2),
            json!({"id": "c1", "tool": "Bash", "input": {"command": "git ls-files | grep stream_store"}}),
        ),
        ev(
            2,
            "tool_result",
            &at_s(4),
            json!({"id": "c1", "output": "ok"}),
        ),
    ];

    // Inside the grace period with no thinking reported yet, the card still shows the tool.
    let just_done = ta_fold_turn_activity(
        events.clone(),
        Some(since.into()),
        None,
        parse_rfc3339(&at_s(5)).unwrap(),
    );
    assert_ne!(just_done.status.kind, "next-step");
    assert!(just_done.active_target.is_some());

    // Thinking without a heading opens the "Planning the next step" row; the card must agree
    // instead of naming the finished command.
    events.push(ev(
        3,
        "lifecycle",
        &at_s(5),
        json!({"state": "activity", "phase": "thinking"}),
    ));
    let live = ta_fold_turn_activity(
        events,
        Some(since.into()),
        None,
        parse_rfc3339(&at_s(6)).unwrap(),
    );
    assert_eq!(
        live.steps.last().map(|s| s.title.as_str()),
        Some("Planning the next step")
    );
    assert_eq!(live.status.kind, "next-step");
    assert_eq!(live.active_target, None);
}

#[test]
fn split_phase_timing_plans_and_turn_windows() {
    let since = "2026-12-04T10:00:00Z";
    // 0s..5s thinking (5s), 5s..15s tool (10s), 15s..20s thinking (5s), 20s..25s writing reply (5s)
    let events = vec![
        ev(
            1,
            "lifecycle",
            &at_s(2),
            json!({
                "state": "plan",
                "steps": [
                    {"id": "1", "title": "Inspect code", "status": "in_progress"},
                    {"id": "2", "title": "Run tests", "status": "pending"}
                ]
            }),
        ),
        ev(
            2,
            "message",
            &at_s(3),
            json!({"role": "assistant", "text": "Let me inspect the codebase."}),
        ),
        ev(
            3,
            "message",
            &at_s(4),
            json!({"role": "assistant", "text": "New approach: check Rust port directly"}),
        ),
        ev(
            4,
            "tool_call",
            &at_s(5),
            json!({"id": "c1", "tool": "Read", "input": {"file_path": "/workspace/rust/lib.rs"}}),
        ),
        ev(
            5,
            "tool_result",
            &at_s(15),
            json!({"id": "c1", "output": "ok"}),
        ),
        ev(
            6,
            "lifecycle",
            &at_s(20),
            json!({"state": "activity", "phase": "writing_reply"}),
        ),
    ];

    let finished = ta_fold_finished_turn(
        events.clone(),
        TaTurnOutcome::Done,
        Some(since.into()),
        None,
        Some(parse_rfc3339(&at_s(25)).unwrap()),
    );
    // 0..3s thinking (3s), 3..5s assistant msg -> writingReply, 5..15s tool, 15..20s thinking (5s) = 8s pure thinking
    assert_eq!(finished.duration_ms, Some(25_000));
    assert_eq!(finished.thinking_duration_ms, Some(8_000));
    assert_eq!(finished.steps.len(), 2);
    assert_eq!(finished.steps[0].title, "Inspect code");
    assert_eq!(finished.steps[0].state, TaStepState::Done);
    assert_eq!(
        finished.steps[0].intent.as_deref(),
        Some("check Rust port directly")
    );
    assert_eq!(finished.steps[0].tag, Some(TaIntentTag::Approach));

    let live = ta_fold_turn_activity(
        events,
        Some(since.into()),
        None,
        parse_rfc3339(&at_s(22)).unwrap(),
    );
    assert!(live.planned);
    assert_eq!(
        live.opening_line.as_deref(),
        Some("Let me inspect the codebase.")
    );
    assert_eq!(live.timing_phase, TaTurnTimingPhase::WritingReply);
    let progress = ta_plan_progress(live.steps.clone(), true).unwrap();
    assert_eq!(progress.total, 2);
    assert_eq!(
        progress.active_step.as_ref().map(|s| s.title.as_str()),
        Some("Inspect code")
    );

    // Turn windows & ended turns
    let msgs = vec![
        TaChatMessageInput {
            id: "u1".into(),
            role: "user".into(),
            created_at: at_s(0),
            run_id: Some("r1".into()),
            turn_seq: Some(1),
        },
        TaChatMessageInput {
            id: "u1-steer".into(),
            role: "user".into(),
            created_at: at_s(5),
            run_id: None,
            turn_seq: None,
        },
        TaChatMessageInput {
            id: "a1".into(),
            role: "assistant".into(),
            created_at: at_s(10),
            run_id: Some("r1".into()),
            turn_seq: Some(1),
        },
        TaChatMessageInput {
            id: "u2".into(),
            role: "user".into(),
            created_at: at_s(20),
            run_id: Some("r1".into()),
            turn_seq: Some(2),
        },
        TaChatMessageInput {
            id: "s2".into(),
            role: "system".into(),
            created_at: at_s(25),
            run_id: Some("r1".into()),
            turn_seq: Some(2),
        },
    ];
    let windows = ta_turn_windows(msgs.clone());
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].message_id, "a1");
    assert_eq!(windows[0].window.since.as_deref(), Some(at_s(0).as_str()));
    assert_eq!(windows[0].window.until.as_deref(), Some(at_s(20).as_str()));
    assert!(!windows[0].window.followup);

    let ended = ta_ended_turns(msgs.clone(), false);
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].message_id, "s2");
    assert_eq!(ended[0].ended.outcome, TaTurnOutcome::Failed);

    assert_eq!(
        ta_running_since(msgs[0..2].to_vec()).as_deref(),
        Some(at_s(0).as_str())
    );
    assert_eq!(
        ta_historical_run_ids(msgs, vec!["a1".into()], vec!["s2".into()]),
        vec!["r1"]
    );
}

#[test]
fn formatting_liveness_and_pr_gates_helpers() {
    assert_eq!(ta_format_span(42_000), "42s");
    assert_eq!(ta_format_span(134_000), "2m 14s");
    assert_eq!(ta_format_span(3_900_000), "1h 05m");

    assert_eq!(ta_reply_cost(None), None);
    assert_eq!(ta_reply_cost(Some(0.0)), None);
    assert_eq!(ta_reply_cost(Some(0.0005)).as_deref(), Some("< $0.001"));
    assert_eq!(ta_reply_cost(Some(0.042)).as_deref(), Some("$0.042"));
    assert_eq!(ta_reply_cost(Some(1.5)).as_deref(), Some("$1.50"));

    assert_eq!(
        ta_finished_summary(TaTurnOutcome::Done, 7, Some(134_000), Some(32_000)),
        "Worked for 2m 14s · Thought for 32s · 7 steps"
    );
    assert_eq!(
        ta_finished_summary(TaTurnOutcome::Stopped, 1, Some(500), None),
        "Stopped · 1 step"
    );

    assert_eq!(
        ta_long_turn_usage_refresh_delay_ms(Some(10_000), 25_000, 60_000),
        45_000
    );
    assert_eq!(
        ta_long_turn_usage_refresh_delay_ms(Some(10_000), 80_000, 60_000),
        0
    );

    let active = timing::evaluate_liveness(Some(100.0), 101.0, 90, 300).unwrap();
    assert_eq!(timing::liveness_badge_label(active), "Active · live");
    let amber = timing::evaluate_liveness(Some(100.0), 200.0, 90, 300).unwrap();
    assert_eq!(
        timing::liveness_badge_label(amber),
        "Quiet 1m 40s · still running"
    );
    let red = timing::evaluate_liveness(Some(100.0), 460.0, 90, 300).unwrap();
    assert_eq!(
        timing::liveness_badge_label(red),
        "Quiet 6m 00s · may be stuck"
    );

    assert_eq!(
        ta_compact_subcommand_name("Go server build".into()),
        "Go server"
    );
    let breakdown = fold::compact_subcommand_breakdown(&[
        TaPrGateSubcommand {
            id: "0:Go server build".into(),
            name: "Go server build".into(),
            command: None,
            status: TaPrGateCheckStatus::Passed,
            duration_ms: Some(8_000),
            progress_label: None,
            progress_done: None,
            progress_total: None,
            active_detail: None,
            outcome: Some("pass".into()),
            cause_code: None,
            retried: false,
        },
        TaPrGateSubcommand {
            id: "1:macOS Swift tests".into(),
            name: "macOS Swift tests".into(),
            command: None,
            status: TaPrGateCheckStatus::Passed,
            duration_ms: Some(48_000),
            progress_label: None,
            progress_done: None,
            progress_total: None,
            active_detail: None,
            outcome: Some("pass".into()),
            cause_code: None,
            retried: false,
        },
    ]);
    assert_eq!(breakdown.as_deref(), Some("Go server 8s · macOS Swift 48s"));
}

#[test]
fn check_receipts_only_report_results_within_the_selected_turn() {
    let events = [
        ev(
            1,
            "tool_call",
            &at_s(1),
            json!({"id":"a","tool":"Bash","input":{"command":"cargo test"}}),
        ),
        ev(
            2,
            "tool_result",
            &at_s(2),
            json!({"id":"a","is_error":true,"output":"failure"}),
        ),
        ev(
            3,
            "tool_call",
            &at_s(4),
            json!({"id":"a","tool":"exec_command","input":{"cmd":"swift test"}}),
        ),
        ev(
            4,
            "tool_call",
            &at_s(5),
            json!({"id":"b","tool":"Bash","input":{"command":"pwd"}}),
        ),
        ev(
            5,
            "tool_result",
            &at_s(7),
            json!({"id":"a","output":"passed"}),
        ),
    ];
    let checks = |start, end| {
        fold::fold_finished_turn(
            &events,
            TaTurnOutcome::Done,
            Some(&at_s(start)),
            Some(&at_s(end)),
            None,
        )
        .test_commands
    };
    let first = checks(0, 3);
    assert!(first[0].failed);
    assert_eq!(first[0].output.as_deref(), Some("failure"));
    let pending = checks(3, 6);
    assert_eq!(pending.len(), 1);
    assert!(!pending[0].done);
    assert!(pending[0].output.is_none());
    let second = checks(3, 8);
    assert!(second[0].done && !second[0].failed);
    assert_eq!(second[0].output.as_deref(), Some("passed"));
}

#[test]
fn every_streaming_fence_has_an_activity() {
    for kind in vesper_client_rich_blocks::streaming::rb_streaming_rich_fence_languages() {
        let status = super::events::status_of_tool("reply_block", &json!({"kind":kind}));
        assert_ne!(status.kind, "thinking", "missing activity for {kind}");
    }
}

#[test]
fn turn_tier_classifier_separates_pure_chat_grounded_and_real_work() {
    use super::events::{TaTurnTier, ta_classify_turn_tier};
    let classify = |tools: &[&str], subagents, failed, pivot| {
        ta_classify_turn_tier(
            tools.iter().map(|s| (*s).to_string()).collect(),
            subagents,
            failed,
            pivot,
        )
    };

    // Tier 0: zero tools or invisible housekeeping (including MCP-prefixed forms across harnesses).
    assert_eq!(classify(&[], false, false, false), TaTurnTier::PureChat);
    assert_eq!(
        classify(
            &[
                "mcp__vesper__set_chat_title",
                "read_memory",
                "save_memory",
                "recall_context",
                "search_tools",
            ],
            false,
            false,
            false,
        ),
        TaTurnTier::PureChat
    );

    // Tier 1: 1–2 quick read-only lookups attributed by the Sources pill.
    assert_eq!(
        classify(
            &["set_chat_title", "mcp__vesper__search_knowledge"],
            false,
            false,
            false,
        ),
        TaTurnTier::GroundedChat
    );
    assert_eq!(
        classify(&["search_knowledge", "read_page"], false, false, false),
        TaTurnTier::GroundedChat
    );

    // Tier 2: 3+ lookups, execution/repo tools, subagents, failures, or mid-turn pivots.
    assert_eq!(
        classify(
            &["search_knowledge", "read_page", "web_search"],
            false,
            false,
            false,
        ),
        TaTurnTier::RealWork
    );
    assert_eq!(
        classify(&["Bash"], false, false, false),
        TaTurnTier::RealWork
    );
    assert_eq!(
        classify(&["read_file"], false, false, false),
        TaTurnTier::RealWork
    );
    assert_eq!(
        classify(&["edit_file"], false, false, false),
        TaTurnTier::RealWork
    );
    assert_eq!(
        classify(&["read_page"], true, false, false),
        TaTurnTier::RealWork
    );
    assert_eq!(
        classify(&["read_page"], false, true, false),
        TaTurnTier::RealWork
    );
    assert_eq!(
        classify(&["read_page"], false, false, true),
        TaTurnTier::RealWork
    );
}

#[test]
fn checking_tool_and_tool_auto_approved_lifecycle_stay_calm() {
    let since = "2026-12-04T10:00:00Z";
    let during_check = vec![ev(
        1,
        "lifecycle",
        &at_s(1),
        json!({"state": "checking_tool", "tool": "Bash"}),
    )];
    let checking = ta_fold_turn_activity(
        during_check.clone(),
        Some(since.to_string()),
        None,
        parse_rfc3339(&at_s(2)).unwrap(),
    );
    assert_eq!(
        checking.active_phase,
        Some(TaActivePhase::Thinking {
            detail: Some("Checking Bash…".to_string()),
        })
    );
    assert_eq!(checking.tool_call_count, 0);
    assert!(
        checking
            .steps
            .iter()
            .all(|s| s.kind.as_deref() == Some("thinking"))
    );

    let mut after_allow = during_check;
    after_allow.push(ev(
        2,
        "lifecycle",
        &at_s(2),
        json!({
            "state": "tool_auto_approved",
            "tool": "Bash",
            "stage": "classifier",
            "reason": "Runs project unit tests.",
            "model": "claude-haiku-4-5"
        }),
    ));
    let allowed = ta_fold_turn_activity(
        after_allow,
        Some(since.to_string()),
        None,
        parse_rfc3339(&at_s(3)).unwrap(),
    );
    assert_eq!(
        allowed.active_phase,
        Some(TaActivePhase::Thinking { detail: None })
    );
    assert_eq!(allowed.tool_call_count, 0);
    assert!(
        allowed
            .steps
            .iter()
            .all(|s| s.kind.as_deref() == Some("thinking"))
    );
}
