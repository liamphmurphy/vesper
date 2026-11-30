package codegraph

import (
	"strings"
	"unicode"
)

var swiftModifiers = map[string]bool{
	"public": true, "open": true, "internal": true, "fileprivate": true,
	"private": true, "final": true, "indirect": true, "nonisolated": true,
	"static": true, "override": true, "mutating": true, "nonmutating": true,
	"convenience": true, "required": true, "weak": true, "unowned": true,
	"lazy": true, "distributed": true, "consuming": true, "borrowing": true,
	"package": true, "optional": true, "dynamic": true, "infix": true,
	"prefix": true, "postfix": true,
}

var swiftCallSkip = map[string]bool{
	"if": true, "guard": true, "switch": true, "for": true, "while": true,
	"repeat": true, "return": true, "catch": true, "throw": true, "throws": true,
	"rethrows": true, "try": true, "as": true, "is": true, "in": true,
	"where": true, "case": true, "default": true, "defer": true, "do": true,
	"else": true, "init": true, "deinit": true, "func": true, "class": true,
	"struct": true, "enum": true, "actor": true, "protocol": true, "extension": true,
	"typealias": true, "import": true, "let": true, "var": true, "mutating": true,
	"override": true, "private": true, "fileprivate": true, "internal": true,
	"public": true, "open": true, "static": true, "final": true, "weak": true,
	"unowned": true, "lazy": true, "super": true, "self": true, "Self": true,
	"nil": true, "true": true, "false": true, "print": true, "debugPrint": true,
	"assert": true, "precondition": true, "fatalError": true, "type": true,
	"available": true, "selector": true, "keyPath": true, "sizeof": true,
	"associatedtype": true, "subscript": true, "get": true, "set": true,
	"willSet": true, "didSet": true, "async": true, "await": true,
}

type braceScope struct {
	name      string
	kind      string
	isType    bool
	openDepth int
	symbolIdx int
}

type pendingBraceScope struct {
	name      string
	kind      string
	isType    bool
	baseDepth int
	symbolIdx int
}

func parseSwiftFile(relPath string, content []byte) (pf *ParsedFile) {
	pf = &ParsedFile{
		Path:     relPath,
		Language: LangSwift,
	}
	defer func() {
		_ = recover()
	}()

	rawLines := splitLines(content)
	cleanedLines, docByLine := stripSwiftCommentsAndStrings(rawLines)
	pf.Imports = extractSwiftImports(cleanedLines)

	var stack []braceScope
	var pending *pendingBraceScope
	braceDepth := 0
	seenRefs := make(map[refKey]struct{})

	currentType := func() *braceScope {
		for i := len(stack) - 1; i >= 0; i-- {
			if stack[i].isType {
				return &stack[i]
			}
		}
		return nil
	}

	currentCaller := func() string {
		var fnName, typeName string
		for i := len(stack) - 1; i >= 0; i-- {
			if !stack[i].isType && fnName == "" {
				fnName = stack[i].name
			}
			if stack[i].isType && typeName == "" {
				typeName = stack[i].name
			}
		}
		if fnName != "" && typeName != "" {
			return typeName + "." + fnName
		}
		if fnName != "" {
			return fnName
		}
		return typeName
	}

	addRef := func(sym, container string, line int, caller, kind string) {
		if sym == "" || swiftCallSkip[sym] {
			return
		}
		k := refKey{symbol: sym, container: container, line: line, kind: kind, caller: caller}
		if _, exists := seenRefs[k]; exists {
			return
		}
		seenRefs[k] = struct{}{}
		pf.References = append(pf.References, Reference{
			Symbol:    sym,
			Container: container,
			File:      relPath,
			Line:      line,
			Caller:    caller,
			Kind:      kind,
			Snippet:   lineSnippet(rawLines, line),
		})
	}

	for idx, cleaned := range cleanedLines {
		lineNo := idx + 1
		trimmed := strings.TrimSpace(cleaned)
		if trimmed == "" {
			continue
		}

		// Only scan for declarations when not inside a function body (or at top-level/type-level).
		// Nested types/funcs inside functions are uncommon and noisy, though top-level and type-level are always captured.
		declNameOnLine := ""
		inFuncBody := false
		for i := len(stack) - 1; i >= 0; i-- {
			if !stack[i].isType {
				inFuncBody = true
				break
			}
		}

		if !inFuncBody {
			if decl, ok := parseSwiftDeclLine(trimmed); ok {
				pending = nil
				ct := currentType()
				sym := Symbol{
					Name:      decl.name,
					Kind:      decl.kind,
					Signature: clipRunes(collapseSpaces(strings.TrimSpace(strings.SplitN(rawLines[idx], "{", 2)[0])), maxSigChars),
					Doc:       docByLine[lineNo],
					File:      relPath,
					Line:      lineNo,
					Exported:  !decl.isPrivate,
					Language:  LangSwift,
				}
				if decl.isType {
					if ct != nil && decl.kind != KindExtension {
						sym.Container = ct.name
					}
					sym.Implements = decl.implements
					for _, proto := range decl.implements {
						addRef(proto, "", lineNo, decl.name, RefKindConformance)
					}
				} else if decl.kind == KindFunc {
					if ct != nil {
						sym.Kind = KindMethod
						sym.Container = ct.name
						if ct.kind == KindProtocol && ct.symbolIdx >= 0 && ct.symbolIdx < len(pf.Symbols) {
							pf.Symbols[ct.symbolIdx].Methods = append(pf.Symbols[ct.symbolIdx].Methods, decl.name)
						}
					}
				} else if decl.kind == KindMethod {
					if ct != nil {
						sym.Container = ct.name
					}
				} else if decl.kind == KindType && ct != nil {
					sym.Container = ct.name
				}

				symIdx := len(pf.Symbols)
				pf.Symbols = append(pf.Symbols, sym)
				declNameOnLine = decl.name

				if decl.opensBlock {
					pending = &pendingBraceScope{
						name:      decl.name,
						kind:      sym.Kind,
						isType:    decl.isType,
						baseDepth: braceDepth,
						symbolIdx: symIdx,
					}
				}
			}
		}

		// Extract call expressions on this line before updating brace stack if we're in a caller scope.
		caller := currentCaller()
		if caller != "" {
			extractCallsFromLine(cleaned, lineNo, caller, declNameOnLine, swiftCallSkip, addRef)
		}

		// Update brace depth and push/pop scopes.
		for i := 0; i < len(cleaned); i++ {
			switch cleaned[i] {
			case '{':
				braceDepth++
				if pending != nil && braceDepth == pending.baseDepth+1 {
					stack = append(stack, braceScope{
						name:      pending.name,
						kind:      pending.kind,
						isType:    pending.isType,
						openDepth: braceDepth,
						symbolIdx: pending.symbolIdx,
					})
					pending = nil
				}
			case '}':
				for len(stack) > 0 && stack[len(stack)-1].openDepth == braceDepth {
					top := stack[len(stack)-1]
					stack = stack[:len(stack)-1]
					if top.symbolIdx >= 0 && top.symbolIdx < len(pf.Symbols) {
						pf.Symbols[top.symbolIdx].EndLine = lineNo
					}
				}
				if braceDepth > 0 {
					braceDepth--
				}
				if pending != nil && braceDepth < pending.baseDepth {
					pending = nil
				}
			}
		}
	}

	return pf
}

type swiftDecl struct {
	name       string
	kind       string
	isType     bool
	isPrivate  bool
	opensBlock bool
	implements []string
}

func parseSwiftDeclLine(trimmed string) (swiftDecl, bool) {
	rest, isPrivate := stripSwiftModifiersAndAttrs(trimmed)
	if rest == "" {
		return swiftDecl{}, false
	}

	kw, after := splitFirstIdent(rest)
	switch kw {
	case "class", "struct", "enum", "actor", "protocol", "extension":
		// Note: "class func" or "class var" is a class-scoped member modifier, not a class declaration.
		if kw == "class" {
			nextKw, _ := splitFirstIdent(strings.TrimSpace(after))
			if nextKw == "func" || nextKw == "var" || nextKw == "let" || nextKw == "subscript" {
				return parseSwiftDeclLine(strings.TrimSpace(after))
			}
		}
		after = strings.TrimSpace(after)
		name, rem := readSwiftTypeName(after)
		if name == "" {
			return swiftDecl{}, false
		}
		impls := parseSwiftConformanceClause(rem)
		return swiftDecl{
			name:       name,
			kind:       kw,
			isType:     true,
			isPrivate:  isPrivate,
			opensBlock: true,
			implements: impls,
		}, true

	case "func":
		after = strings.TrimSpace(after)
		name := readSwiftFuncName(after)
		if name == "" {
			return swiftDecl{}, false
		}
		return swiftDecl{
			name:       name,
			kind:       KindFunc,
			isType:     false,
			isPrivate:  isPrivate,
			opensBlock: true,
		}, true

	case "init":
		afterTrim := strings.TrimSpace(after)
		if strings.HasPrefix(afterTrim, "(") || strings.HasPrefix(afterTrim, "?") || strings.HasPrefix(afterTrim, "!") || strings.HasPrefix(afterTrim, "<") {
			return swiftDecl{
				name:       "init",
				kind:       KindMethod,
				isType:     false,
				isPrivate:  isPrivate,
				opensBlock: true,
			}, true
		}
		return swiftDecl{}, false

	case "typealias":
		name, _ := splitFirstIdent(strings.TrimSpace(after))
		if name == "" {
			return swiftDecl{}, false
		}
		return swiftDecl{
			name:       name,
			kind:       KindType,
			isType:     false,
			isPrivate:  isPrivate,
			opensBlock: false,
		}, true
	}

	return swiftDecl{}, false
}

func stripSwiftModifiersAndAttrs(s string) (string, bool) {
	isPrivate := false
	for {
		s = strings.TrimSpace(s)
		if s == "" {
			return "", isPrivate
		}
		if s[0] == '@' {
			// Skip attribute like @MainActor or @available(macOS 14, *)
			i := 1
			for i < len(s) && (isIdentPart(rune(s[i])) || s[i] == '.') {
				i++
			}
			if i < len(s) && s[i] == '(' {
				depth := 0
				for i < len(s) {
					if s[i] == '(' {
						depth++
					} else if s[i] == ')' {
						depth--
						if depth == 0 {
							i++
							break
						}
					}
					i++
				}
			}
			s = s[i:]
			continue
		}

		word, rest := splitFirstIdent(s)
		if word == "" {
			return s, isPrivate
		}
		if word == "private" || word == "fileprivate" {
			isPrivate = true
			// Handle private(set)
			restTrim := strings.TrimSpace(rest)
			if strings.HasPrefix(restTrim, "(") {
				if end := strings.IndexByte(restTrim, ')'); end >= 0 {
					rest = restTrim[end+1:]
				}
			}
			s = rest
			continue
		}
		if swiftModifiers[word] {
			restTrim := strings.TrimSpace(rest)
			if strings.HasPrefix(restTrim, "(") && (word == "unowned" || word == "internal" || word == "public" || word == "open" || word == "package") {
				if end := strings.IndexByte(restTrim, ')'); end >= 0 {
					rest = restTrim[end+1:]
				}
			}
			s = rest
			continue
		}
		return s, isPrivate
	}
}

func readSwiftTypeName(s string) (string, string) {
	i := 0
	for i < len(s) && (isIdentPart(rune(s[i])) || s[i] == '.') {
		i++
	}
	name := strings.Trim(s[:i], ".")
	rem := s[i:]
	// Skip generic parameter list <...>
	remTrim := strings.TrimSpace(rem)
	if strings.HasPrefix(remTrim, "<") {
		depth := 0
		j := 0
		for j < len(remTrim) {
			if remTrim[j] == '<' {
				depth++
			} else if remTrim[j] == '>' {
				depth--
				if depth == 0 {
					j++
					break
				}
			}
			j++
		}
		rem = remTrim[j:]
	}
	return name, rem
}

func readSwiftFuncName(s string) string {
	s = strings.TrimSpace(s)
	if strings.HasPrefix(s, "`") {
		if end := strings.IndexByte(s[1:], '`'); end >= 0 {
			return s[1 : 1+end]
		}
	}
	name, _ := splitFirstIdent(s)
	return name
}

func parseSwiftConformanceClause(rem string) []string {
	rem = strings.TrimSpace(rem)
	if !strings.HasPrefix(rem, ":") {
		return nil
	}
	rem = rem[1:]
	// Truncate at '{' or 'where'
	if idx := strings.IndexByte(rem, '{'); idx >= 0 {
		rem = rem[:idx]
	}
	if idx := indexKeyword(rem, "where"); idx >= 0 {
		rem = rem[:idx]
	}

	parts := splitTopLevelComma(rem)
	var out []string
	for _, p := range parts {
		p = strings.TrimSpace(p)
		if p == "" {
			continue
		}
		// Strip leading keywords like "any ", "some ", "@Sendable "
		for {
			if strings.HasPrefix(p, "@") {
				if sp := strings.IndexAny(p, " \t"); sp >= 0 {
					p = strings.TrimSpace(p[sp:])
					continue
				}
			}
			if strings.HasPrefix(p, "any ") {
				p = strings.TrimSpace(p[4:])
				continue
			}
			if strings.HasPrefix(p, "some ") {
				p = strings.TrimSpace(p[5:])
				continue
			}
			break
		}
		// Strip generic args <...>
		if lt := strings.IndexByte(p, '<'); lt >= 0 {
			p = strings.TrimSpace(p[:lt])
		}
		// Take last component if module-qualified? Wait: keep simple type name (after last '.' if qualified like SwiftUI.View -> View)
		if dot := strings.LastIndexByte(p, '.'); dot >= 0 {
			p = p[dot+1:]
		}
		p = strings.TrimSpace(p)
		if isValidIdent(p) {
			out = append(out, p)
		}
	}
	return out
}

// stripSwiftCommentsAndStrings removes comments and string contents while keeping
// line counts and brace structure intact. It also returns doc comments keyed by
// the 1-based line number of the declaration immediately following them.
func stripSwiftCommentsAndStrings(rawLines []string) ([]string, map[int]string) {
	cleaned := make([]string, len(rawLines))
	docByLine := make(map[int]string)

	blockDepth := 0
	inMultilineStr := false
	var pendingDoc []string

	for lineIdx, line := range rawLines {
		lineNo := lineIdx + 1
		var out strings.Builder
		out.Grow(len(line))

		trimmed := strings.TrimSpace(line)
		if blockDepth == 0 && !inMultilineStr && strings.HasPrefix(trimmed, "///") {
			pendingDoc = append(pendingDoc, strings.TrimSpace(strings.TrimPrefix(trimmed, "///")))
			cleaned[lineIdx] = ""
			continue
		}

		i := 0
		inStr := false
		for i < len(line) {
			if inMultilineStr {
				if i+2 < len(line) && line[i] == '"' && line[i+1] == '"' && line[i+2] == '"' {
					inMultilineStr = false
					i += 3
					continue
				}
				i++
				continue
			}
			if blockDepth > 0 {
				if i+1 < len(line) && line[i] == '/' && line[i+1] == '*' {
					blockDepth++
					i += 2
					continue
				}
				if i+1 < len(line) && line[i] == '*' && line[i+1] == '/' {
					blockDepth--
					i += 2
					continue
				}
				i++
				continue
			}
			if inStr {
				if line[i] == '\\' && i+1 < len(line) {
					i += 2
					continue
				}
				if line[i] == '"' {
					inStr = false
				}
				i++
				continue
			}

			if i+1 < len(line) && line[i] == '/' && line[i+1] == '/' {
				break
			}
			if i+1 < len(line) && line[i] == '/' && line[i+1] == '*' {
				blockDepth++
				i += 2
				continue
			}
			if i+2 < len(line) && line[i] == '"' && line[i+1] == '"' && line[i+2] == '"' {
				inMultilineStr = true
				out.WriteByte(' ')
				i += 3
				continue
			}
			if line[i] == '"' {
				inStr = true
				out.WriteByte(' ')
				i++
				continue
			}

			out.WriteByte(line[i])
			i++
		}

		res := out.String()
		cleaned[lineIdx] = res
		resTrim := strings.TrimSpace(res)
		if resTrim != "" {
			if len(pendingDoc) > 0 {
				docByLine[lineNo] = formatDocLines(pendingDoc)
				pendingDoc = nil
			}
		} else if trimmed == "" {
			pendingDoc = nil
		}
	}

	return cleaned, docByLine
}

func extractCallsFromLine(
	cleaned string,
	lineNo int,
	caller string,
	skipDeclName string,
	skipKeywords map[string]bool,
	addRef func(sym, container string, line int, caller, kind string),
) {
	n := len(cleaned)
	for i := 0; i < n; i++ {
		if cleaned[i] != '(' {
			continue
		}
		// Walk backwards past spaces to find identifier before '('
		j := i - 1
		for j >= 0 && (cleaned[j] == ' ' || cleaned[j] == '\t') {
			j--
		}
		if j < 0 || !isIdentPart(rune(cleaned[j])) {
			continue
		}
		end := j + 1
		for j >= 0 && isIdentPart(rune(cleaned[j])) {
			j--
		}
		start := j + 1
		name := cleaned[start:end]
		if !isValidIdent(name) || skipKeywords[name] {
			continue
		}
		if skipDeclName != "" && name == skipDeclName {
			continue
		}

		// Check if preceded by '.' to extract qualifier/container
		container := ""
		k := start - 1
		for k >= 0 && (cleaned[k] == ' ' || cleaned[k] == '\t') {
			k--
		}
		if k >= 0 && cleaned[k] == '.' {
			k--
			for k >= 0 && (cleaned[k] == ' ' || cleaned[k] == '\t') {
				k--
			}
			if k >= 0 && isIdentPart(rune(cleaned[k])) {
				qEnd := k + 1
				for k >= 0 && isIdentPart(rune(cleaned[k])) {
					k--
				}
				qual := cleaned[k+1 : qEnd]
				if isValidIdent(qual) && qual != "self" && qual != "this" && qual != "super" {
					container = qual
				}
			}
		}

		addRef(name, container, lineNo, caller, RefKindCall)
	}
}

func splitFirstIdent(s string) (string, string) {
	if s == "" {
		return "", ""
	}
	r0 := rune(s[0])
	if !isIdentStart(r0) {
		return "", s
	}
	i := 1
	for i < len(s) && isIdentPart(rune(s[i])) {
		i++
	}
	return s[:i], s[i:]
}

func isIdentStart(r rune) bool {
	return r == '_' || r == '$' || unicode.IsLetter(r)
}

func isIdentPart(r rune) bool {
	return r == '_' || r == '$' || unicode.IsLetter(r) || unicode.IsDigit(r)
}

func isValidIdent(s string) bool {
	if s == "" {
		return false
	}
	for i, r := range s {
		if i == 0 {
			if !isIdentStart(r) {
				return false
			}
		} else if !isIdentPart(r) {
			return false
		}
	}
	return true
}

func splitTopLevelComma(s string) []string {
	var parts []string
	angle, paren, bracket := 0, 0, 0
	start := 0
	for i := 0; i < len(s); i++ {
		switch s[i] {
		case '<':
			angle++
		case '>':
			if angle > 0 {
				angle--
			}
		case '(':
			paren++
		case ')':
			if paren > 0 {
				paren--
			}
		case '[':
			bracket++
		case ']':
			if bracket > 0 {
				bracket--
			}
		case ',':
			if angle == 0 && paren == 0 && bracket == 0 {
				parts = append(parts, s[start:i])
				start = i + 1
			}
		}
	}
	parts = append(parts, s[start:])
	return parts
}

func indexKeyword(s, kw string) int {
	for i := 0; i+len(kw) <= len(s); i++ {
		if s[i:i+len(kw)] != kw {
			continue
		}
		leftOK := i == 0 || !isIdentPart(rune(s[i-1]))
		rightOK := i+len(kw) == len(s) || !isIdentPart(rune(s[i+len(kw)]))
		if leftOK && rightOK {
			return i
		}
	}
	return -1
}

var swiftImportKinds = map[string]bool{
	"typealias": true,
	"struct":    true,
	"class":     true,
	"enum":      true,
	"protocol":  true,
	"let":       true,
	"var":       true,
	"func":      true,
}

// extractSwiftImports extracts top-level Swift module imports such as
// `import Foundation`, `@testable import Vesper`, or `public import struct Foo.Bar`.
func extractSwiftImports(cleanedLines []string) []string {
	var imports []string
	seen := make(map[string]struct{})
	for _, cleaned := range cleanedLines {
		trimmed := strings.TrimSpace(cleaned)
		if trimmed == "" {
			continue
		}
		rest, _ := stripSwiftModifiersAndAttrs(trimmed)
		if rest == "" {
			continue
		}
		kw, after := splitFirstIdent(rest)
		if kw != "import" {
			continue
		}
		after = strings.TrimSpace(after)
		mod, rem := splitFirstIdent(after)
		if swiftImportKinds[mod] {
			mod, _ = splitFirstIdent(strings.TrimSpace(rem))
		}
		if mod == "" {
			continue
		}
		if _, ok := seen[mod]; !ok {
			seen[mod] = struct{}{}
			imports = append(imports, mod)
		}
	}
	return imports
}
