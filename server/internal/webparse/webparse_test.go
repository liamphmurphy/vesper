package webparse

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/usersecrets"
)

func TestResolveTemplate(t *testing.T) {
	t.Run("exact URL without params", func(t *testing.T) {
		got, isTmpl, err := ResolveTemplate("https://api.example.com/v1/items?active=true", nil, false)
		if err != nil || isTmpl || got != "https://api.example.com/v1/items?active=true" {
			t.Fatalf("got (%q, %v, %v)", got, isTmpl, err)
		}
		if _, _, err := ResolveTemplate("https://api.example.com/v1/items", map[string]string{"slug": "acme"}, false); err == nil {
			t.Fatal("expected error when params supplied for non-template URL")
		}
	})

	t.Run("path and subdomain templates with valid slugs", func(t *testing.T) {
		got, isTmpl, err := ResolveTemplate("https://api.example.com/v1/{org}/boards/{board}?details=true",
			map[string]string{"org": "acme-labs", "board": "eng-2026"}, false)
		if err != nil || !isTmpl || got != "https://api.example.com/v1/acme-labs/boards/eng-2026?details=true" {
			t.Fatalf("got (%q, %v, %v)", got, isTmpl, err)
		}
		got, isTmpl, err = ResolveTemplate("https://{tenant}.example.com/feed.json", map[string]string{"tenant": "northwind"}, false)
		if err != nil || !isTmpl || got != "https://northwind.example.com/feed.json" {
			t.Fatalf("subdomain template got (%q, %v, %v)", got, isTmpl, err)
		}
	})

	t.Run("rejects unsafe templates and slugs", func(t *testing.T) {
		badCases := []struct {
			name   string
			url    string
			params map[string]string
		}{
			{"http scheme", "http://example.com/items", nil},
			{"userinfo", "https://user:pass@example.com/items", nil},
			{"unclosed brace", "https://example.com/{slug", map[string]string{"slug": "a"}},
			{"stray close brace", "https://example.com/slug}", nil},
			{"full host placeholder", "https://{host}/items", map[string]string{"host": "evil"}},
			{"tld placeholder", "https://api.{tld}/items", map[string]string{"tld": "com"}},
			{"two-label host placeholder", "https://{a}.com/items", map[string]string{"a": "evil"}},
			{"missing param", "https://example.com/{slug}", map[string]string{}},
			{"extra param", "https://example.com/{slug}", map[string]string{"slug": "ok", "extra": "ok"}},
			{"path traversal slug", "https://example.com/{slug}", map[string]string{"slug": "../secret"}},
			{"query injection slug", "https://example.com/{slug}", map[string]string{"slug": "a?d=secret"}},
			{"slash in slug", "https://example.com/{slug}", map[string]string{"slug": "a/b"}},
			{"uppercase slug", "https://example.com/{slug}", map[string]string{"slug": "Acme"}},
			{"leading dash slug", "https://example.com/{slug}", map[string]string{"slug": "-acme"}},
			{"dot in slug", "https://example.com/{slug}", map[string]string{"slug": "a.b"}},
			{"oversized slug", "https://example.com/{slug}", map[string]string{"slug": strings.Repeat("a", 65)}},
			{"empty slug", "https://example.com/{slug}", map[string]string{"slug": ""}},
		}
		for _, tc := range badCases {
			if got, _, err := ResolveTemplate(tc.url, tc.params, false); err == nil {
				t.Errorf("%s: expected error, got %q", tc.name, got)
			}
		}
	})
}

func TestTokenMentioned(t *testing.T) {
	tmpl := "https://api.example.com/v1/orgs/{slug}/items?details=true"
	okTexts := []string{
		tmpl,
		"Use " + tmpl + " for each org.",
		"Endpoint: `" + tmpl + "`",
		"See [API](" + tmpl + ")",
		`Template "` + tmpl + `"`,
		"Check " + tmpl + ".",
	}
	for _, txt := range okTexts {
		if !TokenMentioned(txt, tmpl) {
			t.Errorf("expected TokenMentioned(%q, %q) = true", txt, tmpl)
		}
	}

	// Prefix slicing must not match.
	badTargets := []string{
		"https://api.example.com",
		"https://api.example.com/v1/orgs/{slug}",
		"https://api.example.com/v1/orgs/{slug}/items",
		"https://api.example.com/v1/orgs/{slug}/items?details=tru",
	}
	source := "Fetch from " + tmpl + " weekly."
	for _, bad := range badTargets {
		if TokenMentioned(source, bad) {
			t.Errorf("prefix %q should not match inside %q", bad, source)
		}
	}
}

func TestFetchAndParseFormats(t *testing.T) {
	mux := http.NewServeMux()
	mux.HandleFunc("/api/items", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{
			"meta": {"total": 3},
			"entries": [
				{
					"id": "1",
					"title": "Senior Systems Engineer",
					"url": "https://example.com/1",
					"location": {"name": "Remote - US"},
					"isRemote": true,
					"publishedAt": "2026-11-28T10:00:00Z",
					"tags": [{"name": "go"}, {"name": "distributed"}]
				},
				{
					"id": "2",
					"title": "Product Designer",
					"url": "https://example.com/2",
					"location": {"name": "London"},
					"isRemote": false,
					"publishedAt": "2026-11-30T15:00:00Z",
					"tags": [{"name": "design"}]
				},
				{
					"id": "3",
					"title": "Staff Platform Engineer",
					"url": "https://example.com/3",
					"location": {"name": "Remote - Global"},
					"isRemote": true,
					"updatedAt": 1795910400000,
					"tags": [{"name": "go"}, {"name": "infra"}]
				},
				{
					"id": "4",
					"title": "Staff Backend Engineer (Old)",
					"url": "https://example.com/4",
					"location": {"name": "Remote"},
					"isRemote": true,
					"publishedAt": "2026-10-01T00:00:00Z"
				}
			]
		}`))
	})
	mux.HandleFunc("/api/large", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{"alpha":"` + strings.Repeat("z", 3000) + `","beta":123}`))
	})
	mux.HandleFunc("/feed.xml", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/rss+xml")
		_, _ = w.Write([]byte(`<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0"><channel>
  <title>Example Updates</title>
  <link>https://example.com</link>
  <item>
    <guid>a1</guid>
    <title>Release 2.0</title>
    <link>https://example.com/r2</link>
    <description><![CDATA[<p>Added <b>structured</b> feeds.</p>]]></description>
    <pubDate>Mon, 30 Nov 2026 12:00:00 GMT</pubDate>
    <category>releases</category>
  </item>
  <item>
    <guid>a0</guid>
    <title>Release 1.0</title>
    <link>https://example.com/r1</link>
    <description>Old release.</description>
    <pubDate>Thu, 01 Oct 2026 12:00:00 GMT</pubDate>
  </item>
</channel></rss>`))
	})
	mux.HandleFunc("/data.csv", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/csv")
		_, _ = w.Write([]byte("name,status,score\nAlpha,active,95\nBeta,archived,80\nGamma,active,70\n"))
	})
	mux.HandleFunc("/page.html", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		_, _ = w.Write([]byte(`<!doctype html>
<html><head>
  <title>Example Page</title>
  <meta name="description" content="Summary text">
  <meta property="og:title" content="OG Example">
  <meta property="article:published_time" content="2026-11-29T08:00:00Z">
  <link rel="canonical" href="/canonical">
  <script type="application/ld+json">{"@type":"ItemList","itemListElement":[{"name":"Item A","date":"2026-11-29"},{"name":"Item B","date":"2026-10-01"}]}</script>
</head><body>
  <nav>Skip nav chrome</nav>
  <main>
    <h1>Main Heading</h1>
    <p>Hello structured world.</p>
    <table><tr><th>Col1</th><th>Col2</th></tr><tr><td>A</td><td>1</td></tr></table>
    <a href="/docs">Docs</a>
  </main>
</body></html>`))
	})
	mux.HandleFunc("/redirect-http", func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, "http://example.com/insecure", http.StatusFound)
	})

	ts := httptest.NewServer(mux)
	defer ts.Close()
	ctx := context.Background()

	t.Run("JSON projection, fallback, since, where, sort, limit", func(t *testing.T) {
		res, err := FetchAndParse(ctx, FetchOptions{
			URL:           ts.URL + "/api/items",
			ItemsPath:     "entries",
			AllowInsecure: true,
			Transport:     ts.Client().Transport,
			Query: QueryOptions{
				Fields: map[string]string{
					"title":        "title",
					"url":          "url",
					"location":     "location.name",
					"remote":       "isRemote",
					"published_at": "publishedAt|updatedAt",
					"tags":         "tags[].name",
				},
				SinceField: "published_at",
				Since:      "2026-11-25",
				Where: []Filter{
					{Field: "remote", Op: "eq", Value: true},
					{Field: "title", Op: "regex", Value: "staff|senior"},
					{Field: "tags", Op: "contains", Value: "go"},
				},
				SortBy:    "published_at",
				SortOrder: "desc",
				Limit:     10,
			},
		})
		if err != nil {
			t.Fatal(err)
		}
		if res.Format != "json" || !res.Untrusted || res.TotalItems != 4 || res.MatchedItems != 2 || len(res.Items) != 2 {
			t.Fatalf("unexpected result: %+v", res)
		}
		first := res.Items[0].(map[string]any)
		second := res.Items[1].(map[string]any)
		if first["title"] != "Staff Platform Engineer" || second["title"] != "Senior Systems Engineer" {
			t.Fatalf("unexpected sort/filter order: %v, %v", first, second)
		}
	})

	t.Run("oversized raw JSON bounds output and lists keys", func(t *testing.T) {
		res, err := FetchAndParse(ctx, FetchOptions{
			URL:           ts.URL + "/api/large",
			MaxChars:      500,
			AllowInsecure: true,
			Transport:     ts.Client().Transport,
		})
		if err != nil {
			t.Fatal(err)
		}
		if !res.Truncated || res.Data != nil || len(res.TopLevelKeys) != 2 || res.Hint == "" {
			t.Fatalf("expected bounded JSON preview, got %+v", res)
		}
	})

	t.Run("RSS feed with since filter", func(t *testing.T) {
		res, err := FetchAndParse(ctx, FetchOptions{
			URL:           ts.URL + "/feed.xml",
			AllowInsecure: true,
			Transport:     ts.Client().Transport,
			Query:         QueryOptions{Since: "2026-11-01"},
		})
		if err != nil {
			t.Fatal(err)
		}
		if res.Format != "feed" || res.Title != "Example Updates" || len(res.Items) != 1 {
			t.Fatalf("feed result = %+v", res)
		}
		item := res.Items[0].(map[string]any)
		if item["title"] != "Release 2.0" || item["summary"] != "Added structured feeds." {
			t.Fatalf("feed item = %+v", item)
		}
	})

	t.Run("CSV parsing and filtering", func(t *testing.T) {
		res, err := FetchAndParse(ctx, FetchOptions{
			URL:           ts.URL + "/data.csv",
			AllowInsecure: true,
			Transport:     ts.Client().Transport,
			Query: QueryOptions{
				Where:     []Filter{{Field: "status", Op: "eq", Value: "active"}},
				SortBy:    "score",
				SortOrder: "desc",
			},
		})
		if err != nil {
			t.Fatal(err)
		}
		if res.Format != "csv" || len(res.Items) != 2 || res.Items[0].(map[string]any)["name"] != "Alpha" {
			t.Fatalf("csv result = %+v", res)
		}
	})

	t.Run("HTML metadata, table, links, and JSON-LD items_path", func(t *testing.T) {
		res, err := FetchAndParse(ctx, FetchOptions{
			URL:           ts.URL + "/page.html",
			IncludeLinks:  true,
			ItemsPath:     "0.itemListElement",
			AllowInsecure: true,
			Transport:     ts.Client().Transport,
			Query:         QueryOptions{SinceField: "date", Since: "2026-11-01"},
		})
		if err != nil {
			t.Fatal(err)
		}
		if res.Format != "html" || res.Title != "Example Page" || res.Description != "Summary text" || res.PublishedAt != "2026-11-29T08:00:00Z" {
			t.Fatalf("html metadata = %+v", res)
		}
		if len(res.Tables) != 1 || len(res.Tables[0].Headers) != 2 || len(res.Links) != 1 || !strings.HasSuffix(res.Links[0].URL, "/docs") {
			t.Fatalf("html tables/links = %+v %+v", res.Tables, res.Links)
		}
		if !strings.Contains(res.Text, "Hello structured world.") || strings.Contains(res.Text, "Skip nav chrome") {
			t.Fatalf("html readable text = %q", res.Text)
		}
		if len(res.Items) != 1 || res.Items[0].(map[string]any)["name"] != "Item A" {
			t.Fatalf("html json-ld items = %+v", res.Items)
		}
	})

	t.Run("default SafeTransport blocks loopback SSRF", func(t *testing.T) {
		_, err := FetchAndParse(ctx, FetchOptions{URL: "https://127.0.0.1:1/secret"})
		var blocked *usersecrets.Blocked
		if !errors.As(err, &blocked) {
			t.Fatalf("expected SSRF Blocked error, got %v", err)
		}
	})

	t.Run("blocks https to http downgrade redirect", func(t *testing.T) {
		// AllowInsecure is false here, with a custom round-tripper serving the redirect.
		_, err := FetchAndParse(ctx, FetchOptions{
			URL: strings.Replace(ts.URL, "http://", "https://", 1) + "/redirect-http",
			Transport: roundTripFunc(func(r *http.Request) (*http.Response, error) {
				u := *r.URL
				u.Scheme = "http"
				r2 := r.Clone(r.Context())
				r2.URL = &u
				return ts.Client().Transport.RoundTrip(r2)
			}),
		})
		var blocked *usersecrets.Blocked
		if !errors.As(err, &blocked) {
			t.Fatalf("expected redirect downgrade Blocked error, got %v", err)
		}
	})
}

type roundTripFunc func(*http.Request) (*http.Response, error)

func (f roundTripFunc) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }
