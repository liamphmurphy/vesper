//! Listing models through a harness CLI's control protocol, without sending
//! a prompt or starting inference.

use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite};
use tokio::io::{AsyncWriteExt as _, BufReader};
use vesper_harness::agentdef::{
    HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX, cut_effort_suffix,
};
use vesper_harness::gocompat::null_default;

use super::{DiscoverError, Model, known_efforts};

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(20);
/// Byte limit on `agy models` output.
const AGY_OUTPUT_LIMIT: u64 = 1 << 20;
/// Buffer cap for protocol lines.
const MAX_LINE: u64 = 4 << 20;
/// Token limit for a line of `agy models` output.
const MAX_AGY_LINE: usize = 64 * 1024;
const ENDED: &str = "local harness ended before returning models";

/// Lists models through the fake backend's stand-in binary
/// (`RUNNER_CLAUDE_BIN`, `RUNNER_CODEX_BIN`, `RUNNER_ANTIGRAVITY_BIN`).
/// Without one it refuses: the API never runs a real CLI on the host.
pub async fn discover_local(name: &str, _key: &str) -> Result<Vec<Model>, DiscoverError> {
    discover_local_with_env(name, &|k| std::env::var(k).unwrap_or_default()).await
}

pub(crate) async fn discover_local_with_env(
    name: &str,
    env: &(dyn Fn(&str) -> String + Sync),
) -> Result<Vec<Model>, DiscoverError> {
    let argv = discovery_argv(name)?;
    let over = match name {
        HARNESS_CLAUDE_CODE => "RUNNER_CLAUDE_BIN",
        HARNESS_CODEX => "RUNNER_CODEX_BIN",
        _ => "RUNNER_ANTIGRAVITY_BIN",
    };
    let bin = env(over);
    if bin.is_empty() {
        return Err(DiscoverError::msg(format!(
            "chatmodels: {over} is not set; only a fake harness is asked for models on the host"
        )));
    }
    let mut child = tokio::process::Command::new(&bin)
        .args(&argv[1..])
        // Avoid loading repository instructions, hooks and MCP configurations.
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| DiscoverError::msg("local harness could not start"))?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(DiscoverError::msg("local harness could not start"));
    };
    let exchange = async {
        let mut stdin = stdin;
        if name == HARNESS_ANTIGRAVITY {
            // `agy models` prints a list and exits: nothing to converse with.
            drop(stdin);
            return parse_agy_output(stdout).await;
        }
        let out = list_over_stdio(name, &mut stdin, BufReader::new(stdout)).await;
        drop(stdin);
        out
    };
    let res = tokio::time::timeout(DISCOVERY_TIMEOUT, exchange)
        .await
        .unwrap_or_else(|_| Err(DiscoverError::msg(ENDED)));
    let _ = child.start_kill();
    let _ = child.wait().await;
    res
}

/// The command that speaks the control protocol `list_over_stdio` drives,
/// with the CLI found on PATH.
pub fn discovery_argv(name: &str) -> Result<Vec<String>, DiscoverError> {
    let argv: &[&str] = match name {
        HARNESS_CLAUDE_CODE => &[
            "claude",
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence",
            "--strict-mcp-config",
            "--mcp-config",
            r#"{"mcpServers":{}}"#,
        ],
        HARNESS_CODEX => &["codex", "app-server"],
        HARNESS_ANTIGRAVITY => &["agy", "models"],
        _ => return Err(DiscoverError::msg("unsupported harness")),
    };
    Ok(argv.iter().map(|s| s.to_string()).collect())
}

async fn parse_agy_output<R: AsyncRead + Unpin>(output: R) -> Result<Vec<Model>, DiscoverError> {
    let mut raw = Vec::new();
    output
        .take(AGY_OUTPUT_LIMIT)
        .read_to_end(&mut raw)
        .await
        .map_err(|e| DiscoverError::msg(e.to_string()))?;
    parse_agy_models(&String::from_utf8_lossy(&raw))
}

/// Writes one JSON line.
async fn send<W: AsyncWrite + Unpin>(w: &mut W, v: &Value) -> Result<(), DiscoverError> {
    let mut line = serde_json::to_vec(v).map_err(|e| DiscoverError::msg(e.to_string()))?;
    line.push(b'\n');
    w.write_all(&line)
        .await
        .map_err(|e| DiscoverError::msg(e.to_string()))?;
    w.flush()
        .await
        .map_err(|e| DiscoverError::msg(e.to_string()))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ClaudeModel {
    #[serde(deserialize_with = "null_default")]
    value: String,
    #[serde(rename = "displayName", deserialize_with = "null_default")]
    label: String,
    #[serde(deserialize_with = "null_default")]
    description: String,
    #[serde(rename = "supportsEffort", deserialize_with = "null_default")]
    supports_effort: bool,
    #[serde(rename = "supportedEffortLevels", deserialize_with = "null_default")]
    efforts: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ClaudeInner {
    #[serde(deserialize_with = "null_default")]
    models: Vec<ClaudeModel>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ClaudeResponse {
    #[serde(deserialize_with = "null_default")]
    subtype: String,
    #[serde(deserialize_with = "null_default")]
    request_id: String,
    #[serde(deserialize_with = "null_default")]
    response: ClaudeInner,
}

/// A field that is present, even as `null`.
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

/// One line from either protocol (both decode into one struct).
#[derive(Deserialize, Default)]
#[serde(default)]
struct Message {
    #[serde(rename = "type", deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    id: i64,
    #[serde(deserialize_with = "present")]
    error: Option<Value>,
    #[serde(deserialize_with = "present")]
    result: Option<Value>,
    #[serde(deserialize_with = "null_default")]
    response: ClaudeResponse,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CodexEffort {
    #[serde(rename = "reasoningEffort", deserialize_with = "null_default")]
    effort: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CodexModel {
    #[serde(deserialize_with = "null_default")]
    model: String,
    #[serde(rename = "displayName", deserialize_with = "null_default")]
    label: String,
    #[serde(rename = "isDefault", deserialize_with = "null_default")]
    default: bool,
    #[serde(deserialize_with = "null_default")]
    hidden: bool,
    #[serde(
        rename = "supportedReasoningEfforts",
        deserialize_with = "null_default"
    )]
    efforts: Vec<CodexEffort>,
    #[serde(rename = "defaultReasoningEffort", deserialize_with = "null_default")]
    default_effort: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CodexPage {
    #[serde(deserialize_with = "null_default")]
    data: Vec<CodexModel>,
    #[serde(rename = "nextCursor")]
    next_cursor: Option<String>,
}

/// Asks a running `discovery_argv` process for its models: Claude Code's
/// `initialize` control request, or Codex app-server's `model/list` pages.
pub async fn list_over_stdio<W, R>(
    name: &str,
    input: &mut W,
    mut output: R,
) -> Result<Vec<Model>, DiscoverError>
where
    W: AsyncWrite + Unpin,
    R: AsyncBufRead + Unpin,
{
    if name == HARNESS_ANTIGRAVITY {
        return parse_agy_output(output).await;
    }
    if name == HARNESS_CLAUDE_CODE {
        send(
            input,
            &json!({"type": "control_request", "request_id": "models", "request": {"subtype": "initialize"}}),
        )
        .await?;
    } else {
        send(
            input,
            &json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "vesper_models", "version": "1.0"}, "capabilities": {}}}),
        )
        .await?;
    }
    let mut out: Vec<Model> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut cursors: HashSet<String> = HashSet::new();
    let mut id: i64 = 2;
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = (&mut output)
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut line)
            .await
            .map_err(|_| DiscoverError::msg(ENDED))?;
        // EOF, or a line past the scanner's limit, ends the listing.
        if n == 0 || (n as u64 > MAX_LINE && line.last() != Some(&b'\n')) {
            return Err(DiscoverError::msg(ENDED));
        }
        let text = trim_line(&line);
        let msg: Message = serde_json::from_slice(text)
            .map_err(|_| DiscoverError::msg("invalid harness discovery response"))?;
        if name == HARNESS_CLAUDE_CODE {
            if msg.kind != "control_response" || msg.response.request_id != "models" {
                continue;
            }
            if msg.response.subtype != "success" {
                return Err(DiscoverError::msg("local harness initialization failed"));
            }
            for m in msg.response.response.models {
                if !m.value.is_empty() && seen.insert(m.value.clone()) {
                    let efforts = if m.supports_effort {
                        known_efforts(&m.efforts)
                    } else {
                        Vec::new()
                    };
                    out.push(Model {
                        default: m.value == "default",
                        label: versioned_label(&m.label, &m.description),
                        id: m.value,
                        efforts,
                        default_effort: String::new(),
                    });
                }
            }
            return Ok(normalize_local_models(out));
        }
        if msg.id == 0 {
            continue; // An app-server notification.
        }
        if msg.error.as_ref().is_some_and(|e| !e.is_null()) {
            return Err(DiscoverError::msg("local harness model discovery failed"));
        }
        if msg.id == 1 {
            send(input, &json!({"method": "initialized"})).await?;
            send(
                input,
                &json!({"id": id, "method": "model/list", "params": {"limit": 100, "includeHidden": false}}),
            )
            .await?;
            continue;
        }
        if msg.id != id {
            continue;
        }
        let page: CodexPage = match msg.result {
            Some(Value::Null) => CodexPage::default(),
            Some(v) => {
                serde_json::from_value(v).map_err(|_| DiscoverError::msg("invalid model list"))?
            }
            None => return Err(DiscoverError::msg("invalid model list")),
        };
        for m in page.data {
            if !m.model.is_empty() && !m.hidden && seen.insert(m.model.clone()) {
                let levels: Vec<&str> = m.efforts.iter().map(|e| e.effort.as_str()).collect();
                let efforts = known_efforts(&levels);
                let default_effort = if efforts.contains(&m.default_effort) {
                    m.default_effort
                } else {
                    String::new()
                };
                out.push(Model {
                    id: m.model,
                    label: m.label,
                    default: m.default,
                    efforts,
                    default_effort,
                });
            }
        }
        let cursor = match page.next_cursor {
            Some(c) if !c.is_empty() => c,
            _ => return Ok(normalize_local_models(out)),
        };
        if !cursors.insert(cursor.clone()) {
            return Err(DiscoverError::msg("invalid model pagination"));
        }
        id += 1;
        send(
            input,
            &json!({"id": id, "method": "model/list", "params": {"limit": 100, "includeHidden": false, "cursor": cursor}}),
        )
        .await?;
    }
}

/// A line without its terminator, as `bufio.ScanLines` yields it.
fn trim_line(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// Names a Claude Code alias by the model it resolves to. The CLI labels
/// aliases without a version ("Fable") and leads the description with it
/// ("Fable 5.2 · Most capable…"); which version an alias means changes with
/// the CLI release. A description that doesn't start with
/// "<label> <version>" leaves the label as it is.
fn versioned_label(label: &str, description: &str) -> String {
    let name = description
        .split_once(" · ")
        .map_or(description, |(n, _)| n);
    let version = name.strip_prefix(&format!("{label} ")[..]);
    match version {
        Some(v)
            if !label.is_empty()
                && !v.is_empty()
                && v.trim_matches(|c: char| c.is_ascii_digit() || c == '.')
                    .is_empty() =>
        {
            name.to_string()
        }
        _ => label.to_string(),
    }
}

/// Whether an Antigravity catalog entry is an "Orchestrator (...)" wrapper
/// model. Those delegate internally and overlap with Vesper's own subagent
/// system, so they are omitted from model pickers.
pub(crate) fn is_antigravity_orchestrator_model(id: &str, label: &str) -> bool {
    let trimmed = label.trim();
    let prefix = "orchestrator";
    if trimmed.len() >= prefix.len()
        && trimmed.is_char_boundary(prefix.len())
        && trimmed[..prefix.len()].eq_ignore_ascii_case(prefix)
        && trimmed[prefix.len()..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric())
    {
        return true;
    }
    id.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok.eq_ignore_ascii_case(prefix))
}

/// Drops Antigravity orchestrator wrapper models and keeps the single-default
/// invariant intact if a removed model was marked default.
pub(crate) fn filter_antigravity_models(models: Vec<Model>) -> Vec<Model> {
    let filtered: Vec<Model> = models
        .into_iter()
        .filter(|m| !is_antigravity_orchestrator_model(&m.id, &m.label))
        .collect();
    normalize_local_models(filtered)
}

/// Fills empty labels with the ID and keeps exactly one default (the first
/// marked, else the first model).
fn normalize_local_models(mut models: Vec<Model>) -> Vec<Model> {
    let mut has_default = false;
    for m in &mut models {
        if m.label.is_empty() {
            m.label = m.id.clone();
        }
        if m.default {
            if has_default {
                m.default = false;
            }
            has_default = true;
        }
    }
    if !has_default && let Some(first) = models.first_mut() {
        first.default = true;
    }
    models
}

#[allow(clippy::expect_used)]
fn re(p: &str) -> Regex {
    Regex::new(p).expect("static chatmodels regex")
}

/// What `agy models` leads a model line with, such as
/// `gemini-4-carbon-medium`. Headings, blank lines and prose don't match.
static AGY_MODEL_SLUG: LazyLock<Regex> = LazyLock::new(|| re(r"^[a-z0-9][a-z0-9._-]*$"));
static AGY_LABEL_EFFORT: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)[\t\n\f\r ]*\((low|medium|high|xhigh|extra[\t\n\f\r ]*high|max)\)$"));

/// Reads `agy models` output: one variant per line, its slug first (often
/// `<base>-<effort>`), then an optional description such as
/// `Gemini 4 Carbon (Medium)`. Effort variants share one base model in
/// `agy -p --model <base> --effort <level>`, so they merge into one model
/// with efforts, matching Vesper's model and effort selectors to the CLI.
pub fn parse_agy_models(text: &str) -> Result<Vec<Model>, DiscoverError> {
    let mut groups: Vec<(Model, Vec<&'static str>)> = Vec::new();
    let mut by_id: HashMap<String, usize> = HashMap::new();
    let mut seen_slugs: HashSet<&str> = HashSet::new();
    for raw in text.lines() {
        if raw.len() > MAX_AGY_LINE {
            return Err(DiscoverError::msg("bufio.Scanner: token too long"));
        }
        let line = raw.trim();
        let is_default = line.starts_with('*') || line.to_lowercase().contains("(default)");
        let line = line.trim_start_matches(['*', '-', '•', ' ']).trim();
        let (slug, rest) = match line.find([' ', '\t']) {
            Some(i) => (&line[..i], line[i + 1..].trim()),
            None => (line, ""),
        };
        if !AGY_MODEL_SLUG.is_match(slug)
            || !slug.contains(|c: char| c == '-' || c.is_ascii_digit())
            || !seen_slugs.insert(slug)
        {
            continue;
        }
        let cut = cut_effort_suffix(slug);
        let (id, effort) = cut.unwrap_or((slug, ""));
        let mut label = rest.replace("(default)", "").trim().to_string();
        if cut.is_some() {
            label = AGY_LABEL_EFFORT.replace_all(&label, "").trim().to_string();
        }
        let gi = match by_id.get(id) {
            Some(&gi) => {
                if groups[gi].0.label.is_empty() && !label.is_empty() {
                    groups[gi].0.label = label;
                }
                gi
            }
            None => {
                by_id.insert(id.to_string(), groups.len());
                groups.push((
                    Model {
                        id: id.to_string(),
                        label,
                        ..Model::default()
                    },
                    Vec::new(),
                ));
                groups.len() - 1
            }
        };
        let (model, efforts) = &mut groups[gi];
        if is_default {
            model.default = true;
            if cut.is_some() && model.default_effort.is_empty() {
                model.default_effort = effort.to_string();
            }
        }
        if cut.is_some() {
            efforts.push(effort);
        }
    }
    if groups.is_empty() {
        return Err(DiscoverError::msg("agy listed no models"));
    }
    let out: Vec<Model> = groups
        .into_iter()
        .map(|(mut m, efforts)| {
            m.efforts = known_efforts(&efforts);
            m
        })
        .collect();
    let out = filter_antigravity_models(out);
    if out.is_empty() {
        return Err(DiscoverError::msg("agy listed no models"));
    }
    Ok(out)
}
