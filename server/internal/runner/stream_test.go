package runner

import (
	"sync"
	"testing"
	"time"

	"github.com/google/uuid"
	"github.com/liamphmurphy/vesper/server/internal/realtime"
)

type capturePublisher struct {
	mu     sync.Mutex
	events []any
}

func (c *capturePublisher) PublishEphemeral(payload any) {
	c.mu.Lock()
	c.events = append(c.events, payload)
	c.mu.Unlock()
}

func (c *capturePublisher) deltas() []realtime.ChatDeltaEvent {
	c.mu.Lock()
	defer c.mu.Unlock()
	var out []realtime.ChatDeltaEvent
	for _, ev := range c.events {
		if d, ok := ev.(realtime.ChatDeltaEvent); ok {
			out = append(out, d)
		}
	}
	return out
}

func TestChatDeltaStreamerImmediateFirstTokenCoalesceRedactAndReset(t *testing.T) {
	t.Parallel()
	pub := &capturePublisher{}
	chatID, runID, turnID := uuid.New(), uuid.New(), uuid.New()
	s := newChatDeltaStreamer(pub, chatID, runID, turnID, map[string]string{
		"API_KEY": "super-secret-token",
	})
	s.wait = 25 * time.Millisecond

	// First token flushes synchronously with Reset=true for sub-second TTFT.
	s.Push("Hello ")
	got := pub.deltas()
	if len(got) != 1 || got[0].Delta != "Hello " || !got[0].Reset || got[0].Done || got[0].Seq != 1 {
		t.Fatalf("first delta = %+v", got)
	}

	// Subsequent short tokens coalesce into one frame and redact secrets.
	s.Push("world ")
	s.Push("with super-secret-token")
	if len(pub.deltas()) != 1 {
		t.Fatalf("expected coalescing before timer, got %d frames", len(pub.deltas()))
	}
	time.Sleep(50 * time.Millisecond)
	got = pub.deltas()
	if len(got) != 2 || got[1].Delta != "world with [redacted]" || got[1].Reset || got[1].Seq != 2 {
		t.Fatalf("coalesced delta = %+v", got)
	}

	// Tool boundary emits a single clear frame so the client hides the pre-tool
	// opening preview while tools run; repeated resets do not spam clear frames.
	s.Reset()
	s.Reset()
	got = pub.deltas()
	if len(got) != 3 || !got[2].Reset || got[2].Delta != "" || got[2].Done || got[2].Seq != 3 {
		t.Fatalf("reset clear frame = %+v", got)
	}

	s.Push("Final answer.")
	got = pub.deltas()
	if len(got) != 4 || !got[3].Reset || got[3].Delta != "Final answer." || got[3].Seq != 4 {
		t.Fatalf("post-reset delta = %+v", got)
	}

	// Close emits terminal done frame once.
	s.Close()
	s.Close() // idempotent
	got = pub.deltas()
	if len(got) != 5 || !got[4].Done || got[4].Delta != "" || got[4].Seq != 5 {
		t.Fatalf("done frame = %+v", got)
	}
}

func TestChatDeltaStreamerResetFlushesBufferedTailBeforeClear(t *testing.T) {
	t.Parallel()
	pub := &capturePublisher{}
	chatID, runID, turnID := uuid.New(), uuid.New(), uuid.New()
	s := newChatDeltaStreamer(pub, chatID, runID, turnID, nil)
	s.wait = 5 * time.Second // keep coalesced tail buffered until Reset

	// First chunk flushes synchronously; second sits in the coalesce buffer.
	s.Push("Checking ")
	s.Push("the logs.")
	if got := pub.deltas(); len(got) != 1 {
		t.Fatalf("expected second chunk buffered before Reset, got %+v", got)
	}

	// Tool call boundary must flush the buffered tail before emitting the clear frame.
	s.Reset()
	got := pub.deltas()
	if len(got) != 3 {
		t.Fatalf("expected 3 frames (first, flushed tail, clear), got %d: %+v", len(got), got)
	}
	if got[1].Delta != "the logs." || got[1].Reset || got[1].Done || got[1].Seq != 2 {
		t.Fatalf("flushed tail frame = %+v, want Delta='the logs.' Reset=false Seq=2", got[1])
	}
	if !got[2].Reset || got[2].Delta != "" || got[2].Done || got[2].Seq != 3 {
		t.Fatalf("clear frame = %+v, want Reset=true Delta='' Seq=3", got[2])
	}
}
