package runs

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// MockupOutcome is what create_mockup returns to the agent.
type MockupOutcome struct {
	Artifact store.Artifact
	Version  store.ArtifactVersion
}

// ChatMockup is a mockup a persona drafts, or revises, in a chat with a person.
type ChatMockup struct {
	ChatID           uuid.UUID
	Title, SVG, Note string
	// MockupID revises a mockup made in this chat instead of creating one.
	MockupID *uuid.UUID
}

// CreateChatMockup saves a chat persona's mockup through the same profile
// normalization and validation. The mockup remembers its chat, so a review of
// it is told there (ReviewMockup). Nothing waits for the review: the chat
// shows the mockup as a card the person decides on in place.
func (s *Service) CreateChatMockup(ctx context.Context, c Caller, in ChatMockup) (MockupOutcome, error) {
	var out MockupOutcome
	by := artifacts.Actor{Type: "agent", ID: c.Agent.ID}
	ws := c.Agent.WorkspaceID
	viewer := pageview.From(ctx).UserID
	err := s.tx(ctx, func(q *store.Queries) error {
		var a store.Artifact
		if in.MockupID != nil {
			var err error
			a, err = q.LockArtifact(ctx, store.LockArtifactParams{ID: *in.MockupID, WorkspaceID: ws, Viewer: viewer})
			if err != nil && !errors.Is(err, pgx.ErrNoRows) {
				return err
			}
			if err != nil || a.Type != "mockup" || a.ChatSessionID == nil || *a.ChatSessionID != in.ChatID {
				return apperr.Invalid("mockup_id", "not a mockup made in this chat")
			}
			r, err := artifacts.Mockup(in.SVG)
			if err != nil {
				return err
			}
			if out.Version, err = artifacts.AddVersionTx(ctx, q, a, r, by, artifacts.NewVersion{Note: in.Note}); err != nil {
				return err
			}
		} else {
			var err error
			if a, err = s.Artifacts.CreateMockupTx(ctx, q, ws, by, in.Title, in.SVG); err != nil {
				return err
			}
			if err := q.SetArtifactChat(ctx, store.SetArtifactChatParams{ChatID: &in.ChatID, ID: a.ID, WorkspaceID: ws}); err != nil {
				return err
			}
		}
		var err error
		if out.Artifact, err = q.GetArtifact(ctx, store.GetArtifactParams{ID: a.ID, WorkspaceID: ws, Viewer: viewer}); err != nil {
			return err
		}
		if in.MockupID == nil {
			out.Version, err = q.GetArtifactVersion(ctx, store.GetArtifactVersionParams{ID: *out.Artifact.CurrentVersionID, ArtifactID: a.ID, WorkspaceID: ws, Viewer: viewer})
		}
		return err
	})
	return out, err
}

// mockupReviewNotice is what a chat is told when a person decides on a
// mockup a persona made there. It's a system message the person sees in the
// transcript; its artifact ref puts it in the next turn's prompt
// (runner.ChatTurnContext). It starts no turn, like design review feedback.
func mockupReviewNotice(ctx context.Context, q *store.Queries, ws, chatID uuid.UUID, a store.Artifact, label, decision, note string) error {
	if _, err := q.LockChatSession(ctx, store.LockChatSessionParams{ID: chatID, WorkspaceID: ws}); err != nil {
		return err
	}
	body := fmt.Sprintf("Mockup %q %s approved.", a.Title, label)
	if decision == artifacts.ReviewChangesRequested {
		body = fmt.Sprintf("Changes requested on mockup %q %s:\n%s", a.Title, label, note)
	} else if note != "" {
		body += "\nNote: " + note
	}
	refs, err := json.Marshal([]ChatContextRef{{Kind: "artifact", ID: &a.ID}})
	if err != nil {
		return err
	}
	_, err = q.AppendChatMessage(ctx, store.AppendChatMessageParams{SessionID: chatID, Role: "system", BodyMd: body, ContextRefs: refs, Citations: []byte("[]")})
	return err
}

// ReviewMockup records a person's decision on a mockup's current version.
// snap, when set, is the picture the decision was made on; it replaces any
// earlier snapshot of the version, and a review without one clears it, so a
// snapshot always belongs to the latest decision.
func (s *Service) ReviewMockup(ctx context.Context, ws, userID, artifactID, versionID uuid.UUID, decision, note string, pins []artifacts.ReviewPin, snap *artifacts.ReviewSnapshot) (store.Artifact, error) {
	note = strings.TrimSpace(note)
	pins, err := artifacts.CleanReviewPins(pins)
	if err != nil {
		return store.Artifact{}, err
	}
	pinsJSON, err := json.Marshal(pins)
	if err != nil {
		return store.Artifact{}, err
	}
	// The blob is written before the transaction (a store can't join it) and
	// removed again if the review doesn't commit.
	var snapKey, snapRenderer, snapSHA *string
	cleanup := func() {}
	if snap != nil {
		if s.Artifacts == nil {
			return store.Artifact{}, errors.New("runs: no artifact store for review snapshots")
		}
		key, undo, err := s.Artifacts.PutReviewSnapshot(ctx, ws, versionID, snap)
		if err != nil {
			return store.Artifact{}, err
		}
		snapKey, snapRenderer, snapSHA, cleanup = &key, &snap.Renderer, &snap.SourceSHA256, undo
	}
	var replacedKey string
	var out store.Artifact
	err = s.tx(ctx, func(q *store.Queries) error {
		a, err := q.LockArtifact(ctx, store.LockArtifactParams{ID: artifactID, WorkspaceID: ws, Viewer: pageview.From(ctx).UserID})
		if errors.Is(err, pgx.ErrNoRows) {
			return apperr.ErrNotFound
		} else if err != nil {
			return err
		}
		if a.Type != "mockup" {
			return apperr.Invalid("artifact", "only mockups are reviewed")
		}
		if decision != artifacts.ReviewApproved && decision != artifacts.ReviewChangesRequested {
			return apperr.Invalid("decision", "must be approved or changes_requested")
		}
		if decision == artifacts.ReviewChangesRequested && note == "" {
			return apperr.Invalid("note", "say what should change")
		}
		if a.CurrentVersionID == nil || *a.CurrentVersionID != versionID {
			return apperr.Conflict("a newer version exists; review that one")
		}
		prev, err := q.GetArtifactVersion(ctx, store.GetArtifactVersionParams{ID: versionID, ArtifactID: a.ID, WorkspaceID: ws, Viewer: pageview.From(ctx).UserID})
		if err != nil {
			return err
		}
		if snap != nil && artifacts.SourceSHA256(deref(prev.BodyMd)) != snap.SourceSHA256 {
			return apperr.Invalid("snapshot", "is of a different version of this mockup")
		}
		replacedKey = deref(prev.ReviewSnapshotKey)
		note := artifacts.GatherReviewNote(note, pins)
		v, err := q.ReviewArtifactVersion(ctx, store.ReviewArtifactVersionParams{ID: versionID, ReviewState: &decision, ReviewedByUserID: &userID, ReviewNote: note, ReviewPins: pinsJSON,
			SnapshotKey: snapKey, SnapshotRenderer: snapRenderer, SnapshotSha256: snapSHA})
		if err != nil {
			return err
		}
		if a.ChatSessionID != nil {
			if err := mockupReviewNotice(ctx, q, ws, *a.ChatSessionID, a, v.Label, decision, note); err != nil {
				return err
			}
		}
		out, err = q.GetArtifact(ctx, store.GetArtifactParams{ID: a.ID, WorkspaceID: ws, Viewer: pageview.From(ctx).UserID})
		return err
	})
	if err != nil {
		cleanup()
		return out, err
	}
	if replacedKey != "" && s.Artifacts != nil && (snapKey == nil || *snapKey != replacedKey) {
		s.Artifacts.DeleteReviewSnapshot(ctx, replacedKey)
	}
	return out, nil
}
