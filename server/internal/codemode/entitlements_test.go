package codemode

import (
	"os"
	"strings"
	"testing"
)

// The Mac app signs bin/vesper with the Hardened Runtime. wazero's compiler
// makes anonymous memory executable without MAP_JIT, which the kernel answers
// with SIGKILL unless the binary may run unsigned executable memory. Signed
// test binaries don't use the Hardened Runtime, so only this check catches
// the entitlement going missing.
func TestVesperEntitlementsAllowTheSandboxCompiler(t *testing.T) {
	raw, err := os.ReadFile("../../../deploy/microvm/vz.entitlements")
	if err != nil {
		t.Fatal(err)
	}
	const key = "<key>com.apple.security.cs.allow-unsigned-executable-memory</key>"
	if !strings.Contains(string(raw), key) {
		t.Fatalf("deploy/microvm/vz.entitlements lacks %s; run_script would crash the Mac app", key)
	}
}
