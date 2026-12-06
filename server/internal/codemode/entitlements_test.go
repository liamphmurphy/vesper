package codemode

import (
	"os"
	"strings"
	"testing"
)

// The Mac app signs bin/vesper with the Hardened Runtime. Because Code Mode
// runs out-of-process inside the zero-JIT Rust vesper-sandbox helper instead of
// an in-process WASM JIT, bin/vesper must only request Virtualization and must
// NOT request unsigned executable memory.
func TestVesperEntitlementsDropUnsignedExecutableMemory(t *testing.T) {
	raw, err := os.ReadFile("../../../deploy/microvm/vz.entitlements")
	if err != nil {
		t.Fatal(err)
	}
	text := string(raw)
	const virtKey = "<key>com.apple.security.virtualization</key>"
	if !strings.Contains(text, virtKey) {
		t.Fatalf("deploy/microvm/vz.entitlements lacks %s", virtKey)
	}
	const execMemKey = "<key>com.apple.security.cs.allow-unsigned-executable-memory</key>"
	if strings.Contains(text, execMemKey) {
		t.Fatalf("deploy/microvm/vz.entitlements should no longer request %s now that run_script runs in vesper-sandbox", execMemKey)
	}
}
