package githubpr

import (
	"context"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

// ListFileViews returns the reviewer's viewed marks on one pull request,
// keyed by file path.
func (st *WorkbenchStore) ListFileViews(ctx context.Context, ws, user uuid.UUID, owner, repo string, number int) (map[string]FileView, error) {
	out := map[string]FileView{}
	if st == nil || st.Pool == nil {
		return out, nil
	}
	rows, err := st.Pool.Query(ctx, `
		SELECT path, patch_hash, viewed_at
		FROM pr_file_views
		WHERE workspace_id = $1 AND user_id = $2
		  AND repo_owner = lower($3) AND repo_name = lower($4) AND pr_number = $5`, ws, user, owner, repo, number)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	for rows.Next() {
		var v FileView
		if err := rows.Scan(&v.Path, &v.PatchHash, &v.ViewedAt); err != nil {
			return nil, err
		}
		out[v.Path] = v
	}
	return out, rows.Err()
}

// SetFileViewed marks one file of a pull request viewed at the diff patchHash
// identifies, or clears the mark when viewed is false. Marking again replaces
// the hash, which is how a reviewer acknowledges a file that changed.
func (st *WorkbenchStore) SetFileViewed(ctx context.Context, ws, user uuid.UUID, owner, repo string, number int, path, patchHash string, viewed bool) error {
	path = strings.TrimSpace(path)
	patchHash = strings.TrimSpace(patchHash)
	if path == "" || len(path) > 4096 {
		return apperr.Invalid("path", "the file's path in the pull request is required")
	}
	if !viewed {
		_, err := st.Pool.Exec(ctx, `
			DELETE FROM pr_file_views
			WHERE workspace_id = $1 AND user_id = $2
			  AND repo_owner = lower($3) AND repo_name = lower($4) AND pr_number = $5 AND path = $6`,
			ws, user, owner, repo, number, path)
		return err
	}
	if patchHash == "" || len(patchHash) > 128 {
		return apperr.Invalid("patch_hash", "the patch_hash of the diff that was viewed is required")
	}
	_, err := st.Pool.Exec(ctx, `
		INSERT INTO pr_file_views (workspace_id, user_id, repo_owner, repo_name, pr_number, path, patch_hash)
		VALUES ($1, $2, lower($3), lower($4), $5, $6, $7)
		ON CONFLICT (workspace_id, user_id, repo_owner, repo_name, pr_number, path)
		DO UPDATE SET patch_hash = EXCLUDED.patch_hash, viewed_at = now()`,
		ws, user, owner, repo, number, path, patchHash)
	return err
}
