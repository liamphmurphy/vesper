#!/usr/bin/env python3
"""Verify `.vesper/gates.yaml` v2 integrity, embedded Rust file coverage, and CI parity.

Checks performed:
1. `.vesper/gates.yaml` parses as Manifest Schema v2 (`version: 2`) with valid
   `paths`, `artifacts`, and `checks` (`gate`, `where`, `needs`, `skip_if_only`,
   `timeout`, `ci_job`).
2. Every file embedded into Rust via `include_str!(...)` or `include_bytes!(...)`
   across `rust/**/*.rs` (plus `protocol/markdown/*.md` fixtures) resolves on
   disk and is NEVER skipped by any Rust check's `skip_if_only` globs.
3. Every check in `.vesper/gates.yaml` maps to a real job in
   `.github/workflows/ci.yml` and every local check command maps to real
   `Makefile` / script targets covered by CI.
"""

from __future__ import annotations

import fnmatch
import pathlib
import re
import sys
from typing import Any


# ---------------------------------------------------------------------------
# Minimal dependency-free YAML loader (used when PyYAML is not installed)
# ---------------------------------------------------------------------------

def _strip_comment(line: str) -> str:
    in_single = False
    in_double = False
    i = 0
    while i < len(line):
        ch = line[i]
        if ch == "'" and not in_double:
            if in_single and i + 1 < len(line) and line[i + 1] == "'":
                i += 2
                continue
            in_single = not in_single
        elif ch == '"' and not in_single:
            if in_double and i > 0 and line[i - 1] == "\\":
                i += 1
                continue
            in_double = not in_double
        elif ch == "#" and not in_single and not in_double:
            if i == 0 or line[i - 1].isspace():
                return line[:i].rstrip()
        i += 1
    return line.rstrip()


def _parse_scalar(raw: str) -> Any:
    s = raw.strip()
    if not s or s in ("~", "null", "Null", "NULL"):
        return None
    if s in ("true", "True", "TRUE"):
        return True
    if s in ("false", "False", "FALSE"):
        return False
    if len(s) >= 2 and s[0] == "'" and s[-1] == "'":
        return s[1:-1].replace("''", "'")
    if len(s) >= 2 and s[0] == '"' and s[-1] == '"':
        return s[1:-1].replace('\\"', '"').replace("\\\\", "\\")
    if s.startswith("[") and s.endswith("]"):
        inner = s[1:-1].strip()
        if not inner:
            return []
        return [_parse_scalar(part) for part in _split_flow_items(inner)]
    if re.fullmatch(r"-?\d+", s):
        return int(s)
    return s


def _split_flow_items(inner: str) -> list[str]:
    items: list[str] = []
    buf: list[str] = []
    in_single = False
    in_double = False
    depth = 0
    for ch in inner:
        if ch == "'" and not in_double:
            in_single = not in_single
            buf.append(ch)
        elif ch == '"' and not in_single:
            in_double = not in_double
            buf.append(ch)
        elif not in_single and not in_double:
            if ch in ("[", "{"):
                depth += 1
                buf.append(ch)
            elif ch in ("]", "}"):
                depth -= 1
                buf.append(ch)
            elif ch == "," and depth == 0:
                items.append("".join(buf).strip())
                buf = []
            else:
                buf.append(ch)
        else:
            buf.append(ch)
    if buf:
        items.append("".join(buf).strip())
    return items


def _split_key_val(text: str) -> tuple[str, str] | None:
    in_single = False
    in_double = False
    for idx, ch in enumerate(text):
        if ch == "'" and not in_double:
            in_single = not in_single
        elif ch == '"' and not in_single:
            in_double = not in_double
        elif ch == ":" and not in_single and not in_double:
            if idx + 1 == len(text) or text[idx + 1].isspace():
                return text[:idx].strip(), text[idx + 1 :].strip()
    return None


def _load_yaml_fallback(text: str) -> Any:
    lines: list[tuple[int, str]] = []
    raw_lines = text.splitlines()
    idx = 0
    while idx < len(raw_lines):
        cleaned = _strip_comment(raw_lines[idx])
        if not cleaned.strip():
            idx += 1
            continue
        indent = len(cleaned) - len(cleaned.lstrip(" "))
        stripped = cleaned.lstrip(" ")
        # Handle literal/folded block scalars (`|` / `>`)
        kv = _split_key_val(stripped)
        if kv and kv[1] in ("|", ">", "|-", ">-"):
            key, style = kv
            idx += 1
            block_lines: list[str] = []
            block_indent: int | None = None
            while idx < len(raw_lines):
                raw_next = raw_lines[idx]
                if not raw_next.strip():
                    block_lines.append("")
                    idx += 1
                    continue
                next_indent = len(raw_next) - len(raw_next.lstrip(" "))
                if next_indent <= indent:
                    break
                if block_indent is None:
                    block_indent = next_indent
                block_lines.append(raw_next[block_indent:])
                idx += 1
            joiner = "\n" if style.startswith("|") else " "
            joined = joiner.join(block_lines).rstrip("\n")
            escaped = joined.replace("\\", "\\\\").replace('"', '\\"')
            lines.append((indent, f'{key}: "{escaped}"'))
            continue
        lines.append((indent, stripped))
        idx += 1

    def parse_block(pos: int, min_indent: int) -> tuple[Any, int]:
        if pos >= len(lines) or lines[pos][0] < min_indent:
            return None, pos
        base_indent, first_text = lines[pos]
        if first_text == "-" or first_text.startswith("- "):
            arr: list[Any] = []
            while pos < len(lines):
                ind, txt = lines[pos]
                if ind < base_indent:
                    break
                if ind != base_indent or not (txt == "-" or txt.startswith("- ")):
                    raise ValueError(f"unexpected list indentation at: {txt}")
                rest = txt[1:].lstrip(" ")
                pos += 1
                if not rest:
                    val, pos = parse_block(pos, base_indent + 1)
                    arr.append(val)
                    continue
                kv_item = _split_key_val(rest)
                if kv_item is not None:
                    item_dict: dict[str, Any] = {}
                    k, v_raw = kv_item
                    item_indent = ind + 2
                    if v_raw:
                        item_dict[str(_parse_scalar(k))] = _parse_scalar(v_raw)
                    else:
                        sub_val, pos = parse_block(pos, item_indent + 1)
                        item_dict[str(_parse_scalar(k))] = sub_val if sub_val is not None else []
                    while pos < len(lines) and lines[pos][0] >= item_indent:
                        sub_ind, sub_txt = lines[pos]
                        if sub_ind != item_indent or sub_txt.startswith("- "):
                            break
                        sub_kv = _split_key_val(sub_txt)
                        if sub_kv is None:
                            raise ValueError(f"expected mapping entry at: {sub_txt}")
                        sk, sv_raw = sub_kv
                        pos += 1
                        if sv_raw:
                            item_dict[str(_parse_scalar(sk))] = _parse_scalar(sv_raw)
                        else:
                            sub_val, pos = parse_block(pos, item_indent + 1)
                            item_dict[str(_parse_scalar(sk))] = sub_val if sub_val is not None else []
                    arr.append(item_dict)
                else:
                    arr.append(_parse_scalar(rest))
            return arr, pos

        mapping: dict[str, Any] = {}
        while pos < len(lines):
            ind, txt = lines[pos]
            if ind < base_indent:
                break
            if ind != base_indent:
                raise ValueError(f"unexpected mapping indentation at: {txt}")
            kv_entry = _split_key_val(txt)
            if kv_entry is None:
                raise ValueError(f"expected key: value at: {txt}")
            k, v_raw = kv_entry
            key_str = str(_parse_scalar(k))
            pos += 1
            if v_raw:
                mapping[key_str] = _parse_scalar(v_raw)
            else:
                sub_val, pos = parse_block(pos, base_indent + 1)
                mapping[key_str] = sub_val
        return mapping, pos

    doc, _ = parse_block(0, 0)
    return doc


def load_yaml(path: pathlib.Path) -> Any:
    text = path.read_text(encoding="utf-8")
    try:
        import yaml  # type: ignore[import-not-found]

        return yaml.safe_load(text)
    except ImportError:
        return _load_yaml_fallback(text)


# ---------------------------------------------------------------------------
# Go/Rust-identical segment glob matching (`**`, `*`, `?`, `[...]`)
# ---------------------------------------------------------------------------

def match_glob(pattern: str, rel_path: str) -> bool:
    pat = pattern.strip().removeprefix("./")
    rel = rel_path.strip().removeprefix("./")
    if not pat or not rel:
        return False
    p_segs = pat.split("/")
    r_segs = rel.split("/")

    def rec(pi: int, ri: int) -> bool:
        if pi == len(p_segs):
            return ri == len(r_segs)
        if p_segs[pi] == "**":
            return any(rec(pi + 1, k) for k in range(ri, len(r_segs) + 1))
        if ri == len(r_segs):
            return False
        return fnmatch.fnmatchcase(r_segs[ri], p_segs[pi]) and rec(pi + 1, ri + 1)

    return rec(0, 0)


def match_any_glob(patterns: list[str], rel_path: str) -> bool:
    return any(match_glob(p, rel_path) for p in patterns)


# ---------------------------------------------------------------------------
# Verification passes
# ---------------------------------------------------------------------------

DURATION_RE = re.compile(r"^(\d+|\d+[smhSMH](\d+[smhSMH])*)$")
ID_RE = re.compile(r"^[a-z0-9][a-z0-9._-]{0,39}$")
INCLUDE_MACRO_RE = re.compile(
    r"""include_(?:str|bytes)!\s*\(\s*"([^"]+)"\s*\)""",
    re.DOTALL,
)


def collect_rust_embedded_files(repo_root: pathlib.Path, errors: list[str]) -> set[str]:
    embedded: set[str] = set()
    rust_dir = repo_root / "rust"
    for rs_file in sorted(rust_dir.rglob("*.rs")):
        rel_parts = rs_file.relative_to(repo_root).parts
        if "target" in rel_parts:
            continue
        content = rs_file.read_text(encoding="utf-8", errors="ignore")
        for match in INCLUDE_MACRO_RE.finditer(content):
            raw_target = match.group(1)
            if "{" in raw_target or "$" in raw_target:
                continue
            resolved = (rs_file.parent / raw_target).resolve()
            if not resolved.exists():
                errors.append(
                    f"{rs_file.relative_to(repo_root)}: embedded file {raw_target!r} does not exist"
                )
                continue
            try:
                rel = resolved.relative_to(repo_root).as_posix()
                embedded.add(rel)
            except ValueError:
                errors.append(
                    f"{rs_file.relative_to(repo_root)}: embedded file {raw_target!r} escapes repo root"
                )
    # Protocol markdown fixtures tested by `rust/vesper-client/src/markdown/tests.rs`
    md_fixtures = repo_root / "protocol" / "markdown"
    if md_fixtures.is_dir():
        for fx in sorted(md_fixtures.rglob("*")):
            if fx.is_file():
                embedded.add(fx.relative_to(repo_root).as_posix())
    return embedded


def parse_ci_jobs(ci_path: pathlib.Path) -> tuple[set[str], str]:
    text = ci_path.read_text(encoding="utf-8")
    jobs: set[str] = set()
    in_jobs = False
    for line in text.splitlines():
        if re.match(r"^jobs:\s*(#.*)?$", line):
            in_jobs = True
            continue
        if in_jobs:
            if re.match(r"^[A-Za-z0-9_-]+:\s*", line):
                in_jobs = False
                continue
            m = re.match(r"^  ([A-Za-z0-9_-]+):\s*(#.*)?$", line)
            if m:
                jobs.add(m.group(1))
    return jobs, text


def parse_makefile_targets(makefile_path: pathlib.Path) -> set[str]:
    targets: set[str] = set()
    for line in makefile_path.read_text(encoding="utf-8").splitlines():
        m = re.match(r"^([A-Za-z0-9_.-]+)\s*:(?!=)", line)
        if m and m.group(1) != ".PHONY":
            targets.add(m.group(1))
    return targets


def main() -> int:
    repo_root = pathlib.Path(__file__).resolve().parent.parent
    gates_path = repo_root / ".vesper" / "gates.yaml"
    ci_path = repo_root / ".github" / "workflows" / "ci.yml"
    makefile_path = repo_root / "Makefile"

    errors: list[str] = []

    if not gates_path.is_file():
        print(f"ERROR: missing {gates_path}", file=sys.stderr)
        return 1
    if not ci_path.is_file():
        print(f"ERROR: missing {ci_path}", file=sys.stderr)
        return 1

    cfg = load_yaml(gates_path)
    if not isinstance(cfg, dict):
        print("ERROR: .vesper/gates.yaml root must be a mapping", file=sys.stderr)
        return 1

    if cfg.get("version") != 2:
        errors.append(f".vesper/gates.yaml: expected version: 2, got {cfg.get('version')!r}")

    paths_map: dict[str, list[str]] = cfg.get("paths") or {}
    if not isinstance(paths_map, dict) or not paths_map:
        errors.append(".vesper/gates.yaml: expected non-empty `paths` mapping")
        paths_map = {}

    for set_name, globs in paths_map.items():
        if not ID_RE.match(str(set_name)):
            errors.append(f"paths.{set_name}: invalid path-set identifier")
        if not isinstance(globs, list) or not globs:
            errors.append(f"paths.{set_name}: must be a non-empty list of globs")

    artifacts = cfg.get("artifacts") or []
    artifact_ids: set[str] = set()
    for art in artifacts:
        art_id = str(art.get("id") or "").strip()
        if not ID_RE.match(art_id):
            errors.append(f"artifacts: invalid id {art_id!r}")
        elif art_id in artifact_ids:
            errors.append(f"artifacts: duplicate id {art_id!r}")
        else:
            artifact_ids.add(art_id)
        if not str(art.get("build") or "").strip():
            errors.append(f"artifact {art_id!r}: requires non-empty `build`")
        if not (art.get("outputs") or []):
            errors.append(f"artifact {art_id!r}: requires non-empty `outputs`")

    checks = cfg.get("checks") or []
    if not isinstance(checks, list) or not checks:
        errors.append(".vesper/gates.yaml: expected non-empty `checks` list")
        checks = []

    ci_jobs, ci_text = parse_ci_jobs(ci_path)
    make_targets = parse_makefile_targets(makefile_path)
    macos_make_targets = (
        parse_makefile_targets(repo_root / "macos" / "Makefile")
        if (repo_root / "macos" / "Makefile").is_file()
        else set()
    )

    check_ids: set[str] = set()
    expanded_skip_by_id: dict[str, list[str]] = {}

    for ch in checks:
        cid = str(ch.get("id") or "").strip()
        if not ID_RE.match(cid):
            errors.append(f"checks: invalid id {cid!r}")
            continue
        if cid in check_ids:
            errors.append(f"checks: duplicate id {cid!r}")
        check_ids.add(cid)

        gate = str(ch.get("gate") or ch.get("category") or "").strip()
        if gate not in ("build", "lint", "tests", "codegen", "codegen_sync"):
            errors.append(f"check {cid!r}: invalid or missing gate/category {gate!r}")

        where = str(ch.get("where") or "local").strip()
        if where not in ("local", "ci", "both"):
            errors.append(f"check {cid!r}: invalid where {where!r}")

        run_cmd = str(ch.get("run") or "").strip()
        if where != "ci" and not run_cmd:
            errors.append(f"check {cid!r}: non-ci check requires `run`")

        timeout_val = ch.get("timeout")
        timeout_secs = ch.get("timeout_seconds")
        if where != "ci":
            if timeout_val is not None and not DURATION_RE.match(str(timeout_val).strip()):
                errors.append(f"check {cid!r}: invalid timeout {timeout_val!r}")
            if timeout_val is None and timeout_secs is None:
                errors.append(f"check {cid!r}: explicit timeout required on local check")

        for need in ch.get("needs") or []:
            need_s = str(need).strip()
            if need_s.startswith("artifact:"):
                art_ref = need_s.removeprefix("artifact:")
                if art_ref not in artifact_ids:
                    errors.append(
                        f"check {cid!r}: needs unknown artifact {art_ref!r}"
                    )

        expanded_globs: list[str] = []
        for entry in ch.get("skip_if_only") or []:
            entry_s = str(entry).strip()
            if entry_s in paths_map:
                expanded_globs.extend(str(g) for g in paths_map[entry_s])
            elif any(c in entry_s for c in ("/", "*", "?", "[", ".")):
                expanded_globs.append(entry_s)
            else:
                errors.append(
                    f"check {cid!r}: skip_if_only references unknown path set {entry_s!r}"
                )
        expanded_skip_by_id[cid] = expanded_globs

        # CI job parity
        ci_job = str(ch.get("ci_job") or "").strip()
        if not ci_job:
            errors.append(f"check {cid!r}: missing `ci_job`")
        elif ci_job not in ci_jobs:
            # Allow transitional pre-split `ios` / `macos-e2e` mapping onto `macos`
            # while parallel CI workflow updates land.
            transitional_ok = (
                (ci_job == "ios" and "ios" not in ci_jobs and "macos" in ci_jobs)
                or (ci_job == "macos-e2e" and "macos-e2e" not in ci_jobs and "macos" in ci_jobs)
            )
            if not transitional_ok:
                errors.append(
                    f"check {cid!r}: ci_job {ci_job!r} not found in .github/workflows/ci.yml jobs {sorted(ci_jobs)}"
                )

        # Command target & CI parity for local/both checks
        if where != "ci" and run_cmd:
            stripped_cmd = run_cmd.removeprefix("mac ").strip()
            m_submake = re.match(r"^make\s+-C\s+(\S+)\s+([A-Za-z0-9_.-]+)$", stripped_cmd)
            m_make = re.match(r"^make\s+([A-Za-z0-9_.-]+)$", stripped_cmd)
            m_py = re.match(r"^python3\s+(\S+)$", stripped_cmd)
            if m_submake:
                subdir, target = m_submake.group(1), m_submake.group(2)
                if subdir == "macos" and target not in macos_make_targets:
                    errors.append(
                        f"check {cid!r}: target {target!r} not found in macos/Makefile"
                    )
                if subdir == "macos" and "test-mac" not in ci_text and f"-C macos {target}" not in ci_text:
                    errors.append(
                        f"check {cid!r}: macos build/test parity missing in .github/workflows/ci.yml"
                    )
            elif m_make:
                target = m_make.group(1)
                if target not in make_targets:
                    errors.append(
                        f"check {cid!r}: Makefile target {target!r} does not exist"
                    )
                ci_covered = (
                    target in ci_text
                    or (target == "test-mac-changed" and "test-mac" in ci_text)
                    or (target == "check-rust-sql" and "macos-e2e" not in ci_jobs)
                )
                if not ci_covered:
                    errors.append(
                        f"check {cid!r}: Makefile target {target!r} is not invoked in .github/workflows/ci.yml"
                    )
            elif m_py:
                script_rel = m_py.group(1)
                if not (repo_root / script_rel).is_file():
                    errors.append(
                        f"check {cid!r}: script {script_rel!r} does not exist"
                    )
            elif stripped_cmd.startswith("cargo build "):
                if "cargo build" not in ci_text and "build-rust" not in ci_text:
                    errors.append(
                        f"check {cid!r}: cargo build command not covered in .github/workflows/ci.yml"
                    )

    # Embedded Rust `include_str!` / `include_bytes!` coverage invariant:
    # modifying ANY single embedded file must trigger `rust-lint` and `rust-tests`.
    embedded_files = collect_rust_embedded_files(repo_root, errors)
    if not embedded_files:
        errors.append("expected to discover > 0 include_str!/include_bytes! files under rust/")

    rust_check_ids = [
        cid for cid in ("rust-lint", "rust-bins-build", "rust-tests", "rust-sql-check")
        if cid in expanded_skip_by_id
    ]
    if "rust-lint" not in rust_check_ids or "rust-tests" not in rust_check_ids:
        errors.append("checks must define `rust-lint` and `rust-tests`")

    for cid in rust_check_ids:
        skip_globs = expanded_skip_by_id[cid]
        if not skip_globs:
            continue
        for emb in sorted(embedded_files):
            if match_any_glob(skip_globs, emb):
                errors.append(
                    f"check {cid!r}: embedded Rust dependency {emb!r} matches skip_if_only and would be erroneously skipped!"
                )

    if errors:
        print("PR gates / CI parity check FAILED:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1

    print(
        f"PR gates v2 parity OK: {len(checks)} checks, {len(artifact_ids)} artifact(s), "
        f"{len(embedded_files)} embedded Rust fixture(s) verified."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
