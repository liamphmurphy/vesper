package httpapi

import (
	"context"
	"crypto/rand"
	"encoding/base64"
	"net/http"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/blob"
	"github.com/liamphmurphy/vesper/server/internal/mail"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
)

type composeTestIMAP struct {
	testMailIMAP
	rawMessages   map[uint32][]byte
	appendedDraft []byte
}

func (f *composeTestIMAP) FetchMessage(_ context.Context, _ string, uid uint32) ([]byte, error) {
	return f.rawMessages[uid], nil
}

func (f *composeTestIMAP) AppendDraft(_ context.Context, _ string, raw []byte) (uint32, error) {
	f.appendedDraft = append([]byte(nil), raw...)
	return 77, nil
}

type composeTestSender struct {
	sentCount int
	lastTo    []string
	lastRaw   []byte
}

func (s *composeTestSender) Send(_ context.Context, _ mail.AccountCredentials, _ string, recipients []string, raw []byte) error {
	s.sentCount++
	s.lastTo = append([]string(nil), recipients...)
	s.lastRaw = append([]byte(nil), raw...)
	return nil
}

func TestMailComposeThreadAttachmentsAndMCPFlow(t *testing.T) {
	t.Parallel()
	rawKey := make([]byte, 32)
	_, _ = rand.Read(rawKey)
	box, err := secrets.NewBox(base64.StdEncoding.EncodeToString(rawKey))
	if err != nil {
		t.Fatalf("secrets box: %v", err)
	}
	blobs := blob.NewDir(t.TempDir(), []string{"artifacts"})
	if err := blobs.EnsureBuckets(t.Context()); err != nil {
		t.Fatalf("ensure buckets: %v", err)
	}

	rawMIME := strings.Join([]string{
		"From: Julia <julia@example.com>",
		"To: liam@icloud.com",
		"Subject: Flight Itinerary & Notes",
		"Message-ID: <msg-1@example.com>",
		"Date: Tue, 01 Dec 2026 09:00:00 +0000",
		"MIME-Version: 1.0",
		"Content-Type: multipart/mixed; boundary=\"bnd1\"",
		"",
		"--bnd1",
		"Content-Type: text/html; charset=utf-8",
		"",
		"<p>See attached itinerary.</p><script>alert(1)</script>",
		"--bnd1",
		"Content-Type: text/plain; name=\"itinerary.txt\"",
		"Content-Disposition: attachment; filename=\"itinerary.txt\"",
		"",
		"SEA -> SFO Flight 42",
		"--bnd1--",
	}, "\r\n")

	imapFake := &composeTestIMAP{
		testMailIMAP: testMailIMAP{mailboxes: []mail.Mailbox{{Name: "INBOX"}, {Name: "Drafts"}}},
		rawMessages:  map[uint32][]byte{101: []byte(rawMIME)},
	}
	smtpFake := &composeTestSender{}

	e := newChatEnvServer(t, nil, func(s *Server) {
		s.Secrets = &secrets.Service{Q: s.Q, Box: box}
		s.Blobs = blobs
		s.ArtifactBucket = "artifacts"
		s.Mail = &mail.Service{
			Pool:       s.Pool,
			Q:          s.Q,
			Box:        box,
			NewIMAP:    func(context.Context, mail.AccountCredentials) (mail.Client, error) { return imapFake, nil },
			NewCardDAV: func() mail.ContactsFetcher { return testMailCardDAV{} },
			NewSender:  func() mail.Sender { return smtpFake },
		}
	})

	// Configure mail account + SMTP.
	e.want("PUT", "/mail/account", map[string]any{
		"email":     "liam@icloud.com",
		"password":  "abcd-efgh-ijkl-mnop",
		"imap_host": "imap.mail.me.com",
		"imap_port": 993,
		"enabled":   true,
	}, http.StatusOK)

	smtpCfg := e.want("GET", "/mail/smtp", nil, http.StatusOK)
	if smtpCfg["effective_host"] != "smtp.mail.me.com" {
		t.Fatalf("expected iCloud default SMTP host, got %v", smtpCfg)
	}

	// 1. Read thread via HTTP -> script tag stripped and attachment listed.
	thread := e.want("GET", "/mail/messages/INBOX/101", nil, http.StatusOK)
	msgs := thread["messages"].([]any)
	if len(msgs) != 1 {
		t.Fatalf("expected 1 message, got %v", msgs)
	}
	msg0 := msgs[0].(map[string]any)
	if strings.Contains(msg0["html_body"].(string), "<script") {
		t.Fatalf("expected sanitized HTML without <script>, got %v", msg0["html_body"])
	}
	atts := msg0["attachments"].([]any)
	if len(atts) != 1 {
		t.Fatalf("expected 1 attachment, got %v", atts)
	}
	partID := atts[0].(map[string]any)["part_id"].(string)

	// 2. Persona MCP tools: mail_read_thread, mail_extract_attachment, mail_propose_draft.
	chat := e.want("POST", "/chats", map[string]any{"title": "Travel mail"}, http.StatusCreated)
	token := e.canvasToken(uuid.MustParse(chat["id"].(string)))

	code, readOut := e.tool(token, "mail_read_thread", map[string]any{"folder": "INBOX", "uid": 101})
	if code != 200 || !strings.Contains(readOut["framed_content"].(string), "BEGIN UNTRUSTED EXTERNAL EMAIL DATA") {
		t.Fatalf("mail_read_thread %d %v", code, readOut)
	}

	code, attOut := e.tool(token, "mail_extract_attachment", map[string]any{
		"folder":  "INBOX",
		"uid":     101,
		"part_id": partID,
		"title":   "Flight 42 Itinerary",
	})
	if code != 200 || attOut["library_item_id"] == "" {
		t.Fatalf("mail_extract_attachment %d %v", code, attOut)
	}

	code, draftOut := e.tool(token, "mail_propose_draft", map[string]any{
		"to":          []string{"julia@example.com"},
		"subject":     "Re: Flight Itinerary & Notes",
		"body_text":   "Thanks Julia, got the itinerary!",
		"in_reply_to": "<msg-1@example.com>",
		"reason":      "Confirm receipt of itinerary",
	})
	if code != 200 || draftOut["status"] != "pending_approval" {
		t.Fatalf("mail_propose_draft %d %v", code, draftOut)
	}
	if smtpFake.sentCount != 0 {
		t.Fatalf("mail_propose_draft must NEVER send email directly")
	}
	draftID := draftOut["draft_id"].(string)

	// 3. Approve draft with mode="send" -> SMTP invoked once.
	sent := e.want("POST", "/mail/drafts/"+draftID+"/approve", map[string]any{"mode": "send"}, http.StatusOK)
	if sent["status"] != "sent" || smtpFake.sentCount != 1 {
		t.Fatalf("expected sent draft (count=1), got status=%v count=%d", sent["status"], smtpFake.sentCount)
	}

	// 4. Create second draft and approve with mode="imap_draft" -> appended to IMAP Drafts, not sent.
	draft2 := e.want("POST", "/mail/drafts", map[string]any{
		"to":        []string{"julia@example.com"},
		"subject":   "Follow-up",
		"body_text": "Holding as IMAP draft",
	}, http.StatusCreated)
	saved := e.want("POST", "/mail/drafts/"+draft2["id"].(string)+"/approve", map[string]any{"mode": "imap_draft"}, http.StatusOK)
	if saved["status"] != "saved_to_imap" || len(imapFake.appendedDraft) == 0 || smtpFake.sentCount != 1 {
		t.Fatalf("expected saved_to_imap without extra SMTP send, got %v", saved)
	}
}
