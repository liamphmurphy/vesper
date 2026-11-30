package mail

import (
	"context"
	"slices"
	"strings"
	"testing"
	"time"
)

type flagUpdateCall struct {
	folder  string
	uid     uint32
	seen    *bool
	flagged *bool
}

type syncFakeIMAP struct {
	fakeIMAP
	folderMessages map[string][]MessageSummary
	flagUpdates    []flagUpdateCall
}

func (f *syncFakeIMAP) FetchFolderMessages(_ context.Context, folder string, limit int) ([]MessageSummary, error) {
	msgs := slices.Clone(f.folderMessages[folder])
	if limit > 0 && len(msgs) > limit {
		msgs = msgs[:limit]
	}
	return msgs, nil
}

func (f *syncFakeIMAP) SetMessageFlags(_ context.Context, folder string, uid uint32, seen *bool, flagged *bool) error {
	f.flagUpdates = append(f.flagUpdates, flagUpdateCall{
		folder:  folder,
		uid:     uid,
		seen:    seen,
		flagged: flagged,
	})
	return nil
}

func TestProviderPresetsAndMultiAccountCRUD(t *testing.T) {
	ctx := context.Background()
	_, svc, ws, user, _, _ := setupTestEnv(t)

	presets := ProviderPresets()
	if len(presets) != 5 {
		t.Fatalf("expected 5 provider presets, got %d", len(presets))
	}
	presetIDs := map[string]ProviderPreset{}
	for _, p := range presets {
		presetIDs[p.ID] = p
	}
	if presetIDs[ProviderGmailOAuth].AuthMode != AuthModeOAuth2 {
		t.Fatalf("expected gmail_oauth preset to default to oauth2, got %q", presetIDs[ProviderGmailOAuth].AuthMode)
	}
	if presetIDs[ProviderFastmail].IMAPHost != "imap.fastmail.com" {
		t.Fatalf("unexpected fastmail host: %+v", presetIDs[ProviderFastmail])
	}

	// Create first account (automatically primary).
	a1, err := svc.CreateAccount(ctx, ws, user, CreateAccountInput{
		DisplayName: "Personal iCloud",
		Provider:    ProviderICloud,
		Email:       "liam@icloud.com",
		Password:    "app-pass-1",
	})
	if err != nil {
		t.Fatalf("create account 1: %v", err)
	}
	if !a1.IsPrimary || a1.IMAPHost != "imap.mail.me.com" || a1.SMTPHost != "smtp.mail.me.com" {
		t.Fatalf("unexpected account 1: %+v", a1)
	}

	// Create second account (Gmail XOAUTH2, non-primary).
	a2, err := svc.CreateAccount(ctx, ws, user, CreateAccountInput{
		DisplayName: "Work Gmail",
		Provider:    ProviderGmailOAuth,
		Email:       "liam@work.example.com",
		Password:    "ya29.access-token",
	})
	if err != nil {
		t.Fatalf("create account 2: %v", err)
	}
	if a2.IsPrimary || a2.AuthMode != AuthModeOAuth2 || a2.IMAPHost != "imap.gmail.com" {
		t.Fatalf("unexpected account 2: %+v", a2)
	}

	// List returns primary first.
	accounts, err := svc.ListAccounts(ctx, ws, user)
	if err != nil {
		t.Fatalf("list accounts: %v", err)
	}
	if len(accounts) != 2 || accounts[0].ID != a1.ID || accounts[1].ID != a2.ID {
		t.Fatalf("unexpected account order: %+v", accounts)
	}

	// Update account 2 signature and display name.
	newName := "Work Primary"
	sig := "Best,\nLiam"
	updated, err := svc.UpdateAccount(ctx, ws, user, a2.ID, UpdateAccountInput{
		DisplayName: &newName,
		SignatureMD: &sig,
	})
	if err != nil {
		t.Fatalf("update account 2: %v", err)
	}
	if updated.DisplayName != newName || updated.SignatureMD != sig {
		t.Fatalf("update not persisted: %+v", updated)
	}

	// Promote account 2 to primary.
	promoted, err := svc.SetPrimaryAccount(ctx, ws, user, a2.ID)
	if err != nil {
		t.Fatalf("set primary: %v", err)
	}
	if !promoted.IsPrimary {
		t.Fatalf("expected account 2 to be primary")
	}
	accounts, err = svc.ListAccounts(ctx, ws, user)
	if err != nil {
		t.Fatalf("list accounts after promote: %v", err)
	}
	if accounts[0].ID != a2.ID || !accounts[0].IsPrimary || accounts[1].IsPrimary {
		t.Fatalf("expected a2 primary and a1 non-primary, got %+v", accounts)
	}

	// Delete primary account 2 -> account 1 is automatically promoted back to primary.
	if err := svc.DeleteAccountByID(ctx, ws, user, a2.ID); err != nil {
		t.Fatalf("delete account 2: %v", err)
	}
	accounts, err = svc.ListAccounts(ctx, ws, user)
	if err != nil {
		t.Fatalf("list accounts after delete: %v", err)
	}
	if len(accounts) != 1 || accounts[0].ID != a1.ID || !accounts[0].IsPrimary {
		t.Fatalf("expected a1 promoted to primary, got %+v", accounts)
	}
}

func TestLocalSyncSearchFilterAndStateUpdates(t *testing.T) {
	ctx := context.Background()
	_, svc, ws, user, _, _ := setupTestEnv(t)

	now := time.Now().UTC()
	sfi := &syncFakeIMAP{
		fakeIMAP: fakeIMAP{
			mailboxes: []Mailbox{
				{Name: "INBOX", Delimiter: "/", Messages: 3, Unseen: 2},
				{Name: "Archive", Delimiter: "/", Messages: 0, Unseen: 0},
				{Name: "Newsletters", Delimiter: "/", Messages: 1, Unseen: 1},
			},
		},
		folderMessages: map[string][]MessageSummary{
			"INBOX": {
				{
					UID:        101,
					MessageID:  "<m101@example.com>",
					FromEmail:  "alice@partner.example.com",
					FromName:   "Alice",
					ToAddrs:    []string{"liam@icloud.com"},
					Subject:    "Q4 Roadmap Review",
					Snippet:    "Can we finalize the Q4 milestones by Friday?",
					ReceivedAt: now.Add(-10 * time.Minute),
					Seen:       false,
					Flagged:    true,
					RawSize:    2048,
				},
				{
					UID:                 102,
					MessageID:           "<m102@news.example.com>",
					FromEmail:           "digest@technews.example.com",
					FromName:            "Tech Weekly",
					Subject:             "Issue 42: AI Systems",
					Snippet:             "Top stories this week in distributed systems.",
					ReceivedAt:          now.Add(-20 * time.Minute),
					Seen:                false,
					ListUnsubscribe:     true,
					ListUnsubscribeURL:  "https://technews.example.com/unsub?id=42",
					ListUnsubscribePost: "List-Unsubscribe=One-Click",
					RawSize:             8192,
				},
				{
					UID:        103,
					MessageID:  "<m103@example.com>",
					FromEmail:  "mom@family.test",
					FromName:   "Mom",
					Subject:    "Sunday dinner",
					Snippet:    "Bringing lasagna at 6pm.",
					ReceivedAt: now.Add(-30 * time.Minute),
					Seen:       true,
					Flagged:    false,
					RawSize:    1024,
				},
			},
		},
	}
	svc.NewIMAP = func(context.Context, AccountCredentials) (Client, error) { return sfi, nil }

	acct, err := svc.CreateAccount(ctx, ws, user, CreateAccountInput{
		Provider: ProviderICloud,
		Email:    "liam@icloud.com",
		Password: "secret",
	})
	if err != nil {
		t.Fatalf("create account: %v", err)
	}

	// Sync contacts so mom@family.test is known (excluded from ScreenerOnly).
	rawAcct, err := svc.getAccountOwnedByID(ctx, ws, user, acct.ID)
	if err != nil {
		t.Fatalf("get account: %v", err)
	}
	if _, err := svc.SyncContacts(ctx, rawAcct); err != nil {
		t.Fatalf("sync contacts: %v", err)
	}

	// Before sync, ListFolders returns defaults.
	defaultFolders, err := svc.ListFolders(ctx, ws, user, &acct.ID)
	if err != nil || len(defaultFolders) == 0 {
		t.Fatalf("expected default folders, got %v err=%v", defaultFolders, err)
	}

	// Sync account.
	syncRes, err := svc.SyncAccount(ctx, ws, user, acct.ID)
	if err != nil {
		t.Fatalf("sync account: %v", err)
	}
	if syncRes.FoldersSynced != 3 || syncRes.MessagesSynced != 3 {
		t.Fatalf("unexpected sync result: %+v", syncRes)
	}

	// ListFolders now returns synced folders with INBOX first.
	folders, err := svc.ListFolders(ctx, ws, user, &acct.ID)
	if err != nil {
		t.Fatalf("list folders: %v", err)
	}
	if len(folders) != 3 || folders[0].Name != "INBOX" || folders[0].UnseenCount != 2 {
		t.Fatalf("unexpected synced folders: %+v", folders)
	}

	// Search by query.
	found, err := svc.ListMessages(ctx, ws, user, ListMessagesFilter{Query: "milestones"})
	if err != nil {
		t.Fatalf("search messages: %v", err)
	}
	if len(found) != 1 || found[0].IMAPUID != 101 {
		t.Fatalf("expected uid 101 for query 'milestones', got %+v", found)
	}

	// Filter unread, flagged, newsletters, screener.
	unread, err := svc.ListMessages(ctx, ws, user, ListMessagesFilter{UnreadOnly: true})
	if err != nil || len(unread) != 2 {
		t.Fatalf("expected 2 unread messages, got %d err=%v", len(unread), err)
	}
	flagged, err := svc.ListMessages(ctx, ws, user, ListMessagesFilter{FlaggedOnly: true})
	if err != nil || len(flagged) != 1 || flagged[0].IMAPUID != 101 {
		t.Fatalf("expected 1 flagged message, got %+v err=%v", flagged, err)
	}
	newsletters, err := svc.ListMessages(ctx, ws, user, ListMessagesFilter{NewslettersOnly: true})
	if err != nil || len(newsletters) != 1 || newsletters[0].IMAPUID != 102 {
		t.Fatalf("expected 1 newsletter message, got %+v err=%v", newsletters, err)
	}
	screener, err := svc.ListMessages(ctx, ws, user, ListMessagesFilter{ScreenerOnly: true})
	if err != nil || len(screener) != 2 {
		t.Fatalf("expected 2 unscreened messages (mom is a contact), got %d err=%v", len(screener), err)
	}

	// UpdateMessageState: mark read, archive, and move to Archive folder.
	tr := true
	archiveFolder := "Archive"
	updated, err := svc.UpdateMessageState(ctx, ws, user, found[0].ID, MessageStatePatch{
		Seen:         &tr,
		Archived:     &tr,
		MoveToFolder: &archiveFolder,
	})
	if err != nil {
		t.Fatalf("update message state: %v", err)
	}
	if !updated.Seen || !updated.Archived || updated.Folder != "Archive" {
		t.Fatalf("unexpected updated message state: %+v", updated)
	}
	if len(sfi.flagUpdates) != 1 || sfi.flagUpdates[0].uid != 101 {
		t.Fatalf("expected best-effort IMAP flag update, got %+v", sfi.flagUpdates)
	}
	if len(sfi.movedUIDs) != 1 || sfi.movedUIDs[0].target != "Archive" {
		t.Fatalf("expected best-effort IMAP move, got %+v", sfi.movedUIDs)
	}

	// Archived message is excluded by default, included when IncludeArchived=true.
	activeInbox, err := svc.ListMessages(ctx, ws, user, ListMessagesFilter{IncludeArchived: false})
	if err != nil || len(activeInbox) != 2 {
		t.Fatalf("expected 2 non-archived messages, got %d err=%v", len(activeInbox), err)
	}
	allMsgs, err := svc.ListMessages(ctx, ws, user, ListMessagesFilter{IncludeArchived: true})
	if err != nil || len(allMsgs) != 3 {
		t.Fatalf("expected 3 total messages with IncludeArchived, got %d err=%v", len(allMsgs), err)
	}
}

func TestWaitingForAutoClearAndSnoozeRadar(t *testing.T) {
	ctx := context.Background()
	_, svc, ws, user, _, _ := setupTestEnv(t)

	acct, err := svc.CreateAccount(ctx, ws, user, CreateAccountInput{
		Provider: ProviderICloud,
		Email:    "liam@icloud.com",
		Password: "secret",
	})
	if err != nil {
		t.Fatalf("create account: %v", err)
	}

	// Seed a cached message to test snoozing.
	_, err = svc.UpsertCachedMessages(ctx, ws, user, acct.ID, "INBOX", []CachedMessageInput{
		{
			UID:       201,
			MessageID: "<contract-1@vendor.test>",
			FromEmail: "legal@vendor.test",
			FromName:  "Vendor Legal",
			Subject:   "MSA Redlines",
			Snippet:   "Please review section 4.",
			DateUTC:   time.Now().UTC(),
		},
	})
	if err != nil {
		t.Fatalf("upsert cached: %v", err)
	}

	// 1. Create two Waiting-For trackers: one matched by In-Reply-To, one by normalized subject + counterparty.
	wf1, err := svc.CreateFollowup(ctx, ws, user, CreateFollowupInput{
		AccountID:         &acct.ID,
		Kind:              FollowupKindWaitingFor,
		DueAt:             time.Now().UTC().Add(24 * time.Hour),
		Subject:           "Budget Approval",
		CounterpartyEmail: "cfo@company.test",
		MessageID:         "<sent-budget-1@icloud.com>",
		Note:              "Need sign-off before Monday",
	})
	if err != nil {
		t.Fatalf("create wf1: %v", err)
	}
	wf2, err := svc.CreateFollowup(ctx, ws, user, CreateFollowupInput{
		AccountID:         &acct.ID,
		Kind:              FollowupKindWaitingFor,
		DueAt:             time.Now().UTC().Add(48 * time.Hour),
		Subject:           "Design Handoff",
		CounterpartyEmail: "designer@studio.test",
	})
	if err != nil {
		t.Fatalf("create wf2: %v", err)
	}

	// Self-sent message with same Message-ID must NOT resolve wf1.
	n, err := svc.DetectRepliesForMessages(ctx, ws, user, acct.ID, []MessageSummary{
		{
			UID:       300,
			MessageID: "<sent-budget-1@icloud.com>",
			FromEmail: "liam@icloud.com",
			Subject:   "Budget Approval",
		},
	})
	if err != nil || n != 0 {
		t.Fatalf("expected 0 replies resolved for self message, got %d err=%v", n, err)
	}

	// Incoming replies resolve both wf1 (via In-Reply-To) and wf2 (via Re: subject + counterparty).
	n, err = svc.DetectRepliesForMessages(ctx, ws, user, acct.ID, []MessageSummary{
		{
			UID:       301,
			MessageID: "<reply-budget@company.test>",
			InReplyTo: "<sent-budget-1@icloud.com>",
			FromEmail: "cfo@company.test",
			Subject:   "Re: Budget Approval",
		},
		{
			UID:       302,
			MessageID: "<reply-design@studio.test>",
			FromEmail: "designer@studio.test",
			Subject:   "Re: Fwd: Design Handoff",
		},
	})
	if err != nil || n != 2 {
		t.Fatalf("expected 2 replies resolved, got %d err=%v", n, err)
	}

	replied, err := svc.ListFollowups(ctx, ws, user, FollowupStatusReplied, FollowupKindWaitingFor, 10)
	if err != nil || len(replied) != 2 {
		t.Fatalf("expected 2 replied followups, got %+v err=%v", replied, err)
	}
	for _, r := range replied {
		if r.ResolvedAt == nil {
			t.Fatalf("expected resolved_at set on %s", r.ID)
		}
		if r.ID != wf1.ID && r.ID != wf2.ID {
			t.Fatalf("unexpected followup id %s", r.ID)
		}
	}

	// 2. Snooze tracker: initially active (future), hides cached message, then transitions to due.
	futureDue := time.Now().UTC().Add(2 * time.Hour)
	snz, err := svc.CreateFollowup(ctx, ws, user, CreateFollowupInput{
		AccountID: &acct.ID,
		Kind:      FollowupKindSnooze,
		DueAt:     futureDue,
		Subject:   "MSA Redlines",
		Folder:    "INBOX",
		IMAPUID:   201,
		MessageID: "<contract-1@vendor.test>",
	})
	if err != nil {
		t.Fatalf("create snooze: %v", err)
	}
	if snz.Status != FollowupStatusActive {
		t.Fatalf("expected active snooze, got %q", snz.Status)
	}
	// Cached message should be hidden while snoozed in the future.
	visible, err := svc.ListMessages(ctx, ws, user, ListMessagesFilter{IncludeArchived: false})
	if err != nil || len(visible) != 0 {
		t.Fatalf("expected snoozed message hidden from inbox, got %d err=%v", len(visible), err)
	}

	// Move due_at into the past directly, then verify ListDueFollowups transitions active -> due.
	pastDue := time.Now().UTC().Add(-5 * time.Minute)
	if _, err := svc.Pool.Exec(ctx, `UPDATE mail_followups SET due_at = $1 WHERE id = $2`, pastDue, snz.ID); err != nil {
		t.Fatalf("backdate snooze: %v", err)
	}
	dueItems, err := svc.ListDueFollowups(ctx, ws, user, 10)
	if err != nil || len(dueItems) != 1 || dueItems[0].ID != snz.ID || dueItems[0].Status != FollowupStatusDue {
		t.Fatalf("expected snooze transitioned to due, got %+v err=%v", dueItems, err)
	}

	// Dismissing snooze resolves it and clears snoozed_until on cached message.
	dismissedStatus := FollowupStatusDismissed
	dismissed, err := svc.UpdateFollowup(ctx, ws, user, snz.ID, UpdateFollowupInput{Status: &dismissedStatus})
	if err != nil || dismissed.Status != FollowupStatusDismissed || dismissed.ResolvedAt == nil {
		t.Fatalf("expected dismissed snooze, got %+v err=%v", dismissed, err)
	}
	visible, err = svc.ListMessages(ctx, ws, user, ListMessagesFilter{IncludeArchived: false})
	if err != nil || len(visible) != 1 {
		t.Fatalf("expected message visible after snooze dismissed, got %d err=%v", len(visible), err)
	}
}

func TestNewsletterDigestScreenerAndSSRFUnsubscribe(t *testing.T) {
	ctx := context.Background()
	_, svc, ws, user, _, _ := setupTestEnv(t)

	acct, err := svc.CreateAccount(ctx, ws, user, CreateAccountInput{
		Provider: ProviderICloud,
		Email:    "liam@icloud.com",
		Password: "secret",
	})
	if err != nil {
		t.Fatalf("create account: %v", err)
	}

	now := time.Now().UTC()
	_, err = svc.UpsertCachedMessages(ctx, ws, user, acct.ID, "INBOX", []CachedMessageInput{
		{
			UID:                 401,
			FromEmail:           "news@digest.example.com",
			FromName:            "Morning Digest",
			Subject:             "Monday Edition",
			DateUTC:             now.Add(-2 * time.Hour),
			Seen:                false,
			IsNewsletter:        true,
			ListUnsubscribeURL:  "https://digest.example.com/unsub/abc",
			ListUnsubscribePost: "List-Unsubscribe=One-Click",
		},
		{
			UID:                 402,
			FromEmail:           "news@digest.example.com",
			FromName:            "Morning Digest",
			Subject:             "Tuesday Edition",
			DateUTC:             now.Add(-1 * time.Hour),
			Seen:                true,
			IsNewsletter:        true,
			ListUnsubscribeURL:  "https://digest.example.com/unsub/abc",
			ListUnsubscribePost: "List-Unsubscribe=One-Click",
		},
		{
			UID:                403,
			FromEmail:          "alerts@club.example.com",
			FromName:           "Club Alerts",
			Subject:            "Monthly Meetup",
			DateUTC:            now.Add(-3 * time.Hour),
			Seen:               false,
			IsNewsletter:       true,
			ListUnsubscribeURL: "mailto:unsub@club.example.com",
		},
	})
	if err != nil {
		t.Fatalf("upsert newsletters: %v", err)
	}

	// Newsletter digest groups by sender with counts & one-click flag.
	digest, err := svc.GetNewsletterDigest(ctx, ws, user, 50)
	if err != nil {
		t.Fatalf("get newsletter digest: %v", err)
	}
	if digest.TotalMessages != 3 || digest.TotalSenders != 2 {
		t.Fatalf("unexpected digest totals: %+v", digest)
	}
	if digest.Groups[0].SenderEmail != "news@digest.example.com" || digest.Groups[0].MessageCount != 2 || digest.Groups[0].UnreadCount != 1 || !digest.Groups[0].OneClickSupported {
		t.Fatalf("unexpected first newsletter group: %+v", digest.Groups[0])
	}

	// Sender screener decision CRUD.
	sd, err := svc.SetSenderDecision(ctx, ws, user, "news@digest.example.com", SenderDecisionNewsletter, "Keep in digest")
	if err != nil || sd.Decision != SenderDecisionNewsletter {
		t.Fatalf("set sender decision: %+v err=%v", sd, err)
	}
	decisions, err := svc.ListSenderDecisions(ctx, ws, user)
	if err != nil || len(decisions) != 1 {
		t.Fatalf("list sender decisions: %+v err=%v", decisions, err)
	}

	// SSRF guard rejects non-HTTPS, localhost, loopback, RFC1918, and cloud metadata IPs.
	blockedURLs := []string{
		"http://digest.example.com/unsub",
		"https://localhost/unsub",
		"https://127.0.0.1/unsub",
		"https://[::1]/unsub",
		"https://10.0.0.1/unsub",
		"https://192.168.1.50/unsub",
		"https://169.254.169.254/latest/meta-data/",
		"https://metadata.google.internal/computeMetadata/v1/",
		"javascript:alert(1)",
	}
	for _, bad := range blockedURLs {
		if _, err := svc.UnsubscribeSender(ctx, ws, user, "news@digest.example.com", bad, "List-Unsubscribe=One-Click", false); err == nil {
			t.Fatalf("expected SSRF guard to reject %q, but it succeeded", bad)
		}
	}

	// Dry-run validation succeeds on auto-detected HTTPS RFC 8058 URL without sending HTTP.
	dryRes, err := svc.UnsubscribeSender(ctx, ws, user, "news@digest.example.com", "", "", true)
	if err != nil {
		t.Fatalf("dry-run unsubscribe: %v", err)
	}
	if dryRes.Method != "dry_run" || !dryRes.OneClick || dryRes.Executed || dryRes.URL != "https://digest.example.com/unsub/abc" {
		t.Fatalf("unexpected dry-run result: %+v", dryRes)
	}

	// Mailto unsubscribe records unsubscribed decision safely.
	mailtoRes, err := svc.UnsubscribeSender(ctx, ws, user, "alerts@club.example.com", "", "", false)
	if err != nil {
		t.Fatalf("mailto unsubscribe: %v", err)
	}
	if mailtoRes.Method != "mailto" || mailtoRes.Decision != SenderDecisionUnsubscribed {
		t.Fatalf("unexpected mailto result: %+v", mailtoRes)
	}
}

func TestIMAPExtraHeadersAndXOAUTH2(t *testing.T) {
	rawHeaders := strings.Join([]string{
		"List-Id: <weekly.example.com>",
		"List-Unsubscribe: <mailto:unsub@example.com>,",
		" <https://example.com/unsub?token=xyz>",
		"List-Unsubscribe-Post: List-Unsubscribe=One-Click",
		"In-Reply-To: <parent-1@example.com>",
		"To: Liam <liam@icloud.com>, Team <team@example.com>",
		"Cc: Alice <alice@example.com>",
	}, "\r\n")

	var msg MessageSummary
	parseExtraHeaders([]byte(rawHeaders), &msg)

	if !msg.ListUnsubscribe || msg.ListUnsubscribeURL != "https://example.com/unsub?token=xyz" {
		t.Fatalf("unexpected list-unsubscribe parse: %+v", msg)
	}
	if msg.ListUnsubscribePost != "List-Unsubscribe=One-Click" {
		t.Fatalf("unexpected list-unsubscribe-post: %q", msg.ListUnsubscribePost)
	}
	if msg.ListID != "<weekly.example.com>" {
		t.Fatalf("unexpected list-id: %q", msg.ListID)
	}
	if msg.InReplyTo != "<parent-1@example.com>" {
		t.Fatalf("unexpected in-reply-to: %q", msg.InReplyTo)
	}
	if len(msg.ToAddrs) != 2 || msg.ToAddrs[0] != "liam@icloud.com" || msg.ToAddrs[1] != "team@example.com" {
		t.Fatalf("unexpected to addrs: %+v", msg.ToAddrs)
	}
	if len(msg.CcAddrs) != 1 || msg.CcAddrs[0] != "alice@example.com" {
		t.Fatalf("unexpected cc addrs: %+v", msg.CcAddrs)
	}

	// Verify XOAUTH2 SASL initial response format.
	x := &xoauth2SASLClient{username: "user@gmail.com", token: "tok123"}
	mech, ir, err := x.Start()
	if err != nil {
		t.Fatalf("xoauth2 start: %v", err)
	}
	if mech != "XOAUTH2" || string(ir) != "user=user@gmail.com\x01auth=Bearer tok123\x01\x01" {
		t.Fatalf("unexpected xoauth2 start: mech=%q ir=%q", mech, string(ir))
	}
	next, err := x.Next([]byte(`{"status":"400"}`))
	if err != nil || len(next) != 0 {
		t.Fatalf("unexpected xoauth2 next: %q err=%v", string(next), err)
	}
}
