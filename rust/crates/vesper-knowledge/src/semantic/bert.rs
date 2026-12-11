//! In-process pure-Rust BERT retrieval bi-encoder backed by `candle`.
//!
//! Replaces the retired macOS-only `vesper-embed` Swift subprocess so both
//! macOS (Metal / Accelerate) and Linux/GCP/NixOS `vesper serve` instances run
//! identical on-device neural retrieval (`BAAI/bge-small-en-v1.5`,
//! `Snowflake/snowflake-arctic-embed-xs`, or any HuggingFace `BertModel`
//! checkpoint with `config.json` + `vocab.txt` + `model.safetensors`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use candle_core::{DType, Device, IndexOp, Tensor};
use candle_nn::VarBuilder;
use candle_transformers::models::bert::{
    BertModel, Config as BertConfig, HiddenAct, PositionEmbeddingType,
};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use unicode_normalization::UnicodeNormalization;
use vesper_core::error::AppError;

use super::embedder::Embedder;
use super::f16::normalize;
use super::model_manager::DEFAULT_RETRIEVAL_QUERY_PREFIX;

// -----------------------------------------------------------------------------
// WordPieceTokenizer (compatible with HuggingFace BertTokenizer + vocab.txt)
// -----------------------------------------------------------------------------

/// Pure-Rust BERT WordPiece tokenizer compatible with HuggingFace
/// `BertTokenizer` (`do_lower_case: true`, `tokenize_chinese_chars: true`,
/// standard `vocab.txt`).
#[derive(Debug, Clone)]
pub struct WordPieceTokenizer {
    vocab: HashMap<String, u32>,
    pub unk_id: u32,
    pub cls_id: u32,
    pub sep_id: u32,
    pub pad_id: u32,
    pub max_length: usize,
}

impl WordPieceTokenizer {
    /// Loads a `vocab.txt` file (one token per line, 0-indexed).
    pub fn from_file(vocab_path: &Path, max_length: usize) -> Result<Self, AppError> {
        let raw = std::fs::read_to_string(vocab_path)
            .map_err(|e| AppError::internal(format!("read vocab {}: {e}", vocab_path.display())))?;
        Ok(Self::from_vocab_text(&raw, max_length))
    }

    /// Builds a tokenizer from the raw contents of a `vocab.txt` file.
    pub fn from_vocab_text(vocab_text: &str, max_length: usize) -> Self {
        let mut vocab = HashMap::new();
        for (idx, line) in vocab_text.lines().enumerate() {
            // Strip trailing CR in case of CRLF line endings.
            let tok = line.strip_suffix('\r').unwrap_or(line);
            vocab.insert(tok.to_owned(), idx as u32);
        }
        let pad_id = vocab.get("[PAD]").copied().unwrap_or(0);
        let unk_id = vocab.get("[UNK]").copied().unwrap_or(100);
        let cls_id = vocab.get("[CLS]").copied().unwrap_or(101);
        let sep_id = vocab.get("[SEP]").copied().unwrap_or(102);
        Self {
            vocab,
            unk_id,
            cls_id,
            sep_id,
            pad_id,
            max_length: max_length.max(3),
        }
    }

    pub fn vocab_size(&self) -> usize {
        self.vocab.len()
    }

    /// Encodes `text` as `[CLS] + wordpiece_ids + [SEP]`, truncated to
    /// `override_max.unwrap_or(self.max_length).min(self.max_length)`.
    pub fn encode(&self, text: &str, override_max: Option<usize>) -> Vec<u32> {
        let limit = override_max
            .unwrap_or(self.max_length)
            .min(self.max_length)
            .max(3);
        let max_pieces = limit - 2;
        let mut ids = Vec::with_capacity(limit.min(128));
        ids.push(self.cls_id);

        'outer: for token in basic_tokenize(text) {
            for piece_id in self.wordpiece_tokenize(&token) {
                if ids.len() > max_pieces {
                    break 'outer;
                }
                ids.push(piece_id);
            }
        }
        ids.push(self.sep_id);
        ids
    }

    fn wordpiece_tokenize(&self, token: &str) -> Vec<u32> {
        let chars: Vec<char> = token.chars().collect();
        if chars.is_empty() {
            return Vec::new();
        }
        if chars.len() > 200 {
            return vec![self.unk_id];
        }

        let mut output = Vec::new();
        let mut start = 0;
        let mut candidate = String::with_capacity(token.len() + 2);
        while start < chars.len() {
            let mut end = chars.len();
            let mut matched_id = None;
            while start < end {
                candidate.clear();
                if start > 0 {
                    candidate.push_str("##");
                }
                for &ch in &chars[start..end] {
                    candidate.push(ch);
                }
                if let Some(&id) = self.vocab.get(&candidate) {
                    matched_id = Some(id);
                    break;
                }
                end -= 1;
            }
            let Some(id) = matched_id else {
                return vec![self.unk_id];
            };
            output.push(id);
            start = end;
        }
        output
    }
}

fn basic_tokenize(text: &str) -> Vec<String> {
    // 1. Clean control chars, normalize whitespace, and pad CJK ideographs.
    let mut cleaned = String::with_capacity(text.len());
    for ch in text.chars() {
        let cp = ch as u32;
        if cp == 0 || cp == 0xFFFD || is_control(ch) {
            continue;
        }
        if is_whitespace(ch) {
            cleaned.push(' ');
        } else if is_chinese_char(cp) {
            cleaned.push(' ');
            cleaned.push(ch);
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }

    // 2. Whitespace split -> lowercase -> strip NFD accents -> split punctuation.
    let mut out = Vec::new();
    for raw_word in cleaned.split(' ').filter(|w| !w.is_empty()) {
        let lowered = raw_word.to_lowercase();
        let stripped = strip_accents(&lowered);
        split_on_punctuation(&stripped, &mut out);
    }
    out
}

fn strip_accents(s: &str) -> String {
    if s.is_ascii() {
        return s.to_owned();
    }
    s.nfd().filter(|&ch| !is_nonspacing_mark(ch)).collect()
}

fn split_on_punctuation(token: &str, out: &mut Vec<String>) {
    let mut current = String::new();
    for ch in token.chars() {
        if is_punctuation(ch) {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            out.push(ch.to_string());
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
}

fn is_whitespace(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r')
        || (ch.is_whitespace() && !matches!(ch as u32, 0x0B | 0x0C | 0x85))
}

fn is_control(ch: char) -> bool {
    if matches!(ch, '\t' | '\n' | '\r') {
        return false;
    }
    ch.is_control() || is_format_char(ch)
}

fn is_format_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
    )
}

fn is_nonspacing_mark(ch: char) -> bool {
    let cp = ch as u32;
    // Combining Diacritical Marks & common Unicode Mn blocks used in NFD.
    matches!(
        cp,
        0x0300..=0x036F
            | 0x0483..=0x0487
            | 0x0591..=0x05BD
            | 0x05BF
            | 0x05C1..=0x05C2
            | 0x05C4..=0x05C5
            | 0x05C7
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x06DF..=0x06E4
            | 0x06E7..=0x06E8
            | 0x06EA..=0x06ED
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
    )
}

fn is_punctuation(ch: char) -> bool {
    let cp = ch as u32;
    if (33..=47).contains(&cp)
        || (58..=64).contains(&cp)
        || (91..=96).contains(&cp)
        || (123..=126).contains(&cp)
    {
        return true;
    }
    ch.is_ascii_punctuation()
        || (!ch.is_alphanumeric() && !ch.is_whitespace() && !is_control(ch) && cp >= 0x80 && {
            // Common Unicode punctuation blocks (General Punctuation, CJK punctuation,
            // Latin-1 punctuation, etc.).
            matches!(
                cp,
                0x00A1..=0x00BF
                    | 0x2010..=0x2027
                    | 0x2030..=0x205E
                    | 0x3001..=0x303F
                    | 0xFE10..=0xFE1F
                    | 0xFE30..=0xFE6B
                    | 0xFF01..=0xFF0F
                    | 0xFF1A..=0xFF20
                    | 0xFF3B..=0xFF40
                    | 0xFF5B..=0xFF65
            )
        })
}

fn is_chinese_char(cp: u32) -> bool {
    (0x4E00..=0x9FFF).contains(&cp)
        || (0x3400..=0x4DBF).contains(&cp)
        || (0x20000..=0x2A6DF).contains(&cp)
        || (0x2A700..=0x2B73F).contains(&cp)
        || (0x2B740..=0x2B81F).contains(&cp)
        || (0x2B820..=0x2CEAF).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
        || (0x2F800..=0x2FA1F).contains(&cp)
}

// -----------------------------------------------------------------------------
// BertEncoder (in-process candle BERT bi-encoder: CLS pooling + L2 normalize)
// -----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct BertConfigJson {
    vocab_size: usize,
    hidden_size: usize,
    num_hidden_layers: usize,
    num_attention_heads: usize,
    intermediate_size: usize,
    max_position_embeddings: usize,
    type_vocab_size: usize,
    #[serde(default = "default_layer_norm_eps")]
    layer_norm_eps: f64,
    #[serde(default = "default_hidden_act")]
    hidden_act: HiddenAct,
    #[serde(default = "default_dropout")]
    hidden_dropout_prob: f64,
    #[serde(default = "default_initializer_range")]
    initializer_range: f64,
    #[serde(default)]
    pad_token_id: usize,
    #[serde(default)]
    position_embedding_type: PositionEmbeddingType,
    #[serde(default)]
    use_cache: bool,
    #[serde(default)]
    classifier_dropout: Option<f64>,
    #[serde(default)]
    model_type: Option<String>,
}

fn default_layer_norm_eps() -> f64 {
    1e-12
}
fn default_hidden_act() -> HiddenAct {
    HiddenAct::Gelu
}
fn default_dropout() -> f64 {
    0.1
}
fn default_initializer_range() -> f64 {
    0.02
}

impl From<BertConfigJson> for BertConfig {
    fn from(c: BertConfigJson) -> Self {
        Self {
            vocab_size: c.vocab_size,
            hidden_size: c.hidden_size,
            num_hidden_layers: c.num_hidden_layers,
            num_attention_heads: c.num_attention_heads,
            intermediate_size: c.intermediate_size,
            hidden_act: c.hidden_act,
            hidden_dropout_prob: c.hidden_dropout_prob,
            max_position_embeddings: c.max_position_embeddings,
            type_vocab_size: c.type_vocab_size,
            initializer_range: c.initializer_range,
            layer_norm_eps: c.layer_norm_eps,
            pad_token_id: c.pad_token_id,
            position_embedding_type: c.position_embedding_type,
            use_cache: c.use_cache,
            classifier_dropout: c.classifier_dropout,
            model_type: c.model_type.or_else(|| Some("bert".to_owned())),
        }
    }
}

#[derive(Debug, Deserialize)]
struct SentenceTransformersConfig {
    prompts: Option<HashMap<String, String>>,
}

/// Picks the best available candle execution device: Metal GPU on macOS (when
/// available and not forced to CPU via `VESPER_EMBED_DEVICE=cpu`), otherwise
/// CPU (with Apple Accelerate AMX on macOS or SIMD `gemm` on Linux).
pub(crate) fn select_device() -> Device {
    let forced = std::env::var("VESPER_EMBED_DEVICE")
        .map(|v| v.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if forced == "cpu" {
        return Device::Cpu;
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(dev) = Device::new_metal(0) {
            return dev;
        }
    }
    Device::Cpu
}

/// In-process `candle` BERT retrieval bi-encoder (`[CLS]` pooling + L2 norm).
pub struct BertEncoder {
    model_name: String,
    config: BertConfig,
    query_prefix: String,
    tokenizer: WordPieceTokenizer,
    model: BertModel,
    device: Device,
}

impl BertEncoder {
    /// Loads a HuggingFace `BertModel` checkpoint from `model_dir` containing
    /// `config.json`, `vocab.txt`, and `model.safetensors`.
    pub fn load(
        model_dir: &Path,
        model_name: impl Into<String>,
        query_prefix: Option<&str>,
    ) -> Result<Self, AppError> {
        Self::load_on_device(model_dir, model_name, query_prefix, select_device())
    }

    /// Loads the model on an explicit `candle_core::Device`.
    pub fn load_on_device(
        model_dir: &Path,
        model_name: impl Into<String>,
        query_prefix: Option<&str>,
        device: Device,
    ) -> Result<Self, AppError> {
        let config_path = model_dir.join("config.json");
        let vocab_path = model_dir.join("vocab.txt");
        let weights_path = model_dir.join("model.safetensors");

        let config_raw = std::fs::read_to_string(&config_path)
            .map_err(|e| AppError::internal(format!("read {}: {e}", config_path.display())))?;
        let parsed_cfg: BertConfigJson = serde_json::from_str(&config_raw)
            .map_err(|e| AppError::internal(format!("parse {}: {e}", config_path.display())))?;
        let cfg: BertConfig = parsed_cfg.into();
        if cfg.hidden_size == 0
            || cfg.num_attention_heads == 0
            || !cfg.hidden_size.is_multiple_of(cfg.num_attention_heads)
        {
            return Err(AppError::internal(format!(
                "invalid BERT head dimensions: hidden={} heads={}",
                cfg.hidden_size, cfg.num_attention_heads
            )));
        }

        // Resolve asymmetric query prefix:
        // explicit override > config_sentence_transformers.json > default BGE/Arctic prompt.
        let resolved_prefix = if let Some(explicit) = query_prefix {
            explicit.to_owned()
        } else {
            let st_path = model_dir.join("config_sentence_transformers.json");
            std::fs::read_to_string(&st_path)
                .ok()
                .and_then(|raw| serde_json::from_str::<SentenceTransformersConfig>(&raw).ok())
                .and_then(|st| st.prompts)
                .and_then(|mut prompts| prompts.remove("query"))
                .unwrap_or_else(|| DEFAULT_RETRIEVAL_QUERY_PREFIX.to_owned())
        };

        let tokenizer = WordPieceTokenizer::from_file(&vocab_path, cfg.max_position_embeddings)?;

        // SAFETY: `model.safetensors` is an immutable, SHA-256-verified weight file
        // opened read-only and copied into candle tensors during `BertModel::load`.
        #[allow(unsafe_code)]
        let vb =
            unsafe { VarBuilder::from_mmaped_safetensors(&[&weights_path], DType::F32, &device) }
                .map_err(|e| {
                AppError::internal(format!("load safetensors {}: {e}", weights_path.display()))
            })?;

        let model = BertModel::load(vb, &cfg)
            .map_err(|e| AppError::internal(format!("load BERT model: {e}")))?;

        Ok(Self {
            model_name: model_name.into(),
            config: cfg,
            query_prefix: resolved_prefix,
            tokenizer,
            model,
            device,
        })
    }

    pub fn model_name(&self) -> &str {
        &self.model_name
    }

    pub fn dim(&self) -> usize {
        self.config.hidden_size
    }

    pub fn query_prefix(&self) -> &str {
        &self.query_prefix
    }

    pub fn device(&self) -> &Device {
        &self.device
    }

    /// Encodes a single text into an L2-normalized `[CLS]` embedding vector.
    pub fn embed(&self, text: &str, is_query: bool) -> Result<Vec<f32>, AppError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(vec![0.0_f32; self.config.hidden_size]);
        }
        let token_ids = if is_query && !self.query_prefix.is_empty() {
            let mut prefixed = String::with_capacity(self.query_prefix.len() + trimmed.len());
            prefixed.push_str(&self.query_prefix);
            prefixed.push_str(trimmed);
            self.tokenizer.encode(&prefixed, None)
        } else {
            self.tokenizer.encode(trimmed, None)
        };
        self.forward_cls(&token_ids)
    }

    /// Encodes a batch of texts into L2-normalized `[CLS]` embedding vectors.
    pub fn embed_batch(&self, texts: &[String], is_query: bool) -> Result<Vec<Vec<f32>>, AppError> {
        let mut out = Vec::with_capacity(texts.len());
        for text in texts {
            out.push(self.embed(text, is_query)?);
        }
        Ok(out)
    }

    /// Runs the BERT encoder on `token_ids` and returns the L2-normalized `[CLS]`
    /// vector (token index 0). Clamps sequence length to `max_position_embeddings`
    /// and out-of-vocab IDs to `unk_id`.
    pub fn forward_cls(&self, token_ids: &[u32]) -> Result<Vec<f32>, AppError> {
        let seq_len = token_ids.len().min(self.config.max_position_embeddings);
        if seq_len == 0 {
            return Ok(vec![0.0_f32; self.config.hidden_size]);
        }
        let vocab_limit = self.config.vocab_size as u32;
        let unk = self.tokenizer.unk_id;
        let safe_ids: Vec<u32> = token_ids[..seq_len]
            .iter()
            .map(|&tid| if tid < vocab_limit { tid } else { unk })
            .collect();

        let input_ids = Tensor::new(safe_ids.as_slice(), &self.device)
            .and_then(|t| t.unsqueeze(0))
            .map_err(|e| AppError::internal(format!("bert input tensor: {e}")))?;
        let token_type_ids = input_ids
            .zeros_like()
            .map_err(|e| AppError::internal(format!("bert token_type tensor: {e}")))?;

        let hidden = self
            .model
            .forward(&input_ids, &token_type_ids, None)
            .map_err(|e| AppError::internal(format!("bert forward: {e}")))?;
        let cls = hidden
            .i((0, 0))
            .and_then(|t| t.to_vec1::<f32>())
            .map_err(|e| AppError::internal(format!("bert cls extract: {e}")))?;
        Ok(normalize(&cls))
    }
}

// -----------------------------------------------------------------------------
// LocalBertEmbedder (async Embedder adapter over in-process BertEncoder)
// -----------------------------------------------------------------------------

/// In-process local neural retrieval bi-encoder implementing [`Embedder`] on
/// every platform (macOS Metal/Accelerate, Linux x86_64/arm64 SIMD).
#[derive(Clone)]
pub struct LocalBertEmbedder {
    encoder: Arc<BertEncoder>,
}

impl LocalBertEmbedder {
    /// Loads a BERT model from `model_dir` synchronously.
    pub fn load(
        model_dir: impl AsRef<Path>,
        model_id: &str,
        query_prefix: Option<&str>,
    ) -> Result<Self, AppError> {
        let dir = model_dir.as_ref();
        let resolved_id = if model_id.is_empty() {
            dir.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            model_id.to_owned()
        };
        let encoder = BertEncoder::load(dir, resolved_id, query_prefix)?;
        Ok(Self {
            encoder: Arc::new(encoder),
        })
    }

    /// Loads a BERT model from `model_dir` on a blocking worker thread so the
    /// Tokio runtime stays responsive during mmap & tensor initialization.
    pub async fn load_async(
        model_dir: impl Into<std::path::PathBuf>,
        model_id: impl Into<String>,
        query_prefix: Option<String>,
    ) -> Result<Self, AppError> {
        let model_dir = model_dir.into();
        let model_id = model_id.into();
        tokio::task::spawn_blocking(move || {
            Self::load(&model_dir, &model_id, query_prefix.as_deref())
        })
        .await
        .map_err(AppError::internal)?
    }

    pub fn from_encoder(encoder: BertEncoder) -> Self {
        Self {
            encoder: Arc::new(encoder),
        }
    }

    pub fn encoder(&self) -> &BertEncoder {
        &self.encoder
    }
}

impl Embedder for LocalBertEmbedder {
    fn model(&self) -> String {
        self.encoder.model_name().to_owned()
    }

    fn dim(&self) -> usize {
        self.encoder.dim()
    }

    fn embed<'a>(&'a self, texts: &'a [String]) -> BoxFuture<'a, Result<Vec<Vec<f32>>, AppError>> {
        let encoder = self.encoder.clone();
        let owned: Vec<String> = texts.to_vec();
        Box::pin(async move {
            if owned.is_empty() {
                return Ok(Vec::new());
            }
            tokio::task::spawn_blocking(move || encoder.embed_batch(&owned, false))
                .await
                .map_err(AppError::internal)?
        })
    }

    fn embed_query<'a>(
        &'a self,
        query: &'a str,
    ) -> Option<BoxFuture<'a, Result<Vec<f32>, AppError>>> {
        let encoder = self.encoder.clone();
        let query = query.to_owned();
        Some(Box::pin(async move {
            tokio::task::spawn_blocking(move || encoder.embed(&query, true))
                .await
                .map_err(AppError::internal)?
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::json;

    use super::*;

    /// Helper to serialize named F32/F16/BF16 tensors into a valid `.safetensors` file.
    fn write_safetensors(path: &Path, entries: &[(&str, &str, &[usize], &[u8])]) {
        let mut header = serde_json::Map::new();
        let mut blob = Vec::new();
        for &(name, dtype, shape, bytes) in entries {
            let start = blob.len();
            blob.extend_from_slice(bytes);
            let end = blob.len();
            header.insert(
                name.to_owned(),
                json!({
                    "dtype": dtype,
                    "shape": shape,
                    "data_offsets": [start, end],
                }),
            );
        }
        let hdr_bytes = serde_json::to_vec(&serde_json::Value::Object(header)).expect("hdr json");
        let mut file_bytes = Vec::with_capacity(8 + hdr_bytes.len() + blob.len());
        file_bytes.extend_from_slice(&(hdr_bytes.len() as u64).to_le_bytes());
        file_bytes.extend_from_slice(&hdr_bytes);
        file_bytes.extend_from_slice(&blob);
        std::fs::write(path, file_bytes).expect("write safetensors");
    }

    fn f32s_to_le_bytes(vals: &[f32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(vals.len() * 4);
        for &v in vals {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    /// Port of Swift `VesperEmbedTests.wordPieceTokenization`.
    #[test]
    fn wordpiece_tokenization_handles_casing_accents_punctuation_cjk_subwords_truncation() {
        let vocab = [
            "[PAD]", "[UNK]", "[CLS]", "[SEP]", "cafe", "pg", "_", "stat", "web", "##auth", "##n",
            "hello", ",", "world", "!", "中", "文",
        ]
        .join("\n");
        let tok = WordPieceTokenizer::from_vocab_text(&vocab, 8);

        // Lowercasing + NFD accent stripping + punctuation splitting
        assert_eq!(
            tok.encode("Café, HELLO world!", None),
            vec![2, 4, 12, 11, 13, 14, 3]
        );

        // Identifier underscore splitting + ## subword greedy matching
        assert_eq!(
            tok.encode("pg_stat WebAuthn", None),
            vec![2, 5, 6, 7, 8, 9, 10, 3]
        );

        // CJK character splitting + unknown word fallback to [UNK]
        assert_eq!(tok.encode("中文 unknownword", None), vec![2, 15, 16, 1, 3]);

        // Max length truncation preserves [CLS] and [SEP]
        assert_eq!(
            tok.encode("hello hello hello hello hello hello hello hello", Some(6)),
            vec![2, 11, 11, 11, 11, 3]
        );
    }

    /// Pure scalar BERT reference implementation (ported from `VesperEmbedTests.swift`)
    /// to cross-check candle's BERT forward pass end to end.
    fn naive_reference_bert_cls(
        token_ids: &[usize],
        weights: &HashMap<String, Vec<f32>>,
        h_dim: usize,
        i_dim: usize,
        layers: usize,
        heads: usize,
        eps: f32,
    ) -> Vec<f32> {
        let s = token_ids.len();
        let head_dim = h_dim / heads;

        let layer_norm = |x: &[Vec<f32>], w: &[f32], b: &[f32]| -> Vec<Vec<f32>> {
            x.iter()
                .map(|row| {
                    let mean = row.iter().sum::<f32>() / row.len() as f32;
                    let var =
                        row.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / row.len() as f32;
                    let inv = 1.0 / (var + eps).sqrt();
                    (0..row.len())
                        .map(|j| (row[j] - mean) * inv * w[j] + b[j])
                        .collect()
                })
                .collect()
        };

        let linear = |x: &[Vec<f32>], w: &[f32], b: &[f32], out_dim: usize| -> Vec<Vec<f32>> {
            let in_dim = x[0].len();
            x.iter()
                .map(|row| {
                    (0..out_dim)
                        .map(|o| {
                            let mut sum = b[o];
                            for k in 0..in_dim {
                                sum += row[k] * w[o * in_dim + k];
                            }
                            sum
                        })
                        .collect()
                })
                .collect()
        };

        let word_w = &weights["embeddings.word_embeddings.weight"];
        let pos_w = &weights["embeddings.position_embeddings.weight"];
        let type_w = &weights["embeddings.token_type_embeddings.weight"];

        let mut h: Vec<Vec<f32>> = (0..s)
            .map(|pos| {
                let tid = token_ids[pos];
                (0..h_dim)
                    .map(|d| word_w[tid * h_dim + d] + pos_w[pos * h_dim + d] + type_w[d])
                    .collect()
            })
            .collect();
        h = layer_norm(
            &h,
            &weights["embeddings.LayerNorm.weight"],
            &weights["embeddings.LayerNorm.bias"],
        );

        for l in 0..layers {
            let p = format!("encoder.layer.{l}");
            let q = linear(
                &h,
                &weights[&format!("{p}.attention.self.query.weight")],
                &weights[&format!("{p}.attention.self.query.bias")],
                h_dim,
            );
            let k = linear(
                &h,
                &weights[&format!("{p}.attention.self.key.weight")],
                &weights[&format!("{p}.attention.self.key.bias")],
                h_dim,
            );
            let v = linear(
                &h,
                &weights[&format!("{p}.attention.self.value.weight")],
                &weights[&format!("{p}.attention.self.value.bias")],
                h_dim,
            );

            let mut ctx = vec![vec![0.0_f32; h_dim]; s];
            let scale = 1.0 / (head_dim as f32).sqrt();
            for hd in 0..heads {
                let off = hd * head_dim;
                for i in 0..s {
                    let mut sc: Vec<f32> = (0..s)
                        .map(|j| {
                            let mut dot = 0.0_f32;
                            for d in 0..head_dim {
                                dot += q[i][off + d] * k[j][off + d];
                            }
                            dot * scale
                        })
                        .collect();
                    let mx = sc.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                    for val in &mut sc {
                        *val = (*val - mx).exp();
                    }
                    let sum: f32 = sc.iter().sum();
                    for d in 0..head_dim {
                        let mut acc = 0.0_f32;
                        for j in 0..s {
                            acc += (sc[j] / sum) * v[j][off + d];
                        }
                        ctx[i][off + d] = acc;
                    }
                }
            }

            let attn_out = linear(
                &ctx,
                &weights[&format!("{p}.attention.output.dense.weight")],
                &weights[&format!("{p}.attention.output.dense.bias")],
                h_dim,
            );
            let added1: Vec<Vec<f32>> = (0..s)
                .map(|i| (0..h_dim).map(|d| h[i][d] + attn_out[i][d]).collect())
                .collect();
            h = layer_norm(
                &added1,
                &weights[&format!("{p}.attention.output.LayerNorm.weight")],
                &weights[&format!("{p}.attention.output.LayerNorm.bias")],
            );

            let mut inter = linear(
                &h,
                &weights[&format!("{p}.intermediate.dense.weight")],
                &weights[&format!("{p}.intermediate.dense.bias")],
                i_dim,
            );
            for row in &mut inter {
                for x in row {
                    // Exact BERT GELU: 0.5 * x * (1 + erf(x / sqrt(2)))
                    let erf_val = erf_f64(f64::from(*x) / std::f64::consts::SQRT_2);
                    *x = (0.5 * f64::from(*x) * (1.0 + erf_val)) as f32;
                }
            }
            let ffn_out = linear(
                &inter,
                &weights[&format!("{p}.output.dense.weight")],
                &weights[&format!("{p}.output.dense.bias")],
                h_dim,
            );
            let added2: Vec<Vec<f32>> = (0..s)
                .map(|i| (0..h_dim).map(|d| h[i][d] + ffn_out[i][d]).collect())
                .collect();
            h = layer_norm(
                &added2,
                &weights[&format!("{p}.output.LayerNorm.weight")],
                &weights[&format!("{p}.output.LayerNorm.bias")],
            );
        }

        normalize(&h[0])
    }

    /// Abramowitz & Stegun 7.1.26 erf approximation (max error < 1.5e-7).
    fn erf_f64(x: f64) -> f64 {
        let sign = if x < 0.0 { -1.0 } else { 1.0 };
        let ax = x.abs();
        let t = 1.0 / (1.0 + 0.3275911 * ax);
        let y = 1.0
            - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t
                + 0.254829592)
                * t
                * (-ax * ax).exp();
        sign * y
    }

    /// Builds a tiny deterministic BERT checkpoint on disk for tests.
    #[allow(clippy::too_many_arguments)]
    fn write_tiny_bert_checkpoint(
        dir: &Path,
        v: usize,
        h: usize,
        l: usize,
        heads: usize,
        i: usize,
        p: usize,
        t: usize,
        eps: f32,
    ) -> HashMap<String, Vec<f32>> {
        let cfg = json!({
            "vocab_size": v,
            "hidden_size": h,
            "num_hidden_layers": l,
            "num_attention_heads": heads,
            "intermediate_size": i,
            "max_position_embeddings": p,
            "type_vocab_size": t,
            "layer_norm_eps": eps,
        });
        std::fs::write(
            dir.join("config.json"),
            serde_json::to_string_pretty(&cfg).expect("cfg"),
        )
        .expect("write config");

        let vocab = [
            "[PAD]", "[UNK]", "[CLS]", "[SEP]", "query", ":", "postgres", "wal", "oauth",
            "passkey", "cat", "novel",
        ]
        .join("\n");
        std::fs::write(dir.join("vocab.txt"), vocab).expect("write vocab");

        let mut rng_state: u64 = 0x1234_5678_9ABC_DEF0;
        let mut next_weight = |count: usize, scale: f32| -> Vec<f32> {
            (0..count)
                .map(|_| {
                    rng_state = rng_state
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    let u = ((rng_state >> 33) & 0x7FFF_FFFF) as f32 / 0x7FFF_FFFFu32 as f32;
                    (u * 2.0 - 1.0) * scale
                })
                .collect()
        };

        let mut named: Vec<(String, Vec<usize>, Vec<f32>)> = vec![
            (
                "embeddings.word_embeddings.weight".into(),
                vec![v, h],
                next_weight(v * h, 0.5),
            ),
            (
                "embeddings.position_embeddings.weight".into(),
                vec![p, h],
                next_weight(p * h, 0.2),
            ),
            (
                "embeddings.token_type_embeddings.weight".into(),
                vec![t, h],
                next_weight(t * h, 0.1),
            ),
            ("embeddings.LayerNorm.weight".into(), vec![h], vec![1.0; h]),
            ("embeddings.LayerNorm.bias".into(), vec![h], vec![0.0; h]),
        ];

        for layer_idx in 0..l {
            let pfx = format!("encoder.layer.{layer_idx}");
            named.extend([
                (
                    format!("{pfx}.attention.self.query.weight"),
                    vec![h, h],
                    next_weight(h * h, 0.25),
                ),
                (
                    format!("{pfx}.attention.self.query.bias"),
                    vec![h],
                    next_weight(h, 0.05),
                ),
                (
                    format!("{pfx}.attention.self.key.weight"),
                    vec![h, h],
                    next_weight(h * h, 0.25),
                ),
                (
                    format!("{pfx}.attention.self.key.bias"),
                    vec![h],
                    next_weight(h, 0.05),
                ),
                (
                    format!("{pfx}.attention.self.value.weight"),
                    vec![h, h],
                    next_weight(h * h, 0.25),
                ),
                (
                    format!("{pfx}.attention.self.value.bias"),
                    vec![h],
                    next_weight(h, 0.05),
                ),
                (
                    format!("{pfx}.attention.output.dense.weight"),
                    vec![h, h],
                    next_weight(h * h, 0.25),
                ),
                (
                    format!("{pfx}.attention.output.dense.bias"),
                    vec![h],
                    next_weight(h, 0.05),
                ),
                (
                    format!("{pfx}.attention.output.LayerNorm.weight"),
                    vec![h],
                    vec![1.0; h],
                ),
                (
                    format!("{pfx}.attention.output.LayerNorm.bias"),
                    vec![h],
                    vec![0.0; h],
                ),
                (
                    format!("{pfx}.intermediate.dense.weight"),
                    vec![i, h],
                    next_weight(i * h, 0.25),
                ),
                (
                    format!("{pfx}.intermediate.dense.bias"),
                    vec![i],
                    next_weight(i, 0.05),
                ),
                (
                    format!("{pfx}.output.dense.weight"),
                    vec![h, i],
                    next_weight(h * i, 0.25),
                ),
                (
                    format!("{pfx}.output.dense.bias"),
                    vec![h],
                    next_weight(h, 0.05),
                ),
                (
                    format!("{pfx}.output.LayerNorm.weight"),
                    vec![h],
                    vec![1.0; h],
                ),
                (
                    format!("{pfx}.output.LayerNorm.bias"),
                    vec![h],
                    vec![0.0; h],
                ),
            ]);
        }

        let mut by_name = HashMap::new();
        let encoded: Vec<(String, Vec<usize>, Vec<u8>)> = named
            .into_iter()
            .map(|(name, shape, vals)| {
                let bytes = f32s_to_le_bytes(&vals);
                by_name.insert(name.clone(), vals);
                (name, shape, bytes)
            })
            .collect();
        let refs: Vec<(&str, &str, &[usize], &[u8])> = encoded
            .iter()
            .map(|(name, shape, bytes)| (name.as_str(), "F32", shape.as_slice(), bytes.as_slice()))
            .collect();
        write_safetensors(&dir.join("model.safetensors"), &refs);
        by_name
    }

    /// Port of Swift `VesperEmbedTests.bertEncoderForwardParity`.
    #[tokio::test]
    async fn bert_encoder_forward_matches_reference_and_applies_asymmetric_query_prefix() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (v, h, l, heads, i, p, t) = (12, 8, 2, 2, 16, 16, 2);
        let eps = 1e-12_f32;
        let by_name = write_tiny_bert_checkpoint(dir.path(), v, h, l, heads, i, p, t, eps);

        let enc =
            BertEncoder::load_on_device(dir.path(), "tiny-bert-test", Some("query: "), Device::Cpu)
                .expect("load tiny bert");
        let doc_vec = enc.embed("postgres wal", false).expect("embed doc");
        let query_vec = enc.embed("postgres wal", true).expect("embed query");

        // Verify unit norm
        let doc_norm: f32 = doc_vec.iter().map(|x| x * x).sum::<f32>().sqrt();
        let query_norm: f32 = query_vec.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((doc_norm - 1.0).abs() < 1e-5, "doc_norm={doc_norm}");
        assert!((query_norm - 1.0).abs() < 1e-5, "query_norm={query_norm}");

        // Query prefix must change the resulting vector (asymmetric encoding)
        let dot: f32 = doc_vec
            .iter()
            .zip(query_vec.iter())
            .map(|(a, b)| a * b)
            .sum();
        assert!(dot < 0.999, "expected asymmetric dot < 0.999, got {dot}");

        // Empty text returns zero vector
        let empty = enc.embed("   \n\t ", false).expect("embed empty");
        assert_eq!(empty, vec![0.0_f32; h]);

        // Exact numerical match against independent naive scalar reference for [2, 6, 7, 3]
        let ref_vec = naive_reference_bert_cls(&[2, 6, 7, 3], &by_name, h, i, l, heads, eps);
        for d in 0..h {
            assert!(
                (doc_vec[d] - ref_vec[d]).abs() < 1e-5,
                "dim {d}: got {}, want {}",
                doc_vec[d],
                ref_vec[d]
            );
        }

        // Overlong token sequence must clamp safely instead of panicking or overreading
        let overlong = vec![6u32; p + 8];
        let clamped_a = enc.forward_cls(&overlong).expect("clamped_a");
        let clamped_b = enc.forward_cls(&overlong[..p]).expect("clamped_b");
        for d in 0..h {
            assert!((clamped_a[d] - clamped_b[d]).abs() < 1e-6);
        }

        // Verify async Embedder trait adapter produces identical vectors
        let emb = LocalBertEmbedder::from_encoder(enc);
        assert_eq!(emb.model(), "tiny-bert-test");
        assert_eq!(emb.dim(), h);
        let async_docs = emb
            .embed(&["postgres wal".to_owned()])
            .await
            .expect("async embed");
        assert_eq!(async_docs.len(), 1);
        assert_eq!(async_docs[0], doc_vec);
        let async_q = emb
            .embed_query("postgres wal")
            .expect("supports query")
            .await
            .expect("async embed_query");
        assert_eq!(async_q, query_vec);
    }

    #[test]
    fn sentence_transformers_query_prefix_precedence() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _ = write_tiny_bert_checkpoint(dir.path(), 12, 8, 1, 2, 16, 16, 2, 1e-12);
        std::fs::write(
            dir.path().join("config_sentence_transformers.json"),
            r#"{"prompts": {"query": "search_query: "}}"#,
        )
        .expect("write st config");

        let from_file = BertEncoder::load_on_device(dir.path(), "tiny", None, Device::Cpu)
            .expect("load from st config");
        assert_eq!(from_file.query_prefix(), "search_query: ");

        let explicit =
            BertEncoder::load_on_device(dir.path(), "tiny", Some("custom: "), Device::Cpu)
                .expect("load with explicit prefix");
        assert_eq!(explicit.query_prefix(), "custom: ");
    }

    #[test]
    fn loads_f16_and_bf16_safetensors_and_rejects_malformed_weights() {
        use crate::semantic::f16::float32_to_float16;

        let dir_f32 = tempfile::tempdir().expect("tempdir f32");
        let (v, h, l, heads, i, p, t) = (12, 8, 1, 2, 16, 16, 2);
        let by_name = write_tiny_bert_checkpoint(dir_f32.path(), v, h, l, heads, i, p, t, 1e-12);
        let enc_f32 = BertEncoder::load_on_device(dir_f32.path(), "tiny-f32", None, Device::Cpu)
            .expect("load f32");
        let v_f32 = enc_f32.embed("postgres wal", false).expect("embed f32");

        // Rewrite all weights as F16 and BF16 and verify candle decodes both accurately.
        let cfg_raw = std::fs::read(dir_f32.path().join("config.json")).expect("read cfg");
        let vocab_raw = std::fs::read(dir_f32.path().join("vocab.txt")).expect("read vocab");

        let shape_for = |name: &str| -> Vec<usize> {
            if name == "embeddings.word_embeddings.weight" {
                vec![v, h]
            } else if name == "embeddings.position_embeddings.weight" {
                vec![p, h]
            } else if name == "embeddings.token_type_embeddings.weight" {
                vec![t, h]
            } else if name.ends_with(".intermediate.dense.weight") {
                vec![i, h]
            } else if name.ends_with(".intermediate.dense.bias") {
                vec![i]
            } else if name.ends_with(".output.dense.weight") && !name.contains("attention") {
                vec![h, i]
            } else if name.ends_with(".weight") && !name.contains("LayerNorm") {
                vec![h, h]
            } else {
                vec![h]
            }
        };

        for (dtype, tol) in [("F16", 1e-2_f32), ("BF16", 5e-2_f32)] {
            let dir = tempfile::tempdir().expect("tempdir dtype");
            std::fs::write(dir.path().join("config.json"), &cfg_raw).expect("write cfg");
            std::fs::write(dir.path().join("vocab.txt"), &vocab_raw).expect("write vocab");
            let encoded: Vec<(String, Vec<usize>, Vec<u8>)> = by_name
                .iter()
                .map(|(name, vals)| {
                    let mut bytes = Vec::with_capacity(vals.len() * 2);
                    for &val in vals {
                        let bits = if dtype == "F16" {
                            float32_to_float16(val)
                        } else {
                            (val.to_bits() >> 16) as u16
                        };
                        bytes.extend_from_slice(&bits.to_le_bytes());
                    }
                    (name.clone(), shape_for(name), bytes)
                })
                .collect();
            let refs: Vec<(&str, &str, &[usize], &[u8])> = encoded
                .iter()
                .map(|(n, s, b)| (n.as_str(), dtype, s.as_slice(), b.as_slice()))
                .collect();
            write_safetensors(&dir.path().join("model.safetensors"), &refs);

            let enc = BertEncoder::load_on_device(dir.path(), "tiny-dt", None, Device::Cpu)
                .unwrap_or_else(|e| panic!("load {dtype}: {e}"));
            let vec = enc.embed("postgres wal", false).expect("embed");
            for d in 0..h {
                assert!(
                    (vec[d] - v_f32[d]).abs() < tol,
                    "{dtype} dim {d}: got {}, f32 {}",
                    vec[d],
                    v_f32[d]
                );
            }
        }

        // Malformed safetensors header must return Err cleanly (never panic).
        let bad_dir = tempfile::tempdir().expect("tempdir bad");
        std::fs::write(bad_dir.path().join("config.json"), &cfg_raw).expect("write cfg");
        std::fs::write(bad_dir.path().join("vocab.txt"), &vocab_raw).expect("write vocab");
        std::fs::write(bad_dir.path().join("model.safetensors"), b"not-safetensors")
            .expect("write bad weights");
        assert!(BertEncoder::load_on_device(bad_dir.path(), "bad", None, Device::Cpu).is_err());
    }

    #[tokio::test]
    async fn default_embedder_for_data_dir_loads_in_process_bert_on_all_platforms() {
        use crate::semantic::embedder::default_embedder_for_data_dir;
        use crate::semantic::model_manager::DEFAULT_NEURAL_MODEL_SPEC;

        let data_dir = tempfile::tempdir().expect("tempdir");
        let model_dir = data_dir
            .path()
            .join("models")
            .join(&DEFAULT_NEURAL_MODEL_SPEC.id);
        std::fs::create_dir_all(&model_dir).expect("mkdir model");
        let _ = write_tiny_bert_checkpoint(&model_dir, 12, 8, 1, 2, 16, 16, 2, 1e-12);

        let emb = default_embedder_for_data_dir(data_dir.path()).await;
        assert_eq!(emb.model(), DEFAULT_NEURAL_MODEL_SPEC.id);
        assert_eq!(emb.dim(), 8);
        let vecs = emb
            .embed(&["postgres wal".to_owned()])
            .await
            .expect("embed passage");
        assert_eq!(vecs.len(), 1);
        assert_eq!(vecs[0].len(), 8);
        let qv = emb
            .embed_query("postgres wal")
            .expect("query embedder")
            .await
            .expect("embed query");
        assert_eq!(qv.len(), 8);
    }
}
