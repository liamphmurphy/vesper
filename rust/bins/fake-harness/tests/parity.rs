//! Integration tests for `fake-harness`: exercises every mode and protocol
//! (Claude one-shot and stream-json session, Codex exec and app-server, agy
//! one-shot and ACP) against a recording MCP stub, asserting exit status,
//! JSONL stdout framing, interactive handshakes, and key protocol invariants.

#![recursion_limit = "256"]
// The harness asserts by panicking, like every test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use support::{Case, Proto, Step, check, check_err, codex_exec};

fn send(s: &str) -> Step {
    Step::Send(s.into())
}

fn wait(s: &str) -> Step {
    Step::WaitOut(s.into())
}

const GIT_REPO: &str = "git init -q -b main . && git config user.email t@example.com && git config user.name T && git commit -q --allow-empty -m init";

macro_rules! cases {
    () => {};
    (err $name:ident => $case:expr; $($rest:tt)*) => {
        #[test]
        fn $name() {
            check_err($case);
        }
        cases!($($rest)*);
    };
    ($name:ident => $case:expr; $($rest:tt)*) => {
        #[test]
        fn $name() {
            check($case);
        }
        cases!($($rest)*);
    };
}

const CLAUDE_SESSION: &[&str] = &[
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--mcp-config",
    "cfg.json",
];

fn claude_session(mode: &str) -> Case {
    let mut c = Case::claude(mode, "");
    c.args = CLAUDE_SESSION.iter().map(|s| s.to_string()).collect();
    c
}

fn user_line(text: &str) -> String {
    format!(r#"{{"type":"user","message":{{"role":"user","content":"{text}"}}}}"#)
}

fn codex_app_server(mode: &str) -> Case {
    Case::new(
        "codex",
        &[
            "app-server",
            "-c",
            "mcp_servers.vesper.url=\"{MCP}\"",
            "-c",
            "mcp_servers.vesper.bearer_token_env_var=VESPER_TOKEN",
            "-c",
            "mcp_servers.vesper.default_tools_approval_mode=approve",
        ],
    )
    .env("FAKE_HARNESS_MODE", mode)
    .env("VESPER_TOKEN", "tok")
    .env("VESPER_TICKET", "T-1")
}

/// The app-server handshake up to a started turn with `prompt`.
fn codex_turn(prompt: &str) -> Vec<Step> {
    vec![
        send(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"t"}}}"#,
        ),
        wait("fake-codex/1"),
        send(r#"{"jsonrpc":"2.0","method":"initialized"}"#),
        send(r#"{"jsonrpc":"2.0","id":"m","method":"model/list","params":{}}"#),
        send(r#"{"jsonrpc":"2.0","id":3,"method":"hooks/list","params":{}}"#),
        send(r#"{"jsonrpc":"2.0","id":4,"method":"account/rateLimits/read"}"#),
        wait("rateLimits"),
        send(
            r#"{"jsonrpc":"2.0","id":5,"method":"thread/start","params":{"model":"gpt-5-codex","cwd":"."}}"#,
        ),
        wait(r#""thread""#),
        send(&format!(
            r#"{{"jsonrpc":"2.0","id":6,"method":"turn/start","params":{{"effort":"high","input":[{{"type":"text","text":"{prompt}"}},{{"type":"localImage","path":"a.png"}}]}}}}"#
        )),
    ]
}

fn agy_acp(mode: &str) -> Case {
    Case::new("agy", &["acp", "--stdio"])
        .env("FAKE_HARNESS_MODE", mode)
        .env("VESPER_TICKET", "T-1")
        .env("AGY_TOKEN", "tok")
        .file(
            ".vesper-run/agy-config.json",
            r#"{"token_env":"AGY_TOKEN","mcp_servers":{"vesper":{"serverUrl":"{MCP}","headers":{"Authorization":"Bearer {{token}}"}}}}"#,
        )
}

/// The ACP handshake up to a prompt with `prompt` (and an inline image).
fn acp_turn(prompt: &str) -> Vec<Step> {
    vec![
        send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1}}"#),
        send(r#"{"jsonrpc":"2.0","id":2,"method":"authenticate","params":{}}"#),
        send(r#"{"jsonrpc":"2.0","id":3,"method":"session/new","params":{"cwd":"."}}"#),
        wait("sessionId"),
        send(
            r#"{"jsonrpc":"2.0","id":4,"method":"session/set_config_option","params":{"configId":"model","value":"gemini-x"}}"#,
        ),
        send(
            r#"{"jsonrpc":"2.0","id":5,"method":"session/set_config_option","params":{"configId":"thought_level","value":"high"}}"#,
        ),
        send(r#"{"jsonrpc":"2.0","id":6,"method":"something/else","params":{}}"#),
        send(&format!(
            r#"{{"jsonrpc":"2.0","id":7,"method":"session/prompt","params":{{"prompt":[{{"type":"text","text":"{prompt}"}},{{"type":"image","data":"aW1n"}}]}}}}"#
        )),
    ]
}

cases! {
    // ----- claude one-shot: every FAKE_HARNESS_MODE -----
    claude_approval => Case::claude("approval", "Fix the ledger");
    claude_default_mode => Case::claude("", "Fix the ledger");
    claude_approval_legacy_mcp_sse => Case::claude("approval", "Fix the ledger").mcp(Some(Proto::Legacy));
    claude_complete => Case::claude("complete", "Ship it");
    claude_complete_context_tokens => Case::claude("complete", "Ship it").env("FAKE_HARNESS_CONTEXT_TOKENS", "12345");
    claude_idle => Case::claude("idle", "Look around");
    err claude_crash => Case::claude("crash", "Crash please");
    claude_suggestions => Case::claude("suggestions", "Suggest").mcp(None);
    claude_chat => Case::claude("chat", "hello there").mcp(None);
    claude_chat_first_message_note => Case::claude("chat", "hi\n\n(Vesper: this is the first message of the chat)\nafter").mcp(None);
    claude_chat_stream_deltas => Case::claude("chat", "split these words up").env("FAKE_HARNESS_STREAM_DELTAS", "1").mcp(None);
    claude_chat_shell => Case::claude("chat", "sh: echo out; echo err >&2; exit 3\nignored").mcp(None);
    claude_chat_shell_latest => Case::claude("chat", "old\nNew message from the user (answer this one):\nsh: printf '<a&b>'").mcp(None);
    err claude_chat_quota => Case::claude("chat", "quota").mcp(None);
    claude_chat_resumed => {
        let mut c = Case::claude("chat", "again").mcp(None).env("FAKE_HARNESS_RESUME", "");
        c.args.extend(["--resume".into(), "sess-1".into(), "--model".into(), "opus".into(), "--effort".into(), "high".into()]);
        c
    };
    claude_chat_held => Case::claude("chat", "held").env("FAKE_HARNESS_HOLD", "{ROOT}/work/hold").setup("touch hold").mcp(None);
    claude_chat_log => Case::claude("chat", "Request: draw a fox\nline two").env("FAKE_HARNESS_LOG", "{ROOT}/work/log.jsonl").env("PWD", "/nonexistent").mcp(None);
    claude_chat_read => Case::claude("chat-read", "read art-1 intro").env("FAKE_HARNESS_OPENING", "Let me look.");
    claude_chat_read_plain => Case::claude("chat-read", "just chatting");
    claude_chat_read_outline => Case::claude("chat-read", "Draft slides from this outline:\n\n- Intro\n  - one\n  * two\n- Close\n\n(Vesper: notes)");
    claude_chat_read_setup => Case::claude("chat-read", "x\nNew message from the user (answer this one):\n(Vesper setup) Change the draft").env("FAKE_PERSONA_NAME", "Ada");
    claude_design_review_first => Case::claude("design-review", "Look at my design");
    claude_design_review_feedback => Case::claude("design-review", "Review of your design suggestion\n- too loud\n- `code`\n  - fine");
    claude_design_review_selection => Case::claude("design-review", "See `.vesper-run/context/c1.md`: canvas ref")
        .file(".vesper-run/context/c1.md", "# Canvas\n## Selected nodes\n- n_abc: text Title\n- n_def_1: shape Box\n");
    claude_chat_image => Case::claude("chat-image", "image: a red fox\n\n(Vesper: note)").env("FAKE_IMAGE_REFERENCES", "a.png,b.png");
    claude_chat_image_followup => Case::claude("chat-image", "(Vesper: this is an automatic follow-up) see `.vesper-run/attachments/generated/x.png` and `.vesper-run/attachments/generated/missing.png`")
        .file(".vesper-run/attachments/generated/x.png", "png");
    err claude_chat_image_followup_fails => Case::claude("chat-image", "(Vesper: this is an automatic follow-up)").env("FAKE_HARNESS_FAIL_FOLLOWUP", "1");
    err claude_chat_image_fail_after => Case::claude("chat-image", "image: x").env("FAKE_HARNESS_FAIL_AFTER_IMAGE", "1");
    claude_chat_image_persona => Case::claude("chat-image", "persona: Nova | a portrait\n\n(Vesper: x)");
    claude_chat_image_plain => Case::claude("chat-image", "hello");
    claude_chat_video_ok => Case::claude("chat-video", "video: Cat in rain\n\n(Vesper: x)");
    claude_chat_video_fail => Case::claude("chat-video", "video: Cat").env("FAKE_VIDEO_STEP", "fail");
    claude_chat_video_unfinished => Case::claude("chat-video", "video: Cat").env("FAKE_VIDEO_STEP", "unfinished");
    claude_chat_video_empty => Case::claude("chat-video", "video: Cat").env("FAKE_VIDEO_STEP", "empty");
    claude_chat_audio_ok => Case::claude("chat-audio", "audio: Tone");
    claude_chat_audio_ogg => Case::claude("chat-audio", "audio: Tone").env("FAKE_AUDIO_STEP", "ogg");
    claude_chat_audio_fail => Case::claude("chat-audio", "audio: Tone").env("FAKE_AUDIO_STEP", "fail");
    claude_chat_audio_unfinished => Case::claude("chat-audio", "audio: Tone").env("FAKE_AUDIO_STEP", "unfinished");
    claude_chat_audio_empty => Case::claude("chat-audio", "audio: Tone").env("FAKE_AUDIO_STEP", "empty");
    claude_workflow_image_step => Case::claude("workflow-image", "Generate the image with your image generation tool").env("FAKE_IMAGE_CONTENT", "map").setup("mkdir -p .vesper-run/outbox");
    claude_workflow_image_revised => Case::claude("workflow-image", "Generate the image with your image generation tool; asked for changes to the previous attempt").setup("mkdir -p .vesper-run/outbox");
    claude_workflow_image_moderation => Case::claude("workflow-image", "Generate the image with your image generation tool").env("FAKE_IMAGE_STEP", "moderation");
    claude_workflow_image_empty => Case::claude("workflow-image", "Generate the image with your image generation tool").env("FAKE_IMAGE_STEP", "empty");
    claude_workflow_check => Case::claude("workflow-image", "Check the map");
    claude_workflow_check_missing => Case::claude("workflow-image", "Check the map").env("FAKE_CHECK_VERDICT", "missing");
    claude_workflow_check_override => Case::claude("workflow-image", "Check the map").env("FAKE_CHECK_VERDICT", "pass");
    claude_gate_remediate_initial => Case::claude("chat-gate-remediate", "sh: echo ok").env("FAKE_HARNESS_PUSH_BRANCH", "feat/x");
    claude_gate_remediate_followup => Case::claude("chat-gate-remediate", "(Vesper: this is an automatic PR gate remediation follow-up)")
        .env("FAKE_HARNESS_REMEDIATE_SH", "echo fixed").env("FAKE_HARNESS_REMEDIATE_PUSH_BRANCH", "feat/x");
    claude_gate_remediate_followup_bare => Case::claude("chat-gate-remediate", "(Vesper: this is an automatic PR gate remediation follow-up)");
    claude_planning => Case::claude("planning", "Plan it");
    claude_subagent_default => Case::claude("subagent", "Go");
    claude_subagent_calls => Case::claude("subagent", "Go").env(
        "FAKE_SUBAGENT_CALLS",
        r#"[{"type":"helper","tier":"deep","role":"Fixer","reason":"why","prompt":"fix","isolated":false},null]"#,
    );
    claude_subagent_batch => Case::claude("subagent", "Go").env("FAKE_SUBAGENT_BATCH", "1")
        .env("FAKE_SUBAGENT_CALLS", r#"[{"type":"explorer","role":"A","prompt":"a"},{"type":"helper","role":"B","prompt":"b"}]"#);
    claude_subagent_parallel_one => Case::claude("subagent", "Go").env("FAKE_SUBAGENT_PARALLEL", "1");
    claude_subagent_hold_after => Case::claude("subagent", "Go").env("FAKE_SUBAGENT_HOLD_AFTER", "{ROOT}/work/after").setup("touch after");
    err claude_subagent_bad_syntax => Case::claude("subagent", "Go").env("FAKE_SUBAGENT_CALLS", "not json");
    err claude_subagent_bad_truncated => Case::claude("subagent", "Go").env("FAKE_SUBAGENT_CALLS", "[{\"type\":");
    claude_subagent_null => Case::claude("subagent", "Go").env("FAKE_SUBAGENT_CALLS", "null").env("VESPER_TICKET", "");
    claude_codegraph => Case::claude("codegraph", "Map it").env(
        "FAKE_CODEGRAPH_STEPS",
        r#"[{"tool":"write_file","path":"pkg/a.go","content":"package a\n"},{"tool":"codegraph_blast_radius","args":{"files":["pkg/a.go"],"depth":2.0}},{"tool":"no_structured"}]"#,
    );
    err claude_codegraph_write_fails => Case::claude("codegraph", "Map it").env("FAKE_CODEGRAPH_STEPS", r#"[{"tool":"write_file","path":"pkg","content":"x"}]"#).setup("mkdir pkg");
    err claude_tool_approval_live_ticket => Case::claude("tool-approval-live", "Approve");
    err claude_tool_approval_live_chat => Case::claude("tool-approval-live", "Approve").env("VESPER_TICKET", "").mcp(None);
    claude_policy_allow => Case::claude("policy", "Run tests")
        .file(".vesper-run/tool-policy.py", "import sys\nsys.stdin.read()\nprint('{\"decision\": \"allow\"}')\n");
    claude_policy_deny => Case::claude("policy", "Run tests")
        .file(".vesper-run/tool-policy.py", "import sys\nsys.stdin.read()\nprint('{\"permissionDecision\": \"deny\"}')\n");
    err claude_policy_hook_fails => Case::claude("policy", "Run tests").file(".vesper-run/tool-policy.py", "import sys\nsys.exit(4)\n");
    claude_resume_idle => {
        let mut c = Case::claude("approval", "Carry on").env("FAKE_HARNESS_RESUME", "idle");
        c.args.extend(["--resume".into(), "sess-1".into()]);
        c
    };
    err claude_resume_gone => {
        let mut c = Case::claude("approval", "Carry on").env("FAKE_HARNESS_RESUME", "gone");
        c.args.extend(["--resume".into(), "sess-1".into()]);
        c
    };
    claude_resumed_approved => {
        let mut c = Case::claude("approval", "Approved: db:migrate — a long reason that runs well past eighty bytes of text so it is cut\nsecond");
        c.args.extend(["--resume".into(), "sess-1".into()]);
        c
    };
    claude_resumed_denied => {
        let mut c = Case::claude("approval", "Denied by a person");
        c.args.extend(["--resume".into(), "sess-1".into()]);
        c
    };
    claude_rollover_brief => Case::claude("approval", "Your earlier session was closed to keep context small. Continue.");
    claude_delegate => Case::claude("delegate", "Do it");
    claude_delegate_resumed => {
        let mut c = Case::claude("delegate", "The sub agent reported back").setup("touch child.txt");
        c.args.extend(["--resume".into(), "sess-1".into()]);
        c
    };
    claude_delegate_contract => Case::claude("delegate_contract", "Do it");
    claude_delegate_contract_resumed => {
        let mut c = Case::claude("delegate_contract", "Automated checks: **FAILED**\nChanged outside the allowed paths:\n- child.txt\ntest passed.");
        c.args.extend(["--resume".into(), "sess-1".into()]);
        c
    };
    claude_delegate_script => Case::claude("delegate_script", "Do it")
        .env("FAKE_HARNESS_DELEGATIONS", r#"[{"task":"a"},{"task":"b","continue_run_id":"$1"},{"task":"c","continue_run_id":"$9"}]"#)
        .env("FAKE_HARNESS_PLAN", "Read|Write").env("FAKE_HARNESS_DIRTY", "1").setup("mkdir .vesper-run");
    claude_delegate_script_round2 => {
        let mut c = Case::claude("delegate_script", "They reported back")
            .env("FAKE_HARNESS_ROUND2", r#"[{"task":"again","continue_run_id":"$1"}]"#)
            .env("FAKE_HARNESS_ROUND2_COMMIT", "src/main.txt")
            .setup(GIT_REPO).setup("mkdir -p .vesper-run && echo run-1 > .vesper-run/children");
        c.args.extend(["--resume".into(), "sess-1".into()]);
        c
    };
    claude_delegate_script_state => {
        let mut c = Case::claude("delegate_script", "All done").setup(GIT_REPO).setup("echo x > tracked.txt && git add tracked.txt && git commit -q -m 'Add tracked' && echo y > untracked.txt");
        c.args.extend(["--resume".into(), "sess-1".into()]);
        c
    };
    claude_delegate_script_recheck_done => {
        let mut c = Case::claude("delegate_script", "## Review recheck passed").env("FAKE_HARNESS_RECHECK", "fix.txt");
        c.args.extend(["--resume".into(), "sess-1".into()]);
        c
    };
    claude_delegate_script_recheck_call => {
        let mut c = Case::claude("delegate_script", "Please call recheck_review now").env("FAKE_HARNESS_RECHECK", "fix.txt")
            .env("FAKE_HARNESS_RECHECK_DIRTY", "dirty.txt").setup(GIT_REPO).setup("mkdir -p .vesper-run && echo run-3 > .vesper-run/children");
        c.args.extend(["--resume".into(), "sess-1".into()]);
        c
    };
    claude_delegated_run => Case::claude("delegate", "Your delegated part of the work. FILE=docs/x.md please")
        .env("FAKE_HARNESS_CHILD_REPORT", "All good").env("FAKE_HARNESS_CHILD_REPRO", "go test ./x").env("FAKE_HARNESS_CHILD_COVERS_ALL", "1")
        .setup(GIT_REPO);
    claude_delegated_run_sync => Case::claude("delegate", "Your delegated part of the work. FILE=-").env("FAKE_HARNESS_SYNC", "{ROOT}/sync")
        .env("FAKE_HARNESS_SYNC_N", "0x1").setup("mkdir ../sync");
    claude_delegated_run_nothing => Case::claude("delegate", "Your delegated part of the work. FILE=-");
    claude_delegated_run_uncommitted => Case::claude("delegate", "Your delegated part of the work.").env("FAKE_HARNESS_CHILD_UNCOMMITTED", "1");
    err claude_delegated_run_git_fails => Case::claude("delegate", "Your delegated part of the work.");
    err claude_delegated_run_reject_resume => {
        let mut c = Case::claude("delegate", "Your delegated part of the work.").env("FAKE_HARNESS_REJECT_RESUME", "1");
        c.args.extend(["--resume".into(), "sess-1".into()]);
        c
    };
    claude_delegate_checked => Case::claude("delegate", "The server checked your work and found problems")
        .setup(GIT_REPO).setup("echo fix > fix.txt");
    claude_plan_rollover => Case::claude("plan_rollover", "Plan and go");
    err claude_quota => Case::claude("quota", "Work").env("FAKE_HARNESS_QUOTA_SLEEP", "10ms").env("FAKE_HARNESS_QUOTA_MESSAGE", "Limit reached; resets 9pm");
    err claude_quota_resumed => {
        let mut c = Case::claude("quota", "Work");
        c.args.extend(["--resume".into(), "sess-1".into()]);
        c
    };
    err claude_slow_sigint => Case::claude("slow", "Take your time").steps(vec![
        wait(r#""tool_use_id":"toolu_01""#),
        Step::Sleep(300),
        Step::Signal(libc::SIGINT),
    ]);
    err claude_no_mcp_config => Case::claude("complete", "x").file("cfg.json", r#"{"mcpServers":{"other":{"url":"http://x"}}}"#);
    err claude_bad_mcp_config => Case::claude("complete", "x").file("cfg.json", r#"{"mcpServers":{"vesper":{"url":5}}}"#);
    err claude_mcp_unreachable => Case::claude("complete", "x").file("cfg.json", r#"{"mcpServers":{"vesper":{"url":"http://127.0.0.1:1/mcp"}}}"#);
    err claude_delegated_run_linger => Case::claude("delegate", "Your delegated part of the work. FILE=-x").env("FAKE_HARNESS_LINGER", "{ROOT}/work/linger")
        .env("FAKE_HARNESS_HOLD", "{ROOT}/work/hold").setup("touch linger hold").setup(GIT_REPO);
    claude_delegate_script_parent_hold => Case::claude("delegate_script", "Do it").env("FAKE_HARNESS_PARENT_HOLD", "{ROOT}/work/ph").setup("touch ph");
    claude_lazyagents_server => Case::claude("complete", "x").file("cfg.json", r#"{"mcpServers":{"lazyagents":{"url":"{MCP}","headers":{"Authorization":"Bearer old"}}}}"#);
    claude_subagent_job => Case::claude("approval", "REPORT_MODEL please").env("VESPER_SUBAGENT_JOB_ID", "job-1").mcp(None);
    claude_subagent_job_try_write => Case::claude("approval", "TRY_WRITE").env("VESPER_SUBAGENT_JOB_ID", "job-1").mcp(None);
    claude_subagent_job_write_file => Case::claude("approval", "WRITE_FILE: sub/out.txt:line1\\nline2\nrest").env("VESPER_SUBAGENT_JOB_ID", "job-1").mcp(None);
    claude_subagent_job_hold => Case::claude("approval", "wait HOLD={ROOT}/work/h/hold now").env("VESPER_SUBAGENT_JOB_ID", "job-1")
        .setup("mkdir h && touch h/hold").mcp(None);
    claude_control_only => Case::new("claude", &["-p", "--input-format", "stream-json", "--output-format", "stream-json"]).mcp(None).steps(vec![
        send(r#"{"type":"control_request","request_id":"m1","request":{"subtype":"initialize"}}"#),
        send(r#"{"type":"control_request","request_id":"usage"}"#),
        send(r#"{"type":"control_request","request_id":5}"#),
        send("not json"),
    ]);

    // ----- claude persistent session (stream-json stdin) -----
    claude_session_steer => claude_session("steer-live").steps(vec![
        send(r#"{"type":"control_request","request_id":"init","request":{"subtype":"initialize","hooks":{}}}"#),
        wait(r#""request_id":"init""#),
        send(&user_line("Start the work")),
        wait("Starting live work."),
        send(&user_line("Actually go left")),
        wait("steered:"),
        Step::Close,
    ]);
    claude_session_two_turns_complete => claude_session("complete").steps(vec![
        send(&user_line("First turn")),
        wait(r#""type":"result""#),
        send(&user_line("Second message")),
        Step::Close,
    ]);
    claude_session_policy => claude_session("tool-approval-live").env("VESPER_TICKET", "").mcp(None).steps(vec![
        send(&user_line("Approve it")),
        wait(r#""request_id":"policy_1""#),
        send(r#"{"type":"control_response","response":{"subtype":"success","request_id":"policy_1","response":{"hookSpecificOutput":{"permissionDecision":"allow"}}}}"#),
        wait("tool_allowed"),
        Step::Close,
    ]);
    err claude_session_interrupt => claude_session("slow").steps(vec![
        send(&user_line("Slowly")),
        wait(r#""tool_use_id":"toolu_01""#),
        send(r#"{"type":"control_request","request_id":"int","request":{"subtype":"interrupt"}}"#),
    ]);
    claude_session_inline_image => claude_session("workflow-image").env("FAKE_HARNESS_LOG", "{ROOT}/work/log.jsonl").steps(vec![
        send(r#"{"type":"user","message":{"content":[{"type":"image","source":{"type":"base64","data":"YmFk"}},{"type":"text","text":"Check this"}]}}"#),
        wait(r#""type":"result""#),
        Step::Close,
    ]);
    err claude_session_resume_gone => {
        let mut c = claude_session("complete").env("FAKE_HARNESS_RESUME", "gone");
        c.args.extend(["--resume".into(), "sess-1".into()]);
        c
    };

    // ----- codex exec -----
    codex_complete => Case::codex("complete", "Ship it");
    codex_approval => Case::codex("approval", "Fix it");
    codex_approval_legacy_mcp => Case::codex("approval", "Fix it").mcp(Some(Proto::Legacy));
    codex_chat_read => Case::codex("chat-read", "read art-2");
    codex_chat => Case::codex("chat", "hi").mcp(None);
    codex_resume => Case::new("codex", &codex_exec(&["--add-dir", "/tmp", "resume", "sess-9"], "Approved: go"))
        .env("FAKE_HARNESS_MODE", "approval").env("VESPER_TICKET", "T-1").env("VESPER_TOKEN", "tok");
    err codex_approval_never => {
        let mut c = Case::codex("complete", "x");
        c.args = c.args.into_iter().map(|a| a.replace("\"approve\"", "never")).collect();
        c
    };
    err codex_quota => Case::codex("quota", "Work");
    err codex_quota_forced => Case::codex("quota", "Work").env("FAKE_HARNESS_CODEX_QUOTA", "1");
    codex_subagent_job => Case::codex("approval", "subtask").env("VESPER_SUBAGENT_JOB_ID", "job-2").mcp(None);
    codex_image_ok => Case::codex("chat-image", "Generate exactly one image of a fox").mcp(None);
    codex_image_empty => Case::codex("chat-image", "Generate exactly one image").env("FAKE_IMAGE_STEP", "empty").mcp(None);
    err codex_image_fail => Case::codex("chat-image", "Generate exactly one image").env("FAKE_IMAGE_STEP", "fail").mcp(None);
    codex_image_moderation => Case::codex("chat-image", "Generate exactly one image").env("FAKE_IMAGE_STEP", "moderation").mcp(None);
    codex_image_saved => Case::codex("chat-image", "Generate exactly one image").env("FAKE_IMAGE_STEP", "saved").mcp(None);
    codex_image_saved_copied => Case::codex("chat-image", "Generate exactly one image").env("FAKE_IMAGE_STEP", "saved-copied")
        .env("CODEX_HOME", "{ROOT}/home/codex-home").mcp(None);
    codex_workflow_check_images => {
        let mut c = Case::codex("workflow-image", "Check the map").file("a.png", "good").file("b.png", "bad")
            .env("FAKE_HARNESS_LOG", "{ROOT}/work/log.jsonl");
        c.args.splice(1..1, ["--image".to_string(), "a.png,{ROOT}/work/b.png,/etc/hostname-missing".to_string()]);
        c
    };

    // ----- agy -----
    agy_complete => Case::agy("complete", "Ship it");
    agy_approval => Case::agy("approval", "Fix it");
    agy_chat => Case::agy("chat", "hello").mcp(None).env("FAKE_HARNESS_LOG", "{ROOT}/work/log.jsonl");
    err agy_crash => Case::agy("crash", "x");
    agy_models => Case::new("agy", &["models"]).mcp(None);
    agy_usage => Case::new("agy", &["-p", "/usage"]).mcp(None);
    agy_resume_idle => {
        let mut c = Case::agy("approval", "Carry on").env("FAKE_HARNESS_RESUME", "idle");
        c.args.extend(["--conversation".into(), "conv-1".into()]);
        c
    };
    agy_image_ok => Case::agy("chat-image", "Generate exactly one image").mcp(None);
    agy_image_moderation => Case::agy("chat-image", "Generate exactly one image").env("FAKE_IMAGE_STEP", "moderation").mcp(None);
    err agy_image_fail => Case::agy("chat-image", "Generate exactly one image").env("FAKE_IMAGE_STEP", "fail").mcp(None);
    agy_workflow_image => Case::agy("workflow-image", "Generate the image with your image generation tool").env("FAKE_IMAGE_CONTENT", "m");
    agy_subagent_job => Case::agy("approval", "sub").env("VESPER_SUBAGENT_JOB_ID", "job-3").mcp(None);
    err agy_no_config => Case::agy("complete", "x").file(".vesper-run/agy-config.json", "{");

    // ----- codex app-server -----
    codex_app_server_steer => codex_app_server("steer-live").steps({
        let mut s = codex_turn("Do the thing");
        s.extend([
            wait("Starting live work."),
            send(r#"{"jsonrpc":"2.0","id":7,"method":"turn/steer","params":{"input":[{"type":"text","text":"left"},{"type":"text","text":"now"}]}}"#),
            wait("turn/completed"),
            Step::Close,
        ]);
        s
    });
    codex_app_server_reject_steer => codex_app_server("steer-live").env("FAKE_HARNESS_REJECT_STEER", "1").steps({
        let mut s = codex_turn("Do the thing");
        s.extend([
            wait("Starting live work."),
            send(r#"{"jsonrpc":"2.0","id":7,"method":"turn/steer","params":{"input":[{"type":"text","text":"left"}]}}"#),
            send(r#"{"jsonrpc":"2.0","id":8,"method":"turn/interrupt","params":{}}"#),
            wait("turn/completed"),
            Step::Close,
        ]);
        s
    });
    codex_app_server_complete => codex_app_server("complete").steps({
        let mut s = codex_turn("Ship it");
        s.extend([wait("turn/completed"), Step::Close]);
        s
    });
    codex_app_server_policy => codex_app_server("approval").env("VESPER_SUBAGENT_JOB_ID", "job-4").mcp(None).steps({
        let mut s = codex_turn("TRY_WRITE");
        s.extend([
            wait(r#""id":"policy_1""#),
            send(r#"{"jsonrpc":"2.0","id":"policy_1","result":{"decision":"accept"}}"#),
            wait(r#""id":"policy_2""#),
            send(r#"{"jsonrpc":"2.0","id":"policy_2","result":{"decision":"decline"}}"#),
            wait("turn/completed"),
            Step::Close,
        ]);
        s
    });
    err codex_app_server_interrupt => codex_app_server("slow").steps({
        let mut s = codex_turn("Slowly");
        s.extend([wait(r#""status":"completed","tool":"claim_ticket""#), send(r#"{"jsonrpc":"2.0","id":9,"method":"turn/interrupt"}"#)]);
        s
    });
    codex_app_server_resume_gone => codex_app_server("complete").env("FAKE_HARNESS_RESUME", "gone").steps(vec![
        send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#),
        send(r#"{"jsonrpc":"2.0","id":2,"method":"thread/resume","params":{"threadId":"t-1"}}"#),
        wait("No conversation found"),
        Step::Close,
    ]);
    codex_app_server_discovery_only => codex_app_server("complete").mcp(None).steps(vec![
        send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#),
        send(r#"{"jsonrpc":"2.0","id":2,"method":"model/list","params":{}}"#),
        send(r#"{"jsonrpc":"2.0","id":null,"method":"unknown"}"#),
        send(r#"{"jsonrpc":"2.0","id":3,"method":"unknown"}"#),
        Step::Close,
    ]);

    // ----- agy ACP -----
    agy_acp_chat_read => agy_acp("chat-read").env("FAKE_HARNESS_LOG", "{ROOT}/work/log.jsonl").steps({
        let mut s = acp_turn("read art-9");
        s.extend([wait("stopReason"), Step::Close]);
        s
    });
    agy_acp_complete => agy_acp("complete").steps({
        let mut s = acp_turn("Ship it");
        s.extend([wait("stopReason"), Step::Close]);
        s
    });
    err agy_acp_crash => agy_acp("crash").steps(acp_turn("x"));
    agy_acp_null_prompt_id => agy_acp("chat-read").steps(vec![
        send(r#"{"jsonrpc":"2.0","id":1,"method":"session/new","params":{}}"#),
        wait("sessionId"),
        send(r#"{"jsonrpc":"2.0","id":null,"method":"session/prompt","params":{"prompt":[{"type":"text","text":"hi"}]}}"#),
        wait("stopReason"),
        Step::Close,
    ]);
    agy_acp_policy => agy_acp("approval").env("VESPER_SUBAGENT_JOB_ID", "job-5").mcp(None).steps({
        let mut s = acp_turn("DO_WRITE");
        s.extend([
            wait(r#""id":"policy_1""#),
            send(r#"{"jsonrpc":"2.0","id":"policy_1","result":{"outcome":{"outcome":"selected","optionId":"allow"}}}"#),
            wait("stopReason"),
            Step::Close,
        ]);
        s
    });
    agy_acp_workflow_image => agy_acp("workflow-image").env("FAKE_IMAGE_CONTENT", "m").steps({
        let mut s = acp_turn("Generate the image with your image generation tool");
        s.extend([wait("stopReason"), Step::Close]);
        s
    });
    err agy_acp_cancel => agy_acp("slow").steps({
        let mut s = acp_turn("Slowly");
        s.extend([wait(r#""sessionUpdate":"usage_update""#), send(r#"{"jsonrpc":"2.0","method":"session/cancel","params":{}}"#)]);
        s
    });
    agy_acp_load_gone => agy_acp("complete").env("FAKE_HARNESS_RESUME", "gone").steps(vec![
        send(r#"{"jsonrpc":"2.0","id":1,"method":"session/load","params":{"sessionId":"s-1"}}"#),
        wait("No conversation found"),
        Step::Close,
    ]);
}

#[test]
fn protocol_invariants_claude_approval_and_mcp() {
    let out = check(Case::claude("approval", "Fix the ledger"));
    assert!(out.stdout.contains(r#""type":"result""#));
    assert!(
        out.requests
            .iter()
            .any(|r| r.body.contains("request_approval")),
        "expected request_approval MCP call, got: {:?}",
        out.requests
    );
}

#[test]
fn protocol_invariants_claude_log_file_written() {
    let out = check(
        Case::claude("chat", "Request: draw a fox\nline two")
            .env("FAKE_HARNESS_LOG", "{ROOT}/work/log.jsonl")
            .mcp(None),
    );
    assert!(
        out.files.contains_key("work/log.jsonl"),
        "expected work/log.jsonl to be written"
    );
}

#[test]
fn protocol_invariants_agy_models_and_usage() {
    let models = check(Case::new("agy", &["models"]).mcp(None));
    assert!(!models.stdout.trim().is_empty());
    let usage = check(Case::new("agy", &["-p", "/usage"]).mcp(None));
    assert!(!usage.stdout.trim().is_empty());
}

#[test]
fn protocol_invariants_session_dir_enforces_local_node_sessions() {
    // A fresh turn records its session ID in FAKE_HARNESS_SESSION_DIR.
    let fresh = check(
        Case::claude("chat", "hello")
            .env("FAKE_HARNESS_SESSION_DIR", "{ROOT}/work/sessions")
            .mcp(None),
    );
    assert!(
        fresh.files.keys().any(|p| p.starts_with("work/sessions/")),
        "expected session file under work/sessions/, got: {:?}",
        fresh.files.keys().collect::<Vec<_>>()
    );

    // Resuming an unknown session ID on a node without that session file fails.
    let mut missing = Case::claude("chat", "follow up")
        .env("FAKE_HARNESS_SESSION_DIR", "{ROOT}/work/sessions")
        .mcp(None);
    missing
        .args
        .extend(["--resume".into(), "sess-other-node".into()]);
    let err = check_err(missing);
    assert!(
        err.stderr
            .contains("No conversation found with session ID: sess-other-node"),
        "expected missing session stderr, got: {}",
        err.stderr
    );

    // Resuming a session ID present in FAKE_HARNESS_SESSION_DIR succeeds.
    let mut present = Case::claude("chat", "follow up")
        .env("FAKE_HARNESS_SESSION_DIR", "{ROOT}/work/sessions")
        .file("sessions/sess-local-node", "")
        .mcp(None);
    present
        .args
        .extend(["--resume".into(), "sess-local-node".into()]);
    let ok = check(present);
    assert!(
        ok.stdout.contains("resumed=true, session=sess-local-node"),
        "expected warm resume output, got: {}",
        ok.stdout
    );
}
