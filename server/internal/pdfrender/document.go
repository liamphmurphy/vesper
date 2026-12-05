package pdfrender

import (
	"fmt"
	"regexp"
	"strings"
)

// fontOrigin is where the helper serves the bundled fonts from (its
// BundledFontSchemeHandler); nothing else on that scheme loads.
const fontOrigin = "vesper-pdf://fonts"

type bundledFont struct {
	path   string // under the fonts directory (design-worker/fonts)
	family string
	weight int
	italic bool
}

var bundledFonts = []bundledFont{
	{"designs/Inter-Regular.ttf", "Inter", 400, false},
	{"designs/Inter-Italic.ttf", "Inter", 400, true},
	{"designs/Inter-Medium.ttf", "Inter", 500, false},
	{"designs/Inter-MediumItalic.ttf", "Inter", 500, true},
	{"designs/Inter-SemiBold.ttf", "Inter", 600, false},
	{"designs/Inter-SemiBoldItalic.ttf", "Inter", 600, true},
	{"designs/Inter-Bold.ttf", "Inter", 700, false},
	{"designs/Inter-BoldItalic.ttf", "Inter", 700, true},
	{"slides/LiberationSans-Regular.ttf", "Liberation Sans", 400, false},
	{"slides/LiberationSans-Italic.ttf", "Liberation Sans", 400, true},
	{"slides/LiberationSans-Bold.ttf", "Liberation Sans", 700, false},
	{"slides/LiberationSans-BoldItalic.ttf", "Liberation Sans", 700, true},
	{"slides/LiberationSerif-Regular.ttf", "Liberation Serif", 400, false},
	{"slides/LiberationSerif-Italic.ttf", "Liberation Serif", 400, true},
	{"slides/LiberationSerif-Bold.ttf", "Liberation Serif", 700, false},
	{"slides/LiberationSerif-BoldItalic.ttf", "Liberation Serif", 700, true},
	{"slides/LiberationMono-Regular.ttf", "Liberation Mono", 400, false},
	{"slides/LiberationMono-Italic.ttf", "Liberation Mono", 400, true},
	{"slides/LiberationMono-Bold.ttf", "Liberation Mono", 700, false},
	{"slides/LiberationMono-BoldItalic.ttf", "Liberation Mono", 700, true},
}

// baseCSS declares the bundled fonts and the print reset every document,
// header and footer starts from.
func baseCSS() string {
	var b strings.Builder
	for _, f := range bundledFonts {
		style := "normal"
		if f.italic {
			style = "italic"
		}
		fmt.Fprintf(&b, "@font-face{font-family:%q;src:url(%q) format(\"truetype\");font-weight:%d;font-style:%s;font-display:block;}\n",
			f.family, fontOrigin+"/"+f.path, f.weight, style)
	}
	b.WriteString(`*,*::before,*::after{box-sizing:border-box;}
html,body{-webkit-print-color-adjust:exact;print-color-adjust:exact;}
body{font-family:"Inter","Liberation Sans",system-ui,-apple-system,sans-serif;}`)
	return b.String()
}

var (
	fullDocRe   = regexp.MustCompile(`(?i)<!doctype\s+html|<html[\s>]`)
	headOpenRe  = regexp.MustCompile(`(?i)<head([^>]*)>`)
	htmlOpenRe  = regexp.MustCompile(`(?i)<html([^>]*)>`)
	headCloseRe = regexp.MustCompile(`(?i)</head>`)
	styleEndRe  = regexp.MustCompile(`(?i)</style`)
)

// buildDocumentHTML wraps a fragment in a document, or enriches a full one,
// with the base styles first (so the document can override them) and the
// caller's css last (so it overrides the document).
func buildDocumentHTML(html, css string) string {
	baseTag := "<style data-vesper-pdf-base>\n" + baseCSS() + "\n</style>"
	userTag := ""
	if strings.TrimSpace(css) != "" {
		userTag = "\n<style data-vesper-pdf-user>\n" + styleEndRe.ReplaceAllString(css, `<\/style`) + "\n</style>"
	}
	if !fullDocRe.MatchString(html) {
		return "<!doctype html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n" + baseTag + userTag + "\n</head>\n<body>\n" + html + "\n</body>\n</html>"
	}
	out := html
	switch {
	case headOpenRe.MatchString(out):
		out = replaceFirst(headOpenRe, out, func(m []string) string { return "<head" + m[1] + ">\n" + baseTag })
	case htmlOpenRe.MatchString(out):
		out = replaceFirst(htmlOpenRe, out, func(m []string) string {
			return "<html" + m[1] + ">\n<head><meta charset=\"utf-8\">\n" + baseTag + "</head>"
		})
	default:
		out = baseTag + "\n" + out
	}
	if userTag != "" {
		if loc := headCloseRe.FindStringIndex(out); loc != nil {
			out = out[:loc[0]] + userTag + "\n" + out[loc[0]:]
		} else {
			out += userTag
		}
	}
	return out
}

// replaceFirst replaces only the first match; the rest of the document,
// including any later <head> inside text, is left alone.
func replaceFirst(re *regexp.Regexp, s string, repl func([]string) string) string {
	loc := re.FindStringSubmatchIndex(s)
	if loc == nil {
		return s
	}
	groups := make([]string, len(loc)/2)
	for i := range groups {
		if loc[2*i] >= 0 {
			groups[i] = s[loc[2*i]:loc[2*i+1]]
		}
	}
	return s[:loc[0]] + repl(groups) + s[loc[1]:]
}
