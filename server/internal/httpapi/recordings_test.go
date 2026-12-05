package httpapi

import (
	"bytes"
	"io"
	"net/http"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/blob"
)

func TestRecordingsHTTPAndMCPFlow(t *testing.T) {
	t.Parallel()
	blobs := blob.NewDir(t.TempDir(), []string{"artifacts"})
	if err := blobs.EnsureBuckets(t.Context()); err != nil {
		t.Fatalf("ensure buckets: %v", err)
	}
	e := newChatEnvServer(t, nil, func(s *Server) {
		s.Blobs = blobs
		s.ArtifactBucket = "artifacts"
	})

	// 1. Create a recording over HTTP.
	created := e.want("POST", "/recordings", map[string]any{
		"title":            "Q4 Architecture Sync",
		"source_kind":      "meeting",
		"has_system_audio": true,
	}, http.StatusCreated)
	recID := created["id"].(string)

	// 2. Upload audio bytes via PUT /api/v1/recordings/{id}/audio and stream back via GET.
	audioBytes := []byte("RIFF\x24\x00\x00\x00WAVEfmt ")
	req, err := http.NewRequest(http.MethodPut, e.srv.URL+"/api/v1/recordings/"+recID+"/audio", bytes.NewReader(audioBytes))
	if err != nil {
		t.Fatalf("new put req: %v", err)
	}
	req.Header.Set("Content-Type", "audio/wav")
	resp, err := e.srv.Client().Do(req)
	if err != nil {
		t.Fatalf("PUT audio: %v", err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("PUT audio %d", resp.StatusCode)
	}

	getResp, err := e.srv.Client().Get(e.srv.URL + "/api/v1/recordings/" + recID + "/audio")
	if err != nil {
		t.Fatalf("GET audio: %v", err)
	}
	defer getResp.Body.Close()
	if getResp.StatusCode != http.StatusOK {
		t.Fatalf("GET audio %d", getResp.StatusCode)
	}
	gotAudio, _ := io.ReadAll(getResp.Body)
	if !bytes.Equal(gotAudio, audioBytes) {
		t.Fatalf("audio round-trip mismatch: got %d bytes", len(gotAudio))
	}

	// 3. Append dual-channel transcript segments.
	segRes := e.want("POST", "/recordings/"+recID+"/segments", map[string]any{
		"segments": []map[string]any{
			{"id": "s1", "start_ms": 0, "end_ms": 4000, "speaker": "Me", "text": "Let us ship the local embedder first."},
			{"id": "s2", "start_ms": 4500, "end_ms": 9000, "speaker": "Remote", "text": "Agreed, and benchmark latency on M5 Pro."},
		},
	}, http.StatusOK)
	if segRes["transcript_text"] == "" {
		t.Fatalf("expected built transcript_text, got %v", segRes)
	}

	// 4. Persona MCP tools: list_recordings, search_transcripts, read_recording, update_recording_notes (+ export).
	chat := e.want("POST", "/chats", map[string]any{"title": "Meeting notes"}, http.StatusCreated)
	token := e.canvasToken(uuid.MustParse(chat["id"].(string)))

	code, listOut := e.tool(token, "list_recordings", map[string]any{"source_kind": "meeting"})
	if code != 200 || int(listOut["count"].(float64)) != 1 {
		t.Fatalf("list_recordings %d %v", code, listOut)
	}

	code, searchOut := e.tool(token, "search_transcripts", map[string]any{"query": "embedder"})
	if code != 200 || int(searchOut["count"].(float64)) != 1 {
		t.Fatalf("search_transcripts %d %v", code, searchOut)
	}

	code, readOut := e.tool(token, "read_recording", map[string]any{"recording_id": recID})
	if code != 200 || readOut["title"] != "Q4 Architecture Sync" {
		t.Fatalf("read_recording %d %v", code, readOut)
	}

	code, updOut := e.tool(token, "update_recording_notes", map[string]any{
		"recording_id": recID,
		"summary_md":   "Decided to ship local embedder first and benchmark on M5 Pro.",
		"action_items": []map[string]any{
			{"id": "a1", "text": "Run M5 Pro latency benchmark", "owner": "Liam", "done": false},
		},
		"speaker_map":         map[string]string{"Remote": "Julia"},
		"export_to_knowledge": true,
		"knowledge_folder":    "Meetings",
	})
	if code != 200 || updOut["knowledge_page_path"] == "" {
		t.Fatalf("update_recording_notes %d %v", code, updOut)
	}

	// 5. Delete recording over HTTP.
	e.want("DELETE", "/recordings/"+recID, nil, http.StatusNoContent)
}
