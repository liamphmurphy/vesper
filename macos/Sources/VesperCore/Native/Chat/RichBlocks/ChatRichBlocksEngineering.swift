import Foundation
import VesperClient

// MARK: - Engineering rich blocks
//
// run and changeset here; stacktrace, flame, logs and code-tour are typealiased in
// `ChatRichBlocksEngineering+Profiles.swift`; cron in `ChatRichBlocksEngineering+Cron.swift`.
// Parsing and everything a card derives (summaries, folding, totals, the markdown fallback) is the
// Rust core's (`rust/crates/client/vesper-client-rich-blocks/src/engineering`); the views only draw.

/// A command and what it printed: one or more runs (a failing repro, then the passing fix).
public typealias ChatRunSpec = RbRun

/// The files a change touched.
public typealias ChatChangesetSpec = RbChangeset
