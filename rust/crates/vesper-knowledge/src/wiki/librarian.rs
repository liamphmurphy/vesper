//! Port of `server/internal/wiki/librarian.go`: the librarian pass links
//! unlinked mentions by proposing edits (never publishing them directly).

use std::collections::HashMap;

use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::{Agent, Artifact, ArtifactVersion};
use vesper_harness::agentdef::Mode;

use super::backlinks::{Ref, backlinks, find_mention, phrases, unlinked_mentions};
use super::notes::Save;
use super::pages::{PageQuery, PageTable, open_page, query_pages};
use super::queries::db;
use super::service::Service;
use crate::links::SOURCE_ARTIFACT;

#[derive(Debug, Clone, Serialize)]
pub struct LibrarianResult {
    pub proposals: Vec<Value>,
    pub errors: Vec<String>,
    pub orphans: PageTable,
    pub unresolved: PageTable,
}

struct Draft {
    page: Artifact,
    version: ArtifactVersion,
    body: String,
}

impl Service {
    /// Runs one librarian pass over the pages matching `query`: every unlinked
    /// mention of them in other pages becomes a suggested edit.
    pub async fn librarian_pass(
        &self,
        agent: &Agent,
        scopes: &HashMap<String, Mode>,
        mut query: PageQuery,
    ) -> Result<LibrarianResult, AppError> {
        pageview::include_agents(false, async {
            query.include_agent = false;
            query.limit = query.limit.clamp(1, 20);
            let ws = agent.workspace_id;
            let mut conn = self.pool.acquire().await.map_err(db)?;
            let targets = query_pages(&mut conn, ws, query.clone()).await?;
            let mut drafts: HashMap<Uuid, Draft> = HashMap::new();
            let mut order: Vec<Uuid> = Vec::new();
            for target in &targets.rows {
                let r = Ref {
                    kind: "artifact".to_owned(),
                    id: target.id,
                };
                let linked = backlinks(&mut conn, ws, &r).await?;
                let mentions = unlinked_mentions(&mut conn, ws, &r, &linked).await?;
                let (phrases, link) = phrases(&mut conn, ws, &r).await?;
                for mention in &mentions {
                    if mention.source_kind != SOURCE_ARTIFACT || mention.source_id == target.id {
                        continue;
                    }
                    if !drafts.contains_key(&mention.source_id) {
                        if drafts.len() >= 20 {
                            continue;
                        }
                        let Ok((a, v)) =
                            open_page(&mut conn, ws, &mention.source_id.to_string()).await
                        else {
                            continue;
                        };
                        if a.audience == "agent" {
                            continue;
                        }
                        let body = v.body_md.clone().unwrap_or_default();
                        order.push(a.id);
                        drafts.insert(
                            a.id,
                            Draft {
                                page: a,
                                version: v,
                                body,
                            },
                        );
                    }
                    let Some(d) = drafts.get_mut(&mention.source_id) else {
                        continue;
                    };
                    for phrase in &phrases {
                        let Some(at) = find_mention(&d.body, phrase) else {
                            continue;
                        };
                        let Some(written) = d.body.get(at..at + phrase.len()) else {
                            continue;
                        };
                        if !written.eq_ignore_ascii_case(phrase)
                            && written.to_lowercase() != phrase.to_lowercase()
                        {
                            continue;
                        }
                        let replacement = if written == link {
                            format!("[[{link}]]")
                        } else {
                            format!("[[{link}|{written}]]")
                        };
                        d.body = format!(
                            "{}{}{}",
                            &d.body[..at],
                            replacement,
                            &d.body[at + phrase.len()..]
                        );
                        break;
                    }
                }
            }
            let mut out = LibrarianResult {
                proposals: Vec::new(),
                errors: Vec::new(),
                orphans: PageTable {
                    columns: Vec::new(),
                    rows: Vec::new(),
                    has_more: false,
                },
                unresolved: PageTable {
                    columns: Vec::new(),
                    rows: Vec::new(),
                    has_more: false,
                },
            };
            for id in order {
                let Some(d) = drafts.remove(&id) else {
                    continue;
                };
                if Some(&d.body) == d.version.body_md.as_ref() {
                    continue;
                }
                let path = d.page.path.clone().unwrap_or_default();
                match self
                    .agent_write(
                        agent,
                        scopes,
                        Save {
                            path: path.clone(),
                            body: d.body.clone(),
                            base_id: Some(d.version.id),
                            force_suggestion: true,
                            note: "Librarian: link unlinked mentions".to_owned(),
                            ..Save::default()
                        },
                    )
                    .await
                {
                    Ok(result) => out.proposals.push(json!({
                        "id": d.page.id,
                        "path": path,
                        "version_id": result.version.as_ref().map(|v| v.id),
                        "state": result.state,
                    })),
                    Err(e) => out.errors.push(format!("{}: {e}", d.page.title)),
                }
            }
            query.orphans = true;
            query.unresolved = false;
            out.orphans = query_pages(&mut conn, ws, query.clone()).await?;
            query.orphans = false;
            query.unresolved = true;
            out.unresolved = query_pages(&mut conn, ws, query).await?;
            Ok(out)
        })
        .await
    }
}
