//! Shell AST scope classification and tool-policy evaluation.

pub mod command_explain;
pub mod command_risk;
pub mod host_command;
pub mod shell;
pub mod tool;
pub mod tool_classifier;

pub use shell::shell_scopes;
pub use tool::{
    MAX_WORKFLOW_IMAGES_PER_STEP, PURPOSE_CHAT, PURPOSE_LEARNING, PURPOSE_RESEARCH,
    PURPOSE_SPACE_COORDINATOR, PURPOSE_WORKFLOW, PolicyCaller, ToolCheck, ToolDecision,
    ToolPolicyService, canonical_json_bytes, is_chat_purpose, is_image_outbox_tool,
    is_image_tool_name, is_web_tool, repo_path, search_result_links, tool_scopes, write_targets,
};
pub use tool_classifier::{
    AutoTurnCache, CLASSIFIER_TIMEOUT, ClassifierCardMeta, ClassifierPreference, ClassifierRequest,
    ClassifierVerdict, MAX_CLASSIFIER_CALLS_PER_TURN, MAX_CLASSIFIER_COMMAND_CHARS, Stage1Decision,
    ToolClassifierBackend,
};
