use super::*;
use crate::shell::style as hig;

#[derive(Default)]
pub(in crate::shell) struct Run {
    pub cursor: u64,
    pub(super) cards: HashMap<u64, progress::TurnCards>,
    pub active: Option<u64>,
    pub started: HashMap<u64, i64>,
    pub notes: HashMap<u64, Vec<Note>>,
    pending: HashMap<u64, String>,
    pub elapsed: HashMap<u64, f64>,
    pub turns: HashMap<u64, Vec<Step>>,
    pub failed: bool,
    pub loading: bool,
}

pub(in crate::shell) struct Note {
    pub first_step: usize,
    pub text: String,
}

pub(in crate::shell) struct Step {
    pub started: Option<i64>,
    pub ended: Option<i64>,
    id: String,
    memory: Option<(i64, String)>,
    tool: String,
    caption: String,
    target: String,
    command: Option<String>,
    summary: String,
    pub scene: (&'static str, &'static str, State),
    pub done: Option<bool>,
}

pub(super) fn summary(calls: &[Step]) -> String {
    if let [one] = calls {
        return one.description();
    }
    let mut groups = Vec::<(&str, usize)>::new();
    for call in calls {
        if let Some((_, n)) = groups
            .iter_mut()
            .find(|(name, _)| *name == call.tool.as_str())
        {
            *n += 1;
        } else {
            groups.push((&call.tool, 1));
        }
    }
    groups
        .into_iter()
        .map(|(name, n)| {
            if n == 1 {
                name.into()
            } else {
                format!("{name} ×{n}")
            }
        })
        .collect::<Vec<String>>()
        .join(" · ")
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
    fn new(p: &Value) -> Self {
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
        Self {
            memory: None,
            started: None,
            ended: None,
            caption: short(input, &["description", "title"]),
            command,
            id: call_id(p).to_owned(),
            scene: classify(&tool, input),
            tool,
            target: short(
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
            ),
            summary: short(p, &["summary", "description"]),
            done: None,
        }
    }
    pub fn heading(&self) -> &str {
        if self.caption.is_empty() {
            self.scene.1
        } else {
            &self.caption
        }
    }
    pub fn label(&self) -> String {
        if !self.caption.is_empty() && self.command.is_some() {
            return self.caption.clone();
        }
        let mut label = self.tool.replace('_', " ");
        if let Some(first) = label.get_mut(..1) {
            first.make_ascii_uppercase()
        }
        label
    }
    pub fn live_detail(&self) -> String {
        self.command
            .as_deref()
            .and_then(|s| s.lines().next())
            .map_or_else(|| self.description(), |s| s.chars().take(160).collect())
    }
    pub fn description(&self) -> String {
        if self.target.is_empty() {
            self.tool.clone()
        } else {
            format!("{} · {}", self.tool, self.target)
        }
    }
    pub fn row(&self) -> Div {
        let (mark, color) = match self.done {
            Some(true) => ("✓", hig::GREEN),
            Some(false) => ("×", hig::RED),
            None => ("•", MUTED),
        };
        let mut text = div().flex_1().min_w_0().flex().flex_col().child(
            div().truncate().text_color(rgb(TEXT)).child(
                if self
                    .command
                    .as_ref()
                    .is_some_and(|cmd| cmd.trim_start().starts_with(&self.target))
                {
                    self.tool.clone()
                } else {
                    self.description()
                },
            ),
        );
        if let Some(command) = &self.command {
            text = text.child(rich::shell_command(
                SharedString::from(format!("shell-step-{}", self.id)),
                command,
            ));
        }
        if !self.summary.is_empty() && self.summary != self.target {
            text = text.child(div().truncate().child(self.summary.clone()));
        }
        div()
            .flex()
            .gap_2()
            .pl_3()
            .py_1()
            .child(div().text_color(rgb(color)).child(mark))
            .child(text)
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
                Some((
                    instant(t["started_at"].as_str()?),
                    t["seq"].as_u64()?,
                    t["status"].as_str(),
                ))
            })
            .collect::<Vec<_>>();
        windows.sort_unstable();
        self.active = windows
            .iter()
            .rev()
            .find(|t| matches!(t.2, Some("running" | "pending")))
            .map(|t| t.1);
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
            if e["type"] == "lifecycle" && progress::relevant(p) {
                self.cards.entry(turn).or_default().ingest(e, seq);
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
                Some("tool_call") => {
                    let mut step = Step::new(p);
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
                        let summary = short(p, &["summary", "error", "output"]);
                        if !summary.is_empty() {
                            call.summary = summary;
                        }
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

fn classify(tool: &str, input: &Value) -> (&'static str, &'static str, State) {
    use State::*;
    let lower = tool.to_ascii_lowercase();
    let has = |s: &str| lower.contains(s);
    match lower.as_str() {
        name if is_shell(name) => {
            let cmd = short(input, &["command", "cmd"]);
            let words = cmd.split_whitespace().collect::<Vec<_>>();
            if words
                .iter()
                .any(|s| matches!(*s, "test" | "pytest" | "nextest" | "test-rust"))
            {
                ("tests", "Running tests", Coding)
            } else if words.contains(&"build") {
                ("build", "Building", Coding)
            } else if words.contains(&"commit") {
                ("commit", "Committing changes", Coding)
            } else if words.contains(&"push") {
                ("push", "Pushing changes", Coding)
            } else if words.contains(&"rg") {
                ("searching-code", "Searching code", Reading)
            } else if matches!(words.first().copied(), Some("cat" | "head" | "sed" | "ls")) {
                ("reading-code", "Reading code", Reading)
            } else {
                ("terminal", "Running a command", Coding)
            }
        }
        "read" | "read_file" | "list_files" | "list_directory" | "view_file" => {
            ("reading-code", "Reading code", Reading)
        }
        "grep" | "glob" | "search_files" | "search_code" => {
            ("searching-code", "Searching code", Reading)
        }
        "edit" | "write" | "multiedit" | "apply_patch" | "write_file" | "edit_file" => {
            ("writing-code", "Writing code", Coding)
        }
        "run_script" => ("script", "Running a script", Coding),
        "task" | "spawn_agent" | "wait_agent" => ("subagent", "Coordinating agents", Thinking),
        "set_plan" | "update_plan" | "todowrite" => {
            ("next-step", "Planning the next step", Thinking)
        }
        "read_page" | "list_pages" | "search_knowledge" | "read_artifact" => {
            ("wiki", "Looking through the wiki", Reading)
        }
        "view_image" | "read_image" => ("image-view", "Viewing an image", Reading),
        "webfetch" | "fetch_url" => ("web-page", "Reading a web page", Reading),
        _ if has("web") => ("web", "Searching the web", Reading),
        _ if has("test") => ("tests", "Running tests", Coding),
        _ if has("canvas") => ("canvas", "Working on a canvas", Creating),
        _ if has("image") => ("image", "Creating an image", Creating),
        _ if has("design") => ("design", "Working on a design", Creating),
        _ if has("video") => ("video", "Working on a video", Creating),
        _ if has("pdf") => ("pdf", "Working on a PDF", Creating),
        _ if has("memory") => ("memory", "Checking memory", Thinking),
        _ if has("persona") => ("persona", "Working on a persona", Creating),
        _ if has("ticket") => ("ticket-lookup", "Checking tickets", Reading),
        _ if has("pull_request") => ("pull-request", "Working on a pull request", Coding),
        _ if has("github") => ("github", "Checking GitHub", Coding),
        _ if has("playground") => ("playground", "Working in a playground", Coding),
        _ if has("codegraph") => ("searching-code", "Exploring code", Reading),
        _ if has("calendar") => ("calendar", "Checking the calendar", Reading),
        _ if has("mail") => ("mail", "Checking mail", Reading),
        _ if has("sheet") => ("sheets", "Working with a spreadsheet", Reading),
        _ => ("machine", "Using a tool", Working),
    }
}

#[cfg(test)]
mod tests {
    use super::{Run, Step};
    use serde_json::json;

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
        assert_eq!(super::summary(&r.turns[&2]), "Bash · Edit");
        assert_eq!(r.turns[&2][0].scene.0, "tests");
        assert_eq!(r.turns[&2][0].done, Some(false));
        assert_eq!(r.turns[&2][1].done, None);
    }
}
