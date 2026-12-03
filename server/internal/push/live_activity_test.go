package push

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/google/uuid"
)

func TestAPNSClientSendLiveActivityStartUpdateEnd(t *testing.T) {
	key, _ := generateTestP8(t)

	type capturedReq struct {
		path     string
		topic    string
		pushType string
		priority string
		body     map[string]any
	}
	var mu sync.Mutex
	var reqs []capturedReq

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		defer mu.Unlock()
		var body map[string]any
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			t.Errorf("decode live activity body: %v", err)
		}
		reqs = append(reqs, capturedReq{
			path:     r.URL.Path,
			topic:    r.Header.Get("apns-topic"),
			pushType: r.Header.Get("apns-push-type"),
			priority: r.Header.Get("apns-priority"),
			body:     body,
		})
		w.WriteHeader(http.StatusOK)
	}))
	defer srv.Close()

	clock := time.Unix(1_760_000_000, 0).UTC()
	client := NewAPNSClient("TEAM123456", "KEY1234567", DefaultBundleID, key)
	client.ProductionURL = srv.URL
	client.SandboxURL = srv.URL
	client.HTTPClient = srv.Client()
	client.Now = func() time.Time { return clock }

	// ActivityKit tokens are commonly 160 bytes (320 hex chars).
	longToken := strings.Repeat("af", 160)
	target := DeviceTarget{
		DeviceID:    uuid.New(),
		DeviceName:  "Liam's iPhone",
		Token:       longToken,
		Environment: EnvSandbox,
	}

	// 1. Start push
	err := client.SendLiveActivity(context.Background(), target, LiveActivityPush{
		Event:     LiveActivityEventStart,
		Timestamp: clock,
		Attributes: &LiveActivityAttributes{
			RunID:          "11111111-1111-1111-1111-111111111111",
			Title:          "Fix auth race",
			Harness:        "claude-code",
			AgentName:      "Judy",
			Purpose:        "ticket",
			TicketKey:      "PAY-42",
			StartedAtEpoch: clock.Unix(),
		},
		ContentState: LiveActivityContentState{
			State:          "running",
			StatusLabel:    "Working",
			CurrentStep:    "Running tests",
			ToolCalls:      4,
			StepsDone:      1,
			StepsTotal:     3,
			NeedsAttention: false,
			UpdatedAtEpoch: clock.Unix(),
		},
		AlertTitle: "Judy started working",
		AlertBody:  "Fix auth race",
		Priority:   10,
	})
	if err != nil {
		t.Fatalf("start SendLiveActivity failed: %v", err)
	}

	// 2. Low-priority update push
	err = client.SendLiveActivity(context.Background(), target, LiveActivityPush{
		Event:     LiveActivityEventUpdate,
		Timestamp: clock.Add(15 * time.Second),
		ContentState: LiveActivityContentState{
			State:          "running",
			StatusLabel:    "Working",
			CurrentStep:    "Opening PR",
			ToolCalls:      9,
			StepsDone:      2,
			StepsTotal:     3,
			NeedsAttention: false,
			UpdatedAtEpoch: clock.Add(15 * time.Second).Unix(),
		},
		Priority: 5,
	})
	if err != nil {
		t.Fatalf("update SendLiveActivity failed: %v", err)
	}

	// 3. End push with dismissal date
	dismiss := clock.Add(5 * time.Minute)
	err = client.SendLiveActivity(context.Background(), target, LiveActivityPush{
		Event:         LiveActivityEventEnd,
		Timestamp:     clock.Add(30 * time.Second),
		DismissalDate: &dismiss,
		ContentState: LiveActivityContentState{
			State:          "completed",
			StatusLabel:    "Completed",
			ToolCalls:      12,
			StepsDone:      3,
			StepsTotal:     3,
			NeedsAttention: false,
			UpdatedAtEpoch: clock.Add(30 * time.Second).Unix(),
		},
		Priority: 10,
	})
	if err != nil {
		t.Fatalf("end SendLiveActivity failed: %v", err)
	}

	mu.Lock()
	defer mu.Unlock()
	if len(reqs) != 3 {
		t.Fatalf("expected 3 requests, got %d", len(reqs))
	}

	expectedTopic := DefaultBundleID + ".push-type.liveactivity"
	for i, r := range reqs {
		if r.path != "/3/device/"+longToken {
			t.Fatalf("req[%d] unexpected path: %q", i, r.path)
		}
		if r.topic != expectedTopic {
			t.Fatalf("req[%d] unexpected topic: got %q want %q", i, r.topic, expectedTopic)
		}
		if r.pushType != "liveactivity" {
			t.Fatalf("req[%d] unexpected push type: %q", i, r.pushType)
		}
	}

	startAPS := reqs[0].body["aps"].(map[string]any)
	if startAPS["event"] != "start" || startAPS["attributes-type"] != LiveActivityAttributesType {
		t.Fatalf("unexpected start aps: %+v", startAPS)
	}
	if reqs[0].priority != "10" {
		t.Fatalf("expected priority 10 for start, got %q", reqs[0].priority)
	}
	if _, ok := startAPS["attributes"].(map[string]any); !ok {
		t.Fatalf("expected attributes object on start push")
	}
	if _, ok := startAPS["alert"].(map[string]any); !ok {
		t.Fatalf("expected alert object on start push")
	}

	updateAPS := reqs[1].body["aps"].(map[string]any)
	if updateAPS["event"] != "update" || reqs[1].priority != "5" {
		t.Fatalf("unexpected update aps=%+v priority=%q", updateAPS, reqs[1].priority)
	}
	if _, hasAttrs := updateAPS["attributes"]; hasAttrs {
		t.Fatalf("update push should not carry attributes")
	}

	endAPS := reqs[2].body["aps"].(map[string]any)
	if endAPS["event"] != "end" {
		t.Fatalf("unexpected end aps: %+v", endAPS)
	}
	if gotDismiss, ok := endAPS["dismissal-date"].(float64); !ok || int64(gotDismiss) != dismiss.Unix() {
		t.Fatalf("unexpected dismissal-date: %+v", endAPS["dismissal-date"])
	}
}

func TestAPNSClientSendLiveActivityUnregistered(t *testing.T) {
	key, _ := generateTestP8(t)
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusGone)
		_ = json.NewEncoder(w).Encode(apnsErrorBody{Reason: "Unregistered"})
	}))
	defer srv.Close()

	client := NewAPNSClient("TEAM123456", "KEY1234567", DefaultBundleID, key)
	client.ProductionURL = srv.URL
	client.HTTPClient = srv.Client()

	err := client.SendLiveActivity(context.Background(), DeviceTarget{
		Token:       strings.Repeat("be", 160),
		Environment: EnvProduction,
	}, LiveActivityPush{
		Event: LiveActivityEventUpdate,
		ContentState: LiveActivityContentState{
			State:       "running",
			StatusLabel: "Working",
		},
	})
	if !errors.Is(err, ErrUnregistered) {
		t.Fatalf("expected ErrUnregistered, got %v", err)
	}
}

func TestFormatRunStatusLabelAndNeedsAttention(t *testing.T) {
	if got := FormatRunStatusLabel("waiting", "approval"); got != "Waiting for approval" {
		t.Fatalf("unexpected label: %q", got)
	}
	if !RunNeedsAttention("waiting", "approval") {
		t.Fatalf("expected waiting/approval to need attention")
	}
	if RunNeedsAttention("waiting", "delegation") {
		t.Fatalf("waiting/delegation should not need attention")
	}
	if RunNeedsAttention("waiting", "checks") {
		t.Fatalf("waiting/checks should not need attention")
	}
	if !RunNeedsAttention("paused", "") {
		t.Fatalf("paused should need attention")
	}
	if RunNeedsAttention("running", "") {
		t.Fatalf("running should not need attention")
	}
}
