//! In-flight and recently completed speech pre-synthesis broker.
//! Ported from `server/internal/speech/broker.go`.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::sync::watch;
use tokio::task::AbortHandle;

/// Bumps whenever the synthesized audio changes for identical inputs
/// (provider, voice, style, text).
pub const CACHE_VERSION: &str = "2";

const DEFAULT_BROKER_TTL: Duration = Duration::from_secs(120);
const DEFAULT_BROKER_MAX_KEYS: usize = 64;
const DEFAULT_PRE_SYNTH_LIMIT: Duration = Duration::from_secs(60);

/// Identifies a synthesized clip for a given provider, voice, style and
/// speakable text, shared between live pre-synthesis and blob storage keys.
pub fn cache_hash(provider_id: &str, voice_name: &str, voice_style: &str, text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(CACHE_VERSION.as_bytes());
    hasher.update([0]);
    hasher.update(provider_id.as_bytes());
    hasher.update([0]);
    hasher.update(voice_name.as_bytes());
    hasher.update([0]);
    hasher.update(voice_style.as_bytes());
    hasher.update([0]);
    hasher.update(text.as_bytes());
    let sum = hasher.finalize();
    hex::encode(&sum[..12])
}

/// Completed synthesized speech clip returned by [`Broker::subscribe`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthesizedClip {
    pub wav: Vec<u8>,
    pub model: String,
}

#[derive(Debug, Clone)]
struct PcmSlice {
    pcm: Vec<u8>,
    sample_rate: u32,
}

#[derive(Debug)]
struct EntryState {
    created_at: Instant,
    finished_at: Option<Instant>,
    chunks: Vec<PcmSlice>,
    wav: Vec<u8>,
    model: String,
    err: Option<String>,
    done: bool,
    abort: Option<AbortHandle>,
}

#[derive(Debug)]
struct BrokerEntry {
    state: Mutex<EntryState>,
    /// Broadcasts `(chunks.len(), done)` so subscribers wake with zero race.
    progress_tx: watch::Sender<(usize, bool)>,
    progress_rx: watch::Receiver<(usize, bool)>,
}

impl BrokerEntry {
    fn new(now: Instant) -> Self {
        let (progress_tx, progress_rx) = watch::channel((0usize, false));
        Self {
            state: Mutex::new(EntryState {
                created_at: now,
                finished_at: None,
                chunks: Vec::new(),
                wav: Vec::new(),
                model: String::new(),
                err: None,
                done: false,
                abort: None,
            }),
            progress_tx,
            progress_rx,
        }
    }

    fn cancel(&self) {
        if let Some(handle) = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .abort
            .take()
        {
            handle.abort();
        }
    }
}

/// Sink passed to a synthesis task started via [`Broker::start`] for streaming
/// 16-bit mono PCM chunks to live subscribers.
#[derive(Clone)]
pub struct ChunkSink {
    entry: Arc<BrokerEntry>,
}

impl ChunkSink {
    pub fn push(&self, pcm: &[u8], sample_rate: u32) {
        if pcm.is_empty() {
            return;
        }
        let len = {
            let mut st = self.entry.state.lock().unwrap_or_else(|e| e.into_inner());
            st.chunks.push(PcmSlice {
                pcm: pcm.to_vec(),
                sample_rate,
            });
            st.chunks.len()
        };
        let _ = self.entry.progress_tx.send((len, false));
    }
}

#[derive(Debug)]
struct BrokerInner {
    ttl: Duration,
    max_keys: usize,
    state: Mutex<BrokerMap>,
}

#[derive(Debug)]
struct BrokerMap {
    entries: HashMap<String, Arc<BrokerEntry>>,
    closed: bool,
}

/// Coordinates in-flight and recently completed speech pre-synthesis so the
/// runner can start voicing sentence 1 while the model is still writing, and
/// an HTTP speech stream request immediately subscribes to its live PCM chunks
/// without duplicating the provider call.
#[derive(Debug, Clone)]
pub struct Broker {
    inner: Arc<BrokerInner>,
}

impl Default for Broker {
    fn default() -> Self {
        Self::new(DEFAULT_BROKER_TTL)
    }
}

impl Broker {
    /// Returns a pre-synthesis broker that retains completed clips for `ttl`.
    pub fn new(ttl: Duration) -> Self {
        let ttl = if ttl.is_zero() {
            DEFAULT_BROKER_TTL
        } else {
            ttl
        };
        Self {
            inner: Arc::new(BrokerInner {
                ttl,
                max_keys: DEFAULT_BROKER_MAX_KEYS,
                state: Mutex::new(BrokerMap {
                    entries: HashMap::new(),
                    closed: false,
                }),
            }),
        }
    }

    /// Kicks off background synthesis for `key` if not already running or cached.
    pub fn start<F, Fut>(&self, key: &str, f: F)
    where
        F: FnOnce(ChunkSink) -> Fut + Send + 'static,
        Fut: Future<Output = Result<SynthesizedClip, String>> + Send + 'static,
    {
        if key.is_empty() {
            return;
        }
        let now = Instant::now();
        let entry = {
            let mut map = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if map.closed {
                return;
            }
            prune_locked(&mut map.entries, self.inner.ttl, now);
            if let Some(existing) = map.entries.get(key) {
                let valid = {
                    let st = existing.state.lock().unwrap_or_else(|e| e.into_inner());
                    !st.done
                        || (st.err.is_none()
                            && st.finished_at.is_some_and(|fin| {
                                now.saturating_duration_since(fin) < self.inner.ttl
                            }))
                };
                if valid {
                    return;
                }
                map.entries.remove(key);
            }
            let entry = Arc::new(BrokerEntry::new(now));
            map.entries.insert(key.to_owned(), Arc::clone(&entry));
            evict_overflow_locked(&mut map.entries, self.inner.max_keys);
            entry
        };

        let sink = ChunkSink {
            entry: Arc::clone(&entry),
        };
        let entry_bg = Arc::clone(&entry);
        let inner_bg = Arc::clone(&self.inner);
        let key_owned = key.to_owned();

        let handle = tokio::spawn(async move {
            let res = match tokio::time::timeout(DEFAULT_PRE_SYNTH_LIMIT, f(sink)).await {
                Ok(r) => r,
                Err(_) => Err("speech pre-synthesis timed out".to_owned()),
            };
            let failed = res.is_err();
            let len = {
                let mut st = entry_bg.state.lock().unwrap_or_else(|e| e.into_inner());
                match res {
                    Ok(clip) => {
                        st.wav = clip.wav;
                        st.model = clip.model;
                    }
                    Err(e) => {
                        st.err = Some(e);
                    }
                }
                st.done = true;
                st.finished_at = Some(Instant::now());
                st.abort = None;
                st.chunks.len()
            };
            let _ = entry_bg.progress_tx.send((len, true));

            if failed {
                let mut map = inner_bg.state.lock().unwrap_or_else(|e| e.into_inner());
                if map
                    .entries
                    .get(&key_owned)
                    .is_some_and(|cur| Arc::ptr_eq(cur, &entry_bg))
                {
                    map.entries.remove(&key_owned);
                }
            }
        });

        let mut st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.done {
            st.abort = Some(handle.abort_handle());
        }
    }

    /// Attaches to an in-flight or completed pre-synthesis for `key`, streaming
    /// every PCM chunk in order to `on_chunk` and returning the final WAV and
    /// model. Returns `None` when `key` is not in the broker.
    pub async fn subscribe<F>(
        &self,
        key: &str,
        mut on_chunk: Option<F>,
    ) -> Option<Result<SynthesizedClip, String>>
    where
        F: FnMut(&[u8], u32) -> Result<(), String>,
    {
        if key.is_empty() {
            return None;
        }
        let now = Instant::now();
        let entry = {
            let mut map = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let entry = map.entries.get(key)?.clone();
            let expired = {
                let st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
                st.done
                    && (st.err.is_some()
                        || st.finished_at.is_some_and(|fin| {
                            now.saturating_duration_since(fin) >= self.inner.ttl
                        }))
            };
            if expired {
                map.entries.remove(key);
                return None;
            }
            entry
        };

        let mut rx = entry.progress_rx.clone();
        let mut idx = 0usize;

        loop {
            let (batch, done, final_res) = {
                let st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
                let batch = st.chunks[idx..].to_vec();
                let new_idx = idx + batch.len();
                let done = st.done && new_idx >= st.chunks.len();
                let final_res = if done {
                    Some(match &st.err {
                        Some(err) => Err(err.clone()),
                        None => Ok(SynthesizedClip {
                            wav: st.wav.clone(),
                            model: st.model.clone(),
                        }),
                    })
                } else {
                    None
                };
                (batch, done, final_res)
            };

            idx += batch.len();
            if let Some(ref mut cb) = on_chunk {
                for ch in &batch {
                    if let Err(e) = cb(&ch.pcm, ch.sample_rate) {
                        return Some(Err(e));
                    }
                }
            }
            if done {
                return final_res;
            }

            // Wait until either more chunks arrive or the entry finishes.
            loop {
                let (avail, finished) = *rx.borrow_and_update();
                if avail > idx || finished {
                    break;
                }
                if rx.changed().await.is_err() {
                    return Some(Err("speech broker closed".to_owned()));
                }
            }
        }
    }

    /// Cancels all in-flight pre-synthesis tasks and clears the broker.
    pub fn close(&self) {
        let entries: Vec<Arc<BrokerEntry>> = {
            let mut map = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            map.closed = true;
            map.entries.drain().map(|(_, v)| v).collect()
        };
        for entry in entries {
            entry.cancel();
            let len = {
                let mut st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
                if !st.done {
                    st.done = true;
                    st.err = Some("broker closed".to_owned());
                }
                st.chunks.len()
            };
            let _ = entry.progress_tx.send((len, true));
        }
    }
}

fn prune_locked(entries: &mut HashMap<String, Arc<BrokerEntry>>, ttl: Duration, now: Instant) {
    entries.retain(|_, entry| {
        let st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
        !(st.done
            && st
                .finished_at
                .is_some_and(|fin| now.saturating_duration_since(fin) >= ttl))
    });
}

fn evict_overflow_locked(entries: &mut HashMap<String, Arc<BrokerEntry>>, max_keys: usize) {
    while entries.len() > max_keys {
        let oldest = entries
            .iter()
            .map(|(k, e)| {
                let created = e.state.lock().unwrap_or_else(|e| e.into_inner()).created_at;
                (k.clone(), created)
            })
            .min_by_key(|(_, t)| *t)
            .map(|(k, _)| k);
        let Some(oldest) = oldest else {
            return;
        };
        if let Some(entry) = entries.remove(&oldest) {
            entry.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::sync::Notify;

    use super::*;
    use crate::speech::wav::wav_from_pcm;

    #[test]
    fn cache_hash_is_stable_24_hex_chars() {
        let h1 = cache_hash("gemini", "Puck", "warm", "Hello world.");
        let h2 = cache_hash("gemini", "Puck", "warm", "Hello world.");
        let h3 = cache_hash("gemini", "Kore", "warm", "Hello world.");
        assert_eq!(h1.len(), 24);
        assert_eq!(h1, h2);
        assert_ne!(h1, h3);
    }

    #[tokio::test]
    async fn broker_streams_in_flight_and_caches() {
        let b = Broker::new(Duration::from_secs(60));
        let ch1 = vec![0x01u8, 0x02, 0x03, 0x04];
        let ch2 = vec![0x05u8, 0x06, 0x07, 0x08];
        let release = Arc::new(Notify::new());
        let started = Arc::new(Notify::new());
        let calls = Arc::new(AtomicUsize::new(0));

        {
            let ch1 = ch1.clone();
            let ch2 = ch2.clone();
            let release = Arc::clone(&release);
            let started = Arc::clone(&started);
            let calls = Arc::clone(&calls);
            b.start("k1", move |sink| async move {
                calls.fetch_add(1, Ordering::SeqCst);
                sink.push(&ch1, 24_000);
                started.notify_one();
                release.notified().await;
                sink.push(&ch2, 24_000);
                let mut full = ch1;
                full.extend_from_slice(&ch2);
                Ok(SynthesizedClip {
                    wav: wav_from_pcm(&full, 24_000),
                    model: "gemini-3.8-flash-tts".into(),
                })
            });
        }
        started.notified().await;

        // Duplicate start is singleflighted.
        {
            let calls = Arc::clone(&calls);
            b.start("k1", move |_sink| async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Err("must not run".into())
            });
        }

        let mut got: Vec<Vec<u8>> = Vec::new();
        let release_cb = Arc::clone(&release);
        let res = b
            .subscribe(
                "k1",
                Some(|pcm: &[u8], _rate: u32| {
                    got.push(pcm.to_vec());
                    if got.len() == 1 {
                        release_cb.notify_one();
                    }
                    Ok(())
                }),
            )
            .await
            .expect("hit")
            .expect("ok");

        assert_eq!(res.model, "gemini-3.8-flash-tts");
        assert_eq!(res.wav.len(), 44 + ch1.len() + ch2.len());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(got, vec![ch1, ch2]);

        b.close();
    }
}
