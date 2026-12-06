package agentapi

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"strconv"
	"strings"
	"time"

	"github.com/google/uuid"
	"golang.org/x/net/html"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/usersecrets"
)

const (
	webSearchTimeout       = 20 * time.Second
	webSearchMaxBytes      = 2 << 20
	webSearchDefaultLimit  = 8
	webSearchMaxLimit      = 20
	webSearchMaxQueryRunes = 400
)

type WebSearchIn struct {
	Query  string `json:"query" jsonschema:"Search query (1-400 characters)"`
	Limit  int    `json:"limit,omitempty" jsonschema:"Maximum results to return (default 8, max 20)"`
	Domain string `json:"domain,omitempty" jsonschema:"Optional domain to restrict results to (e.g. go.dev or developer.apple.com)"`
}

type WebSearchResultItem struct {
	Title   string `json:"title"`
	URL     string `json:"url"`
	Snippet string `json:"snippet,omitempty"`
}

type WebSearchOut struct {
	Query     string                `json:"query"`
	Provider  string                `json:"provider"`
	Untrusted bool                  `json:"untrusted"`
	Results   []WebSearchResultItem `json:"results"`
}

func webSearchTool(ctx context.Context, d Deps, c agents.Caller, in WebSearchIn) (any, error) {
	s, err := requireChat(ctx, d, c)
	if err != nil {
		return nil, err
	}
	if err := checkLocalOnlyEgressFor(ctx, d, c, s, "web_search"); err != nil {
		return nil, err
	}
	if c.RunID == nil {
		return nil, apperr.Conflict("web_search requires an active chat run")
	}
	run, err := d.Q.GetRun(ctx, store.GetRunParams{ID: *c.RunID, WorkspaceID: c.Agent.WorkspaceID})
	if err != nil {
		return nil, err
	}
	spec, err := runs.Spec(run)
	if err != nil || spec.HarnessOptions[agentdef.OptionWebSearch] != "true" {
		return nil, apperr.Conflict("web search is not enabled for this run")
	}

	query := strings.TrimSpace(in.Query)
	if query == "" || len([]rune(query)) > webSearchMaxQueryRunes {
		return nil, apperr.Invalid("query", "provide 1-400 characters")
	}
	limit := in.Limit
	if limit <= 0 {
		limit = webSearchDefaultLimit
	}
	if limit > webSearchMaxLimit {
		limit = webSearchMaxLimit
	}
	domain := strings.ToLower(strings.TrimSpace(in.Domain))
	domain = strings.TrimPrefix(strings.TrimPrefix(domain, "https://"), "http://")
	domain = strings.TrimSuffix(domain, "/")
	if domain != "" && (strings.ContainsAny(domain, " \t\r\n/?#@") || !strings.Contains(domain, ".")) {
		return nil, apperr.Invalid("domain", "must be a plain hostname such as go.dev")
	}
	effectiveQuery := query
	if domain != "" {
		effectiveQuery = fmt.Sprintf("site:%s %s", domain, query)
	}

	transport := d.WebFetchTransport
	var ownedTransport *http.Transport
	if transport == nil {
		ownedTransport = usersecrets.SafeTransport(false, nil)
		defer ownedTransport.CloseIdleConnections()
		transport = ownedTransport
	}
	client := &http.Client{
		Transport: transport,
		Timeout:   webSearchTimeout,
	}

	provider, items, err := executeWebSearch(ctx, client, d.WebSearchEndpoint, effectiveQuery, limit)
	if err != nil {
		return nil, apperr.Invalid("query", "web search failed: %s", err.Error())
	}

	// Filter to clean public http(s) URLs, deduplicate, and respect optional domain filter.
	cleaned := make([]WebSearchResultItem, 0, len(items))
	links := make([]string, 0, len(items))
	seen := map[string]bool{}
	for _, it := range items {
		rawURL := strings.TrimSpace(it.URL)
		u, uerr := url.Parse(rawURL)
		if uerr != nil || (u.Scheme != "https" && u.Scheme != "http") || u.Host == "" {
			continue
		}
		if domain != "" {
			host := strings.ToLower(u.Hostname())
			if host != domain && !strings.HasSuffix(host, "."+domain) {
				continue
			}
		}
		if seen[rawURL] {
			continue
		}
		seen[rawURL] = true
		cleaned = append(cleaned, WebSearchResultItem{
			Title:   strings.TrimSpace(it.Title),
			URL:     rawURL,
			Snippet: strings.TrimSpace(it.Snippet),
		})
		links = append(links, rawURL)
		if len(cleaned) >= limit {
			break
		}
	}

	// Record WebSearch tool_call + tool_result events with structured links so
	// fetch_url's RunWebSearchReturnedURL allowlist works identically across
	// every harness (Claude Code, Codex, Antigravity, and Local).
	if len(links) > 0 {
		callID := "vesper-ws-" + uuid.NewString()
		callPayload, _ := json.Marshal(map[string]any{
			"id":    callID,
			"tool":  "WebSearch",
			"input": map[string]any{"query": effectiveQuery},
		})
		resPayload, _ := json.Marshal(map[string]any{
			"id":       callID,
			"tool":     "WebSearch",
			"is_error": false,
			"links":    links,
			"output":   fmt.Sprintf("Vesper web_search (%s): %d results", provider, len(links)),
		})
		if err := d.Q.AddRunEvent(ctx, store.AddRunEventParams{RunID: *c.RunID, Type: "tool_call", Payload: callPayload}); err != nil {
			return nil, err
		}
		if err := d.Q.AddRunEvent(ctx, store.AddRunEventParams{RunID: *c.RunID, Type: "tool_result", Payload: resPayload}); err != nil {
			return nil, err
		}
	}

	return WebSearchOut{
		Query:     effectiveQuery,
		Provider:  provider,
		Untrusted: true,
		Results:   cleaned,
	}, nil
}

func executeWebSearch(ctx context.Context, client *http.Client, customEndpoint, query string, limit int) (string, []WebSearchResultItem, error) {
	if ep := strings.TrimSpace(customEndpoint); ep != "" {
		items, err := searchJSONEndpoint(ctx, client, ep, query, limit)
		return "custom", items, err
	}
	if ep := strings.TrimSpace(os.Getenv("VESPER_WEB_SEARCH_URL")); ep != "" {
		items, err := searchJSONEndpoint(ctx, client, ep, query, limit)
		return "searxng", items, err
	}
	if key := strings.TrimSpace(os.Getenv("BRAVE_SEARCH_API_KEY")); key != "" {
		items, err := searchBrave(ctx, client, key, query, limit)
		return "brave", items, err
	}
	if key := strings.TrimSpace(os.Getenv("TAVILY_API_KEY")); key != "" {
		items, err := searchTavily(ctx, client, key, query, limit)
		return "tavily", items, err
	}
	items, err := searchDuckDuckGoHTML(ctx, client, query, limit)
	return "duckduckgo", items, err
}

func searchJSONEndpoint(ctx context.Context, client *http.Client, endpoint, query string, limit int) ([]WebSearchResultItem, error) {
	u, err := url.Parse(endpoint)
	if err != nil {
		return nil, err
	}
	q := u.Query()
	q.Set("q", query)
	q.Set("format", "json")
	q.Set("count", strconv.Itoa(limit))
	u.RawQuery = q.Encode()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, u.String(), nil)
	if err != nil {
		return nil, err
	}
	req.Header.Set("Accept", "application/json")
	req.Header.Set("User-Agent", "Vesper/1.0")
	resp, err := client.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return nil, fmt.Errorf("HTTP %d", resp.StatusCode)
	}
	raw, err := io.ReadAll(io.LimitReader(resp.Body, webSearchMaxBytes))
	if err != nil {
		return nil, err
	}
	var payload struct {
		Results []struct {
			Title   string `json:"title"`
			URL     string `json:"url"`
			Content string `json:"content"`
			Snippet string `json:"snippet"`
		} `json:"results"`
	}
	if err := json.Unmarshal(raw, &payload); err != nil {
		return nil, err
	}
	out := make([]WebSearchResultItem, 0, len(payload.Results))
	for _, r := range payload.Results {
		snip := r.Snippet
		if snip == "" {
			snip = r.Content
		}
		out = append(out, WebSearchResultItem{Title: r.Title, URL: r.URL, Snippet: snip})
	}
	return out, nil
}

func searchBrave(ctx context.Context, client *http.Client, apiKey, query string, limit int) ([]WebSearchResultItem, error) {
	u := "https://api.search.brave.com/res/v1/web/search?q=" + url.QueryEscape(query) + "&count=" + strconv.Itoa(limit)
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, u, nil)
	if err != nil {
		return nil, err
	}
	req.Header.Set("Accept", "application/json")
	req.Header.Set("X-Subscription-Token", apiKey)
	resp, err := client.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return nil, fmt.Errorf("brave HTTP %d", resp.StatusCode)
	}
	raw, err := io.ReadAll(io.LimitReader(resp.Body, webSearchMaxBytes))
	if err != nil {
		return nil, err
	}
	var payload struct {
		Web struct {
			Results []struct {
				Title       string `json:"title"`
				URL         string `json:"url"`
				Description string `json:"description"`
			} `json:"results"`
		} `json:"web"`
	}
	if err := json.Unmarshal(raw, &payload); err != nil {
		return nil, err
	}
	out := make([]WebSearchResultItem, 0, len(payload.Web.Results))
	for _, r := range payload.Web.Results {
		out = append(out, WebSearchResultItem{Title: r.Title, URL: r.URL, Snippet: r.Description})
	}
	return out, nil
}

func searchTavily(ctx context.Context, client *http.Client, apiKey, query string, limit int) ([]WebSearchResultItem, error) {
	body, _ := json.Marshal(map[string]any{
		"api_key":     apiKey,
		"query":       query,
		"max_results": limit,
	})
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, "https://api.tavily.com/search", bytes.NewReader(body))
	if err != nil {
		return nil, err
	}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("Accept", "application/json")
	resp, err := client.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return nil, fmt.Errorf("tavily HTTP %d", resp.StatusCode)
	}
	raw, err := io.ReadAll(io.LimitReader(resp.Body, webSearchMaxBytes))
	if err != nil {
		return nil, err
	}
	var payload struct {
		Results []struct {
			Title   string `json:"title"`
			URL     string `json:"url"`
			Content string `json:"content"`
		} `json:"results"`
	}
	if err := json.Unmarshal(raw, &payload); err != nil {
		return nil, err
	}
	out := make([]WebSearchResultItem, 0, len(payload.Results))
	for _, r := range payload.Results {
		out = append(out, WebSearchResultItem{Title: r.Title, URL: r.URL, Snippet: r.Content})
	}
	return out, nil
}

func searchDuckDuckGoHTML(ctx context.Context, client *http.Client, query string, limit int) ([]WebSearchResultItem, error) {
	u := "https://html.duckduckgo.com/html/?q=" + url.QueryEscape(query)
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, u, nil)
	if err != nil {
		return nil, err
	}
	req.Header.Set("Accept", "text/html")
	req.Header.Set("User-Agent", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
	resp, err := client.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return nil, fmt.Errorf("duckduckgo HTTP %d", resp.StatusCode)
	}
	raw, err := io.ReadAll(io.LimitReader(resp.Body, webSearchMaxBytes))
	if err != nil {
		return nil, err
	}
	return parseDuckDuckGoHTML(raw, limit)
}

func parseDuckDuckGoHTML(raw []byte, limit int) ([]WebSearchResultItem, error) {
	doc, err := html.Parse(bytes.NewReader(raw))
	if err != nil {
		return nil, err
	}
	var items []WebSearchResultItem
	var walk func(*html.Node)
	walk = func(n *html.Node) {
		if len(items) >= limit {
			return
		}
		if n.Type == html.ElementNode && n.Data == "div" && hasHTMLClass(n, "result") {
			var title, href, snippet string
			var scan func(*html.Node)
			scan = func(c *html.Node) {
				if c.Type == html.ElementNode {
					if c.Data == "a" && hasHTMLClass(c, "result__a") && href == "" {
						for _, a := range c.Attr {
							if a.Key == "href" {
								href = unwrapDuckDuckGoURL(a.Val)
								break
							}
						}
						title = strings.Join(strings.Fields(collectHTMLText(c)), " ")
					} else if hasHTMLClass(c, "result__snippet") && snippet == "" {
						snippet = strings.Join(strings.Fields(collectHTMLText(c)), " ")
					}
				}
				for ch := c.FirstChild; ch != nil; ch = ch.NextSibling {
					scan(ch)
				}
			}
			scan(n)
			if href != "" && title != "" {
				items = append(items, WebSearchResultItem{Title: title, URL: href, Snippet: snippet})
			}
			return
		}
		for ch := n.FirstChild; ch != nil; ch = ch.NextSibling {
			walk(ch)
		}
	}
	walk(doc)
	return items, nil
}

func unwrapDuckDuckGoURL(raw string) string {
	raw = strings.TrimSpace(raw)
	if strings.HasPrefix(raw, "//") {
		raw = "https:" + raw
	}
	u, err := url.Parse(raw)
	if err != nil {
		return ""
	}
	if strings.HasSuffix(strings.ToLower(u.Hostname()), "duckduckgo.com") && u.Path == "/l/" {
		if target := u.Query().Get("uddg"); target != "" {
			return target
		}
	}
	return raw
}

func hasHTMLClass(n *html.Node, want string) bool {
	for _, a := range n.Attr {
		if a.Key == "class" {
			for _, cls := range strings.Fields(a.Val) {
				if cls == want {
					return true
				}
			}
		}
	}
	return false
}

func collectHTMLText(n *html.Node) string {
	var b strings.Builder
	var walk func(*html.Node)
	walk = func(c *html.Node) {
		if c.Type == html.TextNode {
			b.WriteString(c.Data)
		}
		for ch := c.FirstChild; ch != nil; ch = ch.NextSibling {
			walk(ch)
		}
	}
	walk(n)
	return b.String()
}
