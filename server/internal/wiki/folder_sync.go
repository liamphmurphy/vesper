package wiki

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"log/slog"
	"os"
	"path"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"gopkg.in/yaml.v3"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	SyncDirectionBidirectional = "bidirectional"
	SyncDirectionPullOnly      = "pull_only"
	SyncDirectionPushOnly      = "push_only"

	ConflictPolicyKeepBoth   = "keep_both"
	ConflictPolicyLocalWins  = "local_wins"
	ConflictPolicyVesperWins = "vesper_wins"

	folderSyncMaxFiles    = 2000
	folderSyncPollSeconds = 15
)

// FolderSyncView is the API representation of one mounted local folder sync binding.
type FolderSyncView struct {
	ID              uuid.UUID  `json:"id"`
	LocalPath       string     `json:"local_path"`
	KnowledgePrefix string     `json:"knowledge_prefix"`
	Direction       string     `json:"direction"`
	ConflictPolicy  string     `json:"conflict_policy"`
	Enabled         bool       `json:"enabled"`
	FilesSynced     int        `json:"files_synced"`
	OpenConflicts   int        `json:"open_conflicts"`
	LastSyncedAt    *time.Time `json:"last_synced_at,omitempty"`
	LastError       string     `json:"last_error"`
	CreatedAt       time.Time  `json:"created_at"`
	UpdatedAt       time.Time  `json:"updated_at"`
}

// FolderSyncConflictView is one unresolved or resolved file conflict in the sync queue.
type FolderSyncConflictView struct {
	ID           uuid.UUID  `json:"id"`
	SyncID       uuid.UUID  `json:"sync_id"`
	RelPath      string     `json:"rel_path"`
	ConflictPath string     `json:"conflict_path"`
	PageID       *uuid.UUID `json:"page_id,omitempty"`
	DiskHash     string     `json:"disk_hash"`
	VesperHash   string     `json:"vesper_hash"`
	Status       string     `json:"status"`
	CreatedAt    time.Time  `json:"created_at"`
	ResolvedAt   *time.Time `json:"resolved_at,omitempty"`
}

// FolderSyncCreateInput binds a local directory to a Knowledge subtree.
type FolderSyncCreateInput struct {
	LocalPath       string `json:"local_path"`
	KnowledgePrefix string `json:"knowledge_prefix"`
	Direction       string `json:"direction"`
	ConflictPolicy  string `json:"conflict_policy"`
	Enabled         *bool  `json:"enabled,omitempty"`
}

// FolderSyncUpdateInput modifies an existing folder sync binding.
type FolderSyncUpdateInput struct {
	KnowledgePrefix *string `json:"knowledge_prefix,omitempty"`
	Direction       *string `json:"direction,omitempty"`
	ConflictPolicy  *string `json:"conflict_policy,omitempty"`
	Enabled         *bool   `json:"enabled,omitempty"`
}

// FolderSyncReport summarizes what a single sync pass transferred.
type FolderSyncReport struct {
	SyncID    uuid.UUID `json:"sync_id"`
	Pulled    int       `json:"pulled"`
	Pushed    int       `json:"pushed"`
	Deleted   int       `json:"deleted,omitempty"`
	Conflicts int       `json:"conflicts"`
	Unchanged int       `json:"unchanged"`
	Skipped   int       `json:"skipped"`
	Total     int       `json:"total"`
	Errors    []string  `json:"errors,omitempty"`
}

// FolderSyncService manages live two-way synchronization between local Markdown
// folders (Obsidian vaults, git docs/ trees) and Knowledge subtrees.
type FolderSyncService struct {
	Wiki *Service
	Log  *slog.Logger

	mu       sync.Mutex
	inFlight map[uuid.UUID]*sync.Mutex
}

// NewFolderSyncService builds a live folder sync engine backed by wikiSvc.
func NewFolderSyncService(wikiSvc *Service, log *slog.Logger) *FolderSyncService {
	if log == nil {
		log = slog.Default()
	}
	return &FolderSyncService{
		Wiki:     wikiSvc,
		Log:      log,
		inFlight: map[uuid.UUID]*sync.Mutex{},
	}
}

func (s *FolderSyncService) lockSync(id uuid.UUID) func() {
	s.mu.Lock()
	m := s.inFlight[id]
	if m == nil {
		m = &sync.Mutex{}
		s.inFlight[id] = m
	}
	s.mu.Unlock()
	m.Lock()
	return m.Unlock
}

func (s *FolderSyncService) queries() *store.Queries {
	return store.New(s.Wiki.Pool)
}

// RunLoop periodically synchronizes all enabled folder bindings in the background.
// Instant updates also arrive via POST /api/v1/knowledge/folder-syncs/{id}/sync
// (driven by the macOS app's FSEvents watcher or manual "Sync now").
func (s *FolderSyncService) RunLoop(ctx context.Context) {
	if s == nil || s.Wiki == nil || s.Wiki.Pool == nil {
		return
	}
	select {
	case <-ctx.Done():
		return
	case <-time.After(5 * time.Second):
	}
	ticker := time.NewTicker(folderSyncPollSeconds * time.Second)
	defer ticker.Stop()
	for {
		if err := s.SyncAllEnabled(ctx); err != nil && ctx.Err() == nil {
			s.Log.Debug("folder sync pass error", "err", err)
		}
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
		}
	}
}

// SyncAllEnabled runs one sync pass across every enabled binding.
func (s *FolderSyncService) SyncAllEnabled(ctx context.Context) error {
	rows, err := s.queries().ListEnabledKnowledgeFolderSyncs(ctx)
	if err != nil {
		return err
	}
	var errs []error
	for _, b := range rows {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		if _, _, err := s.syncBinding(ctx, b); err != nil {
			errs = append(errs, err)
		}
	}
	return errors.Join(errs...)
}

// ListSyncs lists a user's folder sync bindings with open conflict counts.
func (s *FolderSyncService) ListSyncs(ctx context.Context, ws, userID uuid.UUID) ([]FolderSyncView, error) {
	q := s.queries()
	rows, err := q.ListKnowledgeFolderSyncs(ctx, store.ListKnowledgeFolderSyncsParams{
		WorkspaceID: ws,
		UserID:      userID,
	})
	if err != nil {
		return nil, err
	}
	out := make([]FolderSyncView, 0, len(rows))
	for _, r := range rows {
		n, _ := q.CountOpenFolderSyncConflicts(ctx, r.ID)
		out = append(out, toFolderSyncView(r, int(n)))
	}
	return out, nil
}

// CreateSync validates a local directory and creates a live two-way sync binding.
func (s *FolderSyncService) CreateSync(ctx context.Context, ws, userID uuid.UUID, in FolderSyncCreateInput) (FolderSyncView, error) {
	localPath, err := cleanLocalSyncDir(in.LocalPath)
	if err != nil {
		return FolderSyncView{}, err
	}
	prefix := cleanKnowledgePrefix(in.KnowledgePrefix)
	dir, err := validateSyncDirection(in.Direction)
	if err != nil {
		return FolderSyncView{}, err
	}
	policy, err := validateConflictPolicy(in.ConflictPolicy)
	if err != nil {
		return FolderSyncView{}, err
	}
	enabled := true
	if in.Enabled != nil {
		enabled = *in.Enabled
	}
	row, err := s.queries().CreateKnowledgeFolderSync(ctx, store.CreateKnowledgeFolderSyncParams{
		WorkspaceID:     ws,
		UserID:          userID,
		LocalPath:       localPath,
		KnowledgePrefix: prefix,
		Direction:       dir,
		ConflictPolicy:  policy,
		Enabled:         enabled,
	})
	if err != nil {
		if strings.Contains(err.Error(), "duplicate key") {
			return FolderSyncView{}, apperr.Conflict("this local folder is already synced")
		}
		return FolderSyncView{}, err
	}
	return toFolderSyncView(row, 0), nil
}

// UpdateSync updates prefix, direction, conflict policy, or enabled state.
func (s *FolderSyncService) UpdateSync(ctx context.Context, ws, userID, id uuid.UUID, in FolderSyncUpdateInput) (FolderSyncView, error) {
	q := s.queries()
	cur, err := q.GetKnowledgeFolderSync(ctx, store.GetKnowledgeFolderSyncParams{ID: id, WorkspaceID: ws, UserID: userID})
	if errors.Is(err, pgx.ErrNoRows) {
		return FolderSyncView{}, apperr.ErrNotFound
	}
	if err != nil {
		return FolderSyncView{}, err
	}
	prefix := cur.KnowledgePrefix
	if in.KnowledgePrefix != nil {
		prefix = cleanKnowledgePrefix(*in.KnowledgePrefix)
	}
	dir := cur.Direction
	if in.Direction != nil {
		if dir, err = validateSyncDirection(*in.Direction); err != nil {
			return FolderSyncView{}, err
		}
	}
	policy := cur.ConflictPolicy
	if in.ConflictPolicy != nil {
		if policy, err = validateConflictPolicy(*in.ConflictPolicy); err != nil {
			return FolderSyncView{}, err
		}
	}
	enabled := cur.Enabled
	if in.Enabled != nil {
		enabled = *in.Enabled
	}
	row, err := q.UpdateKnowledgeFolderSync(ctx, store.UpdateKnowledgeFolderSyncParams{
		ID:              id,
		WorkspaceID:     ws,
		UserID:          userID,
		KnowledgePrefix: prefix,
		Direction:       dir,
		ConflictPolicy:  policy,
		Enabled:         enabled,
	})
	if err != nil {
		return FolderSyncView{}, err
	}
	n, _ := q.CountOpenFolderSyncConflicts(ctx, row.ID)
	return toFolderSyncView(row, int(n)), nil
}

// DeleteSync unlinks a local folder without deleting local files or Knowledge pages.
func (s *FolderSyncService) DeleteSync(ctx context.Context, ws, userID, id uuid.UUID) error {
	n, err := s.queries().DeleteKnowledgeFolderSync(ctx, store.DeleteKnowledgeFolderSyncParams{
		ID: id, WorkspaceID: ws, UserID: userID,
	})
	if err != nil {
		return err
	}
	if n == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// SyncNow runs an immediate sync pass for one binding owned by userID.
func (s *FolderSyncService) SyncNow(ctx context.Context, ws, userID, id uuid.UUID) (FolderSyncView, FolderSyncReport, error) {
	q := s.queries()
	b, err := q.GetKnowledgeFolderSync(ctx, store.GetKnowledgeFolderSyncParams{ID: id, WorkspaceID: ws, UserID: userID})
	if errors.Is(err, pgx.ErrNoRows) {
		return FolderSyncView{}, FolderSyncReport{}, apperr.ErrNotFound
	}
	if err != nil {
		return FolderSyncView{}, FolderSyncReport{}, err
	}
	return s.syncBinding(ctx, b)
}

// ListConflicts lists open or historical conflicts for one sync binding.
func (s *FolderSyncService) ListConflicts(ctx context.Context, ws, userID, syncID uuid.UUID, status string) ([]FolderSyncConflictView, error) {
	q := s.queries()
	if _, err := q.GetKnowledgeFolderSync(ctx, store.GetKnowledgeFolderSyncParams{ID: syncID, WorkspaceID: ws, UserID: userID}); errors.Is(err, pgx.ErrNoRows) {
		return nil, apperr.ErrNotFound
	} else if err != nil {
		return nil, err
	}
	rows, err := q.ListKnowledgeFolderSyncConflicts(ctx, store.ListKnowledgeFolderSyncConflictsParams{
		SyncID:      syncID,
		WorkspaceID: ws,
		UserID:      userID,
		Column4:     strings.TrimSpace(status),
	})
	if err != nil {
		return nil, err
	}
	out := make([]FolderSyncConflictView, 0, len(rows))
	for _, r := range rows {
		out = append(out, toConflictView(r))
	}
	return out, nil
}

// ResolveConflict resolves an open conflict by keeping local disk contents, keeping
// Vesper's page contents, or dismissing the conflict marker.
func (s *FolderSyncService) ResolveConflict(ctx context.Context, ws, userID, conflictID uuid.UUID, resolution string) (FolderSyncConflictView, error) {
	q := s.queries()
	c, err := q.GetKnowledgeFolderSyncConflict(ctx, store.GetKnowledgeFolderSyncConflictParams{
		ID: conflictID, WorkspaceID: ws, UserID: userID,
	})
	if errors.Is(err, pgx.ErrNoRows) {
		return FolderSyncConflictView{}, apperr.ErrNotFound
	}
	if err != nil {
		return FolderSyncConflictView{}, err
	}
	if c.Status != "open" {
		return FolderSyncConflictView{}, apperr.Conflict("this conflict is already %s", c.Status)
	}
	b, err := q.GetKnowledgeFolderSync(ctx, store.GetKnowledgeFolderSyncParams{ID: c.SyncID, WorkspaceID: ws, UserID: userID})
	if err != nil {
		return FolderSyncConflictView{}, err
	}
	unlock := s.lockSync(b.ID)
	defer unlock()

	pagePath := relPathToKnowledgePath(b.KnowledgePrefix, c.RelPath)

	openSyncRoot := func() (*os.Root, error) {
		realLocalPath, err := cleanLocalSyncDir(b.LocalPath)
		if err != nil {
			return nil, err
		}
		root, err := os.OpenRoot(realLocalPath)
		if err != nil {
			return nil, apperr.Invalid("resolution", "couldn't open local folder: %v", err)
		}
		return root, nil
	}

	var nextStatus string
	switch strings.TrimSpace(resolution) {
	case "use_local":
		root, rerr := openSyncRoot()
		if rerr != nil {
			return FolderSyncConflictView{}, rerr
		}
		defer root.Close()
		raw, info, rerr := readRegularFileInRoot(root, c.RelPath, artifacts.MaxMarkdownBytes)
		if rerr != nil {
			return FolderSyncConflictView{}, apperr.Invalid("resolution", "couldn't read local file: %v", rerr)
		}
		pageID, hash, perr := s.importDiskMarkdown(ctx, b.WorkspaceID, b.UserID, pagePath, string(raw))
		if perr != nil {
			return FolderSyncConflictView{}, perr
		}
		var mtime *time.Time
		if info != nil {
			mt := info.ModTime().UTC()
			mtime = &mt
		}
		if _, uerr := q.UpsertKnowledgeFolderSyncFile(ctx, store.UpsertKnowledgeFolderSyncFileParams{
			SyncID:         b.ID,
			RelPath:        c.RelPath,
			PageID:         &pageID,
			LastDiskHash:   hashBytes(raw),
			LastVesperHash: hash,
			LastDiskMtime:  mtime,
		}); uerr != nil {
			return FolderSyncConflictView{}, uerr
		}
		nextStatus = "resolved_local"
	case "use_vesper":
		root, rerr := openSyncRoot()
		if rerr != nil {
			return FolderSyncConflictView{}, rerr
		}
		defer root.Close()
		pctx := pageview.Person(ctx, b.UserID)
		note, nerr := q.GetNoteByPath(pctx, store.GetNoteByPathParams{WorkspaceID: b.WorkspaceID, Path: pagePath, Viewer: &b.UserID})
		if nerr != nil || note.CurrentVersionID == nil {
			return FolderSyncConflictView{}, apperr.Invalid("resolution", "Vesper page %q wasn't found", pagePath)
		}
		ver, verr := q.GetArtifactVersion(pctx, store.GetArtifactVersionParams{ID: *note.CurrentVersionID, ArtifactID: note.ID, WorkspaceID: b.WorkspaceID, Viewer: &b.UserID})
		if verr != nil || ver.BodyMd == nil {
			return FolderSyncConflictView{}, apperr.Invalid("resolution", "couldn't read Vesper page version")
		}
		rendered := renderNoteForDisk(note.Title, *ver.BodyMd, ver.Properties)
		if werr := writeFileAtomicInRoot(root, c.RelPath, []byte(rendered)); werr != nil {
			return FolderSyncConflictView{}, apperr.Invalid("resolution", "couldn't write local file: %v", werr)
		}
		info, _ := root.Lstat(filepath.FromSlash(c.RelPath))
		var mtime *time.Time
		if info != nil {
			mt := info.ModTime().UTC()
			mtime = &mt
		}
		h := hashString(rendered)
		if _, uerr := q.UpsertKnowledgeFolderSyncFile(ctx, store.UpsertKnowledgeFolderSyncFileParams{
			SyncID:         b.ID,
			RelPath:        c.RelPath,
			PageID:         &note.ID,
			LastDiskHash:   h,
			LastVesperHash: h,
			LastDiskMtime:  mtime,
		}); uerr != nil {
			return FolderSyncConflictView{}, uerr
		}
		nextStatus = "resolved_vesper"
	case "dismiss":
		nextStatus = "dismissed"
	default:
		return FolderSyncConflictView{}, apperr.Invalid("resolution", "must be use_local, use_vesper, or dismiss")
	}

	resolved, err := q.ResolveKnowledgeFolderSyncConflict(ctx, store.ResolveKnowledgeFolderSyncConflictParams{
		ID: c.ID, WorkspaceID: ws, UserID: userID, Status: nextStatus,
	})
	if err != nil {
		return FolderSyncConflictView{}, err
	}
	return toConflictView(resolved), nil
}

func (s *FolderSyncService) syncBinding(ctx context.Context, b store.KnowledgeFolderSync) (FolderSyncView, FolderSyncReport, error) {
	unlock := s.lockSync(b.ID)
	defer unlock()

	q := s.queries()
	report := FolderSyncReport{SyncID: b.ID}

	realLocalPath, err := cleanLocalSyncDir(b.LocalPath)
	if err != nil {
		updated, _ := q.RecordKnowledgeFolderSyncStatus(ctx, store.RecordKnowledgeFolderSyncStatusParams{
			ID: b.ID, FilesSynced: b.FilesSynced, LastError: err.Error(),
		})
		n, _ := q.CountOpenFolderSyncConflicts(ctx, b.ID)
		return toFolderSyncView(updated, int(n)), report, err
	}
	root, err := os.OpenRoot(realLocalPath)
	if err != nil {
		updated, _ := q.RecordKnowledgeFolderSyncStatus(ctx, store.RecordKnowledgeFolderSyncStatusParams{
			ID: b.ID, FilesSynced: b.FilesSynced, LastError: err.Error(),
		})
		n, _ := q.CountOpenFolderSyncConflicts(ctx, b.ID)
		return toFolderSyncView(updated, int(n)), report, err
	}
	defer root.Close()

	// 1. Scan local Markdown files safely within the confined os.Root, never following symlinks.
	type diskEntry struct {
		relPath string
		raw     []byte
		hash    string
		mtime   time.Time
	}
	diskFiles := map[string]diskEntry{}
	walkErr := fs.WalkDir(root.FS(), ".", func(rel string, d fs.DirEntry, werr error) error {
		if werr != nil {
			return nil
		}
		if rel == "." {
			return nil
		}
		// Never follow file or directory symlinks when scanning, reading, or writing.
		if d.Type()&os.ModeSymlink != 0 {
			report.Skipped++
			return nil
		}
		name := d.Name()
		if strings.HasPrefix(name, ".") || name == "node_modules" || name == "__MACOSX" {
			if d.IsDir() {
				return fs.SkipDir
			}
			return nil
		}
		if d.IsDir() {
			return nil
		}
		if !d.Type().IsRegular() {
			report.Skipped++
			return nil
		}
		// Skip conflict artifacts generated by Vesper itself.
		if strings.Contains(name, ".vesper-conflict-") || !strings.EqualFold(filepath.Ext(name), ".md") {
			return nil
		}
		if len(diskFiles) >= folderSyncMaxFiles {
			report.Skipped++
			return nil
		}
		raw, info, rerr := readRegularFileInRoot(root, rel, artifacts.MaxMarkdownBytes)
		if rerr != nil {
			if errors.Is(rerr, errFolderSyncFileTooLarge) || errors.Is(rerr, errFolderSyncSymlink) {
				report.Skipped++
				return nil
			}
			report.Errors = append(report.Errors, fmt.Sprintf("%s: %v", name, rerr))
			return nil
		}
		diskFiles[rel] = diskEntry{
			relPath: rel,
			raw:     raw,
			hash:    hashBytes(raw),
			mtime:   info.ModTime().UTC(),
		}
		return nil
	})
	if walkErr != nil {
		updated, _ := q.RecordKnowledgeFolderSyncStatus(ctx, store.RecordKnowledgeFolderSyncStatusParams{
			ID: b.ID, FilesSynced: b.FilesSynced, LastError: walkErr.Error(),
		})
		n, _ := q.CountOpenFolderSyncConflicts(ctx, b.ID)
		return toFolderSyncView(updated, int(n)), report, walkErr
	}

	// 2. Load current Vesper pages under knowledge_prefix.
	type vesperEntry struct {
		relPath  string
		pagePath string
		pageID   uuid.UUID
		rendered string
		hash     string
	}
	vesperFiles := map[string]vesperEntry{}
	pctx := pageview.Person(ctx, b.UserID)
	notes, err := q.ExportNotes(pctx, store.ExportNotesParams{WorkspaceID: b.WorkspaceID, Viewer: &b.UserID})
	if err != nil {
		return FolderSyncView{}, report, err
	}
	for _, n := range notes {
		if n.Path == nil || n.BodyMd == nil {
			continue
		}
		rel, ok := knowledgePathToRelPath(b.KnowledgePrefix, *n.Path)
		if !ok {
			continue
		}
		rendered := renderNoteForDisk(n.Title, *n.BodyMd, n.Properties)
		vesperFiles[rel] = vesperEntry{
			relPath:  rel,
			pagePath: *n.Path,
			pageID:   n.ID,
			rendered: rendered,
			hash:     hashString(rendered),
		}
	}

	// 3. Load watermarks & open conflicts.
	wmRows, err := q.ListKnowledgeFolderSyncFiles(ctx, b.ID)
	if err != nil {
		return FolderSyncView{}, report, err
	}
	wmByRel := make(map[string]store.KnowledgeFolderSyncFile, len(wmRows))
	for _, w := range wmRows {
		wmByRel[w.RelPath] = w
	}

	// Collect union of all relative paths in sorted order for determinism.
	allRelsMap := map[string]bool{}
	for rel := range diskFiles {
		allRelsMap[rel] = true
	}
	for rel := range vesperFiles {
		allRelsMap[rel] = true
	}
	allRels := make([]string, 0, len(allRelsMap))
	for rel := range allRelsMap {
		allRels = append(allRels, rel)
	}
	slices.Sort(allRels)

	canPull := b.Direction == SyncDirectionBidirectional || b.Direction == SyncDirectionPullOnly
	canPush := b.Direction == SyncDirectionBidirectional || b.Direction == SyncDirectionPushOnly

	for _, rel := range allRels {
		d, hasDisk := diskFiles[rel]
		v, hasVesper := vesperFiles[rel]
		wm, hasWM := wmByRel[rel]
		pagePath := relPathToKnowledgePath(b.KnowledgePrefix, rel)

		switch {
		case hasDisk && !hasVesper:
			if hasWM && d.hash == wm.LastDiskHash {
				// Page was deleted or moved in Vesper while the disk file remained unchanged.
				if !canPush {
					report.Unchanged++
					continue
				}
				if rerr := removeRegularFileInRoot(root, rel); rerr != nil {
					report.Errors = append(report.Errors, fmt.Sprintf("delete disk %s: %v", rel, rerr))
					continue
				}
				if derr := q.DeleteKnowledgeFolderSyncFile(ctx, store.DeleteKnowledgeFolderSyncFileParams{
					SyncID: b.ID, RelPath: rel,
				}); derr != nil {
					report.Errors = append(report.Errors, fmt.Sprintf("watermark delete %s: %v", rel, derr))
				}
				report.Deleted++
				continue
			}
			if !canPull {
				report.Unchanged++
				continue
			}
			if strings.TrimSpace(string(d.raw)) == "" {
				report.Skipped++
				continue
			}
			pageID, vHash, perr := s.importDiskMarkdown(ctx, b.WorkspaceID, b.UserID, pagePath, string(d.raw))
			if perr != nil {
				report.Errors = append(report.Errors, fmt.Sprintf("pull %s: %v", rel, perr))
				continue
			}
			mt := d.mtime
			if _, werr := q.UpsertKnowledgeFolderSyncFile(ctx, store.UpsertKnowledgeFolderSyncFileParams{
				SyncID: b.ID, RelPath: rel, PageID: &pageID,
				LastDiskHash: d.hash, LastVesperHash: vHash, LastDiskMtime: &mt,
			}); werr != nil {
				report.Errors = append(report.Errors, fmt.Sprintf("watermark %s: %v", rel, werr))
			}
			report.Pulled++

		case !hasDisk && hasVesper:
			if hasWM && v.hash == wm.LastVesperHash {
				// File was deleted or renamed on disk while the Vesper page remained unchanged.
				if !canPull {
					report.Unchanged++
					continue
				}
				if derr := s.Wiki.DeletePageAsUser(ctx, b.WorkspaceID, b.UserID, v.pageID); derr != nil && !errors.Is(derr, apperr.ErrNotFound) {
					report.Errors = append(report.Errors, fmt.Sprintf("delete vesper %s: %v", rel, derr))
					continue
				}
				if derr := q.DeleteKnowledgeFolderSyncFile(ctx, store.DeleteKnowledgeFolderSyncFileParams{
					SyncID: b.ID, RelPath: rel,
				}); derr != nil {
					report.Errors = append(report.Errors, fmt.Sprintf("watermark delete %s: %v", rel, derr))
				}
				report.Deleted++
				continue
			}
			if !canPush {
				report.Unchanged++
				continue
			}
			if werr := writeFileAtomicInRoot(root, rel, []byte(v.rendered)); werr != nil {
				report.Errors = append(report.Errors, fmt.Sprintf("push %s: %v", rel, werr))
				continue
			}
			now := time.Now().UTC()
			if _, werr := q.UpsertKnowledgeFolderSyncFile(ctx, store.UpsertKnowledgeFolderSyncFileParams{
				SyncID: b.ID, RelPath: rel, PageID: &v.pageID,
				LastDiskHash: v.hash, LastVesperHash: v.hash, LastDiskMtime: &now,
			}); werr != nil {
				report.Errors = append(report.Errors, fmt.Sprintf("watermark %s: %v", rel, werr))
			}
			report.Pushed++

		case hasDisk && hasVesper:
			diskChanged := !hasWM || d.hash != wm.LastDiskHash
			vesperChanged := !hasWM || v.hash != wm.LastVesperHash

			// Identical rendered content (even without watermark) => converge cleanly.
			if d.hash == v.hash || normalizeBodyEqual(string(d.raw), v.rendered) {
				if !hasWM || wm.LastDiskHash != d.hash || wm.LastVesperHash != v.hash {
					mt := d.mtime
					if _, werr := q.UpsertKnowledgeFolderSyncFile(ctx, store.UpsertKnowledgeFolderSyncFileParams{
						SyncID: b.ID, RelPath: rel, PageID: &v.pageID,
						LastDiskHash: d.hash, LastVesperHash: v.hash, LastDiskMtime: &mt,
					}); werr != nil {
						report.Errors = append(report.Errors, fmt.Sprintf("watermark %s: %v", rel, werr))
					}
				}
				report.Unchanged++
				continue
			}

			switch {
			case diskChanged && !vesperChanged:
				if !canPull {
					report.Unchanged++
					continue
				}
				pageID, vHash, perr := s.importDiskMarkdown(ctx, b.WorkspaceID, b.UserID, pagePath, string(d.raw))
				if perr != nil {
					report.Errors = append(report.Errors, fmt.Sprintf("pull %s: %v", rel, perr))
					continue
				}
				mt := d.mtime
				if _, werr := q.UpsertKnowledgeFolderSyncFile(ctx, store.UpsertKnowledgeFolderSyncFileParams{
					SyncID: b.ID, RelPath: rel, PageID: &pageID,
					LastDiskHash: d.hash, LastVesperHash: vHash, LastDiskMtime: &mt,
				}); werr != nil {
					report.Errors = append(report.Errors, fmt.Sprintf("watermark %s: %v", rel, werr))
				}
				report.Pulled++

			case !diskChanged && vesperChanged:
				if !canPush {
					report.Unchanged++
					continue
				}
				if werr := writeFileAtomicInRoot(root, rel, []byte(v.rendered)); werr != nil {
					report.Errors = append(report.Errors, fmt.Sprintf("push %s: %v", rel, werr))
					continue
				}
				now := time.Now().UTC()
				if _, werr := q.UpsertKnowledgeFolderSyncFile(ctx, store.UpsertKnowledgeFolderSyncFileParams{
					SyncID: b.ID, RelPath: rel, PageID: &v.pageID,
					LastDiskHash: v.hash, LastVesperHash: v.hash, LastDiskMtime: &now,
				}); werr != nil {
					report.Errors = append(report.Errors, fmt.Sprintf("watermark %s: %v", rel, werr))
				}
				report.Pushed++

			default:
				// Both disk and Vesper changed independently since last watermark!
				switch b.ConflictPolicy {
				case ConflictPolicyLocalWins:
					if canPull {
						pageID, vHash, perr := s.importDiskMarkdown(ctx, b.WorkspaceID, b.UserID, pagePath, string(d.raw))
						if perr != nil {
							report.Errors = append(report.Errors, fmt.Sprintf("conflict local_wins %s: %v", rel, perr))
							continue
						}
						mt := d.mtime
						if _, werr := q.UpsertKnowledgeFolderSyncFile(ctx, store.UpsertKnowledgeFolderSyncFileParams{
							SyncID: b.ID, RelPath: rel, PageID: &pageID,
							LastDiskHash: d.hash, LastVesperHash: vHash, LastDiskMtime: &mt,
						}); werr != nil {
							report.Errors = append(report.Errors, fmt.Sprintf("watermark %s: %v", rel, werr))
						}
						report.Pulled++
					}
				case ConflictPolicyVesperWins:
					if canPush {
						if werr := writeFileAtomicInRoot(root, rel, []byte(v.rendered)); werr != nil {
							report.Errors = append(report.Errors, fmt.Sprintf("conflict vesper_wins %s: %v", rel, werr))
							continue
						}
						now := time.Now().UTC()
						if _, werr := q.UpsertKnowledgeFolderSyncFile(ctx, store.UpsertKnowledgeFolderSyncFileParams{
							SyncID: b.ID, RelPath: rel, PageID: &v.pageID,
							LastDiskHash: v.hash, LastVesperHash: v.hash, LastDiskMtime: &now,
						}); werr != nil {
							report.Errors = append(report.Errors, fmt.Sprintf("watermark %s: %v", rel, werr))
						}
						report.Pushed++
					}
				default:
					// keep_both: preserve Vesper's version alongside local file & enqueue conflict.
					conflictRel := makeConflictRelPath(rel, time.Now().UTC())
					if werr := writeFileAtomicInRoot(root, conflictRel, []byte(v.rendered)); werr != nil {
						report.Errors = append(report.Errors, fmt.Sprintf("conflict backup %s: %v", rel, werr))
					}
					pid := v.pageID
					if _, cerr := q.CreateKnowledgeFolderSyncConflict(ctx, store.CreateKnowledgeFolderSyncConflictParams{
						SyncID:       b.ID,
						WorkspaceID:  b.WorkspaceID,
						UserID:       b.UserID,
						RelPath:      rel,
						ConflictPath: conflictRel,
						PageID:       &pid,
						DiskHash:     d.hash,
						VesperHash:   v.hash,
					}); cerr != nil {
						report.Errors = append(report.Errors, fmt.Sprintf("conflict record %s: %v", rel, cerr))
					}
					// Advance watermarks so the same conflict isn't re-created every 15s while open.
					mt := d.mtime
					if _, werr := q.UpsertKnowledgeFolderSyncFile(ctx, store.UpsertKnowledgeFolderSyncFileParams{
						SyncID: b.ID, RelPath: rel, PageID: &pid,
						LastDiskHash: d.hash, LastVesperHash: v.hash, LastDiskMtime: &mt,
					}); werr != nil {
						report.Errors = append(report.Errors, fmt.Sprintf("watermark %s: %v", rel, werr))
					}
					report.Conflicts++
				}
			}
		}
	}

	// Clean up stale watermarks whose file is now absent from both disk and Vesper.
	for rel := range wmByRel {
		if _, hasDisk := diskFiles[rel]; !hasDisk {
			if _, hasVesper := vesperFiles[rel]; !hasVesper {
				if derr := q.DeleteKnowledgeFolderSyncFile(ctx, store.DeleteKnowledgeFolderSyncFileParams{
					SyncID: b.ID, RelPath: rel,
				}); derr != nil {
					report.Errors = append(report.Errors, fmt.Sprintf("watermark cleanup %s: %v", rel, derr))
				}
			}
		}
	}

	report.Total = len(allRels)
	lastErr := ""
	if len(report.Errors) > 0 {
		lastErr = strings.Join(report.Errors[:min(3, len(report.Errors))], "; ")
	}
	filesSynced := max(0, report.Total-report.Deleted)
	updated, err := q.RecordKnowledgeFolderSyncStatus(ctx, store.RecordKnowledgeFolderSyncStatusParams{
		ID:          b.ID,
		FilesSynced: int32(filesSynced),
		LastError:   lastErr,
	})
	if err != nil {
		return FolderSyncView{}, report, err
	}
	openConflicts, _ := q.CountOpenFolderSyncConflicts(ctx, b.ID)
	return toFolderSyncView(updated, int(openConflicts)), report, nil
}

func (s *FolderSyncService) importDiskMarkdown(ctx context.Context, ws, userID uuid.UUID, pagePath, raw string) (uuid.UUID, string, error) {
	body, props, err := splitFrontmatter(raw)
	if err != nil {
		// Fall back to treating malformed frontmatter as literal markdown body so we never drop edits.
		body = strings.TrimPrefix(strings.ReplaceAll(raw, "\r\n", "\n"), "\ufeff")
		props = artifacts.Properties{}
	}
	title, _ := props["title"].(string)
	var displayTitle *string
	if strings.TrimSpace(title) != "" {
		t := strings.TrimSpace(title)
		displayTitle = &t
	}
	for k := range props {
		if reservedFrontmatter(k) {
			delete(props, k)
		}
	}
	if strings.TrimSpace(body) == "" {
		body = "\n"
	}
	res, err := s.Wiki.SaveAsUser(ctx, ws, userID, Save{
		Path:       pagePath,
		Body:       body,
		Title:      displayTitle,
		Properties: props,
		Note:       "Synced from local folder",
	})
	if err != nil {
		return uuid.Nil, "", err
	}
	rendered := renderNoteForDisk(res.Note.Title, body, res.Version.Properties)
	return res.Note.ID, hashString(rendered), nil
}

func renderNoteForDisk(title, body string, rawProps []byte) string {
	props := artifacts.DecodeProperties(rawProps)
	cleaned := map[string]any{}
	for k, v := range props {
		if reservedFrontmatter(k) || k == "vesper_unindexed_aliases" {
			continue
		}
		cleaned[k] = v
	}
	body = strings.ReplaceAll(body, "\r\n", "\n")
	if len(cleaned) == 0 {
		if !strings.HasSuffix(body, "\n") {
			body += "\n"
		}
		return body
	}
	var b strings.Builder
	b.WriteString("---\n")
	if title != "" {
		cleaned["title"] = title
	}
	if yamlBytes, err := yaml.Marshal(cleaned); err == nil {
		b.Write(yamlBytes)
	}
	b.WriteString("---\n\n")
	b.WriteString(strings.TrimLeft(body, "\n"))
	if !strings.HasSuffix(body, "\n") {
		b.WriteByte('\n')
	}
	return b.String()
}

func normalizeBodyEqual(diskRaw, vesperRendered string) bool {
	db, _, err1 := splitFrontmatter(diskRaw)
	vb, _, err2 := splitFrontmatter(vesperRendered)
	if err1 != nil || err2 != nil {
		return strings.TrimSpace(strings.ReplaceAll(diskRaw, "\r\n", "\n")) == strings.TrimSpace(strings.ReplaceAll(vesperRendered, "\r\n", "\n"))
	}
	return strings.TrimSpace(db) == strings.TrimSpace(vb)
}

var (
	errFolderSyncFileTooLarge = errors.New("file exceeds markdown size limit")
	errFolderSyncSymlink      = errors.New("symbolic links are not allowed in synced folders")
)

func cleanRelPathInRoot(relSlash string) (string, error) {
	if relSlash == "" || relSlash == "." || strings.Contains(relSlash, "\\") || !fs.ValidPath(relSlash) {
		return "", fmt.Errorf("invalid relative path %q", relSlash)
	}
	return relSlash, nil
}

func rejectSymlinkComponents(root *os.Root, relSlash string) error {
	parts := strings.Split(relSlash, "/")
	for i := range parts {
		cur := strings.Join(parts[:i+1], "/")
		info, err := root.Lstat(filepath.FromSlash(cur))
		if err != nil {
			return err
		}
		if info.Mode()&os.ModeSymlink != 0 {
			return fmt.Errorf("%w: %q", errFolderSyncSymlink, cur)
		}
	}
	return nil
}

func readRegularFileInRoot(root *os.Root, relSlash string, maxBytes int64) ([]byte, fs.FileInfo, error) {
	relSlash, err := cleanRelPathInRoot(relSlash)
	if err != nil {
		return nil, nil, err
	}
	if err := rejectSymlinkComponents(root, relSlash); err != nil {
		return nil, nil, err
	}
	f, err := root.Open(filepath.FromSlash(relSlash))
	if err != nil {
		return nil, nil, err
	}
	defer f.Close()
	info, err := f.Stat()
	if err != nil {
		return nil, nil, err
	}
	if !info.Mode().IsRegular() {
		return nil, nil, fmt.Errorf("not a regular file: %q", relSlash)
	}
	if info.Size() > maxBytes {
		return nil, nil, errFolderSyncFileTooLarge
	}
	raw, err := io.ReadAll(io.LimitReader(f, maxBytes+1))
	if err != nil {
		return nil, nil, err
	}
	if int64(len(raw)) > maxBytes {
		return nil, nil, errFolderSyncFileTooLarge
	}
	return raw, info, nil
}

func removeRegularFileInRoot(root *os.Root, relSlash string) error {
	relSlash, err := cleanRelPathInRoot(relSlash)
	if err != nil {
		return err
	}
	if err := rejectSymlinkComponents(root, relSlash); err != nil {
		if errors.Is(err, os.ErrNotExist) {
			return nil
		}
		return err
	}
	dstOS := filepath.FromSlash(relSlash)
	info, err := root.Lstat(dstOS)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	if info.Mode()&os.ModeSymlink != 0 {
		return fmt.Errorf("%w: %q", errFolderSyncSymlink, relSlash)
	}
	if !info.Mode().IsRegular() {
		return fmt.Errorf("target %q is not a regular file", relSlash)
	}
	if err := root.Remove(dstOS); err != nil && !errors.Is(err, os.ErrNotExist) {
		return err
	}
	return nil
}

func writeFileAtomicInRoot(root *os.Root, relSlash string, data []byte) error {
	relSlash, err := cleanRelPathInRoot(relSlash)
	if err != nil {
		return err
	}
	dirSlash := path.Dir(relSlash)
	if dirSlash != "." {
		parts := strings.Split(dirSlash, "/")
		for i := range parts {
			cur := strings.Join(parts[:i+1], "/")
			curOS := filepath.FromSlash(cur)
			info, err := root.Lstat(curOS)
			if errors.Is(err, os.ErrNotExist) {
				if mkErr := root.Mkdir(curOS, 0o755); mkErr != nil {
					return mkErr
				}
				continue
			}
			if err != nil {
				return err
			}
			if info.Mode()&os.ModeSymlink != 0 {
				return fmt.Errorf("%w: directory %q", errFolderSyncSymlink, cur)
			}
			if !info.IsDir() {
				return fmt.Errorf("parent path %q is not a directory", cur)
			}
		}
	}
	dstOS := filepath.FromSlash(relSlash)
	if info, err := root.Lstat(dstOS); err == nil {
		if info.Mode()&os.ModeSymlink != 0 {
			return fmt.Errorf("%w: %q", errFolderSyncSymlink, relSlash)
		}
		if !info.Mode().IsRegular() {
			return fmt.Errorf("target %q is not a regular file", relSlash)
		}
	} else if !errors.Is(err, os.ErrNotExist) {
		return err
	}
	tmpName := ".vesper-sync-" + uuid.NewString()
	tmpSlash := tmpName
	if dirSlash != "." {
		tmpSlash = dirSlash + "/" + tmpName
	}
	tmpOS := filepath.FromSlash(tmpSlash)
	tmp, err := root.OpenFile(tmpOS, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o644)
	if err != nil {
		return err
	}
	if _, err := tmp.Write(data); err != nil {
		_ = tmp.Close()
		_ = root.Remove(tmpOS)
		return err
	}
	if err := tmp.Close(); err != nil {
		_ = root.Remove(tmpOS)
		return err
	}
	if info, err := root.Lstat(dstOS); err == nil && info.Mode()&os.ModeSymlink != 0 {
		_ = root.Remove(tmpOS)
		return fmt.Errorf("%w: %q", errFolderSyncSymlink, relSlash)
	}
	if err := root.Rename(tmpOS, dstOS); err != nil {
		_ = root.Remove(tmpOS)
		return err
	}
	return nil
}

func checkForbiddenLocalSyncDir(p string) error {
	forbidden := []string{
		"/", "/System", "/usr", "/etc", "/bin", "/sbin",
		"/Library", "/var", "/private", "/private/etc", "/private/var",
		"/proc", "/sys", "/dev", "/root", "/Users", "/home",
	}
	if slices.Contains(forbidden, p) {
		return apperr.Invalid("local_path", "cannot sync a system root directory")
	}
	if home, err := os.UserHomeDir(); err == nil && home != "" {
		cleanHome := filepath.Clean(home)
		if p == cleanHome {
			return apperr.Invalid("local_path", "cannot sync home directory directly; choose a subfolder")
		}
		if realHome, err := filepath.EvalSymlinks(cleanHome); err == nil && p == filepath.Clean(realHome) {
			return apperr.Invalid("local_path", "cannot sync home directory directly; choose a subfolder")
		}
	}
	return nil
}

func cleanLocalSyncDir(raw string) (string, error) {
	p := strings.TrimSpace(raw)
	if p == "" {
		return "", apperr.Invalid("local_path", "choose a local folder path")
	}
	if p == "~" || strings.HasPrefix(p, "~/") {
		if home, err := os.UserHomeDir(); err == nil && home != "" {
			if p == "~" {
				p = home
			} else {
				p = filepath.Join(home, p[2:])
			}
		}
	}
	if !filepath.IsAbs(p) {
		return "", apperr.Invalid("local_path", "local folder path must be absolute")
	}
	p = filepath.Clean(p)
	if err := checkForbiddenLocalSyncDir(p); err != nil {
		return "", err
	}
	linfo, err := os.Lstat(p)
	if err != nil {
		return "", apperr.Invalid("local_path", "folder isn't accessible: %v", err)
	}
	if linfo.Mode()&os.ModeSymlink != 0 {
		return "", apperr.Invalid("local_path", "local folder path cannot be a symbolic link")
	}
	if !linfo.IsDir() {
		return "", apperr.Invalid("local_path", "path must be a directory")
	}
	realPath, err := filepath.EvalSymlinks(p)
	if err != nil {
		return "", apperr.Invalid("local_path", "folder isn't accessible: %v", err)
	}
	realPath = filepath.Clean(realPath)
	if err := checkForbiddenLocalSyncDir(realPath); err != nil {
		return "", err
	}
	return realPath, nil
}

func cleanKnowledgePrefix(raw string) string {
	p := strings.Trim(strings.TrimSpace(strings.ReplaceAll(raw, "\\", "/")), "/")
	return p
}

func relPathToKnowledgePath(prefix, rel string) string {
	base := strings.TrimSuffix(rel, path.Ext(rel))
	if prefix == "" {
		return base
	}
	return prefix + "/" + base
}

func knowledgePathToRelPath(prefix, notePath string) (string, bool) {
	np := strings.Trim(strings.TrimSpace(notePath), "/")
	if np == "" {
		return "", false
	}
	if prefix == "" {
		return np + ".md", true
	}
	if !strings.HasPrefix(strings.ToLower(np), strings.ToLower(prefix)+"/") {
		return "", false
	}
	sub := np[len(prefix)+1:]
	if sub == "" {
		return "", false
	}
	return sub + ".md", true
}

func makeConflictRelPath(rel string, now time.Time) string {
	ext := path.Ext(rel)
	base := strings.TrimSuffix(rel, ext)
	return fmt.Sprintf("%s.vesper-conflict-%s%s", base, now.Format("20060102-150405"), ext)
}

func validateSyncDirection(raw string) (string, error) {
	d := strings.TrimSpace(raw)
	if d == "" {
		return SyncDirectionBidirectional, nil
	}
	switch d {
	case SyncDirectionBidirectional, SyncDirectionPullOnly, SyncDirectionPushOnly:
		return d, nil
	}
	return "", apperr.Invalid("direction", "must be bidirectional, pull_only, or push_only")
}

func validateConflictPolicy(raw string) (string, error) {
	p := strings.TrimSpace(raw)
	if p == "" {
		return ConflictPolicyKeepBoth, nil
	}
	switch p {
	case ConflictPolicyKeepBoth, ConflictPolicyLocalWins, ConflictPolicyVesperWins:
		return p, nil
	}
	return "", apperr.Invalid("conflict_policy", "must be keep_both, local_wins, or vesper_wins")
}

func hashBytes(b []byte) string {
	sum := sha256.Sum256(b)
	return hex.EncodeToString(sum[:])
}

func hashString(s string) string {
	return hashBytes([]byte(s))
}

func toFolderSyncView(r store.KnowledgeFolderSync, openConflicts int) FolderSyncView {
	return FolderSyncView{
		ID:              r.ID,
		LocalPath:       r.LocalPath,
		KnowledgePrefix: r.KnowledgePrefix,
		Direction:       r.Direction,
		ConflictPolicy:  r.ConflictPolicy,
		Enabled:         r.Enabled,
		FilesSynced:     int(r.FilesSynced),
		OpenConflicts:   openConflicts,
		LastSyncedAt:    r.LastSyncedAt,
		LastError:       r.LastError,
		CreatedAt:       r.CreatedAt,
		UpdatedAt:       r.UpdatedAt,
	}
}

func toConflictView(r store.KnowledgeFolderSyncConflict) FolderSyncConflictView {
	return FolderSyncConflictView{
		ID:           r.ID,
		SyncID:       r.SyncID,
		RelPath:      r.RelPath,
		ConflictPath: r.ConflictPath,
		PageID:       r.PageID,
		DiskHash:     r.DiskHash,
		VesperHash:   r.VesperHash,
		Status:       r.Status,
		CreatedAt:    r.CreatedAt,
		ResolvedAt:   r.ResolvedAt,
	}
}
