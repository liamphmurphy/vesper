package mail

import (
	"bytes"
	"context"
	"crypto/tls"
	"errors"
	"fmt"
	"io"
	"net"
	netmail "net/mail"
	"slices"
	"strings"
	"time"

	"github.com/emersion/go-imap/v2"
	"github.com/emersion/go-imap/v2/imapclient"
	gomail "github.com/emersion/go-message/mail"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

const (
	imapDialTimeout  = 20 * time.Second
	imapOpTimeout    = 30 * time.Second
	imapCloseTimeout = 5 * time.Second
)

// IMAPClient wraps an authenticated emersion/go-imap/v2 connection.
type IMAPClient struct {
	c    *imapclient.Client
	conn net.Conn
}

// beginOp enforces an I/O deadline on the underlying connection (from
// ctx.Deadline() if present, otherwise imapOpTimeout) and watches ctx.Done()
// via context.AfterFunc. When the context is canceled or the deadline expires,
// it expires the deadline and closes the underlying connection so emersion/go-imap's
// decoder loop exits immediately instead of resetting its internal 30s read timeout.
func (ic *IMAPClient) beginOp(ctx context.Context) (func(), error) {
	if ctx == nil {
		ctx = context.Background()
	}
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if ic == nil || ic.conn == nil {
		return func() {}, nil
	}
	opCtx := ctx
	opCancel := func() {}
	deadline, hasDeadline := ctx.Deadline()
	if !hasDeadline {
		opCtx, opCancel = context.WithTimeout(ctx, imapOpTimeout)
		deadline, _ = opCtx.Deadline()
	}
	_ = ic.conn.SetDeadline(deadline)

	stop := context.AfterFunc(opCtx, func() {
		_ = ic.conn.SetDeadline(time.Now())
		_ = ic.conn.Close()
	})
	return func() {
		notTriggered := stop()
		opCancel()
		if notTriggered {
			// Context was not canceled and did not time out; clear the deadline for subsequent commands.
			_ = ic.conn.SetDeadline(time.Time{})
		}
	}, nil
}

func opErr(ctx context.Context, err error) error {
	if err != nil && ctx != nil && ctx.Err() != nil {
		return ctx.Err()
	}
	return err
}

// xoauth2SASLClient implements the SASL XOAUTH2 mechanism (RFC 7628 / Google
// XOAUTH2) for IMAP AUTHENTICATE without requiring an extra direct module dep.
type xoauth2SASLClient struct {
	username string
	token    string
}

func (x *xoauth2SASLClient) Start() (string, []byte, error) {
	ir := fmt.Sprintf("user=%s\x01auth=Bearer %s\x01\x01", x.username, x.token)
	return "XOAUTH2", []byte(ir), nil
}

func (x *xoauth2SASLClient) Next(_ []byte) ([]byte, error) {
	// Per XOAUTH2 spec, an empty response acknowledges a server error challenge
	// so the server returns its tagged NO response cleanly.
	return []byte{}, nil
}

// DialIMAP connects over TLS and authenticates with the account's credentials.
func DialIMAP(ctx context.Context, creds AccountCredentials) (Client, error) {
	host := strings.TrimSpace(creds.IMAPHost)
	if host == "" {
		host = DefaultIMAPHost
	}
	port := creds.IMAPPort
	if port <= 0 {
		port = DefaultIMAPPort
	}
	addr := net.JoinHostPort(host, fmt.Sprintf("%d", port))
	dialer := &net.Dialer{Timeout: imapDialTimeout}
	rawConn, err := dialer.DialContext(ctx, "tcp", addr)
	if err != nil {
		return nil, fmt.Errorf("imap dial %s: %w", addr, err)
	}
	tlsConn := tls.Client(rawConn, &tls.Config{
		ServerName: host,
		MinVersion: tls.VersionTLS12,
	})
	if err := tlsConn.HandshakeContext(ctx); err != nil {
		_ = rawConn.Close()
		return nil, fmt.Errorf("imap tls handshake: %w", err)
	}
	c := imapclient.New(tlsConn, nil)
	ic := &IMAPClient{c: c, conn: tlsConn}
	done, err := ic.beginOp(ctx)
	if err != nil {
		_ = c.Close()
		return nil, fmt.Errorf("imap auth: %w", err)
	}
	if strings.EqualFold(strings.TrimSpace(creds.AuthMode), "oauth2") {
		if err := c.Authenticate(&xoauth2SASLClient{
			username: creds.Email,
			token:    creds.Password,
		}); err != nil {
			done()
			_ = c.Close()
			return nil, fmt.Errorf("imap xoauth2 authenticate: %w", opErr(ctx, err))
		}
	} else {
		if err := c.Login(creds.Email, creds.Password).Wait(); err != nil {
			done()
			_ = c.Close()
			return nil, fmt.Errorf("imap login: %w", opErr(ctx, err))
		}
	}
	done()
	return ic, nil
}

func (ic *IMAPClient) Close() error {
	if ic == nil || ic.c == nil {
		return nil
	}
	if ic.conn != nil {
		_ = ic.conn.SetDeadline(time.Now().Add(imapCloseTimeout))
	}
	_ = ic.c.Logout().Wait()
	return ic.c.Close()
}

func (ic *IMAPClient) TestConnection(ctx context.Context) error {
	done, err := ic.beginOp(ctx)
	if err != nil {
		return fmt.Errorf("select INBOX: %w", err)
	}
	defer done()
	if _, err := ic.c.Select("INBOX", &imap.SelectOptions{ReadOnly: true}).Wait(); err != nil {
		return fmt.Errorf("select INBOX: %w", opErr(ctx, err))
	}
	return nil
}

func (ic *IMAPClient) ListMailboxes(ctx context.Context) ([]Mailbox, error) {
	done, err := ic.beginOp(ctx)
	if err != nil {
		return nil, fmt.Errorf("imap list: %w", err)
	}
	defer done()
	items, err := ic.c.List("", "*", &imap.ListOptions{
		ReturnStatus: &imap.StatusOptions{
			NumMessages: true,
			NumUnseen:   true,
		},
	}).Collect()
	if err != nil {
		return nil, fmt.Errorf("imap list: %w", opErr(ctx, err))
	}
	out := make([]Mailbox, 0, len(items))
	for _, it := range items {
		m := Mailbox{
			Name: it.Mailbox,
		}
		if it.Delim != 0 {
			m.Delimiter = string(it.Delim)
		}
		if it.Status != nil {
			if it.Status.NumMessages != nil {
				m.Messages = *it.Status.NumMessages
			}
			if it.Status.NumUnseen != nil {
				m.Unseen = *it.Status.NumUnseen
			}
		}
		out = append(out, m)
	}
	return out, nil
}

func (ic *IMAPClient) CreateMailbox(ctx context.Context, name string) error {
	name = strings.TrimSpace(name)
	if name == "" {
		return errors.New("mailbox name is required")
	}
	done, err := ic.beginOp(ctx)
	if err != nil {
		return fmt.Errorf("imap create %q: %w", name, err)
	}
	defer done()
	if err := ic.c.Create(name, nil).Wait(); err != nil {
		return fmt.Errorf("imap create %q: %w", name, opErr(ctx, err))
	}
	return nil
}

func (ic *IMAPClient) RenameMailbox(ctx context.Context, oldName, newName string) error {
	oldName, newName = strings.TrimSpace(oldName), strings.TrimSpace(newName)
	if oldName == "" || newName == "" {
		return errors.New("both old and new mailbox names are required")
	}
	done, err := ic.beginOp(ctx)
	if err != nil {
		return fmt.Errorf("imap rename %q -> %q: %w", oldName, newName, err)
	}
	defer done()
	if err := ic.c.Rename(oldName, newName, nil).Wait(); err != nil {
		return fmt.Errorf("imap rename %q -> %q: %w", oldName, newName, opErr(ctx, err))
	}
	return nil
}

func (ic *IMAPClient) Search(ctx context.Context, q SearchQuery) ([]MessageSummary, error) {
	mailbox := strings.TrimSpace(q.Mailbox)
	if mailbox == "" {
		mailbox = "INBOX"
	}
	done, err := ic.beginOp(ctx)
	if err != nil {
		return nil, fmt.Errorf("imap select %q: %w", mailbox, err)
	}
	defer done()
	sel, err := ic.c.Select(mailbox, &imap.SelectOptions{ReadOnly: true}).Wait()
	if err != nil {
		return nil, fmt.Errorf("imap select %q: %w", mailbox, opErr(ctx, err))
	}
	limit := q.Limit
	if limit <= 0 {
		limit = 25
	}
	if limit > 100 {
		limit = 100
	}

	criteria := &imap.SearchCriteria{}
	if s := strings.TrimSpace(q.From); s != "" {
		criteria.Header = append(criteria.Header, imap.SearchCriteriaHeaderField{Key: "From", Value: s})
	}
	if s := strings.TrimSpace(q.Subject); s != "" {
		criteria.Header = append(criteria.Header, imap.SearchCriteriaHeaderField{Key: "Subject", Value: s})
	}
	if s := strings.TrimSpace(q.Text); s != "" {
		criteria.Text = append(criteria.Text, s)
	}
	if q.Unseen {
		criteria.NotFlag = append(criteria.NotFlag, imap.FlagSeen)
	}

	res, err := ic.c.UIDSearch(criteria, nil).Wait()
	if err != nil {
		return nil, fmt.Errorf("imap search: %w", opErr(ctx, err))
	}
	uids := res.AllUIDs()
	if len(uids) == 0 {
		return []MessageSummary{}, nil
	}
	// Newest first.
	slices.Sort(uids)
	slices.Reverse(uids)
	if len(uids) > limit {
		uids = uids[:limit]
	}
	msgs, err := ic.fetchSummaries(uids, sel.UIDValidity, false)
	if err != nil {
		return nil, opErr(ctx, err)
	}
	return msgs, nil
}

func (ic *IMAPClient) FetchNewInbox(ctx context.Context, lastUIDValidity, lastSeenUID uint32, limit int) (InboxFetchResult, error) {
	done, err := ic.beginOp(ctx)
	if err != nil {
		return InboxFetchResult{}, fmt.Errorf("imap select INBOX: %w", err)
	}
	defer done()
	sel, err := ic.c.Select("INBOX", &imap.SelectOptions{ReadOnly: true}).Wait()
	if err != nil {
		return InboxFetchResult{}, fmt.Errorf("imap select INBOX: %w", opErr(ctx, err))
	}
	out := InboxFetchResult{
		UIDValidity: sel.UIDValidity,
		MaxUID:      lastSeenUID,
	}
	if sel.NumMessages == 0 {
		return out, nil
	}
	if limit <= 0 {
		limit = 30
	}

	// First sync or UIDVALIDITY changed: establish high-water mark without
	// retroactively sweeping the entire historical inbox.
	if lastUIDValidity == 0 || lastUIDValidity != sel.UIDValidity {
		if sel.UIDNext > 1 {
			out.MaxUID = uint32(sel.UIDNext - 1)
		}
		return out, nil
	}

	if sel.UIDNext > 0 && uint32(sel.UIDNext) <= lastSeenUID+1 {
		return out, nil
	}

	var uidSet imap.UIDSet
	uidSet.AddRange(imap.UID(lastSeenUID+1), 0) // lastSeenUID+1:*
	res, err := ic.c.UIDSearch(&imap.SearchCriteria{UID: []imap.UIDSet{uidSet}}, nil).Wait()
	if err != nil {
		return out, fmt.Errorf("imap search new uids: %w", opErr(ctx, err))
	}
	raw := res.AllUIDs()
	uids := make([]imap.UID, 0, len(raw))
	for _, u := range raw {
		if uint32(u) > lastSeenUID {
			uids = append(uids, u)
		}
	}
	if len(uids) == 0 {
		return out, nil
	}
	slices.Sort(uids)
	if len(uids) > limit {
		uids = uids[:limit]
	}
	msgs, err := ic.fetchSummaries(uids, sel.UIDValidity, true)
	if err != nil {
		return out, opErr(ctx, err)
	}
	out.Messages = msgs
	for _, m := range msgs {
		if m.UID > out.MaxUID {
			out.MaxUID = m.UID
		}
	}
	return out, nil
}

func (ic *IMAPClient) MoveByUID(ctx context.Context, sourceFolder string, uids []uint32, targetFolder string) error {
	if len(uids) == 0 {
		return nil
	}
	if sourceFolder == "" {
		sourceFolder = "INBOX"
	}
	done, err := ic.beginOp(ctx)
	if err != nil {
		return fmt.Errorf("imap select %q: %w", sourceFolder, err)
	}
	defer done()
	if _, err := ic.c.Select(sourceFolder, nil).Wait(); err != nil {
		return fmt.Errorf("imap select %q: %w", sourceFolder, opErr(ctx, err))
	}
	var set imap.UIDSet
	for _, u := range uids {
		set.AddNum(imap.UID(u))
	}
	if _, err := ic.c.Move(set, targetFolder).Wait(); err != nil {
		return fmt.Errorf("imap move to %q: %w", targetFolder, opErr(ctx, err))
	}
	return nil
}

func (ic *IMAPClient) MoveByMessageID(ctx context.Context, sourceFolder, messageID, targetFolder string) (bool, error) {
	messageID = strings.TrimSpace(messageID)
	if messageID == "" {
		return false, nil
	}
	done, err := ic.beginOp(ctx)
	if err != nil {
		return false, fmt.Errorf("imap select %q: %w", sourceFolder, err)
	}
	defer done()
	if _, err := ic.c.Select(sourceFolder, nil).Wait(); err != nil {
		return false, fmt.Errorf("imap select %q: %w", sourceFolder, opErr(ctx, err))
	}
	res, err := ic.c.UIDSearch(&imap.SearchCriteria{
		Header: []imap.SearchCriteriaHeaderField{{Key: "Message-ID", Value: messageID}},
	}, nil).Wait()
	if err != nil {
		return false, fmt.Errorf("imap search message-id: %w", opErr(ctx, err))
	}
	uids := res.AllUIDs()
	if len(uids) == 0 {
		return false, nil
	}
	var set imap.UIDSet
	for _, u := range uids {
		set.AddNum(u)
	}
	if _, err := ic.c.Move(set, targetFolder).Wait(); err != nil {
		return false, fmt.Errorf("imap move to %q: %w", targetFolder, opErr(ctx, err))
	}
	return true, nil
}

// FetchMessage fetches the full raw RFC 5322 bytes of a message by UID without
// marking it as \Seen.
func (ic *IMAPClient) FetchMessage(ctx context.Context, folder string, uid uint32) ([]byte, error) {
	folder = strings.TrimSpace(folder)
	if folder == "" {
		folder = "INBOX"
	}
	done, err := ic.beginOp(ctx)
	if err != nil {
		return nil, fmt.Errorf("imap select %q: %w", folder, err)
	}
	defer done()
	if _, err := ic.c.Select(folder, &imap.SelectOptions{ReadOnly: true}).Wait(); err != nil {
		return nil, fmt.Errorf("imap select %q: %w", folder, opErr(ctx, err))
	}
	var set imap.UIDSet
	set.AddNum(imap.UID(uid))
	bodySection := &imap.FetchItemBodySection{Peek: true}
	buffers, err := ic.c.Fetch(set, &imap.FetchOptions{
		UID:         true,
		BodySection: []*imap.FetchItemBodySection{bodySection},
	}).Collect()
	if err != nil {
		return nil, fmt.Errorf("imap fetch uid %d: %w", uid, opErr(ctx, err))
	}
	for _, buf := range buffers {
		if uint32(buf.UID) == uid || len(buffers) == 1 {
			if raw := buf.FindBodySection(bodySection); len(raw) > 0 {
				return raw, nil
			}
		}
	}
	return nil, fmt.Errorf("mail message %s/%d: %w", folder, uid, apperr.ErrNotFound)
}

// AppendDraft appends a raw RFC 5322 message to the given Drafts mailbox with
// \Draft and \Seen flags and returns the newly assigned UID (if reported by the server).
func (ic *IMAPClient) AppendDraft(ctx context.Context, folder string, raw []byte) (uint32, error) {
	folder = strings.TrimSpace(folder)
	if folder == "" {
		folder = "Drafts"
	}
	done, err := ic.beginOp(ctx)
	if err != nil {
		return 0, fmt.Errorf("imap append: %w", err)
	}
	defer done()
	appendCmd := ic.c.Append(folder, int64(len(raw)), &imap.AppendOptions{
		Flags: []imap.Flag{imap.FlagDraft, imap.FlagSeen},
		Time:  time.Now(),
	})
	if _, err := appendCmd.Write(raw); err != nil {
		_ = appendCmd.Close()
		return 0, fmt.Errorf("imap append write: %w", opErr(ctx, err))
	}
	if err := appendCmd.Close(); err != nil {
		return 0, fmt.Errorf("imap append close: %w", opErr(ctx, err))
	}
	data, err := appendCmd.Wait()
	if err != nil {
		return 0, fmt.Errorf("imap append wait: %w", opErr(ctx, err))
	}
	if data == nil {
		return 0, nil
	}
	return uint32(data.UID), nil
}

// FetchFolderMessages fetches the newest messages in the given mailbox for
// local cache synchronization (implements SyncClient).
func (ic *IMAPClient) FetchFolderMessages(ctx context.Context, folder string, limit int) ([]MessageSummary, error) {
	folder = strings.TrimSpace(folder)
	if folder == "" {
		folder = "INBOX"
	}
	done, err := ic.beginOp(ctx)
	if err != nil {
		return nil, fmt.Errorf("imap select %q: %w", folder, err)
	}
	defer done()
	sel, err := ic.c.Select(folder, &imap.SelectOptions{ReadOnly: true}).Wait()
	if err != nil {
		return nil, fmt.Errorf("imap select %q: %w", folder, opErr(ctx, err))
	}
	if sel.NumMessages == 0 {
		return []MessageSummary{}, nil
	}
	if limit <= 0 {
		limit = 50
	}
	if limit > 200 {
		limit = 200
	}
	res, err := ic.c.UIDSearch(&imap.SearchCriteria{}, nil).Wait()
	if err != nil {
		return nil, fmt.Errorf("imap search %q: %w", folder, opErr(ctx, err))
	}
	uids := res.AllUIDs()
	if len(uids) == 0 {
		return []MessageSummary{}, nil
	}
	slices.Sort(uids)
	slices.Reverse(uids)
	if len(uids) > limit {
		uids = uids[:limit]
	}
	msgs, err := ic.fetchSummaries(uids, sel.UIDValidity, true)
	if err != nil {
		return nil, opErr(ctx, err)
	}
	return msgs, nil
}

// SetMessageFlags updates \Seen and/or \Flagged IMAP flags on a single message
// UID (implements SyncClient).
func (ic *IMAPClient) SetMessageFlags(ctx context.Context, folder string, uid uint32, seen *bool, flagged *bool) error {
	if seen == nil && flagged == nil {
		return nil
	}
	folder = strings.TrimSpace(folder)
	if folder == "" {
		folder = "INBOX"
	}
	done, err := ic.beginOp(ctx)
	if err != nil {
		return fmt.Errorf("imap select %q: %w", folder, err)
	}
	defer done()
	if _, err := ic.c.Select(folder, nil).Wait(); err != nil {
		return fmt.Errorf("imap select %q: %w", folder, opErr(ctx, err))
	}
	var set imap.UIDSet
	set.AddNum(imap.UID(uid))
	var addFlags, delFlags []imap.Flag
	if seen != nil {
		if *seen {
			addFlags = append(addFlags, imap.FlagSeen)
		} else {
			delFlags = append(delFlags, imap.FlagSeen)
		}
	}
	if flagged != nil {
		if *flagged {
			addFlags = append(addFlags, imap.FlagFlagged)
		} else {
			delFlags = append(delFlags, imap.FlagFlagged)
		}
	}
	if len(addFlags) > 0 {
		if err := ic.c.Store(set, &imap.StoreFlags{
			Op:     imap.StoreFlagsAdd,
			Silent: true,
			Flags:  addFlags,
		}, nil).Close(); err != nil {
			return fmt.Errorf("imap add flags: %w", opErr(ctx, err))
		}
	}
	if len(delFlags) > 0 {
		if err := ic.c.Store(set, &imap.StoreFlags{
			Op:     imap.StoreFlagsDel,
			Silent: true,
			Flags:  delFlags,
		}, nil).Close(); err != nil {
			return fmt.Errorf("imap del flags: %w", opErr(ctx, err))
		}
	}
	return nil
}

func (ic *IMAPClient) fetchSummaries(uids []imap.UID, uidValidity uint32, includeSnippet bool) ([]MessageSummary, error) {
	if len(uids) == 0 {
		return []MessageSummary{}, nil
	}
	var set imap.UIDSet
	for _, u := range uids {
		set.AddNum(u)
	}
	headerSection := &imap.FetchItemBodySection{
		Specifier:    imap.PartSpecifierHeader,
		HeaderFields: []string{"List-Id", "List-Unsubscribe", "List-Unsubscribe-Post", "In-Reply-To", "To", "Cc"},
		Peek:         true,
	}
	bodySection := &imap.FetchItemBodySection{
		Peek: true,
		Partial: &imap.SectionPartial{
			Offset: 0,
			Size:   16384,
		},
	}
	opts := &imap.FetchOptions{
		UID:          true,
		Envelope:     true,
		Flags:        true,
		InternalDate: true,
		RFC822Size:   true,
		BodySection:  []*imap.FetchItemBodySection{headerSection},
	}
	if includeSnippet {
		opts.BodySection = append(opts.BodySection, bodySection)
	}

	buffers, err := ic.c.Fetch(set, opts).Collect()
	if err != nil {
		return nil, fmt.Errorf("imap fetch: %w", err)
	}
	byUID := make(map[imap.UID]MessageSummary, len(buffers))
	for _, buf := range buffers {
		msg := MessageSummary{
			UID:         uint32(buf.UID),
			UIDValidity: uidValidity,
			ReceivedAt:  buf.InternalDate,
			RawSize:     buf.RFC822Size,
		}
		for _, fl := range buf.Flags {
			switch fl {
			case imap.FlagSeen:
				msg.Seen = true
			case imap.FlagFlagged:
				msg.Flagged = true
			}
		}
		if buf.Envelope != nil {
			msg.Subject = strings.TrimSpace(buf.Envelope.Subject)
			msg.MessageID = strings.TrimSpace(buf.Envelope.MessageID)
			if len(buf.Envelope.InReplyTo) > 0 {
				msg.InReplyTo = strings.TrimSpace(buf.Envelope.InReplyTo[0])
			}
			if msg.ReceivedAt.IsZero() {
				msg.ReceivedAt = buf.Envelope.Date
			}
			if len(buf.Envelope.From) > 0 {
				from := buf.Envelope.From[0]
				msg.FromName = strings.TrimSpace(from.Name)
				msg.FromEmail = NormalizeEmail(from.Addr())
			}
			for _, addr := range buf.Envelope.To {
				if a := NormalizeEmail(addr.Addr()); a != "" {
					msg.ToAddrs = append(msg.ToAddrs, a)
				}
			}
			for _, addr := range buf.Envelope.Cc {
				if a := NormalizeEmail(addr.Addr()); a != "" {
					msg.CcAddrs = append(msg.CcAddrs, a)
				}
			}
		}
		if hdrBytes := buf.FindBodySection(headerSection); len(hdrBytes) > 0 {
			parseExtraHeaders(hdrBytes, &msg)
		}
		if includeSnippet {
			if rawBody := buf.FindBodySection(bodySection); len(rawBody) > 0 {
				snip, hasAtt := extractPlainSnippetAndAttachments(rawBody)
				msg.Snippet = snip
				msg.HasAttachments = hasAtt
			}
		}
		byUID[buf.UID] = msg
	}
	out := make([]MessageSummary, 0, len(uids))
	for _, u := range uids {
		if m, ok := byUID[u]; ok {
			out = append(out, m)
		}
	}
	return out, nil
}

func parseExtraHeaders(raw []byte, msg *MessageSummary) {
	// Unfold RFC 5322 folded header lines (CRLF or LF followed by space/tab).
	normalized := strings.ReplaceAll(string(raw), "\r\n", "\n")
	lines := strings.Split(normalized, "\n")
	unfolded := make([]string, 0, len(lines))
	for _, line := range lines {
		if len(line) > 0 && (line[0] == ' ' || line[0] == '\t') && len(unfolded) > 0 {
			unfolded[len(unfolded)-1] += " " + strings.TrimSpace(line)
			continue
		}
		unfolded = append(unfolded, strings.TrimSpace(line))
	}
	for _, line := range unfolded {
		colon := strings.IndexByte(line, ':')
		if colon <= 0 {
			continue
		}
		name := strings.ToLower(strings.TrimSpace(line[:colon]))
		val := strings.TrimSpace(line[colon+1:])
		if val == "" {
			continue
		}
		switch name {
		case "list-unsubscribe":
			msg.ListUnsubscribe = true
			if u := extractListUnsubscribeURL(val); u != "" {
				msg.ListUnsubscribeURL = u
			}
		case "list-unsubscribe-post":
			msg.ListUnsubscribePost = val
		case "list-id":
			msg.ListID = val
		case "in-reply-to":
			if msg.InReplyTo == "" {
				msg.InReplyTo = val
			}
		case "to":
			if len(msg.ToAddrs) == 0 {
				msg.ToAddrs = parseHeaderAddrList(val)
			}
		case "cc":
			if len(msg.CcAddrs) == 0 {
				msg.CcAddrs = parseHeaderAddrList(val)
			}
		}
	}
}

func extractListUnsubscribeURL(val string) string {
	// RFC 2369 / RFC 8058 header values look like:
	// <mailto:unsub@example.com>, <https://example.com/unsub?id=123>
	// Prefer an https:// URL when present; otherwise fall back to mailto: or http://.
	var fallback string
	rest := val
	for {
		start := strings.IndexByte(rest, '<')
		if start < 0 {
			break
		}
		end := strings.IndexByte(rest[start+1:], '>')
		if end < 0 {
			break
		}
		candidate := strings.TrimSpace(rest[start+1 : start+1+end])
		rest = rest[start+1+end+1:]
		lower := strings.ToLower(candidate)
		if strings.HasPrefix(lower, "https://") {
			return candidate
		}
		if fallback == "" && (strings.HasPrefix(lower, "mailto:") || strings.HasPrefix(lower, "http://")) {
			fallback = candidate
		}
	}
	if fallback != "" {
		return fallback
	}
	lower := strings.ToLower(val)
	if strings.HasPrefix(lower, "https://") || strings.HasPrefix(lower, "mailto:") {
		return val
	}
	return ""
}

func parseHeaderAddrList(val string) []string {
	addrs, err := netmail.ParseAddressList(val)
	if err != nil {
		return nil
	}
	out := make([]string, 0, len(addrs))
	for _, a := range addrs {
		if norm := NormalizeEmail(a.Address); norm != "" {
			out = append(out, norm)
		}
	}
	return out
}

func extractPlainSnippetAndAttachments(raw []byte) (string, bool) {
	mr, err := gomail.CreateReader(bytes.NewReader(raw))
	if err != nil {
		return "", false
	}
	var snippet string
	var hasAttachments bool
	for {
		p, err := mr.NextPart()
		if err != nil {
			break
		}
		switch h := p.Header.(type) {
		case *gomail.InlineHeader:
			if snippet == "" {
				ct, _, _ := h.ContentType()
				if strings.HasPrefix(strings.ToLower(ct), "text/plain") {
					b, _ := io.ReadAll(io.LimitReader(p.Body, 4096))
					if s := SanitizeSnippet(string(b), MaxSnippetRunes); s != "" {
						snippet = s
					}
				}
			}
		case *gomail.AttachmentHeader:
			hasAttachments = true
		}
	}
	return snippet, hasAttachments
}
