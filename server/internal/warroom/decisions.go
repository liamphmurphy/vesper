package warroom

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"sort"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/calendar"
)

// --- Calibrated Decision Ledger ---

// CommitDecision records a calibrated decision, optionally creates a Knowledge note
// under Decisions/<slug> and a Calendar Reminder at review_due_at, and marks any
// linked War Room session as decided.
func (s *Service) CommitDecision(ctx context.Context, ws, userID uuid.UUID, sessionID *uuid.UUID, in CommitDecisionInput) (DecisionEntry, error) {
	var zero DecisionEntry
	title := strings.TrimSpace(in.Title)
	if title == "" {
		return zero, apperr.Invalid("title", "is required")
	}
	summary := strings.TrimSpace(in.DecisionSummary)
	if summary == "" {
		return zero, apperr.Invalid("decision_summary", "is required")
	}
	if in.ConfidencePct < 1 || in.ConfidencePct > 99 {
		return zero, apperr.Invalid("confidence_pct", "must be between 1 and 99")
	}

	reviewDays := in.ReviewIntervalDays
	if reviewDays <= 0 {
		reviewDays = DefaultReviewIntervalDays
	}
	if reviewDays < MinReviewIntervalDays {
		reviewDays = MinReviewIntervalDays
	}
	if reviewDays > MaxReviewIntervalDays {
		reviewDays = MaxReviewIntervalDays
	}

	spaceID := in.SpaceID
	var linkedSession *Session
	if sessionID != nil && *sessionID != uuid.Nil {
		sess, err := s.getSessionRow(ctx, ws, userID, *sessionID)
		if err != nil {
			return zero, err
		}
		linkedSession = &sess
		if spaceID == nil {
			spaceID = sess.SpaceID
		}
	} else {
		sessionID = nil
	}

	now := time.Now().UTC()
	reviewDueAt := now.Add(time.Duration(reviewDays) * 24 * time.Hour)

	alts := in.Alternatives
	if alts == nil {
		alts = []DecisionAlternative{}
	}
	altsJSON, err := json.Marshal(alts)
	if err != nil {
		return zero, fmt.Errorf("marshal alternatives: %w", err)
	}

	chosenOption := strings.TrimSpace(in.ChosenOption)
	killCriteria := strings.TrimSpace(in.KillCriteria)
	dissentSummary := strings.TrimSpace(in.DissentSummary)

	var (
		knowledgeArtifactID *uuid.UUID
		knowledgePath       string
	)
	if s.Artifacts != nil {
		artID, artPath, err := s.createDecisionNote(ctx, ws, userID, sessionID, linkedSession, title, summary, chosenOption, alts, in.ConfidencePct, killCriteria, dissentSummary, reviewDueAt)
		if err != nil {
			return zero, fmt.Errorf("create decision knowledge note: %w", err)
		}
		knowledgeArtifactID = &artID
		knowledgePath = artPath
	}

	var reminderID *uuid.UUID
	if s.Calendar != nil {
		notes := fmt.Sprintf("Confidence: %d%%\nSummary: %s", in.ConfidencePct, summary)
		if killCriteria != "" {
			notes += "\nKill criteria: " + killCriteria
		}
		if knowledgePath != "" {
			notes += "\nKnowledge note: " + knowledgePath
		}
		rem, err := s.Calendar.CreateReminder(ctx, ws, userID, calendar.CreateReminderInput{
			ListName: "Decisions",
			Title:    "Review decision: " + title,
			Notes:    notes,
			DueAt:    &reviewDueAt,
			Priority: 5,
		})
		if err != nil {
			return zero, fmt.Errorf("create decision review reminder: %w", err)
		}
		rid := rem.ID
		reminderID = &rid
	}

	row := s.Pool.QueryRow(ctx, `
		INSERT INTO decision_ledger_entries (
			workspace_id, user_id, war_room_session_id, space_id, title,
			decision_summary, chosen_option, alternatives_json, confidence_pct,
			kill_criteria, dissent_summary, knowledge_artifact_id, knowledge_path,
			reminder_id, review_interval_days, review_due_at, status
		) VALUES (
			$1, $2, $3, $4, $5,
			$6, $7, $8, $9,
			$10, $11, $12, $13,
			$14, $15, $16, $17
		)
		RETURNING id, workspace_id, user_id, war_room_session_id, space_id, title,
		          decision_summary, chosen_option, alternatives_json, confidence_pct,
		          kill_criteria, dissent_summary, knowledge_artifact_id, knowledge_path,
		          reminder_id, review_interval_days, review_due_at, status,
		          outcome, outcome_score, outcome_notes, prescient_persona_ids,
		          reviewed_at, created_at, updated_at`,
		ws, userID, sessionID, spaceID, title,
		summary, chosenOption, altsJSON, in.ConfidencePct,
		killCriteria, dissentSummary, knowledgeArtifactID, knowledgePath,
		reminderID, reviewDays, reviewDueAt, DecisionOpen,
	)
	entry, err := scanDecision(row, now)
	if err != nil {
		return zero, err
	}

	if sessionID != nil {
		if err := s.setSessionStatus(ctx, ws, userID, *sessionID, StatusDecided, ""); err != nil {
			return zero, err
		}
	}

	return entry, nil
}

// GetDecision returns a single Decision Ledger entry with dynamic due status.
func (s *Service) GetDecision(ctx context.Context, ws, userID, decisionID uuid.UUID) (DecisionEntry, error) {
	row := s.Pool.QueryRow(ctx, `
		SELECT id, workspace_id, user_id, war_room_session_id, space_id, title,
		       decision_summary, chosen_option, alternatives_json, confidence_pct,
		       kill_criteria, dissent_summary, knowledge_artifact_id, knowledge_path,
		       reminder_id, review_interval_days, review_due_at, status,
		       outcome, outcome_score, outcome_notes, prescient_persona_ids,
		       reviewed_at, created_at, updated_at
		FROM decision_ledger_entries
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		decisionID, ws, userID)
	entry, err := scanDecision(row, time.Now().UTC())
	if errors.Is(err, pgx.ErrNoRows) {
		return DecisionEntry{}, apperr.ErrNotFound
	}
	return entry, err
}

// ListDecisions lists decisions filtered by "all" (or ""), "due", "open", "reviewed",
// or "superseded". Open decisions whose review_due_at <= now() are returned with status "due".
func (s *Service) ListDecisions(ctx context.Context, ws, userID uuid.UUID, statusFilter string) ([]DecisionEntry, error) {
	filter := strings.ToLower(strings.TrimSpace(statusFilter))
	if filter == "" {
		filter = "all"
	}

	var (
		where string
		order string
	)
	switch filter {
	case "all":
		where = ""
		order = "ORDER BY created_at DESC"
	case DecisionDue:
		where = "AND ((status = 'open' AND review_due_at <= now()) OR status = 'due')"
		order = "ORDER BY review_due_at ASC"
	case DecisionOpen:
		where = "AND status = 'open' AND review_due_at > now()"
		order = "ORDER BY review_due_at ASC"
	case DecisionReviewed:
		where = "AND status = 'reviewed'"
		order = "ORDER BY reviewed_at DESC NULLS LAST, updated_at DESC"
	case DecisionSuperseded:
		where = "AND status = 'superseded'"
		order = "ORDER BY updated_at DESC"
	default:
		return nil, apperr.Invalid("status", "must be all, due, open, reviewed, or superseded")
	}

	query := fmt.Sprintf(`
		SELECT id, workspace_id, user_id, war_room_session_id, space_id, title,
		       decision_summary, chosen_option, alternatives_json, confidence_pct,
		       kill_criteria, dissent_summary, knowledge_artifact_id, knowledge_path,
		       reminder_id, review_interval_days, review_due_at, status,
		       outcome, outcome_score, outcome_notes, prescient_persona_ids,
		       reviewed_at, created_at, updated_at
		FROM decision_ledger_entries
		WHERE workspace_id = $1 AND user_id = $2 %s
		%s`, where, order)

	rows, err := s.Pool.Query(ctx, query, ws, userID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	now := time.Now().UTC()
	out := []DecisionEntry{}
	for rows.Next() {
		d, err := scanDecision(rows, now)
		if err != nil {
			return nil, err
		}
		out = append(out, d)
	}
	return out, rows.Err()
}

// ListDueDecisions returns open decisions whose review_due_at <= now().
func (s *Service) ListDueDecisions(ctx context.Context, ws, userID uuid.UUID) ([]DecisionEntry, error) {
	return s.ListDecisions(ctx, ws, userID, DecisionDue)
}

// RecordOutcome grades a decision ("succeeded" -> 1.0, "mixed" -> 0.5, "failed" -> 0.0),
// marks it reviewed, records prescient personas, and completes any linked Calendar Reminder.
func (s *Service) RecordOutcome(ctx context.Context, ws, userID, decisionID uuid.UUID, in RecordOutcomeInput) (DecisionEntry, error) {
	var zero DecisionEntry
	outcome := strings.ToLower(strings.TrimSpace(in.Outcome))
	var score float64
	switch outcome {
	case OutcomeSucceeded:
		score = 1.0
	case OutcomeMixed:
		score = 0.5
	case OutcomeFailed:
		score = 0.0
	default:
		return zero, apperr.Invalid("outcome", "must be succeeded, mixed, or failed")
	}

	prescient := dedupeUUIDs(in.PrescientPersonaIDs)
	now := time.Now().UTC()

	row := s.Pool.QueryRow(ctx, `
		UPDATE decision_ledger_entries
		SET outcome = $4,
		    outcome_score = $5,
		    outcome_notes = $6,
		    prescient_persona_ids = $7,
		    status = $8,
		    reviewed_at = $9,
		    updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING id, workspace_id, user_id, war_room_session_id, space_id, title,
		          decision_summary, chosen_option, alternatives_json, confidence_pct,
		          kill_criteria, dissent_summary, knowledge_artifact_id, knowledge_path,
		          reminder_id, review_interval_days, review_due_at, status,
		          outcome, outcome_score, outcome_notes, prescient_persona_ids,
		          reviewed_at, created_at, updated_at`,
		decisionID, ws, userID,
		outcome, score, strings.TrimSpace(in.OutcomeNotes), prescient,
		DecisionReviewed, now,
	)
	entry, err := scanDecision(row, now)
	if errors.Is(err, pgx.ErrNoRows) {
		return zero, apperr.ErrNotFound
	}
	if err != nil {
		return zero, err
	}

	if s.Calendar != nil && entry.ReminderID != nil {
		if _, err := s.Calendar.CompleteReminder(ctx, ws, userID, *entry.ReminderID, true); err != nil && !errors.Is(err, apperr.ErrNotFound) {
			return zero, fmt.Errorf("complete decision review reminder: %w", err)
		}
	}

	return entry, nil
}

// GetCalibrationStats computes Brier calibration score, confidence-band buckets,
// and the persona prescience leaderboard over the user's Decision Ledger.
func (s *Service) GetCalibrationStats(ctx context.Context, ws, userID uuid.UUID) (CalibrationStats, error) {
	rows, err := s.Pool.Query(ctx, `
		SELECT d.confidence_pct, d.status, d.review_due_at, d.outcome_score,
		       d.prescient_persona_ids, COALESCE(w.persona_ids, '{}'::uuid[])
		FROM decision_ledger_entries d
		LEFT JOIN war_room_sessions w ON w.id = d.war_room_session_id
		WHERE d.workspace_id = $1 AND d.user_id = $2`, ws, userID)
	if err != nil {
		return CalibrationStats{}, err
	}
	defer rows.Close()

	now := time.Now().UTC()
	var (
		total        int
		reviewed     int
		due          int
		open         int
		sumConf      float64
		sumOutcome   float64
		sumBrier     float64
		prescientCnt = map[uuid.UUID]int{}
		participCnt  = map[uuid.UUID]int{}
		personaSet   = map[uuid.UUID]struct{}{}
	)

	type bucketAcc struct {
		label      string
		minPct     int
		maxPct     int
		count      int
		sumConf    float64
		sumOutcome float64
	}
	below50 := bucketAcc{label: "<50%", minPct: 1, maxPct: 49}
	stdBuckets := []bucketAcc{
		{label: "50-59%", minPct: 50, maxPct: 59},
		{label: "60-69%", minPct: 60, maxPct: 69},
		{label: "70-79%", minPct: 70, maxPct: 79},
		{label: "80-89%", minPct: 80, maxPct: 89},
		{label: "90-99%", minPct: 90, maxPct: 99},
	}

	for rows.Next() {
		var (
			confPct      int
			status       string
			reviewDueAt  time.Time
			outcomeScore *float64
			prescientIDs []uuid.UUID
			sessionPIDs  []uuid.UUID
		)
		if err := rows.Scan(&confPct, &status, &reviewDueAt, &outcomeScore, &prescientIDs, &sessionPIDs); err != nil {
			return CalibrationStats{}, err
		}
		total++
		effStatus := effectiveDecisionStatus(status, reviewDueAt, now)
		switch effStatus {
		case DecisionDue:
			due++
		case DecisionOpen:
			open++
		case DecisionReviewed:
			reviewed++
		}

		if effStatus == DecisionReviewed && outcomeScore != nil {
			p := float64(confPct) / 100.0
			o := *outcomeScore
			diff := p - o
			sumConf += float64(confPct)
			sumOutcome += o
			sumBrier += diff * diff

			if confPct < 50 {
				below50.count++
				below50.sumConf += float64(confPct)
				below50.sumOutcome += o
			} else {
				for i := range stdBuckets {
					if confPct >= stdBuckets[i].minPct && confPct <= stdBuckets[i].maxPct {
						stdBuckets[i].count++
						stdBuckets[i].sumConf += float64(confPct)
						stdBuckets[i].sumOutcome += o
						break
					}
				}
			}

			seenSession := map[uuid.UUID]bool{}
			for _, pid := range sessionPIDs {
				if !seenSession[pid] {
					seenSession[pid] = true
					participCnt[pid]++
					personaSet[pid] = struct{}{}
				}
			}
			seenPrescient := map[uuid.UUID]bool{}
			for _, pid := range prescientIDs {
				if !seenPrescient[pid] {
					seenPrescient[pid] = true
					prescientCnt[pid]++
					personaSet[pid] = struct{}{}
					if !seenSession[pid] {
						participCnt[pid]++
					}
				}
			}
		}
	}
	if err := rows.Err(); err != nil {
		return CalibrationStats{}, err
	}

	stats := CalibrationStats{
		TotalDecisions:    total,
		ReviewedCount:     reviewed,
		DueCount:          due,
		OpenCount:         open,
		CalibrationGrade:  "Insufficient Data",
		Buckets:           []CalibrationBucket{},
		PersonaPrescience: []PersonaPrescienceStat{},
	}

	if reviewed > 0 {
		brier := sumBrier / float64(reviewed)
		stats.BrierScore = &brier
		stats.AvgConfidencePct = round2(sumConf / float64(reviewed))
		stats.AvgOutcomeRate = round4(sumOutcome / float64(reviewed))
		stats.CalibrationGrade = gradeBrier(brier)
	}

	if below50.count > 0 {
		stats.Buckets = append(stats.Buckets, CalibrationBucket{
			Label:            below50.label,
			MinPct:           below50.minPct,
			MaxPct:           below50.maxPct,
			Count:            below50.count,
			AvgConfidencePct: round2(below50.sumConf / float64(below50.count)),
			ActualSuccessPct: round2((below50.sumOutcome / float64(below50.count)) * 100.0),
		})
	}
	for _, b := range stdBuckets {
		cb := CalibrationBucket{
			Label:  b.label,
			MinPct: b.minPct,
			MaxPct: b.maxPct,
			Count:  b.count,
		}
		if b.count > 0 {
			cb.AvgConfidencePct = round2(b.sumConf / float64(b.count))
			cb.ActualSuccessPct = round2((b.sumOutcome / float64(b.count)) * 100.0)
		}
		stats.Buckets = append(stats.Buckets, cb)
	}

	if len(personaSet) > 0 {
		allIDs := make([]uuid.UUID, 0, len(personaSet))
		for id := range personaSet {
			allIDs = append(allIDs, id)
		}
		profiles, err := s.loadPersonas(ctx, ws, userID, allIDs)
		if err != nil {
			return CalibrationStats{}, err
		}
		byID := make(map[uuid.UUID]PersonaProfile, len(profiles))
		for _, p := range profiles {
			byID[p.ID] = p
		}

		for _, pid := range allIDs {
			name := "Former Persona"
			color := "#6366f1"
			if p, ok := byID[pid]; ok {
				name = p.Name
				color = p.Color
			}
			pc := prescientCnt[pid]
			part := participCnt[pid]
			rate := 0.0
			if part > 0 {
				rate = round4(float64(pc) / float64(part))
			}
			stats.PersonaPrescience = append(stats.PersonaPrescience, PersonaPrescienceStat{
				PersonaID:         pid,
				PersonaName:       name,
				PersonaColor:      color,
				PrescientCount:    pc,
				ParticipatedCount: part,
				PrescienceRate:    rate,
			})
		}
		sort.Slice(stats.PersonaPrescience, func(i, j int) bool {
			a, b := stats.PersonaPrescience[i], stats.PersonaPrescience[j]
			if a.PrescientCount != b.PrescientCount {
				return a.PrescientCount > b.PrescientCount
			}
			if a.PrescienceRate != b.PrescienceRate {
				return a.PrescienceRate > b.PrescienceRate
			}
			return a.PersonaName < b.PersonaName
		})
	}

	return stats, nil
}
