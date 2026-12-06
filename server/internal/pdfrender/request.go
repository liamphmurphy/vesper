// Package pdfrender turns render_pdf's HTML and CSS into a PDF with the native
// vesper-pdf helper (macos/Sources/VesperPDF): WebKit paginates the document
// offline with page scripts off, and PDFKit counts pages and draws previews.
//
// Validation and document assembly live here rather than in the helper so
// they run, and are tested, on every platform; the helper only renders.
package pdfrender

import (
	"errors"
	"fmt"
	"math"
	"regexp"
	"strconv"
	"strings"
)

// ErrUnavailable means the helper can't run here (not macOS, not installed)
// or failed for reasons that aren't the document's fault.
var ErrUnavailable = errors.New("the PDF renderer is unavailable")

// RejectedError is the request's fault: a message worth showing the persona.
type RejectedError struct{ Message string }

func (e *RejectedError) Error() string { return e.Message }

func rejectf(format string, args ...any) error {
	return &RejectedError{Message: fmt.Sprintf(format, args...)}
}

// Request is one render_pdf call.
type Request struct {
	HTML string
	CSS  string
	// PageSize is a preset (letter, a4, legal, tabloid, a5, a3); empty is
	// letter. WidthIn and HeightIn, when set, give a custom size instead.
	PageSize          string
	WidthIn, HeightIn *float64
	Orientation       string // portrait (default) or landscape
	Margins           Margins
	HeaderHTML        string
	FooterHTML        string
	// Title fills `.title` in header and footer templates.
	Title           string
	PrintBackground *bool // true when nil
	// PreviewPages are 1-based pages to rasterize: nil means [1, 2], and an
	// empty, non-nil slice means none.
	PreviewPages []int
}

// Margins are CSS lengths ("0.6in", "15mm", "1.5cm", "48pt", "72px"); empty
// takes the default.
type Margins struct{ Top, Right, Bottom, Left string }

// Preview is one rasterized page.
type Preview struct {
	Page, Width, Height int
	PNG                 []byte
}

// Result is the rendered PDF.
type Result struct {
	PDF      []byte
	Pages    int
	PageSize string // e.g. "Letter" or "A4 landscape"
	Previews []Preview
}

const (
	maxHTMLBytes     = 40 << 20
	maxCSSBytes      = 8 << 20
	maxTemplateBytes = 2 << 20
	maxPDFBytes      = 25 << 20
	maxPreviewPages  = 4
	pointsPerInch    = 72
)

type pagePreset struct {
	widthIn, heightIn float64
	label             string
}

var pagePresets = map[string]pagePreset{
	"letter":  {8.5, 11, "Letter"},
	"a4":      {8.27, 11.69, "A4"},
	"legal":   {8.5, 14, "Legal"},
	"tabloid": {11, 17, "Tabloid"},
	"a5":      {5.83, 8.27, "A5"},
	"a3":      {11.69, 16.54, "A3"},
}

// wireRequest is what the helper reads on stdin (RenderRequest in
// macos/Sources/VesperPDF/RenderRequest.swift). Lengths are PDF points.
type wireRequest struct {
	HTML            string  `json:"html"`
	BaseCSS         string  `json:"base_css"`
	HeaderHTML      string  `json:"header_html,omitempty"`
	FooterHTML      string  `json:"footer_html,omitempty"`
	Title           string  `json:"title,omitempty"`
	PaperWidth      float64 `json:"paper_width_pt"`
	PaperHeight     float64 `json:"paper_height_pt"`
	MarginTop       float64 `json:"margin_top_pt"`
	MarginRight     float64 `json:"margin_right_pt"`
	MarginBottom    float64 `json:"margin_bottom_pt"`
	MarginLeft      float64 `json:"margin_left_pt"`
	PrintBackground bool    `json:"print_background"`
	PreviewPages    []int   `json:"preview_pages"`
	FontsDir        string  `json:"fonts_dir,omitempty"`
	OutDir          string  `json:"out_dir"`
}

// prepare validates a request and assembles what the helper renders, plus
// the page size label for the result.
func prepare(in Request) (wireRequest, string, error) {
	var w wireRequest
	if strings.TrimSpace(in.HTML) == "" {
		return w, "", rejectf("html: is required")
	}
	if len(in.HTML) > maxHTMLBytes {
		return w, "", rejectf("html: is too large (max 40 MB)")
	}
	if len(in.CSS) > maxCSSBytes {
		return w, "", rejectf("css: is too large (max 8 MB)")
	}
	if len(in.HeaderHTML) > maxTemplateBytes {
		return w, "", rejectf("header_html: is too large")
	}
	if len(in.FooterHTML) > maxTemplateBytes {
		return w, "", rejectf("footer_html: is too large")
	}
	landscape := false
	switch strings.TrimSpace(in.Orientation) {
	case "", "portrait":
	case "landscape":
		landscape = true
	default:
		return w, "", rejectf("orientation: use portrait or landscape")
	}
	size, err := resolvePageSize(in.PageSize, in.WidthIn, in.HeightIn)
	if err != nil {
		return w, "", err
	}
	widthIn, heightIn := size.widthIn, size.heightIn
	label := size.label
	if landscape {
		widthIn, heightIn = heightIn, widthIn
		label += " landscape"
	}
	hasHeader := strings.TrimSpace(in.HeaderHTML) != ""
	hasFooter := strings.TrimSpace(in.FooterHTML) != ""
	top, right, bottom, left, err := resolveMargins(in.Margins, hasHeader, hasFooter)
	if err != nil {
		return w, "", err
	}
	if left+right >= widthIn || top+bottom >= heightIn {
		return w, "", rejectf("margins: leave no room on a %s page", label)
	}
	previews, err := resolvePreviewPages(in.PreviewPages)
	if err != nil {
		return w, "", err
	}
	printBackground := true
	if in.PrintBackground != nil {
		printBackground = *in.PrintBackground
	}
	w = wireRequest{
		HTML:            buildDocumentHTML(in.HTML, in.CSS),
		BaseCSS:         baseCSS(),
		Title:           in.Title,
		PaperWidth:      widthIn * pointsPerInch,
		PaperHeight:     heightIn * pointsPerInch,
		MarginTop:       top * pointsPerInch,
		MarginRight:     right * pointsPerInch,
		MarginBottom:    bottom * pointsPerInch,
		MarginLeft:      left * pointsPerInch,
		PrintBackground: printBackground,
		PreviewPages:    previews,
	}
	if hasHeader {
		w.HeaderHTML = in.HeaderHTML
	}
	if hasFooter {
		w.FooterHTML = in.FooterHTML
	}
	return w, label, nil
}

var dimRe = regexp.MustCompile(`(?i)^\s*(\d+(?:\.\d+)?)\s*(in|mm|cm|pt|px)?\s*$`)

// parseInches reads a CSS length (a bare number is inches) and checks it's
// within [minIn, maxIn].
func parseInches(value, field string, minIn, maxIn float64) (float64, error) {
	m := dimRe.FindStringSubmatch(value)
	if m == nil {
		return 0, rejectf(`%s: use a length like "0.6in", "15mm", "1.5cm" or "48pt"`, field)
	}
	n, err := strconv.ParseFloat(m[1], 64)
	if err != nil {
		return 0, rejectf("%s: %v", field, err)
	}
	var inches float64
	switch strings.ToLower(m[2]) {
	case "", "in":
		inches = n
	case "mm":
		inches = n / 25.4
	case "cm":
		inches = n / 2.54
	case "pt":
		inches = n / 72
	case "px":
		inches = n / 96
	}
	return checkInches(inches, field, minIn, maxIn)
}

func checkInches(inches float64, field string, minIn, maxIn float64) (float64, error) {
	if math.IsNaN(inches) || math.IsInf(inches, 0) || inches < minIn || inches > maxIn {
		return 0, rejectf("%s: must be between %gin and %gin", field, minIn, maxIn)
	}
	return inches, nil
}

func resolvePageSize(preset string, widthIn, heightIn *float64) (pagePreset, error) {
	if widthIn != nil || heightIn != nil {
		if widthIn == nil || heightIn == nil {
			return pagePreset{}, rejectf("page_size: give both width_in and height_in")
		}
		w, err := checkInches(*widthIn, "page_size.width_in", 2, 24)
		if err != nil {
			return pagePreset{}, err
		}
		h, err := checkInches(*heightIn, "page_size.height_in", 2, 24)
		if err != nil {
			return pagePreset{}, err
		}
		return pagePreset{w, h, fmt.Sprintf("%s×%sin", trimFloat(w), trimFloat(h))}, nil
	}
	name := strings.ToLower(strings.TrimSpace(preset))
	if name == "" {
		return pagePresets["letter"], nil
	}
	p, ok := pagePresets[name]
	if !ok {
		return pagePreset{}, rejectf(`page_size: unknown preset %q (use letter, a4, legal, tabloid, a5, a3 or width_in/height_in)`, preset)
	}
	return p, nil
}

// trimFloat prints at most two decimals without trailing zeros: 8.5, 4, 3.33.
func trimFloat(v float64) string {
	return strconv.FormatFloat(math.Round(v*100)/100, 'f', -1, 64)
}

func resolveMargins(m Margins, hasHeader, hasFooter bool) (top, right, bottom, left float64, err error) {
	const side = 0.6
	top, right, bottom, left = side, side, side, side
	if hasHeader {
		top = 0.8
	}
	if hasFooter {
		bottom = 0.8
	}
	for _, f := range []struct {
		value, field string
		dst          *float64
	}{
		{m.Top, "margins.top", &top},
		{m.Right, "margins.right", &right},
		{m.Bottom, "margins.bottom", &bottom},
		{m.Left, "margins.left", &left},
	} {
		if strings.TrimSpace(f.value) == "" {
			continue
		}
		if *f.dst, err = parseInches(f.value, f.field, 0, 4); err != nil {
			return 0, 0, 0, 0, err
		}
	}
	return top, right, bottom, left, nil
}

func resolvePreviewPages(pages []int) ([]int, error) {
	if pages == nil {
		return []int{1, 2}, nil
	}
	if len(pages) > maxPreviewPages {
		return nil, rejectf("preview_pages: at most %d pages per render", maxPreviewPages)
	}
	out := make([]int, 0, len(pages))
	for _, p := range pages {
		if p < 1 || p > 500 {
			return nil, rejectf("preview_pages: each entry must be an integer between 1 and 500")
		}
		if !containsInt(out, p) {
			out = append(out, p)
		}
	}
	return out, nil
}

func containsInt(xs []int, x int) bool {
	for _, v := range xs {
		if v == x {
			return true
		}
	}
	return false
}
