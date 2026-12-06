package agentapi

import (
	"context"
	"encoding/json"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/runs"
)

// MockupCard is the body of a ```mockup fence: the chat draws that version
// natively with Approve and Request changes (macos ChatEmbeds/MockupCardView).
type MockupCard struct {
	ArtifactID uuid.UUID `json:"artifact_id"`
	VersionID  uuid.UUID `json:"version_id"`
	Title      string    `json:"title"`
}

// mockupCardFence is the card exactly as the persona pastes it into its reply.
func mockupCardFence(card MockupCard) (string, error) {
	raw, err := json.Marshal(card)
	if err != nil {
		return "", err
	}
	return "```mockup\n" + string(raw) + "\n```", nil
}

// createChatMockup is create_mockup in a chat: the reply carries it as a card
// for the person to decide on in place.
func createChatMockup(ctx context.Context, d Deps, c agents.Caller, scope *chatScope, in MockupIn, id *uuid.UUID) (any, error) {
	out, err := d.Runs.CreateChatMockup(ctx, c, runs.ChatMockup{
		ChatID: scope.ChatID,
		Title:  strings.TrimSpace(in.Title), SVG: in.SVG, Note: strings.TrimSpace(in.Note), MockupID: id,
	})
	if err != nil {
		return nil, err
	}
	card, err := mockupCardFence(MockupCard{ArtifactID: out.Artifact.ID, VersionID: out.Version.ID, Title: out.Artifact.Title})
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"artifact_id": out.Artifact.ID, "version_id": out.Version.ID, "version": out.Version.Label,
		"review_state": artifacts.ReviewPending, "state": "created", "card": card,
		"tell_the_person": "Put card in your reply exactly as given (a ```mockup fence): the chat shows this version there for the person to approve or request changes on. " +
			"Their decision reaches you with their next message. To revise, call create_mockup with this mockup_id and post the new card.",
	}, nil
}
