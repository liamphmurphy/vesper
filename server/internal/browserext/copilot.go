package browserext

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"net/netip"
	"net/url"
	"regexp"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// High-impact Co-Pilot action gate reasons.
const (
	GateFormSubmit         = "form_submit"
	GateExternalNavigation = "external_navigation"
	GateFileUpload         = "file_upload"
	GateDestructiveAction  = "destructive_action"
	GateCaptcha            = "captcha"
)

// Co-Pilot pause reasons stored in browser_shares.copilot_pause_reason.
const (
	PauseTakeOver = "takeover"
	PauseCaptcha  = "captcha"
)

// CoPilotCommand statuses.
const (
	CmdPending          = "pending"
	CmdAwaitingApproval = "awaiting_approval"
	CmdApproved         = "approved"
	CmdRunning          = "running"
	CmdCompleted        = "completed"
	CmdDenied           = "denied"
	CmdFailed           = "failed"
	CmdCanceled         = "canceled"
)

// CoPilotRect is the bounding box of a Set-of-Mark target in viewport pixels.
type CoPilotRect struct {
	X      float64 `json:"x"`
	Y      float64 `json:"y"`
	Width  float64 `json:"width"`
	Height float64 `json:"height"`
}

// CoPilotElement is one numbered interactive Set-of-Mark element on a delegated tab.
type CoPilotElement struct {
	ID           int         `json:"id"`
	Tag          string      `json:"tag"`
	Role         string      `json:"role"`
	Label        string      `json:"label"`
	Type         string      `json:"type"`
	Href         string      `json:"href"`
	Placeholder  string      `json:"placeholder"`
	ValuePresent bool        `json:"value_present"`
	Checked      *bool       `json:"checked,omitempty"`
	Expanded     *bool       `json:"expanded,omitempty"`
	Sensitive    bool        `json:"sensitive"`
	GatedReason  string      `json:"gated_reason"`
	InForm       bool        `json:"in_form"`
	Rect         CoPilotRect `json:"rect"`
}

// CoPilotState is the live Co-Pilot delegation state for a shared browser tab.
type CoPilotState struct {
	ShareID     uuid.UUID `json:"share_id"`
	ChatID      uuid.UUID `json:"chat_id"`
	ChatTitle   string    `json:"chat_title"`
	TabID       string    `json:"tab_id"`
	URL         string    `json:"url"`
	Title       string    `json:"title"`
	OriginHost  string    `json:"origin_host"`
	Enabled     bool      `json:"enabled"`
	Paused      bool      `json:"paused"`
	PauseReason string    `json:"pause_reason"`
	UpdatedAt   time.Time `json:"updated_at"`
}

// CoPilotCommand is one queued, gated, or completed DOM observation/action command.
type CoPilotCommand struct {
	ID          uuid.UUID       `json:"id"`
	ShareID     uuid.UUID       `json:"share_id"`
	ChatID      uuid.UUID       `json:"chat_id"`
	TabID       string          `json:"tab_id"`
	Kind        string          `json:"kind"`
	Payload     json.RawMessage `json:"payload"`
	Status      string          `json:"status"`
	GateReason  string          `json:"gate_reason"`
	GateSummary string          `json:"gate_summary"`
	Result      json.RawMessage `json:"result"`
	Error       string          `json:"error"`
	CreatedAt   time.Time       `json:"created_at"`
}

// CoPilotCommandResultInput is what the Mac app / browser reports back after
// executing a Co-Pilot observe or act command.
type CoPilotCommandResultInput struct {
	OK              bool             `json:"ok"`
	URL             string           `json:"url"`
	Title           string           `json:"title"`
	Text            string           `json:"text"`
	Screenshot      string           `json:"screenshot"` // base64 JPEG, optional
	Elements        []CoPilotElement `json:"elements"`
	CaptchaDetected bool             `json:"captcha_detected"`
	CaptchaReason   string           `json:"captcha_reason"`
	ActionSummary   string           `json:"action_summary"`
	Error           string           `json:"error"`
}

// CoPilotStoredResult is the structured JSON stored in browser_copilot_commands.result
// (without the raw JPEG bytes, which live in browser_share_screenshots).
type CoPilotStoredResult struct {
	OK              bool             `json:"ok"`
	URL             string           `json:"url"`
	Title           string           `json:"title"`
	Text            string           `json:"text"`
	Elements        []CoPilotElement `json:"elements"`
	CaptchaDetected bool             `json:"captcha_detected"`
	CaptchaReason   string           `json:"captcha_reason"`
	ActionSummary   string           `json:"action_summary"`
	HasScreenshot   bool             `json:"has_screenshot"`
}

var (
	destructiveActionRe = regexp.MustCompile(`(?i)\b(buy|purchase|checkout|place\s+order|order\s+now|pay|payment|confirm\s+payment|delete|remove|destroy|transfer|wire|send|submit|publish|sign\s+out|log\s+out|close\s+account|authorize)\b`)
	sensitiveInputRe    = regexp.MustCompile(`(?i)\b(password|passcode|passphrase|pin|cvv|cvc|security[\s_-]*code|card[\s_-]*number|credit[\s_-]*card|debit[\s_-]*card|ssn|social[\s_-]*security|routing[\s_-]*number|account[\s_-]*number|one[\s_-]?time[\s_-]?(code|password)|otp|2fa|secret|api[\s_-]*key)\b`)
)

// IsSensitiveInput reports whether a Set-of-Mark element is a password, payment,
// identity, or secret input that personas must never type into.
func IsSensitiveInput(el *CoPilotElement) bool {
	if el == nil {
		return false
	}
	if el.Sensitive || strings.EqualFold(strings.TrimSpace(el.Type), "password") {
		return true
	}
	for _, field := range []string{el.Label, el.Placeholder, el.Role, el.Type} {
		if field != "" && sensitiveInputRe.MatchString(field) {
			return true
		}
	}
	return false
}

// ElementDisplayLabel returns a short human-readable label for a Set-of-Mark element.
func ElementDisplayLabel(el *CoPilotElement) string {
	if el == nil {
		return "element"
	}
	for _, candidate := range []string{el.Label, el.Placeholder, el.Href, el.Role, el.Tag} {
		if s := strings.TrimSpace(candidate); s != "" {
			s, _ = Clip(strings.Join(strings.Fields(s), " "), 80)
			return s
		}
	}
	return fmt.Sprintf("element #%d", el.ID)
}

func sameOriginOrSubdomain(origin, target string) bool {
	if origin == "" || target == "" {
		return true
	}
	return origin == target || hostCovered(target, origin)
}

func isLoopbackHost(host string) bool {
	h := strings.TrimSuffix(strings.ToLower(strings.TrimSpace(host)), ".")
	if h == "localhost" || strings.HasSuffix(h, ".localhost") {
		return true
	}
	addr, err := netip.ParseAddr(h)
	return err == nil && addr.IsLoopback()
}

func effectivePort(u *url.URL) string {
	if u == nil {
		return ""
	}
	if p := u.Port(); p != "" {
		return p
	}
	switch strings.ToLower(u.Scheme) {
	case "http":
		return "80"
	case "https":
		return "443"
	default:
		return ""
	}
}

func isDefaultPortPair(a, b string) bool {
	return (a == "80" && b == "443") || (a == "443" && b == "80")
}

func resolveDestURL(currentURL, rawDest string) (*url.URL, string) {
	rawDest = strings.TrimSpace(rawDest)
	if rawDest == "" {
		return nil, ""
	}
	dest, err := url.Parse(rawDest)
	if err != nil {
		return nil, ""
	}
	if !dest.IsAbs() && currentURL != "" {
		if base, err := url.Parse(currentURL); err == nil {
			dest = base.ResolveReference(dest)
		}
	}
	if dest.Scheme != "" && dest.Scheme != "http" && dest.Scheme != "https" {
		return nil, ""
	}
	h, ok := NormalizeHost(dest.Hostname())
	if !ok {
		return nil, ""
	}
	return dest, h
}

func resolveDestHost(currentURL, rawDest string) string {
	_, h := resolveDestURL(currentURL, rawDest)
	return h
}

func formatHostPort(host, port string) string {
	if port == "" {
		return host
	}
	return host + ":" + port
}

// ClassifyActionGate checks whether a Co-Pilot action requires explicit human
// approval before execution. Priority order:
//  1. file_upload
//  2. form_submit
//  3. external_navigation
//  4. destructive_action
func ClassifyActionGate(originHost, currentURL, kind string, el *CoPilotElement, targetURL string, text string) (reason, summary string) {
	label := ElementDisplayLabel(el)

	// 1. file_upload
	if el != nil && ((strings.EqualFold(el.Tag, "input") && strings.EqualFold(el.Type, "file")) || el.GatedReason == GateFileUpload) {
		return GateFileUpload, fmt.Sprintf("Upload a file via %q", label)
	}

	// 2. form_submit
	if el != nil && (strings.EqualFold(el.Type, "submit") ||
		(strings.EqualFold(el.Tag, "input") && strings.EqualFold(el.Type, "image")) ||
		(strings.EqualFold(el.Tag, "button") && el.InForm && !strings.EqualFold(el.Type, "button") && !strings.EqualFold(el.Type, "reset")) ||
		el.GatedReason == GateFormSubmit) {
		return GateFormSubmit, fmt.Sprintf("Submit form via %q", label)
	}
	if kind == "type" && strings.ContainsAny(text, "\r\n") && (el == nil || !strings.EqualFold(el.Tag, "textarea")) {
		return GateFormSubmit, fmt.Sprintf("Type and submit form in %q", label)
	}

	// 3. external_navigation
	var curURL *url.URL
	if strings.TrimSpace(currentURL) != "" {
		if parsed, err := url.Parse(strings.TrimSpace(currentURL)); err == nil {
			curURL = parsed
		}
	}
	origin, _ := NormalizeHost(originHost)
	if origin == "" && currentURL != "" {
		origin = resolveDestHost("", currentURL)
	}
	destRaw := ""
	if kind == "navigate" {
		destRaw = targetURL
	} else if el != nil && strings.TrimSpace(el.Href) != "" {
		destRaw = el.Href
	}
	if destRaw != "" {
		destURL, destHost := resolveDestURL(currentURL, destRaw)
		if origin != "" && destHost != "" {
			if isLoopbackHost(origin) || isLoopbackHost(destHost) {
				if origin != destHost {
					return GateExternalNavigation, fmt.Sprintf("Navigate off %s to %s", origin, destHost)
				}
				curPort := effectivePort(curURL)
				destPort := effectivePort(destURL)
				if curPort != "" && destPort != "" && curPort != destPort {
					return GateExternalNavigation, fmt.Sprintf("Navigate off %s to %s", formatHostPort(origin, curPort), formatHostPort(destHost, destPort))
				}
			} else {
				if !sameOriginOrSubdomain(origin, destHost) {
					return GateExternalNavigation, fmt.Sprintf("Navigate off %s to %s", origin, destHost)
				}
				curPort := effectivePort(curURL)
				destPort := effectivePort(destURL)
				if curPort != "" && destPort != "" && curPort != destPort && !isDefaultPortPair(curPort, destPort) {
					return GateExternalNavigation, fmt.Sprintf("Navigate off %s to %s", formatHostPort(origin, curPort), formatHostPort(destHost, destPort))
				}
			}
		}
	}

	// 4. destructive_action
	if el != nil {
		if el.GatedReason == GateDestructiveAction {
			return GateDestructiveAction, fmt.Sprintf("Perform high-impact action %q", label)
		}
		for _, field := range []string{el.Label, el.Role, el.Href, el.Type} {
			if m := destructiveActionRe.FindString(field); m != "" {
				return GateDestructiveAction, fmt.Sprintf("Perform high-impact action %q (%s)", label, strings.ToLower(strings.TrimSpace(m)))
			}
		}
	}

	return "", ""
}

func stateFromShare(sh store.BrowserShare, chatTitle string) CoPilotState {
	updated := sh.StartedAt
	if sh.SnapshotAt != nil {
		updated = *sh.SnapshotAt
	}
	return CoPilotState{
		ShareID:     sh.ID,
		ChatID:      sh.ChatID,
		ChatTitle:   chatTitle,
		TabID:       sh.TabID,
		URL:         sh.Url,
		Title:       sh.Title,
		OriginHost:  sh.OriginHost,
		Enabled:     sh.CopilotEnabled && sh.StoppedAt == nil,
		Paused:      sh.CopilotPaused,
		PauseReason: sh.CopilotPauseReason,
		UpdatedAt:   updated,
	}
}

func commandFromRow(id, shareID, chatID uuid.UUID, tabID, kind string, payload json.RawMessage, status, gateReason, gateSummary string, result json.RawMessage, errText string, createdAt time.Time) CoPilotCommand {
	if len(payload) == 0 {
		payload = json.RawMessage(`{}`)
	}
	if len(result) == 0 {
		result = json.RawMessage(`{}`)
	}
	return CoPilotCommand{
		ID:          id,
		ShareID:     shareID,
		ChatID:      chatID,
		TabID:       tabID,
		Kind:        kind,
		Payload:     payload,
		Status:      status,
		GateReason:  gateReason,
		GateSummary: gateSummary,
		Result:      result,
		Error:       errText,
		CreatedAt:   createdAt,
	}
}

// CheckNeverShareOrStop verifies rawURL against the built-in and user's
// never-share lists. If blocked, it immediately stops the share with
// StopNeverShare, disables Co-Pilot, and cancels all pending commands.
func (s *Service) CheckNeverShareOrStop(ctx context.Context, userID, shareID uuid.UUID, rawURL string) (bool, error) {
	if strings.TrimSpace(rawURL) == "" {
		return false, nil
	}
	mine, err := s.NeverShareList(ctx, userID)
	if err != nil {
		return false, err
	}
	if _, err := CheckURL(rawURL, mine); err == nil {
		return false, nil
	}
	if _, stopErr := s.Stop(ctx, userID, shareID, StopNeverShare); stopErr != nil && !errors.Is(stopErr, pgx.ErrNoRows) {
		return true, stopErr
	}
	return true, nil
}

// SetCoPilot toggles Co-Pilot Browser Mode on a chat's active browser tab
// (or creates an active share when tabID + rawURL are supplied).
func (s *Service) SetCoPilot(ctx context.Context, ws, userID, chatID uuid.UUID, enabled, paused bool, pauseReason string, shareID *uuid.UUID, tabID, rawURL, title string) (CoPilotState, error) {
	var out CoPilotState
	mine, err := s.NeverShareList(ctx, userID)
	if err != nil {
		return out, err
	}
	tabID = strings.TrimSpace(tabID)
	rawURL = strings.TrimSpace(rawURL)
	title, _ = Clip(strings.Join(strings.Fields(title), " "), MaxTitleRunes)

	if enabled && rawURL != "" {
		if _, err := CheckURL(rawURL, mine); err != nil {
			return out, err
		}
	}

	err = pgx.BeginFunc(ctx, s.Pool, func(tx pgx.Tx) error {
		q := s.Q.WithTx(tx)
		chat, err := q.GetChatSession(ctx, store.GetChatSessionParams{ID: chatID, WorkspaceID: ws})
		if errors.Is(err, pgx.ErrNoRows) || (err == nil && (chat.CreatedBy != userID || chat.Archived)) {
			return apperr.Invalid("chat_id", "not one of your open chats")
		}
		if err != nil {
			return err
		}

		var sh store.BrowserShare
		var found bool
		if shareID != nil && *shareID != uuid.Nil {
			loaded, err := q.GetBrowserShare(ctx, store.GetBrowserShareParams{ID: *shareID, UserID: userID})
			if err != nil && !errors.Is(err, pgx.ErrNoRows) {
				return err
			}
			if err == nil && loaded.ChatID == chat.ID && loaded.StoppedAt == nil {
				sh = loaded
				found = true
			}
		}
		if !found {
			loaded, err := q.ActiveBrowserShareForChat(ctx, store.ActiveBrowserShareForChatParams{ChatID: chat.ID, UserID: userID})
			if err != nil && !errors.Is(err, pgx.ErrNoRows) {
				return err
			}
			if err == nil {
				sh = loaded
				found = true
			}
		}

		if !enabled {
			if !found {
				out = CoPilotState{ChatID: chat.ID, ChatTitle: chat.Title, Enabled: false, UpdatedAt: time.Now()}
				return nil
			}
			sh, err = q.SetBrowserShareCoPilot(ctx, store.SetBrowserShareCoPilotParams{
				ID:                 sh.ID,
				UserID:             userID,
				CopilotEnabled:     false,
				CopilotPaused:      false,
				CopilotPauseReason: "",
			})
			if err != nil {
				return err
			}
			if err := q.CancelPendingCoPilotCommandsForShare(ctx, store.CancelPendingCoPilotCommandsForShareParams{
				ShareID: sh.ID,
				Error:   "Co-Pilot Browser Mode was disabled.",
			}); err != nil {
				return err
			}
			if err := appendSystem(ctx, q, chat.ID, "Co-Pilot Browser Mode disabled for this tab."); err != nil {
				return err
			}
			out = stateFromShare(sh, chat.Title)
			return nil
		}

		// Enabling Co-Pilot.
		if found {
			checkTarget := sh.Url
			if rawURL != "" {
				checkTarget = rawURL
			}
			originHost, err := CheckURL(checkTarget, mine)
			if err != nil {
				// Stop the never-share tab cleanly inside this transaction.
				if _, stopErr := q.StopBrowserShare(ctx, store.StopBrowserShareParams{ID: sh.ID, UserID: userID, StopReason: StopNeverShare}); stopErr != nil && !errors.Is(stopErr, pgx.ErrNoRows) {
					return stopErr
				}
				_ = q.CancelPendingCoPilotCommandsForShare(ctx, store.CancelPendingCoPilotCommandsForShareParams{
					ShareID: sh.ID,
					Error:   stoppedNote(StopNeverShare),
				})
				_ = q.ClearBrowserShareScreenshot(ctx, sh.ID)
				_ = appendSystem(ctx, q, chat.ID, stoppedNote(StopNeverShare))
				return ErrNotShareable
			}
			sh, err = q.SetBrowserShareCoPilot(ctx, store.SetBrowserShareCoPilotParams{
				ID:                 sh.ID,
				UserID:             userID,
				CopilotEnabled:     true,
				CopilotPaused:      paused,
				CopilotPauseReason: strings.TrimSpace(pauseReason),
				OriginHost:         originHost,
				Url:                rawURL,
				Title:              title,
			})
			if err != nil {
				return err
			}
		} else {
			if tabID == "" || rawURL == "" {
				return apperr.Conflict("share a browser tab with this chat first, or provide tab_id and url to enable Co-Pilot")
			}
			if len(tabID) > 64 {
				return apperr.Invalid("tab_id", "1 to 64 characters")
			}
			originHost, err := CheckURL(rawURL, mine)
			if err != nil {
				return err
			}
			if err := q.CancelPendingCoPilotCommandsForTab(ctx, store.CancelPendingCoPilotCommandsForTabParams{
				UserID: userID,
				TabID:  tabID,
				Error:  "the shared browser tab was replaced",
			}); err != nil {
				return err
			}
			if err := q.CancelPendingCoPilotCommandsForChat(ctx, store.CancelPendingCoPilotCommandsForChatParams{
				ChatID: chat.ID,
				Error:  "the shared browser tab was replaced",
			}); err != nil {
				return err
			}
			if err := q.StopBrowserSharesForTab(ctx, store.StopBrowserSharesForTabParams{UserID: userID, TabID: tabID}); err != nil {
				return err
			}
			if err := q.StopBrowserSharesForChat(ctx, chat.ID); err != nil {
				return err
			}
			sh, err = q.CreateBrowserCoPilotShare(ctx, store.CreateBrowserCoPilotShareParams{
				WorkspaceID:        ws,
				UserID:             userID,
				ChatID:             chat.ID,
				TabID:              tabID,
				StartUrl:           rawURL,
				Title:              title,
				CopilotPaused:      paused,
				CopilotPauseReason: strings.TrimSpace(pauseReason),
				OriginHost:         originHost,
			})
			if err != nil {
				return err
			}
		}

		label := sh.Title
		if label == "" {
			label = sh.Url
		}
		note := "Co-Pilot Browser Mode enabled for " + mdLink(label, sh.Url) + ". The persona can observe with browser_observe and act with browser_act (high-impact actions require your approval)."
		if err := appendSystem(ctx, q, chat.ID, note); err != nil {
			return err
		}
		out = stateFromShare(sh, chat.Title)
		return nil
	})
	return out, err
}

// ListPendingCoPilot returns all active Co-Pilot tab sessions and pending,
// approved, or awaiting-approval commands for the user (optionally filtered by tabID).
func (s *Service) ListPendingCoPilot(ctx context.Context, _ uuid.UUID, userID uuid.UUID, tabID string) ([]CoPilotState, []CoPilotCommand, error) {
	tabID = strings.TrimSpace(tabID)
	rows, err := s.Q.ListActiveCoPilotShares(ctx, store.ListActiveCoPilotSharesParams{
		UserID: userID,
		TabID:  tabID,
	})
	if err != nil {
		return nil, nil, err
	}
	sessions := make([]CoPilotState, 0, len(rows))
	for _, r := range rows {
		updated := r.StartedAt
		if r.SnapshotAt != nil {
			updated = *r.SnapshotAt
		}
		sessions = append(sessions, CoPilotState{
			ShareID:     r.ID,
			ChatID:      r.ChatID,
			ChatTitle:   r.ChatTitle,
			TabID:       r.TabID,
			URL:         r.Url,
			Title:       r.Title,
			OriginHost:  r.OriginHost,
			Enabled:     r.CopilotEnabled && r.StoppedAt == nil,
			Paused:      r.CopilotPaused,
			PauseReason: r.CopilotPauseReason,
			UpdatedAt:   updated,
		})
	}
	cmdRows, err := s.Q.ListPendingBrowserCoPilotCommands(ctx, store.ListPendingBrowserCoPilotCommandsParams{
		UserID: userID,
		TabID:  tabID,
	})
	if err != nil {
		return nil, nil, err
	}
	commands := make([]CoPilotCommand, 0, len(cmdRows))
	for _, c := range cmdRows {
		commands = append(commands, commandFromRow(
			c.ID, c.ShareID, c.ChatID, c.TabID, c.Kind, c.Payload,
			c.Status, c.GateReason, c.GateSummary, c.Result, c.Error, c.CreatedAt,
		))
	}
	return sessions, commands, nil
}

// GetActiveCoPilotShare returns the active, enabled, unpaused Co-Pilot share for
// a chat along with its latest Set-of-Mark elements.
func (s *Service) GetActiveCoPilotShare(ctx context.Context, userID, chatID uuid.UUID) (store.BrowserShare, []CoPilotElement, error) {
	share, err := s.Q.ActiveBrowserShareForChat(ctx, store.ActiveBrowserShareForChatParams{ChatID: chatID, UserID: userID})
	if errors.Is(err, pgx.ErrNoRows) {
		return share, nil, apperr.Conflict("no browser tab is shared with this chat right now; ask the person to share a tab and enable Co-Pilot Browser Mode")
	}
	if err != nil {
		return share, nil, err
	}
	if !share.CopilotEnabled {
		return share, nil, apperr.Conflict("this tab is shared read-only (Co-Pilot Browser Mode is off); use browser_snapshot to read it, or ask the person to toggle Co-Pilot on for this tab")
	}
	if share.CopilotPaused {
		if share.CopilotPauseReason == PauseCaptcha {
			return share, nil, apperr.Conflict("Co-Pilot is paused because a CAPTCHA or human verification challenge was detected; ask the person to complete it directly in the browser and resume Co-Pilot")
		}
		return share, nil, apperr.Conflict("Co-Pilot is paused because the person took over control of the browser tab; wait for them to resume Co-Pilot before observing or acting again")
	}
	var elements []CoPilotElement
	if len(share.SomElements) > 0 {
		_ = json.Unmarshal(share.SomElements, &elements)
	}
	return share, elements, nil
}

// EnqueueCoPilotCommand queues a new observe or act command on the chat's active
// Co-Pilot share. If gateReason is non-empty, the command starts in awaiting_approval.
func (s *Service) EnqueueCoPilotCommand(ctx context.Context, ws, userID, chatID uuid.UUID, personaID *uuid.UUID, kind string, payload any, gateReason, gateSummary string) (CoPilotCommand, error) {
	var out CoPilotCommand
	share, _, err := s.GetActiveCoPilotShare(ctx, userID, chatID)
	if err != nil {
		return out, err
	}
	rawPayload := json.RawMessage(`{}`)
	if payload != nil {
		b, err := json.Marshal(payload)
		if err != nil {
			return out, apperr.Invalid("payload", "%v", err)
		}
		rawPayload = b
	}
	status := CmdPending
	if strings.TrimSpace(gateReason) != "" {
		status = CmdAwaitingApproval
	}
	row, err := s.Q.CreateBrowserCoPilotCommand(ctx, store.CreateBrowserCoPilotCommandParams{
		ShareID:     share.ID,
		WorkspaceID: ws,
		UserID:      userID,
		ChatID:      chatID,
		PersonaID:   personaID,
		Kind:        kind,
		Payload:     rawPayload,
		Status:      status,
		GateReason:  strings.TrimSpace(gateReason),
		GateSummary: strings.TrimSpace(gateSummary),
	})
	if err != nil {
		return out, err
	}
	return commandFromRow(
		row.ID, row.ShareID, row.ChatID, share.TabID, row.Kind, row.Payload,
		row.Status, row.GateReason, row.GateSummary, row.Result, row.Error, row.CreatedAt,
	), nil
}

// GetCoPilotCommand loads a single Co-Pilot command belonging to userID.
func (s *Service) GetCoPilotCommand(ctx context.Context, userID, cmdID uuid.UUID) (CoPilotCommand, error) {
	row, err := s.Q.GetBrowserCoPilotCommand(ctx, store.GetBrowserCoPilotCommandParams{ID: cmdID, UserID: userID})
	if err != nil {
		return CoPilotCommand{}, err
	}
	return commandFromRow(
		row.ID, row.ShareID, row.ChatID, row.TabID, row.Kind, row.Payload,
		row.Status, row.GateReason, row.GateSummary, row.Result, row.Error, row.CreatedAt,
	), nil
}

// LatestCoPilotMaxElements returns the most recently requested max_elements value
// for shareID, or 0 if none has been recorded yet.
func (s *Service) LatestCoPilotMaxElements(ctx context.Context, userID, shareID uuid.UUID) (int, error) {
	n, err := s.Q.LatestCoPilotMaxElementsForShare(ctx, store.LatestCoPilotMaxElementsForShareParams{
		ShareID: shareID,
		UserID:  userID,
	})
	if errors.Is(err, pgx.ErrNoRows) {
		return 0, nil
	}
	if err != nil {
		return 0, err
	}
	return int(n), nil
}

// CancelCoPilotCommand cancels a pending or awaiting-approval command (for example
// after a caller timeout or cancellation) so stale actions never execute late.
func (s *Service) CancelCoPilotCommand(ctx context.Context, userID, cmdID uuid.UUID, reason string) (bool, error) {
	rows, err := s.Q.CancelBrowserCoPilotCommand(ctx, store.CancelBrowserCoPilotCommandParams{
		ID:     cmdID,
		UserID: userID,
		Error:  strings.TrimSpace(reason),
	})
	if err != nil {
		return false, err
	}
	return rows > 0, nil
}

// SubmitCoPilotResult records the Mac app's execution result for a Co-Pilot command,
// enforcing never-share auto-revoke, CAPTCHA auto-pause, Set-of-Mark persistence,
// and optional JPEG screenshot storage.
func (s *Service) SubmitCoPilotResult(ctx context.Context, userID, cmdID uuid.UUID, in CoPilotCommandResultInput) (CoPilotCommand, error) {
	var out CoPilotCommand
	existing, err := s.Q.GetBrowserCoPilotCommand(ctx, store.GetBrowserCoPilotCommandParams{ID: cmdID, UserID: userID})
	if err != nil {
		return out, err
	}
	switch existing.Status {
	case CmdPending, CmdApproved, CmdRunning:
	default:
		return out, apperr.Conflict("command is already %s", existing.Status)
	}

	share, err := s.Q.GetBrowserShare(ctx, store.GetBrowserShareParams{ID: existing.ShareID, UserID: userID})
	if err != nil {
		return out, err
	}
	if share.StoppedAt != nil {
		_ = s.Q.CancelPendingCoPilotCommandsForShare(ctx, store.CancelPendingCoPilotCommandsForShareParams{
			ShareID: share.ID,
			Error:   ErrStopped.Error(),
		})
		return out, ErrStopped
	}

	// Never-share enforcement on the resulting URL: revoke immediately if hit.
	if strings.TrimSpace(in.URL) != "" {
		stopped, err := s.CheckNeverShareOrStop(ctx, userID, share.ID, in.URL)
		if err != nil {
			return out, err
		}
		if stopped {
			return s.GetCoPilotCommand(ctx, userID, cmdID)
		}
	}

	var shot []byte
	if strings.TrimSpace(in.Screenshot) != "" {
		if base64.StdEncoding.DecodedLen(len(in.Screenshot)) > MaxScreenshotBytes+3 {
			return out, apperr.Invalid("screenshot", "at most %d bytes", MaxScreenshotBytes)
		}
		b, err := base64.StdEncoding.DecodeString(in.Screenshot)
		if err != nil {
			return out, apperr.Invalid("screenshot", "must be base64")
		}
		if len(b) > MaxScreenshotBytes {
			return out, apperr.Invalid("screenshot", "at most %d bytes", MaxScreenshotBytes)
		}
		if !bytes.HasPrefix(b, []byte{0xFF, 0xD8, 0xFF}) {
			return out, apperr.Invalid("screenshot", "must be a JPEG")
		}
		shot = b
	}

	title, _ := Clip(strings.Join(strings.Fields(in.Title), " "), MaxTitleRunes)
	text := in.Text
	if clipped, cut := Clip(text, MaxTextRunes); cut {
		text = clipped + "\n\n[Vesper cut the page here: it was longer than " + fmt.Sprint(MaxTextRunes) + " characters.]"
	}
	elements := in.Elements
	if elements == nil {
		elements = []CoPilotElement{}
	}
	somJSON, err := json.Marshal(elements)
	if err != nil {
		return out, err
	}

	storedRes := CoPilotStoredResult{
		OK:              in.OK,
		URL:             strings.TrimSpace(in.URL),
		Title:           title,
		Text:            text,
		Elements:        elements,
		CaptchaDetected: in.CaptchaDetected,
		CaptchaReason:   strings.TrimSpace(in.CaptchaReason),
		ActionSummary:   strings.TrimSpace(in.ActionSummary),
		HasScreenshot:   shot != nil,
	}
	resJSON, err := json.Marshal(storedRes)
	if err != nil {
		return out, err
	}

	nextStatus := CmdCompleted
	errText := strings.TrimSpace(in.Error)
	if !in.OK {
		nextStatus = CmdFailed
		if errText == "" {
			errText = "browser action failed"
		}
	}

	updateSnapshot := in.OK || len(in.Elements) > 0 || strings.TrimSpace(in.Text) != ""

	err = pgx.BeginFunc(ctx, s.Pool, func(tx pgx.Tx) error {
		q := s.Q.WithTx(tx)
		if updateSnapshot {
			if _, err := q.UpdateBrowserShareCoPilotSnapshot(ctx, store.UpdateBrowserShareCoPilotSnapshotParams{
				ID:          share.ID,
				UserID:      userID,
				Url:         strings.TrimSpace(in.URL),
				Title:       title,
				PageText:    text,
				SomElements: somJSON,
			}); err != nil {
				if errors.Is(err, pgx.ErrNoRows) {
					return ErrStopped
				}
				return err
			}
		}
		if shot != nil {
			if err := q.SetBrowserShareScreenshot(ctx, store.SetBrowserShareScreenshotParams{
				ShareID: share.ID,
				Jpeg:    shot,
			}); err != nil {
				return err
			}
		}
		if in.CaptchaDetected {
			if _, err := q.SetBrowserShareCoPilotPause(ctx, store.SetBrowserShareCoPilotPauseParams{
				ID:                 share.ID,
				UserID:             userID,
				CopilotPaused:      true,
				CopilotPauseReason: PauseCaptcha,
			}); err != nil {
				return err
			}
			if err := q.CancelPendingCoPilotCommandsForShareExcept(ctx, store.CancelPendingCoPilotCommandsForShareExceptParams{
				ShareID: share.ID,
				Error:   "Co-Pilot paused: CAPTCHA or human verification detected.",
				ID:      cmdID,
			}); err != nil {
				return err
			}
			note := "Co-Pilot paused because the page showed a CAPTCHA or human verification challenge. Complete it directly in the browser, then resume Co-Pilot."
			if err := appendSystem(ctx, q, share.ChatID, note); err != nil {
				return err
			}
		}
		updated, err := q.CompleteBrowserCoPilotCommand(ctx, store.CompleteBrowserCoPilotCommandParams{
			ID:     cmdID,
			UserID: userID,
			Status: nextStatus,
			Result: resJSON,
			Error:  errText,
		})
		if errors.Is(err, pgx.ErrNoRows) {
			return apperr.Conflict("command is no longer active")
		}
		if err != nil {
			return err
		}
		out = commandFromRow(
			updated.ID, updated.ShareID, updated.ChatID, existing.TabID, updated.Kind, updated.Payload,
			updated.Status, updated.GateReason, updated.GateSummary, updated.Result, updated.Error, updated.CreatedAt,
		)
		return nil
	})
	return out, err
}

// DecideCoPilotCommand approves or denies a gated command in awaiting_approval.
func (s *Service) DecideCoPilotCommand(ctx context.Context, userID, cmdID uuid.UUID, approved bool, note string) (CoPilotCommand, error) {
	var out CoPilotCommand
	existing, err := s.Q.GetBrowserCoPilotCommand(ctx, store.GetBrowserCoPilotCommandParams{ID: cmdID, UserID: userID})
	if err != nil {
		return out, err
	}
	if existing.Status != CmdAwaitingApproval {
		return out, apperr.Conflict("command is %s, not awaiting approval", existing.Status)
	}
	status := CmdApproved
	errText := ""
	if !approved {
		status = CmdDenied
		errText = strings.TrimSpace(note)
		if errText == "" {
			errText = "The person denied this browser action."
		}
	}
	updated, err := s.Q.DecideBrowserCoPilotCommand(ctx, store.DecideBrowserCoPilotCommandParams{
		ID:     cmdID,
		UserID: userID,
		Status: status,
		Error:  errText,
	})
	if errors.Is(err, pgx.ErrNoRows) {
		return out, apperr.Conflict("command is no longer awaiting approval")
	}
	if err != nil {
		return out, err
	}
	return commandFromRow(
		updated.ID, updated.ShareID, updated.ChatID, existing.TabID, updated.Kind, updated.Payload,
		updated.Status, updated.GateReason, updated.GateSummary, updated.Result, updated.Error, updated.CreatedAt,
	), nil
}

// TakeOverCoPilot immediately pauses Co-Pilot and cancels pending commands when
// resume == false, or resumes Co-Pilot when resume == true.
func (s *Service) TakeOverCoPilot(ctx context.Context, ws, userID uuid.UUID, shareID, chatID *uuid.UUID, tabID string, resume bool) (CoPilotState, error) {
	var out CoPilotState
	tabID = strings.TrimSpace(tabID)
	err := pgx.BeginFunc(ctx, s.Pool, func(tx pgx.Tx) error {
		q := s.Q.WithTx(tx)
		var sh store.BrowserShare
		var err error
		switch {
		case shareID != nil && *shareID != uuid.Nil:
			sh, err = q.GetBrowserShare(ctx, store.GetBrowserShareParams{ID: *shareID, UserID: userID})
		case chatID != nil && *chatID != uuid.Nil:
			sh, err = q.ActiveBrowserShareForChat(ctx, store.ActiveBrowserShareForChatParams{ChatID: *chatID, UserID: userID})
		case tabID != "":
			sh, err = q.ActiveBrowserShareForTab(ctx, store.ActiveBrowserShareForTabParams{UserID: userID, TabID: tabID})
		default:
			return apperr.Invalid("share_id", "provide share_id, chat_id, or tab_id")
		}
		if err != nil {
			return err
		}
		if sh.StoppedAt != nil {
			return ErrStopped
		}

		paused := !resume
		pauseReason := ""
		if paused {
			pauseReason = PauseTakeOver
		}
		sh, err = q.SetBrowserShareCoPilotPause(ctx, store.SetBrowserShareCoPilotPauseParams{
			ID:                 sh.ID,
			UserID:             userID,
			CopilotPaused:      paused,
			CopilotPauseReason: pauseReason,
		})
		if err != nil {
			return err
		}
		if paused {
			if err := q.CancelPendingCoPilotCommandsForShare(ctx, store.CancelPendingCoPilotCommandsForShareParams{
				ShareID: sh.ID,
				Error:   "The person took over control of the browser tab.",
			}); err != nil {
				return err
			}
			if err := appendSystem(ctx, q, sh.ChatID, "You took over the Co-Pilot browser tab. Persona actions are paused until you resume Co-Pilot."); err != nil {
				return err
			}
		} else {
			if err := appendSystem(ctx, q, sh.ChatID, "Resumed Co-Pilot Browser Mode for this tab."); err != nil {
				return err
			}
		}

		chatTitle := ""
		if chat, err := q.GetChatSession(ctx, store.GetChatSessionParams{ID: sh.ChatID, WorkspaceID: ws}); err == nil {
			chatTitle = chat.Title
		}
		out = stateFromShare(sh, chatTitle)
		return nil
	})
	return out, err
}
