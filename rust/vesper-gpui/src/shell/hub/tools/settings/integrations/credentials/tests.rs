use super::*;
use std::cell::RefCell;
use std::time::Duration;

fn click(ui: &mut VisualTestContext, title: &'static str) {
    let bounds = ui
        .debug_bounds(title)
        .unwrap_or_else(|| panic!("Missing {title}"));
    ui.simulate_click(bounds.center(), Default::default());
    ui.run_until_parked();
}

fn settings(
    cx: &mut TestAppContext,
    mut respond: impl FnMut(Method, &str, Value) -> Value + 'static,
) -> (Entity<Workspace>, VisualTestContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1200.), px(860.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut s = Workspace::new(w, cx);
            s.client = Some(crate::live::settings_fixture(
                cx,
                move |method, path, body| match path {
                    "/api/v1/personas" | "/api/v1/chat-spaces" | "/api/v1/api-secrets" => json!({}),
                    _ => respond(method, path, body),
                },
            ));
            s.settings_page("secrets", w, cx);
            s
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    (view.unwrap(), ui)
}

fn credentials(sign_in: bool, name: &str) -> Value {
    json!({"key_configured":true,"sign_in_available":sign_in,"harness_keys_required":true,
        "known":[{"name":name}],"secrets":[{"name":name,"id":"existing"}]})
}

#[gpui::test]
fn manage_codex_polls_device_login_and_refreshes_models(cx: &mut TestAppContext) {
    let clock = cx.executor();
    let mut polls = 0;
    let (ws, mut ui) = settings(cx, move |method, path, body| match (method, path) {
        (Method::GET, "/api/v1/secrets") => credentials(true, "harness:openai"),
        (Method::POST, "/api/v1/sign-ins") => {
            assert_eq!(body, json!({"provider":"codex"}));
            json!({"id":"session","provider":"codex","status":"pending"})
        }
        (Method::GET, "/api/v1/sign-ins/session") => {
            polls += 1;
            if polls == 1 {
                json!({"id":"session","provider":"codex","status":"running","url":"https://auth.openai.com/codex/device","user_code":"TEST-CODE"})
            } else {
                json!({"id":"session","provider":"codex","status":"done"})
            }
        }
        (Method::GET, "/api/v1/chat-models") => json!([{"harness":"codex","available":true}]),
        _ => panic!("Unexpected {path}"),
    });
    click(&mut ui, "hub-Manage…");
    assert!(ui.debug_bounds("hub-Use API key…").is_some());
    click(&mut ui, "hub-Sign in with subscription");
    clock.advance_clock(Duration::from_secs(1));
    ui.run_until_parked();
    assert!(ui.debug_bounds("hub-Open sign-in page").is_some());
    click(&mut ui, "hub-Copy code");
    ui.update(|_, cx| {
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some("TEST-CODE")
        )
    });
    clock.advance_clock(Duration::from_secs(1));
    ui.run_until_parked();
    ui.read(|cx| {
        assert!(!ws.read(cx).sheet_open());
        assert_eq!(ws.read(cx).models[0]["available"], true);
    });
}

#[gpui::test]
fn api_key_without_runner_verifies_before_replacing_the_selected_credential(
    cx: &mut TestAppContext,
) {
    let writes = Rc::new(RefCell::new(Vec::new()));
    let recorded = writes.clone();
    let (ws, mut ui) = settings(cx, move |method, path, body| match (method, path) {
        (Method::GET, "/api/v1/secrets") => credentials(false, "harness:anthropic"),
        (Method::POST, "/api/v1/harness/claude-code/verify") => {
            recorded.borrow_mut().push(body);
            json!({"ok":true,"models":[{"id":"example"}]})
        }
        (Method::GET, "/api/v1/chat-models") => json!([]),
        _ => panic!("Unexpected {path}"),
    });
    click(&mut ui, "hub-Manage…");
    assert!(ui.debug_bounds("hub-Sign in with subscription").is_none());
    click(&mut ui, "hub-Use API key…");
    click(&mut ui, "hub-Verify and save");
    assert!(writes.borrow().is_empty());
    click(&mut ui, "hub-Close");
    click(&mut ui, "hub-Manage…");
    click(&mut ui, "hub-Use API key…");
    ui.simulate_input("  test-value  ");
    click(&mut ui, "hub-Verify and save");
    assert_eq!(
        *writes.borrow(),
        vec![json!({"kind":"api_key","credential":"test-value"})]
    );
    ui.read(|cx| assert!(!ws.read(cx).sheet_open()));
}

#[gpui::test]
fn callback_survives_poll_and_cancel_stops_the_runner(cx: &mut TestAppContext) {
    let clock = cx.executor();
    let writes = Rc::new(RefCell::new(Vec::new()));
    let recorded = writes.clone();
    let (ws, mut ui) = settings(cx, move |method, path, body| {
        if method != Method::GET {
            recorded
                .borrow_mut()
                .push((method.clone(), path.to_owned(), body.clone()));
        }
        match (method, path) {
            (Method::GET, "/api/v1/secrets") => credentials(true, "harness:google"),
            (Method::POST, "/api/v1/sign-ins") | (Method::GET, "/api/v1/sign-ins/login") => {
                json!({"id":"login","provider":"antigravity","status":"running","needs_code":true,"url":"https://accounts.google.com/o/oauth2/auth"})
            }
            (Method::POST, "/api/v1/sign-ins/login/code") => {
                json!({"id":"login","provider":"antigravity","status":"verifying"})
            }
            (Method::DELETE, "/api/v1/sign-ins/login") => Value::Null,
            _ => panic!("Unexpected {path}"),
        }
    });
    click(&mut ui, "hub-Manage…");
    assert!(ui.debug_bounds("hub-Use API key…").is_none());
    click(&mut ui, "hub-Sign in with Google");
    ui.simulate_input("http://localhost/callback?code=example");
    clock.advance_clock(Duration::from_secs(1));
    ui.run_until_parked();
    click(&mut ui, "hub-Submit code");
    ui.simulate_keystrokes("escape");
    ui.run_until_parked();
    clock.advance_clock(Duration::from_secs(2));
    ui.run_until_parked();
    ui.read(|cx| assert!(!ws.read(cx).sheet_open()));
    assert_eq!(
        *writes.borrow(),
        vec![
            (
                Method::POST,
                "/api/v1/sign-ins".into(),
                json!({"provider":"antigravity"})
            ),
            (
                Method::POST,
                "/api/v1/sign-ins/login/code".into(),
                json!({"code":"http://localhost/callback?code=example"})
            ),
            (Method::DELETE, "/api/v1/sign-ins/login".into(), Value::Null)
        ]
    );
}

#[test]
fn claude_only_accepts_its_own_login_and_session() {
    let login = Session {
        provider: PROVIDERS[1],
        id: "current".into(),
        workflow: false,
    };
    let mut value = json!({"id":"current","provider":"claude","status":"running","needs_code":true,"url":"https://claude.ai/oauth/authorize"});
    assert!(matches!(
        login.step(&value),
        Step::Open {
            paste_back: true,
            ..
        }
    ));
    for (key, bad) in [
        ("url", "http://claude.ai"),
        ("url", "https://claude.ai.example.org"),
        ("url", "file:///tmp/login"),
        ("id", "previous"),
        ("provider", "codex"),
        ("status", "failed"),
        ("status", "cancelled"),
    ] {
        let initial = value[key].take();
        value[key] = json!(bad);
        assert!(matches!(login.step(&value), Step::Failed { .. }));
        value[key] = initial;
    }
}

#[gpui::test]
fn first_setup_recovers_from_failed_sign_in_and_rejected_key(cx: &mut TestAppContext) {
    let (ws, mut ui) = settings(cx, |method, path, body| match (method, path) {
        (Method::GET, "/api/v1/secrets") => {
            json!({"key_configured":true,"harness_keys_required":true,
            "sign_in_available":true,"known":[{"name":"harness:openai"}],"secrets":[]})
        }
        (Method::POST, "/api/v1/sign-ins") => {
            json!({"id":"login","provider":"codex","status":"failed","error":"Timed out"})
        }
        (Method::POST, "/api/v1/harness/codex/verify") => {
            assert_eq!(body, json!({"kind":"api_key","credential":"example"}));
            json!({"ok":false,"error":"Unable to list models"})
        }
        _ => panic!("Unexpected {path}"),
    });
    click(&mut ui, "hub-Set up…");
    click(&mut ui, "hub-Sign in with subscription");
    click(&mut ui, "hub-Back to credentials");
    click(&mut ui, "hub-Use API key…");
    ui.simulate_input("example");
    click(&mut ui, "hub-Verify and save");
    assert!(ui.debug_bounds("hub-Verify and save").is_some());
    ui.read(|cx| {
        let s = ws.read(cx);
        assert!(s.sheet_open());
        assert!(s.hub.notice.is_none());
        assert!(array(s.hub.data("Credentials"), "secrets").is_empty());
    });
}

#[gpui::test]
fn host_login_only_verifies_existing_configuration(cx: &mut TestAppContext) {
    let (ws, mut ui) = settings(cx, |method, path, body| match (method, path) {
        (Method::GET, "/api/v1/secrets") => {
            json!({"key_configured":false,"harness_keys_required":false,
            "sign_in_available":false,"known":[{"name":"harness:openai"}],"secrets":[]})
        }
        (Method::POST, "/api/v1/harness/codex/verify") => {
            assert!(body.is_null());
            json!({"ok":true})
        }
        (Method::GET, "/api/v1/chat-models") => json!([]),
        _ => panic!("Unexpected {path}"),
    });
    click(&mut ui, "hub-Manage…");
    assert!(ui.debug_bounds("hub-Sign in with subscription").is_none());
    assert!(ui.debug_bounds("hub-Use API key…").is_none());
    click(&mut ui, "hub-Check connection");
    ui.read(|cx| assert!(!ws.read(cx).sheet_open()));
}

#[gpui::test]
fn runner_reconnect_enables_claude_code_submission(cx: &mut TestAppContext) {
    let mut online = false;
    let (ws, mut ui) = settings(cx, move |method, path, body| match (method, path) {
        (Method::GET, "/api/v1/secrets") => {
            let data = credentials(online, "harness:anthropic");
            online = true;
            data
        }
        (Method::POST, "/api/v1/sign-ins") => {
            assert_eq!(body, json!({"provider":"claude"}));
            json!({"id":"new-login","provider":"claude","status":"running","url":"https://claude.ai/oauth/authorize","needs_code":true})
        }
        (Method::POST, "/api/v1/sign-ins/new-login/code") => {
            assert_eq!(body, json!({"code":"sample-code"}));
            json!({"id":"new-login","provider":"claude","status":"done"})
        }
        (Method::GET, "/api/v1/chat-models") => json!([{"harness":"claude-code","available":true}]),
        _ => panic!("Unexpected {path}"),
    });
    click(&mut ui, "hub-Manage…");
    assert!(ui.debug_bounds("hub-Sign in with subscription").is_none());
    click(&mut ui, "hub-Refresh");
    click(&mut ui, "hub-Sign in with subscription");
    ui.simulate_input("sample-code");
    click(&mut ui, "hub-Submit code");
    ui.read(|cx| {
        assert!(!ws.read(cx).sheet_open());
        assert_eq!(ws.read(cx).models[0]["harness"], "claude-code");
    });
}

#[gpui::test]
fn manage_github_offers_token_and_device_sign_in(cx: &mut TestAppContext) {
    let (_, mut ui) = settings(cx, move |method, path, body| match (method, path) {
        (Method::GET, "/api/v1/secrets") => credentials(true, "git:pat"),
        (Method::POST, "/api/v1/sign-ins") => {
            assert_eq!(body, json!({"provider":"github"}));
            json!({"id":"dev","provider":"github","status":"running","url":"https://github.com/login/device","user_code":"EXAMPLE"})
        }
        (Method::DELETE, "/api/v1/sign-ins/dev") => Value::Null,
        _ => panic!("Unexpected {path}"),
    });
    click(&mut ui, "hub-Manage…");
    assert!(ui.debug_bounds("hub-Use token…").is_some());
    click(&mut ui, "hub-Sign in with GitHub");
    assert!(ui.debug_bounds("hub-Copy code").is_some());
    click(&mut ui, "hub-Cancel sign-in");
    assert!(!login_url(
        "github",
        "https://github.com/login/device-other"
    ));
}

#[gpui::test]
fn manage_custom_credential_keeps_name_and_scope(cx: &mut TestAppContext) {
    let writes = Rc::new(RefCell::new(Vec::new()));
    let recorded = writes.clone();
    let (ws, mut ui) = settings(cx, move |method, path, body| match (method, path) {
        (Method::GET, "/api/v1/secrets") => {
            let mut data = credentials(false, "db:staging");
            data["secrets"][0]["grants_scope"] = json!("db:migrate");
            data
        }
        (Method::PUT, "/api/v1/secrets") => {
            recorded.borrow_mut().push(body);
            json!({})
        }
        _ => panic!("Unexpected {path}"),
    });
    click(&mut ui, "hub-Manage…");
    ui.simulate_input("example");
    click(&mut ui, "hub-Save credential");
    assert_eq!(
        *writes.borrow(),
        vec![json!({"name":"db:staging","grants_scope":"db:migrate","value":"example"})]
    );
    ui.read(|cx| assert!(!ws.read(cx).sheet_open()));
}

#[gpui::test]
fn github_workflow_access_requires_consent_and_can_recover(cx: &mut TestAppContext) {
    let calls = Rc::new(RefCell::new(0));
    let log = calls.clone();
    let (_, mut ui) = settings(cx, move |method, path, body| match (method, path) {
        (Method::GET, "/api/v1/secrets") => credentials(true, "git:pat"),
        (Method::POST, "/api/v1/sign-ins") => {
            assert_eq!(body, json!({"provider":"github", "github_workflow": true}));
            *log.borrow_mut() += 1;
            if *log.borrow() == 1 {
                json!({"id":"dev","provider":"github","status":"failed","error":"Expired"})
            } else {
                json!({"id":"next","provider":"github","status":"running","url":"https://github.com/login/device","user_code":"EXAMPLE"})
            }
        }
        (Method::DELETE, "/api/v1/sign-ins/next") => Value::Null,
        _ => panic!("Unexpected {path}"),
    });
    click(&mut ui, "hub-Manage…");
    click(&mut ui, "hub-Workflow access…");
    assert_eq!(*calls.borrow(), 0);
    click(&mut ui, "hub-Continue to GitHub");
    click(&mut ui, "hub-Try again…");
    assert_eq!(*calls.borrow(), 1);
    click(&mut ui, "hub-Continue to GitHub");
    assert!(ui.debug_bounds("hub-Copy code").is_some());
    click(&mut ui, "hub-Cancel sign-in");
    assert_eq!(*calls.borrow(), 2);
}
