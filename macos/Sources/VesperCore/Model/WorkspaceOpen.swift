import Foundation
import VesperClient

// Port of desktop/src/workspace-open.ts. Open a run's or chat's host-folder workspace in Finder, a
// terminal or an editor. The folder comes from the web page, so it's only opened when it resolves
// inside a runner's host workspaces directory.
// Pure path containment and command-building logic is backed by Rust (`shell/nav/workspace_open.rs`).

public enum WorkspaceOpen {
}

