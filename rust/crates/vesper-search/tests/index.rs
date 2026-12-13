//! Database tests for the search index: outbox sync, visibility filtering,
//! query behaviour and rebuilds. They need `TEST_DATABASE_URL`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use sqlx::PgPool;
use uuid::Uuid;
use vesper_search::{Change, Kind, SearchIndex, SearchRequest};

async fn db() -> Option<vesper_db::testdb::TestDb> {
    match vesper_db::testdb::new().await {
        Ok(db) => Some(db),
        Err(e) if e.is_skip() => None,
        Err(e) => panic!("{e}"),
    }
}

struct Fixture {
    ws: Uuid,
    alice: Uuid,
    bob: Uuid,
    agent: Uuid,
}

async fn fixture(pool: &PgPool) -> Fixture {
    let (ws,): (Uuid,) = sqlx::query_as(
        "INSERT INTO workspaces (slug, name) VALUES ('search-test', 'Search Test') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let mut users = Vec::new();
    for name in ["alice", "bob"] {
        let (id,): (Uuid,) = sqlx::query_as(
            "INSERT INTO users (workspace_id, email, name, initials, password_hash)
             VALUES ($1, $2, $3, 'X', 'x') RETURNING id",
        )
        .bind(ws)
        .bind(format!("{name}@example.com"))
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap();
        users.push(id);
    }
    let (agent,): (Uuid,) = sqlx::query_as(
        "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Builder Bot', 'builder') RETURNING id",
    )
    .bind(ws)
    .fetch_one(pool)
    .await
    .unwrap();
    Fixture {
        ws,
        alice: users[0],
        bob: users[1],
        agent,
    }
}

async fn chat(pool: &PgPool, f: &Fixture, owner: Uuid, title: &str) -> Uuid {
    let (id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO chat_sessions (workspace_id, created_by, agent_id, harness, model, title)
         VALUES ($1, $2, $3, 'claude', 'm', $4) RETURNING id",
    )
    .bind(f.ws)
    .bind(owner)
    .bind(f.agent)
    .bind(title)
    .fetch_one(pool)
    .await
    .unwrap();
    id
}

async fn message(pool: &PgPool, chat: Uuid, seq: i64, role: &str, body: &str) -> Uuid {
    let (id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO chat_messages (session_id, seq, role, body_md) VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(chat)
    .bind(seq)
    .bind(role)
    .bind(body)
    .fetch_one(pool)
    .await
    .unwrap();
    id
}

async fn page(pool: &PgPool, f: &Fixture, title: &str, path: &str, body: &str) -> Uuid {
    let (id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO artifacts (workspace_id, type, title, author_type, author_id, path, audience, search_text)
         VALUES ($1, 'note', $2, 'user', $3, $4, 'shared', $5) RETURNING id",
    )
    .bind(f.ws)
    .bind(title)
    .bind(f.alice)
    .bind(path)
    .bind(body)
    .fetch_one(pool)
    .await
    .unwrap();
    let (v,): (Uuid,) = sqlx::query_as(
        "INSERT INTO artifact_versions (artifact_id, seq, label, created_by_type, created_by_id, body_md)
         VALUES ($1, 1, 'v1', 'user', $2, '') RETURNING id",
    )
    .bind(id)
    .bind(f.alice)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE artifacts SET current_version_id = $2 WHERE id = $1")
        .bind(id)
        .bind(v)
        .execute(pool)
        .await
        .unwrap();
    id
}

fn ids(r: &vesper_search::SearchResults) -> Vec<Uuid> {
    r.hits.iter().map(|h| h.id).collect()
}

#[tokio::test]
async fn round_trip_prefix_typo_phrase_and_snippets() {
    let Some(db) = db().await else { return };
    let pool = &db.pool;
    let f = fixture(pool).await;
    let c = chat(pool, &f, f.alice, "Planning the Vesper launch").await;
    let m = message(
        pool,
        c,
        1,
        "user",
        "We should benchmark the indexing pipeline before running the release checklist.",
    )
    .await;
    let p = page(
        pool,
        &f,
        "Release checklist",
        "Runbooks/Release checklist",
        "Steps for shipping a release safely.",
    )
    .await;

    // Prefix on the word being typed: "vesp" finds the chat by title.
    let r = vesper_search::search(
        pool,
        SearchRequest::new(f.ws, "vesp").viewer(f.alice).typing(),
    )
    .await
    .unwrap();
    assert!(ids(&r).contains(&c), "{r:?}");

    // Stemming in bodies: "benchmarks" finds "benchmark", with a snippet.
    let r = vesper_search::search(
        pool,
        SearchRequest::new(f.ws, "benchmarks pipeline").kinds([Kind::Message]),
    )
    .await
    .unwrap();
    assert_eq!(ids(&r), vec![m]);
    assert_eq!(r.hits[0].parent_id.as_deref(), Some(c.to_string().as_str()));
    assert!(
        r.hits[0].snippet.contains("«benchmark»"),
        "{}",
        r.hits[0].snippet
    );
    assert!(
        r.hits[0].snippet.contains("«pipeline»"),
        "{}",
        r.hits[0].snippet
    );

    // One typo, only through the fuzzy fallback.
    let exact = vesper_search::search(pool, SearchRequest::new(f.ws, "chekclist").fuzzy(false))
        .await
        .unwrap();
    assert!(exact.hits.is_empty());
    let r = vesper_search::search(pool, SearchRequest::new(f.ws, "chekclist").typing())
        .await
        .unwrap();
    assert!(ids(&r).contains(&p), "{r:?}");

    // A phrase must match in order; the page title ranks above the message.
    let r = vesper_search::search(pool, SearchRequest::new(f.ws, "\"release checklist\""))
        .await
        .unwrap();
    assert_eq!(ids(&r).first(), Some(&p), "{r:?}");
    assert!(r.hits[0].title_match);
    let r = vesper_search::search(pool, SearchRequest::new(f.ws, "\"checklist release\""))
        .await
        .unwrap();
    assert!(r.hits.is_empty(), "{r:?}");

    // Paths are searchable, and -word excludes.
    let r = vesper_search::search(pool, SearchRequest::new(f.ws, "runbooks"))
        .await
        .unwrap();
    assert_eq!(ids(&r), vec![p]);
    let r = vesper_search::search(pool, SearchRequest::new(f.ws, "release -runbooks"))
        .await
        .unwrap();
    assert_eq!(ids(&r), vec![m]);
    db.close().await;
}

#[tokio::test]
async fn updates_and_deletes_reach_the_next_search() {
    let Some(db) = db().await else { return };
    let pool = &db.pool;
    let f = fixture(pool).await;
    let c = chat(pool, &f, f.alice, "Quarterly roadmap").await;
    let m = message(pool, c, 1, "assistant", "The zeppelin milestone slipped.").await;
    let find = |q: &'static str| {
        let pool = pool.clone();
        async move {
            ids(&vesper_search::search(&pool, SearchRequest::new(f.ws, q))
                .await
                .unwrap())
        }
    };
    assert_eq!(find("zeppelin").await, vec![m]);

    sqlx::query(
        "UPDATE chat_messages SET body_md = 'The airship milestone slipped.' WHERE id = $1",
    )
    .bind(m)
    .execute(pool)
    .await
    .unwrap();
    assert!(find("zeppelin").await.is_empty());
    assert_eq!(find("airship").await, vec![m]);

    sqlx::query("UPDATE chat_sessions SET title = 'Annual plan' WHERE id = $1")
        .bind(c)
        .execute(pool)
        .await
        .unwrap();
    assert!(find("quarterly").await.is_empty());
    assert_eq!(find("annual").await, vec![c]);

    // Deleting the chat cascades to its messages, and both leave the index.
    sqlx::query("DELETE FROM chat_sessions WHERE id = $1")
        .bind(c)
        .execute(pool)
        .await
        .unwrap();
    assert!(find("airship").await.is_empty());
    assert!(find("annual").await.is_empty());
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM search_outbox")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(left, 0, "applied changes leave the outbox");
    db.close().await;
}

#[tokio::test]
async fn another_users_chat_is_never_returned_to_a_viewer() {
    let Some(db) = db().await else { return };
    let pool = &db.pool;
    let f = fixture(pool).await;
    let mine = chat(pool, &f, f.alice, "Secret garden notes").await;
    let theirs = chat(pool, &f, f.bob, "Secret garden plans").await;
    message(pool, theirs, 1, "user", "secret garden fertiliser").await;

    let r = vesper_search::search(
        pool,
        SearchRequest::new(f.ws, "secret garden").viewer(f.alice),
    )
    .await
    .unwrap();
    assert_eq!(ids(&r), vec![mine]);
    // Agents are shared with the whole workspace.
    let r = vesper_search::search(pool, SearchRequest::new(f.ws, "builder").viewer(f.alice))
        .await
        .unwrap();
    assert_eq!(ids(&r), vec![f.agent]);
    // Another workspace sees nothing.
    let r = vesper_search::search(pool, SearchRequest::new(Uuid::new_v4(), "secret"))
        .await
        .unwrap();
    assert!(r.hits.is_empty());
    db.close().await;
}

#[tokio::test]
async fn temporary_chats_and_run_noise_stay_out() {
    let Some(db) = db().await else { return };
    let pool = &db.pool;
    let f = fixture(pool).await;
    let c = chat(pool, &f, f.alice, "Scratch").await;
    sqlx::query("UPDATE chat_sessions SET temporary = true WHERE id = $1")
        .bind(c)
        .execute(pool)
        .await
        .unwrap();
    let m = message(pool, c, 1, "user", "ephemeral marmalade").await;
    message(pool, c, 2, "system", "system marmalade notice").await;
    let find = || async {
        ids(
            &vesper_search::search(pool, SearchRequest::new(f.ws, "marmalade"))
                .await
                .unwrap(),
        )
    };
    assert!(find().await.is_empty(), "temporary chats aren't indexed");
    // Keeping the chat indexes its messages, but never system rows.
    sqlx::query("UPDATE chat_sessions SET temporary = false WHERE id = $1")
        .bind(c)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(find().await, vec![m]);
    db.close().await;
}

#[tokio::test]
async fn per_kind_caps_and_counts() {
    let Some(db) = db().await else { return };
    let pool = &db.pool;
    let f = fixture(pool).await;
    for i in 0..5 {
        chat(pool, &f, f.alice, &format!("Orchid chat {i}")).await;
    }
    page(
        pool,
        &f,
        "Orchid care",
        "Garden/Orchid care",
        "water weekly",
    )
    .await;
    let r = vesper_search::search(
        pool,
        SearchRequest::new(f.ws, "orchid")
            .viewer(f.alice)
            .limit(2)
            .per_kind(true),
    )
    .await
    .unwrap();
    assert_eq!(r.counts.get("chat"), Some(&5));
    assert_eq!(r.counts.get("artifact"), Some(&1));
    assert_eq!(r.hits.iter().filter(|h| h.kind == Kind::Chat).count(), 2);
    assert_eq!(
        r.hits.iter().filter(|h| h.kind == Kind::Artifact).count(),
        1
    );
    db.close().await;
}

#[tokio::test]
async fn on_disk_index_rebuilds_when_stale() {
    let Some(db) = db().await else { return };
    let pool = &db.pool;
    let f = fixture(pool).await;
    let c = chat(pool, &f, f.alice, "Lighthouse keeper").await;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("search-index");

    let idx = SearchIndex::open_on_disk(&mut pool.acquire().await.unwrap(), &dir)
        .await
        .unwrap();
    let generation: Uuid = sqlx::query_scalar("SELECT generation FROM search_index_state")
        .fetch_one(pool)
        .await
        .unwrap();
    let hits = idx
        .search_now(&SearchRequest::new(f.ws, "lighthouse"))
        .unwrap();
    assert_eq!(ids(&hits), vec![c]);
    drop(idx);

    // Reopening a current index keeps it, and catches up on writes made
    // while it was closed.
    let c2 = chat(pool, &f, f.alice, "Lighthouse lamp").await;
    let idx = SearchIndex::open_on_disk(&mut pool.acquire().await.unwrap(), &dir)
        .await
        .unwrap();
    let same: Uuid = sqlx::query_scalar("SELECT generation FROM search_index_state")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(same, generation);
    let hits = idx.search_now(&SearchRequest::new(f.ws, "lamp")).unwrap();
    assert_eq!(ids(&hits), vec![c2]);
    drop(idx);

    // An older schema version (or a database that never saw this index)
    // forces a rebuild with a new generation.
    std::fs::write(
        dir.join("vesper-search.json"),
        format!(r#"{{"generation":"{generation}","schema_version":0}}"#),
    )
    .unwrap();
    let idx = SearchIndex::open_on_disk(&mut pool.acquire().await.unwrap(), &dir)
        .await
        .unwrap();
    let rebuilt: Uuid = sqlx::query_scalar("SELECT generation FROM search_index_state")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_ne!(rebuilt, generation);
    assert_eq!(idx.num_docs(), 3, "two chats and the agent");
    drop(idx);

    sqlx::query("DELETE FROM search_index_state")
        .execute(pool)
        .await
        .unwrap();
    let idx = SearchIndex::open_on_disk(&mut pool.acquire().await.unwrap(), &dir)
        .await
        .unwrap();
    assert_eq!(idx.num_docs(), 3);
    // A corrupt index is rebuilt rather than failing.
    drop(idx);
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "store") {
            std::fs::write(&p, b"garbage").unwrap();
        }
    }
    std::fs::write(dir.join("meta.json"), b"{not json").unwrap();
    let idx = SearchIndex::open_on_disk(&mut pool.acquire().await.unwrap(), &dir)
        .await
        .unwrap();
    assert_eq!(idx.num_docs(), 3);
    db.close().await;
}

/// Every searchable table has the outbox triggers; a new searchable table
/// without them would silently never be indexed.
#[tokio::test]
async fn every_searchable_table_feeds_the_outbox() {
    let Some(db) = db().await else { return };
    for kind in Kind::ALL {
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_trigger t
             WHERE t.tgrelid = $1::regclass AND NOT t.tgisinternal
               AND t.tgname IN ('search_outbox_ins_del', 'search_outbox_upd')",
        )
        .bind(kind.table())
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(
            n,
            2,
            "{} ({}) lacks search outbox triggers",
            kind,
            kind.table()
        );
    }
    db.close().await;
}

async fn apply_outbox(pool: &PgPool, idx: &SearchIndex) {
    let mut conn = pool.acquire().await.unwrap();
    idx.catch_up(&mut conn).await.unwrap();
}

/// Every change applied so far on `rx`, flattened.
fn received(rx: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<Vec<Change>>>) -> Vec<Change> {
    let mut out = Vec::new();
    while let Ok(batch) = rx.try_recv() {
        out.extend(batch.iter().cloned());
    }
    out
}

#[tokio::test]
async fn semantic_only_changes_are_broadcast_but_not_indexed() {
    let Some(db) = db().await else { return };
    let pool = &db.pool;
    let f = fixture(pool).await;
    let idx = vesper_search::index(pool).await.unwrap();
    let mut rx = idx.subscribe();
    let catch_up = || apply_outbox(pool, &idx);

    // A keyword kind carries its index kind and workspace.
    let c = chat(pool, &f, f.alice, "Itinerary for Lisbon").await;
    catch_up().await;
    let got = received(&mut rx);
    let ch = got.iter().find(|x| x.id == c).expect("chat change");
    assert_eq!(ch.kind, "chat");
    assert_eq!(ch.index_kind(), Some(Kind::Chat));
    assert_eq!(ch.workspace_id, Some(f.ws));

    // A calendar event only the semantic index reads: broadcast with its
    // workspace, removed from the outbox, and never a keyword hit.
    let (ev,): (Uuid,) = sqlx::query_as(
        "INSERT INTO calendar_events (workspace_id, user_id, title, notes, start_at, end_at)
         VALUES ($1, $2, 'Zeppelin maintenance review', 'hangar four', now(), now() + interval '1 hour')
         RETURNING id",
    )
    .bind(f.ws)
    .bind(f.alice)
    .fetch_one(pool)
    .await
    .unwrap();
    catch_up().await;
    let got = received(&mut rx);
    let ch = got.iter().find(|x| x.id == ev).expect("calendar change");
    assert_eq!(ch.kind, "calendar");
    assert!(vesper_search::SEMANTIC_ONLY_KINDS.contains(&ch.kind.as_str()));
    assert_eq!(ch.index_kind(), None);
    assert_eq!(ch.workspace_id, Some(f.ws));
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM search_outbox")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(left, 0, "semantic-only rows leave the outbox too");
    let r = vesper_search::search(pool, SearchRequest::new(f.ws, "zeppelin"))
        .await
        .unwrap();
    assert!(
        r.hits.is_empty(),
        "calendar events aren't keyword docs: {r:?}"
    );

    // An edit to text the semantic index reads queues it again; a deleted
    // row's change has no workspace.
    sqlx::query("UPDATE calendar_events SET notes = 'hangar five' WHERE id = $1")
        .bind(ev)
        .execute(pool)
        .await
        .unwrap();
    catch_up().await;
    assert!(
        received(&mut rx)
            .iter()
            .any(|x| x.id == ev && x.workspace_id == Some(f.ws))
    );
    sqlx::query("DELETE FROM calendar_events WHERE id = $1")
        .bind(ev)
        .execute(pool)
        .await
        .unwrap();
    catch_up().await;
    let got = received(&mut rx);
    let ch = got.iter().find(|x| x.id == ev).expect("delete change");
    assert_eq!((ch.kind.as_str(), ch.workspace_id), ("calendar", None));
    db.close().await;
}
