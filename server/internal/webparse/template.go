// Package webparse fetches public HTTPS URLs (or prompt-supplied URL templates
// with strictly validated slug parameters) through an SSRF-checked transport
// and parses JSON, RSS/Atom feeds, CSV, HTML, and plain text into bounded,
// structured responses.
package webparse

import (
	"fmt"
	"net/url"
	"regexp"
	"strings"
)

const (
	MaxURLLength    = 4000
	MaxPlaceholders = 8
)

var (
	placeholderNameRE = regexp.MustCompile(`^[a-zA-Z_][a-zA-Z0-9_]{0,31}$`)
	// SlugRE constrains template placeholder values so an agent can supply only
	// a short lowercase identifier — never arbitrary paths, query strings,
	// hostnames, or exfiltrated workspace data.
	SlugRE = regexp.MustCompile(`^[a-z0-9][a-z0-9-]{0,63}$`)
)

// ValidationError marks malformed caller input (mapped to HTTP 422 in agentapi).
type ValidationError struct {
	Field   string
	Message string
}

func (e *ValidationError) Error() string {
	return fmt.Sprintf("%s: %s", e.Field, e.Message)
}

func invalid(field, format string, args ...any) error {
	return &ValidationError{Field: field, Message: fmt.Sprintf(format, args...)}
}

// ResolveTemplate validates rawURL and substitutes {name} placeholders using
// params. Every placeholder value must match SlugRE. When rawURL has no
// placeholders, params must be empty.
func ResolveTemplate(rawURL string, params map[string]string, allowInsecure bool) (resolved string, isTemplate bool, err error) {
	rawURL = strings.TrimSpace(rawURL)
	if rawURL == "" {
		return "", false, invalid("url", "must not be empty")
	}
	if len(rawURL) > MaxURLLength {
		return "", false, invalid("url", "must be at most %d characters", MaxURLLength)
	}
	if strings.ContainsAny(rawURL, "\r\n\t ") {
		return "", false, invalid("url", "must not contain whitespace")
	}

	schemePrefix := "https://"
	hasHTTPS := strings.HasPrefix(rawURL, "https://")
	hasHTTP := allowInsecure && strings.HasPrefix(rawURL, "http://")
	if !hasHTTPS && !hasHTTP {
		return "", false, invalid("url", "must start with https://")
	}
	if hasHTTP {
		schemePrefix = "http://"
	}

	// Scan placeholders and reject unbalanced braces.
	type span struct {
		start, end int
		name       string
	}
	var spans []span
	for i := 0; i < len(rawURL); i++ {
		switch rawURL[i] {
		case '{':
			closeIdx := strings.IndexByte(rawURL[i+1:], '}')
			if closeIdx < 0 {
				return "", false, invalid("url", "unclosed '{' placeholder")
			}
			end := i + 1 + closeIdx
			name := rawURL[i+1 : end]
			if !placeholderNameRE.MatchString(name) {
				return "", false, invalid("url", "invalid placeholder {%s}", name)
			}
			spans = append(spans, span{start: i, end: end + 1, name: name})
			if len(spans) > MaxPlaceholders {
				return "", false, invalid("url", "at most %d placeholders allowed", MaxPlaceholders)
			}
			i = end
		case '}':
			return "", false, invalid("url", "unexpected '}' in url")
		}
	}

	if len(spans) == 0 {
		if len(params) > 0 {
			return "", false, invalid("params", "params are only allowed when url contains {name} placeholders")
		}
		u, err := parsePublicURL(rawURL, allowInsecure)
		if err != nil {
			return "", false, err
		}
		return u.String(), false, nil
	}

	// Verify host safety in the template before substitution: no userinfo, and
	// placeholders in the host may only appear as subdomain labels ahead of at
	// least two literal trailing domain labels (e.g. "{org}.example.com").
	afterScheme := rawURL[len(schemePrefix):]
	hostEnd := strings.IndexAny(afterScheme, "/?#")
	rawHost := afterScheme
	if hostEnd >= 0 {
		rawHost = afterScheme[:hostEnd]
	}
	if rawHost == "" {
		return "", false, invalid("url", "missing host")
	}
	if strings.Contains(rawHost, "@") {
		return "", false, invalid("url", "must not contain credentials")
	}
	if strings.ContainsAny(rawHost, "{}") {
		hostNoPort := rawHost
		if colon := strings.LastIndexByte(hostNoPort, ':'); colon >= 0 && !strings.ContainsAny(hostNoPort[colon+1:], "{}") {
			hostNoPort = hostNoPort[:colon]
		}
		labels := strings.Split(hostNoPort, ".")
		if len(labels) < 3 {
			return "", false, invalid("url", "host placeholders require at least a fixed domain and TLD")
		}
		// Last two labels must be literal (no placeholders).
		for _, tail := range labels[len(labels)-2:] {
			if tail == "" || strings.ContainsAny(tail, "{}") {
				return "", false, invalid("url", "host placeholders may only appear in subdomain labels")
			}
		}
	}

	needed := map[string]bool{}
	for _, sp := range spans {
		needed[sp.name] = true
		val, ok := params[sp.name]
		if !ok {
			return "", true, invalid("params", "missing value for placeholder {%s}", sp.name)
		}
		if !SlugRE.MatchString(val) {
			return "", true, invalid("params", "value for {%s} must match ^[a-z0-9][a-z0-9-]{0,63}$", sp.name)
		}
	}
	for k := range params {
		if !needed[k] {
			return "", true, invalid("params", "unknown placeholder parameter %q", k)
		}
	}

	var b strings.Builder
	b.Grow(len(rawURL) + 32)
	prev := 0
	for _, sp := range spans {
		b.WriteString(rawURL[prev:sp.start])
		b.WriteString(params[sp.name])
		prev = sp.end
	}
	b.WriteString(rawURL[prev:])
	candidate := b.String()

	u, err := parsePublicURL(candidate, allowInsecure)
	if err != nil {
		return "", true, err
	}
	return u.String(), true, nil
}

func parsePublicURL(raw string, allowInsecure bool) (*url.URL, error) {
	u, err := url.Parse(raw)
	if err != nil || u.Host == "" {
		return nil, invalid("url", "must be a valid full https URL")
	}
	if u.User != nil {
		return nil, invalid("url", "must not contain credentials")
	}
	if u.Scheme != "https" && !(allowInsecure && u.Scheme == "http") {
		return nil, invalid("url", "must use https")
	}
	return u, nil
}

// TokenMentioned reports whether target appears verbatim in text at clean URL
// token boundaries so a URL prefix cannot be sliced out of a longer URL, while
// Markdown links, inline code, quotes, and sentence-ending punctuation match.
func TokenMentioned(text, target string) bool {
	if text == "" || target == "" {
		return false
	}
	offset := 0
	for {
		idx := strings.Index(text[offset:], target)
		if idx < 0 {
			return false
		}
		start := offset + idx
		end := start + len(target)
		if isLeftBoundary(text, start) && isRightBoundary(text, end) {
			return true
		}
		offset = start + 1
	}
}

func isLeftBoundary(s string, pos int) bool {
	if pos == 0 {
		return true
	}
	c := s[pos-1]
	return !isWordOrURLContinuation(c)
}

func isRightBoundary(s string, pos int) bool {
	if pos >= len(s) {
		return true
	}
	c := s[pos]
	switch c {
	case ' ', '\t', '\r', '\n', ')', ']', '>', '"', '\'', '`', ',', ';', '!':
		return true
	case '.':
		// Sentence-ending period (e.g. "Check https://example.com/a.") is a
		// boundary, whereas ".com" or ".json" continues the URL.
		if pos+1 >= len(s) {
			return true
		}
		return !isWordOrURLContinuation(s[pos+1])
	}
	return false
}

func isWordOrURLContinuation(c byte) bool {
	return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') ||
		c == '-' || c == '_' || c == '.' || c == '/' || c == '?' || c == '&' || c == '=' ||
		c == '%' || c == '+' || c == '~' || c == '#' || c == '{' || c == '}'
}
