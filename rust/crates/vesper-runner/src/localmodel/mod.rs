//! Port of `server/internal/localmodel`: local/offline LLM providers
//! (Ollama, MLX, llama.cpp, LM Studio, OpenAI-compatible LAN servers, the
//! Apple FoundationModels bridge), their probing and routing, and the
//! local-only privacy locks.
//!
//! `client.go` (the OpenAI-compatible client and agent loop) and
//! `mcp_bridge.go` (`vesper local-harness`, including the MCP bridge) were
//! ported into [`vesper_harness::local`], because the local harness runs
//! them; they're re-exported here so callers find the whole Go package in
//! one place. `service.go`, which needs Postgres and the secrets box, lives
//! in this module.

pub mod locality;
mod service;
#[cfg(test)]
mod tests;

pub use locality::{
    LocalModelLocality, MeshLocalModelOffer, classify_provider_locality,
    discover_mesh_local_models, is_edge_loopback_url, is_private_mesh_url, is_private_tailnet_url,
    parse_inference_capability, validate_local_only_privacy_target, validate_local_only_provider,
};
pub use service::{
    CatalogModel, PatchProviderInput, PrivacyLockItem, PrivacyLocks, Provider, Service,
    UpsertProviderInput, valid_kind,
};
pub use vesper_harness::local::{
    APPLE_FOUNDATION_TOKEN_ENV, AgentLoopRequest, AgentLoopResult, ChatCompletionRequest,
    ChatCompletionResult, ChatMessage, Client, DiscoveredModel, KIND_APPLE_FOUNDATION, KIND_MLX,
    KIND_OLLAMA, KIND_OPENAI_COMPAT, StreamDelta, StreamEvent, TokenUsage, ToolCall,
    ToolCallFunction, ToolDefinition, ToolExecutor, ToolFunctionSchema, effective_api_key,
    effective_api_key_with, error_message, is_loopback_url, is_read_only_tool, local_mcp_timeout,
    run_cli, validate_local_base_url,
};
