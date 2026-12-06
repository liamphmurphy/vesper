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

func TestFolderSyncDeletionRenameAndEditVsDeleteSafety(t *testing.T) {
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

	dir := t.TempDir()
	writeDisk := func(rel, content string) {
		t.Helper()
		full := filepath.Join(dir, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	diskExists := func(rel string) bool {
		_, err := os.Stat(filepath.Join(dir, filepath.FromSlash(rel)))
		return err == nil
	}
	pageExists := func(pagePath string) (store.Artifact, bool) {
		note, err := q.GetNoteByPath(ctx, store.GetNoteByPathParams{
			WorkspaceID: ws, Path: pagePath, Viewer: &me.ID,
		})
		if err != nil {
			return store.Artifact{}, false
		}
		return note, true
	}

	// Seed 5 initial files on disk and sync them into Vesper.
	writeDisk("delete-on-disk.md", "# Delete On Disk\n\nBody A.\n")
	writeDisk("rename-me.md", "# Rename Me\n\nBody B.\n")
	writeDisk("delete-in-vesper.md", "# Delete In Vesper\n\nBody C.\n")
	writeDisk("disk-del-vesper-edit.md", "# Disk Del Vesper Edit\n\nInitial D.\n")
	writeDisk("vesper-del-disk-edit.md", "# Vesper Del Disk Edit\n\nInitial E.\n")

	binding, err := fsSvc.CreateSync(ctx, ws, me.ID, wiki.FolderSyncCreateInput{
		LocalPath:       dir,
		KnowledgePrefix: "DelVault",
		Direction:       wiki.SyncDirectionBidirectional,
		ConflictPolicy:  wiki.ConflictPolicyKeepBoth,
	})
	if err != nil {
		t.Fatalf("CreateSync: %v", err)
	}
	_, rep, err := fsSvc.SyncNow(ctx, ws, me.ID, binding.ID)
	if err != nil {
		t.Fatalf("initial SyncNow: %v", err)
	}
	if rep.Pulled != 5 || len(rep.Errors) != 0 {
		t.Fatalf("expected 5 pulled with no errors, got %+v", rep)
	}

	// 1. Delete a synced disk file -> Vesper page must be deleted, disk file must NOT resurrect.
	if err := os.Remove(filepath.Join(dir, "delete-on-disk.md")); err != nil {
		t.Fatal(err)
	}

	// 2. Rename a synced disk file -> new Vesper page created, old Vesper page removed (no zombie duplicate).
	if err := os.Rename(filepath.Join(dir, "rename-me.md"), filepath.Join(dir, "renamed.md")); err != nil {
		t.Fatal(err)
	}

	// 3. Delete a synced Vesper page -> unchanged disk file must be deleted, NOT re-imported.
	delPage, ok := pageExists("DelVault/delete-in-vesper")
	if !ok {
		t.Fatal("expected DelVault/delete-in-vesper to exist before deletion")
	}
	if err := wk.DeletePageAsUser(ctx, ws, me.ID, delPage.ID); err != nil {
		t.Fatalf("DeletePageAsUser: %v", err)
	}

	// 4a. Edit-vs-delete safety: delete on disk while Vesper edited -> Vesper edit wins & pushes back to disk.
	if err := os.Remove(filepath.Join(dir, "disk-del-vesper-edit.md")); err != nil {
		t.Fatal(err)
	}
	if _, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Path: "DelVault/disk-del-vesper-edit",
		Body: "# Disk Del Vesper Edit\n\nPreserved Vesper edit.\n",
		Mode: wiki.ModeReplace,
	}); err != nil {
		t.Fatalf("SaveAsUser: %v", err)
	}

	// 4b. Edit-vs-delete safety: delete in Vesper while disk edited -> disk edit wins & re-imports to Vesper.
	vesperDelPage, ok := pageExists("DelVault/vesper-del-disk-edit")
	if !ok {
		t.Fatal("expected DelVault/vesper-del-disk-edit to exist")
	}
	if err := wk.DeletePageAsUser(ctx, ws, me.ID, vesperDelPage.ID); err != nil {
		t.Fatalf("DeletePageAsUser: %v", err)
	}
	writeDisk("vesper-del-disk-edit.md", "# Vesper Del Disk Edit\n\nPreserved disk edit.\n")

	// Run sync pass!
	_, rep2, err := fsSvc.SyncNow(ctx, ws, me.ID, binding.ID)
	if err != nil {
		t.Fatalf("SyncNow after edits/deletes: %v", err)
	}
	if len(rep2.Errors) != 0 {
		t.Fatalf("unexpected sync errors: %+v", rep2.Errors)
	}
	if rep2.Deleted != 3 {
		t.Fatalf("expected 3 deletions (delete-on-disk, rename-me old, delete-in-vesper), got %+v", rep2)
	}

	// Verify 1: delete-on-disk is gone from both Vesper and disk.
	if _, ok := pageExists("DelVault/delete-on-disk"); ok {
		t.Fatal("deleted disk file's Vesper page was not removed")
	}
	if diskExists("delete-on-disk.md") {
		t.Fatal("deleted disk file was resurrected on disk")
	}

	// Verify 2: rename-me is gone and renamed exists.
	if _, ok := pageExists("DelVault/rename-me"); ok {
		t.Fatal("old Vesper page remained after disk rename (zombie duplicate)")
	}
	if diskExists("rename-me.md") {
		t.Fatal("old disk filename was resurrected after rename")
	}
	if _, ok := pageExists("DelVault/renamed"); !ok {
		t.Fatal("renamed disk file was not imported into Vesper")
	}

	// Verify 3: delete-in-vesper is gone from both disk and Vesper.
	if diskExists("delete-in-vesper.md") {
		t.Fatal("deleted Vesper page's disk file was not removed")
	}
	if _, ok := pageExists("DelVault/delete-in-vesper"); ok {
		t.Fatal("deleted Vesper page was re-imported from disk")
	}

	// Verify 4a: Vesper edit survived disk delete and was pushed back to disk.
	gotDisk, err := os.ReadFile(filepath.Join(dir, "disk-del-vesper-edit.md"))
	if err != nil || !strings.Contains(string(gotDisk), "Preserved Vesper edit.") {
		t.Fatalf("expected Vesper edit preserved on disk, err=%v content=%q", err, string(gotDisk))
	}

	// Verify 4b: Disk edit survived Vesper delete and was re-imported to Vesper.
	reimported, ok := pageExists("DelVault/vesper-del-disk-edit")
	if !ok || reimported.CurrentVersionID == nil {
		t.Fatal("expected edited disk file to be re-imported into Vesper")
	}
	ver, err := q.GetArtifactVersion(ctx, store.GetArtifactVersionParams{
		ID: *reimported.CurrentVersionID, ArtifactID: reimported.ID, WorkspaceID: ws, Viewer: &me.ID,
	})
	if err != nil || ver.BodyMd == nil || !strings.Contains(*ver.BodyMd, "Preserved disk edit.") {
		t.Fatalf("expected re-imported Vesper page to have disk edit, err=%v body=%v", err, ver.BodyMd)
	}

	// Run one more sync pass to confirm stability (nothing resurrects, 3 surviving files unchanged).
	view3, rep3, err := fsSvc.SyncNow(ctx, ws, me.ID, binding.ID)
	if err != nil {
		t.Fatalf("stability SyncNow: %v", err)
	}
	if rep3.Pulled != 0 || rep3.Pushed != 0 || rep3.Deleted != 0 || rep3.Unchanged != 3 || view3.FilesSynced != 3 {
		t.Fatalf("expected stable 3 unchanged files, got rep=%+v view=%+v", rep3, view3)
	}
}
