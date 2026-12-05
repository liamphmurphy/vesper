package customapps

import (
	"context"
	"encoding/json"
	"fmt"
	"strconv"
	"strings"
	"time"

	"github.com/google/uuid"
)

// HomeFeedItem is one bullet/row inside a declarative native Home card.
type HomeFeedItem struct {
	Label  string `json:"label"`
	Detail string `json:"detail,omitempty"`
	Done   *bool  `json:"done,omitempty"`
	Tone   string `json:"tone,omitempty"`
	Href   string `json:"href,omitempty"`
}

// HomeFeedAction is an optional native button on a Home card.
type HomeFeedAction struct {
	Label string `json:"label"`
	Href  string `json:"href,omitempty"`
	Kind  string `json:"kind,omitempty"` // "navigate" | "dismiss"
}

// HomeFeedCard is the declarative native SwiftUI payload produced by a Custom App's
// manifest.home_feed hook. No WebKit/WKWebView is ever mounted on Home.
type HomeFeedCard struct {
	ID          string           `json:"id"`
	AppID       uuid.UUID        `json:"app_id"`
	Slug        string           `json:"slug"`
	AppName     string           `json:"app_name"`
	Category    string           `json:"category"`
	Kind        string           `json:"kind"`
	Title       string           `json:"title"`
	Subtitle    string           `json:"subtitle,omitempty"`
	MetricValue string           `json:"metric_value,omitempty"`
	MetricDelta string           `json:"metric_delta,omitempty"`
	Items       []HomeFeedItem   `json:"items,omitempty"`
	Sparkline   []float64        `json:"sparkline,omitempty"`
	Accent      string           `json:"accent,omitempty"`
	Href        string           `json:"href"`
	Actions     []HomeFeedAction `json:"actions,omitempty"`
	Priority    int              `json:"priority"`
	UpdatedAt   time.Time        `json:"updated_at"`
}

// EvaluateHomeFeed evaluates every enabled Custom App's declarative home_feed
// spec (running optional read-only SQLite queries under a tight per-app timeout)
// and returns native card payloads ready for /api/v1/home/summary.
func (s *Service) EvaluateHomeFeed(ctx context.Context, ws, userID uuid.UUID) ([]HomeFeedCard, []AppSummary, error) {
	if s == nil {
		return nil, nil, nil
	}
	apps, err := s.List(ctx, ws, userID)
	if err != nil {
		return nil, nil, err
	}
	var enabled []AppSummary
	cards := make([]HomeFeedCard, 0)
	for _, app := range apps {
		hf := app.Manifest.HomeFeed
		if hf == nil || !hf.Enabled {
			continue
		}
		enabled = append(enabled, app)
		card := s.evaluateAppHomeCard(ctx, ws, userID, app, *hf)
		cards = append(cards, card)
	}
	return cards, enabled, nil
}

func (s *Service) evaluateAppHomeCard(ctx context.Context, ws, userID uuid.UUID, app AppSummary, hf HomeFeedSpec) HomeFeedCard {
	title := strings.TrimSpace(hf.Title)
	if title == "" {
		title = app.Name
	}
	subtitle := strings.TrimSpace(hf.Subtitle)
	if subtitle == "" {
		subtitle = app.Description
	}
	category := hf.Category
	if category == "" {
		category = "general"
	}
	kind := hf.Kind
	if kind == "" {
		kind = "list"
	}
	priority := hf.Priority
	if priority == 0 {
		priority = 50
	}
	card := HomeFeedCard{
		ID:        "app:" + app.Slug,
		AppID:     app.ID,
		Slug:      app.Slug,
		AppName:   app.Name,
		Category:  category,
		Kind:      kind,
		Title:     title,
		Subtitle:  subtitle,
		Accent:    hf.Accent,
		Href:      "/apps/" + app.Slug,
		Priority:  priority,
		UpdatedAt: app.UpdatedAt,
	}
	if strings.TrimSpace(hf.Query) == "" {
		return card
	}

	qctx, cancel := context.WithTimeout(ctx, 1500*time.Millisecond)
	defer cancel()
	res, err := s.QuerySQL(qctx, ws, userID, app.Slug, hf.Query, nil)
	if err != nil {
		card.Subtitle = fmt.Sprintf("Home feed query unavailable: %v", err)
		return card
	}
	if len(res.Rows) == 0 {
		return card
	}

	colNames := make(map[string]string, len(res.Columns))
	for _, col := range res.Columns {
		colNames[strings.ToLower(strings.TrimSpace(col))] = col
	}
	hasCol := func(names ...string) bool {
		for _, n := range names {
			if _, ok := colNames[n]; ok {
				return true
			}
		}
		return false
	}
	cellVal := func(row map[string]any, names ...string) (any, bool) {
		for _, n := range names {
			if orig, ok := colNames[n]; ok {
				if v, exists := row[orig]; exists && v != nil {
					return v, true
				}
			}
		}
		return nil, false
	}
	cellStr := func(row map[string]any, names ...string) string {
		if v, ok := cellVal(row, names...); ok {
			return strings.TrimSpace(fmt.Sprint(v))
		}
		return ""
	}
	cellBool := func(row map[string]any, names ...string) *bool {
		v, ok := cellVal(row, names...)
		if !ok {
			return nil
		}
		switch val := v.(type) {
		case bool:
			return &val
		case int64:
			b := val != 0
			return &b
		case float64:
			b := val != 0
			return &b
		case string:
			b := strings.EqualFold(val, "true") || val == "1"
			return &b
		}
		return nil
	}

	// Single-row summary result with explicit card fields (metric/title/subtitle/sparkline/items_json)
	if len(res.Rows) == 1 && !hasCol("label") && hasCol("metric", "metric_value", "value", "items_json", "items", "sparkline", "sparkline_json", "title") {
		row := res.Rows[0]
		if v := cellStr(row, "title"); v != "" {
			card.Title = v
		}
		if v := cellStr(row, "subtitle", "detail"); v != "" {
			card.Subtitle = v
		}
		if v := cellStr(row, "metric_value", "metric", "value"); v != "" {
			card.MetricValue = v
		}
		if v := cellStr(row, "metric_delta", "delta"); v != "" {
			card.MetricDelta = v
		}
		if v := cellStr(row, "href"); strings.HasPrefix(v, "/") {
			card.Href = v
		}
		if v := cellStr(row, "accent"); v != "" {
			card.Accent = v
		}
		if v := cellStr(row, "sparkline_json", "sparkline"); v != "" {
			card.Sparkline = parseSparkline(v)
		}
		if v := cellStr(row, "items_json", "items"); v != "" {
			var parsed []HomeFeedItem
			if json.Unmarshal([]byte(v), &parsed) == nil && len(parsed) > 0 {
				if len(parsed) > 5 {
					parsed = parsed[:5]
				}
				card.Items = parsed
			}
		}
		return card
	}

	// Multi-row (or label/detail) result: map up to 5 rows into native list/checklist/timeline items.
	maxRows := min(len(res.Rows), 5)
	items := make([]HomeFeedItem, 0, maxRows)
	for i := 0; i < maxRows; i++ {
		row := res.Rows[i]
		label := cellStr(row, "label", "title", "name")
		if label == "" && len(res.Columns) > 0 {
			if v := row[res.Columns[0]]; v != nil {
				label = strings.TrimSpace(fmt.Sprint(v))
			}
		}
		if label == "" {
			continue
		}
		detail := cellStr(row, "detail", "subtitle", "meta", "value")
		if detail == "" && len(res.Columns) > 1 && !hasCol("label", "title", "name") {
			if v := row[res.Columns[1]]; v != nil {
				detail = strings.TrimSpace(fmt.Sprint(v))
			}
		}
		href := cellStr(row, "href")
		if href != "" && !strings.HasPrefix(href, "/") {
			href = ""
		}
		items = append(items, HomeFeedItem{
			Label:  label,
			Detail: detail,
			Done:   cellBool(row, "done", "completed"),
			Tone:   cellStr(row, "tone"),
			Href:   href,
		})
	}
	card.Items = items
	return card
}

func parseSparkline(raw string) []float64 {
	raw = strings.TrimSpace(raw)
	if raw == "" {
		return nil
	}
	var out []float64
	if strings.HasPrefix(raw, "[") {
		if json.Unmarshal([]byte(raw), &out) == nil && len(out) > 0 {
			if len(out) > 24 {
				out = out[len(out)-24:]
			}
			return out
		}
	}
	for _, part := range strings.Split(raw, ",") {
		f, err := strconv.ParseFloat(strings.TrimSpace(part), 64)
		if err == nil {
			out = append(out, f)
		}
	}
	if len(out) > 24 {
		out = out[len(out)-24:]
	}
	return out
}
