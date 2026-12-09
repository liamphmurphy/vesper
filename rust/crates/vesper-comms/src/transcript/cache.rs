//! In-flight deduplication, TTL cache, and background prefetch for YouTube transcripts.
//! Ported from `server/internal/transcript/cache.go`.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;
use vesper_core::error::AppError;
use vesper_core::youtube::video_ids;

use super::youtube::{Transcript, YouTube};

const CACHE_TTL: Duration = Duration::from_secs(3600);
pub(crate) const CACHE_ENTRIES: usize = 32;
/// Bounds a whole fetch, which outlives whoever asked first.
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);
/// How many videos one message can start fetching.
pub const MAX_PREFETCH: usize = 3;

static SHARED: LazyLock<YouTube> = LazyLock::new(YouTube::new);

/// Shared fetcher the chat tool and message prefetch have in common.
pub fn shared() -> &'static YouTube {
    &SHARED
}

#[derive(Debug)]
pub(crate) struct Flight {
    done_rx: watch::Receiver<bool>,
    result: Mutex<Option<FlightResult>>,
}

#[derive(Debug)]
struct FlightResult {
    outcome: Result<Transcript, String>,
    until: Option<Instant>,
}

impl Flight {
    fn new() -> (Self, watch::Sender<bool>) {
        let (tx, rx) = watch::channel(false);
        (
            Self {
                done_rx: rx,
                result: Mutex::new(None),
            },
            tx,
        )
    }

    fn until(&self) -> Option<Instant> {
        self.result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|r| r.until)
    }

    fn outcome(&self) -> Option<Result<Transcript, AppError>> {
        self.result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|r| match &r.outcome {
                Ok(t) => Ok(t.clone()),
                Err(msg) => Err(AppError::conflict(msg.clone())),
            })
    }
}

fn cache_key(id: &str, lang: &str) -> String {
    let lang = lang.trim().to_ascii_lowercase();
    let lang = if lang.is_empty() { "en" } else { lang.as_str() };
    format!("{id}/{lang}")
}

pub(crate) fn evict(flights: &mut HashMap<String, Arc<Flight>>, now: Instant) {
    flights.retain(|_, f| f.until().is_none_or(|until| now <= until));
    while flights.len() >= CACHE_ENTRIES {
        let oldest = flights
            .iter()
            .filter_map(|(k, f)| f.until().map(|u| (k.clone(), u)))
            .min_by_key(|(_, u)| *u)
            .map(|(k, _)| k);
        let Some(oldest) = oldest else {
            return; // all still running
        };
        flights.remove(&oldest);
    }
}

impl YouTube {
    /// Joins the live or cached fetch for a video, or begins one.
    fn start(&self, id: &str, lang: &str) -> (Arc<Flight>, bool) {
        let key = cache_key(id, lang);
        let now = Instant::now();
        {
            let mut flights = self.inner.flights.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(have) = flights.get(&key)
                && have.until().is_none_or(|until| now < until)
            {
                return (Arc::clone(have), true);
            }
            evict(&mut flights, now);
            let (flight, done_tx) = Flight::new();
            let flight = Arc::new(flight);
            flights.insert(key.clone(), Arc::clone(&flight));

            let yt = self.clone();
            let id = id.to_owned();
            let lang = lang.to_owned();
            let flight_bg = Arc::clone(&flight);
            tokio::spawn(async move {
                let res = match tokio::time::timeout(FETCH_TIMEOUT, yt.fetch_uncached(&id, &lang))
                    .await
                {
                    Ok(r) => r,
                    Err(_) => Err(AppError::conflict("timed out fetching YouTube transcript")),
                };
                let (outcome, until) = match res {
                    Ok(t) => (Ok(t), Some(Instant::now() + CACHE_TTL)),
                    Err(e) => (Err(e.to_string()), None),
                };
                {
                    let mut flights = yt.inner.flights.lock().unwrap_or_else(|e| e.into_inner());
                    let mut slot = flight_bg.result.lock().unwrap_or_else(|e| e.into_inner());
                    *slot = Some(FlightResult { outcome, until });
                    if until.is_none() {
                        flights.remove(&key);
                    }
                }
                let _ = done_tx.send(true);
            });
            (flight, false)
        }
    }

    /// Loads the transcript of a video in the preferred language (a code like
    /// `"en"`; empty prefers English), falling back to whatever the video has.
    /// Reuses a recent or running fetch; if one it joined failed, tries once
    /// itself.
    pub async fn fetch(&self, id: &str, lang: &str) -> Result<Transcript, AppError> {
        let (res, joined) = self.wait(id, lang).await;
        if res.is_err() && joined {
            let (retry_res, _) = self.wait(id, lang).await;
            return retry_res;
        }
        res
    }

    async fn wait(&self, id: &str, lang: &str) -> (Result<Transcript, AppError>, bool) {
        let (flight, joined) = self.start(id, lang);
        let mut rx = flight.done_rx.clone();
        while !*rx.borrow() {
            if rx.changed().await.is_err() {
                break;
            }
        }
        let outcome = flight
            .outcome()
            .unwrap_or_else(|| Err(AppError::conflict("transcript fetch interrupted")));
        (outcome, joined)
    }

    /// Starts fetching the videos linked in `text` and returns at once.
    pub fn prefetch(&self, text: &str) {
        for id in video_ids(text, MAX_PREFETCH) {
            let _ = self.start(&id, "");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Notify;

    use super::*;
    use crate::transcript::youtube::{CaptionTrack, Line, parse_timed_text, pick_track, render};

    const TEST_VIDEO: &str = "dQw4w9WgXcQ";

    async fn spawn_mock_http<F, Fut>(handler: F) -> String
    where
        F: Fn(String, String) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = (u16, String)> + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handler = Arc::new(handler);
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16384];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let first_line = req.lines().next().unwrap_or("");
                    let path = first_line
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/")
                        .to_owned();
                    let body = req
                        .split_once("\r\n\r\n")
                        .map(|(_, b)| b.to_owned())
                        .unwrap_or_default();
                    let (status, resp_body) = handler(path, body).await;
                    let reason = match status {
                        200 => "OK",
                        429 => "Too Many Requests",
                        404 => "Not Found",
                        _ => "Error",
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                        resp_body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn parse_timed_text_classic_and_srv3() {
        let classic = r##"<?xml version="1.0" encoding="utf-8" ?><transcript><text start="0.5" dur="2.1">Truth or &amp;#39;Drink&amp;#39;</text><text start="3" dur="1">  <font color="#E5E5E5">no</font>   way </text><text start="4" dur="1"></text></transcript>"##;
        let lines = parse_timed_text(classic.as_bytes()).expect("classic");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "Truth or 'Drink'");
        assert_eq!(lines[0].start, 0.5);
        assert_eq!(lines[1].text, "no way");

        let srv3 = r#"<timedtext format="3"><body><p t="61500" d="1500"><s>hello</s><s> there</s></p><p t="63000" d="800">plain</p></body></timedtext>"#;
        let lines = parse_timed_text(srv3.as_bytes()).expect("srv3");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "hello there");
        assert_eq!(lines[0].start, 61.5);
        assert_eq!(lines[1].text, "plain");
    }

    #[test]
    fn render_windows_and_truncation() {
        let lines = vec![
            Line {
                start: 0.0,
                dur: 2.0,
                text: "one".into(),
            },
            Line {
                start: 65.0,
                dur: 2.0,
                text: "two".into(),
            },
            Line {
                start: 3700.0,
                dur: 1.0,
                text: "three".into(),
            },
        ];
        let all = render(&lines, 0.0, 0.0, 0);
        assert!(!all.truncated);
        assert_eq!(all.text, "[0:00] one\n[1:05] two\n[1:01:40] three\n");

        let win = render(&lines, 60.0, 120.0, 0);
        assert_eq!(win.text, "[1:05] two\n");

        let capped = render(&lines, 0.0, 0.0, 25);
        assert!(capped.truncated);
        assert_eq!(capped.cut, 3700.0);
        assert_eq!(capped.text, "[0:00] one\n[1:05] two\n");
    }

    #[test]
    fn pick_track_prefers_uploaded_matching_language() {
        let tracks = vec![
            CaptionTrack {
                base_url: String::new(),
                language_code: "de".into(),
                kind: String::new(),
            },
            CaptionTrack {
                base_url: String::new(),
                language_code: "en".into(),
                kind: "asr".into(),
            },
            CaptionTrack {
                base_url: String::new(),
                language_code: "en-GB".into(),
                kind: String::new(),
            },
        ];
        assert_eq!(pick_track(&tracks, "").language_code, "en-GB");
        assert_eq!(pick_track(&tracks, "DE").language_code, "de");
        let fallback = vec![
            CaptionTrack {
                base_url: String::new(),
                language_code: "fr".into(),
                kind: "asr".into(),
            },
            CaptionTrack {
                base_url: String::new(),
                language_code: "ja".into(),
                kind: String::new(),
            },
        ];
        assert_eq!(pick_track(&fallback, "en").language_code, "ja");
    }

    #[tokio::test]
    async fn fetch_end_to_end() {
        let captured_body = Arc::new(Mutex::new(String::new()));
        let captured_bg = Arc::clone(&captured_body);
        let base = spawn_mock_http(move |path, body| {
            let captured_bg = Arc::clone(&captured_bg);
            async move {
                if path.starts_with("/watch") {
                    (
                        200,
                        r#"<script>ytcfg.set({"INNERTUBE_API_KEY": "KEY_123"})</script>"#.into(),
                    )
                } else if path.starts_with("/youtubei/v1/player") {
                    assert!(path.contains("key=KEY_123"), "path = {path}");
                    *captured_bg.lock().unwrap() = body;
                    (
                        200,
                        r#"{"playabilityStatus":{"status":"OK"},"videoDetails":{"title":"Deathbed Roasts","author":"The OG Crew","lengthSeconds":"754"},"captions":{"playerCaptionsTracklistRenderer":{"captionTracks":[{"baseUrl":"https://elsewhere.example/api/timedtext?v=dQw4w9WgXcQ&lang=en&fmt=srv3","languageCode":"en","kind":"asr"},{"baseUrl":"https://elsewhere.example/api/timedtext?v=dQw4w9WgXcQ&lang=es","languageCode":"es"}]}}}"#.into(),
                    )
                } else if path.starts_with("/api/timedtext") {
                    assert!(!path.contains("fmt="), "fmt should be stripped: {path}");
                    assert!(path.contains("lang=en"), "lang missing: {path}");
                    (
                        200,
                        r#"<transcript><text start="1" dur="2">you&amp;#39;re dead to me</text></transcript>"#.into(),
                    )
                } else {
                    (404, "not found".into())
                }
            }
        })
        .await;

        let yt = YouTube::with_client(reqwest::Client::new(), base);
        let got = yt.fetch(TEST_VIDEO, "").await.expect("fetch");
        assert_eq!(got.title, "Deathbed Roasts");
        assert_eq!(got.channel, "The OG Crew");
        assert_eq!(got.length_seconds, 754);
        assert_eq!(got.language, "en");
        assert!(got.auto_generated);
        assert_eq!(got.languages, vec!["es"]);
        assert_eq!(got.lines.len(), 1);
        assert_eq!(got.lines[0].text, "you're dead to me");
        assert!(captured_body.lock().unwrap().contains(TEST_VIDEO));
    }

    #[tokio::test]
    async fn fetch_explains_failures() {
        for (name, body, needle) in [
            (
                "no captions",
                r#"{"playabilityStatus":{"status":"OK"},"videoDetails":{"title":"x"}}"#,
                "no captions",
            ),
            (
                "won't play",
                r#"{"playabilityStatus":{"status":"LOGIN_REQUIRED","reason":"Sign in to confirm your age"}}"#,
                "Sign in",
            ),
        ] {
            let body = body.to_owned();
            let base = spawn_mock_http(move |path, _| {
                let body = body.clone();
                async move {
                    if path.starts_with("/youtubei/v1/player") {
                        (200, body)
                    } else {
                        (200, String::new())
                    }
                }
            })
            .await;
            let yt = YouTube::with_client(reqwest::Client::new(), base);
            let err = yt.fetch(TEST_VIDEO, "").await.expect_err(name);
            assert!(err.to_string().contains(needle), "{name}: {err}");
        }

        let base = spawn_mock_http(|_, _| async { (429, String::new()) }).await;
        let yt = YouTube::with_client(reqwest::Client::new(), base);
        let err = yt.fetch(TEST_VIDEO, "").await.expect_err("429");
        assert!(err.to_string().contains("rate limiting"), "{err}");
    }

    #[tokio::test]
    async fn prefetch_is_joined_and_cached() {
        let watches = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(Notify::new());
        let w = Arc::clone(&watches);
        let r = Arc::clone(&release);
        let base = spawn_mock_http(move |path, _| {
            let w = Arc::clone(&w);
            let r = Arc::clone(&r);
            async move {
                if path.starts_with("/watch") {
                    w.fetch_add(1, Ordering::SeqCst);
                    r.notified().await;
                    (200, String::new())
                } else if path.starts_with("/youtubei/v1/player") {
                    (
                        200,
                        r#"{"playabilityStatus":{"status":"OK"},"videoDetails":{"title":"x"},"captions":{"playerCaptionsTracklistRenderer":{"captionTracks":[{"baseUrl":"https://youtube.com/api/timedtext?v=1","languageCode":"en"}]}}}"#.into(),
                    )
                } else {
                    (
                        200,
                        r#"<transcript><text start="1" dur="1">hello</text></transcript>"#.into(),
                    )
                }
            }
        })
        .await;

        let yt = YouTube::with_client(reqwest::Client::new(), base);
        yt.prefetch(&format!("watch https://youtu.be/{TEST_VIDEO}."));
        let yt2 = yt.clone();
        let handle = tokio::spawn(async move { yt2.fetch(TEST_VIDEO, "en").await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        release.notify_waiters();
        handle.await.expect("join").expect("fetch");

        let tr = yt.fetch(TEST_VIDEO, "").await.expect("cached");
        assert_eq!(tr.lines.len(), 1);
        assert_eq!(watches.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn failed_prefetch_falls_back_to_own_fetch() {
        let watches = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(Notify::new());
        let w = Arc::clone(&watches);
        let r = Arc::clone(&release);
        let base = spawn_mock_http(move |path, _| {
            let w = Arc::clone(&w);
            let r = Arc::clone(&r);
            async move {
                if path.starts_with("/watch") {
                    let n = w.fetch_add(1, Ordering::SeqCst) + 1;
                    if n == 1 {
                        r.notified().await;
                        return (429, String::new());
                    }
                    (200, String::new())
                } else if path.starts_with("/youtubei/v1/player") {
                    (
                        200,
                        r#"{"playabilityStatus":{"status":"OK"},"videoDetails":{"title":"x"},"captions":{"playerCaptionsTracklistRenderer":{"captionTracks":[{"baseUrl":"https://youtube.com/api/timedtext?v=1","languageCode":"en"}]}}}"#.into(),
                    )
                } else {
                    (
                        200,
                        r#"<transcript><text start="1" dur="1">hello</text></transcript>"#.into(),
                    )
                }
            }
        })
        .await;

        let yt = YouTube::with_client(reqwest::Client::new(), base);
        yt.prefetch(&format!("https://youtu.be/{TEST_VIDEO}"));
        let yt2 = yt.clone();
        let handle = tokio::spawn(async move { yt2.fetch(TEST_VIDEO, "").await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        release.notify_waiters();
        handle.await.expect("join").expect("own fetch succeeds");
        assert_eq!(watches.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn evict_keeps_cache_bounded() {
        let mut flights = HashMap::new();
        let now = Instant::now();
        let base = now + Duration::from_secs(3600);
        for i in 0..CACHE_ENTRIES {
            let (flight, _) = Flight::new();
            *flight.result.lock().unwrap() = Some(FlightResult {
                outcome: Ok(Transcript::default()),
                until: Some(base + Duration::from_secs((i as u64) * 60)),
            });
            let key = char::from(b'a' + (i as u8)).to_string();
            flights.insert(key, Arc::new(flight));
        }
        evict(&mut flights, now);
        assert!(!flights.contains_key("a"));
        assert_eq!(flights.len(), CACHE_ENTRIES - 1);
    }
}
