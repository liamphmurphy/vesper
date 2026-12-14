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
    Ok(json!({"capability":cap,"content":result.output["content"],"usage":result.output["usage"]}))
}
