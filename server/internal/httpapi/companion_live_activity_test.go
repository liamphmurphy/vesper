package httpapi

import (
	"bytes"
	"context"
	"crypto/rand"
	"encoding/base64"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/auth"
	"github.com/liamphmurphy/vesper/server/internal/companion"
	"github.com/liamphmurphy/vesper/server/internal/push"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

type recordedLiveActivity struct {
	target push.DeviceTarget
	push   push.LiveActivityPush
}

type recordingLiveActivityNotifier struct {
	recordingNotifier
	laMu sync.Mutex
	las  []recordedLiveActivity
}

func (n *recordingLiveActivityNotifier) SendLiveActivity(_ context.Context, target push.DeviceTarget, la push.LiveActivityPush) error {
	n.laMu.Lock()
	defer n.laMu.Unlock()
	n.las = append(n.las, recordedLiveActivity{target: target, push: la})
	return nil
}

func (n *recordingLiveActivityNotifier) liveActivities() []recordedLiveActivity {
	n.laMu.Lock()
	defer n.laMu.Unlock()
	out := make([]recordedLiveActivity, len(n.las))
	copy(out, n.las)
	return out
}

func TestCompanionLiveActivitiesLifecycleAndEndpoints(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	pool := testdb.New(t)
	q := store.New(pool)

	rawKey := make([]byte, 32)
	_, _ = rand.Read(rawKey)
	box, err := secrets.NewBox(base64.StdEncoding.EncodeToString(rawKey))
	if err != nil {
		t.Fatalf("new secrets box: %v", err)
	}
	notifier := &recordingLiveActivityNotifier{}
	pushSvc := &push.Service{Pool: pool, Q: q, Box: box, NotifierOverride: notifier}

	srv := &Server{
		Pool:    pool,
		Q:       q,
		Secrets: &secrets.Service{Q: q, Box: box},
		Push:    pushSvc,
		Companion: &CompanionRuntimeInfo{
			Enabled:         true,
			Port:            8443,
			CertFingerprint: "ab:cd",
			DiscoverNetworkFn: func(context.Context) companion.NetworkInfo {
				return companion.NetworkInfo{HostName: "test-mac"}
			},
		},
	}
	ts := httptest.NewServer(srv.Handler())
	defer ts.Close()

	if _, err := seed.Run(ctx, pool, seed.Options{UserName: "Liam", UserEmail: "liam@localhost"}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	var user struct {
		ID          uuid.UUID
		WorkspaceID uuid.UUID
	}
	if err := pool.QueryRow(ctx, `SELECT id, workspace_id FROM users LIMIT 1`).Scan(&user.ID, &user.WorkspaceID); err != nil {
		t.Fatalf("load seeded user: %v", err)
	}
	sessionToken, err := auth.NewSession(ctx, q)
	if err != nil {
		t.Fatalf("create session: %v", err)
	}

	ownerReq := func(method, path string, body any) *http.Response {
		t.Helper()
		var buf bytes.Buffer
		if body != nil {
			_ = json.NewEncoder(&buf).Encode(body)
		}
		req, err := http.NewRequest(method, ts.URL+path, &buf)
		if err != nil {
			t.Fatalf("new request: %v", err)
		}
		req.Header.Set("Content-Type", "application/json")
		req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
		resp, err := ts.Client().Do(req)
		if err != nil {
			t.Fatalf("do request: %v", err)
		}
		return resp
	}

	// Pair a companion device.
	pairCodeResp := ownerReq(http.MethodPost, "/api/v1/companion/pairing-code", nil)
	if pairCodeResp.StatusCode != http.StatusCreated {
		t.Fatalf("pairing-code status = %d", pairCodeResp.StatusCode)
	}
	var pairCode struct {
		Code string `json:"code"`
	}
	_ = json.NewDecoder(pairCodeResp.Body).Decode(&pairCode)
	pairCodeResp.Body.Close()

	pairBody, _ := json.Marshal(map[string]string{
		"code":        pairCode.Code,
		"device_name": "Liam's iPhone",
		"platform":    "ios",
	})
	pairResp, err := http.Post(ts.URL+CompanionPairPath, "application/json", bytes.NewReader(pairBody))
	if err != nil || pairResp.StatusCode != http.StatusCreated {
		t.Fatalf("pair failed: err=%v resp=%v", err, pairResp)
	}
	var paired struct {
		DeviceID    uuid.UUID `json:"device_id"`
		DeviceToken string    `json:"device_token"`
	}
	_ = json.NewDecoder(pairResp.Body).Decode(&paired)
	pairResp.Body.Close()

	companionReq := func(method, path string, body any) *http.Response {
		t.Helper()
		var buf bytes.Buffer
		if body != nil {
			_ = json.NewEncoder(&buf).Encode(body)
		}
		req, err := http.NewRequest(method, ts.URL+path, &buf)
		if err != nil {
			t.Fatalf("new companion request: %v", err)
		}
		req.Header.Set("Content-Type", "application/json")
		req.Header.Set("Authorization", "Bearer "+paired.DeviceToken)
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatalf("do companion request: %v", err)
		}
		return resp
	}

	// Owner browser session cannot register a companion's live-activity start token.
	startToken := strings.Repeat("ab", 160) // 320 hex chars (realistic ActivityKit token size)
	resp := ownerReq(http.MethodPut, "/api/v1/companion/live-activity-start-token", map[string]string{
		"token":       startToken,
		"environment": "sandbox",
	})
	resp.Body.Close()
	if resp.StatusCode != http.StatusForbidden {
		t.Fatalf("expected 403 for owner registering live-activity start token, got %d", resp.StatusCode)
	}

	// Paired companion registers its push-to-start token.
	resp = companionReq(http.MethodPut, "/api/v1/companion/live-activity-start-token", map[string]string{
		"token":       startToken,
		"environment": "sandbox",
	})
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("expected 200 registering live-activity start token, got %d", resp.StatusCode)
	}
	resp.Body.Close()

	// Verify /api/v1/companion/status surfaces live_activity_registered: true.
	statusResp := ownerReq(http.MethodGet, "/api/v1/companion/status", nil)
	var statusOut companionStatusOut
	_ = json.NewDecoder(statusResp.Body).Decode(&statusOut)
	statusResp.Body.Close()
	if len(statusOut.Devices) != 1 || !statusOut.Devices[0].LiveActivityRegistered {
		t.Fatalf("expected live_activity_registered=true on device status: %+v", statusOut.Devices)
	}

	// Baseline SyncAll seeds without pushing.
	dispatcher := push.NewDispatcher(pool, q, pushSvc, nil)
	dispatcher.SyncAll(ctx)
	if got := notifier.liveActivities(); len(got) != 0 {
		t.Fatalf("expected 0 live activity pushes on baseline sync, got %d", len(got))
	}

	// Create a project, ticket, agent, and live run.
	proj, err := q.CreateProject(ctx, store.CreateProjectParams{
		WorkspaceID: user.WorkspaceID,
		Key:         "PAY",
		Name:        "Payments",
	})
	if err != nil {
		t.Fatalf("create project: %v", err)
	}
	ticket, err := q.CreateTicket(ctx, store.CreateTicketParams{
		WorkspaceID:   user.WorkspaceID,
		ProjectID:     proj.ID,
		Number:        7,
		Key:           "PAY-7",
		Title:         "Ship Live Activities",
		DescriptionMd: "Add ActivityKit support",
		Status:        "in_progress",
		Priority:      "high",
	})
	if err != nil {
		t.Fatalf("create ticket: %v", err)
	}
	agent, err := q.CreateAgent(ctx, store.CreateAgentParams{
		WorkspaceID: user.WorkspaceID,
		Handle:      "judy",
		Name:        "Judy",
		Role:        "engineer",
		Specialty:   "ios",
		Model:       "claude-sonnet-4-6",
		Status:      "idle",
		Kind:        "main",
	})
	if err != nil {
		t.Fatalf("create agent: %v", err)
	}
	runRow, err := q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID:  user.WorkspaceID,
		TicketID:     &ticket.ID,
		AgentID:      agent.ID,
		Mode:         "managed",
		State:        "running",
		ResolvedSpec: json.RawMessage(`{}`),
		Harness:      "claude-code",
		Model:        "claude-sonnet-4-6",
		Purpose:      "ticket",
	})
	if err != nil {
		t.Fatalf("create run: %v", err)
	}

	// 1. SyncAll detects new live run -> pushes "start" to push-to-start token.
	dispatcher.SyncAll(ctx)
	las := notifier.liveActivities()
	if len(las) != 1 {
		t.Fatalf("expected 1 start push, got %d", len(las))
	}
	if las[0].push.Event != push.LiveActivityEventStart || las[0].target.Token != startToken {
		t.Fatalf("unexpected start push: %+v", las[0])
	}
	if las[0].push.Attributes == nil ||
		las[0].push.Attributes.RunID != runRow.ID.String() ||
		las[0].push.Attributes.TicketKey != "PAY-7" ||
		las[0].push.Attributes.Title != "Ship Live Activities" ||
		las[0].push.Attributes.AgentName != "Judy" {
		t.Fatalf("unexpected start attributes: %+v", las[0].push.Attributes)
	}

	// 2. Companion registers the per-run ActivityKit update token.
	runToken := strings.Repeat("cd", 160)
	resp = companionReq(http.MethodPut, "/api/v1/companion/live-activities/"+runRow.ID.String()+"/token", map[string]string{
		"token": runToken,
	})
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("expected 200 registering per-run live activity token, got %d", resp.StatusCode)
	}
	resp.Body.Close()

	// Add plan steps and transition run to waiting for approval.
	_ = q.InsertPlanStep(ctx, store.InsertPlanStepParams{RunID: runRow.ID, Position: 1, Text: "Inspect repo", State: "done"})
	_ = q.InsertPlanStep(ctx, store.InsertPlanStepParams{RunID: runRow.ID, Position: 2, Text: "Run verification", State: "current"})
	_ = q.InsertPlanStep(ctx, store.InsertPlanStepParams{RunID: runRow.ID, Position: 3, Text: "Open PR", State: "pending"})
	waitReason := "approval"
	if _, err := q.SetRunState(ctx, store.SetRunStateParams{ID: runRow.ID, State: "waiting", WaitReason: &waitReason}); err != nil {
		t.Fatalf("set run waiting: %v", err)
	}

	dispatcher.SyncAll(ctx)
	las = notifier.liveActivities()
	if len(las) != 2 {
		t.Fatalf("expected 2 total pushes (start + update), got %d", len(las))
	}
	upd := las[1]
	if upd.push.Event != push.LiveActivityEventUpdate || upd.target.Token != runToken {
		t.Fatalf("unexpected update push: %+v", upd)
	}
	if !upd.push.ContentState.NeedsAttention ||
		upd.push.ContentState.StatusLabel != "Waiting for approval" ||
		upd.push.ContentState.StepsDone != 1 ||
		upd.push.ContentState.StepsTotal != 3 ||
		upd.push.ContentState.CurrentStep != "Run verification" ||
		upd.push.Priority != 10 {
		t.Fatalf("unexpected update content-state: %+v", upd.push)
	}

	// 3. Complete the run -> pushes "end" with dismissal-date and cleans up per-run token.
	if _, err := q.SetRunState(ctx, store.SetRunStateParams{ID: runRow.ID, State: "completed"}); err != nil {
		t.Fatalf("set run completed: %v", err)
	}

	dispatcher.SyncAll(ctx)
	las = notifier.liveActivities()
	if len(las) != 3 {
		t.Fatalf("expected 3 total pushes (start + update + end), got %d", len(las))
	}
	endPush := las[2]
	if endPush.push.Event != push.LiveActivityEventEnd || endPush.target.Token != runToken {
		t.Fatalf("unexpected end push: %+v", endPush)
	}
	if endPush.push.DismissalDate == nil || endPush.push.ContentState.State != "completed" {
		t.Fatalf("unexpected end payload: %+v", endPush.push)
	}

	// Per-run token should have been deleted automatically after end push.
	rem, err := q.ListTrackedLiveActivityRunIDsForUser(ctx, user.ID)
	if err != nil {
		t.Fatalf("list remaining tracked runs: %v", err)
	}
	if len(rem) != 0 {
		t.Fatalf("expected per-run token cleaned up after end push, got %v", rem)
	}
}
