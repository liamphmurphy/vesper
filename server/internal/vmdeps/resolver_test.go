package vmdeps

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func TestHydraChannelResolverFollowsRedirectAndValidatesSHA(t *testing.T) {
	t.Parallel()
	const wantSHA = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678"

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/nixos-unstable/git-revision":
			http.Redirect(w, r, "/releases/nixos-unstable/git-revision", http.StatusFound)
		case "/releases/nixos-unstable/git-revision":
			_, _ = io.WriteString(w, wantSHA+"\n")
		case "/bad-sha/git-revision":
			_, _ = io.WriteString(w, "not-a-valid-sha\n")
		case "/short-sha/git-revision":
			_, _ = io.WriteString(w, "deadbeef\n")
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	resolver := &HydraChannelResolver{
		BaseURL:    srv.URL,
		HTTPClient: srv.Client(),
	}

	got, err := resolver.ResolveChannel(context.Background(), "nixos-unstable")
	if err != nil {
		t.Fatalf("ResolveChannel(nixos-unstable) err = %v", err)
	}
	if got != wantSHA {
		t.Fatalf("ResolveChannel = %q, want %q", got, wantSHA)
	}

	if _, err := resolver.ResolveChannel(context.Background(), "missing-channel"); err == nil || !strings.Contains(err.Error(), "404") {
		t.Fatalf("expected 404 error, got %v", err)
	}
	if _, err := resolver.ResolveChannel(context.Background(), "bad-sha"); err == nil {
		t.Fatal("expected error for non-hex body")
	}
	if _, err := resolver.ResolveChannel(context.Background(), "short-sha"); err == nil {
		t.Fatal("expected error for short SHA body")
	}
	if _, err := resolver.ResolveChannel(context.Background(), "../escape"); err == nil {
		t.Fatal("expected error for invalid channel name")
	}
}
