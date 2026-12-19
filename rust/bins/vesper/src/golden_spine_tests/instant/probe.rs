//! Test-only observations. Retain times and counters, never raw lines, IDs,
//! prompts, reasoning text or provider credentials in the sample file.
use super::*;
use vesper_harness::core::Usage;

pub(super) fn counters(u: &Usage) -> Value {
    let tokens = u.input_tokens > 0 || u.output_tokens > 0;
    let cost = matches!(u.cost_source.as_str(), "harness" | "computed");
    json!({
        "input":tokens.then_some(u.input_tokens), "output":tokens.then_some(u.output_tokens),
        "cached":(u.cache_reported_input_tokens > 0).then_some(u.cached_tokens),
        "usd":cost.then_some(u.cost_usd), "source":cost.then_some(&u.cost_source),
    })
}

#[derive(Default)]
pub(super) struct Probe {
    pub start: Option<Instant>,
    pub call_ms: Option<u128>,
    pub usage: Value,
    first_delta_ms: Option<u128>,
    first_thought_ms: Option<u128>,
    first_text_ms: Option<u128>,
    last_text_ms: Option<u128>,
    acp: Observation,
}

impl Probe {
    pub fn new(start: Instant) -> Self {
        Self {
            start: Some(start),
            ..Default::default()
        }
    }

    pub fn callbacks(
        probe: &Arc<Mutex<Self>>,
        tx: impl Fn(&str) + Send + Sync + 'static,
    ) -> SessionCallbacks {
        let start = probe.lock().unwrap().start.expect("Send");
        let raw = Arc::clone(probe);
        let text = Arc::clone(probe);
        SessionCallbacks {
            on_raw: Some(Arc::new(move |line| {
                let elapsed = start.elapsed();
                // The raw callback runs on a complete line before the adapter parses it.
                if let Ok(frame) = serde_json::from_slice::<Value>(line)
                    && frame["method"] == "session/update"
                {
                    raw.lock()
                        .unwrap()
                        .update(&frame["params"]["update"], elapsed);
                }
            })),
            on_text_delta: Some(Arc::new(move |delta| {
                if !delta.is_empty() {
                    text.lock()
                        .unwrap()
                        .first_delta_ms
                        .get_or_insert(start.elapsed().as_millis());
                    tx(delta);
                }
            })),
            ..Default::default()
        }
    }

    fn update(&mut self, update: &Value, elapsed: Duration) {
        let ms = elapsed.as_millis();
        match update["sessionUpdate"].as_str() {
            Some("agent_thought_chunk") => {
                self.first_thought_ms.get_or_insert(ms);
            }
            Some("agent_message_chunk") => {
                let delta = update["content"]["text"].as_str().unwrap_or_default();
                if !delta.is_empty() {
                    self.first_text_ms.get_or_insert(ms);
                    self.last_text_ms = Some(ms);
                    self.acp.feed(delta, elapsed);
                }
            }
            _ => {}
        }
    }

    pub fn sample(&self) -> Value {
        json!({
            "call_ms":self.call_ms, "delta_ms":self.first_delta_ms, "usage":self.usage,
            "acp_thought_ms":self.first_thought_ms, "acp_text_ms":self.first_text_ms,
            "acp_word_ms":self.acp.word_ms, "acp_last_ms":self.last_text_ms,
            "acp_chunks":self.acp.chunks,
        })
    }
}

#[test]
fn acp_word_excludes_thoughts_and_waits_for_a_boundary() {
    let mut p = Probe::default();
    for (ms, kind, text) in [
        (2, "agent_thought_chunk", "private thought "),
        (4, "agent_message_chunk", ""),
        (6, "agent_message_chunk", "Jun"),
        (8, "agent_message_chunk", "iper cafe"),
        (9, "agent_message_chunk", " opens"),
    ] {
        p.update(
            &json!({"sessionUpdate":kind, "content":{"text":text}}),
            Duration::from_millis(ms),
        );
    }
    assert_eq!(p.first_thought_ms, Some(2));
    assert_eq!(p.first_text_ms, Some(6));
    assert_eq!(p.acp.word_ms, Some(8));
    assert_eq!(p.last_text_ms, Some(9));
    assert_eq!(p.acp.chunks, 3);
    assert!(!p.sample().to_string().contains("private"));
    assert!(counters(&Usage::default())["usd"].is_null());
}
