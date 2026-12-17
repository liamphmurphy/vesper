use super::*;
use vesper_runner::personas::service::{NewInput, Owner, Service};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_delivers_then_clears_inline_chat_references() {
    let specs = Arc::new(Mutex::new(Vec::new()));
    let recorder = RecordingTurnExecutor {
        context_per_turn: 0,
        specs: specs.clone(),
    };
    let Some(spine) = Spine::start_with_executor(Some(Arc::new(recorder))).await else {
        return;
    };
    let personas = Service {
        pool: spine.pool.clone(),
    };
    let artist = personas
        .create(
            Owner {
                workspace_id: spine.workspace_id,
                user_id: spine.user_id,
            },
            &NewInput {
                name: "Artist".into(),
                images: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let chat = spine
        .runs
        .start_chat(
            spine.workspace_id,
            spine.user_id,
            ChatInput {
                title: "Reference inputs".into(),
                harness: "codex".into(),
                persona_id: Some(artist.id),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .id;
    let hash = spine
        .blobs
        .put_returning_sha256("artifacts", "ref/photo", &b"photo"[..], 5, "image/png")
        .await
        .unwrap();
    sqlx::query("INSERT INTO library_items (workspace_id,user_id,kind,title,filename,content_type,size_bytes,blob_key,reference)
                 VALUES ($1,$2,'image','Private','private.png','image/png',5,'ref/photo','self')")
        .bind(spine.workspace_id).bind(spine.user_id).execute(&spine.pool).await.unwrap();
    spine.post(chat, "draw me").await;
    let run = spine.run_id(chat).await;
    spine.settled_turn(run, 1).await;
    sqlx::query("UPDATE library_items SET reference = NULL WHERE blob_key = 'ref/photo'")
        .execute(&spine.pool)
        .await
        .unwrap();
    spine.post(chat, "again").await;
    spine.settled_turn(run, 2).await;
    spine.stop().await;

    let turns = specs.lock().unwrap();
    let path = ".vesper-run/references/person.png";
    let first = &turns[0];
    assert!(first.prompt.contains(&format!("{path} shows the person")));
    assert!(
        first
            .rules_files
            .iter()
            .any(|f| f.path == ".vesper-run/outbox/.keep" && f.content.is_empty())
    );
    assert!(!first.rules_files.iter().any(|f| f.path == path));
    let photo = first
        .attachment_digests
        .iter()
        .find(|a| a.disk_path == path)
        .unwrap();
    assert_eq!(photo.sha256, hash);
    assert_eq!(photo.content_type, "application/octet-stream");
    assert!(!turns[1].prompt.contains(path));
    assert!(turns[1].attachment_digests.is_empty());
    assert_eq!(
        turns[1]
            .rules_files
            .iter()
            .filter(|f| f.path.starts_with(".vesper-run/references/") && f.content.is_empty())
            .count(),
        8
    );
    assert!(turns[1].rules_files.iter().any(|f| f.path == path));
}
