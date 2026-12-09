//! Port of `server/internal/wiki/vault.go`: exporting the wiki as an
//! Obsidian-compatible vault zip, the simple one-transaction import, and
//! frontmatter splitting.
//!
//! Go streams the zip to an `io.Writer`; the Rust `zip` writer needs `Seek`,
//! so the archive is built in memory and then written out.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Cursor, Read, Write};

use chrono::{DateTime, Datelike, SecondsFormat, Timelike, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgConnection;
use tokio::io::AsyncReadExt;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::KnowledgeAsset;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::assets::get_knowledge_asset;
use super::notes::Save;
use super::queries::db;
use super::service::Service;
use crate::artifacts::{
    Actor, MAX_MARKDOWN_BYTES, PUBLISHED, Properties, decode_properties, reserved_property,
    string_list,
};
use crate::links;

fn zip_err(e: zip::result::ZipError) -> AppError {
    AppError::internal(e)
}

fn zip_time(t: DateTime<Utc>) -> zip::DateTime {
    zip::DateTime::from_date_and_time(
        u16::try_from(t.year()).unwrap_or(1980),
        t.month() as u8,
        t.day() as u8,
        t.hour() as u8,
        t.minute() as u8,
        t.second() as u8,
    )
    .unwrap_or_default()
}

pub(crate) fn go_path_base(p: &str) -> &str {
    let p = p.trim_end_matches('/');
    p.rsplit('/').next().unwrap_or(p)
}

/// Go `path.Ext`.
pub(crate) fn go_path_ext(p: &str) -> &str {
    for (i, c) in p.char_indices().rev() {
        if c == '/' {
            break;
        }
        if c == '.' {
            return &p[i..];
        }
    }
    ""
}

#[derive(sqlx::FromRow)]
pub(crate) struct ExportNoteRow {
    pub id: Uuid,
    pub path: Option<String>,
    pub title: String,
    pub audience: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub body_md: Option<String>,
    pub properties: Value,
}

/// An object store and bucket attachments are read from.
pub(crate) type Objects<'a> = Option<(&'a vesper_core::blob::Store, &'a str)>;

/// Writes every published note as an Obsidian-compatible vault: one
/// `<path>.md` per page, `[[wikilinks]]` as written, properties as
/// frontmatter. Attachments are not included.
pub async fn export(
    conn: &mut PgConnection,
    ws: Uuid,
    w: &mut (dyn Write + Send),
) -> Result<(), AppError> {
    export_vault_inner(conn, ws, w, None).await
}

impl Service {
    /// `export`, with the attachments the viewer can read when vault storage
    /// is available.
    pub async fn export_vault(&self, ws: Uuid, w: &mut (dyn Write + Send)) -> Result<(), AppError> {
        let objects = self.vault_objects().ok();
        let mut conn = self.pool.acquire().await.map_err(db)?;
        export_vault_inner(
            &mut conn,
            ws,
            w,
            objects.as_ref().map(|(o, b)| (o.as_ref(), b.as_str())),
        )
        .await
    }
}

/// `ExportNotes`: every visible published note with its current version.
pub(crate) async fn export_notes(
    conn: &mut PgConnection,
    ws: Uuid,
    viewer: Option<Uuid>,
) -> Result<Vec<ExportNoteRow>, AppError> {
    sqlx::query_as::<_, ExportNoteRow>(
        "SELECT ar.id, ar.path, ar.title, ar.audience, ar.author_type, ar.author_id, ar.created_at, ar.updated_at, v.body_md, v.properties
FROM artifacts ar
JOIN artifact_versions v ON v.id = ar.current_version_id
WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ar.workspace_id = $1 AND ar.type = 'note'
ORDER BY lower(ar.path)",
    )
    .bind(ws)
    .bind(viewer)
    .fetch_all(conn)
    .await
    .map_err(db)
}

async fn export_vault_inner(
    conn: &mut PgConnection,
    ws: Uuid,
    w: &mut (dyn Write + Send),
    objects: Objects<'_>,
) -> Result<(), AppError> {
    let viewer = pageview::from().user_id;
    let rows = export_notes(conn, ws, viewer).await?;
    let mut z = ZipWriter::new(Cursor::new(Vec::<u8>::new()));
    let mut assets: BTreeMap<String, KnowledgeAsset> = BTreeMap::new();
    let mut filenames: HashSet<String> = HashSet::new();
    for r in rows {
        let (Some(path), Some(body)) = (r.path.as_deref(), r.body_md.as_deref()) else {
            continue;
        };
        let mut name = format!("{path}.md");
        if filenames.contains(&name.to_lowercase()) {
            name = format!("{path} {}.md", &r.id.to_string()[..8]);
        }
        filenames.insert(name.to_lowercase());
        let mut body = body.to_owned();
        if objects.is_some() {
            // Resolve every attachment the body references first; the rewrite
            // itself is synchronous.
            let mut found: HashMap<Uuid, KnowledgeAsset> = HashMap::new();
            for rf in links::parse(&body) {
                let Some(raw) = rf.target.strip_prefix("attachment:") else {
                    continue;
                };
                let Ok(id) = Uuid::parse_str(raw.split('/').next().unwrap_or("")) else {
                    continue;
                };
                if found.contains_key(&id) {
                    continue;
                }
                let asset = get_knowledge_asset(conn, ws, id, viewer)
                    .await?
                    .ok_or(AppError::NotFound)?;
                found.insert(id, asset);
            }
            body = links::rewrite_refs(&body, |rf| {
                let Some(raw) = rf.target.strip_prefix("attachment:") else {
                    return rf.raw.clone();
                };
                let Ok(id) = Uuid::parse_str(raw.split('/').next().unwrap_or("")) else {
                    return rf.raw.clone();
                };
                let Some(asset) = found.get(&id) else {
                    return rf.raw.clone();
                };
                let p = format!(
                    "attachments/{}/{}",
                    asset.content_hash,
                    go_path_base(&asset.filename)
                );
                assets.insert(p.clone(), asset.clone());
                let mut target = p;
                if !rf.anchor.is_empty() {
                    target.push('#');
                    target.push_str(&rf.anchor);
                }
                if !rf.display.is_empty() {
                    target.push('|');
                    target.push_str(&rf.display);
                }
                let prefix = if rf.embed { "!" } else { "" };
                format!("{prefix}[[{target}]]")
            });
        }
        z.start_file(
            &name,
            SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .last_modified_time(zip_time(r.updated_at)),
        )
        .map_err(zip_err)?;
        let mut props = decode_properties(&r.properties);
        if let Some(original) = props.get("vesper_unindexed_aliases").cloned() {
            let extra = string_list(Some(&original)).unwrap_or_default();
            let mut aliases = string_list(props.get("aliases")).unwrap_or_default();
            for alias in extra {
                if !aliases.contains(&alias) {
                    aliases.push(alias);
                }
            }
            props.insert(
                "aliases".to_owned(),
                Value::Array(aliases.into_iter().map(Value::String).collect()),
            );
        }
        let mut fm = serde_yaml::Mapping::new();
        let mut add = |k: &str, v: serde_yaml::Value| {
            fm.insert(serde_yaml::Value::String(k.to_owned()), v);
        };
        for (k, v) in [
            ("vesper_id", r.id.to_string()),
            (
                "created",
                r.created_at.to_rfc3339_opts(SecondsFormat::Secs, true),
            ),
            (
                "updated",
                r.updated_at.to_rfc3339_opts(SecondsFormat::Secs, true),
            ),
            ("title", r.title.clone()),
            ("audience", r.audience.clone()),
        ] {
            add(k, serde_yaml::Value::String(v));
        }
        let mut keys: Vec<&String> = props.keys().filter(|k| !reserved_property(k)).collect();
        keys.sort();
        for k in keys {
            let v = serde_yaml::to_value(&props[k]).map_err(AppError::internal)?;
            add(k, v);
        }
        let b = serde_yaml::to_string(&fm).map_err(AppError::internal)?;
        z.write_all(format!("---\n{b}---\n\n{body}").as_bytes())
            .map_err(AppError::internal)?;
    }
    if let Some((_, _)) = objects {
        let all = sqlx::query_as::<_, KnowledgeAsset>(
            "SELECT k.id, k.workspace_id, k.owner_user_id, k.content_hash, k.blob_key, k.filename, k.content_type, k.size_bytes, k.created_at FROM knowledge_assets k WHERE k.workspace_id=$1
AND (k.owner_user_id=$2::uuid OR EXISTS(
 SELECT 1 FROM page_asset_refs r JOIN artifact_versions v ON v.id=r.version_id JOIN artifacts a ON a.id=v.artifact_id
 WHERE r.asset_id=k.id AND artifact_visible(a.audience,a.owner_user_id,$2::uuid))) ORDER BY k.content_hash,k.id",
        )
        .bind(ws)
        .bind(viewer)
        .fetch_all(&mut *conn)
        .await
        .map_err(db)?;
        for asset in all {
            assets.insert(
                format!(
                    "attachments/{}/{}",
                    asset.content_hash,
                    go_path_base(&asset.filename)
                ),
                asset,
            );
        }
    }
    if let Some((store, bucket)) = objects {
        for (name, asset) in &assets {
            z.start_file(
                name,
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
            )
            .map_err(zip_err)?;
            let mut obj = store
                .open(bucket, &asset.blob_key)
                .await
                .map_err(AppError::internal)?;
            let mut data = Vec::new();
            obj.read_to_end(&mut data)
                .await
                .map_err(AppError::internal)?;
            z.write_all(&data).map_err(AppError::internal)?;
        }
    }
    let out = z.finish().map_err(zip_err)?.into_inner();
    w.write_all(&out).map_err(AppError::internal)
}

/// Counts what an import did.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ImportResult {
    pub created: i64,
    pub updated: i64,
    pub unchanged: i64,
    pub skipped: Vec<String>,
}

const MAX_VAULT_BYTES: usize = 50 << 20;

impl Service {
    /// Reads a vault zip: each `.md` file becomes (or replaces) the note at
    /// its path. Frontmatter is stored with the body on the published
    /// version. Everything is one transaction, so a bad file leaves the wiki
    /// untouched.
    pub async fn import(
        &self,
        ws: Uuid,
        user: Uuid,
        data: &[u8],
    ) -> Result<ImportResult, AppError> {
        if data.len() > MAX_VAULT_BYTES {
            return Err(AppError::invalid("file", "vaults are limited to 50 MB"));
        }
        let mut z = ZipArchive::new(Cursor::new(data))
            .map_err(|_| AppError::invalid("file", "isn't a zip file"))?;
        pageview::person(user, async {
            let mut res = ImportResult::default();
            let mut tx = self.begin(ws).await?;
            for i in 0..z.len() {
                let (name, is_dir, size) = {
                    let f = z.by_index_raw(i).map_err(zip_err)?;
                    (member_name(&f).replace('\\', "/"), f.is_dir(), f.size())
                };
                let base = go_path_base(&name);
                if is_dir
                    || base.starts_with('.')
                    || name.contains("/.")
                    || name.starts_with("__MACOSX/")
                {
                    continue;
                }
                if !go_path_ext(&name).eq_ignore_ascii_case(".md") {
                    res.skipped.push(name);
                    continue;
                }
                if size > MAX_MARKDOWN_BYTES as u64 {
                    return Err(AppError::invalid(
                        "file",
                        format!("{name} is larger than 2 MB"),
                    ));
                }
                let mut b = Vec::new();
                z.by_index(i)
                    .map_err(zip_err)?
                    .take(MAX_MARKDOWN_BYTES as u64 + 1)
                    .read_to_end(&mut b)
                    .map_err(AppError::internal)?;
                let (body, mut props) =
                    split_frontmatter(&String::from_utf8_lossy(&b)).map_err(|e| match e {
                        AppError::Invalid { message, .. } => AppError::invalid(
                            "file",
                            format!("{name}: invalid frontmatter: {message}"),
                        ),
                        other => other,
                    })?;
                let title = props
                    .get("title")
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned);
                props.retain(|k, _| !reserved_property(k));
                if body.trim().is_empty() {
                    res.skipped.push(name);
                    continue;
                }
                let ext = go_path_ext(&name).len();
                let p = name[..name.len() - ext].to_owned();
                let r = self
                    .write(
                        &mut tx,
                        ws,
                        &Actor {
                            kind: "user".into(),
                            id: user,
                        },
                        Save {
                            path: p,
                            body,
                            title,
                            properties: Some(props),
                            note: "Imported".to_owned(),
                            ..Save::default()
                        },
                        PUBLISHED,
                    )
                    .await
                    .map_err(|e| match e {
                        AppError::Invalid { message, .. } => {
                            AppError::invalid("file", format!("{name}: {message}"))
                        }
                        other => other,
                    })?;
                if r.created {
                    res.created += 1;
                } else if r.version.is_none() {
                    res.unchanged += 1;
                } else {
                    res.updated += 1;
                }
            }
            tx.commit().await.map_err(db)?;
            Ok(res)
        })
        .await
    }
}

/// An archive member's name, lossy when it isn't UTF-8.
pub(crate) fn member_name<R: Read>(f: &zip::read::ZipFile<'_, R>) -> String {
    f.name()
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| String::from_utf8_lossy(f.name_raw()).into_owned())
}

/// YAML's timestamps stay strings; unknown nested maps are retained as YAML
/// text rather than being silently dropped. Malformed frontmatter aborts the
/// transaction, like any other validation error.
pub fn split_frontmatter(md: &str) -> Result<(String, Properties), AppError> {
    let mut props = Properties::new();
    let md = md.replace("\r\n", "\n");
    let md = md.strip_prefix('\u{feff}').unwrap_or(&md);
    if !md.starts_with("---\n") {
        return Ok((md.to_owned(), props));
    }
    let mut offset = 4;
    let mut end: Option<usize> = None;
    for line in md[4..].split_inclusive('\n') {
        if line.trim_end_matches([' ', '\t', '\r', '\n']) == "---" {
            end = Some(offset);
            offset += line.len();
            break;
        }
        offset += line.len();
    }
    let Some(end) = end else {
        return Err(AppError::invalid("properties", "unclosed YAML block"));
    };
    let doc: serde_yaml::Value = serde_yaml::from_str(&md[4..end])
        .map_err(|e| AppError::invalid("properties", e.to_string()))?;
    match doc {
        serde_yaml::Value::Null => {}
        serde_yaml::Value::Mapping(root) => {
            let mut seen: HashSet<String> = HashSet::new();
            for (key, n) in root {
                let serde_yaml::Value::String(key) = key else {
                    return Err(AppError::invalid(
                        "properties",
                        "keys must be unique strings",
                    ));
                };
                if !seen.insert(key.clone()) {
                    return Err(AppError::invalid(
                        "properties",
                        "keys must be unique strings",
                    ));
                }
                let val = match &n {
                    serde_yaml::Value::Mapping(_) => {
                        Value::String(serde_yaml::to_string(&n).map_err(AppError::internal)?)
                    }
                    other => serde_json::to_value(other)
                        .map_err(|e| AppError::invalid("properties", e.to_string()))?,
                };
                props.insert(key, val);
            }
        }
        _ => return Err(AppError::invalid("properties", "must be a mapping")),
    }
    let rest = &md[offset..];
    Ok((rest.strip_prefix('\n').unwrap_or(rest).to_owned(), props))
}
