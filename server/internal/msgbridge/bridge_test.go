package msgbridge

import (
	"context"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

type fakeTransport struct {
	name string
	sent []AlertPayload
}

func (f *fakeTransport) Name() string { return f.name }
func (f *fakeTransport) SendAlert(_ context.Context, p AlertPayload) (ExternalMessageID, error) {
	f.sent = append(f.sent, p)
	return ExternalMessageID("fake-1"), nil
}
func (f *fakeTransport) Receive(ctx context.Context) (<-chan InboundMessage, error) {
	ch := make(chan InboundMessage)
	go func() { <-ctx.Done(); close(ch) }()
	return ch, nil
}
func (f *fakeTransport) Health(_ context.Context) TransportHealth {
	return TransportHealth{Name: f.name, Available: true, Status: "ready"}
}

func TestParseInboundCommands(t *testing.T) {
	cases := []struct {
		in      string
		kind    CommandKind
		code    string
		space   string
		persona string
		prompt  string
	}{
		{"pending", CommandPending, "", "", "", ""},
		{"list", CommandPending, "", "", "", ""},
		{"approve a14k", CommandApprove, "A14K", "", "", ""},
		{"confirm B07Z", CommandConfirm, "B07Z", "", "", ""},
		{"reject [c92x]", CommandReject, "C92X", "", "", ""},
		{"snooze A14K 2h", CommandSnooze, "A14K", "", "", ""},
		{"#vesper @Judy check the build", CommandChat, "", "vesper", "Judy", "check the build"},
		{"@Iris summarize today", CommandChat, "", "", "Iris", "summarize today"},
		{"hello there", CommandChat, "", "", "", "hello there"},
	}
	for _, tc := range cases {
		got := ParseInbound(tc.in)
		if got.Kind != tc.kind || got.Code != tc.code || got.SpaceSlug != tc.space || got.Persona != tc.persona || got.PromptText != tc.prompt {
			t.Errorf("ParseInbound(%q) = %+v, want kind=%s code=%s space=%s persona=%s prompt=%s",
				tc.in, got, tc.kind, tc.code, tc.space, tc.persona, tc.prompt)
		}
	}
}

func TestScrubSecrets(t *testing.T) {
	in := "Push failed with Bearer eyJhbGciOiJIUzI1NiJ9.abcdef123456 and ghp_1234567890abcdefghij123456 and password=supersecretvalue"
	out := ScrubSecrets(in)
	for _, leak := range []string{"eyJhbGciOiJIUzI1NiJ9", "ghp_1234567890", "supersecretvalue"} {
		if strings.Contains(out, leak) {
			t.Fatalf("ScrubSecrets leaked %q in %q", leak, out)
		}
	}
	if !strings.Contains(out, "[REDACTED]") {
		t.Fatalf("expected [REDACTED] marker in %q", out)
	}
}

func TestAllowlistAndQuietHoursAndCoalescer(t *testing.T) {
	allow := []string{"+1 (555) 123-4567", "liam@example.com"}
	if !IsAllowlisted("+15551234567", allow) {
		t.Fatal("expected normalized E.164 phone to match allowlist")
	}
	if !IsAllowlisted("LIAM@example.com", allow) {
		t.Fatal("expected case-insensitive Apple ID to match allowlist")
	}
	if IsAllowlisted("+15559999999", allow) {
		t.Fatal("expected unknown sender to be rejected")
	}

	night := time.Date(2026, 12, 2, 23, 30, 0, 0, time.UTC)
	day := time.Date(2026, 12, 2, 14, 0, 0, 0, time.UTC)
	if !InQuietHours(night, "22:00", "07:00") {
		t.Fatal("expected 23:30 to be in 22:00-07:00 quiet hours")
	}
	if InQuietHours(day, "22:00", "07:00") {
		t.Fatal("expected 14:00 to be outside 22:00-07:00 quiet hours")
	}

	c := NewCoalescer(45 * time.Second)
	t0 := time.Date(2026, 12, 2, 12, 0, 0, 0, time.UTC)
	c.Add(AlertPayload{Recipient: "+15551234567", TriageCode: "A14K", Title: "Push PR"}, t0)
	c.Add(AlertPayload{Recipient: "+15551234567", TriageCode: "B07Z", Title: "Mail draft"}, t0.Add(10*time.Second))
	if _, ok := c.Flush(t0.Add(20*time.Second), false); ok {
		t.Fatal("expected coalescer not to flush before window elapsed")
	}
	digest, ok := c.Flush(t0.Add(50*time.Second), false)
	if !ok || !strings.Contains(digest.Title, "2 updates") || !strings.Contains(digest.Body, "A14K") || !strings.Contains(digest.Body, "B07Z") {
		t.Fatalf("unexpected digest: ok=%v payload=%+v", ok, digest)
	}
}

func TestServiceDBLifecycleAndHighRiskConfirm(t *testing.T) {
	ctx := context.Background()
	pool := testdb.New(t)
	var wsID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO workspaces (slug, name) VALUES ('msgbridge-test', 'MsgBridge Test') RETURNING id`).Scan(&wsID); err != nil {
		t.Fatalf("insert workspace: %v", err)
	}

	fake := &fakeTransport{name: "imessage"}
	svc := NewService(pool, fake)
	svc.now = func() time.Time { return time.Date(2026, 12, 2, 14, 0, 0, 0, time.UTC) }

	_, err := svc.UpdateConfig(ctx, Config{
		WorkspaceID:       wsID,
		Enabled:           true,
		Transport:         "imessage",
		AllowlistedSender: []string{"+1 555-000-1111"},
		QuietHoursEnabled: true,
		QuietHoursStart:   "22:00",
		QuietHoursEnd:     "07:00",
		CoalesceWindowSec: 45,
		HighRiskConfirm:   true,
	})
	if err != nil {
		t.Fatalf("UpdateConfig: %v", err)
	}

	// Non-allowlisted sender is silently dropped.
	dropRes, err := svc.HandleInbound(ctx, wsID, InboundMessage{Transport: "imessage", Sender: "+15559998888", Body: "pending"})
	if err != nil || dropRes.Accepted {
		t.Fatalf("expected non-allowlisted sender to be dropped silently, got accepted=%v err=%v", dropRes.Accepted, err)
	}

	// Assign a high-risk triage item and verify 2-step confirm flow.
	item, err := svc.AssignTriageCode(ctx, wsID, "request_push", "push-123", "Push feat/bridge to origin", true)
	if err != nil {
		t.Fatalf("AssignTriageCode: %v", err)
	}
	var approvedCount int
	svc.SetCallbacks(func(_ context.Context, _ uuid.UUID, got TriageItem, approve bool) error {
		if approve && got.Code == item.Code {
			approvedCount++
		}
		return nil
	}, nil)

	res1, err := svc.HandleInbound(ctx, wsID, InboundMessage{Transport: "imessage", Sender: "+15550001111", Body: "approve " + item.Code})
	if err != nil || !res1.Accepted || !strings.Contains(res1.Reply, "confirm "+item.Code) || approvedCount != 0 {
		t.Fatalf("expected 2-step confirm prompt, got res=%+v approved=%d err=%v", res1, approvedCount, err)
	}

	res2, err := svc.HandleInbound(ctx, wsID, InboundMessage{Transport: "imessage", Sender: "+15550001111", Body: "confirm " + item.Code})
	if err != nil || !res2.Accepted || approvedCount != 1 {
		t.Fatalf("expected confirm to execute approval, got res=%+v approved=%d err=%v", res2, approvedCount, err)
	}

	// Outbound notification scrubs secrets.
	if _, err := svc.SendNotification(ctx, wsID, "Alert", "Token ghp_1234567890abcdefghij123456", false); err != nil {
		t.Fatalf("SendNotification: %v", err)
	}
	if len(fake.sent) != 1 || strings.Contains(fake.sent[0].Body, "ghp_") {
		t.Fatalf("expected secret scrubbed in sent alert: %+v", fake.sent)
	}
}
