package httpapi

import "testing"

// releaseOnCleanup is t.Cleanup(f), but drops f once it has run. A parallel
// test's *testing.T stays reachable until every parallel test in the package
// finishes, and so does its cleanup slice, so a plain t.Cleanup(ts.Close)
// would keep the whole Server (and its MCP tool schemas) live for the run.
func releaseOnCleanup(t testing.TB, f func()) {
	t.Helper()
	t.Cleanup(func() {
		f()
		f = nil
	})
}
