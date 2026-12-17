//! Service tests, including coverage for queries such as filters, reminders and
//! saved places.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, TimeZone, Utc};
use serde_json::json;
use vesper_core::error::AppError;

use super::testenv::{new_env, spawn_server};
use super::*;

fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, h, min, 0).unwrap()
}

fn input(title: &str, start: DateTime<Utc>, end: DateTime<Utc>) -> CreateEventInput {
    CreateEventInput {
        title: title.to_owned(),
        start_at: Some(start),
        end_at: Some(end),
        ..CreateEventInput::default()
    }
}

#[tokio::test]
async fn sources_and_caldav_sync() {
    let Some(e) = new_env().await else { return };
    let seen: Arc<Mutex<Option<(String, String)>>> = Arc::default();
    let log = Arc::clone(&seen);
    let base = spawn_server(move |req| {
        *log.lock().unwrap() = req.basic_auth();
        (
            207,
            r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
  <D:response>
    <D:propstat>
      <D:prop>
        <C:calendar-data>BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:icloud-ev-1
DTSTART:20261215T150000Z
DTEND:20261215T160000Z
SUMMARY:iCloud Synced Meeting
END:VEVENT
BEGIN:VTODO
UID:icloud-todo-1
SUMMARY:Buy Coffee
PRIORITY:3
END:VTODO
END:VCALENDAR</C:calendar-data>
      </D:prop>
    </D:propstat>
  </D:response>
</D:multistatus>"#
                .to_owned(),
        )
    })
    .await;

    let src = e
        .svc
        .upsert_source(
            e.ws,
            e.user,
            UpsertSourceInput {
                kind: "caldav".into(),
                name: "iCloud Work".into(),
                caldav_url: format!("{base}/calendars/work/"),
                username: "user@icloud.com".into(),
                password: "secret-app-pw".into(),
                color: "#10B981".into(),
                ..UpsertSourceInput::default()
            },
        )
        .await
        .expect("upsert_source");
    assert!(src.has_password);
    assert_eq!(src.color, "#10B981");

    // Update name without re-supplying password; stored password must be preserved.
    let updated = e
        .svc
        .upsert_source(
            e.ws,
            e.user,
            UpsertSourceInput {
                id: Some(src.id),
                kind: "caldav".into(),
                name: "iCloud Work Renamed".into(),
                caldav_url: src.caldav_url.clone(),
                username: src.username.clone(),
                ..UpsertSourceInput::default()
            },
        )
        .await
        .expect("upsert_source update");
    assert_eq!(updated.name, "iCloud Work Renamed");
    assert!(updated.has_password);
    assert_eq!(e.svc.list_sources(e.ws, e.user).await.unwrap().len(), 1);

    let res = e
        .svc
        .sync_caldav_source(e.ws, e.user, src.id, None, None)
        .await
        .expect("sync");
    assert_eq!(
        *seen.lock().unwrap(),
        Some(("user@icloud.com".to_owned(), "secret-app-pw".to_owned()))
    );
    assert_eq!((res.events_upserted, res.reminders_upserted), (1, 1));

    // Re-sync is idempotent.
    e.svc
        .sync_caldav_source(e.ws, e.user, src.id, None, None)
        .await
        .expect("second sync");
    let events = e
        .svc
        .list_events(e.ws, e.user, EventFilter::default())
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].title, "iCloud Synced Meeting");
    let listed = e.svc.list_sources(e.ws, e.user).await.unwrap();
    assert!(listed[0].last_synced_at.is_some());
    assert_eq!(listed[0].last_error, "");

    // Deleting source cascades synced events.
    e.svc
        .delete_source(e.ws, e.user, src.id)
        .await
        .expect("delete_source");
    assert!(
        e.svc
            .list_events(e.ws, e.user, EventFilter::default())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        e.svc.delete_source(e.ws, e.user, src.id).await,
        Err(AppError::NotFound)
    ));
    e.close().await;
}

#[tokio::test]
async fn upsert_source_validation_and_missing_key() {
    let Some(e) = new_env().await else { return };
    let bad_kind = e
        .svc
        .upsert_source(
            e.ws,
            e.user,
            UpsertSourceInput {
                kind: "ftp".into(),
                name: "x".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(matches!(bad_kind, Err(AppError::Invalid { ref field, .. }) if field == "kind"));
    let blocked = e
        .svc
        .upsert_source(
            e.ws,
            e.user,
            UpsertSourceInput {
                kind: "caldav".into(),
                name: "x".into(),
                caldav_url: "https://10.0.0.1/dav".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(matches!(blocked, Err(AppError::Invalid { ref field, .. }) if field == "caldav_url"));

    // Without SECRETS_KEY a password can't be stored.
    let keyless = Service::new(
        e.db.pool.clone(),
        vesper_db::secrets::Service::new(e.db.pool.clone(), None),
    );
    let res = keyless
        .upsert_source(
            e.ws,
            e.user,
            UpsertSourceInput {
                kind: "caldav".into(),
                name: "x".into(),
                caldav_url: "http://127.0.0.1:1/dav".into(),
                password: "pw".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(matches!(res, Err(AppError::NoSecretsKey(_))), "{res:?}");

    // A missing source is not found; an EventKit source can't be CalDAV-synced.
    let missing = e
        .svc
        .sync_caldav_source(e.ws, e.user, uuid::Uuid::new_v4(), None, None)
        .await;
    assert!(matches!(missing, Err(AppError::NotFound)));
    let ek = e
        .svc
        .upsert_source(
            e.ws,
            e.user,
            UpsertSourceInput {
                kind: "EventKit".into(),
                name: "Apple".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(ek.kind, "eventkit");
    assert!(!ek.has_password);
    let wrong = e
        .svc
        .sync_caldav_source(e.ws, e.user, ek.id, None, None)
        .await;
    assert!(matches!(wrong, Err(AppError::Invalid { ref field, .. }) if field == "source_id"));
    let gone = e
        .svc
        .upsert_source(
            e.ws,
            e.user,
            UpsertSourceInput {
                id: Some(uuid::Uuid::new_v4()),
                kind: "eventkit".into(),
                name: "n".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(matches!(gone, Err(AppError::NotFound)));
    e.close().await;
}

#[tokio::test]
async fn ingest_eventkit_sync_idempotent_pruning_and_writeback() {
    let Some(e) = new_env().await else { return };
    let win_start = at(2026, 12, 1, 0, 0);
    let win_end = at(2026, 12, 31, 23, 59);

    let ek_event = |ext: &str, title: &str, day: u32, hour: u32| EventKitEventInput {
        external_id: ext.into(),
        calendar_name: "Personal".into(),
        title: title.into(),
        start_at: Some(at(2026, 12, day, hour, 0)),
        end_at: Some(at(2026, 12, day, hour + 1, 0)),
        ..Default::default()
    };
    let ek_rem = |ext: &str, title: &str, priority: i32, completed: bool| EventKitReminderInput {
        external_id: ext.into(),
        title: title.into(),
        priority,
        completed,
        ..Default::default()
    };

    // Batch 1: 2 events, 2 reminders.
    let r1 = e
        .svc
        .ingest_eventkit_sync(
            e.ws,
            e.user,
            EventKitSyncInput {
                window_start: Some(win_start),
                window_end: Some(win_end),
                events: vec![
                    ek_event("ek-ev-1", "Dentist", 10, 14),
                    ek_event("ek-ev-2", "Deleted Later", 11, 14),
                ],
                reminders: vec![
                    ek_rem("ek-rem-1", "Call Mom", 1, false),
                    ek_rem("ek-rem-2", "Old Task", 5, false),
                ],
                ..Default::default()
            },
        )
        .await
        .expect("batch 1");
    assert_eq!((r1.events_upserted, r1.reminders_upserted), (2, 2));
    assert!(
        r1.writebacks.is_empty(),
        "nothing should wait for Apple yet"
    );

    // With Apple connected, an approved proposal is queued for Apple Calendar.
    let prop = e
        .svc
        .create_proposal(
            e.ws,
            e.user,
            CreateProposalInput {
                kind: "create_event".into(),
                payload: Some(json!({
                    "title": "Persona Scheduled Sync",
                    "start_at": at(2026, 12, 5, 10, 0),
                    "end_at": at(2026, 12, 5, 10, 30),
                })),
                reason: "User asked to book sync".into(),
                ..Default::default()
            },
        )
        .await
        .expect("create_proposal");
    e.svc
        .approve_proposal(e.ws, e.user, prop.id)
        .await
        .expect("approve");

    // Batch 2: updates ek-ev-1, drops ek-ev-2 (in window) and ek-rem-2 (pruned).
    let r2 = e
        .svc
        .ingest_eventkit_sync(
            e.ws,
            e.user,
            EventKitSyncInput {
                window_start: Some(win_start),
                window_end: Some(win_end),
                prune_missing_reminders: true,
                events: vec![ek_event("ek-ev-1", "Dentist (Rescheduled)", 10, 16)],
                reminders: vec![ek_rem("ek-rem-1", "Call Mom", 0, true)],
                ..Default::default()
            },
        )
        .await
        .expect("batch 2");
    assert_eq!(r2.source_id, r1.source_id, "expected EventKit source reuse");
    assert_eq!(
        (
            r2.events_upserted,
            r2.events_deleted,
            r2.reminders_upserted,
            r2.reminders_deleted
        ),
        (1, 1, 1, 1)
    );
    assert_eq!(r2.writebacks.len(), 1, "{:?}", r2.writebacks);
    assert_eq!(r2.writebacks[0].op, "create");
    assert_eq!(
        r2.writebacks[0].event.as_ref().map(|ev| ev.title.as_str()),
        Some("Persona Scheduled Sync")
    );

    let rems = e
        .svc
        .list_reminders(e.ws, e.user, ReminderFilter::default())
        .await
        .unwrap();
    assert_eq!(rems.len(), 1);
    assert!(rems[0].completed && rems[0].completed_at.is_some());
    e.close().await;
}

#[tokio::test]
async fn find_free_slots() {
    let Some(e) = new_env().await else { return };
    // Day: 2026-12-07 (UTC), working hours 09:00-17:00.
    let day = at(2026, 12, 7, 0, 0);
    for (title, from, to, status) in [
        ("Confirmed Meeting", 10, 11, "confirmed"),
        ("Tentative Hold", 13, 14, "tentative"),
        ("Cancelled Meeting", 15, 16, "cancelled"),
    ] {
        e.svc
            .create_event(
                e.ws,
                e.user,
                CreateEventInput {
                    status: status.into(),
                    ..input(
                        title,
                        day + Duration::hours(from),
                        day + Duration::hours(to),
                    )
                },
            )
            .await
            .expect(title);
    }

    let slots = e
        .svc
        .find_free_slots(
            e.ws,
            e.user,
            FreeSlotsInput {
                start: day,
                end: day + Duration::hours(24),
                duration_mins: 45,
                work_start_hour: 9,
                work_end_hour: 17,
                buffer_mins: 15,
                timezone: "UTC".into(),
                max_slots: 0,
            },
        )
        .await
        .expect("find_free_slots");
    // With a 15m buffer, busy is 09:45-11:15 and 12:45-14:15, so the gaps are
    // 09:00-09:45, 11:15-12:45 and 14:15-17:00 (the cancelled event is ignored).
    let durations: Vec<i32> = slots.iter().map(|s| s.duration_mins).collect();
    assert_eq!(durations, vec![45, 90, 165], "{slots:?}");
    assert_eq!(slots[0].start_at, day + Duration::hours(9));
    assert_eq!(slots[2].end_at, day + Duration::hours(17));

    // Working hours follow the requested zone: 09:00-17:00 in New York (UTC-5).
    let ny = e
        .svc
        .find_free_slots(
            e.ws,
            e.user,
            FreeSlotsInput {
                start: day,
                end: day + Duration::hours(24),
                duration_mins: 60,
                work_start_hour: 0,
                work_end_hour: 0,
                buffer_mins: 0,
                timezone: "America/New_York".into(),
                max_slots: 1,
            },
        )
        .await
        .unwrap();
    assert_eq!(ny.len(), 1);
    assert_eq!(ny[0].start_at, day + Duration::hours(14));

    let bad = e
        .svc
        .find_free_slots(
            e.ws,
            e.user,
            FreeSlotsInput {
                start: day,
                end: day,
                duration_mins: 0,
                work_start_hour: 0,
                work_end_hour: 0,
                buffer_mins: 0,
                timezone: String::new(),
                max_slots: 0,
            },
        )
        .await;
    assert!(matches!(bad, Err(AppError::Invalid { ref field, .. }) if field == "range"));
    e.close().await;
}

#[tokio::test]
async fn proposals_lifecycle_and_daily_briefing() {
    let Some(e) = new_env().await else { return };
    let day = at(2026, 12, 8, 0, 0);
    let propose = |kind: &str, payload: serde_json::Value, reason: &str| CreateProposalInput {
        kind: kind.into(),
        payload: Some(payload),
        reason: reason.into(),
        ..Default::default()
    };

    // 1. Create + approve create_event proposal.
    let p1 = e
        .svc
        .create_proposal(
            e.ws,
            e.user,
            propose(
                "create_event",
                json!({"title": "Product Demo", "start_at": day + Duration::hours(11), "end_at": day + Duration::hours(12)}),
                "Schedule weekly demo",
            ),
        )
        .await
        .unwrap();
    assert_eq!(p1.status, "pending");
    let res1 = e.svc.approve_proposal(e.ws, e.user, p1.id).await.unwrap();
    let ev1 = res1.event.clone().expect("event");
    assert_eq!(ev1.title, "Product Demo");
    assert_eq!(res1.proposal.status, "approved");
    assert_eq!(res1.proposal.applied_event_id, Some(ev1.id));

    // Double-approving must return Conflict.
    let again = e.svc.approve_proposal(e.ws, e.user, p1.id).await;
    assert!(matches!(again, Err(AppError::Conflict { .. })), "{again:?}");

    // 2. update_event.
    let new_title = "Product Demo (Updated)";
    let p_upd = e
        .svc
        .create_proposal(
            e.ws,
            e.user,
            propose(
                "update_event",
                json!({"event_id": ev1.id, "title": new_title}),
                "",
            ),
        )
        .await
        .unwrap();
    let res_upd = e
        .svc
        .approve_proposal(e.ws, e.user, p_upd.id)
        .await
        .unwrap();
    assert_eq!(res_upd.event.map(|ev| ev.title), Some(new_title.to_owned()));

    // 3. create_reminder and complete_reminder.
    let due_today = day + Duration::hours(15);
    let p_rem = e
        .svc
        .create_proposal(
            e.ws,
            e.user,
            propose(
                "create_reminder",
                json!({"title": "Prepare slides", "due_at": due_today, "priority": 2}),
                "",
            ),
        )
        .await
        .unwrap();
    let res_rem = e
        .svc
        .approve_proposal(e.ws, e.user, p_rem.id)
        .await
        .unwrap();
    let reminder = res_rem.reminder.expect("reminder");
    assert_eq!(reminder.title, "Prepare slides");

    e.svc
        .create_reminder(
            e.ws,
            e.user,
            CreateReminderInput {
                title: "Overdue Bill".into(),
                due_at: Some(day - Duration::hours(24)),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    // 4. One pending proposal and one rejected proposal.
    let p_pending = e
        .svc
        .create_proposal(
            e.ws,
            e.user,
            propose("delete_event", json!({"event_id": ev1.id}), "Cancel demo?"),
        )
        .await
        .unwrap();
    let p_rej = e
        .svc
        .create_proposal(
            e.ws,
            e.user,
            propose("complete_reminder", json!({"reminder_id": reminder.id}), ""),
        )
        .await
        .unwrap();
    let rejected = e.svc.reject_proposal(e.ws, e.user, p_rej.id).await.unwrap();
    assert_eq!(rejected.status, "rejected");
    assert!(rejected.decided_at.is_some());
    assert!(matches!(
        e.svc.reject_proposal(e.ws, e.user, p_rej.id).await,
        Err(AppError::Conflict { .. })
    ));
    assert!(matches!(
        e.svc
            .reject_proposal(e.ws, e.user, uuid::Uuid::new_v4())
            .await,
        Err(AppError::NotFound)
    ));
    let bad_kind = e
        .svc
        .create_proposal(e.ws, e.user, propose("nuke", json!({}), ""))
        .await;
    assert!(matches!(bad_kind, Err(AppError::Invalid { ref field, .. }) if field == "kind"));

    // 5. Focus state.
    let default_focus = e.svc.get_focus_state(e.ws, e.user).await.unwrap();
    assert!(!default_focus.active);
    assert_eq!(default_focus.mode, "");
    let fs = e
        .svc
        .set_focus_state(
            e.ws,
            e.user,
            SetFocusStateInput {
                mode: "Deep Work".into(),
                active: true,
                suppress_notifications: true,
            },
        )
        .await
        .unwrap();
    assert!(fs.active && fs.suppress_notifications);
    assert_eq!(fs.mode, "Deep Work");

    // 6. Daily briefing.
    let brief = e
        .svc
        .daily_briefing(e.ws, e.user, Some(day.fixed_offset()))
        .await
        .unwrap();
    assert_eq!(brief.date, "2026-12-08");
    assert_eq!(brief.events.len(), 1);
    assert_eq!(brief.events[0].title, new_title);
    assert_eq!(brief.overdue_reminders.len(), 1);
    assert_eq!(brief.overdue_reminders[0].title, "Overdue Bill");
    assert_eq!(brief.due_today_reminders.len(), 1);
    assert_eq!(brief.due_today_reminders[0].title, "Prepare slides");
    assert_eq!(brief.pending_proposals_count, 1);
    assert!(brief.focus.active);
    assert_eq!(brief.focus.mode, "Deep Work");

    // Proposal listing.
    let pending = e
        .svc
        .list_proposals(e.ws, e.user, "pending", 0)
        .await
        .unwrap();
    assert_eq!(
        pending.iter().map(|p| p.id).collect::<Vec<_>>(),
        vec![p_pending.id]
    );
    let all = e
        .svc
        .list_proposals_for_session(e.ws, e.user, "", None, 2)
        .await
        .unwrap();
    assert_eq!(all.len(), 2);

    // Complete the reminder via proposal and delete the event via the pending one.
    let p_comp = e
        .svc
        .create_proposal(
            e.ws,
            e.user,
            propose("complete_reminder", json!({"reminder_id": reminder.id}), ""),
        )
        .await
        .unwrap();
    let res_comp = e
        .svc
        .approve_proposal(e.ws, e.user, p_comp.id)
        .await
        .unwrap();
    assert!(res_comp.reminder.is_some_and(|r| r.completed));

    let batch = e
        .svc
        .approve_proposals_batch(
            e.ws,
            e.user,
            &[p_pending.id, p_pending.id, p_rej.id, uuid::Uuid::nil()],
        )
        .await
        .unwrap();
    assert_eq!(batch.approved.len(), 1);
    assert_eq!(batch.approved[0].proposal.id, p_pending.id);
    assert_eq!(batch.failed.len(), 1);
    assert_eq!(batch.failed[0].id, p_rej.id);
    assert!(
        e.svc
            .approve_proposals_batch(e.ws, e.user, &[])
            .await
            .is_err()
    );
    assert!(
        e.svc
            .list_events(e.ws, e.user, EventFilter::default())
            .await
            .unwrap()
            .is_empty()
    );
    e.close().await;
}

#[tokio::test]
async fn sync_caldav_source_prunes_externally_deleted() {
    let Some(e) = new_env().await else { return };
    let win_start = at(2026, 12, 10, 0, 0);
    let win_end = at(2026, 12, 20, 23, 59);

    let initial = r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
  <D:response><D:propstat><D:prop>
    <C:calendar-data>BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:ev-keep
DTSTART:20261212T100000Z
DTEND:20261212T110000Z
SUMMARY:Kept Meeting
END:VEVENT
BEGIN:VEVENT
UID:ev-delete
DTSTART:20261214T100000Z
DTEND:20261214T110000Z
SUMMARY:Deleted Externally
END:VEVENT
BEGIN:VEVENT
UID:ev-outside
DTSTART:20261228T100000Z
DTEND:20261228T110000Z
SUMMARY:Outside Window
END:VEVENT
BEGIN:VTODO
UID:todo-keep
DUE:20261213T120000Z
SUMMARY:Kept Todo
END:VTODO
BEGIN:VTODO
UID:todo-delete
DUE:20261215T120000Z
SUMMARY:Deleted Todo
END:VTODO
BEGIN:VTODO
UID:todo-outside
DUE:20261229T120000Z
SUMMARY:Outside Window Todo
END:VTODO
END:VCALENDAR</C:calendar-data>
  </D:prop></D:propstat></D:response>
</D:multistatus>"#;
    let after_delete = r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
  <D:response><D:propstat><D:prop>
    <C:calendar-data>BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:ev-keep
DTSTART:20261212T100000Z
DTEND:20261212T110000Z
SUMMARY:Kept Meeting
END:VEVENT
BEGIN:VTODO
UID:todo-keep
DUE:20261213T120000Z
SUMMARY:Kept Todo
END:VTODO
END:VCALENDAR</C:calendar-data>
  </D:prop></D:propstat></D:response>
</D:multistatus>"#;

    let phase = Arc::new(AtomicUsize::new(1));
    let p = Arc::clone(&phase);
    let base = spawn_server(move |_| match p.load(Ordering::SeqCst) {
        1 => (207, initial.to_owned()),
        2 => (500, "upstream failure".to_owned()),
        _ => (207, after_delete.to_owned()),
    })
    .await;

    let src = e
        .svc
        .upsert_source(
            e.ws,
            e.user,
            UpsertSourceInput {
                kind: "caldav".into(),
                name: "CalDAV Prune Test".into(),
                caldav_url: format!("{base}/calendars/main/"),
                username: "user@example.com".into(),
                password: "pw".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    // Phase 1: initial sync populates all 3 events and 3 reminders.
    let r1 = e
        .svc
        .sync_caldav_source(e.ws, e.user, src.id, Some(win_start), Some(win_end))
        .await
        .unwrap();
    assert_eq!(
        (
            r1.events_upserted,
            r1.reminders_upserted,
            r1.events_deleted,
            r1.reminders_deleted
        ),
        (3, 3, 0, 0)
    );

    // Phase 2: a fetch error must NOT prune anything, and is recorded on the source.
    phase.store(2, Ordering::SeqCst);
    assert!(
        e.svc
            .sync_caldav_source(e.ws, e.user, src.id, Some(win_start), Some(win_end))
            .await
            .is_err()
    );
    assert_eq!(
        e.svc
            .list_events(e.ws, e.user, EventFilter::default())
            .await
            .unwrap()
            .len(),
        3
    );
    let after_err = e.svc.list_sources(e.ws, e.user).await.unwrap();
    assert!(
        after_err[0].last_error.contains("HTTP 500"),
        "{}",
        after_err[0].last_error
    );

    // Phase 3: only in-window items the server dropped are pruned.
    phase.store(3, Ordering::SeqCst);
    let r3 = e
        .svc
        .sync_caldav_source(e.ws, e.user, src.id, Some(win_start), Some(win_end))
        .await
        .unwrap();
    assert_eq!(
        (
            r3.events_upserted,
            r3.events_deleted,
            r3.reminders_upserted,
            r3.reminders_deleted
        ),
        (1, 1, 1, 1)
    );
    let mut events: Vec<String> = e
        .svc
        .list_events(e.ws, e.user, EventFilter::default())
        .await
        .unwrap()
        .into_iter()
        .map(|ev| ev.external_id)
        .collect();
    events.sort();
    assert_eq!(events, vec!["ev-keep", "ev-outside"]);
    let mut rems: Vec<String> = e
        .svc
        .list_reminders(e.ws, e.user, ReminderFilter::default())
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.external_id)
        .collect();
    rems.sort();
    assert_eq!(rems, vec!["todo-keep", "todo-outside"]);
    assert_eq!(
        e.svc.list_sources(e.ws, e.user).await.unwrap()[0].last_error,
        ""
    );
    e.close().await;
}

#[tokio::test]
async fn events_crud_and_filters() {
    let Some(e) = new_env().await else { return };
    let base = at(2026, 12, 1, 9, 0);
    let a = e
        .svc
        .create_event(
            e.ws,
            e.user,
            CreateEventInput {
                calendar_name: "Work".into(),
                location: "HQ Room 1".into(),
                location_lat: Some(1.5),
                location_lng: Some(2.5),
                attendees: vec![Attendee {
                    email: "a@example.com".into(),
                    ..Default::default()
                }],
                ..input("Planning", base, base + Duration::hours(1))
            },
        )
        .await
        .unwrap();
    assert_eq!(a.calendar_color, "#6366F1");
    assert_eq!(a.timezone, "UTC");
    assert_eq!(a.status, "confirmed");
    assert_eq!(a.attendees.len(), 1);
    e.svc
        .create_event(
            e.ws,
            e.user,
            CreateEventInput {
                calendar_name: "Home".into(),
                ..input(
                    "Dinner",
                    base + Duration::days(2),
                    base + Duration::days(2) + Duration::hours(2),
                )
            },
        )
        .await
        .unwrap();
    // A missing end defaults to an hour (a day when all-day).
    let defaulted = e
        .svc
        .create_event(
            e.ws,
            e.user,
            CreateEventInput {
                title: "Quick".into(),
                start_at: Some(base + Duration::minutes(10)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(defaulted.end_at - defaulted.start_at, Duration::hours(1));

    let list = |f: EventFilter| {
        let svc = e.svc.clone();
        let (ws, user) = (e.ws, e.user);
        async move {
            svc.list_events(ws, user, f)
                .await
                .unwrap()
                .into_iter()
                .map(|ev| ev.title)
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(
        list(EventFilter::default()).await,
        vec!["Planning", "Quick", "Dinner"]
    );
    assert_eq!(
        list(EventFilter {
            calendar_name: "work".into(),
            ..Default::default()
        })
        .await,
        vec!["Planning"]
    );
    assert_eq!(
        list(EventFilter {
            query: "hq room".into(),
            ..Default::default()
        })
        .await,
        vec!["Planning"]
    );
    assert_eq!(
        list(EventFilter {
            start: Some(base + Duration::days(1)),
            ..Default::default()
        })
        .await,
        vec!["Dinner"]
    );
    assert_eq!(
        list(EventFilter {
            end: Some(base + Duration::hours(1)),
            ..Default::default()
        })
        .await,
        vec!["Planning", "Quick"]
    );
    assert_eq!(
        list(EventFilter {
            limit: 1,
            ..Default::default()
        })
        .await
        .len(),
        1
    );

    let upd = e
        .svc
        .update_event(
            e.ws,
            e.user,
            a.id,
            UpdateEventInput {
                title: Some("Planning v2".into()),
                clear_coords: true,
                status: Some("Canceled".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(upd.title, "Planning v2");
    assert_eq!(upd.status, "cancelled");
    assert_eq!((upd.location_lat, upd.location_lng), (None, None));
    assert_eq!(upd.attendees.len(), 1, "attendees stay when not given");

    let bad_end = e
        .svc
        .update_event(
            e.ws,
            e.user,
            a.id,
            UpdateEventInput {
                end_at: Some(base - Duration::hours(1)),
                ..Default::default()
            },
        )
        .await;
    assert!(matches!(bad_end, Err(AppError::Invalid { ref field, .. }) if field == "end_at"));
    assert!(matches!(
        e.svc
            .update_event(
                e.ws,
                e.user,
                uuid::Uuid::new_v4(),
                UpdateEventInput::default()
            )
            .await,
        Err(AppError::NotFound)
    ));
    let no_title = e
        .svc
        .create_event(
            e.ws,
            e.user,
            CreateEventInput {
                start_at: Some(base),
                ..Default::default()
            },
        )
        .await;
    assert!(matches!(no_title, Err(AppError::Invalid { ref field, .. }) if field == "title"));

    e.svc.delete_event(e.ws, e.user, a.id).await.unwrap();
    assert!(matches!(
        e.svc.delete_event(e.ws, e.user, a.id).await,
        Err(AppError::NotFound)
    ));
    e.close().await;
}

#[tokio::test]
async fn reminders_crud_and_filters() {
    let Some(e) = new_env().await else { return };
    let due = at(2026, 12, 5, 9, 0);
    let mk = |title: &str, list: &str, due_at: Option<DateTime<Utc>>, priority: i32| {
        CreateReminderInput {
            title: title.into(),
            list_name: list.into(),
            due_at,
            priority,
            ..Default::default()
        }
    };
    let milk = e
        .svc
        .create_reminder(e.ws, e.user, mk("Buy milk", "Groceries", Some(due), 1))
        .await
        .unwrap();
    e.svc
        .create_reminder(e.ws, e.user, mk("Call bank", "", None, 5))
        .await
        .unwrap();
    e.svc
        .create_reminder(
            e.ws,
            e.user,
            mk("Early", "Groceries", Some(due - Duration::days(1)), 0),
        )
        .await
        .unwrap();
    assert!(
        e.svc
            .create_reminder(e.ws, e.user, mk("Bad", "", None, 10))
            .await
            .is_err()
    );

    let titles = |f: ReminderFilter| {
        let svc = e.svc.clone();
        let (ws, user) = (e.ws, e.user);
        async move {
            svc.list_reminders(ws, user, f)
                .await
                .unwrap()
                .into_iter()
                .map(|r| r.title)
                .collect::<Vec<_>>()
        }
    };
    // Due soonest first, undated last.
    assert_eq!(
        titles(ReminderFilter::default()).await,
        vec!["Early", "Buy milk", "Call bank"]
    );
    assert_eq!(
        titles(ReminderFilter {
            list_name: "groceries".into(),
            ..Default::default()
        })
        .await,
        vec!["Early", "Buy milk"]
    );
    assert_eq!(
        titles(ReminderFilter {
            due_before: Some(due - Duration::hours(1)),
            ..Default::default()
        })
        .await,
        vec!["Early"]
    );
    assert_eq!(
        titles(ReminderFilter {
            query: "BANK".into(),
            ..Default::default()
        })
        .await,
        vec!["Call bank"]
    );
    assert_eq!(
        titles(ReminderFilter {
            limit: 1,
            ..Default::default()
        })
        .await
        .len(),
        1
    );

    let done = e
        .svc
        .complete_reminder(e.ws, e.user, milk.id, true)
        .await
        .unwrap();
    assert!(done.completed && done.completed_at.is_some());
    assert_eq!(
        titles(ReminderFilter {
            completed: Some(true),
            ..Default::default()
        })
        .await,
        vec!["Buy milk"]
    );
    let undone = e
        .svc
        .update_reminder(
            e.ws,
            e.user,
            milk.id,
            UpdateReminderInput {
                completed: Some(false),
                clear_due: true,
                title: Some("Buy oat milk".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!undone.completed && undone.completed_at.is_none() && undone.due_at.is_none());
    assert_eq!(undone.title, "Buy oat milk");
    assert!(matches!(
        e.svc
            .update_reminder(
                e.ws,
                e.user,
                milk.id,
                UpdateReminderInput {
                    priority: Some(11),
                    ..Default::default()
                }
            )
            .await,
        Err(AppError::Invalid { .. })
    ));
    assert!(matches!(
        e.svc
            .complete_reminder(e.ws, e.user, uuid::Uuid::new_v4(), true)
            .await,
        Err(AppError::NotFound)
    ));

    e.svc.delete_reminder(e.ws, e.user, milk.id).await.unwrap();
    assert!(matches!(
        e.svc.delete_reminder(e.ws, e.user, milk.id).await,
        Err(AppError::NotFound)
    ));

    // The `recordings` port trait reaches the same rows.
    let syncer: &dyn crate::recordings::ReminderSyncer = &e.svc;
    let created = syncer
        .create_reminder(
            e.ws,
            e.user,
            crate::recordings::CreateReminderInput {
                list_name: "Meetings".into(),
                title: "Follow up".into(),
                notes: "n".into(),
                priority: 2,
            },
        )
        .await
        .unwrap();
    assert_eq!(created.list_name, "Meetings");
    let listed = syncer
        .list_reminders(
            e.ws,
            e.user,
            crate::recordings::ReminderFilter {
                completed: Some(false),
                list_name: "meetings".into(),
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    e.close().await;
}

#[tokio::test]
async fn saved_places() {
    let Some(e) = new_env().await else { return };
    let place =
        |label: &str, kind: &str, from: Option<&str>, to: Option<&str>| UpsertSavedPlaceInput {
            label: label.into(),
            kind: kind.into(),
            lat: 10.0,
            lng: 20.0,
            active_from: from.map(str::to_owned),
            active_to: to.map(str::to_owned),
            ..Default::default()
        };

    let home = e
        .svc
        .upsert_saved_place(e.ws, e.user, place("", "home", None, None))
        .await
        .unwrap();
    assert_eq!(home.label, "Home");
    // A second home without an ID updates the first.
    let home2 = e
        .svc
        .upsert_saved_place(
            e.ws,
            e.user,
            UpsertSavedPlaceInput {
                address: " 1 Main St ".into(),
                ..place("My House", "home", None, None)
            },
        )
        .await
        .unwrap();
    assert_eq!(home2.id, home.id);
    assert_eq!(home2.address, "1 Main St");

    let stay = e
        .svc
        .upsert_saved_place(
            e.ws,
            e.user,
            place("Hotel", "stay", Some("2026-12-01"), Some("2026-12-05")),
        )
        .await
        .unwrap();
    assert_eq!(
        stay.active_from.map(|d| d.to_string()),
        Some("2026-12-01".to_owned())
    );
    e.svc
        .upsert_saved_place(e.ws, e.user, place("Cafe", "", None, None))
        .await
        .unwrap();
    e.svc
        .upsert_saved_place(e.ws, e.user, place("Office", "work", None, None))
        .await
        .unwrap();

    let labels: Vec<String> = e
        .svc
        .list_saved_places(e.ws, e.user, "")
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.label)
        .collect();
    assert_eq!(labels, vec!["My House", "Office", "Hotel", "Cafe"]);
    let stays = e
        .svc
        .list_saved_places(e.ws, e.user, " Stay ")
        .await
        .unwrap();
    assert_eq!(stays.len(), 1);
    assert!(
        e.svc
            .list_saved_places(e.ws, e.user, "bogus")
            .await
            .is_err()
    );

    let moved = e
        .svc
        .upsert_saved_place(
            e.ws,
            e.user,
            UpsertSavedPlaceInput {
                id: Some(stay.id),
                ..place("Hotel 2", "stay", None, None)
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (moved.id, moved.label.as_str(), moved.active_from),
        (stay.id, "Hotel 2", None)
    );

    for (bad, field) in [
        (
            UpsertSavedPlaceInput {
                lat: 91.0,
                ..place("x", "saved", None, None)
            },
            "lat",
        ),
        (
            UpsertSavedPlaceInput {
                lng: -181.0,
                ..place("x", "saved", None, None)
            },
            "lng",
        ),
        (place("x", "saved", Some("12/01/2026"), None), "active_from"),
        (
            place("x", "saved", Some("2026-12-05"), Some("2026-12-01")),
            "active_to",
        ),
        (place("", "saved", None, None), "label"),
        (place("x", "nope", None, None), "kind"),
    ] {
        let res = e.svc.upsert_saved_place(e.ws, e.user, bad).await;
        assert!(
            matches!(res, Err(AppError::Invalid { field: ref f, .. }) if f == field),
            "{field}: {res:?}"
        );
    }
    let missing = e
        .svc
        .upsert_saved_place(
            e.ws,
            e.user,
            UpsertSavedPlaceInput {
                id: Some(uuid::Uuid::new_v4()),
                ..place("x", "saved", None, None)
            },
        )
        .await;
    assert!(matches!(missing, Err(AppError::NotFound)));

    e.svc
        .delete_saved_place(e.ws, e.user, stay.id)
        .await
        .unwrap();
    assert!(matches!(
        e.svc.delete_saved_place(e.ws, e.user, stay.id).await,
        Err(AppError::NotFound)
    ));
    e.close().await;
}

#[tokio::test]
async fn review_meeting_move_rechecks_conflicts_and_applies_only_once() {
    let Some(e) = new_env().await else { return };
    let day = at(2027, 2, 9, 0, 0);
    let time = |h| day + Duration::hours(h);
    let target = e
        .svc
        .create_event(e.ws, e.user, input("Walkthrough", time(9), time(10)))
        .await
        .unwrap();
    let proposal = e
        .svc
        .create_proposal(
            e.ws,
            e.user,
            CreateProposalInput {
                kind: "update_event".into(),
                payload: Some(json!({"event_id":target.id,"start_at":time(11),"end_at":time(12)})),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    e.svc
        .create_event(e.ws, e.user, input("Support", time(11), time(13)))
        .await
        .unwrap();
    let mut choice = proposals::ReviewedMove {
        start_at: time(12),
        end_at: time(13),
        expected_updated_at: target.updated_at,
        allow_overlap: false,
    };
    let apply = |c| e.svc.approve_reviewed(e.ws, e.user, proposal.id, Some(c));
    assert!(matches!(
        apply(choice.clone()).await,
        Err(AppError::Conflict { .. })
    ));
    choice.start_at = time(13);
    choice.end_at = time(14);
    choice.expected_updated_at = day;
    assert!(matches!(
        apply(choice.clone()).await,
        Err(AppError::Conflict { .. })
    ));
    choice.expected_updated_at = target.updated_at;
    let res = apply(choice.clone()).await.unwrap();
    let moved = res.event.unwrap();
    assert_eq!(moved.start_at, time(13));
    let undo = UpdateEventInput {
        start_at: Some(target.start_at),
        end_at: Some(target.end_at),
        expected_updated_at: Some(moved.updated_at),
        ..Default::default()
    };
    let restored = e
        .svc
        .update_event(e.ws, e.user, moved.id, undo.clone())
        .await
        .unwrap();
    assert_eq!(restored.start_at, target.start_at);
    assert!(matches!(
        e.svc.update_event(e.ws, e.user, moved.id, undo).await,
        Err(AppError::Conflict { .. })
    ));
    assert_eq!(res.proposal.payload_json["end_at"], json!(time(14)));
    assert!(matches!(
        apply(choice).await,
        Err(AppError::Conflict { .. })
    ));
}
