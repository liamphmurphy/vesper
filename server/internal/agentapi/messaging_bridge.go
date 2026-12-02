package agentapi

import (
	"context"
	"strings"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

type ListMessagingBridgesIn struct{}

func listMessagingBridgesTool(ctx context.Context, d Deps, c agents.Caller, _ ListMessagingBridgesIn) (any, error) {
	if d.MsgBridge == nil {
		return map[string]any{"enabled": false, "transports": []any{}}, nil
	}
	cfg, err := d.MsgBridge.GetConfig(ctx, c.Agent.WorkspaceID)
	if err != nil {
		return nil, err
	}
	pending, err := d.MsgBridge.ListPendingTriage(ctx, c.Agent.WorkspaceID)
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"enabled":              cfg.Enabled,
		"transport":            cfg.Transport,
		"allowlisted_count":    len(cfg.AllowlistedSender),
		"quiet_hours_enabled":  cfg.QuietHoursEnabled,
		"coalesce_window_sec":  cfg.CoalesceWindowSec,
		"high_risk_confirm":    cfg.HighRiskConfirm,
		"transports":           d.MsgBridge.Health(ctx),
		"pending_triage_count": len(pending),
	}, nil
}

type SendChannelNotificationIn struct {
	Title            string `json:"title,omitempty" jsonschema:"Short notification title"`
	Body             string `json:"body" jsonschema:"Plain-text notification body (secrets are automatically scrubbed)"`
	BypassQuietHours bool   `json:"bypass_quiet_hours,omitempty" jsonschema:"Set true only for urgent alerts that should bypass quiet hours"`
}

func sendChannelNotificationTool(ctx context.Context, d Deps, c agents.Caller, in SendChannelNotificationIn) (any, error) {
	if d.MsgBridge == nil {
		return nil, apperr.Conflict("Messaging bridge is not configured on this server.")
	}
	body := strings.TrimSpace(in.Body)
	if body == "" {
		return nil, apperr.Invalid("body", "body is required")
	}
	extID, err := d.MsgBridge.SendNotification(ctx, c.Agent.WorkspaceID, strings.TrimSpace(in.Title), body, in.BypassQuietHours)
	if err != nil {
		return nil, apperr.Conflict("%s", err.Error())
	}
	return map[string]any{
		"sent":        true,
		"external_id": extID,
	}, nil
}
