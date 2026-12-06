package httpapi

import (
	"encoding/json"
	"fmt"
	"net/http"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const httpSVG = `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="200"><rect width="320" height="200"/><text x="10" y="20">Login</text></svg>`

// create_mockup in a chat creates a mockup artifact, remembers the chat, and
// returns a ```mockup card; only that chat revises it, and the person's review
// is posted into it.
func TestChatCreateMockupCardAndReview(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)
	ctx := t.Context()
	ws := e.me.WorkspaceID
	chat := uuid.MustParse(e.newChat(nil)["id"].(string))
	token := e.canvasToken(chat)

	if code, out := e.tool(token, "create_mockup", map[string]any{"title": "Evil", "svg": `<svg onload="x()"/>`}); code != http.StatusUnprocessableEntity {
		t.Fatalf("unsafe svg: %d %v", code, out)
	}

	code, out := e.tool(token, "create_mockup", map[string]any{"title": "Checkout", "svg": httpSVG})
	if code != 200 || out["state"] != "created" || out["version"] != "v1" || out["review_state"] != "pending" {
		t.Fatalf("create_mockup = %d %v", code, out)
	}
	id, vid := uuid.MustParse(out["artifact_id"].(string)), uuid.MustParse(out["version_id"].(string))
	if want := fmt.Sprintf("```mockup\n{\"artifact_id\":%q,\"version_id\":%q,\"title\":\"Checkout\"}\n```", id, vid); out["card"] != want {
		t.Fatalf("card = %q, want %q", out["card"], want)
	}
	a, err := e.q.GetArtifact(ctx, store.GetArtifactParams{ID: id, WorkspaceID: ws})
	if err != nil || a.ChatSessionID == nil || *a.ChatSessionID != chat || a.Type != "mockup" {
		t.Fatalf("artifact: %+v %v", a, err)
	}

	// Revising makes v2; a mockup this chat didn't make can't be revised here.
	code, out = e.tool(token, "create_mockup", map[string]any{"mockup_id": id.String(), "svg": httpSVG + "<!-- r2 -->", "note": "bigger button"})
	if code != 200 || out["version"] != "v2" || out["artifact_id"] != id.String() {
		t.Fatalf("revise = %d %v", code, out)
	}
	v2 := out["version_id"].(string)
	other, err := e.runs.Artifacts.Create(ctx, ws, artifacts.Actor{Type: "user", ID: e.me.ID}, artifacts.NewArtifact{Type: "mockup", Title: "Not this chat's", Content: artifacts.Content{BodyMD: ptr(httpSVG)}})
	if err != nil {
		t.Fatal(err)
	}
	e.toolInvalid(token, "create_mockup", map[string]any{"mockup_id": other.ID.String(), "svg": httpSVG}, "mockup_id")

	// The person's decision lands in the chat as a system message naming the mockup.
	e.want("POST", fmt.Sprintf("/artifacts/%s/versions/%s/review", id, v2), map[string]any{"decision": "changes_requested", "note": "Make the button bigger"}, http.StatusOK)
	msgs, err := e.q.ListChatMessages(ctx, store.ListChatMessagesParams{SessionID: chat, Limit: 50})
	if err != nil || len(msgs) == 0 {
		t.Fatalf("messages: %v", err)
	}
	last := msgs[len(msgs)-1]
	var refs []runs.ChatContextRef
	_ = json.Unmarshal(last.ContextRefs, &refs)
	if last.Role != "system" || last.BodyMd != "Changes requested on mockup \"Checkout\" v2:\nMake the button bigger" || len(refs) != 1 || refs[0].Kind != "artifact" || *refs[0].ID != id {
		t.Fatalf("review notice: %s %q %v", last.Role, last.BodyMd, refs)
	}

	// Standalone mockup approval works too.
	bare := uuid.MustParse(e.newChat(nil)["id"].(string))
	bareToken := e.canvasToken(bare)
	code, out = e.tool(bareToken, "create_mockup", map[string]any{"title": "Standalone", "svg": httpSVG})
	if code != 200 || out["version"] != "v1" {
		t.Fatalf("standalone: %d %v", code, out)
	}
	bareID, bareVID := uuid.MustParse(out["artifact_id"].(string)), uuid.MustParse(out["version_id"].(string))
	bareArt, err := e.q.GetArtifact(ctx, store.GetArtifactParams{ID: bareID, WorkspaceID: ws})
	if err != nil || bareArt.ChatSessionID == nil || *bareArt.ChatSessionID != bare {
		t.Fatalf("standalone mockup: %+v %v", bareArt, err)
	}
	if code, out := e.tool(bareToken, "create_mockup", map[string]any{"mockup_id": bareID.String(), "svg": httpSVG + "<!-- r2 -->", "note": "tweak"}); code != 200 || out["version"] != "v2" {
		t.Fatalf("revise standalone mockup: %d %v", code, out)
	} else {
		bareVID = uuid.MustParse(out["version_id"].(string))
	}
	e.want("POST", fmt.Sprintf("/artifacts/%s/versions/%s/review", bareID, bareVID), map[string]any{"decision": "approved"}, http.StatusOK)
}
