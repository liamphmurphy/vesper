package db

import (
	"context"
	"encoding/json"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/links"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// SQL preserves the data. This resumable backfill uses the normal Markdown
// parser to populate outlines, links, tags and review hunks after copying.
func backfillKnowledge(ctx context.Context, pool *pgxpool.Pool) error {
	q := store.New(pool)
	pages, err := q.UnindexedDocPages(ctx)
	if err != nil {
		return err
	}
	for _, page := range pages {
		err := pgx.BeginFunc(ctx, pool, func(tx pgx.Tx) error {
			q := store.New(tx)
			ctx := ctx
			if page.ChatSessionID != nil {
				chat, err := q.GetChatSession(ctx, store.GetChatSessionParams{ID: *page.ChatSessionID, WorkspaceID: page.WorkspaceID})
				if err != nil {
					return err
				}
				ctx = pageview.Person(ctx, chat.CreatedBy)
			}
			if err := q.LockNotePaths(ctx, page.WorkspaceID); err != nil {
				return err
			}
			a, err := q.LockArtifact(ctx, store.LockArtifactParams{ID: page.ID, WorkspaceID: page.WorkspaceID, Viewer: pageview.From(ctx).UserID})
			if err != nil {
				return err
			}
			versions, err := q.ListArtifactVersions(ctx, store.ListArtifactVersionsParams{ArtifactID: a.ID, Viewer: pageview.From(ctx).UserID})
			if err != nil {
				return err
			}
			for _, ver := range versions {
				v, err := q.GetArtifactVersion(ctx, store.GetArtifactVersionParams{ID: ver.ID, ArtifactID: a.ID, WorkspaceID: a.WorkspaceID, Viewer: pageview.From(ctx).UserID})
				if err != nil {
					return err
				}
				if v.SourceCanvasVersionID == nil || v.BodyMd == nil {
					continue
				}
				sections, err := q.ListSectionsWithCitations(ctx, store.ListSectionsWithCitationsParams{ArtifactID: a.ID, VersionID: v.ID, Viewer: pageview.From(ctx).UserID})
				if err != nil {
					return err
				}
				if len(sections) == 0 {
					for i, sec := range artifacts.Outline(*v.BodyMd) {
						if err := q.InsertSection(ctx, store.InsertSectionParams{VersionID: v.ID, Position: int32(i + 1), Level: int32(sec.Level), Anchor: sec.Anchor, Heading: sec.Heading}); err != nil {
							return err
						}
					}
				}
			}
			if a.CurrentVersionID != nil {
				v, err := q.GetArtifactVersion(ctx, store.GetArtifactVersionParams{ID: *a.CurrentVersionID, ArtifactID: a.ID, WorkspaceID: a.WorkspaceID, Viewer: pageview.From(ctx).UserID})
				if err != nil {
					return err
				}
				if err = artifacts.Publish(ctx, q, a, v); err != nil {
					return err
				}
			}
			reviews, err := q.ListPageReviews(ctx, store.ListPageReviewsParams{ID: a.ID, WorkspaceID: a.WorkspaceID, Viewer: pageview.From(ctx).UserID})
			if err != nil {
				return err
			}
			for _, v := range reviews {
				if string(v.Changes) != "[]" || v.BodyMd == nil {
					continue
				}
				before := ""
				props := artifacts.Properties{}
				for _, ver := range versions {
					if ver.Seq >= v.Seq {
						continue
					}
					prev, err := q.GetArtifactVersion(ctx, store.GetArtifactVersionParams{ID: ver.ID, ArtifactID: a.ID, WorkspaceID: a.WorkspaceID, Viewer: pageview.From(ctx).UserID})
					if err != nil {
						return err
					}
					if prev.BodyMd != nil {
						before = *prev.BodyMd
					}
					props = artifacts.DecodeProperties(prev.Properties)
					break
				}
				if v.State == artifacts.Suggested && a.CurrentVersionID != nil {
					head, err := q.GetArtifactVersion(ctx, store.GetArtifactVersionParams{ID: *a.CurrentVersionID, ArtifactID: a.ID, WorkspaceID: a.WorkspaceID, Viewer: pageview.From(ctx).UserID})
					if err != nil {
						return err
					}
					if head.BodyMd != nil {
						before = *head.BodyMd
					}
					props = artifacts.DecodeProperties(head.Properties)
				}
				changes, err := json.Marshal(artifacts.PageChanges(before, *v.BodyMd, props, artifacts.DecodeProperties(v.Properties), v.Note))
				if err != nil {
					return err
				}
				pending := "pending"
				if _, err = q.SetPageChanges(ctx, store.SetPageChangesParams{ID: v.ID, WorkspaceID: a.WorkspaceID, Viewer: pageview.From(ctx).UserID, Changes: changes, ReviewState: &pending}); err != nil {
					return err
				}
			}
			if err = links.ResolvePending(ctx, q, a.WorkspaceID); err != nil {
				return err
			}
			if err = q.RestoreMigratedPageTimes(ctx, store.RestoreMigratedPageTimesParams{ID: a.ID, Viewer: pageview.From(ctx).UserID}); err != nil {
				return err
			}
			return q.MarkDocPageIndexed(ctx, a.ID)
		})
		if err != nil {
			return err
		}
	}
	return nil
}

// backfillRuleSummaries recomputes the stored summary of pages saved before
// artifacts.Summary learned to skip horizontal rules and frontmatter, which
// left "---" as the preview Knowledge Home shows. It selects only summaries
// that open with a rule, so after the first start it finds nothing to write.
func backfillRuleSummaries(ctx context.Context, pool *pgxpool.Pool) error {
	rows, err := pool.Query(ctx, `
		SELECT a.id, a.summary, v.body_md
		FROM artifacts a JOIN artifact_versions v ON v.id = a.current_version_id
		WHERE a.type = 'note' AND v.body_md IS NOT NULL AND a.summary ~ '^(---|[*]{3}|___)'`)
	if err != nil {
		return err
	}
	type fix struct {
		id      uuid.UUID
		summary string
	}
	var fixes []fix
	for rows.Next() {
		var id uuid.UUID
		var old, body string
		if err := rows.Scan(&id, &old, &body); err != nil {
			rows.Close()
			return err
		}
		if s := artifacts.Summary(body); s != old {
			fixes = append(fixes, fix{id, s})
		}
	}
	rows.Close()
	if err := rows.Err(); err != nil {
		return err
	}
	for _, f := range fixes {
		// artifacts_touch sets updated_at to now() unless the update changes it,
		// which would float every fixed page to the top of Recent. A microsecond
		// nudge keeps the page's place.
		if _, err := pool.Exec(ctx, `UPDATE artifacts SET summary = $2, updated_at = updated_at + interval '1 microsecond' WHERE id = $1`, f.id, f.summary); err != nil {
			return err
		}
	}
	return nil
}
