package warroom

import (
	"context"
	"fmt"
	"hash/fnv"
	"math"
	"regexp"
	"sort"
	"strings"

	"github.com/google/uuid"
)

// --- Deterministic Offline Analytical Runner & Synthesis ---

type personaLens struct {
	name          string
	stancePrefix  string
	baseConf      int
	assumption    string
	secondAssump  string
	primaryRisk   string
	secondaryRisk string
	critiqueAngle string
}

var analyticalLenses = []personaLens{
	{
		name:          "Systems & Architecture",
		stancePrefix:  "Stage an incremental architectural migration with clear rollback seams",
		baseConf:      74,
		assumption:    "Core interfaces can be isolated behind a versioned adapter before full cutover.",
		secondAssump:  "Operational telemetry is sufficient to detect regressions within 24 hours.",
		primaryRisk:   "Hidden coupling across data stores could turn a partial rollout into a dual-write outage.",
		secondaryRisk: "Long-lived migration shims add permanent maintenance drag if sunset criteria are vague.",
		critiqueAngle: "underestimates integration blast radius and rollback latency",
	},
	{
		name:          "Risk & Adversarial Security",
		stancePrefix:  "Delay irreversible commitment until failure modes and blast radius are bounded",
		baseConf:      62,
		assumption:    "Worst-case failure cost outweighs a 2–4 week delay in shipping the full change.",
		secondAssump:  "A small canary cohort will surface edge-case failure modes before general release.",
		primaryRisk:   "Optimistic tail-risk estimates mask correlated failures under peak load.",
		secondaryRisk: "Bypassing guardrails for speed creates compliance and trust debt that compounds.",
		critiqueAngle: "treats tail risks as independent and lacks explicit abort thresholds",
	},
	{
		name:          "Product Velocity & Customer Impact",
		stancePrefix:  "Ship the narrowest reversible slice now to capture real user signal",
		baseConf:      79,
		assumption:    "User behavior will invalidate at least one upfront assumption within two weeks.",
		secondAssump:  "Time-to-learning is the binding constraint rather than upfront polish.",
		primaryRisk:   "Over-engineering before validation burns runway on the wrong problem.",
		secondaryRisk: "Delaying feedback lets competitors or internal workarounds entrench.",
		critiqueAngle: "over-indexes on theoretical perfection at the expense of empirical learning speed",
	},
	{
		name:          "Economics & Capital Efficiency",
		stancePrefix:  "Cap upfront spend and tie phase-2 investment to measurable unit-economics gates",
		baseConf:      69,
		assumption:    "Expected value is positive only if ongoing maintenance cost stays below 15% of team capacity.",
		secondAssump:  "Opportunity cost of displacing roadmap work is accurately priced.",
		primaryRisk:   "Sunk-cost momentum will keep funding the initiative even after ROI turns negative.",
		secondaryRisk: "Unmeasured operational overhead erodes margin faster than headline gains.",
		critiqueAngle: "ignores opportunity cost and lacks a hard budget stop-loss",
	},
}

func selectLens(p PersonaProfile) personaLens {
	combined := strings.ToLower(p.Name + " " + p.Role + " " + p.Instructions)
	switch {
	case containsAny(combined, "security", "risk", "skeptic", "audit", "red", "legal", "compliance", "cautious"):
		return analyticalLenses[1]
	case containsAny(combined, "product", "growth", "customer", "ux", "design", "speed", "founder", "pm"):
		return analyticalLenses[2]
	case containsAny(combined, "finance", "cfo", "cost", "econ", "budget", "roi", "capital", "pricing"):
		return analyticalLenses[3]
	case containsAny(combined, "arch", "system", "infra", "eng", "platform", "sre", "scale", "tech"):
		return analyticalLenses[0]
	default:
		h := fnv.New32a()
		_, _ = h.Write([]byte(p.ID.String() + ":" + p.Name))
		return analyticalLenses[int(h.Sum32())%len(analyticalLenses)]
	}
}

// DefaultPersonaRunner provides the deterministic offline persona-differentiated
// analytical runner when no live LLM model is attached or reachable.
func DefaultPersonaRunner(ctx context.Context, req PersonaPromptRequest) (PersonaPromptResponse, error) {
	return defaultPersonaRunner(ctx, req)
}

func defaultPersonaRunner(ctx context.Context, req PersonaPromptRequest) (PersonaPromptResponse, error) {
	if err := ctx.Err(); err != nil {
		return PersonaPromptResponse{}, err
	}
	lens := selectLens(req.Persona)
	const modelUsed = "deterministic-warroom-v1"

	switch req.Phase {
	case PhaseBlind:
		h := fnv.New32a()
		_, _ = h.Write([]byte(req.SessionID.String() + ":" + req.Persona.ID.String()))
		jitter := int(h.Sum32()%9) - 4 // -4..+4
		conf := clampInt(lens.baseConf+jitter, 45, 92)
		stance := fmt.Sprintf("%s for %q", lens.stancePrefix, req.Title)
		summary := fmt.Sprintf("%s (%s) recommends: %s (confidence %d%%).", req.Persona.Name, lens.name, lens.stancePrefix, conf)
		assumptions := []string{
			lens.assumption,
			lens.secondAssump,
		}
		risks := []string{
			lens.primaryRisk,
			lens.secondaryRisk,
		}
		var md strings.Builder
		fmt.Fprintf(&md, "### Position — %s (%s)\n\n", req.Persona.Name, lens.name)
		fmt.Fprintf(&md, "**Stance:** %s\n\n", stance)
		fmt.Fprintf(&md, "**Prompt under review:** %s\n\n", req.Prompt)
		if strings.TrimSpace(req.ContextSummary) != "" {
			fmt.Fprintf(&md, "**Context factored in:** %s\n\n", req.ContextSummary)
		}
		md.WriteString("#### Key Assumptions\n")
		for _, a := range assumptions {
			fmt.Fprintf(&md, "- %s\n", a)
		}
		md.WriteString("\n#### Primary Failure Modes\n")
		for _, r := range risks {
			fmt.Fprintf(&md, "- %s\n", r)
		}
		return PersonaPromptResponse{
			Stance:        stance,
			ConfidencePct: conf,
			Summary:       summary,
			BodyMarkdown:  md.String(),
			Assumptions:   assumptions,
			Risks:         risks,
			ModelUsed:     modelUsed,
		}, nil

	case PhaseRedTeam:
		var target *Entry
		if len(req.SiblingEntries) > 0 {
			// Target the highest-confidence sibling entry (most exposed to overconfidence).
			bestIdx := 0
			for i := 1; i < len(req.SiblingEntries); i++ {
				if req.SiblingEntries[i].ConfidencePct > req.SiblingEntries[bestIdx].ConfidencePct {
					bestIdx = i
				}
			}
			t := req.SiblingEntries[bestIdx]
			target = &t
		}
		var (
			targetID      *uuid.UUID
			targetPersona string
			weakPoint     = "its unstated core assumption"
			targetConf    = 70
		)
		if target != nil {
			tid := target.ID
			targetID = &tid
			targetPersona = target.PersonaName
			targetConf = target.ConfidencePct
			if len(target.Assumptions) > 0 {
				weakPoint = target.Assumptions[0]
			} else if target.Summary != "" {
				weakPoint = target.Summary
			}
		}
		stance := fmt.Sprintf("Challenge %s's position: %s", targetPersona, lens.critiqueAngle)
		conf := clampInt(lens.baseConf-3, 40, 88)
		summary := fmt.Sprintf("%s red-teams %s (%d%% confidence): %s.", req.Persona.Name, targetPersona, targetConf, lens.critiqueAngle)
		assumptions := []string{
			fmt.Sprintf("If %q fails in practice, %s's plan has no low-cost recovery path.", weakPoint, targetPersona),
		}
		risks := []string{
			fmt.Sprintf("Adopting %s's recommendation at %d%% confidence risks %s", targetPersona, targetConf, strings.ToLower(lens.primaryRisk)),
			lens.secondaryRisk,
		}
		var md strings.Builder
		fmt.Fprintf(&md, "### Red-Team Critique — %s challenging %s\n\n", req.Persona.Name, targetPersona)
		fmt.Fprintf(&md, "**Targeted Assumption:** %s\n\n", weakPoint)
		fmt.Fprintf(&md, "**Core Objection:** From the %s lens, %s's proposal %s.\n\n", lens.name, targetPersona, lens.critiqueAngle)
		fmt.Fprintf(&md, "**Stress-Test Risk:** %s\n", risks[0])
		return PersonaPromptResponse{
			Stance:        stance,
			ConfidencePct: conf,
			Summary:       summary,
			BodyMarkdown:  md.String(),
			Assumptions:   assumptions,
			Risks:         risks,
			TargetEntryID: targetID,
			TargetPersona: targetPersona,
			ModelUsed:     modelUsed,
		}, nil

	default: // PhaseSynthesize
		avgConf := 65
		if len(req.AllBlindEntries) > 0 {
			sum := 0
			for _, e := range req.AllBlindEntries {
				sum += e.ConfidencePct
			}
			avgConf = clampInt(sum/len(req.AllBlindEntries)-3, 50, 90)
		}
		summary := fmt.Sprintf("Synthesized %d blind position papers and %d red-team critiques for %q.",
			len(req.AllBlindEntries), len(req.AllRedTeamEntries), req.Title)
		return PersonaPromptResponse{
			Stance:        fmt.Sprintf("Proceed with a time-boxed, reversible pilot for %q gated by explicit kill criteria", req.Title),
			ConfidencePct: avgConf,
			Summary:       summary,
			BodyMarkdown:  summary,
			ModelUsed:     modelUsed,
		}, nil
	}
}

func buildSynthesis(
	sess Session,
	profiles []PersonaProfile,
	blindEntries []Entry,
	redTeamEntries []Entry,
	synthResp *PersonaPromptResponse,
) Synthesis {
	// Sort a copy of blind entries by confidence descending to identify lead vs. dissenting views.
	sortedBlind := cloneEntries(blindEntries)
	sort.SliceStable(sortedBlind, func(i, j int) bool {
		if sortedBlind[i].ConfidencePct != sortedBlind[j].ConfidencePct {
			return sortedBlind[i].ConfidencePct > sortedBlind[j].ConfidencePct
		}
		return sortedBlind[i].PersonaName < sortedBlind[j].PersonaName
	})

	sumConf := 0
	for _, e := range blindEntries {
		sumConf += e.ConfidencePct
	}
	avgConf := 65
	if len(blindEntries) > 0 {
		// Apply a slight epistemic humility discount when red-team critiques exist.
		discount := 0
		if len(redTeamEntries) > 0 {
			discount = 3
		}
		avgConf = clampInt(sumConf/len(blindEntries)-discount, 1, 99)
	}

	recommendedBet := ""
	if synthResp != nil && strings.TrimSpace(synthResp.Stance) != "" {
		recommendedBet = strings.TrimSpace(synthResp.Stance)
	} else if len(sortedBlind) > 0 {
		recommendedBet = sortedBlind[0].Stance
	}
	if synthResp != nil && synthResp.ConfidencePct >= 1 && synthResp.ConfidencePct <= 99 {
		avgConf = synthResp.ConfidencePct
	}

	var consensus []string
	if synthResp != nil {
		consensus = cleanStringSlice(synthResp.ConsensusPoints)
	}
	if len(consensus) == 0 {
		consensus = []string{
			fmt.Sprintf("All %d personas independently evaluated %q before cross-examination.", len(blindEntries), sess.Title),
		}
		if len(blindEntries) > 0 {
			consensus = append(consensus, "Reversible staging and explicit observability reduce downside exposure.")
		}
		if len(redTeamEntries) > 0 {
			consensus = append(consensus, fmt.Sprintf("%d adversarial red-team critiques surfaced concrete pre-commit kill criteria.", len(redTeamEntries)))
		}
	}

	var tradeoffs []TradeoffRow
	if synthResp != nil && len(synthResp.TradeoffMatrix) > 0 {
		for _, row := range synthResp.TradeoffMatrix {
			if strings.TrimSpace(row.Option) == "" {
				continue
			}
			tradeoffs = append(tradeoffs, row)
		}
	}
	if len(tradeoffs) == 0 {
		tradeoffs = make([]TradeoffRow, 0, len(sortedBlind))
		for i, e := range sortedBlind {
			downside := "Execution and coordination risk."
			if len(e.Risks) > 0 {
				downside = e.Risks[0]
			}
			upside := e.Summary
			if upside == "" {
				upside = e.Stance
			}
			tradeoffs = append(tradeoffs, TradeoffRow{
				Option:       fmt.Sprintf("%s's proposal: %s", e.PersonaName, e.Stance),
				Upside:       upside,
				Downside:     downside,
				Reversible:   i == 0 || strings.Contains(strings.ToLower(e.Stance), "reversible") || strings.Contains(strings.ToLower(e.Stance), "incremental") || strings.Contains(strings.ToLower(e.Stance), "pilot"),
				TimeToSignal: "2–4 weeks",
			})
		}
	}

	dissent := make([]DissentItem, 0, len(redTeamEntries))
	for _, rt := range redTeamEntries {
		keyRisk := ""
		if len(rt.Risks) > 0 {
			keyRisk = rt.Risks[0]
		}
		dissent = append(dissent, DissentItem{
			PersonaID:     rt.PersonaID,
			PersonaName:   rt.PersonaName,
			PersonaColor:  rt.PersonaColor,
			Stance:        rt.Stance,
			ConfidencePct: rt.ConfidencePct,
			Objection:     rt.Summary,
			KeyRisk:       keyRisk,
		})
	}
	if len(dissent) == 0 && len(sortedBlind) > 1 {
		last := sortedBlind[len(sortedBlind)-1]
		keyRisk := ""
		if len(last.Risks) > 0 {
			keyRisk = last.Risks[0]
		}
		dissent = append(dissent, DissentItem{
			PersonaID:     last.PersonaID,
			PersonaName:   last.PersonaName,
			PersonaColor:  last.PersonaColor,
			Stance:        last.Stance,
			ConfidencePct: last.ConfidencePct,
			Objection:     last.Summary,
			KeyRisk:       keyRisk,
		})
	}

	var killCriteria []string
	if synthResp != nil {
		killCriteria = cleanStringSlice(synthResp.SuggestedKillCriteria)
	}
	if len(killCriteria) == 0 {
		killCriteria = []string{}
		seenKill := map[string]bool{}
		for _, rt := range redTeamEntries {
			for _, r := range rt.Risks {
				if r != "" && !seenKill[r] && len(killCriteria) < 4 {
					seenKill[r] = true
					killCriteria = append(killCriteria, "Abort or roll back if: "+r)
				}
			}
		}
		if len(killCriteria) == 0 {
			for _, b := range blindEntries {
				for _, r := range b.Risks {
					if r != "" && !seenKill[r] && len(killCriteria) < 3 {
						seenKill[r] = true
						killCriteria = append(killCriteria, "Abort or roll back if: "+r)
					}
				}
			}
		}
	}

	var md strings.Builder
	fmt.Fprintf(&md, "## War Room Synthesis — %s\n\n", sess.Title)
	fmt.Fprintf(&md, "**Recommended Bet (%d%% confidence):** %s\n\n", avgConf, recommendedBet)
	if synthResp != nil && strings.TrimSpace(synthResp.BodyMarkdown) != "" {
		fmt.Fprintf(&md, "%s\n\n", strings.TrimSpace(synthResp.BodyMarkdown))
	}
	md.WriteString("### Consensus Points\n")
	for _, c := range consensus {
		fmt.Fprintf(&md, "- %s\n", c)
	}
	if len(dissent) > 0 {
		md.WriteString("\n### Dissent Register\n")
		for _, d := range dissent {
			fmt.Fprintf(&md, "- **%s (%d%%):** %s\n", d.PersonaName, d.ConfidencePct, d.Objection)
		}
	}
	if len(killCriteria) > 0 {
		md.WriteString("\n### Suggested Kill Criteria\n")
		for _, k := range killCriteria {
			fmt.Fprintf(&md, "- %s\n", k)
		}
	}

	return Synthesis{
		RecommendedBet:           recommendedBet,
		RecommendedConfidencePct: avgConf,
		ConsensusPoints:          consensus,
		TradeoffMatrix:           tradeoffs,
		DissentRegister:          dissent,
		SuggestedKillCriteria:    killCriteria,
		SummaryMarkdown:          md.String(),
	}
}

// --- Small Utility Helpers ---

func gradeBrier(brier float64) string {
	switch {
	case brier <= 0.10:
		return "Oracle"
	case brier <= 0.18:
		return "Well-Calibrated"
	case brier <= 0.25:
		return "Fair"
	default:
		return "Overconfident"
	}
}

func dedupeUUIDs(in []uuid.UUID) []uuid.UUID {
	if len(in) == 0 {
		return []uuid.UUID{}
	}
	out := make([]uuid.UUID, 0, len(in))
	seen := make(map[uuid.UUID]struct{}, len(in))
	for _, id := range in {
		if id == uuid.Nil {
			continue
		}
		if _, ok := seen[id]; ok {
			continue
		}
		seen[id] = struct{}{}
		out = append(out, id)
	}
	return out
}

func cleanStringSlice(in []string) []string {
	if len(in) == 0 {
		return []string{}
	}
	out := make([]string, 0, len(in))
	for _, s := range in {
		if t := strings.TrimSpace(s); t != "" {
			out = append(out, t)
		}
	}
	return out
}

func cloneEntry(e Entry) Entry {
	cp := e
	if e.PersonaID != nil {
		id := *e.PersonaID
		cp.PersonaID = &id
	}
	if e.TargetEntryID != nil {
		id := *e.TargetEntryID
		cp.TargetEntryID = &id
	}
	cp.Assumptions = append([]string{}, e.Assumptions...)
	cp.Risks = append([]string{}, e.Risks...)
	return cp
}

func cloneEntries(in []Entry) []Entry {
	out := make([]Entry, len(in))
	for i, e := range in {
		out[i] = cloneEntry(e)
	}
	return out
}

var nonSlugChars = regexp.MustCompile(`[^a-z0-9]+`)

func slugify(s string) string {
	s = strings.ToLower(strings.TrimSpace(s))
	s = nonSlugChars.ReplaceAllString(s, "-")
	s = strings.Trim(s, "-")
	if s == "" {
		return "decision"
	}
	if len(s) > 80 {
		s = strings.TrimRight(s[:80], "-")
	}
	return s
}

func containsAny(s string, subs ...string) bool {
	for _, sub := range subs {
		if strings.Contains(s, sub) {
			return true
		}
	}
	return false
}

func clampInt(v, lo, hi int) int {
	if v < lo {
		return lo
	}
	if v > hi {
		return hi
	}
	return v
}

func round2(v float64) float64 {
	return math.Round(v*100) / 100
}

func round4(v float64) float64 {
	return math.Round(v*10000) / 10000
}
