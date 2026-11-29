package mail

import (
	"bytes"
	"context"
	"crypto/tls"
	"errors"
	"fmt"
	"mime"
	"net"
	netmail "net/mail"
	"net/smtp"
	"strings"
	"time"

	"github.com/google/uuid"
)

const (
	DefaultSMTPHost = "smtp.mail.me.com"
	DefaultSMTPPort = 587
	smtpDialTimeout = 20 * time.Second
)

// DraftMessage holds the fields needed to render an RFC 5322 email message.
type DraftMessage struct {
	To         []string
	Cc         []string
	Bcc        []string
	Subject    string
	BodyText   string
	InReplyTo  string
	References string
	MessageID  string
	Date       time.Time
}

// DefaultSMTPForIMAP maps common IMAP hosts to their corresponding SMTP
// submission host and port.
func DefaultSMTPForIMAP(imapHost string) (host string, port int) {
	h := strings.ToLower(strings.TrimSpace(imapHost))
	switch h {
	case "", "imap.mail.me.com":
		return "smtp.mail.me.com", 587
	case "imap.gmail.com":
		return "smtp.gmail.com", 587
	case "imap.fastmail.com":
		return "smtp.fastmail.com", 465
	case "imap.outlook.com", "outlook.office365.com":
		return "smtp.office365.com", 587
	}
	if strings.HasPrefix(h, "imap.") && len(h) > len("imap.") {
		return "smtp." + strings.TrimPrefix(h, "imap."), 587
	}
	return h, 587
}

func sanitizeHeaderLine(s string) string {
	s = strings.ReplaceAll(s, "\r", " ")
	s = strings.ReplaceAll(s, "\n", " ")
	s = strings.ReplaceAll(s, "\x00", "")
	return strings.TrimSpace(s)
}

func validateAddress(raw string) (string, string, error) {
	if strings.ContainsAny(raw, "\r\n\x00") {
		return "", "", fmt.Errorf("invalid email address %q: contains control characters", raw)
	}
	raw = strings.TrimSpace(raw)
	if raw == "" {
		return "", "", errors.New("empty email address")
	}
	parsed, err := netmail.ParseAddress(raw)
	if err != nil {
		return "", "", fmt.Errorf("invalid email address %q: %w", raw, err)
	}
	addr := strings.TrimSpace(parsed.Address)
	if addr == "" || !strings.Contains(addr, "@") || strings.ContainsAny(addr, "\r\n\x00") {
		return "", "", fmt.Errorf("invalid email address %q", raw)
	}
	return parsed.String(), addr, nil
}

func validateAddressList(addrs []string) (formatted []string, envelope []string, err error) {
	for _, raw := range addrs {
		if strings.TrimSpace(raw) == "" {
			continue
		}
		f, env, err := validateAddress(raw)
		if err != nil {
			return nil, nil, err
		}
		formatted = append(formatted, f)
		envelope = append(envelope, env)
	}
	return formatted, envelope, nil
}

func encodeHeaderUTF8(val string) string {
	val = sanitizeHeaderLine(val)
	if val == "" {
		return ""
	}
	for i := 0; i < len(val); i++ {
		if val[i] >= 0x80 {
			return mime.QEncoding.Encode("utf-8", val)
		}
	}
	return val
}

// BuildRFC822 renders a clean RFC 5322 text/plain UTF-8 email message while
// strictly preventing CRLF header injection. Bcc is intentionally excluded from
// the emitted headers (it belongs only on the SMTP envelope).
func BuildRFC822(from string, draft DraftMessage) ([]byte, error) {
	fromFormatted, fromAddr, err := validateAddress(from)
	if err != nil {
		return nil, fmt.Errorf("from: %w", err)
	}
	toFormatted, _, err := validateAddressList(draft.To)
	if err != nil {
		return nil, fmt.Errorf("to: %w", err)
	}
	ccFormatted, _, err := validateAddressList(draft.Cc)
	if err != nil {
		return nil, fmt.Errorf("cc: %w", err)
	}
	if _, _, err := validateAddressList(draft.Bcc); err != nil {
		return nil, fmt.Errorf("bcc: %w", err)
	}

	date := draft.Date
	if date.IsZero() {
		date = time.Now().UTC()
	}

	msgID := sanitizeHeaderLine(draft.MessageID)
	if msgID == "" {
		domain := EmailDomain(fromAddr)
		if domain == "" {
			domain = "vesper.local"
		}
		msgID = fmt.Sprintf("<%s@%s>", uuid.NewString(), domain)
	}

	inReplyTo := sanitizeHeaderLine(draft.InReplyTo)
	references := sanitizeHeaderLine(draft.References)
	subject := encodeHeaderUTF8(draft.Subject)

	var buf bytes.Buffer
	writeHdr := func(k, v string) {
		buf.WriteString(k)
		buf.WriteString(": ")
		buf.WriteString(v)
		buf.WriteString("\r\n")
	}

	writeHdr("From", fromFormatted)
	if len(toFormatted) > 0 {
		writeHdr("To", strings.Join(toFormatted, ", "))
	}
	if len(ccFormatted) > 0 {
		writeHdr("Cc", strings.Join(ccFormatted, ", "))
	}
	writeHdr("Subject", subject)
	writeHdr("Date", date.UTC().Format(time.RFC1123Z))
	writeHdr("Message-ID", msgID)
	if inReplyTo != "" {
		writeHdr("In-Reply-To", inReplyTo)
	}
	if references != "" {
		writeHdr("References", references)
	}
	writeHdr("MIME-Version", "1.0")
	writeHdr("Content-Type", "text/plain; charset=utf-8")
	buf.WriteString("\r\n")

	// Normalize body line endings to CRLF.
	body := strings.ReplaceAll(draft.BodyText, "\r\n", "\n")
	body = strings.ReplaceAll(body, "\r", "\n")
	body = strings.ReplaceAll(body, "\n", "\r\n")
	buf.WriteString(body)
	if !strings.HasSuffix(body, "\r\n") {
		buf.WriteString("\r\n")
	}

	return buf.Bytes(), nil
}

// Sender abstracts outbound SMTP submission so Service is testable without a
// live mail server.
type Sender interface {
	Send(ctx context.Context, creds AccountCredentials, from string, recipients []string, raw []byte) error
}

// SMTPSender sends RFC 5322 messages over STARTTLS (port 587) or implicit TLS
// (port 465) using PLAIN authentication.
type SMTPSender struct {
	// TLSConfig optionally overrides the default TLS configuration (for tests).
	TLSConfig *tls.Config
}

// Send submits an email message via SMTP.
func (s SMTPSender) Send(ctx context.Context, creds AccountCredentials, from string, recipients []string, raw []byte) error {
	_, fromAddr, err := validateAddress(from)
	if err != nil {
		return fmt.Errorf("smtp from: %w", err)
	}
	_, envRcpts, err := validateAddressList(recipients)
	if err != nil {
		return fmt.Errorf("smtp recipients: %w", err)
	}
	if len(envRcpts) == 0 {
		return errors.New("smtp: at least one recipient is required")
	}

	host := strings.TrimSpace(creds.SMTPHost)
	port := creds.SMTPPort
	if host == "" {
		defHost, defPort := DefaultSMTPForIMAP(creds.IMAPHost)
		host = defHost
		if port <= 0 {
			port = defPort
		}
	}
	if port <= 0 {
		port = DefaultSMTPPort
	}

	tlsCfg := s.TLSConfig
	if tlsCfg == nil {
		tlsCfg = &tls.Config{
			ServerName: host,
			MinVersion: tls.VersionTLS12,
		}
	}

	addr := net.JoinHostPort(host, fmt.Sprintf("%d", port))
	dialer := &net.Dialer{Timeout: smtpDialTimeout}
	rawConn, err := dialer.DialContext(ctx, "tcp", addr)
	if err != nil {
		return fmt.Errorf("smtp dial %s: %w", addr, err)
	}
	if deadline, ok := ctx.Deadline(); ok {
		_ = rawConn.SetDeadline(deadline)
	}

	var conn net.Conn = rawConn
	useImplicitTLS := port == 465
	if useImplicitTLS {
		tlsConn := tls.Client(rawConn, tlsCfg)
		if err := tlsConn.HandshakeContext(ctx); err != nil {
			_ = rawConn.Close()
			return fmt.Errorf("smtp tls handshake: %w", err)
		}
		conn = tlsConn
	}

	client, err := smtp.NewClient(conn, host)
	if err != nil {
		_ = conn.Close()
		return fmt.Errorf("smtp client init: %w", err)
	}
	defer func() {
		_ = client.Close()
	}()

	if !useImplicitTLS {
		if ok, _ := client.Extension("STARTTLS"); !ok {
			return fmt.Errorf("smtp server %s does not advertise STARTTLS", addr)
		}
		if err := client.StartTLS(tlsCfg); err != nil {
			return fmt.Errorf("smtp starttls: %w", err)
		}
	}

	auth := smtp.PlainAuth("", creds.Email, creds.Password, host)
	if err := client.Auth(auth); err != nil {
		return fmt.Errorf("smtp auth: %w", err)
	}
	if err := client.Mail(fromAddr); err != nil {
		return fmt.Errorf("smtp MAIL FROM: %w", err)
	}
	seen := make(map[string]struct{}, len(envRcpts))
	for _, rcpt := range envRcpts {
		key := strings.ToLower(rcpt)
		if _, dup := seen[key]; dup {
			continue
		}
		seen[key] = struct{}{}
		if err := client.Rcpt(rcpt); err != nil {
			return fmt.Errorf("smtp RCPT TO %s: %w", rcpt, err)
		}
	}
	wc, err := client.Data()
	if err != nil {
		return fmt.Errorf("smtp DATA: %w", err)
	}
	if _, err := wc.Write(raw); err != nil {
		_ = wc.Close()
		return fmt.Errorf("smtp write body: %w", err)
	}
	if err := wc.Close(); err != nil {
		return fmt.Errorf("smtp close data: %w", err)
	}
	if err := client.Quit(); err != nil {
		return fmt.Errorf("smtp quit: %w", err)
	}
	return nil
}
