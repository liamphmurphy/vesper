package customapps

import (
	"context"
	"fmt"
	"os"
	"strings"
	"sync"
	"testing"
	"time"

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

func TestSQLiteCacheEvictionRaceDoesNotRehydrateOrLeak(t *testing.T) {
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

	app, err := svc.Create(ctx, u.WorkspaceID, u.ID, CreateInput{
		Slug: "evict-race",
		Name: "Evict Race",
		Files: map[string]string{
			"app.tsx":    "export default function App() { return null; }",
			"schema.sql": `CREATE TABLE items (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL);`,
		},
	})
	if err != nil {
		t.Fatalf("Create: %v", err)
	}

	// Hydrate initial cache entry e1.
	if _, err := svc.QuerySQL(ctx, u.WorkspaceID, u.ID, "evict-race",
		"INSERT INTO items (name) VALUES (?)", []any{"seed"}); err != nil {
		t.Fatalf("initial insert: %v", err)
	}

	e1 := svc.sqliteEntry(app.ID)
	e1.mu.Lock()
	e1Dir := e1.dir
	if e1Dir == "" || e1.db == nil {
		e1.mu.Unlock()
		t.Fatalf("expected hydrated e1, got dir=%q db=%v", e1Dir, e1.db)
	}

	// Start read and write batches while holding e1.mu so both fetch e1 from
	// s.sqliteEntry(app.ID) and block waiting on e1.mu.
	var wg sync.WaitGroup
	errs := make(chan error, 2)
	wg.Add(2)
	go func() {
		defer wg.Done()
		_, rerr := svc.runReadBatch(ctx, app.ID, []SQLStatement{{Query: "SELECT count(*) AS cnt FROM items"}})
		if rerr != nil {
			errs <- fmt.Errorf("runReadBatch: %w", rerr)
		}
	}()
	go func() {
		defer wg.Done()
		_, werr := svc.runWriteBatch(ctx, app.ID, []SQLStatement{{Query: "INSERT INTO items (name) VALUES (?)", Params: []any{"after-evict"}}}, []bool{false})
		if werr != nil {
			errs <- fmt.Errorf("runWriteBatch: %w", werr)
		}
	}()

	// Give both batch goroutines time to fetch e1 and queue on e1.mu.
	time.Sleep(50 * time.Millisecond)

	// Perform eviction of e1 (delete from map + closeAndRemoveLocked) before
	// releasing e1.mu so both waiting batches deterministically wake up holding
	// an evicted entry.
	svc.sqlCache.mu.Lock()
	delete(svc.sqlCache.entries, app.ID)
	svc.sqlCache.mu.Unlock()
	e1.closeAndRemoveLocked()
	e1.mu.Unlock()

	wg.Wait()
	close(errs)
	for err := range errs {
		t.Fatal(err)
	}

	// e1 must remain evicted with no re-hydrated handle or temp dir.
	e1.mu.RLock()
	e1Evicted, e1DB, e1CurDir, e1Loaded := e1.evicted, e1.db, e1.dir, e1.loaded
	e1.mu.RUnlock()
	if !e1Evicted || e1DB != nil || e1CurDir != "" || e1Loaded {
		t.Fatalf("evicted entry e1 was re-hydrated: evicted=%v db=%v dir=%q loaded=%v", e1Evicted, e1DB, e1CurDir, e1Loaded)
	}
	if _, err := os.Stat(e1Dir); !os.IsNotExist(err) {
		t.Fatalf("evicted temp dir %q still exists: err=%v", e1Dir, err)
	}

	// New entry e2 in the cache must be distinct and cleaned up completely on Service.Close().
	svc.sqlCache.mu.Lock()
	e2 := svc.sqlCache.entries[app.ID]
	svc.sqlCache.mu.Unlock()
	if e2 == nil || e2 == e1 {
		t.Fatalf("expected fresh replacement entry e2 in cache, got %v", e2)
	}
	e2.mu.RLock()
	e2Dir := e2.dir
	e2.mu.RUnlock()
	if e2Dir == "" {
		t.Fatal("expected replacement entry e2 to have an active temp dir before Close")
	}

	// Concurrent read/write/evict stress: track all entries and dirs created,
	// then verify Service.Close() leaves zero open handles or temp dirs.
	var seenMu sync.Mutex
	seenEntries := map[*sqliteCacheEntry]struct{}{e1: {}, e2: {}}
	seenDirs := map[string]struct{}{e1Dir: {}, e2Dir: {}}
	recordCurrent := func() {
		svc.sqlCache.mu.Lock()
		cur := svc.sqlCache.entries[app.ID]
		svc.sqlCache.mu.Unlock()
		if cur == nil {
			return
		}
		cur.mu.RLock()
		d := cur.dir
		cur.mu.RUnlock()
		seenMu.Lock()
		seenEntries[cur] = struct{}{}
		if d != "" {
			seenDirs[d] = struct{}{}
		}
		seenMu.Unlock()
	}

	var stressWG sync.WaitGroup
	stressErrs := make(chan error, 30)
	for i := 0; i < 10; i++ {
		i := i
		stressWG.Add(3)
		go func() {
			defer stressWG.Done()
			if _, rerr := svc.runReadBatch(ctx, app.ID, []SQLStatement{{Query: "SELECT count(*) AS cnt FROM items"}}); rerr != nil {
				stressErrs <- fmt.Errorf("stress read %d: %w", i, rerr)
			}
			recordCurrent()
		}()
		go func() {
			defer stressWG.Done()
			if _, werr := svc.runWriteBatch(ctx, app.ID, []SQLStatement{{Query: "INSERT INTO items (name) VALUES (?)", Params: []any{fmt.Sprintf("item-%d", i)}}}, []bool{false}); werr != nil {
				stressErrs <- fmt.Errorf("stress write %d: %w", i, werr)
			}
			recordCurrent()
		}()
		go func() {
			defer stressWG.Done()
			recordCurrent()
			svc.evictSQLiteCache(app.ID)
		}()
	}
	stressWG.Wait()
	close(stressErrs)
	for err := range stressErrs {
		t.Fatal(err)
	}
	recordCurrent()

	svc.Close()

	for entry := range seenEntries {
		entry.mu.RLock()
		db, dir := entry.db, entry.dir
		entry.mu.RUnlock()
		if db != nil || dir != "" {
			t.Fatalf("cache entry leaked after Service.Close(): db=%v dir=%q", db, dir)
		}
	}
	for dir := range seenDirs {
		if _, err := os.Stat(dir); !os.IsNotExist(err) {
			t.Fatalf("temp dir %q leaked after Service.Close(): err=%v", dir, err)
		}
	}
}
