use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use super::*;

#[tokio::test]
async fn check_policy_fails_closed() {
    assert!(
        matches!(check_policy(None, false, "Read", None).await, PolicyDecision::Deny(r) if r == POLICY_UNAVAILABLE)
    );
    let called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = called.clone();
    let allow: PolicyFn = Arc::new(move |_, _| {
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async { PolicyDecision::Allow })
    });
    assert_eq!(
        check_policy(Some(&allow), true, "Read", None).await,
        PolicyDecision::Deny("This turn has no tools".into())
    );
    assert!(
        !called.load(std::sync::atomic::Ordering::SeqCst),
        "no_tools must not ask the policy"
    );
    assert_eq!(
        check_policy(Some(&allow), false, "Read", None).await,
        PolicyDecision::Allow
    );
    let silent: PolicyFn = Arc::new(|_, input: Map<String, serde_json::Value>| {
        Box::pin(async move {
            assert!(
                input.is_empty(),
                "a missing input arrives as an empty object"
            );
            PolicyDecision::Deny(String::new())
        })
    });
    assert_eq!(
        check_policy(Some(&silent), false, "Bash", None).await,
        PolicyDecision::Deny("Vesper denied the tool".into())
    );
}

#[tokio::test]
async fn line_writer_close_is_idempotent() {
    let (client, mut server) = tokio::io::duplex(1024);
    let lw = LineWriter::new(client);
    lw.write_json(&json!({"ok": "1"})).await.unwrap();
    lw.close().await.unwrap();
    lw.close().await.unwrap();
    assert!(lw.is_closed().await);
    assert!(matches!(
        lw.write_json(&json!({"ok": "2"})).await,
        Err(HarnessError::ClosedPipe)
    ));
    let mut got = String::new();
    server.read_to_string(&mut got).await.unwrap();
    assert_eq!(got, "{\"ok\":\"1\"}\n");
}

#[tokio::test]
async fn line_writer_never_interleaves_lines() {
    let (client, server) = tokio::io::duplex(64);
    let lw = Arc::new(LineWriter::new(client));
    let reader = tokio::spawn(async move {
        let mut lines = BufReader::new(server).lines();
        let mut n = 0;
        while let Some(line) = lines.next_line().await.unwrap() {
            let v: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(v["pad"].as_str().unwrap().len(), 200);
            n += 1;
        }
        n
    });
    let mut writers = Vec::new();
    for i in 0..8 {
        let lw = lw.clone();
        writers.push(tokio::spawn(async move {
            lw.write_json(&json!({"i": i, "pad": "x".repeat(200)}))
                .await
                .unwrap();
        }));
    }
    for w in writers {
        w.await.unwrap();
    }
    lw.close().await.unwrap();
    assert_eq!(reader.await.unwrap(), 8);
}

#[tokio::test]
async fn local_spawner_runs_writes_files_and_waits() {
    let dir = tempfile::tempdir().unwrap();
    let inv = Invocation {
        argv: vec!["sh".into(), "-c".into(), "cat .vesper-run/in.txt; read line; echo \"got $line $GREETING\"; echo oops >&2; exit 3".into()],
        env: BTreeMap::from([("GREETING".to_string(), "hi".to_string())]),
        files: BTreeMap::from([(".vesper-run/in.txt".to_string(), b"file\n".to_vec())]),
    };
    let mut p = LocalSpawner::default()
        .spawn(&inv, dir.path().to_str().unwrap())
        .await
        .unwrap();
    p.stdin.write_all(b"ping\n").await.unwrap();
    p.stdin.shutdown().await.unwrap();
    let mut out = String::new();
    p.stdout.read_to_string(&mut out).await.unwrap();
    let mut err = String::new();
    p.stderr.read_to_string(&mut err).await.unwrap();
    assert_eq!(out, "file\ngot ping hi\n");
    assert_eq!(err, "oops\n");
    assert_eq!(p.handle.wait().await.unwrap(), 3);
    let mode = std::fs::metadata(dir.path().join(".vesper-run/in.txt")).unwrap();
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&mode.permissions()) & 0o777,
        0o600
    );
}

#[tokio::test]
async fn local_spawner_kills_the_process_group() {
    let dir = tempfile::tempdir().unwrap();
    let inv = Invocation {
        argv: vec!["sh".into(), "-c".into(), "sleep 30 & wait".into()],
        ..Invocation::default()
    };
    let p = LocalSpawner::default()
        .spawn(&inv, dir.path().to_str().unwrap())
        .await
        .unwrap();
    p.handle.kill().unwrap();
    let code = tokio::time::timeout(Duration::from_secs(10), p.handle.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(code, -1, "a signal ends it");
    // Signalling after exit is a no-op, not an error on a reused pid.
    p.handle.kill().unwrap();
    p.handle.interrupt().unwrap();
}

#[tokio::test]
async fn local_spawner_refuses_escapes_and_relative_dirs() {
    let dir = tempfile::tempdir().unwrap();
    let escape = Invocation {
        argv: vec!["true".into()],
        files: BTreeMap::from([("../x".to_string(), Vec::new())]),
        ..Invocation::default()
    };
    assert!(
        LocalSpawner::default()
            .spawn(&escape, dir.path().to_str().unwrap())
            .await
            .is_err()
    );
    let ok = Invocation {
        argv: vec!["true".into()],
        ..Invocation::default()
    };
    assert!(
        LocalSpawner::default()
            .spawn(&ok, "relative")
            .await
            .is_err()
    );
    assert!(
        LocalSpawner::default()
            .spawn(&Invocation::default(), dir.path().to_str().unwrap())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn line_reader_strips_cr_keeps_final_line_and_cancels() {
    let input = b"{\"a\":1}\r\n{\"b\":2}\n{\"tail\":3}";
    let mut reader = LineReader::new(&input[..]);
    let cancel = CancellationToken::new();
    assert_eq!(
        reader.next(&cancel).await.unwrap(),
        Some(br#"{"a":1}"#.to_vec())
    );
    assert_eq!(
        reader.next(&cancel).await.unwrap(),
        Some(br#"{"b":2}"#.to_vec())
    );
    assert_eq!(
        reader.next(&cancel).await.unwrap(),
        Some(br#"{"tail":3}"#.to_vec())
    );
    assert_eq!(reader.next(&cancel).await.unwrap(), None);

    // Cancellation interrupts a blocked read.
    let (_writer, rx) = tokio::io::duplex(64);
    let mut blocked = LineReader::new(rx);
    let tok = CancellationToken::new();
    tok.cancel();
    assert!(matches!(
        blocked.next(&tok).await,
        Err(HarnessError::Cancelled)
    ));
}
