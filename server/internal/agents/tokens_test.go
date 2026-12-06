package agents_test

import (
	"context"
	"crypto/sha256"
	"errors"
	"strings"
	"testing"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestTokens(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, _ := q.GetLocalUser(ctx)
	ag, err := agents.EnsureAssistant(ctx, q, me.WorkspaceID)
	if err != nil {
		t.Fatalf("ensure assistant: %v", err)
	}

	tok, row, err := agents.IssueToken(ctx, q, ag.ID, "unmanaged", "Maya's laptop", nil, &me.ID, nil)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(tok, agents.TokenPrefix) || len(tok) < 40 || !strings.HasPrefix(tok, row.Prefix) {
		t.Fatalf("token %q prefix %q", tok, row.Prefix)
	}
	c, err := agents.ResolveToken(ctx, q, tok)
	if err != nil || c.Agent.Handle != ag.Handle || c.Kind != "unmanaged" {
		t.Fatalf("resolve: %+v %v", c, err)
	}
	for _, bad := range []string{"", "vsp_nope", "la_nope", tok + "x", strings.TrimPrefix(tok, agents.TokenPrefix), "la_" + strings.TrimPrefix(tok, agents.TokenPrefix)} {
		if _, err := agents.ResolveToken(ctx, q, bad); !errors.Is(err, agents.ErrBadToken) {
			t.Errorf("token %q: %v", bad, err)
		}
	}
	past := time.Now().Add(-time.Minute)
	expired, _, _ := agents.IssueToken(ctx, q, ag.ID, "run", "", nil, nil, &past)
	if _, err := agents.ResolveToken(ctx, q, expired); !errors.Is(err, agents.ErrBadToken) {
		t.Fatalf("expired token accepted: %v", err)
	}
	if err := agents.RevokeToken(ctx, q, ag.ID, row.ID); err != nil {
		t.Fatal(err)
	}
	if _, err := agents.ResolveToken(ctx, q, tok); !errors.Is(err, agents.ErrBadToken) {
		t.Fatal("revoked token still works")
	}
	if err := agents.RevokeToken(ctx, q, ag.ID, row.ID); err == nil {
		t.Fatal("double revoke should be not found")
	}
}

// Tokens minted before the rename (la_…) keep working; garbage with either
// prefix still fails.
func TestLegacyTokenPrefix(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, _ := q.GetLocalUser(ctx)
	ag, err := agents.EnsureAssistant(ctx, q, me.WorkspaceID)
	if err != nil {
		t.Fatalf("ensure assistant: %v", err)
	}

	legacy := agents.LegacyTokenPrefix + "Zm9vYmFyYmF6cXV4Zm9vYmFyYmF6cXV4Zm9vYmFy"
	h := sha256.Sum256([]byte(legacy))
	if _, err := q.CreateAgentToken(ctx, store.CreateAgentTokenParams{
		AgentID: ag.ID, TokenHash: h[:], Prefix: legacy[:7], Kind: "unmanaged", Label: "old laptop", CreatedByUserID: &me.ID,
	}); err != nil {
		t.Fatal(err)
	}
	if c, err := agents.ResolveToken(ctx, q, legacy); err != nil || c.Agent.Handle != ag.Handle {
		t.Fatalf("legacy token: %+v %v", c, err)
	}
	if _, err := agents.ResolveToken(ctx, q, agents.TokenPrefix+legacy[len(agents.LegacyTokenPrefix):]); !errors.Is(err, agents.ErrBadToken) {
		t.Fatalf("re-prefixed legacy token accepted: %v", err)
	}
}

func TestPolicyTokenScope(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, _ := q.GetLocalUser(ctx)
	ag, err := agents.EnsureAssistant(ctx, q, me.WorkspaceID)
	if err != nil {
		t.Fatalf("ensure assistant: %v", err)
	}

	exp := time.Now().Add(time.Hour)
	policyTok, row, err := agents.IssueToken(ctx, q, ag.ID, agents.TokenKindPolicy, "subagent policy", nil, nil, &exp)
	if err != nil {
		t.Fatalf("IssueToken(policy): %v", err)
	}
	if _, err := agents.ResolveToken(ctx, q, policyTok); !errors.Is(err, agents.ErrBadToken) {
		t.Fatalf("ResolveToken accepted policy-only token: err=%v", err)
	}
	c, err := agents.ResolvePolicyToken(ctx, q, policyTok)
	if err != nil || c.Kind != agents.TokenKindPolicy || c.Agent.Handle != ag.Handle {
		t.Fatalf("ResolvePolicyToken = %+v, err=%v", c, err)
	}
	if err := agents.RevokeToken(ctx, q, ag.ID, row.ID); err != nil {
		t.Fatal(err)
	}
	if _, err := agents.ResolvePolicyToken(ctx, q, policyTok); !errors.Is(err, agents.ErrBadToken) {
		t.Fatalf("revoked policy token still accepted: err=%v", err)
	}
}
