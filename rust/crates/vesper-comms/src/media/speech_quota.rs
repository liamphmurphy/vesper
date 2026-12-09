//! Speech quota / rate-limit circuit breaker.
//! Ported from `server/internal/media/speech_quota.go`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;

use super::errors::{ErrorKind, ProviderError};
use super::provider::{
    Provider, SpeechChunkFn, SpeechClip, SpeechGenerator, SpeechRequest, StreamingSpeechGenerator,
    Voice,
};

/// How long a quota refusal that names no wait holds.
const DEFAULT_QUOTA_BACKOFF: Duration = Duration::from_secs(60);

struct SpeechBlock {
    until: Instant,
    err: ProviderError,
}

type ClockFn = Arc<dyn Fn() -> Instant + Send + Sync>;

/// Remembers when a speech provider refused for quota or rate limits, so later
/// requests fail at once with the same error until it lifts.
#[derive(Clone, Default)]
pub struct SpeechQuota {
    inner: Arc<SpeechQuotaInner>,
}

#[derive(Default)]
struct SpeechQuotaInner {
    blocked: Mutex<HashMap<String, SpeechBlock>>,
    now: Option<ClockFn>,
}

impl SpeechQuota {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn with_clock(now: ClockFn) -> Self {
        Self {
            inner: Arc::new(SpeechQuotaInner {
                blocked: Mutex::new(HashMap::new()),
                now: Some(now),
            }),
        }
    }

    /// Returns `gen` with its calls gated on `key` (a workspace's provider).
    /// A streaming generator stays streaming.
    pub fn wrap(
        &self,
        key: impl Into<String>,
        generator: Arc<dyn SpeechGenerator>,
    ) -> Arc<dyn SpeechGenerator> {
        let key = key.into();
        if let Some(stream) = Arc::clone(&generator).as_streaming() {
            Arc::new(QuotaGatedStreamingSpeech {
                inner: stream,
                quota: self.clone(),
                key,
            })
        } else {
            Arc::new(QuotaGatedSpeech {
                inner: generator,
                quota: self.clone(),
                key,
            })
        }
    }

    fn clock(&self) -> Instant {
        match &self.inner.now {
            Some(f) => f(),
            None => Instant::now(),
        }
    }

    pub(crate) fn refusal(&self, key: &str) -> Option<ProviderError> {
        let mut map = self.inner.blocked.lock().unwrap_or_else(|e| e.into_inner());
        let b = map.get(key)?;
        let now = self.clock();
        if now >= b.until {
            map.remove(key);
            return None;
        }
        let mut err = b.err.clone();
        err.retry_after = b.until.saturating_duration_since(now);
        Some(err)
    }

    pub(crate) fn observe(&self, key: &str, err: &ProviderError) {
        if err.kind != ErrorKind::Quota && err.kind != ErrorKind::RateLimit {
            return;
        }
        let wait = if err.retry_after.is_zero() {
            DEFAULT_QUOTA_BACKOFF
        } else {
            err.retry_after
        };
        let until = self.clock() + wait;
        let mut map = self.inner.blocked.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(
            key.to_owned(),
            SpeechBlock {
                until,
                err: err.clone(),
            },
        );
    }
}

struct QuotaGatedSpeech {
    inner: Arc<dyn SpeechGenerator>,
    quota: SpeechQuota,
    key: String,
}

impl Provider for QuotaGatedSpeech {
    fn id(&self) -> &str {
        self.inner.id()
    }
    fn label(&self) -> &str {
        self.inner.label()
    }
    fn check(&self) -> BoxFuture<'_, Result<(), ProviderError>> {
        self.inner.check()
    }
    fn as_speech(self: Arc<Self>) -> Option<Arc<dyn SpeechGenerator>> {
        Some(self)
    }
}

impl SpeechGenerator for QuotaGatedSpeech {
    fn voices(&self) -> Vec<Voice> {
        self.inner.voices()
    }
    fn default_voice(&self) -> &str {
        self.inner.default_voice()
    }
    fn generate_speech<'a>(
        &'a self,
        req: SpeechRequest,
    ) -> BoxFuture<'a, Result<SpeechClip, ProviderError>> {
        Box::pin(async move {
            if let Some(err) = self.quota.refusal(&self.key) {
                return Err(err);
            }
            let res = self.inner.generate_speech(req).await;
            if let Err(ref err) = res {
                self.quota.observe(&self.key, err);
            }
            res
        })
    }
}

struct QuotaGatedStreamingSpeech {
    inner: Arc<dyn StreamingSpeechGenerator>,
    quota: SpeechQuota,
    key: String,
}

impl Provider for QuotaGatedStreamingSpeech {
    fn id(&self) -> &str {
        self.inner.id()
    }
    fn label(&self) -> &str {
        self.inner.label()
    }
    fn check(&self) -> BoxFuture<'_, Result<(), ProviderError>> {
        self.inner.check()
    }
    fn as_speech(self: Arc<Self>) -> Option<Arc<dyn SpeechGenerator>> {
        Some(self)
    }
    fn as_streaming_speech(self: Arc<Self>) -> Option<Arc<dyn StreamingSpeechGenerator>> {
        Some(self)
    }
}

impl SpeechGenerator for QuotaGatedStreamingSpeech {
    fn voices(&self) -> Vec<Voice> {
        self.inner.voices()
    }
    fn default_voice(&self) -> &str {
        self.inner.default_voice()
    }
    fn generate_speech<'a>(
        &'a self,
        req: SpeechRequest,
    ) -> BoxFuture<'a, Result<SpeechClip, ProviderError>> {
        Box::pin(async move {
            if let Some(err) = self.quota.refusal(&self.key) {
                return Err(err);
            }
            let res = self.inner.generate_speech(req).await;
            if let Err(ref err) = res {
                self.quota.observe(&self.key, err);
            }
            res
        })
    }
    fn as_streaming(self: Arc<Self>) -> Option<Arc<dyn StreamingSpeechGenerator>> {
        Some(self)
    }
}

impl StreamingSpeechGenerator for QuotaGatedStreamingSpeech {
    fn stream_speech<'a>(
        &'a self,
        req: SpeechRequest,
        on_chunk: Option<SpeechChunkFn>,
    ) -> BoxFuture<'a, Result<SpeechClip, ProviderError>> {
        Box::pin(async move {
            if let Some(err) = self.quota.refusal(&self.key) {
                return Err(err);
            }
            let res = self.inner.stream_speech(req, on_chunk).await;
            if let Err(ref err) = res {
                self.quota.observe(&self.key, err);
            }
            res
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct CountingSpeech {
        calls: Arc<AtomicUsize>,
        err: Mutex<Option<ProviderError>>,
    }

    impl Provider for CountingSpeech {
        fn id(&self) -> &str {
            "counting"
        }
        fn label(&self) -> &str {
            "Counting"
        }
        fn check(&self) -> BoxFuture<'_, Result<(), ProviderError>> {
            Box::pin(async { Ok(()) })
        }
        fn as_speech(self: Arc<Self>) -> Option<Arc<dyn SpeechGenerator>> {
            Some(self)
        }
    }

    impl SpeechGenerator for CountingSpeech {
        fn voices(&self) -> Vec<Voice> {
            vec![]
        }
        fn default_voice(&self) -> &str {
            "Kore"
        }
        fn generate_speech<'a>(
            &'a self,
            _req: SpeechRequest,
        ) -> BoxFuture<'a, Result<SpeechClip, ProviderError>> {
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::SeqCst);
                if let Some(e) = self.err.lock().unwrap().clone() {
                    return Err(e);
                }
                Ok(SpeechClip {
                    data: b"wav".to_vec(),
                    content_type: "audio/wav".into(),
                    duration_ms: 1000,
                    model: "m".into(),
                })
            })
        }
    }

    #[tokio::test]
    async fn speech_quota_holds_back_until_retry_after_elapses() {
        let base = Instant::now();
        let offset = Arc::new(Mutex::new(Duration::ZERO));
        let offset_clock = Arc::clone(&offset);
        let quota = SpeechQuota::with_clock(Arc::new(move || base + *offset_clock.lock().unwrap()));

        let calls = Arc::new(AtomicUsize::new(0));
        let mut pe = ProviderError::new("gemini", ErrorKind::RateLimit, "too fast");
        pe.retry_after = Duration::from_secs(30);
        let inner = Arc::new(CountingSpeech {
            calls: Arc::clone(&calls),
            err: Mutex::new(Some(pe)),
        });

        let wrapped = quota.wrap("ws/gemini", inner.clone());

        // First call hits provider and gets blocked.
        let err = wrapped
            .generate_speech(SpeechRequest {
                text: "hi".into(),
                ..Default::default()
            })
            .await
            .expect_err("first refusal");
        assert_eq!(err.kind, ErrorKind::RateLimit);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Second call 10s later is short-circuited without calling provider.
        *offset.lock().unwrap() = Duration::from_secs(10);
        let err = wrapped
            .generate_speech(SpeechRequest {
                text: "hi".into(),
                ..Default::default()
            })
            .await
            .expect_err("short-circuited");
        assert_eq!(err.kind, ErrorKind::RateLimit);
        assert_eq!(err.retry_after, Duration::from_secs(20));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // After 31s, quota lifts and provider succeeds.
        *inner.err.lock().unwrap() = None;
        *offset.lock().unwrap() = Duration::from_secs(31);
        let clip = wrapped
            .generate_speech(SpeechRequest {
                text: "hi".into(),
                ..Default::default()
            })
            .await
            .expect("lifted");
        assert_eq!(clip.model, "m");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
