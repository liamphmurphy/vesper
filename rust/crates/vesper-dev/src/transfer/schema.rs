//! Catalog-driven Postgres schema discovery, exclusion list, and cycle-aware
//! topological load ordering.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, Row};

/// Tables an export leaves out, each with the reason. A new table is exported
/// unless it is listed here, so a migration needs no change to this module.
pub const EXCLUDED: &[(&str, &str)] = &[
    (
        "wisp_host_grants",
        "host access requires fresh approval on the destination instance",
    ),
    (
        "wisp_settings",
        "background execution requires new consent on the destination instance",
    ),
    (
        "automation_outbox",
        "transient queue of trigger events for this instance; replaying it after import would fire workflows for old writes",
    ),
    (
        "search_outbox",
        "transient queue for a rebuildable cache: the search index is rebuilt from the imported rows",
    ),
    (
        "search_index_state",
        "which search index build matches this database; leaving it out makes the target rebuild its index",
    ),
    (
        "goose_db_version",
        "migration history: the target's own migrations rebuild it",
    ),
    (
        "browser_sessions",
        "sign-in sessions: people sign in again on the new machine",
    ),
    ("browser_sign_in_codes", "one-time sign-in codes"),
    (
        "sign_ins",
        "pending harness sign-in flows, tied to a runner on the old machine",
    ),
    (
        "runners",
        "runner registrations: a runner on the new machine registers itself",
    ),
    (
        "runner_enrollment_tokens",
        "one-time runner node enrollment tokens scoped to pairing a compute node",
    ),
    (
        "runner_nodes",
        "enrolled compute runner node registrations and machine-local credentials: nodes re-enroll with the target control plane",
    ),
    (
        "playgrounds",
        "live playground stacks, tied to a runner and ports on the old machine",
    ),
    (
        "harness_usage_checks",
        "runner-claimed jobs that refresh provider usage",
    ),
    (
        "harness_model_listings",
        "cache of the models each harness login offers; the runner refills it",
    ),
    (
        "provider_usage",
        "observed provider usage, refreshed by the runner",
    ),
    (
        "provider_limits",
        "observed provider rate limits, refreshed by the runner",
    ),
    (
        "browser_extension_tokens",
        "the built-in browser's credential: the Mac app mints a new one at launch",
    ),
    (
        "browser_share_screenshots",
        "the latest screenshot of a shared browser tab, replaced at every snapshot",
    ),
    (
        "backup_encryption",
        "backup encryption password: never exported inside the archive it protects",
    ),
    (
        "custom_app_media",
        "custom-app downloaded media: large video files that apps can re-download",
    ),
    (
        "subagent_jobs",
        "ephemeral in-turn subagent execution jobs, scoped to a live run turn",
    ),
    (
        "custom_app_nix_jobs",
        "custom-app Nix job state and scratch paths: ephemeral per-machine runs",
    ),
    (
        "chat_steers",
        "ephemeral mid-turn steering messages scoped to a live chat turn",
    ),
    (
        "chat_dev_sessions",
        "ephemeral machine-local Step Into Run microVM PTY sessions and port bindings",
    ),
    (
        "pr_feedback",
        "cached GitHub PR check runs, review threads and ETags, refreshed by prsync",
    ),
    (
        "companion_pairing_codes",
        "one-time companion pairing codes",
    ),
    (
        "companion_devices",
        "paired mobile companion credentials: devices re-pair with the new machine",
    ),
    (
        "companion_live_activity_tokens",
        "ephemeral iOS ActivityKit Live Activity push tokens tied to paired devices on this machine",
    ),
    (
        "mail_contacts",
        "cached Apple Contacts emails synced from iCloud CardDAV; the mail poller refills it",
    ),
    (
        "mail_triage_queue",
        "ephemeral pending mail classification jobs claimed by the runner",
    ),
    (
        "semantic_embeddings",
        "derived local semantic search float16 vectors; rebuilt incrementally on-device by the local indexer",
    ),
    (
        "codegraph_queries",
        "ephemeral in-turn structural symbol graph queries claimed by the runner",
    ),
    (
        "browser_copilot_commands",
        "ephemeral live Co-Pilot DOM observation/action commands and approval gates for active browser tabs",
    ),
    (
        "focus_state",
        "ephemeral local macOS/Vesper Focus mode state tied to the current machine session",
    ),
    (
        "knowledge_folder_syncs",
        "machine-local filesystem paths bound to Knowledge subtrees; re-link folders on the target machine",
    ),
    (
        "knowledge_folder_sync_files",
        "per-machine disk hash and mtime watermarks for Knowledge folder sync",
    ),
    (
        "knowledge_folder_sync_conflicts",
        "ephemeral local folder-sync conflict queue tied to paths on this machine",
    ),
    (
        "automation_events",
        "ephemeral event-trigger dedup keys and firing history; the target machine starts a fresh log",
    ),
    (
        "mail_folders",
        "cached IMAP/JMAP mailbox counts and UIDVALIDITY synced from the mail provider; refilled on sync",
    ),
    (
        "mail_messages",
        "cached IMAP/JMAP message headers and snippets for fast inbox browsing; refilled on sync",
    ),
    (
        "codegraph_watched_repos",
        "machine-local filesystem checkout paths watched by the CodeGraph Explorer; re-attach local repos on the target machine",
    ),
    (
        "pr_gate_jobs",
        "ephemeral in-turn PR quality gate inspection and verification jobs claimed by the runner",
    ),
    (
        "pr_gate_results",
        "cached PR quality gate check verdicts keyed by local toolchain and git tree; rebuilt as gates run",
    ),
    (
        "runner_cache_jobs",
        "ephemeral host pull-through cache maintenance jobs (prewarm/prune) claimed by the runner",
    ),
    (
        "skill_mining_jobs",
        "ephemeral background friction-based skill mining jobs claimed by the runner",
    ),
];

pub const EXCLUDED_PREFIXES: &[(&str, &str)] = &[(
    "river_",
    "River's job queue: its own migrations create it, and queued jobs are runtime state",
)];

pub const EXCLUDED_BLOB_PREFIXES: &[(&str, &str)] = &[
    (
        "custom-app-media/",
        "custom-app downloaded media: large video files that apps can re-download",
    ),
    (
        "lfs-staging/",
        "ephemeral staged Git LFS objects awaiting push request approval; uploaded on approve or reaped on decline/expiry",
    ),
];

/// Returns why a table isn't exported, or `None` when it is exported.
pub fn exclude_reason(table: &str) -> Option<&'static str> {
    for &(name, reason) in EXCLUDED {
        if name == table {
            return Some(reason);
        }
    }
    for &(prefix, reason) in EXCLUDED_PREFIXES {
        if table.starts_with(prefix) {
            return Some(reason);
        }
    }
    None
}

/// Returns why a blob key isn't exported, or `None` when it is exported.
pub fn exclude_blob_reason(key: &str) -> Option<&'static str> {
    for &(prefix, reason) in EXCLUDED_BLOB_PREFIXES {
        if key.starts_with(prefix) {
            return Some(reason);
        }
    }
    None
}

/// One exported column (generated columns are excluded: Postgres recomputes them).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Column {
    pub name: String,
    #[serde(rename = "type")]
    pub col_type: String,
}

/// One table in the `public` schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    pub columns: Vec<Column>,
}

/// A foreign key constraint from `child` to `parent`, by table name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ForeignKey {
    pub name: String,
    pub child: String,
    pub parent: String,
}

/// A foreign key that import defers to the end of its transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeferredKey {
    pub table: String,
    pub constraint: String,
}

/// A column backed by a Postgres sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sequence {
    pub table: String,
    pub column: String,
    pub name: String,
}

/// What catalog discovery found in a database.
#[derive(Clone, Debug, Default)]
pub struct Schema {
    /// Exported tables in load order (parents first).
    pub tables: Vec<Table>,
    pub excluded: BTreeMap<String, String>,
    /// Foreign keys inside a cycle: checked at commit instead.
    pub deferred: Vec<DeferredKey>,
    /// Serial or identity columns whose sequences need resetting after a load.
    pub sequences: Vec<Sequence>,
}

/// Reads the `public` schema from the Postgres catalog.
pub async fn discover(conn: &mut PgConnection) -> Result<Schema, sqlx::Error> {
    let cols = discover_columns(conn).await?;
    let fks = discover_foreign_keys(conn).await?;

    let mut excluded_map = BTreeMap::new();
    let mut by_name: HashMap<String, Table> = HashMap::new();
    for (name, c) in cols {
        if let Some(reason) = exclude_reason(&name) {
            excluded_map.insert(name, reason.to_string());
            continue;
        }
        by_name.insert(name.clone(), Table { name, columns: c });
    }

    let (order, deferred) = load_order(&by_name, &fks);
    let tables = order
        .into_iter()
        .filter_map(|n| by_name.get(&n).cloned())
        .collect();
    let sequences = discover_sequences(conn, &by_name).await?;

    Ok(Schema {
        tables,
        excluded: excluded_map,
        deferred,
        sequences,
    })
}

async fn discover_columns(
    conn: &mut PgConnection,
) -> Result<BTreeMap<String, Vec<Column>>, sqlx::Error> {
    let rows = sqlx::query(
        r#"
        SELECT c.relname::text AS relname, a.attname::text AS attname,
               format_type(a.atttypid, a.atttypmod) AS col_type
        FROM pg_class c
        JOIN pg_namespace n ON n.oid = c.relnamespace
        JOIN pg_attribute a ON a.attrelid = c.oid
        WHERE n.nspname = 'public'
          AND c.relkind IN ('r', 'p')
          AND NOT c.relispartition
          AND a.attnum > 0
          AND NOT a.attisdropped
          AND a.attgenerated = ''
        ORDER BY c.relname, a.attnum
        "#,
    )
    .fetch_all(conn)
    .await?;

    let mut out: BTreeMap<String, Vec<Column>> = BTreeMap::new();
    for row in rows {
        let table: String = row.try_get("relname")?;
        let name: String = row.try_get("attname")?;
        let col_type: String = row.try_get("col_type")?;
        out.entry(table)
            .or_default()
            .push(Column { name, col_type });
    }
    Ok(out)
}

async fn discover_foreign_keys(conn: &mut PgConnection) -> Result<Vec<ForeignKey>, sqlx::Error> {
    let rows = sqlx::query(
        r#"
        SELECT con.conname::text AS conname, child.relname::text AS child, parent.relname::text AS parent
        FROM pg_constraint con
        JOIN pg_class child ON child.oid = con.conrelid
        JOIN pg_class parent ON parent.oid = con.confrelid
        JOIN pg_namespace cn ON cn.oid = child.relnamespace
        JOIN pg_namespace pn ON pn.oid = parent.relnamespace
        WHERE con.contype = 'f' AND cn.nspname = 'public' AND pn.nspname = 'public'
        ORDER BY child.relname, con.conname
        "#,
    )
    .fetch_all(conn)
    .await?;

    rows.into_iter()
        .map(|row| {
            Ok(ForeignKey {
                name: row.try_get("conname")?,
                child: row.try_get("child")?,
                parent: row.try_get("parent")?,
            })
        })
        .collect()
}

async fn discover_sequences(
    conn: &mut PgConnection,
    tables: &HashMap<String, Table>,
) -> Result<Vec<Sequence>, sqlx::Error> {
    let rows = sqlx::query(
        r#"
        SELECT c.relname::text AS relname, a.attname::text AS attname,
               pg_get_serial_sequence(format('%I.%I', n.nspname, c.relname), a.attname) AS seq_name
        FROM pg_class c
        JOIN pg_namespace n ON n.oid = c.relnamespace
        JOIN pg_attribute a ON a.attrelid = c.oid
        WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p') AND a.attnum > 0 AND NOT a.attisdropped
          AND pg_get_serial_sequence(format('%I.%I', n.nspname, c.relname), a.attname) IS NOT NULL
        ORDER BY c.relname, a.attnum
        "#,
    )
    .fetch_all(conn)
    .await?;

    let mut out = Vec::new();
    for row in rows {
        let table: String = row.try_get("relname")?;
        if tables.contains_key(&table) {
            out.push(Sequence {
                table,
                column: row.try_get("attname")?,
                name: row.try_get("seq_name")?,
            });
        }
    }
    Ok(out)
}

/// Sorts tables so a table comes after the tables it references. Real cycles
/// are broken at one table inside a source SCC, returning its unloaded FKs as
/// `deferred`.
pub(crate) fn load_order(
    tables: &HashMap<String, Table>,
    fks: &[ForeignKey],
) -> (Vec<String>, Vec<DeferredKey>) {
    let mut parents: HashMap<String, HashSet<String>> =
        tables.keys().map(|n| (n.clone(), HashSet::new())).collect();
    let mut children: HashMap<String, Vec<String>> = HashMap::new();

    for f in fks {
        if !tables.contains_key(&f.child) || !tables.contains_key(&f.parent) || f.child == f.parent
        {
            continue;
        }
        if let Some(pset) = parents.get_mut(&f.child)
            && pset.insert(f.parent.clone())
        {
            children
                .entry(f.parent.clone())
                .or_default()
                .push(f.child.clone());
        }
    }

    let mut remaining: HashMap<String, usize> =
        parents.iter().map(|(n, p)| (n.clone(), p.len())).collect();
    let mut done: HashSet<String> = HashSet::with_capacity(tables.len());
    let mut order = Vec::with_capacity(tables.len());
    let mut deferred = Vec::new();

    let emit = |n: String,
                order: &mut Vec<String>,
                done: &mut HashSet<String>,
                remaining: &mut HashMap<String, usize>| {
        order.push(n.clone());
        done.insert(n.clone());
        if let Some(ch) = children.get(&n) {
            for c in ch {
                if !done.contains(c)
                    && let Some(cnt) = remaining.get_mut(c)
                {
                    *cnt = cnt.saturating_sub(1);
                }
            }
        }
    };

    while done.len() < tables.len() {
        let mut ready: Vec<String> = tables
            .keys()
            .filter(|n| !done.contains(*n) && remaining.get(*n).copied().unwrap_or(0) == 0)
            .cloned()
            .collect();
        if !ready.is_empty() {
            ready.sort();
            emit(ready.swap_remove(0), &mut order, &mut done, &mut remaining);
            continue;
        }

        let mut stuck = source_scc_nodes(tables, &parents, &children, &done);
        stuck.sort_by(|a, b| {
            let ra = remaining.get(a).copied().unwrap_or(0);
            let rb = remaining.get(b).copied().unwrap_or(0);
            ra.cmp(&rb).then_with(|| a.cmp(b))
        });
        let Some(n) = stuck.into_iter().next() else {
            break;
        };
        for f in fks {
            if f.child == n
                && f.parent != n
                && !done.contains(&f.parent)
                && tables.contains_key(&f.parent)
            {
                deferred.push(DeferredKey {
                    table: f.child.clone(),
                    constraint: f.name.clone(),
                });
            }
        }
        emit(n, &mut order, &mut done, &mut remaining);
    }

    (order, deferred)
}

fn source_scc_nodes(
    tables: &HashMap<String, Table>,
    parents: &HashMap<String, HashSet<String>>,
    children: &HashMap<String, Vec<String>>,
    done: &HashSet<String>,
) -> Vec<String> {
    struct State<'a> {
        next_index: usize,
        index: HashMap<String, usize>,
        lowlink: HashMap<String, usize>,
        on_stack: HashSet<String>,
        stack: Vec<String>,
        scc_id: HashMap<String, usize>,
        sccs: Vec<Vec<String>>,
        children: &'a HashMap<String, Vec<String>>,
        done: &'a HashSet<String>,
    }

    fn strong_connect(v: &str, st: &mut State<'_>) {
        st.next_index += 1;
        let idx = st.next_index;
        st.index.insert(v.to_string(), idx);
        st.lowlink.insert(v.to_string(), idx);
        st.stack.push(v.to_string());
        st.on_stack.insert(v.to_string());

        let neighbors = st.children.get(v).cloned().unwrap_or_default();
        for w in neighbors {
            if st.done.contains(&w) {
                continue;
            }
            if !st.index.contains_key(&w) {
                strong_connect(&w, st);
                let lw = st.lowlink.get(&w).copied().unwrap_or(usize::MAX);
                let lv = st.lowlink.get(v).copied().unwrap_or(usize::MAX);
                if lw < lv {
                    st.lowlink.insert(v.to_string(), lw);
                }
            } else if st.on_stack.contains(&w) {
                let iw = st.index.get(&w).copied().unwrap_or(usize::MAX);
                let lv = st.lowlink.get(v).copied().unwrap_or(usize::MAX);
                if iw < lv {
                    st.lowlink.insert(v.to_string(), iw);
                }
            }
        }

        if st.lowlink.get(v) == st.index.get(v) {
            let id = st.sccs.len();
            let mut comp = Vec::new();
            while let Some(w) = st.stack.pop() {
                st.on_stack.remove(&w);
                st.scc_id.insert(w.clone(), id);
                let is_root = w == v;
                comp.push(w);
                if is_root {
                    break;
                }
            }
            st.sccs.push(comp);
        }
    }

    let mut st = State {
        next_index: 0,
        index: HashMap::new(),
        lowlink: HashMap::new(),
        on_stack: HashSet::new(),
        stack: Vec::new(),
        scc_id: HashMap::new(),
        sccs: Vec::new(),
        children,
        done,
    };

    let mut keys: Vec<String> = tables.keys().cloned().collect();
    keys.sort();
    for n in &keys {
        if !done.contains(n) && !st.index.contains_key(n) {
            strong_connect(n, &mut st);
        }
    }

    let mut out = Vec::new();
    for (id, comp) in st.sccs.iter().enumerate() {
        let has_external_parent = comp.iter().any(|u| {
            parents.get(u).is_some_and(|pset| {
                pset.iter()
                    .any(|p| !done.contains(p) && st.scc_id.get(p).copied() != Some(id))
            })
        });
        if !has_external_parent {
            out.extend(comp.iter().cloned());
        }
    }
    out
}

/// Quotes a PostgreSQL identifier safely (`"foo""bar"`).
pub(crate) fn quote_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}
