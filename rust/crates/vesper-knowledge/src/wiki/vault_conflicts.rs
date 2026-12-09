//! Port of `server/internal/wiki/vault_conflicts.go`: the content of a vault
//! note and the final-path planning done before an import writes anything.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Seek};

use chrono::{DateTime, NaiveDate, Utc};
use serde_json::Value;
use sqlx::PgConnection;
use vesper_core::error::AppError;
use vesper_db::models::KnowledgeImport;
use zip::ZipArchive;

use super::pages::open_page;
use super::queries::db;
use super::service::Service;
use super::vault::{go_path_base, go_path_ext};
use super::vault_jobs::lock_import_lease;
use super::vault_plan::{
    MARKDOWN_FILE_LINK, VaultEntry, VaultPlan, VaultResolver, go_path_dir, import_path,
    read_zip_note, rewrite_vault_links,
};
use crate::artifacts::{
    self, Properties, decode_properties, normalize_properties, reserved_property,
};
use crate::links::{self, Ref, find_note_by_alias, get_note_by_path};

pub(crate) struct VaultContent {
    pub body: String,
    pub properties: Properties,
    pub raw: Value,
    pub aliases: Vec<String>,
    pub created: DateTime<Utc>,
    pub updated: DateTime<Utc>,
}

pub(crate) fn internal(msg: impl std::fmt::Display) -> AppError {
    AppError::internal(std::io::Error::other(msg.to_string()))
}

/// Go `parseVaultTime`.
pub(crate) fn parse_vault_time(
    v: Option<&Value>,
    fallback: Option<DateTime<Utc>>,
) -> DateTime<Utc> {
    if let Some(text) = v.and_then(Value::as_str) {
        if let Ok(t) = DateTime::parse_from_rfc3339(text) {
            return t.with_timezone(&Utc);
        }
        if let Ok(d) = NaiveDate::parse_from_str(text, "%Y-%m-%d")
            && let Some(t) = d.and_hms_opt(0, 0, 0)
        {
            return t.and_utc();
        }
    }
    fallback.unwrap_or_else(Utc::now)
}

/// The member's modification time, when the archive records one.
pub(crate) fn zip_modified<R: Read + Seek>(
    z: &mut ZipArchive<R>,
    i: usize,
) -> Option<DateTime<Utc>> {
    let m = z.by_index_raw(i).ok()?.last_modified()?;
    NaiveDate::from_ymd_opt(
        i32::from(m.year()),
        u32::from(m.month()),
        u32::from(m.day()),
    )?
    .and_hms_opt(
        u32::from(m.hour()),
        u32::from(m.minute()),
        u32::from(m.second()),
    )
    .map(|t| t.and_utc())
}

pub(crate) fn vault_note_content<R: Read + Seek>(
    z: &mut ZipArchive<R>,
    idx: usize,
    e: &VaultEntry,
    entries: &[VaultEntry],
    assets: &HashMap<String, String>,
) -> Result<VaultContent, AppError> {
    let (body, mut props) = read_zip_note(z, idx).map_err(internal)?;
    let modified = zip_modified(z, idx);
    let created = parse_vault_time(props.get("created"), modified);
    let updated = parse_vault_time(props.get("updated"), modified);
    props.retain(|k, _| !(reserved_property(k) || k == "audience"));
    if e.daily {
        props.insert("type".into(), Value::String("daily".into()));
        let base = go_path_base(&e.source);
        let date = &base[..base.len() - go_path_ext(base).len()];
        props.insert("date".into(), Value::String(date.to_owned()));
    }
    if !e.original_title.is_empty() {
        props.insert(
            "obsidian_title".into(),
            Value::String(e.original_title.clone()),
        );
    }
    let safe: Vec<String> = match &e.indexed_aliases {
        Some(v) => v.clone(),
        None => e
            .aliases
            .iter()
            .filter(|a| artifacts::valid_note_path(a).is_ok())
            .cloned()
            .collect(),
    };
    let strings = |v: &[String]| Value::Array(v.iter().cloned().map(Value::String).collect());
    if props.contains_key("aliases") {
        props.insert("aliases".into(), strings(&safe));
    }
    if safe.len() != e.aliases.len() {
        props.insert("vesper_unindexed_aliases".into(), strings(&e.aliases));
    }
    let body = rewrite_vault_links(&body, &e.source, entries, assets);
    let raw = normalize_properties(&props)?;
    Ok(VaultContent {
        body,
        properties: props,
        raw,
        aliases: safe,
        created,
        updated,
    })
}

impl Service {
    /// Final paths are chosen together before rewriting any bodies. Keep-both
    /// copies propagate through incoming links, preserving the imported graph
    /// while leaving the originals untouched. An unchanged re-import creates
    /// no copies.
    pub(crate) async fn prepare_vault_plan<R: Read + Seek>(
        &self,
        job: &KnowledgeImport,
        plan: &mut VaultPlan,
        z: &mut ZipArchive<R>,
        files: &HashMap<String, usize>,
        assets: &HashMap<String, String>,
    ) -> Result<(), AppError> {
        let mut tx = self.begin(job.workspace_id).await?;
        lock_import_lease(&mut tx, job).await?;
        index_vault_aliases(&mut tx, job, plan).await?;
        if job.policy == "keep_both" {
            self.plan_copies(&mut tx, job, plan, z, files, assets)
                .await?;
        }
        tx.commit().await.map_err(db)
    }

    async fn plan_copies<R: Read + Seek>(
        &self,
        conn: &mut PgConnection,
        job: &KnowledgeImport,
        plan: &mut VaultPlan,
        z: &mut ZipArchive<R>,
        files: &HashMap<String, usize>,
        assets: &HashMap<String, String>,
    ) -> Result<(), AppError> {
        let mut by_source: HashMap<String, usize> = HashMap::new();
        let mut parents: HashMap<String, Vec<String>> = HashMap::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        let mut copies: HashSet<String> = HashSet::new();
        for i in 0..plan.entries.len() {
            let e = plan.entries[i].clone();
            if e.kind != "note" || !e.error.is_empty() {
                continue;
            }
            by_source.insert(e.source.clone(), i);
            let idx = *files
                .get(&e.source)
                .ok_or_else(|| internal("archive member disappeared"))?;
            let content = match vault_note_content(z, idx, &e, &plan.entries, assets) {
                Ok(c) => c,
                Err(err) => {
                    plan.entries[i].error = err.to_string();
                    continue;
                }
            };
            let mut refs = links::parse(&content.body);
            // Read raw references too: normalized paths resolve via the plan, while
            // relative Markdown file links still need their original vault location.
            let (raw, _) = read_zip_note(z, idx).map_err(internal)?;
            refs.extend(links::parse(&raw));
            for m in MARKDOWN_FILE_LINK.captures_iter(&raw) {
                let target = m[3].split('#').next().unwrap_or("").to_owned();
                refs.push(Ref {
                    target,
                    ..Ref::default()
                });
            }
            {
                let resolver = VaultResolver::new(&plan.entries);
                for r in &refs {
                    if let Some(t) = resolver.resolve(&e.source, &r.target)
                        && t.kind == "note"
                    {
                        parents
                            .entry(t.source.clone())
                            .or_default()
                            .push(e.source.clone());
                    }
                }
            }
            let Some(existing) = e.existing_id else {
                continue;
            };
            let (a, v) = open_page(conn, job.workspace_id, &existing.to_string()).await?;
            let old = normalize_properties(&decode_properties(&v.properties)).ok();
            if v.body_md.as_deref() != Some(content.body.as_str())
                || old.as_ref() != Some(&content.raw)
                || a.title != e.title
            {
                copies.insert(e.source.clone());
                queue.push_back(e.source.clone());
            }
        }
        while let Some(source) = queue.pop_front() {
            for parent in parents.get(&source).cloned().unwrap_or_default() {
                if let Some(&i) = by_source.get(&parent)
                    && plan.entries[i].existing_id.is_some()
                    && !copies.contains(&parent)
                {
                    copies.insert(parent.clone());
                    queue.push_back(parent);
                }
            }
        }
        let mut allocated: HashSet<String> =
            plan.entries.iter().map(|e| e.path.to_lowercase()).collect();
        for e in &mut plan.entries {
            if !copies.contains(&e.source) {
                continue;
            }
            let mut folder = go_path_dir(&import_path(&format!("{}.md", e.path), ""));
            if folder == "." {
                folder.clear();
            }
            let label = format!("{} imported {}", e.title, &job.id.to_string()[..8]);
            let mut p =
                artifacts::derived_note_path_in_folder(conn, job.workspace_id, &label, &folder)
                    .await?;
            let mut n = 2;
            while allocated.contains(&p.to_lowercase()) {
                p = artifacts::derived_note_path_in_folder(
                    conn,
                    job.workspace_id,
                    &format!("{n} {label}"),
                    &folder,
                )
                .await?;
                n += 1;
            }
            allocated.insert(p.to_lowercase());
            e.path = p;
            e.duplicate = true;
            e.renamed = true;
        }
        index_vault_aliases(conn, job, plan).await
    }
}

pub(crate) async fn index_vault_aliases(
    conn: &mut PgConnection,
    job: &KnowledgeImport,
    plan: &mut VaultPlan,
) -> Result<(), AppError> {
    let viewer = Some(job.user_id);
    let mut claimed: HashMap<String, String> = HashMap::new();
    for e in &mut plan.entries {
        if e.kind != "note" || !e.error.is_empty() {
            continue;
        }
        let mut indexed = Vec::new();
        for alias in e.aliases.clone() {
            if artifacts::valid_note_path(&alias).is_err() {
                continue;
            }
            let other = get_note_by_path(conn, job.workspace_id, &alias, viewer).await?;
            if let Some(o) = other
                && (e.duplicate || e.existing_id != Some(o.id))
            {
                continue;
            }
            let other = find_note_by_alias(conn, job.workspace_id, &alias, viewer).await?;
            if let Some(o) = other
                && (e.duplicate || e.existing_id != Some(o.id))
            {
                continue;
            }
            let key = alias.to_lowercase();
            if claimed.get(&key).is_some_and(|s| *s != e.source) {
                continue;
            }
            claimed.insert(key, e.source.clone());
            indexed.push(alias);
        }
        e.indexed_aliases = Some(indexed);
    }
    Ok(())
}
