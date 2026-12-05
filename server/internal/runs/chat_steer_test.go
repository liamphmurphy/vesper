package runs

import (
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/store"
)

func TestFormatSteerDelivery(t *testing.T) {
	t.Run("unanchored preserves body", func(t *testing.T) {
		got := FormatSteerDelivery(store.ChatSteer{Body: "  switch to sqlite  "})
		if got != "switch to sqlite" {
			t.Fatalf("got %q, want %q", got, "switch to sqlite")
		}
	})

	t.Run("anchored single line with hunk", func(t *testing.T) {
		fp := "server/internal/runner/microvm_pool.go"
		ln := int32(148)
		hunk := "+ p.cond.Broadcast()"
		got := FormatSteerDelivery(store.ChatSteer{
			Body:        "Zero out vm.leaseOwner first.",
			FilePath:    &fp,
			LineNumber:  &ln,
			HunkContext: &hunk,
		})
		if !strings.Contains(got, "[Mid-turn line steer at server/internal/runner/microvm_pool.go:148]") {
			t.Fatalf("missing location header: %q", got)
		}
		if !strings.Contains(got, "+ p.cond.Broadcast()") {
			t.Fatalf("missing hunk context: %q", got)
		}
		if !strings.HasSuffix(got, "Zero out vm.leaseOwner first.") {
			t.Fatalf("missing body: %q", got)
		}
	})

	t.Run("anchored line range", func(t *testing.T) {
		fp := "macos/Sources/Vesper/Native/Chat/ChatScreen.swift"
		ln := int32(120)
		end := int32(134)
		got := FormatSteerDelivery(store.ChatSteer{
			Body:          "Keep persona picker visible.",
			FilePath:      &fp,
			LineNumber:    &ln,
			EndLineNumber: &end,
		})
		if !strings.Contains(got, "[Mid-turn line steer at macos/Sources/Vesper/Native/Chat/ChatScreen.swift:120-134]") {
			t.Fatalf("missing line range header: %q", got)
		}
	})
}

func TestValidateSteerAnchor(t *testing.T) {
	if got, err := validateSteerAnchor(nil); err != nil || got != nil {
		t.Fatalf("nil anchor: got (%v, %v)", got, err)
	}
	if got, err := validateSteerAnchor(&SteerAnchor{}); err != nil || got != nil {
		t.Fatalf("empty anchor: got (%v, %v)", got, err)
	}
	if _, err := validateSteerAnchor(&SteerAnchor{FilePath: "../secret.go", LineNumber: 1}); err == nil {
		t.Fatal("expected traversal rejection")
	}
	if _, err := validateSteerAnchor(&SteerAnchor{FilePath: "/etc/passwd", LineNumber: 1}); err == nil {
		t.Fatal("expected absolute path rejection")
	}
	if _, err := validateSteerAnchor(&SteerAnchor{FilePath: "a.go", LineNumber: 10, EndLineNumber: 5}); err == nil {
		t.Fatal("expected end < start rejection")
	}
	if _, err := validateSteerAnchor(&SteerAnchor{FilePath: "a.go", EndLineNumber: 5}); err == nil {
		t.Fatal("expected end without start rejection")
	}
	valid, err := validateSteerAnchor(&SteerAnchor{FilePath: "./server/a.go", LineNumber: 12, EndLineNumber: 15, HunkContext: "x := 1"})
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	if valid.FilePath != "server/a.go" || valid.LineNumber != 12 || valid.EndLineNumber != 15 {
		t.Fatalf("unexpected normalized anchor: %+v", valid)
	}
}
