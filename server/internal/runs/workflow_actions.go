package runs

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"regexp"
	"strconv"
	"strings"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/calendar"
	"github.com/liamphmurphy/vesper/server/internal/mail"
	"github.com/liamphmurphy/vesper/server/internal/sheets"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/usersecrets"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

// evaluateBranchNode deterministically evaluates a branch node's condition
// against upstream output or JSON dot-path fields. Returns "true", "false", or
// a matched value on line 1 followed by a short human-readable explanation.
func evaluateBranchNode(run store.WorkflowRun, g WorkflowGraph, n WorkflowNode, vars map[string]string, rows []store.LatestWorkflowStepsRow) (string, string) {
	c := n.Config
	op := strings.TrimSpace(c.ConditionOp)
	if op == "" {
		op = "contains"
	}

	// Determine the text or structured payload being inspected.
	subject := parentsOutput(g, n.ID, rows)
	if field := strings.TrimSpace(c.ConditionField); field != "" && op != "json_field" {
		if v, ok := vars[field]; ok {
			subject = v
		}
	}
	want := renderWorkflowTemplate(c.ConditionValue, vars)

	cmpText := func(a, b string) (string, string) {
		if c.CaseSensitive {
			return a, b
		}
		return strings.ToLower(a), strings.ToLower(b)
	}

	switch op {
	case "contains":
		a, b := cmpText(subject, want)
		matched := b != "" && strings.Contains(a, b)
		return fmt.Sprintf("%t\nchecked contains(%q)", matched, want), ""
	case "not_contains":
		a, b := cmpText(subject, want)
		matched := b == "" || !strings.Contains(a, b)
		return fmt.Sprintf("%t\nchecked not_contains(%q)", matched, want), ""
	case "equals":
		a, b := cmpText(strings.TrimSpace(subject), strings.TrimSpace(want))
		matched := a == b
		return fmt.Sprintf("%t\nchecked equals(%q)", matched, want), ""
	case "matches":
		pattern := want
		if !c.CaseSensitive && !strings.HasPrefix(pattern, "(?i)") {
			pattern = "(?i)" + pattern
		}
		re, err := regexp.Compile(pattern)
		if err != nil {
			return "", fmt.Sprintf("Invalid regex %q: %v", want, err)
		}
		matched := re.MatchString(subject)
		return fmt.Sprintf("%t\nchecked matches(%q)", matched, want), ""
	case "json_field":
		val, found := extractJSONDotPath(subject, strings.TrimSpace(c.ConditionField))
		if !found {
			// Also try parsing run.Input JSON payload if parent output wasn't JSON.
			val, found = extractJSONDotPath(run.Input, strings.TrimSpace(c.ConditionField))
		}
		if want == "" {
			// Non-empty truthy check + emit value for switch/match:<value> edges.
			truthy := found && strings.TrimSpace(val) != "" && strings.ToLower(val) != "false" && val != "0" && val != "null"
			if found && strings.TrimSpace(val) != "" && strings.ToLower(val) != "true" && strings.ToLower(val) != "false" {
				return fmt.Sprintf("%s\nfield %s = %q", strings.TrimSpace(val), c.ConditionField, val), ""
			}
			return fmt.Sprintf("%t\nfield %s = %q", truthy, c.ConditionField, val), ""
		}
		a, b := cmpText(strings.TrimSpace(val), strings.TrimSpace(want))
		matched := found && a == b
		return fmt.Sprintf("%t\nfield %s = %q (want %q)", matched, c.ConditionField, val, want), ""
	case "check_passed":
		targetID := strings.TrimSpace(c.ConditionField)
		passed := false
		for _, r := range rows {
			if targetID != "" && r.NodeID != targetID {
				continue
			}
			if r.CheckResult == workflowCheckPassed {
				passed = true
				break
			}
		}
		return fmt.Sprintf("%t\nchecked verdict", passed), ""
	default:
		return "", fmt.Sprintf("Unknown branch condition operator %q.", op)
	}
}

// extractJSONDotPath extracts a JSON field along a dot-separated path (e.g. "receipt.category")
// even when JSON is embedded inside a fenced markdown block or structured trigger payload.
func extractJSONDotPath(raw, dotPath string) (string, bool) {
	if dotPath == "" {
		return "", false
	}
	var doc any
	if json.Unmarshal([]byte(strings.TrimSpace(raw)), &doc) != nil {
		// Try extracting the first JSON object embedded in text/markdown.
		start := strings.IndexByte(raw, '{')
		end := strings.LastIndexByte(raw, '}')
		if start < 0 || end <= start {
			return "", false
		}
		if json.Unmarshal([]byte(raw[start:end+1]), &doc) != nil {
			return "", false
		}
	}
	cur := doc
	for _, seg := range strings.Split(dotPath, ".") {
		seg = strings.TrimSpace(seg)
		if seg == "" {
			continue
		}
		switch m := cur.(type) {
		case map[string]any:
			next, ok := m[seg]
			if !ok {
				return "", false
			}
			cur = next
		default:
			return "", false
		}
	}
	if cur == nil {
		return "", false
	}
	switch v := cur.(type) {
	case string:
		return v, true
	case bool:
		return strconv.FormatBool(v), true
	case float64:
		return strconv.FormatFloat(v, 'f', -1, 64), true
	default:
		b, err := json.Marshal(v)
		if err != nil {
			return fmt.Sprint(v), true
		}
		return string(b), true
	}
}

// isDangerousActionKind reports whether a deterministic action mutates
// workspace data directly or sends data to an external endpoint without its
// own approval-staging mechanism.
func isDangerousActionKind(kind string) bool {
	switch strings.TrimSpace(kind) {
	case "export_knowledge", "custom_app_sql", "append_sheet_row", "http_webhook":
		return true
	default:
		return false
	}
}

// hasApprovedAncestorGate reports whether nodeID has an ancestor human gate
// that has completed with an "approved" decision in this run.
func hasApprovedAncestorGate(g WorkflowGraph, nodeID string, rows []store.LatestWorkflowStepsRow) bool {
	ancestors := walkWorkflow(workflowParents(g), nodeID)
	approvedByNode := make(map[string]bool, len(rows))
	for _, r := range rows {
		if r.State == "done" && r.Decision == "approved" {
			approvedByNode[r.NodeID] = true
		}
	}
	for _, o := range g.Nodes {
		if o.Type == NodeGate && ancestors[o.ID] && approvedByNode[o.ID] {
			return true
		}
	}
	return false
}

// executeActionNode runs a deterministic non-LLM cross-app action node.
func (e *WorkflowEngine) executeActionNode(
	ctx context.Context,
	chat store.ChatSession,
	run store.WorkflowRun,
	g WorkflowGraph,
	n WorkflowNode,
	vars map[string]string,
	rows []store.LatestWorkflowStepsRow,
) (string, string, error) {
	actionKind := strings.TrimSpace(n.Config.ActionKind)
	if run.UntrustedInput && isDangerousActionKind(actionKind) && !hasApprovedAncestorGate(g, n.ID, rows) {
		return "", fmt.Sprintf("Action %q requires an approved human gate on runs triggered by untrusted input.", actionKind), nil
	}
	ctx = WithAutomationCausation(ctx, automationCausationForRun(run))

	param := func(key string) string {
		if n.Config.ActionParams == nil {
			return ""
		}
		return strings.TrimSpace(renderWorkflowTemplate(n.Config.ActionParams[key], vars))
	}
	parentText := strings.TrimSpace(parentsOutput(g, n.ID, rows))
	if strings.TrimSpace(n.Config.Prompt) != "" {
		parentText = strings.TrimSpace(renderWorkflowTemplate(n.Config.Prompt, vars))
	}

	switch actionKind {
	case "create_reminder":
		title := param("title")
		if title == "" {
			title = strings.TrimSpace(renderWorkflowTemplate(n.Config.Title, vars))
		}
		if title == "" {
			return "", "Reminder title came out empty.", nil
		}
		notes := param("notes")
		if notes == "" {
			notes = parentText
		}
		listName := param("list_name")
		var dueAt *time.Time
		if rawDue := param("due_at"); rawDue != "" {
			if parsed, ok := parseActionTime(rawDue, time.Now().UTC()); ok {
				dueAt = &parsed
			}
		}
		priority, _ := strconv.Atoi(param("priority"))
		if priority < 0 || priority > 9 {
			priority = 0
		}
		calSvc := &calendar.Service{Pool: e.Pool}
		rem, err := calSvc.CreateReminder(ctx, run.WorkspaceID, run.UserID, calendar.CreateReminderInput{
			ListName: listName,
			Title:    truncate(title, 300),
			Notes:    truncate(notes, 4000),
			DueAt:    dueAt,
			Priority: priority,
		})
		if err != nil {
			return "", workflowEffectError("the reminder", err), workflowInternal(err)
		}
		return fmt.Sprintf("Created reminder %q (%s)", rem.Title, rem.ID), "", nil

	case "append_sheet_row":
		shSvc := &sheets.Service{Pool: e.Pool}
		wbID, reason, err := resolveActionWorkbookID(ctx, shSvc, run.WorkspaceID, run.UserID, param("workbook_id"), param("workbook_title"))
		if err != nil || reason != "" {
			return "", reason, err
		}
		detail, err := shSvc.GetWorkbook(ctx, run.WorkspaceID, run.UserID, wbID)
		if err != nil {
			return "", workflowEffectError("the sheet workbook", err), workflowInternal(err)
		}
		sheetName := param("sheet_name")
		if sheetName == "" && len(detail.Workbook.Sheets) > 0 {
			sheetName = detail.Workbook.Sheets[0].Name
		}
		if sheetName == "" {
			return "", "The workbook has no sheets to append to.", nil
		}
		var targetSheet *sheets.Sheet
		for i := range detail.Workbook.Sheets {
			if strings.EqualFold(detail.Workbook.Sheets[i].Name, sheetName) {
				targetSheet = &detail.Workbook.Sheets[i]
				sheetName = targetSheet.Name
				break
			}
		}
		if targetSheet == nil {
			return "", fmt.Sprintf("Sheet %q wasn't found in workbook %q.", sheetName, detail.Workbook.Title), nil
		}
		vals := parseActionRowValues(param("values"), parentText)
		if len(vals) == 0 {
			return "", "No row values were provided to append.", nil
		}
		nextRow := nextEmptySheetRow(*targetSheet)
		ops := make([]sheets.SheetOp, 0, len(vals))
		for i, v := range vals {
			col := sheetColName(i)
			ops = append(ops, sheets.SheetOp{
				Op:    "set_cell",
				Sheet: sheetName,
				Cell:  fmt.Sprintf("%s%d", col, nextRow),
				Raw:   v,
			})
		}
		if _, err := shSvc.MutateWorkbook(ctx, run.WorkspaceID, run.UserID, wbID, sheets.MutateWorkbookInput{
			BaseVersion: detail.Workbook.Version,
			Ops:         ops,
		}); err != nil {
			return "", workflowEffectError("the sheet row", err), workflowInternal(err)
		}
		return fmt.Sprintf("Appended row %d to %s / %s (%d cells)", nextRow, detail.Workbook.Title, sheetName, len(vals)), "", nil

	case "propose_mail_draft":
		subject := param("subject")
		if subject == "" {
			subject = strings.TrimSpace(renderWorkflowTemplate(n.Config.Title, vars))
		}
		if subject == "" {
			return "", "Mail draft subject came out empty.", nil
		}
		body := param("body")
		if body == "" {
			body = parentText
		}
		to := splitAddresses(param("to"))
		cc := splitAddresses(param("cc"))
		reason := param("reason")
		if reason == "" {
			reason = "Staged by automation workflow: " + run.Name
		}
		mailSvc := &mail.Service{Pool: e.Pool}
		sessID := chat.ID
		draft, err := mailSvc.ProposeDraft(ctx, run.WorkspaceID, run.UserID, mail.DraftInput{
			SessionID: &sessID,
			To:        to,
			Cc:        cc,
			Subject:   truncate(subject, 240),
			BodyText:  body,
			Reason:    reason,
		})
		if err != nil {
			return "", workflowEffectError("the mail draft", err), workflowInternal(err)
		}
		return fmt.Sprintf("Staged approval-gated mail draft %q (%s)", draft.Subject, draft.ID), "", nil

	case "propose_calendar_event":
		title := param("title")
		if title == "" {
			title = strings.TrimSpace(renderWorkflowTemplate(n.Config.Title, vars))
		}
		if title == "" {
			return "", "Proposed calendar event title came out empty.", nil
		}
		now := time.Now().UTC()
		startAt := now.Add(time.Hour).Truncate(15 * time.Minute)
		if rawStart := param("start_at"); rawStart != "" {
			if parsed, ok := parseActionTime(rawStart, now); ok {
				startAt = parsed
			}
		}
		endAt := startAt.Add(30 * time.Minute)
		if rawEnd := param("end_at"); rawEnd != "" {
			if parsed, ok := parseActionTime(rawEnd, startAt); ok && parsed.After(startAt) {
				endAt = parsed
			}
		}
		notes := param("notes")
		if notes == "" {
			notes = parentText
		}
		payload, _ := json.Marshal(map[string]any{
			"title":         truncate(title, 240),
			"start_at":      startAt.Format(time.RFC3339),
			"end_at":        endAt.Format(time.RFC3339),
			"location":      param("location"),
			"notes":         truncate(notes, 4000),
			"calendar_name": param("calendar_name"),
		})
		reason := param("reason")
		if reason == "" {
			reason = "Proposed by automation workflow: " + run.Name
		}
		calSvc := &calendar.Service{Pool: e.Pool}
		sessID := chat.ID
		prop, err := calSvc.CreateProposal(ctx, run.WorkspaceID, run.UserID, calendar.CreateProposalInput{
			SessionID: &sessID,
			Kind:      "create_event",
			Payload:   payload,
			Reason:    reason,
		})
		if err != nil {
			return "", workflowEffectError("the calendar event proposal", err), workflowInternal(err)
		}
		return fmt.Sprintf("Staged approval-gated calendar proposal %q (%s)", title, prop.ID), "", nil

	case "export_knowledge":
		if e.Wiki == nil || e.Wiki.Artifacts == nil {
			return "", "Knowledge isn't available to this process.", nil
		}
		pagePath := param("path")
		if pagePath == "" {
			pagePath = strings.TrimSpace(renderWorkflowTemplate(n.Config.Path, vars))
		}
		if pagePath == "" {
			return "", "Knowledge export path came out empty.", nil
		}
		body := param("body")
		if body == "" {
			body = parentText
		}
		if strings.TrimSpace(body) == "" {
			return "", "There was nothing to export to Knowledge.", nil
		}
		mode := wiki.ModeReplace
		if strings.EqualFold(param("mode"), "append") || strings.EqualFold(n.Config.Mode, "append") {
			mode = wiki.ModeAppend
		}
		p, err := OptionalProject(ctx, store.New(e.Pool), run.WorkspaceID, run.ProjectID)
		if err != nil {
			return "", "", err
		}
		res, err := e.Wiki.SaveAsUser(ctx, run.WorkspaceID, run.UserID, wiki.Save{
			Path:       pagePath,
			Body:       body,
			Mode:       mode,
			ProjectKey: p.Key,
			Note:       "Automation: " + run.Name,
		})
		if err != nil {
			return "", workflowEffectError("the Knowledge page", err), workflowInternal(err)
		}
		return "Exported Knowledge page " + deref(res.Note.Path), "", nil

	case "custom_app_sql":
		if e.CustomApps == nil {
			return "", "Custom Apps aren't available to this process.", nil
		}
		slug := param("slug")
		sqlStmt := param("sql")
		if slug == "" || sqlStmt == "" {
			return "", "custom_app_sql requires both slug and sql.", nil
		}
		res, err := e.CustomApps.QuerySQL(ctx, run.WorkspaceID, run.UserID, slug, sqlStmt, nil)
		if err != nil {
			return "", workflowEffectError("the Custom App SQL action", err), workflowInternal(err)
		}
		out, _ := json.Marshal(res)
		return fmt.Sprintf("Executed SQL on %s (%d changes)\n%s", slug, res.Changes, truncate(string(out), 2000)), "", nil

	case "http_webhook":
		rawURL := param("url")
		if err := validateActionWebhookURL(rawURL); err != nil {
			return "", err.Error(), nil
		}
		method := strings.ToUpper(param("method"))
		if method == "" {
			method = http.MethodPost
		}
		if method != http.MethodPost && method != http.MethodPut && method != http.MethodPatch {
			return "", "http_webhook method must be POST, PUT, or PATCH.", nil
		}
		payloadBody := param("body")
		if payloadBody == "" {
			b, _ := json.Marshal(map[string]any{
				"workflow": run.Name,
				"run_id":   run.ID,
				"node_id":  n.ID,
				"output":   parentText,
			})
			payloadBody = string(b)
		}
		contentType := param("content_type")
		if contentType == "" {
			contentType = "application/json"
		}
		hctx, cancel := context.WithTimeout(ctx, 15*time.Second)
		defer cancel()
		req, err := http.NewRequestWithContext(hctx, method, rawURL, bytes.NewBufferString(payloadBody))
		if err != nil {
			return "", "Invalid webhook request: " + err.Error(), nil
		}
		req.Header.Set("Content-Type", contentType)
		req.Header.Set("User-Agent", "Vesper-Automations/1.0")
		transport := e.WebhookTransport
		if transport == nil {
			st := usersecrets.SafeTransport(false, e.WebhookLookupIP)
			defer st.CloseIdleConnections()
			transport = st
		}
		client := &http.Client{
			Timeout:   15 * time.Second,
			Transport: transport,
			CheckRedirect: func(next *http.Request, via []*http.Request) error {
				return fmt.Errorf("http_webhook redirects are not allowed")
			},
		}
		resp, err := client.Do(req)
		if err != nil {
			return "", "Webhook request failed: " + err.Error(), nil
		}
		defer resp.Body.Close()
		respBytes, _ := io.ReadAll(io.LimitReader(resp.Body, 2048))
		if resp.StatusCode >= 400 {
			return "", fmt.Sprintf("Webhook returned HTTP %d: %s", resp.StatusCode, strings.TrimSpace(string(respBytes))), nil
		}
		return fmt.Sprintf("Webhook HTTP %d: %s", resp.StatusCode, truncate(strings.TrimSpace(string(respBytes)), 500)), "", nil
	}
	return "", fmt.Sprintf("Unsupported action kind %q.", n.Config.ActionKind), nil
}

func resolveActionWorkbookID(ctx context.Context, svc *sheets.Service, ws, userID uuid.UUID, rawID, rawTitle string) (uuid.UUID, string, error) {
	if rawID != "" {
		parsed, err := uuid.Parse(rawID)
		if err != nil {
			return uuid.Nil, fmt.Sprintf("Invalid workbook_id %q.", rawID), nil
		}
		return parsed, "", nil
	}
	list, err := svc.ListWorkbooks(ctx, ws, userID, sheets.ListWorkbooksFilter{})
	if err != nil {
		return uuid.Nil, "", err
	}
	for _, wb := range list {
		if strings.EqualFold(strings.TrimSpace(wb.Title), strings.TrimSpace(rawTitle)) {
			return wb.ID, "", nil
		}
	}
	return uuid.Nil, fmt.Sprintf("No sheet workbook named %q was found.", rawTitle), nil
}

func parseActionRowValues(rawValues, fallback string) []string {
	s := strings.TrimSpace(rawValues)
	if s == "" {
		s = strings.TrimSpace(fallback)
	}
	if s == "" {
		return nil
	}
	var arr []any
	if strings.HasPrefix(s, "[") && json.Unmarshal([]byte(s), &arr) == nil {
		out := make([]string, 0, len(arr))
		for _, v := range arr {
			if v == nil {
				out = append(out, "")
			} else {
				out = append(out, fmt.Sprint(v))
			}
		}
		return out
	}
	sep := ","
	if strings.Contains(s, "|") {
		sep = "|"
	}
	parts := strings.Split(s, sep)
	out := make([]string, 0, len(parts))
	for _, p := range parts {
		out = append(out, strings.TrimSpace(p))
	}
	return out
}

var cellRowRe = regexp.MustCompile(`^[A-Za-z]+(\d+)$`)

func nextEmptySheetRow(sh sheets.Sheet) int {
	maxRow := 0
	for ref := range sh.Cells {
		if m := cellRowRe.FindStringSubmatch(ref); len(m) == 2 {
			if r, err := strconv.Atoi(m[1]); err == nil && r > maxRow {
				maxRow = r
			}
		}
	}
	return maxRow + 1
}

func sheetColName(idx int) string {
	idx++
	var out []byte
	for idx > 0 {
		idx--
		out = append([]byte{byte('A' + (idx % 26))}, out...)
		idx /= 26
	}
	return string(out)
}

func splitAddresses(raw string) []string {
	if strings.TrimSpace(raw) == "" {
		return nil
	}
	parts := strings.FieldsFunc(raw, func(r rune) bool { return r == ',' || r == ';' || r == '\n' })
	out := make([]string, 0, len(parts))
	for _, p := range parts {
		if t := strings.TrimSpace(p); t != "" {
			out = append(out, t)
		}
	}
	return out
}

func parseActionTime(raw string, base time.Time) (time.Time, bool) {
	raw = strings.TrimSpace(raw)
	if raw == "" {
		return time.Time{}, false
	}
	if strings.HasPrefix(raw, "+") {
		rest := raw[1:]
		if strings.HasSuffix(rest, "d") {
			if days, err := strconv.Atoi(strings.TrimSuffix(rest, "d")); err == nil && days >= 0 {
				return base.Add(time.Duration(days) * 24 * time.Hour), true
			}
		}
		if d, err := time.ParseDuration(rest); err == nil {
			return base.Add(d), true
		}
	}
	for _, layout := range []string{time.RFC3339, "2006-01-02 15:04", "2006-01-02"} {
		if t, err := time.Parse(layout, raw); err == nil {
			return t.UTC(), true
		}
	}
	return time.Time{}, false
}

func validateActionWebhookURL(raw string) error {
	u, err := url.Parse(strings.TrimSpace(raw))
	if err != nil || u.Host == "" {
		return fmt.Errorf("http_webhook url must be a valid https:// URL")
	}
	if u.Scheme != "https" {
		return fmt.Errorf("http_webhook requires an https:// URL")
	}
	if u.User != nil {
		return fmt.Errorf("http_webhook url must not contain credentials")
	}
	host := strings.TrimSuffix(strings.ToLower(u.Hostname()), ".")
	if host == "" {
		return fmt.Errorf("http_webhook url must include a host")
	}
	if host == "localhost" ||
		strings.HasSuffix(host, ".localhost") ||
		strings.HasSuffix(host, ".local") ||
		strings.HasSuffix(host, ".internal") ||
		strings.HasSuffix(host, ".ts.net") ||
		host == "host.docker.internal" {
		return fmt.Errorf("http_webhook cannot target local or private host %q", host)
	}
	if ip := net.ParseIP(host); ip != nil && isBlockedWebhookIP(ip) {
		return fmt.Errorf("http_webhook cannot target private, loopback, or reserved IP %q", host)
	}
	return nil
}

func isBlockedWebhookIP(ip net.IP) bool {
	if ip == nil {
		return true
	}
	if ip.IsLoopback() || ip.IsPrivate() || ip.IsLinkLocalUnicast() || ip.IsLinkLocalMulticast() ||
		ip.IsUnspecified() || ip.IsMulticast() || ip.IsInterfaceLocalMulticast() {
		return true
	}
	if isTailscaleIP(ip) {
		return true
	}
	if ip4 := ip.To4(); ip4 != nil {
		if ip4[0] == 0 { // 0.0.0.0/8
			return true
		}
		if ip4[0] == 192 && ip4[1] == 0 && ip4[2] == 0 { // 192.0.0.0/24
			return true
		}
		if ip4[0] == 198 && (ip4[1] == 18 || ip4[1] == 19) { // 198.18.0.0/15
			return true
		}
		if ip4[0] >= 240 { // 240.0.0.0/4
			return true
		}
	}
	return false
}

func isTailscaleIP(ip net.IP) bool {
	ip4 := ip.To4()
	if ip4 == nil {
		return false
	}
	return ip4[0] == 100 && ip4[1] >= 64 && ip4[1] <= 127
}
