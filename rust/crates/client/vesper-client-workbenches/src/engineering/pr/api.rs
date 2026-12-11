//! PR Workbench API path, thread ID, and cache invalidation helpers (`PRWorkbenchAPI.swift`).

use serde::{Deserialize, Serialize};

use super::url_util::percent_encode_path_segment;

/// Builds the API path (relative to `/api/v1`) for a PR Workbench endpoint.
pub fn route_path(
    route: &str,
    owner: Option<&str>,
    repo: Option<&str>,
    number: Option<i64>,
    check_id: Option<i64>,
    id: Option<&str>,
) -> Result<String, String> {
    let esc_owner = percent_encode_path_segment(owner.unwrap_or_default());
    let esc_repo = percent_encode_path_segment(repo.unwrap_or_default());
    let num = number.unwrap_or_default();
    let esc_id = percent_encode_path_segment(id.unwrap_or_default());

    let path = match route {
        "list_prs" => "/github/prs".to_string(),
        "pr_detail" => format!("/github/prs/{esc_owner}/{esc_repo}/{num}"),
        "set_file_viewed" => format!("/github/prs/{esc_owner}/{esc_repo}/{num}/viewed"),
        "file_content" => format!("/github/prs/{esc_owner}/{esc_repo}/{num}/file"),
        "check_log" => {
            let cid = check_id.unwrap_or_default();
            format!("/github/prs/{esc_owner}/{esc_repo}/{num}/checks/{cid}/log")
        }
        "prereview" => format!("/github/prs/{esc_owner}/{esc_repo}/{num}/prereview"),
        "draft_review" => format!("/github/prs/{esc_owner}/{esc_repo}/{num}/review"),
        "add_comment" => format!("/github/prs/{esc_owner}/{esc_repo}/{num}/comments"),
        "comment" => format!("/github/prs/comments/{esc_id}"),
        "promote_comment" => format!("/github/prs/comments/{esc_id}/promote"),
        "dismiss_comment" => format!("/github/prs/comments/{esc_id}/dismiss"),
        "submit_review" => format!("/github/prs/reviews/{esc_id}/submit"),
        "reject_review" => format!("/github/prs/reviews/{esc_id}/reject"),
        "reply_thread" => format!("/github/prs/{esc_owner}/{esc_repo}/{num}/threads/reply"),
        "resolve_thread" => format!("/github/prs/{esc_owner}/{esc_repo}/{num}/threads/resolve"),
        "merge_pr" => format!("/github/prs/{esc_owner}/{esc_repo}/{num}/merge"),
        "fix_loop" => format!("/github/prs/{esc_owner}/{esc_repo}/{num}/fix-loop"),
        other => return Err(format!("unknown pr api route: {other}")),
    };
    Ok(path)
}

/// Computes the stable `Identifiable` ID for `PRReviewThreadItem`.
pub fn thread_item_id(
    thread_node_id: &str,
    root_id: i64,
    path: &str,
    line: i64,
    side: &str,
) -> String {
    if !thread_node_id.is_empty() {
        return thread_node_id.to_string();
    }
    if root_id > 0 {
        return format!("root:{root_id}");
    }
    format!("{path}:{line}:{side}")
}

/// Query invalidation prefixes for a PR detail mutation.
pub fn detail_invalidation_prefixes(owner: &str, repo: &str, number: i64) -> Vec<Vec<String>> {
    vec![
        vec![
            "github".to_string(),
            "prs".to_string(),
            owner.to_string(),
            repo.to_string(),
            number.to_string(),
        ],
        vec!["github".to_string(), "prs".to_string()],
    ]
}

// MARK: - Typed UniFFI exports

#[uniffi::export]
pub fn en_api_pr_route_path(
    route: String,
    owner: Option<String>,
    repo: Option<String>,
    number: Option<i64>,
    check_id: Option<i64>,
    id: Option<String>,
) -> Option<String> {
    route_path(
        &route,
        owner.as_deref(),
        repo.as_deref(),
        number,
        check_id,
        id.as_deref(),
    )
    .ok()
}

#[uniffi::export]
pub fn en_api_pr_thread_item_id(
    thread_node_id: String,
    root_id: i64,
    path: String,
    line: i64,
    side: String,
) -> String {
    thread_item_id(&thread_node_id, root_id, &path, line, &side)
}

#[uniffi::export]
pub fn en_api_pr_detail_invalidation_prefixes(
    owner: String,
    repo: String,
    number: i64,
) -> Vec<Vec<String>> {
    detail_invalidation_prefixes(&owner, &repo, number)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RoutePathReq {
    route: String,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    number: Option<i64>,
    #[serde(default)]
    check_id: Option<i64>,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Serialize)]
struct PathResp {
    path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadItemIdReq {
    #[serde(default)]
    thread_node_id: String,
    #[serde(default)]
    root_id: i64,
    #[serde(default)]
    path: String,
    #[serde(default)]
    line: i64,
    #[serde(default)]
    side: String,
}

#[derive(Serialize)]
struct IdResp {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetailInvalidationReq {
    owner: String,
    repo: String,
    number: i64,
}

#[derive(Serialize)]
struct PrefixesResp {
    prefixes: Vec<Vec<String>>,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "api.route_path" => {
            let req: RoutePathReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let path = route_path(
                &req.route,
                req.owner.as_deref(),
                req.repo.as_deref(),
                req.number,
                req.check_id,
                req.id.as_deref(),
            )?;
            serde_json::to_string(&PathResp { path }).map_err(|e| e.to_string())
        }
        "api.thread_item_id" => {
            let req: ThreadItemIdReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let id = thread_item_id(
                &req.thread_node_id,
                req.root_id,
                &req.path,
                req.line,
                &req.side,
            );
            serde_json::to_string(&IdResp { id }).map_err(|e| e.to_string())
        }
        "api.detail_invalidation_prefixes" => {
            let req: DetailInvalidationReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let prefixes = detail_invalidation_prefixes(&req.owner, &req.repo, req.number);
            serde_json::to_string(&PrefixesResp { prefixes }).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown api op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_escaped_pr_routes() {
        assert_eq!(
            route_path("list_prs", None, None, None, None, None).unwrap(),
            "/github/prs"
        );
        assert_eq!(
            route_path(
                "pr_detail",
                Some("acme"),
                Some("vesper"),
                Some(42),
                None,
                None
            )
            .unwrap(),
            "/github/prs/acme/vesper/42"
        );
        assert_eq!(
            route_path(
                "set_file_viewed",
                Some("acme"),
                Some("vesper"),
                Some(7),
                None,
                None
            )
            .unwrap(),
            "/github/prs/acme/vesper/7/viewed"
        );
        assert_eq!(
            route_path(
                "file_content",
                Some("acme"),
                Some("vesper"),
                Some(7),
                None,
                None
            )
            .unwrap(),
            "/github/prs/acme/vesper/7/file"
        );
        assert_eq!(
            route_path(
                "check_log",
                Some("acme"),
                Some("vesper"),
                Some(42),
                Some(9001),
                None
            )
            .unwrap(),
            "/github/prs/acme/vesper/42/checks/9001/log"
        );
        assert_eq!(
            route_path("submit_review", None, None, None, None, Some("rev/1")).unwrap(),
            "/github/prs/reviews/rev%2F1/submit"
        );
        assert_eq!(
            route_path(
                "fix_loop",
                Some("acme"),
                Some("vesper"),
                Some(42),
                None,
                None
            )
            .unwrap(),
            "/github/prs/acme/vesper/42/fix-loop"
        );
        assert!(route_path("unknown", None, None, None, None, None).is_err());
    }

    #[test]
    fn computes_thread_item_id_precedence() {
        assert_eq!(thread_item_id("PRRT_1", 501, "a.go", 2, "RIGHT"), "PRRT_1");
        assert_eq!(thread_item_id("", 501, "a.go", 2, "RIGHT"), "root:501");
        assert_eq!(thread_item_id("", 0, "a.go", 2, "RIGHT"), "a.go:2:RIGHT");
    }

    #[test]
    fn builds_detail_invalidation_prefixes() {
        let prefixes = detail_invalidation_prefixes("acme", "vesper", 42);
        assert_eq!(
            prefixes,
            vec![
                vec!["github", "prs", "acme", "vesper", "42"],
                vec!["github", "prs"],
            ]
        );
    }
}
