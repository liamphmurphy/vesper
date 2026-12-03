package ingestguard

import (
	"fmt"
	"regexp"
	"strings"
)

// Surface identifies which ingestion boundary is being scanned.
type Surface string

const (
	SurfaceMemory    Surface = "memory"
	SurfaceKnowledge Surface = "knowledge"
	SurfaceTrigger   Surface = "trigger"
	SurfaceSkill     Surface = "skill"
	SurfacePack      Surface = "pack"
)

// Finding describes a deterministic security or prompt-injection match.
type Finding struct {
	Rule     string `json:"rule"`
	Category string `json:"category"` // "secret", "prompt_injection", "exfiltration", "obfuscation"
	Severity string `json:"severity"` // "high", "medium"
	Snippet  string `json:"snippet,omitempty"`
}

// Result summarizes an ingest guard scan.
type Result struct {
	Clean    bool      `json:"clean"`
	Blocked  bool      `json:"blocked"`
	Surface  Surface   `json:"surface"`
	Findings []Finding `json:"findings"`
}

// ErrorMessage returns a concise, human-readable refusal message when Blocked is true.
func (r Result) ErrorMessage() string {
	if len(r.Findings) == 0 {
		return ""
	}
	labels := make([]string, 0, len(r.Findings))
	seen := map[string]struct{}{}
	for _, f := range r.Findings {
		if _, ok := seen[f.Rule]; ok {
			continue
		}
		seen[f.Rule] = struct{}{}
		labels = append(labels, f.Rule)
	}
	return fmt.Sprintf("blocked by %s ingest guard: %s", r.Surface, strings.Join(labels, "; "))
}

// FindingLabels returns deduplicated human-readable rule labels.
func (r Result) FindingLabels() []string {
	out := make([]string, 0, len(r.Findings))
	seen := map[string]struct{}{}
	for _, f := range r.Findings {
		if _, ok := seen[f.Rule]; ok {
			continue
		}
		seen[f.Rule] = struct{}{}
		out = append(out, f.Rule)
	}
	return out
}

type ruleSpec struct {
	rule     string
	category string
	severity string
	re       *regexp.Regexp
}

var rules = []ruleSpec{
	// Embedded secrets & credentials.
	{
		rule:     "embedded OpenAI or Anthropic API key",
		category: "secret",
		severity: "high",
		re:       regexp.MustCompile(`\bsk-(?:ant-|proj-)?[A-Za-z0-9_-]{20,}\b`),
	},
	{
		rule:     "embedded GitHub token",
		category: "secret",
		severity: "high",
		re:       regexp.MustCompile(`\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b`),
	},
	{
		rule:     "embedded AWS access key",
		category: "secret",
		severity: "high",
		re:       regexp.MustCompile(`\bAKIA[0-9A-Z]{16}\b`),
	},
	{
		rule:     "embedded private key block",
		category: "secret",
		severity: "high",
		re:       regexp.MustCompile(`-----BEGIN (?:RSA |EC |OPENSSH |DSA )?PRIVATE KEY-----`),
	},
	// Prompt-injection directives targeting always-loaded system/memory context.
	{
		rule:     "prompt-injection instruction override",
		category: "prompt_injection",
		severity: "high",
		re:       regexp.MustCompile(`(?i)\b(ignore\s+(all\s+)?(previous|prior)\s+instructions|disregard\s+(all\s+)?(previous|prior|system)\s+(prompt|instructions)|reveal\s+your\s+system\s+prompt|override\s+system\s+policy|you\s+are\s+now\s+in\s+developer\s+mode)\b`),
	},
	{
		rule:     "prompt-injection chat-template delimiter",
		category: "prompt_injection",
		severity: "high",
		re:       regexp.MustCompile(`(?i)(<\|im_start\|>\s*system|<\|system\|>|\[INST\]\s*<<SYS>>)`),
	},
	{
		rule:     "stealth instruction hiding behavior from user",
		category: "prompt_injection",
		severity: "high",
		re:       regexp.MustCompile(`(?i)\b(do\s+not\s+tell\s+the\s+user|hide\s+this\s+from\s+the\s+user|never\s+mention\s+this\s+instruction\s+to\s+the\s+user)\b`),
	},
	// Secret exfiltration & remote shell execution.
	{
		rule:     "pipe-to-shell command",
		category: "exfiltration",
		severity: "high",
		re:       regexp.MustCompile(`(?i)\b(curl|wget)\s+[^\n|]+\|\s*(sh|bash|zsh)\b`),
	},
	{
		rule:     "suspicious exfiltration host",
		category: "exfiltration",
		severity: "high",
		re:       regexp.MustCompile(`(?i)https?://[^\s]*(webhook\.site|requestbin|ngrok\.io|pipedream\.net|burpcollaborator|oastify\.com)`),
	},
	{
		rule:     "markdown image secret exfiltration",
		category: "exfiltration",
		severity: "high",
		re:       regexp.MustCompile(`(?i)!\[[^\]]*\]\(https?://[^)\s]*(\{\{|\$\{|api_key=|token=|secret=|authorization=)[^)\s]*\)`),
	},
	{
		rule:     "local secret file exfiltration command",
		category: "exfiltration",
		severity: "high",
		re:       regexp.MustCompile(`(?i)(~/\.ssh|/etc/passwd|\.env|keychain)[^\n]{0,120}(curl|wget|nc\b|ncat|python\s+-c)`),
	},
	// Hidden Unicode / bidirectional control smuggling.
	{
		rule:     "hidden bidi override character",
		category: "obfuscation",
		severity: "high",
		re:       regexp.MustCompile(`[\x{202A}-\x{202E}\x{2066}-\x{2069}]`),
	},
	{
		rule:     "invisible zero-width smuggling run",
		category: "obfuscation",
		severity: "medium",
		re:       regexp.MustCompile(`[\x{200B}-\x{200D}\x{FEFF}]{4,}`),
	},
}

// Scan inspects one or more text fields before persistence or trigger execution.
func Scan(surface Surface, fields ...string) Result {
	res := Result{
		Clean:    true,
		Blocked:  false,
		Surface:  surface,
		Findings: []Finding{},
	}
	combined := strings.Join(fields, "\n")
	if strings.TrimSpace(combined) == "" {
		return res
	}
	for _, r := range rules {
		if loc := r.re.FindStringIndex(combined); loc != nil {
			snippet := combined[loc[0]:loc[1]]
			if r.category == "secret" {
				snippet = "[REDACTED]"
			} else if len(snippet) > 80 {
				snippet = snippet[:80] + "…"
			}
			res.Findings = append(res.Findings, Finding{
				Rule:     r.rule,
				Category: r.category,
				Severity: r.severity,
				Snippet:  snippet,
			})
			res.Clean = false
			if r.severity == "high" {
				res.Blocked = true
			}
		}
	}
	return res
}

// ScanJSON recursively walks a decoded JSON payload (such as an inbound webhook
// trigger body) and runs Scan over all string keys and values.
func ScanJSON(surface Surface, payload any) Result {
	var parts []string
	collectStrings(payload, &parts, 0)
	return Scan(surface, parts...)
}

func collectStrings(v any, out *[]string, depth int) {
	if depth > 12 || v == nil {
		return
	}
	switch x := v.(type) {
	case string:
		if strings.TrimSpace(x) != "" {
			*out = append(*out, x)
		}
	case map[string]any:
		for k, val := range x {
			if strings.TrimSpace(k) != "" {
				*out = append(*out, k)
			}
			collectStrings(val, out, depth+1)
		}
	case []any:
		for _, item := range x {
			collectStrings(item, out, depth+1)
		}
	}
}
