//! A single completion for any chat harness. Never delegate the turn, its
//! credentials, tool definitions or history to the inference node.
use std::collections::BTreeSet;
use std::time::Duration;

use serde_json::{Value, json};
use vesper_proto::runner_node::{NodeJobKind, NodeJobRequest};
use vesper_runner::localmodel::locality::{
    LocalModelLocality, mesh_inference_model, validate_local_only_privacy_target,
};

use super::{
    McpError, ToolContext, ToolDef, ToolRegistry, Uuid, person_chat_scope, require_local_models,
};

pub(super) fn register(reg: &mut ToolRegistry) {
    reg.register(ToolDef::new(
        "mesh_inference",
        "Only on explicit user request, send a single prompt to an enrolled workspace runner using an exact mesh_capabilities entry from list_local_models. Never send secrets. No tools, history or cloud fallback.",
        json!({"type":"object","additionalProperties":false,
            "properties":{"capability":{"type":"string"},"prompt":{"type":"string","maxLength":32768}},
            "required":["capability","prompt"]}),
        true,
        infer,
    ));
}

fn offers(ctx: &ToolContext) -> impl Iterator<Item = (String, String)> {
    let ws = ctx.caller.agent.workspace_id;
    ctx.deps
        .node_jobs
        .iter()
        .flat_map(move |jobs| jobs.inference_nodes(ws))
        .filter(|node| {
            chrono::Utc::now() - node.last_heartbeat_at
                < chrono::Duration::seconds(vesper_db::runner_nodes::NODE_HEARTBEAT_STALE_SECS)
        })
        .flat_map(|node| {
            node.capabilities
                .into_iter()
                .filter(|cap| mesh_inference_model(cap).is_some())
                .map(move |cap| (node.node_id.clone(), cap))
        })
}

pub(super) fn capabilities(ctx: &ToolContext) -> BTreeSet<String> {
    offers(ctx).map(|(_, cap)| cap).collect()
}

async fn infer(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let scope = person_chat_scope(&ctx.deps, &ctx.caller, "mesh_inference").await?;
    let jobs = ctx
        .deps
        .node_jobs
        .as_ref()
        .ok_or_else(|| McpError::conflict("Mesh inference is disabled"))?;
    let svc = require_local_models(&ctx.deps)?;
    let ws = ctx.caller.agent.workspace_id;
    // Node-reported tailnet addresses do not prove this link is private.
    for persona in [scope.persona_id, Some(ctx.caller.agent.id)] {
        let (locked, _) = svc
            .effective_local_only(ws, scope.space_id, persona, Some(scope.chat_id))
            .await?;
        validate_local_only_privacy_target(LocalModelLocality::Mesh, locked, false)?;
    }
    let cap = args["capability"]
        .as_str()
        .ok_or_else(|| McpError::invalid("Missing capability"))?;
    let prompt = args["prompt"]
        .as_str()
        .filter(|p| !p.trim().is_empty() && p.len() <= 32768)
        .ok_or_else(|| McpError::invalid("Expected 1–32768 bytes of prompt text"))?;
    let (node, _) = offers(&ctx)
        .find(|(_, offer)| offer == cap)
        .ok_or_else(|| McpError::conflict("No available runner offers this exact model"))?;
    let req = NodeJobRequest {
        job_id: Uuid::now_v7().to_string(),
        workspace_id: ws.to_string(),
        kind: NodeJobKind::Inference,
        payload: json!({"capability":cap,"prompt":prompt}),
        secrets: Default::default(),
    };
    let result = jobs
        .dispatch_to_node(&node, req, None, Duration::from_secs(90))
        .await
        .map_err(|err| McpError::conflict(err.to_string()))?;
    if !result.ok || result.kind != NodeJobKind::Inference || !result.output["content"].is_string()
    {
        return Err(McpError::conflict("Mesh inference failed"));
    }
    let content = bounded_content(result.output["content"].as_str().unwrap_or_default());
    Ok(json!({"capability":cap,"content":content,"usage":sanitized_usage(&result.output["usage"])}))
}

/// The node is not trusted to bound its own reply, and this text lands in the
/// caller's context.
const MAX_CONTENT_BYTES: usize = 64 * 1024;
const MAX_TOKEN_COUNT: u64 = 10_000_000;

fn bounded_content(content: &str) -> String {
    if content.len() <= MAX_CONTENT_BYTES {
        return content.to_owned();
    }
    let mut end = MAX_CONTENT_BYTES;
    while !content.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n[truncated: reply exceeded {MAX_CONTENT_BYTES} bytes]",
        &content[..end]
    )
}

/// Keeps only the three token counters, as plain integers in a sane range.
fn sanitized_usage(raw: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for key in ["prompt_tokens", "completion_tokens", "total_tokens"] {
        if let Some(n) = raw[key].as_u64().filter(|n| *n <= MAX_TOKEN_COUNT) {
            out.insert(key.to_owned(), json!(n));
        }
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_is_capped_on_a_char_boundary() {
        let long = "é".repeat(MAX_CONTENT_BYTES);
        let out = bounded_content(&long);
        assert!(out.len() < MAX_CONTENT_BYTES + 100);
        assert!(out.contains("[truncated"));
        assert_eq!(bounded_content("short"), "short");
    }

    #[test]
    fn usage_keeps_only_sane_counters() {
        let out = sanitized_usage(&json!({
            "prompt_tokens": 12, "completion_tokens": -5, "total_tokens": 1e18,
            "evil": "x", "nested": {"a": 1}
        }));
        assert_eq!(out, json!({"prompt_tokens": 12}));
        assert_eq!(sanitized_usage(&json!("junk")), json!({}));
    }
}
