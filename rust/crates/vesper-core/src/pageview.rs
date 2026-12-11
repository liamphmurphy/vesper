//! Port of `server/internal/pageview`: the trusted knowledge viewer carried
//! across service boundaries. Only request authentication and chat ownership
//! lookups may supply a user id.
//!
//! Go keeps the [`Viewer`] in a `context.Context`; here it is a tokio
//! task-local, set for the duration of a future by [`with`], [`person`],
//! [`include_agents`] or [`run`], and read with [`from`].

use std::future::Future;

use uuid::Uuid;

tokio::task_local! {
    static VIEWER: Viewer;
}

/// Who is looking at pages. A viewer without a user id is a run: private pages
/// are never visible. Agent pages are visible to runs, but excluded from
/// people's default discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Viewer {
    pub user_id: Option<Uuid>,
    pub include_agent: bool,
}

impl Default for Viewer {
    /// The run viewer: no person, agent pages included.
    fn default() -> Self {
        Self {
            user_id: None,
            include_agent: true,
        }
    }
}

/// Runs `fut` with `v` as the current viewer.
///
/// Returns `TaskLocalFuture` directly instead of wrapping it in an `async fn`
/// state machine: an `async fn` that takes `fut: F` by value keeps a copy of
/// `F` in its own generator state alongside `VIEWER.scope`, multiplying future
/// size by ~3x per nesting level in debug builds.
pub fn with<F: Future>(v: Viewer, fut: F) -> impl Future<Output = F::Output> {
    VIEWER.scope(v, fut)
}

/// The current viewer; outside any scope, a run viewer with agent pages.
pub fn from() -> Viewer {
    VIEWER.try_with(|v| *v).unwrap_or_default()
}

/// Runs `fut` as a person: agent pages are excluded by default.
pub fn person<F: Future>(id: Uuid, fut: F) -> impl Future<Output = F::Output> {
    with(
        Viewer {
            user_id: Some(id),
            include_agent: false,
        },
        fut,
    )
}

/// Runs `fut` with the current viewer's agent-page visibility changed.
pub async fn include_agents<F: Future>(include: bool, fut: F) -> F::Output {
    let mut v = from();
    v.include_agent = include;
    VIEWER.scope(v, fut).await
}

/// Runs `fut` as a run, explicitly dropping any person inherited from a
/// dispatch/preview request.
pub fn run<F: Future>(fut: F) -> impl Future<Output = F::Output> {
    with(Viewer::default(), fut)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bare_context_defaults_to_run_viewer_with_agent_pages_included() {
        let v = from();
        assert_eq!(v.user_id, None);
        assert!(v.include_agent);
    }

    #[tokio::test]
    async fn person_sets_user_id_and_excludes_agent_pages_by_default() {
        let uid = Uuid::new_v4();
        let v = person(uid, async { from() }).await;
        assert_eq!(v.user_id, Some(uid));
        assert!(!v.include_agent);
    }

    #[tokio::test]
    async fn include_agents_toggles_flag_without_losing_user_id() {
        let uid = Uuid::new_v4();
        let (with_agents, without_agents) = person(
            uid,
            include_agents(true, async {
                (from(), include_agents(false, async { from() }).await)
            }),
        )
        .await;
        assert_eq!(with_agents.user_id, Some(uid));
        assert!(with_agents.include_agent);
        assert_eq!(without_agents.user_id, Some(uid));
        assert!(!without_agents.include_agent);
    }

    #[tokio::test]
    async fn run_strips_inherited_person_identity_and_restores_agent_visibility() {
        let uid = Uuid::new_v4();
        let v = person(uid, run(async { from() })).await;
        assert_eq!(v.user_id, None);
        assert!(v.include_agent);
    }

    #[tokio::test]
    async fn with_stores_exact_viewer_value() {
        let want = Viewer {
            user_id: Some(Uuid::new_v4()),
            include_agent: true,
        };
        assert_eq!(with(want, async { from() }).await, want);
    }

    #[test]
    fn scope_wrappers_do_not_multiply_future_size() {
        let payload = [0u8; 4096];
        let base = async move { payload.len() };
        let base_size = std::mem::size_of_val(&base);
        let uid = Uuid::new_v4();
        let nested = person(uid, person(uid, run(with(Viewer::default(), base))));
        let nested_size = std::mem::size_of_val(&nested);
        assert!(
            nested_size < base_size + 1024,
            "nested pageview wrappers multiplied future size: base={base_size}B nested={nested_size}B"
        );
    }
}
