package runner

import (
	"bytes"
	"context"
	"errors"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
)

const (
	hostWorkspaceMarker          = "host_workspace"
	maxHostGitPointerBytes       = 64 << 10
	maxNestedGitDirDepth         = 8
	maxHostWorkspaceGitScanDepth = 8
	maxHostWorkspaceGitScanDirs  = 4096
	safeHostGitAttributes        = "# Managed by Vesper to neutralize repo-defined diff/filter/merge drivers on the host.\n* !diff !filter !merge\n"
)

// dangerousHostGitConfigRegexp matches repository-local git config keys that can
// trigger arbitrary command execution, config inclusion, credential exfiltration,
// or protocol/proxy abuse when host git tools inspect the workspace.
const dangerousHostGitConfigRegexp = `^(include\.path|includeif\..*\.path|core\.(sshcommand|pager|editor|askpass|gitproxy|alternaterefscommand|attributesfile)|diff\.external|diff\..*\.(command|textconv|external)|filter\..*|merge\..*\.driver|mergetool\..*\.cmd|difftool\..*\.cmd|credential(\..*)?\..*|alias\..*|uploadpack\..*|remote\..*\.(uploadpack|receivepack|proxy)|ssh\..*|https?(\..*)?\.proxy|protocol(\..*)?\.allow|pager\..*|gpg(\..*)?\.(program|defaultkeycommand)|browser\..*\.cmd|man\..*\.cmd|sequence\.editor|interactive\.difffilter|sendemail\.sendmailcmd|web\.browser)$`

var errHostWorkspacesOff = errors.New("runner: RUNNER_HOST_WORKSPACES_DIR is not set")

var _ HostFolders = (*MicroVM)(nil)

func (b *MicroVM) HostWorkspacesDir() string {
	return b.HostWorkspaces
}

func (b *MicroVM) EnsureHostWorkspace(_ context.Context, runID string) (string, error) {
	if b.HostWorkspaces == "" {
		return "", errHostWorkspacesOff
	}
	key, err := safeVMRunKey(runID)
	if err != nil {
		return "", err
	}
	hostDir := filepath.Join(b.HostWorkspaces, key)
	if err := os.MkdirAll(hostDir, 0o755); err != nil {
		return "", err
	}
	runStateDir, err := b.runDir(runID)
	if err != nil {
		return "", err
	}
	if err := os.MkdirAll(runStateDir, 0o755); err != nil {
		return "", err
	}
	if err := os.WriteFile(filepath.Join(runStateDir, hostWorkspaceMarker), []byte(hostDir), 0o644); err != nil {
		return "", err
	}
	b.ensureSafeHostGitConfig(hostDir)
	return hostDir, nil
}

func (b *MicroVM) hostWorkspacePath(runID string) (string, bool) {
	dir, err := b.runDir(runID)
	if err != nil {
		return "", false
	}
	raw, err := os.ReadFile(filepath.Join(dir, hostWorkspaceMarker))
	if err != nil {
		return "", false
	}
	hostDir := strings.TrimSpace(string(raw))
	if hostDir == "" || !filepath.IsAbs(hostDir) {
		return "", false
	}
	return hostDir, true
}

// ensureSafeHostGitConfig neutralizes repository-local git execution settings
// inside shared virtiofs workspaces so opening the folder on macOS cannot run
// guest-planted hooks, fsmonitor, sshCommand, diff/filter/merge drivers,
// credential helpers, [include]/[includeIf] directives, or redirected gitfiles.
// All paths are verified via os.Root + Lstat + EvalSymlinks so guest-created
// symlinks or external gitdir/commondir pointers cannot direct host writes
// outside hostDir.
func (b *MicroVM) ensureSafeHostGitConfig(hostDir string) {
	root, err := os.OpenRoot(hostDir)
	if err != nil {
		return
	}
	defer root.Close()

	realHost, err := filepath.EvalSymlinks(hostDir)
	if err != nil {
		return
	}

	gitBin, gerr := exec.LookPath("git")
	if gerr != nil {
		return
	}
	gitEnv := []string{
		"PATH=" + os.Getenv("PATH"),
		"GIT_CONFIG_NOSYSTEM=1",
		"GIT_CONFIG_GLOBAL=/dev/null",
	}

	visited := map[string]struct{}{}
	var sanitizeGitDir func(relDir, absDir string)
	sanitizeGitDir = func(relDir, absDir string) {
		if _, seen := visited[relDir]; seen {
			return
		}
		visited[relDir] = struct{}{}

		if info, serr := root.Lstat(relDir); serr == nil && info.Mode().Perm()&0o200 == 0 {
			_ = os.Chmod(absDir, info.Mode().Perm()|0o200)
		}

		// Check worktree commondir pointer before sanitizing local config.
		commonRelPath := filepath.Join(relDir, "commondir")
		if ci, cerr := root.Lstat(commonRelPath); cerr == nil {
			if ci.Mode()&os.ModeSymlink != 0 || !ci.Mode().IsRegular() {
				_ = root.Remove(commonRelPath)
			} else if raw, rerr := readRootFileBounded(root, commonRelPath, maxHostGitPointerBytes); rerr != nil {
				_ = root.Remove(commonRelPath)
			} else {
				commonTarget := strings.TrimSpace(firstLine(string(raw)))
				if cRel, cAbs, ok := resolveSafeInRoot(root, realHost, relDir, commonTarget); ok {
					sanitizeGitDir(cRel, cAbs)
				} else {
					_ = root.Remove(commonRelPath)
				}
			}
		}

		sanitizeHostGitConfigFile(root, gitBin, gitEnv, relDir, absDir, "config", true)
		sanitizeHostGitConfigFile(root, gitBin, gitEnv, relDir, absDir, "config.worktree", false)
		sanitizeHostGitInfoAttributes(root, relDir, absDir)

		sanitizeNestedGitDirs(root, realHost, filepath.Join(relDir, "modules"), 0, sanitizeGitDir)
		sanitizeNestedGitDirs(root, realHost, filepath.Join(relDir, "worktrees"), 0, sanitizeGitDir)
	}

	sanitizeDotGitEntry := func(dotGitRel string) {
		gitInfo, err := root.Lstat(dotGitRel)
		if err != nil {
			return
		}
		switch {
		case gitInfo.Mode()&os.ModeSymlink != 0:
			// Never follow or modify the symlink target; remove the symlink inside
			// hostDir so host git cannot follow it to an attacker-controlled dir.
			_ = root.Remove(dotGitRel)
		case gitInfo.IsDir():
			expectedAbs := filepath.Join(realHost, dotGitRel)
			realGit, rerr := filepath.EvalSymlinks(expectedAbs)
			if rerr != nil || realGit != expectedAbs {
				return
			}
			sanitizeGitDir(dotGitRel, realGit)
		case gitInfo.Mode().IsRegular():
			raw, rerr := readRootFileBounded(root, dotGitRel, maxHostGitPointerBytes)
			if rerr != nil {
				_ = root.Remove(dotGitRel)
				return
			}
			line := firstLine(string(raw))
			if !strings.HasPrefix(line, "gitdir:") {
				return
			}
			target := strings.TrimSpace(strings.TrimPrefix(line, "gitdir:"))
			parentRel := filepath.Dir(dotGitRel)
			relGitDir, absGitDir, ok := resolveSafeInRoot(root, realHost, parentRel, target)
			if !ok {
				// External, symlinked, or invalid gitdir pointer: never touch the
				// target, and remove the .git pointer inside hostDir.
				_ = root.Remove(dotGitRel)
				return
			}
			sanitizeGitDir(relGitDir, absGitDir)
		default:
			_ = root.Remove(dotGitRel)
		}
	}

	// Walk the shared workspace (bounded by depth and directory count, never
	// following symlinks) so both the top-level .git and any guest-created
	// nested repositories or .git pointer files in subdirectories are sanitized.
	scanned := 0
	walkHostWorkspaceForGit(root, ".", 0, &scanned, sanitizeDotGitEntry)
}

func walkHostWorkspaceForGit(root *os.Root, relDir string, depth int, scanned *int, onDotGit func(dotGitRel string)) {
	if depth > maxHostWorkspaceGitScanDepth || *scanned >= maxHostWorkspaceGitScanDirs {
		return
	}
	*scanned++
	dir, err := root.Open(relDir)
	if err != nil {
		return
	}
	entries, rerr := dir.ReadDir(-1)
	_ = dir.Close()
	if rerr != nil {
		return
	}
	var subdirs []string
	for _, entry := range entries {
		name := entry.Name()
		childRel := name
		if relDir != "." {
			childRel = filepath.Join(relDir, name)
		}
		if name == ".git" {
			onDotGit(childRel)
			continue
		}
		if entry.Type()&os.ModeSymlink != 0 || !entry.IsDir() {
			continue
		}
		subdirs = append(subdirs, childRel)
	}
	for _, sub := range subdirs {
		if *scanned >= maxHostWorkspaceGitScanDirs {
			return
		}
		walkHostWorkspaceForGit(root, sub, depth+1, scanned, onDotGit)
	}
}

func sanitizeHostGitConfigFile(root *os.Root, gitBin string, gitEnv []string, relDir, absDir, cfgName string, createIfMissing bool) {
	relCfg := filepath.Join(relDir, cfgName)
	cfgPath := filepath.Join(absDir, cfgName)

	cfgInfo, err := root.Lstat(relCfg)
	if err != nil {
		if !errors.Is(err, os.ErrNotExist) || !createIfMissing {
			return
		}
	} else if cfgInfo.Mode()&os.ModeSymlink != 0 || !cfgInfo.Mode().IsRegular() {
		// Never modify a symlink target; remove the symlink inside hostDir.
		_ = root.Remove(relCfg)
		if !createIfMissing {
			return
		}
	} else {
		realCfg, cerr := filepath.EvalSymlinks(cfgPath)
		if cerr != nil || realCfg != cfgPath {
			return
		}
		if cfgInfo.Mode().Perm()&0o200 == 0 {
			_ = os.Chmod(cfgPath, cfgInfo.Mode().Perm()|0o200)
		}
	}

	runGitConfig := func(args ...string) ([]byte, error) {
		full := append([]string{"config", "--file", cfgPath, "--no-includes"}, args...)
		cmd := exec.Command(gitBin, full...)
		cmd.Env = gitEnv
		return cmd.Output()
	}

	if out, gerr := runGitConfig("--name-only", "-z", "--get-regexp", dangerousHostGitConfigRegexp); gerr == nil {
		seen := map[string]struct{}{}
		for _, rawKey := range bytes.Split(out, []byte{0}) {
			key := strings.TrimSpace(string(rawKey))
			if key == "" {
				continue
			}
			if _, ok := seen[key]; ok {
				continue
			}
			seen[key] = struct{}{}
			_, _ = runGitConfig("--unset-all", key)
		}
	}

	_, _ = runGitConfig("--replace-all", "core.hooksPath", "/dev/null")
	_, _ = runGitConfig("--replace-all", "core.fsmonitor", "false")
}

// sanitizeHostGitInfoAttributes overwrites <gitdir>/info/attributes with
// highest-precedence attribute resets (* !diff !filter !merge) so neither
// .gitattributes (at repo root or any subdirectory) nor guest-planted
// info/attributes can invoke diff, filter, or merge drivers on the host.
func sanitizeHostGitInfoAttributes(root *os.Root, relDir, absDir string) {
	relInfo := filepath.Join(relDir, "info")
	infoStat, err := root.Lstat(relInfo)
	switch {
	case errors.Is(err, os.ErrNotExist):
		if root.Mkdir(relInfo, 0o755) != nil {
			return
		}
	case err != nil:
		return
	case infoStat.Mode()&os.ModeSymlink != 0 || !infoStat.IsDir():
		_ = root.Remove(relInfo)
		if root.Mkdir(relInfo, 0o755) != nil {
			return
		}
	case infoStat.Mode().Perm()&0o200 == 0:
		_ = os.Chmod(filepath.Join(absDir, "info"), infoStat.Mode().Perm()|0o200)
	}

	relAttrs := filepath.Join(relInfo, "attributes")
	if attrStat, aerr := root.Lstat(relAttrs); aerr == nil {
		if attrStat.Mode()&os.ModeSymlink != 0 || !attrStat.Mode().IsRegular() || attrStat.Mode().Perm()&0o200 == 0 {
			_ = root.Remove(relAttrs)
		}
	}

	f, ferr := root.OpenFile(relAttrs, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0o644)
	if ferr != nil {
		return
	}
	_, _ = f.WriteString(safeHostGitAttributes)
	_ = f.Close()
}

func sanitizeNestedGitDirs(root *os.Root, realHost, relBase string, depth int, sanitize func(relDir, absDir string)) {
	if depth > maxNestedGitDirDepth {
		return
	}
	st, err := root.Lstat(relBase)
	if err != nil || st.Mode()&os.ModeSymlink != 0 || !st.IsDir() {
		return
	}
	dir, err := root.Open(relBase)
	if err != nil {
		return
	}
	entries, rerr := dir.ReadDir(-1)
	_ = dir.Close()
	if rerr != nil {
		return
	}
	for _, entry := range entries {
		if entry.Type()&os.ModeSymlink != 0 || !entry.IsDir() {
			continue
		}
		childRel := filepath.Join(relBase, entry.Name())
		if _, herr := root.Lstat(filepath.Join(childRel, "HEAD")); herr == nil {
			if cRel, cAbs, ok := resolveSafeInRoot(root, realHost, ".", childRel); ok {
				sanitize(cRel, cAbs)
			}
			continue
		}
		if _, cerr := root.Lstat(filepath.Join(childRel, "config")); cerr == nil {
			if cRel, cAbs, ok := resolveSafeInRoot(root, realHost, ".", childRel); ok {
				sanitize(cRel, cAbs)
			}
			continue
		}
		sanitizeNestedGitDirs(root, realHost, childRel, depth+1, sanitize)
	}
}

func resolveSafeInRoot(root *os.Root, realHost, baseRel, target string) (string, string, bool) {
	target = strings.TrimSpace(target)
	if target == "" {
		return "", "", false
	}

	var rel string
	if filepath.IsAbs(target) {
		realTarget, err := filepath.EvalSymlinks(target)
		if err != nil {
			return "", "", false
		}
		r, err := filepath.Rel(realHost, realTarget)
		if err != nil || r == ".." || strings.HasPrefix(r, ".."+string(filepath.Separator)) || filepath.IsAbs(r) {
			return "", "", false
		}
		rel = filepath.Clean(r)
	} else {
		rel = filepath.Clean(filepath.Join(baseRel, target))
		if rel == ".." || strings.HasPrefix(rel, ".."+string(filepath.Separator)) || filepath.IsAbs(rel) {
			return "", "", false
		}
	}

	if rel != "." {
		cur := ""
		var lastInfo os.FileInfo
		for _, part := range strings.Split(rel, string(filepath.Separator)) {
			if part == "" || part == "." {
				continue
			}
			if cur == "" {
				cur = part
			} else {
				cur = filepath.Join(cur, part)
			}
			st, err := root.Lstat(cur)
			if err != nil || st.Mode()&os.ModeSymlink != 0 {
				return "", "", false
			}
			lastInfo = st
		}
		if lastInfo == nil || !lastInfo.IsDir() {
			return "", "", false
		}
	}

	absDir := realHost
	if rel != "." {
		absDir = filepath.Join(realHost, rel)
	}
	realDir, err := filepath.EvalSymlinks(absDir)
	if err != nil || realDir != absDir {
		return "", "", false
	}
	return rel, absDir, true
}

func readRootFileBounded(root *os.Root, rel string, maxBytes int64) ([]byte, error) {
	f, err := root.Open(rel)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	data, err := io.ReadAll(io.LimitReader(f, maxBytes+1))
	if err != nil {
		return nil, err
	}
	if int64(len(data)) > maxBytes {
		return nil, errors.New("git pointer file exceeds size limit")
	}
	return data, nil
}

func firstLine(s string) string {
	if i := strings.IndexByte(s, '\n'); i >= 0 {
		s = s[:i]
	}
	return strings.TrimSuffix(s, "\r")
}
