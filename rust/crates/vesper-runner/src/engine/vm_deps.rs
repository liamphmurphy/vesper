//! Nix dependencies of microVM workspaces. Stub until
//! `server/internal/runner/vm_deps.go` is ported in a later Phase 1c commit;
//! the runner core calls it through these methods (see `runner.rs`).

use super::execution::Ctx;
use super::runner_lifecycle::Runner;

impl Runner {
    /// Ported with vm_deps.go in a later Phase 1c commit.
    pub async fn sync_nixpkgs_rev_from_db(&self, _ctx: &Ctx) {}

    /// Ported with vm_deps.go in a later Phase 1c commit.
    pub fn refresh_nixpkgs_async(&self, _ctx: &Ctx) {}

    /// Ported with vm_deps.go in a later Phase 1c commit.
    pub async fn tick_vm_dependencies(&self, _ctx: &Ctx) {}

    /// Ported with vm_deps.go in a later Phase 1c commit.
    pub async fn tick_runner_cache_jobs(&self, _ctx: &Ctx) {}

    /// Ported with vm_deps.go in a later Phase 1c commit.
    pub async fn refresh_nixpkgs_pins(&self, _ctx: &Ctx) {}

    /// Ported with vm_deps.go in a later Phase 1c commit.
    pub async fn prune_nix_cache_lru(&self, _ctx: &Ctx) {}
}
