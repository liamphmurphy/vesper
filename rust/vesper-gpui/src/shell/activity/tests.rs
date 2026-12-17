use super::*;
use serde_json::json;

#[test]
fn pending_turn_without_process_start_is_marked_queued_until_claimed() {
    let mut run = Run::default();

    // Pending turn waiting for an open runner slot (process_started_at absent/null).
    run.ingest(&json!({
        "run": {"state": "queued"},
        "turns": [{
            "seq": 1,
            "started_at": "2026-12-17T04:06:01Z",
            "status": "pending",
            "process_started_at": null
        }],
        "events": []
    }));
    assert_eq!(run.active, Some(1));
    assert!(run.queued);

    // Once claimed by a node, process_started_at is set and status transitions to running.
    run.ingest(&json!({
        "run": {"state": "running"},
        "turns": [{
            "seq": 1,
            "started_at": "2026-12-17T04:06:01Z",
            "status": "running",
            "process_started_at": "2026-12-17T04:06:25Z"
        }],
        "events": []
    }));
    assert_eq!(run.active, Some(1));
    assert!(!run.queued);

    // Settled turn clears both active and queued.
    run.ingest(&json!({
        "run": {"state": "waiting"},
        "turns": [{
            "seq": 1,
            "started_at": "2026-12-17T04:06:01Z",
            "ended_at": "2026-12-17T04:07:00Z",
            "status": "done",
            "process_started_at": "2026-12-17T04:06:25Z"
        }],
        "events": []
    }));
    assert_eq!(run.active, None);
    assert!(!run.queued);
}

#[test]
fn queued_run_without_turns_yet_stays_queued() {
    let mut run = Run::default();
    run.ingest(&json!({"run": {"state": "queued"}, "turns": [], "events": []}));
    assert_eq!(run.active, None);
    assert!(run.queued);
}

#[test]
fn waiting_status_distinguishes_queued_backend_from_thinking() {
    assert_eq!(
        waiting_status(false, Some("host")),
        ("thinking", "Thinking", None)
    );
    assert_eq!(
        waiting_status(true, Some("host")),
        (
            "thinking",
            "Queued",
            Some("Waiting for an open slot on This Mac")
        )
    );
    assert_eq!(
        waiting_status(true, Some("contained")),
        (
            "thinking",
            "Queued",
            Some("Waiting for an open contained host slot")
        )
    );
    assert_eq!(
        waiting_status(true, Some("microvm")),
        (
            "thinking",
            "Queued",
            Some("Waiting for an open microVM slot")
        )
    );
    assert_eq!(
        waiting_status(true, None),
        (
            "thinking",
            "Queued",
            Some("Waiting for an open runner slot")
        )
    );
}
