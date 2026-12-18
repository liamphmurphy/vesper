//! Exercise the real multipart encoder and chat POST against a disposable
//! loopback endpoint. No CLI or provider account is needed.
use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use vesper_client_api::client::ApiAuthMethod;

fn receive(listener: &TcpListener, expected: &str, status: &str, response: &str) -> Vec<u8> {
    let (mut socket, _) = listener.accept().unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut input = BufReader::new(&socket);
    let mut request = String::new();
    input.read_line(&mut request).unwrap();
    assert!(
        request.starts_with(&format!("POST {expected} ")),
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
        assert!(run(&app, &mut id, send(vec![]), &events).await.is_err());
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
        assert!(run(&app, &mut id, send(receipts), &events).await.is_err());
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
            run(&app, &mut id, send(vec!["a".into(), "b".into()]), &events)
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
    let observer = observe_until_command(&app, "chat", rx, &events, &pending);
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
