//! Background APNs dispatcher: listens on Postgres `vesper_changes`
//! notifications, debounces bursts, diffs open Needs You items against a
//! per-user seen set, and delivers new alerts and Live Activity updates via
//! [`Service`].

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use uuid::Uuid;

use crate::hub::{CHANNEL, RECONNECT_DELAY};

use super::live_activity::TrackedLiveRun;
use super::service::Service;
use super::{
    ActionTarget, Alert, CATEGORY_APPROVAL, CATEGORY_INFO, CATEGORY_PUSH_REQUEST,
    CATEGORY_QUESTION, PushError, clip_text,
};

/// Debounce window before running [`Dispatcher::sync_all`] after a qualifying
/// `vesper_changes` notification.
pub const DISPATCHER_DEBOUNCE: Duration = Duration::from_millis(500);

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "approval" => "Approval needed",
        "goal_paused" => "Wisp needs you",
        "question" => "Question",
        "blocked" => "Run failed",
        "stalled" => "Run stalled",
        "pr_ci_failed" => "CI failed",
        "pr_review_comments" => "Review comments",
        "mockup" => "Mockup review",
        "planning" => "Proposal",
        "review" => "Review ready",
        "dispatch" => "Ready to start",
        "mention" => "Mention",
        "suggestion" => "Wiki edit",
        "workflow_gate" => "Workflow gate",
        "scheduled" => "Scheduled task",
        "connector_approval" => "Connector approval",
        "secret_approval" => "Secret approval",
        "secret_expiring" => "Secret expiring",
        "push_request" => "Push request",
        _ => "Vesper",
    }
}

#[derive(Default)]
pub(crate) struct DispatcherState {
    pub(crate) initialized: HashMap<Uuid, bool>,
    pub(crate) seen: HashMap<Uuid, HashSet<String>>,
    pub(crate) live_baseline_done: HashMap<Uuid, bool>,
    pub(crate) tracked_runs: HashMap<Uuid, HashMap<Uuid, TrackedLiveRun>>,
}

/// Listens to Postgres `vesper_changes` notifications and pushes newly
/// appearing Needs You items and Live Activity transitions to registered
/// companion devices via [`Service`].
///
/// On startup, it seeds its seen-set silently without sending pushes so
/// restarting Vesper never floods the person's iPhone with already-open items.
pub struct Dispatcher {
    pool: PgPool,
    service: Arc<Service>,
    channel: Arc<str>,
    state: Mutex<DispatcherState>,
}

impl std::fmt::Debug for Dispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dispatcher")
            .field("channel", &self.channel)
            .finish_non_exhaustive()
    }
}

impl Dispatcher {
    pub fn new(pool: PgPool, service: Arc<Service>) -> Self {
        Self::with_channel(pool, service, CHANNEL)
    }

    /// Creates a dispatcher listening on a custom Postgres NOTIFY channel
    /// (useful in tests to avoid cross-talk).
    pub fn with_channel(pool: PgPool, service: Arc<Service>, channel: &str) -> Self {
        Self {
            pool,
            service,
            channel: Arc::from(channel),
            state: Mutex::new(DispatcherState::default()),
        }
    }

    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub(crate) fn service(&self) -> &Service {
        &self.service
    }

    pub(crate) fn lock_state(&self) -> MutexGuard<'_, DispatcherState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Listens on `vesper_changes` until `shutdown` resolves, seeding the
    /// baseline immediately on startup and reconnecting 1s after any listener
    /// error.
    pub async fn run<F>(&self, shutdown: F)
    where
        F: Future<Output = ()>,
    {
        let mut shutdown = std::pin::pin!(shutdown);
        tokio::select! {
            () = &mut shutdown => return,
            () = self.sync_all() => {}
        }
        loop {
            tokio::select! {
                () = &mut shutdown => return,
                () = self.listen() => {}
            }
            tokio::select! {
                () = &mut shutdown => return,
                () = tokio::time::sleep(RECONNECT_DELAY) => {}
            }
        }
    }

    /// Opens one `LISTEN` connection and runs the debounced sync loop until
    /// the connection drops. Dropping the future (or returning on disconnect)
    /// immediately cancels any armed debounce timer so no leaked background
    /// task can fire after reconnect.
    pub(crate) async fn listen(&self) {
        let Ok(mut listener) = PgListener::connect_with(&self.pool).await else {
            return;
        };
        listener.eager_reconnect(false);
        if listener.listen(&self.channel).await.is_err() {
            return;
        }

        let mut debounce: Option<Pin<Box<tokio::time::Sleep>>> = None;
        loop {
            tokio::select! {
                res = listener.try_recv() => {
                    match res {
                        Ok(Some(n)) => {
                            if should_trigger_push_sync(n.payload()) {
                                debounce = Some(Box::pin(tokio::time::sleep(DISPATCHER_DEBOUNCE)));
                            }
                        }
                        Ok(None) | Err(_) => return,
                    }
                }
                () = async {
                    if let Some(sleep) = debounce.as_mut() {
                        sleep.await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    debounce = None;
                    self.sync_all().await;
                }
            }
        }
    }

    /// Scans every `(workspace, user)` pair that has at least one active
    /// APNs-enabled companion device and delivers any newly appeared Needs You
    /// alerts and Live Activity updates.
    pub async fn sync_all(&self) {
        let targets = match self.list_active_targets().await {
            Ok(t) => t,
            Err(err) => {
                tracing::warn!(error = %err, "push dispatcher target lookup failed");
                return;
            }
        };
        for t in targets {
            if let Err(err) = self.sync_user(t.workspace_id, t.user_id).await
                && !err.is_not_configured()
                && !err.is_disabled()
            {
                tracing::warn!(
                    workspace_id = %t.workspace_id,
                    user_id = %t.user_id,
                    error = %err,
                    "push dispatcher sync failed"
                );
            }
            if let Err(err) = self
                .sync_live_activities_user(t.workspace_id, t.user_id)
                .await
                && !err.is_not_configured()
                && !err.is_disabled()
            {
                tracing::warn!(
                    workspace_id = %t.workspace_id,
                    user_id = %t.user_id,
                    error = %err,
                    "push dispatcher live activity sync failed"
                );
            }
        }
    }

    async fn list_active_targets(&self) -> Result<Vec<WorkspaceUserTarget>, PushError> {
        let rows = sqlx::query_as::<_, WorkspaceUserTarget>(
            "SELECT DISTINCT u.workspace_id, cd.user_id
             FROM companion_devices cd
             JOIN users u ON u.id = cd.user_id
             WHERE cd.revoked_at IS NULL
               AND (
                 cd.apns_token <> ''
                 OR cd.live_activity_start_token <> ''
                 OR EXISTS (
                     SELECT 1 FROM companion_live_activity_tokens lat WHERE lat.device_id = cd.id
                 )
               )",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Diffs current open Needs You items + pending push requests for one user
    /// against the seen-set and dispatches any new items.
    pub async fn sync_user(&self, workspace_id: Uuid, user_id: Uuid) -> Result<(), PushError> {
        let inbox_rows = self.list_inbox(workspace_id, user_id).await?;
        let push_rows = self
            .list_pending_push_requests(workspace_id, user_id)
            .await?;

        let alerts = collect_alerts(&inbox_rows, &push_rows);
        let active_ids: HashSet<String> = alerts.iter().map(|a| a.id.clone()).collect();

        let to_send = {
            let mut st = self.lock_state();
            let baseline_done = st.initialized.get(&user_id).copied().unwrap_or(false);
            let user_seen = st.seen.entry(user_id).or_default();
            user_seen.retain(|id| active_ids.contains(id));

            let mut to_send = Vec::new();
            if !baseline_done {
                for a in &alerts {
                    user_seen.insert(a.id.clone());
                }
                st.initialized.insert(user_id, true);
            } else {
                for a in alerts {
                    if !user_seen.contains(&a.id) {
                        to_send.push(a);
                    }
                }
            }
            to_send
        };

        let mut errs: Vec<String> = Vec::new();
        for a in to_send {
            let results = match self.service.send_to_user(workspace_id, user_id, &a).await {
                Ok(r) => r,
                Err(err) => {
                    if err.is_not_configured() || err.is_disabled() {
                        return Err(err);
                    }
                    errs.push(err.to_string());
                    continue;
                }
            };
            if !results.is_empty() && !results.iter().any(|r| r.sent) {
                errs.push(format!(
                    "apns delivery failed for alert {}: {}",
                    a.id, results[0].error
                ));
                continue;
            }
            let mut st = self.lock_state();
            st.seen.entry(user_id).or_default().insert(a.id);
        }

        if !errs.is_empty() {
            return Err(PushError::DeliveryFailed(errs.join("\n")));
        }
        Ok(())
    }

    async fn list_inbox(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
    ) -> Result<Vec<InboxAlertRow>, PushError> {
        let rows = sqlx::query_as::<_, InboxAlertRow>(LIST_INBOX_SQL)
            .bind(workspace_id)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows)
    }

    async fn list_pending_push_requests(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
    ) -> Result<Vec<PendingPushRequestRow>, PushError> {
        let rows = sqlx::query_as::<_, PendingPushRequestRow>(
            "SELECT p.id, p.chat_id, p.repo_url, p.branch, p.title, p.created_at
             FROM push_requests p
             JOIN chat_sessions c ON c.id = p.chat_id
             WHERE p.workspace_id = $1 AND p.user_id = $2 AND p.state IN ('staging', 'pending', 'pushing')
             ORDER BY p.created_at DESC, p.id DESC
             LIMIT 100",
        )
        .bind(workspace_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }
}

#[derive(Debug, sqlx::FromRow)]
struct WorkspaceUserTarget {
    workspace_id: Uuid,
    user_id: Uuid,
}

/// Subset of `ListInbox` columns used to build APNs alerts.
#[derive(Debug, Clone, Default, sqlx::FromRow)]
pub struct InboxAlertRow {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub href: String,
    pub ticket_key: String,
    pub created_at: DateTime<Utc>,
    pub resolved: bool,
    pub run_id: Option<Uuid>,
    pub agent_handle: String,
    pub agent_name: String,
    pub read: bool,
}

/// Subset of `ListPendingPushRequests` columns used to build APNs alerts.
#[derive(Debug, Clone, Default, sqlx::FromRow)]
pub struct PendingPushRequestRow {
    pub id: Uuid,
    pub chat_id: Uuid,
    pub repo_url: String,
    pub branch: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
}

/// Filters noisy realtime events (like streaming token deltas) so APNs sync
/// only runs when Needs You state can actually change.
pub fn should_trigger_push_sync(payload: &str) -> bool {
    #[derive(Deserialize)]
    struct Msg {
        #[serde(default, rename = "type")]
        event_type: String,
    }
    let Ok(msg) = serde_json::from_str::<Msg>(payload) else {
        return false;
    };
    if msg.event_type == "reset" {
        return true;
    }
    let entity = msg
        .event_type
        .split_once('.')
        .map_or(msg.event_type.as_str(), |(e, _)| e);
    matches!(
        entity,
        "inbox"
            | "approval"
            | "run"
            | "plan"
            | "ticket"
            | "workflow"
            | "pr_feedback"
            | "scheduled"
            | "push_request"
            | "chat"
    )
}

/// Builds user-facing APNs [`Alert`]s from open inbox rows and pending push
/// requests, computing the shared badge count across both.
pub fn collect_alerts(
    inbox_rows: &[InboxAlertRow],
    push_rows: &[PendingPushRequestRow],
) -> Vec<Alert> {
    let mut badge_count: i64 = 0;
    for r in inbox_rows {
        if !r.resolved && !r.read && is_needs_you_kind(&r.kind, &r.summary) {
            badge_count += 1;
        }
    }
    badge_count += push_rows.len() as i64;

    let mut out = Vec::new();
    for r in inbox_rows {
        if r.resolved || r.read || !is_needs_you_kind(&r.kind, &r.summary) {
            continue;
        }
        let label = kind_label(&r.kind);
        let mut parts: Vec<String> = Vec::new();
        if !r.agent_name.trim().is_empty() {
            parts.push(r.agent_name.trim().to_owned());
        }
        if !r.ticket_key.trim().is_empty() {
            parts.push(r.ticket_key.trim().to_owned());
        }
        if !r.summary.trim().is_empty() {
            parts.push(clip_text(&r.summary, 180));
        }
        let body = if parts.is_empty() {
            "Open in Vesper".to_owned()
        } else {
            parts.join(" · ")
        };

        let href = if r.href.is_empty() {
            "/inbox".to_owned()
        } else {
            r.href.clone()
        };
        let run_id = r
            .run_id
            .filter(|id| !id.is_nil())
            .map(|id| id.to_string())
            .unwrap_or_default();

        let category = if r.kind == "approval" && r.id.starts_with("approval:") {
            // Only run approvals are companion-callable; connector/secret
            // approvals stay Mac Touch ID-gated.
            CATEGORY_APPROVAL
        } else if r.kind == "question"
            && !r.ticket_key.trim().is_empty()
            && !r.agent_handle.trim().is_empty()
        {
            CATEGORY_QUESTION
        } else {
            CATEGORY_INFO
        };

        let thread_id = if !r.ticket_key.trim().is_empty() {
            format!("ticket:{}", r.ticket_key.trim())
        } else if !run_id.is_empty() {
            format!("run:{run_id}")
        } else {
            String::new()
        };

        let sig = format!("{}:{}", r.id, r.created_at.timestamp_millis());
        out.push(Alert {
            id: sig,
            title: format!("{label}: {}", clip_text(&r.title, 90)),
            body,
            badge: badge_count,
            category: category.to_owned(),
            thread_id,
            collapse_id: r.id.clone(),
            target: ActionTarget {
                item_id: r.id.clone(),
                kind: r.kind.clone(),
                href,
                run_id,
                ticket_key: r.ticket_key.clone(),
                agent_handle: r.agent_handle.clone(),
                push_request_id: String::new(),
            },
            created_at: Some(r.created_at),
        });
    }

    for pr in push_rows {
        let title = if pr.title.trim().is_empty() {
            pr.branch.as_str()
        } else {
            pr.title.trim()
        };
        let body = if pr.repo_url.trim().is_empty() {
            pr.branch.clone()
        } else {
            format!("{} · {}", pr.branch, pr.repo_url)
        };
        let id = format!("push_request:{}", pr.id);
        out.push(Alert {
            id: format!("{id}:{}", pr.created_at.timestamp_millis()),
            title: format!("Push request: {}", clip_text(title, 90)),
            body: clip_text(&body, 180),
            badge: badge_count,
            category: CATEGORY_PUSH_REQUEST.to_owned(),
            thread_id: format!("chat:{}", pr.chat_id),
            collapse_id: id.clone(),
            target: ActionTarget {
                item_id: id,
                kind: "push_request".to_owned(),
                href: format!("/chat/{}", pr.chat_id),
                run_id: String::new(),
                ticket_key: String::new(),
                agent_handle: String::new(),
                push_request_id: pr.id.to_string(),
            },
            created_at: Some(pr.created_at),
        });
    }

    out
}

/// Reports whether an inbox item kind requires user attention.
pub fn is_needs_you_kind(kind: &str, summary: &str) -> bool {
    match kind {
        "merged" | "pr_approved" => false,
        "scheduled" => summary.starts_with("Failed: "),
        "mention" => summary.contains('?'),
        _ => true,
    }
}

/// The inbox query, with `$1 = workspace_id`, `$2 = user_id` (unfiltered by project/space).
const LIST_INBOX_SQL: &str = "
WITH items AS (
 SELECT ('approval:'||a.id)::text AS id, 'approval'::text AS kind,
 coalesce(nullif(cs.title, ''), 'Chat')::text AS title, a.action_summary AS summary,
 ('/chat/'||cs.id)::text AS href, ''::text AS project, ''::text AS ticket_key, a.created_at,
 a.state <> 'pending' AS resolved, a.agent_id, a.run_id, NULL::uuid AS artifact_id, cs.id::uuid AS chat_id, cs.space_id::uuid AS space_id
 FROM approval_requests a JOIN chat_sessions cs ON cs.id=a.chat_id
 WHERE a.workspace_id=$1 AND cs.created_by=$2
 UNION ALL
 SELECT ('pr_ci_failed:push:'||pr.id)::text, 'pr_ci_failed'::text,
 coalesce(nullif(pr.title,''), nullif(cs.title,''), 'Pull request')::text,
 ('PR #'||coalesce(pr.pr_number::text,'')||' has '||pf.failed_checks_count||' failing CI check'||CASE WHEN pf.failed_checks_count=1 THEN '' ELSE 's' END)::text,
 ('/chat/'||pr.chat_id)::text, ''::text, ''::text, coalesce(pf.ci_failed_at, pf.updated_at)::timestamptz, false,
 pr.agent_id, pr.run_id, NULL::uuid, cs.id::uuid, cs.space_id::uuid
 FROM push_requests pr JOIN chat_sessions cs ON cs.id=pr.chat_id
 JOIN pr_feedback pf ON pf.workspace_id=pr.workspace_id AND pf.pr_url=pr.pr_url
 WHERE pr.workspace_id=$1 AND pr.user_id=$2
 AND NOT cs.archived AND pr.state='pushed' AND pr.pr_url IS NOT NULL AND coalesce(pr.pr_state, 'open') IN ('open', 'draft')
 AND pf.ci_state='failing' AND pf.failed_checks_count > 0
 UNION ALL
 SELECT ('pr_review_comments:push:'||pr.id)::text, 'pr_review_comments'::text,
 coalesce(nullif(pr.title,''), nullif(cs.title,''), 'Pull request')::text,
 ('PR #'||coalesce(pr.pr_number::text,'')||' has '||pf.unresolved_threads||' unresolved review comment'||CASE WHEN pf.unresolved_threads=1 THEN '' ELSE 's' END)::text,
 ('/chat/'||pr.chat_id)::text, ''::text, ''::text, coalesce(pf.review_updated_at, pf.updated_at)::timestamptz, false,
 pr.agent_id, pr.run_id, NULL::uuid, cs.id::uuid, cs.space_id::uuid
 FROM push_requests pr JOIN chat_sessions cs ON cs.id=pr.chat_id
 JOIN pr_feedback pf ON pf.workspace_id=pr.workspace_id AND pf.pr_url=pr.pr_url
 WHERE pr.workspace_id=$1 AND pr.user_id=$2
 AND NOT cs.archived AND pr.state='pushed' AND pr.pr_url IS NOT NULL AND coalesce(pr.pr_state, 'open') IN ('open', 'draft')
 AND pf.unresolved_threads > 0
 UNION ALL
 SELECT 'pr_approved:'||g.id||':'||(extract(epoch FROM g.approved_at)*1000)::bigint,'pr_approved',g.title,
 'Pull request '||g.repository||'#'||g.number||' approved'||CASE WHEN g.approver<>'' THEN ' by '||g.approver ELSE '' END,
 g.url,'','',g.approved_at,false,NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid
 FROM github_pr_approvals g
 WHERE g.workspace_id=$1 AND g.approved_at>now()-interval '14 days'
 UNION ALL
 SELECT 'suggestion:'||v.id,'suggestion',ar.title,v.note,'/wiki/'||ar.path,'','',v.created_at,v.state<>'suggested',
 CASE WHEN v.created_by_type='agent' THEN v.created_by_id END,NULL::uuid,ar.id,NULL::uuid,NULL::uuid
 FROM artifact_versions v JOIN artifacts ar ON ar.id=v.artifact_id
 WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ar.workspace_id=$1 AND v.state IN ('suggested','published','rejected') AND (v.based_on_version_id IS NOT NULL OR v.state <> 'published')
 UNION ALL
 SELECT 'mockup:'||v.id,'mockup',ar.title,
 CASE v.review_state WHEN 'pending' THEN 'Mockup '||v.label||' is waiting for your approval'
 WHEN 'approved' THEN 'Mockup '||v.label||' approved' ELSE 'Changes requested on mockup '||v.label END,
 '/artifacts/'||ar.id||'/review','','',
 v.created_at,(v.review_state<>'pending' OR v.id<>ar.current_version_id),
 CASE WHEN v.created_by_type='agent' THEN v.created_by_id END,NULL::uuid,ar.id,NULL::uuid,NULL::uuid
 FROM artifact_versions v JOIN artifacts ar ON ar.id=v.artifact_id
 WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ar.workspace_id=$1 AND ar.type='mockup' AND v.review_state IS NOT NULL
 UNION ALL
 SELECT 'scheduled:'||r.id,'scheduled',st.name,CASE WHEN r.state='failed' THEN 'Failed: '||r.error ELSE left(r.summary,240) END,
 coalesce(CASE WHEN st.kind='custom_app' THEN coalesce('/apps/'||ca.slug,'/scheduled') WHEN r.workflow_run_id IS NOT NULL THEN '/workflows/runs/'||r.workflow_run_id WHEN r.chat_id IS NOT NULL AND r.trigger_message_id IS NOT NULL THEN '/chat/'||r.chat_id||'?message='||r.trigger_message_id ELSE '/chat/'||r.chat_id END,'/scheduled'),'','',r.finished_at,false,NULL::uuid,NULL::uuid,NULL::uuid,r.chat_id::uuid,cs.space_id::uuid
 FROM scheduled_task_runs r JOIN scheduled_tasks st ON st.id=r.task_id LEFT JOIN custom_apps ca ON ca.id=st.custom_app_id LEFT JOIN chat_sessions cs ON cs.id=r.chat_id
 WHERE st.workspace_id=$1 AND st.user_id=$2 AND r.finished_at IS NOT NULL
 AND ((st.kind='custom_app' AND r.state='failed') OR (st.kind<>'custom_app' AND r.state IN ('done','failed')))
 UNION ALL
 SELECT 'connector_approval:'||a.id,'connector_approval',cn.name,'Wants to use '||a.tool,'/chat/'||a.chat_id,'','',a.created_at,a.state<>'pending',NULL::uuid,NULL::uuid,NULL::uuid,cs.id::uuid,cs.space_id::uuid
 FROM connector_approvals a JOIN connectors cn ON cn.id=a.connector_id LEFT JOIN chat_sessions cs ON cs.id=a.chat_id
 WHERE a.workspace_id=$1 AND a.user_id=$2 AND a.state='pending'
 UNION ALL
 SELECT 'secret_approval:'||a.id,'secret_approval',us.name,'Wants to send '||a.method||' to '||coalesce(substring(a.url FROM '^[a-z]+://([^/?#]+)'),a.url),'/chat/'||a.chat_id,'','',a.created_at,a.state<>'pending',NULL::uuid,NULL::uuid,NULL::uuid,cs.id::uuid,cs.space_id::uuid
 FROM user_secret_approvals a JOIN user_secrets us ON us.id=a.secret_id LEFT JOIN chat_sessions cs ON cs.id=a.chat_id
 WHERE a.workspace_id=$1 AND a.user_id=$2 AND a.state='pending'
 UNION ALL
 SELECT 'vm_dep_approval:'||r.id,'vm_dep_approval',
 CASE
   WHEN r.kind='capability' THEN 'VM capability: '||r.capability
   WHEN r.kind='space_packages' THEN 'Update Space Nix packages'
   WHEN r.kind='space_resources' THEN 'Update Space resource limits'
   ELSE 'Install '||coalesce(array_length(r.packages,1),0)::text||' Nix package(s)'
 END,
 coalesce(nullif(r.reason,''), CASE WHEN r.kind='capability' THEN 'Wants to enable '||r.capability ELSE array_to_string(r.packages, ', ') END),
 '/chat/'||r.chat_id,'','',r.created_at,r.state<>'pending',NULL::uuid,r.run_id,NULL::uuid,cs.id::uuid,cs.space_id::uuid
 FROM vm_dependency_requests r LEFT JOIN chat_sessions cs ON cs.id=r.chat_id
 WHERE r.workspace_id=$1 AND r.user_id=$2 AND r.state='pending'
 UNION ALL
 SELECT 'secret_expiring:'||us.id||':'||extract(epoch FROM us.expires_at)::bigint,'secret_expiring',us.name,
 CASE WHEN us.expires_at<=now() THEN 'Expired. Replace it to keep using it.' ELSE 'Expires within a day. Replace it to keep using it.' END,
 '/settings?section=secrets&tab=api&secret='||us.id,'','',us.expires_at-interval '1 day',false,NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid
 FROM user_secrets us
 WHERE us.workspace_id=$1 AND us.user_id=$2 AND us.expires_at<now()+interval '1 day'
 UNION ALL
 SELECT 'workflow_gate:'||s.id,'workflow_gate',wr.name,'A workflow step is waiting for your approval','/workflows/runs/'||wr.id,'','',s.created_at,s.state<>'waiting',NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid
 FROM workflow_steps s JOIN workflow_runs wr ON wr.id=s.run_id
 WHERE wr.workspace_id=$1 AND wr.user_id=$2 AND (s.state='waiting' OR s.decision<>'')
 UNION ALL
 SELECT ('budget_paused:'||cs.id)::text, 'budget_paused'::text,
 coalesce(nullif(cs.title, ''), 'Child thread')::text,
 CASE cs.budget_paused_reason
   WHEN 'rate_limit' THEN 'Paused after hitting a provider rate limit — continue when ready or stop & summarize'
   ELSE 'Paused after reaching its token budget cap (' || coalesce(cs.token_budget_cap::text, 'cap') || ' tokens) — continue with more tokens or stop & summarize'
 END::text,
 ('/chat/'||cs.id)::text, ''::text, ''::text, cs.updated_at,
 (cs.coordinator_state <> 'paused_budget'), cs.agent_id, cs.current_run_id, NULL::uuid, cs.id::uuid, cs.space_id::uuid
 FROM chat_sessions cs
 WHERE cs.workspace_id=$1 AND cs.created_by=$2
   AND cs.parent_coordinator_chat_id IS NOT NULL AND NOT cs.archived
   AND cs.coordinator_state='paused_budget'
 UNION ALL
 SELECT ('space_memory_proposal:'||smp.id)::text, 'space_memory_proposal'::text,
 smp.title::text,
 coalesce(nullif(smp.why, ''), left(smp.fact, 240))::text,
 ('/spaces/'||smp.space_id)::text, ''::text, ''::text, smp.created_at,
 (smp.state <> 'pending'), NULL::uuid, smp.run_id, NULL::uuid, smp.coordinator_chat_id::uuid, smp.space_id::uuid
 FROM space_memory_proposals smp
 WHERE smp.workspace_id=$1 AND smp.user_id=$2 AND smp.state='pending'
 UNION ALL
 SELECT ('skill_proposal:'||sp.id)::text, 'skill_proposal'::text,
 CASE sp.kind
   WHEN 'curator_cleanup' THEN 'Remove stale skill: '||sp.name
   WHEN 'auto_mined' THEN 'Learned skill: '||sp.name
   ELSE 'Skill proposal: '||sp.name
 END::text,
 coalesce(nullif(sp.evidence_summary,''), nullif(sp.rationale,''), left(sp.description, 240))::text,
 CASE
   WHEN sp.chat_id IS NOT NULL THEN '/chat/'||sp.chat_id
   WHEN sp.scope='space' AND sp.target_id<>'' THEN '/spaces/'||sp.target_id
   ELSE '/settings?section=personas'
 END::text,
 ''::text, ''::text, sp.created_at,
 (sp.status <> 'pending'), NULL::uuid, sp.source_run_id, NULL::uuid, sp.chat_id::uuid, cs.space_id::uuid
 FROM skill_proposals sp LEFT JOIN chat_sessions cs ON cs.id=sp.chat_id
 WHERE sp.workspace_id=$1 AND sp.status='pending'
   AND (sp.chat_id IS NULL OR cs.created_by=$2)
 UNION ALL
 SELECT 'goal_paused:'||g.id, 'goal_paused', g.title,
 coalesce(nullif(g.pause_summary,''),'Open the Persona Stream to review the decision.'),
 '/chat/'||coalesce(g.parent_stream_chat_id, g.chat_id),'','',i.created_at,false,cs.agent_id,NULL::uuid,NULL::uuid,coalesce(g.parent_stream_chat_id, cs.id),cs.space_id
 FROM goal_runs g JOIN chat_sessions cs ON cs.id=g.chat_id
 JOIN goal_iterations i ON i.goal_run_id=g.id AND i.iteration_num=g.current_iteration
 JOIN wisp_settings s ON s.workspace_id=g.workspace_id AND s.user_id=cs.created_by AND s.grant_id=i.wisp_grant
 WHERE g.workspace_id=$1 AND cs.created_by=$2 AND s.enabled AND g.status='paused_needs_you'
   AND (g.lifetime='standing' OR g.surface IN ('persona_task','wisp')) AND i.verdict IN ('needs_you','blocked')
   AND (g.lifetime='bounded' OR i.wake_source<>'release')
)
SELECT items.id, items.kind, items.title, items.summary, items.href, items.ticket_key, items.created_at, items.resolved,
 items.run_id, coalesce(ag.handle,'')::text AS agent_handle, coalesce(ag.name,'')::text AS agent_name,
 false::boolean AS read
FROM items LEFT JOIN inbox_reads rd ON rd.user_id=$2 AND rd.item_id=items.id
LEFT JOIN agents ag ON ag.id=items.agent_id
WHERE (rd.read_at IS NULL OR rd.read_at<items.created_at)
ORDER BY items.resolved,
 CASE WHEN items.kind IN ('merged','pr_approved') OR (items.kind='scheduled' AND items.summary NOT LIKE 'Failed: %') THEN 2 WHEN items.kind='mention' THEN 1 ELSE 0 END,
 items.created_at DESC, items.id LIMIT 500
";

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicI32, Ordering};

    use base64::Engine as _;
    use p256::SecretKey;
    use p256::pkcs8::{EncodePrivateKey, LineEnding};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    use vesper_core::secrets::SecretBox;

    use super::*;
    use crate::push::{BoxPushFuture, ConfigInput, ENV_SANDBOX, LiveActivityPush};

    struct FakeNotifier {
        mu: Mutex<FakeState>,
        calls: AtomicI32,
    }

    #[derive(Default)]
    struct FakeState {
        fail_once: HashSet<String>,
        unregistered_devices: HashSet<Uuid>,
        sent_ids: Vec<String>,
        live_events: Vec<String>,
    }

    impl FakeNotifier {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                mu: Mutex::new(FakeState::default()),
                calls: AtomicI32::new(0),
            })
        }

        fn snapshot_sent(&self) -> Vec<String> {
            self.mu.lock().unwrap().sent_ids.clone()
        }
    }

    impl crate::push::DynNotifier for FakeNotifier {
        fn send_alert<'a>(
            &'a self,
            target: &'a crate::push::DeviceTarget,
            alert: &'a Alert,
        ) -> BoxPushFuture<'a> {
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::SeqCst);
                let mut st = self.mu.lock().unwrap();
                if st.unregistered_devices.contains(&target.device_id) {
                    return Err(PushError::Unregistered("Unregistered".into()));
                }
                if st.fail_once.remove(&alert.target.item_id) {
                    return Err(PushError::Http {
                        status: 503,
                        reason: "transient apns 503".into(),
                    });
                }
                st.sent_ids.push(alert.target.item_id.clone());
                Ok(())
            })
        }

        fn supports_live_activity(&self) -> bool {
            true
        }

        fn send_live_activity_push<'a>(
            &'a self,
            _target: &'a crate::push::DeviceTarget,
            push: &'a LiveActivityPush,
        ) -> BoxPushFuture<'a> {
            Box::pin(async move {
                self.mu.lock().unwrap().live_events.push(push.event.clone());
                Ok(())
            })
        }
    }

    #[test]
    fn should_trigger_push_sync_filters_events() {
        assert!(should_trigger_push_sync(r#"{"type":"reset"}"#));
        assert!(should_trigger_push_sync(
            r#"{"type":"push_request.created"}"#
        ));
        assert!(should_trigger_push_sync(r#"{"type":"approval.updated"}"#));
        assert!(should_trigger_push_sync(r#"{"type":"run.state"}"#));
        assert!(!should_trigger_push_sync(r#"{"type":"chat_delta"}"#));
        assert!(!should_trigger_push_sync("not-json"));
    }

    #[test]
    fn collect_alerts_formats_inbox_and_push_requests() {
        let now = DateTime::from_timestamp(1_760_000_000, 0).unwrap();
        let run_id = Uuid::new_v4();
        let inbox = vec![
            InboxAlertRow {
                id: "approval:1".into(),
                kind: "approval".into(),
                title: "Run bash".into(),
                summary: "ls -la".into(),
                href: "/chat/1".into(),
                ticket_key: "PAY-42".into(),
                created_at: now,
                resolved: false,
                run_id: Some(run_id),
                agent_handle: "judy".into(),
                agent_name: "Judy".into(),
                read: false,
            },
            InboxAlertRow {
                id: "merged:2".into(),
                kind: "merged".into(),
                title: "Ignored".into(),
                summary: String::new(),
                href: String::new(),
                ticket_key: String::new(),
                created_at: now,
                resolved: false,
                run_id: None,
                agent_handle: String::new(),
                agent_name: String::new(),
                read: false,
            },
        ];
        let pr_id = Uuid::new_v4();
        let chat_id = Uuid::new_v4();
        let push = vec![PendingPushRequestRow {
            id: pr_id,
            chat_id,
            repo_url: "https://example.com/repo.git".into(),
            branch: "feat/push".into(),
            title: "Add push".into(),
            created_at: now,
        }];

        let alerts = collect_alerts(&inbox, &push);
        assert_eq!(alerts.len(), 2);
        assert_eq!(alerts[0].badge, 2);
        assert_eq!(alerts[0].category, CATEGORY_APPROVAL);
        assert_eq!(alerts[0].title, "Approval needed: Run bash");
        assert_eq!(alerts[0].body, "Judy · PAY-42 · ls -la");
        assert_eq!(alerts[0].thread_id, "ticket:PAY-42");

        assert_eq!(alerts[1].badge, 2);
        assert_eq!(alerts[1].category, CATEGORY_PUSH_REQUEST);
        assert_eq!(alerts[1].title, "Push request: Add push");
        assert_eq!(alerts[1].body, "feat/push · https://example.com/repo.git");
        assert_eq!(alerts[1].thread_id, format!("chat:{chat_id}"));
    }

    async fn seeded_db() -> Option<(vesper_db::testdb::TestDb, Uuid, Uuid)> {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return None,
            Err(e) => panic!("{e}"),
        };
        vesper_db::seed::run(&db.pool, &vesper_db::seed::Options::default(), |_| {
            Ok::<_, std::convert::Infallible>("test-hash".to_owned())
        })
        .await
        .expect("seed");
        let u = vesper_db::identity::get_local_user(&db.pool)
            .await
            .expect("get_local_user")
            .expect("local user");
        Some((db, u.workspace_id, u.id))
    }

    #[test]
    fn wisp_decision_alerts_open_review_without_approval_actions() {
        let item = InboxAlertRow {
            id: "goal_paused:1".into(),
            kind: "goal_paused".into(),
            title: "Build watch".into(),
            summary: "Which repo?".into(),
            href: "/chat/1".into(),
            ticket_key: String::new(),
            created_at: chrono::Utc::now(),
            resolved: false,
            run_id: None,
            agent_handle: String::new(),
            agent_name: String::new(),
            read: false,
        };
        let alerts = collect_alerts(std::slice::from_ref(&item), &[]);
        assert_eq!(alerts[0].category, CATEGORY_INFO);
        assert_eq!(alerts[0].target.href, "/chat/1");
        assert_eq!(alerts[0].id, collect_alerts(&[item], &[])[0].id);
    }

    #[tokio::test]
    async fn service_config_lifecycle_and_410_token_prune() {
        let Some((db, ws, user_id)) = seeded_db().await else {
            return;
        };
        let key_b64 = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
        let sbox = Arc::new(SecretBox::new(&key_b64).unwrap().unwrap());
        use p256::elliptic_curve::Generate;
        let secret = SecretKey::try_generate_from_rng(&mut rand::rngs::SysRng).unwrap();
        let pem = secret.to_pkcs8_pem(LineEnding::LF).unwrap().to_string();

        // Start a mock APNs server that returns 410 Unregistered for device1 and 200 OK for device2.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("http://{addr}");
        let tok1 = "aa".repeat(32);
        let tok2 = "bb".repeat(32);
        let tok1_srv = tok1.clone();
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    return;
                };
                let tok1_srv = tok1_srv.clone();
                tokio::spawn(async move {
                    let mut r = BufReader::new(sock);
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        let path = line
                            .split_whitespace()
                            .nth(1)
                            .unwrap_or_default()
                            .to_owned();
                        let mut content_len = 0usize;
                        loop {
                            let mut h = String::new();
                            r.read_line(&mut h).await.unwrap();
                            let h = h.trim_end();
                            if h.is_empty() {
                                break;
                            }
                            if let Some((k, v)) = h.split_once(':')
                                && k.eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                        let mut buf = vec![0u8; content_len];
                        r.read_exact(&mut buf).await.unwrap();
                        let (status, body) = if path.ends_with(&tok1_srv) {
                            (410, r#"{"reason":"Unregistered"}"#)
                        } else {
                            (200, "")
                        };
                        let resp = format!(
                            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                            body.len()
                        );
                        r.get_mut().write_all(resp.as_bytes()).await.unwrap();
                    }
                });
            }
        });

        let svc = Service::new(db.pool.clone(), Some(sbox));
        let view = svc.get_config(ws, user_id).await.unwrap();
        assert!(!view.configured);

        let saved = svc
            .save_config(
                ws,
                user_id,
                ConfigInput {
                    team_id: "team123456".into(),
                    key_id: "key1234567".into(),
                    bundle_id: String::new(),
                    default_environment: ENV_SANDBOX.into(),
                    enabled: Some(true),
                    private_key_p8: pem,
                },
            )
            .await
            .unwrap();
        assert!(saved.configured);
        assert!(saved.enabled);
        assert_eq!(saved.team_id, "TEAM123456");
        assert_eq!(saved.key_id, "KEY1234567");

        // Insert two companion devices and register tokens.
        let dev1: Uuid = sqlx::query_scalar(
            "INSERT INTO companion_devices (user_id, name, platform, token_hash)
             VALUES ($1, 'Old iPhone', 'ios', '\\x01020304') RETURNING id",
        )
        .bind(user_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let dev2: Uuid = sqlx::query_scalar(
            "INSERT INTO companion_devices (user_id, name, platform, token_hash)
             VALUES ($1, 'New iPhone', 'ios', '\\x05060708') RETURNING id",
        )
        .bind(user_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();

        svc.register_device_token(dev1, &tok1, ENV_SANDBOX)
            .await
            .unwrap();
        svc.register_device_token(dev2, &tok2, ENV_SANDBOX)
            .await
            .unwrap();

        // Exercise real ApnsClient pointed at our mock server via notifier_override.
        let mut apns = crate::push::ApnsClient::new(
            "TEAM123456",
            "KEY1234567",
            crate::push::DEFAULT_BUNDLE_ID,
            p256::ecdsa::SigningKey::from(secret),
        )
        .unwrap();
        apns.production_url = url.clone();
        apns.sandbox_url = url;
        let svc_with_mock =
            Service::new(db.pool.clone(), None).with_notifier_override(Arc::new(apns));

        let results = svc_with_mock.send_test(ws, user_id).await.unwrap();
        assert_eq!(results.len(), 2);
        let r1 = results.iter().find(|r| r.device_id == dev1).unwrap();
        let r2 = results.iter().find(|r| r.device_id == dev2).unwrap();
        assert!(!r1.sent);
        assert!(r1.error.contains("unregistered"));
        assert!(r2.sent);

        // Verify dev1's APNs token was pruned in Postgres while dev2's remains.
        let remaining_tok1: String =
            sqlx::query_scalar("SELECT apns_token FROM companion_devices WHERE id = $1")
                .bind(dev1)
                .fetch_one(&db.pool)
                .await
                .unwrap();
        let remaining_tok2: String =
            sqlx::query_scalar("SELECT apns_token FROM companion_devices WHERE id = $1")
                .bind(dev2)
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(remaining_tok1, "");
        assert_eq!(remaining_tok2, tok2);

        svc.delete_config(ws).await.unwrap();
        assert!(!svc.get_config(ws, user_id).await.unwrap().configured);
        db.close().await;
    }

    #[tokio::test]
    async fn dispatcher_sync_user_retries_failed_continues_and_prunes() {
        let Some((db, ws, user_id)) = seeded_db().await else {
            return;
        };

        sqlx::query(
            "INSERT INTO companion_devices (user_id, name, platform, token_hash, apns_token, apns_environment)
             VALUES ($1, 'Test iPhone', 'ios', '\\x05060708', $2, 'sandbox')",
        )
        .bind(user_id)
        .bind("bb".repeat(32))
        .execute(&db.pool)
        .await
        .unwrap();

        let agent_id: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle)
             VALUES ($1, 'Push Agent', 'push-agent') RETURNING id",
        )
        .bind(ws)
        .fetch_one(&db.pool)
        .await
        .unwrap();

        let chat_id: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model)
             VALUES ($1, 'Retry test', $2, $3, 'codex', 'test') RETURNING id",
        )
        .bind(ws)
        .bind(user_id)
        .bind(agent_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state)
             VALUES ($1, $2, $3, $4, 'https://example.com/repo.git', 'feat/baseline', 'Baseline PR', 'pending')",
        )
        .bind(ws)
        .bind(user_id)
        .bind(chat_id)
        .bind(agent_id)
        .execute(&db.pool)
        .await
        .unwrap();

        let notifier = FakeNotifier::new();
        let svc =
            Arc::new(Service::new(db.pool.clone(), None).with_notifier_override(notifier.clone()));
        let disp = Dispatcher::new(db.pool.clone(), svc);

        // 1. Baseline sync records initial item without sending.
        disp.sync_user(ws, user_id).await.unwrap();
        assert!(notifier.snapshot_sent().is_empty());

        // 2. Insert two new push requests; make pr1 fail once while pr2 succeeds.
        let pr1_id: Uuid = sqlx::query_scalar(
            "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state)
             VALUES ($1, $2, $3, $4, 'https://example.com/repo.git', 'feat/one', 'PR One', 'pending') RETURNING id",
        )
        .bind(ws)
        .bind(user_id)
        .bind(chat_id)
        .bind(agent_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let pr2_id: Uuid = sqlx::query_scalar(
            "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state)
             VALUES ($1, $2, $3, $4, 'https://example.com/repo.git', 'feat/two', 'PR Two', 'pending') RETURNING id",
        )
        .bind(ws)
        .bind(user_id)
        .bind(chat_id)
        .bind(agent_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();

        let pr1_item = format!("push_request:{pr1_id}");
        let pr2_item = format!("push_request:{pr2_id}");
        notifier
            .mu
            .lock()
            .unwrap()
            .fail_once
            .insert(pr1_item.clone());

        let err = disp.sync_user(ws, user_id).await.unwrap_err();
        assert!(err.to_string().contains("transient apns 503"), "{err}");
        assert_eq!(notifier.snapshot_sent(), vec![pr2_item.clone()]);

        // 3. Next sync retries pr1 without re-sending pr2.
        disp.sync_user(ws, user_id).await.unwrap();
        assert_eq!(notifier.snapshot_sent(), vec![pr2_item, pr1_item]);

        // 4. Resolve all push requests and verify seen-set is pruned.
        sqlx::query(
            "UPDATE push_requests SET state = 'pushed' WHERE workspace_id = $1 AND user_id = $2",
        )
        .bind(ws)
        .bind(user_id)
        .execute(&db.pool)
        .await
        .unwrap();
        disp.sync_user(ws, user_id).await.unwrap();
        let remaining = disp.lock_state().seen.get(&user_id).map_or(0, HashSet::len);
        assert_eq!(remaining, 0);

        db.close().await;
    }

    #[tokio::test]
    async fn dispatcher_listen_stops_debounce_on_disconnect_and_shutdown() {
        let Some((db, ws, user_id)) = seeded_db().await else {
            return;
        };

        sqlx::query(
            "INSERT INTO companion_devices (user_id, name, platform, token_hash, apns_token, apns_environment)
             VALUES ($1, 'Test iPhone', 'ios', '\\x01020304', $2, 'sandbox')",
        )
        .bind(user_id)
        .bind("aa".repeat(32))
        .execute(&db.pool)
        .await
        .unwrap();

        let agent_id: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle)
             VALUES ($1, 'Push Agent', 'push-agent') RETURNING id",
        )
        .bind(ws)
        .fetch_one(&db.pool)
        .await
        .unwrap();

        let chat_id: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model)
             VALUES ($1, 'Listen test', $2, $3, 'codex', 'test') RETURNING id",
        )
        .bind(ws)
        .bind(user_id)
        .bind(agent_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();

        let notifier = FakeNotifier::new();
        let svc =
            Arc::new(Service::new(db.pool.clone(), None).with_notifier_override(notifier.clone()));
        let disp = Arc::new(Dispatcher::new(db.pool.clone(), svc));
        disp.sync_user(ws, user_id).await.unwrap();

        sqlx::query(
            "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state)
             VALUES ($1, $2, $3, $4, 'https://example.com/repo.git', 'feat/reconnect', 'Reconnect PR', 'pending')",
        )
        .bind(ws)
        .bind(user_id)
        .bind(chat_id)
        .bind(agent_id)
        .execute(&db.pool)
        .await
        .unwrap();

        let disp_bg = disp.clone();
        let handle = tokio::spawn(async move { disp_bg.listen().await });

        // Wait until the LISTEN backend appears in pg_stat_activity.
        let mut listener_pid: Option<i32> = None;
        for _ in 0..100 {
            let pid: Option<i32> = sqlx::query_scalar(
                "SELECT pid FROM pg_stat_activity
                 WHERE datname = current_database()
                   AND pid <> pg_backend_pid()
                   AND query NOT ILIKE '%pg_stat_activity%'
                   AND query ILIKE 'LISTEN %vesper_changes%'
                 LIMIT 1",
            )
            .fetch_optional(&db.pool)
            .await
            .unwrap();
            if let Some(p) = pid {
                listener_pid = Some(p);
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let pid = listener_pid.expect("LISTEN vesper_changes backend");

        // Arm debounce timer via NOTIFY, then terminate the backend immediately.
        sqlx::query(r#"SELECT pg_notify('vesper_changes', '{"type":"push_request.created"}')"#)
            .execute(&db.pool)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        sqlx::query("SELECT pg_terminate_backend($1)")
            .bind(pid)
            .execute(&db.pool)
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("listen should return after backend termination")
            .unwrap();

        // Wait past DISPATCHER_DEBOUNCE; no leaked debounce task may fire.
        tokio::time::sleep(DISPATCHER_DEBOUNCE + Duration::from_millis(150)).await;
        assert_eq!(notifier.calls.load(Ordering::SeqCst), 0);

        // Also verify graceful shutdown of `run()`.
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let disp_run = disp.clone();
        let run_handle = tokio::spawn(async move {
            disp_run
                .run(async {
                    let _ = rx.await;
                })
                .await;
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let _ = tx.send(());
        tokio::time::timeout(Duration::from_secs(5), run_handle)
            .await
            .expect("run should exit cleanly on shutdown")
            .unwrap();

        db.close().await;
    }
}
