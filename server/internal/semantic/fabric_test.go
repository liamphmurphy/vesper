package semantic_test

import (
	"context"
	"encoding/json"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

func TestUniversalContextFabricIndexingRecallPrivacyAndRelated(t *testing.T) {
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
	wk := &wiki.Service{Pool: pool, Artifacts: arts}

	// 1. Seed a Space, a Knowledge Page, a Recording, a Mail Log, a Calendar Event,
	//    a Reader Annotation, and a Sheet Workbook all around "Kubernetes telemetry".
	var spaceID uuid.UUID
	if err := pool.QueryRow(ctx, `
		INSERT INTO chat_spaces (workspace_id, user_id, name, color, instructions)
		VALUES ($1, $2, 'Platform Ops', 'blue', 'Kubernetes telemetry, Prometheus alerts, and production observability')
		RETURNING id
	`, ws, me.ID).Scan(&spaceID); err != nil {
		t.Fatal(err)
	}

	pageTitle := "Kubernetes Telemetry Runbook"
	page, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title:    &pageTitle,
		Path:     "Private/Kubernetes Telemetry",
		Body:     "Use OpenTelemetry collectors and Prometheus cardinality limits for Kubernetes clusters.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}

	var recID uuid.UUID
	segsJSON := json.RawMessage(`[{"start_ms":65000,"speaker":"Liam","text":"Kubernetes telemetry collector dropped spans during Prometheus scrape spike"}]`)
	if err := pool.QueryRow(ctx, `
		INSERT INTO meeting_recordings (workspace_id, user_id, title, source_kind, status, duration_ms, transcript_text, segments_json, summary_md, started_at)
		VALUES ($1, $2, 'Observability Architecture Sync', 'meeting', 'ready', 1800000, 'Kubernetes telemetry collector dropped spans', $3, 'Agreed to cap Prometheus label cardinality', now())
		RETURNING id
	`, ws, me.ID, segsJSON).Scan(&recID); err != nil {
		t.Fatal(err)
	}

	var mailAcctID, mailLogID uuid.UUID
	if err := pool.QueryRow(ctx, `
		INSERT INTO mail_accounts (workspace_id, user_id, email, imap_host, imap_port, password_nonce, password_ciphertext)
		VALUES ($1, $2, 'liam@example.com', 'imap.example.com', 993, '\x00', '\x00')
		RETURNING id
	`, ws, me.ID).Scan(&mailAcctID); err != nil {
		t.Fatal(err)
	}
	if err := pool.QueryRow(ctx, `
		INSERT INTO mail_triage_log (account_id, uid_validity, imap_uid, from_email, from_name, subject, source_folder, action, target_folder, tier, reason)
		VALUES ($1, 1, 42, 'alerts@datadog.test', 'Monitoring Bot', 'Kubernetes telemetry cardinality warning', 'INBOX', 'keep', 'Alerts', 'rule', 'High-cardinality Prometheus metric spike')
		RETURNING id
	`, mailAcctID).Scan(&mailLogID); err != nil {
		t.Fatal(err)
	}

	var calID uuid.UUID
	if err := pool.QueryRow(ctx, `
		INSERT INTO calendar_events (workspace_id, user_id, calendar_name, title, notes, location, start_at, end_at, status, attendees_json)
		VALUES ($1, $2, 'Engineering', 'Kubernetes Telemetry Review', 'Walk through OpenTelemetry collector sizing', 'Zoom', now() + interval '1 hour', now() + interval '2 hour', 'confirmed', '[{"name":"Julia","email":"julia@example.com"}]'::jsonb)
		RETURNING id
	`, ws, me.ID).Scan(&calID); err != nil {
		t.Fatal(err)
	}

	var annotID uuid.UUID
	if err := pool.QueryRow(ctx, `
		INSERT INTO reader_annotations (workspace_id, user_id, source_kind, source_id, source_title, quote, note, locator)
		VALUES ($1, $2, 'pdf', 'otel-book', 'OpenTelemetry Handbook', 'Keep Prometheus label cardinality bounded on Kubernetes nodes', 'Critical for cluster stability', '{"page":42}'::jsonb)
		RETURNING id
	`, ws, me.ID).Scan(&annotID); err != nil {
		t.Fatal(err)
	}

	var sheetID uuid.UUID
	sheetsJSON := json.RawMessage(`[{"name":"Cluster Costs","rows":[["Service","Telemetry Cost"],["Kubernetes Collector","$420"]]}]`)
	if err := pool.QueryRow(ctx, `
		INSERT INTO sheet_workbooks (workspace_id, user_id, title, description, sheets_json)
		VALUES ($1, $2, 'Observability Budget', 'Monthly Kubernetes telemetry and Prometheus spend', $3)
		RETURNING id
	`, ws, me.ID, sheetsJSON).Scan(&sheetID); err != nil {
		t.Fatal(err)
	}

	sem := semantic.New(q, semantic.NewLocalConceptEmbedder(), nil)
	stats, err := sem.IndexWorkspace(ctx, ws, 0)
	if err != nil {
		t.Fatalf("IndexWorkspace: %v", err)
	}
	if stats.Embedded < 6 {
		t.Fatalf("expected at least 6 embedded docs across fabric sources, got %d", stats.Embedded)
	}

	// Verify Status reports counts for all 5 new kinds.
	st, err := sem.Status(ctx, ws)
	if err != nil {
		t.Fatalf("Status: %v", err)
	}
	for _, k := range []string{semantic.KindPage, semantic.KindRecording, semantic.KindMail, semantic.KindCalendar, semantic.KindAnnotation, semantic.KindSheet} {
		if st.Docs[k] < 1 {
			t.Fatalf("expected indexed doc count >= 1 for kind %q, got %+v", k, st.Docs)
		}
	}

	// Verify SearchWorkspace returns all 5 new source kinds.
	matches, err := sem.SearchWorkspace(ctx, semantic.WorkspaceSearchQuery{
		WorkspaceID: ws,
		UserID:      me.ID,
		Query:       "Kubernetes telemetry Prometheus",
		Limit:       20,
	})
	if err != nil {
		t.Fatalf("SearchWorkspace: %v", err)
	}
	seenKinds := map[string]bool{}
	for _, m := range matches {
		seenKinds[m.Kind] = true
	}
	for _, k := range []string{semantic.KindRecording, semantic.KindMail, semantic.KindCalendar, semantic.KindAnnotation, semantic.KindSheet} {
		if !seenKinds[k] {
			t.Fatalf("expected SearchWorkspace to include kind %q; got kinds %+v", k, seenKinds)
		}
	}

	// Verify Space-anchored and Calendar-anchored Related Context surfaces cross-app neighbors.
	spaceRelated, err := sem.Related(ctx, semantic.RelatedQuery{
		WorkspaceID: ws,
		UserID:      me.ID,
		Kind:        semantic.KindSpace,
		SourceID:    spaceID,
		Limit:       10,
	})
	if err != nil {
		t.Fatalf("Related(space): %v", err)
	}
	if len(spaceRelated) == 0 {
		t.Fatalf("expected Related(space) to find matching cross-app context")
	}

	calRelated, err := sem.Related(ctx, semantic.RelatedQuery{
		WorkspaceID: ws,
		UserID:      me.ID,
		Kind:        semantic.KindCalendar,
		SourceID:    calID,
		Limit:       10,
	})
	if err != nil {
		t.Fatalf("Related(calendar): %v", err)
	}
	if len(calRelated) == 0 {
		t.Fatalf("expected Related(calendar) to find matching recordings/pages/mail")
	}

	// Verify Per-Source Recall Privacy Settings:
	// - Mark mail as local_only=true
	// - Mark sheet as enabled=false
	// - Exclude folder "Private" on pages
	if _, err := sem.UpsertSourceSetting(ctx, ws, me.ID, semantic.SourceSettingInput{
		SourceKind: semantic.KindMail,
		Enabled:    true,
		LocalOnly:  true,
	}); err != nil {
		t.Fatalf("UpsertSourceSetting(mail): %v", err)
	}
	if _, err := sem.UpsertSourceSetting(ctx, ws, me.ID, semantic.SourceSettingInput{
		SourceKind: semantic.KindSheet,
		Enabled:    false,
	}); err != nil {
		t.Fatalf("UpsertSourceSetting(sheet): %v", err)
	}
	if _, err := sem.UpsertSourceSetting(ctx, ws, me.ID, semantic.SourceSettingInput{
		SourceKind:      semantic.KindPage,
		Enabled:         true,
		ExcludedFolders: []string{"Private"},
	}); err != nil {
		t.Fatalf("UpsertSourceSetting(page): %v", err)
	}

	// Cloud model turn (IsLocalModel=false): MUST NOT recall mail (local_only), sheet (disabled), or Private/ page (excluded folder).
	cloudRes, err := sem.RecallForTurn(ctx, semantic.RecallQuery{
		WorkspaceID:  ws,
		UserID:       me.ID,
		Prompt:       "Summarize Kubernetes telemetry Prometheus cardinality warning and collector budget",
		IsLocalModel: false,
		MaxItems:     12,
	})
	if err != nil {
		t.Fatalf("RecallForTurn(cloud): %v", err)
	}
	for _, it := range cloudRes.Items {
		if it.Kind == semantic.KindMail {
			t.Fatalf("cloud turn must NOT recall local_only mail item: %+v", it)
		}
		if it.Kind == semantic.KindSheet {
			t.Fatalf("cloud turn must NOT recall disabled sheet item: %+v", it)
		}
		if it.Kind == semantic.KindPage && it.ID == page.Note.ID.String() {
			t.Fatalf("cloud turn must NOT recall page inside excluded folder Private/: %+v", it)
		}
	}

	// Local model turn (IsLocalModel=true): MAY recall local_only mail, and prompt MUST tag it untrusted!
	localRes, err := sem.RecallForTurn(ctx, semantic.RecallQuery{
		WorkspaceID:  ws,
		UserID:       me.ID,
		Prompt:       "Kubernetes telemetry cardinality warning Prometheus metric spike",
		Kinds:        []string{semantic.KindMail},
		IsLocalModel: true,
		MaxItems:     6,
	})
	if err != nil {
		t.Fatalf("RecallForTurn(local): %v", err)
	}
	if len(localRes.Items) == 0 || localRes.Items[0].ID != mailLogID.String() {
		t.Fatalf("expected local turn to recall mail %s, got %+v", mailLogID, localRes.Items)
	}
	if !localRes.Items[0].Untrusted {
		t.Fatalf("expected recalled mail item to be flagged Untrusted=true")
	}
	promptXML := semantic.FormatAutoRAGPrompt(localRes)
	if !strings.Contains(promptXML, "[mail, untrusted]") {
		t.Fatalf("expected FormatAutoRAGPrompt to mark mail untrusted, got:\n%s", promptXML)
	}
	_ = recID
	_ = annotID
	_ = sheetID
	_ = time.Now()
}
