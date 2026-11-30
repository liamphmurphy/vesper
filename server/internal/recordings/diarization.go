package recordings

import (
	"context"
	"encoding/json"
	"errors"
	"math"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

// DefaultVoiceprintMatchThreshold is the minimum cosine similarity required to
// automatically bind an acoustic speaker cluster to a saved voiceprint.
const DefaultVoiceprintMatchThreshold = 0.78

// SpeakerVoiceprint is a durable user-owned speaker embedding used for local
// on-device speaker diarization and automatic attendee binding.
type SpeakerVoiceprint struct {
	ID          uuid.UUID `json:"id"`
	WorkspaceID uuid.UUID `json:"workspace_id"`
	UserID      uuid.UUID `json:"user_id"`
	SpeakerName string    `json:"speaker_name"`
	Email       string    `json:"email,omitempty"`
	Embedding   []float64 `json:"embedding"`
	SampleCount int       `json:"sample_count"`
	CreatedAt   time.Time `json:"created_at"`
	UpdatedAt   time.Time `json:"updated_at"`
}

// UpsertVoiceprintInput enrolls or updates a speaker's voiceprint embedding.
type UpsertVoiceprintInput struct {
	SpeakerName string    `json:"speaker_name"`
	Email       string    `json:"email,omitempty"`
	Embedding   []float64 `json:"embedding"`
}

// SpeakerClusterInput describes one acoustic speaker cluster detected during a meeting.
type SpeakerClusterInput struct {
	ClusterLabel   string    `json:"cluster_label"`
	Embedding      []float64 `json:"embedding,omitempty"`
	ExplicitName   string    `json:"explicit_name,omitempty"`
	Email          string    `json:"email,omitempty"`
	SaveVoiceprint bool      `json:"save_voiceprint,omitempty"`
}

// MatchSpeakersInput binds acoustic speaker clusters to voiceprints, attendee hints, or explicit names.
type MatchSpeakersInput struct {
	Clusters      []SpeakerClusterInput `json:"clusters"`
	AttendeeHints []MeetingAttendee     `json:"attendee_hints,omitempty"`
	Threshold     float64               `json:"threshold,omitempty"`
}

// MatchedSpeaker reports how a single cluster label was resolved.
type MatchedSpeaker struct {
	ClusterLabel string  `json:"cluster_label"`
	SpeakerName  string  `json:"speaker_name"`
	Source       string  `json:"source"` // "explicit", "voiceprint", "attendee", or "unmatched"
	Similarity   float64 `json:"similarity,omitempty"`
	VoiceprintID string  `json:"voiceprint_id,omitempty"`
	Enrolled     bool    `json:"enrolled,omitempty"`
}

// MatchSpeakersResult returns the updated recording and cluster resolution details.
type MatchSpeakersResult struct {
	Recording  Recording         `json:"recording"`
	Matches    []MatchedSpeaker  `json:"matches"`
	SpeakerMap map[string]string `json:"speaker_map"`
}

const voiceprintColumns = `
	id, workspace_id, user_id, speaker_name, email, embedding_json, sample_count, created_at, updated_at`

func scanVoiceprint(row pgx.Row) (SpeakerVoiceprint, error) {
	var (
		vp     SpeakerVoiceprint
		embRaw []byte
	)
	err := row.Scan(
		&vp.ID,
		&vp.WorkspaceID,
		&vp.UserID,
		&vp.SpeakerName,
		&vp.Email,
		&embRaw,
		&vp.SampleCount,
		&vp.CreatedAt,
		&vp.UpdatedAt,
	)
	if err != nil {
		if errors.Is(err, pgx.ErrNoRows) {
			return SpeakerVoiceprint{}, apperr.ErrNotFound
		}
		return SpeakerVoiceprint{}, err
	}
	if len(embRaw) > 0 {
		_ = json.Unmarshal(embRaw, &vp.Embedding)
	}
	if vp.Embedding == nil {
		vp.Embedding = []float64{}
	}
	return vp, nil
}

// CosineSimilarity computes the cosine similarity between two equal-length vectors.
func CosineSimilarity(a, b []float64) float64 {
	if len(a) == 0 || len(a) != len(b) {
		return 0
	}
	var dot, normA, normB float64
	for i := range a {
		if math.IsNaN(a[i]) || math.IsInf(a[i], 0) || math.IsNaN(b[i]) || math.IsInf(b[i], 0) {
			return 0
		}
		dot += a[i] * b[i]
		normA += a[i] * a[i]
		normB += b[i] * b[i]
	}
	if normA == 0 || normB == 0 {
		return 0
	}
	return dot / (math.Sqrt(normA) * math.Sqrt(normB))
}

func validateEmbedding(emb []float64) error {
	if len(emb) == 0 {
		return apperr.Invalid("embedding", "must not be empty")
	}
	var normSq float64
	for _, v := range emb {
		if math.IsNaN(v) || math.IsInf(v, 0) {
			return apperr.Invalid("embedding", "must contain finite numbers")
		}
		normSq += v * v
	}
	if normSq == 0 {
		return apperr.Invalid("embedding", "must not be the zero vector")
	}
	return nil
}

// ListVoiceprints returns all saved speaker voiceprints for (ws, user).
func (s *Service) ListVoiceprints(ctx context.Context, ws, user uuid.UUID) ([]SpeakerVoiceprint, error) {
	rows, err := s.Pool.Query(ctx,
		"SELECT "+voiceprintColumns+" FROM speaker_voiceprints WHERE workspace_id = $1 AND user_id = $2 ORDER BY updated_at DESC, speaker_name ASC",
		ws, user,
	)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := []SpeakerVoiceprint{}
	for rows.Next() {
		vp, err := scanVoiceprint(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, vp)
	}
	return out, rows.Err()
}

// UpsertVoiceprint creates a new voiceprint or updates an existing one using a
// running weighted average over sample_count.
func (s *Service) UpsertVoiceprint(ctx context.Context, ws, user uuid.UUID, in UpsertVoiceprintInput) (SpeakerVoiceprint, error) {
	var saved SpeakerVoiceprint
	err := pgx.BeginFunc(ctx, s.Pool, func(tx pgx.Tx) error {
		var txErr error
		saved, txErr = upsertVoiceprintTx(ctx, tx, ws, user, in)
		return txErr
	})
	return saved, err
}

func upsertVoiceprintTx(ctx context.Context, tx pgx.Tx, ws, user uuid.UUID, in UpsertVoiceprintInput) (SpeakerVoiceprint, error) {
	name := strings.TrimSpace(in.SpeakerName)
	if name == "" || len(name) > 120 {
		return SpeakerVoiceprint{}, apperr.Invalid("speaker_name", "must be between 1 and 120 characters")
	}
	if err := validateEmbedding(in.Embedding); err != nil {
		return SpeakerVoiceprint{}, err
	}
	email := strings.TrimSpace(in.Email)

	existing, err := scanVoiceprint(tx.QueryRow(ctx,
		"SELECT "+voiceprintColumns+" FROM speaker_voiceprints WHERE workspace_id = $1 AND user_id = $2 AND speaker_name = $3 FOR UPDATE",
		ws, user, name,
	))
	if err != nil && !errors.Is(err, apperr.ErrNotFound) {
		return SpeakerVoiceprint{}, err
	}

	if errors.Is(err, apperr.ErrNotFound) {
		embJSON, err := json.Marshal(in.Embedding)
		if err != nil {
			return SpeakerVoiceprint{}, err
		}
		return scanVoiceprint(tx.QueryRow(ctx, `
			INSERT INTO speaker_voiceprints (
				workspace_id, user_id, speaker_name, email, embedding_json, sample_count
			) VALUES ($1, $2, $3, $4, $5, 1)
			RETURNING `+voiceprintColumns,
			ws, user, name, email, embJSON,
		))
	}

	nextCount := 1
	nextEmb := make([]float64, len(in.Embedding))
	if len(existing.Embedding) == len(in.Embedding) && existing.SampleCount >= 1 {
		nextCount = existing.SampleCount + 1
		wOld := float64(existing.SampleCount)
		denom := float64(nextCount)
		for i := range in.Embedding {
			nextEmb[i] = (existing.Embedding[i]*wOld + in.Embedding[i]) / denom
		}
	} else {
		copy(nextEmb, in.Embedding)
	}
	if email == "" {
		email = existing.Email
	}
	embJSON, err := json.Marshal(nextEmb)
	if err != nil {
		return SpeakerVoiceprint{}, err
	}
	return scanVoiceprint(tx.QueryRow(ctx, `
		UPDATE speaker_voiceprints
		SET email = $4,
		    embedding_json = $5,
		    sample_count = $6,
		    updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING `+voiceprintColumns,
		existing.ID, ws, user, email, embJSON, nextCount,
	))
}

// DeleteVoiceprint removes a saved voiceprint owned by (ws, user).
func (s *Service) DeleteVoiceprint(ctx context.Context, ws, user, id uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx,
		"DELETE FROM speaker_voiceprints WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
		id, ws, user,
	)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// MatchSpeakers matches acoustic speaker clusters against saved voiceprints (cosine
// similarity >= 0.78 by default), falls back to unmatched attendee hints or explicit
// names, atomically relabels transcript segments, rebuilds transcript_text, sets
// diarization_status = "matched", and optionally enrolls confirmed voiceprints.
func (s *Service) MatchSpeakers(ctx context.Context, ws, user, recordingID uuid.UUID, in MatchSpeakersInput) (MatchSpeakersResult, error) {
	threshold := in.Threshold
	if threshold <= 0 || threshold > 1 {
		threshold = DefaultVoiceprintMatchThreshold
	}

	voiceprints, err := s.ListVoiceprints(ctx, ws, user)
	if err != nil {
		return MatchSpeakersResult{}, err
	}

	var result MatchSpeakersResult
	err = pgx.BeginFunc(ctx, s.Pool, func(tx pgx.Tx) error {
		cur, err := scanRecording(tx.QueryRow(ctx,
			"SELECT "+recordingColumns+" FROM meeting_recordings WHERE id = $1 AND workspace_id = $2 AND user_id = $3 FOR UPDATE",
			recordingID, ws, user,
		))
		if err != nil {
			return err
		}

		// Merge attendee hints with recording's existing attendees.
		attendees := normalizeAttendees(append(append([]MeetingAttendee{}, in.AttendeeHints...), cur.Attendees...))
		if len(in.AttendeeHints) > 0 && len(cur.Attendees) == 0 {
			cur.Attendees = normalizeAttendees(in.AttendeeHints)
		}

		// Track already assigned names so attendee fallback assigns distinct people.
		usedNames := map[string]bool{}
		for _, c := range in.Clusters {
			if name := strings.TrimSpace(c.ExplicitName); name != "" {
				usedNames[strings.ToLower(name)] = true
			}
		}

		speakerMap := map[string]string{}
		if cur.SpeakerMap != nil {
			for k, v := range cur.SpeakerMap {
				speakerMap[k] = v
			}
		}

		matches := make([]MatchedSpeaker, 0, len(in.Clusters))
		for _, cluster := range in.Clusters {
			label := strings.TrimSpace(cluster.ClusterLabel)
			if label == "" {
				continue
			}

			ms := MatchedSpeaker{
				ClusterLabel: label,
				SpeakerName:  label,
				Source:       "unmatched",
			}

			// 1. Explicit name takes highest precedence.
			if explicit := strings.TrimSpace(cluster.ExplicitName); explicit != "" {
				ms.SpeakerName = explicit
				ms.Source = "explicit"
			} else if len(cluster.Embedding) > 0 {
				// 2. Cosine similarity match against saved voiceprints.
				var bestVP *SpeakerVoiceprint
				bestSim := 0.0
				for i := range voiceprints {
					sim := CosineSimilarity(cluster.Embedding, voiceprints[i].Embedding)
					if sim >= threshold && sim > bestSim {
						bestSim = sim
						bestVP = &voiceprints[i]
					}
				}
				if bestVP != nil {
					ms.SpeakerName = bestVP.SpeakerName
					ms.Source = "voiceprint"
					ms.Similarity = bestSim
					ms.VoiceprintID = bestVP.ID.String()
					usedNames[strings.ToLower(bestVP.SpeakerName)] = true
				}
			}

			// 3. Fallback to first unmatched attendee hint.
			if ms.Source == "unmatched" {
				for _, att := range attendees {
					candidate := strings.TrimSpace(att.Name)
					if candidate == "" {
						candidate = strings.TrimSpace(att.Email)
					}
					if candidate == "" || usedNames[strings.ToLower(candidate)] {
						continue
					}
					ms.SpeakerName = candidate
					ms.Source = "attendee"
					usedNames[strings.ToLower(candidate)] = true
					break
				}
			}

			if ms.Source != "unmatched" && ms.SpeakerName != "" {
				speakerMap[label] = ms.SpeakerName
			}

			// Optional voiceprint enrollment for confirmed matches with an embedding.
			if cluster.SaveVoiceprint && len(cluster.Embedding) > 0 && ms.Source != "unmatched" && ms.SpeakerName != "" {
				email := strings.TrimSpace(cluster.Email)
				if email == "" {
					for _, att := range attendees {
						if strings.EqualFold(strings.TrimSpace(att.Name), ms.SpeakerName) {
							email = strings.TrimSpace(att.Email)
							break
						}
					}
				}
				vp, vpErr := upsertVoiceprintTx(ctx, tx, ws, user, UpsertVoiceprintInput{
					SpeakerName: ms.SpeakerName,
					Email:       email,
					Embedding:   cluster.Embedding,
				})
				if vpErr != nil {
					return vpErr
				}
				ms.VoiceprintID = vp.ID.String()
				ms.Enrolled = true
			}

			matches = append(matches, ms)
		}

		// Atomically rename matching transcript segments and rebuild transcript_text.
		for i := range cur.Segments {
			if mapped, ok := speakerMap[strings.TrimSpace(cur.Segments[i].Speaker)]; ok && mapped != "" {
				cur.Segments[i].Speaker = mapped
			}
		}
		cur.TranscriptText = FormatTranscript(cur.Segments)
		cur.SpeakerMap = speakerMap
		cur.DiarizationStatus = DiarizationMatched

		segJSON, err := json.Marshal(cur.Segments)
		if err != nil {
			return err
		}
		mapJSON, err := json.Marshal(cur.SpeakerMap)
		if err != nil {
			return err
		}
		attJSON, err := json.Marshal(cur.Attendees)
		if err != nil {
			return err
		}

		updated, err := scanRecording(tx.QueryRow(ctx, `
			UPDATE meeting_recordings
			SET speaker_map_json = $4,
			    diarization_status = $5,
			    segments_json = $6,
			    transcript_text = $7,
			    attendees_json = $8,
			    updated_at = now()
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3
			RETURNING `+recordingColumns,
			recordingID, ws, user, mapJSON, cur.DiarizationStatus, segJSON, cur.TranscriptText, attJSON,
		))
		if err != nil {
			return err
		}

		result = MatchSpeakersResult{
			Recording:  updated,
			Matches:    matches,
			SpeakerMap: updated.SpeakerMap,
		}
		return nil
	})
	return result, err
}
