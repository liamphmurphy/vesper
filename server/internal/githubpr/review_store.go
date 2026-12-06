package githubpr

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

// WorkbenchStore manages local draft reviews, persona-proposed reviews,
// inline comments, and AI pre-review runs in Postgres.
type WorkbenchStore struct {
	Pool *pgxpool.Pool
}

// PRReviewRecord is one row in pr_reviews.
type PRReviewRecord struct {
	ID          uuid.UUID  `json:"id"`
	WorkspaceID uuid.UUID  `json:"workspace_id"`
	UserID      uuid.UUID  `json:"user_id"`
	SessionID   *uuid.UUID `json:"session_id,omitempty"`
	PersonaID   *uuid.UUID `json:"persona_id,omitempty"`
	RepoOwner   string     `json:"repo_owner"`
	RepoName    string     `json:"repo_name"`
	PRNumber    int        `json:"pr_number"`
	PRURL       string     `json:"pr_url"`
	Title       string     `json:"title"`
	HeadSHA     string     `json:"head_sha"`
	BaseSHA     string     `json:"base_sha"`
	DraftEvent  string     `json:"draft_event"`
	DraftBody   string     `json:"draft_body"`
	Status      string     `json:"status"`
	SubmittedAt *time.Time `json:"submitted_at,omitempty"`
	CreatedAt   time.Time  `json:"created_at"`
	UpdatedAt   time.Time  `json:"updated_at"`
}

// PRReviewCommentRecord is one row in pr_review_comments.
type PRReviewCommentRecord struct {
	ID              uuid.UUID `json:"id"`
	ReviewID        uuid.UUID `json:"review_id"`
	WorkspaceID     uuid.UUID `json:"workspace_id"`
	UserID          uuid.UUID `json:"user_id"`
	Path            string    `json:"path"`
	Line            int       `json:"line"`
	Side            string    `json:"side"`
	StartLine       *int      `json:"start_line,omitempty"`
	Body            string    `json:"body"`
	Source          string    `json:"source"`
	Angle           string    `json:"angle,omitempty"`
	Severity        string    `json:"severity,omitempty"`
	Status          string    `json:"status"`
	GitHubCommentID *int64    `json:"github_comment_id,omitempty"`
	CreatedAt       time.Time `json:"created_at"`
	UpdatedAt       time.Time `json:"updated_at"`
}

// PreReviewRunRecord is one row in pr_prereview_runs.
type PreReviewRunRecord struct {
	ID            uuid.UUID  `json:"id"`
	WorkspaceID   uuid.UUID  `json:"workspace_id"`
	UserID        uuid.UUID  `json:"user_id"`
	ReviewID      *uuid.UUID `json:"review_id,omitempty"`
	RepoOwner     string     `json:"repo_owner"`
	RepoName      string     `json:"repo_name"`
	PRNumber      int        `json:"pr_number"`
	HeadSHA       string     `json:"head_sha"`
	Status        string     `json:"status"`
	Angles        []string   `json:"angles"`
	SummaryMD     string     `json:"summary_md"`
	FindingsCount int        `json:"findings_count"`
	CreatedAt     time.Time  `json:"created_at"`
	FinishedAt    *time.Time `json:"finished_at,omitempty"`
}

// ActiveReviewState aggregates the user's current local workbench state for one PR.
type ActiveReviewState struct {
	Draft           *PRReviewRecord         `json:"draft,omitempty"`
	PendingReviews  []PRReviewRecord        `json:"pending_reviews"`
	Comments        []PRReviewCommentRecord `json:"comments"`
	LatestPreReview *PreReviewRunRecord     `json:"latest_prereview,omitempty"`
}

// DraftReviewInput creates or updates the user's draft review for a PR.
type DraftReviewInput struct {
	RepoOwner  string
	RepoName   string
	PRNumber   int
	PRURL      string
	Title      string
	HeadSHA    string
	BaseSHA    string
	DraftEvent string
	DraftBody  string
}

// AddCommentInput adds one inline comment to a review.
type AddCommentInput struct {
	Path      string
	Line      int
	Side      string
	StartLine *int
	Body      string
	Source    string
	Angle     string
	Severity  string
	Status    string
}

// UpdateCommentInput edits an existing inline comment.
type UpdateCommentInput struct {
	Body      *string
	Line      *int
	Side      *string
	StartLine *int
}

// ProposeReviewInput stages a persona-proposed review for human approval.
type ProposeReviewInput struct {
	SessionID  *uuid.UUID
	PersonaID  *uuid.UUID
	RepoOwner  string
	RepoName   string
	PRNumber   int
	PRURL      string
	Title      string
	HeadSHA    string
	BaseSHA    string
	DraftEvent string
	DraftBody  string
	Comments   []AddCommentInput
}

func normalizeReviewEvent(ev string) (string, error) {
	ev = strings.ToUpper(strings.TrimSpace(ev))
	if ev == "" {
		return "COMMENT", nil
	}
	switch ev {
	case "COMMENT", "APPROVE", "REQUEST_CHANGES":
		return ev, nil
	default:
		return "", apperr.Invalid("event", "must be COMMENT, APPROVE, or REQUEST_CHANGES")
	}
}

func normalizeSide(side string) string {
	switch strings.ToUpper(strings.TrimSpace(side)) {
	case "LEFT":
		return "LEFT"
	default:
		return "RIGHT"
	}
}

func normalizeSource(src string) string {
	switch strings.ToLower(strings.TrimSpace(src)) {
	case "ai_prereview":
		return "ai_prereview"
	case "persona":
		return "persona"
	default:
		return "user"
	}
}

func normalizeAngle(angle string) string {
	switch strings.ToLower(strings.TrimSpace(angle)) {
	case "correctness", "security", "migrations_perf", "tests":
		return strings.ToLower(strings.TrimSpace(angle))
	default:
		return ""
	}
}

func normalizeSeverity(sev string) string {
	switch strings.ToLower(strings.TrimSpace(sev)) {
	case "blocker", "warning", "suggestion", "nit":
		return strings.ToLower(strings.TrimSpace(sev))
	default:
		return ""
	}
}

func normalizeCommentStatus(st string) string {
	switch strings.ToLower(strings.TrimSpace(st)) {
	case "suggested", "promoted", "dismissed", "submitted":
		return strings.ToLower(strings.TrimSpace(st))
	default:
		return "draft"
	}
}

func scanReview(row pgx.Row) (PRReviewRecord, error) {
	var r PRReviewRecord
	err := row.Scan(
		&r.ID, &r.WorkspaceID, &r.UserID, &r.SessionID, &r.PersonaID,
		&r.RepoOwner, &r.RepoName, &r.PRNumber, &r.PRURL, &r.Title,
		&r.HeadSHA, &r.BaseSHA, &r.DraftEvent, &r.DraftBody, &r.Status,
		&r.SubmittedAt, &r.CreatedAt, &r.UpdatedAt,
	)
	return r, err
}

func scanComment(row pgx.Row) (PRReviewCommentRecord, error) {
	var c PRReviewCommentRecord
	err := row.Scan(
		&c.ID, &c.ReviewID, &c.WorkspaceID, &c.UserID,
		&c.Path, &c.Line, &c.Side, &c.StartLine, &c.Body,
		&c.Source, &c.Angle, &c.Severity, &c.Status, &c.GitHubCommentID,
		&c.CreatedAt, &c.UpdatedAt,
	)
	return c, err
}

func scanPreReviewRun(row pgx.Row) (PreReviewRunRecord, error) {
	var r PreReviewRunRecord
	var anglesRaw []byte
	err := row.Scan(
		&r.ID, &r.WorkspaceID, &r.UserID, &r.ReviewID,
		&r.RepoOwner, &r.RepoName, &r.PRNumber, &r.HeadSHA,
		&r.Status, &anglesRaw, &r.SummaryMD, &r.FindingsCount,
		&r.CreatedAt, &r.FinishedAt,
	)
	if err != nil {
		return r, err
	}
	r.Angles = []string{}
	_ = json.Unmarshal(anglesRaw, &r.Angles)
	return r, nil
}

const reviewCols = `id, workspace_id, user_id, session_id, persona_id, repo_owner, repo_name, pr_number, pr_url, title, head_sha, base_sha, draft_event, draft_body, status, submitted_at, created_at, updated_at`
const commentCols = `id, review_id, workspace_id, user_id, path, line, side, start_line, body, source, angle, severity, status, github_comment_id, created_at, updated_at`
const preReviewCols = `id, workspace_id, user_id, review_id, repo_owner, repo_name, pr_number, head_sha, status, angles_json, summary_md, findings_count, created_at, finished_at`

// GetActiveReview returns the current draft review, any pending_approval
// persona-proposed reviews, all non-dismissed comments on those reviews, and
// the latest pre-review run for one PR.
func (st *WorkbenchStore) GetActiveReview(ctx context.Context, ws, user uuid.UUID, owner, repo string, number int) (ActiveReviewState, error) {
	out := ActiveReviewState{
		PendingReviews: []PRReviewRecord{},
		Comments:       []PRReviewCommentRecord{},
	}
	if st == nil || st.Pool == nil {
		return out, nil
	}

	rows, err := st.Pool.Query(ctx, `
		SELECT `+reviewCols+`
		FROM pr_reviews
		WHERE workspace_id = $1 AND user_id = $2
		  AND lower(repo_owner) = lower($3) AND lower(repo_name) = lower($4) AND pr_number = $5
		  AND status IN ('draft', 'pending_approval')
		ORDER BY updated_at DESC`, ws, user, owner, repo, number)
	if err != nil {
		return out, err
	}
	defer rows.Close()

	var reviewIDs []uuid.UUID
	for rows.Next() {
		r, err := scanReview(rows)
		if err != nil {
			return out, err
		}
		switch r.Status {
		case "draft":
			if out.Draft == nil {
				cp := r
				out.Draft = &cp
				reviewIDs = append(reviewIDs, r.ID)
			}
		case "pending_approval":
			out.PendingReviews = append(out.PendingReviews, r)
			reviewIDs = append(reviewIDs, r.ID)
		}
	}
	if err := rows.Err(); err != nil {
		return out, err
	}

	if len(reviewIDs) > 0 {
		crows, err := st.Pool.Query(ctx, `
			SELECT `+commentCols+`
			FROM pr_review_comments
			WHERE review_id = ANY($1) AND status <> 'dismissed'
			ORDER BY path ASC, line ASC, created_at ASC`, reviewIDs)
		if err != nil {
			return out, err
		}
		defer crows.Close()
		for crows.Next() {
			c, err := scanComment(crows)
			if err != nil {
				return out, err
			}
			out.Comments = append(out.Comments, c)
		}
		if err := crows.Err(); err != nil {
			return out, err
		}
	}

	runRow := st.Pool.QueryRow(ctx, `
		SELECT `+preReviewCols+`
		FROM pr_prereview_runs
		WHERE workspace_id = $1 AND user_id = $2
		  AND lower(repo_owner) = lower($3) AND lower(repo_name) = lower($4) AND pr_number = $5
		ORDER BY created_at DESC
		LIMIT 1`, ws, user, owner, repo, number)
	if prRun, err := scanPreReviewRun(runRow); err == nil {
		out.LatestPreReview = &prRun
	} else if !errors.Is(err, pgx.ErrNoRows) {
		return out, err
	}

	return out, nil
}

// UpsertDraftReview creates or updates the active draft review for one PR.
func (st *WorkbenchStore) UpsertDraftReview(ctx context.Context, ws, user uuid.UUID, in DraftReviewInput) (PRReviewRecord, error) {
	owner := strings.TrimSpace(in.RepoOwner)
	repo := strings.TrimSpace(in.RepoName)
	if owner == "" || repo == "" || in.PRNumber <= 0 {
		return PRReviewRecord{}, apperr.Invalid("pull_request", "owner, repo, and pr_number are required")
	}
	ev, err := normalizeReviewEvent(in.DraftEvent)
	if err != nil {
		return PRReviewRecord{}, err
	}

	// Check for existing active draft.
	var existingID uuid.UUID
	err = st.Pool.QueryRow(ctx, `
		SELECT id FROM pr_reviews
		WHERE workspace_id = $1 AND user_id = $2
		  AND lower(repo_owner) = lower($3) AND lower(repo_name) = lower($4) AND pr_number = $5
		  AND status = 'draft'
		ORDER BY updated_at DESC
		LIMIT 1`, ws, user, owner, repo, in.PRNumber).Scan(&existingID)
	if err == nil {
		row := st.Pool.QueryRow(ctx, `
			UPDATE pr_reviews
			SET draft_event = $2,
			    draft_body = $3,
			    head_sha = CASE WHEN $4 <> '' THEN $4 ELSE head_sha END,
			    base_sha = CASE WHEN $5 <> '' THEN $5 ELSE base_sha END,
			    title = CASE WHEN $6 <> '' THEN $6 ELSE title END,
			    pr_url = CASE WHEN $7 <> '' THEN $7 ELSE pr_url END,
			    updated_at = now()
			WHERE id = $1
			RETURNING `+reviewCols,
			existingID, ev, in.DraftBody, in.HeadSHA, in.BaseSHA, in.Title, in.PRURL)
		return scanReview(row)
	}
	if !errors.Is(err, pgx.ErrNoRows) {
		return PRReviewRecord{}, err
	}

	row := st.Pool.QueryRow(ctx, `
		INSERT INTO pr_reviews (
			workspace_id, user_id, repo_owner, repo_name, pr_number,
			pr_url, title, head_sha, base_sha, draft_event, draft_body, status
		) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'draft')
		RETURNING `+reviewCols,
		ws, user, owner, repo, in.PRNumber,
		in.PRURL, in.Title, in.HeadSHA, in.BaseSHA, ev, in.DraftBody)
	return scanReview(row)
}

// AddComment inserts a new inline comment onto an existing review owned by ws/user.
func (st *WorkbenchStore) AddComment(ctx context.Context, ws, user, reviewID uuid.UUID, in AddCommentInput) (PRReviewCommentRecord, error) {
	path := strings.TrimSpace(in.Path)
	body := strings.TrimSpace(in.Body)
	if path == "" {
		return PRReviewCommentRecord{}, apperr.Invalid("path", "required")
	}
	if in.Line < 1 {
		return PRReviewCommentRecord{}, apperr.Invalid("line", "must be >= 1")
	}
	if body == "" {
		return PRReviewCommentRecord{}, apperr.Invalid("body", "required")
	}
	var exists uuid.UUID
	if err := st.Pool.QueryRow(ctx, `SELECT id FROM pr_reviews WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, reviewID, ws, user).Scan(&exists); err != nil {
		if errors.Is(err, pgx.ErrNoRows) {
			return PRReviewCommentRecord{}, apperr.ErrNotFound
		}
		return PRReviewCommentRecord{}, err
	}
	var startLine *int
	if in.StartLine != nil && *in.StartLine >= 1 && *in.StartLine < in.Line {
		v := *in.StartLine
		startLine = &v
	}
	row := st.Pool.QueryRow(ctx, `
		INSERT INTO pr_review_comments (
			review_id, workspace_id, user_id, path, line, side, start_line,
			body, source, angle, severity, status
		) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
		RETURNING `+commentCols,
		reviewID, ws, user, path, in.Line, normalizeSide(in.Side), startLine,
		body, normalizeSource(in.Source), normalizeAngle(in.Angle), normalizeSeverity(in.Severity), normalizeCommentStatus(in.Status))
	c, err := scanComment(row)
	if err == nil {
		_, _ = st.Pool.Exec(ctx, `UPDATE pr_reviews SET updated_at = now() WHERE id = $1`, reviewID)
	}
	return c, err
}

// UpdateComment updates the body or line location of an existing comment.
func (st *WorkbenchStore) UpdateComment(ctx context.Context, ws, user, commentID uuid.UUID, in UpdateCommentInput) (PRReviewCommentRecord, error) {
	cur, err := scanComment(st.Pool.QueryRow(ctx, `SELECT `+commentCols+` FROM pr_review_comments WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, commentID, ws, user))
	if errors.Is(err, pgx.ErrNoRows) {
		return PRReviewCommentRecord{}, apperr.ErrNotFound
	}
	if err != nil {
		return PRReviewCommentRecord{}, err
	}
	body := cur.Body
	if in.Body != nil {
		body = strings.TrimSpace(*in.Body)
		if body == "" {
			return PRReviewCommentRecord{}, apperr.Invalid("body", "required")
		}
	}
	line := cur.Line
	if in.Line != nil {
		if *in.Line < 1 {
			return PRReviewCommentRecord{}, apperr.Invalid("line", "must be >= 1")
		}
		line = *in.Line
	}
	side := cur.Side
	if in.Side != nil {
		side = normalizeSide(*in.Side)
	}
	startLine := cur.StartLine
	if in.StartLine != nil {
		if *in.StartLine >= 1 && *in.StartLine < line {
			v := *in.StartLine
			startLine = &v
		} else {
			startLine = nil
		}
	}
	row := st.Pool.QueryRow(ctx, `
		UPDATE pr_review_comments
		SET body = $2, line = $3, side = $4, start_line = $5, updated_at = now()
		WHERE id = $1
		RETURNING `+commentCols, commentID, body, line, side, startLine)
	return scanComment(row)
}

// DeleteComment removes a draft or suggested comment.
func (st *WorkbenchStore) DeleteComment(ctx context.Context, ws, user, commentID uuid.UUID) error {
	tag, err := st.Pool.Exec(ctx, `DELETE FROM pr_review_comments WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, commentID, ws, user)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// PromoteSuggestion moves an ai_prereview suggestion from 'suggested' to 'promoted'
// (optionally updating its body) so it will be included when the review is submitted.
func (st *WorkbenchStore) PromoteSuggestion(ctx context.Context, ws, user, commentID uuid.UUID, editedBody string) (PRReviewCommentRecord, error) {
	editedBody = strings.TrimSpace(editedBody)
	row := st.Pool.QueryRow(ctx, `
		UPDATE pr_review_comments
		SET status = 'promoted',
		    body = CASE WHEN $4 <> '' THEN $4 ELSE body END,
		    updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING `+commentCols, commentID, ws, user, editedBody)
	c, err := scanComment(row)
	if errors.Is(err, pgx.ErrNoRows) {
		return PRReviewCommentRecord{}, apperr.ErrNotFound
	}
	return c, err
}

// DismissSuggestion marks a comment as dismissed so it is excluded from review submission.
func (st *WorkbenchStore) DismissSuggestion(ctx context.Context, ws, user, commentID uuid.UUID) (PRReviewCommentRecord, error) {
	row := st.Pool.QueryRow(ctx, `
		UPDATE pr_review_comments
		SET status = 'dismissed', updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING `+commentCols, commentID, ws, user)
	c, err := scanComment(row)
	if errors.Is(err, pgx.ErrNoRows) {
		return PRReviewCommentRecord{}, apperr.ErrNotFound
	}
	return c, err
}

// ProposeReview creates a status='pending_approval' review with source='persona'
// comments. Personas use this path so nothing is ever submitted to GitHub without
// explicit human approval.
func (st *WorkbenchStore) ProposeReview(ctx context.Context, ws, user uuid.UUID, in ProposeReviewInput) (PRReviewRecord, []PRReviewCommentRecord, error) {
	owner := strings.TrimSpace(in.RepoOwner)
	repo := strings.TrimSpace(in.RepoName)
	if owner == "" || repo == "" || in.PRNumber <= 0 {
		return PRReviewRecord{}, nil, apperr.Invalid("pull_request", "owner, repo, and pr_number are required")
	}
	ev, err := normalizeReviewEvent(in.DraftEvent)
	if err != nil {
		return PRReviewRecord{}, nil, err
	}

	var review PRReviewRecord
	var comments []PRReviewCommentRecord
	err = pgx.BeginFunc(ctx, st.Pool, func(tx pgx.Tx) error {
		row := tx.QueryRow(ctx, `
			INSERT INTO pr_reviews (
				workspace_id, user_id, session_id, persona_id, repo_owner, repo_name, pr_number,
				pr_url, title, head_sha, base_sha, draft_event, draft_body, status
			) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, 'pending_approval')
			RETURNING `+reviewCols,
			ws, user, in.SessionID, in.PersonaID, owner, repo, in.PRNumber,
			in.PRURL, in.Title, in.HeadSHA, in.BaseSHA, ev, in.DraftBody)
		var serr error
		review, serr = scanReview(row)
		if serr != nil {
			return serr
		}
		comments = make([]PRReviewCommentRecord, 0, len(in.Comments))
		for _, c := range in.Comments {
			path := strings.TrimSpace(c.Path)
			body := strings.TrimSpace(c.Body)
			if path == "" || c.Line < 1 || body == "" {
				continue
			}
			var startLine *int
			if c.StartLine != nil && *c.StartLine >= 1 && *c.StartLine < c.Line {
				v := *c.StartLine
				startLine = &v
			}
			crow := tx.QueryRow(ctx, `
				INSERT INTO pr_review_comments (
					review_id, workspace_id, user_id, path, line, side, start_line,
					body, source, angle, severity, status
				) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'persona', $9, $10, 'draft')
				RETURNING `+commentCols,
				review.ID, ws, user, path, c.Line, normalizeSide(c.Side), startLine,
				body, normalizeAngle(c.Angle), normalizeSeverity(c.Severity))
			rec, cerr := scanComment(crow)
			if cerr != nil {
				return cerr
			}
			comments = append(comments, rec)
		}
		return nil
	})
	return review, comments, err
}

// ListPendingReviews returns all pending_approval reviews for the workbench approval strip.
func (st *WorkbenchStore) ListPendingReviews(ctx context.Context, ws, user uuid.UUID) ([]PRReviewRecord, error) {
	rows, err := st.Pool.Query(ctx, `
		SELECT `+reviewCols+`
		FROM pr_reviews
		WHERE workspace_id = $1 AND user_id = $2 AND status = 'pending_approval'
		ORDER BY created_at DESC`, ws, user)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := []PRReviewRecord{}
	for rows.Next() {
		r, err := scanReview(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, r)
	}
	return out, rows.Err()
}

// GetReview fetches one review and all its non-dismissed comments.
func (st *WorkbenchStore) GetReview(ctx context.Context, ws, user, reviewID uuid.UUID) (PRReviewRecord, []PRReviewCommentRecord, error) {
	rev, err := scanReview(st.Pool.QueryRow(ctx, `SELECT `+reviewCols+` FROM pr_reviews WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, reviewID, ws, user))
	if errors.Is(err, pgx.ErrNoRows) {
		return PRReviewRecord{}, nil, apperr.ErrNotFound
	}
	if err != nil {
		return PRReviewRecord{}, nil, err
	}
	rows, err := st.Pool.Query(ctx, `
		SELECT `+commentCols+`
		FROM pr_review_comments
		WHERE review_id = $1 AND status <> 'dismissed'
		ORDER BY path ASC, line ASC, created_at ASC`, reviewID)
	if err != nil {
		return rev, nil, err
	}
	defer rows.Close()
	comments := []PRReviewCommentRecord{}
	for rows.Next() {
		c, err := scanComment(rows)
		if err != nil {
			return rev, nil, err
		}
		comments = append(comments, c)
	}
	return rev, comments, rows.Err()
}

// ClaimReviewForSubmit atomically transitions a draft or pending_approval review
// to 'submitting' and returns the claimed review, its prior status, and all
// non-dismissed comments. Concurrent callers receive apperr.Conflict.
func (st *WorkbenchStore) ClaimReviewForSubmit(ctx context.Context, ws, user, reviewID uuid.UUID) (PRReviewRecord, string, []PRReviewCommentRecord, error) {
	var rev PRReviewRecord
	var priorStatus string
	var comments []PRReviewCommentRecord
	err := pgx.BeginFunc(ctx, st.Pool, func(tx pgx.Tx) error {
		cur, serr := scanReview(tx.QueryRow(ctx, `
			SELECT `+reviewCols+`
			FROM pr_reviews
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3
			FOR UPDATE`, reviewID, ws, user))
		if errors.Is(serr, pgx.ErrNoRows) {
			return apperr.ErrNotFound
		}
		if serr != nil {
			return serr
		}
		if cur.Status != "draft" && cur.Status != "pending_approval" {
			return apperr.Conflict("review is already %s", cur.Status)
		}
		priorStatus = cur.Status

		claimed, uerr := scanReview(tx.QueryRow(ctx, `
			UPDATE pr_reviews
			SET status = 'submitting', updated_at = now()
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3 AND status IN ('draft', 'pending_approval')
			RETURNING `+reviewCols, reviewID, ws, user))
		if errors.Is(uerr, pgx.ErrNoRows) {
			return apperr.Conflict("review is already submitting")
		}
		if uerr != nil {
			return uerr
		}
		rev = claimed

		rows, qerr := tx.Query(ctx, `
			SELECT `+commentCols+`
			FROM pr_review_comments
			WHERE review_id = $1 AND status <> 'dismissed'
			ORDER BY path ASC, line ASC, created_at ASC`, reviewID)
		if qerr != nil {
			return qerr
		}
		defer rows.Close()
		comments = []PRReviewCommentRecord{}
		for rows.Next() {
			c, cerr := scanComment(rows)
			if cerr != nil {
				return cerr
			}
			comments = append(comments, c)
		}
		return rows.Err()
	})
	return rev, priorStatus, comments, err
}

// RevertReviewSubmit restores a review from 'submitting' back to its prior
// status ('draft' or 'pending_approval') when GitHub submission fails.
func (st *WorkbenchStore) RevertReviewSubmit(ctx context.Context, reviewID uuid.UUID, priorStatus string) error {
	if priorStatus != "draft" && priorStatus != "pending_approval" {
		priorStatus = "draft"
	}
	_, err := st.Pool.Exec(ctx, `
		UPDATE pr_reviews
		SET status = $2, updated_at = now()
		WHERE id = $1 AND status = 'submitting'`, reviewID, priorStatus)
	return err
}

// MarkReviewSubmitted marks a review and the specified inline comments as submitted.
func (st *WorkbenchStore) MarkReviewSubmitted(ctx context.Context, reviewID uuid.UUID, submittedCommentIDs []uuid.UUID) (PRReviewRecord, error) {
	var out PRReviewRecord
	err := pgx.BeginFunc(ctx, st.Pool, func(tx pgx.Tx) error {
		row := tx.QueryRow(ctx, `
			UPDATE pr_reviews
			SET status = 'submitted', submitted_at = now(), updated_at = now()
			WHERE id = $1 AND status IN ('submitting', 'draft', 'pending_approval')
			RETURNING `+reviewCols, reviewID)
		var serr error
		out, serr = scanReview(row)
		if errors.Is(serr, pgx.ErrNoRows) {
			return apperr.ErrNotFound
		}
		if serr != nil {
			return serr
		}
		if len(submittedCommentIDs) > 0 {
			if _, err := tx.Exec(ctx, `
				UPDATE pr_review_comments
				SET status = 'submitted', updated_at = now()
				WHERE review_id = $1 AND id = ANY($2)`, reviewID, submittedCommentIDs); err != nil {
				return err
			}
		}
		return nil
	})
	return out, err
}

// RejectReview marks a draft or pending_approval review as rejected.
func (st *WorkbenchStore) RejectReview(ctx context.Context, ws, user, reviewID uuid.UUID) (PRReviewRecord, error) {
	row := st.Pool.QueryRow(ctx, `
		UPDATE pr_reviews
		SET status = 'rejected', updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3 AND status IN ('draft', 'pending_approval')
		RETURNING `+reviewCols, reviewID, ws, user)
	rev, err := scanReview(row)
	if errors.Is(err, pgx.ErrNoRows) {
		return PRReviewRecord{}, apperr.ErrNotFound
	}
	return rev, err
}

// LocalReviewStatuses returns the highest-priority local review status per PR ID ("owner/repo#number").
func (st *WorkbenchStore) LocalReviewStatuses(ctx context.Context, ws, user uuid.UUID) (map[string]string, error) {
	out := map[string]string{}
	if st == nil || st.Pool == nil {
		return out, nil
	}
	rows, err := st.Pool.Query(ctx, `
		SELECT repo_owner, repo_name, pr_number, status
		FROM pr_reviews
		WHERE workspace_id = $1 AND user_id = $2 AND status IN ('pending_approval', 'draft', 'submitted')
		ORDER BY updated_at DESC`, ws, user)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	rank := map[string]int{"submitted": 1, "draft": 2, "pending_approval": 3}
	for rows.Next() {
		var owner, repo, status string
		var num int
		if err := rows.Scan(&owner, &repo, &num, &status); err != nil {
			return nil, err
		}
		key := fmt.Sprintf("%s/%s#%d", strings.ToLower(owner), strings.ToLower(repo), num)
		if rank[status] > rank[out[key]] {
			out[key] = status
		}
	}
	return out, rows.Err()
}
