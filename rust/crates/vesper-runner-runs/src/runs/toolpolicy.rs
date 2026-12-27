//! Tool-policy checks for harness PreToolUse hooks.
//! The evaluator, scope rules
//! and their unit tests live in [`crate::policy::tool`]; this module
//! re-exports them under their `runs` names and exposes the
//! [`Service`] entry points.

use vesper_core::error::AppError;
use vesper_harness::agentdef::Resolved;

use super::{Caller, Service};
use crate::policy::tool::{PolicyCaller, ToolPolicyService};
pub use crate::policy::tool::{
    ToolCheck, ToolDecision, is_image_outbox_tool, is_image_tool_name, is_web_tool, repo_path,
    tool_scopes, write_targets,
};

impl Service {
    fn tool_policy(&self) -> ToolPolicyService {
        let mut svc = ToolPolicyService::new(self.pool.clone())
            .with_poll_interval(self.poll_interval())
            .with_auto_cache(std::sync::Arc::clone(&self.auto_turn_cache));
        if let Some(classifier) = &self.tool_classifier {
            svc = svc.with_classifier(std::sync::Arc::clone(classifier));
        }
        svc
    }

    /// Evaluates a tool call against the run's frozen definition and the
    /// agent's live state.
    pub async fn check_tool(
        &self,
        c: &Caller,
        check: &ToolCheck,
    ) -> Result<ToolDecision, AppError> {
        self.tool_policy()
            .check_tool(&policy_caller(c), check)
            .await
            .map_err(AppError::internal)
    }

    /// Like [`Service::check_tool`] but evaluates against `spec` instead of the
    /// run's stored definition (in-turn subagents).
    pub async fn check_tool_with_spec(
        &self,
        c: &Caller,
        spec: &Resolved,
        check: &ToolCheck,
    ) -> Result<ToolDecision, AppError> {
        self.tool_policy()
            .check_tool_with_spec(&policy_caller(c), spec, check)
            .await
            .map_err(AppError::internal)
    }
}

fn policy_caller(c: &Caller) -> PolicyCaller {
    PolicyCaller {
        workspace_id: c.agent.workspace_id,
        agent_id: c.agent.id,
        run_id: c.run_id,
    }
}
