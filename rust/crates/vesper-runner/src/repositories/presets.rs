//! Port of `server/internal/repositories/presets.go`: owner presets for the
//! account behind the configured GitHub token.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use vesper_core::error::AppError;

use super::catalog::{OWNER_RE, Owner, Service};

/// An owner a person can pick as a source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OwnerPreset {
    pub login: String,
    pub organization: bool,
}

/// The owners a token can see, plus a notice when discovery was partial.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Presets {
    pub owners: Vec<OwnerPreset>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub warning: String,
}

fn preset_login(login: &str) -> Result<String, AppError> {
    if !OWNER_RE.is_match(login) {
        return Err(AppError::internal(
            "GitHub returned an invalid account name",
        ));
    }
    Ok(login.to_lowercase())
}

#[derive(Deserialize)]
struct Login {
    #[serde(default)]
    login: String,
}

#[derive(Deserialize)]
struct RepoOwner {
    #[serde(default)]
    owner: RepoOwnerFields,
}

#[derive(Deserialize, Default)]
struct RepoOwnerFields {
    #[serde(default)]
    login: String,
    #[serde(rename = "type", default)]
    kind: String,
}

impl Service {
    /// Reads the account belonging to the configured GitHub token. Org
    /// memberships are supplemented by repository owners: fine-grained tokens
    /// return an empty membership list even when they can access org
    /// repositories. No sources are saved until the person chooses one of
    /// these presets.
    ///
    /// Unlike Go, which returns the partial result alongside an error, an
    /// error discards it, and there is no context to check for cancellation
    /// before reporting a warning (a cancelled future is simply dropped).
    pub async fn presets(&self, o: Owner) -> Result<Presets, AppError> {
        let token = self.token(o).await?;
        let account: Login = self.get(&token, "user").await?;
        let login = preset_login(&account.login)?;
        let mut out = Presets {
            owners: vec![OwnerPreset {
                login: login.clone(),
                organization: false,
            }],
            warning: String::new(),
        };
        let mut organizations = BTreeSet::new();
        let mut add = |raw: &str| -> Result<(), AppError> {
            let name = preset_login(raw)?;
            if name != login {
                organizations.insert(name);
            }
            Ok(())
        };
        let memberships = self.preset_memberships(&token, &mut add).await;
        let repositories = self.preset_repository_owners(&token, &mut add).await;
        if memberships.is_err() || repositories.is_err() {
            out.warning = "Some organizations could not be listed with this GitHub connection. You can enter another owner manually.".to_owned();
        }
        out.owners
            .extend(organizations.into_iter().map(|login| OwnerPreset {
                login,
                organization: true,
            }));
        Ok(out)
    }

    async fn preset_memberships(
        &self,
        token: &str,
        add: &mut impl FnMut(&str) -> Result<(), AppError>,
    ) -> Result<(), AppError> {
        for page in 1..=100 {
            let rows: Vec<Login> = self
                .get(token, &format!("user/orgs?per_page=100&page={page}"))
                .await?;
            for row in &rows {
                add(&row.login)?;
            }
            if rows.len() < 100 {
                return Ok(());
            }
        }
        Err(AppError::internal(
            "too many organization memberships to list",
        ))
    }

    async fn preset_repository_owners(
        &self,
        token: &str,
        add: &mut impl FnMut(&str) -> Result<(), AppError>,
    ) -> Result<(), AppError> {
        for page in 1..=100 {
            let rows: Vec<RepoOwner> = self
                .get(
                    token,
                    &format!(
                        "user/repos?affiliation=owner,collaborator,organization_member&visibility=all&per_page=100&sort=full_name&direction=asc&page={page}"
                    ),
                )
                .await?;
            for row in &rows {
                if row.owner.kind == "Organization" {
                    add(&row.owner.login)?;
                }
            }
            if rows.len() < 100 {
                return Ok(());
            }
        }
        Err(AppError::internal(
            "too many repositories to list their organizations",
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::super::test_support::{serve, service, unused_pool};
    use super::*;

    fn owner() -> Owner {
        Owner {
            workspace_id: Uuid::nil(),
            user_id: Uuid::nil(),
        }
    }

    fn page1(q: &HashMap<String, String>) -> bool {
        q.get("page").map(String::as_str) == Some("1")
    }

    #[tokio::test]
    async fn presets_include_authenticated_account_and_paginated_organizations() {
        let pages: Arc<Mutex<HashMap<String, usize>>> = Arc::default();
        let pages2 = Arc::clone(&pages);
        let (base, _) = serve("preset-token", move |path, q| {
            *pages2.lock().unwrap().entry(path.to_owned()).or_default() += 1;
            match path {
                "/user" => (200, json!({"login": "Alice"})),
                "/user/orgs" => {
                    let rows: Vec<Value> = if page1(q) {
                        (0..100)
                            .map(|i| json!({"login": format!("org-{i}")}))
                            .collect()
                    } else {
                        vec![json!({"login": "team"}), json!({"login": "ORG-0"})]
                    };
                    (200, Value::Array(rows))
                }
                "/user/repos" => {
                    if q.get("visibility").map(String::as_str) != Some("all")
                        || q.get("affiliation").map(String::as_str)
                            != Some("owner,collaborator,organization_member")
                    {
                        return (400, json!({}));
                    }
                    let rows: Vec<Value> = if page1(q) {
                        (0..100)
                            .map(|_| json!({"owner": {"login": "org-0", "type": "Organization"}}))
                            .collect()
                    } else {
                        vec![
                            json!({"owner": {"login": "private-team", "type": "Organization"}}),
                            json!({"owner": {"login": "other-person", "type": "User"}}),
                        ]
                    };
                    (200, Value::Array(rows))
                }
                _ => (404, json!({})),
            }
        })
        .await;
        let svc = service(unused_pool(), base, "preset-token");
        let out = svc.presets(owner()).await.unwrap();
        assert_eq!(out.owners.len(), 103, "{out:?}");
        assert_eq!(out.warning, "");
        assert_eq!(out.owners[0].login, "alice");
        assert!(!out.owners[0].organization);
        let pages = pages.lock().unwrap();
        assert_eq!(pages["/user"], 1);
        assert_eq!(pages["/user/orgs"], 2);
        assert_eq!(pages["/user/repos"], 2);
        let mut seen = std::collections::HashSet::new();
        for p in &out.owners {
            assert!(seen.insert(p.login.clone()), "duplicate owner {}", p.login);
        }
        assert!(seen.contains("private-team") && !seen.contains("other-person"));
    }

    #[tokio::test]
    async fn presets_preserve_account_and_manual_fallback_when_org_discovery_fails() {
        for status in [200u16, 403] {
            let (base, _) = serve("preset-token", move |path, _| match path {
                "/user" => (200, json!({"login": "alice"})),
                "/user/orgs" => (status, json!([])),
                "/user/repos" => (
                    200,
                    json!([{"owner": {"login": "fine-grained-org", "type": "Organization"}}]),
                ),
                _ => (404, json!({})),
            })
            .await;
            let svc = service(unused_pool(), base, "preset-token");
            let out = svc.presets(owner()).await.unwrap();
            assert_eq!(out.owners.len(), 2, "{out:?}");
            assert_eq!(out.owners[0].login, "alice");
            assert_eq!(out.owners[1].login, "fine-grained-org");
            assert_eq!(!out.warning.is_empty(), status == 403, "{out:?}");
        }
    }

    #[tokio::test]
    async fn presets_require_connection_and_validate_account() {
        let svc = Service::new(unused_pool(), None);
        assert!(
            svc.presets(owner()).await.is_err(),
            "missing GitHub connection accepted"
        );
        for login in ["", "../escape", "alice/*"] {
            let (base, requests) = serve("test", move |path, _| {
                if path == "/user" {
                    (200, json!({"login": login}))
                } else {
                    (404, json!({}))
                }
            })
            .await;
            let svc = service(unused_pool(), base, "test");
            assert!(
                svc.presets(owner()).await.is_err(),
                "invalid account {login:?} accepted"
            );
            assert_eq!(
                requests.load(std::sync::atomic::Ordering::SeqCst),
                1,
                "continued after invalid account"
            );
        }
    }

    #[test]
    fn presets_serialize_like_go() {
        let p = Presets {
            owners: vec![OwnerPreset {
                login: "a".into(),
                organization: false,
            }],
            warning: String::new(),
        };
        assert_eq!(
            serde_json::to_string(&p).unwrap(),
            r#"{"owners":[{"login":"a","organization":false}]}"#
        );
    }
}
