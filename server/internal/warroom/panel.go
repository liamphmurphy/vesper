package warroom

import (
	"context"
	"fmt"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

var ephemeralPalette = []string{
	"#6366f1", // indigo
	"#ec4899", // pink
	"#14b8a6", // teal
	"#f59e0b", // amber
	"#8b5cf6", // violet
	"#0ea5e9", // sky
}

func normalizeEphemeralPersonas(in []EphemeralPersonaInput) ([]PersonaProfile, error) {
	if len(in) == 0 {
		return []PersonaProfile{}, nil
	}
	out := make([]PersonaProfile, 0, len(in))
	seenNames := make(map[string]bool, len(in))
	for i, raw := range in {
		name := strings.TrimSpace(raw.Name)
		if name == "" {
			return nil, apperr.Invalid("ephemeral_personas", "each temporary persona requires a name")
		}
		key := strings.ToLower(name)
		if seenNames[key] {
			return nil, apperr.Invalid("ephemeral_personas", "duplicate temporary persona name %q", name)
		}
		seenNames[key] = true

		id := uuid.New()
		if raw.ID != nil && *raw.ID != uuid.Nil {
			id = *raw.ID
		}
		color := strings.TrimSpace(raw.Color)
		if color == "" {
			color = ephemeralPalette[i%len(ephemeralPalette)]
		}
		role := strings.TrimSpace(raw.Role)
		if role == "" {
			role = "Ad-hoc Panelist"
		}
		out = append(out, PersonaProfile{
			ID:           id,
			Name:         name,
			Color:        color,
			Role:         role,
			Instructions: strings.TrimSpace(raw.Instructions),
			Model:        strings.TrimSpace(raw.Model),
			Ephemeral:    true,
		})
	}
	return out, nil
}

func combineSessionPersonas(saved, ephemeral []PersonaProfile) []PersonaProfile {
	out := make([]PersonaProfile, 0, len(saved)+len(ephemeral))
	out = append(out, saved...)
	for _, ep := range ephemeral {
		ep.Ephemeral = true
		out = append(out, ep)
	}
	return out
}

// SuggestPanel generates 2-6 temporary personas tailored to a decision prompt.
// If Service.PanelSuggester is configured and succeeds, its result is used;
// otherwise DefaultSuggestPanel produces a domain-aware, orthogonally-incentivized panel.
func (s *Service) SuggestPanel(ctx context.Context, ws, userID uuid.UUID, in SuggestPanelInput) (SuggestPanelResponse, error) {
	title := strings.TrimSpace(in.Title)
	prompt := strings.TrimSpace(in.Prompt)
	if title == "" && prompt == "" {
		return SuggestPanelResponse{}, apperr.Invalid("prompt", "title or prompt is required to generate a panel")
	}
	count := in.Count
	if count == 0 {
		count = 4
	}
	if count < MinPersonas {
		count = MinPersonas
	}
	if count > MaxPersonas {
		count = MaxPersonas
	}
	in.Title = title
	in.Prompt = prompt
	in.ContextSummary = strings.TrimSpace(in.ContextSummary)
	in.Count = count
	in.Preset = strings.ToLower(strings.TrimSpace(in.Preset))
	in.Model = strings.TrimSpace(in.Model)

	if s.PanelSuggester != nil {
		profiles, source, err := s.PanelSuggester(ctx, ws, userID, in)
		if err == nil && len(profiles) >= MinPersonas {
			if len(profiles) > count {
				profiles = profiles[:count]
			}
			for i := range profiles {
				profiles[i].Ephemeral = true
				if profiles[i].ID == uuid.Nil {
					profiles[i].ID = uuid.New()
				}
				if strings.TrimSpace(profiles[i].Color) == "" {
					profiles[i].Color = ephemeralPalette[i%len(ephemeralPalette)]
				}
				if strings.TrimSpace(profiles[i].Model) == "" && in.Model != "" {
					profiles[i].Model = in.Model
				}
			}
			if source == "" {
				source = "llm"
			}
			return SuggestPanelResponse{Personas: profiles, Source: source}, nil
		}
	}

	return SuggestPanelResponse{
		Personas: DefaultSuggestPanel(in),
		Source:   "heuristic",
	}, nil
}

type panelArchetype struct {
	name         string
	role         string
	instructions string
}

// DefaultSuggestPanel produces a deterministic, orthogonally-incentivized panel of
// temporary personas based on preset and prompt domain keywords.
func DefaultSuggestPanel(in SuggestPanelInput) []PersonaProfile {
	count := in.Count
	if count < MinPersonas {
		count = 4
	}
	if count > MaxPersonas {
		count = MaxPersonas
	}

	preset := strings.ToLower(strings.TrimSpace(in.Preset))
	if preset == "" {
		preset = inferPanelPreset(in.Title + " " + in.Prompt + " " + in.ContextSummary)
	}

	var archetypes []panelArchetype
	switch preset {
	case "architecture", "engineering":
		archetypes = []panelArchetype{
			{
				name:         "Staff Systems Architect",
				role:         "architecture",
				instructions: "Focus on long-term maintainability, failure modes, data consistency, and reversibility. Push back on premature complexity.",
			},
			{
				name:         "Pragmatic Tech Lead",
				role:         "pragmatic",
				instructions: "Optimize for shipping velocity, smallest viable slice, and team cognitive load. Challenge gold-plating and over-engineering.",
			},
			{
				name:         "Security & Reliability Reviewer",
				role:         "security",
				instructions: "Hunt for blast-radius risks, auth/permission edge cases, migration hazards, and operational toil under failure.",
			},
			{
				name:         "Skeptical On-Call Engineer",
				role:         "skeptic",
				instructions: "Ask how this breaks at 3am, how we debug it, how we roll it back, and what hidden dependencies it introduces.",
			},
			{
				name:         "Performance & Cost Analyst",
				role:         "finance",
				instructions: "Evaluate latency budgets, infrastructure cost at 10x scale, and resource contention.",
			},
			{
				name:         "API & DX Advocate",
				role:         "product",
				instructions: "Champion clean ergonomics, backwards compatibility, and low friction for future callers.",
			},
		}
	case "product", "strategy":
		archetypes = []panelArchetype{
			{
				name:         "Customer Advocate",
				role:         "product",
				instructions: "Anchor ruthlessly on user pain, adoption friction, and whether this solves a real job-to-be-done.",
			},
			{
				name:         "Skeptical CFO",
				role:         "finance",
				instructions: "Scrutinize opportunity cost, ROI, payback period, and what we must stop doing to fund this bet.",
			},
			{
				name:         "Growth & GTM Strategist",
				role:         "growth",
				instructions: "Evaluate positioning, distribution, competitive differentiation, and time-to-signal in the market.",
			},
			{
				name:         "Pre-Mortem Red Teamer",
				role:         "skeptic",
				instructions: "Assume this bet failed 12 months from now and work backwards to expose the most likely fatal assumptions.",
			},
			{
				name:         "Execution Lead",
				role:         "pragmatic",
				instructions: "Stress-test scope, sequencing, dependencies, and what a 2-week validation experiment looks like.",
			},
			{
				name:         "Long-Term Visionary",
				role:         "visionary",
				instructions: "Check whether this compounds into a durable moat or paints us into a local-optimum corner.",
			},
		}
	case "red_team", "adversarial":
		archetypes = []panelArchetype{
			{
				name:         "Steelman Advocate",
				role:         "advocate",
				instructions: "Make the strongest, most charitable case for the proposal and identify the exact conditions where it wins big.",
			},
			{
				name:         "Ruthless Devil's Advocate",
				role:         "skeptic",
				instructions: "Attack the weakest unstated assumptions, second-order effects, and optimistic estimates.",
			},
			{
				name:         "Risk & Downside Auditor",
				role:         "security",
				instructions: "Focus on irreversible downsides, tail risks, compliance/trust failures, and concrete kill criteria.",
			},
			{
				name:         "Outside Base-Rate Analyst",
				role:         "analyst",
				instructions: "Ignore narrative charm; argue from outside-view base rates, historical analogues, and empirical evidence.",
			},
			{
				name:         "Resource-Constrained Operator",
				role:         "pragmatic",
				instructions: "Assume half the budget and half the time; propose the stripped-down alternative that captures 80% of the value.",
			},
			{
				name:         "Stakeholder Critic",
				role:         "product",
				instructions: "Represent the people who will be annoyed, disrupted, or left behind by this decision.",
			},
		}
	default:
		archetypes = []panelArchetype{
			{
				name:         "Strategic Optimist",
				role:         "visionary",
				instructions: "Identify the highest-upside path, asymmetric opportunities, and what bold execution could unlock.",
			},
			{
				name:         "Ruthless Skeptic",
				role:         "skeptic",
				instructions: "Expose hidden assumptions, optimism bias, and the sharpest reasons this could fail.",
			},
			{
				name:         "Pragmatic Operator",
				role:         "pragmatic",
				instructions: "Focus on execution reality, reversibility, smallest testable step, and clear kill criteria.",
			},
			{
				name:         "Risk & Tradeoff Analyst",
				role:         "analyst",
				instructions: "Weigh opportunity cost, second-order consequences, and compare against doing nothing or a simpler alternative.",
			},
			{
				name:         "End-User Advocate",
				role:         "product",
				instructions: "Evaluate the real-world experience and friction for the people impacted by this decision.",
			},
			{
				name:         "Long-Horizon Reviewer",
				role:         "architecture",
				instructions: "Judge how this decision will age in 1-3 years and what lock-in or technical/organizational debt it creates.",
			},
		}
	}

	subject := strings.TrimSpace(in.Title)
	if subject == "" {
		subject = "this decision"
	}

	out := make([]PersonaProfile, 0, count)
	for i := 0; i < count && i < len(archetypes); i++ {
		a := archetypes[i]
		out = append(out, PersonaProfile{
			ID:           uuid.New(),
			Name:         a.name,
			Color:        ephemeralPalette[i%len(ephemeralPalette)],
			Role:         a.role,
			Instructions: fmt.Sprintf("%s Focus specifically on: %s.", a.instructions, subject),
			Model:        in.Model,
			Ephemeral:    true,
		})
	}
	return out
}

func inferPanelPreset(text string) string {
	lower := strings.ToLower(text)
	archHits := 0
	for _, kw := range []string{"architecture", "database", "postgres", "sqlite", "microservice", "api", "migration", "schema", "cache", "queue", "kubernetes", "latency", "throughput", "deploy", "backend", "infra", "refactor"} {
		if strings.Contains(lower, kw) {
			archHits++
		}
	}
	prodHits := 0
	for _, kw := range []string{"pricing", "launch", "customer", "market", "roadmap", "feature", "revenue", "growth", "churn", "onboarding", "enterprise", "tier", "product", "gtm"} {
		if strings.Contains(lower, kw) {
			prodHits++
		}
	}
	if archHits >= 2 && archHits >= prodHits {
		return "architecture"
	}
	if prodHits >= 2 {
		return "product"
	}
	return "general"
}
