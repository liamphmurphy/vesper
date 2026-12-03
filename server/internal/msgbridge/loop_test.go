package msgbridge

import (
	"context"
	"sync"
	"testing"
	"time"

	"github.com/google/uuid"
)

func TestIMessageAdapterReceivePollsAndAdvancesRowID(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()

	var mu sync.Mutex
	var calls int
	adapter := &IMessageAdapter{
		PlatformOverride: "darwin",
		PollInterval:     10 * time.Millisecond,
		PollMessages: func(_ context.Context, sinceRowID int64) ([]PolledMessage, error) {
			mu.Lock()
			defer mu.Unlock()
			calls++
			if sinceRowID == 0 {
				return []PolledMessage{
					{RowID: 101, Sender: "+15551234567", Body: "pending", ReceivedAt: time.Now().UTC()},
				}, nil
			}
			return nil, nil
		},
	}

	ch, err := adapter.Receive(ctx)
	if err != nil {
		t.Fatalf("Receive: %v", err)
	}

	select {
	case msg := <-ch:
		if msg.Transport != "imessage" || msg.Sender != "+15551234567" || msg.Body != "pending" {
			t.Fatalf("unexpected inbound message: %+v", msg)
		}
		if msg.ExternalID != "imsg-row-101" {
			t.Fatalf("expected external_id imsg-row-101, got %q", msg.ExternalID)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("timed out waiting for polled iMessage")
	}

	cancel()
	// Channel must close cleanly after ctx cancellation.
	select {
	case _, ok := <-ch:
		if ok {
			t.Fatal("expected channel to close after cancel")
		}
	case <-time.After(time.Second):
		t.Fatal("channel did not close after cancel")
	}
}

func TestNotifyNeedsYouAssignsCodeWithoutPool(t *testing.T) {
	svc := NewService(nil)
	item, sent, err := svc.NotifyNeedsYou(context.Background(), uuid.New(), "approval", "req-1", "Push branch feat/demo", true)
	if item.Code == "" || len(item.Code) < 3 {
		t.Fatalf("expected Crockford triage code, got %q", item.Code)
	}
	if !item.HighRisk {
		t.Fatal("expected high_risk=true")
	}
	// Default config is disabled without pool, so SendNotification returns disabled error.
	if sent || err == nil {
		t.Fatalf("expected disabled bridge error without config, got sent=%v err=%v", sent, err)
	}
}
