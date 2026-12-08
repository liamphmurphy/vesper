//! Port of `stream_test.go`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use uuid::Uuid;
use vesper_proto::events::{ChatDeltaEvent, RunEventPush};

use super::*;

#[derive(Default)]
pub(crate) struct CapturePublisher {
    deltas: Mutex<Vec<ChatDeltaEvent>>,
    pub(crate) runs: Mutex<Vec<RunEventPush>>,
}

impl CapturePublisher {
    pub(crate) fn deltas(&self) -> Vec<ChatDeltaEvent> {
        self.deltas.lock().unwrap().clone()
    }
}

impl EventPublisher for CapturePublisher {
    fn publish_chat_delta(&self, ev: &ChatDeltaEvent) {
        self.deltas.lock().unwrap().push(ev.clone());
    }
    fn publish_run_event(&self, ev: &RunEventPush) {
        self.runs.lock().unwrap().push(ev.clone());
    }
}

fn streamer(
    pub_: &Arc<CapturePublisher>,
    sensitive: HashMap<String, String>,
    wait: Duration,
) -> ChatDeltaStreamer {
    ChatDeltaStreamer::with_limits(
        Some(pub_.clone() as Arc<dyn EventPublisher>),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        sensitive,
        wait,
        256,
    )
    .unwrap()
}

#[tokio::test]
async fn chat_delta_streamer_immediate_first_token_coalesce_redact_and_reset() {
    let pub_ = Arc::new(CapturePublisher::default());
    let s = streamer(
        &pub_,
        HashMap::from([("API_KEY".into(), "super-secret-token".into())]),
        Duration::from_millis(25),
    );

    // The first token flushes synchronously with reset for a fast first token.
    s.push("Hello ");
    let got = pub_.deltas();
    assert!(
        got.len() == 1
            && got[0].delta == "Hello "
            && got[0].reset
            && !got[0].done
            && got[0].seq == 1,
        "first delta = {got:?}"
    );

    // Later short tokens coalesce into one frame and redact secrets.
    s.push("world ");
    s.push("with super-secret-token");
    assert_eq!(pub_.deltas().len(), 1, "expected coalescing before timer");
    tokio::time::sleep(Duration::from_millis(50)).await;
    let got = pub_.deltas();
    assert!(
        got.len() == 2
            && got[1].delta == "world with [redacted]"
            && !got[1].reset
            && got[1].seq == 2,
        "coalesced delta = {got:?}"
    );

    // A tool boundary emits one clear frame; repeated resets don't spam.
    s.reset();
    s.reset();
    let got = pub_.deltas();
    assert!(
        got.len() == 3
            && got[2].reset
            && got[2].delta.is_empty()
            && !got[2].done
            && got[2].seq == 3,
        "reset clear frame = {got:?}"
    );

    s.push("Final answer.");
    let got = pub_.deltas();
    assert!(
        got.len() == 4 && got[3].reset && got[3].delta == "Final answer." && got[3].seq == 4,
        "post-reset delta = {got:?}"
    );

    // Close emits the terminal done frame once.
    s.close();
    s.close();
    let got = pub_.deltas();
    assert!(
        got.len() == 5 && got[4].done && got[4].delta.is_empty() && got[4].seq == 5,
        "done frame = {got:?}"
    );
}

#[tokio::test]
async fn chat_delta_streamer_reset_flushes_buffered_tail_before_clear() {
    let pub_ = Arc::new(CapturePublisher::default());
    let s = streamer(&pub_, HashMap::new(), Duration::from_secs(5));

    s.push("Checking ");
    s.push("the logs.");
    assert_eq!(pub_.deltas().len(), 1, "second chunk should stay buffered");

    // A tool call boundary flushes the buffered tail before the clear frame.
    s.reset();
    let got = pub_.deltas();
    assert_eq!(got.len(), 3, "{got:?}");
    assert!(
        got[1].delta == "the logs." && !got[1].reset && !got[1].done && got[1].seq == 2,
        "flushed tail frame = {:?}",
        got[1]
    );
    assert!(
        got[2].reset && got[2].delta.is_empty() && !got[2].done && got[2].seq == 3,
        "clear frame = {:?}",
        got[2]
    );
}

#[test]
fn no_publisher_or_chat_means_no_streamer() {
    let pub_: Arc<dyn EventPublisher> = Arc::new(CapturePublisher::default());
    assert!(
        ChatDeltaStreamer::new(
            None,
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            HashMap::new()
        )
        .is_none()
    );
    assert!(
        ChatDeltaStreamer::new(
            Some(pub_),
            Uuid::nil(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            HashMap::new()
        )
        .is_none()
    );
}
