//! Port of `server/internal/semantic/model_manager.go`: pinned on-device
//! retrieval models, their download, and the background upgrade of the
//! service's embedder.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use vesper_core::error::AppError;

use super::bert::LocalBertEmbedder;
use super::embedder::{Embedder, probe_ok};
use super::service::Service;

/// One pinned weight/config file for a local retrieval model.
#[derive(Debug, Clone)]
pub struct NeuralModelFile {
    pub name: String,
    pub url: String,
    pub sha256: String,
}

/// Pins an immutable on-device HuggingFace BERT retrieval bi-encoder.
#[derive(Debug, Clone)]
pub struct NeuralModelSpec {
    pub id: String,
    pub dim: usize,
    pub query_prefix: String,
    pub files: Vec<NeuralModelFile>,
}

pub(crate) const DEFAULT_RETRIEVAL_QUERY_PREFIX: &str =
    "Represent this sentence for searching relevant passages: ";

/// Model ids of the known local neural retrieval bi-encoders.
pub const MODEL_ARCTIC_EMBED_XS: &str = "snowflake-arctic-embed-xs";
pub const MODEL_BGE_SMALL_EN_V15: &str = "bge-small-en-v1.5";

fn model_file(base: &str, name: &str, sha256: &str) -> NeuralModelFile {
    NeuralModelFile {
        name: name.to_owned(),
        url: format!("{base}/{name}"),
        sha256: sha256.to_owned(),
    }
}

/// Pins `Snowflake/snowflake-arctic-embed-xs` (6-layer BERT, 384-dim,
/// Apache-2.0, ~90 MB).
pub static ARCTIC_EMBED_XS_SPEC: LazyLock<NeuralModelSpec> = LazyLock::new(|| {
    let base = "https://huggingface.co/Snowflake/snowflake-arctic-embed-xs/resolve/d8c86521100d3556476a063fc2342036d45c106f";
    NeuralModelSpec {
        id: MODEL_ARCTIC_EMBED_XS.to_owned(),
        dim: 384,
        query_prefix: DEFAULT_RETRIEVAL_QUERY_PREFIX.to_owned(),
        files: vec![
            model_file(
                base,
                "config.json",
                "d7d071046ab952af96b7abad788db7ab3fc997b465e1b9914ff39707092254ec",
            ),
            model_file(
                base,
                "vocab.txt",
                "07eced375cec144d27c900241f3e339478dec958f92fddbc551f295c992038a3",
            ),
            model_file(
                base,
                "model.safetensors",
                "ee789e0b1d6ecbbd5ce37b474af556cc1a1319cee4417d9e3b11f82e90300706",
            ),
        ],
    }
});

/// Pins `BAAI/bge-small-en-v1.5` (12-layer BERT, 384-dim, MIT, ~133 MB).
pub static BGE_SMALL_EN_V15_SPEC: LazyLock<NeuralModelSpec> = LazyLock::new(|| {
    let base = "https://huggingface.co/BAAI/bge-small-en-v1.5/resolve/5c38ec7c405ec4b44b94cc5a9bb96e735b38267a";
    NeuralModelSpec {
        id: MODEL_BGE_SMALL_EN_V15.to_owned(),
        dim: 384,
        query_prefix: DEFAULT_RETRIEVAL_QUERY_PREFIX.to_owned(),
        files: vec![
            model_file(
                base,
                "config.json",
                "094f8e891b932f2000c92cfc663bac4c62069f5d8af5b5278c4306aef3084750",
            ),
            model_file(
                base,
                "vocab.txt",
                "07eced375cec144d27c900241f3e339478dec958f92fddbc551f295c992038a3",
            ),
            model_file(
                base,
                "model.safetensors",
                "3c9f31665447c8911517620762200d2245a2518d6e7208acc78cd9db317e21ad",
            ),
        ],
    }
});

/// The default on-device retrieval model downloaded on macOS.
pub static DEFAULT_NEURAL_MODEL_SPEC: LazyLock<NeuralModelSpec> =
    LazyLock::new(|| BGE_SMALL_EN_V15_SPEC.clone());

/// Whether `model` is a dense retrieval bi-encoder (as opposed to
/// `apple-nl-en-v1` or `local-concept-v1`).
pub fn is_neural_retrieval_model(model: &str) -> bool {
    matches!(model, MODEL_ARCTIC_EMBED_XS | MODEL_BGE_SMALL_EN_V15)
}

fn env_trimmed(key: &str) -> String {
    std::env::var(key)
        .map(|v| v.trim().to_owned())
        .unwrap_or_default()
}

/// Finds an already-installed local model directory for `model_id`. Search
/// order:
///  1. `VESPER_EMBED_MODEL_DIR` (explicit override; allows custom BERT
///     checkpoints)
///  2. `<exeDir>/../models/<modelID>` (bundled in `Vesper.app/Contents/Resources/models`)
///  3. `<dataDir>/models/<modelID>` (desktop persistent data dir)
///  4. `~/.cache/vesper/models/<modelID>` (shared dev cache)
///
/// Returns the directory and the resolved model id.
pub fn resolve_neural_model_dir(data_dir: &Path, model_id: &str) -> Option<(String, String)> {
    let env_dir = env_trimmed("VESPER_EMBED_MODEL_DIR");
    if !env_dir.is_empty() && has_model_files(Path::new(&env_dir)) {
        let mut id = env_trimmed("VESPER_EMBED_MODEL_ID");
        if id.is_empty() {
            id = Path::new(&env_dir)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
        }
        return Some((env_dir, id));
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("..").join("models").join(model_id));
    }
    if !data_dir.as_os_str().is_empty() && !data_dir.to_string_lossy().trim().is_empty() {
        candidates.push(data_dir.join("models").join(model_id));
    }
    if let Some(home) = home_dir() {
        candidates.push(
            home.join(".cache")
                .join("vesper")
                .join("models")
                .join(model_id),
        );
    }
    candidates
        .into_iter()
        .find(|c| has_model_files(c))
        .map(|c| (c.to_string_lossy().into_owned(), model_id.to_owned()))
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// Chooses where to download the neural model when absent.
pub fn default_neural_model_install_dir(data_dir: &Path, model_id: &str) -> PathBuf {
    if !data_dir.to_string_lossy().trim().is_empty() {
        return data_dir.join("models").join(model_id);
    }
    if let Some(home) = home_dir() {
        return home
            .join(".cache")
            .join("vesper")
            .join("models")
            .join(model_id);
    }
    std::env::temp_dir().join("vesper-models").join(model_id)
}

pub(crate) fn has_model_files(dir: &Path) -> bool {
    ["config.json", "vocab.txt", "model.safetensors"]
        .iter()
        .all(|name| std::fs::metadata(dir.join(name)).is_ok_and(|m| !m.is_dir() && m.len() > 0))
}

fn model_spec_fingerprint(spec: &NeuralModelSpec) -> String {
    let mut b = spec.id.clone();
    for f in &spec.files {
        b.push('|');
        b.push_str(&f.name);
        b.push('=');
        b.push_str(&f.sha256.to_lowercase());
    }
    b
}

/// Downloads any missing files for `spec` into `dest_dir` with HTTP Range
/// resume and exact SHA-256 verification before an atomic rename. A `.verified`
/// stamp makes a repeat call free. `client` defaults to a plain client; bound
/// the call with `tokio::time::timeout`.
pub async fn ensure_neural_model(
    spec: &NeuralModelSpec,
    dest_dir: &Path,
    client: Option<&reqwest::Client>,
) -> Result<PathBuf, AppError> {
    if dest_dir.to_string_lossy().trim().is_empty() {
        return Err(AppError::internal("destination directory is required"));
    }
    tokio::fs::create_dir_all(dest_dir)
        .await
        .map_err(AppError::internal)?;
    let default_client;
    let client = match client {
        Some(c) => c,
        None => {
            default_client = reqwest::Client::new();
            &default_client
        }
    };

    let stamp_path = dest_dir.join(".verified");
    let want_stamp = model_spec_fingerprint(spec);
    if has_model_files(dest_dir)
        && let Ok(raw) = tokio::fs::read_to_string(&stamp_path).await
        && raw.trim() == want_stamp
    {
        return Ok(dest_dir.to_path_buf());
    }

    for f in &spec.files {
        let dst = dest_dir.join(&f.name);
        if matches!(verify_model_file_sha256(&dst, &f.sha256).await, Ok(true)) {
            continue;
        }
        download_model_file(client, &f.url, &dst, &f.sha256)
            .await
            .map_err(|e| AppError::internal(format!("download {} ({}): {e}", spec.id, f.name)))?;
    }

    // A missing stamp only costs a re-verification next time.
    let _ = tokio::fs::write(&stamp_path, format!("{want_stamp}\n")).await;
    Ok(dest_dir.to_path_buf())
}

async fn download_model_file(
    client: &reqwest::Client,
    raw_url: &str,
    dst: &Path,
    want_sha: &str,
) -> Result<(), AppError> {
    let mut part_name = dst.as_os_str().to_owned();
    part_name.push(format!(".part.{}", std::process::id()));
    let part = PathBuf::from(part_name);

    let mut retried = false;
    loop {
        let offset = match tokio::fs::metadata(&part).await {
            Ok(m) if !m.is_dir() => m.len(),
            _ => 0,
        };
        let mut req = client.get(raw_url);
        if offset > 0 {
            req = req.header("Range", format!("bytes={offset}-"));
        }
        let res = req.send().await.map_err(AppError::internal)?;
        let status = res.status().as_u16();

        if status == 416 && offset > 0 && !retried {
            // The partial file is stale: start over once.
            let _ = tokio::fs::remove_file(&part).await;
            retried = true;
            continue;
        }
        if status != 200 && status != 206 {
            return Err(AppError::internal(format!("HTTP {status} from {raw_url}")));
        }

        let append = status == 206 && offset > 0;
        let mut opts = tokio::fs::OpenOptions::new();
        opts.create(true).write(true);
        if append {
            opts.append(true);
        } else {
            opts.truncate(true);
        }
        let mut f = opts.open(&part).await.map_err(AppError::internal)?;
        let mut stream = res.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(AppError::internal)?;
            f.write_all(&chunk).await.map_err(AppError::internal)?;
        }
        f.flush().await.map_err(AppError::internal)?;
        drop(f);

        match verify_model_file_sha256(&part, want_sha).await {
            Ok(true) => {}
            Ok(false) => {
                let _ = tokio::fs::remove_file(&part).await;
                let base = dst
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                return Err(AppError::internal(format!(
                    "sha256 mismatch for {base} (want {want_sha})"
                )));
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&part).await;
                return Err(AppError::internal(format!("verify sha256: {e}")));
            }
        }
        return tokio::fs::rename(&part, dst)
            .await
            .map_err(AppError::internal);
    }
}

async fn verify_model_file_sha256(path: &Path, want_hex: &str) -> std::io::Result<bool> {
    let meta = tokio::fs::metadata(path).await?;
    if meta.is_dir() || meta.len() == 0 {
        return Ok(false);
    }
    if want_hex.is_empty() {
        return Ok(true);
    }
    let data = tokio::fs::read(path).await?;
    Ok(hex::encode(Sha256::digest(&data)).eq_ignore_ascii_case(want_hex))
}

fn env_truthy(v: &str) -> bool {
    matches!(
        v.trim().to_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

impl Service {
    /// Ensures the on-device neural retrieval bi-encoder is downloaded and
    /// verified (on every platform: macOS and Linux), then atomically swaps
    /// the active embedder to the in-process `candle` BERT encoder without
    /// blocking app startup. Run it in a spawned task.
    pub async fn start_neural_model_upgrade(&self, data_dir: &Path) {
        if env_truthy(&std::env::var("VESPER_EMBED_OFFLINE").unwrap_or_default()) {
            return;
        }
        if !env_trimmed("VESPER_EMBED_URL").is_empty() {
            return;
        }
        let backend = env_trimmed("VESPER_EMBED_BACKEND").to_lowercase();
        if backend == "local-concept" {
            return;
        }
        let Some(sw) = self.embedder.as_swappable() else {
            return;
        };
        let spec = &*DEFAULT_NEURAL_MODEL_SPEC;
        if is_neural_retrieval_model(&sw.model()) {
            return;
        }

        let dest_dir = default_neural_model_install_dir(data_dir, &spec.id);
        tracing::info!(model = %spec.id, dir = %dest_dir.display(), "downloading on-device semantic retrieval model");
        let model_dir = match tokio::time::timeout(
            Duration::from_secs(15 * 60),
            ensure_neural_model(spec, &dest_dir, None),
        )
        .await
        {
            Ok(Ok(d)) => d,
            Ok(Err(err)) => {
                tracing::warn!(model = %spec.id, %err, "semantic neural model download skipped; keeping fallback embedder");
                return;
            }
            Err(_) => {
                tracing::warn!(model = %spec.id, "semantic neural model download timed out; keeping fallback embedder");
                return;
            }
        };

        let neural = match LocalBertEmbedder::load_async(
            model_dir,
            spec.id.clone(),
            Some(spec.query_prefix.clone()),
        )
        .await
        {
            Ok(emb) => Arc::new(emb),
            Err(err) => {
                tracing::warn!(model = %spec.id, %err, "semantic neural model load failed; keeping fallback embedder");
                return;
            }
        };
        let probed = tokio::time::timeout(Duration::from_secs(15), probe_ok(neural.as_ref()))
            .await
            .unwrap_or(false);
        if !probed {
            tracing::warn!(model = %spec.id, "semantic neural model probe failed; keeping fallback embedder");
            return;
        }

        let (model, dim) = (neural.model(), neural.dim());
        sw.swap(neural).await;
        tracing::info!(%model, dim, "upgraded semantic embedder to in-process candle BERT bi-encoder");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    fn sha256_hex(b: &[u8]) -> String {
        hex::encode(Sha256::digest(b))
    }

    /// Serves `handler(path, range_offset)` -> `(status, body)` over HTTP/1.1
    /// on a loopback port until the test drops the task.
    async fn serve<F>(handler: F) -> (String, tokio::task::JoinHandle<()>)
    where
        F: Fn(&str, Option<usize>) -> (u16, Vec<u8>) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let handler = handler.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 1024];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match sock.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&buf).into_owned();
                    let path = head
                        .lines()
                        .next()
                        .and_then(|l| l.split(' ').nth(1))
                        .unwrap_or("/")
                        .to_owned();
                    let range = head.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        if !k.eq_ignore_ascii_case("range") {
                            return None;
                        }
                        v.trim()
                            .strip_prefix("bytes=")?
                            .trim_end_matches('-')
                            .parse::<usize>()
                            .ok()
                    });
                    let (status, body) = handler(&path, range);
                    let reason = match status {
                        200 => "OK",
                        206 => "Partial Content",
                        404 => "Not Found",
                        416 => "Range Not Satisfiable",
                        _ => "Status",
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.write_all(&body).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        (format!("http://{addr}"), task)
    }

    /// Port of `TestEnsureNeuralModelDownloadVerifyResumeAndCache`.
    #[tokio::test]
    async fn ensure_neural_model_download_verify_resume_and_cache() {
        let files: Vec<(&'static str, Vec<u8>)> = vec![
            ("config.json", br#"{"hidden_size":384}"#.to_vec()),
            ("vocab.txt", b"[PAD]\n[UNK]\n[CLS]\n[SEP]\n".to_vec()),
            ("model.safetensors", b"abcd1234".repeat(128)),
        ];
        let hits = Arc::new(AtomicU32::new(0));
        let served = files.clone();
        let hits_srv = hits.clone();
        let (base, task) = serve(move |path, range| {
            hits_srv.fetch_add(1, Ordering::SeqCst);
            let name = path.trim_start_matches('/');
            let Some((_, data)) = served.iter().find(|(n, _)| *n == name) else {
                return (404, Vec::new());
            };
            if let Some(off) = range.filter(|&o| o > 0 && o < data.len()) {
                return (206, data[off..].to_vec());
            }
            (200, data.clone())
        })
        .await;

        let spec = NeuralModelSpec {
            id: "test-neural-v1".into(),
            dim: 384,
            query_prefix: DEFAULT_RETRIEVAL_QUERY_PREFIX.into(),
            files: files
                .iter()
                .map(|(n, d)| NeuralModelFile {
                    name: (*n).into(),
                    url: format!("{base}/{n}"),
                    sha256: sha256_hex(d),
                })
                .collect(),
        };

        let tmp = tempfile::tempdir().expect("tempdir");
        let dest = tmp.path().join("models").join(&spec.id);
        // Seed a partial download for model.safetensors to exercise Range resume.
        std::fs::create_dir_all(&dest).expect("mkdir");
        let part = dest.join(format!("model.safetensors.part.{}", std::process::id()));
        std::fs::write(&part, &files[2].1[..64]).expect("seed part");

        let got = ensure_neural_model(&spec, &dest, None)
            .await
            .expect("ensure");
        assert_eq!(got, dest);
        assert!(has_model_files(&dest));
        assert_eq!(hits.load(Ordering::SeqCst), 3, "expected 3 HTTP downloads");
        assert_eq!(
            std::fs::read(dest.join("model.safetensors")).expect("read"),
            files[2].1
        );

        // A second call hits the .verified stamp with zero HTTP requests.
        hits.store(0, Ordering::SeqCst);
        ensure_neural_model(&spec, &dest, None)
            .await
            .expect("cached");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "expected a verified cache hit"
        );

        // A corrupt SHA-256 fails and never moves the file into place.
        let bad_spec = NeuralModelSpec {
            files: vec![NeuralModelFile {
                name: "config.json".into(),
                url: format!("{base}/config.json"),
                sha256: "0".repeat(64),
            }],
            ..spec.clone()
        };
        let bad_dest = tmp.path().join("bad");
        assert!(
            ensure_neural_model(&bad_spec, &bad_dest, None)
                .await
                .is_err()
        );
        assert!(!bad_dest.join("config.json").exists());
        task.abort();

        // HTTP 416 with no partial file (offset 0) errors without retrying.
        let r416 = Arc::new(AtomicU32::new(0));
        let r416_srv = r416.clone();
        let (base416, task416) = serve(move |_, _| {
            r416_srv.fetch_add(1, Ordering::SeqCst);
            (416, Vec::new())
        })
        .await;
        let spec416 = NeuralModelSpec {
            id: "test-416".into(),
            dim: 0,
            query_prefix: String::new(),
            files: vec![NeuralModelFile {
                name: "config.json".into(),
                url: format!("{base416}/config.json"),
                sha256: sha256_hex(&files[0].1),
            }],
        };
        assert!(
            ensure_neural_model(&spec416, &tmp.path().join("r416"), None)
                .await
                .is_err()
        );
        assert_eq!(
            r416.load(Ordering::SeqCst),
            1,
            "exactly 1 request on 416 at offset 0"
        );
        task416.abort();
    }

    #[test]
    fn neural_model_helpers() {
        assert!(is_neural_retrieval_model(MODEL_BGE_SMALL_EN_V15));
        assert!(is_neural_retrieval_model(MODEL_ARCTIC_EMBED_XS));
        assert!(!is_neural_retrieval_model("apple-nl-en-v1"));
        assert_eq!(DEFAULT_NEURAL_MODEL_SPEC.id, MODEL_BGE_SMALL_EN_V15);
        assert_eq!(
            default_neural_model_install_dir(Path::new("/data"), "m"),
            Path::new("/data/models/m")
        );
        assert!(!has_model_files(Path::new("/definitely/not/here")));
        assert!(env_truthy(" Yes ") && !env_truthy("0"));
    }
}
