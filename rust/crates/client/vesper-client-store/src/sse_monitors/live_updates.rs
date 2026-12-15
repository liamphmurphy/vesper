//! `LiveUpdates` invalidation router: maps server SSE change hints (`ticket.updated`,
//! `chat.updated`, `run.events`, etc.) to invalidated query roots, resource aliases, path
//! prefixes, and ID-scoped entity filters.

use std::collections::{BTreeSet, HashMap, HashSet};

/// A set of cached queries to mark stale: any whose template names one of `resources`, or whose
/// path starts with one of `prefixes`. When `scoped_entities` constrains an entity segment (such
/// as `"chats"` or `"runs"`), per-ID detail paths like `/chats/{id}/messages` match only if `{id}`
/// is in the allowed set, while collection paths like `/chats` still invalidate normally.
#[derive(Debug, Clone, PartialEq, Eq, Default, uniffi::Record)]
pub struct SeQueryInvalidation {
    pub resources: Vec<String>,
    pub prefixes: Vec<Vec<String>>,
    pub scoped_entities: HashMap<String, Vec<String>>,
}

const DASHBOARD_ROOTS: &[&str] = &["dashboard", "epics", "agent-overviews"];

/// Entity prefix of a hint type (`"ticket"` of `"ticket.updated"`).
#[uniffi::export]
pub fn se_live_update_entity(event_type: String) -> String {
    extract_entity(&event_type).to_owned()
}

/// The query key roots a hint invalidates.
#[uniffi::export]
pub fn se_live_update_invalidated_roots(event_type: String) -> Vec<String> {
    invalidated_roots(&event_type)
}

/// Exact path prefixes invalidated by a hint (e.g. `run.events` with run IDs -> `[["runs", id], ...]`).
#[uniffi::export]
pub fn se_live_update_prefixes(event_type: String, ids: Vec<String>) -> Vec<Vec<String>> {
    se_live_update_invalidation(event_type, ids).prefixes
}

/// Computes the full `SeQueryInvalidation` for one server event.
#[uniffi::export]
pub fn se_live_update_invalidation(event_type: String, ids: Vec<String>) -> SeQueryInvalidation {
    if event_type == "chat.delta" || event_type == "run.event" {
        return SeQueryInvalidation::default();
    }

    let clean_ids: Vec<String> = ids.into_iter().filter(|id| !id.is_empty()).collect();

    if event_type == "run.events" && !clean_ids.is_empty() {
        let prefixes = clean_ids
            .into_iter()
            .map(|id| vec!["runs".to_owned(), id])
            .collect();
        return SeQueryInvalidation {
            resources: Vec::new(),
            prefixes,
            scoped_entities: HashMap::new(),
        };
    }

    let mut resources_set = BTreeSet::new();
    for root in invalidated_roots(&event_type) {
        if let Some(aliases) = resource_aliases(&root) {
            for alias in aliases {
                resources_set.insert((*alias).to_owned());
            }
        } else {
            resources_set.insert(root);
        }
    }

    let mut scoped_entities: HashMap<String, Vec<String>> = HashMap::new();
    if !clean_ids.is_empty() {
        let entity = extract_entity(&event_type);
        if entity == "chat" {
            scoped_entities.insert("chats".to_owned(), dedup_preserving_order(clean_ids));
        } else if entity == "run" {
            scoped_entities.insert("runs".to_owned(), dedup_preserving_order(clean_ids));
        }
    }

    SeQueryInvalidation {
        resources: resources_set.into_iter().collect(),
        prefixes: Vec::new(),
        scoped_entities,
    }
}

/// Returns whether `invalidation` marks a cached query with `key_segments` and `key_resources`
/// stale. Matches `QueryInvalidation.matches(_:)` in Swift.
#[uniffi::export]
pub fn se_query_invalidation_matches(
    invalidation: SeQueryInvalidation,
    key_segments: Vec<String>,
    key_resources: Vec<String>,
) -> bool {
    if key_segments.len() >= 2
        && let Some(allowed) = invalidation.scoped_entities.get(&key_segments[0])
    {
        let target_id = percent_decode(&key_segments[1]);
        return allowed.iter().any(|id| id == &target_id);
    }

    let res_set: HashSet<&str> = invalidation.resources.iter().map(String::as_str).collect();
    if key_resources.iter().any(|r| res_set.contains(r.as_str())) {
        return true;
    }

    invalidation.prefixes.iter().any(|prefix| {
        if prefix.len() > key_segments.len() {
            return false;
        }
        prefix
            .iter()
            .zip(key_segments.iter())
            .all(|(p, seg)| p == &percent_decode(seg))
    })
}

/// Coalesces a batch of `SeQueryInvalidation`s into a single merged invalidation.
///
/// If any invalidation in the batch touches a scoped entity (e.g. `"chats"` or `"runs"`) *without*
/// scoping it to specific IDs, that entity becomes unscoped in the merged result so no collection
/// or wildcard invalidation is narrowed.
#[uniffi::export]
pub fn se_live_update_coalesce_invalidations(
    invalidations: Vec<SeQueryInvalidation>,
) -> SeQueryInvalidation {
    let mut resources = BTreeSet::new();
    let mut prefixes: Vec<Vec<String>> = Vec::new();
    let mut seen_prefixes: HashSet<Vec<String>> = HashSet::new();
    let mut scoped: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut unscoped_entities: HashSet<String> = HashSet::new();

    for inv in invalidations {
        let inv_res: HashSet<&str> = inv.resources.iter().map(String::as_str).collect();
        for entity in ["chats", "runs"] {
            if inv_res.contains(entity) && !inv.scoped_entities.contains_key(entity) {
                unscoped_entities.insert(entity.to_owned());
            }
        }
        for r in inv.resources {
            resources.insert(r);
        }
        for p in inv.prefixes {
            if seen_prefixes.insert(p.clone()) {
                prefixes.push(p);
            }
        }
        for (entity, ids) in inv.scoped_entities {
            scoped.entry(entity).or_default().extend(ids);
        }
    }

    for entity in &unscoped_entities {
        scoped.remove(entity);
    }

    let scoped_entities = scoped
        .into_iter()
        .map(|(k, v)| (k, v.into_iter().collect()))
        .collect();

    SeQueryInvalidation {
        resources: resources.into_iter().collect(),
        prefixes,
        scoped_entities,
    }
}

fn extract_entity(event_type: &str) -> &str {
    event_type.split('.').next().unwrap_or("")
}

fn invalidated_roots(event_type: &str) -> Vec<String> {
    if event_type == "chat.delta" || event_type == "run.event" {
        return Vec::new();
    }
    if event_type == "run.events" {
        return vec!["runs".to_owned()];
    }
    let entity = extract_entity(event_type);
    let mut keys: Vec<String> = entity_prefixes(entity)
        .unwrap_or(&[])
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    if !is_quiet_hint(event_type) {
        keys.extend(DASHBOARD_ROOTS.iter().map(|s| (*s).to_owned()));
    }
    keys
}

fn entity_prefixes(entity: &str) -> Option<&'static [&'static str]> {
    Some(match entity {
        "planning" => &["planning", "inbox", "bootstrap"],
        "metrics" => &["dashboard", "agent-overviews"],
        "ticket" => &[
            "planning",
            "tickets",
            "boards",
            "inbox",
            "bootstrap",
            "knowledge",
            "search",
        ],
        "epic" => &[
            "projects",
            "planning",
            "bootstrap",
            "tickets",
            "boards",
            "epics",
            "inbox",
            "search",
        ],
        "activity" => &["tickets", "inbox", "bootstrap"],
        "approval" => &[
            "tickets",
            "runs",
            "chats",
            "inbox",
            "bootstrap",
            "vm-deps",
            "home",
        ],
        "run" => &[
            "planning",
            "runs",
            "boards",
            "tickets",
            "agents",
            "inbox",
            "bootstrap",
            "runner",
            "search",
            "dock",
            "courses",
            "home",
        ],
        "course" => &["courses", "learn"],
        "learning" => &["courses", "learn"],
        "agent" => &["agents", "bootstrap", "search"],
        "artifact" => &[
            "artifacts",
            "wiki",
            "knowledge",
            "inbox",
            "bootstrap",
            "search",
            "home",
        ],
        "knowledge" => &["knowledge", "wiki", "home"],
        "project" => &[
            "projects",
            "planning",
            "bootstrap",
            "tickets",
            "boards",
            "inbox",
            "search",
        ],
        "inbox" => &["inbox", "bootstrap", "home"],
        "home" => &["home"],
        "chat" => &[
            "chats",
            "canvases",
            "videos",
            "audio",
            "push-requests",
            "pr-gate-proposals",
            "execution-proposals",
            "execution",
            "goal",
            "goals",
            "goal-proposals",
            "calendar",
            "mission",
            "dock",
            "inbox",
            "home",
        ],
        "calendar" => &["calendar", "home"],
        "design" => &["canvases"],
        "video" => &["videos"],
        "audio" => &["audio"],
        "playground" => &["playgrounds"],
        "code_review" => &["code-review", "spaces"],
        "push_request" => &["push-requests", "mission", "spaces", "home"],
        "pr_feedback" => &[
            "tickets",
            "push-requests",
            "mission",
            "inbox",
            "bootstrap",
            "spaces",
            "home",
        ],
        "persona" => &["personas", "chats", "dock"],
        "browser_share" => &["browser-shares"],
        "custom_app" => &["custom-apps", "home"],
        "profile" => &["me", "bootstrap"],
        "memory" => &["memories"],
        "secret" => &["secrets", "chat-models", "image-engine"],
        "api_secret" => &["api-secrets"],
        "connector" => &["connectors"],
        "repository" => &["repositories", "repository-push-policies"],
        "runner" => &["runner", "vm-deps"],
        "space" => &["spaces", "chat-spaces"],
        "image_engine" => &["image-engine"],
        "http" => &["http"],
        "mail" => &["mail", "home"],
        "workflow_run" => &["workflow-runs", "workflows"],
        "scheduled" => &["scheduled-tasks", "chats", "inbox", "bootstrap", "home"],
        "skill_proposal" => &["skill-proposals", "active-skills", "inbox", "bootstrap"],
        "skill_mining" => &["skill-mining-jobs", "skill-proposals"],
        _ => return None,
    })
}

fn is_quiet_hint(event_type: &str) -> bool {
    matches!(
        event_type,
        "video.updated"
            | "audio.updated"
            | "code_review.updated"
            | "push_request.updated"
            | "pr_feedback.updated"
            | "custom_app.updated"
            | "browser_share.updated"
            | "http.updated"
            | "skill_mining.updated"
    )
}

fn resource_aliases(root: &str) -> Option<&'static [&'static str]> {
    Some(match root {
        "boards" => &["board"],
        "dock" => &["persona-dock"],
        "planning" => &["planning-sessions"],
        "search" => &["search", "chat-search"],
        "chats" => &["chats", "chat-search", "highlights", "chat-spaces"],
        "playgrounds" => &["playground", "playgrounds"],
        "spaces" => &["chat-spaces", "spaces"],
        _ => return None,
    })
}

fn dedup_preserving_order(items: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if seen.insert(item.clone()) {
            out.push(item);
        }
    }
    out
}

/// Percent-decodes `%XX` sequences into UTF-8, falling back to the original string on invalid
/// encoding (matching Foundation's `String.removingPercentEncoding ?? self`).
fn percent_decode(input: &str) -> String {
    if !input.contains('%') {
        return input.to_owned();
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_key(path: &str, template: &str) -> (Vec<String>, Vec<String>) {
        let mut segs: Vec<String> = path
            .split('/')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if segs.len() >= 2 && segs[0] == "api" && segs[1] == "v1" {
            segs.drain(0..2);
        }
        let mut tpl: Vec<String> = template
            .split('/')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if tpl.len() >= 2 && tpl[0] == "api" && tpl[1] == "v1" {
            tpl.drain(0..2);
        }
        let res: Vec<String> = tpl.into_iter().filter(|s| !s.starts_with('{')).collect();
        (segs, res)
    }

    #[test]
    fn covers_every_entity_prefix_in_live_updates_table() {
        let expected: &[(&str, &[&str])] = &[
            ("planning", &["planning", "inbox", "bootstrap"]),
            ("metrics", &["dashboard", "agent-overviews"]),
            (
                "ticket",
                &[
                    "planning",
                    "tickets",
                    "boards",
                    "inbox",
                    "bootstrap",
                    "knowledge",
                    "search",
                ],
            ),
            (
                "epic",
                &[
                    "projects",
                    "planning",
                    "bootstrap",
                    "tickets",
                    "boards",
                    "epics",
                    "inbox",
                    "search",
                ],
            ),
            ("activity", &["tickets", "inbox", "bootstrap"]),
            (
                "approval",
                &[
                    "tickets",
                    "runs",
                    "chats",
                    "inbox",
                    "bootstrap",
                    "vm-deps",
                    "home",
                ],
            ),
            (
                "run",
                &[
                    "planning",
                    "runs",
                    "boards",
                    "tickets",
                    "agents",
                    "inbox",
                    "bootstrap",
                    "runner",
                    "search",
                    "dock",
                    "courses",
                    "home",
                ],
            ),
            ("course", &["courses", "learn"]),
            ("learning", &["courses", "learn"]),
            ("agent", &["agents", "bootstrap", "search"]),
            (
                "artifact",
                &[
                    "artifacts",
                    "wiki",
                    "knowledge",
                    "inbox",
                    "bootstrap",
                    "search",
                    "home",
                ],
            ),
            ("knowledge", &["knowledge", "wiki", "home"]),
            (
                "project",
                &[
                    "projects",
                    "planning",
                    "bootstrap",
                    "tickets",
                    "boards",
                    "inbox",
                    "search",
                ],
            ),
            ("inbox", &["inbox", "bootstrap", "home"]),
            ("home", &["home"]),
            (
                "chat",
                &[
                    "chats",
                    "canvases",
                    "videos",
                    "audio",
                    "push-requests",
                    "pr-gate-proposals",
                    "execution-proposals",
                    "execution",
                    "goal",
                    "goals",
                    "goal-proposals",
                    "calendar",
                    "mission",
                    "dock",
                    "inbox",
                    "home",
                ],
            ),
            ("calendar", &["calendar", "home"]),
            ("design", &["canvases"]),
            ("video", &["videos"]),
            ("audio", &["audio"]),
            ("playground", &["playgrounds"]),
            ("code_review", &["code-review", "spaces"]),
            (
                "push_request",
                &["push-requests", "mission", "spaces", "home"],
            ),
            (
                "pr_feedback",
                &[
                    "tickets",
                    "push-requests",
                    "mission",
                    "inbox",
                    "bootstrap",
                    "spaces",
                    "home",
                ],
            ),
            ("persona", &["personas", "chats", "dock"]),
            ("browser_share", &["browser-shares"]),
            ("custom_app", &["custom-apps", "home"]),
            ("profile", &["me", "bootstrap"]),
            ("memory", &["memories"]),
            ("secret", &["secrets", "chat-models", "image-engine"]),
            ("api_secret", &["api-secrets"]),
            ("connector", &["connectors"]),
            ("repository", &["repositories", "repository-push-policies"]),
            ("runner", &["runner", "vm-deps"]),
            ("space", &["spaces", "chat-spaces"]),
            ("image_engine", &["image-engine"]),
            ("http", &["http"]),
            ("mail", &["mail", "home"]),
            ("workflow_run", &["workflow-runs", "workflows"]),
            (
                "scheduled",
                &["scheduled-tasks", "chats", "inbox", "bootstrap", "home"],
            ),
            (
                "skill_proposal",
                &["skill-proposals", "active-skills", "inbox", "bootstrap"],
            ),
            ("skill_mining", &["skill-mining-jobs", "skill-proposals"]),
        ];

        for (entity, roots) in expected {
            let mut expected_roots: Vec<String> = roots.iter().map(|s| (*s).to_owned()).collect();
            expected_roots.extend(["dashboard", "epics", "agent-overviews"].map(str::to_owned));
            let actual = se_live_update_invalidated_roots(format!("{entity}.created"));
            assert_eq!(actual, expected_roots, "mismatch for entity {entity}");
        }
    }

    #[test]
    fn quiet_hints_skip_dashboards_and_ephemeral_frames_are_empty() {
        for quiet in [
            "video.updated",
            "audio.updated",
            "code_review.updated",
            "push_request.updated",
            "pr_feedback.updated",
            "custom_app.updated",
            "browser_share.updated",
            "http.updated",
            "skill_mining.updated",
        ] {
            let roots = se_live_update_invalidated_roots(quiet.into());
            assert!(
                !roots.contains(&"dashboard".to_owned()),
                "{quiet} should be quiet"
            );
        }

        assert!(se_live_update_invalidated_roots("chat.delta".into()).is_empty());
        assert!(se_live_update_invalidated_roots("run.event".into()).is_empty());
        assert_eq!(
            se_live_update_invalidation("chat.delta".into(), vec!["c1".into()]),
            SeQueryInvalidation::default()
        );
        assert_eq!(
            se_live_update_invalidation("run.event".into(), vec!["r1".into()]),
            SeQueryInvalidation::default()
        );
        assert_eq!(
            se_live_update_invalidated_roots("mystery.updated".into()),
            vec!["dashboard", "epics", "agent-overviews"]
        );
    }

    #[test]
    fn run_events_and_scoped_chat_and_run_matching() {
        let rev = se_live_update_invalidation("run.events".into(), vec!["r1".into()]);
        assert_eq!(rev.prefixes, vec![vec!["runs".to_owned(), "r1".to_owned()]]);
        let (s1, r1) = mk_key("/api/v1/runs/r1/events", "/runs/{id}/events");
        let (s2, r2) = mk_key("/api/v1/runs/r2", "/runs/{id}");
        assert!(se_query_invalidation_matches(rev.clone(), s1, r1));
        assert!(!se_query_invalidation_matches(rev, s2, r2));

        let chat_inv = se_live_update_invalidation("chat.updated".into(), vec!["chat-a".into()]);
        let (sa, ra) = mk_key("/api/v1/chats/chat-a/messages", "/chats/{id}/messages");
        let (sb, rb) = mk_key("/api/v1/chats/chat-b/messages", "/chats/{id}/messages");
        let (sl, rl) = mk_key("/api/v1/chats", "/chats");
        let (sd, rd) = mk_key("/api/v1/persona-dock", "/persona-dock");
        assert!(se_query_invalidation_matches(chat_inv.clone(), sa, ra));
        assert!(!se_query_invalidation_matches(chat_inv.clone(), sb, rb));
        assert!(se_query_invalidation_matches(chat_inv.clone(), sl, rl));
        assert!(se_query_invalidation_matches(chat_inv, sd, rd));
    }

    #[test]
    fn coalesces_scoped_and_unscoped_invalidations() {
        let a = se_live_update_invalidation("chat.updated".into(), vec!["c1".into()]);
        let b = se_live_update_invalidation("chat.updated".into(), vec!["c2".into()]);
        let merged = se_live_update_coalesce_invalidations(vec![a.clone(), b]);
        assert_eq!(
            merged.scoped_entities.get("chats"),
            Some(&vec!["c1".to_owned(), "c2".to_owned()])
        );

        let all_chats = se_live_update_invalidation("chat.updated".into(), vec![]);
        let widened = se_live_update_coalesce_invalidations(vec![a, all_chats]);
        assert!(!widened.scoped_entities.contains_key("chats"));
    }
}
