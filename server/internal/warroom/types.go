package warroom

import (
	"context"
	"time"

	"github.com/google/uuid"
)

const (
	StatusDraft          = "draft"
	StatusQueued         = "queued"
	StatusBlindRunning   = "blind_running"
	StatusRedTeamRunning = "red_team_running"
	StatusSynthesizing   = "synthesizing"
	StatusReady          = "ready"
	StatusDecided        = "decided"
	StatusFailed         = "failed"

	PhaseBlind      = "blind"
	PhaseRedTeam    = "red_team"
	PhaseSynthesize = "synthesize"
	PhaseAll        = "all"

	DecisionOpen       = "open"
	DecisionDue        = "due"
	DecisionReviewed   = "reviewed"
	DecisionSuperseded = "superseded"

	OutcomeSucceeded = "succeeded"
	OutcomeMixed     = "mixed"
	OutcomeFailed    = "failed"

	MinPersonas               = 2
	MaxPersonas               = 6
	DefaultReviewIntervalDays = 90
	MinReviewIntervalDays     = 1
	MaxReviewIntervalDays     = 3650
)

// PersonaProfile is the snapshot of a persona participating in a War Room.
type PersonaProfile struct {
	ID           uuid.UUID `json:"id"`
	Name         string    `json:"name"`
	Color        string    `json:"color"`
	Role         string    `json:"role"`
	Instructions string    `json:"instructions"`
	Model        string    `json:"model"`
	Ephemeral    bool      `json:"ephemeral,omitempty"`
}

// EphemeralPersonaInput defines a session-scoped temporary persona for a War Room.
type EphemeralPersonaInput struct {
	ID           *uuid.UUID `json:"id,omitempty"`
	Name         string     `json:"name"`
	Role         string     `json:"role,omitempty"`
	Instructions string     `json:"instructions,omitempty"`
	Color        string     `json:"color,omitempty"`
	Model        string     `json:"model,omitempty"`
}

// SuggestPanelInput requests a generated panel of temporary personas for a decision prompt.
type SuggestPanelInput struct {
	Title          string `json:"title"`
	Prompt         string `json:"prompt"`
	ContextSummary string `json:"context_summary,omitempty"`
	Count          int    `json:"count,omitempty"`
	Preset         string `json:"preset,omitempty"`
	Model          string `json:"model,omitempty"`
}

// SuggestPanelResponse returns generated temporary personas for a War Room.
type SuggestPanelResponse struct {
	Personas []PersonaProfile `json:"personas"`
	Source   string           `json:"source"`
}

// PersonaPromptRequest is passed to a PersonaRunner for one deliberation step.
// In Phase "blind", SiblingEntries, AllBlindEntries, and AllRedTeamEntries are
// strictly nil so no persona can see another persona's blind position paper.
type PersonaPromptRequest struct {
	WorkspaceID       uuid.UUID      `json:"workspace_id"`
	UserID            uuid.UUID      `json:"user_id"`
	SessionID         uuid.UUID      `json:"session_id"`
	Phase             string         `json:"phase"` // "blind" | "red_team" | "synthesize"
	Persona           PersonaProfile `json:"persona"`
	Title             string         `json:"title"`
	Prompt            string         `json:"prompt"`
	ContextSummary    string         `json:"context_summary"`
	SiblingEntries    []Entry        `json:"sibling_entries,omitempty"`
	AllBlindEntries   []Entry        `json:"all_blind_entries,omitempty"`
	AllRedTeamEntries []Entry        `json:"all_red_team_entries,omitempty"`
}

// PersonaPromptResponse is the structured analytical output returned by a PersonaRunner.
type PersonaPromptResponse struct {
	Stance                string        `json:"stance"`
	ConfidencePct         int           `json:"confidence_pct"`
	Summary               string        `json:"summary"`
	BodyMarkdown          string        `json:"body_markdown"`
	Assumptions           []string      `json:"assumptions"`
	Risks                 []string      `json:"risks"`
	TargetEntryID         *uuid.UUID    `json:"target_entry_id,omitempty"`
	TargetPersona         string        `json:"target_persona,omitempty"`
	ModelUsed             string        `json:"model_used,omitempty"`
	ConsensusPoints       []string      `json:"consensus_points,omitempty"`
	TradeoffMatrix        []TradeoffRow `json:"tradeoff_matrix,omitempty"`
	SuggestedKillCriteria []string      `json:"suggested_kill_criteria,omitempty"`
}

// PersonaRunner executes one persona turn for blind, red_team, or synthesize phases.
type PersonaRunner func(ctx context.Context, req PersonaPromptRequest) (PersonaPromptResponse, error)

// TradeoffRow compares one candidate option in the War Room synthesis matrix.
type TradeoffRow struct {
	Option       string `json:"option"`
	Upside       string `json:"upside"`
	Downside     string `json:"downside"`
	Reversible   bool   `json:"reversible"`
	TimeToSignal string `json:"time_to_signal"`
}

// DissentItem records a minority or critical objection raised during deliberation.
type DissentItem struct {
	PersonaID     *uuid.UUID `json:"persona_id,omitempty"`
	PersonaName   string     `json:"persona_name"`
	PersonaColor  string     `json:"persona_color"`
	Stance        string     `json:"stance"`
	ConfidencePct int        `json:"confidence_pct"`
	Objection     string     `json:"objection"`
	KeyRisk       string     `json:"key_risk"`
}

// Synthesis is the structured Phase 3 output stored on a War Room session.
type Synthesis struct {
	RecommendedBet           string        `json:"recommended_bet"`
	RecommendedConfidencePct int           `json:"recommended_confidence_pct"`
	ConsensusPoints          []string      `json:"consensus_points"`
	TradeoffMatrix           []TradeoffRow `json:"tradeoff_matrix"`
	DissentRegister          []DissentItem `json:"dissent_register"`
	SuggestedKillCriteria    []string      `json:"suggested_kill_criteria"`
	SummaryMarkdown          string        `json:"summary_markdown"`
}

// Session represents a War Room deliberation session.
type Session struct {
	ID                uuid.UUID         `json:"id"`
	WorkspaceID       uuid.UUID         `json:"workspace_id"`
	UserID            uuid.UUID         `json:"user_id"`
	SpaceID           *uuid.UUID        `json:"space_id,omitempty"`
	Title             string            `json:"title"`
	Prompt            string            `json:"prompt"`
	ContextSummary    string            `json:"context_summary"`
	LinkedPaths       []string          `json:"linked_paths"`
	RepoURL           string            `json:"repo_url"`
	Status            string            `json:"status"`
	RequestedPhase    string            `json:"requested_phase,omitempty"`
	DefaultModel      string            `json:"default_model,omitempty"`
	PersonaModels     map[string]string `json:"persona_models,omitempty"`
	PersonaIDs        []uuid.UUID       `json:"persona_ids"`
	EphemeralPersonas []PersonaProfile  `json:"ephemeral_personas,omitempty"`
	Personas          []PersonaProfile  `json:"personas,omitempty"`
	Synthesis         *Synthesis        `json:"synthesis,omitempty"`
	ErrorMessage      string            `json:"error_message,omitempty"`
	CreatedAt         time.Time         `json:"created_at"`
	UpdatedAt         time.Time         `json:"updated_at"`
}

// Entry represents a single blind position paper or red-team critique.
type Entry struct {
	ID            uuid.UUID  `json:"id"`
	SessionID     uuid.UUID  `json:"session_id"`
	WorkspaceID   uuid.UUID  `json:"workspace_id"`
	PersonaID     *uuid.UUID `json:"persona_id,omitempty"`
	PersonaName   string     `json:"persona_name"`
	PersonaColor  string     `json:"persona_color"`
	PersonaRole   string     `json:"persona_role"`
	Phase         string     `json:"phase"`
	TargetEntryID *uuid.UUID `json:"target_entry_id,omitempty"`
	TargetPersona string     `json:"target_persona,omitempty"`
	Stance        string     `json:"stance"`
	ConfidencePct int        `json:"confidence_pct"`
	Summary       string     `json:"summary"`
	BodyMarkdown  string     `json:"body_markdown"`
	Assumptions   []string   `json:"assumptions"`
	Risks         []string   `json:"risks"`
	ModelUsed     string     `json:"model_used"`
	LatencyMs     int        `json:"latency_ms"`
	CreatedAt     time.Time  `json:"created_at"`
}

// SessionDetail bundles a War Room session with its personas, entries, and linked decisions.
type SessionDetail struct {
	Session         Session          `json:"session"`
	Personas        []PersonaProfile `json:"personas"`
	BlindEntries    []Entry          `json:"blind_entries"`
	RedTeamEntries  []Entry          `json:"red_team_entries"`
	LinkedDecisions []DecisionEntry  `json:"linked_decisions"`
}

// CreateSessionInput creates a new draft War Room session.
type CreateSessionInput struct {
	SpaceID           *uuid.UUID              `json:"space_id,omitempty"`
	Title             string                  `json:"title"`
	Prompt            string                  `json:"prompt"`
	ContextSummary    string                  `json:"context_summary,omitempty"`
	LinkedPaths       []string                `json:"linked_paths,omitempty"`
	RepoURL           string                  `json:"repo_url,omitempty"`
	DefaultModel      string                  `json:"default_model,omitempty"`
	PersonaModels     map[string]string       `json:"persona_models,omitempty"`
	PersonaIDs        []uuid.UUID             `json:"persona_ids,omitempty"`
	EphemeralPersonas []EphemeralPersonaInput `json:"ephemeral_personas,omitempty"`
}

// DecisionAlternative describes an alternative that was considered and not chosen.
type DecisionAlternative struct {
	Option string `json:"option"`
	Reason string `json:"reason,omitempty"`
}

// DecisionEntry is one calibrated decision in the Decision Ledger.
type DecisionEntry struct {
	ID                  uuid.UUID             `json:"id"`
	WorkspaceID         uuid.UUID             `json:"workspace_id"`
	UserID              uuid.UUID             `json:"user_id"`
	WarRoomSessionID    *uuid.UUID            `json:"war_room_session_id,omitempty"`
	SpaceID             *uuid.UUID            `json:"space_id,omitempty"`
	Title               string                `json:"title"`
	DecisionSummary     string                `json:"decision_summary"`
	ChosenOption        string                `json:"chosen_option"`
	Alternatives        []DecisionAlternative `json:"alternatives"`
	ConfidencePct       int                   `json:"confidence_pct"`
	KillCriteria        string                `json:"kill_criteria"`
	DissentSummary      string                `json:"dissent_summary"`
	KnowledgeArtifactID *uuid.UUID            `json:"knowledge_artifact_id,omitempty"`
	KnowledgePath       string                `json:"knowledge_path"`
	ReminderID          *uuid.UUID            `json:"reminder_id,omitempty"`
	ReviewIntervalDays  int                   `json:"review_interval_days"`
	ReviewDueAt         time.Time             `json:"review_due_at"`
	Status              string                `json:"status"`
	Outcome             string                `json:"outcome,omitempty"`
	OutcomeScore        *float64              `json:"outcome_score,omitempty"`
	OutcomeNotes        string                `json:"outcome_notes,omitempty"`
	PrescientPersonaIDs []uuid.UUID           `json:"prescient_persona_ids"`
	ReviewedAt          *time.Time            `json:"reviewed_at,omitempty"`
	CreatedAt           time.Time             `json:"created_at"`
	UpdatedAt           time.Time             `json:"updated_at"`
}

// CommitDecisionInput records a committed decision in the Calibrated Decision Ledger.
type CommitDecisionInput struct {
	SpaceID            *uuid.UUID            `json:"space_id,omitempty"`
	Title              string                `json:"title"`
	DecisionSummary    string                `json:"decision_summary"`
	ChosenOption       string                `json:"chosen_option,omitempty"`
	Alternatives       []DecisionAlternative `json:"alternatives,omitempty"`
	ConfidencePct      int                   `json:"confidence_pct"`
	KillCriteria       string                `json:"kill_criteria,omitempty"`
	DissentSummary     string                `json:"dissent_summary,omitempty"`
	ReviewIntervalDays int                   `json:"review_interval_days,omitempty"`
}

// RecordOutcomeInput grades a previously committed decision.
type RecordOutcomeInput struct {
	Outcome             string      `json:"outcome"` // "succeeded" | "mixed" | "failed"
	OutcomeNotes        string      `json:"outcome_notes,omitempty"`
	PrescientPersonaIDs []uuid.UUID `json:"prescient_persona_ids,omitempty"`
}

// CalibrationBucket aggregates reviewed decisions by stated confidence band.
type CalibrationBucket struct {
	Label            string  `json:"label"`
	MinPct           int     `json:"min_pct"`
	MaxPct           int     `json:"max_pct"`
	Count            int     `json:"count"`
	AvgConfidencePct float64 `json:"avg_confidence_pct"`
	ActualSuccessPct float64 `json:"actual_success_pct"`
}

// PersonaPrescienceStat tracks how often a persona was credited as prescient.
type PersonaPrescienceStat struct {
	PersonaID         uuid.UUID `json:"persona_id"`
	PersonaName       string    `json:"persona_name"`
	PersonaColor      string    `json:"persona_color"`
	PrescientCount    int       `json:"prescient_count"`
	ParticipatedCount int       `json:"participated_count"`
	PrescienceRate    float64   `json:"prescience_rate"`
}

// CalibrationStats summarizes Brier calibration and persona prescience across the ledger.
type CalibrationStats struct {
	TotalDecisions    int                     `json:"total_decisions"`
	ReviewedCount     int                     `json:"reviewed_count"`
	DueCount          int                     `json:"due_count"`
	OpenCount         int                     `json:"open_count"`
	AvgConfidencePct  float64                 `json:"avg_confidence_pct"`
	AvgOutcomeRate    float64                 `json:"avg_outcome_rate"`
	BrierScore        *float64                `json:"brier_score"`
	CalibrationGrade  string                  `json:"calibration_grade"`
	Buckets           []CalibrationBucket     `json:"buckets"`
	PersonaPrescience []PersonaPrescienceStat `json:"persona_prescience"`
}
