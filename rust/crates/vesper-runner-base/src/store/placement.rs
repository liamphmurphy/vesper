//! Workload placement only narrows or ranks nodes that already qualify.
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_db::models::RunnerNode;

pub const WORKLOADS: [&str; 5] = ["chat", "wisp", "workflow", "trigger", "coding"];

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Automatic,
    Prefer,
    Require,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub mode: Mode,
    #[serde(default)]
    pub targets: Vec<String>,
}

pub fn valid_label(label: &str) -> bool {
    (1..=64).contains(&label.len())
        && label
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

/// Keep discovered labels namespaced so telemetry cannot confer an owner tag.
pub fn labels(node: &RunnerNode) -> Vec<String> {
    let mut labels = node.labels.clone();
    for (key, value) in [
        ("os", &node.os),
        ("arch", &node.arch),
        ("sandbox", &node.sandbox_kind),
    ] {
        if valid_label(value) && value != "unknown" {
            labels.push(format!("{key}={}", value.to_ascii_lowercase()));
        }
    }
    labels
}

impl Placement {
    pub fn validate(&self) -> Result<(), &'static str> {
        if (self.mode == Mode::Automatic) != self.targets.is_empty() || self.targets.len() > 16 {
            return Err(
                "Use no targets for automatic or 1–16 ordered targets for prefer or require",
            );
        }
        for target in &self.targets {
            let valid = if let Some(id) = target.strip_prefix("node:") {
                !id.is_empty()
                    && id.len() <= 200
                    && !id.contains(['\n', '\r', '\0', ','])
                    && id.trim() == id
            } else if let Some(label) = target.strip_prefix("label:") {
                valid_label(label)
                    || label.split_once('=').is_some_and(|(key, v)| {
                        matches!(key, "os" | "arch" | "sandbox") && valid_label(v)
                    })
            } else {
                false
            };
            if !valid {
                return Err("Use node:<runner ID> or label:<runner label> from list_runners");
            }
        }
        Ok(())
    }

    pub fn rank(&self, node: &RunnerNode) -> usize {
        if self.targets.is_empty() {
            return usize::MAX;
        }
        let tags = labels(node);
        self.targets
            .iter()
            .position(|t| {
                t.strip_prefix("node:") == Some(node.id.as_str())
                    || t.strip_prefix("label:")
                        .is_some_and(|l| tags.iter().any(|tag| tag.eq_ignore_ascii_case(l)))
            })
            .unwrap_or(usize::MAX)
    }
    pub fn allows(&self, node: &RunnerNode) -> bool {
        self.mode != Mode::Require || self.rank(node) != usize::MAX
    }
}

/// Resolve against this *turn*, never the shared chat run. A subsequent user
/// message must not inherit the last Wisp's constraints (or vice versa).
pub async fn for_turn(
    conn: &mut PgConnection,
    run: Uuid,
    turn: Option<Uuid>,
) -> sqlx::Result<Placement> {
    let policy: Option<sqlx::types::Json<Placement>> = sqlx::query_scalar(
        "SELECT COALESCE(w.placement,d.placement)
         FROM runs r
         LEFT JOIN LATERAL (SELECT id FROM run_turns WHERE run_id=r.id
            AND (id=$2 OR ($2 IS NULL AND status='pending')) ORDER BY seq LIMIT 1) t ON true
         LEFT JOIN goal_iterations i ON t.id=i.worker_turn_id OR t.id=i.verifier_turn_id
         LEFT JOIN goal_runs g ON g.id=i.goal_run_id AND (g.surface IN ('persona_task','wisp') OR g.lifetime='standing')
         LEFT JOIN wisp_placements w ON w.goal_id=g.id
         LEFT JOIN runner_placement_defaults d ON d.workspace_id=r.workspace_id AND d.workload=CASE
            WHEN g.id IS NOT NULL THEN 'wisp'
            WHEN r.purpose='workflow' THEN CASE WHEN EXISTS(
                SELECT 1 FROM workflow_steps s JOIN workflow_runs f ON f.id=s.run_id
                WHERE s.agent_run_id=r.id AND f.trigger_id IS NOT NULL) THEN 'trigger' ELSE 'workflow' END
            WHEN EXISTS(SELECT 1 FROM chat_sessions c JOIN scheduled_task_runs s ON s.chat_id=c.id
                WHERE c.current_run_id=r.id AND s.finished_at IS NULL) THEN 'workflow'
            WHEN EXISTS(SELECT 1 FROM chat_sessions c WHERE c.current_run_id=r.id AND
                (coalesce(c.repo_url,'')<>'' OR EXISTS(SELECT 1 FROM chat_repositories p WHERE p.chat_id=c.id)))
                OR r.purpose IN ('coding','agent') THEN 'coding'
            WHEN r.purpose='chat' THEN 'chat' END
         WHERE r.id=$1",
    )
    .bind(run)
    .bind(turn)
    .fetch_optional(conn)
    .await?
    .flatten();
    Ok(policy.map(|v| v.0).unwrap_or_default())
}
