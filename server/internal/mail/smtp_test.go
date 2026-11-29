package mail

import (
	"bufio"
	"bytes"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"math/big"
	"net"
	netmail "net/mail"
	"strconv"
	"strings"
	"testing"
	"time"
)

func TestDefaultSMTPForIMAP(t *testing.T) {
	cases := []struct {
		imap     string
		wantHost string
		wantPort int
	}{
		{"imap.mail.me.com", "smtp.mail.me.com", 587},
		{"imap.gmail.com", "smtp.gmail.com", 587},
		{"imap.fastmail.com", "smtp.fastmail.com", 465},
		{"imap.company.org", "smtp.company.org", 587},
		{"", "smtp.mail.me.com", 587},
	}
	for _, tc := range cases {
		h, p := DefaultSMTPForIMAP(tc.imap)
		if h != tc.wantHost || p != tc.wantPort {
			t.Errorf("DefaultSMTPForIMAP(%q) = (%q, %d), want (%q, %d)", tc.imap, h, p, tc.wantHost, tc.wantPort)
		}
	}
}

func TestBuildRFC822ThreadingAndCRLFInjectionPrevention(t *testing.T) {
	raw, err := BuildRFC822("liam@icloud.com", DraftMessage{
		To:         []string{"Alice <alice@example.com>"},
		Cc:         []string{"bob@example.com"},
		Bcc:        []string{"secret@example.com"},
		Subject:    "Re: Project update\r\nBcc: attacker@evil.test",
		BodyText:   "Looks great!\nSee you Monday.",
		InReplyTo:  "<orig-1@example.com>\r\nX-Injected: bad",
		References: "<root@example.com> <orig-1@example.com>",
		Date:       time.Date(2026, 3, 2, 15, 0, 0, 0, time.UTC),
	})
	if err != nil {
		t.Fatalf("BuildRFC822: %v", err)
	}

	msg, err := netmail.ReadMessage(bytes.NewReader(raw))
	if err != nil {
		t.Fatalf("net/mail.ReadMessage: %v", err)
	}
	if msg.Header.Get("Bcc") != "" {
		t.Fatalf("Bcc header must not be emitted, got %q", msg.Header.Get("Bcc"))
	}
	if msg.Header.Get("X-Injected") != "" {
		t.Fatalf("injected header leaked: %q", msg.Header.Get("X-Injected"))
	}
	if !strings.HasPrefix(msg.Header.Get("In-Reply-To"), "<orig-1@example.com>") {
		t.Fatalf("In-Reply-To = %q", msg.Header.Get("In-Reply-To"))
	}
	if msg.Header.Get("References") != "<root@example.com> <orig-1@example.com>" {
		t.Fatalf("References = %q", msg.Header.Get("References"))
	}
	if msg.Header.Get("Message-ID") == "" {
		t.Fatalf("expected generated Message-ID")
	}

	// CRLF injection inside address fields must return an error.
	if _, err := BuildRFC822("liam@icloud.com\r\nBcc: evil@test", DraftMessage{
		To: []string{"alice@example.com"},
	}); err == nil {
		t.Fatalf("expected error for CRLF in From")
	}
	if _, err := BuildRFC822("liam@icloud.com", DraftMessage{
		To: []string{"alice@example.com\r\nBcc: evil@test"},
	}); err == nil {
		t.Fatalf("expected error for CRLF in To")
	}
}

func makeSelfSignedTLSCert(t *testing.T) tls.Certificate {
	t.Helper()
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatalf("ecdsa key: %v", err)
	}
	tmpl := &x509.Certificate{
		SerialNumber: big.NewInt(1),
		Subject:      pkix.Name{CommonName: "127.0.0.1"},
		IPAddresses:  []net.IP{net.ParseIP("127.0.0.1")},
		DNSNames:     []string{"localhost"},
		NotBefore:    time.Now().Add(-time.Hour),
		NotAfter:     time.Now().Add(time.Hour),
		KeyUsage:     x509.KeyUsageDigitalSignature | x509.KeyUsageKeyEncipherment,
		ExtKeyUsage:  []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
	}
	der, err := x509.CreateCertificate(rand.Reader, tmpl, tmpl, &key.PublicKey, key)
	if err != nil {
		t.Fatalf("create cert: %v", err)
	}
	return tls.Certificate{
		Certificate: [][]byte{der},
		PrivateKey:  key,
	}
}

func TestSMTPSenderSTARTTLSConversation(t *testing.T) {
	cert := makeSelfSignedTLSCert(t)
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("listen: %v", err)
	}
	defer ln.Close()

	var (
		gotSTARTTLS bool
		gotAuth     bool
		gotFrom     string
		gotRcpts    []string
		gotBody     strings.Builder
	)
	done := make(chan struct{})
	go func() {
		defer close(done)
		conn, err := ln.Accept()
		if err != nil {
			return
		}
		defer conn.Close()

		writeLine := func(c net.Conn, s string) { _, _ = c.Write([]byte(s + "\r\n")) }
		writeLine(conn, "220 mock-smtp ESMTP ready")
		r := bufio.NewReader(conn)
		inData := false
		for {
			line, err := r.ReadString('\n')
			if err != nil {
				return
			}
			trimmed := strings.TrimRight(line, "\r\n")
			if inData {
				if trimmed == "." {
					inData = false
					writeLine(conn, "250 2.0.0 OK")
					continue
				}
				gotBody.WriteString(trimmed + "\n")
				continue
			}
			upper := strings.ToUpper(trimmed)
			switch {
			case strings.HasPrefix(upper, "EHLO"):
				writeLine(conn, "250-mock-smtp")
				if !gotSTARTTLS {
					writeLine(conn, "250-STARTTLS")
				}
				writeLine(conn, "250 AUTH PLAIN")
			case upper == "STARTTLS":
				gotSTARTTLS = true
				writeLine(conn, "220 Ready to start TLS")
				tlsConn := tls.Server(conn, &tls.Config{Certificates: []tls.Certificate{cert}})
				if err := tlsConn.Handshake(); err != nil {
					return
				}
				conn = tlsConn
				r = bufio.NewReader(conn)
			case strings.HasPrefix(upper, "AUTH PLAIN"):
				gotAuth = true
				writeLine(conn, "235 2.7.0 Authentication successful")
			case strings.HasPrefix(upper, "MAIL FROM:"):
				gotFrom = trimmed
				writeLine(conn, "250 OK")
			case strings.HasPrefix(upper, "RCPT TO:"):
				gotRcpts = append(gotRcpts, trimmed)
				writeLine(conn, "250 OK")
			case upper == "DATA":
				inData = true
				writeLine(conn, "354 End data with <CR><LF>.<CR><LF>")
			case upper == "QUIT":
				writeLine(conn, "221 Bye")
				return
			default:
				writeLine(conn, "500 Unknown command")
			}
		}
	}()

	host, portStr, _ := net.SplitHostPort(ln.Addr().String())
	port, _ := strconv.Atoi(portStr)

	raw, err := BuildRFC822("liam@icloud.com", DraftMessage{
		To:       []string{"alice@example.com"},
		Subject:  "Hello via STARTTLS",
		BodyText: "Testing SMTP sender.",
	})
	if err != nil {
		t.Fatalf("BuildRFC822: %v", err)
	}

	sender := SMTPSender{
		TLSConfig: &tls.Config{InsecureSkipVerify: true},
	}
	err = sender.Send(context.Background(), AccountCredentials{
		Email:    "liam@icloud.com",
		Password: "app-password",
		SMTPHost: host,
		SMTPPort: port,
	}, "liam@icloud.com", []string{"alice@example.com", "bob@example.com"}, raw)
	if err != nil {
		t.Fatalf("SMTPSender.Send: %v", err)
	}
	<-done

	if !gotSTARTTLS || !gotAuth {
		t.Fatalf("expected STARTTLS and AUTH, got starttls=%v auth=%v", gotSTARTTLS, gotAuth)
	}
	if !strings.Contains(gotFrom, "liam@icloud.com") {
		t.Fatalf("unexpected MAIL FROM: %q", gotFrom)
	}
	if len(gotRcpts) != 2 {
		t.Fatalf("expected 2 RCPT TO, got %v", gotRcpts)
	}
	if !strings.Contains(gotBody.String(), "Testing SMTP sender.") {
		t.Fatalf("unexpected body: %q", gotBody.String())
	}
}
