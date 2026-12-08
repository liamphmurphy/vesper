//! Port of `server/internal/repositories/catalog.go`: canonical repository
//! URLs, saved sources and GitHub owner discovery.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use regex::Regex;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::httpclient::{SafeClient, SafeClientOptions, safe_client};

use super::store;
use crate::chatmodels::SecretReader;
use crate::personas::store::add_repository_source;

// The patterns are literals; a failure to compile is a programming error that
// every test would catch.
#[allow(clippy::expect_used)]
fn re(p: &str) -> Regex {
    Regex::new(p).expect("static repositories regex")
}

pub(super) static OWNER_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^[A-Za-z0-9][A-Za-z0-9-]{0,38}$"));
static REPO_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z0-9_.-]{1,100}$"));

const GITHUB_API: &str = "https://api.github.com";
const CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const CACHE_MAX_ROWS: usize = 128;
const MAX_BODY: usize = 8 << 20;

/// Normalizes a GitHub owner (user or organization), retaining the existing
/// source kind while accepting any GitHub owner (Go `Organization`).
pub fn organization(raw: &str) -> Result<String, AppError> {
    let lower = raw.trim().to_lowercase();
    let name = lower.strip_prefix("https://github.com/").unwrap_or(&lower);
    let name = name.strip_suffix('/').unwrap_or(name);
    let name = name.strip_suffix("/*").unwrap_or(name);
    if !OWNER_RE.is_match(name) {
        return Err(AppError::invalid(
            "name",
            "enter a GitHub account or organization, optionally followed by /*",
        ));
    }
    Ok(name.to_owned())
}

/// The canonical `https://github.com/owner/repo.git` for a repository given
/// as `owner/repo` or any GitHub URL form (Go `Canonical`).
pub fn canonical(raw: &str) -> Result<String, AppError> {
    let lower = raw.trim().to_lowercase();
    let mut s = lower.as_str();
    s = s.strip_prefix("https://github.com/").unwrap_or(s);
    s = s.strip_prefix("ssh://git@github.com/").unwrap_or(s);
    s = s.strip_prefix("git@github.com:").unwrap_or(s);
    s = s.strip_suffix('/').unwrap_or(s);
    s = s.strip_suffix(".git").unwrap_or(s);
    if let Some((owner, repo)) = s.split_once('/')
        && OWNER_RE.is_match(owner)
        && REPO_RE.is_match(repo)
        && repo != "."
        && repo != ".."
    {
        return Ok(format!("https://github.com/{owner}/{repo}.git"));
    }
    Err(AppError::invalid(
        "repository",
        "enter owner/repository or its GitHub URL",
    ))
}

/// `owner/repo` for a canonical URL (Go `Name`).
pub fn name(url: &str) -> &str {
    let s = url.strip_prefix("https://github.com/").unwrap_or(url);
    s.strip_suffix(".git").unwrap_or(s)
}

/// The checkout directory for a repository (Go `Directory`).
pub fn directory(url: &str) -> String {
    format!(".vesper-run/repos/{}", name(url))
}

/// Whose saved sources and GitHub token are used.
#[derive(Debug, Clone, Copy)]
pub struct Owner {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
}

/// A repository a person can choose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub name: String,
    pub url: String,
}

/// A saved discovery source: a repository or a whole owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Source {
    pub kind: String,
    pub name: String,
}

struct CachedOwner {
    entries: Vec<Entry>,
    expires: Instant,
}

static OWNER_CACHE: LazyLock<Mutex<HashMap<String, CachedOwner>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn cache_lock() -> std::sync::MutexGuard<'static, HashMap<String, CachedOwner>> {
    OWNER_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Repository discovery over saved sources and GitHub (Go `Service`).
pub struct Service {
    pub db: PgPool,
    /// Go's `Revealer`; `None` means no GitHub connection.
    pub secrets: Option<Arc<dyn SecretReader>>,
    /// Overrides the default client (20 s budget, redirects never followed).
    pub client: Option<SafeClient>,
    /// GitHub's API root, without a trailing slash; tests point it elsewhere.
    pub api_base: String,
}

impl Service {
    pub fn new(db: PgPool, secrets: Option<Arc<dyn SecretReader>>) -> Self {
        Self {
            db,
            secrets,
            client: None,
            api_base: GITHUB_API.to_owned(),
        }
    }

    /// The saved sources, deduplicated, with repositories canonicalized.
    pub async fn sources(&self, o: Owner) -> Result<Vec<Source>, AppError> {
        let rows = store::list_repository_sources(&self.db, o.workspace_id, o.user_id)
            .await
            .map_err(AppError::internal)?;
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for mut r in rows {
            if r.kind == "repository"
                && let Ok(u) = canonical(&r.name)
            {
                r.name = u;
            }
            if seen.insert(format!("{}/{}", r.kind, r.name)) {
                out.push(Source {
                    kind: r.kind,
                    name: r.name,
                });
            }
        }
        Ok(out)
    }

    /// Saves (or, with `remove`, forgets) a source. A `repository` ending in
    /// `/*` is an owner.
    pub async fn save(
        &self,
        o: Owner,
        kind: &str,
        name: &str,
        remove: bool,
    ) -> Result<(), AppError> {
        let original = name.trim();
        let mut kind = kind;
        if kind == "repository" && original.trim_end_matches('/').ends_with("/*") {
            kind = "organization";
        }
        let normalized = match kind {
            "repository" => canonical(name),
            "organization" => organization(name),
            _ => {
                return Err(AppError::invalid(
                    "kind",
                    "choose repository or organization",
                ));
            }
        };
        let name = match normalized {
            Err(_) if remove && kind == "repository" => {
                // Older persona lists could contain public repositories on other forges.
                return self.delete(o, kind, original).await;
            }
            other => other?,
        };
        if remove {
            if kind == "repository" {
                let rows = store::list_repository_sources(&self.db, o.workspace_id, o.user_id)
                    .await
                    .map_err(AppError::internal)?;
                for r in rows {
                    if r.kind == kind && canonical(&r.name).is_ok_and(|u| u == name) {
                        self.delete(o, kind, &r.name).await?;
                    }
                }
            }
            return self.delete(o, kind, &name).await;
        }
        add_repository_source(&self.db, o.workspace_id, o.user_id, kind, &name)
            .await
            .map_err(AppError::internal)
    }

    async fn delete(&self, o: Owner, kind: &str, name: &str) -> Result<(), AppError> {
        store::delete_repository_source(&self.db, o.workspace_id, o.user_id, kind, name)
            .await
            .map_err(AppError::internal)
    }

    pub(super) async fn token(&self, o: Owner) -> Result<String, AppError> {
        let Some(secrets) = &self.secrets else {
            return Err(AppError::conflict(
                "add a GitHub token in Settings → Provider credentials to discover organization repositories",
            ));
        };
        secrets
            .reveal(o.workspace_id, "git:pat")
            .await
            .map_err(|_| {
                AppError::conflict(
                    "a GitHub token is required; check Settings → Provider credentials",
                )
            })
    }

    pub(super) async fn get<T: DeserializeOwned>(
        &self,
        token: &str,
        path: &str,
    ) -> Result<T, AppError> {
        let client = match &self.client {
            Some(c) => c.clone(),
            None => safe_client(SafeClientOptions {
                timeout: Some(Duration::from_secs(20)),
                max_redirects: 0,
                ..SafeClientOptions::default()
            })
            .map_err(AppError::internal)?,
        };
        let req = reqwest::Client::new()
            .get(format!("{}/{path}", self.api_base))
            .bearer_auth(token)
            .header("Accept", "application/vnd.github+json")
            .build()
            .map_err(AppError::internal)?;
        let res = client
            .execute(req)
            .await
            .map_err(|e| AppError::internal(format!("GitHub lookup failed: {e}")))?;
        let status = res.status().as_u16();
        if status != 200 {
            return Err(AppError::invalid(
                "repository",
                format!(
                    "GitHub returned {status}; check the repository or account name and token access"
                ),
            ));
        }
        let body = res.bytes().await.map_err(AppError::internal)?;
        let body = &body[..body.len().min(MAX_BODY)];
        // Like Go's json.Decoder, read one value and ignore what follows it.
        T::deserialize(&mut serde_json::Deserializer::from_slice(body)).map_err(AppError::internal)
    }

    /// Lists all repositories owned by a GitHub user or organization,
    /// including token-visible private ones. The `users/{owner}/repos`
    /// endpoint alone only lists public repositories.
    pub async fn owner_repos(
        &self,
        o: Owner,
        owner: &str,
        refresh: bool,
    ) -> Result<Vec<Entry>, AppError> {
        let owner = owner.trim();
        let token = self.token(o).await?;
        let key = format!(
            "{}/{}/{}/{}",
            o.workspace_id,
            o.user_id,
            owner,
            hex::encode(Sha256::digest(token.as_bytes()))
        );
        if !refresh
            && let Some(c) = cache_lock().get(&key)
            && Instant::now() < c.expires
        {
            return Ok(c.entries.clone());
        }
        #[derive(Deserialize)]
        struct Account {
            #[serde(rename = "type", default)]
            kind: String,
        }
        let account: Account = self.get(&token, &format!("users/{owner}")).await?;
        let endpoints: Vec<String> = match account.kind.as_str() {
            "Organization" => vec![format!("orgs/{owner}/repos?type=all")],
            "User" => vec![
                format!("users/{owner}/repos?type=owner"),
                "user/repos?affiliation=owner,collaborator&visibility=all".to_owned(),
            ],
            _ => {
                return Err(AppError::invalid(
                    "name",
                    "GitHub owner must be a user account or organization",
                ));
            }
        };
        #[derive(Deserialize)]
        struct Row {
            #[serde(default)]
            full_name: String,
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for endpoint in &endpoints {
            let mut complete = false;
            for page in 1..=100 {
                let rows: Vec<Row> = self
                    .get(
                        &token,
                        &format!(
                            "{endpoint}&per_page=100&sort=full_name&direction=asc&page={page}"
                        ),
                    )
                    .await?;
                for row in &rows {
                    let url = canonical(&row.full_name).map_err(|_| {
                        AppError::internal("GitHub returned an invalid repository name")
                    })?;
                    let n = name(&url).to_owned();
                    let repo_owner = n.split_once('/').map_or(n.as_str(), |(o, _)| o);
                    if repo_owner == owner && seen.insert(url.clone()) {
                        out.push(Entry { name: n, url });
                    }
                }
                if rows.len() < 100 {
                    complete = true;
                    break;
                }
            }
            if !complete {
                return Err(AppError::conflict(
                    "owner has too many repositories to list; use owner/repository",
                ));
            }
        }
        let mut cache = cache_lock();
        if cache.len() >= CACHE_MAX_ROWS {
            cache.clear();
        }
        cache.insert(
            key,
            CachedOwner {
                entries: out.clone(),
                expires: Instant::now() + CACHE_TTL,
            },
        );
        Ok(out)
    }

    /// Repositories from saved sources whose name contains `query`, by name.
    pub async fn search(
        &self,
        o: Owner,
        query: &str,
        refresh: bool,
    ) -> Result<Vec<Entry>, AppError> {
        let sources = self.sources(o).await?;
        let query = query.trim().to_lowercase();
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut add = |u: &str| {
            let u = canonical(u).unwrap_or_else(|_| u.to_owned());
            if !seen.contains(&u) && name(&u).to_lowercase().contains(&query) {
                out.push(Entry {
                    name: name(&u).to_owned(),
                    url: u.clone(),
                });
                seen.insert(u);
            }
        };
        for source in &sources {
            if source.kind == "repository" {
                add(&source.name);
                continue;
            }
            for r in self.owner_repos(o, &source.name, refresh).await? {
                add(&r.url);
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// The canonical URL for a repository given as a URL, `owner/repo`, or a
    /// bare name found in the saved sources.
    pub async fn resolve(&self, o: Owner, requested: &str) -> Result<String, AppError> {
        if requested.contains('/') || requested.contains(':') {
            return canonical(requested);
        }
        let entries = self.search(o, requested, false).await?;
        let want = requested.trim();
        let matches: Vec<&Entry> = entries
            .iter()
            .filter(|e| {
                let short = e.name.split_once('/').map_or("", |(_, s)| s);
                short.to_lowercase() == want.to_lowercase()
            })
            .collect();
        match matches.as_slice() {
            [one] => Ok(one.url.clone()),
            [] => Err(AppError::invalid(
                "repository",
                format!("no saved repository named {requested:?}; use owner/repository or a URL"),
            )),
            many => {
                let names: Vec<&str> = many.iter().map(|m| m.name.as_str()).collect();
                Err(AppError::invalid(
                    "repository",
                    format!("ambiguous name; choose {}", names.join(", ")),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use serde_json::{Value, json};
    use vesper_db::testdb;

    use super::super::test_support::{serve, service};
    use super::*;

    fn names(prefix: &str, n: usize) -> Value {
        Value::Array(
            (0..n)
                .map(|i| json!({"full_name": format!("{prefix}-{i}")}))
                .collect(),
        )
    }

    async fn db_and_owner() -> Option<(testdb::TestDb, Owner)> {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return None,
            Err(e) => panic!("{e}"),
        };
        vesper_db::seed::run(&db.pool, &vesper_db::seed::Options::default(), |p| {
            Ok::<_, std::convert::Infallible>(p.to_string())
        })
        .await
        .unwrap();
        let user = vesper_db::identity::get_local_user(&db.pool)
            .await
            .unwrap()
            .unwrap();
        Some((
            db,
            Owner {
                workspace_id: user.workspace_id,
                user_id: user.id,
            },
        ))
    }

    #[test]
    fn canonical_repository_identity() {
        for raw in [
            "Acme/App",
            "https://github.com/Acme/App/",
            "git@GitHub.com:Acme/App.git",
            "ssh://git@github.com/acme/app",
        ] {
            assert_eq!(
                canonical(raw).unwrap(),
                "https://github.com/acme/app.git",
                "{raw}"
            );
        }
        for raw in [
            "file:///tmp/x",
            "../repo",
            "acme/..",
            "https://evil.example/acme/repo",
            "https://github.com@evil.example/a/b",
            "https://token@github.com/acme/repo",
            "-u/x",
            "acme/a;id",
            "acme/a/b",
            "acme/a\nb",
        ] {
            assert!(canonical(raw).is_err(), "accepted {raw:?}");
        }
        assert_eq!(
            directory("https://github.com/acme/app.git"),
            ".vesper-run/repos/acme/app"
        );
    }

    #[tokio::test]
    async fn organization_discovery_pagination_refresh_and_ambiguity() {
        let Some((db, owner)) = db_and_owner().await else {
            return;
        };
        let deny = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let deny2 = Arc::clone(&deny);
        let (base, requests) = serve("test-token", move |path, q| {
            if deny2.load(Ordering::SeqCst) {
                return (403, json!({}));
            }
            if path == "/users/acme" {
                return (200, json!({"type": "Organization"}));
            }
            if q.get("page").map(String::as_str) == Some("1") {
                (200, names("acme/repo", 100))
            } else {
                (200, json!([{"full_name": "acme/app"}]))
            }
        })
        .await;
        let svc = service(db.pool.clone(), base, "test-token");
        svc.save(owner, "organization", "Acme", false)
            .await
            .unwrap();
        svc.save(owner, "repository", "other/app", false)
            .await
            .unwrap();
        let entries = svc.search(owner, "", false).await.unwrap();
        assert_eq!(entries.len(), 102);
        assert_eq!(requests.load(Ordering::SeqCst), 3);
        svc.search(owner, "", false).await.unwrap();
        assert_eq!(requests.load(Ordering::SeqCst), 3, "cache miss");
        let err = svc.resolve(owner, "app").await.unwrap_err();
        assert!(err.to_string().contains("acme/app, other/app"), "{err}");
        assert_eq!(
            svc.resolve(owner, "repo-99").await.unwrap(),
            "https://github.com/acme/repo-99.git"
        );
        svc.search(owner, "app", true).await.unwrap();
        assert_eq!(requests.load(Ordering::SeqCst), 6, "refresh");
        deny.store(true, Ordering::SeqCst);
        assert!(
            svc.search(owner, "", true).await.is_err(),
            "permission failure was hidden"
        );
        // Explicit repositories never require saving or an organization lookup.
        assert_eq!(
            svc.resolve(owner, "unlisted/private").await.unwrap(),
            "https://github.com/unlisted/private.git"
        );
        assert!(svc.resolve(owner, "missing").await.is_err());
        svc.save(owner, "repository", "other/app", true)
            .await
            .unwrap();
        let legacy = "https://git.example.com/acme/old";
        add_repository_source(
            &db.pool,
            owner.workspace_id,
            owner.user_id,
            "repository",
            legacy,
        )
        .await
        .unwrap();
        svc.save(owner, "repository", legacy, true).await.unwrap();
        assert_eq!(svc.sources(owner).await.unwrap().len(), 1);
    }

    #[test]
    fn owner_wildcard_normalization() {
        for raw in [
            "liamphmurphy",
            "liamphmurphy/*",
            "https://github.com/liamphmurphy/*",
            "https://github.com/LIAMPHMURPHY/",
        ] {
            assert_eq!(organization(raw).unwrap(), "liamphmurphy", "{raw}");
        }
        for raw in [
            "*",
            "https://github.com/*/repo",
            "liamphmurphy/app*",
            "liamphmurphy/*/src",
            "https://evil.example/liamphmurphy/*",
            "https://token@github.com/liamphmurphy/*",
        ] {
            assert!(organization(raw).is_err(), "accepted {raw:?}");
        }
    }

    #[tokio::test]
    async fn personal_owner_wildcard_includes_private_repositories() {
        let Some((db, owner)) = db_and_owner().await else {
            return;
        };
        let fresh = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let denied = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (fresh2, denied2) = (Arc::clone(&fresh), Arc::clone(&denied));
        let (base, requests) = serve("test-token", move |path, q| {
            if path == "/users/alice" {
                return (200, json!({"type": "User"}));
            }
            let page1 = q.get("page").map(String::as_str) == Some("1");
            let mut list: Vec<String> = Vec::new();
            match path {
                "/users/alice/repos" => {
                    if page1 {
                        list.extend((0..100).map(|i| format!("alice/public-{i}")));
                    } else {
                        list.push("alice/shared".into());
                    }
                }
                "/user/repos" => {
                    if q.get("affiliation").map(String::as_str) != Some("owner,collaborator")
                        || q.get("visibility").map(String::as_str) != Some("all")
                    {
                        return (
                            400,
                            json!({"error": "private repositories were not requested"}),
                        );
                    }
                    if denied2.load(Ordering::SeqCst) {
                        return (403, json!({}));
                    }
                    if page1 {
                        list.push("alice/private".into());
                        list.push("alice/public-0".into());
                        list.extend((0..98).map(|i| format!("someone-else/repo-{i}")));
                    } else {
                        list.push("alice/private-page2".into());
                        if fresh2.load(Ordering::SeqCst) {
                            list.push("alice/new-private".into());
                        }
                    }
                }
                _ => return (404, json!({})),
            }
            (
                200,
                Value::Array(list.into_iter().map(|n| json!({"full_name": n})).collect()),
            )
        })
        .await;
        let svc = service(db.pool.clone(), base, "test-token");
        for (kind, name) in [
            ("repository", "https://github.com/alice/*"),
            ("organization", "alice/*"),
        ] {
            svc.save(owner, kind, name, false).await.unwrap();
        }
        let sources = svc.sources(owner).await.unwrap();
        assert_eq!(
            sources,
            vec![Source {
                kind: "organization".into(),
                name: "alice".into()
            }]
        );
        let entries = svc.search(owner, "", false).await.unwrap();
        assert_eq!(entries.len(), 103);
        assert_eq!(requests.load(Ordering::SeqCst), 5);
        for e in &entries {
            assert!(
                e.name.starts_with("alice/"),
                "included another owner's repository: {}",
                e.name
            );
        }
        assert_eq!(
            svc.resolve(owner, "private-page2").await.unwrap(),
            "https://github.com/alice/private-page2.git"
        );
        assert_eq!(requests.load(Ordering::SeqCst), 5, "not cached");
        fresh.store(true, Ordering::SeqCst);
        let entries = svc.search(owner, "new-private", true).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(requests.load(Ordering::SeqCst), 10, "refresh");
        denied.store(true, Ordering::SeqCst);
        assert!(
            svc.search(owner, "", true).await.is_err(),
            "silently returned only public repositories after private enumeration failed"
        );
        svc.save(owner, "repository", "https://github.com/alice/*", true)
            .await
            .unwrap();
        assert!(
            svc.sources(owner).await.unwrap().is_empty(),
            "wildcard was not removed"
        );
    }

    #[tokio::test]
    async fn token_requires_a_connection() {
        let svc = Service::new(super::super::test_support::unused_pool(), None);
        let o = Owner {
            workspace_id: Uuid::nil(),
            user_id: Uuid::nil(),
        };
        assert!(matches!(svc.token(o).await, Err(AppError::Conflict { .. })));
    }
}
