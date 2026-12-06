package prgates

import "strings"

// MaxSkipReasonLength bounds the quoted request recorded with skipped gates.
const MaxSkipReasonLength = 500

// SkippedGateSummary labels each gate the person asked to skip.
const SkippedGateSummary = "Skipped at the person's request"

// WithGatesSkipped returns the policy to run when the person asked to skip the
// PR quality gates for one push, and the IDs of the enabled gates it skips.
// Only the secrets and forbidden-pattern scan still runs: it takes
// milliseconds, and a credential pushed to GitHub can't be taken back.
// Enforcement settings are kept so a failed scan still blocks the push.
func (p Policy) WithGatesSkipped() (Policy, []string) {
	var skipped []string
	for _, id := range p.EnabledGateIDs() {
		if id != GateNoSecretsAndPatterns {
			skipped = append(skipped, id)
		}
	}
	run := p
	run.PRContract = false
	run.CleanWorktree = false
	run.DiffBudget = false
	run.TestPaired = false
	run.Build = false
	run.Lint = false
	run.Tests = false
	run.CodegenSync = false
	run.NoUnwiredExports = false
	return run, skipped
}

// MarkGatesSkipped records that the person asked to skip the gates in ids,
// quoting reason, and adds a skipped check for each in catalog order.
func (r *Report) MarkGatesSkipped(reason string, ids []string) {
	r.GatesSkipped = true
	r.SkipReason = ClipSkipReason(reason)
	byID := map[string]GateDescriptor{}
	for _, g := range Catalog().Gates {
		byID[g.ID] = g
	}
	for _, id := range ids {
		d := byID[id]
		r.SetCheck(GateResult{
			ID:       id,
			Name:     d.Name,
			Tier:     d.Tier,
			Category: d.Category,
			Status:   StatusSkipped,
			Summary:  SkippedGateSummary,
		})
	}
}

// ClipSkipReason trims reason and bounds it to MaxSkipReasonLength runes.
func ClipSkipReason(reason string) string {
	reason = strings.TrimSpace(reason)
	if r := []rune(reason); len(r) > MaxSkipReasonLength {
		return string(r[:MaxSkipReasonLength])
	}
	return reason
}
