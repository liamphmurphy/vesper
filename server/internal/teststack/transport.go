// Package teststack provides reusable full-stack integration test harnesses
// backed by real migrated Postgres 17 databases (via testdb), local blob
// storage, Streamable HTTP MCP clients, the fake-harness runner, and compiled
// vesper CLI subprocesses.
package teststack

import (
	"context"
	"fmt"
	"sync"
	"sync/atomic"

	"github.com/liamphmurphy/vesper/server/internal/msgbridge"
)

// RecordingTransport is a thread-safe msgbridge.Transport fake for integration
// tests. It captures every outbound alert and lets tests push synthetic inbound
// messages into Receive.
type RecordingTransport struct {
	name      string
	available bool
	detail    string

	mu      sync.Mutex
	sent    []msgbridge.AlertPayload
	seq     atomic.Int64
	inbound chan msgbridge.InboundMessage
}

// NewRecordingTransport constructs an available RecordingTransport for name
// (for example, "imessage" or "signal").
func NewRecordingTransport(name string) *RecordingTransport {
	return &RecordingTransport{
		name:      name,
		available: true,
		detail:    "test recording transport ready",
		inbound:   make(chan msgbridge.InboundMessage, 32),
	}
}

func (r *RecordingTransport) Name() string { return r.name }

func (r *RecordingTransport) Health(_ context.Context) msgbridge.TransportHealth {
	status := "ready"
	if !r.available {
		status = "unavailable"
	}
	return msgbridge.TransportHealth{
		Name:      r.name,
		Available: r.available,
		Status:    status,
		Detail:    r.detail,
	}
}

func (r *RecordingTransport) SendAlert(_ context.Context, payload msgbridge.AlertPayload) (msgbridge.ExternalMessageID, error) {
	r.mu.Lock()
	r.sent = append(r.sent, payload)
	r.mu.Unlock()
	id := r.seq.Add(1)
	return msgbridge.ExternalMessageID(fmt.Sprintf("%s-test-%d", r.name, id)), nil
}

func (r *RecordingTransport) Receive(ctx context.Context) (<-chan msgbridge.InboundMessage, error) {
	out := make(chan msgbridge.InboundMessage, 32)
	go func() {
		defer close(out)
		for {
			select {
			case <-ctx.Done():
				return
			case msg := <-r.inbound:
				select {
				case out <- msg:
				case <-ctx.Done():
					return
				}
			}
		}
	}()
	return out, nil
}

// PushInbound delivers a synthetic inbound message to Receive consumers.
func (r *RecordingTransport) PushInbound(msg msgbridge.InboundMessage) {
	r.inbound <- msg
}

// Sent returns a copy of all outbound alerts recorded so far.
func (r *RecordingTransport) Sent() []msgbridge.AlertPayload {
	r.mu.Lock()
	defer r.mu.Unlock()
	out := make([]msgbridge.AlertPayload, len(r.sent))
	copy(out, r.sent)
	return out
}

// Reset clears recorded outbound alerts.
func (r *RecordingTransport) Reset() {
	r.mu.Lock()
	r.sent = nil
	r.mu.Unlock()
}
