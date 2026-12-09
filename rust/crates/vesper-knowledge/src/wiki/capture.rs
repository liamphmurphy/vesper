//! Port of `server/internal/wiki/capture.go`: page templates, the daily page
//! and filing an inbox capture.

use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::{Captures, Regex};
use serde_json::{Value, json};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;

use super::bases::as_string;
use super::notes::{MODE_CREATE, Save, SaveResult, latest_version};
use super::pages::{PageQuery, open_page, query_pages};
use super::queries::{db, delete_artifact, list_page_reviews};
use super::service::Service;
use crate::artifacts::{Actor, PUBLISHED, Properties, valid_note_path};
use crate::links;

/// The built-in page templates by name.
pub const TEMPLATE_SET: [(&str, &str); 6] = [
    ("Daily", "# {{date}}\n\n## Notes\n\n## Tasks\n\n- [ ] \n"),
    (
        "Permanent note",
        "# {{title}}\n\n## Idea\n\n## Connections\n\n## Sources\n",
    ),
    (
        "NPC",
        "# {{title}}\n\n## Role\n\n## Motivation\n\n## Connections\n",
    ),
    (
        "Location",
        "# {{title}}\n\n## Description\n\n## People\n\n## Secrets\n",
    ),
    (
        "Session",
        "# {{title}}\n\nDate: {{date}}\n\n## Recap\n\n## Scenes\n\n## Follow-up\n",
    ),
    (
        "Encounter",
        "# {{title}}\n\n## Setup\n\n## Creatures\n\n## Terrain\n\n## Rewards\n",
    ),
];

/// A built-in template body by name.
pub fn template(name: &str) -> Option<&'static str> {
    TEMPLATE_SET
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, b)| *b)
}

#[allow(clippy::expect_used)]
static TEMPLATE_VAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{([\w.-]+)\}\}").expect("static regex"));

/// Go `fmt.Sprint` of a JSON value.
fn sprint(v: &Value) -> String {
    match v {
        Value::Null => "<nil>".to_owned(),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(sprint).collect::<Vec<_>>().join(" ")
        ),
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            format!(
                "map[{}]",
                keys.iter()
                    .map(|k| format!("{k}:{}", sprint(&m[*k])))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        }
        other => as_string(other),
    }
}

/// Fills `{{title}}`, `{{date}}` and `{{properties.key}}` in a template body.
pub fn render_template(body: &str, title: &str, date: &str, props: &Properties) -> String {
    TEMPLATE_VAR
        .replace_all(body, |caps: &Captures| {
            let key = &caps[1];
            match key {
                "title" => return title.to_owned(),
                "date" => return date.to_owned(),
                _ => {}
            }
            let key = key.strip_prefix("properties.").unwrap_or(key);
            match props.get(key) {
                Some(v) => sprint(v),
                None => caps[0].to_owned(),
            }
        })
        .into_owned()
}

/// The last `/`-separated segment of a path.
pub(crate) fn links_title(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

impl Service {
    /// The person's daily page for `date` (`YYYY-MM-DD`), created from
    /// `template` (default: the Daily template) when it doesn't exist yet.
    pub async fn daily_page(
        &self,
        ws: Uuid,
        user: Uuid,
        date: &str,
        folder: &str,
        template: &str,
    ) -> Result<SaveResult, AppError> {
        if date.len() != 10 || NaiveDate::parse_from_str(date, "%Y-%m-%d").is_err() {
            return Err(AppError::invalid("date", "use YYYY-MM-DD"));
        }
        let infer_folder = folder.is_empty();
        let folder = if infer_folder { "Daily" } else { folder };
        let p = valid_note_path(&format!("{folder}/{date}"))?;
        let template = if template.is_empty() {
            TEMPLATE_SET[0].1
        } else {
            template
        };
        pageview::person(user, async {
            let mut tx = self.begin(ws).await?;
            if infer_folder {
                let found = query_pages(
                    &mut tx,
                    ws,
                    PageQuery {
                        audience: "private".into(),
                        properties: json!({"type": "daily", "date": date}).as_object().cloned(),
                        limit: 1,
                        ..PageQuery::default()
                    },
                )
                .await?;
                if let Some(row) = found.rows.first() {
                    let (a, v) = open_page(&mut tx, ws, &row.id.to_string()).await?;
                    return Ok(SaveResult {
                        note: a,
                        version: Some(v),
                        created: false,
                        state: PUBLISHED.to_owned(),
                    });
                }
            }
            if let Some(a) = links::get_note_by_path(&mut tx, ws, &p, Some(user)).await? {
                let v = latest_version(&mut tx, &a).await?;
                return Ok(SaveResult {
                    note: a,
                    version: v,
                    created: false,
                    state: PUBLISHED.to_owned(),
                });
            }
            let props = json!({"type": "daily", "date": date}).as_object().cloned();
            let out = self
                .write(
                    &mut tx,
                    ws,
                    &Actor {
                        kind: "user".into(),
                        id: user,
                    },
                    Save {
                        path: p.clone(),
                        body: render_template(template, date, date, &Properties::new()),
                        mode: MODE_CREATE.to_owned(),
                        properties: props,
                        ..Save::default()
                    },
                    PUBLISHED,
                )
                .await?;
            tx.commit().await.map_err(db)?;
            Ok(out)
        })
        .await
    }

    /// Performs the merge and source removal atomically. A source with
    /// suggestions is retained so a person's review history cannot disappear.
    pub async fn file_capture(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        folder: &str,
        merge: Option<Uuid>,
    ) -> Result<SaveResult, AppError> {
        let Some(merge) = merge else {
            let p = pageview::person(user, async {
                let mut conn = self.pool.acquire().await.map_err(db)?;
                open_page(&mut conn, ws, &id.to_string()).await
            })
            .await?
            .0;
            let to = format!(
                "{}/{}",
                folder.trim_matches('/'),
                links_title(p.path.as_deref().unwrap_or(""))
            );
            let a = pageview::person(user, self.rename(ws, id, &to)).await?;
            return Ok(SaveResult {
                note: a,
                version: None,
                created: false,
                state: String::new(),
            });
        };
        if merge == id {
            return Err(AppError::invalid(
                "merge",
                "cannot merge a page into itself",
            ));
        }
        pageview::person(user, async {
            let mut tx = self.begin(ws).await?;
            let (source, sv) = open_page(&mut tx, ws, &id.to_string()).await?;
            let (target, tv) = open_page(&mut tx, ws, &merge.to_string()).await?;
            if source.audience != target.audience {
                return Err(AppError::invalid(
                    "merge",
                    "pages must have the same audience; share explicitly before merging",
                ));
            }
            if !list_page_reviews(&mut tx, ws, id, Some(user))
                .await?
                .is_empty()
            {
                return Err(AppError::conflict(
                    "review pending changes before merging this capture",
                ));
            }
            let out = self
                .write(
                    &mut tx,
                    ws,
                    &Actor {
                        kind: "user".into(),
                        id: user,
                    },
                    Save {
                        page_id: Some(merge),
                        path: target.path.clone().unwrap_or_default(),
                        body: format!(
                            "{}\n\n{}",
                            tv.body_md.clone().unwrap_or_default(),
                            sv.body_md.clone().unwrap_or_default()
                        ),
                        base_id: Some(tv.id),
                        note: format!("Merged capture: {}", source.title),
                        ..Save::default()
                    },
                    PUBLISHED,
                )
                .await?;
            delete_artifact(&mut tx, ws, id).await?;
            tx.commit().await.map_err(db)?;
            Ok(out)
        })
        .await
    }
}
