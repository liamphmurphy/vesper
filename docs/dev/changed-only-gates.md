# Changed-only PR gates (Go, Python, JS/TS, Java)

Vesper's own repository scopes its Rust gates to the crates a change touches
(`xtask rust-changed`, run by `make *-rust-changed`). Other repositories get the
same treatment through `vesper_changed`, a POSIX `sh` function built into the
gate runner (`rust/crates/vesper-runner-base/src/prgates/changed_only.sh`).

## How it is wired

- Inference (`prgates/infer.rs`) suggests `vesper_changed …` commands for Go,
  Python, Java (Maven and Gradle), and for JS/TS packages whose `test` script
  runs vitest or jest, or whose `lint` script is a single plain eslint or biome
  call. Other JS scripts keep their whole-package commands.
- The runner prepends the function to a gate script only when the command
  mentions `vesper_changed` (`prgates/changed_only.rs::gate_script`), so the
  repository and VM need nothing installed beyond the language toolchain.
- These commands are `hermetic: false`: their result depends on the changed
  files, so they never reuse a result from the tree-hash cache. The in-memory
  per-command cache still keys on the matched changed paths, so a reuse only
  happens when the plan would be the same.
- Changed files come from `VESPER_CHANGED_FILES` (the runner always sets it),
  else from git against `VESPER_BASE_SHA`, `origin/HEAD`, `main` or `master`.
  With no list at all the helper runs the full sweep.

## What each language checks

| Command | Changed-only plan | Full sweep when these change |
| --- | --- | --- |
| `vesper_changed go build\|vet\|fmt\|lint\|test` | Changed packages plus their transitive importers (`go list` `Deps`); tests and vet also cover packages whose tests import one of them. `testdata/` and embedded files count for their package; nested modules are left to their own command. gofmt runs on the changed `.go` files. | `go.mod`, `go.sum`, `go.work*`, `vendor/`, a deleted package, `go list` failing |
| `vesper_changed python pytest\|mypy\|ruff` | A static import graph (Python's `ast`, src layouts and relative imports included) selects the `test_*.py` / `*_test.py` files reaching a changed module; a `conftest.py` or data file selects the tests below its directory. mypy checks affected non-test modules, ruff the changed files. | `pyproject.toml`, `setup.*`, `pytest.ini`, `tox.ini`, root `conftest.py`, requirements and lockfiles, mypy/ruff config, no `python3` |
| `vesper_changed js test\|lint` | `vitest related --run` / `jest --findRelatedTests` on the changed files; eslint or biome on the changed JS/TS files. The package manager follows the nearest lockfile. | `package.json`, lockfiles, workspace and npm config, `tsconfig*`, vitest/vite/jest/babel/eslint/biome config, a deleted source file, other test runners |
| `vesper_changed maven build\|test\|<goal>` | `-pl <changed modules> -am -amd` (`build` means `test-compile`). Files outside every module of an aggregator build nothing. | root `pom.xml`, `.mvn/`, `mvnw`, files owned by a single-module root |
| `vesper_changed gradle build\|test` | `:<project>:buildDependents` for each changed project (`build` adds `-x check`). | `settings.gradle*`, root `build.gradle*`, `gradle.properties`, `gradle/`, `buildSrc/`, `build-logic/`, the wrapper, files of a root project with `src/` |

Docs (`*.md`, `*.rst`, `*.adoc`, `LICENSE`) never trigger anything.

## Knobs

- Extra arguments go to the tool: `vesper_changed go test -race`,
  `vesper_changed gradle build --offline`.
- `VESPER_FULL_GATES=1` forces the full sweep.
- `VESPER_CHANGED_DRY_RUN=1` prints the planned command without running it,
  which is the quickest way to see what a change would check.

CI should keep running the full suites; changed-only gates make PR feedback
fast, they don't replace the sweep.

## Known limits

- Gradle project paths assume the default directory-to-path mapping; custom
  `project(':x').projectDir` layouts may need a hand-written command.
- Maven's `-am` also runs the tests of upstream modules it rebuilds.
- Python dynamic imports (`importlib`, plugin entry points) are invisible to
  the static graph; tests relying on them run only when they change directly.
- JS lint drops flags from the `lint` script (for example `--max-warnings 0`);
  pass them as extra arguments if they matter.
