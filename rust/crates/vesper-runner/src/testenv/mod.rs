//! What a repository's tests need to run in a Vesper turn: the services to
//! start next to each turn and the Nix packages to install. Port of
//! `server/internal/testenv` (`testenv.go` here, `infer.go` in [`infer`]).
//!
//! Nobody has to write it down. The runner infers a first recipe from files
//! the repository already has (CI workflows, compose files) and adds the tools
//! agents install while they work, so the next run starts with them. A person
//! can read, replace or forget it; services declared on the project override
//! it.
//!
//! [`parse_nix_manifest`] and [`repo_key`] reuse the ports already in
//! `engine::microvm_vmdeps` and `runs::playgrounds`.

pub mod infer;

use serde::{Deserialize, Serialize};
use vesper_harness::agentdef::{Service, ValidationError, validate_services};
use vesper_harness::gocompat::null_default;

pub use crate::engine::microvm_vmdeps::is_installable;
pub use crate::runs::playgrounds::repo_key;
pub use infer::{CANDIDATE_GLOBS, infer};

/// One repository's test environment (Go `testenv.Recipe`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recipe {
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub services: Vec<Service>,
    /// Installables such as `nixpkgs#protobuf`.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub nix_packages: Vec<String>,
}

/// Bounds what a recipe installs at the start of every run.
pub const MAX_NIX_PACKAGES: usize = 40;

/// Why a recipe fails [`Recipe::validate`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RecipeError {
    /// A service breaks the rules project services follow.
    #[error(transparent)]
    Services(#[from] ValidationError),
    /// Go's `*testenv.InvalidError`.
    #[error("test environment: {0}")]
    Invalid(String),
}

impl Recipe {
    /// Checks a recipe by the rules project services follow, and that each
    /// package is a flake installable (no shell, no paths).
    pub fn validate(&mut self) -> Result<(), RecipeError> {
        validate_services(&mut self.services)?;
        if self.nix_packages.len() > MAX_NIX_PACKAGES {
            return Err(RecipeError::Invalid("at most 40 Nix packages".into()));
        }
        for p in &self.nix_packages {
            if !is_installable(p) {
                return Err(RecipeError::Invalid(format!(
                    "nix package {p} must look like nixpkgs#protobuf"
                )));
            }
        }
        Ok(())
    }

    /// Whether the recipe asks for nothing.
    pub fn is_empty(&self) -> bool {
        self.services.is_empty() && self.nix_packages.is_empty()
    }

    /// The recipe with `pkgs` added, sorted, and whether that changed
    /// anything. Packages are never dropped automatically: a turn that didn't
    /// use one isn't evidence the tests don't need it.
    pub fn add_nix_packages(&self, pkgs: &[String]) -> (Recipe, bool) {
        let mut changed = false;
        let mut out = self.clone();
        for p in pkgs {
            if is_installable(p)
                && !out.nix_packages.contains(p)
                && out.nix_packages.len() < MAX_NIX_PACKAGES
            {
                out.nix_packages.push(p.clone());
                changed = true;
            }
        }
        out.nix_packages.sort();
        (out, changed)
    }

    /// Installs the recipe's packages into the run's profile, as shell for
    /// the workspace setup. A package that fails to install is reported, not
    /// fatal: the agent can still work, and see why.
    pub fn nix_install_script(&self) -> String {
        if self.nix_packages.is_empty() {
            return String::new();
        }
        let mut b = String::from("if command -v nix >/dev/null 2>&1; then\n");
        b.push_str(&format!(
            "  echo '→ installing the test environment: {}'\n",
            self.nix_packages.join(" ")
        ));
        b.push_str("  nix profile install");
        for p in &self.nix_packages {
            // is_installable admits no quote.
            b.push_str(&format!(" '{p}'"));
        }
        b.push_str(" || echo '→ some test environment packages failed to install; agents can install them with nix profile install'\n");
        b.push_str("fi\n");
        b
    }
}

/// The installables in a Nix profile's `manifest.json`, in both the list
/// (version 1–2) and map (version 3) layouts; empty when it isn't one (Go
/// `testenv.ParseNixManifest`'s nil).
pub fn parse_nix_manifest(b: &[u8]) -> Vec<String> {
    crate::engine::microvm_vmdeps::parse_nix_manifest(b).unwrap_or_default()
}

#[cfg(test)]
mod tests;
