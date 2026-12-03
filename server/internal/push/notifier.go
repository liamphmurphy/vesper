// Package push delivers direct Apple Push Notification service (APNs) alerts
// to paired companion devices using a workspace's .p8 Auth Key (no relay server).
package push

import (
	"context"
	"encoding/hex"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/google/uuid"
)

const (
	// DefaultBundleID is the iOS companion app's bundle identifier (APNs apns-topic).
	DefaultBundleID = "com.liamphmurphy.vesper.companion"

	// APNs environments.
	EnvProduction = "production"
	EnvSandbox    = "sandbox"

	// iOS UNNotificationCategory identifiers mirrored in VesperCore's CompanionPushLogic.
	CategoryApproval    = "VESPER_APPROVAL"
	CategoryPushRequest = "VESPER_PUSH_REQUEST"
	CategoryQuestion    = "VESPER_QUESTION"
	CategoryInfo        = "VESPER_INFO"

	// ActivityKit Live Activity APNs event names and Swift ActivityAttributes type name.
	LiveActivityEventStart     = "start"
	LiveActivityEventUpdate    = "update"
	LiveActivityEventEnd       = "end"
	LiveActivityAttributesType = "AgentRunActivityAttributes"
)

var (
	// ErrUnregistered is returned by a Notifier when the push provider reports
	// that a device token is no longer valid (e.g. APNs 410 Gone or BadDeviceToken).
	ErrUnregistered = errors.New("push: device token unregistered")
	// ErrNotConfigured means the workspace has no APNs .p8 configuration saved.
	ErrNotConfigured = errors.New("push: APNs is not configured")
	// ErrDisabled means APNs delivery is explicitly disabled for the workspace.
	ErrDisabled = errors.New("push: APNs is disabled")
)

// ActionTarget carries the structured metadata iOS needs to execute inline
// Approve / Decline / Reply actions or deep-link straight to the relevant screen.
type ActionTarget struct {
	ItemID        string `json:"item_id,omitempty"`
	Kind          string `json:"kind,omitempty"`
	Href          string `json:"href,omitempty"`
	RunID         string `json:"run_id,omitempty"`
	TicketKey     string `json:"ticket_key,omitempty"`
	AgentHandle   string `json:"agent_handle,omitempty"`
	PushRequestID string `json:"push_request_id,omitempty"`
}

// Alert is a single user-facing push notification ready for delivery.
type Alert struct {
	ID         string
	Title      string
	Body       string
	Badge      int
	Category   string
	ThreadID   string
	CollapseID string
	Target     ActionTarget
	CreatedAt  time.Time
}

// DeviceTarget identifies one paired device's push registration.
type DeviceTarget struct {
	DeviceID    uuid.UUID
	DeviceName  string
	Token       string
	Environment string
}

// Notifier is the pluggable push transport abstraction (APNs in production,
// fake in unit tests, extensible to other transports later).
type Notifier interface {
	Send(ctx context.Context, target DeviceTarget, alert Alert) error
}

// LiveActivityAttributes is the immutable per-run payload decoded by ActivityKit
// into `AgentRunActivityAttributes` on iOS when a Live Activity starts via APNs.
// Timestamps are Unix epoch seconds so Swift's default JSONDecoder never mismatches
// Apple's 2001 reference date.
type LiveActivityAttributes struct {
	RunID          string `json:"run_id"`
	Title          string `json:"title"`
	Harness        string `json:"harness"`
	AgentName      string `json:"agent_name"`
	Purpose        string `json:"purpose"`
	TicketKey      string `json:"ticket_key,omitempty"`
	ChatID         string `json:"chat_id,omitempty"`
	StartedAtEpoch int64  `json:"started_at"`
}

// LiveActivityContentState is the mutable Live Activity state decoded by ActivityKit
// into `AgentRunActivityAttributes.ContentState` on iOS for start, update, and end pushes.
type LiveActivityContentState struct {
	State          string `json:"state"`
	StatusLabel    string `json:"status_label"`
	CurrentStep    string `json:"current_step,omitempty"`
	ToolCalls      int    `json:"tool_calls"`
	StepsDone      int    `json:"steps_done"`
	StepsTotal     int    `json:"steps_total"`
	NeedsAttention bool   `json:"needs_attention"`
	UpdatedAtEpoch int64  `json:"updated_at"`
}

// LiveActivityPush describes one ActivityKit start, update, or end APNs delivery.
type LiveActivityPush struct {
	Event         string
	Timestamp     time.Time
	DismissalDate *time.Time
	Attributes    *LiveActivityAttributes
	ContentState  LiveActivityContentState
	AlertTitle    string
	AlertBody     string
	Priority      int // 10 (immediate) or 5 (power-saving); defaults to 10.
}

// LiveActivityNotifier is optionally implemented by Notifiers that support APNs
// `liveactivity` pushes (APNSClient implements both Notifier and LiveActivityNotifier).
type LiveActivityNotifier interface {
	SendLiveActivity(ctx context.Context, target DeviceTarget, la LiveActivityPush) error
}

// ValidateDeviceToken normalizes and validates a hex-encoded APNs device or ActivityKit push token.
// Standard APNs device tokens are 64 hex chars; ActivityKit push-to-start and update tokens
// can exceed 256 hex chars (typically 160-256 bytes / 320-512 hex chars).
func ValidateDeviceToken(raw string) (string, error) {
	cleaned := strings.ToLower(strings.TrimSpace(raw))
	cleaned = strings.NewReplacer(" ", "", "<", "", ">", "", "-", "").Replace(cleaned)
	if len(cleaned) < 32 || len(cleaned) > 1024 || len(cleaned)%2 != 0 {
		return "", fmt.Errorf("push: device token must be 32-1024 hex characters")
	}
	if _, err := hex.DecodeString(cleaned); err != nil {
		return "", fmt.Errorf("push: device token must be valid hex")
	}
	return cleaned, nil
}

// ValidateEnvironment normalizes an APNs environment string ("production" or "sandbox").
func ValidateEnvironment(raw string) (string, error) {
	env := strings.ToLower(strings.TrimSpace(raw))
	if env == "" {
		return EnvProduction, nil
	}
	switch env {
	case EnvProduction, EnvSandbox:
		return env, nil
	default:
		return "", fmt.Errorf("push: environment must be %q or %q", EnvProduction, EnvSandbox)
	}
}
