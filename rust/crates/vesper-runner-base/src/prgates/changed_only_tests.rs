//! Runs the `vesper_changed` helper under `/bin/sh` against small fixture
//! repositories, with stub toolchains and `VESPER_CHANGED_DRY_RUN=1` so each
//! case asserts the planned command.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use super::*;

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

struct Fixture {
    repo: tempfile::TempDir,
    stubs: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let repo = tempfile::tempdir().expect("tempdir");
        let ok = Command::new("git")
            .args(["init", "-q", "."])
            .current_dir(repo.path())
            .status()
            .expect("run git")
            .success();
        assert!(ok, "git init failed");
        Fixture {
            repo,
            stubs: tempfile::tempdir().expect("tempdir"),
        }
    }

    fn write(&self, path: &str, body: &str) {
        let p = self.repo.path().join(path);
        fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        fs::write(&p, body).expect("write");
    }

    fn commit(&self) {
        for args in [
            &["add", "-A"][..],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-qm",
                "fixture",
            ][..],
        ] {
            let ok = Command::new("git")
                .args(args)
                .current_dir(self.repo.path())
                .status()
                .expect("run git")
                .success();
            assert!(ok, "git {args:?} failed");
        }
    }

    fn exe(&self, path: &str) {
        let p = self.repo.path().join(path);
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    /// A stub command on PATH running `body` as a shell script.
    fn stub(&self, name: &str, body: &str) {
        let p = self.stubs.path().join(name);
        fs::write(&p, format!("#!/bin/sh\n{body}\n")).expect("write stub");
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    fn run(&self, dir: &str, run: &str, changed: &str, env: &[(&str, &str)]) -> (bool, String) {
        let script = gate_script(dir, run, quote);
        let path = format!(
            "{}:{}",
            self.stubs.path().display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let out = Command::new("sh")
            .arg("-c")
            .arg(&script)
            .current_dir(self.repo.path())
            .env("PATH", path)
            .env("VESPER_CHANGED_FILES", changed)
            .env_remove("VESPER_FULL_GATES")
            .env_remove("VESPER_BASE_SHA")
            .env_remove("VESPER_CHANGED_DRY_RUN")
            .envs(env.iter().copied())
            .output()
            .expect("run sh");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), text)
    }

    /// The commands a dry run plans (empty when it skips).
    fn plan(&self, dir: &str, run: &str, changed: &str) -> Vec<String> {
        self.plan_env(dir, run, changed, &[])
    }

    fn plan_env(&self, dir: &str, run: &str, changed: &str, env: &[(&str, &str)]) -> Vec<String> {
        let mut env = env.to_vec();
        env.push(("VESPER_CHANGED_DRY_RUN", "1"));
        let (ok, text) = self.run(dir, run, changed, &env);
        assert!(ok, "`{run}` in {dir:?} failed:\n{text}");
        text.lines()
            .filter_map(|l| l.strip_prefix("vesper_changed: would run: "))
            .map(str::to_string)
            .collect()
    }
}

#[test]
fn gate_script_adds_the_helper_only_when_called() {
    assert_eq!(
        gate_script("", "go test ./...", quote),
        "set -eu\ngo test ./...\n"
    );
    assert_eq!(
        gate_script("web app", "npm test", quote),
        "set -eu\ncd 'web app'\nnpm test\n"
    );
    let s = gate_script("svc", "vesper_changed go test", quote);
    assert!(s.starts_with("set -eu\n# vesper_changed"), "{s}");
    assert!(s.contains("\nvesper_changed() (\n"));
    assert!(s.ends_with(")\ncd 'svc'\nvesper_changed go test\n"), "{s}");
    assert!(uses_helper("VESPER_FULL_GATES=1 vesper_changed go test"));
    assert!(!uses_helper("go test ./..."));
}

#[test]
fn helper_parses_as_posix_sh_and_rejects_bad_usage() {
    let out = Command::new("sh")
        .args(["-n", "-c", HELPER])
        .output()
        .expect("run sh");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let f = Fixture::new();
    for run in [
        "vesper_changed",
        "vesper_changed go",
        "vesper_changed go deploy",
        "vesper_changed rust deploy",
        "vesper_changed cobol test",
    ] {
        let (ok, text) = f.run("", run, "a.go", &[]);
        assert!(!ok, "`{run}` should fail:\n{text}");
    }
}

fn go_fixture() -> Fixture {
    let f = Fixture::new();
    // Package graph: root imports a and b, b imports a, c's tests import b,
    // d stands alone.
    f.stub(
        "go",
        r#"case "$1" in
env) [ -f go.mod ] && echo "$(pwd -P)/go.mod" || echo /dev/null ;;
list) R=$(pwd -P); printf '%s\t%s\t%s\t%s\n' \
  "$R" ex.com/m "ex.com/m/a ex.com/m/b fmt" " " \
  "$R/a" ex.com/m/a "fmt" "testing " \
  "$R/b" ex.com/m/b "ex.com/m/a fmt" " " \
  "$R/c" ex.com/m/c "fmt" "ex.com/m/b testing " \
  "$R/d" ex.com/m/d "fmt" " " ;;
*) echo "unexpected go $*" >&2; exit 1 ;;
esac"#,
    );
    f.write("svc/go.mod", "module ex.com/m\n");
    for d in ["svc", "svc/a", "svc/b", "svc/c", "svc/d", "svc/nested"] {
        f.write(&format!("{d}/x.go"), "package x\n");
    }
    f.write("svc/nested/go.mod", "module ex.com/n\n");
    f.write("svc/a/testdata/in.txt", "in\n");
    f.write("svc/a/static/logo.svg", "<svg/>\n");
    f
}

#[test]
fn go_scopes_to_reverse_imports_and_test_importers() {
    let f = go_fixture();
    assert_eq!(
        f.plan("svc", "vesper_changed go test -race", "svc/a/x.go"),
        ["go test -race . ./a ./b ./c"]
    );
    assert_eq!(
        f.plan("svc", "vesper_changed go build", "svc/a/x.go"),
        ["go build . ./a ./b"]
    );
    assert_eq!(
        f.plan("svc", "vesper_changed go lint", "svc/b/x.go"),
        ["go vet . ./b ./c", "gofmt -l b/x.go"]
    );
    assert_eq!(
        f.plan("svc", "vesper_changed go test", "svc/d/x.go"),
        ["go test ./d"]
    );
    // testdata and embedded files belong to the enclosing package.
    assert_eq!(
        f.plan("svc", "vesper_changed go test", "svc/a/testdata/in.txt"),
        ["go test . ./a ./b ./c"]
    );
    assert_eq!(
        f.plan("svc", "vesper_changed go build", "svc/a/static/logo.svg"),
        ["go build . ./a ./b"]
    );
}

#[test]
fn go_skips_unrelated_changes_and_falls_back_to_full() {
    let f = go_fixture();
    // Docs, dotfiles, other directories and nested modules plan nothing.
    assert!(
        f.plan(
            "svc",
            "vesper_changed go test",
            "svc/README.md\n.github/workflows/ci.yml\nweb/src/a.ts\nsvc/nested/x.go"
        )
        .is_empty()
    );
    for (changed, want) in [
        ("svc/go.sum", "go test ./..."),
        ("go.work", "go test ./..."),
        ("svc/gone/x.go", "go test ./..."),
    ] {
        assert_eq!(
            f.plan("svc", "vesper_changed go test", changed),
            [want],
            "{changed}"
        );
    }
    assert_eq!(
        f.plan_env(
            "svc",
            "vesper_changed go lint",
            "svc/a/x.go",
            &[("VESPER_FULL_GATES", "1")]
        ),
        ["go vet ./...", "gofmt -l ."]
    );
    // No changed-file list and nothing for git to diff: sweep everything.
    f.commit();
    assert_eq!(
        f.plan("svc", "vesper_changed go build", ""),
        ["go build ./..."]
    );
}

#[test]
fn go_propagates_tool_failures() {
    let f = go_fixture();
    f.stub("go", "exit 3");
    let (ok, text) = f.run("svc", "vesper_changed go test", "svc/go.mod", &[]);
    assert!(!ok, "{text}");
}

fn has_python() -> bool {
    Command::new("python3")
        .arg("-c")
        .arg("pass")
        .status()
        .is_ok_and(|s| s.success())
}

#[test]
fn python_selects_tests_through_the_import_graph() {
    let f = Fixture::new();
    f.write("py/pyproject.toml", "[tool.pytest.ini_options]\n");
    f.write("py/src/pkg/__init__.py", "from . import util\n");
    f.write("py/src/pkg/util.py", "def f():\n    return 1\n");
    f.write("py/src/pkg/api.py", "from pkg.util import f\n");
    f.write("py/src/other/thing.py", "X = 1\n");
    f.write("py/tests/test_api.py", "from pkg import api\n");
    f.write("py/tests/test_pkg.py", "import pkg\n");
    f.write("py/tests/test_other.py", "import other.thing\n");
    f.write("py/tests/integration/conftest.py", "\n");
    f.write("py/tests/integration/test_flow.py", "\n");
    f.write("py/tests/data/sample.json", "{}\n");
    if !has_python() {
        assert_eq!(
            f.plan("py", "vesper_changed python pytest", "py/src/pkg/util.py"),
            ["pytest"]
        );
        return;
    }
    assert_eq!(
        f.plan(
            "py",
            "vesper_changed python pytest -q",
            "py/src/pkg/util.py"
        ),
        ["pytest -q tests/test_api.py tests/test_pkg.py"]
    );
    assert_eq!(
        f.plan(
            "py",
            "vesper_changed python pytest",
            "py/src/other/thing.py"
        ),
        ["pytest tests/test_other.py"]
    );
    assert_eq!(
        f.plan("py", "vesper_changed python mypy", "py/src/pkg/util.py"),
        ["mypy src/pkg/__init__.py src/pkg/api.py src/pkg/util.py"]
    );
    // A conftest.py covers the tests below it; fixture data covers the
    // tests next to it.
    assert_eq!(
        f.plan(
            "py",
            "vesper_changed python pytest",
            "py/tests/integration/conftest.py"
        ),
        ["pytest tests/integration/test_flow.py"]
    );
    assert_eq!(
        f.plan(
            "py",
            "vesper_changed python pytest",
            "py/tests/data/sample.json"
        ),
        [
            "pytest tests/integration/test_flow.py tests/test_api.py tests/test_other.py tests/test_pkg.py"
        ]
    );
    assert!(
        f.plan(
            "py",
            "vesper_changed python pytest",
            "py/README.md\npy/src/gone.py"
        )
        .is_empty()
    );
}

#[test]
fn python_ruff_and_full_fallbacks() {
    let f = Fixture::new();
    f.write("py/pyproject.toml", "[tool.ruff]\n");
    f.write("py/app.py", "\n");
    assert_eq!(
        f.plan(
            "py",
            "vesper_changed python ruff",
            "py/app.py\npy/gone.py\npy/notes.md"
        ),
        ["ruff check --force-exclude app.py"]
    );
    for changed in [
        "py/pyproject.toml",
        "uv.lock",
        "py/requirements-dev.txt",
        "py/conftest.py",
    ] {
        assert_eq!(
            f.plan("py", "vesper_changed python pytest", changed),
            ["pytest"],
            "{changed}"
        );
    }
    assert_eq!(
        f.plan("py", "vesper_changed python ruff", "py/ruff.toml"),
        ["ruff check ."]
    );
}

#[test]
fn python_pytest_treats_no_tests_collected_as_a_pass() {
    if !has_python() {
        return;
    }
    let f = Fixture::new();
    f.write("pyproject.toml", "\n");
    f.write("test_a.py", "\n");
    f.stub("pytest", "exit 5");
    let (ok, text) = f.run("", "vesper_changed python pytest", "test_a.py", &[]);
    assert!(ok, "{text}");
    f.stub("pytest", "exit 1");
    let (ok, text) = f.run("", "vesper_changed python pytest", "test_a.py", &[]);
    assert!(!ok, "{text}");
}

fn package_json(test: &str, lint: &str) -> String {
    format!(
        "{{\n  \"scripts\": {{\n    \"test\": \"{test}\",\n    \"lint\": \"{lint}\"\n  }}\n}}\n"
    )
}

#[test]
fn js_uses_related_test_modes_and_changed_file_lint() {
    let f = Fixture::new();
    f.write(
        "web/package.json",
        &package_json("vitest run", "eslint . --max-warnings 0"),
    );
    f.write("pnpm-lock.yaml", "lockfileVersion: '9.0'\n");
    f.write("web/src/a.ts", "\n");
    f.write("web/src/b.css", "\n");
    let changed = "web/src/a.ts\nweb/src/b.css\nweb/README.md\nserver/main.go";
    assert_eq!(
        f.plan("web", "vesper_changed js test", changed),
        ["pnpm exec vitest related --run --passWithNoTests src/a.ts src/b.css"]
    );
    assert_eq!(
        f.plan("web", "vesper_changed js lint", changed),
        ["pnpm exec eslint --no-error-on-unmatched-pattern src/a.ts"]
    );
    for changed in [
        "web/tsconfig.json",
        "web/package.json",
        "pnpm-lock.yaml",
        "web/src/gone.ts",
    ] {
        assert_eq!(
            f.plan("web", "vesper_changed js test", changed),
            ["pnpm run test"],
            "{changed}"
        );
    }
    assert!(
        f.plan("web", "vesper_changed js test", "web/docs/x.md")
            .is_empty()
    );

    let g = Fixture::new();
    g.write("package.json", &package_json("jest --ci", "next lint"));
    g.write("src/a.js", "\n");
    assert_eq!(
        g.plan("", "vesper_changed js test", "src/a.js"),
        ["npx --no-install jest --passWithNoTests --findRelatedTests src/a.js"]
    );
    assert_eq!(
        g.plan("", "vesper_changed js lint", "src/a.js"),
        ["npm run lint"]
    );

    g.write(
        "package.json",
        &package_json("node --test", "biome lint ./src"),
    );
    g.write("bun.lockb", "");
    assert_eq!(
        g.plan("", "vesper_changed js test", "src/a.js"),
        ["bun run test"]
    );
    assert_eq!(
        g.plan("", "vesper_changed js lint", "src/a.js"),
        ["bunx biome lint --no-errors-on-unmatched src/a.js"]
    );
}

#[test]
fn maven_builds_changed_modules_with_upstream_and_dependents() {
    let f = Fixture::new();
    f.write(
        "jvm/pom.xml",
        "<project><packaging>pom</packaging></project>\n",
    );
    f.write("jvm/core/pom.xml", "<project/>\n");
    f.write("jvm/core/src/main/java/A.java", "\n");
    f.write("jvm/services/api/pom.xml", "<project/>\n");
    f.write("jvm/services/api/src/main/java/B.java", "\n");
    f.write("jvm/mvnw", "#!/bin/sh\n");
    f.exe("jvm/mvnw");
    assert_eq!(
        f.plan(
            "jvm",
            "vesper_changed maven test",
            "jvm/core/src/main/java/A.java\njvm/services/api/pom.xml\njvm/docs/notes.txt\njvm/README.md"
        ),
        ["./mvnw -B test -pl core,services/api -am -amd"]
    );
    assert_eq!(
        f.plan(
            "jvm",
            "vesper_changed maven build -q",
            "jvm/core/src/main/java/A.java"
        ),
        ["./mvnw -B test-compile -pl core -am -amd -q"]
    );
    for changed in ["jvm/pom.xml", "jvm/.mvn/maven.config"] {
        assert_eq!(
            f.plan("jvm", "vesper_changed maven test", changed),
            ["./mvnw -B test"],
            "{changed}"
        );
    }
    // A single-module project: everything belongs to the root.
    let g = Fixture::new();
    g.write("pom.xml", "<project><packaging>jar</packaging></project>\n");
    g.write("src/main/java/A.java", "\n");
    assert_eq!(
        g.plan("", "vesper_changed maven test", "src/main/java/A.java"),
        ["mvn -B test"]
    );
}

#[test]
fn gradle_builds_changed_projects_and_dependents() {
    let f = Fixture::new();
    f.write("settings.gradle.kts", "include(\":lib\", \":apps:web\")\n");
    f.write("build.gradle.kts", "\n");
    f.write("lib/build.gradle.kts", "\n");
    f.write("lib/src/main/java/A.java", "\n");
    f.write("apps/web/build.gradle", "\n");
    f.write("apps/web/src/main/kotlin/B.kt", "\n");
    f.write("gradlew", "#!/bin/sh\n");
    f.exe("gradlew");
    assert_eq!(
        f.plan(
            "",
            "vesper_changed gradle test",
            "lib/src/main/java/A.java\napps/web/src/main/kotlin/B.kt\nnotes.txt"
        ),
        ["./gradlew :apps:web:buildDependents :lib:buildDependents"]
    );
    assert_eq!(
        f.plan(
            "",
            "vesper_changed gradle build --offline",
            "lib/src/main/java/A.java"
        ),
        ["./gradlew :lib:buildDependents -x check --offline"]
    );
    for changed in [
        "gradle/libs.versions.toml",
        "settings.gradle.kts",
        "buildSrc/x.kt",
    ] {
        assert_eq!(
            f.plan("", "vesper_changed gradle build", changed),
            ["./gradlew assemble"],
            "{changed}"
        );
    }
}

/// A virtual Cargo workspace under `rs/`. Graph: api depends on core, app on
/// api, it dev-depends on api, lone stands alone. The `cargo` stub answers
/// `cargo tree` from that graph in its real output format (registry crates
/// without a directory, `(*)` and `(proc-macro)` suffixes).
fn rust_fixture() -> Fixture {
    let f = Fixture::new();
    f.stub(
        "cargo",
        r#"[ "$1" = tree ] || { echo "cargo $*"; exit 0; }
R=$(pwd -P)
pkg() {
  case $1 in
    core) echo "core v0.1.0 ($R/crates/core)" ;;
    api) echo "api v0.1.0 ($R/crates/api) (proc-macro)" ;;
    app) echo "app v0.1.0 ($R/bins/app)" ;;
    it) echo "it v0.1.0 ($R/crates/it)" ;;
    lone) echo "lone v0.1.0 ($R/crates/lone)" ;;
  esac
}
normal() { case $1 in core) echo api ;; api) echo app ;; esac; }
dev() { case $1 in api) echo it ;; esac; }
walk() { pkg "$1"; for n in $(normal "$1"); do walk "$n"; done; }
case " $* " in
  *" --depth 0 "*) for p in app core api it lone; do pkg "$p"; echo; done; echo "serde v1.0.0"; exit 0 ;;
esac
mode=; prev=
for a in "$@"; do
  [ "$prev" = -e ] && mode=$a
  if [ "$prev" = -i ]; then
    case $mode in
      dev) pkg "$a"; for n in $(dev "$a"); do pkg "$n"; done ;;
      *) walk "$a"; echo "serde v1.0.0 (*)" ;;
    esac
  fi
  prev=$a
done"#,
    );
    f.write(
        "rs/Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\", \"bins/*\"]\n",
    );
    f.write("rs/Cargo.lock", "version = 4\n");
    for (dir, body) in [
        ("crates/core", ""),
        ("crates/api", "#![doc = include_str!(\"../README.md\")]\n"),
        ("bins/app", ""),
        ("crates/it", ""),
        ("crates/lone", ""),
    ] {
        f.write(&format!("rs/{dir}/Cargo.toml"), "[package]\n");
        f.write(&format!("rs/{dir}/src/lib.rs"), body);
        f.write(&format!("rs/{dir}/README.md"), "docs\n");
    }
    f.write(
        "rs/crates/core/tests/t.rs",
        "const X: &[u8] = include_bytes!(\"../../../fixtures/shared.json\");\n",
    );
    f.write("rs/fixtures/shared.json", "{}\n");
    f.write("rs/scripts/release.sh", "\n");
    f
}

#[test]
fn rust_checks_changed_crates_with_dependents_and_dev_dependents() {
    let f = rust_fixture();
    assert_eq!(
        f.plan(
            "rs",
            "vesper_changed rust test",
            "rs/crates/core/src/lib.rs"
        ),
        ["cargo test -p api -p app -p core -p it"]
    );
    assert_eq!(
        f.plan(
            "rs",
            "vesper_changed rust lint -- -D warnings",
            "rs/bins/app/src/lib.rs\nrs/crates/lone/Cargo.toml"
        ),
        ["cargo clippy -p app -p lone --all-targets -- -D warnings"]
    );
    assert_eq!(
        f.plan(
            "rs",
            "vesper_changed rust build",
            "rs/crates/api/src/lib.rs"
        ),
        ["cargo check -p api -p app -p it --all-targets"]
    );
    // Deleted files still belong to their crate.
    assert_eq!(
        f.plan(
            "rs",
            "vesper_changed rust test",
            "rs/crates/lone/src/gone.rs"
        ),
        ["cargo test -p lone"]
    );
}

#[test]
fn rust_counts_docs_and_loose_files_only_when_embedded() {
    let f = rust_fixture();
    // Not embedded anywhere, owned by no crate, or another stack: nothing.
    assert!(
        f.plan(
            "rs",
            "vesper_changed rust test",
            "rs/crates/core/README.md\nrs/scripts/release.sh\nrs/.github/ci.yml\nweb/a.ts\nrs/target/debug/x"
        )
        .is_empty()
    );
    // A README pulled in as crate docs, a fixture embedded by core's tests.
    assert_eq!(
        f.plan("rs", "vesper_changed rust test", "rs/crates/api/README.md"),
        ["cargo test -p api -p app -p it"]
    );
    assert_eq!(
        f.plan("rs", "vesper_changed rust test", "rs/fixtures/shared.json"),
        ["cargo test -p api -p app -p core -p it"]
    );
}

#[test]
fn rust_falls_back_to_the_workspace_sweep() {
    let f = rust_fixture();
    for changed in [
        "rs/Cargo.toml",
        "rs/Cargo.lock",
        "rs/rust-toolchain.toml",
        "rs/.cargo/config.toml",
        "rs/clippy.toml",
    ] {
        assert_eq!(
            f.plan("rs", "vesper_changed rust test", changed),
            ["cargo test --workspace"],
            "{changed}"
        );
    }
    assert_eq!(
        f.plan_env(
            "rs",
            "vesper_changed rust lint -- -D warnings",
            "rs/crates/core/src/lib.rs",
            &[("VESPER_FULL_GATES", "1")]
        ),
        ["cargo clippy --workspace --all-targets -- -D warnings"]
    );
    // A dependency graph cargo can't resolve: sweep, and let cargo report it.
    f.stub("cargo", r#"[ "$1" = tree ] && exit 101; exit 0"#);
    assert_eq!(
        f.plan(
            "rs",
            "vesper_changed rust build",
            "rs/crates/core/src/lib.rs"
        ),
        ["cargo check --workspace --all-targets"]
    );
}

#[test]
fn rust_propagates_cargo_failures() {
    let f = rust_fixture();
    f.stub("cargo", "exit 4");
    let (ok, text) = f.run("rs", "vesper_changed rust test", "rs/Cargo.lock", &[]);
    assert!(!ok, "{text}");
}
