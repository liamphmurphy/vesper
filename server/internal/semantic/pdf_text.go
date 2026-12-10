package semantic

import (
	"bytes"
	"compress/zlib"
	"io"
	"path/filepath"
	"strconv"
	"strings"
	"unicode"
	"unicode/utf8"
)

const (
	maxExtractedTextBytes   = 64 << 10 // 64 KiB cap per Library document
	maxPDFStreamOutputBytes = 2 << 20  // 2 MiB decompression bomb guard per stream
)

// ExtractLibraryText extracts locally indexable plain text from a Library item's
// raw bytes with zero external dependencies and zero cloud egress. Supports
// plain text, markdown, source code, JSON/YAML/CSV, HTML/SVG, and standard
// text-bearing PDFs (uncompressed and FlateDecode content streams).
func ExtractLibraryText(contentType, filename string, data []byte) string {
	if len(data) == 0 {
		return ""
	}
	ct := strings.ToLower(strings.TrimSpace(contentType))
	if semi := strings.IndexByte(ct, ';'); semi >= 0 {
		ct = strings.TrimSpace(ct[:semi])
	}
	ext := strings.ToLower(filepath.Ext(filename))

	if ct == "application/pdf" || ext == ".pdf" || bytes.HasPrefix(data, []byte("%PDF-")) {
		return clipExtracted(extractPDFText(data))
	}

	if ct == "text/html" || ct == "image/svg+xml" || ext == ".html" || ext == ".htm" || ext == ".svg" {
		return clipExtracted(stripMarkup(string(data)))
	}

	if isTextLike(ct, ext, data) {
		return clipExtracted(string(data))
	}
	return ""
}

func isTextLike(ct, ext string, data []byte) bool {
	if strings.HasPrefix(ct, "text/") {
		return true
	}
	switch ct {
	case "application/json", "application/xml", "application/javascript",
		"application/x-yaml", "application/yaml", "application/toml",
		"application/markdown", "application/x-sh":
		return true
	}
	switch ext {
	case ".txt", ".md", ".markdown", ".json", ".yaml", ".yml", ".toml", ".csv", ".tsv",
		".go", ".swift", ".ts", ".tsx", ".js", ".jsx", ".py", ".rs", ".sql", ".sh",
		".css", ".xml", ".log", ".ini", ".cfg", ".nix":
		return true
	}
	// Heuristic fallback for unknown content types: require valid UTF-8 and no NUL bytes.
	sample := data
	if len(sample) > 4096 {
		sample = sample[:4096]
	}
	if bytes.IndexByte(sample, 0) >= 0 || !utf8.Valid(sample) {
		return false
	}
	return true
}

func stripMarkup(s string) string {
	var out strings.Builder
	out.Grow(min(len(s), maxExtractedTextBytes))
	inTag := false
	for i := 0; i < len(s) && out.Len() < maxExtractedTextBytes; i++ {
		c := s[i]
		if c == '<' {
			// Skip <script> and <style> bodies.
			lower := strings.ToLower(s[i:min(len(s), i+16)])
			if strings.HasPrefix(lower, "<script") {
				if end := strings.Index(strings.ToLower(s[i:]), "</script>"); end >= 0 {
					i += end + len("</script>") - 1
					continue
				}
			} else if strings.HasPrefix(lower, "<style") {
				if end := strings.Index(strings.ToLower(s[i:]), "</style>"); end >= 0 {
					i += end + len("</style>") - 1
					continue
				}
			}
			inTag = true
			out.WriteByte(' ')
			continue
		}
		if c == '>' {
			inTag = false
			continue
		}
		if !inTag {
			out.WriteByte(c)
		}
	}
	return out.String()
}

// extractPDFText scans PDF content streams (both uncompressed and FlateDecode)
// for BT ... ET text operators (Tj, TJ, ', ") and joins readable strings.
func extractPDFText(data []byte) string {
	var out strings.Builder
	streamTag := []byte("stream")
	endTag := []byte("endstream")

	pos := 0
	for pos < len(data) && out.Len() < maxExtractedTextBytes {
		idx := bytes.Index(data[pos:], streamTag)
		if idx < 0 {
			break
		}
		start := pos + idx + len(streamTag)
		// PDF spec: "stream" is followed by CRLF or LF (not CR alone in valid streams, but tolerate).
		if start < len(data) && data[start] == '\r' {
			start++
		}
		if start < len(data) && data[start] == '\n' {
			start++
		} else {
			pos = pos + idx + len(streamTag)
			continue
		}

		endRel := bytes.Index(data[start:], endTag)
		if endRel < 0 {
			break
		}
		rawStream := data[start : start+endRel]
		pos = start + endRel + len(endTag)

		// Look back up to 512 bytes for the stream dictionary to detect FlateDecode.
		dictStart := max(0, start-len(streamTag)-512)
		dict := data[dictStart : start-len(streamTag)]
		streamBytes := rawStream
		if bytes.Contains(dict, []byte("/FlateDecode")) {
			if zr, err := zlib.NewReader(bytes.NewReader(rawStream)); err == nil {
				dec, _ := io.ReadAll(io.LimitReader(zr, maxPDFStreamOutputBytes))
				_ = zr.Close()
				if len(dec) > 0 {
					streamBytes = dec
				}
			}
		}

		if bytes.Contains(streamBytes, []byte("BT")) && (bytes.Contains(streamBytes, []byte("Tj")) || bytes.Contains(streamBytes, []byte("TJ"))) {
			extractPDFContentStream(streamBytes, &out)
		}
	}
	return out.String()
}

func extractPDFContentStream(stream []byte, out *strings.Builder) {
	n := len(stream)
	inBT := false
	for i := 0; i < n && out.Len() < maxExtractedTextBytes; i++ {
		if !inBT {
			if i+2 <= n && stream[i] == 'B' && stream[i+1] == 'T' && isPDFDelim(stream, i-1) && isPDFDelim(stream, i+2) {
				inBT = true
				i++
			}
			continue
		}
		if i+2 <= n && stream[i] == 'E' && stream[i+1] == 'T' && isPDFDelim(stream, i-1) && isPDFDelim(stream, i+2) {
			inBT = false
			out.WriteByte('\n')
			i++
			continue
		}
		switch stream[i] {
		case '(':
			txt, next := readPDFLiteralString(stream, i)
			if txt != "" {
				appendReadable(out, txt)
			}
			i = next
		case '<':
			if i+1 < n && stream[i+1] == '<' {
				i++
				continue
			}
			txt, next := readPDFHexString(stream, i)
			if txt != "" {
				appendReadable(out, txt)
			}
			i = next
		case 'T':
			if i+1 < n && (stream[i+1] == 'd' || stream[i+1] == 'D' || stream[i+1] == '*' || stream[i+1] == 'L') {
				out.WriteByte(' ')
			}
		}
	}
}

func isPDFDelim(b []byte, idx int) bool {
	if idx < 0 || idx >= len(b) {
		return true
	}
	switch b[idx] {
	case ' ', '\t', '\r', '\n', '\f', 0, '(', ')', '<', '>', '[', ']', '{', '}', '/', '%':
		return true
	}
	return false
}

func readPDFLiteralString(b []byte, start int) (string, int) {
	var buf bytes.Buffer
	depth := 1
	i := start + 1
	for i < len(b) && depth > 0 {
		c := b[i]
		if c == '\\' && i+1 < len(b) {
			i++
			switch b[i] {
			case 'n':
				buf.WriteByte('\n')
			case 'r':
				buf.WriteByte('\r')
			case 't':
				buf.WriteByte('\t')
			case 'b':
				buf.WriteByte('\b')
			case 'f':
				buf.WriteByte('\f')
			case '(', ')', '\\':
				buf.WriteByte(b[i])
			case '\r':
				if i+1 < len(b) && b[i+1] == '\n' {
					i++
				}
			case '\n':
				// escaped line continuation
			default:
				if b[i] >= '0' && b[i] <= '7' {
					end := min(len(b), i+3)
					oct := string(b[i:end])
					digits := 0
					for digits < len(oct) && oct[digits] >= '0' && oct[digits] <= '7' {
						digits++
					}
					if v, err := strconv.ParseUint(oct[:digits], 8, 8); err == nil {
						buf.WriteByte(byte(v))
					}
					i += digits - 1
				} else {
					buf.WriteByte(b[i])
				}
			}
			i++
			continue
		}
		if c == '(' {
			depth++
			buf.WriteByte(c)
		} else if c == ')' {
			depth--
			if depth > 0 {
				buf.WriteByte(c)
			}
		} else {
			buf.WriteByte(c)
		}
		i++
	}
	return buf.String(), i - 1
}

func readPDFHexString(b []byte, start int) (string, int) {
	end := bytes.IndexByte(b[start+1:], '>')
	if end < 0 {
		return "", start
	}
	raw := b[start+1 : start+1+end]
	var hexDigits []byte
	for _, c := range raw {
		if (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F') {
			hexDigits = append(hexDigits, c)
		}
	}
	if len(hexDigits)%2 == 1 {
		hexDigits = append(hexDigits, '0')
	}
	out := make([]byte, 0, len(hexDigits)/2)
	for i := 0; i < len(hexDigits); i += 2 {
		v, err := strconv.ParseUint(string(hexDigits[i:i+2]), 16, 8)
		if err == nil {
			out = append(out, byte(v))
		}
	}
	// Handle UTF-16BE BOM (0xFE 0xFF) used by many modern PDF generators.
	if len(out) >= 2 && out[0] == 0xFE && out[1] == 0xFF {
		var sb strings.Builder
		for i := 2; i+1 < len(out); i += 2 {
			r := rune(uint16(out[i])<<8 | uint16(out[i+1]))
			if unicode.IsPrint(r) || unicode.IsSpace(r) {
				sb.WriteRune(r)
			}
		}
		return sb.String(), start + 1 + end
	}
	return string(out), start + 1 + end
}

func appendReadable(out *strings.Builder, s string) {
	wrote := false
	for _, r := range s {
		if out.Len() >= maxExtractedTextBytes {
			return
		}
		if r == '\n' || r == '\r' || r == '\t' || unicode.IsPrint(r) {
			out.WriteRune(r)
			wrote = true
		}
	}
	if wrote && out.Len() < maxExtractedTextBytes {
		out.WriteByte(' ')
	}
}

func clipExtracted(s string) string {
	s = strings.TrimSpace(s)
	if s == "" {
		return ""
	}
	// Collapse excessive whitespace while preserving paragraph breaks.
	lines := strings.Split(strings.ReplaceAll(s, "\r\n", "\n"), "\n")
	var cleaned []string
	total := 0
	for _, line := range lines {
		norm := strings.Join(strings.Fields(line), " ")
		if norm == "" {
			continue
		}
		if total+len(norm)+1 > maxExtractedTextBytes {
			rem := maxExtractedTextBytes - total
			if rem > 32 {
				cleaned = append(cleaned, norm[:floorRuneBoundary(norm, rem)])
			}
			break
		}
		cleaned = append(cleaned, norm)
		total += len(norm) + 1
	}
	return strings.Join(cleaned, "\n")
}
