use super::*;
use std::cell::Cell;
use std::rc::Rc;

#[test]
fn task_mode_prompt_formatting_is_idempotent() {
    assert_eq!(
        format_task_mode_prompt("Watch PR #1286 CI"),
        "Set up a background task: Watch PR #1286 CI"
    );
    assert_eq!(
        format_task_mode_prompt("Set up a background task to watch PR #1286"),
        "Set up a background task to watch PR #1286"
    );
}

#[gpui::test]
fn stream_presence_header_suggestions_and_drawer_work_end_to_end(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let slept = Rc::new(Cell::new(0usize));
    let woken = Rc::new(Cell::new(0usize));
    let slept_c = slept.clone();
    let woken_c = woken.clone();
    let mut workspace = None;

    let handle = cx.open_window(size(px(1280.), px(850.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(true, w, cx);
            ws.hub.appearance.still = true;
            ws.update_personas(
                &json!({"personas":[
                    {"id":"persona-1","name":"Judy","is_default":true,"in_chat_list":true}
                ]}),
                w,
                cx,
            );
            let mut task = json!({
                "id": "task-1",
                "chat_id": "worker-chat-1",
                "parent_stream_chat_id": "stream-chat-1",
                "worker_persona_id": "persona-1",
                "surface": "persona_task",
                "lifetime": "standing",
                "title": "Watch PR #1286 CI",
                "status": "waiting_wake",
                "last_verdict": "quiet",
                "last_summary": "Rust lint & GPUI tests passed.",
                "spend_usd": 0.25,
                "max_spend_usd": 2.0
            });
            ws.client = Some(crate::live::documents_fixture(
                cx,
                move |method, path, body| match (method, path) {
                    (Method::POST, "/api/v1/personas/persona-1/stream") => json!({
                        "id": "stream-chat-1",
                        "title": "Judy",
                        "is_stream": true,
                        "stream_session_rolled_at": "2026-12-31T08:00:00Z"
                    }),
                    (Method::GET, "/api/v1/chats/stream-chat-1/tasks?include_finished=false") => {
                        json!({"tasks": [task]})
                    }
                    (Method::GET, "/api/v1/personas/persona-1/stream/suggestions") => json!({
                        "persona": {"id": "persona-1", "name": "Judy", "tone": "playful", "can_code": true},
                        "connected_sources": ["GitHub (vesper)", "Space: Vesper", "Knowledge"],
                        "tasks_enabled": true,
                        "suggestions": [
                            {
                                "id": "github-pr-watch",
                                "title": "Watch open PRs on vesper",
                                "description": "Ping only when CI fails or a review needs a reply.",
                                "why": "Connected: GitHub · vesper",
                                "trigger": "Trigger: pr_event",
                                "permissions": "Read-only",
                                "budget_cap": "$1.50 / wk",
                                "prompt": "Set up a background task to watch my open PRs on vesper."
                            },
                            {
                                "id": "repo-main-health",
                                "title": "Morning main-branch health check",
                                "description": "Stay quiet if green; report first failing commit if red.",
                                "why": "Connected: GitHub · vesper",
                                "trigger": "Weekdays · 9:00 AM",
                                "permissions": "Read-only",
                                "budget_cap": "$0.80 / wk",
                                "prompt": "Set up a background task for main-branch CI at 9am."
                            }
                        ]
                    }),
                    (Method::POST, "/api/v1/goals/task-1/sleep") => {
                        slept_c.set(slept_c.get() + 1);
                        task["status"] = json!("paused_user");
                        task.clone()
                    }
                    (Method::POST, "/api/v1/goals/task-1/wake") => {
                        woken_c.set(woken_c.get() + 1);
                        assert_eq!(body["run_now"], false);
                        task["status"] = json!("waiting_wake");
                        task.clone()
                    }
                    _ => json!({"items": []}),
                },
                |_| Vec::new(),
            ));
            ws
        });
        workspace = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });

    let ws = workspace.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();

    let click = |ui: &mut VisualTestContext, selector: &'static str| {
        let point = ui.debug_bounds(selector).expect(selector).center();
        ui.simulate_click(point, Default::default());
        ui.run_until_parked();
    };

    // Regular chat must NOT render the stream presence header or stream composer toggle.
    click(&mut ui, "section-Chats");
    assert!(ui.debug_bounds("stream-header").is_none());
    assert!(ui.debug_bounds("stream-composer-mode").is_none());

    // Open Judy's Persona Stream.
    click(&mut ui, "persona-stream-persona-1");
    assert!(ui.debug_bounds("stream-header").is_some());
    assert!(ui.debug_bounds("stream-empty-state").is_some());
    assert!(ui.debug_bounds("stream-composer-mode").is_some());
    assert!(
        ui.debug_bounds("stream-idea-empty-github-pr-watch")
            .is_some()
    );
    assert!(
        ui.debug_bounds("stream-idea-empty-repo-main-health")
            .is_some()
    );

    // Customize fills composer in Start task mode without sending.
    click(&mut ui, "stream-idea-tune-empty-github-pr-watch");
    assert!(ui.debug_bounds("stream-task-mode-banner").is_some());
    ui.read(|cx| {
        let s = ws.read(cx);
        let d = &s.pages[s.nav.current()];
        assert!(d.stream.task_mode);
        assert_eq!(
            d.editor.read(cx).value().as_ref(),
            "Set up a background task to watch my open PRs on vesper."
        );
        assert!(d.page.messages.is_empty());
    });

    // Dismiss removes the second suggestion card.
    click(&mut ui, "stream-idea-drop-empty-repo-main-health");
    assert!(
        ui.debug_bounds("stream-idea-empty-repo-main-health")
            .is_none()
    );

    // Open the Stream Tasks drawer and exercise Sleep -> Wake.
    click(&mut ui, "stream-tasks-btn");
    assert!(ui.debug_bounds("stream-drawer").is_some());
    assert!(ui.debug_bounds("stream-task-card-task-1").is_some());
    click(&mut ui, "stream-task-toggle-task-1");
    assert_eq!(slept.get(), 1);
    click(&mut ui, "stream-task-toggle-task-1");
    assert_eq!(woken.get(), 1);

    // Switch drawer tabs to Ideas and Context, then close.
    click(&mut ui, "stream-tab-ideas");
    assert!(
        ui.debug_bounds("stream-idea-drawer-github-pr-watch")
            .is_some()
    );
    click(&mut ui, "stream-tab-context");
    click(&mut ui, "stream-drawer-close");
    assert!(ui.debug_bounds("stream-drawer").is_none());
}

#[gpui::test]
fn stream_recovers_from_fetch_errors_and_renders_day_dividers(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let attempts = Rc::new(Cell::new(0usize));
    let attempts_c = attempts.clone();
    let mut workspace = None;

    let handle = cx.open_window(size(px(1280.), px(850.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(true, w, cx);
            ws.hub.appearance.still = true;
            ws.update_personas(
                &json!({"personas":[
                    {"id":"persona-1","name":"Iris","is_default":true,"in_chat_list":true}
                ]}),
                w,
                cx,
            );
            ws.client = Some(crate::live::documents_fixture_result(
                cx,
                move |method, path, _| match (method, path) {
                    (Method::POST, "/api/v1/personas/persona-1/stream") => Ok(json!({
                        "id": "stream-iris",
                        "title": "Iris",
                        "is_stream": true,
                        "stream_session_rolled_at": "2026-12-31T08:00:00Z"
                    })),
                    (Method::GET, "/api/v1/personas/persona-1/stream/suggestions") => {
                        attempts_c.set(attempts_c.get() + 1);
                        if attempts_c.get() == 1 {
                            Err("Unavailable")
                        } else {
                            Ok(json!({
                                "persona": {"id": "persona-1", "name": "Iris", "tone": "warm", "can_code": false},
                                "connected_sources": ["Mail", "Knowledge"],
                                "tasks_enabled": true,
                                "suggestions": [{
                                    "id": "mail-urgent",
                                    "title": "Watch travel disruptions",
                                    "description": "Catch flight delays in Mail.",
                                    "why": "Connected: Mail",
                                    "trigger": "Trigger: mail_matched",
                                    "permissions": "Read-only",
                                    "budget_cap": "$1.00 / wk",
                                    "prompt": "Set up a background task to watch travel disruptions."
                                }]
                            }))
                        }
                    }
                    (Method::GET, "/api/v1/chats/stream-iris/tasks?include_finished=false") => {
                        Ok(json!({"tasks": []}))
                    }
                    _ => Ok(json!({"items": []})),
                },
                |_| Vec::new(),
            ));
            ws
        });
        workspace = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });

    let ws = workspace.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();

    let click = |ui: &mut VisualTestContext, selector: &'static str| {
        let point = ui.debug_bounds(selector).expect(selector).center();
        ui.simulate_click(point, Default::default());
        ui.run_until_parked();
    };

    click(&mut ui, "section-Chats");
    click(&mut ui, "persona-stream-persona-1");

    // Failed suggestions fetch shows Retry and recovers on click.
    assert!(ui.debug_bounds("stream-retry-ideas").is_some());
    click(&mut ui, "stream-retry-ideas");
    assert!(ui.debug_bounds("stream-idea-empty-mail-urgent").is_some());

    // Populated multi-day stream renders day dividers and rollover pill.
    ui.update(|_, cx| {
        ws.update(cx, |s, cx| {
            let cur = s.nav.current();
            let d = &mut s.pages[cur];
            d.page.messages.push(model::Message {
                author: "You".into(),
                body: "Check flights yesterday".into(),
            });
            d.meta.push(json!({
                "id": "m-1",
                "role": "user",
                "created_at": "2026-12-30T16:00:00Z"
            }));
            d.page.messages.push(model::Message {
                author: "You".into(),
                body: "And check again today".into(),
            });
            d.meta.push(json!({
                "id": "m-2",
                "role": "user",
                "created_at": "2026-12-31T16:00:00Z"
            }));
            cx.notify();
        });
    });
    ui.run_until_parked();

    assert!(ui.debug_bounds("stream-empty-state").is_none());
    assert!(ui.debug_bounds("stream-rollover-pill").is_some());
    assert!(ui.debug_bounds("stream-day-divider-0").is_some());
    assert!(ui.debug_bounds("stream-day-divider-1").is_some());
}

#[gpui::test]
fn stream_omits_background_task_ribbon_and_respects_stream_opt_in(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let patched_stream = Rc::new(Cell::new(false));
    let patched_c = patched_stream.clone();
    let mut workspace = None;

    let handle = cx.open_window(size(px(1280.), px(850.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(true, w, cx);
            ws.hub.appearance.still = true;
            // Default persona has streams enabled implicitly; non-default stays hidden until opted in.
            let initial_personas = json!({"personas":[
                {"id":"persona-default","name":"Iris","is_default":true,"in_chat_list":true,"revision":1,"capabilities":{"code":false,"images":true}},
                {"id":"persona-other","name":"Judy","is_default":false,"in_chat_list":true,"stream_enabled":false,"revision":2,"capabilities":{"code":true,"images":true}}
            ]});
            ws.update_personas(&initial_personas, w, cx);
            ws.client = Some(crate::live::documents_fixture(
                cx,
                move |method, path, body| match (method, path) {
                    (Method::GET, "/api/v1/personas") => {
                        let enabled = patched_c.get();
                        json!({"personas":[
                            {"id":"persona-default","name":"Iris","is_default":true,"in_chat_list":true,"stream_enabled":true,"revision":1,"capabilities":{"code":false,"images":true}},
                            {"id":"persona-other","name":"Judy","is_default":false,"in_chat_list":true,"stream_enabled":enabled,"revision":if enabled { 3 } else { 2 },"capabilities":{"code":true,"images":true}}
                        ]})
                    }
                    (Method::PATCH, "/api/v1/personas/persona-other") => {
                        assert_eq!(body["revision"], 2);
                        assert_eq!(body["stream_enabled"], true);
                        patched_c.set(true);
                        json!({"id":"persona-other","name":"Judy","is_default":false,"in_chat_list":true,"stream_enabled":true,"revision":3,"capabilities":{"code":true,"images":true}})
                    }
                    (Method::POST, "/api/v1/personas/persona-default/stream") => json!({
                        "id": "stream-iris",
                        "title": "Iris",
                        "is_stream": true
                    }),
                    (Method::GET, "/api/v1/chats/stream-iris/tasks?include_finished=false") => {
                        json!({"tasks": [
                            {
                                "id": "task-running",
                                "chat_id": "worker-1",
                                "parent_stream_chat_id": "stream-iris",
                                "worker_persona_id": "persona-default",
                                "surface": "persona_task",
                                "lifetime": "standing",
                                "title": "Post weekday 8:00 AM daily briefing",
                                "status": "verifying",
                                "spend_usd": 0.0,
                                "max_spend_usd": 1.0
                            },
                            {
                                "id": "task-needs",
                                "chat_id": "worker-2",
                                "parent_stream_chat_id": "stream-iris",
                                "worker_persona_id": "persona-default",
                                "surface": "persona_task",
                                "lifetime": "standing",
                                "title": "Review dentist reply",
                                "status": "paused_needs_you",
                                "spend_usd": 0.1,
                                "max_spend_usd": 1.0
                            }
                        ]})
                    }
                    (Method::GET, "/api/v1/personas/persona-default/stream/suggestions") => {
                        json!({"suggestions": [], "connected_sources": [], "tasks_enabled": true})
                    }
                    _ => json!({"items": []}),
                },
                |_| Vec::new(),
            ));
            ws
        });
        workspace = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });

    let _ws = workspace.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();

    let click = |ui: &mut VisualTestContext, selector: &'static str| {
        let point = ui.debug_bounds(selector).expect(selector).center();
        ui.simulate_click(point, Default::default());
        ui.run_until_parked();
    };

    // Only the default persona appears under Persona Streams before opt-in.
    click(&mut ui, "section-Chats");
    assert!(ui.debug_bounds("persona-stream-persona-default").is_some());
    assert!(ui.debug_bounds("persona-stream-persona-other").is_none());

    // Open the stream with both a running and needs-you task: neither top ribbon renders,
    // while the stream header and tasks drawer still show the tasks.
    click(&mut ui, "persona-stream-persona-default");
    assert!(ui.debug_bounds("stream-header").is_some());
    assert!(ui.debug_bounds("stream-working-ribbon").is_none());
    assert!(ui.debug_bounds("stream-attention-ribbon").is_none());
    click(&mut ui, "stream-tasks-btn");
    assert!(ui.debug_bounds("stream-task-card-task-running").is_some());
    assert!(ui.debug_bounds("stream-task-card-task-needs").is_some());

    // Opt Judy in via the Persona Streams manage shortcut -> Settings -> Personas toggle.
    click(&mut ui, "persona-streams-manage");
    click(&mut ui, "persona-row-persona-other");
    click(&mut ui, "persona-capability-stream_enabled");
    click(&mut ui, "hub-Confirm");
    assert!(patched_stream.get());

    // Judy now appears under Persona Streams in the sidebar.
    click(&mut ui, "section-Chats");
    assert!(ui.debug_bounds("persona-stream-persona-other").is_some());
}
