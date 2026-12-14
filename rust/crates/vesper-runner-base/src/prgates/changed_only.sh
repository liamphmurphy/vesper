# vesper_changed: changed-only PR gate planner (Go, Python, JS/TS, Java, Rust).
#
# The runner prepends this function to every gate script whose command calls
# `vesper_changed`, so inferred gates (prgates/infer.rs) can check only what a
# change can affect instead of sweeping the whole repository:
#
#   vesper_changed go     build|vet|fmt|lint|test  [go flags...]
#   vesper_changed python pytest|mypy|ruff         [tool flags...]
#   vesper_changed js     test|lint                [tool flags...]
#   vesper_changed maven  build|test|<goal>        [mvn flags...]
#   vesper_changed gradle build|test               [gradle flags...]
#   vesper_changed rust   build|lint|test          [cargo flags...]
#
# Run it from the project root (the gate's `dir`). Changed files come from
# VESPER_CHANGED_FILES (newline-separated, repository-relative), else from git
# against VESPER_BASE_SHA, origin/HEAD, main or master. Files that can affect
# everything (manifests, lockfiles, tool config) and unknown change sets fall
# back to the full sweep. VESPER_FULL_GATES=1 forces the full sweep, and
# VESPER_CHANGED_DRY_RUN=1 prints the planned command instead of running it.
#
# POSIX sh only: gate scripts run under whatever /bin/sh the VM has.
vesper_changed() (
  _vc_lang=${1:-}
  _vc_action=${2:-}
  if [ -z "$_vc_lang" ] || [ -z "$_vc_action" ]; then
    echo "usage: vesper_changed <go|python|js|maven|gradle|rust> <action> [args...]" >&2
    exit 2
  fi
  shift 2

  _vc_tmp=$(mktemp -d "${TMPDIR:-/tmp}/vesper-changed.XXXXXX") || exit 1
  trap 'rm -rf "$_vc_tmp"' EXIT

  _vc_note() { printf 'vesper_changed: %s\n' "$*"; }
  _vc_run() {
    if [ "${VESPER_CHANGED_DRY_RUN:-}" = 1 ]; then
      printf 'vesper_changed: would run:'
      printf ' %s' "$@"
      printf '\n'
      return 0
    fi
    printf 'vesper_changed: running:'
    printf ' %s' "$@"
    printf '\n'
    "$@"
  }
  _vc_skip() {
    _vc_note "$1; skipping $_vc_lang $_vc_action"
    exit 0
  }

  # ---- changed files ------------------------------------------------------
  _vc_prefix=$(git rev-parse --show-prefix 2>/dev/null || true)
  if [ -n "${VESPER_CHANGED_FILES:-}" ]; then
    printf '%s\n' "$VESPER_CHANGED_FILES" >"$_vc_tmp/raw"
  else
    _vc_base=${VESPER_BASE_SHA:-}
    if [ -z "$_vc_base" ]; then
      for _vc_ref in origin/HEAD main master; do
        if git rev-parse -q --verify "$_vc_ref" >/dev/null 2>&1; then
          _vc_base=$(git merge-base "$_vc_ref" HEAD 2>/dev/null || true)
          [ -n "$_vc_base" ] && break
        fi
      done
    fi
    {
      if [ -n "$_vc_base" ]; then git diff --name-only "$_vc_base" HEAD 2>/dev/null || true; fi
      git diff --name-only 2>/dev/null || true
      git diff --cached --name-only 2>/dev/null || true
      git ls-files --others --exclude-standard --full-name 2>/dev/null || true
    } >"$_vc_tmp/raw"
  fi
  # Repository-relative -> relative to the current directory; repo-root files
  # (no slash) are kept apart so root lockfiles still count from a subproject.
  awk -v p="$_vc_prefix" '
    { gsub(/^[ \t]+|[ \t\r]+$/, "") }
    $0 == "" { next }
    p == "" { print; next }
    index($0, p) == 1 { print substr($0, length(p) + 1) }
  ' "$_vc_tmp/raw" | sort -u >"$_vc_tmp/changed"
  if [ -n "$_vc_prefix" ]; then
    awk '{ gsub(/^[ \t]+|[ \t\r]+$/, "") } $0 != "" && index($0, "/") == 0' "$_vc_tmp/raw" | sort -u >"$_vc_tmp/rootfiles"
  else
    : >"$_vc_tmp/rootfiles"
  fi

  _vc_full_reason=
  if [ "${VESPER_FULL_GATES:-}" = 1 ]; then
    _vc_full_reason="VESPER_FULL_GATES=1"
  elif ! grep -q '[^[:space:]]' "$_vc_tmp/raw"; then
    _vc_full_reason="no changed-file list (VESPER_CHANGED_FILES is empty and git has no base)"
  fi

  # _vc_global PATTERN...: full sweep when a changed path matches a pattern
  # (sh `case` patterns, where `*` also matches `/`).
  _vc_global() {
    [ -n "$_vc_full_reason" ] && return 0
    while IFS= read -r _vc_f; do
      for _vc_p in "$@"; do
        case $_vc_f in
          $_vc_p) _vc_full_reason="$_vc_f can affect every package"; return 0 ;;
        esac
      done
    done <"$_vc_tmp/changed"
    while IFS= read -r _vc_f; do
      for _vc_p in "$@"; do
        case $_vc_p in */*) continue ;; esac
        case $_vc_f in
          $_vc_p) _vc_full_reason="$_vc_f (repository root) can affect every package"; return 0 ;;
        esac
      done
    done <"$_vc_tmp/rootfiles"
    return 0
  }
  _vc_is_doc() {
    case $1 in
      *.md | *.markdown | *.rst | *.adoc | LICENSE* | */LICENSE*) return 0 ;;
    esac
    return 1
  }
  # _vc_existing EXT...: changed files that still exist and have one of the
  # extensions, one per line.
  _vc_existing() {
    while IFS= read -r _vc_f; do
      [ -f "$_vc_f" ] || continue
      for _vc_e in "$@"; do
        case $_vc_f in *."$_vc_e") printf '%s\n' "$_vc_f"; break ;; esac
      done
    done <"$_vc_tmp/changed"
  }
  # _vc_deleted EXT...: true when a changed file with one of the extensions
  # no longer exists (its importers may now be broken).
  _vc_deleted() {
    while IFS= read -r _vc_f; do
      [ -e "$_vc_f" ] && continue
      for _vc_e in "$@"; do
        case $_vc_f in *."$_vc_e") return 0 ;; esac
      done
    done <"$_vc_tmp/changed"
    return 1
  }
  _vc_args_from() {
    # Prints file $1's lines as one space-separated line (paths with spaces
    # are rare in source trees; they are skipped rather than mis-split).
    grep -v '[[:space:]]' "$1" | tr '\n' ' '
  }

  case $_vc_lang in
    # ---- Go -------------------------------------------------------------
    go)
      case $_vc_action in
        build | vet | fmt | lint | test) ;;
        *) echo "vesper_changed go: unknown action $_vc_action (build|vet|fmt|lint|test)" >&2; exit 2 ;;
      esac
      _vc_gofmt() {
        if [ "${VESPER_CHANGED_DRY_RUN:-}" = 1 ]; then
          _vc_run gofmt -l "$@"
          return 0
        fi
        printf 'vesper_changed: running: gofmt -l'
        printf ' %s' "$@"
        printf '\n'
        _vc_out=$(gofmt -l "$@") || return 1
        if [ -n "$_vc_out" ]; then
          printf 'gofmt would reformat:\n%s\n' "$_vc_out" >&2
          return 1
        fi
      }
      _vc_go_full() {
        _vc_note "full sweep: $_vc_full_reason"
        case $_vc_action in
          build) _vc_run go build "$@" ./... ;;
          vet) _vc_run go vet "$@" ./... ;;
          fmt) _vc_gofmt . ;;
          lint) _vc_run go vet "$@" ./... && _vc_gofmt . ;;
          test) _vc_run go test "$@" ./... ;;
        esac
        exit $?
      }
      _vc_global go.mod go.sum go.work go.work.sum 'vendor/*'
      [ -n "$_vc_full_reason" ] && _vc_go_full "$@"

      _vc_gomod=$(go env GOMOD 2>/dev/null || true)
      case $_vc_gomod in
        "" | /dev/null | NUL) _vc_full_reason="not inside a Go module"; _vc_go_full "$@" ;;
      esac
      _vc_root=$(dirname "$_vc_gomod")
      if [ "$_vc_root" != "$(pwd -P)" ] && [ "$_vc_root" != "$PWD" ]; then
        _vc_full_reason="run from $_vc_root (the module root) to scope Go packages"
        _vc_go_full "$@"
      fi

      # Changed package directories (module-relative).
      _vc_has_go() {
        for _vc_g in "$1"/*.go; do
          [ -f "$_vc_g" ] && return 0
        done
        return 1
      }
      # True when $1 sits in a nested module (a go.mod below the root).
      _vc_nested() {
        _vc_n=$1
        while [ "$_vc_n" != . ] && [ "$_vc_n" != / ]; do
          [ -f "$_vc_n/go.mod" ] && return 0
          _vc_n=$(dirname "$_vc_n")
        done
        return 1
      }
      : >"$_vc_tmp/godirs"
      : >"$_vc_tmp/gofiles"
      while IFS= read -r _vc_f; do
        _vc_d=
        case $_vc_f in
          testdata/*) _vc_d=. ;;
          */testdata/*) _vc_d=${_vc_f%%/testdata/*} ;;
          *.go | *.s | *.c | *.h | *.cc | *.cpp | *.syso)
            _vc_d=$(dirname "$_vc_f")
            _vc_nested "$_vc_d" && continue
            if ! _vc_has_go "$_vc_d"; then
              _vc_full_reason="$_vc_d no longer holds a Go package"
              _vc_go_full "$@"
            fi
            case $_vc_f in *.go) [ -f "$_vc_f" ] && printf '%s\n' "$_vc_f" >>"$_vc_tmp/gofiles" ;; esac
            ;;
          .* | */.*) continue ;;
          *)
            _vc_is_doc "$_vc_f" && continue
            # Embedded or generated inputs: the nearest enclosing package.
            _vc_d=$(dirname "$_vc_f")
            while [ "$_vc_d" != . ] && ! _vc_has_go "$_vc_d"; do
              _vc_d=$(dirname "$_vc_d")
            done
            _vc_has_go "$_vc_d" || continue
            ;;
        esac
        _vc_nested "$_vc_d" && continue
        printf '%s\n' "$_vc_d" >>"$_vc_tmp/godirs"
      done <"$_vc_tmp/changed"
      sort -u "$_vc_tmp/godirs" -o "$_vc_tmp/godirs"
      [ -s "$_vc_tmp/godirs" ] || _vc_skip "no Go packages changed"

      if ! go list -e -f '{{.Dir}}	{{.ImportPath}}	{{join .Deps " "}}	{{join .TestImports " "}} {{join .XTestImports " "}}' ./... >"$_vc_tmp/golist" 2>"$_vc_tmp/golist.err"; then
        cat "$_vc_tmp/golist.err" >&2
        _vc_full_reason="go list failed"
        _vc_go_full "$@"
      fi
      # build: changed packages and everything importing them (transitively);
      # test: those plus packages whose tests import one of them.
      _vc_go_plan() {
        awk -v root="$_vc_root" -v mode="$1" '
          BEGIN { FS = "\t" }
          FNR == NR { changed[$0] = 1; next }
          {
            if ($1 == root) rel = "."
            else if (index($1, root "/") == 1) rel = substr($1, length(root) + 2)
            else next
            ip = $2; pkgs[++n] = ip; dir[ip] = rel; deps[ip] = $3; tdeps[ip] = $4
            if (rel in changed) chg[ip] = 1
          }
          END {
            for (i = 1; i <= n; i++) {
              ip = pkgs[i]; hit = (ip in chg)
              if (!hit) { m = split(deps[ip], d, " "); for (j = 1; j <= m; j++) if (d[j] in chg) { hit = 1; break } }
              if (hit) built[ip] = 1
            }
            for (i = 1; i <= n; i++) {
              ip = pkgs[i]; hit = (ip in built)
              if (!hit && mode == "test") { m = split(tdeps[ip], d, " "); for (j = 1; j <= m; j++) if (d[j] in built) { hit = 1; break } }
              if (hit) print (dir[ip] == "." ? "." : "./" dir[ip])
            }
          }
        ' "$_vc_tmp/godirs" "$_vc_tmp/golist" | sort -u
      }
      _vc_go_plan build >"$_vc_tmp/build"
      _vc_go_plan test >"$_vc_tmp/test"
      _vc_note "$(wc -l <"$_vc_tmp/godirs" | tr -d ' ') changed Go package(s); $(wc -l <"$_vc_tmp/build" | tr -d ' ') to build, $(wc -l <"$_vc_tmp/test" | tr -d ' ') to vet/test"
      _vc_go_fmt_changed() {
        if [ -s "$_vc_tmp/gofiles" ]; then
          # shellcheck disable=SC2046
          _vc_gofmt $(_vc_args_from "$_vc_tmp/gofiles")
        fi
      }
      case $_vc_action in
        build)
          [ -s "$_vc_tmp/build" ] || _vc_skip "no Go packages to build"
          # shellcheck disable=SC2046
          _vc_run go build "$@" $(_vc_args_from "$_vc_tmp/build")
          ;;
        vet)
          [ -s "$_vc_tmp/test" ] || _vc_skip "no Go packages to vet"
          # shellcheck disable=SC2046
          _vc_run go vet "$@" $(_vc_args_from "$_vc_tmp/test")
          ;;
        fmt) _vc_go_fmt_changed ;;
        lint)
          if [ -s "$_vc_tmp/test" ]; then
            # shellcheck disable=SC2046
            _vc_run go vet "$@" $(_vc_args_from "$_vc_tmp/test") || exit 1
          fi
          _vc_go_fmt_changed
          ;;
        test)
          [ -s "$_vc_tmp/test" ] || _vc_skip "no Go packages to test"
          # shellcheck disable=SC2046
          _vc_run go test "$@" $(_vc_args_from "$_vc_tmp/test")
          ;;
      esac
      ;;

    # ---- Python ---------------------------------------------------------
    python)
      case $_vc_action in
        pytest | mypy | ruff) ;;
        *) echo "vesper_changed python: unknown action $_vc_action (pytest|mypy|ruff)" >&2; exit 2 ;;
      esac
      _vc_py_full() {
        _vc_note "full sweep: $_vc_full_reason"
        case $_vc_action in
          pytest) _vc_run pytest "$@" ;;
          mypy) _vc_run mypy "$@" . ;;
          ruff) _vc_run ruff check "$@" . ;;
        esac
        exit $?
      }
      if [ "$_vc_action" = ruff ]; then
        _vc_global pyproject.toml ruff.toml .ruff.toml '*/ruff.toml' '*/.ruff.toml'
        [ -n "$_vc_full_reason" ] && _vc_py_full "$@"
        _vc_existing py pyi >"$_vc_tmp/files"
        [ -s "$_vc_tmp/files" ] || _vc_skip "no Python files changed"
        # shellcheck disable=SC2046
        _vc_run ruff check --force-exclude "$@" $(_vc_args_from "$_vc_tmp/files")
        exit $?
      fi
      _vc_global pyproject.toml setup.cfg setup.py pytest.ini tox.ini conftest.py \
        noxfile.py mypy.ini .mypy.ini 'requirements*' 'requirements/*' poetry.lock \
        uv.lock pdm.lock Pipfile Pipfile.lock .python-version
      [ -n "$_vc_full_reason" ] && _vc_py_full "$@"
      _vc_py=$(command -v python3 || command -v python || true)
      if [ -z "$_vc_py" ]; then
        _vc_full_reason="no python3 to plan with"
        _vc_py_full "$@"
      fi
      # The planner prints "FULL<TAB>reason" or the files to check.
      "$_vc_py" - "$_vc_action" "$_vc_tmp/changed" >"$_vc_tmp/plan" <<'VESPER_PY_PLAN' || { _vc_full_reason="the Python planner failed"; _vc_py_full "$@"; }
import ast, os, sys

action, changed_path = sys.argv[1], sys.argv[2]
changed = [l.strip() for l in open(changed_path, encoding="utf-8") if l.strip()]
SKIP = {".git", ".hg", ".venv", "venv", "env", ".tox", ".nox", "node_modules",
        "__pycache__", "build", "dist", "site-packages", ".mypy_cache",
        ".pytest_cache", ".ruff_cache", ".eggs"}
DOCS = (".md", ".markdown", ".rst", ".adoc")

files = []
for root, dirs, names in os.walk("."):
    dirs[:] = sorted(d for d in dirs if d not in SKIP and not d.endswith(".egg-info"))
    for n in sorted(names):
        if n.endswith((".py", ".pyi")):
            files.append(os.path.normpath(os.path.join(root, n)).replace(os.sep, "/"))
pydirs = {os.path.dirname(f) or "." for f in files}

def parts_of(path):
    stem = path[:-4] if path.endswith(".pyi") else path[:-3]
    parts = stem.split("/")
    if parts[-1] == "__init__":
        parts = parts[:-1]
    return parts

def names_of(path):
    # Every dotted suffix: covers src/ layouts and rootdir-relative imports.
    # Extra names only widen the selection, never narrow it.
    parts = parts_of(path)
    return {".".join(parts[i:]) for i in range(len(parts)) if parts[i:]}

def is_test(path):
    b = os.path.basename(path)
    return b.endswith(".py") and (b.startswith("test_") or b.endswith("_test.py"))

by_name = {}
for f in files:
    for n in names_of(f):
        by_name.setdefault(n, set()).add(f)

def imports_of(path):
    try:
        tree = ast.parse(open(path, "rb").read(), filename=path)
    except (SyntaxError, ValueError, OSError):
        return None
    pkg = parts_of(path)
    if not path.endswith("__init__.py") and not path.endswith("__init__.pyi"):
        pkg = pkg[:-1]
    out = set()
    def add(dotted):
        p = dotted.split(".")
        for i in range(1, len(p) + 1):
            out.add(".".join(p[:i]))
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for a in node.names:
                add(a.name)
        elif isinstance(node, ast.ImportFrom):
            if node.level:
                base = pkg[: len(pkg) - (node.level - 1)] if node.level > 1 else pkg
                mod = ".".join(base + ([node.module] if node.module else []))
            else:
                mod = node.module or ""
            if mod:
                add(mod)
            for a in node.names:
                if a.name != "*":
                    add(f"{mod}.{a.name}" if mod else a.name)
    return out

imports = {f: imports_of(f) for f in files}
rdeps = {}
for f in files:
    for name in imports[f] or ():
        for target in by_name.get(name, ()):
            if target != f:
                rdeps.setdefault(target, set()).add(f)

seeds, test_dirs = set(), set()
seed_names = set()
for c in changed:
    if c.endswith((".py", ".pyi")):
        if os.path.basename(c) == "conftest.py":
            test_dirs.add(os.path.dirname(c) or ".")
        if os.path.exists(c):
            seeds.add(os.path.normpath(c))
        seed_names |= names_of(c)
        continue
    if c.endswith(DOCS) or "/" not in c:
        continue
    d = os.path.dirname(c)
    while d and d not in pydirs:
        d = os.path.dirname(d)
    if d:
        test_dirs.add(d)
        seeds |= {f for f in files if os.path.dirname(f) == d}

if "." in test_dirs:
    print("FULL\tconftest.py at the project root")
    sys.exit(0)
# Importers of a changed module name, including deleted modules.
for f in files:
    if f not in seeds and (imports[f] or set()) & seed_names:
        seeds.add(f)

affected, queue = set(seeds), list(seeds)
while queue:
    for dep in rdeps.get(queue.pop(), ()):
        if dep not in affected:
            affected.add(dep)
            queue.append(dep)

if action == "pytest":
    picked = {f for f in affected if is_test(f)}
    for d in test_dirs:
        picked |= {f for f in files if is_test(f) and (f + "/").startswith(d.rstrip("/") + "/")}
else:
    picked = {f for f in affected if not is_test(f) and os.path.basename(f) != "conftest.py"}
for f in sorted(picked):
    print(f)
VESPER_PY_PLAN
      if [ "$(cut -f1 "$_vc_tmp/plan" | head -n 1)" = FULL ]; then
        _vc_full_reason=$(head -n 1 "$_vc_tmp/plan" | cut -f2-)
        _vc_py_full "$@"
      fi
      [ -s "$_vc_tmp/plan" ] || _vc_skip "no Python modules affected"
      _vc_note "$(wc -l <"$_vc_tmp/plan" | tr -d ' ') affected Python file(s)"
      case $_vc_action in
        pytest)
          _vc_rc=0
          # shellcheck disable=SC2046
          _vc_run pytest "$@" $(_vc_args_from "$_vc_tmp/plan") || _vc_rc=$?
          # 5 = no tests collected from the selected files.
          [ "$_vc_rc" = 5 ] && _vc_rc=0
          exit "$_vc_rc"
          ;;
        mypy)
          # shellcheck disable=SC2046
          _vc_run mypy "$@" $(_vc_args_from "$_vc_tmp/plan")
          ;;
      esac
      ;;

    # ---- JavaScript / TypeScript ------------------------------------------
    js)
      case $_vc_action in
        test | lint) ;;
        *) echo "vesper_changed js: unknown action $_vc_action (test|lint)" >&2; exit 2 ;;
      esac
      # Package manager from the nearest lockfile up to the repository root.
      _vc_top=$(git rev-parse --show-toplevel 2>/dev/null || pwd)
      _vc_pm=npm
      _vc_d=$(pwd)
      while :; do
        if [ -f "$_vc_d/pnpm-lock.yaml" ]; then _vc_pm=pnpm; break; fi
        if [ -f "$_vc_d/yarn.lock" ]; then _vc_pm=yarn; break; fi
        if [ -f "$_vc_d/bun.lock" ] || [ -f "$_vc_d/bun.lockb" ]; then _vc_pm=bun; break; fi
        if [ -f "$_vc_d/package-lock.json" ]; then break; fi
        [ "$_vc_d" = "$_vc_top" ] || [ "$_vc_d" = / ] && break
        _vc_d=$(dirname "$_vc_d")
      done
      _vc_js_exec() {
        case $_vc_pm in
          pnpm) _vc_run pnpm exec "$@" ;;
          yarn) _vc_run yarn "$@" ;;
          bun) _vc_run bunx "$@" ;;
          *) _vc_run npx --no-install "$@" ;;
        esac
      }
      _vc_js_full() {
        _vc_note "full sweep: $_vc_full_reason"
        _vc_run "$_vc_pm" run "$_vc_action" "$@"
        exit $?
      }
      _vc_global package.json package-lock.json npm-shrinkwrap.json pnpm-lock.yaml \
        pnpm-workspace.yaml yarn.lock .yarnrc.yml bun.lock bun.lockb .npmrc .nvmrc \
        .node-version 'tsconfig*.json' 'jsconfig*.json' 'vitest.*' 'vite.config.*' \
        'jest.config.*' 'jest.setup.*' 'babel.config.*' .babelrc '.eslintrc*' \
        'eslint.config.*' .eslintignore 'biome.json*' turbo.json nx.json
      [ -n "$_vc_full_reason" ] && _vc_js_full "$@"
      # The package.json script for the action: node when present, else a
      # best-effort match of a one-line `"test": "..."` entry.
      if command -v node >/dev/null 2>&1; then
        _vc_script=$(node -e 'try { const s = require(process.cwd() + "/package.json").scripts || {}; process.stdout.write(String(s[process.argv[1]] || "")) } catch (e) {}' "$_vc_action")
      else
        _vc_script=$(sed -n "s/.*\"$_vc_action\"[[:space:]]*:[[:space:]]*\"\\([^\"]*\\)\".*/\\1/p" package.json 2>/dev/null | head -n 1)
      fi
      _vc_jsx='js jsx ts tsx mjs cjs mts cts vue svelte astro'
      # shellcheck disable=SC2086
      if _vc_deleted $_vc_jsx; then
        _vc_full_reason="a JS/TS source file was deleted"
        _vc_js_full "$@"
      fi
      case $_vc_action in
        test)
          while IFS= read -r _vc_f; do
            [ -f "$_vc_f" ] || continue
            _vc_is_doc "$_vc_f" && continue
            case $_vc_f in node_modules/* | */node_modules/*) continue ;; esac
            printf '%s\n' "$_vc_f"
          done <"$_vc_tmp/changed" >"$_vc_tmp/files"
          [ -s "$_vc_tmp/files" ] || _vc_skip "no source files changed"
          case " $_vc_script " in
            *[!a-z-]vitest[!a-z-]*)
              # shellcheck disable=SC2046
              _vc_js_exec vitest related --run --passWithNoTests "$@" $(_vc_args_from "$_vc_tmp/files")
              ;;
            *[!a-z-]jest[!a-z-]*)
              # shellcheck disable=SC2046
              _vc_js_exec jest --passWithNoTests --findRelatedTests "$@" $(_vc_args_from "$_vc_tmp/files")
              ;;
            *)
              _vc_full_reason="the test script isn't vitest or jest (\"$_vc_script\")"
              _vc_js_full "$@"
              ;;
          esac
          ;;
        lint)
          # shellcheck disable=SC2086
          _vc_existing $_vc_jsx | grep -v 'node_modules/' >"$_vc_tmp/files" || true
          _vc_tool=$(printf '%s\n' "$_vc_script" | awk 'NR == 1 { print $1 }')
          _vc_sub=$(printf '%s\n' "$_vc_script" | awk 'NR == 1 { print $2 }')
          case "$_vc_script" in *'&&'* | *'||'* | *';'* | *'|'*) _vc_tool= ;; esac
          case $_vc_tool in
            eslint)
              [ -s "$_vc_tmp/files" ] || _vc_skip "no JS/TS files changed"
              # shellcheck disable=SC2046
              _vc_js_exec eslint --no-error-on-unmatched-pattern "$@" $(_vc_args_from "$_vc_tmp/files")
              ;;
            biome)
              case $_vc_sub in check | lint | ci) ;; *) _vc_sub=check ;; esac
              [ -s "$_vc_tmp/files" ] || _vc_skip "no JS/TS files changed"
              # shellcheck disable=SC2046
              _vc_js_exec biome "$_vc_sub" --no-errors-on-unmatched "$@" $(_vc_args_from "$_vc_tmp/files")
              ;;
            *)
              _vc_full_reason="the lint script isn't plain eslint or biome (\"$_vc_script\")"
              _vc_js_full "$@"
              ;;
          esac
          ;;
      esac
      ;;

    # ---- Java: Maven ----------------------------------------------------
    maven)
      _vc_goal=$_vc_action
      [ "$_vc_goal" = build ] && _vc_goal=test-compile
      _vc_mvn=mvn
      [ -x ./mvnw ] && _vc_mvn=./mvnw
      _vc_mvn_full() {
        _vc_note "full sweep: $_vc_full_reason"
        _vc_run "$_vc_mvn" -B "$_vc_goal" "$@"
        exit $?
      }
      _vc_global pom.xml '.mvn/*' mvnw mvnw.cmd
      [ -n "$_vc_full_reason" ] && _vc_mvn_full "$@"
      [ -f pom.xml ] || { _vc_full_reason="no pom.xml here"; _vc_mvn_full "$@"; }
      _vc_aggregator=false
      grep -q '<packaging>[[:space:]]*pom[[:space:]]*</packaging>' pom.xml && _vc_aggregator=true
      : >"$_vc_tmp/modules"
      while IFS= read -r _vc_f; do
        _vc_is_doc "$_vc_f" && continue
        _vc_d=$(dirname "$_vc_f")
        while [ "$_vc_d" != . ] && [ ! -f "$_vc_d/pom.xml" ]; do
          _vc_d=$(dirname "$_vc_d")
        done
        if [ "$_vc_d" = . ]; then
          # Files outside every module of an aggregator build nothing.
          $_vc_aggregator && continue
          _vc_full_reason="$_vc_f belongs to the root project"
          _vc_mvn_full "$@"
        fi
        printf '%s\n' "$_vc_d" >>"$_vc_tmp/modules"
      done <"$_vc_tmp/changed"
      sort -u "$_vc_tmp/modules" -o "$_vc_tmp/modules"
      [ -s "$_vc_tmp/modules" ] || _vc_skip "no Maven modules changed"
      _vc_pl=$(awk 'BEGIN { ORS = "" } { print (NR > 1 ? "," : "") $0 }' "$_vc_tmp/modules")
      _vc_note "changed Maven module(s): $_vc_pl (plus their upstream and downstream modules)"
      # -am builds what the modules need from the reactor; -amd adds dependents.
      _vc_run "$_vc_mvn" -B "$_vc_goal" -pl "$_vc_pl" -am -amd "$@"
      ;;

    # ---- Java: Gradle ---------------------------------------------------
    gradle)
      case $_vc_action in
        build | test) ;;
        *) echo "vesper_changed gradle: unknown action $_vc_action (build|test)" >&2; exit 2 ;;
      esac
      _vc_gradle=gradle
      [ -x ./gradlew ] && _vc_gradle=./gradlew
      _vc_gradle_full() {
        _vc_note "full sweep: $_vc_full_reason"
        if [ "$_vc_action" = build ]; then
          _vc_run "$_vc_gradle" assemble "$@"
        else
          _vc_run "$_vc_gradle" test "$@"
        fi
        exit $?
      }
      _vc_global settings.gradle settings.gradle.kts build.gradle build.gradle.kts \
        gradle.properties 'gradle/*' 'buildSrc/*' 'build-logic/*' gradlew gradlew.bat
      [ -n "$_vc_full_reason" ] && _vc_gradle_full "$@"
      : >"$_vc_tmp/projects"
      while IFS= read -r _vc_f; do
        _vc_is_doc "$_vc_f" && continue
        _vc_d=$(dirname "$_vc_f")
        while [ "$_vc_d" != . ] && [ ! -f "$_vc_d/build.gradle" ] && [ ! -f "$_vc_d/build.gradle.kts" ]; do
          _vc_d=$(dirname "$_vc_d")
        done
        if [ "$_vc_d" = . ]; then
          # A root project without sources builds nothing itself.
          [ -d src ] || continue
          _vc_full_reason="$_vc_f belongs to the root project"
          _vc_gradle_full "$@"
        fi
        printf ':%s\n' "$_vc_d" | tr '/' ':' >>"$_vc_tmp/projects"
      done <"$_vc_tmp/changed"
      sort -u "$_vc_tmp/projects" -o "$_vc_tmp/projects"
      [ -s "$_vc_tmp/projects" ] || _vc_skip "no Gradle projects changed"
      _vc_note "changed Gradle project(s): $(tr '\n' ' ' <"$_vc_tmp/projects")(plus their dependents)"
      # buildDependents = build of each project and every project using it;
      # -x check drops the tests and linters for the build gate.
      _vc_tasks=$(sed 's/$/:buildDependents/' "$_vc_tmp/projects" | tr '\n' ' ')
      if [ "$_vc_action" = build ]; then
        # shellcheck disable=SC2086
        _vc_run "$_vc_gradle" $_vc_tasks -x check "$@"
      else
        # shellcheck disable=SC2086
        _vc_run "$_vc_gradle" $_vc_tasks "$@"
      fi
      ;;

    # ---- Rust (Cargo) ---------------------------------------------------
    rust)
      case $_vc_action in
        build | lint | test) ;;
        *) echo "vesper_changed rust: unknown action $_vc_action (build|lint|test)" >&2; exit 2 ;;
      esac
      # build = cargo check, lint = cargo clippy, both over every target
      # (tests, benches, examples), so dev-dependents count as affected.
      # $_vc_rs_scope is --workspace or "-p a -p b ..." (package names hold no
      # spaces), placed before the extra arguments so `-- -D warnings` works.
      _vc_rs_cargo() {
        # shellcheck disable=SC2086
        case $_vc_action in
          build) _vc_run cargo check $_vc_rs_scope --all-targets "$@" ;;
          lint) _vc_run cargo clippy $_vc_rs_scope --all-targets "$@" ;;
          test) _vc_run cargo test $_vc_rs_scope "$@" ;;
        esac
      }
      _vc_rs_full() {
        _vc_note "full sweep: $_vc_full_reason"
        _vc_rs_scope=--workspace
        _vc_rs_cargo "$@"
        exit $?
      }
      _vc_global Cargo.toml Cargo.lock rust-toolchain rust-toolchain.toml '.cargo/*' \
        clippy.toml .clippy.toml
      [ -n "$_vc_full_reason" ] && _vc_rs_full "$@"

      # `cargo tree --format {p}` prints "name vX.Y.Z (/abs/dir)" for path
      # packages (registry crates have no directory), maybe followed by
      # " (proc-macro)" or " (*)". _vc_rs_pkgs keeps "name<TAB>dir" for them.
      _vc_rs_pkgs() {
        awk '
          {
            if (!match($0, / \(\/[^)]*\)/)) next
            print $1 "\t" substr($0, RSTART + 2, RLENGTH - 3)
          }
        ' | sort -u
      }
      if ! cargo tree --workspace --depth 0 --prefix none --format '{p}' >"$_vc_tmp/tree" 2>"$_vc_tmp/tree.err"; then
        cat "$_vc_tmp/tree.err" >&2
        _vc_full_reason="cargo tree failed"
        _vc_rs_full "$@"
      fi
      # Workspace members as "name<TAB>dir", dir relative to here ("." for
      # this directory); members outside it can't own a changed path.
      _vc_rs_pkgs <"$_vc_tmp/tree" | awk -v p="$(pwd -P)" -v q="$PWD" '
        BEGIN { FS = OFS = "\t" }
        $2 == p || $2 == q { print $1, "."; next }
        index($2, p "/") == 1 { print $1, substr($2, length(p) + 2); next }
        index($2, q "/") == 1 { print $1, substr($2, length(q) + 2) }
      ' >"$_vc_tmp/members"
      [ -s "$_vc_tmp/members" ] || { _vc_full_reason="no workspace members under $PWD"; _vc_rs_full "$@"; }
      # _vc_rs_owner FILE: "name" of the member owning each path in FILE
      # (longest directory prefix), "-<TAB>path" for paths no member owns.
      _vc_rs_owner() {
        awk '
          BEGIN { FS = "\t" }
          FNR == NR { name[++n] = $1; dir[n] = $2; next }
          {
            best = ""; len = -1
            for (i = 1; i <= n; i++) {
              d = dir[i]
              if (d == ".") { if (len < 0) { best = name[i]; len = 0 } continue }
              if (($0 == d || index($0, d "/") == 1) && length(d) > len) { best = name[i]; len = length(d) }
            }
            if (best == "") print "-\t" $0
            else print best
          }
        ' "$_vc_tmp/members" "$1"
      }

      # Source files belong to their package. Docs, and files no package owns,
      # count only when a Rust file embeds them (a literal include_str! or
      # include_bytes! path), such as a README used as crate docs or a shared
      # test fixture.
      : >"$_vc_tmp/owned"
      : >"$_vc_tmp/loose"
      while IFS= read -r _vc_f; do
        case $_vc_f in
          .* | */.*) continue ;;
          target/* | */target/*) continue ;;
        esac
        if _vc_is_doc "$_vc_f"; then
          printf '%s\n' "$_vc_f" >>"$_vc_tmp/loose"
        else
          printf '%s\n' "$_vc_f" >>"$_vc_tmp/owned"
        fi
      done <"$_vc_tmp/changed"
      _vc_rs_owner "$_vc_tmp/owned" >"$_vc_tmp/owners"
      grep -v '^-	' "$_vc_tmp/owners" >"$_vc_tmp/crates" || true
      sed -n 's/^-	//p' "$_vc_tmp/owners" >>"$_vc_tmp/loose"
      if [ -s "$_vc_tmp/loose" ]; then
        # "file.rs:line:text" for each embedding line, then each literal path
        # resolved against the file's directory and matched to a loose file.
        find . \( -name target -o -name node_modules -o -name '.?*' \) -prune -o \
          -type f -name '*.rs' -exec grep -nE 'include_(str|bytes)!' /dev/null {} + 2>/dev/null |
          awk '
            function norm(p,   n, a, i, k, out) {
              n = split(p, a, "/"); k = 0
              for (i = 1; i <= n; i++) {
                if (a[i] == "" || a[i] == ".") continue
                if (a[i] == ".." && k > 0 && st[k] != "..") { k--; continue }
                st[++k] = a[i]
              }
              out = ""
              for (i = 1; i <= k; i++) out = out (i > 1 ? "/" : "") st[i]
              return out
            }
            FNR == NR { loose[$0] = 1; next }
            {
              c = index($0, ":"); file = substr($0, 1, c - 1); sub(/^\.\//, "", file)
              rest = substr($0, c + 1); rest = substr(rest, index(rest, ":") + 1)
              dir = file; if (!sub(/\/[^\/]*$/, "", dir)) dir = "."
              while (match(rest, /include_(str|bytes)![ \t]*\([ \t]*"[^"]*"/)) {
                lit = substr(rest, RSTART, RLENGTH); rest = substr(rest, RSTART + RLENGTH)
                sub(/^[^"]*"/, "", lit); sub(/"$/, "", lit)
                if (lit ~ /[{$]/) continue
                if (norm(dir "/" lit) in loose) print file
              }
            }
          ' "$_vc_tmp/loose" - | sort -u >"$_vc_tmp/embedders" || true
        if [ -s "$_vc_tmp/embedders" ]; then
          _vc_rs_owner "$_vc_tmp/embedders" | grep -v '^-	' >>"$_vc_tmp/crates" || true
        fi
      fi
      sort -u "$_vc_tmp/crates" -o "$_vc_tmp/crates"
      [ -s "$_vc_tmp/crates" ] || _vc_skip "no Rust crates changed"

      # Affected: changed crates plus everything depending on them through
      # normal or build edges (transitively), plus one hop of dev-dependents,
      # whose tests, benches and examples use them. Members only.
      _vc_rs_inv() {
        # shellcheck disable=SC2046
        cargo tree --workspace --all-features "$@" --prefix none --format '{p}' $(sed 's/^/-i /' "$_vc_tmp/inv") >"$_vc_tmp/tree" 2>"$_vc_tmp/tree.err" || {
          cat "$_vc_tmp/tree.err" >&2
          _vc_full_reason="cargo tree failed"
          return 1
        }
        _vc_rs_pkgs <"$_vc_tmp/tree" | cut -f1 | awk 'FNR == NR { m[$1] = 1; next } $0 in m' "$_vc_tmp/members" -
      }
      cp "$_vc_tmp/crates" "$_vc_tmp/inv"
      _vc_rs_inv -e normal,build >"$_vc_tmp/runtime" || _vc_rs_full "$@"
      sort -u "$_vc_tmp/crates" "$_vc_tmp/runtime" -o "$_vc_tmp/inv"
      _vc_rs_inv -e dev --depth 1 >"$_vc_tmp/devs" || _vc_rs_full "$@"
      sort -u "$_vc_tmp/inv" "$_vc_tmp/devs" -o "$_vc_tmp/affected"
      _vc_note "$(wc -l <"$_vc_tmp/crates" | tr -d ' ') changed Rust crate(s): $(tr '\n' ' ' <"$_vc_tmp/crates")($(wc -l <"$_vc_tmp/affected" | tr -d ' ') affected)"
      _vc_rs_scope=$(sed 's/^/-p /' "$_vc_tmp/affected" | tr '\n' ' ')
      _vc_rs_cargo "$@"
      ;;

    *)
      echo "vesper_changed: unknown language $_vc_lang (go|python|js|maven|gradle|rust)" >&2
      exit 2
      ;;
  esac
)
