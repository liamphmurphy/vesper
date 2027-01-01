use std::collections::HashMap;

use super::*;

struct MapSecretReader {
    entries: HashMap<String, String>,
}

impl MapSecretReader {
    fn arc(items: impl IntoIterator<Item = (&'static str, &'static str)>) -> Arc<dyn SecretReader> {
        Arc::new(Self {
            entries: items
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
        })
    }
}

impl SecretReader for MapSecretReader {
    fn reveal<'a>(&'a self, _ws: Uuid, name: &'a str) -> BoxFuture<'a, Result<String, AppError>> {
        let val = self.entries.get(name).cloned();
        Box::pin(async move { val.ok_or(AppError::NotFound) })
    }
}

fn sample_repo() -> RepoCheckoutSpec {
    RepoCheckoutSpec {
        repo_id: "repo-1".into(),
        name: "acme/vesper".into(),
        clone_url: "https://github.com/acme/vesper.git".into(),
        target_dir: ".".into(),
        default_branch: Some("main".into()),
        checkout_ref: Some("feat/wave2".into()),
        checkpoint_branch: Some("vesper/checkpoints/run-1".into()),
        writable: true,
    }
}

#[test]
fn mcp_url_formats_trailing_slashes_cleanly() {
    assert_eq!(
        format_mcp_url("https://vesper.example.com"),
        "https://vesper.example.com/mcp"
    );
    assert_eq!(
        format_mcp_url("https://vesper.example.com/"),
        "https://vesper.example.com/mcp"
    );
    assert_eq!(
        format_mcp_url("http://localhost:8000///"),
        "http://localhost:8000/mcp"
    );
    assert_eq!(
        format_mcp_url("http://localhost:8000/mcp/"),
        "http://localhost:8000/mcp"
    );
}

/// Fixture key parts, split so the secret scanner doesn't flag the markers.
const KEY_BEGIN: &str = concat!("-----BEGIN OPENSSH ", "PRIVATE KEY-----");
const KEY_END: &str = concat!("-----END OPENSSH ", "PRIVATE KEY-----");

#[tokio::test]
async fn an_ssh_key_stored_on_one_line_reaches_the_node_with_its_line_breaks() {
    let collapsed = concat!(
        "-----BEGIN OPENSSH ",
        "PRIVATE KEY----- b3BlbnNzaC1rZXktdjEAAAAAfake+/line1 ",
        "fakeline2AAAA== -----END OPENSSH ",
        "PRIVATE KEY-----"
    );
    let broker = JitSecretBroker::new(Some(MapSecretReader::arc([("git:ssh", collapsed)])));

    let bundle = broker
        .broker_for_turn(Uuid::now_v7(), "codex", &[sample_repo()], None)
        .await
        .unwrap();

    assert_eq!(
        bundle.ssh_private_key.as_deref(),
        Some(
            format!(
                "{KEY_BEGIN}\nb3BlbnNzaC1rZXktdjEAAAAAfake+/line1\nfakeline2AAAA==\n{KEY_END}\n"
            )
            .as_str()
        )
    );
}

#[test]
fn ssh_keys_that_are_not_collapsed_onto_one_line_are_left_alone() {
    let well_formed = format!("{KEY_BEGIN}\nAAAA\nBBBB==\n{KEY_END}\n");
    let pem_with_headers = format!("{KEY_BEGIN} Proc-Type: 4,ENCRYPTED AAAA {KEY_END}");
    let public_key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIfake judy@vesper.test".to_owned();
    for key in [well_formed, pem_with_headers, public_key] {
        assert_eq!(repair_ssh_key_line_breaks(key.clone()), key);
    }
}

#[tokio::test]
async fn jit_secret_broker_scopes_by_backend_and_never_leaks_secrets_key() {
    let ws = Uuid::now_v7();
    let reader = MapSecretReader::arc([
        ("SECRETS_KEY", "master-encryption-key-must-never-leak"),
        ("harness:anthropic", "test-anthropic-secret"),
        ("harness:openai", "test-openai-secret"),
        ("harness:google", "test-gemini-secret"),
        ("git:pat", "test-git-pat-123"),
        ("git:ssh_key", "mock-git-ssh-key-fixture\n"),
        ("db:staging", "postgres://staging-secret"),
        ("stripe:live", "test_stripe_unrelated"),
    ]);
    let broker = JitSecretBroker::new(Some(reader));

    // 1. Claude turn WITHOUT repos: gets ONLY ANTHROPIC_API_KEY, no OpenAI/Gemini, no git creds, no SECRETS_KEY.
    let claude_no_repo = broker
        .broker_for_turn(
            ws,
            "claude-code",
            &[],
            Some(("Alice".into(), "alice@example.com".into())),
        )
        .await
        .unwrap();
    assert_eq!(
        claude_no_repo
            .env
            .get("ANTHROPIC_API_KEY")
            .map(String::as_str),
        Some("test-anthropic-secret")
    );
    assert!(!claude_no_repo.env.contains_key("OPENAI_API_KEY"));
    assert!(!claude_no_repo.env.contains_key("GEMINI_API_KEY"));
    assert!(!claude_no_repo.env.contains_key("GH_TOKEN"));
    assert!(!claude_no_repo.env.contains_key("GITHUB_TOKEN"));
    assert!(!claude_no_repo.env.contains_key("SECRETS_KEY"));
    assert!(claude_no_repo.ssh_private_key.is_none());
    assert_eq!(claude_no_repo.git_author_name.as_deref(), Some("Alice"));
    assert_eq!(
        claude_no_repo.git_author_email.as_deref(),
        Some("alice@example.com")
    );
    let serialized = serde_json::to_string(&claude_no_repo).unwrap();
    assert!(!serialized.contains("master-encryption-key"));
    assert!(!serialized.contains("test-openai-secret"));
    assert!(!serialized.contains("test-gemini-secret"));
    assert!(!serialized.contains("staging-secret"));
    assert!(!serialized.contains("test_stripe_unrelated"));

    // 2. Codex turn WITH attached repo: gets OPENAI_API_KEY + git PAT + git SSH key, no Claude/Gemini/SECRETS_KEY.
    let codex_with_repo = broker
        .broker_for_turn(ws, "codex", &[sample_repo()], None)
        .await
        .unwrap();
    assert_eq!(
        codex_with_repo
            .env
            .get("OPENAI_API_KEY")
            .map(String::as_str),
        Some("test-openai-secret")
    );
    assert_eq!(
        codex_with_repo.env.get("GH_TOKEN").map(String::as_str),
        Some("test-git-pat-123")
    );
    assert_eq!(
        codex_with_repo.env.get("GITHUB_TOKEN").map(String::as_str),
        Some("test-git-pat-123")
    );
    assert!(
        codex_with_repo
            .ssh_private_key
            .as_deref()
            .is_some_and(|k| k.contains("mock-git-ssh-key-fixture"))
    );
    assert!(
        codex_with_repo
            .known_hosts
            .as_deref()
            .is_some_and(|kh| kh.contains("github.com ssh-ed25519"))
    );
    assert!(!codex_with_repo.env.contains_key("ANTHROPIC_API_KEY"));
    assert!(!codex_with_repo.env.contains_key("GEMINI_API_KEY"));
    assert!(!codex_with_repo.env.contains_key("SECRETS_KEY"));

    // 3. Antigravity turn: gets GEMINI_API_KEY only.
    let agy_bundle = broker
        .broker_for_turn(ws, "antigravity", &[], None)
        .await
        .unwrap();
    assert_eq!(
        agy_bundle.env.get("GEMINI_API_KEY").map(String::as_str),
        Some("test-gemini-secret")
    );
    assert!(!agy_bundle.env.contains_key("ANTHROPIC_API_KEY"));
    assert!(!agy_bundle.env.contains_key("OPENAI_API_KEY"));
    assert!(!agy_bundle.env.contains_key("SECRETS_KEY"));
}

#[tokio::test]
async fn claude_oauth_token_maps_to_claude_code_oauth_env() {
    let ws = Uuid::now_v7();
    let oauth_tok = "sk-ant-oat01-x";
    let reader = MapSecretReader::arc([("harness:anthropic", oauth_tok)]);
    let broker = JitSecretBroker::new(Some(reader));

    let bundle = broker
        .broker_for_turn(ws, "claude-code", &[], None)
        .await
        .unwrap();
    assert_eq!(
        bundle
            .env
            .get("CLAUDE_CODE_OAUTH_TOKEN")
            .map(String::as_str),
        Some(oauth_tok)
    );
    assert!(!bundle.env.contains_key("ANTHROPIC_API_KEY"));
}

#[test]
fn assemble_turn_spec_builds_rules_checkpoint_mcp_and_scrubs_secrets_key() {
    let run_id = Uuid::now_v7();
    let turn_id = Uuid::now_v7();
    let workspace_id = Uuid::now_v7();
    let chat_id = Uuid::now_v7();

    let mut env = BTreeMap::new();
    env.insert("SECRETS_KEY".into(), "forbidden-env-leak".into());
    env.insert("VESPER_SECRETS_KEY".into(), "forbidden-env-leak-2".into());
    env.insert("RUST_BACKTRACE".into(), "1".into());

    let mut creds = PreparedCredentialBundle::default();
    creds
        .env
        .insert("SECRETS_KEY".into(), "forbidden-cred-leak".into());
    creds
        .env
        .insert("ANTHROPIC_API_KEY".into(), "test-ant-valid".into());
    creds.git_author_name = Some("Liam".into());
    creds.git_author_email = Some("liam@vesper.dev".into());

    let att = AttachmentDigest {
        attachment_id: Uuid::now_v7().to_string(),
        filename: "diagram.png".into(),
        disk_path: ".vesper-run/attachments/turn-2/1-diagram.png".into(),
        content_type: "image/png".into(),
        size_bytes: 4096,
        sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into(),
        download_url: Some(
            "https://cp.vesper.dev/api/v1/runner-nodes/blobs/e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
                .into(),
        ),
    };

    let spec = assemble_turn_spec(AssembleTurnParams {
        run_id,
        turn_id,
        workspace_id,
        chat_id: Some(chat_id),
        seq: 2,
        harness: "claude".into(),
        model: Some("claude-sonnet-4-6".into()),
        effort: Some("high".into()),
        prompt: "Implement the control plane".into(),
        instructions_markdown: "# Vesper Rules\nFollow workspace conventions.\n".into(),
        system_append: None,
        resume_session_id: Some("sess-42".into()),
        checkpoint_branch: Some("vesper/cp/123".into()),
        public_url: "https://cp.vesper.dev/".into(),
        mcp_token: "vsp_test_scoped_run_token".into(),
        scopes: vec!["chat".into(), "repo:write".into()],
        repo_checkouts: vec![sample_repo()],
        attachment_digests: vec![att.clone()],
        credentials: creds,
        env,
        policy_mode: RunnerPolicyMode::VmAuto,
        timeout_secs: Some(600),
    });

    assert_eq!(spec.run_id, run_id.to_string());
    assert_eq!(spec.turn_id, turn_id.to_string());
    assert_eq!(spec.workspace_id, workspace_id.to_string());
    assert_eq!(spec.chat_id.as_deref(), Some(chat_id.to_string().as_str()));
    assert_eq!(spec.seq, 2);
    assert_eq!(spec.backend, "claude-code");
    assert_eq!(spec.model.as_deref(), Some("claude-sonnet-4-6"));
    assert_eq!(spec.effort.as_deref(), Some("high"));
    assert_eq!(spec.mcp_url.as_deref(), Some("https://cp.vesper.dev/mcp"));
    assert_eq!(spec.mcp_token.as_deref(), Some("vsp_test_scoped_run_token"));
    assert!(spec.hydrate_from_checkpoint);
    assert_eq!(spec.checkpoint_branch.as_deref(), Some("vesper/cp/123"));
    assert_eq!(spec.resume_session_id.as_deref(), Some("sess-42"));
    assert_eq!(spec.attachment_digests, vec![att]);
    assert_eq!(spec.repo_checkouts.len(), 1);
    assert!(
        spec.rules_files
            .iter()
            .any(|r| r.path == ".agents/rules/vesper-01.md"
                && r.content.contains("Follow workspace conventions."))
    );
    assert!(!spec.env.contains_key("SECRETS_KEY"));
    assert!(!spec.env.contains_key("VESPER_SECRETS_KEY"));
    assert!(!spec.credentials.env.contains_key("SECRETS_KEY"));
    assert_eq!(
        spec.env.get("GIT_AUTHOR_NAME").map(String::as_str),
        Some("Liam")
    );
    assert_eq!(
        spec.env.get("GIT_AUTHOR_EMAIL").map(String::as_str),
        Some("liam@vesper.dev")
    );
    let wire = serde_json::to_string(&spec).unwrap();
    assert!(!wire.contains("forbidden-env-leak"));
    assert!(!wire.contains("forbidden-cred-leak"));
}

#[tokio::test]
async fn turn_compiler_mints_vsp_token_and_compiles_from_postgres() {
    let db = match vesper_db::testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return,
        Err(e) => panic!("{e}"),
    };
    vesper_db::seed::run(
        &db.pool,
        &vesper_db::seed::Options::default(),
        vesper_core::auth::hash_password,
    )
    .await
    .unwrap();
    let user = vesper_db::identity::get_local_user(&db.pool)
        .await
        .unwrap()
        .unwrap();
    let agent = crate::agents::store::create_agent(
        &db.pool,
        &crate::agents::store::CreateAgentParams {
            workspace_id: user.workspace_id,
            name: "CompilerAgent".into(),
            handle: "compiler-agent".into(),
            color_index: 0,
            role: "Engineer".into(),
            specialty: "Rust".into(),
            model: "claude-sonnet-4-6".into(),
            status: "idle".into(),
            kind: None,
        },
    )
    .await
    .unwrap();

    let run = qs::create_run(
        &db.pool,
        &qs::CreateRunParams {
            workspace_id: user.workspace_id,
            agent_id: agent.id,
            mode: "managed".into(),
            state: "running".into(),
            resolved_spec: serde_json::json!({
                "harness": "claude-code",
                "model": "claude-sonnet-4-6",
                "instructions": "Compile cleanly.",
                "scopes": [{"scope": "repo:write", "mode": "allowed", "source": "agent"}],
                "mcp_servers": [
                    {"name": "gamedev-mcp", "url": "", "connector": true},
                    {"name": "context7", "url": "https://mcp.context7.com/mcp"}
                ]
            }),
            definition_version_id: None,
            harness: "claude-code".into(),
            model: "claude-sonnet-4-6".into(),
            // Not "workflow": a workflow run's turn compiles only with the
            // workflow step that started it (for its input images).
            purpose: "research".into(),
        },
    )
    .await
    .unwrap()
    .unwrap();

    let turn_id = Uuid::now_v7();
    let reader = MapSecretReader::arc([
        ("SECRETS_KEY", "never-expose-this"),
        ("harness:anthropic", "test-ant-compiled"),
        ("harness:openai", "test-openai-excluded"),
    ]);
    let compiler = TurnCompiler::new(db.pool.clone(), Some(reader), "https://api.vesper.test/");

    let spec = compiler
        .compile(CompileTurnInput {
            run_id: run.id,
            turn_id,
            workspace_id: user.workspace_id,
            agent_id: Some(agent.id),
            chat_id: None,
            dispatched_by_user_id: Some(user.id),
            seq: 1,
            prompt: "Ship Wave 2".into(),
            harness: "claude-code".into(),
            model: Some("claude-sonnet-4-6".into()),
            effort: Some("medium".into()),
            system_append: None,
            resume_session_id: None,
            checkpoint_branch: Some("vesper/checkpoint/abc".into()),
            scopes: Vec::new(),
            policy_mode: RunnerPolicyMode::VmAuto,
            timeout_secs: None,
        })
        .await
        .unwrap();

    assert_eq!(spec.mcp_url.as_deref(), Some("https://api.vesper.test/mcp"));
    // The run's connectors and extra servers reach the node: dropping them
    // here left Node Link harnesses with only Vesper's own MCP server.
    assert_eq!(
        spec.mcp_servers,
        vec![
            McpServerSpec {
                name: "gamedev-mcp".into(),
                connector: true,
                ..McpServerSpec::default()
            },
            McpServerSpec {
                name: "context7".into(),
                url: "https://mcp.context7.com/mcp".into(),
                ..McpServerSpec::default()
            },
        ]
    );
    let minted_tok = spec.mcp_token.as_deref().unwrap();
    assert!(minted_tok.starts_with("vsp_"));

    let mut conn = db.pool.acquire().await.unwrap();
    let caller = crate::agents::tokens::resolve_token(&mut conn, minted_tok)
        .await
        .unwrap();
    assert_eq!(caller.kind, TOKEN_KIND_RUN);
    assert_eq!(caller.run_id, Some(run.id));
    drop(conn);

    assert_eq!(
        spec.credentials
            .env
            .get("ANTHROPIC_API_KEY")
            .map(String::as_str),
        Some("test-ant-compiled")
    );
    assert!(!spec.credentials.env.contains_key("OPENAI_API_KEY"));
    assert!(!spec.credentials.env.contains_key("SECRETS_KEY"));
    assert!(spec.hydrate_from_checkpoint);
    assert!(
        spec.rules_files
            .iter()
            .any(|r| r.path == ".agents/rules/vesper-01.md")
    );

    db.close().await;
}

/// Every generated `.agents/rules/*` file is listed in the exclude file the
/// turn wrapper adds to `.git/info/exclude`, for every harness: a repository
/// that doesn't ignore `.agents/` must not see them as untracked changes.
#[test]
fn build_rules_files_excludes_generated_rules_from_git() {
    for backend in ["claude-code", "codex", "antigravity"] {
        let files = build_rules_files(backend, "## Rules\n\nBe kind.\n");
        let rules: Vec<&str> = files
            .iter()
            .map(|r| r.path.as_str())
            .filter(|p| p.starts_with(".agents/rules/"))
            .collect();
        assert!(
            rules.contains(&PRIMARY_RULES_FILE_PATH),
            "{backend}: {rules:?}"
        );
        let exclude = files
            .iter()
            .find(|r| r.path == SKILLS_EXCLUDE_FILE)
            .unwrap_or_else(|| panic!("{backend}: no exclude file"));
        let listed: Vec<&str> = exclude.content.lines().collect();
        for path in &rules {
            assert!(
                listed.contains(&format!("/{path}").as_str()),
                "{backend}: {path} not excluded in {listed:?}"
            );
        }
        assert_eq!(listed.len(), rules.len(), "{backend}: {listed:?}");
    }
}

/// A chat's skills land where each harness loads them, and the exclude file
/// keeps both the generated rules and the skill directories, each once, so
/// neither shows as untracked changes in the chat's repository.
#[test]
fn add_skill_files_writes_skills_and_merges_the_exclude_file() {
    let skill = |name: &str| Skill {
        name: name.into(),
        description: format!("{name} playbook"),
        body: format!("Do {name}."),
    };
    for (backend, dir) in [
        ("claude-code", ".claude/skills"),
        ("antigravity", ".agents/skills"),
    ] {
        let mut files = build_rules_files(backend, "## Rules\n");
        add_skill_files(&mut files, &[skill("canvas"), skill("learned")], backend);
        // A second pass (a skill written again) keeps one file and one line.
        add_skill_files(&mut files, &[skill("canvas")], backend);
        assert_eq!(
            files
                .iter()
                .filter(|r| r.path == format!("{dir}/canvas/SKILL.md"))
                .count(),
            1,
            "{backend}: canvas written twice"
        );
        let skill_md = files
            .iter()
            .find(|r| r.path == format!("{dir}/learned/SKILL.md"))
            .unwrap_or_else(|| panic!("{backend}: no learned skill in {files:?}"));
        assert!(skill_md.content.contains("Do learned."), "{backend}");
        let exclude: Vec<&str> = files
            .iter()
            .filter(|r| r.path == SKILLS_EXCLUDE_FILE)
            .flat_map(|r| r.content.lines())
            .collect();
        assert_eq!(
            files
                .iter()
                .filter(|r| r.path == SKILLS_EXCLUDE_FILE)
                .count(),
            1,
            "{backend}: one exclude file"
        );
        for want in [
            format!("/{PRIMARY_RULES_FILE_PATH}"),
            format!("/{dir}/canvas/"),
            format!("/{dir}/learned/"),
        ] {
            assert!(
                exclude.contains(&want.as_str()),
                "{backend}: {want} missing from {exclude:?}"
            );
        }
        let mut sorted = exclude.clone();
        sorted.dedup();
        assert_eq!(sorted, exclude, "{backend}: duplicate exclude lines");
    }
    let mut none = build_rules_files("claude-code", "x");
    let before = none.clone();
    add_skill_files(&mut none, &[], "claude-code");
    assert_eq!(none, before, "no skills, no change");
}

#[test]
fn repository_dedupe_key_treats_github_spellings_as_one() {
    let a = repo_dedupe_key("https://github.com/liamphmurphy/vesper.git");
    let b = repo_dedupe_key(" https://github.com/liamphmurphy/Vesper ");
    assert_eq!(a, b);
    assert_eq!(a, repo_dedupe_key("git@github.com:LiamPHMurphy/vesper.git"));
    assert_ne!(a, repo_dedupe_key("https://github.com/liamphmurphy/other"));
    assert_eq!(
        repo_dedupe_key("https://gitlab.com/Org/Repo.git/"),
        repo_dedupe_key("https://gitlab.com/org/repo")
    );
}

#[tokio::test]
async fn missing_attachment_blob_has_no_digest_or_url() {
    let pool = PgPool::connect_lazy("postgres://u:p@127.0.0.1:1/none").expect("lazy pool");
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(blob::Store::with_dir(
        dir.path(),
        vec!["artifacts".to_owned()],
    ));
    store.ensure_buckets().await.expect("buckets");

    let with_store =
        TurnCompiler::new(pool.clone(), None, "https://x.test").with_blobs(store, "artifacts");
    let (sha, size, ct, url) = with_store
        .attachment_source("chat/gone.png", "image/png", 42)
        .await
        .expect("source");
    assert!((sha.is_empty() && url.is_none()), "{sha:?} {url:?}");
    assert_eq!((size, ct.as_str()), (42, "image/png"));

    // No store and a non-digest key: no bogus `/resolve` URL.
    let no_store = TurnCompiler::new(pool, None, "https://x.test");
    let (sha, _, _, url) = no_store
        .attachment_source("chat/gone.png", "image/png", 42)
        .await
        .expect("source");
    assert!(sha.is_empty() && url.is_none());
    let digest = "a".repeat(64);
    let (sha, _, _, url) = no_store
        .attachment_source(&digest, "image/png", 42)
        .await
        .expect("source");
    assert_eq!(sha, digest);
    assert!(url.expect("url").ends_with(&digest));
}

#[tokio::test]
async fn workflow_judge_requires_the_previous_steps_image_even_without_generation() {
    use crate::engine::chat_images::tests::running_chat;
    use crate::engine::test_support::setup;
    use crate::engine::turn_compiler::CompileTurnInput;

    let Some(e) = setup().await else { return };
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    let run = c.run.id;
    sqlx::query("UPDATE runs SET purpose = 'workflow' WHERE id = $1")
        .bind(run)
        .execute(&e.pool)
        .await
        .unwrap();
    let graph = serde_json::json!({
        "nodes": [{"id":"gen","type":"agent","title":"Generate"},{"id":"judge","type":"agent","title":"Judge"}],
        "edges": [{"from":"gen","to":"judge"}]
    });
    let workflow: Uuid = sqlx::query_scalar(
        "INSERT INTO workflow_runs (workspace_id,user_id,chat_id,name,version,graph,input)
         VALUES ($1,$2,$3,'Art',1,$4,'go') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat)
    .bind(graph)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    let step: Uuid = sqlx::query_scalar(
        "INSERT INTO workflow_steps (run_id,node_id,attempt,state,output)
         VALUES ($1,'gen',1,'done','made one') RETURNING id",
    )
    .bind(workflow)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workflow_steps (run_id,node_id,attempt,state,agent_run_id)
                 VALUES ($1,'judge',1,'running',$2)",
    )
    .bind(workflow)
    .bind(run)
    .execute(&e.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO workflow_step_images (step_id,run_id,filename,content_type,size_bytes,blob_key)
                 VALUES ($1,$2,'source.png','image/png',5,'gen/key')")
        .bind(step).bind(workflow).execute(&e.pool).await.unwrap();

    let input = CompileTurnInput::from_run_and_turn(&c.run, &turn, Some(chat));
    let compiler = TurnCompiler::new(e.pool.clone(), None, "https://x.test");
    assert!(compiler.compile(input.clone()).await.is_err());
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(blob::Store::with_dir(dir.path(), vec!["artifacts".into()]));
    store.ensure_buckets().await.unwrap();
    let compiler = compiler.with_blobs(store.clone(), "artifacts");
    assert!(compiler.compile(input.clone()).await.is_err());
    // A small declared length cannot bypass the bound on actual bytes.
    let large = vec![0u8; MAX_CHAT_ATTACHMENT_BYTES as usize + 1];
    store
        .put(
            "artifacts",
            "gen/key",
            &large[..],
            large.len() as u64,
            "image/png",
        )
        .await
        .unwrap();
    assert!(compiler.compile(input.clone()).await.is_err());
    let hash = store
        .put_returning_sha256("artifacts", "gen/key", &b"photo"[..], 5, "image/png")
        .await
        .unwrap();
    let spec = compiler.compile(input.clone()).await.unwrap();
    assert_eq!(spec.attachment_digests.len(), 1);
    let image = &spec.attachment_digests[0];
    assert_eq!(image.disk_path, ".vesper-run/workflow-images/1.png");
    assert_eq!(image.content_type, "image/png");
    assert_eq!(image.sha256, hash);
    assert!(image.download_url.as_ref().unwrap().ends_with(&hash));
    assert!(
        !spec
            .rules_files
            .iter()
            .any(|f| f.path == ".vesper-run/outbox/.keep")
    );

    sqlx::query(r#"UPDATE runs SET resolved_spec = jsonb_set(resolved_spec, '{harness_options}', '{"image_generation":"true"}') WHERE id = $1"#)
        .bind(run).execute(&e.pool).await.unwrap();
    let spec = compiler.compile(input).await.unwrap();
    assert!(
        spec.rules_files
            .iter()
            .any(|f| f.path == ".vesper-run/outbox/.keep" && f.content.is_empty())
    );
    e.finish().await;
}

#[test]
fn assemble_turn_spec_skips_system_append_fallback_when_harness_loads_workspace_rules() {
    let instructions = "<!-- vesper:start (generated for this run; edits are replaced) -->\n# Vesper chat\nRules body\n<!-- vesper:end -->\n";
    for harness in vesper_harness::agentdef::HARNESSES {
        let loads_rules = vesper_harness::registry::for_name(harness)
            .unwrap()
            .capabilities()
            .loads_workspace_rules;
        let spec = assemble_turn_spec(AssembleTurnParams {
            run_id: Uuid::now_v7(),
            turn_id: Uuid::now_v7(),
            workspace_id: Uuid::now_v7(),
            chat_id: Some(Uuid::now_v7()),
            seq: 2,
            harness: harness.to_string(),
            model: None,
            effort: None,
            prompt: "Short follow-up question".into(),
            instructions_markdown: instructions.into(),
            system_append: None,
            resume_session_id: Some("sess-1".into()),
            checkpoint_branch: None,
            public_url: "https://cp.vesper.dev".into(),
            mcp_token: "vsp_tok".into(),
            scopes: vec!["chat".into()],
            repo_checkouts: Vec::new(),
            attachment_digests: Vec::new(),
            credentials: PreparedCredentialBundle::default(),
            env: BTreeMap::new(),
            policy_mode: RunnerPolicyMode::VmAuto,
            timeout_secs: None,
        });
        if loads_rules {
            assert!(
                spec.system_append.is_none(),
                "{harness}: must not duplicate instructions_markdown into system_append"
            );
        } else {
            assert_eq!(
                spec.system_append.as_deref(),
                Some(instructions),
                "{harness}: must fall back system_append to instructions_markdown"
            );
        }
        // Explicit per-turn system_append (e.g. subagent role brief) is preserved everywhere.
        let explicit = assemble_turn_spec(AssembleTurnParams {
            run_id: Uuid::now_v7(),
            turn_id: Uuid::now_v7(),
            workspace_id: Uuid::now_v7(),
            chat_id: None,
            seq: 1,
            harness: harness.to_string(),
            model: None,
            effort: None,
            prompt: "Do a quick search".into(),
            instructions_markdown: instructions.into(),
            system_append: Some("Role: Explorer".into()),
            resume_session_id: None,
            checkpoint_branch: None,
            public_url: "https://cp.vesper.dev".into(),
            mcp_token: "vsp_tok".into(),
            scopes: vec!["chat".into()],
            repo_checkouts: Vec::new(),
            attachment_digests: Vec::new(),
            credentials: PreparedCredentialBundle::default(),
            env: BTreeMap::new(),
            policy_mode: RunnerPolicyMode::VmAuto,
            timeout_secs: None,
        });
        assert_eq!(
            explicit.system_append.as_deref(),
            Some("Role: Explorer"),
            "{harness}: explicit system_append must be preserved"
        );
    }
}

#[tokio::test]
async fn node_failover_clears_session_and_renders_cold_handoff_across_all_harnesses() {
    use crate::engine::chat_images::tests::running_chat;
    use crate::engine::test_support::setup;
    use crate::engine::turn_compiler::CompileTurnInput;
    use crate::store::chat::{AppendChatMessageParams, append_chat_message};
    use crate::store::runs as qruns;

    let Some(e) = setup().await else { return };

    for harness in vesper_harness::agentdef::HARNESSES {
        let (c, turn1, chat) = running_chat(&e, harness).await;
        let run_id = c.run.id;
        sqlx::query(
            "UPDATE runs SET harness_session_id = 'sess-node-a', assigned_node_id = 'node-b' WHERE id = $1",
        )
        .bind(run_id)
        .execute(&e.pool)
        .await
        .unwrap();
        sqlx::query("UPDATE run_turns SET status = 'done', ended_at = now() WHERE id = $1")
            .bind(turn1.id)
            .execute(&e.pool)
            .await
            .unwrap();
        append_chat_message(
            &e.pool,
            &AppendChatMessageParams {
                session_id: chat,
                run_id: Some(run_id),
                run_turn_id: Some(turn1.id),
                role: "assistant".into(),
                body_md: format!("turn-1-marker-{harness}"),
                harness: Some(harness.to_string()),
                context_refs: serde_json::json!([]),
                citations: serde_json::json!([]),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let turn2 = qruns::start_turn(&e.pool, run_id, "comment", "follow up on node-b", None)
            .await
            .unwrap()
            .unwrap();
        append_chat_message(
            &e.pool,
            &AppendChatMessageParams {
                session_id: chat,
                run_id: Some(run_id),
                run_turn_id: Some(turn2.id),
                role: "user".into(),
                body_md: "follow up on node-b".into(),
                harness: Some(harness.to_string()),
                context_refs: serde_json::json!([]),
                citations: serde_json::json!([]),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let saved_run = qruns::get_run(&e.pool, run_id, e.ws)
            .await
            .unwrap()
            .unwrap();

        // Both non-instant (`vesper serve`) and instant (`vesper app`) modes
        // must drop the old node's session ID and prepend the cold handoff.
        for instant in [false, true] {
            let mut input = CompileTurnInput::from_run_and_turn(&saved_run, &turn2, Some(chat));
            input.node_changed = true;
            let spec = TurnCompiler::new(e.pool.clone(), None, "https://cp.vesper.dev")
                .with_instant_chat(instant)
                .compile(input)
                .await
                .unwrap();
            assert!(
                spec.resume_session_id.is_none(),
                "{harness} (instant={instant}): leaked old node's resume_session_id"
            );
            assert!(
                spec.warm_prompt.is_none(),
                "{harness} (instant={instant}): failover turn cannot reuse warm_prompt"
            );
            assert!(
                spec.prompt.contains(
                    "This chat resumed in a new session. Prior messages are context only."
                ) && spec.prompt.contains(&format!("turn-1-marker-{harness}")),
                "{harness} (instant={instant}): missing cold handoff in prompt: {}",
                spec.prompt
            );
        }

        // For harnesses with `restores_session == false` (`local`), even a
        // same-node non-instant turn (`node_changed = false`) must carry the
        // cold handoff because each one-shot invocation starts stateless.
        let restores = vesper_harness::registry::for_name(harness)
            .unwrap()
            .capabilities()
            .restores_session;
        let same_node_in = CompileTurnInput::from_run_and_turn(&saved_run, &turn2, Some(chat));
        let same_node_spec = TurnCompiler::new(e.pool.clone(), None, "https://cp.vesper.dev")
            .with_instant_chat(false)
            .compile(same_node_in)
            .await
            .unwrap();
        if !restores {
            assert!(
                same_node_spec
                    .prompt
                    .contains(&format!("turn-1-marker-{harness}")),
                "{harness}: stateless one-shot turn must include prior chat history"
            );
            assert!(same_node_spec.warm_prompt.is_none());
        } else {
            assert_eq!(
                same_node_spec.resume_session_id.as_deref(),
                Some("sess-node-a"),
                "{harness}: same-node turn must preserve resume_session_id"
            );
        }
    }

    e.finish().await;
}

#[tokio::test]
async fn node_failover_clears_session_for_automatic_followups_and_non_chat_runs() {
    use crate::engine::chat_images::tests::{running_chat, running_space_chat};
    use crate::engine::test_support::setup;
    use crate::engine::turn_compiler::CompileTurnInput;
    use crate::runs::pr_gates::TRIGGER_PR_GATE_REMEDIATION;
    use crate::store::chat::{AppendChatMessageParams, append_chat_message};
    use crate::store::runs as qruns;

    let Some(e) = setup().await else { return };

    // 1. Automatic chat follow-up (`pr_gate_remediation`, no user chat_messages
    //    row tied to `turn2`) failing over to another node.
    let (c, turn1, chat) = running_chat(&e, "claude-code").await;
    let run_id = c.run.id;
    sqlx::query("UPDATE runs SET harness_session_id = 'sess-before-gate' WHERE id = $1")
        .bind(run_id)
        .execute(&e.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE run_turns SET status = 'done', ended_at = now() WHERE id = $1")
        .bind(turn1.id)
        .execute(&e.pool)
        .await
        .unwrap();
    append_chat_message(
        &e.pool,
        &AppendChatMessageParams {
            session_id: chat,
            run_id: Some(run_id),
            run_turn_id: Some(turn1.id),
            role: "assistant".into(),
            body_md: "opened-draft-branch-feat-x".into(),
            harness: Some("claude-code".into()),
            context_refs: serde_json::json!([]),
            citations: serde_json::json!([]),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let rem_turn = qruns::start_turn(
        &e.pool,
        run_id,
        TRIGGER_PR_GATE_REMEDIATION,
        "Fix the failing clippy lint gate.",
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let saved_run = qruns::get_run(&e.pool, run_id, e.ws)
        .await
        .unwrap()
        .unwrap();
    let mut rem_input = CompileTurnInput::from_run_and_turn(&saved_run, &rem_turn, Some(chat));
    rem_input.node_changed = true;
    let (rem_spec, _) = TurnCompiler::new(e.pool.clone(), None, "https://cp.vesper.dev")
        .with_instant_chat(true)
        .compile_for_dispatch(rem_input, &saved_run, &rem_turn)
        .await
        .unwrap();
    assert!(rem_spec.resume_session_id.is_none());
    assert!(rem_spec.prompt.contains("opened-draft-branch-feat-x"));
    assert!(
        rem_spec
            .prompt
            .contains("Fix the failing clippy lint gate.")
    );

    // 2. Non-chat run (`purpose = 'research'`) failing over across nodes must
    //    never leak `resume_session_id`.
    let (nc, nt1, _) = running_chat(&e, "codex").await;
    sqlx::query(
        "UPDATE runs SET purpose = 'research', harness_session_id = 'sess-research-a' WHERE id = $1",
    )
    .bind(nc.run.id)
    .execute(&e.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE run_turns SET status = 'done', ended_at = now() WHERE id = $1")
        .bind(nt1.id)
        .execute(&e.pool)
        .await
        .unwrap();
    let nt2 = qruns::start_turn(&e.pool, nc.run.id, "approval", "step 2", None)
        .await
        .unwrap()
        .unwrap();
    let nc_run = qruns::get_run(&e.pool, nc.run.id, e.ws)
        .await
        .unwrap()
        .unwrap();
    let mut nc_input = CompileTurnInput {
        chat_id: None,
        node_changed: true,
        ..CompileTurnInput::from_run_and_turn(&nc_run, &nt2, None)
    };
    nc_input.chat_id = None;
    let nc_spec = TurnCompiler::new(e.pool.clone(), None, "https://cp.vesper.dev")
        .compile(nc_input)
        .await
        .unwrap();
    assert!(nc_spec.resume_session_id.is_none());

    // 3. Initial writable-repo chat turn mints a hidden checkpoint ref without
    //    setting `hydrate_from_checkpoint = true`.
    let (rc, rt1, rchat) = running_space_chat(&e, "claude-code").await;
    sqlx::query(
        "INSERT INTO chat_repositories (chat_id, repo_url, directory) \
         VALUES ($1, 'https://github.com/acme/vesper.git', '.')",
    )
    .bind(rchat)
    .execute(&e.pool)
    .await
    .unwrap();
    let repo_spec = TurnCompiler::new(e.pool.clone(), None, "https://cp.vesper.dev")
        .compile(CompileTurnInput::from_run_and_turn(
            &rc.run,
            &rt1,
            Some(rchat),
        ))
        .await
        .unwrap();
    assert!(
        !repo_spec.hydrate_from_checkpoint,
        "turn 1 without a prior checkpoint must not try to hydrate"
    );
    assert!(
        repo_spec
            .checkpoint_branch
            .as_deref()
            .is_some_and(|b| b.starts_with("refs/vesper/checkpoints/chat/")),
        "turn 1 with a writable repo must mint a hidden checkpoint ref, got {:?}",
        repo_spec.checkpoint_branch
    );

    e.finish().await;
}

/// A goal verifier on another harness with its model cleared must run on that
/// harness's default model, not inherit the worker run's model (a Gemini model
/// handed to `claude --model` exits at once with no verdict).
#[tokio::test]
async fn goal_verifier_with_empty_model_does_not_inherit_run_model() {
    use crate::engine::chat_images::tests::running_chat;
    use crate::engine::test_support::setup;
    use crate::engine::turn_compiler::CompileTurnInput;
    use crate::runs::goals::TRIGGER_GOAL_VERIFIER;
    use crate::store::goals::{CreateGoalRunParams, GoalRunShape, create_goal_run};
    use crate::store::runs as qruns;

    let Some(e) = setup().await else { return };
    for (verifier_model, want) in [("", None), ("  ", None), ("sonnet-5.5", Some("sonnet-5.5"))] {
        let (c, turn1, chat) = running_chat(&e, "antigravity").await;
        let run_id = c.run.id;
        sqlx::query(
            "UPDATE runs SET model = 'gemini-helium', \
             resolved_spec = jsonb_set(resolved_spec, '{model}', '\"gemini-helium\"') \
             WHERE id = $1",
        )
        .bind(run_id)
        .execute(&e.pool)
        .await
        .unwrap();
        sqlx::query("UPDATE run_turns SET status = 'done', ended_at = now() WHERE id = $1")
            .bind(turn1.id)
            .execute(&e.pool)
            .await
            .unwrap();
        create_goal_run(
            &e.pool,
            &CreateGoalRunParams {
                workspace_id: e.ws,
                chat_id: chat,
                status: "verifying",
                title: "Fix the verifier",
                original_prompt: "Make the verifier pass",
                worker_persona_id: None,
                verifier_persona_id: None,
                verifier_harness: "claude-code",
                verifier_model,
                verifier_effort: "",
                criteria_json: &serde_json::json!([]),
                protected_paths: &[],
                max_iterations: 3,
                max_tokens: 10_000,
                max_spend_usd: 2.0,
                max_wall_clock_sec: 600,
                stall_threshold: 2,
                auto_continue_sec: 0,
                start_commit_sha: "",
                shape: GoalRunShape::default(),
            },
        )
        .await
        .unwrap();
        let verifier_turn =
            qruns::start_turn(&e.pool, run_id, TRIGGER_GOAL_VERIFIER, "Verify.", None)
                .await
                .unwrap()
                .unwrap();
        let run = qruns::get_run(&e.pool, run_id, e.ws)
            .await
            .unwrap()
            .unwrap();
        let input = CompileTurnInput::from_run_and_turn(&run, &verifier_turn, Some(chat));
        let (spec, _) = TurnCompiler::new(e.pool.clone(), None, "https://cp.vesper.dev")
            .compile_for_dispatch(input, &run, &verifier_turn)
            .await
            .unwrap();
        assert_eq!(
            spec.backend, "claude-code",
            "verifier_model {verifier_model:?}"
        );
        assert_eq!(
            spec.model.as_deref(),
            want,
            "verifier_model {verifier_model:?} must not inherit the run's model"
        );
    }
    e.finish().await;
}

#[test]
fn unsaved_work_note_names_the_failure_only_when_there_is_one() {
    assert_eq!(unsaved_work_note(None), None);
    assert_eq!(unsaved_work_note(Some("  ")), None);
    let note = unsaved_work_note(Some("checkpoint not saved: exit 128: denied")).unwrap();
    assert!(note.contains("## Unsaved work"));
    assert!(note.contains("(checkpoint not saved: exit 128: denied)"));
    let long = "x".repeat(2_000);
    assert!(unsaved_work_note(Some(&long)).unwrap().len() < 800);
}

/// An aside reads the checkout its parent chat's live run works in when its
/// harness has file tools of its own; Local (Vesper MCP only), a parent with
/// no run, a finished run and an ordinary chat get no parent workspace.
#[tokio::test]
async fn an_aside_turn_names_its_parents_live_run_workspace() {
    use crate::engine::chat_images::tests::running_chat;
    use crate::engine::test_support::setup;
    use crate::engine::turn_compiler::CompileTurnInput;
    use crate::store::runs as qruns;

    let Some(e) = setup().await else { return };
    let (c, _turn, parent_chat) = running_chat(&e, "claude-code").await;
    let parent_run = c.run.id;
    let aside = e
        .runs
        .start_chat_aside(e.ws, e.me, parent_chat, "what are you doing?", None)
        .await
        .unwrap();
    let aside_run = aside.current_run_id.expect("aside run");
    sqlx::query("UPDATE runs SET harness = 'claude-code' WHERE id = $1")
        .bind(aside_run)
        .execute(&e.pool)
        .await
        .unwrap();
    let run = qruns::get_run(&e.pool, aside_run, e.ws)
        .await
        .unwrap()
        .unwrap();
    let turn_id: Uuid =
        sqlx::query_scalar("SELECT id FROM run_turns WHERE run_id = $1 ORDER BY seq DESC LIMIT 1")
            .bind(aside_run)
            .fetch_one(&e.pool)
            .await
            .unwrap();
    let turn = qr::lock_turn(&e.pool, turn_id).await.unwrap().unwrap();
    let compiler = TurnCompiler::new(e.pool.clone(), None, "https://cp.vesper.dev");
    let spec = compiler
        .compile(CompileTurnInput::from_run_and_turn(
            &run,
            &turn,
            Some(aside.id),
        ))
        .await
        .unwrap();
    assert_eq!(
        spec.parent_workspace_run_id.as_deref(),
        Some(parent_run.to_string().as_str())
    );

    let aside_chat = qc::get_chat_session(&e.pool, aside.id, e.ws)
        .await
        .unwrap()
        .unwrap();
    let parent_of = |harness: &'static str| {
        let compiler = &compiler;
        let aside_chat = &aside_chat;
        async move {
            compiler
                .aside_parent_workspace_run(aside_chat, aside_run, harness)
                .await
                .unwrap()
        }
    };
    for harness in vesper_harness::agentdef::HARNESSES {
        let want = vesper_harness::agentdef::caps_of(harness)
            .native_file_tools
            .then_some(parent_run);
        assert_eq!(parent_of(harness).await, want, "{harness}");
    }
    assert_eq!(parent_of("local").await, None, "Local keeps the snapshot");

    // An ordinary chat has no parent.
    let parent = qc::get_chat_session(&e.pool, parent_chat, e.ws)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        compiler
            .aside_parent_workspace_run(&parent, parent_run, "claude-code")
            .await
            .unwrap(),
        None
    );
    // A finished parent run, or none at all, has no workspace to lend.
    sqlx::query("UPDATE runs SET state = 'completed' WHERE id = $1")
        .bind(parent_run)
        .execute(&e.pool)
        .await
        .unwrap();
    assert_eq!(parent_of("claude-code").await, None);
    sqlx::query("UPDATE runs SET state = 'running' WHERE id = $1")
        .bind(parent_run)
        .execute(&e.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE chat_sessions SET current_run_id = NULL WHERE id = $1")
        .bind(parent_chat)
        .execute(&e.pool)
        .await
        .unwrap();
    assert_eq!(parent_of("claude-code").await, None);

    e.finish().await;
}

#[tokio::test]
async fn live_selection_reuses_run_grant_across_effort_and_model_changes() {
    use crate::engine::chat_images::tests::running_chat;
    use crate::engine::test_support::setup;
    use crate::engine::turn_compiler::CompileTurnInput;
    use crate::store::runs as qruns;

    let Some(e) = setup().await else { return };

    for harness in vesper_harness::agentdef::HARNESSES {
        let caps = vesper_harness::registry::for_name(harness)
            .unwrap()
            .capabilities();
        if !caps.persistent_sessions || !caps.live_selection {
            continue;
        }
        let (c, turn1, chat) = running_chat(&e, harness).await;
        let run_id = c.run.id;
        sqlx::query(
            "UPDATE runs SET harness_session_id = 'sess-warm', assigned_node_id = 'node-a' WHERE id = $1",
        )
        .bind(run_id)
        .execute(&e.pool)
        .await
        .unwrap();
        let saved_run = qruns::get_run(&e.pool, run_id, e.ws)
            .await
            .unwrap()
            .unwrap();
        let compiler = TurnCompiler::new(e.pool.clone(), None, "https://cp.vesper.dev")
            .with_instant_chat(true);

        let mut in1 = CompileTurnInput::from_run_and_turn(&saved_run, &turn1, Some(chat));
        in1.model = Some("model-a".into());
        in1.effort = Some("high".into());
        let spec1 = compiler.compile(in1).await.unwrap();
        assert!(
            spec1.instant_chat,
            "{harness}: turn 1 should be instant_chat"
        );
        let tok1 = spec1.mcp_token.clone().expect("turn 1 mcp_token");

        sqlx::query("UPDATE run_turns SET status = 'done', ended_at = now() WHERE id = $1")
            .bind(turn1.id)
            .execute(&e.pool)
            .await
            .unwrap();
        let turn2 = qruns::start_turn(&e.pool, run_id, "comment", "follow up", Some("low"))
            .await
            .unwrap()
            .unwrap();
        let mut in2 = CompileTurnInput::from_run_and_turn(&saved_run, &turn2, Some(chat));
        in2.model = Some("model-b".into());
        in2.effort = Some("low".into());
        let spec2 = compiler.compile(in2).await.unwrap();
        assert_eq!(
            spec2.mcp_token.as_deref(),
            Some(tok1.as_str()),
            "{harness}: live_selection effort/model change must reuse run_grant token"
        );

        sqlx::query("UPDATE run_turns SET status = 'done', ended_at = now() WHERE id = $1")
            .bind(turn2.id)
            .execute(&e.pool)
            .await
            .unwrap();
        let turn3 = qruns::start_turn(&e.pool, run_id, "comment", "default effort", None)
            .await
            .unwrap()
            .unwrap();
        let mut in3 = CompileTurnInput::from_run_and_turn(&saved_run, &turn3, Some(chat));
        in3.model = Some("model-b".into());
        in3.effort = None;
        let spec3 = compiler.compile(in3).await.unwrap();
        assert_ne!(
            spec3.mcp_token.as_deref(),
            Some(tok1.as_str()),
            "{harness}: switching from set effort to unset must mint a new token"
        );
    }

    e.finish().await;
}

#[tokio::test]
async fn turn_1_with_target_node_id_enables_instant_chat_and_reuses_grant_on_turn_2() {
    use crate::engine::chat_images::tests::running_chat;
    use crate::engine::test_support::setup;
    use crate::engine::turn_compiler::CompileTurnInput;
    use crate::store::runs as qruns;

    let Some(e) = setup().await else { return };

    for harness in vesper_harness::agentdef::HARNESSES {
        if !vesper_harness::registry::for_name(harness)
            .unwrap()
            .capabilities()
            .persistent_sessions
        {
            continue;
        }
        let (c, turn1, chat) = running_chat(&e, harness).await;
        let run_id = c.run.id;
        // Fresh non-prepared runs have assigned_node_id = NULL until accept_node_lease.
        sqlx::query("UPDATE runs SET assigned_node_id = NULL WHERE id = $1")
            .bind(run_id)
            .execute(&e.pool)
            .await
            .unwrap();
        let unassigned_run = qruns::get_run(&e.pool, run_id, e.ws)
            .await
            .unwrap()
            .unwrap();
        assert!(unassigned_run.assigned_node_id.is_none());

        let compiler = TurnCompiler::new(e.pool.clone(), None, "https://cp.vesper.dev")
            .with_instant_chat(true);

        // Without target_node_id, an unassigned run still stays one-shot.
        let no_target = compiler
            .compile(CompileTurnInput::from_run_and_turn(
                &unassigned_run,
                &turn1,
                Some(chat),
            ))
            .await
            .unwrap();
        assert!(
            !no_target.instant_chat,
            "{harness}: unassigned turn without target_node_id must not be instant_chat"
        );

        // With dispatcher's claimed target_node_id, Turn 1 opens a warm session.
        let mut t1_in = CompileTurnInput::from_run_and_turn(&unassigned_run, &turn1, Some(chat));
        t1_in.target_node_id = Some("node-a".into());
        t1_in.effort = Some("high".into());
        let spec1 = compiler.compile(t1_in).await.unwrap();
        assert!(
            spec1.instant_chat,
            "{harness}: Turn 1 with target_node_id must enable instant_chat"
        );
        let tok1 = spec1.mcp_token.clone().expect("turn 1 mcp_token");

        // If Turn 1 is recompiled for a different node before acceptance, it must
        // mint a new token rather than transfer the grant between nodes.
        let mut other_in = CompileTurnInput::from_run_and_turn(&unassigned_run, &turn1, Some(chat));
        other_in.target_node_id = Some("node-b".into());
        other_in.effort = Some("high".into());
        let other_spec = compiler.compile(other_in).await.unwrap();
        assert_ne!(
            other_spec.mcp_token.as_deref(),
            Some(tok1.as_str()),
            "{harness}: different target node must not reuse turn 1 token"
        );

        // Re-seed node-a's Turn 1 grant, then accept lease and compile Turn 2 on node-a.
        let mut t1_again = CompileTurnInput::from_run_and_turn(&unassigned_run, &turn1, Some(chat));
        t1_again.target_node_id = Some("node-a".into());
        t1_again.effort = Some("high".into());
        let tok1_a = compiler
            .compile(t1_again)
            .await
            .unwrap()
            .mcp_token
            .expect("turn 1 node-a token");

        sqlx::query(
            "UPDATE runs SET assigned_node_id = 'node-a', harness_session_id = 'sess-1' WHERE id = $1",
        )
        .bind(run_id)
        .execute(&e.pool)
        .await
        .unwrap();
        sqlx::query("UPDATE run_turns SET status = 'done', ended_at = now() WHERE id = $1")
            .bind(turn1.id)
            .execute(&e.pool)
            .await
            .unwrap();
        let turn2 = qruns::start_turn(&e.pool, run_id, "comment", "turn 2", Some("low"))
            .await
            .unwrap()
            .unwrap();
        let assigned_run = qruns::get_run(&e.pool, run_id, e.ws)
            .await
            .unwrap()
            .unwrap();
        let mut t2_in = CompileTurnInput::from_run_and_turn(&assigned_run, &turn2, Some(chat));
        t2_in.target_node_id = Some("node-a".into());
        t2_in.effort = Some("low".into());
        let spec2 = compiler.compile(t2_in).await.unwrap();
        assert!(spec2.instant_chat);
        assert_eq!(
            spec2.mcp_token.as_deref(),
            Some(tok1_a.as_str()),
            "{harness}: Turn 2 on same node must reuse Turn 1 grant"
        );
    }

    e.finish().await;
}
