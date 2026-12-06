package httpapi

import (
	"net/http"
	"testing"
)

func TestHomeSummaryAndCardsLifecycle(t *testing.T) {
	t.Parallel()
	e, _ := newAvatarEnv(t)

	// Initial summary works deterministically with empty workspace.
	sum := e.want(http.MethodGet, "/home/summary?lens=all", nil, http.StatusOK)
	if sum["lens"] != "all" {
		t.Fatalf("expected lens=all, got %v", sum["lens"])
	}
	greeting, ok := sum["greeting"].(map[string]any)
	if !ok || greeting["headline"] == "" {
		t.Fatalf("expected deterministic greeting, got %+v", sum["greeting"])
	}

	// Post a native card (e.g. from a Custom App or persona).
	created := e.want(http.MethodPost, "/home/cards", map[string]any{
		"source":       "custom_app",
		"source_id":    "finance-monthly",
		"source_label": "Finance",
		"source_slug":  "finance",
		"category":     "personal",
		"kind":         "metric",
		"title":        "Rent due in 3 days",
		"metric_value": "$2,000",
		"metric_delta": "44% savings rate",
		"sparkline":    []float64{12, 15, 14, 18},
		"accent":       "green",
		"href":         "/apps/finance",
		"priority":     85,
	}, http.StatusCreated)
	cardID, _ := created["id"].(string)
	if cardID == "" {
		t.Fatalf("expected card id, got %+v", created)
	}

	// Personal lens includes it; Engineering lens excludes it.
	pers := e.want(http.MethodGet, "/home/summary?lens=personal", nil, http.StatusOK)
	persCards, _ := pers["cards"].([]any)
	if len(persCards) != 1 {
		t.Fatalf("expected 1 personal card, got %+v", persCards)
	}
	eng := e.want(http.MethodGet, "/home/summary?lens=engineering", nil, http.StatusOK)
	engCards, _ := eng["cards"].([]any)
	if len(engCards) != 0 {
		t.Fatalf("expected 0 engineering cards, got %+v", engCards)
	}

	// Dismissing the card permanently deletes it from /home/cards and the DB.
	e.want(http.MethodPost, "/home/cards/"+cardID+"/dismiss", map[string]any{}, http.StatusOK)
	after := e.want(http.MethodGet, "/home/cards?lens=all", nil, http.StatusOK)
	afterCards, _ := after["cards"].([]any)
	if len(afterCards) != 0 {
		t.Fatalf("expected 0 cards after dismiss, got %+v", afterCards)
	}
	e.want(http.MethodPost, "/home/cards/"+cardID+"/dismiss", map[string]any{}, http.StatusNotFound)
}
