package runtime

import (
	"bytes"
	"compress/gzip"
	"embed"
	"fmt"
	"io"
	"maps"
	"sync"
)

//go:embed dist/*.js.gz
var distFS embed.FS

// BuiltinPackageVersions lists the pre-bundled fast-tier npm packages that
// compile in-process without booting a build microVM.
var builtinPackageVersions = map[string]string{
	"react":                 "19.3.1",
	"react-dom":             "19.3.1",
	"react-is":              "19.3.1",
	"recharts":              "3.11.3",
	"@tanstack/react-table": "8.21.3",
	"lucide-react":          "1.85.0",
	"clsx":                  "2.1.1",
}

type moduleEntry struct {
	file             string
	sideEffectsFalse bool
	once             sync.Once
	src              string
	err              error
}

var modules = map[string]*moduleEntry{
	"__vesper_react_core__": {file: "dist/react-core.js.gz"},
	"react":                 {file: "dist/react.js.gz"},
	"react/jsx-runtime":     {file: "dist/react-jsx-runtime.js.gz"},
	"react/jsx-dev-runtime": {file: "dist/react-jsx-runtime.js.gz"},
	"react-dom":             {file: "dist/react-dom.js.gz"},
	"react-dom/client":      {file: "dist/react-dom-client.js.gz"},
	"react-is":              {file: "dist/react-is.js.gz", sideEffectsFalse: true},
	"recharts":              {file: "dist/recharts.js.gz", sideEffectsFalse: true},
	"@tanstack/react-table": {file: "dist/tanstack-react-table.js.gz", sideEffectsFalse: true},
	"lucide-react":          {file: "dist/lucide-react.js.gz", sideEffectsFalse: true},
	"clsx":                  {file: "dist/clsx.js.gz", sideEffectsFalse: true},
}

// BuiltinPackages returns a copy of the pre-bundled fast-tier package versions.
func BuiltinPackages() map[string]string {
	return maps.Clone(builtinPackageVersions)
}

// IsBuiltinPackage reports whether pkg is served from the embedded fast-tier runtime.
func IsBuiltinPackage(pkg string) bool {
	_, ok := builtinPackageVersions[pkg]
	return ok
}

// ModuleSource returns the decompressed ESM source for a built-in runtime
// specifier, whether esbuild can treat it as side-effect-free for tree-shaking,
// and whether the specifier exists in the fast-tier runtime.
func ModuleSource(specifier string) (src string, sideEffectsFalse bool, ok bool) {
	entry, exists := modules[specifier]
	if !exists {
		return "", false, false
	}
	entry.once.Do(func() {
		raw, err := distFS.ReadFile(entry.file)
		if err != nil {
			entry.err = fmt.Errorf("read embedded runtime %s: %w", entry.file, err)
			return
		}
		gr, err := gzip.NewReader(bytes.NewReader(raw))
		if err != nil {
			entry.err = fmt.Errorf("gunzip embedded runtime %s: %w", entry.file, err)
			return
		}
		defer gr.Close()
		out, err := io.ReadAll(gr)
		if err != nil {
			entry.err = fmt.Errorf("decompress embedded runtime %s: %w", entry.file, err)
			return
		}
		entry.src = string(out)
	})
	if entry.err != nil {
		panic(entry.err)
	}
	return entry.src, entry.sideEffectsFalse, true
}
