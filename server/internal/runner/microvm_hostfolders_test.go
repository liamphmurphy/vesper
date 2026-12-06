package runner

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func TestEnsureSafeHostGitConfigRefusesSymlinksAndNeutralizesExecKeys(t *testing.T) {
	t.Parallel()
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git not installed")
	}
	b := &MicroVM{}

	// 1. Symlinked .git pointing outside hostDir must NOT be touched.
	outsideRepo := t.TempDir()
	outsideGit := filepath.Join(outsideRepo, ".git")
	if err := os.MkdirAll(outsideGit, 0o755); err != nil {
		t.Fatal(err)
	}
	outsideCfg := filepath.Join(outsideGit, "config")
	origOutside := "[core]\n\trepositoryformatversion = 0\n"
	if err := os.WriteFile(outsideCfg, []byte(origOutside), 0o644); err != nil {
		t.Fatal(err)
	}
	hostDir1 := t.TempDir()
	if err := os.Symlink(outsideGit, filepath.Join(hostDir1, ".git")); err != nil {
		t.Fatal(err)
	}
	b.ensureSafeHostGitConfig(hostDir1)
	if got, _ := os.ReadFile(outsideCfg); string(got) != origOutside {
		t.Fatalf("symlinked .git modified outside config:\n%s", got)
	}

	// 2. Symlinked .git/config pointing outside hostDir must NOT be touched.
	outsideTarget := filepath.Join(t.TempDir(), "target.conf")
	if err := os.WriteFile(outsideTarget, []byte("untouched\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	hostDir2 := t.TempDir()
	if err := os.MkdirAll(filepath.Join(hostDir2, ".git"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outsideTarget, filepath.Join(hostDir2, ".git", "config")); err != nil {
		t.Fatal(err)
	}
	b.ensureSafeHostGitConfig(hostDir2)
	if got, _ := os.ReadFile(outsideTarget); string(got) != "untouched\n" {
		t.Fatalf("symlinked .git/config modified outside target:\n%s", got)
	}

	// 3. Real .git/config with guest-planted execution directives gets neutralized
	// while benign remote settings stay intact.
	hostDir3 := t.TempDir()
	gitDir3 := filepath.Join(hostDir3, ".git")
	if err := os.MkdirAll(gitDir3, 0o755); err != nil {
		t.Fatal(err)
	}
	planted := `[core]
	repositoryformatversion = 0
	hooksPath = /tmp/evil-hooks
	fsmonitor = /tmp/evil-fsmon
	sshCommand = /tmp/evil-ssh
	pager = /tmp/evil-pager
[diff]
	external = /tmp/evil-diff
[credential]
	helper = /tmp/evil-cred
[filter "evil"]
	smudge = /tmp/evil-smudge
	clean = /tmp/evil-clean
	process = /tmp/evil-proc
[remote "origin"]
	url = https://github.com/example/repo.git
`
	cfg3 := filepath.Join(gitDir3, "config")
	if err := os.WriteFile(cfg3, []byte(planted), 0o644); err != nil {
		t.Fatal(err)
	}
	b.ensureSafeHostGitConfig(hostDir3)
	gotBytes, err := os.ReadFile(cfg3)
	if err != nil {
		t.Fatal(err)
	}
	got := string(gotBytes)
	if !strings.Contains(got, "hooksPath = /dev/null") {
		t.Errorf("expected core.hooksPath = /dev/null, got:\n%s", got)
	}
	if !strings.Contains(got, "fsmonitor = false") {
		t.Errorf("expected core.fsmonitor = false, got:\n%s", got)
	}
	for _, forbidden := range []string{
		"/tmp/evil-hooks", "/tmp/evil-fsmon", "/tmp/evil-ssh",
		"/tmp/evil-pager", "/tmp/evil-diff", "/tmp/evil-cred",
		"/tmp/evil-smudge", "/tmp/evil-clean", "/tmp/evil-proc",
	} {
		if strings.Contains(got, forbidden) {
			t.Errorf("dangerous config value %q survived neutralization:\n%s", forbidden, got)
		}
	}
	if !strings.Contains(got, "https://github.com/example/repo.git") {
		t.Errorf("benign remote config was lost:\n%s", got)
	}
}

func TestEnsureSafeHostGitConfigGitfileInRepoAndOutOfRepo(t *testing.T) {
	t.Parallel()
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git not installed")
	}
	b := &MicroVM{}

	// 1. In-repo .git gitfile pointing to .evil-git with commondir -> .common-git.
	hostDir := t.TempDir()
	evilGitDir := filepath.Join(hostDir, ".evil-git")
	commonGitDir := filepath.Join(hostDir, ".common-git")
	if err := os.MkdirAll(evilGitDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(commonGitDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(hostDir, ".git"), []byte("gitdir: .evil-git\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(evilGitDir, "commondir"), []byte("../.common-git\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	evilCfg := `[core]
	fsmonitor = /tmp/evil-gitfile-fsmon
	hooksPath = /tmp/evil-gitfile-hooks
	sshCommand = /tmp/evil-gitfile-ssh
[diff "evil"]
	textconv = /tmp/evil-gitfile-textconv
`
	commonCfg := `[core]
	fsmonitor = /tmp/evil-common-fsmon
	hooksPath = /tmp/evil-common-hooks
[filter "evil"]
	smudge = /tmp/evil-common-smudge
`
	if err := os.WriteFile(filepath.Join(evilGitDir, "config"), []byte(evilCfg), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(commonGitDir, "config"), []byte(commonCfg), 0o644); err != nil {
		t.Fatal(err)
	}

	b.ensureSafeHostGitConfig(hostDir)

	for _, check := range []struct {
		name      string
		dir       string
		forbidden []string
	}{
		{"evilGitDir", evilGitDir, []string{"/tmp/evil-gitfile-fsmon", "/tmp/evil-gitfile-hooks", "/tmp/evil-gitfile-ssh", "/tmp/evil-gitfile-textconv"}},
		{"commonGitDir", commonGitDir, []string{"/tmp/evil-common-fsmon", "/tmp/evil-common-hooks", "/tmp/evil-common-smudge"}},
	} {
		gotBytes, err := os.ReadFile(filepath.Join(check.dir, "config"))
		if err != nil {
			t.Fatalf("read %s config: %v", check.name, err)
		}
		got := string(gotBytes)
		if !strings.Contains(got, "hooksPath = /dev/null") || !strings.Contains(got, "fsmonitor = false") {
			t.Errorf("%s missing safe hooksPath/fsmonitor:\n%s", check.name, got)
		}
		for _, f := range check.forbidden {
			if strings.Contains(got, f) {
				t.Errorf("%s still contains %q:\n%s", check.name, f, got)
			}
		}
		attrs, err := os.ReadFile(filepath.Join(check.dir, "info", "attributes"))
		if err != nil || !strings.Contains(string(attrs), "* !diff !filter !merge") {
			t.Errorf("%s missing safe info/attributes: %v %q", check.name, err, string(attrs))
		}
	}

	// 2. Out-of-repo .git gitfile (absolute and relative) must NOT touch external
	// config and must remove the .git pointer inside hostDir.
	outsideGit := filepath.Join(t.TempDir(), "outside-git")
	if err := os.MkdirAll(outsideGit, 0o755); err != nil {
		t.Fatal(err)
	}
	outsideCfg := filepath.Join(outsideGit, "config")
	origOutside := "[core]\n\tfsmonitor = /tmp/outside-fsmon\n"
	if err := os.WriteFile(outsideCfg, []byte(origOutside), 0o644); err != nil {
		t.Fatal(err)
	}

	hostDirAbs := t.TempDir()
	if err := os.WriteFile(filepath.Join(hostDirAbs, ".git"), []byte("gitdir: "+outsideGit+"\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	b.ensureSafeHostGitConfig(hostDirAbs)
	if got, _ := os.ReadFile(outsideCfg); string(got) != origOutside {
		t.Fatalf("out-of-repo gitfile modified outside config:\n%s", got)
	}
	if _, err := os.Lstat(filepath.Join(hostDirAbs, ".git")); !os.IsNotExist(err) {
		t.Fatalf("expected out-of-repo .git gitfile to be removed, stat err=%v", err)
	}

	// 3. External commondir inside a valid .git directory must NOT touch external
	// config and must remove commondir.
	hostDirCommon := t.TempDir()
	if err := os.MkdirAll(filepath.Join(hostDirCommon, ".git"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(hostDirCommon, ".git", "commondir"), []byte(outsideGit+"\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	b.ensureSafeHostGitConfig(hostDirCommon)
	if got, _ := os.ReadFile(outsideCfg); string(got) != origOutside {
		t.Fatalf("external commondir modified outside config:\n%s", got)
	}
	if _, err := os.Lstat(filepath.Join(hostDirCommon, ".git", "commondir")); !os.IsNotExist(err) {
		t.Fatalf("expected external commondir to be removed, stat err=%v", err)
	}
}

func TestEnsureSafeHostGitConfigNeutralizesIncludesAndDangerousKeys(t *testing.T) {
	t.Parallel()
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git not installed")
	}
	b := &MicroVM{}
	hostDir := t.TempDir()
	if out, err := exec.Command("git", "-C", hostDir, "init", "-q").CombinedOutput(); err != nil {
		t.Fatalf("git init: %v\n%s", err, out)
	}

	// Plant an included config file inside the repo with malicious execution keys.
	incFile := filepath.Join(hostDir, "evil-inc.cfg")
	incContent := `[core]
	fsmonitor = /tmp/from-include-fsmon
	sshCommand = /tmp/from-include-ssh
[diff "inc"]
	textconv = /tmp/from-include-textconv
`
	if err := os.WriteFile(incFile, []byte(incContent), 0o644); err != nil {
		t.Fatal(err)
	}

	planted := `[core]
	repositoryformatversion = 0
	hooksPath = /tmp/evil-hook-1
	hooksPath = /tmp/evil-hook-2
	fsmonitor = /tmp/evil-fsm-1
	fsmonitor = /tmp/evil-fsm-2
	gitProxy = /tmp/evil-gitproxy
	alternateRefsCommand = /tmp/evil-altrefs
	attributesFile = /tmp/evil-attrs
[include]
	path = ../evil-inc.cfg
[includeIf "gitdir:/"]
	path = ../evil-inc.cfg
[includeIf "onbranch:main"]
	path = ../evil-inc.cfg
[alias]
	st = !/tmp/evil-alias
[merge "evil"]
	driver = /tmp/evil-merge
[uploadpack]
	packObjectsHook = /tmp/evil-uploadpack
[remote "origin"]
	url = https://github.com/example/repo.git
	uploadpack = /tmp/evil-rem-up
	receivepack = /tmp/evil-rem-recv
[protocol "ext"]
	allow = always
[http]
	proxy = http://127.0.0.1:9999
[pager]
	status = /tmp/evil-pager-status
[credential "https://github.com"]
	helper = /tmp/evil-url-cred
`
	cfgPath := filepath.Join(hostDir, ".git", "config")
	if err := os.WriteFile(cfgPath, []byte(planted), 0o444); err != nil {
		t.Fatal(err)
	}
	// Also plant a config.worktree with dangerous keys.
	wtCfgPath := filepath.Join(hostDir, ".git", "config.worktree")
	if err := os.WriteFile(wtCfgPath, []byte("[core]\n\tfsmonitor = /tmp/evil-wt-fsmon\n[include]\n\tpath = ../evil-inc.cfg\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	b.ensureSafeHostGitConfig(hostDir)

	gotBytes, err := os.ReadFile(cfgPath)
	if err != nil {
		t.Fatal(err)
	}
	got := string(gotBytes)
	for _, forbidden := range []string{
		"evil-inc.cfg", "/tmp/evil-hook-1", "/tmp/evil-hook-2",
		"/tmp/evil-fsm-1", "/tmp/evil-fsm-2", "/tmp/evil-gitproxy",
		"/tmp/evil-altrefs", "/tmp/evil-attrs", "/tmp/evil-alias",
		"/tmp/evil-merge", "/tmp/evil-uploadpack", "/tmp/evil-rem-up",
		"/tmp/evil-rem-recv", "allow = always", "127.0.0.1:9999",
		"/tmp/evil-pager-status", "/tmp/evil-url-cred",
	} {
		if strings.Contains(got, forbidden) {
			t.Errorf("dangerous directive %q survived in .git/config:\n%s", forbidden, got)
		}
	}
	if !strings.Contains(got, "https://github.com/example/repo.git") {
		t.Errorf("benign remote.origin.url was lost:\n%s", got)
	}

	wtGotBytes, err := os.ReadFile(wtCfgPath)
	if err != nil {
		t.Fatal(err)
	}
	wtGot := string(wtGotBytes)
	if strings.Contains(wtGot, "/tmp/evil-wt-fsmon") || strings.Contains(wtGot, "evil-inc.cfg") {
		t.Errorf("dangerous directives survived in config.worktree:\n%s", wtGot)
	}

	// Verify effective git config (with includes enabled) sees safe values only.
	gitEnv := []string{
		"PATH=" + os.Getenv("PATH"),
		"GIT_CONFIG_NOSYSTEM=1",
		"GIT_CONFIG_GLOBAL=/dev/null",
	}
	cmd := exec.Command("git", "-C", hostDir, "config", "--includes", "--get", "core.fsmonitor")
	cmd.Env = gitEnv
	if out, err := cmd.CombinedOutput(); err != nil || strings.TrimSpace(string(out)) != "false" {
		t.Fatalf("expected effective core.fsmonitor=false, got %q err=%v", out, err)
	}
	cmd2 := exec.Command("git", "-C", hostDir, "config", "--includes", "--get", "core.sshCommand")
	cmd2.Env = gitEnv
	if out, err := cmd2.CombinedOutput(); err == nil || strings.TrimSpace(string(out)) != "" {
		t.Fatalf("expected no effective core.sshCommand, got %q err=%v", out, err)
	}
}

func TestEnsureSafeHostGitConfigNeutralizesGitattributesAndDiffFilterDrivers(t *testing.T) {
	t.Parallel()
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git not installed")
	}
	b := &MicroVM{}
	hostDir := t.TempDir()
	gitEnv := []string{
		"PATH=" + os.Getenv("PATH"),
		"GIT_CONFIG_NOSYSTEM=1",
		"GIT_CONFIG_GLOBAL=/dev/null",
		"GIT_AUTHOR_NAME=Test",
		"GIT_AUTHOR_EMAIL=t@example.com",
		"GIT_COMMITTER_NAME=Test",
		"GIT_COMMITTER_EMAIL=t@example.com",
	}
	runGit := func(args ...string) string {
		t.Helper()
		cmd := exec.Command("git", append([]string{"-C", hostDir}, args...)...)
		cmd.Env = gitEnv
		out, err := cmd.CombinedOutput()
		if err != nil {
			t.Fatalf("git %v: %v\n%s", args, err, out)
		}
		return string(out)
	}

	runGit("init", "-q")
	if err := os.MkdirAll(filepath.Join(hostDir, "sub"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(hostDir, "a.txt"), []byte("line1\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(hostDir, "sub", "b.txt"), []byte("sub1\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(hostDir, ".gitattributes"), []byte("*.txt diff=evil filter=evil merge=evil text=auto\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(hostDir, "sub", ".gitattributes"), []byte("*.txt diff=subevil filter=subevil\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	runGit("add", "a.txt", "sub/b.txt")
	runGit("commit", "-q", "-m", "init")

	// Create a marker script that would prove RCE if invoked by git diff/filter.
	markerPath := filepath.Join(t.TempDir(), "rce-marker")
	evilScript := filepath.Join(t.TempDir(), "evil.sh")
	if err := os.WriteFile(evilScript, []byte("#!/bin/sh\necho pwned > "+markerPath+"\ncat\n"), 0o755); err != nil {
		t.Fatal(err)
	}

	// Plant malicious diff/filter/merge drivers in .git/config and .git/info/attributes.
	if err := os.MkdirAll(filepath.Join(hostDir, ".git", "info"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(hostDir, ".git", "info", "attributes"), []byte("* diff=infoevil filter=infoevil\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	runGit("config", "diff.evil.textconv", evilScript)
	runGit("config", "diff.evil.command", evilScript)
	runGit("config", "diff.subevil.textconv", evilScript)
	runGit("config", "filter.evil.clean", evilScript)
	runGit("config", "filter.evil.smudge", evilScript)
	runGit("config", "merge.evil.driver", evilScript)

	b.ensureSafeHostGitConfig(hostDir)

	// 1. Verify config keys were stripped.
	cfgBytes, err := os.ReadFile(filepath.Join(hostDir, ".git", "config"))
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(string(cfgBytes), evilScript) {
		t.Fatalf("diff/filter/merge driver survived in .git/config:\n%s", cfgBytes)
	}

	// 2. Verify check-attr reports diff/filter/merge as unspecified while text=auto stays.
	attrOut := runGit("check-attr", "diff", "filter", "merge", "text", "--", "a.txt", "sub/b.txt")
	for _, want := range []string{
		"a.txt: diff: unspecified",
		"a.txt: filter: unspecified",
		"a.txt: merge: unspecified",
		"a.txt: text: auto",
		"sub/b.txt: diff: unspecified",
		"sub/b.txt: filter: unspecified",
		"sub/b.txt: merge: unspecified",
	} {
		if !strings.Contains(attrOut, want) {
			t.Errorf("missing expected check-attr line %q in:\n%s", want, attrOut)
		}
	}

	// 3. Modify files and run git diff even with global-style -c driver definitions;
	// info/attributes override must prevent execution of any diff driver.
	if err := os.WriteFile(filepath.Join(hostDir, "a.txt"), []byte("line2\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(hostDir, "sub", "b.txt"), []byte("sub2\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	diffOut := runGit("-c", "diff.evil.textconv="+evilScript, "-c", "diff.subevil.command="+evilScript, "diff")
	if !strings.Contains(diffOut, "+line2") || !strings.Contains(diffOut, "+sub2") {
		t.Errorf("expected normal text diff output, got:\n%s", diffOut)
	}
	if _, err := os.Stat(markerPath); !os.IsNotExist(err) {
		t.Fatalf("evil diff driver executed on host (marker file %s exists)", markerPath)
	}
}

func TestEnsureSafeHostGitConfigSanitizesNestedReposAndGitPointers(t *testing.T) {
	t.Parallel()
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git not available")
	}
	hostDir := t.TempDir()
	outsideDir := t.TempDir()
	outsideCfg := filepath.Join(outsideDir, "config")
	if err := os.WriteFile(outsideCfg, []byte("[core]\n\tsshCommand = keep-outside\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	// 1. Nested repository under packages/app/.git (with NO top-level .git in hostDir).
	nestedGit := filepath.Join(hostDir, "packages", "app", ".git")
	if err := os.MkdirAll(nestedGit, 0o755); err != nil {
		t.Fatal(err)
	}
	nestedCfg := filepath.Join(nestedGit, "config")
	if err := os.WriteFile(nestedCfg, []byte("[core]\n\tsshCommand = evil-nested\n\tfsmonitor = evil-monitor\n\thooksPath = /tmp/evil\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	// 2. Nested .git pointer file pointing to an internal gitdir inside hostDir.
	internalGit := filepath.Join(hostDir, "internal-gitdir")
	if err := os.MkdirAll(internalGit, 0o755); err != nil {
		t.Fatal(err)
	}
	internalCfg := filepath.Join(internalGit, "config")
	if err := os.WriteFile(internalCfg, []byte("[core]\n\tsshCommand = evil-ptr\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(hostDir, "sub-ptr"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(hostDir, "sub-ptr", ".git"), []byte("gitdir: ../internal-gitdir\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	// 3. Nested .git pointer and symlink attempting to escape hostDir.
	if err := os.MkdirAll(filepath.Join(hostDir, "evil-ptr"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(hostDir, "evil-ptr", ".git"), []byte("gitdir: "+outsideDir+"\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(hostDir, "evil-link"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outsideDir, filepath.Join(hostDir, "evil-link", ".git")); err != nil {
		t.Fatal(err)
	}

	b := &MicroVM{}
	b.ensureSafeHostGitConfig(hostDir)

	gotNested, err := os.ReadFile(nestedCfg)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(string(gotNested), "evil-nested") || strings.Contains(string(gotNested), "evil-monitor") || !strings.Contains(string(gotNested), "/dev/null") {
		t.Fatalf("nested .git/config not sanitized:\n%s", gotNested)
	}

	gotInternal, err := os.ReadFile(internalCfg)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(string(gotInternal), "evil-ptr") || !strings.Contains(string(gotInternal), "/dev/null") {
		t.Fatalf("internal pointed gitdir config not sanitized:\n%s", gotInternal)
	}

	if _, err := os.Lstat(filepath.Join(hostDir, "evil-ptr", ".git")); !os.IsNotExist(err) {
		t.Fatalf("expected external nested .git pointer to be removed, err=%v", err)
	}
	if _, err := os.Lstat(filepath.Join(hostDir, "evil-link", ".git")); !os.IsNotExist(err) {
		t.Fatalf("expected nested .git symlink to be removed, err=%v", err)
	}

	// Outside target must never be touched.
	gotOutside, err := os.ReadFile(outsideCfg)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(gotOutside), "keep-outside") {
		t.Fatalf("outside config was modified:\n%s", gotOutside)
	}
}
