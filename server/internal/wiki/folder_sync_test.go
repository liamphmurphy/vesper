package wiki_test

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

func TestFolderSyncBidirectionalAndConflictResolution(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	q := store.New(pool)
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: false, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ws := me.WorkspaceID
	wk := &wiki.Service{Pool: pool, Artifacts: arts}
	fsSvc := wiki.NewFolderSyncService(wk, nil)

	// Reject dangerous system root paths.
	if _, err := fsSvc.CreateSync(ctx, ws, me.ID, wiki.FolderSyncCreateInput{
		LocalPath: "/etc",
	}); err == nil {
		t.Fatal("expected /etc to be rejected")
	}

	dir := t.TempDir()
	// Put an initial Markdown file on disk (plus a hidden .obsidian file that must be ignored).
	if err := os.MkdirAll(filepath.Join(dir, "Projects"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(dir, ".obsidian"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, ".obsidian", "config.md"), []byte("ignored"), 0o644); err != nil {
		t.Fatal(err)
	}
	diskNote := filepath.Join(dir, "Projects", "Roadmap.md")
	if err := os.WriteFile(diskNote, []byte("# Roadmap\n\nInitial local plan.\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	// Put an existing Vesper page under the mounted prefix "Vault".
	if _, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Path: "Vault/Ideas/Ship Fast",
		Body: "Written inside Vesper Knowledge.\n",
		Mode: wiki.ModeCreate,
	}); err != nil {
		t.Fatal(err)
	}

	binding, err := fsSvc.CreateSync(ctx, ws, me.ID, wiki.FolderSyncCreateInput{
		LocalPath:       dir,
		KnowledgePrefix: "Vault",
		Direction:       wiki.SyncDirectionBidirectional,
		ConflictPolicy:  wiki.ConflictPolicyKeepBoth,
	})
	if err != nil {
		t.Fatalf("CreateSync: %v", err)
	}

	// First sync: pull Projects/Roadmap.md into Vault/Projects/Roadmap and push Vault/Ideas/Ship Fast to disk.
	view, rep, err := fsSvc.SyncNow(ctx, ws, me.ID, binding.ID)
	if err != nil {
		t.Fatalf("SyncNow #1: %v", err)
	}
	if rep.Pulled != 1 || rep.Pushed != 1 || rep.Conflicts != 0 {
		t.Fatalf("unexpected sync #1 report: %+v", rep)
	}
	if view.FilesSynced != 2 {
		t.Fatalf("expected 2 files synced, got %d", view.FilesSynced)
	}
	pushedBytes, err := os.ReadFile(filepath.Join(dir, "Ideas", "Ship Fast.md"))
	if err != nil || !strings.Contains(string(pushedBytes), "Written inside Vesper Knowledge.") {
		t.Fatalf("expected Vesper page pushed to disk, got err=%v content=%q", err, string(pushedBytes))
	}

	// Second sync with no edits: unchanged.
	_, rep2, err := fsSvc.SyncNow(ctx, ws, me.ID, binding.ID)
	if err != nil {
		t.Fatalf("SyncNow #2: %v", err)
	}
	if rep2.Pulled != 0 || rep2.Pushed != 0 || rep2.Conflicts != 0 || rep2.Unchanged != 2 {
		t.Fatalf("expected unchanged sync #2, got %+v", rep2)
	}

	// Edit BOTH disk and Vesper on Roadmap to trigger a keep_both conflict!
	if err := os.WriteFile(diskNote, []byte("# Roadmap\n\nEdited in Neovim.\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Path: "Vault/Projects/Roadmap",
		Body: "# Roadmap\n\nEdited in Vesper UI.\n",
		Mode: wiki.ModeReplace,
	}); err != nil {
		t.Fatal(err)
	}

	view3, rep3, err := fsSvc.SyncNow(ctx, ws, me.ID, binding.ID)
	if err != nil {
		t.Fatalf("SyncNow #3 (conflict): %v", err)
	}
	if rep3.Conflicts != 1 || view3.OpenConflicts != 1 {
		t.Fatalf("expected 1 open conflict, got rep=%+v view=%+v", rep3, view3)
	}

	conflicts, err := fsSvc.ListConflicts(ctx, ws, me.ID, binding.ID, "open")
	if err != nil || len(conflicts) != 1 {
		t.Fatalf("expected 1 open conflict row, got err=%v len=%d", err, len(conflicts))
	}
	// Verify conflict backup file was written on disk without clobbering diskNote.
	conflictAbs := filepath.Join(dir, filepath.FromSlash(conflicts[0].ConflictPath))
	backup, err := os.ReadFile(conflictAbs)
	if err != nil || !strings.Contains(string(backup), "Edited in Vesper UI.") {
		t.Fatalf("expected conflict backup copy with Vesper content, err=%v body=%q", err, string(backup))
	}

	// Resolve conflict choosing local disk version ("use_local").
	resolved, err := fsSvc.ResolveConflict(ctx, ws, me.ID, conflicts[0].ID, "use_local")
	if err != nil {
		t.Fatalf("ResolveConflict: %v", err)
	}
	if resolved.Status != "resolved_local" {
		t.Fatalf("expected resolved_local, got %q", resolved.Status)
	}
	// Verify Vesper page now reflects Neovim's edit.
	note, err := q.GetNoteByPath(ctx, store.GetNoteByPathParams{WorkspaceID: ws, Path: "Vault/Projects/Roadmap", Viewer: &me.ID})
	if err != nil || note.CurrentVersionID == nil {
		t.Fatalf("GetNoteByPath: %v", err)
	}
	ver, err := q.GetArtifactVersion(ctx, store.GetArtifactVersionParams{ID: *note.CurrentVersionID, ArtifactID: note.ID, WorkspaceID: ws, Viewer: &me.ID})
	if err != nil || ver.BodyMd == nil || !strings.Contains(*ver.BodyMd, "Edited in Neovim.") {
		t.Fatalf("expected Vesper page updated to local content, got err=%v body=%v", err, ver.BodyMd)
	}
}

func TestFolderSyncRejectsSymlinksAndUnsafeRoots(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	q := store.New(pool)
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: false, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ws := me.WorkspaceID
	wk := &wiki.Service{Pool: pool, Artifacts: arts}
	fsSvc := wiki.NewFolderSyncService(wk, nil)

	// 1. Reject unsafe roots: system roots, $HOME, and symlinked root directories.
	if home, herr := os.UserHomeDir(); herr == nil && home != "" {
		for _, bad := range []string{"~", "~/", "~/.", home} {
			if _, err := fsSvc.CreateSync(ctx, ws, me.ID, wiki.FolderSyncCreateInput{LocalPath: bad}); err == nil {
				t.Fatalf("expected CreateSync(%q) to be rejected", bad)
			}
		}
	}
	outsideDir := t.TempDir()
	symlinkRoot := filepath.Join(t.TempDir(), "vault-link")
	if err := os.Symlink(outsideDir, symlinkRoot); err != nil {
		t.Fatal(err)
	}
	if _, err := fsSvc.CreateSync(ctx, ws, me.ID, wiki.FolderSyncCreateInput{LocalPath: symlinkRoot}); err == nil {
		t.Fatal("expected symlink LocalPath to be rejected")
	}

	// 2. Prepare external secret files outside the synced folder.
	const secretBody = "TOP_SECRET_EXTERNAL_CONTENT\n"
	outsideSecret := filepath.Join(outsideDir, "secret.md")
	if err := os.WriteFile(outsideSecret, []byte(secretBody), 0o644); err != nil {
		t.Fatal(err)
	}
	outsideSubdir := filepath.Join(outsideDir, "extsub")
	if err := os.MkdirAll(outsideSubdir, 0o755); err != nil {
		t.Fatal(err)
	}
	outsideSubFile := filepath.Join(outsideSubdir, "external.md")
	if err := os.WriteFile(outsideSubFile, []byte(secretBody), 0o644); err != nil {
		t.Fatal(err)
	}
	outsideSwapTarget := filepath.Join(outsideDir, "swap-target.md")
	if err := os.WriteFile(outsideSwapTarget, []byte(secretBody), 0o644); err != nil {
		t.Fatal(err)
	}

	// 3. Populate syncDir with a legitimate file plus file & directory symlinks pointing outside.
	syncDir := t.TempDir()
	if err := os.WriteFile(filepath.Join(syncDir, "legit.md"), []byte("# Legit\n\nSafe content.\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outsideSecret, filepath.Join(syncDir, "leak.md")); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outsideSubdir, filepath.Join(syncDir, "linked-dir")); err != nil {
		t.Fatal(err)
	}

	// Also seed Vesper pages whose push targets collide with the symlinks.
	for _, p := range []struct {
		path string
		body string
	}{
		{"SecVault/leak", "Vesper overwrite attempt on file symlink\n"},
		{"SecVault/linked-dir/external", "Vesper overwrite attempt via dir symlink\n"},
		{"SecVault/linked-dir/created", "Vesper create attempt via dir symlink\n"},
	} {
		if _, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
			Path: p.path,
			Body: p.body,
			Mode: wiki.ModeCreate,
		}); err != nil {
			t.Fatal(err)
		}
	}

	binding, err := fsSvc.CreateSync(ctx, ws, me.ID, wiki.FolderSyncCreateInput{
		LocalPath:       syncDir,
		KnowledgePrefix: "SecVault",
		Direction:       wiki.SyncDirectionBidirectional,
		ConflictPolicy:  wiki.ConflictPolicyKeepBoth,
	})
	if err != nil {
		t.Fatalf("CreateSync: %v", err)
	}

	_, rep, err := fsSvc.SyncNow(ctx, ws, me.ID, binding.ID)
	if err != nil {
		t.Fatalf("SyncNow: %v", err)
	}
	if rep.Pulled != 1 {
		t.Fatalf("expected only legit.md to be pulled (Pulled=1), got %+v", rep)
	}
	if rep.Skipped < 2 {
		t.Fatalf("expected file and directory symlinks to be skipped, got %+v", rep)
	}
	if len(rep.Errors) < 3 {
		t.Fatalf("expected symlink push attempts to report errors, got %+v", rep)
	}

	// External files must NOT have been overwritten, and no new file created outside.
	for _, p := range []string{outsideSecret, outsideSubFile} {
		got, err := os.ReadFile(p)
		if err != nil {
			t.Fatalf("ReadFile(%s): %v", p, err)
		}
		if string(got) != secretBody {
			t.Fatalf("external file %s was modified: got %q, want %q", p, string(got), secretBody)
		}
	}
	if _, err := os.Stat(filepath.Join(outsideSubdir, "created.md")); !os.IsNotExist(err) {
		t.Fatalf("expected no file created through directory symlink, stat err=%v", err)
	}

	// Secret content must NOT have been pulled into Vesper Knowledge.
	for _, notePath := range []string{"SecVault/leak", "SecVault/linked-dir/external"} {
		note, err := q.GetNoteByPath(ctx, store.GetNoteByPathParams{WorkspaceID: ws, Path: notePath, Viewer: &me.ID})
		if err != nil || note.CurrentVersionID == nil {
			t.Fatalf("GetNoteByPath(%s): %v", notePath, err)
		}
		ver, err := q.GetArtifactVersion(ctx, store.GetArtifactVersionParams{ID: *note.CurrentVersionID, ArtifactID: note.ID, WorkspaceID: ws, Viewer: &me.ID})
		if err != nil || ver.BodyMd == nil {
			t.Fatalf("GetArtifactVersion(%s): %v", notePath, err)
		}
		if strings.Contains(*ver.BodyMd, "TOP_SECRET_EXTERNAL_CONTENT") {
			t.Fatalf("secret content leaked into Knowledge page %s", notePath)
		}
	}

	// 4. Test ResolveConflict against file-symlink and directory-symlink swaps.
	swapDir := filepath.Join(syncDir, "Projects")
	if err := os.MkdirAll(swapDir, 0o755); err != nil {
		t.Fatal(err)
	}
	swapFile := filepath.Join(swapDir, "Swap.md")
	if err := os.WriteFile(swapFile, []byte("# Swap\n\nv1\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, _, err := fsSvc.SyncNow(ctx, ws, me.ID, binding.ID); err != nil {
		t.Fatalf("SyncNow baseline: %v", err)
	}
	// Diverge both sides to create an open conflict.
	if err := os.WriteFile(swapFile, []byte("# Swap\n\ndisk v2\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Path: "SecVault/Projects/Swap",
		Body: "# Swap\n\nvesper v2\n",
		Mode: wiki.ModeReplace,
	}); err != nil {
		t.Fatal(err)
	}
	if _, _, err := fsSvc.SyncNow(ctx, ws, me.ID, binding.ID); err != nil {
		t.Fatalf("SyncNow conflict: %v", err)
	}
	conflicts, err := fsSvc.ListConflicts(ctx, ws, me.ID, binding.ID, "open")
	if err != nil || len(conflicts) != 1 {
		t.Fatalf("expected 1 open conflict, err=%v len=%d", err, len(conflicts))
	}
	conflictID := conflicts[0].ID

	// 4a. Swap Swap.md for a file symlink pointing outside.
	if err := os.Remove(swapFile); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outsideSwapTarget, swapFile); err != nil {
		t.Fatal(err)
	}
	if _, err := fsSvc.ResolveConflict(ctx, ws, me.ID, conflictID, "use_local"); err == nil {
		t.Fatal("expected ResolveConflict(use_local) to reject file symlink")
	}
	if _, err := fsSvc.ResolveConflict(ctx, ws, me.ID, conflictID, "use_vesper"); err == nil {
		t.Fatal("expected ResolveConflict(use_vesper) to reject file symlink")
	}
	if got, err := os.ReadFile(outsideSwapTarget); err != nil || string(got) != secretBody {
		t.Fatalf("outsideSwapTarget was altered: err=%v got=%q", err, string(got))
	}

	// 4b. Swap Projects directory itself for a directory symlink pointing outside.
	if err := os.RemoveAll(swapDir); err != nil {
		t.Fatal(err)
	}
	outsideSwapFile := filepath.Join(outsideSubdir, "Swap.md")
	if err := os.WriteFile(outsideSwapFile, []byte(secretBody), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outsideSubdir, swapDir); err != nil {
		t.Fatal(err)
	}
	if _, err := fsSvc.ResolveConflict(ctx, ws, me.ID, conflictID, "use_local"); err == nil {
		t.Fatal("expected ResolveConflict(use_local) to reject directory symlink")
	}
	if _, err := fsSvc.ResolveConflict(ctx, ws, me.ID, conflictID, "use_vesper"); err == nil {
		t.Fatal("expected ResolveConflict(use_vesper) to reject directory symlink")
	}
	if got, err := os.ReadFile(outsideSwapFile); err != nil || string(got) != secretBody {
		t.Fatalf("outsideSwapFile was altered via dir symlink: err=%v got=%q", err, string(got))
	}
}
