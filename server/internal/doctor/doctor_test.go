package doctor

import (
	"context"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/heartbeat"
	"github.com/liamphmurphy/vesper/server/internal/msgbridge"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestComputeOverallRollup(t *testing.T) {
	if got := ComputeOverall([]Check{{Status: StatusOK}, {Status: StatusOK}}); got != StatusOK {
		t.Fatalf("expected ok, got %s", got)
	}
	if got := ComputeOverall([]Check{{Status: StatusOK}, {Status: StatusWarn}}); got != StatusWarn {
		t.Fatalf("expected warn, got %s", got)
	}
	if got := ComputeOverall([]Check{{Status: StatusWarn}, {Status: StatusError}}); got != StatusError {
		t.Fatalf("expected error, got %s", got)
	}
}

func TestDoctorRunAndRepairWithDatabase(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()

	var wsID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO workspaces (slug, name) VALUES ('doc-test', 'Doctor Test') RETURNING id`).Scan(&wsID); err != nil {
		t.Fatalf("insert workspace: %v", err)
	}

	bridge := msgbridge.NewService(pool)
	hb := heartbeat.NewService(pool, bridge)
	svc := NewService(pool, bridge, hb)

	rep := svc.Run(ctx, wsID)
	if len(rep.Checks) < 6 {
		t.Fatalf("expected at least 6 checks, got %d", len(rep.Checks))
	}
	foundPG := false
	for _, c := range rep.Checks {
		if c.ID == "postgres" {
			foundPG = true
			if c.Status != StatusOK {
				t.Fatalf("expected postgres check ok, got %+v", c)
			}
		}
	}
	if !foundPG {
		t.Fatal("missing postgres check")
	}

	repaired, msg, err := svc.Repair(ctx, wsID, "reseed_defaults")
	if err != nil {
		t.Fatalf("repair reseed_defaults: %v", err)
	}
	if msg == "" || len(repaired.Checks) == 0 {
		t.Fatalf("unexpected repair output: %q %+v", msg, repaired)
	}

	text := FormatText(repaired)
	if !strings.Contains(text, "vesper doctor") || !strings.Contains(text, "Postgres & Schema") {
		t.Fatalf("unexpected formatted text:\n%s", text)
	}
}

func TestDoctorChecksSeededSafariExtensionAndLocalModels(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()

	var wsID, userID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO workspaces (slug, name) VALUES ('doc-seeded', 'Doctor Seeded') RETURNING id`).Scan(&wsID); err != nil {
		t.Fatalf("insert workspace: %v", err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO users (workspace_id, email, name, initials, password_hash) VALUES ($1, 'doc@example.com', 'Doc User', 'DU', 'hash') RETURNING id`, wsID).Scan(&userID); err != nil {
		t.Fatalf("insert user: %v", err)
	}

	svc := NewService(pool, nil, nil)

	// Before seeding: safari_extension must report Warn ("No active Safari extension paired"),
	// NOT a swallowed SQL error turned into StatusOK.
	before := svc.Run(ctx, wsID)
	checkByID := func(rep Report, id string) Check {
		for _, c := range rep.Checks {
			if c.ID == id {
				return c
			}
		}
		t.Fatalf("check %q missing from report", id)
		return Check{}
	}
	safariBefore := checkByID(before, "safari_extension")
	if safariBefore.Status != StatusWarn || !strings.Contains(safariBefore.Summary, "No active Safari extension") {
		t.Fatalf("expected warn before pairing, got %+v", safariBefore)
	}

	// Seed a real browser_extension_tokens row and enabled local_model_providers row.
	if _, err := pool.Exec(ctx, `INSERT INTO browser_extension_tokens (user_id, token_hash) VALUES ($1, '\xdeadbeef')`, userID); err != nil {
		t.Fatalf("insert browser_extension_tokens: %v", err)
	}
	if _, err := pool.Exec(ctx, `
		INSERT INTO local_model_providers (workspace_id, name, kind, base_url, enabled)
		VALUES ($1, 'Local Ollama', 'ollama', 'http://127.0.0.1:11434', TRUE)
	`, wsID); err != nil {
		t.Fatalf("insert local_model_providers: %v", err)
	}

	after := svc.Run(ctx, wsID)
	safariAfter := checkByID(after, "safari_extension")
	if safariAfter.Status != StatusOK || !strings.Contains(safariAfter.Summary, "1 paired Safari extension") {
		t.Fatalf("expected 1 paired Safari extension ok, got %+v", safariAfter)
	}
	localAfter := checkByID(after, "local_models")
	if localAfter.Status != StatusOK || !strings.Contains(localAfter.Summary, "1 local provider") {
		t.Fatalf("expected 1 local provider ok, got %+v", localAfter)
	}
}
