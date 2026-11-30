package codegraph

import (
	"regexp"
	"strings"
)

var (
	tsImportFromRe    = regexp.MustCompile(`\bfrom\s+['"]([^'"]+)['"]`)
	tsSideEffectImpRe = regexp.MustCompile(`(?:^|;)\s*import\s+['"]([^'"]+)['"]`)
	tsRequireRe       = regexp.MustCompile(`\b(?:require|import)\s*\(\s*['"]([^'"]+)['"]\s*\)`)
)

var tsCallSkip = map[string]bool{
	"if": true, "else": true, "for": true, "while": true, "do": true,
	"switch": true, "case": true, "default": true, "catch": true, "try": true,
	"finally": true, "return": true, "throw": true, "new": true, "typeof": true,
	"instanceof": true, "void": true, "delete": true, "in": true, "of": true,
	"await": true, "yield": true, "import": true, "export": true, "from": true,
	"function": true, "class": true, "interface": true, "type": true, "enum": true,
	"const": true, "let": true, "var": true, "super": true, "this": true,
	"true": true, "false": true, "null": true, "undefined": true, "as": true,
	"extends": true, "implements": true, "async": true, "static": true,
	"public": true, "private": true, "protected": true, "readonly": true,
	"abstract": true, "override": true, "get": true, "set": true,
	"constructor": true, "require": true, "console": true, "log": true,
}

var tsMemberModifiers = map[string]bool{
	"public": true, "private": true, "protected": true, "static": true,
	"readonly": true, "async": true, "override": true, "abstract": true,
	"declare": true, "get": true, "set": true,
}

func parseTSFile(relPath, lang string, content []byte) (pf *ParsedFile) {
	pf = &ParsedFile{
		Path:     relPath,
		Language: lang,
	}
	defer func() {
		_ = recover()
	}()

	rawLines := splitLines(content)
	pf.Imports = extractTSImports(rawLines)
	cleanedLines, docByLine := stripTSCommentsAndStrings(rawLines)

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
		if sym == "" || tsCallSkip[sym] {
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

		declNameOnLine := ""
		inFuncBody := false
		for i := len(stack) - 1; i >= 0; i-- {
			if !stack[i].isType {
				inFuncBody = true
				break
			}
		}

		if !inFuncBody {
			ct := currentType()
			if ct == nil {
				if decl, ok := parseTSTopLevelDecl(trimmed); ok {
					pending = nil
					sig := clipRunes(collapseSpaces(strings.TrimSpace(strings.SplitN(rawLines[idx], "{", 2)[0])), maxSigChars)
					sym := Symbol{
						Name:       decl.name,
						Kind:       decl.kind,
						Signature:  sig,
						Doc:        docByLine[lineNo],
						File:       relPath,
						Line:       lineNo,
						Exported:   decl.exported,
						Language:   lang,
						Implements: decl.implements,
					}
					for _, impl := range decl.implements {
						addRef(impl, "", lineNo, decl.name, RefKindConformance)
					}
					symIdx := len(pf.Symbols)
					pf.Symbols = append(pf.Symbols, sym)
					declNameOnLine = decl.name
					if decl.opensBlock {
						pending = &pendingBraceScope{
							name:      decl.name,
							kind:      decl.kind,
							isType:    decl.isType,
							baseDepth: braceDepth,
							symbolIdx: symIdx,
						}
					}
				}
			} else if braceDepth == ct.openDepth {
				switch ct.kind {
				case KindClass:
					if decl, ok := parseTSClassMethod(trimmed); ok {
						pending = nil
						sig := clipRunes(collapseSpaces(strings.TrimSpace(strings.SplitN(rawLines[idx], "{", 2)[0])), maxSigChars)
						sym := Symbol{
							Name:      decl.name,
							Kind:      KindMethod,
							Container: ct.name,
							Signature: sig,
							Doc:       docByLine[lineNo],
							File:      relPath,
							Line:      lineNo,
							Exported:  decl.exported,
							Language:  lang,
						}
						symIdx := len(pf.Symbols)
						pf.Symbols = append(pf.Symbols, sym)
						declNameOnLine = decl.name
						if decl.opensBlock {
							pending = &pendingBraceScope{
								name:      decl.name,
								kind:      KindMethod,
								isType:    false,
								baseDepth: braceDepth,
								symbolIdx: symIdx,
							}
						}
					}
				case KindInterface:
					if mName := parseTSInterfaceMethodName(trimmed); mName != "" {
						if ct.symbolIdx >= 0 && ct.symbolIdx < len(pf.Symbols) {
							pf.Symbols[ct.symbolIdx].Methods = append(pf.Symbols[ct.symbolIdx].Methods, mName)
						}
					}
				}
			}
		}

		caller := currentCaller()
		if caller != "" {
			extractCallsFromLine(cleaned, lineNo, caller, declNameOnLine, tsCallSkip, addRef)
		}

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

type tsDecl struct {
	name       string
	kind       string
	isType     bool
	exported   bool
	opensBlock bool
	implements []string
}

func parseTSTopLevelDecl(trimmed string) (tsDecl, bool) {
	rest := trimmed
	exported := false

	for {
		word, after := splitFirstIdent(rest)
		switch word {
		case "export":
			exported = true
			rest = strings.TrimSpace(after)
		case "default", "declare", "abstract", "async":
			rest = strings.TrimSpace(after)
		default:
			goto donePrefix
		}
	}
donePrefix:

	kw, after := splitFirstIdent(rest)
	after = strings.TrimSpace(after)

	switch kw {
	case "function":
		if strings.HasPrefix(after, "*") {
			after = strings.TrimSpace(after[1:])
		}
		name, _ := splitFirstIdent(after)
		if name == "" {
			return tsDecl{}, false
		}
		return tsDecl{
			name:       name,
			kind:       KindFunc,
			isType:     false,
			exported:   exported,
			opensBlock: true,
		}, true

	case "class":
		name, rem := readTSTypeName(after)
		if name == "" {
			return tsDecl{}, false
		}
		impls := parseTSHeritage(rem)
		return tsDecl{
			name:       name,
			kind:       KindClass,
			isType:     true,
			exported:   exported,
			opensBlock: true,
			implements: impls,
		}, true

	case "interface":
		name, rem := readTSTypeName(after)
		if name == "" {
			return tsDecl{}, false
		}
		impls := parseTSHeritage(rem)
		return tsDecl{
			name:       name,
			kind:       KindInterface,
			isType:     true,
			exported:   exported,
			opensBlock: true,
			implements: impls,
		}, true

	case "type":
		name, rem := splitFirstIdent(after)
		if name == "" {
			return tsDecl{}, false
		}
		remTrim := strings.TrimSpace(rem)
		if !strings.HasPrefix(remTrim, "=") && !strings.HasPrefix(remTrim, "<") {
			return tsDecl{}, false
		}
		return tsDecl{
			name:       name,
			kind:       KindType,
			isType:     false,
			exported:   exported,
			opensBlock: false,
		}, true

	case "enum":
		name, _ := splitFirstIdent(after)
		if name == "" {
			return tsDecl{}, false
		}
		return tsDecl{
			name:       name,
			kind:       KindEnum,
			isType:     true,
			exported:   exported,
			opensBlock: true,
		}, true

	case "const":
		// Handle `const enum Foo`
		if nextKw, nextAfter := splitFirstIdent(after); nextKw == "enum" {
			name, _ := splitFirstIdent(strings.TrimSpace(nextAfter))
			if name != "" {
				return tsDecl{
					name:       name,
					kind:       KindEnum,
					isType:     true,
					exported:   exported,
					opensBlock: true,
				}, true
			}
		}
		name, rem := splitFirstIdent(after)
		if name == "" {
			return tsDecl{}, false
		}
		if eqIdx := strings.IndexByte(rem, '='); eqIdx >= 0 {
			rhs := strings.TrimSpace(rem[eqIdx+1:])
			if isTSArrowOrFuncExpr(rhs) {
				return tsDecl{
					name:       name,
					kind:       KindFunc,
					isType:     false,
					exported:   exported,
					opensBlock: true,
				}, true
			}
			if exported {
				return tsDecl{
					name:       name,
					kind:       KindConst,
					isType:     false,
					exported:   true,
					opensBlock: false,
				}, true
			}
		}
	}

	return tsDecl{}, false
}

func parseTSClassMethod(trimmed string) (tsDecl, bool) {
	rest := trimmed
	isPrivate := false
	for {
		word, after := splitFirstIdent(rest)
		if word == "" || !tsMemberModifiers[word] {
			break
		}
		if word == "private" || word == "protected" {
			isPrivate = true
		}
		rest = strings.TrimSpace(after)
	}

	name, rem := splitFirstIdent(rest)
	if name == "" {
		return tsDecl{}, false
	}
	if name != "constructor" && tsCallSkip[name] {
		return tsDecl{}, false
	}

	remTrim := strings.TrimSpace(rem)
	// Strip optional generic params <T> before '('
	if strings.HasPrefix(remTrim, "<") {
		if end := skipAngleBrackets(remTrim); end > 0 {
			remTrim = strings.TrimSpace(remTrim[end:])
		}
	}

	if strings.HasPrefix(remTrim, "(") {
		return tsDecl{
			name:       name,
			kind:       KindMethod,
			isType:     false,
			exported:   !isPrivate,
			opensBlock: true,
		}, true
	}

	// Arrow function class field: `handleClick = (e: Event) => {`
	if eqIdx := strings.IndexByte(remTrim, '='); eqIdx >= 0 {
		rhs := strings.TrimSpace(remTrim[eqIdx+1:])
		if isTSArrowOrFuncExpr(rhs) {
			return tsDecl{
				name:       name,
				kind:       KindMethod,
				isType:     false,
				exported:   !isPrivate,
				opensBlock: true,
			}, true
		}
	}

	return tsDecl{}, false
}

func parseTSInterfaceMethodName(trimmed string) string {
	rest := strings.TrimSpace(trimmed)
	if strings.HasPrefix(rest, "readonly ") {
		rest = strings.TrimSpace(rest[len("readonly "):])
	}
	name, rem := splitFirstIdent(rest)
	if name == "" || tsCallSkip[name] {
		return ""
	}
	remTrim := strings.TrimSpace(rem)
	remTrim = strings.TrimPrefix(remTrim, "?")
	remTrim = strings.TrimSpace(remTrim)
	if strings.HasPrefix(remTrim, "<") {
		if end := skipAngleBrackets(remTrim); end > 0 {
			remTrim = strings.TrimSpace(remTrim[end:])
		}
	}
	if strings.HasPrefix(remTrim, "(") {
		return name
	}
	return ""
}

func isTSArrowOrFuncExpr(rhs string) bool {
	if strings.Contains(rhs, "=>") {
		return true
	}
	word, after := splitFirstIdent(rhs)
	if word == "function" {
		return true
	}
	if word == "async" {
		next, _ := splitFirstIdent(strings.TrimSpace(after))
		if next == "function" {
			return true
		}
	}
	return false
}

func readTSTypeName(s string) (string, string) {
	name, rem := splitFirstIdent(s)
	if name == "" {
		return "", s
	}
	remTrim := strings.TrimSpace(rem)
	if strings.HasPrefix(remTrim, "<") {
		if end := skipAngleBrackets(remTrim); end > 0 {
			rem = remTrim[end:]
		}
	}
	return name, rem
}

func skipAngleBrackets(s string) int {
	if len(s) == 0 || s[0] != '<' {
		return 0
	}
	depth := 0
	for i := 0; i < len(s); i++ {
		switch s[i] {
		case '<':
			depth++
		case '>':
			depth--
			if depth == 0 {
				return i + 1
			}
		}
	}
	return 0
}

func parseTSHeritage(rem string) []string {
	if idx := strings.IndexByte(rem, '{'); idx >= 0 {
		rem = rem[:idx]
	}
	var out []string
	seen := make(map[string]struct{})
	addList := func(segment string) {
		for _, part := range splitTopLevelComma(segment) {
			part = strings.TrimSpace(part)
			if lt := strings.IndexByte(part, '<'); lt >= 0 {
				part = strings.TrimSpace(part[:lt])
			}
			if dot := strings.LastIndexByte(part, '.'); dot >= 0 {
				part = part[dot+1:]
			}
			part = strings.TrimSpace(part)
			if isValidIdent(part) {
				if _, ok := seen[part]; !ok {
					seen[part] = struct{}{}
					out = append(out, part)
				}
			}
		}
	}

	extIdx := indexKeyword(rem, "extends")
	implIdx := indexKeyword(rem, "implements")

	if extIdx >= 0 {
		start := extIdx + len("extends")
		end := len(rem)
		if implIdx > extIdx {
			end = implIdx
		}
		addList(rem[start:end])
	}
	if implIdx >= 0 {
		start := implIdx + len("implements")
		end := len(rem)
		if extIdx > implIdx {
			end = extIdx
		}
		addList(rem[start:end])
	}
	return out
}

func stripTSCommentsAndStrings(rawLines []string) ([]string, map[int]string) {
	cleaned := make([]string, len(rawLines))
	docByLine := make(map[int]string)

	inBlockComment := false
	inJSDoc := false
	inTemplate := false
	var pendingDoc []string

	for lineIdx, line := range rawLines {
		lineNo := lineIdx + 1
		var out strings.Builder
		out.Grow(len(line))

		trimmed := strings.TrimSpace(line)
		if !inBlockComment && !inTemplate && strings.HasPrefix(trimmed, "//") {
			pendingDoc = append(pendingDoc, strings.TrimSpace(strings.TrimPrefix(trimmed, "//")))
			cleaned[lineIdx] = ""
			continue
		}

		i := 0
		var quote byte
		for i < len(line) {
			if inTemplate {
				if line[i] == '\\' && i+1 < len(line) {
					i += 2
					continue
				}
				if line[i] == '`' {
					inTemplate = false
				}
				i++
				continue
			}
			if inBlockComment {
				end := strings.Index(line[i:], "*/")
				if end < 0 {
					if inJSDoc {
						docLine := strings.TrimSpace(strings.TrimPrefix(strings.TrimSpace(line[i:]), "*"))
						if docLine != "" && !strings.HasPrefix(docLine, "@") {
							pendingDoc = append(pendingDoc, docLine)
						}
					}
					break
				}
				if inJSDoc {
					docLine := strings.TrimSpace(strings.TrimPrefix(strings.TrimSpace(line[i:i+end]), "*"))
					if docLine != "" && !strings.HasPrefix(docLine, "@") {
						pendingDoc = append(pendingDoc, docLine)
					}
				}
				inBlockComment = false
				inJSDoc = false
				i += end + 2
				continue
			}
			if quote != 0 {
				if line[i] == '\\' && i+1 < len(line) {
					i += 2
					continue
				}
				if line[i] == quote {
					quote = 0
				}
				i++
				continue
			}

			if i+1 < len(line) && line[i] == '/' && line[i+1] == '/' {
				break
			}
			if i+1 < len(line) && line[i] == '/' && line[i+1] == '*' {
				inBlockComment = true
				inJSDoc = i+2 < len(line) && line[i+2] == '*'
				if inJSDoc {
					pendingDoc = nil
					i += 3
				} else {
					i += 2
				}
				continue
			}
			if line[i] == '\'' || line[i] == '"' {
				quote = line[i]
				out.WriteByte(' ')
				i++
				continue
			}
			if line[i] == '`' {
				inTemplate = true
				out.WriteByte(' ')
				i++
				continue
			}

			out.WriteByte(line[i])
			i++
		}

		res := out.String()
		cleaned[lineIdx] = res
		if strings.TrimSpace(res) != "" {
			if len(pendingDoc) > 0 {
				docByLine[lineNo] = formatDocLines(pendingDoc)
				pendingDoc = nil
			}
		} else if trimmed == "" && !inBlockComment {
			pendingDoc = nil
		}
	}

	return cleaned, docByLine
}

// extractTSImports extracts module specifiers from ES module imports/re-exports
// and CommonJS require() calls while ignoring commented-out lines.
func extractTSImports(rawLines []string) []string {
	var imports []string
	seen := make(map[string]struct{})
	add := func(spec string) {
		spec = strings.TrimSpace(spec)
		if spec == "" {
			return
		}
		if _, ok := seen[spec]; ok {
			return
		}
		seen[spec] = struct{}{}
		imports = append(imports, spec)
	}

	inBlock := false
	for _, raw := range rawLines {
		line := stripTSLineCommentsKeepStrings(raw, &inBlock)
		if strings.TrimSpace(line) == "" {
			continue
		}
		for _, m := range tsImportFromRe.FindAllStringSubmatch(line, -1) {
			add(m[1])
		}
		for _, m := range tsSideEffectImpRe.FindAllStringSubmatch(line, -1) {
			add(m[1])
		}
		for _, m := range tsRequireRe.FindAllStringSubmatch(line, -1) {
			add(m[1])
		}
	}
	return imports
}

func stripTSLineCommentsKeepStrings(line string, inBlock *bool) string {
	var out strings.Builder
	out.Grow(len(line))
	var quote byte
	for i := 0; i < len(line); {
		if *inBlock {
			end := strings.Index(line[i:], "*/")
			if end < 0 {
				return out.String()
			}
			*inBlock = false
			i += end + 2
			continue
		}
		if quote != 0 {
			out.WriteByte(line[i])
			if line[i] == '\\' && i+1 < len(line) {
				out.WriteByte(line[i+1])
				i += 2
				continue
			}
			if line[i] == quote {
				quote = 0
			}
			i++
			continue
		}
		if i+1 < len(line) && line[i] == '/' && line[i+1] == '/' {
			break
		}
		if i+1 < len(line) && line[i] == '/' && line[i+1] == '*' {
			*inBlock = true
			i += 2
			continue
		}
		if line[i] == '\'' || line[i] == '"' {
			quote = line[i]
		}
		out.WriteByte(line[i])
		i++
	}
	return out.String()
}
