//! Production adapters for the workflow action nodes' effect seams: reminders
//! and calendar proposals, mail drafts, sheet appends, Custom App SQL and
//! `http_webhook`.
//!
//! Each adapter calls the same service function the matching MCP tool or HTTP
//! route calls, so approval gating is unchanged: a calendar proposal stays
//! pending and a mail draft stays `pending_approval` until the person decides.
//! None of those services take causation, so [`EffectCausation`] is accepted
//! to satisfy the seam and logged on the writes it can't carry.

use std::time::Duration;

use futures_util::future::BoxFuture;
use uuid::Uuid;
use vesper_comms::calendar::{
    CreateProposalInput as ProposalInput, CreateReminderInput as ReminderInput,
    Service as CalendarService,
};
use vesper_comms::mail::compose::DraftInput as MailDraftInput;
use vesper_comms::mail::service::Service as MailService;
use vesper_core::error::AppError;
use vesper_core::httpclient::{SafeClientOptions, SafeHttpError, safe_client};
use vesper_customapps::customapps::service::Service as CustomAppsService;
use vesper_knowledge::sheets::{
    ListWorkbooksFilter, MutateWorkbookInput, Service as SheetsService, SheetOp as KnowledgeOp,
};
use vesper_runner::runs::workflow_actions::{
    CreateProposalInput, CreateReminderInput, CreatedItem, CustomAppSqlResult, DraftInput,
    EffectCausation, SheetOp, WebhookResponse, WebhookSender, WorkflowCalendar, WorkflowCustomApps,
    WorkflowMail, WorkflowSheet, WorkflowSheets, WorkflowWorkbook,
};

/// The most of a webhook response read; the engine keeps far less.
const WEBHOOK_BODY_LIMIT: usize = 64 * 1024;
/// The step's own 15 s limit applies first; this is a backstop.
const WEBHOOK_TIMEOUT: Duration = Duration::from_secs(20);

fn note_causation(effect: &str, c: &EffectCausation) {
    tracing::debug!(
        effect,
        depth = c.depth,
        origin_run_id = %c.origin_run_id,
        untrusted = c.untrusted,
        "workflow action effect"
    );
}

/// Reminders and calendar proposals.
pub struct CalendarEffects(pub CalendarService);

impl WorkflowCalendar for CalendarEffects {
    fn create_reminder<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        causation: &'a EffectCausation,
        input: CreateReminderInput,
    ) -> BoxFuture<'a, Result<CreatedItem, AppError>> {
        Box::pin(async move {
            note_causation("create_reminder", causation);
            let rem = self
                .0
                .create_reminder(
                    ws,
                    user,
                    ReminderInput {
                        title: input.title,
                        notes: input.notes,
                        list_name: input.list_name,
                        due_at: input.due_at,
                        priority: i32::try_from(input.priority).unwrap_or_default(),
                        ..Default::default()
                    },
                )
                .await?;
            Ok(CreatedItem {
                id: rem.id,
                title: rem.title,
            })
        })
    }

    fn create_proposal<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        causation: &'a EffectCausation,
        input: CreateProposalInput,
    ) -> BoxFuture<'a, Result<Uuid, AppError>> {
        Box::pin(async move {
            note_causation("create_proposal", causation);
            let prop = self
                .0
                .create_proposal(
                    ws,
                    user,
                    ProposalInput {
                        session_id: input.session_id,
                        persona_id: None,
                        kind: input.kind,
                        payload: Some(input.payload),
                        reason: input.reason,
                    },
                )
                .await?;
            Ok(prop.id)
        })
    }
}

/// Approval-gated mail drafts.
pub struct MailEffects(pub MailService);

impl WorkflowMail for MailEffects {
    fn propose_draft<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        causation: &'a EffectCausation,
        input: DraftInput,
    ) -> BoxFuture<'a, Result<CreatedItem, AppError>> {
        Box::pin(async move {
            note_causation("propose_draft", causation);
            let draft = self
                .0
                .propose_draft(
                    ws,
                    user,
                    MailDraftInput {
                        session_id: input.session_id,
                        persona_id: None,
                        to: input.to,
                        cc: input.cc,
                        subject: input.subject,
                        body_text: input.body_text,
                        reason: input.reason,
                        ..Default::default()
                    },
                )
                .await?;
            Ok(CreatedItem {
                id: draft.id,
                title: draft.subject,
            })
        })
    }
}

/// Workbook reads and `set_cell` appends, with the workbook's own optimistic
/// concurrency (`base_version`).
pub struct SheetsEffects(pub SheetsService);

impl WorkflowSheets for SheetsEffects {
    fn list_workbooks<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
    ) -> BoxFuture<'a, Result<Vec<(Uuid, String)>, AppError>> {
        Box::pin(async move {
            let list = self
                .0
                .list_workbooks(
                    ws,
                    user,
                    &ListWorkbooksFilter {
                        limit: 200,
                        ..Default::default()
                    },
                )
                .await?;
            Ok(list.into_iter().map(|w| (w.id, w.title)).collect())
        })
    }

    fn get_workbook<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> BoxFuture<'a, Result<WorkflowWorkbook, AppError>> {
        Box::pin(async move {
            let wb = self.0.get_workbook(ws, user, id).await?.workbook;
            Ok(WorkflowWorkbook {
                title: wb.title,
                version: i64::from(wb.version),
                sheets: wb
                    .sheets
                    .into_iter()
                    .map(|s| WorkflowSheet {
                        name: s.name,
                        cell_refs: s.cells.into_keys().collect(),
                    })
                    .collect(),
            })
        })
    }

    fn mutate_workbook<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        causation: &'a EffectCausation,
        id: Uuid,
        base_version: i64,
        ops: Vec<SheetOp>,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            note_causation("mutate_workbook", causation);
            let base_version = i32::try_from(base_version)
                .map_err(|_| AppError::invalid("base_version", "is out of range"))?;
            self.0
                .mutate_workbook(
                    ws,
                    user,
                    id,
                    MutateWorkbookInput {
                        base_version,
                        ops: ops
                            .into_iter()
                            .map(|o| KnowledgeOp {
                                op: o.op,
                                sheet: o.sheet,
                                cell: o.cell,
                                raw: o.raw,
                                ..Default::default()
                            })
                            .collect(),
                    },
                )
                .await?;
            Ok(())
        })
    }
}

/// Custom App SQL, through the same read-only/read-write classifier the
/// `custom_app_sql` tool uses.
pub struct CustomAppEffects(pub CustomAppsService);

impl WorkflowCustomApps for CustomAppEffects {
    fn query_sql<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        causation: &'a EffectCausation,
        slug: &'a str,
        sql: &'a str,
    ) -> BoxFuture<'a, Result<CustomAppSqlResult, AppError>> {
        Box::pin(async move {
            note_causation("custom_app_sql", causation);
            let res = self.0.query_sql(ws, user, slug, sql, &[]).await?;
            let changes = res.changes;
            Ok(CustomAppSqlResult {
                changes,
                json: serde_json::to_value(res).map_err(AppError::internal)?,
            })
        })
    }
}

/// `http_webhook` over the SSRF-safe client: every resolved address is
/// checked at dial time and the connection uses those addresses, so a name
/// can't be re-resolved to a private one; redirects are returned, never
/// followed; no proxy.
pub struct Webhooks {
    client: vesper_core::httpclient::SafeClient,
}

impl Webhooks {
    pub fn new() -> Result<Self, SafeHttpError> {
        Self::with_options(SafeClientOptions::default())
    }

    fn with_options(opts: SafeClientOptions) -> Result<Self, SafeHttpError> {
        let client = safe_client(SafeClientOptions {
            max_redirects: 0,
            timeout: Some(WEBHOOK_TIMEOUT),
            ..opts
        })?;
        Ok(Self { client })
    }
}

impl WebhookSender for Webhooks {
    fn send<'a>(
        &'a self,
        method: &'a str,
        url: &'a str,
        content_type: &'a str,
        user_agent: &'a str,
        body: String,
    ) -> BoxFuture<'a, Result<WebhookResponse, String>> {
        Box::pin(async move {
            let method = reqwest::Method::from_bytes(method.as_bytes())
                .map_err(|e| format!("invalid method: {e}"))?;
            let url = reqwest::Url::parse(url).map_err(|e| format!("invalid URL: {e}"))?;
            if !matches!(url.scheme(), "http" | "https") {
                return Err(format!("unsupported scheme {:?}", url.scheme()));
            }
            let mut req = reqwest::Request::new(method.clone(), url);
            let headers = req.headers_mut();
            if !content_type.is_empty() {
                headers.insert(
                    reqwest::header::CONTENT_TYPE,
                    content_type
                        .parse()
                        .map_err(|_| "invalid content type".to_owned())?,
                );
            }
            if !user_agent.is_empty() {
                headers.insert(
                    reqwest::header::USER_AGENT,
                    user_agent
                        .parse()
                        .map_err(|_| "invalid user agent".to_owned())?,
                );
            }
            if method != reqwest::Method::GET && method != reqwest::Method::HEAD {
                *req.body_mut() = Some(body.into());
            }
            let mut resp = self.client.execute(req).await.map_err(|e| e.to_string())?;
            let status = resp.status().as_u16();
            let mut out = Vec::new();
            while out.len() < WEBHOOK_BODY_LIMIT {
                match resp.chunk().await {
                    Ok(Some(chunk)) => {
                        let room = WEBHOOK_BODY_LIMIT - out.len();
                        out.extend_from_slice(&chunk[..chunk.len().min(room)]);
                    }
                    Ok(None) => break,
                    Err(e) => return Err(format!("reading the response: {e}")),
                }
            }
            Ok(WebhookResponse { status, body: out })
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use vesper_core::httpclient::Lookup;
    use vesper_db::testdb;

    use super::*;

    fn causation() -> EffectCausation {
        EffectCausation {
            depth: 1,
            origin_run_id: Uuid::new_v4(),
            untrusted: false,
        }
    }

    async fn seeded() -> (testdb::TestDb, Uuid, Uuid) {
        let db = testdb::new().await.expect("test database");
        vesper_db::seed::run(
            &db.pool,
            &vesper_db::seed::Options::default(),
            vesper_core::auth::hash_password,
        )
        .await
        .expect("seed");
        let (ws,): (Uuid,) = sqlx::query_as("SELECT id FROM workspaces LIMIT 1")
            .fetch_one(&db.pool)
            .await
            .expect("workspace");
        let me = vesper_db::identity::get_local_user(&db.pool)
            .await
            .expect("local user")
            .expect("seeded user");
        (db, ws, me.id)
    }

    #[tokio::test]
    async fn workflow_effects_calendar_creates_reminder_and_pending_proposal() {
        let (db, ws, user) = seeded().await;
        let cal = CalendarEffects(CalendarService::new(
            db.pool.clone(),
            vesper_db::secrets::Service::new(db.pool.clone(), None),
        ));
        let c = causation();
        let item = cal
            .create_reminder(
                ws,
                user,
                &c,
                CreateReminderInput {
                    list_name: "Decisions".into(),
                    title: "Water plants".into(),
                    notes: "n".into(),
                    due_at: None,
                    priority: 5,
                },
            )
            .await
            .expect("reminder");
        let (title, list, prio): (String, String, i32) =
            sqlx::query_as("SELECT title, list_name, priority FROM reminders WHERE id = $1")
                .bind(item.id)
                .fetch_one(&db.pool)
                .await
                .expect("reminder row");
        assert_eq!(
            (title.as_str(), list.as_str(), prio),
            ("Water plants", "Decisions", 5)
        );

        let id = cal
            .create_proposal(
                ws,
                user,
                &c,
                CreateProposalInput {
                    session_id: None,
                    kind: "create_event".into(),
                    payload: serde_json::json!({"title": "Standup"}),
                    reason: "because".into(),
                },
            )
            .await
            .expect("proposal");
        let (status, kind): (String, String) =
            sqlx::query_as("SELECT status, kind FROM calendar_proposals WHERE id = $1")
                .bind(id)
                .fetch_one(&db.pool)
                .await
                .expect("proposal row");
        assert_eq!(
            (status.as_str(), kind.as_str()),
            ("pending", "create_event")
        );

        let bad = cal
            .create_proposal(
                ws,
                user,
                &c,
                CreateProposalInput {
                    session_id: None,
                    kind: "bogus".into(),
                    payload: serde_json::json!({}),
                    reason: String::new(),
                },
            )
            .await;
        assert!(matches!(bad, Err(AppError::Invalid { .. })));
        db.close().await;
    }

    #[tokio::test]
    async fn workflow_effects_mail_stages_pending_approval_draft() {
        let (db, ws, user) = seeded().await;
        let mail = MailEffects(MailService::new(db.pool.clone(), None));
        let item = mail
            .propose_draft(
                ws,
                user,
                &causation(),
                DraftInput {
                    session_id: None,
                    to: vec!["a@example.com".into()],
                    cc: vec![],
                    subject: "Hello".into(),
                    body_text: "Body".into(),
                    reason: "why".into(),
                },
            )
            .await
            .expect("draft");
        assert_eq!(item.title, "Hello");
        let (status, body): (String, String) =
            sqlx::query_as("SELECT status, body_text FROM mail_drafts WHERE id = $1")
                .bind(item.id)
                .fetch_one(&db.pool)
                .await
                .expect("draft row");
        assert_eq!(
            (status.as_str(), body.as_str()),
            ("pending_approval", "Body")
        );
        db.close().await;
    }

    #[tokio::test]
    async fn workflow_effects_sheets_set_cell_respects_base_version() {
        use vesper_knowledge::sheets::CreateWorkbookInput;
        let (db, ws, user) = seeded().await;
        let svc = SheetsService::new(db.pool.clone());
        let created = svc
            .create_workbook(
                ws,
                user,
                CreateWorkbookInput {
                    title: "Budget".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("workbook");
        let sheets = SheetsEffects(svc);
        let listed = sheets.list_workbooks(ws, user).await.expect("list");
        assert_eq!(listed, vec![(created.workbook.id, "Budget".to_owned())]);

        let wb = sheets
            .get_workbook(ws, user, created.workbook.id)
            .await
            .expect("get");
        let sheet = wb.sheets[0].name.clone();
        let op = || SheetOp {
            op: "set_cell".into(),
            sheet: sheet.clone(),
            cell: "B2".into(),
            raw: "42".into(),
        };
        sheets
            .mutate_workbook(
                ws,
                user,
                &causation(),
                created.workbook.id,
                wb.version,
                vec![op()],
            )
            .await
            .expect("mutate");
        let after = sheets
            .get_workbook(ws, user, created.workbook.id)
            .await
            .expect("get after");
        assert!(after.sheets[0].cell_refs.contains(&"B2".to_owned()));
        assert!(after.version > wb.version);

        // A stale base_version is refused, not silently merged.
        let stale = sheets
            .mutate_workbook(
                ws,
                user,
                &causation(),
                created.workbook.id,
                wb.version,
                vec![op()],
            )
            .await;
        assert!(matches!(stale, Err(AppError::Conflict { .. })), "{stale:?}");
        db.close().await;
    }

    #[tokio::test]
    async fn workflow_effects_custom_app_sql_runs_against_the_app() {
        use vesper_customapps::customapps::service::CreateInput;
        let (db, ws, user) = seeded().await;
        let svc = CustomAppsService::new(db.pool.clone());
        svc.create(
            ws,
            user,
            CreateInput {
                slug: "notes-app".into(),
                name: "Notes".into(),
                template: "blank".into(),
                ..Default::default()
            },
        )
        .await
        .expect("app");
        let apps = CustomAppEffects(svc);
        let c = causation();
        apps.query_sql(ws, user, &c, "notes-app", "CREATE TABLE t (n INTEGER)")
            .await
            .expect("create table");
        let ins = apps
            .query_sql(ws, user, &c, "notes-app", "INSERT INTO t (n) VALUES (7)")
            .await
            .expect("insert");
        assert_eq!(ins.changes, 1);
        let sel = apps
            .query_sql(ws, user, &c, "notes-app", "SELECT n FROM t")
            .await
            .expect("select");
        assert_eq!(sel.json["rows"][0]["n"], 7, "{}", sel.json);
        let missing = apps.query_sql(ws, user, &c, "nope", "SELECT 1").await;
        assert!(missing.is_err());
        db.close().await;
    }

    async fn serve(response: String) -> (u16, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&hits);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                seen.fetch_add(1, Ordering::SeqCst);
                let response = response.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = sock.read(&mut buf).await;
                    let _ = sock.write_all(response.as_bytes()).await;
                });
            }
        });
        (port, hits)
    }

    async fn send(hooks: &Webhooks, url: &str) -> Result<WebhookResponse, String> {
        hooks
            .send("POST", url, "application/json", "vesper-test", "{}".into())
            .await
    }

    #[tokio::test]
    async fn webhook_refuses_private_loopback_and_link_local_destinations() {
        let hooks = Webhooks::new().expect("client");
        let (port, hits) = serve("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n".into()).await;
        for url in [
            format!("http://127.0.0.1:{port}/"),
            "http://10.1.2.3/".to_owned(),
            "http://169.254.169.254/latest/meta-data".to_owned(),
            "http://[::1]/".to_owned(),
        ] {
            let err = send(&hooks, &url).await.expect_err(&url);
            assert!(err.contains("private address"), "{url}: {err}");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 0, "nothing was dialed");
    }

    #[tokio::test]
    async fn webhook_does_not_follow_redirects_and_caps_the_body() {
        // Allow loopback only so the test server is reachable; the redirect
        // policy and body cap are the same code path.
        let hooks = Webhooks::with_options(SafeClientOptions {
            allow_local: true,
            ..Default::default()
        })
        .expect("client");
        let (target_port, target_hits) =
            serve("HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok".into())
                .await;
        let (port, _) = serve(format!(
            "HTTP/1.1 302 Found\r\nlocation: http://127.0.0.1:{target_port}/\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
        ))
        .await;
        let resp = send(&hooks, &format!("http://127.0.0.1:{port}/"))
            .await
            .expect("redirect is returned");
        assert_eq!(resp.status, 302);
        assert_eq!(target_hits.load(Ordering::SeqCst), 0, "redirect followed");

        let big = "x".repeat(WEBHOOK_BODY_LIMIT * 2);
        let (port, _) = serve(format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{big}",
            big.len()
        ))
        .await;
        let resp = send(&hooks, &format!("http://127.0.0.1:{port}/"))
            .await
            .expect("big body");
        assert_eq!((resp.status, resp.body.len()), (200, WEBHOOK_BODY_LIMIT));
    }

    #[tokio::test]
    async fn webhook_pins_the_connection_to_the_checked_address() {
        // A name that resolves to loopback (what `localhost` does on a real
        // host; injected so the test doesn't depend on /etc/hosts) is refused
        // at dial time even though the URL isn't an IP literal.
        let lookup: Lookup =
            Arc::new(|_| Box::pin(async { Ok(vec!["127.0.0.1".parse().expect("ip")]) }));
        let hooks = Webhooks::with_options(SafeClientOptions {
            lookup: Some(lookup),
            ..Default::default()
        })
        .expect("client");
        let err = send(&hooks, "http://localhost/x")
            .await
            .expect_err("refused");
        assert!(err.contains("private address"), "{err}");
    }
}
