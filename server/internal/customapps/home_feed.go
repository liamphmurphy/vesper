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

// HomeFeedCardView is one toggleable sub-view inside a native Home card
// (e.g. "Net Worth" vs "Budget Health").
type HomeFeedCardView struct {
	ID          string           `json:"id"`
	Label       string           `json:"label"`
	Kind        string           `json:"kind,omitempty"`
	Title       string           `json:"title,omitempty"`
	Subtitle    string           `json:"subtitle,omitempty"`
	MetricValue string           `json:"metric_value,omitempty"`
	MetricDelta string           `json:"metric_delta,omitempty"`
	Items       []HomeFeedItem   `json:"items,omitempty"`
	Sparkline   []float64        `json:"sparkline,omitempty"`
	Accent      string           `json:"accent,omitempty"`
	Href        string           `json:"href,omitempty"`
	Actions     []HomeFeedAction `json:"actions,omitempty"`
}

// HomeFeedCard is the declarative native SwiftUI payload produced by a Custom App's
// manifest.home_feed hook. No WebKit/WKWebView is ever mounted on Home.
type HomeFeedCard struct {
	ID          string             `json:"id"`
	AppID       uuid.UUID          `json:"app_id"`
	Slug        string             `json:"slug"`
	AppName     string             `json:"app_name"`
	Category    string             `json:"category"`
	Kind        string             `json:"kind"`
	Title       string             `json:"title"`
	Subtitle    string             `json:"subtitle,omitempty"`
	MetricValue string             `json:"metric_value,omitempty"`
	MetricDelta string             `json:"metric_delta,omitempty"`
	Items       []HomeFeedItem     `json:"items,omitempty"`
	Sparkline   []float64          `json:"sparkline,omitempty"`
	Accent      string             `json:"accent,omitempty"`
	Href        string             `json:"href"`
	Actions     []HomeFeedAction   `json:"actions,omitempty"`
	Views       []HomeFeedCardView `json:"views,omitempty"`
	Priority    int                `json:"priority"`
	UpdatedAt   time.Time          `json:"updated_at"`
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
	if strings.TrimSpace(hf.Query) != "" {
		res := s.evaluateHomeQuery(ctx, ws, userID, app.Slug, hf.Query)
		applyHomeQueryPayload(res, &card.Title, &card.Subtitle, &card.MetricValue, &card.MetricDelta, &card.Href, &card.Accent, &card.Sparkline, &card.Items)
	}

	if len(hf.Views) > 0 {
		views := make([]HomeFeedCardView, 0, len(hf.Views))
		for i, vs := range hf.Views {
			id := strings.TrimSpace(vs.ID)
			if id == "" {
				id = slugifyHomeViewID(vs.Label, i)
			}
			vKind := strings.TrimSpace(vs.Kind)
			if vKind == "" {
				vKind = kind
			}
			vTitle := strings.TrimSpace(vs.Title)
			if vTitle == "" {
				vTitle = title
			}
			vSubtitle := strings.TrimSpace(vs.Subtitle)
			vAccent := strings.TrimSpace(vs.Accent)
			if vAccent == "" {
				vAccent = hf.Accent
			}
			vHref := strings.TrimSpace(vs.Href)
			if vHref == "" {
				vHref = card.Href
			}
			view := HomeFeedCardView{
				ID:       id,
				Label:    strings.TrimSpace(vs.Label),
				Kind:     vKind,
				Title:    vTitle,
				Subtitle: vSubtitle,
				Accent:   vAccent,
				Href:     vHref,
			}
			if strings.TrimSpace(vs.Query) != "" {
				res := s.evaluateHomeQuery(ctx, ws, userID, app.Slug, vs.Query)
				applyHomeQueryPayload(res, &view.Title, &view.Subtitle, &view.MetricValue, &view.MetricDelta, &view.Href, &view.Accent, &view.Sparkline, &view.Items)
			}
			views = append(views, view)
		}
		card.Views = views

		// When the app defines views without a top-level query, mirror the first view
		// onto the top-level card so clients that only read flat fields still render cleanly.
		if strings.TrimSpace(hf.Query) == "" && len(views) > 0 {
			first := views[0]
			if first.Kind != "" {
				card.Kind = first.Kind
			}
			if first.Title != "" {
				card.Title = first.Title
			}
			if first.Subtitle != "" {
				card.Subtitle = first.Subtitle
			}
			if first.MetricValue != "" {
				card.MetricValue = first.MetricValue
			}
			if first.MetricDelta != "" {
				card.MetricDelta = first.MetricDelta
			}
			if len(first.Sparkline) > 0 {
				card.Sparkline = first.Sparkline
			}
			if len(first.Items) > 0 {
				card.Items = first.Items
			}
			if first.Accent != "" {
				card.Accent = first.Accent
			}
			if first.Href != "" {
				card.Href = first.Href
			}
		}
	}

	return card
}

type homeQueryOutcome struct {
	res *SQLResult
	err error
}

func (s *Service) evaluateHomeQuery(ctx context.Context, ws, userID uuid.UUID, slug, query string) homeQueryOutcome {
	qctx, cancel := context.WithTimeout(ctx, 1500*time.Millisecond)
	defer cancel()
	res, err := s.QuerySQL(qctx, ws, userID, slug, query, nil)
	if err != nil {
		return homeQueryOutcome{err: err}
	}
	return homeQueryOutcome{res: &res}
}

func applyHomeQueryPayload(
	out homeQueryOutcome,
	title, subtitle, metricValue, metricDelta, href, accent *string,
	sparkline *[]float64,
	items *[]HomeFeedItem,
) {
	if out.err != nil {
		*subtitle = fmt.Sprintf("Home feed query unavailable: %v", out.err)
		return
	}
	res := out.res
	if res == nil || len(res.Rows) == 0 {
		return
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
			*title = v
		}
		if v := cellStr(row, "subtitle", "detail"); v != "" {
			*subtitle = v
		}
		if v := cellStr(row, "metric_value", "metric", "value"); v != "" {
			*metricValue = v
		}
		if v := cellStr(row, "metric_delta", "delta"); v != "" {
			*metricDelta = v
		}
		if v := cellStr(row, "href"); strings.HasPrefix(v, "/") {
			*href = v
		}
		if v := cellStr(row, "accent"); v != "" {
			*accent = v
		}
		if v := cellStr(row, "sparkline_json", "sparkline"); v != "" {
			*sparkline = parseSparkline(v)
		}
		if v := cellStr(row, "items_json", "items"); v != "" {
			var parsed []HomeFeedItem
			if json.Unmarshal([]byte(v), &parsed) == nil && len(parsed) > 0 {
				if len(parsed) > 5 {
					parsed = parsed[:5]
				}
				*items = parsed
			}
		}
		return
	}

	// Multi-row (or label/detail) result: map up to 5 rows into native list/checklist/timeline items.
	maxRows := min(len(res.Rows), 5)
	built := make([]HomeFeedItem, 0, maxRows)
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
		itemHref := cellStr(row, "href")
		if itemHref != "" && !strings.HasPrefix(itemHref, "/") {
			itemHref = ""
		}
		built = append(built, HomeFeedItem{
			Label:  label,
			Detail: detail,
			Done:   cellBool(row, "done", "completed"),
			Tone:   cellStr(row, "tone"),
			Href:   itemHref,
		})
	}
	*items = built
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
