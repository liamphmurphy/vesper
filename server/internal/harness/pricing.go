package harness

import "github.com/liamphmurphy/vesper/server/internal/agentdef"

// Price is USD per million tokens.
type Price struct {
	Input       float64 `json:"input_per_million"`
	CachedInput float64 `json:"cached_input_per_million"`
	Output      float64 `json:"output_per_million"`
}

// Prices is the default model_prices table for harnesses that report token
// counts without native USD cost (Codex and Antigravity). Unknown models leave
// cost unset rather than guessing; operator ModelPrices overrides win.
var Prices = map[string]Price{
	// OpenAI / Codex models
	"gpt-5":            {Input: 1.25, CachedInput: 0.125, Output: 10},
	"gpt-5-codex":      {Input: 1.25, CachedInput: 0.125, Output: 10},
	"gpt-5-mini":       {Input: 0.25, CachedInput: 0.025, Output: 2},
	"gpt-5.1-codex":    {Input: 1.25, CachedInput: 0.125, Output: 10},
	"gpt-5.2":          {Input: 1.75, CachedInput: 0.175, Output: 14},
	"gpt-5.2-codex":    {Input: 1.75, CachedInput: 0.175, Output: 14},
	"gpt-5.3-codex":    {Input: 1.75, CachedInput: 0.175, Output: 14},
	"gpt-5.4":          {Input: 2.50, CachedInput: 0.25, Output: 15},
	"gpt-5.4-mini":     {Input: 0.75, CachedInput: 0.075, Output: 4.50},
	"gpt-5.4-nano":     {Input: 0.20, CachedInput: 0.02, Output: 1.25},
	"gpt-5.4-codex":    {Input: 2.50, CachedInput: 0.25, Output: 15},
	"gpt-6-codex":      {Input: 2.50, CachedInput: 0.25, Output: 15},
	"gpt-6-codex-mini": {Input: 0.75, CachedInput: 0.075, Output: 4.50},
	// Google / Antigravity Gemini models
	"gemini-2.5-pro":        {Input: 1.25, CachedInput: 0.125, Output: 10},
	"gemini-2.5-flash":      {Input: 0.30, CachedInput: 0.03, Output: 2.50},
	"gemini-2.5-flash-lite": {Input: 0.10, CachedInput: 0.01, Output: 0.40},
	"gemini-3-pro":          {Input: 2.00, CachedInput: 0.20, Output: 12},
	"gemini-3-flash":        {Input: 0.50, CachedInput: 0.05, Output: 3.00},
	"gemini-3.5-pro":        {Input: 2.00, CachedInput: 0.20, Output: 12},
	"gemini-3.5-flash":      {Input: 0.50, CachedInput: 0.05, Output: 3.00},
	"gemini-3.8-flash":      {Input: 0.50, CachedInput: 0.05, Output: 3.00},
}

func lookupPrice(model string, overrides map[string]Price) (Price, bool) {
	if pr, ok := overrides[model]; ok {
		return pr, true
	}
	if pr, ok := Prices[model]; ok {
		return pr, true
	}
	if base, _, ok := agentdef.CutEffortSuffix(model); ok {
		if pr, ok := overrides[base]; ok {
			return pr, true
		}
		if pr, ok := Prices[base]; ok {
			return pr, true
		}
	}
	return Price{}, false
}

// ComputeCost prices usage for a model; known is false for unknown models.
func ComputeCost(model string, u Usage) (cost float64, known bool) {
	return computeCost(model, u, nil)
}

func computeCost(model string, u Usage, overrides map[string]Price) (cost float64, known bool) {
	pr, ok := lookupPrice(model, overrides)
	if !ok {
		return 0, false
	}
	uncached := u.InputTokens - u.CachedTokens
	if uncached < 0 {
		uncached = 0
	}
	return (float64(uncached)*pr.Input + float64(u.CachedTokens)*pr.CachedInput + float64(u.OutputTokens)*pr.Output) / 1e6, true
}

// applyComputedCost prices u from overrides/Prices for harnesses without native
// cost reporting. When cached tokens are discounted and the cache counter is
// missing or inconsistent, cost remains unknown instead of guessing.
func applyComputedCost(model string, u *Usage, overrides map[string]Price) bool {
	u.CostSource = "unknown"
	pr, ok := lookupPrice(model, overrides)
	if !ok {
		return false
	}
	if u.CachedTokens > u.InputTokens {
		return false
	}
	if u.CacheReportedInputTokens < u.InputTokens && pr.Input != pr.CachedInput {
		return false
	}
	cost, known := computeCost(model, *u, overrides)
	if !known {
		return false
	}
	u.CostUSD, u.CostSource = cost, "computed"
	return true
}
