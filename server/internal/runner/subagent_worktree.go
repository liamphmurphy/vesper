package runner

import (
	"context"
	"fmt"
	"path"
	"strconv"
	"strings"
	"time"

	"github.com/google/uuid"
)

const (
	subagentWorktreesRelDir        = ".vesper-run/subagent-worktrees"
	maxSubagentDiffPatchBytes      = 64 * 1024
	subagentWorktreePrepTimeout    = 30 * time.Second
	subagentWorktreeSynthTimeout   = 30 * time.Second
	subagentWorktreeCleanupTimeout = 15 * time.Second
)

type subagentWorktree struct {
	used    bool
	relDir  string // path relative to workspace root
	subPath string // path relative to parentDir
	baseSHA string
	cleanup func()
}

type subagentSynthResult struct {
	MergeStatus   string // "clean", "applied", "conflict"
	FilesChanged  int32
	LinesAdded    int32
	LinesRemoved  int32
	ConflictFiles []string
	DiffPatch     string
}

// prepareSubagentWorktree creates an ephemeral detached git worktree under
// .vesper-run/subagent-worktrees/<jobID> carrying any uncommitted tracked edits
// from parentDir and recording a detached baseline commit. If parentDir is not
// a git worktree (or has no HEAD commit yet), it returns used=false so the
// helper runs normally in parentDir.
func (r *Runner) prepareSubagentWorktree(ctx context.Context, ws, parentDir string, jobID uuid.UUID, env map[string]string) (subagentWorktree, error) {
	unlock := r.wtLock(ws)
	defer unlock()

	subPath := path.Join(subagentWorktreesRelDir, jobID.String())
	relDir := subPath
	if parentDir != "" {
		relDir = path.Join(parentDir, subPath)
	}
	qSub := shellQuote(subPath)
	qPatch := shellQuote(path.Join(subagentWorktreesRelDir, ".base-"+jobID.String()+".patch"))

	script := `set -eu
if ! git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  echo "NOT_GIT"
  exit 0
fi
if ! git rev-parse -q --verify HEAD >/dev/null 2>&1; then
  echo "NO_HEAD"
  exit 0
fi
gdir=$(git rev-parse --git-common-dir)
mkdir -p "$gdir/info"
if [ ! -f "$gdir/info/exclude" ] || ! grep -qxF '.vesper-run/' "$gdir/info/exclude"; then
  printf '\n.vesper-run/\n' >> "$gdir/info/exclude"
fi
if ! grep -qxF '.lazyagents/' "$gdir/info/exclude"; then
  printf '.lazyagents/\n' >> "$gdir/info/exclude"
fi
mkdir -p ` + shellQuote(subagentWorktreesRelDir) + `
git worktree prune >/dev/null 2>&1 || true
rm -rf ` + qSub + `
git worktree add --detach -q ` + qSub + ` HEAD
parent_abs=$(pwd)
patch_file="$parent_abs/"` + qPatch + `
trap 'rm -f "$patch_file"' EXIT
git diff HEAD --binary > "$patch_file"
cd ` + qSub + `
if [ -s "$patch_file" ]; then
  git apply --whitespace=nowarn "$patch_file"
fi
git -c user.name=Vesper -c user.email=vesper@local add -A
git -c user.name=Vesper -c user.email=vesper@local reset -q -- .vesper-run .lazyagents 2>/dev/null || true
git -c user.name=Vesper -c user.email=vesper@local commit -q --allow-empty -m 'vesper-subagent-base'
echo "BASE_SHA $(git rev-parse HEAD)"
`

	pctx, cancel := context.WithTimeout(ctx, subagentWorktreePrepTimeout)
	defer cancel()
	out, code, err := r.execIn(pctx, ws, parentDir, "lazyagents-subwt-prep-"+jobID.String(), script, env)
	if err != nil {
		return subagentWorktree{}, fmt.Errorf("prepare subagent worktree: %w", err)
	}
	if code != 0 {
		return subagentWorktree{}, fmt.Errorf("prepare subagent worktree (exit %d): %s", code, lastLines(strings.TrimSpace(out), 8))
	}

	var baseSHA string
	for _, line := range strings.Split(out, "\n") {
		trimmed := strings.TrimSpace(line)
		if trimmed == "NOT_GIT" || trimmed == "NO_HEAD" {
			return subagentWorktree{used: false}, nil
		}
		if sha, ok := strings.CutPrefix(trimmed, "BASE_SHA "); ok {
			baseSHA = strings.TrimSpace(sha)
		}
	}
	if baseSHA == "" {
		return subagentWorktree{}, fmt.Errorf("prepare subagent worktree: missing baseline commit SHA")
	}

	cleanup := func() {
		cUnlock := r.wtLock(ws)
		defer cUnlock()
		cctx, ccancel := context.WithTimeout(context.Background(), subagentWorktreeCleanupTimeout)
		defer ccancel()
		cScript := "git worktree remove --force " + qSub + " >/dev/null 2>&1 || true\n" +
			"rm -rf " + qSub + "\n" +
			"git worktree prune >/dev/null 2>&1 || true\n"
		if _, _, cerr := r.execIn(cctx, ws, parentDir, "lazyagents-subwt-clean-"+jobID.String(), cScript, env); cerr != nil {
			r.Log.Debug("cleanup subagent worktree", "job", jobID, "err", cerr)
		}
	}

	return subagentWorktree{
		used:    true,
		relDir:  relDir,
		subPath: subPath,
		baseSHA: baseSHA,
		cleanup: cleanup,
	}, nil
}

// synthesizeSubagentWorktree computes the helper's net diff against baseSHA in
// its ephemeral worktree and applies it back into parentDir. Clean direct
// patches apply via `git apply`; overlapping-file changes fall back to 3-way
// merge (`git apply --3way`). If a 3-way merge has conflicting hunks, parentDir
// and its index are restored verbatim (preserving any sibling helper's edits)
// and the conflict file list plus clipped unified diff are returned.
func (r *Runner) synthesizeSubagentWorktree(ctx context.Context, ws, parentDir, subPath, baseSHA string, jobID uuid.UUID, env map[string]string) (subagentSynthResult, error) {
	unlock := r.wtLock(ws)
	defer unlock()

	qSub := shellQuote(subPath)
	qBase := shellQuote(baseSHA)
	idStr := jobID.String()
	qPrefix := shellQuote(path.Join(subagentWorktreesRelDir, ".synth-"+idStr))

	script := `set -eu
parent_abs=$(pwd)
prefix="$parent_abs/"` + qPrefix + `
patch_file="${prefix}.patch"
text_patch="${prefix}.diff"
numstat_file="${prefix}.numstat"
files_file="${prefix}.files"
bak_dir="${prefix}.bak"
trap 'rm -rf "$patch_file" "$text_patch" "$numstat_file" "$files_file" "$bak_dir"' EXIT

(
  cd ` + qSub + `
  git add -A
  git reset -q -- .vesper-run .lazyagents 2>/dev/null || true
  git -c core.quotepath=false diff --cached --numstat ` + qBase + ` > "$numstat_file"
  git -c core.quotepath=false diff --cached --name-only ` + qBase + ` > "$files_file"
  git diff --cached --binary ` + qBase + ` > "$patch_file"
  git diff --cached ` + qBase + ` > "$text_patch"
)

echo "===NUMSTAT==="
cat "$numstat_file"
echo "===END_NUMSTAT==="

if [ ! -s "$patch_file" ]; then
  echo "===STATUS==="
  echo "clean"
  exit 0
fi

if git apply --check --whitespace=nowarn "$patch_file" >/dev/null 2>&1; then
  git apply --whitespace=nowarn "$patch_file"
  echo "===STATUS==="
  echo "applied"
  exit 0
fi

# Backup parent git index and touched working-tree files before attempting 3-way merge
# so a conflict restores parentDir cleanly without dropping sibling helpers' edits.
mkdir -p "$bak_dir/files"
git_dir=$(git rev-parse --git-dir)
had_index=0
if [ -f "$git_dir/index" ]; then
  cp -p "$git_dir/index" "$bak_dir/index.bak"
  had_index=1
fi
: > "$bak_dir/new_files"
while IFS= read -r f; do
  [ -z "$f" ] && continue
  if [ -e "$f" ] || [ -L "$f" ]; then
    mkdir -p "$bak_dir/files/$(dirname "$f")"
    cp -a "$f" "$bak_dir/files/$f"
  else
    printf '%s\n' "$f" >> "$bak_dir/new_files"
  fi
done < "$files_file"

restore_index() {
  if [ "$had_index" -eq 1 ]; then
    cp -p "$bak_dir/index.bak" "$git_dir/index"
  else
    rm -f "$git_dir/index"
  fi
}

if git apply --3way --whitespace=nowarn "$patch_file" >/dev/null 2>&1; then
  restore_index
  echo "===STATUS==="
  echo "applied"
  exit 0
fi

conflicts=$(git -c core.quotepath=false diff --name-only --diff-filter=U 2>/dev/null || true)
restore_index
while IFS= read -r f; do
  [ -z "$f" ] && continue
  if [ -e "$bak_dir/files/$f" ] || [ -L "$bak_dir/files/$f" ]; then
    mkdir -p "$(dirname "$f")"
    cp -a "$bak_dir/files/$f" "$f"
  fi
done < "$files_file"
while IFS= read -r f; do
  [ -z "$f" ] && continue
  rm -rf "$f"
done < "$bak_dir/new_files"

echo "===STATUS==="
echo "conflict"
echo "===CONFLICTS==="
printf '%s\n' "$conflicts"
echo "===END_CONFLICTS==="
echo "===DIFF==="
head -c ` + strconv.Itoa(maxSubagentDiffPatchBytes) + ` "$text_patch"
echo ""
echo "===END_DIFF==="
`

	sctx, cancel := context.WithTimeout(ctx, subagentWorktreeSynthTimeout)
	defer cancel()
	out, code, err := r.execIn(sctx, ws, parentDir, "lazyagents-subwt-synth-"+idStr, script, env)
	if err != nil {
		return subagentSynthResult{}, fmt.Errorf("synthesize subagent worktree: %w", err)
	}
	if code != 0 {
		return subagentSynthResult{}, fmt.Errorf("synthesize subagent worktree (exit %d): %s", code, lastLines(strings.TrimSpace(out), 8))
	}

	return parseSubagentSynthOutput(out), nil
}

func parseSubagentSynthOutput(out string) subagentSynthResult {
	var res subagentSynthResult

	numstatBlock := extractDelimited(out, "===NUMSTAT===", "===END_NUMSTAT===")
	var touchedFiles []string
	for _, line := range strings.Split(numstatBlock, "\n") {
		line = strings.TrimSpace(line)
		if line == "" {
			continue
		}
		parts := strings.SplitN(line, "\t", 3)
		if len(parts) < 3 {
			continue
		}
		res.FilesChanged++
		if added, err := strconv.Atoi(parts[0]); err == nil {
			res.LinesAdded += int32(added)
		}
		if removed, err := strconv.Atoi(parts[1]); err == nil {
			res.LinesRemoved += int32(removed)
		}
		if p := strings.TrimSpace(parts[2]); p != "" {
			touchedFiles = append(touchedFiles, p)
		}
	}

	if idx := strings.Index(out, "===STATUS===\n"); idx >= 0 {
		rest := out[idx+len("===STATUS===\n"):]
		if nl := strings.IndexByte(rest, '\n'); nl >= 0 {
			res.MergeStatus = strings.TrimSpace(rest[:nl])
		} else {
			res.MergeStatus = strings.TrimSpace(rest)
		}
	}
	if res.MergeStatus == "" {
		if res.FilesChanged == 0 {
			res.MergeStatus = "clean"
		} else {
			res.MergeStatus = "applied"
		}
	}

	if res.MergeStatus == "conflict" {
		conflictsBlock := extractDelimited(out, "===CONFLICTS===", "===END_CONFLICTS===")
		for _, line := range strings.Split(conflictsBlock, "\n") {
			if f := strings.TrimSpace(line); f != "" {
				res.ConflictFiles = append(res.ConflictFiles, f)
			}
		}
		if len(res.ConflictFiles) == 0 && len(touchedFiles) > 0 {
			res.ConflictFiles = touchedFiles
		}
		diffBlock := extractDelimited(out, "===DIFF===", "===END_DIFF===")
		res.DiffPatch = strings.TrimRight(diffBlock, "\n")
	}

	return res
}

func extractDelimited(s, startMarker, endMarker string) string {
	start := strings.Index(s, startMarker+"\n")
	if start < 0 {
		return ""
	}
	body := s[start+len(startMarker)+1:]
	end := strings.Index(body, endMarker)
	if end < 0 {
		return body
	}
	return body[:end]
}
