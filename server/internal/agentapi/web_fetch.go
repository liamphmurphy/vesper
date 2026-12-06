package agentapi

import (
	"context"
	"errors"
	"strings"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/usersecrets"
	"github.com/liamphmurphy/vesper/server/internal/webparse"
)

type FetchURLFilter struct {
	Field         string `json:"field" jsonschema:"Projected field name or dot-path into the raw item (e.g. 'location.name', 'tags[].name', or 'a|b' fallback)"`
	Op            string `json:"op" jsonschema:"Comparison operator: eq, neq, contains, not_contains, regex, gt, gte, lt, lte, exists, in"`
	Value         any    `json:"value,omitempty" jsonschema:"Comparison value (string, number, boolean, RFC3339/ISO date, or array for 'in')"`
	CaseSensitive bool   `json:"case_sensitive,omitempty" jsonschema:"When true, string comparisons are case-sensitive (default false)"`
}

type FetchURLIn struct {
	URL          string            `json:"url" jsonschema:"HTTPS URL or parameterized URL template with {name} placeholders. Must appear verbatim in the person's prompt, chat messages, or space instructions, or (without placeholders) be an exact URL returned by WebSearch in this run."`
	Params       map[string]string `json:"params,omitempty" jsonschema:"Values for {name} placeholders in a URL template. Each value must match ^[a-z0-9][a-z0-9-]{0,63}$."`
	Format       string            `json:"format,omitempty" jsonschema:"Force parser format: auto (default), json, html, feed, csv, or text"`
	ItemsPath    string            `json:"items_path,omitempty" jsonschema:"Dot-path to an array of items in JSON (or HTML JSON-LD), e.g. 'items', 'data.results', or '' for a root JSON array"`
	Fields       map[string]string `json:"fields,omitempty" jsonschema:"Project each item into named fields using dot-paths, array wildcards ('tags[].name'), and '|'-separated fallbacks (e.g. {'title': 'title|name', 'published_at': 'publishedAt|updated_at'})"`
	Where        []FetchURLFilter  `json:"where,omitempty" jsonschema:"Server-side filter predicates (all must match) evaluated before sorting and limit"`
	SinceField   string            `json:"since_field,omitempty" jsonschema:"Field or dot-path containing a date/timestamp (RFC3339, YYYY-MM-DD, RFC1123, or Unix sec/ms) for 'since' filtering; defaults to published_at|updated_at|created_at|date"`
	Since        string            `json:"since,omitempty" jsonschema:"Keep only items whose timestamp at since_field is on or after this ISO date or RFC3339 timestamp"`
	Search       string            `json:"search,omitempty" jsonschema:"Case-insensitive text filter matched across search_fields (or all values in each item)"`
	SearchFields []string          `json:"search_fields,omitempty" jsonschema:"Optional field names or dot-paths to restrict 'search' matching to"`
	SortBy       string            `json:"sort_by,omitempty" jsonschema:"Optional field name or dot-path to sort items by before offset/limit (date, number, and string aware)"`
	SortOrder    string            `json:"sort_order,omitempty" jsonschema:"Sort direction: asc or desc (default desc for dates/numbers, asc for strings)"`
	Limit        int               `json:"limit,omitempty" jsonschema:"Maximum items to return (default 50, max 200)"`
	Offset       int               `json:"offset,omitempty" jsonschema:"Zero-based offset into filtered/sorted items"`
	MaxChars     int               `json:"max_chars,omitempty" jsonschema:"Maximum text/body characters returned for HTML, text, or unprojected JSON (default 12000, max 40000)"`
	IncludeLinks bool              `json:"include_links,omitempty" jsonschema:"For HTML pages, include resolved page links (default false; up to 100 links when true)"`
}

func fetchURL(ctx context.Context, d Deps, c agents.Caller, in FetchURLIn) (any, error) {
	s, err := requireChat(ctx, d, c)
	if err != nil {
		return nil, err
	}
	if err := checkLocalOnlyEgressFor(ctx, d, c, s, "fetch_url"); err != nil {
		return nil, err
	}
	if c.RunID == nil {
		return nil, apperr.Conflict("fetch_url requires an active chat run")
	}
	run, err := d.Q.GetRun(ctx, store.GetRunParams{ID: *c.RunID, WorkspaceID: c.Agent.WorkspaceID})
	if err != nil {
		return nil, err
	}
	spec, err := runs.Spec(run)
	if err != nil || spec.HarnessOptions[agentdef.OptionWebSearch] != "true" {
		return nil, apperr.Conflict("web fetching is not enabled for this run")
	}

	rawTemplate := strings.TrimSpace(in.URL)
	resolvedURL, isTemplate, err := webparse.ResolveTemplate(rawTemplate, in.Params, d.WebFetchAllowInsecure)
	if err != nil {
		var ve *webparse.ValidationError
		if errors.As(err, &ve) {
			return nil, apperr.Invalid(ve.Field, "%s", ve.Message)
		}
		return nil, apperr.Invalid("url", "%s", err.Error())
	}

	allowed, err := fetchURLAuthorized(ctx, d, c, s, rawTemplate, isTemplate)
	if err != nil {
		return nil, err
	}
	if !allowed {
		if isTemplate {
			return nil, apperr.Conflict("URL template must appear verbatim in the person's prompt, chat messages, or space instructions")
		}
		if !agentdef.CapsOf(run.Harness).SearchResultURLs {
			return nil, apperr.Conflict("URL must appear verbatim in the person's prompt, chat messages, space instructions, or a web_search MCP tool result from this run; call web_search first, then fetch a returned URL exactly")
		}
		return nil, apperr.Conflict("URL must appear verbatim in the person's prompt, chat messages, space instructions, or one of this run's web_search / WebSearch results; search first, then fetch a result URL exactly")
	}

	filters := make([]webparse.Filter, len(in.Where))
	for i, f := range in.Where {
		filters[i] = webparse.Filter{
			Field:         f.Field,
			Op:            f.Op,
			Value:         f.Value,
			CaseSensitive: f.CaseSensitive,
		}
	}

	res, err := webparse.FetchAndParse(ctx, webparse.FetchOptions{
		URL:       resolvedURL,
		Format:    in.Format,
		ItemsPath: in.ItemsPath,
		Query: webparse.QueryOptions{
			Fields:       in.Fields,
			Where:        filters,
			SinceField:   in.SinceField,
			Since:        in.Since,
			Search:       in.Search,
			SearchFields: in.SearchFields,
			SortBy:       in.SortBy,
			SortOrder:    in.SortOrder,
			Limit:        in.Limit,
			Offset:       in.Offset,
		},
		MaxChars:      in.MaxChars,
		IncludeLinks:  in.IncludeLinks,
		Transport:     d.WebFetchTransport,
		AllowInsecure: d.WebFetchAllowInsecure,
	})
	if err != nil {
		var ve *webparse.ValidationError
		if errors.As(err, &ve) {
			return nil, apperr.Invalid(ve.Field, "%s", ve.Message)
		}
		var blocked *usersecrets.Blocked
		if errors.As(err, &blocked) {
			return nil, apperr.Invalid("url", "%s", blocked.Reason)
		}
		return nil, apperr.Invalid("url", "fetch failed: %s", err.Error())
	}
	return res, nil
}

// fetchURLAuthorized enforces the ADR "Assistant web access" exfiltration
// boundary for fetch_url:
//   - Any URL or parameterized URL template must appear verbatim (at clean URL
//     token boundaries) in a user message of this chat (which includes scheduled
//     task instructions) or in this chat's space instructions.
//   - A non-template exact URL may also match a link parsed from this run's own
//     successful WebSearch results.
func fetchURLAuthorized(ctx context.Context, d Deps, c agents.Caller, s *chatScope, rawTemplate string, isTemplate bool) (bool, error) {
	msgs, err := d.Q.ListMatchingChatUserMessages(ctx, store.ListMatchingChatUserMessagesParams{
		Text:      rawTemplate,
		SessionID: s.ChatID,
	})
	if err != nil {
		return false, err
	}
	for _, body := range msgs {
		if webparse.TokenMentioned(body, rawTemplate) {
			return true, nil
		}
	}
	if s.SpaceID != nil && *s.SpaceID != uuid.Nil {
		sp, err := d.Q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: *s.SpaceID, WorkspaceID: c.Agent.WorkspaceID, UserID: s.UserID})
		if err != nil && !errors.Is(err, pgx.ErrNoRows) {
			return false, err
		}
		if err == nil && webparse.TokenMentioned(sp.Instructions, rawTemplate) {
			return true, nil
		}
	}
	if !isTemplate && c.RunID != nil {
		return runs.RunWebSearchReturnedURL(ctx, d.Q, *c.RunID, rawTemplate)
	}
	return false, nil
}
