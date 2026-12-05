package httpapi

import (
	"testing"

	"github.com/google/uuid"
)

func TestChatDevSessionLifecycle(t *testing.T) {
	t.Parallel()
	e, _ := newAvatarEnv(t)

	chat := e.newChat(nil)
	chatID := uuid.MustParse(chat["id"].(string))

	// Before any run exists, Step Into Run reports available=false and attach returns 409.
	initial := e.want("GET", "/chats/"+chatID.String()+"/dev-session", nil, 200)
	if initial["available"] != false || initial["state"] != "stopped" {
		t.Fatalf("initial dev-session = %v", initial)
	}
	if code, _ := e.do("POST", "/chats/"+chatID.String()+"/dev-session/attach", map[string]any{}); code != 409 {
		t.Fatalf("attach without run = %d, want 409", code)
	}

	// Start a turn so the chat has a run microVM.
	e.want("POST", "/chats/"+chatID.String()+"/messages", map[string]any{"body": "fix pool race"}, 202)

	// Attach pauses the active turn safely and queues an attach action for the runner.
	attached := e.want("POST", "/chats/"+chatID.String()+"/dev-session/attach", map[string]any{}, 200)
	if attached["available"] != true || attached["state"] != "attaching" || attached["action"] != "attach" {
		t.Fatalf("attached = %v", attached)
	}

	// Hand back with message + run_gates queues hand_back.
	handBack := e.want("POST", "/chats/"+chatID.String()+"/dev-session/hand-back", map[string]any{
		"message":   "Cleared leaseOwner manually",
		"run_gates": true,
	}, 200)
	if handBack["state"] != "handing_back" || handBack["action"] != "hand_back" {
		t.Fatalf("handBack = %v", handBack)
	}

	// Detach transitions back to stopped and queues detach.
	detached := e.want("DELETE", "/chats/"+chatID.String()+"/dev-session", nil, 200)
	if detached["state"] != "stopped" || detached["action"] != "detach" {
		t.Fatalf("detached = %v", detached)
	}
}
