package calendar

import (
	"bytes"
	"context"
	"encoding/xml"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/netip"
	"net/url"
	"strconv"
	"strings"
	"time"
)

const (
	defaultCalDAVTimeout = 30 * time.Second
	maxCalDAVBodyBytes   = 32 << 20 // 32 MiB
)

// Attendee represents a calendar event participant.
type Attendee struct {
	Email  string `json:"email"`
	Name   string `json:"name,omitempty"`
	Status string `json:"status,omitempty"`
}

// ParsedEvent is a VEVENT extracted from an iCalendar payload.
type ParsedEvent struct {
	ExternalID     string
	CalendarName   string
	Title          string
	Notes          string
	Location       string
	URL            string
	StartAt        time.Time
	EndAt          time.Time
	AllDay         bool
	Timezone       string
	Status         string
	Attendees      []Attendee
	RecurrenceRule string
}

// ParsedTodo is a VTODO extracted from an iCalendar payload.
type ParsedTodo struct {
	ExternalID  string
	ListName    string
	Title       string
	Notes       string
	DueAt       *time.Time
	Priority    int
	Completed   bool
	CompletedAt *time.Time
}

// ParsedCalendar holds VEVENT and VTODO components parsed from iCalendar text.
type ParsedCalendar struct {
	CalendarName string
	Events       []ParsedEvent
	Todos        []ParsedTodo
}

// ParseICalendar parses an RFC 5545 iCalendar document into events and todos.
func ParseICalendar(raw string) (*ParsedCalendar, error) {
	lines := unfoldICalLines(raw)
	out := &ParsedCalendar{}

	type componentState int
	const (
		compNone componentState = iota
		compCalendar
		compEvent
		compTodo
		compOther
	)

	var stack []componentState
	curState := func() componentState {
		if len(stack) == 0 {
			return compNone
		}
		return stack[len(stack)-1]
	}

	var curEvent *ParsedEvent
	var curEventDur time.Duration
	var curEventHasEnd bool
	var curTodo *ParsedTodo

	for _, line := range lines {
		if strings.TrimSpace(line) == "" {
			continue
		}
		name, params, val, ok := parseICalLine(line)
		if !ok {
			continue
		}

		if name == "BEGIN" {
			switch strings.ToUpper(strings.TrimSpace(val)) {
			case "VCALENDAR":
				stack = append(stack, compCalendar)
			case "VEVENT":
				stack = append(stack, compEvent)
				curEvent = &ParsedEvent{
					CalendarName: out.CalendarName,
					Timezone:     "UTC",
					Status:       "confirmed",
				}
				curEventDur = 0
				curEventHasEnd = false
			case "VTODO":
				stack = append(stack, compTodo)
				curTodo = &ParsedTodo{
					ListName: out.CalendarName,
				}
			default:
				stack = append(stack, compOther)
			}
			continue
		}

		if name == "END" {
			upperVal := strings.ToUpper(strings.TrimSpace(val))
			if upperVal == "VEVENT" && curEvent != nil {
				if !curEventHasEnd && !curEvent.StartAt.IsZero() {
					if curEventDur > 0 {
						curEvent.EndAt = curEvent.StartAt.Add(curEventDur)
					} else if curEvent.AllDay {
						curEvent.EndAt = curEvent.StartAt.Add(24 * time.Hour)
					} else {
						curEvent.EndAt = curEvent.StartAt.Add(time.Hour)
					}
				}
				if curEvent.CalendarName == "" {
					curEvent.CalendarName = out.CalendarName
				}
				if curEvent.Title != "" || curEvent.ExternalID != "" {
					out.Events = append(out.Events, *curEvent)
				}
				curEvent = nil
			} else if upperVal == "VTODO" && curTodo != nil {
				if curTodo.ListName == "" {
					curTodo.ListName = out.CalendarName
				}
				if curTodo.Title != "" || curTodo.ExternalID != "" {
					out.Todos = append(out.Todos, *curTodo)
				}
				curTodo = nil
			}
			if len(stack) > 0 {
				stack = stack[:len(stack)-1]
			}
			continue
		}

		switch curState() {
		case compCalendar:
			if name == "X-WR-CALNAME" {
				out.CalendarName = unescapeICalText(val)
			}
		case compEvent:
			if curEvent == nil {
				continue
			}
			switch name {
			case "UID":
				curEvent.ExternalID = strings.TrimSpace(val)
			case "SUMMARY":
				curEvent.Title = unescapeICalText(val)
			case "DESCRIPTION":
				curEvent.Notes = unescapeICalText(val)
			case "LOCATION":
				curEvent.Location = unescapeICalText(val)
			case "URL":
				curEvent.URL = strings.TrimSpace(val)
			case "STATUS":
				curEvent.Status = normalizeEventStatus(val)
			case "RRULE":
				curEvent.RecurrenceRule = strings.TrimSpace(val)
			case "DTSTART":
				t, allDay, tz, err := parseICalTime(val, params)
				if err == nil {
					curEvent.StartAt = t
					curEvent.AllDay = allDay
					if tz != "" {
						curEvent.Timezone = tz
					}
				}
			case "DTEND":
				t, _, _, err := parseICalTime(val, params)
				if err == nil {
					curEvent.EndAt = t
					curEventHasEnd = true
				}
			case "DURATION":
				if d, err := parseICalDuration(val); err == nil && d > 0 {
					curEventDur = d
				}
			case "ATTENDEE":
				if att, ok := parseICalAttendee(val, params); ok {
					curEvent.Attendees = append(curEvent.Attendees, att)
				}
			}
		case compTodo:
			if curTodo == nil {
				continue
			}
			switch name {
			case "UID":
				curTodo.ExternalID = strings.TrimSpace(val)
			case "SUMMARY":
				curTodo.Title = unescapeICalText(val)
			case "DESCRIPTION":
				curTodo.Notes = unescapeICalText(val)
			case "DUE":
				if t, _, _, err := parseICalTime(val, params); err == nil {
					curTodo.DueAt = &t
				}
			case "COMPLETED":
				if t, _, _, err := parseICalTime(val, params); err == nil {
					curTodo.Completed = true
					curTodo.CompletedAt = &t
				}
			case "STATUS":
				if strings.EqualFold(strings.TrimSpace(val), "COMPLETED") {
					curTodo.Completed = true
				}
			case "PRIORITY":
				if p, err := strconv.Atoi(strings.TrimSpace(val)); err == nil {
					if p < 0 {
						p = 0
					}
					if p > 9 {
						p = 9
					}
					curTodo.Priority = p
				}
			}
		}
	}

	return out, nil
}

// FormatVEvent serializes an Event into an RFC 5545 VCALENDAR/VEVENT payload.
func FormatVEvent(ev Event) string {
	var b strings.Builder
	b.WriteString("BEGIN:VCALENDAR\r\n")
	b.WriteString("VERSION:2.0\r\n")
	b.WriteString("PRODID:-//Vesper//Calendar//EN\r\n")
	b.WriteString("BEGIN:VEVENT\r\n")

	uid := strings.TrimSpace(ev.ExternalID)
	if uid == "" {
		uid = ev.ID.String() + "@vesper.local"
	}
	b.WriteString("UID:" + uid + "\r\n")
	b.WriteString("DTSTAMP:" + time.Now().UTC().Format("20060102T150405Z") + "\r\n")

	if ev.AllDay {
		b.WriteString("DTSTART;VALUE=DATE:" + ev.StartAt.UTC().Format("20060102") + "\r\n")
		end := ev.EndAt.UTC()
		if !end.After(ev.StartAt.UTC()) {
			end = ev.StartAt.UTC().Add(24 * time.Hour)
		}
		b.WriteString("DTEND;VALUE=DATE:" + end.Format("20060102") + "\r\n")
	} else {
		b.WriteString("DTSTART:" + ev.StartAt.UTC().Format("20060102T150405Z") + "\r\n")
		b.WriteString("DTEND:" + ev.EndAt.UTC().Format("20060102T150405Z") + "\r\n")
	}

	b.WriteString("SUMMARY:" + escapeICalText(ev.Title) + "\r\n")
	if ev.Notes != "" {
		b.WriteString("DESCRIPTION:" + escapeICalText(ev.Notes) + "\r\n")
	}
	if ev.Location != "" {
		b.WriteString("LOCATION:" + escapeICalText(ev.Location) + "\r\n")
	}
	if ev.URL != "" {
		b.WriteString("URL:" + strings.TrimSpace(ev.URL) + "\r\n")
	}
	status := strings.ToUpper(normalizeEventStatus(ev.Status))
	b.WriteString("STATUS:" + status + "\r\n")
	if ev.RecurrenceRule != "" {
		b.WriteString("RRULE:" + strings.TrimSpace(ev.RecurrenceRule) + "\r\n")
	}
	for _, att := range ev.Attendees {
		email := strings.TrimSpace(att.Email)
		if email == "" {
			continue
		}
		var line strings.Builder
		line.WriteString("ATTENDEE")
		if att.Name != "" {
			line.WriteString(`;CN="` + strings.ReplaceAll(att.Name, `"`, `'`) + `"`)
		}
		if att.Status != "" {
			line.WriteString(";PARTSTAT=" + strings.ToUpper(strings.TrimSpace(att.Status)))
		}
		line.WriteString(":mailto:" + email + "\r\n")
		b.WriteString(line.String())
	}

	b.WriteString("END:VEVENT\r\n")
	b.WriteString("END:VCALENDAR\r\n")
	return b.String()
}

// unfoldICalLines joins RFC 5545 folded lines (CRLF/LF followed by space or tab).
func unfoldICalLines(raw string) []string {
	normalized := strings.ReplaceAll(raw, "\r\n", "\n")
	normalized = strings.ReplaceAll(normalized, "\r", "\n")
	rawLines := strings.Split(normalized, "\n")
	out := make([]string, 0, len(rawLines))
	for _, line := range rawLines {
		if len(line) > 0 && (line[0] == ' ' || line[0] == '\t') {
			if len(out) > 0 {
				out[len(out)-1] += line[1:]
			}
			continue
		}
		out = append(out, line)
	}
	return out
}

// parseICalLine splits "NAME;P1=V1;P2=\"V:2\":VALUE" into name, params, value.
func parseICalLine(line string) (name string, params map[string]string, value string, ok bool) {
	inQuotes := false
	colonIdx := -1
	for i := 0; i < len(line); i++ {
		switch line[i] {
		case '"':
			inQuotes = !inQuotes
		case ':':
			if !inQuotes {
				colonIdx = i
			}
		}
		if colonIdx >= 0 {
			break
		}
	}
	if colonIdx <= 0 {
		return "", nil, "", false
	}
	left := line[:colonIdx]
	value = line[colonIdx+1:]

	parts := splitOutsideQuotes(left, ';')
	name = strings.ToUpper(strings.TrimSpace(parts[0]))
	if name == "" {
		return "", nil, "", false
	}
	if len(parts) > 1 {
		params = make(map[string]string, len(parts)-1)
		for _, p := range parts[1:] {
			eq := strings.IndexByte(p, '=')
			if eq <= 0 {
				continue
			}
			k := strings.ToUpper(strings.TrimSpace(p[:eq]))
			v := strings.TrimSpace(p[eq+1:])
			v = strings.Trim(v, `"`)
			params[k] = v
		}
	}
	return name, params, value, true
}

func splitOutsideQuotes(s string, sep byte) []string {
	var parts []string
	inQuotes := false
	start := 0
	for i := 0; i < len(s); i++ {
		switch s[i] {
		case '"':
			inQuotes = !inQuotes
		case sep:
			if !inQuotes {
				parts = append(parts, s[start:i])
				start = i + 1
			}
		}
	}
	parts = append(parts, s[start:])
	return parts
}

func unescapeICalText(s string) string {
	var b strings.Builder
	b.Grow(len(s))
	for i := 0; i < len(s); i++ {
		if s[i] == '\\' && i+1 < len(s) {
			i++
			switch s[i] {
			case 'n', 'N':
				b.WriteByte('\n')
			case '\\':
				b.WriteByte('\\')
			case ',':
				b.WriteByte(',')
			case ';':
				b.WriteByte(';')
			default:
				b.WriteByte(s[i])
			}
			continue
		}
		b.WriteByte(s[i])
	}
	return b.String()
}

func escapeICalText(s string) string {
	s = strings.ReplaceAll(s, `\`, `\\`)
	s = strings.ReplaceAll(s, "\r\n", `\n`)
	s = strings.ReplaceAll(s, "\n", `\n`)
	s = strings.ReplaceAll(s, `,`, `\,`)
	s = strings.ReplaceAll(s, `;`, `\;`)
	return s
}

func parseICalTime(val string, params map[string]string) (time.Time, bool, string, error) {
	v := strings.TrimSpace(val)
	if v == "" {
		return time.Time{}, false, "", fmt.Errorf("empty iCal time")
	}
	tzName := ""
	if params != nil {
		tzName = strings.TrimSpace(params["TZID"])
	}
	isDateOnly := (params != nil && strings.EqualFold(params["VALUE"], "DATE")) || (len(v) == 8 && !strings.Contains(v, "T"))
	if isDateOnly {
		loc := time.UTC
		if tzName != "" {
			if l, err := time.LoadLocation(tzName); err == nil {
				loc = l
			}
		}
		t, err := time.ParseInLocation("20060102", v, loc)
		if err != nil {
			return time.Time{}, false, "", err
		}
		if tzName == "" {
			tzName = "UTC"
		}
		return t, true, tzName, nil
	}
	if strings.HasSuffix(v, "Z") || strings.HasSuffix(v, "z") {
		t, err := time.Parse("20060102T150405Z", strings.ToUpper(v))
		if err != nil {
			return time.Time{}, false, "", err
		}
		return t.UTC(), false, "UTC", nil
	}
	loc := time.UTC
	if tzName != "" {
		if l, err := time.LoadLocation(tzName); err == nil {
			loc = l
		}
	} else {
		tzName = "UTC"
	}
	t, err := time.ParseInLocation("20060102T150405", v, loc)
	if err != nil {
		return time.Time{}, false, "", err
	}
	return t, false, tzName, nil
}

func parseICalDuration(val string) (time.Duration, error) {
	s := strings.ToUpper(strings.TrimSpace(val))
	if s == "" {
		return 0, fmt.Errorf("empty duration")
	}
	if strings.HasPrefix(s, "+") {
		s = s[1:]
	}
	if !strings.HasPrefix(s, "P") {
		return 0, fmt.Errorf("invalid duration %q", val)
	}
	s = s[1:]
	var total time.Duration
	inTime := false
	num := 0
	hasNum := false
	for i := 0; i < len(s); i++ {
		c := s[i]
		if c == 'T' {
			inTime = true
			continue
		}
		if c >= '0' && c <= '9' {
			num = num*10 + int(c-'0')
			hasNum = true
			continue
		}
		if !hasNum {
			return 0, fmt.Errorf("invalid duration %q", val)
		}
		switch c {
		case 'W':
			total += time.Duration(num) * 7 * 24 * time.Hour
		case 'D':
			total += time.Duration(num) * 24 * time.Hour
		case 'H':
			total += time.Duration(num) * time.Hour
		case 'M':
			if inTime {
				total += time.Duration(num) * time.Minute
			}
		case 'S':
			total += time.Duration(num) * time.Second
		default:
			return 0, fmt.Errorf("unsupported duration unit %q in %q", c, val)
		}
		num = 0
		hasNum = false
	}
	return total, nil
}

func parseICalAttendee(val string, params map[string]string) (Attendee, bool) {
	v := strings.TrimSpace(val)
	if len(v) >= 7 && strings.EqualFold(v[:7], "mailto:") {
		v = strings.TrimSpace(v[7:])
	}
	if v == "" {
		return Attendee{}, false
	}
	att := Attendee{Email: v}
	if params != nil {
		att.Name = strings.TrimSpace(params["CN"])
		att.Status = strings.ToLower(strings.TrimSpace(params["PARTSTAT"]))
	}
	return att, true
}

func normalizeEventStatus(raw string) string {
	switch strings.ToLower(strings.TrimSpace(raw)) {
	case "tentative":
		return "tentative"
	case "cancelled", "canceled":
		return "cancelled"
	default:
		return "confirmed"
	}
}

// CalDAVClient fetches calendar events and todos via WebDAV REPORT calendar-query.
type CalDAVClient struct {
	HTTPClient *http.Client
}

// ValidateCalDAVURL enforces SSRF protections on CalDAV endpoints.
// HTTPS is required for non-loopback hosts; loopback (localhost, 127.0.0.1, ::1)
// is allowed on HTTP or HTTPS for local development and tests. Private LAN,
// link-local, and cloud metadata addresses are rejected.
func ValidateCalDAVURL(rawURL string) (*url.URL, error) {
	trimmed := strings.TrimSpace(rawURL)
	if trimmed == "" {
		return nil, fmt.Errorf("caldav: URL is required")
	}
	parsed, err := url.Parse(trimmed)
	if err != nil || parsed.Host == "" {
		return nil, fmt.Errorf("caldav: invalid URL %q", rawURL)
	}
	host := strings.ToLower(parsed.Hostname())
	if host == "" {
		return nil, fmt.Errorf("caldav: URL missing hostname")
	}

	isLoopback := host == "localhost"
	if ip, err := netip.ParseAddr(host); err == nil {
		if ip.IsLoopback() {
			isLoopback = true
		} else if isBlockedAddr(ip) {
			return nil, fmt.Errorf("caldav: blocked non-public IP %q", host)
		}
	}

	switch parsed.Scheme {
	case "https":
		// Allowed for public hosts and loopback.
	case "http":
		if !isLoopback {
			return nil, fmt.Errorf("caldav: HTTPS is required for non-loopback host %q", host)
		}
	default:
		return nil, fmt.Errorf("caldav: unsupported scheme %q", parsed.Scheme)
	}

	// If host is a hostname (not an IP literal and not localhost), verify resolved IPs
	// do not point at private, link-local, or loopback ranges.
	if !isLoopback {
		if _, err := netip.ParseAddr(host); err != nil {
			if ips, err := net.LookupIP(host); err == nil {
				for _, ip := range ips {
					if addr, ok := netip.AddrFromSlice(ip); ok {
						addr = addr.Unmap()
						if addr.IsLoopback() || isBlockedAddr(addr) {
							return nil, fmt.Errorf("caldav: host %q resolves to blocked address %s", host, addr)
						}
					}
				}
			}
		}
	}

	return parsed, nil
}

func isBlockedAddr(addr netip.Addr) bool {
	addr = addr.Unmap()
	return addr.IsPrivate() ||
		addr.IsLinkLocalUnicast() ||
		addr.IsLinkLocalMulticast() ||
		addr.IsMulticast() ||
		addr.IsUnspecified()
}

// FetchRange issues a CalDAV REPORT calendar-query for [start, end] and parses
// all returned calendar-data payloads.
func (c *CalDAVClient) FetchRange(ctx context.Context, rawURL, username, password string, start, end time.Time) (*ParsedCalendar, error) {
	parsed, err := ValidateCalDAVURL(rawURL)
	if err != nil {
		return nil, err
	}

	baseClient := c.HTTPClient
	var baseTransport http.RoundTripper = http.DefaultTransport
	timeout := defaultCalDAVTimeout
	if baseClient != nil {
		if baseClient.Transport != nil {
			baseTransport = baseClient.Transport
		}
		if baseClient.Timeout > 0 {
			timeout = baseClient.Timeout
		}
	}

	httpClient := &http.Client{
		Timeout: timeout,
		Transport: &scopedBasicAuthTransport{
			base:        baseTransport,
			allowedHost: strings.ToLower(parsed.Hostname()),
			username:    username,
			password:    password,
		},
	}

	reportBody := buildCalendarQueryXML(start, end)
	req, err := http.NewRequestWithContext(ctx, "REPORT", parsed.String(), strings.NewReader(reportBody))
	if err != nil {
		return nil, fmt.Errorf("caldav: build request: %w", err)
	}
	req.Header.Set("Depth", "1")
	req.Header.Set("Content-Type", "application/xml; charset=utf-8")

	resp, err := httpClient.Do(req)
	if err != nil {
		return nil, fmt.Errorf("caldav: request failed: %w", err)
	}
	defer resp.Body.Close()

	body, err := io.ReadAll(io.LimitReader(resp.Body, maxCalDAVBodyBytes))
	if err != nil {
		return nil, fmt.Errorf("caldav: read response: %w", err)
	}
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		msg := strings.TrimSpace(string(body))
		if len(msg) > 200 {
			msg = msg[:200]
		}
		return nil, fmt.Errorf("caldav: server returned HTTP %d: %s", resp.StatusCode, msg)
	}

	calDatas, err := extractCalendarDataXML(body)
	if err != nil {
		return nil, fmt.Errorf("caldav: parse multistatus XML: %w", err)
	}

	merged := &ParsedCalendar{}
	for _, rawICS := range calDatas {
		parsedCal, err := ParseICalendar(rawICS)
		if err != nil {
			continue
		}
		if merged.CalendarName == "" && parsedCal.CalendarName != "" {
			merged.CalendarName = parsedCal.CalendarName
		}
		merged.Events = append(merged.Events, parsedCal.Events...)
		merged.Todos = append(merged.Todos, parsedCal.Todos...)
	}
	return merged, nil
}

func buildCalendarQueryXML(start, end time.Time) string {
	var timeRange string
	if !start.IsZero() && !end.IsZero() {
		timeRange = fmt.Sprintf(
			`<c:time-range start="%s" end="%s"/>`,
			start.UTC().Format("20060102T150405Z"),
			end.UTC().Format("20060102T150405Z"),
		)
	}
	return `<?xml version="1.0" encoding="utf-8"?>` +
		`<c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">` +
		`<d:prop><d:getetag/><c:calendar-data/></d:prop>` +
		`<c:filter><c:comp-filter name="VCALENDAR">` +
		`<c:comp-filter name="VEVENT">` + timeRange + `</c:comp-filter>` +
		`</c:comp-filter></c:filter>` +
		`</c:calendar-query>`
}

// extractCalendarDataXML extracts all <calendar-data> element texts regardless
// of XML namespace prefix (e.g. C:calendar-data, cal:calendar-data, calendar-data).
func extractCalendarDataXML(data []byte) ([]string, error) {
	dec := xml.NewDecoder(bytes.NewReader(data))
	var out []string
	for {
		tok, err := dec.Token()
		if err == io.EOF {
			break
		}
		if err != nil {
			return nil, err
		}
		se, ok := tok.(xml.StartElement)
		if !ok {
			continue
		}
		if strings.EqualFold(se.Name.Local, "calendar-data") {
			var content string
			if err := dec.DecodeElement(&content, &se); err != nil {
				return nil, err
			}
			if strings.TrimSpace(content) != "" {
				out = append(out, content)
			}
		}
	}
	return out, nil
}

// scopedBasicAuthTransport attaches Basic Auth only to the configured CalDAV
// host or *.icloud.com subdomains so redirects can never leak credentials.
type scopedBasicAuthTransport struct {
	base        http.RoundTripper
	allowedHost string
	username    string
	password    string
}

func (t *scopedBasicAuthTransport) RoundTrip(req *http.Request) (*http.Response, error) {
	clone := req.Clone(req.Context())
	if t.username != "" || t.password != "" {
		host := strings.ToLower(clone.URL.Hostname())
		if t.hostAllowed(host) {
			clone.SetBasicAuth(t.username, t.password)
		}
	}
	base := t.base
	if base == nil {
		base = http.DefaultTransport
	}
	return base.RoundTrip(clone)
}

func (t *scopedBasicAuthTransport) hostAllowed(host string) bool {
	if host == "" {
		return false
	}
	if host == t.allowedHost {
		return true
	}
	if strings.HasSuffix(t.allowedHost, ".icloud.com") || t.allowedHost == "icloud.com" {
		return host == "icloud.com" || strings.HasSuffix(host, ".icloud.com")
	}
	return false
}
