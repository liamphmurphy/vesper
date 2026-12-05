package httpapi

import (
	"net/http"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/recordings"
)

func TestRecordingsCopilotDiarizationAndMCPFlow(t *testing.T) {
	t.Parallel()
	e := newChatEnvServer(t, nil, nil)

	// 1. Create a meeting recording with attendees & auto_detected=true.
	rec := e.want("POST", "/recordings", map[string]any{
		"title":         "Architecture Sync with Julia",
		"source_kind":   "meeting",
		"auto_detected": true,
		"attendees": []map[string]any{
			{"name": "Julia", "email": "julia@example.com", "status": "accepted"},
		},
	}, http.StatusCreated)
	recID := rec["id"].(string)

	// 2. Append diarized segments ("Speaker 1" on remote channel).
	e.want("POST", "/recordings/"+recID+"/segments", map[string]any{
		"segments": []map[string]any{
			{"id": "s1", "start_ms": 0, "end_ms": 4000, "speaker": "Speaker 1", "text": "We should ship the migration script by Friday."},
			{"id": "s2", "start_ms": 4500, "end_ms": 8000, "speaker": "Me", "text": "I'll send the benchmark numbers tomorrow."},
		},
	}, http.StatusOK)

	// 3. Save private scratchpad notes.
	noted := e.want("PATCH", "/recordings/"+recID+"/notes", map[string]any{
		"notes_md": "- [ ] Confirm Postgres index lock safety\n- Latency budget is 40ms p99",
	}, http.StatusOK)
	if !strings.Contains(noted["notes_md"].(string), "40ms p99") {
		t.Fatalf("expected notes_md saved, got %v", noted["notes_md"])
	}

	// 4. Enroll a voiceprint and match Speaker 1 via cosine similarity.
	vp := e.want("POST", "/recordings/voiceprints", map[string]any{
		"speaker_name": "Julia",
		"email":        "julia@example.com",
		"embedding":    []float64{0.8, 0.5, 0.2, 0.1, 0.05, 0.3, 0.4, 0.2},
	}, http.StatusCreated)
	if vp["speaker_name"] != "Julia" {
		t.Fatalf("expected voiceprint for Julia, got %v", vp)
	}

	matched := e.want("POST", "/recordings/"+recID+"/match-speakers", map[string]any{
		"clusters": []map[string]any{
			{
				"cluster_label": "Speaker 1",
				"embedding":     []float64{0.81, 0.49, 0.21, 0.1, 0.06, 0.29, 0.41, 0.19},
			},
		},
	}, http.StatusOK)
	updatedRec := matched["recording"].(map[string]any)
	if updatedRec["diarization_status"] != recordings.DiarizationMatched {
		t.Fatalf("expected diarization_status=matched, got %v", updatedRec["diarization_status"])
	}
	if !strings.Contains(updatedRec["transcript_text"].(string), "Julia:") {
		t.Fatalf("expected relabeled transcript with Julia, got %v", updatedRec["transcript_text"])
	}

	// 5. Extract commitments & create Reminders.
	commitments := e.want("POST", "/recordings/"+recID+"/extract-commitments", map[string]any{
		"create_reminders": true,
	}, http.StatusOK)
	if int(commitments["added_count"].(float64)) == 0 || len(commitments["extracted"].([]any)) == 0 {
		t.Fatalf("expected extracted commitments, got %v", commitments)
	}

	// 6. Fuse & export to Knowledge.
	fused := e.want("POST", "/recordings/"+recID+"/fuse-export", map[string]any{
		"sync_reminders": false,
	}, http.StatusOK)
	if fused["path"].(string) == "" {
		t.Fatalf("expected fused Knowledge path, got %v", fused)
	}

	// 7. Persona MCP tools: append_meeting_note, get_live_meeting_context, extract_meeting_commitments.
	chat := e.want("POST", "/chats", map[string]any{"title": "Meeting copilot chat"}, http.StatusCreated)
	token := e.canvasToken(uuid.MustParse(chat["id"].(string)))

	code, noteOut := e.tool(token, "append_meeting_note", map[string]any{
		"recording_id": recID,
		"notes_md":     "- Follow up on rollout flag",
		"append":       true,
	})
	if code != 200 || noteOut["recording_id"] == "" {
		t.Fatalf("append_meeting_note %d %v", code, noteOut)
	}

	code, ctxOut := e.tool(token, "get_live_meeting_context", map[string]any{
		"recording_id": recID,
		"query":        "Architecture Sync Julia",
	})
	if code != 200 || ctxOut["recording_id"] == "" {
		t.Fatalf("get_live_meeting_context %d %v", code, ctxOut)
	}
}
