//! Port of `sheet_pages_test.go`.

use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;

use super::pages::{PageQuery, query_pages};
use super::queries::{get_artifact, list_notes};
use super::test_support::Env;
use super::test_support::setup;

async fn workbook(e: &Env, title: &str, description: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO sheet_workbooks (workspace_id, user_id, title, description, sheets_json)
VALUES ($1, $2, $3, $4, '[{\"id\":\"sheet-1\",\"name\":\"Sheet1\",\"cells\":{}}]'::jsonb)
RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(title)
    .bind(description)
    .fetch_one(e.pool())
    .await
    .expect("workbook")
}

/// Go `GetSheetPage`: id, path and title of a workbook's page.
async fn sheet_page(
    e: &Env,
    wb: Uuid,
    viewer: Option<Uuid>,
) -> Option<(Uuid, Option<String>, String)> {
    sqlx::query_as(
        "SELECT ar.id, ar.path, ar.title FROM artifacts ar
WHERE ar.sheet_workbook_id = $1 AND ar.workspace_id = $2 AND artifact_visible(ar.audience, ar.owner_user_id, $3::uuid)",
    )
    .bind(wb)
    .bind(e.ws)
    .bind(viewer)
    .fetch_optional(e.pool())
    .await
    .expect("sheet page")
}

#[tokio::test]
async fn sheet_workbooks_are_private_pages_in_sheets_folder() {
    let Some(e) = setup().await else { return };
    let first = workbook(&e, "Q4/Q1 budget", "Quarterly cashflow").await;
    let again = workbook(&e, "Q4/Q1 budget", "Second scenario").await;
    for (wb, path, desc) in [
        // A slash in the title can't make folders.
        (first, "Sheets/Q4-Q1 budget", "Quarterly cashflow"),
        // The same title again gets the next free path.
        (again, "Sheets/Q4-Q1 budget (2)", "Second scenario"),
    ] {
        let (id, p, _) = sheet_page(&e, wb, Some(e.me)).await.expect(path);
        assert_eq!(p.as_deref(), Some(path));
        let mut c = e.pool().acquire().await.expect("conn");
        let a = get_artifact(&mut c, e.ws, id, Some(e.me))
            .await
            .expect("get")
            .expect("artifact");
        assert!(
            a.audience == "private"
                && a.owner_user_id == Some(e.me)
                && a.current_version_id.is_some(),
            "{path}: audience {}, owner {:?}, version {:?}",
            a.audience,
            a.owner_user_id,
            a.current_version_id
        );
        assert_eq!(a.summary, desc, "{path}: summary");
        assert_eq!(a.sheet_workbook_id, Some(wb), "{path}: sheet_workbook_id");
    }
    // Private: another viewer cannot see the sheet page.
    assert!(
        sheet_page(&e, first, Some(Uuid::new_v4())).await.is_none(),
        "another viewer found the sheet's page"
    );
    // ListNotes surfaces the sheet_workbook_id so the Knowledge tree renders sheet kind.
    let mut c = e.pool().acquire().await.expect("conn");
    let rows = list_notes(&mut c, e.ws, Some(e.me), false, None)
        .await
        .expect("notes");
    assert!(
        rows.iter()
            .any(|r| r.path.as_deref() == Some("Sheets/Q4-Q1 budget")
                && r.sheet_workbook_id == Some(first)),
        "ListNotes did not return Sheets/Q4-Q1 budget with sheet_workbook_id {first}"
    );
}

#[tokio::test]
async fn renaming_and_deleting_sheet_pages_stays_in_sync() {
    let Some(e) = setup().await else { return };
    let wb = workbook(&e, "Draft model", "Initial notes").await;
    let (pid, _, _) = sheet_page(&e, wb, Some(e.me)).await.expect("page");

    // Move the page into another folder, then rename the workbook: title and
    // summary follow, path stays.
    sqlx::query("UPDATE artifacts SET path = 'Finance/Draft model' WHERE id = $1")
        .bind(pid)
        .execute(e.pool())
        .await
        .expect("move");
    sqlx::query("UPDATE sheet_workbooks SET title = 'Q4 forecast', description = 'Updated forecast' WHERE id = $1")
        .bind(wb)
        .execute(e.pool())
        .await
        .expect("retitle workbook");
    let (_, path, title) = sheet_page(&e, wb, Some(e.me)).await.expect("page");
    assert!(
        title == "Q4 forecast" && path.as_deref() == Some("Finance/Draft model"),
        "after workbook update: {title:?} at {path:?}"
    );
    let mut c = e.pool().acquire().await.expect("conn");
    let a = get_artifact(&mut c, e.ws, pid, Some(e.me))
        .await
        .expect("get")
        .expect("artifact");
    assert_eq!(a.summary, "Updated forecast");
    drop(c);

    // Retitling the page in Knowledge retitles the workbook.
    sqlx::query("UPDATE artifacts SET title = 'FY26 forecast' WHERE id = $1")
        .bind(pid)
        .execute(e.pool())
        .await
        .expect("retitle page");
    let wb_title: String = sqlx::query_scalar("SELECT title FROM sheet_workbooks WHERE id = $1")
        .bind(wb)
        .fetch_one(e.pool())
        .await
        .expect("title");
    assert_eq!(wb_title, "FY26 forecast");

    // Ensuring a page twice stays idempotent.
    sqlx::query("SELECT ensure_sheet_page($1)")
        .bind(wb)
        .execute(e.pool())
        .await
        .expect("ensure");
    let pages: i64 =
        sqlx::query_scalar("SELECT count(*) FROM artifacts WHERE sheet_workbook_id = $1")
            .bind(wb)
            .fetch_one(e.pool())
            .await
            .expect("count");
    assert_eq!(pages, 1);

    // Deleting the page in Knowledge deletes the workbook.
    e.svc
        .delete_page_as_user(e.ws, e.me, pid)
        .await
        .expect("delete page");
    let workbooks: i64 = sqlx::query_scalar("SELECT count(*) FROM sheet_workbooks WHERE id = $1")
        .bind(wb)
        .fetch_one(e.pool())
        .await
        .expect("count");
    assert_eq!(workbooks, 0, "workbook outlived its page");

    // Deleting a workbook directly cascades and removes its Knowledge page.
    let wb2 = workbook(&e, "Scratch", "").await;
    assert!(sheet_page(&e, wb2, Some(e.me)).await.is_some());
    sqlx::query("DELETE FROM sheet_workbooks WHERE id = $1")
        .bind(wb2)
        .execute(e.pool())
        .await
        .expect("delete workbook");
    assert!(
        sheet_page(&e, wb2, Some(e.me)).await.is_none(),
        "Knowledge page outlived deleted workbook"
    );
}

#[tokio::test]
async fn knowledge_queries_narrow_to_sheet_kind_and_count_pending_proposals() {
    let Some(e) = setup().await else { return };
    let wb = workbook(&e, "Runway model", "18 month plan").await;
    let note = e
        .save("Product/Onboarding brief", "Calm first five minutes.")
        .await;
    // Stage one pending proposal on the workbook to verify Knowledge surfaces it.
    sqlx::query(
        "INSERT INTO sheet_proposals (workspace_id, workbook_id, user_id, summary, ops_json, status, base_version)
VALUES ($1, $2, $3, 'Update rent', '[]'::jsonb, 'pending', 1)",
    )
    .bind(e.ws)
    .bind(wb)
    .bind(e.me)
    .execute(e.pool())
    .await
    .expect("proposal");
    let note_path = note.note.path.clone().expect("path");
    let mut c = e.pool().acquire().await.expect("conn");
    for (kind, want) in [
        ("sheet", "Sheets/Runway model"),
        ("document", note_path.as_str()),
    ] {
        let table = pageview::person(
            e.me,
            query_pages(
                &mut c,
                e.ws,
                PageQuery {
                    kind: kind.into(),
                    limit: 50,
                    ..PageQuery::default()
                },
            ),
        )
        .await
        .expect("query");
        let mut found = false;
        for r in &table.rows {
            assert_eq!(r.kind, kind, "kind={kind} returned {} ({})", r.path, r.kind);
            if r.path == want {
                found = true;
                if kind == "sheet" {
                    assert_eq!(
                        r.sheet_workbook_id,
                        Some(wb),
                        "sheet row missing sheet_workbook_id"
                    );
                    assert_eq!(r.pending, 1, "sheet row pending");
                }
            }
        }
        assert!(found, "kind={kind} left out {want}");
    }
    let err = pageview::person(
        e.me,
        query_pages(
            &mut c,
            e.ws,
            PageQuery {
                kind: "spreadsheet".into(),
                ..PageQuery::default()
            },
        ),
    )
    .await;
    assert!(
        matches!(&err, Err(AppError::Invalid { field, .. }) if field == "kind"),
        "an unknown kind should be refused as invalid, got {err:?}"
    );
}
