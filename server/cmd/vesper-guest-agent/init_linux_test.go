//go:build linux

package main

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"golang.org/x/sys/unix"
)

func TestDiskMountFlagsBlockSetuidOnTurnWritableDisks(t *testing.T) {
	for _, target := range []string{"/workspace", "/home/node", "/nix"} {
		if got := diskMountFlags(target); got&(unix.MS_NOSUID|unix.MS_NODEV) != unix.MS_NOSUID|unix.MS_NODEV {
			t.Errorf("diskMountFlags(%q) = %#x; want nosuid and nodev", target, got)
		}
	}
	// dockerd's data root holds image layers with setuid binaries containers need.
	if got := diskMountFlags("/var/lib/docker"); got&unix.MS_NOSUID != 0 {
		t.Errorf("diskMountFlags(/var/lib/docker) = %#x; want suid allowed", got)
	}
}

func TestROCacheOverlayDirsRootOnlyOutsideTmp(t *testing.T) {
	if strings.HasPrefix(cacheOverlayBaseDir, "/tmp") {
		t.Fatalf("cacheOverlayBaseDir = %q; must not live under world-writable /tmp", cacheOverlayBaseDir)
	}
	if !strings.HasPrefix(cacheOverlayBaseDir, "/run/") {
		t.Fatalf("cacheOverlayBaseDir = %q; want root-owned /run/ path", cacheOverlayBaseDir)
	}

	tmp := t.TempDir()
	roBase := filepath.Join(tmp, "cache-ro")
	ovlBase := filepath.Join(tmp, "vesper-cache-ovl")
	lower, upper, work, err := prepareROCacheOverlayDirs(roBase, ovlBase, "cache-nix")
	if err != nil {
		t.Fatalf("prepareROCacheOverlayDirs: %v", err)
	}
	for _, dir := range []string{roBase, ovlBase, lower, upper, work, filepath.Dir(upper)} {
		fi, err := os.Stat(dir)
		if err != nil {
			t.Fatalf("stat %s: %v", dir, err)
		}
		if got := fi.Mode().Perm(); got != 0o700 {
			t.Errorf("dir %s perm = %#o, want 0700", dir, got)
		}
	}
	for _, bad := range []string{"", ".", "..", "../escape", "a/b"} {
		if _, _, _, err := prepareROCacheOverlayDirs(roBase, ovlBase, bad); err == nil {
			t.Errorf("prepareROCacheOverlayDirs(%q) succeeded, want error", bad)
		}
	}
}

func TestApplyGuestSysctlsHardensLinkProtections(t *testing.T) {
	procSys := t.TempDir()
	fsDir := filepath.Join(procSys, "fs")
	if err := os.MkdirAll(fsDir, 0o755); err != nil {
		t.Fatal(err)
	}
	want := map[string]string{
		"protected_hardlinks": "1\n",
		"protected_symlinks":  "1\n",
		"protected_fifos":     "2\n",
		"protected_regular":   "2\n",
	}
	for name := range want {
		if err := os.WriteFile(filepath.Join(fsDir, name), []byte("0\n"), 0o644); err != nil {
			t.Fatal(err)
		}
	}

	applyGuestSysctls(procSys)

	for name, wantVal := range want {
		b, err := os.ReadFile(filepath.Join(fsDir, name))
		if err != nil {
			t.Fatalf("read %s: %v", name, err)
		}
		if string(b) != wantVal {
			t.Errorf("sysctl fs/%s = %q, want %q", name, string(b), wantVal)
		}
	}

	// Best-effort when /proc/sys is unavailable (e.g. non-PID1 test environments).
	applyGuestSysctls(filepath.Join(t.TempDir(), "nonexistent"))
}
