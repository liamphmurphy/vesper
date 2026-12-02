package customapps

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	appruntime "github.com/liamphmurphy/vesper/server/internal/customapps/runtime"
)

const (
	vmBuildTimeout        = 3 * time.Minute
	vmBuildMaxLogBytes    = 64 << 10
	allowHostAppBuildEnv  = "VESPER_ALLOW_HOST_APP_BUILD"
	vmBuildEsbuildVersion = "0.28.2"
	vmBuildReactVersion   = "19.3.1"
)

// BundleUIOptions controls how BundleUI builds a custom app's frontend bundle.
type BundleUIOptions struct {
	VM                VMBackend
	Slug              string
	NodeBinary        string
	NPMBinary         string
	AllowHostFallback bool
}

func hostAppBuildAllowed(explicit bool) bool {
	if explicit {
		return true
	}
	return strings.TrimSpace(os.Getenv(allowHostAppBuildEnv)) == "1"
}

// NeedsVMBuild reports whether manifest.dependencies declares any npm package
// outside Vesper's pre-bundled fast-tier runtime.
func NeedsVMBuild(deps map[string]string) bool {
	for pkg := range deps {
		if !appruntime.IsBuiltinPackage(pkg) {
			return true
		}
	}
	return false
}

// BundleUI compiles a custom app's frontend bundle. Apps using only built-in
// packages (react, react-dom, recharts, @tanstack/react-table, lucide-react,
// clsx, @vesper/bridge) compile in-process in milliseconds; apps declaring
// additional npm dependencies in manifest.dependencies compile inside an
// ephemeral zero-data build microVM (no DB, no secrets, no host mounts, no
// public egress except Vesper's downward npm cache) with --ignore-scripts.
func BundleUI(ctx context.Context, opts BundleUIOptions, entry string, deps map[string]string, files map[string]string) (string, string, error) {
	entry = path.Clean(strings.TrimPrefix(entry, "/"))
	if _, ok := files[entry]; !ok {
		return "", "", apperr.Invalid("manifest", "entry file %q not found", entry)
	}
	if !NeedsVMBuild(deps) {
		return Bundle(entry, files)
	}
	if opts.VM != nil {
		return bundleUIInVM(ctx, opts.VM, opts.Slug, entry, deps, files)
	}
	if hostAppBuildAllowed(opts.AllowHostFallback) {
		return bundleUIOnHost(ctx, opts, entry, deps, files)
	}
	return "", "", apperr.Conflict("custom app npm dependency builds require an isolated microVM backend")
}

func buildPackageJSON(deps map[string]string) ([]byte, error) {
	merged := make(map[string]string, len(deps)+4)
	for k, v := range deps {
		merged[k] = v
	}
	if _, ok := merged["react"]; !ok {
		merged["react"] = vmBuildReactVersion
	}
	if _, ok := merged["react-dom"]; !ok {
		merged["react-dom"] = vmBuildReactVersion
	}
	pkg := map[string]any{
		"name":         "vesper-custom-app-build",
		"version":      "0.0.0",
		"private":      true,
		"type":         "module",
		"dependencies": merged,
		"devDependencies": map[string]string{
			"esbuild": vmBuildEsbuildVersion,
		},
	}
	return json.MarshalIndent(pkg, "", "  ")
}

func buildVMFiles(buildDir, entry string, deps map[string]string, files map[string]string) ([]VMFileWrite, error) {
	pkgJSON, err := buildPackageJSON(deps)
	if err != nil {
		return nil, err
	}
	names := make([]string, 0, len(files))
	for name := range files {
		names = append(names, name)
	}
	sort.Strings(names)

	writes := make([]VMFileWrite, 0, len(names)+4)
	writes = append(writes,
		VMFileWrite{Path: buildDir + "/package.json", Data: pkgJSON, Mode: 0o600},
		VMFileWrite{Path: buildDir + "/_vesper_entry.tsx", Data: []byte(uiEntryWrapper(entry)), Mode: 0o600},
		VMFileWrite{Path: buildDir + "/_vesper_bridge.js", Data: []byte(bridgeRuntimeJS), Mode: 0o600},
		VMFileWrite{Path: buildDir + "/_vesper_build.mjs", Data: []byte(vmBuildScriptJS), Mode: 0o600},
	)
	for _, name := range names {
		writes = append(writes, VMFileWrite{
			Path: buildDir + "/" + name,
			Data: []byte(files[name]),
			Mode: 0o600,
		})
	}
	return writes, nil
}

func mergeAppAndBundledCSS(files map[string]string, bundledCSS string) string {
	base := collectAppCSS(files)
	extra := strings.TrimSpace(bundledCSS)
	if extra == "" {
		return base
	}
	if base == "" {
		return extra
	}
	return base + "\n" + extra
}

func bundleUIInVM(ctx context.Context, vm VMBackend, slug, entry string, deps map[string]string, files map[string]string) (string, string, error) {
	tctx, cancel := context.WithTimeout(ctx, vmBuildTimeout)
	defer cancel()

	// Security invariant: build inside an ephemeral zero-data VM with no app
	// SQLite DB, no secrets, no host mounts, and AllowPublic=false; only
	// Vesper's downward npm pull-through cache (AllowCacheUpstream=true) is
	// reachable, and npm runs with --ignore-scripts.
	buildID := uuid.New()
	if strings.TrimSpace(slug) == "" {
		slug = "app-build"
	}
	spec := VMAppSpec{
		AppID:              buildID,
		Slug:               slug + "-build",
		Mounts:             nil,
		AllowPublic:        false,
		AllowCacheUpstream: true,
	}
	defer func() {
		_ = vm.DeleteAppVM(context.Background(), buildID)
	}()

	buildDir := "/workspace/build"
	writes, err := buildVMFiles(buildDir, entry, deps, files)
	if err != nil {
		return "", "", err
	}

	script := strings.Join([]string{
		"set -e",
		"cd " + shellQuote(buildDir),
		"npm install --ignore-scripts --no-audit --no-fund --prefer-offline --loglevel=error",
		"node _vesper_build.mjs",
	}, "\n") + "\n"

	proc, err := vm.StartAppVMProcess(tctx, VMExecRequest{
		App:  spec,
		Argv: []string{"/bin/sh", "-c", script},
		Dir:  "/workspace",
		Env: map[string]string{
			"HOME":             "/tmp/vesper-build-home",
			"TMPDIR":           "/tmp",
			"NODE_ENV":         "production",
			"NODE_NO_WARNINGS": "1",
		},
		Files: writes,
	})
	if err != nil {
		return "", "", fmt.Errorf("start npm build in VM: %w", err)
	}
	defer proc.Close()
	_ = proc.Stdin().Close()

	var stdout, stderr limitedBuffer
	stdout.limit = vmBuildMaxLogBytes
	stderr.limit = vmBuildMaxLogBytes
	var wg sync.WaitGroup
	wg.Add(2)
	go func() {
		defer wg.Done()
		_, _ = io.Copy(&stdout, proc.Stdout())
	}()
	go func() {
		defer wg.Done()
		_, _ = io.Copy(&stderr, proc.Stderr())
	}()

	code, werr := proc.Wait()
	wg.Wait()
	if werr != nil {
		return "", "", apperr.Invalid("files", "npm build failed: %v", werr)
	}
	if code != 0 {
		detail := strings.TrimSpace(stderr.String())
		if detail == "" {
			detail = strings.TrimSpace(stdout.String())
		}
		if detail == "" {
			detail = fmt.Sprintf("exit status %d", code)
		}
		return "", "", apperr.Invalid("files", "compile error (npm build): %s", truncate(detail, 2000))
	}

	jsBytes, err := vm.ReadAppVMFile(tctx, spec, buildDir+"/_vesper_out/bundle.js", MaxBundleBytes+1)
	if err != nil {
		return "", "", apperr.Invalid("files", "npm build produced no bundle.js: %v", err)
	}
	cssBytes, _ := vm.ReadAppVMFile(tctx, spec, buildDir+"/_vesper_out/bundle.css", MaxBundleBytes+1)
	cssOut := mergeAppAndBundledCSS(files, string(cssBytes))
	if len(jsBytes)+len(cssOut) > MaxBundleBytes {
		return "", "", apperr.Invalid("files", "compiled bundle exceeds %d MB limit", MaxBundleBytes>>20)
	}
	return string(jsBytes), cssOut, nil
}

func bundleUIOnHost(ctx context.Context, opts BundleUIOptions, entry string, deps map[string]string, files map[string]string) (string, string, error) {
	tctx, cancel := context.WithTimeout(ctx, vmBuildTimeout)
	defer cancel()

	npmBin := strings.TrimSpace(opts.NPMBinary)
	if npmBin == "" {
		var err error
		npmBin, err = exec.LookPath("npm")
		if err != nil {
			return "", "", apperr.Conflict("npm is required for host custom app dependency builds")
		}
	}
	nodeBin := strings.TrimSpace(opts.NodeBinary)
	if nodeBin == "" {
		var err error
		nodeBin, err = exec.LookPath("node")
		if err != nil {
			return "", "", apperr.Conflict("node is required for host custom app dependency builds")
		}
	}

	tmpDir, err := os.MkdirTemp("", "vesper-app-build-*")
	if err != nil {
		return "", "", err
	}
	defer os.RemoveAll(tmpDir)

	writes, err := buildVMFiles(tmpDir, entry, deps, files)
	if err != nil {
		return "", "", err
	}
	for _, w := range writes {
		if err := os.MkdirAll(filepath.Dir(w.Path), 0o700); err != nil {
			return "", "", err
		}
		if err := os.WriteFile(w.Path, w.Data, os.FileMode(w.Mode)); err != nil {
			return "", "", err
		}
	}

	install := exec.CommandContext(tctx, npmBin, "install", "--ignore-scripts", "--no-audit", "--no-fund", "--prefer-offline", "--loglevel=error")
	install.Dir = tmpDir
	var installOut bytes.Buffer
	install.Stdout = &installOut
	install.Stderr = &installOut
	if err := install.Run(); err != nil {
		return "", "", apperr.Invalid("files", "compile error (npm install): %s", truncate(strings.TrimSpace(installOut.String()), 2000))
	}

	build := exec.CommandContext(tctx, nodeBin, "_vesper_build.mjs")
	build.Dir = tmpDir
	var buildOut bytes.Buffer
	build.Stdout = &buildOut
	build.Stderr = &buildOut
	if err := build.Run(); err != nil {
		return "", "", apperr.Invalid("files", "compile error (npm build): %s", truncate(strings.TrimSpace(buildOut.String()), 2000))
	}

	jsBytes, err := os.ReadFile(filepath.Join(tmpDir, "_vesper_out", "bundle.js"))
	if err != nil {
		return "", "", apperr.Invalid("files", "npm build produced no bundle.js: %v", err)
	}
	cssBytes, err := os.ReadFile(filepath.Join(tmpDir, "_vesper_out", "bundle.css"))
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return "", "", err
	}
	cssOut := mergeAppAndBundledCSS(files, string(cssBytes))
	if len(jsBytes)+len(cssOut) > MaxBundleBytes {
		return "", "", apperr.Invalid("files", "compiled bundle exceeds %d MB limit", MaxBundleBytes>>20)
	}
	return string(jsBytes), cssOut, nil
}

const vmBuildScriptJS = `import * as esbuild from "esbuild";
import { mkdirSync } from "node:fs";
import { resolve } from "node:path";

mkdirSync("_vesper_out", { recursive: true });

const bridgePath = resolve("_vesper_bridge.js");

const vesperPlugin = {
  name: "vesper-vm-build",
  setup(build) {
    build.onResolve({ filter: /^@vesper\/bridge$/ }, () => ({
      path: bridgePath,
    }));
    build.onLoad({ filter: /\.sql$/ }, async (args) => {
      const { readFileSync } = await import("node:fs");
      const raw = readFileSync(args.path, "utf8");
      return { contents: "export default " + JSON.stringify(raw) + ";", loader: "js" };
    });
  },
};

try {
  await esbuild.build({
    entryPoints: ["_vesper_entry.tsx"],
    bundle: true,
    format: "iife",
    target: "es2022",
    jsx: "automatic",
    jsxImportSource: "react",
    minify: true,
    treeShaking: true,
    outfile: "_vesper_out/bundle.js",
    define: {
      "process.env.NODE_ENV": '"production"',
    },
    plugins: [vesperPlugin],
  });
} catch (err) {
  console.error(err && err.message ? err.message : String(err));
  process.exit(1);
}
`
