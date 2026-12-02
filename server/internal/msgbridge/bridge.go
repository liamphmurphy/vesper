package msgbridge

import (
	"context"
	"errors"
	"fmt"
	"os/exec"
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

// IMessageAdapter delivers alerts via macOS Messages.app (osascript) when
// running on macOS. Inbound messages arrive via the macOS host helper posting
// to POST /api/v1/messaging-bridge/inbound.
type IMessageAdapter struct {
	// ExecCommand allows tests to intercept osascript invocations.
	ExecCommand func(ctx context.Context, name string, args ...string) ([]byte, error)
	// PlatformOverride lets tests simulate darwin/linux.
	PlatformOverride string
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
	ch := make(chan InboundMessage)
	go func() {
		<-ctx.Done()
		close(ch)
	}()
	return ch, nil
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
