//! Tests for the Universal Context Fabric.

use std::sync::Arc;

use serde_json::json;
use uuid::Uuid;

use super::super::test_support::setup;
use super::super::*;

/// Port of `TestUniversalContextFabricIndexingRecallPrivacyAndRelated`.
#[tokio::test]
async fn universal_context_fabric_indexing_recall_privacy_and_related() {
    let Some(fx) = setup().await else { return };
    let (ws, me) = (fx.ws, fx.me);
    let pool = fx.pool();

    // 1. Seed a Space, a Knowledge Page, a Recording, a Mail Log, a Calendar
    // Event, a Reader Annotation, and a Sheet Workbook all around
    // "Kubernetes telemetry".
    let space_id: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_spaces (workspace_id, user_id, name, color, instructions)
         VALUES ($1, $2, 'Platform Ops', 'blue', 'Kubernetes telemetry, Prometheus alerts, and production observability')
         RETURNING id",
    )
    .bind(ws)
    .bind(me)
    .fetch_one(pool)
    .await
    .expect("space");

    let page = fx
        .page(
            me,
            "Private/Kubernetes Telemetry",
            "Kubernetes Telemetry Runbook",
            "Use OpenTelemetry collectors and Prometheus cardinality limits for Kubernetes clusters.",
            "private",
        )
        .await;

    let segs = json!([{"start_ms": 65000, "speaker": "Liam", "text": "Kubernetes telemetry collector dropped spans during Prometheus scrape spike"}]);
    let rec_id: Uuid = sqlx::query_scalar(
        "INSERT INTO meeting_recordings (workspace_id, user_id, title, source_kind, status, duration_ms, transcript_text, segments_json, summary_md, started_at)
         VALUES ($1, $2, 'Observability Architecture Sync', 'meeting', 'ready', 1800000, 'Kubernetes telemetry collector dropped spans', $3, 'Agreed to cap Prometheus label cardinality', now())
         RETURNING id",
    )
    .bind(ws)
    .bind(me)
    .bind(&segs)
    .fetch_one(pool)
    .await
    .expect("recording");

    let mail_acct: Uuid = sqlx::query_scalar(
        "INSERT INTO mail_accounts (workspace_id, user_id, email, imap_host, imap_port, password_nonce, password_ciphertext)
         VALUES ($1, $2, 'liam@example.com', 'imap.example.com', 993, '\\x00', '\\x00')
         RETURNING id",
    )
    .bind(ws)
    .bind(me)
    .fetch_one(pool)
    .await
    .expect("mail account");
    let mail_log: Uuid = sqlx::query_scalar(
        "INSERT INTO mail_triage_log (account_id, uid_validity, imap_uid, from_email, from_name, subject, source_folder, action, target_folder, tier, reason)
         VALUES ($1, 1, 42, 'alerts@datadog.test', 'Monitoring Bot', 'Kubernetes telemetry cardinality warning', 'INBOX', 'keep', 'Alerts', 'rule', 'High-cardinality Prometheus metric spike')
         RETURNING id",
    )
    .bind(mail_acct)
    .fetch_one(pool)
    .await
    .expect("mail log");

    let cal_id: Uuid = sqlx::query_scalar(
        "INSERT INTO calendar_events (workspace_id, user_id, calendar_name, title, notes, location, start_at, end_at, status, attendees_json)
         VALUES ($1, $2, 'Engineering', 'Kubernetes Telemetry Review', 'Walk through OpenTelemetry collector sizing', 'Zoom', now() + interval '1 hour', now() + interval '2 hour', 'confirmed', '[{\"name\":\"Julia\",\"email\":\"julia@example.com\"}]'::jsonb)
         RETURNING id",
    )
    .bind(ws)
    .bind(me)
    .fetch_one(pool)
    .await
    .expect("calendar event");

    sqlx::query(
        "INSERT INTO reader_annotations (workspace_id, user_id, source_kind, source_id, source_title, quote, note, locator)
         VALUES ($1, $2, 'pdf', 'otel-book', 'OpenTelemetry Handbook', 'Keep Prometheus label cardinality bounded on Kubernetes nodes', 'Critical for cluster stability', '{\"page\":42}'::jsonb)",
    )
    .bind(ws)
    .bind(me)
    .execute(pool)
    .await
    .expect("annotation");

    let sheets = json!([{"name": "Cluster Costs", "rows": [["Service", "Telemetry Cost"], ["Kubernetes Collector", "$420"]]}]);
    sqlx::query(
        "INSERT INTO sheet_workbooks (workspace_id, user_id, title, description, sheets_json)
         VALUES ($1, $2, 'Observability Budget', 'Monthly Kubernetes telemetry and Prometheus spend', $3)",
    )
    .bind(ws)
    .bind(me)
    .bind(&sheets)
    .execute(pool)
    .await
    .expect("sheet");

    let sem = Service::new(pool.clone(), Some(Arc::new(LocalConceptEmbedder)));
    let stats = sem.index_workspace(ws, 0).await.expect("IndexWorkspace");
    assert!(
        stats.embedded >= 6,
        "expected at least 6 embedded docs across fabric sources, got {}",
        stats.embedded
    );

    // Status reports counts for all the new kinds.
    let st = sem.status(ws).await.expect("Status");
    for k in [
        KIND_PAGE,
        KIND_RECORDING,
        KIND_MAIL,
        KIND_CALENDAR,
        KIND_ANNOTATION,
        KIND_SHEET,
    ] {
        assert!(
            st.docs.get(k).copied().unwrap_or(0) >= 1,
            "expected indexed doc count >= 1 for kind {k:?}, got {:?}",
            st.docs
        );
    }

    // SearchWorkspace returns all the new source kinds.
    let matches = sem
        .search_workspace(WorkspaceSearchQuery {
            workspace_id: ws,
            user_id: me,
            query: "Kubernetes telemetry Prometheus".into(),
            limit: 20,
            ..WorkspaceSearchQuery::default()
        })
        .await
        .expect("SearchWorkspace");
    for k in [
        KIND_RECORDING,
        KIND_MAIL,
        KIND_CALENDAR,
        KIND_ANNOTATION,
        KIND_SHEET,
    ] {
        assert!(
            matches.iter().any(|m| m.kind == k),
            "expected SearchWorkspace to include kind {k:?}; got {matches:?}"
        );
    }

    // Space-anchored and Calendar-anchored Related Context surface cross-app neighbors.
    let space_related = sem
        .related(RelatedQuery {
            workspace_id: ws,
            user_id: me,
            kind: KIND_SPACE.into(),
            source_id: space_id,
            limit: 10,
            ..RelatedQuery::default()
        })
        .await
        .expect("Related(space)");
    assert!(
        !space_related.is_empty(),
        "expected Related(space) to find matching cross-app context"
    );
    let cal_related = sem
        .related(RelatedQuery {
            workspace_id: ws,
            user_id: me,
            kind: KIND_CALENDAR.into(),
            source_id: cal_id,
            limit: 10,
            ..RelatedQuery::default()
        })
        .await
        .expect("Related(calendar)");
    assert!(
        !cal_related.is_empty(),
        "expected Related(calendar) to find matching recordings/pages/mail"
    );

    // Per-source recall privacy settings: mail local_only, sheets disabled,
    // the page folder "Private" excluded.
    sem.upsert_source_setting(
        ws,
        me,
        SourceSettingInput {
            source_kind: KIND_MAIL.into(),
            enabled: true,
            local_only: true,
            excluded_folders: Vec::new(),
        },
    )
    .await
    .expect("UpsertSourceSetting(mail)");
    sem.upsert_source_setting(
        ws,
        me,
        SourceSettingInput {
            source_kind: KIND_SHEET.into(),
            enabled: false,
            ..SourceSettingInput::default()
        },
    )
    .await
    .expect("UpsertSourceSetting(sheet)");
    let page_setting = sem
        .upsert_source_setting(
            ws,
            me,
            SourceSettingInput {
                source_kind: KIND_PAGE.into(),
                enabled: true,
                local_only: false,
                excluded_folders: vec![" /Private/ ".into(), "private".into(), String::new()],
            },
        )
        .await
        .expect("UpsertSourceSetting(page)");
    assert_eq!(page_setting.excluded_folders, vec!["Private".to_owned()]);
    assert!(
        sem.upsert_source_setting(
            ws,
            me,
            SourceSettingInput {
                source_kind: "bogus".into(),
                ..SourceSettingInput::default()
            }
        )
        .await
        .is_err()
    );
    let views = sem
        .list_source_settings(ws, me)
        .await
        .expect("ListSourceSettings");
    assert_eq!(views.len(), 9);
    let mail_view = views
        .iter()
        .find(|v| v.source_kind == KIND_MAIL)
        .expect("mail view");
    assert!(
        mail_view.local_only && mail_view.enabled && mail_view.docs >= 1,
        "{mail_view:?}"
    );
    assert!(
        !views
            .iter()
            .find(|v| v.source_kind == KIND_SHEET)
            .expect("sheet view")
            .enabled
    );

    // A cloud-model turn MUST NOT recall mail (local_only), sheets
    // (disabled), or the page inside the excluded folder Private/.
    let cloud = sem
        .recall_for_turn(RecallQuery {
            workspace_id: ws,
            user_id: me,
            prompt:
                "Summarize Kubernetes telemetry Prometheus cardinality warning and collector budget"
                    .into(),
            is_local_model: false,
            max_items: 12,
            ..RecallQuery::default()
        })
        .await
        .expect("RecallForTurn(cloud)");
    for it in &cloud.items {
        assert_ne!(
            it.kind, KIND_MAIL,
            "cloud turn must NOT recall local_only mail item: {it:?}"
        );
        assert_ne!(
            it.kind, KIND_SHEET,
            "cloud turn must NOT recall disabled sheet item: {it:?}"
        );
        assert!(
            !(it.kind == KIND_PAGE && it.id == page.to_string()),
            "cloud turn must NOT recall page inside excluded folder Private/: {it:?}"
        );
    }

    // A local-model turn MAY recall local_only mail, and the prompt MUST tag
    // it untrusted.
    let local = sem
        .recall_for_turn(RecallQuery {
            workspace_id: ws,
            user_id: me,
            prompt: "Kubernetes telemetry cardinality warning Prometheus metric spike".into(),
            kinds: vec![KIND_MAIL.into()],
            is_local_model: true,
            max_items: 6,
            ..RecallQuery::default()
        })
        .await
        .expect("RecallForTurn(local)");
    assert!(
        local
            .items
            .first()
            .is_some_and(|i| i.id == mail_log.to_string()),
        "expected local turn to recall mail {mail_log}, got {:?}",
        local.items
    );
    assert!(
        local.items[0].untrusted,
        "expected recalled mail item to be flagged untrusted"
    );
    let prompt_xml = format_auto_rag_prompt(&local);
    assert!(
        prompt_xml.contains("[mail, untrusted]"),
        "expected FormatAutoRAGPrompt to mark mail untrusted, got:\n{prompt_xml}"
    );

    // Recording text carries timestamped transcript lines.
    let entries = sem.workspace_entries(ws).await.expect("entries");
    let rec = entries
        .iter()
        .find(|e| e.source_id == rec_id)
        .expect("recording chunk");
    assert!(
        rec.path.contains("30m"),
        "recording meta should carry its duration: {:?}",
        rec.path
    );
    assert!(
        valid_source_kind(KIND_SHEET)
            && valid_related_anchor_kind(KIND_SPACE)
            && !valid_related_anchor_kind("x")
    );
}
