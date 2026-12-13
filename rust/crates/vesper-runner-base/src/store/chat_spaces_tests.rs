//! Runs every `chat_spaces.sql` query against a migrated database.

use super::*;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_db::testdb;

struct Env {
    _db: testdb::TestDb,
    pool: PgPool,
    ws: Uuid,
    me: Uuid,
    agent: Uuid,
}

async fn env() -> Option<Env> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    let pool = db.pool.clone();
    vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), |p| {
        Ok::<_, std::convert::Infallible>(p.to_string())
    })
    .await
    .unwrap();
    let user = vesper_db::identity::get_local_user(&pool)
        .await
        .unwrap()
        .unwrap();
    let agent: Uuid = sqlx::query_scalar(
        "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Assistant', 'assistant') RETURNING id",
    )
    .bind(user.workspace_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    Some(Env {
        _db: db,
        pool,
        ws: user.workspace_id,
        me: user.id,
        agent,
    })
}

impl Env {
    async fn space(&self, name: &str) -> ChatSpace {
        create_chat_space(
            &self.pool,
            &CreateChatSpaceParams {
                workspace_id: self.ws,
                user_id: self.me,
                name: name.into(),
                description: "desc".into(),
                color: "blue".into(),
                instructions: "be brief".into(),
                persona_id: None,
                connector_ids: vec![],
                space_memory: true,
                vm_deps: None,
                pr_gates: None,
                default_backend: None,
                host_node_id: None,
                host_locked: None,
                host_approval_mode: None,
            },
        )
        .await
        .unwrap()
        .unwrap()
    }

    async fn chat(&self, title: &str, space: Option<Uuid>) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, space_id)
             VALUES ($1, $2, $3, $4, 'codex', 'm', $5) RETURNING id",
        )
        .bind(self.ws)
        .bind(title)
        .bind(self.me)
        .bind(self.agent)
        .bind(space)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn spaces_crud_and_stats() {
    let Some(e) = env().await else { return };
    let p = &e.pool;

    let a = e.space("Alpha").await;
    assert_eq!(a.name, "Alpha");
    assert_eq!(a.vm_deps, json!({}));
    let b = e.space("Beta").await;

    // App spaces: created once, hidden from the list.
    let app_arg = CreateAppSpaceParams {
        workspace_id: e.ws,
        user_id: e.me,
        name: "Docs".into(),
        description: String::new(),
        color: "green".into(),
        instructions: String::new(),
        app_name: "docs".into(),
    };
    let app = create_app_space(p, &app_arg).await.unwrap().unwrap();
    let again = create_app_space(p, &app_arg).await.unwrap().unwrap();
    assert_eq!(app.id, again.id);
    assert_eq!(app.app.as_deref(), Some("docs"));
    let got = get_app_space(p, e.ws, e.me, "docs").await.unwrap().unwrap();
    assert_eq!(got.id, app.id);
    assert!(
        get_app_space(p, e.ws, e.me, "nope")
            .await
            .unwrap()
            .is_none()
    );

    let listed: Vec<Uuid> = list_chat_spaces(p, e.ws, e.me)
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(listed, vec![a.id, b.id]);

    assert_eq!(
        get_chat_space(p, a.id, e.ws, e.me)
            .await
            .unwrap()
            .unwrap()
            .id,
        a.id
    );
    assert!(
        get_chat_space(p, a.id, e.ws, Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        get_chat_space_by_id(p, b.id).await.unwrap().unwrap().id,
        b.id
    );
    let by_ids = chat_spaces_by_ids(p, &[a.id, b.id, Uuid::new_v4()], e.ws, e.me)
        .await
        .unwrap();
    assert_eq!(by_ids.len(), 2);

    // Update: absent fields stay; clear_persona and connector_ids apply.
    let connector = Uuid::new_v4();
    let up = update_chat_space(
        p,
        &UpdateChatSpaceParams {
            name: Some("Alpha 2".into()),
            description: None,
            color: None,
            instructions: None,
            clear_persona: true,
            persona_id: None,
            connector_ids: Some(vec![connector]),
            space_memory: Some(false),
            vm_deps: Some(json!({"apt": ["jq"]})),
            pr_gates: Some(json!({"preset": "standard"})),
            default_backend: None,
            host_node_id: None,
            host_locked: None,
            host_approval_mode: None,
            id: a.id,
            workspace_id: e.ws,
            user_id: e.me,
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(up.name, "Alpha 2");
    assert_eq!(up.description, "desc");
    assert_eq!(up.connector_ids, vec![connector]);
    assert!(!up.space_memory);
    assert_eq!(up.vm_deps, json!({"apt": ["jq"]}));
    assert_eq!(up.pr_gates, json!({"preset": "standard"}));

    let vm = set_chat_space_vm_deps(p, &json!({"pip": ["x"]}), a.id, e.ws, e.me)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(vm.vm_deps, json!({"pip": ["x"]}));

    let pg = set_chat_space_pr_gates(p, &json!({"preset": "strict"}), a.id, e.ws, e.me)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pg.pr_gates, json!({"preset": "strict"}));

    // A chat in the space, with an assistant reply.
    let chat = e.chat("Chat A", None).await;
    let moved = set_chat_space(p, Some(a.id), chat).await.unwrap().unwrap();
    assert_eq!(moved.space_id, Some(a.id));
    sqlx::query(
        "INSERT INTO chat_messages (session_id, seq, role, body_md)
         VALUES ($1, 1, 'user', 'hi'), ($1, 2, 'assistant', 'first'), ($1, 3, 'assistant', 'latest')",
    )
    .bind(chat)
    .execute(p)
    .await
    .unwrap();
    let replies = chat_last_replies(p, &[chat]).await.unwrap();
    assert_eq!(
        replies,
        vec![ChatLastRepliesRow {
            session_id: chat,
            body: "latest".into()
        }]
    );

    sqlx::query(
        "INSERT INTO memories (workspace_id, user_id, title, space_id) VALUES ($1, $2, 'm', $3)",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(a.id)
    .execute(p)
    .await
    .unwrap();
    add_chat_space_repository(p, a.id, "https://example.com/r.git", false)
        .await
        .unwrap()
        .unwrap();
    create_chat_space_task(p, a.id, "todo", "")
        .await
        .unwrap()
        .unwrap();
    let stats = chat_space_stats(p, &[a.id]).await.unwrap();
    assert_eq!(stats.len(), 1);
    let s = &stats[0];
    assert_eq!(
        (
            s.chat_count,
            s.source_count,
            s.memory_count,
            s.repo_count,
            s.knowledge_count,
            s.open_task_count
        ),
        (1, 0, 1, 1, 0, 1)
    );

    // Sources: delete returns their blob keys.
    create_chat_space_source(
        p,
        &CreateChatSpaceSourceParams {
            space_id: b.id,
            kind: "file".into(),
            title: "doc.pdf".into(),
            url: None,
            body: String::new(),
            filename: Some("doc.pdf".into()),
            content_type: "application/pdf".into(),
            size_bytes: 1234,
            blob_key: Some("spaces/doc.pdf".into()),
            tokens: 10,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let keys = delete_chat_space(p, b.id, e.ws, e.me).await.unwrap();
    assert_eq!(keys, vec!["spaces/doc.pdf".to_string()]);
    assert!(get_chat_space_by_id(p, b.id).await.unwrap().is_none());
}

#[tokio::test]
async fn sources_repositories_and_tasks() {
    let Some(e) = env().await else { return };
    let p = &e.pool;
    let s = e.space("Work").await;

    // Sources.
    let link = create_chat_space_source(
        p,
        &CreateChatSpaceSourceParams {
            space_id: s.id,
            kind: "link".into(),
            title: "Site".into(),
            url: Some("https://example.com".into()),
            body: "text".into(),
            filename: None,
            content_type: "text/html".into(),
            size_bytes: 4,
            blob_key: None,
            tokens: 1,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let chat = e.chat("Research chat", Some(s.id)).await;
    let job: Uuid = sqlx::query_scalar(
        "INSERT INTO research_jobs (workspace_id, chat_id, user_id, title, max_sources, max_minutes)
         VALUES ($1, $2, $3, 'R', 5, 5) RETURNING id",
    )
    .bind(e.ws)
    .bind(chat)
    .bind(e.me)
    .fetch_one(p)
    .await
    .unwrap();
    let research = CreateResearchSpaceSourceParams {
        space_id: s.id,
        title: "Report".into(),
        body: "# Report".into(),
        size_bytes: 8,
        tokens: 2,
        research_job_id: Some(job),
        chat_id: Some(chat),
    };
    let r = create_research_space_source(p, &research)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(r.kind, "research");
    assert_eq!(r.content_type, "text/markdown");
    assert!(
        create_research_space_source(p, &research)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(count_chat_space_sources(p, s.id).await.unwrap(), Some(2));
    let ids: Vec<Uuid> = list_chat_space_sources(p, s.id)
        .await
        .unwrap()
        .into_iter()
        .map(|x| x.id)
        .collect();
    assert_eq!(ids, vec![link.id, r.id]);
    assert_eq!(
        delete_chat_space_source(p, link.id, s.id)
            .await
            .unwrap()
            .unwrap()
            .id,
        link.id
    );
    assert!(
        delete_chat_space_source(p, link.id, s.id)
            .await
            .unwrap()
            .is_none()
    );

    // Repositories.
    let repo = add_chat_space_repository(p, s.id, "https://example.com/a.git", false)
        .await
        .unwrap()
        .unwrap();
    let ro = update_chat_space_repository(p, Some(true), repo.id, s.id)
        .await
        .unwrap()
        .unwrap();
    assert!(ro.read_only);
    let kept = update_chat_space_repository(p, None, repo.id, s.id)
        .await
        .unwrap()
        .unwrap();
    assert!(kept.read_only);
    assert_eq!(
        list_chat_space_repositories(p, s.id).await.unwrap(),
        vec![kept.clone()]
    );
    assert_eq!(
        list_chat_space_repositories_by_space_ids(p, &[s.id])
            .await
            .unwrap(),
        vec![kept]
    );
    assert!(
        delete_chat_space_repository(p, repo.id, s.id)
            .await
            .unwrap()
            .is_some()
    );

    // Tasks.
    let t1 = create_chat_space_task(p, s.id, "one", "n1")
        .await
        .unwrap()
        .unwrap();
    let t2 = create_chat_space_task(p, s.id, "two", "")
        .await
        .unwrap()
        .unwrap();
    assert_eq!((t1.position, t2.position), (0, 1));
    link_chat_space_task_chat(p, Some(chat), t1.id, s.id)
        .await
        .unwrap();
    let got = get_chat_space_task(p, t1.id, s.id).await.unwrap().unwrap();
    assert_eq!(got.chat_id, Some(chat));
    assert_eq!(got.chat_title.as_deref(), Some("Research chat"));
    let done = update_chat_space_task(
        p,
        &UpdateChatSpaceTaskParams {
            title: None,
            notes: Some("updated".into()),
            done: Some(true),
            clear_chat: true,
            chat_id: None,
            position: Some(5),
            id: t1.id,
            space_id: s.id,
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(done.title, "one");
    assert_eq!(done.notes, "updated");
    assert!(done.done);
    assert_eq!(done.chat_id, None);
    assert_eq!(done.position, 5);
    let order: Vec<Uuid> = list_chat_space_tasks(p, s.id)
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(order, vec![t2.id, t1.id]);
    assert!(
        delete_chat_space_task(p, t2.id, s.id)
            .await
            .unwrap()
            .is_some()
    );
    assert!(get_chat_space_task(p, t2.id, s.id).await.unwrap().is_none());
}

#[tokio::test]
async fn knowledge_links() {
    let Some(e) = env().await else { return };
    let p = &e.pool;
    let s = e.space("Wiki").await;
    let add = |kind: &str, path: &str, default: bool| AddChatSpaceKnowledgeLinkParams {
        space_id: s.id,
        kind: kind.into(),
        path: path.into(),
        is_default_target: default,
        pinned: false,
    };
    let folder = add_chat_space_knowledge_link(p, &add("folder", "Docs", true))
        .await
        .unwrap()
        .unwrap();
    let page = add_chat_space_knowledge_link(p, &add("page", "Docs/Intro", false))
        .await
        .unwrap()
        .unwrap();
    let other = add_chat_space_knowledge_link(p, &add("page", "Other", false))
        .await
        .unwrap()
        .unwrap();

    clear_space_default_knowledge_target(p, s.id).await.unwrap();
    let pinned = update_chat_space_knowledge_link(p, None, Some(true), folder.id, s.id)
        .await
        .unwrap()
        .unwrap();
    assert!(!pinned.is_default_target);
    assert!(pinned.pinned);

    rename_space_knowledge_links_folder(p, "Docs", "Guides", e.ws, e.me)
        .await
        .unwrap();
    rename_space_knowledge_links_page(p, "Renamed", e.ws, e.me, "Other")
        .await
        .unwrap();
    let paths: Vec<(Uuid, String)> = list_chat_space_knowledge_links(p, s.id)
        .await
        .unwrap()
        .into_iter()
        .map(|l| (l.id, l.path))
        .collect();
    assert_eq!(
        paths,
        vec![
            (folder.id, "Guides".to_string()),
            (page.id, "Guides/Intro".to_string()),
            (other.id, "Renamed".to_string()),
        ]
    );
    assert_eq!(
        list_chat_space_knowledge_links_by_space_ids(p, &[s.id])
            .await
            .unwrap()
            .len(),
        3
    );
    assert!(
        delete_chat_space_knowledge_link(p, other.id, s.id)
            .await
            .unwrap()
            .is_some()
    );

    // Notes under a folder prefix.
    for path in ["Guides", "Guides/Intro", "GuidesX"] {
        sqlx::query(
            "INSERT INTO artifacts (workspace_id, type, title, path, author_type, author_id)
             VALUES ($1, 'note', $2, $2, 'user', $3)",
        )
        .bind(e.ws)
        .bind(path)
        .bind(e.me)
        .execute(p)
        .await
        .unwrap();
    }
    assert_eq!(
        count_notes_in_folder_prefix(p, e.ws, Some(e.me), "Guides")
            .await
            .unwrap(),
        Some(2)
    );
    assert_eq!(
        count_notes_in_folder_prefix(p, e.ws, None, "Guides")
            .await
            .unwrap(),
        Some(2)
    );

    // Batched prefix counts match single-prefix queries, including empty and 0-hit prefixes.
    assert!(
        count_notes_in_folder_prefixes(p, e.ws, Some(e.me), &[])
            .await
            .unwrap()
            .is_empty()
    );
    let batch = count_notes_in_folder_prefixes(
        p,
        e.ws,
        Some(e.me),
        &[
            "Guides".to_string(),
            "GuidesX".to_string(),
            "Missing".to_string(),
            "Guides".to_string(),
        ],
    )
    .await
    .unwrap();
    assert_eq!(batch.get("Guides").copied(), Some(2));
    assert_eq!(batch.get("GuidesX").copied(), Some(1));
    assert_eq!(batch.get("Missing").copied(), Some(0));

    // Batched sources across multiple spaces match per-space queries and preserve order.
    assert!(
        list_chat_space_sources_by_space_ids(p, &[])
            .await
            .unwrap()
            .is_empty()
    );
    let s1 = e.space("BatchSourcesA").await;
    let s2 = e.space("BatchSourcesB").await;
    let src1 = create_chat_space_source(
        p,
        &CreateChatSpaceSourceParams {
            space_id: s1.id,
            kind: "link".to_string(),
            title: "S1 Note".to_string(),
            url: Some("https://example.com/1".to_string()),
            body: "hello".to_string(),
            filename: None,
            content_type: "text/html".to_string(),
            size_bytes: 5,
            blob_key: None,
            tokens: 2,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let src2 = create_chat_space_source(
        p,
        &CreateChatSpaceSourceParams {
            space_id: s2.id,
            kind: "link".to_string(),
            title: "S2 Note".to_string(),
            url: Some("https://example.com/2".to_string()),
            body: "world".to_string(),
            filename: None,
            content_type: "text/html".to_string(),
            size_bytes: 5,
            blob_key: None,
            tokens: 2,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let batched_sources = list_chat_space_sources_by_space_ids(p, &[s1.id, s2.id])
        .await
        .unwrap();
    assert_eq!(batched_sources.len(), 2);
    assert!(
        batched_sources
            .iter()
            .any(|s| s.id == src1.id && s.space_id == s1.id)
    );
    assert!(
        batched_sources
            .iter()
            .any(|s| s.id == src2.id && s.space_id == s2.id)
    );
}

#[tokio::test]
async fn canvases_code_reviews_and_push_requests() {
    let Some(e) = env().await else { return };
    let p = &e.pool;
    let s = e.space("Code").await;
    let chat = e.chat("Build it", Some(s.id)).await;

    // Canvases.
    let canvas: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_canvases (session_id, kind, title) VALUES ($1, 'text', 'Plan') RETURNING id",
    )
    .bind(chat)
    .fetch_one(p)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO chat_canvas_versions (canvas_id, seq, body, author_type, author_id)
         VALUES ($1, 1, 'v1', 'user', $2), ($1, 2, 'v2', 'agent', $3)",
    )
    .bind(canvas)
    .bind(e.me)
    .bind(e.agent)
    .execute(p)
    .await
    .unwrap();
    let mine = get_my_canvas(p, canvas, e.ws, e.me).await.unwrap().unwrap();
    assert_eq!(
        (mine.chat_id, mine.chat_title.as_str(), mine.reviewed_seq),
        (chat, "Build it", 0)
    );
    let text = get_user_canvas(p, canvas, e.ws, e.me)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(text.body, "v2");
    let listed = list_user_canvases(p, e.ws, e.me).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, canvas);
    assert_eq!(
        mark_my_canvas_reviewed(p, 2, canvas, e.ws, e.me)
            .await
            .unwrap(),
        Some(2)
    );
    assert_eq!(
        mark_my_canvas_reviewed(p, 1, canvas, e.ws, e.me)
            .await
            .unwrap(),
        Some(2)
    );
    assert_eq!(
        mark_my_canvas_reviewed(p, 3, canvas, e.ws, e.me)
            .await
            .unwrap(),
        None
    );

    // Code reviews.
    sqlx::query(
        "INSERT INTO chat_code_reviews (chat_id, repo_url, branch, head_sha, dirty, live)
         VALUES ($1, 'https://example.com/r.git', 'feat', 'abc', true, false),
                ($1, 'https://example.com/none.git', NULL, NULL, false, false)",
    )
    .bind(chat)
    .execute(p)
    .await
    .unwrap();
    let all = list_all_chat_space_code_reviews(p, e.ws, e.me)
        .await
        .unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(
        (all[0].space_id, all[0].space_name.as_str()),
        (s.id, "Code")
    );
    assert_eq!(all[0].branch.as_deref(), Some("feat"));
    let in_space = list_chat_space_code_reviews(p, Some(s.id), e.ws, e.me)
        .await
        .unwrap();
    assert_eq!(in_space.len(), 1);
    assert_eq!(in_space[0].space_id, Some(s.id));
    assert!(in_space[0].dirty);

    // Push requests.
    sqlx::query(
        "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, head_sha, title, state, pr_number)
         VALUES ($1, $2, $3, $4, 'https://example.com/r.git', 'feat', 'abc', 'Add it', 'pending', 7)",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat)
    .bind(e.agent)
    .execute(p)
    .await
    .unwrap();
    let all = list_all_chat_space_push_requests(p, e.ws, e.me)
        .await
        .unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(
        (all[0].pr_title.as_str(), all[0].pr_number),
        ("Add it", Some(7))
    );
    assert_eq!(all[0].space_name, "Code");
    let in_space = list_chat_space_push_requests(p, Some(s.id), e.ws, e.me)
        .await
        .unwrap();
    assert_eq!(in_space.len(), 1);
    assert_eq!(in_space[0].state, "pending");
    assert_eq!(in_space[0].decided_at, None);
}
