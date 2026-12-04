package push

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	// Keep ended Live Activities on the Lock Screen briefly so the person can see
	// the outcome before iOS auto-dismisses them.
	liveActivityEndDismissalDelay = 5 * time.Minute

	// Chat runs with zero tool calls wait briefly before pushing a Live Activity so
	// 1-second conversational replies don't flicker Dynamic Island.
	liveActivityChatGracePeriod = 4 * time.Second

	// Throttle pure tool-call counter increments to preserve APNs Live Activity budget.
	liveActivityMinCounterInterval = 5 * time.Second
)

// RegisterLiveActivityStartToken stores the iOS ActivityKit push-to-start token on
// an active paired companion device.
func (s *Service) RegisterLiveActivityStartToken(ctx context.Context, deviceID uuid.UUID, rawToken, rawEnv string) (store.CompanionDevice, error) {
	token, err := ValidateDeviceToken(rawToken)
	if err != nil {
		return store.CompanionDevice{}, apperr.Invalid("token", "%s", err.Error())
	}
	env, err := ValidateEnvironment(rawEnv)
	if err != nil {
		return store.CompanionDevice{}, apperr.Invalid("environment", "%s", err.Error())
	}
	dev, err := s.queries().UpdateCompanionDeviceLiveActivityStartToken(ctx, store.UpdateCompanionDeviceLiveActivityStartTokenParams{
		ID:                     deviceID,
		LiveActivityStartToken: token,
		ApnsEnvironment:        env,
	})
	if errors.Is(err, pgx.ErrNoRows) {
		return store.CompanionDevice{}, apperr.ErrNotFound
	}
	return dev, err
}

// ClearLiveActivityStartToken clears the ActivityKit push-to-start token from a companion device.
func (s *Service) ClearLiveActivityStartToken(ctx context.Context, deviceID uuid.UUID) error {
	return s.queries().ClearCompanionDeviceLiveActivityStartToken(ctx, deviceID)
}

// RegisterLiveActivityToken binds an iOS ActivityKit per-run push update token to a
// paired companion device and a run belonging to the device's workspace.
func (s *Service) RegisterLiveActivityToken(ctx context.Context, deviceID, runID uuid.UUID, rawToken string) (store.CompanionLiveActivityToken, error) {
	token, err := ValidateDeviceToken(rawToken)
	if err != nil {
		return store.CompanionLiveActivityToken{}, apperr.Invalid("token", "%s", err.Error())
	}
	row, err := s.queries().UpsertCompanionLiveActivityToken(ctx, store.UpsertCompanionLiveActivityTokenParams{
		DeviceID:  deviceID,
		RunID:     runID,
		PushToken: token,
	})
	if errors.Is(err, pgx.ErrNoRows) {
		return store.CompanionLiveActivityToken{}, apperr.ErrNotFound
	}
	return row, err
}

// ClearLiveActivityToken removes a device's ActivityKit push update token for one run.
func (s *Service) ClearLiveActivityToken(ctx context.Context, deviceID, runID uuid.UUID) error {
	return s.queries().DeleteCompanionLiveActivityToken(ctx, store.DeleteCompanionLiveActivityTokenParams{
		DeviceID: deviceID,
		RunID:    runID,
	})
}

func (s *Service) liveActivityNotifierFor(ctx context.Context, workspaceID uuid.UUID) (LiveActivityNotifier, string, error) {
	notifier, defaultEnv, err := s.notifierFor(ctx, workspaceID)
	if err != nil {
		return nil, "", err
	}
	la, ok := notifier.(LiveActivityNotifier)
	if !ok {
		return nil, "", nil
	}
	return la, defaultEnv, nil
}

// StartLiveActivityForUser sends an APNs push-to-start Live Activity payload to every
// active paired device for userID that has a push-to-start token and does not already
// track runID locally.
func (s *Service) StartLiveActivityForUser(
	ctx context.Context,
	workspaceID, userID, runID uuid.UUID,
	attrs LiveActivityAttributes,
	state LiveActivityContentState,
) ([]DeliveryResult, error) {
	notifier, defaultEnv, err := s.liveActivityNotifierFor(ctx, workspaceID)
	if err != nil || notifier == nil {
		return nil, err
	}
	devices, err := s.queries().ListLiveActivityStartDevices(ctx, userID)
	if err != nil {
		return nil, err
	}
	if len(devices) == 0 {
		return nil, nil
	}

	// Skip devices that already started this run's Live Activity locally and registered an update token.
	existingTokens, err := s.queries().ListCompanionLiveActivityTokensForUserRun(ctx, store.ListCompanionLiveActivityTokensForUserRunParams{
		UserID: userID,
		RunID:  runID,
	})
	if err != nil {
		return nil, err
	}
	alreadyTracked := make(map[uuid.UUID]struct{}, len(existingTokens))
	for _, t := range existingTokens {
		alreadyTracked[t.DeviceID] = struct{}{}
	}

	now := time.Now().UTC()
	alertTitle := attrs.AgentName
	if strings.TrimSpace(alertTitle) == "" {
		alertTitle = "Vesper"
	}
	alertTitle = fmt.Sprintf("%s started working", clipText(alertTitle, 40))

	laPush := LiveActivityPush{
		Event:        LiveActivityEventStart,
		Timestamp:    now,
		Attributes:   &attrs,
		ContentState: state,
		AlertTitle:   alertTitle,
		AlertBody:    clipText(attrs.Title, 120),
		Priority:     10,
	}

	results := make([]DeliveryResult, 0, len(devices))
	for _, d := range devices {
		if _, skip := alreadyTracked[d.ID]; skip {
			continue
		}
		env := d.ApnsEnvironment
		if env == "" {
			env = defaultEnv
		}
		target := DeviceTarget{
			DeviceID:    d.ID,
			DeviceName:  d.Name,
			Token:       d.LiveActivityStartToken,
			Environment: env,
		}
		res := DeliveryResult{DeviceID: d.ID, DeviceName: d.Name, Environment: env}
		if err := notifier.SendLiveActivity(ctx, target, laPush); err != nil {
			res.Error = err.Error()
			if errors.Is(err, ErrUnregistered) {
				s.log().Info("clearing unregistered live activity start token", "device_id", d.ID, "device_name", d.Name)
				_ = s.queries().ClearCompanionDeviceLiveActivityStartToken(ctx, d.ID)
			} else {
				s.log().Warn("APNs live activity start failed", "device_id", d.ID, "run_id", runID, "err", err)
			}
		} else {
			res.Sent = true
		}
		results = append(results, res)
	}
	return results, nil
}

// UpdateLiveActivityForUser sends an APNs Live Activity content-state update to every
// paired device tracking runID.
func (s *Service) UpdateLiveActivityForUser(
	ctx context.Context,
	workspaceID, userID, runID uuid.UUID,
	state LiveActivityContentState,
	highPriority bool,
) ([]DeliveryResult, error) {
	notifier, defaultEnv, err := s.liveActivityNotifierFor(ctx, workspaceID)
	if err != nil || notifier == nil {
		return nil, err
	}
	tokens, err := s.queries().ListCompanionLiveActivityTokensForUserRun(ctx, store.ListCompanionLiveActivityTokensForUserRunParams{
		UserID: userID,
		RunID:  runID,
	})
	if err != nil {
		return nil, err
	}
	if len(tokens) == 0 {
		return nil, nil
	}

	priority := 5
	if highPriority {
		priority = 10
	}
	laPush := LiveActivityPush{
		Event:        LiveActivityEventUpdate,
		Timestamp:    time.Now().UTC(),
		ContentState: state,
		Priority:     priority,
	}

	results := make([]DeliveryResult, 0, len(tokens))
	for _, t := range tokens {
		env := t.ApnsEnvironment
		if env == "" {
			env = defaultEnv
		}
		target := DeviceTarget{
			DeviceID:    t.DeviceID,
			DeviceName:  t.DeviceName,
			Token:       t.PushToken,
			Environment: env,
		}
		res := DeliveryResult{DeviceID: t.DeviceID, DeviceName: t.DeviceName, Environment: env}
		if err := notifier.SendLiveActivity(ctx, target, laPush); err != nil {
			res.Error = err.Error()
			if errors.Is(err, ErrUnregistered) {
				_ = s.ClearLiveActivityToken(ctx, t.DeviceID, runID)
			} else {
				s.log().Warn("APNs live activity update failed", "device_id", t.DeviceID, "run_id", runID, "err", err)
			}
		} else {
			res.Sent = true
		}
		results = append(results, res)
	}
	return results, nil
}

// EndLiveActivityForUser sends an APNs Live Activity `end` push (with a short dismissal
// grace period so the outcome stays glanceable on the Lock Screen) and cleans up stored
// per-run update tokens.
func (s *Service) EndLiveActivityForUser(
	ctx context.Context,
	workspaceID, userID, runID uuid.UUID,
	state LiveActivityContentState,
) ([]DeliveryResult, error) {
	notifier, defaultEnv, err := s.liveActivityNotifierFor(ctx, workspaceID)
	if err != nil {
		return nil, err
	}
	tokens, err := s.queries().ListCompanionLiveActivityTokensForUserRun(ctx, store.ListCompanionLiveActivityTokensForUserRunParams{
		UserID: userID,
		RunID:  runID,
	})
	if err != nil {
		return nil, err
	}
	if len(tokens) == 0 || notifier == nil {
		return nil, nil
	}

	now := time.Now().UTC()
	dismissAt := now.Add(liveActivityEndDismissalDelay)
	laPush := LiveActivityPush{
		Event:         LiveActivityEventEnd,
		Timestamp:     now,
		DismissalDate: &dismissAt,
		ContentState:  state,
		Priority:      10,
	}

	results := make([]DeliveryResult, 0, len(tokens))
	for _, t := range tokens {
		env := t.ApnsEnvironment
		if env == "" {
			env = defaultEnv
		}
		target := DeviceTarget{
			DeviceID:    t.DeviceID,
			DeviceName:  t.DeviceName,
			Token:       t.PushToken,
			Environment: env,
		}
		res := DeliveryResult{DeviceID: t.DeviceID, DeviceName: t.DeviceName, Environment: env}
		if err := notifier.SendLiveActivity(ctx, target, laPush); err != nil {
			res.Error = err.Error()
			s.log().Warn("APNs live activity end failed", "device_id", t.DeviceID, "run_id", runID, "err", err)
		} else {
			res.Sent = true
		}
		_ = s.ClearLiveActivityToken(ctx, t.DeviceID, runID)
		results = append(results, res)
	}
	return results, nil
}

// FormatRunStatusLabel produces the human-readable status label mirrored by
// VesperCore's `CompanionActivityLogic.stateLabel`.
func FormatRunStatusLabel(state, waitReason string) string {
	switch state {
	case "starting":
		return "Starting"
	case "running":
		return "Working"
	case "queued":
		return "Queued"
	case "waiting_for_quota":
		return "Waiting for quota"
	case "paused":
		return "Paused"
	case "completed":
		return "Completed"
	case "failed":
		return "Failed"
	case "cancelled":
		return "Cancelled"
	case "waiting":
		switch waitReason {
		case "approval":
			return "Waiting for approval"
		case "human_reply":
			return "Waiting for reply"
		case "mockup_review":
			return "Waiting for mockup review"
		case "delegation":
			return "Waiting on subagent"
		case "checks":
			return "Running checks"
		case "pause":
			return "Paused"
		default:
			return "Waiting"
		}
	default:
		if state == "" {
			return "Working"
		}
		return strings.ToUpper(state[:1]) + strings.ReplaceAll(state[1:], "_", " ")
	}
}

// RunNeedsAttention reports whether a run is paused or waiting for human input.
func RunNeedsAttention(state, waitReason string) bool {
	if state != "waiting" && state != "paused" {
		return false
	}
	if waitReason == "" {
		return state == "paused"
	}
	return waitReason != "delegation" && waitReason != "checks"
}

func isRunTerminal(state string) bool {
	switch state {
	case "completed", "failed", "cancelled":
		return true
	default:
		return false
	}
}

func isRunLive(state string) bool {
	switch state {
	case "queued", "starting", "running", "waiting", "paused", "waiting_for_quota":
		return true
	default:
		return false
	}
}

type liveActivityRunSnapshot struct {
	RunID       uuid.UUID
	State       string
	WaitReason  string
	Harness     string
	Purpose     string
	AgentName   string
	TicketKey   string
	ChatID      string
	Title       string
	StartedAt   time.Time
	ToolCalls   int
	StepsDone   int
	StepsTotal  int
	CurrentStep string
}

func (r liveActivityRunSnapshot) attributes() LiveActivityAttributes {
	title := strings.TrimSpace(r.Title)
	if title == "" && strings.TrimSpace(r.TicketKey) != "" {
		title = r.TicketKey
	}
	if title == "" {
		purpose := r.Purpose
		if purpose == "" {
			purpose = "agent"
		}
		title = strings.ToUpper(purpose[:1]) + purpose[1:] + " run"
	}
	return LiveActivityAttributes{
		RunID:          r.RunID.String(),
		Title:          clipText(title, 90),
		Harness:        r.Harness,
		AgentName:      clipText(r.AgentName, 40),
		Purpose:        r.Purpose,
		TicketKey:      r.TicketKey,
		ChatID:         r.ChatID,
		StartedAtEpoch: r.StartedAt.UTC().Unix(),
	}
}

func (r liveActivityRunSnapshot) contentState(now time.Time) LiveActivityContentState {
	return LiveActivityContentState{
		State:          r.State,
		StatusLabel:    FormatRunStatusLabel(r.State, r.WaitReason),
		CurrentStep:    clipText(r.CurrentStep, 90),
		ToolCalls:      r.ToolCalls,
		StepsDone:      r.StepsDone,
		StepsTotal:     r.StepsTotal,
		NeedsAttention: RunNeedsAttention(r.State, r.WaitReason),
		UpdatedAtEpoch: now.UTC().Unix(),
	}
}

func (r liveActivityRunSnapshot) eligibleForStart(now time.Time) bool {
	if !isRunLive(r.State) {
		return false
	}
	if r.Purpose != "chat" && r.Purpose != "space_coordinator" {
		return true
	}
	return r.ToolCalls > 0 || r.StepsTotal > 0 || RunNeedsAttention(r.State, r.WaitReason) || now.Sub(r.StartedAt) >= liveActivityChatGracePeriod
}

type trackedLiveRun struct {
	StartedSent bool
	LastState   LiveActivityContentState
	LastPushAt  time.Time
}

func contentStateMajorChanged(prev, next LiveActivityContentState) bool {
	return prev.State != next.State ||
		prev.StatusLabel != next.StatusLabel ||
		prev.CurrentStep != next.CurrentStep ||
		prev.StepsDone != next.StepsDone ||
		prev.StepsTotal != next.StepsTotal ||
		prev.NeedsAttention != next.NeedsAttention
}

// SyncLiveActivitiesUser reconciles active and recently finished top-level runs for
// one user and sends ActivityKit start, update, and end APNs pushes as runs progress.
func (d *Dispatcher) SyncLiveActivitiesUser(ctx context.Context, workspaceID, userID uuid.UUID) error {
	now := time.Now().UTC()

	// Collect any run IDs currently tracked in memory or holding a device push token so we
	// detect terminal transitions even after a run leaves the live set.
	tokenRunIDs, err := d.Q.ListTrackedLiveActivityRunIDsForUser(ctx, userID)
	if err != nil {
		return err
	}

	d.mu.Lock()
	userRuns, ok := d.trackedRuns[userID]
	if !ok {
		userRuns = make(map[uuid.UUID]*trackedLiveRun)
		d.trackedRuns[userID] = userRuns
	}
	baselineDone := d.liveBaselineDone[userID]
	extraIDSet := make(map[uuid.UUID]struct{}, len(userRuns)+len(tokenRunIDs))
	for id := range userRuns {
		extraIDSet[id] = struct{}{}
	}
	for _, id := range tokenRunIDs {
		extraIDSet[id] = struct{}{}
	}
	d.mu.Unlock()

	extraIDs := make([]uuid.UUID, 0, len(extraIDSet))
	for id := range extraIDSet {
		extraIDs = append(extraIDs, id)
	}

	snapshots, err := d.queryLiveActivityRuns(ctx, workspaceID, extraIDs)
	if err != nil {
		return err
	}

	type startOp struct {
		runID uuid.UUID
		attrs LiveActivityAttributes
		state LiveActivityContentState
	}
	type updateOp struct {
		runID        uuid.UUID
		state        LiveActivityContentState
		highPriority bool
	}
	type endOp struct {
		runID uuid.UUID
		state LiveActivityContentState
	}

	var starts []startOp
	var updates []updateOp
	var ends []endOp

	tokenRunSet := make(map[uuid.UUID]struct{}, len(tokenRunIDs))
	for _, id := range tokenRunIDs {
		tokenRunSet[id] = struct{}{}
	}

	d.mu.Lock()
	userRuns = d.trackedRuns[userID]
	for _, snap := range snapshots {
		state := snap.contentState(now)
		_, hasToken := tokenRunSet[snap.RunID]
		prev, tracked := userRuns[snap.RunID]

		if isRunTerminal(snap.State) {
			if tracked || hasToken {
				ends = append(ends, endOp{runID: snap.RunID, state: state})
				delete(userRuns, snap.RunID)
			}
			continue
		}
		if !isRunLive(snap.State) {
			continue
		}

		if !baselineDone {
			// Seed baseline silently on startup so restarts don't flood fresh start pushes,
			// while still letting future updates/ends flow for any already-registered token.
			userRuns[snap.RunID] = &trackedLiveRun{
				StartedSent: true,
				LastState:   state,
				LastPushAt:  now,
			}
			continue
		}

		if !tracked {
			if hasToken {
				// Started locally by the iOS app; track it and send updates going forward.
				userRuns[snap.RunID] = &trackedLiveRun{
					StartedSent: true,
					LastState:   state,
					LastPushAt:  now,
				}
				continue
			}
			if !snap.eligibleForStart(now) {
				continue
			}
			userRuns[snap.RunID] = &trackedLiveRun{
				StartedSent: true,
				LastState:   state,
				LastPushAt:  now,
			}
			starts = append(starts, startOp{
				runID: snap.RunID,
				attrs: snap.attributes(),
				state: state,
			})
			continue
		}

		major := contentStateMajorChanged(prev.LastState, state)
		counterChanged := prev.LastState.ToolCalls != state.ToolCalls
		if major || (counterChanged && now.Sub(prev.LastPushAt) >= liveActivityMinCounterInterval) {
			prev.LastState = state
			prev.LastPushAt = now
			if hasToken {
				updates = append(updates, updateOp{
					runID:        snap.RunID,
					state:        state,
					highPriority: major || state.NeedsAttention,
				})
			}
		}
	}
	d.liveBaselineDone[userID] = true
	d.mu.Unlock()

	for _, op := range starts {
		if _, err := d.Service.StartLiveActivityForUser(ctx, workspaceID, userID, op.runID, op.attrs, op.state); err != nil {
			return err
		}
	}
	for _, op := range updates {
		if _, err := d.Service.UpdateLiveActivityForUser(ctx, workspaceID, userID, op.runID, op.state, op.highPriority); err != nil {
			return err
		}
	}
	for _, op := range ends {
		if _, err := d.Service.EndLiveActivityForUser(ctx, workspaceID, userID, op.runID, op.state); err != nil {
			return err
		}
	}
	return nil
}

func (d *Dispatcher) queryLiveActivityRuns(ctx context.Context, workspaceID uuid.UUID, extraRunIDs []uuid.UUID) ([]liveActivityRunSnapshot, error) {
	if extraRunIDs == nil {
		extraRunIDs = []uuid.UUID{}
	}
	rows, err := d.Pool.Query(ctx, `
		SELECT
			r.id,
			r.state,
			coalesce(r.wait_reason, '')::text,
			r.harness,
			r.purpose,
			coalesce(a.name, '')::text,
			coalesce(t.key, '')::text,
			coalesce(cs.chat_id::text, wr.chat_id::text, rj.chat_id::text, lc.chat_id::text, '')::text,
			coalesce(
				nullif(trim(t.title), ''),
				nullif(trim(ps.goal), ''),
				nullif(trim(wr.name), ''),
				nullif(trim(rj.title), ''),
				nullif(trim(lc.topic), ''),
				nullif(trim(cs.title), ''),
				''
			)::text,
			r.started_at,
			r.tool_calls,
			coalesce(pl.steps_done, 0)::int,
			coalesce(pl.steps_total, 0)::int,
			coalesce(pl.current_step, '')::text
		FROM runs r
		LEFT JOIN agents a ON a.id = r.agent_id
		LEFT JOIN tickets t ON t.id = r.ticket_id
		LEFT JOIN planning_sessions ps ON ps.run_id = r.id
		LEFT JOIN LATERAL (
			SELECT w.name, w.chat_id
			FROM workflow_steps ws
			JOIN workflow_runs w ON w.id = ws.run_id
			WHERE ws.agent_run_id = r.id
			LIMIT 1
		) wr ON true
		LEFT JOIN LATERAL (
			SELECT j.title, j.chat_id
			FROM research_tasks rt
			JOIN research_jobs j ON j.id = rt.job_id
			WHERE rt.run_id = r.id
			LIMIT 1
		) rj ON true
		LEFT JOIN LATERAL (
			SELECT c.topic, c.chat_id
			FROM learning_runs lr
			JOIN learning_courses c ON c.id = lr.course_id
			WHERE lr.run_id = r.id
			LIMIT 1
		) lc ON true
		LEFT JOIN LATERAL (
			SELECT c.id AS chat_id, c.title
			FROM chat_sessions c
			WHERE r.purpose IN ('chat', 'space_coordinator') AND (
				c.current_run_id = r.id
				OR c.id IN (SELECT m.session_id FROM chat_messages m WHERE m.run_id = r.id)
			)
			ORDER BY (c.current_run_id = r.id) DESC
			LIMIT 1
		) cs ON true
		LEFT JOIN LATERAL (
			SELECT
				count(*)::int AS steps_total,
				count(*) FILTER (WHERE p.state IN ('done', 'skipped'))::int AS steps_done,
				coalesce((
					SELECT p2.text
					FROM plan_steps p2
					WHERE p2.run_id = r.id AND p2.state = 'current'
					ORDER BY p2.position
					LIMIT 1
				), '') AS current_step
			FROM plan_steps p
			WHERE p.run_id = r.id
		) pl ON true
		WHERE r.workspace_id = $1
		  AND r.parent_run_id IS NULL
		  AND (
			r.state IN ('queued', 'starting', 'running', 'waiting', 'paused', 'waiting_for_quota')
			OR r.id = ANY($2::uuid[])
		  )
		ORDER BY r.started_at DESC
		LIMIT 25
	`, workspaceID, extraRunIDs)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	var out []liveActivityRunSnapshot
	for rows.Next() {
		var s liveActivityRunSnapshot
		if err := rows.Scan(
			&s.RunID,
			&s.State,
			&s.WaitReason,
			&s.Harness,
			&s.Purpose,
			&s.AgentName,
			&s.TicketKey,
			&s.ChatID,
			&s.Title,
			&s.StartedAt,
			&s.ToolCalls,
			&s.StepsDone,
			&s.StepsTotal,
			&s.CurrentStep,
		); err != nil {
			return nil, err
		}
		out = append(out, s)
	}
	return out, rows.Err()
}
