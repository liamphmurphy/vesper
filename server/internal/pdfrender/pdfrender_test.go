package pdfrender

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"math"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func ptr[T any](v T) *T { return &v }

func near(a, b float64) bool { return math.Abs(a-b) < 1e-6 }

func TestParseInchesConvertsUnitsAndRejectsOutOfRange(t *testing.T) {
	t.Parallel()
	for in, want := range map[string]float64{"0.6in": 0.6, "1": 1, "25.4mm": 1, "2.54cm": 1, "72pt": 1, "96px": 1, " 0.5 IN ": 0.5} {
		got, err := parseInches(in, "m", 0, 4)
		if err != nil || !near(got, want) {
			t.Errorf("parseInches(%q) = %v, %v; want %v", in, got, err, want)
		}
	}
	for _, in := range []string{"5in", "-1in", "1em", "abc", ""} {
		var rej *RejectedError
		if _, err := parseInches(in, "margins.top", 0, 4); !errors.As(err, &rej) || !strings.HasPrefix(rej.Message, "margins.top") {
			t.Errorf("parseInches(%q) = %v; want a RejectedError naming the field", in, err)
		}
	}
}

func TestPrepareResolvesPageSizeOrientationAndMargins(t *testing.T) {
	t.Parallel()
	w, label, err := prepare(Request{HTML: "<p>x</p>"})
	if err != nil || label != "Letter" || w.PaperWidth != 612 || w.PaperHeight != 792 || !near(w.MarginTop, 43.2) || !w.PrintBackground {
		t.Fatalf("defaults: %+v %q %v", w, label, err)
	}
	if len(w.PreviewPages) != 2 || w.PreviewPages[0] != 1 || w.PreviewPages[1] != 2 {
		t.Fatalf("default previews = %v", w.PreviewPages)
	}

	w, label, err = prepare(Request{HTML: "x", PageSize: "A4", Orientation: "landscape", Margins: Margins{Top: "15mm"},
		HeaderHTML: "<b>h</b>", FooterHTML: "  ", PrintBackground: ptr(false), PreviewPages: []int{}})
	if err != nil || label != "A4 landscape" || !near(w.PaperWidth, 11.69*72) || !near(w.PaperHeight, 8.27*72) {
		t.Fatalf("a4 landscape: %+v %q %v", w, label, err)
	}
	// An explicit top margin wins over the header default; a blank footer doesn't count.
	if !near(w.MarginTop, 15/25.4*72) || !near(w.MarginBottom, 43.2) || w.HeaderHTML != "<b>h</b>" || w.FooterHTML != "" {
		t.Fatalf("margins/templates: %+v", w)
	}
	if w.PrintBackground || w.PreviewPages == nil || len(w.PreviewPages) != 0 {
		t.Fatalf("[] previews must mean none and print_background false must stick: %+v", w)
	}

	w, _, _ = prepare(Request{HTML: "x", FooterHTML: "<span class=\"pageNumber\"></span>"})
	if !near(w.MarginBottom, 0.8*72) || !near(w.MarginTop, 43.2) {
		t.Fatalf("footer default margin: %+v", w)
	}

	_, label, err = prepare(Request{HTML: "x", WidthIn: ptr(4.0), HeightIn: ptr(6.333)})
	if err != nil || label != "4×6.33in" {
		t.Fatalf("custom size label = %q, %v", label, err)
	}
	_, _, err = prepare(Request{HTML: "x", PreviewPages: []int{2, 2, 1}})
	if err != nil {
		t.Fatalf("duplicate previews: %v", err)
	}
}

func TestPrepareRejectsBadInput(t *testing.T) {
	t.Parallel()
	for name, in := range map[string]Request{
		"empty html":     {HTML: "  "},
		"preset":         {HTML: "x", PageSize: "b5"},
		"orientation":    {HTML: "x", Orientation: "sideways"},
		"tiny page":      {HTML: "x", WidthIn: ptr(1.0), HeightIn: ptr(5.0)},
		"half custom":    {HTML: "x", WidthIn: ptr(5.0)},
		"huge margin":    {HTML: "x", Margins: Margins{Left: "5in"}},
		"no room":        {HTML: "x", WidthIn: ptr(2.0), HeightIn: ptr(5.0), Margins: Margins{Left: "1in", Right: "1in"}},
		"many previews":  {HTML: "x", PreviewPages: []int{1, 2, 3, 4, 5}},
		"preview zero":   {HTML: "x", PreviewPages: []int{0}},
		"huge css":       {HTML: "x", CSS: strings.Repeat("a", maxCSSBytes+1)},
		"huge header":    {HTML: "x", HeaderHTML: strings.Repeat("a", maxTemplateBytes+1)},
		"unparsable mgn": {HTML: "x", Margins: Margins{Top: "wide"}},
	} {
		var rej *RejectedError
		if _, _, err := prepare(in); !errors.As(err, &rej) {
			t.Errorf("%s: got %v, want a RejectedError", name, err)
		}
	}
}

func TestBuildDocumentHTMLWrapsFragmentsAndKeepsFullDocuments(t *testing.T) {
	t.Parallel()
	frag := buildDocumentHTML("<h1>Hi</h1>", "h1{color:red}</style><script>")
	if !strings.HasPrefix(frag, "<!doctype html>") || !strings.Contains(frag, "<body>\n<h1>Hi</h1>") {
		t.Fatalf("fragment not wrapped: %s", frag)
	}
	if strings.Index(frag, "data-vesper-pdf-base") > strings.Index(frag, "data-vesper-pdf-user") {
		t.Fatal("user css must come after the base styles")
	}
	if strings.Contains(frag, "red}</style><script>") || !strings.Contains(frag, `red}<\/style><script>`) {
		t.Fatalf("user css can close its <style>: %s", frag)
	}
	if !strings.Contains(frag, `src:url("vesper-pdf://fonts/designs/Inter-Regular.ttf")`) {
		t.Fatal("bundled fonts missing")
	}

	full := buildDocumentHTML(`<!DOCTYPE html><html lang="en"><head><title>T</title><style>p{}</style></head><body>b</body></html>`, "p{margin:0}")
	head := strings.Index(full, `<head>`)
	base := strings.Index(full, "data-vesper-pdf-base")
	doc := strings.Index(full, "<style>p{}")
	user := strings.Index(full, "data-vesper-pdf-user")
	if !(head < base && base < doc && doc < user && user < strings.Index(full, "</head>")) {
		t.Fatalf("full document order wrong: %s", full)
	}

	noHead := buildDocumentHTML(`<html><body>b</body></html>`, "")
	if !strings.Contains(noHead, "<html>\n<head><meta charset=\"utf-8\">") || strings.Contains(noHead, "data-vesper-pdf-user") {
		t.Fatalf("headless document: %s", noHead)
	}
}

// stubHelper writes a shell script standing in for vesper-pdf.
func stubHelper(t *testing.T, script string) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "vesper-pdf")
	if err := os.WriteFile(path, []byte("#!/bin/sh\n"+script), 0o755); err != nil {
		t.Fatal(err)
	}
	return path
}

func TestNativeRunsHelperAndReadsItsOutput(t *testing.T) {
	t.Parallel()
	reqCopy := filepath.Join(t.TempDir(), "req.json")
	bin := stubHelper(t, `
cat > `+reqCopy+`
out=$(sed -n 's/.*"out_dir":"\([^"]*\)".*/\1/p' `+reqCopy+`)
printf '%%PDF-1.7 fake' > "$out/document.pdf"
printf 'png1' > "$out/page-1.png"
echo "some WebKit log line" >&2
echo '{"pages":3,"pdf":"document.pdf","previews":[{"page":1,"width":900,"height":1165,"file":"page-1.png"}]}'
`)
	fonts := t.TempDir()
	if err := os.MkdirAll(filepath.Join(fonts, "designs"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(fonts, "designs", "Inter-Regular.ttf"), []byte("ttf"), 0o644); err != nil {
		t.Fatal(err)
	}
	n := &Native{BinPath: bin, FontsDir: fonts}
	res, err := n.RenderPDF(context.Background(), Request{HTML: "<p>hi</p>", PageSize: "a4", Title: "Q4"})
	if err != nil {
		t.Fatal(err)
	}
	if string(res.PDF) != "%PDF-1.7 fake" || res.Pages != 3 || res.PageSize != "A4" || len(res.Previews) != 1 || string(res.Previews[0].PNG) != "png1" || res.Previews[0].Width != 900 {
		t.Fatalf("result = %+v", res)
	}
	var sent wireRequest
	raw, _ := os.ReadFile(reqCopy)
	if err := json.Unmarshal(raw, &sent); err != nil {
		t.Fatal(err)
	}
	if sent.FontsDir != fonts || sent.Title != "Q4" || !near(sent.PaperWidth, 8.27*72) || !strings.Contains(sent.HTML, "<p>hi</p>") || sent.BaseCSS == "" {
		t.Fatalf("helper got %+v", sent)
	}
	if _, err := os.Stat(sent.OutDir); !os.IsNotExist(err) {
		t.Fatalf("out dir %s left behind (%v)", sent.OutDir, err)
	}
}

func TestNativeMapsHelperFailures(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	req := Request{HTML: "<p>x</p>"}

	rejected := &Native{BinPath: stubHelper(t, `cat >/dev/null; echo "WebKit noise" >&2; echo "vesper-pdf: header_html or footer_html is too tall for its margin" >&2; exit 2`)}
	var rej *RejectedError
	if _, err := rejected.RenderPDF(ctx, req); !errors.As(err, &rej) || rej.Message != "header_html or footer_html is too tall for its margin" {
		t.Fatalf("exit 2 = %v", err)
	}

	broken := &Native{BinPath: stubHelper(t, `cat >/dev/null; echo "vesper-pdf: WebKit didn't produce a PDF" >&2; exit 1`)}
	if _, err := broken.RenderPDF(ctx, req); !errors.Is(err, ErrUnavailable) || !strings.Contains(err.Error(), "WebKit didn't produce a PDF") {
		t.Fatalf("exit 1 = %v", err)
	}

	escaping := &Native{BinPath: stubHelper(t, `cat >/dev/null; echo '{"pages":1,"pdf":"../../etc/passwd","previews":[]}'`)}
	if _, err := escaping.RenderPDF(ctx, req); !errors.Is(err, ErrUnavailable) {
		t.Fatalf("path outside out_dir = %v", err)
	}

	slow := &Native{BinPath: stubHelper(t, `cat >/dev/null; exec sleep 10`), Timeout: 200 * time.Millisecond}
	start := time.Now()
	if _, err := slow.RenderPDF(ctx, req); !errors.As(err, &rej) || !strings.Contains(rej.Message, "timed out") || time.Since(start) > 5*time.Second {
		t.Fatalf("timeout = %v after %s", err, time.Since(start))
	}

	missing := &Native{BinPath: filepath.Join(t.TempDir(), "nope")}
	if missing.Available() {
		t.Fatal("a missing helper is available")
	}
	if _, err := missing.RenderPDF(ctx, req); !errors.Is(err, ErrUnavailable) {
		t.Fatalf("missing helper = %v", err)
	}

	// Validation runs before the helper: a bad request never reaches it.
	if _, err := missing.RenderPDF(ctx, Request{HTML: ""}); !errors.As(err, &rej) {
		t.Fatalf("empty html with no helper = %v", err)
	}
}

func TestTailBufferKeepsTheEnd(t *testing.T) {
	t.Parallel()
	var b bytes.Buffer
	tb := &tailBuffer{buf: &b, max: 64}
	for i := 0; i < 100; i++ {
		_, _ = tb.Write([]byte("noise noise noise\n"))
	}
	_, _ = tb.Write([]byte("vesper-pdf: the real error\n"))
	if b.Len() > 3*64 || !strings.Contains(b.String(), "vesper-pdf: the real error") || helperMessage(b.String()) != "the real error" {
		t.Fatalf("tail = %q (%d bytes)", b.String(), b.Len())
	}
}
