//! PR gate capabilities (`needs:` in `.vesper/gates.yaml`) that a run's
//! environment may simply not provide, the shell probes that tell, and when
//! that defers a check to CI.
//!
//! A host run on a Mac has no `mac` bridge and no test database; an agent
//! microVM has no GPUI system libraries. A check CI also runs (`ci_job`) is
//! deferred to CI there instead of failing, and every other check still fails
//! closed. The control plane's v2 gate engine and a node's own gate runner both
//! use this module, so the two defer the same checks for the same reasons.

/// `mac` probe exit code: `VESPER_MACOS=1` is not set.
pub const MAC_DISABLED_EXIT: i32 = 10;
/// `mac` probe exit code: no `mac` command on PATH.
pub const MAC_MISSING_EXIT: i32 = 11;
/// `gpui` probe exit code: GPUI's native libraries are missing.
pub const GPUI_LIBS_MISSING_EXIT: i32 = 12;
/// `test-db` probe exit code: no `TEST_DATABASE_URL`.
pub const TEST_DB_MISSING_EXIT: i32 = 13;

pub const MAC_DISABLED: &str = "macOS capability (VESPER_MACOS=1) is not enabled for this run";
pub const MAC_MISSING: &str = "no `mac` command on PATH in this run's environment";
pub const TEST_DB_MISSING: &str = "TEST_DATABASE_URL is not configured for database tests";

/// Whether `mac` can be used at all (not whether its VM boots).
pub const MAC_AVAILABLE_SCRIPT: &str = r#"if [ "${VESPER_MACOS:-}" != "1" ]; then
  echo "VESPER_MACOS_DISABLED"
  exit 10
fi
command -v mac >/dev/null 2>&1 || exit 11
"#;

/// Whether a test database is configured (not whether it answers).
pub const TEST_DB_AVAILABLE_SCRIPT: &str = r#"[ -n "${TEST_DATABASE_URL:-}" ] || exit 13
"#;

/// Whether GPUI (`rust/vesper-gpui`) can build here: always on macOS; on
/// Linux when pkg-config finds the font, keyboard and windowing libraries its
/// `-sys` crates link.
pub const GPUI_LIBS_SCRIPT: &str = r#"case "$(uname -s)" in
Darwin) exit 0 ;;
Linux)
  if ! command -v pkg-config >/dev/null 2>&1; then
    echo "no pkg-config on PATH"
    exit 12
  fi
  missing=""
  for lib in fontconfig freetype2 xkbcommon xkbcommon-x11 wayland-client xcb x11; do
    pkg-config --exists "$lib" || missing="$missing $lib"
  done
  if [ -n "$missing" ]; then
    echo "pkg-config can't find:$missing"
    exit 12
  fi
  ;;
*)
  echo "GPUI doesn't build on $(uname -s)"
  exit 12
  ;;
esac
"#;

/// The script that tells whether this environment provides `cap`, for the
/// capabilities one can lack. `None` for the rest: a check that needs a
/// missing toolchain, say, fails and says so itself.
#[must_use]
pub fn availability_script(cap: &str) -> Option<&'static str> {
    match normalize(cap).as_str() {
        "mac" => Some(MAC_AVAILABLE_SCRIPT),
        "test-db" => Some(TEST_DB_AVAILABLE_SCRIPT),
        "gpui" => Some(GPUI_LIBS_SCRIPT),
        _ => None,
    }
}

/// Why this environment doesn't provide `cap`, from a probe of it that
/// exited with `code` and printed `out`. `None` when the probe passed or
/// failed for some other reason (a broken bridge is a failure, not a
/// deferral).
#[must_use]
pub fn unavailable_reason(cap: &str, code: Option<i32>, out: &str) -> Option<String> {
    match (normalize(cap).as_str(), code) {
        ("mac", Some(MAC_DISABLED_EXIT)) => Some(MAC_DISABLED.into()),
        ("mac", _) if out.contains("VESPER_MACOS_DISABLED") => Some(MAC_DISABLED.into()),
        ("mac", Some(MAC_MISSING_EXIT)) => Some(MAC_MISSING.into()),
        ("test-db", Some(TEST_DB_MISSING_EXIT)) => Some(TEST_DB_MISSING.into()),
        ("gpui", Some(GPUI_LIBS_MISSING_EXIT)) => {
            let why = out.lines().rev().map(str::trim).find(|l| !l.is_empty());
            Some(format!(
                "GPUI's native build libraries aren't installed here ({})",
                why.unwrap_or("no output")
            ))
        }
        _ => None,
    }
}

/// Why a check is left to CI: `unavailable` says what this environment
/// lacks, and `ci_job` names the CI job that runs the check instead. `None`
/// without a `ci_job`, so a check nothing else runs fails closed.
#[must_use]
pub fn ci_deferral(ci_job: &str, unavailable: &str) -> Option<String> {
    let job = ci_job.trim();
    (!job.is_empty()).then(|| format!("{unavailable}; CI job {job} runs it"))
}

/// Why a `where: ci` check is left to CI.
#[must_use]
pub fn ci_only_deferral(ci_job: &str) -> String {
    match ci_job.trim() {
        "" => "where: ci".to_string(),
        job => format!("where: ci; CI job {job} runs it"),
    }
}

fn normalize(cap: &str) -> String {
    cap.trim().to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `script` with only `stubs` (name, shell body) on PATH.
    fn run_with_stubs(script: &str, stubs: &[(&str, String)]) -> (Option<i32>, String) {
        let bin = std::env::temp_dir().join(format!(
            "vesper-gate-caps-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&bin).unwrap();
        for (name, body) in stubs {
            let path = bin.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            let mut perms = std::fs::metadata(&path).unwrap().permissions();
            std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
            std::fs::set_permissions(&path, perms).unwrap();
        }
        let out = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .env_clear()
            .env("PATH", &bin)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&bin);
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    }

    fn gpui_probe(os: &str, missing: &[&str]) -> (Option<i32>, String) {
        let cases: String = missing.iter().map(|l| format!("{l}) exit 1 ;; ")).collect();
        run_with_stubs(
            GPUI_LIBS_SCRIPT,
            &[
                ("uname", format!("echo {os}")),
                (
                    "pkg-config",
                    format!("case \"$2\" in {cases}*) exit 0 ;; esac"),
                ),
            ],
        )
    }

    #[test]
    fn gpui_probe_names_the_missing_linux_libraries() {
        assert_eq!(gpui_probe("Darwin", &["xcb"]).0, Some(0));
        assert_eq!(gpui_probe("Linux", &[]).0, Some(0));
        let (code, out) = gpui_probe("Linux", &["xcb", "wayland-client"]);
        assert_eq!(code, Some(GPUI_LIBS_MISSING_EXIT), "{out}");
        assert_eq!(
            unavailable_reason("gpui", code, &out).as_deref(),
            Some(
                "GPUI's native build libraries aren't installed here \
                 (pkg-config can't find: wayland-client xcb)"
            )
        );
        assert_eq!(gpui_probe("FreeBSD", &[]).0, Some(GPUI_LIBS_MISSING_EXIT));
    }

    #[test]
    fn probes_tell_a_missing_capability_from_a_broken_one() {
        let (code, out) = run_with_stubs(MAC_AVAILABLE_SCRIPT, &[]);
        assert_eq!(
            unavailable_reason("mac", code, &out).as_deref(),
            Some(MAC_DISABLED)
        );
        let (code, out) = run_with_stubs(&format!("VESPER_MACOS=1\n{MAC_AVAILABLE_SCRIPT}"), &[]);
        assert_eq!(
            unavailable_reason("MAC", code, &out).as_deref(),
            Some(MAC_MISSING)
        );
        let (code, out) = run_with_stubs(TEST_DB_AVAILABLE_SCRIPT, &[]);
        assert_eq!(
            unavailable_reason("test-db", code, &out).as_deref(),
            Some(TEST_DB_MISSING)
        );
        let (code, _) = run_with_stubs(
            &format!("TEST_DATABASE_URL=postgres://db\n{TEST_DB_AVAILABLE_SCRIPT}"),
            &[],
        );
        assert_eq!(code, Some(0));
        // `mac swift --version` failing on a configured bridge is a failure.
        assert_eq!(unavailable_reason("mac", Some(1), "boom"), None);
        assert_eq!(availability_script("toolchain"), None);
    }

    #[test]
    fn only_a_check_ci_runs_is_deferred() {
        assert_eq!(
            ci_deferral(" macos ", MAC_MISSING).as_deref(),
            Some("no `mac` command on PATH in this run's environment; CI job macos runs it")
        );
        assert_eq!(ci_deferral("", MAC_MISSING), None);
        assert_eq!(ci_only_deferral(""), "where: ci");
        assert_eq!(
            ci_only_deferral("macos-e2e"),
            "where: ci; CI job macos-e2e runs it"
        );
    }
}
