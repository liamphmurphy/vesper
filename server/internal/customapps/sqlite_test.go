package customapps

import (
	"context"
	"fmt"
	"strings"
	"sync"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestSQLiteWALConcurrentReadsAndCrossServiceRefresh(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{}); err != nil {
		t.Fatal(err)
	}
	u, err := store.New(pool).GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}

	svcA := &Service{Pool: pool}
	defer svcA.Close()
	svcB := &Service{Pool: pool}
	defer svcB.Close()

	_, err = svcA.Create(ctx, u.WorkspaceID, u.ID, CreateInput{
		Slug: "wal-ledger",
		Name: "WAL Ledger",
		Files: map[string]string{
			"app.tsx": "export default function App() { return null; }",
			"schema.sql": `CREATE TABLE txns (
				id INTEGER PRIMARY KEY AUTOINCREMENT,
				label TEXT NOT NULL UNIQUE,
				cents INTEGER NOT NULL
			);`,
		},
	})
	if err != nil {
		t.Fatalf("Create: %v", err)
	}

	for i := 0; i < 10; i++ {
		if _, err := svcA.QuerySQL(ctx, u.WorkspaceID, u.ID, "wal-ledger",
			"INSERT INTO txns (label, cents) VALUES (?, ?)", []any{fmt.Sprintf("item-%d", i), i * 100}); err != nil {
			t.Fatalf("insert %d: %v", i, err)
		}
	}

	// Concurrent read-only queries share the local WAL SQLite pool in parallel.
	var wg sync.WaitGroup
	errs := make(chan error, 16)
	for g := 0; g < 16; g++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			res, qerr := svcA.QuerySQL(ctx, u.WorkspaceID, u.ID, "wal-ledger",
				"SELECT count(*) AS cnt, sum(cents) AS total FROM txns", nil)
			if qerr != nil {
				errs <- qerr
				return
			}
			if !res.ReadOnly || len(res.Rows) != 1 || fmt.Sprint(res.Rows[0]["cnt"]) != "10" || fmt.Sprint(res.Rows[0]["total"]) != "4500" {
				errs <- fmt.Errorf("unexpected read result: %+v", res)
			}
		}()
	}
	wg.Wait()
	close(errs)
	for qerr := range errs {
		t.Fatal(qerr)
	}

	// Cross-service write bumps revision in Postgres; svcA must refresh its WAL cache automatically.
	if _, err := svcB.QuerySQL(ctx, u.WorkspaceID, u.ID, "wal-ledger",
		"INSERT INTO txns (label, cents) VALUES (?, ?)", []any{"external-write", 500}); err != nil {
		t.Fatalf("svcB insert: %v", err)
	}

	res, err := svcA.QuerySQL(ctx, u.WorkspaceID, u.ID, "wal-ledger",
		"SELECT count(*) AS cnt, sum(cents) AS total FROM txns", nil)
	if err != nil {
		t.Fatalf("svcA read after svcB write: %v", err)
	}
	if fmt.Sprint(res.Rows[0]["cnt"]) != "11" || fmt.Sprint(res.Rows[0]["total"]) != "5000" {
		t.Fatalf("svcA saw stale WAL cache: %+v", res.Rows)
	}
}

func TestBatchSQLAtomicCommitAndRollback(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{}); err != nil {
		t.Fatal(err)
	}
	u, err := store.New(pool).GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}

	svc := &Service{Pool: pool}
	defer svc.Close()

	_, err = svc.Create(ctx, u.WorkspaceID, u.ID, CreateInput{
		Slug: "batch-ledger",
		Name: "Batch Ledger",
		Files: map[string]string{
			"app.tsx": "export default function App() { return null; }",
			"schema.sql": `CREATE TABLE accounts (
				id TEXT PRIMARY KEY,
				balance INTEGER NOT NULL CHECK (balance >= 0)
			);
			INSERT INTO accounts (id, balance) VALUES ('checking', 1000), ('savings', 500);`,
		},
	})
	if err != nil {
		t.Fatalf("Create: %v", err)
	}

	// Atomic transfer commits both legs together.
	res, err := svc.BatchSQL(ctx, u.WorkspaceID, u.ID, "batch-ledger", []SQLStatement{
		{Query: "UPDATE accounts SET balance = balance - ? WHERE id = ?", Params: []any{250, "checking"}},
		{Query: "UPDATE accounts SET balance = balance + ? WHERE id = ?", Params: []any{250, "savings"}},
		{Query: "SELECT id, balance FROM accounts ORDER BY id"},
	})
	if err != nil {
		t.Fatalf("atomic transfer BatchSQL: %v", err)
	}
	if res.ReadOnly || len(res.Results) != 3 {
		t.Fatalf("unexpected batch result: %+v", res)
	}
	if fmt.Sprint(res.Results[2].Rows[0]["balance"]) != "750" || fmt.Sprint(res.Results[2].Rows[1]["balance"]) != "750" {
		t.Fatalf("unexpected balances after transfer: %+v", res.Results[2].Rows)
	}

	// Failing second statement (CHECK balance >= 0) must roll back the first statement completely.
	_, err = svc.BatchSQL(ctx, u.WorkspaceID, u.ID, "batch-ledger", []SQLStatement{
		{Query: "UPDATE accounts SET balance = balance + ? WHERE id = ?", Params: []any{9999, "savings"}},
		{Query: "UPDATE accounts SET balance = balance - ? WHERE id = ?", Params: []any{9999, "checking"}},
	})
	if err == nil || !strings.Contains(err.Error(), "CHECK constraint") {
		t.Fatalf("expected CHECK constraint failure, got: %v", err)
	}

	// Verify both accounts remain at 750 on a fresh Service (Postgres durability check).
	freshSvc := &Service{Pool: pool}
	defer freshSvc.Close()
	roBatch, err := freshSvc.BatchSQL(ctx, u.WorkspaceID, u.ID, "batch-ledger", []SQLStatement{
		{Query: "SELECT balance FROM accounts WHERE id = ?", Params: []any{"checking"}},
		{Query: "SELECT balance FROM accounts WHERE id = ?", Params: []any{"savings"}},
	})
	if err != nil {
		t.Fatalf("read-only BatchSQL: %v", err)
	}
	if !roBatch.ReadOnly || len(roBatch.Results) != 2 {
		t.Fatalf("expected read-only batch result: %+v", roBatch)
	}
	if fmt.Sprint(roBatch.Results[0].Rows[0]["balance"]) != "750" || fmt.Sprint(roBatch.Results[1].Rows[0]["balance"]) != "750" {
		t.Fatalf("rollback failed, balances = %+v / %+v", roBatch.Results[0].Rows, roBatch.Results[1].Rows)
	}

	// Blocked SQL inside a batch is rejected before execution.
	if _, _, err := ClassifySQLBatch([]SQLStatement{
		{Query: "SELECT 1"},
		{Query: "ATTACH DATABASE '/tmp/evil.db' AS evil"},
	}); err == nil {
		t.Fatal("expected ATTACH in batch to be rejected")
	}
}
