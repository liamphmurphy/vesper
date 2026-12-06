package mail

import (
	"bufio"
	"context"
	"crypto/rand"
	"encoding/base64"
	"errors"
	"io"
	"net"
	"testing"
	"time"

	"github.com/emersion/go-imap/v2/imapclient"
	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func TestCredentialsForPreservesAuthModeAndSMTP(t *testing.T) {
	t.Parallel()

	key := make([]byte, 32)
	if _, err := rand.Read(key); err != nil {
		t.Fatalf("rand.Read: %v", err)
	}
	box, err := secrets.NewBox(base64.StdEncoding.EncodeToString(key))
	if err != nil {
		t.Fatalf("secrets.NewBox: %v", err)
	}

	wsID := uuid.New()
	userID := uuid.New()
	nonce, ct, err := box.Seal(wsID, secretScope(userID), []byte("ya29.oauth-access-token"))
	if err != nil {
		t.Fatalf("box.Seal: %v", err)
	}

	svc := &Service{Box: box}
	for _, mode := range []string{"xoauth2", AuthModeOAuth2} {
		acct := store.MailAccount{
			WorkspaceID:        wsID,
			UserID:             userID,
			Email:              "alice@gmail.com",
			AuthMode:           mode,
			ImapHost:           "imap.gmail.com",
			ImapPort:           993,
			SmtpHost:           "smtp.gmail.com",
			SmtpPort:           587,
			CarddavUrl:         "https://www.googleapis.com/carddav/v1/",
			PasswordNonce:      nonce,
			PasswordCiphertext: ct,
		}

		creds, err := svc.credentialsFor(acct)
		if err != nil {
			t.Fatalf("credentialsFor(%q): %v", mode, err)
		}
		if creds.AuthMode != mode {
			t.Fatalf("AuthMode = %q, want %q", creds.AuthMode, mode)
		}
		if creds.SMTPHost != "smtp.gmail.com" || creds.SMTPPort != 587 {
			t.Fatalf("SMTP = %s:%d, want smtp.gmail.com:587", creds.SMTPHost, creds.SMTPPort)
		}
		if creds.IMAPHost != "imap.gmail.com" || creds.IMAPPort != 993 {
			t.Fatalf("IMAP = %s:%d, want imap.gmail.com:993", creds.IMAPHost, creds.IMAPPort)
		}
		if creds.Password != "ya29.oauth-access-token" {
			t.Fatalf("Password mismatch: got %q", creds.Password)
		}
	}
}

func startStalledIMAPPipe(t *testing.T) (*IMAPClient, func()) {
	t.Helper()
	clientConn, serverConn := net.Pipe()
	serverDone := make(chan struct{})
	go func() {
		defer close(serverDone)
		defer serverConn.Close()
		// Send IMAP greeting so imapclient.New finishes greeting handshake.
		if _, err := io.WriteString(serverConn, "* OK [CAPABILITY IMAP4rev1] stalled test server\r\n"); err != nil {
			return
		}
		// Read the incoming command line, then intentionally stall without replying.
		r := bufio.NewReader(serverConn)
		_, _ = r.ReadString('\n')
		// Hold the socket open until closed by cleanup.
		_, _ = io.Copy(io.Discard, r)
	}()

	ic := &IMAPClient{
		c:    imapclient.New(clientConn, nil),
		conn: clientConn,
	}
	cleanup := func() {
		_ = serverConn.Close()
		_ = clientConn.Close()
		<-serverDone
	}
	return ic, cleanup
}

func TestIMAPClientUnblocksOnContextCancel(t *testing.T) {
	t.Parallel()

	ic, cleanup := startStalledIMAPPipe(t)
	defer cleanup()

	ctx, cancel := context.WithCancel(context.Background())
	go func() {
		time.Sleep(60 * time.Millisecond)
		cancel()
	}()

	start := time.Now()
	err := ic.TestConnection(ctx)
	elapsed := time.Since(start)
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("expected context.Canceled, got %v (elapsed %v)", err, elapsed)
	}
	if elapsed > 2*time.Second {
		t.Fatalf("TestConnection took too long to unblock after cancel: %v", elapsed)
	}
}

func TestIMAPClientUnblocksOnContextDeadline(t *testing.T) {
	t.Parallel()

	ic, cleanup := startStalledIMAPPipe(t)
	defer cleanup()

	ctx, cancel := context.WithTimeout(context.Background(), 80*time.Millisecond)
	defer cancel()

	start := time.Now()
	err := ic.TestConnection(ctx)
	elapsed := time.Since(start)
	if !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("expected context.DeadlineExceeded, got %v (elapsed %v)", err, elapsed)
	}
	if elapsed > 2*time.Second {
		t.Fatalf("TestConnection took too long to unblock after deadline: %v", elapsed)
	}
}
