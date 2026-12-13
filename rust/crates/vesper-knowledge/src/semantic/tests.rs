//! Ports of the Go tests of `server/internal/semantic`: `semantic_test.go`,
//! `autorag_test.go`, `fabric_test.go` and `living_test.go`. The pure ones
//! (float16, RRF, chunking, extraction, freshness, corroboration, model
//! download, embedders) live next to the code they test.

mod autorag_tests;
mod fabric_tests;
mod indexer_tests;
mod living_tests;
mod semantic_tests;
