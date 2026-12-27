use super::*;
use gpui_kit_assets::IconName as Glyph;
use vesper_client_store::turn_activity::events::{self, TaStatusInfo};

/// Grace window before showing `"Queued"` on a newly pending turn without
/// `process_started_at`. Absorbs the normal sub-second Node Link dispatch
/// handshake so remote polling does not flash slot-wait copy.
pub(super) const QUEUED_GRACE_MS: i64 = 2_000;

#[derive(Default)]
pub(in crate::shell) struct Run {
    pub cursor: u64,
    pub(super) cards: HashMap<u64, progress::TurnCards>,
    pub active: Option<u64>,
    pub queued: bool,
    pub queued_since: Option<jiff::Timestamp>,
    pub reply: Option<(u64, TaStatusInfo)>,
    /// Transient Stage 2 classifier review state (`(turn_seq, tool_name)`).
    pub checking_tool: Option<(u64, String)>,
    pending_auto: HashMap<u64, Vec<(String, AutoApproval)>>,
    pub started: HashMap<u64, i64>,
    pub notes: HashMap<u64, Vec<Note>>,
    pending: HashMap<u64, String>,
    pub elapsed: HashMap<u64, f64>,
    pub turns: HashMap<u64, Vec<Step>>,
    pub(super) lanes: HashMap<u64, Vec<lanes::Lane>>,
    pub failed: bool,
    pub loading: bool,
}

pub(in crate::shell) struct Note {
    pub first_step: usize,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct AutoApproval {
    pub stage: String,
    pub reason: String,
    pub model: Option<String>,
}

pub(in crate::shell) struct Step {
    pub started: Option<i64>,
    pub ended: Option<i64>,
    id: String,
    memory: Option<(i64, String)>,
    pub(super) tool: String,
    caption: String,
    target: String,
    command: Option<String>,
    pub(super) verb: Verb,
    /// What the step touched, for its row.
    pub(super) subject: String,
    /// The same in full, for its detail.
    pub(super) request: String,
    pub(super) output: String,
    /// Lines added and removed, when the call says.
    pub(super) changed: Option<(usize, usize)>,
    /// Audit metadata when `host_approval_mode = "auto"` approved this step.
    pub(super) auto_approval: Option<AutoApproval>,
    pub scene: TaStatusInfo,
    pub done: Option<bool>,
}

/// The kind of work a step did, whichever harness's tool did it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Verb {
    Read,
    Search,
    Run,
    Edit,
    View,
    Ask,
    Use,
}

impl Verb {
    fn of(tool: &str, input: &Value) -> Self {
        let name = events::bare_tool(tool).to_ascii_lowercase();
        let name = name.rsplit('.').next().unwrap_or_default();
        let is = |names: &[&str]| names.contains(&name);
        let begins = |prefixes: &[&str]| prefixes.iter().any(|p| name.starts_with(p));
        if is(&[
            "agent",
            "task",
            "delegate",
            "spawn_agent",
            "wait_agent",
            "run_subagent",
            "run_subagents",
        ]) {
            Self::Ask
        } else if is_shell(name) || begins(&["run_"]) {
            Self::Run
        } else if is(&[
            "edit",
            "multiedit",
            "write",
            "notebookedit",
            "write_file",
            "edit_file",
            "apply_patch",
            "patch",
            "patch_page",
            "create_page",
        ]) {
            Self::Edit
        } else if is(&["view_image", "read_image"])
            || (begins(&["read", "view"]) && is_image(&path_of(input)))
        {
            Self::View
        } else if is(&["grep", "glob", "code_grep", "code_symbols", "code_callers"])
            || begins(&["search"])
            || name.ends_with("search")
        {
            Self::Search
        } else if is(&[
            "ls",
            "list_dir",
            "list_files",
            "list_directory",
            "webfetch",
            "page_outline",
        ]) || begins(&["read", "view_", "get_", "fetch_"])
        {
            Self::Read
        } else {
            Self::Use
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Read => "Read",
            Self::Search => "Search",
            Self::Run => "Run",
            Self::Edit => "Edit",
            Self::View => "View",
            Self::Ask => "Ask",
            Self::Use => "Use",
        }
    }
    pub fn doing(self) -> &'static str {
        match self {
            Self::Read => "Reading",
            Self::Search => "Searching",
            Self::Run => "Running",
            Self::Edit => "Editing",
            Self::View => "Viewing",
            Self::Ask => "Asking",
            Self::Use => "Using",
        }
    }
    /// For a folded line: "read log.rs, steps.rs · ran cargo test".
    pub fn past(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Search => "searched",
            Self::Run => "ran",
            Self::Edit => "edited",
            Self::View => "viewed",
            Self::Ask => "asked",
            Self::Use => "used",
        }
    }
    pub fn glyph(self) -> Glyph {
        match self {
            Self::Read => Glyph::BookOpen,
            Self::Search => Glyph::Search,
            Self::Run => Glyph::SquareTerminal,
            Self::Edit => Glyph::Pencil,
            Self::View => Glyph::Image,
            Self::Ask => Glyph::Users,
            Self::Use => Glyph::Wrench,
        }
    }
}

fn path_of(input: &Value) -> String {
    short(input, &["file_path", "path", "Path"])
}

fn is_image(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        ["png", "jpg", "jpeg", "gif", "webp"]
            .iter()
            .any(|e| ext.eq_ignore_ascii_case(e))
    })
}

/// "read_page" as "Read page".
fn words(tool: &str) -> String {
    let mut label = tool.replace('_', " ");
    if let Some(first) = label.get_mut(..1) {
        first.make_ascii_uppercase()
    }
    label
}

/// The whole text. An end is kept rather than a start: that's where errors are.
fn full(v: &Value, keys: &[&str]) -> String {
    const MAX: usize = 4000;
    let text = keys
        .iter()
        .find_map(|k| v[*k].as_str().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or_default();
    let n = text.chars().count();
    if n <= MAX {
        return text.to_owned();
    }
    format!("…{}", text.chars().skip(n - MAX).collect::<String>())
}

fn subject(verb: Verb, tool: &str, input: &Value, target: &str, caption: &str) -> String {
    let known = || events::target_of_tool(tool, input).filter(|s| !s.is_empty());
    let target = || Some(target.to_owned()).filter(|s| !s.is_empty());
    let named = words(tool);
    match verb {
        Verb::Run if !caption.is_empty() => caption.to_owned(),
        Verb::Run => {
            let line = short(input, &["command", "cmd"]);
            Some(line)
                .filter(|s| !s.is_empty())
                .or_else(target)
                .unwrap_or(named)
        }
        Verb::Search => {
            let pattern = short(input, &["pattern", "query", "q", "symbol"]);
            if pattern.is_empty() {
                return target().unwrap_or(named);
            }
            match events::short_path(&path_of(input)) {
                Some(path) => format!("“{pattern}” in {path}"),
                None => format!("“{pattern}”"),
            }
        }
        Verb::Read | Verb::Edit | Verb::View => {
            known().or_else(target).unwrap_or_else(|| {
                // "Read page", not "Read Read page".
                named
                    .split_once(' ')
                    .map_or(named.clone(), |(_, rest)| rest.to_owned())
            })
        }
        Verb::Ask => Some(caption.to_owned())
            .filter(|s| !s.is_empty())
            .or_else(known)
            .or_else(target)
            .unwrap_or_else(|| "a subagent".into()),
        Verb::Use => match target().or_else(known) {
            Some(target) => format!("{named} · {target}"),
            None => named,
        },
    }
}

/// Lines an edit adds and removes, leaving out the unchanged lines around them.
fn changed_lines(input: &Value) -> Option<(usize, usize)> {
    let one = |edit: &Value| {
        let mut old = edit["old_string"].as_str()?.lines().collect::<Vec<_>>();
        let mut new = edit["new_string"].as_str()?.lines().collect::<Vec<_>>();
        while !old.is_empty() && old.last() == new.last() {
            old.pop();
            new.pop();
        }
        let same = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
        Some((new.len() - same, old.len() - same))
    };
    match input["edits"].as_array() {
        Some(edits) => edits
            .iter()
            .map(one)
            .try_fold((0, 0), |sum, edit| edit.map(|e| (sum.0 + e.0, sum.1 + e.1))),
        None => one(input),
    }
}

fn call_id(p: &Value) -> &str {
    p["id"]
        .as_str()
        .or_else(|| p["call_id"].as_str())
        .unwrap_or_default()
}

fn short(v: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|k| v[*k].as_str().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("")
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(160)
        .collect()
}

impl Step {
    pub(super) fn new(p: &Value) -> Self {
        let tool = short(p, &["tool", "name"]);
        let tool = tool
            .strip_prefix("mcp__vesper__")
            .or_else(|| tool.strip_prefix("vesper."))
            .unwrap_or(&tool)
            .to_string();
        let input = &p["input"];
        let command = is_shell(&tool.to_ascii_lowercase())
            .then(|| {
                ["command", "cmd"]
                    .into_iter()
                    .find_map(|key| input[key].as_str().filter(|s| !s.trim().is_empty()))
            })
            .flatten()
            .filter(|s| s.len() <= 16384)
            .map(str::to_owned);
        let verb = Verb::of(&tool, input);
        let caption = short(input, &["description", "title"]);
        let target = short(
            input,
            &[
                "description",
                "title",
                "file_path",
                "path",
                "query",
                "pattern",
                "url",
                "command",
                "cmd",
                "name",
                "prompt",
            ],
        );
        Self {
            verb,
            subject: subject(verb, &tool, input, &target, &caption),
            request: command.clone().unwrap_or_else(|| {
                full(
                    input,
                    &["pattern", "query", "file_path", "path", "url", "prompt"],
                )
            }),
            changed: (verb == Verb::Edit).then(|| changed_lines(input)).flatten(),
            auto_approval: None,
            memory: None,
            started: None,
            ended: None,
            caption,
            command,
            id: call_id(p).to_owned(),
            scene: classify(&tool, input),
            tool,
            target,
            output: String::new(),
            done: None,
        }
    }
    pub fn heading(&self) -> &str {
        if self.caption.is_empty() {
            &self.scene.phrase
        } else {
            &self.caption
        }
    }
    // A short call can begin and end between two event polls. Show its scene
    // briefly, without ever reporting completed work as still running.
    pub fn just_finished(&self, now: i64) -> bool {
        self.done == Some(true) && self.ended.is_some_and(|end| (0..=1).contains(&(now - end)))
    }
    pub fn label(&self) -> String {
        if !self.caption.is_empty() && self.command.is_some() {
            return self.caption.clone();
        }
        words(&self.tool)
    }
    /// What back-to-back steps of this kind are counted in. Commands stay
    /// apart: each one says something different.
    pub fn noun(&self) -> Option<&'static str> {
        let page = self.tool.contains("page") || self.scene.kind == "web-page";
        match self.verb {
            Verb::Read if self.tool.starts_with("get_") => None,
            Verb::Read | Verb::Edit if page => Some("pages"),
            Verb::Read | Verb::Edit => Some("files"),
            Verb::View => Some("images"),
            Verb::Search => Some("searches"),
            _ => None,
        }
    }
    pub fn spawns(&self) -> bool {
        matches!(
            events::bare_tool(&self.tool).as_str(),
            "run_subagent" | "run_subagents"
        )
    }
    pub fn seconds(&self) -> Option<u64> {
        Some((self.ended? - self.started?).max(0) as u64)
    }
    /// A short line for a subagent's row: its command, or what it touched.
    pub fn touched(&self) -> String {
        self.command
            .as_deref()
            .and_then(|s| s.trim().lines().next())
            .map_or_else(
                || self.subject.clone(),
                |line| line.chars().take(160).collect(),
            )
    }
    pub fn description(&self) -> String {
        if self.target.is_empty() {
            self.tool.clone()
        } else {
            format!("{} · {}", self.tool, self.target)
        }
    }
}

// The API serializes UTC instants with variable fractional precision.
fn instant(raw: &str) -> (&str, u32) {
    let seconds = raw.get(..19).unwrap_or(raw);
    let mut digits = raw
        .get(19..)
        .and_then(|s| s.strip_prefix('.'))
        .unwrap_or("")
        .chars()
        .take_while(char::is_ascii_digit);
    let mut nanos = 0;
    for _ in 0..9 {
        nanos = nanos * 10 + digits.next().and_then(|c| c.to_digit(10)).unwrap_or(0);
    }
    (seconds, nanos)
}

impl Run {
    /// Whether the live activity card should show `"Queued"` at `now`.
    /// Stays `false` during the short dispatch grace window after `queued_since`.
    pub fn show_queued(&self, now: jiff::Timestamp) -> bool {
        if !self.queued {
            return false;
        }
        let Some(since) = self.queued_since else {
            return true;
        };
        now.as_millisecond().saturating_sub(since.as_millisecond()) >= QUEUED_GRACE_MS
    }

    pub fn ingest(&mut self, data: &Value) {
        self.failed = false;
        for turn in data["turns"].as_array().into_iter().flatten() {
            let time = |k: &str| turn[k].as_str()?.parse::<jiff::Timestamp>().ok();
            if let (Some(seq), Some(start)) = (turn["seq"].as_u64(), time("started_at")) {
                self.started.insert(seq, start.as_second());
            }
            if let (Some(seq), Some(start), Some(end)) = (
                turn["seq"].as_u64(),
                time("started_at"),
                time("finished_at").or_else(|| time("ended_at")),
            ) && end >= start
            {
                self.elapsed.insert(
                    seq,
                    (end.as_millisecond() - start.as_millisecond()) as f64 / 1000.,
                );
            }
        }
        let mut windows = data["turns"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| {
                let raw_start = t["started_at"].as_str()?;
                Some((
                    instant(raw_start),
                    t["seq"].as_u64()?,
                    t["status"].as_str(),
                    t["process_started_at"].is_string(),
                    raw_start.parse::<jiff::Timestamp>().ok(),
                ))
            })
            .collect::<Vec<_>>();
        windows.sort_unstable();
        let active_turn = windows
            .iter()
            .rev()
            .find(|t| matches!(t.2, Some("running" | "pending")));
        self.active = active_turn.map(|t| t.1);
        let queued_turn = active_turn.filter(|t| t.2 == Some("pending") && !t.3);
        self.queued = queued_turn.is_some()
            || (active_turn.is_none() && data["run"]["state"].as_str() == Some("queued"));
        self.queued_since = if let Some(turn) = queued_turn {
            turn.4
        } else if self.queued {
            data["run"]["started_at"]
                .as_str()
                .and_then(|s| s.parse::<jiff::Timestamp>().ok())
        } else {
            None
        };
        for e in data["events"].as_array().into_iter().flatten() {
            let Some(seq) = e["seq"].as_u64().filter(|s| *s > self.cursor) else {
                continue;
            };
            self.cursor = seq;
            let p = &e["payload"];
            let turn = e["turn_seq"]
                .as_u64()
                .or_else(|| p["turn_seq"].as_u64())
                .or_else(|| {
                    let time = instant(e["at"].as_str()?);
                    let end = windows.partition_point(|t| t.0 <= time);
                    windows[..end].last().map(|t| t.1)
                });
            let Some(turn) = turn else { continue };
            let at = e["at"]
                .as_str()
                .and_then(|v| v.parse::<jiff::Timestamp>().ok())
                .map(|t| t.as_second());
            // A subagent's work belongs to its own row, never to its parent's steps.
            if p["subagent"] == true {
                if let Some(payload) = p.as_object() {
                    let at = e["at"]
                        .as_str()
                        .and_then(|v| v.parse::<jiff::Timestamp>().ok())
                        .unwrap_or_else(jiff::Timestamp::now);
                    lanes::ingest(
                        self.lanes.entry(turn).or_default(),
                        e["type"].as_str().unwrap_or_default(),
                        payload,
                        at.as_millisecond() as f64 / 1000.,
                        self.turns.get(&turn).map(Vec::as_slice).unwrap_or_default(),
                    );
                }
                continue;
            }
            if e["type"] == "lifecycle"
                && let Some(payload) = progress::chat_payload(p)
            {
                self.cards.entry(turn).or_default().ingest(e, seq, payload);
            }
            match e["type"].as_str() {
                // Only a visible assistant message followed by another tool
                // becomes a work note. The final reply stays in the transcript.
                Some("message")
                    if p["role"] == "assistant" && (p["kind"].is_null() || p["kind"] == "") =>
                {
                    if let Some(text) = p["text"].as_str().map(str::trim).filter(|s| !s.is_empty())
                    {
                        self.pending.insert(turn, text.to_owned());
                    }
                }
                Some("lifecycle") if p["state"] == "reply_block" => {
                    self.reply = Some((turn, reply_scene(p["kind"].as_str().unwrap_or(""))));
                }
                Some("lifecycle") if p["state"] == "checking_tool" => {
                    self.checking_tool = Some((turn, short(p, &["tool"])));
                }
                Some("lifecycle") if p["state"] == "tool_auto_approved" => {
                    if self.checking_tool.as_ref().is_some_and(|c| c.0 == turn) {
                        self.checking_tool = None;
                    }
                    let tool = short(p, &["tool"]);
                    let info = AutoApproval {
                        stage: short(p, &["stage"]),
                        reason: short(p, &["reason"]),
                        model: p["model"]
                            .as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                    };
                    let attached = self
                        .turns
                        .get_mut(&turn)
                        .and_then(|calls| {
                            calls.iter_mut().rev().find(|s| {
                                s.auto_approval.is_none()
                                    && s.done.is_none()
                                    && s.tool.eq_ignore_ascii_case(&tool)
                            })
                        })
                        .map(|step| {
                            step.auto_approval = Some(info.clone());
                        })
                        .is_some();
                    if !attached {
                        self.pending_auto
                            .entry(turn)
                            .or_default()
                            .push((tool, info));
                    }
                }
                Some("lifecycle")
                    if matches!(
                        p["state"].as_str(),
                        Some("waiting_approval" | "approval_resolved")
                    ) =>
                {
                    if self.checking_tool.as_ref().is_some_and(|c| c.0 == turn) {
                        self.checking_tool = None;
                    }
                }
                Some("tool_call") => {
                    if self.reply.as_ref().is_some_and(|r| r.0 == turn) {
                        self.reply = None;
                    }
                    if self.checking_tool.as_ref().is_some_and(|c| c.0 == turn) {
                        self.checking_tool = None;
                    }
                    let mut step = Step::new(p);
                    if let Some(queue) = self.pending_auto.get_mut(&turn)
                        && let Some(pos) = queue
                            .iter()
                            .position(|(t, _)| t.eq_ignore_ascii_case(&step.tool))
                    {
                        step.auto_approval = Some(queue.remove(pos).1);
                    }
                    step.started = at;
                    if matches!(
                        step.tool.as_str(),
                        "save_memory" | "update_memory" | "forget_memory"
                    ) {
                        step.memory = Some((seq as i64, p["input"].to_string()));
                    }
                    if !step.tool.is_empty() {
                        let calls = self.turns.entry(turn).or_default();
                        if let Some(text) = self.pending.remove(&turn) {
                            self.notes.entry(turn).or_default().push(Note {
                                first_step: calls.len(),
                                text,
                            });
                        }
                        if step.spawns()
                            && let Some(lanes) = self.lanes.get_mut(&turn)
                        {
                            lanes::adopt(lanes, calls.len());
                        }
                        calls.push(step);
                    }
                }
                Some("tool_result") => {
                    let id = call_id(p);
                    if let Some(call) = self
                        .turns
                        .get_mut(&turn)
                        .and_then(|v| v.iter_mut().rev().find(|s| s.id == id && s.done.is_none()))
                    {
                        if let Some((key, input_json)) = call.memory.take() {
                            let output = p["output"]
                                .as_str()
                                .map(str::to_string)
                                .unwrap_or_else(|| p["output"].to_string());
                            let diff =
                                vesper_client_store::turn_activity::ta_extract_memory_diffs(vec![
                                    vesper_client_store::turn_activity::TaToolCall {
                                        key,
                                        input_json,
                                        tool: call.tool.clone(),
                                        done: true,
                                        failed: p["is_error"] == true,
                                        output: Some(output),
                                    },
                                ]);
                            self.cards.entry(turn).or_default().memory.extend(diff);
                        }
                        call.ended = at;
                        call.done = Some(p["is_error"] != true);
                        call.output = if call.done == Some(false) {
                            full(p, &["error", "output", "summary"])
                        } else if call.verb == Verb::Run {
                            full(p, &["output", "summary"])
                        } else {
                            short(p, &["summary", "output"])
                        };
                    }
                }
                _ => {}
            }
        }
    }
}

fn is_shell(tool: &str) -> bool {
    matches!(
        tool,
        "bash"
            | "sh"
            | "zsh"
            | "shell"
            | "exec_command"
            | "run_command"
            | "terminal"
            | "shell_command"
    )
}

pub(super) fn reply_scene(kind: &str) -> TaStatusInfo {
    events::status_of_tool(events::REPLY_BLOCK_TOOL, &serde_json::json!({"kind":kind}))
}
fn classify(tool: &str, input: &Value) -> TaStatusInfo {
    let name = events::bare_tool(tool);
    let alias = match name.to_ascii_lowercase().as_str() {
        "list_files" | "list_directory" | "view_file" => "read",
        "search_files" | "search_code" => "grep",
        "write_file" | "edit_file" | "multiedit" => "write",
        "sh" | "zsh" | "terminal" => "shell",
        "view_image" | "read_image" => return TaStatusInfo::new("image-view", "viewing an image"),
        "task" | "spawn_agent" | "wait_agent" => {
            return TaStatusInfo::new("subagent", "coordinating agents");
        }
        "set_plan" | "update_plan" | "todowrite" => {
            return TaStatusInfo::new("next-step", "planning the next step");
        }
        "webfetch" | "fetch_url" => return TaStatusInfo::new("web-page", "reading a web page"),
        "reply_block" => return reply_scene(input["kind"].as_str().unwrap_or("")),
        _ => name.as_str(),
    };
    let status = events::status_of_tool(alias, input);
    if status.phrase != "working on it" {
        return status;
    }
    let lower = name.to_ascii_lowercase();
    for (key, kind, phrase) in [
        ("finance", "finance", "reviewing finances"),
        ("transaction", "finance", "checking transactions"),
        ("project", "projects", "reviewing project documents"),
        ("web", "web", "searching the web"),
        ("test", "tests", "running tests"),
        ("canvas", "canvas", "working on a canvas"),
        ("mockup", "design", "creating a mockup"),
        ("design", "design", "working on a design"),
        ("image", "image", "creating an image"),
        ("video", "video", "working on a video"),
        ("pdf", "pdf", "working on a PDF"),
        ("memory", "memory", "checking memory"),
        ("persona", "persona", "working on a persona"),
        ("ticket", "ticket-lookup", "checking tickets"),
        ("pull_request", "pull-request", "working on a pull request"),
        ("playground", "playground", "working in a playground"),
        ("codegraph", "searching-code", "exploring code"),
        ("calendar", "calendar", "checking the calendar"),
        ("mail", "mail", "checking mail"),
    ] {
        if lower.contains(key) {
            return TaStatusInfo::new(kind, phrase);
        }
    }
    status
}

#[cfg(test)]
mod tests {
    use super::{Run, Step, Verb};
    use serde_json::json;

    #[test]
    fn chat_tools_reach_the_same_scene_as_the_shared_client() {
        let tools: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../protocol/activity-scenes/chat-tools.json"
        ))
        .unwrap();
        let catalog: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../protocol/activity-scenes/fixtures.json"
        ))
        .unwrap();
        let kinds = catalog["kinds"].as_array().unwrap();
        for tool in tools["tools"].as_array().unwrap() {
            let tool = tool.as_str().unwrap();
            let expected = super::events::status_of_tool(tool, &json!({}));
            for name in [
                tool.to_owned(),
                format!("mcp__vesper__{tool}"),
                format!("vesper.{tool}"),
            ] {
                let step = Step::new(&json!({"tool":name,"input":{}}));
                assert_eq!(step.scene.kind, expected.kind, "{name}");
                assert!(kinds.contains(&json!(step.scene.kind)), "{name}");
            }
        }
    }
    #[test]
    fn rich_activity_uses_the_shared_catalog_without_fake_steps() {
        for (tool, kind) in [
            ("mcp__vesper__create_mockup", "design"),
            ("mcp_vesper_save_memory", "memory-save"),
            ("vesper.read_page", "wiki"),
            ("exec_command", "tests"),
        ] {
            assert_eq!(
                Step::new(&json!({"tool":tool,"input":{"cmd":"cargo test"}}))
                    .scene
                    .kind,
                kind,
                "{tool}"
            );
        }
        let mut r = Run::default();
        for (seq, kind, scene) in [
            (1, "mockup", "design"),
            (2, "html-app", "app"),
            (3, "mermaid", "diagram"),
            (4, "plot", "chart"),
        ] {
            r.ingest(&json!({"events":[{"type":"lifecycle","seq":seq,"turn_seq":2,"payload":{"state":"reply_block","kind":kind}}]}));
            assert_eq!(r.reply.as_ref().unwrap().1.kind, scene);
            assert!(r.turns.is_empty());
        }
    }
    #[test]
    fn steps_say_what_they_touched_on_every_harness() {
        for (tool, input, verb, subject) in [
            (
                "Read",
                json!({"file_path":"/workspace/app/src/log.rs"}),
                Verb::Read,
                "src/log.rs",
            ),
            (
                "read_file",
                json!({"path":"AGENTS.md"}),
                Verb::Read,
                "AGENTS.md",
            ),
            (
                "Read",
                json!({"file_path":"/tmp/shot.PNG"}),
                Verb::View,
                "tmp/shot.PNG",
            ),
            (
                "Grep",
                json!({"pattern":"rail_width","path":"src/shell"}),
                Verb::Search,
                "“rail_width” in src/shell",
            ),
            (
                "Bash",
                json!({"command":"cargo test","description":"Run the tests"}),
                Verb::Run,
                "Run the tests",
            ),
            (
                "exec_command",
                json!({"cmd":"cargo test\nls"}),
                Verb::Run,
                "cargo test",
            ),
            (
                "Edit",
                json!({"file_path":"src/log.rs"}),
                Verb::Edit,
                "src/log.rs",
            ),
            ("mcp__vesper__read_page", json!({}), Verb::Read, "page"),
            (
                "mcp__vesper__save_memory",
                json!({"title":"Prefers Rust"}),
                Verb::Use,
                "Save memory · Prefers Rust",
            ),
            (
                "mcp__vesper__run_subagent",
                json!({"role":"Reviewer"}),
                Verb::Ask,
                "Reviewer",
            ),
        ] {
            let step = Step::new(&json!({"tool":tool,"input":input}));
            assert_eq!(
                (step.verb, step.subject.as_str()),
                (verb, subject),
                "{tool}"
            );
        }
        let edit = Step::new(&json!({"tool":"Edit","input":{
            "file_path":"a.rs","old_string":"a\nb\nc","new_string":"a\nx\ny\nc"
        }}));
        assert_eq!(edit.changed, Some((2, 1)));
    }

    #[test]
    fn a_failure_keeps_its_whole_message() {
        let error = format!("first line\n{}", "long ".repeat(80));
        let mut run = Run::default();
        run.ingest(&json!({"events":[
            {"seq":1,"turn_seq":1,"type":"tool_call","payload":{"id":"a","tool":"Bash","input":{"command":"git status"}}},
            {"seq":2,"turn_seq":1,"type":"tool_result","payload":{"id":"a","is_error":true,"output":error}}
        ]}));
        assert_eq!(run.turns[&1][0].output, error.trim());
    }

    #[test]
    fn subagent_work_stays_out_of_the_parents_steps() {
        let mut run = Run::default();
        run.ingest(&json!({"events":[
            {"seq":1,"turn_seq":1,"type":"tool_call","payload":{"id":"p","tool":"mcp__vesper__run_subagents"}},
            {"seq":2,"turn_seq":1,"type":"lifecycle","payload":{"subagent":true,"subagent_id":"s","state":"subagent_queued"}},
            {"seq":3,"turn_seq":1,"type":"tool_call","payload":{"subagent":true,"subagent_id":"s","id":"x","tool":"Read"}},
            {"seq":4,"turn_seq":1,"type":"tool_call","payload":{"subagent":true,"id":"y","tool":"Grep"}},
            {"seq":5,"turn_seq":1,"type":"tool_result","payload":{"subagent":true,"id":"p"}}
        ]}));
        assert_eq!(run.turns[&1].len(), 1);
        assert_eq!(run.turns[&1][0].done, None);
        assert_eq!(run.lanes[&1].len(), 1);
    }

    #[test]
    fn short_calls_show_for_one_poll_without_replaying_old_or_failed_work() {
        let mut step = Step::new(&serde_json::json!({"tool":"create_mockup"}));
        step.ended = Some(10);
        assert!(!step.just_finished(10));
        step.done = Some(true);
        assert!(step.just_finished(11));
        assert!(!step.just_finished(12));
        assert!(!step.just_finished(9));
        step.done = Some(false);
        assert!(!step.just_finished(10));
    }

    #[test]
    fn shell_copy_keeps_multiline_commands_intact() {
        let command = "git status\necho `date`";
        let step = Step::new(
            &serde_json::json!({"tool":"Bash","input":{"command":command,"description":"Status"}}),
        );
        assert_eq!(step.command.as_deref(), Some(command));
        assert_eq!(step.target, "Status");
        assert!(
            Step::new(&serde_json::json!({"tool":"read_file","input":{"cmd":"test"}}))
                .command
                .is_none()
        );
    }

    #[test]
    fn only_successful_memory_actions_are_reviewable_once() {
        let events = json!({"events":[
            {"turn_seq":1,"seq":1,"type":"tool_call","payload":{"id":"a","tool":"mcp__vesper__save_memory","input":{"title":"Prefers Rust","summary":"Uses cargo"}}},
            {"turn_seq":1,"seq":2,"type":"tool_result","payload":{"id":"a","output":{"id":"m1","action":"created"}}},
            {"turn_seq":1,"seq":3,"type":"tool_call","payload":{"id":"b","tool":"forget_memory","input":{"id":"m2"}}},
            {"turn_seq":1,"seq":4,"type":"tool_result","payload":{"id":"b","is_error":true}},
            {"turn_seq":1,"seq":5,"type":"tool_call","payload":{"id":"c","tool":"forget_memory","input":{"id":"m3"}}},
            {"turn_seq":1,"seq":6,"type":"tool_result","payload":{"id":"c","output":{"forgotten":"m3","title":"Obsolete"}}}
        ]});
        let mut run = Run::default();
        run.ingest(&events);
        run.ingest(&events);
        let review = &run.cards[&1].memory;
        assert_eq!(review.len(), 2);
        assert_eq!(review[0].id, "mem:1:m1");
        assert_eq!(review[1].title, "Obsolete");
    }

    #[test]
    fn parallel_calls_are_paired_within_their_turn_and_replays_ignored() {
        let data = json!({"turns":[
            {"seq":1,"started_at":"2026-01-01T00:00:00Z","status":"done"},
            {"seq":2,"started_at":"2026-01-01T00:00:01.01Z","status":"running"}],
            "events":[
            {"seq":1,"at":"2026-01-01T00:00:00.5Z","type":"tool_call","payload":{"id":"a","tool":"Read"}},
            {"seq":2,"at":"2026-01-01T00:00:01.020Z","type":"tool_call","payload":{"id":"a","tool":"Bash","input":{"command":"cargo test"}}},
            {"seq":3,"turn_seq":2,"type":"tool_call","payload":{"id":"b","tool":"Edit"}},
            {"seq":4,"turn_seq":2,"type":"tool_result","payload":{"id":"a","is_error":true,"summary":"failed"}}]});
        let mut r = Run::default();
        r.ingest(&data);
        r.ingest(&data);
        assert_eq!(r.active, Some(2));
        assert_eq!(r.turns[&1][0].done, None);
        assert_eq!(r.turns[&2].len(), 2);
        assert_eq!(r.turns[&2][0].scene.kind, "tests");
        assert_eq!(r.turns[&2][0].done, Some(false));
        assert_eq!(r.turns[&2][1].done, None);
    }
}
