package runs_test

import (
	"context"
	"encoding/json"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestResolveChatRefsContextFabricSources(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	q := store.New(pool)
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: false, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ws := me.WorkspaceID

	var recID, mailAcctID, mailLogID, calID, annotID, sheetID uuid.UUID
	if err := pool.QueryRow(ctx, `
		INSERT INTO meeting_recordings (workspace_id, user_id, title, source_kind, status, duration_ms, transcript_text, summary_md, started_at)
		VALUES ($1, $2, 'Design Sync', 'meeting', 'ready', 600000, 'We should simplify the sidebar.', 'Sidebar cleanup agreed.', now())
		RETURNING id
	`, ws, me.ID).Scan(&recID); err != nil {
		t.Fatal(err)
	}
	if err := pool.QueryRow(ctx, `
		INSERT INTO mail_accounts (workspace_id, user_id, email, imap_host, imap_port, password_nonce, password_ciphertext)
		VALUES ($1, $2, 'me@example.com', 'imap.example.com', 993, '\x00', '\x00')
		RETURNING id
	`, ws, me.ID).Scan(&mailAcctID); err != nil {
		t.Fatal(err)
	}
	if err := pool.QueryRow(ctx, `
		INSERT INTO mail_triage_log (account_id, uid_validity, imap_uid, from_email, from_name, subject, source_folder, action, target_folder, tier, reason)
		VALUES ($1, 1, 7, 'sender@example.com', 'Alice', 'Flight Receipt', 'INBOX', 'keep', 'Travel', 'rule', 'Receipt detected')
		RETURNING id
	`, mailAcctID).Scan(&mailLogID); err != nil {
		t.Fatal(err)
	}
	if err := pool.QueryRow(ctx, `
		INSERT INTO calendar_events (workspace_id, user_id, calendar_name, title, notes, start_at, end_at, status)
		VALUES ($1, $2, 'Work', '1:1 with Julia', 'Discuss Q4 roadmap', now(), now() + interval '30 minutes', 'confirmed')
		RETURNING id
	`, ws, me.ID).Scan(&calID); err != nil {
		t.Fatal(err)
	}
	if err := pool.QueryRow(ctx, `
		INSERT INTO reader_annotations (workspace_id, user_id, source_kind, source_id, source_title, quote, note)
		VALUES ($1, $2, 'pdf', 'art-1', 'Systems Performance', 'Measure before optimizing', 'Good reminder')
		RETURNING id
	`, ws, me.ID).Scan(&annotID); err != nil {
		t.Fatal(err)
	}
	if err := pool.QueryRow(ctx, `
		INSERT INTO sheet_workbooks (workspace_id, user_id, title, description, sheets_json)
		VALUES ($1, $2, 'Travel Expenses', 'Q4 flights', $3)
		RETURNING id
	`, ws, me.ID, json.RawMessage(`[{"name":"Flights","rows":[["Date","Amount"],["2026-11-30","$412"]]}]`)).Scan(&sheetID); err != nil {
		t.Fatal(err)
	}

	docs, err := runs.ResolveChatRefs(ctx, q, ws, uuid.Nil, []runs.ChatContextRef{
		{Kind: "recording", ID: &recID},
		{Kind: "mail", ID: &mailLogID},
		{Kind: "calendar", ID: &calID},
		{Kind: "annotation", ID: &annotID},
		{Kind: "sheet", ID: &sheetID},
	})
	if err != nil {
		t.Fatalf("ResolveChatRefs: %v", err)
	}
	if len(docs) != 5 {
		t.Fatalf("expected 5 resolved docs, got %d", len(docs))
	}
	if !strings.Contains(docs[0].Body, "Sidebar cleanup agreed.") {
		t.Fatalf("recording ref missing summary: %q", docs[0].Body)
	}
	if !strings.Contains(docs[1].Body, "UNTRUSTED EXTERNAL EMAIL DATA") {
		t.Fatalf("mail ref missing untrusted framing: %q", docs[1].Body)
	}
	if !strings.Contains(docs[2].Body, "Discuss Q4 roadmap") {
		t.Fatalf("calendar ref missing notes: %q", docs[2].Body)
	}
	if !strings.Contains(docs[3].Body, "Measure before optimizing") {
		t.Fatalf("annotation ref missing quote: %q", docs[3].Body)
	}
	if !strings.Contains(docs[4].Body, "Travel Expenses") {
		t.Fatalf("sheet ref missing workbook content: %q", docs[4].Body)
	}
}
