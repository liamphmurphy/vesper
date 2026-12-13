//! Port of `server/internal/semantic`: local private semantic search over the
//! person's Knowledge pages, Memories, Chats, Library items and the rest of the
//! Universal Context Fabric (recordings, mail, calendar, reader annotations,
//! sheets), plus Auto-RAG recall and the Living Memory engine.
//!
//! One file per Go file: `f16` (vector packing), `rrf` (rank fusion and
//! chunkers), `embedder` (local embedders), `model_manager` (pinned neural
//! models and their download), `pdf_text` (Library text extraction), `service`
//! (index, cache, search, related), `indexer` (the change-driven background
//! indexer fed by the search outbox), `fabric`, `recall`, and `living`;
//! `store` holds the query port.
//!
//! # Stand-ins
//!
//! The Go package imports `artifacts`, `memory`, `blob`, `store`, `apperr`
//! (all available here) and `personas`/`runs`/`wiki` only from its tests. The
//! production code needs no stand-in trait: the Rust tests seed personas, chats
//! and pages with SQL and `crate::artifacts` instead (see `test_support`).
//!
//! # The `vesper-comms` port
//!
//! `vesper-comms::recordings::ports::SemanticSearcher` is satisfied by
//! [`Service::search_workspace`]: its `SemanticSearchQuery` maps field-for-field
//! onto [`WorkspaceSearchQuery`] and its `SemanticMatch` onto [`Match`]; the
//! adapter lives in whichever crate depends on both.
//!
//! # On-device neural embeddings
//!
//! `default_embedder*` and [`Service::start_neural_model_upgrade`] run the
//! in-process pure-Rust `candle` BERT bi-encoder ([`LocalBertEmbedder`]) on
//! every platform (macOS Metal/Accelerate and Linux SIMD), falling back to
//! [`LocalConceptEmbedder`] when offline or before model weights are present.

pub mod bert;
pub mod embedder;
pub mod f16;
pub mod fabric;
pub mod indexer;
pub mod living;
pub mod model_manager;
pub mod pdf_text;
pub mod recall;
pub mod rrf;
pub mod service;
pub(crate) mod store;

pub use bert::{BertEncoder, LocalBertEmbedder, WordPieceTokenizer};
pub use embedder::{
    Embedder, HttpEmbedder, LocalConceptEmbedder, SwappableEmbedder, default_embedder,
    default_embedder_for_data_dir,
};
pub use f16::{
    decode_vector, dot_f16, encode_vector, float16_to_float32, float32_to_float16, normalize,
};
pub use fabric::{
    ALL_SOURCE_KINDS, DEFAULT_RECORDING_MAX_CHUNKS, DEFAULT_SHEET_MAX_CHUNKS, KIND_ANNOTATION,
    KIND_CALENDAR, KIND_MAIL, KIND_RECORDING, KIND_SHEET, KIND_SPACE, SourceSettingInput,
    SourceSettingView, WorkspaceSearchQuery, valid_related_anchor_kind, valid_source_kind,
};
pub use indexer::IndexerConfig;
pub use living::{
    INSIGHT_CONTRADICTION, INSIGHT_STALE, INSIGHT_SYNTHESIS, InsightCounts, InsightRef,
    MemoryFreshness, MemoryInsightView, SLEEP_CONSOLIDATOR_INTERVAL, SleepPassStats,
    compute_memory_freshness,
};
pub use model_manager::{
    ARCTIC_EMBED_XS_SPEC, BGE_SMALL_EN_V15_SPEC, DEFAULT_NEURAL_MODEL_SPEC, MODEL_ARCTIC_EMBED_XS,
    MODEL_BGE_SMALL_EN_V15, NeuralModelFile, NeuralModelSpec, default_neural_model_install_dir,
    ensure_neural_model, is_neural_retrieval_model, resolve_neural_model_dir,
};
pub use pdf_text::extract_library_text;
pub use recall::{
    ContextPrefView, DEFAULT_AUTO_RAG_MAX_CHARS, DEFAULT_AUTO_RAG_MAX_ITEMS,
    MIN_AUTO_RAG_PURE_SEMANTIC_SIMILARITY, MIN_AUTO_RAG_SIMILARITY, RecallQuery, RecallResult,
    RecalledItem, format_auto_rag_prompt,
};
pub use rrf::{
    ChatTurnSlice, Chunk, DEFAULT_RRF_K, FusedId, RankedId, chunk_chat_transcript, chunk_markdown,
    content_hash, fuse_rrf,
};
pub use service::{
    BlobReader, DEFAULT_CHAT_MAX_CHUNKS, DEFAULT_CHUNK_CHARS, DEFAULT_CHUNK_OVERLAP,
    DEFAULT_LIB_MAX_CHUNKS, IndexStats, KIND_CHAT, KIND_LIBRARY, KIND_MEMORY, KIND_PAGE,
    MIN_RELATED_SIMILARITY, MIN_SEARCH_SIMILARITY, Match, RelatedItem, RelatedQuery, Service,
    Status,
};

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
