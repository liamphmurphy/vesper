//! Database tests for semantic search: the index, Auto-RAG, the fabric and
//! living memory. The pure ones
//! (float16, RRF, chunking, extraction, freshness, corroboration, model
//! download, embedders) live next to the code they test.

mod autorag_tests;
mod fabric_tests;
mod indexer_tests;
mod living_tests;
mod semantic_tests;
