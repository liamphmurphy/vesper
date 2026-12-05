package testdb

import (
	"context"
	"fmt"
	"runtime"
	"testing"

	"github.com/jackc/pgx/v5/pgxpool"
)

// recorder stands in for a test so New's skip or failure can be observed.
type recorder struct {
	testing.TB
	skipped, failed string
}

func (r *recorder) Helper() {}

func (r *recorder) Skip(args ...any) {
	r.skipped = fmt.Sprint(args...)
	runtime.Goexit()
}

func (r *recorder) Fatalf(format string, args ...any) {
	r.failed = fmt.Sprintf(format, args...)
	runtime.Goexit()
}

func callNew(r *recorder) {
	done := make(chan struct{})
	go func() {
		defer close(done)
		New(r)
	}()
	<-done
}

// Test databases skip the wait for WAL to reach disk on commit, on every
// connection to them.
func TestNewSkipsDurableCommits(t *testing.T) {
	for _, mk := range []func(testing.TB) *pgxpool.Pool{New, NewUnmigrated} {
		pool := mk(t)
		var got string
		if err := pool.QueryRow(context.Background(), "SHOW synchronous_commit").Scan(&got); err != nil {
			t.Fatal(err)
		}
		if got != "off" {
			t.Fatalf("synchronous_commit = %q, want off", got)
		}
	}
}

func TestNewWithoutDatabase(t *testing.T) {
	for _, tc := range []struct {
		name, runID, legacyRunID, ci string
		wantFail                     bool
	}{
		{name: "locally it skips"},
		{name: "in a run it fails", runID: "01a1c6", wantFail: true},
		{name: "in a legacy run it fails", legacyRunID: "01a1c6", wantFail: true},
		{name: "on CI it fails", ci: "true", wantFail: true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			t.Setenv("TEST_DATABASE_URL", "")
			t.Setenv("VESPER_RUN_ID", tc.runID)
			t.Setenv("LAZYAGENTS_RUN_ID", tc.legacyRunID)
			t.Setenv("CI", tc.ci)
			r := &recorder{TB: t}
			callNew(r)
			if tc.wantFail && (r.failed == "" || r.skipped != "") {
				t.Fatalf("want a failure, got skipped=%q failed=%q", r.skipped, r.failed)
			}
			if !tc.wantFail && (r.skipped == "" || r.failed != "") {
				t.Fatalf("want a skip, got skipped=%q failed=%q", r.skipped, r.failed)
			}
		})
	}
}
