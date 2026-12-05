package httpapi

import (
	"context"
	"crypto/rand"
	"encoding/base64"
	"net/http"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/mail"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
)

type syncTestIMAP struct {
	testMailIMAP
	folderMsgs map[string][]mail.MessageSummary
}

func (f *syncTestIMAP) FetchFolderMessages(_ context.Context, folder string, _ int) ([]mail.MessageSummary, error) {
	return append([]mail.MessageSummary(nil), f.folderMsgs[folder]...), nil
}

func (f *syncTestIMAP) SetMessageFlags(_ context.Context, _ string, _ uint32, _, _ *bool) error {
	return nil
}

func TestMailClientAccountsSyncRadarAndMCPFlow(t *testing.T) {
	t.Parallel()
	rawKey := make([]byte, 32)
	_, _ = rand.Read(rawKey)
	box, err := secrets.NewBox(base64.StdEncoding.EncodeToString(rawKey))
	if err != nil {
		t.Fatalf("secrets box: %v", err)
	}

	imapFake := &syncTestIMAP{
		testMailIMAP: testMailIMAP{
			mailboxes: []mail.Mailbox{
				{Name: "INBOX", Messages: 2, Unseen: 1},
				{Name: "Archive", Messages: 10, Unseen: 0},
			},
		},
		folderMsgs: map[string][]mail.MessageSummary{
			"INBOX": {
				{
					UID:                 201,
					UIDValidity:         1,
					MessageID:           "<m201@vendor.io>",
					FromEmail:           "digest@substack.example",
					FromName:            "Systems Weekly",
					Subject:             "Systems Weekly #42",
					Snippet:             "Raft, io_uring, and NVMe queues",
					ReceivedAt:          time.Now().UTC().Add(-2 * time.Hour),
					ListUnsubscribe:     true,
					ListUnsubscribeURL:  "https://substack.example/unsub/42",
					ListUnsubscribePost: "List-Unsubscribe=One-Click",
				},
				{
					UID:         202,
					UIDValidity: 1,
					MessageID:   "<m202@partner.dev>",
					FromEmail:   "julia@partner.dev",
					FromName:    "Julia",
					Subject:     "Q4 Roadmap Signoff",
					Snippet:     "Can we finalize by Thursday?",
					ReceivedAt:  time.Now().UTC().Add(-15 * time.Minute),
				},
			},
		},
	}

	e := newChatEnvServer(t, nil, func(s *Server) {
		s.Secrets = &secrets.Service{Q: s.Q, Box: box}
		s.Mail = &mail.Service{
			Pool:       s.Pool,
			Q:          s.Q,
			Box:        box,
			NewIMAP:    func(context.Context, mail.AccountCredentials) (mail.Client, error) { return imapFake, nil },
			NewCardDAV: func() mail.ContactsFetcher { return testMailCardDAV{} },
			NewSender:  func() mail.Sender { return &composeTestSender{} },
		}
	})

	// 1. Provider presets.
	presets := e.want("GET", "/mail/providers", nil, http.StatusOK)
	if len(presets["providers"].([]any)) < 4 {
		t.Fatalf("expected provider presets, got %v", presets)
	}

	// 2. Create two accounts (multi-account).
	acct1 := e.want("POST", "/mail/accounts", map[string]any{
		"email":        "liam@icloud.com",
		"display_name": "Personal",
		"provider":     "icloud",
		"password":     "app-pw-1",
		"is_primary":   true,
	}, http.StatusCreated)
	acct1ID := acct1["id"].(string)

	acct2 := e.want("POST", "/mail/accounts", map[string]any{
		"email":        "liam@fastmail.example",
		"display_name": "Fastmail",
		"provider":     "fastmail",
		"password":     "app-pw-2",
	}, http.StatusCreated)
	if acct2["id"].(string) == acct1ID {
		t.Fatalf("expected distinct second account")
	}

	accounts := e.want("GET", "/mail/accounts", nil, http.StatusOK)["accounts"].([]any)
	if len(accounts) != 2 {
		t.Fatalf("expected 2 accounts, got %d", len(accounts))
	}

	// 3. Sync primary account and browse local cached messages.
	syncRes := e.want("POST", "/mail/accounts/"+acct1ID+"/sync", nil, http.StatusOK)
	if int(syncRes["messages_synced"].(float64)) != 2 {
		t.Fatalf("expected 2 synced messages, got %v", syncRes)
	}
	msgs := e.want("GET", "/mail/messages?folder=INBOX&q=Roadmap", nil, http.StatusOK)["messages"].([]any)
	if len(msgs) != 1 {
		t.Fatalf("expected 1 search hit, got %v", msgs)
	}

	// 4. Create a Waiting-For tracker (past due) and verify due radar surfaces it.
	pastDue := time.Now().UTC().Add(-10 * time.Minute).Format(time.RFC3339)
	fu := e.want("POST", "/mail/followups", map[string]any{
		"account_id":         acct1ID,
		"kind":               "waiting_for",
		"folder":             "INBOX",
		"imap_uid":           202,
		"message_id":         "<m202@partner.dev>",
		"subject":            "Q4 Roadmap Signoff",
		"counterparty_email": "julia@partner.dev",
		"counterparty_name":  "Julia",
		"due_at":             pastDue,
	}, http.StatusCreated)
	if fu["id"].(string) == "" {
		t.Fatalf("expected followup id")
	}
	dueList := e.want("GET", "/mail/followups/due", nil, http.StatusOK)["followups"].([]any)
	if len(dueList) != 1 {
		t.Fatalf("expected 1 due followup, got %v", dueList)
	}

	// 5. Newsletter digest + sender screener + SSRF-blocked unsubscribe rejection.
	digest := e.want("GET", "/mail/newsletters/digest", nil, http.StatusOK)
	if len(digest["groups"].([]any)) != 1 {
		t.Fatalf("expected 1 newsletter group, got %v", digest)
	}
	e.want("POST", "/mail/unsubscribe", map[string]any{
		"sender_email":    "bad@local.test",
		"unsubscribe_url": "http://127.0.0.1/unsub",
		"dry_run":         false,
	}, http.StatusUnprocessableEntity)

	// 6. Persona MCP tools: mail_list_messages, mail_track_followup, mail_propose_unsubscribe.
	chat := e.want("POST", "/chats", map[string]any{"title": "Inbox check"}, http.StatusCreated)
	token := e.canvasToken(uuid.MustParse(chat["id"].(string)))
	code, listed := e.tool(token, "mail_list_messages", map[string]any{"query": "Systems"})
	if code != 200 || listed["security_note"] == nil {
		t.Fatalf("mail_list_messages %d %v", code, listed)
	}
	code, tracked := e.tool(token, "mail_track_followup", map[string]any{
		"subject":            "Contract Review",
		"counterparty_email": "legal@example.com",
		"due_at":             time.Now().UTC().Add(48 * time.Hour).Format(time.RFC3339),
	})
	if code != 200 || tracked["followup"] == nil {
		t.Fatalf("mail_track_followup %d %v", code, tracked)
	}
	code, unsub := e.tool(token, "mail_propose_unsubscribe", map[string]any{
		"sender_email":    "digest@substack.example",
		"unsubscribe_url": "https://substack.example/unsub/42",
	})
	proposal, _ := unsub["proposal"].(map[string]any)
	if code != 200 || proposal["executed"] != false || proposal["method"] != "dry_run" {
		t.Fatalf("mail_propose_unsubscribe %d %v", code, unsub)
	}
}
