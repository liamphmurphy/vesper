package runtime

import (
	"sync"
	"testing"
)

func TestBuiltinPackages(t *testing.T) {
	t.Parallel()

	pkgs := BuiltinPackages()
	if len(pkgs) == 0 {
		t.Fatal("BuiltinPackages returned empty map")
	}
	for name, ver := range pkgs {
		if ver == "" {
			t.Errorf("package %q has empty version", name)
		}
		if !IsBuiltinPackage(name) {
			t.Errorf("IsBuiltinPackage(%q) = false, want true", name)
		}
	}
	if IsBuiltinPackage("not-a-builtin-pkg") {
		t.Fatal("IsBuiltinPackage(unknown) = true, want false")
	}

	// Mutating the returned map must not affect internal package state.
	pkgs["react"] = "0.0.0-mutated"
	pkgs["injected"] = "1.0.0"
	fresh := BuiltinPackages()
	if fresh["react"] == "0.0.0-mutated" {
		t.Fatal("BuiltinPackages did not return a defensive copy")
	}
	if _, leaked := fresh["injected"]; leaked {
		t.Fatal("mutating BuiltinPackages map leaked key into internal state")
	}
}

func TestModuleSource(t *testing.T) {
	t.Parallel()

	t.Run("unknown specifier returns not found", func(t *testing.T) {
		t.Parallel()
		src, sideEffectsFalse, ok := ModuleSource("nonexistent/module")
		if ok || src != "" || sideEffectsFalse {
			t.Fatalf("ModuleSource(unknown) = (%q, %v, %v), want empty/false/false", src, sideEffectsFalse, ok)
		}
	})

	t.Run("all registered specifiers decompress cleanly", func(t *testing.T) {
		t.Parallel()
		// Every builtin package must have a matching module entry.
		for pkg := range BuiltinPackages() {
			src, _, ok := ModuleSource(pkg)
			if !ok || len(src) == 0 {
				t.Errorf("ModuleSource(%q) returned ok=%v len=%d", pkg, ok, len(src))
			}
		}

		// Check all registered specifiers (including subpath & core shims) and sideEffects flags.
		wantSideEffectsFalse := map[string]bool{
			"__vesper_react_core__": false,
			"react":                 false,
			"react/jsx-runtime":     false,
			"react/jsx-dev-runtime": false,
			"react-dom":             false,
			"react-dom/client":      false,
			"react-is":              true,
			"recharts":              true,
			"@tanstack/react-table": true,
			"lucide-react":          true,
			"clsx":                  true,
		}
		for spec, wantSEF := range wantSideEffectsFalse {
			src, gotSEF, ok := ModuleSource(spec)
			if !ok {
				t.Errorf("ModuleSource(%q) ok = false, want true", spec)
				continue
			}
			if len(src) == 0 {
				t.Errorf("ModuleSource(%q) returned empty source", spec)
			}
			if gotSEF != wantSEF {
				t.Errorf("ModuleSource(%q) sideEffectsFalse = %v, want %v", spec, gotSEF, wantSEF)
			}
		}
	})

	t.Run("concurrent lookups return identical cached source", func(t *testing.T) {
		t.Parallel()
		const workers = 8
		results := make([]string, workers)
		var wg sync.WaitGroup
		wg.Add(workers)
		for i := range workers {
			go func(idx int) {
				defer wg.Done()
				src, sef, ok := ModuleSource("clsx")
				if !ok || !sef || len(src) == 0 {
					t.Errorf("worker %d: unexpected result ok=%v sef=%v len=%d", idx, ok, sef, len(src))
					return
				}
				results[idx] = src
			}(i)
		}
		wg.Wait()
		for i := 1; i < workers; i++ {
			if results[i] != results[0] {
				t.Fatalf("worker %d saw different cached source than worker 0", i)
			}
		}
	})
}
