package agentapi

import (
	"encoding/json"
	"strings"
	"testing"
)

func TestScriptEventResultKeepsSmallResultsAndPreviewsLargeOnes(t *testing.T) {
	small := json.RawMessage(`{"files":["a.go"],"failing":[]}`)
	p := map[string]any{}
	scriptEventResult(p, small)
	raw, err := json.Marshal(p)
	if err != nil {
		t.Fatal(err)
	}
	// The Turn Inspector browses the result as JSON, so it must stay JSON.
	if got := string(raw); !strings.Contains(got, `"result":{"files":["a.go"],"failing":[]}`) || !strings.Contains(got, `"result_bytes":31`) || strings.Contains(got, "result_preview") {
		t.Fatalf("small result event = %s", got)
	}

	large := json.RawMessage(`"` + strings.Repeat("x", maxEventResultBytes) + `"`)
	p = map[string]any{}
	scriptEventResult(p, large)
	if _, ok := p["result"]; ok {
		t.Fatalf("a %d-byte result was kept whole", len(large))
	}
	if p["result_bytes"] != len(large) || len([]rune(p["result_preview"].(string))) != 2000 {
		t.Fatalf("large result event: bytes %v, preview %d runes", p["result_bytes"], len([]rune(p["result_preview"].(string))))
	}
}
