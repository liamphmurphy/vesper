//! Port of `server/internal/semantic/embedder.go`: local text embedders.
//!
//! Go's optional `QueryEmbedder` and `io.Closer` interfaces, and the
//! `*SwappableEmbedder` type assertion in the service, become defaulted
//! methods of [`Embedder`] ([`Embedder::embed_query`], [`Embedder::close`],
//! [`Embedder::as_swappable`]). Go's `context.Context` cancellation is dropping the
//! returned future.
//!
//! Character classes (`unicode.IsLetter`/`IsDigit`/`IsLower`/`IsUpper`) map to
//! the nearest `char` methods; they agree on ASCII and differ only on rare
//! Unicode categories.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use vesper_core::error::AppError;

use super::f16::normalize;
use super::model_manager::{DEFAULT_NEURAL_MODEL_SPEC, resolve_neural_model_dir};

/// Turns text into L2-normalized dense `f32` vectors completely locally (zero
/// network calls, zero cloud egress).
pub trait Embedder: Send + Sync {
    fn model(&self) -> String;
    fn dim(&self) -> usize;
    fn embed<'a>(&'a self, texts: &'a [String]) -> BoxFuture<'a, Result<Vec<Vec<f32>>, AppError>>;

    /// Go `QueryEmbedder`: asymmetric retrieval models (BGE, Snowflake
    /// Arctic-Embed) prepend an instruction prefix to search queries while
    /// encoding indexed passages without one. `None` means the embedder
    /// doesn't distinguish queries from passages.
    fn embed_query<'a>(
        &'a self,
        _query: &'a str,
    ) -> Option<BoxFuture<'a, Result<Vec<f32>, AppError>>> {
        None
    }

    /// Go `io.Closer`: releases any underlying local process.
    fn close(&self) -> BoxFuture<'_, Result<(), AppError>> {
        Box::pin(async { Ok(()) })
    }

    /// Go's `*SwappableEmbedder` type assertion: `Some` for an embedder that
    /// can be upgraded in place.
    fn as_swappable(&self) -> Option<&SwappableEmbedder> {
        None
    }
}

/// An embedding failure from a closed [`NativeMacEmbedder`].
#[derive(Debug, thiserror::Error)]
#[error("vesper-embed: embedder is closed")]
pub struct EmbedderClosed;

// -----------------------------------------------------------------------------
// SwappableEmbedder
// -----------------------------------------------------------------------------

/// Delegates to a live [`Embedder`] that can be atomically upgraded (for
/// example from the fallback to a freshly downloaded local neural bi-encoder)
/// without interrupting in-flight calls or restarting the server.
pub struct SwappableEmbedder {
    inner: RwLock<(Arc<dyn Embedder>, u64)>,
}

impl SwappableEmbedder {
    pub fn new(initial: Option<Arc<dyn Embedder>>) -> Self {
        let initial = initial.unwrap_or_else(|| Arc::new(LocalConceptEmbedder));
        Self {
            inner: RwLock::new((initial, 0)),
        }
    }

    fn snapshot(&self) -> (Arc<dyn Embedder>, u64) {
        match self.inner.read() {
            Ok(g) => (g.0.clone(), g.1),
            Err(p) => {
                let g = p.into_inner();
                (g.0.clone(), g.1)
            }
        }
    }

    /// Snapshots the active embedder and its monotonic swap generation so a
    /// caller can embed and detect a concurrent [`SwappableEmbedder::swap`].
    pub fn current_embedder(&self) -> (Arc<dyn Embedder>, u64) {
        self.snapshot()
    }

    /// Atomically installs `next` as the active embedder and closes the
    /// previous one (waiting out any in-flight subprocess call on it).
    pub async fn swap(&self, next: Arc<dyn Embedder>) {
        let prev = {
            let mut g = match self.inner.write() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let prev = std::mem::replace(&mut g.0, next);
            g.1 += 1;
            prev
        };
        // A close failure on the replaced embedder is not actionable.
        let _ = prev.close().await;
    }
}

impl Embedder for SwappableEmbedder {
    fn model(&self) -> String {
        self.snapshot().0.model()
    }

    fn dim(&self) -> usize {
        self.snapshot().0.dim()
    }

    fn embed<'a>(&'a self, texts: &'a [String]) -> BoxFuture<'a, Result<Vec<Vec<f32>>, AppError>> {
        let cur = self.snapshot().0;
        Box::pin(async move { cur.embed(texts).await })
    }

    fn embed_query<'a>(
        &'a self,
        query: &'a str,
    ) -> Option<BoxFuture<'a, Result<Vec<f32>, AppError>>> {
        let cur = self.snapshot().0;
        Some(Box::pin(async move {
            if let Some(fut) = cur.embed_query(query) {
                return fut.await;
            }
            let texts = [query.to_owned()];
            let mut vecs = cur.embed(&texts).await?;
            if vecs.is_empty() {
                return Ok(Vec::new());
            }
            Ok(vecs.swap_remove(0))
        }))
    }

    fn close(&self) -> BoxFuture<'_, Result<(), AppError>> {
        let cur = self.snapshot().0;
        Box::pin(async move { cur.close().await })
    }

    fn as_swappable(&self) -> Option<&SwappableEmbedder> {
        Some(self)
    }
}

/// Resolves the best available local embedder for this machine.
pub async fn default_embedder() -> Arc<SwappableEmbedder> {
    default_embedder_for_data_dir(Path::new("")).await
}

/// Resolves the best available local embedder on this machine, preferring an
/// installed on-device neural retrieval bi-encoder via `vesper-embed` on
/// macOS, falling back to Apple NaturalLanguage (`apple-nl-en-v1`) and finally
/// the pure-Rust [`LocalConceptEmbedder`].
pub async fn default_embedder_for_data_dir(data_dir: &Path) -> Arc<SwappableEmbedder> {
    let backend = env_trimmed("VESPER_EMBED_BACKEND").to_lowercase();
    let concept = || Arc::new(SwappableEmbedder::new(Some(Arc::new(LocalConceptEmbedder))));
    if backend == "local-concept" {
        return concept();
    }
    if let Some(http) = HttpEmbedder::from_env() {
        return Arc::new(SwappableEmbedder::new(Some(Arc::new(http))));
    }
    if !cfg!(target_os = "macos") {
        return concept();
    }
    let Some(bin) = resolve_native_embed_bin() else {
        return concept();
    };
    if backend != "apple-nl" {
        let spec = &*DEFAULT_NEURAL_MODEL_SPEC;
        if let Some((model_dir, model_id)) = resolve_neural_model_dir(data_dir, &spec.id) {
            let prefix = std::env::var("VESPER_EMBED_QUERY_PREFIX")
                .unwrap_or_else(|_| spec.query_prefix.clone());
            let neural = Arc::new(NativeMacEmbedder::new_neural(
                bin.clone(),
                model_dir,
                &model_id,
                &prefix,
            ));
            if probe_ok(neural.as_ref()).await {
                return Arc::new(SwappableEmbedder::new(Some(neural)));
            }
            let _ = neural.close().await;
        }
    }
    let native = Arc::new(NativeMacEmbedder::new(bin));
    if probe_ok(native.as_ref()).await {
        return Arc::new(SwappableEmbedder::new(Some(native)));
    }
    let _ = native.close().await;
    concept()
}

/// Whether `emb` embeds one probe text into a non-empty vector.
pub(crate) async fn probe_ok(emb: &NativeMacEmbedder) -> bool {
    let texts = ["probe".to_owned()];
    matches!(emb.embed(&texts).await, Ok(v) if v.len() == 1 && v.first().is_some_and(|x| !x.is_empty()))
}

fn env_trimmed(key: &str) -> String {
    std::env::var(key)
        .map(|v| v.trim().to_owned())
        .unwrap_or_default()
}

// -----------------------------------------------------------------------------
// Pure-Rust Local Concept + Subword Embedder (384-dim, zero dependencies)
// -----------------------------------------------------------------------------

const LOCAL_CONCEPT_DIM: usize = 384;
pub(crate) const LOCAL_CONCEPT_MODEL: &str = "local-concept-v1";

/// Produces 384-dim normalized semantic vectors using stemmed tokens, curated
/// conceptual synonym groups, bigrams, and character n-grams projected via
/// signed feature hashing (Weinberger count-sketch). Zero network egress,
/// deterministic.
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalConceptEmbedder;

impl LocalConceptEmbedder {
    pub fn new() -> Self {
        Self
    }

    /// Embeds one text synchronously.
    pub fn embed_one(&self, text: &str) -> Vec<f32> {
        let mut vec = vec![0.0_f32; LOCAL_CONCEPT_DIM];
        let tokens = tokenize_semantic(text);
        if tokens.is_empty() {
            return vec;
        }

        // Title/first-line tokens receive a mild positional boost.
        let title_end = match text.find('\n') {
            Some(nl) if nl > 0 => tokenize_semantic(&text[..nl]).len(),
            _ => 0,
        };

        for (idx, raw) in tokens.iter().enumerate() {
            if is_stopword(raw) {
                continue;
            }
            let weight: f32 = if idx < title_end { 1.45 } else { 1.0 };
            let stem = light_stem(raw);
            add_hashed_feature(&mut vec, &[b"w:", stem.as_bytes()].concat(), weight);

            // Expand semantic concept clusters so non-overlapping synonyms
            // share dense geometry.
            let concepts = CONCEPT_INDEX
                .get(stem.as_str())
                .or_else(|| CONCEPT_INDEX.get(raw.as_str()));
            if let Some(concepts) = concepts {
                for c in concepts {
                    add_hashed_feature(&mut vec, &[b"c:", c.as_bytes()].concat(), weight * 1.15);
                }
            }

            // Character 3-grams and 4-grams capture morphology, prefixes and
            // identifier roots.
            if stem.len() >= 4 {
                let mut padded = Vec::with_capacity(stem.len() + 2);
                padded.push(b'^');
                padded.extend_from_slice(stem.as_bytes());
                padded.push(b'$');
                for w in padded.windows(3) {
                    add_hashed_feature(&mut vec, &[b"g3:", w].concat(), weight * 0.22);
                }
                for w in padded.windows(4) {
                    add_hashed_feature(&mut vec, &[b"g4:", w].concat(), weight * 0.18);
                }
            }

            // Adjacent non-stopword bigrams preserve phrase intent
            // (e.g. "split pane", "dark mode").
            if let Some(next) = tokens.get(idx + 1)
                && !is_stopword(next)
            {
                let next_stem = light_stem(next);
                add_hashed_feature(
                    &mut vec,
                    &[b"bi:", stem.as_bytes(), b"_", next_stem.as_bytes()].concat(),
                    weight * 0.55,
                );
            }
        }
        normalize(&vec)
    }
}

impl Embedder for LocalConceptEmbedder {
    fn model(&self) -> String {
        LOCAL_CONCEPT_MODEL.to_owned()
    }

    fn dim(&self) -> usize {
        LOCAL_CONCEPT_DIM
    }

    fn embed<'a>(&'a self, texts: &'a [String]) -> BoxFuture<'a, Result<Vec<Vec<f32>>, AppError>> {
        Box::pin(async move { Ok(texts.iter().map(|t| self.embed_one(t)).collect()) })
    }
}

fn add_hashed_feature(vec: &mut [f32], key: &[u8], weight: f32) {
    let h1 = fnv64a(key);
    let h2 = fnv64a(&[b"s:", key].concat());
    let n = vec.len() as u64;
    let sign1: f32 = if (h1 >> 63) & 1 == 1 { -1.0 } else { 1.0 };
    vec[(h1 % n) as usize] += sign1 * weight;
    let sign2: f32 = if (h2 >> 63) & 1 == 1 { -1.0 } else { 1.0 };
    vec[(h2 % n) as usize] += sign2 * weight * 0.5;
}

/// 64-bit FNV-1a (Go `hash/fnv.New64a`).
fn fnv64a(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Splits camelCase, snake_case, kebab-case and prose into lowercase
/// alphanumeric words so code identifiers match natural-language queries.
pub(crate) fn tokenize_semantic(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev: Option<char> = None;
    for r in text.chars() {
        if r.is_alphabetic() || r.is_numeric() {
            if !cur.is_empty() && prev.is_some_and(char::is_lowercase) && r.is_uppercase() {
                out.push(cur.to_lowercase());
                cur.clear();
            }
            cur.push(r);
            prev = Some(r);
        } else {
            if !cur.is_empty() {
                out.push(cur.to_lowercase());
                cur.clear();
            }
            prev = None;
        }
    }
    if !cur.is_empty() {
        out.push(cur.to_lowercase());
    }
    out
}

#[allow(clippy::if_same_then_else)] // mirrors the Go suffix ladder branch for branch
pub(crate) fn light_stem(w: &str) -> String {
    if w.len() <= 3 {
        return w.to_owned();
    }
    let cut = |n: usize| w[..w.len() - n].to_owned();
    if w.ends_with("ations") && w.len() > 8 {
        cut(6)
    } else if w.ends_with("ation") && w.len() > 7 {
        cut(5)
    } else if w.ends_with("ments") && w.len() > 7 {
        cut(5)
    } else if w.ends_with("ment") && w.len() > 6 {
        cut(4)
    } else if w.ends_with("ing") && w.len() > 5 {
        cut(3)
    } else if w.ends_with("ies") && w.len() > 4 {
        format!("{}y", &w[..w.len() - 3])
    } else if w.ends_with("ed") && w.len() > 4 {
        cut(2)
    } else if w.ends_with("ly") && w.len() > 4 {
        cut(2)
    } else if w.ends_with("es") && w.len() > 4 {
        cut(2)
    } else if w.ends_with('s') && !w.ends_with("ss") && w.len() > 3 {
        cut(1)
    } else {
        w.to_owned()
    }
}

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "that", "this", "with", "from", "have", "are", "was", "were", "will",
    "would", "could", "should", "into", "about", "there", "their", "them", "then", "than", "when",
    "where", "what", "which", "while", "been", "being", "just", "only", "also", "very", "more",
    "most", "some", "such", "each", "other", "over", "not", "but", "can", "all", "any", "our",
    "your", "you", "its",
];

pub(crate) fn is_stopword(w: &str) -> bool {
    w.len() <= 1 || STOPWORDS.contains(&w)
}

/// Links domain-equivalent terms to shared latent concept buckets so pure-Rust
/// embeddings bridge lexical gaps (e.g. "authentication" <-> "login",
/// "deployment" <-> "release", "budget" <-> "expenses") with zero external
/// models.
const CONCEPT_GROUPS: &[(&str, &[&str])] = &[
    (
        "auth",
        &[
            "auth",
            "authenticat",
            "login",
            "signin",
            "oauth",
            "token",
            "credential",
            "password",
            "passkey",
            "session",
            "jwt",
            "cookie",
            "sso",
            "keychain",
            "webauthn",
        ],
    ),
    (
        "security",
        &[
            "secur",
            "encrypt",
            "privacy",
            "secret",
            "vault",
            "cipher",
            "tls",
            "cert",
            "sandbox",
            "permission",
            "acl",
            "audit",
            "redact",
        ],
    ),
    (
        "deploy",
        &[
            "deploy",
            "release",
            "ship",
            "rollout",
            "publish",
            "launch",
            "ci",
            "cd",
            "pipeline",
            "staging",
            "prod",
            "production",
            "rollback",
            "cutover",
        ],
    ),
    (
        "database",
        &[
            "database",
            "db",
            "postgres",
            "postgresql",
            "sqlite",
            "sql",
            "schema",
            "migrat",
            "query",
            "index",
            "table",
            "column",
            "transaction",
            "wal",
            "partition",
        ],
    ),
    (
        "performance",
        &[
            "perform",
            "perf",
            "latency",
            "speed",
            "fps",
            "frame",
            "jank",
            "stutter",
            "hz",
            "promotion",
            "memory",
            "cpu",
            "battery",
            "thermal",
            "cache",
            "optimiz",
            "profil",
        ],
    ),
    (
        "streaming",
        &[
            "stream",
            "sse",
            "websocket",
            "realtime",
            "delta",
            "token",
            "ttft",
            "event",
            "notify",
            "broadcast",
        ],
    ),
    (
        "ui",
        &[
            "ui",
            "ux",
            "layout",
            "theme",
            "typography",
            "popover",
            "modal",
            "sheet",
            "sidebar",
            "inspector",
            "toolbar",
            "pane",
            "menubar",
            "navbar",
            "stylesheet",
            "animation",
        ],
    ),
    (
        "search",
        &[
            "search", "lookup", "query", "semantic", "vector", "embed", "rrf", "rank", "lexical",
            "fulltext", "tsvector", "retriev",
        ],
    ),
    (
        "mail",
        &[
            "mail",
            "email",
            "imap",
            "carddav",
            "inbox",
            "newsletter",
            "receipt",
            "triage",
            "butler",
            "folder",
            "sender",
            "subject",
            "icloud",
            "contact",
        ],
    ),
    (
        "git",
        &[
            "git",
            "github",
            "branch",
            "commit",
            "diff",
            "patch",
            "pr",
            "pull",
            "merge",
            "rebase",
            "review",
            "repo",
            "repository",
            "checkout",
            "worktree",
        ],
    ),
    (
        "offline",
        &[
            "offline",
            "cache",
            "queue",
            "sync",
            "reconnect",
            "boot",
            "startup",
            "persist",
            "snapshot",
        ],
    ),
    (
        "finance",
        &[
            "money",
            "budget",
            "spend",
            "expense",
            "income",
            "salary",
            "invest",
            "retire",
            "financial",
            "tax",
            "rent",
            "ledger",
            "invoice",
            "billing",
        ],
    ),
    (
        "health",
        &[
            "health",
            "fitness",
            "workout",
            "exercise",
            "muscle",
            "diet",
            "nutrition",
            "protein",
            "sleep",
            "mental",
            "bipolar",
            "medicat",
            "doctor",
            "alcohol",
            "drink",
        ],
    ),
    (
        "travel",
        &[
            "travel",
            "flight",
            "hotel",
            "trip",
            "airport",
            "luggage",
            "portable",
            "itinerary",
            "vacation",
            "commute",
        ],
    ),
    (
        "dnd",
        &[
            "dnd",
            "dungeon",
            "dragon",
            "campaign",
            "encounter",
            "battlemap",
            "npc",
            "quest",
            "spell",
            "weapon",
            "mastery",
            "loot",
            "tavern",
            "session",
            "umbra",
        ],
    ),
    (
        "writing",
        &[
            "novel",
            "chapter",
            "prologue",
            "fiction",
            "dystopian",
            "prose",
            "manuscript",
        ],
    ),
    (
        "apple",
        &[
            "apple", "macos", "mac", "macbook", "iphone", "ios", "watch", "airpods", "swift",
            "swiftui", "appkit", "xcode", "coreml", "webkit",
        ],
    ),
    (
        "linux",
        &[
            "linux", "nix", "nixos", "neovim", "nvim", "lazyvim", "tmux", "terminal", "shell",
            "bash", "dotfile", "vim",
        ],
    ),
    (
        "pets",
        &[
            "cat", "cats", "pet", "pets", "vet", "litter", "pippin", "sauvie", "kitten", "feline",
        ],
    ),
    (
        "career",
        &[
            "career",
            "job",
            "interview",
            "resume",
            "hiring",
            "manager",
            "promotion",
            "engineer",
            "backend",
            "golang",
        ],
    ),
];

/// Word (and stem) -> the concept buckets it belongs to. Go builds this from
/// a map with random iteration order; groups are visited in a fixed order
/// here, which changes only the float summation order of the hashed features.
pub(crate) static CONCEPT_INDEX: LazyLock<HashMap<String, Vec<&'static str>>> =
    LazyLock::new(|| {
        let mut idx: BTreeMap<String, Vec<&'static str>> = BTreeMap::new();
        for (concept, words) in CONCEPT_GROUPS {
            for raw in *words {
                for key in [(*raw).to_owned(), light_stem(raw)] {
                    if key.is_empty() {
                        continue;
                    }
                    let existing = idx.entry(key).or_default();
                    if !existing.contains(concept) {
                        existing.push(concept);
                    }
                }
            }
        }
        idx.into_iter().collect()
    });

// -----------------------------------------------------------------------------
// HTTP Neural Embedder (OpenAI `/v1/embeddings` and Ollama `/api/embed`)
// -----------------------------------------------------------------------------

/// Default model name used by [`HttpEmbedder::from_env`] when
/// `VESPER_EMBED_MODEL` is unset.
pub const DEFAULT_HTTP_EMBED_MODEL: &str = "nomic-embed-text";

const HTTP_EMBED_TIMEOUT: Duration = Duration::from_secs(30);

/// Neural embedder backed by an HTTP embedding endpoint such as Ollama
/// (`/api/embed`, `/api/embeddings`) or an OpenAI-compatible server
/// (`/v1/embeddings`). Works on both Linux and macOS.
pub struct HttpEmbedder {
    url: String,
    model: String,
    api_key: Option<String>,
    client: reqwest::Client,
    dim: AtomicUsize,
}

impl HttpEmbedder {
    /// Creates an [`HttpEmbedder`] reusing a single [`reqwest::Client`].
    pub fn new(url: impl Into<String>, model: impl Into<String>, api_key: Option<String>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(HTTP_EMBED_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let api_key = api_key
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty());
        Self {
            url: url.into().trim().to_owned(),
            model: model.into().trim().to_owned(),
            api_key,
            client,
            dim: AtomicUsize::new(0),
        }
    }

    /// Reads `VESPER_EMBED_URL`, `VESPER_EMBED_MODEL` (default
    /// `nomic-embed-text`), and optional `VESPER_EMBED_API_KEY`.
    pub fn from_env() -> Option<Self> {
        let url = env_trimmed("VESPER_EMBED_URL");
        if url.is_empty() {
            return None;
        }
        let model = {
            let m = env_trimmed("VESPER_EMBED_MODEL");
            if m.is_empty() {
                DEFAULT_HTTP_EMBED_MODEL.to_owned()
            } else {
                m
            }
        };
        let api_key = {
            let k = env_trimmed("VESPER_EMBED_API_KEY");
            if k.is_empty() { None } else { Some(k) }
        };
        Some(Self::new(url, model, api_key))
    }

    fn is_legacy_ollama_single_endpoint(&self) -> bool {
        self.url.trim_end_matches('/').ends_with("/api/embeddings")
    }

    async fn post_json(&self, body: &serde_json::Value) -> Result<serde_json::Value, AppError> {
        let mut req = self.client.post(&self.url).json(body);
        if let Some(ref key) = self.api_key {
            req = req.bearer_auth(key);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| AppError::internal(format!("http-embedder request failed: {e}")))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| AppError::internal(format!("http-embedder read body failed: {e}")))?;
        if !status.is_success() {
            let snippet: String = text.chars().take(512).collect();
            return Err(AppError::internal(format!(
                "http-embedder HTTP {status}: {snippet}"
            )));
        }
        serde_json::from_str(&text)
            .map_err(|e| AppError::internal(format!("http-embedder invalid JSON: {e}")))
    }

    async fn embed_batch(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, AppError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }

        let raw_vectors: Vec<Vec<f32>> = if self.is_legacy_ollama_single_endpoint() {
            let mut out = Vec::with_capacity(texts.len());
            for text in texts {
                let body = serde_json::json!({
                    "model": self.model,
                    "prompt": text,
                });
                let val = self.post_json(&body).await?;
                let parsed: OllamaSingleEmbedResponse = serde_json::from_value(val)
                    .map_err(|e| AppError::internal(format!("http-embedder decode: {e}")))?;
                if parsed.embedding.is_empty() {
                    return Err(AppError::internal(
                        "http-embedder: empty embedding from /api/embeddings",
                    ));
                }
                out.push(parsed.embedding);
            }
            out
        } else {
            let body = serde_json::json!({
                "model": self.model,
                "input": texts,
            });
            let val = self.post_json(&body).await?;
            parse_batch_embedding_response(val, texts.len())?
        };

        if let Some(first) = raw_vectors.first()
            && !first.is_empty()
        {
            self.dim.store(first.len(), AtomicOrdering::Relaxed);
        }

        Ok(raw_vectors.iter().map(|v| normalize(v)).collect())
    }
}

#[derive(Deserialize)]
struct OpenAiEmbedData {
    #[serde(default)]
    index: usize,
    embedding: Vec<f32>,
}

#[derive(Deserialize)]
struct OpenAiEmbedResponse {
    data: Vec<OpenAiEmbedData>,
}

#[derive(Deserialize)]
struct OllamaBatchEmbedResponse {
    embeddings: Vec<Vec<f32>>,
}

#[derive(Deserialize)]
struct OllamaSingleEmbedResponse {
    #[serde(default)]
    embedding: Vec<f32>,
}

fn parse_batch_embedding_response(
    val: serde_json::Value,
    expected: usize,
) -> Result<Vec<Vec<f32>>, AppError> {
    let vecs = if val.get("data").is_some() {
        let mut parsed: OpenAiEmbedResponse = serde_json::from_value(val)
            .map_err(|e| AppError::internal(format!("http-embedder decode OpenAI: {e}")))?;
        parsed.data.sort_by_key(|d| d.index);
        parsed
            .data
            .into_iter()
            .map(|d| d.embedding)
            .collect::<Vec<_>>()
    } else if val.get("embeddings").is_some() {
        let parsed: OllamaBatchEmbedResponse = serde_json::from_value(val)
            .map_err(|e| AppError::internal(format!("http-embedder decode Ollama: {e}")))?;
        parsed.embeddings
    } else {
        return Err(AppError::internal(
            "http-embedder: response missing 'data' (OpenAI) or 'embeddings' (Ollama)",
        ));
    };

    if vecs.len() != expected {
        return Err(AppError::internal(format!(
            "http-embedder: expected {expected} vectors, got {}",
            vecs.len()
        )));
    }
    if vecs.iter().any(Vec::is_empty) {
        return Err(AppError::internal(
            "http-embedder: response contained an empty embedding vector",
        ));
    }
    Ok(vecs)
}

impl Embedder for HttpEmbedder {
    fn model(&self) -> String {
        self.model.clone()
    }

    fn dim(&self) -> usize {
        self.dim.load(AtomicOrdering::Relaxed)
    }

    fn embed<'a>(&'a self, texts: &'a [String]) -> BoxFuture<'a, Result<Vec<Vec<f32>>, AppError>> {
        Box::pin(self.embed_batch(texts))
    }
}

// -----------------------------------------------------------------------------
// Native macOS NaturalLanguage Embedder (`vesper-embed` JSONL stdio helper)
// -----------------------------------------------------------------------------

#[derive(Serialize)]
struct EmbedRequest<'a> {
    texts: &'a [String],
    #[serde(skip_serializing_if = "str::is_empty")]
    input_type: &'a str,
}

#[derive(Deserialize)]
struct EmbedResponse {
    #[serde(default)]
    model: String,
    #[serde(default)]
    dim: usize,
    #[serde(default)]
    vectors: Vec<Vec<f32>>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Default)]
struct ProcState {
    closed: bool,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    stdout: Option<BufReader<ChildStdout>>,
}

/// Delegates sentence/passage embedding to the bundled Apple Silicon
/// `vesper-embed` Swift binary. When a model directory is configured it runs
/// the on-device Accelerate BERT retrieval bi-encoder with asymmetric query
/// prefixes; otherwise it falls back to Apple NaturalLanguage sentence
/// embeddings.
pub struct NativeMacEmbedder {
    bin_path: PathBuf,
    model_dir: String,
    model_id: String,
    query_prefix: String,
    meta: Mutex<(String, usize)>,
    proc: tokio::sync::Mutex<ProcState>,
}

impl NativeMacEmbedder {
    /// An Apple NaturalLanguage embedder (`apple-nl-en-v1`, 512-dim).
    pub fn new(bin_path: PathBuf) -> Self {
        Self {
            bin_path,
            model_dir: String::new(),
            model_id: String::new(),
            query_prefix: String::new(),
            meta: Mutex::new(("apple-nl-en-v1".to_owned(), 512)),
            proc: tokio::sync::Mutex::new(ProcState::default()),
        }
    }

    /// Configures `vesper-embed` to load a local BERT retrieval model from
    /// `model_dir` with asymmetric query embedding support.
    pub fn new_neural(
        bin_path: PathBuf,
        model_dir: impl Into<String>,
        model_id: &str,
        query_prefix: &str,
    ) -> Self {
        let model_dir = model_dir.into();
        let model_id = if model_id.is_empty() {
            Path::new(&model_dir)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            model_id.to_owned()
        };
        Self {
            bin_path,
            meta: Mutex::new((model_id.clone(), 384)),
            model_dir,
            model_id,
            query_prefix: query_prefix.to_owned(),
            proc: tokio::sync::Mutex::new(ProcState::default()),
        }
    }

    fn meta(&self) -> (String, usize) {
        match self.meta.lock() {
            Ok(g) => g.clone(),
            Err(p) => p.into_inner().clone(),
        }
    }

    fn set_meta(&self, model: &str, dim: usize) {
        let mut g = match self.meta.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if !model.is_empty() {
            model.clone_into(&mut g.0);
        }
        if dim > 0 {
            g.1 = dim;
        }
    }

    async fn stop_locked(st: &mut ProcState) -> Result<(), AppError> {
        st.stdin = None;
        st.stdout = None;
        if let Some(mut child) = st.child.take() {
            // The process is being killed; its exit status is not an error.
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        Ok(())
    }

    fn ensure_running_locked(&self, st: &mut ProcState) -> Result<(), AppError> {
        if st.closed {
            return Err(AppError::internal(EmbedderClosed));
        }
        if st.child.is_some() && st.stdin.is_some() && st.stdout.is_some() {
            return Ok(());
        }
        let mut args: Vec<&str> = vec!["--serve"];
        if !self.model_dir.is_empty() {
            args.extend(["--model-dir", &self.model_dir]);
            if !self.model_id.is_empty() {
                args.extend(["--model-id", &self.model_id]);
            }
            if !self.query_prefix.is_empty() {
                args.extend(["--query-prefix", &self.query_prefix]);
            }
        }
        let mut child = Command::new(&self.bin_path)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(AppError::internal)?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let (Some(stdin), Some(stdout)) = (stdin, stdout) else {
            return Err(AppError::internal("vesper-embed: missing stdio pipes"));
        };
        st.child = Some(child);
        st.stdin = Some(stdin);
        st.stdout = Some(BufReader::new(stdout));
        Ok(())
    }

    async fn embed_with_type(
        &self,
        texts: &[String],
        input_type: &str,
    ) -> Result<Vec<Vec<f32>>, AppError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let mut st = self.proc.lock().await;
        self.ensure_running_locked(&mut st)?;

        let mut req =
            serde_json::to_vec(&EmbedRequest { texts, input_type }).map_err(AppError::internal)?;
        req.push(b'\n');
        let wrote = match st.stdin.as_mut() {
            Some(stdin) => stdin.write_all(&req).await,
            None => Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe)),
        };
        if let Err(e) = wrote {
            Self::stop_locked(&mut st).await?;
            return Err(AppError::internal(e));
        }
        if let Some(stdin) = st.stdin.as_mut()
            && let Err(e) = stdin.flush().await
        {
            Self::stop_locked(&mut st).await?;
            return Err(AppError::internal(e));
        }
        let mut line = String::new();
        let read = match st.stdout.as_mut() {
            Some(out) => out.read_line(&mut line).await,
            None => Ok(0),
        };
        match read {
            Ok(0) => {
                Self::stop_locked(&mut st).await?;
                return Err(AppError::internal("vesper-embed: unexpected end of output"));
            }
            Err(e) => {
                Self::stop_locked(&mut st).await?;
                return Err(AppError::internal(e));
            }
            Ok(_) => {}
        }
        let resp: EmbedResponse = match serde_json::from_str(line.trim_end()) {
            Ok(r) => r,
            Err(e) => {
                Self::stop_locked(&mut st).await?;
                return Err(AppError::internal(e));
            }
        };
        if let Some(err) = resp.error.as_deref().filter(|e| !e.is_empty()) {
            return Err(AppError::internal(format!("vesper-embed: {err}")));
        }
        self.set_meta(&resp.model, resp.dim);
        if resp.vectors.len() != texts.len() {
            return Err(AppError::internal(format!(
                "vesper-embed: expected {} vectors, got {}",
                texts.len(),
                resp.vectors.len()
            )));
        }
        Ok(resp.vectors.iter().map(|v| normalize(v)).collect())
    }

    /// Encodes a search query using the model's asymmetric query prompt.
    pub async fn embed_query_async(&self, query: &str) -> Result<Vec<f32>, AppError> {
        let mut vecs = self.embed_with_type(&[query.to_owned()], "query").await?;
        if vecs.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vecs.swap_remove(0))
    }
}

impl Embedder for NativeMacEmbedder {
    fn model(&self) -> String {
        self.meta().0
    }

    fn dim(&self) -> usize {
        self.meta().1
    }

    fn embed<'a>(&'a self, texts: &'a [String]) -> BoxFuture<'a, Result<Vec<Vec<f32>>, AppError>> {
        Box::pin(self.embed_with_type(texts, "document"))
    }

    fn embed_query<'a>(
        &'a self,
        query: &'a str,
    ) -> Option<BoxFuture<'a, Result<Vec<f32>, AppError>>> {
        Some(Box::pin(self.embed_query_async(query)))
    }

    fn close(&self) -> BoxFuture<'_, Result<(), AppError>> {
        Box::pin(async move {
            let mut st = self.proc.lock().await;
            st.closed = true;
            Self::stop_locked(&mut st).await
        })
    }
}

/// Finds the `vesper-embed` helper: `VESPER_EMBED_BIN`, next to the running
/// executable, the staged macOS bundle paths, then `PATH`.
pub(crate) fn resolve_native_embed_bin() -> Option<PathBuf> {
    let env = env_trimmed("VESPER_EMBED_BIN");
    if !env.is_empty() && is_executable(Path::new(&env)) {
        return Some(PathBuf::from(env));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let adj = dir.join("vesper-embed");
        if is_executable(&adj) {
            return Some(adj);
        }
    }
    for rel in [
        Path::new("macos")
            .join("staged")
            .join("bin")
            .join("vesper-embed"),
        Path::new("..")
            .join("macos")
            .join("staged")
            .join("bin")
            .join("vesper-embed"),
    ] {
        if is_executable(&rel) {
            return Some(rel);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let cand = dir.join("vesper-embed");
            if is_executable(&cand) {
                return Some(cand);
            }
        }
    }
    None
}

pub(crate) fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| !m.is_dir() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        std::fs::metadata(path).is_ok_and(|m| !m.is_dir())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    use super::*;
    use crate::semantic::model_manager::MODEL_BGE_SMALL_EN_V15;

    struct MockClosableQueryEmbedder {
        model: String,
        dim: usize,
        doc_vec: Vec<f32>,
        query_vec: Vec<f32>,
        closed: AtomicBool,
        doc_calls: AtomicU32,
        query_calls: AtomicU32,
    }

    impl MockClosableQueryEmbedder {
        fn new(model: &str, doc_vec: Vec<f32>, query_vec: Vec<f32>) -> Arc<Self> {
            Arc::new(Self {
                model: model.to_owned(),
                dim: 2,
                doc_vec,
                query_vec,
                closed: AtomicBool::new(false),
                doc_calls: AtomicU32::new(0),
                query_calls: AtomicU32::new(0),
            })
        }
    }

    impl Embedder for MockClosableQueryEmbedder {
        fn model(&self) -> String {
            self.model.clone()
        }
        fn dim(&self) -> usize {
            self.dim
        }
        fn embed<'a>(
            &'a self,
            texts: &'a [String],
        ) -> BoxFuture<'a, Result<Vec<Vec<f32>>, AppError>> {
            self.doc_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move { Ok(texts.iter().map(|_| self.doc_vec.clone()).collect()) })
        }
        fn embed_query<'a>(
            &'a self,
            _query: &'a str,
        ) -> Option<BoxFuture<'a, Result<Vec<f32>, AppError>>> {
            self.query_calls.fetch_add(1, Ordering::SeqCst);
            Some(Box::pin(async move { Ok(self.query_vec.clone()) }))
        }
        fn close(&self) -> BoxFuture<'_, Result<(), AppError>> {
            self.closed.store(true, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }
    }

    /// Port of `TestSwappableEmbedderDelegatesAsymmetricQueriesAndClosesReplaced`.
    #[tokio::test]
    async fn swappable_embedder_delegates_asymmetric_queries_and_closes_replaced() {
        let old = MockClosableQueryEmbedder::new("apple-nl-en-v1", vec![1.0, 0.0], vec![1.0, 0.0]);
        let new =
            MockClosableQueryEmbedder::new(MODEL_BGE_SMALL_EN_V15, vec![0.0, 1.0], vec![0.6, 0.8]);

        let sw = SwappableEmbedder::new(Some(old.clone()));
        assert_eq!(sw.model(), "apple-nl-en-v1");
        let (_, gen0) = sw.current_embedder();

        sw.swap(new.clone()).await;
        assert!(
            old.closed.load(Ordering::SeqCst),
            "replaced embedder closed"
        );
        assert_eq!(sw.model(), MODEL_BGE_SMALL_EN_V15);
        assert_eq!(sw.current_embedder().1, gen0 + 1);

        let qv = match sw.embed_query("hello") {
            Some(fut) => fut.await.expect("embed query"),
            None => panic!("swappable embedder always supports queries"),
        };
        assert_eq!(qv, vec![0.6, 0.8]);
        assert_eq!(new.query_calls.load(Ordering::SeqCst), 1);
        assert_eq!(new.doc_calls.load(Ordering::SeqCst), 0);
        sw.close().await.expect("close");
        assert!(new.closed.load(Ordering::SeqCst));
    }

    /// A swappable over a plain embedder falls back to `embed` for queries.
    #[tokio::test]
    async fn swappable_query_falls_back_to_document_embedding() {
        let sw = SwappableEmbedder::new(None);
        assert_eq!(sw.model(), LOCAL_CONCEPT_MODEL);
        assert_eq!(sw.dim(), LOCAL_CONCEPT_DIM);
        let q = match sw.embed_query("passkey login") {
            Some(fut) => fut.await.expect("query"),
            None => panic!("swappable embedder always supports queries"),
        };
        assert_eq!(q.len(), LOCAL_CONCEPT_DIM);
        let norm: f32 = q.iter().map(|x| x * x).sum();
        assert!((norm - 1.0).abs() < 1e-4);
    }

    #[test]
    fn tokenizer_and_stemmer() {
        assert_eq!(
            tokenize_semantic("camelCase snake_case kebab-case HTTPServer 42"),
            vec![
                "camel",
                "case",
                "snake",
                "case",
                "kebab",
                "case",
                "httpserver",
                "42"
            ]
        );
        assert_eq!(light_stem("authentications"), "authentic");
        assert_eq!(light_stem("deployments"), "deploy");
        assert_eq!(light_stem("running"), "runn");
        assert_eq!(light_stem("policies"), "policy");
        assert_eq!(light_stem("class"), "class");
        assert_eq!(light_stem("cat"), "cat");
        assert!(is_stopword("the") && is_stopword("a") && !is_stopword("kubernetes"));
    }

    #[test]
    fn fnv_matches_reference_vectors() {
        assert_eq!(fnv64a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv64a(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv64a(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[tokio::test]
    async fn local_concept_embedder_groups_synonyms() {
        let emb = LocalConceptEmbedder::new();
        let texts: Vec<String> = [
            "login credentials",
            "OAuth passkey session cookies",
            "nutrition protein workout",
            "",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let v = emb.embed(&texts).await.expect("embed");
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        assert!(dot(&v[0], &v[1]) > dot(&v[0], &v[2]));
        assert!(v[3].iter().all(|x| *x == 0.0), "empty text embeds to zero");
        // Deterministic.
        assert_eq!(v[0], emb.embed_one("login credentials"));
    }

    /// Port of `TestNativeMacEmbedderStubAsymmetricWireProtocol`. The Go test
    /// scripts the helper in Python; the test is skipped without `python3`.
    #[cfg(unix)]
    #[tokio::test]
    async fn native_mac_embedder_stub_asymmetric_wire_protocol() {
        use std::os::unix::fs::PermissionsExt;

        if std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let args_file = dir.path().join("args.txt");
        let stub_path = dir.path().join("vesper-embed-stub");
        let script = format!(
            r#"#!/usr/bin/env python3
import json, sys
with open({args:?}, "w") as f:
    f.write("\n".join(sys.argv[1:]))
for line in sys.stdin:
    req = json.loads(line)
    it = req.get("input_type", "")
    vecs = [[0.0, 1.0] if it == "query" else [1.0, 0.0] for _ in req["texts"]]
    sys.stdout.write(json.dumps({{"model": "bge-small-en-v1.5", "dim": 2, "vectors": vecs, "error": None}}) + "\n")
    sys.stdout.flush()
"#,
            args = args_file.to_string_lossy()
        );
        std::fs::write(&stub_path, script).expect("write stub");
        std::fs::set_permissions(&stub_path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod stub");

        let emb = NativeMacEmbedder::new_neural(
            stub_path,
            "/models/bge",
            MODEL_BGE_SMALL_EN_V15,
            "prefix: ",
        );
        let doc = emb.embed(&["passage".to_owned()]).await.expect("embed doc");
        assert_eq!(doc.len(), 1);
        assert_eq!(doc[0][0], 1.0);
        let q = emb
            .embed_query_async("question")
            .await
            .expect("embed query");
        assert_eq!(q.len(), 2);
        assert_eq!(q[1], 1.0);

        let got = std::fs::read_to_string(&args_file).expect("args file");
        for want in [
            "--serve",
            "--model-dir",
            "/models/bge",
            "--model-id",
            MODEL_BGE_SMALL_EN_V15,
            "--query-prefix",
            "prefix: ",
        ] {
            assert!(got.contains(want), "expected CLI arg {want:?} in {got:?}");
        }

        // Once closed (e.g. after a swap), later calls fail cleanly instead of
        // respawning an orphaned subprocess.
        emb.close().await.expect("close");
        match emb.embed(&["after close".to_owned()]).await {
            Err(AppError::Internal(e)) => {
                assert!(e.downcast_ref::<EmbedderClosed>().is_some(), "{e}")
            }
            other => panic!("expected EmbedderClosed, got {other:?}"),
        }
    }

    async fn spawn_mock_embed_server(
        status_line: &'static str,
        body: String,
        expected_auth: Option<&'static str>,
        expected_path: &'static str,
    ) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let handle = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = vec![0u8; 8192];
            let n = sock.read(&mut buf).await.expect("read");
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(
                req.starts_with(&format!("POST {expected_path} HTTP/1.1")),
                "unexpected request: {req}"
            );
            if let Some(auth) = expected_auth {
                assert!(
                    req.to_ascii_lowercase()
                        .contains(&format!("authorization: bearer {auth}")),
                    "missing auth header: {req}"
                );
            }
            let resp = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).await.expect("write");
        });
        (addr, handle)
    }

    #[tokio::test]
    async fn http_embedder_supports_openai_format_and_auth() {
        let body = serde_json::json!({
            "data": [
                { "index": 1, "embedding": [0.0, 4.0] },
                { "index": 0, "embedding": [3.0, 0.0] }
            ]
        })
        .to_string();
        let (addr, server) =
            spawn_mock_embed_server("200 OK", body, Some("tok-123"), "/v1/embeddings").await;

        let emb = HttpEmbedder::new(
            format!("http://{addr}/v1/embeddings"),
            "text-embedding-3-small",
            Some("tok-123".to_owned()),
        );
        assert_eq!(emb.model(), "text-embedding-3-small");
        let vecs = emb
            .embed(&["first".to_owned(), "second".to_owned()])
            .await
            .expect("openai embed");
        assert_eq!(emb.dim(), 2);
        assert_eq!(vecs.len(), 2);
        // Sorted by index and L2-normalized.
        assert!((vecs[0][0] - 1.0).abs() < 1e-5 && vecs[0][1].abs() < 1e-5);
        assert!(vecs[1][0].abs() < 1e-5 && (vecs[1][1] - 1.0).abs() < 1e-5);
        server.await.expect("server");
    }

    #[tokio::test]
    async fn http_embedder_supports_ollama_embed_and_embeddings_formats() {
        // 1. Ollama /api/embed (batch).
        let body = serde_json::json!({
            "embeddings": [[3.0, 4.0], [0.0, 5.0]]
        })
        .to_string();
        let (addr, server) = spawn_mock_embed_server("200 OK", body, None, "/api/embed").await;
        let emb = HttpEmbedder::new(format!("http://{addr}/api/embed"), "nomic-embed-text", None);
        let vecs = emb
            .embed(&["a".to_owned(), "b".to_owned()])
            .await
            .expect("ollama batch embed");
        assert_eq!(emb.dim(), 2);
        assert!((vecs[0][0] - 0.6).abs() < 1e-5 && (vecs[0][1] - 0.8).abs() < 1e-5);
        assert!(vecs[1][0].abs() < 1e-5 && (vecs[1][1] - 1.0).abs() < 1e-5);
        server.await.expect("server");

        // 2. Ollama /api/embeddings (legacy single-prompt).
        let body2 = serde_json::json!({ "embedding": [0.0, 2.0] }).to_string();
        let (addr2, server2) =
            spawn_mock_embed_server("200 OK", body2, None, "/api/embeddings").await;
        let emb2 = HttpEmbedder::new(
            format!("http://{addr2}/api/embeddings"),
            "nomic-embed-text",
            None,
        );
        let vecs2 = emb2
            .embed(&["solo".to_owned()])
            .await
            .expect("ollama single embed");
        assert_eq!(vecs2.len(), 1);
        assert!(vecs2[0][0].abs() < 1e-5 && (vecs2[0][1] - 1.0).abs() < 1e-5);
        server2.await.expect("server2");
    }

    #[tokio::test]
    async fn http_embedder_reports_http_and_shape_errors() {
        let (addr, server) = spawn_mock_embed_server(
            "503 Service Unavailable",
            "model loading".to_owned(),
            None,
            "/v1/embeddings",
        )
        .await;
        let emb = HttpEmbedder::new(format!("http://{addr}/v1/embeddings"), "m", None);
        let err = emb
            .embed(&["hello".to_owned()])
            .await
            .expect_err("503 fails");
        assert!(err.to_string().contains("503"), "{err}");
        server.await.expect("server");

        // Count mismatch error.
        let bad_body = serde_json::json!({ "embeddings": [[1.0, 0.0]] }).to_string();
        let (addr2, server2) =
            spawn_mock_embed_server("200 OK", bad_body, None, "/api/embed").await;
        let emb2 = HttpEmbedder::new(format!("http://{addr2}/api/embed"), "m", None);
        let err2 = emb2
            .embed(&["one".to_owned(), "two".to_owned()])
            .await
            .expect_err("count mismatch");
        assert!(err2.to_string().contains("expected 2 vectors"), "{err2}");
        server2.await.expect("server2");
    }
}
