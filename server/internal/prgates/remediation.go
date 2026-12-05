package prgates

import (
	"fmt"
	"strings"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

const remediationDetailMaxBytes = 2000

// RemediationTarget identifies one push request whose PR quality gates failed.
type RemediationTarget struct {
	Repository string
	Branch     string
	Title      string
	Draft      bool
	Report     Report
}

// CanAutoRemediate reports whether a failed gate report is safe and eligible
// for bounded automatic follow-up remediation. Modifying .vesper/gates.yaml or
// violating repository gate storage policy always requires human review and
// never triggers an automatic retry loop.
func CanAutoRemediate(rep Report) bool {
	if rep.Status != StatusFailed || rep.FailedCount == 0 {
		return false
	}
	if rep.ConfigModified {
		return false
	}
	hasFailedCheck := false
	for _, ch := range rep.Checks {
		if ch.Status != StatusFailed {
			continue
		}
		if ch.ID == GateStoragePolicy {
			return false
		}
		hasFailedCheck = true
	}
	return hasFailedCheck
}

// FormatRemediationPrompt builds a focused, harness-agnostic follow-up prompt
// instructing the coding persona to fix failed PR quality gates on the target
// branch(es), re-run run_pr_gates, and call request_push again.
func FormatRemediationPrompt(targets []RemediationTarget, attempt, maxAttempts int, automatic bool) (string, error) {
	var failedTargets []RemediationTarget
	for _, t := range targets {
		if t.Report.Status != StatusFailed {
			continue
		}
		hasFailure := false
		for _, ch := range t.Report.Checks {
			if ch.Status == StatusFailed {
				hasFailure = true
				break
			}
		}
		if hasFailure {
			failedTargets = append(failedTargets, t)
		}
	}
	if len(failedTargets) == 0 {
		return "", apperr.Conflict("no failed PR quality gates are recorded to remediate")
	}

	var b strings.Builder
	if automatic {
		if attempt > 0 && maxAttempts > 0 {
			fmt.Fprintf(&b, "(Vesper: this is an automatic PR gate remediation follow-up, attempt %d of %d, not a message from the person.)\n\n", attempt, maxAttempts)
		} else {
			b.WriteString("(Vesper: this is an automatic PR gate remediation follow-up, not a message from the person.)\n\n")
		}
		b.WriteString("PR quality gates failed while staging your push request. Fix every failing gate listed below and re-submit the push request.\n")
	} else {
		t0 := failedTargets[0]
		if len(failedTargets) == 1 && strings.TrimSpace(t0.Branch) != "" {
			fmt.Fprintf(&b, "Fix the failed PR quality gates for branch `%s`", strings.TrimSpace(t0.Branch))
			if strings.TrimSpace(t0.Repository) != "" {
				fmt.Fprintf(&b, " in `%s`", strings.TrimSpace(t0.Repository))
			}
			b.WriteString(".\n")
		} else {
			b.WriteString("Fix the failed PR quality gates listed below.\n")
		}
	}

	for idx, t := range failedTargets {
		b.WriteByte('\n')
		branch := strings.TrimSpace(t.Branch)
		if branch == "" {
			branch = "(unknown branch)"
		}
		if len(failedTargets) > 1 {
			fmt.Fprintf(&b, "## %d. Branch `%s`", idx+1, branch)
		} else {
			fmt.Fprintf(&b, "## Branch `%s`", branch)
		}
		if repo := strings.TrimSpace(t.Repository); repo != "" {
			fmt.Fprintf(&b, " (%s)", repo)
		}
		b.WriteByte('\n')
		if title := strings.TrimSpace(t.Title); title != "" {
			fmt.Fprintf(&b, "PR title: %s\n", title)
		}
		if t.Report.ConfigModified {
			b.WriteString("Warning: `.vesper/gates.yaml` was modified in this branch. Do not weaken or bypass repository gate rules; only edit it if the person explicitly asked.\n")
		}
		n := 0
		for _, ch := range t.Report.Checks {
			if ch.Status != StatusFailed {
				continue
			}
			n++
			name := strings.TrimSpace(ch.Name)
			if name == "" {
				name = ch.ID
			}
			fmt.Fprintf(&b, "\n%d. **%s** (`%s`)\n", n, name, ch.ID)
			if cmd := strings.TrimSpace(ch.Command); cmd != "" {
				fmt.Fprintf(&b, "   - Command: `%s`\n", cmd)
			}
			if sum := strings.TrimSpace(ch.Summary); sum != "" {
				fmt.Fprintf(&b, "   - Summary: %s\n", sum)
			}
			if detail := ClipTail(ch.Detail, remediationDetailMaxBytes); detail != "" {
				b.WriteString("   - Output:\n```text\n")
				b.WriteString(detail)
				b.WriteString("\n```\n")
			}
		}
	}

	b.WriteString("\n## Remediation steps\n")
	if len(failedTargets) == 1 && strings.TrimSpace(failedTargets[0].Branch) != "" {
		fmt.Fprintf(&b, "1. Check out `%s` in the target repository checkout and fix the root cause of every failed gate above (never weaken or tamper with `.vesper/gates.yaml`).\n", strings.TrimSpace(failedTargets[0].Branch))
	} else {
		b.WriteString("1. Check out each branch above in its repository checkout and fix the root cause of every failed gate (never weaken or tamper with `.vesper/gates.yaml`).\n")
	}
	b.WriteString("2. Commit all changes cleanly so the working tree has no uncommitted edits or stray untracked files.\n")
	b.WriteString("3. Run `run_pr_gates` (passing `branch`, `title`, and `body`) to verify all gates pass before requesting a push.\n")
	b.WriteString("4. Once `run_pr_gates` passes, call `request_push` targeting the same branch so Vesper supersedes the blocked request and stages the updated commit.\n")
	b.WriteString("5. If a gate failure genuinely requires human input or cannot be resolved safely, explain why clearly to the person instead of calling `request_push`.\n")
	return b.String(), nil
}
