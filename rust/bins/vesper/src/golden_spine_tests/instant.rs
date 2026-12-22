//! Opt-in live spike. Only fixed, synthetic, tool-free prompts may leave this
//! disposable test instance. Never install this executor on a real node.

use super::*;
use anyhow::{Context, Result, ensure};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Mutex as AsyncMutex;
use tokio::time::timeout;
use vesper_harness::agentdef::{OPTION_NO_TOOLS, Resolved};
use vesper_harness::core::{Harness, Invocation, Turn as Prompt, TurnResult, Workspace};
use vesper_harness::registry::for_name;
use vesper_harness::session::{
    LineReader, LocalSpawner, PersistentSession, ProcessHandle, SessionCallbacks, SessionIo,
    Spawner,
};
use vesper_node::{HarnessOutputPump, TurnRedactor, harness_usage};
use vesper_node_proto::RunnerTurnEvent;

mod probe;
use probe::{Probe, counters};

const PRIME: &str = "Reply with only the word OK.";
type Cases = [(&'static str, &'static str); 4];
// Temporary, tool-free chats exercise the model output before the
// fulfillment pass. The regular loopback tests cover resource binding.
const COMPOSITIONS: Cases = [
    ("Weather in Portland oregon", "<weather"),
    (
        "Compare Dua Lipa’s Future Nostalgia and Radical Optimism.",
        "<image",
    ),
    ("Just text, no graphics. What is a studio album?", "album"),
    (
        "What happens if I invest $500 a month? Let me adjust the time and return.",
        "<slider",
    ),
];

// Reserved example domains stand in for verified research. These trials
// check source selection and markup only, without giving a CLI any tools.
const IMAGES: Cases = [
    (
        "Illustrate a fictional car comparison with photos. Use exactly these supplied sources, a direct photo https://example.org/gt.jpg and a publisher page https://example.org/ev . Label the cars GT and EV.",
        "<image",
    ),
    (
        "Show a photo of a fictional lake with a short caption. Use the supplied publisher page https://example.org/lake as the image source.",
        "<image",
    ),
    ("Text only, no images or web. What is a photo?", "photo"),
    (
        "Compare Dua Lipa's Future Nostalgia and Radical Optimism with album covers. Use the built-in catalog.",
        "<image",
    ),
];

const VISUALS: Cases = [
    (
        "Make an interactive bar chart comparing $4 tickets with a $48 pass. Add a stepper for rides, starting at 9.",
        "<chart",
    ),
    (
        "Show a timeline of the launch, landing and return of Apollo 11.",
        "<timeline",
    ),
    (
        "Draw a diagram showing a browser calling an API that queries a database.",
        "<diagram",
    ),
    (
        "Plot these places on a map with labeled pins. Seattle (47.6062, -122.3321) and Tacoma (47.2529, -122.4443).",
        "<map",
    ),
];

const CAFE: Cases = [
    (
        "My new cafe is called Juniper. In two sentences, suggest a slogan including its name and explain it.",
        "juniper",
    ),
    (
        "What was the cafe called? Answer in a short sentence.",
        "juniper",
    ),
    (
        "If I sell 7 coffees at 4 dollars each, what do I earn before expenses? Give the number in digits and explain briefly.",
        "28",
    ),
    (
        "Write a one-sentence opening invitation using the cafe name from earlier.",
        "juniper",
    ),
];

const BOOKS: Cases = [
    (
        "I run a bookshop called Marigold. Suggest a tagline with its name and explain your choice in two sentences.",
        "marigold",
    ),
    (
        "Remind me of the shop name in a short sentence.",
        "marigold",
    ),
    (
        "What does a customer pay for 6 books priced at 8 dollars each? Give the answer in digits and explain briefly.",
        "48",
    ),
    (
        "Draft a one-sentence invitation to a reading using the shop name from earlier.",
        "marigold",
    ),
];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    OneShot,
    Stream,
    Instant,
    Ready,
    Plus,
    Abandon,
}

struct Trial {
    cases: &'static Cases,
    local_url: Option<String>,
    mode: Mode,
    harness: String,
    model: String,
    effort: String,
    workspace: Workspace,
    chat: OnceLock<String>,
    session: AsyncMutex<Option<Open>>,
    probe: Arc<Mutex<Probe>>,
    lead: Duration,
    turns: usize,
}

struct Open {
    session: Box<dyn PersistentSession>,
    _child: Child,
}

// Closing the pipes alone doesn't stop a CLI waiting on the network.
struct Child(Box<dyn ProcessHandle>);
impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

async fn launch(mut inv: Invocation, dir: &str) -> Result<(Child, SessionIo)> {
    // Never inherit the parent turn's prompt, policy token, MCP servers or keys.
    for key in ["HOME", "USER", "LOGNAME", "PATH", "TMPDIR", "LANG"] {
        if let Ok(value) = std::env::var(key) {
            inv.env.insert(key.into(), value);
        }
    }
    let mut proc = LocalSpawner { inherit_env: false }.spawn(&inv, dir).await?;
    tokio::spawn(async move {
        let _ = tokio::io::copy(&mut proc.stderr, &mut tokio::io::sink()).await;
    });
    Ok((
        Child(proc.handle),
        SessionIo {
            stdin: proc.stdin,
            stdout: proc.stdout,
        },
    ))
}

impl Trial {
    fn prompt(&self, body: &str) -> Prompt {
        let mut spec = Resolved {
            harness: self.harness.clone(),
            model: self.model.clone(),
            ..Default::default()
        };
        spec.harness_options
            .insert(OPTION_NO_TOOLS.into(), "true".into());
        spec.harness_options
            .insert("sandbox".into(), "read-only".into());
        if !self.effort.is_empty() {
            spec.harness_options
                .insert("effort".into(), self.effort.clone());
        }
        if let Some(url) = &self.local_url {
            spec.harness_options
                .insert("local_base_url".into(), url.clone());
        }
        let mut system_append = String::new();
        let mut prompt = body.to_owned();
        if (self.cases == &COMPOSITIONS || self.cases == &VISUALS || self.cases == &IMAGES)
            && !body.is_empty()
        {
            system_append.push_str("Answer briefly in Vesper. Use the native display even when tools are disabled. Never invent live facts.\n");
            system_append
                .push_str(vesper_runner::agents::assistant::ASSISTANT_RICH_REPLIES_SECTION);
            vesper_runner::engine::turn_compiler::composition::guide_turn(&mut prompt, true);
        }
        Prompt {
            spec,
            system_append,
            prompt,
            ..Default::default()
        }
    }

    async fn open(&self, cancel: CancellationToken) -> Result<Open> {
        let adapter = for_name(&self.harness)?;
        let persistent = adapter
            .as_persistent()
            .context("persistent sessions unavailable")?;
        // Opening a chat must never send draft text.
        let init = self.prompt("");
        let inv = persistent.session_invocation(&self.workspace, &init)?;
        let (child, io) = launch(inv, &self.workspace.dir).await?;
        let session = persistent
            .open_session(
                cancel,
                io,
                &self.workspace,
                &init,
                SessionCallbacks::default(),
            )
            .await?;
        Ok(Open {
            session,
            _child: child,
        })
    }

    async fn one_shot(
        &self,
        ctx: &TurnExecutionContext,
        adapter: &dyn Harness,
        mut turn: Prompt,
    ) -> Result<TurnResult> {
        turn.session_id = ctx.spec.resume_session_id.clone().unwrap_or_default();
        let inv = adapter.invocation(&self.workspace, &turn)?;
        let mut pump = HarnessOutputPump::new(TurnRedactor::builder().env(&inv.env).build(), true);
        let (child, io) = launch(inv, &self.workspace.dir).await?;
        drop(io.stdin);
        let mut parser = adapter.new_parser(&self.model);
        let mut lines = LineReader::new(io.stdout);
        while let Some(line) = lines.next(&ctx.cancel).await? {
            pump.harness_line(parser.as_mut(), std::str::from_utf8(&line)?, &ctx.event_tx);
        }
        let code = child.0.wait().await?;
        ensure!(code == 0, "one-shot CLI exit {code}");
        Ok(parser.result())
    }

    async fn run(&self, ctx: TurnExecutionContext) -> Result<TurnSettlement> {
        ensure!(
            ctx.spec.chat_id.as_ref() == self.chat.get() && self.chat.get().is_some(),
            "unexpected chat"
        );
        ensure!(
            ctx.spec.attachment_digests.is_empty() && ctx.spec.repo_checkouts.is_empty(),
            "unexpected context"
        );
        let index = usize::try_from(ctx.spec.seq - 1)?;
        let (body, _) = self.cases.get(index).context("unexpected turn")?;
        ensure!(ctx.spec.prompt.contains(body), "unexpected prompt");
        // No injected titles, previous chats, persona documents, policy tokens or
        // repository files. Only fixed questions and the shared display guide
        // for the visual suites reach the real CLI.
        let turn = self.prompt(body);
        let result = if self.mode == Mode::OneShot {
            let adapter = for_name(&self.harness)?;
            self.one_shot(&ctx, adapter.as_ref(), turn).await?
        } else {
            let mut slot = self.session.lock().await;
            let mut open = match slot.take() {
                Some(session) => session,
                None if index == 0 && self.mode == Mode::Stream => {
                    self.open(ctx.cancel.clone()).await?
                }
                None => anyhow::bail!("lost session, refusing to discard context"),
            };
            ensure!(open.session.alive(), "session exited");
            let tx = ctx.event_tx.clone();
            let streamed = Arc::new(AtomicBool::new(false));
            let seen = Arc::clone(&streamed);
            let callbacks = Probe::callbacks(&self.probe, move |delta| {
                seen.store(true, Ordering::Relaxed);
                let _ = tx.send(RunnerTurnEvent::TextDelta {
                    delta: delta.into(),
                });
            });
            {
                let mut probe = self.probe.lock().unwrap();
                probe.call_ms = Some(
                    probe
                        .start
                        .context("missing Send time")?
                        .elapsed()
                        .as_millis(),
                );
            }
            let res = open
                .session
                .run_turn(ctx.cancel.clone(), &turn, callbacks)
                .await?;
            ensure!(!res.is_error, "session turn failed");
            if !streamed.load(Ordering::Relaxed) {
                // Adapters without incremental prose can still deliver a whole answer.
                ctx.event_tx.send(RunnerTurnEvent::TextDelta {
                    delta: res.final_text.clone(),
                })?;
            }
            *slot = Some(open);
            res
        };
        ensure!(
            !result.is_error && !result.final_text.trim().is_empty(),
            "empty or failed turn"
        );
        ensure!(
            result.usage.tool_calls == 0,
            "tool-free trial called a tool"
        );
        self.probe.lock().unwrap().usage = counters(&result.usage);
        Ok(TurnSettlement {
            usage: harness_usage(&result, true),
            session_id: (!result.session_id.is_empty()).then_some(result.session_id),
            exit_code: Some(0),
            final_text: result.final_text,
            ..TurnSettlement::default()
        })
    }
}

impl TurnExecutor for Trial {
    fn execute_turn<'a>(&'a self, ctx: TurnExecutionContext) -> vesper_node::BoxTurnFuture<'a> {
        Box::pin(async move {
            match timeout(Duration::from_secs(18), self.run(ctx)).await {
                Ok(Ok(result)) => Ok(result),
                failed => {
                    let reason = match failed {
                        Err(_) => "turn timed out".into(),
                        Ok(Err(err)) => format!("{err:#}"),
                        _ => unreachable!(),
                    };
                    eprintln!("instant spike failed: {reason}");
                    Ok(TurnSettlement {
                        exit_code: Some(1),
                        error: Some("instant trial failed".into()),
                        ..Default::default()
                    })
                }
            }
        })
    }
}

#[derive(Default)]
struct Observation {
    text: String,
    word_ms: Option<u128>,
    chunks: usize,
}

impl Observation {
    fn feed(&mut self, delta: &str, elapsed: Duration) {
        if delta.is_empty() {
            return;
        }
        self.chunks += 1;
        self.text.push_str(delta);
        // Ignore empty events, whitespace, partial words and formatting.
        let ready = self
            .text
            .trim_start()
            .split_inclusive(char::is_whitespace)
            .any(|word| {
                word.ends_with(char::is_whitespace) && word.chars().any(char::is_alphanumeric)
            });
        if ready {
            self.word_ms.get_or_insert(elapsed.as_millis());
        }
    }
}

#[test]
fn first_word_requires_readable_content_and_a_boundary() {
    let mut seen = Observation::default();
    for chunk in ["", "  ", "## ", "Juni", "per"] {
        seen.feed(chunk, Duration::from_millis(100));
        assert!(seen.word_ms.is_none());
    }
    seen.feed(" opens", Duration::from_millis(270));
    seen.feed(" today.", Duration::from_millis(420));
    assert_eq!(seen.word_ms, Some(270));
}

async fn measure(spine: &Spine, trial: &Trial) -> Result<()> {
    if let Some(url) = &trial.local_url {
        // The test database has no users' local provider configuration.
        sqlx::query(
            "INSERT INTO local_model_providers
                (id, workspace_id, name, kind, base_url, default_model, fast_model,
                 deep_model, enabled, auto_fallback, background_tasks_local)
             VALUES ($1, $2, 'Spike loopback', 'openai_compat', $3, $4, $4, '', true, false, false)"
        ).bind(Uuid::new_v4()).bind(spine.workspace_id).bind(url).bind(&trial.model)
            .execute(&spine.pool).await?;
    }
    let chat = spine
        .runs
        .start_chat(
            spine.workspace_id,
            spine.user_id,
            ChatInput {
                harness: trial.harness.clone(),
                title: "Synthetic latency trial".into(),
                temporary: true,
                no_repo: true,
                ..ChatInput::default()
            },
        )
        .await?;
    let id = chat.id;
    let chat_id = id.to_string();
    trial.chat.set(chat_id.clone()).expect("one chat per trial");

    // The simulated person presses Send on a timer even if the warmup is
    // unfinished. The executor waits on the same session slot in that case.
    if matches!(trial.mode, Mode::Ready | Mode::Plus | Mode::Abandon) {
        let started = Instant::now();
        let deadline = tokio::time::Instant::from_std(started + trial.lead);
        let mut slot = trial.session.lock().await;
        let prepare = async {
            let cancel = CancellationToken::new();
            let mut open = trial.open(cancel.clone()).await?;
            let opened = started.elapsed();
            open.session
                .prepare_model(cancel.clone(), &trial.prompt("").spec)
                .await?;
            let configured = started.elapsed();
            let mut usage = Value::Null;
            let mut prime_ms = None;
            if matches!(trial.mode, Mode::Plus | Mode::Abandon) {
                // This is a disposable session. The inference lives in CLI
                // history, but never posts a message or delta to the chat.
                let result = open
                    .session
                    .run_turn(cancel, &trial.prompt(PRIME), SessionCallbacks::default())
                    .await?;
                prime_ms = Some((started.elapsed() - configured).as_millis());
                usage = counters(&result.usage);
                ensure!(
                    !result.is_error
                        && result.usage.tool_calls == 0
                        && result
                            .final_text
                            .trim()
                            .trim_end_matches('.')
                            .eq_ignore_ascii_case("OK"),
                    "invalid preparatory response"
                );
            }
            let ready = started.elapsed();
            *slot = Some(open);
            drop(slot);
            println!(
                "PREP {}",
                json!({
                    "lead_ms":trial.lead.as_millis(), "open_ms":opened.as_millis(),
                    "config_ms":(configured-opened).as_millis(), "prime_ms":prime_ms,
                    "ready_ms":ready.as_millis(), "usage":usage,
                })
            );
            Ok::<_, anyhow::Error>(())
        };
        let prepare = async { timeout(Duration::from_secs(18), prepare).await? };
        if trial.mode == Mode::Abandon {
            return prepare.await;
        }
        let send = async {
            tokio::time::sleep_until(deadline).await;
            messages(spine, trial, id, 0).await
        };
        tokio::try_join!(prepare, send)?;
        return Ok(());
    }
    let mut preopen_ms = 0;
    if trial.mode == Mode::Instant {
        let before = Instant::now();
        let open = timeout(
            Duration::from_secs(15),
            trial.open(CancellationToken::new()),
        )
        .await??;
        preopen_ms = before.elapsed().as_millis();
        *trial.session.lock().await = Some(open);
    }
    messages(spine, trial, id, preopen_ms).await
}

async fn messages(spine: &Spine, trial: &Trial, id: Uuid, mut preopen_ms: u128) -> Result<()> {
    let chat_id = id.to_string();
    for (index, &(body, expected)) in trial.cases.iter().take(trial.turns).enumerate() {
        let seq = i32::try_from(index + 1)?;
        let mut stream = spine.hub.subscribe().expect("subscribe");
        let mut msg = ChatMessageInput::default();
        msg.body = body.into();
        msg.delivery_id = Some(Uuid::new_v4());
        let start = Instant::now();
        *trial.probe.lock().unwrap() = Probe::new(start);
        let mut seen = Observation::default();
        let send = async {
            spine
                .runs
                .post_chat_message(spine.workspace_id, spine.user_id, id, msg)
                .await?;
            let run = spine.run_id(id).await;
            let settled = spine.settled_turn(run, seq).await;
            ensure!(settled.exit_code == Some(0), "turn {seq} failed");
            Ok::<_, anyhow::Error>(spine.reply(settled.id).await)
        };
        tokio::pin!(send);
        let reply = loop {
            tokio::select! {
                biased;
                frame = stream.next() => {
                    let frame = frame.context("SSE disconnected")?;
                    let Some(data) = frame.strip_prefix("data:") else {continue};
                    let event: Value = serde_json::from_str(data.trim())?;
                    if event["type"] == "chat.delta" && event["chat_id"] == chat_id {
                        seen.feed(event["delta"].as_str().unwrap_or_default(), start.elapsed());
                    }
                }
                response = &mut send => break response?,
            }
        };
        let saved_ms = start.elapsed().as_millis();
        ensure!(
            reply.trim().to_lowercase().contains(expected),
            "turn {seq} failed answer check ({} bytes, ui={}, gallery={}, Markdown image={})",
            reply.len(),
            reply.contains("```ui"),
            reply.contains("```gallery"),
            reply.contains("![")
        );
        if trial.cases == &COMPOSITIONS || trial.cases == &VISUALS || trial.cases == &IMAGES {
            let mut blocks = reply.split("```ui").skip(1);
            if index == 2 && (trial.cases == &COMPOSITIONS || trial.cases == &IMAGES) {
                ensure!(blocks.next().is_none(), "ignored text-only request");
            } else {
                let body = blocks
                    .next()
                    .and_then(|b| b.split_once("```"))
                    .with_context(|| format!(
                        "turn {seq} missing closed ui fence (opened={}, bare={}, other fence={})",
                        reply.contains("```ui"), reply.trim_start().starts_with('<'),
                        reply.contains("```") || reply.contains("~~~")
                    ))?
                    .0;
                let doc = vesper_proto::composition::parse(body, false)
                    .map_err(anyhow::Error::msg)
                    .with_context(|| format!("Invalid markup in trial {seq}"))?;
                if trial.cases == &VISUALS {
                    verify_visual(&doc, index)
                        .with_context(|| format!("Invalid visual in trial {seq}"))?;
                }
                if trial.cases == &IMAGES {
                    verify_images(&doc, index)?;
                }
                let mut count = 0;
                doc.root.walk(&mut |n| {
                    if format!("<{}", n.tag.to_ascii_lowercase()) == expected {
                        count += 1;
                    }
                });
                ensure!(
                    count
                        >= if index == 1 && trial.cases == &COMPOSITIONS {
                            2
                        } else {
                            1
                        },
                    "missing component in answer"
                );
            }
        }
        let recovered = if trial.cases == &COMPOSITIONS {
            vesper_knowledge::composition::recover_estimate(body, &seen.text)
        } else {
            None
        };
        if recovered.is_some() {
            println!("Vesper supplied the requested controls on turn {seq}");
        }
        ensure!(
            recovered.as_deref().unwrap_or(&seen.text).trim() == reply.trim(),
            "turn {seq} missing, truncated or duplicated stream"
        );
        let first = seen.word_ms.context("no complete word on stream")?;
        println!(
            "SPIKE {}",
            json!({
                "harness":trial.harness, "model":trial.model, "effort":trial.effort,
                "mode":format!("{:?}", trial.mode), "seq":seq, "preopen_ms":preopen_ms,
                "word_ms":first, "saved_ms":saved_ms, "chunks":seen.chunks,
                "probe":trial.probe.lock().unwrap().sample(),
            })
        );
        preopen_ms = 0;
    }
    Ok(())
}

fn verify_images(doc: &vesper_proto::composition::Document, index: usize) -> Result<()> {
    let mut images = Vec::new();
    doc.root.walk(&mut |n| {
        if n.tag == "Image" {
            images.push((
                n.get("url").to_owned(),
                n.get("artist").to_owned(),
                n.get("query").to_owned(),
            ));
        }
    });
    if index == 3 {
        for title in ["Future Nostalgia", "Radical Optimism"] {
            ensure!(
                images
                    .iter()
                    .any(|(u, a, q)| u.is_empty() && a == "Dua Lipa" && q == title),
                "missing catalog request for {title}"
            );
        }
    } else {
        let supplied: Vec<_> = IMAGES[index]
            .0
            .split_whitespace()
            .filter(|s| s.starts_with("https://"))
            .collect();
        ensure!(
            images.len() == supplied.len()
                && supplied
                    .iter()
                    .all(|u| images.iter().any(|(url, _, _)| url == u)),
            "missing or invented image URL"
        );
    }
    Ok(())
}

fn verify_visual(doc: &vesper_proto::composition::Document, index: usize) -> Result<()> {
    use vesper_client_rich_blocks::{charts, comparisons, composed, graphs};
    let values = composed::initial(doc).map_err(anyhow::Error::msg)?;
    let mut nodes = Vec::new();
    doc.root.walk(&mut |n| nodes.push(n.clone()));
    let find = |tag: &str| {
        nodes
            .iter()
            .find(|n| n.tag == tag)
            .with_context(|| format!("Missing {tag}"))
    };
    let source = |n: &composed::Node, vars: &composed::Values| {
        composed::visual_source(n, vars)
            .map(|(_, raw)| raw)
            .map_err(anyhow::Error::msg)
    };
    match index {
        0 => {
            let chart = find("Chart")?;
            let stepper = find("Stepper")?;
            let name = stepper.get("bind");
            let mut next = values.clone();
            let range = composed::Range::read(stepper).context("Missing bounds")?;
            next.insert(name.to_owned(), range.snap(values[name] + range.step));
            let parse = |v| charts::parse_rb_chart(v).map_err(anyhow::Error::from);
            let before = parse(source(chart, &values)?)?;
            let after = parse(source(chart, &next)?)?;
            ensure!(
                before.chart_type == charts::RbChartType::Bar && before.series != after.series,
                "Stepper did not change the bar chart"
            );
        }
        1 => ensure!(
            comparisons::parse_rb_timeline(source(find("Timeline")?, &values)?)?
                .items
                .len()
                >= 3,
            "Missing events"
        ),
        2 => ensure!(
            graphs::parse_rb_graph(source(find("Diagram")?, &values)?)?
                .edges
                .len()
                >= 2,
            "Missing connections"
        ),
        _ => ensure!(
            charts::parse_rb_map(source(find("Map")?, &values)?)?
                .pins
                .len()
                == 2,
            "Missing pins"
        ),
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Live model usage. See spikes/instant-chat/README.md"]
async fn instant_live() -> Result<()> {
    let harness = std::env::var("SPIKE_HARNESS")?;
    let model = std::env::var("SPIKE_MODEL")?;
    let effort = std::env::var("SPIKE_EFFORT").unwrap_or_default();
    let mode = match std::env::var("SPIKE_MODE")?.as_str() {
        "one-shot" => Mode::OneShot,
        "stream" => Mode::Stream,
        "instant" => Mode::Instant,
        "ready" => Mode::Ready,
        "plus" => Mode::Plus,
        "abandon" => Mode::Abandon,
        _ => anyhow::bail!("invalid SPIKE_MODE"),
    };
    let dir = tempfile::tempdir()?;
    let local_url = std::env::var("SPIKE_LOCAL_PORT")
        .ok()
        .map(|port| port.parse::<u16>())
        .transpose()?
        .map(|port| format!("http://127.0.0.1:{port}/v1"));
    let turns = std::env::var("SPIKE_TURNS")
        .unwrap_or_else(|_| "4".into())
        .parse()?;
    ensure!((1..=4).contains(&turns), "expected 1 to 4 turns");
    let lead = std::env::var("SPIKE_LEAD_MS")
        .unwrap_or_else(|_| "3000".into())
        .parse()?;
    let trial = Arc::new(Trial {
        turns,
        lead: Duration::from_millis(lead),
        probe: Arc::new(Mutex::new(Probe::default())),
        local_url,
        cases: if std::env::var("SPIKE_CASES").as_deref() == Ok("composition") {
            &COMPOSITIONS
        } else if std::env::var("SPIKE_CASES").as_deref() == Ok("images") {
            &IMAGES
        } else if std::env::var("SPIKE_CASES").as_deref() == Ok("visuals") {
            &VISUALS
        } else if std::env::var("SPIKE_CASES").as_deref() == Ok("books") {
            &BOOKS
        } else {
            &CAFE
        },
        mode,
        harness,
        model,
        effort,
        workspace: Workspace {
            dir: dir.path().to_string_lossy().into_owned(),
            mcp_url: "http://127.0.0.1:1/mcp".into(),
            ..Workspace::default()
        },
        chat: OnceLock::new(),
        session: AsyncMutex::new(None),
    });
    let spine = Spine::start_with_executor(Some(trial.clone()))
        .await
        .context("TEST_DATABASE_URL is required")?;
    let result = measure(&spine, &trial).await;
    if let Some(mut open) = trial.session.lock().await.take() {
        let _ = timeout(Duration::from_secs(2), open.session.close()).await;
    }
    spine.stop().await;
    result
}
