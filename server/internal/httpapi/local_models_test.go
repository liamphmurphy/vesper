package httpapi

import (
	"fmt"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/google/uuid"
)

func TestLocalModelsPrivacyLockAndMCPFlow(t *testing.T) {
	t.Parallel()
	// Fake local Ollama / MLX OpenAI-compatible server.
	localSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/v1/models" {
			w.Header().Set("Content-Type", "application/json")
			_, _ = fmt.Fprint(w, `{"data":[{"id":"qwen2.5-coder-32b-mlx","owned_by":"mlx"},{"id":"llama-3.3-8b-fast","owned_by":"mlx"}]}`)
			return
		}
		http.NotFound(w, r)
	}))
	defer localSrv.Close()

	e := newChatEnvServer(t, nil, nil)

	// 1. Create a local MLX provider.
	created := e.want("POST", "/local-models/providers", map[string]any{
		"name":                   "M5 Pro MLX",
		"kind":                   "mlx",
		"base_url":               localSrv.URL + "/v1",
		"default_model":          "qwen2.5-coder-32b-mlx",
		"fast_model":             "llama-3.3-8b-fast",
		"deep_model":             "qwen2.5-coder-32b-mlx",
		"enabled":                true,
		"auto_fallback":          true,
		"background_tasks_local": true,
	}, http.StatusCreated)
	provID := created["provider"].(map[string]any)["id"].(string)

	// 2. Probe provider -> discovers models from httptest server.
	probed := e.want("POST", "/local-models/providers/"+provID+"/probe", nil, http.StatusOK)
	prov := probed["provider"].(map[string]any)
	if prov["last_status"] != "ok" || len(prov["discovered_models"].([]any)) != 2 {
		t.Fatalf("unexpected probe result: %v", prov)
	}

	// 3. Status endpoint reports healthy local provider & catalog models.
	status := e.want("GET", "/local-models/status", nil, http.StatusOK)
	if status["has_healthy_provider"] != true || status["auto_fallback"] != true || len(status["models"].([]any)) < 2 {
		t.Fatalf("unexpected local-models status: %v", status)
	}

	// 4. Enable Local-Only privacy lock on a chat and verify MCP list_local_models sees it.
	chat := e.want("POST", "/chats", map[string]any{"title": "Private journal"}, http.StatusCreated)
	chatID := chat["id"].(string)
	e.want("PUT", "/chats/"+chatID+"/local-only", map[string]any{"local_only": true}, http.StatusOK)

	token := e.canvasToken(uuid.MustParse(chatID))
	code, mcpOut := e.tool(token, "list_local_models", map[string]any{})
	if code != 200 || mcpOut["chat_local_only"] != true || mcpOut["local_only_source"] != "session" {
		t.Fatalf("list_local_models %d %v", code, mcpOut)
	}

	// 5. Cleanup provider.
	e.want("DELETE", "/local-models/providers/"+provID, nil, http.StatusNoContent)
}
