package agentapi

import (
	"log/slog"
	"sync"
	"testing"
)

// Each API server builds its own MCP handler, and parallel tests build many
// at once; under -race this fails if building one writes shared state
// without synchronisation.
func TestMCPHandlerCanBeBuiltConcurrently(t *testing.T) {
	var wg sync.WaitGroup
	for range 2 {
		wg.Go(func() { _ = MCPHandler(Deps{}, "test", slog.Default()) })
	}
	wg.Wait()
}
