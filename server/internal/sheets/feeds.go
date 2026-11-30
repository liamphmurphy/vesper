package sheets

import (
	"bufio"
	"bytes"
	"compress/zlib"
	"context"
	"crypto/sha256"
	"encoding/base64"
	"encoding/csv"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/httpclient"
)

// CategoryRule maps transaction/row text to a deterministic category label.
type CategoryRule struct {
	Pattern   string `json:"pattern"`
	MatchMode string `json:"match_mode"` // contains|regex|exact
	Category  string `json:"category"`
	Field     string `json:"field,omitempty"` // optional column name; empty checks description/name/payee/memo
}

// DataFeed represents a refreshable smart data feed attached to a workbook sheet.
type DataFeed struct {
	ID                  uuid.UUID      `json:"id"`
	WorkspaceID         uuid.UUID      `json:"workspace_id"`
	UserID              uuid.UUID      `json:"user_id"`
	WorkbookID          uuid.UUID      `json:"workbook_id"`
	SheetName           string         `json:"sheet_name"`
	Name                string         `json:"name"`
	Kind                string         `json:"kind"` // csv|ofx|qif|pdf_statement|http_request
	HTTPRequestID       *uuid.UUID     `json:"http_request_id,omitempty"`
	JSONPath            string         `json:"json_path"`
	DedupColumns        []string       `json:"dedup_columns"`
	CategoryRules       []CategoryRule `json:"category_rules"`
	AutoCategorizeLocal bool           `json:"auto_categorize_local"`
	ScheduleMinutes     int            `json:"schedule_minutes"`
	LastRunAt           *time.Time     `json:"last_run_at,omitempty"`
	LastStatus          string         `json:"last_status"`
	LastError           string         `json:"last_error"`
	RowsImported        int            `json:"rows_imported"`
	CreatedAt           time.Time      `json:"created_at"`
	UpdatedAt           time.Time      `json:"updated_at"`
}

// ImportSmartFileInput imports CSV, OFX, QIF, or PDF bank statements with dedup and categorization.
type ImportSmartFileInput struct {
	SheetName           string         `json:"sheet_name"`
	Kind                string         `json:"kind"` // csv|ofx|qif|pdf_statement
	Content             string         `json:"content,omitempty"`
	ContentBase64       string         `json:"content_base64,omitempty"`
	DedupColumns        []string       `json:"dedup_columns,omitempty"`
	CategoryRules       []CategoryRule `json:"category_rules,omitempty"`
	AutoCategorizeLocal bool           `json:"auto_categorize_local,omitempty"`
}

// SmartImportResult summarizes a smart import or feed ingestion run.
type SmartImportResult struct {
	Workbook             WorkbookDetail `json:"workbook"`
	SheetName            string         `json:"sheet_name"`
	RowsParsed           int            `json:"rows_parsed"`
	RowsImported         int            `json:"rows_imported"`
	RowsSkippedDup       int            `json:"rows_skipped_dup"`
	RowsCategorizedRule  int            `json:"rows_categorized_rule"`
	RowsCategorizedLocal int            `json:"rows_categorized_local"`
}

// CreateFeedInput creates a saved refreshable data feed.
type CreateFeedInput struct {
	SheetName           string         `json:"sheet_name"`
	Name                string         `json:"name"`
	Kind                string         `json:"kind"` // csv|ofx|qif|pdf_statement|http_request
	HTTPRequestID       *uuid.UUID     `json:"http_request_id,omitempty"`
	JSONPath            string         `json:"json_path,omitempty"`
	DedupColumns        []string       `json:"dedup_columns,omitempty"`
	CategoryRules       []CategoryRule `json:"category_rules,omitempty"`
	AutoCategorizeLocal bool           `json:"auto_categorize_local,omitempty"`
	ScheduleMinutes     int            `json:"schedule_minutes,omitempty"`
}

// UpdateFeedInput patches an existing data feed.
type UpdateFeedInput struct {
	SheetName           *string         `json:"sheet_name,omitempty"`
	Name                *string         `json:"name,omitempty"`
	HTTPRequestID       *uuid.UUID      `json:"http_request_id,omitempty"`
	ClearHTTPRequest    bool            `json:"clear_http_request,omitempty"`
	JSONPath            *string         `json:"json_path,omitempty"`
	DedupColumns        *[]string       `json:"dedup_columns,omitempty"`
	CategoryRules       *[]CategoryRule `json:"category_rules,omitempty"`
	AutoCategorizeLocal *bool           `json:"auto_categorize_local,omitempty"`
	ScheduleMinutes     *int            `json:"schedule_minutes,omitempty"`
}

// RunFeedResult pairs the updated feed metadata with its import summary.
type RunFeedResult struct {
	Feed   DataFeed          `json:"feed"`
	Import SmartImportResult `json:"import"`
}

// --- Pure-Go Financial & Structured Importers ---

var (
	ofxBlockRe = regexp.MustCompile(`(?is)<STMTTRN>(.*?)</STMTTRN>`)
	ofxTagRe   = regexp.MustCompile(`(?is)<([A-Z0-9_]+)>\s*([^<\r\n]+)`)
)

// ParseOFX parses both SGML OFX 1.x and XML OFX 2.x statements into normalized rows.
func ParseOFX(data string) ([]map[string]string, []string, error) {
	cols := []string{"date", "name", "memo", "amount", "type", "fitid"}
	if strings.TrimSpace(data) == "" {
		return nil, cols, apperr.Invalid("content", "OFX data is empty")
	}

	blocks := ofxBlockRe.FindAllStringSubmatch(data, -1)
	if len(blocks) == 0 {
		// Handle SGML OFX where </STMTTRN> might be omitted and blocks are separated by <STMTTRN>.
		parts := regexp.MustCompile(`(?i)<STMTTRN>`).Split(data, -1)
		if len(parts) > 1 {
			for _, p := range parts[1:] {
				if idx := strings.Index(strings.ToUpper(p), "</BANKTRANLIST>"); idx >= 0 {
					p = p[:idx]
				}
				blocks = append(blocks, []string{"", p})
			}
		}
	}

	rows := make([]map[string]string, 0, len(blocks))
	for _, b := range blocks {
		body := b[1]
		matches := ofxTagRe.FindAllStringSubmatch(body, -1)
		if len(matches) == 0 {
			continue
		}
		fields := make(map[string]string, len(matches))
		for _, m := range matches {
			tag := strings.ToUpper(strings.TrimSpace(m[1]))
			val := strings.TrimSpace(m[2])
			if tag != "" && val != "" {
				fields[tag] = val
			}
		}
		if len(fields) == 0 {
			continue
		}
		row := map[string]string{
			"date":   normalizeOFXDate(fields["DTPOSTED"]),
			"name":   fields["NAME"],
			"memo":   fields["MEMO"],
			"amount": normalizeAmountString(fields["TRNAMT"]),
			"type":   fields["TRNTYPE"],
			"fitid":  fields["FITID"],
		}
		if row["name"] == "" && row["memo"] != "" {
			row["name"] = row["memo"]
		}
		rows = append(rows, row)
	}
	return rows, cols, nil
}

func normalizeOFXDate(raw string) string {
	s := strings.TrimSpace(raw)
	digits := make([]byte, 0, 8)
	for i := 0; i < len(s) && len(digits) < 8; i++ {
		if s[i] >= '0' && s[i] <= '9' {
			digits = append(digits, s[i])
		} else {
			break
		}
	}
	if len(digits) == 8 {
		return fmt.Sprintf("%s-%s-%s", string(digits[0:4]), string(digits[4:6]), string(digits[6:8]))
	}
	return s
}

// ParseQIF parses Quicken Interchange Format records into normalized rows.
func ParseQIF(data string) ([]map[string]string, []string, error) {
	cols := []string{"date", "payee", "memo", "amount", "category", "number"}
	if strings.TrimSpace(data) == "" {
		return nil, cols, apperr.Invalid("content", "QIF data is empty")
	}

	rows := make([]map[string]string, 0)
	cur := map[string]string{}
	flush := func() {
		if len(cur) == 0 {
			return
		}
		row := map[string]string{
			"date":     normalizeFlexDate(cur["date"], time.Now().Year()),
			"payee":    cur["payee"],
			"memo":     cur["memo"],
			"amount":   normalizeAmountString(cur["amount"]),
			"category": cur["category"],
			"number":   cur["number"],
		}
		rows = append(rows, row)
		cur = map[string]string{}
	}

	scanner := bufio.NewScanner(strings.NewReader(data))
	for scanner.Scan() {
		line := strings.TrimSpace(scanner.Text())
		if line == "" || strings.HasPrefix(line, "!") {
			continue
		}
		if line == "^" {
			flush()
			continue
		}
		code := line[0]
		val := strings.TrimSpace(line[1:])
		switch code {
		case 'D', 'd':
			cur["date"] = val
		case 'T', 't', 'U', 'u':
			if cur["amount"] == "" || code == 'T' || code == 't' {
				cur["amount"] = val
			}
		case 'P', 'p':
			cur["payee"] = val
		case 'M', 'm':
			cur["memo"] = val
		case 'L', 'l':
			cur["category"] = val
		case 'N', 'n':
			cur["number"] = val
		}
	}
	flush()
	return rows, cols, nil
}

var (
	pdfYearRe = regexp.MustCompile(`\b(20\d{2}|19\d{2})\b`)
	// Matches lines starting with YYYY-MM-DD, MM/DD/YYYY, MM/DD/YY, or Mon DD and ending with a currency amount.
	pdfTxnLineRe = regexp.MustCompile(
		`(?i)^\s*((?:\d{4}-\d{2}-\d{2})|(?:\d{1,2}/\d{1,2}(?:/\d{2,4})?)|(?:(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z]*\s+\d{1,2}(?:,?\s+\d{4})?))\s+(.+?)\s+([+-]?\(?\$?\s*[+-]?(?:\d{1,3}(?:,\d{3})+|\d+)\.\d{2}\)?-?)\s*$`,
	)
)

// ParsePDFStatement extracts text streams from a PDF (supporting uncompressed and FlateDecode
// content streams plus plain text fallback) and parses bank statement transaction lines.
func ParsePDFStatement(data []byte) ([]map[string]string, []string, error) {
	cols := []string{"date", "description", "amount"}
	if len(bytes.TrimSpace(data)) == 0 {
		return nil, cols, apperr.Invalid("content", "PDF statement data is empty")
	}

	var text string
	if bytes.HasPrefix(bytes.TrimSpace(data), []byte("%PDF-")) {
		extracted := extractPDFText(data)
		if strings.TrimSpace(extracted) != "" {
			text = extracted
		} else {
			text = string(data)
		}
	} else {
		text = string(data)
	}

	defaultYear := time.Now().Year()
	if ym := pdfYearRe.FindStringSubmatch(text); len(ym) == 2 {
		if y, err := strconv.Atoi(ym[1]); err == nil && y >= 1970 && y <= 2100 {
			defaultYear = y
		}
	}

	rows := make([]map[string]string, 0)
	scanner := bufio.NewScanner(strings.NewReader(text))
	for scanner.Scan() {
		line := strings.TrimSpace(scanner.Text())
		if line == "" {
			continue
		}
		m := pdfTxnLineRe.FindStringSubmatch(line)
		if len(m) != 4 {
			continue
		}
		dateStr := normalizeFlexDate(m[1], defaultYear)
		desc := strings.TrimSpace(m[2])
		amt := normalizeAmountString(m[3])
		if dateStr == "" || desc == "" || amt == "" {
			continue
		}
		rows = append(rows, map[string]string{
			"date":        dateStr,
			"description": desc,
			"amount":      amt,
		})
	}
	return rows, cols, nil
}

func extractPDFText(data []byte) string {
	var out strings.Builder
	pos := 0
	for {
		idx := bytes.Index(data[pos:], []byte("stream"))
		if idx < 0 {
			break
		}
		start := pos + idx + len("stream")
		// Skip CR/LF after "stream".
		if start < len(data) && data[start] == '\r' {
			start++
		}
		if start < len(data) && data[start] == '\n' {
			start++
		}
		endIdx := bytes.Index(data[start:], []byte("endstream"))
		if endIdx < 0 {
			break
		}
		rawStream := bytes.TrimRight(data[start:start+endIdx], "\r\n")
		pos = start + endIdx + len("endstream")

		decoded := rawStream
		if zr, err := zlib.NewReader(bytes.NewReader(rawStream)); err == nil {
			if buf, err := io.ReadAll(io.LimitReader(zr, 8<<20)); err == nil && len(buf) > 0 {
				decoded = buf
			}
			_ = zr.Close()
		}
		if extracted := parsePDFContentOperators(decoded); extracted != "" {
			out.WriteString(extracted)
			out.WriteByte('\n')
		}
	}
	return out.String()
}

func parsePDFContentOperators(stream []byte) string {
	var lines []string
	var cur strings.Builder
	flush := func() {
		s := strings.TrimSpace(cur.String())
		if s != "" {
			lines = append(lines, s)
		}
		cur.Reset()
	}

	i := 0
	n := len(stream)
	for i < n {
		c := stream[i]
		if c == '(' {
			str, next := readPDFLiteralString(stream, i)
			if cur.Len() > 0 && !strings.HasSuffix(cur.String(), " ") && !strings.HasPrefix(str, " ") {
				cur.WriteByte(' ')
			}
			cur.WriteString(str)
			i = next
			continue
		}
		if c == '[' {
			// Array of strings/kerning numbers for TJ operator.
			i++
			for i < n && stream[i] != ']' {
				if stream[i] == '(' {
					str, next := readPDFLiteralString(stream, i)
					cur.WriteString(str)
					i = next
				} else {
					i++
				}
			}
			if i < n && stream[i] == ']' {
				i++
			}
			continue
		}
		// Detect line-break operators: Td, TD, T*, ET, '
		if (c == 'T' && i+1 < n && (stream[i+1] == 'd' || stream[i+1] == 'D' || stream[i+1] == '*')) ||
			(c == 'E' && i+1 < n && stream[i+1] == 'T') {
			flush()
			i += 2
			continue
		}
		i++
	}
	flush()
	return strings.Join(lines, "\n")
}

func readPDFLiteralString(b []byte, start int) (string, int) {
	var out strings.Builder
	depth := 0
	i := start
	for i < len(b) {
		ch := b[i]
		if ch == '\\' && i+1 < len(b) {
			i++
			switch b[i] {
			case 'n':
				out.WriteByte('\n')
			case 'r':
				out.WriteByte('\r')
			case 't':
				out.WriteByte('\t')
			case '(', ')', '\\':
				out.WriteByte(b[i])
			default:
				out.WriteByte(b[i])
			}
			i++
			continue
		}
		if ch == '(' {
			if depth > 0 {
				out.WriteByte(ch)
			}
			depth++
			i++
			continue
		}
		if ch == ')' {
			depth--
			i++
			if depth <= 0 {
				break
			}
			out.WriteByte(ch)
			continue
		}
		out.WriteByte(ch)
		i++
	}
	return out.String(), i
}

// ExtractJSONPathRows navigates a dot-separated path into a JSON payload and extracts
// an array of objects into flattened row maps and deterministic column headers.
func ExtractJSONPathRows(body []byte, jsonPath string) ([]map[string]string, []string, error) {
	if len(bytes.TrimSpace(body)) == 0 {
		return nil, nil, apperr.Invalid("body", "JSON response body is empty")
	}
	var root any
	dec := json.NewDecoder(bytes.NewReader(body))
	dec.UseNumber()
	if err := dec.Decode(&root); err != nil {
		return nil, nil, apperr.Invalid("body", "invalid JSON: %v", err)
	}

	cur := root
	cleanPath := strings.TrimSpace(jsonPath)
	cleanPath = strings.TrimPrefix(cleanPath, "$")
	cleanPath = strings.TrimPrefix(cleanPath, ".")
	if cleanPath != "" {
		for _, seg := range strings.Split(cleanPath, ".") {
			seg = strings.TrimSpace(seg)
			if seg == "" {
				continue
			}
			switch node := cur.(type) {
			case map[string]any:
				next, ok := node[seg]
				if !ok {
					return nil, nil, apperr.Invalid("json_path", "path segment %q not found", seg)
				}
				cur = next
			case []any:
				idx, err := strconv.Atoi(seg)
				if err != nil || idx < 0 || idx >= len(node) {
					return nil, nil, apperr.Invalid("json_path", "invalid array index %q", seg)
				}
				cur = node[idx]
			default:
				return nil, nil, apperr.Invalid("json_path", "cannot traverse segment %q on scalar value", seg)
			}
		}
	}

	var items []any
	switch node := cur.(type) {
	case []any:
		items = node
	case map[string]any:
		items = []any{node}
	default:
		return nil, nil, apperr.Invalid("json_path", "target value is not a JSON array or object")
	}

	colSeen := make(map[string]bool)
	var cols []string
	rows := make([]map[string]string, 0, len(items))

	for _, item := range items {
		flat := make(map[string]string)
		switch obj := item.(type) {
		case map[string]any:
			flattenJSONObject("", obj, flat)
		default:
			flat["value"] = formatJSONScalar(obj)
		}
		if len(flat) == 0 {
			continue
		}
		keys := make([]string, 0, len(flat))
		for k := range flat {
			keys = append(keys, k)
		}
		sort.Strings(keys)
		for _, k := range keys {
			if !colSeen[k] {
				colSeen[k] = true
				cols = append(cols, k)
			}
		}
		rows = append(rows, flat)
	}

	return rows, cols, nil
}

func flattenJSONObject(prefix string, obj map[string]any, dst map[string]string) {
	for k, v := range obj {
		key := k
		if prefix != "" {
			key = prefix + "." + k
		}
		switch val := v.(type) {
		case map[string]any:
			flattenJSONObject(key, val, dst)
		case []any:
			parts := make([]string, 0, len(val))
			for _, elem := range val {
				parts = append(parts, formatJSONScalar(elem))
			}
			dst[key] = strings.Join(parts, ", ")
		default:
			dst[key] = formatJSONScalar(val)
		}
	}
}

func formatJSONScalar(v any) string {
	switch x := v.(type) {
	case nil:
		return ""
	case json.Number:
		return x.String()
	case string:
		return x
	case bool:
		if x {
			return "TRUE"
		}
		return "FALSE"
	case float64:
		return strconv.FormatFloat(x, 'f', -1, 64)
	default:
		b, err := json.Marshal(x)
		if err != nil {
			return fmt.Sprint(x)
		}
		return string(b)
	}
}

func parseCSVRows(data string) ([]map[string]string, []string, error) {
	r := csv.NewReader(strings.NewReader(data))
	r.FieldsPerRecord = -1
	records, err := r.ReadAll()
	if err != nil {
		return nil, nil, apperr.Invalid("content", "invalid CSV: %v", err)
	}
	if len(records) == 0 {
		return []map[string]string{}, []string{}, nil
	}
	cols := make([]string, len(records[0]))
	for i, h := range records[0] {
		h = strings.TrimSpace(h)
		if h == "" {
			h = fmt.Sprintf("col_%d", i+1)
		}
		cols[i] = h
	}
	rows := make([]map[string]string, 0, max(0, len(records)-1))
	for _, rec := range records[1:] {
		row := make(map[string]string, len(cols))
		nonEmpty := false
		for i, col := range cols {
			if i < len(rec) {
				v := strings.TrimSpace(rec[i])
				row[col] = v
				if v != "" {
					nonEmpty = true
				}
			}
		}
		if nonEmpty {
			rows = append(rows, row)
		}
	}
	return rows, cols, nil
}

// --- Deterministic Deduplication & Auto-Categorization ---

// RowDedupHash computes a deterministic SHA-256 hash for a row using dedupCols,
// defaulting to fitid if present, then date+description/name/payee+amount, else full row.
func RowDedupHash(row map[string]string, columns []string, dedupCols []string) string {
	getCI := func(key string) string {
		if v, ok := row[key]; ok {
			return strings.TrimSpace(v)
		}
		lk := strings.ToLower(key)
		for k, v := range row {
			if strings.ToLower(k) == lk {
				return strings.TrimSpace(v)
			}
		}
		return ""
	}

	var parts []string
	if len(dedupCols) > 0 {
		for _, c := range dedupCols {
			parts = append(parts, strings.ToLower(strings.TrimSpace(c))+"="+strings.ToLower(getCI(c)))
		}
	} else if fitid := getCI("fitid"); fitid != "" {
		parts = append(parts, "fitid="+strings.ToLower(fitid))
	} else if d, a := getCI("date"), getCI("amount"); d != "" && a != "" {
		desc := getCI("description")
		if desc == "" {
			desc = getCI("name")
		}
		if desc == "" {
			desc = getCI("payee")
		}
		parts = append(parts, "date="+strings.ToLower(d), "desc="+strings.ToLower(desc), "amount="+strings.ToLower(normalizeAmountString(a)))
	} else {
		keys := make([]string, 0, len(columns))
		if len(columns) > 0 {
			keys = append(keys, columns...)
		} else {
			for k := range row {
				keys = append(keys, k)
			}
		}
		sort.Strings(keys)
		for _, k := range keys {
			parts = append(parts, strings.ToLower(k)+"="+strings.ToLower(getCI(k)))
		}
	}

	sum := sha256.Sum256([]byte(strings.Join(parts, "\x1f")))
	return hex.EncodeToString(sum[:])
}

func matchCategoryRule(row map[string]string, rule CategoryRule) bool {
	pat := strings.TrimSpace(rule.Pattern)
	if pat == "" || strings.TrimSpace(rule.Category) == "" {
		return false
	}

	candidates := make([]string, 0, 4)
	if f := strings.TrimSpace(rule.Field); f != "" {
		for k, v := range row {
			if strings.EqualFold(k, f) && strings.TrimSpace(v) != "" {
				candidates = append(candidates, strings.TrimSpace(v))
			}
		}
	} else {
		for _, f := range []string{"description", "name", "payee", "memo"} {
			for k, v := range row {
				if strings.EqualFold(k, f) && strings.TrimSpace(v) != "" {
					candidates = append(candidates, strings.TrimSpace(v))
				}
			}
		}
		if len(candidates) == 0 {
			for _, v := range row {
				if s := strings.TrimSpace(v); s != "" {
					candidates = append(candidates, s)
				}
			}
		}
	}

	mode := strings.ToLower(strings.TrimSpace(rule.MatchMode))
	if mode == "" {
		mode = "contains"
	}

	for _, text := range candidates {
		switch mode {
		case "exact":
			if strings.EqualFold(text, pat) {
				return true
			}
		case "regex":
			re, err := regexp.Compile("(?i)" + pat)
			if err == nil && re.MatchString(text) {
				return true
			}
		default: // contains
			if strings.Contains(strings.ToLower(text), strings.ToLower(pat)) {
				return true
			}
		}
	}
	return false
}

func rowDescriptionForCategorizer(row map[string]string) string {
	for _, f := range []string{"description", "name", "payee", "memo", "merchant", "title"} {
		for k, v := range row {
			if strings.EqualFold(k, f) && strings.TrimSpace(v) != "" {
				return strings.TrimSpace(v)
			}
		}
	}
	return ""
}

// --- Service Methods ---

// ImportSmartFile parses CSV/OFX/QIF/PDF bank statements, deduplicates against existing
// rows in the target sheet, applies deterministic rules and optional local-only categorization,
// and appends new rows to the workbook.
func (s *Service) ImportSmartFile(ctx context.Context, workspaceID, userID, workbookID uuid.UUID, in ImportSmartFileInput) (SmartImportResult, error) {
	kind := strings.ToLower(strings.TrimSpace(in.Kind))
	var rawBytes []byte
	if strings.TrimSpace(in.ContentBase64) != "" {
		decoded, err := base64.StdEncoding.DecodeString(strings.TrimSpace(in.ContentBase64))
		if err != nil {
			return SmartImportResult{}, apperr.Invalid("content_base64", "invalid base64: %v", err)
		}
		rawBytes = decoded
	} else {
		rawBytes = []byte(in.Content)
	}

	var (
		rows []map[string]string
		cols []string
		err  error
	)
	switch kind {
	case "csv":
		rows, cols, err = parseCSVRows(string(rawBytes))
	case "ofx":
		rows, cols, err = ParseOFX(string(rawBytes))
	case "qif":
		rows, cols, err = ParseQIF(string(rawBytes))
	case "pdf_statement":
		rows, cols, err = ParsePDFStatement(rawBytes)
	default:
		return SmartImportResult{}, apperr.Invalid("kind", "must be csv, ofx, qif, or pdf_statement")
	}
	if err != nil {
		return SmartImportResult{}, err
	}

	sheetName := strings.TrimSpace(in.SheetName)
	if sheetName == "" {
		sheetName = "Transactions"
	}

	return s.ingestRowsIntoSheet(ctx, workspaceID, userID, workbookID, sheetName, rows, cols, in.DedupColumns, in.CategoryRules, in.AutoCategorizeLocal)
}

func (s *Service) ingestRowsIntoSheet(
	ctx context.Context,
	workspaceID, userID, workbookID uuid.UUID,
	sheetName string,
	incoming []map[string]string,
	incomingCols []string,
	dedupCols []string,
	rules []CategoryRule,
	autoCategorizeLocal bool,
) (SmartImportResult, error) {
	tx, err := s.Pool.Begin(ctx)
	if err != nil {
		return SmartImportResult{}, err
	}
	defer func() { _ = tx.Rollback(ctx) }()

	wb, err := s.loadWorkbook(ctx, tx, workspaceID, userID, workbookID, true)
	if err != nil {
		return SmartImportResult{}, err
	}

	nextSheets := cloneSheets(wb.Sheets)
	sheetIdx := -1
	for i, sh := range nextSheets {
		if strings.EqualFold(sh.Name, sheetName) {
			sheetIdx = i
			break
		}
	}

	var existingHeaders []string
	var existingRows []map[string]string
	maxExistingRow := 0

	if sheetIdx >= 0 {
		existingHeaders, existingRows, maxExistingRow = extractSheetTable(nextSheets[sheetIdx])
	}

	// Merge header order: existing headers first, then any new incoming columns, plus "category" if categorizing.
	headers := make([]string, 0, len(existingHeaders)+len(incomingCols)+1)
	headerSeen := make(map[string]bool)
	addHeader := func(h string) {
		h = strings.TrimSpace(h)
		if h == "" {
			return
		}
		lh := strings.ToLower(h)
		if !headerSeen[lh] {
			headerSeen[lh] = true
			headers = append(headers, h)
		}
	}
	for _, h := range existingHeaders {
		addHeader(h)
	}
	for _, h := range incomingCols {
		addHeader(h)
	}
	if len(rules) > 0 || autoCategorizeLocal {
		addHeader("category")
	}

	// Build existing dedup hash set.
	seenHashes := make(map[string]bool, len(existingRows))
	for _, r := range existingRows {
		seenHashes[RowDedupHash(r, headers, dedupCols)] = true
	}

	// Filter duplicates (both against existing sheet rows and within incoming batch).
	uniqueRows := make([]map[string]string, 0, len(incoming))
	skippedDup := 0
	for _, row := range incoming {
		h := RowDedupHash(row, headers, dedupCols)
		if seenHashes[h] {
			skippedDup++
			continue
		}
		seenHashes[h] = true
		cp := make(map[string]string, len(row)+1)
		for k, v := range row {
			cp[k] = v
		}
		uniqueRows = append(uniqueRows, cp)
	}

	// Apply deterministic category rules first.
	catRuleCount := 0
	uncategorizedIdx := make([]int, 0)
	for i, row := range uniqueRows {
		if strings.TrimSpace(row["category"]) != "" {
			continue
		}
		matched := false
		for _, rule := range rules {
			if matchCategoryRule(row, rule) {
				row["category"] = strings.TrimSpace(rule.Category)
				catRuleCount++
				matched = true
				break
			}
		}
		if !matched {
			uncategorizedIdx = append(uncategorizedIdx, i)
		}
	}

	// Apply local-only auto-categorization for remaining uncategorized rows (never cloud).
	catLocalCount := 0
	if autoCategorizeLocal && s.LocalCategorizer != nil && len(uncategorizedIdx) > 0 {
		descSet := make(map[string]bool)
		descriptions := make([]string, 0, len(uncategorizedIdx))
		for _, idx := range uncategorizedIdx {
			d := rowDescriptionForCategorizer(uniqueRows[idx])
			if d != "" && !descSet[d] {
				descSet[d] = true
				descriptions = append(descriptions, d)
			}
		}
		if len(descriptions) > 0 {
			categories := collectKnownCategories(rules, existingRows)
			if classified, err := s.LocalCategorizer(ctx, descriptions, categories); err == nil && len(classified) > 0 {
				for _, idx := range uncategorizedIdx {
					d := rowDescriptionForCategorizer(uniqueRows[idx])
					if cat := strings.TrimSpace(classified[d]); cat != "" {
						uniqueRows[idx]["category"] = cat
						catLocalCount++
					}
				}
			}
		}
	}

	// Write headers and appended rows into target sheet.
	if sheetIdx < 0 {
		nextSheets = append(nextSheets, Sheet{
			ID:           newSheetID(sheetName),
			Name:         sheetName,
			Cells:        make(map[string]Cell),
			ColumnWidths: make(map[string]int),
			FrozenRows:   1,
		})
		sheetIdx = len(nextSheets) - 1
	}
	if nextSheets[sheetIdx].Cells == nil {
		nextSheets[sheetIdx].Cells = make(map[string]Cell)
	}

	headerFmt := &CellFormat{Bold: true}
	for cIdx, h := range headers {
		ref := FormatCellRef(cIdx+1, 1)
		if _, exists := nextSheets[sheetIdx].Cells[ref]; !exists {
			nextSheets[sheetIdx].Cells[ref] = Cell{Raw: h, Format: headerFmt}
		}
	}

	startRow := maxExistingRow + 1
	if startRow < 2 {
		startRow = 2
	}
	for rOffset, row := range uniqueRows {
		r := startRow + rOffset
		for cIdx, h := range headers {
			val := lookupCI(row, h)
			if val == "" {
				continue
			}
			nextSheets[sheetIdx].Cells[FormatCellRef(cIdx+1, r)] = Cell{Raw: val}
		}
	}

	if len(uniqueRows) > 0 || len(existingHeaders) == 0 {
		sheetsJSON, err := json.Marshal(nextSheets)
		if err != nil {
			return SmartImportResult{}, err
		}
		err = tx.QueryRow(ctx, `
			UPDATE sheet_workbooks
			SET sheets_json = $1, version = version + 1, updated_at = now()
			WHERE id = $2 AND workspace_id = $3 AND user_id = $4
			RETURNING version, updated_at
		`, sheetsJSON, workbookID, workspaceID, userID).Scan(&wb.Version, &wb.UpdatedAt)
		if err != nil {
			return SmartImportResult{}, err
		}
		wb.Sheets = nextSheets
	}

	if err := tx.Commit(ctx); err != nil {
		return SmartImportResult{}, err
	}

	props, err := s.listProposalsForWorkbook(ctx, workspaceID, userID, wb, "pending")
	if err != nil {
		return SmartImportResult{}, err
	}
	return SmartImportResult{
		Workbook: WorkbookDetail{
			Workbook:  wb,
			Evaluated: EvaluateWorkbook(wb.Sheets),
			Proposals: props,
		},
		SheetName:            nextSheets[sheetIdx].Name,
		RowsParsed:           len(incoming),
		RowsImported:         len(uniqueRows),
		RowsSkippedDup:       skippedDup,
		RowsCategorizedRule:  catRuleCount,
		RowsCategorizedLocal: catLocalCount,
	}, nil
}

// ListFeeds lists all saved data feeds for a workbook.
func (s *Service) ListFeeds(ctx context.Context, workspaceID, userID, workbookID uuid.UUID) ([]DataFeed, error) {
	if _, err := s.loadWorkbook(ctx, s.Pool, workspaceID, userID, workbookID, false); err != nil {
		return nil, err
	}
	rows, err := s.Pool.Query(ctx, `
		SELECT id, workspace_id, user_id, workbook_id, sheet_name, name, kind,
		       http_request_id, json_path, dedup_columns_json, category_rules_json,
		       auto_categorize_local, schedule_minutes, last_run_at, last_status,
		       last_error, rows_imported, created_at, updated_at
		FROM sheet_data_feeds
		WHERE workbook_id = $1 AND workspace_id = $2 AND user_id = $3
		ORDER BY updated_at DESC
	`, workbookID, workspaceID, userID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := make([]DataFeed, 0)
	for rows.Next() {
		f, err := scanDataFeed(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, f)
	}
	return out, rows.Err()
}

// CreateFeed creates a new saved data feed on a workbook.
func (s *Service) CreateFeed(ctx context.Context, workspaceID, userID, workbookID uuid.UUID, in CreateFeedInput) (DataFeed, error) {
	if _, err := s.loadWorkbook(ctx, s.Pool, workspaceID, userID, workbookID, false); err != nil {
		return DataFeed{}, err
	}
	name := strings.TrimSpace(in.Name)
	if name == "" {
		return DataFeed{}, apperr.Invalid("name", "must not be empty")
	}
	sheetName := strings.TrimSpace(in.SheetName)
	if sheetName == "" {
		sheetName = name
	}
	kind := strings.ToLower(strings.TrimSpace(in.Kind))
	switch kind {
	case "csv", "ofx", "qif", "pdf_statement", "http_request":
	default:
		return DataFeed{}, apperr.Invalid("kind", "must be csv, ofx, qif, pdf_statement, or http_request")
	}
	if in.ScheduleMinutes < 0 {
		return DataFeed{}, apperr.Invalid("schedule_minutes", "must be >= 0")
	}
	dedupCols := cleanColumnList(in.DedupColumns)
	dedupJSON, _ := json.Marshal(dedupCols)
	rules := in.CategoryRules
	if rules == nil {
		rules = []CategoryRule{}
	}
	rulesJSON, _ := json.Marshal(rules)

	row := s.Pool.QueryRow(ctx, `
		INSERT INTO sheet_data_feeds (
			workspace_id, user_id, workbook_id, sheet_name, name, kind,
			http_request_id, json_path, dedup_columns_json, category_rules_json,
			auto_categorize_local, schedule_minutes
		)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
		RETURNING id, workspace_id, user_id, workbook_id, sheet_name, name, kind,
		          http_request_id, json_path, dedup_columns_json, category_rules_json,
		          auto_categorize_local, schedule_minutes, last_run_at, last_status,
		          last_error, rows_imported, created_at, updated_at
	`, workspaceID, userID, workbookID, sheetName, name, kind,
		in.HTTPRequestID, strings.TrimSpace(in.JSONPath), dedupJSON, rulesJSON,
		in.AutoCategorizeLocal, in.ScheduleMinutes)
	return scanDataFeed(row)
}

// UpdateFeed updates a saved data feed's configuration.
func (s *Service) UpdateFeed(ctx context.Context, workspaceID, userID, workbookID, feedID uuid.UUID, in UpdateFeedInput) (DataFeed, error) {
	f, err := s.loadFeed(ctx, workspaceID, userID, workbookID, feedID)
	if err != nil {
		return DataFeed{}, err
	}
	if in.Name != nil {
		n := strings.TrimSpace(*in.Name)
		if n == "" {
			return DataFeed{}, apperr.Invalid("name", "must not be empty")
		}
		f.Name = n
	}
	if in.SheetName != nil {
		sn := strings.TrimSpace(*in.SheetName)
		if sn == "" {
			return DataFeed{}, apperr.Invalid("sheet_name", "must not be empty")
		}
		f.SheetName = sn
	}
	if in.ClearHTTPRequest {
		f.HTTPRequestID = nil
	} else if in.HTTPRequestID != nil {
		f.HTTPRequestID = in.HTTPRequestID
	}
	if in.JSONPath != nil {
		f.JSONPath = strings.TrimSpace(*in.JSONPath)
	}
	if in.DedupColumns != nil {
		f.DedupColumns = cleanColumnList(*in.DedupColumns)
	}
	if in.CategoryRules != nil {
		f.CategoryRules = *in.CategoryRules
	}
	if in.AutoCategorizeLocal != nil {
		f.AutoCategorizeLocal = *in.AutoCategorizeLocal
	}
	if in.ScheduleMinutes != nil {
		if *in.ScheduleMinutes < 0 {
			return DataFeed{}, apperr.Invalid("schedule_minutes", "must be >= 0")
		}
		f.ScheduleMinutes = *in.ScheduleMinutes
	}

	dedupJSON, _ := json.Marshal(f.DedupColumns)
	rulesJSON, _ := json.Marshal(f.CategoryRules)

	row := s.Pool.QueryRow(ctx, `
		UPDATE sheet_data_feeds
		SET sheet_name = $1, name = $2, http_request_id = $3, json_path = $4,
		    dedup_columns_json = $5, category_rules_json = $6,
		    auto_categorize_local = $7, schedule_minutes = $8, updated_at = now()
		WHERE id = $9 AND workbook_id = $10 AND workspace_id = $11 AND user_id = $12
		RETURNING id, workspace_id, user_id, workbook_id, sheet_name, name, kind,
		          http_request_id, json_path, dedup_columns_json, category_rules_json,
		          auto_categorize_local, schedule_minutes, last_run_at, last_status,
		          last_error, rows_imported, created_at, updated_at
	`, f.SheetName, f.Name, f.HTTPRequestID, f.JSONPath, dedupJSON, rulesJSON,
		f.AutoCategorizeLocal, f.ScheduleMinutes, feedID, workbookID, workspaceID, userID)
	return scanDataFeed(row)
}

// DeleteFeed deletes a saved data feed.
func (s *Service) DeleteFeed(ctx context.Context, workspaceID, userID, workbookID, feedID uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx, `
		DELETE FROM sheet_data_feeds
		WHERE id = $1 AND workbook_id = $2 AND workspace_id = $3 AND user_id = $4
	`, feedID, workbookID, workspaceID, userID)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// RunHTTPFeed executes the feed's saved HTTP Client request, extracts rows at json_path,
// deduplicates and categorizes them, appends them to the target sheet, and updates feed status.
func (s *Service) RunHTTPFeed(ctx context.Context, workspaceID, userID, workbookID, feedID uuid.UUID) (RunFeedResult, error) {
	if s.HTTPClient == nil {
		return RunFeedResult{}, apperr.Conflict("HTTP Client service is not configured")
	}
	feed, err := s.loadFeed(ctx, workspaceID, userID, workbookID, feedID)
	if err != nil {
		return RunFeedResult{}, err
	}
	if feed.Kind != "http_request" {
		return RunFeedResult{}, apperr.Invalid("kind", "only http_request feeds can be executed remotely")
	}
	if feed.HTTPRequestID == nil || *feed.HTTPRequestID == uuid.Nil {
		return RunFeedResult{}, apperr.Invalid("http_request_id", "feed has no linked HTTP request")
	}

	recordErr := func(runErr error) (RunFeedResult, error) {
		_, _ = s.Pool.Exec(ctx, `
			UPDATE sheet_data_feeds
			SET last_run_at = now(), last_status = 'error', last_error = $1, updated_at = now()
			WHERE id = $2 AND workbook_id = $3 AND workspace_id = $4 AND user_id = $5
		`, runErr.Error(), feedID, workbookID, workspaceID, userID)
		return RunFeedResult{}, runErr
	}

	exec, err := s.HTTPClient.RunSavedRequest(ctx, workspaceID, userID, *feed.HTTPRequestID, httpclient.RunOptions{})
	if err != nil {
		return recordErr(err)
	}
	if exec.Error != "" {
		return recordErr(apperr.Conflict("HTTP request failed: %s", exec.Error))
	}
	if exec.StatusCode >= 400 {
		return recordErr(apperr.Conflict("HTTP request returned status %d", exec.StatusCode))
	}

	rows, cols, err := ExtractJSONPathRows([]byte(exec.ResponseBody), feed.JSONPath)
	if err != nil {
		return recordErr(err)
	}

	imp, err := s.ingestRowsIntoSheet(
		ctx, workspaceID, userID, workbookID,
		feed.SheetName, rows, cols,
		feed.DedupColumns, feed.CategoryRules, feed.AutoCategorizeLocal,
	)
	if err != nil {
		return recordErr(err)
	}

	updatedRow := s.Pool.QueryRow(ctx, `
		UPDATE sheet_data_feeds
		SET last_run_at = now(), last_status = 'ok', last_error = '',
		    rows_imported = rows_imported + $1, updated_at = now()
		WHERE id = $2 AND workbook_id = $3 AND workspace_id = $4 AND user_id = $5
		RETURNING id, workspace_id, user_id, workbook_id, sheet_name, name, kind,
		          http_request_id, json_path, dedup_columns_json, category_rules_json,
		          auto_categorize_local, schedule_minutes, last_run_at, last_status,
		          last_error, rows_imported, created_at, updated_at
	`, imp.RowsImported, feedID, workbookID, workspaceID, userID)
	updatedFeed, err := scanDataFeed(updatedRow)
	if err != nil {
		return RunFeedResult{}, err
	}

	return RunFeedResult{
		Feed:   updatedFeed,
		Import: imp,
	}, nil
}

// --- Internal Feed Helpers ---

func scanDataFeed(row bindingRowScanner) (DataFeed, error) {
	var (
		f         DataFeed
		dedupRaw  []byte
		rulesRaw  []byte
	)
	if err := row.Scan(
		&f.ID, &f.WorkspaceID, &f.UserID, &f.WorkbookID, &f.SheetName, &f.Name, &f.Kind,
		&f.HTTPRequestID, &f.JSONPath, &dedupRaw, &rulesRaw,
		&f.AutoCategorizeLocal, &f.ScheduleMinutes, &f.LastRunAt, &f.LastStatus,
		&f.LastError, &f.RowsImported, &f.CreatedAt, &f.UpdatedAt,
	); err != nil {
		return DataFeed{}, err
	}
	if len(dedupRaw) > 0 {
		_ = json.Unmarshal(dedupRaw, &f.DedupColumns)
	}
	if f.DedupColumns == nil {
		f.DedupColumns = []string{}
	}
	if len(rulesRaw) > 0 {
		_ = json.Unmarshal(rulesRaw, &f.CategoryRules)
	}
	if f.CategoryRules == nil {
		f.CategoryRules = []CategoryRule{}
	}
	return f, nil
}

func (s *Service) loadFeed(ctx context.Context, workspaceID, userID, workbookID, feedID uuid.UUID) (DataFeed, error) {
	row := s.Pool.QueryRow(ctx, `
		SELECT id, workspace_id, user_id, workbook_id, sheet_name, name, kind,
		       http_request_id, json_path, dedup_columns_json, category_rules_json,
		       auto_categorize_local, schedule_minutes, last_run_at, last_status,
		       last_error, rows_imported, created_at, updated_at
		FROM sheet_data_feeds
		WHERE id = $1 AND workbook_id = $2 AND workspace_id = $3 AND user_id = $4
	`, feedID, workbookID, workspaceID, userID)
	f, err := scanDataFeed(row)
	if err != nil {
		if errors.Is(err, pgx.ErrNoRows) {
			return DataFeed{}, apperr.ErrNotFound
		}
		return DataFeed{}, err
	}
	return f, nil
}

func extractSheetTable(sh Sheet) ([]string, []map[string]string, int) {
	if len(sh.Cells) == 0 {
		return nil, nil, 0
	}
	maxCol, maxRow := 0, 0
	for ref := range sh.Cells {
		c, r, ok := ParseCellRef(ref)
		if !ok {
			continue
		}
		if c > maxCol {
			maxCol = c
		}
		if r > maxRow {
			maxRow = r
		}
	}
	if maxCol == 0 || maxRow == 0 {
		return nil, nil, 0
	}

	headers := make([]string, maxCol)
	for c := 1; c <= maxCol; c++ {
		h := strings.TrimSpace(sh.Cells[FormatCellRef(c, 1)].Raw)
		if h == "" {
			h = IndexToCol(c)
		}
		headers[c-1] = h
	}

	rows := make([]map[string]string, 0, max(0, maxRow-1))
	for r := 2; r <= maxRow; r++ {
		row := make(map[string]string, maxCol)
		nonEmpty := false
		for c := 1; c <= maxCol; c++ {
			v := strings.TrimSpace(sh.Cells[FormatCellRef(c, r)].Raw)
			if v != "" {
				row[headers[c-1]] = v
				nonEmpty = true
			}
		}
		if nonEmpty {
			rows = append(rows, row)
		}
	}
	return headers, rows, maxRow
}

func lookupCI(row map[string]string, key string) string {
	if v, ok := row[key]; ok {
		return v
	}
	lk := strings.ToLower(key)
	for k, v := range row {
		if strings.ToLower(k) == lk {
			return v
		}
	}
	return ""
}

func collectKnownCategories(rules []CategoryRule, existingRows []map[string]string) []string {
	seen := make(map[string]bool)
	out := make([]string, 0, 16)
	add := func(c string) {
		c = strings.TrimSpace(c)
		if c == "" {
			return
		}
		lc := strings.ToLower(c)
		if !seen[lc] {
			seen[lc] = true
			out = append(out, c)
		}
	}
	for _, r := range rules {
		add(r.Category)
	}
	for _, row := range existingRows {
		add(lookupCI(row, "category"))
	}
	for _, def := range []string{
		"Food & Dining", "Groceries", "Transport", "Housing", "Utilities",
		"Software", "Shopping", "Healthcare", "Income", "Transfer", "Other",
	} {
		add(def)
	}
	return out
}

func normalizeAmountString(raw string) string {
	s := strings.TrimSpace(raw)
	if s == "" {
		return ""
	}
	neg := false
	if strings.HasPrefix(s, "(") && strings.HasSuffix(s, ")") {
		neg = true
		s = strings.TrimSuffix(strings.TrimPrefix(s, "("), ")")
	}
	if strings.HasSuffix(s, "-") {
		neg = true
		s = strings.TrimSuffix(s, "-")
	}
	s = strings.TrimSpace(s)
	s = strings.ReplaceAll(s, "$", "")
	s = strings.ReplaceAll(s, ",", "")
	s = strings.ReplaceAll(s, " ", "")
	if strings.HasPrefix(s, "-") {
		neg = true
		s = strings.TrimPrefix(s, "-")
	} else if strings.HasPrefix(s, "+") {
		s = strings.TrimPrefix(s, "+")
	}
	f, err := strconv.ParseFloat(s, 64)
	if err != nil {
		return raw
	}
	if neg && f > 0 {
		f = -f
	}
	return strconv.FormatFloat(f, 'f', 2, 64)
}

func normalizeFlexDate(raw string, defaultYear int) string {
	s := strings.TrimSpace(raw)
	if s == "" {
		return ""
	}
	// Handle QIF apostrophe year format: "01/15'26" or "1/5'2026"
	if strings.Contains(s, "'") {
		s = strings.ReplaceAll(s, "'", "/")
	}
	layouts := []string{
		"2006-01-02",
		"01/02/2006",
		"1/2/2006",
		"01/02/06",
		"1/2/06",
		"Jan 2, 2006",
		"Jan 02, 2006",
		"Jan 2 2006",
		"Jan 02 2006",
		"January 2, 2006",
		"January 2 2006",
	}
	for _, layout := range layouts {
		if t, err := time.Parse(layout, s); err == nil {
			return t.Format("2006-01-02")
		}
	}
	// Month/Day without year: "Jan 15" or "01/15"
	noYearLayouts := []string{
		"Jan 2",
		"Jan 02",
		"January 2",
		"01/02",
		"1/2",
	}
	for _, layout := range noYearLayouts {
		if t, err := time.Parse(layout, s); err == nil {
			y := defaultYear
			if y == 0 {
				y = time.Now().Year()
			}
			return time.Date(y, t.Month(), t.Day(), 0, 0, 0, 0, time.UTC).Format("2006-01-02")
		}
	}
	return s
}
