package runner

import (
	"encoding/json"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/liamphmurphy/vesper/server/internal/realtime"
)

// EventPublisher fans out ephemeral in-memory streaming frames to SSE clients.
// *realtime.Hub implements it when the runner runs in-process (vesper app).
type EventPublisher interface {
	PublishEphemeral(payload any)
}

const (
	deltaCoalesceWait  = 40 * time.Millisecond
	deltaCoalesceBytes = 256
)

// chatDeltaStreamer coalesces harness OnTextDelta callbacks into throttled
// chat.delta SSE frames. The first non-empty chunk flushes immediately for
// sub-second TTFT; subsequent chunks coalesce up to 40ms or 256 bytes.
type chatDeltaStreamer struct {
	pub       EventPublisher
	chatID    string
	runID     string
	turnID    string
	sensitive map[string]string
	wait      time.Duration
	maxBytes  int

	mu             sync.Mutex
	buf            strings.Builder
	seq            int
	needReset      bool
	emittedAny     bool
	segmentEmitted bool
	closed         bool
	timer          *time.Timer
}

func newChatDeltaStreamer(pub EventPublisher, chatID, runID, turnID uuid.UUID, sensitive map[string]string) *chatDeltaStreamer {
	if pub == nil || chatID == uuid.Nil {
		return nil
	}
	return &chatDeltaStreamer{
		pub:       pub,
		chatID:    chatID.String(),
		runID:     runID.String(),
		turnID:    turnID.String(),
		sensitive: sensitive,
		wait:      deltaCoalesceWait,
		maxBytes:  deltaCoalesceBytes,
		needReset: true,
	}
}

// Push buffers a raw text delta after secret redaction. The very first chunk in
// a stream segment flushes immediately; subsequent chunks coalesce.
func (s *chatDeltaStreamer) Push(delta string) {
	if s == nil || delta == "" {
		return
	}
	clean := redact(delta, s.sensitive)
	if clean == "" {
		return
	}

	var ev *realtime.ChatDeltaEvent
	s.mu.Lock()
	if s.closed {
		s.mu.Unlock()
		return
	}
	s.buf.WriteString(clean)
	if s.needReset || s.buf.Len() >= s.maxBytes {
		ev = s.takeLocked(false)
	} else if s.timer == nil {
		s.timer = time.AfterFunc(s.wait, s.flushFromTimer)
	}
	s.mu.Unlock()

	if ev != nil {
		s.pub.PublishEphemeral(*ev)
	}
}

// Reset marks a segment boundary (e.g. when a tool call begins after an opening
// line). Any buffered tail tokens from the closing segment are flushed first so
// the last ≤40ms of words aren't dropped; then a clear frame (Reset=true,
// Delta="") closes the segment on the client so it can settle in place.
func (s *chatDeltaStreamer) Reset() {
	if s == nil {
		return
	}
	var flushed, clearEv *realtime.ChatDeltaEvent
	s.mu.Lock()
	if s.closed {
		s.mu.Unlock()
		return
	}
	if s.buf.Len() > 0 {
		flushed = s.takeLocked(false)
	} else if s.timer != nil {
		s.timer.Stop()
		s.timer = nil
	}
	s.needReset = true
	if s.segmentEmitted {
		s.segmentEmitted = false
		s.seq++
		clearEv = &realtime.ChatDeltaEvent{
			Type:   "chat.delta",
			IDs:    []string{s.chatID},
			ChatID: s.chatID,
			RunID:  s.runID,
			TurnID: s.turnID,
			Seq:    s.seq,
			Delta:  "",
			Reset:  true,
			Done:   false,
		}
	}
	s.mu.Unlock()

	if flushed != nil {
		s.pub.PublishEphemeral(*flushed)
	}
	if clearEv != nil {
		s.pub.PublishEphemeral(*clearEv)
	}
}

// Close flushes any remaining buffered tokens and emits a terminal done frame
// when any tokens were emitted during this turn.
func (s *chatDeltaStreamer) Close() {
	if s == nil {
		return
	}
	s.mu.Lock()
	if s.closed {
		s.mu.Unlock()
		return
	}
	s.closed = true
	if s.timer != nil {
		s.timer.Stop()
		s.timer = nil
	}
	var ev *realtime.ChatDeltaEvent
	if s.buf.Len() > 0 || s.emittedAny {
		ev = s.takeLocked(true)
	}
	s.mu.Unlock()

	if ev != nil {
		s.pub.PublishEphemeral(*ev)
	}
}

func (s *chatDeltaStreamer) flushFromTimer() {
	var ev *realtime.ChatDeltaEvent
	s.mu.Lock()
	s.timer = nil
	if !s.closed && s.buf.Len() > 0 {
		ev = s.takeLocked(false)
	}
	s.mu.Unlock()

	if ev != nil {
		s.pub.PublishEphemeral(*ev)
	}
}

func (s *chatDeltaStreamer) takeLocked(done bool) *realtime.ChatDeltaEvent {
	if s.timer != nil {
		s.timer.Stop()
		s.timer = nil
	}
	chunk := s.buf.String()
	s.buf.Reset()
	if chunk == "" && !done {
		return nil
	}
	s.seq++
	reset := s.needReset && chunk != ""
	if chunk != "" {
		s.needReset = false
		s.emittedAny = true
		s.segmentEmitted = true
	}
	return &realtime.ChatDeltaEvent{
		Type:   "chat.delta",
		IDs:    []string{s.chatID},
		ChatID: s.chatID,
		RunID:  s.runID,
		TurnID: s.turnID,
		Seq:    s.seq,
		Delta:  chunk,
		Reset:  reset,
		Done:   done,
	}
}

func (r *Runner) publishRunEvent(c runCtx, typ string, payload []byte) {
	if r.Events == nil {
		return
	}
	if len(payload) == 0 {
		payload = []byte("{}")
	}
	var chatID string
	if c.chatID != uuid.Nil {
		chatID = c.chatID.String()
	}
	r.Events.PublishEphemeral(realtime.RunEventPush{
		Type:      "run.event",
		IDs:       []string{c.run.ID.String()},
		RunID:     c.run.ID.String(),
		ChatID:    chatID,
		EventType: typ,
		At:        time.Now().UTC().Truncate(time.Microsecond).Format("2006-01-02T15:04:05.000000Z"),
		Payload:   json.RawMessage(payload),
	})
}
