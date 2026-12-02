package customapps

import (
	"errors"
	"fmt"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

func TestNormalizeFilesAllowsLargeAppsUpToCap(t *testing.T) {
	// A real app (Watch Feed) outgrew the old 256 KB total; 1 MB of source must fit.
	big := strings.Repeat("// padding\n", (1<<20)/11)
	if _, err := NormalizeFiles(map[string]string{"app.tsx": big}); err != nil {
		t.Fatalf("1 MB app rejected: %v", err)
	}

	half := strings.Repeat("x", MaxTotalFileBytes/2)
	_, err := NormalizeFiles(map[string]string{"a.ts": half, "b.ts": half, "c.ts": "y"})
	if !errors.As(err, new(*apperr.ValidationError)) || !strings.Contains(err.Error(), "10 MB") {
		t.Fatalf("over-cap app error = %v, want a validation error naming the 10 MB cap", err)
	}
}

func TestNormalizeFilesAllowsModularPolyglotAppsUpTo100Files(t *testing.T) {
	files := map[string]string{
		"app.tsx":           "export default () => null;",
		"scripts/parse.py":  "print('ok')",
		"backend/calc.go":   "package main",
		"backend/sync.sh":   "#!/bin/sh",
		"backend/lib.rs":    "fn main() {}",
		"config/rules.yaml": "version: 1\n",
		"assets/logo.svg":   "<svg/>",
	}
	for i := len(files); i < MaxFiles; i++ {
		files[fmt.Sprintf("components/c%03d.tsx", i)] = "export const x = 1;"
	}
	if _, err := NormalizeFiles(files); err != nil {
		t.Fatalf("expected %d files to pass, got: %v", MaxFiles, err)
	}

	files["components/overflow.tsx"] = "export const over = 1;"
	if _, err := NormalizeFiles(files); err == nil || !strings.Contains(err.Error(), "100") {
		t.Fatalf("expected over-%d files error, got: %v", MaxFiles, err)
	}
}
