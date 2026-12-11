//! Port of `server/internal/wiki/vault_jobs.go`: queued vault imports, the
//! worker that scans and applies them, and undo.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::{
    Artifact, ChatAttachment, KnowledgeAsset, KnowledgeImport, KnowledgeImportFile,
    KnowledgeImportSource,
};
use zip::ZipArchive;

use super::assets::{get_knowledge_asset, sniff_content_type};
use super::embeds::attachment_ref;
use super::notes::{MODE_CREATE, MODE_REPLACE, Save, rename_note};
use super::queries::{db, delete_artifact, get_artifact, get_artifact_version, lock_artifact};
use super::service::Service;
use super::vault::{go_path_base, go_path_ext, member_name};
use super::vault_conflicts::{internal, vault_note_content};
use super::vault_plan::{MAX_VAULT_UPLOAD, VaultEntry, VaultPlan, plan_vault};
use crate::artifacts::{
    self, Actor, PUBLISHED, SUGGESTED, decode_properties, normalize_properties,
};
use crate::links::get_note_by_path;
use crate::links::resolve::ARTIFACT_COLUMNS as ARTIFACT_COLUMNS_PUB;

const VAULT_IDLE_POLL: Duration = Duration::from_secs(60);
const VAULT_RETRY_POLL: Duration = Duration::from_secs(2);
const VAULT_ASSET_SWEEP_EVERY: Duration = Duration::from_secs(600);
const MAX_VAULT_ENTRY: u64 = 512 << 20;

const IMPORT_COLS: &str = "id, workspace_id, user_id, blob_key, folder, policy, state, plan, report, error, files_done, lease_id, lease_until, created_at, updated_at, archive_deleted";

/// `KNOWLEDGE_IMPORT_MAX_BYTES` or the 2 GiB default.
pub fn vault_upload_limit() -> i64 {
    if let Ok(raw) = std::env::var("KNOWLEDGE_IMPORT_MAX_BYTES")
        && let Ok(n) = raw.parse::<i64>()
        && n > 0
    {
        return n;
    }
    MAX_VAULT_UPLOAD
}

fn io_err(e: std::io::Error) -> AppError {
    AppError::internal(e)
}

// ------------------------------------------------------------ queries

/// `LockKnowledgeImportLease`: the lease must still be live.
pub(crate) async fn lock_import_lease(
    conn: &mut PgConnection,
    job: &KnowledgeImport,
) -> Result<KnowledgeImport, AppError> {
    sqlx::query_as::<_, KnowledgeImport>(sqlx::AssertSqlSafe(format!(
        "SELECT {IMPORT_COLS} FROM knowledge_imports WHERE id=$1 AND lease_id=$2 AND state='importing' AND lease_until>now() FOR UPDATE"
    )))
    .bind(job.id)
    .bind(job.lease_id)
    .fetch_one(conn)
    .await
    .map_err(db)
}

async fn get_import_source(
    conn: &mut PgConnection,
    job: &KnowledgeImport,
    source_path: &str,
) -> Result<Option<KnowledgeImportSource>, AppError> {
    sqlx::query_as::<_, KnowledgeImportSource>(
        "SELECT s.workspace_id, s.user_id, s.folder, s.source_path, s.artifact_id, s.version_id FROM knowledge_import_sources s JOIN artifacts a ON a.id=s.artifact_id
WHERE s.workspace_id=$1 AND s.user_id=$2 AND s.folder=$3 AND s.source_path=$4
AND artifact_visible(a.audience,a.owner_user_id,$5::uuid)",
    )
    .bind(job.workspace_id)
    .bind(job.user_id)
    .bind(&job.folder)
    .bind(source_path)
    .bind(job.user_id)
    .fetch_optional(conn)
    .await
    .map_err(db)
}

#[derive(Default)]
struct RecordFile<'a> {
    source_path: &'a str,
    artifact_id: Option<Uuid>,
    before_id: Option<Uuid>,
    applied_id: Option<Uuid>,
    asset_id: Option<Uuid>,
    created: bool,
    status: &'a str,
    before_title: Option<String>,
    before_path: Option<String>,
    applied_title: Option<String>,
    applied_path: Option<String>,
}

async fn record_import_file(
    conn: &mut PgConnection,
    import_id: Uuid,
    r: RecordFile<'_>,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO knowledge_import_files(import_id,source_path,artifact_id,before_id,applied_id,asset_id,created,status,before_title,before_path,applied_title,applied_path)
VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12) ON CONFLICT(import_id,source_path) DO NOTHING",
    )
    .bind(import_id)
    .bind(r.source_path)
    .bind(r.artifact_id)
    .bind(r.before_id)
    .bind(r.applied_id)
    .bind(r.asset_id)
    .bind(r.created)
    .bind(r.status)
    .bind(r.before_title)
    .bind(r.before_path)
    .bind(r.applied_title)
    .bind(r.applied_path)
    .execute(conn)
    .await
    .map_err(db)?;
    Ok(())
}

async fn set_import_source(
    conn: &mut PgConnection,
    job: &KnowledgeImport,
    source_path: &str,
    artifact_id: Uuid,
    version_id: Option<Uuid>,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO knowledge_import_sources(workspace_id,user_id,folder,source_path,artifact_id,version_id)
SELECT $1,$2,$3,$4,a.id,$5
FROM artifacts a WHERE a.id=$6 AND a.workspace_id=$1
AND artifact_visible(a.audience,a.owner_user_id,$7::uuid)
ON CONFLICT(workspace_id,user_id,folder,source_path) DO UPDATE SET artifact_id=excluded.artifact_id,version_id=excluded.version_id",
    )
    .bind(job.workspace_id)
    .bind(job.user_id)
    .bind(&job.folder)
    .bind(source_path)
    .bind(version_id)
    .bind(artifact_id)
    .bind(job.user_id)
    .execute(conn)
    .await
    .map_err(db)?;
    Ok(())
}

async fn list_import_files(
    conn: &mut PgConnection,
    import_id: Uuid,
) -> Result<Vec<KnowledgeImportFile>, AppError> {
    sqlx::query_as::<_, KnowledgeImportFile>(
        "SELECT import_id, source_path, artifact_id, before_id, applied_id, asset_id, created, status, applied_at, before_title, before_path, applied_title, applied_path FROM knowledge_import_files WHERE import_id=$1 ORDER BY source_path",
    )
    .bind(import_id)
    .fetch_all(conn)
    .await
    .map_err(db)
}

async fn own_asset_by_hash(
    conn: &mut PgConnection,
    job: &KnowledgeImport,
    hash: &str,
) -> Result<Option<KnowledgeAsset>, AppError> {
    sqlx::query_as::<_, KnowledgeAsset>(
        "SELECT id, workspace_id, owner_user_id, content_hash, blob_key, filename, content_type, size_bytes, created_at FROM knowledge_assets WHERE workspace_id=$1 AND owner_user_id=$2 AND content_hash=$3",
    )
    .bind(job.workspace_id)
    .bind(job.user_id)
    .bind(hash)
    .fetch_optional(conn)
    .await
    .map_err(db)
}

// ------------------------------------------------------------ queueing

impl Service {
    /// Spools to bounded temporary storage because object stores want an
    /// exact content length and ZIP needs random access. The archive never
    /// lives in RAM.
    pub async fn queue_vault(
        &self,
        ws: Uuid,
        user: Uuid,
        folder: &str,
        reader: impl AsyncRead + Unpin,
    ) -> Result<KnowledgeImport, AppError> {
        let (objects, bucket) = self.vault_objects()?;
        if !folder.is_empty() {
            artifacts::valid_note_path(&format!("{}/placeholder", folder.trim_matches('/')))?;
        }
        let std_file = tempfile::tempfile().map_err(io_err)?;
        let mut file = tokio::fs::File::from_std(std_file.try_clone().map_err(io_err)?);
        let limit = vault_upload_limit();
        let n = tokio::io::copy(&mut reader.take(limit as u64 + 1), &mut file)
            .await
            .map_err(io_err)?;
        tokio::io::AsyncWriteExt::flush(&mut file)
            .await
            .map_err(io_err)?;
        if n > limit as u64 {
            return Err(AppError::invalid(
                "file",
                "vault exceeds the configured upload limit",
            ));
        }
        if n == 0 {
            return Err(AppError::invalid("file", "archive is empty"));
        }
        let mut std_file = std_file;
        std_file.seek(SeekFrom::Start(0)).map_err(io_err)?;
        let key = format!("knowledge-imports/{ws}/{user}/{}.zip", Uuid::new_v4());
        objects
            .put(
                &bucket,
                &key,
                tokio::fs::File::from_std(std_file),
                n,
                "application/zip",
            )
            .await
            .map_err(AppError::internal)?;
        let job = sqlx::query_as::<_, KnowledgeImport>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO knowledge_imports(workspace_id,user_id,blob_key,folder)VALUES($1,$2,$3,$4) RETURNING {IMPORT_COLS}"
        )))
        .bind(ws)
        .bind(user)
        .bind(&key)
        .bind(folder.trim_matches('/'))
        .fetch_one(&self.pool)
        .await
        .map_err(db);
        if job.is_err() {
            let _ = objects.delete(&bucket, &key).await;
        }
        job
    }

    pub async fn queue_attached_vault(
        &self,
        ws: Uuid,
        user: Uuid,
        attachment: Uuid,
        folder: &str,
    ) -> Result<KnowledgeImport, AppError> {
        let (objects, bucket) = self.vault_objects()?;
        let a = sqlx::query_as::<_, ChatAttachment>(
            "SELECT id, workspace_id, user_id, message_id, filename, content_type, size_bytes, blob_key, created_at, source FROM chat_attachments WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(attachment)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?
        .ok_or(AppError::NotFound)?;
        if a.message_id.is_none() {
            return Err(AppError::invalid(
                "attachment",
                "send this file in chat before importing it",
            ));
        }
        let object = objects
            .open(&bucket, &a.blob_key)
            .await
            .map_err(AppError::internal)?;
        self.queue_vault(ws, user, folder, object).await
    }

    // -------------------------------------------------------- worker

    pub async fn run_vault_worker(&self, cancel: CancellationToken) {
        self.run_vault_worker_with(cancel, VAULT_IDLE_POLL, VAULT_ASSET_SWEEP_EVERY)
            .await;
    }

    pub async fn run_vault_worker_with(
        &self,
        cancel: CancellationToken,
        idle_poll: Duration,
        asset_sweep_every: Duration,
    ) {
        let idle_poll = if idle_poll.is_zero() {
            VAULT_IDLE_POLL
        } else {
            idle_poll
        };
        let asset_sweep_every = if asset_sweep_every.is_zero() {
            VAULT_ASSET_SWEEP_EVERY
        } else {
            asset_sweep_every
        };
        let wake = std::sync::Arc::new(tokio::sync::Notify::new());
        let (state_tx, mut state_rx) = tokio::sync::mpsc::channel::<bool>(4);
        tokio::spawn(listen_for_vault_work(
            self.pool.clone(),
            cancel.clone(),
            wake.clone(),
            state_tx,
        ));
        let mut listener_up = false;
        let mut last_sweep = tokio::time::Instant::now();
        loop {
            if cancel.is_cancelled() {
                return;
            }
            if last_sweep.elapsed() > asset_sweep_every {
                if let Err(e) = self.sweep_knowledge_assets().await
                    && !cancel.is_cancelled()
                {
                    tracing::error!(error = %e, "knowledge asset sweep");
                }
                last_sweep = tokio::time::Instant::now();
            }
            let worked = match self.process_next_vault().await {
                Ok(w) => w,
                Err(e) => {
                    if !cancel.is_cancelled() {
                        tracing::error!(error = %e, "knowledge import");
                    }
                    false
                }
            };
            if worked && !cancel.is_cancelled() {
                continue;
            }
            let delay = if listener_up {
                idle_poll
            } else {
                VAULT_RETRY_POLL
            };
            tokio::select! {
                () = cancel.cancelled() => return,
                up = state_rx.recv() => {
                    listener_up = up.unwrap_or(false);
                }
                () = wake.notified() => {}
                () = tokio::time::sleep(delay) => {}
            }
        }
    }

    /// Claims and runs one queued import; false when none was waiting.
    pub async fn process_next_vault(&self) -> Result<bool, AppError> {
        let lease = Uuid::new_v4();
        let claimed = sqlx::query_as::<_, KnowledgeImport>(sqlx::AssertSqlSafe(format!(
            "UPDATE knowledge_imports SET state=CASE WHEN state IN('queued','scanning') THEN 'scanning' ELSE 'importing' END,
 lease_id=$1,lease_until=now()+interval '10 minutes',updated_at=now()
WHERE id=(SELECT id FROM knowledge_imports WHERE state IN('queued','queued_commit') OR (state IN('scanning','importing') AND lease_until<now()) ORDER BY created_at LIMIT 1 FOR UPDATE SKIP LOCKED) RETURNING {IMPORT_COLS}"
        )))
        .bind(lease)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let Some(mut job) = claimed else {
            return Ok(false);
        };
        let user = job.user_id;
        let res = Box::pin(pageview::person(user, self.process_vault(&mut job))).await;
        if let Err(err) = res {
            let write = sqlx::query(
                "UPDATE knowledge_imports SET state=$1,plan=$2,report=$3,error=$4,files_done=$5,
 lease_until=now()+interval '10 minutes',updated_at=now()
WHERE id=$6 AND lease_id=$7",
            )
            .bind("failed")
            .bind(&job.plan)
            .bind(&job.report)
            .bind(err.to_string())
            .bind(job.files_done)
            .bind(job.id)
            .bind(lease)
            .execute(&self.pool)
            .await;
            if let Err(write_err) = write {
                return Err(internal(format!("{err}; saving failure: {write_err}")));
            }
            return Err(err);
        }
        Ok(true)
    }

    async fn open_vault(&self, job: &KnowledgeImport) -> Result<ZipArchive<File>, AppError> {
        let (objects, bucket) = self.vault_objects()?;
        let object = objects
            .open(&bucket, &job.blob_key)
            .await
            .map_err(AppError::internal)?;
        let std_file = tempfile::tempfile().map_err(io_err)?;
        let mut file = tokio::fs::File::from_std(std_file.try_clone().map_err(io_err)?);
        let limit = vault_upload_limit() as u64;
        let n = tokio::io::copy(&mut object.take(limit + 1), &mut file)
            .await
            .map_err(io_err)?;
        tokio::io::AsyncWriteExt::flush(&mut file)
            .await
            .map_err(io_err)?;
        if n > limit {
            return Err(AppError::invalid("file", "archive exceeds upload limit"));
        }
        ZipArchive::new(std_file).map_err(|_| AppError::invalid("file", "not a valid zip archive"))
    }

    async fn process_vault(&self, job: &mut KnowledgeImport) -> Result<(), AppError> {
        let mut z = self.open_vault(job).await?;
        if job.state == "scanning" {
            return Box::pin(self.scan_vault(job, &mut z)).await;
        }
        let mut plan: VaultPlan =
            serde_json::from_value(job.plan.clone()).map_err(AppError::internal)?;
        let mut files: HashMap<String, usize> = HashMap::new();
        for i in 0..z.len() {
            let f = z.by_index_raw(i).map_err(internal)?;
            files.insert(member_name(&f), i);
        }
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let prior = list_import_files(&mut conn, job.id).await?;
        let mut done: HashMap<String, KnowledgeImportFile> = HashMap::new();
        let mut asset_refs: HashMap<String, String> = HashMap::new();
        for item in prior {
            if let Some(aid) = item.asset_id
                && let Some(asset) =
                    get_knowledge_asset(&mut conn, job.workspace_id, aid, Some(job.user_id)).await?
            {
                asset_refs.insert(
                    item.source_path.clone(),
                    attachment_ref(asset.id, &asset.filename),
                );
            }
            done.insert(item.source_path.clone(), item);
        }
        drop(conn);
        let mut reports: Vec<Value> =
            serde_json::from_value(job.report.clone()).unwrap_or_default();
        let mut report_index: HashMap<String, usize> = HashMap::new();
        for (i, r) in reports.iter().enumerate() {
            if let Some(name) = r.get("source").and_then(Value::as_str) {
                report_index.insert(name.to_owned(), i);
            }
        }
        for pass in 0..2 {
            if pass == 1 && !plan.prepared {
                self.prepare_vault_plan(job, &mut plan, &mut z, &files, &asset_refs)
                    .await?;
                plan.prepared = true;
                job.plan = serde_json::to_value(&plan).map_err(AppError::internal)?;
                self.persist_vault(job).await?;
            }
            let entries = plan.entries.clone();
            for e in &entries {
                if (pass == 0) != (e.kind == "attachment") {
                    continue;
                }
                if done.contains_key(&e.source) {
                    continue;
                }
                let mut status = "created".to_owned();
                let mut reason = e.error.clone();
                if !reason.is_empty() {
                    status = "skipped".to_owned();
                } else if e.kind == "attachment" {
                    let Some(&idx) = files.get(&e.source) else {
                        return Err(AppError::invalid("file", "archive member disappeared"));
                    };
                    let mut conn = self.pool.acquire().await.map_err(db)?;
                    let reused = own_asset_by_hash(&mut conn, job, &e.hash).await?.is_some();
                    drop(conn);
                    match self.import_attachment(job, &mut z, idx).await {
                        Err(err) => {
                            status = "failed".to_owned();
                            reason = err.to_string();
                        }
                        Ok(asset) => {
                            asset_refs.insert(
                                e.source.clone(),
                                attachment_ref(asset.id, &asset.filename),
                            );
                            if reused {
                                status = "unchanged".to_owned();
                            }
                            let mut conn = self.pool.acquire().await.map_err(db)?;
                            record_import_file(
                                &mut conn,
                                job.id,
                                RecordFile {
                                    source_path: &e.source,
                                    asset_id: Some(asset.id),
                                    created: !reused,
                                    status: &status,
                                    ..RecordFile::default()
                                },
                            )
                            .await?;
                        }
                    }
                } else {
                    match Box::pin(self.import_note(
                        job,
                        e,
                        &mut z,
                        &files,
                        &plan.entries,
                        &asset_refs,
                    ))
                    .await
                    {
                        Ok(s) => status = s,
                        Err(err) => {
                            status = "failed".to_owned();
                            reason = err.to_string();
                        }
                    }
                }
                let report = json!({"source": e.source, "status": status, "reason": reason});
                if let Some(&i) = report_index.get(&e.source) {
                    reports[i] = report;
                } else {
                    report_index.insert(e.source.clone(), reports.len());
                    reports.push(report);
                }
                job.files_done = i32::try_from(reports.len()).unwrap_or(i32::MAX);
                job.report = Value::Array(reports.clone());
                self.persist_vault(job).await?;
            }
        }
        job.state = "done".to_owned();
        self.persist_vault(job).await
    }

    async fn scan_vault(
        &self,
        job: &mut KnowledgeImport,
        z: &mut ZipArchive<File>,
    ) -> Result<(), AppError> {
        let mut plan = plan_vault(z, &job.folder)?;
        let viewer = Some(job.user_id);
        let mut conn = self.pool.acquire().await.map_err(db)?;
        for e in &mut plan.entries {
            if e.kind != "note" || !e.error.is_empty() {
                continue;
            }
            let mut found: Option<Artifact> = None;
            if let Some(id) = e.export_id {
                found = get_artifact(&mut conn, job.workspace_id, id, viewer).await?;
            }
            if found.is_none()
                && let Some(src) = get_import_source(&mut conn, job, &e.source).await?
            {
                found = get_artifact(&mut conn, job.workspace_id, src.artifact_id, viewer).await?;
            }
            if found.is_none() {
                found = get_note_by_path(&mut conn, job.workspace_id, &e.path, viewer).await?;
            }
            if let Some(a) = found {
                e.existing_id = Some(a.id);
                e.before_id = a.current_version_id;
                e.conflict = true;
                if let Some(p) = a.path {
                    e.path = p;
                }
            }
        }
        drop(conn);
        job.plan = serde_json::to_value(&plan).map_err(AppError::internal)?;
        job.state = "preview".to_owned();
        self.persist_vault(job).await
    }

    async fn persist_vault(&self, job: &KnowledgeImport) -> Result<(), AppError> {
        let n = sqlx::query(
            "UPDATE knowledge_imports SET state=$1,plan=$2,report=$3,error=$4,files_done=$5,
 lease_until=now()+interval '10 minutes',updated_at=now()
WHERE id=$6 AND lease_id=$7",
        )
        .bind(&job.state)
        .bind(&job.plan)
        .bind(&job.report)
        .bind(&job.error)
        .bind(job.files_done)
        .bind(job.id)
        .bind(job.lease_id)
        .execute(&self.pool)
        .await
        .map_err(db)?
        .rows_affected();
        if n != 1 {
            return Err(AppError::conflict("import lease expired"));
        }
        Ok(())
    }

    async fn import_attachment(
        &self,
        job: &KnowledgeImport,
        z: &mut ZipArchive<File>,
        idx: usize,
    ) -> Result<KnowledgeAsset, AppError> {
        let mut file = tempfile::tempfile().map_err(io_err)?;
        let (name, size, digest, n) = {
            let f = z.by_index(idx).map_err(internal)?;
            let name = member_name(&f);
            let size = f.size();
            let mut hash = Sha256::new();
            let mut n: u64 = 0;
            let mut rd = f.take(MAX_VAULT_ENTRY + 1);
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let k = rd
                    .read(&mut buf)
                    .map_err(|_| AppError::invalid("file", "corrupt attachment"))?;
                if k == 0 {
                    break;
                }
                hash.update(&buf[..k]);
                file.write_all(&buf[..k]).map_err(io_err)?;
                n += k as u64;
            }
            let hex: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
            (name, size, hex, n)
        };
        if n != size {
            return Err(AppError::invalid("file", "corrupt attachment"));
        }
        file.seek(SeekFrom::Start(0)).map_err(io_err)?;
        let mut head = vec![0u8; 512];
        let read = file.read(&mut head).map_err(io_err)?;
        let typ = sniff_content_type(&head[..read]);
        file.seek(SeekFrom::Start(0)).map_err(io_err)?;
        let mut conn = self.pool.acquire().await.map_err(db)?;
        if let Some(prev) = own_asset_by_hash(&mut conn, job, &digest).await? {
            return Ok(prev);
        }
        drop(conn);
        self.store_knowledge_asset(
            job.workspace_id,
            job.user_id,
            &digest,
            go_path_base(&name),
            &typ,
            i64::try_from(n).unwrap_or(i64::MAX),
            tokio::fs::File::from_std(file),
        )
        .await
    }

    async fn import_note(
        &self,
        job: &KnowledgeImport,
        e: &VaultEntry,
        z: &mut ZipArchive<File>,
        files: &HashMap<String, usize>,
        entries: &[VaultEntry],
        assets: &HashMap<String, String>,
    ) -> Result<String, AppError> {
        let Some(&idx) = files.get(&e.source) else {
            return Err(AppError::invalid("file", "archive member disappeared"));
        };
        let content = vault_note_content(z, idx, e, entries, assets)?;
        let (body, props, raw) = (content.body, content.properties, content.raw);
        let safe_aliases = content.aliases;
        let mut status = "created".to_owned();
        let mut tx = self.begin(job.workspace_id).await?;
        lock_import_lease(&mut tx, job).await?;
        let viewer = Some(job.user_id);
        let existing = match e.existing_id {
            Some(id) => Some(
                lock_artifact(&mut tx, job.workspace_id, id, viewer)
                    .await?
                    .ok_or(AppError::NotFound)?,
            ),
            None => None,
        };
        let mut save = Save {
            path: e.path.clone(),
            title: Some(e.title.clone()),
            body: body.clone(),
            properties: Some(props),
            note: format!("Imported from {}", e.source),
            mode: MODE_CREATE.to_owned(),
            ..Save::default()
        };
        let mut state = PUBLISHED;
        if let Some(existing) = &existing {
            if let Some(cur) = existing.current_version_id {
                let v = get_artifact_version(&mut tx, job.workspace_id, existing.id, cur, viewer)
                    .await?
                    .ok_or(AppError::NotFound)?;
                let old_raw = normalize_properties(&decode_properties(&v.properties)).ok();
                if !e.duplicate
                    && v.body_md.as_deref() == Some(body.as_str())
                    && old_raw.as_ref() == Some(&raw)
                    && existing.title == e.title
                {
                    record_import_file(
                        &mut tx,
                        job.id,
                        RecordFile {
                            source_path: &e.source,
                            artifact_id: Some(existing.id),
                            before_id: existing.current_version_id,
                            applied_id: existing.current_version_id,
                            status: "unchanged",
                            ..RecordFile::default()
                        },
                    )
                    .await?;
                    tx.commit().await.map_err(db)?;
                    return Ok("unchanged".to_owned());
                }
            }
            if job.policy == "skip" {
                record_import_file(
                    &mut tx,
                    job.id,
                    RecordFile {
                        source_path: &e.source,
                        artifact_id: Some(existing.id),
                        status: "skipped",
                        ..RecordFile::default()
                    },
                )
                .await?;
                tx.commit().await.map_err(db)?;
                return Ok("skipped".to_owned());
            }
            if job.policy == "keep_both" {
                if !e.duplicate {
                    return Err(AppError::conflict(
                        "page changed after the preview; scan the vault again",
                    ));
                }
            } else {
                if existing.audience != "private" {
                    return Err(AppError::conflict(
                        "import replacement must remain private; use keep both for shared pages",
                    ));
                }
                save.page_id = Some(existing.id);
                save.mode = MODE_REPLACE.to_owned();
                save.base_id = e.before_id;
                let source = get_import_source(&mut tx, job, &e.source).await?;
                let moved = source
                    .as_ref()
                    .and_then(|s| s.version_id)
                    .zip(existing.current_version_id)
                    .is_some_and(|(a, b)| a != b);
                if existing.current_version_id.is_some()
                    && (moved
                        || e.before_id.is_none()
                        || e.before_id != existing.current_version_id)
                {
                    state = SUGGESTED;
                    save.base_id = existing.current_version_id;
                    status = "conflict".to_owned();
                } else {
                    status = "updated".to_owned();
                }
            }
        }
        let actor = Actor {
            kind: "user".into(),
            id: job.user_id,
        };
        let result = self
            .write(&mut tx, job.workspace_id, &actor, save, state)
            .await?;
        if result.created {
            sqlx::query(
                "UPDATE artifacts SET created_at=$2,updated_at=$3 WHERE id=$1
AND artifact_visible(audience,owner_user_id,$4::uuid)",
            )
            .bind(result.note.id)
            .bind(content.created)
            .bind(content.updated)
            .bind(job.user_id)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        if e.renamed || e.aliases.len() > safe_aliases.len() {
            let stem = e.source[..e.source.len() - go_path_ext(&e.source).len()].to_owned();
            for alias in std::iter::once(&stem).chain(e.aliases.iter()) {
                sqlx::query(
                    "INSERT INTO artifact_aliases (workspace_id, artifact_id, path) VALUES ($1, $2, $3)
ON CONFLICT (artifact_id, path) DO UPDATE SET artifact_id = EXCLUDED.artifact_id, kind = 'moved', created_at = now()",
                )
                .bind(job.workspace_id)
                .bind(result.note.id)
                .bind(alias)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            }
        }
        let vid = result
            .version
            .as_ref()
            .map(|v| v.id)
            .or(result.note.current_version_id);
        record_import_file(
            &mut tx,
            job.id,
            RecordFile {
                source_path: &e.source,
                artifact_id: Some(result.note.id),
                before_id: e.before_id,
                applied_id: vid,
                created: result.created,
                status: &status,
                before_title: existing.as_ref().map(|a| a.title.clone()),
                before_path: existing.as_ref().and_then(|a| a.path.clone()),
                applied_title: Some(result.note.title.clone()),
                applied_path: result.note.path.clone(),
                ..RecordFile::default()
            },
        )
        .await?;
        if state == PUBLISHED {
            set_import_source(&mut tx, job, &e.source, result.note.id, vid).await?;
        }
        tx.commit().await.map_err(db)?;
        Ok(status)
    }

    // -------------------------------------------------------- undo

    pub async fn undo_vault(&self, ws: Uuid, user: Uuid, id: Uuid) -> Result<(), AppError> {
        pageview::person(user, self.undo_vault_inner(ws, user, id)).await
    }

    async fn undo_vault_inner(&self, ws: Uuid, user: Uuid, id: Uuid) -> Result<(), AppError> {
        let viewer = Some(user);
        let mut tx = self.begin(ws).await?;
        let job = sqlx::query_as::<_, KnowledgeImport>(sqlx::AssertSqlSafe(format!(
            "SELECT {IMPORT_COLS} FROM knowledge_imports WHERE id=$1 AND workspace_id=$2 AND user_id=$3 AND state IN ('done','failed') FOR UPDATE"
        )))
        .bind(id)
        .bind(ws)
        .bind(user)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
        let files = list_import_files(&mut tx, id).await?;
        // Validate every head before changing any of them. One later human edit
        // refuses the whole undo; a batch is never partially rolled back.
        for f in &files {
            let (Some(artifact_id), Some(applied)) = (f.artifact_id, f.applied_id) else {
                continue;
            };
            if f.status == "unchanged" || f.status == "skipped" {
                continue;
            }
            let Some(a) = lock_artifact(&mut tx, ws, artifact_id, viewer).await? else {
                continue;
            };
            if f.status == "conflict" {
                let proposal = get_artifact_version(&mut tx, ws, a.id, applied, viewer)
                    .await?
                    .ok_or(AppError::NotFound)?;
                if proposal.state != SUGGESTED {
                    return Err(AppError::conflict(
                        "an import suggestion was reviewed after this import",
                    ));
                }
            } else {
                let later: Option<bool> = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM artifact_versions newer WHERE newer.artifact_id=a.id AND newer.seq>v.seq AND newer.created_at>$1::timestamptz)
 OR EXISTS(SELECT 1 FROM page_comments c WHERE c.artifact_id=a.id AND c.created_at>$1::timestamptz)
FROM artifacts a JOIN artifact_versions v ON v.artifact_id=a.id AND v.id=$2
WHERE a.id=$3 AND artifact_visible(a.audience,a.owner_user_id,$4::uuid)",
                )
                .bind(f.applied_at)
                .bind(applied)
                .bind(a.id)
                .bind(user)
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
                if later.unwrap_or(false)
                    || a.audience != "private"
                    || (f.created
                        && (a.chat_session_id.is_some() || a.persona_paused || !a.persona_direct))
                {
                    return Err(AppError::conflict(
                        "a page was used after this import; undo would discard later work",
                    ));
                }
            }
            if f.status != "conflict"
                && (a.current_version_id != Some(applied)
                    || f.applied_title.as_ref().is_some_and(|t| a.title != *t)
                    || f.applied_path
                        .as_ref()
                        .is_some_and(|p| a.path.as_ref() != Some(p)))
            {
                return Err(AppError::conflict(
                    "a page changed after this import; undo would discard later edits",
                ));
            }
        }
        for f in &files {
            let (Some(artifact_id), Some(applied)) = (f.artifact_id, f.applied_id) else {
                continue;
            };
            if f.status == "unchanged" || f.status == "skipped" {
                continue;
            }
            let Some(mut a) = get_artifact(&mut tx, ws, artifact_id, viewer).await? else {
                continue;
            };
            if f.status == "conflict" {
                delete_undone_version(&mut tx, applied, a.id, user).await?;
                continue;
            }
            if f.created {
                delete_artifact(&mut tx, ws, a.id).await?;
                continue;
            }
            if let Some(before) = f.before_id {
                if let Some(bp) = &f.before_path {
                    a = rename_note(&mut tx, ws, a.id, bp).await?;
                }
                if let Some(bt) = &f.before_title {
                    a = sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(format!(
                        "UPDATE artifacts SET path = $2, title = $3, audience = CASE WHEN lower($2::text) LIKE 'agents/%' OR lower($2::text) LIKE 'patterns/proposed/%' THEN 'agent' WHEN audience = 'agent' THEN 'shared' ELSE audience END WHERE id = $1 RETURNING {ARTIFACT_COLUMNS_PUB}"
                    )))
                    .bind(a.id)
                    .bind(&a.path)
                    .bind(bt)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db)?;
                }
                let v = get_artifact_version(&mut tx, ws, a.id, before, viewer)
                    .await?
                    .ok_or(AppError::NotFound)?;
                artifacts::publish(&mut tx, &a, &v).await?;
                if before != applied {
                    delete_undone_version(&mut tx, applied, a.id, user).await?;
                }
                set_import_source(&mut tx, &job, &f.source_path, a.id, Some(before)).await?;
            }
        }
        sqlx::query("UPDATE knowledge_imports SET state='undone',updated_at=now() WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)
    }
}

async fn delete_undone_version(
    conn: &mut PgConnection,
    version: Uuid,
    artifact: Uuid,
    user: Uuid,
) -> Result<(), AppError> {
    sqlx::query(
        "DELETE FROM artifact_versions v USING artifacts a WHERE v.id=$1 AND v.artifact_id=a.id AND a.id=$2
AND a.current_version_id IS DISTINCT FROM v.id AND artifact_visible(a.audience,a.owner_user_id,$3::uuid)",
    )
    .bind(version)
    .bind(artifact)
    .bind(user)
    .execute(conn)
    .await
    .map_err(db)?;
    Ok(())
}

async fn listen_for_vault_work(
    pool: sqlx::PgPool,
    cancel: CancellationToken,
    wake: std::sync::Arc<tokio::sync::Notify>,
    state: tokio::sync::mpsc::Sender<bool>,
) {
    while !cancel.is_cancelled() {
        listen_vault_once(&pool, &cancel, &wake, &state).await;
        let _ = state.try_send(false);
        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
}

async fn listen_vault_once(
    pool: &sqlx::PgPool,
    cancel: &CancellationToken,
    wake: &tokio::sync::Notify,
    state: &tokio::sync::mpsc::Sender<bool>,
) {
    let Ok(mut l) = sqlx::postgres::PgListener::connect_with(pool).await else {
        return;
    };
    if l.listen("vesper_work").await.is_err() {
        return;
    }
    let _ = state.try_send(true);
    loop {
        tokio::select! {
            () = cancel.cancelled() => return,
            n = l.recv() => match n {
                Ok(n) if n.payload() == "knowledge_import" => wake.notify_one(),
                Ok(_) => {}
                Err(_) => return,
            },
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use std::io::Cursor;
    use std::path::Path;

    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;
    use crate::wiki::pages::{PageQuery, open_page, query_pages};
    use crate::wiki::test_support::{Env, setup};

    fn vault_zip(files: &[(String, Vec<u8>)]) -> Vec<u8> {
        let mut z = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, body) in files {
            z.start_file(name, SimpleFileOptions::default())
                .expect("start");
            z.write_all(body).expect("write");
        }
        z.finish().expect("finish").into_inner()
    }

    fn named(files: &[(&str, &str)]) -> Vec<u8> {
        vault_zip(
            &files
                .iter()
                .map(|(n, b)| ((*n).to_owned(), b.as_bytes().to_vec()))
                .collect::<Vec<_>>(),
        )
    }

    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for entry in std::fs::read_dir(dir).expect("read_dir") {
            let p = entry.expect("entry").path();
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                let rel = p
                    .strip_prefix(root)
                    .expect("rel")
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((format!("My vault/{rel}"), std::fs::read(&p).expect("read")));
            }
        }
    }

    fn fixture_zip() -> Vec<u8> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../docs/knowledge/fixtures/obsidian-vault");
        let mut files = Vec::new();
        walk(&root, &root, &mut files);
        vault_zip(&files)
    }

    async fn job_of(e: &Env, id: Uuid) -> KnowledgeImport {
        sqlx::query_as::<_, KnowledgeImport>(sqlx::AssertSqlSafe(format!(
            "SELECT {IMPORT_COLS} FROM knowledge_imports WHERE id=$1 AND workspace_id=$2 AND user_id=$3"
        )))
        .bind(id)
        .bind(e.ws)
        .bind(e.me)
        .fetch_one(e.pool())
        .await
        .expect("job")
    }

    async fn confirm(e: &Env, id: Uuid, policy: &str) {
        sqlx::query("UPDATE knowledge_imports SET state='queued_commit',policy=$1,updated_at=now() WHERE id=$2 AND workspace_id=$3 AND user_id=$4 AND state='preview'")
            .bind(policy)
            .bind(id)
            .bind(e.ws)
            .bind(e.me)
            .execute(e.pool())
            .await
            .expect("confirm");
    }

    async fn pages(e: &Env, q: PageQuery) -> crate::wiki::pages::PageTable {
        let mut c = e.pool().acquire().await.expect("conn");
        query_pages(&mut c, e.ws, q).await.expect("query")
    }

    fn q(folder: &str) -> PageQuery {
        PageQuery {
            folder: folder.to_owned(),
            limit: 200,
            ..PageQuery::default()
        }
    }

    fn has_failed(report: &Value) -> bool {
        report.to_string().contains("\"status\":\"failed\"")
    }

    async fn process(e: &Env) -> Result<bool, AppError> {
        e.svc.process_next_vault().await
    }

    #[tokio::test]
    async fn job_preview_commit_reimport_and_undo() {
        let Some(e) = setup().await else { return };
        pageview::person(e.me, async {
            let data = fixture_zip();
            let before = pages(&e, q("")).await;
            let job = e
                .svc
                .queue_vault(e.ws, e.me, "Imported", Cursor::new(data.clone()))
                .await
                .expect("queue");
            assert!(process(&e).await.expect("scan"));
            let job = job_of(&e, job.id).await;
            assert_eq!(job.state, "preview", "{job:?}");
            let after = pages(&e, q("")).await;
            assert_eq!(after.rows.len(), before.rows.len(), "dry run wrote pages");
            assert!(
                job.plan.to_string().contains("\"renamed\":true"),
                "{}",
                job.plan
            );
            confirm(&e, job.id, "replace").await;
            process(&e).await.expect("commit");
            let job = job_of(&e, job.id).await;
            assert_eq!(job.state, "done", "{job:?}");
            assert!(!has_failed(&job.report), "file failures: {}", job.report);
            let imported = pages(&e, q("Imported")).await;
            assert!(
                imported.rows.len() >= 6,
                "imported {} report={}",
                imported.rows.len(),
                job.report
            );
            assert!(imported.rows.iter().all(|r| r.audience == "private"));
            let hidden = pageview::run(pages(&e, q("Imported"))).await;
            assert!(hidden.rows.is_empty(), "private imports reached a run");
            let mut c = e.pool().acquire().await.expect("conn");
            let (welcome, version) = open_page(&mut c, e.ws, "Imported/Welcome")
                .await
                .expect("welcome");
            let embeds = crate::wiki::embeds::resolve_embeds(
                &mut c,
                e.ws,
                version.body_md.as_deref().unwrap_or(""),
            )
            .await
            .expect("embeds");
            for em in &embeds {
                assert!(em.available, "unresolved embed {em:?}");
            }
            drop(c);

            let again = e
                .svc
                .queue_vault(e.ws, e.me, "Imported", Cursor::new(data))
                .await
                .expect("queue");
            process(&e).await.expect("scan");
            confirm(&e, again.id, "replace").await;
            process(&e).await.expect("commit");
            let mut c = e.pool().acquire().await.expect("conn");
            let (_, current) = open_page(&mut c, e.ws, &welcome.id.to_string())
                .await
                .expect("open");
            assert_eq!(
                current.id, version.id,
                "unchanged re-import created version"
            );
            drop(c);

            let mut exported = Vec::new();
            e.svc
                .export_vault(e.ws, &mut exported)
                .await
                .expect("export");
            let versions: i64 = sqlx::query_scalar("SELECT count(*) FROM artifact_versions")
                .fetch_one(e.pool())
                .await
                .expect("count");
            let roundtrip = e
                .svc
                .queue_vault(e.ws, e.me, "", Cursor::new(exported))
                .await
                .expect("queue");
            process(&e).await.expect("scan");
            confirm(&e, roundtrip.id, "replace").await;
            process(&e).await.expect("commit");
            let versions_after: i64 = sqlx::query_scalar("SELECT count(*) FROM artifact_versions")
                .fetch_one(e.pool())
                .await
                .expect("count");
            assert_eq!(
                versions,
                versions_after,
                "roundtrip changed versions; report {}",
                job_of(&e, roundtrip.id).await.report
            );
            let daily = e
                .svc
                .daily_page(e.ws, e.me, "2026-11-13", "", "")
                .await
                .expect("daily");
            assert_eq!(
                daily.note.path.as_deref(),
                Some("Imported/Daily/2026-11-13")
            );
            e.svc.undo_vault(e.ws, e.me, job.id).await.expect("undo");
            assert!(
                pages(&e, q("Imported")).await.rows.is_empty(),
                "undo left imported pages"
            );
        })
        .await;
    }

    #[test]
    fn archive_safety() {
        let big = "x".repeat(3 << 20);
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("parent", named(&[("../bad.md", "bad")])),
            ("absolute", named(&[("/bad.md", "bad")])),
            ("windows", named(&[("C:/bad.md", "bad")])),
            ("ratio", named(&[("bomb.md", &big)])),
        ];
        for (name, data) in cases {
            let mut z = ZipArchive::new(Cursor::new(data)).expect("zip");
            assert!(
                plan_vault(&mut z, "").is_err(),
                "{name}: unsafe archive accepted"
            );
        }
    }

    #[tokio::test]
    async fn upload_larger_than_legacy_limit() {
        let Some(e) = setup().await else { return };
        let mut z = ZipWriter::new(Cursor::new(Vec::new()));
        z.start_file(
            "large.bin",
            SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
        )
        .expect("start");
        let block: Vec<u8> = [0x9a, 0x42, 0x17, 0xff].repeat(256 << 10);
        for _ in 0..51 {
            z.write_all(&block).expect("write");
        }
        let archive = z.finish().expect("finish").into_inner();
        let job = e
            .svc
            .queue_vault(e.ws, e.me, "", Cursor::new(archive))
            .await
            .expect("queue");
        pageview::person(e.me, process(&e)).await.expect("scan");
        assert_eq!(job_of(&e, job.id).await.state, "preview");
    }

    #[tokio::test]
    async fn keep_both_preserves_imported_graph_and_is_idempotent() {
        let Some(e) = setup().await else { return };
        pageview::person(e.me, async {
            let original = e.save("Copy/Target", "Human text").await;
            let data = named(&[
                (
                    "Target.md",
                    "---\naliases: [Destination]\n---\nImported target\n",
                ),
                ("Index.md", "[[Target]] and [[Destination]]\n"),
            ]);
            let run = || async {
                let job = e
                    .svc
                    .queue_vault(e.ws, e.me, "Copy", Cursor::new(data.clone()))
                    .await
                    .expect("queue");
                process(&e).await.expect("scan");
                confirm(&e, job.id, "keep_both").await;
                process(&e).await.expect("commit");
                let job = job_of(&e, job.id).await;
                assert!(!has_failed(&job.report), "{}", job.report);
            };
            run().await;
            let mut c = e.pool().acquire().await.expect("conn");
            let (_, current) = open_page(&mut c, e.ws, &original.note.id.to_string())
                .await
                .expect("open");
            assert_eq!(
                current.body_md.as_deref(),
                Some("Human text"),
                "original changed"
            );
            drop(c);
            let private = |f: &str| PageQuery {
                audience: "private".into(),
                ..q(f)
            };
            let rows = pages(&e, private("Copy")).await;
            assert_eq!(rows.rows.len(), 2, "copies {rows:?}");
            let mut c = e.pool().acquire().await.expect("conn");
            let (index, body) = open_page(&mut c, e.ws, "Copy/Index").await.expect("index");
            drop(c);
            assert!(
                !body.body_md.unwrap_or_default().contains("[[Copy/Target]]"),
                "imported index points to original"
            );
            for link in e.links_from(index.id).await {
                assert!(
                    link.target_id.is_some_and(|t| t != original.note.id),
                    "wrong imported target {link:?}"
                );
            }
            let before = rows.rows.len();
            run().await;
            let rows = pages(&e, private("Copy")).await;
            assert_eq!(
                rows.rows.len(),
                before,
                "keep-both duplicated unchanged import"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn asset_sweep_does_not_delete_reuploaded_content() {
        let Some(e) = setup().await else { return };
        let asset = e
            .svc
            .store_knowledge_asset(
                e.ws,
                e.me,
                "hash",
                "file.txt",
                "text/plain",
                5,
                &b"hello"[..],
            )
            .await
            .expect("store");
        sqlx::query("UPDATE knowledge_assets SET created_at=now()-interval '2 days' WHERE id=$1")
            .bind(asset.id)
            .execute(e.pool())
            .await
            .expect("age");
        sqlx::query(
            "WITH orphan AS (
 SELECT k.id FROM knowledge_assets k WHERE k.created_at<now()-interval '24 hours'
 AND NOT EXISTS(SELECT 1 FROM page_asset_refs r WHERE r.asset_id=k.id)
 AND NOT EXISTS(SELECT 1 FROM knowledge_import_files f JOIN knowledge_imports i ON i.id=f.import_id WHERE f.asset_id=k.id AND i.state<>'undone')
 ORDER BY k.created_at LIMIT 100 FOR UPDATE SKIP LOCKED
), removed AS (
 DELETE FROM knowledge_assets k USING orphan o WHERE k.id=o.id
 AND NOT EXISTS(SELECT 1 FROM page_asset_refs r WHERE r.asset_id=k.id)
 RETURNING k.blob_key
)
INSERT INTO knowledge_asset_deletions(blob_key)SELECT blob_key FROM removed ON CONFLICT DO NOTHING",
        )
        .execute(e.pool())
        .await
        .expect("stage");
        let again = e
            .svc
            .store_knowledge_asset(
                e.ws,
                e.me,
                "hash",
                "file.txt",
                "text/plain",
                5,
                &b"hello"[..],
            )
            .await
            .expect("again");
        e.svc.sweep_knowledge_assets().await.expect("sweep");
        let (objects, bucket) = e.svc.vault_objects().expect("objects");
        let mut r = objects
            .open(&bucket, &again.blob_key)
            .await
            .expect("sweep deleted reused blob");
        let mut b = String::new();
        r.read_to_string(&mut b).await.expect("read");
        assert_eq!(b, "hello");
    }

    #[tokio::test]
    async fn agent_namespaces_remain_private() {
        let Some(e) = setup().await else { return };
        pageview::person(e.me, async {
            let data = named(&[
                ("agents/atlas/Secret.md", "Personal secret"),
                ("Patterns/Proposed/Private.md", "Personal pattern"),
            ]);
            let job = e
                .svc
                .queue_vault(e.ws, e.me, "", Cursor::new(data))
                .await
                .expect("queue");
            process(&e).await.expect("scan");
            confirm(&e, job.id, "replace").await;
            process(&e).await.expect("commit");
            let rows = pages(&e, q("Imported")).await;
            assert_eq!(rows.rows.len(), 2, "reserved paths {rows:?}");
            assert!(rows.rows.iter().all(|r| r.audience == "private"));
            let visible = pageview::run(pages(&e, q("Imported"))).await;
            assert!(visible.rows.is_empty(), "run saw imported private content");
        })
        .await;
    }

    #[tokio::test]
    async fn worker_wakes_immediately_via_notify() {
        let Some(e) = setup().await else { return };
        let cancel = CancellationToken::new();
        let worker = e.svc.run_vault_worker(cancel.clone());
        let check = async {
            // Give the LISTEN connection a moment to attach.
            tokio::time::sleep(Duration::from_millis(300)).await;
            let data = named(&[("Hello.md", "# Hello\nBody")]);
            let job = e
                .svc
                .queue_vault(e.ws, e.me, "", Cursor::new(data))
                .await
                .expect("queue");
            let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
            let mut ok = false;
            while tokio::time::Instant::now() < deadline {
                if job_of(&e, job.id).await.state == "preview" {
                    ok = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            cancel.cancel();
            ok
        };
        let ((), ok) = tokio::join!(worker, check);
        assert!(ok, "worker did not scan the queued vault import");
    }

    #[tokio::test]
    async fn idle_worker_does_not_self_notify() {
        let Some(e) = setup().await else { return };
        let mut l = sqlx::postgres::PgListener::connect_with(e.pool())
            .await
            .expect("listener");
        l.listen("vesper_work").await.expect("listen");
        let cancel = CancellationToken::new();
        let worker = e.svc.run_vault_worker(cancel.clone());
        let check = async {
            let got = tokio::time::timeout(Duration::from_millis(300), l.recv()).await;
            cancel.cancel();
            got.is_err()
        };
        let ((), quiet) = tokio::join!(worker, check);
        assert!(quiet, "idle worker self-notified");
    }
}
