//! Pre-materialized per-app Nix profile management inside microVMs, ported
//! from `server/internal/customapps/nix_profile.go`.

use std::collections::HashSet;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::Mode;

use crate::customapps::manifest::{Capabilities, Mounts, mode_for, valid_nix_package};
use crate::customapps::nix::{Nix, sanitize_job_text, shell_quote};
use crate::customapps::vm::{VmAppSpec, VmExecRequest, VmState};

pub const GUEST_NIX_PROFILE_PATH: &str = "/workspace/.vesper-nix-profile";
pub const GUEST_NIX_PROFILE_HASH_PATH: &str = "/workspace/.vesper-nix-profile.hash";
pub const GUEST_NIX_PROFILE_PKGS_PATH: &str = "/workspace/.vesper-nix-profile.pkgs";
const NIX_PROFILE_SYNC_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Materialization state of an app's manifest `nix_packages`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NixProfileStatus {
    pub materialized: bool,
    pub packages: Vec<String>,
    pub pending_approval: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub profile_hash: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
}

/// Splits a manifest's `nix_packages` into approved (sorted, deduped) and
/// pending-approval/denied packages.
pub fn partition_nix_packages(
    manifest_pkgs: &[String],
    caps: &Capabilities,
) -> (Vec<String>, Vec<String>) {
    let mut seen = HashSet::with_capacity(manifest_pkgs.len());
    let mut approved = Vec::new();
    let mut pending = Vec::new();
    for raw in manifest_pkgs {
        let Ok(pkg) = valid_nix_package(raw) else {
            continue;
        };
        if !seen.insert(pkg.clone()) {
            continue;
        }
        if mode_for(caps, &format!("nix:{pkg}")) == Mode::Allowed {
            approved.push(pkg);
        } else {
            pending.push(pkg);
        }
    }
    approved.sort();
    pending.sort();
    (approved, pending)
}

pub fn nix_profile_hash(flake_ref: &str, approved: &[String]) -> String {
    if approved.is_empty() {
        return String::new();
    }
    let mut sorted = approved.to_vec();
    sorted.sort();
    let mut h = Sha256::new();
    h.update(flake_ref.trim().as_bytes());
    h.update(b"\n");
    for p in &sorted {
        h.update(p.as_bytes());
        h.update(b"\n");
    }
    let sum = hex::encode(h.finalize());
    sum[..24].to_string()
}

/// Builds the guest shell snippet that prefers `/workspace/.vesper-nix-profile`
/// and falls back to `nix shell` for ad-hoc packages.
pub fn build_vm_nix_exec_script(
    flake_ref: &str,
    pkgs: &[String],
    cmd: &str,
    args: &[String],
) -> String {
    let mut b = String::new();
    b.push_str("_vesper_use_profile=0\n");
    b.push_str(&format!(
        "if [ -d {} ] && [ -f {} ]; then\n",
        shell_quote(&format!("{GUEST_NIX_PROFILE_PATH}/bin")),
        shell_quote(GUEST_NIX_PROFILE_PKGS_PATH)
    ));
    b.push_str("  _vesper_use_profile=1\n");
    b.push_str("  for _p in");
    for pkg in pkgs {
        b.push(' ');
        b.push_str(&shell_quote(pkg));
    }
    b.push_str("; do\n");
    b.push_str(&format!(
        "    if ! grep -Fxq \"$_p\" {}; then\n",
        shell_quote(GUEST_NIX_PROFILE_PKGS_PATH)
    ));
    b.push_str("      _vesper_use_profile=0\n");
    b.push_str("      break\n");
    b.push_str("    fi\n");
    b.push_str("  done\n");
    b.push_str("fi\n");
    b.push_str("if [ \"$_vesper_use_profile\" = \"1\" ]; then\n");
    b.push_str(&format!(
        "  export PATH={}:\"$PATH\"\n",
        shell_quote(&format!("{GUEST_NIX_PROFILE_PATH}/bin"))
    ));
    b.push_str(&format!(
        "  for _sp in {GUEST_NIX_PROFILE_PATH}/lib/python*/site-packages; do\n"
    ));
    b.push_str("    [ -d \"$_sp\" ] && PYTHONPATH=\"${PYTHONPATH:+$PYTHONPATH:}$_sp\"\n");
    b.push_str("  done\n");
    b.push_str("  [ -n \"${PYTHONPATH:-}\" ] && export PYTHONPATH\n");
    b.push_str(&format!("  exec {}", shell_quote(cmd)));
    for arg in args {
        b.push(' ');
        b.push_str(&shell_quote(arg));
    }
    b.push_str("\nfi\n");
    b.push_str("exec nix --extra-experimental-features 'nix-command flakes' shell");
    for pkg in pkgs {
        b.push(' ');
        b.push_str(&shell_quote(&format!("{flake_ref}#{pkg}")));
    }
    b.push_str(" --command ");
    b.push_str(&shell_quote(cmd));
    for arg in args {
        b.push(' ');
        b.push_str(&shell_quote(arg));
    }
    b.push('\n');
    b
}

impl Nix {
    /// Non-blocking status of an app's pre-materialized Nix profile.
    pub async fn profile_status(
        &self,
        app_id: Uuid,
        caps: &Capabilities,
        manifest_pkgs: &[String],
    ) -> NixProfileStatus {
        let (approved, pending) = partition_nix_packages(manifest_pkgs, caps);
        let want_hash = nix_profile_hash(&self.flake_ref(), &approved);
        let mut st = NixProfileStatus {
            materialized: false,
            packages: approved.clone(),
            pending_approval: pending.clone(),
            profile_hash: want_hash.clone(),
            message: String::new(),
        };
        if approved.is_empty() {
            if !pending.is_empty() {
                st.message =
                    "approve nix_packages in Permissions before syncing profile".to_string();
            }
            return st;
        }
        if self.cached_profile_hash(app_id).as_deref() == Some(want_hash.as_str()) {
            st.materialized = true;
            return st;
        }
        if let Some(vm) = self.vm()
            && !app_id.is_nil()
        {
            let vm_st = vm.app_vm_status(app_id);
            if vm_st.state == VmState::Running
                && let Ok(raw) = vm
                    .read_app_vm_file(
                        VmAppSpec {
                            app_id,
                            ..Default::default()
                        },
                        GUEST_NIX_PROFILE_HASH_PATH.to_string(),
                        128,
                    )
                    .await
                && String::from_utf8_lossy(&raw).trim() == want_hash
            {
                self.record_profile_hash(app_id, Some(want_hash));
                st.materialized = true;
            }
        }
        st
    }

    /// Pre-materializes an app's approved manifest `nix_packages` inside its
    /// persistent microVM profile.
    pub async fn sync_profile(
        &self,
        app_id: Uuid,
        slug: &str,
        mounts: &Mounts,
        caps: &Capabilities,
        manifest_pkgs: &[String],
    ) -> Result<NixProfileStatus, AppError> {
        if app_id.is_nil() {
            return Err(AppError::invalid("app_id", "custom app id is required"));
        }
        let (approved, pending) = partition_nix_packages(manifest_pkgs, caps);
        let want_hash = nix_profile_hash(&self.flake_ref(), &approved);

        let vm = self.vm();
        if approved.is_empty() {
            self.record_profile_hash(app_id, None);
            if let Some(vm) = vm {
                let _ = vm
                    .unlink_app_vm_paths(
                        VmAppSpec {
                            app_id,
                            slug: slug.to_string(),
                            mounts: mounts.clone(),
                            ..Default::default()
                        },
                        vec![
                            GUEST_NIX_PROFILE_PATH.to_string(),
                            GUEST_NIX_PROFILE_HASH_PATH.to_string(),
                            GUEST_NIX_PROFILE_PKGS_PATH.to_string(),
                        ],
                        true,
                    )
                    .await;
            }
            let msg = if pending.is_empty() {
                "no Nix packages declared".to_string()
            } else {
                format!(
                    "{} package(s) awaiting approval in Permissions",
                    pending.len()
                )
            };
            return Ok(NixProfileStatus {
                materialized: false,
                packages: approved,
                pending_approval: pending,
                profile_hash: String::new(),
                message: msg,
            });
        }

        let Some(vm) = vm else {
            return Err(AppError::conflict(
                "Nix profile pre-materialization requires an isolated microVM backend",
            ));
        };

        let allow_public = mode_for(caps, "app.http:outbound") == Mode::Allowed;
        let sync_spec = VmAppSpec {
            app_id,
            slug: slug.to_string(),
            mounts: mounts.clone(),
            allow_public,
            allow_cache_upstream: true,
        };

        let result = async {
            if let Ok(raw) = vm
                .read_app_vm_file(
                    sync_spec.clone(),
                    GUEST_NIX_PROFILE_HASH_PATH.to_string(),
                    128,
                )
                .await
                && String::from_utf8_lossy(&raw).trim() == want_hash
            {
                self.record_profile_hash(app_id, Some(want_hash.clone()));
                return Ok(NixProfileStatus {
                    materialized: true,
                    packages: approved.clone(),
                    pending_approval: pending.clone(),
                    profile_hash: want_hash.clone(),
                    message: "profile already up to date".to_string(),
                });
            }

            let flake_ref = self.flake_ref();
            let mut script = String::new();
            script.push_str("set -e\n");
            script.push_str("mkdir -p /workspace /tmp/vesper-nix-sync-home/.cache /tmp/vesper-nix-sync-home/.config\n");
            script.push_str(&format!(
                "rm -rf {} {}*\n",
                shell_quote(&format!("{GUEST_NIX_PROFILE_PATH}.next")),
                shell_quote(&format!("{GUEST_NIX_PROFILE_PATH}.next-"))
            ));
            script.push_str(&format!(
                "nix --extra-experimental-features 'nix-command flakes' profile install --profile {}",
                shell_quote(&format!("{GUEST_NIX_PROFILE_PATH}.next"))
            ));
            for pkg in &approved {
                script.push(' ');
                script.push_str(&shell_quote(&format!("{flake_ref}#{pkg}")));
            }
            script.push('\n');
            script.push_str(&format!("rm -rf {}\n", shell_quote(GUEST_NIX_PROFILE_PATH)));
            script.push_str(&format!(
                "mv {} {}\n",
                shell_quote(&format!("{GUEST_NIX_PROFILE_PATH}.next")),
                shell_quote(GUEST_NIX_PROFILE_PATH)
            ));
            script.push_str(&format!(
                "printf '%s\\n' {} > {}\n",
                shell_quote(&want_hash),
                shell_quote(GUEST_NIX_PROFILE_HASH_PATH)
            ));
            script.push_str("printf '%s\\n'");
            for pkg in &approved {
                script.push(' ');
                script.push_str(&shell_quote(pkg));
            }
            script.push_str(&format!(" > {}\n", shell_quote(GUEST_NIX_PROFILE_PKGS_PATH)));

            let mut env = std::collections::HashMap::new();
            env.insert("HOME".to_string(), "/tmp/vesper-nix-sync-home".to_string());
            env.insert("TMPDIR".to_string(), "/tmp".to_string());
            env.insert(
                "XDG_CACHE_HOME".to_string(),
                "/tmp/vesper-nix-sync-home/.cache".to_string(),
            );
            env.insert(
                "XDG_CONFIG_HOME".to_string(),
                "/tmp/vesper-nix-sync-home/.config".to_string(),
            );
            env.insert("TZ".to_string(), "UTC".to_string());
            env.insert("LANG".to_string(), "C.UTF-8".to_string());

            let proc = vm
                .start_app_vm_process(VmExecRequest {
                    app: sync_spec.clone(),
                    argv: vec!["/bin/sh".to_string(), "-c".to_string(), script],
                    env,
                    dir: "/workspace".to_string(),
                    files: Vec::new(),
                })
                .await
                .map_err(|e| AppError::internal(format!("start Nix profile sync in VM: {e}")))?;

            let _ = proc.close_stdin().await;
            let wait_res = tokio::time::timeout(NIX_PROFILE_SYNC_TIMEOUT, proc.wait()).await;
            let exit_code = match wait_res {
                Ok(Ok(code)) => code,
                Ok(Err(e)) => {
                    let _ = proc.close().await;
                    return Err(AppError::internal(format!("sync Nix profile: {e}")));
                }
                Err(_) => {
                    let _ = proc.kill(Duration::from_secs(2)).await;
                    let _ = proc.close().await;
                    return Err(AppError::internal("sync Nix profile: timed out"));
                }
            };
            let stderr = proc.read_stderr().await.unwrap_or_default();
            let stdout = proc.read_stdout().await.unwrap_or_default();
            let _ = proc.close().await;

            if exit_code != 0 {
                let detail = String::from_utf8_lossy(&stderr).trim().to_string();
                let detail = if detail.is_empty() {
                    String::from_utf8_lossy(&stdout).trim().to_string()
                } else {
                    detail
                };
                let detail = if detail.is_empty() {
                    format!("exit status {exit_code}")
                } else {
                    sanitize_job_text(&detail)
                };
                return Err(AppError::conflict(format!(
                    "Nix profile sync failed: {}",
                    detail.chars().take(1000).collect::<String>()
                )));
            }

            self.record_profile_hash(app_id, Some(want_hash.clone()));
            Ok(NixProfileStatus {
                materialized: true,
                packages: approved.clone(),
                pending_approval: pending.clone(),
                profile_hash: want_hash,
                message: format!("materialized {} package(s)", approved.len()),
            })
        }
        .await;

        // Always restore AllowCacheUpstream=false
        let _ = vm
            .sync_app_vm_policy(VmAppSpec {
                app_id,
                slug: slug.to_string(),
                mounts: mounts.clone(),
                allow_public,
                allow_cache_upstream: false,
            })
            .await;

        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partition_and_hash_are_deterministic() {
        let mut caps = Capabilities::new();
        caps.insert("nix:python3".to_string(), Mode::Allowed);
        caps.insert("nix:jq".to_string(), Mode::RequiresApproval);

        let (approved, pending) = partition_nix_packages(
            &[
                "jq".to_string(),
                "python3".to_string(),
                "python3".to_string(),
            ],
            &caps,
        );
        assert_eq!(approved, vec!["python3"]);
        assert_eq!(pending, vec!["jq"]);

        let h1 = nix_profile_hash("nixpkgs", &["b".to_string(), "a".to_string()]);
        let h2 = nix_profile_hash("nixpkgs", &["a".to_string(), "b".to_string()]);
        assert_eq!(h1, h2);
        assert_eq!(h1.len(), 24);
    }
}
