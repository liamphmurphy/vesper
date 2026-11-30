package codegraph

import (
	"bytes"
	"go/ast"
	"go/parser"
	"go/printer"
	"go/token"
	"strings"
)

var goBuiltins = map[string]bool{
	"any": true, "append": true, "bool": true, "byte": true, "cap": true,
	"clear": true, "close": true, "comparable": true, "complex": true,
	"complex64": true, "complex128": true, "copy": true, "delete": true,
	"error": true, "false": true, "float32": true, "float64": true,
	"imag": true, "int": true, "int8": true, "int16": true, "int32": true,
	"int64": true, "iota": true, "len": true, "make": true, "max": true,
	"min": true, "new": true, "nil": true, "panic": true, "print": true,
	"println": true, "real": true, "recover": true, "rune": true,
	"string": true, "true": true, "uint": true, "uint8": true, "uint16": true,
	"uint32": true, "uint64": true, "uintptr": true,
}

type refKey struct {
	symbol    string
	container string
	line      int
	kind      string
	caller    string
}

func parseGoFile(relPath string, content []byte) (pf *ParsedFile) {
	pf = &ParsedFile{
		Path:     relPath,
		Language: LangGo,
	}
	defer func() {
		_ = recover()
	}()

	lines := splitLines(content)
	fset := token.NewFileSet()
	file, _ := parser.ParseFile(fset, relPath, content, parser.ParseComments|parser.SkipObjectResolution)
	if file == nil {
		return pf
	}

	seenRefs := make(map[refKey]struct{})
	addRef := func(sym, container string, pos token.Pos, caller, kind string) {
		if sym == "" || sym == "_" || goBuiltins[sym] {
			return
		}
		line := fset.Position(pos).Line
		if line <= 0 {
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
			Snippet:   lineSnippet(lines, line),
		})
	}

	if file.Name != nil && file.Name.Name != "" {
		pf.Package = file.Name.Name
		pf.Symbols = append(pf.Symbols, Symbol{
			Name:      file.Name.Name,
			Kind:      KindPackage,
			Signature: "package " + file.Name.Name,
			Doc:       goCommentDoc(file.Doc),
			File:      relPath,
			Line:      fset.Position(file.Package).Line,
			Exported:  true,
			Language:  LangGo,
		})
	}

	if len(file.Imports) > 0 {
		seenImports := make(map[string]struct{}, len(file.Imports))
		for _, imp := range file.Imports {
			if imp == nil || imp.Path == nil {
				continue
			}
			impPath := strings.Trim(imp.Path.Value, "\"`")
			if impPath == "" {
				continue
			}
			if _, exists := seenImports[impPath]; !exists {
				seenImports[impPath] = struct{}{}
				pf.Imports = append(pf.Imports, impPath)
			}
		}
	}

	for _, decl := range file.Decls {
		switch d := decl.(type) {
		case *ast.FuncDecl:
			if d.Name == nil {
				continue
			}
			kind := KindFunc
			container := ""
			caller := d.Name.Name
			if d.Recv != nil && len(d.Recv.List) > 0 {
				kind = KindMethod
				container = goReceiverTypeName(d.Recv.List[0].Type)
				if container != "" {
					caller = container + "." + d.Name.Name
				}
			}

			pf.Symbols = append(pf.Symbols, Symbol{
				Name:      d.Name.Name,
				Kind:      kind,
				Container: container,
				Signature: goFuncSignature(fset, d),
				Doc:       goCommentDoc(d.Doc),
				File:      relPath,
				Line:      fset.Position(d.Pos()).Line,
				EndLine:   fset.Position(d.End()).Line,
				Exported:  ast.IsExported(d.Name.Name),
				Language:  LangGo,
			})

			if d.Recv != nil {
				for _, field := range d.Recv.List {
					extractGoTypeRefs(field.Type, caller, addRef)
				}
			}
			if d.Type != nil {
				if d.Type.Params != nil {
					for _, field := range d.Type.Params.List {
						extractGoTypeRefs(field.Type, caller, addRef)
					}
				}
				if d.Type.Results != nil {
					for _, field := range d.Type.Results.List {
						extractGoTypeRefs(field.Type, caller, addRef)
					}
				}
			}
			if d.Body != nil {
				extractGoBodyRefs(d.Body, caller, addRef)
			}

		case *ast.GenDecl:
			switch d.Tok {
			case token.TYPE:
				for _, spec := range d.Specs {
					ts, ok := spec.(*ast.TypeSpec)
					if !ok || ts.Name == nil {
						continue
					}
					doc := ts.Doc
					if doc == nil && len(d.Specs) == 1 {
						doc = d.Doc
					}
					name := ts.Name.Name
					sym := Symbol{
						Name:     name,
						Doc:      goCommentDoc(doc),
						File:     relPath,
						Line:     fset.Position(ts.Pos()).Line,
						EndLine:  fset.Position(ts.End()).Line,
						Exported: ast.IsExported(name),
						Language: LangGo,
					}

					switch t := ts.Type.(type) {
					case *ast.StructType:
						sym.Kind = KindStruct
						sym.Signature = "type " + name + goTypeParamsStr(fset, ts.TypeParams) + " struct"
						if t.Fields != nil {
							for _, field := range t.Fields.List {
								extractGoTypeRefs(field.Type, name, addRef)
							}
						}
					case *ast.InterfaceType:
						sym.Kind = KindInterface
						sym.Signature = "type " + name + goTypeParamsStr(fset, ts.TypeParams) + " interface"
						if t.Methods != nil {
							for _, m := range t.Methods.List {
								if len(m.Names) > 0 {
									if _, isFunc := m.Type.(*ast.FuncType); isFunc {
										for _, mn := range m.Names {
											sym.Methods = append(sym.Methods, mn.Name)
										}
									}
									extractGoTypeRefs(m.Type, name, addRef)
								} else {
									extractGoTypeRefs(m.Type, name, addRef)
								}
							}
						}
					default:
						sym.Kind = KindType
						sym.Signature = goTypeSpecSignature(fset, ts)
						extractGoTypeRefs(ts.Type, name, addRef)
					}

					pf.Symbols = append(pf.Symbols, sym)
				}

			case token.CONST, token.VAR:
				kind := KindVar
				kw := "var "
				if d.Tok == token.CONST {
					kind = KindConst
					kw = "const "
				}
				for _, spec := range d.Specs {
					vs, ok := spec.(*ast.ValueSpec)
					if !ok {
						continue
					}
					doc := vs.Doc
					if doc == nil && len(d.Specs) == 1 {
						doc = d.Doc
					}
					for i, ident := range vs.Names {
						if ident == nil || ident.Name == "_" {
							continue
						}
						sig := kw + ident.Name
						if vs.Type != nil {
							sig += " " + goNodeString(fset, vs.Type)
						} else if i < len(vs.Values) {
							sig += " = " + goNodeString(fset, vs.Values[i])
						}
						pf.Symbols = append(pf.Symbols, Symbol{
							Name:      ident.Name,
							Kind:      kind,
							Signature: clipRunes(collapseSpaces(sig), maxSigChars),
							Doc:       goCommentDoc(doc),
							File:      relPath,
							Line:      fset.Position(ident.Pos()).Line,
							EndLine:   fset.Position(vs.End()).Line,
							Exported:  ast.IsExported(ident.Name),
							Language:  LangGo,
						})
						if vs.Type != nil {
							extractGoTypeRefs(vs.Type, ident.Name, addRef)
						}
					}
				}
			}
		}
	}

	return pf
}

func goReceiverTypeName(expr ast.Expr) string {
	for {
		switch e := expr.(type) {
		case *ast.StarExpr:
			expr = e.X
		case *ast.ParenExpr:
			expr = e.X
		case *ast.IndexExpr:
			expr = e.X
		case *ast.IndexListExpr:
			expr = e.X
		case *ast.Ident:
			return e.Name
		case *ast.SelectorExpr:
			return e.Sel.Name
		default:
			return ""
		}
	}
}

func goCommentDoc(cg *ast.CommentGroup) string {
	if cg == nil {
		return ""
	}
	return formatDocLines(strings.Split(cg.Text(), "\n"))
}

func goNodeString(fset *token.FileSet, node any) string {
	var buf bytes.Buffer
	if err := printer.Fprint(&buf, fset, node); err != nil {
		return ""
	}
	return collapseSpaces(buf.String())
}

func goTypeParamsStr(fset *token.FileSet, tp *ast.FieldList) string {
	if tp == nil || len(tp.List) == 0 {
		return ""
	}
	return "[" + goNodeString(fset, tp) + "]"
}

func goFuncSignature(fset *token.FileSet, d *ast.FuncDecl) string {
	stub := &ast.FuncDecl{
		Recv: d.Recv,
		Name: d.Name,
		Type: d.Type,
	}
	return clipRunes(goNodeString(fset, stub), maxSigChars)
}

func goTypeSpecSignature(fset *token.FileSet, ts *ast.TypeSpec) string {
	return clipRunes("type "+goNodeString(fset, ts), maxSigChars)
}

func goExprQualifier(expr ast.Expr) string {
	switch e := expr.(type) {
	case *ast.Ident:
		return e.Name
	case *ast.SelectorExpr:
		return e.Sel.Name
	case *ast.ParenExpr:
		return goExprQualifier(e.X)
	case *ast.StarExpr:
		return goExprQualifier(e.X)
	default:
		return ""
	}
}

func unwrapGoGenericExpr(expr ast.Expr) ast.Expr {
	for {
		switch e := expr.(type) {
		case *ast.IndexExpr:
			expr = e.X
		case *ast.IndexListExpr:
			expr = e.X
		case *ast.ParenExpr:
			expr = e.X
		default:
			return expr
		}
	}
}

func extractGoBodyRefs(body *ast.BlockStmt, caller string, addRef func(sym, container string, pos token.Pos, caller, kind string)) {
	ast.Inspect(body, func(n ast.Node) bool {
		switch node := n.(type) {
		case *ast.CallExpr:
			fun := unwrapGoGenericExpr(node.Fun)
			switch f := fun.(type) {
			case *ast.Ident:
				addRef(f.Name, "", f.Pos(), caller, RefKindCall)
			case *ast.SelectorExpr:
				addRef(f.Sel.Name, goExprQualifier(f.X), f.Sel.Pos(), caller, RefKindCall)
			}
		case *ast.CompositeLit:
			if node.Type != nil {
				extractGoTypeRefs(node.Type, caller, addRef)
			}
		case *ast.ValueSpec:
			if node.Type != nil {
				extractGoTypeRefs(node.Type, caller, addRef)
			}
		}
		return true
	})
}

func extractGoTypeRefs(expr ast.Expr, caller string, addRef func(sym, container string, pos token.Pos, caller, kind string)) {
	if expr == nil {
		return
	}
	switch t := expr.(type) {
	case *ast.Ident:
		addRef(t.Name, "", t.Pos(), caller, RefKindTypeRef)
	case *ast.SelectorExpr:
		addRef(t.Sel.Name, goExprQualifier(t.X), t.Sel.Pos(), caller, RefKindTypeRef)
	case *ast.StarExpr:
		extractGoTypeRefs(t.X, caller, addRef)
	case *ast.ArrayType:
		extractGoTypeRefs(t.Elt, caller, addRef)
	case *ast.MapType:
		extractGoTypeRefs(t.Key, caller, addRef)
		extractGoTypeRefs(t.Value, caller, addRef)
	case *ast.ChanType:
		extractGoTypeRefs(t.Value, caller, addRef)
	case *ast.Ellipsis:
		extractGoTypeRefs(t.Elt, caller, addRef)
	case *ast.ParenExpr:
		extractGoTypeRefs(t.X, caller, addRef)
	case *ast.IndexExpr:
		extractGoTypeRefs(t.X, caller, addRef)
		extractGoTypeRefs(t.Index, caller, addRef)
	case *ast.IndexListExpr:
		extractGoTypeRefs(t.X, caller, addRef)
		for _, idx := range t.Indices {
			extractGoTypeRefs(idx, caller, addRef)
		}
	case *ast.FuncType:
		if t.Params != nil {
			for _, f := range t.Params.List {
				extractGoTypeRefs(f.Type, caller, addRef)
			}
		}
		if t.Results != nil {
			for _, f := range t.Results.List {
				extractGoTypeRefs(f.Type, caller, addRef)
			}
		}
	}
}
