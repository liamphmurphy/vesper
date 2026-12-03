package msgbridge

import (
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"time"
)

// ExternalMessageID identifies a message delivered by a messaging transport.
type ExternalMessageID string

// AlertPayload is an outbound alert sent to an allowlisted recipient.
type AlertPayload struct {
	Recipient  string `json:"recipient"`
	Title      string `json:"title,omitempty"`
	Body       string `json:"body"`
	TriageCode string `json:"triage_code,omitempty"`
	HighRisk   bool   `json:"high_risk,omitempty"`
}

// InboundMessage is a message received from an external messaging transport.
type InboundMessage struct {
	Transport  string            `json:"transport"`
	Sender     string            `json:"sender"`
	Body       string            `json:"body"`
	ExternalID ExternalMessageID `json:"external_id,omitempty"`
	ReceivedAt time.Time         `json:"received_at"`
}

// TransportHealth describes the live availability of a MessagingBridge adapter.
type TransportHealth struct {
	Name      string `json:"name"`
	Available bool   `json:"available"`
	Status    string `json:"status"`
	Detail    string `json:"detail,omitempty"`
}

// Transport is the pluggable MessagingBridge interface implemented by iMessage,
// Signal, and test fakes.
type Transport interface {
	Name() string
	SendAlert(ctx context.Context, payload AlertPayload) (ExternalMessageID, error)
	Receive(ctx context.Context) (<-chan InboundMessage, error)
	Health(ctx context.Context) TransportHealth
}

// PolledMessage is a single row read from an inbound message source (such as
// macOS Messages.app chat.db) by IMessageAdapter.Receive.
type PolledMessage struct {
	RowID      int64
	Sender     string
	Body       string
	ReceivedAt time.Time
}

// IMessageAdapter delivers alerts via macOS Messages.app (osascript) when
// running on macOS, and polls ~/Library/Messages/chat.db (read-only) for
// allowlisted inbound replies when Receive is active.
type IMessageAdapter struct {
	// ExecCommand allows tests to intercept osascript/sqlite3 invocations.
	ExecCommand func(ctx context.Context, name string, args ...string) ([]byte, error)
	// PlatformOverride lets tests simulate darwin/linux.
	PlatformOverride string
	// ChatDBPath overrides ~/Library/Messages/chat.db when set.
	ChatDBPath string
	// PollInterval overrides the default 3s inbound poll cadence.
	PollInterval time.Duration
	// PollMessages overrides the default sqlite3 chat.db reader (used in tests).
	PollMessages func(ctx context.Context, sinceRowID int64) ([]PolledMessage, error)
}

func (a *IMessageAdapter) Name() string { return "imessage" }

func (a *IMessageAdapter) platform() string {
	if a.PlatformOverride != "" {
		return a.PlatformOverride
	}
	return runtime.GOOS
}

func (a *IMessageAdapter) Health(ctx context.Context) TransportHealth {
	if a.platform() != "darwin" {
		return TransportHealth{
			Name:      a.Name(),
			Available: false,
			Status:    "macos_only",
			Detail:    "iMessage host helper requires Vesper.app running on macOS.",
		}
	}
	return TransportHealth{
		Name:      a.Name(),
		Available: true,
		Status:    "ready",
		Detail:    "macOS Messages.app host helper active while Mac is awake.",
	}
}

func (a *IMessageAdapter) SendAlert(ctx context.Context, payload AlertPayload) (ExternalMessageID, error) {
	if a.platform() != "darwin" {
		return "", errors.New("imessage transport is only available on macOS")
	}
	recipient := strings.TrimSpace(payload.Recipient)
	if recipient == "" {
		return "", errors.New("imessage recipient is required")
	}
	text := formatAlertText(payload)
	script := `on run argv
	set targetHandle to item 1 of argv
	set msgBody to item 2 of argv
	tell application "Messages"
		set targetService to 1st account whose service type = iMessage
		set targetBuddy to participant targetHandle of targetService
		send msgBody to targetBuddy
	end tell
end run`
	run := a.ExecCommand
	if run == nil {
		run = func(ctx context.Context, name string, args ...string) ([]byte, error) {
			return exec.CommandContext(ctx, name, args...).CombinedOutput()
		}
	}
	out, err := run(ctx, "osascript", "-e", script, recipient, text)
	if err != nil {
		return "", fmt.Errorf("osascript send iMessage: %w (%s)", err, strings.TrimSpace(string(out)))
	}
	return ExternalMessageID(fmt.Sprintf("imsg-%d", time.Now().UnixNano())), nil
}

func (a *IMessageAdapter) Receive(ctx context.Context) (<-chan InboundMessage, error) {
	ch := make(chan InboundMessage, 16)
	if a.PollMessages == nil && a.platform() != "darwin" {
		go func() {
			<-ctx.Done()
			close(ch)
		}()
		return ch, nil
	}
	interval := a.PollInterval
	if interval <= 0 {
		interval = 3 * time.Second
	}
	poll := a.PollMessages
	seedHighWater := false
	if poll == nil {
		poll = a.pollChatDB
		seedHighWater = true
	}
	go func() {
		defer close(ch)
		var lastRowID int64
		if seedHighWater {
			if maxID, err := a.chatDBMaxRowID(ctx); err == nil {
				lastRowID = maxID
			}
		}
		ticker := time.NewTicker(interval)
		defer ticker.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case <-ticker.C:
				msgs, err := poll(ctx, lastRowID)
				if err != nil {
					continue
				}
				for _, m := range msgs {
					if m.RowID > lastRowID {
						lastRowID = m.RowID
					}
					body := strings.TrimSpace(m.Body)
					sender := strings.TrimSpace(m.Sender)
					if body == "" || sender == "" {
						continue
					}
					ts := m.ReceivedAt
					if ts.IsZero() {
						ts = time.Now().UTC()
					}
					select {
					case ch <- InboundMessage{
						Transport:  a.Name(),
						Sender:     sender,
						Body:       body,
						ExternalID: ExternalMessageID(fmt.Sprintf("imsg-row-%d", m.RowID)),
						ReceivedAt: ts,
					}:
					case <-ctx.Done():
						return
					}
				}
			}
		}
	}()
	return ch, nil
}

func (a *IMessageAdapter) resolvedChatDBPath() string {
	if strings.TrimSpace(a.ChatDBPath) != "" {
		return a.ChatDBPath
	}
	home, err := os.UserHomeDir()
	if err != nil || home == "" {
		return ""
	}
	return filepath.Join(home, "Library", "Messages", "chat.db")
}

func (a *IMessageAdapter) runCmd(ctx context.Context, name string, args ...string) ([]byte, error) {
	if a.ExecCommand != nil {
		return a.ExecCommand(ctx, name, args...)
	}
	return exec.CommandContext(ctx, name, args...).CombinedOutput()
}

func (a *IMessageAdapter) chatDBMaxRowID(ctx context.Context) (int64, error) {
	dbPath := a.resolvedChatDBPath()
	if dbPath == "" {
		return 0, errors.New("chat.db path unavailable")
	}
	out, err := a.runCmd(ctx, "sqlite3", "-readonly", dbPath, "SELECT COALESCE(MAX(ROWID), 0) FROM message;")
	if err != nil {
		return 0, err
	}
	var id int64
	_, _ = fmt.Sscanf(strings.TrimSpace(string(out)), "%d", &id)
	return id, nil
}

func (a *IMessageAdapter) pollChatDB(ctx context.Context, sinceRowID int64) ([]PolledMessage, error) {
	dbPath := a.resolvedChatDBPath()
	if dbPath == "" {
		return nil, errors.New("chat.db path unavailable")
	}
	query := fmt.Sprintf(
		`SELECT m.ROWID, COALESCE(h.id, ''), REPLACE(COALESCE(m.text, ''), char(10), ' ') `+
			`FROM message m LEFT JOIN handle h ON m.handle_id = h.ROWID `+
			`WHERE m.ROWID > %d AND m.is_from_me = 0 AND m.text IS NOT NULL AND m.text != '' `+
			`ORDER BY m.ROWID ASC LIMIT 50;`,
		sinceRowID,
	)
	out, err := a.runCmd(ctx, "sqlite3", "-readonly", "-separator", "\x1f", dbPath, query)
	if err != nil {
		return nil, err
	}
	var res []PolledMessage
	for _, line := range strings.Split(strings.TrimSpace(string(out)), "\n") {
		if line == "" {
			continue
		}
		parts := strings.SplitN(line, "\x1f", 3)
		if len(parts) != 3 {
			continue
		}
		var rowID int64
		if _, err := fmt.Sscanf(strings.TrimSpace(parts[0]), "%d", &rowID); err != nil {
			continue
		}
		res = append(res, PolledMessage{
			RowID:      rowID,
			Sender:     strings.TrimSpace(parts[1]),
			Body:       strings.TrimSpace(parts[2]),
			ReceivedAt: time.Now().UTC(),
		})
	}
	return res, nil
}

// SignalAdapter is the pluggable signal-cli JSON-RPC adapter behind the same
// Transport interface (ready for NixOS homelab or cross-platform activation).
type SignalAdapter struct {
	RPCURL string
}

func (a *SignalAdapter) Name() string { return "signal" }

func (a *SignalAdapter) Health(ctx context.Context) TransportHealth {
	if strings.TrimSpace(a.RPCURL) == "" {
		return TransportHealth{
			Name:      a.Name(),
			Available: false,
			Status:    "unconfigured",
			Detail:    "Configure signal-cli JSON-RPC URL to enable Signal bridge.",
		}
	}
	return TransportHealth{
		Name:      a.Name(),
		Available: true,
		Status:    "configured",
		Detail:    "signal-cli JSON-RPC endpoint configured.",
	}
}

func (a *SignalAdapter) SendAlert(ctx context.Context, payload AlertPayload) (ExternalMessageID, error) {
	if strings.TrimSpace(a.RPCURL) == "" {
		return "", errors.New("signal transport is not configured")
	}
	return "", errors.New("signal-cli JSON-RPC delivery is not yet connected in this build")
}

func (a *SignalAdapter) Receive(ctx context.Context) (<-chan InboundMessage, error) {
	ch := make(chan InboundMessage)
	go func() {
		<-ctx.Done()
		close(ch)
	}()
	return ch, nil
}

func formatAlertText(p AlertPayload) string {
	var b strings.Builder
	if p.TriageCode != "" {
		b.WriteString("[")
		b.WriteString(p.TriageCode)
		b.WriteString("] ")
	}
	if p.Title != "" {
		b.WriteString(p.Title)
		if p.Body != "" {
			b.WriteString("\n")
		}
	}
	b.WriteString(p.Body)
	return strings.TrimSpace(b.String())
}
