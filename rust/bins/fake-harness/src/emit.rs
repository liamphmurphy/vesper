//! What the fake prints: Claude stream-json lines, translated on the fly to
//! Codex JSONL, the codex app-server's JSON-RPC notifications, agy's
//! stream-json or agy's ACP updates (Go's `emit`, `translateToAgy`,
//! `emitCodexAppServer` and `emitAgyACP`).

use crate::gocompat::{env, sscan_int, write_file};
use crate::gojson::{J, marshal, obj, parse};
use crate::out::{Proto, State, state, write_json};

/// `contextTokenCount()`.
pub fn context_tokens() -> i64 {
    let v = env("FAKE_HARNESS_CONTEXT_TOKENS");
    if v.is_empty() {
        return 2000;
    }
    sscan_int(&v).unwrap_or(2000)
}

fn context_usage() -> J {
    let n = context_tokens();
    let cached = n * 9 / 10;
    obj([
        ("input_tokens", J::Int(n - cached)),
        ("cache_read_input_tokens", J::Int(cached)),
        ("cache_creation_input_tokens", J::Int(0)),
        ("output_tokens", J::Int(1)),
    ])
}

/// `emit(v)`.
pub fn emit(v: J) {
    let mut st = state();
    emit_locked(&mut st, v);
}

/// `emit(v)` under an already held state lock.
pub fn emit_locked(st: &mut State, mut v: J) {
    match st.proto {
        Proto::CodexServer => return emit_codex_app_server(st, &v),
        Proto::AgyAcp => return emit_agy_acp(st, &v),
        _ => {}
    }
    if st.agy {
        translate_to_agy(st, &v);
        return;
    }
    if !st.codex {
        v.set("session_id", J::Str(st.session.clone()));
        let assistant = v.get("type").and_then(J::as_str) == Some("assistant");
        if assistant
            && let Some(J::Obj(m)) = v.get("message")
            && m.iter()
                .rev()
                .find(|(k, _)| k == "usage")
                .is_none_or(|(_, u)| *u == J::Null)
        {
            let mut m = J::Obj(m.clone());
            m.set("usage", context_usage());
            v.set("message", m);
        }
    }
    write_json(&v);
}

/// `item(event, it)`.
pub fn item_locked(st: &mut State, event: &str, it: J) {
    emit_locked(st, obj([("type", event.into()), ("item", it)]));
}

/// `text(s)`.
pub fn text(s: &str) {
    let mut st = state();
    if st.codex {
        st.items += 1;
        let id = format!("item_{}", st.items);
        item_locked(
            &mut st,
            "item.completed",
            obj([
                ("id", id.into()),
                ("type", "agent_message".into()),
                ("text", s.into()),
            ]),
        );
        return;
    }
    if env("FAKE_HARNESS_STREAM_DELTAS") == "1"
        && !st.agy
        && matches!(st.proto, Proto::Legacy | Proto::ClaudeSession)
    {
        for w in s.split_inclusive(' ') {
            emit_locked(
                &mut st,
                obj([
                    ("type", "stream_event".into()),
                    (
                        "event",
                        obj([
                            ("type", "content_block_delta".into()),
                            ("index", J::Int(0)),
                            (
                                "delta",
                                obj([("type", "text_delta".into()), ("text", w.into())]),
                            ),
                        ]),
                    ),
                ]),
            );
        }
    }
    emit_locked(
        &mut st,
        assistant(vec![obj([("type", "text".into()), ("text", s.into())])]),
    );
}

/// An assistant message with `content`.
pub fn assistant(content: Vec<J>) -> J {
    obj([
        ("type", "assistant".into()),
        (
            "message",
            obj([("role", "assistant".into()), ("content", J::Arr(content))]),
        ),
    ])
}

/// A user message with `content`.
pub fn user(content: Vec<J>) -> J {
    obj([
        ("type", "user".into()),
        (
            "message",
            obj([("role", "user".into()), ("content", J::Arr(content))]),
        ),
    ])
}

/// Reads a usage counts file (`map[string]int`).
fn read_counts(path: &str) -> Vec<(String, i64)> {
    let raw = std::fs::read(path).unwrap_or_default();
    match parse(&raw, false) {
        Ok(J::Obj(kv)) => {
            let mut out: Vec<(String, i64)> = Vec::new();
            for (k, v) in kv {
                let n = match v {
                    J::Float(f) if f.fract() == 0.0 => f as i64,
                    _ => 0,
                };
                out.retain(|(kk, _)| *kk != k);
                out.push((k, n));
            }
            out
        }
        _ => Vec::new(),
    }
}

/// Bumps this session's turn count in `path` and returns it.
fn bump_count(path: &str, session: &str) -> i64 {
    let mut counts = read_counts(path);
    let n = counts
        .iter()
        .find(|(k, _)| k == session)
        .map_or(0, |(_, n)| *n)
        + 1;
    counts.retain(|(k, _)| k != session);
    counts.push((session.to_string(), n));
    let m = J::Obj(counts.into_iter().map(|(k, n)| (k, J::Int(n))).collect());
    let _ = write_file(path, marshal(&m).as_bytes(), 0o600);
    n
}

/// `result(isError, msg)`.
pub fn result(is_error: bool, msg: &str) {
    let mut st = state();
    let subagent = !env("VESPER_SUBAGENT_JOB_ID").is_empty();
    if st.codex {
        if is_error {
            emit_locked(
                &mut st,
                obj([
                    ("type", "turn.failed".into()),
                    ("error", obj([("message", msg.into())])),
                ]),
            );
            return;
        }
        let count = if subagent {
            1
        } else {
            bump_count(".vesper-run/fake-codex-usage.json", &st.session.clone())
        };
        emit_locked(
            &mut st,
            obj([
                ("type", "turn.completed".into()),
                (
                    "usage",
                    obj([
                        ("input_tokens", J::Int(1000 * count)),
                        ("cached_input_tokens", J::Int(500 * count)),
                        ("output_tokens", J::Int(200 * count)),
                    ]),
                ),
            ]),
        );
        return;
    }
    // Like the real CLI: tokens are this process's, total_cost_usd is the session's so far.
    let count = if subagent {
        1
    } else {
        bump_count(".vesper-run/fake-claude-usage.json", &st.session.clone())
    };
    emit_locked(
        &mut st,
        obj([
            ("type", "result".into()),
            ("subtype", "success".into()),
            ("is_error", J::Bool(is_error)),
            ("result", msg.into()),
            ("num_turns", J::Int(3)),
            ("total_cost_usd", J::Float(0.0125 * count as f64)),
            (
                "usage",
                obj([
                    ("input_tokens", J::Int(1000)),
                    ("output_tokens", J::Int(200)),
                    ("cache_read_input_tokens", J::Int(500)),
                ]),
            ),
        ]),
    );
}

// ---------------------------------------------------------------------------
// agy stream-json.

/// `agyLine(event, payload)`.
pub fn agy_line(st: &State, event: &str, payload: J) {
    let mut line = obj([("event", event.into())]);
    line.set(event, payload);
    if event == "init" {
        // agy 1.5.8 puts it beside init.
        line.set("conversation_id", J::Str(st.session.clone()));
    }
    write_json(&line);
}

/// `agyStepUpdate(state, typ, extra)`.
pub fn agy_step_update(st: &State, state_name: &str, typ: &str, extra: Vec<(&str, J)>) {
    let mut s = obj([
        ("conversation_id", J::Str(st.session.clone())),
        ("step_index", J::Int(st.agy_step)),
        ("state", state_name.into()),
        ("step_type", typ.into()),
    ]);
    for (k, v) in extra {
        s.set(k, v);
    }
    agy_line(st, "step_update", s);
}

/// `agyCall(name, input)`: every MCP tool goes through call_mcp_tool.
fn agy_call(name: &str, input: J) -> (String, J) {
    if let Some(rest) = name.strip_prefix("mcp__vesper__") {
        return (
            "call_mcp_tool".into(),
            obj([
                ("ServerName", "vesper".into()),
                ("ToolName", rest.into()),
                ("Arguments", input),
            ]),
        );
    }
    (name.to_string(), input)
}

fn blocks(v: &J) -> Vec<J> {
    v.get("message")
        .and_then(|m| m.get("content"))
        .and_then(J::as_arr)
        .cloned()
        .unwrap_or_default()
}

fn translate_to_agy(st: &mut State, v: &J) {
    match v.get("type").and_then(J::as_str) {
        Some("system") => {
            let payload = obj([
                ("cwd", ".".into()),
                ("tools", J::Arr(Vec::new())),
                ("permission_mode", "request-review".into()),
                ("model", "fake".into()),
            ]);
            agy_line(st, "init", payload);
        }
        Some("assistant") => {
            for b in blocks(v) {
                match b.get("type").and_then(J::as_str) {
                    Some("text") => {
                        st.agy_step += 1;
                        agy_step_update(
                            st,
                            "DONE",
                            "agent_response",
                            vec![("text_delta", b.at("text"))],
                        );
                    }
                    Some("tool_use") => {
                        st.agy_step += 1;
                        let id = b.str_at("id");
                        st.agy_tools.insert(id, st.agy_step);
                        let (name, params) = agy_call(&b.str_at("name"), b.at("input"));
                        let info = obj([("name", J::Str(name.clone())), ("parameters", params)]);
                        agy_step_update(
                            st,
                            "ACTIVE",
                            "tool",
                            vec![("tool_name", J::Str(name)), ("tool_info", info)],
                        );
                    }
                    _ => {}
                }
            }
        }
        Some("user") => {
            for b in blocks(v) {
                let Some(&idx) = st.agy_tools.get(&b.str_at("tool_use_id")) else {
                    continue;
                };
                let (info, state_name) = if b.get("is_error").and_then(J::as_bool) == Some(true) {
                    (
                        obj([(
                            "error",
                            obj([("type", "TOOL_ERROR".into()), ("message", b.at("content"))]),
                        )]),
                        "ERROR",
                    )
                } else {
                    (obj([("output", b.at("content"))]), "DONE")
                };
                let s = obj([
                    ("conversation_id", J::Str(st.session.clone())),
                    ("step_index", J::Int(idx)),
                    ("state", state_name.into()),
                    ("step_type", "tool".into()),
                    ("tool_info", info),
                ]);
                agy_line(st, "step_update", s);
            }
        }
        Some("result") => {
            let mut envl = obj([
                ("conversation_id", J::Str(st.session.clone())),
                ("status", "SUCCESS".into()),
                ("response", v.at("result")),
                ("num_turns", J::Int(1)),
            ]);
            if v.get("is_error").and_then(J::as_bool) == Some(true) {
                envl.set("status", "ERROR".into());
                envl.set("error", v.at("result"));
                envl.remove("response");
            }
            if let Some(u) = v.get("usage").filter(|u| u.is_obj()) {
                // agy reports usage per request on its agent_response steps (and a
                // conversation total on result); one closing step carries it here.
                let usage = obj([
                    ("input_tokens", u.at("input_tokens")),
                    ("output_tokens", u.at("output_tokens")),
                    ("cache_read_tokens", u.at("cache_read_input_tokens")),
                ]);
                st.agy_step += 1;
                agy_step_update(st, "DONE", "agent_response", vec![("usage", usage.clone())]);
                envl.set("usage", usage);
            }
            agy_line(st, "result", envl);
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// codex app-server.

fn rpc_note(method: &str, params: J) -> J {
    obj([
        ("jsonrpc", "2.0".into()),
        ("method", method.into()),
        ("params", params),
    ])
}

fn codex_token_usage(st: &State, count: i64) {
    let ctx = context_tokens();
    write_json(&rpc_note(
        "thread/tokenUsage/updated",
        obj([
            ("threadId", J::Str(st.session.clone())),
            ("turnId", crate::sessions::CODEX_TURN_ID.into()),
            (
                "tokenUsage",
                obj([
                    (
                        "last",
                        obj([
                            ("inputTokens", J::Int(ctx)),
                            ("cachedInputTokens", J::Int(ctx * 9 / 10)),
                            ("outputTokens", J::Int(1)),
                            ("reasoningOutputTokens", J::Int(0)),
                            ("totalTokens", J::Int(ctx + 1)),
                        ]),
                    ),
                    (
                        "total",
                        obj([
                            ("inputTokens", J::Int(1000 * count)),
                            ("cachedInputTokens", J::Int(500 * count)),
                            ("outputTokens", J::Int(200 * count)),
                            ("reasoningOutputTokens", J::Int(0)),
                            ("totalTokens", J::Int(1200 * count)),
                        ]),
                    ),
                ]),
            ),
        ]),
    ));
}

/// `codexSessionCountPeek()`.
fn codex_count_peek(session: &str) -> i64 {
    if !env("VESPER_SUBAGENT_JOB_ID").is_empty() {
        return 1;
    }
    read_counts(".vesper-run/fake-codex-usage.json")
        .into_iter()
        .find(|(k, _)| k == session)
        .map_or(0, |(_, n)| n)
}

fn emit_codex_app_server(st: &mut State, v: &J) {
    let typ = v.get("type").and_then(J::as_str).unwrap_or_default();
    match typ {
        "item.started" | "item.completed" => {
            let it = v.at("item");
            let method = if typ == "item.started" {
                "item/started"
            } else {
                "item/completed"
            };
            match it.get("type").and_then(J::as_str) {
                Some("agent_message") => {
                    let item = obj([
                        ("id", it.at("id")),
                        ("type", "agentMessage".into()),
                        ("text", it.at("text")),
                    ]);
                    write_json(&rpc_note(method, obj([("item", item)])));
                }
                Some("command_execution") => {
                    let status = if typ == "item.completed" {
                        "completed"
                    } else {
                        "inProgress"
                    };
                    let mut item = obj([
                        ("id", it.at("id")),
                        ("type", "commandExecution".into()),
                        ("command", it.at("command")),
                        ("status", status.into()),
                    ]);
                    if let Some(o) = it.get("aggregated_output") {
                        item.set("aggregatedOutput", o.clone());
                    }
                    if let Some(e) = it.get("exit_code") {
                        item.set("exitCode", e.clone());
                    }
                    write_json(&rpc_note(method, obj([("item", item)])));
                }
                Some("mcp_tool_call") => {
                    let status = if typ == "item.completed" {
                        it.str_at("status")
                    } else {
                        "inProgress".into()
                    };
                    let mut item = obj([
                        ("id", it.at("id")),
                        ("type", "mcpToolCall".into()),
                        ("server", it.at("server")),
                        ("tool", it.at("tool")),
                        ("arguments", it.at("arguments")),
                        ("status", status.into()),
                    ]);
                    if let Some(r) = it.get("result") {
                        item.set("result", r.clone());
                    }
                    write_json(&rpc_note(method, obj([("item", item)])));
                    if typ == "item.completed" {
                        let count = codex_count_peek(&st.session).max(1);
                        codex_token_usage(st, count);
                    }
                }
                _ => {}
            }
        }
        "turn.completed" => {
            let count = codex_count_peek(&st.session).max(1);
            codex_token_usage(st, count);
            write_json(&rpc_note(
                "turn/completed",
                obj([
                    ("threadId", J::Str(st.session.clone())),
                    (
                        "turn",
                        obj([
                            ("id", crate::sessions::CODEX_TURN_ID.into()),
                            ("status", "completed".into()),
                        ]),
                    ),
                ]),
            ));
        }
        "turn.failed" => {
            let err = v
                .get("error")
                .filter(|e| e.is_obj())
                .cloned()
                .unwrap_or(J::Null);
            write_json(&rpc_note(
                "turn/completed",
                obj([
                    ("threadId", J::Str(st.session.clone())),
                    (
                        "turn",
                        obj([
                            ("id", crate::sessions::CODEX_TURN_ID.into()),
                            ("status", "failed".into()),
                            ("error", err),
                        ]),
                    ),
                ]),
            ));
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// agy ACP.

fn acp_update(st: &State, update: J) {
    write_json(&rpc_note(
        "session/update",
        obj([
            ("sessionId", J::Str(st.session.clone())),
            ("update", update),
        ]),
    ));
}

fn acp_usage(st: &State) {
    acp_update(
        st,
        obj([
            ("sessionUpdate", "usage_update".into()),
            ("used", J::Int(context_tokens())),
            ("size", J::Int(1_048_576)),
        ]),
    );
}

fn emit_agy_acp(st: &mut State, v: &J) {
    match v.get("type").and_then(J::as_str) {
        Some("assistant") => {
            for b in blocks(v) {
                match b.get("type").and_then(J::as_str) {
                    Some("text") => acp_update(
                        st,
                        obj([
                            ("sessionUpdate", "agent_message_chunk".into()),
                            (
                                "content",
                                obj([("type", "text".into()), ("text", b.at("text"))]),
                            ),
                        ]),
                    ),
                    Some("tool_use") => {
                        st.agy_step += 1;
                        let id = b.str_at("id");
                        st.agy_tools.insert(id.clone(), st.agy_step);
                        let (name, params) = agy_call(&b.str_at("name"), b.at("input"));
                        acp_update(
                            st,
                            obj([
                                ("sessionUpdate", "tool_call".into()),
                                ("toolCallId", id.into()),
                                ("name", name.into()),
                                ("args", params),
                                ("status", "in_progress".into()),
                            ]),
                        );
                    }
                    _ => {}
                }
            }
        }
        Some("user") => {
            for b in blocks(v) {
                let failed = b.get("is_error").and_then(J::as_bool) == Some(true);
                let (status, raw) = if failed {
                    ("failed", obj([("error", b.at("content"))]))
                } else {
                    ("completed", obj([("output", b.at("content"))]))
                };
                acp_update(
                    st,
                    obj([
                        ("sessionUpdate", "tool_call_update".into()),
                        ("toolCallId", b.str_at("tool_use_id").into()),
                        ("status", status.into()),
                        ("rawOutput", raw),
                    ]),
                );
                acp_usage(st);
            }
        }
        Some("result") => {
            acp_usage(st);
            if v.get("is_error").and_then(J::as_bool) == Some(true) {
                let msg = v.str_at("result");
                acp_update(
                    st,
                    obj([
                        ("sessionUpdate", "agent_message_chunk".into()),
                        (
                            "content",
                            obj([
                                ("type", "text".into()),
                                ("text", format!("\n⚠ agent executor error: {msg}").into()),
                            ]),
                        ),
                    ]),
                );
            }
            if let Some(id) = &st.acp_prompt_id {
                write_json(&obj([
                    ("jsonrpc", "2.0".into()),
                    ("id", J::Raw(id.clone())),
                    (
                        "result",
                        obj([
                            ("stopReason", "end_turn".into()),
                            (
                                "usage",
                                obj([
                                    ("inputTokens", J::Int(500)),
                                    ("cachedReadTokens", J::Int(500)),
                                    ("outputTokens", J::Int(200)),
                                    ("totalTokens", J::Int(1200)),
                                ]),
                            ),
                        ]),
                    ),
                ]));
            }
        }
        _ => {}
    }
}

/// `emitAgyACPImageStep(dir, name)`.
pub fn acp_image_step(st: &mut State, saved: &str) {
    st.agy_step += 1;
    let id = format!("img_{}", st.agy_step);
    acp_update(
        st,
        obj([
            ("sessionUpdate", "tool_call".into()),
            ("toolCallId", id.clone().into()),
            ("name", "generate_image".into()),
            ("args", obj([("prompt", "x".into())])),
            ("status", "in_progress".into()),
        ]),
    );
    acp_update(
        st,
        obj([
            ("sessionUpdate", "tool_call_update".into()),
            ("toolCallId", id.into()),
            ("name", "generate_image".into()),
            ("status", "completed".into()),
            (
                "rawOutput",
                obj([("output", format!("Saved {saved}").into())]),
            ),
        ]),
    );
}

/// An image saved by agy's generator: the tool step that names it.
pub fn agy_image_steps(saved: &str, prompt: &str) {
    let mut st = state();
    if st.proto == Proto::AgyAcp {
        acp_image_step(&mut st, saved);
        return;
    }
    st.agy_step += 1;
    let info = obj([
        ("name", "generate_image".into()),
        ("parameters", obj([("prompt", prompt.into())])),
    ]);
    agy_step_update(
        &st,
        "ACTIVE",
        "tool",
        vec![("tool_name", "generate_image".into()), ("tool_info", info)],
    );
    let done = obj([
        ("conversation_id", J::Str(st.session.clone())),
        ("step_index", J::Int(st.agy_step)),
        ("state", "DONE".into()),
        ("step_type", "tool".into()),
        (
            "tool_info",
            obj([("output", format!("Saved {saved}").into())]),
        ),
    ]);
    agy_line(&st, "step_update", done);
}
