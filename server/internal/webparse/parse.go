package webparse

import (
	"bytes"
	"context"
	"encoding/csv"
	"encoding/json"
	"encoding/xml"
	"errors"
	"fmt"
	"io"
	"mime"
	"net/http"
	"net/url"
	"sort"
	"strings"
	"time"
	"unicode/utf8"

	"golang.org/x/net/html"

	"github.com/liamphmurphy/vesper/server/internal/usersecrets"
)

const (
	fetchTimeout     = 25 * time.Second
	maxRedirects     = 5
	maxResponseBytes = 5 << 20 // 5 MB raw download bound
	DefaultMaxChars  = 12000
	MaxMaxChars      = 40000
	maxHTMLLinks     = 100
	maxHTMLHeadings  = 60
	maxHTMLTables    = 10
	maxTableRows     = 100
)

// FetchOptions configures a single server-side fetch and parse operation.
type FetchOptions struct {
	URL           string
	Format        string // auto | json | html | feed | csv | text
	ItemsPath     string
	Query         QueryOptions
	MaxChars      int
	IncludeLinks  bool
	Transport     http.RoundTripper // optional test override; nil uses usersecrets.SafeTransport
	AllowInsecure bool              // tests only
}

// Link is a resolved anchor extracted from an HTML page.
type Link struct {
	Text string `json:"text,omitempty"`
	URL  string `json:"url"`
}

// Table is a parsed HTML table.
type Table struct {
	Headers []string   `json:"headers,omitempty"`
	Rows    [][]string `json:"rows"`
}

// Result is the structured response returned by FetchAndParse.
type Result struct {
	URL           string            `json:"url"`
	FinalURL      string            `json:"final_url,omitempty"`
	Status        int               `json:"status"`
	ContentType   string            `json:"content_type,omitempty"`
	Format        string            `json:"format"`
	Untrusted     bool              `json:"untrusted"`
	BodyTruncated bool              `json:"body_truncated,omitempty"`
	Title         string            `json:"title,omitempty"`
	Description   string            `json:"description,omitempty"`
	CanonicalURL  string            `json:"canonical_url,omitempty"`
	PublishedAt   string            `json:"published_at,omitempty"`
	OpenGraph     map[string]string `json:"open_graph,omitempty"`
	Headings      []string          `json:"headings,omitempty"`
	Tables        []Table           `json:"tables,omitempty"`
	Links         []Link            `json:"links,omitempty"`
	JSONLD        []any             `json:"json_ld,omitempty"`
	Items         []any             `json:"items,omitempty"`
	TotalItems    int               `json:"total_items,omitempty"`
	MatchedItems  int               `json:"matched_items,omitempty"`
	ReturnedItems int               `json:"returned_items,omitempty"`
	Truncated     bool              `json:"truncated,omitempty"`
	Data          any               `json:"data,omitempty"`
	TopLevelKeys  []string          `json:"top_level_keys,omitempty"`
	Text          string            `json:"text,omitempty"`
	Hint          string            `json:"hint,omitempty"`
}

// FetchAndParse performs an SSRF-safe GET request to opts.URL and parses the
// body according to opts.Format (or content auto-detection).
func FetchAndParse(ctx context.Context, opts FetchOptions) (Result, error) {
	format := strings.ToLower(strings.TrimSpace(opts.Format))
	if format == "" {
		format = "auto"
	}
	switch format {
	case "auto", "json", "html", "feed", "csv", "text":
	default:
		return Result{}, invalid("format", "must be auto, json, html, feed, csv, or text")
	}

	maxChars := opts.MaxChars
	if maxChars < 0 || maxChars > MaxMaxChars {
		return Result{}, invalid("max_chars", "must be between 1 and %d", MaxMaxChars)
	}
	if maxChars == 0 {
		maxChars = DefaultMaxChars
	}

	transport := opts.Transport
	var ownedTransport *http.Transport
	if transport == nil {
		ownedTransport = usersecrets.SafeTransport(false, nil)
		defer ownedTransport.CloseIdleConnections()
		transport = ownedTransport
	}

	reqCtx, cancel := context.WithTimeout(ctx, fetchTimeout)
	defer cancel()

	req, err := http.NewRequestWithContext(reqCtx, http.MethodGet, opts.URL, nil)
	if err != nil {
		return Result{}, err
	}
	req.Header.Set("User-Agent", "Vesper/1.0")
	req.Header.Set("Accept", "application/json, application/rss+xml, application/atom+xml, text/html, text/csv, text/plain;q=0.8, */*;q=0.5")

	client := &http.Client{
		Transport: transport,
		CheckRedirect: func(next *http.Request, via []*http.Request) error {
			if len(via) >= maxRedirects {
				return http.ErrUseLastResponse
			}
			if next.URL.Scheme != "https" && !(opts.AllowInsecure && next.URL.Scheme == "http") {
				return &usersecrets.Blocked{Reason: "redirect target must use https"}
			}
			next.Header.Del("Cookie")
			next.Header.Del("Authorization")
			return nil
		},
	}

	resp, err := client.Do(req)
	if err != nil {
		var blocked *usersecrets.Blocked
		if errors.As(err, &blocked) {
			return Result{}, blocked
		}
		if errors.Is(err, context.DeadlineExceeded) {
			return Result{}, fmt.Errorf("request timed out after %s", fetchTimeout)
		}
		return Result{}, err
	}
	defer resp.Body.Close()

	raw, err := io.ReadAll(io.LimitReader(resp.Body, maxResponseBytes+1))
	if err != nil {
		return Result{}, fmt.Errorf("reading response: %w", err)
	}
	bodyTruncated := len(raw) > maxResponseBytes
	if bodyTruncated {
		raw = raw[:maxResponseBytes]
	}

	contentType := resp.Header.Get("Content-Type")
	finalURL := opts.URL
	if resp.Request != nil && resp.Request.URL != nil {
		finalURL = resp.Request.URL.String()
	}

	out := Result{
		URL:           opts.URL,
		Status:        resp.StatusCode,
		ContentType:   contentType,
		Untrusted:     true,
		BodyTruncated: bodyTruncated,
	}
	if finalURL != opts.URL {
		out.FinalURL = finalURL
	}

	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		out.Format = "text"
		out.Text, out.Truncated = clipText(string(raw), min(maxChars, 4000))
		return out, nil
	}

	detected := format
	if detected == "auto" {
		detected = detectFormat(contentType, raw)
	}
	out.Format = detected

	switch detected {
	case "json":
		return parseJSONResult(out, raw, opts, maxChars)
	case "feed":
		return parseFeedResult(out, raw, opts, maxChars)
	case "csv":
		return parseCSVResult(out, raw, opts)
	case "html":
		return parseHTMLResult(out, raw, finalURL, opts, maxChars)
	default:
		out.Text, out.Truncated = clipText(string(raw), maxChars)
		return out, nil
	}
}

func detectFormat(contentType string, raw []byte) string {
	mediaType, _, _ := mime.ParseMediaType(contentType)
	mediaType = strings.ToLower(mediaType)
	trimmed := bytes.TrimSpace(raw)

	switch {
	case mediaType == "application/json" || strings.HasSuffix(mediaType, "+json"):
		return "json"
	case mediaType == "application/rss+xml" || mediaType == "application/atom+xml":
		return "feed"
	case mediaType == "text/csv" || mediaType == "application/csv":
		return "csv"
	case mediaType == "text/html" || mediaType == "application/xhtml+xml":
		return "html"
	case mediaType == "application/xml" || mediaType == "text/xml":
		if looksLikeFeed(trimmed) {
			return "feed"
		}
		return "text"
	}

	// Sniff body when Content-Type is missing or generic.
	if len(trimmed) > 0 && (trimmed[0] == '{' || trimmed[0] == '[') && json.Valid(trimmed) {
		return "json"
	}
	if looksLikeFeed(trimmed) {
		return "feed"
	}
	lowerHead := strings.ToLower(string(trimmed[:min(len(trimmed), 256)]))
	if strings.Contains(lowerHead, "<!doctype html") || strings.Contains(lowerHead, "<html") {
		return "html"
	}
	return "text"
}

func looksLikeFeed(trimmed []byte) bool {
	head := strings.ToLower(string(trimmed[:min(len(trimmed), 512)]))
	return strings.Contains(head, "<rss") || strings.Contains(head, "<feed") || strings.Contains(head, "<rdf:rdf")
}

func parseJSONResult(out Result, raw []byte, opts FetchOptions, maxChars int) (Result, error) {
	var parsed any
	if err := json.Unmarshal(raw, &parsed); err != nil {
		if out.BodyTruncated {
			return out, fmt.Errorf("JSON response exceeded %d bytes and was truncated before parsing", maxResponseBytes)
		}
		return out, fmt.Errorf("invalid JSON response: %w", err)
	}

	itemsPath := strings.TrimSpace(opts.ItemsPath)
	var target any = parsed
	if itemsPath != "" {
		target = EvalPath(parsed, itemsPath)
	}

	if arr, ok := target.([]any); ok {
		res, err := FilterAndProject(arr, opts.Query)
		if err != nil {
			return Result{}, err
		}
		out.Items = res.Items
		out.TotalItems = res.TotalItems
		out.MatchedItems = res.MatchedItems
		out.ReturnedItems = res.ReturnedItems
		out.Truncated = res.Truncated
		return out, nil
	}

	if itemsPath != "" {
		if target == nil {
			out.Items = []any{}
			if m, ok := parsed.(map[string]any); ok {
				out.TopLevelKeys = sortedKeys(m)
				out.Hint = fmt.Sprintf("items_path %q matched nothing; available top-level keys: %s", itemsPath, strings.Join(out.TopLevelKeys, ", "))
			}
			return out, nil
		}
		// Single object/value at items_path: wrap if projection requested, else return as data.
		if len(opts.Query.Fields) > 0 {
			res, err := FilterAndProject([]any{target}, opts.Query)
			if err != nil {
				return Result{}, err
			}
			out.Items = res.Items
			out.TotalItems = res.TotalItems
			out.MatchedItems = res.MatchedItems
			out.ReturnedItems = res.ReturnedItems
			return out, nil
		}
		out.Data = target
		return boundDataField(out, maxChars), nil
	}

	if m, ok := parsed.(map[string]any); ok {
		out.TopLevelKeys = sortedKeys(m)
		// If the caller supplied projection/filtering options against an object
		// without items_path and the object has a single array field, suggest it.
		if len(opts.Query.Fields) > 0 || len(opts.Query.Where) > 0 || opts.Query.Since != "" {
			var arrKeys []string
			for _, k := range out.TopLevelKeys {
				if _, ok := m[k].([]any); ok {
					arrKeys = append(arrKeys, k)
				}
			}
			if len(arrKeys) == 1 {
				res, err := FilterAndProject(m[arrKeys[0]].([]any), opts.Query)
				if err != nil {
					return Result{}, err
				}
				out.Items = res.Items
				out.TotalItems = res.TotalItems
				out.MatchedItems = res.MatchedItems
				out.ReturnedItems = res.ReturnedItems
				out.Truncated = res.Truncated
				return out, nil
			}
		}
	}

	out.Data = parsed
	return boundDataField(out, maxChars), nil
}

func boundDataField(out Result, maxChars int) Result {
	b, err := json.Marshal(out.Data)
	if err != nil || len(b) <= maxChars {
		return out
	}
	out.Data = nil
	out.Text, out.Truncated = clipText(string(b), maxChars)
	out.Hint = "JSON response exceeded max_chars; pass items_path, fields, where, or since to extract compact rows."
	return out
}

func parseCSVResult(out Result, raw []byte, opts FetchOptions) (Result, error) {
	r := csv.NewReader(bytes.NewReader(raw))
	r.FieldsPerRecord = -1
	rows, err := r.ReadAll()
	if err != nil {
		return Result{}, fmt.Errorf("invalid CSV response: %w", err)
	}
	if len(rows) == 0 {
		out.Items = []any{}
		return out, nil
	}
	headers := rows[0]
	for i := range headers {
		headers[i] = strings.TrimSpace(strings.TrimPrefix(headers[i], "\ufeff"))
	}
	items := make([]any, 0, max(0, len(rows)-1))
	for _, rec := range rows[1:] {
		obj := make(map[string]any, len(headers))
		for i, h := range headers {
			if h == "" {
				continue
			}
			if i < len(rec) {
				obj[h] = rec[i]
			} else {
				obj[h] = ""
			}
		}
		items = append(items, obj)
	}
	res, err := FilterAndProject(items, opts.Query)
	if err != nil {
		return Result{}, err
	}
	out.Items = res.Items
	out.TotalItems = res.TotalItems
	out.MatchedItems = res.MatchedItems
	out.ReturnedItems = res.ReturnedItems
	out.Truncated = res.Truncated
	return out, nil
}

type rssDoc struct {
	Channel struct {
		Title       string `xml:"title"`
		Description string `xml:"description"`
		Link        string `xml:"link"`
		Items       []struct {
			GUID        string   `xml:"guid"`
			Title       string   `xml:"title"`
			Link        string   `xml:"link"`
			Description string   `xml:"description"`
			Author      string   `xml:"author"`
			Creator     string   `xml:"creator"`
			PubDate     string   `xml:"pubDate"`
			Categories  []string `xml:"category"`
		} `xml:"item"`
	} `xml:"channel"`
}

type atomDoc struct {
	Title    string `xml:"title"`
	Subtitle string `xml:"subtitle"`
	Links    []struct {
		Href string `xml:"href,attr"`
		Rel  string `xml:"rel,attr"`
	} `xml:"link"`
	Entries []struct {
		ID      string `xml:"id"`
		Title   string `xml:"title"`
		Summary string `xml:"summary"`
		Content string `xml:"content"`
		Author  struct {
			Name string `xml:"name"`
		} `xml:"author"`
		Published string `xml:"published"`
		Updated   string `xml:"updated"`
		Links     []struct {
			Href string `xml:"href,attr"`
			Rel  string `xml:"rel,attr"`
		} `xml:"link"`
		Categories []struct {
			Term string `xml:"term,attr"`
		} `xml:"category"`
	} `xml:"entry"`
}

func parseFeedResult(out Result, raw []byte, opts FetchOptions, maxChars int) (Result, error) {
	var items []any
	var rss rssDoc
	if err := xml.Unmarshal(raw, &rss); err == nil && (rss.Channel.Title != "" || len(rss.Channel.Items) > 0) {
		out.Title = strings.TrimSpace(rss.Channel.Title)
		out.Description = strings.TrimSpace(rss.Channel.Description)
		out.CanonicalURL = strings.TrimSpace(rss.Channel.Link)
		for _, it := range rss.Channel.Items {
			author := strings.TrimSpace(it.Author)
			if author == "" {
				author = strings.TrimSpace(it.Creator)
			}
			pub := normalizeDateString(it.PubDate)
			cats := make([]any, 0, len(it.Categories))
			for _, c := range it.Categories {
				if c = strings.TrimSpace(c); c != "" {
					cats = append(cats, c)
				}
			}
			summary, _ := clipText(stripHTMLToText(it.Description), 1000)
			items = append(items, map[string]any{
				"id":           strings.TrimSpace(it.GUID),
				"title":        strings.TrimSpace(it.Title),
				"url":          strings.TrimSpace(it.Link),
				"summary":      summary,
				"author":       author,
				"published_at": pub,
				"categories":   cats,
			})
		}
	} else {
		var atom atomDoc
		if err := xml.Unmarshal(raw, &atom); err != nil {
			out.Format = "text"
			out.Text, out.Truncated = clipText(string(raw), maxChars)
			return out, nil
		}
		out.Title = strings.TrimSpace(atom.Title)
		out.Description = strings.TrimSpace(atom.Subtitle)
		for _, l := range atom.Links {
			if l.Rel == "" || l.Rel == "alternate" {
				out.CanonicalURL = strings.TrimSpace(l.Href)
				break
			}
		}
		for _, en := range atom.Entries {
			link := ""
			for _, l := range en.Links {
				if l.Rel == "" || l.Rel == "alternate" {
					link = strings.TrimSpace(l.Href)
					break
				}
			}
			if link == "" && len(en.Links) > 0 {
				link = strings.TrimSpace(en.Links[0].Href)
			}
			body := en.Summary
			if strings.TrimSpace(body) == "" {
				body = en.Content
			}
			summary, _ := clipText(stripHTMLToText(body), 1000)
			cats := make([]any, 0, len(en.Categories))
			for _, c := range en.Categories {
				if t := strings.TrimSpace(c.Term); t != "" {
					cats = append(cats, t)
				}
			}
			pub := normalizeDateString(en.Published)
			upd := normalizeDateString(en.Updated)
			if pub == "" {
				pub = upd
			}
			items = append(items, map[string]any{
				"id":           strings.TrimSpace(en.ID),
				"title":        strings.TrimSpace(en.Title),
				"url":          link,
				"summary":      summary,
				"author":       strings.TrimSpace(en.Author.Name),
				"published_at": pub,
				"updated_at":   upd,
				"categories":   cats,
			})
		}
	}

	res, err := FilterAndProject(items, opts.Query)
	if err != nil {
		return Result{}, err
	}
	out.Items = res.Items
	out.TotalItems = res.TotalItems
	out.MatchedItems = res.MatchedItems
	out.ReturnedItems = res.ReturnedItems
	out.Truncated = res.Truncated
	return out, nil
}

func parseHTMLResult(out Result, raw []byte, baseRawURL string, opts FetchOptions, maxChars int) (Result, error) {
	doc, err := html.Parse(bytes.NewReader(raw))
	if err != nil {
		out.Text, out.Truncated = clipText(string(raw), maxChars)
		return out, nil
	}
	baseURL, _ := url.Parse(baseRawURL)

	og := map[string]string{}
	seenLinks := map[string]bool{}
	var textBuf strings.Builder
	var mainNode *html.Node

	var findMain func(*html.Node)
	findMain = func(n *html.Node) {
		if mainNode != nil {
			return
		}
		if n.Type == html.ElementNode && (n.Data == "main" || n.Data == "article") {
			mainNode = n
			return
		}
		for c := n.FirstChild; c != nil; c = c.NextSibling {
			findMain(c)
		}
	}
	findMain(doc)

	var walk func(*html.Node)
	walk = func(n *html.Node) {
		if n.Type == html.ElementNode {
			switch n.Data {
			case "title":
				if out.Title == "" {
					out.Title = collapseWS(nodeText(n))
				}
				return
			case "meta":
				name := strings.ToLower(attrVal(n, "name"))
				prop := strings.ToLower(attrVal(n, "property"))
				content := strings.TrimSpace(attrVal(n, "content"))
				if content != "" {
					if name == "description" && out.Description == "" {
						out.Description = content
					}
					if strings.HasPrefix(prop, "og:") {
						og[strings.TrimPrefix(prop, "og:")] = content
					}
					if (prop == "article:published_time" || name == "date" || name == "pubdate") && out.PublishedAt == "" {
						out.PublishedAt = normalizeDateString(content)
					}
				}
				return
			case "link":
				if strings.EqualFold(attrVal(n, "rel"), "canonical") && out.CanonicalURL == "" {
					if href := resolveHref(baseURL, attrVal(n, "href")); href != "" {
						out.CanonicalURL = href
					}
				}
				return
			case "time":
				if out.PublishedAt == "" {
					if dt := strings.TrimSpace(attrVal(n, "datetime")); dt != "" {
						out.PublishedAt = normalizeDateString(dt)
					}
				}
			case "script":
				typ := strings.ToLower(strings.TrimSpace(attrVal(n, "type")))
				if typ == "application/ld+json" || strings.HasPrefix(typ, "application/ld+json;") {
					body := strings.TrimSpace(nodeText(n))
					if body != "" {
						var ld any
						if json.Unmarshal([]byte(body), &ld) == nil && ld != nil {
							out.JSONLD = append(out.JSONLD, ld)
						}
					}
				}
				return
			case "style", "noscript", "svg", "template", "iframe":
				return
			case "h1", "h2", "h3":
				if len(out.Headings) < maxHTMLHeadings {
					if h := collapseWS(nodeText(n)); h != "" {
						out.Headings = append(out.Headings, h)
					}
				}
			case "table":
				if len(out.Tables) < maxHTMLTables {
					if tbl := extractTable(n); len(tbl.Rows) > 0 || len(tbl.Headers) > 0 {
						out.Tables = append(out.Tables, tbl)
					}
				}
			case "a":
				if opts.IncludeLinks && len(out.Links) < maxHTMLLinks {
					if href := resolveHref(baseURL, attrVal(n, "href")); href != "" && !seenLinks[href] {
						seenLinks[href] = true
						out.Links = append(out.Links, Link{Text: collapseWS(nodeText(n)), URL: href})
					}
				}
			}
		}
		for c := n.FirstChild; c != nil; c = c.NextSibling {
			walk(c)
		}
	}
	walk(doc)

	if len(og) > 0 {
		out.OpenGraph = og
		if out.Title == "" {
			out.Title = og["title"]
		}
		if out.Description == "" {
			out.Description = og["description"]
		}
	}

	textRoot := mainNode
	if textRoot == nil {
		textRoot = doc
	}
	extractReadableText(textRoot, &textBuf, mainNode == nil)
	cleanText := normalizeParagraphs(textBuf.String())
	if cleanText == "" && mainNode != nil {
		textBuf.Reset()
		extractReadableText(doc, &textBuf, false)
		cleanText = normalizeParagraphs(textBuf.String())
	}
	out.Text, out.Truncated = clipText(cleanText, maxChars)

	// Allow items_path / projection / filtering over embedded JSON-LD when asked.
	if strings.TrimSpace(opts.ItemsPath) != "" && len(out.JSONLD) > 0 {
		target := EvalPath(out.JSONLD, opts.ItemsPath)
		if arr, ok := target.([]any); ok {
			res, err := FilterAndProject(arr, opts.Query)
			if err != nil {
				return Result{}, err
			}
			out.Items = res.Items
			out.TotalItems = res.TotalItems
			out.MatchedItems = res.MatchedItems
			out.ReturnedItems = res.ReturnedItems
			out.Truncated = out.Truncated || res.Truncated
		}
	}

	return out, nil
}

func extractReadableText(n *html.Node, b *strings.Builder, skipChrome bool) {
	if n.Type == html.TextNode {
		t := collapseWS(n.Data)
		if t != "" {
			if b.Len() > 0 {
				last := b.String()[b.Len()-1]
				if last != '\n' && last != ' ' {
					b.WriteByte(' ')
				}
			}
			b.WriteString(t)
		}
		return
	}
	if n.Type == html.ElementNode {
		switch n.Data {
		case "script", "style", "noscript", "svg", "template", "iframe", "head":
			return
		case "nav", "footer", "aside":
			if skipChrome {
				return
			}
		case "p", "div", "section", "article", "li", "tr", "br", "h1", "h2", "h3", "h4", "h5", "h6", "blockquote", "pre":
			if b.Len() > 0 && b.String()[b.Len()-1] != '\n' {
				b.WriteByte('\n')
			}
		}
	}
	for c := n.FirstChild; c != nil; c = c.NextSibling {
		extractReadableText(c, b, skipChrome)
	}
	if n.Type == html.ElementNode {
		switch n.Data {
		case "p", "li", "tr", "h1", "h2", "h3", "h4", "h5", "h6", "blockquote", "pre":
			if b.Len() > 0 && b.String()[b.Len()-1] != '\n' {
				b.WriteByte('\n')
			}
		}
	}
}

func extractTable(tbl *html.Node) Table {
	var out Table
	var walk func(*html.Node)
	walk = func(n *html.Node) {
		if n.Type == html.ElementNode && n.Data == "tr" {
			var cells []string
			allTH := true
			for c := n.FirstChild; c != nil; c = c.NextSibling {
				if c.Type == html.ElementNode && (c.Data == "th" || c.Data == "td") {
					if c.Data != "th" {
						allTH = false
					}
					cells = append(cells, collapseWS(nodeText(c)))
				}
			}
			if len(cells) > 0 {
				if allTH && len(out.Headers) == 0 && len(out.Rows) == 0 {
					out.Headers = cells
				} else if len(out.Rows) < maxTableRows {
					out.Rows = append(out.Rows, cells)
				}
			}
			return
		}
		for c := n.FirstChild; c != nil; c = c.NextSibling {
			walk(c)
		}
	}
	walk(tbl)
	return out
}

func stripHTMLToText(s string) string {
	if !strings.Contains(s, "<") {
		return collapseWS(s)
	}
	doc, err := html.Parse(strings.NewReader(s))
	if err != nil {
		return collapseWS(s)
	}
	var b strings.Builder
	extractReadableText(doc, &b, false)
	return normalizeParagraphs(b.String())
}

func attrVal(n *html.Node, key string) string {
	for _, a := range n.Attr {
		if strings.EqualFold(a.Key, key) {
			return a.Val
		}
	}
	return ""
}

func nodeText(n *html.Node) string {
	var b strings.Builder
	var walk func(*html.Node)
	walk = func(cur *html.Node) {
		if cur.Type == html.TextNode {
			b.WriteString(cur.Data)
		}
		for c := cur.FirstChild; c != nil; c = c.NextSibling {
			walk(c)
		}
	}
	walk(n)
	return b.String()
}

func resolveHref(base *url.URL, raw string) string {
	raw = strings.TrimSpace(raw)
	if raw == "" || strings.HasPrefix(raw, "#") || strings.HasPrefix(strings.ToLower(raw), "javascript:") || strings.HasPrefix(strings.ToLower(raw), "mailto:") {
		return ""
	}
	u, err := url.Parse(raw)
	if err != nil {
		return ""
	}
	if base != nil {
		u = base.ResolveReference(u)
	}
	if u.Scheme != "http" && u.Scheme != "https" {
		return ""
	}
	u.Fragment = ""
	return u.String()
}

func collapseWS(s string) string {
	return strings.Join(strings.Fields(s), " ")
}

func normalizeParagraphs(s string) string {
	lines := strings.Split(s, "\n")
	var out []string
	for _, line := range lines {
		if line = collapseWS(line); line != "" {
			out = append(out, line)
		}
	}
	return strings.Join(out, "\n")
}

func normalizeDateString(raw string) string {
	raw = strings.TrimSpace(raw)
	if raw == "" {
		return ""
	}
	if t, ok := ParseTime(raw); ok {
		return t.Format(time.RFC3339)
	}
	return raw
}

func clipText(s string, maxChars int) (string, bool) {
	if utf8.RuneCountInString(s) <= maxChars {
		return s, false
	}
	r := []rune(s)
	return string(r[:maxChars]), true
}

func sortedKeys(m map[string]any) []string {
	keys := make([]string, 0, len(m))
	for k := range m {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	return keys
}
