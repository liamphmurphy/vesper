//! Exercise the real multipart encoder and chat POST against a disposable
//! loopback endpoint. No CLI or provider account is needed.
use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use vesper_client_api::client::ApiAuthMethod;

fn receive(listener: &TcpListener, expected: &str, status: &str, response: &str) -> Vec<u8> {
    receive_method(listener, "POST", expected, status, response)
}

fn receive_method(
    listener: &TcpListener,
    method: &str,
    expected: &str,
    status: &str,
    response: &str,
) -> Vec<u8> {
    let (mut socket, _) = listener.accept().unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut input = BufReader::new(&socket);
    let mut request = String::new();
    input.read_line(&mut request).unwrap();
    assert!(
        request.starts_with(&format!("{method} {expected} ")),
        "{request}"
    );
    let mut size = 0;
    loop {
        let mut line = String::new();
        assert!(input.read_line(&mut line).unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            size = value.trim().parse().unwrap();
        }
    }
    assert!(size > 0);
    let mut data = vec![0; size];
    input.read_exact(&mut data).unwrap();
    write!(socket,"HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{response}",response.len()).unwrap();
    data
}

#[tokio::test]
async fn attachment_retry_posts_once_with_original_options_for_every_harness() {
    let catalog = chat_catalog_fixture();
    for group in catalog.as_array().unwrap() {
        let harness = group["harness"].as_str().unwrap();
        let choice = &group["models"][0];
        let model = choice["id"].as_str().unwrap();
        let effort = choice["efforts"]
            .as_array()
            .unwrap()
            .last()
            .and_then(Value::as_str);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let http = VesperHttpClient::new(
            format!("http://{}", listener.local_addr().unwrap()),
            Some(ApiAuthMethod::Bearer {
                token: "fixture".into(),
            }),
        )
        .unwrap();
        let app = VesperAppRuntime::with_in_memory_stores(http, Default::default()).unwrap();
        let server = std::thread::spawn(move || {
            let path = "/api/v1/chat-attachments";
            let first = receive(&listener, path, "201 Created", r#"{"id":"a"}"#);
            let second = receive(&listener, path, "503 Unavailable", "{}");
            let retry = receive(&listener, path, "201 Created", r#"{"id":"b"}"#);
            assert!(String::from_utf8_lossy(&first).contains("first.csv"));
            for data in [second, retry] {
                assert!(String::from_utf8_lossy(&data).contains("second.csv"))
            }
            // Reject the message to stop before opening a live turn.
            let message = receive(
                &listener,
                "/api/v1/chats/demo/messages",
                "422 Unprocessable Entity",
                "{}",
            );
            serde_json::from_slice::<Value>(&message).unwrap()
        });
        let temp = tempfile::tempdir().unwrap();
        let paths = ["first.csv", "second.csv"].map(|name| {
            let p = temp.path().join(name);
            std::fs::write(&p, vec![b'x'; 180_000]).unwrap();
            Attachment::File(p)
        });
        let (events, rx) = async_channel::unbounded();
        let (stop, cancel) = async_channel::bounded(1);
        let send = |uploaded| Intent::Send {
            text: "check".into(),
            edit: false,
            options: Box::new(Choices {
                files: paths.to_vec(),
                model: Some(model.into()),
                harness: Some(harness.into()),
                effort: effort.map(String::from),
                research: true,
                context_refs: vec![json!({"id":"doc"})],
                ..Default::default()
            }),
            delivery: Some(Delivery {
                id: "test".into(),
                uploaded,
                cancel: cancel.clone(),
            }),
        };
        let mut id = Some("demo".to_string());
        assert!(
            run(&app, &mut id, send(vec![]), &events, None)
                .await
                .is_err()
        );
        let mut receipts = Vec::new();
        let mut progress = false;
        while let Ok(update) = rx.try_recv() {
            match update {
                Update::Uploading { bytes, total, .. } => progress |= bytes > 0 && bytes < total,
                Update::Uploaded(id) => receipts.push(id),
                _ => panic!("Message sent before all files uploaded"),
            }
        }
        assert!(progress);
        assert_eq!(receipts, ["a"]);
        assert!(
            run(&app, &mut id, send(receipts), &events, None)
                .await
                .is_err()
        );
        let payload = server.join().unwrap();
        let mut expected = json!({
            "body":"check", "harness":harness, "model":model,
            "delivery_id":"test","attachment_ids":["a","b"], "research":true, "context_refs":[{"id":"doc"}]
        });
        if let Some(value) = effort {
            expected["effort"] = json!(value);
        }
        assert_eq!(payload, expected);
        let mut rejected = false;
        while let Ok(update) = rx.try_recv() {
            rejected |= matches!(update, Update::Rejected);
        }
        assert!(rejected);
        stop.try_send(()).unwrap();
        assert_eq!(
            run(
                &app,
                &mut id,
                send(vec!["a".into(), "b".into()]),
                &events,
                None
            )
            .await
            .map(|_| ()),
            Err("Send canceled")
        );
    }
}

#[tokio::test]
async fn incoming_text_is_delivered_while_status_request_is_stalled() {
    use vesper_client_store::sse_monitors::sse::se_parse_sse_line;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http =
        VesperHttpClient::new(format!("http://{}", listener.local_addr().unwrap()), None).unwrap();
    let app = VesperAppRuntime::with_in_memory_stores(http, Default::default()).unwrap();
    let (tx, rx) = tokio::sync::broadcast::channel(8);
    let (events, received) = async_channel::unbounded();
    let (commands, pending) = async_channel::bounded(1);
    let mut online = true;
    let mut hints = rx.resubscribe();
    let observer =
        observe_until_command(&app, "chat", rx, &events, &pending, &mut online, &mut hints);
    tokio::pin!(observer);
    let (_slow_request, _) = tokio::select! {
        _ = &mut observer => panic!("observer stopped before the request"),
        result = timeout(Duration::from_secs(2),listener.accept()) => result.unwrap().unwrap(),
    };
    for id in ["other", "chat"] {
        let frame = json!({"type":"chat.delta","chat_id":id,"run_id":"run","turn_id":"turn","seq":1,"delta":"Hello"});
        let event = se_parse_sse_line(format!("data: {frame}")).unwrap();
        tx.send(SseEvent::Server(Box::new(event))).unwrap();
    }
    tokio::select! {
        _ = &mut observer => panic!("observer stopped before the text"),
        update = timeout(Duration::from_millis(50), received.recv()) => {
            let Update::Text(delta) = update.unwrap().unwrap() else { panic!("expected text") };
            assert_eq!((delta.chat_id.as_str(),delta.delta.as_str()),("chat","Hello"));
        }
    }
    // Interrupt must be actionable before the original run settles.
    commands
        .try_send(Intent::Send {
            text: "Interrupt".into(),
            options: Box::default(),
            edit: false,
            delivery: None,
        })
        .unwrap();
    assert!(matches!(
        timeout(Duration::from_millis(100), observer).await,
        Ok(Ok(Some(Intent::Send { .. })))
    ));
}

#[tokio::test]
async fn watch_stream_debounces_transient_sse_disconnects() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http =
        VesperHttpClient::new(format!("http://{}", listener.local_addr().unwrap()), None).unwrap();
    let app = VesperAppRuntime::with_in_memory_stores(http, Default::default()).unwrap();
    let (sse_tx, sse_rx) = tokio::sync::broadcast::channel(16);
    let (changes_tx, changes_rx) = async_channel::unbounded();
    let grace = Duration::from_millis(60);
    let task = tokio::spawn(async move {
        network::watch_stream(&app, sse_rx, changes_tx, grace).await;
    });

    // Brief disconnect followed by reconnect within grace never reports offline.
    sse_tx
        .send(SseEvent::Disconnected {
            reason: "proxy reset".into(),
            retry_in_ms: 500,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    sse_tx
        .send(SseEvent::Connected { reconnected: true })
        .unwrap();
    let next = loop {
        let change = timeout(Duration::from_millis(200), changes_rx.recv())
            .await
            .unwrap()
            .unwrap();
        if let Change::Online(flag) = change {
            break flag;
        }
    };
    assert!(
        next,
        "transient reconnect must not flash Change::Online(false)"
    );

    // Sustained disconnect past grace reports offline once, then recovers on reconnect.
    sse_tx
        .send(SseEvent::Disconnected {
            reason: "network down".into(),
            retry_in_ms: 500,
        })
        .unwrap();
    let offline = loop {
        let change = timeout(Duration::from_millis(300), changes_rx.recv())
            .await
            .unwrap()
            .unwrap();
        if let Change::Online(flag) = change {
            break flag;
        }
    };
    assert!(!offline);

    // Subsequent disconnect retries while already offline do not emit duplicates.
    sse_tx
        .send(SseEvent::Disconnected {
            reason: "still down".into(),
            retry_in_ms: 1_000,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(90)).await;
    sse_tx
        .send(SseEvent::Connected { reconnected: true })
        .unwrap();
    let recovered = loop {
        let change = timeout(Duration::from_millis(200), changes_rx.recv())
            .await
            .unwrap()
            .unwrap();
        if let Change::Online(flag) = change {
            break flag;
        }
    };
    assert!(recovered);

    drop(sse_tx);
    let _ = timeout(Duration::from_millis(200), task).await;
}

#[tokio::test]
async fn observe_debounces_transient_sse_disconnect_during_streaming() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http =
        VesperHttpClient::new(format!("http://{}", listener.local_addr().unwrap()), None).unwrap();
    let app = VesperAppRuntime::with_in_memory_stores(http, Default::default()).unwrap();
    let (sse_tx, sse_rx) = tokio::sync::broadcast::channel(16);
    let (events_tx, events_rx) = async_channel::unbounded();
    let grace = Duration::from_millis(60);
    // Start online=false, establish connection via Connected so we don't trip
    // the pre-existing Disconnected check on the unstarted test runtime.
    let mut online = false;
    {
        let mut hints = sse_rx.resubscribe();
        let observer = observe_with_grace(
            &app,
            "chat",
            sse_rx,
            &events_tx,
            &mut online,
            grace,
            &mut hints,
        );
        tokio::pin!(observer);

        sse_tx
            .send(SseEvent::Connected { reconnected: false })
            .unwrap();
        let first = tokio::select! {
            _ = &mut observer => panic!("observer exited early"),
            u = timeout(Duration::from_millis(200), events_rx.recv()) => u.unwrap().unwrap(),
        };
        assert!(matches!(first, Update::Connection(true)));

        // Brief blip within grace window emits neither false nor redundant true.
        sse_tx
            .send(SseEvent::Disconnected {
                reason: "tailscale blip".into(),
                retry_in_ms: 500,
            })
            .unwrap();
        tokio::select! {
            _ = &mut observer => panic!("observer exited early"),
            _ = tokio::time::sleep(Duration::from_millis(20)) => {}
        }
        sse_tx
            .send(SseEvent::Connected { reconnected: true })
            .unwrap();
        tokio::select! {
            _ = &mut observer => panic!("observer exited early"),
            _ = tokio::time::sleep(Duration::from_millis(90)) => {}
        }
        assert!(
            events_rx.try_recv().is_err(),
            "transient blip must not emit Connection updates"
        );

        // Sustained disconnect past grace emits Connection(false), then Connected emits Connection(true).
        sse_tx
            .send(SseEvent::Disconnected {
                reason: "outage".into(),
                retry_in_ms: 500,
            })
            .unwrap();
        let down = tokio::select! {
            _ = &mut observer => panic!("observer exited early"),
            u = timeout(Duration::from_millis(300), events_rx.recv()) => u.unwrap().unwrap(),
        };
        assert!(matches!(down, Update::Connection(false)));

        sse_tx
            .send(SseEvent::Connected { reconnected: true })
            .unwrap();
        let up = tokio::select! {
            _ = &mut observer => panic!("observer exited early"),
            u = timeout(Duration::from_millis(200), events_rx.recv()) => u.unwrap().unwrap(),
        };
        assert!(matches!(up, Update::Connection(true)));

        drop(events_rx);
        let _ = timeout(Duration::from_millis(200), observer).await;
    }
    assert!(online);
}

#[tokio::test]
async fn observe_drains_buffered_sse_deltas_before_emitting_settled() {
    use vesper_client_store::sse_monitors::sse::se_parse_sse_line;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (sse_tx, sse_rx) = tokio::sync::broadcast::channel(16);
    let sse_tx_server = sse_tx.clone();
    let server = std::thread::spawn(move || {
        let respond = |expected_prefix: &str, body: &str| {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut input = BufReader::new(&socket);
            let mut line = String::new();
            input.read_line(&mut line).unwrap();
            assert!(
                line.starts_with(expected_prefix),
                "unexpected request: {line}"
            );
            loop {
                line.clear();
                input.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        };
        // 1. get_chat returns settled (active_run_id: null).
        respond("GET /api/v1/chats/chat ", r#"{"id":"chat","title":"Demo"}"#);
        // 2. load_messages returns the final persisted message.
        respond(
            "GET /api/v1/chats/chat/messages",
            r#"{"messages":[{"id":"m1","seq":1,"role":"assistant","body_md":"Done!"}]}"#,
        );
        // Push the trailing delta right as the final settlement request finishes,
        // so it sits buffered in the broadcast channel when settlement wins select!.
        let frame = json!({"type":"chat.delta","chat_id":"chat","run_id":"run","turn_id":"turn","seq":2,"delta":"!"});
        let event = se_parse_sse_line(format!("data: {frame}")).unwrap();
        let _ = sse_tx_server.send(SseEvent::Server(Box::new(event)));
        // A later write to the chat (an edit, a bookmark) lands just after
        // the messages snapshot.
        let event =
            se_parse_sse_line(r#"data: {"type":"chat.updated","ids":["chat"]}"#.into()).unwrap();
        sse_tx_server
            .send(SseEvent::Server(Box::new(event)))
            .unwrap();
        // 3. pending proposals check.
        respond(
            "GET /api/v1/chats/chat/persona-proposals",
            r#"{"proposals":[]}"#,
        );
    });

    let http = VesperHttpClient::new(format!("http://{addr}"), None).unwrap();
    let app = VesperAppRuntime::with_in_memory_stores(http, Default::default()).unwrap();
    let (events_tx, events_rx) = async_channel::unbounded();
    let mut online = true;
    let mut hints = sse_rx.resubscribe();
    timeout(
        Duration::from_secs(3),
        observe_with_grace(
            &app,
            "chat",
            sse_rx,
            &events_tx,
            &mut online,
            Duration::from_secs(2),
            &mut hints,
        ),
    )
    .await
    .unwrap()
    .unwrap();
    server.join().unwrap();
    assert!(
        std::iter::from_fn(|| hints.try_recv().ok())
            .any(|e| matches!(e, SseEvent::Server(event) if event.event_type == "chat.updated"))
    );

    let mut received = Vec::new();
    while let Ok(u) = events_rx.try_recv() {
        received.push(u);
    }
    let text_idx = received
        .iter()
        .position(|u| matches!(u, Update::Text(d) if d.delta == "!"))
        .expect("trailing SSE delta must be drained before Settled");
    let settled_idx = received
        .iter()
        .position(|u| matches!(u, Update::Settled(..)))
        .expect("Settled update must be emitted");
    assert!(
        text_idx < settled_idx,
        "trailing delta must arrive before Settled"
    );
}

#[test]
fn preparing_a_chat_sends_only_the_selection() {
    let options = Choices {
        context_refs: vec![json!({"content":"unsent"})],
        repo: Some("private".into()),
        expected_tail: Some(vec![("old".into(), "reply".into())]),
        research: true,
        model: Some("chosen".into()),
        ..Default::default()
    };
    assert_eq!(
        options.preparation(Some("space".into())),
        json!({"space_id":"space","model":"chosen"})
    );
}

#[test]
fn preparation_matches_only_the_final_unattached_send_for_every_harness() {
    for group in chat_catalog_fixture().as_array().unwrap() {
        let model = &group["models"][0];
        let mut options = Choices {
            harness: group["harness"].as_str().map(str::to_owned),
            model: model["id"].as_str().map(str::to_owned),
            effort: model["efforts"][0].as_str().map(str::to_owned),
            persona: Some("iris".into()),
            ..Default::default()
        };
        let selection = options.preparation(None);
        let claim = |opts: &Choices| {
            matching_reservation(
                Some((selection.clone(), "ready".into())),
                &Intent::Send {
                    text: "private message".into(),
                    options: Box::new(opts.clone()),
                    edit: false,
                    delivery: None,
                },
            )
        };
        assert_eq!(claim(&options).as_deref(), Some("ready"));
        options.files.push("notes.txt".into());
        assert_eq!(claim(&options), None);
        options.files.clear();
        options.context_refs.push(json!({"id":"page"}));
        assert_eq!(claim(&options), None);
        options.context_refs.clear();
        options.persona = None;
        assert_eq!(claim(&options), None);
    }
}

#[tokio::test]
async fn selection_changes_replace_stalled_preparation_and_send_never_waits() {
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http =
        VesperHttpClient::new(format!("http://{}", listener.local_addr().unwrap()), None).unwrap();
    let app = VesperAppRuntime::with_in_memory_stores(http, Default::default()).unwrap();
    app.chat().set_connection(RuntimeConnectionState::Connected);
    let (options, selection) = watch::channel(Some(json!({})));
    let (commands, pending) = async_channel::bounded(1);
    let (events, _updates) = async_channel::unbounded();
    let worker = conversation(&app, None, selection, pending, &events);
    let read_request = || async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = Vec::new();
        loop {
            let mut buf = [0; 2048];
            let n = socket.read(&mut buf).await.unwrap();
            assert_ne!(n, 0);
            bytes.extend_from_slice(&buf[..n]);
            let Some((headers, body)) = std::str::from_utf8(&bytes).unwrap().split_once("\r\n\r\n")
            else {
                continue;
            };
            if let Ok(value) = serde_json::from_str::<Value>(body) {
                return (
                    socket,
                    headers.split_whitespace().nth(1).unwrap().to_owned(),
                    value,
                );
            }
        }
    };
    let scenario = async {
        let (_stalled, path, body) = read_request().await;
        assert_eq!(path, "/api/v1/chats/prepare");
        assert_eq!(body, json!({}));
        options.send(Some(json!({"persona_id":"iris"}))).unwrap();
        let latest = json!({"persona_id":"iris","effort":"low"});
        options.send(Some(latest.clone())).unwrap();
        let (_also_stalled, path, body) = read_request().await;
        assert_eq!(path, "/api/v1/chats/prepare");
        assert_eq!(body, latest);
        commands
            .try_send(Intent::Send {
                text: "First message".into(),
                edit: false,
                delivery: None,
                options: Box::new(Choices {
                    persona: Some("iris".into()),
                    effort: Some("low".into()),
                    ..Default::default()
                }),
            })
            .unwrap();
        let (_send, path, body) = read_request().await;
        assert_eq!(path, "/api/v1/chats");
        assert_eq!(body, json!({"persona_id":"iris","effort":"low"}));
    };
    tokio::select! {
        _ = worker => panic!("conversation stopped before Send"),
        result = timeout(Duration::from_secs(3), scenario) => result.unwrap(),
    }
}

#[tokio::test]
async fn failed_preparation_recovers_and_only_the_matching_chat_id_reaches_create() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let http =
        VesperHttpClient::new(format!("http://{}", listener.local_addr().unwrap()), None).unwrap();
    let app = VesperAppRuntime::with_in_memory_stores(http, Default::default()).unwrap();
    let server = std::thread::spawn(move || {
        let path = "/api/v1/chats/prepare";
        receive(&listener, path, "503 Unavailable", "{}");
        let prepared = receive(&listener, path, "200 OK", r#"{"chat_id":"iris-session"}"#);
        let created = receive(&listener, "/api/v1/chats", "422 Unprocessable Entity", "{}");
        (
            serde_json::from_slice::<Value>(&prepared).unwrap(),
            serde_json::from_slice::<Value>(&created).unwrap(),
        )
    });
    assert!(prepare_chat(&app, json!({})).await.is_none());
    let options = Choices {
        persona: Some("iris".into()),
        ..Default::default()
    };
    let reservation = prepare_chat(&app, options.preparation(None)).await;
    let send = Intent::Send {
        text: "Hello".into(),
        options: Box::new(options),
        edit: false,
        delivery: None,
    };
    let reserved = matching_reservation(reservation, &send);
    let (events, _updates) = async_channel::unbounded();
    assert!(run(&app, &mut None, send, &events, reserved).await.is_err());
    let (prepared, created) = server.join().unwrap();
    assert_eq!(prepared, json!({"persona_id":"iris"}));
    assert_eq!(
        created,
        json!({"persona_id":"iris","prepared_chat_id":"iris-session"})
    );
}

#[tokio::test]
async fn observe_emits_context_changed_on_chat_updated_without_interrupting_stream() {
    use vesper_client_store::sse_monitors::sse::se_parse_sse_line;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_srv = stop.clone();
    listener.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let body =
            r#"{"id":"chat","title":"Demo","state":"running","current_run_id":"run","revision":1}"#;
        while !stop_srv.load(std::sync::atomic::Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut socket, _)) => {
                    let _ = socket.set_nonblocking(false);
                    let _ = socket.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut input = BufReader::new(&socket);
                    let mut line = String::new();
                    while input.read_line(&mut line).unwrap_or(0) > 0 {
                        if line == "\r\n" {
                            break;
                        }
                        line.clear();
                    }
                    let _ = write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let http = VesperHttpClient::new(format!("http://{addr}"), None).unwrap();
    let app = VesperAppRuntime::with_in_memory_stores(http, Default::default()).unwrap();
    let (sse_tx, sse_rx) = tokio::sync::broadcast::channel(16);
    let mut hints = sse_rx.resubscribe();
    let (events_tx, events_rx) = async_channel::unbounded();
    let mut online = true;
    {
        let observer = observe_with_grace(
            &app,
            "chat",
            sse_rx,
            &events_tx,
            &mut online,
            Duration::from_secs(2),
            &mut hints,
        );
        tokio::pin!(observer);

        // An update for another chat must not trigger a context refresh.
        let other =
            se_parse_sse_line(r#"data: {"type":"chat.updated","ids":["other"]}"#.into()).unwrap();
        sse_tx.send(SseEvent::Server(Box::new(other))).unwrap();
        let unexpected = tokio::select! {
            _ = &mut observer => panic!("observer exited while turn was running"),
            res = timeout(Duration::from_millis(350), async {
                loop {
                    match events_rx.recv().await {
                        Ok(Update::Title(_)) => continue,
                        other => break other,
                    }
                }
            }) => res,
        };
        assert!(
            unexpected.is_err(),
            "unrelated chat.updated must not emit ContextChanged"
        );

        // When an aside finishes, end_aside emits chat.updated for the parent chat.
        let matching =
            se_parse_sse_line(r#"data: {"type":"chat.updated","ids":["chat"]}"#.into()).unwrap();
        sse_tx.send(SseEvent::Server(Box::new(matching))).unwrap();
        let got = tokio::select! {
            _ = &mut observer => panic!("observer exited on chat.updated"),
            res = timeout(Duration::from_secs(2), async {
                loop {
                    match events_rx.recv().await.unwrap() {
                        Update::Title(_) => continue,
                        other => break other,
                    }
                }
            }) => res.expect("ContextChanged should fire after chat.updated"),
        };
        assert!(matches!(got, Update::ContextChanged));

        // Streaming deltas keep flowing uninterrupted on the same observation.
        let frame = json!({"type":"chat.delta","chat_id":"chat","run_id":"run","turn_id":"turn","seq":1,"delta":"still streaming"});
        let delta = se_parse_sse_line(format!("data: {frame}")).unwrap();
        sse_tx.send(SseEvent::Server(Box::new(delta))).unwrap();
        let next = tokio::select! {
            _ = &mut observer => panic!("observer exited during stream"),
            res = timeout(Duration::from_secs(1), async {
                loop {
                    match events_rx.recv().await.unwrap() {
                        Update::Title(_) => continue,
                        other => break other,
                    }
                }
            }) => res.expect("delta should still arrive"),
        };
        assert!(matches!(next, Update::Text(d) if d.delta == "still streaming"));

        drop(events_rx);
        let _ = timeout(Duration::from_millis(200), observer).await;
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    server.join().unwrap();
}

#[tokio::test]
async fn observe_emits_context_changed_when_polled_revision_advances() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_srv = stop.clone();
    listener.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let mut polls = 0usize;
        while !stop_srv.load(std::sync::atomic::Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut socket, _)) => {
                    let _ = socket.set_nonblocking(false);
                    let _ = socket.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut input = BufReader::new(&socket);
                    let mut line = String::new();
                    while input.read_line(&mut line).unwrap_or(0) > 0 {
                        if line == "\r\n" {
                            break;
                        }
                        line.clear();
                    }
                    polls += 1;
                    let rev = if polls == 1 { 2 } else { 3 };
                    let body = format!(
                        r#"{{"id":"chat","title":"Demo","state":"running","current_run_id":"run","revision":{rev}}}"#
                    );
                    let _ = write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let http = VesperHttpClient::new(format!("http://{addr}"), None).unwrap();
    let app = VesperAppRuntime::with_in_memory_stores(http, Default::default()).unwrap();
    let (_sse_tx, sse_rx) = tokio::sync::broadcast::channel(16);
    let mut hints = sse_rx.resubscribe();
    let (events_tx, events_rx) = async_channel::unbounded();
    let mut online = true;
    {
        let observer = observe_with_grace(
            &app,
            "chat",
            sse_rx,
            &events_tx,
            &mut online,
            Duration::from_secs(2),
            &mut hints,
        );
        tokio::pin!(observer);

        let got = tokio::select! {
            _ = &mut observer => panic!("observer exited while turn was running"),
            res = timeout(Duration::from_secs(3), async {
                loop {
                    match events_rx.recv().await.unwrap() {
                        Update::Title(_) => continue,
                        other => break other,
                    }
                }
            }) => res.expect("polled revision change should emit ContextChanged"),
        };
        assert!(matches!(got, Update::ContextChanged));

        drop(events_rx);
        let _ = timeout(Duration::from_millis(200), observer).await;
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    server.join().unwrap();
}

/// A draft picked Allow all and Plan: the chat is created plain, its
/// approval mode is set, and only then does the first message, carrying
/// Plan, go out.
#[tokio::test]
async fn a_drafts_mode_is_set_before_its_first_message() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let http =
        VesperHttpClient::new(format!("http://{}", listener.local_addr().unwrap()), None).unwrap();
    let app = VesperAppRuntime::with_in_memory_stores(http, Default::default()).unwrap();
    let server = std::thread::spawn(move || {
        let created = receive(
            &listener,
            "/api/v1/chats",
            "200 OK",
            r#"{"chat":{"id":"c1","space_id":"s"}}"#,
        );
        let mode = receive_method(
            &listener,
            "PUT",
            "/api/v1/chats/c1/execution",
            "200 OK",
            "{}",
        );
        let message = receive(
            &listener,
            "/api/v1/chats/c1/messages",
            "422 Unprocessable Entity",
            "{}",
        );
        [created, mode, message].map(|b| serde_json::from_slice::<Value>(&b).unwrap())
    });
    let send = Intent::Send {
        text: "Plan the split.".into(),
        options: Box::new(Choices {
            space: Some("s".into()),
            plan: Some(true),
            approval: Some("yolo".into()),
            ..Default::default()
        }),
        edit: false,
        delivery: None,
    };
    let (events, _updates) = async_channel::unbounded();
    let mut id = None;
    assert!(run(&app, &mut id, send, &events, None).await.is_err());
    assert_eq!(id.as_deref(), Some("c1"));
    let [created, mode, message] = server.join().unwrap();
    assert_eq!(created, json!({"space_id":"s"}));
    assert_eq!(mode, json!({"approval_mode":"yolo"}));
    assert_eq!(message["plan"], true, "{message}");
    assert_eq!(message["body"], "Plan the split.");
}

/// If the mode can't be set, the message isn't sent: its turn must not run
/// with leeway the person didn't pick.
#[tokio::test]
async fn a_draft_whose_mode_cant_be_set_sends_nothing() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let http =
        VesperHttpClient::new(format!("http://{}", listener.local_addr().unwrap()), None).unwrap();
    let app = VesperAppRuntime::with_in_memory_stores(http, Default::default()).unwrap();
    let server = std::thread::spawn(move || {
        receive(
            &listener,
            "/api/v1/chats",
            "200 OK",
            r#"{"chat":{"id":"c1"}}"#,
        );
        receive_method(
            &listener,
            "PUT",
            "/api/v1/chats/c1/execution",
            "500 Internal Server Error",
            "{}",
        );
        listener.set_nonblocking(true).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        listener.accept().is_err()
    });
    let send = Intent::Send {
        text: "Go.".into(),
        options: Box::new(Choices {
            approval: Some("prompt".into()),
            ..Default::default()
        }),
        edit: false,
        delivery: None,
    };
    let (events, _updates) = async_channel::unbounded();
    let err = run(&app, &mut None, send, &events, None).await.err();
    assert_eq!(err, Some("Couldn't set what the agent may do"));
    assert!(server.join().unwrap(), "no message was posted");
}
