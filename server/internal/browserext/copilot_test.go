package browserext

import (
	"context"
	"encoding/base64"
	"errors"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestClassifyActionGate(t *testing.T) {
	tests := []struct {
		name       string
		originHost string
		currentURL string
		kind       string
		el         *CoPilotElement
		targetURL  string
		text       string
		wantReason string
	}{
		{
			name:       "file upload input",
			originHost: "example.com",
			currentURL: "https://example.com/upload",
			kind:       "click",
			el:         &CoPilotElement{ID: 1, Tag: "input", Type: "file", Label: "Resume", InForm: true},
			wantReason: GateFileUpload,
		},
		{
			name:       "file upload explicit gated_reason",
			originHost: "example.com",
			currentURL: "https://example.com/upload",
			kind:       "click",
			el:         &CoPilotElement{ID: 2, Tag: "button", Label: "Attach", GatedReason: GateFileUpload},
			wantReason: GateFileUpload,
		},
		{
			name:       "form submit input type=submit",
			originHost: "example.com",
			currentURL: "https://example.com/form",
			kind:       "click",
			el:         &CoPilotElement{ID: 3, Tag: "input", Type: "submit", Label: "Save", InForm: true},
			wantReason: GateFormSubmit,
		},
		{
			name:       "form submit input type=image",
			originHost: "example.com",
			currentURL: "https://example.com/form",
			kind:       "click",
			el:         &CoPilotElement{ID: 30, Tag: "input", Type: "image", Label: "Save Item", InForm: true},
			wantReason: GateFormSubmit,
		},
		{
			name:       "form submit default button inside form",
			originHost: "example.com",
			currentURL: "https://example.com/form",
			kind:       "click",
			el:         &CoPilotElement{ID: 4, Tag: "button", Type: "", Label: "Continue", InForm: true},
			wantReason: GateFormSubmit,
		},
		{
			name:       "non-submit button inside form is safe",
			originHost: "example.com",
			currentURL: "https://example.com/form",
			kind:       "click",
			el:         &CoPilotElement{ID: 5, Tag: "button", Type: "button", Label: "Show options", InForm: true},
			wantReason: "",
		},
		{
			name:       "type with newline triggers form_submit",
			originHost: "example.com",
			currentURL: "https://example.com/search",
			kind:       "type",
			el:         &CoPilotElement{ID: 6, Tag: "input", Type: "text", Label: "Search"},
			text:       "vesper\n",
			wantReason: GateFormSubmit,
		},
		{
			name:       "type with newline in textarea does not trigger form_submit",
			originHost: "example.com",
			currentURL: "https://example.com/edit",
			kind:       "type",
			el:         &CoPilotElement{ID: 60, Tag: "textarea", Label: "Description"},
			text:       "<p>Line 1</p>\n<p>Line 2</p>",
			wantReason: "",
		},
		{
			name:       "navigate to external host",
			originHost: "example.com",
			currentURL: "https://example.com/home",
			kind:       "navigate",
			targetURL:  "https://other-site.org/checkout",
			wantReason: GateExternalNavigation,
		},
		{
			name:       "click link to external host",
			originHost: "docs.example.com",
			currentURL: "https://docs.example.com/guide",
			kind:       "click",
			el:         &CoPilotElement{ID: 7, Tag: "a", Label: "External partner", Href: "https://partner.net/offer"},
			wantReason: GateExternalNavigation,
		},
		{
			name:       "click relative link on same origin is safe",
			originHost: "example.com",
			currentURL: "https://www.example.com/docs/intro",
			kind:       "click",
			el:         &CoPilotElement{ID: 8, Tag: "a", Label: "Next section", Href: "/docs/setup"},
			wantReason: "",
		},
		{
			name:       "click subdomain of origin is safe",
			originHost: "example.com",
			currentURL: "https://example.com/home",
			kind:       "click",
			el:         &CoPilotElement{ID: 9, Tag: "a", Label: "API Reference", Href: "https://docs.example.com/api"},
			wantReason: "",
		},
		{
			name:       "localhost link to different port requires approval",
			originHost: "localhost",
			currentURL: "http://localhost:3000/app",
			kind:       "click",
			el:         &CoPilotElement{ID: 91, Tag: "a", Label: "Local API", Href: "http://localhost:8000/api/v1/health"},
			wantReason: GateExternalNavigation,
		},
		{
			name:       "localhost navigate to different port requires approval",
			originHost: "localhost",
			currentURL: "http://localhost:3000/app",
			kind:       "navigate",
			targetURL:  "http://localhost:8080/admin",
			wantReason: GateExternalNavigation,
		},
		{
			name:       "127.0.0.1 navigate to different port requires approval",
			originHost: "127.0.0.1",
			currentURL: "http://127.0.0.1:3000/app",
			kind:       "navigate",
			targetURL:  "http://127.0.0.1:9000/",
			wantReason: GateExternalNavigation,
		},
		{
			name:       "localhost port 3000 to implicit port 80 requires approval",
			originHost: "localhost",
			currentURL: "http://localhost:3000/app",
			kind:       "click",
			el:         &CoPilotElement{ID: 92, Tag: "a", Label: "Default Port", Href: "http://localhost/admin"},
			wantReason: GateExternalNavigation,
		},
		{
			name:       "localhost subdomain requires approval",
			originHost: "localhost",
			currentURL: "http://localhost:3000/app",
			kind:       "click",
			el:         &CoPilotElement{ID: 93, Tag: "a", Label: "Subdomain", Href: "http://admin.localhost:3000/"},
			wantReason: GateExternalNavigation,
		},
		{
			name:       "localhost same port relative link is safe",
			originHost: "localhost",
			currentURL: "http://localhost:3000/app",
			kind:       "click",
			el:         &CoPilotElement{ID: 94, Tag: "a", Label: "Details", Href: "/settings"},
			wantReason: "",
		},
		{
			name:       "localhost same port absolute link is safe",
			originHost: "localhost",
			currentURL: "http://localhost:3000/app",
			kind:       "click",
			el:         &CoPilotElement{ID: 95, Tag: "a", Label: "Other Page", Href: "http://localhost:3000/other"},
			wantReason: "",
		},
		{
			name:       "http to https upgrade on same non-loopback host is safe",
			originHost: "example.com",
			currentURL: "http://example.com/home",
			kind:       "click",
			el:         &CoPilotElement{ID: 96, Tag: "a", Label: "Secure", Href: "https://example.com/home"},
			wantReason: "",
		},
		{
			name:       "non-loopback custom port switch requires approval",
			originHost: "example.com",
			currentURL: "https://example.com:8443/app",
			kind:       "navigate",
			targetURL:  "https://example.com:9000/admin",
			wantReason: GateExternalNavigation,
		},
		{
			name:       "destructive buy button",
			originHost: "shop.example.com",
			currentURL: "https://shop.example.com/cart",
			kind:       "click",
			el:         &CoPilotElement{ID: 10, Tag: "button", Type: "button", Label: "Place Order"},
			wantReason: GateDestructiveAction,
		},
		{
			name:       "destructive delete link",
			originHost: "app.example.com",
			currentURL: "https://app.example.com/settings",
			kind:       "click",
			el:         &CoPilotElement{ID: 11, Tag: "button", Type: "button", Label: "Delete project"},
			wantReason: GateDestructiveAction,
		},
		{
			name:       "destructive sign out button",
			originHost: "app.example.com",
			currentURL: "https://app.example.com/account",
			kind:       "click",
			el:         &CoPilotElement{ID: 12, Tag: "a", Label: "Sign Out", Href: "/logout"},
			wantReason: GateDestructiveAction,
		},
		{
			name:       "whole-word check does not false-positive on display",
			originHost: "app.example.com",
			currentURL: "https://app.example.com/view",
			kind:       "click",
			el:         &CoPilotElement{ID: 13, Tag: "button", Type: "button", Label: "Display details"},
			wantReason: "",
		},
		{
			name:       "safe scroll action",
			originHost: "example.com",
			currentURL: "https://example.com/docs",
			kind:       "scroll",
			wantReason: "",
		},
	}

	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			reason, summary := ClassifyActionGate(tc.originHost, tc.currentURL, tc.kind, tc.el, tc.targetURL, tc.text)
			if reason != tc.wantReason {
				t.Fatalf("ClassifyActionGate() reason = %q (summary %q), want %q", reason, summary, tc.wantReason)
			}
			if tc.wantReason != "" && strings.TrimSpace(summary) == "" {
				t.Fatalf("expected non-empty summary for gate %q", tc.wantReason)
			}
		})
	}
}

func TestIsSensitiveInput(t *testing.T) {
	sensitive := []*CoPilotElement{
		{ID: 1, Tag: "input", Type: "password", Label: "Your secret"},
		{ID: 2, Tag: "input", Type: "text", Sensitive: true, Label: "Code"},
		{ID: 3, Tag: "input", Type: "text", Label: "Card Number"},
		{ID: 4, Tag: "input", Type: "text", Placeholder: "Enter CVV"},
		{ID: 5, Tag: "input", Type: "text", Label: "SSN"},
		{ID: 6, Tag: "input", Type: "text", Label: "Passcode"},
		{ID: 7, Tag: "input", Type: "text", Label: "api_key"},
		{ID: 8, Tag: "input", Type: "text", Placeholder: "card-number"},
		{ID: 9, Tag: "input", Type: "text", Label: "security_code"},
		{ID: 10, Tag: "input", Type: "text", Label: "credit_card"},
	}
	for _, el := range sensitive {
		if !IsSensitiveInput(el) {
			t.Errorf("expected IsSensitiveInput(%+v) = true", el)
		}
	}

	safe := []*CoPilotElement{
		nil,
		{ID: 10, Tag: "input", Type: "search", Label: "Search articles"},
		{ID: 11, Tag: "input", Type: "text", Placeholder: "Filter by name"},
		{ID: 12, Tag: "textarea", Label: "Comment"},
	}
	for _, el := range safe {
		if IsSensitiveInput(el) {
			t.Errorf("expected IsSensitiveInput(%+v) = false", el)
		}
	}
}

func seedCoPilotFixture(t *testing.T) (*Service, uuid.UUID, uuid.UUID, uuid.UUID) {
	t.Helper()
	pool := testdb.New(t)
	q := store.New(pool)
	ctx := context.Background()

	var wsID, userID, agentID, chatID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO workspaces (name, slug) VALUES ('Test', 'test-' || gen_random_uuid()::text) RETURNING id`).Scan(&wsID); err != nil {
		t.Fatal(err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO users (workspace_id, name, email, initials, password_hash) VALUES ($1, 'Liam', 'liam@example.com', 'LM', 'x') RETURNING id`, wsID).Scan(&userID); err != nil {
		t.Fatal(err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Assistant', 'assistant') RETURNING id`, wsID).Scan(&agentID); err != nil {
		t.Fatal(err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, effort) VALUES ($1, 'Co-Pilot Test Chat', $2, $3, 'codex', 'm', 'high') RETURNING id`, wsID, userID, agentID).Scan(&chatID); err != nil {
		t.Fatal(err)
	}
	return &Service{Pool: pool, Q: q}, wsID, userID, chatID
}

func TestCoPilotDBLifecycle(t *testing.T) {
	ctx := context.Background()
	svc, ws, userID, chatID := seedCoPilotFixture(t)

	// 1. Never-share URL refused before enabling Co-Pilot.
	if _, err := svc.SetCoPilot(ctx, ws, userID, chatID, true, false, "", nil, "tab-1", "https://www.paypal.com/myaccount", "PayPal"); !errors.Is(err, ErrNotShareable) {
		t.Fatalf("expected ErrNotShareable for paypal.com, got %v", err)
	}

	// 2. Enable Co-Pilot on a new tab.
	st, err := svc.SetCoPilot(ctx, ws, userID, chatID, true, false, "", nil, "tab-1", "https://www.example.com/docs", "Example Docs")
	if err != nil {
		t.Fatalf("SetCoPilot enable: %v", err)
	}
	if !st.Enabled || st.Paused || st.OriginHost != "example.com" || st.TabID != "tab-1" {
		t.Fatalf("unexpected CoPilotState: %+v", st)
	}

	// 3. Enqueue a gated command -> awaiting_approval -> approve -> submit result.
	cmd, err := svc.EnqueueCoPilotCommand(ctx, ws, userID, chatID, nil, "click", map[string]any{"mark_id": 1}, GateFormSubmit, "Submit form")
	if err != nil {
		t.Fatalf("EnqueueCoPilotCommand: %v", err)
	}
	if cmd.Status != CmdAwaitingApproval {
		t.Fatalf("status = %q, want awaiting_approval", cmd.Status)
	}

	sessions, pending, err := svc.ListPendingCoPilot(ctx, ws, userID, "tab-1")
	if err != nil || len(sessions) != 1 || len(pending) != 1 || pending[0].ID != cmd.ID {
		t.Fatalf("ListPendingCoPilot = (%+v, %+v, %v)", sessions, pending, err)
	}

	decided, err := svc.DecideCoPilotCommand(ctx, userID, cmd.ID, true, "")
	if err != nil || decided.Status != CmdApproved {
		t.Fatalf("DecideCoPilotCommand approve = (%+v, %v)", decided, err)
	}

	jpeg := append([]byte{0xFF, 0xD8, 0xFF, 0xE0}, []byte("fake-jpeg")...)
	completed, err := svc.SubmitCoPilotResult(ctx, userID, cmd.ID, CoPilotCommandResultInput{
		OK:            true,
		URL:           "https://www.example.com/docs/next",
		Title:         "Next Page",
		Text:          "Hello world",
		Screenshot:    base64.StdEncoding.EncodeToString(jpeg),
		Elements:      []CoPilotElement{{ID: 1, Tag: "button", Label: "Continue"}},
		ActionSummary: "Clicked Submit",
	})
	if err != nil || completed.Status != CmdCompleted {
		t.Fatalf("SubmitCoPilotResult = (%+v, %v)", completed, err)
	}

	// 4. CAPTCHA auto-pause + cancel sibling commands.
	obs1, err := svc.EnqueueCoPilotCommand(ctx, ws, userID, chatID, nil, "observe", map[string]any{}, "", "")
	if err != nil {
		t.Fatalf("enqueue obs1: %v", err)
	}
	obs2, err := svc.EnqueueCoPilotCommand(ctx, ws, userID, chatID, nil, "scroll", map[string]any{"delta_y": 200}, "", "")
	if err != nil {
		t.Fatalf("enqueue obs2: %v", err)
	}
	if _, err := svc.SubmitCoPilotResult(ctx, userID, obs1.ID, CoPilotCommandResultInput{
		OK:              true,
		URL:             "https://www.example.com/challenge",
		Title:           "Verify you are human",
		CaptchaDetected: true,
		CaptchaReason:   "Cloudflare Turnstile",
	}); err != nil {
		t.Fatalf("SubmitCoPilotResult captcha: %v", err)
	}
	sibling, err := svc.GetCoPilotCommand(ctx, userID, obs2.ID)
	if err != nil || sibling.Status != CmdCanceled {
		t.Fatalf("sibling after CAPTCHA = (%+v, %v), want canceled", sibling, err)
	}
	if _, err := svc.EnqueueCoPilotCommand(ctx, ws, userID, chatID, nil, "observe", nil, "", ""); err == nil || !strings.Contains(err.Error(), "CAPTCHA") {
		t.Fatalf("expected CAPTCHA pause error on enqueue, got %v", err)
	}

	// 5. Resume via TakeOverCoPilot(resume=true), then TakeOver(resume=false) cancels pending.
	resumed, err := svc.TakeOverCoPilot(ctx, ws, userID, &st.ShareID, nil, "", true)
	if err != nil || resumed.Paused {
		t.Fatalf("TakeOver resume = (%+v, %v)", resumed, err)
	}
	gated2, err := svc.EnqueueCoPilotCommand(ctx, ws, userID, chatID, nil, "click", map[string]any{"mark_id": 1}, GateDestructiveAction, "Buy")
	if err != nil {
		t.Fatalf("enqueue gated2: %v", err)
	}
	taken, err := svc.TakeOverCoPilot(ctx, ws, userID, nil, &chatID, "", false)
	if err != nil || !taken.Paused || taken.PauseReason != PauseTakeOver {
		t.Fatalf("TakeOver pause = (%+v, %v)", taken, err)
	}
	afterTakeOver, err := svc.GetCoPilotCommand(ctx, userID, gated2.ID)
	if err != nil || afterTakeOver.Status != CmdCanceled {
		t.Fatalf("gated2 after takeover = (%+v, %v), want canceled", afterTakeOver, err)
	}

	// 6. Resume, then never-share URL in SubmitCoPilotResult auto-revokes the share.
	if _, err := svc.TakeOverCoPilot(ctx, ws, userID, &st.ShareID, nil, "", true); err != nil {
		t.Fatalf("resume before never-share: %v", err)
	}
	obs3, err := svc.EnqueueCoPilotCommand(ctx, ws, userID, chatID, nil, "observe", nil, "", "")
	if err != nil {
		t.Fatalf("enqueue obs3: %v", err)
	}
	revokedCmd, err := svc.SubmitCoPilotResult(ctx, userID, obs3.ID, CoPilotCommandResultInput{
		OK:  true,
		URL: "https://accounts.google.com/signin",
	})
	if err != nil {
		t.Fatalf("SubmitCoPilotResult never-share: %v", err)
	}
	if revokedCmd.Status != CmdCanceled {
		t.Fatalf("revokedCmd.Status = %q, want canceled", revokedCmd.Status)
	}
	sh, err := svc.Q.GetBrowserShare(ctx, store.GetBrowserShareParams{ID: st.ShareID, UserID: userID})
	if err != nil || sh.StoppedAt == nil || sh.StopReason != StopNeverShare || sh.CopilotEnabled {
		t.Fatalf("share after never-share navigation = (%+v, %v)", sh, err)
	}
}

func TestCoPilotUpgradesPageShareAndPreservesElementsOnFailure(t *testing.T) {
	ctx := context.Background()
	svc, ws, userID, chatID := seedCoPilotFixture(t)

	// Start a read-only share scoped to a single page ("until: page").
	sh, err := svc.Start(ctx, ws, userID, StartInput{
		ChatID:            chatID,
		TabID:             "tab-page-upgrade",
		Until:             "page",
		IncludeScreenshot: false,
		Snapshot: Snapshot{
			URL:   "https://www.dndbeyond.com/homebrew/creations/magic-items/123/edit",
			Title: "Edit Magic Item",
			Text:  "Item form",
		},
	})
	if err != nil {
		t.Fatalf("Start share: %v", err)
	}

	// Enabling Co-Pilot on that existing share must upgrade until='stop' so same-site
	// navigation (e.g. clicking Add a Modifier) does not terminate Co-Pilot with left_page.
	if _, err := svc.SetCoPilot(ctx, ws, userID, chatID, true, false, "", &sh.ID, sh.TabID, sh.Url, sh.Title); err != nil {
		t.Fatalf("SetCoPilot enable: %v", err)
	}
	updated, err := svc.Update(ctx, userID, sh.ID, Snapshot{
		URL:   "https://www.dndbeyond.com/homebrew/creations/magic-items/123/modifier/create/0",
		Title: "Add a Modifier",
		Text:  "Modifier form",
	})
	if err != nil {
		t.Fatalf("Update on same-site navigation after enabling Co-Pilot failed: %v", err)
	}
	if updated.Until != "stop" || !updated.CopilotEnabled || updated.StoppedAt != nil {
		t.Fatalf("share after Co-Pilot enable + navigation = %+v, want until=stop and copilot_enabled=true", updated)
	}

	// Seed Set-of-Mark elements via an observe result.
	obsCmd, err := svc.EnqueueCoPilotCommand(ctx, ws, userID, chatID, nil, "observe", map[string]any{"max_elements": 150}, "", "")
	if err != nil {
		t.Fatalf("enqueue observe: %v", err)
	}
	if _, err := svc.SubmitCoPilotResult(ctx, userID, obsCmd.ID, CoPilotCommandResultInput{
		OK:    true,
		URL:   updated.Url,
		Title: updated.Title,
		Text:  "Modifier form text",
		Elements: []CoPilotElement{
			{ID: 1, Tag: "a", Label: "Modifier Type"},
			{ID: 2, Tag: "button", Label: "Save"},
		},
	}); err != nil {
		t.Fatalf("submit observe: %v", err)
	}

	// A failed action reporting empty elements/text must NOT wipe the share's existing som_elements.
	failCmd, err := svc.EnqueueCoPilotCommand(ctx, ws, userID, chatID, nil, "select", map[string]any{"mark_id": 1, "value": "Missing"}, "", "")
	if err != nil {
		t.Fatalf("enqueue failed select: %v", err)
	}
	if _, err := svc.SubmitCoPilotResult(ctx, userID, failCmd.ID, CoPilotCommandResultInput{
		OK:    false,
		URL:   updated.Url,
		Title: updated.Title,
		Error: `Option "Missing" not found in [1]`,
	}); err != nil {
		t.Fatalf("submit failed select: %v", err)
	}
	_, elements, err := svc.GetActiveCoPilotShare(ctx, userID, chatID)
	if err != nil {
		t.Fatalf("GetActiveCoPilotShare after failed action: %v", err)
	}
	if len(elements) != 2 {
		t.Fatalf("existing som_elements wiped after failed action: got %d elements, want 2", len(elements))
	}

	// LatestCoPilotMaxElements returns the share's last requested max_elements (150).
	gotMax, err := svc.LatestCoPilotMaxElements(ctx, userID, sh.ID)
	if err != nil || gotMax != 150 {
		t.Fatalf("LatestCoPilotMaxElements = (%d, %v), want (150, nil)", gotMax, err)
	}

	// CancelCoPilotCommand cancels a pending/awaiting_approval command and ignores completed ones.
	staleCmd, err := svc.EnqueueCoPilotCommand(ctx, ws, userID, chatID, nil, "click", map[string]any{"mark_id": 2}, GateFormSubmit, "Save")
	if err != nil {
		t.Fatalf("enqueue staleCmd: %v", err)
	}
	canceled, err := svc.CancelCoPilotCommand(ctx, userID, staleCmd.ID, "timed out")
	if err != nil || !canceled {
		t.Fatalf("CancelCoPilotCommand(pending) = (%v, %v), want (true, nil)", canceled, err)
	}
	reloaded, err := svc.GetCoPilotCommand(ctx, userID, staleCmd.ID)
	if err != nil || reloaded.Status != CmdCanceled {
		t.Fatalf("staleCmd after cancel = (%+v, %v), want canceled", reloaded, err)
	}
	canceledCompleted, err := svc.CancelCoPilotCommand(ctx, userID, obsCmd.ID, "late")
	if err != nil || canceledCompleted {
		t.Fatalf("CancelCoPilotCommand(completed) = (%v, %v), want (false, nil)", canceledCompleted, err)
	}
}
