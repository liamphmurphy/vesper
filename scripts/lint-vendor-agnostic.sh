#!/usr/bin/env bash
# Diff-scoped vendor-agnostic tooling gate, shared by `make lint-vendor-agnostic`,
# `.vesper/gates.yaml`, and `.github/workflows/ci.yml`.
#
# Enforces that newly added Vesper tooling and feature code is implemented
# vendor-agnostically and does not rely on a single vendor harness
# (claude-code, codex, antigravity). Existing unmodified code is not scanned.
#
# Usage:
#   scripts/lint-vendor-agnostic.sh [--diff-file PATH] [--repo-root PATH]
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"

exec python3 - "$repo_root" "$@" <<'PY'
import fnmatch, os, re, subprocess, sys
from pathlib import Path

ADAPTER_PLUMBING_RUST = [
    "**/*_test.rs", "**/*_tests.rs", "**/tests.rs", "**/tests/**",
    "rust/crates/vesper-harness/**", "rust/crates/vesper-runner/src/chatmodels/**",
    "rust/crates/vesper-runner/src/usage/**", "rust/crates/vesper-runner/src/engine/prepare.rs",
    "rust/crates/vesper-runner/src/engine/signin.rs", "rust/crates/vesper-runner/src/engine/sandbox_shared.rs",
    "rust/crates/vesper-runner/src/engine/microvm_utility.rs", "rust/crates/vesper-runner/src/engine/auth_sync.rs",
    "rust/bins/vesper/src/harness_creds.rs",
]

LINE_RULES = [
    (
        "no-vendor-harness-gate-in-swift",
        ["macos/Sources/**/*.swift", "ios/**/*.swift"],
        [
            "macos/Sources/Vesper/Rail/HarnessCharacterView.swift",
            "ios/VesperCompanion/HarnessCharacterView.swift",
            "macos/Sources/VesperCore/Native/CompanionActivityLogic.swift",
            "macos/Sources/VesperCore/Native/OnboardingLogic.swift",
            "macos/Sources/VesperCore/Settings/SettingsHelpers.swift",
            "macos/Sources/VesperCore/Settings/SubagentTierRulesLogic.swift",
            "macos/Sources/VesperCore/API/EvalsAPI.swift",
        ],
        re.compile(r'((?:==|!=|case\s+)\s*(?:\.(?:claudeCode|codex|antigravity)\b|"(?:claude-code|codex|antigravity)")|API\.Harness\.(?:claudeCode|codex|antigravity)\b)'),
        True,
        "Do not gate Vesper UI features on a specific vendor harness (.claudeCode, .codex, .antigravity)",
    ),
    (
        "no-vendor-harness-branch-in-vesper-tooling-rust",
        ["rust/crates/**/*.rs", "rust/bins/**/*.rs"],
        ADAPTER_PLUMBING_RUST + [
            "rust/crates/vesper-db/src/seed.rs",
            "rust/crates/vesper-runner/src/engine/model_listings.rs",
            "rust/crates/vesper-runner/src/engine/usage_checks.rs",
            "rust/bins/fake-harness/**",
        ],
        re.compile(r'(\bHARNESS_(?:CLAUDE_CODE|CODEX|ANTIGRAVITY)\b|(?:==|!=|=>|\|)\s*"(?:claude-code|codex|antigravity)")'),
        True,
        "Do not branch on or hardcode a vendor harness (claude-code, codex, antigravity) in Rust Vesper tooling/feature code",
    ),
    (
        "no-vendor-native-tool-reliance-rust",
        ["rust/crates/**/*.rs", "rust/crates/**/*.md", "rust/bins/**/*.rs"],
        ADAPTER_PLUMBING_RUST + [
            "rust/crates/vesper-runner/src/runs/toolpolicy.rs",
            "rust/crates/vesper-mcp/src/transport.rs",
            "rust/bins/fake-harness/**",
        ],
        re.compile(r'(\b(?:TodoWrite|ToolSearch|TaskCreate|TaskUpdate|TaskList|TaskGet|update_plan|invoke_subagent|define_subagent|manage_subagents|update_steps|ask_question)\b|mcp_(?:lazyagents|vesper)_|anthropic/alwaysLoad|\.claude/(?:skills|settings)|\.codex/|\.gemini/(?:antigravity|config)|\b(?:CLAUDE_CODE_[A-Z0-9_]+|CODEX_HOME|ANTIGRAVITY_[A-Z0-9_]+)\b)'),
        True,
        "Do not rely on vendor-specific built-in harness tools, private config dirs, or vendor env vars in Rust Vesper tooling/instructions",
    ),
    (
        "no-single-harness-capability-coupling-rust",
        ["rust/crates/**/*.rs", "rust/bins/**/*.rs"],
        [
            "**/*_test.rs", "**/*_tests.rs", "**/tests.rs", "**/tests/**",
            "rust/crates/vesper-harness/src/agentdef/**",
        ],
        re.compile(r'\b(?:chat_inline_image_gen|collects_generated_images|native_plan_harnesses)\b'),
        True,
        "Do not gate new Rust Vesper tooling or features on legacy single/partial-harness capabilities",
    ),
]

RE_HUNK = re.compile(r'^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@')


def match_segs(p, r):
    if not p:
        return not r
    if p[0] == "**":
        return any(match_segs(p[1:], r[i:]) for i in range(len(r) + 1))
    return bool(r) and fnmatch.fnmatchcase(r[0], p[0]) and match_segs(p[1:], r[1:])


def match_any(patterns, rel):
    rel_segs = rel.strip().lstrip("./").split("/")
    return any(match_segs(pat.strip().lstrip("./").split("/"), rel_segs) for pat in patterns)


def strip_comment(line):
    s = line.lstrip()
    if s.startswith(("//", "/*", "*")):
        return ""
    q, esc = None, False
    for i, ch in enumerate(line):
        if q:
            if q == "`":
                if ch == "`":
                    q = None
            elif esc:
                esc = False
            elif ch == "\\":
                esc = True
            elif ch == q:
                q = None
            continue
        if ch in ('"', "'", "`"):
            q = ch
        elif ch == "/" and i + 1 < len(line) and line[i + 1] == "/":
            return line[:i]
    return line


def parse_diff(raw):
    added, cur, ln = {}, None, 0
    for line in raw.splitlines():
        if line.startswith("diff --git "):
            parts = line.split()
            cur = parts[3][2:] if len(parts) >= 4 and parts[3].startswith("b/") else None
            ln = 0
        elif line.startswith("rename to "):
            cur = line[10:].strip()
        elif line.startswith("+++ b/"):
            cur = line[6:].strip()
        elif line.startswith("+++ /dev/null"):
            cur, ln = None, 0
        elif (m := RE_HUNK.match(line)):
            ln = int(m.group(1))
        elif cur and ln > 0:
            if line.startswith("+") and not line.startswith("+++"):
                added.setdefault(cur, []).append((ln, line[1:]))
                ln += 1
            elif line.startswith(" "):
                ln += 1
    return added


def git(root, *args):
    return subprocess.run(["git", *args], cwd=root, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, check=False)


def valid_sha(root, rev):
    if not rev or set(rev) == {"0"}:
        return ""
    p = git(root, "rev-parse", "--verify", "-q", f"{rev}^{{commit}}")
    return p.stdout.strip() if p.returncode == 0 else ""


def collect_git_diff(root):
    base = valid_sha(root, os.environ.get("VESPER_BASE_SHA", "").strip()) or valid_sha(root, os.environ.get("GITHUB_BASE_SHA", "").strip())
    head = valid_sha(root, os.environ.get("VESPER_HEAD_SHA", "").strip()) or valid_sha(root, os.environ.get("GITHUB_HEAD_SHA", "").strip())
    cur_head = valid_sha(root, "HEAD")
    if not base:
        for ref in ("origin/HEAD", "origin/main", "main"):
            p = git(root, "merge-base", "HEAD", ref)
            if p.returncode == 0 and p.stdout.strip():
                base = p.stdout.strip()
                break
    if not base:
        base = valid_sha(root, "HEAD~1")

    diff_flags = ("diff", "--unified=0", "--no-ext-diff", "--no-textconv", "--src-prefix=a/", "--dst-prefix=b/")
    if base and head and cur_head and head != cur_head:
        return parse_diff(git(root, *diff_flags, base, head, "--").stdout)

    chunks = [git(root, *diff_flags, base, "--").stdout] if base else [
        git(root, *diff_flags, "--cached", "--").stdout,
        git(root, *diff_flags, "--").stdout,
    ]
    added = parse_diff("\n".join(chunks))
    for rel in git(root, "ls-files", "--others", "--exclude-standard").stdout.splitlines():
        rel = rel.strip()
        full = Path(root) / rel
        if not rel or rel in added or not full.is_file():
            continue
        try:
            added[rel] = [(i + 1, l) for i, l in enumerate(full.read_text(encoding="utf-8").splitlines())]
        except (OSError, UnicodeDecodeError):
            pass
    return added


def check_diff(added):
    violations = []
    for rel, lines in sorted(added.items()):
        if not lines:
            continue
        is_code = rel.endswith((".swift", ".rs"))
        for rule_id, inc, exc, pat, strip_c, msg in LINE_RULES:
            if not match_any(inc, rel) or match_any(exc, rel):
                continue
            for ln, raw in lines:
                target = strip_comment(raw) if (strip_c and is_code) else raw
                if target.strip() and pat.search(target):
                    violations.append(f"{rel}:{ln} [{rule_id}]: {msg} — `{raw.strip()[:100]}`")
                    break
    return violations


def main():
    root, args, diff_file = sys.argv[1], sys.argv[2:], None
    i = 0
    while i < len(args):
        if args[i] == "--diff-file" and i + 1 < len(args):
            diff_file, i = args[i + 1], i + 2
        elif args[i] == "--repo-root" and i + 1 < len(args):
            root, i = args[i + 1], i + 2
        else:
            print("Usage: scripts/lint-vendor-agnostic.sh [--diff-file PATH] [--repo-root PATH]", file=sys.stderr)
            return 2
    added = parse_diff(sys.stdin.read() if diff_file == "-" else Path(diff_file).read_text(encoding="utf-8")) if diff_file is not None else collect_git_diff(root)
    violations = check_diff(added)
    if violations:
        print("Vendor-agnostic tooling gate failed:", file=sys.stderr)
        for v in violations:
            print(f"  - {v}", file=sys.stderr)
        print("\nVesper tooling and features must work vendor-agnostically across all harnesses (implement via Vesper MCP tools, runner services, or all-harness capabilities).", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
PY
