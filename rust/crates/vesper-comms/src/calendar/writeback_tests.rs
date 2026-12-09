//! Ports of `server/internal/calendar/writeback_test.go`.

use chrono::{DateTime, Duration, Utc};
use uuid::Uuid;

use super::testenv::{TestEnv, new_env};
use super::*;

fn ack_ok(w: &Writeback, ext: &str, cal: &str) -> WritebackAck {
    WritebackAck {
        id: w.id,
        ok: true,
        queued_at: w.queued_at,
        external_id: ext.into(),
        calendar_name: cal.into(),
        error: String::new(),
    }
}

async fn ack(e: &TestEnv, acks: Vec<WritebackAck>) -> WritebackAckResult {
    e.svc
        .ack_eventkit_writebacks(e.ws, e.user, WritebackAckInput { results: acks })
        .await
        .expect("ack")
}

async fn sync(
    e: &TestEnv,
    win: (DateTime<Utc>, DateTime<Utc>),
    events: &[EventKitEventInput],
    reminders: &[EventKitReminderInput],
) -> EventKitSyncResult {
    e.svc
        .ingest_eventkit_sync(
            e.ws,
            e.user,
            EventKitSyncInput {
                window_start: Some(win.0),
                window_end: Some(win.1),
                prune_missing_reminders: true,
                events: events.to_vec(),
                reminders: reminders.to_vec(),
                ..Default::default()
            },
        )
        .await
        .expect("ingest")
}

async fn events_titled(e: &TestEnv, title: &str) -> Vec<Event> {
    e.svc
        .list_events(e.ws, e.user, EventFilter::default())
        .await
        .unwrap()
        .into_iter()
        .filter(|ev| ev.title == title)
        .collect()
}

fn new_event(title: &str, start: DateTime<Utc>) -> CreateEventInput {
    CreateEventInput {
        title: title.into(),
        start_at: Some(start),
        ..Default::default()
    }
}

/// Drives the Apple round trip the Mac bridge performs: sync, apply the
/// returned writebacks, acknowledge, sync again.
#[tokio::test]
async fn eventkit_two_way_sync() {
    let Some(e) = new_env().await else { return };
    let now = Utc::now();
    let win_start = now - Duration::hours(24);
    let win = (win_start, win_start + Duration::days(30));
    let lunch_start = win_start + Duration::hours(48);
    let long_ago = now - Duration::hours(1);

    let mut lunch = EventKitEventInput {
        external_id: "ek-lunch".into(),
        calendar_name: "Personal".into(),
        title: "Lunch".into(),
        start_at: Some(lunch_start),
        end_at: Some(lunch_start + Duration::hours(1)),
        last_modified_at: Some(long_ago),
        ..Default::default()
    };
    let mut milk = EventKitReminderInput {
        external_id: "ek-milk".into(),
        title: "Buy milk".into(),
        last_modified_at: Some(long_ago),
        ..Default::default()
    };

    let first = sync(&e, win, &[lunch.clone()], &[milk.clone()]).await;
    assert!(
        first.writebacks.is_empty(),
        "first sync: nothing should wait for Apple"
    );

    // Vesper-own items are created in Apple, then linked to Apple's IDs so
    // their Apple copies don't come back as duplicates.
    let standup = e
        .svc
        .create_event(
            e.ws,
            e.user,
            new_event("Standup", lunch_start + Duration::hours(24)),
        )
        .await
        .unwrap();
    let rent = e
        .svc
        .create_reminder(
            e.ws,
            e.user,
            CreateReminderInput {
                title: "Pay rent".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let res = sync(&e, win, &[lunch.clone()], &[milk.clone()]).await;
    assert_eq!(
        res.writebacks.len(),
        2,
        "want creates for Standup and Pay rent: {:?}",
        res.writebacks
    );
    for w in &res.writebacks {
        assert_eq!(w.op, "create");
        match (&w.event, &w.reminder) {
            (Some(ev), _) if ev.id == standup.id => {
                ack(&e, vec![ack_ok(w, "ek-standup", "Work")]).await;
            }
            (_, Some(r)) if r.id == rent.id => {
                ack(&e, vec![ack_ok(w, "ek-rent", "")]).await;
            }
            _ => panic!("unexpected writeback {w:?}"),
        }
    }
    let apple_standup = EventKitEventInput {
        external_id: "ek-standup".into(),
        calendar_name: "Work".into(),
        title: "Standup".into(),
        start_at: Some(standup.start_at),
        end_at: Some(standup.end_at),
        last_modified_at: Some(long_ago),
        ..Default::default()
    };
    let apple_rent = EventKitReminderInput {
        external_id: "ek-rent".into(),
        title: "Pay rent".into(),
        last_modified_at: Some(long_ago),
        ..Default::default()
    };
    let res = sync(
        &e,
        win,
        &[lunch.clone(), apple_standup.clone()],
        &[milk.clone(), apple_rent.clone()],
    )
    .await;
    assert!(
        res.writebacks.is_empty(),
        "acknowledged creates were redelivered: {:?}",
        res.writebacks
    );
    let got = events_titled(&e, "Standup").await;
    assert_eq!(got.len(), 1, "want the one linked row");
    assert_eq!(
        (
            got[0].id,
            got[0].external_id.as_str(),
            got[0].calendar_name.as_str()
        ),
        (standup.id, "ek-standup", "Work")
    );

    // A Vesper edit to an Apple event survives an older Apple version and is sent to Apple.
    let lunch_row = events_titled(&e, "Lunch").await.remove(0);
    e.svc
        .update_event(
            e.ws,
            e.user,
            lunch_row.id,
            UpdateEventInput {
                title: Some("Lunch with Sam".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let res = sync(
        &e,
        win,
        &[lunch.clone(), apple_standup.clone()],
        &[milk.clone(), apple_rent.clone()],
    )
    .await;
    assert_eq!(
        events_titled(&e, "Lunch with Sam").await.len(),
        1,
        "an older Apple version overwrote the Vesper edit"
    );
    assert_eq!(res.writebacks.len(), 1);
    assert_eq!(res.writebacks[0].op, "update");
    assert_eq!(res.writebacks[0].external_id, "ek-lunch");
    assert_eq!(
        res.writebacks[0].event.as_ref().map(|ev| ev.title.as_str()),
        Some("Lunch with Sam")
    );
    ack(&e, vec![ack_ok(&res.writebacks[0], "", "")]).await;
    lunch.title = "Lunch with Sam".into();

    // An Apple change made after a Vesper edit wins and drops the Vesper edit.
    e.svc
        .update_event(
            e.ws,
            e.user,
            lunch_row.id,
            UpdateEventInput {
                title: Some("Lunch (Vesper)".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let apple_edited = Utc::now();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let mut apple_lunch = lunch.clone();
    apple_lunch.title = "Lunch (Apple)".into();
    apple_lunch.last_modified_at = Some(apple_edited);
    let res = sync(
        &e,
        win,
        &[apple_lunch.clone(), apple_standup.clone()],
        &[milk.clone(), apple_rent.clone()],
    )
    .await;
    assert_eq!(events_titled(&e, "Lunch (Apple)").await.len(), 1);
    assert!(
        res.writebacks.is_empty(),
        "newer Apple version should win: {:?}",
        res.writebacks
    );
    lunch = apple_lunch;

    // Completing an Apple reminder in Vesper completes it in Apple.
    for r in e
        .svc
        .list_reminders(e.ws, e.user, ReminderFilter::default())
        .await
        .unwrap()
    {
        if r.external_id == "ek-milk" {
            e.svc
                .complete_reminder(e.ws, e.user, r.id, true)
                .await
                .unwrap();
        }
    }
    let res = sync(
        &e,
        win,
        &[lunch.clone(), apple_standup.clone()],
        &[milk.clone(), apple_rent.clone()],
    )
    .await;
    assert_eq!(res.writebacks.len(), 1, "{:?}", res.writebacks);
    assert!(
        res.writebacks[0]
            .reminder
            .as_ref()
            .is_some_and(|r| r.completed)
    );
    assert_eq!(res.writebacks[0].external_id, "ek-milk");
    ack(&e, vec![ack_ok(&res.writebacks[0], "", "")]).await;
    milk.completed = true;

    // Deleting an Apple event in Vesper deletes it in Apple, and the Apple copy
    // doesn't reappear while the delete is on its way.
    e.svc
        .delete_event(e.ws, e.user, lunch_row.id)
        .await
        .unwrap();
    let res = sync(
        &e,
        win,
        &[lunch.clone(), apple_standup.clone()],
        &[milk.clone(), apple_rent.clone()],
    )
    .await;
    assert!(
        events_titled(&e, &lunch.title).await.is_empty(),
        "the deleted event came back before the delete reached Apple"
    );
    assert_eq!(res.writebacks.len(), 1);
    assert_eq!(
        (
            res.writebacks[0].op.as_str(),
            res.writebacks[0].external_id.as_str()
        ),
        ("delete", "ek-lunch")
    );
    ack(&e, vec![ack_ok(&res.writebacks[0], "", "")]).await;

    // An edit made while Apple was creating the item stays queued as an update.
    let review = e
        .svc
        .create_event(e.ws, e.user, new_event("Review", lunch_start))
        .await
        .unwrap();
    let res = sync(
        &e,
        win,
        std::slice::from_ref(&apple_standup),
        &[milk.clone(), apple_rent.clone()],
    )
    .await;
    assert_eq!(res.writebacks.len(), 1);
    assert_eq!(res.writebacks[0].op, "create");
    let delivered = res.writebacks[0].clone();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    e.svc
        .update_event(
            e.ws,
            e.user,
            review.id,
            UpdateEventInput {
                title: Some("Design review".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    ack(&e, vec![ack_ok(&delivered, "ek-review", "")]).await;
    let apple_review = EventKitEventInput {
        external_id: "ek-review".into(),
        title: "Review".into(),
        start_at: Some(review.start_at),
        end_at: Some(review.end_at),
        last_modified_at: Some(long_ago),
        ..Default::default()
    };
    let res = sync(
        &e,
        win,
        &[apple_standup.clone(), apple_review],
        &[milk.clone(), apple_rent.clone()],
    )
    .await;
    assert_eq!(res.writebacks.len(), 1, "{:?}", res.writebacks);
    assert_eq!(
        (
            res.writebacks[0].op.as_str(),
            res.writebacks[0].external_id.as_str()
        ),
        ("update", "ek-review")
    );
    assert_eq!(
        res.writebacks[0].event.as_ref().map(|ev| ev.title.as_str()),
        Some("Design review")
    );
    ack(&e, vec![ack_ok(&res.writebacks[0], "", "")]).await;

    // A change Apple keeps refusing stops being retried and is reported.
    e.svc
        .create_reminder(
            e.ws,
            e.user,
            CreateReminderInput {
                title: "Refused".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    for attempt in 0..5 {
        let res = sync(
            &e,
            win,
            std::slice::from_ref(&apple_standup),
            &[milk.clone(), apple_rent.clone()],
        )
        .await;
        assert_eq!(
            res.writebacks.len(),
            1,
            "attempt {attempt}: want the refused create"
        );
        let refusal = WritebackAck {
            ok: false,
            error: "list is read-only".into(),
            ..ack_ok(&res.writebacks[0], "", "")
        };
        let counts = ack(&e, vec![refusal]).await;
        assert_eq!((counts.applied, counts.failed), (0, 1));
    }
    let res = sync(
        &e,
        win,
        std::slice::from_ref(&apple_standup),
        &[milk.clone(), apple_rent.clone()],
    )
    .await;
    assert!(res.writebacks.is_empty());
    assert_eq!(res.writebacks_failed, 1);
    e.close().await;
}

/// Keeps Vesper-only setups out of the outbox.
#[tokio::test]
async fn no_writebacks_without_apple() {
    let Some(e) = new_env().await else { return };
    e.svc
        .create_event(e.ws, e.user, new_event("Local only", Utc::now()))
        .await
        .unwrap();
    e.svc
        .create_reminder(
            e.ws,
            e.user,
            CreateReminderInput {
                title: "Local only".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let res = e
        .svc
        .ingest_eventkit_sync(e.ws, e.user, EventKitSyncInput::default())
        .await
        .unwrap();
    assert!(
        res.writebacks.is_empty(),
        "items made before Apple was connected were queued: {:?}",
        res.writebacks
    );
    e.close().await;
}

/// An Apple event moved from outside the sync window into it in Vesper (or a
/// reminder with a pending writeback) is not pruned before writeback runs.
#[tokio::test]
async fn eventkit_sync_does_not_prune_pending_writebacks() {
    let Some(e) = new_env().await else { return };
    let now = Utc::now();
    let win = (now - Duration::days(7), now + Duration::days(30));
    let outside_start = now + Duration::days(60);
    let inside_start = now + Duration::hours(48);
    let long_ago = now - Duration::hours(1);

    let far_event = EventKitEventInput {
        external_id: "ek-far-event".into(),
        calendar_name: "Work".into(),
        title: "Quarterly Planning".into(),
        start_at: Some(outside_start),
        end_at: Some(outside_start + Duration::hours(1)),
        last_modified_at: Some(long_ago),
        ..Default::default()
    };
    let rem = EventKitReminderInput {
        external_id: "ek-pending-rem".into(),
        title: "Follow up".into(),
        last_modified_at: Some(long_ago),
        ..Default::default()
    };
    e.svc
        .ingest_eventkit_sync(
            e.ws,
            e.user,
            EventKitSyncInput {
                events: vec![far_event],
                reminders: vec![rem],
                ..Default::default()
            },
        )
        .await
        .unwrap();

    // Move the event in Vesper into the window and complete the reminder.
    let events = e
        .svc
        .list_events(e.ws, e.user, EventFilter::default())
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    e.svc
        .update_event(
            e.ws,
            e.user,
            events[0].id,
            UpdateEventInput {
                start_at: Some(inside_start),
                end_at: Some(inside_start + Duration::hours(1)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let rems = e
        .svc
        .list_reminders(e.ws, e.user, ReminderFilter::default())
        .await
        .unwrap();
    assert_eq!(rems.len(), 1);
    e.svc
        .complete_reminder(e.ws, e.user, rems[0].id, true)
        .await
        .unwrap();

    // An Apple sync for the window where neither item appears yet prunes nothing.
    let res = sync(&e, win, &[], &[]).await;
    assert_eq!(
        (res.events_deleted, res.reminders_deleted),
        (0, 0),
        "pending writeback items were pruned"
    );
    assert_eq!(res.writebacks.len(), 2, "{:?}", res.writebacks);

    let events = e
        .svc
        .list_events(e.ws, e.user, EventFilter::default())
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].external_id, "ek-far-event");
    let rems = e
        .svc
        .list_reminders(e.ws, e.user, ReminderFilter::default())
        .await
        .unwrap();
    assert_eq!(rems.len(), 1);
    assert_eq!(rems[0].external_id, "ek-pending-rem");
    e.close().await;
}

/// When Apple moves a recurring occurrence and returns a new occurrence-encoded
/// ID on an "update" ack, Vesper persists it.
#[tokio::test]
async fn eventkit_writeback_update_persists_new_external_id() {
    let Some(e) = new_env().await else { return };
    let now = Utc::now();
    let win = (now - Duration::hours(24), now + Duration::days(30));
    let orig_start = now + Duration::hours(24);
    let new_start = now + Duration::hours(26);
    let long_ago = now - Duration::hours(1);
    const OLD_EXT: &str = "ek-series-1::2026-12-07T06:00:00Z";
    const NEW_EXT: &str = "ek-series-1::2026-12-07T08:00:00Z";

    let occurrence = |ext: &str, cal: &str, start: DateTime<Utc>| EventKitEventInput {
        external_id: ext.into(),
        calendar_name: cal.into(),
        title: "Weekly Sync".into(),
        start_at: Some(start),
        end_at: Some(start + Duration::hours(1)),
        last_modified_at: Some(long_ago),
        ..Default::default()
    };

    sync(&e, win, &[occurrence(OLD_EXT, "Work", orig_start)], &[]).await;
    let events = e
        .svc
        .list_events(e.ws, e.user, EventFilter::default())
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    let ev_id = events[0].id;

    // Move the occurrence in Vesper, queueing an "update" writeback.
    e.svc
        .update_event(
            e.ws,
            e.user,
            ev_id,
            UpdateEventInput {
                start_at: Some(new_start),
                end_at: Some(new_start + Duration::hours(1)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let res = sync(&e, win, &[occurrence(OLD_EXT, "Work", orig_start)], &[]).await;
    assert_eq!(res.writebacks.len(), 1);
    assert_eq!(res.writebacks[0].op, "update");

    // EventKit applies the move and acks with the new occurrence-encoded ID.
    let counts = ack(&e, vec![ack_ok(&res.writebacks[0], NEW_EXT, "Engineering")]).await;
    assert_eq!(counts.applied, 1);
    let events = e
        .svc
        .list_events(e.ws, e.user, EventFilter::default())
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(
        (
            events[0].id,
            events[0].external_id.as_str(),
            events[0].calendar_name.as_str()
        ),
        (ev_id, NEW_EXT, "Engineering")
    );

    // A later Apple sync with the new ID updates the same row: no duplicate.
    sync(
        &e,
        win,
        &[occurrence(NEW_EXT, "Engineering", new_start)],
        &[],
    )
    .await;
    let events = e
        .svc
        .list_events(e.ws, e.user, EventFilter::default())
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(
        (events[0].id, events[0].external_id.as_str()),
        (ev_id, NEW_EXT)
    );
    e.close().await;
}

#[tokio::test]
async fn ack_edge_cases() {
    let Some(e) = new_env().await else { return };
    // Too many results is a client error; unknown IDs are skipped.
    let many = (0..101)
        .map(|_| WritebackAck {
            id: Uuid::new_v4(),
            ok: true,
            queued_at: Utc::now(),
            external_id: String::new(),
            calendar_name: String::new(),
            error: String::new(),
        })
        .collect();
    let res = e
        .svc
        .ack_eventkit_writebacks(e.ws, e.user, WritebackAckInput { results: many })
        .await;
    assert!(
        matches!(res, Err(vesper_core::error::AppError::Invalid { ref field, .. }) if field == "results")
    );
    let unknown = ack(
        &e,
        vec![WritebackAck {
            id: Uuid::new_v4(),
            ok: true,
            queued_at: Utc::now(),
            external_id: String::new(),
            calendar_name: String::new(),
            error: String::new(),
        }],
    )
    .await;
    assert_eq!(unknown, WritebackAckResult::default());

    // A create ack without Apple's identifier is refused.
    sync(
        &e,
        (
            Utc::now() - Duration::days(1),
            Utc::now() + Duration::days(1),
        ),
        &[],
        &[],
    )
    .await;
    e.svc
        .create_event(e.ws, e.user, new_event("Needs link", Utc::now()))
        .await
        .unwrap();
    let res = sync(
        &e,
        (
            Utc::now() - Duration::days(1),
            Utc::now() + Duration::days(1),
        ),
        &[],
        &[],
    )
    .await;
    let refused = e
        .svc
        .ack_eventkit_writebacks(
            e.ws,
            e.user,
            WritebackAckInput {
                results: vec![ack_ok(&res.writebacks[0], "", "")],
            },
        )
        .await;
    assert!(
        matches!(refused, Err(vesper_core::error::AppError::Invalid { ref field, .. }) if field == "external_id")
    );
    e.close().await;
}
