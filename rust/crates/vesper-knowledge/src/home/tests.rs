//! Tests for the Home service, including a Summary test for the calendar and
//! mail fakes.

use std::sync::Arc;

use chrono::{DateTime, Duration, FixedOffset, TimeZone, Utc};
use futures_util::future::BoxFuture;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::{seed, testdb};

use super::ports::*;
use super::service::*;

fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<FixedOffset> {
    FixedOffset::east_opt(0)
        .unwrap()
        .with_ymd_and_hms(y, mo, d, h, mi, 0)
        .unwrap()
}

#[test]
fn pacific_home_uses_local_hour_date_and_daylight_saving_boundaries() {
    let zone = chrono_tz::America::Los_Angeles;
    let local = |month, day, hour, minute| {
        Utc.with_ymd_and_hms(2026, month, day, hour, minute, 0)
            .unwrap()
            .with_timezone(&zone)
    };
    let greeting = |now| build_greeting("Liam Murphy", now, LENS_ALL, None, &Counts::default());
    let morning = greeting(local(12, 16, 15, 23));
    assert_eq!(morning.headline, "Good morning, Liam.");
    assert_eq!(morning.date_kicker, "WEDNESDAY, 16 DECEMBER  ·  07:23");
    let evening = greeting(local(12, 16, 1, 0));
    assert_eq!(evening.headline, "Good evening, Liam.");
    assert_eq!(evening.date_kicker, "TUESDAY, 15 DECEMBER  ·  17:00");
    for (month, day, hours) in [(3, 8, 23), (11, 1, 25), (12, 16, 24)] {
        let now = local(month, day, 15, 23);
        let (start, end) = day_bounds(&now).unwrap();
        assert_eq!(end - start, Duration::hours(hours));
        assert_eq!(start.with_timezone(&zone).date_naive(), now.date_naive());
        assert_eq!(
            end.with_timezone(&zone).date_naive(),
            now.date_naive().succ_opt().unwrap()
        );
    }
}

#[test]
fn build_greeting_matches_lens_and_state() {
    let morning = at(2026, 12, 5, 9, 18);
    let next_ev = EventSummary {
        id: Uuid::nil(),
        title: "Standup".into(),
        start_at: at(2026, 12, 5, 10, 0).with_timezone(&Utc),
        end_at: at(2026, 12, 5, 10, 30).with_timezone(&Utc),
        all_day: false,
        location: String::new(),
        calendar_name: String::new(),
        calendar_color: String::new(),
        is_next: true,
    };

    let g = build_greeting(
        "Liam Murphy",
        morning,
        LENS_ALL,
        Some(&next_ev),
        &Counts {
            active_runs: 2,
            total_waiting: 4,
            ..Counts::default()
        },
    );
    assert!(
        g.headline.contains("Good morning, Liam") && g.headline.contains("Standup at 10:00"),
        "{g:?}"
    );
    assert!(
        g.tail.contains("2 runs are active") && g.tail.contains("4 items need you"),
        "{g:?}"
    );
    assert_eq!(g.date_kicker, "SATURDAY, 5 DECEMBER  ·  09:18");

    let g = build_greeting(
        "Liam",
        morning,
        LENS_ENGINEERING,
        Some(&next_ev),
        &Counts {
            active_runs: 1,
            pending_pushes: 1,
            ..Counts::default()
        },
    );
    assert!(
        g.headline.contains("Ready to ship, Liam") && g.tail_tone == "warning",
        "{g:?}"
    );
    assert!(g.date_kicker.ends_with("SHIP MODE"));

    let evening = at(2026, 12, 5, 18, 30);
    let g = build_greeting(
        "Liam",
        evening,
        LENS_PERSONAL,
        None,
        &Counts {
            today_reminders: 2,
            ..Counts::default()
        },
    );
    assert!(
        g.headline.contains("Good evening, Liam") && g.tail.contains("2 reminders due"),
        "{g:?}"
    );

    // Edge cases.
    let calm = build_greeting(
        "Local user",
        at(2026, 12, 5, 2, 0),
        LENS_ALL,
        None,
        &Counts::default(),
    );
    assert_eq!(calm.headline, "Good evening.");
    assert_eq!(calm.tail, "Everything looks calm today.");
}

#[test]
fn lens_helpers() {
    assert_eq!(normalize_lens(" Personal "), LENS_PERSONAL);
    assert_eq!(normalize_lens("nope"), LENS_ALL);
    assert!(category_matches_lens("general", LENS_ENGINEERING));
    assert!(category_matches_lens("", LENS_PERSONAL));
    assert!(!category_matches_lens("engineering", LENS_PERSONAL));
    assert!(category_matches_lens("engineering", LENS_ALL));
}

struct Apps;

impl CustomAppsProvider for Apps {
    fn evaluate_home_feed<'a>(
        &'a self,
        _ws: Uuid,
        _user: Uuid,
    ) -> BoxFuture<'a, Result<HomeFeed, AppError>> {
        Box::pin(async move {
            let card = HomeFeedCard {
                id: "app:budget-home".into(),
                app_id: Uuid::nil(),
                slug: "budget-home".into(),
                app_name: "Budget".into(),
                category: "personal".into(),
                kind: "metric".into(),
                title: "Rent due in 3 days".into(),
                subtitle: String::new(),
                metric_value: "$2,000".into(),
                metric_delta: String::new(),
                items: vec![],
                sparkline: vec![1.0, 2.0, 3.0],
                accent: "green".into(),
                href: "/apps/budget-home".into(),
                actions: vec![],
                priority: 70,
                updated_at: Utc::now(),
            };
            let app = HomeFeedApp {
                slug: "budget-home".into(),
                name: "Budget".into(),
                home_feed: Some(HomeFeedSpec {
                    category: "personal".into(),
                    accent: "green".into(),
                }),
            };
            Ok((vec![card], vec![app]))
        })
    }
}

async fn setup() -> Option<(testdb::TestDb, Uuid, Uuid)> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    seed::run(&db.pool, &seed::Options::default(), |_| {
        Ok::<_, std::convert::Infallible>("test-hash".to_string())
    })
    .await
    .unwrap();
    let me = vesper_db::identity::get_local_user(&db.pool)
        .await
        .unwrap()
        .unwrap();
    Some((db, me.workspace_id, me.id))
}

#[tokio::test]
async fn cards_lens_filtering_and_custom_app_feed() {
    let Some((db, ws, user)) = setup().await else {
        return;
    };
    let svc = Service::new(db.pool.clone()).with_custom_apps(Arc::new(Apps));

    let post = |title: &str| PostCardInput {
        source: "persona".into(),
        source_id: "judy-pr-check".into(),
        source_label: "Judy".into(),
        category: "engineering".into(),
        kind: "alert".into(),
        title: title.into(),
        priority: 90,
        ttl_hours: Some(12.0),
        ..PostCardInput::default()
    };
    let c1 = svc
        .post_card(ws, user, post("PR #824 needs review"))
        .await
        .unwrap();
    let c2 = svc
        .post_card(ws, user, post("PR #824 ready to push"))
        .await
        .unwrap();
    assert!(
        c1.id == c2.id && c2.title == "PR #824 ready to push",
        "{c1:?} {c2:?}"
    );
    assert!(c2.dismissible && c2.expires_at.is_some());

    let now = at(2026, 12, 5, 10, 0);

    let all = svc.summary(ws, user, "Liam", LENS_ALL, now).await.unwrap();
    assert!(
        all.cards.len() == 2
            && all.cards[0].title == "PR #824 ready to push"
            && all.cards[1].metric_value == "$2,000",
        "{:?}",
        all.cards
    );
    assert_eq!(all.home_apps.len(), 1);
    assert_eq!(all.home_apps[0].href, "/apps/budget-home");

    let pers = svc
        .summary(ws, user, "Liam", LENS_PERSONAL, now)
        .await
        .unwrap();
    assert!(
        pers.cards.len() == 1 && pers.cards[0].source_slug == "budget-home",
        "{:?}",
        pers.cards
    );
    assert!(!pers.cards[0].dismissible);

    let eng = svc
        .summary(ws, user, "Liam", LENS_ENGINEERING, now)
        .await
        .unwrap();
    assert!(
        eng.cards.len() == 1 && eng.cards[0].id == c2.id,
        "{:?}",
        eng.cards
    );

    let card_id = Uuid::parse_str(&c2.id).unwrap();
    svc.dismiss_card(ws, user, card_id).await.unwrap();
    let after = svc
        .summary(ws, user, "Liam", LENS_ENGINEERING, now)
        .await
        .unwrap();
    assert!(after.cards.is_empty(), "{:?}", after.cards);
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM home_cards WHERE id = $1")
        .bind(card_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
    assert!(matches!(
        svc.dismiss_card(ws, user, card_id).await,
        Err(AppError::NotFound)
    ));
    db.close().await;
}

#[tokio::test]
async fn post_card_validates_and_defaults() {
    let Some((db, ws, user)) = setup().await else {
        return;
    };
    let svc = Service::new(db.pool.clone());
    let bad = |f: fn(&mut PostCardInput)| {
        let mut p = PostCardInput {
            title: "t".into(),
            ..PostCardInput::default()
        };
        f(&mut p);
        p
    };
    for p in [
        bad(|p| p.title = "  ".into()),
        bad(|p| p.source = "robot".into()),
        bad(|p| p.category = "x".into()),
        bad(|p| p.kind = "x".into()),
        bad(|p| p.accent = "mauve".into()),
        bad(|p| p.href = "https://x".into()),
        bad(|p| p.priority = 101),
        bad(|p| p.title = "x".repeat(161)),
    ] {
        assert!(matches!(
            svc.post_card(ws, user, p).await,
            Err(AppError::Invalid { .. })
        ));
    }

    let c = svc
        .post_card(
            ws,
            user,
            PostCardInput {
                title: " Hi ".into(),
                items: (0..10)
                    .map(|i| CardItem {
                        label: format!("i{i}"),
                        ..CardItem::default()
                    })
                    .collect(),
                sparkline: (0..30).map(f64::from).collect(),
                actions: vec![CardAction::default(); 5],
                ..PostCardInput::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (
            c.source.as_str(),
            c.category.as_str(),
            c.kind.as_str(),
            c.priority
        ),
        ("persona", "general", "list", 50)
    );
    assert_eq!(
        (c.items.len(), c.sparkline.len(), c.actions.len()),
        (8, 24, 3)
    );
    assert_eq!(c.sparkline[0], 6.0);
    let ttl = c.expires_at.unwrap() - Utc::now();
    assert!(
        ttl > Duration::hours(23) && ttl <= Duration::hours(24),
        "default persona ttl: {ttl}"
    );

    // ttl_hours <= 0 means no expiry; non-persona sources default to none.
    let none = svc
        .post_card(
            ws,
            user,
            PostCardInput {
                title: "n".into(),
                ttl_hours: Some(0.0),
                ..PostCardInput::default()
            },
        )
        .await
        .unwrap();
    assert!(none.expires_at.is_none());
    let sys = svc
        .post_card(
            ws,
            user,
            PostCardInput {
                title: "s".into(),
                source: "system".into(),
                ..PostCardInput::default()
            },
        )
        .await
        .unwrap();
    assert!(sys.expires_at.is_none());

    // Expired cards aren't listed.
    let gone = svc
        .post_card(
            ws,
            user,
            PostCardInput {
                title: "old".into(),
                expires_at: Some(Utc::now() - Duration::hours(1)),
                ..PostCardInput::default()
            },
        )
        .await
        .unwrap();
    let (cards, apps) = svc.list_cards(ws, user, "all").await.unwrap();
    assert!(cards.iter().all(|c| c.id != gone.id) && apps.is_empty());
    db.close().await;
}

#[tokio::test]
async fn summary_excludes_cleared_inbox_notifications() {
    let Some((db, ws, user)) = setup().await else {
        return;
    };
    let svc = Service::new(db.pool.clone());
    // list_inbox.sql only returns approvals within 14 days of the database clock.
    let now = Utc::now().fixed_offset();

    // An approved PR is an open inbox item.
    sqlx::query(
        "INSERT INTO github_pr_approvals (workspace_id, repository, number, title, url, approver, approved_at)
         VALUES ($1, 'acme/app', 42, 'Ship inbox check', 'https://github.com/acme/app/pull/42', 'ana', $2)",
    )
    .bind(ws)
    .bind(now.with_timezone(&Utc) - Duration::hours(1))
    .execute(&db.pool)
    .await
    .unwrap();

    let before = svc.summary(ws, user, "Liam", LENS_ALL, now).await.unwrap();
    let inbox: Vec<&WaitingItem> = before
        .waiting_items
        .iter()
        .filter(|i| i.kind == "inbox")
        .collect();
    assert!(
        !inbox.is_empty(),
        "expected inbox items: {:?}",
        before.waiting_items
    );
    assert_eq!(inbox[0].category, "engineering");
    let ids: Vec<String> = inbox.iter().map(|i| i.target_id.clone()).collect();

    // Engineering items stay out of the Personal lens.
    let pers = svc
        .summary(ws, user, "Liam", LENS_PERSONAL, now)
        .await
        .unwrap();
    assert!(pers.waiting_items.iter().all(|i| i.kind != "inbox"));

    sqlx::query(
        "INSERT INTO inbox_reads (user_id,item_id,read_at)
         SELECT $1::uuid, unnest($2::text[]), clock_timestamp()
         ON CONFLICT (user_id,item_id) DO UPDATE SET read_at=clock_timestamp()",
    )
    .bind(user)
    .bind(&ids)
    .execute(&db.pool)
    .await
    .unwrap();

    let after = svc.summary(ws, user, "Liam", LENS_ALL, now).await.unwrap();
    assert!(
        after.waiting_items.iter().all(|i| i.kind != "inbox"),
        "cleared inbox items still on Home: {:?}",
        after.waiting_items
    );
    assert_eq!(after.counts.approvals, after.counts.pending_pushes);
    db.close().await;
}

struct Cal {
    now: DateTime<Utc>,
}

impl CalendarProvider for Cal {
    fn list_events<'a>(
        &'a self,
        _ws: Uuid,
        _user: Uuid,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<CalendarEvent>, AppError>> {
        Box::pin(async move {
            assert_eq!((end - start, limit), (Duration::hours(24), 30));
            let ev = |title: &str, all_day: bool, from: i64, to: i64| CalendarEvent {
                id: Uuid::new_v4(),
                title: title.into(),
                start_at: self.now + Duration::hours(from),
                end_at: self.now + Duration::hours(to),
                all_day,
                location: String::new(),
                calendar_name: "Work".into(),
                calendar_color: String::new(),
            };
            Ok(vec![
                ev("Holiday", true, -5, 19),
                ev("Earlier", false, -3, -2),
                ev("Standup", false, 1, 2),
            ])
        })
    }

    fn list_open_reminders<'a>(
        &'a self,
        _ws: Uuid,
        _user: Uuid,
        _limit: usize,
    ) -> BoxFuture<'a, Result<Vec<CalendarReminder>, AppError>> {
        Box::pin(async move {
            let rem = |title: &str, due: Option<Duration>| CalendarReminder {
                id: Uuid::new_v4(),
                title: title.into(),
                due_at: due.map(|d| self.now + d),
                list_name: "Home".into(),
                priority: 1,
            };
            Ok(vec![
                rem("Late", Some(Duration::days(-2))),
                rem("Today", Some(Duration::hours(2))),
                rem("Someday", None),
                rem("Next week", Some(Duration::days(7))),
            ])
        })
    }

    fn list_proposals<'a>(
        &'a self,
        _ws: Uuid,
        _user: Uuid,
        status: &'a str,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<CalendarProposal>, AppError>> {
        Box::pin(async move {
            assert_eq!((status, limit), ("pending", 20));
            Ok(vec![
                CalendarProposal {
                    id: Uuid::new_v4(),
                    payload: br#"{"title":" Lunch "}"#.to_vec(),
                    reason: "r".into(),
                },
                CalendarProposal {
                    id: Uuid::new_v4(),
                    payload: b"{}".to_vec(),
                    reason: "Dentist".into(),
                },
                CalendarProposal {
                    id: Uuid::new_v4(),
                    payload: vec![],
                    reason: String::new(),
                },
            ])
        })
    }

    fn get_focus_state<'a>(
        &'a self,
        _ws: Uuid,
        _user: Uuid,
    ) -> BoxFuture<'a, Result<CalendarFocusState, AppError>> {
        Box::pin(async move {
            Ok(CalendarFocusState {
                active: true,
                mode: "Deep Work".into(),
            })
        })
    }
}

struct Mail;

impl MailProvider for Mail {
    fn list_due_followups<'a>(
        &'a self,
        _ws: Uuid,
        _user: Uuid,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<MailFollowup>, AppError>> {
        Box::pin(async move {
            assert_eq!(limit, 20);
            Ok(vec![
                MailFollowup {
                    id: Uuid::new_v4(),
                    subject: "Re: quote".into(),
                },
                MailFollowup {
                    id: Uuid::new_v4(),
                    subject: "  ".into(),
                },
            ])
        })
    }
}

#[tokio::test]
async fn summary_uses_calendar_and_mail_providers() {
    let Some((db, ws, user)) = setup().await else {
        return;
    };
    let now = at(2026, 12, 5, 10, 0);
    let svc = Service::new(db.pool.clone())
        .with_calendar(Arc::new(Cal {
            now: now.with_timezone(&Utc),
        }))
        .with_mail(Arc::new(Mail));

    let s = svc.summary(ws, user, "Liam", LENS_ALL, now).await.unwrap();
    assert_eq!(s.today_events.len(), 3);
    let next = s.next_event.as_ref().expect("next event");
    assert_eq!(next.title, "Standup");
    assert_eq!(s.today_events.iter().filter(|e| e.is_next).count(), 1);
    assert_eq!(
        (s.counts.overdue_reminders, s.counts.today_reminders),
        (1, 1)
    );
    assert_eq!(s.today_reminders.len(), 3, "overdue, today, and undated");
    assert!(s.today_reminders[0].overdue);
    assert_eq!(
        (s.counts.calendar_proposals, s.counts.mail_followups),
        (3, 2)
    );
    assert_eq!(
        s.focus,
        FocusSummary {
            active: true,
            name: "Deep Work".into()
        }
    );
    // 2 reminders + 3 proposals + 2 followups = 7 waiting, none from the DB.
    assert_eq!(s.counts.total_waiting, 7);
    let titles: Vec<&str> = s.waiting_items.iter().map(|i| i.title.as_str()).collect();
    assert!(
        titles.contains(&"Mail follow-up due")
            && titles.contains(&"Lunch")
            && titles.contains(&"Dentist")
            && titles.contains(&"Calendar proposal"),
        "{titles:?}"
    );
    let late = s.waiting_items.iter().find(|i| i.title == "Late").unwrap();
    assert_eq!(
        (late.tone.as_str(), late.subtitle.as_str()),
        ("danger", "Reminder · Overdue · Home")
    );
    assert!(
        s.greeting.headline.contains("Standup at 10:00")
            || s.greeting.headline.contains("Standup at"),
        "{:?}",
        s.greeting
    );

    // Engineering hides all of the personal items.
    let eng = svc
        .summary(ws, user, "Liam", LENS_ENGINEERING, now)
        .await
        .unwrap();
    assert!(eng.waiting_items.is_empty());
    assert_eq!(eng.counts.mail_followups, 2);

    // The cap keeps Home glanceable.
    assert!(s.waiting_items.len() <= 8);
    db.close().await;
}

#[tokio::test]
async fn summary_loads_chats_and_pending_pushes() {
    let Some((db, ws, user)) = setup().await else {
        return;
    };
    let svc = Service::new(db.pool.clone());
    let agent: Uuid = sqlx::query_scalar("INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Test Agent', 'test-agent') RETURNING id")
        .bind(ws).fetch_one(&db.pool).await.unwrap();
    let chat: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, repo_url, state, work_branches)
         VALUES ($1, 'Fix bug', $2, $3, 'claude', 'sonnet', 'https://github.com/acme/app.git', 'running', ARRAY['', 'feat/x']) RETURNING id",
    )
    .bind(ws).bind(user).bind(agent).fetch_one(&db.pool).await.unwrap();
    let now = at(2026, 12, 5, 10, 0);

    let s = svc.summary(ws, user, "Liam", LENS_ALL, now).await.unwrap();
    assert_eq!(s.counts.active_runs, 1);
    assert_eq!(s.active_runs[0].branch, "feat/x");
    assert_eq!(s.recent_coding_chats[0].repo_label, "feat/x");
    assert_eq!(s.recent_coding_chats[0].chat_id, chat);

    let pers = svc
        .summary(ws, user, "Liam", LENS_PERSONAL, now)
        .await
        .unwrap();
    assert_eq!(pers.counts.active_runs, 1);
    assert!(pers.active_runs.is_empty() && pers.recent_coding_chats.is_empty());

    // The same query shape the store uses for a pending push.
    sqlx::query(
        "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state)
         VALUES ($1, $2, $3, $4, 'https://github.com/acme/app.git', 'feat/x', 'Ship it', 'pending')",
    )
    .bind(ws).bind(user).bind(chat).bind(agent).execute(&db.pool).await.unwrap();
    let s = svc
        .summary(ws, user, "Liam", LENS_ENGINEERING, now)
        .await
        .unwrap();
    assert_eq!((s.counts.pending_pushes, s.counts.approvals), (1, 1));
    assert_eq!(s.pending_pushes[0].chat_title, "Fix bug");
    let w = s
        .waiting_items
        .iter()
        .find(|i| i.kind == "push_request")
        .expect("push waiting item");
    assert_eq!(w.title, "Approve push: Ship it");
    assert_eq!(w.subtitle, "Branch feat/x · Fix bug");
    assert_eq!(w.href, format!("/chat/{chat}"));
    db.close().await;
}
