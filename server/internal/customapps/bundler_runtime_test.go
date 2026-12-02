package customapps

import (
	"context"
	"encoding/json"
	"io"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestBundleRealReact19AndBuiltinFastTier(t *testing.T) {
	// 1. Minimal app using React 19 createPortal, useId, useTransition, ErrorBoundary,
	//    lucide-react icons, clsx, and sqlBatch must compile fast with zero VM and
	//    tree-shake unused lucide icons aggressively.
	iconAppJS, _, err := Bundle("app.tsx", map[string]string{
		"app.tsx": `import React, { Component, useId, useState, useTransition } from "react";
import { createPortal } from "react-dom";
import { Wallet, TrendingUp } from "lucide-react";
import clsx from "clsx";
import { sql, sqlBatch } from "@vesper/bridge";

class LocalBoundary extends Component<any, { failed: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() { return { failed: true }; }
  render() { return this.state.failed ? <div>fallback</div> : this.props.children; }
}

export default function App() {
  const id = useId();
  const [open, setOpen] = useState(false);
  const [pending, startTransition] = useTransition();
  return (
    <LocalBoundary>
      <div id={id} className={clsx("shell", pending && "busy")}>
        <Wallet size={16} />
        <TrendingUp size={16} />
        <button onClick={() => startTransition(() => { setOpen(true); void sqlBatch([{ query: "SELECT 1" }]); void sql.batch([{ query: "SELECT 2" }]); })}>
          open
        </button>
        {open && createPortal(<div className="modal">hi</div>, document.body)}
      </div>
    </LocalBoundary>
  );
}`,
	})
	if err != nil {
		t.Fatalf("Bundle React 19 + lucide + clsx app: %v", err)
	}
	if strings.Contains(iconAppJS, "Dynamic require of") {
		t.Fatal("compiled bundle unexpectedly contains a dynamic require() shim")
	}
	if !strings.Contains(iconAppJS, "__VesperErrorBoundary") || !strings.Contains(iconAppJS, "sql-batch") {
		t.Fatal("compiled bundle missing __VesperErrorBoundary or sql-batch bridge")
	}
	// Tree-shaken React 19 + 2 lucide icons must stay well below the ~1.1 MB full icon set.
	if len(iconAppJS) > 450_000 {
		t.Fatalf("expected lucide-react tree-shaking (<450 KB), got %d bytes", len(iconAppJS))
	}

	// 2. Full Monarch-class dashboard using Recharts (LineChart + Sankey) and TanStack Table.
	dashJS, _, err := Bundle("app.tsx", map[string]string{
		"app.tsx": `import { useMemo } from "react";
import { LineChart, Line, Sankey, ResponsiveContainer, Tooltip, XAxis, YAxis } from "recharts";
import { useReactTable, getCoreRowModel, flexRender } from "@tanstack/react-table";

export default function App() {
  const data = useMemo(() => [{ month: "Jan", net: 1000 }], []);
  const columns = useMemo(() => [{ accessorKey: "month", header: "Month" }], []);
  const table = useReactTable({ data, columns, getCoreRowModel: getCoreRowModel() });
  return (
    <div>
      <ResponsiveContainer width="100%" height={240}>
        <LineChart data={data}>
          <XAxis dataKey="month" />
          <YAxis />
          <Tooltip />
          <Line dataKey="net" />
        </LineChart>
      </ResponsiveContainer>
      <Sankey width={400} height={200} data={{ nodes: [{ name: "Income" }, { name: "Rent" }], links: [{ source: 0, target: 1, value: 100 }] }} />
      <table>
        <tbody>
          {table.getRowModel().rows.map((row) => (
            <tr key={row.id}>
              {row.getVisibleCells().map((cell) => (
                <td key={cell.id}>{flexRender(cell.column.columnDef.cell, cell.getContext())}</td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}`,
	})
	if err != nil {
		t.Fatalf("Bundle Recharts + TanStack Table app: %v", err)
	}
	if strings.Contains(dashJS, "Dynamic require of") {
		t.Fatal("Recharts + TanStack bundle unexpectedly contains a dynamic require() shim")
	}
}

func TestManifestDependenciesValidation(t *testing.T) {
	valid := map[string]string{
		"d3-sankey":              "^0.12.3",
		"@radix-ui/react-dialog": "1.1.2",
		"zod":                    "3.x",
		"date-fns":               ">=4.0.0 <5.0.0",
	}
	got, err := NormalizeDependencies(valid)
	if err != nil {
		t.Fatalf("NormalizeDependencies valid failed: %v", err)
	}
	if len(got) != len(valid) {
		t.Fatalf("NormalizeDependencies len = %d, want %d", len(got), len(valid))
	}

	badCases := []struct {
		name, ver string
	}{
		{"@vesper/bridge", "1.0.0"},
		{"../evil", "1.0.0"},
		{"UPPERCASE", "1.0.0"},
		{"lodash", "https://evil.example/pkg.tgz"},
		{"lodash", "file:../local"},
		{"lodash", "git+https://github.com/a/b.git"},
		{"lodash", "github:owner/repo"},
		{"lodash", ""},
	}
	for _, tc := range badCases {
		if _, err := NormalizeDependencies(map[string]string{tc.name: tc.ver}); err == nil {
			t.Errorf("NormalizeDependencies(%q: %q) succeeded, want error", tc.name, tc.ver)
		}
	}
}

func TestBundleUIVMIsolationAndFailClosed(t *testing.T) {
	t.Setenv(allowHostAppBuildEnv, "")

	files := map[string]string{
		"app.tsx":    `import { format } from "date-fns"; export default function App() { return <div>{format(new Date(), "yyyy")}</div>; }`,
		"styles.css": "body { font-size: 14px; }",
	}

	// 1. Built-in dependencies use fast in-process path with zero VM calls.
	vm := newFakeVMBackend()
	_, _, err := BundleUI(context.Background(), BundleUIOptions{VM: vm, Slug: "fast-app"}, "app.tsx", map[string]string{
		"recharts":     "^3.0.0",
		"lucide-react": "^1.0.0",
	}, map[string]string{
		"app.tsx": `import { Wallet } from "lucide-react"; export default function App() { return <Wallet />; }`,
	})
	if err != nil {
		t.Fatalf("fast-tier deps failed: %v", err)
	}
	if len(vm.execReqs) != 0 {
		t.Fatalf("fast-tier deps booted build VM %d times, want 0", len(vm.execReqs))
	}

	// 2. Non-built-in dependency fails closed when VM == nil.
	_, _, err = BundleUI(context.Background(), BundleUIOptions{VM: nil, Slug: "no-vm"}, "app.tsx", map[string]string{
		"date-fns": "^4.1.0",
	}, files)
	if err == nil || !strings.Contains(err.Error(), "microVM backend") {
		t.Fatalf("BundleUI without VM = %v, want microVM backend error", err)
	}

	// 3. Non-built-in dependency routes through an ephemeral zero-data build VM
	//    with AllowPublic=false, AllowCacheUpstream=true, Mounts=nil, --ignore-scripts,
	//    and cleans up the ephemeral VM afterwards.
	vm.onStart = func(req VMExecRequest, _ *io.PipeReader, stdout, _ *io.PipeWriter, _ <-chan struct{}) int {
		vm.mu.Lock()
		vm.files["/workspace/build/_vesper_out/bundle.js"] = []byte(`console.log("built-in-vm");`)
		vm.files["/workspace/build/_vesper_out/bundle.css"] = []byte(`.dep { color: green; }`)
		vm.mu.Unlock()
		_, _ = io.WriteString(stdout, "ok\n")
		return 0
	}

	js, css, err := BundleUI(context.Background(), BundleUIOptions{VM: vm, Slug: "finances"}, "app.tsx", map[string]string{
		"date-fns": "^4.1.0",
	}, files)
	if err != nil {
		t.Fatalf("BundleUI in VM failed: %v", err)
	}
	if !strings.Contains(js, "built-in-vm") {
		t.Fatalf("unexpected VM bundle js: %q", js)
	}
	if !strings.Contains(css, "font-size: 14px") || !strings.Contains(css, "color: green") {
		t.Fatalf("merged CSS missing app or bundled styles: %q", css)
	}

	vm.mu.Lock()
	defer vm.mu.Unlock()
	if len(vm.execReqs) != 1 {
		t.Fatalf("expected 1 build VM exec, got %d", len(vm.execReqs))
	}
	req := vm.execReqs[0]
	if req.App.AllowPublic {
		t.Fatalf("build VM must have AllowPublic=false, got %+v", req.App)
	}
	if !req.App.AllowCacheUpstream {
		t.Fatalf("build VM must have AllowCacheUpstream=true, got %+v", req.App)
	}
	if len(req.App.Mounts) != 0 {
		t.Fatalf("build VM must have no host mounts, got %+v", req.App.Mounts)
	}
	cmdStr := req.Argv[len(req.Argv)-1]
	if !strings.Contains(cmdStr, "--ignore-scripts") || !strings.Contains(cmdStr, "node _vesper_build.mjs") {
		t.Fatalf("unexpected build command: %q", cmdStr)
	}
	// Verify generated package.json includes date-fns, react, react-dom, and esbuild.
	var pkgJSON []byte
	for _, f := range req.Files {
		if f.Path == "/workspace/build/package.json" {
			pkgJSON = f.Data
		}
	}
	var parsed struct {
		Dependencies    map[string]string `json:"dependencies"`
		DevDependencies map[string]string `json:"devDependencies"`
	}
	if err := json.Unmarshal(pkgJSON, &parsed); err != nil {
		t.Fatalf("parse generated package.json: %v", err)
	}
	if parsed.Dependencies["date-fns"] != "^4.1.0" || parsed.Dependencies["react"] == "" || parsed.DevDependencies["esbuild"] == "" {
		t.Fatalf("unexpected package.json: %+v", parsed)
	}
	if len(vm.deleted) != 1 || vm.deleted[0] != req.App.AppID {
		t.Fatalf("expected ephemeral build VM %s to be deleted, got %+v", req.App.AppID, vm.deleted)
	}
}

func TestServiceCreateAndUpdateWithDependenciesPersistsManifest(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{}); err != nil {
		t.Fatal(err)
	}
	u, err := store.New(pool).GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}

	vm := newFakeVMBackend()
	vm.onStart = func(req VMExecRequest, _ *io.PipeReader, _, _ *io.PipeWriter, _ <-chan struct{}) int {
		vm.mu.Lock()
		vm.files["/workspace/build/_vesper_out/bundle.js"] = []byte(`console.log("dep-v1");`)
		vm.mu.Unlock()
		return 0
	}

	svc := &Service{Pool: pool}
	defer svc.Close()
	svc.SetVM(vm)

	app, err := svc.Create(ctx, u.WorkspaceID, u.ID, CreateInput{
		Slug: "dep-app",
		Name: "Dep App",
		Manifest: &Manifest{
			Entry:        "app.tsx",
			Dependencies: map[string]string{"date-fns": "^4.1.0"},
		},
		Files: map[string]string{
			"app.tsx": `import { format } from "date-fns"; export default () => <div>{format(new Date(), "yyyy")}</div>;`,
		},
	})
	if err != nil {
		t.Fatalf("Create with dependencies: %v", err)
	}
	if app.Manifest.Dependencies["date-fns"] != "^4.1.0" {
		t.Fatalf("persisted dependencies = %+v", app.Manifest.Dependencies)
	}
	if !strings.Contains(app.Current.BundleJS, "dep-v1") {
		t.Fatalf("unexpected bundle_js: %q", app.Current.BundleJS)
	}
}
