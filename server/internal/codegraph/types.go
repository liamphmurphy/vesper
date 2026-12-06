package codegraph

import (
	"path"
	"path/filepath"
	"strings"
	"unicode/utf8"
)

// SymbolKind constants describe the structural kind of a symbol.
const (
	KindPackage   = "package"
	KindFunc      = "func"
	KindMethod    = "method"
	KindStruct    = "struct"
	KindInterface = "interface"
	KindClass     = "class"
	KindEnum      = "enum"
	KindActor     = "actor"
	KindProtocol  = "protocol"
	KindExtension = "extension"
	KindType      = "type"
	KindConst     = "const"
	KindVar       = "var"
)

// Reference kind constants describe how a symbol is referenced.
const (
	RefKindCall        = "call"
	RefKindTypeRef     = "type_ref"
	RefKindConformance = "conformance"
)

// Language constants identify supported source languages.
const (
	LangGo     = "go"
	LangSwift  = "swift"
	LangTS     = "ts"
	LangJS     = "js"
	LangKotlin = "kotlin"
	LangPython = "python"
	LangRust   = "rust"
)

const (
	maxDocChars     = 240
	maxSnippetChars = 180
	maxSigChars     = 200
)

// Symbol represents a structural declaration in source code.
type Symbol struct {
	Name       string   `json:"name"`
	Kind       string   `json:"kind"`
	Container  string   `json:"container,omitempty"`
	Signature  string   `json:"signature,omitempty"`
	Doc        string   `json:"doc,omitempty"`
	File       string   `json:"file"`
	Line       int      `json:"line"`
	EndLine    int      `json:"end_line,omitempty"`
	Exported   bool     `json:"exported"`
	Language   string   `json:"language"`
	Implements []string `json:"implements,omitempty"`
	Methods    []string `json:"methods,omitempty"`
}

// Reference represents a call site, type reference, or conformance to a symbol.
type Reference struct {
	Symbol    string `json:"symbol"`
	Container string `json:"container,omitempty"`
	File      string `json:"file"`
	Line      int    `json:"line"`
	Caller    string `json:"caller,omitempty"`
	Kind      string `json:"kind"`
	Snippet   string `json:"snippet"`
}

// FileEntry holds a repository-relative path and its raw file contents.
type FileEntry struct {
	Path    string
	Content []byte
}

// ParsedFile holds the extracted symbols and references for a single file.
// ParsedFile instances are treated as immutable after parsing so they can be
// safely shared across commit-cached indexes and dirty working-tree overlays.
type ParsedFile struct {
	Path       string
	Language   string
	Package    string
	Imports    []string
	Symbols    []Symbol
	References []Reference
}

// ParseFile parses a single source file into a ParsedFile based on its extension.
// When the vesper-codegraph Rust sidecar is available it uses tree-sitter AST
// parsing (supporting Go, Swift, TypeScript/TSX, JavaScript/JSX, Kotlin,
// Python, and Rust); otherwise it falls back to the built-in pure-Go parsers.
// It never panics on malformed or partial source files.
func ParseFile(relPath string, content []byte) *ParsedFile {
	norm := normalizeRelPath(relPath)
	lang := languageForPath(norm)
	if lang == "" {
		return &ParsedFile{Path: norm}
	}
	if parsed, ok := parseFilesViaSidecar([]FileEntry{{Path: norm, Content: content}}); ok {
		if pf, exists := parsed[norm]; exists && pf != nil {
			return pf
		}
	}
	return parseFileGo(norm, lang, content)
}

func parseFileGo(norm, lang string, content []byte) *ParsedFile {
	switch lang {
	case LangGo:
		return parseGoFile(norm, content)
	case LangSwift:
		return parseSwiftFile(norm, content)
	case LangTS, LangJS:
		return parseTSFile(norm, lang, content)
	default:
		return &ParsedFile{Path: norm, Language: lang}
	}
}

func normalizeRelPath(p string) string {
	p = filepath.ToSlash(p)
	p = path.Clean(p)
	p = strings.TrimPrefix(p, "./")
	if p == "." {
		return ""
	}
	return p
}

func languageForPath(relPath string) string {
	switch strings.ToLower(path.Ext(relPath)) {
	case ".go":
		return LangGo
	case ".swift":
		return LangSwift
	case ".ts", ".tsx":
		return LangTS
	case ".js", ".jsx":
		return LangJS
	case ".kt", ".kts":
		return LangKotlin
	case ".py":
		return LangPython
	case ".rs":
		return LangRust
	default:
		return ""
	}
}

func splitLines(content []byte) []string {
	s := strings.ReplaceAll(string(content), "\r\n", "\n")
	return strings.Split(s, "\n")
}

func lineSnippet(lines []string, line1Based int) string {
	if line1Based < 1 || line1Based > len(lines) {
		return ""
	}
	return clipRunes(strings.TrimSpace(lines[line1Based-1]), maxSnippetChars)
}

func clipRunes(s string, max int) string {
	s = strings.TrimSpace(s)
	if max <= 0 || utf8.RuneCountInString(s) <= max {
		return s
	}
	var b strings.Builder
	b.Grow(max)
	n := 0
	for _, r := range s {
		if n >= max-1 {
			break
		}
		b.WriteRune(r)
		n++
	}
	b.WriteRune('…')
	return b.String()
}

func formatDocLines(rawLines []string) string {
	kept := make([]string, 0, 2)
	for _, line := range rawLines {
		trimmed := strings.TrimSpace(line)
		if trimmed == "" {
			if len(kept) > 0 {
				break
			}
			continue
		}
		kept = append(kept, trimmed)
		if len(kept) == 2 {
			break
		}
	}
	if len(kept) == 0 {
		return ""
	}
	return clipRunes(strings.Join(kept, " "), maxDocChars)
}

func collapseSpaces(s string) string {
	return strings.Join(strings.Fields(s), " ")
}
